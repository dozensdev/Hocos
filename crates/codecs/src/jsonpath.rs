//! JSONPath subset: `$`, `.key`, `['key']`, `[n]`, `[-n]`, `[*]`, `.*`,
//! recursive `..key` / `..*`, and filters `[?(@.field op value)]` with
//! `== != < <= > >=` and existence tests.

use hocos_core::json::Value;

const MAX_RESULTS: usize = 100_000;

#[derive(Clone, Debug)]
enum Step {
    Key(String),
    Index(usize),
    IndexFromEnd(usize),
    Wildcard,
    RecursiveKey(String),
    RecursiveWildcard,
    Filter(Filter),
}

#[derive(Clone, Debug)]
struct Filter {
    path: Vec<String>,
    op: Option<Op>,
    value: Option<Value>,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

fn parse_steps(path: &str) -> Result<Vec<Step>, String> {
    let s = path.trim();
    let owned;
    let s = if let Some(rest) = s.strip_prefix('$') {
        rest
    } else if s.starts_with('.') || s.starts_with('[') {
        s
    } else {
        owned = format!(".{}", s);
        owned.as_str()
    };
    let chars: Vec<char> = s.chars().collect();
    let mut steps = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        match chars[i] {
            '.' => {
                if i + 1 < chars.len() && chars[i + 1] == '.' {
                    i += 2;
                    if i < chars.len() && chars[i] == '*' {
                        steps.push(Step::RecursiveWildcard);
                        i += 1;
                    } else {
                        let name = read_ident(&chars, &mut i);
                        if name.is_empty() {
                            return Err("JSONPath: expected a key after '..'".into());
                        }
                        steps.push(Step::RecursiveKey(name));
                    }
                } else {
                    i += 1;
                    if i < chars.len() && chars[i] == '*' {
                        steps.push(Step::Wildcard);
                        i += 1;
                    } else {
                        let name = read_ident(&chars, &mut i);
                        if name.is_empty() {
                            return Err("JSONPath: expected a key after '.'".into());
                        }
                        steps.push(Step::Key(name));
                    }
                }
            }
            '[' => {
                let start = i + 1;
                let mut j = start;
                let mut quote: Option<char> = None;
                while j < chars.len() {
                    let c = chars[j];
                    match quote {
                        Some(q) => {
                            if c == q && chars.get(j.wrapping_sub(1)) != Some(&'\\') {
                                quote = None;
                            }
                        }
                        None => {
                            if c == '\'' || c == '"' {
                                quote = Some(c);
                            } else if c == ']' {
                                break;
                            }
                        }
                    }
                    j += 1;
                }
                if j >= chars.len() {
                    return Err("JSONPath: unterminated '['".into());
                }
                let inner: String = chars[start..j].iter().collect();
                let inner = inner.trim();
                if inner == "*" {
                    steps.push(Step::Wildcard);
                } else if let Some(rest) = inner.strip_prefix('?') {
                    steps.push(Step::Filter(parse_filter(rest)?));
                } else if (inner.starts_with('\'') && inner.ends_with('\'') && inner.len() >= 2)
                    || (inner.starts_with('"') && inner.ends_with('"') && inner.len() >= 2)
                {
                    steps.push(Step::Key(inner[1..inner.len() - 1].to_string()));
                } else if let Ok(n) = inner.parse::<i64>() {
                    if n < 0 {
                        steps.push(Step::IndexFromEnd((-n) as usize));
                    } else {
                        steps.push(Step::Index(n as usize));
                    }
                } else if !inner.is_empty() {
                    steps.push(Step::Key(inner.to_string()));
                } else {
                    return Err("JSONPath: empty '[]'".into());
                }
                i = j + 1;
            }
            c if c.is_whitespace() => i += 1,
            other => return Err(format!("JSONPath: unexpected character '{}' at position {}", other, i + 1)),
        }
    }
    Ok(steps)
}

fn read_ident(chars: &[char], i: &mut usize) -> String {
    let mut name = String::new();
    while *i < chars.len() {
        let c = chars[*i];
        if c.is_alphanumeric() || c == '_' || c == '-' {
            name.push(c);
            *i += 1;
        } else {
            break;
        }
    }
    name
}

fn parse_filter(rest: &str) -> Result<Filter, String> {
    let t = rest.trim();
    let inner = t.strip_prefix('(').and_then(|s| s.strip_suffix(')')).ok_or("JSONPath: filter must look like ?(@.field == value)")?;
    let inner = inner.trim();
    let expr = inner.strip_prefix('@').ok_or("JSONPath: filter must start with @")?;
    // Parse field path: .a.b or ['a']
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0usize;
    let mut path = Vec::new();
    while i < chars.len() {
        match chars[i] {
            '.' => {
                i += 1;
                let name = read_ident(&chars, &mut i);
                if name.is_empty() {
                    return Err("JSONPath: expected field name in filter".into());
                }
                path.push(name);
            }
            '[' => {
                let close = chars[i..].iter().position(|&c| c == ']').ok_or("JSONPath: unterminated '[' in filter")? + i;
                let seg: String = chars[i + 1..close].iter().collect();
                let seg = seg.trim().trim_matches(['\'', '"']).to_string();
                path.push(seg);
                i = close + 1;
            }
            c if c.is_whitespace() => {
                i += 1;
                break;
            }
            _ => break,
        }
    }
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    let rest2: String = chars[i..].iter().collect();
    let rest2 = rest2.trim();
    if rest2.is_empty() {
        return Ok(Filter { path, op: None, value: None });
    }
    let (op, val_str) = if let Some(r) = rest2.strip_prefix("==") {
        (Op::Eq, r)
    } else if let Some(r) = rest2.strip_prefix("!=") {
        (Op::Ne, r)
    } else if let Some(r) = rest2.strip_prefix("<=") {
        (Op::Le, r)
    } else if let Some(r) = rest2.strip_prefix(">=") {
        (Op::Ge, r)
    } else if let Some(r) = rest2.strip_prefix('<') {
        (Op::Lt, r)
    } else if let Some(r) = rest2.strip_prefix('>') {
        (Op::Gt, r)
    } else {
        return Err(format!("JSONPath: unsupported filter operator in '{}'", rest2));
    };
    let value = parse_literal(val_str.trim()).ok_or_else(|| format!("JSONPath: invalid filter value '{}'", val_str.trim()))?;
    Ok(Filter { path, op: Some(op), value: Some(value) })
}

fn parse_literal(s: &str) -> Option<Value> {
    if s.len() >= 2 && ((s.starts_with('\'') && s.ends_with('\'')) || (s.starts_with('"') && s.ends_with('"'))) {
        return Some(Value::Str(s[1..s.len() - 1].to_string()));
    }
    match s {
        "true" => return Some(Value::Bool(true)),
        "false" => return Some(Value::Bool(false)),
        "null" => return Some(Value::Null),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>() {
        return Some(Value::from(i));
    }
    if let Ok(f) = s.parse::<f64>() {
        return Some(Value::float(f));
    }
    None
}

fn filter_matches(item: &Value, f: &Filter) -> bool {
    let mut cur = item;
    for seg in &f.path {
        match cur {
            Value::Obj(o) => match o.iter().find(|(k, _)| k == seg) {
                Some((_, v)) => cur = v,
                None => return false,
            },
            Value::Arr(a) => match seg.parse::<usize>().ok().and_then(|i| a.get(i)) {
                Some(v) => cur = v,
                None => return false,
            },
            _ => return false,
        }
    }
    let (Some(op), Some(target)) = (f.op, &f.value) else {
        return !cur.is_null();
    };
    match op {
        Op::Eq => cur == target,
        Op::Ne => cur != target,
        Op::Lt | Op::Le | Op::Gt | Op::Ge => {
            let (a, b) = match (cur.as_f64(), target.as_f64()) {
                (Some(a), Some(b)) => (a, b),
                _ => return false,
            };
            match op {
                Op::Lt => a < b,
                Op::Le => a <= b,
                Op::Gt => a > b,
                Op::Ge => a >= b,
                _ => false,
            }
        }
    }
}

fn collect_recursive_key(v: &Value, key: &str, out: &mut Vec<Value>) {
    if out.len() >= MAX_RESULTS {
        return;
    }
    match v {
        Value::Obj(o) => {
            for (k, val) in o {
                if k == key {
                    out.push(val.clone());
                }
                collect_recursive_key(val, key, out);
            }
        }
        Value::Arr(a) => {
            for item in a {
                collect_recursive_key(item, key, out);
            }
        }
        _ => {}
    }
}

fn collect_children(v: &Value, out: &mut Vec<Value>) {
    if out.len() >= MAX_RESULTS {
        return;
    }
    match v {
        Value::Obj(o) => {
            for (_, val) in o {
                out.push(val.clone());
                collect_children(val, out);
            }
        }
        Value::Arr(a) => {
            for item in a {
                out.push(item.clone());
                collect_children(item, out);
            }
        }
        _ => {}
    }
}

/// Evaluate a JSONPath expression and return all matching values.
pub fn query(v: &Value, path: &str) -> Result<Vec<Value>, String> {
    let steps = parse_steps(path)?;
    let mut cur: Vec<Value> = vec![v.clone()];
    for step in &steps {
        let mut next: Vec<Value> = Vec::new();
        for item in &cur {
            if next.len() >= MAX_RESULTS {
                break;
            }
            match step {
                Step::Key(k) => {
                    if let Value::Obj(o) = item {
                        if let Some((_, val)) = o.iter().find(|(kk, _)| kk == k) {
                            next.push(val.clone());
                        }
                    }
                }
                Step::Index(i) => {
                    if let Value::Arr(a) = item {
                        if let Some(val) = a.get(*i) {
                            next.push(val.clone());
                        }
                    }
                }
                Step::IndexFromEnd(n) => {
                    if let Value::Arr(a) = item {
                        if *n > 0 && *n <= a.len() {
                            next.push(a[a.len() - *n].clone());
                        }
                    }
                }
                Step::Wildcard => match item {
                    Value::Arr(a) => next.extend(a.iter().cloned()),
                    Value::Obj(o) => next.extend(o.iter().map(|(_, val)| val.clone())),
                    _ => {}
                },
                Step::RecursiveKey(k) => collect_recursive_key(item, k, &mut next),
                Step::RecursiveWildcard => collect_children(item, &mut next),
                Step::Filter(f) => match item {
                    Value::Arr(a) => {
                        for el in a {
                            if filter_matches(el, f) {
                                next.push(el.clone());
                            }
                        }
                    }
                    Value::Obj(o) => {
                        for (_, val) in o {
                            if filter_matches(val, f) {
                                next.push(val.clone());
                            }
                        }
                    }
                    _ => {}
                },
            }
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    Ok(cur)
}

/// Extract a single value at a dotted/index path (used for `--pick`-like helpers).
pub fn first(v: &Value, path: &str) -> Option<Value> {
    query(v, path).ok().and_then(|r| r.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    fn store() -> Value {
        jparse(
            r#"{
            "store": {
                "book": [
                    {"category": "reference", "author": "Nigel Rees", "title": "Sayings", "price": 8.95},
                    {"category": "fiction", "author": "Evelyn Waugh", "title": "Sword", "price": 12.99},
                    {"category": "fiction", "author": "Herman Melville", "title": "Moby Dick", "isbn": "0-553-21311-3", "price": 8.99},
                    {"category": "fiction", "author": "J. R. R. Tolkien", "title": "LOTR", "isbn": "0-395-19395-8", "price": 22.99}
                ],
                "bicycle": {"color": "red", "price": 19.95}
            },
            "expensive": 10
        }"#,
        )
        .unwrap()
    }

    #[test]
    fn basic_queries() {
        let v = store();
        let authors = query(&v, "$.store.book[*].author").unwrap();
        assert_eq!(authors.len(), 4);
        assert_eq!(authors[0].as_str(), Some("Nigel Rees"));
        assert_eq!(query(&v, "$.store.bicycle.color").unwrap()[0].as_str(), Some("red"));
        assert_eq!(query(&v, "$['store']['bicycle']['price']").unwrap()[0].as_f64(), Some(19.95));
        assert_eq!(query(&v, "$.store.book[0].title").unwrap()[0].as_str(), Some("Sayings"));
        assert_eq!(query(&v, "$.store.book[-1].title").unwrap()[0].as_str(), Some("LOTR"));
        assert_eq!(query(&v, "$.missing").unwrap().len(), 0);
        assert_eq!(query(&v, "$.store.book[99]").unwrap().len(), 0);
    }

    #[test]
    fn recursive_and_wildcards() {
        let v = store();
        let prices = query(&v, "$..price").unwrap();
        assert_eq!(prices.len(), 5);
        let all_authors = query(&v, "$..author").unwrap();
        assert_eq!(all_authors.len(), 4);
        let all = query(&v, "$.store.book[*].*").unwrap();
        assert!(all.len() >= 16);
        let books = query(&v, "$.store.book.*").unwrap();
        assert_eq!(books.len(), 4);
    }

    #[test]
    fn filters() {
        let v = store();
        let cheap = query(&v, "$.store.book[?(@.price < 10)].title").unwrap();
        assert_eq!(cheap.len(), 2);
        let fiction = query(&v, "$.store.book[?(@.category == 'fiction')].title").unwrap();
        assert_eq!(fiction.len(), 3);
        let expensive = query(&v, "$.store.book[?(@.price > 10)]").unwrap();
        assert_eq!(expensive.len(), 2);
        let with_isbn = query(&v, "$.store.book[?(@.isbn)].title").unwrap();
        assert_eq!(with_isbn.len(), 2);
        let not_ref = query(&v, "$.store.book[?(@.category != 'reference')].title").unwrap();
        assert_eq!(not_ref.len(), 3);
        assert_eq!(query(&v, "$.store.book[?(@.price >= 12.99)].title").unwrap().len(), 2);
    }

    #[test]
    fn parse_errors() {
        let v = store();
        assert!(query(&v, "$.store[?(@.price >)]").is_err());
        assert!(query(&v, "$.store[").is_err());
        assert!(query(&v, "$.store.book[?(@.price ~= 1)]").is_err());
        assert_eq!(query(&v, "store.bicycle.color").unwrap()[0].as_str(), Some("red"));
    }
}
