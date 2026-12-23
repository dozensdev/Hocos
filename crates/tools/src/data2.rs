//! Data processing tools (part 2): schema validation, stats, summary,
//! type conversion, JSONPath / XPath / CSS selectors, and row pipeline.

use crate::common::*;
use crate::convert::cell_str;
use crate::data::{cmp_op, compute_metric, ensure_objects, field, load_rows, rows_key, schema_of, sort_rows};
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::collections::{BTreeMap, HashSet};

fn type_matches(v: &Value, ty: &str) -> bool {
    match ty {
        "any" => true,
        "string" => matches!(v, Value::Str(_)),
        "number" => matches!(v, Value::Num(_)),
        "integer" => v.as_i64().is_some() && matches!(v, Value::Num(_)) && v.as_f64().map(|f| f.fract() == 0.0).unwrap_or(false),
        "boolean" => matches!(v, Value::Bool(_)),
        "array" => matches!(v, Value::Arr(_)),
        "object" => matches!(v, Value::Obj(_)),
        "null" => v.is_null(),
        _ => false,
    }
}

pub(crate) fn t_validate_schema(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let schema_v = args.get("schema").ok_or_else(|| ToolError::invalid_param("schema", "missing schema"))?;
    let schema = schema_v.as_obj().ok_or_else(|| ToolError::invalid_param("schema", "schema must be an object: {field: 'type' | {type, required, min, max, min_len, max_len, enum}}"))?;
    let max_errors = opt_usize(args, "max_errors", 200).clamp(1, 10_000);
    let mut errors: Vec<Value> = Vec::new();
    let mut truncated = false;
    for (ri, row) in rows.iter().enumerate() {
        for (field_name, spec) in schema {
            if errors.len() >= max_errors {
                truncated = true;
                break;
            }
            let (ty, required, min, max, min_len, max_len, enum_values): (&str, bool, Option<f64>, Option<f64>, Option<usize>, Option<usize>, Vec<String>) = if let Some(ty) = spec.as_str() {
                (ty, false, None, None, None, None, Vec::new())
            } else if spec.as_obj().is_some() {
                let ty = spec.get_str("type").unwrap_or("any");
                let req = spec.get_bool("required").unwrap_or(false);
                let mut en = Vec::new();
                if let Some(Value::Arr(a)) = spec.get("enum") {
                    for x in a {
                        en.push(cell_str(x));
                    }
                }
                (
                    ty,
                    req,
                    spec.get_f64("min"),
                    spec.get_f64("max"),
                    spec.get_u64("min_len").map(|v| v as usize),
                    spec.get_u64("max_len").map(|v| v as usize),
                    en,
                )
            } else {
                return Err(ToolError::invalid_param("schema", format!("schema for '{}' must be a type name or an object", field_name)));
            };
            let v = field(row, field_name);
            let push_err = |msg: String, errors: &mut Vec<Value>| {
                if errors.len() < max_errors {
                    errors.push(obj(vec![
                        ("row", Value::from(ri)),
                        ("field", Value::from(field_name.as_str())),
                        ("message", Value::from(msg)),
                    ]));
                }
            };
            if v.is_null() || !row.get(field_name).is_some() {
                if required {
                    push_err("missing required value".into(), &mut errors);
                }
                continue;
            }
            if !type_matches(&v, ty) {
                push_err(format!("expected {} but got {}", ty, v.type_name()), &mut errors);
                continue;
            }
            if let Some(n) = v.as_f64() {
                if let Some(mn) = min {
                    if n < mn {
                        push_err(format!("value {} is below minimum {}", n, mn), &mut errors);
                    }
                }
                if let Some(mx) = max {
                    if n > mx {
                        push_err(format!("value {} is above maximum {}", n, mx), &mut errors);
                    }
                }
            }
            let len = match &v {
                Value::Str(s) => Some(s.chars().count()),
                Value::Arr(a) => Some(a.len()),
                _ => None,
            };
            if let Some(len) = len {
                if let Some(mn) = min_len {
                    if len < mn {
                        push_err(format!("length {} is below min_len {}", len, mn), &mut errors);
                    }
                }
                if let Some(mx) = max_len {
                    if len > mx {
                        push_err(format!("length {} is above max_len {}", len, mx), &mut errors);
                    }
                }
            }
            if !enum_values.is_empty() && !enum_values.iter().any(|e| e == &cell_str(&v)) {
                push_err(format!("value '{}' is not one of [{}]", cell_str(&v), enum_values.join(", ")), &mut errors);
            }
        }
        if truncated {
            break;
        }
    }
    let count = errors.len();
    Ok(obj(vec![
        ("valid", Value::Bool(count == 0)),
        ("row_count", Value::from(rows.len())),
        ("error_count", Value::from(count)),
        ("truncated", Value::Bool(truncated)),
        ("errors", Value::Arr(errors)),
    ]))
}

pub(crate) fn stats_for(values: &[f64]) -> Value {
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = v.len();
    let percentile = |p: f64| -> f64 {
        if n == 0 {
            return f64::NAN;
        }
        let pos = p * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil() as usize;
        v[lo] + (v[hi] - v[lo]) * (pos - lo as f64)
    };
    if n == 0 {
        return obj(vec![
            ("count", Value::from(0)),
            ("sum", Value::Null),
            ("mean", Value::Null),
            ("median", Value::Null),
            ("min", Value::Null),
            ("max", Value::Null),
            ("variance", Value::Null),
            ("stddev", Value::Null),
            ("q1", Value::Null),
            ("q3", Value::Null),
        ]);
    }
    let sum: f64 = v.iter().sum();
    let mean = sum / n as f64;
    let variance = if n > 1 { v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64 } else { 0.0 };
    // Mode (most frequent value)
    let mut best_mode = v[0];
    let mut best_count = 1usize;
    let mut run = 1usize;
    for i in 1..n {
        if v[i] == v[i - 1] {
            run += 1;
        } else {
            run = 1;
        }
        if run > best_count {
            best_count = run;
            best_mode = v[i];
        }
    }
    let q1 = percentile(0.25);
    let q3 = percentile(0.75);
    obj(vec![
        ("count", Value::from(n)),
        ("sum", Value::float(sum)),
        ("mean", Value::float(mean)),
        ("median", Value::float(percentile(0.5))),
        ("mode", Value::float(best_mode)),
        ("min", Value::float(v[0])),
        ("max", Value::float(v[n - 1])),
        ("range", Value::float(v[n - 1] - v[0])),
        ("variance", Value::float(variance)),
        ("stddev", Value::float(variance.sqrt())),
        ("q1", Value::float(q1)),
        ("q3", Value::float(q3)),
        ("iqr", Value::float(q3 - q1)),
    ])
}

fn numeric_column(rows: &[Value], field_name: &str) -> Vec<f64> {
    rows.iter()
        .filter_map(|r| match field(r, field_name) {
            Value::Num(n) => Some(n.as_f64()),
            _ => None,
        })
        .collect()
}

pub(crate) fn t_stats(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = load_rows(ctx, args, "input")?;
    let fields_arg = string_list(args.get("fields"));
    if rows.is_empty() {
        return Ok(obj(vec![
            ("row_count", Value::from(0)),
            ("columns", Value::Obj(Vec::new())),
            ("stats", stats_for(&[])),
        ]));
    }
    if matches!(rows[0], Value::Num(_)) {
        let values: Vec<f64> = rows.iter().filter_map(|v| v.as_f64()).collect();
        let stats = stats_for(&values);
        return Ok(obj(vec![("values", Value::from(values.len())), ("stats", stats)]));
    }
    let rows = ensure_objects(&rows)?;
    let schema = schema_of(&rows);
    let had_fields = !fields_arg.is_empty();
    let fields: Vec<String> = if !had_fields {
        schema
            .iter()
            .filter(|f| rows.iter().any(|r| matches!(field(r, f), Value::Num(_))))
            .cloned()
            .collect()
    } else {
        fields_arg
    };
    let mut col_stats: Vec<(String, Value)> = Vec::new();
    for f in &fields {
        let vals = numeric_column(&rows, f);
        if !vals.is_empty() || had_fields {
            col_stats.push((f.clone(), stats_for(&vals)));
        }
    }
    Ok(obj(vec![
        ("row_count", Value::from(rows.len())),
        ("columns", Value::Obj(col_stats)),
    ]))
}

fn json_type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Num(n) => match n {
            hocos_core::Number::Int(_) => "integer",
            hocos_core::Number::Float(_) => "number",
        },
        Value::Str(_) => "string",
        Value::Arr(_) => "array",
        Value::Obj(_) => "object",
    }
}

pub(crate) fn t_summary(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let sample_rows = opt_usize(args, "sample_rows", 3).min(50);
    let schema = schema_of(&rows);
    let mut columns = Vec::new();
    for f in &schema {
        let mut types: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut nulls = 0usize;
        let mut set: HashSet<String> = HashSet::new();
        let mut nums: Vec<f64> = Vec::new();
        let mut min_s: Option<String> = None;
        let mut max_s: Option<String> = None;
        let mut samples: Vec<Value> = Vec::new();
        for r in &rows {
            let v = field(r, f);
            if v.is_null() {
                nulls += 1;
                continue;
            }
            *types.entry(json_type_name(&v)).or_insert(0) += 1;
            set.insert(v.to_json());
            if let Value::Num(n) = &v {
                nums.push(n.as_f64());
            }
            if let Value::Str(s) = &v {
                if min_s.as_ref().map(|m| s < m).unwrap_or(true) {
                    min_s = Some(s.clone());
                }
                if max_s.as_ref().map(|m| s > m).unwrap_or(true) {
                    max_s = Some(s.clone());
                }
            }
            if samples.len() < 3 {
                samples.push(v);
            }
        }
        let ty = types.iter().max_by_key(|(_, c)| **c).map(|(t, _)| *t).unwrap_or("null");
        let mut pairs: Vec<(&str, Value)> = vec![
            ("name", Value::from(f.as_str())),
            ("type", Value::from(ty)),
            ("non_null", Value::from(rows.len() - nulls)),
            ("nulls", Value::from(nulls)),
            ("distinct", Value::from(set.len())),
            ("sample", Value::Arr(samples)),
        ];
        if !nums.is_empty() {
            let st = stats_for(&nums);
            for key in ["min", "max", "mean", "median", "stddev"] {
                pairs.push((key, st.get(key).cloned().unwrap_or(Value::Null)));
            }
        } else {
            if let Some(m) = min_s {
                pairs.push(("min", Value::from(m)));
            }
            if let Some(m) = max_s {
                pairs.push(("max", Value::from(m)));
            }
        }
        columns.push(obj(pairs));
    }
    Ok(obj(vec![
        ("row_count", Value::from(rows.len())),
        ("column_count", Value::from(schema.len())),
        ("columns", Value::Arr(columns)),
        ("sample_rows", Value::Arr(rows.iter().take(sample_rows).cloned().collect())),
    ]))
}

pub(crate) fn t_convert_types(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let types = args.get("types").and_then(|v| v.as_obj()).ok_or_else(|| ToolError::invalid_param("types", "types must be an object {field: type}"))?;
    let plan: Vec<(String, String)> = types
        .iter()
        .map(|(f, t)| {
            let ty = t.as_str().ok_or_else(|| ToolError::invalid_param("types", format!("type for '{}' must be a string", f)))?;
            Ok((f.clone(), ty.to_ascii_lowercase()))
        })
        .collect::<Result<_, ToolError>>()?;
    let mut out = rows.clone();
    let mut errors = Vec::new();
    let mut converted = 0usize;
    for (ri, row) in out.iter_mut().enumerate() {
        for (f, ty) in &plan {
            let cur = field(row, f);
            if cur.is_null() {
                continue;
            }
            let new_val: Result<Value, String> = match ty.as_str() {
                "number" | "float" => cur.as_f64().filter(|_| !matches!(cur, Value::Str(_)) || cur.as_str().map(|s| s.trim().parse::<f64>().is_ok()).unwrap_or(false)).map(Value::float).ok_or_else(|| "cannot convert to number".to_string()),
                "integer" | "int" => match &cur {
                    Value::Num(n) => n.as_i64().map(Value::int).ok_or_else(|| "number is not an integer".to_string()),
                    Value::Str(s) => s.trim().parse::<i64>().map(Value::int).map_err(|_| "not an integer".to_string()),
                    Value::Bool(b) => Ok(Value::int(if *b { 1 } else { 0 })),
                    _ => Err("cannot convert to integer".into()),
                },
                "string" => Ok(Value::from(cell_str(&cur))),
                "boolean" => match &cur {
                    Value::Bool(b) => Ok(Value::Bool(*b)),
                    Value::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                        "true" | "1" | "yes" | "on" => Ok(Value::Bool(true)),
                        "false" | "0" | "no" | "off" => Ok(Value::Bool(false)),
                        _ => Err(format!("'{}' is not a boolean", s)),
                    },
                    Value::Num(n) => Ok(Value::Bool(n.as_f64() != 0.0)),
                    _ => Err("cannot convert to boolean".into()),
                },
                "json" | "object" | "array" => match &cur {
                    Value::Str(s) => hocos_core::json::parse(s).map_err(|e| format!("invalid JSON: {}", e)),
                    other => Ok(other.clone()),
                },
                other => Err(format!("unknown target type '{}'", other)),
            };
            match new_val {
                Ok(v) => {
                    if let Value::Obj(pairs) = row {
                        if let Some(slot) = pairs.iter_mut().find(|(k, _)| k == f) {
                            slot.1 = v;
                        } else {
                            pairs.push((f.clone(), v));
                        }
                    }
                    converted += 1;
                }
                Err(e) => errors.push(obj(vec![
                    ("row", Value::from(ri)),
                    ("field", Value::from(f.as_str())),
                    ("value", cur),
                    ("message", Value::from(e)),
                ])),
            }
        }
    }
    let count = out.len();
    let err_count = errors.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("converted", Value::from(converted)),
        ("error_count", Value::from(err_count)),
        ("errors", Value::Arr(errors)),
        ("rows", Value::Arr(out)),
    ]))
}

fn json_or_path(ctx: &mut Ctx, args: &Value, key: &str) -> Result<Value, ToolError> {
    let path_key = format!("{}_path", key);
    if let Some(p) = args.get(&path_key).and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_read(p)?;
        let text = ctx.read_text(&resolved)?;
        return parse_json(&text, &path_key);
    }
    match args.get(key) {
        Some(Value::Str(s)) => parse_json(s, key),
        Some(Value::Null) | None => Err(ToolError::invalid_param(key, format!("missing '{}' (JSON value, text, or '{}=<file>')", key, path_key))),
        Some(other) => Ok(other.clone()),
    }
}

pub(crate) fn t_jsonpath(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let v = json_or_path(ctx, args, "input")?;
    let path = req_str(args, "path")?;
    let results = hocos_codecs::jsonpath::query(&v, path).map_err(|e| ToolError::invalid_param("path", e))?;
    let count = results.len();
    Ok(obj(vec![("count", Value::from(count)), ("path", Value::from(path)), ("results", Value::Arr(results))]))
}

pub(crate) fn t_xpath(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let path = req_str(args, "path")?;
    let doc = hocos_codecs::xml::parse(&text).map_err(|e| ToolError::parse(format!("invalid XML: {}", e)))?;
    let results = hocos_codecs::xml::xpath(&doc, path).map_err(|e| ToolError::invalid_param("path", e))?;
    let values: Vec<Value> = results.iter().map(|r| r.to_value()).collect();
    let texts: Vec<Value> = results.iter().map(|r| Value::from(r.text())).collect();
    let count = results.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("path", Value::from(path)),
        ("results", Value::Arr(values)),
        ("texts", Value::Arr(texts)),
    ]))
}

pub(crate) fn t_css(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let selector = req_str(args, "selector")?;
    let limit = opt_usize(args, "limit", 100).clamp(1, 5000);
    let root = hocos_codecs::html::parse(&text);
    let matched = hocos_codecs::css::select(&root, selector).map_err(|e| ToolError::invalid_param("selector", e))?;
    let total = matched.len();
    let out: Vec<Value> = matched
        .into_iter()
        .take(limit)
        .map(|el| {
            let attrs: Vec<(String, Value)> = el.attrs.iter().map(|(k, v)| (k.clone(), Value::from(v.as_str()))).collect();
            obj(vec![
                ("tag", Value::from(el.name.as_str())),
                ("text", Value::from(el.text_content().split_whitespace().collect::<Vec<_>>().join(" "))),
                ("attrs", Value::Obj(attrs)),
                ("html", Value::from(hocos_codecs::xml::to_string(el))),
            ])
        })
        .collect();
    Ok(obj(vec![
        ("selector", Value::from(selector)),
        ("count", Value::from(out.len())),
        ("total_matches", Value::from(total)),
        ("truncated", Value::Bool(total > out.len())),
        ("matches", Value::Arr(out)),
    ]))
}

pub(crate) fn t_pipeline(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let rows = ensure_objects(&load_rows(ctx, args, "input")?)?;
    let steps = req_arr(args, "steps")?;
    let mut rows: Vec<Value> = rows;
    let mut processed = rows.len();
    let mut dedupe_seen: Vec<HashSet<String>> = Vec::new();
    let mut dedupe_by: Vec<Vec<String>> = Vec::new();
    // Pre-create dedupe state for each dedupe step.
    for s in steps {
        if s.get_str("op") == Some("dedupe") {
            dedupe_by.push(string_list(s.get("by")));
            dedupe_seen.push(HashSet::new());
        }
    }
    let mut dedupe_idx = 0usize;
    for (si, step) in steps.iter().enumerate() {
        let op = step.get_str("op").ok_or_else(|| ToolError::invalid_param("steps", format!("step {} needs an 'op'", si)))?;
        ctx.check_cancel()?;
        match op {
            "filter" => {
                let f = step.get_str("field").ok_or_else(|| ToolError::invalid_param("steps", format!("step {}: filter needs 'field'", si)))?;
                let cmp = step.get_str("op_cmp").or_else(|| step.get_str("cmp")).unwrap_or("eq");
                let val = step.get("value").cloned().unwrap_or(Value::Null);
                rows.retain(|r| cmp_op(&field(r, f), cmp, &val).unwrap_or(false));
            }
            "select" => {
                let cols = string_list(step.get("columns"));
                if cols.is_empty() {
                    return Err(ToolError::invalid_param("steps", format!("step {}: select needs 'columns'", si)));
                }
                rows = rows.iter().map(|r| Value::Obj(cols.iter().map(|c| (c.clone(), field(r, c))).collect())).collect();
            }
            "rename" => {
                let map: Vec<(String, String)> = if let Some(m) = step.get("mapping").and_then(|v| v.as_obj()) {
                    m.iter().filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string()))).collect()
                } else {
                    let from = step.get_str("from").ok_or_else(|| ToolError::invalid_param("steps", format!("step {}: rename needs 'from' and 'to' or 'mapping'", si)))?;
                    let to = step.get_str("to").ok_or_else(|| ToolError::invalid_param("steps", format!("step {}: rename needs 'to'", si)))?;
                    vec![(from.to_string(), to.to_string())]
                };
                rows = rows
                    .iter()
                    .map(|r| {
                        Value::Obj(
                            r.as_obj()
                                .map(|p| p.as_slice())
                                .unwrap_or(&[])
                                .iter()
                                .map(|(k, v)| {
                                    let nk = map.iter().find(|(o, _)| o == k).map(|(_, n)| n.clone()).unwrap_or_else(|| k.clone());
                                    (nk, v.clone())
                                })
                                .collect(),
                        )
                    })
                    .collect();
            }
            "map" => {
                let f = step.get_str("field").ok_or_else(|| ToolError::invalid_param("steps", format!("step {}: map needs 'field'", si)))?;
                let how = step.get_str("how").or_else(|| step.get_str("transform")).ok_or_else(|| ToolError::invalid_param("steps", format!("step {}: map needs 'how' (upper, lower, trim, number, string, add, multiply, default)", si)))?;
                let val = step.get("value").cloned().unwrap_or(Value::Null);
                for r in rows.iter_mut() {
                    let cur = field(r, f);
                    let new_val = match how {
                        "upper" => Value::from(cell_str(&cur).to_uppercase()),
                        "lower" => Value::from(cell_str(&cur).to_lowercase()),
                        "trim" => Value::from(cell_str(&cur).trim().to_string()),
                        "string" => Value::from(cell_str(&cur)),
                        "number" => cur.as_f64().map(Value::float).unwrap_or(cur.clone()),
                        "add" => cur.as_f64().map(|n| Value::float(n + val.as_f64().unwrap_or(0.0))).unwrap_or(cur.clone()),
                        "multiply" => cur.as_f64().map(|n| Value::float(n * val.as_f64().unwrap_or(1.0))).unwrap_or(cur.clone()),
                        "default" => if cur.is_null() { val.clone() } else { cur.clone() },
                        other => return Err(ToolError::invalid_param("steps", format!("step {}: unknown map transform '{}'", si, other))),
                    };
                    if let Value::Obj(pairs) = r {
                        match pairs.iter_mut().find(|(k, _)| k == f) {
                            Some((_, slot)) => *slot = new_val,
                            None => pairs.push((f.to_string(), new_val)),
                        }
                    }
                }
            }
            "dedupe" => {
                let by = dedupe_by.get(dedupe_idx).cloned().unwrap_or_default();
                let seen = dedupe_seen
                    .get_mut(dedupe_idx)
                    .ok_or_else(|| ToolError::internal("internal dedupe state mismatch"))?;
                rows.retain(|r| seen.insert(rows_key(r, &by)));
                dedupe_idx += 1;
            }
            "sort" => {
                let keys = string_list(step.get("by"));
                if keys.is_empty() {
                    return Err(ToolError::invalid_param("steps", format!("step {}: sort needs 'by'", si)));
                }
                sort_rows(&mut rows, &keys);
            }
            "limit" => {
                let n = step.get_u64("n").unwrap_or(100) as usize;
                rows.truncate(n);
            }
            "aggregate" => {
                let metrics = step.get("metrics").and_then(|v| v.as_obj()).cloned().unwrap_or_default();
                let by = string_list(step.get("by"));
                let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
                if by.is_empty() {
                    groups.push((Value::Null, rows.clone()));
                } else {
                    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
                    for row in rows.iter() {
                        let k = rows_key(row, &by);
                        match index.get(&k) {
                            Some(&i) => groups[i].1.push(row.clone()),
                            None => {
                                index.insert(k, groups.len());
                                let key_obj = Value::obj(by.iter().map(|f| (f.as_str(), field(row, f))).collect());
                                groups.push((key_obj, vec![row.clone()]));
                            }
                        }
                    }
                }
                let mut out = Vec::new();
                for (key, members) in groups {
                    let mut pairs: Vec<(String, Value)> = Vec::new();
                    if !by.is_empty() {
                        pairs.push(("key".into(), key));
                    }
                    pairs.push(("count".into(), Value::from(members.len())));
                    for (name, spec) in &metrics {
                        let mop = spec.get_str("op").unwrap_or("count");
                        pairs.push((name.clone(), compute_metric(&members, mop, spec.get_str("field"))?));
                    }
                    out.push(Value::Obj(pairs));
                }
                rows = out;
            }
            "unwrap" => {
                // Flatten a column of arrays/objects into multiple rows (streaming-friendly).
                let f = step.get_str("field").ok_or_else(|| ToolError::invalid_param("steps", format!("step {}: unwrap needs 'field'", si)))?;
                let mut out = Vec::new();
                for r in rows {
                    match field(&r, f) {
                        Value::Arr(items) => {
                            for it in items {
                                let mut pairs = r.as_obj().cloned().unwrap_or_default();
                                pairs.push((f.to_string(), it));
                                out.push(Value::Obj(pairs));
                            }
                        }
                        _ => out.push(r),
                    }
                }
                rows = out;
            }
            other => return Err(ToolError::invalid_param("steps", format!("step {}: unknown pipeline op '{}'", si, other))
                .with_hint("use filter, select, rename, map, dedupe, sort, limit, aggregate, unwrap")),
        }
    }
    let written = rows.len();
    let max_rows = opt_usize(args, "max_rows", 5000).max(1);
    if let Some(out) = args.get("output_path").and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_write(out)?;
        if let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ToolError::io(e.to_string()))?;
        }
        use std::io::Write;
        let f = std::fs::File::create(&resolved).map_err(|e| ToolError::io(format!("{}: {}", resolved.display(), e)))?;
        let mut w = std::io::BufWriter::new(f);
        for (i, r) in rows.iter().enumerate() {
            ctx.check_cancel()?;
            if i >= max_rows {
                break;
            }
            writeln!(w, "{}", r.to_json()).map_err(|e| ToolError::io(e.to_string()))?;
        }
        w.flush().map_err(|e| ToolError::io(e.to_string()))?;
        return Ok(obj(vec![
            ("format", Value::from("jsonl")),
            ("processed", Value::from(processed)),
            ("written", Value::from(written)),
            ("output_path", Value::from(resolved.display().to_string())),
        ]));
    }
    processed = rows.len();
    let truncated = rows.len() > max_rows;
    rows.truncate(max_rows);
    Ok(obj(vec![
        ("format", Value::from("rows")),
        ("processed", Value::from(processed)),
        ("written", Value::from(written)),
        ("truncated", Value::Bool(truncated)),
        ("rows", Value::Arr(rows)),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("data.validate_schema", "data", "Validate rows against a simple schema")
            .description("schema maps a field to a type name (string, number, integer, boolean, array, object, null, any) or an object {type, required, min, max, min_len, max_len, enum}.")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::object("schema", "schema object"))
            .param(Param::integer("max_errors", "maximum errors to report").default(200).min(1.0).max(10000.0))
            .permission(Permission::Read)
            .keywords(&["validate schema", "data quality", "check rows", "types"])
            .returns("{valid, row_count, error_count, errors:[{row, field, message}]}")
            .handler(t_validate_schema),
        Tool::new("data.stats", "data", "Descriptive statistics (count, sum, mean, median, mode, min, max, variance, stddev, quartiles)")
            .param(Param::any("input", "rows, array of numbers, or text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::any("fields", "optional list of numeric fields").optional())
            .permission(Permission::Read)
            .keywords(&["statistics", "stats", "mean", "median", "stddev", "summary statistics"])
            .returns("{row_count, columns:{field:{count, sum, mean, median, min, max, variance, stddev, q1, q3}}}")
            .handler(t_stats),
        Tool::new("data.summary", "data", "Summarize a dataset: column types, nulls, distinct counts, ranges and samples")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::integer("sample_rows", "number of sample rows to include").default(3).min(0.0).max(50.0))
            .permission(Permission::Read)
            .keywords(&["summary", "profile data", "overview", "dataset summary", "columns"])
            .returns("{row_count, column_count, columns:[{name, type, non_null, nulls, distinct, min?, max?, sample}], sample_rows}")
            .handler(t_summary),
        Tool::new("data.convert_types", "data", "Convert column types (number, integer, string, boolean, json)")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file").optional())
            .param(Param::object("types", "object mapping field names to target types"))
            .permission(Permission::Read)
            .keywords(&["convert types", "cast", "change type", "parse numbers"])
            .returns("{count, converted, error_count, errors, rows}")
            .handler(t_convert_types),
        Tool::new("data.jsonpath", "data", "Query JSON with JSONPath ($.a.b, [*], [n], ..key, filters)")
            .description("Supports $.store.book[*].author, $..price, [-1], and filters [?(@.price < 10)], [?(@.category == 'fiction')], [?(@.isbn)].")
            .param(Param::any("input", "JSON value or text").optional())
            .param(Param::string("input_path", "JSON file").optional())
            .param(Param::string("path", "JSONPath expression"))
            .permission(Permission::Read)
            .keywords(&["jsonpath", "query json", "extract json", "jq"])
            .returns("{count, results}")
            .handler(t_jsonpath),
        Tool::new("data.xpath", "data", "Query XML with an XPath subset (/a/b, //tag, @attr, text(), [n], [@attr='v'])")
            .param(Param::any("input", "XML text").optional())
            .param(Param::string("input_path", "XML file").optional())
            .param(Param::string("path", "XPath expression"))
            .permission(Permission::Read)
            .keywords(&["xpath", "query xml", "xml select", "scrape xml"])
            .returns("{count, results, texts}")
            .handler(t_xpath),
        Tool::new("data.css", "data", "Query HTML with CSS selectors (tag, .class, #id, [attr], descendant, >)")
            .param(Param::any("input", "HTML text").optional())
            .param(Param::string("input_path", "HTML file").optional())
            .param(Param::string("selector", "CSS selector"))
            .param(Param::integer("limit", "maximum matches").default(100).min(1.0).max(5000.0))
            .permission(Permission::Read)
            .keywords(&["css selector", "query html", "scrape", "dom", "select elements"])
            .returns("{count, total_matches, matches:[{tag, text, attrs, html}]}")
            .handler(t_css),
        Tool::new("data.pipeline", "data", "Apply a pipeline of row operations (filter, select, rename, map, dedupe, sort, limit, aggregate, unwrap)")
            .description("steps is an array of {op, ...}: filter{field, cmp, value}, select{columns}, rename{from,to|mapping}, map{field, how, value}, dedupe{by?}, sort{by}, limit{n}, aggregate{by?, metrics}, unwrap{field}. With output_path rows are streamed to a JSONL file.")
            .param(Param::any("input", "rows or rows text").optional())
            .param(Param::string("input_path", "rows file (JSON/JSONL/CSV)").optional())
            .param(Param::array("steps", "pipeline steps"))
            .param(Param::string("output_path", "stream output rows to this JSONL file").optional())
            .param(Param::integer("max_rows", "maximum rows to emit").default(5000).min(1.0).max(10000000.0))
            .permission(Permission::Read)
            .keywords(&["pipeline", "etl", "transform rows", "stream", "process data", "workflow data"])
            .returns("{format, processed, written, rows|output_path}")
            .handler(t_pipeline),
    ]
}

