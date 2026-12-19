use crate::agy::{
    agy_session_history, agy_stamp, default_agy_roots, discover_agy_sessions, read_agy_file,
};
use crate::claude_desktop::describe_claude_desktop;
use crate::context::{BuildContextArgs, build_context};
use crate::cost_adapters::{
    CostSource, CostSourceFormat, default_cost_sources, read_sqlite_costs, validate_cost_session,
    walk_cost_files,
};
use crate::cost_deepseek::{current_deepseek_logs, read_deepseek_costs};
use crate::cost_report::{CostQuery, CostReportOptions, build_cost_report, cost_range};
use crate::orca_session::orca_account_roots;
use crate::reader::read_session;
use crate::sessions::{
    AdditionalRoots, SessionFile, SessionRoots, discover_sessions, metadata_ino, metadata_mtime_ms,
    session_title,
};
use crate::settings::{atomic_json, lens_home, read_prices};
use crate::usage::{estimate_cost, merge_requests, sum_requests};
use anyhow::{Result, bail};
use chrono::Utc;
use lens_hud_runtime::paths::{current_env_map, home_of, sha256_hex};
use lens_types::{
    Accuracy, Budget, BudgetScope, CacheState, CacheStatus, Client, ContextView, CostReport,
    CostSession, HudSnapshot, RequestUsage, SnapshotSession, SnapshotTotals,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static RE_JSON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.json$").unwrap_or_else(|_| unreachable!()));
static RE_DSH_EXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.jsonl(?:\.zstd)?$").unwrap_or_else(|_| unreachable!()));

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedSession {
    version: u32,
    session: CostSession,
}

fn session_key_json(tool: &str, id: &str) -> String {
    json!([tool, id]).to_string()
}

fn file_stamp(file: &Path) -> String {
    match fs::metadata(file) {
        Ok(s) => format!("{}:{}:{}", metadata_ino(&s), s.len(), metadata_mtime_ms(&s)),
        Err(_) => String::new(),
    }
}

pub fn default_native_sessions() -> Vec<SessionFile> {
    let extra = orca_account_roots(None);
    let add = AdditionalRoots {
        claude: extra.claude.clone(),
        codex: extra.codex.clone(),
    };
    let mut out = describe_claude_desktop(discover_sessions(&SessionRoots::default(), Some(&add)));
    out.extend(discover_agy_sessions(
        &default_agy_roots(),
        &extra.agy,
        &extra.agy_sessions,
    ));

    let env = current_env_map();
    let home = home_of(&env);
    let codex_home = env
        .get("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let archived = discover_sessions(
        &SessionRoots {
            claude: Some(PathBuf::from("/__context_lens_no_claude__")),
            codex: Some(codex_home.join("archived_sessions")),
        },
        None,
    );
    out.extend(archived);
    out
}

pub type NativeDiscoveryFn = Box<dyn Fn() -> Vec<SessionFile> + Send + Sync>;

pub struct CostHistory {
    home: PathBuf,
    sources: Vec<CostSource>,
    native: NativeDiscoveryFn,
    sessions: HashMap<String, CostSession>,
    stamps: HashMap<String, String>,
    scanned_at: i64,
    initialized: bool,
    failed: bool,
    invalid_ledger: bool,
}

impl Default for CostHistory {
    fn default() -> Self {
        Self::new(None, None, None)
    }
}

impl CostHistory {
    pub fn new(
        home: Option<PathBuf>,
        sources: Option<Vec<CostSource>>,
        native: Option<NativeDiscoveryFn>,
    ) -> Self {
        let home = home.unwrap_or_else(lens_home);
        let sources = sources.unwrap_or_else(default_cost_sources);
        let native = native.unwrap_or_else(|| Box::new(default_native_sessions));

        let mut sessions = HashMap::new();
        let mut failed = false;
        let mut invalid_ledger = false;

        if let Ok(files) = walk_cost_files(&home.join("cost-history"), &RE_JSON, 0) {
            for file in files {
                let loaded = (|| -> Result<CostSession> {
                    if fs::metadata(&file)?.len() > 32 * 1024 * 1024 {
                        bail!("Oversized ledger");
                    }
                    let text = fs::read_to_string(&file)?;
                    let val: Value = serde_json::from_str(&text)?;
                    if val.get("version").and_then(Value::as_u64) != Some(1) {
                        bail!("Unknown ledger");
                    }
                    let Some(sess_val) = val.get("session") else {
                        bail!("Unknown ledger");
                    };
                    validate_cost_session(sess_val)
                })();
                match loaded {
                    Ok(session) => {
                        sessions.insert(session_key_json(&session.tool, &session.id), session);
                    }
                    Err(_) => {
                        failed = true;
                        invalid_ledger = true;
                    }
                }
            }
        }

        Self {
            home,
            sources,
            native,
            sessions,
            stamps: HashMap::new(),
            scanned_at: 0,
            initialized: false,
            failed,
            invalid_ledger,
        }
    }

    fn save(&mut self, session: CostSession, replace_samples: bool) {
        let id = session_key_json(&session.tool, &session.id);
        let previous = self.sessions.get(&id).cloned();

        let mut excluded: HashSet<String> = HashSet::new();
        if let Some(ref prev) = previous
            && let Some(ref ex) = prev.excluded_request_ids
        {
            excluded.extend(ex.iter().cloned());
        }
        if let Some(ref ex) = session.excluded_request_ids {
            excluded.extend(ex.iter().cloned());
        }

        let mut retained = previous
            .as_ref()
            .map(|p| p.requests.clone())
            .unwrap_or_default();
        if session.tool == "agy" && !session.requests.is_empty() {
            let prefix = format!("agy:{}:step:", session.id);
            let from_transcript = session.requests.iter().all(|r| r.id.starts_with(&prefix));
            retained.retain(|r| r.id.starts_with(&prefix) == from_transcript);
        }

        let merged_reqs: Vec<RequestUsage> = if replace_samples {
            let mut order = Vec::new();
            let mut map: HashMap<String, RequestUsage> = HashMap::new();
            for r in retained.into_iter().chain(session.requests) {
                if !map.contains_key(&r.id) {
                    order.push(r.id.clone());
                }
                map.insert(r.id.clone(), r);
            }
            order.into_iter().filter_map(|k| map.remove(&k)).collect()
        } else {
            let mut combined = retained;
            combined.extend(session.requests);
            merge_requests(&combined)
        };

        let mut next = CostSession {
            tool: session.tool,
            tool_name: session.tool_name,
            id: session.id,
            title: session
                .title
                .filter(|t| !t.is_empty())
                .or_else(|| previous.as_ref().and_then(|p| p.title.clone())),
            parent_id: session
                .parent_id
                .or_else(|| previous.as_ref().and_then(|p| p.parent_id.clone())),
            complete: session.complete,
            excluded_request_ids: None,
            requests: merged_reqs,
        };

        if !excluded.is_empty() {
            let mut ex_vec: Vec<String> = excluded.iter().cloned().collect();
            ex_vec.sort();
            next.excluded_request_ids = Some(ex_vec);
            next.requests.retain(|r| !excluded.contains(&r.id));
        }

        if previous.as_ref() == Some(&next) {
            return;
        }

        let file = self
            .home
            .join("cost-history")
            .join(format!("{}.json", sha256_hex(id.as_bytes())));
        let saved = SavedSession {
            version: 1,
            session: next.clone(),
        };
        let _ = atomic_json(&file, &saved);
        self.sessions.insert(id, next);
    }

    pub fn import_document(&mut self, value: &Value) -> Result<usize> {
        let Some(raw) = value.as_object() else {
            bail!("Invalid accounting document");
        };
        if raw.get("version").and_then(Value::as_u64) != Some(1) {
            bail!("Invalid accounting document");
        }
        let Some(raw_sessions) = raw.get("sessions").and_then(Value::as_array) else {
            bail!("Invalid accounting document");
        };
        if raw_sessions.len() > 1000 {
            bail!("Invalid accounting document");
        }
        let mut sessions = Vec::with_capacity(raw_sessions.len());
        for entry in raw_sessions {
            sessions.push(validate_cost_session(entry)?);
        }
        let doc = json!({ "version": 1, "sessions": sessions });
        let digest = sha256_hex(serde_json::to_string(&doc)?.as_bytes());
        atomic_json(
            &self
                .home
                .join("cost-imports")
                .join(format!("{digest}.json")),
            &doc,
        )?;
        let count: usize = sessions.iter().map(|s| s.requests.len()).sum();
        for s in sessions {
            self.save(s, false);
        }
        Ok(count)
    }

    pub fn refresh(&mut self, force: bool) {
        let now = Utc::now().timestamp_millis();
        if !force && self.initialized && now - self.scanned_at < 10_000 {
            return;
        }
        let mut failed = false;

        let native_files = (self.native)();
        for file in native_files {
            let history = agy_session_history(&file);
            let version = if file.info.client == Client::Agy {
                match history.as_deref() {
                    Some(h) => format!("{}:{}", agy_stamp(&file.file), agy_stamp(h)),
                    None => agy_stamp(&file.file),
                }
            } else {
                format!("{}:{}", file.size, file.mtime_ms)
            };
            let stamp_key = file.file.display().to_string();
            let stamp_val = json!([version, file.info.title]).to_string();
            if self.stamps.get(&stamp_key).map(String::as_str) == Some(stamp_val.as_str()) {
                continue;
            }
            let parsed_res = if file.info.client == Client::Agy {
                read_agy_file(&file, history.as_deref(), true)
            } else {
                read_session(&file.file, &file.info, true)
            };
            match parsed_res {
                Ok(parsed) => {
                    let tool_name = match file.info.client {
                        Client::Agy => "Antigravity",
                        Client::Claude => "Claude Code",
                        Client::Codex => "Codex",
                    };
                    let title_val = parsed
                        .info
                        .title
                        .as_deref()
                        .map(|s| Value::String(s.to_owned()));
                    self.save(
                        CostSession {
                            tool: file.info.client.as_str().to_owned(),
                            tool_name: tool_name.to_owned(),
                            id: file.info.id.clone(),
                            title: session_title(title_val.as_ref()),
                            parent_id: file.info.parent_id.clone(),
                            requests: parsed.requests,
                            complete: parsed.complete,
                            excluded_request_ids: None,
                        },
                        false,
                    );
                    self.stamps.insert(stamp_key, stamp_val);
                }
                Err(_) => failed = true,
            }
        }

        let sources = self.sources.clone();
        for source in sources {
            if !source.path.exists() {
                continue;
            }
            match source.format {
                CostSourceFormat::DeepSeek => {
                    if let Ok(all_files) = walk_cost_files(&source.path, &RE_DSH_EXT, 8) {
                        for file in current_deepseek_logs(&all_files) {
                            let skey = file.display().to_string();
                            let ver = file_stamp(&file);
                            if self.stamps.get(&skey).map(String::as_str) == Some(ver.as_str()) {
                                continue;
                            }
                            match read_deepseek_costs(&file, &source) {
                                Ok(list) => {
                                    for s in list {
                                        self.save(s, true);
                                    }
                                    self.stamps.insert(skey, ver);
                                }
                                Err(_) => failed = true,
                            }
                        }
                    } else {
                        failed = true;
                    }
                }
                CostSourceFormat::OpenCode | CostSourceFormat::ZCode => {
                    let wal = PathBuf::from(format!("{}-wal", source.path.display()));
                    let mut parts = vec![file_stamp(&source.path)];
                    if wal.exists() {
                        parts.push(file_stamp(&wal));
                    }
                    let ver = parts.join("|");
                    let skey = source.path.display().to_string();
                    if self.stamps.get(&skey).map(String::as_str) == Some(ver.as_str()) {
                        continue;
                    }
                    match read_sqlite_costs(&source) {
                        Ok(list) => {
                            for s in list {
                                self.save(s, false);
                            }
                            self.stamps.insert(skey, ver);
                        }
                        Err(_) => failed = true,
                    }
                }
                CostSourceFormat::Ledger => {}
            }
        }

        if let Ok(import_files) = walk_cost_files(&self.home.join("cost-imports"), &RE_JSON, 0) {
            for file in import_files {
                let skey = file.display().to_string();
                let ver = file_stamp(&file);
                if self.stamps.get(&skey).map(String::as_str) == Some(ver.as_str()) {
                    continue;
                }
                let loaded = (|| -> Result<Vec<CostSession>> {
                    if fs::metadata(&file)?.len() > 8 * 1024 * 1024 {
                        bail!("Oversized import");
                    }
                    let text = fs::read_to_string(&file)?;
                    let val: Value = serde_json::from_str(&text)?;
                    let Some(raw) = val.as_object() else {
                        bail!("Invalid import");
                    };
                    if raw.get("version").and_then(Value::as_u64) != Some(1) {
                        bail!("Invalid import");
                    }
                    let Some(arr) = raw.get("sessions").and_then(Value::as_array) else {
                        bail!("Invalid import");
                    };
                    if arr.len() > 1000 {
                        bail!("Invalid import");
                    }
                    arr.iter().map(validate_cost_session).collect()
                })();
                match loaded {
                    Ok(list) => {
                        for s in list {
                            self.save(s, false);
                        }
                        self.stamps.insert(skey, ver);
                    }
                    Err(_) => failed = true,
                }
            }
        }

        self.failed = failed || self.invalid_ledger;
        self.scanned_at = Utc::now().timestamp_millis();
        self.initialized = true;
    }

    pub fn report(&mut self, query: &CostQuery) -> Result<CostReport> {
        let now_ms = Utc::now().timestamp_millis();
        cost_range(query, now_ms)?;
        self.refresh(false);
        let sessions: Vec<CostSession> = self.sessions.values().cloned().collect();
        let config = read_prices().unwrap_or_default();
        build_cost_report(
            &sessions,
            &config,
            query,
            None,
            &CostReportOptions {
                now_ms: Some(now_ms),
                loading: !self.initialized,
                failed: self.failed,
            },
        )
    }

    pub fn active_files(&self) -> Vec<SnapshotSession> {
        self.sessions
            .values()
            .filter(|s| !matches!(s.tool.as_str(), "claude" | "codex" | "agy"))
            .map(|s| {
                let latest = s
                    .requests
                    .iter()
                    .filter(|r| !r.at.is_empty() && r.timestamp_known != Some(false))
                    .max_by(|a, b| a.at.cmp(&b.at));
                SnapshotSession {
                    client: s.tool.clone(),
                    id: s.id.clone(),
                    title: s.title.clone(),
                    parent_id: s.parent_id.clone(),
                    cwd: String::new(),
                    model: latest
                        .map(|r| r.model.clone())
                        .unwrap_or_else(|| "unknown".to_owned()),
                    updated_at: latest.map(|r| r.at.clone()).unwrap_or_default(),
                    surface: None,
                    model_name: None,
                    agent: None,
                    selected_model: None,
                }
            })
            .collect()
    }

    pub fn snapshot(&self, identity: &str, view: ContextView) -> Option<HudSnapshot> {
        let session = self
            .active_files()
            .into_iter()
            .find(|s| format!("{}:{}", s.client, s.id) == identity && s.parent_id.is_none())?;
        let main = self
            .sessions
            .get(&session_key_json(&session.client, &session.id))?;

        let mut children: HashSet<String> = HashSet::from([main.id.clone()]);
        for _ in 0..20 {
            let prev = children.len();
            for s in self.sessions.values() {
                if s.tool == main.tool
                    && let Some(ref pid) = s.parent_id
                    && children.contains(pid)
                {
                    children.insert(s.id.clone());
                }
            }
            if children.len() == prev {
                break;
            }
        }

        let agents: Vec<&CostSession> = self
            .sessions
            .values()
            .filter(|s| s.tool == main.tool && s.id != main.id && children.contains(&s.id))
            .collect();
        let mut all_reqs = main.requests.clone();
        for a in &agents {
            all_reqs.extend(a.requests.iter().cloned());
        }
        let rows = merge_requests(&all_reqs);
        let complete = main.complete && agents.iter().all(|a| a.complete);
        let main_ids: HashSet<&str> = main.requests.iter().map(|r| r.id.as_str()).collect();
        let agent_reqs: Vec<RequestUsage> = agents
            .iter()
            .flat_map(|a| a.requests.iter())
            .filter(|r| !main_ids.contains(r.id.as_str()))
            .cloned()
            .collect();
        let prices = read_prices().unwrap_or_default();

        Some(HudSnapshot {
            session,
            context: build_context(BuildContextArgs {
                used: None,
                capacity: None,
                budget: Budget {
                    tokens: None,
                    source: "Client context measurement unavailable".to_owned(),
                    accuracy: Accuracy::Unknown,
                    scope: BudgetScope::Total,
                    disabled: None,
                    prefix_tokens: None,
                },
                categories: BTreeMap::new(),
                buffer: None,
                view,
                at: None,
                reported_percent: None,
                window_estimated: false,
            }),
            totals: SnapshotTotals {
                main: sum_requests(&main.requests, main.complete),
                agents: sum_requests(&agent_reqs, agents.iter().all(|a| a.complete)),
                all: sum_requests(&rows, complete),
                agent_count: agents.len() as u64,
            },
            cache: CacheState {
                state: CacheStatus::Unknown,
                source: "Client cache validity unavailable".to_owned(),
                accuracy: Accuracy::Unknown,
                expires_at: None,
            },
            cost: estimate_cost(&rows, &prices, complete, None),
            native_cost_usd: None,
            activity: None,
            timing: None,
            insights: None,
            quota: None,
            has_request_details: None,
            telemetry: None,
            git: None,
            warnings: Vec::new(),
            captured_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
    }
}
