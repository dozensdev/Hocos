//! Additional daily utilities: TOTP (RFC 6238), ULID, NanoID,
//! iCalendar (.ics) parser, vCard (.vcf) parser, and lorem ipsum generator.

use crate::common::*;
use hocos_codecs::zip_crypto;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

// ---------------------------------------------------------------------------
// Base32 + TOTP (RFC 6238)
// ---------------------------------------------------------------------------

fn base32_decode(input: &str) -> Result<Vec<u8>, ToolError> {
    let mut buf = 0u64;
    let mut bits = 0u32;
    let mut out = Vec::new();
    for ch in input.bytes() {
        if ch == b'=' || ch == b' ' || ch == b'-' {
            continue;
        }
        let val = match ch.to_ascii_uppercase() {
            b'A'..=b'Z' => ch.to_ascii_uppercase() - b'A',
            b'2'..=b'7' => ch - b'2' + 26,
            _ => return Err(ToolError::parse(format!("invalid Base32 character '{}'", ch as char))),
        };
        buf = (buf << 5) | (val as u64);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

fn totp_at(secret: &[u8], unix_secs: u64, step: u64, digits: u32) -> String {
    let counter = (unix_secs / step).to_be_bytes();
    let mac = zip_crypto::hmac_sha1(secret, &counter);
    let offset = (mac[19] & 0x0F) as usize;
    let bin = ((mac[offset] as u32 & 0x7F) << 24)
        | ((mac[offset + 1] as u32) << 16)
        | ((mac[offset + 2] as u32) << 8)
        | (mac[offset + 3] as u32);
    let modulo = 10u32.pow(digits);
    format!("{:0width$}", bin % modulo, width = digits as usize)
}

fn t_totp(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let secret_b32 = req_str(args, "secret")?;
    let secret = base32_decode(secret_b32)?;
    let digits = opt_u64(args, "digits", 6).clamp(6, 8) as u32;
    let step = opt_u64(args, "period", 30).max(1);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let ts = args.get("timestamp").and_then(|v| v.as_u64()).unwrap_or(now);
    let code = totp_at(&secret, ts, step, digits);
    let mut pairs = vec![
        ("code", Value::from(code.as_str())),
        ("remaining_secs", Value::from(step - (ts % step))),
        ("period", Value::from(step)),
    ];
    if let Some(verify) = opt_str(args, "verify") {
        let prev = totp_at(&secret, ts.saturating_sub(step), step, digits);
        let next = totp_at(&secret, ts + step, step, digits);
        let ok = verify == code || verify == prev || verify == next;
        pairs.push(("valid", Value::Bool(ok)));
    }
    Ok(obj(pairs))
}

// ---------------------------------------------------------------------------
// ULID & NanoID
// ---------------------------------------------------------------------------

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn encode_ulid(ts_ms: u64, rand: &[u8; 10]) -> String {
    let mut out = [0u8; 26];
    let mut t = ts_ms;
    for i in (0..10).rev() {
        out[i] = CROCKFORD[(t & 31) as usize];
        t >>= 5;
    }
    let mut r_val = 0u128;
    for &b in rand {
        r_val = (r_val << 8) | (b as u128);
    }
    for i in (10..26).rev() {
        out[i] = CROCKFORD[(r_val & 31) as usize];
        r_val >>= 5;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn t_ulid(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let count = opt_u64(args, "count", 1).clamp(1, 100) as usize;
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let mut ids = Vec::with_capacity(count);
    for _ in 0..count {
        let mut r = [0u8; 10];
        zip_crypto::fill_salt(&mut r);
        ids.push(Value::from(encode_ulid(ms, &r)));
    }
    if count == 1 {
        Ok(obj(vec![("ulid", ids[0].clone())]))
    } else {
        Ok(obj(vec![("count", Value::from(count)), ("ulids", Value::Arr(ids))]))
    }
}

fn t_nanoid(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let len = opt_u64(args, "length", 21).clamp(4, 128) as usize;
    let count = opt_u64(args, "count", 1).clamp(1, 100) as usize;
    let alphabet: Vec<char> = opt_str(args, "alphabet")
        .unwrap_or("useandom-26T198340PX75pxJACKVERYMINDBUSHWOLF_GQZbfghjklqvwyzrict")
        .chars()
        .collect();
    if alphabet.is_empty() {
        return Err(ToolError::invalid_param("alphabet", "alphabet cannot be empty"));
    }
    let mut ids = Vec::with_capacity(count);
    let mut rand = vec![0u8; len];
    for _ in 0..count {
        zip_crypto::fill_salt(&mut rand);
        let id: String = rand.iter().map(|&b| alphabet[(b as usize) % alphabet.len()]).collect();
        ids.push(Value::from(id));
    }
    if count == 1 {
        Ok(obj(vec![("id", ids[0].clone())]))
    } else {
        Ok(obj(vec![("count", Value::from(count)), ("ids", Value::Arr(ids))]))
    }
}

// ---------------------------------------------------------------------------
// Line unfolding for iCalendar (.ics) & vCard (.vcf)
// ---------------------------------------------------------------------------

fn unfold_lines(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.replace("\r\n", "\n").lines() {
        if (raw.starts_with(' ') || raw.starts_with('\t')) && !out.is_empty() {
            if let Some(last) = out.last_mut() {
                last.push_str(&raw[1..]);
            }
        } else {
            out.push(raw.to_string());
        }
    }
    out
}

fn t_parse_ics(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let mut events = Vec::new();
    let mut cur: Option<Vec<(String, Value)>> = None;
    for line in unfold_lines(&text) {
        let t = line.trim();
        if t.eq_ignore_ascii_case("BEGIN:VEVENT") {
            cur = Some(Vec::new());
        } else if t.eq_ignore_ascii_case("END:VEVENT") {
            if let Some(ev) = cur.take() {
                events.push(Value::obj_owned(ev));
            }
        } else if let Some(ref mut ev) = cur {
            if let Some((k, v)) = t.split_once(':') {
                let key = k.split(';').next().unwrap_or(k).to_ascii_lowercase();
                ev.push((key, Value::from(v.replace("\\n", "\n").replace("\\,", ","))));
            }
        }
    }
    Ok(obj(vec![("count", Value::from(events.len())), ("events", Value::Arr(events))]))
}

fn t_parse_vcard(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let mut contacts = Vec::new();
    let mut cur: Option<Vec<(String, Value)>> = None;
    for line in unfold_lines(&text) {
        let t = line.trim();
        if t.eq_ignore_ascii_case("BEGIN:VCARD") {
            cur = Some(Vec::new());
        } else if t.eq_ignore_ascii_case("END:VCARD") {
            if let Some(c) = cur.take() {
                contacts.push(Value::obj_owned(c));
            }
        } else if let Some(ref mut c) = cur {
            if let Some((k, v)) = t.split_once(':') {
                let key = k.split(';').next().unwrap_or(k).to_ascii_lowercase();
                c.push((key, Value::from(v)));
            }
        }
    }
    Ok(obj(vec![("count", Value::from(contacts.len())), ("contacts", Value::Arr(contacts))]))
}

// ---------------------------------------------------------------------------
// Lorem ipsum generator
// ---------------------------------------------------------------------------

const LOREM_WORDS: &[&str] = &[
    "lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit",
    "sed", "do", "eiusmod", "tempor", "incididunt", "ut", "labore", "et", "dolore",
    "magna", "aliqua", "enim", "ad", "minim", "veniam", "quis", "nostrud", "exercitation",
    "ullamco", "laboris", "nisi", "aliquip", "ex", "ea", "commodo", "consequat",
];

fn t_lorem(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let unit = opt_str(args, "unit").unwrap_or("paragraphs").to_ascii_lowercase();
    let count = opt_u64(args, "count", 2).clamp(1, 200) as usize;
    let text = match unit.as_str() {
        "words" | "word" => (0..count).map(|i| LOREM_WORDS[i % LOREM_WORDS.len()]).collect::<Vec<_>>().join(" "),
        "sentences" | "sentence" => (0..count)
            .map(|s| {
                let start = (s * 7) % LOREM_WORDS.len();
                let mut words: Vec<String> = (0..10).map(|i| LOREM_WORDS[(start + i) % LOREM_WORDS.len()].to_string()).collect();
                if let Some(first) = words.first_mut() {
                    let mut chars = first.chars();
                    if let Some(c) = chars.next() {
                        *first = format!("{}{}", c.to_ascii_uppercase(), chars.as_str());
                    }
                }
                format!("{}.", words.join(" "))
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => (0..count)
            .map(|p| {
                let base = p * 5;
                (0..3)
                    .map(|s| {
                        let start = (base + s * 7) % LOREM_WORDS.len();
                        let mut words: Vec<String> = (0..12).map(|i| LOREM_WORDS[(start + i) % LOREM_WORDS.len()].to_string()).collect();
                        if let Some(first) = words.first_mut() {
                            let mut chars = first.chars();
                            if let Some(c) = chars.next() {
                                *first = format!("{}{}", c.to_ascii_uppercase(), chars.as_str());
                            }
                        }
                        format!("{}.", words.join(" "))
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    Ok(obj(vec![("text", Value::from(text)), ("unit", Value::from(unit)), ("count", Value::from(count))]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("crypto.totp", "crypto", "Generate or verify an RFC 6238 TOTP 2FA code from a Base32 secret")
            .param(Param::string("secret", "Base32 TOTP secret"))
            .param(Param::integer("digits", "6 to 8 digits").default(6).min(6.0).max(8.0))
            .param(Param::integer("period", "step period in seconds").default(30).min(1.0))
            .param(Param::integer("timestamp", "optional Unix timestamp override").optional())
            .param(Param::string("verify", "optional code to verify (±1 step window)").optional())
            .permission(Permission::Read)
            .keywords(&["totp", "otp", "2fa", "authenticator", "mfa"])
            .returns("{code, remaining_secs, period, valid?}")
            .handler(t_totp),
        Tool::new("crypto.ulid", "crypto", "Generate sortable 26-char Crockford Base32 ULID(s)")
            .param(Param::integer("count", "number of ULIDs").default(1).min(1.0).max(100.0))
            .permission(Permission::Read)
            .keywords(&["ulid", "id", "sortable id", "unique"])
            .returns("{ulid} or {count, ulids}")
            .handler(t_ulid),
        Tool::new("crypto.nanoid", "crypto", "Generate compact URL-safe NanoID(s)")
            .param(Param::integer("length", "ID length").default(21).min(4.0).max(128.0))
            .param(Param::integer("count", "number of IDs").default(1).min(1.0).max(100.0))
            .param(Param::string("alphabet", "custom character alphabet").optional())
            .permission(Permission::Read)
            .keywords(&["nanoid", "id", "short id", "token"])
            .returns("{id} or {count, ids}")
            .handler(t_nanoid),
        Tool::new("parse.ics", "parse", "Parse iCalendar (.ics) VEVENT entries into JSON")
            .param(Param::any("input", "ICS content").optional())
            .param(Param::string("input_path", ".ics file path").optional())
            .permission(Permission::Read)
            .keywords(&["ics", "ical", "calendar", "event"])
            .returns("{count, events}")
            .handler(t_parse_ics),
        Tool::new("parse.vcard", "parse", "Parse vCard (.vcf) contact cards into JSON")
            .param(Param::any("input", "vCard content").optional())
            .param(Param::string("input_path", ".vcf file path").optional())
            .permission(Permission::Read)
            .keywords(&["vcard", "vcf", "contact"])
            .returns("{count, contacts}")
            .handler(t_parse_vcard),
        Tool::new("text.lorem", "text", "Generate lorem ipsum placeholder words, sentences, or paragraphs")
            .param(Param::string("unit", "words, sentences, or paragraphs").values(&["words", "sentences", "paragraphs"]).default("paragraphs"))
            .param(Param::integer("count", "number of units").default(2).min(1.0).max(200.0))
            .permission(Permission::Read)
            .keywords(&["lorem", "ipsum", "placeholder", "dummy text"])
            .returns("{text, unit, count}")
            .handler(t_lorem),
    ]
}
