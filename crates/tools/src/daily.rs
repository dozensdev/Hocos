//! Daily developer & AI-agent staples: JWT, .env, cron, unit/color converters,
//! AES-256 file/text encrypt/decrypt, and IPv4 CIDR helper.

use crate::common::*;
use hocos_codecs::{crypto, encode, url, zip_crypto};
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::collections::BTreeMap;

// ---------------------------------------------------------------------------
// JWT (decode & HS256 verify)
// ---------------------------------------------------------------------------

fn b64url_decode(s: &str) -> Result<Vec<u8>, ToolError> {
    let mut t = s.trim().replace('-', "+").replace('_', "/");
    while t.len() % 4 != 0 {
        t.push('=');
    }
    encode::base64_decode(&t).map_err(|e| ToolError::parse(format!("invalid base64url: {}", e)))
}

fn b64url_encode(data: &[u8]) -> String {
    encode::base64_encode(data)
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn t_jwt_decode(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let raw = input_text(ctx, args)?;
    let tok = raw.trim().strip_prefix("Bearer ").unwrap_or(raw.trim()).trim();
    let parts: Vec<&str> = tok.split('.').collect();
    if parts.len() != 3 {
        return Err(ToolError::parse("invalid JWT: expected 3 dot-separated parts (header.payload.signature)"));
    }
    let h_bytes = b64url_decode(parts[0])?;
    let p_bytes = b64url_decode(parts[1])?;
    let header = hocos_core::json::parse(&String::from_utf8_lossy(&h_bytes)).map_err(|e| ToolError::parse(format!("JWT header JSON: {}", e)))?;
    let payload = hocos_core::json::parse(&String::from_utf8_lossy(&p_bytes)).map_err(|e| ToolError::parse(format!("JWT payload JSON: {}", e)))?;
    let now = now_unix_secs();
    let exp = payload.get("exp").and_then(|v| v.as_i64());
    let nbf = payload.get("nbf").and_then(|v| v.as_i64());
    let expired = exp.map(|e| now >= e);
    let not_yet_valid = nbf.map(|n| now < n);
    Ok(obj(vec![
        ("header", header),
        ("payload", payload),
        ("signature_present", Value::Bool(!parts[2].is_empty())),
        ("expired", expired.map(Value::Bool).unwrap_or(Value::Null)),
        ("not_yet_valid", not_yet_valid.map(Value::Bool).unwrap_or(Value::Null)),
        ("expires_in_secs", exp.map(|e| Value::from(e - now)).unwrap_or(Value::Null)),
    ]))
}

fn t_jwt_verify(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let raw = input_text(ctx, args)?;
    let secret = req_str(args, "secret")?;
    let tok = raw.trim().strip_prefix("Bearer ").unwrap_or(raw.trim()).trim();
    let parts: Vec<&str> = tok.split('.').collect();
    if parts.len() != 3 {
        return Err(ToolError::parse("invalid JWT: expected 3 dot-separated parts"));
    }
    let h_bytes = b64url_decode(parts[0])?;
    let p_bytes = b64url_decode(parts[1])?;
    let header = hocos_core::json::parse(&String::from_utf8_lossy(&h_bytes)).map_err(|e| ToolError::parse(format!("JWT header JSON: {}", e)))?;
    let payload = hocos_core::json::parse(&String::from_utf8_lossy(&p_bytes)).map_err(|e| ToolError::parse(format!("JWT payload JSON: {}", e)))?;
    let alg = header.get("alg").and_then(|v| v.as_str()).unwrap_or("");
    if alg != "HS256" {
        return Err(ToolError::unsupported(format!("jwt.verify supports HS256 natively, got '{}'", alg)));
    }
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let expected = b64url_encode(&crypto::hmac_sha256(secret.as_bytes(), signing_input.as_bytes()));
    let sig_valid = crypto::constant_time_eq(expected.as_bytes(), parts[2].as_bytes());
    let now = now_unix_secs();
    let expired = payload.get("exp").and_then(|v| v.as_i64()).map(|e| now >= e).unwrap_or(false);
    let nbf_ok = payload.get("nbf").and_then(|v| v.as_i64()).map(|n| now >= n).unwrap_or(true);
    Ok(obj(vec![
        ("valid", Value::Bool(sig_valid && !expired && nbf_ok)),
        ("signature_valid", Value::Bool(sig_valid)),
        ("expired", Value::Bool(expired)),
        ("alg", Value::from(alg)),
        ("payload", payload),
    ]))
}

// ---------------------------------------------------------------------------
// .env / dotenv parser + optional diff against .env.example
// ---------------------------------------------------------------------------

fn parse_dotenv(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("export ") {
            line = rest.trim();
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim();
        let parsed = if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            inner.replace("\\n", "\n").replace("\\\"", "\"").replace("\\\\", "\\")
        } else if let Some(inner) = val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            inner.to_string()
        } else {
            if let Some(pos) = val.find(" #") {
                val = val[..pos].trim();
            }
            val.to_string()
        };
        map.insert(key.to_string(), parsed);
    }
    map
}

fn t_parse_env(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let map = parse_dotenv(&text);
    let pairs: Vec<(String, Value)> = map.iter().map(|(k, v)| (k.clone(), Value::from(v.as_str()))).collect();
    let mut out = vec![
        ("count", Value::from(map.len())),
        ("vars", Value::obj_owned(pairs)),
    ];
    if let Some(ex_path) = opt_str(args, "example_path") {
        let abs = ctx.resolve_read(ex_path)?;
        let ex_text = ctx.read_text(&abs)?;
        let ex_map = parse_dotenv(&ex_text);
        let missing: Vec<Value> = ex_map.keys().filter(|k| !map.contains_key(*k)).map(|k| Value::from(k.as_str())).collect();
        let extra: Vec<Value> = map.keys().filter(|k| !ex_map.contains_key(*k)).map(|k| Value::from(k.as_str())).collect();
        out.push(("missing_from_env", Value::Arr(missing)));
        out.push(("extra_in_env", Value::Arr(extra)));
    }
    Ok(obj(out))
}

// ---------------------------------------------------------------------------
// 5-field cron parser + next N UTC timestamps
// ---------------------------------------------------------------------------

fn parse_cron_field(field: &str, min: u32, max: u32) -> Result<Vec<bool>, ToolError> {
    let mut allowed = vec![false; (max + 1) as usize];
    for part in field.split(',') {
        let p = part.trim();
        let (range_s, step) = match p.split_once('/') {
            Some((r, s)) => (r, s.parse::<u32>().ok().filter(|&v| v > 0).ok_or_else(|| ToolError::parse(format!("invalid cron step '{}'", p)))?),
            None => (p, 1u32),
        };
        let (start, end) = if range_s == "*" {
            (min, max)
        } else if let Some((a, b)) = range_s.split_once('-') {
            (
                a.parse::<u32>().map_err(|_| ToolError::parse(format!("invalid cron range '{}'", p)))?,
                b.parse::<u32>().map_err(|_| ToolError::parse(format!("invalid cron range '{}'", p)))?,
            )
        } else {
            let v = range_s.parse::<u32>().map_err(|_| ToolError::parse(format!("invalid cron value '{}'", p)))?;
            (v, if p.contains('/') { max } else { v })
        };
        if start < min || end > max || start > end {
            return Err(ToolError::parse(format!("cron value out of bounds {}-{} in '{}'", min, max, field)));
        }
        let mut v = start;
        while v <= end {
            allowed[v as usize] = true;
            v = v.saturating_add(step);
        }
    }
    Ok(allowed)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    if m <= 2 {
        y += 1;
    }
    (y, m, d)
}

fn t_cron_parse(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let expr = req_str(args, "expression")?;
    let fields: Vec<&str> = expr.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(ToolError::parse("cron expression must have 5 fields: minute hour dom month dow"));
    }
    let count = opt_u64(args, "next", 5).clamp(1, 20) as usize;
    let mins = parse_cron_field(fields[0], 0, 59)?;
    let hrs = parse_cron_field(fields[1], 0, 23)?;
    let doms = parse_cron_field(fields[2], 1, 31)?;
    let mons = parse_cron_field(fields[3], 1, 12)?;
    let dows = parse_cron_field(fields[4], 0, 6)?; // 0 = Sunday

    let mut cur_min = (now_unix_secs() / 60) + 1;
    let mut next_runs = Vec::with_capacity(count);
    let max_scan = 366 * 24 * 60 * 2i64;
    for _ in 0..max_scan {
        let secs = cur_min * 60;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400);
        let hour = (sod / 3600) as usize;
        let minute = ((sod % 3600) / 60) as usize;
        let dow = ((days + 4).rem_euclid(7)) as usize; // 1970-01-01 = Thu (4)
        let (y, m, d) = civil_from_days(days);
        if mins[minute] && hrs[hour] && doms[d as usize] && mons[m as usize] && dows[dow] {
            next_runs.push(Value::from(format!("{:04}-{:02}-{:02}T{:02}:{:02}:00Z", y, m, d, hour, minute)));
            if next_runs.len() >= count {
                break;
            }
        }
        cur_min += 1;
    }

    Ok(obj(vec![
        ("expression", Value::from(expr)),
        ("fields", obj(vec![
            ("minute", Value::from(fields[0])),
            ("hour", Value::from(fields[1])),
            ("day_of_month", Value::from(fields[2])),
            ("month", Value::from(fields[3])),
            ("day_of_week", Value::from(fields[4])),
        ])),
        ("next_utc", Value::Arr(next_runs)),
    ]))
}

// ---------------------------------------------------------------------------
// Unit converter
// ---------------------------------------------------------------------------

fn unit_factor(u: &str) -> Option<(&'static str, f64)> {
    match u {
        // Length (base: meter)
        "mm" => Some(("length", 0.001)), "cm" => Some(("length", 0.01)), "m" | "meter" | "meters" => Some(("length", 1.0)),
        "km" => Some(("length", 1000.0)), "in" | "inch" => Some(("length", 0.0254)), "ft" | "foot" | "feet" => Some(("length", 0.3048)),
        "yd" | "yard" => Some(("length", 0.9144)), "mi" | "mile" | "miles" => Some(("length", 1609.344)),
        // Mass (base: kg)
        "mg" => Some(("mass", 1e-6)), "g" | "gram" | "grams" => Some(("mass", 0.001)), "kg" => Some(("mass", 1.0)),
        "t" | "tonne" => Some(("mass", 1000.0)), "oz" => Some(("mass", 0.028_349_523_125)), "lb" | "lbs" => Some(("mass", 0.453_592_37)),
        // Data size (base: byte)
        "b" | "byte" | "bytes" => Some(("bytes", 1.0)),
        "kb" => Some(("bytes", 1e3)), "mb" => Some(("bytes", 1e6)), "gb" => Some(("bytes", 1e9)), "tb" => Some(("bytes", 1e12)),
        "kib" => Some(("bytes", 1024.0)), "mib" => Some(("bytes", 1_048_576.0)), "gib" => Some(("bytes", 1_073_741_824.0)), "tib" => Some(("bytes", 1_099_511_627_776.0)),
        // Time (base: second)
        "ns" => Some(("time", 1e-9)), "us" => Some(("time", 1e-6)), "ms" => Some(("time", 1e-3)),
        "s" | "sec" => Some(("time", 1.0)), "min" => Some(("time", 60.0)), "h" | "hr" | "hour" => Some(("time", 3600.0)),
        "d" | "day" => Some(("time", 86400.0)), "w" | "week" => Some(("time", 604800.0)),
        // Speed (base: m/s)
        "m/s" => Some(("speed", 1.0)), "km/h" | "kph" => Some(("speed", 1.0 / 3.6)), "mph" => Some(("speed", 0.447_04)), "kn" | "knot" => Some(("speed", 0.514_444)),
        // Volume (base: liter)
        "ml" => Some(("volume", 0.001)), "l" | "liter" => Some(("volume", 1.0)), "gal" => Some(("volume", 3.785_411_784)),
        // Area (base: m^2)
        "m2" => Some(("area", 1.0)), "km2" => Some(("area", 1e6)), "ft2" => Some(("area", 0.092_903_04)), "acre" => Some(("area", 4046.856_422_4)),
        // Pressure (base: Pa)
        "pa" => Some(("pressure", 1.0)), "kpa" => Some(("pressure", 1000.0)), "bar" => Some(("pressure", 100_000.0)), "psi" => Some(("pressure", 6894.757_293)),
        _ => None,
    }
}

fn convert_temp(val: f64, from: &str, to: &str) -> Result<f64, ToolError> {
    let c = match from {
        "c" | "celsius" => val,
        "f" | "fahrenheit" => (val - 32.0) * 5.0 / 9.0,
        "k" | "kelvin" => val - 273.15,
        _ => return Err(ToolError::invalid_param("from", format!("unknown temp unit '{}'", from))),
    };
    match to {
        "c" | "celsius" => Ok(c),
        "f" | "fahrenheit" => Ok(c * 9.0 / 5.0 + 32.0),
        "k" | "kelvin" => Ok(c + 273.15),
        _ => Err(ToolError::invalid_param("to", format!("unknown temp unit '{}'", to))),
    }
}

fn t_unit_convert(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let val = args.get("value").and_then(|v| v.as_f64()).ok_or_else(|| ToolError::invalid_param("value", "missing numeric 'value'"))?;
    let from = req_str(args, "from")?.to_ascii_lowercase();
    let to = req_str(args, "to")?.to_ascii_lowercase();
    let is_temp = |u: &str| matches!(u, "c" | "celsius" | "f" | "fahrenheit" | "k" | "kelvin");
    let out = if is_temp(&from) && is_temp(&to) {
        convert_temp(val, &from, &to)?
    } else {
        let (fc, ff) = unit_factor(&from).ok_or_else(|| ToolError::invalid_param("from", format!("unknown unit '{}'", from)))?;
        let (tc, tf) = unit_factor(&to).ok_or_else(|| ToolError::invalid_param("to", format!("unknown unit '{}'", to)))?;
        if fc != tc {
            return Err(ToolError::invalid(format!("incompatible unit categories: {} ({}) vs {} ({})", from, fc, to, tc)));
        }
        val * ff / tf
    };
    Ok(obj(vec![
        ("value", Value::from(out)),
        ("from", Value::from(from)),
        ("to", Value::from(to)),
    ]))
}

// ---------------------------------------------------------------------------
// Color converter + WCAG contrast ratio
// ---------------------------------------------------------------------------

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (rf, gf, bf) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let d = max - min;
    let l = (max + min) / 2.0;
    if d == 0.0 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = d / (1.0 - (2.0 * l - 1.0).abs());
    let h = if (max - rf).abs() < 1e-9 {
        ((gf - bf) / d).rem_euclid(6.0)
    } else if (max - gf).abs() < 1e-9 {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    (h * 60.0, s * 100.0, l * 100.0)
}

fn rel_luminance(r: u8, g: u8, b: u8) -> f64 {
    let lin = |c: u8| {
        let v = c as f64 / 255.0;
        if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

fn t_color_convert(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = req_str(args, "color")?;
    let c = parse_hex_color(input)?;
    let (h, s, l) = rgb_to_hsl(c[0], c[1], c[2]);
    let lum = rel_luminance(c[0], c[1], c[2]);
    let mut pairs = vec![
        ("hex", Value::from(hex_color(c))),
        ("rgb", Value::from(format!("rgb({}, {}, {})", c[0], c[1], c[2]))),
        ("hsl", Value::from(format!("hsl({:.0}, {:.0}%, {:.0}%)", h.round(), s.round(), l.round()))),
        ("r", Value::from(c[0])),
        ("g", Value::from(c[1])),
        ("b", Value::from(c[2])),
        ("luminance", Value::float((lum * 10000.0).round() / 10000.0)),
    ];
    if let Some(bg_s) = opt_str(args, "compare") {
        let bg = parse_hex_color(bg_s)?;
        let bl = rel_luminance(bg[0], bg[1], bg[2]);
        let (hi, lo) = if lum > bl { (lum, bl) } else { (bl, lum) };
        let ratio = (hi + 0.05) / (lo + 0.05);
        pairs.push(("contrast_ratio", Value::float((ratio * 100.0).round() / 100.0)));
        pairs.push(("wcag_aa", Value::Bool(ratio >= 4.5)));
        pairs.push(("wcag_aaa", Value::Bool(ratio >= 7.0)));
    }
    Ok(obj(pairs))
}

// ---------------------------------------------------------------------------
// Generic password AES-256 encrypt / decrypt (reuses zip_crypto!)
// ---------------------------------------------------------------------------

const ENC_MAGIC: &[u8; 4] = b"AE25";

fn t_crypto_encrypt(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let data = input_bytes(ctx, args)?;
    let password = req_str(args, "password")?;
    let cipher = zip_crypto::aes256_encrypt(&data, password.as_bytes());
    let mut out = Vec::with_capacity(4 + cipher.len());
    out.extend_from_slice(ENC_MAGIC);
    out.extend_from_slice(&cipher);
    finish_bytes(ctx, args, &out)
}

fn t_crypto_decrypt(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let data = input_bytes(ctx, args)?;
    let password = req_str(args, "password")?;
    if data.len() < 4 || &data[..4] != ENC_MAGIC {
        return Err(ToolError::parse("invalid encrypted payload (missing AE25 header)"));
    }
    let plain = zip_crypto::aes256_decrypt(&data[4..], password.as_bytes(), 3).map_err(ToolError::parse)?;
    if let Some(p) = opt_str(args, "output_path") {
        let abs = ctx.resolve_write(p)?;
        ctx.write_bytes(&abs, &plain)?;
        return Ok(obj(vec![
            ("output_path", Value::from(abs.display().to_string())),
            ("bytes", Value::from(plain.len())),
            ("sha256", Value::from(sha256_hex(&plain))),
        ]));
    }
    match String::from_utf8(plain.clone()) {
        Ok(s) => Ok(obj(vec![("text", Value::from(s)), ("bytes", Value::from(plain.len()))])),
        Err(_) => Ok(b64_result(&plain)),
    }
}

// ---------------------------------------------------------------------------
// IPv4 CIDR helper (wraps hocos_codecs::url)
// ---------------------------------------------------------------------------

fn t_net_cidr(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let cidr = req_str(args, "cidr")?;
    let (start, end, count) = url::ipv4_cidr_range(cidr).map_err(ToolError::invalid)?;
    let mut pairs = vec![
        ("cidr", Value::from(cidr)),
        ("network", Value::from(start.to_string())),
        ("broadcast", Value::from(end.to_string())),
        ("addresses", Value::from(count)),
        ("usable_hosts", Value::from(count.saturating_sub(2))),
    ];
    if let Some(ip) = opt_str(args, "ip") {
        let inside = url::cidr_contains(cidr, ip).map_err(ToolError::invalid)?;
        pairs.push(("ip", Value::from(ip)));
        pairs.push(("contains", Value::Bool(inside)));
    }
    Ok(obj(pairs))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("jwt.decode", "crypto", "Decode a JWT header, payload, and expiration status (no signature check)")
            .param(Param::any("input", "JWT string").optional())
            .param(Param::string("input_path", "file containing JWT").optional())
            .permission(Permission::Read)
            .keywords(&["jwt", "decode jwt", "token", "claims", "exp"])
            .returns("{header, payload, expired, expires_in_secs}")
            .handler(t_jwt_decode),
        Tool::new("jwt.verify", "crypto", "Verify an HS256 JWT signature and expiration")
            .param(Param::any("input", "JWT string").optional())
            .param(Param::string("input_path", "file containing JWT").optional())
            .param(Param::string("secret", "HMAC-SHA256 signing secret"))
            .permission(Permission::Read)
            .keywords(&["jwt", "verify jwt", "hs256", "signature"])
            .returns("{valid, signature_valid, expired, alg, payload}")
            .handler(t_jwt_verify),
        Tool::new("parse.env", "parse", "Parse a .env / dotenv file and optionally diff against .env.example")
            .param(Param::any("input", "dotenv content").optional())
            .param(Param::string("input_path", ".env file path").optional())
            .param(Param::string("example_path", "optional .env.example path to diff missing/extra keys").optional())
            .permission(Permission::Read)
            .keywords(&["env", "dotenv", ".env", "parse env", "diff env"])
            .returns("{count, vars, missing_from_env?, extra_in_env?}")
            .handler(t_parse_env),
        Tool::new("cron.parse", "date", "Parse a 5-field cron expression and compute next N UTC fire times")
            .param(Param::string("expression", "5-field cron, e.g. '*/15 * * * *'"))
            .param(Param::integer("next", "number of upcoming timestamps").default(5).min(1.0).max(20.0))
            .permission(Permission::Read)
            .keywords(&["cron", "schedule", "next run", "crontab"])
            .returns("{expression, fields, next_utc}")
            .handler(t_cron_parse),
        Tool::new("unit.convert", "math", "Convert units: length, mass, bytes (KB/KiB/MB/MiB), temp, time, speed, area, volume, pressure")
            .param(Param::number("value", "numeric value"))
            .param(Param::string("from", "source unit, e.g. km, lb, mib, f"))
            .param(Param::string("to", "target unit, e.g. mi, kg, mb, c"))
            .permission(Permission::Read)
            .keywords(&["unit", "convert", "length", "weight", "temperature", "bytes", "mb", "gib"])
            .returns("{value, from, to}")
            .handler(t_unit_convert),
        Tool::new("color.convert", "image", "Convert colors (#HEX/named) to RGB/HSL/luminance + optional WCAG contrast ratio")
            .param(Param::string("color", "hex (#RRGGBB) or named color"))
            .param(Param::string("compare", "optional background color for WCAG AA/AAA contrast").optional())
            .permission(Permission::Read)
            .keywords(&["color", "hex", "rgb", "hsl", "wcag", "contrast"])
            .returns("{hex, rgb, hsl, luminance, contrast_ratio?, wcag_aa?, wcag_aaa?}")
            .handler(t_color_convert),
        Tool::new("crypto.encrypt", "crypto", "Encrypt text or files with password (AES-256-CTR + PBKDF2 + HMAC-SHA1-80)")
            .param(Param::any("input", "plaintext").optional())
            .param(Param::string("input_path", "file to encrypt").optional())
            .param(Param::string("input_base64", "binary base64 input").optional())
            .param(Param::string("password", "encryption password"))
            .param(Param::string("output_path", "destination encrypted file").optional())
            .permission(Permission::Read)
            .keywords(&["encrypt", "aes256", "password", "secret"])
            .returns("{output_path|base64, bytes, sha256}")
            .handler(t_crypto_encrypt),
        Tool::new("crypto.decrypt", "crypto", "Decrypt AE25 AES-256 encrypted text or files with password")
            .param(Param::any("input", "encrypted input").optional())
            .param(Param::string("input_path", "encrypted file").optional())
            .param(Param::string("input_base64", "encrypted base64 payload").optional())
            .param(Param::string("password", "decryption password"))
            .param(Param::string("output_path", "destination decrypted file").optional())
            .permission(Permission::Read)
            .keywords(&["decrypt", "aes256", "password", "secret"])
            .returns("{output_path|text|base64, bytes}")
            .handler(t_crypto_decrypt),
        Tool::new("net.cidr", "net", "Inspect IPv4 CIDR subnet range, host count, and IP membership")
            .param(Param::string("cidr", "IPv4 CIDR block, e.g. 192.168.1.0/24"))
            .param(Param::string("ip", "optional IPv4 address to test membership").optional())
            .permission(Permission::Read)
            .keywords(&["cidr", "subnet", "ip", "netmask", "range"])
            .returns("{cidr, network, broadcast, addresses, usable_hosts, contains?}")
            .handler(t_net_cidr),
    ]
}
