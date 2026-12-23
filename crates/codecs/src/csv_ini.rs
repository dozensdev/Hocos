//! CSV / TSV (RFC 4180) and INI parsing + writing, with JSON value mapping.

use hocos_core::json::Value;

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

/// Parse delimited text into rows of fields. Handles quoted fields, doubled
/// quotes, embedded newlines, CRLF/LF and a leading BOM. Blank lines are skipped.
pub fn parse_rows(input: &str, delimiter: u8) -> Result<Vec<Vec<String>>, String> {
    let s = input.strip_prefix('\u{feff}').unwrap_or(input);
    let delim = delimiter as char;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut quoted_field = false;
    let mut chars = s.chars().peekable();
    let mut line = 1usize;
    let mut any_field_material = false;
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                if c == '\n' {
                    line += 1;
                }
                field.push(c);
            }
            continue;
        }
        if c == '"' && field.is_empty() {
            in_quotes = true;
            quoted_field = true;
            any_field_material = true;
            continue;
        }
        if c == delim {
            row.push(std::mem::take(&mut field));
            any_field_material = true;
            quoted_field = false;
            continue;
        }
        if c == '\r' || c == '\n' {
            if c == '\r' && chars.peek() == Some(&'\n') {
                chars.next();
            }
            if c == '\n' {
                line += 1;
            }
            if any_field_material || !row.is_empty() || quoted_field {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            field.clear();
            any_field_material = false;
            quoted_field = false;
            continue;
        }
        field.push(c);
        any_field_material = true;
    }
    if in_quotes {
        return Err(format!("CSV parse error: unterminated quoted field starting before line {}", line));
    }
    if any_field_material || !row.is_empty() || quoted_field {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

/// Serialize rows as CSV with minimal quoting.
pub fn write_rows(rows: &[Vec<String>], delimiter: u8, quote_all: bool) -> String {
    let delim = delimiter as char;
    let mut out = String::new();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                out.push(delim);
            }
            let must_quote = quote_all
                || cell.contains(delim)
                || cell.contains('"')
                || cell.contains('\n')
                || cell.contains('\r')
                || cell.starts_with(' ')
                || cell.ends_with(' ');
            if must_quote {
                out.push('"');
                for c in cell.chars() {
                    if c == '"' {
                        out.push('"');
                    }
                    out.push(c);
                }
                out.push('"');
            } else {
                out.push_str(cell);
            }
        }
        out.push('\n');
    }
    out
}

/// Try to infer a JSON scalar from a CSV cell.
pub fn infer_cell(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() {
        return Value::Str(s.to_string());
    }
    match t {
        "true" | "TRUE" => return Value::Bool(true),
        "false" | "FALSE" => return Value::Bool(false),
        "null" | "NULL" => return Value::Null,
        _ => {}
    }
    let digits = t.strip_prefix(['-', '+']).unwrap_or(t);
    let no_leading_zero = digits.len() <= 1 || !digits.starts_with('0');
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) && no_leading_zero {
        if let Ok(i) = t.parse::<i64>() {
            return Value::int(i);
        }
    }
    if t.contains('.') || t.contains('e') || t.contains('E') {
        let valid = {
            let body = t.strip_prefix(['-', '+']).unwrap_or(t);
            !body.is_empty()
                && body.bytes().next().map(|b| b.is_ascii_digit() || b == b'.').unwrap_or(false)
                && body.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
        };
        let mantissa = t.split(['e', 'E']).next().unwrap_or(t);
        let leading_ok = !(mantissa.starts_with("0") && mantissa.len() > 1 && mantissa.as_bytes()[1].is_ascii_digit());
        if valid && leading_ok {
            if let Ok(f) = t.parse::<f64>() {
                if f.is_finite() {
                    return Value::float(f);
                }
            }
        }
    }
    Value::Str(s.to_string())
}

/// Convert parsed rows to JSON: rows of objects when `header` is true, else
/// rows of arrays. `infer_types` converts numeric/boolean cells.
pub fn rows_to_value(rows: &[Vec<String>], header: bool, infer_types: bool) -> Value {
    let conv = |s: &str| if infer_types { infer_cell(s) } else { Value::Str(s.to_string()) };
    if rows.is_empty() {
        return Value::Arr(Vec::new());
    }
    if !header {
        return Value::Arr(
            rows.iter()
                .map(|r| Value::Arr(r.iter().map(|c| conv(c)).collect()))
                .collect(),
        );
    }
    let headers: Vec<String> = rows[0]
        .iter()
        .enumerate()
        .map(|(i, h)| {
            let t = h.trim();
            if t.is_empty() {
                format!("column_{}", i + 1)
            } else {
                t.to_string()
            }
        })
        .collect();
    let mut out = Vec::new();
    for r in &rows[1..] {
        let mut pairs: Vec<(String, Value)> = Vec::with_capacity(headers.len());
        for (i, h) in headers.iter().enumerate() {
            let v = r.get(i).map(|c| conv(c)).unwrap_or(Value::Null);
            pairs.push((h.clone(), v));
        }
        out.push(Value::Obj(pairs));
    }
    Value::Arr(out)
}

/// Parse CSV text directly to JSON.
pub fn parse_to_value(input: &str, delimiter: u8, header: bool, infer_types: bool) -> Result<Value, String> {
    let rows = parse_rows(input, delimiter)?;
    Ok(rows_to_value(&rows, header, infer_types))
}

/// Convert a JSON value (array of objects or array of arrays) to CSV rows.
/// Returns (headers_optional, rows).
pub fn value_to_rows(v: &Value) -> Result<(Option<Vec<String>>, Vec<Vec<String>>), String> {
    let items = match v {
        Value::Arr(a) => a,
        other => return Err(format!("expected an array of rows, got {}", other.type_name())),
    };
    if items.is_empty() {
        return Ok((None, Vec::new()));
    }
    if items.iter().all(|i| matches!(i, Value::Arr(_))) {
        let rows: Vec<Vec<String>> = items
            .iter()
            .map(|i| i.as_arr().unwrap().iter().map(cell_to_string).collect())
            .collect();
        return Ok((None, rows));
    }
    if items.iter().any(|i| !matches!(i, Value::Obj(_))) {
        // array of scalars -> single column
        let rows = items.iter().map(|i| vec![cell_to_string(i)]).collect();
        return Ok((Some(vec!["value".to_string()]), rows));
    }
    let mut headers: Vec<String> = Vec::new();
    for item in items {
        if let Value::Obj(pairs) = item {
            for (k, _) in pairs {
                if !headers.contains(k) {
                    headers.push(k.clone());
                }
            }
        }
    }
    let mut rows: Vec<Vec<String>> = Vec::with_capacity(items.len());
    for item in items {
        let mut row = Vec::with_capacity(headers.len());
        for h in &headers {
            let cell = match item.get(h) {
                None | Some(Value::Null) => String::new(),
                Some(Value::Str(s)) => s.clone(),
                Some(Value::Arr(a)) => a.iter().map(cell_to_string).collect::<Vec<_>>().join(";"),
                Some(other) => other.to_json(),
            };
            row.push(cell);
        }
        rows.push(row);
    }
    Ok((Some(headers), rows))
}

/// Convert a JSON array of objects/arrays directly to CSV text (header included).
pub fn write_value(v: &Value, delimiter: u8, quote_all: bool) -> Result<String, String> {
    let (headers, rows) = value_to_rows(v)?;
    let mut all: Vec<Vec<String>> = Vec::with_capacity(rows.len() + 1);
    if let Some(h) = headers {
        all.push(h);
    }
    all.extend(rows);
    Ok(write_rows(&all, delimiter, quote_all))
}

fn cell_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        other => other.to_json(),
    }
}

// ---------------------------------------------------------------------------
// INI
// ---------------------------------------------------------------------------

/// Parse INI text into a JSON object. Sections become nested objects; keys
/// before any section live at the top level. Values stay strings.
pub fn ini_parse(input: &str) -> Result<Value, String> {
    let mut root: Vec<(String, Value)> = Vec::new();
    let mut section: Option<String> = None;
    for (idx, raw_line) in input.lines().enumerate() {
        let no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            let end = line.find(']').ok_or_else(|| format!("line {}: unterminated section header", no))?;
            let name = line[1..end].trim();
            if name.is_empty() {
                return Err(format!("line {}: empty section name", no));
            }
            let trailing = line[end + 1..].trim();
            if !trailing.is_empty() && !trailing.starts_with(';') && !trailing.starts_with('#') {
                return Err(format!("line {}: unexpected text after section header", no));
            }
            if !root.iter().any(|(k, v)| k == name && matches!(v, Value::Obj(_))) {
                root.push((name.to_string(), Value::Obj(Vec::new())));
            }
            section = Some(name.to_string());
            continue;
        }
        let sep = line.find('=').or_else(|| line.find(':'));
        let sep = match sep {
            Some(s) => s,
            None => return Err(format!("line {}: expected 'key = value'", no)),
        };
        let key = line[..sep].trim();
        if key.is_empty() {
            return Err(format!("line {}: empty key", no));
        }
        let mut val = line[sep + 1..].trim().to_string();
        if val.len() >= 2 && ((val.starts_with('"') && val.ends_with('"')) || (val.starts_with('\'') && val.ends_with('\''))) {
            let q = val.chars().next().unwrap();
            val = val[1..val.len() - 1].to_string();
            if q == '"' {
                val = val.replace("\\n", "\n").replace("\\t", "\t").replace("\\\"", "\"").replace("\\\\", "\\");
            }
        }
        let target = match &section {
            Some(s) => root.iter_mut().find(|(k, _)| k == s).and_then(|(_, v)| v.as_obj_mut()).unwrap(),
            None => &mut root,
        };
        if let Some(slot) = target.iter_mut().find(|(k, _)| k == key) {
            slot.1 = Value::Str(val);
        } else {
            target.push((key.to_string(), Value::Str(val)));
        }
    }
    Ok(Value::Obj(root))
}

/// Serialize a JSON object as INI text.
pub fn ini_write(v: &Value) -> Result<String, String> {
    let pairs = match v {
        Value::Obj(o) => o,
        other => return Err(format!("INI requires an object at the top level, got {}", other.type_name())),
    };
    let mut out = String::new();
    ini_write_table(pairs, &[], &mut out)?;
    Ok(out)
}

fn ini_write_table(pairs: &[(String, Value)], prefix: &[String], out: &mut String) -> Result<(), String> {
    // scalar keys first
    for (k, val) in pairs {
        if matches!(val, Value::Obj(_)) {
            continue;
        }
        if matches!(val, Value::Null) {
            continue;
        }
        let s = match val {
            Value::Str(s) => s.clone(),
            Value::Arr(a) => a.iter().map(cell_to_string).collect::<Vec<_>>().join(", "),
            other => other.to_json(),
        };
        out.push_str(k);
        out.push_str(" = ");
        out.push_str(&s);
        out.push('\n');
    }
    for (k, val) in pairs {
        if let Value::Obj(sub) = val {
            let mut path = prefix.to_vec();
            path.push(k.clone());
            if !out.is_empty() {
                out.push('\n');
            }
            out.push('[');
            out.push_str(&path.join("."));
            out.push_str("]\n");
            ini_write_table(sub, &path, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    #[test]
    fn csv_parse_basics() {
        let rows = parse_rows("a,b,c\n1,2,3\n", b',').unwrap();
        assert_eq!(rows, vec![vec!["a", "b", "c"], vec!["1", "2", "3"]]);
        let rows = parse_rows("a,\"b,c\",\"say \"\"hi\"\"\"\r\n1,2,3", b',').unwrap();
        assert_eq!(rows[0], vec!["a", "b,c", "say \"hi\""]);
        assert_eq!(rows[1], vec!["1", "2", "3"]);
        let rows = parse_rows("a,\"multi\nline\",c\n", b',').unwrap();
        assert_eq!(rows[0][1], "multi\nline");
        assert_eq!(parse_rows("\u{feff}x,y\n", b',').unwrap(), vec![vec!["x", "y"]]);
        assert!(parse_rows("a,\"unterminated", b',').is_err());
    }

    #[test]
    fn csv_json_mapping() {
        let v = parse_to_value("id,name,score,active\n1,Ada,9.5,true\n2,\"Bob, Jr\",7,false\n007,Zero,1,true\n", b',', true, true).unwrap();
        let rows = v.as_arr().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].get_i64("id"), Some(1));
        assert_eq!(rows[0].get_str("name"), Some("Ada"));
        assert_eq!(rows[0].get_f64("score"), Some(9.5));
        assert_eq!(rows[0].get_bool("active"), Some(true));
        assert_eq!(rows[1].get_str("name"), Some("Bob, Jr"));
        assert_eq!(rows[2].get_str("id"), Some("007")); // leading zero preserved
        // array mode keeps strings
        let v2 = parse_to_value("1,2\n3,4\n", b',', false, false).unwrap();
        assert_eq!(v2.idx(0).unwrap().idx(1).unwrap().as_str(), Some("2"));
        // TSV
        let v3 = parse_to_value("a\tb\n1\t2\n", b'\t', true, true).unwrap();
        assert_eq!(v3.idx(0).unwrap().get_i64("b"), Some(2));
    }

    #[test]
    fn csv_write_roundtrip() {
        let v = jparse(r#"[{"name":"Ada","note":"a,b","q":"say \"hi\"","n":1},{"name":"Bob","note":"line\nbreak","q":"","n":2}]"#).unwrap();
        let (headers, _rows) = value_to_rows(&v).unwrap();
        assert_eq!(headers.unwrap(), vec!["name", "note", "q", "n"]);
        let text = write_value(&v, b',', false).unwrap();
        let back = parse_to_value(&text, b',', true, true).unwrap();
        assert_eq!(back.idx(0).unwrap().get_str("note"), Some("a,b"));
        assert_eq!(back.idx(0).unwrap().get_str("q"), Some("say \"hi\""));
        assert_eq!(back.idx(1).unwrap().get_str("note"), Some("line\nbreak"));
        assert_eq!(back.idx(1).unwrap().get_i64("n"), Some(2));
        assert!(value_to_rows(&Value::from("x")).is_err());
    }

    #[test]
    fn ini_roundtrip() {
        let src = "; config\nhost = localhost\nport = 8080\n\n[database]\nname = 'app db'\nuser = \"admin\"\n[flags]\ndebug = true\n";
        let v = ini_parse(src).unwrap();
        assert_eq!(v.get_str("host"), Some("localhost"));
        assert_eq!(v.get("database").unwrap().get_str("name"), Some("app db"));
        assert_eq!(v.get("database").unwrap().get_str("user"), Some("admin"));
        assert_eq!(v.get("flags").unwrap().get_str("debug"), Some("true"));
        let text = ini_write(&v).unwrap();
        let back = ini_parse(&text).unwrap();
        assert_eq!(back, v);
        assert!(ini_parse("[bad\n").is_err());
        assert!(ini_parse("novalue\n").is_err());
        assert!(ini_write(&Value::Arr(vec![])).is_err());
    }
}
