use chrono::{DateTime, Utc};
use lens_hud_runtime::paths::sha256_hex;
use lens_types::{
    ActivityStatus, AgentRun, AgentsSummary, ClaudeDetails, ClaudeMetadata, CompactionEvent,
    CompactionSummary, FileAction, FileOperation, FilesSummary, HookEvent, HookStatus, HookStop,
    HooksSummary, MetadataEntry, SessionInsights, SessionTask, TaskStatus, TasksSummary,
    sanitize_display_text,
};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static RE_TOOL_USE_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<tool-use-id>([^<]+)</tool-use-id>").unwrap_or_else(|_| unreachable!())
});
static RE_STATUS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<status>(completed|failed)</status>").unwrap_or_else(|_| unreachable!())
});

fn clean(val: Option<&Value>, max: usize) -> String {
    let Some(s) = val.and_then(Value::as_str) else {
        return String::new();
    };
    sanitize_display_text(s).trim().chars().take(max).collect()
}

fn clean_opt(val: Option<&Value>, max: usize) -> Option<String> {
    let s = clean(val, max);
    (!s.is_empty()).then_some(s)
}

fn nonneg_f64_u64(val: Option<&Value>) -> Option<u64> {
    let f = val?.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f.round() as u64)
}

fn count_u64(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    if let Some(u) = v.as_u64() {
        return Some(u);
    }
    let f = v.as_f64()?;
    (f.is_finite() && f >= 0.0 && f.fract() == 0.0).then_some(f as u64)
}

fn instant(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?;
    DateTime::parse_from_rfc3339(s).ok().map(|d| {
        d.with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    })
}

fn task_state(val: Option<&Value>) -> TaskStatus {
    match val.and_then(Value::as_str) {
        Some("running" | "in_progress") => TaskStatus::InProgress,
        Some("pending") => TaskStatus::Pending,
        Some("completed") => TaskStatus::Completed,
        Some("failed") => TaskStatus::Failed,
        _ => TaskStatus::Unknown,
    }
}

fn patch_counts(val: Option<&Value>) -> (Option<u64>, Option<u64>) {
    let Some(arr) = val.and_then(Value::as_array) else {
        return (None, None);
    };
    if arr.is_empty() {
        return (None, None);
    }
    let mut added = 0u64;
    let mut removed = 0u64;
    for raw in arr {
        let Some(lines) = raw
            .as_object()
            .and_then(|o| o.get("lines"))
            .and_then(Value::as_array)
        else {
            return (None, None);
        };
        for l_val in lines {
            let Some(line) = l_val.as_str() else {
                return (None, None);
            };
            let first = line.as_bytes().first().copied();
            if !matches!(first, Some(b'+' | b'-' | b' ' | b'\\')) {
                return (None, None);
            }
            if first == Some(b'+') {
                added += 1;
            } else if first == Some(b'-') {
                removed += 1;
            }
        }
    }
    (Some(added), Some(removed))
}

struct OrderedStore<V> {
    order: Vec<String>,
    map: HashMap<String, V>,
}

impl<V> Default for OrderedStore<V> {
    fn default() -> Self {
        Self {
            order: Vec::new(),
            map: HashMap::new(),
        }
    }
}

impl<V> OrderedStore<V> {
    fn insert(&mut self, id: String, value: V) {
        if !self.map.contains_key(&id) {
            self.order.push(id.clone());
        }
        self.map.insert(id, value);
    }

    fn get_mut(&mut self, id: &str) -> Option<&mut V> {
        self.map.get_mut(id)
    }

    fn remove(&mut self, id: &str) {
        if self.map.remove(id).is_some() {
            self.order.retain(|k| k != id);
        }
    }

    fn clear(&mut self) {
        self.order.clear();
        self.map.clear();
    }

    fn into_vec(mut self) -> Vec<V> {
        self.order
            .into_iter()
            .filter_map(|k| self.map.remove(&k))
            .collect()
    }
}

pub struct ClaudeDetailsReader {
    complete: bool,
    compactions: OrderedStore<CompactionEvent>,
    hooks: OrderedStore<HookEvent>,
    stops: OrderedStore<HookStop>,
    files: OrderedStore<FileOperation>,
    tasks: OrderedStore<SessionTask>,
    agents: OrderedStore<AgentRun>,
    task_inputs: HashMap<String, (String, Map<String, Value>)>,
    results: HashSet<String>,
    metadata: ClaudeMetadata,
}

impl Default for ClaudeDetailsReader {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeDetailsReader {
    pub fn new() -> Self {
        Self {
            complete: true,
            compactions: OrderedStore::default(),
            hooks: OrderedStore::default(),
            stops: OrderedStore::default(),
            files: OrderedStore::default(),
            tasks: OrderedStore::default(),
            agents: OrderedStore::default(),
            task_inputs: HashMap::new(),
            results: HashSet::new(),
            metadata: ClaudeMetadata::default(),
        }
    }

    fn event_id(&mut self, entry: &Map<String, Value>, fallback_val: &Value) -> String {
        let id = clean(entry.get("uuid"), 240);
        if id.is_empty() && instant(entry.get("timestamp")).is_none() {
            self.complete = false;
        }
        if !id.is_empty() {
            id
        } else {
            let payload = json!([
                entry.get("timestamp").cloned().unwrap_or(Value::Null),
                fallback_val
            ]);
            sha256_hex(
                serde_json::to_string(&payload)
                    .unwrap_or_default()
                    .as_bytes(),
            )
        }
    }

    pub fn accept(&mut self, entry: &Map<String, Value>) {
        let at = instant(entry.get("timestamp"));
        for (field, slot) in [
            ("version", &mut self.metadata.version),
            ("gitBranch", &mut self.metadata.git_branch),
            ("permissionMode", &mut self.metadata.permission_mode),
        ] {
            let val = clean(entry.get(field), 240);
            if !val.is_empty() {
                let newer = match slot.as_ref().and_then(|old| old.at.as_deref()) {
                    None => true,
                    Some(old_at) => at.as_deref().is_some_and(|cur| cur >= old_at),
                };
                if newer {
                    *slot = Some(MetadataEntry {
                        value: val,
                        at: at.clone(),
                    });
                }
            }
        }

        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let subtype = entry.get("subtype").and_then(Value::as_str).unwrap_or("");

        if etype == "system" && subtype == "compact_boundary" {
            let m = entry
                .get("compactMetadata")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let preserved = m.get("preservedMessages").and_then(Value::as_object);
            let ids = preserved
                .and_then(|p| p.get("allUuids").or_else(|| p.get("uuids")))
                .and_then(Value::as_array);
            let before = count_u64(m.get("preTokens"));
            let after = count_u64(m.get("postTokens"));
            let id = self.event_id(entry, &Value::Object(m.clone()));
            let retained = ids.map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .collect::<HashSet<_>>()
                    .len() as u64
            });
            self.compactions.insert(
                id.clone(),
                CompactionEvent {
                    id,
                    at: at.clone(),
                    trigger: clean_opt(m.get("trigger"), 240),
                    before_tokens: before,
                    after_tokens: after,
                    released_tokens: before.zip(after).map(|(b, a)| b.saturating_sub(a)),
                    cumulative_dropped_tokens: count_u64(m.get("cumulativeDroppedTokens")),
                    duration_ms: nonneg_f64_u64(m.get("durationMs")),
                    retained_messages: retained,
                },
            );
        }

        if etype == "system" && subtype == "stop_hook_summary" {
            let sig = json!([
                subtype,
                entry.get("toolUseID"),
                entry.get("hookCount"),
                entry.get("preventedContinuation")
            ]);
            let id = self.event_id(entry, &sig);
            self.stops.insert(
                id.clone(),
                HookStop {
                    id,
                    at: at.clone(),
                    hook_count: count_u64(entry.get("hookCount")),
                    error_count: entry
                        .get("hookErrors")
                        .and_then(Value::as_array)
                        .map(|a| a.len() as u64),
                    prevented_continuation: entry
                        .get("preventedContinuation")
                        .and_then(Value::as_bool),
                },
            );
        }

        if etype == "attachment"
            && let Some(a) = entry.get("attachment").and_then(Value::as_object)
        {
            let atype = a.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(atype, "hook_success" | "hook_non_blocking_error") {
                let id = self.event_id(entry, &Value::Object(a.clone()));
                let exit_code = a.get("exitCode").and_then(Value::as_i64).map(|x| x as i32);
                let status =
                    if atype == "hook_non_blocking_error" || exit_code.is_some_and(|c| c != 0) {
                        HookStatus::Failed
                    } else if atype == "hook_success" {
                        HookStatus::Succeeded
                    } else {
                        HookStatus::Unknown
                    };
                self.hooks.insert(
                    id.clone(),
                    HookEvent {
                        id,
                        at: at.clone(),
                        name: clean(a.get("hookName"), 240),
                        event: clean(a.get("hookEvent"), 240),
                        tool_use_id: clean_opt(a.get("toolUseID"), 240),
                        status,
                        exit_code,
                        duration_ms: nonneg_f64_u64(a.get("durationMs")),
                    },
                );
            }
            if atype == "task_status" {
                let tid = clean(a.get("taskId"), 240);
                if !tid.is_empty() {
                    let st = task_state(a.get("status"));
                    if a.get("taskType").and_then(Value::as_str) == Some("local_agent") {
                        for ag in self.agents.map.values_mut() {
                            if ag.agent_id.as_deref() == Some(tid.as_str()) {
                                let newer = match ag.ended_at.as_deref() {
                                    None => true,
                                    Some(end) => at.as_deref().is_some_and(|cur| cur >= end),
                                };
                                if newer {
                                    ag.status = match st {
                                        TaskStatus::Completed => ActivityStatus::Succeeded,
                                        TaskStatus::Failed => ActivityStatus::Failed,
                                        TaskStatus::InProgress => ActivityStatus::Running,
                                        _ => ActivityStatus::Unknown,
                                    };
                                    if matches!(
                                        ag.status,
                                        ActivityStatus::Succeeded | ActivityStatus::Failed
                                    ) {
                                        ag.ended_at = at.clone();
                                    }
                                }
                                break;
                            }
                        }
                    } else {
                        self.tasks.insert(
                            tid.clone(),
                            SessionTask {
                                id: tid,
                                title: clean(a.get("description"), 240),
                                status: st,
                                at: at.clone(),
                                source: "task_status".to_owned(),
                            },
                        );
                    }
                }
            }
        }

        if etype == "queue-operation"
            && entry.get("operation").and_then(Value::as_str) == Some("enqueue")
            && let Some(content) = entry.get("content").and_then(Value::as_str)
            && let (Some(id), Some(status_s)) = (
                RE_TOOL_USE_ID
                    .captures(content)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str()),
                RE_STATUS
                    .captures(content)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str()),
            )
            && let Some(agent) = self.agents.get_mut(id)
        {
            agent.status = if status_s == "completed" {
                ActivityStatus::Succeeded
            } else {
                ActivityStatus::Failed
            };
            agent.ended_at = at.clone();
        }

        let Some(message) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        if entry.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
            || entry
                .get("error")
                .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
            || message.get("model").and_then(Value::as_str) == Some("<synthetic>")
        {
            return;
        }
        let Some(blocks) = message.get("content").and_then(Value::as_array) else {
            return;
        };
        let result_count = blocks
            .iter()
            .filter(|b| {
                b.as_object()
                    .and_then(|o| o.get("type"))
                    .and_then(Value::as_str)
                    == Some("tool_result")
            })
            .count();

        for raw in blocks {
            let Some(block) = raw.as_object() else {
                continue;
            };
            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
            if etype == "assistant" && btype == "tool_use" {
                let id = clean(block.get("id"), 240);
                if !id.is_empty() {
                    let name = clean(block.get("name"), 240);
                    let input = block
                        .get("input")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    self.handle_tool(id, name, input, at.clone());
                }
            } else if etype == "user" && btype == "tool_result" {
                let tuid = clean(block.get("tool_use_id"), 240);
                if !tuid.is_empty() {
                    let tur = if result_count == 1 {
                        entry
                            .get("toolUseResult")
                            .and_then(Value::as_object)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        Map::new()
                    };
                    let rejected_hint = entry
                        .get("toolUseResult")
                        .and_then(Value::as_str)
                        .is_some_and(|s| {
                            s.eq_ignore_ascii_case("User rejected tool use")
                                || s.to_ascii_lowercase().contains("user rejected")
                                || s.to_ascii_lowercase().contains("user declined")
                        });
                    self.handle_result(&tuid, block, &tur, rejected_hint, at.clone());
                }
            }
        }
    }

    fn handle_tool(
        &mut self,
        id: String,
        name: String,
        input: Map<String, Value>,
        at: Option<String>,
    ) {
        if self.results.contains(&id) {
            return;
        }
        let action = match name.as_str() {
            "Read" => Some(FileAction::Read),
            "Write" => Some(FileAction::Write),
            "Edit" | "MultiEdit" => Some(FileAction::Edit),
            _ => None,
        };
        if let Some(act) = action {
            let path = clean(input.get("file_path").or_else(|| input.get("path")), 4096);
            if !path.is_empty() {
                self.files.insert(
                    id.clone(),
                    FileOperation {
                        id: id.clone(),
                        at: at.clone(),
                        ended_at: None,
                        tool: name.clone(),
                        path,
                        action: act,
                        status: ActivityStatus::Running,
                        added_lines: None,
                        removed_lines: None,
                    },
                );
            }
        }
        if matches!(name.as_str(), "Agent" | "Task") {
            let kind =
                clean_opt(input.get("subagent_type"), 240).unwrap_or_else(|| "agent".to_owned());
            self.agents.insert(
                id.clone(),
                AgentRun {
                    id: id.clone(),
                    agent_id: None,
                    kind,
                    description: clean_opt(input.get("description"), 240),
                    model: clean_opt(input.get("model"), 240),
                    background: input.get("run_in_background").and_then(Value::as_bool)
                        == Some(true),
                    status: ActivityStatus::Running,
                    at,
                    ended_at: None,
                },
            );
        }
        if matches!(name.as_str(), "TodoWrite" | "TaskCreate" | "TaskUpdate") {
            self.task_inputs.insert(id, (name, input));
        }
    }

    fn handle_result(
        &mut self,
        id: &str,
        block: &Map<String, Value>,
        result: &Map<String, Value>,
        rejected_hint: bool,
        at: Option<String>,
    ) {
        if !self.results.insert(id.to_owned()) {
            return;
        }
        let block_rejected = block
            .get("content")
            .and_then(Value::as_str)
            .is_some_and(|s| {
                let low = s.to_ascii_lowercase();
                low.contains("user rejected tool use")
                    || low.contains("the user doesn't want to proceed with this tool use")
                    || low.contains("user declined")
            });
        let rejected = rejected_hint || block_rejected;
        let failed = !rejected
            && (block.get("is_error").and_then(Value::as_bool) == Some(true)
                || result.get("success").and_then(Value::as_bool) == Some(false)
                || result.get("status").and_then(Value::as_str) == Some("failed")
                || result.get("interrupted").and_then(Value::as_bool) == Some(true));

        if let Some(file) = self.files.get_mut(id) {
            file.status = if rejected {
                ActivityStatus::Rejected
            } else if failed {
                ActivityStatus::Failed
            } else {
                ActivityStatus::Succeeded
            };
            file.ended_at = at.clone();
            if !failed && !rejected && file.action != FileAction::Read {
                let (add, rem) = patch_counts(result.get("structuredPatch"));
                file.added_lines = add;
                file.removed_lines = rem;
                if file.added_lines.is_none()
                    && result.get("type").and_then(Value::as_str) == Some("create")
                    && let Some(content) = result.get("content").and_then(Value::as_str)
                {
                    let lines = if content.is_empty() {
                        0
                    } else {
                        let c = content.split('\n').count();
                        if content.ends_with('\n') {
                            c.saturating_sub(1)
                        } else {
                            c
                        }
                    };
                    file.added_lines = Some(lines as u64);
                    file.removed_lines = Some(0);
                }
            }
        }

        if let Some(agent) = self.agents.get_mut(id) {
            if let Some(aid) = clean_opt(result.get("agentId"), 240) {
                agent.agent_id = Some(aid);
            }
            if let Some(rm) = clean_opt(result.get("resolvedModel"), 240) {
                agent.model = Some(rm);
            }
            if result.get("isAsync").and_then(Value::as_bool) == Some(true)
                || result.get("status").and_then(Value::as_str) == Some("async_launched")
            {
                agent.background = true;
            }
            agent.status = if rejected {
                ActivityStatus::Rejected
            } else if failed {
                ActivityStatus::Failed
            } else if agent.background {
                ActivityStatus::Running
            } else {
                ActivityStatus::Succeeded
            };
            if agent.status != ActivityStatus::Running {
                agent.ended_at = at.clone();
            }
        }

        let Some((name, input)) = self.task_inputs.get(id).cloned() else {
            return;
        };
        if failed || rejected {
            return;
        }
        match name.as_str() {
            "TodoWrite" => {
                if let Some(arr) = input.get("todos").and_then(Value::as_array) {
                    self.tasks.clear();
                    for (idx, raw) in arr.iter().enumerate() {
                        if let Some(item) = raw.as_object() {
                            let title = clean(item.get("content"), 240);
                            if !title.is_empty() {
                                let key = format!("{id}:{idx}");
                                self.tasks.insert(
                                    key.clone(),
                                    SessionTask {
                                        id: key,
                                        title,
                                        status: task_state(item.get("status")),
                                        at: at.clone(),
                                        source: name.clone(),
                                    },
                                );
                            }
                        }
                    }
                }
            }
            "TaskCreate" => {
                let task_obj = result.get("task").and_then(Value::as_object);
                let tid_val = task_obj
                    .and_then(|t| t.get("id"))
                    .or_else(|| result.get("taskId"))
                    .or_else(|| input.get("taskId"));
                let tid = match tid_val {
                    Some(Value::String(s)) => {
                        sanitize_display_text(s).trim().chars().take(240).collect()
                    }
                    Some(Value::Number(n)) => n.to_string(),
                    _ => id.to_owned(),
                };
                let title = clean(
                    task_obj
                        .and_then(|t| t.get("subject"))
                        .or_else(|| input.get("subject"))
                        .or_else(|| input.get("description")),
                    240,
                );
                if !title.is_empty() {
                    self.tasks.insert(
                        tid.clone(),
                        SessionTask {
                            id: tid,
                            title,
                            status: task_state(
                                task_obj
                                    .and_then(|t| t.get("status"))
                                    .or_else(|| input.get("status")),
                            ),
                            at,
                            source: name,
                        },
                    );
                }
            }
            "TaskUpdate" => {
                let tid = match input.get("taskId") {
                    Some(Value::String(s)) => {
                        sanitize_display_text(s).trim().chars().take(240).collect()
                    }
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                if input.get("status").and_then(Value::as_str) == Some("deleted") {
                    self.tasks.remove(&tid);
                } else if let Some(task) = self.tasks.get_mut(&tid) {
                    if input.contains_key("status") {
                        task.status = task_state(input.get("status"));
                    }
                    let subj = clean(input.get("subject"), 240);
                    if !subj.is_empty() {
                        task.title = subj;
                    }
                    task.at = at;
                    task.source = name;
                } else {
                    self.complete = false;
                }
            }
            _ => {}
        }
    }

    pub fn finish(self) -> ClaudeDetails {
        ClaudeDetails {
            complete: self.complete,
            compactions: self.compactions.into_vec(),
            hooks: self.hooks.into_vec(),
            hook_stops: self.stops.into_vec(),
            files: self.files.into_vec(),
            tasks: self.tasks.into_vec(),
            agents: self.agents.into_vec(),
            metadata: self.metadata,
        }
    }
}

pub fn summarize_details(details: &ClaudeDetails) -> SessionInsights {
    let compactions = details.compactions.last().map(|latest| CompactionSummary {
        count: details.compactions.len() as u64,
        latest: latest.clone(),
    });

    let hooks = if !details.hooks.is_empty() || !details.hook_stops.is_empty() {
        let measured: Vec<u64> = details.hooks.iter().filter_map(|h| h.duration_ms).collect();
        Some(HooksSummary {
            total: details.hooks.len() as u64,
            failed: details
                .hooks
                .iter()
                .filter(|h| h.status == HookStatus::Failed)
                .count() as u64,
            duration_ms: (!measured.is_empty()).then(|| measured.iter().sum()),
            duration_complete: measured.len() == details.hooks.len(),
            blocked_stops: details
                .hook_stops
                .iter()
                .filter(|s| s.prevented_continuation == Some(true))
                .count() as u64,
        })
    } else {
        None
    };

    let files = if !details.files.is_empty() {
        let unique: HashSet<&str> = details.files.iter().map(|f| f.path.as_str()).collect();
        Some(FilesSummary {
            operations: details.files.len() as u64,
            unique_paths: unique.len() as u64,
            reads: details
                .files
                .iter()
                .filter(|f| f.action == FileAction::Read)
                .count() as u64,
            writes: details
                .files
                .iter()
                .filter(|f| f.action == FileAction::Write)
                .count() as u64,
            edits: details
                .files
                .iter()
                .filter(|f| f.action == FileAction::Edit)
                .count() as u64,
            failed: details
                .files
                .iter()
                .filter(|f| f.status == ActivityStatus::Failed)
                .count() as u64,
        })
    } else {
        None
    };

    let tasks = if !details.tasks.is_empty() {
        Some(TasksSummary {
            total: details.tasks.len() as u64,
            completed: details
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Completed)
                .count() as u64,
            in_progress: details
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::InProgress)
                .count() as u64,
            pending: details
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Pending)
                .count() as u64,
            failed: details
                .tasks
                .iter()
                .filter(|t| t.status == TaskStatus::Failed)
                .count() as u64,
        })
    } else {
        None
    };

    let agents = if !details.agents.is_empty() {
        Some(AgentsSummary {
            total: details.agents.len() as u64,
            running: details
                .agents
                .iter()
                .filter(|a| a.status == ActivityStatus::Running)
                .count() as u64,
            completed: details
                .agents
                .iter()
                .filter(|a| a.status == ActivityStatus::Succeeded)
                .count() as u64,
            failed: details
                .agents
                .iter()
                .filter(|a| a.status == ActivityStatus::Failed)
                .count() as u64,
        })
    } else {
        None
    };

    let has_meta = details.metadata.version.is_some()
        || details.metadata.git_branch.is_some()
        || details.metadata.permission_mode.is_some();

    SessionInsights {
        scope: "main".to_owned(),
        complete: details.complete,
        compactions,
        hooks,
        files,
        tasks,
        agents,
        metadata: has_meta.then(|| details.metadata.clone()),
    }
}
