use crate::activity::{ActivityLog, command_name, mcp_target, skill_name};
use crate::agy_wire::{WireValue, fields, nested, wire_string, wire_timestamp};
use chrono::{DateTime, Utc};
use lens_types::{ActivityAction, ActivityCall, ActivityKind, ActivityStatus, SessionInfo};
use rusqlite::Connection;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

const PAYLOAD_LIMIT: i64 = 16 * 1024 * 1024;
const ACTIVITY_READ_LIMIT: i64 = 48 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ClearedStep {
    pub id: String,
    pub tool: String,
    pub at: Option<String>,
    pub duration_ms: Option<u64>,
    pub created_at: String,
}

pub type ClearedSteps = HashMap<u64, ClearedStep>;

struct Target {
    kind: ActivityKind,
    name: String,
    detail: String,
    action: ActivityAction,
}

fn json_object(val: Option<&Value>) -> Map<String, Value> {
    let Some(v) = val else {
        return Map::new();
    };
    if let Some(s) = v.as_str() {
        if s.len() > 65_536 {
            return Map::new();
        }
        return serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|x| x.as_object().cloned())
            .unwrap_or_default();
    }
    v.as_object().cloned().unwrap_or_default()
}

fn json_object_from_str(s: &str) -> Map<String, Value> {
    if s.len() > 65_536 {
        return Map::new();
    }
    serde_json::from_str::<Value>(s)
        .ok()
        .and_then(|x| x.as_object().cloned())
        .unwrap_or_default()
}

fn decode_agy_string(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?;
    if s.is_empty() {
        return None;
    }
    if s.starts_with('"')
        && let Ok(Value::String(inner)) = serde_json::from_str::<Value>(s)
    {
        return (!inner.is_empty()).then_some(inner);
    }
    Some(s.to_owned())
}

fn is_tracked_tool(tool: &str) -> bool {
    matches!(
        tool,
        "run_command"
            | "call_mcp_tool"
            | "list_resources"
            | "read_resource"
            | "read_file"
            | "view_file"
    ) || tool.starts_with("mcp_")
}

fn is_recoverable_cleared_tool(tool: &str) -> bool {
    matches!(
        tool,
        "call_mcp_tool" | "list_resources" | "read_resource" | "read_file" | "view_file"
    ) || tool.starts_with("mcp_")
}

fn parse_eager_mcp(tool: &str) -> Option<(String, String)> {
    let rest = tool.strip_prefix("mcp_")?;
    if rest.is_empty() {
        return None;
    }
    if let Some((srv, name)) = rest.split_once('_')
        && !srv.is_empty()
        && !name.is_empty()
    {
        return Some((srv.to_owned(), name.to_owned()));
    }
    Some(("MCP".to_owned(), rest.to_owned()))
}

fn build_target(tool: &str, args: &Map<String, Value>, cwd: &str) -> Option<Target> {
    match tool {
        "run_command" => {
            let cmd_val = decode_agy_string(args.get("CommandLine"))
                .map(Value::String)
                .or_else(|| args.get("CommandLine").cloned());
            Some(Target {
                kind: ActivityKind::Commands,
                name: command_name(cmd_val.as_ref()),
                detail: String::new(),
                action: ActivityAction::Run,
            })
        }
        "call_mcp_tool" => {
            let server = decode_agy_string(args.get("ServerName"))?;
            let name = decode_agy_string(args.get("ToolName"))?;
            let (srv, det) = mcp_target(
                Some(&Value::String(server)),
                Some(&Value::String(name)),
                args.get("Arguments"),
            );
            Some(Target {
                kind: ActivityKind::Mcp,
                name: srv,
                detail: det,
                action: ActivityAction::Invoke,
            })
        }
        "list_resources" | "read_resource" => {
            let server =
                decode_agy_string(args.get("ServerName")).unwrap_or_else(|| "MCP".to_owned());
            let (srv, det) = mcp_target(
                Some(&Value::String(server)),
                Some(&Value::String(tool.to_owned())),
                None,
            );
            Some(Target {
                kind: ActivityKind::Mcp,
                name: srv,
                detail: det,
                action: ActivityAction::Invoke,
            })
        }
        t if t.starts_with("mcp_") => {
            let (server, name) = parse_eager_mcp(t)?;
            let args_val = Value::Object(args.clone());
            let (srv, det) = mcp_target(
                Some(&Value::String(server)),
                Some(&Value::String(name)),
                Some(&args_val),
            );
            Some(Target {
                kind: ActivityKind::Mcp,
                name: srv,
                detail: det,
                action: ActivityAction::Invoke,
            })
        }
        "read_file" | "view_file" => {
            let raw_path = args.get("Path").or_else(|| args.get("AbsolutePath"));
            let path = decode_agy_string(raw_path)?;
            let name = skill_name(Some(&Value::String(path)), Some(cwd));
            (!name.is_empty()).then_some(Target {
                kind: ActivityKind::Skills,
                name,
                detail: "SKILL.md".to_owned(),
                action: ActivityAction::Read,
            })
        }
        _ => None,
    }
}

fn step_status(code: i64) -> Option<ActivityStatus> {
    match code {
        2 => Some(ActivityStatus::Running),
        3 => Some(ActivityStatus::Succeeded),
        4 | 6 | 7 | 12 => Some(ActivityStatus::Failed),
        _ => None,
    }
}

fn transcript_status(s: &str) -> Option<ActivityStatus> {
    match s {
        "RUNNING" => Some(ActivityStatus::Running),
        "DONE" => Some(ActivityStatus::Succeeded),
        "REJECTED" | "DECLINED" => Some(ActivityStatus::Rejected),
        "INVALID" | "CANCELED" | "ERROR" | "INTERRUPTED" => Some(ActivityStatus::Failed),
        _ => None,
    }
}

fn is_agy_rejection_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("user rejected")
        || lower.contains("rejected by user")
        || lower.contains("user declined")
        || lower.contains("declined by user")
        || lower.contains("approval declined")
        || lower.contains("execution declined")
}

fn result_payload<'a>(payload: &'a [u8], tool: &str) -> Option<&'a [u8]> {
    let w = WireValue::Bytes(payload);
    let f140 = nested(Some(&w), &[140]).ok()?;
    let generic = nested(f140.get(&140), &[2]).ok()?;
    let f6 = nested(generic.get(&2), &[6]).ok()?;
    let result = nested(f6.get(&6), &[1, 2]).ok()?;
    let expected = format!("type.googleapis.com/exa.cortex.core.tools.{tool}");
    if wire_string(result.get(&1)) == expected {
        result.get(&2).and_then(WireValue::as_bytes)
    } else {
        None
    }
}

pub fn read_agy_activities(
    db: &Connection,
    info: &SessionInfo,
    mut cleared_steps: Option<&mut ClearedSteps>,
) -> Option<ActivityLog> {
    let mut col_stmt = db.prepare("PRAGMA table_info(steps)").ok()?;
    let cols: HashSet<String> = col_stmt
        .query_map([], |row| row.get::<_, String>(1))
        .ok()?
        .filter_map(Result::ok)
        .collect();
    if !cols.contains("metadata") || !cols.contains("status") || !cols.contains("step_payload") {
        return None;
    }

    let mut calls_order: Vec<String> = Vec::new();
    let mut calls: HashMap<String, ActivityCall> = HashMap::new();

    let sql = format!(
        "SELECT idx, status, length(metadata) AS bytes, \
         CASE WHEN length(metadata) <= {PAYLOAD_LIMIT} THEN metadata END AS metadata \
         FROM steps WHERE step_type IN (8, 21, 38, 132) AND status IN (2, 3, 4, 5, 6, 7, 12) ORDER BY idx DESC"
    );
    let payload_sql = format!(
        "SELECT CASE WHEN length(step_payload) <= {PAYLOAD_LIMIT} THEN step_payload END AS data, \
         length(step_payload) AS bytes FROM steps WHERE idx = ?1"
    );
    let mut stmt = db.prepare(&sql).ok()?;
    let mut get_payload = db.prepare(&payload_sql).ok()?;
    let mut rows = stmt.query([]).ok()?;

    let mut complete = true;
    let mut bytes = 0i64;

    while let Ok(Some(row)) = rows.next() {
        let row_bytes: Option<i64> = row.get(2).ok();
        if let Some(b) = row_bytes {
            bytes += b;
            if bytes > ACTIVITY_READ_LIMIT {
                complete = false;
                break;
            }
        }
        let idx_i64: Option<i64> = row.get(0).ok();
        let status_code: Option<i64> = row.get(1).ok();
        let meta_blob: Option<Vec<u8>> = row.get(3).ok();
        let (Some(idx_raw), Some(st_code), Some(meta_bytes)) = (idx_i64, status_code, meta_blob)
        else {
            complete = false;
            continue;
        };
        if idx_raw < 0 {
            complete = false;
            continue;
        }
        let idx = idx_raw as u64;

        let parsed = (|| -> anyhow::Result<()> {
            let metadata = fields(&meta_bytes, &[1, 4, 8, 32])?;
            let call = nested(metadata.get(&4), &[1, 2, 3])?;
            let tool = wire_string(call.get(&2));
            if !is_tracked_tool(&tool) {
                return Ok(());
            }
            if st_code == 5 && !is_recoverable_cleared_tool(&tool) {
                return Ok(());
            }
            let created_at = wire_timestamp(metadata.get(&1))?;
            let started = wire_timestamp(metadata.get(&32))?;
            let ended = wire_timestamp(metadata.get(&8))?;
            let elapsed: Option<u64> = match (started.as_deref(), ended.as_deref()) {
                (Some(s), Some(e)) => {
                    let s_ms = DateTime::parse_from_rfc3339(s)
                        .ok()
                        .map(|d| d.timestamp_millis());
                    let e_ms = DateTime::parse_from_rfc3339(e)
                        .ok()
                        .map(|d| d.timestamp_millis());
                    match (s_ms, e_ms) {
                        (Some(a), Some(b)) if b >= a => Some((b - a) as u64),
                        _ => None,
                    }
                }
                _ => None,
            };

            let call_id = wire_string(call.get(&1));
            let id = if !call_id.is_empty() {
                format!("agy:tool:{call_id}")
            } else {
                format!("agy:{}:step:{idx}", info.id)
            };
            let at = started.or_else(|| created_at.clone());

            if st_code == 5 {
                if let (Some(cleared), Some(created)) = (cleared_steps.as_deref_mut(), created_at) {
                    cleared.insert(
                        idx,
                        ClearedStep {
                            id,
                            tool,
                            at,
                            duration_ms: elapsed,
                            created_at: created,
                        },
                    );
                } else {
                    complete = false;
                }
                return Ok(());
            }

            let raw_args = call.get(&3).and_then(WireValue::as_bytes);
            if raw_args.is_some_and(|b| b.len() > 65_536) {
                complete = false;
                return Ok(());
            }
            let args = raw_args
                .map(|b| json_object_from_str(&String::from_utf8_lossy(b)))
                .unwrap_or_default();
            let Some(item) = build_target(&tool, &args, &info.cwd) else {
                return Ok(());
            };
            let Some(mut status) = step_status(st_code) else {
                return Ok(());
            };
            let mut exit_code: Option<i32> = None;

            if status == ActivityStatus::Failed
                && let Ok((Some(data), _)) = get_payload.query_row([idx_raw], |r| {
                    Ok((
                        r.get::<_, Option<Vec<u8>>>(0).ok().flatten(),
                        r.get::<_, Option<i64>>(1).ok().flatten(),
                    ))
                })
                && data.len() <= 65_536
                && is_agy_rejection_text(&String::from_utf8_lossy(&data))
            {
                status = ActivityStatus::Rejected;
            }

            if item.kind == ActivityKind::Commands && status == ActivityStatus::Succeeded {
                let mut hit_limit = false;
                let payload_row: Option<(Option<Vec<u8>>, Option<i64>)> = get_payload
                    .query_row([idx_raw], |r| Ok((r.get(0).ok(), r.get(1).ok())))
                    .ok();
                if let Some((data_opt, p_bytes)) = payload_row {
                    if let Some(pb) = p_bytes {
                        bytes += pb;
                        if bytes > ACTIVITY_READ_LIMIT {
                            complete = false;
                            hit_limit = true;
                        }
                    }
                    if !hit_limit {
                        if let Some(data) = data_opt
                            && let Some(res_bytes) = result_payload(&data, "RunCommand")
                        {
                            let state = fields(res_bytes, &[1, 2, 8])?;
                            let code = state.get(&1).and_then(WireValue::as_token).unwrap_or(0);
                            let running_flag = state.get(&8).and_then(WireValue::as_token);
                            let failed_flag = state.get(&2).and_then(WireValue::as_token);
                            if running_flag != Some(1)
                                && let Ok(c32) = i32::try_from(code)
                            {
                                exit_code = Some(c32);
                            }
                            status = if failed_flag == Some(1) || exit_code.is_some_and(|c| c != 0)
                            {
                                ActivityStatus::Failed
                            } else if exit_code == Some(0) {
                                ActivityStatus::Succeeded
                            } else {
                                ActivityStatus::Unknown
                            };
                        } else {
                            status = ActivityStatus::Unknown;
                        }
                    }
                } else {
                    status = ActivityStatus::Unknown;
                }
                if hit_limit {
                    return Err(anyhow::anyhow!("limit"));
                }
            }

            if !calls.contains_key(&id) {
                calls_order.push(id.clone());
                calls.insert(
                    id.clone(),
                    ActivityCall {
                        id,
                        kind: item.kind,
                        name: item.name,
                        detail: item.detail,
                        action: item.action,
                        status,
                        exit_code,
                        at,
                        duration_ms: if !matches!(
                            status,
                            ActivityStatus::Running | ActivityStatus::Unknown
                        ) {
                            elapsed
                        } else {
                            None
                        },
                        scope: None,
                    },
                );
            }
            Ok(())
        })();

        if let Err(e) = parsed {
            if e.to_string() == "limit" {
                break;
            }
            complete = false;
        }
    }

    if let Some(cleared) = cleared_steps {
        cleared.retain(|_, step| !calls.contains_key(&step.id));
    }

    Some(ActivityLog {
        calls: calls_order
            .into_iter()
            .filter_map(|id| calls.remove(&id))
            .collect(),
        complete,
    })
}

struct TranscriptBatch {
    index: u64,
    tools: Vec<Value>,
    results: Vec<TranscriptStepResult>,
}

struct TranscriptStepResult {
    step_index: u64,
    status: Option<String>,
    created_at: Option<String>,
}

pub struct AgyTranscriptActivities<'a> {
    info: SessionInfo,
    cleared_steps: Option<&'a mut ClearedSteps>,
    calls_order: Vec<String>,
    calls: HashMap<String, ActivityCall>,
    batch: Option<TranscriptBatch>,
    complete: bool,
}

impl<'a> AgyTranscriptActivities<'a> {
    pub fn new(info: SessionInfo, cleared_steps: Option<&'a mut ClearedSteps>) -> Self {
        Self {
            info,
            cleared_steps,
            calls_order: Vec::new(),
            calls: HashMap::new(),
            batch: None,
            complete: true,
        }
    }

    pub fn accept(&mut self, entry: &Map<String, Value>, index: u64) {
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if matches!(
            etype,
            "GENERIC"
                | "VIEW_FILE"
                | "MCP_TOOL"
                | "RUN_COMMAND"
                | "LIST_RESOURCES"
                | "READ_RESOURCE"
        ) && let Some(ref mut batch) = self.batch
        {
            if index == batch.index + (batch.results.len() as u64) + 1 {
                batch.results.push(TranscriptStepResult {
                    step_index: index,
                    status: entry
                        .get("status")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    created_at: entry
                        .get("created_at")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                });
            } else {
                self.complete = false;
                if self.cleared_steps.is_some() {
                    self.flush();
                } else {
                    self.batch = None;
                }
            }
            return;
        }
        if !matches!(etype, "PLANNER_RESPONSE" | "USER_INPUT" | "CHECKPOINT") {
            return;
        }
        self.flush();
        if etype == "PLANNER_RESPONSE"
            && let Some(tools) = entry.get("tool_calls").and_then(Value::as_array)
            && !tools.is_empty()
        {
            self.batch = Some(TranscriptBatch {
                index,
                tools: tools.clone(),
                results: Vec::new(),
            });
        }
    }

    fn flush(&mut self) {
        let Some(batch) = self.batch.take() else {
            return;
        };
        if batch.tools.len() != batch.results.len() {
            self.complete = false;
            if self.cleared_steps.is_none() || batch.results.len() > batch.tools.len() {
                return;
            }
        }
        for (i, result) in batch.results.iter().enumerate() {
            let step = self
                .cleared_steps
                .as_deref()
                .and_then(|m| m.get(&result.step_index))
                .cloned();
            if self.cleared_steps.is_some() && step.is_none() {
                continue;
            }
            let Some(tool) = batch.tools.get(i).and_then(Value::as_object) else {
                continue;
            };
            let Some(status) = result.status.as_deref().and_then(transcript_status) else {
                continue;
            };
            let tool_name = tool.get("name").and_then(Value::as_str).unwrap_or("");
            let args = json_object(tool.get("args"));
            let at_ms = result
                .created_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp_millis());
            let target = build_target(tool_name, &args, &self.info.cwd);
            if let Some(ref st) = step {
                let created = DateTime::parse_from_rfc3339(&st.created_at)
                    .ok()
                    .map(|d| d.timestamp_millis());
                let matches_time = match (at_ms, created) {
                    (Some(a), Some(c)) => a == c || a == (c / 1000) * 1000,
                    _ => false,
                };
                if status == ActivityStatus::Running || !matches_time || tool_name != st.tool {
                    continue;
                }
                if target.is_none() {
                    if matches!(tool_name, "read_file" | "view_file")
                        && let Some(cleared) = self.cleared_steps.as_deref_mut()
                    {
                        cleared.remove(&result.step_index);
                    }
                    continue;
                }
                if let Some(ref item) = target
                    && !matches!(item.kind, ActivityKind::Mcp | ActivityKind::Skills)
                {
                    continue;
                }
                if let Some(cleared) = self.cleared_steps.as_deref_mut() {
                    cleared.remove(&result.step_index);
                }
            }
            let Some(item) = target else {
                continue;
            };
            let id = step
                .as_ref()
                .map(|s| s.id.clone())
                .unwrap_or_else(|| format!("agy:{}:step:{}", self.info.id, result.step_index));
            let at = step.as_ref().and_then(|s| s.at.clone()).or_else(|| {
                at_ms.and_then(|ms| {
                    DateTime::<Utc>::from_timestamp_millis(ms)
                        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                })
            });
            let final_status =
                if item.kind == ActivityKind::Commands && status == ActivityStatus::Succeeded {
                    ActivityStatus::Unknown
                } else {
                    status
                };
            if !self.calls.contains_key(&id) {
                self.calls_order.push(id.clone());
            }
            self.calls.insert(
                id.clone(),
                ActivityCall {
                    id,
                    kind: item.kind,
                    name: item.name,
                    detail: item.detail,
                    action: item.action,
                    status: final_status,
                    at,
                    exit_code: None,
                    duration_ms: step.as_ref().and_then(|s| s.duration_ms),
                    scope: None,
                },
            );
        }
    }

    pub fn finish(mut self, complete: bool) -> ActivityLog {
        self.flush();
        ActivityLog {
            calls: self
                .calls_order
                .into_iter()
                .filter_map(|id| self.calls.remove(&id))
                .collect(),
            complete: complete && self.complete,
        }
    }
}
