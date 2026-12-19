use crate::pricing::{DateChange, OfficialPrice, TierPrice};
use anyhow::{Result, bail};
use chrono::NaiveDate;
use lens_types::Rate;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static RE_TABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?s)\{% table %\}(.*?)\{% /table %\}").unwrap_or_else(|_| unreachable!())
});
static RE_ROW_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*---[ \t]*$").unwrap_or_else(|_| unreachable!()));
static RE_CELL_SPLIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n\s*\* ").unwrap_or_else(|_| unreachable!()));
static RE_CACHE_TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\n\s*(?:Implicit caching only|\$[\d.]+ / 1,000,000 tokens per hour \(storage price\))",
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));
static RE_PRICE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\$(\d+(?:\.\d+)?)(?: through ([A-Za-z]+ \d{1,2}, \d{4})\. \$(\d+(?:\.\d+)?) starting ([A-Za-z]+ \d{1,2}, \d{4})\.)?$",
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_HEADING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)^## Gemini (?:4 [A-Za-z]+|3\.[68] Flash)\s+\{% id="(gemini-(?:4-[a-z]+|3\.[68]-flash))" %\}[ \t]*$"#,
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_NEXT_H2: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^## ").unwrap_or_else(|_| unreachable!()));
static RE_TAB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)\{% tab title="(Standard|Batch|Flex|Priority)" %\}(.*?)\{% /tab %\}"#)
        .unwrap_or_else(|_| unreachable!())
});

fn parse_us_date_utc(raw: &str) -> Result<NaiveDate> {
    NaiveDate::parse_from_str(raw.trim(), "%B %e, %Y")
        .or_else(|_| NaiveDate::parse_from_str(raw.trim(), "%B %d, %Y"))
        .map_err(|_| anyhow::anyhow!("Gemini 单价切换日期无效"))
}

fn read_tier(tab: &str) -> Result<TierPrice> {
    let table_body = RE_TABLE
        .captures(tab)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .ok_or_else(|| anyhow::anyhow!("Gemini USD 价格表列已变化"))?;

    let rows: Vec<Vec<String>> = RE_ROW_SPLIT
        .split(table_body)
        .map(|row| {
            RE_CELL_SPLIT
                .split(row.trim())
                .map(|cell| {
                    cell.trim()
                        .strip_prefix("* ")
                        .unwrap_or(cell.trim())
                        .to_owned()
                })
                .collect()
        })
        .collect();

    if rows.first().map(|r| r.join("|")).as_deref()
        != Some("Feature|Free Tier|Paid Tier, per 1M tokens in USD")
    {
        bail!("Gemini USD 价格表列已变化");
    }

    let mut rates = Rate::default();
    let mut later = Rate::default();
    let mut effective_at = String::new();

    for (label, field) in [
        ("Input price", "input"),
        ("Output price (including thinking tokens)", "output"),
        ("Context caching price", "cacheRead"),
    ] {
        let row = rows
            .iter()
            .find(|r| r.first().map(String::as_str) == Some(label))
            .filter(|r| r.len() == 3)
            .ok_or_else(|| anyhow::anyhow!("Gemini token 价格行已变化"))?;
        let raw_val = if field == "cacheRead" {
            RE_CACHE_TAIL.split(&row[2]).next().unwrap_or(&row[2])
        } else {
            &row[2]
        };
        let amount = RE_WS.replace_all(raw_val, " ").trim().to_owned();
        let caps = RE_PRICE_LINE
            .captures(&amount)
            .ok_or_else(|| anyhow::anyhow!("Gemini token 单价格式已变化"))?;
        let base_num: f64 = caps
            .get(1)
            .and_then(|m| m.as_str().parse().ok())
            .ok_or_else(|| anyhow::anyhow!("Gemini token 单价格式已变化"))?;
        let next_num = match caps.get(3) {
            Some(m) => {
                let end_d = parse_us_date_utc(caps.get(2).map(|x| x.as_str()).unwrap_or(""))?;
                let start_d = parse_us_date_utc(caps.get(4).map(|x| x.as_str()).unwrap_or(""))?;
                if (start_d - end_d).num_days() != 1 {
                    bail!("Gemini 单价切换日期无效");
                }
                let iso = format!("{}T00:00:00.000Z", start_d.format("%Y-%m-%d"));
                if !effective_at.is_empty() && effective_at != iso {
                    bail!("Gemini token 分项的切换日期不一致");
                }
                effective_at = iso;
                m.as_str()
                    .parse::<f64>()
                    .map_err(|_| anyhow::anyhow!("Gemini token 单价格式已变化"))?
            }
            None => base_num,
        };

        match field {
            "input" => {
                rates.input = Some(base_num);
                later.input = Some(next_num);
            }
            "output" => {
                rates.output = Some(base_num);
                later.output = Some(next_num);
            }
            "cacheRead" => {
                rates.cache_read = Some(base_num);
                later.cache_read = Some(next_num);
            }
            _ => {}
        }
    }

    Ok(TierPrice {
        rates,
        long_context: None,
        date_change: (!effective_at.is_empty()).then_some(DateChange {
            at: effective_at,
            rates: later,
            long_context: None,
        }),
        expires_at: None,
    })
}

pub fn parse_google_prices(document: &str) -> Result<BTreeMap<String, OfficialPrice>> {
    let normalized = document.replace("\r\n", "\n");
    let document = normalized.as_str();
    let mut models: BTreeMap<String, OfficialPrice> = BTreeMap::new();
    for cap in RE_HEADING.captures_iter(document) {
        let Some(full) = cap.get(0) else {
            continue;
        };
        let Some(model_m) = cap.get(1) else {
            continue;
        };
        let model = model_m.as_str();
        if model == "gemini-4-live" {
            continue;
        }
        let body_start = full.end();
        let rest = &document[body_start..];
        let body_end = RE_NEXT_H2
            .find(rest)
            .map(|m| m.start())
            .unwrap_or(rest.len());
        let body = &rest[..body_end];

        let mut tiers: BTreeMap<String, TierPrice> = BTreeMap::new();
        for tab_cap in RE_TAB.captures_iter(body) {
            let name = tab_cap
                .get(1)
                .map(|m| m.as_str().to_ascii_lowercase())
                .unwrap_or_default();
            let tab_body = tab_cap.get(2).map(|m| m.as_str()).unwrap_or("");
            tiers.insert(name, read_tier(tab_body)?);
        }

        let Some(standard) = tiers.remove("standard") else {
            bail!("Gemini 标准价格缺失或重复");
        };
        if models.contains_key(model) {
            bail!("Gemini 标准价格缺失或重复");
        }
        models.insert(
            model.to_owned(),
            OfficialPrice {
                tier: standard,
                threshold: None,
                tiers: Some(tiers),
                time_policy: None,
                checked_at: None,
            },
        );
    }

    if !models.contains_key("gemini-4-argon") || models.len() < 4 {
        bail!("Gemini 官方价格表不完整");
    }
    Ok(models)
}
