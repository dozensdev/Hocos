//! Lossless PDF incremental `/Rotate` updater and `ToUnicode` CMap parser.

/// Parse a PDF `ToUnicode` CMap stream (`beginbfchar` / `beginbfrange`) into a
/// mapping from raw glyph byte sequences to decoded Unicode strings.
pub fn parse_tounicode_cmap(cmap: &str) -> Vec<(Vec<u8>, String)> {
    let mut map = Vec::new();
    let mut lines = cmap.lines();
    while let Some(line) = lines.next() {
        let t = line.trim();
        if t.ends_with("beginbfchar") {
            for entry in lines.by_ref() {
                let et = entry.trim();
                if et == "endbfchar" {
                    break;
                }
                let hexes = extract_angle_hex(et);
                if hexes.len() >= 2 {
                    map.push((hexes[0].clone(), utf16be_to_string(&hexes[1])));
                }
            }
        } else if t.ends_with("beginbfrange") {
            for entry in lines.by_ref() {
                let et = entry.trim();
                if et == "endbfrange" {
                    break;
                }
                let hexes = extract_angle_hex(et);
                if hexes.len() >= 3 && hexes[0].len() == hexes[1].len() && hexes[0].len() <= 2 {
                    let start = bytes_to_u32(&hexes[0]);
                    let end = bytes_to_u32(&hexes[1]);
                    let mut dst = bytes_to_u32(&hexes[2]);
                    let width = hexes[0].len();
                    if end >= start && end - start <= 1024 {
                        for code in start..=end {
                            let key = if width == 1 {
                                vec![code as u8]
                            } else {
                                vec![(code >> 8) as u8, code as u8]
                            };
                            if let Some(ch) = char::from_u32(dst) {
                                map.push((key, ch.to_string()));
                            }
                            dst += 1;
                        }
                    }
                }
            }
        }
    }
    map
}

fn bytes_to_u32(b: &[u8]) -> u32 {
    b.iter().fold(0u32, |acc, &x| (acc << 8) | x as u32)
}

fn utf16be_to_string(b: &[u8]) -> String {
    let mut u16s = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i + 1 < b.len() {
        u16s.push(u16::from_be_bytes([b[i], b[i + 1]]));
        i += 2;
    }
    if u16s.is_empty() && b.len() == 1 {
        return char::from(b[0]).to_string();
    }
    String::from_utf16_lossy(&u16s)
}

fn extract_angle_hex(s: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(a) = rest.find('<') {
        let after = &rest[a + 1..];
        let Some(b) = after.find('>') else { break };
        let hex: String = after[..b].chars().filter(|c| c.is_ascii_hexdigit()).collect();
        let mut bytes = Vec::with_capacity(hex.len() / 2);
        let hb = hex.as_bytes();
        let mut i = 0;
        while i + 1 < hb.len() {
            let pair = std::str::from_utf8(&hb[i..i + 2]).unwrap_or("00");
            if let Ok(v) = u8::from_str_radix(pair, 16) {
                bytes.push(v);
            }
            i += 2;
        }
        out.push(bytes);
        rest = &after[b + 1..];
    }
    out
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_last_startxref(data: &[u8]) -> Option<usize> {
    let tail_start = data.len().saturating_sub(2048);
    let tail = &data[tail_start..];
    let pos = tail.windows(9).rposition(|w| w == b"startxref")?;
    let s = std::str::from_utf8(&tail[pos + 9..]).ok()?;
    s.split_whitespace().next()?.parse::<usize>().ok()
}

fn parse_trailer_size(data: &[u8]) -> Option<u32> {
    let tail_start = data.len().saturating_sub(4096);
    let tail = String::from_utf8_lossy(&data[tail_start..]);
    let pos = tail.rfind("/Size")?;
    tail[pos + 5..].split_whitespace().next()?.parse::<u32>().ok()
}

fn parse_trailer_root(data: &[u8]) -> Option<String> {
    let tail_start = data.len().saturating_sub(4096);
    let tail = String::from_utf8_lossy(&data[tail_start..]);
    let pos = tail.rfind("/Root")?;
    let parts: Vec<&str> = tail[pos + 5..].split_whitespace().take(3).collect();
    if parts.len() == 3 && parts[2] == "R" {
        Some(format!("{} {} R", parts[0], parts[1]))
    } else {
        None
    }
}

/// Losslessly rotate all standard `/Type /Page` objects using a PDF incremental
/// update. Preserves all images, fonts, vector graphics, and streams untouched.
pub fn rotate_lossless(data: &[u8], angle: u16) -> Result<Vec<u8>, String> {
    if !data[..data.len().min(1024)].windows(4).any(|w| w == b"%PDF") {
        return Err("not a PDF file".into());
    }
    let prev_xref = parse_last_startxref(data).ok_or("cannot locate startxref for incremental update")?;
    let size = parse_trailer_size(data).ok_or("cannot locate trailer /Size")?;
    let root = parse_trailer_root(data).ok_or("cannot locate trailer /Root")?;
    let rot = ((angle / 90) * 90) % 360;

    // Collect `(obj_num, gen, body_bytes)` for every top-level `/Type /Page` object.
    let mut updates: Vec<(u32, u32, String)> = Vec::new();
    let mut pos = 0usize;
    while let Some(rel) = find_bytes(&data[pos..], b" obj") {
        let end_hdr = pos + rel;
        // Walk backwards to start of line to read `<num> <gen>`
        let line_start = data[..end_hdr].iter().rposition(|&b| b == b'\n' || b == b'\r').map(|i| i + 1).unwrap_or(0);
        let hdr = std::str::from_utf8(&data[line_start..end_hdr]).unwrap_or("").trim();
        let parts: Vec<&str> = hdr.split_whitespace().collect();
        let body_start = end_hdr + 4;
        if parts.len() == 2 {
            if let (Ok(obj_no), Ok(gen)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>()) {
                if let Some(end_rel) = find_bytes(&data[body_start..], b"endobj") {
                    let body = &data[body_start..body_start + end_rel];
                    if !body.windows(6).any(|w| w == b"stream") {
                        if let Ok(text) = std::str::from_utf8(body) {
                            let is_page = text.contains("/Type /Page")
                                && !text.contains("/Type /Pages")
                                && text.trim_start().starts_with("<<")
                                && text.trim_end().ends_with(">>");
                            if is_page {
                                let t = text.trim();
                                let inner = &t[..t.len() - 2];
                                let cleaned = remove_rotate_entry(inner);
                                let new_dict = format!("{} /Rotate {} >>", cleaned.trim_end(), rot);
                                updates.push((obj_no, gen, new_dict));
                            }
                        }
                    }
                    pos = body_start + end_rel + 6;
                    continue;
                }
            }
        }
        pos = body_start;
    }

    if updates.is_empty() {
        return Err("no uncompressed /Type /Page dictionaries found for lossless rotation".into());
    }

    let mut out = data.to_vec();
    if !out.ends_with(b"\n") {
        out.push(b'\n');
    }
    let mut offsets: Vec<(u32, u32, usize)> = Vec::with_capacity(updates.len());
    for (obj_no, gen, dict) in &updates {
        offsets.push((*obj_no, *gen, out.len()));
        out.extend_from_slice(format!("{} {} obj\n{}\nendobj\n", obj_no, gen, dict).as_bytes());
    }
    let new_xref = out.len();
    out.extend_from_slice(b"xref\n");
    for (obj_no, gen, off) in &offsets {
        out.extend_from_slice(format!("{} 1\n{:010} {:05} n \n", obj_no, off, gen).as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root {} /Prev {} >>\nstartxref\n{}\n%%EOF\n",
            size, root, prev_xref, new_xref
        )
        .as_bytes(),
    );
    Ok(out)
}

fn remove_rotate_entry(s: &str) -> String {
    let Some(pos) = s.find("/Rotate") else { return s.to_string() };
    let after = &s[pos + 7..];
    let trimmed = after.trim_start();
    let skip_digits = trimmed.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(trimmed.len());
    let rest_start = s.len() - trimmed.len() + skip_digits;
    format!("{}{}", &s[..pos], &s[rest_start..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::{create_pdf, PdfOptions};

    #[test]
    fn incremental_rotate_preserves_original_and_sets_rotate() {
        let orig = create_pdf("Hello lossless rotate", &PdfOptions::a4());
        let rotated = rotate_lossless(&orig, 90).unwrap();
        assert!(rotated.starts_with(&orig));
        let tail = String::from_utf8_lossy(&rotated[orig.len()..]);
        assert!(tail.contains("/Rotate 90"));
        assert!(tail.contains("/Prev "));
    }

    #[test]
    fn parses_tounicode_bfchar_and_bfrange() {
        let cmap = "beginbfchar\n<0003> <0041>\nendbfchar\nbeginbfrange\n<0010> <0012> <0061>\nendbfrange";
        let m = parse_tounicode_cmap(cmap);
        assert_eq!(m.len(), 4);
        assert_eq!(m[0], (vec![0x00, 0x03], "A".into()));
        assert_eq!(m[1], (vec![0x00, 0x10], "a".into()));
        assert_eq!(m[3], (vec![0x00, 0x12], "c".into()));
    }
}
