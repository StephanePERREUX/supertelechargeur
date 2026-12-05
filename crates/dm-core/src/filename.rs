//! Picking a safe local file name that is valid on Windows, macOS and Linux.

use percent_encoding::percent_decode_str;

const FALLBACK: &str = "download";
const MAX_CHARS: usize = 200;

/// Extracts the file name from a `Content-Disposition` header value.
/// `filename*=` (RFC 5987) wins over the plain `filename=`.
pub fn from_content_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    for param in value.split(';').map(str::trim) {
        let Some((key, val)) = param.split_once('=') else {
            continue;
        };
        let val = val.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "filename*" => {
                // charset'lang'percent-encoded-value
                let encoded = val.rsplit('\'').next().unwrap_or(val);
                let decoded = percent_decode_str(encoded).decode_utf8_lossy();
                if !decoded.is_empty() {
                    return Some(decoded.into_owned());
                }
            }
            "filename" => {
                let unquoted = val.trim_matches('"');
                if !unquoted.is_empty() {
                    plain = Some(unquoted.to_owned());
                }
            }
            _ => {}
        }
    }
    plain
}

/// Extracts the last path segment of a URL, percent-decoded.
pub fn from_url(url: &reqwest::Url) -> Option<String> {
    let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
    Some(percent_decode_str(last).decode_utf8_lossy().into_owned())
}

/// Makes `name` safe to create on every supported platform: no directory
/// components, no characters Windows rejects, no reserved device names.
pub fn sanitize(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(MAX_CHARS)
        .collect();
    let cleaned = cleaned
        .trim()
        .trim_end_matches('.')
        .trim_start_matches('.')
        .trim();
    if cleaned.is_empty() {
        return FALLBACK.to_owned();
    }
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or(cleaned)
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{cleaned}")
    } else {
        cleaned.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition() {
        assert_eq!(
            from_content_disposition(r#"attachment; filename="a b.zip""#).as_deref(),
            Some("a b.zip")
        );
        assert_eq!(
            from_content_disposition(
                "attachment; filename=x.bin; filename*=UTF-8''%C3%A9t%C3%A9.txt"
            )
            .as_deref(),
            Some("été.txt")
        );
        assert_eq!(from_content_disposition("inline"), None);
    }

    #[test]
    fn sanitizing() {
        assert_eq!(sanitize("../../etc/passwd"), "passwd");
        assert_eq!(sanitize(r"C:\Windows\a?b*.txt"), "a_b_.txt");
        assert_eq!(sanitize("con.txt"), "_con.txt");
        assert_eq!(sanitize("COM1"), "_COM1");
        assert_eq!(sanitize("name. "), "name");
        assert_eq!(sanitize(".."), "download");
        assert_eq!(sanitize(""), "download");
    }
}
