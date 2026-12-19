use crate::config::{DisplayConfig, EffortFormatMode, HudConfig, ModelFormatMode, ModelSourceMode};
use crate::types::{
    AuthInfo, EnvSnapshot, GitRepoIdentity, MemoryInfo, ScopedUsageWindow, StdinData,
    TranscriptData, UsageData,
};
use chrono::{DateTime, Utc};
use lens_types::{
    FileStats, GitStatus, LineDiff, TrackedFile, TrackedFileType, VcsKind, display_label,
    sanitize_display_text, truncate_string,
};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;
use url::Url;

pub const FIVE_HOUR_WINDOW_MS: i64 = 5 * 60 * 60 * 1000;
pub const SEVEN_DAY_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;
pub const EXTERNAL_USAGE_WRITE_THROTTLE_MS: i64 = 30_000;

static RE_CONTEXT_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*\([^)]*\bcontext\b[^)]*\)").unwrap_or_else(|_| unreachable!())
});
static RE_CLAUDE_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^Claude\s+").unwrap_or_else(|_| unreachable!()));
static RE_GITHUB_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+$").unwrap_or_else(|_| unreachable!()));
static RE_DETACHED_SHA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^detached:([0-9a-f]+)$").unwrap_or_else(|_| unreachable!()));
static RE_BRANCH_AB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\+(\d+) -(\d+)$").unwrap_or_else(|_| unreachable!()));
static RE_TIER_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)_(\d+x)$").unwrap_or_else(|_| unreachable!()));
static RE_VM_PAGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"page size of (\d+) bytes").unwrap_or_else(|_| unreachable!()));
static RE_VM_ACTIVE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Pages active:\s+(\d+)").unwrap_or_else(|_| unreachable!()));
static RE_VM_WIRED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Pages wired down:\s+(\d+)").unwrap_or_else(|_| unreachable!()));
static RE_MEM_TOTAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^MemTotal:\s+(\d+)\s+kB").unwrap_or_else(|_| unreachable!()));
static RE_MEM_AVAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^MemAvailable:\s+(\d+)\s+kB").unwrap_or_else(|_| unreachable!())
});

// ─── Stdin & Model Helpers ───────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextUsage {
    pub percent: u64,
    pub tokens: u64,
    pub size: u64,
    pub other_window: bool,
}

fn clamp_round_percent(v: f64) -> u64 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    ((v + 0.5).floor() as u64).min(100)
}

fn nonneg_u64(v: Option<f64>) -> u64 {
    match v {
        Some(n) if n.is_finite() && n > 0.0 => n.trunc() as u64,
        _ => 0,
    }
}

pub fn get_total_tokens(stdin: &StdinData) -> u64 {
    let Some(u) = stdin
        .context_window
        .as_ref()
        .and_then(|c| c.current_usage.as_ref())
    else {
        return 0;
    };
    nonneg_u64(u.input_tokens)
        + nonneg_u64(u.cache_creation_input_tokens)
        + nonneg_u64(u.cache_read_input_tokens)
}

pub fn get_context_usage(
    stdin: &StdinData,
    auto_compact_window: Option<u64>,
    transcript_tokens: Option<u64>,
) -> ContextUsage {
    let live = get_total_tokens(stdin);
    let tokens = if live > 0 {
        live
    } else {
        transcript_tokens.unwrap_or(0)
    };
    if let Some(acw) = auto_compact_window
        && acw > 0
    {
        return ContextUsage {
            percent: clamp_round_percent((tokens as f64 / acw as f64) * 100.0),
            tokens,
            size: acw,
            other_window: false,
        };
    }
    let size = nonneg_u64(
        stdin
            .context_window
            .as_ref()
            .and_then(|c| c.context_window_size),
    );
    if let Some(native) = stdin
        .context_window
        .as_ref()
        .and_then(|c| c.used_percentage)
        && native.is_finite()
        && native > 0.0
    {
        let other_window = live > 0
            && size > 0
            && native >= 5.0
            && ((live as f64) * 100.0) / native < (size as f64) * 0.8;
        return ContextUsage {
            percent: clamp_round_percent(native),
            tokens,
            size,
            other_window,
        };
    }
    let percent = if size > 0 {
        clamp_round_percent((tokens as f64 / size as f64) * 100.0)
    } else {
        0
    };
    ContextUsage {
        percent,
        tokens,
        size,
        other_window: false,
    }
}

pub fn is_context_unreported(stdin: &StdinData) -> bool {
    let has_native = stdin
        .context_window
        .as_ref()
        .and_then(|c| c.used_percentage)
        .is_some_and(|p| p.is_finite() && p > 0.0);
    !has_native && get_total_tokens(stdin) == 0
}

pub fn sanitize_transcript_model(model: Option<&str>) -> Option<String> {
    let clean = display_label(model, 80, "");
    if clean.is_empty() || clean == "<synthetic>" {
        None
    } else {
        Some(clean)
    }
}

pub fn get_model_name(stdin: &StdinData) -> String {
    if let Some(m) = stdin.model.as_ref() {
        if let Some(dn) = m.display_name.as_deref().map(str::trim)
            && !dn.is_empty()
        {
            return dn.to_owned();
        }
        if let Some(id) = m.id.as_deref().map(str::trim)
            && !id.is_empty()
        {
            return id.to_owned();
        }
    }
    "Unknown".to_owned()
}

pub fn resolve_model_name(
    stdin: &StdinData,
    transcript: &TranscriptData,
    source: ModelSourceMode,
) -> String {
    let stdin_model = get_model_name(stdin);
    let served = sanitize_transcript_model(transcript.last_assistant_model.as_deref());
    let Some(served) = served else {
        return stdin_model;
    };
    match source {
        ModelSourceMode::Stdin => stdin_model,
        ModelSourceMode::Transcript => served,
        ModelSourceMode::Auto => {
            let lower = served.to_ascii_lowercase();
            if lower.starts_with("claude-") || lower.starts_with("anthropic.") {
                stdin_model
            } else {
                served
            }
        }
    }
}

pub fn format_model_name(name: &str, format: ModelFormatMode, override_name: &str) -> String {
    if !override_name.is_empty() {
        return override_name.to_owned();
    }
    if format == ModelFormatMode::Full {
        return name.to_owned();
    }
    let compact = RE_CONTEXT_SUFFIX.replace_all(name, "").trim().to_owned();
    if format == ModelFormatMode::Short {
        RE_CLAUDE_PREFIX.replace(&compact, "").into_owned()
    } else {
        compact
    }
}

pub fn is_bedrock_model_id(id: Option<&str>) -> bool {
    id.is_some_and(|s| s.to_ascii_lowercase().contains("anthropic.claude-"))
}

pub fn is_vertex_model_id(id: Option<&str>) -> bool {
    id.is_some_and(|s| s.contains('@'))
}

pub fn get_provider_label(stdin: &StdinData, env: &EnvSnapshot) -> Option<&'static str> {
    if env.use_bedrock {
        return Some("Bedrock");
    }
    if env.use_vertex {
        return Some("Vertex");
    }
    let base_url = env
        .anthropic_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env.anthropic_api_base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });
    if let Some(raw) = base_url
        && let Ok(url) = Url::parse(raw)
    {
        let origin = url.origin().ascii_serialization();
        let path = url.path().trim_end_matches('/');
        let normalized = format!("{origin}{path}");
        if normalized == "https://api.minimax.io/anthropic"
            || normalized == "https://api.minimaxi.com/anthropic"
        {
            return Some("MiniMax");
        }
    }
    if let Some(id) = stdin.model.as_ref().and_then(|m| m.id.as_deref()) {
        let lower = id.to_ascii_lowercase();
        if matches!(lower.as_str(), "opusplan" | "sonnetplan" | "haikuplan") {
            return Some("Enterprise");
        }
    }
    None
}

pub fn get_native_cost_usd(stdin: &StdinData, allow_routed_cost: bool) -> Option<f64> {
    let cost = stdin.cost.as_ref()?.total_cost_usd?;
    if !cost.is_finite() || cost < 0.0 {
        return None;
    }
    let model_id = stdin.model.as_ref().and_then(|m| m.id.as_deref());
    let routed = is_bedrock_model_id(model_id) || is_vertex_model_id(model_id);
    if routed && (!allow_routed_cost || cost == 0.0) {
        return None;
    }
    Some(cost)
}

pub fn stdin_text(value: Option<&str>, max_len: usize) -> Option<String> {
    let label = display_label(value, max_len, "");
    (!label.is_empty()).then_some(label)
}

pub fn get_usage_from_stdin(stdin: &StdinData) -> Option<UsageData> {
    let limits = stdin.rate_limits.as_ref()?;
    let parse_pct = |w: Option<&crate::types::RateLimitWindow>| -> Option<u64> {
        let p = w?.used_percentage?;
        p.is_finite().then(|| clamp_round_percent(p))
    };
    let parse_reset = |w: Option<&crate::types::RateLimitWindow>| -> Option<i64> {
        let s = w?.resets_at?;
        (s.is_finite() && s > 0.0).then_some((s * 1000.0) as i64)
    };
    let five_hour = parse_pct(limits.five_hour.as_ref());
    let seven_day = parse_pct(limits.seven_day.as_ref());
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    Some(UsageData {
        five_hour,
        seven_day,
        five_hour_reset_at_ms: parse_reset(limits.five_hour.as_ref()),
        seven_day_reset_at_ms: parse_reset(limits.seven_day.as_ref()),
        balance_label: None,
        scoped_windows: Vec::new(),
    })
}

// ─── Effort ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffortInfo {
    pub level: String,
    pub symbol: &'static str,
}

pub fn effort_info(value: Option<&str>) -> Option<EffortInfo> {
    let level = stdin_text(value, 32)?.to_ascii_lowercase();
    let symbol = match level.as_str() {
        "low" => "○",
        "medium" => "◔",
        "high" => "◑",
        "xhigh" => "◕",
        "max" => "●",
        _ => "",
    };
    Some(EffortInfo { level, symbol })
}

pub fn resolve_effort_level(
    effort: Option<&crate::types::EffortData>,
    ultracode_active: Option<bool>,
) -> Option<EffortInfo> {
    let mut info = effort_info(effort.and_then(|e| e.level.as_deref()))?;
    if ultracode_active == Some(true) {
        info.level = format!("ultracode({})", info.level);
    }
    Some(info)
}

pub fn format_effort(info: &EffortInfo, format: EffortFormatMode) -> String {
    if format == EffortFormatMode::Symbol
        && !info.symbol.is_empty()
        && !info.level.starts_with("ultracode(")
    {
        return info.symbol.to_owned();
    }
    if format == EffortFormatMode::Text || info.symbol.is_empty() {
        info.level.clone()
    } else {
        format!("{} {}", info.symbol, info.level)
    }
}

// ─── Usage Pace ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsagePace {
    Normal,
    Warning,
    Critical,
}

pub const fn is_pace_alert(pace: Option<UsagePace>) -> bool {
    matches!(pace, Some(UsagePace::Warning | UsagePace::Critical))
}

pub fn get_usage_pace(
    percent: Option<u64>,
    reset_at_ms: Option<i64>,
    window_ms: i64,
    now_ms: i64,
) -> Option<UsagePace> {
    let percent = percent?;
    let reset_at_ms = reset_at_ms?;
    let remaining_ms = reset_at_ms - now_ms;
    if remaining_ms <= 0 || remaining_ms >= window_ms {
        return None;
    }
    if percent < 10 {
        return Some(UsagePace::Normal);
    }
    let elapsed_fraction = (window_ms - remaining_ms) as f64 / window_ms as f64;
    let projected = percent as f64 / elapsed_fraction;
    if projected > 100.0 {
        Some(UsagePace::Critical)
    } else if projected >= 90.0 {
        Some(UsagePace::Warning)
    } else {
        Some(UsagePace::Normal)
    }
}

pub struct UsagePaces {
    pub five_hour: Option<UsagePace>,
    pub seven_day: Option<UsagePace>,
    pub scoped: Vec<Option<UsagePace>>,
    pub alert: bool,
    pub show_seven_day: bool,
}

pub fn resolve_usage_paces(
    usage: &UsageData,
    scoped_windows: &[ScopedUsageWindow],
    display: &DisplayConfig,
    now_ms: i64,
) -> UsagePaces {
    let pace_of = |pct: Option<u64>, reset: Option<i64>, win: i64| -> Option<UsagePace> {
        if display.usage_pace {
            get_usage_pace(pct, reset, win, now_ms)
        } else {
            None
        }
    };
    let five_hour = pace_of(
        usage.five_hour,
        usage.five_hour_reset_at_ms,
        FIVE_HOUR_WINDOW_MS,
    );
    let seven_day = pace_of(
        usage.seven_day,
        usage.seven_day_reset_at_ms,
        SEVEN_DAY_WINDOW_MS,
    );
    let scoped: Vec<Option<UsagePace>> = scoped_windows
        .iter()
        .map(|w| pace_of(w.percent, w.reset_at_ms, SEVEN_DAY_WINDOW_MS))
        .collect();
    let alert = is_pace_alert(five_hour)
        || is_pace_alert(seven_day)
        || scoped.iter().copied().any(is_pace_alert);
    let show_seven_day = usage
        .seven_day
        .is_some_and(|s| (s as f64) >= display.seven_day_threshold || is_pace_alert(seven_day));
    UsagePaces {
        five_hour,
        seven_day,
        scoped,
        alert,
        show_seven_day,
    }
}

// ─── Git & jj Pure Parsers ───────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub struct ParsedGitStatus {
    pub oid: Option<String>,
    pub head: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub dirty: bool,
    pub file_stats: FileStats,
}

fn path_after_fields(record: &str, fields: usize) -> &str {
    let mut idx = 0usize;
    for _ in 0..fields {
        match record[idx..].find(' ') {
            Some(pos) => idx += pos + 1,
            None => return "",
        }
    }
    &record[idx..]
}

fn classify_xy(x: u8, y: u8) -> Option<TrackedFileType> {
    if x == b'A' || (x == b'U' && y == b'A') {
        Some(TrackedFileType::Added)
    } else if x == b'D' || y == b'D' {
        Some(TrackedFileType::Deleted)
    } else if matches!(x, b'M' | b'R' | b'C' | b'U') || y == b'M' {
        Some(TrackedFileType::Modified)
    } else {
        None
    }
}

pub fn parse_git_status(output: &str) -> ParsedGitStatus {
    let mut parsed = ParsedGitStatus {
        oid: None,
        head: None,
        ahead: 0,
        behind: 0,
        dirty: false,
        file_stats: FileStats {
            modified: 0,
            added: 0,
            deleted: 0,
            untracked: 0,
            tracked_files: Vec::new(),
        },
    };
    let records: Vec<&str> = output.split('\0').collect();
    let mut i = 0;
    while i < records.len() {
        let rec = records[i];
        if let Some(oid) = rec.strip_prefix("# branch.oid ") {
            parsed.oid = Some(oid.to_owned());
        } else if let Some(head) = rec.strip_prefix("# branch.head ") {
            parsed.head = (head != "(detached)").then(|| head.to_owned());
        } else if let Some(ab) = rec.strip_prefix("# branch.ab ") {
            if let Some(caps) = RE_BRANCH_AB.captures(ab) {
                parsed.ahead = caps
                    .get(1)
                    .and_then(|m| m.as_str().parse().ok())
                    .unwrap_or(0);
                parsed.behind = caps
                    .get(2)
                    .and_then(|m| m.as_str().parse().ok())
                    .unwrap_or(0);
            }
        } else if rec.starts_with("? ") {
            parsed.dirty = true;
            parsed.file_stats.untracked += 1;
        } else {
            let bytes = rec.as_bytes();
            if bytes.len() >= 4 && bytes[1] == b' ' {
                let fields = match bytes[0] {
                    b'1' => Some(8),
                    b'2' => Some(9),
                    b'u' => Some(10),
                    _ => None,
                };
                if let Some(f) = fields {
                    parsed.dirty = true;
                    let full_path = path_after_fields(rec, f);
                    if bytes[0] == b'2' {
                        i += 1; // skip orig path record
                    }
                    if let Some(kind) = classify_xy(bytes[2], bytes[3]) {
                        match kind {
                            TrackedFileType::Modified => parsed.file_stats.modified += 1,
                            TrackedFileType::Added => parsed.file_stats.added += 1,
                            TrackedFileType::Deleted => parsed.file_stats.deleted += 1,
                        }
                        let basename = full_path.rsplit('/').next().unwrap_or(full_path).to_owned();
                        parsed.file_stats.tracked_files.push(TrackedFile {
                            basename,
                            full_path: full_path.to_owned(),
                            kind,
                            line_diff: None,
                        });
                    }
                }
            }
        }
        i += 1;
    }
    parsed
}

pub fn parse_git_numstat(output: &str) -> HashMap<String, LineDiff> {
    let mut diffs = HashMap::new();
    let records: Vec<&str> = output.split('\0').collect();
    let mut i = 0;
    while i < records.len() {
        let rec = records[i];
        if let Some(first) = rec.find('\t')
            && let Some(rel_second) = rec[first + 1..].find('\t')
        {
            let second = first + 1 + rel_second;
            let mut file_path = &rec[second + 1..];
            if file_path.is_empty() {
                file_path = records.get(i + 2).copied().unwrap_or("");
                i += 2;
            }
            if let (Ok(added), Ok(deleted)) = (
                rec[..first].parse::<u64>(),
                rec[first + 1..second].parse::<u64>(),
            ) {
                diffs.insert(file_path.to_owned(), LineDiff { added, deleted });
            }
        }
        i += 1;
    }
    diffs
}

fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn github_ref_url(repo: Option<&GitRepoIdentity>, git_ref: &str) -> Option<String> {
    let repo = repo?;
    if repo.host.as_deref() != Some("github.com") {
        return None;
    }
    let owner = repo.owner.as_deref()?;
    let name = repo.name.as_deref()?;
    if !RE_GITHUB_NAME.is_match(owner) || !RE_GITHUB_NAME.is_match(name) {
        return None;
    }
    let base = format!("https://github.com/{owner}/{name}");
    if let Some(caps) = RE_DETACHED_SHA.captures(git_ref)
        && let Some(sha) = caps.get(1)
    {
        return Some(format!("{base}/commit/{}", sha.as_str()));
    }
    let encoded = git_ref
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    Some(format!("{base}/tree/{encoded}"))
}

pub fn parse_jj_output(stdout: &str) -> Option<GitStatus> {
    let output = stdout
        .strip_suffix("\r\n")
        .or_else(|| stdout.strip_suffix('\n'))
        .unwrap_or(stdout);
    if output.contains('\r') || output.contains('\n') {
        return None;
    }
    let fields: Vec<&str> = output.split('\x1f').collect();
    if fields.len() != 4 {
        return None;
    }
    let (change_id, bookmark_list, dirty, conflict) = (fields[0], fields[1], fields[2], fields[3]);
    if !matches!(dirty, "0" | "1") || !matches!(conflict, "0" | "1") {
        return None;
    }
    let bookmarks: Vec<&str> = if bookmark_list.is_empty() {
        vec![]
    } else {
        bookmark_list.split('\x1e').collect()
    };
    let clean_change = display_label(Some(change_id), 64, "");
    if clean_change.is_empty() || bookmarks.iter().any(|b| b.is_empty()) {
        return None;
    }
    let chosen = bookmarks.first().copied().unwrap_or(change_id);
    let branch = display_label(Some(chosen), 64, "");
    if branch.is_empty() {
        return None;
    }
    Some(GitStatus {
        branch,
        is_dirty: dirty == "1",
        ahead: 0,
        behind: 0,
        file_stats: None,
        line_diff: None,
        branch_url: None,
        vcs: Some(VcsKind::Jj),
        conflict: Some(conflict == "1"),
    })
}

// ─── Memory & Extra Command ──────────────────────────────────────────────────

pub fn parse_vm_stat(output: &str) -> Option<(u64, u64, u64)> {
    let page_size: u64 = RE_VM_PAGE.captures(output)?.get(1)?.as_str().parse().ok()?;
    let active: u64 = RE_VM_ACTIVE
        .captures(output)?
        .get(1)?
        .as_str()
        .parse()
        .ok()?;
    let wired: u64 = RE_VM_WIRED
        .captures(output)?
        .get(1)?
        .as_str()
        .parse()
        .ok()?;
    Some((page_size, active, wired))
}

pub fn parse_linux_meminfo(output: &str) -> Option<(u64, u64)> {
    let total_kb: u64 = RE_MEM_TOTAL
        .captures(output)?
        .get(1)?
        .as_str()
        .parse()
        .ok()?;
    let avail_kb: u64 = RE_MEM_AVAIL
        .captures(output)?
        .get(1)?
        .as_str()
        .parse()
        .ok()?;
    Some((total_kb.saturating_mul(1024), avail_kb.saturating_mul(1024)))
}

pub fn get_memory_usage(total_bytes: u64, free_bytes: u64) -> Option<MemoryInfo> {
    if total_bytes == 0 {
        return None;
    }
    let free = free_bytes.min(total_bytes);
    let used = total_bytes - free;
    let pct = clamp_round_percent((used as f64 / total_bytes as f64) * 100.0);
    Some(MemoryInfo {
        total_bytes,
        used_bytes: used,
        free_bytes: free,
        used_percent: pct,
    })
}

pub fn extra_cmd_label(output: Option<&str>) -> Option<String> {
    let output = output.filter(|s| !s.is_empty())?;
    let raw_label: Option<String> = match serde_json::from_str::<Value>(output) {
        Ok(Value::Object(map)) => map
            .get("label")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        Ok(_) => None,
        Err(_) => output
            .lines()
            .map(str::trim)
            .rfind(|l| !l.is_empty())
            .map(ToOwned::to_owned),
    };
    let clean = sanitize_display_text(&raw_label?);
    if clean.is_empty() {
        return None;
    }
    Some(truncate_string(&clean, 50, "…"))
}

// ─── External Usage ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrittenWindow {
    pub used_percentage: Option<u64>,
    pub resets_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrittenSnapshot {
    pub updated_at: String,
    pub five_hour: WrittenWindow,
    pub seven_day: WrittenWindow,
}

#[derive(Debug, Clone)]
pub struct UsageTarget {
    pub text: Option<String>,
    pub mtime_ms: Option<i64>,
}

fn parse_flexible_date_ms(val: Option<&Value>) -> Option<i64> {
    match val? {
        Value::Number(n) => {
            let f = n.as_f64()?;
            if !f.is_finite() || f <= 0.0 {
                return None;
            }
            Some(if f > 1e12 {
                f as i64
            } else {
                (f * 1000.0) as i64
            })
        }
        Value::String(s) if !s.trim().is_empty() => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.timestamp_millis()),
        _ => None,
    }
}

fn ms_to_iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

pub fn external_usage_snapshot(
    target: Option<&UsageTarget>,
    usage: Option<&UsageData>,
    now_ms: i64,
) -> Option<WrittenSnapshot> {
    let target = target?;
    let usage = usage?;
    if usage.five_hour.is_none() && usage.seven_day.is_none() {
        return None;
    }
    let snapshot = WrittenSnapshot {
        updated_at: ms_to_iso(now_ms),
        five_hour: WrittenWindow {
            used_percentage: usage.five_hour,
            resets_at: usage.five_hour_reset_at_ms.map(ms_to_iso),
        },
        seven_day: WrittenWindow {
            used_percentage: usage.seven_day,
            resets_at: usage.seven_day_reset_at_ms.map(ms_to_iso),
        },
    };
    let should_write = match (&target.text, target.mtime_ms) {
        (Some(text), Some(mtime)) if now_ms - mtime <= EXTERNAL_USAGE_WRITE_THROTTLE_MS => {
            match serde_json::from_str::<WrittenSnapshot>(text) {
                Ok(stored) => {
                    stored.five_hour != snapshot.five_hour || stored.seven_day != snapshot.seven_day
                }
                Err(_) => true,
            }
        }
        _ => true,
    };
    should_write.then_some(snapshot)
}

pub fn get_usage_from_external_snapshot(
    text: Option<&str>,
    config: &HudConfig,
    now_ms: i64,
) -> Option<UsageData> {
    let parsed: Value = serde_json::from_str(text?).ok()?;
    let obj = parsed.as_object()?;
    let updated_at = parse_flexible_date_ms(obj.get("updated_at"))?;
    if now_ms - updated_at > config.display.external_usage_freshness_ms as i64 {
        return None;
    }

    let parse_pct = |v: Option<&Value>| -> Option<u64> {
        let f = v?.as_f64()?;
        f.is_finite().then(|| clamp_round_percent(f))
    };

    let fh = obj.get("five_hour").and_then(Value::as_object);
    let sd = obj.get("seven_day").and_then(Value::as_object);

    let five_hour = parse_pct(fh.and_then(|m| m.get("used_percentage")));
    let seven_day = parse_pct(sd.and_then(|m| m.get("used_percentage")));
    let balance_label = {
        let raw = obj.get("balance_label").and_then(Value::as_str);
        let cleaned = display_label(raw, 50, "...");
        (!cleaned.is_empty()).then_some(cleaned)
    };

    let mut scoped_windows = Vec::new();
    if let Some(arr) = obj.get("model_scoped").and_then(Value::as_array) {
        for entry in arr {
            if scoped_windows.len() >= 8 {
                break;
            }
            let Some(m) = entry.as_object() else {
                continue;
            };
            let label = display_label(m.get("display_name").and_then(Value::as_str), 64, "");
            if label.is_empty() {
                continue;
            }
            let util_val = m.get("utilization");
            let percent = match util_val {
                Some(Value::Null) => None,
                Some(v) => match parse_pct(Some(v)) {
                    Some(p) => Some(p),
                    None => continue,
                },
                None => continue,
            };
            let reset_at_ms = m
                .get("resets_at")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis());
            scoped_windows.push(ScopedUsageWindow {
                label,
                percent,
                reset_at_ms,
            });
        }
    }

    if five_hour.is_none()
        && seven_day.is_none()
        && balance_label.is_none()
        && scoped_windows.is_empty()
    {
        return None;
    }

    let fh_reset_raw = fh.and_then(|m| m.get("resets_at"));
    let sd_reset_raw = sd.and_then(|m| m.get("resets_at"));
    let five_hour_reset_at_ms = parse_flexible_date_ms(fh_reset_raw);
    let seven_day_reset_at_ms = parse_flexible_date_ms(sd_reset_raw);
    if (fh_reset_raw.is_some_and(|v| !v.is_null()) && five_hour_reset_at_ms.is_none())
        || (sd_reset_raw.is_some_and(|v| !v.is_null()) && seven_day_reset_at_ms.is_none())
    {
        return None;
    }

    Some(UsageData {
        five_hour,
        seven_day,
        five_hour_reset_at_ms,
        seven_day_reset_at_ms,
        balance_label,
        scoped_windows,
    })
}

pub fn resolve_usage(
    config: &HudConfig,
    stdin_usage: Option<UsageData>,
    snapshot_text: Option<&str>,
    now_ms: i64,
) -> Option<UsageData> {
    if config.display.external_usage_path.is_empty() {
        return stdin_usage;
    }
    let external = get_usage_from_external_snapshot(snapshot_text, config, now_ms);
    match (stdin_usage, external) {
        (Some(mut s), Some(ext)) => {
            if ext.balance_label.is_some() {
                s.balance_label = ext.balance_label;
            }
            if s.seven_day.is_none() && ext.seven_day.is_some() {
                s.seven_day = ext.seven_day;
                s.seven_day_reset_at_ms = ext.seven_day_reset_at_ms;
            }
            if !ext.scoped_windows.is_empty() {
                s.scoped_windows = ext.scoped_windows;
            }
            Some(s)
        }
        (Some(s), None) => Some(s),
        (None, ext) => ext,
    }
}

// ─── Auth Pure Helpers ───────────────────────────────────────────────────────

pub fn derive_auth_info(claude_json: Option<&Value>, has_api_key: bool) -> AuthInfo {
    if has_api_key {
        return AuthInfo {
            method: Some("API Key".to_owned()),
            user: None,
            email: None,
        };
    }
    let Some(account) = claude_json
        .and_then(Value::as_object)
        .and_then(|root| root.get("oauthAccount"))
        .and_then(Value::as_object)
    else {
        return AuthInfo::default();
    };
    let read_str = |key: &str| -> Option<String> {
        let s = display_label(account.get(key).and_then(Value::as_str), 128, "");
        (!s.is_empty()).then_some(s)
    };
    let mut method = read_str("organizationType").map(|org| {
        org.split('_')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    });
    if let Some(ref mut m) = method
        && let Some(tier_str) = read_str("organizationRateLimitTier")
        && let Some(caps) = RE_TIER_SUFFIX.captures(&tier_str)
        && let Some(tier) = caps.get(1)
        && !m
            .to_ascii_lowercase()
            .contains(&tier.as_str().to_ascii_lowercase())
    {
        m.push(' ');
        m.push_str(tier.as_str());
    }
    let email = read_str("emailAddress");
    let user = email
        .as_deref()
        .map(|e| e.split('@').next().unwrap_or(e).to_owned())
        .or_else(|| read_str("displayName"));
    AuthInfo {
        method,
        user,
        email,
    }
}

pub fn truncate_user(user: &str, max_length: usize) -> String {
    let utf16_len: usize = user.chars().map(char::len_utf16).sum();
    if max_length == 0 || utf16_len <= max_length {
        return user.to_owned();
    }
    format!("{}…", truncate_string(user, max_length, ""))
}

pub fn format_auth_segment(info: Option<&AuthInfo>, display: &DisplayConfig) -> Option<String> {
    let info = info?;
    let mut parts = Vec::new();
    if display.show_auth
        && let Some(ref m) = info.method
    {
        parts.push(m.clone());
    }
    let user = if display.auth_user_full_email {
        info.email.as_deref().or(info.user.as_deref())
    } else {
        info.user.as_deref()
    };
    if display.show_auth_user
        && let Some(u) = user
    {
        parts.push(truncate_user(u, display.auth_user_length));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}
