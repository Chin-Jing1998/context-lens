use crate::activity::{ActivityLog, ActivityReader};
use crate::claude_context::ClaudeContext;
use crate::claude_details::ClaudeDetailsReader;
use crate::context::{BufferMeasurement, BufferPlacement, token_number};
use crate::prompt_window::PromptWindow;
use crate::quota::codex_quota;
use crate::sessions::session_title;
use crate::timing::{TimingLog, TimingReader};
use crate::usage::{merge_cumulative, merge_requests, normalize_usage, req_token, set_req_token};
use anyhow::Result;
use chrono::{DateTime, Utc};
use lens_types::{
    Accuracy, Category, ClaudeDetails, Client, Measurement, MessageSegment, QuotaLimit,
    RequestUsage, SessionInfo, SessionTelemetry, TokenKey, sanitize_display_text,
};
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::LazyLock;
use tiktoken_rs::{CoreBPE, o200k_base};

static O200K_BPE: LazyLock<Option<CoreBPE>> = LazyLock::new(|| o200k_base().ok());

#[derive(Debug, Clone)]
pub struct ParsedSession {
    pub info: SessionInfo,
    pub requests: Vec<RequestUsage>,
    pub cumulative: Option<RequestUsage>,
    pub used: Option<u64>,
    pub capacity: Option<u64>,
    pub at: Option<String>,
    pub categories: BTreeMap<Category, Measurement>,
    pub buffer: Option<BufferMeasurement>,
    pub runtime: Map<String, Value>,
    pub warnings: Vec<String>,
    pub complete: bool,
    pub compacted: bool,
    pub window_estimated: bool,
    pub activity: Option<ActivityLog>,
    pub timing: Option<TimingLog>,
    pub details: Option<ClaudeDetails>,
    pub message_breakdown: Option<Vec<MessageSegment>>,
    pub quota: Option<Vec<QuotaLimit>>,
    pub telemetry: Option<SessionTelemetry>,
    pub open_agents: Vec<i64>,
    pub open_workflows: Vec<i64>,
}

impl ParsedSession {
    pub fn empty(info: SessionInfo) -> Self {
        Self {
            info,
            requests: Vec::new(),
            cumulative: None,
            used: None,
            capacity: None,
            at: None,
            categories: BTreeMap::new(),
            buffer: None,
            runtime: Map::new(),
            warnings: Vec::new(),
            complete: true,
            compacted: false,
            window_estimated: false,
            activity: None,
            timing: None,
            details: None,
            message_breakdown: None,
            quota: None,
            telemetry: None,
            open_agents: Vec::new(),
            open_workflows: Vec::new(),
        }
    }
}

pub fn estimate_tokens(text: &str, source: &str, at: &str) -> Option<Measurement> {
    if text.is_empty() || text.chars().count() > 2_000_000 {
        return None;
    }
    let bpe = O200K_BPE.as_ref()?;
    let tokens = bpe.encode_ordinary(text).len() as u64;
    Some(Measurement {
        tokens: Some(tokens),
        accuracy: Accuracy::Estimated,
        source: format!("{source}; approximate o200k_base encoding"),
        at: Some(at.to_owned()),
    })
}

fn display_limit(value: Option<&Value>, max: usize) -> String {
    let Some(s) = value.and_then(Value::as_str) else {
        return String::new();
    };
    sanitize_display_text(s).chars().take(max).collect()
}

fn resolve_timestamp(value: Option<&Value>, fallback: &str) -> (String, bool) {
    if let Some(s) = value.and_then(Value::as_str)
        && let Ok(dt) = DateTime::parse_from_rfc3339(s)
    {
        return (
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            true,
        );
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(fallback) {
        return (
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            false,
        );
    }
    (fallback.to_owned(), false)
}

static DIAGNOSTIC_REGEXES: LazyLock<Vec<(Category, Regex)>> = LazyLock::new(|| {
    Category::ALL
        .iter()
        .filter_map(|&cat| {
            let name = if cat == Category::Messages {
                "(?:Messages|Conversation)".to_owned()
            } else {
                regex::escape(cat.label_en())
            };
            let pat = format!(r"(?i){name}\s*(?:[:|]\s*)?([\d,.]+\s*[kKmM]?)\s*(?:tokens|[|\(])");
            Regex::new(&pat).ok().map(|re| (cat, re))
        })
        .collect()
});

fn context_diagnostic(val: Option<&Value>, at: &str) -> BTreeMap<Category, Measurement> {
    let Some(raw) = val.and_then(Value::as_str) else {
        return BTreeMap::new();
    };
    if !raw.trim_start().starts_with("<local-command-stdout>") {
        return BTreeMap::new();
    }
    let clean = sanitize_display_text(raw);
    let mut out = BTreeMap::new();
    for (cat, re) in DIAGNOSTIC_REGEXES.iter() {
        let Some(caps) = re.captures(&clean) else {
            continue;
        };
        let Some(m) = caps.get(1) else {
            continue;
        };
        let compact = m.as_str().replace([',', ' '], "");
        let (num_str, mult) = if let Some(s) = compact.strip_suffix(['m', 'M']) {
            (s, 1e6_f64)
        } else if let Some(s) = compact.strip_suffix(['k', 'K']) {
            (s, 1e3_f64)
        } else {
            (compact.as_str(), 1.0_f64)
        };
        if let Ok(base) = num_str.parse::<f64>() {
            let v = base * mult;
            if v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v <= 9_007_199_254_740_991.0 {
                out.insert(
                    *cat,
                    Measurement {
                        tokens: Some(v as u64),
                        source: "Claude /context diagnostic (rounded display)".to_owned(),
                        accuracy: Accuracy::Reported,
                        at: Some(at.to_owned()),
                    },
                );
            }
        }
    }
    out
}

static RE_OPEN_TOOL_USE_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"<tool-use-id>([^<]+)</tool-use-id>").unwrap_or_else(|_| unreachable!())
});
static RE_OPEN_TASK_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<task-id>([^<]+)</task-id>").unwrap_or_else(|_| unreachable!()));

#[derive(Default)]
struct TurnAndTaskTracker {
    turn_pending: bool,
    turn_usage_by_id: HashMap<String, (u64, u64)>,
    turn_idless_tokens: u64,
    codex_last_usage_tokens: u64,
    // key: tool_use_id / call_id -> (is_workflow, start_ms, background)
    open_tasks: HashMap<String, (bool, i64, bool)>,
    task_id_to_key: HashMap<String, String>,
    pending_stops: HashMap<String, String>,
}

impl TurnAndTaskTracker {
    fn ts_ms(at: &str) -> i64 {
        DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|d| d.timestamp_millis())
            .unwrap_or(0)
    }

    fn close_task(&mut self, key: &str) {
        self.open_tasks.remove(key);
        self.task_id_to_key.retain(|_, v| v != key);
    }

    fn close_by_notice(&mut self, text: &str) {
        let tuid = RE_OPEN_TOOL_USE_ID
            .captures(text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_owned());
        let tid = RE_OPEN_TASK_ID
            .captures(text)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_owned());
        let target = tuid
            .as_deref()
            .filter(|id| self.open_tasks.contains_key(*id))
            .map(ToOwned::to_owned)
            .or_else(|| tid.and_then(|id| self.task_id_to_key.get(&id).cloned()));
        if let Some(k) = target {
            self.close_task(&k);
        }
    }

    fn is_claude_user_turn(entry: &Map<String, Value>) -> bool {
        if entry.get("isMeta").and_then(Value::as_bool) == Some(true)
            || entry.get("isCompactSummary").and_then(Value::as_bool) == Some(true)
        {
            return false;
        }
        let Some(content) = entry
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| m.get("content"))
        else {
            return false;
        };
        let is_non_prompt_tag = |s: &str| {
            let t = s.trim_start();
            t.starts_with("<task-notification>")
                || t.starts_with("<command-name>")
                || t.starts_with("<local-command-")
        };
        match content {
            Value::String(s) => !s.trim().is_empty() && !is_non_prompt_tag(s),
            Value::Array(arr) => {
                if arr.is_empty() {
                    return false;
                }
                let has_tool_result = arr.iter().any(|b| {
                    b.as_object()
                        .and_then(|o| o.get("type"))
                        .and_then(Value::as_str)
                        == Some("tool_result")
                });
                if has_tool_result {
                    return false;
                }
                let first_text = arr.iter().find_map(|b| {
                    b.as_object()
                        .filter(|o| o.get("type").and_then(Value::as_str) == Some("text"))
                        .and_then(|o| o.get("text"))
                        .and_then(Value::as_str)
                });
                first_text.is_none_or(|t| !is_non_prompt_tag(t))
            }
            _ => false,
        }
    }

    fn accept_claude_event(&mut self, entry: &Map<String, Value>, at: &str) {
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "queue-operation"
            && entry.get("operation").and_then(Value::as_str) == Some("enqueue")
            && let Some(content) = entry.get("content").and_then(Value::as_str)
        {
            self.close_by_notice(content);
            return;
        }
        if etype == "attachment"
            && let Some(a) = entry.get("attachment").and_then(Value::as_object)
        {
            let atype = a.get("type").and_then(Value::as_str).unwrap_or("");
            if atype == "task_status"
                && matches!(
                    a.get("status").and_then(Value::as_str),
                    Some("completed" | "failed")
                )
                && let Some(tid) = a.get("taskId").and_then(Value::as_str)
                && let Some(target) = self.task_id_to_key.get(tid).cloned()
            {
                self.close_task(&target);
            } else if atype == "queued_command"
                && let Some(prompt) = a.get("prompt").and_then(Value::as_str)
            {
                self.close_by_notice(prompt);
            }
            return;
        }
        if etype == "user" {
            if let Some(content) = entry
                .get("message")
                .and_then(Value::as_object)
                .and_then(|m| m.get("content"))
            {
                match content {
                    Value::String(s) if s.contains("<task-notification>") => {
                        self.close_by_notice(s);
                    }
                    Value::Array(arr) => {
                        for b in arr {
                            if let Some(t) = b
                                .as_object()
                                .and_then(|o| o.get("text"))
                                .and_then(Value::as_str)
                                && t.contains("<task-notification>")
                            {
                                self.close_by_notice(t);
                            }
                        }
                    }
                    _ => {}
                }
            }
            if Self::is_claude_user_turn(entry) {
                self.turn_pending = true;
            }
        }
        if !matches!(etype, "assistant" | "user") {
            return;
        }
        let Some(msg) = entry.get("message").and_then(Value::as_object) else {
            return;
        };
        if entry.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
            || msg.get("model").and_then(Value::as_str) == Some("<synthetic>")
        {
            return;
        }
        let Some(blocks) = msg.get("content").and_then(Value::as_array) else {
            return;
        };
        let ts = Self::ts_ms(at);
        for raw in blocks {
            let Some(block) = raw.as_object() else {
                continue;
            };
            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
            if etype == "assistant" && btype == "tool_use" {
                let id = block.get("id").and_then(Value::as_str).unwrap_or("");
                let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let input = block.get("input").and_then(Value::as_object);
                if matches!(name, "Agent" | "Task" | "Workflow") {
                    let is_workflow = name == "Workflow";
                    let bg = input
                        .and_then(|m| m.get("run_in_background"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    self.open_tasks.insert(id.to_owned(), (is_workflow, ts, bg));
                } else if name == "TaskStop"
                    && let Some(target) = input
                        .and_then(|m| m.get("task_id").or_else(|| m.get("shell_id")))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                {
                    self.pending_stops.insert(id.to_owned(), target.to_owned());
                }
            } else if etype == "user" && btype == "tool_result" {
                let tuid = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if tuid.is_empty() {
                    continue;
                }
                let is_err = block.get("is_error").and_then(Value::as_bool) == Some(true);
                let tur = entry.get("toolUseResult").and_then(Value::as_object);
                if let Some((_, _, bg)) = self.open_tasks.get_mut(tuid) {
                    for k in ["agentId", "taskId"] {
                        if let Some(tid) = tur
                            .and_then(|r| r.get(k))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            self.task_id_to_key.insert(tid.to_owned(), tuid.to_owned());
                        }
                    }
                    if tur.and_then(|r| r.get("isAsync")).and_then(Value::as_bool) == Some(true)
                        || tur.and_then(|r| r.get("status")).and_then(Value::as_str)
                            == Some("async_launched")
                    {
                        *bg = true;
                    }
                    if !*bg || is_err {
                        self.close_task(tuid);
                    }
                }
                if let Some(stop_tid) = self.pending_stops.remove(tuid)
                    && !is_err
                    && let Some(target) = self.task_id_to_key.get(&stop_tid).cloned()
                {
                    self.close_task(&target);
                }
            }
        }
    }

    fn record_claude_usage(&mut self, id: &str, row: &RequestUsage) {
        if self.turn_pending {
            self.turn_pending = false;
            self.turn_usage_by_id.clear();
            self.turn_idless_tokens = 0;
        }
        if !id.is_empty() {
            let entry = self.turn_usage_by_id.entry(id.to_owned()).or_insert((0, 0));
            entry.0 = entry.0.max(row.input);
            entry.1 = entry.1.max(row.output);
        } else {
            self.turn_idless_tokens = self
                .turn_idless_tokens
                .saturating_add(row.input.saturating_add(row.output));
        }
    }

    fn accept_codex_turn_context(&mut self) {
        self.turn_pending = true;
    }

    fn record_codex_usage(&mut self, id: &str, row: &RequestUsage) {
        if self.turn_pending {
            self.turn_pending = false;
            self.turn_usage_by_id.clear();
            self.turn_idless_tokens = 0;
        }
        if !id.is_empty() {
            let entry = self.turn_usage_by_id.entry(id.to_owned()).or_insert((0, 0));
            entry.0 = entry.0.max(row.input);
            entry.1 = entry.1.max(row.output);
        }
    }

    fn record_codex_last_usage(&mut self, row: &RequestUsage) {
        let total = row.input.saturating_add(row.output);
        if total > 0 {
            self.codex_last_usage_tokens = total;
        }
    }

    fn accept_codex_tool(&mut self, entry: &Map<String, Value>, at: &str) {
        if entry.get("type").and_then(Value::as_str) != Some("response_item") {
            return;
        }
        let Some(payload) = entry.get("payload").and_then(Value::as_object) else {
            return;
        };
        let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
        let cid = payload.get("call_id").and_then(Value::as_str).unwrap_or("");
        if cid.is_empty() {
            return;
        }
        if ptype == "function_call" {
            let raw_name = payload.get("name").and_then(Value::as_str).unwrap_or("");
            let short = raw_name.strip_prefix("functions.").unwrap_or(raw_name);
            let ts = Self::ts_ms(at);
            if short == "spawn_agent" {
                self.open_tasks.insert(cid.to_owned(), (false, ts, true));
            } else if short == "close_agent" {
                let args = payload
                    .get("arguments")
                    .and_then(Value::as_str)
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .or_else(|| payload.get("arguments").cloned());
                if let Some(target) = args
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(|m| {
                        m.get("id")
                            .or_else(|| m.get("agent_id"))
                            .or_else(|| m.get("thread_id"))
                    })
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.pending_stops.insert(cid.to_owned(), target.to_owned());
                }
            }
        } else if ptype == "function_call_output" {
            let out_str = payload.get("output").and_then(Value::as_str).unwrap_or("");
            let parsed_out = serde_json::from_str::<Value>(out_str).ok();
            let failed = out_str.to_ascii_lowercase().contains("error")
                && parsed_out
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(|o| o.get("agent_id").or_else(|| o.get("id")))
                    .is_none();
            if self.open_tasks.contains_key(cid) {
                if failed {
                    self.close_task(cid);
                } else if let Some(aid) = parsed_out
                    .as_ref()
                    .and_then(Value::as_object)
                    .and_then(|o| {
                        o.get("agent_id")
                            .or_else(|| o.get("id"))
                            .or_else(|| o.get("thread_id"))
                    })
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.task_id_to_key.insert(aid.to_owned(), cid.to_owned());
                }
            }
            if let Some(stop_tid) = self.pending_stops.remove(cid)
                && !failed
                && let Some(target) = self.task_id_to_key.get(&stop_tid).cloned()
            {
                self.close_task(&target);
            }
        }
    }

    fn finish(self) -> (Option<u64>, Vec<i64>, Vec<i64>) {
        let mut turn_total = self.turn_idless_tokens;
        for (inp, out) in self.turn_usage_by_id.values() {
            turn_total = turn_total.saturating_add(inp.saturating_add(*out));
        }
        if turn_total == 0 {
            turn_total = self.codex_last_usage_tokens;
        }
        let mut open_agents = Vec::new();
        let mut open_workflows = Vec::new();
        for (is_workflow, ts, _) in self.open_tasks.into_values() {
            if is_workflow {
                open_workflows.push(ts);
            } else {
                open_agents.push(ts);
            }
        }
        (
            (turn_total > 0).then_some(turn_total),
            open_agents,
            open_workflows,
        )
    }
}

pub fn parse_events<I>(info: &SessionInfo, events: I, usage_only: bool) -> ParsedSession
where
    I: IntoIterator<Item = Value>,
{
    let mut result = ParsedSession::empty(info.clone());
    let fallback_model = if info.model == "<synthetic>" || info.model == "unknown" {
        String::new()
    } else {
        info.model.clone()
    };
    let mut model = String::new();
    let mut claude_context = ClaudeContext::new();
    let mut activity = (!usage_only).then(|| ActivityReader::new(info));
    let mut timing = (!usage_only).then(|| TimingReader::new(info));
    let mut prompt = (!usage_only).then(|| PromptWindow::new(info));
    let mut details = (!usage_only && info.client == Client::Claude).then(ClaudeDetailsReader::new);
    let mut seen_claude_events: HashSet<String> = HashSet::new();
    let mut own_turn = info.parent_id.is_none();
    let mut legacy: Option<RequestUsage> = None;
    let mut legacy_baseline: Option<RequestUsage> = None;
    let mut modern_total: Option<RequestUsage> = None;
    let mut legacy_requests: Vec<RequestUsage> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut codex_limits_order: Vec<String> = Vec::new();
    let mut codex_limits: HashMap<String, (String, Vec<QuotaLimit>)> = HashMap::new();
    let mut last_context_id = String::new();
    let mut claude_context_id = String::new();
    let mut awaiting_codex_usage = false;
    let mut custom_title: Option<String> = None;
    let mut ai_title: Option<String> = None;
    let mut tracker = TurnAndTaskTracker::default();

    for value in events {
        let Some(entry) = value.as_object() else {
            continue;
        };
        let (at, timestamp_known) = resolve_timestamp(entry.get("timestamp"), &info.updated_at);

        if info.client == Client::Claude {
            if entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
                && info.parent_id.is_none()
            {
                continue;
            }
            let owner = entry
                .get("sessionId")
                .or_else(|| entry.get("session_id"))
                .and_then(Value::as_str);
            if let Some(ow) = owner
                && ow != info.id
                && info.parent_id.is_none()
            {
                continue;
            }
            let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
            if info.parent_id.is_none() {
                if etype == "custom-title"
                    && let Some(t) = session_title(entry.get("customTitle"))
                {
                    custom_title = Some(t);
                }
                if etype == "ai-title"
                    && let Some(t) = session_title(entry.get("aiTitle"))
                {
                    ai_title = Some(t);
                }
            }
            if etype != "assistant"
                && let Some(uuid) = entry.get("uuid").and_then(Value::as_str)
                && !seen_claude_events.insert(uuid.to_owned())
            {
                continue;
            }
            if let Some(ref mut act) = activity {
                act.accept(entry, true);
            }
            if let Some(ref mut tim) = timing {
                tim.accept(entry, true);
            }
            if let Some(ref mut det) = details {
                det.accept(entry);
            }
            if !usage_only {
                tracker.accept_claude_event(entry, &at);
            }
            if etype == "system"
                && entry.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
            {
                let preserved = entry
                    .get("compactMetadata")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get("preservedMessages"))
                    .and_then(Value::as_object);
                let mut ids = Vec::new();
                if let Some(p) = preserved {
                    for key in ["uuids", "allUuids"] {
                        if let Some(arr) = p.get(key).and_then(Value::as_array) {
                            for item in arr {
                                if let Some(s) = item.as_str() {
                                    ids.push(s.to_owned());
                                }
                            }
                        }
                    }
                }
                claude_context.reset(&mut result.categories, &ids, &estimate_tokens);
                if let Some(ref mut pr) = prompt {
                    pr.reset(&ids);
                }
                claude_context_id.clear();
                result.used = None;
                result.at = Some(at.clone());
                result.buffer = None;
                result.compacted = true;
            }

            if etype == "attachment" {
                let attachment = entry
                    .get("attachment")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if attachment.get("type").and_then(Value::as_str) == Some("model") {
                    let next = display_limit(
                        attachment
                            .get("identity")
                            .and_then(Value::as_object)
                            .and_then(|i| i.get("modelId")),
                        160,
                    );
                    if !next.is_empty() && next != "<synthetic>" {
                        if !model.is_empty() && next != model {
                            claude_context.reset(&mut result.categories, &[], &estimate_tokens);
                            if let Some(ref mut pr) = prompt {
                                pr.invalidate();
                            }
                            result.used = None;
                            result.capacity = None;
                            result.buffer = None;
                            result.at = Some(at.clone());
                            claude_context_id.clear();
                        }
                        model = next;
                    }
                }
                if !usage_only {
                    claude_context.apply(
                        &attachment,
                        &at,
                        &mut result.categories,
                        entry.get("uuid").and_then(Value::as_str),
                        &estimate_tokens,
                    );
                    if let Some(ref mut pr) = prompt {
                        pr.claude(entry, &at);
                    }
                }
                continue;
            }

            if !usage_only
                && etype == "system"
                && entry.get("subtype").and_then(Value::as_str) == Some("local_command")
                && entry
                    .get("commandRun")
                    .and_then(Value::as_object)
                    .and_then(|c| c.get("command"))
                    .and_then(Value::as_str)
                    == Some("context")
                && let Some(diag) = entry.get("contextUsage").and_then(Value::as_object)
                && let Some(total_tok) = token_number(diag.get("total_tokens"))
            {
                let diag_model = display_limit(diag.get("model"), 160);
                if !diag_model.is_empty() && !model.is_empty() && diag_model != model {
                    claude_context.reset(&mut result.categories, &[], &estimate_tokens);
                }
                result.categories.clear();
                result.buffer = None;
                if let Some(ref mut pr) = prompt {
                    pr.diagnostic();
                }
                claude_context_id.clear();
                result.used = Some(total_tok);
                result.capacity = token_number(diag.get("raw_max_tokens"));
                result.at = Some(at.clone());
                result.compacted = false;
                if !diag_model.is_empty() {
                    model = diag_model;
                }
                if let Some(arr) = diag.get("categories").and_then(Value::as_array) {
                    for item in arr.iter().filter_map(Value::as_object) {
                        let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                        let Some(tokens) = token_number(item.get("tokens")) else {
                            continue;
                        };
                        let Some(cat) = Category::ALL.iter().copied().find(|&c| {
                            c.label_en().eq_ignore_ascii_case(name)
                                || (c == Category::Messages && name == "Messages")
                        }) else {
                            continue;
                        };
                        let measurement = Measurement {
                            tokens: Some(tokens),
                            accuracy: Accuracy::Reported,
                            source: "Claude /context structured contextUsage".to_owned(),
                            at: Some(at.clone()),
                        };
                        if cat == Category::Buffer {
                            result.buffer = Some(BufferMeasurement {
                                measurement,
                                placement: BufferPlacement::Inside,
                            });
                        } else if !matches!(cat, Category::Free | Category::Unclassified) {
                            result.categories.insert(cat, measurement);
                        }
                    }
                }
            }

            if !usage_only && etype == "user" {
                if let Some(ref mut pr) = prompt {
                    pr.claude(entry, &at);
                }
                let diag = context_diagnostic(
                    entry
                        .get("message")
                        .and_then(Value::as_object)
                        .and_then(|m| m.get("content")),
                    &at,
                );
                if !diag.is_empty() {
                    if let Some(ref mut pr) = prompt {
                        pr.diagnostic();
                    }
                    claude_context_id.clear();
                    result.buffer =
                        diag.get(&Category::Buffer)
                            .cloned()
                            .map(|m| BufferMeasurement {
                                measurement: m,
                                placement: BufferPlacement::Inside,
                            });
                    result.categories = diag
                        .into_iter()
                        .filter(|(cat, _)| {
                            !matches!(
                                cat,
                                Category::Buffer | Category::Free | Category::Unclassified
                            )
                        })
                        .collect();
                }
            }

            if etype != "assistant" {
                continue;
            }
            let message = entry
                .get("message")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if message.get("model").and_then(Value::as_str) == Some("<synthetic>")
                || entry.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
                || entry
                    .get("error")
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
            {
                continue;
            }
            let id = display_limit(message.get("id").or_else(|| entry.get("requestId")), 200);
            let msg_model = display_limit(message.get("model"), 160);
            let next_model = if !msg_model.is_empty() {
                msg_model
            } else if !model.is_empty() {
                model.clone()
            } else {
                fallback_model.clone()
            };
            if !usage_only {
                let effort = display_limit(entry.get("effort"), 32);
                let advisor = display_limit(entry.get("advisorModel"), 64);
                if !effort.is_empty() || !advisor.is_empty() {
                    let telem = result
                        .telemetry
                        .get_or_insert_with(SessionTelemetry::default);
                    if !effort.is_empty() {
                        telem.effort = Some(effort);
                    }
                    if !advisor.is_empty() {
                        telem.advisor_model = Some(advisor);
                    }
                }
            }
            let usage_map = message
                .get("usage")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let row = if !usage_map.is_empty() {
                let mut r = normalize_usage(
                    Client::Claude,
                    &usage_map,
                    format!("claude:{id}"),
                    next_model.clone(),
                    at.clone(),
                );
                r.timestamp_known = Some(timestamp_known);
                if !id.is_empty() {
                    result.requests.push(r.clone());
                } else {
                    result.complete = false;
                    result
                        .warnings
                        .push("缺少响应标识的记录仅用于当前上下文".to_owned());
                }
                Some(r)
            } else {
                None
            };

            let is_sidechain = entry.get("isSidechain").and_then(Value::as_bool) == Some(true);
            if (id.is_empty() || !seen.contains(&id) || claude_context_id == id)
                && (!is_sidechain || info.parent_id.is_some())
            {
                claude_context_id = id.clone();
                if !model.is_empty() && next_model != model {
                    result.capacity = None;
                    result.buffer = None;
                    if row.as_ref().is_none_or(|r| r.input == 0) {
                        result.used = None;
                        result.at = Some(at.clone());
                        if let Some(ref mut pr) = prompt {
                            pr.invalidate();
                        }
                    }
                }
                model = next_model;
                if let Some(ref r) = row {
                    if !usage_only {
                        tracker.record_claude_usage(&id, r);
                    }
                    if r.input > 0 {
                        result.used = Some(r.input);
                        result.at = Some(at.clone());
                        result.compacted = false;
                        if !id.is_empty()
                            && let Some(ref mut pr) = prompt
                        {
                            pr.mark(&at, Some(&id));
                        }
                    }
                }
            }
            if let Some(ref mut pr) = prompt {
                pr.claude(entry, &at);
            }
            if !id.is_empty() {
                seen.insert(id);
            }
            let entry_cwd = display_limit(entry.get("cwd"), 4096);
            if !entry_cwd.is_empty() {
                result.info.cwd = entry_cwd;
            }
        } else {
            // Codex
            let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
            let payload = entry
                .get("payload")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let active_turn = own_turn || etype == "turn_context";
            if let Some(ref mut act) = activity {
                act.accept(entry, active_turn);
            }
            if let Some(ref mut tim) = timing {
                tim.accept(entry, active_turn);
            }
            if let Some(ref mut pr) = prompt {
                pr.codex(entry, &at, active_turn);
            }
            if !usage_only && own_turn {
                tracker.accept_codex_tool(entry, &at);
            }

            if etype == "session_meta" {
                if let Some(pid) = payload.get("id").and_then(Value::as_str)
                    && !pid.is_empty()
                    && pid != info.id
                {
                    continue;
                }
                let pcwd = display_limit(payload.get("cwd"), 4096);
                if !pcwd.is_empty() {
                    result.info.cwd = pcwd;
                }
                if model.is_empty() {
                    model = display_limit(payload.get("model"), 160);
                }
            }

            let same_thread = payload
                .get("thread_id")
                .and_then(Value::as_str)
                .is_none_or(|t| t.is_empty() || t == info.id);
            let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");

            if own_turn
                && etype == "event_msg"
                && ptype == "task_started"
                && result.used.is_none()
                && same_thread
                && let Some(cap) =
                    token_number(payload.get("model_context_window")).filter(|&v| v > 0)
            {
                result.capacity = Some(cap);
            }

            if etype == "turn_context" {
                if !same_thread {
                    continue;
                }
                own_turn = true;
                if !usage_only {
                    tracker.accept_codex_turn_context();
                }
                let pm = display_limit(payload.get("model"), 160);
                let next_model = if !pm.is_empty() { pm } else { model.clone() };
                if !model.is_empty() && next_model != model {
                    result.used = None;
                    result.capacity = None;
                    result.at = Some(at.clone());
                    result.runtime.clear();
                    result.categories.clear();
                    last_context_id.clear();
                    awaiting_codex_usage = true;
                    if let Some(ref mut pr) = prompt {
                        pr.invalidate();
                    }
                }
                model = next_model;
                if !usage_only {
                    let effort = display_limit(
                        payload
                            .get("effort")
                            .or_else(|| payload.get("reasoning_effort")),
                        32,
                    );
                    if !effort.is_empty() {
                        result
                            .telemetry
                            .get_or_insert_with(SessionTelemetry::default)
                            .effort = Some(effort);
                    }
                }
                if let Some(cap) =
                    token_number(payload.get("model_context_window")).filter(|&v| v > 0)
                {
                    result.capacity = Some(cap);
                }
                for key in [
                    "model_auto_compact_token_limit",
                    "model_auto_compact_token_limit_scope",
                ] {
                    if let Some(val) = payload.get(key) {
                        result.runtime.insert(key.to_owned(), val.clone());
                    }
                }
            }

            if etype == "compacted"
                || (etype == "event_msg"
                    && matches!(ptype, "context_compacted" | "compaction_completed"))
            {
                result.used = None;
                result.at = Some(at.clone());
                result.categories.clear();
                result.compacted = true;
                awaiting_codex_usage = true;
                last_context_id.clear();
            }

            if !usage_only
                && own_turn
                && timestamp_known
                && etype == "event_msg"
                && ptype == "token_count"
                && payload.get("rate_limits").is_some()
                && same_thread
                && let Some((qid, limits)) = codex_quota(payload.get("rate_limits"))
            {
                let prev_at = codex_limits
                    .get(&qid)
                    .map(|(a, _)| a.as_str())
                    .unwrap_or("");
                if at.as_str() >= prev_at
                    && (codex_limits.contains_key(&qid) || codex_limits.len() < 32)
                {
                    if !codex_limits.contains_key(&qid) {
                        codex_limits_order.push(qid.clone());
                    }
                    codex_limits.insert(qid, (at.clone(), limits));
                }
            }

            if etype == "token_usage_record" && same_thread {
                let id = display_limit(payload.get("response_id"), 200);
                if id.is_empty() {
                    result.complete = false;
                    continue;
                }
                let mut raw_u = payload
                    .get("usage")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if !raw_u.contains_key("service_tier")
                    && let Some(st) = payload.get("service_tier")
                {
                    raw_u.insert("service_tier".to_owned(), st.clone());
                }
                let row_model = {
                    let pm = display_limit(payload.get("model"), 160);
                    if !pm.is_empty() {
                        pm
                    } else if !model.is_empty() {
                        model.clone()
                    } else {
                        fallback_model.clone()
                    }
                };
                let mut row = normalize_usage(
                    Client::Codex,
                    &raw_u,
                    format!("codex:{id}"),
                    row_model,
                    at.clone(),
                );
                row.timestamp_known = Some(timestamp_known);
                result.requests.push(row.clone());

                let at_ge = result.at.as_deref().is_none_or(|prev| at.as_str() >= prev);
                if own_turn && !usage_only && (row.input > 0 || row.output > 0) {
                    tracker.record_codex_usage(&id, &row);
                }
                if own_turn
                    && (row.input > 0 || row.output > 0)
                    && at_ge
                    && (!seen.contains(&id) || (last_context_id == id && !result.compacted))
                {
                    if model.is_empty() {
                        model = row.model.clone();
                    }
                    result.used = Some(row.input.saturating_add(row.output));
                    result.at = Some(at.clone());
                    result.compacted = false;
                    last_context_id = id.clone();
                    awaiting_codex_usage = false;
                    if let Some(ref mut pr) = prompt {
                        pr.mark(&at, None);
                    }
                }
                seen.insert(id);
                if let Some(ttu) = payload.get("thread_token_usage").and_then(Value::as_object) {
                    let total = normalize_usage(
                        Client::Codex,
                        ttu,
                        "cumulative".to_owned(),
                        String::new(),
                        at.clone(),
                    );
                    modern_total = Some(merge_cumulative(modern_total.as_ref(), &total));
                }
            }

            if etype == "event_msg"
                && ptype == "token_count"
                && let Some(usage_info) = payload.get("info").and_then(Value::as_object)
                && same_thread
            {
                let last_raw = usage_info
                    .get("last_token_usage")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let eff_model = if !model.is_empty() {
                    model.clone()
                } else {
                    fallback_model.clone()
                };
                let last = normalize_usage(
                    Client::Codex,
                    &last_raw,
                    "last".to_owned(),
                    eff_model,
                    at.clone(),
                );
                let total_obj = usage_info
                    .get("total_token_usage")
                    .and_then(Value::as_object);
                let total_in = total_obj
                    .and_then(|t| t.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let total_out = total_obj
                    .and_then(|t| t.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let advanced = match legacy.as_ref() {
                    None => true,
                    Some(leg) => total_in > leg.input || total_out > leg.output,
                };
                let at_ge = result.at.as_deref().is_none_or(|prev| at.as_str() >= prev);
                let eligible = own_turn && at_ge && (!awaiting_codex_usage || advanced);
                if eligible && (last.input > 0 || last.output > 0) {
                    if !usage_only {
                        tracker.record_codex_last_usage(&last);
                    }
                    result.used = Some(last.input.saturating_add(last.output));
                    result.at = Some(at.clone());
                    result.compacted = false;
                    awaiting_codex_usage = false;
                    if let Some(ref mut pr) = prompt {
                        pr.mark(&at, None);
                    }
                }
                if eligible
                    && let Some(cap) =
                        token_number(usage_info.get("model_context_window")).filter(|&v| v > 0)
                {
                    result.capacity = Some(cap);
                }
                if let Some(ttu) = total_obj {
                    let total = normalize_usage(
                        Client::Codex,
                        ttu,
                        "cumulative".to_owned(),
                        String::new(),
                        at.clone(),
                    );
                    if usage_only
                        && own_turn
                        && info.parent_id.is_none()
                        && usage_info.get("last_token_usage").is_some()
                        && (legacy.is_none() || advanced)
                    {
                        let mut leg_req = last.clone();
                        leg_req.id = format!(
                            "codex:legacy:{}:{}:{}:{}:{}",
                            info.id, total.input, total.output, total.cache_read, total.reasoning
                        );
                        leg_req.timestamp_known = Some(timestamp_known);
                        legacy_requests.push(leg_req);
                        match legacy.as_ref() {
                            None => {
                                if total.input != last.input || total.output != last.output {
                                    result.complete = false;
                                }
                            }
                            Some(leg) => {
                                if total.input.saturating_sub(leg.input) != last.input
                                    || total.output.saturating_sub(leg.output) != last.output
                                {
                                    result.complete = false;
                                }
                            }
                        }
                    }
                    if info.parent_id.is_some() && legacy_baseline.is_none() {
                        let mut base = total.clone();
                        for key in TokenKey::ALL {
                            let sub = if own_turn { req_token(&last, key) } else { 0 };
                            set_req_token(
                                &mut base,
                                key,
                                req_token(&total, key).saturating_sub(sub),
                            );
                        }
                        legacy_baseline = Some(base);
                    }
                    legacy = Some(total);
                }
            }
        }
    }

    result.info.model = if !model.is_empty() {
        model
    } else if !fallback_model.is_empty() {
        fallback_model
    } else {
        "unknown".to_owned()
    };
    let info_title_val = info.title.as_deref().map(|s| Value::String(s.to_owned()));
    result.info.title = custom_title
        .or_else(|| session_title(info_title_val.as_ref()))
        .or(ai_title)
        .or_else(|| info.title.clone());

    if let Some(ref pr) = prompt {
        let mb = pr.publish(&mut result.categories, &estimate_tokens);
        if !mb.is_empty() {
            result.message_breakdown = Some(mb);
        }
    }

    if usage_only && result.requests.is_empty() {
        result.requests = legacy_requests;
        if info.parent_id.is_some() && legacy.is_some() {
            result.complete = false;
        }
    }
    result.requests = merge_requests(&result.requests);
    result.cumulative = modern_total.clone().or_else(|| legacy.clone());
    if modern_total.is_none()
        && let (Some(leg), Some(base)) = (legacy.as_ref(), legacy_baseline.as_ref())
    {
        let mut adj = leg.clone();
        adj.complete = false;
        adj.uncached_input = None;
        for key in TokenKey::ALL {
            set_req_token(
                &mut adj,
                key,
                req_token(leg, key).saturating_sub(req_token(base, key)),
            );
        }
        result.cumulative = Some(adj);
        result
            .warnings
            .push("Legacy child totals use an estimated inherited-history baseline".to_owned());
    }
    if result.compacted {
        result
            .warnings
            .push("Compacted; waiting for the next valid context measurement".to_owned());
    }
    let mut seen_w = HashSet::new();
    result.warnings.retain(|w| seen_w.insert(w.clone()));

    result.activity = activity.map(|a| a.finish(true));
    result.timing = timing.map(TimingReader::finish);
    result.details = details.map(ClaudeDetailsReader::finish);
    if !usage_only {
        let (last_turn, open_agents, open_workflows) = tracker.finish();
        if let Some(tokens) = last_turn {
            result
                .telemetry
                .get_or_insert_with(SessionTelemetry::default)
                .last_turn_tokens = Some(tokens);
        }
        result.open_agents = open_agents;
        result.open_workflows = open_workflows;
    }
    if !codex_limits_order.is_empty() {
        let mut all_limits = Vec::new();
        for qid in codex_limits_order {
            if let Some((_, list)) = codex_limits.remove(&qid) {
                all_limits.extend(list);
            }
        }
        result.quota = Some(all_limits);
    }
    result
}

pub fn read_session(file: &Path, info: &SessionInfo, usage_only: bool) -> Result<ParsedSession> {
    let f = File::open(file)?;
    let reader = BufReader::new(f);
    let mut malformed = false;
    let mut parsed_events = Vec::new();
    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            malformed = true;
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        if line.len() > 8_000_000 {
            malformed = true;
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(v) => parsed_events.push(v),
            Err(_) => malformed = true,
        }
    }
    let mut result = parse_events(info, parsed_events, usage_only);
    if malformed {
        result.complete = false;
        if let Some(ref mut act) = result.activity {
            act.complete = false;
        }
        if let Some(ref mut tim) = result.timing {
            tim.complete = false;
        }
        if let Some(ref mut det) = result.details {
            det.complete = false;
        }
        result
            .warnings
            .push("Incomplete or invalid log lines were skipped".to_owned());
    }
    Ok(result)
}
