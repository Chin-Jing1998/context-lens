use crate::paths::{create_dir_private, set_file_mode_0600, sha256_hex};
use chrono::DateTime;
use lens_hud_core::parsers::sanitize_transcript_model;
use lens_hud_core::{
    AgentEntry, AgentStatus, HudTodoStatus, OpenTask, OpenTaskKind, SessionTokenUsage, TodoItem,
    ToolEntry, ToolStatus, TranscriptData,
};
use lens_types::{display_label, sanitize_display_text, truncate_string};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const TOOLS_KEPT: usize = 20;
const AGENTS_KEPT: usize = 10;
const OPEN_TASKS_TRACKED: usize = 256;
const PENDING_STOPS_TRACKED: usize = 64;
const TOOLS_TRACKED: usize = 256;
const NAME_MAX_LEN: usize = 64;
const ADVISOR_MODEL_MAX_LEN: usize = 64;
const MESSAGE_ID_MAX_LEN: usize = 128;
const MESSAGE_IDS_MAX: usize = 4096;
const MCP_ERRORS_MAX: usize = 64;
const CURSORS_KEPT: usize = 32;
const CHUNK_BYTES: usize = 1 << 20;
const CHECKPOINT_BYTES: u64 = 32 << 20;

static RE_MCP_TOOL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^mcp__(.+?)__(.+)$").unwrap_or_else(|_| unreachable!()));
static RE_EFFORT_CMD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^<local-command-stdout>Set effort level to (\w+)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_TASK_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<task-id>([^<]+)</task-id>").unwrap_or_else(|_| unreachable!()));
static RE_TOOL_USE_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<tool-use-id>([^<]+)</tool-use-id>").unwrap_or_else(|_| unreachable!())
});
static RE_AGENT_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w-]{1,64}$").unwrap_or_else(|_| unreachable!()));
static RE_WHITESPACE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));

/// Small insertion-ordered map matching JavaScript `Map` semantics for bounded HUD collections.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrderedMap<V> {
    entries: Vec<(String, V)>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<V> OrderedMap<V> {
    fn get(&self, key: &str) -> Option<&V> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.entries
            .iter_mut()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    fn contains_key(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| k == key)
    }

    fn insert(&mut self, key: String, value: V) {
        if let Some((_, existing)) = self.entries.iter_mut().find(|(k, _)| k == &key) {
            *existing = value;
        } else {
            self.entries.push((key, value));
        }
    }

    fn remove(&mut self, key: &str) -> Option<V> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        Some(self.entries.remove(pos).1)
    }

    fn cap(&mut self, max: usize) -> bool {
        if self.entries.len() > max {
            let drop = self.entries.len() - max;
            self.entries.drain(0..drop);
            true
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OrderedSet {
    items: Vec<String>,
}

impl OrderedSet {
    fn insert(&mut self, item: String) {
        if !self.items.contains(&item) {
            self.items.push(item);
        }
    }

    fn remove(&mut self, item: &str) {
        self.items.retain(|x| x != item);
    }

    fn cap(&mut self, max: usize) {
        if self.items.len() > max {
            let drop = self.items.len() - max;
            self.items.drain(0..drop);
        }
    }
}

fn nonneg_u64(val: Option<&Value>) -> u64 {
    match val.and_then(Value::as_f64) {
        Some(n) if n.is_finite() && n > 0.0 => n.trunc() as u64,
        _ => 0,
    }
}

fn add_usage(total: &mut SessionTokenUsage, usage: &SessionTokenUsage) {
    total.input_tokens = total.input_tokens.saturating_add(usage.input_tokens);
    total.output_tokens = total.output_tokens.saturating_add(usage.output_tokens);
    total.cache_creation_tokens = total
        .cache_creation_tokens
        .saturating_add(usage.cache_creation_tokens);
    total.cache_read_tokens = total
        .cache_read_tokens
        .saturating_add(usage.cache_read_tokens);
}

fn max_usage(a: &SessionTokenUsage, b: &SessionTokenUsage) -> SessionTokenUsage {
    SessionTokenUsage {
        input_tokens: a.input_tokens.max(b.input_tokens),
        output_tokens: a.output_tokens.max(b.output_tokens),
        cache_creation_tokens: a.cache_creation_tokens.max(b.cache_creation_tokens),
        cache_read_tokens: a.cache_read_tokens.max(b.cache_read_tokens),
    }
}

fn label_name(val: Option<&Value>) -> Option<String> {
    let s = display_label(val.and_then(Value::as_str), NAME_MAX_LEN, "…");
    (!s.is_empty()).then_some(s)
}

fn mcp_server(tool_name: &str) -> Option<String> {
    let cap = RE_MCP_TOOL.captures(tool_name)?.get(1)?.as_str();
    let s = display_label(Some(cap), NAME_MAX_LEN, "…");
    (!s.is_empty()).then_some(s)
}

fn clean_text(val: Option<&Value>) -> Option<String> {
    let raw = val.and_then(Value::as_str)?;
    let s = sanitize_display_text(raw);
    (!s.is_empty()).then_some(s)
}

fn tool_target(tool_name: &str, input: Option<&Map<String, Value>>) -> Option<String> {
    let input = input?;
    match tool_name {
        "Read" | "Write" | "Edit" => {
            clean_text(input.get("file_path").or_else(|| input.get("path")))
        }
        "Glob" | "Grep" => clean_text(input.get("pattern")),
        "Skill" => label_name(input.get("skill")),
        "Bash" => {
            let cmd_raw = clean_text(input.get("command"))?;
            let command = RE_WHITESPACE.replace_all(&cmd_raw, " ").trim().to_owned();
            if command.is_empty() {
                return None;
            }
            let utf16_len: usize = command.chars().map(char::len_utf16).sum();
            if utf16_len > 30 {
                let prefix = truncate_string(&command, 30, "");
                Some(format!("{}...", prefix.trim_end()))
            } else {
                Some(command)
            }
        }
        _ => None,
    }
}

fn task_status(val: Option<&Value>) -> Option<HudTodoStatus> {
    match val.and_then(Value::as_str)? {
        "pending" | "not_started" => Some(HudTodoStatus::Pending),
        "in_progress" | "running" => Some(HudTodoStatus::InProgress),
        "completed" | "complete" | "done" => Some(HudTodoStatus::Completed),
        _ => None,
    }
}

fn to_todo(val: &Value) -> Option<TodoItem> {
    let obj = val.as_object()?;
    let content = clean_text(obj.get("content"))?;
    let status = task_status(obj.get("status"))?;
    Some(TodoItem { content, status })
}

fn parse_timestamp_ms(val: Option<&Value>) -> Option<i64> {
    let s = val.and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn is_prompt(entry: &Map<String, Value>) -> bool {
    if entry.get("type").and_then(Value::as_str) != Some("user") {
        return false;
    }
    if entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
        || entry.get("isMeta").and_then(Value::as_bool) == Some(true)
        || entry.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        || entry
            .get("origin")
            .and_then(Value::as_object)
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            == Some("task-notification")
    {
        return false;
    }
    match entry
        .get("message")
        .and_then(Value::as_object)
        .and_then(|m| m.get("content"))
    {
        Some(Value::String(_)) => true,
        Some(Value::Array(blocks)) => !blocks.iter().any(|b| {
            b.as_object()
                .and_then(|o| o.get("type"))
                .and_then(Value::as_str)
                == Some("tool_result")
        }),
        _ => false,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrackedOpenTask {
    kind: OpenTaskKind,
    start_time_ms: i64,
    background: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ParserState {
    tools: OrderedMap<ToolEntry>,
    agents: OrderedMap<AgentEntry>,
    skills: OrderedSet,
    mcp_servers: OrderedSet,
    mcp_errors: OrderedSet,
    todos: Vec<TodoItem>,
    task_index: HashMap<String, isize>,
    next_task_id: usize,
    agent_completions: HashMap<String, i64>,
    agent_id_to_tool_use_id: HashMap<String, String>,
    #[serde(default)]
    open_tasks: OrderedMap<TrackedOpenTask>,
    #[serde(default)]
    open_task_ids: HashMap<String, String>,
    #[serde(default)]
    pending_stops: OrderedMap<String>,
    usage_order: VecDeque<String>,
    usage_by_id: HashMap<String, SessionTokenUsage>,
    settled: SessionTokenUsage,
    last_idless_usage: Option<String>,
    #[serde(default)]
    turn_ids: HashSet<String>,
    #[serde(default)]
    turn_settled: SessionTokenUsage,
    #[serde(default)]
    turn_pending: bool,
    data: TranscriptData,
}

impl ParserState {
    fn new() -> Self {
        Self {
            next_task_id: 1,
            ..Self::default()
        }
    }

    fn feed_line(&mut self, raw: &str, fallback_now_ms: i64) {
        let trimmed = raw.trim();
        let entry: Option<Map<String, Value>> = if trimmed.is_empty() {
            None
        } else {
            serde_json::from_str::<Value>(trimmed)
                .ok()
                .and_then(|v| v.as_object().cloned())
        };
        let Some(entry) = entry else {
            self.last_idless_usage = None;
            return;
        };

        let at = parse_timestamp_ms(entry.get("timestamp"));
        if let Some(ts) = at
            && self.data.session_start_ms.is_none()
        {
            self.data.session_start_ms = Some(ts);
        }

        let entry_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if entry_type == "assistant" {
            self.handle_assistant(&entry, at);
        } else {
            self.last_idless_usage = None;
        }
        if is_prompt(&entry) {
            self.turn_pending = true;
        }

        if entry_type == "user"
            && let Some(content_str) = entry
                .get("message")
                .and_then(Value::as_object)
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
            && let Some(caps) = RE_EFFORT_CMD.captures(content_str)
            && let Some(level) = caps.get(1)
        {
            self.data.ultracode_active = Some(level.as_str().eq_ignore_ascii_case("ultracode"));
        }

        if entry_type == "attachment"
            && let Some(att_type) = entry
                .get("attachment")
                .and_then(Value::as_object)
                .and_then(|a| a.get("type"))
                .and_then(Value::as_str)
        {
            if att_type == "ultra_effort_enter" {
                self.data.ultracode_active = Some(true);
            } else if att_type == "ultra_effort_exit" {
                self.data.ultracode_active = Some(false);
            }
        }

        if entry_type == "system"
            && entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
            && at.is_some()
        {
            self.data.compaction_count = self.data.compaction_count.saturating_add(1);
            let post = entry
                .get("compactMetadata")
                .and_then(Value::as_object)
                .and_then(|m| m.get("postTokens"))
                .and_then(Value::as_f64);
            self.data.context_tokens = match post {
                Some(n) if n.is_finite() && n >= 0.0 => Some(n.trunc() as u64),
                _ => None,
            };
        }

        let notice = if entry_type == "queue-operation"
            && entry.get("operation").and_then(Value::as_str) == Some("enqueue")
        {
            entry.get("content").and_then(Value::as_str)
        } else if entry_type == "attachment"
            && entry
                .get("attachment")
                .and_then(Value::as_object)
                .and_then(|a| a.get("type"))
                .and_then(Value::as_str)
                == Some("queued_command")
        {
            entry
                .get("attachment")
                .and_then(Value::as_object)
                .and_then(|a| a.get("prompt"))
                .and_then(Value::as_str)
        } else if entry_type == "user"
            && entry
                .get("origin")
                .and_then(Value::as_object)
                .and_then(|o| o.get("kind"))
                .and_then(Value::as_str)
                == Some("task-notification")
        {
            entry
                .get("message")
                .and_then(Value::as_object)
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
        } else {
            None
        };

        if let (Some(notice_str), Some(ts)) = (notice, at) {
            let task_id = RE_TASK_ID
                .captures(notice_str)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str());
            let tool_use_id = RE_TOOL_USE_ID
                .captures(notice_str)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_owned())
                .or_else(|| task_id.and_then(|tid| self.agent_id_to_tool_use_id.get(tid).cloned()));
            if let (Some(tuid), Some(_)) = (tool_use_id.as_deref(), task_id)
                && self.agents.contains_key(tuid)
            {
                let prev = self.agent_completions.get(tuid).copied();
                if !prev.is_some_and(|p| p <= ts) {
                    self.agent_completions.insert(tuid.to_owned(), ts);
                }
            }
            let open_id = tool_use_id
                .as_deref()
                .filter(|id| self.open_tasks.contains_key(id))
                .map(ToOwned::to_owned)
                .or_else(|| task_id.and_then(|tid| self.open_task_ids.get(tid).cloned()));
            if task_id.is_some()
                && let Some(oid) = open_id
                && self.open_tasks.get(&oid).is_some_and(|t| t.background)
            {
                self.close_task(&oid);
            }
        }

        if (entry_type == "assistant" || entry_type == "user")
            && let Some(blocks) = entry
                .get("message")
                .and_then(Value::as_object)
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
        {
            let block_ts = at.unwrap_or(fallback_now_ms);
            for block_val in blocks {
                let Some(block) = block_val.as_object() else {
                    continue;
                };
                match block.get("type").and_then(Value::as_str) {
                    Some("tool_use") => {
                        if let (Some(id), Some(name)) = (
                            block
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty()),
                            block
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty()),
                        ) {
                            self.handle_tool_use(
                                id,
                                name,
                                block.get("input").and_then(Value::as_object),
                                block_ts,
                            );
                        }
                    }
                    Some("tool_result") => {
                        if let Some(tuid) = block
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            let is_error = block
                                .get("is_error")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            self.handle_tool_result(tuid, is_error, &entry, block_ts);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn handle_assistant(&mut self, entry: &Map<String, Value>, at: Option<i64>) {
        if let Some(ts) = at {
            self.data.last_assistant_response_at_ms = Some(ts);
        }
        if let Some(adv) = entry.get("advisorModel").and_then(Value::as_str)
            && !adv.is_empty()
        {
            self.data.advisor_model = Some(truncate_string(adv, ADVISOR_MODEL_MAX_LEN, ""));
        }
        let msg = entry.get("message").and_then(Value::as_object);
        if let Some(model) =
            sanitize_transcript_model(msg.and_then(|m| m.get("model")).and_then(Value::as_str))
        {
            self.data.last_assistant_model = Some(model);
        }
        let Some(raw) = msg.and_then(|m| m.get("usage")).and_then(Value::as_object) else {
            self.last_idless_usage = None;
            return;
        };
        let usage = SessionTokenUsage {
            input_tokens: nonneg_u64(raw.get("input_tokens")),
            output_tokens: nonneg_u64(raw.get("output_tokens")),
            cache_creation_tokens: nonneg_u64(raw.get("cache_creation_input_tokens")),
            cache_read_tokens: nonneg_u64(raw.get("cache_read_input_tokens")),
        };
        if self.turn_pending {
            self.turn_pending = false;
            self.turn_ids.clear();
            self.turn_settled = SessionTokenUsage::default();
        }
        let context_tokens = usage
            .input_tokens
            .saturating_add(usage.cache_creation_tokens)
            .saturating_add(usage.cache_read_tokens);
        let is_sidechain = entry
            .get("isSidechain")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_sidechain && context_tokens > 0 {
            self.data.context_tokens = Some(context_tokens);
        }

        if let Some(id) = msg.and_then(|m| m.get("id")).and_then(Value::as_str)
            && !id.is_empty()
            && id.len() <= MESSAGE_ID_MAX_LEN
        {
            self.last_idless_usage = None;
            if let Some(prev) = self.usage_by_id.get_mut(id) {
                *prev = max_usage(prev, &usage);
                self.turn_ids.insert(id.to_owned());
            } else {
                self.usage_order.push_back(id.to_owned());
                self.usage_by_id.insert(id.to_owned(), usage);
                self.turn_ids.insert(id.to_owned());
                if self.usage_by_id.len() > MESSAGE_IDS_MAX
                    && let Some(oldest_id) = self.usage_order.pop_front()
                    && let Some(oldest) = self.usage_by_id.remove(&oldest_id)
                {
                    add_usage(&mut self.settled, &oldest);
                    if self.turn_ids.remove(&oldest_id) {
                        add_usage(&mut self.turn_settled, &oldest);
                    }
                }
            }
            return;
        }

        let fingerprint = format!(
            "{}:{}:{}:{}",
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_creation_tokens,
            usage.cache_read_tokens
        );
        if self.last_idless_usage.as_deref() != Some(fingerprint.as_str()) {
            add_usage(&mut self.settled, &usage);
            add_usage(&mut self.turn_settled, &usage);
        }
        self.last_idless_usage = Some(fingerprint);
    }

    fn handle_tool_use(
        &mut self,
        id: &str,
        tool_name: &str,
        input: Option<&Map<String, Value>>,
        at: i64,
    ) {
        if tool_name == "Skill"
            && let Some(skill) = label_name(input.and_then(|m| m.get("skill")))
        {
            self.skills.insert(skill);
        }
        if let Some(server) = mcp_server(tool_name) {
            self.mcp_servers.insert(server);
        }
        self.track_open_task(id, tool_name, input, at);

        if tool_name == "Task" || tool_name == "Agent" {
            let kind = input
                .and_then(|m| m.get("subagent_type"))
                .and_then(Value::as_str)
                .unwrap_or("agent")
                .to_owned();
            let model = sanitize_transcript_model(
                input.and_then(|m| m.get("model")).and_then(Value::as_str),
            );
            let description = input
                .and_then(|m| m.get("description"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let background = input
                .and_then(|m| m.get("run_in_background"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            self.agents.insert(
                id.to_owned(),
                AgentEntry {
                    id: id.to_owned(),
                    kind,
                    model,
                    description,
                    status: AgentStatus::Running,
                    start_time_ms: at,
                    end_time_ms: None,
                    background,
                    agent_id: None,
                    effort: None,
                },
            );
            if self.agents.cap(AGENTS_KEPT) {
                let live: HashSet<&str> = self
                    .agents
                    .entries
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .collect();
                self.agent_completions
                    .retain(|k, _| live.contains(k.as_str()));
                self.agent_id_to_tool_use_id
                    .retain(|_, v| live.contains(v.as_str()));
            }
        } else if tool_name == "TodoWrite" {
            if let Some(arr) = input.and_then(|m| m.get("todos")).and_then(Value::as_array) {
                let next: Vec<TodoItem> = arr.iter().filter_map(to_todo).collect();
                self.replace_todos(next);
            }
        } else if tool_name == "TaskCreate" {
            let content = clean_text(input.and_then(|m| m.get("subject")))
                .or_else(|| clean_text(input.and_then(|m| m.get("description"))))
                .unwrap_or_else(|| "Untitled task".to_owned());
            let status =
                task_status(input.and_then(|m| m.get("status"))).unwrap_or(HudTodoStatus::Pending);
            self.todos.push(TodoItem { content, status });
            let numbered = self.next_task_id.to_string();
            self.next_task_id += 1;
            let explicit = input.and_then(|m| m.get("taskId")).and_then(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            });
            let idx = (self.todos.len() - 1) as isize;
            if let Some(exp) = explicit {
                if !exp.is_empty() {
                    self.task_index.insert(exp, idx);
                }
            } else {
                self.task_index.insert(numbered, idx);
                self.task_index.insert(id.to_owned(), idx);
            }
        } else if tool_name == "TaskUpdate" {
            let Some(index) = self.find_task(input.and_then(|m| m.get("taskId"))) else {
                return;
            };
            if input.and_then(|m| m.get("status")).and_then(Value::as_str) == Some("deleted") {
                self.todos.remove(index);
                let idx_i = index as isize;
                for mapped in self.task_index.values_mut() {
                    if *mapped == idx_i {
                        *mapped = -1;
                    } else if *mapped > idx_i {
                        *mapped -= 1;
                    }
                }
                return;
            }
            if let Some(todo) = self.todos.get_mut(index) {
                if let Some(status) = task_status(input.and_then(|m| m.get("status"))) {
                    todo.status = status;
                }
                if let Some(content) = clean_text(input.and_then(|m| m.get("subject")))
                    .or_else(|| clean_text(input.and_then(|m| m.get("description"))))
                {
                    todo.content = content;
                }
            }
        } else {
            self.tools.insert(
                id.to_owned(),
                ToolEntry {
                    id: id.to_owned(),
                    name: tool_name.to_owned(),
                    target: tool_target(tool_name, input),
                    status: ToolStatus::Running,
                    start_time_ms: at,
                    end_time_ms: None,
                },
            );
            self.tools.cap(TOOLS_TRACKED);
        }
    }

    fn track_open_task(
        &mut self,
        id: &str,
        tool_name: &str,
        input: Option<&Map<String, Value>>,
        at: i64,
    ) {
        let kind = match tool_name {
            "Workflow" => Some(OpenTaskKind::Workflow),
            "Task" | "Agent" => Some(OpenTaskKind::Agent),
            _ => None,
        };
        if let Some(kind) = kind {
            let background = input
                .and_then(|m| m.get("run_in_background"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            self.open_tasks.insert(
                id.to_owned(),
                TrackedOpenTask {
                    kind,
                    start_time_ms: at,
                    background,
                },
            );
            if self.open_tasks.cap(OPEN_TASKS_TRACKED) {
                let live: HashSet<&str> = self
                    .open_tasks
                    .entries
                    .iter()
                    .map(|(k, _)| k.as_str())
                    .collect();
                self.open_task_ids.retain(|_, v| live.contains(v.as_str()));
            }
        } else if tool_name == "TaskStop"
            && let Some(target) = input
                .and_then(|m| m.get("task_id").or_else(|| m.get("shell_id")))
                .and_then(Value::as_str)
            && self.open_task_ids.contains_key(target)
        {
            self.pending_stops.insert(id.to_owned(), target.to_owned());
            self.pending_stops.cap(PENDING_STOPS_TRACKED);
        }
    }

    fn open_task_result(&mut self, id: &str, is_error: bool, entry: &Map<String, Value>) {
        if let Some(open) = self.open_tasks.get_mut(id) {
            let result = entry.get("toolUseResult").and_then(Value::as_object);
            for key in ["agentId", "taskId"] {
                if let Some(task_id) = result
                    .and_then(|r| r.get(key))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.open_task_ids.insert(task_id.to_owned(), id.to_owned());
                }
            }
            if result
                .and_then(|r| r.get("isAsync"))
                .and_then(Value::as_bool)
                == Some(true)
                || result.and_then(|r| r.get("status")).and_then(Value::as_str)
                    == Some("async_launched")
            {
                open.background = true;
            }
            let should_close = !open.background || is_error;
            if should_close {
                self.close_task(id);
            }
        }
        if let Some(stopped) = self.pending_stops.remove(id)
            && !is_error
            && let Some(target) = self.open_task_ids.get(&stopped).cloned()
        {
            self.close_task(&target);
        }
    }

    fn close_task(&mut self, tool_use_id: &str) {
        self.open_tasks.remove(tool_use_id);
        self.open_task_ids.retain(|_, v| v != tool_use_id);
    }

    fn handle_tool_result(
        &mut self,
        id: &str,
        is_error: bool,
        entry: &Map<String, Value>,
        at: i64,
    ) {
        self.open_task_result(id, is_error, entry);
        if let Some(tool) = self.tools.get_mut(id) {
            tool.status = if is_error {
                ToolStatus::Error
            } else {
                ToolStatus::Completed
            };
            tool.end_time_ms = Some(at);
            if let Some(server) = mcp_server(&tool.name) {
                let rejected = entry.get("toolUseResult").and_then(Value::as_str)
                    == Some("User rejected tool use");
                if is_error && !rejected {
                    self.mcp_errors.insert(server);
                    self.mcp_errors.cap(MCP_ERRORS_MAX);
                } else if !is_error {
                    self.mcp_errors.remove(&server);
                }
            }
        }

        if let Some(agent) = self.agents.get_mut(id) {
            let result = entry.get("toolUseResult").and_then(Value::as_object);
            if let Some(agent_id) = result
                .and_then(|r| r.get("agentId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                self.agent_id_to_tool_use_id
                    .insert(agent_id.to_owned(), id.to_owned());
                agent.agent_id = Some(agent_id.to_owned());
            }
            if let Some(resolved) = sanitize_transcript_model(
                result
                    .and_then(|r| r.get("resolvedModel"))
                    .and_then(Value::as_str),
            ) {
                agent.model = Some(resolved);
            }
            let is_async = result
                .and_then(|r| r.get("isAsync"))
                .and_then(Value::as_bool)
                == Some(true)
                || result.and_then(|r| r.get("status")).and_then(Value::as_str)
                    == Some("async_launched");
            if is_async {
                agent.background = true;
            }
            if !agent.background {
                agent.end_time_ms = Some(at);
            }
        }
    }

    fn replace_todos(&mut self, next: Vec<TodoItem>) {
        let mut old_by_content: HashMap<String, VecDeque<isize>> = HashMap::new();
        for (idx, todo) in self.todos.iter().enumerate() {
            old_by_content
                .entry(todo.content.clone())
                .or_default()
                .push_back(idx as isize);
        }
        let mut moved: HashMap<isize, isize> = HashMap::new();
        for (idx, todo) in next.iter().enumerate() {
            if let Some(old) = old_by_content
                .get_mut(&todo.content)
                .and_then(VecDeque::pop_front)
            {
                moved.insert(old, idx as isize);
            }
        }
        self.todos = next;
        for mapped in self.task_index.values_mut() {
            if *mapped >= 0 {
                *mapped = moved.get(mapped).copied().unwrap_or(-1);
            }
        }
    }

    fn find_task(&self, task_id: Option<&Value>) -> Option<usize> {
        let key = match task_id? {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => return None,
        };
        if let Some(&mapped) = self.task_index.get(&key) {
            return (mapped >= 0).then_some(mapped as usize);
        }
        if key.bytes().all(|b| b.is_ascii_digit())
            && let Ok(pos1) = key.parse::<usize>()
            && pos1 >= 1
            && pos1 <= self.todos.len()
        {
            return Some(pos1 - 1);
        }
        None
    }

    fn finish(mut self) -> TranscriptData {
        for (id, end_time) in &self.agent_completions {
            if let Some(agent) = self.agents.get_mut(id)
                && agent.background
            {
                agent.end_time_ms = Some(*end_time);
            }
        }
        for (_, agent) in &mut self.agents.entries {
            if agent.end_time_ms.is_some() {
                agent.status = AgentStatus::Completed;
            }
        }
        let mut session_tokens = self.settled.clone();
        for usage in self.usage_by_id.values() {
            add_usage(&mut session_tokens, usage);
        }
        let mut last_turn_tokens = self.turn_settled.clone();
        for id in &self.turn_ids {
            if let Some(usage) = self.usage_by_id.get(id) {
                add_usage(&mut last_turn_tokens, usage);
            }
        }
        let all_tools: Vec<ToolEntry> = self.tools.entries.into_iter().map(|(_, v)| v).collect();
        let start = all_tools.len().saturating_sub(TOOLS_KEPT);
        let tools = all_tools[start..].to_vec();
        let agents: Vec<AgentEntry> = self.agents.entries.into_iter().map(|(_, v)| v).collect();
        let open_tasks: Vec<OpenTask> = self
            .open_tasks
            .entries
            .into_iter()
            .map(|(_, t)| OpenTask {
                kind: t.kind,
                start_time_ms: t.start_time_ms,
            })
            .collect();

        TranscriptData {
            tools,
            skills: self.skills.items,
            mcp_servers: self.mcp_servers.items,
            mcp_errors: self.mcp_errors.items,
            agents,
            open_tasks,
            todos: self.todos,
            session_start_ms: self.data.session_start_ms,
            last_assistant_response_at_ms: self.data.last_assistant_response_at_ms,
            session_tokens: Some(session_tokens),
            last_turn_tokens: Some(last_turn_tokens),
            compaction_count: self.data.compaction_count,
            context_tokens: self.data.context_tokens,
            advisor_model: self.data.advisor_model,
            ultracode_active: self.data.ultracode_active,
            last_assistant_model: self.data.last_assistant_model,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Cursor {
    version: String,
    ino: u64,
    offset: u64,
    state: ParserState,
}

fn hud_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn cursor_path(data_dir: &Path, transcript_path: &Path) -> PathBuf {
    let resolved =
        fs::canonicalize(transcript_path).unwrap_or_else(|_| transcript_path.to_path_buf());
    let key = sha256_hex(resolved.to_string_lossy().as_bytes());
    data_dir
        .join("transcript-cursors")
        .join(format!("{key}.json"))
}

fn file_inode(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.ino()
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0
    }
}

fn read_cursor(file: &Path) -> Option<Cursor> {
    let raw = fs::read_to_string(file).ok()?;
    let cursor: Cursor = serde_json::from_str(&raw).ok()?;
    if cursor.version != hud_version() {
        return None;
    }
    Some(cursor)
}

fn write_cursor(file: &Path, cursor: &Cursor) {
    let Some(dir) = file.parent() else {
        return;
    };
    let is_new = !file.exists();
    if create_dir_private(dir).is_err() {
        return;
    }
    let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
    let Ok(serialized) = serde_json::to_string(cursor) else {
        return;
    };
    if fs::write(&tmp, serialized).is_ok() {
        set_file_mode_0600(&tmp);
        if fs::rename(&tmp, file).is_ok() && is_new {
            prune_cursors(dir);
        }
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

fn prune_cursors(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u128)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let mtime = e
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos();
            Some((path, mtime))
        })
        .collect();
    if files.len() <= CURSORS_KEPT {
        return;
    }
    files.sort_by_key(|(_, m)| *m);
    let to_drop = files.len() - CURSORS_KEPT;
    for (path, _) in files.into_iter().take(to_drop) {
        let _ = fs::remove_file(path);
    }
}

fn can_resume(file: &mut File, meta: &fs::Metadata, cursor: &Cursor) -> bool {
    if cursor.ino != file_inode(meta) || cursor.offset > meta.len() {
        return false;
    }
    if cursor.offset == 0 {
        return true;
    }
    if file.seek(SeekFrom::Start(cursor.offset - 1)).is_err() {
        return false;
    }
    let mut b = [0u8; 1];
    file.read_exact(&mut b).is_ok() && b[0] == b'\n'
}

pub fn parse_transcript(
    transcript_path: Option<&Path>,
    data_dir: &Path,
    now_ms: i64,
) -> TranscriptData {
    let Some(path) = transcript_path else {
        return TranscriptData::default();
    };
    let Ok(meta) = fs::metadata(path) else {
        return TranscriptData::default();
    };
    if !meta.is_file() {
        return TranscriptData::default();
    }
    let Ok(mut file) = File::open(path) else {
        return TranscriptData::default();
    };
    let Ok(fmeta) = file.metadata() else {
        return TranscriptData::default();
    };
    let ino = file_inode(&fmeta);
    let cursor_file = cursor_path(data_dir, path);

    let (mut state, start_offset) = match read_cursor(&cursor_file) {
        Some(cursor) if can_resume(&mut file, &fmeta, &cursor) => (cursor.state, cursor.offset),
        _ => (ParserState::new(), 0),
    };

    if file.seek(SeekFrom::Start(start_offset)).is_err() {
        return TranscriptData::default();
    }

    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut pending: Vec<u8> = Vec::new();
    let mut position = start_offset;
    let mut last_complete_end = start_offset;
    let mut last_saved = start_offset;

    loop {
        let n = match file.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let chunk = &buf[..n];
        let mut from = 0;
        while let Some(rel_nl) = chunk[from..].iter().position(|&b| b == b'\n') {
            let nl = from + rel_nl;
            let piece = &chunk[from..nl];
            let line_end = position + (nl as u64) + 1;
            last_complete_end = line_end;
            let line_str = if pending.is_empty() {
                String::from_utf8_lossy(piece).into_owned()
            } else {
                pending.extend_from_slice(piece);
                let s = String::from_utf8_lossy(&pending).into_owned();
                pending.clear();
                s
            };
            state.feed_line(&line_str, now_ms);
            if line_end.saturating_sub(last_saved) >= CHECKPOINT_BYTES {
                write_cursor(
                    &cursor_file,
                    &Cursor {
                        version: hud_version().to_owned(),
                        ino,
                        offset: line_end,
                        state: state.clone(),
                    },
                );
                last_saved = line_end;
            }
            from = nl + 1;
        }
        if from < n {
            pending.extend_from_slice(&chunk[from..]);
        }
        position += n as u64;
    }

    if last_complete_end > last_saved {
        write_cursor(
            &cursor_file,
            &Cursor {
                version: hud_version().to_owned(),
                ino,
                offset: last_complete_end,
                state: state.clone(),
            },
        );
    }

    if !pending.is_empty() {
        let rest = String::from_utf8_lossy(&pending);
        state.feed_line(&rest, now_ms);
    }

    state.finish()
}

fn read_subagent_effort(subagents_dir: &Path, agent_id: &str) -> Option<String> {
    if !RE_AGENT_ID.is_match(agent_id) {
        return None;
    }
    let file = subagents_dir.join(format!("agent-{agent_id}.jsonl"));
    let meta = fs::metadata(&file).ok()?;
    if !meta.is_file() {
        return None;
    }
    let f = File::open(&file).ok()?;
    let reader = BufReader::new(f);
    for line in reader.lines().map_while(Result::ok) {
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("assistant") {
            return obj
                .get("effort")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }
    }
    None
}

pub fn add_subagent_efforts(subagents_dir: &Path, agents: &mut [AgentEntry]) {
    for agent in agents {
        if let Some(aid) = agent.agent_id.as_deref() {
            agent.effort = read_subagent_effort(subagents_dir, aid);
        }
    }
}
