//! Developer utilities part 1: Base64/hex/URL/HTML/Unicode encoding, hashing,
//! HMAC, secure random bytes, UUIDs and password generation.

use crate::common::*;
use hocos_codecs::encode::*;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

// ---------------------------------------------------------------------------
// Randomness (OS CSPRNG: BCryptGenRandom on Windows, /dev/urandom on Unix)
// ---------------------------------------------------------------------------

pub(crate) fn secure_random_bytes(n: usize) -> Vec<u8> {
    let mut out = vec![0u8; n];
    if n > 0 {
        hocos_codecs::zip_crypto::fill_salt(&mut out);
    }
    out
}

fn format_uuid(mut b: [u8; 16], version: u8) -> String {
    b[6] = (b[6] & 0x0F) | (version << 4);
    b[8] = (b[8] & 0x3F) | 0x80;
    let h = hex_encode(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

// ---------------------------------------------------------------------------
// Encoding handlers
// ---------------------------------------------------------------------------

fn t_base64(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let action = opt_str(args, "action").unwrap_or("encode");
    let input = req_str(args, "input")?;
    match action {
        "encode" => {
            let url_safe = opt_bool(args, "url_safe", false);
            let out = if url_safe { base64_encode_url(input.as_bytes()) } else { base64_encode(input.as_bytes()) };
            Ok(obj(vec![
                ("action", Value::from("encode")),
                ("output", Value::from(out.as_str())),
                ("bytes", Value::from(input.len())),
            ]))
        }
        "decode" => {
            let bytes = base64_decode(input).map_err(|e| ToolError::invalid_param("input", e))?;
            let valid_utf8 = std::str::from_utf8(&bytes).is_ok();
            Ok(obj(vec![
                ("action", Value::from("decode")),
                ("output", Value::from(String::from_utf8_lossy(&bytes).into_owned())),
                ("base64", Value::from(base64_encode(&bytes))),
                ("bytes", Value::from(bytes.len())),
                ("valid_utf8", Value::Bool(valid_utf8)),
            ]))
        }
        other => Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use encode or decode")),
    }
}

fn t_hex(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let action = opt_str(args, "action").unwrap_or("encode");
    let input = req_str(args, "input")?;
    match action {
        "encode" => Ok(obj(vec![
            ("action", Value::from("encode")),
            ("output", Value::from(hex_encode(input.as_bytes()))),
            ("bytes", Value::from(input.len())),
        ])),
        "decode" => {
            let bytes = hex_decode(input).map_err(|e| ToolError::invalid_param("input", e))?;
            let valid_utf8 = std::str::from_utf8(&bytes).is_ok();
            Ok(obj(vec![
                ("action", Value::from("decode")),
                ("output", Value::from(String::from_utf8_lossy(&bytes).into_owned())),
                ("base64", Value::from(base64_encode(&bytes))),
                ("bytes", Value::from(bytes.len())),
                ("valid_utf8", Value::Bool(valid_utf8)),
            ]))
        }
        other => Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use encode or decode")),
    }
}

fn t_url_encode(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let action = opt_str(args, "action").unwrap_or("encode");
    let input = req_str(args, "input")?;
    let out = match action {
        "encode" => url_encode(input),
        "form" => url_encode_form(input),
        "decode" => url_decode(input).map_err(|e| ToolError::invalid_param("input", e))?,
        other => return Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use encode, form or decode")),
    };
    Ok(obj(vec![("action", Value::from(action)), ("output", Value::from(out))]))
}

fn t_html_encode(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let action = opt_str(args, "action").unwrap_or("encode");
    let input = req_str(args, "input")?;
    let out = match action {
        "encode" => html_encode(input, opt_bool(args, "all_non_ascii", false)),
        "decode" => html_decode(input),
        other => return Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use encode or decode")),
    };
    Ok(obj(vec![("action", Value::from(action)), ("output", Value::from(out))]))
}

fn t_unicode(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let action = opt_str(args, "action").unwrap_or("escape");
    let input = req_str(args, "input")?;
    let out = match action {
        "escape" => {
            let style = opt_str(args, "style").unwrap_or("js");
            if !matches!(style, "js" | "json" | "rust" | "all" | "bbcode") {
                return Err(ToolError::invalid_param("style", format!("unknown style '{}'", style)).with_hint("use js, json, rust or all"));
            }
            unicode_escape(input, style)
        }
        "unescape" => unicode_unescape(input).map_err(|e| ToolError::invalid_param("input", e))?,
        other => return Err(ToolError::invalid_param("action", format!("unknown action '{}'", other)).with_hint("use escape or unescape")),
    };
    Ok(obj(vec![("action", Value::from(action)), ("output", Value::from(out))]))
}

// ---------------------------------------------------------------------------
// Hashing / crypto handlers
// ---------------------------------------------------------------------------

fn t_hash_text(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text_universal(args)?;
    let algorithm = opt_str(args, "algorithm").unwrap_or("sha256");
    let hash = hash_hex(algorithm, text.as_bytes())?;
    Ok(obj(vec![
        ("algorithm", Value::from(algorithm.to_ascii_lowercase())),
        ("hash", Value::from(hash)),
        ("bytes", Value::from(text.len())),
    ]))
}

fn input_text_universal(args: &Value) -> Result<String, ToolError> {
    match args.get("input") {
        Some(Value::Str(s)) => Ok(s.clone()),
        Some(other) => Ok(other.to_json()),
        None => Err(ToolError::invalid_param("input", "missing 'input'")),
    }
}

fn t_hash_file(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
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

fn t_hmac(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let key = req_str(args, "key")?;
    let data: Vec<u8> = match args.get("input") {
        Some(Value::Str(s)) => s.as_bytes().to_vec(),
        Some(other) => other.to_json().into_bytes(),
        None => return Err(ToolError::invalid_param("input", "missing 'input'")),
    };
    let algorithm = opt_str(args, "algorithm").unwrap_or("sha256");
    if !algorithm.eq_ignore_ascii_case("sha256") && !algorithm.eq_ignore_ascii_case("hmac-sha256") {
        return Err(ToolError::unsupported(format!("HMAC-{} is not supported natively (only HMAC-SHA256)", algorithm)));
    }
    let mac = hocos_codecs::crypto::hmac_sha256(key.as_bytes(), &data);
    Ok(obj(vec![
        ("algorithm", Value::from("hmac-sha256")),
        ("hmac", Value::from(hex_encode(&mac))),
        ("bytes", Value::from(data.len())),
    ]))
}

fn t_random(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let n = opt_usize(args, "bytes", 32);
    if n == 0 || n > 1_048_576 {
        return Err(ToolError::invalid_param("bytes", "bytes must be between 1 and 1048576"));
    }
    let encoding = opt_str(args, "encoding").unwrap_or("hex");
    let raw = secure_random_bytes(n);
    let out = match encoding {
        "hex" => hex_encode(&raw),
        "base64" => base64_encode(&raw),
        "base64url" => base64_encode_url(&raw),
        other => return Err(ToolError::invalid_param("encoding", format!("unknown encoding '{}'", other)).with_hint("use hex, base64 or base64url")),
    };
    Ok(obj(vec![
        ("random", Value::from(out)),
        ("encoding", Value::from(encoding)),
        ("bytes", Value::from(n)),
    ]))
}

fn t_uuid(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let version = opt_str(args, "version").unwrap_or("v4");
    let count = opt_usize(args, "count", 1);
    if count == 0 || count > 1000 {
        return Err(ToolError::invalid_param("count", "count must be between 1 and 1000"));
    }
    let mut uuids = Vec::with_capacity(count);
    for _ in 0..count {
        let mut b = [0u8; 16];
        b.copy_from_slice(&secure_random_bytes(16));
        match version {
            "v4" | "4" => uuids.push(Value::from(format_uuid(b, 4))),
            "v7" | "7" => {
                let ms = now_ms() as u128;
                b[0] = (ms >> 40) as u8;
                b[1] = (ms >> 32) as u8;
                b[2] = (ms >> 24) as u8;
                b[3] = (ms >> 16) as u8;
                b[4] = (ms >> 8) as u8;
                b[5] = ms as u8;
                uuids.push(Value::from(format_uuid(b, 7)));
            }
            other => return Err(ToolError::invalid_param("version", format!("unsupported UUID version '{}'", other)).with_hint("use v4 or v7")),
        }
    }
    let single = uuids.first().cloned().unwrap_or(Value::Null);
    Ok(obj(vec![
        ("version", Value::from(version)),
        ("count", Value::from(uuids.len())),
        ("uuid", single),
        ("uuids", Value::Arr(uuids)),
    ]))
}

fn t_uuid_parse(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?.trim();
    let clean: String = input.chars().filter(|c| *c != '-').collect();
    if clean.len() != 32 || !clean.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ToolError::parse(format!("'{}' is not a valid UUID", input)).with_param("input"));
    }
    let bytes = hex_decode(&clean).map_err(|e| ToolError::parse(e))?;
    let version = bytes[6] >> 4;
    let variant_bits = bytes[8] >> 6;
    let variant = match variant_bits {
        0 | 1 => "NCS",
        2 => "RFC 4122",
        3 => "Microsoft",
        _ => "future",
    };
    let mut pairs = vec![
        ("valid", Value::Bool(true)),
        ("normalized", Value::from(input.to_ascii_lowercase())),
        ("version", Value::from(version)),
        ("variant", Value::from(variant)),
    ];
    if version == 7 {
        let ms = ((bytes[0] as u64) << 40) | ((bytes[1] as u64) << 32) | ((bytes[2] as u64) << 24) | ((bytes[3] as u64) << 16) | ((bytes[4] as u64) << 8) | bytes[5] as u64;
        pairs.push(("timestamp_ms", Value::from(ms)));
        pairs.push(("timestamp_iso", Value::from(hocos_codecs::date::DateTime::from_timestamp_ms(ms as i64, 0).to_iso())));
    }
    Ok(obj(pairs))
}

fn t_password(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let length = opt_usize(args, "length", 20);
    if !(4..=256).contains(&length) {
        return Err(ToolError::invalid_param("length", "length must be between 4 and 256"));
    }
    let use_symbols = opt_bool(args, "symbols", true);
    let use_digits = opt_bool(args, "digits", true);
    let use_upper = opt_bool(args, "uppercase", true);
    let use_lower = opt_bool(args, "lowercase", true);
    let lower = "abcdefghijkmnopqrstuvwxyz";
    let upper = "ABCDEFGHJKLMNPQRSTUVWXYZ";
    let digits = "23456789";
    let symbols = "!@#$%^&*-_=+?";
    let mut sets: Vec<&str> = Vec::new();
    if use_lower {
        sets.push(lower);
    }
    if use_upper {
        sets.push(upper);
    }
    if use_digits {
        sets.push(digits);
    }
    if use_symbols {
        sets.push(symbols);
    }
    if sets.is_empty() {
        return Err(ToolError::invalid_param("lowercase", "at least one character class must be enabled"));
    }
    let pool: String = sets.concat();
    let pool_chars: Vec<char> = pool.chars().collect();
    // Rejection sampling for a uniform distribution.
    let mut out: Vec<char> = Vec::with_capacity(length);
    for set in &sets {
        if out.len() < length {
            let chars: Vec<char> = set.chars().collect();
            out.push(chars[(secure_random_bytes(1)[0] as usize) % chars.len()]);
        }
    }
    let limit = 256 - (256 % pool_chars.len());
    while out.len() < length {
        for b in secure_random_bytes(64) {
            if out.len() >= length {
                break;
            }
            if (b as usize) < limit {
                out.push(pool_chars[b as usize % pool_chars.len()]);
            }
        }
    }
    // Shuffle with Fisher-Yates using random bytes.
    for i in (1..out.len()).rev() {
        let j = (secure_random_bytes(1)[0] as usize) % (i + 1);
        out.swap(i, j);
    }
    let password: String = out.into_iter().collect();
    let entropy_bits = (length as f64) * (pool_chars.len() as f64).log2();
    Ok(obj(vec![
        ("password", Value::from(password)),
        ("length", Value::from(length)),
        ("pool_size", Value::from(pool_chars.len())),
        ("entropy_bits", Value::from((entropy_bits * 10.0).round() / 10.0)),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("encode.base64", "encode", "Base64 encode or decode (standard or URL-safe)")
            .param(Param::string("action", "encode or decode").values(&["encode", "decode"]).default("encode"))
            .param(Param::string("input", "text to encode, or base64 text to decode"))
            .param(Param::boolean("url_safe", "use URL-safe alphabet without padding (encode)").default(false))
            .permission(Permission::Read)
            .keywords(&["base64", "encode", "decode", "b64"])
            .returns("encode: {output, bytes}; decode: {output, base64, bytes, valid_utf8}")
            .handler(t_base64),
        Tool::new("encode.hex", "encode", "Hex encode or decode")
            .param(Param::string("action", "encode or decode").values(&["encode", "decode"]).default("encode"))
            .param(Param::string("input", "text to encode, or hex text to decode"))
            .permission(Permission::Read)
            .keywords(&["hex", "hexadecimal", "encode", "decode"])
            .returns("{action, output, bytes}")
            .handler(t_hex),
        Tool::new("encode.url", "encode", "URL percent-encoding, form encoding and decoding")
            .param(Param::string("action", "encode, form (spaces as +) or decode").values(&["encode", "form", "decode"]).default("encode"))
            .param(Param::string("input", "text or percent-encoded text"))
            .permission(Permission::Read)
            .keywords(&["url encode", "percent encoding", "url decode", "uri"])
            .returns("{action, output}")
            .handler(t_url_encode),
        Tool::new("encode.html", "encode", "HTML entity encode or decode")
            .param(Param::string("action", "encode or decode").values(&["encode", "decode"]).default("encode"))
            .param(Param::string("input", "text or HTML with entities"))
            .param(Param::boolean("all_non_ascii", "encode non-ASCII characters as numeric entities").default(false))
            .permission(Permission::Read)
            .keywords(&["html entities", "escape html", "html encode", "unescape"])
            .returns("{action, output}")
            .handler(t_html_encode),
        Tool::new("encode.unicode", "encode", "Unicode escape or unescape (\\uXXXX, \\u{...}, \\xXX)")
            .param(Param::string("action", "escape or unescape").values(&["escape", "unescape"]).default("escape"))
            .param(Param::string("input", "text"))
            .param(Param::string("style", "js, json, rust or all").values(&["js", "json", "rust", "all"]).default("js"))
            .permission(Permission::Read)
            .keywords(&["unicode", "escape", "unescape", "\\u"])
            .returns("{action, output}")
            .handler(t_unicode),
        Tool::new("hash.text", "hash", "Hash text (md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64)")
            .param(Param::string("input", "text to hash"))
            .param(Param::string("algorithm", "hash algorithm").values(&["md5", "sha1", "sha256", "sha512", "crc32", "fnv1a", "fnv1a64"]).default("sha256"))
            .permission(Permission::Read)
            .keywords(&["hash", "sha256", "md5", "sha1", "digest", "checksum"])
            .returns("{algorithm, hash, bytes}")
            .handler(t_hash_text),
        Tool::new("hash.file", "hash", "Hash a file (md5, sha1, sha256, sha512, crc32, fnv1a, fnv1a64)")
            .param(Param::string("path", "file to hash"))
            .param(Param::string("algorithm", "hash algorithm").values(&["md5", "sha1", "sha256", "sha512", "crc32", "fnv1a", "fnv1a64"]).default("sha256"))
            .permission(Permission::Read)
            .keywords(&["hash file", "checksum", "sha256", "md5", "verify"])
            .returns("{path, algorithm, hash, bytes}")
            .handler(t_hash_file),
        Tool::new("crypto.hmac", "crypto", "HMAC-SHA256 signature of text")
            .param(Param::string("key", "secret key"))
            .param(Param::string("input", "message text"))
            .param(Param::string("algorithm", "hmac-sha256").default("sha256"))
            .permission(Permission::Read)
            .keywords(&["hmac", "sign", "signature", "mac", "webhook"])
            .returns("{algorithm, hmac, bytes}")
            .handler(t_hmac),
        Tool::new("crypto.random", "crypto", "Generate secure random bytes")
            .param(Param::integer("bytes", "number of random bytes").default(32).min(1.0).max(1048576.0))
            .param(Param::string("encoding", "hex, base64 or base64url").values(&["hex", "base64", "base64url"]).default("hex"))
            .permission(Permission::Read)
            .keywords(&["random", "token", "secret", "nonce", "bytes", "secure random"])
            .returns("{random, encoding, bytes}")
            .handler(t_random),
        Tool::new("crypto.uuid", "crypto", "Generate UUIDs (v4 random or v7 time-ordered)")
            .param(Param::string("version", "v4 or v7").values(&["v4", "v7"]).default("v4"))
            .param(Param::integer("count", "how many UUIDs").default(1).min(1.0).max(1000.0))
            .permission(Permission::Read)
            .keywords(&["uuid", "guid", "id", "generate id"])
            .returns("{version, count, uuid, uuids}")
            .handler(t_uuid),
        Tool::new("crypto.uuid_parse", "crypto", "Inspect a UUID (version, variant, v7 timestamp)")
            .param(Param::string("input", "UUID string"))
            .permission(Permission::Read)
            .keywords(&["uuid", "parse uuid", "inspect"])
            .returns("{valid, normalized, version, variant, timestamp_ms?}")
            .handler(t_uuid_parse),
        Tool::new("crypto.password", "crypto", "Generate a strong random password")
            .param(Param::integer("length", "password length").default(20).min(4.0).max(256.0))
            .param(Param::boolean("symbols", "include symbols").default(true))
            .param(Param::boolean("digits", "include digits").default(true))
            .param(Param::boolean("uppercase", "include uppercase letters").default(true))
            .param(Param::boolean("lowercase", "include lowercase letters").default(true))
            .permission(Permission::Read)
            .keywords(&["password", "passphrase", "generate password", "secret"])
            .returns("{password, length, pool_size, entropy_bits}")
            .handler(t_password),
    ]
}
