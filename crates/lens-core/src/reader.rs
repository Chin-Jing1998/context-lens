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
                if let Some(ref r) = row
                    && r.input > 0
                {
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
