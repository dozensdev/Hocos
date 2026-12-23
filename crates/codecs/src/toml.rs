//! TOML parser and emitter (tables, arrays of tables, dotted keys, inline
//! tables/arrays, multi-line strings, numbers, booleans, dates as strings).

use hocos_core::json::{Number, Value};

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = TomlParser { c: input.chars().collect(), i: 0, line: 1 };
    p.parse_document()
}

struct TomlParser {
    c: Vec<char>,
    i: usize,
    line: usize,
}

impl TomlParser {
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn peek_at(&self, n: usize) -> Option<char> {
        self.c.get(self.i + n).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let ch = self.peek();
        if let Some(c) = ch {
            self.i += 1;
            if c == '\n' {
                self.line += 1;
            }
        }
        ch
    }
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, String> {
        Err(format!("line {}: {}", self.line, msg.into()))
    }
    fn skip_inline_ws(&mut self) {
        while matches!(self.peek(), Some(' ') | Some('\t')) {
            self.i += 1;
        }
    }
    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while let Some(c) = self.peek() {
                if c == '\n' {
                    break;
                }
                self.i += 1;
            }
        }
    }
    fn skip_ws_nl_comments(&mut self) {
        loop {
            match self.peek() {
                Some(' ') | Some('\t') | Some('\r') => self.i += 1,
                Some('\n') => {
                    self.i += 1;
                    self.line += 1;
                }
                Some('#') => self.skip_comment(),
                _ => break,
            }
        }
    }
    /// After a statement: only spaces/tabs, an optional comment, then newline or EOF.
    fn end_of_line(&mut self) -> Result<(), String> {
        self.skip_inline_ws();
        self.skip_comment();
        match self.peek() {
            None => Ok(()),
            Some('\r') => {
                self.i += 1;
                if self.peek() == Some('\n') {
                    self.i += 1;
                    self.line += 1;
                }
                Ok(())
            }
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some(c) => self.err(format!("unexpected '{}' after value (expected a newline or comment)", c)),
        }
    }

    fn parse_document(&mut self) -> Result<Value, String> {
        let mut root = Value::Obj(Vec::new());
        let mut current: Vec<String> = Vec::new();
        loop {
            self.skip_ws_nl_comments();
            if self.peek().is_none() {
                break;
            }
            if self.peek() == Some('[') {
                let array_table = self.peek_at(1) == Some('[');
                self.i += if array_table { 2 } else { 1 };
                self.skip_inline_ws();
                let path = self.parse_key_path()?;
                self.skip_inline_ws();
                if array_table {
                    if self.peek() != Some(']') || self.peek_at(1) != Some(']') {
                        return self.err("expected ']]' after array-of-tables header");
                    }
                    self.i += 2;
                } else {
                    if self.peek() != Some(']') {
                        return self.err("expected ']' after table header");
                    }
                    self.i += 1;
                }
                self.end_of_line()?;
                if path.is_empty() {
                    return self.err("empty table header");
                }
                if array_table {
                    let parent = &path[..path.len() - 1];
                    let last = &path[path.len() - 1];
                    let parent_val = descend_table(&mut root, parent, self.line)?;
                    match parent_val {
                        Value::Obj(_) => {}
                        _ => return self.err("cannot define array of tables under a non-table value"),
                    }
                    let obj = parent_val.as_obj_mut().unwrap();
                    let entry = obj.iter_mut().find(|(k, _)| k == last);
                    match entry {
                        Some((_, Value::Arr(items))) => items.push(Value::Obj(Vec::new())),
                        Some((_, _)) => {
                            return self.err(format!("key '{}' is already defined and is not an array of tables", last))
                        }
                        None => obj.push((last.clone(), Value::Arr(vec![Value::Obj(Vec::new())]))),
                    }
                    current = path;
                } else {
                    let _ = descend_table(&mut root, &path, self.line)?;
                    current = path;
                }
            } else {
                let path = self.parse_key_path()?;
                self.skip_inline_ws();
                if self.peek() != Some('=') {
                    return self.err(format!("expected '=' after key '{}'", path.join(".")));
                }
                self.i += 1;
                self.skip_inline_ws();
                let value = self.parse_value()?;
                self.end_of_line()?;
                let table = descend_table(&mut root, &current, self.line)?;
                insert_dotted(table, &path, value, self.line)?;
            }
        }
        Ok(root)
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, String> {
        let mut parts = Vec::new();
        loop {
            self.skip_inline_ws();
            parts.push(self.parse_simple_key()?);
            self.skip_inline_ws();
            if self.peek() == Some('.') {
                self.i += 1;
                continue;
            }
            break;
        }
        Ok(parts)
    }

    fn parse_simple_key(&mut self) -> Result<String, String> {
        match self.peek() {
            Some('"') => self.parse_basic_string(false),
            Some('\'') => self.parse_literal_string(false),
            Some(c) if c.is_ascii_alphanumeric() || c == '_' || c == '-' => {
                let mut s = String::new();
                while let Some(c) = self.peek() {
                    if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                        s.push(c);
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                Ok(s)
            }
            Some(c) => self.err(format!("invalid key character '{}'", c)),
            None => self.err("unexpected end of input while reading a key"),
        }
    }

    fn parse_value(&mut self) -> Result<Value, String> {
        self.skip_inline_ws();
        match self.peek() {
            None => self.err("expected a value"),
            Some('"') => {
                let s = if self.peek_at(1) == Some('"') && self.peek_at(2) == Some('"') {
                    self.parse_basic_string(true)?
                } else {
                    self.parse_basic_string(false)?
                };
                Ok(Value::Str(s))
            }
            Some('\'') => {
                let s = if self.peek_at(1) == Some('\'') && self.peek_at(2) == Some('\'') {
                    self.parse_literal_string(true)?
                } else {
                    self.parse_literal_string(false)?
                };
                Ok(Value::Str(s))
            }
            Some('[') => self.parse_array(),
            Some('{') => self.parse_inline_table(),
            Some(_) => self.parse_bare_value(),
        }
    }

    fn parse_basic_string(&mut self, multiline: bool) -> Result<String, String> {
        if multiline {
            self.i += 3;
            if self.peek() == Some('\r') {
                self.i += 1;
            }
            if self.peek() == Some('\n') {
                self.bump();
            }
        } else {
            self.i += 1;
        }
        let mut out = String::new();
        loop {
            let c = match self.bump() {
                Some(c) => c,
                None => return self.err("unterminated string"),
            };
            if multiline && c == '"' && self.peek() == Some('"') && self.peek_at(1) == Some('"') {
                // up to two extra quotes are allowed before the closing delimiter
                self.i += 2;
                let mut extra = 0;
                while self.peek() == Some('"') && extra < 2 {
                    out.push('"');
                    self.i += 1;
                    extra += 1;
                }
                return Ok(out);
            }
            if !multiline && c == '"' {
                return Ok(out);
            }
            if c == '\\' {
                let e = match self.bump() {
                    Some(e) => e,
                    None => return self.err("unterminated escape sequence"),
                };
                match e {
                    'b' => out.push('\u{08}'),
                    't' => out.push('\t'),
                    'n' => out.push('\n'),
                    'f' => out.push('\u{0c}'),
                    'r' => out.push('\r'),
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'u' | 'U' => {
                        let n = if e == 'u' { 4 } else { 8 };
                        let mut hex = String::new();
                        for _ in 0..n {
                            hex.push(self.bump().ok_or_else(|| format!("line {}: truncated unicode escape", self.line))?);
                        }
                        let v = u32::from_str_radix(&hex, 16).map_err(|_| format!("line {}: invalid unicode escape", self.line))?;
                        out.push(char::from_u32(v).ok_or_else(|| format!("line {}: invalid code point", self.line))?);
                    }
                    ' ' | '\t' | '\r' | '\n' if multiline => {
                        // line-ending backslash: skip whitespace and newlines
                        if e != '\n' && e != '\r' {
                            let mut only_ws = true;
                            let save = self.i;
                            while let Some(c) = self.peek() {
                                if c == ' ' || c == '\t' {
                                    self.i += 1;
                                } else {
                                    if c != '\n' && c != '\r' {
                                        only_ws = false;
                                    }
                                    break;
                                }
                            }
                            if only_ws && (self.peek() == Some('\n') || self.peek() == Some('\r')) {
                                // fallthrough to consume newline
                            } else {
                                self.i = save;
                                return self.err("invalid escape sequence");
                            }
                        }
                        while matches!(self.peek(), Some(' ') | Some('\t') | Some('\r') | Some('\n')) {
                            self.bump();
                        }
                    }
                    other => return self.err(format!("invalid escape sequence '\\{}'", other)),
                }
                continue;
            }
            if !multiline && (c == '\n' || c == '\r') {
                return self.err("newline in single-line string");
            }
            if (c as u32) < 0x20 && c != '\t' && !(multiline && (c == '\n' || c == '\r')) {
                return self.err("control character in string");
            }
            out.push(c);
        }
    }

    fn parse_literal_string(&mut self, multiline: bool) -> Result<String, String> {
        if multiline {
            self.i += 3;
            if self.peek() == Some('\r') {
                self.i += 1;
            }
            if self.peek() == Some('\n') {
                self.bump();
            }
        } else {
            self.i += 1;
        }
        let mut out = String::new();
        loop {
            let c = match self.bump() {
                Some(c) => c,
                None => return self.err("unterminated literal string"),
            };
            if multiline && c == '\'' && self.peek() == Some('\'') && self.peek_at(1) == Some('\'') {
                self.i += 2;
                let mut extra = 0;
                while self.peek() == Some('\'') && extra < 2 {
                    out.push('\'');
                    self.i += 1;
                    extra += 1;
                }
                return Ok(out);
            }
            if !multiline && c == '\'' {
                return Ok(out);
            }
            if !multiline && (c == '\n' || c == '\r') {
                return self.err("newline in literal string");
            }
            out.push(c);
        }
    }

    fn parse_array(&mut self) -> Result<Value, String> {
        self.i += 1; // [
        let mut items = Vec::new();
        loop {
            self.skip_ws_nl_comments();
            if self.peek() == Some(']') {
                self.i += 1;
                return Ok(Value::Arr(items));
            }
            if self.peek().is_none() {
                return self.err("unterminated array");
            }
            items.push(self.parse_value()?);
            self.skip_ws_nl_comments();
            match self.peek() {
                Some(',') => {
                    self.i += 1;
                }
                Some(']') => {
                    self.i += 1;
                    return Ok(Value::Arr(items));
                }
                Some(c) => return self.err(format!("expected ',' or ']' in array, found '{}'", c)),
                None => return self.err("unterminated array"),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<Value, String> {
        self.i += 1; // {
        let mut table = Value::Obj(Vec::new());
        loop {
            self.skip_ws_nl_comments();
            if self.peek() == Some('}') {
                self.i += 1;
                return Ok(table);
            }
            if self.peek().is_none() {
                return self.err("unterminated inline table");
            }
            let path = self.parse_key_path()?;
            self.skip_inline_ws();
            if self.peek() != Some('=') {
                return self.err("expected '=' in inline table");
            }
            self.i += 1;
            let v = self.parse_value()?;
            insert_dotted(&mut table, &path, v, self.line)?;
            self.skip_ws_nl_comments();
            match self.peek() {
                Some(',') => {
                    self.i += 1;
                }
                Some('}') => {
                    self.i += 1;
                    return Ok(table);
                }
                Some(c) => return self.err(format!("expected ',' or '}}' in inline table, found '{}'", c)),
                None => return self.err("unterminated inline table"),
            }
        }
    }

    fn parse_bare_value(&mut self) -> Result<Value, String> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_whitespace() || matches!(c, ',' | ']' | '}' | '#') {
                break;
            }
            self.i += 1;
        }
        let token: String = self.c[start..self.i].iter().collect();
        if token.is_empty() {
            return self.err("expected a value");
        }
        match token.as_str() {
            "true" => return Ok(Value::Bool(true)),
            "false" => return Ok(Value::Bool(false)),
            _ => {}
        }
        // Date/time values are kept as strings (documented TOML -> JSON mapping).
        if token.contains(':') || (token.len() >= 10 && token.as_bytes()[4] == b'-') {
            return Ok(Value::Str(token));
        }
        let clean = token.replace('_', "");
        if let Some(hex) = clean.strip_prefix("0x") {
            return i64::from_str_radix(hex, 16)
                .map(Value::int)
                .map_err(|_| format!("line {}: invalid hex integer '{}'", self.line, token));
        }
        if let Some(oct) = clean.strip_prefix("0o") {
            return i64::from_str_radix(oct, 8)
                .map(Value::int)
                .map_err(|_| format!("line {}: invalid octal integer '{}'", self.line, token));
        }
        if let Some(bin) = clean.strip_prefix("0b") {
            return i64::from_str_radix(bin, 2)
                .map(Value::int)
                .map_err(|_| format!("line {}: invalid binary integer '{}'", self.line, token));
        }
        if clean == "inf" || clean == "+inf" || clean == "nan" || clean == "+nan" {
            return Ok(Value::Str(token));
        }
        let looks_int = {
            let t = clean.strip_prefix(['+', '-']).unwrap_or(&clean);
            !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
        };
        if looks_int {
            if let Ok(v) = clean.parse::<i64>() {
                return Ok(Value::int(v));
            }
            return self.err(format!("integer out of range: '{}'", token));
        }
        if clean.contains('.') || clean.contains('e') || clean.contains('E') {
            let t = clean.strip_prefix(['+', '-']).unwrap_or(&clean);
            let valid = !t.is_empty()
                && t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
            if valid {
                if let Ok(f) = clean.parse::<f64>() {
                    if f.is_finite() {
                        return Ok(Value::float(f));
                    }
                }
            }
        }
        self.err(format!("invalid value '{}'", token))
    }
}

/// Descend into a table path, creating objects as needed. When a segment is an
/// array of tables, descend into its last element.
fn descend_table<'a>(root: &'a mut Value, path: &[String], line: usize) -> Result<&'a mut Value, String> {
    let mut cur = root;
    for seg in path {
        if !matches!(cur, Value::Obj(_)) {
            return Err(format!("line {}: key '{}' is not a table", line, seg));
        }
        if cur.get(seg).is_none() {
            cur.set(seg, Value::Obj(Vec::new()));
        }
        let next = cur.get_mut(seg).unwrap();
        match next {
            Value::Arr(items) => {
                if let Some(Value::Obj(_)) = items.last() {
                    cur = items.last_mut().unwrap();
                } else {
                    return Err(format!("line {}: key '{}' is an array, not a table", line, seg));
                }
            }
            other => cur = other,
        }
    }
    if !matches!(cur, Value::Obj(_)) {
        return Err(format!("line {}: path does not point to a table", line));
    }
    Ok(cur)
}

fn insert_dotted(table: &mut Value, path: &[String], value: Value, line: usize) -> Result<(), String> {
    if path.is_empty() {
        return Err(format!("line {}: empty key", line));
    }
    let mut cur = table;
    for seg in &path[..path.len() - 1] {
        if !matches!(cur, Value::Obj(_)) {
            return Err(format!("line {}: cannot use '{}' as a table", line, seg));
        }
        if cur.get(seg).is_none() {
            cur.set(seg, Value::Obj(Vec::new()));
        }
        let next = cur.get_mut(seg).unwrap();
        if !matches!(next, Value::Obj(_)) {
            return Err(format!("line {}: key '{}' is already defined as a non-table value", line, seg));
        }
        cur = next;
    }
    let last = &path[path.len() - 1];
    if let Value::Obj(o) = cur {
        if let Some(slot) = o.iter_mut().find(|(k, _)| k == last) {
            if !matches!(value, Value::Obj(_)) || !matches!(slot.1, Value::Obj(_)) {
                return Err(format!("line {}: duplicate key '{}'", line, last));
            }
            // Allow adding to an implicitly-created table.
            return Ok(());
        }
        o.push((last.clone(), value));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Emitter
// ---------------------------------------------------------------------------

pub fn to_toml(v: &Value) -> Result<String, String> {
    let obj = v.as_obj().ok_or("TOML requires a top-level table (object)")?;
    let mut out = String::new();
    emit_table(obj, &[], &mut out)?;
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

fn is_subtable(v: &Value) -> bool {
    matches!(v, Value::Obj(_))
}

fn is_obj_array(v: &Value) -> bool {
    match v {
        Value::Arr(items) => !items.is_empty() && items.iter().all(|i| matches!(i, Value::Obj(_))),
        _ => false,
    }
}

fn emit_table(pairs: &[(String, Value)], path: &[String], out: &mut String) -> Result<(), String> {
    let mut simple: Vec<&(String, Value)> = Vec::new();
    for kv in pairs {
        if is_subtable(&kv.1) || is_obj_array(&kv.1) {
            continue;
        }
        simple.push(kv);
    }
    for (k, val) in simple {
        out.push_str(&toml_key(k));
        out.push_str(" = ");
        out.push_str(&inline_value(val)?);
        out.push('\n');
    }
    for (k, val) in pairs {
        if let Value::Arr(items) = val {
            if is_obj_array(val) {
                let mut p = path.to_vec();
                p.push(k.clone());
                let header: Vec<String> = p.iter().map(|s| toml_key(s)).collect();
                for item in items {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str("[[");
                    out.push_str(&header.join("."));
                    out.push_str("]]\n");
                    if let Value::Obj(o) = item {
                        emit_table(o, &p, out)?;
                    }
                }
            }
        }
    }
    for (k, val) in pairs {
        if let Value::Obj(o) = val {
            let mut p = path.to_vec();
            p.push(k.clone());
            let header: Vec<String> = p.iter().map(|s| toml_key(s)).collect();
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(&header.join("."));
            out.push_str("]\n");
            emit_table(o, &p, out)?;
        }
    }
    Ok(())
}

fn toml_key(k: &str) -> String {
    if !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        k.to_string()
    } else {
        toml_string(k)
    }
}

fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn inline_value(v: &Value) -> Result<String, String> {
    match v {
        Value::Null => Err("TOML cannot represent null values".into()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Num(Number::Int(i)) => Ok(i.to_string()),
        Value::Num(Number::Float(f)) => {
            if !f.is_finite() {
                Err("TOML cannot represent non-finite floats here".into())
            } else {
                let s = format!("{}", f);
                Ok(if !s.contains('.') && !s.contains('e') && !s.contains('E') { format!("{}.0", s) } else { s })
            }
        }
        Value::Str(s) => Ok(toml_string(s)),
        Value::Arr(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for it in items {
                parts.push(inline_value(it)?);
            }
            Ok(format!("[{}]", parts.join(", ")))
        }
        Value::Obj(o) => {
            let mut parts = Vec::with_capacity(o.len());
            for (k, val) in o {
                parts.push(format!("{} = {}", toml_key(k), inline_value(val)?));
            }
            Ok(format!("{{ {} }}", parts.join(", ")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    #[test]
    fn basic_tables_and_values() {
        let src = r#"
# config
title = "TOML Example"
enabled = true
count = 42
ratio = 3.14
hex = 0xDEAD_BEEF
bin = 0b1010
tags = ["a", "b", "c"]
date = 1979-05-27T07:32:00Z

[owner]
name = "Tom"
dob = 1979-05-27T07:32:00-08:00

[database]
ports = [
  8000,
  8001,
]
enabled = true
"#;
        let v = parse(src).unwrap();
        assert_eq!(v.get_str("title"), Some("TOML Example"));
        assert_eq!(v.get_bool("enabled"), Some(true));
        assert_eq!(v.get_i64("count"), Some(42));
        assert_eq!(v.get_f64("ratio"), Some(3.14));
        assert_eq!(v.get_i64("hex"), Some(0xDEADBEEF));
        assert_eq!(v.get_i64("bin"), Some(10));
        assert_eq!(v.get_arr("tags").unwrap().len(), 3);
        assert_eq!(v.get_str("date"), Some("1979-05-27T07:32:00Z"));
        assert_eq!(v.get("owner").unwrap().get_str("name"), Some("Tom"));
        assert_eq!(v.get("database").unwrap().get_arr("ports").unwrap().len(), 2);
    }

    #[test]
    fn dotted_keys_inline_tables_and_aot() {
        let src = r#"
a.b.c = 1
name.first = "Ada"
name.last = "Lovelace"
point = { x = 1, y = 2 }
[[products]]
name = "Hammer"
sku = 738594937
[[products]]
name = "Nail"
color = "gray"
[products.dims]
w = 1
"#;
        let v = parse(src).unwrap();
        assert_eq!(v.get("a").unwrap().get("b").unwrap().get_i64("c"), Some(1));
        assert_eq!(v.get("name").unwrap().get_str("last"), Some("Lovelace"));
        assert_eq!(v.get("point").unwrap().get_i64("y"), Some(2));
        let products = v.get_arr("products").unwrap();
        assert_eq!(products.len(), 2);
        assert_eq!(products[0].get_str("name"), Some("Hammer"));
        assert_eq!(products[1].get("dims").unwrap().get_i64("w"), Some(1));
    }

    #[test]
    fn strings_multiline_escapes() {
        let src = "basic = \"line\\n\\u00e9\\tend\"\nlit = 'C:\\Users\\x'\nml = \"\"\"\nfirst\nsecond\"\"\"\nfold = \"\"\"\\\n  joined \\\n  text\"\"\"\nraw = '''\nno \\ escape\n'''\n";
        let v = parse(src).unwrap();
        assert_eq!(v.get_str("basic"), Some("line\né\tend"));
        assert_eq!(v.get_str("lit"), Some("C:\\Users\\x"));
        assert_eq!(v.get_str("ml"), Some("first\nsecond"));
        assert_eq!(v.get_str("fold"), Some("joined text"));
        assert_eq!(v.get_str("raw"), Some("no \\ escape\n"));
    }

    #[test]
    fn emit_roundtrip() {
        let v = jparse(r#"{"title":"demo","count":3,"ratio":1.5,"ok":true,"tags":["a","b"],"owner":{"name":"Ada","age":36,"tags":["x"]},"products":[{"name":"a","n":1},{"name":"b","sub":{"x":2}}]}"#).unwrap();
        let t = to_toml(&v).unwrap();
        let back = parse(&t).unwrap();
        assert_eq!(back.get_str("title"), Some("demo"));
        assert_eq!(back.get_i64("count"), Some(3));
        assert_eq!(back.get_f64("ratio"), Some(1.5));
        assert_eq!(back.get("owner").unwrap().get_i64("age"), Some(36));
        assert_eq!(back.get_arr("products").unwrap().len(), 2);
        assert_eq!(back.get_arr("products").unwrap()[1].get("sub").unwrap().get_i64("x"), Some(2));
        let bad = to_toml(&jparse(r#"{"a":null}"#).unwrap());
        assert!(bad.is_err());
        assert!(to_toml(&Value::Arr(vec![])).is_err());
    }

    #[test]
    fn parse_errors() {
        assert!(parse("a = ").is_err());
        assert!(parse("a = 'unterminated").is_err());
        assert!(parse("a = 1\na = 2\n").is_err());
        assert!(parse("a = [1, 2\n").is_err());
        assert!(parse("no equals here").is_err());
    }
}
