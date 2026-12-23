//! Lenient HTML parser (void elements, optional closing tags, raw script/style),
//! serializer, link/meta extraction and HTML -> Markdown conversion.

use crate::encode::html_decode;
use crate::xml::{escape_attr, Element, XmlNode};
pub use crate::xml::escape_text;
use hocos_core::json::Value;

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr",
];

const RAW_TEXT_TAGS: &[&str] = &["script", "style", "textarea", "title"];

const BLOCK_TAGS: &[&str] = &[
    "address", "article", "aside", "blockquote", "details", "dialog", "dd", "div", "dl", "dt", "fieldset",
    "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "hr", "li",
    "main", "nav", "ol", "p", "pre", "section", "table", "ul",
];

/// Parse an HTML document; returns a `#document` root element.
pub fn parse(input: &str) -> Element {
    let s = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut stack: Vec<Element> = vec![Element::new("#document")];
    while i < n {
        if bytes[i] == b'<' {
            if s[i..].starts_with("<!--") {
                let end = s[i + 4..].find("-->").map(|p| i + 4 + p).unwrap_or(n);
                let text = s[i + 4..end].to_string();
                push_child(&mut stack, XmlNode::Comment(text));
                i = if end < n { end + 3 } else { n };
                continue;
            }
            if s[i..].starts_with("<![CDATA[") {
                let end = s[i + 9..].find("]]>").map(|p| i + 9 + p).unwrap_or(n);
                push_child(&mut stack, XmlNode::CData(s[i + 9..end].to_string()));
                i = if end < n { end + 3 } else { n };
                continue;
            }
            if s[i..].starts_with("<!") || s[i..].starts_with("<?") {
                let end = s[i..].find('>').map(|p| i + p).unwrap_or(n);
                i = (end + 1).min(n);
                continue;
            }
            if s[i..].starts_with("</") {
                let mut j = i + 2;
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < n && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' && bytes[j] != b'/' {
                    j += 1;
                }
                let name = s[start..j].to_ascii_lowercase();
                while j < n && bytes[j] != b'>' {
                    j += 1;
                }
                i = (j + 1).min(n);
                if !name.is_empty() {
                    if let Some(pos) = stack.iter().rposition(|e| e.name == name) {
                        if pos > 0 {
                            while stack.len() > pos {
                                let child = stack.pop().unwrap();
                                stack.last_mut().unwrap().children.push(XmlNode::Element(child));
                            }
                        }
                    }
                }
                continue;
            }
            // Start tag: '<' followed by an ASCII letter.
            if i + 1 < n && bytes[i + 1].is_ascii_alphabetic() {
                let (el, self_closing, next_i) = parse_start_tag(s, i);
                i = next_i;
                auto_close(&mut stack, &el.name);
                let name = el.name.clone();
                let raw_text = RAW_TEXT_TAGS.contains(&name.as_str()) && !name.starts_with("#");
                let is_void = VOID_TAGS.contains(&name.as_str()) || self_closing;
                if is_void {
                    push_child(&mut stack, XmlNode::Element(el));
                } else {
                    stack.push(el);
                    if raw_text {
                        if let Some(end_pos) = find_ci(s, &format!("</{}", name), i) {
                            if end_pos > i {
                                let text = s[i..end_pos].to_string();
                                push_text(stack.last_mut().unwrap(), &html_decode(&text));
                            }
                            i = end_pos;
                        }
                    }
                }
                continue;
            }
            // A lone '<' that isn't markup.
            let next_lt = s[i + 1..].find('<').map(|p| i + 1 + p).unwrap_or(n);
            let text = &s[i..next_lt];
            push_text(stack.last_mut().unwrap(), &html_decode(text));
            i = next_lt;
            continue;
        }
        let next_lt = s[i..].find('<').map(|p| i + p).unwrap_or(n);
        let text = &s[i..next_lt];
        push_text(stack.last_mut().unwrap(), &html_decode(text));
        i = next_lt;
    }
    while stack.len() > 1 {
        let child = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(XmlNode::Element(child));
    }
    stack.remove(0)
}

fn push_child(stack: &mut Vec<Element>, node: XmlNode) {
    if let Some(top) = stack.last_mut() {
        top.children.push(node);
    }
}

fn push_text(el: &mut Element, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(XmlNode::Text(prev)) = el.children.last_mut() {
        prev.push_str(text);
    } else {
        el.children.push(XmlNode::Text(text.to_string()));
    }
}

fn auto_close(stack: &mut Vec<Element>, new_tag: &str) {
    loop {
        let top = match stack.last() {
            Some(e) if e.name != "#document" => e.name.as_str(),
            _ => return,
        };
        let close = match new_tag {
            "li" => top == "li",
            "dt" | "dd" => top == "dt" || top == "dd",
            "option" => top == "option",
            "optgroup" => top == "option" || top == "optgroup",
            "tr" => top == "td" || top == "th" || top == "tr",
            "td" | "th" => top == "td" || top == "th",
            "thead" | "tbody" | "tfoot" => matches!(top, "td" | "th" | "tr" | "thead" | "tbody" | "tfoot"),
            "p" => top == "p",
            "body" => top == "head",
            _ => false,
        };
        if close {
            close_top(stack);
            // Keep closing cascaded table/list elements of the same kind.
            if matches!(new_tag, "tr" | "thead" | "tbody" | "tfoot" | "li" | "dt" | "dd" | "option" | "td" | "th" | "p") {
                continue;
            }
            break;
        } else {
            break;
        }
    }
    // Opening a block element implicitly closes an open paragraph.
    if matches!(
        new_tag,
        "address" | "article" | "aside" | "blockquote" | "div" | "dl" | "fieldset" | "footer" | "form" | "h1" | "h2"
            | "h3" | "h4" | "h5" | "h6" | "header" | "hr" | "main" | "nav" | "ol" | "p" | "pre" | "section" | "table" | "ul"
    ) {
        if stack.last().map(|e| e.name == "p").unwrap_or(false) {
            close_top(stack);
        }
    }
}

/// Pop the innermost open element and attach it to its parent.
fn close_top(stack: &mut Vec<Element>) {
    if stack.len() > 1 {
        let child = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(XmlNode::Element(child));
    }
}

fn parse_start_tag(s: &str, start: usize) -> (Element, bool, usize) {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = start + 1;
    let name_start = i;
    while i < n && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' && bytes[i] != b'/' {
        i += 1;
    }
    let mut el = Element::new(&s[name_start..i].to_ascii_lowercase());
    let mut self_closing = false;
    loop {
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        if bytes[i] == b'>' {
            i += 1;
            break;
        }
        if bytes[i] == b'/' {
            if bytes.get(i + 1) == Some(&b'>') {
                self_closing = true;
                i += 2;
                break;
            }
            i += 1;
            continue;
        }
        // attribute name
        let an_start = i;
        while i < n && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let attr_name = s[an_start..i].to_ascii_lowercase();
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if let Some(&q) = bytes.get(i) {
                if q == b'"' || q == b'\'' {
                    i += 1;
                    let v_start = i;
                    while i < n && bytes[i] != q {
                        i += 1;
                    }
                    value = s[v_start..i].to_string();
                    if i < n {
                        i += 1;
                    }
                } else {
                    let v_start = i;
                    while i < n && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    value = s[v_start..i].to_string();
                }
            }
        }
        if !attr_name.is_empty() {
            let decoded = html_decode(&value);
            if let Some(slot) = el.attrs.iter_mut().find(|(k, _)| *k == attr_name) {
                slot.1 = decoded;
            } else {
                el.attrs.push((attr_name, decoded));
            }
        } else if i < n && bytes[i] != b'>' {
            i += 1; // skip stray character
        }
    }
    (el, self_closing, i)
}

fn find_ci(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let h = haystack.as_bytes();
    let nd = needle.as_bytes();
    if nd.is_empty() || h.len() < nd.len() {
        return None;
    }
    let mut i = from;
    while i + nd.len() <= h.len() {
        if h[i..i + nd.len()].eq_ignore_ascii_case(nd) {
            return Some(i);
        }
        i += 1;
    }
    None
}

// ---------------------------------------------------------------------------
// Serializer
// ---------------------------------------------------------------------------

pub fn serialize(root: &Element) -> String {
    let mut out = String::new();
    if root.name == "#document" || root.name == "html" {
        for c in &root.children {
            serialize_node(c, &mut out);
        }
    } else {
        write_element(root, &mut out);
    }
    out
}

fn serialize_node(n: &XmlNode, out: &mut String) {
    match n {
        XmlNode::Element(e) => write_element(e, out),
        XmlNode::Text(t) => out.push_str(&escape_text(t)),
        XmlNode::CData(t) => {
            out.push_str("<![CDATA[");
            out.push_str(t);
            out.push_str("]]>");
        }
        XmlNode::Comment(c) => {
            out.push_str("<!--");
            out.push_str(c);
            out.push_str("-->");
        }
        XmlNode::Pi(p) => {
            out.push_str("<?");
            out.push_str(p);
            out.push_str("?>");
        }
    }
}

fn write_element(el: &Element, out: &mut String) {
    out.push('<');
    out.push_str(&el.name);
    for (k, v) in &el.attrs {
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        out.push_str(&escape_attr(v));
        out.push('"');
    }
    out.push('>');
    if VOID_TAGS.contains(&el.name.as_str()) {
        return;
    }
    for c in &el.children {
        serialize_node(c, out);
    }
    out.push_str("</");
    out.push_str(&el.name);
    out.push('>');
}

// ---------------------------------------------------------------------------
// Extraction helpers
// ---------------------------------------------------------------------------

pub fn find_all<'a>(el: &'a Element, tag: &str, out: &mut Vec<&'a Element>) {
    if el.name == tag {
        out.push(el);
    }
    for c in el.child_elements() {
        find_all(c, tag, out);
    }
}

pub fn first<'a>(el: &'a Element, tag: &str) -> Option<&'a Element> {
    if el.name == tag {
        return Some(el);
    }
    for c in el.child_elements() {
        if let Some(f) = first(c, tag) {
            return Some(f);
        }
    }
    None
}

fn clean_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Extract links: `<a href>` entries with their visible text.
pub fn extract_links(root: &Element) -> Vec<Value> {
    let mut anchors = Vec::new();
    find_all(root, "a", &mut anchors);
    anchors
        .into_iter()
        .filter_map(|a| {
            let href = a.attr("href")?;
            let text = clean_text(&a.text_content());
            let mut pairs = vec![("href", Value::from(href)), ("text", Value::from(text))];
            if let Some(rel) = a.attr("rel") {
                pairs.push(("rel", Value::from(rel)));
            }
            Some(Value::obj(pairs))
        })
        .collect()
}

/// Extract page metadata: title, meta tags, canonical link, language, charset.
pub fn extract_meta(root: &Element) -> Value {
    let mut pairs: Vec<(String, Value)> = Vec::new();
    if let Some(title) = first(root, "title") {
        pairs.push(("title".into(), Value::from(clean_text(&title.text_content()))));
    }
    let mut metas = Vec::new();
    find_all(root, "meta", &mut metas);
    let mut meta_entries: Vec<(String, Value)> = Vec::new();
    for m in metas {
        let content = m.attr("content").unwrap_or("");
        if let Some(charset) = m.attr("charset") {
            pairs.push(("charset".into(), Value::from(charset.to_ascii_lowercase())));
        }
        if let Some(http_equiv) = m.attr("http-equiv") {
            if http_equiv.eq_ignore_ascii_case("content-type") && content.to_ascii_lowercase().contains("charset=") {
                if let Some(pos) = content.to_ascii_lowercase().find("charset=") {
                    let cs = content[pos + 8..].split([';', ' ']).next().unwrap_or("");
                    pairs.push(("charset".into(), Value::from(cs.to_ascii_lowercase())));
                }
            }
        }
        if let Some(name) = m.attr("name") {
            let key = name.to_ascii_lowercase();
            meta_entries.push((key.clone(), Value::from(content)));
            if matches!(key.as_str(), "description" | "keywords" | "author" | "viewport" | "robots") {
                pairs.push((key, Value::from(content)));
            }
        }
        if let Some(prop) = m.attr("property") {
            let key = prop.to_ascii_lowercase();
            if key.starts_with("og:") || key.starts_with("twitter:") {
                meta_entries.push((key, Value::from(content)));
            }
        }
    }
    if !meta_entries.is_empty() {
        pairs.push(("meta".into(), Value::Obj(meta_entries)));
    }
    let mut links = Vec::new();
    find_all(root, "link", &mut links);
    for l in links {
        if l.attr("rel").map(|r| r.eq_ignore_ascii_case("canonical")).unwrap_or(false) {
            if let Some(href) = l.attr("href") {
                pairs.push(("canonical".into(), Value::from(href)));
            }
        }
    }
    if let Some(html) = first(root, "html") {
        if let Some(lang) = html.attr("lang") {
            pairs.push(("lang".into(), Value::from(lang)));
        }
    }
    // Also accept a fragment without an <html> wrapper.
    if let Some(lang) = root.attr("lang") {
        if root.name == "html" && !pairs.iter().any(|(k, _)| k == "lang") {
            pairs.push(("lang".into(), Value::from(lang)));
        }
    }
    Value::Obj(pairs)
}

// ---------------------------------------------------------------------------
// HTML -> Markdown
// ---------------------------------------------------------------------------

pub fn to_markdown(root: &Element) -> String {
    let mut out = String::new();
    render_children(root, &mut out, true);
    cleanup_markdown(&out)
}

pub fn to_plain_text(root: &Element) -> String {
    let mut out = String::new();
    render_plain(root, &mut out);
    cleanup_markdown(&out)
}

fn render_plain(el: &Element, out: &mut String) {
    for child in &el.children {
        match child {
            XmlNode::Text(t) | XmlNode::CData(t) => out.push_str(t),
            XmlNode::Element(e) => {
                if matches!(e.name.as_str(), "script" | "style") {
                    continue;
                }
                let block = BLOCK_TAGS.contains(&e.name.as_str()) || e.name == "br";
                if block {
                    out.push('\n');
                }
                render_plain(e, out);
                if block {
                    out.push('\n');
                }
            }
            _ => {}
        }
    }
}

fn cleanup_markdown(s: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    for line in s.lines() {
        let trimmed_end = line.trim_end();
        if trimmed_end.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(trimmed_end.to_string());
        }
    }
    let joined = lines.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{}\n", trimmed)
    }
}

fn inline_text(el: &Element) -> String {
    let mut out = String::new();
    render_children(el, &mut out, false);
    out
}

fn render_children(el: &Element, out: &mut String, block_ctx: bool) {
    for child in &el.children {
        render_node(child, out, block_ctx);
    }
}

fn render_node(node: &XmlNode, out: &mut String, block_ctx: bool) {
    match node {
        XmlNode::Text(t) => {
            if block_ctx {
                out.push_str(t);
            } else {
                out.push_str(t);
            }
        }
        XmlNode::CData(t) => out.push_str(t),
        XmlNode::Comment(_) | XmlNode::Pi(_) => {}
        XmlNode::Element(e) => render_element(e, out),
    }
}

fn block_break(out: &mut String) {
    while out.ends_with(' ') {
        out.pop();
    }
    if !out.ends_with("\n\n") {
        if out.ends_with('\n') {
            out.push('\n');
        } else if !out.is_empty() {
            out.push_str("\n\n");
        }
    }
}

fn render_element(e: &Element, out: &mut String) {
    let name = e.name.as_str();
    let ws_collapse = |text: &str| -> String {
        let mut s = String::new();
        let mut last_space = false;
        for c in text.chars() {
            if c.is_whitespace() {
                if !last_space {
                    s.push(' ');
                }
                last_space = true;
            } else {
                s.push(c);
                last_space = false;
            }
        }
        s
    };
    match name {
        "script" | "style" | "head" | "noscript" | "template" => {}
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let level = name[1..].parse::<usize>().unwrap_or(1);
            block_break(out);
            out.push_str(&"#".repeat(level));
            out.push(' ');
            out.push_str(ws_collapse(&inline_text(e)).trim());
            block_break(out);
        }
        "p" => {
            block_break(out);
            let content = inline_text(e);
            out.push_str(ws_collapse(&content).trim());
            block_break(out);
        }
        "br" => out.push_str("  \n"),
        "hr" => {
            block_break(out);
            out.push_str("---");
            block_break(out);
        }
        "strong" | "b" => {
            let inner = inline_text(e);
            let t = inner.trim();
            if !t.is_empty() {
                out.push_str("**");
                out.push_str(t);
                out.push_str("**");
            }
        }
        "em" | "i" => {
            let inner = inline_text(e);
            let t = inner.trim();
            if !t.is_empty() {
                out.push('*');
                out.push_str(t);
                out.push('*');
            }
        }
        "code" | "kbd" | "samp" => {
            let t = e.text_content();
            out.push('`');
            out.push_str(&t);
            out.push('`');
        }
        "pre" => {
            block_break(out);
            let mut lang = String::new();
            if let Some(code) = e.child_elements().find(|c| c.name == "code") {
                if let Some(cls) = code.attr("class") {
                    if let Some(l) = cls.split_whitespace().find_map(|c| c.strip_prefix("language-")) {
                        lang = l.to_string();
                    }
                }
            }
            out.push_str("```");
            out.push_str(&lang);
            out.push('\n');
            out.push_str(&e.text_content());
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("```");
            block_break(out);
        }
        "a" => {
            let href = e.attr("href").unwrap_or("");
            let text = ws_collapse(&inline_text(e)).trim().to_string();
            if href.is_empty() {
                out.push_str(&text);
            } else {
                out.push('[');
                out.push_str(if text.is_empty() { href } else { &text });
                out.push_str("](");
                out.push_str(href);
                out.push(')');
            }
        }
        "img" => {
            let alt = e.attr("alt").unwrap_or("");
            let src = e.attr("src").unwrap_or("");
            if !src.is_empty() {
                out.push_str("![");
                out.push_str(alt);
                out.push_str("](");
                out.push_str(src);
                out.push(')');
            }
        }
        "ul" | "ol" => {
            block_break(out);
            let start = e.attr("start").and_then(|s| s.parse::<usize>().ok()).unwrap_or(1);
            let mut idx = start;
            for li in e.children.iter().filter_map(|c| match c {
                XmlNode::Element(el) if el.name == "li" => Some(el),
                _ => None,
            }) {
                let marker = if name == "ol" { format!("{}. ", idx) } else { "- ".to_string() };
                if name == "ol" {
                    idx += 1;
                }
                let content = inline_text(li);
                let collapsed = ws_collapse(&content);
                let trimmed = collapsed.trim();
                out.push_str(&marker);
                out.push_str(trimmed);
                out.push('\n');
                // nested lists inside the li
                for nested in li.child_elements() {
                    if nested.name == "ul" || nested.name == "ol" {
                        let mut sub = String::new();
                        render_element(nested, &mut sub);
                        for line in sub.lines() {
                            out.push_str("  ");
                            out.push_str(line);
                            out.push('\n');
                        }
                    }
                }
            }
            if !out.ends_with("\n\n") {
                out.push('\n');
            }
        }
        "blockquote" => {
            block_break(out);
            let mut inner = String::new();
            render_children(e, &mut inner, true);
            for line in inner.trim().lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
            block_break(out);
        }
        "table" => {
            block_break(out);
            let mut rows: Vec<Vec<String>> = Vec::new();
            let collect = |el: &Element, rows: &mut Vec<Vec<String>>| {
                let mut trs = Vec::new();
                crate::html::find_all(el, "tr", &mut trs);
                for tr in trs {
                    let cells: Vec<String> = tr
                        .children
                        .iter()
                        .filter_map(|c| match c {
                            XmlNode::Element(cell) if cell.name == "td" || cell.name == "th" => {
                                Some(ws_collapse(&inline_text(cell)).trim().replace('|', "\\|"))
                            }
                            _ => None,
                        })
                        .collect();
                    if !cells.is_empty() {
                        rows.push(cells);
                    }
                }
            };
            collect(e, &mut rows);
            if !rows.is_empty() {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
                for (ri, row) in rows.iter().enumerate() {
                    out.push('|');
                    for ci in 0..cols {
                        out.push(' ');
                        out.push_str(row.get(ci).map(|s| s.as_str()).unwrap_or(""));
                        out.push_str(" |");
                    }
                    out.push('\n');
                    if ri == 0 {
                        out.push('|');
                        for _ in 0..cols {
                            out.push_str(" --- |");
                        }
                        out.push('\n');
                    }
                }
            }
            block_break(out);
        }
        "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "aside" | "figure" | "figcaption"
        | "body" | "html" | "dl" | "dt" | "dd" | "details" | "summary" | "form" | "fieldset" | "#document" => {
            let is_block_child = e.children.iter().any(|c| match c {
                XmlNode::Element(ce) => BLOCK_TAGS.contains(&ce.name.as_str()) || ce.name == "div",
                _ => false,
            });
            if is_block_child {
                block_break(out);
                render_children(e, out, true);
                block_break(out);
            } else {
                render_children(e, out, false);
            }
        }
        _ => render_children(e, out, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loose_html() {
        let root = parse("<html><body><p>Hello <b>world</b><p>Second<br>line<ul><li>one<li>two</ul></body></html>");
        let mut ps = Vec::new();
        find_all(&root, "p", &mut ps);
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].text_content(), "Hello world");
        let mut lis = Vec::new();
        find_all(&root, "li", &mut lis);
        assert_eq!(lis.len(), 2);
        assert_eq!(lis[0].text_content(), "one");
        let imgs = parse("<div><img src='a.png' alt='A'><br><input disabled></div>");
        let s = serialize(&imgs);
        assert!(s.contains("<img src=\"a.png\" alt=\"A\">"));
        assert!(s.contains("<br>"));
        assert!(s.contains("<input disabled=\"\">"));
    }

    #[test]
    fn script_style_comments() {
        let root = parse("<html><head><style>p { color: red; }</style><script>if (a < b) { x = \"<div>\"; }</script></head><body><!-- hi --><p>ok</p></body></html>");
        assert_eq!(first(&root, "style").unwrap().text_content(), "p { color: red; }");
        assert_eq!(first(&root, "script").unwrap().text_content(), "if (a < b) { x = \"<div>\"; }");
        assert_eq!(to_plain_text(&root), "ok\n");
    }

    #[test]
    fn entities_and_serialize() {
        let root = parse("<p title=\"a &amp; b\">x &lt; y &amp;&amp; &#233;</p>");
        let p = first(&root, "p").unwrap();
        assert_eq!(p.attr("title"), Some("a & b"));
        assert_eq!(p.text_content(), "x < y && é");
        assert_eq!(serialize(&root), "<p title=\"a &amp; b\">x &lt; y &amp;&amp; é</p>");
    }

    #[test]
    fn links_and_meta() {
        let html = r#"<html lang="en"><head><title> My  Page </title><meta charset="UTF-8"><meta name="description" content="A test"><meta property="og:title" content="OG"><link rel="canonical" href="https://example.com/"></head><body><a href="/a">A <b>link</b></a><a href="https://b.test" rel="noopener">B</a><a>no href</a></body></html>"#;
        let root = parse(html);
        let meta = extract_meta(&root);
        assert_eq!(meta.get_str("title"), Some("My Page"));
        assert_eq!(meta.get_str("description"), Some("A test"));
        assert_eq!(meta.get_str("canonical"), Some("https://example.com/"));
        assert_eq!(meta.get_str("lang"), Some("en"));
        assert_eq!(meta.get_str("charset"), Some("utf-8"));
        assert_eq!(meta.get("meta").unwrap().get_str("og:title"), Some("OG"));
        let links = extract_links(&root);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].get_str("href"), Some("/a"));
        assert_eq!(links[0].get_str("text"), Some("A link"));
        assert_eq!(links[1].get_str("rel"), Some("noopener"));
    }

    #[test]
    fn markdown_conversion() {
        let html = r#"<h1>Title</h1><p>Hello <strong>bold</strong> and <em>italic</em> and <code>x = 1</code>.<br>Next line</p><ul><li>One</li><li>Two <a href="https://e.com">link</a></li></ul><pre><code class="language-rust">fn main() {}</code></pre><img src="pic.png" alt="Pic"><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>"#;
        let root = parse(html);
        let md = to_markdown(&root);
        assert!(md.contains("# Title\n"));
        assert!(md.contains("Hello **bold** and *italic* and `x = 1`."));
        assert!(md.contains("- One\n- Two [link](https://e.com)"));
        assert!(md.contains("```rust\nfn main() {}\n```"));
        assert!(md.contains("![Pic](pic.png)"));
        assert!(md.contains("| A | B |\n| --- | --- |\n| 1 | 2 |"));
    }
}
