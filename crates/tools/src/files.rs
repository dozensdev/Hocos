//! Core file tools: read/write/create/delete/copy/move/rename/mkdir, find,
//! grep, type detection and stat.

use crate::common::*;
use hocos_codecs::encode::base64_decode;
use hocos_codecs::regex::Regex;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Permission, Param, Tool, ToolError};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) struct WalkOpts {
    pub recursive: bool,
    pub include_hidden: bool,
    pub max_depth: usize, // 0 = unlimited
    pub include_dirs: bool,
    pub limit: usize,
}

impl Default for WalkOpts {
    fn default() -> Self {
        WalkOpts { recursive: true, include_hidden: false, max_depth: 0, include_dirs: false, limit: 100_000 }
    }
}

/// Walk a directory returning (relative path with '/', absolute path, is_dir),
/// sorted by name at each level. Does not follow symlinks into directories.
pub(crate) fn walk_paths(
    ctx: &Ctx,
    root: &Path,
    rel: &str,
    depth: usize,
    opts: &WalkOpts,
    out: &mut Vec<(String, PathBuf, bool)>,
) -> Result<(), ToolError> {
    ctx.check_cancel()?;
    if out.len() >= opts.limit {
        return Ok(());
    }
    let rd = match fs::read_dir(root) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };
    let mut entries: Vec<(String, PathBuf, bool, bool)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !opts.include_hidden && name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        let ft = match entry.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        let is_symlink = ft.is_symlink();
        let is_dir = ft.is_dir();
        entries.push((name, p, is_dir, is_symlink));
    }
    entries.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    for (name, p, is_dir, is_symlink) in entries {
        if out.len() >= opts.limit {
            break;
        }
        let child_rel = if rel.is_empty() { name.clone() } else { format!("{}/{}", rel, name) };
        if is_dir {
            if opts.include_dirs {
                out.push((child_rel.clone(), p.clone(), true));
            }
            if opts.recursive && !is_symlink && (opts.max_depth == 0 || depth + 1 < opts.max_depth) {
                walk_paths(ctx, &p, &child_rel, depth + 1, opts, out)?;
            }
        } else {
            out.push((child_rel, p, false));
        }
    }
    Ok(())
}

pub(crate) fn read_text_lossy(path: &Path) -> Result<String, ToolError> {
    let bytes = fs::read(path).map_err(|e| ToolError::io(format!("{}: {}", path.display(), e)))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_binary(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8192)].contains(&0)
}

// ---------------------------------------------------------------------------
// handlers
// ---------------------------------------------------------------------------

fn t_read(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let resolved = ctx.resolve_read(path)?;
    let bytes = ctx.read_bytes(&resolved)?;
    let encoding = opt_str(args, "encoding").unwrap_or("auto");
    let text = text_with_encoding(&bytes, encoding)?;
    let total_lines = text.lines().count() + usize::from(text.ends_with('\n') && !text.is_empty());
    let all_lines: Vec<&str> = text.split('\n').collect();
    let all_lines: Vec<&str> = if text.ends_with('\n') { all_lines[..all_lines.len() - 1].to_vec() } else { all_lines };
    let offset = opt_usize(args, "offset", 1).max(1);
    let limit = opt_usize(args, "limit", 0);
    let (content, returned, truncated) = if offset > 1 || limit > 0 {
        let start = (offset - 1).min(all_lines.len());
        let end = if limit > 0 { (start + limit).min(all_lines.len()) } else { all_lines.len() };
        let slice = &all_lines[start..end];
        let mut s = slice.join("\n");
        if end == all_lines.len() && text.ends_with('\n') && !slice.is_empty() {
            s.push('\n');
        }
        (s, slice.len(), end < all_lines.len())
    } else {
        (text.clone(), all_lines.len(), false)
    };
    Ok(obj(vec![
        ("path", Value::from(resolved.display().to_string())),
        ("content", Value::from(content)),
        ("bytes", Value::from(bytes.len())),
        ("lines", Value::from(total_lines)),
        ("lines_returned", Value::from(returned)),
        ("offset", Value::from(offset)),
        ("truncated", Value::Bool(truncated)),
        ("encoding", Value::from(encoding)),
    ]))
}

fn t_write(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let content = args.get("content").map(value_string).unwrap_or_default();
    let append = opt_bool(args, "append", false);
    let resolved = ctx.resolve_write(path)?;
    let bytes_written;
    if append {
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent).map_err(|e| ToolError::io(format!("{}: {}", parent.display(), e)))?;
        }
        use std::io::Write;
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&resolved).map_err(|e| ToolError::io(format!("{}: {}", resolved.display(), e)))?;
        f.write_all(content.as_bytes()).map_err(|e| ToolError::io(e.to_string()))?;
        bytes_written = content.len();
    } else {
        ctx.write_bytes(&resolved, content.as_bytes())?;
        bytes_written = content.len();
    }
    Ok(obj(vec![
        ("path", Value::from(resolved.display().to_string())),
        ("bytes_written", Value::from(bytes_written)),
        ("appended", Value::Bool(append)),
    ]))
}

fn t_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let content = args.get("content").map(value_string).unwrap_or_default();
    let resolved = ctx.resolve_write(path)?;
    if resolved.exists() {
        return Err(ToolError::conflict(format!("'{}' already exists", resolved.display()))
            .with_hint("use files.write to overwrite an existing file"));
    }
    ctx.write_bytes(&resolved, content.as_bytes())?;
    Ok(obj(vec![
        ("path", Value::from(resolved.display().to_string())),
        ("created", Value::Bool(true)),
        ("bytes", Value::from(content.len())),
    ]))
}

fn t_delete(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let recursive = opt_bool(args, "recursive", false);
    let dry_run = opt_bool(args, "dry_run", false);
    let resolved = ctx.resolve_write(path)?;
    if ctx.policy.roots.iter().any(|r| *r == resolved) || resolved == ctx.policy.base {
        return Err(ToolError::permission_denied("refusing to delete a sandbox root directory"));
    }
    let md = fs::symlink_metadata(&resolved).map_err(|e| ToolError::not_found(format!("'{}' does not exist: {}", resolved.display(), e)))?;
    let kind = if md.is_dir() { "directory" } else { "file" };
    if md.is_dir() && !recursive {
        let non_empty = fs::read_dir(&resolved).map(|mut d| d.next().is_some()).unwrap_or(false);
        if non_empty {
            return Err(ToolError::conflict(format!("'{}' is a non-empty directory", resolved.display()))
                .with_param("recursive")
                .with_hint("pass recursive=true to delete it with all its contents"));
        }
    }
    if dry_run {
        return Ok(obj(vec![
            ("path", Value::from(resolved.display().to_string())),
            ("kind", Value::from(kind)),
            ("dry_run", Value::Bool(true)),
            ("would_delete", Value::Bool(true)),
        ]));
    }
    if md.is_dir() {
        fs::remove_dir_all(&resolved).map_err(|e| ToolError::io(format!("{}: {}", resolved.display(), e)))?;
    } else {
        fs::remove_file(&resolved).map_err(|e| ToolError::io(format!("{}: {}", resolved.display(), e)))?;
    }
    Ok(obj(vec![
        ("path", Value::from(resolved.display().to_string())),
        ("kind", Value::from(kind)),
        ("deleted", Value::Bool(true)),
    ]))
}

fn copy_dir_recursive(ctx: &Ctx, src: &Path, dst: &Path, overwrite: bool, counter: &mut (usize, u64)) -> Result<(), ToolError> {
    ctx.check_cancel()?;
    fs::create_dir_all(dst).map_err(|e| ToolError::io(format!("{}: {}", dst.display(), e)))?;
    let mut entries: Vec<_> = fs::read_dir(src).map_err(|e| ToolError::io(format!("{}: {}", src.display(), e)))?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let ft = e.file_type().map_err(|er| ToolError::io(er.to_string()))?;
        let sp = e.path();
        let dp = dst.join(e.file_name());
        if ft.is_dir() {
            copy_dir_recursive(ctx, &sp, &dp, overwrite, counter)?;
        } else if ft.is_file() {
            if dp.exists() && !overwrite {
                return Err(ToolError::conflict(format!("'{}' already exists", dp.display())).with_hint("pass overwrite=true"));
            }
            let n = fs::copy(&sp, &dp).map_err(|er| ToolError::io(format!("{}: {}", sp.display(), er)))?;
            counter.0 += 1;
            counter.1 += n;
        }
    }
    Ok(())
}

fn t_copy(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let src_arg = req_str(args, "source")?;
    let dst_arg = req_str(args, "dest")?;
    let overwrite = opt_bool(args, "overwrite", false);
    let src = ctx.resolve_read(src_arg)?;
    let md = fs::metadata(&src).map_err(|e| ToolError::not_found(format!("'{}': {}", src.display(), e)))?;
    let mut dst = ctx.resolve_write(dst_arg)?;
    if md.is_dir() {
        if dst.is_file() {
            return Err(ToolError::conflict(format!("destination '{}' is an existing file", dst.display())));
        }
        let dest_existed = dst.exists();
        fs::create_dir_all(&dst).map_err(|e| ToolError::io(format!("{}: {}", dst.display(), e)))?;
        let mut counter = (0usize, 0u64);
        copy_dir_recursive(ctx, &src, &dst, overwrite, &mut counter)?;
        return Ok(obj(vec![
            ("source", Value::from(src.display().to_string())),
            ("dest", Value::from(dst.display().to_string())),
            ("kind", Value::from("directory")),
            ("files", Value::from(counter.0)),
            ("bytes", Value::from(counter.1)),
            ("dest_existed", Value::Bool(dest_existed)),
        ]));
    }
    if md.is_file() {
        if dst.is_dir() {
            let name = src.file_name().unwrap_or_default();
            dst = dst.join(name);
        }
        if dst.exists() && !overwrite {
            return Err(ToolError::conflict(format!("'{}' already exists", dst.display())).with_hint("pass overwrite=true"));
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| ToolError::io(format!("{}: {}", parent.display(), e)))?;
        }
        let n = fs::copy(&src, &dst).map_err(|e| ToolError::io(format!("{}: {}", src.display(), e)))?;
        return Ok(obj(vec![
            ("source", Value::from(src.display().to_string())),
            ("dest", Value::from(dst.display().to_string())),
            ("kind", Value::from("file")),
            ("bytes", Value::from(n)),
        ]));
    }
    Err(ToolError::invalid(format!("'{}' is neither a regular file nor a directory", src.display())))
}

fn move_path(ctx: &Ctx, src: &Path, dst: &Path) -> Result<(), ToolError> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            let md = fs::symlink_metadata(src).map_err(|e| ToolError::io(e.to_string()))?;
            if md.is_dir() {
                let mut c = (0usize, 0u64);
                copy_dir_recursive(ctx, src, dst, true, &mut c)?;
                fs::remove_dir_all(src).map_err(|e| ToolError::io(e.to_string()))?;
            } else {
                fs::copy(src, dst).map_err(|e| ToolError::io(e.to_string()))?;
                fs::remove_file(src).map_err(|e| ToolError::io(e.to_string()))?;
            }
            Ok(())
        }
    }
}

fn t_move(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let src_arg = req_str(args, "source")?;
    let dst_arg = req_str(args, "dest")?;
    let overwrite = opt_bool(args, "overwrite", false);
    let src = ctx.resolve_read(src_arg)?;
    if !src.exists() {
        return Err(ToolError::not_found(format!("'{}' does not exist", src.display())));
    }
    let mut dst = ctx.resolve_write(dst_arg)?;
    if dst.is_dir() {
        let name = src.file_name().ok_or_else(|| ToolError::invalid("source has no file name"))?;
        dst = dst.join(name);
    }
    if dst.exists() {
        if !overwrite {
            return Err(ToolError::conflict(format!("'{}' already exists", dst.display())).with_hint("pass overwrite=true"));
        }
        if dst.is_dir() {
            return Err(ToolError::conflict(format!("cannot overwrite directory '{}'", dst.display())));
        }
        fs::remove_file(&dst).map_err(|e| ToolError::io(e.to_string()))?;
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| ToolError::io(format!("{}: {}", parent.display(), e)))?;
    }
    move_path(ctx, &src, &dst)?;
    Ok(obj(vec![
        ("source", Value::from(src.display().to_string())),
        ("dest", Value::from(dst.display().to_string())),
        ("moved", Value::Bool(true)),
    ]))
}

fn t_rename(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let new_name = req_str(args, "new_name")?;
    if new_name.is_empty() || new_name.contains(['/', '\\']) || new_name == "." || new_name == ".." || new_name.contains('\0') {
        return Err(ToolError::invalid_param("new_name", "new_name must be a plain file name (no path separators)"));
    }
    let src = ctx.resolve_read(path)?;
    if !src.exists() {
        return Err(ToolError::not_found(format!("'{}' does not exist", src.display())));
    }
    let parent = src.parent().ok_or_else(|| ToolError::invalid("cannot rename a root path"))?;
    let dst = ctx.resolve_write(&parent.join(new_name).to_string_lossy())?;
    if dst.exists() {
        return Err(ToolError::conflict(format!("'{}' already exists", dst.display())));
    }
    fs::rename(&src, &dst).map_err(|e| ToolError::io(e.to_string()))?;
    Ok(obj(vec![
        ("path", Value::from(src.display().to_string())),
        ("new_path", Value::from(dst.display().to_string())),
    ]))
}

fn t_mkdir(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let recursive = opt_bool(args, "recursive", true);
    let resolved = ctx.resolve_write(path)?;
    if resolved.is_dir() {
        return Ok(obj(vec![
            ("path", Value::from(resolved.display().to_string())),
            ("created", Value::Bool(false)),
            ("existed", Value::Bool(true)),
        ]));
    }
    if resolved.is_file() {
        return Err(ToolError::conflict(format!("'{}' exists and is a file", resolved.display())));
    }
    if recursive {
        fs::create_dir_all(&resolved).map_err(|e| ToolError::io(format!("{}: {}", resolved.display(), e)))?;
    } else {
        fs::create_dir(&resolved).map_err(|e| ToolError::io(format!("{}: {}", resolved.display(), e)))?;
    }
    Ok(obj(vec![
        ("path", Value::from(resolved.display().to_string())),
        ("created", Value::Bool(true)),
    ]))
}

fn t_find(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let pattern = opt_str(args, "pattern").unwrap_or("*");
    let ci = opt_bool(args, "case_insensitive", false);
    let kind = opt_str(args, "type").unwrap_or("any");
    let limit = opt_usize(args, "limit", 1000).clamp(1, 100_000);
    let max_depth = opt_usize(args, "max_depth", 20);
    let hidden = opt_bool(args, "hidden", false);
    let root = ctx.resolve_read(root_arg)?;
    if !root.is_dir() {
        return Err(ToolError::invalid_param("path", format!("'{}' is not a directory", root.display())));
    }
    let opts = WalkOpts {
        recursive: max_depth != 1,
        include_hidden: hidden,
        max_depth,
        include_dirs: kind == "any" || kind == "dir",
        limit: limit + 1,
    };
    let mut entries = Vec::new();
    walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
    let pat = if ci { pattern.to_lowercase() } else { pattern.to_string() };
    let use_basename = !pattern.contains('/');
    let mut matches = Vec::new();
    let mut truncated = false;
    for (rel, abs, is_dir) in entries {
        if kind == "file" && is_dir || kind == "dir" && !is_dir {
            continue;
        }
        let subject = if use_basename { rel.rsplit('/').next().unwrap_or(&rel).to_string() } else { rel.clone() };
        let subject = if ci { subject.to_lowercase() } else { subject };
        if !hocos_codecs::glob::glob_match(&pat, &subject) {
            continue;
        }
        if matches.len() >= limit {
            truncated = true;
            break;
        }
        let size = if is_dir { 0 } else { fs::metadata(&abs).map(|m| m.len()).unwrap_or(0) };
        let mut pairs = vec![
            ("path", Value::from(rel)),
            ("type", Value::from(if is_dir { "dir" } else { "file" })),
        ];
        if !is_dir {
            pairs.push(("size", Value::from(size)));
        }
        matches.push(obj(pairs));
    }
    let count = matches.len();
    Ok(obj(vec![
        ("root", Value::from(root.display().to_string())),
        ("pattern", Value::from(pattern)),
        ("count", Value::from(count)),
        ("matches", Value::Arr(matches)),
        ("truncated", Value::Bool(truncated)),
    ]))
}

fn t_grep(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let pattern = req_str(args, "pattern")?;
    let target = opt_str(args, "path").unwrap_or(".");
    let use_regex = opt_bool(args, "regex", true);
    let ci = opt_bool(args, "case_insensitive", false);
    let glob = opt_str(args, "glob").filter(|g| !g.is_empty());
    let max_results = opt_usize(args, "max_results", 200).clamp(1, 10_000);
    let target_path = ctx.resolve_read(target)?;
    let re = if use_regex {
        let flags = if ci { "i" } else { "" };
        Some(Regex::new_with_flags(pattern, flags).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?)
    } else {
        None
    };
    let pat_lower = pattern.to_lowercase();
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if target_path.is_file() {
        let name = target_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        files.push((name, target_path.clone()));
    } else {
        let opts = WalkOpts { recursive: true, include_hidden: false, max_depth: 0, include_dirs: false, limit: 50_000 };
        let mut entries = Vec::new();
        walk_paths(ctx, &target_path, "", 0, &opts, &mut entries)?;
        for (rel, abs, _) in entries {
            if let Some(g) = glob {
                let base = rel.rsplit('/').next().unwrap_or(&rel);
                if !hocos_codecs::glob::glob_match(g, &rel) && !hocos_codecs::glob::glob_match(g, base) {
                    continue;
                }
            }
            files.push((rel, abs));
        }
    }
    let mut matches: Vec<Value> = Vec::new();
    let mut scanned = 0usize;
    let mut truncated = false;
    'files: for (rel, abs) in files {
        ctx.check_cancel()?;
        let md = match fs::metadata(&abs) {
            Ok(m) => m,
            Err(_) => continue,
        };
        if md.len() > ctx.policy.max_input_bytes || md.len() > 32 * 1024 * 1024 {
            continue;
        }
        let bytes = match fs::read(&abs) {
            Ok(b) => b,
            Err(_) => continue,
        };
        if is_binary(&bytes) {
            continue;
        }
        scanned += 1;
        let text = String::from_utf8_lossy(&bytes);
        for (i, line) in text.lines().enumerate() {
            let hit = match &re {
                Some(r) => r.try_find(line).map(|m| m.is_some()).unwrap_or(false),
                None => {
                    if ci {
                        line.to_lowercase().contains(&pat_lower)
                    } else {
                        line.contains(pattern)
                    }
                }
            };
            if hit {
                if matches.len() >= max_results {
                    truncated = true;
                    break 'files;
                }
                let shown: String = line.chars().take(500).collect();
                matches.push(obj(vec![
                    ("path", Value::from(rel.as_str())),
                    ("line", Value::from(i + 1)),
                    ("text", Value::from(shown)),
                ]));
            }
        }
    }
    let count = matches.len();
    Ok(obj(vec![
        ("pattern", Value::from(pattern)),
        ("files_scanned", Value::from(scanned)),
        ("count", Value::from(count)),
        ("matches", Value::Arr(matches)),
        ("truncated", Value::Bool(truncated)),
    ]))
}

pub(crate) fn detect_type(data: &[u8], path_ext: Option<&str>) -> (&'static str, &'static str, &'static str, &'static str) {
    // (format, mime, category, by)
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return ("png", "image/png", "image", "magic");
    }
    if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ("jpeg", "image/jpeg", "image", "magic");
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return ("gif", "image/gif", "image", "magic");
    }
    if data.starts_with(b"BM") && data.len() > 14 {
        return ("bmp", "image/bmp", "image", "magic");
    }
    if data.len() > 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return ("webp", "image/webp", "image", "magic");
    }
    if data.len() > 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WAVE" {
        return ("wav", "audio/wav", "audio", "magic");
    }
    if data.starts_with(b"%PDF-") {
        return ("pdf", "application/pdf", "document", "magic");
    }
    if data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06") {
        if let Some(kind) = hocos_codecs::office::is_zip_office(data) {
            let mime = match kind {
                "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                _ => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
            };
            return (kind, mime, "document", "magic");
        }
        return ("zip", "application/zip", "archive", "magic");
    }
    if data.starts_with(&[0x1F, 0x8B]) {
        return ("gzip", "application/gzip", "archive", "magic");
    }
    if data.len() > 262 && &data[257..262] == b"ustar" {
        return ("tar", "application/x-tar", "archive", "magic");
    }
    if data.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return ("7z", "application/x-7z-compressed", "archive", "magic");
    }
    if data.starts_with(b"fLaC") {
        return ("flac", "audio/flac", "audio", "magic");
    }
    if data.starts_with(b"OggS") {
        return ("ogg", "audio/ogg", "audio", "magic");
    }
    if data.starts_with(b"ID3") || (data.len() > 2 && data[0] == 0xFF && (data[1] & 0xE0) == 0xE0) {
        return ("mp3", "audio/mpeg", "audio", "magic");
    }
    if data.len() > 12 && &data[4..8] == b"ftyp" {
        return ("mp4", "video/mp4", "video", "magic");
    }
    if data.starts_with(b"\x7fELF") {
        return ("elf", "application/x-executable", "executable", "magic");
    }
    if data.starts_with(b"MZ") {
        return ("pe", "application/vnd.microsoft.portable-executable", "executable", "magic");
    }
    if data.starts_with(b"SQLite format 3\0") {
        return ("sqlite", "application/vnd.sqlite3", "database", "magic");
    }
    if data.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return ("zstd", "application/zstd", "archive", "magic");
    }
    // Textual sniffing
    if !is_binary(data) {
        let text = String::from_utf8_lossy(&data[..data.len().min(4096)]);
        let trimmed = text.trim_start();
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("<!doctype html") || lower.starts_with("<html") || (lower.starts_with('<') && (lower.contains("<body") || lower.contains("<head") || lower.contains("<div") || lower.contains("<script"))) {
            return ("html", "text/html", "text", "content");
        }
        if trimmed.starts_with("<?xml") || (trimmed.starts_with('<') && !trimmed.starts_with("<html")) {
            if lower.contains("<svg") {
                return ("svg", "image/svg+xml", "image", "content");
            }
            if lower.contains("<rss") || lower.contains("<feed") {
                return ("xml", "application/rss+xml", "text", "content");
            }
            return ("xml", "application/xml", "text", "content");
        }
        if trimmed.starts_with("---") && path_ext == Some("yaml") {
            return ("yaml", "application/yaml", "text", "content");
        }
        if ((trimmed.starts_with('{') || trimmed.starts_with('[')) && hocos_core::json::parse(&text).is_ok()) || hocos_core::json::parse(&text).is_ok() {
            return ("json", "application/json", "text", "content");
        }
        if let Some(ext) = path_ext {
            let by_ext = match ext {
                "md" | "markdown" => Some(("markdown", "text/markdown", "text")),
                "csv" => Some(("csv", "text/csv", "text")),
                "tsv" => Some(("tsv", "text/tab-separated-values", "text")),
                "yaml" | "yml" => Some(("yaml", "application/yaml", "text")),
                "toml" => Some(("toml", "application/toml", "text")),
                "ini" | "cfg" | "conf" => Some(("ini", "text/plain", "text")),
                "txt" | "log" => Some(("text", "text/plain", "text")),
                "json5" => Some(("json5", "application/json5", "text")),
                "jsonl" | "ndjson" => Some(("jsonl", "application/x-ndjson", "text")),
                "rs" => Some(("rust", "text/x-rust", "text")),
                "py" => Some(("python", "text/x-python", "text")),
                "js" | "mjs" | "cjs" => Some(("javascript", "text/javascript", "text")),
                "ts" => Some(("typescript", "text/typescript", "text")),
                "css" => Some(("css", "text/css", "text")),
                "sh" | "bash" => Some(("shell", "text/x-shellscript", "text")),
                "sql" => Some(("sql", "application/sql", "text")),
                _ => None,
            };
            if let Some((f, m, c)) = by_ext {
                return (f, m, c, "extension");
            }
        }
        return ("text", "text/plain", "text", "content");
    }
    if let Some(ext) = path_ext {
        let by_ext = match ext {
            "jpg" | "jpeg" => Some(("jpeg", "image/jpeg", "image")),
            "wasm" => Some(("wasm", "application/wasm", "executable")),
            _ => None,
        };
        if let Some((f, m, c)) = by_ext {
            return (f, m, c, "extension");
        }
    }
    ("binary", "application/octet-stream", "binary", "magic")
}

fn t_type(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let mut path_ext: Option<String> = None;
    let data: Vec<u8> = if let Some(p) = args.get("path").and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_read(p)?;
        path_ext = resolved.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
        let md = fs::metadata(&resolved).map_err(|e| ToolError::not_found(format!("'{}': {}", resolved.display(), e)))?;
        // Read only a prefix (4 KiB) plus full file for small files; enough for magic
        // except TAR (needs 265 bytes) and office (ZIP scan up to 8 KiB).
        let f = fs::File::open(&resolved).map_err(|e| ToolError::io(e.to_string()))?;
        use std::io::Read;
        let mut buf = Vec::with_capacity(8192);
        f.take(64 * 1024).read_to_end(&mut buf).map_err(|e| ToolError::io(e.to_string()))?;
        let _ = md;
        buf
    } else if let Some(b64) = args.get("input_base64").and_then(|v| v.as_str()) {
        base64_decode(b64).map_err(|e| ToolError::invalid_param("input_base64", e))?
    } else if let Some(s) = args.get("input").and_then(|v| v.as_str()) {
        s.as_bytes().to_vec()
    } else {
        return Err(ToolError::invalid_param("path", "provide path, input_base64 or input"));
    };
    let (format, mime, category, by) = detect_type(&data, path_ext.as_deref());
    Ok(obj(vec![
        ("format", Value::from(format)),
        ("mime", Value::from(mime)),
        ("category", Value::from(category)),
        ("detected_by", Value::from(by)),
        ("extension", path_ext.clone().map(Value::from).unwrap_or(Value::Null)),
        ("bytes_checked", Value::from(data.len())),
    ]))
}

fn t_stat(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let path = req_str(args, "path")?;
    let resolved = ctx.resolve_read(path)?;
    let md = fs::symlink_metadata(&resolved).map_err(|e| ToolError::not_found(format!("'{}': {}", resolved.display(), e)))?;
    let kind = if md.file_type().is_symlink() {
        "symlink"
    } else if md.is_dir() {
        "directory"
    } else if md.is_file() {
        "file"
    } else {
        "other"
    };
    let ms = |t: std::io::Result<std::time::SystemTime>| t.ok().and_then(|x| x.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).map(Value::from).unwrap_or(Value::Null);
    let mut pairs = vec![
        ("path", Value::from(resolved.display().to_string())),
        ("kind", Value::from(kind)),
        ("size", Value::from(md.len())),
        ("readonly", Value::Bool(md.permissions().readonly())),
        ("modified_ms", ms(md.modified())),
        ("accessed_ms", ms(md.accessed())),
        ("created_ms", ms(md.created())),
    ];
    if let Some(ext) = resolved.extension().and_then(|e| e.to_str()) {
        pairs.push(("extension", Value::from(ext.to_ascii_lowercase())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        pairs.push(("mode_octal", Value::from(format!("{:04o}", md.permissions().mode() & 0o7777))));
    }
    Ok(obj(pairs))
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("files.read", "files", "Read a text file with optional line range")
            .description("Reads a file as text (UTF-8 by default; encoding='auto' detects BOMs, 'latin1'/'win1252' supported). Use offset (1-based line) and limit to page through large files.")
            .param(Param::string("path", "file path inside the sandbox"))
            .param(Param::integer("offset", "first line to return (1-based)").optional().min(1.0))
            .param(Param::integer("limit", "maximum number of lines to return (0 = all)").optional().min(0.0))
            .param(Param::string("encoding", "auto, utf-8, latin1, win1252, utf-16le, utf-16be, ascii").default("auto"))
            .permission(Permission::Read)
            .keywords(&["read", "file", "text", "cat", "open", "view"])
            .returns("{path, content, bytes, lines, lines_returned, offset, truncated}")
            .handler(t_read),
        Tool::new("files.write", "files", "Write text to a file (create or overwrite; append optional)")
            .param(Param::string("path", "file path"))
            .param(Param::string("content", "text content to write"))
            .param(Param::boolean("append", "append instead of overwriting").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["write", "save", "file", "output", "append"])
            .returns("{path, bytes_written, appended}")
            .handler(t_write),
        Tool::new("files.create", "files", "Create a new file, failing if it already exists")
            .param(Param::string("path", "file path"))
            .param(Param::string("content", "initial content").optional())
            .permission(Permission::Write)
            .keywords(&["create", "new file", "touch"])
            .returns("{path, created, bytes}")
            .handler(t_create),
        Tool::new("files.delete", "files", "Delete a file or directory (recursive optional; requires confirmation)")
            .param(Param::string("path", "file or directory to delete"))
            .param(Param::boolean("recursive", "delete directories recursively").default(false))
            .param(Param::boolean("dry_run", "only report what would be deleted").default(false))
            .permission(Permission::Destructive)
            .keywords(&["delete", "remove", "rm", "rmdir"])
            .returns("{path, kind, deleted}")
            .handler(t_delete),
        Tool::new("files.copy", "files", "Copy a file or directory")
            .param(Param::string("source", "source path"))
            .param(Param::string("dest", "destination path or directory"))
            .param(Param::boolean("overwrite", "overwrite existing destination files").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["copy", "cp", "duplicate"])
            .returns("{source, dest, kind, bytes}")
            .handler(t_copy),
        Tool::new("files.move", "files", "Move a file or directory")
            .param(Param::string("source", "source path"))
            .param(Param::string("dest", "destination path or directory"))
            .param(Param::boolean("overwrite", "overwrite an existing destination file").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["move", "mv", "relocate"])
            .returns("{source, dest, moved}")
            .handler(t_move),
        Tool::new("files.rename", "files", "Rename a file or directory within its parent directory")
            .param(Param::string("path", "existing path"))
            .param(Param::string("new_name", "new name (no path separators)"))
            .permission(Permission::Write)
            .keywords(&["rename", "name"])
            .returns("{path, new_path}")
            .handler(t_rename),
        Tool::new("files.mkdir", "files", "Create a directory")
            .param(Param::string("path", "directory path"))
            .param(Param::boolean("recursive", "create parent directories as needed").default(true))
            .permission(Permission::Write)
            .keywords(&["mkdir", "directory", "folder", "create"])
            .returns("{path, created}")
            .handler(t_mkdir),
        Tool::new("files.find", "files", "Find files and directories by glob pattern")
            .description("Walks a directory tree and returns entries whose path (or basename when the pattern has no '/') matches a glob: * ? [abc] **")
            .param(Param::string("path", "directory to search").default("."))
            .param(Param::string("pattern", "glob pattern, e.g. '*.rs' or 'src/**/*.txt'").default("*"))
            .param(Param::boolean("case_insensitive", "case-insensitive matching").default(false))
            .param(Param::string("type", "file, dir or any").values(&["any", "file", "dir"]).default("any"))
            .param(Param::integer("max_depth", "maximum depth below path (0 = unlimited)").default(20).min(0.0))
            .param(Param::integer("limit", "maximum matches").default(1000).min(1.0).max(100000.0))
            .param(Param::boolean("hidden", "include dot-files and dot-directories").default(false))
            .permission(Permission::Read)
            .keywords(&["find", "search files", "glob", "locate", "list files"])
            .returns("{root, pattern, count, matches:[{path, type, size}], truncated}")
            .handler(t_find),
        Tool::new("files.grep", "files", "Search file contents with regex or plain text")
            .description("Recursively searches text files. Skips binary files and files above the input size limit. Returns path, 1-based line number and matching line text.")
            .param(Param::string("pattern", "regex (default) or literal text"))
            .param(Param::string("path", "file or directory to search").default("."))
            .param(Param::boolean("regex", "treat pattern as a regular expression").default(true))
            .param(Param::boolean("case_insensitive", "case-insensitive matching").default(false))
            .param(Param::string("glob", "only search files matching this glob").optional())
            .param(Param::integer("max_results", "maximum matches to return").default(200).min(1.0).max(10000.0))
            .permission(Permission::Read)
            .keywords(&["grep", "search content", "find in files", "ripgrep", "match lines"])
            .returns("{pattern, files_scanned, count, matches:[{path, line, text}], truncated}")
            .handler(t_grep),
        Tool::new("files.type", "files", "Detect the type of a file or input (magic bytes + extension + content sniffing)")
            .description("Identifies images, archives, office documents, PDF, audio/video, executables, databases and text formats with MIME type and category. Provide path, input_base64 or input.")
            .param(Param::string("path", "file to inspect").optional())
            .param(Param::string("input_base64", "base64-encoded bytes to inspect").optional())
            .param(Param::any("input", "text to inspect").optional())
            .permission(Permission::Read)
            .keywords(&["type", "file type", "mime", "detect", "magic", "identify"])
            .returns("{format, mime, category, detected_by, extension, bytes_checked}")
            .handler(t_type),
        Tool::new("files.stat", "files", "Get file metadata (size, timestamps, kind, permissions)")
            .param(Param::string("path", "file or directory path"))
            .permission(Permission::Read)
            .keywords(&["stat", "metadata", "size", "info", "timestamp"])
            .returns("{path, kind, size, readonly, modified_ms, accessed_ms, created_ms}")
            .handler(t_stat),
    ]
}
