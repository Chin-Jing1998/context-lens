use chrono_tz::Tz;
use lens_hud_core::ClockConfig;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MAX_TERMINAL_WIDTH: usize = 1000;
const MOVED_INTO_DATA: &[&str] = &["daily-cost.json", "speed-cache", "transcript-cursors"];

#[derive(Debug, Clone)]
pub struct ClaudePaths {
    pub home: PathBuf,
    pub config_dir: PathBuf,
    pub hud_dir: PathBuf,
    pub claude_json: PathBuf,
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub override_path: PathBuf,
    pub undo_path: PathBuf,
    pub heartbeat: PathBuf,
}

#[derive(Debug, Clone)]
pub struct UserPaths {
    pub claude_md: PathBuf,
    pub rules: PathBuf,
    pub settings: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ProjectPaths {
    pub claude_md: PathBuf,
    pub local_md: PathBuf,
    pub mcp_json: PathBuf,
    pub dot_claude_md: Option<PathBuf>,
    pub dot_local_md: PathBuf,
    pub rules: Option<PathBuf>,
    pub settings: Option<PathBuf>,
    pub local_settings: PathBuf,
}

#[derive(Debug, Clone)]
pub struct LogicPaths {
    pub data: PathBuf,
    pub config: PathBuf,
    pub override_path: PathBuf,
    pub heartbeat: PathBuf,
    pub claude_json: PathBuf,
    pub user: UserPaths,
    pub project: Option<ProjectPaths>,
    pub transcript: Option<PathBuf>,
    pub subagents: Option<PathBuf>,
}

#[derive(Debug, Clone, Default)]
pub struct UsagePaths {
    pub read: Option<PathBuf>,
    pub write: Option<PathBuf>,
}

pub fn current_env_map() -> HashMap<String, String> {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.to_string_lossy().into_owned())))
        .collect()
}

pub fn home_of(env: &HashMap<String, String>) -> PathBuf {
    #[cfg(windows)]
    let raw = env
        .get("USERPROFILE")
        .or_else(|| env.get("HOME"))
        .filter(|s| !s.trim().is_empty())
        .cloned();
    #[cfg(not(windows))]
    let raw = env.get("HOME").filter(|s| !s.trim().is_empty()).cloned();

    if let Some(h) = raw {
        return PathBuf::from(h);
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_home(p: &str, home: &Path) -> PathBuf {
    if p == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        return home.join(rest);
    }
    PathBuf::from(p)
}

pub fn resolve_claude_paths(env: &HashMap<String, String>) -> ClaudePaths {
    let home = home_of(env);
    let custom = env
        .get("CLAUDE_CONFIG_DIR")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let config_dir = match custom {
        Some(c) => {
            let expanded = expand_home(c, &home);
            if expanded.is_absolute() {
                expanded
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(&expanded))
                    .unwrap_or(expanded)
            }
        }
        None => home.join(".claude"),
    };
    let hud_dir = config_dir.join("plugins").join("context-lens");
    let claude_json = if custom.is_some() {
        config_dir.join(".claude.json")
    } else {
        home.join(".claude.json")
    };
    ClaudePaths {
        home,
        data_dir: hud_dir.join("data"),
        config_path: hud_dir.join("config.json"),
        override_path: config_dir.join("context-lens.json"),
        undo_path: hud_dir.join("config.undo.json"),
        heartbeat: hud_dir.join("heartbeat.json"),
        config_dir,
        hud_dir,
        claude_json,
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

pub fn logic_paths(
    paths: &ClaudePaths,
    cwd: Option<&str>,
    transcript_path: Option<&str>,
) -> LogicPaths {
    let abs = |p: Option<&str>| -> Option<PathBuf> {
        let s = p?.trim();
        if s.is_empty() {
            return None;
        }
        let pb = PathBuf::from(s);
        pb.is_absolute().then_some(pb)
    };
    let cwd_path = abs(cwd);
    let transcript = abs(transcript_path);
    let user = UserPaths {
        claude_md: paths.config_dir.join("CLAUDE.md"),
        rules: paths.config_dir.join("rules"),
        settings: paths.config_dir.join("settings.json"),
    };
    let project = cwd_path.map(|c| {
        let dir = c.join(".claude");
        let own = !same_path(&dir, &paths.config_dir);
        ProjectPaths {
            claude_md: c.join("CLAUDE.md"),
            local_md: c.join("CLAUDE.local.md"),
            mcp_json: c.join(".mcp.json"),
            dot_claude_md: own.then(|| dir.join("CLAUDE.md")),
            dot_local_md: dir.join("CLAUDE.local.md"),
            rules: own.then(|| dir.join("rules")),
            settings: own.then(|| dir.join("settings.json")),
            local_settings: dir.join("settings.local.json"),
        }
    });
    let subagents = transcript.as_ref().and_then(|t| {
        let parent = t.parent()?;
        let stem = t.file_name()?.to_str()?;
        let base = stem.strip_suffix(".jsonl").unwrap_or(stem);
        Some(parent.join(base).join("subagents"))
    });
    LogicPaths {
        data: paths.data_dir.clone(),
        config: paths.config_path.clone(),
        override_path: paths.override_path.clone(),
        heartbeat: paths.heartbeat.clone(),
        claude_json: paths.claude_json.clone(),
        user,
        project,
        transcript,
        subagents,
    }
}

pub fn set_dir_mode_0700(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

pub fn set_file_mode_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

pub fn create_dir_private(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    set_dir_mode_0700(dir);
    Ok(())
}

/// Creates `data/`, migrates state from older releases into it, and removes any symlinks inside.
pub fn prepare_data_dir(paths: &ClaudePaths) -> std::io::Result<PathBuf> {
    if let Ok(meta) = fs::symlink_metadata(&paths.data_dir)
        && meta.file_type().is_symlink()
    {
        let _ = fs::remove_file(&paths.data_dir);
    }
    create_dir_private(&paths.data_dir)?;
    for name in MOVED_INTO_DATA {
        let from = paths.hud_dir.join(name);
        let to = paths.data_dir.join(name);
        if from.exists() && !to.exists() {
            let _ = fs::rename(&from, &to);
        }
    }
    sweep_symlinks(&paths.data_dir);
    fs::canonicalize(&paths.data_dir)
}

fn sweep_symlinks(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let full = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            let _ = fs::remove_file(&full);
        } else if ft.is_dir() {
            sweep_symlinks(&full);
        }
    }
}

/// Opens a regular file without following symlinks (on Unix via `O_NOFOLLOW`) and enforces a byte cap.
pub fn read_text_nofollow_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut buf = String::new();
    file.take(max_bytes + 1).read_to_string(&mut buf).ok()?;
    if (buf.len() as u64) > max_bytes {
        return None;
    }
    Some(buf)
}

pub fn read_json_object_nofollow(path: &Path, max_bytes: u64) -> Option<Map<String, Value>> {
    let text = read_text_nofollow_bounded(path, max_bytes)?;
    let trimmed = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let val: Value = serde_json::from_str(trimmed).ok()?;
    val.as_object().cloned()
}

pub fn read_text_bounded(path: &Path, max_bytes: u64) -> Option<(String, i64)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let file = File::open(path).ok()?;
    let mut buf = String::new();
    file.take(max_bytes + 1).read_to_string(&mut buf).ok()?;
    if (buf.len() as u64) > max_bytes {
        return None;
    }
    Some((buf, mtime_ms))
}

/// Lightweight reader of raw user settings (`context-lens.json` over `config.json`) used before full render.
pub struct UserSettings {
    override_obj: Option<Map<String, Value>>,
    config_obj: Option<Map<String, Value>>,
}

impl UserSettings {
    pub fn load(paths: &ClaudePaths) -> Self {
        Self {
            override_obj: read_json_object_nofollow(&paths.override_path, 64 * 1024),
            config_obj: read_json_object_nofollow(&paths.config_path, 64 * 1024),
        }
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&Value> {
        for file in [&self.override_obj, &self.config_obj] {
            if let Some(obj) = file
                && let Some(sec) = obj.get(section).and_then(Value::as_object)
                && let Some(val) = sec.get(key)
            {
                return Some(val);
            }
        }
        None
    }

    pub fn get_bool(&self, section: &str, key: &str) -> Option<bool> {
        self.get(section, key).and_then(Value::as_bool)
    }

    pub fn get_str(&self, section: &str, key: &str) -> Option<&str> {
        self.get(section, key).and_then(Value::as_str)
    }
}

pub fn expand_env_vars(raw: &str, env: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(raw.len());
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 2 < bytes.len()
            && bytes[i] == b'$'
            && bytes[i + 1] == b'{'
            && let Some(close_rel) = raw[i + 2..].find('}')
        {
            let name = &raw[i + 2..i + 2 + close_rel];
            let valid = !name.is_empty()
                && name.bytes().enumerate().all(|(idx, b)| {
                    if idx == 0 {
                        b.is_ascii_alphabetic() || b == b'_'
                    } else {
                        b.is_ascii_alphanumeric() || b == b'_'
                    }
                });
            if valid {
                if let Some(val) = env.get(name) {
                    out.push_str(val);
                } else {
                    out.push_str(&raw[i..=i + 2 + close_rel]);
                }
                i += 3 + close_rel;
                continue;
            }
        }
        if let Some(ch) = raw[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

pub fn resolve_usage_paths(
    read_raw: Option<&str>,
    write_raw: Option<&str>,
    home: &Path,
    env: &HashMap<String, String>,
) -> UsagePaths {
    let resolve_one = |val: Option<&str>| -> Option<PathBuf> {
        let trimmed = val?.trim();
        if trimmed.is_empty() {
            return None;
        }
        let expanded = expand_env_vars(trimmed, env);
        let pb = expand_home(&expanded, home);
        pb.is_absolute().then_some(pb)
    };
    let read = resolve_one(read_raw);
    let write = resolve_one(write_raw).filter(|p| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    });
    UsagePaths { read, write }
}

pub fn get_terminal_width(env: &HashMap<String, String>) -> Option<usize> {
    if let Some(cols_str) = env.get("COLUMNS")
        && let Ok(n) = cols_str.trim().parse::<i64>()
        && n > 0
    {
        return Some((n as usize).min(MAX_TERMINAL_WIDTH));
    }
    #[cfg(unix)]
    {
        for fd in [libc::STDOUT_FILENO, libc::STDERR_FILENO] {
            let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
            let rc = unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &mut ws) };
            if rc == 0 && ws.ws_col > 0 {
                return Some((ws.ws_col as usize).min(MAX_TERMINAL_WIDTH));
            }
        }
    }
    None
}

pub fn resolve_clock_config(env: &HashMap<String, String>) -> ClockConfig {
    let tz: Tz = env
        .get("TZ")
        .and_then(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else if t.eq_ignore_ascii_case("UTC") || t == "GMT" || t == "Z" {
                Some(chrono_tz::UTC)
            } else {
                t.parse::<Tz>().ok()
            }
        })
        .or_else(|| {
            iana_time_zone::get_timezone()
                .ok()
                .and_then(|name| name.parse::<Tz>().ok())
        })
        .unwrap_or(chrono_tz::UTC);

    let locale = env
        .get("LC_ALL")
        .filter(|s| !s.is_empty())
        .or_else(|| env.get("LC_TIME").filter(|s| !s.is_empty()))
        .or_else(|| env.get("LANG").filter(|s| !s.is_empty()))
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let locale_zh = locale.starts_with("zh");
    // en_US, en_CA, en_AU, en_PH use 12h by default; most other locales and C/POSIX use 24h.
    let is_12h_default = locale.is_empty()
        || locale.starts_with("en_us")
        || locale.starts_with("en-us")
        || locale.starts_with("en_ca")
        || locale.starts_with("en_au")
        || locale.starts_with("en_ph");
    let locale_24h = !is_12h_default;

    ClockConfig {
        tz,
        locale_24h,
        locale_zh,
    }
}

pub fn sha256_hex(input: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
