//! Order-preserving JSON value, parser and serializer (std only).
//!
//! Design goals: zero dependencies, fast single-pass parsing, precise error
//! locations, stable object key order, integer/float distinction.

use std::fmt;

#[derive(Clone, Copy, Debug)]
pub enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    pub fn as_f64(self) -> f64 {
        match self {
            Number::Int(i) => i as f64,
            Number::Float(f) => f,
        }
    }
    pub fn as_i64(self) -> Option<i64> {
        match self {
            Number::Int(i) => Some(i),
            Number::Float(f) if f.is_finite() && f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 => {
                Some(f as i64)
            }
            _ => None,
        }
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Number::Int(a), Number::Int(b)) => a == b,
            _ => self.as_f64() == other.as_f64(),
        }
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Number::Int(i) => write!(f, "{}", i),
            Number::Float(x) => write_float(*x, f),
        }
    }
}

fn write_float(x: f64, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if !x.is_finite() {
        return write!(f, "null");
    }
    let a = x.abs();
    if a != 0.0 && (a >= 1e16 || a < 1e-6) {
        write!(f, "{:e}", x)
    } else if x.fract() == 0.0 {
        write!(f, "{:.1}", x)
    } else {
        write!(f, "{}", x)
    }
}

#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Null,
    Bool(bool),
    Num(Number),
    Str(String),
    Arr(Vec<Value>),
    Obj(Vec<(String, Value)>),
}

use Value::*;

/// Shorthand: build a JSON object from (&str, Value) pairs.
pub fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::obj(pairs)
}

impl Value {
    pub fn int(v: impl Into<i64>) -> Value {
        Num(Number::Int(v.into()))
    }
    pub fn float(v: f64) -> Value {
        Num(Number::Float(v))
    }
    pub fn obj(pairs: Vec<(&str, Value)>) -> Value {
        Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
    pub fn obj_owned(pairs: Vec<(String, Value)>) -> Value {
        Obj(pairs)
    }
    pub fn arr(items: Vec<Value>) -> Value {
        Arr(items)
    }
    pub fn type_name(&self) -> &'static str {
        match self {
            Null => "null",
            Bool(_) => "boolean",
            Num(_) => "number",
            Str(_) => "string",
            Arr(_) => "array",
            Obj(_) => "object",
        }
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Null)
    }
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Num(n) => n.as_i64(),
            Str(s) => s.trim().parse::<i64>().ok(),
            Bool(b) => Some(if *b { 1 } else { 0 }),
            _ => None,
        }
    }
    pub fn as_u64(&self) -> Option<u64> {
        self.as_i64().and_then(|v| if v >= 0 { Some(v as u64) } else { None })
    }
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Num(n) => Some(n.as_f64()),
            Str(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }
    pub fn as_arr(&self) -> Option<&Vec<Value>> {
        match self {
            Arr(a) => Some(a),
            _ => None,
        }
    }
    pub fn as_obj(&self) -> Option<&Vec<(String, Value)>> {
        match self {
            Obj(o) => Some(o),
            _ => None,
        }
    }
    pub fn as_obj_mut(&mut self) -> Option<&mut Vec<(String, Value)>> {
        match self {
            Obj(o) => Some(o),
            _ => None,
        }
    }
    pub fn as_slice(&self) -> &[Value] {
        match self {
            Arr(a) => a,
            _ => &[],
        }
    }
    pub fn len(&self) -> usize {
        match self {
            Arr(a) => a.len(),
            Obj(o) => o.len(),
            Str(s) => s.chars().count(),
            _ => 0,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Obj(o) => o.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        match self {
            Obj(o) => o.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn get_ci(&self, key: &str) -> Option<&Value> {
        match self {
            Obj(o) => o
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }
    pub fn get_i64(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|v| v.as_i64())
    }
    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|v| v.as_u64())
    }
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(|v| v.as_f64())
    }
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key).and_then(|v| v.as_bool())
    }
    pub fn get_arr(&self, key: &str) -> Option<&Vec<Value>> {
        self.get(key).and_then(|v| v.as_arr())
    }
    pub fn get_obj(&self, key: &str) -> Option<&Vec<(String, Value)>> {
        self.get(key).and_then(|v| v.as_obj())
    }
    pub fn idx(&self, i: usize) -> Option<&Value> {
        self.as_arr().and_then(|a| a.get(i))
    }
    /// Set a key on an object (replaces in place, preserving order) or returns false.
    pub fn set(&mut self, key: &str, value: Value) -> bool {
        if let Obj(o) = self {
            if let Some(slot) = o.iter_mut().find(|(k, _)| k == key) {
                slot.1 = value;
            } else {
                o.push((key.to_string(), value));
            }
            true
        } else {
            false
        }
    }
    /// Remove a key from an object, returning the previous value.
    pub fn remove(&mut self, key: &str) -> Option<Value> {
        if let Obj(o) = self {
            if let Some(pos) = o.iter().position(|(k, _)| k == key) {
                return Some(o.remove(pos).1);
            }
        }
        None
    }
    pub fn push(&mut self, value: Value) -> bool {
        if let Arr(a) = self {
            a.push(value);
            true
        } else {
            false
        }
    }
    /// Compact JSON text.
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(64);
        write_json(self, &mut out, None, 0);
        out
    }
    /// Pretty JSON text with 2-space indentation.
    pub fn to_json_pretty(&self) -> String {
        let mut out = String::with_capacity(128);
        write_json(self, &mut out, Some(2), 0);
        out
    }
    /// Compact JSON bytes.
    pub fn to_json_bytes(&self) -> Vec<u8> {
        self.to_json().into_bytes()
    }
    /// Approximate memory/serialized footprint used for output limits.
    pub fn approx_size(&self) -> usize {
        match self {
            Null | Bool(_) => 4,
            Num(_) => 8,
            Str(s) => s.len() + 2,
            Arr(a) => 2 + a.iter().map(|v| v.approx_size() + 1).sum::<usize>(),
            Obj(o) => {
                2 + o
                    .iter()
                    .map(|(k, v)| k.len() + 4 + v.approx_size())
                    .sum::<usize>()
            }
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_json())
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Null, Null) => true,
            (Bool(a), Bool(b)) => a == b,
            (Num(a), Num(b)) => a == b,
            (Str(a), Str(b)) => a == b,
            (Arr(a), Arr(b)) => a == b,
            (Obj(a), Obj(b)) => {
                if a.len() != b.len() {
                    return false;
                }
                // Order-insensitive object equality (JSON semantics).
                a.iter().all(|(k, v)| b.iter().any(|(k2, v2)| k == k2 && v == v2))
            }
            _ => false,
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Str(s.to_string())
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Str(s)
    }
}
impl From<&String> for Value {
    fn from(s: &String) -> Self {
        Str(s.clone())
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Bool(b)
    }
}
impl From<i64> for Value {
    fn from(i: i64) -> Self {
        Num(Number::Int(i))
    }
}
impl From<i32> for Value {
    fn from(i: i32) -> Self {
        Num(Number::Int(i as i64))
    }
}
impl From<u32> for Value {
    fn from(i: u32) -> Self {
        Num(Number::Int(i as i64))
    }
}
impl From<i16> for Value {
    fn from(i: i16) -> Self {
        Num(Number::Int(i as i64))
    }
}
impl From<u16> for Value {
    fn from(i: u16) -> Self {
        Num(Number::Int(i as i64))
    }
}
impl From<u8> for Value {
    fn from(i: u8) -> Self {
        Num(Number::Int(i as i64))
    }
}
impl From<f32> for Value {
    fn from(f: f32) -> Self {
        Value::from(f as f64)
    }
}
impl From<usize> for Value {
    fn from(i: usize) -> Self {
        Num(Number::Int(i as i64))
    }
}
impl From<u64> for Value {
    fn from(i: u64) -> Self {
        if i <= i64::MAX as u64 {
            Num(Number::Int(i as i64))
        } else {
            Num(Number::Float(i as f64))
        }
    }
}
impl From<f64> for Value {
    fn from(f: f64) -> Self {
        if f.is_finite() && f.fract() == 0.0 && f.abs() < 9e15 {
            Num(Number::Int(f as i64))
        } else {
            Num(Number::Float(f))
        }
    }
}
impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Arr(v)
    }
}
impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(o: Option<T>) -> Self {
        match o {
            Some(v) => v.into(),
            None => Null,
        }
    }
}
impl From<Vec<String>> for Value {
    fn from(v: Vec<String>) -> Self {
        Arr(v.into_iter().map(Str).collect())
    }
}
impl From<Vec<&str>> for Value {
    fn from(v: Vec<&str>) -> Self {
        Arr(v.into_iter().map(|s| Str(s.to_string())).collect())
    }
}

// ---------------------------------------------------------------------------
// Serializer
// ---------------------------------------------------------------------------

fn write_escaped(s: &str, out: &mut String) {
    out.push('"');
    if !s.bytes().any(|b| b < 0x20 || b == b'"' || b == b'\\') {
        out.push_str(s);
        out.push('"');
        return;
    }
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_json(v: &Value, out: &mut String, indent: Option<usize>, depth: usize) {
    match v {
        Null => out.push_str("null"),
        Bool(true) => out.push_str("true"),
        Bool(false) => out.push_str("false"),
        Num(n) => out.push_str(&n.to_string()),
        Str(s) => write_escaped(s, out),
        Arr(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(out, indent, depth + 1);
                write_json(item, out, indent, depth + 1);
            }
            newline_indent(out, indent, depth);
            out.push(']');
        }
        Obj(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, val)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                newline_indent(out, indent, depth + 1);
                write_escaped(k, out);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                write_json(val, out, indent, depth + 1);
            }
            newline_indent(out, indent, depth);
            out.push('}');
        }
    }
}

fn newline_indent(out: &mut String, indent: Option<usize>, depth: usize) {
    if let Some(n) = indent {
        out.push('\n');
        for _ in 0..n * depth {
            out.push(' ');
        }
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct JsonError {
    pub message: String,
    pub line: usize,
    pub column: usize,
    pub offset: usize,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at line {}, column {}", self.message, self.line, self.column)
    }
}

impl std::error::Error for JsonError {}

const MAX_DEPTH: usize = 256;

pub fn parse(input: &str) -> Result<Value, JsonError> {
    parse_bytes(input.as_bytes()).map_err(|e| locate(input, e))
}

pub fn parse_allow_partial(input: &str) -> Result<Value, JsonError> {
    parse(input)
}

struct RawErr {
    message: String,
    offset: usize,
}

fn locate(input: &str, e: RawErr) -> JsonError {
    let mut line = 1;
    let mut col = 1;
    for (i, c) in input.char_indices() {
        if i >= e.offset {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    JsonError { message: e.message, line, column: col, offset: e.offset.min(input.len()) }
}

fn err<T>(message: impl Into<String>, offset: usize) -> Result<T, RawErr> {
    Err(RawErr { message: message.into(), offset })
}

fn parse_bytes(b: &[u8]) -> Result<Value, RawErr> {
    let mut p = Parser { b, i: 0 };
    p.skip_ws();
    let v = p.value(0)?;
    p.skip_ws();
    if p.i < p.b.len() {
        return err("unexpected trailing characters after JSON value", p.i);
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() {
            match self.b[self.i] {
                b' ' | b'\t' | b'\n' | b'\r' => self.i += 1,
                // Tolerate a UTF-8 BOM at the start of the document.
                0xEF if self.i == 0 && self.b.len() >= 3 && &self.b[0..3] == b"\xEF\xBB\xBF" => self.i += 3,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn value(&mut self, depth: usize) -> Result<Value, RawErr> {
        if depth > MAX_DEPTH {
            return err("JSON nesting is too deep (max 256)", self.i);
        }
        self.skip_ws();
        match self.peek() {
            None => err("unexpected end of input, expected a value", self.i),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => Ok(Str(self.string()?)),
            Some(b't') => self.literal("true", Bool(true)),
            Some(b'f') => self.literal("false", Bool(false)),
            Some(b'n') => self.literal("null", Null),
            Some(c) if c == b'-' || c.is_ascii_digit() => self.number(),
            Some(c) => err(format!("unexpected character '{}', expected a value", c as char), self.i),
        }
    }

    fn literal(&mut self, word: &str, v: Value) -> Result<Value, RawErr> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Ok(v)
        } else {
            err(format!("invalid literal, expected '{}'", word), self.i)
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, RawErr> {
        self.i += 1; // {
        let mut pairs: Vec<(String, Value)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.i += 1;
            return Ok(Obj(pairs));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return err("expected a string key in object", self.i);
            }
            let key = self.string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return err("expected ':' after object key", self.i);
            }
            self.i += 1;
            let val = self.value(depth + 1)?;
            if let Some(slot) = pairs.iter_mut().find(|(k, _)| *k == key) {
                slot.1 = val;
            } else {
                pairs.push((key, val));
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.i += 1;
                }
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Obj(pairs));
                }
                Some(c) => return err(format!("expected ',' or '}}' in object, found '{}'", c as char), self.i),
                None => return err("unterminated object", self.i),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, RawErr> {
        self.i += 1; // [
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.i += 1;
            return Ok(Arr(items));
        }
        loop {
            let val = self.value(depth + 1)?;
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.i += 1;
                }
                Some(b']') => {
                    self.i += 1;
                    return Ok(Arr(items));
                }
                Some(c) => return err(format!("expected ',' or ']' in array, found '{}'", c as char), self.i),
                None => return err("unterminated array", self.i),
            }
        }
    }

    fn string(&mut self) -> Result<String, RawErr> {
        let start = self.i;
        self.i += 1; // opening quote
        // Fast path: no escapes.
        let mut j = self.i;
        while j < self.b.len() {
            let c = self.b[j];
            if c == b'"' {
                let s = std::str::from_utf8(&self.b[self.i..j])
                    .map_err(|_| RawErr { message: "invalid UTF-8 in string".into(), offset: j })?;
                self.i = j + 1;
                return Ok(s.to_string());
            }
            if c == b'\\' {
                break;
            }
            if c < 0x20 {
                return err("unescaped control character in string", j);
            }
            j += 1;
        }
        if j >= self.b.len() {
            return err("unterminated string", start);
        }
        // Slow path with escapes.
        let mut out = String::from_utf8_lossy(&self.b[self.i..j]).into_owned();
        self.i = j;
        loop {
            if self.i >= self.b.len() {
                return err("unterminated string", start);
            }
            let c = self.b[self.i];
            if c == b'"' {
                self.i += 1;
                return Ok(out);
            }
            if c == b'\\' {
                self.i += 1;
                if self.i >= self.b.len() {
                    return err("unterminated escape sequence", self.i);
                }
                let esc = self.b[self.i];
                self.i += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hi = self.hex4()?;
                        let ch: u32 = if (0xD800..0xDC00).contains(&hi) {
                            if self.i + 1 < self.b.len() && self.b[self.i] == b'\\' && self.b[self.i + 1] == b'u' {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return err("invalid low surrogate in \\u escape", self.i);
                                }
                                0x10000 + (((hi as u32) - 0xD800) << 10) + ((lo as u32) - 0xDC00)
                            } else {
                                return err("unpaired high surrogate in \\u escape", self.i);
                            }
                        } else if (0xDC00..0xE000).contains(&hi) {
                            return err("unexpected low surrogate in \\u escape", self.i);
                        } else {
                            hi as u32
                        };
                        match char::from_u32(ch) {
                            Some(ch) => out.push(ch),
                            None => return err("invalid unicode code point in \\u escape", self.i),
                        }
                    }
                    other => return err(format!("invalid escape sequence '\\{}'", other as char), self.i - 1),
                }
            } else if c < 0x20 {
                return err("unescaped control character in string", self.i);
            } else {
                // Copy one UTF-8 char.
                let rest = &self.b[self.i..];
                let ch_len = utf8_len(rest[0]) as usize;
                if self.i + ch_len > self.b.len() {
                    return err("invalid UTF-8 in string", self.i);
                }
                match std::str::from_utf8(&rest[..ch_len]) {
                    Ok(s) => out.push_str(s),
                    Err(_) => return err("invalid UTF-8 in string", self.i),
                }
                self.i += ch_len;
            }
        }
    }

    fn hex4(&mut self) -> Result<u16, RawErr> {
        if self.i + 4 > self.b.len() {
            return err("truncated \\u escape", self.i);
        }
        let mut v: u16 = 0;
        for k in 0..4 {
            let c = self.b[self.i + k];
            let d = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return err("invalid hex digit in \\u escape", self.i + k),
            };
            v = (v << 4) | d as u16;
        }
        self.i += 4;
        Ok(v)
    }

    fn number(&mut self) -> Result<Value, RawErr> {
        let start = self.i;
        if self.peek() == Some(b'-') {
            self.i += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.i += 1;
                if let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        return err("leading zeros are not allowed in numbers", self.i);
                    }
                }
            }
            Some(c) if c.is_ascii_digit() => {
                while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                    self.i += 1;
                }
            }
            _ => return err("invalid number", start),
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.i += 1;
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return err("expected digits after decimal point", self.i);
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_float = true;
            self.i += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            if !matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                return err("expected digits in exponent", self.i);
            }
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).unwrap_or("");
        if !is_float {
            if let Ok(i) = s.parse::<i64>() {
                return Ok(Num(Number::Int(i)));
            }
        }
        match s.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(Num(Number::Float(f))),
            _ => err(format!("number out of range: {}", s), start),
        }
    }
}

pub fn utf8_len(b: u8) -> u8 {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else if b >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

/// Parse newline-delimited JSON (empty lines are skipped).
/// Returns the values and the number of the first bad line (if any) in `Err`.
pub fn parse_jsonl(input: &str) -> Result<Vec<Value>, (usize, JsonError)> {
    let mut out = Vec::new();
    for (n, line) in input.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        match parse(t) {
            Ok(v) => out.push(v),
            Err(e) => return Err((n + 1, e)),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_emit_roundtrip() {
        let src = r#"{"a":1,"b":[true,null,"x\ny"],"c":{"d":1.5,"e":-2e3},"u":"\u00e9\ud83d\ude00"}"#;
        let v = parse(src).unwrap();
        assert_eq!(v.get_i64("a"), Some(1));
        assert_eq!(v.get("c").unwrap().get_f64("e"), Some(-2000.0));
        assert_eq!(v.get_str("u"), Some("é😀"));
        let again = parse(&v.to_json()).unwrap();
        assert_eq!(v, again);
        let pretty = v.to_json_pretty();
        assert_eq!(parse(&pretty).unwrap(), v);
    }

    #[test]
    fn errors_have_positions() {
        let e = parse("{\n  \"a\": [1, 2,\n}").unwrap_err();
        assert_eq!(e.line, 3);
        assert!(e.message.contains("expected a value") || e.message.contains("unterminated"));
        let e2 = parse("{\"a\":1} trailing").unwrap_err();
        assert!(e2.message.contains("trailing"));
    }

    #[test]
    fn object_order_preserved() {
        let v = parse(r#"{"z":1,"a":2,"m":3}"#).unwrap();
        assert_eq!(v.to_json(), r#"{"z":1,"a":2,"m":3}"#);
    }

    #[test]
    fn duplicate_keys_last_wins() {
        let v = parse(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(v.get_i64("a"), Some(2));
        assert_eq!(v.as_obj().unwrap().len(), 1);
    }

    #[test]
    fn deep_nesting_is_rejected_not_overflowing() {
        let s = "[".repeat(1000) + &"]".repeat(1000);
        assert!(parse(&s).is_err());
    }

    #[test]
    fn jsonl_parsing() {
        let v = parse_jsonl("{\"a\":1}\n\n[1,2]\n").unwrap();
        assert_eq!(v.len(), 2);
        let e = parse_jsonl("{\"a\":1}\nnope").unwrap_err();
        assert_eq!(e.0, 2);
    }

    #[test]
    fn float_formatting_is_valid_json() {
        for x in [1.0f64, -0.5, 1e-9, 1e25, 0.1 + 0.2, 123456.75] {
            let s = Value::float(x).to_json();
            assert!(parse(&s).is_ok(), "bad float json: {}", s);
        }
    }
}
