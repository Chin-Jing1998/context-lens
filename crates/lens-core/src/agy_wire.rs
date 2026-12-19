use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_types::sanitize_display_text;
use std::collections::HashMap;

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone)]
pub enum WireValue<'a> {
    /// Varint decoded into `Some(u64)` if within JS `Number.MAX_SAFE_INTEGER`, else `None`.
    Varint(Option<u64>),
    Bytes(&'a [u8]),
}

impl<'a> WireValue<'a> {
    pub fn as_token(&self) -> Option<u64> {
        match self {
            WireValue::Varint(Some(v)) if *v <= MAX_SAFE_INTEGER => Some(*v),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&'a [u8]> {
        match self {
            WireValue::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

pub fn read_varint(bytes: &[u8], mut offset: usize) -> Result<(Option<u64>, usize)> {
    let mut value: u128 = 0;
    for i in 0..10 {
        if offset >= bytes.len() {
            break;
        }
        let b = bytes[offset];
        offset += 1;
        value += u128::from(b & 127) << (7 * i);
        if b < 128 {
            let safe = if value <= u128::from(MAX_SAFE_INTEGER) {
                Some(value as u64)
            } else {
                None
            };
            return Ok((safe, offset));
        }
    }
    bail!("Antigravity 元数据整数无效")
}

fn read_values<'a>(bytes: &'a [u8], wanted: &[u32]) -> Result<Vec<(u32, WireValue<'a>)>> {
    let mut offset = 0usize;
    let mut out = Vec::new();
    while offset < bytes.len() {
        let (tag_opt, next) = read_varint(bytes, offset)?;
        offset = next;
        let Some(tag) = tag_opt else {
            bail!("Antigravity 元数据字段无效");
        };
        let field = tag / 8;
        let kind = tag % 8;
        if field == 0 || field > u64::from(u32::MAX) {
            bail!("Antigravity 元数据字段无效");
        }
        let field_u32 = field as u32;
        let keep = wanted.contains(&field_u32);
        if kind == 0 {
            let (val, next_off) = read_varint(bytes, offset)?;
            offset = next_off;
            if keep {
                out.push((field_u32, WireValue::Varint(val)));
            }
            continue;
        }
        let length: usize = match kind {
            2 => {
                let (len_opt, next_off) = read_varint(bytes, offset)?;
                offset = next_off;
                let Some(len_u64) = len_opt else {
                    bail!("Antigravity 元数据长度无效");
                };
                usize::try_from(len_u64)
                    .map_err(|_| anyhow::anyhow!("Antigravity 元数据长度无效"))?
            }
            1 => 8,
            5 => 4,
            _ => bail!("Antigravity 元数据长度无效"),
        };
        if offset
            .checked_add(length)
            .is_none_or(|end| end > bytes.len())
        {
            bail!("Antigravity 元数据长度无效");
        }
        if keep && kind == 2 {
            out.push((field_u32, WireValue::Bytes(&bytes[offset..offset + length])));
        }
        offset += length;
    }
    Ok(out)
}

pub fn fields<'a>(bytes: &'a [u8], wanted: &[u32]) -> Result<HashMap<u32, WireValue<'a>>> {
    let mut map = HashMap::new();
    for (k, v) in read_values(bytes, wanted)? {
        map.insert(k, v);
    }
    Ok(map)
}

pub fn nested<'a>(
    value: Option<&WireValue<'a>>,
    wanted: &[u32],
) -> Result<HashMap<u32, WireValue<'a>>> {
    match value.and_then(WireValue::as_bytes) {
        Some(bytes) => fields(bytes, wanted),
        None => Ok(HashMap::new()),
    }
}

pub fn messages<'a>(value: Option<&WireValue<'a>>, field: u32) -> Result<Vec<&'a [u8]>> {
    let Some(bytes) = value.and_then(WireValue::as_bytes) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (_, val) in read_values(bytes, &[field])? {
        if let WireValue::Bytes(msg) = val {
            out.push(msg);
        }
    }
    Ok(out)
}

pub fn wire_string(value: Option<&WireValue<'_>>) -> String {
    let Some(bytes) = value.and_then(WireValue::as_bytes) else {
        return String::new();
    };
    if bytes.len() > 512 {
        return String::new();
    }
    let text = String::from_utf8_lossy(bytes);
    sanitize_display_text(&text)
        .trim()
        .chars()
        .take(200)
        .collect()
}

pub fn wire_timestamp(value: Option<&WireValue<'_>>) -> Result<Option<String>> {
    let clock = nested(value, &[1, 2])?;
    let Some(seconds) = clock.get(&1).and_then(WireValue::as_token) else {
        return Ok(None);
    };
    let nanos = clock.get(&2).and_then(WireValue::as_token).unwrap_or(0);
    let epoch = (seconds as i128) * 1000 + (nanos as i128) / 1_000_000;
    if epoch <= 0 || epoch > 8_640_000_000_000_000 {
        return Ok(None);
    }
    Ok(DateTime::<Utc>::from_timestamp_millis(epoch as i64)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
}
