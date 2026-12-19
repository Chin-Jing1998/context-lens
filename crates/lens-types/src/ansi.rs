use regex::Regex;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

pub const RESET: &str = "\x1b[0m";
pub const DIM: &str = "\x1b[2m";
const OSC8_CLOSE: &str = "\x1b]8;;\x1b\\";

static RE_CONTROL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\p{Control}$").unwrap_or_else(|_| unreachable!()));
static RE_EXT_PICTO: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Extended_Pictographic}").unwrap_or_else(|_| unreachable!()));
static RE_MARK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\p{Mark}$").unwrap_or_else(|_| unreachable!()));
static RE_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r" \| | │ ").unwrap_or_else(|_| unreachable!()));

#[derive(Debug)]
struct Token<'a> {
    text: &'a str,
    escape: bool,
}

fn match_escape_at(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&0x1B) {
        return None;
    }
    let next = *bytes.get(start + 1)?;
    if next == b'[' {
        let mut j = start + 2;
        while j < bytes.len() && (0x30..=0x3F).contains(&bytes[j]) {
            j += 1;
        }
        while j < bytes.len() && (0x20..=0x2F).contains(&bytes[j]) {
            j += 1;
        }
        if j < bytes.len() && (0x40..=0x7E).contains(&bytes[j]) {
            return Some(j + 1);
        }
    } else if next == b']' {
        let mut j = start + 2;
        while j < bytes.len() && bytes[j] != 0x07 && bytes[j] != 0x1B {
            j += 1;
        }
        if j < bytes.len() && bytes[j] == 0x07 {
            return Some(j + 1);
        }
        if j + 1 < bytes.len() && bytes[j] == 0x1B && bytes[j + 1] == b'\\' {
            return Some(j + 2);
        }
    }
    None
}

fn tokenize(s: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let bytes = s.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B
            && let Some(end) = match_escape_at(s, i)
        {
            if i > start {
                tokens.push(Token {
                    text: &s[start..i],
                    escape: false,
                });
            }
            tokens.push(Token {
                text: &s[i..end],
                escape: true,
            });
            start = end;
            i = end;
            continue;
        }
        i += 1;
    }
    if start < s.len() {
        tokens.push(Token {
            text: &s[start..],
            escape: false,
        });
    }
    tokens
}

pub fn is_wide(cp: u32) -> bool {
    cp >= 0x1100
        && (cp <= 0x115F
            || cp == 0x2329
            || cp == 0x232A
            || ((0x2E80..=0xA4CF).contains(&cp) && cp != 0x303F)
            || (0xAC00..=0xD7A3).contains(&cp)
            || (0xF900..=0xFAFF).contains(&cp)
            || (0xFE10..=0xFE19).contains(&cp)
            || (0xFE30..=0xFE6F).contains(&cp)
            || (0xFF00..=0xFF60).contains(&cp)
            || (0xFFE0..=0xFFE6).contains(&cp)
            || (0x1F300..=0x1FAFF).contains(&cp)
            || (0x20000..=0x3FFFD).contains(&cp))
}

pub fn is_ambiguous(cp: u32) -> bool {
    (0x2010..=0x2027).contains(&cp)
        || (0x2030..=0x205E).contains(&cp)
        || (0x2190..=0x23FF).contains(&cp)
        || (0x2460..=0x24FF).contains(&cp)
        || (0x2500..=0x27BF).contains(&cp)
}

pub fn grapheme_width(grapheme: &str, ambiguous_wide: bool) -> usize {
    if RE_CONTROL.is_match(grapheme) {
        return 0;
    }
    if RE_EXT_PICTO.is_match(grapheme) {
        return 2;
    }
    let mut width = 0usize;
    let mut buf = [0u8; 4];
    for ch in grapheme.chars() {
        let cp = ch as u32;
        let ch_str = ch.encode_utf8(&mut buf);
        let is_modifier = RE_MARK.is_match(ch_str)
            || ch == '\u{200D}'
            || (0xFE00..=0xFE0F).contains(&cp)
            || (0xE0100..=0xE01EF).contains(&cp);
        if is_modifier {
            continue;
        }
        let w = if is_wide(cp) || (ambiguous_wide && is_ambiguous(cp)) {
            2
        } else {
            1
        };
        if w > width {
            width = w;
        }
    }
    width
}

/// Terminal cells taken by plain text (no escape sequences).
pub fn text_width(text: &str, ambiguous_wide: bool) -> usize {
    text.graphemes(true)
        .map(|g| grapheme_width(g, ambiguous_wide))
        .sum()
}

pub fn visible_width(s: &str, ambiguous_wide: bool) -> usize {
    tokenize(s)
        .into_iter()
        .filter(|t| !t.escape)
        .map(|t| text_width(t.text, ambiguous_wide))
        .sum()
}

pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for t in tokenize(s) {
        if !t.escape {
            out.push_str(t.text);
        }
    }
    out
}

fn slice_to_width(s: &str, width: usize, ambiguous_wide: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0usize;
    for token in tokenize(s) {
        if token.escape {
            result.push_str(token.text);
            continue;
        }
        for g in token.text.graphemes(true) {
            used += grapheme_width(g, ambiguous_wide);
            if used > width {
                return result;
            }
            result.push_str(g);
        }
    }
    result
}

fn osc8_url(escape: &str) -> Option<&str> {
    let rest = escape.strip_prefix("\x1b]8;;")?;
    rest.strip_suffix('\x07')
        .or_else(|| rest.strip_suffix("\x1b\\"))
}

fn close_open_hyperlink(s: &str) -> &'static str {
    let mut open = false;
    for token in tokenize(s) {
        if token.escape
            && let Some(url) = osc8_url(token.text)
        {
            open = !url.is_empty();
        }
    }
    if open { OSC8_CLOSE } else { "" }
}

pub fn truncate_to_width(s: &str, width: usize, ambiguous_wide: bool) -> String {
    if width == 0 || visible_width(s, ambiguous_wide) <= width {
        return s.to_owned();
    }
    let suffix = if width >= 3 {
        "...".to_owned()
    } else {
        ".".repeat(width)
    };
    let kept = slice_to_width(s, width.saturating_sub(suffix.len()), ambiguous_wide);
    let close = close_open_hyperlink(&kept);
    format!("{kept}{close}{suffix}{RESET}")
}

struct WrapPart<'a> {
    separator: &'a str,
    text: &'a str,
}

fn split_at_separators(line: &str) -> Vec<WrapPart<'_>> {
    let mut parts: Vec<WrapPart<'_>> = Vec::new();
    let mut separator = "";
    let mut part_start = 0usize;
    let mut offset = 0usize;
    let mut in_link = false;

    for token in tokenize(line) {
        if token.escape {
            if let Some(url) = osc8_url(token.text) {
                in_link = !url.is_empty();
            }
        } else if !in_link {
            for m in RE_SEPARATOR.find_iter(token.text) {
                let at = offset + m.start();
                parts.push(WrapPart {
                    separator,
                    text: &line[part_start..at],
                });
                separator = m.as_str();
                part_start = at + m.len();
            }
        }
        offset += token.text.len();
    }
    parts.push(WrapPart {
        separator,
        text: &line[part_start..],
    });
    parts
}

/// Wraps at the HUD's separators (` | ` or ` │ `), truncating any part that still overflows.
pub fn wrap_to_width(line: &str, width: usize, ambiguous_wide: bool) -> Vec<String> {
    if width == 0 || visible_width(line, ambiguous_wide) <= width {
        return vec![line.to_owned()];
    }
    let raw_parts = split_at_separators(line);
    // Merge leading "[model | provider]" badge parts so it never splits inside brackets.
    let mut owned_parts: Vec<(String, String)> = Vec::with_capacity(raw_parts.len());
    if !raw_parts.is_empty() {
        let first = strip_ansi(raw_parts[0].text);
        if first.trim_start().starts_with('[') && !first.contains(']') {
            let mut end = 1usize;
            while end < raw_parts.len() && !strip_ansi(raw_parts[end - 1].text).contains(']') {
                end += 1;
            }
            let mut badge = String::new();
            for p in &raw_parts[..end] {
                badge.push_str(p.separator);
                badge.push_str(p.text);
            }
            owned_parts.push((String::new(), badge));
            for p in &raw_parts[end..] {
                owned_parts.push((p.separator.to_owned(), p.text.to_owned()));
            }
        } else {
            for p in raw_parts {
                owned_parts.push((p.separator.to_owned(), p.text.to_owned()));
            }
        }
    }

    if owned_parts.len() <= 1 {
        return vec![truncate_to_width(line, width, ambiguous_wide)];
    }

    let mut lines = Vec::new();
    let mut current = owned_parts[0].1.clone();
    for (sep, text) in owned_parts.into_iter().skip(1) {
        let candidate = format!("{current}{sep}{text}");
        if visible_width(&candidate, ambiguous_wide) <= width {
            current = candidate;
            continue;
        }
        lines.push(truncate_to_width(&current, width, ambiguous_wide));
        current = text;
    }
    if !current.is_empty() {
        lines.push(truncate_to_width(&current, width, ambiguous_wide));
    }
    lines
}

/// Dim rule `width` cells wide; `─` is ambiguous-width so CJK terminals use half as many.
pub fn separator_line(width: usize, ambiguous_wide: bool) -> String {
    let cells_per_dash = if ambiguous_wide { 2 } else { 1 };
    let count = (width / cells_per_dash).max(1);
    format!("{DIM}{}{RESET}", "─".repeat(count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closes_osc8_hyperlink_on_truncation() {
        let line = "\x1b]8;;file:///tmp/very-long-folder\x1b\\very-long-folder\x1b]8;;\x1b\\";
        let cut = truncate_to_width(line, 10, false);
        assert!(cut.contains("\x1b]8;;\x1b\\..."));
        assert!(visible_width(&cut, false) <= 10);
    }

    #[test]
    fn ambiguous_width_respects_cjk_mode() {
        assert_eq!(text_width("█░─", false), 3);
        assert_eq!(text_width("█░─", true), 6);
    }

    #[test]
    fn preserves_model_provider_badge_when_wrapping() {
        let line = "[Opus | Bedrock] | my-project | extra-long-segment";
        let wrapped = wrap_to_width(line, 25, false);
        assert_eq!(wrapped[0], "[Opus | Bedrock]");
    }
}
