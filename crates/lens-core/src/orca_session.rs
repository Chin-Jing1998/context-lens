use crate::context::token_number;
use crate::sessions::valid_id;
use anyhow::Result;
use chrono::Utc;
use lens_hud_runtime::paths::{current_env_map, home_of, sha256_hex};
use lens_types::display_label;
use regex::Regex;
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

static RE_AGY_UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$").unwrap_or_else(|_| unreachable!())
});
static RE_WIN_DRIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z]:[\\/]").unwrap_or_else(|_| unreachable!()));
static RE_WSL_UNC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\\\\(?:wsl\.localhost|wsl\$)\\([^\\]+)\\(.*)$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_DISTRO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w][\w. -]{0,79}$").unwrap_or_else(|_| unreachable!()));

const HANDLE_COLUMNS: &str = "CASE WHEN length(json_extract(record_json,'$.providerHandleChain')) <= 262144 \
    THEN json_extract(record_json,'$.providerHandleChain') END AS handles, \
    json_extract(record_json,'$.lease.provenHandleLinkId') AS proven";

pub fn default_orca_root() -> Option<PathBuf> {
    let env = current_env_map();
    let home = home_of(&env);
    if cfg!(windows) {
        let base = env
            .get("APPDATA")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Roaming"));
        return Some(base.join("orca"));
    }
    if cfg!(target_os = "macos") {
        return Some(
            home.join("Library")
                .join("Application Support")
                .join("orca"),
        );
    }
    None
}

pub fn open_read_only_db(file: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(100))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
    Ok(db)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrcaFactsKind {
    Report,
    Estimate,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct OrcaCategoryFact {
    pub name: String,
    pub tokens: u64,
}

#[derive(Debug, Clone)]
pub struct OrcaFacts {
    pub kind: OrcaFactsKind,
    pub at: i64,
    pub used: Option<u64>,
    pub window: Option<u64>,
    pub percent: Option<f64>,
    pub threshold: Option<u64>,
    pub model: Option<String>,
    pub categories: Vec<OrcaCategoryFact>,
}

#[derive(Debug, Clone)]
pub struct OrcaSession {
    pub id: String,
    pub agent: String,
    pub workspace_id: String,
    pub native_key: Option<String>,
    pub title: String,
    pub model: String,
    pub effort: String,
    pub state: String,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub facts: Option<OrcaFacts>,
}

fn native_key(agent: &str, chain: Option<&Value>, proven: Option<&str>) -> Option<String> {
    let arr = chain?.as_array()?;
    let link = match proven.filter(|s| !s.is_empty()) {
        Some(p) => arr
            .iter()
            .find(|item| item.get("linkId").and_then(Value::as_str) == Some(p)),
        None => arr.last(),
    }?;
    let h = link.get("handle").and_then(Value::as_object)?;
    let mut client = agent;
    let id: Option<&str>;
    if agent == "claude" && h.get("provider").and_then(Value::as_str) == Some("claude") {
        id = h.get("sessionId").and_then(Value::as_str);
    } else if agent == "codex" && h.get("provider").and_then(Value::as_str) == Some("codex") {
        id = h.get("threadId").and_then(Value::as_str);
    } else if h.get("agent").and_then(Value::as_str) == Some(agent)
        || (matches!(agent, "opencode" | "opencode2")
            && matches!(
                h.get("agent").and_then(Value::as_str),
                Some("opencode" | "opencode2")
            ))
    {
        id = h.get("nativeId").and_then(Value::as_str);
        if agent == "antigravity" {
            let s = id?;
            if !RE_AGY_UUID.is_match(s) {
                return None;
            }
            client = "agy";
        }
        if agent == "opencode2" {
            client = "opencode";
        }
    } else {
        id = None;
    }

    let id_str = id.filter(|s| valid_id(s))?;
    if matches!(
        client,
        "claude" | "codex" | "agy" | "opencode" | "mimocode" | "deepseek" | "zcode"
    ) {
        Some(format!("{client}:{id_str}"))
    } else {
        None
    }
}

fn millis_val(val: Option<&Value>) -> Option<i64> {
    let n = token_number(val)?;
    let limit = (Utc::now().timestamp_millis() + 60_000).max(0) as u64;
    (n > 0 && n <= limit).then_some(n as i64)
}

fn millis_i64(val: Option<i64>) -> Option<i64> {
    let n = val?;
    let limit = Utc::now().timestamp_millis() + 60_000;
    (n > 0 && n <= limit).then_some(n)
}

fn context_facts(db: &Connection, id: &str) -> Option<OrcaFacts> {
    let epoch: String = db
        .query_row(
            "SELECT epoch FROM journal_chat_state WHERE session_id = ?1",
            [id],
            |r| r.get(0),
        )
        .ok()?;

    let clear: Option<(i64, Option<i64>)> = db
        .query_row(
            "SELECT sequence, json_extract(payload_json,'$.observedAt') FROM journal_items \
             WHERE session_id=?1 AND epoch=?2 AND root=1 AND hidden=0 AND context_clear=1 \
             ORDER BY sequence DESC LIMIT 1",
            params![id, &epoch],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<i64>>(1).ok().flatten(),
                ))
            },
        )
        .ok();
    let clear_seq = clear.map(|(s, _)| s).unwrap_or(-1);
    let clear_at = clear.and_then(|(_, at)| millis_i64(at));

    let latest = |part: &str| -> Map<String, Value> {
        let sql = format!(
            "SELECT json_extract(payload_json,'$.body.contextUsage.{part}') \
             FROM journal_items WHERE session_id=?1 AND epoch=?2 AND sequence>?3 AND root=1 AND hidden=0 \
             AND kind='turn' AND context_window=1 AND json_type(payload_json,'$.body.contextUsage.{part}')='object' \
             ORDER BY sequence DESC, sequence_index DESC LIMIT 1"
        );
        let raw: Option<String> = db
            .query_row(&sql, params![id, &epoch, clear_seq], |r| r.get(0))
            .ok();
        match raw {
            Some(s) if s.len() <= 262_144 => serde_json::from_str::<Value>(&s)
                .ok()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default(),
            _ => Map::new(),
        }
    };

    let used = latest("used");
    let at = millis_val(used.get("capturedAt")).or(clear_at)?;
    let empty = OrcaFacts {
        kind: OrcaFactsKind::Unknown,
        at,
        used: None,
        window: None,
        percent: None,
        threshold: None,
        model: None,
        categories: Vec::new(),
    };

    let kind_str = used.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind_str == "report" {
        let window = token_number(used.get("windowTokens")).filter(|&w| w > 0);
        let tokens = token_number(used.get("usedTokens"));
        let (Some(win), Some(tok)) = (window, tokens) else {
            return Some(empty);
        };
        let percent = used
            .get("percentage")
            .and_then(Value::as_f64)
            .filter(|p| p.is_finite() && *p >= 0.0);
        let threshold =
            token_number(used.get("autoCompactAtTokens")).filter(|&t| t > 0 && t <= win);
        let categories: Vec<OrcaCategoryFact> = used
            .get("categories")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .take(64)
                    .filter_map(|row| {
                        let obj = row.as_object()?;
                        if obj.get("deferred").and_then(Value::as_bool) == Some(true) {
                            return None;
                        }
                        let name = display_label(obj.get("name").and_then(Value::as_str), 80, "");
                        let count = token_number(obj.get("tokens"))?;
                        (!name.is_empty()).then_some(OrcaCategoryFact {
                            name,
                            tokens: count,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let model_lbl = display_label(used.get("model").and_then(Value::as_str), 256, "");
        return Some(OrcaFacts {
            kind: OrcaFactsKind::Report,
            at,
            used: Some(tok),
            window: Some(win),
            percent,
            threshold,
            model: (!model_lbl.is_empty()).then_some(model_lbl),
            categories,
        });
    }

    if kind_str != "estimate" {
        return Some(empty);
    }

    let usage = used
        .get("usage")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let f1 = token_number(usage.get("inputTokens"));
    let f2 = token_number(usage.get("cacheReadInputTokens"));
    let f3 = token_number(usage.get("cacheCreationInputTokens"));
    let (Some(a), Some(b), Some(c)) = (f1, f2, f3) else {
        return Some(empty);
    };
    let tokens = a.saturating_add(b).saturating_add(c);
    if tokens == 0 || tokens > 9_007_199_254_740_991 {
        return Some(empty);
    }
    let window_obj = latest("window");
    let win = if millis_val(window_obj.get("capturedAt")).is_some() {
        token_number(window_obj.get("tokens")).filter(|&w| w > 0)
    } else {
        None
    };
    Some(OrcaFacts {
        kind: OrcaFactsKind::Estimate,
        at,
        used: Some(tokens),
        window: win,
        percent: None,
        threshold: None,
        model: None,
        categories: Vec::new(),
    })
}

pub fn orca_local_path_for_platform(
    value: Option<&str>,
    distro: Option<&str>,
    is_windows: bool,
) -> Option<String> {
    let val = value?;
    if val.is_empty() || val.contains('\0') {
        return None;
    }
    if !is_windows {
        return val.starts_with('/').then(|| val.to_owned());
    }
    if RE_WIN_DRIVE.is_match(val) {
        return Some(normalize_win32_path(val));
    }
    let unc = RE_WSL_UNC.captures(val);
    let eff_distro = distro.or_else(|| unc.as_ref().and_then(|c| c.get(1)).map(|m| m.as_str()))?;
    if !RE_DISTRO.is_match(eff_distro) {
        return None;
    }
    if let Some(ref c) = unc
        && let Some(m) = c.get(1)
        && !m.as_str().eq_ignore_ascii_case(eff_distro)
    {
        return None;
    }
    let linux = match unc.as_ref().and_then(|c| c.get(2)) {
        Some(rest) => format!("/{}", rest.as_str().replace('\\', "/")),
        None => val.to_owned(),
    };
    if !linux.starts_with('/')
        || linux.starts_with("//")
        || linux.contains('\\')
        || linux.split('/').any(|seg| seg == "..")
    {
        return None;
    }
    let segments: Vec<&str> = linux.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        Some(format!(r"\\wsl.localhost\{eff_distro}\"))
    } else {
        Some(format!(
            r"\\wsl.localhost\{eff_distro}\{}",
            segments.join(r"\")
        ))
    }
}

fn normalize_win32_path(raw: &str) -> String {
    let replaced = raw.replace('/', r"\");
    let mut parts: Vec<&str> = Vec::new();
    let prefix = &replaced[..2];
    let rest = &replaced[2..];
    for seg in rest.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
        } else {
            parts.push(seg);
        }
    }
    if parts.is_empty() {
        format!(r"{prefix}\")
    } else {
        format!(r"{prefix}\{}", parts.join(r"\"))
    }
}

pub fn orca_local_path(value: Option<&str>, distro: Option<&str>) -> Option<String> {
    orca_local_path_for_platform(value, distro, cfg!(windows))
}

static ACTIVE_WSL_HOMES: LazyLock<Mutex<HashMap<String, String>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn run_bounded_cmd(
    exe: &Path,
    args: &[&str],
    timeout: Duration,
    max_bytes: usize,
) -> Option<String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>, ()>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => {
                    let _ = tx.send(Ok(buf));
                    break;
                }
                Ok(n) => {
                    if buf.len() + n > max_bytes {
                        let _ = tx.send(Err(()));
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(_) => {
                    let _ = tx.send(Err(()));
                    break;
                }
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let bytes = match rx.recv_timeout(timeout) {
        Ok(Ok(b)) => b,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                return st
                    .success()
                    .then(|| String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

pub fn register_wsl_home(distro: &str) {
    if !cfg!(windows) || !RE_DISTRO.is_match(distro) {
        return;
    }
    if let Ok(guard) = ACTIVE_WSL_HOMES.lock()
        && guard.contains_key(distro)
    {
        return;
    }
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let launcher = PathBuf::from(sys_root).join("System32").join("wsl.exe");
    let Some(output) = run_bounded_cmd(
        &launcher,
        &[
            "--distribution",
            distro,
            "--exec",
            "/usr/bin/printenv",
            "HOME",
        ],
        Duration::from_millis(900),
        8192,
    ) else {
        return;
    };
    if let Some(home) = orca_local_path(Some(output.trim()), Some(distro))
        && let Ok(mut guard) = ACTIVE_WSL_HOMES.lock()
    {
        guard.insert(distro.to_owned(), home);
    }
}

pub fn terminal_native_key(
    root: Option<&Path>,
    id: &str,
    agent: &str,
    distro: Option<&str>,
) -> Option<String> {
    let root = root?;
    if !valid_id(id) {
        return None;
    }
    let db = open_read_only_db(&root.join("agent-hooks").join("agent-identities.db")).ok()?;
    let mut stmt = db
        .prepare(
            "SELECT DISTINCT provider_session_id, wsl_distro FROM provider_links \
             WHERE orca_session_id=?1 AND execution_host='local' AND agent=?2 LIMIT 2",
        )
        .ok()?;
    let links: Vec<(String, Option<String>)> = stmt
        .query_map(params![id, agent], |r| {
            Ok((
                r.get::<_, String>(0).unwrap_or_default(),
                r.get::<_, Option<String>>(1).ok().flatten(),
            ))
        })
        .ok()?
        .filter_map(Result::ok)
        .collect();
    if links.len() != 1 || !valid_id(&links[0].0) {
        return None;
    }
    if let Some(d) = distro
        && links[0].1.as_deref() != Some(d)
    {
        return None;
    }
    if let Some(ref d) = links[0].1
        && !d.is_empty()
    {
        register_wsl_home(d);
    }
    let chain = serde_json::json!([{ "handle": { "agent": agent, "nativeId": links[0].0 } }]);
    native_key(agent, Some(&chain), None)
}

fn dir_exists(dir: &Path) -> bool {
    fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
}

#[derive(Debug, Clone, Default)]
pub struct OrcaAccountRoots {
    pub claude: Vec<PathBuf>,
    pub codex: Vec<PathBuf>,
    pub agy: Vec<PathBuf>,
    pub agy_sessions: HashMap<PathBuf, String>,
}

pub fn orca_account_roots(root: Option<&Path>) -> OrcaAccountRoots {
    let mut result = OrcaAccountRoots::default();
    if let Ok(guard) = ACTIVE_WSL_HOMES.lock() {
        for home in guard.values() {
            result
                .claude
                .push(PathBuf::from(format!(r"{home}\.claude\projects")));
            result
                .codex
                .push(PathBuf::from(format!(r"{home}\.codex\sessions")));
            result
                .agy
                .push(PathBuf::from(format!(r"{home}\.gemini\antigravity-cli")));
        }
    }
    let default_root = default_orca_root();
    let Some(root) = root.or(default_root.as_deref()) else {
        return result;
    };
    let Ok(db) = open_read_only_db(&root.join("agent-session-domain.db")) else {
        return result;
    };

    if let Ok(mut stmt) = db.prepare(
        "SELECT DISTINCT json_extract(record_json,'$.accountHome.variable'), \
         json_extract(record_json,'$.accountHome.path'), \
         json_extract(record_json,'$.location.wslDistro') \
         FROM agent_session_records WHERE json_extract(record_json,'$.location.executionHostId')='local'",
    ) && let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, Option<String>>(0).ok().flatten(),
            r.get::<_, Option<String>>(1).ok().flatten(),
            r.get::<_, Option<String>>(2).ok().flatten(),
        ))
    }) {
        for (var_opt, home_opt, distro_opt) in rows.flatten() {
            let Some(home) = orca_local_path(home_opt.as_deref(), distro_opt.as_deref()) else {
                continue;
            };
            let home_pb = PathBuf::from(&home);
            match var_opt.as_deref() {
                Some("CLAUDE_CONFIG_DIR") => result.claude.push(home_pb.join("projects")),
                Some("CODEX_HOME") => result.codex.push(home_pb.join("sessions")),
                Some("GEMINI_HOME") => {
                    if home_pb.join("conversation_summaries.db").exists() {
                        result.agy.push(home_pb);
                    } else {
                        result.agy.push(home_pb.join("antigravity-cli"));
                    }
                }
                _ => {}
            }
        }
    }

    let base = root.join("agy-sessions");
    let sql = format!(
        "SELECT session_id, {HANDLE_COLUMNS}, \
         CASE WHEN json_extract(record_json,'$.accountHome.variable')='GEMINI_HOME' \
         THEN json_extract(record_json,'$.accountHome.path') END, \
         json_extract(record_json,'$.location.wslDistro') \
         FROM agent_session_records \
         WHERE session_id=json_extract(record_json,'$.sessionId') \
         AND json_extract(record_json,'$.provider')='antigravity' \
         AND json_extract(record_json,'$.location.executionHostId')='local' \
         AND json_type(record_json,'$.providerHandleChain')='array'"
    );
    if let Ok(mut stmt) = db.prepare(&sql)
        && let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0).unwrap_or_default(),
                r.get::<_, Option<String>>(1).ok().flatten(),
                r.get::<_, Option<String>>(2).ok().flatten(),
                r.get::<_, Option<String>>(3).ok().flatten(),
                r.get::<_, Option<String>>(4).ok().flatten(),
            ))
        })
    {
        for (sid, handles_opt, proven_opt, home_opt, distro_opt) in rows.flatten() {
            if !valid_id(&sid) {
                continue;
            }
            let Some(handles_str) = handles_opt else {
                continue;
            };
            let Ok(handles_val) = serde_json::from_str::<Value>(&handles_str) else {
                continue;
            };
            let Some(key) = native_key("antigravity", Some(&handles_val), proven_opt.as_deref())
            else {
                continue;
            };
            let Some(agy_id) = key.strip_prefix("agy:") else {
                continue;
            };
            let home_local = orca_local_path(home_opt.as_deref(), distro_opt.as_deref());
            let parent = match home_local {
                Some(ref h) if !paths_same_root(Path::new(h), &base) => {
                    PathBuf::from(h).join("sessions")
                }
                _ => base.clone(),
            };
            let hash_prefix = &sha256_hex(sid.as_bytes())[..32];
            let dir = parent.join(hash_prefix);
            if dir_exists(&parent) && dir_exists(&dir) {
                result.agy_sessions.insert(dir, agy_id.to_owned());
            }
        }
    }

    result
}

fn paths_same_root(a: &Path, b: &Path) -> bool {
    // On POSIX, relative between any two absolute paths is never absolute;
    // on Windows, different drive letters/UNC roots have different Prefixes.
    use std::path::Component;
    match (a.components().next(), b.components().next()) {
        (Some(Component::Prefix(pa)), Some(Component::Prefix(pb))) => {
            pa.as_os_str().eq_ignore_ascii_case(pb.as_os_str())
        }
        (Some(Component::RootDir), Some(Component::RootDir)) => true,
        _ => false,
    }
}

pub fn read_orca_session(
    id: &str,
    workspace_id: Option<&str>,
    root: Option<&Path>,
    with_facts: bool,
) -> Option<OrcaSession> {
    let default_root = default_orca_root();
    let root = root.or(default_root.as_deref())?;
    if !valid_id(id) {
        return None;
    }
    let file = root.join("agent-session-domain.db");
    if !file.exists() {
        return None;
    }
    let db = open_read_only_db(&file).ok()?;
    db.execute_batch("BEGIN").ok()?;

    let sql = format!(
        "SELECT session_id, json_extract(record_json,'$.sessionId'), \
         json_extract(record_json,'$.provider'), \
         json_extract(record_json,'$.location.workspaceId'), \
         {HANDLE_COLUMNS}, \
         json_extract(record_json,'$.options.model'), \
         json_extract(record_json,'$.options.effort'), \
         json_extract(record_json,'$.conversationName'), \
         json_extract(record_json,'$.lastTurn.state'), \
         json_extract(record_json,'$.lastTurn.outcome'), \
         json_extract(record_json,'$.createdAt'), \
         json_extract(record_json,'$.updatedAt') \
         FROM agent_session_records WHERE session_id=?1 \
         AND json_extract(record_json,'$.location.executionHostId')='local'"
    );

    let row = db
        .query_row(&sql, [id], |r| {
            Ok((
                r.get::<_, Option<String>>(1).ok().flatten(),
                r.get::<_, Option<String>>(2).ok().flatten(),
                r.get::<_, Option<String>>(3).ok().flatten(),
                r.get::<_, Option<String>>(4).ok().flatten(),
                r.get::<_, Option<String>>(5).ok().flatten(),
                r.get::<_, Option<String>>(6).ok().flatten(),
                r.get::<_, Option<String>>(7).ok().flatten(),
                r.get::<_, Option<String>>(8).ok().flatten(),
                r.get::<_, Option<String>>(9).ok().flatten(),
                r.get::<_, Option<String>>(10).ok().flatten(),
                r.get::<_, Option<i64>>(11).ok().flatten(),
                r.get::<_, Option<i64>>(12).ok().flatten(),
            ))
        })
        .ok()?;

    let (
        rec_id,
        agent_raw,
        ws_id_raw,
        handles_raw,
        proven_raw,
        model_raw,
        effort_raw,
        title_raw,
        state_raw,
        outcome_raw,
        created_raw,
        updated_raw,
    ) = row;

    if rec_id.as_deref() != Some(id) {
        return None;
    }
    let ws_id = ws_id_raw?;
    if let Some(expected_ws) = workspace_id
        && expected_ws != ws_id
    {
        return None;
    }
    let agent = display_label(agent_raw.as_deref(), 80, "");
    if agent.is_empty() {
        return None;
    }
    let handles_val: Value = handles_raw
        .as_deref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Array(Vec::new()));
    let nkey = native_key(&agent, Some(&handles_val), proven_raw.as_deref());
    let raw_state = if matches!(outcome_raw.as_deref(), Some("failure" | "cancellation")) {
        Some("interrupted")
    } else {
        state_raw.as_deref()
    };

    let mut session = OrcaSession {
        id: id.to_owned(),
        workspace_id: ws_id,
        agent,
        native_key: nkey,
        title: display_label(title_raw.as_deref(), 200, ""),
        model: display_label(model_raw.as_deref(), 256, ""),
        effort: display_label(effort_raw.as_deref(), 32, ""),
        state: display_label(raw_state, 32, ""),
        created_at: millis_i64(created_raw),
        updated_at: millis_i64(updated_raw),
        facts: None,
    };

    if with_facts {
        session.facts = context_facts(&db, id);
    }
    Some(session)
}
