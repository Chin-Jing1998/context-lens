use crate::pricing::{OfficialPrice, TierPrice};
use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Timelike, Utc};
use lens_types::Rate;
use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

static RE_SUP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<sup\b[^>]*>[\s\S]*?</sup>").unwrap_or_else(|_| unreachable!())
});
static RE_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap_or_else(|_| unreachable!()));
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));
static RE_TABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<table\b[^>]*>[\s\S]*?</table>").unwrap_or_else(|_| unreachable!())
});
static RE_TR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<tr\b[^>]*>([\s\S]*?)</tr>").unwrap_or_else(|_| unreachable!())
});
static RE_CELL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)<t[dh]\b([^>]*)>([\s\S]*?)</t[dh]>").unwrap_or_else(|_| unreachable!())
});
static RE_COLSPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)colspan=["']?(\d+)"#).unwrap_or_else(|_| unreachable!()));
static RE_ROWSPAN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)rowspan=["']?(\d+)"#).unwrap_or_else(|_| unreachable!()));
static RE_USD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\$(\d+(?:\.\d+)?)$").unwrap_or_else(|_| unreachable!()));
static RE_DS_POLICY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"01:00\s*-\s*04:00 and 06:00\s*-\s*10:00 UTC, Monday through Friday, excluding Chinese public holidays",
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_DS_MODEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^deepseek-[a-z0-9.-]+$").unwrap_or_else(|_| unreachable!()));
static RE_MIMO_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"mimo-v[\d.]+(?:-[a-z]+)*").unwrap_or_else(|_| unreachable!()));
static RE_GLM_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^GLM-[\w.-]+$").unwrap_or_else(|_| unreachable!()));

const HOLIDAYS_2026: &[(&str, &str)] = &[
    ("01-01", "01-03"),
    ("02-15", "02-23"),
    ("04-04", "04-06"),
    ("05-01", "05-05"),
    ("06-19", "06-21"),
    ("09-25", "09-27"),
    ("10-01", "10-07"),
];

fn plain(value: &str) -> String {
    let s = RE_SUP.replace_all(value, "");
    let s = RE_TAG.replace_all(&s, " ");
    let s = s
        .replace("&nbsp;", " ")
        .replace("&#160;", " ")
        .replace("&amp;", "&")
        .replace("**", "")
        .replace('`', "");
    RE_WS.replace_all(&s, " ").trim().to_owned()
}

fn parse_html_table(document: &str) -> Result<Vec<Vec<String>>> {
    let Some(source) = RE_TABLE.find(document).map(|m| m.as_str()) else {
        bail!("Official table is missing");
    };
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    for (r, tr_cap) in RE_TR.captures_iter(source).enumerate() {
        if r > 200 {
            bail!("Unexpected official table spans");
        }
        while rows.len() <= r {
            rows.push(Vec::new());
        }
        let mut c = 0usize;
        let inner = tr_cap.get(1).map(|m| m.as_str()).unwrap_or("");
        for cell_cap in RE_CELL.captures_iter(inner) {
            let attrs = cell_cap.get(1).map(|m| m.as_str()).unwrap_or("");
            let content = cell_cap.get(2).map(|m| m.as_str()).unwrap_or("");
            while c < rows[r].len() && rows[r][c].is_some() {
                c += 1;
            }
            let width: usize = RE_COLSPAN
                .captures(attrs)
                .and_then(|m| m.get(1))
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(1);
            let height: usize = RE_ROWSPAN
                .captures(attrs)
                .and_then(|m| m.get(1))
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(1);
            if !(1..=16).contains(&width) || !(1..=20).contains(&height) {
                bail!("Unexpected official table spans");
            }
            let text = plain(content);
            for y in 0..height {
                while rows.len() <= r + y {
                    rows.push(Vec::new());
                }
                for x in 0..width {
                    while rows[r + y].len() <= c + x {
                        rows[r + y].push(None);
                    }
                    rows[r + y][c + x] = Some(text.clone());
                }
            }
            c += width;
        }
    }
    Ok(rows
        .into_iter()
        .map(|row| row.into_iter().map(Option::unwrap_or_default).collect())
        .collect())
}

fn usd(cell: &str) -> Result<f64> {
    let cleaned = cell.replace('\\', "");
    let Some(caps) = RE_USD.captures(&cleaned) else {
        bail!("Invalid official USD rate");
    };
    let n: f64 = caps
        .get(1)
        .and_then(|m| m.as_str().parse().ok())
        .ok_or_else(|| anyhow::anyhow!("Invalid official USD rate"))?;
    Ok(n)
}

pub fn parse_agent_prices(
    provider: &str,
    document: &str,
) -> Result<BTreeMap<String, OfficialPrice>> {
    let mut models: BTreeMap<String, OfficialPrice> = BTreeMap::new();
    match provider {
        "deepseek" => {
            if !RE_DS_POLICY.is_match(&plain(document)) {
                bail!("DeepSeek time policy changed");
            }
            let rows = parse_html_table(document)?;
            let ids: Vec<String> = rows
                .iter()
                .find(|r| r.first().map(String::as_str) == Some("MODEL"))
                .map(|r| r.iter().skip(3).cloned().collect())
                .unwrap_or_default();
            if ids.is_empty() || ids.iter().any(|id| !RE_DS_MODEL.is_match(id)) {
                bail!("DeepSeek model columns changed");
            }
            for (i, model) in ids.iter().enumerate() {
                let mut rates = Rate::default();
                let mut off_peak = Rate::default();
                for (label, field) in [
                    ("1M INPUT TOKENS (CACHE HIT)", "cacheRead"),
                    ("1M INPUT TOKENS (CACHE MISS)", "input"),
                    ("1M OUTPUT TOKENS", "output"),
                ] {
                    let peak = rows.iter().find(|r| {
                        r.get(1).map(String::as_str) == Some(label)
                            && r.get(2).map(String::as_str) == Some("PEAK")
                    });
                    let off = rows.iter().find(|r| {
                        r.get(1).map(String::as_str) == Some(label)
                            && r.get(2).map(String::as_str) == Some("OFF-PEAK")
                    });
                    let (Some(peak_row), Some(off_row)) = (peak, off) else {
                        bail!("DeepSeek price rows changed");
                    };
                    let pv = usd(peak_row.get(i + 3).map(String::as_str).unwrap_or(""))?;
                    let ov = usd(off_row.get(i + 3).map(String::as_str).unwrap_or(""))?;
                    match field {
                        "cacheRead" => {
                            rates.cache_read = Some(pv);
                            off_peak.cache_read = Some(ov);
                        }
                        "input" => {
                            rates.input = Some(pv);
                            off_peak.input = Some(ov);
                        }
                        "output" => {
                            rates.output = Some(pv);
                            off_peak.output = Some(ov);
                        }
                        _ => {}
                    }
                }
                rates.cache_write = rates.input;
                off_peak.cache_write = off_peak.input;
                let mut tiers = BTreeMap::new();
                tiers.insert(
                    "off-peak".to_owned(),
                    TierPrice {
                        rates: off_peak,
                        long_context: None,
                        date_change: None,
                        expires_at: None,
                    },
                );
                models.insert(
                    model.clone(),
                    OfficialPrice {
                        tier: TierPrice {
                            rates,
                            long_context: None,
                            date_change: None,
                            expires_at: None,
                        },
                        threshold: None,
                        tiers: Some(tiers),
                        time_policy: Some("deepseek".to_owned()),
                        checked_at: None,
                    },
                );
            }
            if let Some(flash) = models.get("deepseek-flash").cloned()
                && document.contains("deepseek-v4-flash")
                && document.contains("billed at the Flash price")
            {
                models.insert("deepseek-v4-flash".to_owned(), flash.clone());
                models.insert("deepseek-v4-flash-vision-exp".to_owned(), flash);
            }
        }
        "mimo" => {
            if !document.contains("Cache Write: Limited-time Free") {
                bail!("MiMo cache-write policy changed");
            }
            let section = document
                .split("### Overseas Pricing of the Model")
                .nth(1)
                .and_then(|s| s.split("### Pricing for Web Search").next())
                .ok_or_else(|| anyhow::anyhow!("MiMo USD section missing"))?;
            let rows = parse_html_table(section)?;
            let header = rows.first().map(|r| r.join("|")).unwrap_or_default();
            if header != "Inference Type|Model Name|Input (Cache Hit)|Input (Cache Miss)|Output" {
                bail!("MiMo price columns changed");
            }
            for row in rows.iter().skip(1) {
                if row.len() != 5 || !matches!(row[0].as_str(), "Real-time API" | "Batch API") {
                    bail!("MiMo pricing tier changed");
                }
                let ids: Vec<String> = RE_MIMO_ID
                    .find_iter(&row[1])
                    .map(|m| m.as_str().to_owned())
                    .collect();
                if ids.is_empty() {
                    bail!("MiMo models missing");
                }
                let rates = Rate {
                    cache_read: Some(usd(&row[2])?),
                    input: Some(usd(&row[3])?),
                    output: Some(usd(&row[4])?),
                    cache_write: Some(0.0),
                    ..Rate::default()
                };
                for id in ids {
                    if row[0] == "Real-time API" {
                        if models.contains_key(&id) {
                            bail!("Duplicate MiMo price");
                        }
                        models.insert(
                            id,
                            OfficialPrice {
                                tier: TierPrice {
                                    rates: rates.clone(),
                                    long_context: None,
                                    date_change: None,
                                    expires_at: None,
                                },
                                threshold: None,
                                tiers: None,
                                time_policy: None,
                                checked_at: None,
                            },
                        );
                    } else {
                        let Some(existing) = models.get_mut(&id) else {
                            bail!("Missing MiMo base price");
                        };
                        existing.tiers.get_or_insert_with(BTreeMap::new).insert(
                            "batch".to_owned(),
                            TierPrice {
                                rates: rates.clone(),
                                long_context: None,
                                date_change: None,
                                expires_at: None,
                            },
                        );
                    }
                }
            }
        }
        "zai" => {
            if !document
                .contains("| Model | Input | Cached Input | Cached Input Storage | Output |")
            {
                bail!("Z.ai price columns changed");
            }
            let body = document
                .split("### Built-in Tools")
                .next()
                .unwrap_or(document);
            for line in body.lines() {
                let parts: Vec<&str> = line.trim().split('|').collect();
                if parts.len() < 3 {
                    continue;
                }
                let row: Vec<&str> = parts[1..parts.len() - 1].iter().map(|s| s.trim()).collect();
                let first = row.first().copied().unwrap_or("");
                if !RE_GLM_ID.is_match(first) {
                    continue;
                }
                if row.len() != 5 {
                    bail!("Z.ai price table changed");
                }
                let parse_cell = |s: &str| -> Result<Option<f64>> {
                    if s == "Free" {
                        Ok(Some(0.0))
                    } else if matches!(s, "-" | "\\" | "\\\\") {
                        Ok(None)
                    } else {
                        Ok(Some(usd(s)?))
                    }
                };
                let input = parse_cell(row[1])?;
                let cache_read = parse_cell(row[2])?;
                let output = parse_cell(row[4])?;
                if input.is_none() || output.is_none() {
                    bail!("Missing Z.ai price");
                }
                let rates = Rate {
                    input,
                    cache_read,
                    output,
                    cache_write: input,
                    ..Rate::default()
                };
                models.insert(
                    first.to_ascii_lowercase(),
                    OfficialPrice {
                        tier: TierPrice {
                            rates,
                            long_context: None,
                            date_change: None,
                            expires_at: None,
                        },
                        threshold: None,
                        tiers: None,
                        time_policy: None,
                        checked_at: None,
                    },
                );
            }
        }
        _ => bail!("Unsupported agent provider {provider}"),
    }
    if models.len() < 2 {
        bail!("Incomplete agent model prices");
    }
    Ok(models)
}

/// Official 2026 China public holiday & UTC peak/off-peak policy for DeepSeek API.
pub fn deep_seek_tier(at: Option<&str>) -> Option<&'static str> {
    let dt = DateTime::parse_from_rfc3339(at?).ok()?.with_timezone(&Utc);
    let weekday = dt.weekday().num_days_from_sunday(); // 0=Sun, 6=Sat
    let hour = dt.hour();
    let in_peak_hours = (1..4).contains(&hour) || (6..10).contains(&hour);
    if weekday == 0 || weekday == 6 || !in_peak_hours {
        return Some("off-peak");
    }
    let china = dt + ChronoDuration::hours(8);
    if china.year() != 2026 {
        return None;
    }
    let mm_dd = format!("{:02}-{:02}", china.month(), china.day());
    let is_holiday = HOLIDAYS_2026
        .iter()
        .any(|(start, end)| mm_dd.as_str() >= *start && mm_dd.as_str() <= *end);
    Some(if is_holiday { "off-peak" } else { "standard" })
}
