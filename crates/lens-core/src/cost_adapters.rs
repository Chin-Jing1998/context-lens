use crate::context::token_number;
use crate::usage::{measured_req, merge_requests, normalize_usage, uncached_input_req};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_hud_runtime::paths::{current_env_map, home_of};
use lens_types::{Client, CostSession, RequestUsage, TokenKey, sanitize_display_text};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostSourceFormat {
    OpenCode,
    ZCode,
    DeepSeek,
    Ledger,
}

#[derive(Debug, Clone)]
pub struct CostSource {
    pub tool: String,
    pub tool_name: String,
    pub format: CostSourceFormat,
    pub path: PathBuf,
}

fn clean_text(v: Option<&str>, max: usize) -> String {
    let Some(s) = v else {
        return String::new();
    };
    sanitize_display_text(s).chars().take(max).collect()
}

fn iso_from_value(v: Option<&Value>) -> String {
    let Some(val) = v else {
        return String::new();
    };
    if let Some(n) = val.as_i64() {
        return DateTime::<Utc>::from_timestamp_millis(n)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
    {
        return DateTime::<Utc>::from_timestamp_millis(f as i64)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
    }
    if let Some(s) = val.as_str() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return dt
                .with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        }
        if let Ok(ms) = s.trim().parse::<i64>() {
            return DateTime::<Utc>::from_timestamp_millis(ms)
                .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                .unwrap_or_default();
        }
    }
    String::new()
}

pub fn default_cost_sources() -> Vec<CostSource> {
    let env = current_env_map();
    let home = home_of(&env);
    let data = env
        .get("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".local").join("share"));

    vec![
        CostSource {
            tool: "opencode".to_owned(),
            tool_name: "OpenCode".to_owned(),
            format: CostSourceFormat::OpenCode,
            path: env
                .get("OPENCODE_DB")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| data.join("opencode").join("opencode.db")),
        },
        CostSource {
            tool: "mimocode".to_owned(),
            tool_name: "MiMo Code".to_owned(),
            format: CostSourceFormat::OpenCode,
            path: env
                .get("MIMOCODE_DB")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| data.join("mimocode").join("mimocode.db")),
        },
        CostSource {
            tool: "zcode".to_owned(),
            tool_name: "ZCode".to_owned(),
            format: CostSourceFormat::ZCode,
            path: env
                .get("ZCODE_DB")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".zcode").join("cli").join("db").join("db.sqlite")),
        },
        CostSource {
            tool: "deepseek".to_owned(),
            tool_name: "DeepSeek Harness".to_owned(),
            format: CostSourceFormat::DeepSeek,
            path: env
                .get("DSH_HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".dsh"))
                .join("sessions"),
        },
    ]
}

fn open_cost_sqlite(file: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(15_000))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")?;
    Ok(db)
}

fn sql_val_to_json(val: rusqlite::types::Value) -> Value {
    match val {
        rusqlite::types::Value::Null => Value::Null,
        rusqlite::types::Value::Integer(i) => json!(i),
        rusqlite::types::Value::Real(f) => json!(f),
        rusqlite::types::Value::Text(s) => Value::String(s),
        rusqlite::types::Value::Blob(_) => Value::Null,
    }
}

pub fn read_sqlite_costs(source: &CostSource) -> Result<Vec<CostSession>> {
    let db = open_cost_sqlite(&source.path)?;
    let mut sessions_order: Vec<String> = Vec::new();
    let mut result: HashMap<String, CostSession> = HashMap::new();
    let mut created: HashMap<String, Option<u64>> = HashMap::new();

    if source.format == CostSourceFormat::ZCode {
        let mut stmt = db.prepare("SELECT id, title, parent_id FROM session")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0).unwrap_or_default(),
                r.get::<_, Option<String>>(1).ok().flatten(),
                r.get::<_, Option<String>>(2).ok().flatten(),
            ))
        })?;
        for (sid, title, parent_id) in rows.flatten() {
            let pid = clean_text(parent_id.as_deref(), 200);
            let t = clean_text(title.as_deref(), 200);
            sessions_order.push(sid.clone());
            result.insert(
                sid.clone(),
                CostSession {
                    tool: source.tool.clone(),
                    tool_name: source.tool_name.clone(),
                    id: clean_text(Some(&sid), 200),
                    title: (!t.is_empty()).then_some(t),
                    parent_id: (!pid.is_empty()).then_some(pid),
                    requests: Vec::new(),
                    complete: true,
                    excluded_request_ids: None,
                },
            );
            created.insert(sid, None);
        }

        let mut ustmt = db.prepare(
            "SELECT id, session_id, model_id, started_at, input_tokens, output_tokens, \
             reasoning_tokens, cache_creation_input_tokens, cache_read_input_tokens \
             FROM model_usage \
             WHERE input_tokens + output_tokens + cache_read_input_tokens + cache_creation_input_tokens > 0",
        )?;
        let urows = ustmt.query_map([], |r| {
            Ok((
                r.get::<_, rusqlite::types::Value>(0)?,
                r.get::<_, String>(1).unwrap_or_default(),
                r.get::<_, Option<String>>(2).ok().flatten(),
                r.get::<_, rusqlite::types::Value>(3)?,
                r.get::<_, rusqlite::types::Value>(4)?,
                r.get::<_, rusqlite::types::Value>(5)?,
                r.get::<_, rusqlite::types::Value>(6)?,
                r.get::<_, rusqlite::types::Value>(7)?,
                r.get::<_, rusqlite::types::Value>(8)?,
            ))
        })?;
        for row in urows.flatten() {
            let (id_v, sid, model_id, started_at, inp, out, reas, cw, cr) = row;
            let Some(session) = result.get_mut(&sid) else {
                continue;
            };
            let id_str = match id_v {
                rusqlite::types::Value::Text(s) => s,
                rusqlite::types::Value::Integer(i) => i.to_string(),
                _ => String::new(),
            };
            let mut raw = Map::new();
            raw.insert("input_tokens".to_owned(), sql_val_to_json(inp));
            raw.insert("output_tokens".to_owned(), sql_val_to_json(out));
            raw.insert("cache_read_input_tokens".to_owned(), sql_val_to_json(cr));
            raw.insert(
                "cache_creation_input_tokens".to_owned(),
                sql_val_to_json(cw),
            );
            raw.insert("reasoning_output_tokens".to_owned(), sql_val_to_json(reas));
            let started_json = sql_val_to_json(started_at);
            let at_str = iso_from_value(Some(&started_json));
            let mut usage = normalize_usage(
                Client::Claude,
                &raw,
                format!("{}:{}", source.tool, clean_text(Some(&id_str), 200)),
                clean_text(model_id.as_deref(), 200),
                at_str,
            );
            if usage.input.saturating_add(usage.output) == 0 {
                continue;
            }
            usage.timestamp_known = Some(!usage.at.is_empty());
            session.requests.push(usage);
        }
    } else {
        let mut stmt = db.prepare("SELECT id, title, parent_id, time_created FROM session")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0).unwrap_or_default(),
                r.get::<_, Option<String>>(1).ok().flatten(),
                r.get::<_, Option<String>>(2).ok().flatten(),
                r.get::<_, rusqlite::types::Value>(3)?,
            ))
        })?;
        for (sid, title, parent_id, tc) in rows.flatten() {
            let pid = clean_text(parent_id.as_deref(), 200);
            let t = clean_text(title.as_deref(), 200);
            let tc_json = sql_val_to_json(tc);
            sessions_order.push(sid.clone());
            result.insert(
                sid.clone(),
                CostSession {
                    tool: source.tool.clone(),
                    tool_name: source.tool_name.clone(),
                    id: clean_text(Some(&sid), 200),
                    title: (!t.is_empty()).then_some(t),
                    parent_id: (!pid.is_empty()).then_some(pid),
                    requests: Vec::new(),
                    complete: true,
                    excluded_request_ids: None,
                },
            );
            created.insert(sid, token_number(Some(&tc_json)));
        }

        let mut mstmt = db.prepare(
            "SELECT id, session_id, time_created, \
             json_extract(data, '$.modelID') AS model, \
             json_extract(data, '$.tokens') AS tokens, \
             json_extract(data, '$.time.created') AS created \
             FROM message \
             WHERE json_valid(data) AND json_extract(data, '$.role') = 'assistant'",
        )?;
        let mrows = mstmt.query_map([], |r| {
            Ok((
                r.get::<_, rusqlite::types::Value>(0)?,
                r.get::<_, String>(1).unwrap_or_default(),
                r.get::<_, rusqlite::types::Value>(2)?,
                r.get::<_, Option<String>>(3).ok().flatten(),
                r.get::<_, rusqlite::types::Value>(4)?,
                r.get::<_, rusqlite::types::Value>(5)?,
            ))
        })?;
        for row in mrows.flatten() {
            let (id_v, sid, time_created, model, tokens_v, msg_created) = row;
            let Some(session) = result.get_mut(&sid) else {
                continue;
            };
            let id_str = match id_v {
                rusqlite::types::Value::Text(s) => s,
                rusqlite::types::Value::Integer(i) => i.to_string(),
                _ => String::new(),
            };
            let tokens_json = match tokens_v {
                rusqlite::types::Value::Text(s) => {
                    serde_json::from_str::<Value>(&s).unwrap_or(Value::Null)
                }
                other => sql_val_to_json(other),
            };
            let tokens = tokens_json.as_object().cloned().unwrap_or_default();
            let cache = tokens
                .get("cache")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let out_tok = token_number(tokens.get("output"));
            let reas_tok = token_number(tokens.get("reasoning"));
            let total_out = out_tok.unwrap_or(0).saturating_add(reas_tok.unwrap_or(0));

            let mut raw = Map::new();
            if let Some(inp) = tokens.get("input") {
                raw.insert("input_tokens".to_owned(), inp.clone());
            }
            raw.insert("output_tokens".to_owned(), json!(total_out));
            if let Some(cr) = cache.get("read") {
                raw.insert("cache_read_input_tokens".to_owned(), cr.clone());
            }
            if let Some(cw) = cache.get("write") {
                raw.insert("cache_creation_input_tokens".to_owned(), cw.clone());
            }
            if let Some(reas) = tokens.get("reasoning") {
                raw.insert("reasoning_output_tokens".to_owned(), reas.clone());
            }
            let created_val = match msg_created {
                rusqlite::types::Value::Null => sql_val_to_json(time_created),
                other => sql_val_to_json(other),
            };
            let at_str = iso_from_value(Some(&created_val));
            let mut usage = normalize_usage(
                Client::Claude,
                &raw,
                format!("{}:{}", source.tool, clean_text(Some(&id_str), 200)),
                clean_text(model.as_deref(), 200),
                at_str,
            );
            usage.complete = usage.complete && out_tok.is_some();
            if usage.input.saturating_add(usage.output) == 0 {
                continue;
            }
            if source.format == CostSourceFormat::OpenCode
                && let Some(Some(session_created)) = created.get(&sid)
                && *session_created > 0
                && !usage.at.is_empty()
                && let Ok(dt) = DateTime::parse_from_rfc3339(&usage.at)
                && dt.timestamp_millis() < *session_created as i64
            {
                session
                    .excluded_request_ids
                    .get_or_insert_with(Vec::new)
                    .push(usage.id);
                continue;
            }
            usage.timestamp_known = Some(!usage.at.is_empty());
            session.requests.push(usage);
        }
    }

    Ok(sessions_order
        .into_iter()
        .filter_map(|id| result.remove(&id))
        .collect())
}

pub fn walk_cost_files(root: &Path, suffix: &Regex, depth: usize) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    walk_recursive(root, suffix, depth, &mut out)?;
    Ok(out)
}

fn walk_recursive(dir: &Path, suffix: &Regex, left: usize, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for item in entries {
        let entry = item?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if matches!(name_str, "node_modules" | ".git" | "cache" | "log" | "logs") {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            if left > 0 {
                walk_recursive(&path, suffix, left - 1, out)?;
            }
        } else if ft.is_file() && suffix.is_match(name_str) {
            out.push(path);
        }
    }
    Ok(())
}

fn valid_str(v: Option<&Value>, limit: usize) -> Option<&str> {
    let s = v?.as_str()?;
    (!s.is_empty() && s.chars().count() <= limit && !s.chars().any(|c| (c as u32) < 0x20))
        .then_some(s)
}

fn parse_token_key(s: &str) -> Option<TokenKey> {
    match s {
        "input" => Some(TokenKey::Input),
        "output" => Some(TokenKey::Output),
        "cacheRead" => Some(TokenKey::CacheRead),
        "cacheWrite" => Some(TokenKey::CacheWrite),
        "cacheWrite5m" => Some(TokenKey::CacheWrite5m),
        "cacheWrite1h" => Some(TokenKey::CacheWrite1h),
        "reasoning" => Some(TokenKey::Reasoning),
        _ => None,
    }
}

pub fn validate_cost_session(value: &Value) -> Result<CostSession> {
    let Some(v) = value.as_object() else {
        bail!("Invalid cost session");
    };
    let Some(tool) = valid_str(v.get("tool"), 80) else {
        bail!("Invalid cost session");
    };
    let Some(tool_name) = valid_str(v.get("toolName"), 100) else {
        bail!("Invalid cost session");
    };
    let Some(id) = valid_str(v.get("id"), 200) else {
        bail!("Invalid cost session");
    };
    let Some(raw_reqs) = v.get("requests").and_then(Value::as_array) else {
        bail!("Invalid cost session");
    };
    if raw_reqs.len() > 100_000 {
        bail!("Invalid cost session");
    }

    let mut requests = Vec::with_capacity(raw_reqs.len());
    for entry in raw_reqs {
        let Some(r) = entry.as_object() else {
            bail!("Invalid request");
        };
        let Some(rid) = valid_str(r.get("id"), 300) else {
            bail!("Invalid request");
        };
        let Some(model) = r.get("model").and_then(Value::as_str) else {
            bail!("Invalid request");
        };
        if model.chars().count() > 200 {
            bail!("Invalid request");
        }
        let Some(at_raw) = r.get("at").and_then(Value::as_str) else {
            bail!("Invalid request");
        };
        let at_iso = if at_raw.is_empty() {
            String::new()
        } else {
            let Ok(dt) = DateTime::parse_from_rfc3339(at_raw) else {
                bail!("Invalid request");
            };
            dt.with_timezone(&Utc)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        };
        let Some(complete) = r.get("complete").and_then(Value::as_bool) else {
            bail!("Invalid request");
        };

        let get_tok = |name: &str| -> Result<u64> {
            token_number(r.get(name)).ok_or_else(|| anyhow::anyhow!("Invalid token count"))
        };
        let input = get_tok("input")?;
        let output = get_tok("output")?;
        let cache_read = get_tok("cacheRead")?;
        let cache_write = get_tok("cacheWrite")?;
        let cache_write_5m = get_tok("cacheWrite5m")?;
        let cache_write_1h = get_tok("cacheWrite1h")?;
        let reasoning = get_tok("reasoning")?;

        let missing_tokens = match r.get("missingTokens") {
            None => None,
            Some(mv) => {
                let Some(arr) = mv.as_array() else {
                    bail!("Invalid token coverage");
                };
                if arr.len() > TokenKey::ALL.len() {
                    bail!("Invalid token coverage");
                }
                let mut seen = HashSet::new();
                let mut parsed = Vec::new();
                for item in arr {
                    let Some(k) = item.as_str().and_then(parse_token_key) else {
                        bail!("Invalid token coverage");
                    };
                    if seen.insert(k) {
                        parsed.push(k);
                    }
                }
                Some(parsed)
            }
        };

        let mut row = RequestUsage {
            id: rid.to_owned(),
            model: model.to_owned(),
            at: at_iso,
            complete,
            input,
            output,
            cache_read,
            cache_write,
            cache_write_5m,
            cache_write_1h,
            reasoning,
            missing_tokens,
            uncached_input: None,
            timestamp_known: Some(
                r.get("timestampKnown").and_then(Value::as_bool) != Some(false)
                    && !at_raw.is_empty(),
            ),
            service_tier: valid_str(r.get("serviceTier"), 80).map(ToOwned::to_owned),
        };

        if (measured_req(&row, TokenKey::Input)
            && row.cache_read.saturating_add(row.cache_write) > row.input)
            || (measured_req(&row, TokenKey::CacheWrite)
                && row.cache_write_5m.saturating_add(row.cache_write_1h) > row.cache_write)
        {
            bail!("Invalid token buckets");
        }

        if let Some(uv) = r.get("uncachedInput") {
            let Some(u) = token_number(Some(uv)) else {
                bail!("Invalid uncached token count");
            };
            row.uncached_input = Some(u);
        }
        if let Some(u) = uncached_input_req(&row) {
            row.uncached_input = Some(u);
        }
        requests.push(row);
    }

    let mut excluded_request_ids: Option<Vec<String>> = None;
    let mut excluded_set: HashSet<String> = HashSet::new();
    if let Some(ev) = v.get("excludedRequestIds") {
        let Some(arr) = ev.as_array() else {
            bail!("Invalid excluded request IDs");
        };
        if arr.len() > 100_000 {
            bail!("Invalid excluded request IDs");
        }
        let mut dedup = Vec::new();
        for item in arr {
            let Some(eid) = valid_str(Some(item), 300) else {
                bail!("Invalid excluded request IDs");
            };
            if excluded_set.insert(eid.to_owned()) {
                dedup.push(eid.to_owned());
            }
        }
        if !dedup.is_empty() {
            excluded_request_ids = Some(dedup);
        }
    }

    let title_clean = clean_text(v.get("title").and_then(Value::as_str), 200);
    let merged_requests: Vec<RequestUsage> = merge_requests(&requests)
        .into_iter()
        .filter(|r| !excluded_set.contains(&r.id))
        .collect();

    Ok(CostSession {
        tool: tool.to_owned(),
        tool_name: clean_text(Some(tool_name), 100),
        id: id.to_owned(),
        title: (!title_clean.is_empty()).then_some(title_clean),
        parent_id: valid_str(v.get("parentId"), 200).map(ToOwned::to_owned),
        complete: v.get("complete").and_then(Value::as_bool) == Some(true),
        excluded_request_ids,
        requests: merged_requests,
    })
}
