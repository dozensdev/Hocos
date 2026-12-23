//! Compression and archive tools: ZIP create/extract/list/test, TAR
//! create/extract/list, gzip/zlib/deflate, and 7z via an optional external
//! backend (--allow-exec).

use crate::common::*;
use hocos_codecs::archive as arc;
use hocos_codecs::compress;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

/// Collect the files to archive from `files` (explicit list) or a `source` dir.
fn collect_archive_inputs(ctx: &mut Ctx, args: &Value) -> Result<Vec<(String, Vec<u8>)>, ToolError> {
    let mut out: Vec<(String, Vec<u8>)> = Vec::new();
    if let Some(files) = opt_arr(args, "files") {
        for f in files {
            let p = f.as_str().ok_or_else(|| ToolError::invalid_param("files", "files must be an array of strings"))?;
            let resolved = ctx.resolve_read(p)?;
            let md = std::fs::metadata(&resolved).map_err(|e| ToolError::not_found(format!("'{}': {}", resolved.display(), e)))?;
            if md.is_dir() {
                let opts = crate::files::WalkOpts { include_hidden: false, ..Default::default() };
                let mut entries = Vec::new();
                crate::files::walk_paths(ctx, &resolved, "", 0, &opts, &mut entries)?;
                for (rel, abs, is_dir) in entries {
                    if is_dir {
                        continue;
                    }
                    let data = ctx.read_bytes(&abs)?;
                    let base = std::path::Path::new(p)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "dir".into());
                    out.push((format!("{}/{}", base, rel.replace('\\', "/")), data));
                }
            } else {
                let data = ctx.read_bytes(&resolved)?;
                let name = arc::safe_entry_path(&p.trim_start_matches("./").replace('\\', "/"))
                    .or_else(|| resolved.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .unwrap_or_else(|| "file".into());
                out.push((name, data));
            }
        }
        return Ok(out);
    }
    if let Some(source) = opt_str(args, "source") {
        let resolved = ctx.resolve_read(source)?;
        if !resolved.is_dir() {
            return Err(ToolError::invalid_param("source", format!("'{}' is not a directory", resolved.display())));
        }
        let base = resolved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
        let opts = crate::files::WalkOpts { include_hidden: false, ..Default::default() };
        let mut entries = Vec::new();
        crate::files::walk_paths(ctx, &resolved, &base, 0, &opts, &mut entries)?;
        for (rel, abs, is_dir) in entries {
            if is_dir {
                continue;
            }
            let data = std::fs::read(&abs).map_err(|e| ToolError::io(format!("{}: {}", abs.display(), e)))?;
            out.push((rel.replace('\\', "/"), data));
        }
        return Ok(out);
    }
    Err(ToolError::invalid_param("files", "provide files (array of paths) or source (directory)").with_hint("e.g. {\"source\":\"./src\"}"))
}

/// Extract an archive (ZIP or TAR) with safety limits.
fn extract_archive(
    ctx: &mut Ctx,
    data: Vec<u8>,
    output_dir: &str,
    members: Option<&Vec<Value>>,
    overwrite: bool,
    password: Option<&str>,
) -> Result<Value, ToolError> {
    let out_dir = ctx.resolve_write(output_dir)?;
    if out_dir.exists() && !out_dir.is_dir() {
        return Err(ToolError::conflict(format!("'{}' exists and is not a directory", out_dir.display())));
    }
    // Detect format
    let is_tar = data.len() > 262 && &data[257..262] == b"ustar";
    let is_zip = data.starts_with(b"PK\x03\x04") || data.starts_with(b"PK\x05\x06");
    let is_gzip = data.starts_with(&[0x1F, 0x8B]);
    let want_members: Option<Vec<String>> = members.map(|m| {
        m.iter().filter_map(|x| x.as_str().map(|s| s.replace('\\', "/"))).collect()
    });
    let (entries, payload): (Vec<(String, Vec<u8>, bool)>, String) = if is_zip {
        let z = arc::ZipArchive::read(data).map_err(|e| ToolError::parse(format!("invalid ZIP: {}", e)))?;
        arc::check_archive_budget(
            z.entries.len(),
            z.entries.iter().map(|e| e.uncompressed_size).sum(),
            z.entries.iter().map(|e| e.compressed_size).sum(),
            ctx.policy.max_archive_entries,
            ctx.policy.max_archive_bytes,
            ctx.policy.max_archive_ratio,
        )
        .map_err(|e| ToolError::limit(e).with_hint("raise --max-archive-* limits if you trust this archive"))?;
        let mut out = Vec::new();
        for (i, e) in z.entries.iter().enumerate() {
            if let Some(want) = &want_members {
                if !want.contains(&e.name) {
                    continue;
                }
            }
            if e.is_dir {
                out.push((e.name.clone(), Vec::new(), true));
            } else {
                let data = z
                    .entry_data_with_password(i, (ctx.policy.max_archive_bytes.min(usize::MAX as u64)) as usize, password)
                    .map_err(|er| ToolError::parse(format!("entry '{}': {}", e.name, er)))?;
                out.push((e.name.clone(), data, false));
            }
        }
        (out, "zip".to_string())
    } else if is_tar || is_gzip {
        let data = if is_gzip {
            compress::gzip_decompress(&data, (ctx.policy.max_archive_bytes.min(usize::MAX as u64)) as usize).map_err(|e| ToolError::parse(format!("invalid gzip/tar: {}", e)))?
        } else {
            data
        };
        let t = arc::read_tar(&data).map_err(|e| ToolError::parse(format!("invalid TAR: {}", e)))?;
        arc::check_archive_budget(
            t.len(),
            t.iter().map(|e| e.size).sum(),
            data.len() as u64,
            ctx.policy.max_archive_entries,
            ctx.policy.max_archive_bytes,
            ctx.policy.max_archive_ratio,
        )
        .map_err(|e| ToolError::limit(e).with_hint("raise --max-archive-* limits if you trust this archive"))?;
        let mut out = Vec::new();
        for e in &t {
            if let Some(want) = &want_members {
                if !want.contains(&e.name) {
                    continue;
                }
            }
            if e.typeflag == b'2' || e.typeflag == b'1' {
                continue; // symlinks/hardlinks are skipped for safety
            }
            let data = if e.typeflag == b'5' {
                Vec::new()
            } else {
                arc::tar_entry_data(&data, e).map_err(|er| ToolError::parse(format!("entry '{}': {}", e.name, er)))?.to_vec()
            };
            out.push((e.name.clone(), data, e.typeflag == b'5'));
        }
        (out, "tar".to_string())
    } else {
        return Err(ToolError::unsupported("input is not a ZIP, TAR or gzip/TAR archive").with_hint("7z/rar/other formats need archive.sevenzip with --allow-exec"));
    };

    let mut extracted_files = 0usize;
    let mut extracted_dirs = 0usize;
    let mut skipped: Vec<Value> = Vec::new();
    let mut total_bytes = 0u64;
    for (name, data, is_dir) in entries {
        ctx.check_cancel()?;
        let Some(clean) = arc::safe_entry_path(&name) else {
            skipped.push(obj(vec![("path", Value::from(name.as_str())), ("reason", Value::from("unsafe path (absolute or '..' traversal)"))]));
            continue;
        };
        let target = out_dir.join(&clean);
        let resolved_target = ctx.resolve_write(&target.to_string_lossy())?;
        if is_dir {
            std::fs::create_dir_all(&resolved_target).map_err(|e| ToolError::io(e.to_string()))?;
            extracted_dirs += 1;
            continue;
        }
        if resolved_target.exists() && !overwrite {
            skipped.push(obj(vec![("path", Value::from(clean)), ("reason", Value::from("file already exists (pass overwrite=true)") )]));
            continue;
        }
        if let Some(parent) = resolved_target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ToolError::io(e.to_string()))?;
        }
        std::fs::write(&resolved_target, &data).map_err(|e| ToolError::io(format!("{}: {}", resolved_target.display(), e)))?;
        extracted_files += 1;
        total_bytes += data.len() as u64;
    }
    let count = extracted_files + extracted_dirs;
    Ok(obj(vec![
        ("output_dir", Value::from(out_dir.display().to_string())),
        ("format", Value::from(payload)),
        ("files", Value::from(extracted_files)),
        ("dirs", Value::from(extracted_dirs)),
        ("bytes", Value::from(total_bytes)),
        ("skipped", Value::Arr(skipped)),
        ("count", Value::from(count)),
    ]))
}

fn t_zip_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let out_arg = req_str(args, "output_path")?;
    let inputs = collect_archive_inputs(ctx, args)?;
    if inputs.is_empty() {
        return Err(ToolError::invalid("no files to archive").with_hint("provide files=[...] or source=<dir>"));
    }
    let compress = opt_bool(args, "compress", true);
    let password = opt_str(args, "password").filter(|s| !s.is_empty()).map(|s| s.to_string());
    let encryption = match opt_str(args, "encryption").map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("aes256") | Some("aes") => Some(arc::ZipEncryption::Aes256),
        Some("zipcrypto") | Some("legacy") => Some(arc::ZipEncryption::ZipCrypto),
        Some("none") => Some(arc::ZipEncryption::None),
        Some(other) => {
            return Err(ToolError::invalid_param("encryption", format!("unsupported encryption '{}'", other))
                .with_hint("supported: aes256 (default with password), zipcrypto, none"))
        }
    };
    let comment = opt_str(args, "comment").map(|s| s.to_string());
    let force_zip64 = opt_bool(args, "zip64", false);
    let opts = arc::ZipWriteOpts {
        password: password.clone(),
        encryption,
        comment,
        force_zip64,
    };
    let entries: Vec<arc::ZipInput> = inputs
        .iter()
        .map(|(name, data)| arc::ZipInput { name: name.clone(), data: data.clone(), is_dir: false, compress })
        .collect();
    let zip = arc::write_zip_with_opts(&entries, &opts).map_err(ToolError::invalid)?;
    let resolved = ctx.resolve_write(out_arg)?;
    ctx.write_bytes(&resolved, &zip)?;
    let enc_label = match (password.is_some(), encryption) {
        (true, Some(arc::ZipEncryption::ZipCrypto)) => "zipcrypto",
        (true, Some(arc::ZipEncryption::None)) | (false, _) => "none",
        (true, _) => "aes256",
    };
    Ok(obj(vec![
        ("output_path", Value::from(resolved.display().to_string())),
        ("entries", Value::from(entries.len())),
        ("bytes", Value::from(zip.len())),
        ("encryption", Value::from(enc_label)),
        ("zip64", Value::Bool(force_zip64)),
        ("sha256", Value::from(sha256_hex(&zip))),
        ("uncompressed", Value::from(inputs.iter().map(|(_, d)| d.len()).sum::<usize>())),
    ]))
}

fn t_zip_extract(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let out_dir = req_str(args, "output_dir")?;
    let members = opt_arr(args, "members");
    let overwrite = opt_bool(args, "overwrite", false);
    let password = opt_str(args, "password");
    let data = input_bytes(ctx, args)?;
    extract_archive(ctx, data, out_dir, members, overwrite, password)
}

fn t_zip_list(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let data = input_bytes(ctx, args)?;
    let z = arc::ZipArchive::read(data).map_err(|e| ToolError::parse(format!("invalid ZIP: {}", e)))?;
    let mut entries = Vec::new();
    let mut total_size = 0u64;
    let mut total_compressed = 0u64;
    for e in &z.entries {
        let real_method = if e.method == 99 { e.aes_method } else { e.method };
        let enc_label = if e.method == 99 {
            match e.aes_strength {
                3 => "aes256",
                2 => "aes192",
                1 => "aes128",
                _ => "aes",
            }
        } else if e.encrypted {
            "zipcrypto"
        } else {
            "none"
        };
        entries.push(obj(vec![
            ("name", Value::from(e.name.as_str())),
            ("size", Value::from(e.uncompressed_size)),
            ("compressed_size", Value::from(e.compressed_size)),
            ("method", Value::from(if real_method == 8 { "deflate" } else if real_method == 0 { "store" } else { "other" })),
            ("encrypted", Value::Bool(e.encrypted)),
            ("encryption", Value::from(enc_label)),
            ("is_dir", Value::Bool(e.is_dir)),
            ("ratio", Value::from(if e.compressed_size > 0 && e.uncompressed_size > 0 {
                ((e.uncompressed_size as f64 / e.compressed_size as f64) * 100.0).round() / 100.0
            } else { 1.0 })),
        ]));
        total_size += e.uncompressed_size;
        total_compressed += e.compressed_size;
    }
    let count = entries.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("total_size", Value::from(total_size)),
        ("total_compressed", Value::from(total_compressed)),
        ("comment", Value::from(z.comment())),
        ("entries", Value::Arr(entries)),
    ]))
}

fn t_zip_test(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let data = input_bytes(ctx, args)?;
    let password = opt_str(args, "password");
    let z = arc::ZipArchive::read(data).map_err(|e| ToolError::parse(format!("invalid ZIP: {}", e)))?;
    let mut errors = Vec::new();
    let mut tested = 0usize;
    for (i, e) in z.entries.iter().enumerate() {
        ctx.check_cancel()?;
        if e.is_dir {
            continue;
        }
        match z.entry_data_with_password(i, (ctx.policy.max_archive_bytes.min(usize::MAX as u64)) as usize, password) {
            Ok(_) => tested += 1,
            Err(er) => errors.push(obj(vec![("name", Value::from(e.name.as_str())), ("error", Value::from(er))])),
        }
    }
    let valid = errors.is_empty();
    Ok(obj(vec![
        ("valid", Value::Bool(valid)),
        ("entries", Value::from(z.entries.len())),
        ("tested", Value::from(tested)),
        ("errors", Value::Arr(errors)),
    ]))
}

fn tar_inputs(ctx: &mut Ctx, args: &Value) -> Result<Vec<arc::TarInput>, ToolError> {
    let files = collect_archive_inputs(ctx, args)?;
    Ok(files
        .into_iter()
        .map(|(name, data)| arc::TarInput { name, data, is_dir: false })
        .collect())
}

fn t_tar_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let out_arg = req_str(args, "output_path")?;
    let gzip = opt_bool(args, "gzip", false);
    let inputs = tar_inputs(ctx, args)?;
    if inputs.is_empty() {
        return Err(ToolError::invalid("no files to archive").with_hint("provide files=[...] or source=<dir>"));
    }
    let mut tar = arc::write_tar(&inputs);
    let mut format = "tar";
    if gzip {
        tar = compress::gzip_compress(&tar);
        format = "tar.gz";
    }
    let resolved = ctx.resolve_write(out_arg)?;
    ctx.write_bytes(&resolved, &tar)?;
    Ok(obj(vec![
        ("output_path", Value::from(resolved.display().to_string())),
        ("entries", Value::from(inputs.len())),
        ("bytes", Value::from(tar.len())),
        ("format", Value::from(format)),
        ("sha256", Value::from(sha256_hex(&tar))),
    ]))
}

fn t_tar_extract(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let out_dir = req_str(args, "output_dir")?;
    let members = opt_arr(args, "members");
    let overwrite = opt_bool(args, "overwrite", false);
    let data = input_bytes(ctx, args)?;
    extract_archive(ctx, data, out_dir, members, overwrite, None)
}

fn t_tar_list(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let data = input_bytes(ctx, args)?;
    let data = if data.starts_with(&[0x1F, 0x8B]) {
        compress::gzip_decompress(&data, (ctx.policy.max_archive_bytes.min(usize::MAX as u64)) as usize).map_err(|e| ToolError::parse(format!("invalid gzip: {}", e)))?
    } else {
        data
    };
    let t = arc::read_tar(&data).map_err(|e| ToolError::parse(format!("invalid TAR: {}", e)))?;
    let mut entries = Vec::new();
    let mut total = 0u64;
    for e in &t {
        let kind = match e.typeflag {
            b'5' => "dir",
            b'2' => "symlink",
            b'1' => "hardlink",
            b'L' => "longname",
            _ => "file",
        };
        entries.push(obj(vec![
            ("name", Value::from(e.name.as_str())),
            ("type", Value::from(kind)),
            ("size", Value::from(e.size)),
            ("mode", Value::from(format!("{:04o}", e.mode & 0o7777))),
            ("mtime", Value::from(e.mtime)),
            ("linkname", Value::from(e.linkname.as_str())),
        ]));
        total += e.size;
    }
    let count = entries.len();
    Ok(obj(vec![
        ("count", Value::from(count)),
        ("total_size", Value::from(total)),
        ("gzip", Value::Bool(data.starts_with(&[0x1F, 0x8B]))),
        ("entries", Value::Arr(entries)),
    ]))
}

fn run_compress(ctx: &mut Ctx, args: &Value, which: &str) -> Result<Value, ToolError> {
    let action = opt_str(args, "action").unwrap_or("compress");
    let data = input_bytes(ctx, args)?;
    let result: Vec<u8> = match action {
        "compress" => match which {
            "gzip" => compress::gzip_compress(&data),
            "zlib" => compress::zlib_compress(&data),
            "deflate" => compress::deflate_raw(&data),
            _ => return Err(ToolError::internal("bad compressor")),
        },
        "decompress" => {
            let max = (ctx.policy.max_archive_bytes.min(usize::MAX as u64)) as usize;
            match which {
                "gzip" => compress::gzip_decompress(&data, max),
                "zlib" => compress::zlib_decompress(&data, max),
                "deflate" => compress::inflate_raw_limited(&data, max),
                _ => return Err(ToolError::internal("bad compressor")),
            }
            .map_err(|e| ToolError::parse(format!("decompression failed: {}", e)))?
        }
        other => return Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use compress or decompress")),
    };
    finish_bytes(ctx, args, &result)
}

fn t_sevenzip(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let action = opt_str(args, "action").unwrap_or("list");
    let bin = find_in_path("7z").or_else(|| find_in_path("7za")).ok_or_else(|| {
        ToolError::unsupported("7-Zip was not found on PATH").with_hint("install 7z (p7zip) or set SEVENZIP_PATH")
    })?;
    let path_arg = req_str(args, "path")?;
    let resolved = ctx.resolve_read(path_arg)?;
    let mut cmd = std::process::Command::new(bin);
    match action {
        "list" => {
            cmd.arg("l").arg("-ba").arg("--").arg(&resolved);
            let out = cmd.output().map_err(|e| ToolError::network(format!("failed to run 7z: {}", e)))?;
            if !out.status.success() {
                return Err(ToolError::parse(String::from_utf8_lossy(&out.stderr).chars().take(400).collect::<String>()));
            }
            let listing = String::from_utf8_lossy(&out.stdout).into_owned();
            Ok(obj(vec![("action", Value::from("list")), ("output", Value::from(listing))]))
        }
        "extract" => {
            let out_dir = req_str(args, "output_dir")?;
            let dir = ctx.resolve_write(out_dir)?;
            std::fs::create_dir_all(&dir).map_err(|e| ToolError::io(e.to_string()))?;
            cmd.arg("x").arg(format!("-o{}", dir.display())).arg("-y").arg("--").arg(&resolved);
            let out = cmd.output().map_err(|e| ToolError::network(format!("failed to run 7z: {}", e)))?;
            if !out.status.success() {
                return Err(ToolError::parse(String::from_utf8_lossy(&out.stderr).chars().take(400).collect::<String>()));
            }
            Ok(obj(vec![("action", Value::from("extract")), ("output_dir", Value::from(dir.display().to_string()))]))
        }
        "create" => {
            let out_arg = req_str(args, "output_path")?;
            let dest = ctx.resolve_write(out_arg)?;
            let files = collect_archive_inputs(ctx, args)?;
            if files.is_empty() {
                return Err(ToolError::invalid("no files to archive"));
            }
            let temp_root = ctx.temp_path("7zsrc", "dir")?;
            std::fs::create_dir_all(&temp_root).map_err(|e| ToolError::io(e.to_string()))?;
            for (name, data) in &files {
                let Some(clean) = arc::safe_entry_path(name) else {
                    let _ = std::fs::remove_dir_all(&temp_root);
                    return Err(ToolError::permission_denied(format!("unsafe archive entry path '{}'", name)));
                };
                let p = temp_root.join(&clean);
                if !p.starts_with(&temp_root) {
                    let _ = std::fs::remove_dir_all(&temp_root);
                    return Err(ToolError::permission_denied(format!("archive entry '{}' escapes temp dir", name)));
                }
                if let Some(parent) = p.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| ToolError::io(e.to_string()))?;
                }
                std::fs::write(&p, data).map_err(|e| ToolError::io(e.to_string()))?;
            }
            cmd.arg("a").arg("--").arg(&dest).arg(&temp_root);
            let out = cmd.output().map_err(|e| ToolError::network(format!("failed to run 7z: {}", e)))?;
            let _ = std::fs::remove_dir_all(&temp_root);
            if !out.status.success() {
                return Err(ToolError::parse(String::from_utf8_lossy(&out.stderr).chars().take(400).collect::<String>()));
            }
            let bytes = std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            Ok(obj(vec![("action", Value::from("create")), ("output_path", Value::from(dest.display().to_string())), ("bytes", Value::from(bytes))]))
        }
        other => Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use list, extract or create")),
    }
}

fn t_compress_gzip(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    run_compress(ctx, args, "gzip")
}
fn t_compress_zlib(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    run_compress(ctx, args, "zlib")
}
fn t_compress_deflate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    run_compress(ctx, args, "deflate")
}

fn t_compress_lz4(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let action = opt_str(args, "action").unwrap_or("compress");
    let data = input_bytes(ctx, args)?;
    let out = match action {
        "compress" => hocos_codecs::lz4::compress_block_framed(&data),
        "decompress" => hocos_codecs::lz4::decompress_block_framed(&data, ctx.policy.max_archive_bytes as usize)
            .map_err(ToolError::parse)?,
        other => return Err(ToolError::invalid_param("action", format!("unsupported action '{}'", other))),
    };
    finish_bytes(ctx, args, &out)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("archive.zip_create", "archive", "Create a ZIP / ZIP64 archive (with optional AES-256 or ZipCrypto encryption)")
            .param(Param::string("output_path", "destination .zip file"))
            .param(Param::array("files", "array of file or directory paths to include").optional())
            .param(Param::string("source", "directory to archive recursively").optional())
            .param(Param::boolean("compress", "deflate-compress entries when smaller").default(true))
            .param(Param::string("password", "optional encryption password").optional())
            .param(Param::string("encryption", "aes256 (default with password), zipcrypto, or none").values(&["aes256", "zipcrypto", "none"]).optional())
            .param(Param::string("comment", "optional ZIP archive comment").optional())
            .param(Param::boolean("zip64", "force ZIP64 headers (automatic when >4GiB or >65535 entries)").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["zip", "zip64", "encrypt zip", "aes256", "password", "create zip", "archive"])
            .returns("{output_path, entries, bytes, encryption, zip64, sha256, uncompressed}")
            .handler(t_zip_create),
        Tool::new("archive.zip_extract", "archive", "Extract a ZIP / ZIP64 archive (supports AES-256 & ZipCrypto passwords)")
            .description("Path traversal entries are rejected, and entry count / total size / compression ratio are limited by policy (max_archive_*).")
            .param(Param::string("path", "ZIP file to extract").optional())
            .param(Param::string("input_base64", "ZIP bytes").optional())
            .param(Param::string("output_dir", "destination directory (inside the sandbox)"))
            .param(Param::array("members", "only extract these entries").optional())
            .param(Param::string("password", "password for encrypted entries").optional())
            .param(Param::boolean("overwrite", "overwrite existing files").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["unzip", "extract zip", "zip extract", "decrypt", "password", "unpack"])
            .returns("{output_dir, format, files, dirs, bytes, skipped, count}")
            .handler(t_zip_extract),
        Tool::new("archive.zip_list", "archive", "List contents of a ZIP / ZIP64 archive (including encryption & comment)")
            .param(Param::string("path", "ZIP file").optional())
            .param(Param::string("input_base64", "ZIP bytes").optional())
            .permission(Permission::Read)
            .keywords(&["zip list", "list archive", "zip contents", "zip64"])
            .returns("{count, total_size, total_compressed, comment, entries:[{name, size, compressed_size, method, encrypted, encryption, is_dir, ratio}]}")
            .handler(t_zip_list),
        Tool::new("archive.zip_test", "archive", "Test a ZIP / ZIP64 archive: verify decompression, MAC/CRC and password")
            .param(Param::string("path", "ZIP file").optional())
            .param(Param::string("input_base64", "ZIP bytes").optional())
            .param(Param::string("password", "password for encrypted entries").optional())
            .permission(Permission::Read)
            .keywords(&["zip test", "verify zip", "integrity", "check archive"])
            .returns("{valid, entries, tested, errors}")
            .handler(t_zip_test),
        Tool::new("archive.tar_create", "archive", "Create a TAR (or TAR+GZIP) archive from files or a directory")
            .param(Param::string("output_path", "destination .tar or .tar.gz file"))
            .param(Param::array("files", "array of file or directory paths to include").optional())
            .param(Param::string("source", "directory to archive recursively").optional())
            .param(Param::boolean("gzip", "compress the archive with gzip").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["tar", "tarball", "archive", "tgz"])
            .returns("{output_path, entries, bytes, format, sha256}")
            .handler(t_tar_create),
        Tool::new("archive.tar_extract", "archive", "Extract a TAR or TAR+GZIP archive with safety limits")
            .param(Param::string("path", "TAR file to extract").optional())
            .param(Param::string("input_base64", "TAR bytes").optional())
            .param(Param::string("output_dir", "destination directory (inside the sandbox)"))
            .param(Param::array("members", "only extract these entries").optional())
            .param(Param::boolean("overwrite", "overwrite existing files").default(false))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["untar", "extract tar", "tar extract", "unpack tarball"])
            .returns("{output_dir, format, files, dirs, bytes, skipped, count}")
            .handler(t_tar_extract),
        Tool::new("archive.tar_list", "archive", "List the contents of a TAR or TAR+GZIP archive")
            .param(Param::string("path", "TAR file").optional())
            .param(Param::string("input_base64", "TAR bytes").optional())
            .permission(Permission::Read)
            .keywords(&["tar list", "list tarball", "tar contents"])
            .returns("{count, total_size, gzip, entries:[{name, type, size, mode, mtime}]}")
            .handler(t_tar_list),
        Tool::new("compress.gzip", "compress", "Gzip compress or decompress")
            .param(Param::string("action", "compress or decompress").values(&["compress", "decompress"]).default("compress"))
            .param(Param::any("input", "inline text input").optional())
            .param(Param::string("input_path", "file input").optional())
            .param(Param::string("input_base64", "base64 input").optional())
            .param(Param::string("output_path", "write result to a file (otherwise base64/text result)").optional())
            .permission(Permission::Read)
            .keywords(&["gzip", "gz", "compress", "decompress", "gunzip"])
            .returns("{base64|output_path, bytes, sha256}")
            .handler(t_compress_gzip),
        Tool::new("compress.zlib", "compress", "zlib compress or decompress")
            .param(Param::string("action", "compress or decompress").values(&["compress", "decompress"]).default("compress"))
            .param(Param::any("input", "inline text input").optional())
            .param(Param::string("input_path", "file input").optional())
            .param(Param::string("input_base64", "base64 input").optional())
            .param(Param::string("output_path", "write result to a file").optional())
            .permission(Permission::Read)
            .keywords(&["zlib", "compress", "decompress", "inflate"])
            .returns("{base64|output_path, bytes, sha256}")
            .handler(t_compress_zlib),
        Tool::new("compress.deflate", "compress", "Raw DEFLATE compress or decompress (RFC 1951)")
            .param(Param::string("action", "compress or decompress").values(&["compress", "decompress"]).default("compress"))
            .param(Param::any("input", "inline text input").optional())
            .param(Param::string("input_path", "file input").optional())
            .param(Param::string("input_base64", "base64 input").optional())
            .param(Param::string("output_path", "write result to a file").optional())
            .permission(Permission::Read)
            .keywords(&["deflate", "raw deflate", "compress", "inflate"])
            .returns("{base64|output_path, bytes, sha256}")
            .handler(t_compress_deflate),
        Tool::new("compress.lz4", "compress", "Fast pure-Rust LZ4 block compress or decompress (LZ4B framed)")
            .param(Param::string("action", "compress or decompress").values(&["compress", "decompress"]).default("compress"))
            .param(Param::any("input", "inline text input").optional())
            .param(Param::string("input_path", "file input").optional())
            .param(Param::string("input_base64", "base64 input").optional())
            .param(Param::string("output_path", "write result to a file").optional())
            .permission(Permission::Read)
            .keywords(&["lz4", "compress", "decompress", "fast compression"])
            .returns("{base64|output_path, bytes, sha256}")
            .handler(t_compress_lz4),
        Tool::new("archive.sevenzip", "archive", "Create, list or extract 7z archives via the external 7z binary")
            .description("Requires --allow-exec and a 7z (p7zip) installation on PATH, or SEVENZIP_PATH set.")
            .param(Param::string("action", "list, extract or create").values(&["list", "extract", "create"]).default("list"))
            .param(Param::string("path", "archive file"))
            .param(Param::string("output_dir", "destination directory for extract").optional())
            .param(Param::string("output_path", "destination archive for create").optional())
            .param(Param::array("files", "files/directories to include when creating").optional())
            .param(Param::string("source", "directory to include when creating").optional())
            .permission(Permission::Execute)
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["7z", "sevenzip", "7zip", "p7zip"])
            .returns("{action, output|output_dir|output_path, bytes?}")
            .handler(t_sevenzip),
    ]
}
