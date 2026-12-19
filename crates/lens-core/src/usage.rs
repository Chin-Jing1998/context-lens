use crate::context::token_number;
use crate::pricing::{PriceCatalog, official_price, read_official_prices};
use chrono::{DateTime, Utc};
use lens_types::{
    Accuracy, CacheState, CacheStatus, Client, CostEstimate, LensConfig, PricingAttribution,
    RequestUsage, TokenKey, Totals,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const INPUT_TOKEN_KEYS: [TokenKey; 5] = [
    TokenKey::Input,
    TokenKey::CacheRead,
    TokenKey::CacheWrite,
    TokenKey::CacheWrite5m,
    TokenKey::CacheWrite1h,
];

pub fn measured_req(usage: &RequestUsage, key: TokenKey) -> bool {
    usage
        .missing_tokens
        .as_ref()
        .is_none_or(|m| !m.contains(&key))
}

pub fn measured_totals(usage: &Totals, key: TokenKey) -> bool {
    usage
        .missing_tokens
        .as_ref()
        .is_none_or(|m| !m.contains(&key))
}

pub fn req_token(usage: &RequestUsage, key: TokenKey) -> u64 {
    match key {
        TokenKey::Input => usage.input,
        TokenKey::Output => usage.output,
        TokenKey::CacheRead => usage.cache_read,
        TokenKey::CacheWrite => usage.cache_write,
        TokenKey::CacheWrite5m => usage.cache_write_5m,
        TokenKey::CacheWrite1h => usage.cache_write_1h,
        TokenKey::Reasoning => usage.reasoning,
    }
}

pub fn set_req_token(usage: &mut RequestUsage, key: TokenKey, val: u64) {
    match key {
        TokenKey::Input => usage.input = val,
        TokenKey::Output => usage.output = val,
        TokenKey::CacheRead => usage.cache_read = val,
        TokenKey::CacheWrite => usage.cache_write = val,
        TokenKey::CacheWrite5m => usage.cache_write_5m = val,
        TokenKey::CacheWrite1h => usage.cache_write_1h = val,
        TokenKey::Reasoning => usage.reasoning = val,
    }
}

pub fn totals_token(usage: &Totals, key: TokenKey) -> u64 {
    match key {
        TokenKey::Input => usage.input,
        TokenKey::Output => usage.output,
        TokenKey::CacheRead => usage.cache_read,
        TokenKey::CacheWrite => usage.cache_write,
        TokenKey::CacheWrite5m => usage.cache_write_5m,
        TokenKey::CacheWrite1h => usage.cache_write_1h,
        TokenKey::Reasoning => usage.reasoning,
    }
}

pub fn set_totals_token(usage: &mut Totals, key: TokenKey, val: u64) {
    match key {
        TokenKey::Input => usage.input = val,
        TokenKey::Output => usage.output = val,
        TokenKey::CacheRead => usage.cache_read = val,
        TokenKey::CacheWrite => usage.cache_write = val,
        TokenKey::CacheWrite5m => usage.cache_write_5m = val,
        TokenKey::CacheWrite1h => usage.cache_write_1h = val,
        TokenKey::Reasoning => usage.reasoning = val,
    }
}

pub fn uncached_input_req(usage: &RequestUsage) -> Option<u64> {
    if measured_req(usage, TokenKey::Input)
        && measured_req(usage, TokenKey::CacheRead)
        && measured_req(usage, TokenKey::CacheWrite)
    {
        return usage
            .input
            .checked_sub(usage.cache_read.saturating_add(usage.cache_write));
    }
    usage.uncached_input
}

pub fn uncached_input_totals(usage: &Totals) -> Option<u64> {
    if measured_totals(usage, TokenKey::Input)
        && measured_totals(usage, TokenKey::CacheRead)
        && measured_totals(usage, TokenKey::CacheWrite)
    {
        return usage
            .input
            .checked_sub(usage.cache_read.saturating_add(usage.cache_write));
    }
    usage.uncached_input
}

pub fn normalize_usage(
    client: Client,
    raw: &serde_json::Map<String, Value>,
    id: String,
    model: String,
    at: String,
) -> RequestUsage {
    let exclusive_input = client != Client::Codex;
    let reported_input = token_number(raw.get("input_tokens"));
    let output = token_number(raw.get("output_tokens"));
    let input_details = raw.get("input_tokens_details").and_then(Value::as_object);
    let output_details = raw.get("output_tokens_details").and_then(Value::as_object);
    let cache_creation = raw.get("cache_creation").and_then(Value::as_object);

    let read = token_number(raw.get("cache_read_input_tokens"))
        .or_else(|| token_number(raw.get("cached_input_tokens")))
        .or_else(|| token_number(input_details.and_then(|d| d.get("cached_tokens"))));
    let write_5m = token_number(cache_creation.and_then(|c| c.get("ephemeral_5m_input_tokens")));
    let write_1h = token_number(cache_creation.and_then(|c| c.get("ephemeral_1h_input_tokens")));
    let write = token_number(raw.get("cache_creation_input_tokens"))
        .or_else(|| token_number(raw.get("cache_write_input_tokens")))
        .or_else(|| token_number(input_details.and_then(|d| d.get("cache_write_tokens"))))
        .or_else(|| match (write_5m, write_1h) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            _ => None,
        });
    let reasoning = token_number(raw.get("reasoning_output_tokens"))
        .or_else(|| token_number(output_details.and_then(|d| d.get("thinking_tokens"))))
        .or_else(|| token_number(output_details.and_then(|d| d.get("reasoning_tokens"))));

    let cache_read = read.unwrap_or(0);
    let cache_write = write.unwrap_or(0);
    let input = reported_input
        .unwrap_or(0)
        .saturating_add(if exclusive_input {
            cache_read.saturating_add(cache_write)
        } else {
            0
        });
    let uncached = if exclusive_input {
        reported_input
    } else {
        match (reported_input, read) {
            (Some(ri), Some(r)) if r.saturating_add(cache_write) <= ri => {
                Some(ri - r - cache_write)
            }
            _ => None,
        }
    };

    let mut missing = Vec::new();
    if reported_input.is_none() {
        missing.push(TokenKey::Input);
    }
    if output.is_none() {
        missing.push(TokenKey::Output);
    }
    if read.is_none() {
        missing.push(TokenKey::CacheRead);
    }
    if write.is_none() && exclusive_input {
        missing.push(TokenKey::CacheWrite);
    }
    if write_5m.is_none() && (cache_write > 0 || missing.contains(&TokenKey::CacheWrite)) {
        missing.push(TokenKey::CacheWrite5m);
    }
    if write_1h.is_none() && (cache_write > 0 || missing.contains(&TokenKey::CacheWrite)) {
        missing.push(TokenKey::CacheWrite1h);
    }
    if reasoning.is_none() {
        missing.push(TokenKey::Reasoning);
    }

    let service_tier = if raw.get("speed").and_then(Value::as_str) == Some("fast") {
        Some("fast".to_owned())
    } else {
        raw.get("service_tier")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    };

    let complete = reported_input.is_some()
        && output.is_some()
        && read.is_some()
        && (!exclusive_input || write.is_some())
        && cache_read.saturating_add(cache_write) <= input;

    RequestUsage {
        id,
        model,
        at,
        complete,
        input,
        output: output.unwrap_or(0),
        cache_read,
        cache_write,
        cache_write_5m: write_5m.unwrap_or(0),
        cache_write_1h: write_1h.unwrap_or(0),
        reasoning: reasoning.unwrap_or(0),
        missing_tokens: (!missing.is_empty()).then_some(missing),
        uncached_input: uncached,
        timestamp_known: None,
        service_tier,
    }
}

fn input_coverage(usage: &RequestUsage) -> u8 {
    if !measured_req(usage, TokenKey::Input) {
        return 0;
    }
    if usage.cache_read.saturating_add(usage.cache_write) > usage.input {
        return 1;
    }
    2 + u8::from(measured_req(usage, TokenKey::CacheRead))
        + u8::from(measured_req(usage, TokenKey::CacheWrite))
}

pub fn merge_requests(rows: &[RequestUsage]) -> Vec<RequestUsage> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, RequestUsage> = HashMap::new();

    for row in rows {
        if let Some(old) = by_id.get(&row.id).cloned() {
            let input_src = if input_coverage(row) >= input_coverage(&old)
                && (row.input > 0 || old.input == 0)
            {
                row
            } else {
                &old
            };
            let mut merged = input_src.clone();
            merged.model = if !row.model.is_empty() {
                row.model.clone()
            } else {
                old.model.clone()
            };

            let mut dated: Vec<&RequestUsage> = [&old, row]
                .into_iter()
                .filter(|v| {
                    v.timestamp_known != Some(false) && DateTime::parse_from_rfc3339(&v.at).is_ok()
                })
                .collect();
            dated.sort_by(|a, b| a.at.cmp(&b.at));
            if let Some(earliest) = dated.first() {
                merged.at = earliest.at.clone();
                merged.timestamp_known = Some(true);
            }
            if merged.service_tier.is_none() {
                merged.service_tier = row
                    .service_tier
                    .clone()
                    .or_else(|| old.service_tier.clone());
            }

            let mut missing: Vec<TokenKey> = INPUT_TOKEN_KEYS
                .iter()
                .copied()
                .filter(|&k| !measured_req(input_src, k))
                .collect();
            for key in [TokenKey::Output, TokenKey::Reasoning] {
                if !measured_req(&old, key) && !measured_req(row, key) {
                    missing.push(key);
                } else {
                    let a = if measured_req(&old, key) {
                        req_token(&old, key)
                    } else {
                        0
                    };
                    let b = if measured_req(row, key) {
                        req_token(row, key)
                    } else {
                        0
                    };
                    set_req_token(&mut merged, key, a.max(b));
                }
            }
            merged.missing_tokens = (!missing.is_empty()).then_some(missing);
            merged.complete = input_coverage(input_src) == 4
                && measured_req(&merged, TokenKey::Output)
                && (old.complete || row.complete);
            merged.uncached_input = uncached_input_req(&merged);
            by_id.insert(row.id.clone(), merged);
        } else {
            order.push(row.id.clone());
            by_id.insert(row.id.clone(), row.clone());
        }
    }

    order
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .collect()
}

pub fn merge_cumulative(previous: Option<&RequestUsage>, current: &RequestUsage) -> RequestUsage {
    let Some(prev) = previous else {
        return current.clone();
    };
    let pair = if current.input < prev.input {
        [current.clone(), prev.clone()]
    } else {
        [prev.clone(), current.clone()]
    };
    merge_requests(&pair)
        .into_iter()
        .next()
        .unwrap_or_else(|| current.clone())
}

pub fn sum_requests(rows: &[RequestUsage], complete: bool) -> Totals {
    let unique = merge_requests(rows);
    let mut sum = Totals {
        input: 0,
        output: 0,
        cache_read: 0,
        cache_write: 0,
        cache_write_5m: 0,
        cache_write_1h: 0,
        reasoning: 0,
        missing_tokens: None,
        uncached_input: None,
        requests: Some(unique.len() as u64),
        cache_read_requests: Some(0),
        hit_rate: None,
        complete,
    };
    let mut known: BTreeSet<TokenKey> = BTreeSet::new();
    for row in &unique {
        for key in TokenKey::ALL {
            if measured_req(row, key) {
                let cur = totals_token(&sum, key);
                set_totals_token(&mut sum, key, cur.saturating_add(req_token(row, key)));
                known.insert(key);
            }
        }
        if let Some(u) = uncached_input_req(row) {
            sum.uncached_input = Some(sum.uncached_input.unwrap_or(0).saturating_add(u));
        }
        if measured_req(row, TokenKey::CacheRead) && row.cache_read > 0 {
            sum.cache_read_requests = Some(sum.cache_read_requests.unwrap_or(0) + 1);
        }
        sum.complete = sum.complete && row.complete;
    }
    let missing: Vec<TokenKey> = TokenKey::ALL
        .iter()
        .copied()
        .filter(|k| !known.contains(k))
        .collect();
    sum.missing_tokens = Some(missing);
    if !known.contains(&TokenKey::CacheRead) {
        sum.cache_read_requests = None;
    }
    let all_measured = unique.iter().all(|row| {
        measured_req(row, TokenKey::Input)
            && measured_req(row, TokenKey::CacheRead)
            && measured_req(row, TokenKey::CacheWrite)
    });
    sum.hit_rate = if all_measured && sum.input > 0 && sum.cache_read <= sum.input {
        Some(sum.cache_read as f64 / sum.input as f64)
    } else {
        None
    };
    sum
}

pub fn add_totals(a: &Totals, b: &Totals) -> Totals {
    let requests = match (a.requests, b.requests) {
        (Some(x), Some(y)) => Some(x.saturating_add(y)),
        _ => None,
    };
    let cache_read_requests = match (a.cache_read_requests, b.cache_read_requests) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
    };
    let missing: Vec<TokenKey> = TokenKey::ALL
        .iter()
        .copied()
        .filter(|&k| !measured_totals(a, k) && !measured_totals(b, k))
        .collect();
    let first = uncached_input_totals(a);
    let second = uncached_input_totals(b);
    let uncached_input = match (first, second) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
    };
    let mut res = Totals {
        input: a.input.saturating_add(b.input),
        output: a.output.saturating_add(b.output),
        cache_read: a.cache_read.saturating_add(b.cache_read),
        cache_write: a.cache_write.saturating_add(b.cache_write),
        cache_write_5m: a.cache_write_5m.saturating_add(b.cache_write_5m),
        cache_write_1h: a.cache_write_1h.saturating_add(b.cache_write_1h),
        reasoning: a.reasoning.saturating_add(b.reasoning),
        missing_tokens: Some(missing),
        uncached_input,
        requests,
        cache_read_requests,
        hit_rate: None,
        complete: a.complete && b.complete,
    };
    res.hit_rate = if (a.input == 0 || a.hit_rate.is_some())
        && (b.input == 0 || b.hit_rate.is_some())
        && measured_totals(&res, TokenKey::CacheRead)
        && res.input > 0
        && res.cache_read <= res.input
    {
        Some(res.cache_read as f64 / res.input as f64)
    } else {
        None
    };
    res
}

fn rate_has_any(r: &lens_types::Rate) -> bool {
    r.input.is_some()
        || r.output.is_some()
        || r.cache_read.is_some()
        || r.cache_write.is_some()
        || r.cache_write_5m.is_some()
        || r.cache_write_1h.is_some()
        || r.cache_write_12h.is_some()
}

pub fn estimate_cost(
    rows: &[RequestUsage],
    config: &LensConfig,
    mut complete: bool,
    prices: Option<&PriceCatalog>,
) -> CostEstimate {
    let mut amount = 0.0_f64;
    let mut priced = false;
    let mut unpriced: BTreeSet<String> = BTreeSet::new();
    let owned_catalog = if config.currency == "USD" && prices.is_none() {
        Some(read_official_prices())
    } else {
        None
    };
    let catalog = if config.currency == "USD" {
        prices.or(owned_catalog.as_ref())
    } else {
        None
    };
    let mut pricing: BTreeMap<String, PricingAttribution> = BTreeMap::new();

    for row in merge_requests(rows) {
        let custom = config
            .prices
            .get(&row.model)
            .filter(|r| rate_has_any(r))
            .or_else(|| config.prices.get("*").filter(|r| rate_has_any(r)));
        let official = if custom.is_none() {
            catalog.and_then(|c| official_price(&row, c))
        } else {
            None
        };
        let rates = custom.or_else(|| official.as_ref().map(|o| &o.rates));

        if rates.is_some() {
            let tier = if custom.is_some() {
                "custom".to_owned()
            } else {
                official
                    .as_ref()
                    .map(|o| o.tier.clone())
                    .unwrap_or_else(|| "standard".to_owned())
            };
            let source = if custom.is_some() {
                "User configured price".to_owned()
            } else {
                official
                    .as_ref()
                    .map(|o| o.source.clone())
                    .unwrap_or_default()
            };
            let checked_at = official.as_ref().map(|o| o.checked_at.clone());
            let key = format!("{}:{tier}", row.model);
            pricing.insert(
                key,
                PricingAttribution {
                    model: row.model.clone(),
                    source,
                    checked_at,
                    tier,
                },
            );
        }

        let input_valid = !measured_req(&row, TokenKey::Input)
            || row.cache_read.saturating_add(row.cache_write) <= row.input;
        let write_valid = row.cache_write_5m.saturating_add(row.cache_write_1h) <= row.cache_write;
        let extended_write_rate = official.as_ref().and_then(|o| o.rates.cache_write_12h);
        let has_unknown_write_ttl = extended_write_rate.is_some() && row.cache_write > 0;
        let write_rate = match (extended_write_rate, rates.and_then(|r| r.cache_write)) {
            (Some(ext), Some(base)) => Some(base.min(ext)),
            (_, base) => base,
        };

        let mut components: Vec<(Option<u64>, Option<f64>)> = vec![(
            measured_req(&row, TokenKey::Output).then_some(row.output),
            rates.and_then(|r| r.output),
        )];
        if input_valid {
            components.push((uncached_input_req(&row), rates.and_then(|r| r.input)));
            components.push((
                measured_req(&row, TokenKey::CacheRead).then_some(row.cache_read),
                rates.and_then(|r| r.cache_read),
            ));
        }
        if input_valid && write_valid {
            components.push((
                Some(row.cache_write_5m),
                rates.and_then(|r| r.cache_write_5m.or(r.cache_write)),
            ));
            components.push((
                Some(row.cache_write_1h),
                rates.and_then(|r| r.cache_write_1h.or(r.cache_write)),
            ));
            let rem = measured_req(&row, TokenKey::CacheWrite)
                .then(|| row.cache_write - row.cache_write_5m - row.cache_write_1h);
            components.push((rem, write_rate));
        }

        complete = complete && row.complete && input_valid && write_valid && !has_unknown_write_ttl;
        for (tokens_opt, rate_opt) in components {
            let Some(tokens) = tokens_opt.filter(|&t| t > 0) else {
                continue;
            };
            match rate_opt {
                None => {
                    complete = false;
                    unpriced.insert(if row.model.is_empty() {
                        "(unknown model)".to_owned()
                    } else {
                        row.model.clone()
                    });
                }
                Some(rate) => {
                    amount += (tokens as f64) * rate / 1_000_000.0;
                    priced = true;
                }
            }
        }
    }

    CostEstimate {
        amount: priced.then_some(amount),
        currency: config.currency.clone(),
        complete: complete && priced,
        unpriced_models: unpriced.into_iter().collect(),
        pricing: Some(pricing.into_values().collect()),
    }
}

pub fn cache_state(prompt_cache: Option<&Value>, now_ms: i64, at: Option<&str>) -> CacheState {
    let unknown = CacheState {
        state: CacheStatus::Unknown,
        accuracy: Accuracy::Unknown,
        expires_at: None,
        source: "Client did not report current cache validity".to_owned(),
    };
    let Some(obj) = prompt_cache.and_then(Value::as_object) else {
        return unknown;
    };
    if let Some(exp_sec) = obj.get("expires_at").and_then(Value::as_f64)
        && exp_sec.is_finite()
        && exp_sec >= 0.0
    {
        let exp_ms = (exp_sec * 1000.0) as i64;
        if exp_ms < 8_640_000_000_000_000 {
            let state = if exp_ms <= now_ms {
                CacheStatus::Expired
            } else if obj.get("warm").and_then(Value::as_bool) == Some(true) {
                CacheStatus::Warm
            } else {
                CacheStatus::Unknown
            };
            let iso = DateTime::<Utc>::from_timestamp_millis(exp_ms)
                .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
            let suffix = at.map(|s| format!(" @ {s}")).unwrap_or_default();
            return CacheState {
                state,
                accuracy: Accuracy::Reported,
                expires_at: iso,
                source: format!("Claude prompt_cache{suffix}"),
            };
        }
    }
    if obj.get("warm").and_then(Value::as_bool) == Some(false)
        && let Some(at_str) = at
        && let Ok(dt) = DateTime::parse_from_rfc3339(at_str)
        && now_ms - dt.timestamp_millis() < 10_000
    {
        return CacheState {
            state: CacheStatus::Cold,
            accuracy: Accuracy::Reported,
            expires_at: None,
            source: "Claude prompt_cache: latest response has no warm prefix".to_owned(),
        };
    }
    unknown
}
