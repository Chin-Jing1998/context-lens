use crate::claude_context::EstimateFn;
use chrono::DateTime;
use lens_hud_runtime::paths::sha256_hex;
use lens_types::{Category, Client, Measurement, MessageKind, MessageSegment, SessionInfo};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

static RE_LOCAL_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*<(?:local-command-(?:stdout|caveat)|command-name)>")
        .unwrap_or_else(|_| unreachable!())
});

#[derive(Debug, Clone)]
struct Part {
    text: String,
    category: Category,
    at: String,
    owner: Option<String>,
    kind: Option<MessageKind>,
}

#[derive(Debug, Clone)]
struct Checkpoint {
    parts: Vec<Part>,
    at: String,
}

fn text_blocks(value: Option<&Value>) -> Vec<String> {
    let Some(val) = value else {
        return Vec::new();
    };
    if let Some(s) = val.as_str() {
        return if s.is_empty() {
            Vec::new()
        } else {
            vec![s.to_owned()]
        };
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(block) = item.as_object() else {
            continue;
        };
        let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
        match btype {
            "text" | "input_text" | "output_text" | "summary_text" => {
                if let Some(t) = block.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    out.push(t.to_owned());
                }
            }
            "thinking" => {
                if let Some(t) = block.get("thinking").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    out.push(t.to_owned());
                }
            }
            "tool_result" => {
                out.extend(text_blocks(block.get("content")));
            }
            "tool_use" => {
                if let Some(name) = block.get("name").and_then(Value::as_str) {
                    out.push(name.to_owned());
                    let inp = block
                        .get("input")
                        .cloned()
                        .unwrap_or(Value::Object(Map::new()));
                    out.push(serde_json::to_string(&inp).unwrap_or_else(|_| "{}".to_owned()));
                }
            }
            _ => {}
        }
    }
    out
}

fn instruction_category(kind: &str, role: &str) -> Option<Category> {
    if kind == "host_skills.instructions" {
        return Some(Category::Skills);
    }
    if matches!(kind, "agents_md.instructions" | "memories.instructions") {
        return Some(Category::MemoryFiles);
    }
    if kind.ends_with(".instructions")
        || matches!(
            kind,
            "environments.environment_context" | "plugins.recommendations"
        )
        || matches!(role, "developer" | "system")
    {
        return Some(Category::SystemPrompt);
    }
    None
}

pub struct PromptWindow {
    client: Client,
    session_id: String,
    has_parent: bool,
    parts_order: Vec<String>,
    parts: HashMap<String, Part>,
    prefixes_order: Vec<String>,
    prefixes: HashMap<String, Part>,
    seen: HashSet<String>,
    aliases: HashMap<String, HashSet<String>>,
    checkpoint: Option<Checkpoint>,
    revision: u64,
    diagnostic_revision: Option<u64>,
    own_start_ms: Option<i64>,
}

impl PromptWindow {
    pub fn new(info: &SessionInfo) -> Self {
        Self {
            client: info.client,
            session_id: info.id.clone(),
            has_parent: info.parent_id.is_some(),
            parts_order: Vec::new(),
            parts: HashMap::new(),
            prefixes_order: Vec::new(),
            prefixes: HashMap::new(),
            seen: HashSet::new(),
            aliases: HashMap::new(),
            checkpoint: None,
            revision: 0,
            diagnostic_revision: None,
            own_start_ms: None,
        }
    }

    pub fn reset(&mut self, preserved: &[String]) {
        let mut keep = HashSet::new();
        for id in preserved {
            if let Some(keys) = self.aliases.get(id) {
                for k in keys {
                    keep.insert(k.clone());
                }
            }
        }
        self.parts.retain(|k, _| keep.contains(k));
        self.parts_order.retain(|k| self.parts.contains_key(k));
        self.prefixes.clear();
        self.prefixes_order.clear();
        self.checkpoint = None;
        self.diagnostic_revision = None;
        self.revision += 1;
    }

    pub fn diagnostic(&mut self) {
        self.checkpoint = None;
        self.diagnostic_revision = Some(self.revision);
    }

    pub fn invalidate(&mut self) {
        self.checkpoint = None;
        self.diagnostic_revision = None;
    }

    pub fn mark(&mut self, at: &str, exclude_owner: Option<&str>) {
        if let Some(diag) = self.diagnostic_revision
            && self.revision <= diag
        {
            return;
        }
        self.diagnostic_revision = None;
        let mut snapshot_parts = Vec::new();
        for k in &self.prefixes_order {
            if let Some(p) = self.prefixes.get(k)
                && exclude_owner.is_none_or(|ex| p.owner.as_deref() != Some(ex))
            {
                snapshot_parts.push(p.clone());
            }
        }
        for k in &self.parts_order {
            if let Some(p) = self.parts.get(k)
                && exclude_owner.is_none_or(|ex| p.owner.as_deref() != Some(ex))
            {
                snapshot_parts.push(p.clone());
            }
        }
        self.checkpoint = Some(Checkpoint {
            parts: snapshot_parts,
            at: at.to_owned(),
        });
    }

    fn put(&mut self, key: String, part: Part, restore: bool, alias: Option<&str>) {
        if let Some(a) = alias
            && !a.is_empty()
        {
            self.aliases
                .entry(a.to_owned())
                .or_default()
                .insert(key.clone());
        }
        let version = format!("{key}:{}", sha256_hex(part.text.as_bytes()));
        if !restore && self.seen.contains(&version) {
            return;
        }
        self.seen.insert(version);
        if !self.parts.contains_key(&key) {
            self.parts_order.push(key.clone());
        }
        self.parts.insert(key, part);
        self.revision += 1;
    }

    fn prefix(&mut self, key: &str, text: &str, category: Category, at: &str) {
        if self.prefixes.get(key).map(|p| p.text.as_str()) == Some(text) {
            return;
        }
        if !text.is_empty() {
            if !self.prefixes.contains_key(key) {
                self.prefixes_order.push(key.to_owned());
            }
            self.prefixes.insert(
                key.to_owned(),
                Part {
                    text: text.to_owned(),
                    category,
                    at: at.to_owned(),
                    owner: None,
                    kind: None,
                },
            );
        } else {
            self.prefixes.remove(key);
            self.prefixes_order.retain(|k| k != key);
        }
        self.revision += 1;
    }

    fn codex_item(&mut self, payload: &Map<String, Value>, at: &str, restore: bool) {
        let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
        let owner = payload
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                payload
                    .get("call_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(|cid| format!("{ptype}:{cid}"))
            })
            .unwrap_or_else(|| {
                sha256_hex(
                    serde_json::to_string(payload)
                        .unwrap_or_default()
                        .as_bytes(),
                )
            });

        if ptype == "message"
            && let Some(content) = payload.get("content").and_then(Value::as_array)
        {
            let kinds = payload
                .get("internal_chat_message_metadata_passthrough")
                .and_then(Value::as_object)
                .and_then(|m| m.get("content_item_kinds"))
                .and_then(Value::as_array);
            let role = payload.get("role").and_then(Value::as_str).unwrap_or("");

            for (i, block) in content.iter().enumerate() {
                let text = text_blocks(Some(&Value::Array(vec![block.clone()]))).join("\n");
                if text.is_empty() {
                    continue;
                }
                let kind = kinds
                    .and_then(|arr| arr.get(i))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut category = instruction_category(kind, role);
                let mut prefix_key =
                    if matches!(kind, "host_skills.instructions" | "agents_md.instructions") {
                        kind.to_owned()
                    } else {
                        format!("{owner}:{i}")
                    };
                if category.is_none() && text.starts_with("# AGENTS.md instructions for ") {
                    category = Some(Category::MemoryFiles);
                    prefix_key = "agents_md.instructions".to_owned();
                }
                if category.is_none() && text.starts_with("<environment_context>") {
                    category = Some(Category::SystemPrompt);
                    prefix_key = "environments.environment_context".to_owned();
                }
                if let Some(cat) = category {
                    let version = format!("{owner}:{i}:{}", sha256_hex(text.as_bytes()));
                    if !restore && self.seen.contains(&version) {
                        continue;
                    }
                    self.seen.insert(version);
                    self.prefix(&prefix_key, &text, cat, at);
                } else if matches!(role, "user" | "assistant" | "tool") {
                    let msg_kind = match role {
                        "tool" => MessageKind::ToolResult,
                        "assistant" => MessageKind::Assistant,
                        _ => MessageKind::User,
                    };
                    self.put(
                        format!("{owner}:{i}"),
                        Part {
                            text,
                            category: Category::Messages,
                            at: at.to_owned(),
                            owner: Some(owner.clone()),
                            kind: Some(msg_kind),
                        },
                        restore,
                        None,
                    );
                }
            }
            return;
        }

        let text_parts: Vec<String> = match ptype {
            "function_call" | "custom_tool_call" => {
                let mut v = Vec::new();
                if let Some(n) = payload
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    v.push(n.to_owned());
                }
                if let Some(a) = payload
                    .get("arguments")
                    .or_else(|| payload.get("input"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    v.push(a.to_owned());
                }
                v
            }
            "function_call_output" | "custom_tool_call_output" => {
                text_blocks(payload.get("output"))
            }
            "reasoning" => text_blocks(payload.get("summary")),
            _ => Vec::new(),
        };

        if !text_parts.is_empty() {
            let msg_kind = if ptype == "reasoning" {
                MessageKind::Thinking
            } else if ptype.ends_with("_output") {
                MessageKind::ToolResult
            } else {
                MessageKind::ToolCall
            };
            self.put(
                owner.clone(),
                Part {
                    text: text_parts.join("\n"),
                    category: Category::Messages,
                    at: at.to_owned(),
                    owner: Some(owner),
                    kind: Some(msg_kind),
                },
                restore,
                None,
            );
        }
    }

    pub fn codex(&mut self, entry: &Map<String, Value>, at: &str, own_turn: bool) {
        let Some(p) = entry.get("payload").and_then(Value::as_object) else {
            return;
        };
        if let Some(tid) = p.get("thread_id").and_then(Value::as_str)
            && tid != self.session_id
        {
            return;
        }
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "session_meta" {
            if let Some(pid) = p.get("id").and_then(Value::as_str)
                && pid != self.session_id
            {
                return;
            }
            let ts_str = p
                .get("timestamp")
                .or_else(|| entry.get("timestamp"))
                .and_then(Value::as_str);
            self.own_start_ms = ts_str
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp_millis());
            let base_text = p
                .get("base_instructions")
                .and_then(Value::as_object)
                .and_then(|b| b.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("");
            self.prefix(
                "session_meta.base_instructions",
                base_text,
                Category::SystemPrompt,
                at,
            );
            return;
        }
        let at_ms = DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|d| d.timestamp_millis());
        if self.has_parent
            && (!own_turn
                || self
                    .own_start_ms
                    .zip(at_ms)
                    .is_some_and(|(start, cur)| cur < start))
        {
            return;
        }

        if etype == "world_state" {
            let state = p.get("state").and_then(Value::as_object);
            if p.get("full").and_then(Value::as_bool) == Some(true) {
                self.prefix("agents_md.instructions", "", Category::MemoryFiles, at);
                self.prefix("host_skills.instructions", "", Category::Skills, at);
            }
            if let Some(st) = state {
                if let Some(am) = st.get("agents_md") {
                    let txt = am
                        .as_object()
                        .and_then(|o| o.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    self.prefix("agents_md.instructions", txt, Category::MemoryFiles, at);
                }
                if let Some(hs) = st.get("host_skills").and_then(Value::as_object) {
                    let txt =
                        if hs.get("includeInstructions").and_then(Value::as_bool) == Some(false) {
                            ""
                        } else {
                            hs.get("body").and_then(Value::as_str).unwrap_or("")
                        };
                    self.prefix("host_skills.instructions", txt, Category::Skills, at);
                }
            }
        }
        if etype == "response_item" {
            self.codex_item(p, at, false);
        }
        let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "compacted"
            || (etype == "event_msg"
                && matches!(ptype, "context_compacted" | "compaction_completed"))
        {
            self.reset(&[]);
            if let Some(arr) = p.get("replacement_history").and_then(Value::as_array) {
                for item in arr {
                    if let Some(obj) = item.as_object() {
                        self.codex_item(obj, at, true);
                    }
                }
            }
            if let Some(msg) = p.get("message").and_then(Value::as_str)
                && !msg.is_empty()
                && !self.parts.values().any(|part| part.text == msg)
            {
                let key = format!("compaction:{}", sha256_hex(msg.as_bytes()));
                self.put(
                    key,
                    Part {
                        text: msg.to_owned(),
                        category: Category::Messages,
                        at: at.to_owned(),
                        owner: None,
                        kind: Some(MessageKind::Summary),
                    },
                    true,
                    None,
                );
            }
        }
    }

    pub fn claude(&mut self, entry: &Map<String, Value>, at: &str) {
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "attachment" {
            let Some(att) = entry.get("attachment").and_then(Value::as_object) else {
                return;
            };
            let att_type = att.get("type").and_then(Value::as_str).unwrap_or("");
            let text = if att_type == "file" {
                let content = att.get("content").and_then(Value::as_object);
                if content.and_then(|c| c.get("type")).and_then(Value::as_str) == Some("text") {
                    content
                        .and_then(|c| c.get("file"))
                        .and_then(Value::as_object)
                        .and_then(|f| f.get("content"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                } else {
                    ""
                }
            } else if att_type == "plan_file_reference" {
                att.get("planContent").and_then(Value::as_str).unwrap_or("")
            } else {
                ""
            };
            if !text.is_empty() {
                let id = entry
                    .get("uuid")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| sha256_hex(format!("{att_type}:{text}").as_bytes()));
                let kind = if att_type == "file" {
                    MessageKind::File
                } else {
                    MessageKind::Plan
                };
                self.put(
                    format!("claude:attachment:{id}"),
                    Part {
                        text: text.to_owned(),
                        category: Category::Messages,
                        at: at.to_owned(),
                        owner: None,
                        kind: Some(kind),
                    },
                    false,
                    Some(&id),
                );
            }
            return;
        }

        if !matches!(etype, "user" | "assistant") {
            return;
        }
        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        let event_id = entry.get("uuid").and_then(Value::as_str).unwrap_or("");
        let owner = if etype == "assistant" {
            message.get("id").and_then(Value::as_str).unwrap_or("")
        } else {
            event_id
        };
        if etype == "user"
            && let Some(cs) = message.get("content").and_then(Value::as_str)
            && RE_LOCAL_CMD.is_match(cs)
        {
            return;
        }

        let blocks: Vec<Value> = match message.get("content") {
            Some(Value::String(s)) => vec![serde_json::json!({ "type": "text", "text": s })],
            Some(Value::Array(arr)) => arr.clone(),
            _ => return,
        };
        let api_block_idx = entry.get("apiBlockIndex").and_then(Value::as_u64);
        let is_summary = entry.get("isCompactSummary").and_then(Value::as_bool) == Some(true);

        for (i, block) in blocks.iter().enumerate() {
            let text = text_blocks(Some(&Value::Array(vec![block.clone()]))).join("\n");
            if text.is_empty() {
                continue;
            }
            let slot = match api_block_idx {
                Some(base) => (base + i as u64).to_string(),
                None => format!("{i}:{}", sha256_hex(text.as_bytes())),
            };
            let id_base = if !owner.is_empty() {
                owner.to_owned()
            } else if !event_id.is_empty() {
                event_id.to_owned()
            } else {
                sha256_hex(text.as_bytes())
            };
            let key = format!("claude:{id_base}:{slot}");
            let btype = block
                .as_object()
                .and_then(|o| o.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let kind = match btype {
                "tool_use" => MessageKind::ToolCall,
                "tool_result" => MessageKind::ToolResult,
                "thinking" => MessageKind::Thinking,
                _ if is_summary => MessageKind::Summary,
                _ if etype == "assistant" => MessageKind::Assistant,
                _ => MessageKind::User,
            };
            self.put(
                key,
                Part {
                    text,
                    category: Category::Messages,
                    at: at.to_owned(),
                    owner: (etype == "assistant" && !owner.is_empty()).then(|| owner.to_owned()),
                    kind: Some(kind),
                },
                false,
                (!event_id.is_empty()).then_some(event_id),
            );
        }
    }

    pub fn publish(
        &self,
        categories: &mut BTreeMap<Category, Measurement>,
        estimate: EstimateFn<'_>,
    ) -> Vec<MessageSegment> {
        let parts: Vec<Part> = match &self.checkpoint {
            Some(cp) => cp.parts.clone(),
            None => self
                .prefixes_order
                .iter()
                .filter_map(|k| self.prefixes.get(k).cloned())
                .collect(),
        };
        let client_label = if self.client == Client::Codex {
            "Codex"
        } else {
            "Claude"
        };
        let mut sums: BTreeMap<Category, Measurement> = BTreeMap::new();
        let mut messages: BTreeMap<MessageKind, MessageSegment> = BTreeMap::new();

        for part in parts {
            let source = format!(
                "{client_label} current prompt window.{} (observed text)",
                part.category.id()
            );
            let at = self
                .checkpoint
                .as_ref()
                .map(|c| c.at.as_str())
                .unwrap_or(&part.at);
            let Some(val) = estimate(&part.text, &source, at) else {
                continue;
            };
            let add_tok = val.tokens.unwrap_or(0);
            sums.entry(part.category)
                .and_modify(|prev| {
                    prev.tokens = Some(prev.tokens.unwrap_or(0).saturating_add(add_tok));
                    prev.source = val.source.clone();
                    prev.at = val.at.clone();
                })
                .or_insert_with(|| val.clone());

            if part.category == Category::Messages {
                let kind = part.kind.unwrap_or(MessageKind::Other);
                messages
                    .entry(kind)
                    .and_modify(|old| {
                        old.tokens = Some(old.tokens.unwrap_or(0).saturating_add(add_tok));
                    })
                    .or_insert_with(|| MessageSegment {
                        id: kind,
                        tokens: Some(add_tok),
                        source: val.source.clone(),
                        accuracy: val.accuracy,
                        at: val.at.clone(),
                    });
            }
        }

        for (cat, val) in sums {
            categories.insert(cat, val);
        }
        messages
            .into_values()
            .filter(|seg| seg.tokens.unwrap_or(0) > 0)
            .collect()
    }
}
