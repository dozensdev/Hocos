//! Pure-Rust TOON (Token-Oriented Object Notation) tabular encoder.
//!
//! Shape-gated: only converts uniform flat JSON arrays (>= 2 objects with
//! identical keys and scalar-only values) when the TOON representation is
//! strictly smaller than compact minified JSON.

use hocos_core::json::Value;

fn is_scalar(v: &Value) -> bool {
    matches!(v, Value::Null | Value::Bool(_) | Value::Num(_) | Value::Str(_))
}

fn needs_quote(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let first = s.chars().next().unwrap_or(' ');
    let last = s.chars().last().unwrap_or(' ');
    if first.is_whitespace() || last.is_whitespace() {
        return true;
    }
    matches!(s, "true" | "false" | "null")
        || s.bytes()
            .any(|b| matches!(b, b',' | b'\n' | b'\r' | b'"' | b'\\' | b':' | b'[' | b']' | b'{' | b'}'))
}

fn format_scalar(v: &Value, out: &mut String) {
    match v {
        Value::Null => {}
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Num(n) => out.push_str(&n.to_string()),
        Value::Str(s) => {
            if needs_quote(s) {
                out.push('"');
                for ch in s.chars() {
                    match ch {
                        '"' => out.push_str("\\\""),
                        '\\' => out.push_str("\\\\"),
                        '\n' => out.push_str("\\n"),
                        '\r' => out.push_str("\\r"),
                        '\t' => out.push_str("\\t"),
                        c => out.push(c),
                    }
                }
                out.push('"');
            } else {
                out.push_str(s);
            }
        }
        _ => out.push_str(&v.to_json()),
    }
}

/// Return the shared key order if `items` is a uniform flat array of >= 2 objects
/// with identical key sets and scalar-only values.
fn uniform_keys(items: &[Value]) -> Option<Vec<&str>> {
    if items.len() < 2 {
        return None;
    }
    let first = items[0].as_obj()?;
    if first.is_empty() {
        return None;
    }
    let keys: Vec<&str> = first.iter().map(|(k, _)| k.as_str()).collect();
    for item in items {
        let obj = item.as_obj()?;
        if obj.len() != keys.len() {
            return None;
        }
        for (i, k) in keys.iter().enumerate() {
            if obj[i].0 != *k || !is_scalar(&obj[i].1) {
                return None;
            }
        }
    }
    Some(keys)
}

fn format_table(name: Option<&str>, items: &[Value], keys: &[&str], indent: usize, out: &mut String) {
    for _ in 0..indent {
        out.push(' ');
    }
    if let Some(n) = name {
        out.push_str(n);
    }
    out.push('[');
    out.push_str(&items.len().to_string());
    out.push_str("]{");
    for (i, k) in keys.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(k);
    }
    out.push_str("}:\n");
    for item in items {
        let Some(obj) = item.as_obj() else {
            continue;
        };
        for _ in 0..(indent + 2) {
            out.push(' ');
        }
        for (i, (_, v)) in obj.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            format_scalar(v, out);
        }
        out.push('\n');
    }
}

fn encode_value(v: &Value, indent: usize) -> Option<(String, bool)> {
    match v {
        Value::Arr(items) => {
            let keys = uniform_keys(items)?;
            let mut out = String::new();
            format_table(None, items, &keys, indent, &mut out);
            if out.ends_with('\n') {
                out.pop();
            }
            Some((out, true))
        }
        Value::Obj(entries) => {
            if entries.is_empty() {
                return None;
            }
            let mut out = String::new();
            let mut used_table = false;
            for (i, (k, val)) in entries.iter().enumerate() {
                if i > 0 && !out.ends_with('\n') {
                    out.push('\n');
                }
                match val {
                    Value::Arr(items) => {
                        if let Some(keys) = uniform_keys(items) {
                            format_table(Some(k), items, &keys, indent, &mut out);
                            used_table = true;
                        } else {
                            for _ in 0..indent {
                                out.push(' ');
                            }
                            out.push_str(k);
                            out.push_str(": ");
                            out.push_str(&val.to_json());
                        }
                    }
                    _ if is_scalar(val) => {
                        for _ in 0..indent {
                            out.push(' ');
                        }
                        out.push_str(k);
                        out.push_str(": ");
                        if matches!(val, Value::Null) {
                            out.push_str("null");
                        } else {
                            format_scalar(val, &mut out);
                        }
                    }
                    _ => {
                        for _ in 0..indent {
                            out.push(' ');
                        }
                        out.push_str(k);
                        out.push_str(": ");
                        out.push_str(&val.to_json());
                    }
                }
            }
            if !used_table {
                return None;
            }
            if out.ends_with('\n') {
                out.pop();
            }
            Some((out, true))
        }
        _ => None,
    }
}

/// Encode `v` as TOON if it contains a uniform flat array (and is smaller than
/// compact JSON unless `force` is true). Returns `(text, used_toon)`.
pub fn encode_toon_or_json(v: &Value, force: bool) -> (String, bool) {
    let minified = v.to_json();
    if let Some((toon, true)) = encode_value(v, 0) {
        if force || toon.len() < minified.len() {
            return (toon, true);
        }
    }
    (minified, false)
}

/// Attempt to convert raw JSON text to TOON. Returns `Some(toon)` only when
/// input parses as JSON, has a uniform array shape, and shrinks relative to
/// compact minified JSON.
pub fn try_json_str_to_toon(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if !(trimmed.starts_with('[') || trimmed.starts_with('{')) {
        return None;
    }
    let val = hocos_core::json::parse(trimmed).ok()?;
    let (out, used) = encode_toon_or_json(&val, false);
    if used {
        Some(out)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_uniform_array_smaller_than_json() {
        let src = r#"[
            {"id":1,"name":"alice","role":"admin","active":true},
            {"id":2,"name":"bob","role":"user","active":false},
            {"id":3,"name":"carol","role":"user","active":true}
        ]"#;
        let toon = try_json_str_to_toon(src).expect("should encode as TOON");
        assert!(toon.starts_with("[3]{id,name,role,active}:\n"));
        assert!(toon.contains("  1,alice,admin,true"));
        let min = hocos_core::json::parse(src).unwrap().to_json();
        assert!(toon.len() < min.len());
    }

    #[test]
    fn rejects_non_uniform_and_nested_arrays() {
        assert!(try_json_str_to_toon(r#"[{"a":1},{"b":2}]"#).is_none());
        assert!(try_json_str_to_toon(r#"[{"a":[1]},{"a":[2]}]"#).is_none());
        assert!(try_json_str_to_toon(r#"[{"a":1}]"#).is_none());
        assert!(try_json_str_to_toon("not json").is_none());
    }

    #[test]
    fn quotes_commas_and_newlines() {
        let src = r#"[{"k":"a,b","n":"x\ny"},{"k":"c","n":"z"}]"#;
        let v = hocos_core::json::parse(src).unwrap();
        let (out, used) = encode_toon_or_json(&v, true);
        assert!(used);
        assert!(out.contains("\"a,b\",\"x\\ny\""));
    }

    #[test]
    fn encodes_object_wrapping_uniform_array() {
        let src = r#"{"ok":true,"rows":[{"id":1,"name":"alpha","score":9},{"id":2,"name":"beta","score":8},{"id":3,"name":"gamma","score":7}]}"#;
        let toon = try_json_str_to_toon(src).expect("wrapped array should encode");
        assert!(toon.contains("rows[3]{id,name,score}:\n"));
        assert!(toon.contains("ok: true"));
    }
}
