//! YAML subset parser and emitter (block + flow collections, scalars, block
//! scalars, comments, anchors/aliases, basic tags). No external crates.

use hocos_core::json::{Number, Value};
use std::collections::HashMap;

#[derive(Clone, Debug)]
struct Line {
    indent: usize,
    text: String,
    raw: String,
    blank: bool,
    no: usize,
}

pub fn parse(input: &str) -> Result<Value, String> {
    let mut p = YamlParser::new(input)?;
    p.parse_document()
}

pub fn parse_all(input: &str) -> Result<Vec<Value>, String> {
    let mut docs = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for line in input.lines() {
        let t = line.trim_end();
        if t == "---" || t.starts_with("--- ") {
            if cur.iter().any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')) {
                docs.push(parse(&cur.join("\n")).map_err(|e| format!("document {}: {}", docs.len() + 1, e))?);
            }
            cur.clear();
            let rest = t.strip_prefix("---").unwrap_or("").trim();
            if !rest.is_empty() {
                cur.push(rest);
            }
            continue;
        }
        if t == "..." {
            continue;
        }
        cur.push(line);
    }
    if cur.iter().any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#')) {
        docs.push(parse(&cur.join("\n")).map_err(|e| format!("document {}: {}", docs.len() + 1, e))?);
    }
    if docs.is_empty() {
        docs.push(Value::Null);
    }
    Ok(docs)
}

struct YamlParser {
    lines: Vec<Line>,
    pos: usize,
    anchors: HashMap<String, Value>,
}

impl YamlParser {
    fn new(input: &str) -> Result<Self, String> {
        let mut lines = Vec::new();
        for (idx, raw) in input.lines().enumerate() {
            let no = idx + 1;
            if raw.contains('\t') {
                let leading: String = raw.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
                if leading.contains('\t') && !raw.trim().is_empty() {
                    return Err(format!("line {}: tabs cannot be used for indentation", no));
                }
            }
            let indent = raw.chars().take_while(|c| *c == ' ').count();
            let text = raw[indent.min(raw.len())..].trim_end().to_string();
            let trimmed = text.trim_start();
            let blank = trimmed.is_empty() || trimmed.starts_with('#');
            lines.push(Line { indent, text, raw: raw.to_string(), blank, no });
        }
        Ok(YamlParser { lines, pos: 0, anchors: HashMap::new() })
    }

    fn parse_document(&mut self) -> Result<Value, String> {
        self.skip_blank();
        if self.pos >= self.lines.len() {
            return Ok(Value::Null);
        }
        let indent = self.lines[self.pos].indent;
        let v = self.parse_block(indent)?;
        self.skip_blank();
        if self.pos < self.lines.len() {
            return Err(format!(
                "line {}: unexpected content (check indentation): {}",
                self.lines[self.pos].no,
                self.lines[self.pos].text
            ));
        }
        Ok(v)
    }

    fn skip_blank(&mut self) {
        while self.pos < self.lines.len() && self.lines[self.pos].blank {
            self.pos += 1;
        }
    }

    fn parse_block(&mut self, indent: usize) -> Result<Value, String> {
        self.skip_blank();
        if self.pos >= self.lines.len() {
            return Ok(Value::Null);
        }
        let line = &self.lines[self.pos];
        if line.indent != indent {
            return Err(format!(
                "line {}: expected indentation of {} spaces, found {}",
                line.no, indent, line.indent
            ));
        }
        if is_seq_item(&line.text) {
            self.parse_sequence(indent)
        } else if find_mapping_colon(strip_comment(&line.text).trim_end()).is_some() {
            self.parse_mapping(indent, None)
        } else {
            // Top-level plain / flow / quoted scalar document.
            let text = line.text.clone();
            let no = line.no;
            self.pos += 1;
            let v = self.parse_value_text(&text, indent, no)?;
            self.skip_blank();
            if self.pos < self.lines.len() {
                return Err(format!(
                    "line {}: unexpected content after scalar value: {}",
                    self.lines[self.pos].no, self.lines[self.pos].text
                ));
            }
            Ok(v)
        }
    }

    fn parse_sequence(&mut self, indent: usize) -> Result<Value, String> {
        let mut items = Vec::new();
        loop {
            self.skip_blank();
            if self.pos >= self.lines.len() {
                break;
            }
            let line = &self.lines[self.pos];
            if line.indent != indent || !is_seq_item(&line.text) {
                break;
            }
            let text = line.text.clone();
            let no = line.no;
            let after_dash = &text[1..];
            let spaces = after_dash.chars().take_while(|c| *c == ' ').count();
            let rest = after_dash[spaces..].trim_end().to_string();
            let item_indent = indent + 1 + spaces;
            self.pos += 1;
            let item = if rest.is_empty() || rest.starts_with('#') {
                self.parse_child_block(indent)?
            } else if is_seq_item(&rest) {
                // Nested sequence starting on the same line: "- - a".
                self.lines.insert(
                    self.pos,
                    Line {
                        indent: item_indent,
                        text: rest.clone(),
                        raw: format!("{}{}", " ".repeat(item_indent), rest),
                        blank: false,
                        no,
                    },
                );
                self.parse_sequence(item_indent)?
            } else if is_mapping_entry(&rest) && !rest.starts_with('{') {
                self.parse_mapping(item_indent, Some((rest, no)))?
            } else {
                self.parse_value_text(&rest, indent, no)?
            };
            items.push(item);
        }
        Ok(Value::Arr(items))
    }

    /// Parse a nested block belonging to a key/item with no inline value.
    fn parse_child_block(&mut self, parent_indent: usize) -> Result<Value, String> {
        self.skip_blank();
        if self.pos >= self.lines.len() {
            return Ok(Value::Null);
        }
        let next = &self.lines[self.pos];
        if next.indent > parent_indent {
            let ni = next.indent;
            self.parse_block(ni)
        } else if next.indent == parent_indent && is_seq_item(&next.text) {
            self.parse_sequence(parent_indent)
        } else {
            Ok(Value::Null)
        }
    }

    fn parse_mapping(&mut self, indent: usize, first: Option<(String, usize)>) -> Result<Value, String> {
        let mut pairs: Vec<(String, Value)> = Vec::new();
        let mut pending = first;
        loop {
            let (text, no) = match pending.take() {
                Some((t, n)) => (t, n),
                None => {
                    self.skip_blank();
                    if self.pos >= self.lines.len() {
                        break;
                    }
                    let line = &self.lines[self.pos];
                    if line.indent < indent {
                        break;
                    }
                    if line.indent > indent {
                        return Err(format!(
                            "line {}: unexpected indentation (expected {} spaces, found {})",
                            line.no, indent, line.indent
                        ));
                    }
                    if is_seq_item(&line.text) {
                        break;
                    }
                    let t = line.text.clone();
                    let n = line.no;
                    self.pos += 1;
                    (t, n)
                }
            };
            let clean = strip_comment(&text);
            let clean = clean.trim_end();
            let colon = match find_mapping_colon(clean) {
                Some(c) => c,
                None => {
                    return Err(format!(
                        "line {}: expected 'key: value' but found '{}'",
                        no, clean.trim()
                    ))
                }
            };
            let key_raw = clean[..colon].trim();
            let key = parse_key(key_raw, no)?;
            let val_part = clean[colon + 1..].trim();
            let value = if val_part.is_empty() {
                self.parse_child_block(indent)?
            } else {
                self.parse_value_text(val_part, indent, no)?
            };
            if key == "<<" {
                // YAML merge key
                match value {
                    Value::Obj(entries) => {
                        for (k, v) in entries {
                            if !pairs.iter().any(|(ek, _)| *ek == k) {
                                pairs.push((k, v));
                            }
                        }
                    }
                    Value::Arr(arr) => {
                        for item in arr {
                            if let Value::Obj(entries) = item {
                                for (k, v) in entries {
                                    if !pairs.iter().any(|(ek, _)| *ek == k) {
                                        pairs.push((k, v));
                                    }
                                }
                            }
                        }
                    }
                    _ => return Err(format!("line {}: merge key '<<' needs a mapping or alias", no)),
                }
            } else if let Some(slot) = pairs.iter_mut().find(|(k, _)| *k == key) {
                slot.1 = value;
            } else {
                pairs.push((key, value));
            }
        }
        Ok(Value::Obj(pairs))
    }

    /// Parse a value that appears inline on a line (scalar, flow, block scalar header, anchor).
    fn parse_value_text(&mut self, text: &str, parent_indent: usize, no: usize) -> Result<Value, String> {
        let text = text.trim();
        // Anchors and aliases
        if let Some(rest) = text.strip_prefix('*') {
            let name = strip_comment(rest).trim();
            return self
                .anchors
                .get(name)
                .cloned()
                .ok_or_else(|| format!("line {}: unknown anchor '*{}'", no, name));
        }
        if let Some(rest) = text.strip_prefix('&') {
            let name_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            let name = &rest[..name_end];
            if name.is_empty() {
                return Err(format!("line {}: empty anchor name", no));
            }
            let after = rest[name_end..].trim();
            let value = if after.is_empty() || after.starts_with('#') {
                self.parse_child_block(parent_indent)?
            } else {
                self.parse_value_text(after, parent_indent, no)?
            };
            self.anchors.insert(name.to_string(), value.clone());
            return Ok(value);
        }
        // Tags
        if text.starts_with('!') {
            let end = text.find(char::is_whitespace).unwrap_or(text.len());
            let tag = &text[..end];
            let after = text[end..].trim();
            let forced = match tag {
                "!!str" | "!str" => Some(0),
                "!!int" | "!int" => Some(1),
                "!!float" | "!float" => Some(2),
                "!!bool" | "!bool" => Some(3),
                "!!null" | "!null" => Some(4),
                _ => None,
            };
            if let Some(kind) = forced {
                let raw = match kind {
                    0 => unquote_or_plain(after),
                    _ => strip_comment(after).trim().to_string(),
                };
                return match kind {
                    0 => Ok(Value::Str(raw)),
                    1 => raw.parse::<i64>().map(Value::int).map_err(|_| format!("line {}: invalid !!int '{}'", no, raw)),
                    2 => raw
                        .parse::<f64>()
                        .ok()
                        .filter(|f| f.is_finite())
                        .map(Value::float)
                        .ok_or_else(|| format!("line {}: invalid !!float '{}'", no, raw)),
                    3 => match raw.to_ascii_lowercase().as_str() {
                        "true" | "yes" | "on" => Ok(Value::Bool(true)),
                        "false" | "no" | "off" => Ok(Value::Bool(false)),
                        _ => Err(format!("line {}: invalid !!bool '{}'", no, raw)),
                    },
                    _ => Ok(Value::Null),
                };
            }
            if after.is_empty() {
                return self.parse_child_block(parent_indent);
            }
            return self.parse_value_text(after, parent_indent, no);
        }
        // Block scalars
        if text.starts_with('|') || text.starts_with('>') {
            return self.parse_block_scalar(text, parent_indent, no);
        }
        // Flow collections
        if text.starts_with('[') || text.starts_with('{') {
            let clean = strip_comment(text).trim();
            let mut f = FlowParser { c: clean.chars().collect(), i: 0 };
            let v = f.value().map_err(|e| format!("line {}: {}", no, e))?;
            f.skip_ws();
            if f.i < f.c.len() {
                return Err(format!("line {}: unexpected trailing characters '{}' in flow value", no, f.c[f.i..].iter().collect::<String>()));
            }
            return Ok(v);
        }
        // Quoted scalars
        if text.starts_with('"') || text.starts_with('\'') {
            let (val, consumed) = parse_quoted_prefix(text).map_err(|e| format!("line {}: {}", no, e))?;
            let rest = strip_comment(&text[consumed..]).trim();
            if !rest.is_empty() {
                return Err(format!("line {}: unexpected text after quoted string: '{}'", no, rest));
            }
            return Ok(Value::Str(val));
        }
        // Plain scalar
        let clean = strip_comment(text).trim();
        Ok(parse_plain_scalar(clean))
    }

    fn parse_block_scalar(&mut self, header: &str, parent_indent: usize, no: usize) -> Result<Value, String> {
        let h = strip_comment(header).trim();
        let style = h.chars().next().unwrap_or('|');
        let mut chomp = 0i8; // 0 clip, -1 strip, 1 keep
        let mut explicit_indent: Option<usize> = None;
        for c in h[1..].chars() {
            match c {
                '-' => chomp = -1,
                '+' => chomp = 1,
                '1'..='9' => explicit_indent = c.to_digit(10).map(|d| d as usize),
                _ => return Err(format!("line {}: invalid block scalar header '{}'", no, h)),
            }
        }
        // Skip blank lines before content while finding the indentation.
        let mut idx = self.pos;
        let mut content_indent = explicit_indent.map(|d| parent_indent + d);
        if content_indent.is_none() {
            while idx < self.lines.len() {
                let ln = &self.lines[idx];
                if ln.raw.trim().is_empty() {
                    idx += 1;
                    continue;
                }
                let ind = ln.raw.chars().take_while(|c| *c == ' ').count();
                if ind <= parent_indent {
                    break;
                }
                content_indent = Some(ind);
                break;
            }
        }
        let ci = content_indent.unwrap_or(parent_indent + 1);
        let mut collected: Vec<String> = Vec::new();
        while self.pos < self.lines.len() {
            let ln = &self.lines[self.pos];
            let raw_indent = ln.raw.chars().take_while(|c| *c == ' ').count();
            if ln.raw.trim().is_empty() {
                collected.push(String::new());
                self.pos += 1;
                continue;
            }
            if raw_indent < ci {
                break;
            }
            let raw = &ln.raw;
            let cut = ci.min(raw.len());
            collected.push(raw[cut..].trim_end_matches('\r').to_string());
            self.pos += 1;
        }
        // Remove trailing empty lines, remembering how many there were.
        let mut trailing_blanks = 0usize;
        while let Some(last) = collected.last() {
            if last.is_empty() {
                collected.pop();
                trailing_blanks += 1;
            } else {
                break;
            }
        }
        let mut out = String::new();
        if style == '|' {
            for (i, l) in collected.iter().enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                out.push_str(l);
            }
        } else {
            let mut prev_non_empty = false;
            for l in &collected {
                if l.is_empty() {
                    out.push('\n');
                    prev_non_empty = false;
                } else {
                    if prev_non_empty {
                        out.push(' ');
                    }
                    out.push_str(l);
                    prev_non_empty = true;
                }
            }
        }
        if !out.is_empty() {
            match chomp {
                -1 => {}
                1 => {
                    out.push('\n');
                    for _ in 0..trailing_blanks {
                        out.push('\n');
                    }
                }
                _ => out.push('\n'),
            }
        }
        Ok(Value::Str(out))
    }
}

fn is_seq_item(text: &str) -> bool {
    text == "-" || text.starts_with("- ") || text.starts_with("-\t")
}

/// Whether a sequence item's remainder starts a mapping entry (not flow, not scalar with colon in quotes).
fn is_mapping_entry(text: &str) -> bool {
    let clean = strip_comment(text);
    find_mapping_colon(clean.trim_end()).is_some()
}

/// Find the key/value colon: a top-level ':' followed by space/tab or end of text.
fn find_mapping_colon(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0i32;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_single {
            if c == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => depth -= 1,
            b':' if depth == 0 => {
                let next = bytes.get(i + 1).copied();
                if next.is_none() || next == Some(b' ') || next == Some(b'\t') {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Strip a trailing `# comment` that is not inside quotes.
fn strip_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if in_single {
            if c == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_single = true,
            b'"' => in_double = true,
            b'#' if i == 0 || bytes[i - 1] == b' ' || bytes[i - 1] == b'\t' => return &s[..i],
            _ => {}
        }
        i += 1;
    }
    s
}

fn parse_key(raw: &str, no: usize) -> Result<String, String> {
    if raw.is_empty() {
        return Err(format!("line {}: empty mapping key", no));
    }
    if raw.starts_with('"') {
        let (v, consumed) = parse_quoted_prefix(raw).map_err(|e| format!("line {}: {}", no, e))?;
        if !raw[consumed..].trim().is_empty() {
            return Err(format!("line {}: unexpected text after quoted key", no));
        }
        return Ok(v);
    }
    if raw.starts_with('\'') {
        let (v, _) = parse_quoted_prefix(raw).map_err(|e| format!("line {}: {}", no, e))?;
        return Ok(v);
    }
    Ok(raw.trim().to_string())
}

/// Parse a quoted string at the start of `s`; returns (value, bytes consumed).
fn parse_quoted_prefix(s: &str) -> Result<(String, usize), String> {
    let quote = s.chars().next().ok_or("empty quoted string")?;
    if quote == '\'' {
        let mut out = String::new();
        let chars: Vec<(usize, char)> = s.char_indices().collect();
        let mut i = 1;
        while i < chars.len() {
            let (_, c) = chars[i];
            if c == '\'' {
                if i + 1 < chars.len() && chars[i + 1].1 == '\'' {
                    out.push('\'');
                    i += 2;
                    continue;
                }
                let consumed = chars.get(i + 1).map(|(off, _)| *off).unwrap_or(s.len());
                return Ok((out, consumed));
            }
            out.push(c);
            i += 1;
        }
        return Err("unterminated single-quoted string".into());
    }
    // double-quoted with escapes
    let mut out = String::new();
    let mut chars = s.char_indices().peekable();
    chars.next(); // opening quote
    while let Some((off, c)) = chars.next() {
        if c == '\\' {
            let (_, e) = chars.next().ok_or("unterminated escape in double-quoted string")?;
            match e {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'b' => out.push('\u{08}'),
                'f' => out.push('\u{0c}'),
                '0' => out.push('\0'),
                'a' => out.push('\u{07}'),
                'v' => out.push('\u{0b}'),
                'e' => out.push('\u{1b}'),
                ' ' => out.push(' '),
                '"' => out.push('"'),
                '/' => out.push('/'),
                '\\' => out.push('\\'),
                'N' => out.push('\u{85}'),
                '_' => out.push('\u{a0}'),
                'L' => out.push('\u{2028}'),
                'P' => out.push('\u{2029}'),
                'x' | 'u' | 'U' => {
                    let n = if e == 'x' { 2 } else if e == 'u' { 4 } else { 8 };
                    let mut hex = String::new();
                    for _ in 0..n {
                        hex.push(chars.next().ok_or("truncated hex escape")?.1);
                    }
                    let v = u32::from_str_radix(&hex, 16).map_err(|_| "invalid hex escape")?;
                    out.push(char::from_u32(v).ok_or("invalid code point in escape")?);
                }
                other => return Err(format!("invalid escape sequence '\\{}'", other)),
            }
            continue;
        }
        if c == '"' {
            let consumed = chars.peek().map(|(off, _)| *off).unwrap_or(s.len());
            return Ok((out, consumed));
        }
        let _ = off;
        out.push(c);
    }
    Err("unterminated double-quoted string".into())
}

fn unquote_or_plain(s: &str) -> String {
    let t = s.trim();
    if t.starts_with('"') || t.starts_with('\'') {
        if let Ok((v, _)) = parse_quoted_prefix(t) {
            return v;
        }
    }
    t.to_string()
}

fn parse_plain_scalar(s: &str) -> Value {
    if s.is_empty() || matches!(s, "~" | "null" | "Null" | "NULL") {
        return Value::Null;
    }
    match s {
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        _ => {}
    }
    let num = s.replace('_', "");
    if let Some(hex) = num.strip_prefix("0x").or_else(|| num.strip_prefix("0X")) {
        if let Ok(v) = i64::from_str_radix(hex, 16) {
            return Value::int(v);
        }
    }
    if let Some(oct) = num.strip_prefix("0o").or_else(|| num.strip_prefix("0O")) {
        if let Ok(v) = i64::from_str_radix(oct, 8) {
            return Value::int(v);
        }
    }
    if is_int_literal(&num) {
        if let Ok(v) = num.parse::<i64>() {
            return Value::int(v);
        }
    }
    if looks_like_float(&num) {
        if let Ok(f) = num.parse::<f64>() {
            if f.is_finite() {
                return Value::float(f);
            }
        }
    }
    Value::Str(s.to_string())
}

fn is_int_literal(s: &str) -> bool {
    let t = s.strip_prefix(['-', '+']).unwrap_or(s);
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
}

fn looks_like_float(s: &str) -> bool {
    let t = s.strip_prefix(['-', '+']).unwrap_or(s);
    if !t.bytes().next().map(|b| b.is_ascii_digit() || b == b'.').unwrap_or(false) {
        return false;
    }
    if !t.contains('.') && !t.contains('e') && !t.contains('E') {
        return false;
    }
    t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
}

// ---------------------------------------------------------------------------
// Flow parser
// ---------------------------------------------------------------------------

struct FlowParser {
    c: Vec<char>,
    i: usize,
}

impl FlowParser {
    fn skip_ws(&mut self) {
        while self.i < self.c.len() && self.c[self.i].is_whitespace() {
            self.i += 1;
        }
    }
    fn peek(&self) -> Option<char> {
        self.c.get(self.i).copied()
    }
    fn value(&mut self) -> Result<Value, String> {
        self.skip_ws();
        match self.peek() {
            None => Err("unexpected end of flow value".into()),
            Some('[') => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some(']') {
                        self.i += 1;
                        break;
                    }
                    items.push(self.value()?);
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.i += 1;
                        }
                        Some(']') => {
                            self.i += 1;
                            break;
                        }
                        other => return Err(format!("expected ',' or ']' in flow sequence, found {:?}", other)),
                    }
                }
                Ok(Value::Arr(items))
            }
            Some('{') => {
                self.i += 1;
                let mut pairs: Vec<(String, Value)> = Vec::new();
                loop {
                    self.skip_ws();
                    if self.peek() == Some('}') {
                        self.i += 1;
                        break;
                    }
                    let key = self.flow_key()?;
                    self.skip_ws();
                    if self.peek() != Some(':') {
                        return Err("expected ':' in flow mapping".into());
                    }
                    self.i += 1;
                    let val = self.value()?;
                    if let Some(slot) = pairs.iter_mut().find(|(k, _)| *k == key) {
                        slot.1 = val;
                    } else {
                        pairs.push((key, val));
                    }
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.i += 1;
                        }
                        Some('}') => {
                            self.i += 1;
                            break;
                        }
                        other => return Err(format!("expected ',' or '}}' in flow mapping, found {:?}", other)),
                    }
                }
                Ok(Value::Obj(pairs))
            }
            Some('"') => {
                let start = self.i;
                self.i += 1;
                let mut out = String::new();
                let mut closed = false;
                while self.i < self.c.len() {
                    let ch = self.c[self.i];
                    self.i += 1;
                    if ch == '\\' && self.i < self.c.len() {
                        let e = self.c[self.i];
                        self.i += 1;
                        out.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            'r' => '\r',
                            'b' => '\u{08}',
                            'f' => '\u{0c}',
                            '0' => '\0',
                            '"' => '"',
                            '\\' => '\\',
                            '/' => '/',
                            other => other,
                        });
                    } else if ch == '"' {
                        closed = true;
                        break;
                    } else {
                        out.push(ch);
                    }
                }
                if !closed {
                    return Err("unterminated quoted string in flow collection".into());
                }
                let _ = start;
                Ok(Value::Str(out))
            }
            Some('\'') => {
                self.i += 1;
                let mut out = String::new();
                let mut closed = false;
                while self.i < self.c.len() {
                    let ch = self.c[self.i];
                    self.i += 1;
                    if ch == '\'' {
                        if self.peek() == Some('\'') {
                            out.push('\'');
                            self.i += 1;
                        } else {
                            closed = true;
                            break;
                        }
                    } else {
                        out.push(ch);
                    }
                }
                if !closed {
                    return Err("unterminated single-quoted string in flow collection".into());
                }
                Ok(Value::Str(out))
            }
            Some(_) => {
                let start = self.i;
                while let Some(ch) = self.peek() {
                    if matches!(ch, ',' | ']' | '}' | ':') {
                        break;
                    }
                    self.i += 1;
                }
                let text: String = self.c[start..self.i].iter().collect();
                let t = text.trim();
                if t.is_empty() {
                    return Err("empty value in flow collection".into());
                }
                Ok(parse_plain_scalar(t))
            }
        }
    }
    fn flow_key(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.peek() == Some('"') || self.peek() == Some('\'') {
            match self.value()? {
                Value::Str(s) => Ok(s),
                other => Ok(other.to_json()),
            }
        } else {
            let start = self.i;
            while let Some(ch) = self.peek() {
                if ch == ':' {
                    break;
                }
                self.i += 1;
            }
            let text: String = self.c[start..self.i].iter().collect();
            if text.trim().is_empty() {
                return Err("empty key in flow mapping".into());
            }
            Ok(text.trim().to_string())
        }
    }
}

// ---------------------------------------------------------------------------
// Emitter
// ---------------------------------------------------------------------------

/// Emit a Value as a YAML document (block style, ends with a newline).
pub fn to_yaml(v: &Value) -> String {
    let mut out = String::new();
    emit_root(v, &mut out);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn emit_root(v: &Value, out: &mut String) {
    match v {
        Value::Obj(o) if o.is_empty() => out.push_str("{}\n"),
        Value::Arr(a) if a.is_empty() => out.push_str("[]\n"),
        Value::Obj(_) | Value::Arr(_) => emit_node(v, 0, out),
        other => {
            out.push_str(&scalar_yaml(other));
            out.push('\n');
        }
    }
}

fn is_block(v: &Value) -> bool {
    match v {
        Value::Obj(o) => !o.is_empty(),
        Value::Arr(a) => !a.is_empty(),
        _ => false,
    }
}

fn indent_str(n: usize) -> String {
    " ".repeat(n)
}

fn emit_node(v: &Value, indent: usize, out: &mut String) {
    match v {
        Value::Obj(o) => {
            for (k, val) in o {
                out.push_str(&indent_str(indent));
                out.push_str(&key_yaml(k));
                out.push(':');
                if is_block(val) {
                    out.push('\n');
                    emit_node(val, indent + 2, out);
                } else {
                    out.push(' ');
                    out.push_str(&scalar_yaml(val));
                    out.push('\n');
                }
            }
        }
        Value::Arr(a) => {
            for item in a {
                out.push_str(&indent_str(indent));
                if is_block(item) {
                    out.push_str("-\n");
                    emit_node(item, indent + 2, out);
                } else {
                    out.push_str("- ");
                    out.push_str(&scalar_yaml(item));
                    out.push('\n');
                }
            }
        }
        other => {
            out.push_str(&indent_str(indent));
            out.push_str(&scalar_yaml(other));
            out.push('\n');
        }
    }
}

fn scalar_yaml(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Num(Number::Int(i)) => i.to_string(),
        Value::Num(Number::Float(f)) => format_float(*f),
        Value::Str(s) => yaml_string(s),
        Value::Arr(_) => "[]".to_string(),
        Value::Obj(_) => "{}".to_string(),
    }
}

fn format_float(f: f64) -> String {
    if !f.is_finite() {
        return "null".to_string();
    }
    let s = format!("{}", f);
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        format!("{}.0", s)
    } else {
        s
    }
}

fn key_yaml(k: &str) -> String {
    yaml_string(k)
}

fn yaml_string(s: &str) -> String {
    if needs_quote(s) {
        Value::from(s).to_json()
    } else {
        s.to_string()
    }
}

fn needs_quote(s: &str) -> bool {
    if s.is_empty() {
        return true;
    }
    if s.trim() != s {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    if matches!(lower.as_str(), "null" | "~" | "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n") {
        return true;
    }
    if is_int_literal(&s.replace('_', "")) || looks_like_float(&s.replace('_', "")) {
        return true;
    }
    if s.starts_with("---") || s.starts_with("...") {
        return true;
    }
    let first = s.chars().next().unwrap();
    if matches!(first, '-' | '?' | ':' | ',' | '[' | ']' | '{' | '}' | '#' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`') {
        // "-foo" is fine in YAML, but quoting is always safe and simpler.
        if (first == '-' || first == '?' || first == ':') && s.len() > 1 && !s[1..].starts_with([' ', '\t']) {
            // allow, fallthrough to other checks
        } else {
            return true;
        }
    }
    if s.contains(": ") || s.contains(" #") || s.ends_with(':') || s.contains('\t') || s.contains('\n') || s.contains('\r') {
        return true;
    }
    if s.chars().any(|c| c.is_control()) {
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use hocos_core::json::parse as jparse;

    #[test]
    fn simple_mapping() {
        let v = parse("name: cli\nversion: 1\nstable: true\nempty: null\nratio: 0.5\n").unwrap();
        assert_eq!(v.get_str("name"), Some("cli"));
        assert_eq!(v.get_i64("version"), Some(1));
        assert_eq!(v.get_bool("stable"), Some(true));
        assert!(v.get("empty").unwrap().is_null());
        assert_eq!(v.get_f64("ratio"), Some(0.5));
    }

    #[test]
    fn nested_block() {
        let src = "
# comment
server:
  host: localhost   # inline comment
  port: 8080
  tls:
    enabled: false
    cert: '/etc/ssl/cert.pem'
items:
  - one
  - two
  - name: nested
    value: 3
  - - a
    - b
";
        let v = parse(src).unwrap();
        let srv = v.get("server").unwrap();
        assert_eq!(srv.get_str("host"), Some("localhost"));
        assert_eq!(srv.get_i64("port"), Some(8080));
        assert_eq!(srv.get("tls").unwrap().get_bool("enabled"), Some(false));
        let items = v.get_arr("items").unwrap();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0], Value::from("one"));
        assert_eq!(items[2].get_str("name"), Some("nested"));
        assert_eq!(items[2].get_i64("value"), Some(3));
        assert_eq!(items[3].as_arr().unwrap().len(), 2);
    }

    #[test]
    fn flow_and_quotes() {
        let v = parse("flow: {a: 1, b: [x, y, 2], c: {d: true}}\nquoted: \"a: b # not comment\"\nsingle: 'it''s'\n").unwrap();
        let f = v.get("flow").unwrap();
        assert_eq!(f.get_i64("a"), Some(1));
        assert_eq!(f.get("b").unwrap().as_arr().unwrap().len(), 3);
        assert_eq!(f.get("c").unwrap().get_bool("d"), Some(true));
        assert_eq!(v.get_str("quoted"), Some("a: b # not comment"));
        assert_eq!(v.get_str("single"), Some("it's"));
    }

    #[test]
    fn block_scalars() {
        let src = "lit: |\n  line1\n  line2\n\n  line4\nfold: >\n  hello\n  world\n\n  next\nstrip: |-\n  abc\nkeep: |+\n  x\n\n";
        let v = parse(src).unwrap();
        assert_eq!(v.get_str("lit"), Some("line1\nline2\n\nline4\n"));
        assert_eq!(v.get_str("fold"), Some("hello world\nnext\n"));
        assert_eq!(v.get_str("strip"), Some("abc"));
        assert_eq!(v.get_str("keep"), Some("x\n\n"));
    }

    #[test]
    fn anchors_and_merge() {
        let src = "base: &base\n  a: 1\n  b: 2\nderived:\n  <<: *base\n  b: 3\nref: *base\n";
        let v = parse(src).unwrap();
        let d = v.get("derived").unwrap();
        assert_eq!(d.get_i64("a"), Some(1));
        assert_eq!(d.get_i64("b"), Some(3));
        assert_eq!(v.get("ref").unwrap().get_i64("a"), Some(1));
    }

    #[test]
    fn type_detection() {
        let v = parse("a: 0x10\nb: 0o17\nc: -5\nd: 1e3\ne: '123'\nf: ~\ng: yes\nh: 2024-01-02\n").unwrap();
        assert_eq!(v.get_i64("a"), Some(16));
        assert_eq!(v.get_i64("b"), Some(15));
        assert_eq!(v.get_i64("c"), Some(-5));
        assert_eq!(v.get_f64("d"), Some(1000.0));
        assert_eq!(v.get_str("e"), Some("123"));
        assert!(v.get("f").unwrap().is_null());
        assert_eq!(v.get_str("g"), Some("yes")); // YAML 1.2: yes is a string
        assert_eq!(v.get_str("h"), Some("2024-01-02"));
    }

    #[test]
    fn emit_and_reparse() {
        let v = jparse(r#"{"name":"demo","n":3,"f":1.5,"ok":true,"nothing":null,"list":[1,"two",{"k":"v"}],"nested":{"a":[true,false],"empty_obj":{},"empty_arr":[]},"special":"a: b # c","multiline":"x\ny\n"}"#).unwrap();
        let y = to_yaml(&v);
        let back = parse(&y).unwrap();
        assert_eq!(back.get_str("name"), Some("demo"));
        assert_eq!(back.get_i64("n"), Some(3));
        assert_eq!(back.get_f64("f"), Some(1.5));
        assert_eq!(back.get_bool("ok"), Some(true));
        assert!(back.get("nothing").unwrap().is_null());
        assert_eq!(back.get_arr("list").unwrap().len(), 3);
        assert_eq!(back.get("list").unwrap().idx(2).unwrap().get_str("k"), Some("v"));
        assert_eq!(back.get("nested").unwrap().get("a").unwrap().idx(0), Some(&Value::Bool(true)));
        assert_eq!(back.get_str("special"), Some("a: b # c"));
        assert_eq!(back.get_str("multiline"), Some("x\ny\n"));
        assert_eq!(v, back);
    }

    #[test]
    fn multi_documents() {
        let docs = parse_all("---\na: 1\n---\nb: 2\n").unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(docs[1].get_i64("b"), Some(2));
    }

    #[test]
    fn errors_are_reported() {
        let e = parse("a: 1\n  b: 2\n").unwrap_err();
        assert!(e.contains("line"));
        assert!(parse("a:\n\tb: 1\n").is_err());
        assert!(parse("just a scalar").is_ok());
        assert!(parse("a: 'unterminated").is_err());
    }
}
