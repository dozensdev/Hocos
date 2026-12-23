//! Text encodings: Base64, hex, URL percent-encoding, HTML entities, unicode escapes.

const B64_STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const B64_URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64_encode_with(data: &[u8], table: &[u8; 64], pad: bool) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    let mut i = 0;
    while i + 3 <= data.len() {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8) | data[i + 2] as u32;
        out.push(table[(n >> 18) as usize & 63] as char);
        out.push(table[(n >> 12) as usize & 63] as char);
        out.push(table[(n >> 6) as usize & 63] as char);
        out.push(table[n as usize & 63] as char);
        i += 3;
    }
    let rem = data.len() - i;
    if rem == 1 {
        let n = (data[i] as u32) << 16;
        out.push(table[(n >> 18) as usize & 63] as char);
        out.push(table[(n >> 12) as usize & 63] as char);
        if pad {
            out.push_str("==");
        }
    } else if rem == 2 {
        let n = ((data[i] as u32) << 16) | ((data[i + 1] as u32) << 8);
        out.push(table[(n >> 18) as usize & 63] as char);
        out.push(table[(n >> 12) as usize & 63] as char);
        out.push(table[(n >> 6) as usize & 63] as char);
        if pad {
            out.push('=');
        }
    }
    out
}

pub fn base64_encode(data: &[u8]) -> String {
    b64_encode_with(data, B64_STD, true)
}

pub fn base64_encode_url(data: &[u8]) -> String {
    b64_encode_with(data, B64_URL, false)
}

fn b64_val(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Decode Base64 (standard or URL-safe, padding optional, whitespace ignored).
pub fn base64_decode(s: &str) -> Result<Vec<u8>, String> {
    let mut vals: Vec<u8> = Vec::with_capacity(s.len() * 3 / 4 + 3);
    let mut padding = 0usize;
    for c in s.bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            padding += 1;
            continue;
        }
        if padding > 0 {
            return Err("invalid base64: data after padding".into());
        }
        match b64_val(c) {
            Some(v) => vals.push(v),
            None => return Err(format!("invalid base64 character '{}' at position {}", c as char, vals.len())),
        }
    }
    if vals.len() % 4 == 1 {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    let mut i = 0;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12) | ((vals[i + 2] as u32) << 6) | vals[i + 3] as u32;
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    let rem = vals.len() - i;
    if rem == 2 {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
        out.push((n >> 16) as u8);
    } else if rem == 3 {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12) | ((vals[i + 2] as u32) << 6);
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
    }
    Ok(out)
}

pub fn hex_encode(data: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}

pub fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let clean: Vec<u8> = if clean.starts_with(b"0x") || clean.starts_with(b"0X") { clean[2..].to_vec() } else { clean };
    if clean.len() % 2 != 0 {
        return Err("invalid hex: odd number of digits".into());
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    for pair in clean.chunks_exact(2) {
        let hi = hex_digit(pair[0]).ok_or_else(|| format!("invalid hex digit '{}'", pair[0] as char))?;
        let lo = hex_digit(pair[1]).ok_or_else(|| format!("invalid hex digit '{}'", pair[1] as char))?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Percent-encode a URL component (RFC 3986 unreserved characters are kept).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for &b in s.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

/// Form-style encoding: spaces become '+'.
pub fn url_encode_form(s: &str) -> String {
    url_encode(s).replace("%20", "+")
}

pub fn url_decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err("invalid percent-encoding: truncated escape".into());
                }
                let hi = hex_digit(bytes[i + 1]).ok_or("invalid percent-encoding: bad hex digit")?;
                let lo = hex_digit(bytes[i + 2]).ok_or("invalid percent-encoding: bad hex digit")?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "decoded URL is not valid UTF-8".to_string())
}

const ENTITIES: &[(&str, char)] = &[
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", '\u{a0}'),
    ("copy", '©'), ("reg", '®'), ("trade", '™'), ("hellip", '…'), ("mdash", '—'), ("ndash", '–'),
    ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'), ("rdquo", '”'), ("bull", '•'), ("middot", '·'),
    ("euro", '€'), ("pound", '£'), ("yen", '¥'), ("cent", '¢'), ("times", '×'), ("divide", '÷'),
    ("deg", '°'), ("plusmn", '±'), ("frac12", '½'), ("frac14", '¼'), ("frac34", '¾'),
    ("laquo", '«'), ("raquo", '»'), ("sect", '§'), ("para", '¶'), ("larr", '←'), ("rarr", '→'),
    ("uarr", '↑'), ("darr", '↓'), ("harr", '↔'), ("check", '✓'), ("cross", '✗'), ("star", '☆'),
];

pub fn html_encode(s: &str, encode_non_ascii: bool) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if encode_non_ascii && !c.is_ascii() => out.push_str(&format!("&#{};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn html_decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let semi = after.find(';');
        let mut decoded = false;
        if let Some(end) = semi {
            if end > 0 && end <= 12 {
                let name = &after[..end];
                if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                    if let Ok(v) = u32::from_str_radix(hex, 16) {
                        if let Some(c) = char::from_u32(v) {
                            out.push(c);
                            decoded = true;
                        }
                    }
                } else if let Some(dec) = name.strip_prefix('#') {
                    if let Ok(v) = dec.parse::<u32>() {
                        if let Some(c) = char::from_u32(v) {
                            out.push(c);
                            decoded = true;
                        }
                    }
                } else if let Some((_, c)) = ENTITIES.iter().find(|(n, _)| *n == name) {
                    out.push(*c);
                    decoded = true;
                }
                if decoded {
                    rest = &after[end + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Escape non-ASCII and control characters as `\uXXXX` (JS style) or `\u{...}`.
pub fn unicode_escape(s: &str, style: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        let code = c as u32;
        match style {
            "json" | "js" if c == '"' => out.push_str("\\\""),
            "json" | "js" if c == '\\' => out.push_str("\\\\"),
            "json" | "js" if c == '\n' => out.push_str("\\n"),
            "json" | "js" if c == '\r' => out.push_str("\\r"),
            "json" | "js" if c == '\t' => out.push_str("\\t"),
            "bbcode" if c.is_ascii() => out.push(c),
            _ => {
                if c.is_ascii() && !c.is_control() && style != "all" {
                    out.push(c);
                } else if code <= 0xFFFF {
                    match style {
                        "rust" => out.push_str(&format!("\\u{{{:x}}}", code)),
                        _ => out.push_str(&format!("\\u{:04x}", code)),
                    }
                } else {
                    // surrogate pair for js/json style
                    if style == "rust" {
                        out.push_str(&format!("\\u{{{:x}}}", code));
                    } else {
                        let v = code - 0x10000;
                        out.push_str(&format!("\\u{:04x}\\u{:04x}", 0xD800 + (v >> 10), 0xDC00 + (v & 0x3FF)));
                    }
                }
            }
        }
    }
    out
}

/// Unescape `\uXXXX`, `\u{...}`, `\xXX`, `\n`, `\t`, `\r`, `\\`, `\"`, `\'`.
pub fn unicode_unescape(s: &str) -> Result<String, String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= chars.len() {
            return Err("trailing backslash".into());
        }
        match chars[i] {
            'n' => { out.push('\n'); i += 1; }
            'r' => { out.push('\r'); i += 1; }
            't' => { out.push('\t'); i += 1; }
            'b' => { out.push('\u{08}'); i += 1; }
            'f' => { out.push('\u{0c}'); i += 1; }
            '0' => { out.push('\0'); i += 1; }
            '\\' => { out.push('\\'); i += 1; }
            '"' => { out.push('"'); i += 1; }
            '\'' => { out.push('\''); i += 1; }
            '/' => { out.push('/'); i += 1; }
            'x' => {
                if i + 2 >= chars.len() {
                    return Err("truncated \\x escape".into());
                }
                let hex: String = chars[i + 1..i + 3].iter().collect();
                let v = u32::from_str_radix(&hex, 16).map_err(|_| "invalid \\x escape".to_string())?;
                out.push(char::from_u32(v).ok_or("invalid code point")?);
                i += 3;
            }
            'u' => {
                if i + 1 < chars.len() && chars[i + 1] == '{' {
                    let end = chars[i + 2..].iter().position(|&c| c == '}').ok_or("unterminated \\u{...}")? + i + 2;
                    let hex: String = chars[i + 2..end].iter().collect();
                    let v = u32::from_str_radix(&hex, 16).map_err(|_| "invalid \\u{...} escape".to_string())?;
                    out.push(char::from_u32(v).ok_or("invalid code point")?);
                    i = end + 1;
                } else {
                    if i + 4 >= chars.len() {
                        return Err("truncated \\u escape".into());
                    }
                    let hex: String = chars[i + 1..i + 5].iter().collect();
                    let v = u32::from_str_radix(&hex, 16).map_err(|_| "invalid \\u escape".to_string())?;
                    i += 5;
                    if (0xD800..0xDC00).contains(&v) {
                        // try to combine with a following low surrogate
                        if i + 5 < chars.len() && chars[i] == '\\' && chars[i + 1] == 'u' {
                            let hex2: String = chars[i + 2..i + 6].iter().collect();
                            if let Ok(lo) = u32::from_str_radix(&hex2, 16) {
                                if (0xDC00..0xE000).contains(&lo) {
                                    let cp = 0x10000 + ((v - 0xD800) << 10) + (lo - 0xDC00);
                                    out.push(char::from_u32(cp).ok_or("invalid surrogate pair")?);
                                    i += 6;
                                    continue;
                                }
                            }
                        }
                        return Err("unpaired high surrogate".into());
                    }
                    out.push(char::from_u32(v).ok_or("invalid code point")?);
                }
            }
            other => return Err(format!("unknown escape sequence '\\{}'", other)),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        for data in [&b""[..], b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", &[0u8, 255, 128, 1]] {
            let e = base64_encode(data);
            assert_eq!(base64_decode(&e).unwrap(), data);
            let u = base64_encode_url(data);
            assert_eq!(base64_decode(&u).unwrap(), data);
        }
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_decode("Zm9v\nYmFy").unwrap(), b"foobar");
        assert!(base64_decode("!!!").is_err());
    }

    #[test]
    fn hex_and_url() {
        assert_eq!(hex_encode(b"Hi\xff"), "4869ff");
        assert_eq!(hex_decode("4869FF").unwrap(), b"Hi\xff");
        assert!(hex_decode("abc").is_err());
        assert_eq!(url_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
        assert_eq!(url_decode("a%20b%26c%3Dd%2F%C3%A9+").unwrap(), "a b&c=d/é ");
    }

    #[test]
    fn html_entities() {
        assert_eq!(html_encode("<a href=\"x\">&'</a>", false), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;");
        assert_eq!(html_decode("&lt;p&gt;Hi &amp; &#233; &#x1F600; &nbsp;&hellip;&lt;/p&gt;"), "<p>Hi & é 😀 \u{a0}…</p>");
        assert_eq!(html_decode("a &unknown; b"), "a &unknown; b");
    }

    #[test]
    fn unicode_escapes() {
        assert_eq!(unicode_escape("héllo\n", "js"), "h\\u00e9llo\\n");
        assert_eq!(unicode_escape("é", "rust"), "\\u{e9}");
        assert_eq!(unicode_unescape("h\\u00e9llo\\n\\u{1F600}\\x41").unwrap(), "héllo\n😀A");
        assert_eq!(unicode_unescape("\\ud83d\\ude00").unwrap(), "😀");
        assert!(unicode_unescape("\\ud83d").is_err());
    }
}
