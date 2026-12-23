//! Pure-Rust output condensation pipeline and safety contract.
//!
//! Clean-room implementation inspired by token-saving output filters.
//! Every transform declares lossiness, idempotence, and recovery metadata.
//! Structured conversions return `Outcome::ShortCircuit` so downstream
//! line-truncation cannot slice JSON/TOON payloads mid-line.

use crate::cmd_condense;
use crate::html;
use crate::toon;
use std::collections::BTreeSet;

pub const DEFAULT_HEAD_LINES: usize = 50;
pub const DEFAULT_TAIL_LINES: usize = 200;
pub const DEFAULT_MAX_LINE_CHARS: usize = 2000;
pub const BASE64_MIN_RUN: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    None,
    Recall,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Continue(String),
    ShortCircuit(String),
    Skip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MethodInfo {
    pub name: &'static str,
    pub lossy: bool,
    pub idempotent: bool,
    pub recovery: Recovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CondenseMode {
    Auto,
    Term,
    Json,
    Web,
    Matches,
    Lockfile,
    Cargo,
    Clippy,
    Pytest,
    Jest,
    GoTest,
    Tsc,
    GitStatus,
    GitDiff,
    None,
}

impl CondenseMode {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "term" | "terminal" | "shell" => Ok(Self::Term),
            "json" => Ok(Self::Json),
            "web" | "html" | "markdown" | "md" => Ok(Self::Web),
            "matches" | "grep" | "rg" => Ok(Self::Matches),
            "lockfile" | "lock" => Ok(Self::Lockfile),
            "cargo" | "cargo_test" | "cargo-test" => Ok(Self::Cargo),
            "clippy" => Ok(Self::Clippy),
            "pytest" => Ok(Self::Pytest),
            "jest" | "vitest" => Ok(Self::Jest),
            "go_test" | "go-test" | "gotest" => Ok(Self::GoTest),
            "tsc" | "typescript" => Ok(Self::Tsc),
            "git_status" | "git-status" => Ok(Self::GitStatus),
            "git_diff" | "git-diff" | "diff" => Ok(Self::GitDiff),
            "none" | "raw" => Ok(Self::None),
            other => Err(format!(
                "unknown condense mode '{}' (valid: auto, term, json, web, matches, lockfile, cargo, clippy, pytest, jest, go_test, tsc, git_status, git_diff, none)",
                other
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Term => "term",
            Self::Json => "json",
            Self::Web => "web",
            Self::Matches => "matches",
            Self::Lockfile => "lockfile",
            Self::Cargo => "cargo",
            Self::Clippy => "clippy",
            Self::Pytest => "pytest",
            Self::Jest => "jest",
            Self::GoTest => "go_test",
            Self::Tsc => "tsc",
            Self::GitStatus => "git_status",
            Self::GitDiff => "git_diff",
            Self::None => "none",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CondenseOpts {
    pub head_lines: usize,
    pub tail_lines: usize,
    pub max_line_chars: usize,
}

impl Default for CondenseOpts {
    fn default() -> Self {
        Self {
            head_lines: DEFAULT_HEAD_LINES,
            tail_lines: DEFAULT_TAIL_LINES,
            max_line_chars: DEFAULT_MAX_LINE_CHARS,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CondenseReport {
    pub text: String,
    pub mode: &'static str,
    pub methods: Vec<&'static str>,
    pub raw_bytes: usize,
    pub emitted_bytes: usize,
    pub est_tokens_saved: i64,
    pub short_circuited: bool,
}

pub fn estimate_tokens(s: &str) -> usize {
    s.len().div_ceil(4)
}

pub fn method_info(name: &str) -> Option<MethodInfo> {
    let info = match name {
        "ansi" => MethodInfo { name: "ansi", lossy: false, idempotent: true, recovery: Recovery::None },
        "progress" => MethodInfo { name: "progress", lossy: true, idempotent: true, recovery: Recovery::None },
        "dedup" => MethodInfo { name: "dedup", lossy: false, idempotent: true, recovery: Recovery::None },
        "base64-elide" => MethodInfo { name: "base64-elide", lossy: true, idempotent: true, recovery: Recovery::Recall },
        "grep-group" => MethodInfo { name: "grep-group", lossy: false, idempotent: true, recovery: Recovery::None },
        "web-md" => MethodInfo { name: "web-md", lossy: true, idempotent: true, recovery: Recovery::None },
        "md-slim" => MethodInfo { name: "md-slim", lossy: true, idempotent: true, recovery: Recovery::None },
        "toon" => MethodInfo { name: "toon", lossy: false, idempotent: true, recovery: Recovery::None },
        "lockfile" => MethodInfo { name: "lockfile", lossy: true, idempotent: true, recovery: Recovery::Recall },
        "cap" => MethodInfo { name: "cap", lossy: true, idempotent: false, recovery: Recovery::Recall },
        _ => return None,
    };
    Some(info)
}

pub fn chain_names(mode: CondenseMode) -> &'static [&'static str] {
    match mode {
        CondenseMode::Term => &["ansi", "progress", "dedup", "base64-elide", "cap"],
        CondenseMode::Json => &["base64-elide", "toon"],
        CondenseMode::Web => &["ansi", "base64-elide", "web-md", "toon", "md-slim"],
        CondenseMode::Matches => &["grep-group"],
        CondenseMode::Lockfile => &["lockfile"],
        _ => &[],
    }
}

/// Strip ANSI CSI, OSC, and simple 2-byte ESC sequences.
pub fn strip_ansi(input: &str) -> String {
    if !input.as_bytes().contains(&0x1b) {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                b'[' => {
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'(' | b')' | b'*' | b'+' => {
                    i = (i + 2).min(bytes.len());
                }
                _ => {
                    i += 1;
                }
            }
        } else {
            let start = i;
            i += 1;
            while i < bytes.len() && bytes[i] != 0x1b {
                i += 1;
            }
            out.push_str(&input[start..i]);
        }
    }
    out
}

/// Collapse `\r` terminal progress bar overwrites to the last non-empty segment.
pub fn collapse_progress(input: &str) -> String {
    if !input.contains('\r') {
        return input.to_string();
    }
    let norm = input.replace("\r\n", "\n");
    let trailing_nl = norm.ends_with('\n');
    let mut lines = Vec::new();
    for line in norm.split('\n') {
        if line.contains('\r') {
            let kept = line.rsplit('\r').find(|seg| !seg.trim().is_empty()).unwrap_or("");
            lines.push(kept);
        } else {
            lines.push(line);
        }
    }
    let mut out = lines.join("\n");
    if trailing_nl && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Collapse >= 3 identical adjacent non-blank lines into `line\n[xN]`.
pub fn dedup_adjacent(input: &str) -> String {
    let trailing_nl = input.ends_with('\n');
    let lines: Vec<&str> = input.lines().collect();
    if lines.len() < 3 {
        return input.to_string();
    }
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let cur = lines[i];
        let mut j = i + 1;
        while j < lines.len() && lines[j] == cur {
            j += 1;
        }
        let count = j - i;
        if count >= 3 && !cur.trim().is_empty() {
            out.push(cur.to_string());
            out.push(format!("[x{}]", count));
        } else {
            for line in &lines[i..j] {
                out.push((*line).to_string());
            }
        }
        i = j;
    }
    let mut joined = out.join("\n");
    if trailing_nl {
        joined.push('\n');
    }
    joined
}

fn is_b64_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_')
}

fn is_real_base64_run(slice: &[u8]) -> bool {
    if slice.len() < BASE64_MIN_RUN || slice.len() % 4 != 0 {
        return false;
    }
    let mut has_upper = false;
    let mut has_lower = false;
    let mut has_digit = false;
    for &b in slice {
        if b.is_ascii_uppercase() {
            has_upper = true;
        } else if b.is_ascii_lowercase() {
            has_lower = true;
        } else if b.is_ascii_digit() {
            has_digit = true;
        }
        if has_upper && has_lower && has_digit {
            return true;
        }
    }
    false
}

/// Replace `data:<mime>;base64,...` URIs and >= 1024-char real base64 runs
/// with compact placeholders. Avoids mangling hex dumps or long numbers.
pub fn elide_base64(input: &str) -> String {
    if input.len() < 64 {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        // Check `data:<mime>;base64,`
        if bytes[i] == b'd' && input[i..].starts_with("data:") {
            let rest = &input[i + 5..];
            if let Some(marker) = rest.find(";base64,") {
                if marker <= 80 {
                    let mime = &rest[..marker];
                    let payload_start = i + 5 + marker + 8;
                    let mut end = payload_start;
                    while end < bytes.len() && is_b64_byte(bytes[end]) {
                        end += 1;
                    }
                    let plen = end - payload_start;
                    if plen >= 128 {
                        let kb = (plen * 3 / 4).div_ceil(1024).max(1);
                        let label = if mime.is_empty() { "data" } else { mime };
                        out.push_str(&format!("[base64 {}, {} KB elided]", label, kb));
                        i = end;
                        continue;
                    }
                }
            }
        }
        if is_b64_byte(bytes[i]) {
            let start = i;
            while i < bytes.len() && is_b64_byte(bytes[i]) {
                i += 1;
            }
            let slice = &bytes[start..i];
            if is_real_base64_run(slice) {
                let kb = (slice.len() * 3 / 4).div_ceil(1024).max(1);
                out.push_str(&format!("[base64, {} KB elided]", kb));
            } else {
                out.push_str(&input[start..i]);
            }
        } else {
            let start = i;
            i += 1;
            while i < bytes.len() && !is_b64_byte(bytes[i]) && bytes[i] != b'd' {
                i += 1;
            }
            out.push_str(&input[start..i]);
        }
    }
    out
}

fn parse_grep_line(line: &str) -> Option<(&str, &str, &str)> {
    // Handle Windows drive letter prefix like `C:\foo\bar.rs:12:content`.
    let bytes = line.as_bytes();
    let search_from = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        3
    } else {
        0
    };
    let c1 = search_from + line[search_from..].find(':')?;
    let path = &line[..c1];
    if path.is_empty() {
        return None;
    }
    let after1 = &line[c1 + 1..];
    let c2 = after1.find(':')?;
    let lineno = &after1[..c2];
    if lineno.is_empty() || !lineno.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let content = &after1[c2 + 1..];
    Some((path, lineno, content))
}

/// Group `path:line:content` matches by file.
/// Faithful: returns `None` if any non-empty line fails to parse.
pub fn grep_group(input: &str) -> Option<String> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: std::collections::HashMap<String, Vec<(String, String)>> =
        std::collections::HashMap::new();
    let mut total = 0usize;
    for line in input.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let (path, lineno, content) = parse_grep_line(line)?;
        if !groups.contains_key(path) {
            order.push(path.to_string());
        }
        groups
            .entry(path.to_string())
            .or_default()
            .push((lineno.to_string(), content.to_string()));
        total += 1;
    }
    if total < 2 {
        return None;
    }
    let mut out = format!("{} matches in {} files:\n", total, order.len());
    for path in &order {
        let hits = &groups[path];
        out.push_str(&format!("[file] {} ({}):\n", path, hits.len()));
        for (ln, content) in hits {
            out.push_str(&format!("  {}: {}\n", ln, content));
        }
    }
    if out.ends_with('\n') && !input.ends_with('\n') {
        out.pop();
    }
    Some(out)
}

/// Sniff HTML tag density in the first 1 KB before running HTML->Markdown.
pub fn looks_like_html(input: &str) -> bool {
    let mut end = input.len().min(1024);
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let head = &input[..end];
    let lower = head.to_ascii_lowercase();
    if lower.contains("<!doctype html") || lower.contains("<html") {
        return true;
    }
    let bytes = head.as_bytes();
    let mut tags = 0usize;
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            if bytes[j] == b'/' {
                j += 1;
            }
            if j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'-') {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'>' || bytes[j] == b'/' || bytes[j].is_ascii_whitespace()) {
                    tags += 1;
                    if tags >= 4 {
                        return true;
                    }
                }
            }
        }
        i += 1;
    }
    false
}

pub fn web_md(input: &str) -> Option<String> {
    if !looks_like_html(input) {
        return None;
    }
    let dom = html::parse(input);
    let md = html::to_markdown(&dom);
    if md.trim().is_empty() {
        None
    } else {
        Some(md)
    }
}

const BADGE_HOSTS: &[&str] = &[
    "img.shields.io",
    "badge.fury.io",
    "badgen.net",
    "badges.gitter.im",
    "travis-ci.org",
    "travis-ci.com",
    "codecov.io",
    "coveralls.io",
    "circleci.com",
    "david-dm.org",
    "snyk.io/test",
    "actions/workflows/",
    "shields.io",
];

fn is_badge_url(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    BADGE_HOSTS.iter().any(|h| lower.contains(h))
}

fn strip_html_comments(input: &str) -> String {
    if !input.contains("<!--") {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start + 4..].find("-->") {
            rest = &rest[start + 4 + end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Conservative Markdown slimming: strip HTML comments, CI badge images and
/// badge ref defs, collapse 3+ blank lines to 2. Preserves normal links.
pub fn md_slim(input: &str) -> String {
    let no_comments = strip_html_comments(input);
    let mut out_lines: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;
    for line in no_comments.lines() {
        let trim = line.trim();
        let drop_badge = (trim.starts_with("![") || trim.starts_with("[![")) && is_badge_url(trim)
            || (trim.starts_with('[') && trim.contains("]:") && is_badge_url(trim));
        if drop_badge {
            continue;
        }
        if trim.is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                out_lines.push("");
            }
        } else {
            blank_run = 0;
            out_lines.push(line);
        }
    }
    out_lines.join("\n")
}

/// Content-sniff and summarize lockfiles (`Cargo.lock`, `package-lock.json`,
/// `pnpm-lock.yaml`, `yarn.lock`) into sorted deduplicated `name@version` lines.
pub fn summarize_lockfile(input: &str) -> Option<String> {
    let mut deps: BTreeSet<String> = BTreeSet::new();
    let label: &str;

    if input.contains("[[package]]") && input.contains("name = \"") && input.contains("version = \"") {
        label = "Cargo.lock";
        let mut name: Option<&str> = None;
        for line in input.lines() {
            let t = line.trim();
            if t == "[[package]]" {
                name = None;
            } else if let Some(rest) = t.strip_prefix("name = \"") {
                name = rest.strip_suffix('"');
            } else if let Some(rest) = t.strip_prefix("version = \"") {
                if let (Some(n), Some(v)) = (name.take(), rest.strip_suffix('"')) {
                    deps.insert(format!("{}@{}", n, v));
                }
            }
        }
    } else if input.contains("\"lockfileVersion\"") && input.contains("\"packages\"") {
        label = "package-lock.json";
        if let Ok(val) = hocos_core::json::parse(input) {
            if let Some(pkgs) = val.get("packages").and_then(|v| v.as_obj()) {
                for (k, v) in pkgs {
                    if k.is_empty() {
                        continue;
                    }
                    let name = k.rsplit("node_modules/").next().unwrap_or(k);
                    if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
                        deps.insert(format!("{}@{}", name, ver));
                    }
                }
            } else if let Some(pkgs) = val.get("dependencies").and_then(|v| v.as_obj()) {
                for (k, v) in pkgs {
                    if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
                        deps.insert(format!("{}@{}", k, ver));
                    }
                }
            }
        }
    } else if input.contains("lockfileVersion:") && (input.contains("packages:") || input.contains("snapshots:")) {
        label = "pnpm-lock.yaml";
        let mut in_pkgs = false;
        for line in input.lines() {
            if !line.starts_with(' ') && !line.trim().is_empty() {
                in_pkgs = line.starts_with("packages:") || line.starts_with("snapshots:");
                continue;
            }
            if !in_pkgs {
                continue;
            }
            if line.starts_with("  ") && !line.starts_with("   ") {
                let raw = line.trim().trim_end_matches(':').trim_matches('\'').trim_matches('"');
                let raw = raw.strip_prefix('/').unwrap_or(raw);
                let raw = raw.split('(').next().unwrap_or(raw);
                if let Some(idx) = raw.rfind('@') {
                    if idx > 0 {
                        deps.insert(format!("{}@{}", &raw[..idx], &raw[idx + 1..]));
                    }
                }
            }
        }
    } else if input.contains("yarn lockfile v1") || input.contains("__metadata:") {
        label = "yarn.lock";
        let mut cur_name: Option<String> = None;
        for line in input.lines() {
            if !line.starts_with(' ') && !line.starts_with('#') && line.ends_with(':') {
                let spec = line.trim_end_matches(':').split(',').next().unwrap_or("").trim().trim_matches('"');
                let spec = spec.split("@npm:").next().unwrap_or(spec);
                let idx = spec.rfind('@').unwrap_or(0);
                cur_name = if idx > 0 { Some(spec[..idx].to_string()) } else { None };
            } else if let Some(rest) = line.trim().strip_prefix("version ") {
                let ver = rest.trim().trim_matches('"').trim_start_matches(':').trim();
                if let Some(n) = cur_name.take() {
                    deps.insert(format!("{}@{}", n, ver));
                }
            }
        }
    } else {
        return None;
    }

    if deps.is_empty() {
        return None;
    }
    let mut out = format!("{} ({} packages):\n", label, deps.len());
    for d in deps {
        out.push_str(&d);
        out.push('\n');
    }
    if out.ends_with('\n') {
        out.pop();
    }
    Some(out)
}

/// Tail-biased window cap for runaway terminal logs.
pub fn cap_tail(input: &str, head_lines: usize, tail_lines: usize, max_line_chars: usize) -> String {
    let lines: Vec<&str> = input.lines().collect();
    let needs_window = lines.len() > head_lines + tail_lines + 50;
    let needs_line_cap = lines.iter().any(|l| l.chars().count() > max_line_chars);
    if !needs_window && !needs_line_cap {
        return input.to_string();
    }
    let cap_line = |l: &str| -> String {
        let count = l.chars().count();
        if count > max_line_chars {
            let kept: String = l.chars().take(max_line_chars).collect();
            format!("{} [+{} chars]", kept, count - max_line_chars)
        } else {
            l.to_string()
        }
    };
    let out = if needs_window {
        let elided = lines.len() - head_lines - tail_lines;
        let mut res = Vec::with_capacity(head_lines + tail_lines + 1);
        res.extend(lines[..head_lines].iter().map(|l| cap_line(l)));
        res.push(format!("[{} lines elided]", elided));
        res.extend(lines[lines.len() - tail_lines..].iter().map(|l| cap_line(l)));
        res.join("\n")
    } else {
        lines.iter().map(|l| cap_line(l)).collect::<Vec<_>>().join("\n")
    };
    let mut out = if input.ends_with('\n') { out + "\n" } else { out };
    if estimate_tokens(&out) > estimate_tokens(input) {
        out = input.to_string();
    }
    out
}

fn apply_method(name: &str, input: &str, opts: &CondenseOpts) -> Outcome {
    match name {
        "ansi" => Outcome::Continue(strip_ansi(input)),
        "progress" => Outcome::Continue(collapse_progress(input)),
        "dedup" => Outcome::Continue(dedup_adjacent(input)),
        "base64-elide" => Outcome::Continue(elide_base64(input)),
        "grep-group" => match grep_group(input) {
            Some(s) => Outcome::Continue(s),
            None => Outcome::Skip,
        },
        "web-md" => match web_md(input) {
            Some(s) => Outcome::Continue(s),
            None => Outcome::Skip,
        },
        "md-slim" => Outcome::Continue(md_slim(input)),
        "toon" => match toon::try_json_str_to_toon(input) {
            Some(s) => Outcome::ShortCircuit(s),
            None => Outcome::Skip,
        },
        "lockfile" => match summarize_lockfile(input) {
            Some(s) => Outcome::ShortCircuit(s),
            None => Outcome::Skip,
        },
        "cap" => Outcome::Continue(cap_tail(input, opts.head_lines, opts.tail_lines, opts.max_line_chars)),
        _ => Outcome::Skip,
    }
}

/// Detect the most appropriate condensation mode for raw content.
pub fn detect_mode(input: &str) -> CondenseMode {
    let head_end = {
        let mut e = input.len().min(4096);
        while e > 0 && !input.is_char_boundary(e) {
            e -= 1;
        }
        e
    };
    let head = &input[..head_end];
    let trimmed = input.trim();

    if (trimmed.starts_with('{') || trimmed.starts_with('[')) && hocos_core::json::parse(trimmed).is_ok() {
        return CondenseMode::Json;
    }
    if (head.contains("[[package]]") && head.contains("name = \""))
        || (head.contains("\"lockfileVersion\"") && head.contains("\"packages\""))
        || (head.contains("lockfileVersion:") && head.contains("packages:"))
        || head.contains("yarn lockfile v1")
    {
        return CondenseMode::Lockfile;
    }
    if looks_like_html(head) {
        return CondenseMode::Web;
    }
    if cmd_condense::looks_like_cargo_clippy(input) {
        return CondenseMode::Clippy;
    }
    if cmd_condense::looks_like_cargo(input) {
        return CondenseMode::Cargo;
    }
    if cmd_condense::looks_like_pytest(input) {
        return CondenseMode::Pytest;
    }
    if cmd_condense::looks_like_jest(input) {
        return CondenseMode::Jest;
    }
    if cmd_condense::looks_like_go_test(input) {
        return CondenseMode::GoTest;
    }
    if cmd_condense::looks_like_tsc(input) {
        return CondenseMode::Tsc;
    }
    if cmd_condense::looks_like_git_diff(input) {
        return CondenseMode::GitDiff;
    }
    if cmd_condense::looks_like_git_status(input) {
        return CondenseMode::GitStatus;
    }
    let non_empty: Vec<&str> = input.lines().filter(|l| !l.trim().is_empty()).take(5).collect();
    if non_empty.len() >= 2 && non_empty.iter().all(|l| parse_grep_line(l).is_some()) {
        return CondenseMode::Matches;
    }
    CondenseMode::Term
}

/// Run a named chain or explicit list of methods with `ShortCircuit` support
/// and degeneracy guard (keeps original if token estimate grows).
pub fn run_methods(input: &str, mode_label: &'static str, methods: &[&'static str], opts: &CondenseOpts) -> CondenseReport {
    let raw_bytes = input.len();
    let mut current = input.to_string();
    let mut applied = Vec::new();
    let mut short_circuited = false;
    for &m in methods {
        match apply_method(m, &current, opts) {
            Outcome::Continue(next) => {
                if next != current {
                    applied.push(m);
                    current = next;
                }
            }
            Outcome::ShortCircuit(next) => {
                applied.push(m);
                current = next;
                short_circuited = true;
                break;
            }
            Outcome::Skip => {}
        }
    }
    // Degeneracy guard: never emit more tokens than input.
    if estimate_tokens(&current) > estimate_tokens(input) {
        current = input.to_string();
        applied.clear();
        short_circuited = false;
    }
    let emitted_bytes = current.len();
    let est_tokens_saved = estimate_tokens(input) as i64 - estimate_tokens(&current) as i64;
    CondenseReport {
        text: current,
        mode: mode_label,
        methods: applied,
        raw_bytes,
        emitted_bytes,
        est_tokens_saved,
        short_circuited,
    }
}

/// Condense text using a built-in mode (or `Auto` detection).
pub fn condense(input: &str, mode: CondenseMode, opts: &CondenseOpts) -> CondenseReport {
    let resolved = if mode == CondenseMode::Auto { detect_mode(input) } else { mode };
    let raw_bytes = input.len();
    if resolved == CondenseMode::None {
        return CondenseReport {
            text: input.to_string(),
            mode: "none",
            methods: Vec::new(),
            raw_bytes,
            emitted_bytes: raw_bytes,
            est_tokens_saved: 0,
            short_circuited: false,
        };
    }
    let domain_out: Option<(&'static str, String)> = match resolved {
        CondenseMode::Cargo => Some(("cargo", cmd_condense::condense_cargo(&strip_ansi(input)))),
        CondenseMode::Clippy => Some(("clippy", cmd_condense::condense_clippy(&strip_ansi(input)))),
        CondenseMode::Pytest => Some(("pytest", cmd_condense::condense_pytest(&strip_ansi(input)))),
        CondenseMode::Jest => Some(("jest", cmd_condense::condense_jest(&strip_ansi(input)))),
        CondenseMode::GoTest => Some(("go_test", cmd_condense::condense_go_test(&strip_ansi(input)))),
        CondenseMode::Tsc => Some(("tsc", cmd_condense::condense_tsc(&strip_ansi(input)))),
        CondenseMode::GitStatus => Some(("git_status", cmd_condense::condense_git_status(&strip_ansi(input)))),
        CondenseMode::GitDiff => Some(("git_diff", cmd_condense::condense_git_diff(&strip_ansi(input)))),
        _ => None,
    };
    if let Some((label, out)) = domain_out {
        let final_text = if estimate_tokens(&out) > estimate_tokens(input) {
            input.to_string()
        } else {
            out
        };
        let emitted_bytes = final_text.len();
        let saved = estimate_tokens(input) as i64 - estimate_tokens(&final_text) as i64;
        return CondenseReport {
            text: final_text,
            mode: label,
            methods: vec!["ansi", label],
            raw_bytes,
            emitted_bytes,
            est_tokens_saved: saved,
            short_circuited: false,
        };
    }
    run_methods(input, resolved.as_str(), chain_names(resolved), opts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_and_progress_collapse() {
        let s = "\x1b[32mOK\x1b[0m\n10%\r50%\r100% done\n";
        let out = collapse_progress(&strip_ansi(s));
        assert_eq!(out, "OK\n100% done\n");
    }

    #[test]
    fn dedup_collapses_three_or_more_only() {
        let s = "a\na\nb\nb\nb\nb\n\n\n\nc\n";
        let out = dedup_adjacent(s);
        assert_eq!(out, "a\na\nb\n[x4]\n\n\n\nc\n");
    }

    #[test]
    fn base64_elide_skips_hex_and_elides_real_b64() {
        let hex = "deadbeef01234567".repeat(80);
        assert_eq!(elide_base64(&hex), hex);
        let b64 = "AbCdEfGh01234567+/==".repeat(60); // 1200 chars, % 4 == 0
        let out = elide_base64(&format!("img: {}", b64));
        assert!(out.contains("[base64, "));
        assert!(out.contains("elided]"));
    }

    #[test]
    fn grep_group_faithful_and_windows_paths() {
        let ok = "src/a.rs:10:fn foo()\nsrc/a.rs:20:fn bar()\nsrc/b.rs:5:use a;\n";
        let g = grep_group(ok).expect("should group");
        assert!(g.contains("3 matches in 2 files:"));
        assert!(g.contains("[file] src/a.rs (2):"));

        let win = "C:\\repo\\a.rs:3:let x = 1;\nC:\\repo\\a.rs:4:let y = 2;\n";
        assert!(grep_group(win).is_some());

        let with_ctx = "src/a.rs:10:fn foo()\n--\nsrc/a.rs-11-body\n";
        assert!(grep_group(with_ctx).is_none());
    }

    #[test]
    fn md_slim_drops_badges_and_comments_keeps_links() {
        let md = "<!-- hidden -->\n[![CI](https://img.shields.io/badge/ci-pass-green)](https://ci.example)\n\n\n\nSee [docs](https://example.com/docs).\n";
        let out = md_slim(md);
        assert!(!out.contains("shields.io"));
        assert!(!out.contains("hidden"));
        assert!(out.contains("[docs](https://example.com/docs)"));
        assert!(!out.contains("\n\n\n\n"));
    }

    #[test]
    fn lockfile_summarizes_cargo_lock() {
        let src = "[[package]]\nname = \"serde\"\nversion = \"1.0.200\"\nchecksum = \"abc\"\n\n[[package]]\nname = \"anyhow\"\nversion = \"1.0.86\"\n";
        let out = summarize_lockfile(src).expect("should summarize");
        assert!(out.contains("Cargo.lock (2 packages):"));
        assert!(out.contains("anyhow@1.0.86\nserde@1.0.200"));
        assert!(!out.contains("checksum"));
    }

    #[test]
    fn json_chain_short_circuits_to_toon() {
        let src = r#"[{"id":1,"name":"alpha","role":"admin"},{"id":2,"name":"beta","role":"user"},{"id":3,"name":"gamma","role":"user"}]"#;
        let rep = condense(src, CondenseMode::Auto, &CondenseOpts::default());
        assert_eq!(rep.mode, "json");
        assert!(rep.short_circuited);
        assert!(rep.text.starts_with("[3]{id,name,role}:"));
    }
}
