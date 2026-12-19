use crate::paths::{
    ClaudePaths, create_dir_private, now_ms as real_now_ms, read_json_object_nofollow,
    set_file_mode_0600, sha256_hex,
};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use chrono_tz::Tz;
use lens_hud_core::config::WeeklyCostPeriod;
use lens_hud_core::parsers::{SEVEN_DAY_WINDOW_MS, get_native_cost_usd};
use lens_hud_core::{CostTotals, StdinData};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const DAILY_COST_WRITE_THROTTLE_MS: i64 = 30_000;
const SESSION_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;
const LOCK_STALE_MS: i64 = 2_000;
const LOCK_WAIT_MS: i64 = 500;
const LOCK_RETRY_MS: u64 = 10;
const MIN_API_DELTA_MS: f64 = 500.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LedgerSession {
    baseline: f64,
    #[serde(rename = "weekBaseline")]
    week_baseline: f64,
    total: f64,
    ts: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LedgerWeek {
    start: i64,
    carry: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Ledger {
    date: String,
    sessions: HashMap<String, LedgerSession>,
    week: LedgerWeek,
}

pub fn daily_cost_ledger_path(data_dir: &Path) -> PathBuf {
    data_dir.join("daily-cost.json")
}

fn local_date_key(now_ms: i64, tz: Tz) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(now_ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .with_timezone(&tz);
    format!("{:04}{:02}{:02}", dt.year(), dt.month(), dt.day())
}

fn weekday_index(period: WeeklyCostPeriod) -> Option<u32> {
    match period {
        WeeklyCostPeriod::Quota => None,
        WeeklyCostPeriod::Sunday => Some(0),
        WeeklyCostPeriod::Monday => Some(1),
        WeeklyCostPeriod::Tuesday => Some(2),
        WeeklyCostPeriod::Wednesday => Some(3),
        WeeklyCostPeriod::Thursday => Some(4),
        WeeklyCostPeriod::Friday => Some(5),
        WeeklyCostPeriod::Saturday => Some(6),
    }
}

fn calendar_week_start_ms(now_ms: i64, target_day_sun0: u32, tz: Tz) -> i64 {
    let dt = DateTime::<Utc>::from_timestamp_millis(now_ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .with_timezone(&tz);
    let cur_sun0 = dt.weekday().num_days_from_sunday();
    let delta = (cur_sun0 + 7 - target_day_sun0) % 7;
    let target_date = dt.date_naive() - ChronoDuration::days(i64::from(delta));
    let Some(naive_mid) = target_date.and_hms_opt(0, 0, 0) else {
        return now_ms;
    };
    tz.from_local_datetime(&naive_mid)
        .earliest()
        .or_else(|| tz.from_local_datetime(&naive_mid).latest())
        .map(|z| z.timestamp_millis())
        .unwrap_or(now_ms)
}

fn is_valid_amount(v: Option<&Value>) -> Option<f64> {
    let n = v?.as_f64()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn read_ledger(path: &Path) -> Option<Ledger> {
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let obj = val.as_object()?;
    let date = obj.get("date")?.as_str()?;
    if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let raw_sessions = obj.get("sessions")?.as_object()?;
    let mut sessions = HashMap::new();
    for (id, raw_s) in raw_sessions {
        let Some(so) = raw_s.as_object() else {
            continue;
        };
        let Some(baseline) = is_valid_amount(so.get("baseline")) else {
            continue;
        };
        let Some(total) = is_valid_amount(so.get("total")) else {
            continue;
        };
        let Some(ts_f) = is_valid_amount(so.get("ts")) else {
            continue;
        };
        if ts_f == 0.0 {
            continue;
        }
        let week_baseline = is_valid_amount(so.get("weekBaseline")).unwrap_or(baseline);
        sessions.insert(
            id.clone(),
            LedgerSession {
                baseline,
                week_baseline,
                total,
                ts: ts_f as i64,
            },
        );
    }
    let week_obj = obj.get("week").and_then(Value::as_object);
    let week_start = week_obj
        .and_then(|w| is_valid_amount(w.get("start")))
        .map(|n| n as i64)
        .unwrap_or(0);
    let week_carry = week_obj
        .and_then(|w| is_valid_amount(w.get("carry")))
        .unwrap_or(0.0);
    Some(Ledger {
        date: date.to_owned(),
        sessions,
        week: LedgerWeek {
            start: week_start,
            carry: week_carry,
        },
    })
}

fn is_throttled(path: &Path, now_ms: i64) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    let Ok(mtime) = meta.modified() else {
        return false;
    };
    let Ok(dur) = mtime.duration_since(UNIX_EPOCH) else {
        return false;
    };
    now_ms - (dur.as_millis() as i64) <= DAILY_COST_WRITE_THROTTLE_MS
}

fn write_ledger(path: &Path, ledger: &Ledger, now_ms: i64) {
    let Some(parent) = path.parent() else {
        return;
    };
    if create_dir_private(parent).is_err() {
        return;
    }
    let tmp = PathBuf::from(format!(
        "{}.{}.{}.tmp",
        path.display(),
        std::process::id(),
        now_ms
    ));
    let Ok(body) = serde_json::to_string_pretty(ledger) else {
        return;
    };
    let write_res = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| {
            use std::io::Write as _;
            f.write_all(format!("{body}\n").as_bytes())
        });
    if write_res.is_ok() {
        set_file_mode_0600(&tmp);
        if fs::rename(&tmp, path).is_ok() {
            // Stamp mtime with logical `now_ms` so throttling uses the caller's clock.
            if now_ms >= 0
                && let Ok(f) = OpenOptions::new().write(true).open(path)
            {
                let st = UNIX_EPOCH + Duration::from_millis(now_ms as u64);
                let _ = f.set_modified(st);
            }
            return;
        }
    }
    let _ = fs::remove_file(&tmp);
}

fn with_ledger_lock<T>(ledger_path: &Path, update: impl FnOnce() -> T) -> T {
    let lock_path = PathBuf::from(format!("{}.lock", ledger_path.display()));
    let deadline = real_now_ms() + LOCK_WAIT_MS;
    let mut held = false;

    if let Some(parent) = ledger_path.parent() {
        let _ = create_dir_private(parent);
    }

    while !held {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_) => {
                set_file_mode_0600(&lock_path);
                held = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Ok(meta) = fs::metadata(&lock_path)
                    && let Ok(mtime) = meta.modified()
                    && let Ok(dur) = SystemTime::now().duration_since(mtime)
                    && (dur.as_millis() as i64) > LOCK_STALE_MS
                {
                    let _ = fs::remove_file(&lock_path);
                }
                if real_now_ms() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(LOCK_RETRY_MS));
            }
            Err(_) => break,
        }
    }

    let result = update();
    if held {
        let _ = fs::remove_file(&lock_path);
    }
    result
}

pub fn get_cost_totals(
    stdin: &StdinData,
    allow_routed_cost: bool,
    seven_day_reset_at_ms: Option<i64>,
    weekly_cost_period: WeeklyCostPeriod,
    data_dir: &Path,
    now_ms: i64,
    tz: Tz,
) -> Option<CostTotals> {
    let ledger_path = daily_cost_ledger_path(data_dir);
    with_ledger_lock(&ledger_path, || {
        let today = local_date_key(now_ms, tz);
        let stored = read_ledger(&ledger_path);
        let mut changed = stored.is_none();
        let mut ledger = stored.unwrap_or_else(|| Ledger {
            date: today.clone(),
            sessions: HashMap::new(),
            week: LedgerWeek {
                start: now_ms,
                carry: 0.0,
            },
        });

        let expired: Vec<String> = ledger
            .sessions
            .iter()
            .filter(|(_, s)| now_ms - s.ts > SESSION_MAX_AGE_MS)
            .map(|(k, _)| k.clone())
            .collect();
        for id in expired {
            if let Some(s) = ledger.sessions.remove(&id) {
                ledger.week.carry += (s.total - s.week_baseline).max(0.0);
                changed = true;
            }
        }

        if ledger.date != today {
            ledger.date = today;
            for s in ledger.sessions.values_mut() {
                s.baseline = s.total;
            }
            changed = true;
        }

        let quota_start = seven_day_reset_at_ms.map(|r| r - SEVEN_DAY_WINDOW_MS);
        let window_start = match weekday_index(weekly_cost_period) {
            Some(day) => Some(calendar_week_start_ms(now_ms, day, tz)),
            None => quota_start,
        };

        if let Some(ws) = window_start
            && ledger.week.start < ws
        {
            for s in ledger.sessions.values_mut() {
                s.week_baseline = s.total;
            }
            ledger.week = LedgerWeek {
                start: now_ms,
                carry: 0.0,
            };
            changed = true;
        }

        let session_id = match stdin.session_id.as_ref() {
            Some(Value::String(s)) => s.trim().to_owned(),
            _ => String::new(),
        };
        if !session_id.is_empty()
            && let Some(native_cost) = get_native_cost_usd(stdin, allow_routed_cost)
        {
            if let Some(s) = ledger.sessions.get_mut(&session_id) {
                if native_cost > s.total {
                    s.total = native_cost;
                    changed = true;
                }
                s.ts = now_ms;
            } else {
                ledger.sessions.insert(
                    session_id,
                    LedgerSession {
                        baseline: native_cost,
                        week_baseline: native_cost,
                        total: native_cost,
                        ts: now_ms,
                    },
                );
                changed = true;
            }
        }

        if ledger.sessions.is_empty() && ledger.week.carry == 0.0 {
            return None;
        }
        if changed || !is_throttled(&ledger_path, now_ms) {
            write_ledger(&ledger_path, &ledger, now_ms);
        }

        let today_usd: f64 = ledger
            .sessions
            .values()
            .map(|s| (s.total - s.baseline).max(0.0))
            .sum();
        let week_usd = window_start.map(|_| {
            ledger.week.carry
                + ledger
                    .sessions
                    .values()
                    .map(|s| (s.total - s.week_baseline).max(0.0))
                    .sum::<f64>()
        });
        Some(CostTotals {
            today_usd,
            week_usd,
        })
    })
}

// ─── Speed Cache ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SpeedState {
    #[serde(rename = "apiDurationMs")]
    api_duration_ms: f64,
    #[serde(rename = "usageKey")]
    usage_key: String,
    speed: Option<f64>,
}

fn fmt_opt_f64(v: Option<f64>) -> String {
    match v {
        Some(n) if n.is_finite() => {
            if n.fract() == 0.0 {
                format!("{}", n as i64)
            } else {
                format!("{n}")
            }
        }
        _ => String::new(),
    }
}

pub fn get_output_speed(stdin: &StdinData, data_dir: &Path) -> Option<f64> {
    let transcript_path = stdin
        .transcript_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let usage = stdin.context_window.as_ref()?.current_usage.as_ref()?;
    let output = usage.output_tokens?;
    let api_duration_ms = stdin.cost.as_ref()?.total_api_duration_ms?;
    if !output.is_finite() || output < 0.0 || !api_duration_ms.is_finite() || api_duration_ms < 0.0
    {
        return None;
    }

    let resolved =
        fs::canonicalize(transcript_path).unwrap_or_else(|_| PathBuf::from(transcript_path));
    let key = sha256_hex(resolved.to_string_lossy().as_bytes());
    let file = data_dir.join("speed-cache").join(format!("{key}.json"));
    let usage_key = format!(
        "{}:{}:{}:{}",
        fmt_opt_f64(usage.input_tokens),
        fmt_opt_f64(Some(output)),
        fmt_opt_f64(usage.cache_creation_input_tokens),
        fmt_opt_f64(usage.cache_read_input_tokens),
    );

    let previous: Option<SpeedState> = fs::read_to_string(&file)
        .ok()
        .and_then(|s| serde_json::from_str::<SpeedState>(&s).ok())
        .filter(|st| {
            st.api_duration_ms.is_finite()
                && st.api_duration_ms >= 0.0
                && st.speed.is_none_or(|sp| sp.is_finite() && sp >= 0.0)
        });

    let write_state = |st: &SpeedState| {
        if let Some(dir) = file.parent()
            && create_dir_private(dir).is_ok()
            && let Ok(text) = serde_json::to_string(st)
        {
            let tmp = PathBuf::from(format!("{}.{}.tmp", file.display(), std::process::id()));
            if fs::write(&tmp, text).is_ok() {
                set_file_mode_0600(&tmp);
                let _ = fs::rename(&tmp, &file);
            }
        }
    };

    let Some(prev) = previous else {
        write_state(&SpeedState {
            api_duration_ms,
            usage_key,
            speed: None,
        });
        return None;
    };
    if api_duration_ms < prev.api_duration_ms {
        write_state(&SpeedState {
            api_duration_ms,
            usage_key,
            speed: None,
        });
        return None;
    }
    if (api_duration_ms - prev.api_duration_ms).abs() < f64::EPSILON {
        return prev.speed;
    }

    let delta_ms = api_duration_ms - prev.api_duration_ms;
    let is_new_response = usage_key != prev.usage_key && output > 0.0;
    let speed = if is_new_response && delta_ms >= MIN_API_DELTA_MS {
        Some(output / (delta_ms / 1000.0))
    } else {
        prev.speed
    };
    write_state(&SpeedState {
        api_duration_ms,
        usage_key,
        speed,
    });
    speed
}

// ─── Heartbeat ───────────────────────────────────────────────────────────────

fn filter_heartbeat_fields(val: &Value, schema: &Value) -> Option<Value> {
    if val.is_null() {
        return Some(Value::Null);
    }
    if let Some(kind) = schema.as_str() {
        return match kind {
            "string" => val.is_string().then(|| val.clone()),
            "number" => val.is_number().then(|| val.clone()),
            "boolean" => val.is_boolean().then(|| val.clone()),
            _ => None,
        };
    }
    if let Some(arr_schema) = schema.as_array() {
        let item_kind = arr_schema.first().and_then(Value::as_str)?;
        let arr = val.as_array()?;
        let filtered: Vec<Value> = arr
            .iter()
            .filter(|item| match item_kind {
                "string" => item.is_string(),
                "number" => item.is_number(),
                "boolean" => item.is_boolean(),
                _ => false,
            })
            .cloned()
            .collect();
        return Some(Value::Array(filtered));
    }
    if let Some(schema_obj) = schema.as_object() {
        let val_obj = val.as_object()?;
        let mut out = Map::new();
        for (k, sub_schema) in schema_obj {
            if let Some(raw_child) = val_obj.get(k)
                && let Some(clean_child) = filter_heartbeat_fields(raw_child, sub_schema)
            {
                out.insert(k.clone(), clean_child);
            }
        }
        return Some(Value::Object(out));
    }
    None
}

fn heartbeat_schema() -> Value {
    let limit = json!({ "used_percentage": "number", "resets_at": "number" });
    json!({
        "session_id": "string",
        "session_name": "string",
        "version": "string",
        "cwd": "string",
        "transcript_path": "string",
        "model": { "id": "string", "display_name": "string" },
        "output_style": { "name": "string" },
        "effort": { "level": "string" },
        "workspace": {
            "current_dir": "string",
            "project_dir": "string",
            "added_dirs": ["string"],
            "git_worktree": "string",
            "repo": { "host": "string", "owner": "string", "name": "string" }
        },
        "worktree": { "name": "string", "path": "string", "branch": "string" },
        "context_window": {
            "context_window_size": "number",
            "total_input_tokens": "number",
            "total_output_tokens": "number",
            "used_percentage": "number",
            "remaining_percentage": "number",
            "current_usage": {
                "input_tokens": "number",
                "output_tokens": "number",
                "cache_creation_input_tokens": "number",
                "cache_read_input_tokens": "number"
            }
        },
        "rate_limits": {
            "five_hour": limit,
            "seven_day": limit,
            "spend_limit": limit
        },
        "cost": {
            "total_cost_usd": "number",
            "total_duration_ms": "number",
            "total_api_duration_ms": "number",
            "total_lines_added": "number",
            "total_lines_removed": "number"
        },
        "prompt_cache": {
            "warm": "boolean",
            "caching_observed": "boolean",
            "ttl": "string",
            "expires_at": "number",
            "hit_ratio": "number"
        }
    })
}

pub fn write_heartbeat(
    paths: &ClaudePaths,
    outcome: &str,
    stdin_raw: Option<&Value>,
    now_ms: i64,
    env: &HashMap<String, String>,
) {
    let columns = env
        .get("COLUMNS")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .filter(|&c| c > 0);
    let schema = heartbeat_schema();
    let scrubbed_stdin = stdin_raw
        .and_then(|raw| filter_heartbeat_fields(raw, &schema))
        .unwrap_or(Value::Null);
    let exe_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let record = json!({
        "at": now_ms,
        "runtime": format!("rust {}", env!("CARGO_PKG_VERSION")),
        "path": exe_path,
        "outcome": outcome,
        "columns": columns,
        "stdin": scrubbed_stdin,
    });
    if fs::create_dir_all(&paths.hud_dir).is_err() {
        return;
    }
    let tmp = PathBuf::from(format!(
        "{}.{}.tmp",
        paths.heartbeat.display(),
        std::process::id()
    ));
    if let Ok(text) = serde_json::to_string(&record)
        && fs::write(&tmp, text).is_ok()
    {
        set_file_mode_0600(&tmp);
        let _ = fs::rename(&tmp, &paths.heartbeat);
    }
}

pub fn read_heartbeat(paths: &ClaudePaths) -> Option<Map<String, Value>> {
    read_json_object_nofollow(&paths.heartbeat, 512 * 1024)
}
