//! Extra high-value pure-Rust tools: HCL/Bash/robots parsers, git.log parser,
//! data.diff table comparison, and archive.split/merge with SHA-256 manifests.

use crate::common::*;
use crate::data::{ensure_objects, field, load_rows};
use hocos_codecs::url;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::collections::{BTreeMap, HashMap};

// ---------------------------------------------------------------------------
// parse.hcl (lightweight HCL block & attribute parser)
// ---------------------------------------------------------------------------

fn parse_hcl_value(raw: &str) -> Value {
    let s = raw.trim().trim_end_matches(',').trim();
    if s == "true" {
        return Value::Bool(true);
    }
    if s == "false" {
        return Value::Bool(false);
    }
    if s == "null" {
        return Value::Null;
    }
    if let Some(inner) = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        return Value::from(inner.replace("\\\"", "\"").replace("\\n", "\n"));
    }
    if let Ok(i) = s.parse::<i64>() {
        return Value::from(i);
    }
    if let Ok(f) = s.parse::<f64>() {
        if f.is_finite() {
            return Value::from(f);
        }
    }
    if s.starts_with('[') && s.ends_with(']') {
        let inner = &s[1..s.len() - 1];
        if inner.trim().is_empty() {
            return Value::Arr(Vec::new());
        }
        return Value::Arr(inner.split(',').map(parse_hcl_value).collect());
    }
    Value::from(s)
}

fn parse_hcl_lines(lines: &[&str], idx: &mut usize, stop_on_brace: bool) -> (Vec<(String, Value)>, Vec<Value>) {
    let mut attrs: Vec<(String, Value)> = Vec::new();
    let mut blocks: Vec<Value> = Vec::new();
    while *idx < lines.len() {
        let raw = lines[*idx].trim();
        *idx += 1;
        if raw.is_empty() || raw.starts_with('#') || raw.starts_with("//") {
            continue;
        }
        if stop_on_brace && raw == "}" {
            break;
        }
        if let Some(head) = raw.strip_suffix('{') {
            let parts: Vec<String> = head
                .split_whitespace()
                .map(|p| p.trim_matches('"').to_string())
                .collect();
            let block_type = parts.first().cloned().unwrap_or_default();
            let labels: Vec<Value> = parts.into_iter().skip(1).map(Value::from).collect();
            let (b_attrs, b_children) = parse_hcl_lines(lines, idx, true);
            blocks.push(obj(vec![
                ("type", Value::from(block_type)),
                ("labels", Value::Arr(labels)),
                ("attributes", Value::obj_owned(b_attrs)),
                ("blocks", Value::Arr(b_children)),
            ]));
            continue;
        }
        if let Some((k, v)) = raw.split_once('=') {
            let key = k.trim().trim_matches('"').to_string();
            let val_s = v.trim();
            if val_s == "{" {
                let (nested, _) = parse_hcl_lines(lines, idx, true);
                attrs.push((key, Value::obj_owned(nested)));
            } else {
                attrs.push((key, parse_hcl_value(val_s)));
            }
        }
    }
    (attrs, blocks)
}

fn t_parse_hcl(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut idx = 0usize;
    let (attrs, blocks) = parse_hcl_lines(&lines, &mut idx, false);
    Ok(obj(vec![
        ("attributes", Value::obj_owned(attrs)),
        ("block_count", Value::from(blocks.len())),
        ("blocks", Value::Arr(blocks)),
    ]))
}

// ---------------------------------------------------------------------------
// parse.bash (lightweight command / pipeline / redirect / env parser)
// ---------------------------------------------------------------------------

fn split_bash_tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut esc = false;
    for c in line.chars() {
        if esc {
            cur.push(c);
            esc = false;
            continue;
        }
        if c == '\\' && quote != Some('\'') {
            esc = true;
            continue;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None;
            } else {
                cur.push(c);
            }
            continue;
        }
        if c == '\'' || c == '"' {
            quote = Some(c);
            continue;
        }
        if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if matches!(c, '|' | '>' | '<' | ';') {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            out.push(c.to_string());
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn t_parse_bash(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let mut commands = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for stage in line.split('|') {
            let toks = split_bash_tokens(stage.trim());
            if toks.is_empty() {
                continue;
            }
            let mut env: Vec<(String, Value)> = Vec::new();
            let mut cmd: Option<String> = None;
            let mut cmd_args: Vec<Value> = Vec::new();
            let mut redirects: Vec<Value> = Vec::new();
            let mut i = 0;
            while i < toks.len() {
                let t = &toks[i];
                if (t == ">" || t == "<") && i + 1 < toks.len() {
                    let op = if t == ">" && toks.get(i + 1).map(|s| s.as_str()) == Some(">") {
                        i += 1;
                        ">>"
                    } else {
                        t.as_str()
                    };
                    if let Some(target) = toks.get(i + 1) {
                        redirects.push(obj(vec![("op", Value::from(op)), ("target", Value::from(target.as_str()))]));
                        i += 2;
                        continue;
                    }
                }
                if cmd.is_none() {
                    if let Some((k, v)) = t.split_once('=') {
                        if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                            env.push((k.to_string(), Value::from(v)));
                            i += 1;
                            continue;
                        }
                    }
                    cmd = Some(t.clone());
                } else {
                    cmd_args.push(Value::from(t.as_str()));
                }
                i += 1;
            }
            commands.push(obj(vec![
                ("command", cmd.map(Value::from).unwrap_or(Value::Null)),
                ("args", Value::Arr(cmd_args)),
                ("env", Value::obj_owned(env)),
                ("redirects", Value::Arr(redirects)),
            ]));
        }
    }
    Ok(obj(vec![
        ("command_count", Value::from(commands.len())),
        ("commands", Value::Arr(commands)),
    ]))
}

// ---------------------------------------------------------------------------
// parse.robots
// ---------------------------------------------------------------------------

fn t_parse_robots(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let robots = url::parse_robots(&text);
    let groups: Vec<Value> = robots
        .groups
        .iter()
        .map(|g| {
            let rules: Vec<Value> = g
                .rules
                .iter()
                .map(|(allow, pattern)| obj(vec![("allow", Value::Bool(*allow)), ("path", Value::from(pattern.as_str()))]))
                .collect();
            obj(vec![
                ("agents", Value::Arr(g.agents.iter().map(|a| Value::from(a.as_str())).collect())),
                ("crawl_delay", g.crawl_delay.map(Value::from).unwrap_or(Value::Null)),
                ("rules", Value::Arr(rules)),
            ])
        })
        .collect();
    let sitemaps: Vec<Value> = robots.sitemaps.iter().map(|s| Value::from(s.as_str())).collect();
    Ok(obj(vec![
        ("group_count", Value::from(groups.len())),
        ("groups", Value::Arr(groups)),
        ("sitemaps", Value::Arr(sitemaps)),
    ]))
}

// ---------------------------------------------------------------------------
// git.log parser
// ---------------------------------------------------------------------------

fn t_git_log(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let mut commits: Vec<Value> = Vec::new();
    let mut hash: Option<String> = None;
    let mut author = String::new();
    let mut date = String::new();
    let mut msg_lines: Vec<String> = Vec::new();
    let flush = |h: &mut Option<String>, a: &mut String, d: &mut String, m: &mut Vec<String>, out: &mut Vec<Value>| {
        if let Some(hv) = h.take() {
            let msg = m.join("\n").trim().to_string();
            out.push(obj(vec![
                ("hash", Value::from(hv)),
                ("author", Value::from(a.as_str())),
                ("date", Value::from(d.as_str())),
                ("message", Value::from(msg)),
            ]));
            a.clear();
            d.clear();
            m.clear();
        }
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("commit ") {
            flush(&mut hash, &mut author, &mut date, &mut msg_lines, &mut commits);
            hash = Some(rest.split_whitespace().next().unwrap_or("").to_string());
        } else if let Some(rest) = line.strip_prefix("Author:") {
            author = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("Date:") {
            date = rest.trim().to_string();
        } else if hash.is_some() && !line.starts_with("Merge:") {
            msg_lines.push(line.trim().to_string());
        }
    }
    flush(&mut hash, &mut author, &mut date, &mut msg_lines, &mut commits);
    Ok(obj(vec![
        ("count", Value::from(commits.len())),
        ("commits", Value::Arr(commits)),
    ]))
}

// ---------------------------------------------------------------------------
// data.diff
// ---------------------------------------------------------------------------

fn row_key_str(row: &Value, key: &str) -> String {
    match field(row, key) {
        Value::Str(s) => s,
        other => other.to_json(),
    }
}

fn t_data_diff(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let left_raw = load_rows(ctx, args, "left")?;
    let right_raw = load_rows(ctx, args, "right")?;
    let left = ensure_objects(&left_raw)?;
    let right = ensure_objects(&right_raw)?;
    let key = opt_str(args, "key");

    if let Some(k) = key {
        let mut lmap: BTreeMap<String, &Value> = BTreeMap::new();
        for r in &left {
            lmap.insert(row_key_str(r, k), r);
        }
        let mut rmap: BTreeMap<String, &Value> = BTreeMap::new();
        for r in &right {
            rmap.insert(row_key_str(r, k), r);
        }
        let mut added = Vec::new();
        let mut removed = Vec::new();
        let mut changed = Vec::new();
        let mut unchanged = 0usize;
        for (kv, rv) in &rmap {
            match lmap.get(kv) {
                None => added.push((*rv).clone()),
                Some(lv) => {
                    if lv.to_json() == rv.to_json() {
                        unchanged += 1;
                    } else {
                        changed.push(obj(vec![
                            ("key", Value::from(kv.as_str())),
                            ("before", (*lv).clone()),
                            ("after", (*rv).clone()),
                        ]));
                    }
                }
            }
        }
        for (kv, lv) in &lmap {
            if !rmap.contains_key(kv) {
                removed.push((*lv).clone());
            }
        }
        return Ok(obj(vec![
            ("added_count", Value::from(added.len())),
            ("removed_count", Value::from(removed.len())),
            ("changed_count", Value::from(changed.len())),
            ("unchanged_count", Value::from(unchanged)),
            ("added", Value::Arr(added)),
            ("removed", Value::Arr(removed)),
            ("changed", Value::Arr(changed)),
        ]));
    }

    let mut lcounts: HashMap<String, usize> = HashMap::new();
    for r in &left {
        *lcounts.entry(r.to_json()).or_insert(0) += 1;
    }
    let mut added = Vec::new();
    let mut unchanged = 0usize;
    for r in &right {
        let j = r.to_json();
        if let Some(c) = lcounts.get_mut(&j) {
            if *c > 0 {
                *c -= 1;
                unchanged += 1;
                continue;
            }
        }
        added.push(r.clone());
    }
    let mut removed = Vec::new();
    for r in &left {
        let j = r.to_json();
        if let Some(c) = lcounts.get_mut(&j) {
            if *c > 0 {
                *c -= 1;
                removed.push(r.clone());
            }
        }
    }
    Ok(obj(vec![
        ("added_count", Value::from(added.len())),
        ("removed_count", Value::from(removed.len())),
        ("changed_count", Value::from(0)),
        ("unchanged_count", Value::from(unchanged)),
        ("added", Value::Arr(added)),
        ("removed", Value::Arr(removed)),
        ("changed", Value::Arr(Vec::new())),
    ]))
}

// ---------------------------------------------------------------------------
// archive.split / archive.merge
// ---------------------------------------------------------------------------

fn t_archive_split(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let in_path = req_str(args, "path")?;
    let out_dir = req_str(args, "output_dir")?;
    let chunk_bytes = opt_u64(args, "chunk_bytes", 1024 * 1024).max(1) as usize;
    let abs_in = ctx.resolve_read(in_path)?;
    let bytes = ctx.read_bytes(&abs_in)?;
    let total_sha = sha256_hex(&bytes);
    let prefix = std::path::Path::new(in_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("archive");
    let mut parts = Vec::new();
    for (i, chunk) in bytes.chunks(chunk_bytes).enumerate() {
        let rel = format!("{}/{}.part{:03}", out_dir.trim_end_matches('/'), prefix, i + 1);
        let abs_out = ctx.resolve_write(&rel)?;
        ctx.write_bytes(&abs_out, chunk)?;
        parts.push(obj(vec![
            ("index", Value::from(i + 1)),
            ("path", Value::from(abs_out.display().to_string())),
            ("bytes", Value::from(chunk.len())),
            ("sha256", Value::from(sha256_hex(chunk))),
        ]));
    }
    let manifest = obj(vec![
        ("source", Value::from(prefix)),
        ("total_bytes", Value::from(bytes.len())),
        ("sha256", Value::from(total_sha)),
        ("part_count", Value::from(parts.len())),
        ("parts", Value::Arr(parts)),
    ]);
    let manifest_rel = format!("{}/{}.manifest.json", out_dir.trim_end_matches('/'), prefix);
    let manifest_abs = ctx.resolve_write(&manifest_rel)?;
    ctx.write_bytes(&manifest_abs, manifest.to_json_pretty().as_bytes())?;
    Ok(obj(vec![
        ("manifest_path", Value::from(manifest_abs.display().to_string())),
        ("part_count", manifest.get("part_count").cloned().unwrap_or(Value::Null)),
        ("total_bytes", Value::from(bytes.len())),
        ("sha256", manifest.get("sha256").cloned().unwrap_or(Value::Null)),
    ]))
}

fn t_archive_merge(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let out_path = req_str(args, "output_path")?;
    let mut expected_sha: Option<String> = None;
    let part_paths: Vec<String> = if let Some(mp) = opt_str(args, "manifest_path") {
        let abs_m = ctx.resolve_read(mp)?;
        let txt = ctx.read_text(&abs_m)?;
        let m = hocos_core::json::parse(&txt).map_err(|e| ToolError::parse(e.to_string()))?;
        expected_sha = m.get("sha256").and_then(|v| v.as_str()).map(|s| s.to_string());
        m.get("parts")
            .and_then(|v| v.as_arr())
            .ok_or_else(|| ToolError::parse("manifest missing 'parts'"))?
            .iter()
            .filter_map(|p| p.get("path").and_then(|v| v.as_str()).map(|s| s.to_string()))
            .collect()
    } else if let Some(arr) = opt_arr(args, "paths") {
        arr.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect()
    } else {
        return Err(ToolError::invalid_param("paths", "provide manifest_path or paths=[...]"));
    };
    if part_paths.is_empty() {
        return Err(ToolError::invalid("no part files provided"));
    }
    let mut merged = Vec::new();
    for p in &part_paths {
        let abs = ctx.resolve_read(p)?;
        let chunk = ctx.read_bytes(&abs)?;
        merged.extend_from_slice(&chunk);
    }
    let actual_sha = sha256_hex(&merged);
    let verified = expected_sha.as_ref().map(|e| e == &actual_sha).unwrap_or(true);
    if !verified {
        return Err(ToolError::invalid("merged archive SHA-256 does not match manifest"));
    }
    let abs_out = ctx.resolve_write(out_path)?;
    ctx.write_bytes(&abs_out, &merged)?;
    Ok(obj(vec![
        ("output_path", Value::from(abs_out.display().to_string())),
        ("bytes", Value::from(merged.len())),
        ("parts_merged", Value::from(part_paths.len())),
        ("sha256", Value::from(actual_sha)),
        ("verified", Value::Bool(expected_sha.is_some())),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("parse.hcl", "parse", "Parse HCL / Terraform blocks and attributes")
            .param(Param::any("input", "HCL text").optional())
            .param(Param::string("input_path", "HCL file path").optional())
            .permission(Permission::Read)
            .keywords(&["hcl", "terraform", "tf", "parse hcl"])
            .returns("{attributes, block_count, blocks}")
            .handler(t_parse_hcl),
        Tool::new("parse.bash", "parse", "Parse shell commands, pipelines, env vars and redirects")
            .param(Param::any("input", "bash script or command").optional())
            .param(Param::string("input_path", "shell script path").optional())
            .permission(Permission::Read)
            .keywords(&["bash", "shell", "sh", "parse command"])
            .returns("{command_count, commands}")
            .handler(t_parse_bash),
        Tool::new("parse.robots", "parse", "Parse a robots.txt file into user-agent groups and sitemaps")
            .param(Param::any("input", "robots.txt content").optional())
            .param(Param::string("input_path", "robots.txt file path").optional())
            .permission(Permission::Read)
            .keywords(&["robots", "robots.txt", "crawler", "parse robots"])
            .returns("{group_count, groups, sitemaps}")
            .handler(t_parse_robots),
        Tool::new("git.log", "git", "Parse `git log` text output into structured JSON commits")
            .param(Param::any("input", "git log text").optional())
            .param(Param::string("input_path", "git log file path").optional())
            .permission(Permission::Read)
            .keywords(&["git", "log", "commits", "history"])
            .returns("{count, commits}")
            .handler(t_git_log),
        Tool::new("data.diff", "data", "Compare two datasets (added, removed, changed rows)")
            .param(Param::any("left", "first dataset (array/JSON/CSV)").optional())
            .param(Param::string("left_path", "first dataset file").optional())
            .param(Param::any("right", "second dataset (array/JSON/CSV)").optional())
            .param(Param::string("right_path", "second dataset file").optional())
            .param(Param::string("key", "optional primary key column").optional())
            .permission(Permission::Read)
            .keywords(&["data", "diff", "compare", "table diff"])
            .returns("{added_count, removed_count, changed_count, unchanged_count, added, removed, changed}")
            .handler(t_data_diff),
        Tool::new("archive.split", "archive", "Split an archive/file into numbered chunks with SHA-256 manifest")
            .param(Param::string("path", "source file path"))
            .param(Param::string("output_dir", "destination directory for parts"))
            .param(Param::integer("chunk_bytes", "chunk size in bytes").default(1048576.0).min(1.0))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["archive", "split", "chunk", "manifest"])
            .returns("{manifest_path, part_count, total_bytes, sha256}")
            .handler(t_archive_split),
        Tool::new("archive.merge", "archive", "Merge split archive chunks and verify SHA-256 manifest")
            .param(Param::string("output_path", "destination merged file path"))
            .param(Param::string("manifest_path", "manifest JSON from archive.split").optional())
            .param(Param::array("paths", "ordered chunk paths (when no manifest)").optional())
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["archive", "merge", "join", "reassemble"])
            .returns("{output_path, bytes, parts_merged, sha256, verified}")
            .handler(t_archive_merge),
    ]
}
