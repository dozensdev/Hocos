//! Text utilities: case conversion, counts, sentence/paragraph splitting,
//! extraction, similarity, chunking, truncation, templates, normalization.

use hocos_core::json::Value;
use hocos_core::util::{get_path, scalar_string};

// ---------------------------------------------------------------------------
// Case conversion
// ---------------------------------------------------------------------------

/// Split text into lowercase words on separators and camelCase boundaries.
pub fn words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    let is_sep = |c: char| !c.is_alphanumeric();
    for (i, &c) in chars.iter().enumerate() {
        if is_sep(c) {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if !cur.is_empty() && c.is_uppercase() {
            let prev = chars[i - 1];
            let next_lower = chars.get(i + 1).map(|n| n.is_lowercase()).unwrap_or(false);
            if prev.is_lowercase() || prev.is_ascii_digit() || (prev.is_uppercase() && next_lower) {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.extend(c.to_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn to_snake(s: &str) -> String {
    words(s).join("_")
}
pub fn to_kebab(s: &str) -> String {
    words(s).join("-")
}
pub fn to_constant(s: &str) -> String {
    words(s).join("_").to_uppercase()
}
pub fn to_camel(s: &str) -> String {
    let w = words(s);
    let mut out = String::new();
    for (i, word) in w.iter().enumerate() {
        if i == 0 {
            out.push_str(word);
        } else {
            out.extend(capitalize(word).chars());
        }
    }
    out
}
pub fn to_pascal(s: &str) -> String {
    words(s).iter().map(|w| capitalize(w)).collect()
}
pub fn capitalize(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(first) => first.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}
pub fn to_title(s: &str) -> String {
    words(s).iter().map(|w| capitalize(w)).collect::<Vec<_>>().join(" ")
}
pub fn to_sentence(s: &str) -> String {
    let w = words(s);
    let mut out = w.join(" ");
    if let Some(first) = out.get(0..1) {
        out = format!("{}{}", first.to_uppercase(), &out[1..]);
    }
    out
}

pub fn apply_case(s: &str, mode: &str) -> Result<String, String> {
    Ok(match mode.to_ascii_lowercase().as_str() {
        "lower" | "lowercase" => s.to_lowercase(),
        "upper" | "uppercase" => s.to_uppercase(),
        "title" | "title_case" => to_title(s),
        "sentence" | "sentence_case" => to_sentence(s),
        "snake" | "snake_case" => to_snake(s),
        "kebab" | "kebab_case" | "dash" => to_kebab(s),
        "camel" | "camel_case" => to_camel(s),
        "pascal" | "pascal_case" => to_pascal(s),
        "constant" | "constant_case" | "screaming" => to_constant(s),
        "toggle" => s.chars().map(|c| if c.is_lowercase() { c.to_uppercase().next().unwrap_or(c) } else { c.to_lowercase().next().unwrap_or(c) }).collect(),
        other => return Err(format!("unknown case mode '{}': use upper, lower, title, sentence, snake, kebab, camel, pascal, constant or toggle", other)),
    })
}

// ---------------------------------------------------------------------------
// Counts & splitting
// ---------------------------------------------------------------------------

pub fn count_words(s: &str) -> usize {
    s.split_whitespace().filter(|t| t.chars().any(|c| c.is_alphanumeric())).count()
}

pub fn count_sentences(s: &str) -> usize {
    sentences(s).len()
}

pub fn sentences(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?') {
            let next = chars.get(i + 1).copied();
            let next_ws = next.map(|n| n.is_whitespace()).unwrap_or(true);
            let dot_abbrev = c == '.' && cur.split_whitespace().last().map(|w| w.len() <= 3 && w.chars().next().map(|f| f.is_uppercase()).unwrap_or(false)).unwrap_or(false) && !cur.ends_with("...");
            if next_ws && !dot_abbrev {
                let t = cur.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
                cur.clear();
            }
        }
    }
    let t = cur.trim();
    if !t.is_empty() {
        out.push(t.to_string());
    }
    out
}

pub fn paragraphs(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in s.lines() {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                out.push(cur.join("\n"));
                cur.clear();
            }
        } else {
            cur.push(line);
        }
    }
    if !cur.is_empty() {
        out.push(cur.join("\n"));
    }
    out
}

pub fn word_counts(s: &str) -> Value {
    let chars: Vec<char> = s.chars().collect();
    let lines = if s.is_empty() { 0 } else { s.lines().count() };
    let paragraph_count = paragraphs(s).len();
    let sentence_count = count_sentences(s);
    let word_count = count_words(s);
    let no_spaces = chars.iter().filter(|c| !c.is_whitespace()).count();
    let reading_minutes = word_count as f64 / 200.0;
    Value::obj(vec![
        ("words", Value::from(word_count)),
        ("characters", Value::from(chars.len())),
        ("characters_no_spaces", Value::from(no_spaces)),
        ("lines", Value::from(lines)),
        ("sentences", Value::from(sentence_count)),
        ("paragraphs", Value::from(paragraph_count)),
        ("reading_time_minutes", Value::from((reading_minutes * 10.0).round() / 10.0)),
    ])
}

// ---------------------------------------------------------------------------
// Extraction
// ---------------------------------------------------------------------------

/// Practical email syntax validation (RFC 5322 subset).
pub fn valid_email(s: &str) -> bool {
    if s.len() > 254 || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = s.rsplit_once('@') else {
        return false;
    };
    if local.is_empty() || local.len() > 64 || domain.is_empty() || domain.len() > 253 {
        return false;
    }
    if local.starts_with('.') || local.ends_with('.') || local.contains("..") {
        return false;
    }
    if !local.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '\'')) {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return false;
        }
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2 && (tld.chars().all(|c| c.is_ascii_alphabetic()) || tld.starts_with("xn--"))
}

pub fn extract_emails(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for token in s.split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '<' | '>' | '(' | ')' | '"' | '\'' | '[' | ']')) {
        let t = token.trim_matches(|c: char| matches!(c, '.' | ':' | '!' | '?' | ')' | '('));
        let t = t.strip_prefix("mailto:").unwrap_or(t);
        if t.contains('@') && valid_email(t) && !out.iter().any(|e| e == t) {
            out.push(t.to_string());
        }
    }
    out
}

pub fn extract_urls(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = s;
    while let Some(pos) = rest.find("http") {
        let tail = &rest[pos..];
        if tail.starts_with("http://") || tail.starts_with("https://") {
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | ',' | ';'))
                .unwrap_or(tail.len());
            let url = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
            let decoded = url.replace("&amp;", "&");
            if decoded.len() > 10 && !out.contains(&decoded) {
                out.push(decoded);
            }
            rest = &tail[end.max(1)..];
        } else {
            rest = &tail[4..];
        }
    }
    out
}

pub fn extract_ips(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_hexdigit() || c == '.' || c == ':' {
            cur.push(c);
        } else {
            if !cur.is_empty() {
                let t = cur.trim_end_matches('.').trim_start_matches('.');
                if (t.matches('.').count() == 3 && t.parse::<std::net::Ipv4Addr>().is_ok())
                    || (t.contains(':') && t.parse::<std::net::Ipv6Addr>().is_ok())
                {
                    if !out.contains(&t.to_string()) {
                        out.push(t.to_string());
                    }
                }
                cur.clear();
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Similarity, chunking, truncation, wrapping
// ---------------------------------------------------------------------------

fn tokens_lower(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

pub fn jaccard(a: &str, b: &str) -> f64 {
    let sa: std::collections::HashSet<String> = tokens_lower(a).into_iter().collect();
    let sb: std::collections::HashSet<String> = tokens_lower(b).into_iter().collect();
    if sa.is_empty() && sb.is_empty() {
        return 1.0;
    }
    let inter = sa.intersection(&sb).count() as f64;
    let union = sa.union(&sb).count() as f64;
    inter / union
}

pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// Split text into chunks of at most `size` characters, preferring word
/// boundaries, with `overlap` characters of overlap between consecutive chunks.
pub fn chunk_text(s: &str, size: usize, overlap: usize) -> Vec<String> {
    let size = size.max(1);
    let overlap = overlap.min(size.saturating_sub(1));
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= size {
        return if chars.is_empty() { Vec::new() } else { vec![s.to_string()] };
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut end = (start + size).min(chars.len());
        if end < chars.len() {
            // Prefer to break at whitespace within the last 25% of the window.
            let window_start = start + size * 3 / 4;
            if let Some(pos) = (window_start..end).rev().find(|&i| chars[i].is_whitespace()) {
                if pos > start {
                    end = pos + 1;
                }
            }
        }
        let piece: String = chars[start..end].iter().collect();
        out.push(piece.trim_end().to_string());
        if end >= chars.len() {
            break;
        }
        let next = end.saturating_sub(overlap);
        start = if next <= start { end } else { next };
        // Avoid starting directly on whitespace.
        while start < chars.len() && chars[start].is_whitespace() && start > end.saturating_sub(overlap) {
            start += 1;
        }
        if out.len() > 1_000_000 {
            break;
        }
    }
    out
}

pub fn truncate(s: &str, max_chars: usize, suffix: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(suffix.chars().count());
    let mut cut = keep;
    // Prefer word boundary.
    if cut > 0 && !chars[cut - 1].is_whitespace() && chars.get(cut).map(|c| !c.is_whitespace()).unwrap_or(false) {
        if let Some(pos) = chars[..cut].iter().rposition(|c| c.is_whitespace()) {
            if pos > keep / 2 {
                cut = pos;
            }
        }
    }
    let head: String = chars[..cut].iter().collect();
    format!("{}{}", head.trim_end(), suffix)
}

pub fn wrap_text(s: &str, width: usize) -> String {
    let width = width.max(4);
    let mut out = String::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            if line.is_empty() {
                line.push_str(word);
            } else if line.chars().count() + 1 + word.chars().count() <= width {
                line.push(' ');
                line.push_str(word);
            } else {
                out.push_str(&line);
                out.push('\n');
                line = word.to_string();
            }
        }
        out.push_str(&line);
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------------------
// Normalization (practical, not full Unicode UAX #15)
// ---------------------------------------------------------------------------

pub fn normalize_text(s: &str, mode: &str) -> Result<String, String> {
    match mode.to_ascii_lowercase().as_str() {
        "whitespace" | "spaces" => Ok(s.split_whitespace().collect::<Vec<_>>().join(" ")),
        "zero_width" | "clean" => Ok(s
            .chars()
            .filter(|c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{2060}'))
            .map(|c| match c {
                '\u{00A0}' | '\u{2007}' | '\u{202F}' => ' ',
                '\u{2018}' | '\u{2019}' => '\'',
                '\u{201C}' | '\u{201D}' => '"',
                '\u{2013}' | '\u{2014}' => '-',
                c => c,
            })
            .collect()),
        "nfkc" | "width" => Ok(s
            .chars()
            .filter(|c| !matches!(c, '\u{200B}' | '\u{FEFF}'))
            .map(|c| {
                let u = c as u32;
                if (0xFF01..=0xFF5E).contains(&u) {
                    char::from_u32(u - 0xFEE0).unwrap_or(c)
                } else if u == 0x3000 || u == 0x00A0 {
                    ' '
                } else {
                    c
                }
            })
            .collect()),
        "ascii" => Ok(s
            .chars()
            .map(|c| match c {
                'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
                'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'A',
                'ç' => 'c', 'Ç' => 'C',
                'è' | 'é' | 'ê' | 'ë' => 'e', 'È' | 'É' | 'Ê' | 'Ë' => 'E',
                'ì' | 'í' | 'î' | 'ï' => 'i', 'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
                'ñ' => 'n', 'Ñ' => 'N',
                'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o', 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'O',
                'ù' | 'ú' | 'û' | 'ü' => 'u', 'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
                'ý' | 'ÿ' => 'y', 'Ý' | 'Ÿ' => 'Y',
                'ß' => 's', 'æ' | 'Æ' => 'a', 'œ' | 'Œ' => 'o',
                c if c.is_ascii() => c,
                _ => '?',
            })
            .collect()),
        "strip_control" => Ok(s.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')).collect()),
        other => Err(format!("unknown normalize mode '{}': use whitespace, zero_width, nfkc, ascii or strip_control", other)),
    }
}

// ---------------------------------------------------------------------------
// Template rendering
// ---------------------------------------------------------------------------

/// Render a tiny template language:
/// `{{path}}` (dotted lookup, optional filters `|upper|lower|trim|json|length`),
/// `{{#if path}}...{{else}}...{{/if}}`, `{{#each path}}...{{/each}}` (with `this`,
/// `@index` and field access), and `{{! comments }}`.
pub fn render_template(template: &str, data: &Value) -> Result<String, String> {
    let out = render_block(template, data, 0)?;
    Ok(out.0)
}

fn find_tag_end(s: &str, from: usize) -> Option<usize> {
    s[from..].find("}}").map(|p| from + p)
}

fn render_block(s: &str, data: &Value, depth: usize) -> Result<(String, usize), String> {
    if depth > 32 {
        return Err("template nesting is too deep (max 32)".into());
    }
    let mut out = String::new();
    let mut i = 0usize;
    while i < s.len() {
        let Some(open) = s[i..].find("{{").map(|p| i + p) else {
            out.push_str(&s[i..]);
            break;
        };
        out.push_str(&s[i..open]);
        let Some(close) = find_tag_end(s, open + 2) else {
            return Err("unterminated template tag '{{'".into());
        };
        let tag = s[open + 2..close].trim();
        let after = close + 2;
        if tag.starts_with('!') {
            i = after;
            continue;
        }
        if let Some(rest) = tag.strip_prefix("#if ") {
            let cond_key = rest.trim();
            // Find the matching {{else}} / {{/if}} with nesting.
            let mut level = 1usize;
            let mut j = after;
            let mut else_range: Option<(usize, usize)> = None;
            let mut end_range: Option<usize> = None;
            while j < s.len() {
                let Some(o) = s[j..].find("{{").map(|p| j + p) else { break };
                let Some(c) = find_tag_end(s, o + 2) else { return Err("unterminated template tag".into()); };
                let t = s[o + 2..c].trim();
                if t.starts_with("#if ") || t.starts_with("#each ") {
                    level += 1;
                } else if t == "/if" || t == "/each" {
                    level -= 1;
                    if level == 0 {
                        end_range = Some(o);
                        break;
                    }
                } else if t == "else" && level == 1 {
                    else_range = Some((o, c + 2));
                }
                j = c + 2;
            }
            let end = end_range.ok_or("template: missing {{/if}}")?;
            let body_end = else_range.map(|(o, _)| o).unwrap_or(end);
            let truthy = truthy_value(get_path(data, cond_key.trim_start_matches("this.")).unwrap_or(&Value::Null));
            let rendered = if truthy {
                render_block(&s[after..body_end], data, depth + 1)?.0
            } else if let Some((_, else_end)) = else_range {
                render_block(&s[else_end..end], data, depth + 1)?.0
            } else {
                String::new()
            };
            out.push_str(&rendered);
            i = end + "{{/if}}".len().min(s.len() - end);
            continue;
        }
        if let Some(rest) = tag.strip_prefix("#each ") {
            let list_key = rest.trim();
            let mut level = 1usize;
            let mut j = after;
            let mut end_range: Option<usize> = None;
            while j < s.len() {
                let Some(o) = s[j..].find("{{").map(|p| j + p) else { break };
                let Some(c) = find_tag_end(s, o + 2) else { return Err("unterminated template tag".into()); };
                let t = s[o + 2..c].trim();
                if t.starts_with("#if ") || t.starts_with("#each ") {
                    level += 1;
                } else if t == "/if" || t == "/each" {
                    level -= 1;
                    if level == 0 {
                        end_range = Some(o);
                        break;
                    }
                }
                j = c + 2;
            }
            let end = end_range.ok_or("template: missing {{/each}}")?;
            let items: Vec<Value> = match get_path(data, list_key) {
                Some(Value::Arr(a)) => a.clone(),
                Some(Value::Obj(o)) => o.iter().map(|(k, v)| Value::obj(vec![("key", Value::from(k.as_str())), ("value", v.clone())])).collect(),
                Some(_) => Vec::new(),
                None => Vec::new(),
            };
            let body = &s[after..end];
            for (idx, item) in items.iter().enumerate() {
                // Make fields of the item directly accessible, plus `this` and `@index`.
                let ctx = match item {
                    Value::Obj(pairs) => {
                        let mut p = pairs.clone();
                        p.push(("this".into(), item.clone()));
                        p.push(("@index".into(), Value::from(idx)));
                        Value::Obj(p)
                    }
                    other => Value::obj(vec![("this", other.clone()), ("@index", Value::from(idx))]),
                };
                out.push_str(&render_block(body, &ctx, depth + 1)?.0);
            }
            i = end + "{{/each}}".len().min(s.len() - end);
            continue;
        }
        if tag == "else" || tag == "/if" || tag == "/each" {
            return Err(format!("template: unexpected tag '{{{{{}}}}}'", tag));
        }
        // Interpolation
        out.push_str(&eval_tag(tag, data)?);
        i = after;
    }
    Ok((out, i))
}

fn truthy_value(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Num(n) => n.as_f64() != 0.0,
        Value::Str(s) => !s.is_empty(),
        Value::Arr(a) => !a.is_empty(),
        Value::Obj(o) => !o.is_empty(),
    }
}

fn eval_tag(tag: &str, data: &Value) -> Result<String, String> {
    let mut parts = tag.split('|');
    let path = parts.next().unwrap_or("").trim();
    let mut val: Value = if path == "this" || path == "." {
        data.clone()
    } else if let Some(rest) = path.strip_prefix("this.") {
        get_path(data, rest).cloned().unwrap_or(Value::Null)
    } else {
        get_path(data, path).cloned().unwrap_or(Value::Null)
    };
    for filter in parts {
        let f = filter.trim();
        let s = scalar_string(&val);
        val = match f {
            "upper" => Value::Str(s.to_uppercase()),
            "lower" => Value::Str(s.to_lowercase()),
            "trim" => Value::Str(s.trim().to_string()),
            "json" => Value::Str(val.to_json()),
            "length" => Value::from(match &val {
                Value::Arr(a) => a.len(),
                Value::Obj(o) => o.len(),
                Value::Str(s) => s.chars().count(),
                _ => 0,
            }),
            other => return Err(format!("unknown template filter '{}' (use upper, lower, trim, json, length)", other)),
        };
    }
    Ok(scalar_string(&val))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    #[test]
    fn case_conversions() {
        assert_eq!(to_snake("HelloWorld foo-bar"), "hello_world_foo_bar");
        assert_eq!(to_kebab("HTTPServerURL"), "http-server-url");
        assert_eq!(to_camel("hello world example"), "helloWorldExample");
        assert_eq!(to_pascal("hello world"), "HelloWorld");
        assert_eq!(to_constant("api key value"), "API_KEY_VALUE");
        assert_eq!(to_title("the quick brown fox"), "The Quick Brown Fox");
        assert_eq!(apply_case("HELLO world", "lower").unwrap(), "hello world");
        assert_eq!(apply_case("abc", "unknown").is_err(), true);
    }

    #[test]
    fn counts_and_splits() {
        let text = "First sentence. Second one! Third?\n\nNew paragraph here.";
        assert_eq!(count_words(text), 8);
        assert_eq!(sentences(text).len(), 4);
        assert_eq!(paragraphs(text).len(), 2);
        let wc = word_counts(text);
        assert_eq!(wc.get_i64("lines"), Some(3));
        assert_eq!(wc.get_i64("paragraphs"), Some(2));
        assert_eq!(wc.get_i64("sentences"), Some(4));
    }

    #[test]
    fn extraction() {
        let text = "Contact me at ada@example.com or bob@test.org. See https://example.com/a?b=1&c=2 and http://x.io. IPs: 192.168.1.1 and ::1.";
        let emails = extract_emails(text);
        assert!(emails.contains(&"ada@example.com".to_string()));
        assert!(emails.contains(&"bob@test.org".to_string()));
        let urls = extract_urls(text);
        assert!(urls.contains(&"https://example.com/a?b=1&c=2".to_string()));
        assert!(urls.contains(&"http://x.io".to_string()));
        let ips = extract_ips(text);
        assert!(ips.contains(&"192.168.1.1".to_string()));
        assert!(ips.contains(&"::1".to_string()));
    }

    #[test]
    fn chunk_truncate_wrap() {
        let text = "one two three four five six seven eight nine ten";
        let chunks = chunk_text(text, 15, 4);
        assert!(chunks.len() >= 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= 15));
        assert_eq!(chunk_text("short", 100, 10), vec!["short"]);
        assert_eq!(truncate("hello wonderful world", 12, "..."), "hello...");
        assert_eq!(truncate("short", 10, "..."), "short");
        let wrapped = wrap_text("the quick brown fox jumps over the lazy dog", 12);
        assert!(wrapped.lines().all(|l| l.chars().count() <= 12));
    }

    #[test]
    fn similarity_and_normalize() {
        assert!((jaccard("the cat sat", "the cat sat down") - 0.75).abs() < 1e-9);
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(normalize_text("ＡＢＣ\u{200b}  hello", "nfkc").unwrap(), "ABC  hello");
        assert_eq!(normalize_text("café naïve", "ascii").unwrap(), "cafe naive");
        assert_eq!(normalize_text("a\u{200b}b", "zero_width").unwrap(), "ab");
        assert_eq!(normalize_text("a\n\nb", "strip_control").unwrap(), "a\n\nb");
    }

    #[test]
    fn templates() {
        let data = jparse(r#"{"name":"Ada","items":[{"title":"one","qty":2},{"title":"two","qty":5}],"active":true,"n":0}"#).unwrap();
        assert_eq!(render_template("Hello {{name|upper}}!", &data).unwrap(), "Hello ADA!");
        assert_eq!(
            render_template("{{#each items}}{{@index}}:{{title}}x{{qty}};{{/each}}", &data).unwrap(),
            "0:onex2;1:twox5;"
        );
        assert_eq!(render_template("{{#if active}}yes{{else}}no{{/if}} / {{#if n}}on{{else}}off{{/if}}", &data).unwrap(), "yes / off");
        assert_eq!(render_template("{{age}}", &data).unwrap(), "");
        assert_eq!(render_template("{{! comment }}ok {{name|length}}", &data).unwrap(), "ok 3");
        assert!(render_template("{{#if active}}oops", &data).is_err());
        assert!(render_template("{{name|bogus}}", &data).is_err());
    }
}
