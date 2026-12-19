use crate::usage::{measured_totals, totals_token};
use lens_types::{
    Accuracy, ContextView, HudSnapshot, TokenKey, Totals, ansi::wrap_to_width,
    format::format_fixed_js, format_tokens, sanitize_display_text,
};

const RESET: &str = "\x1b[0m";

fn fmt_number(n: Option<u64>) -> String {
    match n {
        None => "—".to_owned(),
        Some(v) => format_tokens(v),
    }
}

fn fmt_percent(p: Option<f64>) -> String {
    match p {
        None => "—".to_owned(),
        Some(v) => format!("{}%", format_fixed_js(v, 1)),
    }
}

fn fg_hex(hex: &str) -> String {
    let clean = hex.strip_prefix('#').unwrap_or(hex);
    if clean.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        )
    {
        return format!("\x1b[38;2;{r};{g};{b}m");
    }
    String::new()
}

fn totals_line(name: &str, t: &Totals) -> String {
    let reading = |key: TokenKey| -> String {
        if measured_totals(t, key) {
            fmt_number(Some(totals_token(t, key)))
        } else {
            fmt_number(None)
        }
    };
    format!(
        "{name} · 输入总量 {} · 未缓存输入 {} · 输出 {} · 缓存读取 {} · 缓存写入 {} · 命中率 {}",
        reading(TokenKey::Input),
        fmt_number(t.uncached_input),
        reading(TokenKey::Output),
        reading(TokenKey::CacheRead),
        reading(TokenKey::CacheWrite),
        fmt_percent(t.hit_rate.map(|h| h * 100.0)),
    )
}

pub fn render_lens_lines(snapshot: &HudSnapshot, columns: usize) -> Vec<String> {
    let c = &snapshot.context;
    let mut remaining = 30usize;
    let mut bar = String::new();
    for segment in &c.segments {
        let pct = segment.percent.unwrap_or(0.0);
        let blocks = ((pct * 30.0 / 100.0).round().max(0.0) as usize).min(remaining);
        remaining -= blocks;
        bar.push_str(&fg_hex(&segment.color));
        bar.push_str(&"█".repeat(blocks));
    }
    bar.push_str("\x1b[2m");
    bar.push_str(&"░".repeat(remaining));
    bar.push_str(RESET);

    let model_disp = {
        let m = snapshot
            .session
            .model_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&snapshot.session.model);
        let clean = sanitize_display_text(m);
        if clean.is_empty() {
            "—".to_owned()
        } else {
            clean
        }
    };

    let mut lines = Vec::new();
    lines.push(format!(
        "Context Lens · {} · {model_disp}",
        sanitize_display_text(&snapshot.session.client)
    ));
    if snapshot.session.client == "claude" {
        lines.push(format!(
            "Context window {} / {} ({}) · model",
            fmt_number(c.used_tokens),
            fmt_number(c.model_tokens),
            fmt_percent(c.window_percent),
        ));
    } else {
        let title = if c.view == ContextView::Model {
            "上下文窗口"
        } else {
            "上下文预算"
        };
        let approx_u = if c.window_estimated == Some(true) && c.used_tokens.is_some() {
            "≈"
        } else {
            ""
        };
        let approx_p = if c.window_estimated == Some(true) && c.percent.is_some() {
            "≈"
        } else {
            ""
        };
        lines.push(format!(
            "{title} {approx_u}{} / {} ({approx_p}{})",
            fmt_number(c.used_tokens),
            fmt_number(c.denominator),
            fmt_percent(c.percent),
        ));
    }
    lines.push(bar);

    for s in &c.segments {
        let approx = if s.accuracy == Accuracy::Estimated {
            "≈"
        } else {
            ""
        };
        lines.push(format!(
            "{}■{RESET} {}: {approx}{} ({})",
            fg_hex(&s.color),
            s.label,
            fmt_number(s.tokens),
            fmt_percent(s.percent),
        ));
    }

    lines.push(totals_line("Main", &snapshot.totals.main));
    if snapshot.totals.agent_count > 0 {
        lines.push(totals_line(
            &format!("Agents ({})", snapshot.totals.agent_count),
            &snapshot.totals.agents,
        ));
        lines.push(totals_line("Total", &snapshot.totals.all));
    }

    let cache_label = match snapshot.cache.state {
        lens_types::CacheStatus::Warm => "warm",
        lens_types::CacheStatus::Cold => "cold",
        lens_types::CacheStatus::Expired => "expired",
        lens_types::CacheStatus::Unknown => "unknown",
    };
    lines.push(format!("Cache (main): {cache_label}"));

    let cost_line = match snapshot.cost.amount {
        None => "Custom cost: unconfigured".to_owned(),
        Some(amt) => format!(
            "Custom cost: {} {} ({})",
            snapshot.cost.currency,
            format_fixed_js(amt, 6),
            if snapshot.cost.complete {
                "estimate"
            } else {
                "partial estimate"
            }
        ),
    };
    lines.push(cost_line);

    if let Some(native_cost) = snapshot.native_cost_usd {
        lines.push(format!(
            "Client cost: USD {}",
            format_fixed_js(native_cost, 4)
        ));
    }

    let claude_prefix = if snapshot.session.client == "claude" {
        format!("{} tokens · ", fmt_number(c.budget.tokens))
    } else {
        String::new()
    };
    let est_suffix = if c.budget.accuracy == Accuracy::Estimated {
        " (estimated)"
    } else {
        ""
    };
    lines.push(format!(
        "Budget: {claude_prefix}{}{est_suffix}",
        sanitize_display_text(&c.budget.source)
    ));

    for w in &snapshot.warnings {
        lines.push(format!("! {}", sanitize_display_text(w)));
    }

    lines
        .into_iter()
        .flat_map(|line| wrap_to_width(&line, columns, false))
        .collect()
}
