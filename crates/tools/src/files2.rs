//! File tools part 2: diff, hash, duplicates, empty, tree, size, watch,
//! batch rename, split/merge, temp files, bulk replace, encoding conversion.

use crate::common::*;
use hocos_codecs::diff::diff_text;
use hocos_codecs::regex::Regex;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::files::{read_text_lossy, walk_paths, WalkOpts};

fn mtime_ms(md: &fs::Metadata) -> u64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn t_diff(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a_arg = req_str(args, "path_a")?;
    let b_arg = req_str(args, "path_b")?;
    let context = opt_usize(args, "context", 3);
    let include_ops = opt_bool(args, "include_ops", false);
    let a_path = ctx.resolve_read(a_arg)?;
    let b_path = ctx.resolve_read(b_arg)?;
    let a = ctx.read_text(&a_path)?;
    let b = ctx.read_text(&b_path)?;
    let d = diff_text(&a, &b, context);
    let mut pairs = vec![
        ("path_a", Value::from(a_path.display().to_string())),
        ("path_b", Value::from(b_path.display().to_string())),
        ("different", Value::Bool(!d.unified.is_empty())),
        ("additions", Value::from(d.additions)),
        ("deletions", Value::from(d.deletions)),
        ("unchanged", Value::from(d.unchanged)),
        ("similarity", Value::from((d.similarity * 10000.0).round() / 10000.0)),
        ("unified", Value::from(d.unified)),
    ];
    if include_ops {
        pairs.push((
            "ops",
            Value::Arr(
                d.ops
                    .iter()
                    .map(|o| obj(vec![("op", Value::from(o.tag())), ("text", Value::from(o.text()))]))
                    .collect(),
            ),
        ));
    }
    Ok(obj(pairs))
}

fn t_hash(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let algorithm = opt_str(args, "algorithm").unwrap_or("sha256");
    let resolved = ctx.resolve_read(path)?;
    let data = ctx.read_bytes(&resolved)?;
    let hash = hash_hex(algorithm, &data)?;
    Ok(obj(vec![
        ("path", Value::from(resolved.display().to_string())),
        ("algorithm", Value::from(algorithm.to_ascii_lowercase())),
        ("hash", Value::from(hash)),
        ("bytes", Value::from(data.len())),
    ]))
}

fn t_duplicates(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let min_size = opt_u64(args, "min_size", 1);
    let hidden = opt_bool(args, "hidden", false);
    let root = ctx.resolve_read(root_arg)?;
    let opts = WalkOpts { include_hidden: hidden, ..Default::default() };
    let mut entries = Vec::new();
    walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
    let mut by_size: std::collections::BTreeMap<u64, Vec<(String, PathBuf)>> = std::collections::BTreeMap::new();
    let mut scanned = 0usize;
    for (rel, abs, is_dir) in entries {
        if is_dir {
            continue;
        }
        if let Ok(md) = fs::metadata(&abs) {
            if md.is_file() && md.len() >= min_size.max(1) {
                scanned += 1;
                by_size.entry(md.len()).or_default().push((rel, abs));
            }
        }
    }
    let mut groups: Vec<Value> = Vec::new();
    let mut wasted = 0u64;
    for (size, files) in by_size {
        if files.len() < 2 {
            continue;
        }
        ctx.check_cancel()?;
        let mut by_hash: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
        for (rel, abs) in &files {
            let (hash, _) = sha256_file(ctx, abs)?;
            by_hash.entry(hash).or_default().push(rel.clone());
        }
        for (hash, rels) in by_hash {
            if rels.len() > 1 {
                wasted += size * (rels.len() as u64 - 1);
                groups.push(obj(vec![
                    ("size", Value::from(size)),
                    ("sha256", Value::from(hash)),
                    ("files", Value::from(rels)),
                ]));
            }
        }
    }
    Ok(obj(vec![
        ("root", Value::from(root.display().to_string())),
        ("scanned_files", Value::from(scanned)),
        ("duplicate_groups", Value::from(groups.len())),
        ("wasted_bytes", Value::from(wasted)),
        ("groups", Value::Arr(groups)),
    ]))
}

fn t_empty(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let root = ctx.resolve_read(root_arg)?;
    let opts = WalkOpts { include_hidden: true, ..Default::default() };
    let mut entries = Vec::new();
    walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    for (rel, abs, is_dir) in entries {
        if is_dir {
            if fs::read_dir(&abs).map(|mut d| d.next().is_none()).unwrap_or(false) {
                dirs.push(Value::from(rel));
            }
        } else if fs::metadata(&abs).map(|m| m.len() == 0).unwrap_or(false) {
            files.push(Value::from(rel));
        }
    }
    let count = files.len() + dirs.len();
    Ok(obj(vec![
        ("root", Value::from(root.display().to_string())),
        ("count", Value::from(count)),
        ("files", Value::Arr(files)),
        ("dirs", Value::Arr(dirs)),
    ]))
}

fn dir_size(ctx: &Ctx, path: &Path) -> Result<(u64, usize), ToolError> {
    ctx.check_cancel()?;
    let mut total = 0u64;
    let mut count = 0usize;
    if let Ok(rd) = fs::read_dir(path) {
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(ft) if ft.is_dir() => {
                    let (s, c) = dir_size(ctx, &p)?;
                    total += s;
                    count += c;
                }
                Ok(ft) if ft.is_file() => {
                    total += e.metadata().map(|m| m.len()).unwrap_or(0);
                    count += 1;
                }
                _ => {}
            }
        }
    }
    Ok((total, count))
}

struct TreeState {
    nodes: usize,
    truncated: bool,
}

fn build_tree(
    ctx: &Ctx,
    dir: &Path,
    depth: usize,
    max_depth: usize,
    left: usize,
    sizes: bool,
    st: &mut TreeState,
) -> Result<Vec<Value>, ToolError> {
    if st.nodes >= left || (max_depth > 0 && depth >= max_depth) {
        if st.nodes >= left {
            st.truncated = true;
        }
        return Ok(Vec::new());
    }
    ctx.check_cancel()?;
    let mut entries: Vec<_> = match fs::read_dir(dir) {
        Ok(rd) => rd.flatten().collect(),
        Err(_) => return Ok(Vec::new()),
    };
    entries.sort_by(|a, b| {
        let ad = a.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let bd = b.file_type().map(|t| t.is_dir()).unwrap_or(false);
        bd.cmp(&ad).then(a.file_name().to_string_lossy().to_lowercase().cmp(&b.file_name().to_string_lossy().to_lowercase()))
    });
    let mut nodes = Vec::new();
    for e in entries {
        if st.nodes >= left {
            st.truncated = true;
            break;
        }
        st.nodes += 1;
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            let mut pairs: Vec<(&str, Value)> = vec![("name", Value::from(name)), ("type", Value::from("dir"))];
            if sizes {
                let (bytes, _) = dir_size(ctx, &p)?;
                pairs.push(("size", Value::from(bytes)));
            }
            let children = build_tree(ctx, &p, depth + 1, max_depth, left, sizes, st)?;
            pairs.push(("children", Value::Arr(children)));
            nodes.push(obj(pairs));
        } else {
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            nodes.push(obj(vec![("name", Value::from(name)), ("type", Value::from("file")), ("size", Value::from(size))]));
        }
    }
    Ok(nodes)
}

fn render_tree(nodes: &[Value], prefix: &str, out: &mut String) {
    for (i, n) in nodes.iter().enumerate() {
        let last = i + 1 == nodes.len();
        let name = n.get_str("name").unwrap_or("?");
        let is_dir = n.get_str("type") == Some("dir");
        out.push_str(prefix);
        out.push_str(if last { "└── " } else { "├── " });
        out.push_str(name);
        if is_dir {
            out.push('/');
        }
        if let Some(sz) = n.get_i64("size") {
            out.push_str(&format!("  ({} bytes)", sz));
        }
        out.push('\n');
        if let Some(children) = n.get_arr("children") {
            render_tree(children, &format!("{}{}", prefix, if last { "    " } else { "│   " }), out);
        }
    }
}

fn t_tree(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let depth = opt_usize(args, "depth", 3).min(50);
    let limit = opt_usize(args, "limit", 500).clamp(1, 20_000);
    let sizes = opt_bool(args, "sizes", false);
    let root = ctx.resolve_read(root_arg)?;
    if !root.is_dir() {
        return Err(ToolError::invalid_param("path", format!("'{}' is not a directory", root.display())));
    }
    let mut st = TreeState { nodes: 0, truncated: false };
    let tree = build_tree(ctx, &root, 0, depth, limit, sizes, &mut st)?;
    let mut rendered = String::new();
    if let Some(name) = root.file_name() {
        rendered.push_str(&format!("{}/\n", name.to_string_lossy()));
    } else {
        rendered.push_str(&format!("{}\n", root.display()));
    }
    render_tree(&tree, "", &mut rendered);
    Ok(obj(vec![
        ("root", Value::from(root.display().to_string())),
        ("depth", Value::from(depth)),
        ("nodes", Value::from(st.nodes)),
        ("truncated", Value::Bool(st.truncated)),
        ("tree", Value::Arr(tree)),
        ("rendered", Value::from(rendered)),
    ]))
}

fn t_size(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let root = ctx.resolve_read(root_arg)?;
    let md = fs::metadata(&root).map_err(|e| ToolError::not_found(format!("'{}': {}", root.display(), e)))?;
    if md.is_file() {
        return Ok(obj(vec![
            ("path", Value::from(root.display().to_string())),
            ("kind", Value::from("file")),
            ("files", Value::from(1)),
            ("dirs", Value::from(0)),
            ("bytes", Value::from(md.len())),
            ("human", Value::from(human_bytes(md.len()))),
        ]));
    }
    let opts = WalkOpts { include_hidden: true, include_dirs: true, limit: 1_000_000, ..Default::default() };
    let mut entries = Vec::new();
    walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut bytes = 0u64;
    let mut largest = (String::new(), 0u64);
    for (rel, abs, is_dir) in entries {
        if is_dir {
            dirs += 1;
        } else {
            files += 1;
            let s = fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
            bytes += s;
            if s > largest.1 {
                largest = (rel, s);
            }
        }
    }
    Ok(obj(vec![
        ("path", Value::from(root.display().to_string())),
        ("kind", Value::from("directory")),
        ("files", Value::from(files)),
        ("dirs", Value::from(dirs)),
        ("bytes", Value::from(bytes)),
        ("human", Value::from(human_bytes(bytes))),
        ("largest", obj(vec![("path", Value::from(largest.0)), ("size", Value::from(largest.1))])),
    ]))
}

fn snapshot(ctx: &Ctx, root: &Path, hidden: bool) -> Result<std::collections::BTreeMap<String, (u64, u64)>, ToolError> {
    let opts = WalkOpts { include_hidden: hidden, limit: 50_000, ..Default::default() };
    let mut entries = Vec::new();
    walk_paths(ctx, root, "", 0, &opts, &mut entries)?;
    let mut map = std::collections::BTreeMap::new();
    for (rel, abs, is_dir) in entries {
        if is_dir {
            continue;
        }
        if let Ok(md) = fs::metadata(&abs) {
            map.insert(rel, (md.len(), mtime_ms(&md)));
        }
    }
    Ok(map)
}

fn t_watch(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    use hocos_core::tool::Permission;
    let _ = Permission::Read;
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let duration_ms = opt_u64(args, "duration_ms", 1000).clamp(50, 600_000);
    let poll_ms = opt_u64(args, "poll_interval_ms", 200).clamp(20, 10_000);
    let hidden = opt_bool(args, "hidden", false);
    let include_dirs = opt_bool(args, "include_dirs", false);
    let _ = include_dirs;
    let root = ctx.resolve_read(root_arg)?;
    if !root.exists() {
        return Err(ToolError::not_found(format!("'{}' does not exist", root.display())));
    }
    let started = Instant::now();
    let mut before = snapshot(ctx, &root, hidden)?;
    let mut polls = 0u32;
    let mut changed = false;
    let mut added: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut modified: Vec<Value> = Vec::new();
    while started.elapsed() < Duration::from_millis(duration_ms) {
        ctx.check_cancel()?;
        std::thread::sleep(Duration::from_millis(poll_ms.min(200)));
        polls += 1;
        let after = snapshot(ctx, &root, hidden)?;
        added = after.keys().filter(|k| !before.contains_key(*k)).cloned().collect();
        removed = before.keys().filter(|k| !after.contains_key(*k)).cloned().collect();
        modified = after
            .iter()
            .filter_map(|(k, (size, mtime))| match before.get(k) {
                Some((os, om)) if os != size || om != mtime => Some(obj(vec![
                    ("path", Value::from(k.as_str())),
                    ("size_before", Value::from(*os)),
                    ("size_after", Value::from(*size)),
                ])),
                _ => None,
            })
            .collect();
        if !added.is_empty() || !removed.is_empty() || !modified.is_empty() {
            changed = true;
            if opt_bool(args, "stop_on_change", true) {
                break;
            }
        }
        before = after;
    }
    Ok(obj(vec![
        ("path", Value::from(root.display().to_string())),
        ("changed", Value::Bool(changed)),
        ("added", Value::from(added)),
        ("removed", Value::from(removed)),
        ("modified", Value::Arr(modified)),
        ("polls", Value::from(polls)),
        ("elapsed_ms", Value::from(started.elapsed().as_millis() as u64)),
    ]))
}

fn t_rename_batch(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let pattern = req_str(args, "pattern")?;
    let replacement = req_str(args, "replacement")?;
    let dry_run = opt_bool(args, "dry_run", true);
    let recursive = opt_bool(args, "recursive", false);
    let root = ctx.resolve_read(root_arg)?;
    if !root.is_dir() {
        return Err(ToolError::invalid_param("path", "rename_batch needs a directory"));
    }
    let re = Regex::new(pattern).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?;
    let opts = WalkOpts { recursive, include_hidden: false, max_depth: if recursive { 0 } else { 1 }, include_dirs: false, limit: 100_000 };
    let mut entries = Vec::new();
    walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
    let mut renames = Vec::new();
    let mut skipped = Vec::new();
    for (rel, abs, _) in entries {
        let name = abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let new_name = re.replace(&name, replacement, None).map_err(|e| ToolError::invalid_param("replacement", e))?;
        if new_name == name {
            continue;
        }
        if new_name.is_empty() || new_name.contains(['/', '\\']) || new_name == "." || new_name == ".." {
            skipped.push(obj(vec![
                ("path", Value::from(rel)),
                ("reason", Value::from("replacement produced an invalid file name")),
            ]));
            continue;
        }
        let target = abs.parent().unwrap_or(&root).join(&new_name);
        if target.exists() {
            skipped.push(obj(vec![
                ("path", Value::from(rel)),
                ("reason", Value::from("target already exists")),
                ("target", Value::from(target.display().to_string())),
            ]));
            continue;
        }
        if !dry_run {
            let resolved_target = ctx.resolve_write(&target.to_string_lossy())?;
            fs::rename(&abs, &resolved_target).map_err(|e| ToolError::io(format!("{}: {}", abs.display(), e)))?;
        }
        renames.push(obj(vec![
            ("from", Value::from(abs.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())),
            ("to", Value::from(new_name)),
            ("path", Value::from(rel)),
        ]));
    }
    let count = renames.len();
    Ok(obj(vec![
        ("dry_run", Value::Bool(dry_run)),
        ("count", Value::from(count)),
        ("renames", Value::Arr(renames)),
        ("skipped", Value::Arr(skipped)),
    ]))
}

fn t_split(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path_arg = req_str(args, "path")?;
    let src = ctx.resolve_read(path_arg)?;
    let data = ctx.read_bytes(&src)?;
    let parts = args.get_u64("parts").filter(|n| *n > 0);
    let max_bytes = args.get_u64("max_bytes").filter(|n| *n > 0);
    let lines_per_part = args.get_u64("lines_per_part").filter(|n| *n > 0);
    let prefix = opt_str(args, "output_prefix").map(|s| s.to_string()).unwrap_or_else(|| format!("{}.part", src.display()));
    let mut chunks: Vec<(Vec<u8>, Option<usize>)> = Vec::new();
    if let Some(lp) = lines_per_part {
        let text = String::from_utf8_lossy(&data);
        let lines: Vec<&str> = text.lines().collect();
        for chunk in lines.chunks(lp as usize) {
            let mut s = chunk.join("\n");
            s.push('\n');
            chunks.push((s.into_bytes(), Some(chunk.len())));
        }
    } else if let Some(mb) = max_bytes {
        for chunk in data.chunks(mb as usize) {
            chunks.push((chunk.to_vec(), None));
        }
    } else if let Some(p) = parts {
        let n = p.max(1) as usize;
        let chunk = ((data.len() + n - 1) / n).max(1);
        for chunk_data in data.chunks(chunk) {
            chunks.push((chunk_data.to_vec(), None));
        }
    } else {
        return Err(ToolError::invalid_param("parts", "specify parts, max_bytes or lines_per_part").with_hint("e.g. {\"path\":\"big.bin\",\"max_bytes\":1048576}"));
    }
    if chunks.is_empty() {
        return Ok(obj(vec![("count", Value::from(0)), ("parts", Value::Arr(Vec::new())), ("total_bytes", Value::from(0))]));
    }
    let width = if chunks.len() >= 1000 { 4 } else { 3 };
    let mut out_parts = Vec::new();
    let mut total = 0u64;
    for (i, (bytes, line_count)) in chunks.iter().enumerate() {
        let out_path = format!("{}.{:0width$}", prefix, i + 1, width = width);
        let resolved = ctx.resolve_write(&out_path)?;
        ctx.write_bytes(&resolved, bytes)?;
        total += bytes.len() as u64;
        let mut p = vec![
            ("path", Value::from(resolved.display().to_string())),
            ("bytes", Value::from(bytes.len())),
        ];
        if let Some(lc) = line_count {
            p.push(("lines", Value::from(*lc)));
        }
        out_parts.push(obj(p));
    }
    Ok(obj(vec![
        ("source", Value::from(src.display().to_string())),
        ("count", Value::from(out_parts.len())),
        ("total_bytes", Value::from(total)),
        ("parts", Value::Arr(out_parts)),
    ]))
}

fn t_merge(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let paths = req_arr(args, "paths")?;
    let output_arg = req_str(args, "output_path")?;
    if paths.is_empty() {
        return Err(ToolError::invalid_param("paths", "paths must not be empty"));
    }
    let mut data = Vec::new();
    let mut parts = 0usize;
    for p in paths {
        let s = p.as_str().ok_or_else(|| ToolError::invalid_param("paths", "paths must be an array of strings"))?;
        let resolved = ctx.resolve_read(s)?;
        let bytes = ctx.read_bytes(&resolved)?;
        data.extend_from_slice(&bytes);
        parts += 1;
    }
    let out = ctx.resolve_write(output_arg)?;
    ctx.write_bytes(&out, &data)?;
    Ok(obj(vec![
        ("output_path", Value::from(out.display().to_string())),
        ("parts", Value::from(parts)),
        ("bytes", Value::from(data.len())),
        ("sha256", Value::from(sha256_hex(&data))),
    ]))
}

fn t_temp(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let action = opt_str(args, "action").unwrap_or("create");
    match action {
        "create" => {
            let prefix = opt_str(args, "prefix").unwrap_or("tmp");
            let ext = opt_str(args, "extension").unwrap_or("");
            let path = ctx.temp_path(prefix, ext)?;
            let content = args.get("content").map(value_string).unwrap_or_default();
            ctx.write_bytes(&path, content.as_bytes())?;
            Ok(obj(vec![
                ("path", Value::from(path.display().to_string())),
                ("temp_dir", Value::from(ctx.temp_dir.display().to_string())),
                ("bytes", Value::from(content.len())),
            ]))
        }
        "list" => {
            let mut files = Vec::new();
            if let Ok(rd) = fs::read_dir(ctx.temp_dir) {
                for e in rd.flatten() {
                    files.push(Value::from(e.path().display().to_string()));
                }
            }
            Ok(obj(vec![
                ("temp_dir", Value::from(ctx.temp_dir.display().to_string())),
                ("files", Value::Arr(files.clone())),
                ("count", Value::from(files.len())),
            ]))
        }
        "cleanup" => {
            let removed = fs::read_dir(ctx.temp_dir).map(|rd| rd.count()).unwrap_or(0);
            if ctx.temp_dir.exists() {
                fs::remove_dir_all(ctx.temp_dir).map_err(|e| ToolError::io(e.to_string()))?;
            }
            Ok(obj(vec![
                ("temp_dir", Value::from(ctx.temp_dir.display().to_string())),
                ("removed", Value::from(removed)),
            ]))
        }
        other => Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use create, list or cleanup")),
    }
}

fn escape_regex_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for c in s.chars() {
        if "\\.^$|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn replace_literal_ci(text: &str, find: &str, replacement: &str) -> (String, usize) {
    if find.is_empty() {
        return (text.to_string(), 0);
    }
    let lower = text.to_lowercase();
    let find_lower = find.to_lowercase();
    if lower.len() != text.len() || find_lower.len() != find.len() {
        // Unicode case folding changed lengths: fall back to regex replacement.
        let pat = format!("(?i){}", escape_regex_literal(find));
        if let Ok(re) = Regex::new(&pat) {
            let out = re.replace(text, &replacement.replace('$', "$$"), None).unwrap_or_else(|_| text.to_string());
            return (out, 0);
        }
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut count = 0usize;
    let bytes = text.as_bytes();
    let flen = find.len();
    let mut i = 0usize;
    while i < bytes.len() {
        if i + flen <= bytes.len() && lower.as_bytes()[i..i + flen] == *find_lower.as_bytes() {
            out.push_str(replacement);
            i += flen;
            count += 1;
        } else {
            let Some(ch) = text[i..].chars().next() else { break };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    (out, count)
}

fn t_replace(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let pattern = req_str(args, "pattern")?;
    let replacement = req_str(args, "replacement")?;
    let use_regex = opt_bool(args, "regex", true);
    let ci = opt_bool(args, "case_insensitive", false);
    let dry_run = opt_bool(args, "dry_run", true);
    let backup = opt_bool(args, "backup", false);
    let glob = opt_str(args, "glob").filter(|g| !g.is_empty());
    let root = ctx.resolve_read(root_arg)?;
    let re = if use_regex {
        Some(Regex::new_with_flags(pattern, if ci { "i" } else { "" }).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?)
    } else {
        None
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if root.is_file() {
        let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        files.push((name, root.clone()));
    } else {
        let opts = WalkOpts { include_hidden: false, limit: 50_000, ..Default::default() };
        let mut entries = Vec::new();
        walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
        for (rel, abs, is_dir) in entries {
            if is_dir {
                continue;
            }
            if let Some(g) = glob {
                let base = rel.rsplit('/').next().unwrap_or(&rel);
                if !hocos_codecs::glob::glob_match(g, &rel) && !hocos_codecs::glob::glob_match(g, base) {
                    continue;
                }
            }
            files.push((rel, abs));
        }
    }
    let mut changed = Vec::new();
    let mut total_replacements = 0usize;
    for (rel, abs) in files {
        ctx.check_cancel()?;
        let md = match fs::metadata(&abs) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if md.len() > ctx.policy.max_input_bytes {
            continue;
        }
        let bytes = match fs::read(&abs) {
            Ok(b) => b,
            Err(_) => continue,
        };
        if bytes[..bytes.len().min(4096)].contains(&0) {
            continue; // binary
        }
        let text = String::from_utf8_lossy(&bytes);
        let (new_text, count) = match &re {
            Some(r) => match r.replace(&text, replacement, None) {
                Ok(out) => {
                    let c = if out != text { r.try_find_all(&text, None).map(|m| m.len()).unwrap_or(1) } else { 0 };
                    (out, c)
                }
                Err(e) => return Err(ToolError::invalid_param("replacement", e)),
            },
            None => {
                if ci {
                    replace_literal_ci(&text, pattern, replacement)
                } else if pattern.is_empty() {
                    (text.to_string(), 0)
                } else {
                    let c = text.matches(pattern).count();
                    (text.replace(pattern, replacement), c)
                }
            }
        };
        if new_text == text {
            continue;
        }
        total_replacements += count;
        if !dry_run {
            if backup {
                let bak = format!("{}.bak", abs.display());
                let bres = ctx.resolve_write(&bak)?;
                ctx.write_bytes(&bres, &bytes)?;
            }
            let write_path = if root.is_file() { abs.clone() } else { abs.clone() };
            ctx.write_bytes(&write_path, new_text.as_bytes())?;
        }
        changed.push(obj(vec![
            ("path", Value::from(rel)),
            ("replacements", Value::from(count)),
            ("bytes_before", Value::from(text.len())),
            ("bytes_after", Value::from(new_text.len())),
        ]));
    }
    let count = changed.len();
    Ok(obj(vec![
        ("dry_run", Value::Bool(dry_run)),
        ("changed_files", Value::from(count)),
        ("replacements", Value::from(total_replacements)),
        ("files", Value::Arr(changed)),
    ]))
}

fn encode_target(text: &str, to: &str) -> Result<Vec<u8>, ToolError> {
    match to.to_ascii_lowercase().replace(['_', '-'], "").as_str() {
        "utf8" => Ok(text.as_bytes().to_vec()),
        "ascii" => Ok(text.chars().map(|c| if c.is_ascii() { c as u8 } else { b'?' }).collect()),
        "latin1" | "iso88591" => {
            let mut out = Vec::with_capacity(text.len());
            for c in text.chars() {
                let u = c as u32;
                if u <= 255 {
                    out.push(u as u8);
                } else {
                    return Err(ToolError::invalid_param("to", format!("character '{}' cannot be represented in latin1", c)));
                }
            }
            Ok(out)
        }
        "win1252" | "cp1252" => {
            let mut out = Vec::with_capacity(text.len());
            for c in text.chars() {
                let u = c as u32;
                if u < 0x80 || (0xA0..=0xFF).contains(&u) {
                    out.push(u as u8);
                } else {
                    let b = match c {
                        '€' => 0x80, '‚' => 0x82, 'ƒ' => 0x83, '„' => 0x84, '…' => 0x85, '†' => 0x86, '‡' => 0x87,
                        'ˆ' => 0x88, '‰' => 0x89, 'Š' => 0x8A, '‹' => 0x8B, 'Œ' => 0x8C, 'Ž' => 0x8E, '‘' => 0x91,
                        '’' => 0x92, '“' => 0x93, '”' => 0x94, '•' => 0x95, '–' => 0x96, '—' => 0x97, '˜' => 0x98,
                        '™' => 0x99, 'š' => 0x9A, '›' => 0x9B, 'œ' => 0x9C, 'ž' => 0x9E, 'Ÿ' => 0x9F,
                        _ => return Err(ToolError::invalid_param("to", format!("character '{}' cannot be represented in win1252", c))),
                    };
                    out.push(b);
                }
            }
            Ok(out)
        }
        "utf16le" => {
            let mut out = vec![0xFF, 0xFE];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            Ok(out)
        }
        "utf16be" => {
            let mut out = vec![0xFE, 0xFF];
            for u in text.encode_utf16() {
                out.extend_from_slice(&u.to_be_bytes());
            }
            Ok(out)
        }
        other => Err(ToolError::invalid_param("to", format!("unsupported target encoding '{}'", other))
            .with_hint("supported: utf-8, latin1, win1252, utf-16le, utf-16be, ascii")),
    }
}

fn t_convert_encoding(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path_arg = req_str(args, "path")?;
    let from = opt_str(args, "from").unwrap_or("auto");
    let to = opt_str(args, "to").unwrap_or("utf-8");
    let resolved = ctx.resolve_read(path_arg)?;
    let bytes = ctx.read_bytes(&resolved)?;
    let text = text_with_encoding(&bytes, from)?;
    let encoded = encode_target(&text, to)?;
    if let Some(out) = args.get("output_path").and_then(|v| v.as_str()) {
        let dest = ctx.resolve_write(out)?;
        ctx.write_bytes(&dest, &encoded)?;
        return Ok(obj(vec![
            ("output_path", Value::from(dest.display().to_string())),
            ("from", Value::from(from)),
            ("to", Value::from(to)),
            ("bytes_in", Value::from(bytes.len())),
            ("bytes_out", Value::from(encoded.len())),
        ]));
    }
    let mut pairs = vec![
        ("from", Value::from(from)),
        ("to", Value::from(to)),
        ("bytes_in", Value::from(bytes.len())),
        ("bytes_out", Value::from(encoded.len())),
        ("sha256", Value::from(sha256_hex(&encoded))),
    ];
    if let Ok(s) = String::from_utf8(encoded.clone()) {
        pairs.push(("text", Value::from(s)));
    }
    pairs.push(("base64", Value::from(hocos_codecs::encode::base64_encode(&encoded))));
    Ok(obj(pairs))
}

// keep read_text_lossy referenced for future tools
#[allow(dead_code)]
fn _unused(p: &Path) -> String {
    read_text_lossy(p).unwrap_or_default()
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("files.diff", "files", "Diff two text files (unified diff + statistics)")
            .param(Param::string("path_a", "first file"))
            .param(Param::string("path_b", "second file"))
            .param(Param::integer("context", "context lines around changes").default(3).min(0.0).max(50.0))
            .param(Param::boolean("include_ops", "include the full list of diff operations").default(false))
            .permission(Permission::Read)
            .keywords(&["diff", "compare files", "changes", "unified"])
            .returns("{different, additions, deletions, similarity, unified, ops?}")
            .handler(t_diff),
        Tool::new("files.hash", "files", "Hash a file (md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64)")
            .param(Param::string("path", "file path"))
            .param(Param::string("algorithm", "hash algorithm").values(&["md5", "sha1", "sha256", "sha512", "crc32", "fnv1a", "fnv1a64"]).default("sha256"))
            .permission(Permission::Read)
            .keywords(&["hash", "checksum", "sha256", "md5", "digest"])
            .returns("{path, algorithm, hash, bytes}")
            .handler(t_hash),
        Tool::new("files.duplicates", "files", "Find duplicate files by size and SHA-256")
            .param(Param::string("path", "directory to scan").default("."))
            .param(Param::integer("min_size", "ignore files smaller than this").default(1).min(0.0))
            .param(Param::boolean("hidden", "include hidden files").default(false))
            .permission(Permission::Read)
            .keywords(&["duplicates", "duplicate files", "same content", "cleanup"])
            .returns("{scanned_files, duplicate_groups, wasted_bytes, groups:[{size, sha256, files}]}")
            .handler(t_duplicates),
        Tool::new("files.empty", "files", "Find empty files and empty directories")
            .param(Param::string("path", "directory to scan").default("."))
            .permission(Permission::Read)
            .keywords(&["empty", "zero bytes", "empty directories"])
            .returns("{root, count, files, dirs}")
            .handler(t_empty),
        Tool::new("files.tree", "files", "Show a directory tree as JSON and rendered text")
            .param(Param::string("path", "root directory").default("."))
            .param(Param::integer("depth", "maximum depth").default(3).min(1.0).max(50.0))
            .param(Param::integer("limit", "maximum nodes").default(500).min(1.0).max(20000.0))
            .param(Param::boolean("sizes", "compute directory sizes (slower)").default(false))
            .permission(Permission::Read)
            .keywords(&["tree", "directory tree", "structure", "folders"])
            .returns("{root, nodes, truncated, tree, rendered}")
            .handler(t_tree),
        Tool::new("files.size", "files", "Calculate file or directory sizes")
            .param(Param::string("path", "file or directory").default("."))
            .permission(Permission::Read)
            .keywords(&["size", "du", "disk usage", "bytes"])
            .returns("{path, files, dirs, bytes, human, largest}")
            .handler(t_size),
        Tool::new("files.watch", "files", "Watch a path for filesystem changes (polling, bounded by duration_ms)")
            .param(Param::string("path", "file or directory to watch").default("."))
            .param(Param::integer("duration_ms", "how long to watch").default(1000).min(50.0).max(600000.0))
            .param(Param::integer("poll_interval_ms", "polling interval").default(200).min(20.0).max(10000.0))
            .param(Param::boolean("stop_on_change", "return as soon as a change is detected").default(true))
            .param(Param::boolean("hidden", "include hidden files").default(false))
            .permission(Permission::Read)
            .keywords(&["watch", "changes", "filesystem", "monitor", "poll"])
            .returns("{path, changed, added, removed, modified, polls, elapsed_ms}")
            .handler(t_watch),
        Tool::new("files.rename_batch", "files", "Rename files in a directory using a regex substitution (dry-run by default)")
            .param(Param::string("path", "directory containing the files").default("."))
            .param(Param::string("pattern", "regex matched against each file name"))
            .param(Param::string("replacement", "replacement using $1, $2, ... for groups"))
            .param(Param::boolean("dry_run", "preview only; set false to actually rename").default(true))
            .param(Param::boolean("recursive", "include subdirectories").default(false))
            .permission(Permission::Destructive)
            .keywords(&["rename", "batch rename", "bulk rename", "regex"])
            .returns("{dry_run, count, renames:[{from, to, path}], skipped}")
            .handler(t_rename_batch),
        Tool::new("files.split", "files", "Split a file into parts by byte size, line count, or number of parts")
            .param(Param::string("path", "file to split"))
            .param(Param::string("output_prefix", "prefix for part files (default: <path>.part)").optional())
            .param(Param::integer("max_bytes", "maximum bytes per part").optional().min(1.0))
            .param(Param::integer("lines_per_part", "lines per part (text mode)").optional().min(1.0))
            .param(Param::integer("parts", "number of roughly equal parts").optional().min(1.0))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["split", "chunks", "parts", "divide file"])
            .returns("{source, count, total_bytes, parts:[{path, bytes}]}")
            .handler(t_split),
        Tool::new("files.merge", "files", "Concatenate files into one output file")
            .param(Param::array("paths", "array of file paths in order"))
            .param(Param::string("output_path", "destination file"))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["merge", "concatenate", "join files", "combine"])
            .returns("{output_path, parts, bytes, sha256}")
            .handler(t_merge),
        Tool::new("files.temp", "files", "Create, list or clean up safe temporary files")
            .param(Param::string("action", "create, list or cleanup").values(&["create", "list", "cleanup"]).default("create"))
            .param(Param::string("prefix", "file name prefix").default("tmp"))
            .param(Param::string("extension", "file extension").default(""))
            .param(Param::string("content", "initial file content").optional())
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["temp", "temporary", "scratch", "tmp"])
            .returns("{path, temp_dir, bytes} or {temp_dir, files}")
            .handler(t_temp),
        Tool::new("files.replace", "files", "Search and replace across files (regex or literal; dry-run by default)")
            .param(Param::string("path", "directory or file to modify").default("."))
            .param(Param::string("pattern", "regex (default) or literal text to find"))
            .param(Param::string("replacement", "replacement text ($1, $2 for regex groups)"))
            .param(Param::boolean("regex", "treat pattern as a regular expression").default(true))
            .param(Param::boolean("case_insensitive", "case-insensitive matching").default(false))
            .param(Param::string("glob", "only process files matching this glob").optional())
            .param(Param::boolean("dry_run", "preview only; set false to write changes").default(true))
            .param(Param::boolean("backup", "keep a .bak copy of modified files").default(false))
            .permission(Permission::Destructive)
            .keywords(&["replace", "search and replace", "refactor", "bulk edit"])
            .returns("{dry_run, changed_files, replacements, files:[{path, replacements}]}")
            .handler(t_replace),
        Tool::new("files.convert_encoding", "files", "Convert a text file between UTF-8, Latin-1, Windows-1252, UTF-16 and ASCII")
            .param(Param::string("path", "input file"))
            .param(Param::string("from", "source encoding (auto detects BOMs)").default("auto"))
            .param(Param::string("to", "target encoding").values(&["utf-8", "latin1", "win1252", "utf-16le", "utf-16be", "ascii"]).default("utf-8"))
            .param(Param::string("output_path", "write result to this file (otherwise return text/base64)").optional())
            .permission(Permission::Read)
            .keywords(&["encoding", "charset", "utf-8", "latin1", "convert encoding"])
            .returns("{from, to, bytes_in, bytes_out, text|output_path, base64}")
            .handler(t_convert_encoding),
    ]
}
