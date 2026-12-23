//! Parsers part 2: CSS rules, source-code tokens, logs, email and MIME.

use crate::common::*;
use hocos_codecs::encode::base64_decode;
use hocos_codecs::regex::Regex;
use hocos_codecs::url::parse_headers;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

// ---------------------------------------------------------------------------
// CSS
// ---------------------------------------------------------------------------

fn split_css_decls(body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let chars: Vec<char> = body.chars().collect();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let flush = |cur: &mut String, out: &mut Vec<Value>| {
        let t = cur.trim();
        if let Some((prop, val)) = t.split_once(':') {
            let p = prop.trim();
            if !p.is_empty() {
                out.push(obj(vec![("property", Value::from(p)), ("value", Value::from(val.trim()))]));
            }
        }
        cur.clear();
    };
    for c in chars {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '(' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' => {
                    depth -= 1;
                    cur.push(c);
                }
                ';' if depth <= 0 => flush(&mut cur, &mut out),
                _ => cur.push(c),
            },
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn parse_css_block(c: &[char], i: &mut usize, depth: usize) -> Result<Vec<Value>, String> {
    if depth > 32 {
        return Err("CSS nesting is too deep".into());
    }
    let mut rules = Vec::new();
    let n = c.len();
    loop {
        // Skip whitespace
        while *i < n && c[*i].is_whitespace() {
            *i += 1;
        }
        if *i >= n {
            break;
        }
        if c[*i] == '}' {
            *i += 1;
            break;
        }
        let start = *i;
        let mut paren = 0i32;
        let mut quote: Option<char> = None;
        let mut terminator = '\0';
        while *i < n {
            let ch = c[*i];
            match quote {
                Some(q) => {
                    if ch == q && c.get(i.wrapping_sub(1)) != Some(&'\\') {
                        quote = None;
                    }
                }
                None => match ch {
                    '"' | '\'' => quote = Some(ch),
                    '(' => paren += 1,
                    ')' => paren -= 1,
                    '{' | '}' | ';' if paren <= 0 => {
                        terminator = ch;
                        break;
                    }
                    _ => {}
                },
            }
            *i += 1;
        }
        let prelude: String = c[start..*i].iter().collect();
        let prelude = prelude.trim().to_string();
        if terminator == ';' {
            *i += 1;
            if !prelude.is_empty() {
                rules.push(obj(vec![
                    ("selectors", Value::Arr(Vec::new())),
                    ("declarations", Value::Arr(Vec::new())),
                    ("statement", Value::from(prelude)),
                ]));
            }
            continue;
        }
        if terminator != '{' {
            break;
        }
        *i += 1; // consume '{'
        let body_start = *i;
        // Find matching close brace, tracking nested braces and strings.
        let mut brace = 1i32;
        let mut q2: Option<char> = None;
        while *i < n {
            let ch = c[*i];
            match q2 {
                Some(q) => {
                    if ch == q && c.get(i.wrapping_sub(1)) != Some(&'\\') {
                        q2 = None;
                    }
                }
                None => match ch {
                    '"' | '\'' => q2 = Some(ch),
                    '{' => brace += 1,
                    '}' => {
                        brace -= 1;
                        if brace == 0 {
                            break;
                        }
                    }
                    _ => {}
                },
            }
            *i += 1;
        }
        if brace != 0 {
            return Err(format!("unterminated CSS block for '{}'", prelude));
        }
        let body_end = *i;
        *i += 1; // consume '}'
        let body: String = c[body_start..body_end].iter().collect();
        if prelude.starts_with('@') && body.contains('{') {
            // Nested at-rule (e.g. @media): parse inner rules.
            let inner_chars: Vec<char> = body.chars().collect();
            let mut j = 0usize;
            let nested = parse_css_block(&inner_chars, &mut j, depth + 1)?;
            rules.push(obj(vec![
                ("at_rule", Value::from(prelude.as_str())),
                ("rules", Value::Arr(nested)),
            ]));
        } else {
            let selectors: Vec<Value> = prelude.split(',').map(|s| Value::from(s.trim())).filter(|v| !v.as_str().unwrap_or("").is_empty()).collect();
            let declarations = split_css_decls(&body);
            let mut pairs = vec![
                ("selectors", Value::Arr(selectors)),
                ("declarations", Value::Arr(declarations)),
            ];
            if prelude.starts_with('@') {
                pairs.push(("at_rule", Value::from(prelude.as_str())));
            }
            rules.push(obj(pairs));
        }
    }
    Ok(rules)
}

fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                out.push(c);
                if c == q && chars.get(i.wrapping_sub(1)) != Some(&'\\') {
                    quote = None;
                }
                i += 1;
            }
            None => {
                if c == '"' || c == '\'' {
                    quote = Some(c);
                    out.push(c);
                    i += 1;
                } else if c == '/' && chars.get(i + 1) == Some(&'*') {
                    i += 2;
                    while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                        i += 1;
                    }
                    i = (i + 2).min(chars.len());
                } else {
                    out.push(c);
                    i += 1;
                }
            }
        }
    }
    out
}

fn t_css(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = input_text(ctx, args)?;
    let cleaned = strip_css_comments(&input);
    let chars: Vec<char> = cleaned.chars().collect();
    let mut i = 0usize;
    let rules = parse_css_block(&chars, &mut i, 0).map_err(|e| ToolError::parse(format!("CSS parse error: {}", e)))?;
    let count = rules.len();
    Ok(obj(vec![
        ("rules", Value::Arr(rules)),
        ("count", Value::from(count)),
        ("bytes", Value::from(input.len())),
    ]))
}

// ---------------------------------------------------------------------------
// Code tokenizer
// ---------------------------------------------------------------------------

struct LangCfg {
    keywords: &'static [&'static str],
    line_comments: &'static [&'static str],
    block_comment: bool,
    quotes: &'static [char],
    triple_quotes: bool,
}

const JS_KEYWORDS: &[&str] = &[
    "async", "await", "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do",
    "else", "export", "extends", "finally", "for", "function", "if", "import", "in", "instanceof", "let", "new", "of",
    "return", "static", "super", "switch", "this", "throw", "try", "typeof", "var", "void", "while", "with", "yield",
    "true", "false", "null", "undefined", "interface", "type", "enum", "implements", "private", "public", "protected",
    "readonly", "as", "from", "namespace", "declare",
];
const RUST_KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for",
    "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static",
    "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "i8", "i16", "i32", "i64", "i128",
    "isize", "u8", "u16", "u32", "u64", "u128", "usize", "f32", "f64", "bool", "char", "str", "String", "Vec", "Option",
    "Result", "Box", "Some", "None", "Ok", "Err",
];
const PY_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del", "elif",
    "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal", "not", "or",
    "pass", "raise", "return", "try", "while", "with", "yield", "match", "case",
];
const GO_KEYWORDS: &[&str] = &[
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough", "for", "func", "go", "goto",
    "if", "import", "interface", "map", "package", "range", "return", "select", "struct", "switch", "type", "var", "nil",
    "true", "false",
];
const JAVA_KEYWORDS: &[&str] = &[
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "const", "continue", "default",
    "do", "double", "else", "enum", "extends", "final", "finally", "float", "for", "goto", "if", "implements", "import",
    "instanceof", "int", "interface", "long", "native", "new", "package", "private", "protected", "public", "return",
    "short", "static", "strictfp", "super", "switch", "synchronized", "this", "throw", "throws", "transient", "try",
    "void", "volatile", "while", "true", "false", "null", "var", "record", "sealed",
];
const C_KEYWORDS: &[&str] = &[
    "auto", "break", "case", "char", "const", "continue", "default", "do", "double", "else", "enum", "extern", "float",
    "for", "goto", "if", "inline", "int", "long", "register", "restrict", "return", "short", "signed", "sizeof", "static",
    "struct", "switch", "typedef", "union", "unsigned", "void", "volatile", "while", "class", "namespace", "template",
    "public", "private", "protected", "virtual", "new", "delete", "this", "true", "false", "nullptr", "using", "try",
    "catch", "throw", "constexpr", "auto",
];
const SH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "do", "done", "case", "esac", "function", "in", "select", "until",
    "time", "return", "exit", "export", "local", "readonly", "declare", "unset", "shift", "source", "alias", "echo", "cd",
];
const CSS_KEYWORDS: &[&str] = &["important", "media", "import", "keyframes", "supports", "font-face", "charset", "root", "layer", "container"];

fn lang_cfg(language: &str) -> Result<LangCfg, ToolError> {
    let l = language.to_ascii_lowercase();
    Ok(match l.as_str() {
        "js" | "javascript" | "jsx" | "ts" | "typescript" | "tsx" => LangCfg {
            keywords: JS_KEYWORDS,
            line_comments: &["//"],
            block_comment: true,
            quotes: &['"', '\'', '`'],
            triple_quotes: false,
        },
        "rust" | "rs" => LangCfg { keywords: RUST_KEYWORDS, line_comments: &["//"], block_comment: true, quotes: &['"'], triple_quotes: false },
        "python" | "py" => LangCfg { keywords: PY_KEYWORDS, line_comments: &["#"], block_comment: false, quotes: &['"', '\''], triple_quotes: true },
        "go" | "golang" => LangCfg { keywords: GO_KEYWORDS, line_comments: &["//"], block_comment: true, quotes: &['"', '`'], triple_quotes: false },
        "java" | "kotlin" | "kt" => LangCfg { keywords: JAVA_KEYWORDS, line_comments: &["//"], block_comment: true, quotes: &['"', '\''], triple_quotes: false },
        "c" | "cpp" | "c++" | "h" | "hpp" | "cs" | "csharp" | "swift" | "php" | "scala" | "dart" => LangCfg {
            keywords: C_KEYWORDS,
            line_comments: &["//"],
            block_comment: true,
            quotes: &['"', '\''],
            triple_quotes: false,
        },
        "bash" | "sh" | "shell" | "zsh" => LangCfg { keywords: SH_KEYWORDS, line_comments: &["#"], block_comment: false, quotes: &['"', '\''], triple_quotes: false },
        "css" | "scss" | "less" => LangCfg { keywords: CSS_KEYWORDS, line_comments: &[], block_comment: true, quotes: &['"', '\''], triple_quotes: false },
        "json" | "json5" => LangCfg { keywords: &["true", "false", "null"], line_comments: &["//"], block_comment: true, quotes: &['"'], triple_quotes: false },
        other => {
            return Err(ToolError::invalid_param("language", format!("unsupported language '{}'", other))
                .with_hint("supported: js, jsx, ts, tsx, rust, python, go, java, kotlin, c, cpp, csharp, swift, php, bash, css, json"))
        }
    })
}

fn tokenize_code(input: &str, language: &str, max_tokens: usize) -> Result<(Vec<Value>, Value), ToolError> {
    let cfg = lang_cfg(language)?;
    let c: Vec<char> = input.chars().collect();
    let n = c.len();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut tokens: Vec<Value> = Vec::new();
    let mut counts = [0usize; 7]; // ident, keyword, string, number, comment, operator, punctuation
    let mut truncated = false;
    let push = |kind: &str, value: String, line: usize, idx: usize, tokens: &mut Vec<Value>, counts: &mut [usize; 7], truncated: &mut bool| {
        if tokens.len() >= max_tokens {
            *truncated = true;
            return;
        }
        counts[idx] += 1;
        tokens.push(obj(vec![
            ("type", Value::from(kind)),
            ("value", Value::from(value)),
            ("line", Value::from(line)),
        ]));
    };
    while i < n {
        if tokens.len() >= max_tokens && !truncated {
            truncated = true;
        }
        if truncated {
            break;
        }
        let ch = c[i];
        if ch == '\n' {
            line += 1;
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        // Line comments
        if let Some(marker) = cfg.line_comments.iter().find(|m| c[i..].starts_with(&m.chars().collect::<Vec<_>>()[..])) {
            let len = marker.chars().count();
            let start = i;
            i += len;
            while i < n && c[i] != '\n' {
                i += 1;
            }
            let text: String = c[start..i].iter().collect();
            push("comment", text, line, 4, &mut tokens, &mut counts, &mut truncated);
            continue;
        }
        // Block comments
        if cfg.block_comment && ch == '/' && c.get(i + 1) == Some(&'*') {
            let start = i;
            let start_line = line;
            i += 2;
            while i + 1 < n && !(c[i] == '*' && c[i + 1] == '/') {
                if c[i] == '\n' {
                    line += 1;
                }
                i += 1;
            }
            i = (i + 2).min(n);
            let text: String = c[start..i].iter().collect();
            push("comment", text, start_line, 4, &mut tokens, &mut counts, &mut truncated);
            continue;
        }
        // Strings
        if cfg.quotes.contains(&ch) {
            let start = i;
            let start_line = line;
            let triple = cfg.triple_quotes && c.get(i + 1) == Some(&ch) && c.get(i + 2) == Some(&ch);
            if triple {
                i += 3;
                while i + 2 < n && !(c[i] == ch && c[i + 1] == ch && c[i + 2] == ch) {
                    if c[i] == '\\' {
                        i += 1;
                    }
                    if i < n && c[i] == '\n' {
                        line += 1;
                    }
                    i += 1;
                }
                i = (i + 3).min(n);
            } else {
                let multiline = ch == '`' || ch == '\'';
                i += 1;
                while i < n {
                    if c[i] == '\\' {
                        i += 2;
                        continue;
                    }
                    if c[i] == ch {
                        i += 1;
                        break;
                    }
                    if c[i] == '\n' {
                        line += 1;
                        if ch == '"' {
                            break;
                        }
                        if ch == '\'' {
                            break;
                        }
                    }
                    i += 1;
                    let _ = multiline;
                }
            }
            let text: String = c[start..i.min(n)].iter().collect();
            push("string", text, start_line, 2, &mut tokens, &mut counts, &mut truncated);
            continue;
        }
        // Numbers
        if ch.is_ascii_digit() || (ch == '.' && c.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let start = i;
            i += 1;
            while i < n {
                let d = c[i];
                if d.is_ascii_alphanumeric() || d == '.' || d == '_' {
                    i += 1;
                } else if (d == '+' || d == '-') && i > start && matches!(c[i - 1], 'e' | 'E') {
                    i += 1;
                } else {
                    break;
                }
            }
            let text: String = c[start..i].iter().collect();
            push("number", text, line, 3, &mut tokens, &mut counts, &mut truncated);
            continue;
        }
        // Identifiers / keywords
        if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let start = i;
            i += 1;
            while i < n && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                i += 1;
            }
            let text: String = c[start..i].iter().collect();
            if cfg.keywords.contains(&text.as_str()) {
                push("keyword", text, line, 1, &mut tokens, &mut counts, &mut truncated);
            } else {
                push("identifier", text, line, 0, &mut tokens, &mut counts, &mut truncated);
            }
            continue;
        }
        // Operators & punctuation
        const OPS: &[&str] = &["===", "!==", "==", "!=", "<=", ">=", "&&", "||", "->", "=>", "::", "+=", "-=", "*=", "/=", "%=", "++", "--", "<<", ">>", "...", "?.", "??"];
        let mut matched_op = false;
        for op in OPS {
            let opc: Vec<char> = op.chars().collect();
            if i + opc.len() <= n && c[i..i + opc.len()] == opc[..] {
                push("operator", (*op).to_string(), line, 5, &mut tokens, &mut counts, &mut truncated);
                i += opc.len();
                matched_op = true;
                break;
            }
        }
        if matched_op {
            continue;
        }
        if "+-*/%=<>!&|^~?".contains(ch) {
            push("operator", ch.to_string(), line, 5, &mut tokens, &mut counts, &mut truncated);
        } else {
            push("punctuation", ch.to_string(), line, 6, &mut tokens, &mut counts, &mut truncated);
        }
        i += 1;
    }
    let counts_value = obj(vec![
        ("identifiers", Value::from(counts[0])),
        ("keywords", Value::from(counts[1])),
        ("strings", Value::from(counts[2])),
        ("numbers", Value::from(counts[3])),
        ("comments", Value::from(counts[4])),
        ("operators", Value::from(counts[5])),
        ("punctuation", Value::from(counts[6])),
        ("total", Value::from(tokens.len())),
    ]);
    let mut result = counts_value;
    result.set("truncated", Value::Bool(truncated));
    Ok((tokens, result))
}

fn t_code(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = input_text(ctx, args)?;
    let language = req_str(args, "language")?;
    let max_tokens = opt_usize(args, "max_tokens", 5000).clamp(1, 100_000);
    let (tokens, counts) = tokenize_code(&input, language, max_tokens)?;
    let lines = input.lines().count();
    Ok(obj(vec![
        ("language", Value::from(language.to_ascii_lowercase())),
        ("lines", Value::from(lines)),
        ("tokens", Value::Arr(tokens)),
        ("counts", counts),
    ]))
}

// ---------------------------------------------------------------------------
// Logs
// ---------------------------------------------------------------------------

fn detect_level(s: &str) -> Option<&'static str> {
    let upper = s.to_uppercase();
    for (needle, level) in [
        ("CRITICAL", "critical"), ("FATAL", "fatal"), ("ERROR", "error"), ("ERR", "error"),
        ("WARNING", "warn"), ("WARN", "warn"), ("NOTICE", "notice"), ("INFO", "info"),
        ("DEBUG", "debug"), ("TRACE", "trace"),
    ] {
        if upper.contains(needle) {
            return Some(level);
        }
    }
    None
}

fn t_log(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = input_text(ctx, args)?;
    let limit = opt_usize(args, "limit", 1000).clamp(1, 100_000);
    let pattern = opt_str(args, "pattern");
    let re = match pattern {
        Some(p) => Some(Regex::new(p).map_err(|e| ToolError::invalid_param("pattern", format!("invalid regex: {}", e)))?),
        None => None,
    };
    let mut entries = Vec::new();
    let mut counts: Vec<(String, usize)> = Vec::new();
    let mut total_lines = 0usize;
    let mut truncated = false;
    for (idx, raw) in input.lines().enumerate() {
        total_lines += 1;
        if entries.len() >= limit {
            truncated = true;
            continue;
        }
        let line = raw.trim_end();
        if line.trim().is_empty() {
            continue;
        }
        let (ts, level, message): (Option<String>, String, String) = if let Some(r) = &re {
            match r.try_captures(line) {
                Ok(Some(cap)) => (
                    cap.named(line, "timestamp").map(|s| s.to_string()),
                    cap.named(line, "level").map(|s| s.to_string()).unwrap_or_else(|| "unknown".into()),
                    cap.named(line, "message").map(|s| s.to_string()).unwrap_or_else(|| line.to_string()),
                ),
                _ => (None, "unknown".into(), line.to_string()),
            }
        } else {
            // Heuristic: optional leading timestamp, then level keyword in the first 64 chars.
            let mut rest = line;
            let mut ts = None;
            let first_tok = line.split_whitespace().next().unwrap_or("");
            let looks_ts = first_tok.len() >= 10
                && first_tok.chars().filter(|c| *c == '-' || *c == ':' || *c == 'T').count() >= 2
                && first_tok.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false);
            if looks_ts {
                ts = Some(first_tok.trim_matches(['[', ']']).to_string());
                rest = line[first_tok.len()..].trim_start();
                // "[2024-01-01 12:00:00]" style: take bracket contents as timestamp
                if line.starts_with('[') {
                    if let Some(end) = line.find(']') {
                        ts = Some(line[1..end].to_string());
                        rest = line[end + 1..].trim_start();
                    }
                }
            }
            let head: String = rest.chars().take(64).collect();
            let level = detect_level(&head).map(|s| s.to_string()).unwrap_or_else(|| "unknown".into());
            (ts, level, rest.to_string())
        };
        let mut pairs = vec![
            ("line", Value::from(idx + 1)),
            ("level", Value::from(level.as_str())),
            ("message", Value::from(message)),
        ];
        if let Some(t) = ts {
            pairs.push(("timestamp", Value::from(t)));
        }
        entries.push(obj(pairs));
        match counts.iter_mut().find(|(l, _)| *l == level) {
            Some((_, c)) => *c += 1,
            None => counts.push((level.clone(), 1)),
        }
    }
    let by_level: Vec<(String, Value)> = {
        let mut v: Vec<(String, Value)> = counts.iter().map(|(l, c)| (l.clone(), Value::from(*c))).collect();
        v.sort_by(|a, b| b.1.as_i64().cmp(&a.1.as_i64()));
        v
    };
    Ok(obj(vec![
        ("total_lines", Value::from(total_lines)),
        ("parsed", Value::from(entries.len())),
        ("truncated", Value::Bool(truncated)),
        ("levels", Value::obj_owned(by_level)),
        ("entries", Value::Arr(entries)),
    ]))
}

// ---------------------------------------------------------------------------
// Email / MIME
// ---------------------------------------------------------------------------

fn split_message(text: &str) -> (Vec<(String, String)>, String) {
    let (head, body) = if let Some(p) = text.find("\r\n\r\n") {
        (&text[..p], &text[p + 4..])
    } else if let Some(p) = text.find("\n\n") {
        (&text[..p], &text[p + 2..])
    } else {
        (text, "")
    };
    let headers = parse_headers(head).unwrap_or_default();
    (headers, body.to_string())
}

pub(crate) fn header_get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn content_type(headers: &[(String, String)]) -> (String, Vec<(String, String)>) {
    let raw = header_get(headers, "content-type").unwrap_or("text/plain");
    let mut parts = raw.split(';');
    let ctype = parts.next().unwrap_or("text/plain").trim().to_ascii_lowercase();
    let mut params = Vec::new();
    for p in parts {
        if let Some((k, v)) = p.split_once('=') {
            params.push((k.trim().to_ascii_lowercase(), v.trim().trim_matches('"').to_string()));
        }
    }
    (ctype, params)
}

fn split_multipart<'a>(body: &'a str, boundary: &str) -> Vec<&'a str> {
    let delim = format!("--{}", boundary);
    let mut parts = Vec::new();
    let mut positions = Vec::new();
    let mut search = 0usize;
    while let Some(p) = body[search..].find(&delim) {
        let abs = search + p;
        positions.push(abs);
        search = abs + delim.len();
    }
    for i in 0..positions.len() {
        let start = positions[i] + delim.len();
        let end = positions.get(i + 1).copied().unwrap_or(body.len());
        if body[start..].starts_with("--") {
            break;
        }
        let mut part = &body[start..end];
        if let Some(rest) = part.strip_prefix("\r\n") {
            part = rest;
        } else if let Some(rest) = part.strip_prefix('\n') {
            part = rest;
        }
        part = part.trim_end_matches(['\r', '\n']);
        if !part.trim().is_empty() {
            parts.push(part);
        }
    }
    parts
}

fn decode_body_text(body: &str, cte: Option<&str>) -> String {
    match cte.map(|s| s.to_ascii_lowercase()).unwrap_or_default().as_str() {
        "base64" => {
            let cleaned: String = body.chars().filter(|c| !c.is_whitespace()).collect();
            match base64_decode(&cleaned) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(_) => body.to_string(),
            }
        }
        "quoted-printable" => {
            let bytes = body.as_bytes();
            let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
            let mut i = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'=' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                        i += 2;
                        continue;
                    }
                    if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                        i += 3;
                        continue;
                    }
                    if i + 2 < bytes.len() {
                        if let Ok(v) = u8::from_str_radix(&body[i + 1..i + 3], 16) {
                            out.push(v);
                            i += 3;
                            continue;
                        }
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            String::from_utf8_lossy(&out).into_owned()
        }
        _ => body.to_string(),
    }
}

fn mime_value(text: &str, depth: usize) -> Value {
    let (headers, body) = split_message(text);
    let (ctype, params) = content_type(&headers);
    let header_values: Vec<Value> = headers
        .iter()
        .map(|(k, v)| obj(vec![("name", Value::from(k.as_str())), ("value", Value::from(v.as_str()))]))
        .collect();
    let mut pairs = vec![
        ("headers", Value::Arr(header_values)),
        ("content_type", Value::from(ctype.as_str())),
    ];
    if ctype.starts_with("multipart/") && depth < 4 {
        if let Some((_, boundary)) = params.iter().find(|(k, _)| k == "boundary") {
            let parts: Vec<Value> = split_multipart(&body, boundary).iter().take(200).map(|p| mime_value(p, depth + 1)).collect();
            pairs.push(("parts", Value::Arr(parts)));
            return obj(pairs);
        }
    }
    let cte = header_get(&headers, "content-transfer-encoding");
    let decoded = decode_body_text(&body, cte);
    pairs.push(("body", Value::from(decoded)));
    let disp = header_get(&headers, "content-disposition");
    if let Some(d) = disp {
        let filename = d.split(';').find_map(|p| p.trim().strip_prefix("filename=")).map(|f| f.trim_matches('"').to_string());
        if let Some(f) = filename {
            pairs.push(("filename", Value::from(f)));
        }
    }
    obj(pairs)
}

fn collect_attachments(v: &Value, out: &mut Vec<String>) {
    if let Some(parts) = v.get_arr("parts") {
        for p in parts {
            if let Some(f) = p.get_str("filename") {
                out.push(f.to_string());
            } else {
                collect_attachments(p, out);
            }
        }
    }
}

fn t_email(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = input_text(ctx, args)?;
    let (headers, body) = split_message(&input);
    let parsed = mime_value(&input, 0);
    let mut attachments = Vec::new();
    collect_attachments(&parsed, &mut attachments);
    let h = |name: &str| header_get(&headers, name).map(|s| Value::from(s)).unwrap_or(Value::Null);
    fn between<'a>(s: &'a str) -> Option<&'a str> {
        let a = s.find('<')?;
        let b = s.find('>')?;
        if b > a { Some(&s[a + 1..b]) } else { None }
    }
    let body_text = if parsed.get("body").is_some() {
        parsed.get_str("body").unwrap_or("").to_string()
    } else {
        let (ctype, params) = content_type(&headers);
        if ctype.starts_with("multipart/") {
            if let Some((_, boundary)) = params.iter().find(|(k, _)| k == "boundary") {
                let mut text = String::new();
                for part in split_multipart(&body, boundary) {
                    let (ph, pb) = split_message(part);
                    let (pt, _) = content_type(&ph);
                    if pt == "text/plain" {
                        text.push_str(&decode_body_text(&pb, header_get(&ph, "content-transfer-encoding")));
                    }
                }
                text
            } else {
                body.clone()
            }
        } else {
            body.clone()
        }
    };
    let headers_v: Vec<Value> = headers
        .iter()
        .map(|(k, v)| obj(vec![("name", Value::from(k.as_str())), ("value", Value::from(v.as_str()))]))
        .collect();
    Ok(obj(vec![
        ("headers", Value::Arr(headers_v)),
        ("from", h("From")),
        ("to", h("To")),
        ("cc", h("Cc")),
        ("subject", h("Subject")),
        ("date", h("Date")),
        ("message_id", header_get(&headers, "Message-ID").map(|s| Value::from(s)).unwrap_or(Value::Null)),
        ("body", Value::from(body_text)),
        ("attachments", Value::from(attachments)),
        ("bytes", Value::from(input.len())),
        ("from_address", header_get(&headers, "From").and_then(between).map(|s| Value::from(s)).unwrap_or(Value::Null)),
    ]))
}

fn t_mime(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = input_text(ctx, args)?;
    Ok(mime_value(&input, 0))
}

fn t_user_agent(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?;
    Ok(hocos_codecs::url::parse_user_agent(input))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("parse.css", "parse", "Parse CSS into rules and declarations")
            .param(Param::any("input", "CSS text").optional())
            .param(Param::string("input_path", "read CSS from a file").optional())
            .permission(Permission::Read)
            .keywords(&["css", "parse css", "stylesheet", "rules"])
            .returns("{rules:[{selectors, declarations:[{property, value}]}], count}")
            .handler(t_css),
        Tool::new("parse.code", "parse", "Tokenize source code (JS/TS, Rust, Python, Go, Java, C/C++, Bash, CSS, JSON)")
            .description("Produces a token stream with line numbers and token counts (keywords, identifiers, strings, numbers, comments, operators). This is a lexer, not a full AST.")
            .param(Param::any("input", "source code").optional())
            .param(Param::string("input_path", "read source code from a file").optional())
            .param(Param::string("language", "js, ts, jsx, tsx, rust, python, go, java, kotlin, c, cpp, csharp, swift, php, bash, css, json"))
            .param(Param::integer("max_tokens", "token limit").default(5000).min(1.0).max(100000.0))
            .permission(Permission::Read)
            .keywords(&["ast", "code", "tokenize", "lexer", "javascript", "typescript", "python", "rust", "syntax"])
            .returns("{language, lines, tokens:[{type, value, line}], counts}")
            .handler(t_code),
        Tool::new("parse.log", "parse", "Parse log lines into timestamp, level and message")
            .description("Without a pattern, detects leading ISO timestamps and level keywords. With `pattern`, named groups timestamp, level and message are used.")
            .param(Param::any("input", "log text").optional())
            .param(Param::string("input_path", "read logs from a file").optional())
            .param(Param::string("pattern", "optional regex with named groups timestamp/level/message").optional())
            .param(Param::integer("limit", "maximum lines to parse").default(1000).min(1.0).max(100000.0))
            .permission(Permission::Read)
            .keywords(&["log", "logs", "parse log", "errors", "events"])
            .returns("{total_lines, parsed, levels, entries:[{line, timestamp?, level, message}]}")
            .handler(t_log),
        Tool::new("parse.email", "parse", "Parse an email message (headers, body, attachments)")
            .param(Param::any("input", "raw RFC 822 email text").optional())
            .param(Param::string("input_path", "read the email from a file").optional())
            .permission(Permission::Read)
            .keywords(&["email", "eml", "mail", "message", "headers"])
            .returns("{headers, from, to, subject, date, body, attachments}")
            .handler(t_email),
        Tool::new("parse.mime", "parse", "Parse a MIME message into a tree of headers and parts")
            .param(Param::any("input", "raw MIME message").optional())
            .param(Param::string("input_path", "read the MIME message from a file").optional())
            .permission(Permission::Read)
            .keywords(&["mime", "multipart", "email", "parts", "attachments"])
            .returns("{headers, content_type, parts:[...], body?}")
            .handler(t_mime),
        Tool::new("parse.user_agent", "parse", "Parse a User-Agent string into browser, engine, OS and device")
            .param(Param::string("input", "User-Agent header value"))
            .permission(Permission::Read)
            .keywords(&["user agent", "ua", "browser", "device", "os"])
            .returns("{browser, browser_version, engine, os, os_version, device, bot}")
            .handler(t_user_agent),
    ]
}
