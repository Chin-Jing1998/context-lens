use crate::config::{CustomLinePosition, FirstLineSegment, HudElement};
use crate::i18n::{MessageKey, t};
use crate::render::activity::activity_line;
use crate::render::context::{context_bar_and_value, token_breakdown};
use crate::render::lines::{cache_hit_rate_line, prompt_cache_line, session_time_line};
use crate::render::parts::{
    LabelAlign, Part, advisor_part, agent_count_part, auth_part, compactions_part,
    config_count_parts, cost_part, custom_line_part, duration_part, extra_part, model_badge,
    order_parts, project_parts, session_name_part, session_tokens_summary, speed_part,
    version_part, workflow_count_part,
};
use crate::render::usage::usage_parts;
use crate::render::vcs::git_files_line;
use crate::render::{Frame, Layout};
use lens_types::ansi::{separator_line, visible_width};

const ACTIVITY: [HudElement; 5] = [
    HudElement::Tools,
    HudElement::Skills,
    HudElement::Mcp,
    HudElement::Agents,
    HudElement::Todos,
];

fn model_cluster(f: &Frame<'_>) -> String {
    let (bar, value) = context_bar_and_value(f);
    let mut parts = Vec::new();
    if f.ctx.config.display.show_model {
        parts.push(model_badge(f));
    }
    if let Some(b) = bar {
        parts.push(b);
    }
    parts.push(value);
    parts.join(" ")
}

fn session_line(f: &Frame<'_>) -> String {
    let mut parts: Vec<Part> = Vec::new();
    let mut add = |text: Option<String>, key: Option<FirstLineSegment>| {
        if let Some(t) = text
            && !t.is_empty()
        {
            parts.push(Part { key, text: t });
        }
    };
    add(custom_line_part(f, CustomLinePosition::First), None);
    add(Some(model_cluster(f)), Some(FirstLineSegment::Model));
    for p in project_parts(f, Layout::Compact) {
        add(Some(p), Some(FirstLineSegment::Project));
    }
    add(session_name_part(f), Some(FirstLineSegment::SessionName));
    add(version_part(f), Some(FirstLineSegment::Version));
    for p in config_count_parts(f, "") {
        add(Some(p), None);
    }
    if let Some(u) = usage_parts(f, Layout::Compact, LabelAlign::default()) {
        for p in u {
            add(Some(p), None);
        }
    }
    let display = &f.ctx.config.display;
    add(
        session_tokens_summary(f, &format!("{}:", t(f.lang(), MessageKey::FormatTok))),
        None,
    );
    if let Some(comp) = compactions_part(f)
        && (!display.show_compactions_only_when_present || f.ctx.transcript.compaction_count > 0)
    {
        add(Some(comp), Some(FirstLineSegment::Compactions));
    }
    add(advisor_part(f), Some(FirstLineSegment::Advisor));
    add(duration_part(f), Some(FirstLineSegment::Duration));
    add(session_time_line(f), None);
    add(prompt_cache_line(f), None);
    add(cache_hit_rate_line(f), None);
    add(cost_part(f), Some(FirstLineSegment::Cost));
    add(speed_part(f), Some(FirstLineSegment::Speed));
    add(extra_part(f), Some(FirstLineSegment::Extra));
    add(agent_count_part(f), Some(FirstLineSegment::AgentCount));
    add(
        workflow_count_part(f),
        Some(FirstLineSegment::WorkflowCount),
    );
    add(auth_part(f), Some(FirstLineSegment::Auth));
    add(custom_line_part(f, CustomLinePosition::Last), None);

    let line = order_parts(&parts, &f.ctx.config.project_line_order).join(" | ");
    format!("{line}{}", token_breakdown(f))
}

pub fn compact_lines(f: &Frame<'_>) -> Vec<String> {
    let header = session_line(f);
    let activity: Vec<String> = ACTIVITY
        .iter()
        .filter_map(|&el| activity_line(f, el))
        .collect();
    let mut lines = vec![header.clone()];
    if f.ctx.config.display.show_git_files_in_compact
        && let Some(git_files) = git_files_line(f)
    {
        lines.push(git_files);
    }
    if f.ctx.config.show_separators && !activity.is_empty() {
        let widest = visible_width(&header, f.ambiguous_wide).max(20);
        let sep_w = f.width.map_or(widest, |w| widest.min(w));
        lines.push(separator_line(sep_w, f.ambiguous_wide));
    }
    lines.extend(activity);
    lines
}
