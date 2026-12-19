use crate::active::{ActiveSessionInfo, VisibleSessionHint};
use crate::sessions::{SessionFile, metadata_mtime_ms, open_readonly_nofollow, valid_id};
use chrono::Utc;
use lens_hud_runtime::paths::{current_env_map, home_of};
use lens_types::{Client, SessionSurface, sanitize_display_text};
use regex::Regex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, DirEntry};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const MAX_BYTES: u64 = 256 * 1024;
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 1024;
const MAX_DIRS: usize = 128;
const MAX_ENTRIES: usize = 4096;

static RE_FILE_NAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(local_[a-zA-Z0-9_-]{1,94})\.json$").unwrap_or_else(|_| unreachable!())
});
static RE_LOCAL_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^local_[a-zA-Z0-9_-]{1,94}$").unwrap_or_else(|_| unreachable!()));
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));
static RE_GENERIC_TITLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:Claude(?: Code)?|Code|New (?:chat|conversation|session)|Untitled(?: (?:chat|conversation|session))?|新(?:建)?(?:对话|会话)|未命名(?:对话|会话)?)$")
        .unwrap_or_else(|_| unreachable!())
});

#[derive(Debug, Clone)]
struct DesktopSession {
    session_id: String,
    cli_session_id: String,
    title: String,
    model: String,
}

fn normalize_title(value: &str) -> String {
    RE_WS.replace_all(value, " ").trim().to_owned()
}

pub fn default_desktop_roots() -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let env = current_env_map();
    let home = home_of(&env);
    ["Claude", "Claude-3p"]
        .into_iter()
        .map(|name| {
            home.join("Library")
                .join("Application Support")
                .join(name)
                .join("claude-code-sessions")
        })
        .collect()
}

pub struct ClaudeDesktopSessions {
    roots: Vec<PathBuf>,
    at: Option<i64>,
    rows: Vec<DesktopSession>,
    blocked: HashSet<String>,
    complete: bool,
}

impl ClaudeDesktopSessions {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots,
            at: None,
            rows: Vec::new(),
            blocked: HashSet::new(),
            complete: true,
        }
    }

    pub fn describe(&mut self, files: Vec<SessionFile>, now_ms: i64) -> Vec<SessionFile> {
        if !files
            .iter()
            .any(|f| f.info.client == Client::Claude && f.info.parent_id.is_none())
        {
            return files;
        }
        self.refresh(now_ms);
        if !self.complete {
            return files;
        }
        let mut by_cli: HashMap<&str, Vec<&DesktopSession>> = HashMap::new();
        for row in &self.rows {
            if self.blocked.contains(&row.session_id) {
                continue;
            }
            by_cli
                .entry(row.cli_session_id.as_str())
                .or_default()
                .push(row);
        }

        files
            .into_iter()
            .map(|mut file| {
                if file.info.client != Client::Claude || file.info.parent_id.is_some() {
                    return file;
                }
                let Some(matches) = by_cli.get(file.info.id.as_str()) else {
                    return file;
                };
                if matches.is_empty() {
                    return file;
                }
                let unique_sids: HashSet<&str> =
                    matches.iter().map(|r| r.session_id.as_str()).collect();
                if unique_sids.len() != 1 {
                    return file;
                }
                let titles: Vec<&str> = matches
                    .iter()
                    .map(|r| r.title.as_str())
                    .filter(|s| !s.is_empty())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                let models: Vec<&str> = matches
                    .iter()
                    .map(|r| r.model.as_str())
                    .filter(|s| !s.is_empty())
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .collect();
                file.info.surface = Some(SessionSurface::Desktop);
                let has_real_title = file
                    .info
                    .title
                    .as_deref()
                    .is_some_and(|t| !t.is_empty() && t != "未命名对话");
                if !has_real_title && titles.len() == 1 {
                    file.info.title = Some(titles[0].to_owned());
                }
                if file.info.model.is_empty() && models.len() == 1 {
                    file.info.model = models[0].to_owned();
                }
                file
            })
            .collect()
    }

    pub fn resolve(
        &mut self,
        files: &[ActiveSessionInfo],
        hint: Option<&VisibleSessionHint>,
        now_ms: i64,
    ) -> Option<Option<String>> {
        let hint = hint?;
        let hint_id = hint.id.as_deref().filter(|s| !s.is_empty());
        let hint_title = hint.title.as_deref().filter(|s| !s.is_empty());
        if hint_id.is_none() && hint_title.is_none() {
            return None;
        }
        let eligible: Vec<&ActiveSessionInfo> = files
            .iter()
            .filter(|f| f.client == "claude" && f.parent_id.is_none())
            .collect();

        if let Some(id) = hint_id {
            let direct: Vec<&&ActiveSessionInfo> = eligible.iter().filter(|f| f.id == id).collect();
            if !direct.is_empty() {
                return Some(
                    (direct.len() == 1).then(|| format!("{}:{}", direct[0].client, direct[0].id)),
                );
            }
            if !RE_LOCAL_ID.is_match(id) {
                return Some(None);
            }
        }

        let title = normalize_title(hint_title.unwrap_or(""));
        if hint_id.is_none()
            && (title.is_empty()
                || title.chars().count() > 200
                || RE_GENERIC_TITLE.is_match(&title))
        {
            return Some(None);
        }

        self.refresh(now_ms);
        if !self.complete
            || hint_id.is_some_and(|id| self.blocked.contains(id))
            || (hint_id.is_none() && !self.blocked.is_empty())
        {
            return Some(None);
        }

        let rows: Vec<&DesktopSession> = self
            .rows
            .iter()
            .filter(|row| match hint_id {
                Some(id) => row.session_id == id,
                None => row.title == title,
            })
            .collect();
        if rows.iter().any(|r| self.blocked.contains(&r.session_id)) {
            return Some(None);
        }

        let mut ids: HashSet<&str> = rows.iter().map(|r| r.cli_session_id.as_str()).collect();
        if hint_id.is_none() {
            for file in &eligible {
                if normalize_title(file.title.as_deref().unwrap_or("")) == title {
                    ids.insert(file.id.as_str());
                }
            }
        }
        if ids.len() != 1 {
            return Some(None);
        }
        let matches: Vec<&&ActiveSessionInfo> = eligible
            .iter()
            .filter(|f| ids.contains(f.id.as_str()))
            .collect();
        Some((matches.len() == 1).then(|| format!("{}:{}", matches[0].client, matches[0].id)))
    }

    fn refresh(&mut self, now_ms: i64) {
        if let Some(prev) = self.at
            && now_ms >= prev
            && now_ms - prev < 1000
        {
            return;
        }
        self.at = Some(now_ms);
        self.rows.clear();
        self.blocked.clear();
        self.complete = true;

        let mut entries = 0usize;
        let mut directories = 0usize;
        let mut records = 0usize;
        let mut bytes = 0u64;

        let res: Result<(), ()> = (|| {
            if self.roots.len() > 2 {
                return Err(());
            }
            let mut read_children = |dir: &Path| -> Result<Vec<DirEntry>, ()> {
                let stat = match fs::symlink_metadata(dir) {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                    Err(_) => return Err(()),
                };
                if !stat.is_dir() || stat.file_type().is_symlink() {
                    return Ok(Vec::new());
                }
                directories += 1;
                if directories > MAX_DIRS {
                    return Err(());
                }
                let mut result = Vec::new();
                let iter = fs::read_dir(dir).map_err(|_| ())?;
                for item in iter {
                    let entry = item.map_err(|_| ())?;
                    entries += 1;
                    if entries > MAX_ENTRIES {
                        return Err(());
                    }
                    result.push(entry);
                }
                Ok(result)
            };

            for root in &self.roots {
                let accounts = read_children(root)?;
                if accounts.is_empty() {
                    continue;
                }
                let real_root = fs::canonicalize(root).map_err(|_| ())?;
                for account in accounts {
                    let Ok(ft) = account.file_type() else {
                        continue;
                    };
                    if !ft.is_dir() || ft.is_symlink() {
                        continue;
                    }
                    let account_path = account.path();
                    for org in read_children(&account_path)? {
                        let Ok(oft) = org.file_type() else {
                            continue;
                        };
                        if !oft.is_dir() || oft.is_symlink() {
                            continue;
                        }
                        let org_path = org.path();
                        for entry in read_children(&org_path)? {
                            let name = entry.file_name();
                            let Some(name_str) = name.to_str() else {
                                continue;
                            };
                            let Some(id) = RE_FILE_NAME
                                .captures(name_str)
                                .and_then(|c| c.get(1))
                                .map(|m| m.as_str().to_owned())
                            else {
                                continue;
                            };
                            records += 1;
                            if records > MAX_RECORDS {
                                return Err(());
                            }

                            let file_path = entry.path();
                            let parsed = read_desktop_record(
                                &entry, &file_path, &real_root, &id, &mut bytes,
                            );
                            if bytes > MAX_TOTAL_BYTES {
                                return Err(());
                            }
                            match parsed {
                                Ok(row) => self.rows.push(row),
                                Err(()) => {
                                    self.blocked.insert(id);
                                }
                            }
                        }
                    }
                }
            }

            let mut identities: HashMap<String, String> = HashMap::new();
            for row in &self.rows {
                if let Some(prev) = identities.get(&row.session_id)
                    && prev != &row.cli_session_id
                {
                    self.blocked.insert(row.session_id.clone());
                }
                identities.insert(row.session_id.clone(), row.cli_session_id.clone());
            }
            Ok(())
        })();

        if res.is_err() {
            self.rows.clear();
            self.blocked.clear();
            self.complete = false;
        }
    }
}

fn read_desktop_record(
    entry: &DirEntry,
    file_path: &Path,
    real_root: &Path,
    id: &str,
    bytes: &mut u64,
) -> Result<DesktopSession, ()> {
    let ft = entry.file_type().map_err(|_| ())?;
    if !ft.is_file() || ft.is_symlink() {
        return Err(());
    }
    let real_file = fs::canonicalize(file_path).map_err(|_| ())?;
    if !real_file.starts_with(real_root) {
        return Err(());
    }
    let f = open_readonly_nofollow(file_path).map_err(|_| ())?;
    let before = f.metadata().map_err(|_| ())?;
    if !before.is_file() || before.len() > MAX_BYTES {
        return Err(());
    }
    let expected = before.len();
    *bytes = bytes.saturating_add(expected);
    if *bytes > MAX_TOTAL_BYTES {
        return Err(());
    }
    let mut buf = Vec::with_capacity((expected as usize).saturating_add(1));
    (&f).take(expected.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| ())?;
    let after = f.metadata().map_err(|_| ())?;
    if buf.len() as u64 != expected
        || after.len() != expected
        || metadata_mtime_ms(&after) != metadata_mtime_ms(&before)
    {
        return Err(());
    }
    let text = std::str::from_utf8(&buf).map_err(|_| ())?;
    let data: Value = serde_json::from_str(text).map_err(|_| ())?;
    let obj = data.as_object().ok_or(())?;
    if obj.get("sessionId").and_then(Value::as_str) != Some(id) {
        return Err(());
    }
    let cli_session_id = obj
        .get("cliSessionId")
        .and_then(Value::as_str)
        .filter(|s| valid_id(s))
        .ok_or(())?
        .to_owned();
    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| s.chars().count() <= 200)
        .map(|s| normalize_title(&sanitize_display_text(s)))
        .unwrap_or_default();
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| s.chars().count() <= 160)
        .map(sanitize_display_text)
        .unwrap_or_default();

    Ok(DesktopSession {
        session_id: id.to_owned(),
        cli_session_id,
        title,
        model,
    })
}

static GLOBAL_DESKTOP: LazyLock<Mutex<ClaudeDesktopSessions>> =
    LazyLock::new(|| Mutex::new(ClaudeDesktopSessions::new(default_desktop_roots())));

pub fn describe_claude_desktop(files: Vec<SessionFile>) -> Vec<SessionFile> {
    let now = Utc::now().timestamp_millis();
    match GLOBAL_DESKTOP.lock() {
        Ok(mut guard) => guard.describe(files, now),
        Err(_) => files,
    }
}

pub fn resolve_claude_desktop(
    files: &[ActiveSessionInfo],
    hint: Option<&VisibleSessionHint>,
) -> Option<Option<String>> {
    let now = Utc::now().timestamp_millis();
    GLOBAL_DESKTOP
        .lock()
        .ok()
        .and_then(|mut guard| guard.resolve(files, hint, now))
}
