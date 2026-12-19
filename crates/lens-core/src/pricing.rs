use crate::pricing_agents::{deep_seek_tier, parse_agent_prices};
use crate::pricing_google::parse_google_prices;
use crate::settings::{atomic_json, lens_home, read_document, validate_prices};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_types::{Rate, RequestUsage, TokenKey, price_model_ids};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

pub const PRICE_PROVIDERS: &[(&str, &str)] = &[
    ("openai", "https://developers.openai.com/api/docs/pricing"),
    (
        "anthropic",
        "https://platform.claude.com/docs/en/about-claude/pricing",
    ),
    (
        "deepseek",
        "https://api-docs.deepseek.com/quick_start/pricing/",
    ),
    (
        "mimo",
        "https://mimo.mi.com/static/docs/price/pay-as-you-go.md",
    ),
    ("zai", "https://docs.z.ai/guides/overview/pricing"),
    ("google", "https://aistudio.google.com/docs/pricing"),
];

pub fn price_source_url(provider: &str) -> Option<&'static str> {
    PRICE_PROVIDERS
        .iter()
        .find(|(p, _)| *p == provider)
        .map(|(_, u)| *u)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DateChange {
    pub at: String,
    pub rates: Rate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_context: Option<Rate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TierPrice {
    pub rates: Rate,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_context: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_change: Option<DateChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficialPrice {
    #[serde(flatten)]
    pub tier: TierPrice,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threshold: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiers: Option<BTreeMap<String, TierPrice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_policy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderPrices {
    pub source: String,
    pub checked_at: String,
    pub models: BTreeMap<String, OfficialPrice>,
}

pub type PriceCatalog = BTreeMap<String, ProviderPrices>;

static BUNDLED_CATALOG: LazyLock<PriceCatalog> = LazyLock::new(|| {
    let raw = include_str!("../data/bundled_prices.json");
    serde_json::from_str(raw).unwrap_or_default()
});

pub fn bundled_prices() -> PriceCatalog {
    BUNDLED_CATALOG.clone()
}

static RE_AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\$(\d+(?:\.\d+)?)(?: USD)?(?:\s*/\s*MTok(?:<sup>\d+</sup>)?)?$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_OPENAI_MODEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^((?:gpt-[\w.-]+|o[134](?:-[\w.-]+)?|davinci-002|babbage-002))(?: \(<[\d.]+K context length\))?$",
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_OPENAI_LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"Short context:\s*≤([\d.]+)K input tokens\. Long context:\s*>([\d.]+)K input tokens\.",
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_CLAUDE_MODEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^Claude (Opus|Sonnet|Haiku|Fable|Mythos) (\d+(?:\.\d+)?)(?:\s|$)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_CLAUDE_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\| Model\s*\| Base input tokens\s*\| 5m cache writes\s*\| 1h cache writes\s*\| Cache hits and refreshes\s*\| Output tokens\s*\|")
        .unwrap_or_else(|_| unreachable!())
});
static RE_PROMPT_LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(for prompts (up to|over) ([\d,]+) tokens\)$").unwrap_or_else(|_| unreachable!())
});
static RE_H2_H3: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^#{2,3} ").unwrap_or_else(|_| unreachable!()));
static RE_H4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^#### (.+?)[ \t]*$").unwrap_or_else(|_| unreachable!()));

fn cells(line: &str) -> Vec<&str> {
    let parts: Vec<&str> = line.trim().split('|').collect();
    if parts.len() < 3 {
        return Vec::new();
    }
    parts[1..parts.len() - 1].iter().map(|s| s.trim()).collect()
}

fn amount(val: &str) -> Result<Option<f64>> {
    if val == "-" {
        return Ok(None);
    }
    let Some(caps) = RE_AMOUNT.captures(val) else {
        bail!("Unrecognized official price");
    };
    let n: f64 = caps
        .get(1)
        .and_then(|m| m.as_str().parse().ok())
        .ok_or_else(|| anyhow::anyhow!("Unrecognized official price"))?;
    if n > 1e9 {
        bail!("Unrecognized official price");
    }
    Ok(Some(n))
}

fn build_rate(values: &[&str], fields: &[&str]) -> Result<Rate> {
    if values.len() != fields.len() {
        bail!("Official price columns changed");
    }
    let mut r = Rate::default();
    for (&val, &field) in values.iter().zip(fields.iter()) {
        let Some(n) = amount(val)? else {
            continue;
        };
        match field {
            "input" => r.input = Some(n),
            "output" => r.output = Some(n),
            "cacheRead" => r.cache_read = Some(n),
            "cacheWrite" => r.cache_write = Some(n),
            "cacheWrite5m" => r.cache_write_5m = Some(n),
            "cacheWrite1h" => r.cache_write_1h = Some(n),
            "cacheWrite12h" => r.cache_write_12h = Some(n),
            _ => {}
        }
    }
    Ok(r)
}

fn find_section<'a>(document: &'a str, heading: &str) -> Result<&'a str> {
    let re = Regex::new(&format!(r"(?m)^{}[ \t]*$", regex::escape(heading)))?;
    let m = re
        .find(document)
        .ok_or_else(|| anyhow::anyhow!("Official pricing section is missing"))?;
    let rest = &document[m.end()..];
    let end = RE_H2_H3.find(rest).map(|x| x.start()).unwrap_or(rest.len());
    Ok(&rest[..end])
}

fn parse_openai_table(body: &str) -> Result<BTreeMap<String, TierPrice>> {
    const BASE: &[&str] = &["input", "output", "cacheRead"];
    const EXT: &[&str] = &[
        "input",
        "output",
        "cacheRead",
        "cacheWrite",
        "cacheWrite12h",
    ];
    let ext_header = "Model|Short context input|Short context output|Short context cached input|Short context 30m write|Short context 12h write|Long context input|Long context output|Long context cached input|Long context 30m write|Long context 12h write";

    let mut prices: BTreeMap<String, TierPrice> = BTreeMap::new();
    let mut fields: &[&str] = &[];
    let mut extended = false;

    for line in body.lines() {
        let row = cells(line);
        if row.first().copied() == Some("Model") {
            let header = row.join("|");
            if header == ext_header {
                fields = EXT;
                extended = true;
            } else if header == "Model|Input|Output|Cached input" {
                fields = BASE;
                extended = false;
            } else {
                bail!("OpenAI 价格表列已变化");
            }
            continue;
        }
        let Some(model) = row
            .first()
            .and_then(|c| RE_OPENAI_MODEL.captures(c))
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
        else {
            continue;
        };
        let expected_cols = 1 + fields.len() * if extended { 2 } else { 1 };
        if fields.is_empty() || row.len() != expected_cols || prices.contains_key(model) {
            bail!("OpenAI 价格行无效或重复");
        }
        let rates = build_rate(&row[1..1 + fields.len()], fields)?;
        if rates.input.is_none() || rates.output.is_none() {
            bail!("OpenAI 标准输入或输出单价缺失");
        }
        let long = if extended {
            let lr = build_rate(&row[1 + fields.len()..], fields)?;
            if lr.input.is_some() != lr.output.is_some() {
                bail!("OpenAI 长上下文价格不完整");
            }
            lr.input.is_some().then_some(lr)
        } else {
            None
        };
        prices.insert(
            model.to_owned(),
            TierPrice {
                rates,
                long_context: long,
                date_change: None,
                expires_at: None,
            },
        );
    }
    if prices.is_empty() {
        bail!("OpenAI 价格表为空");
    }
    Ok(prices)
}

fn scale_rate(r: &Rate, factor: f64) -> Rate {
    let s = |v: Option<f64>| v.map(|n| (n * factor * 1e10).round() / 1e10);
    Rate {
        input: s(r.input),
        output: s(r.output),
        cache_read: s(r.cache_read),
        cache_write: s(r.cache_write),
        cache_write_5m: s(r.cache_write_5m),
        cache_write_1h: s(r.cache_write_1h),
        cache_write_12h: s(r.cache_write_12h),
    }
}

fn parse_openai(document: &str) -> Result<BTreeMap<String, OfficialPrice>> {
    let limit = RE_OPENAI_LIMIT
        .captures(document)
        .ok_or_else(|| anyhow::anyhow!("OpenAI 长上下文分界值缺失"))?;
    let a = limit.get(1).map(|m| m.as_str()).unwrap_or("");
    let b = limit.get(2).map(|m| m.as_str()).unwrap_or("");
    if a != b {
        bail!("OpenAI 长上下文分界值缺失");
    }
    let threshold = (a.parse::<f64>()? * 1000.0) as u64;

    let std_table = parse_openai_table(find_section(document, "### Standard pricing data")?)?;
    let mut models: BTreeMap<String, OfficialPrice> = std_table
        .into_iter()
        .map(|(m, tp)| {
            let th = tp.long_context.is_some().then_some(threshold);
            (
                m,
                OfficialPrice {
                    tier: tp,
                    threshold: th,
                    tiers: None,
                    time_policy: None,
                    checked_at: None,
                },
            )
        })
        .collect();

    let batch_sec = find_section(document, "### Batch pricing data")?;
    let h4_matches: Vec<_> = RE_H4.captures_iter(batch_sec).collect();
    let (batch_body, flex_body) = if !h4_matches.is_empty() {
        if h4_matches.len() != 2
            || h4_matches[0].get(1).map(|m| m.as_str()) != Some("Batch")
            || h4_matches[1].get(1).map(|m| m.as_str()) != Some("Flex")
            || find_section(document, "### Flex pricing data").is_ok()
        {
            bail!("OpenAI Batch 和 Flex 分表不明确");
        }
        let m0 = h4_matches[0]
            .get(0)
            .ok_or_else(|| anyhow::anyhow!("batch"))?;
        let m1 = h4_matches[1]
            .get(0)
            .ok_or_else(|| anyhow::anyhow!("flex"))?;
        if !batch_sec[..m0.start()].trim().is_empty() {
            bail!("OpenAI Batch 和 Flex 分表不明确");
        }
        (&batch_sec[m0.end()..m1.start()], &batch_sec[m1.end()..])
    } else {
        (batch_sec, find_section(document, "### Flex pricing data")?)
    };
    let fast_body = find_section(document, "### Fast pricing data")?;
    let ultrafast_body = find_section(document, "### Ultrafast pricing data")?;

    for (tier_name, body) in [
        ("batch", batch_body),
        ("flex", flex_body),
        ("fast", fast_body),
        ("ultrafast", ultrafast_body),
    ] {
        for (model, tp) in parse_openai_table(body)? {
            if let Some(op) = models.get_mut(&model) {
                op.tiers
                    .get_or_insert_with(BTreeMap::new)
                    .insert(tier_name.to_owned(), tp);
            }
        }
    }

    if ultrafast_body.contains("Promotional Ultrafast pricing") {
        if !ultrafast_body.contains(
            "GPT-6.2 Astra and Sol ends February 28, 2027 (Pacific time). Starting March 1, Ultrafast costs 6× the Standard rate for these models.",
        ) {
            bail!("OpenAI Ultrafast 生效规则已变化");
        }
        for model in ["gpt-6.2-astra", "gpt-6.2-sol"] {
            let Some(op) = models.get_mut(model) else {
                bail!("OpenAI Ultrafast 的正式价格缺失");
            };
            let base_rates = op.tier.rates.clone();
            let Some(base_long) = op.tier.long_context.clone() else {
                bail!("OpenAI Ultrafast 的正式价格缺失");
            };
            let Some(uf) = op.tiers.as_mut().and_then(|t| t.get_mut("ultrafast")) else {
                bail!("OpenAI Ultrafast 的正式价格缺失");
            };
            uf.date_change = Some(DateChange {
                at: "2027-03-01T08:00:00.000Z".to_owned(),
                rates: scale_rate(&base_rates, 6.0),
                long_context: Some(scale_rate(&base_long, 6.0)),
            });
        }
    } else if document.contains("### Ultrafast promotion pricing data") {
        if !document.contains(
            "through February 28, 2027, and 6 times the Standard rate starting March 1, 2027 (Pacific time)",
        ) {
            bail!("OpenAI Ultrafast 生效日期已变化");
        }
        let promo = parse_openai_table(find_section(
            document,
            "### Ultrafast promotion pricing data",
        )?)?;
        let list = parse_openai_table(find_section(document, "### Ultrafast list pricing data")?)?;
        for (model, mut tp) in promo {
            let (Some(op), Some(lp)) = (models.get_mut(&model), list.get(&model)) else {
                bail!("OpenAI Ultrafast 的正式价格缺失");
            };
            tp.date_change = Some(DateChange {
                at: "2027-03-01T08:00:00.000Z".to_owned(),
                rates: lp.rates.clone(),
                long_context: lp.long_context.clone(),
            });
            op.tiers
                .get_or_insert_with(BTreeMap::new)
                .insert("ultrafast".to_owned(), tp);
        }
    }

    if let Some(sol) = models.get_mut("gpt-5.6-sol")
        && document
            .contains("GPT-5.6 Sol’s promotional pricing is available until November 30, 2026.")
    {
        sol.tier.expires_at = Some("2026-12-01T00:00:00.000Z".to_owned());
    }
    Ok(models)
}

fn claude_model_id(name: &str) -> Option<String> {
    let caps = RE_CLAUDE_MODEL.captures(name)?;
    let fam = caps.get(1)?.as_str().to_ascii_lowercase();
    let ver = caps.get(2)?.as_str().replace('.', "-");
    Some(format!("claude-{fam}-{ver}"))
}

fn parse_claude(document: &str) -> Result<BTreeMap<String, OfficialPrice>> {
    let mut models: BTreeMap<String, OfficialPrice> = BTreeMap::new();
    let table = find_section(document, "## Model pricing")?;
    if !RE_CLAUDE_HEADER.is_match(table) {
        bail!("Claude 价格表列已变化");
    }
    for line in table.lines() {
        let row = cells(line);
        let first = row.first().copied().unwrap_or("");
        let Some(model) = claude_model_id(first) else {
            continue;
        };
        let mut rates = build_rate(
            &row[1..],
            &[
                "input",
                "cacheWrite5m",
                "cacheWrite1h",
                "cacheRead",
                "output",
            ],
        )?;
        if rates.cache_write_5m.is_some() {
            rates.cache_write = rates.cache_write_5m;
        }
        let limit = RE_PROMPT_LIMIT.captures(first);
        if limit.as_ref().and_then(|c| c.get(1)).map(|m| m.as_str()) == Some("over") {
            let num: u64 = limit
                .and_then(|c| c.get(2))
                .map(|m| m.as_str().replace(',', ""))
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let Some(existing) = models.get_mut(&model) else {
                bail!("Claude 长输入价格行无效或重复");
            };
            if existing.threshold != Some(num) || existing.tier.long_context.is_some() {
                bail!("Claude 长输入价格行无效或重复");
            }
            existing.tier.long_context = Some(rates);
        } else {
            if models.contains_key(&model) {
                bail!("Claude 价格行重复");
            }
            let threshold = limit
                .and_then(|c| c.get(2))
                .map(|m| m.as_str().replace(',', ""))
                .and_then(|s| s.parse().ok());
            models.insert(
                model,
                OfficialPrice {
                    tier: TierPrice {
                        rates,
                        long_context: None,
                        date_change: None,
                        expires_at: None,
                    },
                    threshold,
                    tiers: None,
                    time_policy: None,
                    checked_at: None,
                },
            );
        }
    }

    for (heading, tier) in [("Fast mode pricing", "fast"), ("Batch processing", "batch")] {
        let sec = find_section(document, &format!("### {heading}"))?;
        for line in sec.lines() {
            let row = cells(line);
            let first = row.first().copied().unwrap_or("");
            if !first.starts_with("Claude ") || row.len() < 3 {
                continue;
            }
            let input = amount(row[1])?;
            let output = amount(row[2])?;
            for name in first.split(" / ") {
                let model = claude_model_id(name);
                let is_long = RE_PROMPT_LIMIT
                    .captures(name)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str())
                    == Some("over");
                let Some(model_id) = model else {
                    bail!("Claude 服务档位对应的标准价格缺失");
                };
                let Some(op) = models.get_mut(&model_id) else {
                    bail!("Claude 服务档位对应的标准价格缺失");
                };
                let standard = if is_long {
                    op.tier.long_context.as_ref()
                } else {
                    Some(&op.tier.rates)
                };
                let (Some(std_rates), Some(in_rate), Some(out_rate)) = (standard, input, output)
                else {
                    bail!("Claude 服务档位对应的标准价格缺失");
                };
                let Some(std_in) = std_rates.input.filter(|&v| v > 0.0) else {
                    bail!("Claude 服务档位对应的标准价格缺失");
                };
                let mult = in_rate / std_in;
                let mut tier_rates = Rate {
                    input: Some(in_rate),
                    output: Some(out_rate),
                    cache_read: std_rates.cache_read.map(|v| v * mult),
                    cache_write: std_rates.cache_write.map(|v| v * mult),
                    cache_write_5m: std_rates.cache_write_5m.map(|v| v * mult),
                    cache_write_1h: std_rates.cache_write_1h.map(|v| v * mult),
                    cache_write_12h: std_rates.cache_write_12h.map(|v| v * mult),
                };
                if tier_rates.cache_write_5m.is_some() && tier_rates.cache_write.is_none() {
                    tier_rates.cache_write = tier_rates.cache_write_5m;
                }
                let tiers = op.tiers.get_or_insert_with(BTreeMap::new);
                if is_long {
                    let Some(existing_t) = tiers.get_mut(tier) else {
                        bail!("Claude 长输入档位无对应价格");
                    };
                    if existing_t.long_context.is_some() {
                        bail!("Claude 长输入档位无对应价格");
                    }
                    existing_t.long_context = Some(tier_rates);
                } else {
                    tiers.insert(
                        tier.to_owned(),
                        TierPrice {
                            rates: tier_rates,
                            long_context: None,
                            date_change: None,
                            expires_at: None,
                        },
                    );
                }
            }
        }
    }

    Ok(models)
}

pub fn parse_official_prices(
    provider: &str,
    document: &str,
    checked_at: &str,
) -> Result<ProviderPrices> {
    let source =
        price_source_url(provider).ok_or_else(|| anyhow::anyhow!("Unknown provider {provider}"))?;
    let models = match provider {
        "openai" => parse_openai(document)?,
        "anthropic" => parse_claude(document)?,
        "google" => parse_google_prices(document)?,
        "deepseek" | "mimo" | "zai" => parse_agent_prices(provider, document)?,
        _ => bail!("Unknown provider {provider}"),
    };
    let min_models = if matches!(provider, "openai" | "anthropic") {
        3
    } else {
        2
    };
    if models.len() < min_models {
        bail!("Incomplete official price table");
    }
    Ok(ProviderPrices {
        source: source.to_owned(),
        checked_at: checked_at.to_owned(),
        models,
    })
}

fn valid_iso(s: &str) -> bool {
    DateTime::parse_from_rfc3339(s).is_ok()
}

pub fn validate_provider(provider: &str, p: &ProviderPrices) -> Result<()> {
    let min = match provider {
        "google" => 4,
        "deepseek" | "mimo" | "zai" => 2,
        _ => 3,
    };
    if Some(p.source.as_str()) != price_source_url(provider)
        || !valid_iso(&p.checked_at)
        || p.models.len() < min
        || p.models.len() > 300
    {
        bail!("Invalid price cache");
    }
    for (model, op) in &p.models {
        if let Some(ca) = op.checked_at.as_deref()
            && !valid_iso(ca)
        {
            bail!("Invalid price verification date");
        }
        if let Some(th) = op.threshold
            && th == 0
        {
            bail!("Invalid price threshold");
        }
        let mut all_tiers = vec![&op.tier];
        if let Some(ts) = &op.tiers {
            all_tiers.extend(ts.values());
        }
        for tier in all_tiers {
            if let Some(exp) = tier.expires_at.as_deref()
                && !valid_iso(exp)
            {
                bail!("Invalid price expiration date");
            }
            if let Some(dc) = &tier.date_change
                && !valid_iso(&dc.at)
            {
                bail!("Invalid price date");
            }
            let rate_opts = [
                Some(&tier.rates),
                tier.long_context.as_ref(),
                tier.date_change.as_ref().map(|d| &d.rates),
                tier.date_change
                    .as_ref()
                    .and_then(|d| d.long_context.as_ref()),
            ];
            for r in rate_opts.into_iter().flatten() {
                let mut m = serde_json::Map::new();
                m.insert(model.clone(), serde_json::to_value(r)?);
                validate_prices(&json!({ "currency": "USD", "prices": Value::Object(m) }))?;
                if r.input.is_none()
                    || r.output.is_none()
                    || (provider == "google" && r.cache_read.is_none())
                {
                    bail!("Incomplete token rates");
                }
            }
        }
    }
    Ok(())
}

fn retain_prior_prices(mut verified: ProviderPrices, previous: &ProviderPrices) -> ProviderPrices {
    if verified.source != previous.source {
        return verified;
    }
    for (model, price) in &previous.models {
        if !verified.models.contains_key(model) {
            let mut copy = price.clone();
            if copy.checked_at.is_none() {
                copy.checked_at = Some(previous.checked_at.clone());
            }
            verified.models.insert(model.clone(), copy);
        }
    }
    verified
}

pub fn read_official_prices_from(home: &Path) -> PriceCatalog {
    let mut result = bundled_prices();
    for &(provider, _) in PRICE_PROVIDERS {
        let file = home.join(format!("official-prices-{provider}.json"));
        let Ok(doc) = read_document(&file, false) else {
            continue;
        };
        let Ok(cached) = serde_json::from_value::<ProviderPrices>(Value::Object(doc)) else {
            continue;
        };
        if validate_provider(provider, &cached).is_err() {
            continue;
        }
        let cached_ts = DateTime::parse_from_rfc3339(&cached.checked_at)
            .ok()
            .map(|d| d.timestamp_millis())
            .unwrap_or(0);
        let bundled_ts = result
            .get(provider)
            .and_then(|b| DateTime::parse_from_rfc3339(&b.checked_at).ok())
            .map(|d| d.timestamp_millis())
            .unwrap_or(0);
        if cached_ts >= bundled_ts {
            let merged = match result.get(provider) {
                Some(prev) => retain_prior_prices(cached, prev),
                None => cached,
            };
            result.insert(provider.to_owned(), merged);
        }
    }
    result
}

pub fn read_official_prices() -> PriceCatalog {
    read_official_prices_from(&lens_home())
}

fn rates_at(price: &TierPrice, at_ms: Option<i64>) -> Option<(&Rate, Option<&Rate>)> {
    if let Some(exp) = price.expires_at.as_deref() {
        let exp_ms = DateTime::parse_from_rfc3339(exp).ok()?.timestamp_millis();
        if at_ms.is_none_or(|t| t >= exp_ms) {
            return None;
        }
    }
    if let Some(dc) = &price.date_change {
        let t = at_ms?;
        let dc_ms = DateTime::parse_from_rfc3339(&dc.at)
            .ok()?
            .timestamp_millis();
        if t >= dc_ms {
            return Some((&dc.rates, dc.long_context.as_ref()));
        }
    }
    Some((&price.rates, price.long_context.as_ref()))
}

pub fn reference_rates(catalog: &PriceCatalog, now_ms: i64) -> BTreeMap<String, Rate> {
    let mut out = BTreeMap::new();
    for prov in catalog.values() {
        for (model, op) in &prov.models {
            if let Some((r, _)) = rates_at(&op.tier, Some(now_ms)) {
                out.insert(model.clone(), r.clone());
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct ResolvedOfficialPrice {
    pub rates: Rate,
    pub source: String,
    pub checked_at: String,
    pub tier: String,
}

pub fn official_price(row: &RequestUsage, catalog: &PriceCatalog) -> Option<ResolvedOfficialPrice> {
    let mut found: Option<(&str, &ProviderPrices, &OfficialPrice)> = None;
    for id in price_model_ids(&row.model) {
        if let Some((pname, prov)) = catalog.iter().find(|(_, p)| p.models.contains_key(&id))
            && let Some(op) = prov.models.get(&id)
        {
            found = Some((pname.as_str(), prov, op));
            break;
        }
    }
    let (pname, prov, price) = found?;

    let mut tier = match row.service_tier.as_deref() {
        None | Some("") | Some("standard") | Some("default") | Some("auto") => "standard",
        Some("priority") if pname == "openai" => "fast",
        Some(other) => other,
    };

    if price.time_policy.as_deref() == Some("deepseek") {
        let timed = if row.timestamp_known == Some(false) {
            None
        } else {
            deep_seek_tier(Some(&row.at))
        }?;
        if tier != "standard" {
            return None;
        }
        tier = timed;
    }

    let selected: &TierPrice = if tier == "standard" {
        &price.tier
    } else {
        price.tiers.as_ref()?.get(tier)?
    };

    let at_ms = if row.timestamp_known == Some(false) || row.at.is_empty() {
        None
    } else {
        DateTime::parse_from_rfc3339(&row.at)
            .ok()
            .map(|d| d.timestamp_millis())
    };

    if let Some(exp) = price.tier.expires_at.as_deref() {
        let exp_ms = DateTime::parse_from_rfc3339(exp).ok()?.timestamp_millis();
        if at_ms.is_none_or(|t| t >= exp_ms) {
            return None;
        }
    }

    let (base_rates, long_rates) = rates_at(selected, at_ms)?;
    if price.threshold.is_some()
        && row
            .missing_tokens
            .as_ref()
            .is_some_and(|m| m.contains(&TokenKey::Input))
    {
        return None;
    }
    let is_long = price.threshold.is_some_and(|th| row.input > th);
    if is_long && price.tier.long_context.is_some() && long_rates.is_none() {
        return None;
    }
    let rates = if is_long {
        long_rates.unwrap_or(base_rates)
    } else {
        base_rates
    };
    Some(ResolvedOfficialPrice {
        rates: rates.clone(),
        source: prov.source.clone(),
        checked_at: price
            .checked_at
            .clone()
            .unwrap_or_else(|| prov.checked_at.clone()),
        tier: tier.to_owned(),
    })
}

static REFRESH_ATTEMPTS: LazyLock<Mutex<HashMap<PathBuf, i64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub async fn refresh_official_prices(home: Option<&Path>, force: bool) {
    let home_dir = home.map(Path::to_path_buf).unwrap_or_else(lens_home);
    let now_ms = Utc::now().timestamp_millis();
    {
        let mut guard = REFRESH_ATTEMPTS.lock().unwrap_or_else(|e| e.into_inner());
        if !force
            && let Some(&prev) = guard.get(&home_dir)
            && now_ms - prev < 60 * 60 * 1000
        {
            return;
        }
        guard.insert(home_dir.clone(), now_ms);
    }

    let catalog = read_official_prices_from(&home_dir);
    let now_iso = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let mut handles = Vec::new();
    for &(provider, base_url) in PRICE_PROVIDERS {
        let should_skip = !force
            && catalog
                .get(provider)
                .and_then(|p| DateTime::parse_from_rfc3339(&p.checked_at).ok())
                .is_some_and(|dt| now_ms - dt.timestamp_millis() < 24 * 60 * 60 * 1000);
        if should_skip {
            continue;
        }
        let doc_url = if matches!(provider, "deepseek" | "mimo") {
            base_url.to_owned()
        } else {
            format!("{base_url}.md")
        };
        let timeout_secs = if provider == "google" { 15 } else { 6 };
        let home_clone = home_dir.clone();
        let prev_prov = catalog.get(provider).cloned();
        let now_iso_clone = now_iso.clone();

        handles.push(tokio::spawn(async move {
            let res: Result<()> = async {
                let client = reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(Duration::from_secs(timeout_secs))
                    .build()?;
                let mut resp = client.get(&doc_url).send().await?;
                if !resp.status().is_success() {
                    bail!(
                        "Official price document unavailable (HTTP {})",
                        resp.status().as_u16()
                    );
                }
                let mut buf = Vec::new();
                while let Some(chunk) = resp.chunk().await? {
                    if buf.len() + chunk.len() > 512 * 1024 {
                        bail!("Official document too large");
                    }
                    buf.extend_from_slice(&chunk);
                }
                let body = String::from_utf8(buf)?;
                let parsed = parse_official_prices(provider, &body, &now_iso_clone)?;
                let merged = match prev_prov {
                    Some(prev) => retain_prior_prices(parsed, &prev),
                    None => parsed,
                };
                validate_provider(provider, &merged)?;
                let file = home_clone.join(format!("official-prices-{provider}.json"));
                atomic_json(&file, &merged)?;
                if provider == "google" {
                    let _ = atomic_json(
                        &home_clone.join("official-prices-google-status.json"),
                        &json!({
                            "status": "ok",
                            "source": base_url,
                            "attemptedAt": now_iso_clone,
                        }),
                    );
                }
                Ok(())
            }
            .await;

            if let Err(err) = res
                && provider == "google"
            {
                let reason: String = err.to_string().chars().take(200).collect();
                let _ = atomic_json(
                    &home_clone.join("official-prices-google-status.json"),
                    &json!({
                        "status": "failed",
                        "source": base_url,
                        "attemptedAt": now_iso_clone,
                        "reason": reason,
                    }),
                );
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }
}
