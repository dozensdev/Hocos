//! Markdown (CommonMark/GFM subset) parser -> AST -> HTML / plain text.
//! Supports ATX/Setext headings, paragraphs, fenced code, blockquotes, lists,
//! tables, rules, and inline emphasis, code spans, links, images, autolinks.

use hocos_core::json::{obj, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading { level: u8, inlines: Vec<Inline> },
    Paragraph(Vec<Inline>),
    Code { lang: String, text: String },
    BlockQuote(Vec<Block>),
    List { ordered: bool, start: u64, items: Vec<Vec<Block>> },
    Table { header: Vec<Vec<Inline>>, rows: Vec<Vec<Vec<Inline>>> },
    Hr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String),
    Code(String),
    Strong(Vec<Inline>),
    Em(Vec<Inline>),
    Link { url: String, title: String, children: Vec<Inline> },
    Image { url: String, alt: String },
    Break,
    SoftBreak,
}

pub fn parse_blocks(src: &str) -> Vec<Block> {
    let lines: Vec<String> = src.lines().map(|l| l.trim_end_matches('\r').to_string()).collect();
    parse_lines(&lines)
}

struct ListMarker {
    ordered: bool,
    start: u64,
    content_offset: usize,
}

fn list_marker(line: &str) -> Option<ListMarker> {
    let indent = line.chars().take_while(|c| *c == ' ').count();
    if indent > 3 {
        // nested lists still work relative to their own stripped content, so allow deeper indents
    }
    let rest = &line[indent..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if matches!(bytes[0], b'-' | b'*' | b'+') {
        if bytes.len() >= 2 && (bytes[1] == b' ' || bytes[1] == b'\t') {
            let mut off = 1;
            while off < bytes.len() && (bytes[off] == b' ' || bytes[off] == b'\t') {
                off += 1;
            }
            return Some(ListMarker { ordered: false, start: 1, content_offset: indent + off });
        }
        return None;
    }
    let mut j = 0;
    while j < bytes.len() && bytes[j].is_ascii_digit() && j < 9 {
        j += 1;
    }
    if j > 0 && j + 1 < bytes.len() && (bytes[j] == b'.' || bytes[j] == b')') && (bytes[j + 1] == b' ' || bytes[j + 1] == b'\t') {
        let start = rest[..j].parse::<u64>().unwrap_or(1);
        let mut off = j + 1;
        while off < bytes.len() && (bytes[off] == b' ' || bytes[off] == b'\t') {
            off += 1;
        }
        return Some(ListMarker { ordered: true, start, content_offset: indent + off });
    }
    None
}

fn is_fence(line: &str) -> Option<(char, usize, String)> {
    let t = line.trim_start();
    if t.len() - t.trim_start_matches(' ').len() > 3 {
        // indented code, not a fence
    }
    let lead = line.len() - t.len();
    if lead > 3 {
        return None;
    }
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = t.chars().take_while(|c| *c == ch).count();
    if count < 3 {
        return None;
    }
    let info = t[count..].trim().to_string();
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, count, info))
}

fn is_hr(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 3 {
        return false;
    }
    let mut ch = None;
    let mut count = 0;
    for c in t.chars() {
        if c == ' ' || c == '\t' {
            continue;
        }
        if !matches!(c, '-' | '*' | '_') {
            return false;
        }
        match ch {
            None => ch = Some(c),
            Some(prev) if prev != c => return false,
            _ => {}
        }
        count += 1;
    }
    count >= 3
}

fn atx_heading(line: &str) -> Option<(u8, String)> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let mut text = rest.trim().to_string();
    // Remove optional closing sequence of '#' preceded by a space.
    let trimmed = text.trim_end_matches('#');
    if trimmed.len() != text.len() && (trimmed.is_empty() || trimmed.ends_with(' ')) {
        text = trimmed.trim_end().to_string();
    }
    Some((hashes as u8, text))
}

fn setext_level(line: &str) -> Option<u8> {
    let t = line.trim();
    if t.is_empty() {
        return None;
    }
    let first = t.chars().next()?;
    if first != '=' && first != '-' {
        return None;
    }
    if t.chars().all(|c| c == first) {
        return Some(if first == '=' { 1 } else { 2 });
    }
    None
}

fn split_table_row(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').unwrap_or(t);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    let mut in_code = false;
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&n) = chars.peek() {
                if n == '|' {
                    cur.push('|');
                    chars.next();
                    continue;
                }
            }
            cur.push(c);
        } else if c == '`' {
            in_code = !in_code;
            cur.push(c);
        } else if c == '|' && !in_code {
            cells.push(cur.trim().to_string());
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn is_table_separator(line: &str) -> Option<Vec<Option<bool>>> {
    if !line.contains('|') && !line.contains('-') {
        return None;
    }
    let cells = split_table_row(line);
    if cells.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for c in &cells {
        let c = c.trim();
        if c.is_empty() {
            return None;
        }
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let mid = c.trim_matches(':');
        if mid.is_empty() || !mid.chars().all(|ch| ch == '-') {
            return None;
        }
        out.push(Some(right));
        let _ = left;
    }
    Some(out)
}

fn parse_lines(lines: &[String]) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut i = 0usize;
    let n = lines.len();
    while i < n {
        let line = &lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        // Fenced code
        if let Some((ch, count, info)) = is_fence(line) {
            let mut code_lines: Vec<String> = Vec::new();
            i += 1;
            while i < n {
                let t = lines[i].trim_start();
                let close_count = t.chars().take_while(|c| *c == ch).count();
                if close_count >= count && t[close_count..].trim().is_empty() {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i].clone());
                i += 1;
            }
            let lang = info.split_whitespace().next().unwrap_or("").to_string();
            let mut text = code_lines.join("\n");
            if !text.is_empty() {
                text.push('\n');
            }
            blocks.push(Block::Code { lang, text });
            continue;
        }
        // ATX heading
        if let Some((level, text)) = atx_heading(line) {
            blocks.push(Block::Heading { level, inlines: parse_inlines(&text) });
            i += 1;
            continue;
        }
        // Horizontal rule (before list marker, since "- - -" is an hr)
        if is_hr(line) {
            blocks.push(Block::Hr);
            i += 1;
            continue;
        }
        // Blockquote
        if line.trim_start().starts_with('>') && line.len() - line.trim_start().len() <= 3 {
            let mut inner: Vec<String> = Vec::new();
            while i < n {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    let rest = rest.strip_prefix(' ').unwrap_or(rest);
                    inner.push(rest.to_string());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::BlockQuote(parse_lines(&inner)));
            continue;
        }
        // Table
        if line.contains('|') && i + 1 < n {
            if let Some(_aligns) = is_table_separator(&lines[i + 1]) {
                let header_cells = split_table_row(line);
                let sep_cells = split_table_row(&lines[i + 1]);
                if header_cells.len() == sep_cells.len() {
                    let header: Vec<Vec<Inline>> = header_cells.iter().map(|c| parse_inlines(c)).collect();
                    i += 2;
                    let mut rows: Vec<Vec<Vec<Inline>>> = Vec::new();
                    while i < n && !lines[i].trim().is_empty() && lines[i].contains('|') {
                        let cells = split_table_row(&lines[i]);
                        let mut row: Vec<Vec<Inline>> = cells.iter().map(|c| parse_inlines(c)).collect();
                        row.resize_with(header.len(), Vec::new);
                        row.truncate(header.len());
                        rows.push(row);
                        i += 1;
                    }
                    blocks.push(Block::Table { header, rows });
                    continue;
                }
            }
        }
        // List
        if let Some(marker) = list_marker(line) {
            let base_indent = line.chars().take_while(|c| *c == ' ').count();
            let ordered = marker.ordered;
            let start = marker.start;
            let mut items: Vec<Vec<Block>> = Vec::new();
            while i < n {
                let Some(m) = list_marker(&lines[i]) else { break };
                if m.ordered != ordered {
                    break;
                }
                let cur_indent = lines[i].chars().take_while(|c| *c == ' ').count();
                if cur_indent != base_indent {
                    break;
                }
                let content_offset = m.content_offset;
                let mut item_lines: Vec<String> = vec![lines[i][content_offset.min(lines[i].len())..].to_string()];
                i += 1;
                loop {
                    if i >= n {
                        break;
                    }
                    let l = &lines[i];
                    if l.trim().is_empty() {
                        // Blank line: continues only if followed by an indented line or a new list item.
                        let mut j = i + 1;
                        while j < n && lines[j].trim().is_empty() {
                            j += 1;
                        }
                        if j >= n {
                            break;
                        }
                        let next_ind = lines[j].chars().take_while(|c| *c == ' ').count();
                        let next_is_item = list_marker(&lines[j]).map(|nm| nm.ordered == ordered).unwrap_or(false) && next_ind == base_indent;
                        if next_ind >= content_offset || next_is_item {
                            item_lines.push(String::new());
                            i += 1;
                            continue;
                        }
                        break;
                    }
                    let ind = l.chars().take_while(|c| *c == ' ').count();
                    if ind >= content_offset {
                        item_lines.push(l[content_offset..].to_string());
                        i += 1;
                        continue;
                    }
                    if ind > base_indent {
                        // lazy continuation
                        item_lines.push(l.trim_start().to_string());
                        i += 1;
                        continue;
                    }
                    // Next item at same indentation?
                    if ind == base_indent {
                        if let Some(nm) = list_marker(l) {
                            if nm.ordered == ordered {
                                break;
                            }
                        }
                    }
                    break;
                }
                items.push(parse_lines(&item_lines));
            }
            blocks.push(Block::List { ordered, start, items });
            continue;
        }
        // Paragraph (and setext heading)
        let mut para: Vec<String> = Vec::new();
        let mut setext: Option<u8> = None;
        while i < n {
            let l = &lines[i];
            if l.trim().is_empty() {
                break;
            }
            if !para.is_empty() {
                if let Some(level) = setext_level(l) {
                    setext = Some(level);
                    i += 1;
                    break;
                }
                if atx_heading(l).is_some()
                    || is_fence(l).is_some()
                    || is_hr(l)
                    || (l.trim_start().starts_with('>') && l.len() - l.trim_start().len() <= 3)
                    || list_marker(l).is_some()
                {
                    break;
                }
                if l.contains('|') && i + 1 < n && is_table_separator(&lines[i + 1]).is_some() {
                    break;
                }
            }
            para.push(l.trim_start().to_string());
            i += 1;
        }
        let text = para.join("\n");
        if let Some(level) = setext {
            blocks.push(Block::Heading { level, inlines: parse_inlines(&text) });
        } else if !text.is_empty() {
            blocks.push(Block::Paragraph(parse_inlines(&text)));
        }
    }
    blocks
}

// ---------------------------------------------------------------------------
// Inline parser
// ---------------------------------------------------------------------------

pub fn parse_inlines(text: &str) -> Vec<Inline> {
    let c: Vec<char> = text.chars().collect();
    let mut out: Vec<Inline> = Vec::new();
    let mut buf = String::new();
    let mut i = 0usize;
    let n = c.len();
    while i < n {
        let ch = c[i];
        if ch == '\\' && i + 1 < n && c[i + 1].is_ascii_punctuation() {
            buf.push(c[i + 1]);
            i += 2;
            continue;
        }
        if ch == '\n' {
            let hard = if buf.ends_with("  ") {
                while buf.ends_with(' ') {
                    buf.pop();
                }
                true
            } else if buf.ends_with('\\') {
                buf.pop();
                true
            } else {
                false
            };
            flush_text(&mut buf, &mut out);
            out.push(if hard { Inline::Break } else { Inline::SoftBreak });
            i += 1;
            while i < n && (c[i] == ' ' || c[i] == '\t') {
                i += 1;
            }
            continue;
        }
        if ch == '`' {
            let run = c[i..].iter().take_while(|&&x| x == '`').count();
            let mut j = i + run;
            let mut found = None;
            while j < n {
                if c[j] == '`' {
                    let r = c[j..].iter().take_while(|&&x| x == '`').count();
                    if r == run {
                        found = Some(j);
                        break;
                    }
                    j += r;
                } else {
                    j += 1;
                }
            }
            if let Some(close) = found {
                flush_text(&mut buf, &mut out);
                let mut content: String = c[i + run..close].iter().collect();
                content = content.replace('\n', " ");
                if content.len() >= 2 && content.starts_with(' ') && content.ends_with(' ') && !content.trim().is_empty() {
                    content = content[1..content.len() - 1].to_string();
                }
                out.push(Inline::Code(content));
                i = close + run;
                continue;
            } else {
                for _ in 0..run {
                    buf.push('`');
                }
                i += run;
                continue;
            }
        }
        if ch == '*' || ch == '_' {
            let run = c[i..].iter().take_while(|&&x| x == ch).count();
            let prev_alnum = i > 0 && c[i - 1].is_alphanumeric();
            let next_is_space = i + run < n && c[i + run].is_whitespace();
            let underscore_ok = !(ch == '_' && prev_alnum && i + run < n && c[i + run].is_alphanumeric());
            let need = run.min(3);
            if !next_is_space && underscore_ok {
                if let Some(close) = find_closing_run(&c, i + run, ch, need) {
                    // For '***x***' prefer strong+em; for '**x**' strong; for '*x*' em.
                    flush_text(&mut buf, &mut out);
                    let inner_text: String = c[i + need..close].iter().collect();
                    let inner = parse_inlines(&inner_text);
                    let wrapped = match need {
                        3 => Inline::Strong(vec![Inline::Em(inner)]),
                        2 => Inline::Strong(inner),
                        _ => Inline::Em(inner),
                    };
                    out.push(wrapped);
                    i = close + need;
                    continue;
                }
            }
            for _ in 0..run {
                buf.push(ch);
            }
            i += run;
            continue;
        }
        if ch == '!' && i + 1 < n && c[i + 1] == '[' {
            if let Some((node, next)) = parse_link(&c, i, true) {
                flush_text(&mut buf, &mut out);
                out.push(node);
                i = next;
                continue;
            }
            buf.push('!');
            i += 1;
            continue;
        }
        if ch == '[' {
            if let Some((node, next)) = parse_link(&c, i, false) {
                flush_text(&mut buf, &mut out);
                out.push(node);
                i = next;
                continue;
            }
            buf.push('[');
            i += 1;
            continue;
        }
        if ch == '<' {
            if let Some((node, next)) = parse_autolink(&c, i) {
                flush_text(&mut buf, &mut out);
                out.push(node);
                i = next;
                continue;
            }
            buf.push('<');
            i += 1;
            continue;
        }
        buf.push(ch);
        i += 1;
    }
    flush_text(&mut buf, &mut out);
    out
}

fn flush_text(buf: &mut String, out: &mut Vec<Inline>) {
    if !buf.is_empty() {
        out.push(Inline::Text(std::mem::take(buf)));
    }
}

fn find_closing_run(c: &[char], from: usize, ch: char, need: usize) -> Option<usize> {
    let n = c.len();
    let mut i = from;
    while i < n {
        if c[i] == '\\' {
            i += 2;
            continue;
        }
        if c[i] == ch {
            let run = c[i..].iter().take_while(|&&x| x == ch).count();
            if run >= need && i > 0 && !c[i - 1].is_whitespace() {
                // For single-char emphasis, closing run shouldn't eat part of a longer
                // run that opens new emphasis; taking `need` from the start is fine.
                return Some(i);
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

fn parse_link(c: &[char], start: usize, is_image: bool) -> Option<(Inline, usize)> {
    let text_start = if is_image { start + 2 } else { start + 1 };
    let mut depth = 1usize;
    let mut j = text_start;
    let n = c.len();
    while j < n {
        match c[j] {
            '\\' => j += 2,
            '[' => {
                depth += 1;
                j += 1;
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    if j >= n || c[j] != ']' {
        return None;
    }
    let close_bracket = j;
    if close_bracket + 1 >= n || c[close_bracket + 1] != '(' {
        return None;
    }
    let mut k = close_bracket + 2;
    let mut paren = 1usize;
    while k < n {
        match c[k] {
            '\\' => k += 2,
            '(' => {
                paren += 1;
                k += 1;
            }
            ')' => {
                paren -= 1;
                if paren == 0 {
                    break;
                }
                k += 1;
            }
            _ => k += 1,
        }
    }
    if k >= n || c[k] != ')' {
        return None;
    }
    let raw: String = c[close_bracket + 2..k].iter().collect();
    let (url, title) = parse_link_target(&raw);
    if url.is_empty() {
        return None;
    }
    let text: String = c[text_start..close_bracket].iter().collect();
    let next = k + 1;
    if is_image {
        Some((Inline::Image { url, alt: plain_inlines(&parse_inlines(&text)) }, next))
    } else {
        Some((Inline::Link { url, title, children: parse_inlines(&text) }, next))
    }
}

fn parse_link_target(raw: &str) -> (String, String) {
    let t = raw.trim();
    if let Some(rest) = t.strip_prefix('<') {
        if let Some(end) = rest.find('>') {
            let url = rest[..end].to_string();
            let title = rest[end + 1..].trim().trim_matches(['"', '\'']).to_string();
            return (url, title);
        }
    }
    let mut parts = t.splitn(2, char::is_whitespace);
    let url = parts.next().unwrap_or("").to_string();
    let title = parts.next().unwrap_or("").trim().trim_matches(['"', '\'']).to_string();
    (url, title)
}

fn parse_autolink(c: &[char], start: usize) -> Option<(Inline, usize)> {
    let n = c.len();
    let mut j = start + 1;
    while j < n && c[j] != '>' && c[j] != '<' && !c[j].is_whitespace() {
        j += 1;
    }
    if j >= n || c[j] != '>' {
        return None;
    }
    let inner: String = c[start + 1..j].iter().collect();
    let lower = inner.to_ascii_lowercase();
    let url = if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
        inner.clone()
    } else if inner.contains('@') && !inner.contains('/') && inner.contains('.') {
        format!("mailto:{}", inner)
    } else {
        return None;
    };
    Some((Inline::Link { url, title: String::new(), children: vec![Inline::Text(inner)] }, j + 1))
}

// ---------------------------------------------------------------------------
// HTML rendering
// ---------------------------------------------------------------------------

pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

/// Escape HTML text but keep already-valid entities (`&amp;`, `&#233;`, ...).
fn escape_text_keep_entities(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match bytes[i] {
            b'&' => {
                if let Some(semi) = s[i..].find(';') {
                    let ent = &s[i + 1..i + semi];
                    let valid = !ent.is_empty()
                        && ent.len() <= 12
                        && (ent.starts_with('#')
                            && ent[1..].chars().all(|c| c.is_ascii_hexdigit() || c == 'x' || c == 'X')
                            || ent.chars().all(|c| c.is_ascii_alphanumeric()));
                    if valid {
                        out.push('&');
                    } else {
                        out.push_str("&amp;");
                    }
                } else {
                    out.push_str("&amp;");
                }
            }
            b'<' => out.push_str("&lt;"),
            b'>' => out.push_str("&gt;"),
            _ => {
                let ch = s[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
        }
        i += 1;
    }
    out
}

pub fn to_html(src: &str) -> String {
    let blocks = parse_blocks(src);
    let mut out = String::new();
    render_blocks(&blocks, &mut out);
    out
}

fn render_blocks(blocks: &[Block], out: &mut String) {
    for b in blocks {
        match b {
            Block::Heading { level, inlines } => {
                out.push_str(&format!("<h{}>", level));
                render_inlines(inlines, out);
                out.push_str(&format!("</h{}>\n", level));
            }
            Block::Paragraph(inlines) => {
                out.push_str("<p>");
                render_inlines(inlines, out);
                out.push_str("</p>\n");
            }
            Block::Code { lang, text } => {
                if lang.is_empty() {
                    out.push_str("<pre><code>");
                } else {
                    out.push_str(&format!("<pre><code class=\"language-{}\">", escape_html(lang)));
                }
                out.push_str(&escape_html(text));
                out.push_str("</code></pre>\n");
            }
            Block::BlockQuote(inner) => {
                out.push_str("<blockquote>\n");
                render_blocks(inner, out);
                out.push_str("</blockquote>\n");
            }
            Block::List { ordered, start, items } => {
                if *ordered {
                    if *start != 1 {
                        out.push_str(&format!("<ol start=\"{}\">\n", start));
                    } else {
                        out.push_str("<ol>\n");
                    }
                } else {
                    out.push_str("<ul>\n");
                }
                for item in items {
                    out.push_str("<li>");
                    if item.len() == 1 {
                        if let Block::Paragraph(inlines) = &item[0] {
                            render_inlines(inlines, out);
                            out.push_str("</li>\n");
                            continue;
                        }
                    }
                    out.push('\n');
                    render_blocks(item, out);
                    out.push_str("</li>\n");
                }
                out.push_str(if *ordered { "</ol>\n" } else { "</ul>\n" });
            }
            Block::Table { header, rows } => {
                out.push_str("<table>\n<thead>\n<tr>");
                for cell in header {
                    out.push_str("<th>");
                    render_inlines(cell, out);
                    out.push_str("</th>");
                }
                out.push_str("</tr>\n</thead>\n<tbody>\n");
                for row in rows {
                    out.push_str("<tr>");
                    for cell in row {
                        out.push_str("<td>");
                        render_inlines(cell, out);
                        out.push_str("</td>");
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</tbody>\n</table>\n");
            }
            Block::Hr => out.push_str("<hr>\n"),
        }
    }
}

fn render_inlines(inlines: &[Inline], out: &mut String) {
    for inl in inlines {
        match inl {
            Inline::Text(t) => out.push_str(&escape_text_keep_entities(t)),
            Inline::Code(c) => {
                out.push_str("<code>");
                out.push_str(&escape_html(c));
                out.push_str("</code>");
            }
            Inline::Strong(children) => {
                out.push_str("<strong>");
                render_inlines(children, out);
                out.push_str("</strong>");
            }
            Inline::Em(children) => {
                out.push_str("<em>");
                render_inlines(children, out);
                out.push_str("</em>");
            }
            Inline::Link { url, title, children } => {
                out.push_str("<a href=\"");
                out.push_str(&escape_html(url));
                out.push('"');
                if !title.is_empty() {
                    out.push_str(" title=\"");
                    out.push_str(&escape_html(title));
                    out.push('"');
                }
                out.push('>');
                render_inlines(children, out);
                out.push_str("</a>");
            }
            Inline::Image { url, alt } => {
                out.push_str("<img src=\"");
                out.push_str(&escape_html(url));
                out.push_str("\" alt=\"");
                out.push_str(&escape_html(alt));
                out.push_str("\">");
            }
            Inline::Break => out.push_str("<br>\n"),
            Inline::SoftBreak => out.push('\n'),
        }
    }
}

pub fn plain_inlines(inlines: &[Inline]) -> String {
    let mut out = String::new();
    for inl in inlines {
        match inl {
            Inline::Text(t) => out.push_str(t),
            Inline::Code(c) => out.push_str(c),
            Inline::Strong(c) | Inline::Em(c) => out.push_str(&plain_inlines(c)),
            Inline::Link { children, .. } => out.push_str(&plain_inlines(children)),
            Inline::Image { alt, .. } => out.push_str(alt),
            Inline::Break | Inline::SoftBreak => out.push(' '),
        }
    }
    out
}

pub fn to_plain(src: &str) -> String {
    fn blocks_plain(blocks: &[Block], out: &mut String) {
        for b in blocks {
            match b {
                Block::Heading { inlines, .. } => {
                    out.push_str(&plain_inlines(inlines));
                    out.push_str("\n\n");
                }
                Block::Paragraph(inlines) => {
                    out.push_str(&plain_inlines(inlines));
                    out.push_str("\n\n");
                }
                Block::Code { text, .. } => {
                    out.push_str(text);
                    if !text.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push('\n');
                }
                Block::BlockQuote(inner) => blocks_plain(inner, out),
                Block::List { items, ordered, .. } => {
                    for (idx, item) in items.iter().enumerate() {
                        let mut sub = String::new();
                        blocks_plain(item, &mut sub);
                        let prefix = if *ordered { format!("{}. ", idx + 1) } else { "- ".to_string() };
                        for (li, line) in sub.trim().lines().enumerate() {
                            if li == 0 {
                                out.push_str(&prefix);
                            } else {
                                out.push_str("  ");
                            }
                            out.push_str(line);
                            out.push('\n');
                        }
                    }
                    out.push('\n');
                }
                Block::Table { header, rows } => {
                    let h: Vec<String> = header.iter().map(|c| plain_inlines(c)).collect();
                    out.push_str(&h.join("\t"));
                    out.push('\n');
                    for r in rows {
                        let cells: Vec<String> = r.iter().map(|c| plain_inlines(c)).collect();
                        out.push_str(&cells.join("\t"));
                        out.push('\n');
                    }
                    out.push('\n');
                }
                Block::Hr => out.push_str("---\n\n"),
            }
        }
    }
    let blocks = parse_blocks(src);
    let mut out = String::new();
    blocks_plain(&blocks, &mut out);
    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("{}\n", trimmed)
    }
}

/// Tidy Markdown source: normalize line endings, trim trailing whitespace except
/// for hard-break markers, collapse runs of blank lines, finish with one newline.
pub fn cleanup(src: &str) -> String {
    let normalized = src.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<String> = Vec::new();
    let mut last_blank = false;
    let mut in_fence = false;
    for line in normalized.lines() {
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") || trimmed_start.starts_with("~~~") {
            in_fence = !in_fence;
        }
        if in_fence {
            out.push(line.trim_end().to_string());
            last_blank = false;
            continue;
        }
        if line.trim().is_empty() {
            if !last_blank && !out.is_empty() {
                out.push(String::new());
            }
            last_blank = true;
            continue;
        }
        last_blank = false;
        // Preserve exactly two trailing spaces (Markdown hard break); trim all other trailing whitespace.
        let trail = line.len() - line.trim_end_matches([' ', '\t']).len();
        let stripped = line.trim_end_matches([' ', '\t']);
        if trail == 2 && !stripped.trim_start().starts_with('#') && !stripped.trim_start().starts_with('-') {
            out.push(format!("{}  ", stripped));
        } else {
            out.push(stripped.to_string());
        }
    }
    while out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    }
}

// ---------------------------------------------------------------------------
// AST as JSON (for the parse.markdown tool)
// ---------------------------------------------------------------------------

pub fn ast_value(src: &str) -> Value {
    let blocks = parse_blocks(src);
    obj(vec![
        ("type", Value::from("document")),
        ("children", Value::Arr(blocks.iter().map(block_value).collect())),
    ])
}

fn block_value(b: &Block) -> Value {
    match b {
        Block::Heading { level, inlines } => obj(vec![
            ("type", Value::from("heading")),
            ("level", Value::from(*level as i64)),
            ("text", Value::from(plain_inlines(inlines))),
            ("children", Value::Arr(inlines.iter().map(inline_value).collect())),
        ]),
        Block::Paragraph(inlines) => obj(vec![
            ("type", Value::from("paragraph")),
            ("text", Value::from(plain_inlines(inlines))),
            ("children", Value::Arr(inlines.iter().map(inline_value).collect())),
        ]),
        Block::Code { lang, text } => obj(vec![
            ("type", Value::from("code_block")),
            ("lang", Value::from(lang.as_str())),
            ("text", Value::from(text.as_str())),
        ]),
        Block::BlockQuote(inner) => obj(vec![
            ("type", Value::from("blockquote")),
            ("children", Value::Arr(inner.iter().map(block_value).collect())),
        ]),
        Block::List { ordered, start, items } => obj(vec![
            ("type", Value::from("list")),
            ("ordered", Value::Bool(*ordered)),
            ("start", Value::from(*start)),
            ("items", Value::Arr(items.iter().map(|it| Value::Arr(it.iter().map(block_value).collect())).collect())),
        ]),
        Block::Table { header, rows } => obj(vec![
            ("type", Value::from("table")),
            ("header", Value::Arr(header.iter().map(|c| Value::from(plain_inlines(c))).collect())),
            (
                "rows",
                Value::Arr(
                    rows.iter()
                        .map(|r| Value::Arr(r.iter().map(|c| Value::from(plain_inlines(c))).collect()))
                        .collect(),
                ),
            ),
        ]),
        Block::Hr => obj(vec![("type", Value::from("thematic_break"))]),
    }
}

fn inline_value(inl: &Inline) -> Value {
    match inl {
        Inline::Text(t) => obj(vec![("type", Value::from("text")), ("text", Value::from(t.as_str()))]),
        Inline::Code(c) => obj(vec![("type", Value::from("code")), ("text", Value::from(c.as_str()))]),
        Inline::Strong(c) => obj(vec![
            ("type", Value::from("strong")),
            ("children", Value::Arr(c.iter().map(inline_value).collect())),
        ]),
        Inline::Em(c) => obj(vec![
            ("type", Value::from("emphasis")),
            ("children", Value::Arr(c.iter().map(inline_value).collect())),
        ]),
        Inline::Link { url, title, children } => obj(vec![
            ("type", Value::from("link")),
            ("url", Value::from(url.as_str())),
            ("title", Value::from(title.as_str())),
            ("children", Value::Arr(children.iter().map(inline_value).collect())),
        ]),
        Inline::Image { url, alt } => obj(vec![
            ("type", Value::from("image")),
            ("url", Value::from(url.as_str())),
            ("alt", Value::from(alt.as_str())),
        ]),
        Inline::Break => obj(vec![("type", Value::from("hard_break"))]),
        Inline::SoftBreak => obj(vec![("type", Value::from("soft_break"))]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_and_paragraphs() {
        let md = "# Title\n\nHello **world** and *em* with `code`.\n\nSetext\n===\n\n## Second ##\n";
        let html = to_html(md);
        assert!(html.contains("<h1>Title</h1>"));
        assert!(html.contains("<p>Hello <strong>world</strong> and <em>em</em> with <code>code</code>.</p>"));
        assert!(html.contains("<h1>Setext</h1>"));
        assert!(html.contains("<h2>Second</h2>"));
    }

    #[test]
    fn code_blocks_and_inline_code() {
        let md = "```rust\nfn main() {\n    println!(\"a < b\");\n}\n```\n\nUse ``a ` b`` here.\n";
        let html = to_html(md);
        assert!(html.contains("<pre><code class=\"language-rust\">fn main() {"));
        assert!(html.contains("println!(&quot;a &lt; b&quot;);"));
        assert!(html.contains("<code>a ` b</code>"));
    }

    #[test]
    fn lists_and_nesting() {
        let md = "- one\n- two\n  - nested a\n  - nested b\n- three\n\n1. first\n2. second\n";
        let html = to_html(md);
        assert!(html.contains("<ul>\n<li>one</li>"));
        assert_eq!(html.matches("<ul>").count(), 2);
        assert!(html.contains("<li>nested a</li>"));
        assert!(html.contains("<ol>\n<li>first</li>"));
        let plain = to_plain(md);
        assert!(plain.contains("- one"));
        assert!(plain.contains("- nested a"));
        assert!(plain.contains("1. first"));
    }

    #[test]
    fn links_images_autolinks() {
        let md = "See [the site](https://example.com \"Title\") and ![logo](img.png).\n\n<https://a.test> and <me@example.com>.\n";
        let html = to_html(md);
        assert!(html.contains("<a href=\"https://example.com\" title=\"Title\">the site</a>"));
        assert!(html.contains("<img src=\"img.png\" alt=\"logo\">"));
        assert!(html.contains("<a href=\"https://a.test\">https://a.test</a>"));
        assert!(html.contains("<a href=\"mailto:me@example.com\">me@example.com</a>"));
    }

    #[test]
    fn blockquotes_tables_hr() {
        let md = "> quoted **text**\n> second line\n\n| Name | Value |\n| ---- | ----- |\n| a | 1 |\n| b | 2 |\n\n---\n";
        let html = to_html(md);
        assert!(html.contains("<blockquote>\n<p>quoted <strong>text</strong>\nsecond line</p>\n</blockquote>"));
        assert!(html.contains("<th>Name</th>"));
        assert!(html.contains("<td>a</td><td>1</td>"));
        assert!(html.contains("<hr>"));
    }

    #[test]
    fn escapes_and_html() {
        let md = "Escaped \\*not em\\* and <b>raw</b> &amp; &#233;\n";
        let html = to_html(md);
        assert!(html.contains("Escaped *not em* and &lt;b&gt;raw&lt;/b&gt; &amp; &#233;"));
    }

    #[test]
    fn ast_and_cleanup() {
        let ast = ast_value("# Hi *there*\n\n- a\n- b\n");
        assert_eq!(ast.get_str("type"), Some("document"));
        let children = ast.get_arr("children").unwrap();
        assert_eq!(children[0].get_str("type"), Some("heading"));
        assert_eq!(children[1].get_str("type"), Some("list"));
        let cleaned = cleanup("a\n\n\n\nb   \n");
        assert_eq!(cleaned, "a\n\nb\n");
        assert_eq!(cleanup("a  \nb\n"), "a  \nb\n");
        assert_eq!(to_plain("# Head\n\nPara *em*.\n"), "Head\n\nPara em.\n");
    }
}
