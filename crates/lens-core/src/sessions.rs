use crate::context::{percentage_number, token_number};
use crate::quota::claude_quota;
#[cfg(unix)]
use crate::settings::launch_settings;
use crate::settings::{LaunchSettings, atomic_json, lens_home};
use crate::usage::{merge_cumulative, merge_requests};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_hud_core::StdinData;
use lens_hud_runtime::paths::{create_dir_private, current_env_map, home_of, resolve_claude_paths};
use lens_hud_runtime::state::get_output_speed;
use lens_types::{
    Client, QuotaLimit, RequestUsage, SessionInfo, SessionTelemetry, TokenKey, display_label,
    sanitize_display_text,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::Command;
use std::sync::{LazyLock, Mutex};
use std::time::UNIX_EPOCH;

static RE_VALID_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_-]{1,100}$").unwrap_or_else(|_| unreachable!()));
static RE_CODEX_BASE_UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)([0-9a-f]{8}-[0-9a-f-]{27})$").unwrap_or_else(|_| unreachable!())
});
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));
#[cfg(unix)]
static RE_PS_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\s*(\d+)\s+(.+)$").unwrap_or_else(|_| unreachable!()));
#[cfg(unix)]
static RE_CLAUDE_CMD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[/\s])claude(?:\s|$)").unwrap_or_else(|_| unreachable!()));
#[cfg(unix)]
static RE_AUTOCOMPACT_FLAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|\s)--autocompact(?:=|\s+)["']?([\d.kKmM]+|auto)\b"#)
        .unwrap_or_else(|_| unreachable!())
});

pub const NATIVE_CLIENTS: [Client; 3] = [Client::Claude, Client::Codex, Client::Agy];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFile {
    #[serde(flatten)]
    pub info: SessionInfo,
    pub file: PathBuf,
    pub size: u64,
    pub mtime_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_user_at: Option<i64>,
}

pub fn valid_id(id: &str) -> bool {
    RE_VALID_ID.is_match(id)
}

pub fn session_key(client: Client, id: &str) -> String {
    format!("{}:{id}", client.as_str())
}

pub fn session_key_info(info: &SessionInfo) -> String {
    session_key(info.client, &info.id)
}

pub fn data_path(kind: &str, client: Client, id: &str) -> Result<PathBuf> {
    data_path_in(&lens_home(), kind, client, id)
}

pub fn data_path_in(home: &Path, kind: &str, client: Client, id: &str) -> Result<PathBuf> {
    if !valid_id(id) || !matches!(client, Client::Claude | Client::Codex) {
        bail!("Invalid session identifier");
    }
    Ok(home
        .join(kind)
        .join(format!("{}-{id}.json", client.as_str())))
}

pub fn open_readonly_nofollow(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    {
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "symlink rejected",
            ));
        }
    }
    opts.open(path)
}

pub fn metadata_ino(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

pub fn metadata_mtime_ms(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn log_files_recursive(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            log_files_recursive(&path, depth + 1, out);
        } else if ft.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e == "jsonl")
        {
            out.push(path);
        }
    }
}

fn parse_jsonl_records(text: &str) -> Vec<Value> {
    text.split('\n')
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn title_text(value: Option<&Value>) -> String {
    let Some(s) = value.and_then(Value::as_str) else {
        return String::new();
    };
    let clean = sanitize_display_text(s);
    let collapsed = RE_WS.replace_all(&clean, " ");
    collapsed.trim().chars().take(200).collect()
}

pub fn session_title(value: Option<&Value>) -> Option<String> {
    let title = title_text(value);
    (!title.is_empty() && title != "未命名对话").then_some(title)
}

#[derive(Clone)]
struct DiscoveryCacheEntry {
    stamp: String,
    value: SessionFile,
    fallback_title: String,
}

struct DiscoveryCache {
    order: VecDeque<PathBuf>,
    map: HashMap<PathBuf, DiscoveryCacheEntry>,
}

impl DiscoveryCache {
    fn new() -> Self {
        Self {
            order: VecDeque::new(),
            map: HashMap::new(),
        }
    }

    fn get(&self, key: &Path) -> Option<DiscoveryCacheEntry> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: PathBuf, entry: DiscoveryCacheEntry) {
        if !self.map.contains_key(&key) {
            if self.map.len() >= 1000
                && let Some(oldest) = self.order.pop_front()
            {
                self.map.remove(&oldest);
            }
            self.order.push_back(key.clone());
        }
        self.map.insert(key, entry);
    }
}

static DISCOVERY_CACHE: LazyLock<Mutex<DiscoveryCache>> =
    LazyLock::new(|| Mutex::new(DiscoveryCache::new()));

pub fn last_user_activity(entries: &[Value], client: Client) -> Option<i64> {
    let now_limit = Utc::now().timestamp_millis() + 60_000;
    let mut latest = 0i64;
    for event in entries {
        let Some(obj) = event.as_object() else {
            continue;
        };
        let human = match client {
            Client::Codex => {
                obj.get("type").and_then(Value::as_str) == Some("event_msg")
                    && obj
                        .get("payload")
                        .and_then(Value::as_object)
                        .and_then(|p| p.get("type"))
                        .and_then(Value::as_str)
                        == Some("user_message")
            }
            Client::Claude => {
                let content = obj
                    .get("message")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get("content"));
                obj.get("type").and_then(Value::as_str) == Some("user")
                    && obj.get("isMeta").and_then(Value::as_bool) != Some(true)
                    && obj.get("isSidechain").and_then(Value::as_bool) != Some(true)
                    && match content {
                        Some(Value::String(_)) => true,
                        Some(Value::Array(arr)) => arr.iter().any(|part| {
                            part.as_object()
                                .and_then(|p| p.get("type"))
                                .and_then(Value::as_str)
                                == Some("text")
                        }),
                        _ => false,
                    }
            }
            Client::Agy => false,
        };
        if !human {
            continue;
        }
        if let Some(ts) = obj.get("timestamp").and_then(Value::as_str)
            && let Ok(dt) = DateTime::parse_from_rfc3339(ts)
        {
            let at = dt.timestamp_millis();
            if at > 0 && at <= now_limit {
                latest = latest.max(at);
            }
        }
    }
    (latest > 0).then_some(latest)
}

fn codex_titles(root: &Path) -> HashMap<String, String> {
    let mut titles = HashMap::new();
    let Some(parent) = root.parent() else {
        return titles;
    };
    let file = parent.join("session_index.jsonl");
    let Ok(meta) = fs::metadata(&file) else {
        return titles;
    };
    if meta.len() > 8 * 1024 * 1024 {
        return titles;
    }
    let Ok(text) = fs::read_to_string(&file) else {
        return titles;
    };
    for entry in parse_jsonl_records(&text) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let title = title_text(obj.get("thread_name"));
        if let Some(id) = obj.get("id").and_then(Value::as_str)
            && valid_id(id)
            && !title.is_empty()
        {
            titles.insert(id.to_owned(), title);
        }
    }
    titles
}

#[derive(Debug, Clone, Default)]
pub struct SessionRoots {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct AdditionalRoots {
    pub claude: Vec<PathBuf>,
    pub codex: Vec<PathBuf>,
}

fn unique_existing_roots(values: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for val in values {
        if let Ok(real) = fs::canonicalize(&val)
            && seen.insert(real.clone())
        {
            out.push(real);
        }
    }
    out
}

pub fn discover_sessions(
    roots: &SessionRoots,
    additional: Option<&AdditionalRoots>,
) -> Vec<SessionFile> {
    let env = current_env_map();
    let home = home_of(&env);
    let claude_default = resolve_claude_paths(&env).config_dir.join("projects");
    let claude_root = roots.claude.clone().unwrap_or(claude_default);
    let codex_home = env
        .get("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".codex"));
    let codex_root = roots
        .codex
        .clone()
        .unwrap_or_else(|| codex_home.join("sessions"));
    let desktop_claude = home.join(".claude").join("projects");

    let mut claude_roots = vec![claude_root.clone()];
    if roots.claude.is_none() && cfg!(target_os = "macos") && claude_root != desktop_claude {
        claude_roots.push(desktop_claude);
    }
    if let Some(extra) = additional {
        claude_roots.extend(extra.claude.iter().cloned());
    }
    let mut codex_roots = vec![codex_root];
    if let Some(extra) = additional {
        codex_roots.extend(extra.codex.iter().cloned());
    }

    let mut scan_roots: Vec<(Client, PathBuf)> = unique_existing_roots(claude_roots)
        .into_iter()
        .map(|p| (Client::Claude, p))
        .collect();
    scan_roots.extend(
        unique_existing_roots(codex_roots)
            .into_iter()
            .map(|p| (Client::Codex, p)),
    );

    let mut files = Vec::new();

    for (client, root) in scan_roots {
        let titles = if client == Client::Codex {
            codex_titles(&root)
        } else {
            HashMap::new()
        };
        let mut candidates = Vec::new();
        log_files_recursive(&root, 0, &mut candidates);

        for file in candidates {
            let Ok(mut f) = open_readonly_nofollow(&file) else {
                continue;
            };
            let Ok(stat) = f.metadata() else {
                continue;
            };
            if !stat.is_file() {
                continue;
            }
            let size = stat.len();
            let mtime_ms = metadata_mtime_ms(&stat);
            let stamp = format!(
                "{}:{}:{size}:{mtime_ms}",
                client.as_str(),
                metadata_ino(&stat)
            );

            let cached = DISCOVERY_CACHE
                .lock()
                .ok()
                .and_then(|c| c.get(&file))
                .filter(|e| e.stamp == stamp);
            if let Some(hit) = cached {
                let mut val = hit.value;
                if client == Client::Codex {
                    let resolved = titles
                        .get(&val.info.id)
                        .cloned()
                        .filter(|s| !s.is_empty())
                        .or_else(|| (!hit.fallback_title.is_empty()).then_some(hit.fallback_title))
                        .unwrap_or_else(|| "未命名对话".to_owned());
                    val.info.title = Some(resolved);
                }
                files.push(val);
                continue;
            }

            let head_len = (size as usize).min(128 * 1024);
            let mut head_buf = vec![0u8; head_len];
            let head_read = read_some(&mut f, &mut head_buf);
            let prefix = String::from_utf8_lossy(&head_buf[..head_read]).into_owned();

            let mut tail = String::new();
            if size as usize > head_len {
                let tail_len = ((size as usize) - head_len).min(512 * 1024);
                let start = size - (tail_len as u64);
                if f.seek(SeekFrom::Start(start)).is_ok() {
                    let mut tail_buf = vec![0u8; tail_len];
                    let tail_read = read_some(&mut f, &mut tail_buf);
                    let raw_tail = String::from_utf8_lossy(&tail_buf[..tail_read]);
                    if start > head_len as u64 {
                        if let Some(pos) = raw_tail.find('\n') {
                            tail = raw_tail[pos + 1..].to_owned();
                        }
                    } else {
                        tail = raw_tail.into_owned();
                    }
                }
            }
            drop(f);

            let combined = format!("{prefix}\n{tail}");
            let entries = parse_jsonl_records(&combined);
            let meta = match client {
                Client::Codex => entries
                    .iter()
                    .find(|e| e.get("type").and_then(Value::as_str) == Some("session_meta"))
                    .and_then(|e| e.get("payload"))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
                Client::Claude => entries
                    .iter()
                    .find(|e| e.get("cwd").and_then(Value::as_str).is_some())
                    .or_else(|| entries.iter().find(|e| e.get("sessionId").is_some()))
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
                Client::Agy => Map::new(),
            };

            let base = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let id_opt: Option<String> = match client {
                Client::Codex => meta
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .or_else(|| {
                        RE_CODEX_BASE_UUID
                            .captures(base)
                            .and_then(|c| c.get(1))
                            .map(|m| m.as_str().to_owned())
                    }),
                Client::Claude => Some(base.to_owned()),
                Client::Agy => None,
            };
            let Some(id) = id_opt.filter(|s| valid_id(s)) else {
                continue;
            };

            let parent_id: Option<String> = if client == Client::Claude
                && file
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    == Some("subagents")
            {
                file.parent()
                    .and_then(|p| p.parent())
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .filter(|s| valid_id(s))
                    .map(ToOwned::to_owned)
            } else {
                meta.get("source")
                    .and_then(Value::as_object)
                    .and_then(|s| s.get("subagent"))
                    .and_then(Value::as_object)
                    .and_then(|s| s.get("thread_spawn"))
                    .and_then(Value::as_object)
                    .and_then(|s| s.get("parent_thread_id"))
                    .and_then(Value::as_str)
                    .filter(|s| valid_id(s))
                    .map(ToOwned::to_owned)
            };

            let unique_id = if client == Client::Claude
                && let Some(ref pid) = parent_id
            {
                format!("{pid}_{id}")
            } else {
                id.clone()
            };
            if !valid_id(&unique_id) {
                continue;
            }

            let own_title = |event_type: &str, field: &str| -> Option<String> {
                entries
                    .iter()
                    .rev()
                    .find(|e| {
                        e.get("type").and_then(Value::as_str) == Some(event_type)
                            && e.get("sessionId")
                                .and_then(Value::as_str)
                                .is_none_or(|sid| sid == id)
                    })
                    .and_then(|e| session_title(e.get(field)))
            };

            let fallback_title = title_text(meta.get("title"));
            let title = match client {
                Client::Codex => titles
                    .get(&id)
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!fallback_title.is_empty()).then_some(fallback_title.clone())),
                Client::Claude => own_title("custom-title", "customTitle")
                    .or_else(|| own_title("ai-title", "aiTitle")),
                Client::Agy => None,
            };

            let model = if client == Client::Codex {
                entries
                    .iter()
                    .rev()
                    .find(|e| {
                        e.get("type").and_then(Value::as_str) == Some("turn_context")
                            && e.get("payload")
                                .and_then(Value::as_object)
                                .and_then(|p| p.get("model"))
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                    })
                    .and_then(|e| {
                        e.get("payload")
                            .and_then(Value::as_object)
                            .and_then(|p| p.get("model"))
                            .and_then(Value::as_str)
                    })
                    .map(|s| sanitize_display_text(s).chars().take(160).collect())
                    .unwrap_or_default()
            } else {
                String::new()
            };

            let updated_at = DateTime::<Utc>::from_timestamp_millis(mtime_ms)
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let cwd = meta
                .get("cwd")
                .and_then(Value::as_str)
                .map(sanitize_display_text)
                .unwrap_or_default();

            let value = SessionFile {
                info: SessionInfo {
                    id: unique_id,
                    client,
                    cwd,
                    model,
                    updated_at,
                    parent_id,
                    title: Some(title.unwrap_or_else(|| "未命名对话".to_owned())),
                    surface: None,
                    model_name: None,
                },
                file: file.clone(),
                size,
                mtime_ms,
                last_user_at: last_user_activity(&entries, client),
            };

            if let Ok(mut cache) = DISCOVERY_CACHE.lock() {
                cache.insert(
                    file,
                    DiscoveryCacheEntry {
                        stamp,
                        value: value.clone(),
                        fallback_title,
                    },
                );
            }
            files.push(value);
        }
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    for f in &files {
        *counts.entry(session_key_info(&f.info)).or_insert(0) += 1;
    }
    files.retain(|f| counts.get(&session_key_info(&f.info)).copied() == Some(1));
    files.sort_by_key(|a| std::cmp::Reverse(a.mtime_ms));
    files
}

fn read_some(f: &mut File, buf: &mut [u8]) -> usize {
    let mut total = 0;
    while total < buf.len() {
        match f.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    total
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveClaude {
    pub stdin: Value,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch: Option<LaunchSettings>,
    #[serde(default)]
    pub environment: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hud_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<Vec<QuotaLimit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<SessionTelemetry>,
}

const ENV_KEYS: [&str; 3] = [
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "DISABLE_AUTO_COMPACT",
    "DISABLE_COMPACT",
];

pub fn capture_claude(
    stdin: &StdinData,
    launch: Option<&LaunchSettings>,
    hud_window: Option<u64>,
    account: Option<(Option<String>, Option<String>)>,
) {
    let _ = capture_claude_in(&lens_home(), stdin, launch, hud_window, account);
}

pub fn capture_claude_in(
    home: &Path,
    stdin: &StdinData,
    launch: Option<&LaunchSettings>,
    hud_window: Option<u64>,
    account: Option<(Option<String>, Option<String>)>,
) -> Result<()> {
    let Some(sid) = stdin.session_id_str().filter(|s| valid_id(s)) else {
        return Ok(());
    };
    let raw_val = serde_json::to_value(stdin)?;
    let c = raw_val
        .get("context_window")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let u = c
        .get("current_usage")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let pc = raw_val
        .get("prompt_cache")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let current_usage = if c.get("current_usage").is_some_and(Value::is_null) {
        Value::Null
    } else {
        json!({
            "input_tokens": token_number(u.get("input_tokens")),
            "output_tokens": token_number(u.get("output_tokens")),
            "cache_creation_input_tokens": token_number(u.get("cache_creation_input_tokens")),
            "cache_read_input_tokens": token_number(u.get("cache_read_input_tokens")),
        })
    };

    let clean = json!({
        "session_id": sid,
        "cwd": stdin.cwd,
        "model": {
            "id": stdin.model.as_ref().and_then(|m| m.id.clone()),
        },
        "context_window": {
            "context_window_size": token_number(c.get("context_window_size")),
            "used_percentage": percentage_number(c.get("used_percentage")),
            "current_usage": current_usage,
        },
        "cost": {
            "total_cost_usd": stdin.cost.as_ref().and_then(|co| co.total_cost_usd).filter(|v| v.is_finite()),
        },
        "prompt_cache": {
            "warm": pc.get("warm").and_then(Value::as_bool),
            "caching_observed": pc.get("caching_observed").and_then(Value::as_bool),
            "expires_at": pc.get("expires_at").and_then(Value::as_f64).filter(|v| v.is_finite()),
        }
    });

    let mut environment = HashMap::new();
    for key in ENV_KEYS {
        if let Ok(val) = std::env::var(key) {
            environment.insert(key.to_owned(), val);
        }
    }

    let quota_list = claude_quota(raw_val.get("rate_limits"));
    let added_dirs: Vec<String> = stdin
        .workspace
        .as_ref()
        .and_then(|w| w.added_dirs.as_ref())
        .map(|dirs| {
            dirs.iter()
                .take(32)
                .filter_map(|v| v.as_str())
                .map(|s| display_label(Some(s), 1024, ""))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let output_speed = stdin
        .transcript_path
        .as_ref()
        .and_then(|_| get_output_speed(stdin, &home.join("live")));

    let worktree_raw = stdin
        .worktree
        .as_ref()
        .and_then(|w| w.name.as_deref())
        .or_else(|| {
            stdin
                .workspace
                .as_ref()
                .and_then(|w| w.git_worktree.as_deref())
        });
    let (auth_method, auth_user) = account.unwrap_or((None, None));
    let opt_label = |s: Option<&str>, max: usize| {
        let lbl = display_label(s, max, "");
        (!lbl.is_empty()).then_some(lbl)
    };
    let telemetry = SessionTelemetry {
        effort: opt_label(stdin.effort.as_ref().and_then(|e| e.level.as_deref()), 32),
        advisor_model: None,
        output_style: opt_label(
            stdin.output_style.as_ref().and_then(|o| o.name.as_deref()),
            80,
        ),
        output_speed,
        auth_method,
        auth_user,
        launch_dir: opt_label(
            stdin
                .workspace
                .as_ref()
                .and_then(|w| w.project_dir.as_deref()),
            1024,
        ),
        added_dirs: (!added_dirs.is_empty()).then_some(added_dirs),
        worktree: opt_label(worktree_raw, 160),
        ..SessionTelemetry::default()
    };

    let live = LiveClaude {
        stdin: clean,
        at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        launch: launch.cloned(),
        environment,
        hud_window: hud_window.filter(|&w| w > 0 && w <= 9_007_199_254_740_991),
        quota: (!quota_list.is_empty()).then_some(quota_list),
        telemetry: Some(telemetry),
    };

    let target = data_path_in(home, "live", Client::Claude, &sid)?;
    atomic_json(&target, &live)
}

pub fn read_live_claude(session: &SessionInfo) -> Option<LiveClaude> {
    read_live_claude_in(&lens_home(), session)
}

pub fn read_live_claude_in(home: &Path, session: &SessionInfo) -> Option<LiveClaude> {
    let file = data_path_in(home, "live", session.client, &session.id).ok()?;
    let meta = fs::metadata(&file).ok()?;
    if meta.len() > 64_000 {
        return None;
    }
    let raw = fs::read_to_string(&file).ok()?;
    let data: LiveClaude = serde_json::from_str(&raw).ok()?;
    let sid = data.stdin.get("session_id").and_then(Value::as_str)?;
    if sid != session.id {
        return None;
    }
    DateTime::parse_from_rfc3339(&data.at).ok()?;
    Some(data)
}

pub fn claude_launch_settings() -> Option<LaunchSettings> {
    if cfg!(windows) {
        return None;
    }
    #[cfg(unix)]
    {
        let mut pid = unsafe { libc::getppid() } as i32;
        for _ in 0..5 {
            if pid <= 1 {
                break;
            }
            let out = Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "ppid=", "-o", "args="])
                .output()
                .ok()?;
            let text = String::from_utf8_lossy(&out.stdout);
            let Some(caps) = RE_PS_LINE.captures(&text) else {
                break;
            };
            pid = caps.get(1)?.as_str().parse::<i32>().ok()?;
            let args = caps.get(2)?.as_str();
            if !RE_CLAUDE_CMD.is_match(args) {
                continue;
            }
            if let Some(m) = RE_AUTOCOMPACT_FLAG.captures(args)
                && let Some(val) = m.get(1)
            {
                return Some(launch_settings(
                    "claude",
                    &["--autocompact".to_owned(), val.as_str().to_owned()],
                ));
            }
            return Some(LaunchSettings::default());
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointData {
    pub requests: Vec<RequestUsage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cumulative: Option<RequestUsage>,
}

fn valid_checkpoint_row(val: &Value, client: Client) -> Option<RequestUsage> {
    let obj = val.as_object()?;
    let id = obj.get("id").and_then(Value::as_str)?;
    let model = obj.get("model").and_then(Value::as_str)?;
    if id.is_empty() || (client == Client::Claude && model == "<synthetic>") {
        return None;
    }
    let key_names = [
        "input",
        "output",
        "cacheRead",
        "cacheWrite",
        "cacheWrite5m",
        "cacheWrite1h",
        "reasoning",
    ];
    for key in key_names {
        token_number(obj.get(key))?;
    }
    let _ = TokenKey::ALL;
    serde_json::from_value::<RequestUsage>(val.clone()).ok()
}

pub fn checkpoint(
    session: &SessionInfo,
    rows: &[RequestUsage],
    cumulative: Option<&RequestUsage>,
) -> CheckpointData {
    checkpoint_in(&lens_home(), session, rows, cumulative)
}

pub fn checkpoint_in(
    home: &Path,
    session: &SessionInfo,
    rows: &[RequestUsage],
    cumulative: Option<&RequestUsage>,
) -> CheckpointData {
    let Ok(file) = data_path_in(home, "ledger", session.client, &session.id) else {
        return CheckpointData {
            requests: merge_requests(rows),
            cumulative: cumulative.cloned(),
        };
    };
    if let Some(parent) = file.parent() {
        let _ = create_dir_private(parent);
    }
    let lock_path = PathBuf::from(format!("{}.lock", file.display()));
    let lock_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .ok();

    let mut prior: Vec<RequestUsage> = Vec::new();
    let mut previous_total: Option<RequestUsage> = None;

    if let Ok(meta) = fs::metadata(&file)
        && meta.len() < 32 * 1024 * 1024
        && let Ok(text) = fs::read_to_string(&file)
        && let Ok(val) = serde_json::from_str::<Value>(&text)
    {
        if let Some(arr) = val.get("requests").and_then(Value::as_array) {
            prior = arr
                .iter()
                .filter_map(|item| valid_checkpoint_row(item, session.client))
                .collect();
        }
        if let Some(cum) = val.get("cumulative") {
            previous_total = valid_checkpoint_row(cum, session.client);
        }
    }

    let current_ids: HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
    let mut combined: Vec<RequestUsage> = prior
        .iter()
        .filter(|r| !current_ids.contains(r.id.as_str()))
        .cloned()
        .collect();
    combined.extend(rows.iter().cloned());

    let requests = merge_requests(&combined);
    let total = match cumulative {
        Some(c) => Some(merge_cumulative(previous_total.as_ref(), c)),
        None => previous_total.clone(),
    };

    let merged = CheckpointData {
        requests,
        cumulative: total,
    };

    let before = CheckpointData {
        requests: prior,
        cumulative: previous_total,
    };

    if lock_file.is_some() && before != merged {
        let _ = atomic_json(&file, &merged);
    }

    if let Some(f) = lock_file {
        drop(f);
        let _ = fs::remove_file(&lock_path);
    }

    merged
}
