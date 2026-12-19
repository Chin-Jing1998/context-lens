use crate::truncate::truncate_string;

fn is_control_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{0000}'..='\u{001F}'
            | '\u{007F}'..='\u{009F}'
            | '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{206A}'..='\u{206F}'
    )
}

/// Remove CSI (`\x1b[...`), OSC (`\x1b]...BEL|ST`), 2-byte ESC (`\x1b[@-Z\\-_]`),
/// C0/C1 controls, DEL, and Unicode bidi override/isolate characters.
pub fn sanitize_display_text(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut stripped_esc = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if bytes[i] == 0x1B && i + 1 < len {
            let next = bytes[i + 1];
            // CSI: \x1B\[[0-?]*[ -/]*[@-~]
            if next == b'[' {
                let mut j = i + 2;
                while j < len && (0x30..=0x3F).contains(&bytes[j]) {
                    j += 1;
                }
                while j < len && (0x20..=0x2F).contains(&bytes[j]) {
                    j += 1;
                }
                if j < len && (0x40..=0x7E).contains(&bytes[j]) {
                    i = j + 1;
                    continue;
                }
            }
            // OSC: \x1B\][^\x07\x1B]*(?:\x07|\x1B\\)
            if next == b']' {
                let mut j = i + 2;
                while j < len && bytes[j] != 0x07 && bytes[j] != 0x1B {
                    j += 1;
                }
                if j < len && bytes[j] == 0x07 {
                    i = j + 1;
                    continue;
                }
                if j + 1 < len && bytes[j] == 0x1B && bytes[j + 1] == b'\\' {
                    i = j + 2;
                    continue;
                }
            }
            // 2-byte ESC: \x1B[@-Z\\-_] (ASCII 0x40..=0x5A, 0x5C..=0x5F)
            if (0x40..=0x5A).contains(&next) || (0x5C..=0x5F).contains(&next) {
                i += 2;
                continue;
            }
        }
        // Copy one UTF-8 scalar
        if let Some(ch) = input[i..].chars().next() {
            if !is_control_or_bidi(ch) {
                stripped_esc.push(ch);
            }
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    stripped_esc
}

/// Sanitize, trim, and truncate untrusted text on a grapheme boundary (UTF-16 budget).
pub fn display_label(value: Option<&str>, max_len: usize, suffix: &str) -> String {
    match value {
        Some(text) => truncate_string(sanitize_display_text(text).trim(), max_len, suffix),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_csi_osc_controls_and_bidi() {
        let raw = "\x1b[31mRed\x1b[0m \x1b]8;;https://evil.test\x07link\x1b]8;;\x1b\\ a\u{202E}b\x00c\x7Fd";
        assert_eq!(sanitize_display_text(raw), "Red link abcd");
    }

    #[test]
    fn strips_two_byte_escape_and_keeps_plain_text() {
        let raw = "hello\x1bMworld\u{2066}x\u{2069}";
        assert_eq!(sanitize_display_text(raw), "helloworldx");
    }

    #[test]
    fn display_label_trims_and_truncates() {
        assert_eq!(display_label(Some("  hello world  "), 8, "…"), "hello w…");
        assert_eq!(display_label(None, 8, ""), "");
    }
}
