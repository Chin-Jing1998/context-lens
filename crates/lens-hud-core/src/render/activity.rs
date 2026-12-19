use crate::config::HudElement;
use crate::i18n::{MessageKey, t};
use crate::parsers::{effort_info, format_effort};
use crate::render::Frame;
use crate::render::colors::{cyan, green, label, magenta, yellow};
use crate::types::{AgentEntry, AgentStatus, HudTodoStatus, ToolStatus};
use lens_types::{display_label, sanitize_display_text, truncate_string};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static RE_MCP_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^mcp__.+__.+$").unwrap_or_else(|_| unreachable!()));
static RE_BRACKET_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\[[^\]]*\]$").unwrap_or_else(|_| unreachable!()));
static RE_CURRENT_CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^claude-(opus|sonnet|haiku)-(\d+)(?:-(\d+))?(?:-\d{8})?$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_LEGACY_CLAUDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^claude-(\d+)(?:-(\d+))?-(opus|sonnet|haiku)(?:-\d{8})?$")
        .unwrap_or_else(|_| unreachable!())
});

fn shorten_tool_name(raw_name: &str, max_length: usize) -> String {
    let name = sanitize_display_text(raw_name);
    if max_length == 0 {
        return name;
    }
    let shown = if RE_MCP_NAME.is_match(&name) {
        name.rsplit("__").next().unwrap_or(&name)
    } else {
        &name
    };
    truncate_string(shown, max_length, "…")
}

fn shorten_path(target: &str, max_length: usize) -> String {
    let normalized = sanitize_display_text(target).replace('\\', "/");
    let utf16_len: usize = normalized.chars().map(char::len_utf16).sum();
    if utf16_len <= max_length {
        return normalized;
    }
    let filename = normalized
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(&normalized);
    let fname_utf16: usize = filename.chars().map(char::len_utf16).sum();
    if fname_utf16 >= max_length {
        truncate_string(filename, max_length, "...")
    } else {
        format!(".../{filename}")
    }
}

fn tools_line(f: &Frame<'_>) -> Option<String> {
    let display = &f.ctx.config.display;
    let colors = &f.ctx.config.colors;
    let tools: Vec<&crate::types::ToolEntry> = if display.show_skills {
        f.ctx
            .transcript
            .tools
            .iter()
            .filter(|t| t.name != "Skill")
            .collect()
    } else {
        f.ctx.transcript.tools.iter().collect()
    };
    let max_len = display.tool_name_max_length;
    let max_visible = display.tools_max_visible;

    let running: Vec<&crate::types::ToolEntry> = tools
        .iter()
        .copied()
        .filter(|t| t.status == ToolStatus::Running)
        .collect();
    let start = running.len().saturating_sub(2);
    let mut parts: Vec<String> = running[start..]
        .iter()
        .map(|t| {
            let shown = t
                .target
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|s| {
                    if t.name == "Bash" {
                        truncate_string(&sanitize_display_text(s), 20, "...")
                    } else {
                        shorten_path(s, 20)
                    }
                })
                .unwrap_or_default();
            let target = if shown.is_empty() {
                String::new()
            } else {
                label(&format!(": {shown}"), colors)
            };
            format!(
                "{} {}{target}",
                yellow("◐"),
                cyan(&shorten_tool_name(&t.name, max_len))
            )
        })
        .collect();

    // Preserve insertion order on equal count (matching JS Map + stable sort).
    let mut order = Vec::new();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for t in &tools {
        if t.status != ToolStatus::Running {
            let entry = counts.entry(t.name.as_str()).or_insert_with(|| {
                order.push(t.name.as_str());
                0
            });
            *entry += 1;
        }
    }
    let mut sorted: Vec<(&str, usize)> = order
        .into_iter()
        .map(|name| (name, counts.get(name).copied().unwrap_or(0)))
        .collect();
    sorted.sort_by_key(|a| std::cmp::Reverse(a.1));

    let visible_len = if max_visible == 0 {
        sorted.len()
    } else {
        sorted.len().min(max_visible)
    };
    for (name, count) in &sorted[..visible_len] {
        parts.push(format!(
            "{} {} {}",
            green("✓"),
            shorten_tool_name(name, max_len),
            label(&format!("×{count}"), colors)
        ));
    }
    if sorted.len() > visible_len {
        parts.push(label(
            &format!("+{} more", sorted.len() - visible_len),
            colors,
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" | "))
}

const ACTIVITY_NAME_MAX: usize = 64;

fn names_line(f: &Frame<'_>, title: &str, names: &[String], max_visible: usize) -> Option<String> {
    let colors = &f.ctx.config.colors;
    let safe: Vec<String> = names
        .iter()
        .map(|n| display_label(Some(n), ACTIVITY_NAME_MAX, "…"))
        .filter(|s| !s.is_empty())
        .collect();
    if safe.is_empty() {
        return None;
    }
    let take_n = if max_visible == 0 {
        safe.len()
    } else {
        safe.len().min(max_visible)
    };
    let mut shown: Vec<String> = safe[..take_n].iter().map(|n| cyan(n)).collect();
    if safe.len() > take_n {
        shown.push(label(&format!("+{} more", safe.len() - take_n), colors));
    }
    Some(format!(
        "{} {title} {}: {}",
        green("✓"),
        label(&format!("({})", safe.len()), colors),
        shown.join(", ")
    ))
}

const MAX_AGENTS: usize = 3;
const MAX_RECENT_COMPLETED: usize = 2;
const COMPLETED_RETENTION_MS: i64 = 60_000;

fn short_model(model: Option<&str>) -> Option<String> {
    let cleaned = sanitize_display_text(model?).trim().to_owned();
    if cleaned.is_empty() {
        return None;
    }
    let id = RE_BRACKET_SUFFIX.replace(&cleaned, "");
    if let Some(caps) = RE_CURRENT_CLAUDE.captures(&id)
        && let (Some(fam), Some(maj)) = (caps.get(1), caps.get(2))
    {
        let minor = caps
            .get(3)
            .map(|m| format!(".{}", m.as_str()))
            .unwrap_or_default();
        return Some(format!(
            "{}-{}{minor}",
            fam.as_str().to_ascii_lowercase(),
            maj.as_str()
        ));
    }
    if let Some(caps) = RE_LEGACY_CLAUDE.captures(&id)
        && let (Some(maj), Some(fam)) = (caps.get(1), caps.get(3))
    {
        let minor = caps
            .get(2)
            .map(|m| format!(".{}", m.as_str()))
            .unwrap_or_default();
        return Some(format!(
            "{}-{}{minor}",
            fam.as_str().to_ascii_lowercase(),
            maj.as_str()
        ));
    }
    if id.eq_ignore_ascii_case("claude-") {
        None
    } else {
        Some(cleaned)
    }
}

fn format_agent_elapsed(agent: &AgentEntry, now_ms: i64) -> String {
    let ms = (agent.end_time_ms.unwrap_or(now_ms) - agent.start_time_ms).max(0);
    if ms < 1000 {
        return "<1s".to_owned();
    }
    if ms < 60_000 {
        let secs = ((ms as f64 / 1000.0) + 0.5).floor() as u64;
        return format!("{secs}s");
    }
    let total_seconds = (ms / 1000) as u64;
    let mins = total_seconds / 60;
    if mins < 60 {
        format!("{mins}m {}s", total_seconds % 60)
    } else {
        format!("{}h {}m", mins / 60, mins % 60)
    }
}

pub fn shown_agents(agents: &[AgentEntry], now_ms: i64) -> Vec<&AgentEntry> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut running: Vec<&AgentEntry> = agents
        .iter()
        .filter(|a| a.status == AgentStatus::Running)
        .filter(|a| seen.insert(a.id.as_str()))
        .collect();
    if running.len() > MAX_AGENTS {
        running = running.split_off(running.len() - MAX_AGENTS);
    }
    let slots = MAX_RECENT_COMPLETED.min(MAX_AGENTS.saturating_sub(running.len()));
    let mut recent: Vec<&AgentEntry> = agents
        .iter()
        .filter(|a| {
            a.status == AgentStatus::Completed
                && a.end_time_ms
                    .is_some_and(|e| e <= now_ms && now_ms - e <= COMPLETED_RETENTION_MS)
        })
        .filter(|a| seen.insert(a.id.as_str()))
        .collect();
    if slots > 0 {
        if recent.len() > slots {
            recent = recent.split_off(recent.len() - slots);
        }
        running.extend(recent);
    }
    running
}

fn agents_line(f: &Frame<'_>) -> Option<String> {
    let colors = &f.ctx.config.colors;
    let display = &f.ctx.config.display;
    let shown = shown_agents(&f.ctx.transcript.agents, f.now_ms);
    if shown.is_empty() {
        return None;
    }
    let lines: Vec<String> = shown
        .into_iter()
        .map(|agent| {
            let icon = if agent.status == AgentStatus::Running {
                yellow("◐")
            } else {
                green("✓")
            };
            let mut badge_parts = Vec::new();
            if let Some(m) = short_model(agent.model.as_deref()) {
                badge_parts.push(m);
            }
            if display.show_agent_effort
                && let Some(eff) = effort_info(agent.effort.as_deref())
            {
                badge_parts.push(format_effort(&eff, display.effort_format));
            }
            let badge = if badge_parts.is_empty() {
                String::new()
            } else {
                format!(
                    " {}",
                    label(&format!("[{}]", badge_parts.join(" ")), colors)
                )
            };
            let kind = display_label(Some(&agent.kind), 24, "...");
            let kind_str = if kind.is_empty() { "agent" } else { &kind };
            let desc = display_label(agent.description.as_deref(), 40, "...");
            let desc_str = if desc.is_empty() {
                String::new()
            } else {
                label(&format!(": {desc}"), colors)
            };
            format!(
                "{icon} {}{badge}{desc_str} {}",
                magenta(kind_str),
                label(
                    &format!("({})", format_agent_elapsed(agent, f.now_ms)),
                    colors
                )
            )
        })
        .collect();
    Some(lines.join("\n"))
}

fn todos_line(f: &Frame<'_>) -> Option<String> {
    let todos = &f.ctx.transcript.todos;
    if todos.is_empty() {
        return None;
    }
    let colors = &f.ctx.config.colors;
    let completed = todos
        .iter()
        .filter(|t| t.status == HudTodoStatus::Completed)
        .count();
    let progress = label(&format!("({completed}/{})", todos.len()), colors);
    if let Some(current) = todos.iter().find(|t| t.status == HudTodoStatus::InProgress) {
        return Some(format!(
            "{} {} {progress}",
            yellow("▸"),
            truncate_string(&sanitize_display_text(&current.content), 50, "...")
        ));
    }
    if completed == todos.len() {
        Some(format!(
            "{} {} {progress}",
            green("✓"),
            t(f.lang(), MessageKey::StatusAllTodosComplete)
        ))
    } else {
        None
    }
}

pub fn activity_line(f: &Frame<'_>, element: HudElement) -> Option<String> {
    let display = &f.ctx.config.display;
    match element {
        HudElement::Tools => display.show_tools.then(|| tools_line(f)).flatten(),
        HudElement::Skills => display
            .show_skills
            .then(|| {
                names_line(
                    f,
                    "Skills",
                    &f.ctx.transcript.skills,
                    display.skills_max_visible,
                )
            })
            .flatten(),
        HudElement::Mcp => display
            .show_mcp
            .then(|| names_line(f, "MCPs", &f.ctx.transcript.mcp_servers, 4))
            .flatten(),
        HudElement::Agents => display.show_agents.then(|| agents_line(f)).flatten(),
        HudElement::Todos => display.show_todos.then(|| todos_line(f)).flatten(),
        _ => None,
    }
}
