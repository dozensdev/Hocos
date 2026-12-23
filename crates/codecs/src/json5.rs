//! JSON5 parser (comments, trailing commas, single quotes, unquoted keys, hex
//! numbers, leading/trailing decimal points, Infinity/NaN) producing `Value`.

use hocos_core::json::{Number, Value};

const MAX_DEPTH: usize = 256;

pub fn parse(input: &str) -> Result<Value, String> {
    let s = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut p = P5 { c: s.as_bytes(), i: 0, line: 1 };
    p.skip_ws();
    let v = p.value(0)?;
    p.skip_ws();
    if p.i < p.c.len() {
        return p.err("unexpected trailing characters after JSON5 value");
    }
    Ok(v)
}

struct P5<'a> {
    c: &'a [u8],
    i: usize,
    line: usize,
}

impl<'a> P5<'a> {
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, String> {
        Err(format!("{} (line {})", msg.into(), self.line))
    }
    fn peek(&self) -> Option<u8> {
        self.c.get(self.i).copied()
    }
    fn peek_at(&self, n: usize) -> Option<u8> {
        self.c.get(self.i + n).copied()
    }
    fn bump(&mut self) -> Option<u8> {
        let b = self.peek();
        if b.is_some() {
            self.i += 1;
        }
        b
    }
    fn skip_ws(&mut self) {
        loop {
            while let Some(c) = self.peek() {
                match c {
                    b' ' | b'\t' | b'\r' | b'\n' => {
                        if c == b'\n' {
                            self.line += 1;
                        }
                        self.i += 1;
                    }
                    0x0b | 0x0c | 0xa0 => self.i += 1,
                    // UTF-8 non-breaking space / BOM / line separators (multi-byte)
                    0xC2 if self.peek_at(1) == Some(0xA0) => self.i += 2,
                    0xEF if self.c[self.i..].starts_with(&[0xEF, 0xBB, 0xBF]) => self.i += 3,
                    0xE2 if self.c[self.i..].starts_with(&[0xE2, 0x80, 0xA8]) || self.c[self.i..].starts_with(&[0xE2, 0x80, 0xA9]) => {
                        self.i += 3;
                        self.line += 1;
                    }
                    _ => break,
                }
            }
            if self.peek() == Some(b'/') {
                match self.peek_at(1) {
                    Some(b'/') => {
                        self.i += 2;
                        while let Some(c) = self.peek() {
                            self.i += 1;
                            if c == b'\n' {
                                self.line += 1;
                                break;
                            }
                        }
                        continue;
                    }
                    Some(b'*') => {
                        self.i += 2;
                        let mut closed = false;
                        while self.i < self.c.len() {
                            if self.peek() == Some(b'*') && self.peek_at(1) == Some(b'/') {
                                self.i += 2;
                                closed = true;
                                break;
                            }
                            if self.peek() == Some(b'\n') {
                                self.line += 1;
                            }
                            self.i += 1;
                        }
                        if !closed {
                            // Leave the cursor at EOF: the caller reports an unexpected end.
                            self.i = self.c.len();
                            return;
                        }
                        continue;
                    }
                    _ => break,
                }
            }
            break;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return self.err("JSON5 nesting is too deep (max 256)");
        }
        self.skip_ws();
        match self.peek() {
            None => self.err("unexpected end of JSON5 input"),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') | Some(b'\'') => Ok(Value::Str(self.string()?)),
            Some(b't') => self.literal_word("true", Value::Bool(true)),
            Some(b'f') => self.literal_word("false", Value::Bool(false)),
            Some(b'n') => self.literal_word("null", Value::Null),
            Some(b'N') => self.literal_word("NaN", Value::Null),
            Some(b'I') => self.literal_word("Infinity", Value::Null),
            Some(b'+') | Some(b'-') => self.signed(),
            Some(c) if c.is_ascii_digit() || c == b'.' => self.number(),
            Some(c) => self.err(format!("unexpected character '{}'", c as char)),
        }
    }

    fn literal_word(&mut self, word: &str, v: Value) -> Result<Value, String> {
        if self.c[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            // make sure it isn't a prefix of an identifier
            if let Some(c) = self.peek() {
                if c.is_ascii_alphanumeric() || c == b'_' {
                    return self.err(format!("invalid literal near '{}'", word));
                }
            }
            Ok(v)
        } else {
            self.err(format!("invalid literal, expected '{}'", word))
        }
    }

    fn signed(&mut self) -> Result<Value, String> {
        let sign = self.bump().unwrap();
        if self.c[self.i..].starts_with(b"Infinity") {
            self.i += 8;
            return Ok(Value::Null);
        }
        if self.c[self.i..].starts_with(b"NaN") {
            self.i += 3;
            return Ok(Value::Null);
        }
        match self.peek() {
            Some(c) if c.is_ascii_digit() || c == b'.' => {
                self.i -= 1;
                let v = self.number()?;
                let _ = sign;
                Ok(v)
            }
            _ => self.err("expected a number after sign"),
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, String> {
        self.i += 1;
        let mut pairs: Vec<(String, Value)> = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == Some(b'}') {
                self.i += 1;
                return Ok(Value::Obj(pairs));
            }
            if self.peek().is_none() {
                return self.err("unterminated object");
            }
            let key = match self.peek() {
                Some(b'"') | Some(b'\'') => self.string()?,
                Some(_) => self.identifier()?,
                None => return self.err("unterminated object"),
            };
            self.skip_ws();
            if self.peek() != Some(b':') {
                return self.err("expected ':' after object key");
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
                    return Ok(Value::Obj(pairs));
                }
                Some(c) => return self.err(format!("expected ',' or '}}' in object, found '{}'", c as char)),
                None => return self.err("unterminated object"),
            }
        }
    }

    fn identifier(&mut self) -> Result<String, String> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80 {
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i == start {
            return self.err("expected an identifier key");
        }
        let s = std::str::from_utf8(&self.c[start..self.i]).map_err(|_| "invalid UTF-8 in identifier".to_string())?;
        // first char must not be a digit
        if s.as_bytes()[0].is_ascii_digit() {
            return self.err("identifier keys cannot start with a digit");
        }
        Ok(s.to_string())
    }

    fn array(&mut self, depth: usize) -> Result<Value, String> {
        self.i += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            if self.peek() == Some(b']') {
                self.i += 1;
                return Ok(Value::Arr(items));
            }
            if self.peek().is_none() {
                return self.err("unterminated array");
            }
            items.push(self.value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.i += 1;
                }
                Some(b']') => {
                    self.i += 1;
                    return Ok(Value::Arr(items));
                }
                Some(c) => return self.err(format!("expected ',' or ']' in array, found '{}'", c as char)),
                None => return self.err("unterminated array"),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        let quote = self.bump().unwrap();
        let mut out = String::new();
        loop {
            let c = match self.bump() {
                Some(c) => c,
                None => return self.err("unterminated string"),
            };
            if c == quote {
                return Ok(out);
            }
            if c == b'\\' {
                let e = match self.bump() {
                    Some(e) => e,
                    None => return self.err("unterminated escape sequence"),
                };
                match e {
                    b'"' => out.push('"'),
                    b'\'' => out.push('\''),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{08}'),
                    b'f' => out.push('\u{0c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'v' => out.push('\u{0b}'),
                    b'0' => out.push('\0'),
                    b'x' => {
                        let v = self.hex(2)?;
                        out.push(char::from_u32(v).ok_or_else(|| format!("line {}: invalid \\x escape", self.line))?);
                    }
                    b'u' => {
                        let hi = self.hex(4)?;
                        let cp = if (0xD800..0xDC00).contains(&hi) {
                            if self.peek() == Some(b'\\') && self.peek_at(1) == Some(b'u') {
                                self.i += 2;
                                let lo = self.hex(4)?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return self.err("invalid low surrogate");
                                }
                                0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                            } else {
                                return self.err("unpaired high surrogate");
                            }
                        } else {
                            hi
                        };
                        out.push(char::from_u32(cp).ok_or_else(|| format!("line {}: invalid unicode escape", self.line))?);
                    }
                    b'\n' => {
                        self.line += 1;
                        // line continuation: emit nothing
                    }
                    b'\r' => {
                        if self.peek() == Some(b'\n') {
                            self.i += 1;
                            self.line += 1;
                        }
                    }
                    other => {
                        // JSON5 allows escaping any character: it stands for itself.
                        out.push(other as char);
                    }
                }
                continue;
            }
            if c == b'\n' || c == b'\r' {
                return self.err("unescaped newline in string (use \\n or a line continuation)");
            }
            if c < 0x80 {
                out.push(c as char);
            } else {
                // Copy the full UTF-8 character.
                let start = self.i - 1;
                let len = utf8_len(c);
                while self.i < self.c.len() && self.i < start + len {
                    self.i += 1;
                }
                match std::str::from_utf8(&self.c[start..self.i]) {
                    Ok(s) => out.push_str(s),
                    Err(_) => return self.err("invalid UTF-8 in string"),
                }
            }
        }
    }

    fn hex(&mut self, n: usize) -> Result<u32, String> {
        let mut v = 0u32;
        for _ in 0..n {
            let c = self.bump().ok_or_else(|| format!("line {}: truncated hex escape", self.line))?;
            let d = (c as char).to_digit(16).ok_or_else(|| format!("line {}: invalid hex digit", self.line))?;
            v = v * 16 + d;
        }
        Ok(v)
    }

    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        let mut negative = false;
        match self.bump() {
            Some(b'+') => {}
            Some(b'-') => negative = true,
            _ => self.i = start,
        }
        if self.peek() == Some(b'0') && matches!(self.peek_at(1), Some(b'x') | Some(b'X')) {
            self.i += 2;
            let hs = self.i;
            while matches!(self.peek(), Some(c) if c.is_ascii_hexdigit()) {
                self.i += 1;
            }
            if self.i == hs {
                return self.err("invalid hex number");
            }
            let s = std::str::from_utf8(&self.c[hs..self.i]).unwrap_or("0");
            let v = i128::from_str_radix(s, 16).map_err(|_| "hex number out of range".to_string())?;
            let signed = if negative { -v } else { v };
            if signed >= i64::MIN as i128 && signed <= i64::MAX as i128 {
                return Ok(Value::int(signed as i64));
            }
            return Ok(Value::float(signed as f64));
        }
        let mut is_float = false;
        let digits_start = self.i;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.i += 1;
        }
        let has_int_digits = self.i > digits_start;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.i += 1;
            let frac_start = self.i;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
            if !has_int_digits && self.i == frac_start {
                return self.err("invalid number");
            }
        } else if !has_int_digits {
            return self.err("invalid number");
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_float = true;
            self.i += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.i += 1;
            }
            let exp_start = self.i;
            while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                self.i += 1;
            }
            if self.i == exp_start {
                return self.err("invalid exponent");
            }
        }
        let text = std::str::from_utf8(&self.c[start..self.i]).unwrap_or("0");
        let clean = if text.starts_with('+') { &text[1..] } else { text };
        if !is_float {
            if let Ok(v) = clean.parse::<i64>() {
                return Ok(Value::int(v));
            }
        }
        match clean.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(Value::Num(Number::Float(f))),
            _ => self.err(format!("number out of range: '{}'", text)),
        }
    }
}

fn utf8_len(b: u8) -> usize {
    hocos_core::json::utf8_len(b) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json5_features() {
        let src = r#"{
            // comments
            unquoted: 'and you can quote me on that',
            /* block
               comment */
            singleQuotes: 'I can use "double quotes" here',
            trailing: [1, 2, 3,],
            hex: 0xdecaf,
            leadingDecimalPoint: .8675309,
            andTrailing: 8675309.,
            positiveSign: +1,
            nested: { a: 1, b: [true, null, false], },
            "quoted key": "value",
        }"#;
        let v = parse(src).unwrap();
        assert_eq!(v.get_str("unquoted"), Some("and you can quote me on that"));
        assert_eq!(v.get_str("singleQuotes"), Some("I can use \"double quotes\" here"));
        assert_eq!(v.get_arr("trailing").unwrap().len(), 3);
        assert_eq!(v.get_i64("hex"), Some(0xdecaf));
        assert_eq!(v.get_f64("leadingDecimalPoint"), Some(0.8675309));
        assert_eq!(v.get_f64("andTrailing"), Some(8675309.0));
        assert_eq!(v.get_i64("positiveSign"), Some(1));
        assert_eq!(v.get("nested").unwrap().get("b").unwrap().idx(1).unwrap(), &Value::Null);
        assert_eq!(v.get_str("quoted key"), Some("value"));
    }

    #[test]
    fn strings_and_escapes() {
        let v = parse(r#"{a: 'it\'s', b: "line\ncont", c: "x\u00e9", d: "continued \
  text", e: "\x41"}"#).unwrap();
        assert_eq!(v.get_str("a"), Some("it's"));
        assert_eq!(v.get_str("b"), Some("line\ncont"));
        assert_eq!(v.get_str("c"), Some("xé"));
        assert_eq!(v.get_str("d"), Some("continued   text"));
        assert_eq!(v.get_str("e"), Some("A"));
    }

    #[test]
    fn errors() {
        assert!(parse("{a: }").is_err());
        assert!(parse("{a: 1,, b: 2}").is_err());
        assert!(parse("{a: 'unterminated}").is_err());
        assert!(parse("{a: [1, 2}").is_err());
        assert!(parse("{} trailing").is_err());
        assert!(parse("{a: \"new\nline\"}").is_err());
        assert!(parse("[1, 2,]").is_ok());
    }

    #[test]
    fn non_finite_becomes_null() {
        let v = parse("[NaN, Infinity, -Infinity]").unwrap();
        assert_eq!(v, Value::Arr(vec![Value::Null, Value::Null, Value::Null]));
    }
}
