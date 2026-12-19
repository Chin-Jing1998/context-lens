use crate::context::token_number;
use crate::cost_adapters::CostSource;
use crate::usage::normalize_usage;
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_types::{Client, CostSession, RequestUsage, sanitize_display_text};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static RE_DSH_LOG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^session(?:\.v([1-9]\d*))?\.jsonl(?:\.zstd)?$").unwrap_or_else(|_| unreachable!())
});

fn clean_text(v: Option<&Value>) -> String {
    let Some(s) = v.and_then(Value::as_str) else {
        return String::new();
    };
    sanitize_display_text(s).chars().take(200).collect()
}

pub fn current_deepseek_logs(files: &[PathBuf]) -> Vec<PathBuf> {
    let mut current: HashMap<PathBuf, (PathBuf, u64)> = HashMap::new();
    let mut other: Vec<PathBuf> = Vec::new();
    for file in files {
        let base = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let Some(caps) = RE_DSH_LOG.captures(base) else {
            other.push(file.clone());
            continue;
        };
        let version = caps
            .get(1)
            .and_then(|m| m.as_str().parse::<u64>().ok())
            .unwrap_or(0);
        let dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        let replace = match current.get(&dir) {
            None => true,
            Some((old_file, old_ver)) => {
                version > *old_ver
                    || (version == *old_ver
                        && old_file.extension().and_then(|e| e.to_str()) == Some("zstd")
                        && file.extension().and_then(|e| e.to_str()) != Some("zstd"))
            }
        };
        if replace {
            current.insert(dir, (file.clone(), version));
        }
    }
    let mut out: Vec<PathBuf> = current.into_values().map(|(f, _)| f).collect();
    out.extend(other);
    out.sort();
    out
}

pub fn read_deepseek_costs(file: &Path, source: &CostSource) -> Result<Vec<CostSession>> {
    let raw = File::open(file)?;
    let is_zstd = file.extension().and_then(|e| e.to_str()) == Some("zstd");
    let reader: Box<dyn BufRead> = if is_zstd {
        let dec = zstd::stream::read::Decoder::new(raw)?;
        Box::new(BufReader::new(dec))
    } else {
        Box::new(BufReader::new(raw))
    };
    read_deepseek_reader(reader, source)
}

fn read_deepseek_reader<R: BufRead>(
    mut reader: R,
    source: &CostSource,
) -> Result<Vec<CostSession>> {
    let mut session: Option<CostSession> = None;
    let mut seeded = false;
    let mut model = String::new();
    let mut complete = true;
    let mut size: usize = 0;
    let mut attempts: HashMap<String, u64> = HashMap::new();
    let mut requests_order: Vec<String> = Vec::new();
    let mut requests: HashMap<String, RequestUsage> = HashMap::new();

    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        size = size.saturating_add(trimmed.len());
        if size > 512 * 1024 * 1024 || trimmed.len() > 8_000_000 {
            bail!("Harness usage log exceeds limit");
        }
        if trimmed.trim().is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            complete = false;
            continue;
        };
        let Some(event) = val.as_object() else {
            complete = false;
            continue;
        };
        let data = event
            .get("data")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let etype = event.get("type").and_then(Value::as_str).unwrap_or("");

        if session.is_none() {
            let ver = event.get("version").and_then(Value::as_u64);
            let sid = clean_text(event.get("id"));
            if etype != "session" || !matches!(ver, Some(2..=4)) || sid.is_empty() {
                bail!("Unsupported Harness session format");
            }
            let pid = clean_text(event.get("parentSession"));
            session = Some(CostSession {
                tool: source.tool.clone(),
                tool_name: source.tool_name.clone(),
                id: sid,
                title: None,
                parent_id: (!pid.is_empty()).then_some(pid),
                requests: Vec::new(),
                complete: true,
                excluded_request_ids: None,
            });
            seeded = event.get("isSeeded").and_then(Value::as_bool) == Some(true);
            continue;
        }

        let Some(ref mut sess) = session else {
            continue;
        };

        if etype == "session/end-seed"
            && data.get("inherited").and_then(Value::as_bool) == Some(true)
        {
            seeded = false;
            continue;
        }
        if etype == "session/title" {
            let t = clean_text(data.get("title"));
            if !t.is_empty() {
                sess.title = Some(t);
            }
        }
        if etype == "request/context" {
            model = clean_text(data.get("model"));
        }
        if seeded {
            continue;
        }

        let turn_num = data.get("turn").and_then(Value::as_i64);
        let step_num = data.get("step").and_then(Value::as_i64);
        let slot = format!(
            "{}:{}",
            data.get("turn").map(Value::to_string).unwrap_or_default(),
            data.get("step").map(Value::to_string).unwrap_or_default()
        );
        if etype == "llm/retry-started" {
            *attempts.entry(slot).or_insert(0) += 1;
            continue;
        }
        if !matches!(etype, "assistant/message" | "assistant/attempt") {
            continue;
        }
        if turn_num.is_none() || step_num.is_none() {
            complete = false;
            continue;
        }
        let stream = data
            .get("stream")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let sample_usage = stream.iter().rev().find_map(|c| {
            let obj = c.as_object()?;
            let inner = if obj.get("type").and_then(Value::as_str) == Some("chunk") {
                obj.get("chunk").and_then(Value::as_object)?
            } else {
                obj
            };
            (inner.get("type").and_then(Value::as_str) == Some("usage"))
                .then(|| inner.get("usage").and_then(Value::as_object).cloned())
                .flatten()
        });
        let usage = data
            .get("usage")
            .and_then(Value::as_object)
            .cloned()
            .or(sample_usage)
            .unwrap_or_default();
        if usage.is_empty() {
            continue;
        }

        let attempt_idx = attempts.get(&slot).copied().unwrap_or(0);
        let id = format!("{}:{}:{slot}:{attempt_idx}", source.tool, sess.id);
        let src_model = {
            let m = clean_text(
                data.get("message")
                    .and_then(Value::as_object)
                    .and_then(|m| m.get("source"))
                    .and_then(Value::as_object)
                    .and_then(|s| s.get("model")),
            );
            if !m.is_empty() { m } else { model.clone() }
        };

        let start_time = stream.iter().find_map(|c| {
            let obj = c.as_object()?;
            token_number(obj.get("time").or_else(|| obj.get("time0")))
        });
        let time_ms = start_time
            .map(|t| t as i64)
            .or_else(|| event.get("time").and_then(Value::as_i64));
        let at = time_ms
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();

        let mut raw_u = Map::new();
        if let Some(v) = usage.get("inputTokens") {
            raw_u.insert("input_tokens".to_owned(), v.clone());
        }
        if let Some(v) = usage.get("outputTokens") {
            raw_u.insert("output_tokens".to_owned(), v.clone());
        }
        raw_u.insert(
            "cache_read_input_tokens".to_owned(),
            usage.get("cacheReadTokens").cloned().unwrap_or(json!(0)),
        );
        raw_u.insert(
            "cache_creation_input_tokens".to_owned(),
            usage.get("cacheWriteTokens").cloned().unwrap_or(json!(0)),
        );
        if let Some(v) = usage.get("reasoningTokens") {
            raw_u.insert("reasoning_output_tokens".to_owned(), v.clone());
        }

        let mut row = normalize_usage(Client::Claude, &raw_u, id.clone(), src_model, at.clone());
        row.timestamp_known = Some(!at.is_empty());

        if let Some(prev) = requests.get(&id) {
            if prev.timestamp_known == Some(true) && (at.is_empty() || prev.at < at) {
                row.at = prev.at.clone();
                row.timestamp_known = Some(true);
            }
        } else {
            requests_order.push(id.clone());
        }
        requests.insert(id, row);
    }

    let Some(mut sess) = session else {
        return Ok(Vec::new());
    };
    sess.requests = requests_order
        .into_iter()
        .filter_map(|id| requests.remove(&id))
        .collect();
    sess.complete = complete && !seeded;
    Ok(vec![sess])
}

#[allow(dead_code)]
fn _ensure_read_trait_import<R: Read>(_: &R) {}
