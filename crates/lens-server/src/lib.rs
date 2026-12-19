mod watcher;

use anyhow::Result;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Query, Request, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HOST, ORIGIN, REFERRER_POLICY,
};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use futures_core::Stream;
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
use lens_hud_core::{
    check_value, config_key_allowed, config_keys, description_for, merge_overrides,
};
use lens_hud_runtime::commands::doctor_report;
use lens_hud_runtime::config_io::{load_config_files, undo_config, write_config};
use lens_hud_runtime::paths::{
    ClaudePaths, current_env_map, home_of, logic_paths, resolve_claude_paths,
};
use lens_types::{
    ContextView, DiagnosticItem, DiagnosticStatus, DiagnosticsResponse, HudConfigKeySchema,
    HudConfigPatchRequest, HudConfigResponse, SessionDetailsResponse, SessionListEntry,
};
use regex::Regex;
use rust_embed::RustEmbed;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::task::{Context as TaskContext, Poll};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use watcher::FsWatcher;

pub const DEFAULT_PORT: u16 = 47831;
const MAX_CONFIG_BYTES: usize = 64 * 1024;
const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
const COST_CLIENTS: &[&str] = &["opencode", "mimocode", "deepseek", "zcode"];
const HUD_FILE_KEYS: &[&str] = &[
    "display.externalUsagePath",
    "display.externalUsageWritePath",
];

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
    pub claude_config_dir: Option<PathBuf>,
    pub watch_files: bool,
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
            claude_config_dir: None,
            watch_files: true,
        }
    }
}

pub struct RunningServer {
    pub port: u16,
    pub url: String,
    change_seq: Arc<AtomicU64>,
    events_tx: broadcast::Sender<String>,
    _watcher: FsWatcher,
    shutdown_tx: Option<oneshot::Sender<()>>,
    bg_tasks: Vec<AbortHandle>,
    join: Option<JoinHandle<()>>,
}

impl RunningServer {
    pub fn change_seq(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.change_seq)
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<String> {
        self.events_tx.subscribe()
    }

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
    claude_config_dir: Option<PathBuf>,
    collector: Arc<Mutex<SessionCollector>>,
    costs: Arc<Mutex<CostHistory>>,
    active: Arc<Mutex<ActiveSessions>>,
    change_seq: Arc<AtomicU64>,
    events_tx: broadcast::Sender<String>,
    sse_clients: Arc<AtomicU64>,
    watcher_active: bool,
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

    fn notify_change(&self, kind: &str) {
        let seq = self.change_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let payload = json!({
            "kind": kind,
            "seq": seq,
            "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
        .to_string();
        let _ = self.events_tx.send(payload);
    }

    fn resolve_claude_paths(&self) -> ClaudePaths {
        let mut env = current_env_map();
        if let Some(ref dir) = self.claude_config_dir {
            env.insert(
                "CLAUDE_CONFIG_DIR".to_owned(),
                dir.to_string_lossy().into_owned(),
            );
        }
        resolve_claude_paths(&env)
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
    state.notify_change("config");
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
    let state_for_notify = Arc::clone(&state);
    let res = tokio::task::spawn_blocking(move || {
        let mut costs = state.costs.lock().unwrap_or_else(|e| e.into_inner());
        costs.import_document(&raw_val)
    })
    .await;

    match res {
        Ok(Ok(requests)) => {
            state_for_notify.notify_change("costs");
            json_response(StatusCode::OK, json!({ "requests": requests }))
        }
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

struct SseClientGuard {
    counter: Arc<AtomicU64>,
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Relaxed);
    }
}

struct SseReceiverStream {
    rx: mpsc::Receiver<Result<SseEvent, Infallible>>,
    _guard: SseClientGuard,
}

impl Stream for SseReceiverStream {
    type Item = Result<SseEvent, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

async fn api_events(State(state): State<Arc<AppState>>) -> Response {
    state.sse_clients.fetch_add(1, Ordering::Relaxed);
    let guard = SseClientGuard {
        counter: Arc::clone(&state.sse_clients),
    };
    let mut rx = state.events_tx.subscribe();
    let (tx, mpsc_rx) = mpsc::channel::<Result<SseEvent, Infallible>>(32);

    let init_payload = json!({
        "seq": state.change_seq.load(Ordering::Relaxed),
        "watcher": state.watcher_active,
        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    })
    .to_string();
    let _ = tx.try_send(Ok(SseEvent::default()
        .event("connected")
        .data(init_payload)));

    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(msg) => {
                    if tx
                        .send(Ok(SseEvent::default().event("change").data(msg)))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let sync_msg = json!({
                        "kind": "sync",
                        "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    })
                    .to_string();
                    if tx
                        .send(Ok(SseEvent::default().event("change").data(sync_msg)))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    let stream = SseReceiverStream {
        rx: mpsc_rx,
        _guard: guard,
    };
    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(15))
                .text("keepalive"),
        )
        .into_response()
}

fn get_json_path<'a>(source: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let first = parts.next()?;
    let mut cur = source.get(first)?;
    for part in parts {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur)
}

fn set_json_path(target: &mut Map<String, Value>, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.is_empty() {
        return;
    }
    let mut node = target;
    for part in &parts[..parts.len() - 1] {
        let entry = node
            .entry((*part).to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(obj) = entry.as_object_mut() {
            node = obj;
        } else {
            return;
        }
    }
    if let Some(last) = parts.last() {
        node.insert((*last).to_owned(), value);
    }
}

fn infer_hud_key_kind(default: &Value, allowed: &[&str]) -> &'static str {
    if !allowed.is_empty() {
        return "enum";
    }
    match default {
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::Null => "nullable",
    }
}

fn build_hud_config_response(claude_paths: &ClaudePaths) -> HudConfigResponse {
    let lp = logic_paths(claude_paths, None, None);
    let loaded = load_config_files(&lp);
    let cfg_val = serde_json::to_value(&loaded.config).unwrap_or_else(|_| json!({}));
    let cfg_obj = cfg_val.as_object().cloned().unwrap_or_default();
    let merged_raw = merge_overrides(&loaded.base, &loaded.r#override);

    let keys = config_keys()
        .into_iter()
        .map(|meta| {
            let allowed_refs = config_key_allowed(&meta.key);
            let kind = infer_hud_key_kind(&meta.default, &allowed_refs).to_owned();
            let value = get_json_path(&cfg_obj, &meta.key)
                .or_else(|| get_json_path(&merged_raw, &meta.key))
                .cloned()
                .unwrap_or_else(|| meta.default.clone());
            let overridden = get_json_path(&loaded.r#override, &meta.key).is_some();
            let read_only = HUD_FILE_KEYS.contains(&meta.key.as_str());
            let desc = description_for(&meta.key);
            HudConfigKeySchema {
                key: meta.key,
                kind,
                default: meta.default,
                value,
                overridden,
                read_only,
                description: (!desc.is_empty()).then(|| desc.to_owned()),
                allowed: allowed_refs.into_iter().map(ToOwned::to_owned).collect(),
            }
        })
        .collect();

    HudConfigResponse {
        path: claude_paths.config_path.display().to_string(),
        config: cfg_val,
        base: Value::Object(loaded.base),
        override_values: Value::Object(loaded.r#override),
        problems: loaded.problems,
        base_unreadable: loaded.base_unreadable,
        keys,
    }
}

async fn api_get_hud_config(State(state): State<Arc<AppState>>) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        let claude_paths = state.resolve_claude_paths();
        build_hud_config_response(&claude_paths)
    })
    .await;
    match res {
        Ok(payload) => json_ok(&payload),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to read HUD configuration.",
        ),
    }
}

async fn api_post_hud_config(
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
            "HUD configuration payload is too large",
        );
    }
    let Ok(patch) = serde_json::from_slice::<HudConfigPatchRequest>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid HUD configuration patch");
    };

    let state_for_notify = Arc::clone(&state);
    let res =
        tokio::task::spawn_blocking(move || -> Result<HudConfigResponse, (StatusCode, String)> {
            let claude_paths = state.resolve_claude_paths();
            if patch.undo {
                undo_config(&claude_paths)
                    .map_err(|e| (StatusCode::BAD_REQUEST, format!("Undo failed: {e}")))?;
                return Ok(build_hud_config_response(&claude_paths));
            }

            let lp = logic_paths(&claude_paths, None, None);
            let loaded = load_config_files(&lp);
            if let Some(unreadable) = loaded.base_unreadable {
                return Err((StatusCode::BAD_REQUEST, unreadable));
            }

            let mut problems = Vec::new();
            for (key, val) in &patch.updates {
                if HUD_FILE_KEYS.contains(&key.as_str()) {
                    problems.push(format!(
                        "{key} names a file the HUD reads or writes and cannot be changed over HTTP"
                    ));
                    continue;
                }
                if let Some(prob) = check_value(key, val) {
                    problems.push(prob);
                }
            }
            if !problems.is_empty() {
                return Err((StatusCode::BAD_REQUEST, problems.join("; ")));
            }

            let mut next_base = loaded.base;
            for (key, val) in patch.updates {
                set_json_path(&mut next_base, &key, val);
            }
            write_config(&claude_paths, &Value::Object(next_base))
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(build_hud_config_response(&claude_paths))
        })
        .await;

    match res {
        Ok(Ok(payload)) => {
            state_for_notify.notify_change("hud-config");
            json_ok(&payload)
        }
        Ok(Err((status, msg))) => json_error(status, &msg),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to save HUD configuration.",
        ),
    }
}

#[cfg(target_os = "macos")]
fn macos_accessibility_trusted() -> Option<bool> {
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> bool;
    }
    Some(unsafe { AXIsProcessTrusted() })
}

#[cfg(not(target_os = "macos"))]
fn macos_accessibility_trusted() -> Option<bool> {
    None
}

#[cfg(target_os = "macos")]
fn macos_launch_agent_status() -> (bool, Option<u64>) {
    let env = current_env_map();
    let home = home_of(&env);
    let dir = home.join("Library").join("LaunchAgents");
    let plist = dir.join("io.github.Chin-Jing1998.context-lens.plist");
    let installed = plist.is_file();
    let prefix = "io.github.Chin-Jing1998.context-lens.plist.backup-";
    let backups = std::fs::read_dir(&dir)
        .ok()
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|name| name.starts_with(prefix))
                })
                .count() as u64
        })
        .unwrap_or(0);
    (installed, Some(backups))
}

#[cfg(not(target_os = "macos"))]
fn macos_launch_agent_status() -> (bool, Option<u64>) {
    (false, None)
}

async fn api_diagnostics(State(state): State<Arc<AppState>>) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        let now_ms = Utc::now().timestamp_millis();
        let claude_paths = state.resolve_claude_paths();
        let lp = logic_paths(&claude_paths, None, None);
        let loaded = load_config_files(&lp);
        let doctor = doctor_report(&claude_paths, &lp, &loaded, now_ms);

        let status_line_kind = doctor
            .get("statusLine")
            .and_then(|v| v.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("none")
            .to_owned();
        let findings: Vec<String> = doctor
            .get("findings")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect()
            })
            .unwrap_or_default();

        let accessibility_trusted = macos_accessibility_trusted();
        let (launch_agent_installed, launch_agent_backups) = macos_launch_agent_status();
        let sse_clients = state.sse_clients.load(Ordering::Relaxed);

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
        let active_res = state
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&files, None, None, None);

        let mut items = Vec::new();
        items.push(DiagnosticItem {
            id: "service".to_owned(),
            category: "服务".to_owned(),
            label: "本地 HTTP 服务".to_owned(),
            status: DiagnosticStatus::Ok,
            value: format!("127.0.0.1:{}", state.port),
            detail: None,
        });
        items.push(DiagnosticItem {
            id: "sse".to_owned(),
            category: "服务".to_owned(),
            label: "实时推送 (SSE / 文件监听)".to_owned(),
            status: if state.watcher_active {
                DiagnosticStatus::Ok
            } else {
                DiagnosticStatus::Warning
            },
            value: format!(
                "{} · {} 连接",
                if state.watcher_active {
                    "监听中"
                } else {
                    "轮询模式"
                },
                sse_clients
            ),
            detail: None,
        });
        items.push(DiagnosticItem {
            id: "statusline".to_owned(),
            category: "终端 HUD".to_owned(),
            label: "Claude statusLine".to_owned(),
            status: match status_line_kind.as_str() {
                "context-lens" => DiagnosticStatus::Ok,
                "other" => DiagnosticStatus::Warning,
                _ => DiagnosticStatus::Info,
            },
            value: match status_line_kind.as_str() {
                "context-lens" => "已接入".to_owned(),
                "other" => "第三方命令".to_owned(),
                _ => "未配置".to_owned(),
            },
            detail: doctor
                .get("statusLine")
                .and_then(|s| s.get("command"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
        });
        items.push(DiagnosticItem {
            id: "hud-config".to_owned(),
            category: "终端 HUD".to_owned(),
            label: "HUD 配置校验".to_owned(),
            status: if loaded.problems.is_empty() && loaded.base_unreadable.is_none() {
                DiagnosticStatus::Ok
            } else {
                DiagnosticStatus::Error
            },
            value: if loaded.problems.is_empty() && loaded.base_unreadable.is_none() {
                "有效".to_owned()
            } else {
                format!("{} 项异常", loaded.problems.len().max(1))
            },
            detail: loaded.problems.first().cloned(),
        });
        if let Some(trusted) = accessibility_trusted {
            items.push(DiagnosticItem {
                id: "accessibility".to_owned(),
                category: "桌面端".to_owned(),
                label: "辅助功能权限".to_owned(),
                status: if trusted {
                    DiagnosticStatus::Ok
                } else {
                    DiagnosticStatus::Warning
                },
                value: if trusted { "已授权" } else { "未授权" }.to_owned(),
                detail: None,
            });
        }
        if let Some(backups) = launch_agent_backups {
            items.push(DiagnosticItem {
                id: "launch-agent".to_owned(),
                category: "桌面端".to_owned(),
                label: "LaunchAgent 托管".to_owned(),
                status: if launch_agent_installed && backups <= 3 {
                    DiagnosticStatus::Ok
                } else {
                    DiagnosticStatus::Warning
                },
                value: format!(
                    "{} · 备份 {}",
                    if launch_agent_installed {
                        "已安装"
                    } else {
                        "未安装"
                    },
                    backups
                ),
                detail: None,
            });
        }
        items.push(DiagnosticItem {
            id: "active-session".to_owned(),
            category: "会话".to_owned(),
            label: "活跃会话定位".to_owned(),
            status: if active_res.selected.is_some() {
                DiagnosticStatus::Ok
            } else {
                DiagnosticStatus::Info
            },
            value: active_res
                .selected
                .clone()
                .unwrap_or_else(|| "无活跃会话".to_owned()),
            detail: (!active_res.reason.is_empty()).then(|| active_res.reason.clone()),
        });

        DiagnosticsResponse {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port: state.port,
            sse_clients,
            watcher_active: state.watcher_active,
            status_line_kind,
            accessibility_trusted,
            launch_agent_backups,
            active_session: active_res.selected,
            active_reason: active_res.reason,
            config_problems: loaded.problems,
            findings,
            items,
            captured_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        }
    })
    .await;

    match res {
        Ok(payload) => json_ok(&payload),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Unable to run local diagnostics.",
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

    let change_seq = Arc::new(AtomicU64::new(0));
    let (events_tx, _) = broadcast::channel::<String>(128);
    let sse_clients = Arc::new(AtomicU64::new(0));

    let watcher = if options.watch_files {
        let mut watch_paths = Vec::new();
        watch_paths.push(config_home.clone());
        let env = current_env_map();
        let home = home_of(&env);
        let mut claude_env = env;
        if let Some(ref dir) = options.claude_config_dir {
            claude_env.insert(
                "CLAUDE_CONFIG_DIR".to_owned(),
                dir.to_string_lossy().into_owned(),
            );
        }
        let cp = resolve_claude_paths(&claude_env);
        watch_paths.push(cp.hud_dir);
        if options.claude_config_dir.is_none() && !has_custom_collector {
            watch_paths.push(cp.config_dir.join("projects"));
            watch_paths.push(home.join(".codex").join("sessions"));
            watch_paths.push(
                home.join(".gemini")
                    .join("antigravity")
                    .join("conversations"),
            );
            watch_paths.push(home.join(".gemini").join("antigravity-cli"));
        }
        let seq_cb = Arc::clone(&change_seq);
        let tx_cb = events_tx.clone();
        FsWatcher::start(
            watch_paths,
            Arc::new(move |kind: &'static str| {
                let seq = seq_cb.fetch_add(1, Ordering::Relaxed) + 1;
                let payload = json!({
                    "kind": kind,
                    "seq": seq,
                    "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                })
                .to_string();
                let _ = tx_cb.send(payload);
            }),
        )
    } else {
        FsWatcher::inactive()
    };
    let watcher_active = watcher.is_active();

    let state = Arc::new(AppState {
        port: bound_port,
        orca_root: options.orca_root,
        config_home: config_home.clone(),
        claude_config_dir: options.claude_config_dir,
        collector,
        costs: Arc::clone(&costs),
        active: Arc::new(Mutex::new(ActiveSessions::default())),
        change_seq: Arc::clone(&change_seq),
        events_tx: events_tx.clone(),
        sse_clients,
        watcher_active,
    });

    let app = Router::new()
        .route("/api/health", get(api_health))
        .route("/api/events", get(api_events))
        .route(
            "/api/hud-config",
            get(api_get_hud_config).post(api_post_hud_config),
        )
        .route("/api/diagnostics", get(api_diagnostics))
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
        change_seq,
        events_tx,
        _watcher: watcher,
        shutdown_tx: Some(shutdown_tx),
        bg_tasks,
        join: Some(join),
    })
}

pub fn into_response_status_only(status: StatusCode) -> Response {
    status.into_response()
}
