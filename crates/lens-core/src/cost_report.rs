use crate::pricing::{PriceCatalog, read_official_prices};
use crate::usage::{estimate_cost, merge_requests};
use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use chrono_tz::Tz;
use lens_types::{
    CostAmount, CostDiagnostics, CostPair, CostPeriod, CostRange, CostReport, CostSession,
    LensConfig, ModelCostEntry, RequestUsage, SessionCostEntry, ToolEntry,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Default)]
pub struct CostQuery {
    pub period: Option<String>,
    pub start: Option<String>,
    pub end: Option<String>,
    pub time_zone: Option<String>,
    pub tool: Option<String>,
    pub page: Option<u64>,
    pub session_scope: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct CostReportOptions {
    pub now_ms: Option<i64>,
    pub loading: bool,
    pub failed: bool,
}

fn valid_date(date: &str) -> bool {
    if date.len() != 10 {
        return false;
    }
    let Ok(parsed) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return false;
    };
    parsed.format("%Y-%m-%d").to_string() == date
}

fn resolve_tz(name: Option<&str>) -> Result<(String, Tz)> {
    let tz_name = match name {
        Some(s) => s.to_owned(),
        None => iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned()),
    };
    if tz_name.len() > 100 {
        bail!("Invalid timezone");
    }
    let tz: Tz = tz_name
        .parse()
        .map_err(|_| anyhow::anyhow!("Invalid timezone"))?;
    Ok((tz_name, tz))
}

fn day_in_tz(tz: Tz, ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .with_timezone(&tz);
    format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day())
}

pub fn cost_range(query: &CostQuery, now_ms: i64) -> Result<CostRange> {
    let period_str = query.period.as_deref().unwrap_or("today");
    let Some(period) = CostPeriod::parse(period_str) else {
        bail!("Invalid period");
    };
    let (time_zone, tz) = resolve_tz(query.time_zone.as_deref())?;
    let today = day_in_tz(tz, now_ms);
    let today_date = NaiveDate::parse_from_str(&today, "%Y-%m-%d")
        .map_err(|_| anyhow::anyhow!("Invalid date"))?;

    let (start, end) = match period {
        CostPeriod::Custom => {
            let s = query.start.as_deref().unwrap_or("");
            let e = query.end.as_deref().unwrap_or("");
            if !valid_date(s) || !valid_date(e) || s > e || e > today.as_str() || s < "1970-01-01" {
                bail!("Invalid date range");
            }
            (s.to_owned(), e.to_owned())
        }
        CostPeriod::Today => (today.clone(), today.clone()),
        CostPeriod::Days7 => {
            let s = (today_date - ChronoDuration::days(6))
                .format("%Y-%m-%d")
                .to_string();
            (s, today.clone())
        }
        CostPeriod::Days14 => {
            let s = (today_date - ChronoDuration::days(13))
                .format("%Y-%m-%d")
                .to_string();
            (s, today.clone())
        }
        CostPeriod::Week => {
            let days_from_mon = i64::from(today_date.weekday().num_days_from_monday());
            let s = (today_date - ChronoDuration::days(days_from_mon))
                .format("%Y-%m-%d")
                .to_string();
            (s, today.clone())
        }
        CostPeriod::Month => (format!("{}-01", &today[..7]), today.clone()),
        CostPeriod::Quarter => {
            let q_month = ((today_date.month() - 1) / 3) * 3 + 1;
            (
                format!("{:04}-{q_month:02}-01", today_date.year()),
                today.clone(),
            )
        }
        CostPeriod::Year => (format!("{:04}-01-01", today_date.year()), today.clone()),
    };

    if let Some(ref tool) = query.tool
        && (tool.chars().count() > 80 || tool.chars().any(|c| (c as u32) < 0x20))
    {
        bail!("Invalid tool");
    }
    if let Some(page) = query.page
        && page < 1
    {
        bail!("Invalid page");
    }
    if let Some(ref scope) = query.session_scope
        && !matches!(scope.as_str(), "period" | "cumulative")
    {
        bail!("Invalid session scope");
    }

    Ok(CostRange {
        period,
        start,
        end,
        time_zone,
    })
}

fn empty_amount() -> CostAmount {
    CostAmount {
        amount: Some(0.0),
        complete: true,
        requests: 0,
        unpriced: None,
    }
}

fn empty_pair() -> CostPair {
    CostPair {
        period: empty_amount(),
        cumulative: empty_amount(),
    }
}

fn add_amount(target: &mut CostAmount, value: &CostAmount) {
    if target.requests == 0 {
        target.amount = value.amount;
    } else if let Some(v) = value.amount {
        target.amount = Some(target.amount.unwrap_or(0.0) + v);
    }
    target.requests = target.requests.saturating_add(value.requests);
    target.complete = target.complete && value.complete;
    if value.unpriced == Some(true) {
        target.unpriced = Some(true);
    }
}

fn session_map_key(tool: &str, id: &str) -> String {
    serde_json::json!([tool, id]).to_string()
}

fn find_root_session<'a>(
    s: &'a CostSession,
    by_session: &HashMap<String, &'a CostSession>,
) -> &'a CostSession {
    let mut seen = HashSet::new();
    let mut current = s;
    while let Some(ref pid) = current.parent_id {
        if !seen.insert(current.id.as_str()) {
            break;
        }
        match by_session.get(&session_map_key(&current.tool, pid)) {
            Some(parent) => current = parent,
            None => break,
        }
    }
    current
}

pub fn build_cost_report(
    sessions: &[CostSession],
    config: &LensConfig,
    query: &CostQuery,
    catalog: Option<&PriceCatalog>,
    options: &CostReportOptions,
) -> Result<CostReport> {
    let now_ms = options
        .now_ms
        .unwrap_or_else(|| Utc::now().timestamp_millis());
    let range = cost_range(query, now_ms)?;
    let (_, tz) = resolve_tz(Some(&range.time_zone))?;

    let owned_catalog = if catalog.is_none() {
        Some(read_official_prices())
    } else {
        None
    };
    let cat_ref = catalog.or(owned_catalog.as_ref());

    let by_session: HashMap<String, &CostSession> = sessions
        .iter()
        .map(|s| (session_map_key(&s.tool, &s.id), s))
        .collect();

    let mut tools: BTreeMap<String, String> = BTreeMap::new();
    let mut unpriced: BTreeSet<String> = BTreeSet::new();
    let mut models: HashMap<String, ModelCostEntry> = HashMap::new();
    let mut conversations: HashMap<String, SessionCostEntry> = HashMap::new();
    let mut requests_order: Vec<String> = Vec::new();
    let mut requests_map: HashMap<String, (CostSession, RequestUsage)> = HashMap::new();
    let mut incomplete_owners: HashSet<String> = HashSet::new();
    let mut undated_models: HashSet<String> = HashSet::new();
    let mut undated_requests = 0u64;
    let mut incomplete_sessions = 0u64;

    let mut sorted_sessions: Vec<&CostSession> = sessions.iter().collect();
    sorted_sessions.sort_by(|a, b| {
        a.parent_id
            .is_some()
            .cmp(&b.parent_id.is_some())
            .then_with(|| a.id.cmp(&b.id))
    });

    for session in sorted_sessions {
        tools.insert(session.tool.clone(), session.tool_name.clone());
        if let Some(ref tool_filter) = query.tool
            && !tool_filter.is_empty()
            && tool_filter != &session.tool
        {
            continue;
        }
        let owner = find_root_session(session, &by_session);
        if !session.complete {
            incomplete_sessions += 1;
            incomplete_owners.insert(session_map_key(&session.tool, &owner.id));
        }
        for row in &session.requests {
            let rid = session_map_key(&session.tool, &row.id);
            if let Some((existing_owner, existing_row)) = requests_map.get(&rid).cloned() {
                let merged = merge_requests(&[existing_row, row.clone()])
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| row.clone());
                requests_map.insert(rid, (existing_owner, merged));
            } else {
                requests_order.push(rid.clone());
                requests_map.insert(rid, (owner.clone(), row.clone()));
            }
        }
    }

    let mut totals = empty_pair();

    for rid in &requests_order {
        let Some((session, row)) = requests_map.get(rid) else {
            continue;
        };
        let parsed_ms = DateTime::parse_from_rfc3339(&row.at)
            .ok()
            .map(|d| d.timestamp_millis());
        let Some(time_ms) = parsed_ms.filter(|_| row.timestamp_known != Some(false)) else {
            undated_requests += 1;
            undated_models.insert(row.model.clone());
            incomplete_owners.insert(session_map_key(&session.tool, &session.id));
            continue;
        };
        if time_ms > now_ms {
            continue;
        }
        let date = day_in_tz(tz, time_ms);
        if date > range.end {
            continue;
        }

        let cost = estimate_cost(std::slice::from_ref(row), config, true, cat_ref);
        for u in &cost.unpriced_models {
            unpriced.insert(u.clone());
        }
        let value = CostAmount {
            amount: cost.amount,
            complete: cost.complete,
            requests: 1,
            unpriced: (!cost.unpriced_models.is_empty()).then_some(true),
        };

        let in_period = date >= range.start;
        add_amount(&mut totals.cumulative, &value);
        if in_period {
            add_amount(&mut totals.period, &value);
        }

        let m = models
            .entry(row.model.clone())
            .or_insert_with(|| ModelCostEntry {
                model: if row.model.is_empty() {
                    "未知模型".to_owned()
                } else {
                    row.model.clone()
                },
                period: empty_amount(),
                cumulative: empty_amount(),
            });
        add_amount(&mut m.cumulative, &value);
        if in_period {
            add_amount(&mut m.period, &value);
        }

        let sid = session_map_key(&session.tool, &session.id);
        let s = conversations
            .entry(sid)
            .or_insert_with(|| SessionCostEntry {
                tool: session.tool.clone(),
                tool_name: session.tool_name.clone(),
                id: session.id.clone(),
                title: session.title.clone(),
                last_at: row.at.clone(),
                period: empty_amount(),
                cumulative: empty_amount(),
            });
        if row.at > s.last_at {
            s.last_at = row.at.clone();
        }
        add_amount(&mut s.cumulative, &value);
        if in_period {
            add_amount(&mut s.period, &value);
        }
    }

    if undated_requests > 0 || incomplete_sessions > 0 || options.failed {
        totals.period.complete = false;
        totals.cumulative.complete = false;
        if totals.cumulative.requests == 0 {
            totals.period.amount = None;
            totals.cumulative.amount = None;
        }
    }

    for (id, s) in &mut conversations {
        if incomplete_owners.contains(id) {
            s.period.complete = false;
            s.cumulative.complete = false;
            for (sess, row) in requests_map.values() {
                if session_map_key(&sess.tool, &sess.id) == *id {
                    undated_models.insert(row.model.clone());
                }
            }
        }
    }

    for (id, m) in &mut models {
        if undated_models.contains(id) {
            m.period.complete = false;
            m.cumulative.complete = false;
        }
    }

    let order_cumulative = query.session_scope.as_deref() == Some("cumulative");
    let mut all_sessions: Vec<SessionCostEntry> = conversations
        .into_values()
        .filter(|s| query.session_scope.as_deref() != Some("period") || s.period.requests > 0)
        .collect();
    all_sessions.sort_by(|a, b| {
        let av = if order_cumulative {
            a.cumulative.amount.unwrap_or(-1.0)
        } else {
            a.period.amount.unwrap_or(-1.0)
        };
        let bv = if order_cumulative {
            b.cumulative.amount.unwrap_or(-1.0)
        } else {
            b.period.amount.unwrap_or(-1.0)
        };
        bv.total_cmp(&av)
            .then_with(|| b.last_at.cmp(&a.last_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let session_count = all_sessions.len() as u64;
    let pages = session_count.div_ceil(20).max(1);
    let page = query.page.unwrap_or(1).min(pages);
    let start_idx = ((page - 1) * 20) as usize;
    let end_idx = (start_idx + 20).min(all_sessions.len());

    let mut tool_list: Vec<ToolEntry> = tools
        .into_iter()
        .map(|(id, name)| ToolEntry { id, name })
        .collect();
    tool_list.sort_by(|a, b| a.name.cmp(&b.name));

    let mut model_list: Vec<ModelCostEntry> = models.into_values().collect();
    model_list.sort_by(|a, b| {
        b.period
            .amount
            .unwrap_or(-1.0)
            .total_cmp(&a.period.amount.unwrap_or(-1.0))
            .then_with(|| a.model.cmp(&b.model))
    });

    let captured_at = DateTime::<Utc>::from_timestamp_millis(now_ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    Ok(CostReport {
        range,
        currency: config.currency.clone(),
        tool: query.tool.clone().unwrap_or_default(),
        tools: tool_list,
        totals,
        models: model_list,
        sessions: all_sessions[start_idx..end_idx].to_vec(),
        page,
        pages,
        session_count,
        loading: options.loading,
        captured_at,
        diagnostics: CostDiagnostics {
            unpriced_models: unpriced.into_iter().collect(),
            undated_requests,
            incomplete_sessions,
        },
    })
}
