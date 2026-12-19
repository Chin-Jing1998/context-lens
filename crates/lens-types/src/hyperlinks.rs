use crate::sanitize::sanitize_display_text;
use url::Url;

/// Convert a filesystem path to a `file://` URL string (native targets only).
#[cfg(not(target_arch = "wasm32"))]
pub fn get_file_href(file_path: &str) -> Option<String> {
    let abs = if std::path::Path::new(file_path).is_absolute() {
        std::path::PathBuf::from(file_path)
    } else {
        std::env::current_dir().ok()?.join(file_path)
    };
    Url::from_file_path(abs).ok().map(|u| u.to_string())
}

#[cfg(target_arch = "wasm32")]
pub fn get_file_href(_file_path: &str) -> Option<String> {
    None
}

#[cfg(any(windows, test))]
fn raw_non_ascii(href: &str) -> String {
    let bytes = href.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(first) = decode_hex_pair(bytes[i + 1], bytes[i + 2])
            && first >= 0x80
        {
            let mut raw = vec![first];
            let mut j = i + 3;
            while j + 2 < bytes.len() && bytes[j] == b'%' {
                if let Some(b) = decode_hex_pair(bytes[j + 1], bytes[j + 2])
                    && b >= 0x80
                {
                    raw.push(b);
                    j += 3;
                } else {
                    break;
                }
            }
            if let Ok(decoded) = String::from_utf8(raw) {
                out.push_str(&sanitize_display_text(&decoded));
                i = j;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

#[cfg(any(windows, test))]
fn decode_hex_pair(a: u8, b: u8) -> Option<u8> {
    let hi = (a as char).to_digit(16)?;
    let lo = (b as char).to_digit(16)?;
    Some(((hi << 4) | lo) as u8)
}

/// Format `text` as an OSC 8 link when `uri` is a valid `https:` or `file:` URL.
pub fn safe_hyperlink(uri: Option<&str>, text: &str) -> String {
    let Some(uri) = uri else {
        return text.to_owned();
    };
    if uri.is_empty() {
        return text.to_owned();
    }
    let clean = sanitize_display_text(uri);
    let Ok(url) = Url::parse(&clean) else {
        return text.to_owned();
    };
    if !matches!(url.scheme(), "https" | "file") {
        return text.to_owned();
    }
    #[cfg(windows)]
    let href = if url.scheme() == "file" {
        raw_non_ascii(url.as_str())
    } else {
        url.as_str().to_owned()
    };
    #[cfg(not(windows))]
    let href = url.as_str().to_owned();

    format!("\x1b]8;;{href}\x1b\\{text}\x1b]8;;\x1b\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_only_https_and_file() {
        assert_eq!(
            safe_hyperlink(Some("https://github.com/a/b"), "repo"),
            "\x1b]8;;https://github.com/a/b\x1b\\repo\x1b]8;;\x1b\\"
        );
        assert_eq!(safe_hyperlink(Some("http://example.com"), "x"), "x");
        assert_eq!(safe_hyperlink(Some("javascript:alert(1)"), "x"), "x");
    }

    #[test]
    fn raw_non_ascii_decodes_utf8_percent_runs() {
        assert_eq!(
            raw_non_ascii("file:///C:/%E4%B8%AD%E6%96%87/a%20b"),
            "file:///C:/中文/a%20b"
        );
    }
}
