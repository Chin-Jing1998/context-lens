use crate::context::{percentage_number, token_number};
use chrono::{DateTime, Utc};
use lens_types::{QuotaLimit, display_label};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

const FIVE_HOURS: u64 = 300;
const SEVEN_DAYS: u64 = 10_080;

static RE_AGY_BUCKET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*)-(5h|weekly)$").unwrap_or_else(|_| unreachable!()));

fn iso_time_ms(ms: i64) -> Option<String> {
    if ms <= 0 || ms > 8_640_000_000_000_000 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

fn epoch_seconds(val: Option<&Value>) -> Option<String> {
    let s = val?.as_f64()?;
    if !s.is_finite() {
        return None;
    }
    iso_time_ms((s * 1000.0) as i64)
}

pub fn codex_quota(value: Option<&Value>) -> Option<(String, Vec<QuotaLimit>)> {
    let data = value?.as_object()?;
    if !data.contains_key("primary") && !data.contains_key("secondary") {
        return None;
    }
    let id = {
        let s = display_label(data.get("limit_id").and_then(Value::as_str), 80, "");
        if s.is_empty() { "codex".to_owned() } else { s }
    };
    let name = {
        let s = display_label(data.get("limit_name").and_then(Value::as_str), 100, "");
        if s.is_empty() {
            if id == "codex" {
                "Codex".to_owned()
            } else {
                id.clone()
            }
        } else {
            s
        }
    };
    let mut limits = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(win) = data.get(key).and_then(Value::as_object) else {
            continue;
        };
        let Some(used) = percentage_number(win.get("used_percent")) else {
            continue;
        };
        let window_minutes = token_number(win.get("window_minutes")).filter(|&m| m > 0);
        let label = if window_minutes.is_some() {
            name.clone()
        } else {
            format!(
                "{name} · {}",
                if key == "primary" {
                    "主额度"
                } else {
                    "次额度"
                }
            )
        };
        limits.push(QuotaLimit {
            id: format!("{id}:{key}"),
            name: label,
            window_minutes,
            reset_at: epoch_seconds(win.get("resets_at")),
            remaining_percent: Some(100.0 - used),
            remaining_amount: None,
        });
    }
    Some((id, limits))
}

pub fn claude_quota(value: Option<&Value>) -> Vec<QuotaLimit> {
    let Some(data) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut limits = Vec::new();
    for (id, window_minutes) in [("five_hour", FIVE_HOURS), ("seven_day", SEVEN_DAYS)] {
        let Some(win) = data.get(id).and_then(Value::as_object) else {
            continue;
        };
        if let Some(used) = percentage_number(win.get("used_percentage")) {
            limits.push(QuotaLimit {
                id: id.to_owned(),
                name: "Claude Code".to_owned(),
                window_minutes: Some(window_minutes),
                reset_at: epoch_seconds(win.get("resets_at")),
                remaining_percent: Some(100.0 - used),
                remaining_amount: None,
            });
        }
    }
    limits
}

pub fn agy_quota(value: Option<&Value>, now_ms: i64) -> Vec<QuotaLimit> {
    let Some(map) = value.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut limits = Vec::new();
    for (bucket, raw) in map.iter().take(32) {
        let id = display_label(Some(bucket), 100, "");
        let Some(data) = raw.as_object() else {
            continue;
        };
        if id.is_empty() || data.get("disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let (group, win_str) = match RE_AGY_BUCKET.captures(&id) {
            Some(c) => (
                c.get(1).map(|m| m.as_str()).unwrap_or(""),
                c.get(2).map(|m| m.as_str()).unwrap_or(""),
            ),
            None => ("", ""),
        };
        let window_minutes = match win_str {
            "5h" => Some(FIVE_HOURS),
            "weekly" => Some(SEVEN_DAYS),
            _ => None,
        };
        let name = match group {
            "gemini" => "Gemini".to_owned(),
            "gemini-flash" => "Gemini Flash".to_owned(),
            "gemini-pro" => "Gemini Pro".to_owned(),
            "3p" => "Claude / GPT".to_owned(),
            "" => id.clone(),
            other => other.to_owned(),
        };
        let delay = token_number(data.get("reset_in_seconds"));
        let reset_at = data
            .get("reset_time")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .and_then(|dt| iso_time_ms(dt.timestamp_millis()))
            .or_else(|| delay.and_then(|d| iso_time_ms(now_ms + (d as i64) * 1000)));

        if let Some(fraction) = data.get("remaining_fraction").and_then(Value::as_f64)
            && (0.0..=1.0).contains(&fraction)
        {
            limits.push(QuotaLimit {
                id,
                name,
                window_minutes,
                reset_at,
                remaining_percent: Some(fraction * 100.0),
                remaining_amount: None,
            });
        } else if let Some(amount) = data.get("remaining_amount").and_then(Value::as_f64)
            && amount.is_finite()
            && amount >= 0.0
        {
            limits.push(QuotaLimit {
                id,
                name,
                window_minutes,
                reset_at,
                remaining_percent: None,
                remaining_amount: Some(amount),
            });
        }
    }
    limits.sort_by(|a, b| {
        a.name.cmp(&b.name).then_with(|| {
            a.window_minutes
                .unwrap_or(0)
                .cmp(&b.window_minutes.unwrap_or(0))
        })
    });
    limits
}

pub fn current_quota(limits: Option<&[QuotaLimit]>, now_ms: i64) -> Option<Vec<QuotaLimit>> {
    let list = limits?;
    let current: Vec<QuotaLimit> = list
        .iter()
        .filter(|limit| {
            let not_expired = match limit.reset_at.as_deref() {
                None => true,
                Some(s) => DateTime::parse_from_rfc3339(s)
                    .ok()
                    .is_some_and(|dt| dt.timestamp_millis() > now_ms),
            };
            let valid_reading = match (limit.remaining_percent, limit.remaining_amount) {
                (Some(p), _) => p.is_finite() && (0.0..=100.0).contains(&p),
                (None, Some(a)) => a.is_finite() && a >= 0.0,
                (None, None) => false,
            };
            not_expired && valid_reading
        })
        .cloned()
        .collect();
    (!current.is_empty()).then_some(current)
}
