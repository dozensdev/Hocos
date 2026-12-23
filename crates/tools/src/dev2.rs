//! Developer utilities part 2: JSON tools, code formatting/minifying, SQL
//! format/validate, regex test/extract/replace, git diff parsing, dates, semver.

use crate::common::*;
use crate::convert::ext_without_dot;
use hocos_codecs::diff::diff_values;
use hocos_codecs::regex::Regex;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

fn json_value_arg(ctx: &mut Ctx, args: &Value, key: &str) -> Result<Value, ToolError> {
    let path_key = format!("{}_path", key);
    if let Some(p) = args.get(&path_key).and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_read(p)?;
        let text = ctx.read_text(&resolved)?;
        return parse_json(&text, &path_key);
    }
    match args.get(key) {
        Some(Value::Str(s)) => parse_json(s, key),
        Some(Value::Null) | None => Err(ToolError::invalid_param(key, format!("missing '{}' (JSON text, value, or '{}=<file>')", key, path_key))),
        Some(other) => Ok(other.clone()),
    }
}

fn sorted_keys(v: &Value) -> Value {
    match v {
        Value::Obj(o) => {
            let mut keys: Vec<&(String, Value)> = o.iter().collect();
            keys.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Obj(keys.into_iter().map(|(k, val)| (k.clone(), sorted_keys(val))).collect())
        }
        Value::Arr(a) => Value::Arr(a.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

fn reindent(pretty: &str, indent: usize) -> String {
    if indent == 2 {
        return pretty.to_string();
    }
    pretty
        .lines()
        .map(|l| {
            let spaces = l.chars().take_while(|c| *c == ' ').count();
            let levels = spaces / 2;
            format!("{}{}", " ".repeat(levels * indent), l.trim_start())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn t_json_format(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let v = json_value_arg(ctx, args, "input")?;
    let indent = opt_usize(args, "indent", 2).min(8);
    let pretty = opt_bool(args, "pretty", true);
    let sort = opt_bool(args, "sort_keys", false);
    let v = if sort { sorted_keys(&v) } else { v };
    let output = if pretty {
        if indent == 0 {
            v.to_json_pretty()
        } else {
            reindent(&v.to_json_pretty(), indent)
        }
    } else {
        v.to_json()
    };
    Ok(obj(vec![
        ("output", Value::from(output.as_str())),
        ("bytes", Value::from(output.len())),
    ]))
}

fn t_json_minify(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let v = json_value_arg(ctx, args, "input")?;
    let output = v.to_json();
    Ok(obj(vec![
        ("output", Value::from(output.as_str())),
        ("bytes", Value::from(output.len())),
    ]))
}

fn t_json_validate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let parsed = match json_value_arg(ctx, args, "input") {
        Ok(v) => {
            let s = v.to_json();
            Ok((v, s))
        }
        Err(e) => Err(e),
    };
    match parsed {
        Ok((v, s)) => Ok(obj(vec![
            ("valid", Value::Bool(true)),
            ("type", Value::from(v.type_name())),
            ("bytes", Value::from(s.len())),
        ])),
        Err(e) => Ok(obj(vec![
            ("valid", Value::Bool(false)),
            ("error", Value::from(e.message.as_str())),
        ])),
    }
}

fn t_json_diff(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = json_value_arg(ctx, args, "a")?;
    let b = json_value_arg(ctx, args, "b")?;
    let max = opt_usize(args, "max_differences", 200).clamp(1, 10_000);
    let diffs = diff_values(&a, &b, max);
    let equal = a == b;
    let count = diffs.len();
    Ok(obj(vec![
        ("equal", Value::Bool(equal)),
        ("difference_count", Value::from(count)),
        ("differences", Value::Arr(diffs)),
        ("truncated", Value::Bool(count >= max)),
    ]))
}

fn simple_css_minify(input: &str) -> String {
    // Strip /* comments */ outside strings, collapse whitespace outside strings,
    // and remove spaces around structural punctuation.
    let mut no_comments = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                no_comments.push(c);
                if c == q && chars.get(i.wrapping_sub(1)) != Some(&'\\') {
                    quote = None;
                }
                i += 1;
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                    no_comments.push(c);
                    i += 1;
                } else if c == '/' && chars.get(i + 1) == Some(&'*') {
                    i += 2;
                    while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                        i += 1;
                    }
                    i = (i + 2).min(chars.len());
                } else {
                    no_comments.push(c);
                    i += 1;
                }
            }
        }
    }
    let mut out = String::with_capacity(no_comments.len());
    let mut quote: Option<char> = None;
    let mut pending_space = false;
    let chars: Vec<char> = no_comments.chars().collect();
    for (idx, &c) in chars.iter().enumerate() {
        if let Some(q) = quote {
            out.push(c);
            if c == q && idx > 0 && chars[idx - 1] != '\\' {
                quote = None;
            }
            continue;
        }
        if c == '"' || c == '\'' {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            quote = Some(c);
            out.push(c);
            continue;
        }
        if c.is_whitespace() {
            pending_space = true;
            continue;
        }
        let next_nonspace = chars[idx + 1..].iter().find(|x| !x.is_whitespace()).copied();
        let structural = matches!(c, '{' | '}' | ':' | ';' | ',' | '>');
        let next_structural = matches!(next_nonspace, Some('{') | Some('}') | Some(':') | Some(';') | Some(','));
        if pending_space && !structural && !next_structural {
            out.push(' ');
        }
        pending_space = false;
        out.push(c);
    }
    out.trim().to_string()
}

fn t_code_format(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let language = opt_str(args, "language").unwrap_or("");
    let lang = if language.is_empty() {
        args.get("input_path").and_then(|v| v.as_str()).and_then(ext_without_dot).unwrap_or_else(|| "json".into())
    } else {
        language.to_ascii_lowercase()
    };
    let (output, normalized_lang) = match lang.as_str() {
        "json" | "jsonc" => {
            let v = parse_json(&input, "input")?;
            (v.to_json_pretty(), "json")
        }
        "xml" | "svg" | "plist" => {
            let doc = hocos_codecs::xml::parse(&input).map_err(|e| ToolError::parse(format!("invalid XML: {}", e)))?;
            (hocos_codecs::xml::to_string_pretty(&doc.root), "xml")
        }
        "html" | "htm" => {
            let root = hocos_codecs::html::parse(&input);
            (hocos_codecs::html::serialize(&root), "html")
        }
        "sql" => (hocos_codecs::sql::format_sql(&input).map_err(ToolError::parse)?, "sql"),
        "css" => (input.replace(";", ";\n").lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n"), "css"),
        other => {
            return Err(ToolError::unsupported(format!("formatting {} is not supported natively", other))
                .with_hint("supported languages: json, xml, html, sql, css. For js/ts use an external formatter."))
        }
    };
    Ok(obj(vec![
        ("language", Value::from(normalized_lang)),
        ("output", Value::from(output.as_str())),
        ("bytes", Value::from(output.len())),
    ]))
}

fn t_code_minify(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let language = opt_str(args, "language").unwrap_or("");
    let lang = if language.is_empty() {
        args.get("input_path").and_then(|v| v.as_str()).and_then(ext_without_dot).unwrap_or_else(|| "json".into())
    } else {
        language.to_ascii_lowercase()
    };
    let output = match lang.as_str() {
        "json" | "jsonc" => parse_json(&input, "input")?.to_json(),
        "xml" | "svg" => {
            let doc = hocos_codecs::xml::parse(&input).map_err(|e| ToolError::parse(format!("invalid XML: {}", e)))?;
            hocos_codecs::xml::to_string(&doc.root)
        }
        "html" | "htm" => hocos_codecs::html::serialize(&hocos_codecs::html::parse(&input)),
        "css" => simple_css_minify(&input),
        other => {
            return Err(ToolError::unsupported(format!("minifying {} is not supported natively", other)).with_hint("supported languages: json, xml, html, css"))
        }
    };
    let saved = input.len().saturating_sub(output.len());
    Ok(obj(vec![
        ("language", Value::from(lang)),
        ("output", Value::from(output.as_str())),
        ("bytes_before", Value::from(input.len())),
        ("bytes_after", Value::from(output.len())),
        ("bytes_saved", Value::from(saved)),
    ]))
}

fn t_sql_format(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let output = hocos_codecs::sql::format_sql(&input).map_err(|e| ToolError::parse(e))?;
    Ok(obj(vec![("output", Value::from(output.as_str())), ("bytes", Value::from(output.len()))]))
}

fn t_sql_validate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    match hocos_codecs::sql::parse_summary(&input) {
        Ok(summary) => Ok(obj(vec![
            ("valid", Value::Bool(true)),
            ("type", Value::from("select")),
            ("table", summary.get("table").cloned().unwrap_or(Value::Null)),
            ("columns", summary.get("columns").cloned().unwrap_or(Value::Arr(Vec::new()))),
        ])),
        Err(e) => Ok(obj(vec![("valid", Value::Bool(false)), ("error", Value::from(e))])),
    }
}

fn t_sql_parse(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let mut summary = hocos_codecs::sql::parse_summary(&input).map_err(|e| ToolError::parse(e))?;
    summary.set("valid", Value::Bool(true));
    Ok(summary)
}

fn t_regex_test(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let pattern = req_str(args, "pattern")?;
    let flags = opt_str(args, "flags").unwrap_or("");
    let re = Regex::new_with_flags(pattern, flags).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?;
    let cap = re.try_captures(&input).map_err(ToolError::parse)?;
    match cap {
        None => Ok(obj(vec![("matched", Value::Bool(false)), ("match", Value::Null)])),
        Some(c) => {
            let (s, e) = c.groups[0].unwrap_or((0, 0));
            let mut groups = Vec::new();
            for i in 1..c.len() {
                if let Some((gs, ge)) = c.get(i) {
                    groups.push(obj(vec![("index", Value::from(i)), ("text", Value::from(&input[gs..ge]))]));
                }
            }
            Ok(obj(vec![
                ("matched", Value::Bool(true)),
                (
                    "match",
                    obj(vec![
                        ("text", Value::from(&input[s..e])),
                        ("start", Value::from(s)),
                        ("end", Value::from(e)),
                        ("groups", Value::Arr(groups)),
                    ]),
                ),
            ]))
        }
    }
}

fn t_regex_extract(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let pattern = req_str(args, "pattern")?;
    let flags = opt_str(args, "flags").unwrap_or("");
    let limit = opt_usize(args, "limit", 100).clamp(1, 10_000);
    let re = Regex::new_with_flags(pattern, flags).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?;
    let caps = re.try_captures_all(&input, Some(limit)).map_err(ToolError::parse)?;
    let mut matches = Vec::new();
    for c in &caps {
        let (s, e) = c.groups[0].unwrap_or((0, 0));
        let mut groups = Vec::new();
        for i in 1..c.len() {
            if let Some((gs, ge)) = c.get(i) {
                groups.push(Value::from(&input[gs..ge]));
            }
        }
        matches.push(obj(vec![
            ("text", Value::from(&input[s..e])),
            ("start", Value::from(s)),
            ("end", Value::from(e)),
            ("groups", Value::Arr(groups)),
        ]));
    }
    let count = matches.len();
    Ok(obj(vec![("count", Value::from(count)), ("matches", Value::Arr(matches))]))
}

fn t_regex_replace(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let pattern = req_str(args, "pattern")?;
    let flags = opt_str(args, "flags").unwrap_or("");
    let replacement = req_str(args, "replacement")?;
    let count = args.get_u64("limit").map(|v| v as usize);
    let re = Regex::new_with_flags(pattern, flags).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?;
    let output = re.replace(&input, replacement, count).map_err(|e| ToolError::invalid_param("replacement", e))?;
    let replacements = re.try_find_all(&input, count).map(|m| m.len()).unwrap_or(0);
    Ok(obj(vec![("output", Value::from(output.as_str())), ("replacements", Value::from(replacements))]))
}

fn t_diff_parse(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = input_text(ctx, args)?;
    let mut files: Vec<Value> = Vec::new();
    let mut cur_paths: (Option<String>, Option<String>) = (None, None);
    let mut cur_hunks: Vec<Value> = Vec::new();
    let mut cur_hunk: Option<(String, usize, usize, usize, usize, Vec<Value>)> = None;
    let mut cur_add = 0usize;
    let mut cur_del = 0usize;
    let mut total_add = 0usize;
    let mut total_del = 0usize;
    let flush_hunk = |cur_hunk: &mut Option<(String, usize, usize, usize, usize, Vec<Value>)>, cur_hunks: &mut Vec<Value>| {
        if let Some((header, os, ol, ns, nl, lines)) = cur_hunk.take() {
            cur_hunks.push(obj(vec![
                ("header", Value::from(header)),
                ("old_start", Value::from(os)),
                ("old_lines", Value::from(ol)),
                ("new_start", Value::from(ns)),
                ("new_lines", Value::from(nl)),
                ("lines", Value::Arr(lines)),
            ]));
        }
    };
    let flush_file = |cur_paths: &mut (Option<String>, Option<String>), cur_hunks: &mut Vec<Value>, cur_add: &mut usize, cur_del: &mut usize, files: &mut Vec<Value>| {
        if cur_paths.0.is_some() || cur_paths.1.is_some() || !cur_hunks.is_empty() {
            files.push(obj(vec![
                ("old_path", cur_paths.0.clone().map(Value::from).unwrap_or(Value::Null)),
                ("new_path", cur_paths.1.clone().map(Value::from).unwrap_or(Value::Null)),
                ("additions", Value::from(*cur_add)),
                ("deletions", Value::from(*cur_del)),
                ("hunks", Value::Arr(std::mem::take(cur_hunks))),
            ]));
            *cur_paths = (None, None);
            *cur_add = 0;
            *cur_del = 0;
        }
    };
    for line in input.lines() {
        if line.starts_with("diff --git ") || line.starts_with("diff -u ") {
            flush_hunk(&mut cur_hunk, &mut cur_hunks);
            flush_file(&mut cur_paths, &mut cur_hunks, &mut cur_add, &mut cur_del, &mut files);
            let rest = line.strip_prefix("diff --git ").unwrap_or(&line[7..]);
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 2 {
                cur_paths = (Some(parts[0].trim_start_matches("a/").to_string()), Some(parts[1].trim_start_matches("b/").to_string()));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("--- ") {
            if cur_hunks.len() > 0 && cur_paths.1.is_some() {
                flush_hunk(&mut cur_hunk, &mut cur_hunks);
                flush_file(&mut cur_paths, &mut cur_hunks, &mut cur_add, &mut cur_del, &mut files);
            }
            let path = rest.split_whitespace().next().unwrap_or("").trim_start_matches("a/").to_string();
            cur_paths.0 = Some(path);
            continue;
        }
        if let Some(rest) = line.strip_prefix("+++ ") {
            let path = rest.split_whitespace().next().unwrap_or("").trim_start_matches("b/").to_string();
            cur_paths.1 = Some(path);
            continue;
        }
        if line.starts_with("@@") {
            flush_hunk(&mut cur_hunk, &mut cur_hunks);
            let inner = line.trim_start_matches('@').trim_end_matches('@').trim();
            let mut old_start = 0usize;
            let mut old_lines = 1usize;
            let mut new_start = 0usize;
            let mut new_lines = 1usize;
            for part in inner.split_whitespace() {
                if let Some(v) = part.strip_prefix('-') {
                    let mut it = v.split(',');
                    old_start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                    old_lines = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
                } else if let Some(v) = part.strip_prefix('+') {
                    let mut it = v.split(',');
                    new_start = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                    new_lines = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
                }
            }
            cur_hunk = Some((line.to_string(), old_start, old_lines, new_start, new_lines, Vec::new()));
            continue;
        }
        if let Some((_, _, _, _, _, lines)) = cur_hunk.as_mut() {
            let (kind, text) = if let Some(t) = line.strip_prefix('+') {
                ("add", t)
            } else if let Some(t) = line.strip_prefix('-') {
                ("del", t)
            } else if let Some(t) = line.strip_prefix(' ') {
                ("context", t)
            } else if line.starts_with('\\') {
                ("note", line)
            } else {
                continue;
            };
            if kind == "add" {
                cur_add += 1;
                total_add += 1;
            } else if kind == "del" {
                cur_del += 1;
                total_del += 1;
            }
            lines.push(obj(vec![("type", Value::from(kind)), ("text", Value::from(text))]));
        }
    }
    flush_hunk(&mut cur_hunk, &mut cur_hunks);
    flush_file(&mut cur_paths, &mut cur_hunks, &mut cur_add, &mut cur_del, &mut files);
    let count = files.len();
    Ok(obj(vec![
        ("files_changed", Value::from(count)),
        ("additions", Value::from(total_add)),
        ("deletions", Value::from(total_del)),
        ("files", Value::Arr(files)),
    ]))
}

fn t_patch_apply(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let original = text_field(ctx, args, "input")?;
    let patch = text_field(ctx, args, "patch")?;
    let output = hocos_codecs::diff::apply_patch(&original, &patch).map_err(|e| ToolError::parse(format!("patch failed: {}", e)))?;
    let bytes = output.len();
    if let Some(out) = args.get("output_path").and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_write(out)?;
        ctx.write_bytes(&resolved, output.as_bytes())?;
        return Ok(obj(vec![("output_path", Value::from(resolved.display().to_string())), ("bytes", Value::from(bytes))]));
    }
    Ok(obj(vec![("output", Value::from(output)), ("bytes", Value::from(bytes))]))
}

fn t_date_now(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let tz = opt_str(args, "timezone").unwrap_or("UTC");
    let off = hocos_codecs::date::parse_offset(tz).map_err(|e| ToolError::invalid_param("timezone", e))?;
    let ms = now_ms() as i64;
    let dt = hocos_codecs::date::DateTime::from_timestamp_ms(ms, off);
    let mut v = dt.to_value();
    v.set("timezone", Value::from(tz));
    Ok(v)
}

fn t_date_format(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = req_str(args, "input")?;
    let fmt = opt_str(args, "format").unwrap_or("YYYY-MM-DD HH:mm:ss");
    let dt = hocos_codecs::date::parse_date(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    Ok(obj(vec![
        ("formatted", Value::from(hocos_codecs::date::format_date(&dt, fmt))),
        ("format", Value::from(fmt)),
        ("iso", Value::from(dt.to_iso())),
        ("timestamp_ms", Value::from(dt.timestamp_ms())),
    ]))
}

fn t_date_add(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = req_str(args, "input")?;
    let dt = hocos_codecs::date::parse_date(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    let delta = hocos_codecs::date::UnitDelta {
        years: opt_i64(args, "years", 0),
        months: opt_i64(args, "months", 0),
        weeks: opt_i64(args, "weeks", 0),
        days: opt_i64(args, "days", 0),
        hours: opt_i64(args, "hours", 0),
        minutes: opt_i64(args, "minutes", 0),
        seconds: opt_i64(args, "seconds", 0),
        millis: 0,
    };
    let out = hocos_codecs::date::add_duration(&dt, delta).map_err(ToolError::invalid)?;
    let mut v = out.to_value();
    v.set("input", Value::from(input));
    Ok(v)
}

fn t_date_diff(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = hocos_codecs::date::parse_date(req_str(args, "a")?).map_err(|e| ToolError::parse(e).with_param("a"))?;
    let b = hocos_codecs::date::parse_date(req_str(args, "b")?).map_err(|e| ToolError::parse(e).with_param("b"))?;
    let ms = hocos_codecs::date::diff_ms(&a, &b);
    Ok(obj(vec![
        ("from", Value::from(a.to_iso())),
        ("to", Value::from(b.to_iso())),
        ("milliseconds", Value::from(ms)),
        ("seconds", Value::from(ms as f64 / 1000.0)),
        ("minutes", Value::from(((ms as f64 / 60000.0) * 100.0).round() / 100.0)),
        ("hours", Value::from(((ms as f64 / 3600000.0) * 100.0).round() / 100.0)),
        ("days", Value::from(((ms as f64 / 86400000.0) * 1000.0).round() / 1000.0)),
        ("human", Value::from(hocos_codecs::date::humanize_ms(ms))),
    ]))
}

fn t_date_timezone(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = req_str(args, "input")?;
    let tz = req_str(args, "timezone")?;
    let dt = hocos_codecs::date::parse_date(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    let off = hocos_codecs::date::parse_offset(tz).map_err(|e| ToolError::invalid_param("timezone", e))?;
    let out = hocos_codecs::date::DateTime::from_timestamp_ms(dt.timestamp_ms(), off);
    let mut v = out.to_value();
    v.set("timezone", Value::from(tz));
    v.set("input", Value::from(input));
    Ok(v)
}

fn t_semver_compare(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = hocos_codecs::semver::SemVer::parse(req_str(args, "a")?).map_err(|e| ToolError::parse(e).with_param("a"))?;
    let b = hocos_codecs::semver::SemVer::parse(req_str(args, "b")?).map_err(|e| ToolError::parse(e).with_param("b"))?;
    let ord = a.precedence(&b);
    Ok(obj(vec![
        ("a", Value::from(a.to_string())),
        ("b", Value::from(b.to_string())),
        ("cmp", Value::from(match ord {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        })),
        ("result", Value::from(match ord {
            std::cmp::Ordering::Less => "less",
            std::cmp::Ordering::Equal => "equal",
            std::cmp::Ordering::Greater => "greater",
        })),
    ]))
}

fn t_semver_bump(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let v = hocos_codecs::semver::SemVer::parse(req_str(args, "input")?).map_err(|e| ToolError::parse(e).with_param("input"))?;
    let part = req_str(args, "part")?;
    let out = v.bump(part).map_err(|e| ToolError::invalid_param("part", e))?;
    Ok(obj(vec![
        ("from", Value::from(v.to_string())),
        ("to", Value::from(out.to_string())),
        ("part", Value::from(part)),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("json.format", "json", "Format or pretty-print JSON with optional key sorting")
            .param(Param::any("input", "JSON text or value").optional())
            .param(Param::string("input_path", "read JSON from a file").optional())
            .param(Param::boolean("pretty", "pretty-print").default(true))
            .param(Param::integer("indent", "indent width in spaces").default(2).min(0.0).max(8.0))
            .param(Param::boolean("sort_keys", "sort object keys alphabetically").default(false))
            .permission(Permission::Read)
            .keywords(&["json format", "pretty json", "beautify json", "indent json"])
            .returns("{output, bytes}")
            .handler(t_json_format),
        Tool::new("json.minify", "json", "Minify JSON (remove all insignificant whitespace)")
            .param(Param::any("input", "JSON text or value").optional())
            .param(Param::string("input_path", "read JSON from a file").optional())
            .permission(Permission::Read)
            .keywords(&["json minify", "compact json", "remove whitespace"])
            .returns("{output, bytes}")
            .handler(t_json_minify),
        Tool::new("json.validate", "json", "Validate JSON syntax")
            .param(Param::any("input", "JSON text or value").optional())
            .param(Param::string("input_path", "read JSON from a file").optional())
            .permission(Permission::Read)
            .keywords(&["json validate", "check json", "is valid json"])
            .returns("{valid, type?, bytes?, error?}")
            .handler(t_json_validate),
        Tool::new("json.diff", "json", "Structurally diff two JSON documents")
            .param(Param::any("a", "first JSON (text or value)").optional())
            .param(Param::string("a_path", "file containing the first JSON").optional())
            .param(Param::any("b", "second JSON (text or value)").optional())
            .param(Param::string("b_path", "file containing the second JSON").optional())
            .param(Param::integer("max_differences", "maximum differences to report").default(200).min(1.0).max(10000.0))
            .permission(Permission::Read)
            .keywords(&["json diff", "compare json", "differences"])
            .returns("{equal, difference_count, differences:[{path, kind, old?, new?}]}")
            .handler(t_json_diff),
        Tool::new("code.format", "code", "Format JSON, XML, HTML, SQL or CSS")
            .param(Param::any("input", "code text").optional())
            .param(Param::string("input_path", "read code from a file").optional())
            .param(Param::string("language", "json, xml, html, sql or css (inferred from input_path when omitted)").optional())
            .permission(Permission::Read)
            .keywords(&["format code", "beautify", "pretty print", "indent", "fmt"])
            .returns("{language, output, bytes}")
            .handler(t_code_format),
        Tool::new("code.minify", "code", "Minify JSON, XML, HTML or CSS")
            .param(Param::any("input", "code text").optional())
            .param(Param::string("input_path", "read code from a file").optional())
            .param(Param::string("language", "json, xml, html or css (inferred from input_path when omitted)").optional())
            .permission(Permission::Read)
            .keywords(&["minify", "compress code", "uglify", "compact"])
            .returns("{language, output, bytes_before, bytes_after, bytes_saved}")
            .handler(t_code_minify),
        Tool::new("sql.format", "sql", "Format a SQL statement")
            .param(Param::any("input", "SQL text").optional())
            .param(Param::string("input_path", "read SQL from a file").optional())
            .permission(Permission::Read)
            .keywords(&["sql format", "format sql", "beautify sql"])
            .returns("{output, bytes}")
            .handler(t_sql_format),
        Tool::new("sql.validate", "sql", "Validate a SQL SELECT statement")
            .param(Param::any("input", "SQL text").optional())
            .param(Param::string("input_path", "read SQL from a file").optional())
            .permission(Permission::Read)
            .keywords(&["sql validate", "check sql"])
            .returns("{valid, type?, table?, columns?, error?}")
            .handler(t_sql_validate),
        Tool::new("sql.parse", "sql", "Parse SQL into a structural summary")
            .param(Param::any("input", "SQL text").optional())
            .param(Param::string("input_path", "read SQL from a file").optional())
            .permission(Permission::Read)
            .keywords(&["sql parse", "sql ast", "select statement"])
            .returns("{valid, type, table, columns, group_by, order_by, limit}")
            .handler(t_sql_parse),
        Tool::new("regex.test", "regex", "Test whether a regex matches text and show the first match with groups")
            .param(Param::any("input", "text to search").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("pattern", "regular expression"))
            .param(Param::string("flags", "flags: i, m, s, x").default(""))
            .permission(Permission::Read)
            .keywords(&["regex test", "regex match", "does it match"])
            .returns("{matched, match:{text, start, end, groups}}")
            .handler(t_regex_test),
        Tool::new("regex.extract", "regex", "Extract all regex matches with capture groups")
            .param(Param::any("input", "text to search").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("pattern", "regular expression"))
            .param(Param::string("flags", "flags: i, m, s, x").default(""))
            .param(Param::integer("limit", "maximum matches").default(100).min(1.0).max(10000.0))
            .permission(Permission::Read)
            .keywords(&["regex extract", "find all", "capture groups", "regex"])
            .returns("{count, matches:[{text, start, end, groups}]}")
            .handler(t_regex_extract),
        Tool::new("regex.replace", "regex", "Regex replace with capture-group references ($1, ${name})")
            .param(Param::any("input", "text to search").optional())
            .param(Param::string("input_path", "read text from a file").optional())
            .param(Param::string("pattern", "regular expression"))
            .param(Param::string("flags", "flags: i, m, s, x").default(""))
            .param(Param::string("replacement", "replacement text ($0, $1, ${name}, $$)"))
            .param(Param::integer("limit", "maximum replacements (default: all)").optional().min(1.0))
            .permission(Permission::Read)
            .keywords(&["regex replace", "substitute regex", "rewrite"])
            .returns("{output, replacements}")
            .handler(t_regex_replace),
        Tool::new("git.diff_parse", "git", "Parse a unified diff into files, hunks and changed lines")
            .param(Param::any("input", "unified diff text").optional())
            .param(Param::string("input_path", "read a diff file").optional())
            .permission(Permission::Read)
            .keywords(&["git", "diff", "patch", "unified diff", "parse diff"])
            .returns("{files_changed, additions, deletions, files:[{old_path, new_path, hunks:[...]}]}")
            .handler(t_diff_parse),
        Tool::new("git.patch_apply", "git", "Apply a unified diff to text")
            .param(Param::any("input", "original text (or input_path)").optional())
            .param(Param::string("input_path", "file containing the original text").optional())
            .param(Param::any("patch", "unified diff text").optional())
            .param(Param::string("patch_path", "file containing the patch").optional())
            .param(Param::string("output_path", "write the patched text to this file").optional())
            .permission(Permission::Read)
            .keywords(&["apply patch", "patch", "git apply", "unified diff"])
            .returns("{output, bytes}")
            .handler(t_patch_apply),
        Tool::new("date.now", "date", "Current date and time in a timezone")
            .param(Param::string("timezone", "UTC or offset like +05:30, EST, IST").default("UTC"))
            .permission(Permission::Read)
            .keywords(&["now", "today", "current time", "current date"])
            .returns("{iso, rfc2822, timestamp, timestamp_ms, weekday, timezone}")
            .handler(t_date_now),
        Tool::new("date.format", "date", "Format a date string with tokens (YYYY, MM, DD, HH, mm, ss, ddd, MMM, Z, X)")
            .param(Param::string("input", "date/time string"))
            .param(Param::string("format", "output format tokens").default("YYYY-MM-DD HH:mm:ss"))
            .permission(Permission::Read)
            .keywords(&["date format", "strftime", "format date", "timestamp"])
            .returns("{formatted, format, iso, timestamp_ms}")
            .handler(t_date_format),
        Tool::new("date.add", "date", "Add or subtract years, months, weeks, days, hours, minutes, seconds")
            .param(Param::string("input", "date/time string"))
            .param(Param::integer("years", "years to add").default(0))
            .param(Param::integer("months", "months to add").default(0))
            .param(Param::integer("weeks", "weeks to add").default(0))
            .param(Param::integer("days", "days to add").default(0))
            .param(Param::integer("hours", "hours to add").default(0))
            .param(Param::integer("minutes", "minutes to add").default(0))
            .param(Param::integer("seconds", "seconds to add").default(0))
            .permission(Permission::Read)
            .keywords(&["date add", "add days", "date math", "subtract days"])
            .returns("{iso, rfc2822, timestamp_ms, ...}")
            .handler(t_date_add),
        Tool::new("date.diff", "date", "Difference between two dates")
            .param(Param::string("a", "start date/time"))
            .param(Param::string("b", "end date/time"))
            .permission(Permission::Read)
            .keywords(&["date diff", "time between", "duration", "how long"])
            .returns("{milliseconds, seconds, minutes, hours, days, human}")
            .handler(t_date_diff),
        Tool::new("date.timezone", "date", "Convert a date/time to another timezone offset")
            .param(Param::string("input", "date/time string"))
            .param(Param::string("timezone", "target timezone: UTC, +05:30, -0800, EST, IST, ..."))
            .permission(Permission::Read)
            .keywords(&["timezone", "convert timezone", "utc", "offset"])
            .returns("{iso, timestamp_ms, offset_minutes, timezone}")
            .handler(t_date_timezone),
        Tool::new("semver.compare", "semver", "Compare two semantic versions")
            .param(Param::string("a", "first version"))
            .param(Param::string("b", "second version"))
            .permission(Permission::Read)
            .keywords(&["semver compare", "version compare", "newer version"])
            .returns("{cmp, result}")
            .handler(t_semver_compare),
        Tool::new("semver.bump", "semver", "Bump a semantic version (major, minor, patch, prerelease, release)")
            .param(Param::string("input", "version to bump"))
            .param(Param::string("part", "part to bump").values(&["major", "minor", "patch", "prerelease", "release"]))
            .permission(Permission::Read)
            .keywords(&["semver bump", "bump version", "next version", "increment version"])
            .returns("{from, to, part}")
            .handler(t_semver_bump),
    ]
}
