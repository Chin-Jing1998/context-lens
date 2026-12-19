use crate::config::{CompactContextFormat, ContextDetailMode, ContextValueMode};
use crate::i18n::{MessageKey, t};
use crate::parsers::{ContextUsage, get_context_usage};
use crate::render::Frame;
use crate::render::colors::{colored_bar, get_context_color, label};
use crate::render::parts::{LabelAlign, bar_label};
use lens_types::ansi::RESET;
use lens_types::format_tokens;

fn format_context_value(ctx: ContextUsage, mode: ContextValueMode) -> String {
    let ratio = if ctx.size > 0 {
        format!("{}/{}", format_tokens(ctx.tokens), format_tokens(ctx.size))
    } else {
        format_tokens(ctx.tokens)
    };
    match mode {
        ContextValueMode::Tokens => ratio,
        ContextValueMode::Both => {
            if ctx.other_window {
                format!("{}% ({})", ctx.percent, format_tokens(ctx.tokens))
            } else if ctx.size > 0 {
                format!("{}% ({ratio})", ctx.percent)
            } else {
                format!("{}%", ctx.percent)
            }
        }
        ContextValueMode::Remaining => format!("{}%", 100u64.saturating_sub(ctx.percent)),
        ContextValueMode::Percent => format!("{}%", ctx.percent),
    }
}

pub fn context_usage(f: &Frame<'_>) -> ContextUsage {
    let window = f
        .ctx
        .config
        .display
        .auto_compact_window
        .or(f.ctx.context_budget);
    get_context_usage(&f.ctx.stdin, window, f.ctx.transcript.context_tokens)
}

pub fn context_bar_and_value(f: &Frame<'_>) -> (Option<String>, String) {
    let display = &f.ctx.config.display;
    let colors = &f.ctx.config.colors;
    let ctx = context_usage(f);

    let value_mode = match display.compact_context_format {
        CompactContextFormat::Minimal => ContextValueMode::Percent,
        CompactContextFormat::Full => display.context_value,
    };

    let color = get_context_color(
        ctx.percent,
        colors,
        display.context_warning_threshold,
        display.context_critical_threshold,
    );
    let value = format!("{color}{}{RESET}", format_context_value(ctx, value_mode));
    let bar = if display.show_context_bar {
        Some(colored_bar(
            ctx.percent,
            f.bar_width,
            colors,
            display.context_warning_threshold,
            display.context_critical_threshold,
        ))
    } else {
        None
    };
    (bar, value)
}

pub fn token_breakdown(f: &Frame<'_>) -> String {
    let display = &f.ctx.config.display;
    if !display.show_token_breakdown {
        return String::new();
    }
    let Some(usage) = f
        .ctx
        .stdin
        .context_window
        .as_ref()
        .and_then(|cw| cw.current_usage.as_ref())
    else {
        return String::new();
    };
    let ctx = context_usage(f);
    match display.context_detail_mode {
        ContextDetailMode::Never => return String::new(),
        ContextDetailMode::Always => {}
        ContextDetailMode::Warning => {
            if (ctx.percent as f64) < display.context_warning_threshold {
                return String::new();
            }
        }
        ContextDetailMode::Critical => {
            if (ctx.percent as f64) < display.context_critical_threshold {
                return String::new();
            }
        }
    }

    let nonneg = |v: Option<f64>| match v {
        Some(n) if n.is_finite() && n > 0.0 => n.trunc() as u64,
        _ => 0,
    };
    let input = format_tokens(nonneg(usage.input_tokens));
    let cache = format_tokens(
        nonneg(usage.cache_creation_input_tokens) + nonneg(usage.cache_read_input_tokens),
    );
    label(
        &format!(
            " ({}: {input}, {}: {cache})",
            t(f.lang(), MessageKey::FormatIn),
            t(f.lang(), MessageKey::FormatCache)
        ),
        &f.ctx.config.colors,
    )
}

pub fn context_line(f: &Frame<'_>, align: LabelAlign) -> String {
    let (bar, value) = context_bar_and_value(f);
    let prefix = bar_label(
        MessageKey::LabelContext,
        f.lang(),
        f.ambiguous_wide,
        &f.ctx.config.colors,
        align,
    );
    let bar_str = match bar {
        Some(b) => format!("{b} "),
        None => String::new(),
    };
    format!("{prefix} {bar_str}{value}{}", token_breakdown(f))
}
