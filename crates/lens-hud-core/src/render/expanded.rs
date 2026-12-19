use crate::config::{CustomLinePosition, FirstLineSegment, HudElement};
use crate::i18n::{MessageKey, t};
use crate::render::activity::activity_line;
use crate::render::context::context_line;
use crate::render::lines::{
    added_dirs_line, cache_hit_rate_line, environment_line, memory_line, prompt_cache_line,
    session_time_line,
};
use crate::render::parts::{
    LabelAlign, Part, advisor_part, agent_count_part, auth_part, compactions_part, cost_part,
    custom_line_part, duration_part, extra_part, model_badge, order_parts, project_parts,
    session_name_part, session_tokens_summary, speed_part, version_part, workflow_count_part,
};
use crate::render::usage::usage_parts;
use crate::render::vcs::git_files_line;
use crate::render::{Frame, Layout};
use lens_types::ansi::{separator_line, visible_width};
use std::collections::{HashMap, HashSet};

fn project_line(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    let mut parts: Vec<Part> = Vec::new();
    let mut add = |text: Option<String>, key: Option<FirstLineSegment>| {
        if let Some(t) = text
            && !t.is_empty()
        {
            parts.push(Part { key, text: t });
        }
    };
    add(custom_line_part(f, CustomLinePosition::First), None);
    if display.show_model {
        add(Some(model_badge(f)), Some(FirstLineSegment::Model));
    }
    for p in project_parts(f, Layout::Expanded) {
        add(Some(p), Some(FirstLineSegment::Project));
    }
    add(advisor_part(f), Some(FirstLineSegment::Advisor));
    add(session_name_part(f), Some(FirstLineSegment::SessionName));
    add(version_part(f), Some(FirstLineSegment::Version));
    add(extra_part(f), Some(FirstLineSegment::Extra));
    add(agent_count_part(f), Some(FirstLineSegment::AgentCount));
    add(
        workflow_count_part(f),
        Some(FirstLineSegment::WorkflowCount),
    );
    add(duration_part(f), Some(FirstLineSegment::Duration));
    if !f.ctx.config.element_order.contains(&HudElement::Cost) {
        add(cost_part(f), Some(FirstLineSegment::Cost));
    }
    add(speed_part(f), Some(FirstLineSegment::Speed));
    add(auth_part(f), Some(FirstLineSegment::Auth));
    add(custom_line_part(f, CustomLinePosition::Last), None);

    if parts.is_empty() {
        return None;
    }
    Some(order_parts(&parts, &f.ctx.config.project_line_order).join(" │ "))
}

fn element_line(f: &Frame<'_>, element: HudElement, align: LabelAlign) -> Option<String> {
    match element {
        HudElement::Project => project_line(f),
        HudElement::AddedDirs => added_dirs_line(f),
        HudElement::Context => Some(context_line(f, align)),
        HudElement::Usage => usage_parts(f, Layout::Expanded, align).map(|p| p.join(" | ")),
        HudElement::PromptCache => prompt_cache_line(f),
        HudElement::CacheHitRate => cache_hit_rate_line(f),
        HudElement::Memory => memory_line(f, align),
        HudElement::Environment => environment_line(f),
        HudElement::SessionTime => session_time_line(f),
        HudElement::SessionTokens => {
            session_tokens_summary(f, t(f.lang(), MessageKey::LabelTokens))
        }
        HudElement::Cost => cost_part(f),
        HudElement::Compactions => compactions_part(f).filter(|_| {
            !f.ctx.config.display.show_compactions_only_when_present
                || f.ctx.transcript.compaction_count > 0
        }),
        other => activity_line(f, other),
    }
}

fn align_right(
    entries: &[(HudElement, String)],
    right_align: &HashSet<HudElement>,
    width: usize,
    ambiguous_wide: bool,
) -> Option<String> {
    let split = entries
        .iter()
        .position(|(el, _)| right_align.contains(el))?;
    if split == 0 {
        return None;
    }
    let left = entries[..split]
        .iter()
        .map(|(_, l)| l.as_str())
        .collect::<Vec<_>>()
        .join(" │ ");
    let right = entries[split..]
        .iter()
        .map(|(_, l)| l.as_str())
        .collect::<Vec<_>>()
        .join(" │ ");
    let gap = width.saturating_sub(
        visible_width(&left, ambiguous_wide) + visible_width(&right, ambiguous_wide),
    );
    Some(format!("{left}{}{right}", " ".repeat(gap)))
}

struct Row {
    line: String,
    activity: bool,
}

pub fn expanded_lines(f: &Frame<'_>) -> Vec<String> {
    let order = &f.ctx.config.element_order;
    let mut groups: HashMap<HudElement, HashSet<HudElement>> = HashMap::new();
    for group in &f.ctx.config.display.merge_groups {
        let members: HashSet<HudElement> = group.iter().copied().collect();
        for &el in group {
            groups.entry(el).or_insert_with(|| members.clone());
        }
    }
    let right_align: HashSet<HudElement> =
        f.ctx.config.display.right_align.iter().copied().collect();

    let memory_visible = order.contains(&HudElement::Memory)
        && f.ctx.config.display.show_memory_usage
        && f.ctx.memory_usage.is_some();
    let other_bar_visible = order.contains(&HudElement::Context)
        || (order.contains(&HudElement::Usage)
            && usage_parts(f, Layout::Expanded, LabelAlign::default()).is_some());
    let separate_align = if memory_visible && other_bar_visible {
        LabelAlign {
            align: true,
            include_memory_in_width: true,
        }
    } else {
        LabelAlign::default()
    };
    let stacked_align = LabelAlign {
        align: true,
        include_memory_in_width: memory_visible,
    };

    let mut rows: Vec<Row> = Vec::new();
    let mut seen: HashSet<HudElement> = HashSet::new();
    let mut index = 0usize;

    while index < order.len() {
        let element = order[index];
        if seen.contains(&element) {
            index += 1;
            continue;
        }

        let mut sequence = Vec::new();
        if let Some(group) = groups.get(&element) {
            let mut next = index;
            while next < order.len() && group.contains(&order[next]) && !seen.contains(&order[next])
            {
                sequence.push(order[next]);
                next += 1;
            }
        }

        if sequence.len() <= 1 {
            seen.insert(element);
            if let Some(line) = element_line(f, element, separate_align) {
                rows.push(Row {
                    line,
                    activity: element.is_activity(),
                });
            }
            index += 1;
            continue;
        }

        index += sequence.len();
        for &member in &sequence {
            seen.insert(member);
        }
        let group_align = if memory_visible && !sequence.contains(&HudElement::Memory) {
            separate_align
        } else {
            LabelAlign::default()
        };
        let entries: Vec<(HudElement, String)> = sequence
            .iter()
            .filter_map(|&member| element_line(f, member, group_align).map(|line| (member, line)))
            .collect();

        if entries.is_empty() {
            continue;
        }
        if entries.len() == 1 {
            let (only, line) = &entries[0];
            rows.push(Row {
                line: element_line(f, *only, separate_align).unwrap_or_else(|| line.clone()),
                activity: only.is_activity(),
            });
            continue;
        }

        let combined = entries
            .iter()
            .map(|(_, l)| l.as_str())
            .collect::<Vec<_>>()
            .join(" │ ");
        let fits = f
            .width
            .is_none_or(|w| visible_width(&combined, f.ambiguous_wide) <= w);
        if fits {
            let aligned = f
                .width
                .and_then(|w| align_right(&entries, &right_align, w, f.ambiguous_wide));
            rows.push(Row {
                line: aligned.unwrap_or(combined),
                activity: entries.iter().any(|(m, _)| m.is_activity()),
            });
        } else {
            for (member, line) in entries {
                rows.push(Row {
                    line: element_line(f, member, stacked_align).unwrap_or(line),
                    activity: member.is_activity(),
                });
            }
        }
    }

    let first_activity = rows.iter().position(|r| r.activity);
    let widest_pre = first_activity
        .map(|fa| {
            rows[..fa]
                .iter()
                .map(|r| visible_width(&r.line, f.ambiguous_wide))
                .max()
                .unwrap_or(0)
                .max(20)
        })
        .unwrap_or(20);

    let mut lines: Vec<String> = rows.into_iter().map(|r| r.line).collect();
    if let Some(git_files) = git_files_line(f) {
        lines.push(git_files);
    }
    if !order.contains(&HudElement::SessionTokens)
        && let Some(tokens) = element_line(f, HudElement::SessionTokens, LabelAlign::default())
    {
        lines.push(tokens);
    }
    if !order.contains(&HudElement::Compactions)
        && let Some(compactions) = element_line(f, HudElement::Compactions, LabelAlign::default())
    {
        lines.push(compactions);
    }

    if f.ctx.config.show_separators
        && let Some(fa) = first_activity
        && fa > 0
    {
        let sep_w = f.width.map_or(widest_pre, |w| widest_pre.min(w));
        lines.insert(fa, separator_line(sep_w, f.ambiguous_wide));
    }

    lines
}
