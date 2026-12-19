use crate::agy_wire::{WireValue, fields, messages, nested, wire_string};
use anyhow::Result;
use lens_types::{Accuracy, Category, Measurement, MessageKind, MessageSegment};
use regex::Regex;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

static RE_DETAIL_LABEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+: ([A-Z_]+)$").unwrap_or_else(|_| unreachable!()));

fn group_category(kind: u64) -> Option<Category> {
    match kind {
        1 => Some(Category::SystemPrompt),
        2 => Some(Category::SystemTools),
        3 => Some(Category::Rules),
        4 => Some(Category::McpTools),
        5 => Some(Category::Skills),
        6 => Some(Category::Subagents),
        7 => Some(Category::Messages),
        8 => Some(Category::Workflows),
        9 => Some(Category::Plugins),
        10 => Some(Category::Flows),
        _ => None,
    }
}

fn message_category(label: &str) -> MessageKind {
    match label {
        "USER_INPUT" => MessageKind::User,
        "PLANNER_RESPONSE" => MessageKind::Assistant,
        "CHECKPOINT" => MessageKind::Summary,
        "EPHEMERAL_MESSAGE" | "SYSTEM_MESSAGE" => MessageKind::System,
        "GENERIC" | "RUN_COMMAND" | "COMMAND_STATUS" | "SEND_COMMAND_INPUT" | "SHELL_EXEC"
        | "MCP_TOOL" | "VIEW_FILE" | "LIST_DIRECTORY" | "LIST_RESOURCES" | "READ_RESOURCE" => {
            MessageKind::Tools
        }
        _ => MessageKind::Other,
    }
}

pub struct AgyBreakdown {
    pub categories: BTreeMap<Category, Measurement>,
    pub message_breakdown: Option<Vec<MessageSegment>>,
}

pub fn agy_context_breakdown(
    data: Option<&WireValue<'_>>,
    used: u64,
    at: &str,
) -> Result<Option<AgyBreakdown>> {
    if nested(data, &[2])?.get(&2).and_then(WireValue::as_token) != Some(used) {
        return Ok(None);
    }

    let mut categories: BTreeMap<Category, Measurement> = BTreeMap::new();
    let mut parts_order: Vec<MessageKind> = Vec::new();
    let mut parts: HashMap<MessageKind, u64> = HashMap::new();
    let measurement = |tokens: u64| Measurement {
        tokens: Some(tokens),
        accuracy: Accuracy::Estimated,
        source: "Antigravity 上下文快照".to_owned(),
        at: Some(at.to_owned()),
    };

    let mut total = 0u64;
    for value in messages(data, 1)? {
        let group = fields(value, &[2, 4])?;
        let kind = group.get(&2).and_then(WireValue::as_token).unwrap_or(0);
        let tokens = match group.get(&4) {
            Some(v) => match v.as_token() {
                Some(t) => t,
                None => return Ok(None),
            },
            None => 0,
        };
        total = total.saturating_add(tokens);
        if total > used {
            return Ok(None);
        }
        let Some(cat) = group_category(kind) else {
            continue;
        };
        if tokens == 0 {
            continue;
        }
        let prev = categories.get(&cat).and_then(|m| m.tokens).unwrap_or(0);
        categories.insert(cat, measurement(prev.saturating_add(tokens)));
        if cat != Category::Messages {
            continue;
        }
        let val_wire = WireValue::Bytes(value);
        for detail in messages(Some(&val_wire), 5)? {
            let child = fields(detail, &[1, 3])?;
            let raw_label = wire_string(child.get(&1));
            let id = RE_DETAIL_LABEL
                .captures(&raw_label)
                .and_then(|c| c.get(1))
                .map(|m| message_category(m.as_str()))
                .unwrap_or(MessageKind::Other);
            if let Some(count) = child.get(&3).and_then(WireValue::as_token)
                && count > 0
            {
                if !parts.contains_key(&id) {
                    parts_order.push(id);
                }
                *parts.entry(id).or_insert(0) += count;
            }
        }
    }

    let subtotal: u64 = parts.values().copied().sum();
    let msg_tokens = categories
        .get(&Category::Messages)
        .and_then(|m| m.tokens)
        .unwrap_or(0);
    let message_breakdown = (subtotal > 0 && subtotal <= msg_tokens).then(|| {
        parts_order
            .into_iter()
            .filter_map(|id| {
                let tokens = parts.get(&id).copied()?;
                let m = measurement(tokens);
                Some(MessageSegment {
                    id,
                    tokens: m.tokens,
                    source: m.source,
                    accuracy: m.accuracy,
                    at: m.at,
                })
            })
            .collect()
    });

    Ok(Some(AgyBreakdown {
        categories,
        message_breakdown,
    }))
}
