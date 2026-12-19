use crate::config::{DisplayConfig, HourCycleMode, TimeFormatMode};
use crate::i18n::{Language, MessageKey, interpolate, t};
use crate::types::ClockConfig;
use chrono::{DateTime, Datelike, Timelike, Utc};

const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone, Copy)]
pub struct WallClockOptions {
    pub hour_cycle: HourCycleMode,
    pub show_seconds: bool,
}

pub fn wall_clock(display: &DisplayConfig) -> WallClockOptions {
    WallClockOptions {
        hour_cycle: display.hour_cycle,
        show_seconds: display.show_clock_seconds,
    }
}

fn format_duration_remaining(ms: i64) -> String {
    let total_mins = ((ms + 59_999) / 60_000).max(0) as u64;
    if total_mins < 60 {
        return format!("{total_mins}m");
    }
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours >= 24 {
        let days = hours / 24;
        if !hours.is_multiple_of(24) {
            format!("{days}d {}h", hours % 24)
        } else {
            format!("{days}d")
        }
    } else if mins > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{hours}h")
    }
}

/// `4m`, `1h 5m`, or `35s` once under a minute is left.
pub fn format_time_left(ms: i64) -> String {
    if ms <= 59_000 {
        format!("{}s", ((ms + 999) / 1000).max(0))
    } else {
        format_duration_remaining(ms)
    }
}

fn format_clock_time(
    hour24: u32,
    minute: u32,
    second: u32,
    opts: WallClockOptions,
    clock: &ClockConfig,
) -> String {
    let effective = match opts.hour_cycle {
        HourCycleMode::Auto => {
            if clock.locale_24h {
                HourCycleMode::H23
            } else {
                HourCycleMode::H12
            }
        }
        other => other,
    };
    let sec = if opts.show_seconds {
        format!(":{second:02}")
    } else {
        String::new()
    };
    match effective {
        HourCycleMode::H23 => format!("{hour24:02}:{minute:02}{sec}"),
        HourCycleMode::H24 => {
            let h = if hour24 == 0 { 24 } else { hour24 };
            format!("{h:02}:{minute:02}{sec}")
        }
        HourCycleMode::H11 => {
            let h = hour24 % 12;
            let suffix = if hour24 < 12 { "AM" } else { "PM" };
            format!("{h:02}:{minute:02}{sec} {suffix}")
        }
        HourCycleMode::H12 | HourCycleMode::Auto => {
            let h = match hour24 % 12 {
                0 => 12,
                n => n,
            };
            let suffix = if hour24 < 12 { "AM" } else { "PM" };
            format!("{h:02}:{minute:02}{sec} {suffix}")
        }
    }
}

pub fn format_absolute_time(
    at_ms: i64,
    now_ms: i64,
    opts: WallClockOptions,
    pattern: MessageKey,
    lang: Language,
    clock: &ClockConfig,
) -> String {
    let Some(at_utc) = DateTime::<Utc>::from_timestamp_millis(at_ms) else {
        return String::new();
    };
    let Some(now_utc) = DateTime::<Utc>::from_timestamp_millis(now_ms) else {
        return String::new();
    };
    let at_local = at_utc.with_timezone(&clock.tz);
    let now_local = now_utc.with_timezone(&clock.tz);
    let time = format_clock_time(
        at_local.hour(),
        at_local.minute(),
        at_local.second(),
        opts,
        clock,
    );
    let same_day = at_local.year() == now_local.year()
        && at_local.month() == now_local.month()
        && at_local.day() == now_local.day();
    let value = if same_day {
        time
    } else if clock.locale_zh {
        format!("{}月{}日 {time}", at_local.month(), at_local.day())
    } else {
        let month_idx = at_local.month0() as usize;
        let month_name = MONTHS_EN.get(month_idx).copied().unwrap_or("Jan");
        format!("{month_name} {} {time}", at_local.day())
    };
    interpolate(t(lang, pattern), "time", &value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimpleResetFormat {
    Relative,
    Absolute,
    Both,
}

pub fn format_reset_time(
    reset_at_ms: Option<i64>,
    mode: SimpleResetFormat,
    opts: WallClockOptions,
    now_ms: i64,
    lang: Language,
    clock: &ClockConfig,
) -> String {
    let Some(reset_ms) = reset_at_ms else {
        return String::new();
    };
    let remaining_ms = reset_ms - now_ms;
    if remaining_ms <= 0 {
        return String::new();
    }
    if mode == SimpleResetFormat::Relative {
        return format_duration_remaining(remaining_ms);
    }
    let abs = format_absolute_time(
        reset_ms,
        now_ms,
        opts,
        MessageKey::FormatAbsoluteTime,
        lang,
        clock,
    );
    if mode == SimpleResetFormat::Absolute {
        abs
    } else {
        format!("{}, {abs}", format_duration_remaining(remaining_ms))
    }
}

fn format_elapsed(reset_at_ms: Option<i64>, window_ms: i64, now_ms: i64, lang: Language) -> String {
    let Some(reset_ms) = reset_at_ms else {
        return String::new();
    };
    let start_ms = reset_ms - window_ms;
    let pct = (((now_ms - start_ms) as f64 / window_ms as f64) * 100.0 + 0.5).floor() as i64;
    let clamped = pct.clamp(0, 100);
    interpolate(
        t(lang, MessageKey::FormatElapsed),
        "value",
        &clamped.to_string(),
    )
}

pub fn format_window_time(
    reset_at_ms: Option<i64>,
    window_ms: i64,
    time_format: TimeFormatMode,
    opts: WallClockOptions,
    now_ms: i64,
    lang: Language,
    clock: &ClockConfig,
) -> String {
    match time_format {
        TimeFormatMode::Elapsed => format_elapsed(reset_at_ms, window_ms, now_ms, lang),
        TimeFormatMode::ElapsedAndAbsolute => {
            let elapsed = format_elapsed(reset_at_ms, window_ms, now_ms, lang);
            let abs = format_reset_time(
                reset_at_ms,
                SimpleResetFormat::Absolute,
                opts,
                now_ms,
                lang,
                clock,
            );
            if !elapsed.is_empty() && !abs.is_empty() {
                format!("{elapsed}, {abs}")
            } else if !elapsed.is_empty() {
                elapsed
            } else {
                abs
            }
        }
        TimeFormatMode::Relative => format_reset_time(
            reset_at_ms,
            SimpleResetFormat::Relative,
            opts,
            now_ms,
            lang,
            clock,
        ),
        TimeFormatMode::Absolute => format_reset_time(
            reset_at_ms,
            SimpleResetFormat::Absolute,
            opts,
            now_ms,
            lang,
            clock,
        ),
        TimeFormatMode::Both => format_reset_time(
            reset_at_ms,
            SimpleResetFormat::Both,
            opts,
            now_ms,
            lang,
            clock,
        ),
    }
}

pub const fn limit_time_format(time_format: TimeFormatMode) -> SimpleResetFormat {
    match time_format {
        TimeFormatMode::ElapsedAndAbsolute | TimeFormatMode::Absolute => {
            SimpleResetFormat::Absolute
        }
        TimeFormatMode::Elapsed | TimeFormatMode::Relative => SimpleResetFormat::Relative,
        TimeFormatMode::Both => SimpleResetFormat::Both,
    }
}

pub fn format_ago(ms: i64, lang: Language) -> String {
    if ms < 0 {
        return t(lang, MessageKey::FormatJustNow).to_owned();
    }
    let ago = |val: String| interpolate(t(lang, MessageKey::FormatRelativeTime), "value", &val);
    let seconds = ms / 1000;
    if seconds < 60 {
        return ago(format!("{seconds}s"));
    }
    let minutes = seconds / 60;
    if minutes < 60 {
        return ago(format!("{minutes}m"));
    }
    let hours = minutes / 60;
    if hours < 24 {
        return ago(if minutes % 60 > 0 {
            format!("{hours}h {}m", minutes % 60)
        } else {
            format!("{hours}h")
        });
    }
    let days = hours / 24;
    ago(if hours % 24 > 0 {
        format!("{days}d {}h", hours % 24)
    } else {
        format!("{days}d")
    })
}
