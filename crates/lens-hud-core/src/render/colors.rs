use crate::config::{DisplayConfig, HudColorOverrides, HudColorValue, UsageValueMode};
use crate::parsers::{UsagePace, is_pace_alert};
use lens_types::ansi::{DIM, RESET};

const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const YELLOW: &str = "\x1b[33m";
const MAGENTA: &str = "\x1b[35m";
const CYAN: &str = "\x1b[36m";
const BRIGHT_BLUE: &str = "\x1b[94m";
const BRIGHT_MAGENTA: &str = "\x1b[95m";
const CLAUDE_ORANGE: &str = "\x1b[38;5;208m";

fn resolve_ansi(value: &HudColorValue, fallback: &'static str) -> String {
    match value {
        HudColorValue::Indexed(n) => format!("\x1b[38;5;{n}m"),
        HudColorValue::NamedOrHex(s) => {
            if s.starts_with('#')
                && s.len() == 7
                && let (Ok(r), Ok(g), Ok(b)) = (
                    u8::from_str_radix(&s[1..3], 16),
                    u8::from_str_radix(&s[3..5], 16),
                    u8::from_str_radix(&s[5..7], 16),
                )
            {
                return format!("\x1b[38;2;{r};{g};{b}m");
            }
            match s.as_str() {
                "dim" => DIM.to_owned(),
                "red" => RED.to_owned(),
                "green" => GREEN.to_owned(),
                "yellow" => YELLOW.to_owned(),
                "magenta" => MAGENTA.to_owned(),
                "cyan" => CYAN.to_owned(),
                "brightBlue" => BRIGHT_BLUE.to_owned(),
                "brightMagenta" => BRIGHT_MAGENTA.to_owned(),
                _ => fallback.to_owned(),
            }
        }
    }
}

fn colorize(text: &str, color: &str) -> String {
    format!("{color}{text}{RESET}")
}

pub fn green(text: &str) -> String {
    colorize(text, GREEN)
}
pub fn yellow(text: &str) -> String {
    colorize(text, YELLOW)
}
pub fn red(text: &str) -> String {
    colorize(text, RED)
}
pub fn cyan(text: &str) -> String {
    colorize(text, CYAN)
}
pub fn magenta(text: &str) -> String {
    colorize(text, MAGENTA)
}
pub fn dim(text: &str) -> String {
    colorize(text, DIM)
}

pub fn model(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.model, CYAN))
}
pub fn project(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.project, YELLOW))
}
pub fn git(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.git, MAGENTA))
}
pub fn git_branch(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.git_branch, CYAN))
}
pub fn label(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.label, DIM))
}
pub fn custom(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.custom, CLAUDE_ORANGE))
}
pub fn warning(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.warning, YELLOW))
}
pub fn critical(text: &str, c: &HudColorOverrides) -> String {
    colorize(text, &resolve_ansi(&c.critical, RED))
}

pub fn get_context_color(
    percent: u64,
    c: &HudColorOverrides,
    warn_threshold: f64,
    crit_threshold: f64,
) -> String {
    let p = percent as f64;
    if p >= crit_threshold {
        resolve_ansi(&c.critical, RED)
    } else if p >= warn_threshold {
        resolve_ansi(&c.warning, YELLOW)
    } else {
        resolve_ansi(&c.context, GREEN)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuotaThresholds {
    pub caution: f64,
    pub warning: f64,
    pub critical: f64,
}

impl Default for QuotaThresholds {
    fn default() -> Self {
        Self {
            caution: 0.0,
            warning: 75.0,
            critical: 90.0,
        }
    }
}

pub fn quota_thresholds(display: &DisplayConfig) -> QuotaThresholds {
    QuotaThresholds {
        caution: display.usage_caution_threshold,
        warning: display.usage_warning_threshold,
        critical: display.usage_critical_threshold,
    }
}

pub fn get_quota_color(
    percent: u64,
    c: &HudColorOverrides,
    pace: Option<UsagePace>,
    thresholds: QuotaThresholds,
) -> String {
    let p = percent as f64;
    if p >= thresholds.critical || pace == Some(UsagePace::Critical) {
        resolve_ansi(&c.critical, RED)
    } else if p >= thresholds.warning || pace == Some(UsagePace::Warning) {
        resolve_ansi(&c.usage_warning, BRIGHT_MAGENTA)
    } else if thresholds.caution > 0.0 && p >= thresholds.caution {
        resolve_ansi(&c.usage_caution, YELLOW)
    } else {
        resolve_ansi(&c.usage, BRIGHT_BLUE)
    }
}

pub fn format_quota_percent(
    percent: Option<u64>,
    c: &HudColorOverrides,
    mode: UsageValueMode,
    pace: Option<UsagePace>,
    thresholds: QuotaThresholds,
) -> String {
    let Some(pct) = percent else {
        return label("--", c);
    };
    let color = get_quota_color(pct, c, pace, thresholds);
    let display_pct = match mode {
        UsageValueMode::Remaining => 100u64.saturating_sub(pct),
        UsageValueMode::Percent => pct,
    };
    let marker = if is_pace_alert(pace) {
        format!(
            " {}",
            colorize(
                "▲",
                &get_quota_color(0, c, pace, QuotaThresholds::default())
            )
        )
    } else {
        String::new()
    };
    format!("{color}{display_pct}%{RESET}{marker}")
}

fn js_round_usize(val: f64) -> usize {
    if !val.is_finite() || val <= 0.0 {
        0
    } else {
        (val + 0.5).floor() as usize
    }
}

pub fn quota_bar(
    percent: u64,
    width: usize,
    c: &HudColorOverrides,
    pace: Option<UsagePace>,
    thresholds: QuotaThresholds,
) -> String {
    let safe_pct = percent.min(100);
    let filled = js_round_usize((safe_pct as f64 / 100.0) * width as f64).min(width);
    let empty = width - filled;
    let color = get_quota_color(safe_pct, c, pace, thresholds);
    format!(
        "{color}{}{DIM}{}{RESET}",
        c.bar_filled.repeat(filled),
        c.bar_empty.repeat(empty)
    )
}

pub fn colored_bar(
    percent: u64,
    width: usize,
    c: &HudColorOverrides,
    warn_threshold: f64,
    crit_threshold: f64,
) -> String {
    let safe_pct = percent.min(100);
    let filled = js_round_usize((safe_pct as f64 / 100.0) * width as f64).min(width);
    let empty = width - filled;
    let color = get_context_color(safe_pct, c, warn_threshold, crit_threshold);
    format!(
        "{color}{}{DIM}{}{RESET}",
        c.bar_filled.repeat(filled),
        c.bar_empty.repeat(empty)
    )
}
