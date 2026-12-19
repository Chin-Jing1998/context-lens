use unicode_segmentation::UnicodeSegmentation;

/// Cut within the UTF-16 code-unit length budget without splitting grapheme clusters;
/// appends `suffix` when cut. Matches JS `String.length` + `Intl.Segmenter` behavior.
pub fn truncate_string(text: &str, max_len: usize, suffix: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let total_utf16: usize = text.chars().map(char::len_utf16).sum();
    if total_utf16 <= max_len {
        return text.to_owned();
    }
    let suffix_utf16: usize = suffix.chars().map(char::len_utf16).sum();
    let limit = max_len.saturating_sub(suffix_utf16);
    let mut used_utf16 = 0usize;
    let mut byte_end = 0usize;
    for grapheme in text.graphemes(true) {
        let g_utf16: usize = grapheme.chars().map(char::len_utf16).sum();
        if used_utf16 + g_utf16 > limit {
            break;
        }
        used_utf16 += g_utf16;
        byte_end += grapheme.len();
    }
    let mut out = String::with_capacity(byte_end + suffix.len());
    out.push_str(&text[..byte_end]);
    out.push_str(suffix);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_emoji_grapheme_clusters() {
        // "😀" is 2 UTF-16 units; "a😀b" is 4 UTF-16 units.
        assert_eq!(truncate_string("a😀b", 4, ""), "a😀b");
        assert_eq!(truncate_string("a😀b", 3, ""), "a😀");
        assert_eq!(truncate_string("a😀b", 2, ""), "a");
        assert_eq!(truncate_string("abcdef", 5, "..."), "ab...");
    }
}
