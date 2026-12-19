use chrono::{DateTime, Utc};
use lens_types::{ActiveAccuracy, Client, SessionInfo, SessionTiming, StartAccuracy, TimingStatus};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnState {
    Running,
    Completed,
    Interrupted,
}

#[derive(Debug, Clone)]
pub struct Turn {
    pub id: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub duration: Option<u64>,
    pub state: TurnState,
}

#[derive(Debug, Clone, Default)]
pub struct TimingLog {
    pub started_at: Option<i64>,
    pub reported_start: bool,
    pub last_activity_at: Option<i64>,
    pub turns: Vec<Turn>,
    pub complete: bool,
}

fn parse_time(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    let ms = if let Some(s) = v.as_str() {
        DateTime::parse_from_rfc3339(s).ok()?.timestamp_millis()
    } else {
        let n = v.as_f64()?;
        if !n.is_finite() {
            return None;
        }
        (if n < 1e12 { n * 1000.0 } else { n }) as i64
    };
    (0..=8_640_000_000_000_000).contains(&ms).then_some(ms)
}

fn parse_ms(val: Option<&Value>) -> Option<u64> {
    let f = val?.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f.round() as u64)
}

fn iso(ms: Option<i64>) -> Option<String> {
    DateTime::<Utc>::from_timestamp_millis(ms?)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

pub struct TimingReader {
    client: Client,
    session_id: String,
    has_parent: bool,
    started_at: Option<i64>,
    reported_start: bool,
    last: Option<i64>,
    turns_order: Vec<String>,
    turns: HashMap<String, Turn>,
    seen: HashSet<String>,
    current: Option<String>,
    complete: bool,
}

impl TimingReader {
    pub fn new(info: &SessionInfo) -> Self {
        Self {
            client: info.client,
            session_id: info.id.clone(),
            has_parent: info.parent_id.is_some(),
            started_at: None,
            reported_start: false,
            last: None,
            turns_order: Vec::new(),
            turns: HashMap::new(),
            seen: HashSet::new(),
            current: None,
            complete: true,
        }
    }

    fn observe(&mut self, at: i64) {
        if !self.reported_start {
            self.started_at = Some(match self.started_at {
                Some(prev) => prev.min(at),
                None => at,
            });
        }
        self.last = Some(match self.last {
            Some(prev) => prev.max(at),
            None => at,
        });
    }

    fn upsert_turn(&mut self, turn: Turn) {
        if !self.turns.contains_key(&turn.id) {
            self.turns_order.push(turn.id.clone());
        }
        self.turns.insert(turn.id.clone(), turn);
    }

    pub fn accept(&mut self, entry: &Map<String, Value>, own_turn: bool) {
        let at = parse_time(entry.get("timestamp"));
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");

        if self.client == Client::Codex {
            let Some(p) = entry.get("payload").and_then(Value::as_object) else {
                return;
            };
            if let Some(tid) = p.get("thread_id").and_then(Value::as_str)
                && tid != self.session_id
            {
                return;
            }
            if etype == "session_meta" {
                if p.get("id").and_then(Value::as_str) != Some(self.session_id.as_str()) {
                    return;
                }
                if let Some(start) = parse_time(p.get("timestamp")).or(at) {
                    self.started_at = Some(start);
                    self.reported_start = true;
                }
                return;
            }
            if self.has_parent
                && ((!own_turn && !self.reported_start)
                    || at.zip(self.started_at).is_some_and(|(a, s)| a < s))
            {
                return;
            }
            let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
            let aborted = matches!(ptype, "task_aborted" | "turn_aborted");
            let lifecycle = etype == "event_msg"
                && (aborted || matches!(ptype, "task_started" | "task_complete"));
            let activity = matches!(etype, "response_item" | "token_usage_record")
                || (etype == "event_msg" && ptype == "item_completed");
            if let Some(ts) = at
                && (lifecycle || activity)
            {
                self.observe(ts);
            }
            if !lifecycle {
                return;
            }
            let id = p
                .get("turn_id")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| aborted.then(|| self.current.clone()).flatten());
            let Some(id) = id else {
                self.complete = false;
                return;
            };
            let old = self.turns.get(&id).cloned();
            if ptype == "task_started"
                && old.as_ref().is_some_and(|o| o.state != TurnState::Running)
            {
                return;
            }
            let start = parse_time(p.get("started_at"))
                .or_else(|| old.as_ref().and_then(|o| o.start))
                .or_else(|| (ptype == "task_started").then_some(at).flatten());
            let end = if ptype == "task_started" {
                None
            } else {
                parse_time(p.get("completed_at").or_else(|| p.get("ended_at"))).or(at)
            };
            let state = match ptype {
                "task_started" => TurnState::Running,
                "task_complete" => TurnState::Completed,
                _ => TurnState::Interrupted,
            };
            if state == TurnState::Running
                && let Some(cur_id) = self.current.clone()
                && cur_id != id
                && let Some(st) = start
                && let Some(prev) = self.turns.get_mut(&cur_id)
            {
                prev.end = Some(st);
                prev.state = TurnState::Interrupted;
                self.complete = false;
            }
            let duration = parse_ms(p.get("duration_ms")).or_else(|| old.and_then(|o| o.duration));
            self.upsert_turn(Turn {
                id: id.clone(),
                start,
                end,
                duration,
                state,
            });
            if state == TurnState::Running {
                self.current = Some(id);
            } else if self.current.as_deref() == Some(id.as_str()) {
                self.current = None;
            }
            return;
        }

        // Claude
        let owner = entry
            .get("sessionId")
            .or_else(|| entry.get("session_id"))
            .and_then(Value::as_str);
        if owner.is_some_and(|o| o != self.session_id)
            || (entry.get("isSidechain").and_then(Value::as_bool) == Some(true) && !self.has_parent)
        {
            return;
        }
        if let Some(uuid) = entry.get("uuid").and_then(Value::as_str)
            && !self.seen.insert(uuid.to_owned())
        {
            return;
        }
        let message = entry.get("message").and_then(Value::as_object);
        if entry.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
            || message.and_then(|m| m.get("model")).and_then(Value::as_str) == Some("<synthetic>")
            || entry
                .get("error")
                .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
        {
            return;
        }
        if let Some(ts) = at
            && matches!(etype, "user" | "assistant")
        {
            self.observe(ts);
        }
        if etype == "user"
            && let Some(ts) = at
        {
            let content = message.and_then(|m| m.get("content"));
            let is_prompt = match content {
                Some(Value::String(s)) => !s.contains("<local-command-stdout>"),
                Some(Value::Array(arr)) => {
                    let has_text = arr.iter().any(|b| {
                        matches!(
                            b.as_object()
                                .and_then(|o| o.get("type"))
                                .and_then(Value::as_str),
                            Some("text" | "image" | "document")
                        )
                    });
                    let has_tool_result = arr.iter().any(|b| {
                        b.as_object()
                            .and_then(|o| o.get("type"))
                            .and_then(Value::as_str)
                            == Some("tool_result")
                    });
                    has_text && !has_tool_result
                }
                _ => false,
            };
            if is_prompt {
                let id = entry
                    .get("uuid")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("user:{ts}"));
                if !self.turns.contains_key(&id) {
                    if let Some(cur_id) = &self.current
                        && let Some(old) = self.turns.get_mut(cur_id)
                    {
                        old.end = Some(ts);
                        old.state = TurnState::Interrupted;
                    }
                    self.upsert_turn(Turn {
                        id: id.clone(),
                        start: Some(ts),
                        end: None,
                        duration: None,
                        state: TurnState::Running,
                    });
                    self.current = Some(id);
                }
            }
        }
        if etype == "assistant"
            && let Some(ts) = at
            && matches!(
                message
                    .and_then(|m| m.get("stop_reason"))
                    .and_then(Value::as_str),
                Some("end_turn" | "stop_sequence")
            )
            && let Some(cur_id) = self.current.take()
            && let Some(turn) = self.turns.get_mut(&cur_id)
        {
            turn.end = Some(ts);
            turn.state = TurnState::Completed;
        }
        if etype == "system"
            && entry.get("subtype").and_then(Value::as_str) == Some("turn_duration")
            && let Some(ts) = at
            && let Some(dur) = parse_ms(entry.get("durationMs"))
        {
            self.observe(ts);
            let recent_id = self
                .turns
                .values()
                .filter(|t| t.end.is_some_and(|e| e <= ts && ts - e < 60_000))
                .max_by_key(|t| t.end.unwrap_or(0))
                .map(|t| t.id.clone());
            let target_id = recent_id.or_else(|| self.current.clone());
            if let Some(tid) = target_id
                && let Some(turn) = self.turns.get_mut(&tid)
            {
                turn.duration = Some(dur);
                if turn.end.is_none() {
                    turn.end = Some(ts);
                }
                turn.state = TurnState::Completed;
                if self.current.as_deref() == Some(tid.as_str()) {
                    self.current = None;
                }
            } else {
                self.complete = false;
            }
        }
    }

    pub fn finish(mut self) -> TimingLog {
        let turns: Vec<Turn> = self
            .turns_order
            .into_iter()
            .filter_map(|id| self.turns.remove(&id))
            .collect();
        TimingLog {
            started_at: self.started_at,
            reported_start: self.reported_start,
            last_activity_at: self.last,
            turns,
            complete: self.complete,
        }
    }
}

pub fn session_timing(log: &TimingLog, now_ms: i64) -> SessionTiming {
    let valid: Vec<&Turn> = log
        .turns
        .iter()
        .filter(|t| {
            let Some(s) = t.start else {
                return false;
            };
            if s > now_ms {
                return false;
            }
            match t.end {
                None => t.state == TurnState::Running,
                Some(e) => e >= s && e <= now_ms,
            }
        })
        .collect();

    let active = valid
        .iter()
        .copied()
        .filter(|t| t.state == TurnState::Running)
        .max_by_key(|t| t.start.unwrap_or(0));

    let last = valid
        .iter()
        .copied()
        .max_by_key(|t| t.end.or(t.start).unwrap_or(0));

    let known_start = log.started_at.filter(|&s| s <= now_ms);
    let reported_all = valid
        .iter()
        .filter(|t| t.state != TurnState::Running)
        .all(|t| t.duration.is_some());
    let active_ms = if valid.is_empty() {
        None
    } else {
        let sum: u64 = valid
            .iter()
            .map(|t| {
                let s = t.start.unwrap_or(now_ms);
                if t.state == TurnState::Running {
                    (now_ms - s).max(0) as u64
                } else {
                    t.duration
                        .unwrap_or_else(|| (t.end.unwrap_or(s) - s).max(0) as u64)
                }
            })
            .sum();
        Some(sum)
    };

    let status = if active.is_some() {
        TimingStatus::Running
    } else {
        match last.map(|t| t.state) {
            Some(TurnState::Completed) => TimingStatus::Waiting,
            Some(TurnState::Interrupted) => TimingStatus::Interrupted,
            _ => TimingStatus::Unknown,
        }
    };

    SessionTiming {
        started_at: iso(known_start),
        start_accuracy: match known_start {
            None => StartAccuracy::Unknown,
            Some(_) if log.reported_start => StartAccuracy::Reported,
            Some(_) => StartAccuracy::Observed,
        },
        last_activity_at: log
            .last_activity_at
            .filter(|&l| l <= now_ms)
            .and_then(|l| iso(Some(l))),
        elapsed_ms: known_start.map(|s| (now_ms - s).max(0) as u64),
        active_ms,
        current_turn_ms: active
            .and_then(|t| t.start)
            .map(|s| (now_ms - s).max(0) as u64),
        current_turn_started_at: active.and_then(|t| iso(t.start)),
        completed_turns: (!valid.is_empty()).then(|| {
            valid
                .iter()
                .filter(|t| t.state == TurnState::Completed)
                .count() as u64
        }),
        status,
        active_accuracy: match active_ms {
            None => ActiveAccuracy::Unknown,
            Some(_) if reported_all => ActiveAccuracy::Reported,
            Some(_) => ActiveAccuracy::Derived,
        },
        complete: log.complete && valid.len() == log.turns.len(),
    }
}
