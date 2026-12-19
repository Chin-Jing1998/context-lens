/// Verified official model metadata entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OfficialModelMetadata {
    pub id: &'static str,
    pub capacity: u64,
    pub source: &'static str,
    pub checked_at: &'static str,
}

const GEMINI_4_ARGON: OfficialModelMetadata = OfficialModelMetadata {
    id: "gemini-4-argon",
    capacity: 1_048_576,
    source: "https://ai.google.dev/gemini-api/docs/models/gemini-4-argon",
    checked_at: "2026-10-19T02:36:48Z",
};

/// Recognize only verified IDs and explicitly supported provider/resource prefixes.
pub fn official_model_metadata(model: Option<&str>) -> Option<OfficialModelMetadata> {
    let lower = model?.to_ascii_lowercase();
    let stripped = lower
        .strip_prefix("google/models/")
        .or_else(|| lower.strip_prefix("google/"))
        .or_else(|| lower.strip_prefix("models/"))
        .unwrap_or(&lower);
    (stripped == GEMINI_4_ARGON.id).then_some(GEMINI_4_ARGON)
}

fn strip_known_provider_prefix(s: &str) -> &str {
    if let Some(rest) = s
        .strip_prefix("google/models/")
        .or_else(|| s.strip_prefix("google/"))
        .or_else(|| s.strip_prefix("models/"))
        && rest.starts_with("gemini-")
    {
        return rest;
    }
    if let Some(rest) = s
        .strip_prefix("openai/")
        .or_else(|| s.strip_prefix("codex/"))
        && (rest.starts_with("gpt-")
            || rest == "o1"
            || rest == "o3"
            || rest == "o4"
            || rest.starts_with("o1-")
            || rest.starts_with("o3-")
            || rest.starts_with("o4-"))
    {
        return rest;
    }
    if let Some(rest) = s.strip_prefix("anthropic/")
        && rest.starts_with("claude-")
    {
        return rest;
    }
    if let Some(rest) = s.strip_prefix("deepseek/")
        && rest.starts_with("deepseek-")
    {
        return rest;
    }
    if let Some(rest) = s.strip_prefix("z-ai/").or_else(|| s.strip_prefix("zai/"))
        && rest.starts_with("glm-")
    {
        return rest;
    }
    if let Some(rest) = s.strip_prefix("xiaomi/")
        && rest.starts_with("mimo-")
    {
        return rest;
    }
    s
}

fn normalize_gemini_display(s: &str) -> Option<String> {
    let rest = s.strip_prefix("gemini ")?;
    let (version, name) = rest.split_once(' ')?;
    if version.is_empty()
        || !version
            .split('.')
            .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    if name.is_empty()
        || !name
            .split(' ')
            .all(|seg| !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_lowercase()))
    {
        return None;
    }
    Some(format!("gemini-{version}-{}", name.replace(' ', "-")))
}

fn normalize_claude_dotted_version(s: &str) -> Option<String> {
    for family in [
        "claude-opus-",
        "claude-sonnet-",
        "claude-haiku-",
        "claude-fable-",
        "claude-mythos-",
    ] {
        if let Some(rest) = s.strip_prefix(family) {
            let dot = rest.find('.')?;
            let major = &rest[..dot];
            if major.is_empty() || !major.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let after_dot = &rest[dot + 1..];
            let minor_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
            if minor_len == 0 {
                return None;
            }
            let tail = &after_dot[minor_len..];
            if !tail.is_empty() && !tail.starts_with('-') {
                return None;
            }
            let minor = &after_dot[..minor_len];
            return Some(format!("{family}{major}-{minor}{tail}"));
        }
    }
    None
}

fn strip_date_suffix(s: &str) -> &str {
    let bytes = s.as_bytes();
    // -YYYY-MM-DD (11 bytes)
    if bytes.len() > 11 {
        let start = bytes.len() - 11;
        if bytes[start] == b'-'
            && bytes[start + 1..start + 5].iter().all(u8::is_ascii_digit)
            && bytes[start + 5] == b'-'
            && bytes[start + 6..start + 8].iter().all(u8::is_ascii_digit)
            && bytes[start + 8] == b'-'
            && bytes[start + 9..start + 11].iter().all(u8::is_ascii_digit)
        {
            return &s[..start];
        }
    }
    // -YYYYMMDD (9 bytes)
    if bytes.len() > 9 {
        let start = bytes.len() - 9;
        if bytes[start] == b'-' && bytes[start + 1..].iter().all(u8::is_ascii_digit) {
            return &s[..start];
        }
    }
    s
}

/// Expand only known provider namespaces, official display names, and dated model snapshots.
pub fn price_model_ids(model: &str) -> Vec<String> {
    let lowered = model.trim().to_ascii_lowercase();
    let unprefixed = strip_known_provider_prefix(&lowered);
    let step1 = normalize_gemini_display(unprefixed).unwrap_or_else(|| unprefixed.to_owned());
    let id = normalize_claude_dotted_version(&step1).unwrap_or(step1);
    let base = if id.starts_with("gemini-") {
        id.clone()
    } else {
        strip_date_suffix(&id).to_owned()
    };
    let mut out = Vec::with_capacity(3);
    for candidate in [model.to_owned(), id, base] {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_gemini_4_argon_metadata() {
        let meta = official_model_metadata(Some("google/models/gemini-4-argon"));
        assert_eq!(meta.map(|m| m.capacity), Some(1_048_576));
        assert!(official_model_metadata(Some("gpt-5")).is_none());
    }

    #[test]
    fn expands_price_model_ids_identically_to_ts() {
        assert_eq!(
            price_model_ids("anthropic/claude-opus-4.6-20260501"),
            vec![
                "anthropic/claude-opus-4.6-20260501",
                "claude-opus-4-6-20260501",
                "claude-opus-4-6",
            ]
        );
        assert_eq!(
            price_model_ids("Gemini 4 Argon"),
            vec!["Gemini 4 Argon", "gemini-4-argon"]
        );
        assert_eq!(
            price_model_ids("openai/gpt-5.4-2026-03-05"),
            vec!["openai/gpt-5.4-2026-03-05", "gpt-5.4-2026-03-05", "gpt-5.4"]
        );
        // Gemini dates are NOT stripped.
        assert_eq!(
            price_model_ids("google/gemini-3.6-flash-20260101"),
            vec![
                "google/gemini-3.6-flash-20260101",
                "gemini-3.6-flash-20260101"
            ]
        );
    }
}
