use crate::pricing::read_official_prices;
use crate::reader::ParsedSession;
use crate::sessions::{SessionFile, session_key_info};
use crate::timing::session_timing;
use crate::usage::{estimate_cost, req_token, sum_requests, totals_token, uncached_input_req};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_types::{DetailSection, LensConfig, RequestUsage, SessionDetailsResponse, TokenKey};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default)]
pub struct DetailQuery {
    pub section: Option<String>,
    pub scope: Option<String>,
    pub page: Option<u64>,
    pub page_size: Option<u64>,
    pub status: Option<String>,
    pub kind: Option<String>,
    pub sort: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ValidatedDetailQuery {
    pub section: DetailSection,
    pub scope: String,
    pub page: u64,
    pub page_size: u64,
    pub sort: String,
}

#[derive(Debug, Clone)]
pub struct DetailSource {
    pub file: SessionFile,
    pub parsed: ParsedSession,
}

pub fn validate_detail_query(query: &DetailQuery) -> Result<ValidatedDetailQuery> {
    let section_str = query.section.as_deref().unwrap_or("requests");
    let scope = query.scope.as_deref().unwrap_or("all");
    let page = query.page.unwrap_or(1);
    let page_size = query.page_size.unwrap_or(20);
    let sort = query.sort.as_deref().unwrap_or("newest");

    let Some(section) = DetailSection::parse(section_str) else {
        bail!("Invalid detail query");
    };
    if !matches!(scope, "main" | "agents" | "all")
        || !(1..=1_000_000).contains(&page)
        || !(1..=100).contains(&page_size)
        || !matches!(sort, "newest" | "oldest" | "duration" | "cost")
        || (sort == "cost" && section != DetailSection::Requests)
        || (sort == "duration"
            && !matches!(
                section,
                DetailSection::Activity | DetailSection::Hooks | DetailSection::Compactions
            ))
    {
        bail!("Invalid detail query");
    }
    if let Some(ref kind) = query.kind
        && (section != DetailSection::Activity
            || !matches!(kind.as_str(), "commands" | "skills" | "mcp"))
    {
        bail!("Invalid detail query");
    }
    if let Some(ref status) = query.status
        && (!matches!(
            section,
            DetailSection::Activity
                | DetailSection::Hooks
                | DetailSection::Files
                | DetailSection::Tasks
                | DetailSection::Agents
        ) || !matches!(
            status.as_str(),
            "succeeded"
                | "failed"
                | "rejected"
                | "running"
                | "unknown"
                | "pending"
                | "in_progress"
                | "completed"
        ))
    {
        bail!("Invalid detail query");
    }

    Ok(ValidatedDetailQuery {
        section,
        scope: scope.to_owned(),
        page,
        page_size,
        sort: sort.to_owned(),
    })
}

fn to_row_map(val: Value, session_id: &str, scope: &str, at: Option<String>) -> Map<String, Value> {
    let mut map = match val {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    map.insert("sessionId".to_owned(), Value::String(session_id.to_owned()));
    map.insert("scope".to_owned(), Value::String(scope.to_owned()));
    map.insert(
        "at".to_owned(),
        at.map(Value::String).unwrap_or(Value::Null),
    );
    map
}

pub fn build_session_details(
    key: &str,
    sources: &[DetailSource],
    prices: &LensConfig,
    query: &DetailQuery,
    unavailable: Vec<String>,
) -> Result<SessionDetailsResponse> {
    let validated = validate_detail_query(query)?;
    let section = validated.section;
    let scope = validated.scope;
    let requested_page = validated.page;
    let page_size = validated.page_size;
    let sort = validated.sort;

    let now_ms = Utc::now().timestamp_millis();
    let catalog = read_official_prices();

    let mut owners: HashSet<String> = HashSet::new();
    let mut own_requests: HashMap<String, Vec<RequestUsage>> = HashMap::new();
    for source in sources {
        let own: Vec<RequestUsage> = source
            .parsed
            .requests
            .iter()
            .filter(|r| !owners.contains(&r.id))
            .cloned()
            .collect();
        for r in &own {
            owners.insert(r.id.clone());
        }
        own_requests.insert(source.file.info.id.clone(), own);
    }

    let request_coverage = |source: &DetailSource| -> bool {
        let own = own_requests
            .get(&source.file.info.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let sum = sum_requests(own, source.parsed.complete);
        let exceeds = own.len() == source.parsed.requests.len()
            && source.parsed.cumulative.as_ref().is_some_and(|cum| {
                TokenKey::ALL
                    .iter()
                    .any(|&k| req_token(cum, k) > totals_token(&sum, k))
            });
        sum.complete && !exceeds
    };

    let selected_indices: Vec<usize> = (0..sources.len())
        .filter(|&i| scope == "all" || (scope == "main") == (i == 0))
        .collect();
    let selected_set: HashSet<usize> = selected_indices.iter().copied().collect();

    let mut complete = unavailable.is_empty();
    let support = matches!(section, DetailSection::Requests | DetailSection::Activity)
        || (section == DetailSection::Agents && sources.len() > 1)
        || sources.iter().any(|s| s.parsed.details.is_some());

    let mut linked_agents: HashSet<String> = HashSet::new();
    let mut rows: Vec<Map<String, Value>> = Vec::new();

    for &idx in &selected_indices {
        let source = &sources[idx];
        let file = &source.file;
        let parsed = &source.parsed;
        let scope_name = if idx == 0 { "main" } else { "agent" };

        match section {
            DetailSection::Requests => {
                complete = complete && request_coverage(source);
                if let Some(reqs) = own_requests.get(&file.info.id) {
                    for row in reqs {
                        let cost = estimate_cost(
                            std::slice::from_ref(row),
                            prices,
                            row.complete,
                            Some(&catalog),
                        );
                        let at = if row.timestamp_known == Some(false)
                            || DateTime::parse_from_rfc3339(&row.at).is_err()
                        {
                            None
                        } else {
                            Some(row.at.clone())
                        };
                        let mut val = serde_json::to_value(row).unwrap_or(Value::Null);
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert(
                                "uncachedInput".to_owned(),
                                uncached_input_req(row)
                                    .map(|u| json!(u))
                                    .unwrap_or(Value::Null),
                            );
                            obj.insert(
                                "cost".to_owned(),
                                serde_json::to_value(&cost).unwrap_or(Value::Null),
                            );
                        }
                        rows.push(to_row_map(val, &file.info.id, scope_name, at));
                    }
                }
            }
            DetailSection::Activity => {
                complete = complete && parsed.activity.as_ref().is_some_and(|a| a.complete);
                if let Some(ref act) = parsed.activity {
                    for call in &act.calls {
                        let val = serde_json::to_value(call).unwrap_or(Value::Null);
                        rows.push(to_row_map(val, &file.info.id, scope_name, call.at.clone()));
                    }
                }
            }
            DetailSection::Compactions => {
                complete = complete && parsed.details.as_ref().is_some_and(|d| d.complete);
                if let Some(ref det) = parsed.details {
                    for item in &det.compactions {
                        let val = serde_json::to_value(item).unwrap_or(Value::Null);
                        rows.push(to_row_map(val, &file.info.id, scope_name, item.at.clone()));
                    }
                }
            }
            DetailSection::Hooks => {
                complete = complete && parsed.details.as_ref().is_some_and(|d| d.complete);
                if let Some(ref det) = parsed.details {
                    for item in &det.hooks {
                        let val = serde_json::to_value(item).unwrap_or(Value::Null);
                        rows.push(to_row_map(val, &file.info.id, scope_name, item.at.clone()));
                    }
                }
            }
            DetailSection::HookStops => {
                complete = complete && parsed.details.as_ref().is_some_and(|d| d.complete);
                if let Some(ref det) = parsed.details {
                    for item in &det.hook_stops {
                        let val = serde_json::to_value(item).unwrap_or(Value::Null);
                        rows.push(to_row_map(val, &file.info.id, scope_name, item.at.clone()));
                    }
                }
            }
            DetailSection::Files => {
                complete = complete && parsed.details.as_ref().is_some_and(|d| d.complete);
                if let Some(ref det) = parsed.details {
                    for item in &det.files {
                        let val = serde_json::to_value(item).unwrap_or(Value::Null);
                        rows.push(to_row_map(val, &file.info.id, scope_name, item.at.clone()));
                    }
                }
            }
            DetailSection::Tasks => {
                complete = complete && parsed.details.as_ref().is_some_and(|d| d.complete);
                if let Some(ref det) = parsed.details {
                    for item in &det.tasks {
                        let val = serde_json::to_value(item).unwrap_or(Value::Null);
                        rows.push(to_row_map(val, &file.info.id, scope_name, item.at.clone()));
                    }
                }
            }
            DetailSection::Agents => {
                complete = complete && parsed.details.as_ref().is_some_and(|d| d.complete);
                if let Some(ref det) = parsed.details {
                    for agent in &det.agents {
                        let child = agent.agent_id.as_deref().and_then(|aid| {
                            let expected = format!("agent-{aid}");
                            sources.iter().find(|cand| {
                                cand.file.info.parent_id.as_deref() == Some(file.info.id.as_str())
                                    && cand.file.file.file_stem().and_then(|s| s.to_str())
                                        == Some(expected.as_str())
                            })
                        });
                        if let Some(ch) = child {
                            linked_agents.insert(ch.file.info.id.clone());
                        }
                        let mut val = serde_json::to_value(agent).unwrap_or(Value::Null);
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert(
                                "childSessionId".to_owned(),
                                child
                                    .map(|c| Value::String(c.file.info.id.clone()))
                                    .unwrap_or(Value::Null),
                            );
                            obj.insert(
                                "childSessionKey".to_owned(),
                                child
                                    .map(|c| Value::String(session_key_info(&c.file.info)))
                                    .unwrap_or(Value::Null),
                            );
                            if let Some(eff) = child
                                .and_then(|c| c.parsed.telemetry.as_ref())
                                .and_then(|t| t.effort.as_ref())
                            {
                                obj.insert("effort".to_owned(), Value::String(eff.clone()));
                            }
                            if let Some(ch) = child
                                && let Some(reqs) = own_requests.get(&ch.file.info.id)
                            {
                                let cov = request_coverage(ch);
                                obj.insert(
                                    "totals".to_owned(),
                                    serde_json::to_value(sum_requests(reqs, cov))
                                        .unwrap_or(Value::Null),
                                );
                                obj.insert(
                                    "cost".to_owned(),
                                    serde_json::to_value(estimate_cost(
                                        reqs,
                                        prices,
                                        cov,
                                        Some(&catalog),
                                    ))
                                    .unwrap_or(Value::Null),
                                );
                            } else {
                                obj.insert("totals".to_owned(), Value::Null);
                                obj.insert("cost".to_owned(), Value::Null);
                            }
                            obj.insert(
                                "timing".to_owned(),
                                child
                                    .and_then(|c| c.parsed.timing.as_ref())
                                    .map(|t| {
                                        serde_json::to_value(session_timing(t, now_ms))
                                            .unwrap_or(Value::Null)
                                    })
                                    .unwrap_or(Value::Null),
                            );
                            obj.insert(
                                "accountingScope".to_owned(),
                                Value::String("own".to_owned()),
                            );
                        }
                        rows.push(to_row_map(val, &file.info.id, scope_name, agent.at.clone()));
                    }
                }
            }
        }
    }

    if section == DetailSection::Agents && sources.len() > 1 {
        for child in &sources[1..] {
            let parent_idx = sources.iter().position(|s| {
                Some(s.file.info.id.as_str()) == child.file.info.parent_id.as_deref()
            });
            let Some(p_idx) = parent_idx else {
                continue;
            };
            if !selected_set.contains(&p_idx) || linked_agents.contains(&child.file.info.id) {
                continue;
            }
            let parent = &sources[p_idx];
            let reqs = own_requests
                .get(&child.file.info.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let cov = request_coverage(child);
            let mut obj = Map::new();
            obj.insert(
                "id".to_owned(),
                Value::String(format!("session:{}", child.file.info.id)),
            );
            obj.insert(
                "sessionId".to_owned(),
                Value::String(parent.file.info.id.clone()),
            );
            obj.insert(
                "scope".to_owned(),
                Value::String(if p_idx == 0 { "main" } else { "agent" }.to_owned()),
            );
            obj.insert("at".to_owned(), Value::Null);
            obj.insert("status".to_owned(), Value::String("unknown".to_owned()));
            obj.insert("description".to_owned(), Value::Null);
            obj.insert(
                "model".to_owned(),
                Value::String(child.parsed.info.model.clone()),
            );
            obj.insert(
                "childSessionId".to_owned(),
                Value::String(child.file.info.id.clone()),
            );
            if let Some(eff) = child
                .parsed
                .telemetry
                .as_ref()
                .and_then(|t| t.effort.as_ref())
            {
                obj.insert("effort".to_owned(), Value::String(eff.clone()));
            }
            obj.insert(
                "childSessionKey".to_owned(),
                Value::String(session_key_info(&child.file.info)),
            );
            obj.insert(
                "totals".to_owned(),
                serde_json::to_value(sum_requests(reqs, cov)).unwrap_or(Value::Null),
            );
            obj.insert(
                "cost".to_owned(),
                serde_json::to_value(estimate_cost(reqs, prices, cov, Some(&catalog)))
                    .unwrap_or(Value::Null),
            );
            obj.insert(
                "accountingScope".to_owned(),
                Value::String("own".to_owned()),
            );
            obj.insert(
                "timing".to_owned(),
                child
                    .parsed
                    .timing
                    .as_ref()
                    .map(|t| serde_json::to_value(session_timing(t, now_ms)).unwrap_or(Value::Null))
                    .unwrap_or(Value::Null),
            );
            rows.push(obj);
        }
    }

    let mut filtered: Vec<Map<String, Value>> = rows
        .into_iter()
        .filter(|row| {
            let status_ok = query
                .status
                .as_deref()
                .is_none_or(|st| row.get("status").and_then(Value::as_str) == Some(st));
            let kind_ok = query
                .kind
                .as_deref()
                .is_none_or(|k| row.get("kind").and_then(Value::as_str) == Some(k));
            status_ok && kind_ok
        })
        .collect();

    let sort_key = |row: &Map<String, Value>| -> Option<f64> {
        match sort.as_str() {
            "cost" => row
                .get("cost")
                .and_then(Value::as_object)
                .and_then(|c| c.get("amount"))
                .and_then(Value::as_f64),
            "duration" => row.get("durationMs").and_then(Value::as_f64),
            _ => row
                .get("at")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp_millis() as f64),
        }
    };

    filtered.sort_by(|a, b| {
        let x = sort_key(a);
        let y = sort_key(b);
        match (x, y) {
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(xv), Some(yv)) if (xv - yv).abs() > f64::EPSILON => {
                if sort == "oldest" {
                    xv.total_cmp(&yv)
                } else {
                    yv.total_cmp(&xv)
                }
            }
            _ => {
                let ida = a.get("id").and_then(Value::as_str).unwrap_or("");
                let idb = b.get("id").and_then(Value::as_str).unwrap_or("");
                ida.cmp(idb)
            }
        }
    });

    let total = filtered.len() as u64;
    let pages = total.div_ceil(page_size).max(1);
    let page = requested_page.min(pages);
    let start = ((page - 1) * page_size) as usize;
    let end = (start + page_size as usize).min(filtered.len());
    let items: Vec<Value> = filtered[start..end]
        .iter()
        .cloned()
        .map(Value::Object)
        .collect();

    Ok(SessionDetailsResponse {
        session: key.to_owned(),
        section,
        scope,
        history: Some(
            if section == DetailSection::Requests {
                "ledger"
            } else {
                "available-log"
            }
            .to_owned(),
        ),
        supported: support,
        complete: support && complete,
        total,
        page,
        pages,
        page_size,
        items,
        unavailable,
        captured_at: Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
    })
}
