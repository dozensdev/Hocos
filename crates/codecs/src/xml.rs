//! XML DOM parser/serializer with JSON mapping helpers and an XPath subset.
//! XPath support: `/a/b`, `//tag`, `*`, `@attr`, `text()`, predicates
//! `[n]` (1-based), `[@attr]`, `[@attr='value']`.

use crate::encode::html_decode;
use hocos_core::json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlNode>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum XmlNode {
    Element(Element),
    Text(String),
    Comment(String),
    CData(String),
    Pi(String),
}

#[derive(Clone, Debug)]
pub struct Document {
    pub prolog: Option<String>,
    pub doctype: Option<String>,
    pub root: Element,
}

impl Element {
    pub fn new(name: &str) -> Self {
        Element { name: name.to_string(), attrs: Vec::new(), children: Vec::new() }
    }
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn child_elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|n| match n {
            XmlNode::Element(e) => Some(e),
            _ => None,
        })
    }
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.child_elements().filter(move |e| e.name == name)
    }
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.child_elements().find(|e| e.name == name)
    }
    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for n in &self.children {
            match n {
                XmlNode::Text(t) | XmlNode::CData(t) => out.push_str(t),
                XmlNode::Element(e) => out.push_str(&e.text_content()),
                _ => {}
            }
        }
        out
    }
    /// Append a text child.
    pub fn push_text(&mut self, text: &str) {
        self.children.push(XmlNode::Text(text.to_string()));
    }
    pub fn push_child(&mut self, child: Element) {
        self.children.push(XmlNode::Element(child));
    }
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

pub fn parse(input: &str) -> Result<Document, String> {
    let s = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut p = XmlParser { s, b: s.as_bytes(), i: 0 };
    p.document()
}

struct XmlParser<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
}

impl<'a> XmlParser<'a> {
    fn err<T>(&self, msg: impl Into<String>) -> Result<T, String> {
        let mut line = 1usize;
        let mut col = 1usize;
        for (idx, c) in self.s.char_indices() {
            if idx >= self.i {
                break;
            }
            if c == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        Err(format!("{} at line {}, column {}", msg.into(), line, col))
    }
    fn starts(&self, pat: &str) -> bool {
        self.b[self.i..].starts_with(pat.as_bytes())
    }
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\n' | b'\r') {
            self.i += 1;
        }
    }
    fn find_from(&self, pat: &str, start: usize) -> Option<usize> {
        self.s.get(start..)?.find(pat).map(|p| p + start)
    }

    fn document(&mut self) -> Result<Document, String> {
        let mut prolog = None;
        let mut doctype = None;
        let mut root: Option<Element> = None;
        loop {
            self.skip_ws();
            if self.i >= self.b.len() {
                break;
            }
            if self.starts("<?") {
                let start = self.i;
                let end = self.find_from("?>", self.i + 2).ok_or_else(|| "unterminated processing instruction".to_string())? + 2;
                if root.is_none() && prolog.is_none() && self.s[start..].starts_with("<?xml") {
                    prolog = Some(self.s[start..end].to_string());
                }
                self.i = end;
                continue;
            }
            if self.starts("<!--") {
                let end = self.find_from("-->", self.i + 4).ok_or_else(|| "unterminated comment".to_string())? + 3;
                self.i = end;
                continue;
            }
            if self.starts("<!DOCTYPE") || self.starts("<!doctype") {
                let start = self.i;
                let mut j = self.i + 9;
                let mut depth = 0i32;
                let bytes = self.b;
                while j < bytes.len() {
                    match bytes[j] {
                        b'[' => depth += 1,
                        b']' => depth -= 1,
                        b'>' if depth <= 0 => {
                            j += 1;
                            break;
                        }
                        _ => {}
                    }
                    j += 1;
                }
                doctype = Some(self.s[start..j].to_string());
                self.i = j;
                continue;
            }
            if self.starts("<!") {
                // Other declarations (e.g. <!ENTITY ...>) — skip.
                let end = self.find_from(">", self.i + 2).ok_or_else(|| "unterminated declaration".to_string())? + 1;
                self.i = end;
                continue;
            }
            if self.starts("<") {
                if root.is_some() {
                    return self.err("unexpected second root element");
                }
                root = Some(self.element()?);
                continue;
            }
            // Text outside root: only whitespace is allowed.
            let next = self.b[self.i..].iter().position(|&c| c == b'<').map(|p| p + self.i).unwrap_or(self.b.len());
            if !self.s[self.i..next].trim().is_empty() {
                return self.err("text is not allowed outside the root element");
            }
            self.i = next;
        }
        let root = match root {
            Some(r) => r,
            None => return self.err("document has no root element"),
        };
        Ok(Document { prolog, doctype, root })
    }

    fn read_name(&mut self) -> Result<String, String> {
        let start = self.i;
        while self.i < self.b.len() {
            let c = self.b[self.i];
            if c.is_ascii_whitespace() || matches!(c, b'/' | b'>' | b'=' | b'<' | b'"' | b'\'') {
                break;
            }
            self.i += 1;
        }
        if self.i == start {
            return self.err("expected a name");
        }
        Ok(self.s[start..self.i].to_string())
    }

    fn element(&mut self) -> Result<Element, String> {
        self.i += 1; // '<'
        let name = self.read_name()?;
        let mut el = Element::new(&name);
        loop {
            self.skip_ws();
            if self.i >= self.b.len() {
                return self.err(format!("unterminated start tag <{}>", name));
            }
            if self.starts("/>") {
                self.i += 2;
                return Ok(el);
            }
            if self.starts(">") {
                self.i += 1;
                break;
            }
            let attr_name = self.read_name()?;
            self.skip_ws();
            let value = if self.b.get(self.i) == Some(&b'=') {
                self.i += 1;
                self.skip_ws();
                let quote = match self.b.get(self.i) {
                    Some(&q @ b'"') | Some(&q @ b'\'') => {
                        self.i += 1;
                        Some(q)
                    }
                    _ => None,
                };
                let start = self.i;
                match quote {
                    Some(q) => {
                        while self.i < self.b.len() && self.b[self.i] != q {
                            self.i += 1;
                        }
                        if self.i >= self.b.len() {
                            return self.err(format!("unterminated attribute value for '{}'", attr_name));
                        }
                        let raw = self.s[start..self.i].to_string();
                        self.i += 1;
                        raw
                    }
                    None => {
                        while self.i < self.b.len() && !self.b[self.i].is_ascii_whitespace() && !matches!(self.b[self.i], b'>' | b'/') {
                            self.i += 1;
                        }
                        self.s[start..self.i].to_string()
                    }
                }
            } else {
                String::new()
            };
            let decoded = html_decode(&value);
            if let Some(slot) = el.attrs.iter_mut().find(|(k, _)| *k == attr_name) {
                slot.1 = decoded;
            } else {
                el.attrs.push((attr_name, decoded));
            }
        }
        // Content
        loop {
            if self.i >= self.b.len() {
                return self.err(format!("unexpected end of document: <{}> is never closed", name));
            }
            if self.starts("</") {
                self.i += 2;
                let close = self.read_name()?;
                self.skip_ws();
                if self.b.get(self.i) != Some(&b'>') {
                    return self.err(format!("expected '>' in closing tag </{}>", close));
                }
                self.i += 1;
                if close != name {
                    return self.err(format!("mismatched closing tag: expected </{}>, found </{}>", name, close));
                }
                return Ok(el);
            }
            if self.starts("<!--") {
                let end = self.find_from("-->", self.i + 4).ok_or_else(|| "unterminated comment".to_string())?;
                el.children.push(XmlNode::Comment(self.s[self.i + 4..end].to_string()));
                self.i = end + 3;
                continue;
            }
            if self.starts("<![CDATA[") {
                let end = self.find_from("]]>", self.i + 9).ok_or_else(|| "unterminated CDATA section".to_string())?;
                el.children.push(XmlNode::CData(self.s[self.i + 9..end].to_string()));
                self.i = end + 3;
                continue;
            }
            if self.starts("<?") {
                let end = self.find_from("?>", self.i + 2).ok_or_else(|| "unterminated processing instruction".to_string())?;
                el.children.push(XmlNode::Pi(self.s[self.i + 2..end].to_string()));
                self.i = end + 2;
                continue;
            }
            if self.starts("<") {
                let child = self.element()?;
                el.children.push(XmlNode::Element(child));
                continue;
            }
            let next = self.b[self.i..].iter().position(|&c| c == b'<').map(|p| p + self.i).unwrap_or(self.b.len());
            let raw = &self.s[self.i..next];
            el.children.push(XmlNode::Text(html_decode(raw)));
            self.i = next;
        }
    }
}

// ---------------------------------------------------------------------------
// Serializer
// ---------------------------------------------------------------------------

pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

pub fn escape_attr(s: &str) -> String {
    crate::markdown::escape_html(s)
}

pub fn to_string(el: &Element) -> String {
    let mut out = String::new();
    write_element(el, false, 0, &mut out);
    out
}

pub fn to_string_pretty(el: &Element) -> String {
    let mut out = String::new();
    write_element(el, true, 0, &mut out);
    out.push('\n');
    out
}

fn write_element(el: &Element, pretty: bool, depth: usize, out: &mut String) {
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in &el.attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        out.push_str(&escape_attr(v));
        out.push('"');
    }
    if el.children.is_empty() {
        out.push_str("/>");
        return;
    }
    out.push('>');
    let block = pretty && el.children.iter().all(|n| matches!(n, XmlNode::Element(_) | XmlNode::Comment(_)));
    if block {
        out.push('\n');
    }
    for child in &el.children {
        match child {
            XmlNode::Element(e) => {
                if block {
                    out.push_str(&"  ".repeat(depth + 1));
                }
                write_element(e, pretty, depth + 1, out);
                if block {
                    out.push('\n');
                }
            }
            XmlNode::Text(t) => out.push_str(&escape_text(t)),
            XmlNode::CData(t) => {
                out.push_str("<![CDATA[");
                out.push_str(t);
                out.push_str("]]>");
            }
            XmlNode::Comment(c) => {
                if block {
                    out.push_str(&"  ".repeat(depth + 1));
                }
                out.push_str("<!--");
                out.push_str(c);
                out.push_str("-->");
                if block {
                    out.push('\n');
                }
            }
            XmlNode::Pi(p) => {
                out.push_str("<?");
                out.push_str(p);
                out.push_str("?>");
            }
        }
    }
    if block {
        out.push_str(&"  ".repeat(depth));
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push('>');
}

// ---------------------------------------------------------------------------
// JSON mapping
// ---------------------------------------------------------------------------

/// XML element -> JSON value: attributes become `@name`, text becomes `#text`,
/// repeated child names become arrays, a text-only element becomes a string.
pub fn element_to_value(el: &Element) -> Value {
    let mut child_pairs: Vec<(String, Value)> = Vec::new();
    let mut text = String::new();
    let mut has_child_elements = false;
    for child in &el.children {
        match child {
            XmlNode::Element(e) => {
                has_child_elements = true;
                let v = element_to_value(e);
                if let Some(slot) = child_pairs.iter_mut().find(|(k, _)| *k == e.name) {
                    match &mut slot.1 {
                        Value::Arr(a) => a.push(v),
                        existing => {
                            let old = std::mem::replace(existing, Value::Null);
                            *existing = Value::Arr(vec![old, v]);
                        }
                    }
                } else {
                    child_pairs.push((e.name.clone(), v));
                }
            }
            XmlNode::Text(t) | XmlNode::CData(t) => text.push_str(t),
            XmlNode::Comment(_) | XmlNode::Pi(_) => {}
        }
    }
    if !has_child_elements && el.attrs.is_empty() {
        return Value::Str(text);
    }
    let mut pairs: Vec<(String, Value)> = Vec::new();
    for (k, v) in &el.attrs {
        pairs.push((format!("@{}", k), Value::Str(v.clone())));
    }
    pairs.extend(child_pairs);
    if has_child_elements {
        if !text.trim().is_empty() {
            pairs.push(("#text".to_string(), Value::Str(text)));
        }
    } else {
        pairs.push(("#text".to_string(), Value::Str(text)));
    }
    Value::Obj(pairs)
}

/// JSON value -> XML element. `@name` keys are attributes, `#text` is text.
pub fn value_to_element(name: &str, v: &Value) -> Element {
    let mut el = Element::new(name);
    match v {
        Value::Obj(pairs) => {
            for (k, val) in pairs {
                if let Some(attr) = k.strip_prefix('@') {
                    let s = match val {
                        Value::Str(s) => s.clone(),
                        Value::Null => String::new(),
                        other => other.to_json(),
                    };
                    el.attrs.push((attr.to_string(), s));
                } else if k == "#text" {
                    match val {
                        Value::Null => {}
                        Value::Str(s) => el.push_text(s),
                        other => el.push_text(&other.to_json()),
                    }
                } else {
                    match val {
                        Value::Arr(items) => {
                            for item in items {
                                el.children.push(XmlNode::Element(value_to_element(k, item)));
                            }
                        }
                        Value::Null => el.children.push(XmlNode::Element(Element::new(k))),
                        other => el.children.push(XmlNode::Element(value_to_element(k, other))),
                    }
                }
            }
        }
        Value::Arr(items) => {
            for item in items {
                el.children.push(XmlNode::Element(value_to_element("item", item)));
            }
        }
        Value::Null => {}
        Value::Str(s) => el.push_text(s),
        other => el.push_text(&other.to_json()),
    }
    el
}

/// Wrap a JSON value in a root element and serialize it.
pub fn value_to_xml(v: &Value, root_name: &str, pretty: bool) -> String {
    let el = value_to_element(root_name, v);
    if pretty {
        let mut out = to_string_pretty(&el);
        if out.ends_with('\n') {
            out.pop();
        }
        out
    } else {
        to_string(&el)
    }
}

/// Parse XML and map the root element to a JSON value.
pub fn parse_to_value(input: &str) -> Result<Value, String> {
    let doc = parse(input)?;
    Ok(element_to_value(&doc.root))
}

// ---------------------------------------------------------------------------
// XPath subset
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum XResult<'a> {
    Element(&'a Element),
    Text(String),
}

impl<'a> XResult<'a> {
    pub fn to_value(&self) -> Value {
        match self {
            XResult::Element(e) => element_to_value(e),
            XResult::Text(t) => Value::Str(t.clone()),
        }
    }
    pub fn text(&self) -> String {
        match self {
            XResult::Element(e) => e.text_content(),
            XResult::Text(t) => t.clone(),
        }
    }
}

#[derive(Debug)]
enum Step {
    Child(String),
    Descendant(String),
    Attr(String),
    Text,
    SelfNode,
}

#[derive(Debug)]
enum Predicate {
    Index(usize),
    HasAttr(String),
    AttrEq(String, String),
    TextEq(String),
}

/// Evaluate a simple XPath expression against a document.
pub fn xpath<'a>(doc: &'a Document, expr: &str) -> Result<Vec<XResult<'a>>, String> {
    let expr = expr.trim();
    if expr.is_empty() {
        return Err("empty XPath expression".into());
    }
    let mut steps: Vec<(Step, Option<Predicate>)> = Vec::new();
    let chars: Vec<char> = expr.chars().collect();
    let mut i = 0;
    let absolute = chars[0] == '/';
    while i < chars.len() {
        let mut descendant = false;
        while i < chars.len() && chars[i] == '/' {
            if i + 1 < chars.len() && chars[i + 1] == '/' {
                descendant = true;
                i += 2;
            } else {
                i += 1;
            }
        }
        if i >= chars.len() {
            break;
        }
        // Read name (allow @, *, (, ), ., -, _, :)
        let start = i;
        while i < chars.len() && !matches!(chars[i], '/' | '[') {
            i += 1;
        }
        let token: String = chars[start..i].iter().collect();
        let token = token.trim();
        let step = if i == 2 && &expr[..2] == "//" && token.is_empty() {
            Step::Descendant("*".into())
        } else if token == "*" {
            if descendant { Step::Descendant("*".into()) } else { Step::Child("*".into()) }
        } else if token == "." {
            Step::SelfNode
        } else if token == "text()" {
            Step::Text
        } else if let Some(attr) = token.strip_prefix('@') {
            Step::Attr(attr.to_string())
        } else if token.is_empty() {
            return Err(format!("invalid XPath expression near position {}", i));
        } else if token.contains("::") {
            return Err(format!("XPath axis '{}' is not supported (only child, // and @attr)", token));
        } else if descendant {
            Step::Descendant(token.to_string())
        } else {
            Step::Child(token.to_string())
        };
        let mut pred = None;
        if i < chars.len() && chars[i] == '[' {
            let close = chars[i..].iter().position(|&c| c == ']').ok_or("unterminated XPath predicate '['")? + i;
            let p: String = chars[i + 1..close].iter().collect();
            pred = Some(parse_predicate(p.trim())?);
            i = close + 1;
        }
        steps.push((step, pred));
    }
    if steps.is_empty() {
        return Err("invalid XPath expression".into());
    }

    // Initial set: the root element. An absolute path's first step is matched
    // against the root itself; `//` steps search the whole tree.
    let mut elements: Vec<&Element> = vec![&doc.root];
    let mut steps = steps;
    if absolute && !steps.is_empty() {
        let first = steps.remove(0);
        match first.0 {
            Step::Descendant(name) => {
                steps.insert(0, (Step::Descendant(name), first.1));
            }
            Step::Child(name) => {
                if name == "*" || doc.root.name == name {
                    elements = apply_predicate(vec![&doc.root], first.1);
                } else {
                    elements = Vec::new();
                }
            }
            Step::SelfNode => {
                elements = apply_predicate(vec![&doc.root], first.1);
            }
            other => {
                steps.insert(0, (other, first.1));
            }
        }
    }

    let mut non_elements: Option<Vec<XResult<'a>>> = None;
    for (step, pred) in steps {
        match step {
            Step::Attr(name) => {
                let mut out = Vec::new();
                for el in &elements {
                    if let Some(v) = el.attr(&name) {
                        out.push(XResult::Text(v.to_string()));
                    }
                }
                non_elements = Some(out);
                elements = Vec::new();
                break;
            }
            Step::Text => {
                let mut out = Vec::new();
                for el in &elements {
                    out.push(XResult::Text(el.text_content()));
                }
                non_elements = Some(out);
                elements = Vec::new();
                break;
            }
            other => {
                elements = apply_element_step(elements, other, pred);
            }
        }
    }
    if let Some(ne) = non_elements {
        return Ok(ne);
    }
    Ok(elements.into_iter().map(XResult::Element).collect())
}

fn apply_element_step<'a>(elements: Vec<&'a Element>, step: Step, pred: Option<Predicate>) -> Vec<&'a Element> {
    let mut matched: Vec<&'a Element> = Vec::new();
    match step {
        Step::SelfNode => matched = elements,
        Step::Child(name) => {
            for el in elements {
                for c in el.child_elements() {
                    if name == "*" || c.name == name {
                        matched.push(c);
                    }
                }
            }
        }
        Step::Descendant(name) => {
            for el in elements {
                collect_descendants(el, &name, &mut matched, true);
            }
        }
        _ => {}
    }
    apply_predicate(matched, pred)
}

fn collect_descendants<'a>(el: &'a Element, name: &str, out: &mut Vec<&'a Element>, include_self: bool) {
    if include_self && (name == "*" || el.name == name) {
        out.push(el);
    }
    if el.name == name && !include_self && name != "*" {
        // no-op: callers pass include_self=true for the top element only
    }
    let _ = include_self;
    for c in el.child_elements() {
        if name == "*" || c.name == name {
            out.push(c);
        }
        collect_descendants(c, name, out, false);
    }
}

fn parse_predicate(p: &str) -> Result<Predicate, String> {
    if let Ok(n) = p.parse::<usize>() {
        return Ok(Predicate::Index(n));
    }
    if let Some(inner) = p.strip_prefix('@') {
        if let Some(eq) = inner.find('=') {
            let name = inner[..eq].trim();
            let val = inner[eq + 1..].trim().trim_matches(['\'', '"']);
            return Ok(Predicate::AttrEq(name.to_string(), val.to_string()));
        }
        return Ok(Predicate::HasAttr(inner.trim().to_string()));
    }
    if let Some(eq) = p.find('=') {
        let name = p[..eq].trim();
        let val = p[eq + 1..].trim().trim_matches(['\'', '"']);
        if name == "text()" {
            return Ok(Predicate::TextEq(val.to_string()));
        }
        return Err(format!("unsupported XPath predicate '[{}]' (supported: [n], [@attr], [@attr='v'])", p));
    }
    Err(format!("unsupported XPath predicate '[{}]'", p))
}

fn apply_predicate<'a>(items: Vec<&'a Element>, pred: Option<Predicate>) -> Vec<&'a Element> {
    match pred {
        None => items,
        Some(Predicate::Index(n)) => items.into_iter().nth(n.saturating_sub(1)).into_iter().collect(),
        Some(Predicate::HasAttr(a)) => items.into_iter().filter(|e| e.attr(&a).is_some()).collect(),
        Some(Predicate::AttrEq(a, v)) => items.into_iter().filter(|e| e.attr(&a) == Some(v.as_str())).collect(),
        Some(Predicate::TextEq(v)) => items.into_iter().filter(|e| e.text_content().trim() == v).collect(),
    }
}

// ---------------------------------------------------------------------------
// Helpers for HTML/RSS consumers
// ---------------------------------------------------------------------------

pub fn find_first<'a>(el: &'a Element, name: &str) -> Option<&'a Element> {
    if el.name == name {
        return Some(el);
    }
    for c in el.child_elements() {
        if let Some(f) = find_first(c, name) {
            return Some(f);
        }
    }
    None
}

pub fn find_all<'a>(el: &'a Element, name: &str, out: &mut Vec<&'a Element>) {
    if el.name == name || name == "*" {
        out.push(el);
    }
    for c in el.child_elements() {
        find_all(c, name, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<catalog count="2">
  <!-- books -->
  <book id="b1" lang="en">
    <title>First &amp; Best</title>
    <price currency="USD">10.50</price>
    <tags><tag>a</tag><tag>b</tag></tags>
  </book>
  <book id="b2">
    <title>Second</title>
  </book>
  <empty/>
</catalog>"#;

    #[test]
    fn parse_and_serialize() {
        let doc = parse(SAMPLE).unwrap();
        assert!(doc.prolog.as_deref().unwrap().starts_with("<?xml"));
        assert_eq!(doc.root.name, "catalog");
        assert_eq!(doc.root.attr("count"), Some("2"));
        let books: Vec<_> = doc.root.children_named("book").collect();
        assert_eq!(books.len(), 2);
        assert_eq!(books[0].child("title").unwrap().text_content(), "First & Best");
        assert_eq!(books[0].child("price").unwrap().attr("currency"), Some("USD"));
        let s = to_string(&doc.root);
        let reparsed = parse(&s).unwrap();
        assert_eq!(reparsed.root, doc.root);
        let p = to_string_pretty(&doc.root);
        assert!(parse(&p).is_ok());
        assert!(p.contains("  <book"));
    }

    #[test]
    fn json_mapping() {
        let v = parse_to_value("<root><a>1</a><b x=\"y\">t</b><c/><d>1</d><d>2</d></root>").unwrap();
        assert_eq!(v.get("a").unwrap().as_str(), Some("1"));
        let b = v.get("b").unwrap();
        assert_eq!(b.get_str("@x"), Some("y"));
        assert_eq!(b.get_str("#text"), Some("t"));
        assert_eq!(v.get("c").unwrap().as_str(), Some(""));
        assert_eq!(v.get_arr("d").unwrap().len(), 2);
        let x = value_to_xml(&hocos_core::json::parse(r#"{"@id":"7","name":"x","item":["a","b"],"meta":{"k":"v"}}"#).unwrap(), "root", false);
        assert_eq!(x, r#"<root id="7"><name>x</name><item>a</item><item>b</item><meta><k>v</k></meta></root>"#);
        let back = parse_to_value(&x).unwrap();
        assert_eq!(back.get_str("@id"), Some("7"));
        assert_eq!(back.get_arr("item").unwrap().len(), 2);
    }

    #[test]
    fn cdata_comments_entities() {
        let doc = parse("<r><script><![CDATA[if (a < b && c > d) {}]]></script><!-- c --><t>&lt;hi&gt; &#233; &quot;q&quot; &apos;a&apos;</t></r>").unwrap();
        assert_eq!(doc.root.child("script").unwrap().text_content(), "if (a < b && c > d) {}");
        assert_eq!(doc.root.child("t").unwrap().text_content(), "<hi> é \"q\" 'a'");
        let s = to_string(&doc.root);
        assert!(s.contains("<![CDATA[if (a < b && c > d) {}]]>"));
    }

    #[test]
    fn error_cases() {
        assert!(parse("<a><b></a></b>").is_err());
        assert!(parse("<a>").is_err());
        assert!(parse("no xml at all").is_err());
        assert!(parse("<a/><b/>").is_err());
        assert!(parse("<a x=1/>").is_ok());
    }

    #[test]
    fn xpath_subset() {
        let doc = parse(SAMPLE).unwrap();
        let all = xpath(&doc, "//tag").unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].text(), "b");
        let titles = xpath(&doc, "//book/title").unwrap();
        assert_eq!(titles.len(), 2);
        assert_eq!(titles[0].text(), "First & Best");
        let by_attr = xpath(&doc, "//book[@id='b2']/title").unwrap();
        assert_eq!(by_attr.len(), 1);
        assert_eq!(by_attr[0].text(), "Second");
        let ids = xpath(&doc, "//book/@id").unwrap();
        assert_eq!(ids, vec![XResult::Text("b1".into()), XResult::Text("b2".into())]);
        let second = xpath(&doc, "/catalog/book[2]/title/text()").unwrap();
        assert_eq!(second[0].text(), "Second");
        let any = xpath(&doc, "//*[@lang]").unwrap();
        assert_eq!(any.len(), 1);
        assert!(xpath(&doc, "//book[price='10.50']").is_err());
        assert!(xpath(&doc, "//book[1]").is_ok());
    }
}
