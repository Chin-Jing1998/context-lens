#[cfg(target_os = "macos")]
use crate::agy::default_agy_roots;
use crate::agy::is_agy_id;
use crate::claude_desktop::{ClaudeDesktopSessions, default_desktop_roots};
use crate::orca::{
    OrcaSelection, is_orca_app, is_orca_terminal_host, orca_foreground_selection, orca_pane_agent,
    orca_pane_pid, orca_workspace, use_windows_orca_install, within_workspace,
};
use crate::orca_session::{OrcaSession, orca_local_path, read_orca_session, run_bounded_cmd};
use crate::sessions::{SessionFile, valid_id};
use crate::settings::read_document;
use chrono::Utc;
use lens_hud_runtime::paths::{current_env_map, home_of, resolve_claude_paths};
use lens_types::{ActiveCandidate, ActiveResult, SessionSurface, SnapshotSession};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

static RE_CLAUDE_PROC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|/|\s)claude(?:\.exe)?(?:$|\s)|@anthropic-ai/claude-code(?:/|$)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_WIN_AGENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(codex|claude|agy)(?:\.exe)?$").unwrap_or_else(|_| unreachable!())
});
static RE_WIN_RESUME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|\s)(?:resume|--resume|--session-id|--conversation-id)(?:\s+|=)["']?([a-zA-Z0-9_-]{1,100})(?:["']?(?:\s|$))"#)
        .unwrap_or_else(|_| unreachable!())
});
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));
static RE_PS_PID_CMD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+(.+)$").unwrap_or_else(|_| unreachable!()));
#[cfg(target_os = "macos")]
static RE_PS_PID_PPID_COMM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+(\d+)\s+(.+)$").unwrap_or_else(|_| unreachable!()));
static RE_PS_PID_TTY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(\d+)\s+(\S+)").unwrap_or_else(|_| unreachable!()));
static RE_CODEX_RESUME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)^(?:/[^"\r\n]*/)?codex(?:\s+--no-daemon|\s+(?:-c|--config)\s+[a-z0-9_.-]+=(?:"(?:\\.|[^"\\])*"|'[^']*'|[^\s"']+))*\s+resume\s+(.+)$"#,
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_LAST_FLAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\s)--last(?:\s|=|$)").unwrap_or_else(|_| unreachable!()));
static RE_UUID_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:^|\s)([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12})(?:\s|$)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_PID_JSON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+\.json$").unwrap_or_else(|_| unreachable!()));

#[derive(Debug, Clone, Default)]
pub struct VisibleSessionHint {
    pub id: Option<String>,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub tty: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActiveSessionInfo {
    pub id: String,
    pub client: String,
    pub surface: Option<SessionSurface>,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub cwd: String,
    pub last_user_at: Option<i64>,
}

impl ActiveSessionInfo {
    pub fn key(&self) -> String {
        format!("{}:{}", self.client, self.id)
    }

    pub fn from_session_file(f: &SessionFile) -> Self {
        Self {
            id: f.info.id.clone(),
            client: f.info.client.as_str().to_owned(),
            surface: f.info.surface,
            parent_id: f.info.parent_id.clone(),
            title: f.info.title.clone(),
            cwd: f.info.cwd.clone(),
            last_user_at: f.last_user_at,
        }
    }

    pub fn from_snapshot_session(s: &SnapshotSession) -> Self {
        Self {
            id: s.id.clone(),
            client: s.client.clone(),
            surface: s.surface,
            parent_id: s.parent_id.clone(),
            title: s.title.clone(),
            cwd: s.cwd.clone(),
            last_user_at: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WindowsProcess {
    pub process_id: u32,
    pub parent_process_id: u32,
    pub name: String,
    pub command_line: Option<String>,
    pub executable_path: Option<String>,
}

pub fn is_claude_process(command: &str) -> bool {
    RE_CLAUDE_PROC.is_match(&command.replace('\\', "/"))
}

pub fn windows_resume_candidates(
    files: &[ActiveSessionInfo],
    processes: &[WindowsProcess],
) -> Vec<ActiveCandidate> {
    let available: HashSet<String> = files
        .iter()
        .filter(|f| f.parent_id.is_none())
        .map(ActiveSessionInfo::key)
        .collect();
    let mut out = Vec::new();
    for proc in processes {
        if proc.process_id <= 1 {
            continue;
        }
        let Some(client) = RE_WIN_AGENT
            .captures(&proc.name)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_ascii_lowercase())
        else {
            continue;
        };
        let Some(id) = proc
            .command_line
            .as_deref()
            .and_then(|cmd| RE_WIN_RESUME.captures(cmd))
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        else {
            continue;
        };
        if client == "agy" && !is_agy_id(id) {
            continue;
        }
        let key = format!("{client}:{id}");
        if available.contains(&key) {
            out.push(ActiveCandidate {
                key,
                pid: proc.process_id,
                evidence: "Windows 进程显式会话参数".to_owned(),
            });
        }
    }
    out
}

pub fn visible_session(
    files: &[ActiveSessionInfo],
    client: Option<&str>,
    hint: Option<&VisibleSessionHint>,
) -> Option<Option<String>> {
    let hint = hint?;
    let hint_id = hint.id.as_deref().filter(|s| !s.is_empty());
    let hint_title = hint.title.as_deref().filter(|s| !s.is_empty());
    if hint_id.is_none() && hint_title.is_none() {
        return None;
    }
    let eligible: Vec<&ActiveSessionInfo> = files
        .iter()
        .filter(|f| client.is_none_or(|c| f.client == c) && f.parent_id.is_none())
        .collect();
    if let Some(id) = hint_id {
        let matches: Vec<&&ActiveSessionInfo> = eligible.iter().filter(|f| f.id == id).collect();
        return Some((matches.len() == 1).then(|| matches[0].key()));
    }
    client?;
    let title = RE_WS
        .replace_all(hint_title.unwrap_or(""), " ")
        .trim()
        .to_owned();
    let matches: Vec<&&ActiveSessionInfo> = eligible
        .iter()
        .filter(|f| {
            f.title
                .as_deref()
                .map(|t| RE_WS.replace_all(t, " ").trim().to_owned())
                .as_deref()
                == Some(title.as_str())
        })
        .collect();
    Some((matches.len() == 1).then(|| matches[0].key()))
}

pub fn in_process_tree(mut pid: u32, target_pid: u32, parents: &HashMap<u32, u32>) -> bool {
    for _ in 0..30 {
        if pid <= 1 {
            break;
        }
        if pid == target_pid {
            return true;
        }
        pid = parents.get(&pid).copied().unwrap_or(0);
    }
    false
}

pub fn choose_active(
    candidates: &[ActiveCandidate],
    parents: &HashMap<u32, u32>,
    target_pid: Option<u32>,
    activity: &HashMap<String, i64>,
) -> ActiveResult {
    let matching: Vec<&ActiveCandidate> = match target_pid {
        Some(tp) => candidates
            .iter()
            .filter(|c| in_process_tree(c.pid, tp, parents))
            .collect(),
        None => candidates.iter().collect(),
    };
    let mut order: Vec<String> = Vec::new();
    let mut by_key: HashMap<String, ActiveCandidate> = HashMap::new();
    for c in matching {
        if !by_key.contains_key(&c.key) {
            order.push(c.key.clone());
        }
        by_key.insert(c.key.clone(), c.clone());
    }
    let unique: Vec<ActiveCandidate> = order
        .into_iter()
        .filter_map(|k| by_key.remove(&k))
        .collect();

    let mut recent: Vec<&ActiveCandidate> = unique
        .iter()
        .filter(|c| activity.get(&c.key).copied().unwrap_or(0) > 0)
        .collect();
    recent.sort_by(|a, b| {
        activity
            .get(&b.key)
            .copied()
            .unwrap_or(0)
            .cmp(&activity.get(&a.key).copied().unwrap_or(0))
    });
    let latest = if !recent.is_empty()
        && (recent.len() == 1
            || activity.get(&recent[0].key).copied().unwrap_or(0)
                > activity.get(&recent[1].key).copied().unwrap_or(0))
    {
        Some(recent[0])
    } else {
        None
    };

    let selected = if unique.len() == 1 {
        Some(unique[0].key.clone())
    } else {
        latest.map(|c| c.key.clone())
    };
    let reason = if unique.len() == 1 {
        format!("已定位运行中的会话 · {}", unique[0].evidence)
    } else if latest.is_some() {
        "已跟随最近交互的活跃对话".to_owned()
    } else if !unique.is_empty() {
        "正在等待当前对话的活动记录".to_owned()
    } else {
        "等待本机活跃会话".to_owned()
    };

    ActiveResult {
        orca_session: None,
        selected,
        reason,
        candidates: unique,
    }
}

pub fn agy_lock_candidates(
    output: &str,
    directory: &Path,
    commands: &HashMap<u32, String>,
) -> Vec<ActiveCandidate> {
    let mut pid = 0u32;
    let mut result = Vec::new();
    for line in output.split('\n') {
        if let Some(rest) = line.strip_prefix('p') {
            pid = rest.trim().parse::<u32>().unwrap_or(0);
            continue;
        }
        let Some(file_str) = line.strip_prefix('n') else {
            continue;
        };
        if pid == 0 {
            continue;
        }
        let cmd_base = commands
            .get(&pid)
            .and_then(|c| Path::new(c).file_name())
            .and_then(|n| n.to_str());
        if cmd_base != Some("agy") {
            continue;
        }
        let p = Path::new(file_str);
        if p.parent() == Some(directory)
            && file_str.ends_with(".lock")
            && let Some(id) = p.file_stem().and_then(|s| s.to_str())
            && is_agy_id(id)
        {
            result.push(ActiveCandidate {
                key: format!("agy:{id}"),
                pid,
                evidence: "Antigravity CLI 进程持有会话锁".to_owned(),
            });
        }
    }
    result
}

pub fn codex_resume_candidates(
    output: &str,
    files: &[ActiveSessionInfo],
    pids: &HashSet<u32>,
) -> Vec<ActiveCandidate> {
    let ids: HashSet<&str> = files
        .iter()
        .filter(|f| f.client == "codex" && f.parent_id.is_none())
        .map(|f| f.id.as_str())
        .collect();
    let mut out = Vec::new();
    for line in output.split('\n') {
        let Some(row) = RE_PS_PID_CMD.captures(line) else {
            continue;
        };
        let Ok(pid) = row.get(1).map(|m| m.as_str()).unwrap_or("").parse::<u32>() else {
            continue;
        };
        if !pids.contains(&pid) {
            continue;
        }
        let cmd = row.get(2).map(|m| m.as_str()).unwrap_or("");
        let Some(resume) = RE_CODEX_RESUME
            .captures(cmd)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        else {
            continue;
        };
        if RE_LAST_FLAG.is_match(resume) {
            continue;
        }
        let matches: Vec<&str> = RE_UUID_WORD
            .captures_iter(resume)
            .filter_map(|c| c.get(1).map(|m| m.as_str()))
            .collect();
        if matches.len() == 1 && resume.trim_end().ends_with(matches[0]) && ids.contains(matches[0])
        {
            out.push(ActiveCandidate {
                key: format!("codex:{}", matches[0]),
                pid,
                evidence: "Codex 显式恢复会话".to_owned(),
            });
        }
    }
    out
}

pub fn orca_agent_session_result(
    key: Option<&str>,
    available: &HashSet<String>,
    client: Option<&str>,
) -> ActiveResult {
    let selected = key
        .filter(|k| {
            available.contains(*k) && client.is_none_or(|c| k.starts_with(&format!("{c}:")))
        })
        .map(ToOwned::to_owned);
    let reason = if selected.is_some() {
        "已跟随 Orca 前台代理对话"
    } else {
        "等待 Orca 前台唯一会话"
    };
    ActiveResult {
        orca_session: None,
        selected,
        reason: reason.to_owned(),
        candidates: Vec::new(),
    }
}

pub fn orca_chat_active(
    host: Option<&OrcaSession>,
    available: &HashSet<String>,
    client: Option<&str>,
) -> ActiveResult {
    let mut native = orca_agent_session_result(
        host.and_then(|h| h.native_key.as_deref()),
        available,
        client,
    );
    let Some(host) = host else {
        return native;
    };
    if native.selected.is_some() {
        native.orca_session = Some(host.id.clone());
        return native;
    }
    ActiveResult {
        orca_session: None,
        selected: client.is_none().then(|| format!("orca:{}", host.id)),
        reason: "已跟随 Orca 前台代理对话".to_owned(),
        candidates: Vec::new(),
    }
}

pub struct ActiveSessions {
    pane_agent: Option<OrcaSession>,
    windows_orca: HashMap<u32, String>,
    at: i64,
    running: Vec<ActiveCandidate>,
    parents: HashMap<u32, u32>,
    commands: HashMap<u32, String>,
    error: String,
    last_interaction: HashMap<String, i64>,
    desktop: ClaudeDesktopSessions,
}

impl Default for ActiveSessions {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ActiveSessions {
    pub fn new(claude_desktop_roots: Option<Vec<PathBuf>>) -> Self {
        Self {
            pane_agent: None,
            windows_orca: HashMap::new(),
            at: 0,
            running: Vec::new(),
            parents: HashMap::new(),
            commands: HashMap::new(),
            error: String::new(),
            last_interaction: HashMap::new(),
            desktop: ClaudeDesktopSessions::new(
                claude_desktop_roots.unwrap_or_else(default_desktop_roots),
            ),
        }
    }

    pub fn terminal_session(&self, id: &str) -> Option<&OrcaSession> {
        self.pane_agent.as_ref().filter(|p| p.id == id)
    }

    pub fn get(
        &mut self,
        files: &[ActiveSessionInfo],
        client: Option<&str>,
        target_pid: Option<u32>,
        hint: Option<&VisibleSessionHint>,
    ) -> ActiveResult {
        let now_ms = Utc::now().timestamp_millis();
        if client == Some("agy") {
            let desktop: Vec<ActiveSessionInfo> = files
                .iter()
                .filter(|f| {
                    f.client == "agy"
                        && f.surface == Some(SessionSurface::Desktop)
                        && f.parent_id.is_none()
                })
                .cloned()
                .collect();
            let selected = hint
                .and_then(|h| h.id.as_deref())
                .filter(|id| is_agy_id(id))
                .and_then(|id| {
                    let h = VisibleSessionHint {
                        id: Some(id.to_owned()),
                        ..VisibleSessionHint::default()
                    };
                    visible_session(&desktop, client, Some(&h)).flatten()
                });
            let reason = if selected.is_some() {
                "已跟随 Antigravity 桌面对话"
            } else {
                "等待 Antigravity 桌面对话"
            };
            return ActiveResult {
                orca_session: None,
                selected,
                reason: reason.to_owned(),
                candidates: Vec::new(),
            };
        }

        let visible = if client == Some("claude") {
            self.desktop.resolve(files, hint, now_ms)
        } else {
            visible_session(files, client, hint)
        };
        if let Some(vis) = visible {
            let reason = if vis.is_some() {
                "已跟随前台显示的对话"
            } else {
                "当前可见对话尚无本地记录，或标题无法唯一对应"
            };
            return ActiveResult {
                orca_session: None,
                selected: vis,
                reason: reason.to_owned(),
                candidates: Vec::new(),
            };
        }

        if now_ms - self.at > 2000 {
            self.scan(files, now_ms);
        }

        let mut activity: HashMap<String, i64> = files
            .iter()
            .filter(|f| f.parent_id.is_none())
            .filter_map(|f| f.last_user_at.map(|ts| (f.key(), ts)))
            .collect();

        let env = current_env_map();
        let home = home_of(&env);
        let codex_home = env
            .get("CODEX_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        if let Ok(state) = read_document(&codex_home.join(".codex-global-state.json"), false)
            && let Some(times) = state
                .get("electron-persisted-atom-state")
                .and_then(Value::as_object)
                .and_then(|m| m.get("thread-user-activity-times-v1"))
                .and_then(Value::as_object)
        {
            for (raw_key, raw_at) in times {
                let Ok(Value::Array(identity)) = serde_json::from_str::<Value>(raw_key) else {
                    continue;
                };
                if identity.first().and_then(Value::as_str) != Some("local") {
                    continue;
                }
                let Some(sid) = identity
                    .get(1)
                    .and_then(Value::as_str)
                    .filter(|s| valid_id(s))
                else {
                    continue;
                };
                let Some(at_f) = raw_at.as_f64() else {
                    continue;
                };
                if !at_f.is_finite() || at_f > (now_ms + 60_000) as f64 {
                    continue;
                }
                let at_i = at_f as i64;
                let s_key = format!("codex:{sid}");
                let prev = activity.get(&s_key).copied().unwrap_or(0);
                activity.insert(s_key, prev.max(at_i));
            }
        }

        let available: HashSet<String> = files
            .iter()
            .filter(|f| f.parent_id.is_none())
            .map(ActiveSessionInfo::key)
            .collect();

        for candidate in &self.running {
            if available.contains(&candidate.key) {
                let act = activity.get(&candidate.key).copied().unwrap_or(0).max(
                    self.last_interaction
                        .get(&candidate.key)
                        .copied()
                        .unwrap_or(0),
                );
                if act > 0 {
                    activity.insert(candidate.key.clone(), act);
                    self.last_interaction.insert(candidate.key.clone(), act);
                }
            }
        }
        let running_keys: HashSet<&str> = self.running.iter().map(|c| c.key.as_str()).collect();
        self.last_interaction
            .retain(|k, _| running_keys.contains(k.as_str()));

        let mut running: Vec<ActiveCandidate> = self
            .running
            .iter()
            .filter(|c| {
                available.contains(&c.key)
                    && client.is_none_or(|cl| c.key.starts_with(&format!("{cl}:")))
            })
            .cloned()
            .collect();

        if let Some(cwd_hint) = hint.and_then(|h| h.cwd.as_deref()) {
            let matches: Vec<ActiveCandidate> = running
                .iter()
                .filter(|c| {
                    files
                        .iter()
                        .find(|f| f.key() == c.key)
                        .is_some_and(|f| f.cwd == cwd_hint)
                })
                .cloned()
                .collect();
            if !matches.is_empty() {
                running = matches;
            }
        }

        if let Some(tty_hint) = hint.and_then(|h| h.tty.as_deref()) {
            if let Some(rows) = run_bounded_cmd(
                Path::new("/bin/ps"),
                &["-axo", "pid=,tty="],
                Duration::from_millis(1000),
                1024 * 1024,
            ) {
                let tty_pids: HashSet<u32> = rows
                    .split('\n')
                    .filter_map(|line| {
                        let caps = RE_PS_PID_TTY.captures(line)?;
                        if caps.get(2)?.as_str() == tty_hint {
                            caps.get(1)?.as_str().parse::<u32>().ok()
                        } else {
                            None
                        }
                    })
                    .collect();
                running.retain(|c| tty_pids.contains(&c.pid));
            } else {
                running.clear();
            }
        }

        if let Some(tp) = target_pid
            && self.commands.get(&tp).is_some_and(|cmd| is_orca_app(cmd))
        {
            use_windows_orca_install(self.windows_orca.get(&tp).map(String::as_str));
            let workspace = orca_workspace(None);
            let selection = workspace
                .as_ref()
                .and_then(|ws| orca_foreground_selection(ws, None));
            let (Some(workspace), Some(selection)) = (workspace, selection) else {
                return orca_agent_session_result(None, &available, client);
            };
            match selection {
                OrcaSelection::AgentSession { session_id } => {
                    let host = session_id
                        .as_deref()
                        .and_then(|sid| read_orca_session(sid, Some(&workspace.id), None, false));
                    return orca_chat_active(host.as_ref(), &available, client);
                }
                OrcaSelection::Other => {
                    return ActiveResult {
                        orca_session: None,
                        selected: None,
                        candidates: Vec::new(),
                        reason: "等待 Orca 前台唯一会话".to_owned(),
                    };
                }
                OrcaSelection::Terminal { tab_id } => {
                    self.pane_agent = orca_pane_agent(&workspace, &tab_id);
                    if let Some(ref pa) = self.pane_agent
                        && let Some(ref nk) = pa.native_key
                        && available.contains(nk)
                    {
                        return ActiveResult {
                            orca_session: Some(pa.id.clone()),
                            selected: Some(nk.clone()),
                            candidates: Vec::new(),
                            reason: "已跟随 Orca 当前终端会话".to_owned(),
                        };
                    }
                    let owners: Vec<u32> = self
                        .commands
                        .iter()
                        .filter(|(_, cmd)| is_orca_terminal_host(cmd))
                        .map(|(pid, _)| *pid)
                        .collect();
                    let scoped: Vec<ActiveCandidate> = running
                        .iter()
                        .filter(|c| {
                            let local = in_process_tree(c.pid, tp, &self.parents);
                            let file = files.iter().find(|f| f.key() == c.key);
                            file.is_some_and(|f| {
                                let local_cwd =
                                    orca_local_path(Some(&f.cwd), workspace.wsl_distro.as_deref())
                                        .unwrap_or_default();
                                within_workspace(&local_cwd, &workspace.cwd)
                                    && (local
                                        || owners
                                            .iter()
                                            .any(|&op| in_process_tree(c.pid, op, &self.parents)))
                            })
                        })
                        .cloned()
                        .collect();
                    let pane = orca_pane_pid(&workspace, Some(&tab_id));
                    let empty_act = HashMap::new();
                    let mut result = if let Some(p) = pane {
                        choose_active(&scoped, &self.parents, Some(p), &empty_act)
                    } else {
                        choose_active(&[], &self.parents, None, &empty_act)
                    };
                    if let Some(p) = pane
                        && result.candidates.is_empty()
                        && cfg!(target_os = "macos")
                        && (in_process_tree(p, tp, &self.parents)
                            || owners
                                .iter()
                                .any(|&op| in_process_tree(p, op, &self.parents)))
                    {
                        let resumed = self.resumed_codex(files, p, &workspace.cwd);
                        result = choose_active(&resumed, &self.parents, None, &empty_act);
                    }
                    if result.selected.is_none()
                        && let Some(ref pa) = self.pane_agent
                        && client.is_none()
                        && result.candidates.is_empty()
                    {
                        return ActiveResult {
                            orca_session: None,
                            selected: Some(format!("orca:{}", pa.id)),
                            candidates: Vec::new(),
                            reason: "已跟随 Orca 前台终端代理".to_owned(),
                        };
                    }
                    if result.selected.is_none() {
                        result.reason = "等待 Orca 前台唯一会话".to_owned();
                    }
                    return result;
                }
            }
        }

        let mut result = choose_active(&running, &self.parents, target_pid, &activity);
        if result.candidates.len() > 1
            && result.candidates.iter().any(|c| c.key.starts_with("agy:"))
        {
            result.selected = None;
            result.reason = "等待唯一的前台终端会话".to_owned();
        }
        if result.candidates.is_empty() && !self.error.is_empty() {
            result.reason = self.error.clone();
        }
        result
    }

    fn resumed_codex(
        &self,
        files: &[ActiveSessionInfo],
        pane: u32,
        cwd: &str,
    ) -> Vec<ActiveCandidate> {
        let pids: Vec<u32> = self
            .commands
            .iter()
            .filter(|(pid, cmd)| {
                Path::new(cmd).file_name().and_then(|n| n.to_str()) == Some("codex")
                    && in_process_tree(**pid, pane, &self.parents)
            })
            .map(|(pid, _)| *pid)
            .take(24)
            .collect();
        if pids.is_empty() {
            return Vec::new();
        }
        let pid_arg = pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let Some(output) = run_bounded_cmd(
            Path::new("/bin/ps"),
            &["-ww", "-p", &pid_arg, "-o", "pid=,command="],
            Duration::from_millis(700),
            256 * 1024,
        ) else {
            return Vec::new();
        };
        let scoped_files: Vec<ActiveSessionInfo> = files
            .iter()
            .filter(|f| within_workspace(&f.cwd, cwd))
            .cloned()
            .collect();
        let pid_set: HashSet<u32> = pids.into_iter().collect();
        codex_resume_candidates(&output, &scoped_files, &pid_set)
    }

    fn scan(&mut self, files: &[ActiveSessionInfo], now_ms: i64) {
        self.at = now_ms;
        self.running.clear();
        self.parents.clear();
        self.commands.clear();
        self.error.clear();

        if !cfg!(any(target_os = "macos", windows)) {
            self.error = "自动定位目前支持 macOS 和 Windows".to_owned();
            return;
        }

        let keys: HashSet<String> = files
            .iter()
            .filter(|f| f.parent_id.is_none())
            .map(ActiveSessionInfo::key)
            .collect();

        #[cfg(windows)]
        {
            match windows_native::list_processes() {
                Ok(rows) => {
                    self.windows_orca.clear();
                    for row in &rows {
                        if row.name.eq_ignore_ascii_case("orca.exe")
                            && let Some(ref exe) = row.executable_path
                        {
                            self.windows_orca.insert(row.process_id, exe.clone());
                        }
                        if row.process_id < 2 {
                            continue;
                        }
                        self.parents.insert(row.process_id, row.parent_process_id);
                        self.commands.insert(
                            row.process_id,
                            format!("{} {}", row.name, row.command_line.as_deref().unwrap_or("")),
                        );
                    }
                    self.running.extend(windows_resume_candidates(files, &rows));
                    self.running
                        .extend(windows_native::scan_agy_lock_owners(files, &rows));
                }
                Err(_) => {
                    self.error = "无法读取本机进程归属".to_owned();
                    return;
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            let Some(ps) = run_bounded_cmd(
                Path::new("/bin/ps"),
                &["-axo", "pid=,ppid=,comm="],
                Duration::from_millis(1500),
                2 * 1024 * 1024,
            ) else {
                self.error = "无法读取本机进程归属".to_owned();
                return;
            };
            for line in ps.split('\n') {
                if let Some(caps) = RE_PS_PID_PPID_COMM.captures(line)
                    && let (Ok(pid), Ok(ppid)) = (
                        caps.get(1).map(|m| m.as_str()).unwrap_or("").parse::<u32>(),
                        caps.get(2).map(|m| m.as_str()).unwrap_or("").parse::<u32>(),
                    )
                    && let Some(comm) = caps.get(3).map(|m| m.as_str())
                {
                    self.parents.insert(pid, ppid);
                    self.commands.insert(pid, comm.to_owned());
                }
            }
        }

        let env = current_env_map();
        let claude_root = resolve_claude_paths(&env).config_dir.join("sessions");
        if let Ok(entries) = fs::read_dir(&claude_root) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if !RE_PID_JSON.is_match(name_str) {
                    continue;
                }
                if let Ok(data) = read_document(&entry.path(), false)
                    && let Some(sid) = data
                        .get("sessionId")
                        .and_then(Value::as_str)
                        .filter(|s| valid_id(s))
                    && let Some(pid_u64) = data.get("pid").and_then(Value::as_u64)
                    && let Ok(pid) = u32::try_from(pid_u64)
                {
                    let key = format!("claude:{sid}");
                    let cmd = self.commands.get(&pid).map(String::as_str).unwrap_or("");
                    if keys.contains(&key) && is_claude_process(cmd) {
                        self.running.push(ActiveCandidate {
                            key,
                            pid,
                            evidence: "Claude 进程会话登记".to_owned(),
                        });
                    }
                }
            }
        }

        #[cfg(target_os = "macos")]
        {
            let agy_pids: Vec<u32> = self
                .commands
                .iter()
                .filter(|(_, cmd)| {
                    Path::new(cmd).file_name().and_then(|n| n.to_str()) == Some("agy")
                })
                .map(|(pid, _)| *pid)
                .collect();
            if !agy_pids.is_empty()
                && files
                    .iter()
                    .any(|f| f.client == "agy" && f.surface == Some(SessionSurface::Cli))
                && let Some(cli_root) = default_agy_roots().cli
                && let Ok(directory) = fs::canonicalize(cli_root.join("presence"))
            {
                let pid_arg = agy_pids
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(",");
                if let Some(output) = run_bounded_cmd(
                    Path::new("/usr/sbin/lsof"),
                    &["-p", &pid_arg, "-Fpn"],
                    Duration::from_millis(1200),
                    1024 * 1024,
                ) {
                    self.running
                        .extend(agy_lock_candidates(&output, &directory, &self.commands));
                }
            }

            let home = home_of(&env);
            let codex_home = env
                .get("CODEX_HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".codex"));
            let locks = codex_home.join("thread-writer-locks");
            if let Ok(entries) = fs::read_dir(&locks) {
                let mut paths: Vec<String> = entries
                    .flatten()
                    .filter_map(|e| {
                        let name = e.file_name();
                        let s = name.to_str()?;
                        let stem = s.strip_suffix(".lock")?;
                        (valid_id(stem) && keys.contains(&format!("codex:{stem}")))
                            .then(|| e.path().display().to_string())
                    })
                    .take(200)
                    .collect();
                if !paths.is_empty() {
                    let path_set: HashSet<String> = paths.iter().cloned().collect();
                    let mut args: Vec<&str> = vec!["-Fpcn", "--"];
                    args.extend(paths.iter().map(String::as_str));
                    if let Some(output) = run_bounded_cmd(
                        Path::new("/usr/sbin/lsof"),
                        &args,
                        Duration::from_millis(1500),
                        1024 * 1024,
                    ) {
                        let mut pid = 0u32;
                        let mut codex = false;
                        for line in output.split('\n') {
                            if let Some(rest) = line.strip_prefix('p') {
                                pid = rest.trim().parse::<u32>().unwrap_or(0);
                                codex = false;
                            } else if let Some(rest) = line.strip_prefix('c') {
                                codex = rest.to_ascii_lowercase().contains("codex");
                            } else if let Some(rest) = line.strip_prefix('n')
                                && codex
                                && self.parents.contains_key(&pid)
                                && path_set.contains(rest)
                                && let Some(stem) =
                                    Path::new(rest).file_stem().and_then(|s| s.to_str())
                            {
                                self.running.push(ActiveCandidate {
                                    key: format!("codex:{stem}"),
                                    pid,
                                    evidence: "Codex 进程持有会话文件".to_owned(),
                                });
                            }
                        }
                    }
                    paths.clear();
                }
            }
        }
    }
}

#[cfg(windows)]
mod windows_native {
    use super::{ActiveSessionInfo, WindowsProcess};
    use crate::agy::{default_agy_roots, is_agy_id};
    use crate::orca_session::orca_account_roots;
    use anyhow::Result;
    use lens_types::{ActiveCandidate, SessionSurface};
    use std::collections::{HashMap, HashSet};
    use std::ffi::OsStr;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_MORE_DATA, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::RestartManager::{
        RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources, RmStartSession,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };

    fn utf16_cstr_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn query_exe_path(pid: u32) -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
            CloseHandle(handle);
            (ok != 0 && len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
        }
    }

    pub fn list_processes() -> Result<Vec<WindowsProcess>> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                anyhow::bail!("CreateToolhelp32Snapshot failed");
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let pid = entry.th32ProcessID;
                    let name = utf16_cstr_to_string(&entry.szExeFile);
                    let executable_path = (pid >= 2).then(|| query_exe_path(pid)).flatten();
                    out.push(WindowsProcess {
                        process_id: pid,
                        parent_process_id: entry.th32ParentProcessID,
                        name,
                        command_line: executable_path.clone(),
                        executable_path,
                    });
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        Ok(out)
    }

    fn rm_query_pids(files: &[PathBuf]) -> Vec<u32> {
        if files.is_empty() {
            return Vec::new();
        }
        let wide_strings: Vec<Vec<u16>> = files
            .iter()
            .map(|p| {
                OsStr::new(p)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            })
            .collect();
        let ptrs: Vec<*const u16> = wide_strings.iter().map(|w| w.as_ptr()).collect();

        unsafe {
            let mut session: u32 = 0;
            let mut key = [0u16; 64];
            if RmStartSession(&mut session, 0, key.as_mut_ptr()) != ERROR_SUCCESS {
                return Vec::new();
            }
            let mut pids = Vec::new();
            if RmRegisterResources(
                session,
                ptrs.len() as u32,
                ptrs.as_ptr(),
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            ) == ERROR_SUCCESS
            {
                let mut needed: u32 = 0;
                let mut count: u32 = 0;
                let mut reason: u32 = 0;
                let rc = RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    std::ptr::null_mut(),
                    &mut reason,
                );
                if rc == ERROR_MORE_DATA && needed > 0 && needed <= 1024 {
                    count = needed;
                    let mut rows: Vec<RM_PROCESS_INFO> = vec![std::mem::zeroed(); count as usize];
                    if RmGetList(
                        session,
                        &mut needed,
                        &mut count,
                        rows.as_mut_ptr(),
                        &mut reason,
                    ) == ERROR_SUCCESS
                    {
                        for row in rows.iter().take(count as usize) {
                            pids.push(row.Process.dwProcessId);
                        }
                    }
                }
            }
            RmEndSession(session);
            pids
        }
    }

    fn find_owners_recursive(
        files: &[PathBuf],
        target_pids: &HashSet<u32>,
        out: &mut Vec<(PathBuf, u32)>,
    ) {
        if files.is_empty() {
            return;
        }
        let owners: Vec<u32> = rm_query_pids(files)
            .into_iter()
            .filter(|pid| target_pids.contains(pid))
            .collect();
        if owners.is_empty() {
            return;
        }
        if files.len() == 1 {
            for pid in owners {
                out.push((files[0].clone(), pid));
            }
            return;
        }
        let mid = files.len() / 2;
        find_owners_recursive(&files[..mid], target_pids, out);
        find_owners_recursive(&files[mid..], target_pids, out);
    }

    pub fn scan_agy_lock_owners(
        files: &[ActiveSessionInfo],
        rows: &[WindowsProcess],
    ) -> Vec<ActiveCandidate> {
        let agy_pids: HashSet<u32> = rows
            .iter()
            .filter(|r| r.name.eq_ignore_ascii_case("agy.exe"))
            .map(|r| r.process_id)
            .collect();
        let keys: HashSet<String> = files
            .iter()
            .filter(|f| {
                f.client == "agy" && f.surface == Some(SessionSurface::Cli) && f.parent_id.is_none()
            })
            .map(ActiveSessionInfo::key)
            .collect();
        if agy_pids.is_empty() || keys.is_empty() {
            return Vec::new();
        }

        let mut roots = Vec::new();
        if let Some(cli) = default_agy_roots().cli {
            roots.push(cli);
        }
        roots.extend(orca_account_roots(None).agy);
        let mut seen_roots = HashSet::new();
        let mut locks: HashMap<PathBuf, String> = HashMap::new();
        for root in roots {
            if !seen_roots.insert(root.clone()) {
                continue;
            }
            if root.to_string_lossy().starts_with(r"\\") {
                continue;
            }
            let dir = root.join("presence");
            if let Ok(entries) = fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    if !entry.file_type().is_ok_and(|ft| ft.is_file()) {
                        continue;
                    }
                    let name = entry.file_name();
                    let Some(s) = name.to_str() else {
                        continue;
                    };
                    let Some(id) = s.strip_suffix(".lock") else {
                        continue;
                    };
                    let key = format!("agy:{id}");
                    if keys.contains(&key) && is_agy_id(id) {
                        locks.insert(entry.path(), key);
                    }
                }
            }
        }
        if locks.is_empty() {
            return Vec::new();
        }
        let lock_files: Vec<PathBuf> = locks.keys().cloned().collect();
        let mut pairs = Vec::new();
        find_owners_recursive(&lock_files, &agy_pids, &mut pairs);
        pairs
            .into_iter()
            .filter_map(|(file, pid)| {
                let key = locks.get(&file)?.clone();
                Some(ActiveCandidate {
                    key,
                    pid,
                    evidence: "AGY 进程持有会话锁".to_owned(),
                })
            })
            .collect()
    }
}
