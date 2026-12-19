use crate::paths::{UsagePaths, UserSettings, read_text_bounded, set_file_mode_0600};
use lens_hud_core::parsers::{
    UsageTarget, WrittenSnapshot, get_memory_usage, github_ref_url, parse_git_numstat,
    parse_git_status, parse_jj_output, parse_linux_meminfo, parse_vm_stat,
};
use lens_hud_core::{GitRepoIdentity, HudConfig, MemoryInfo};
use lens_types::{GitStatus, LineDiff};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const GIT_MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const JJ_MAX_OUTPUT_BYTES: usize = 16 * 1024;
const EXTRA_MAX_OUTPUT_BYTES: usize = 10 * 1024;

pub const JJ_ARGS: &[&str] = &[
    "--ignore-working-copy",
    "--at-operation=@",
    "--no-pager",
    "log",
    "-r",
    "@",
    "--no-graph",
    "--color",
    "never",
    "-T",
    concat!(
        r#"change_id.shortest(8) ++ "\x1f" ++ self.local_bookmarks().map(|bookmark| bookmark.name()).join("\x1e") ++ "\x1f" ++ "#,
        r#"if(self.empty(), "0", "1") ++ "\x1f" ++ if(self.conflict(), "1", "0")"#
    ),
];

static RE_SAFE_FILTER_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w.-]+$").unwrap_or_else(|_| unreachable!()));
static RE_DETACHED_OID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9a-f]{7,}$").unwrap_or_else(|_| unreachable!()));

pub trait ProbeRunner: Send + Sync {
    fn ask(&self, names: &[&str]) -> HashMap<String, Value>;
}

/// Replays recorded facts without spawning any external process (used by corpus & report).
pub struct ReplayProbeRunner {
    facts: HashMap<String, Value>,
}

impl ReplayProbeRunner {
    pub fn new(facts: HashMap<String, Value>) -> Self {
        Self { facts }
    }

    pub fn empty() -> Self {
        Self {
            facts: HashMap::new(),
        }
    }
}

impl ProbeRunner for ReplayProbeRunner {
    fn ask(&self, names: &[&str]) -> HashMap<String, Value> {
        let mut out = HashMap::new();
        for name in names {
            if let Some(v) = self.facts.get(*name) {
                out.insert((*name).to_owned(), v.clone());
            }
        }
        out
    }
}

pub fn is_extra_cmd_allowed(env: &HashMap<String, String>) -> bool {
    let Some(raw) = env.get("CONTEXT_LENS_ALLOW_EXTRA_CMD") else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn parse_extra_cmd_arg(argv: &[String], env: &HashMap<String, String>) -> Option<String> {
    if !is_extra_cmd_allowed(env) {
        return None;
    }
    for (idx, arg) in argv.iter().enumerate() {
        if arg == "--extra-cmd" {
            return argv.get(idx + 1).filter(|s| !s.is_empty()).cloned();
        }
        if let Some(rest) = arg.strip_prefix("--extra-cmd=") {
            return (!rest.is_empty()).then(|| rest.to_owned());
        }
    }
    None
}

pub fn probes_to_start(settings: &UserSettings) -> Vec<&'static str> {
    if settings.get_bool("gitStatus", "enabled") == Some(false)
        || settings.get_bool("jjStatus", "enabled") == Some(true)
    {
        Vec::new()
    } else {
        vec!["git.status"]
    }
}

/// System32\taskkill.exe under a drive-absolute SystemRoot.
pub fn resolve_taskkill_path(env: &HashMap<String, String>) -> Option<String> {
    let sys_root = env.get("SystemRoot").or_else(|| env.get("SYSTEMROOT"))?;
    if sys_root.is_empty() || sys_root.contains('\0') {
        return None;
    }
    let bytes = sys_root.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || (bytes[2] != b'\\' && bytes[2] != b'/')
    {
        return None;
    }
    let cleaned = sys_root.trim_end_matches(['\\', '/']);
    Some(format!("{cleaned}\\System32\\taskkill.exe"))
}

/// Resolves `<name>.exe` from absolute PATH entries only (never repo CWD).
pub fn resolve_windows_executable(name: &str, env: &HashMap<String, String>) -> Option<PathBuf> {
    let path_val = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("path"))
        .map(|(_, v)| v.as_str())?;
    for raw_entry in path_val.split(';') {
        let entry = raw_entry.trim().trim_matches('"');
        if entry.is_empty() || entry.contains('\0') {
            continue;
        }
        let pb = PathBuf::from(entry);
        if !pb.is_absolute() {
            continue;
        }
        let candidate = pb.join(format!("{name}.exe"));
        if let Ok(resolved) = fs::canonicalize(&candidate)
            && fs::metadata(&resolved).is_ok_and(|m| m.is_file())
        {
            return Some(resolved);
        }
    }
    None
}

fn kill_child_tree(child: &mut Child, env: &HashMap<String, String>) {
    #[cfg(windows)]
    {
        let pid = child.id();
        if let Some(taskkill) = resolve_taskkill_path(env) {
            let _ = Command::new(taskkill)
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = env;
    }
    let _ = child.kill();
    let _ = child.wait();
}

enum CmdOutcome {
    Ok(String),
    Timeout,
    Failed,
}

fn run_command_bounded(
    mut cmd: Command,
    timeout: Duration,
    max_bytes: usize,
    env: &HashMap<String, String>,
) -> CmdOutcome {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let Ok(mut child) = cmd.spawn() else {
        return CmdOutcome::Failed;
    };
    let Some(mut stdout) = child.stdout.take() else {
        kill_child_tree(&mut child, env);
        return CmdOutcome::Failed;
    };

    let (tx, rx) = std::sync::mpsc::channel::<Result<Vec<u8>, ()>>();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 8192];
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
    let output_bytes = match rx.recv_timeout(timeout) {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(())) => {
            kill_child_tree(&mut child, env);
            return CmdOutcome::Failed;
        }
        Err(_) => {
            kill_child_tree(&mut child, env);
            return CmdOutcome::Timeout;
        }
    };

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    CmdOutcome::Ok(String::from_utf8_lossy(&output_bytes).into_owned())
                } else {
                    CmdOutcome::Failed
                };
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    kill_child_tree(&mut child, env);
                    return CmdOutcome::Timeout;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => {
                kill_child_tree(&mut child, env);
                return CmdOutcome::Failed;
            }
        }
    }
}

fn build_git_command(
    cwd: &Path,
    args: &[String],
    env: &HashMap<String, String>,
) -> Option<Command> {
    #[cfg(windows)]
    let exe = resolve_windows_executable("git", env)?;
    #[cfg(not(windows))]
    let exe = PathBuf::from("git");

    let mut cmd = Command::new(exe);
    cmd.current_dir(cwd).args(args);
    cmd.env_clear();
    cmd.envs(env);
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "Never")
        .env("GIT_NO_LAZY_FETCH", "1");
    Some(cmd)
}

fn run_git_raw(
    cwd: &Path,
    args: &[String],
    timeout_ms: u64,
    env: &HashMap<String, String>,
) -> CmdOutcome {
    let Some(cmd) = build_git_command(cwd, args, env) else {
        return CmdOutcome::Failed;
    };
    run_command_bounded(
        cmd,
        Duration::from_millis(timeout_ms),
        GIT_MAX_OUTPUT_BYTES,
        env,
    )
}

/// Defuses untrusted repository git config (`fsmonitor`, network protocols, local `filter.*` drivers).
fn untrusted_config_overrides(
    cwd: &Path,
    env: &HashMap<String, String>,
) -> Result<Vec<String>, ()> {
    let mut overrides: Vec<String> = vec![
        "-c".to_owned(),
        "core.quotePath=false".to_owned(),
        "--no-optional-locks".to_owned(),
        "-c".to_owned(),
        "core.fsmonitor=false".to_owned(),
        "-c".to_owned(),
        "protocol.allow=never".to_owned(),
    ];
    let list_args: Vec<String> = ["config", "--show-scope", "--null", "--includes", "--list"]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    let listed = match run_git_raw(cwd, &list_args, 1000, env) {
        CmdOutcome::Ok(s) => s,
        _ => return Err(()),
    };
    let mut drivers: HashSet<String> = HashSet::new();
    let fields: Vec<&str> = listed.split('\0').collect();
    let mut i = 0;
    while i + 1 < fields.len() {
        let scope = fields[i];
        let entry = fields[i + 1];
        i += 2;
        if scope == "global" || scope == "system" {
            continue;
        }
        let key = entry.split('\n').next().unwrap_or("");
        if let Some(rest) = key.strip_prefix("filter.")
            && let Some(dot) = rest.rfind('.')
        {
            let name = &rest[..dot];
            if !RE_SAFE_FILTER_NAME.is_match(name) {
                return Err(());
            }
            drivers.insert(name.to_owned());
        }
    }
    for name in drivers {
        overrides.push("-c".to_owned());
        overrides.push(format!("filter.{name}.clean="));
        overrides.push("-c".to_owned());
        overrides.push(format!("filter.{name}.process="));
        overrides.push("-c".to_owned());
        overrides.push(format!("filter.{name}.required=false"));
    }
    Ok(overrides)
}

fn real_directory(cwd: &Path) -> Option<PathBuf> {
    let resolved = fs::canonicalize(cwd).ok()?;
    let meta = fs::symlink_metadata(&resolved).ok()?;
    meta.is_dir().then_some(resolved)
}

pub fn is_jj_repo(cwd: &Path) -> bool {
    let Some(mut dir) = real_directory(cwd) else {
        return false;
    };
    for _ in 0..64 {
        if let Ok(m) = fs::symlink_metadata(dir.join(".jj"))
            && m.is_dir()
        {
            return true;
        }
        if fs::symlink_metadata(dir.join(".git")).is_ok() {
            return false;
        }
        match dir.parent() {
            Some(p) if p != dir => dir = p.to_path_buf(),
            _ => break,
        }
    }
    false
}

pub struct SystemProbeRunner {
    cwd: Option<PathBuf>,
    env: HashMap<String, String>,
    usage: UsagePaths,
    extra_cmd: Option<String>,
    cache: Mutex<HashMap<String, Value>>,
    git_overrides: Mutex<Option<Result<Vec<String>, ()>>>,
}

impl SystemProbeRunner {
    pub fn new(
        cwd: Option<&str>,
        argv: &[String],
        env: HashMap<String, String>,
        usage: UsagePaths,
    ) -> Self {
        let extra_cmd = parse_extra_cmd_arg(argv, &env);
        Self {
            cwd: cwd.filter(|s| !s.is_empty()).map(PathBuf::from),
            env,
            usage,
            extra_cmd,
            cache: Mutex::new(HashMap::new()),
            git_overrides: Mutex::new(None),
        }
    }

    fn get_git_overrides(&self, cwd: &Path) -> Result<Vec<String>, ()> {
        let mut guard = self.git_overrides.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = guard.as_ref() {
            return existing.clone();
        }
        let computed = untrusted_config_overrides(cwd, &self.env);
        *guard = Some(computed.clone());
        computed
    }

    fn run_git_probe(&self, args: &[&str], timeout_ms: u64, safe: bool) -> Value {
        let Some(cwd) = self.cwd.as_deref() else {
            return Value::Null;
        };
        let mut full_args = if safe {
            match self.get_git_overrides(cwd) {
                Ok(prefix) => prefix,
                Err(()) => return json!({ "error": "failed" }),
            }
        } else {
            Vec::new()
        };
        full_args.extend(args.iter().map(|s| (*s).to_owned()));
        match run_git_raw(cwd, &full_args, timeout_ms, &self.env) {
            CmdOutcome::Ok(stdout) => json!({ "stdout": stdout }),
            CmdOutcome::Timeout => json!({ "error": "timeout" }),
            CmdOutcome::Failed => json!({ "error": "failed" }),
        }
    }

    fn run_probe(&self, name: &str) -> Value {
        match name {
            "git.status" => self.run_git_probe(
                &[
                    "status",
                    "--porcelain=v2",
                    "--branch",
                    "-z",
                    "--ignore-submodules=dirty",
                ],
                1000,
                true,
            ),
            "git.numstat" => self.run_git_probe(
                &[
                    "diff-index",
                    "-M",
                    "--numstat",
                    "-z",
                    "--ignore-submodules=dirty",
                    "HEAD",
                ],
                2000,
                true,
            ),
            "git.branch" => self.run_git_probe(&["rev-parse", "--abbrev-ref", "HEAD"], 1000, false),
            "git.describe" => self.run_git_probe(
                &["describe", "--tags", "--exact-match", "HEAD"],
                1000,
                false,
            ),
            "jj" => {
                let Some(cwd) = self.cwd.as_deref() else {
                    return Value::Null;
                };
                if !is_jj_repo(cwd) {
                    return Value::Null;
                }
                let Some(dir) = real_directory(cwd) else {
                    return Value::Null;
                };
                #[cfg(windows)]
                let Some(exe) = resolve_windows_executable("jj", &self.env) else {
                    return Value::Null;
                };
                #[cfg(not(windows))]
                let exe = PathBuf::from("jj");

                let mut cmd = Command::new(exe);
                cmd.current_dir(dir).args(JJ_ARGS);
                cmd.env_clear();
                cmd.envs(&self.env);
                match run_command_bounded(
                    cmd,
                    Duration::from_millis(2000),
                    JJ_MAX_OUTPUT_BYTES,
                    &self.env,
                ) {
                    CmdOutcome::Ok(out) => Value::String(out),
                    _ => Value::Null,
                }
            }
            "memory" => {
                #[cfg(target_os = "linux")]
                {
                    let meminfo =
                        read_text_bounded(Path::new("/proc/meminfo"), 1024 * 1024).map(|(t, _)| t);
                    json!({ "meminfo": meminfo })
                }
                #[cfg(target_os = "macos")]
                {
                    let cmd = Command::new("/usr/bin/vm_stat");
                    let vm_stat = match run_command_bounded(
                        cmd,
                        Duration::from_millis(1000),
                        64 * 1024,
                        &self.env,
                    ) {
                        CmdOutcome::Ok(out) => Some(out),
                        _ => None,
                    };
                    json!({ "vmStat": vm_stat })
                }
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                {
                    json!({})
                }
            }
            "extra" => {
                let Some(raw_cmd) = self.extra_cmd.as_deref() else {
                    return Value::Null;
                };
                #[cfg(windows)]
                let mut cmd = {
                    let mut c = Command::new("cmd.exe");
                    c.args(["/d", "/s", "/c", raw_cmd]);
                    c
                };
                #[cfg(not(windows))]
                let mut cmd = {
                    let mut c = Command::new("/bin/sh");
                    c.args(["-c", raw_cmd]);
                    c
                };
                cmd.env_clear();
                cmd.envs(&self.env);
                match run_command_bounded(
                    cmd,
                    Duration::from_millis(3000),
                    EXTRA_MAX_OUTPUT_BYTES,
                    &self.env,
                ) {
                    CmdOutcome::Ok(out) => {
                        let trimmed = out.trim();
                        if trimmed.is_empty() {
                            Value::Null
                        } else {
                            Value::String(trimmed.to_owned())
                        }
                    }
                    _ => Value::Null,
                }
            }
            "usage.read" => {
                let Some(path) = self.usage.read.as_deref() else {
                    return Value::Null;
                };
                match read_text_bounded(path, 1024 * 1024) {
                    Some((text, _)) => Value::String(text),
                    None => Value::Null,
                }
            }
            "usage.target" => {
                let Some(path) = self.usage.write.as_deref() else {
                    return Value::Null;
                };
                let Some(parent) = path.parent() else {
                    return Value::Null;
                };
                if !fs::metadata(parent).is_ok_and(|m| m.is_dir()) {
                    return Value::Null;
                }
                match read_text_bounded(path, 1024 * 1024) {
                    Some((text, mtime_ms)) => json!({ "text": text, "mtimeMs": mtime_ms }),
                    None => json!({ "text": null, "mtimeMs": null }),
                }
            }
            _ => Value::Null,
        }
    }
}

impl ProbeRunner for SystemProbeRunner {
    fn ask(&self, names: &[&str]) -> HashMap<String, Value> {
        let mut unique: Vec<&str> = Vec::new();
        for &n in names {
            if !unique.contains(&n) {
                unique.push(n);
            }
        }
        let mut out = HashMap::new();
        let mut missing = Vec::new();
        {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            for &name in &unique {
                if let Some(v) = guard.get(name) {
                    out.insert(name.to_owned(), v.clone());
                } else {
                    missing.push(name);
                }
            }
        }
        if missing.len() <= 1 {
            for name in missing {
                let val = self.run_probe(name);
                let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                guard.insert(name.to_owned(), val.clone());
                out.insert(name.to_owned(), val);
            }
            return out;
        }
        let computed: Vec<(&str, Value)> = std::thread::scope(|s| {
            let handles: Vec<_> = missing
                .into_iter()
                .map(|name| s.spawn(move || (name, self.run_probe(name))))
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        for (name, val) in computed {
            guard.insert(name.to_owned(), val.clone());
            out.insert(name.to_owned(), val);
        }
        out
    }
}

pub fn write_usage_snapshot(target: &Path, snapshot: &WrittenSnapshot, now_ms: i64) -> bool {
    let Some(parent) = target.parent() else {
        return false;
    };
    if !fs::metadata(parent).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let Some(base) = target.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let tmp = parent.join(format!(".{base}.{}.{now_ms}.tmp", std::process::id()));
    let Ok(body) = serde_json::to_string_pretty(snapshot) else {
        return false;
    };
    let written = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| {
            use std::io::Write as _;
            f.write_all(format!("{body}\n").as_bytes())
        });
    if written.is_ok() {
        set_file_mode_0600(&tmp);
        if fs::rename(&tmp, target).is_ok() {
            set_file_mode_0600(target);
            return true;
        }
    }
    let _ = fs::remove_file(&tmp);
    false
}

// ─── High-Level VCS & Memory Resolution ──────────────────────────────────────

fn probe_stdout(val: Option<&Value>) -> Option<&str> {
    val?.as_object()?.get("stdout")?.as_str()
}

fn probe_error(val: Option<&Value>) -> Option<&str> {
    val?.as_object()?.get("error")?.as_str()
}

pub fn resolve_vcs_status(
    config: &HudConfig,
    probes: &dyn ProbeRunner,
    cwd: Option<&str>,
    repo: Option<&GitRepoIdentity>,
) -> Option<GitStatus> {
    if cwd.is_none_or(str::is_empty) {
        return None;
    }
    if config.jj_status.enabled {
        let ans = probes.ask(&["jj"]);
        if let Some(stdout) = ans.get("jj").and_then(Value::as_str)
            && let Some(status) = parse_jj_output(stdout)
        {
            return Some(status);
        }
    }
    if !config.git_status.enabled {
        return None;
    }
    let ans = probes.ask(&["git.status"]);
    let status_val = ans.get("git.status");
    let Some(output) = probe_stdout(status_val) else {
        if probe_error(status_val) == Some("timeout") {
            let b_ans = probes.ask(&["git.branch"]);
            let branch = probe_stdout(b_ans.get("git.branch"))?.trim();
            if branch.is_empty() || branch == "HEAD" {
                return None;
            }
            return Some(GitStatus {
                branch: branch.to_owned(),
                is_dirty: false,
                ahead: 0,
                behind: 0,
                file_stats: None,
                line_diff: None,
                branch_url: github_ref_url(repo, branch),
                vcs: None,
                conflict: None,
            });
        }
        return None;
    };

    let mut parsed = parse_git_status(output);
    let branch = match parsed.head {
        Some(head) => head,
        None => {
            let d_ans = probes.ask(&["git.describe"]);
            if let Some(tag) = probe_stdout(d_ans.get("git.describe"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                tag.to_owned()
            } else if let Some(oid) = parsed.oid.as_deref()
                && RE_DETACHED_OID.is_match(oid)
            {
                format!("detached:{}", &oid[..7])
            } else {
                return None;
            }
        }
    };

    let mut status = GitStatus {
        branch_url: github_ref_url(repo, &branch),
        branch,
        is_dirty: parsed.dirty,
        ahead: parsed.ahead,
        behind: parsed.behind,
        file_stats: None,
        line_diff: None,
        vcs: None,
        conflict: None,
    };

    if !parsed.dirty {
        return Some(status);
    }

    if config.git_status.show_file_stats {
        let n_ans = probes.ask(&["git.numstat"]);
        if let Some(numstat) = probe_stdout(n_ans.get("git.numstat")) {
            let diffs = parse_git_numstat(numstat);
            let mut total = LineDiff {
                added: 0,
                deleted: 0,
            };
            for d in diffs.values() {
                total.added += d.added;
                total.deleted += d.deleted;
            }
            for file in &mut parsed.file_stats.tracked_files {
                if let Some(diff) = diffs.get(&file.full_path) {
                    file.line_diff = Some(diff.clone());
                }
            }
            status.line_diff = Some(total);
        }
    }
    status.file_stats = Some(parsed.file_stats);
    Some(status)
}

#[cfg(target_os = "macos")]
fn total_system_memory() -> u64 {
    let mut mem: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let mut mib = [libc::CTL_HW, libc::HW_MEMSIZE];
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            2,
            (&mut mem as *mut u64).cast::<libc::c_void>(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 { mem } else { 0 }
}

#[cfg(not(target_os = "macos"))]
fn total_system_memory() -> u64 {
    0
}

pub fn resolve_memory_usage(answer: Option<&Value>) -> Option<MemoryInfo> {
    let obj = answer?.as_object()?;
    if let Some(meminfo) = obj.get("meminfo").and_then(Value::as_str)
        && let Some((total, free)) = parse_linux_meminfo(meminfo)
    {
        return get_memory_usage(total, free);
    }
    if let Some(vm_stat) = obj.get("vmStat").and_then(Value::as_str)
        && let Some((page_size, active, wired)) = parse_vm_stat(vm_stat)
    {
        let total = total_system_memory();
        if total > 0 {
            let used = active.saturating_add(wired).saturating_mul(page_size);
            let free = total.saturating_sub(used);
            return get_memory_usage(total, free);
        }
    }
    None
}

pub fn parse_usage_target(answer: Option<&Value>) -> Option<UsageTarget> {
    let obj = answer?.as_object()?;
    Some(UsageTarget {
        text: obj
            .get("text")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        mtime_ms: obj.get("mtimeMs").and_then(Value::as_i64),
    })
}
