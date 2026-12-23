//! Data processing tools: SQL queries, filter/sort/group/aggregate/dedupe,
//! join/select/rename/transform/validate/stats/summary/convert_types,
//! JSONPath / XPath / CSS selectors, and a streaming pipeline.

use crate::common::*;
use crate::convert::{cell_str, sniff_format};
use hocos_codecs::csv_ini;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::collections::{BTreeMap, HashSet};

// ---------------------------------------------------------------------------
// Row input helpers
// ---------------------------------------------------------------------------

/// Load rows from `input`/`input_path` (+ optional `input_base64`):
/// JSON arrays, JSONL, CSV/TSV, or arrays of JSON objects.
pub(crate) fn load_rows(ctx: &mut Ctx, args: &Value, key: &str) -> Result<Vec<Value>, ToolError> {
    let path_key = format!("{}_path", key);
    let b64_key = format!("{}_base64", key);
    // Direct structured value
    if args.get(&path_key).is_none() && args.get(&b64_key).is_none() {
        match args.get(key) {
            Some(Value::Arr(a)) => return Ok(a.clone()),
            Some(Value::Obj(_)) => {
                // Allow {"rows": [...]} or a single object -> single-row table.
                if let Some(v) = args.get(key) {
                    if let Some(rows) = v.get("rows").and_then(|r| r.as_arr()) {
                        return Ok(rows.clone());
                    }
                    return Ok(vec![v.clone()]);
                }
                return Ok(Vec::new());
            }
            Some(Value::Str(s)) => return parse_rows_text(ctx, s.as_bytes(), None, args),
            Some(Value::Null) | None => {}
            Some(other) => return Ok(vec![other.clone()]),
        }
    }
    let ext = args.get(&path_key).and_then(|v| v.as_str()).map(|p| p.to_string());
    let data: Vec<u8> = if let Some(p) = &ext {
        let resolved = ctx.resolve_read(p)?;
        ctx.read_bytes(&resolved)?
    } else if let Some(b64) = args.get(&b64_key).and_then(|v| v.as_str()) {
        hocos_codecs::encode::base64_decode(b64).map_err(|e| ToolError::invalid_param(&b64_key, e))?
    } else {
        return Err(ToolError::invalid_param(key, format!("missing '{}' (rows, JSON/CSV text, or '{}=<file>')", key, path_key)));
    };
    let ext_hint = ext.as_deref().and_then(|p| std::path::Path::new(p).extension().and_then(|e| e.to_str())).map(|e| e.to_ascii_lowercase());
    parse_rows_text(ctx, &data, ext_hint.as_deref(), args)
}

fn parse_rows_text(_ctx: &mut Ctx, data: &[u8], ext: Option<&str>, args: &Value) -> Result<Vec<Value>, ToolError> {
    let text = String::from_utf8_lossy(data).into_owned();
    let trimmed = text.trim_start();
    // JSON array / object
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        if let Ok(v) = hocos_core::json::parse(&text) {
            return match v {
                Value::Arr(a) => Ok(a),
                Value::Obj(o) => {
                    if let Some((_, Value::Arr(a))) = o.iter().find(|(k, _)| k == "rows" || k == "data" || k == "items") {
                        Ok(a.clone())
                    } else {
                        Ok(vec![Value::Obj(o)])
                    }
                }
                other => Ok(vec![other]),
            };
        }
    }
    let (fmt, _, _) = sniff_format(data, ext);
    match fmt.as_str() {
        "jsonl" => {
            let rows = hocos_core::json::parse_jsonl(&text).map_err(|(l, e)| ToolError::parse(format!("invalid JSONL at line {}: {}", l, e)))?;
            Ok(rows)
        }
        "csv" | "tsv" | "text" => {
            // Try JSONL first when it looks like objects per line.
            if trimmed.starts_with('{') {
                if let Ok(rows) = hocos_core::json::parse_jsonl(&text) {
                    if !rows.is_empty() {
                        return Ok(rows);
                    }
                }
            }
            let delimiter = opt_str(args, "delimiter").and_then(|d| d.chars().next()).unwrap_or(if fmt == "tsv" { '\t' } else { ',' });
            if delimiter as u32 > 127 {
                return Err(ToolError::invalid_param("delimiter", "delimiter must be a single ASCII character"));
            }
            let header = opt_bool(args, "header", true);
            let infer = opt_bool(args, "infer_types", true);
            let parsed = csv_ini::parse_to_value(&text, delimiter as u8, header, infer).map_err(|e| ToolError::parse(format!("invalid CSV input: {}", e)))?;
            match parsed {
                Value::Arr(a) => Ok(a),
                other => Ok(vec![other]),
            }
        }
        other => Err(ToolError::invalid(format!("cannot interpret input as rows (detected format '{}')", other))
            .with_hint("provide a JSON array of objects, JSONL, or CSV/TSV text/file")),
    }
}

pub(crate) fn ensure_objects(rows: &[Value]) -> Result<Vec<Value>, ToolError> {
    if rows.iter().all(|r| matches!(r, Value::Obj(_))) {
        return Ok(rows.to_vec());
    }
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    // Array of arrays -> objects with column names column_1..N
    if rows.iter().all(|r| matches!(r, Value::Arr(_))) {
        let width = rows.iter().filter_map(|r| r.as_arr()).map(Vec::len).max().unwrap_or(0);
        let out: Vec<Value> = rows
            .iter()
            .filter_map(|r| r.as_arr())
            .map(|cells| {
                let mut pairs = Vec::with_capacity(width);
                for i in 0..width {
                    pairs.push((format!("column_{}", i + 1), cells.get(i).cloned().unwrap_or(Value::Null)));
                }
                Value::Obj(pairs)
            })
            .collect();
        return Ok(out);
    }
    Err(ToolError::invalid("rows must be JSON objects (or arrays of cells); use data.query for SQL on nested data"))
}

pub(crate) fn schema_of(rows: &[Value]) -> Vec<String> {
    let mut schema = Vec::new();
    for r in rows {
        if let Value::Obj(pairs) = r {
            for (k, _) in pairs {
                if !schema.contains(k) {
                    schema.push(k.clone());
                }
            }
        }
    }
    schema
}

pub(crate) fn field(row: &Value, name: &str) -> Value {
    if let Some(v) = row.get(name) {
        return v.clone();
    }
    if name.contains('.') {
        return get_path(row, name).cloned().unwrap_or(Value::Null);
    }
    Value::Null
}

pub(crate) fn cmp_op(a: &Value, op: &str, b: &Value) -> Result<bool, ToolError> {
    let ord = || -> Option<std::cmp::Ordering> {
        match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) if !matches!(a, Value::Bool(_)) && !matches!(b, Value::Bool(_)) && !matches!(a, Value::Str(_)) && !matches!(b, Value::Str(_)) => x.partial_cmp(&y),
            _ => match (a, b) {
                (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
                _ => None,
            },
        }
    };
    Ok(match op {
        "eq" | "=" | "==" => a == b,
        "ne" | "!=" | "<>" => a != b,
        "gt" | ">" => ord().map(|o| o == std::cmp::Ordering::Greater).unwrap_or(false),
        "gte" | ">=" => ord().map(|o| o != std::cmp::Ordering::Less).unwrap_or(false),
        "lt" | "<" => ord().map(|o| o == std::cmp::Ordering::Less).unwrap_or(false),
        "lte" | "<=" => ord().map(|o| o != std::cmp::Ordering::Greater).unwrap_or(false),
        "contains" => match a {
            Value::Str(s) => s.contains(b.as_str().unwrap_or(&b.to_json())),
            Value::Arr(arr) => arr.iter().any(|x| x == b),
            _ => false,
        },
        "startswith" => a.as_str().map(|s| s.starts_with(b.as_str().unwrap_or(""))).unwrap_or(false),
        "endswith" => a.as_str().map(|s| s.ends_with(b.as_str().unwrap_or(""))).unwrap_or(false),
        "in" => b.as_arr().map(|arr| arr.iter().any(|x| x == a)).unwrap_or(false),
        "isnull" => a.is_null(),
        "notnull" => !a.is_null(),
        other => {
            return Err(ToolError::invalid_param("op", format!("unknown operator '{}'", other))
                .with_hint("use eq, ne, gt, gte, lt, lte, contains, startswith, endswith, in, isnull, notnull"))
        }
    })
}

pub(crate) fn rows_key(row: &Value, by: &[String]) -> String {
    if by.is_empty() {
        return row.to_json();
    }
    Value::Arr(by.iter().map(|f| field(row, f)).collect()).to_json()
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

fn t_query(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let query = req_str(args, "query")?;
    let table_name = opt_str(args, "table").unwrap_or("data");
    let mut tables: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    tables.insert(table_name.to_string(), rows.clone());
    let result = hocos_codecs::sql::execute(query, &tables).map_err(ToolError::parse)?;
    let mut pairs = vec![
        ("columns", result.get("columns").cloned().unwrap_or(Value::Arr(Vec::new()))),
        ("rows", result.get("rows").cloned().unwrap_or(Value::Arr(Vec::new()))),
        ("row_count", result.get("row_count").cloned().unwrap_or(Value::from(0))),
        ("total_rows", result.get("total_rows").cloned().unwrap_or(Value::from(0))),
        ("table", Value::from(table_name)),
    ];
    pairs.push(("input_rows", Value::from(rows.len())));
    Ok(obj(pairs))
}

fn t_filter(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = load_rows(ctx, args, "input")?;
    let conds = args.get("conditions").ok_or_else(|| ToolError::invalid_param("conditions", "missing conditions"))?;
    let mut list: Vec<(String, String, Value)> = Vec::new();
    match conds {
        Value::Obj(pairs) => {
            for (k, v) in pairs {
                list.push((k.clone(), "eq".to_string(), v.clone()));
            }
        }
        Value::Arr(items) => {
            for item in items {
                let f = item.get_str("field").ok_or_else(|| ToolError::invalid_param("conditions", "each condition needs 'field'"))?;
                let op = item.get_str("op").unwrap_or("eq").to_string();
                let val = item.get("value").cloned().unwrap_or(Value::Null);
                list.push((f.to_string(), op, val));
            }
        }
        _ => return Err(ToolError::invalid_param("conditions", "conditions must be an object {field: value} or an array of {field, op, value}")),
    }
    let mut out = Vec::new();
    for row in &rows {
        let mut ok = true;
        for (f, op, val) in &list {
            if !cmp_op(&field(row, f), op, val)? {
                ok = false;
                break;
            }
        }
        if ok {
            out.push(row.clone());
        }
    }
    let count = out.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("input_count", Value::from(rows.len())),
        ("rows", Value::Arr(out)),
    ]))
}

pub(crate) fn sort_rows(rows: &mut [Value], keys: &[String]) {
    rows.sort_by(|a, b| {
        for key in keys {
            let (field_name, desc) = if let Some(rest) = key.strip_prefix('-') {
                (rest, true)
            } else if let Some(rest) = key.strip_prefix('+') {
                (rest, false)
            } else {
                (key.as_str(), false)
            };
            let av = field(a, field_name);
            let bv = field(b, field_name);
            let ord = match (&av, &bv) {
                (Value::Null, Value::Null) => std::cmp::Ordering::Equal,
                (Value::Null, _) => std::cmp::Ordering::Greater,
                (_, Value::Null) => std::cmp::Ordering::Less,
                (Value::Num(x), Value::Num(y)) => x.as_f64().partial_cmp(&y.as_f64()).unwrap_or(std::cmp::Ordering::Equal),
                (Value::Str(x), Value::Str(y)) => x.cmp(y),
                (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
                _ => av.to_json().cmp(&bv.to_json()),
            };
            let ord = if desc { ord.reverse() } else { ord };
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        }
        std::cmp::Ordering::Equal
    });
}

fn t_sort(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let mut rows = load_rows(ctx, args, "input")?;
    let keys = string_list(args.get("by"));
    if keys.is_empty() {
        return Err(ToolError::invalid_param("by", "provide a field name (prefix with '-' for descending) or an array of fields"));
    }
    sort_rows(&mut rows, &keys);
    let count = rows.len();
    Ok(obj(vec![("count", Value::from(count)), ("rows", Value::Arr(rows))]))
}

fn t_group(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = load_rows(ctx, args, "input")?;
    let by = string_list(args.get("by"));
    if by.is_empty() {
        return Err(ToolError::invalid_param("by", "provide one or more fields to group by"));
    }
    if !rows.is_empty() {
        let mut available: Vec<String> = Vec::new();
        for r in &rows {
            if let Some(entries) = r.as_obj() {
                for (k, _) in entries {
                    if !available.iter().any(|a| a == k) {
                        available.push(k.clone());
                    }
                }
            }
        }
        for f in &by {
            let root_key = f.split('.').next().unwrap_or(f.as_str());
            let found = rows.iter().any(|r| {
                r.as_obj()
                    .map(|entries| entries.iter().any(|(k, _)| k == f || k == root_key))
                    .unwrap_or(false)
            });
            if !found {
                let hint = if available.is_empty() {
                    "rows are not objects with named fields".to_string()
                } else {
                    format!("available fields: {}", available.join(", "))
                };
                return Err(ToolError::invalid_param(
                    "by",
                    format!("unknown field '{}' in data.group", f),
                )
                .with_hint(hint));
            }
        }
    }
    let include_rows = opt_bool(args, "include_rows", true);
    let mut groups: Vec<(String, Value, Vec<Value>)> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for row in rows {
        let key_json = rows_key(&row, &by);
        let key_obj = Value::obj(by.iter().map(|f| (f.as_str(), field(&row, f))).collect());
        match index.get(&key_json) {
            Some(&i) => groups[i].2.push(row),
            None => {
                index.insert(key_json.clone(), groups.len());
                groups.push((key_json, key_obj, vec![row]));
            }
        }
    }
    let out: Vec<Value> = groups
        .into_iter()
        .map(|(_, key, members)| {
            let mut pairs: Vec<(&str, Value)> = vec![("key", key), ("count", Value::from(members.len()))];
            if include_rows {
                pairs.push(("rows", Value::Arr(members)));
            }
            obj(pairs)
        })
        .collect();
    let count = out.len();
    Ok(obj(vec![("group_count", Value::from(count)), ("groups", Value::Arr(out))]))
}

pub(crate) fn compute_metric(rows: &[Value], op: &str, field_name: Option<&str>) -> Result<Value, ToolError> {
    match op {
        "count" => Ok(Value::from(match field_name {
            None => rows.len(),
            Some(f) => rows.iter().filter(|r| !field(r, f).is_null()).count(),
        })),
        "count_distinct" => {
            let f = field_name.ok_or_else(|| ToolError::invalid("count_distinct needs a field"))?;
            let mut set: HashSet<String> = HashSet::new();
            for r in rows {
                let v = field(r, f);
                if !v.is_null() {
                    set.insert(v.to_json());
                }
            }
            Ok(Value::from(set.len()))
        }
        "sum" | "avg" => {
            let f = field_name.ok_or_else(|| ToolError::invalid(format!("{} needs a field", op)))?;
            let mut sum = 0f64;
            let mut n = 0usize;
            let mut all_int = true;
            for r in rows {
                let v = field(r, f);
                if let Some(x) = v.as_f64() {
                    if matches!(v, Value::Str(_)) || matches!(v, Value::Bool(_)) {
                        continue;
                    }
                    if !matches!(v, Value::Num(hocos_core::Number::Int(_))) {
                        all_int = false;
                    }
                    sum += x;
                    n += 1;
                }
            }
            if n == 0 {
                return Ok(Value::Null);
            }
            if op == "avg" {
                Ok(Value::float(sum / n as f64))
            } else if all_int && sum.fract() == 0.0 && sum.abs() < 9e15 {
                Ok(Value::int(sum as i64))
            } else {
                Ok(Value::float(sum))
            }
        }
        "min" | "max" => {
            let f = field_name.ok_or_else(|| ToolError::invalid(format!("{} needs a field", op)))?;
            let mut best: Option<Value> = None;
            for r in rows {
                let v = field(r, f);
                if v.is_null() {
                    continue;
                }
                let replace = match &best {
                    None => true,
                    Some(b) => {
                        let ord = match (b, &v) {
                            (Value::Num(x), Value::Num(y)) => x.as_f64().partial_cmp(&y.as_f64()),
                            (Value::Str(x), Value::Str(y)) => Some(x.cmp(y)),
                            _ => None,
                        };
                        match ord {
                            Some(std::cmp::Ordering::Greater) => op == "min",
                            Some(std::cmp::Ordering::Less) => op == "max",
                            _ => false,
                        }
                    }
                };
                if replace {
                    best = Some(v);
                }
            }
            Ok(best.unwrap_or(Value::Null))
        }
        other => Err(ToolError::invalid_param("op", format!("unknown aggregation '{}'", other))
            .with_hint("use count, count_distinct, sum, avg, min, max")),
    }
}

fn t_aggregate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let metrics_v = args.get("metrics").ok_or_else(|| ToolError::invalid_param("metrics", "missing metrics object"))?;
    let metrics = metrics_v.as_obj().ok_or_else(|| ToolError::invalid_param("metrics", "metrics must be an object like {\"total\": {\"op\": \"sum\", \"field\": \"amount\"}}"))?;
    let by = string_list(args.get("by"));
    let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
    if by.is_empty() {
        groups.push((Value::Null, rows.clone()));
    } else {
        let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for row in rows {
            let k = rows_key(&row, &by);
            match index.get(&k) {
                Some(&i) => groups[i].1.push(row),
                None => {
                    index.insert(k, groups.len());
                    let key_obj = Value::obj(by.iter().map(|f| (f.as_str(), field(&row, f))).collect());
                    groups.push((key_obj, vec![row]));
                }
            }
        }
    }
    let mut out = Vec::new();
    for (key, members) in &groups {
        let mut pairs: Vec<(String, Value)> = Vec::new();
        if !by.is_empty() {
            pairs.push(("key".into(), key.clone()));
        }
        pairs.push(("count".into(), Value::from(members.len())));
        for (name, spec) in metrics {
            let op = spec.get_str("op").ok_or_else(|| ToolError::invalid_param("metrics", format!("metric '{}' needs an 'op'", name)))?;
            let field_name = spec.get_str("field");
            let v = compute_metric(members, op, field_name).map_err(|e| e.with_param("metrics"))?;
            pairs.push((name.clone(), v));
        }
        out.push(Value::Obj(pairs));
    }
    let count = out.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("grouped", Value::Bool(!by.is_empty())),
        ("groups", Value::Arr(out)),
    ]))
}

fn t_dedupe(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = load_rows(ctx, args, "input")?;
    let by = string_list(args.get("by"));
    let mut seen: HashSet<String> = HashSet::new();
    let input_count = rows.len();
    let out: Vec<Value> = rows.into_iter().filter(|r| seen.insert(rows_key(r, &by))).collect();
    let count = out.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("removed", Value::from(input_count - count)),
        ("rows", Value::Arr(out)),
    ]))
}

fn t_join(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let left = ensure_objects(&load_rows(ctx, args, "left")?)?;
    let right = ensure_objects(&load_rows(ctx, args, "right")?)?;
    let (lf, rf) = match args.get("on") {
        Some(Value::Str(s)) => (s.clone(), s.clone()),
        Some(Value::Arr(a)) if a.len() == 2 => (
            a[0].as_str().unwrap_or("").to_string(),
            a[1].as_str().unwrap_or("").to_string(),
        ),
        Some(Value::Obj(pairs)) => {
            let find = |k: &str| pairs.iter().find(|(pk, _)| pk == k).and_then(|(_, v)| v.as_str()).unwrap_or("id").to_string();
            (find("left"), find("right"))
        }
        _ => return Err(ToolError::invalid_param("on", "on must be a field name, [left_field, right_field] or {\"left\":..., \"right\":...}")),
    };
    let how = opt_str(args, "how").unwrap_or("inner");
    if !matches!(how, "inner" | "left") {
        return Err(ToolError::invalid_param("how", format!("unsupported join type '{}'", how)).with_hint("use inner or left"));
    }
    // Index right rows by key.
    let mut index: std::collections::HashMap<String, Vec<&Value>> = std::collections::HashMap::new();
    for r in &right {
        let key = field(r, &rf).to_json();
        index.entry(key).or_default().push(r);
    }
    let mut out = Vec::new();
    let mut matched = 0usize;
    for l in &left {
        let key = field(l, &lf).to_json();
        let matches = index.get(&key);
        match matches {
            Some(rs) if !rs.is_empty() => {
                matched += 1;
                for r in rs {
                    let mut pairs = l.as_obj().cloned().unwrap_or_default();
                    for (k, v) in r.as_obj().map(|p| p.as_slice()).unwrap_or(&[]) {
                        if !pairs.iter().any(|(ek, _)| ek == k) {
                            pairs.push((k.clone(), v.clone()));
                        }
                    }
                    out.push(Value::Obj(pairs));
                }
            }
            _ => {
                if how == "left" {
                    out.push(l.clone());
                }
            }
        }
    }
    let count = out.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("matched_left_rows", Value::from(matched)),
        ("left_rows", Value::from(left.len())),
        ("right_rows", Value::from(right.len())),
        ("how", Value::from(how)),
        ("rows", Value::Arr(out)),
    ]))
}

fn t_split(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = load_rows(ctx, args, "input")?;
    let size = opt_usize(args, "size", 100).clamp(1, 1_000_000);
    let parts: Vec<Value> = rows.chunks(size).map(|c| Value::Arr(c.to_vec())).collect();
    let count = parts.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("size", Value::from(size)),
        ("total_rows", Value::from(rows.len())),
        ("parts", Value::Arr(parts)),
    ]))
}

fn t_merge(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let tables = req_arr(args, "tables")?;
    let mut out = Vec::new();
    let mut table_count = 0usize;
    for (i, t) in tables.iter().enumerate() {
        let rows = match t {
            Value::Arr(a) => a.clone(),
            other => return Err(ToolError::invalid_param("tables", format!("tables[{}] must be an array of rows, got {}", i, other.type_name()))),
        };
        out.extend(rows);
        table_count += 1;
    }
    let count = out.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("tables", Value::from(table_count)),
        ("rows", Value::Arr(out)),
    ]))
}

fn t_select(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let cols = string_list(args.get("columns"));
    if cols.is_empty() {
        return Err(ToolError::invalid_param("columns", "provide an array (or comma-separated list) of column names"));
    }
    let out: Vec<Value> = rows
        .iter()
        .map(|r| Value::Obj(cols.iter().map(|c| (c.clone(), field(r, c))).collect()))
        .collect();
    let count = out.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("columns", Value::from(cols)),
        ("rows", Value::Arr(out)),
    ]))
}

fn t_rename(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let mapping = args.get("mapping").and_then(|v| v.as_obj()).ok_or_else(|| ToolError::invalid_param("mapping", "mapping must be an object {old_name: new_name}"))?;
    let map: Vec<(String, String)> = mapping
        .iter()
        .map(|(old, new)| {
            let n = new.as_str().ok_or_else(|| ToolError::invalid_param("mapping", "new names must be strings"))?;
            Ok((old.clone(), n.to_string()))
        })
        .collect::<Result<_, ToolError>>()?;
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            let pairs: Vec<(String, Value)> = r
                .as_obj()
                .map(|p| p.as_slice())
                .unwrap_or(&[])
                .iter()
                .map(|(k, v)| {
                    let nk = map.iter().find(|(o, _)| o == k).map(|(_, n)| n.clone()).unwrap_or_else(|| k.clone());
                    (nk, v.clone())
                })
                .collect();
            Value::Obj(pairs)
        })
        .collect();
    let count = out.len();
    Ok(obj(vec![("count", Value::from(count)), ("rows", Value::Arr(out))]))
}

fn t_transform(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let transforms = req_arr(args, "transforms")?;
    let mut out = rows.clone();
    let mut errors = Vec::new();
    for (i, row) in out.iter_mut().enumerate() {
        for (ti, t) in transforms.iter().enumerate() {
            let f = t.get_str("field").ok_or_else(|| ToolError::invalid_param("transforms", format!("transform {} needs 'field'", ti)))?;
            let op = t.get_str("op").ok_or_else(|| ToolError::invalid_param("transforms", format!("transform {} needs 'op'", ti)))?;
            let new_field = t.get_str("new_field").unwrap_or(f).to_string();
            let cur = field(row, f);
            let new_val: Value = match op {
                "upper" => Value::from(cell_str(&cur).to_uppercase()),
                "lower" => Value::from(cell_str(&cur).to_lowercase()),
                "trim" => Value::from(cell_str(&cur).trim().to_string()),
                "string" => Value::from(cell_str(&cur)),
                "number" => match cur.as_f64() {
                    Some(n) => Value::from(n),
                    None => {
                        errors.push(obj(vec![("row", Value::from(i)), ("field", Value::from(f)), ("op", Value::from(op)), ("message", Value::from("not a number"))]));
                        cur.clone()
                    }
                },
                "boolean" => match &cur {
                    Value::Bool(b) => Value::Bool(*b),
                    Value::Str(s) => Value::Bool(matches!(s.to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on")),
                    Value::Num(n) => Value::Bool(n.as_f64() != 0.0),
                    Value::Null => Value::Bool(false),
                    _ => Value::Bool(true),
                },
                "json" => Value::from(cell_str(&cur)),
                "round" => {
                    let dec = t.get_i64("value").unwrap_or(0).clamp(0, 10) as i32;
                    let factor = 10f64.powi(dec);
                    match cur.as_f64() {
                        Some(n) => Value::float((n * factor).round() / factor),
                        None => cur.clone(),
                    }
                }
                "add" | "subtract" | "multiply" | "divide" => {
                    let v = t.get("value").and_then(|x| x.as_f64()).unwrap_or(0.0);
                    match cur.as_f64() {
                        Some(n) => {
                            if op == "divide" && v == 0.0 {
                                errors.push(obj(vec![("row", Value::from(i)), ("field", Value::from(f)), ("op", Value::from(op)), ("message", Value::from("division by zero"))]));
                                cur.clone()
                            } else {
                                Value::float(match op {
                                    "add" => n + v,
                                    "subtract" => n - v,
                                    "multiply" => n * v,
                                    _ => n / v,
                                })
                            }
                        }
                        None => {
                            errors.push(obj(vec![("row", Value::from(i)), ("field", Value::from(f)), ("op", Value::from(op)), ("message", Value::from("not a number"))]));
                            cur.clone()
                        }
                    }
                }
                "replace" => {
                    let val = t.get("value");
                    let find = val.and_then(|v| v.get_str("find")).or_else(|| val.and_then(|v| v.as_arr()).and_then(|a| a.first()).and_then(|x| x.as_str())).unwrap_or("");
                    let repl = val.and_then(|v| v.get_str("replace")).or_else(|| val.and_then(|v| v.as_arr()).and_then(|a| a.get(1)).and_then(|x| x.as_str())).unwrap_or("");
                    Value::from(cell_str(&cur).replace(find, repl))
                }
                "default" => {
                    if cur.is_null() {
                        t.get("value").cloned().unwrap_or(Value::Null)
                    } else {
                        cur.clone()
                    }
                }
                other => return Err(ToolError::invalid_param("transforms", format!("unknown transform op '{}'", other))
                    .with_hint("use upper, lower, trim, string, number, boolean, json, round, add, subtract, multiply, divide, replace, default")),
            };
            if let Value::Obj(pairs) = row {
                let slot = pairs.iter_mut().find(|(k, _)| *k == new_field);
                match slot {
                    Some((_, existing)) => *existing = new_val,
                    None => pairs.push((new_field, new_val)),
                }
            }
        }
    }
    let count = out.len();
    let err_count = errors.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("errors", Value::Arr(errors)),
        ("error_count", Value::from(err_count)),
        ("rows", Value::Arr(out)),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("data.query", "data", "Run a SQL SELECT query over JSON or CSV rows")
            .description("Rows come from input (array of objects, JSON text, CSV text, JSONL) or input_path. SQL supports SELECT [DISTINCT], WHERE, GROUP BY, HAVING, ORDER BY, LIMIT/OFFSET, COUNT/SUM/AVG/MIN/MAX. The table is named 'data' by default (change with table).")
            .param(Param::any("input", "rows: array of objects, JSON, JSONL or CSV text").optional())
            .param(Param::string("input_path", "CSV/JSON/JSONL file with rows").optional())
            .param(Param::string("query", "SQL SELECT statement (table name defaults to 'data')"))
            .param(Param::string("table", "table name referenced in the query").default("data"))
            .param(Param::string("delimiter", "CSV delimiter when input is CSV").optional())
            .param(Param::boolean("header", "CSV first row is the header").default(true))
            .permission(Permission::Read)
            .keywords(&["sql", "query", "select", "filter rows", "where", "group by", "join data"])
            .returns("{columns, rows, row_count, total_rows}")
            .handler(t_query),
        Tool::new("data.filter", "data", "Filter rows by conditions")
            .description("conditions is either an equality map {\"dept\":\"eng\"} or an array of {field, op, value} with op: eq, ne, gt, gte, lt, lte, contains, startswith, endswith, in, isnull, notnull. Nested fields can use dots.")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("conditions", "equality map or array of {field, op, value}"))
            .param(Param::string("delimiter", "CSV delimiter").optional())
            .param(Param::boolean("header", "CSV header row").default(true))
            .permission(Permission::Read)
            .keywords(&["filter", "where", "rows", "dataset", "conditions"])
            .returns("{count, input_count, rows}")
            .handler(t_filter),
        Tool::new("data.sort", "data", "Sort rows by one or more fields")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("by", "field name, '-field' for descending, or array of fields"))
            .param(Param::string("delimiter", "CSV delimiter").optional())
            .param(Param::boolean("header", "CSV header row").default(true))
            .permission(Permission::Read)
            .keywords(&["sort rows", "order by", "sort data", "rank"])
            .returns("{count, rows}")
            .handler(t_sort),
        Tool::new("data.group", "data", "Group rows by fields")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("by", "field name or array of fields"))
            .param(Param::boolean("include_rows", "include the rows of each group").default(true))
            .param(Param::string("delimiter", "CSV delimiter").optional())
            .param(Param::boolean("header", "CSV header row").default(true))
            .permission(Permission::Read)
            .keywords(&["group", "group by", "bucket", "categories"])
            .returns("{group_count, groups:[{key, count, rows?}]}")
            .handler(t_group),
        Tool::new("data.aggregate", "data", "Aggregate metrics (count, sum, avg, min, max, count_distinct) overall or by group")
            .description("metrics maps an output name to {op, field}: {\"total\": {\"op\": \"sum\", \"field\": \"amount\"}, \"n\": {\"op\": \"count\"}}")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("by", "optional field(s) to group by").optional())
            .param(Param::object("metrics", "metric definitions: {name: {op, field?}}"))
            .param(Param::string("delimiter", "CSV delimiter").optional())
            .param(Param::boolean("header", "CSV header row").default(true))
            .permission(Permission::Read)
            .keywords(&["aggregate", "sum", "average", "avg", "count", "min", "max", "statistics by group"])
            .returns("{count, grouped, groups:[{key?, count, ...metrics}]}")
            .handler(t_aggregate),
        Tool::new("data.dedupe", "data", "Remove duplicate rows (by all fields or selected fields)")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("by", "field(s) that define a duplicate").optional())
            .param(Param::string("delimiter", "CSV delimiter").optional())
            .param(Param::boolean("header", "CSV header row").default(true))
            .permission(Permission::Read)
            .keywords(&["dedupe", "duplicates", "unique rows", "distinct"])
            .returns("{count, removed, rows}")
            .handler(t_dedupe),
        Tool::new("data.join", "data", "Join two row sets on a key field")
            .param(Param::any("left", "left rows or text").optional())
            .param(Param::string("left_path", "file with left rows").optional())
            .param(Param::any("right", "right rows or text").optional())
            .param(Param::string("right_path", "file with right rows").optional())
            .param(Param::any("on", "field name, [left_field, right_field] or {left, right}"))
            .param(Param::string("how", "inner or left").values(&["inner", "left"]).default("inner"))
            .param(Param::boolean("header", "CSV header row for file inputs").default(true))
            .permission(Permission::Read)
            .keywords(&["join", "merge tables", "lookup", "left join"])
            .returns("{count, matched_left_rows, rows}")
            .handler(t_join),
        Tool::new("data.split", "data", "Split a dataset into chunks of N rows")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::integer("size", "rows per chunk").default(100).min(1.0).max(1000000.0))
            .permission(Permission::Read)
            .keywords(&["split rows", "chunk rows", "paginate", "partition"])
            .returns("{count, size, total_rows, parts}")
            .handler(t_split),
        Tool::new("data.merge", "data", "Concatenate multiple row arrays into one dataset")
            .param(Param::array("tables", "array of row arrays to concatenate"))
            .permission(Permission::Read)
            .keywords(&["merge rows", "concatenate rows", "union rows", "append rows"])
            .returns("{count, tables, rows}")
            .handler(t_merge),
        Tool::new("data.select", "data", "Keep only selected columns")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("columns", "array or comma-separated list of columns"))
            .permission(Permission::Read)
            .keywords(&["select columns", "projection", "pick fields", "keep columns"])
            .returns("{count, columns, rows}")
            .handler(t_select),
        Tool::new("data.rename", "data", "Rename columns")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::object("mapping", "object mapping old column names to new names"))
            .permission(Permission::Read)
            .keywords(&["rename column", "rename field", "columns"])
            .returns("{count, rows}")
            .handler(t_rename),
        Tool::new("data.transform", "data", "Transform column values (upper, lower, trim, replace, arithmetic, round, types, default)")
            .description("transforms is an array of {field, op, value?, new_field?}. Ops: upper, lower, trim, string, number, boolean, json, round, add, subtract, multiply, divide, replace, default.")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::array("transforms", "array of {field, op, value?, new_field?}"))
            .permission(Permission::Read)
            .keywords(&["transform", "map values", "convert column", "edit column", "compute column"])
            .returns("{count, errors, error_count, rows}")
            .handler(t_transform),
    ]
}
