//! Small shared helpers: argument access, dotted paths, chaining references, sizes.

use crate::error::ToolError;
use crate::json::{obj, Value};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------------------
// Argument access helpers (defensive; schema validation normally runs first)
// ---------------------------------------------------------------------------

pub fn req_str<'a>(args: &'a Value, name: &str) -> Result<&'a str, ToolError> {
    match args.get(name) {
        Some(Value::Str(s)) => Ok(s.as_str()),
        Some(other) => Err(ToolError::invalid_param(
            name,
            format!("parameter '{}' must be a string, got {}", name, other.type_name()),
        )),
        None => Err(ToolError::invalid_param(name, format!("missing required parameter '{}'", name))
            .with_hint(format!("pass it as JSON, e.g. {{\"{}\": \"...\"}}", name))),
    }
}

pub fn opt_str<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args.get(name).and_then(|v| v.as_str())
}

pub fn opt_string(args: &Value, name: &str) -> Option<String> {
    args.get(name).and_then(|v| match v {
        Value::Str(s) => Some(s.clone()),
        Value::Num(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    })
}

pub fn req_i64(args: &Value, name: &str) -> Result<i64, ToolError> {
    match args.get(name).and_then(|v| v.as_i64()) {
        Some(i) => Ok(i),
        None => match args.get(name) {
            Some(other) => Err(ToolError::invalid_param(
                name,
                format!("parameter '{}' must be an integer, got {}", name, other.type_name()),
            )),
            None => Err(ToolError::invalid_param(name, format!("missing required parameter '{}'", name))),
        },
    }
}

pub fn opt_i64(args: &Value, name: &str, default: i64) -> i64 {
    args.get(name).and_then(|v| v.as_i64()).unwrap_or(default)
}

pub fn opt_u64(args: &Value, name: &str, default: u64) -> u64 {
    args.get(name).and_then(|v| v.as_i64()).map(|i| if i < 0 { 0 } else { i as u64 }).unwrap_or(default)
}

pub fn opt_usize(args: &Value, name: &str, default: usize) -> usize {
    opt_u64(args, name, default as u64) as usize
}

pub fn opt_f64(args: &Value, name: &str, default: f64) -> f64 {
    args.get(name).and_then(|v| v.as_f64()).unwrap_or(default)
}

pub fn opt_bool(args: &Value, name: &str, default: bool) -> bool {
    args.get(name).and_then(|v| v.as_bool()).unwrap_or(default)
}

pub fn opt_arr<'a>(args: &'a Value, name: &str) -> Option<&'a Vec<Value>> {
    args.get(name).and_then(|v| v.as_arr())
}

pub fn req_arr<'a>(args: &'a Value, name: &str) -> Result<&'a Vec<Value>, ToolError> {
    match args.get(name) {
        Some(Value::Arr(a)) => Ok(a),
        Some(other) => Err(ToolError::invalid_param(
            name,
            format!("parameter '{}' must be an array, got {}", name, other.type_name()),
        )),
        None => Err(ToolError::invalid_param(name, format!("missing required parameter '{}'", name))),
    }
}

pub fn req_obj<'a>(args: &'a Value, name: &str) -> Result<&'a Value, ToolError> {
    match args.get(name) {
        Some(v @ Value::Obj(_)) => Ok(v),
        Some(other) => Err(ToolError::invalid_param(
            name,
            format!("parameter '{}' must be an object, got {}", name, other.type_name()),
        )),
        None => Err(ToolError::invalid_param(name, format!("missing required parameter '{}'", name))),
    }
}

// ---------------------------------------------------------------------------
// Paths into JSON values: "a.b[0].c" or "$.a.b"
// ---------------------------------------------------------------------------

pub fn split_path(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = path.trim().trim_start_matches('$').trim_start_matches('.').chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '.' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            '[' => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                let mut idx = String::new();
                for c2 in chars.by_ref() {
                    if c2 == ']' {
                        break;
                    }
                    idx.push(c2);
                }
                out.push(format!("[{}]", idx.trim().trim_matches(['\'', '"'])));
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn get_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for seg in split_path(path) {
        if seg.starts_with('[') && seg.ends_with(']') {
            let inner = &seg[1..seg.len() - 1];
            match cur {
                Value::Arr(a) => {
                    cur = a.get(inner.parse::<usize>().ok()?)?;
                }
                Value::Obj(o) => {
                    cur = o.iter().find(|(k, _)| k == inner).map(|(_, v)| v)?;
                }
                _ => return None,
            }
        } else {
            match cur {
                Value::Obj(o) => {
                    cur = o.iter().find(|(k, _)| k == &seg).map(|(_, v)| v)?;
                }
                Value::Arr(a) => {
                    cur = a.get(seg.parse::<usize>().ok()?)?;
                }
                _ => return None,
            }
        }
    }
    Some(cur)
}

/// Set a dotted path on an object/array tree, creating objects when needed.
pub fn set_path(root: &mut Value, path: &str, value: Value) {
    let segs = split_path(path);
    if segs.is_empty() {
        *root = value;
        return;
    }
    let mut cur = root;
    for (i, seg) in segs.iter().enumerate() {
        let last = i + 1 == segs.len();
        if seg.starts_with('[') && seg.ends_with(']') {
            let idx: usize = seg[1..seg.len() - 1].parse().unwrap_or(0);
            if !matches!(cur, Value::Arr(_)) {
                *cur = Value::Arr(Vec::new());
            }
            if let Value::Arr(a) = cur {
                while a.len() <= idx {
                    a.push(Value::Null);
                }
                if last {
                    a[idx] = value.clone();
                    return;
                }
                cur = &mut a[idx];
            }
        } else {
            if !matches!(cur, Value::Obj(_)) {
                *cur = Value::Obj(Vec::new());
            }
            if last {
                cur.set(seg, value.clone());
                return;
            }
            if cur.get(seg).is_none() {
                cur.set(seg, Value::Obj(Vec::new()));
            }
            if let Some(next) = cur.get_mut(seg) {
            cur = next;
        } else {
            return;
        }
        }
    }
}

/// Scalar stringification for templates and placeholders.
pub fn scalar_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_json(),
    }
}

/// Resolve `$prev`, `$prev.path`, `$step.N`, `$step.N.path`, `$steps` references
/// and `{{prev.path}}` / `{{step.N.path}}` templates for tool chaining.
pub fn resolve_refs(v: &Value, prev: Option<&Value>, steps: &[Value]) -> Value {
    match v {
        Value::Str(s) => {
            let t = s.trim();
            if t == "$prev" {
                return prev.cloned().unwrap_or(Value::Null);
            }
            if let Some(rest) = t.strip_prefix("$prev.") {
                return prev.and_then(|p| get_path(p, rest)).cloned().unwrap_or(Value::Null);
            }
            if t == "$steps" {
                return Value::Arr(steps.to_vec());
            }
            if let Some(rest) = t.strip_prefix("$step.") {
                let (idx_str, path) = match rest.find('.') {
                    Some(i) => (&rest[..i], &rest[i + 1..]),
                    None => (rest, ""),
                };
                if let Ok(idx) = idx_str.parse::<usize>() {
                    return steps
                        .get(idx)
                        .and_then(|sv| if path.is_empty() { Some(sv.clone()) } else { get_path(sv, path).cloned() })
                        .unwrap_or(Value::Null);
                }
            }
            if s.contains("{{") && s.contains("}}") {
                return Value::Str(render_template_string(s, prev, steps));
            }
            v.clone()
        }
        Value::Arr(a) => Value::Arr(a.iter().map(|x| resolve_refs(x, prev, steps)).collect()),
        Value::Obj(o) => Value::Obj(
            o.iter()
                .map(|(k, val)| (k.clone(), resolve_refs(val, prev, steps)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn render_template_string(s: &str, prev: Option<&Value>, steps: &[Value]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let expr = after[..end].trim();
                let val = if expr == "prev" {
                    prev.cloned()
                } else if let Some(p) = expr.strip_prefix("prev.") {
                    prev.and_then(|pv| get_path(pv, p)).cloned()
                } else if expr == "steps" {
                    Some(Value::Arr(steps.to_vec()))
                } else if let Some(r) = expr.strip_prefix("step.") {
                    let (idx_str, path) = match r.find('.') {
                        Some(i) => (&r[..i], &r[i + 1..]),
                        None => (r, ""),
                    };
                    idx_str.parse::<usize>().ok().and_then(|idx| {
                        steps.get(idx).and_then(|sv| if path.is_empty() { Some(sv.clone()) } else { get_path(sv, path).cloned() })
                    })
                } else {
                    None
                };
                match val {
                    Some(v) => out.push_str(&scalar_string(&v)),
                    None => {
                        out.push_str("{{");
                        out.push_str(expr);
                        out.push_str("}}");
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str("{{");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Project a result to selected dotted paths (`a.b,c[0]`).
pub fn pick_paths(value: &Value, spec: &str) -> Value {
    let paths: Vec<&str> = spec.split(',').map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    if paths.len() == 1 {
        return get_path(value, paths[0]).cloned().unwrap_or(Value::Null);
    }
    let mut pairs = Vec::new();
    for p in paths {
        pairs.push((p.to_string(), get_path(value, p).cloned().unwrap_or(Value::Null)));
    }
    Value::Obj(pairs)
}

// ---------------------------------------------------------------------------
// Strings, suggestions, sizes
// ---------------------------------------------------------------------------

pub fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().take(128).collect();
    let b: Vec<char> = b.chars().take(128).collect();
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

/// Closest candidate within a small edit distance (used for "did you mean").
pub fn closest<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let mut best: Option<(usize, String)> = None;
    for c in candidates {
        let d = levenshtein(&lower, &c.to_ascii_lowercase());
        let limit = (name.len() / 3).max(2);
        if d <= limit && best.as_ref().map(|(bd, _)| d < *bd).unwrap_or(true) {
            best = Some((d, c.to_string()));
        }
    }
    best.map(|(_, c)| c)
}

pub fn slugify(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut dash = false;
    for c in s.chars() {
        if c.is_alphanumeric() {
            for lc in c.to_lowercase() {
                if lc.is_ascii_alphanumeric() {
                    out.push(lc);
                    dash = false;
                } else if !dash && !out.is_empty() {
                    out.push('-');
                    dash = true;
                }
            }
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

pub fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut x = n as f64;
    let mut u = 0;
    while x >= 1024.0 && u < UNITS.len() - 1 {
        x /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{} B", n)
    } else {
        format!("{:.1} {}", x, UNITS[u])
    }
}

/// Parse sizes like "64kb", "10M", "1.5gb" into bytes.
pub fn parse_size(s: &str) -> Option<u64> {
    let t = s.trim().to_ascii_lowercase();
    if t.is_empty() {
        return None;
    }
    let split = t.find(|c: char| c.is_alphabetic()).unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let v: f64 = num.trim().parse().ok()?;
    if v < 0.0 || !v.is_finite() {
        return None;
    }
    let mult: f64 = match unit.trim() {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((v * mult) as u64)
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn now_secs() -> u64 {
    now_ms() / 1000
}

/// Build an object value with string keys from a Vec of (&str, Value) pairs.
pub fn object(pairs: Vec<(&str, Value)>) -> Value {
    obj(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;

    #[test]
    fn path_lookup_and_pick() {
        let v = parse(r#"{"a":{"b":[10,{"c":"x"}]},"d":2}"#).unwrap();
        assert_eq!(get_path(&v, "a.b[1].c").unwrap().as_str(), Some("x"));
        assert_eq!(get_path(&v, "$.a.b[0]").unwrap().as_i64(), Some(10));
        assert_eq!(pick_paths(&v, "a.b[0],d"), parse(r#"{"a.b[0]":10,"d":2}"#).unwrap());
        assert_eq!(pick_paths(&v, "d").as_i64(), Some(2));
    }

    #[test]
    fn chaining_references() {
        let prev = parse(r#"{"path":"out.txt","n":3}"#).unwrap();
        let steps = vec![prev.clone()];
        let got = resolve_refs(
            &parse(r#"{"a":"$prev.path","b":"$step.0.n","c":"file-{{prev.n}}.txt","d":{"x":"$prev.n"}}"#).unwrap(),
            Some(&prev),
            &steps,
        );
        assert_eq!(got.get_str("a"), Some("out.txt"));
        assert_eq!(got.get_i64("b"), Some(3));
        assert_eq!(got.get_str("c"), Some("file-3.txt"));
        assert_eq!(got.get("d").unwrap().get_i64("x"), Some(3));
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("1kb"), Some(1024));
        assert_eq!(parse_size("1.5 MB"), Some(1572864));
        assert_eq!(parse_size("nope"), None);
        assert_eq!(human_bytes(1536), "1.5 KB");
    }

    #[test]
    fn suggestions() {
        assert_eq!(closest("inpt", ["input", "inout", "path"]), Some("input".to_string()));
        assert_eq!(slugify("Hello, World! 2024"), "hello-world-2024");
    }
}
