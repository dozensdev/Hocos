//! Minimal PDF writer and text extractor.
//!
//! Writer: single font (Helvetica), A4/Letter/custom pages, wrapping, metadata.
//! Extractor: content streams with literal/hex strings, Tj/TJ/Td/TD/T*/Tm
//! operators, FlateDecode streams, Info metadata. Not a full PDF parser
//! (no encryption, object streams or CID font decoding).

use crate::compress::zlib_decompress;

#[derive(Clone, Debug)]
pub struct PdfOptions {
    pub title: Option<String>,
    pub page_width: f32,
    pub page_height: f32,
    pub margin: f32,
    pub font_size: f32,
    pub line_height: f32,
    pub max_chars: usize,
    pub rotate: u16,
    pub watermark: Option<String>,
    pub page_numbers: bool,
}

impl Default for PdfOptions {
    fn default() -> Self {
        PdfOptions {
            title: None,
            page_width: 595.28,
            page_height: 841.89,
            margin: 50.0,
            font_size: 11.0,
            line_height: 15.0,
            max_chars: 92,
            rotate: 0,
            watermark: None,
            page_numbers: false,
        }
    }
}

impl PdfOptions {
    pub fn a4() -> Self {
        Self::default()
    }
    pub fn letter() -> Self {
        PdfOptions { page_width: 612.0, page_height: 792.0, ..Self::default() }
    }
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

fn winansi_encode_char(c: char) -> Option<u8> {
    let code = c as u32;
    if code < 0x80 || (0xA0..=0xFF).contains(&code) {
        return Some(code as u8);
    }
    Some(match c {
        '€' => 0x80,
        '‚' => 0x82,
        'ƒ' => 0x83,
        '„' => 0x84,
        '…' => 0x85,
        '†' => 0x86,
        '‡' => 0x87,
        'ˆ' => 0x88,
        '‰' => 0x89,
        'Š' => 0x8A,
        '‹' => 0x8B,
        'Œ' => 0x8C,
        'Ž' => 0x8E,
        '‘' => 0x91,
        '’' => 0x92,
        '“' => 0x93,
        '”' => 0x94,
        '•' => 0x95,
        '–' => 0x96,
        '—' => 0x97,
        '˜' => 0x98,
        '™' => 0x99,
        'š' => 0x9A,
        '›' => 0x9B,
        'œ' => 0x9C,
        'ž' => 0x9E,
        'Ÿ' => 0x9F,
        _ => return None,
    })
}

fn pdf_escape(s: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.extend_from_slice(b"\\\\"),
            '(' => out.extend_from_slice(b"\\("),
            ')' => out.extend_from_slice(b"\\)"),
            c => match winansi_encode_char(c) {
                Some(b) if b >= 0x80 => {
                    out.push(b'\\');
                    out.push(b'0' + (b >> 6));
                    out.push(b'0' + ((b >> 3) & 7));
                    out.push(b'0' + (b & 7));
                }
                Some(b) => out.push(b),
                None => out.push(b'?'),
            },
        }
    }
    out
}

fn wrap_line(line: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(10);
    let chars: Vec<char> = line.chars().collect();
    if chars.len() <= max_chars {
        return vec![line.to_string()];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < chars.len() {
        let mut end = (start + max_chars).min(chars.len());
        if end < chars.len() {
            // Try to break at the last whitespace in the window.
            let mut br = None;
            for i in (start + max_chars / 2..end).rev() {
                if chars[i].is_whitespace() {
                    br = Some(i);
                    break;
                }
            }
            if let Some(b) = br {
                end = b;
            }
        }
        let piece: String = chars[start..end].iter().collect();
        out.push(piece.trim_end().to_string());
        start = end;
        while start < chars.len() && chars[start].is_whitespace() && chars[start] != '\n' {
            start += 1;
        }
    }
    out
}

/// Build a padded PDF document from plain text.
pub fn create_pdf(text: &str, opts: &PdfOptions) -> Vec<u8> {
    let font_size = opts.font_size.max(4.0);
    let line_height = opts.line_height.max(font_size);
    let mut lines: Vec<String> = Vec::new();
    for raw in text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        for w in wrap_line(raw, opts.max_chars) {
            lines.push(w);
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    let usable_h = (opts.page_height - 2.0 * opts.margin).max(line_height);
    let per_page = (usable_h / line_height).floor().max(1.0) as usize;
    let pages: Vec<&[String]> = lines.chunks(per_page).collect();
    let page_count = pages.len().max(1);
    let font_obj = 3u32;
    let info_obj = 4u32;
    let first_page_obj = 5u32;

    let mut objects: Vec<Vec<u8>> = Vec::new();
    // 1: Catalog
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    // 2: Pages
    let kids: Vec<String> = (0..page_count)
        .map(|i| format!("{} 0 R", first_page_obj + 2 * i as u32))
        .collect();
    objects.push(format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), page_count).into_bytes());
    // 3: Font
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec());
    // 4: Info
    let mut info = String::from("<< /Producer (cli) ");
    if let Some(t) = &opts.title {
        info.push_str("/Title (");
        info.push_str(&String::from_utf8_lossy(&pdf_escape(t)));
        info.push_str(") ");
    }
    info.push_str("/CreationDate (D:20240101000000Z) >>");
    objects.push(info.into_bytes());
    // Page + content objects
    let top_y = opts.page_height - opts.margin - font_size;
    let rot_entry = if opts.rotate % 360 != 0 {
        format!(" /Rotate {}", (opts.rotate / 90) * 90 % 360)
    } else {
        String::new()
    };
    for (pidx, page) in pages.iter().enumerate() {
        let page_obj_no = first_page_obj + objects.len() as u32 - 4;
        let content_obj_no = page_obj_no + 1;
        objects.push(
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}]{} /Resources << /Font << /F1 {} 0 R >> >> /Contents {} 0 R >>",
                opts.page_width, opts.page_height, rot_entry, font_obj, content_obj_no
            )
            .into_bytes(),
        );
        let mut stream: Vec<u8> = Vec::new();
        if let Some(wm) = &opts.watermark {
            let cx = opts.page_width * 0.25;
            let cy = opts.page_height * 0.45;
            stream.extend_from_slice(
                format!("q\n0.85 0.85 0.85 rg\nBT\n/F1 42 Tf\n0.707 0.707 -0.707 0.707 {:.2} {:.2} Tm\n(", cx, cy).as_bytes(),
            );
            stream.extend_from_slice(&pdf_escape(wm));
            stream.extend_from_slice(b") Tj\nET\nQ\n");
        }
        stream.extend_from_slice(format!("BT\n/F1 {:.2} Tf\n{:.2} TL\n{:.2} {:.2} Td\n", font_size, line_height, opts.margin, top_y).as_bytes());
        for (i, line) in page.iter().enumerate() {
            if i > 0 {
                stream.extend_from_slice(b"T*\n");
            }
            stream.push(b'(');
            stream.extend_from_slice(&pdf_escape(line));
            stream.extend_from_slice(b") Tj\n");
        }
        stream.extend_from_slice(b"ET\n");
        if opts.page_numbers {
            let label = format!("Page {} of {}", pidx + 1, page_count);
            let px = (opts.page_width - opts.margin - label.len() as f32 * 5.0).max(opts.margin);
            let py = (opts.margin * 0.5).max(16.0);
            stream.extend_from_slice(format!("BT\n/F1 9 Tf\n{:.2} {:.2} Td\n(", px, py).as_bytes());
            stream.extend_from_slice(&pdf_escape(&label));
            stream.extend_from_slice(b") Tj\nET\n");
        }
        let mut content = format!("<< /Length {} >>\nstream\n", stream.len()).into_bytes();
        content.extend_from_slice(&stream);
        content.extend_from_slice(b"endstream");
        objects.push(content);
    }

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets: Vec<usize> = Vec::with_capacity(objects.len());
    for (i, obj) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(obj);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets {
        out.extend_from_slice(format!("{:010} 00000 n \n", off).as_bytes());
    }
    let size = objects.len() + 1;
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{}\n%%EOF\n", size, info_obj, xref_offset).as_bytes());
    out
}

// ---------------------------------------------------------------------------
// Extractor
// ---------------------------------------------------------------------------

fn winansi_byte_char(b: u8) -> char {
    match b {
        0x80 => '€', 0x82 => '‚', 0x83 => 'ƒ', 0x84 => '„', 0x85 => '…', 0x86 => '†', 0x87 => '‡',
        0x88 => 'ˆ', 0x89 => '‰', 0x8A => 'Š', 0x8B => '‹', 0x8C => 'Œ', 0x8E => 'Ž', 0x91 => '‘',
        0x92 => '’', 0x93 => '“', 0x94 => '”', 0x95 => '•', 0x96 => '–', 0x97 => '—', 0x98 => '˜',
        0x99 => '™', 0x9A => 'š', 0x9B => '›', 0x9C => 'œ', 0x9E => 'ž', 0x9F => 'Ÿ',
        0x81 | 0x8D | 0x8F | 0x90 | 0x9D => ' ',
        _ => b as char,
    }
}

fn bytes_to_winansi(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
        return String::from_utf16_lossy(&units);
    }
    bytes.iter().map(|&b| winansi_byte_char(b)).collect()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn hex_bytes(s: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = s.iter().filter_map(|&b| hex_val(b)).collect();
    let mut out = Vec::with_capacity(digits.len() / 2);
    for pair in digits.chunks(2) {
        if pair.len() == 2 {
            out.push((pair[0] << 4) | pair[1]);
        } else {
            out.push(pair[0] << 4);
        }
    }
    out
}

/// Parse a PDF literal string starting at `s[i] == '('`.
/// Returns (decoded string, index after the closing parenthesis).
fn parse_literal_string(s: &[u8], start: usize) -> (String, usize) {
    let mut bytes: Vec<u8> = Vec::new();
    let mut depth = 1i32;
    let mut i = start + 1;
    while i < s.len() {
        let b = s[i];
        if b == b'\\' {
            i += 1;
            if i >= s.len() {
                break;
            }
            let e = s[i];
            match e {
                b'n' => { bytes.push(b'\n'); i += 1; }
                b'r' => { bytes.push(b'\r'); i += 1; }
                b't' => { bytes.push(b'\t'); i += 1; }
                b'b' => { bytes.push(8); i += 1; }
                b'f' => { bytes.push(12); i += 1; }
                b'(' => { bytes.push(b'('); i += 1; }
                b')' => { bytes.push(b')'); i += 1; }
                b'\\' => { bytes.push(b'\\'); i += 1; }
                b'\r' => {
                    i += 1;
                    if i < s.len() && s[i] == b'\n' {
                        i += 1;
                    }
                }
                b'\n' => i += 1,
                b'0'..=b'7' => {
                    let mut v: u32 = 0;
                    let mut k = 0;
                    while k < 3 && i < s.len() && (b'0'..=b'7').contains(&s[i]) {
                        v = v * 8 + (s[i] - b'0') as u32;
                        i += 1;
                        k += 1;
                    }
                    bytes.push((v & 0xff) as u8);
                }
                other => { bytes.push(other); i += 1; }
            }
            continue;
        }
        if b == b'(' {
            depth += 1;
            bytes.push(b);
            i += 1;
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                i += 1;
                break;
            }
            bytes.push(b);
            i += 1;
        } else {
            bytes.push(b);
            i += 1;
        }
    }
    (bytes_to_winansi(&bytes), i)
}

/// Extract text fragments from a PDF content stream.
fn content_stream_text(stream: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    let n = stream.len();
    let mut nums: Vec<f32> = Vec::new();
    let mut in_array = false;
    let newline = |out: &mut String| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    while i < n {
        let b = stream[i];
        match b {
            b'(' => {
                let (s, next) = parse_literal_string(stream, i);
                out.push_str(&s);
                i = next;
            }
            b'<' if i + 1 < n && stream[i + 1] != b'<' => {
                let start = i + 1;
                let mut j = start;
                while j < n && stream[j] != b'>' {
                    j += 1;
                }
                out.push_str(&bytes_to_winansi(&hex_bytes(&stream[start..j])));
                i = (j + 1).min(n);
            }
            b'[' => {
                in_array = true;
                nums.clear();
                i += 1;
            }
            b']' => {
                in_array = false;
                nums.clear();
                i += 1;
            }
            b'0'..=b'9' | b'-' | b'+' | b'.' => {
                let start = i;
                i += 1;
                while i < n && (stream[i].is_ascii_digit() || matches!(stream[i], b'.' | b'-' | b'+')) {
                    i += 1;
                }
                if let Ok(v) = std::str::from_utf8(&stream[start..i]).unwrap_or("").parse::<f32>() {
                    if in_array {
                        if v <= -180.0 {
                            out.push(' ');
                        }
                    } else {
                        nums.push(v);
                    }
                }
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'\'' | b'"' | b'*' => {
                let start = i;
                i += 1;
                while i < n && (stream[i].is_ascii_alphanumeric() || stream[i] == b'*' || stream[i] == b'\'') {
                    i += 1;
                }
                let op = &stream[start..i];
                match op {
                    b"Td" | b"TD" | b"Tm" => {
                        newline(&mut out);
                        nums.clear();
                    }
                    b"T*" => {
                        newline(&mut out);
                        nums.clear();
                    }
                    b"BT" => {
                        newline(&mut out);
                        nums.clear();
                    }
                    b"ET" => {
                        nums.clear();
                    }
                    b"'" | b"\"" => {
                        newline(&mut out);
                        nums.clear();
                    }
                    b"Tj" | b"TJ" => {
                        nums.clear();
                    }
                    _ => nums.clear(),
                }
            }
            b'%' => {
                while i < n && stream[i] != b'\n' {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn tidy_text(s: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw in s.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let cleaned: String = raw
            .chars()
            .map(|c| if c == '\t' { ' ' } else if (c as u32) < 0x20 { ' ' } else { c })
            .collect();
        let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        lines.push(collapsed);
    }
    let mut out: Vec<String> = Vec::new();
    let mut blank = false;
    for l in lines {
        if l.is_empty() {
            if !blank && !out.is_empty() {
                out.push(String::new());
            }
            blank = true;
        } else {
            blank = false;
            out.push(l);
        }
    }
    while out.last().map(|l| l.is_empty()).unwrap_or(false) {
        out.pop();
    }
    let joined = out.join("\n");
    if joined.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n", joined.trim())
    }
}

struct RawStream {
    offset: usize,
    dict_start: usize,
    data: Vec<u8>,
}

fn find_streams(data: &[u8]) -> Vec<RawStream> {
    let mut streams = Vec::new();
    let mut pos = 0usize;
    let needle = b"stream";
    while pos + 6 <= data.len() {
        let found = data[pos..].windows(6).position(|w| w == needle).map(|p| p + pos);
        let Some(s) = found else { break };
        // Must not be part of "endstream" and must be followed by EOL.
        let is_endstream = s >= 3 && &data[s - 3..s] == b"end";
        if is_endstream {
            pos = s + 6;
            continue;
        }
        let mut start = s + 6;
        if start < data.len() && data[start] == b'\r' {
            start += 1;
        }
        if start < data.len() && data[start] == b'\n' {
            start += 1;
        }
        // Locate the dictionary preceding the stream keyword.
        let dict_start = data[..s].windows(2).rposition(|w| w == b"<<").unwrap_or(0);
        let dict = &data[dict_start..s];
        // Prefer /Length when it is a direct integer.
        let mut len: Option<usize> = None;
        if let Some(lpos) = find_bytes(dict, b"/Length") {
            let mut k = lpos + 7;
            while k < dict.len() && dict[k].is_ascii_whitespace() {
                k += 1;
            }
            let num_start = k;
            while k < dict.len() && dict[k].is_ascii_digit() {
                k += 1;
            }
            if k > num_start {
                len = std::str::from_utf8(&dict[num_start..k]).ok().and_then(|s| s.parse::<usize>().ok());
            }
        }
        let (end, next_pos) = match len {
            Some(l) if start + l <= data.len() => (start + l, start + l),
            _ => {
                let e = data[start..].windows(9).position(|w| w == b"endstream").map(|p| start + p).unwrap_or(data.len());
                (e, (e + 9).min(data.len()))
            }
        };
        streams.push(RawStream { offset: start, dict_start, data: data[start..end].to_vec() });
        pos = next_pos.max(s + 6);
    }
    streams
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[derive(Clone, Debug, Default)]
pub struct PdfInfo {
    pub title: Option<String>,
    pub author: Option<String>,
    pub producer: Option<String>,
    pub creator: Option<String>,
    pub creation_date: Option<String>,
    pub page_count: usize,
}

#[derive(Clone, Debug)]
pub struct PdfDocument {
    pub info: PdfInfo,
    pub pages: Vec<String>,
    pub text: String,
}

fn info_string(data: &[u8], key: &[u8]) -> Option<String> {
    let pos = find_bytes(data, key)?;
    let mut i = pos + key.len();
    while i < data.len() && data[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= data.len() {
        return None;
    }
    if data[i] == b'(' {
        let (s, _) = parse_literal_string(data, i);
        let t = s.trim().to_string();
        return if t.is_empty() { None } else { Some(t) };
    }
    if data[i] == b'<' {
        let start = i + 1;
        let end = data[start..].iter().position(|&c| c == b'>').map(|p| start + p)?;
        let s = bytes_to_winansi(&hex_bytes(&data[start..end]));
        let t = s.trim().to_string();
        return if t.is_empty() { None } else { Some(t) };
    }
    None
}

fn count_pages(data: &[u8]) -> usize {
    let mut count = 0usize;
    let mut pos = 0usize;
    while let Some(p) = find_bytes(&data[pos..], b"/Type") {
        let mut i = pos + p + 5;
        while i < data.len() && data[i].is_ascii_whitespace() {
            i += 1;
        }
        if data[i..].starts_with(b"/Page") {
            let after = data.get(i + 5).copied().unwrap_or(b' ');
            if !after.is_ascii_alphanumeric() {
                count += 1;
            }
        }
        pos = i;
    }
    count
}

/// Parse a PDF: metadata, page count and extracted text.
pub fn read_pdf(data: &[u8], max_stream_bytes: usize) -> Result<PdfDocument, String> {
    let head_ok = find_bytes(&data[..data.len().min(1024)], b"%PDF").is_some();
    if !head_ok {
        return Err("not a PDF file (missing %PDF header)".into());
    }
    if data.len() < 100 {
        return Err("corrupt PDF: file is too short".into());
    }
    let mut pages: Vec<String> = Vec::new();
    let mut total_stream_bytes = 0usize;
    for s in find_streams(data) {
        total_stream_bytes += s.data.len();
        if total_stream_bytes > max_stream_bytes {
            return Err("PDF content streams exceed the configured decode limit".into());
        }
        let dict = &data[s.dict_start..s.offset.min(data.len())];
        let is_image = find_bytes(dict, b"/Subtype").map(|p| dict[p + 8..].starts_with(b" /Image") || dict[p + 8..].iter().skip_while(|c| c.is_ascii_whitespace()).take(6).eq(b"/Image".iter())).unwrap_or(false);
        if is_image {
            continue;
        }
        if find_bytes(dict, b"/FontFile").is_some() || find_bytes(dict, b"/Metadata").is_some() {
            continue;
        }
        let filter_has_flate = find_bytes(dict, b"/FlateDecode").is_some() || find_bytes(dict, b"/Fl ").is_some();
        let other_filter = find_bytes(dict, b"/DCTDecode").is_some() || find_bytes(dict, b"/Image").is_some();
        if other_filter {
            continue;
        }
        let decoded: Vec<u8> = if filter_has_flate {
            match zlib_decompress(&s.data, max_stream_bytes) {
                Ok(v) => v,
                Err(_) => continue,
            }
        } else if find_bytes(dict, b"/Filter").is_some() {
            // Unknown filter (ASCII85, LZW, etc.) — skip this stream.
            continue;
        } else {
            s.data.clone()
        };
        // Only treat streams that look like content streams.
        let text = content_stream_text(&decoded);
        let tidied = tidy_text(&text);
        if !tidied.is_empty() {
            pages.push(tidied);
        }
    }
    let mut info = PdfInfo {
        title: info_string(data, b"/Title"),
        author: info_string(data, b"/Author"),
        producer: info_string(data, b"/Producer"),
        creator: info_string(data, b"/Creator"),
        creation_date: info_string(data, b"/CreationDate"),
        page_count: 0,
    };
    let counted = count_pages(data);
    info.page_count = if counted > 0 { counted } else { pages.len() };
    let joined = pages.join("\n");
    let joined = tidy_text(&joined);
    Ok(PdfDocument { info, pages, text: joined })
}

/// Search extracted text for a query (case-insensitive), returning matching lines.
pub fn search_text(text: &str, query: &str, context: usize) -> Vec<String> {
    if query.is_empty() {
        return Vec::new();
    }
    let q = query.to_lowercase();
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if line.to_lowercase().contains(&q) {
            let start = i.saturating_sub(context);
            let end = (i + context + 1).min(lines.len());
            out.push(lines[start..end].join("\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compress::zlib_compress;

    #[test]
    fn create_and_extract() {
        let text = "Hello PDF world!\n\nThis is a (test) with backslash \\ and café.\n".to_string() + &"line ".repeat(1000);
        let opts = PdfOptions { title: Some("Test Doc".into()), ..PdfOptions::default() };
        let pdf = create_pdf(&text, &opts);
        assert!(pdf.starts_with(b"%PDF-1.4"));
        assert!(pdf.ends_with(b"%%EOF\n"));
        let doc = read_pdf(&pdf, 1 << 20).unwrap();
        assert!(doc.info.page_count >= 2);
        assert_eq!(doc.info.title.as_deref(), Some("Test Doc"));
        assert!(doc.text.contains("Hello PDF world!"));
        assert!(doc.text.contains("(test)"));
        assert!(doc.text.contains("café"));
        let found = search_text(&doc.text, "hello", 0);
        assert_eq!(found.len(), 1);
        assert!(search_text(&doc.text, "absent", 0).is_empty());
    }

    #[test]
    fn extract_flate_stream_and_hex() {
        let content = b"BT /F1 12 Tf 72 720 Td (Compressed text) Tj T* [(Hello) -250 (World)] TJ ET";
        let compressed = zlib_compress(content);
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj << /Length ");
        pdf.extend_from_slice(compressed.len().to_string().as_bytes());
        pdf.extend_from_slice(b" /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF");
        let doc = read_pdf(&pdf, 1 << 20).unwrap();
        assert!(doc.text.contains("Compressed text"));
        assert!(doc.text.contains("Hello World"));
        // hex string
        let stream = b"BT <48656C6C6F> Tj ET";
        let t = tidy_text(&content_stream_text(stream));
        assert_eq!(t.trim(), "Hello");
        assert!(read_pdf(b"not a pdf", 1000).is_err());
    }

    #[test]
    fn info_strings() {
        let data = b"<< /Title (My \\(Title\\)) /Author <48656C6C6F> /Producer (cli) >>";
        assert_eq!(info_string(data, b"/Title").as_deref(), Some("My (Title)"));
        assert_eq!(info_string(data, b"/Author").as_deref(), Some("Hello"));
    }

    #[test]
    fn wrapping_and_special_chars() {
        let opts = PdfOptions { max_chars: 20, ..PdfOptions::letter() };
        let pdf = create_pdf(&"word ".repeat(30), &opts);
        let doc = read_pdf(&pdf, 1 << 20).unwrap();
        assert_eq!(doc.info.page_count, 1);
        assert!(doc.text.lines().count() >= 5);
        let special = create_pdf("chars: € — “quoted” ✓\n", &PdfOptions::a4());
        let d2 = read_pdf(&special, 1 << 20).unwrap();
        assert!(d2.text.contains("€"));
        assert!(d2.text.contains("quoted"));
    }
}
