use crate::config::{
    AddedDirsLayout, CustomLinePosition, FirstLineSegment, GitBranchOverflowMode,
    HudColorOverrides, PathLevels,
};
use crate::i18n::{Language, MessageKey, t};
use crate::parsers::{
    format_auth_segment, format_effort, format_model_name, get_native_cost_usd, get_provider_label,
    resolve_effort_level, resolve_model_name, stdin_text,
};
use crate::render::colors::{custom, dim, label, model as model_color, project as project_color};
use crate::render::vcs::vcs_part;
use crate::render::{Frame, Layout};
use crate::types::{OpenTaskKind, SessionTokenUsage};
use lens_types::ansi::text_width;
use lens_types::{
    display_label, format_session_duration, format_tokens, format_usd, safe_hyperlink,
    sanitize_display_text, truncate_string,
};
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;
use url::Url;

static RE_ADVISOR_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:claude-)?(opus|sonnet|haiku)-(\d+)-(\d+)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_ADVISOR_ALIAS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(opus|sonnet|haiku)$").unwrap_or_else(|_| unreachable!()));
static RE_CLAUDE_PREFIX_CI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^claude-").unwrap_or_else(|_| unreachable!()));

#[derive(Debug, Clone)]
pub struct Part {
    pub key: Option<FirstLineSegment>,
    pub text: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LabelAlign {
    pub align: bool,
    pub include_memory_in_width: bool,
}

const BAR_LABELS: [MessageKey; 3] = [
    MessageKey::LabelContext,
    MessageKey::LabelUsage,
    MessageKey::LabelWeekly,
];

pub fn bar_label(
    key: MessageKey,
    lang: Language,
    ambiguous_wide: bool,
    colors: &HudColorOverrides,
    opts: LabelAlign,
) -> String {
    let text = t(lang, key);
    if !opts.align {
        return label(text, colors);
    }
    let mut max_w = BAR_LABELS
        .iter()
        .map(|k| text_width(t(lang, *k), ambiguous_wide))
        .max()
        .unwrap_or(0);
    if opts.include_memory_in_width {
        max_w = max_w.max(text_width(
            t(lang, MessageKey::LabelApproxRam),
            ambiguous_wide,
        ));
    }
    let pad = max_w.saturating_sub(text_width(text, ambiguous_wide));
    if pad > 0 {
        label(&format!("{text}{}", " ".repeat(pad)), colors)
    } else {
        label(text, colors)
    }
}

pub fn order_parts(parts: &[Part], order: &[FirstLineSegment]) -> Vec<String> {
    let Some(first) = parts.iter().position(|p| p.key.is_some()) else {
        return parts.iter().map(|p| p.text.clone()).collect();
    };
    if order.is_empty() {
        return parts.iter().map(|p| p.text.clone()).collect();
    }

    let listed: HashSet<FirstLineSegment> = order.iter().copied().collect();
    let mut result = Vec::with_capacity(parts.len());
    for part in &parts[..first] {
        result.push(part.text.clone());
    }
    for key in order {
        for part in parts {
            if part.key == Some(*key) {
                result.push(part.text.clone());
            }
        }
    }
    for part in &parts[first..] {
        if part.key.is_none_or(|k| !listed.contains(&k)) {
            result.push(part.text.clone());
        }
    }
    result
}

/// Pure file URL builder without touching `std::fs` or `std::env::current_dir`.
pub fn pure_file_href(path_str: &str) -> Option<String> {
    if path_str.starts_with('/') {
        let mut url = Url::parse("file:///").ok()?;
        let segs: Vec<&str> = path_str.split('/').filter(|s| !s.is_empty()).collect();
        if let Ok(mut path_segs) = url.path_segments_mut() {
            path_segs.clear();
            for s in segs {
                path_segs.push(s);
            }
        }
        return Some(url.to_string());
    }
    let bytes = path_str.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = bytes[0].to_ascii_uppercase() as char;
        let rest = &path_str[3..];
        let mut url = Url::parse(&format!("file:///{drive}:/")).ok()?;
        if let Ok(mut path_segs) = url.path_segments_mut() {
            for s in rest.split(['\\', '/']).filter(|s| !s.is_empty()) {
                path_segs.push(s);
            }
        }
        return Some(url.to_string());
    }
    None
}

fn effort_suffix(f: &Frame<'_>) -> String {
    if !f.ctx.config.display.show_effort_level {
        return String::new();
    }
    match resolve_effort_level(
        f.ctx.stdin.effort.as_ref(),
        f.ctx.transcript.ultracode_active,
    ) {
        Some(info) => format!(
            " {}",
            format_effort(&info, f.ctx.config.display.effort_format)
        ),
        None => String::new(),
    }
}

pub fn model_badge(f: &Frame<'_>) -> String {
    let display = &f.ctx.config.display;
    let resolved = resolve_model_name(&f.ctx.stdin, &f.ctx.transcript, display.model_source);
    let formatted = format_model_name(&resolved, display.model_format, &display.model_override);
    let name = sanitize_display_text(&formatted);
    let core = format!("{name}{}", effort_suffix(f));
    let provider = get_provider_label(&f.ctx.stdin, &f.ctx.env);
    let text = if display.show_provider {
        let custom_provider = display.provider_name.trim();
        let shown = if !custom_provider.is_empty() {
            Some(custom_provider)
        } else {
            provider
        };
        match shown {
            Some(p) => format!("{p} | {core}"),
            None => core,
        }
    } else {
        match provider {
            Some(p) => format!("{core} | {p}"),
            None => core,
        }
    };
    model_color(&format!("[{text}]"), &f.ctx.config.colors)
}

fn path_segments(p: &str) -> Vec<&str> {
    p.split(['/', '\\']).filter(|s| !s.is_empty()).collect()
}

fn format_project_path(cwd: &str, levels: PathLevels) -> String {
    let safe = sanitize_display_text(cwd);
    let segs = path_segments(&safe);
    match levels {
        PathLevels::Levels(n) => {
            let n = n as usize;
            let start = segs.len().saturating_sub(n);
            let joined = segs[start..].join("/");
            if !joined.is_empty() {
                joined
            } else if safe.starts_with('/') || safe.starts_with('\\') {
                "/".to_owned()
            } else {
                safe
            }
        }
        PathLevels::Full(_) => {
            let bytes = safe.as_bytes();
            if bytes.len() >= 2
                && (bytes[0] == b'/' || bytes[0] == b'\\')
                && (bytes[1] == b'/' || bytes[1] == b'\\')
            {
                if segs.is_empty() {
                    "//".to_owned()
                } else {
                    format!("//{}", segs.join("/"))
                }
            } else if bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && (bytes[2] == b'/' || bytes[2] == b'\\')
            {
                if segs.len() == 1 {
                    format!("{}/", segs[0])
                } else {
                    segs.join("/")
                }
            } else if safe.starts_with('/') || safe.starts_with('\\') {
                if segs.is_empty() {
                    "/".to_owned()
                } else {
                    format!("/{}", segs.join("/"))
                }
            } else if !segs.is_empty() {
                segs.join("/")
            } else {
                safe
            }
        }
    }
}

fn launch_dir_name(cwd: &str, launch_dir: Option<&str>, levels: PathLevels) -> Option<String> {
    let PathLevels::Levels(n) = levels else {
        return None;
    };
    let launch_raw = launch_dir?;
    let launch_clean = sanitize_display_text(launch_raw);
    let current_clean = sanitize_display_text(cwd);
    let launch = path_segments(&launch_clean);
    let current = path_segments(&current_clean);
    let inside =
        current.len() >= launch.len() && launch.iter().zip(current.iter()).all(|(a, b)| a == b);
    if inside && current.len() - launch.len() < n as usize {
        return None;
    }
    launch.last().map(|s| (*s).to_owned())
}

const MAX_ADDED_DIRS: usize = 5;
const ADDED_DIR_NAME_MAX: usize = 24;

pub fn added_dirs(f: &Frame<'_>, prefix: &str, joiner: &str) -> Option<String> {
    let raw_dirs = f
        .ctx
        .stdin
        .workspace
        .as_ref()
        .and_then(|w| w.added_dirs.as_ref())?;
    let dirs: Vec<(String, String)> = raw_dirs
        .iter()
        .filter_map(|v| v.as_str().filter(|s| !s.is_empty()))
        .filter_map(|dir| {
            let segs = path_segments(dir);
            let raw_name = segs.last().copied().unwrap_or(dir);
            let clean = sanitize_display_text(raw_name);
            let name = truncate_string(&clean, ADDED_DIR_NAME_MAX, "…");
            (!name.is_empty()).then(|| (dir.to_owned(), name))
        })
        .collect();
    if dirs.is_empty() {
        return None;
    }
    let mut shown: Vec<String> = dirs
        .iter()
        .take(MAX_ADDED_DIRS)
        .map(|(dir, name)| {
            let href = pure_file_href(dir);
            safe_hyperlink(href.as_deref(), &dim(&format!("{prefix}{name}")))
        })
        .collect();
    if dirs.len() > MAX_ADDED_DIRS {
        shown.push(dim(&format!("+{} more", dirs.len() - MAX_ADDED_DIRS)));
    }
    Some(shown.join(joiner))
}

pub fn project_parts(f: &Frame<'_>, layout: Layout) -> Vec<String> {
    let display = &f.ctx.config.display;
    let colors = &f.ctx.config.colors;
    let mut project: Option<String> = None;

    if display.show_project
        && let Some(cwd) = f.ctx.stdin.cwd.as_deref().filter(|s| !s.is_empty())
    {
        let levels = f.ctx.config.path_levels;
        let formatted = format_project_path(cwd, levels);
        let launch = if display.show_launch_dir {
            launch_dir_name(
                cwd,
                f.ctx
                    .stdin
                    .workspace
                    .as_ref()
                    .and_then(|w| w.project_dir.as_deref()),
                levels,
            )
        } else {
            None
        };
        let shown = match launch {
            Some(l) => format!("{l} › {formatted}"),
            None => formatted,
        };
        let colored = project_color(&shown, colors);
        project = Some(if layout == Layout::Expanded {
            let href = pure_file_href(cwd);
            safe_hyperlink(href.as_deref(), &colored)
        } else {
            colored
        });
    }

    if layout == Layout::Expanded
        && display.show_added_dirs
        && display.added_dirs_layout == AddedDirsLayout::Inline
        && let Some(dirs) = added_dirs(f, "+", " ")
    {
        project = Some(match project {
            Some(p) => format!("{p} {dirs}"),
            None => dirs,
        });
    }

    let vcs = vcs_part(f, layout);
    match (project, vcs) {
        (Some(p), Some(v)) => {
            if f.ctx.config.git_status.branch_overflow == GitBranchOverflowMode::Wrap {
                vec![p, v]
            } else {
                vec![format!("{p} {v}")]
            }
        }
        (Some(p), None) => vec![p],
        (None, Some(v)) => vec![v],
        (None, None) => vec![],
    }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(c) => format!(
            "{}{}",
            c.to_ascii_uppercase(),
            chars.as_str().to_ascii_lowercase()
        ),
        None => String::new(),
    }
}

fn prettify_advisor_id(raw_id: &str) -> String {
    let id = raw_id.trim();
    if let Some(caps) = RE_ADVISOR_ID.captures(id)
        && let (Some(fam), Some(maj), Some(min)) = (caps.get(1), caps.get(2), caps.get(3))
    {
        return format!(
            "{} {}.{}",
            capitalize(fam.as_str()),
            maj.as_str(),
            min.as_str()
        );
    }
    if RE_ADVISOR_ALIAS.is_match(id) {
        return capitalize(id);
    }
    RE_CLAUDE_PREFIX_CI.replace(id, "").into_owned()
}

pub fn advisor_part(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.display.show_advisor {
        return None;
    }
    let override_name = display_label(Some(&f.ctx.config.display.advisor_override), 64, "");
    let name = if !override_name.is_empty() {
        override_name
    } else {
        let raw = display_label(f.ctx.transcript.advisor_model.as_deref(), 64, "");
        if raw.is_empty() {
            return None;
        }
        display_label(Some(&prettify_advisor_id(&raw)), 64, "")
    };
    if name.is_empty() {
        return None;
    }
    Some(format!(
        "{} {name}",
        label(
            &format!("{}:", t(f.lang(), MessageKey::LabelAdvisor)),
            &f.ctx.config.colors
        )
    ))
}

fn labeled(f: &Frame<'_>, text: Option<String>) -> Option<String> {
    text.filter(|s| !s.is_empty())
        .map(|s| label(&s, &f.ctx.config.colors))
}

pub fn session_name_part(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.display.show_session_name {
        return None;
    }
    labeled(f, stdin_text(f.ctx.stdin.session_name.as_deref(), 80))
}

pub fn version_part(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.display.show_claude_code_version {
        return None;
    }
    let ver = stdin_text(f.ctx.stdin.version.as_deref(), 32)?;
    labeled(f, Some(format!("CC v{ver}")))
}

pub fn duration_part(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.display.show_duration {
        return None;
    }
    let dur = format_session_duration(f.ctx.stdin.cost.as_ref().and_then(|c| c.total_duration_ms));
    if dur.is_empty() {
        return None;
    }
    labeled(f, Some(format!("⏱ {dur}")))
}

pub fn extra_part(f: &Frame<'_>) -> Option<String> {
    labeled(f, f.ctx.extra_label.clone())
}

pub fn cost_part(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    let cost_usd = if display.show_cost {
        get_native_cost_usd(&f.ctx.stdin, display.show_routed_cost)
    } else {
        None
    };
    let mut parts = Vec::new();
    if let Some(c) = cost_usd {
        parts.push(format!(
            "{} {}",
            t(f.lang(), MessageKey::LabelCost),
            format_usd(c)
        ));
    }
    if display.show_daily_cost
        && let Some(totals) = f.ctx.cost_totals
    {
        parts.push(format!(
            "{} {}",
            t(f.lang(), MessageKey::LabelToday),
            format_usd(totals.today_usd)
        ));
    }
    if display.show_weekly_cost
        && let Some(week) = f.ctx.cost_totals.and_then(|t| t.week_usd)
    {
        parts.push(format!(
            "{} {}",
            t(f.lang(), MessageKey::LabelWeek),
            format_usd(week)
        ));
    }
    if parts.is_empty() {
        None
    } else {
        labeled(f, Some(parts.join(" | ")))
    }
}

pub fn speed_part(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.display.show_speed {
        return None;
    }
    let speed = f.ctx.output_speed?;
    labeled(
        f,
        Some(format!(
            "{}: {} {}",
            t(f.lang(), MessageKey::FormatOut),
            lens_types::format::format_fixed_js(speed, 1),
            t(f.lang(), MessageKey::FormatTokPerSec)
        )),
    )
}

pub fn auth_part(f: &Frame<'_>) -> Option<String> {
    labeled(
        f,
        format_auth_segment(f.ctx.auth_info.as_ref(), &f.ctx.config.display),
    )
}

pub fn custom_line_part(f: &Frame<'_>, pos: CustomLinePosition) -> Option<String> {
    let display = &f.ctx.config.display;
    if display.custom_line.is_empty() || display.custom_line_position != pos {
        return None;
    }
    Some(custom(&display.custom_line, &f.ctx.config.colors))
}

pub fn config_count_parts(f: &Frame<'_>, mcp_suffix: &str) -> Vec<String> {
    let display = &f.ctx.config.display;
    let total = f.ctx.claude_md_count + f.ctx.rules_count + f.ctx.mcp_count + f.ctx.hooks_count;
    if !display.show_config_counts || total == 0 || (total as f64) < display.environment_threshold {
        return Vec::new();
    }
    let colors = &f.ctx.config.colors;
    let mut out = Vec::new();
    if f.ctx.claude_md_count > 0 {
        out.push(label(
            &format!("{} CLAUDE.md", f.ctx.claude_md_count),
            colors,
        ));
    }
    if f.ctx.rules_count > 0 {
        out.push(label(
            &format!(
                "{} {}",
                f.ctx.rules_count,
                t(f.lang(), MessageKey::LabelRules)
            ),
            colors,
        ));
    }
    if f.ctx.mcp_count > 0 {
        out.push(format!(
            "{}{mcp_suffix}",
            label(&format!("{} MCPs", f.ctx.mcp_count), colors)
        ));
    }
    if f.ctx.hooks_count > 0 {
        out.push(label(
            &format!(
                "{} {}",
                f.ctx.hooks_count,
                t(f.lang(), MessageKey::LabelHooks)
            ),
            colors,
        ));
    }
    out
}

fn total_tokens(tokens: &SessionTokenUsage) -> u64 {
    tokens.input_tokens
        + tokens.output_tokens
        + tokens.cache_creation_tokens
        + tokens.cache_read_tokens
}

pub fn session_tokens_summary(f: &Frame<'_>, prefix: &str) -> Option<String> {
    let display = &f.ctx.config.display;
    let mut segments = Vec::new();
    if display.show_session_tokens
        && !display.default_hide_session_tokens
        && let Some(tokens) = f.ctx.transcript.session_tokens.as_ref()
    {
        let total = total_tokens(tokens);
        if total > 0 {
            let mut parts = vec![
                format!(
                    "{}: {}",
                    t(f.lang(), MessageKey::FormatIn),
                    format_tokens(tokens.input_tokens)
                ),
                format!(
                    "{}: {}",
                    t(f.lang(), MessageKey::FormatOut),
                    format_tokens(tokens.output_tokens)
                ),
            ];
            let cache = tokens.cache_creation_tokens + tokens.cache_read_tokens;
            if cache > 0 {
                parts.push(format!(
                    "{}: {}",
                    t(f.lang(), MessageKey::FormatCache),
                    format_tokens(cache)
                ));
            }
            segments.push(format!(
                "{prefix} {} ({})",
                format_tokens(total),
                parts.join(", ")
            ));
        }
    }
    if display.show_last_turn_tokens
        && let Some(turn) = f.ctx.transcript.last_turn_tokens.as_ref()
    {
        let total = total_tokens(turn);
        if total > 0 {
            segments.push(format!(
                "{} {}",
                t(f.lang(), MessageKey::LabelLastTurn),
                format_tokens(total)
            ));
        }
    }
    if segments.is_empty() {
        None
    } else {
        let colors = &f.ctx.config.colors;
        Some(
            segments
                .into_iter()
                .map(|s| label(&s, colors))
                .collect::<Vec<_>>()
                .join(&format!(" {} ", label("│", colors))),
        )
    }
}

const OPEN_TASK_STALE_MS: i64 = 12 * 60 * 60 * 1000;

fn running_count(f: &Frame<'_>, kind: OpenTaskKind) -> usize {
    f.ctx
        .transcript
        .open_tasks
        .iter()
        .filter(|task| task.kind == kind && f.now_ms - task.start_time_ms <= OPEN_TASK_STALE_MS)
        .count()
}

pub fn agent_count_part(f: &Frame<'_>) -> Option<String> {
    if f.ctx.config.display.show_agent_count {
        labeled(
            f,
            Some(format!(
                "{}: {}",
                t(f.lang(), MessageKey::LabelAgents),
                running_count(f, OpenTaskKind::Agent)
            )),
        )
    } else {
        None
    }
}

pub fn workflow_count_part(f: &Frame<'_>) -> Option<String> {
    if f.ctx.config.display.show_workflow_count {
        labeled(
            f,
            Some(format!(
                "{}: {}",
                t(f.lang(), MessageKey::LabelWorkflows),
                running_count(f, OpenTaskKind::Workflow)
            )),
        )
    } else {
        None
    }
}

pub fn compactions_part(f: &Frame<'_>) -> Option<String> {
    let count = f.ctx.transcript.compaction_count;
    if f.ctx.config.display.show_compactions && count > 0 {
        Some(label(
            &format!("{}: {count}", t(f.lang(), MessageKey::LabelCompactions)),
            &f.ctx.config.colors,
        ))
    } else {
        None
    }
}
