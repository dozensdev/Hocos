//! Shared helpers for tool handlers: input/output plumbing, colors, hashes.

use hocos_codecs::crypto::{sha256, Sha256};
use hocos_codecs::encode::{base64_decode, base64_encode, hex_encode};
use hocos_core::json::{obj, Value};
use hocos_core::security::decode_with_encoding;
use hocos_core::{Ctx, ToolError};
use std::io::Read;

/// SHA-256 hex digest of bytes.
pub fn sha256_hex(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

/// Streaming SHA-256 of a file (for large files, avoids loading it all).
pub fn sha256_file(ctx: &Ctx, path: &std::path::Path) -> Result<(String, u64), ToolError> {
    let mut f = std::fs::File::open(path).map_err(|e| ToolError::io(format!("{}: {}", path.display(), e)))?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        ctx.check_cancel()?;
        let n = f.read(&mut buf).map_err(|e| ToolError::io(format!("{}: {}", path.display(), e)))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
    }
    Ok((h.hex(), total))
}

/// `{base64, bytes, sha256}` representation for binary payloads.
pub fn b64_result(data: &[u8]) -> Value {
    obj(vec![
        ("base64", Value::from(base64_encode(data))),
        ("bytes", Value::from(data.len())),
        ("sha256", Value::from(sha256_hex(data))),
    ])
}

/// True when any accepted input source is present.
pub fn has_input(args: &Value) -> bool {
    args.get("input").map(|v| !v.is_null()).unwrap_or(false)
        || args.get("input_path").and_then(|v| v.as_str()).is_some()
        || args.get("input_base64").and_then(|v| v.as_str()).is_some()
}

/// Universal input bytes: `input_base64`, `input_path`/`path`, or `input`
/// (strings as-is, other JSON values serialized).
pub fn input_bytes(ctx: &mut Ctx, args: &Value) -> Result<Vec<u8>, ToolError> {
    if let Some(b64) = args.get("input_base64").and_then(|v| v.as_str()) {
        if !b64.is_empty() {
            return base64_decode(b64).map_err(|e| ToolError::invalid_param("input_base64", e));
        }
    }
    if let Some(p) = args.get("input_path").and_then(|v| v.as_str()).or_else(|| args.get("path").and_then(|v| v.as_str())) {
        if !p.is_empty() {
            let resolved = ctx.resolve_read(p)?;
            return ctx.read_bytes(&resolved);
        }
    }
    match args.get("input") {
        Some(Value::Str(s)) => Ok(s.as_bytes().to_vec()),
        Some(Value::Null) | None => Err(ToolError::invalid_param(
            "input",
            "no input provided",
        )
        .with_hint("pass input='...', input_base64='...' or input_path='file'")),
        Some(other) => Ok(other.to_json().into_bytes()),
    }
}

/// Universal input text.
pub fn input_text(ctx: &mut Ctx, args: &Value) -> Result<String, ToolError> {
    if let Some(s) = args.get("input").and_then(|v| v.as_str()) {
        return Ok(s.to_string());
    }
    if let Some(v) = args.get("input") {
        if !v.is_null() && !matches!(v, Value::Str(_)) {
            return Ok(v.to_json());
        }
    }
    if let Some(p) = args.get("input_path").and_then(|v| v.as_str()).or_else(|| args.get("path").and_then(|v| v.as_str())) {
        if !p.is_empty() {
            let resolved = ctx.resolve_read(p)?;
            return ctx.read_text(&resolved);
        }
    }
    if let Some(b64) = args.get("input_base64").and_then(|v| v.as_str()) {
        let bytes = base64_decode(b64).map_err(|e| ToolError::invalid_param("input_base64", e))?;
        return String::from_utf8(bytes).map_err(|_| ToolError::parse("input_base64 is not valid UTF-8 text"));
    }
    Err(ToolError::invalid_param("input", "no input provided")
        .with_hint("pass input='...', input_base64='...' or input_path='file'"))
}

/// Read a named text field that can also come from `<key>_path`.
/// e.g. key="a" accepts `a` (string) or `a_path` (file path); non-string JSON
/// values are serialized.
pub fn text_field(ctx: &mut Ctx, args: &Value, key: &str) -> Result<String, ToolError> {
    let path_key = format!("{}_path", key);
    if let Some(p) = args.get(&path_key).and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_read(p)?;
        return ctx.read_text(&resolved);
    }
    match args.get(key) {
        Some(Value::Str(s)) => Ok(s.clone()),
        Some(Value::Null) | None => Err(ToolError::invalid_param(
            key,
            format!("missing '{}' (or '{}=<file path>')", key, path_key),
        )),
        Some(other) => Ok(other.to_json()),
    }
}

/// Read bytes from `<key>` / `<key>_path` / `<key>_base64` (for a/b inputs).
pub fn bytes_field(ctx: &mut Ctx, args: &Value, key: &str) -> Result<Vec<u8>, ToolError> {
    let path_key = format!("{}_path", key);
    let b64_key = format!("{}_base64", key);
    if let Some(p) = args.get(&path_key).and_then(|v| v.as_str()) {
        let resolved = ctx.resolve_read(p)?;
        return ctx.read_bytes(&resolved);
    }
    if let Some(b64) = args.get(&b64_key).and_then(|v| v.as_str()) {
        return base64_decode(b64).map_err(|e| ToolError::invalid_param(&b64_key, e));
    }
    match args.get(key) {
        Some(Value::Str(s)) => Ok(s.as_bytes().to_vec()),
        Some(Value::Null) | None => Err(ToolError::invalid_param(
            key,
            format!("missing '{}' (or '{}=<file path>')", key, path_key),
        )),
        Some(other) => Ok(other.to_json().into_bytes()),
    }
}

/// Write bytes to `output_path` if given, otherwise return a binary result.
/// Always includes `bytes` and `sha256`; includes `output_path` or `base64`.
pub fn finish_bytes(ctx: &mut Ctx, args: &Value, data: &[u8]) -> Result<Value, ToolError> {
    if let Some(p) = args.get("output_path").and_then(|v| v.as_str()) {
        if !p.is_empty() {
            let resolved = ctx.resolve_write(p)?;
            ctx.write_bytes(&resolved, data)?;
            return Ok(obj(vec![
                ("output_path", Value::from(resolved.display().to_string())),
                ("bytes", Value::from(data.len())),
                ("sha256", Value::from(sha256_hex(data))),
            ]));
        }
    }
    Ok(b64_result(data))
}

/// Decode arbitrary text input bytes with the requested encoding (default auto).
pub fn text_with_encoding(bytes: &[u8], encoding: &str) -> Result<String, ToolError> {
    decode_with_encoding(bytes, encoding).map_err(|e| e.with_param("encoding"))
}

/// Finish a text result: write to `output_path` when given, else include `text`.
pub fn finish_text(ctx: &mut Ctx, args: &Value, text: &str, extra: Vec<(&str, Value)>) -> Result<Value, ToolError> {
    let mut pairs: Vec<(&str, Value)> = Vec::new();
    if let Some(p) = args.get("output_path").and_then(|v| v.as_str()) {
        if !p.is_empty() {
            let resolved = ctx.resolve_write(p)?;
            ctx.write_bytes(&resolved, text.as_bytes())?;
            pairs.push(("output_path", Value::from(resolved.display().to_string())));
            pairs.push(("bytes", Value::from(text.len())));
            pairs.extend(extra);
            return Ok(obj(pairs));
        }
    }
    pairs.push(("text", Value::from(text)));
    pairs.push(("bytes", Value::from(text.len())));
    pairs.extend(extra);
    Ok(obj(pairs))
}

pub fn parse_hex_color(s: &str) -> Result<[u8; 4], ToolError> {
    let t = s.trim().to_ascii_lowercase();
    let named: Option<[u8; 4]> = match t.as_str() {
        "white" => Some([255, 255, 255, 255]),
        "black" => Some([0, 0, 0, 255]),
        "red" => Some([255, 0, 0, 255]),
        "green" => Some([0, 128, 0, 255]),
        "blue" => Some([0, 0, 255, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "cyan" => Some([0, 255, 255, 255]),
        "magenta" => Some([255, 0, 255, 255]),
        "gray" | "grey" => Some([128, 128, 128, 255]),
        "transparent" => Some([0, 0, 0, 0]),
        _ => None,
    };
    if let Some(c) = named {
        return Ok(c);
    }
    let hex = t.strip_prefix('#').unwrap_or(&t);
    let parse = |r: &str| -> Result<u8, ToolError> { u8::from_str_radix(r, 16).map_err(|_| ToolError::invalid(format!("invalid color '{}'", s))) };
    match hex.len() {
        3 => Ok([parse(&hex[0..1])? * 17, parse(&hex[1..2])? * 17, parse(&hex[2..3])? * 17, 255]),
        4 => Ok([parse(&hex[0..1])? * 17, parse(&hex[1..2])? * 17, parse(&hex[2..3])? * 17, parse(&hex[3..4])? * 17]),
        6 => Ok([parse(&hex[0..2])?, parse(&hex[2..4])?, parse(&hex[4..6])?, 255]),
        8 => Ok([parse(&hex[0..2])?, parse(&hex[2..4])?, parse(&hex[4..6])?, parse(&hex[6..8])?]),
        _ => Err(ToolError::invalid_param(
            "color",
            format!("invalid color '{}': use #RGB, #RRGGBB, #RRGGBBAA or a name like 'white'", s),
        )),
    }
}

pub fn hex_color(c: [u8; 4]) -> String {
    if c[3] == 255 {
        format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
    } else {
        format!("#{:02X}{:02X}{:02X}{:02X}", c[0], c[1], c[2], c[3])
    }
}

/// Parse a JSON string argument, with a helpful error on bad JSON.
pub fn parse_json(text: &str, param: &str) -> Result<Value, ToolError> {
    hocos_core::json::parse(text).map_err(|e| ToolError::parse(format!("invalid JSON in '{}': {}", param, e)).with_param(param))
}

/// Split a comma-separated string or accept an array of strings.
pub fn string_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Arr(a)) => a.iter().filter_map(|x| match x {
            Value::Str(s) => Some(s.clone()),
            Value::Num(n) => Some(n.to_string()),
            _ => None,
        }).collect(),
        Some(Value::Str(s)) => s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => Vec::new(),
    }
}

/// Extract a string from a value, stringifying scalars.
pub fn value_string(v: &Value) -> String {
    match v {
        Value::Str(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_json(),
    }
}

/// Apply a named hash algorithm to bytes, returning lowercase hex.
pub fn hash_hex(algorithm: &str, data: &[u8]) -> Result<String, ToolError> {
    hocos_codecs::crypto::digest_hex(algorithm, data).map_err(|e| {
        ToolError::invalid_param("algorithm", e).with_hint("supported: md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64")
    })
}

/// Standard output extension for a path (lowercase, without dot).
pub fn extension_of(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Locate an executable on PATH (or via <NAME>_PATH env override).
pub fn find_in_path(name: &str) -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os(format!("{}_PATH", name.to_ascii_uppercase())) {
        let pb = std::path::PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let paths = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into()).split(';').map(|s| s.to_ascii_lowercase()).collect()
    } else {
        vec![String::new()]
    };
    for dir in std::env::split_paths(&paths) {
        for ext in &exts {
            let cand = dir.join(format!("{}{}", name, ext));
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}
