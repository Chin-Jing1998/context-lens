use crate::config::{AddedDirsLayout, LineLayoutType, PromptCacheFormat};
use crate::i18n::{MessageKey, t};
use crate::parsers::stdin_text;
use crate::render::Frame;
use crate::render::colors::{
    QuotaThresholds, critical, dim, get_context_color, get_quota_color, label, quota_bar, warning,
};
use crate::render::parts::{LabelAlign, added_dirs, bar_label, config_count_parts};
use crate::render::time::{format_absolute_time, format_ago, format_time_left, wall_clock};
use chrono::{DateTime, Datelike, Timelike, Utc};
use lens_types::ansi::RESET;
use lens_types::{display_label, format_bytes};

const MAX_NAMED_MCP_ERRORS: usize = 3;
const MCP_NAME_MAX: usize = 64;

fn mcp_errors(f: &Frame<'_>, names: &[String]) -> String {
    let safe: Vec<String> = names
        .iter()
        .map(|n| display_label(Some(n), MCP_NAME_MAX, ""))
        .filter(|s| !s.is_empty())
        .collect();
    let overflow = if safe.len() > MAX_NAMED_MCP_ERRORS {
        format!(" +{}", safe.len() - MAX_NAMED_MCP_ERRORS)
    } else {
        String::new()
    };
    let joined = safe
        .iter()
        .take(MAX_NAMED_MCP_ERRORS)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    critical(&format!("⚠ {joined}{overflow}"), &f.ctx.config.colors)
}

pub fn environment_line(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    let show_errors = display.show_config_counts || display.show_mcp;
    let failing = if show_errors {
        &f.ctx.transcript.mcp_errors[..]
    } else {
        &[]
    };
    let errors = if !failing.is_empty() {
        mcp_errors(f, failing)
    } else {
        String::new()
    };
    let mcp_suffix = if errors.is_empty() {
        String::new()
    } else {
        format!(" {errors}")
    };
    let mut parts = config_count_parts(f, &mcp_suffix);
    let counted_mcp = !parts.is_empty() && f.ctx.mcp_count > 0;
    if display.show_output_style
        && let Some(style) = stdin_text(
            f.ctx
                .stdin
                .output_style
                .as_ref()
                .and_then(|s| s.name.as_deref()),
            40,
        )
    {
        parts.push(label(&format!("style: {style}"), &f.ctx.config.colors));
    }
    if !errors.is_empty() && !counted_mcp {
        parts.push(errors);
    }
    (!parts.is_empty()).then(|| parts.join(" | "))
}

pub fn prompt_cache_line(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    if !display.show_prompt_cache {
        return None;
    }
    let cache = f.ctx.stdin.prompt_cache.as_ref()?;
    if cache.caching_observed != Some(true) {
        return None;
    }
    let colors = &f.ctx.config.colors;
    let expires_at_ms = cache
        .expires_at
        .filter(|v| v.is_finite())
        .map(|s| (s * 1000.0) as i64)
        .unwrap_or(0);
    let remaining_ms = if cache.warm == Some(true) {
        expires_at_ms - f.now_ms
    } else {
        0
    };
    let value = if remaining_ms <= 0 {
        label(
            &format!("⏱ {}", t(f.lang(), MessageKey::StatusExpired)),
            colors,
        )
    } else {
        let ttl_secs: i64 = match cache.ttl.as_deref() {
            Some("1h") => 3600,
            _ => 300,
        };
        let warn_ms = (ttl_secs / 5).max(60) * 1000;
        let when = if display.prompt_cache_format == PromptCacheFormat::Relative {
            format_time_left(remaining_ms)
        } else {
            format_absolute_time(
                expires_at_ms,
                f.now_ms,
                wall_clock(display),
                MessageKey::FormatUntilTime,
                f.lang(),
                &f.ctx.clock,
            )
        };
        let until = format!("⏱ {when}");
        if remaining_ms <= warn_ms {
            warning(&until, colors)
        } else {
            format!(
                "{}{until}{RESET}",
                get_context_color(
                    0,
                    colors,
                    display.context_warning_threshold,
                    display.context_critical_threshold
                )
            )
        }
    };
    Some(format!(
        "{} {value}",
        label(t(f.lang(), MessageKey::LabelPromptCache), colors)
    ))
}

pub fn cache_hit_rate_line(f: &Frame<'_>) -> Option<String> {
    if !f.ctx.config.display.show_cache_hit_rate {
        return None;
    }
    let ratio = f.ctx.stdin.prompt_cache.as_ref()?.hit_ratio?;
    if !ratio.is_finite() {
        return None;
    }
    let pct = (ratio * 100.0).clamp(0.0, 100.0);
    Some(format!(
        "{} {}%",
        label(
            t(f.lang(), MessageKey::LabelCacheHitRate),
            &f.ctx.config.colors
        ),
        lens_types::format::format_fixed_js(pct, 1)
    ))
}

pub fn session_time_line(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    let colors = &f.ctx.config.colors;
    let mut parts = Vec::new();
    if display.show_session_start_date
        && let Some(start_ms) = f.ctx.transcript.session_start_ms
        && let Some(dt) = DateTime::<Utc>::from_timestamp_millis(start_ms)
    {
        let local = dt.with_timezone(&f.ctx.clock.tz);
        let formatted = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute()
        );
        parts.push(format!(
            "{} {formatted}",
            label(
                &format!("{}:", t(f.lang(), MessageKey::LabelSessionStarted)),
                colors
            )
        ));
    }
    if display.show_last_response_at
        && let Some(last_ms) = f.ctx.transcript.last_assistant_response_at_ms
    {
        parts.push(format!(
            "{} {}",
            label(
                &format!("{}:", t(f.lang(), MessageKey::LabelLastReply)),
                colors
            ),
            format_ago(f.now_ms - last_ms, f.lang())
        ));
    }
    (!parts.is_empty()).then(|| parts.join(&format!(" {} ", label("│", colors))))
}

pub fn memory_line(f: &Frame<'_>, align: LabelAlign) -> Option<String> {
    if f.ctx.config.line_layout != LineLayoutType::Expanded
        || !f.ctx.config.display.show_memory_usage
    {
        return None;
    }
    let mem = f.ctx.memory_usage?;
    let colors = &f.ctx.config.colors;
    let prefix = bar_label(
        MessageKey::LabelApproxRam,
        f.lang(),
        f.ambiguous_wide,
        colors,
        LabelAlign {
            align: align.align,
            include_memory_in_width: true,
        },
    );
    let pct = format!(
        "{}{}%{RESET}",
        get_quota_color(mem.used_percent, colors, None, QuotaThresholds::default()),
        mem.used_percent
    );
    let bar = quota_bar(
        mem.used_percent,
        f.bar_width,
        colors,
        None,
        QuotaThresholds::default(),
    );
    Some(format!(
        "{prefix} {bar} {} / {} ({pct})",
        format_bytes(mem.used_bytes),
        format_bytes(mem.total_bytes)
    ))
}

pub fn added_dirs_line(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    if !display.show_added_dirs || display.added_dirs_layout != AddedDirsLayout::Line {
        return None;
    }
    let dirs = added_dirs(f, "", &dim(", "))?;
    Some(format!(
        "{} {dirs}",
        label("Added dirs:", &f.ctx.config.colors)
    ))
}
