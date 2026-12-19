use crate::config::TimeFormatMode;
use crate::i18n::{MessageKey, t};
use crate::parsers::{FIVE_HOUR_WINDOW_MS, SEVEN_DAY_WINDOW_MS, UsagePace, resolve_usage_paces};
use crate::render::colors::{critical, format_quota_percent, label, quota_bar, quota_thresholds};
use crate::render::parts::{LabelAlign, bar_label};
use crate::render::time::{
    SimpleResetFormat, format_reset_time, format_window_time, limit_time_format, wall_clock,
};
use crate::render::{Frame, Layout};

struct UsageWindow<'a> {
    label: &'a str,
    label_key: Option<MessageKey>,
    percent: Option<u64>,
    reset_at_ms: Option<i64>,
    window_ms: i64,
    pace: Option<UsagePace>,
    force_label: bool,
    duration_label: Option<&'a str>,
}

fn format_window(f: &Frame<'_>, layout: Layout, w: UsageWindow<'_>, align: LabelAlign) -> String {
    let display = &f.ctx.config.display;
    let colors = &f.ctx.config.colors;
    let time_format = display.time_format;
    let thresholds = quota_thresholds(display);
    let percent = format_quota_percent(w.percent, colors, display.usage_value, w.pace, thresholds);
    let reset = format_window_time(
        w.reset_at_ms,
        w.window_ms,
        time_format,
        wall_clock(display),
        f.now_ms,
        f.lang(),
        &f.ctx.clock,
    );

    if display.usage_compact {
        return if !reset.is_empty() {
            format!(
                "{} {percent} {}",
                label(&format!("{}:", w.label), colors),
                label(&format!("({reset})"), colors)
            )
        } else {
            format!("{} {percent}", label(&format!("{}:", w.label), colors))
        };
    }

    let elapsed_mode = matches!(
        time_format,
        TimeFormatMode::Elapsed | TimeFormatMode::ElapsedAndAbsolute
    );
    let wording = display.show_reset_label && !elapsed_mode;
    let reset_text = if !reset.is_empty() && wording {
        let key = if time_format == TimeFormatMode::Absolute {
            MessageKey::FormatResets
        } else {
            MessageKey::FormatResetsIn
        };
        format!("{} {reset}", t(f.lang(), key))
    } else {
        reset.clone()
    };

    let styled_label = match w.label_key {
        Some(k) => bar_label(k, f.lang(), f.ambiguous_wide, colors, align),
        None => label(w.label, colors),
    };

    if display.usage_bar_enabled {
        let bar_reset = if layout == Layout::Compact
            && time_format == TimeFormatMode::Relative
            && !reset.is_empty()
        {
            format!("{reset} / {}", w.duration_label.unwrap_or(w.label))
        } else {
            reset_text
        };
        let suffix = if bar_reset.is_empty() {
            String::new()
        } else {
            format!(" ({bar_reset})")
        };
        let body = format!(
            "{} {percent}{suffix}",
            quota_bar(
                w.percent.unwrap_or(0),
                f.bar_width,
                colors,
                w.pace,
                thresholds
            )
        );
        if w.force_label {
            format!("{styled_label} {body}")
        } else {
            body
        }
    } else {
        let suffix = if reset_text.is_empty() {
            String::new()
        } else {
            format!(" ({reset_text})")
        };
        format!("{styled_label} {percent}{suffix}")
    }
}

fn limit_notice(f: &Frame<'_>) -> String {
    let display = &f.ctx.config.display;
    let Some(usage) = f.ctx.usage_data.as_ref() else {
        return String::new();
    };
    let format = limit_time_format(display.time_format);
    let reset_at_ms = if usage.five_hour == Some(100) {
        usage.five_hour_reset_at_ms
    } else {
        usage.seven_day_reset_at_ms
    };
    let reset = format_reset_time(
        reset_at_ms,
        format,
        wall_clock(display),
        f.now_ms,
        f.lang(),
        &f.ctx.clock,
    );
    if display.usage_compact {
        let suffix = if reset.is_empty() {
            String::new()
        } else {
            format!(" ({reset})")
        };
        return critical(&format!("⚠ Limit{suffix}"), &f.ctx.config.colors);
    }
    let resets_key = if format == SimpleResetFormat::Absolute {
        MessageKey::FormatResets
    } else {
        MessageKey::FormatResetsIn
    };
    let suffix = if reset.is_empty() {
        String::new()
    } else if display.show_reset_label {
        format!(" ({} {reset})", t(f.lang(), resets_key))
    } else {
        format!(" ({reset})")
    };
    critical(
        &format!("⚠ {}{suffix}", t(f.lang(), MessageKey::StatusLimitReached)),
        &f.ctx.config.colors,
    )
}

pub fn usage_parts(f: &Frame<'_>, layout: Layout, align: LabelAlign) -> Option<Vec<String>> {
    let display = &f.ctx.config.display;
    let usage = f.ctx.usage_data.as_ref()?;
    if !display.show_usage {
        return None;
    }

    let colors = &f.ctx.config.colors;
    let compact = layout == Layout::Compact;
    let usage_label = bar_label(
        MessageKey::LabelUsage,
        f.lang(),
        f.ambiguous_wide,
        colors,
        align,
    );
    let with_label = |part: String| format!("{usage_label} {part}");
    let balance = usage.balance_label.as_deref();
    let with_balance = |mut parts: Vec<String>| -> Vec<String> {
        if let Some(b) = balance {
            parts.push(b.to_owned());
        }
        parts
    };

    let scoped_windows: &[crate::types::ScopedUsageWindow] = if display.show_model_scoped_usage {
        &usage.scoped_windows
    } else {
        &[]
    };
    let has_window_data =
        usage.five_hour.is_some() || usage.seven_day.is_some() || !scoped_windows.is_empty();

    if let Some(b) = balance
        && !has_window_data
    {
        return Some(vec![with_label(b.to_owned())]);
    }

    let paces = resolve_usage_paces(usage, scoped_windows, display, f.now_ms);
    let scoped: Vec<String> = scoped_windows
        .iter()
        .enumerate()
        .map(|(i, w)| {
            format_window(
                f,
                layout,
                UsageWindow {
                    label: &w.label,
                    label_key: None,
                    percent: w.percent,
                    reset_at_ms: w.reset_at_ms,
                    window_ms: SEVEN_DAY_WINDOW_MS,
                    pace: paces.scoped.get(i).copied().flatten(),
                    force_label: true,
                    duration_label: Some("7d"),
                },
                align,
            )
        })
        .collect();

    if usage.is_limit_reached() {
        let notice = limit_notice(f);
        let first = if compact || display.usage_compact {
            notice
        } else {
            with_label(notice)
        };
        let mut out = vec![first];
        out.extend(scoped);
        return Some(with_balance(out));
    }

    let effective_usage = [
        usage.five_hour.unwrap_or(0),
        usage.seven_day.unwrap_or(0),
        scoped_windows
            .iter()
            .filter_map(|w| w.percent)
            .max()
            .unwrap_or(0),
    ]
    .into_iter()
    .max()
    .unwrap_or(0);

    if (effective_usage as f64) < display.usage_threshold && !paces.alert {
        return balance.map(|b| {
            vec![if compact {
                b.to_owned()
            } else {
                with_label(b.to_owned())
            }]
        });
    }

    let five_hour = || {
        format_window(
            f,
            layout,
            UsageWindow {
                label: "5h",
                label_key: None,
                percent: usage.five_hour,
                reset_at_ms: usage.five_hour_reset_at_ms,
                window_ms: FIVE_HOUR_WINDOW_MS,
                pace: paces.five_hour,
                force_label: !compact
                    && !align.align
                    && (paces.show_seven_day || !scoped.is_empty()),
                duration_label: None,
            },
            align,
        )
    };
    let seven_day = || {
        format_window(
            f,
            layout,
            UsageWindow {
                label: if display.usage_compact {
                    "7d"
                } else {
                    t(f.lang(), MessageKey::LabelWeekly)
                },
                label_key: Some(MessageKey::LabelWeekly),
                percent: usage.seven_day,
                reset_at_ms: usage.seven_day_reset_at_ms,
                window_ms: SEVEN_DAY_WINDOW_MS,
                pace: paces.seven_day,
                force_label: true,
                duration_label: None,
            },
            align,
        )
    };

    if display.usage_compact {
        let mut parts = Vec::new();
        if usage.five_hour.is_some() {
            parts.push(five_hour());
        }
        if usage.seven_day.is_some() && (usage.five_hour.is_none() || paces.show_seven_day) {
            parts.push(seven_day());
        }
        parts.extend(scoped);
        return (!parts.is_empty()).then(|| with_balance(parts));
    }

    if usage.five_hour.is_none() && usage.seven_day.is_none() {
        let mut iter = scoped.into_iter();
        if let Some(first) = iter.next() {
            let mut out = vec![with_label(first)];
            out.extend(iter);
            return Some(with_balance(out));
        }
        return balance.map(|b| vec![with_label(b.to_owned())]);
    }

    if usage.five_hour.is_none() {
        let weekly = seven_day();
        let first = if compact { weekly } else { with_label(weekly) };
        let mut out = vec![first];
        out.extend(scoped);
        return Some(with_balance(out));
    }

    let mut out = vec![with_label(five_hour())];
    if paces.show_seven_day {
        out.push(seven_day());
    }
    out.extend(scoped);
    Some(with_balance(out))
}
