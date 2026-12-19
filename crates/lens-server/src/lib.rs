use anyhow::Result;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, ORIGIN, REFERRER_POLICY,
};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use lens_core::active::{ActiveSessionInfo, ActiveSessions, VisibleSessionHint};
use lens_core::cost_history::CostHistory;
use lens_core::cost_report::{CostQuery, cost_range};
use lens_core::orca_context::orca_snapshot;
use lens_core::orca_session::{OrcaSession, read_orca_session};
use lens_core::pricing::{read_official_prices_from, reference_rates, refresh_official_prices};
use lens_core::session_details::{DetailQuery, validate_detail_query};
use lens_core::sessions::{NATIVE_CLIENTS, session_key_info, valid_id};
use lens_core::settings::{
    atomic_json, config_path_in, lens_home, read_prices_from, validate_prices,
};
use lens_core::snapshot::{SessionCollector, SnapshotOptions};
use lens_core::updates::{check_updates, update_info};
use lens_types::{ContextView, SessionDetailsResponse, SessionListEntry};
use regex::Regex;
use rust_embed::RustEmbed;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::{AbortHandle, JoinHandle};

pub const DEFAULT_PORT: u16 = 47831;
const MAX_CONFIG_BYTES: usize = 64 * 1024;
const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
const COST_CLIENTS: &[&str] = &["opencode", "mimocode", "deepseek", "zcode"];

const CSP_HEADER: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self'; base-uri 'none'; form-action 'self'";

static RE_VISIBLE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_-]{1,100}$").unwrap_or_else(|_| unreachable!()));
static RE_TTY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ttys?\d{1,6}$").unwrap_or_else(|_| unreachable!()));
static RE_JSON_CT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^application/json(?:;|$)").unwrap_or_else(|_| unreachable!())
});

#[derive(RustEmbed)]
#[folder = "../lens-web/dist/"]
struct WebAssets;

pub struct ServerOptions {
    pub port: u16,
    pub orca_root: Option<PathBuf>,
    pub collector: Option<SessionCollector>,
    pub pricing_refresh: bool,
    pub cost_history: Option<CostHistory>,
    pub config_home: Option<PathBuf>,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            orca_root: None,
            collector: None,
            pricing_refresh: true,
            cost_history: None,
            config_home: None,
        }
    }
}

pub struct RunningServer {
    pub port: u16,
    pub url: String,
    shutdown_tx: Option<oneshot::Sender<()>>,
    bg_tasks: Vec<AbortHandle>,
    join: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub async fn shutdown(mut self) {
        for handle in self.bg_tasks.drain(..) {
            handle.abort();
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            let _ = join.await;
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        for handle in self.bg_tasks.drain(..) {
            handle.abort();
        }
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

struct AppState {
    port: u16,
    orca_root: Option<PathBuf>,
    config_home: PathBuf,
    collector: Arc<Mutex<SessionCollector>>,
    costs: Arc<Mutex<CostHistory>>,
    active: Arc<Mutex<ActiveSessions>>,
}

impl AppState {
    fn host_session(&self, id: &str) -> Option<OrcaSession> {
        if let Some(sess) = read_orca_session(id, None, self.orca_root.as_deref(), true) {
            return Some(sess);
        }
        self.active
            .lock()
            .ok()
            .and_then(|act| act.terminal_session(id).cloned())
    }
}

fn is_native_key(key: &str) -> bool {
    let mut parts = key.split(':');
    let (Some(client), Some(id), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    NATIVE_CLIENTS.iter().any(|c| c.as_str() == client) && valid_id(id)
}

fn is_cost_key(key: &str) -> bool {
    let mut parts = key.split(':');
    let (Some(client), Some(id), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    COST_CLIENTS.contains(&client) && valid_id(id)
}

fn is_host_key(key: &str) -> bool {
    key.strip_prefix("orca:").is_some_and(valid_id)
}

fn is_valid_active_client(client: &str) -> bool {
    NATIVE_CLIENTS.iter().any(|c| c.as_str() == client) || COST_CLIENTS.contains(&client)
}

fn json_response(status: StatusCode, value: Value) -> Response {
    let body = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::new(Body::from(body));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

fn json_error(status: StatusCode, message: &str) -> Response {
    json_response(status, json!({ "error": message }))
}

fn json_ok<T: serde::Serialize>(data: &T) -> Response {
    match serde_json::to_vec(data) {
        Ok(body) => {
            let mut resp = Response::new(Body::from(body));
            *resp.status_mut() = StatusCode::OK;
            resp.headers_mut().insert(
                CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            );
            resp
        }
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

fn apply_security_headers(resp: &mut Response) {
    let headers = resp.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP_HEADER),
    );
}

async fn security_and_origin_guard(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let host_a = format!("127.0.0.1:{}", state.port);
    let host_b = format!("localhost:{}", state.port);
    let origin_a = format!("http://{host_a}");
    let origin_b = format!("http://{host_b}");

    let host_ok = req
        .headers()
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h == host_a || h == host_b);

    let origin_ok = match req.headers().get(ORIGIN) {
        None => true,
        Some(v) => v
            .to_str()
            .ok()
            .is_some_and(|o| o == origin_a || o == origin_b),
    };

    let fetch_site_ok = req
        .headers()
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_none_or(|s| !s.eq_ignore_ascii_case("cross-site"));

    let mut resp = if !host_ok || !origin_ok || !fetch_site_ok {
        json_error(
            StatusCode::FORBIDDEN,
            "Only same-origin loopback requests are allowed",
        )
    } else {
        next.run(req).await
    };
    apply_security_headers(&mut resp);
    resp
}

async fn api_health() -> Response {
    json_response(
        StatusCode::OK,
        json!({ "app": "context-lens", "protocol": 1 }),
    )
}

async fn api_updates(Query(params): Query<HashMap<String, String>>) -> Response {
    if params.get("check").map(String::as_str) != Some("1") {
        return json_ok(&update_info());
    }
    match check_updates().await {
        Ok(info) => json_ok(&info),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, &err.to_string()),
    }
}

async fn api_active(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let client = params.get("client").filter(|s| !s.is_empty()).cloned();
    if let Some(ref cl) = client
        && !is_valid_active_client(cl)
    {
        return json_error(StatusCode::BAD_REQUEST, "Invalid active-session target");
    }

    let pid = match params.get("pid") {
        None => None,
        Some(raw) => {
            let Ok(parsed) = raw.parse::<i64>() else {
                return json_error(StatusCode::BAD_REQUEST, "Invalid active-session target");
            };
            if !(2..=2_147_483_647).contains(&parsed) {
                return json_error(StatusCode::BAD_REQUEST, "Invalid active-session target");
            }
            Some(parsed as u32)
        }
    };

    let visible_id = params.get("visibleId").filter(|s| !s.is_empty()).cloned();
    let visible_title = params
        .get("visibleTitle")
        .filter(|s| !s.is_empty())
        .cloned();
    let cwd = params.get("cwd").filter(|s| !s.is_empty()).cloned();
    let tty = params.get("tty").filter(|s| !s.is_empty()).cloned();

    let id_bad = visible_id
        .as_deref()
        .is_some_and(|v| !RE_VISIBLE_ID.is_match(v));
    let title_bad = visible_title
        .as_deref()
        .is_some_and(|t| t.chars().count() > 200 || t.chars().any(|c| (c as u32) <= 0x1f));
    let cwd_bad = cwd.as_deref().is_some_and(|c| c.chars().count() > 4096);
    let tty_bad = tty.as_deref().is_some_and(|t| !RE_TTY.is_match(t));

    if id_bad || title_bad || cwd_bad || tty_bad {
        return json_error(StatusCode::BAD_REQUEST, "Invalid visible-session hint");
    }

    let hint = VisibleSessionHint {
        id: visible_id,
        title: visible_title,
        cwd,
        tty,
    };

    let res = tokio::task::spawn_blocking(move || {
        let mut files: Vec<ActiveSessionInfo> = state
            .collector
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .list(false)
            .iter()
            .map(ActiveSessionInfo::from_session_file)
            .collect();
        let cost_files: Vec<ActiveSessionInfo> = state
            .costs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_files()
            .iter()
            .map(ActiveSessionInfo::from_snapshot_session)
            .collect();
        files.extend(cost_files);
        let mut act = state.active.lock().unwrap_or_else(|e| e.into_inner());
        act.get(&files, client.as_deref(), pid, Some(&hint))
    })
    .await;

    match res {
        Ok(active) => json_ok(&active),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

async fn api_sessions(State(state): State<Arc<AppState>>) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        let mut collector = state.collector.lock().unwrap_or_else(|e| e.into_inner());
        collector
            .list(true)
            .iter()
            .map(|f| SessionListEntry {
                id: f.info.id.clone(),
                key: session_key_info(&f.info),
                client: f.info.client,
                cwd: f.info.cwd.clone(),
                model: f.info.model.clone(),
                updated_at: f.info.updated_at.clone(),
                parent_id: f.info.parent_id.clone(),
                title: f.info.title.clone(),
                surface: f.info.surface,
            })
            .collect::<Vec<_>>()
    })
    .await;

    match res {
        Ok(list) => json_ok(&list),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

async fn api_snapshot(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let key = params.get("session").cloned().unwrap_or_default();
    if !is_native_key(&key) && !is_cost_key(&key) && !is_host_key(&key) {
        return json_error(StatusCode::BAD_REQUEST, "Select a valid session");
    }
    let view = if params.get("view").map(String::as_str) == Some("model") {
        ContextView::Model
    } else {
        ContextView::Budget
    };
    let orca_session = params.get("orcaSession").filter(|s| !s.is_empty()).cloned();
    let git = params.get("git").map(String::as_str) != Some("0");

    let res = tokio::task::spawn_blocking(move || -> (StatusCode, Value) {
        let host_id = if is_host_key(&key) {
            Some(key[5..].to_owned())
        } else {
            orca_session
        };
        let host = host_id.as_deref().and_then(|hid| state.host_session(hid));
        if host_id.is_some()
            && (host.is_none()
                || (!is_host_key(&key)
                    && host.as_ref().and_then(|h| h.native_key.as_deref()) != Some(key.as_str())))
        {
            return (
                StatusCode::NOT_FOUND,
                json!({ "error": "Orca 会话归属已变化" }),
            );
        }

        let source: Option<String> = if is_host_key(&key) {
            host.as_ref().and_then(|h| h.native_key.clone())
        } else {
            Some(key.clone())
        };

        let mut snapshot = None;
        if let Some(ref src) = source {
            if is_cost_key(src) {
                snapshot = state
                    .costs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .snapshot(src, view);
            } else {
                let mut collector = state.collector.lock().unwrap_or_else(|e| e.into_inner());
                let exists = collector
                    .list(false)
                    .iter()
                    .any(|s| session_key_info(&s.info) == *src);
                if exists {
                    let opts = SnapshotOptions {
                        view: Some(view),
                        git,
                        ..Default::default()
                    };
                    match collector.get(src, &opts) {
                        Ok(snap) => snapshot = Some(snap),
                        Err(_) => {
                            if host.is_none() {
                                return (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
                                );
                            }
                        }
                    }
                }
            }
        }

        if let Some(h) = host {
            let mut merged = orca_snapshot(&h, view, snapshot);
            if is_host_key(&key) {
                merged.session.client = "orca".to_owned();
                merged.session.id = h.id.clone();
                merged.session.agent = Some(h.agent.clone());
            } else if source.is_none() || merged.session.client == "orca" {
                let mut parts = key.splitn(2, ':');
                if let (Some(cl), Some(id)) = (parts.next(), parts.next()) {
                    merged.session.client = cl.to_owned();
                    merged.session.id = id.to_owned();
                    merged.session.agent = Some(h.agent.clone());
                }
            }
            snapshot = Some(merged);
        }

        match snapshot {
            Some(snap) => match serde_json::to_value(&snap) {
                Ok(val) => (StatusCode::OK, val),
                Err(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
                ),
            },
            None => (
                StatusCode::NOT_FOUND,
                json!({ "error": "Session is no longer available" }),
            ),
        }
    })
    .await;

    match res {
        Ok((status, val)) => json_response(status, val),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

async fn api_details(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let key = params.get("session").cloned().unwrap_or_default();
    if !is_native_key(&key) && !is_host_key(&key) {
        return json_error(StatusCode::BAD_REQUEST, "请选择有本地日志的会话");
    }

    let parse_u64 = |name: &str| -> Result<Option<u64>, ()> {
        match params.get(name) {
            None => Ok(None),
            Some(v) => v.parse::<u64>().map(Some).map_err(|_| ()),
        }
    };
    let (Ok(page), Ok(page_size)) = (parse_u64("page"), parse_u64("pageSize")) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid detail section, filter, sort or page",
        );
    };

    let query = DetailQuery {
        section: params.get("section").cloned(),
        scope: params.get("scope").cloned(),
        status: params.get("status").cloned(),
        kind: params.get("kind").cloned(),
        sort: params.get("sort").cloned(),
        page,
        page_size,
    };
    let Ok(validated) = validate_detail_query(&query) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid detail section, filter, sort or page",
        );
    };

    let res = tokio::task::spawn_blocking(move || -> (StatusCode, Value) {
        if is_host_key(&key) {
            let Some(host) = state.host_session(&key[5..]) else {
                return (StatusCode::NOT_FOUND, json!({ "error": "Orca 会话已关闭" }));
            };
            if let Some(ref nk) = host.native_key {
                let mut collector = state.collector.lock().unwrap_or_else(|e| e.into_inner());
                let exists = collector
                    .list(false)
                    .iter()
                    .any(|s| session_key_info(&s.info) == *nk);
                if exists {
                    return match collector.details(nk, &query) {
                        Ok(mut det) => {
                            det.session = key;
                            match serde_json::to_value(&det) {
                                Ok(v) => (StatusCode::OK, v),
                                Err(_) => (
                                    StatusCode::INTERNAL_SERVER_ERROR,
                                    json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
                                ),
                            }
                        }
                        Err(_) => (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
                        ),
                    };
                }
            }
            let empty = SessionDetailsResponse {
                session: key,
                section: validated.section,
                scope: validated.scope,
                page_size: validated.page_size,
                page: 1,
                pages: 1,
                total: 0,
                items: Vec::new(),
                supported: false,
                complete: false,
                unavailable: Vec::new(),
                history: None,
                captured_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            };
            return match serde_json::to_value(&empty) {
                Ok(v) => (StatusCode::OK, v),
                Err(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
                ),
            };
        }

        let mut collector = state.collector.lock().unwrap_or_else(|e| e.into_inner());
        let exists = collector
            .list(false)
            .iter()
            .any(|s| session_key_info(&s.info) == key);
        if !exists {
            return (
                StatusCode::NOT_FOUND,
                json!({ "error": "Session is no longer available" }),
            );
        }
        match collector.details(&key, &query) {
            Ok(det) => match serde_json::to_value(&det) {
                Ok(v) => (StatusCode::OK, v),
                Err(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
                ),
            },
            Err(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Unable to read local session or configuration. Check file access and JSON syntax." }),
            ),
        }
    })
    .await;

    match res {
        Ok((status, val)) => json_response(status, val),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

async fn api_get_config(State(state): State<Arc<AppState>>) -> Response {
    let path = config_path_in(&state.config_home);
    match read_prices_from(&path) {
        Ok(cfg) => json_ok(&cfg),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

async fn api_put_config(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let ct_ok = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| RE_JSON_CT.is_match(ct));
    if !ct_ok {
        return json_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected application/json",
        );
    }
    if body.len() > MAX_CONFIG_BYTES {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Price configuration is too large",
        );
    }
    let Ok(raw_val) = serde_json::from_slice::<Value>(&body) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid currency, model, or price. Prices must be nonnegative numbers per million tokens.",
        );
    };
    let Ok(config) = validate_prices(&raw_val) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid currency, model, or price. Prices must be nonnegative numbers per million tokens.",
        );
    };
    let path = config_path_in(&state.config_home);
    if atomic_json(&path, &config).is_err() {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        );
    }
    json_ok(&config)
}

async fn api_costs(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let page = match params.get("page") {
        None => None,
        Some(raw) => match raw.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Invalid period, dates, timezone, tool or page",
                );
            }
        },
    };
    let query = CostQuery {
        period: params.get("period").filter(|s| !s.is_empty()).cloned(),
        start: params.get("start").filter(|s| !s.is_empty()).cloned(),
        end: params.get("end").filter(|s| !s.is_empty()).cloned(),
        time_zone: params.get("timeZone").filter(|s| !s.is_empty()).cloned(),
        tool: params.get("tool").filter(|s| !s.is_empty()).cloned(),
        page,
        session_scope: params.get("sessionScope").cloned(),
    };
    if cost_range(&query, Utc::now().timestamp_millis()).is_err() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Invalid period, dates, timezone, tool or page",
        );
    }
    let res = tokio::task::spawn_blocking(move || {
        let mut costs = state.costs.lock().unwrap_or_else(|e| e.into_inner());
        costs.report(&query)
    })
    .await;

    match res {
        Ok(Ok(report)) => json_ok(&report),
        _ => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

async fn api_costs_import(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let ct_ok = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| RE_JSON_CT.is_match(ct));
    if !ct_ok {
        return json_error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected application/json",
        );
    }
    if body.len() > MAX_IMPORT_BYTES {
        return json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Accounting document is too large",
        );
    }
    let Ok(raw_val) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid accounting document");
    };
    let res = tokio::task::spawn_blocking(move || {
        let mut costs = state.costs.lock().unwrap_or_else(|e| e.into_inner());
        costs.import_document(&raw_val)
    })
    .await;

    match res {
        Ok(Ok(requests)) => json_response(StatusCode::OK, json!({ "requests": requests })),
        _ => json_error(StatusCode::BAD_REQUEST, "Invalid accounting document"),
    }
}

async fn api_pricing(State(state): State<Arc<AppState>>) -> Response {
    let home = state.config_home.clone();
    let res = tokio::task::spawn_blocking(move || {
        let catalog = read_official_prices_from(&home);
        let prices = reference_rates(&catalog, Utc::now().timestamp_millis());
        json!({
            "currency": "USD",
            "prices": prices,
            "catalog": catalog,
        })
    })
    .await;

    match res {
        Ok(val) => json_response(StatusCode::OK, val),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read local session or configuration. Check file access and JSON syntax.",
        ),
    }
}

fn serve_asset(name: &str, content_type: &'static str) -> Response {
    match WebAssets::get(name) {
        Some(file) => {
            let mut resp = Response::new(Body::from(file.data.into_owned()));
            *resp.status_mut() = StatusCode::OK;
            resp.headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
            resp
        }
        None => json_error(StatusCode::NOT_FOUND, "Not found"),
    }
}

async fn fallback_handler(method: Method) -> Response {
    let status = if method == Method::GET {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::METHOD_NOT_ALLOWED
    };
    json_error(status, "Not found")
}

pub async fn start_server(options: ServerOptions) -> Result<RunningServer> {
    let addr = SocketAddr::from(([127, 0, 0, 1], options.port));
    let listener = TcpListener::bind(addr).await?;
    let bound_port = listener.local_addr()?.port();

    let config_home = options.config_home.unwrap_or_else(lens_home);
    let has_custom_collector = options.collector.is_some();
    let collector = Arc::new(Mutex::new(options.collector.unwrap_or_default()));

    let costs = match options.cost_history {
        Some(c) => Arc::new(Mutex::new(c)),
        None if has_custom_collector => {
            let col_ref = Arc::clone(&collector);
            let native_fn = Box::new(move || {
                col_ref
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .list(false)
                    .to_vec()
            });
            Arc::new(Mutex::new(CostHistory::new(
                Some(config_home.clone()),
                Some(Vec::new()),
                Some(native_fn),
            )))
        }
        None => Arc::new(Mutex::new(CostHistory::new(
            Some(config_home.clone()),
            None,
            None,
        ))),
    };

    let state = Arc::new(AppState {
        port: bound_port,
        orca_root: options.orca_root,
        config_home: config_home.clone(),
        collector,
        costs: Arc::clone(&costs),
        active: Arc::new(Mutex::new(ActiveSessions::default())),
    });

    let app = Router::new()
        .route("/api/health", get(api_health))
        .route("/api/updates", get(api_updates))
        .route("/api/active", get(api_active))
        .route("/api/sessions", get(api_sessions))
        .route("/api/snapshot", get(api_snapshot))
        .route("/api/details", get(api_details))
        .route("/api/config", get(api_get_config).put(api_put_config))
        .route("/api/costs", get(api_costs))
        .route("/api/costs/import", post(api_costs_import))
        .route("/api/pricing", get(api_pricing))
        .route(
            "/",
            get(|| async { serve_asset("index.html", "text/html; charset=utf-8") }),
        )
        .route(
            "/boot.js",
            get(|| async { serve_asset("boot.js", "text/javascript; charset=utf-8") }),
        )
        .route(
            "/style.css",
            get(|| async { serve_asset("style.css", "text/css; charset=utf-8") }),
        )
        .route(
            "/app-icon.svg",
            get(|| async { serve_asset("app-icon.svg", "image/svg+xml") }),
        )
        .route(
            "/favicon.ico",
            get(|| async { serve_asset("app-icon.svg", "image/svg+xml") }),
        )
        .route(
            "/lens-web.js",
            get(|| async { serve_asset("lens-web.js", "text/javascript; charset=utf-8") }),
        )
        .route(
            "/lens-web_bg.wasm",
            get(|| async { serve_asset("lens-web_bg.wasm", "application/wasm") }),
        )
        .fallback(fallback_handler)
        // Allow up to 5 MiB at Axum layer so route handlers return exact 413 messages for 64 KiB / 4 MiB limits.
        .layer(DefaultBodyLimit::max(5 * 1024 * 1024))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_and_origin_guard,
        ))
        .with_state(state);

    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let join = tokio::spawn(async move {
        let server = axum::serve(listener, app).with_graceful_shutdown(async {
            let _ = shutdown_rx.await;
        });
        let _ = server.await;
    });

    let mut bg_tasks = Vec::new();

    // Background cost refresh: immediate + every 10s
    let costs_bg = Arc::clone(&costs);
    let cost_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(10));
        loop {
            interval.tick().await;
            let c = Arc::clone(&costs_bg);
            let _ = tokio::task::spawn_blocking(move || {
                c.lock().unwrap_or_else(|e| e.into_inner()).refresh(false);
            })
            .await;
        }
    });
    bg_tasks.push(cost_task.abort_handle());

    // Background official pricing refresh: immediate + every 60min
    if options.pricing_refresh {
        let home_bg = config_home;
        let price_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60 * 60));
            loop {
                interval.tick().await;
                refresh_official_prices(Some(&home_bg), false).await;
            }
        });
        bg_tasks.push(price_task.abort_handle());
    }

    Ok(RunningServer {
        port: bound_port,
        url: format!("http://127.0.0.1:{bound_port}"),
        shutdown_tx: Some(shutdown_tx),
        bg_tasks,
        join: Some(join),
    })
}

pub fn into_response_status_only(status: StatusCode) -> Response {
    status.into_response()
}
