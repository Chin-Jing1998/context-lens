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
pub struct ClearedMcpStep {
    pub id: String,
    pub at: Option<String>,
    pub duration_ms: Option<u64>,
    pub created_at: String,
}

pub type ClearedMcpSteps = HashMap<u64, ClearedMcpStep>;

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

fn mcp_name(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?;
    if s.is_empty() {
        return None;
    }
    if !s.starts_with('"') {
        return Some(s.to_owned());
    }
    let decoded: Value = serde_json::from_str(s).ok()?;
    let inner = decoded.as_str()?;
    (!inner.is_empty()).then(|| inner.to_owned())
}

fn build_target(tool: &str, args: &Map<String, Value>, cwd: &str) -> Option<Target> {
    match tool {
        "run_command" => Some(Target {
            kind: ActivityKind::Commands,
            name: command_name(args.get("CommandLine")),
            detail: String::new(),
            action: ActivityAction::Run,
        }),
        "call_mcp_tool" => {
            let server = mcp_name(args.get("ServerName"))?;
            let name = mcp_name(args.get("ToolName"))?;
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
        "read_file" => {
            let name = skill_name(args.get("Path"), Some(cwd));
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
        "INVALID" | "CANCELED" | "ERROR" | "INTERRUPTED" => Some(ActivityStatus::Failed),
        _ => None,
    }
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
    mut cleared_mcp: Option<&mut ClearedMcpSteps>,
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
         FROM steps WHERE step_type = 132 AND status IN (2, 3, 4, 5, 6, 7, 12) ORDER BY idx DESC"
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
            if !matches!(tool.as_str(), "run_command" | "call_mcp_tool" | "read_file") {
                return Ok(());
            }
            if st_code == 5 && tool != "call_mcp_tool" {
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
                if let (Some(cleared), Some(created)) = (cleared_mcp.as_deref_mut(), created_at) {
                    cleared.insert(
                        idx,
                        ClearedMcpStep {
                            id,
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

    if let Some(cleared) = cleared_mcp {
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
    cleared_mcp: Option<&'a mut ClearedMcpSteps>,
    calls_order: Vec<String>,
    calls: HashMap<String, ActivityCall>,
    batch: Option<TranscriptBatch>,
    complete: bool,
}

impl<'a> AgyTranscriptActivities<'a> {
    pub fn new(info: SessionInfo, cleared_mcp: Option<&'a mut ClearedMcpSteps>) -> Self {
        Self {
            info,
            cleared_mcp,
            calls_order: Vec::new(),
            calls: HashMap::new(),
            batch: None,
            complete: true,
        }
    }

    pub fn accept(&mut self, entry: &Map<String, Value>, index: u64) {
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "GENERIC"
            && let Some(ref mut batch) = self.batch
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
                if self.cleared_mcp.is_some() {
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
            if self.cleared_mcp.is_none() || batch.results.len() > batch.tools.len() {
                return;
            }
        }
        for (i, result) in batch.results.iter().enumerate() {
            let step = self
                .cleared_mcp
                .as_deref()
                .and_then(|m| m.get(&result.step_index))
                .cloned();
            if self.cleared_mcp.is_some() && step.is_none() {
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
            let Some(item) = build_target(tool_name, &args, &self.info.cwd) else {
                continue;
            };
            let at_ms = result
                .created_at
                .as_deref()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp_millis());
            if let Some(ref st) = step {
                let created = DateTime::parse_from_rfc3339(&st.created_at)
                    .ok()
                    .map(|d| d.timestamp_millis());
                let matches_time = match (at_ms, created) {
                    (Some(a), Some(c)) => a == c || a == (c / 1000) * 1000,
                    _ => false,
                };
                if item.kind != ActivityKind::Mcp
                    || status == ActivityStatus::Running
                    || !matches_time
                {
                    continue;
                }
                if let Some(cleared) = self.cleared_mcp.as_deref_mut() {
                    cleared.remove(&result.step_index);
                }
            }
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
