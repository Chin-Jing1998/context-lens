use crate::orca_session::{
    OrcaSession, default_orca_root, open_read_only_db, orca_local_path, read_orca_session,
    register_wsl_home, run_bounded_cmd, terminal_native_key,
};
use crate::sessions::valid_id;
use crate::settings::read_document;
use chrono::DateTime;
use lens_hud_runtime::paths::{current_env_map, home_of};
use lens_types::display_label;
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const MAX_STATE_BYTES: usize = 262_144;

static RE_ORCA_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w.:-]{1,200}$").unwrap_or_else(|_| unreachable!()));
static RE_PROFILE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z0-9_-]{1,80}$").unwrap_or_else(|_| unreachable!()));
static RE_ORCA_APP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)/Orca\.app/Contents/MacOS/Orca$|^Orca(?:\.exe)?(?:\s|$)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_ORCA_TERM_HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)/Orca Agents\.app/Contents/MacOS/Orca Agents$|^Orca Agents\.exe(?:\s|$)")
        .unwrap_or_else(|_| unreachable!())
});

pub fn is_orca_app(command: &str) -> bool {
    RE_ORCA_APP.is_match(&command.replace('\\', "/"))
}

pub fn is_orca_terminal_host(command: &str) -> bool {
    RE_ORCA_TERM_HOST.is_match(command)
}

pub fn within_workspace(cwd: &str, workspace: &str) -> bool {
    let cwd_p = Path::new(cwd);
    let ws_p = Path::new(workspace);
    if !cwd_p.is_absolute() || !ws_p.is_absolute() {
        return false;
    }
    let res_cwd = fs::canonicalize(cwd_p).unwrap_or_else(|_| cwd_p.to_path_buf());
    let res_ws = fs::canonicalize(ws_p).unwrap_or_else(|_| ws_p.to_path_buf());
    res_cwd.starts_with(&res_ws)
}

static FOREGROUND_CLI: LazyLock<Mutex<Option<PathBuf>>> = LazyLock::new(|| Mutex::new(None));

pub fn use_windows_orca_install(executable: Option<&str>) {
    if !cfg!(windows) {
        return;
    }
    let next = executable.and_then(|exe| {
        let p = Path::new(exe);
        let is_orca = p
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("orca.exe"));
        (p.is_absolute() && is_orca).then(|| {
            p.parent()
                .unwrap_or(p)
                .join("resources")
                .join("bin")
                .join("orca.exe")
        })
    });
    if let Ok(mut guard) = FOREGROUND_CLI.lock() {
        *guard = next;
    }
}

pub fn orca_cli_result(args: &[&str]) -> Map<String, Value> {
    let env = current_env_map();
    let home = home_of(&env);
    let candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![
            home.join("Applications/Orca.app/Contents/Resources/bin/orca"),
            PathBuf::from("/Applications/Orca.app/Contents/Resources/bin/orca"),
        ]
    } else if cfg!(windows) {
        let mut cands = Vec::new();
        if let Ok(guard) = FOREGROUND_CLI.lock()
            && let Some(ref fg) = *guard
        {
            cands.push(fg.clone());
        }
        let local_app = env
            .get("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.clone());
        let prog_files = env
            .get("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
        cands.push(local_app.join("Programs/Orca/resources/bin/orca.exe"));
        cands.push(prog_files.join("Orca/resources/bin/orca.exe"));
        cands
    } else {
        Vec::new()
    };

    let Some(executable) = candidates.into_iter().find(|p| p.exists()) else {
        return Map::new();
    };
    let mut full_args: Vec<&str> = args.to_vec();
    full_args.extend(["--environment", "local", "--json"]);
    let Some(stdout) = run_bounded_cmd(
        &executable,
        &full_args,
        Duration::from_millis(900),
        1024 * 1024,
    ) else {
        return Map::new();
    };
    let Ok(Value::Object(envelope)) = serde_json::from_str::<Value>(&stdout) else {
        return Map::new();
    };
    if envelope.get("ok").and_then(Value::as_bool) == Some(true) {
        envelope
            .get("result")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    } else {
        Map::new()
    }
}

#[derive(Debug, Clone)]
pub struct OrcaWorkspace {
    pub id: String,
    pub cwd: String,
    pub terminals: u64,
    pub wsl_distro: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrcaSelection {
    Terminal { tab_id: String },
    AgentSession { session_id: Option<String> },
    Other,
}

pub fn orca_workspace(data: Option<&Map<String, Value>>) -> Option<OrcaWorkspace> {
    let owned;
    let map = match data {
        Some(d) => d,
        None => {
            owned = orca_cli_result(&["worktree", "ps", "--limit", "100"]);
            &owned
        }
    };
    let worktrees: Vec<&Map<String, Value>> = map
        .get("worktrees")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_object)
        .filter(|row| row.get("isActive").and_then(Value::as_bool) == Some(true))
        .collect();
    if worktrees.len() != 1 {
        return None;
    }
    let active = worktrees[0];
    if active.get("hostId").and_then(Value::as_str) != Some("local")
        || active
            .get("environment")
            .and_then(Value::as_object)
            .and_then(|e| e.get("id"))
            .and_then(Value::as_str)
            != Some("local")
    {
        return None;
    }
    let id = active.get("worktreeId").and_then(Value::as_str)?.to_owned();
    let distro = active
        .get("wslDistro")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let cwd = orca_local_path(
        active.get("path").and_then(Value::as_str),
        distro.as_deref(),
    )?;
    if let Some(ref d) = distro {
        register_wsl_home(d);
    }
    let terminals = active
        .get("liveTerminalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(OrcaWorkspace {
        id,
        cwd,
        terminals,
        wsl_distro: distro,
    })
}

fn visible_group_ids(node: Option<&Value>, depth: usize) -> HashSet<String> {
    if depth > 16 {
        return HashSet::new();
    }
    let Some(entry) = node.and_then(Value::as_object) else {
        return HashSet::new();
    };
    match entry.get("type").and_then(Value::as_str) {
        Some("leaf") => {
            let mut set = HashSet::new();
            if let Some(gid) = entry.get("groupId").and_then(Value::as_str)
                && !gid.is_empty()
            {
                set.insert(gid.to_owned());
            }
            set
        }
        Some("split") => {
            let mut set = visible_group_ids(entry.get("first"), depth + 1);
            set.extend(visible_group_ids(entry.get("second"), depth + 1));
            set
        }
        _ => HashSet::new(),
    }
}

pub fn orca_foreground_selection(
    workspace: &OrcaWorkspace,
    root: Option<&Path>,
) -> Option<OrcaSelection> {
    let default_root = default_orca_root();
    let root = root.or(default_root.as_deref())?;
    let idx = read_document(&root.join("orca-profile-index.json"), false).ok()?;
    let profile = idx
        .get("activeProfileId")
        .and_then(Value::as_str)
        .filter(|p| RE_PROFILE_ID.is_match(p))?;
    let file = root.join("profiles").join(profile).join("profile-state.db");
    if !file.exists() {
        return None;
    }
    let db = open_read_only_db(&file).ok()?;

    let keys: Vec<String> = [
        serde_json::json!(["activeWorktreeId"]),
        serde_json::json!(["activeWorkspaceExecutionHostId"]),
        serde_json::json!(["activeTabId"]),
        serde_json::json!(["activeTabIdByWorktree", workspace.id]),
        serde_json::json!(["activeTabTypeByWorktree", workspace.id]),
        serde_json::json!(["activeGroupIdByWorktree", workspace.id]),
        serde_json::json!(["tabGroups", workspace.id]),
        serde_json::json!(["tabGroupLayouts", workspace.id]),
        serde_json::json!(["unifiedTabs", workspace.id]),
    ]
    .into_iter()
    .map(|v| v.to_string())
    .collect();

    let sql = format!(
        "SELECT part_key, payload FROM profile_state_document_parts \
         WHERE domain='workspaceSession' AND part_key IN (?1,?2,?3,?4,?5,?6,?7,?8,?9) \
         AND length(payload)<={MAX_STATE_BYTES}"
    );
    let mut stmt = db.prepare(&sql).ok()?;
    let mut parts: HashMap<String, Value> = HashMap::new();
    let rows = stmt
        .query_map(
            rusqlite::params![
                &keys[0], &keys[1], &keys[2], &keys[3], &keys[4], &keys[5], &keys[6], &keys[7],
                &keys[8]
            ],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .ok()?;
    for (pk, payload) in rows.flatten() {
        if let Ok(val) = serde_json::from_str::<Value>(&payload) {
            parts.insert(pk, val);
        }
    }

    if parts.len() < 3 || !parts.contains_key(&keys[0]) || !parts.contains_key(&keys[1]) {
        return None;
    }
    let workspace_host = parts.get(&keys[1]);
    let host_is_local = workspace_host.and_then(Value::as_str) == Some("local");
    let host_is_null = workspace_host.is_some_and(Value::is_null);
    if parts.get(&keys[0]).and_then(Value::as_str) != Some(workspace.id.as_str())
        || (!host_is_local && !host_is_null)
    {
        return Some(OrcaSelection::Other);
    }

    let tab_type = parts.get(&keys[4]).and_then(Value::as_str);
    let visible = visible_group_ids(parts.get(&keys[7]), 0);
    let groups: Vec<&Map<String, Value>> = parts
        .get(&keys[6])
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_object)
                .filter(|g| {
                    g.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| visible.is_empty() || visible.contains(id))
                })
                .collect()
        })
        .unwrap_or_default();

    let active_group_id = parts
        .get(&keys[5])
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let matched_groups: Vec<&Map<String, Value>> = match active_group_id {
        Some(ag) => groups
            .iter()
            .copied()
            .filter(|g| g.get("id").and_then(Value::as_str) == Some(ag))
            .collect(),
        None if groups.len() == 1 => groups.clone(),
        None => Vec::new(),
    };
    let group = (matched_groups.len() == 1).then(|| matched_groups[0]);
    let fallback_tab_id = if tab_type == Some("agent-session") && groups.is_empty() {
        parts.get(&keys[3]).and_then(Value::as_str)
    } else {
        None
    };
    let tab_id = group
        .and_then(|g| g.get("activeTabId").and_then(Value::as_str))
        .or(fallback_tab_id);

    let tabs: Vec<&Map<String, Value>> = parts
        .get(&keys[8])
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default();
    let matches: Vec<&Map<String, Value>> = match tab_id.filter(|s| !s.is_empty()) {
        Some(tid) => tabs
            .into_iter()
            .filter(|t| {
                t.get("id").and_then(Value::as_str) == Some(tid)
                    && group.is_none_or(|g| {
                        t.get("groupId")
                            .and_then(Value::as_str)
                            .is_none_or(|tg| Some(tg) == g.get("id").and_then(Value::as_str))
                    })
                    && t.get("worktreeId")
                        .and_then(Value::as_str)
                        .is_none_or(|tw| tw == workspace.id)
            })
            .collect(),
        None => Vec::new(),
    };
    let tab = (matches.len() == 1).then(|| matches[0]);

    let entity_id = tab
        .filter(|t| {
            t.get("executionHostId").and_then(Value::as_str) == Some("local")
                && t.get("contentType").and_then(Value::as_str) == tab_type
        })
        .and_then(|t| t.get("entityId").and_then(Value::as_str))
        .filter(|e| RE_ORCA_ID.is_match(e))
        .map(ToOwned::to_owned);

    if host_is_null {
        let valid_null_host = entity_id.is_some()
            && group.and_then(|g| g.get("worktreeId").and_then(Value::as_str))
                == Some(workspace.id.as_str())
            && tab.and_then(|t| t.get("worktreeId").and_then(Value::as_str))
                == Some(workspace.id.as_str())
            && tab.and_then(|t| t.get("groupId").and_then(Value::as_str))
                == group.and_then(|g| g.get("id").and_then(Value::as_str));
        if !valid_null_host {
            return Some(OrcaSelection::Other);
        }
    }

    if tab_type == Some("agent-session") {
        return Some(OrcaSelection::AgentSession {
            session_id: entity_id,
        });
    }

    if tab_type == Some("terminal") {
        let legacy_tab = parts.get(&keys[2]).and_then(Value::as_str);
        let worktree_tab = parts.get(&keys[3]).and_then(Value::as_str);
        if tab.is_none_or(|t| t.get("contentType").and_then(Value::as_str) != Some("terminal"))
            && worktree_tab.is_some()
            && worktree_tab == legacy_tab
            && let Some(lt) = legacy_tab.filter(|s| RE_ORCA_ID.is_match(s))
        {
            return Some(OrcaSelection::Terminal {
                tab_id: lt.to_owned(),
            });
        }
        if let Some(eid) = entity_id {
            let wt_ok = worktree_tab.is_none()
                || worktree_tab == Some(eid.as_str())
                || worktree_tab == tab.and_then(|t| t.get("id").and_then(Value::as_str));
            if wt_ok {
                return Some(OrcaSelection::Terminal { tab_id: eid });
            }
        }
        return Some(OrcaSelection::Other);
    }

    Some(OrcaSelection::Other)
}

pub fn orca_selected_tab(workspace: &OrcaWorkspace, root: Option<&Path>) -> Option<Option<String>> {
    let selection = orca_foreground_selection(workspace, root)?;
    Some(match selection {
        OrcaSelection::Terminal { tab_id } => Some(tab_id),
        _ => None,
    })
}

pub fn orca_agent_session_key(
    workspace: &OrcaWorkspace,
    session_id: &str,
    root: Option<&Path>,
) -> Option<String> {
    read_orca_session(session_id, Some(&workspace.id), root, false)?.native_key
}

fn selected_panes(node: Option<&Value>, selected_tab: Option<&str>, depth: usize) -> Vec<String> {
    if depth > 16 {
        return Vec::new();
    }
    let Some(entry) = node.and_then(Value::as_object) else {
        return Vec::new();
    };
    if entry.get("type").and_then(Value::as_str) == Some("split") {
        let mut out = selected_panes(entry.get("first"), selected_tab, depth + 1);
        out.extend(selected_panes(entry.get("second"), selected_tab, depth + 1));
        return out;
    }
    let active_tab = entry.get("activeTabId").and_then(Value::as_str);
    if let Some(sel) = selected_tab
        && active_tab != Some(sel)
    {
        return Vec::new();
    }
    let tab = entry
        .get("tabs")
        .and_then(Value::as_array)
        .and_then(|tabs| {
            tabs.iter()
                .filter_map(Value::as_object)
                .find(|t| t.get("tabId").and_then(Value::as_str) == active_tab)
        });
    match (
        tab.and_then(|t| t.get("tabId").and_then(Value::as_str)),
        tab.and_then(|t| t.get("activeLeafId").and_then(Value::as_str)),
    ) {
        (Some(tid), Some(lid)) => vec![format!("{tid}:{lid}")],
        _ => Vec::new(),
    }
}

fn orca_pane_key<F>(
    workspace: &OrcaWorkspace,
    read: &F,
    selected_tab: Option<&str>,
) -> Option<String>
where
    F: Fn(&[&str]) -> Map<String, Value>,
{
    let layout = read(&[
        "terminal",
        "list",
        "--include-visual-layouts",
        "--limit",
        "100",
    ]);
    let visuals = layout.get("visualLayouts").and_then(Value::as_array)?;
    let terminals = layout.get("terminals").and_then(Value::as_array)?;
    let panes: Vec<String> = visuals
        .iter()
        .filter_map(Value::as_object)
        .filter(|r| r.get("worktreeId").and_then(Value::as_str) == Some(workspace.id.as_str()))
        .flat_map(|r| selected_panes(r.get("root"), selected_tab, 0))
        .collect();
    if panes.len() != 1 {
        return None;
    }
    let target_pane = &panes[0];
    let connected = terminals.iter().filter_map(Value::as_object).any(|t| {
        t.get("executionHostId").and_then(Value::as_str) == Some("local")
            && t.get("connected").and_then(Value::as_bool) == Some(true)
            && t.get("worktreeId").and_then(Value::as_str) == Some(workspace.id.as_str())
            && match (
                t.get("tabId").and_then(Value::as_str),
                t.get("leafId").and_then(Value::as_str),
            ) {
                (Some(tid), Some(lid)) => format!("{tid}:{lid}") == *target_pane,
                _ => false,
            }
    });
    connected.then(|| target_pane.clone())
}

pub fn orca_pane_agent_with<F>(
    workspace: &OrcaWorkspace,
    tab: &str,
    read: &F,
    root: Option<&Path>,
) -> Option<OrcaSession>
where
    F: Fn(&[&str]) -> Map<String, Value>,
{
    let pane = orca_pane_key(workspace, read, Some(tab))?;
    let agents_resp = read(&["agent", "list"]);
    let rows = agents_resp.get("agents").and_then(Value::as_array)?;
    let matches: Vec<&Map<String, Value>> = rows
        .iter()
        .filter_map(Value::as_object)
        .filter(|r| {
            r.get("kind").and_then(Value::as_str) == Some("terminal")
                && r.get("hostId").and_then(Value::as_str) == Some("local")
                && r.get("worktreeId").and_then(Value::as_str) == Some(workspace.id.as_str())
                && r.get("paneKey").and_then(Value::as_str) == Some(pane.as_str())
        })
        .collect();
    if matches.len() != 1 {
        return None;
    }
    let row = matches[0];
    let id = row
        .get("orcaSessionId")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))?;
    let agent = display_label(row.get("agent").and_then(Value::as_str), 80, "");
    if agent.is_empty() {
        return None;
    }
    let updated_at = match row.get("updatedAt") {
        Some(Value::Number(n)) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|d| d.timestamp_millis()),
        _ => None,
    };
    let default_root = default_orca_root();
    let eff_root = root.or(default_root.as_deref());
    Some(OrcaSession {
        id: id.to_owned(),
        agent: agent.clone(),
        workspace_id: workspace.id.clone(),
        native_key: terminal_native_key(eff_root, id, &agent, workspace.wsl_distro.as_deref()),
        title: display_label(row.get("title").and_then(Value::as_str), 200, ""),
        state: display_label(row.get("state").and_then(Value::as_str), 32, ""),
        model: String::new(),
        effort: String::new(),
        updated_at,
        created_at: None,
        facts: None,
    })
}

pub fn orca_pane_agent(workspace: &OrcaWorkspace, tab: &str) -> Option<OrcaSession> {
    orca_pane_agent_with(workspace, tab, &orca_cli_result, None)
}

pub fn orca_pane_pid_with<F>(
    workspace: &OrcaWorkspace,
    read: &F,
    selected_tab: Option<&str>,
) -> Option<u32>
where
    F: Fn(&[&str]) -> Map<String, Value>,
{
    let pane = orca_pane_key(workspace, read, selected_tab)?;
    let memory = read(&["diagnostics", "memory"]);
    let row = memory
        .get("worktrees")
        .and_then(Value::as_array)?
        .iter()
        .filter_map(Value::as_object)
        .find(|r| r.get("worktreeId").and_then(Value::as_str) == Some(workspace.id.as_str()))?;
    let mut pids: HashSet<u32> = HashSet::new();
    for val in row.values() {
        if let Some(arr) = val.as_array() {
            for entry in arr.iter().filter_map(Value::as_object) {
                if entry.get("paneKey").and_then(Value::as_str) == Some(pane.as_str())
                    && let Some(p) = entry.get("pid").and_then(Value::as_u64)
                    && p > 1
                    && let Ok(pid32) = u32::try_from(p)
                {
                    pids.insert(pid32);
                }
            }
        }
    }
    (pids.len() == 1).then(|| *pids.iter().next().unwrap_or(&0))
}

pub fn orca_pane_pid(workspace: &OrcaWorkspace, selected_tab: Option<&str>) -> Option<u32> {
    orca_pane_pid_with(workspace, &orca_cli_result, selected_tab)
}
