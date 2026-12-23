//! Office document readers/writers built on our own ZIP + XML codecs:
//! DOCX (document.xml), XLSX (workbook/sheets/sharedStrings), PPTX (slide text).

use crate::archive::{write_zip, ZipArchive, ZipInput};
use crate::xml::{self, Element};
use hocos_core::json::{Number, Value};
use std::collections::HashMap;

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn attr_local<'a>(el: &'a Element, name: &str) -> Option<&'a str> {
    el.attrs
        .iter()
        .find(|(k, _)| local(k) == name && (!name.contains(':') || k == name || k.ends_with(name)))
        .map(|(_, v)| v.as_str())
}

fn attr_exact<'a>(el: &'a Element, name: &str) -> Option<&'a str> {
    el.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn find_desc<'a>(el: &'a Element, local_name: &'a str, out: &mut Vec<&'a Element>) {
    if local(&el.name) == local_name {
        out.push(el);
    }
    for c in el.child_elements() {
        find_desc(c, local_name, out);
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

fn zip_entry_text(zip: &ZipArchive, name: &str, max: usize) -> Result<Option<String>, String> {
    let idx = zip.entries.iter().position(|e| e.name.trim_start_matches('/') == name);
    match idx {
        None => Ok(None),
        Some(i) => {
            let data = zip.entry_data(i, max)?;
            Ok(Some(String::from_utf8_lossy(&data).into_owned()))
        }
    }
}

fn parse_xml_root(xml_text: &str, what: &str) -> Result<Element, String> {
    let doc = xml::parse(xml_text).map_err(|e| format!("invalid XML in {}: {}", what, e))?;
    Ok(doc.root)
}

// ---------------------------------------------------------------------------
// DOCX
// ---------------------------------------------------------------------------

fn docx_paragraph_info(p: &Element) -> (String, Option<String>) {
    let mut text = String::new();
    fn walk(el: &Element, text: &mut String) {
        for c in el.child_elements() {
            match local(&c.name) {
                "t" => text.push_str(&c.text_content()),
                "tab" => text.push('\t'),
                "br" | "cr" => text.push('\n'),
                "pPr" | "rPr" | "instrText" | "delText" => {}
                _ => walk(c, text),
            }
        }
    }
    walk(p, &mut text);
    let mut styles = Vec::new();
    find_desc(p, "pStyle", &mut styles);
    let style = styles.first().and_then(|s| attr_local(s, "val")).map(|s| s.to_string());
    // Nested tables' paragraphs should not be collected here: walk skips tbl.
    (text, style)
}

fn docx_paragraph_text(p: &Element) -> String {
    let mut text = String::new();
    fn walk(el: &Element, text: &mut String) {
        for c in el.child_elements() {
            match local(&c.name) {
                "t" => text.push_str(&c.text_content()),
                "tab" => text.push('\t'),
                "br" | "cr" => text.push('\n'),
                "tbl" | "pPr" | "rPr" | "instrText" | "delText" => {}
                _ => walk(c, text),
            }
        }
    }
    walk(p, &mut text);
    text
}

fn docx_table(el: &Element) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for tr in el.child_elements().filter(|c| local(&c.name) == "tr") {
        let mut row = Vec::new();
        for tc in tr.child_elements().filter(|c| local(&c.name) == "tc") {
            let mut cell_paras = Vec::new();
            for p in tc.child_elements().filter(|c| local(&c.name) == "p") {
                cell_paras.push(docx_paragraph_text(p));
            }
            // paragraphs nested inside other wrappers (sdt etc.)
            if cell_paras.is_empty() {
                let mut all_p = Vec::new();
                find_desc(tc, "p", &mut all_p);
                for p in all_p {
                    cell_paras.push(docx_paragraph_text(p));
                }
            }
            row.push(cell_paras.join("\n"));
        }
        rows.push(row);
    }
    rows
}

fn docx_collect_blocks(el: &Element, blocks: &mut Vec<Value>, paragraphs: &mut Vec<String>, tables: &mut Vec<Value>) {
    for c in el.child_elements() {
        match local(&c.name) {
            "p" => {
                let (text, style) = docx_paragraph_info(c);
                if !text.trim().is_empty() {
                    paragraphs.push(text.clone());
                }
                let mut pair: Vec<(String, Value)> = Vec::new();
                if let Some(st) = &style {
                    if let Some(level) = heading_level(st) {
                        pair.push(("type".into(), Value::from("heading")));
                        pair.push(("level".into(), Value::from(level)));
                    } else {
                        pair.push(("type".into(), Value::from("paragraph")));
                    }
                    pair.push(("style".into(), Value::from(st.as_str())));
                } else {
                    pair.push(("type".into(), Value::from("paragraph")));
                }
                pair.push(("text".into(), Value::from(text)));
                blocks.push(Value::Obj(pair));
            }
            "tbl" => {
                let rows = docx_table(c);
                blocks.push(Value::obj(vec![
                    ("type", Value::from("table")),
                    ("rows", Value::Arr(rows.iter().map(|r| Value::from(r.clone())).collect())),
                ]));
                tables.push(Value::Arr(rows.iter().map(|r| Value::from(r.clone())).collect()));
            }
            "sectPr" => {}
            _ => docx_collect_blocks(c, blocks, paragraphs, tables),
        }
    }
}

fn heading_level(style: &str) -> Option<i64> {
    let lower = style.to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if let Some(rest) = lower.strip_prefix("heading") {
        if let Ok(n) = rest.trim().parse::<i64>() {
            if (1..=9).contains(&n) {
                return Some(n);
            }
        }
    }
    None
}

/// Read a DOCX file: paragraphs, heading-aware blocks, tables and core metadata.
pub fn docx_read(data: &[u8], max_bytes: usize) -> Result<Value, String> {
    let zip = ZipArchive::read(data.to_vec()).map_err(|e| format!("not a DOCX (ZIP) file: {}", e))?;
    let doc_text = zip_entry_text(&zip, "word/document.xml", max_bytes)?.ok_or("not a DOCX file: word/document.xml is missing")?;
    let root = parse_xml_root(&doc_text, "word/document.xml")?;
    let mut body = None;
    let mut bodies = Vec::new();
    find_desc(&root, "body", &mut bodies);
    if let Some(b) = bodies.first() {
        body = Some(*b);
    }
    let body = body.ok_or("invalid DOCX: document body not found")?;
    let mut blocks = Vec::new();
    let mut paragraphs = Vec::new();
    let mut tables = Vec::new();
    docx_collect_blocks(body, &mut blocks, &mut paragraphs, &mut tables);

    let mut meta_pairs: Vec<(String, Value)> = Vec::new();
    if let Some(core) = zip_entry_text(&zip, "docProps/core.xml", max_bytes)? {
        if let Ok(root) = parse_xml_root(&core, "docProps/core.xml") {
            for name in ["title", "creator", "subject", "description"] {
                let mut found = Vec::new();
                find_desc(&root, name, &mut found);
                if let Some(el) = found.first() {
                    let t = el.text_content();
                    if !t.trim().is_empty() {
                        let key = if name == "creator" { "author" } else { name };
                        meta_pairs.push((key.to_string(), Value::from(t.trim())));
                    }
                }
            }
        }
    }
    Ok(Value::obj(vec![
        ("paragraphs", Value::Arr(paragraphs.into_iter().map(Value::from).collect())),
        ("blocks", Value::Arr(blocks)),
        ("tables", Value::Arr(tables)),
        ("metadata", Value::obj_owned(meta_pairs)),
    ]))
}

/// Losslessly find-and-replace text inside a DOCX archive's `<w:t>` runs
/// (document body, headers, and footers) while preserving all other ZIP entries,
/// styles, fonts, tables, relationships, and embedded media verbatim.
pub fn docx_replace(data: &[u8], find: &str, replace: &str, max_bytes: usize) -> Result<(Vec<u8>, usize), String> {
    if find.is_empty() {
        return Err("find text cannot be empty".into());
    }
    let zip = ZipArchive::read(data.to_vec()).map_err(|e| format!("not a DOCX (ZIP) file: {}", e))?;
    let mut found_doc = false;
    let mut total_replacements = 0usize;
    let find_esc = xml_escape(find);
    let rep_esc = xml_escape(replace);
    let mut inputs: Vec<ZipInput> = Vec::with_capacity(zip.entries.len());

    for (idx, entry) in zip.entries.iter().enumerate() {
        let name = entry.name.clone();
        let norm = name.trim_start_matches('/');
        if entry.is_dir {
            inputs.push(ZipInput { name, data: Vec::new(), is_dir: true, compress: false });
            continue;
        }
        let raw = zip.entry_data(idx, max_bytes)?;
        let is_target_xml = norm == "word/document.xml"
            || (norm.starts_with("word/header") && norm.ends_with(".xml"))
            || (norm.starts_with("word/footer") && norm.ends_with(".xml"));
        if is_target_xml {
            if norm == "word/document.xml" {
                found_doc = true;
            }
            let text = String::from_utf8_lossy(&raw);
            let (patched, count) = replace_in_wt_tags(&text, &find_esc, &rep_esc);
            total_replacements += count;
            inputs.push(ZipInput { name, data: patched.into_bytes(), is_dir: false, compress: true });
        } else {
            inputs.push(ZipInput { name, data: raw, is_dir: false, compress: true });
        }
    }
    if !found_doc {
        return Err("not a DOCX file: word/document.xml is missing".into());
    }
    let out = write_zip(&inputs)?;
    Ok((out, total_replacements))
}

fn replace_in_wt_tags(xml: &str, find_esc: &str, rep_esc: &str) -> (String, usize) {
    let mut out = String::with_capacity(xml.len());
    let mut count = 0usize;
    let mut rest = xml;
    while let Some(pos) = rest.find("<w:t") {
        let after = &rest[pos + 4..];
        let is_wt = after.starts_with('>') || after.starts_with(' ');
        if !is_wt {
            out.push_str(&rest[..pos + 4]);
            rest = after;
            continue;
        }
        let Some(gt) = after.find('>') else {
            out.push_str(rest);
            return (out, count);
        };
        if after[..gt].ends_with('/') {
            // self-closing <w:t/>
            out.push_str(&rest[..pos + 4 + gt + 1]);
            rest = &after[gt + 1..];
            continue;
        }
        let content_start = pos + 4 + gt + 1;
        out.push_str(&rest[..content_start]);
        let body_rest = &rest[content_start..];
        let Some(close) = body_rest.find("</w:t>") else {
            out.push_str(body_rest);
            return (out, count);
        };
        let inner = &body_rest[..close];
        let hits = inner.matches(find_esc).count();
        if hits > 0 {
            count += hits;
            out.push_str(&inner.replace(find_esc, rep_esc));
        } else {
            out.push_str(inner);
        }
        out.push_str("</w:t>");
        rest = &body_rest[close + 6..];
    }
    out.push_str(rest);
    (out, count)
}

/// Create a minimal DOCX. `blocks` are (level, text): level 0 = paragraph,
/// 1..=6 = heading level.
pub fn docx_create(blocks: &[(u8, String)], title: Option<&str>) -> Result<Vec<u8>, String> {
    let mut body = String::new();
    for (level, text) in blocks {
        let mut runs = String::new();
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                runs.push_str("<w:br/>");
            }
            runs.push_str("<w:t xml:space=\"preserve\">");
            runs.push_str(&xml_escape(line));
            runs.push_str("</w:t>");
        }
        if *level > 0 {
            body.push_str(&format!(
                "<w:p><w:pPr><w:pStyle w:val=\"Heading{}\"/></w:pPr><w:r>{}</w:r></w:p>",
                level.min(&6),
                runs
            ));
        } else {
            body.push_str(&format!("<w:p><w:r>{}</w:r></w:p>", runs));
        }
    }
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{}<w:sectPr><w:pgSz w:w=\"12240\" w:h=\"15840\"/></w:sectPr></w:body></w:document>",
        body
    );
    let content_types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>";
    let now = "2024-01-01T00:00:00Z";
    let core = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"><dc:title>{}</dc:title><dc:creator>cli</dc:creator><dcterms:created xsi:type=\"dcterms:W3CDTF\">{}</dcterms:created></cp:coreProperties>",
        xml_escape(title.unwrap_or("")),
        now
    );
    let entries = vec![
        ZipInput { name: "[Content_Types].xml".into(), data: content_types.as_bytes().to_vec(), is_dir: false, compress: true },
        ZipInput { name: "_rels/.rels".into(), data: rels.as_bytes().to_vec(), is_dir: false, compress: true },
        ZipInput { name: "word/document.xml".into(), data: document.into_bytes(), is_dir: false, compress: true },
        ZipInput { name: "docProps/core.xml".into(), data: core.into_bytes(), is_dir: false, compress: true },
    ];
    write_zip(&entries)
}

// ---------------------------------------------------------------------------
// XLSX
// ---------------------------------------------------------------------------

fn col_letters(mut col: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (col % 26) as u8) as char);
        if col < 26 {
            break;
        }
        col = col / 26 - 1;
    }
    s
}

fn parse_cell_ref(r: &str) -> Option<(usize, usize)> {
    let mut col = 0usize;
    let mut i = 0usize;
    let bytes = r.as_bytes();
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        col = col * 26 + (bytes[i].to_ascii_uppercase() - b'A' + 1) as usize;
        i += 1;
    }
    if i == 0 || i >= bytes.len() {
        return None;
    }
    let row: usize = r[i..].parse().ok()?;
    Some((row.saturating_sub(1), col.saturating_sub(1)))
}

fn xlsx_cell_value(c: &Element, shared: &[String]) -> Value {
    let ty = attr_exact(c, "t").unwrap_or("n");
    let mut v_els = Vec::new();
    let mut is_els = Vec::new();
    for ch in c.child_elements() {
        match local(&ch.name) {
            "v" => v_els.push(ch),
            "is" => is_els.push(ch),
            _ => {}
        }
    }
    let v_text = v_els.first().map(|e| e.text_content()).unwrap_or_default();
    match ty {
        "s" => {
            let idx: usize = v_text.trim().parse().unwrap_or(usize::MAX);
            Value::Str(shared.get(idx).cloned().unwrap_or_default())
        }
        "inlineStr" | "str" => {
            if let Some(is) = is_els.first() {
                let mut ts = Vec::new();
                find_desc(is, "t", &mut ts);
                Value::Str(ts.iter().map(|t| t.text_content()).collect::<Vec<_>>().join(""))
            } else {
                Value::Str(v_text)
            }
        }
        "b" => Value::Bool(v_text.trim() == "1" || v_text.trim().eq_ignore_ascii_case("true")),
        "e" => Value::Str(v_text),
        _ => {
            let t = v_text.trim();
            if t.is_empty() {
                Value::Null
            } else if let Ok(i) = t.parse::<i64>() {
                Value::from(i)
            } else if let Ok(f) = t.parse::<f64>() {
                if f.is_finite() {
                    Value::Num(Number::Float(f))
                } else {
                    Value::Str(t.to_string())
                }
            } else {
                Value::Str(t.to_string())
            }
        }
    }
}

/// Read an XLSX workbook into `{sheets: [{name, rows, row_count, col_count}]}`.
pub fn xlsx_read(data: &[u8], max_bytes: usize) -> Result<Value, String> {
    let zip = ZipArchive::read(data.to_vec()).map_err(|e| format!("not an XLSX (ZIP) file: {}", e))?;
    // Shared strings
    let mut shared: Vec<String> = Vec::new();
    if let Some(text) = zip_entry_text(&zip, "xl/sharedStrings.xml", max_bytes)? {
        let root = parse_xml_root(&text, "xl/sharedStrings.xml")?;
        let mut sis = Vec::new();
        find_desc(&root, "si", &mut sis);
        for si in sis {
            let mut ts = Vec::new();
            find_desc(si, "t", &mut ts);
            shared.push(ts.iter().map(|t| t.text_content()).collect::<Vec<_>>().join(""));
        }
    }
    // Relationships
    let mut rels: HashMap<String, String> = HashMap::new();
    if let Some(text) = zip_entry_text(&zip, "xl/_rels/workbook.xml.rels", max_bytes)? {
        if let Ok(root) = parse_xml_root(&text, "workbook.xml.rels") {
            let mut rel_els = Vec::new();
            find_desc(&root, "Relationship", &mut rel_els);
            for r in rel_els {
                if let (Some(id), Some(target)) = (attr_exact(r, "Id"), attr_exact(r, "Target")) {
                    let t = target.trim_start_matches('/').to_string();
                    let resolved = if target.starts_with('/') {
                        t
                    } else if t.starts_with("xl/") {
                        t
                    } else {
                        format!("xl/{}", t)
                    };
                    rels.insert(id.to_string(), resolved);
                }
            }
        }
    }
    // Workbook sheet list
    let wb_text = zip_entry_text(&zip, "xl/workbook.xml", max_bytes)?.ok_or("not an XLSX file: xl/workbook.xml is missing")?;
    let wb_root = parse_xml_root(&wb_text, "xl/workbook.xml")?;
    let mut sheet_els = Vec::new();
    find_desc(&wb_root, "sheet", &mut sheet_els);
    let mut sheets: Vec<(String, String)> = Vec::new();
    for (i, s) in sheet_els.iter().enumerate() {
        let name = attr_exact(s, "name").unwrap_or("Sheet").to_string();
        let rid = s
            .attrs
            .iter()
            .find(|(k, _)| k == "r:id" || (local(k) == "id" && k.contains(':')))
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| format!("rId{}", i + 1));
        let target = rels.get(&rid).cloned().unwrap_or_else(|| format!("xl/worksheets/sheet{}.xml", i + 1));
        sheets.push((name, target));
    }
    if sheets.is_empty() {
        return Err("invalid XLSX: workbook contains no sheets".into());
    }
    let mut sheet_values = Vec::new();
    for (name, target) in &sheets {
        let text = zip_entry_text(&zip, target, max_bytes)?
            .ok_or_else(|| format!("invalid XLSX: worksheet '{}' ({}) is missing", name, target))?;
        let root = parse_xml_root(&text, target)?;
        let mut rows_els = Vec::new();
        find_desc(&root, "row", &mut rows_els);
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let mut max_col = 0usize;
        let mut next_row = 0usize;
        for row_el in rows_els {
            let row_idx = attr_exact(row_el, "r").and_then(|v| v.parse::<usize>().ok()).map(|v| v.saturating_sub(1)).unwrap_or(next_row);
            next_row = row_idx + 1;
            while rows.len() <= row_idx {
                rows.push(Vec::new());
            }
            let mut next_col = 0usize;
            for c in row_el.child_elements().filter(|e| local(&e.name) == "c") {
                let (ci, _ri) = match attr_exact(c, "r").and_then(parse_cell_ref) {
                    Some((r, col)) => (col, r),
                    None => (next_col, row_idx),
                };
                next_col = ci + 1;
                let v = xlsx_cell_value(c, &shared);
                let row = &mut rows[row_idx];
                if row.len() <= ci {
                    row.resize(ci + 1, Value::Null);
                }
                row[ci] = v;
                if ci + 1 > max_col {
                    max_col = ci + 1;
                }
            }
        }
        // Trim trailing rows with only nulls
        while rows.last().map(|r| r.iter().all(|v| v.is_null())).unwrap_or(false) {
            rows.pop();
        }
        let row_count = rows.len();
        for r in rows.iter_mut() {
            r.resize(max_col, Value::Null);
        }
        sheet_values.push(Value::obj(vec![
            ("name", Value::from(name.as_str())),
            ("rows", Value::Arr(rows.into_iter().map(Value::Arr).collect())),
            ("row_count", Value::from(row_count)),
            ("col_count", Value::from(max_col)),
        ]));
    }
    let count = sheet_values.len();
    Ok(Value::obj(vec![
        ("sheets", Value::Arr(sheet_values)),
        ("sheet_count", Value::from(count)),
    ]))
}

/// Create an XLSX workbook from named sheets of string cells.
pub fn xlsx_create(sheets: &[(String, Vec<Vec<String>>)]) -> Result<Vec<u8>, String> {
    if sheets.is_empty() {
        return Err("an XLSX workbook needs at least one sheet".into());
    }
    let mut shared: Vec<String> = Vec::new();
    let mut shared_index: HashMap<String, usize> = HashMap::new();
    let mut shared_count = 0usize;
    let intern = |s: &str, shared: &mut Vec<String>, map: &mut HashMap<String, usize>, count: &mut usize| -> usize {
        let _ = count;
        if let Some(i) = map.get(s) {
            *i
        } else {
            let i = shared.len();
            shared.push(s.to_string());
            map.insert(s.to_string(), i);
            i
        }
    };
    let mut sheet_xml: Vec<String> = Vec::new();
    for (_, rows) in sheets {
        let mut data = String::new();
        for (ri, row) in rows.iter().enumerate() {
            data.push_str(&format!("<row r=\"{}\">", ri + 1));
            for (ci, cell) in row.iter().enumerate() {
                if cell.is_empty() {
                    continue;
                }
                let r = format!("{}{}", col_letters(ci), ri + 1);
                if let Ok(i) = cell.parse::<i64>() {
                    if !(cell.len() > 1 && cell.starts_with('0')) && !(cell.len() > 2 && cell.starts_with("-0")) {
                        data.push_str(&format!("<c r=\"{}\"><v>{}</v></c>", r, i));
                        continue;
                    }
                }
                if let Ok(f) = cell.parse::<f64>() {
                    if f.is_finite() && cell.contains('.') && !cell.starts_with('0') {
                        data.push_str(&format!("<c r=\"{}\"><v>{}</v></c>", r, cell));
                        continue;
                    }
                }
                if cell == "true" || cell == "false" {
                    data.push_str(&format!("<c r=\"{}\" t=\"b\"><v>{}</v></c>", r, if cell == "true" { 1 } else { 0 }));
                    continue;
                }
                let idx = intern(cell, &mut shared, &mut shared_index, &mut shared_count);
                data.push_str(&format!("<c r=\"{}\" t=\"s\"><v>{}</v></c>", r, idx));
            }
            data.push_str("</row>");
        }
        sheet_xml.push(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><sheetData>{}</sheetData></worksheet>",
            data
        ));
    }
    // sharedStrings.xml
    let mut ss = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<sst xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"");
    ss.push_str(&shared.len().to_string());
    ss.push_str("\" uniqueCount=\"");
    ss.push_str(&shared.len().to_string());
    ss.push_str("\">");
    for s in &shared {
        ss.push_str("<si><t xml:space=\"preserve\">");
        ss.push_str(&xml_escape(s));
        ss.push_str("</t></si>");
    }
    ss.push_str("</sst>");
    // workbook.xml + rels
    let mut wb = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>");
    for (i, (name, _)) in sheets.iter().enumerate() {
        wb.push_str(&format!("<sheet name=\"{}\" sheetId=\"{}\" r:id=\"rId{}\"/>", xml_escape(name), i + 1, i + 1));
    }
    wb.push_str("</sheets></workbook>");
    let mut wb_rels = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    for i in 0..sheets.len() {
        wb_rels.push_str(&format!(
            "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{}.xml\"/>",
            i + 1,
            i + 1
        ));
    }
    let ss_rid = sheets.len() + 1;
    wb_rels.push_str(&format!(
        "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>",
        ss_rid
    ));
    wb_rels.push_str(&format!(
        "<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>",
        ss_rid + 1
    ));
    let styles = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"1\"><fill><patternFill patternType=\"none\"/></fill></fills><borders count=\"1\"><border/></borders><cellStyleXfs count=\"1\"><xf/></cellStyleXfs><cellXfs count=\"1\"><xf xfId=\"0\"/></cellXfs></styleSheet>";
    let mut ct = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>");
    for i in 0..sheets.len() {
        ct.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>",
            i + 1
        ));
    }
    ct.push_str("<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/></Types>");
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>";
    let mut entries = vec![
        ZipInput { name: "[Content_Types].xml".into(), data: ct.into_bytes(), is_dir: false, compress: true },
        ZipInput { name: "_rels/.rels".into(), data: root_rels.as_bytes().to_vec(), is_dir: false, compress: true },
        ZipInput { name: "xl/workbook.xml".into(), data: wb.into_bytes(), is_dir: false, compress: true },
        ZipInput { name: "xl/_rels/workbook.xml.rels".into(), data: wb_rels.into_bytes(), is_dir: false, compress: true },
        ZipInput { name: "xl/sharedStrings.xml".into(), data: ss.into_bytes(), is_dir: false, compress: true },
        ZipInput { name: "xl/styles.xml".into(), data: styles.as_bytes().to_vec(), is_dir: false, compress: true },
    ];
    for (i, xml_text) in sheet_xml.into_iter().enumerate() {
        entries.push(ZipInput {
            name: format!("xl/worksheets/sheet{}.xml", i + 1),
            data: xml_text.into_bytes(),
            is_dir: false,
            compress: true,
        });
    }
    write_zip(&entries)
}

// ---------------------------------------------------------------------------
// PPTX
// ---------------------------------------------------------------------------

/// Extract text from a PPTX presentation, slide by slide.
pub fn pptx_read(data: &[u8], max_bytes: usize) -> Result<Value, String> {
    let zip = ZipArchive::read(data.to_vec()).map_err(|e| format!("not a PPTX (ZIP) file: {}", e))?;
    let mut slides: Vec<(u32, String)> = Vec::new();
    for e in &zip.entries {
        let name = e.name.trim_start_matches('/');
        if let Some(rest) = name.strip_prefix("ppt/slides/slide") {
            if let Some(num) = rest.strip_suffix(".xml").and_then(|n| n.parse::<u32>().ok()) {
                slides.push((num, e.name.clone()));
            }
        }
    }
    if slides.is_empty() {
        return Err("not a PPTX file: no slides found under ppt/slides/".into());
    }
    slides.sort_by_key(|(n, _)| *n);
    let mut out = Vec::new();
    for (num, name) in slides {
        let text = zip_entry_text(&zip, &name, max_bytes)?.unwrap_or_default();
        let root = parse_xml_root(&text, &name)?;
        let mut paragraphs: Vec<String> = Vec::new();
        let mut p_els = Vec::new();
        find_desc(&root, "p", &mut p_els);
        for p in p_els {
            let mut ts = Vec::new();
            find_desc(p, "t", &mut ts);
            let line: String = ts.iter().map(|t| t.text_content()).collect::<Vec<_>>().join("");
            if !line.trim().is_empty() {
                paragraphs.push(line);
            }
        }
        let joined = paragraphs.join("\n");
        out.push(Value::obj(vec![
            ("index", Value::from(num)),
            ("paragraphs", Value::Arr(paragraphs.into_iter().map(Value::from).collect())),
            ("text", Value::from(joined)),
        ]));
    }
    let count = out.len();
    Ok(Value::obj(vec![
        ("slides", Value::Arr(out)),
        ("slide_count", Value::from(count)),
    ]))
}

/// Create a minimal PPTX presentation from `(title, body)` slide tuples.
/// Readable back by `pptx_read` and PowerPoint/LibreOffice Impress.
pub fn pptx_create(slides: &[(String, String)]) -> Result<Vec<u8>, String> {
    if slides.is_empty() {
        return Err("a PPTX presentation needs at least one slide".into());
    }
    let mut entries: Vec<ZipInput> = Vec::new();
    let mut content_overrides = String::new();
    let mut pres_rels = String::new();
    let mut sld_ids = String::new();
    for (i, (title, body)) in slides.iter().enumerate() {
        let idx = i + 1;
        content_overrides.push_str(&format!(
            "<Override PartName=\"/ppt/slides/slide{idx}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.slide+xml\"/>"
        ));
        pres_rels.push_str(&format!(
            "<Relationship Id=\"rId{idx}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide\" Target=\"slides/slide{idx}.xml\"/>"
        ));
        let sid = 256 + i as u32;
        sld_ids.push_str(&format!("<p:sldId id=\"{sid}\" r:id=\"rId{idx}\"/>"));
        let mut paragraphs = String::new();
        if !title.is_empty() {
            paragraphs.push_str(&format!(
                "<a:p><a:r><a:rPr b=\"1\" sz=\"2800\"/><a:t>{}</a:t></a:r></a:p>",
                xml_escape(title)
            ));
        }
        for line in body.split('\n') {
            paragraphs.push_str(&format!(
                "<a:p><a:r><a:rPr sz=\"1800\"/><a:t>{}</a:t></a:r></a:p>",
                xml_escape(line)
            ));
        }
        let slide_xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
            <p:sld xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
            xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
            xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
            <p:cSld><p:spTree>\
            <p:nvGrpSpPr><p:cNvPr id=\"1\" name=\"\"/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>\
            <p:grpSpPr/>\
            <p:sp><p:nvSpPr><p:cNvPr id=\"2\" name=\"TextBox\"/><p:cNvSpPr txBox=\"1\"/><p:nvPr/></p:nvSpPr>\
            <p:spPr><a:xfrm><a:off x=\"457200\" y=\"457200\"/><a:ext cx=\"8229600\" cy=\"5486400\"/></a:xfrm></p:spPr>\
            <p:txBody><a:bodyPr/><a:lstStyle/>{paragraphs}</p:txBody></p:sp>\
            </p:spTree></p:cSld></p:sld>"
        );
        entries.push(ZipInput { name: format!("ppt/slides/slide{idx}.xml"), data: slide_xml.into_bytes(), is_dir: false, compress: true });
    }
    let content_types = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
        <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
        <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
        <Override PartName=\"/ppt/presentation.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml\"/>\
        {content_overrides}</Types>"
    );
    let root_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"ppt/presentation.xml\"/>\
        </Relationships>";
    let pres_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <p:presentation xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
        xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
        xmlns:p=\"http://schemas.openxmlformats.org/presentationml/2006/main\">\
        <p:sldIdLst>{sld_ids}</p:sldIdLst>\
        <p:sldSz cx=\"9144000\" cy=\"6858000\" type=\"screen4x3\"/>\
        </p:presentation>"
    );
    let pres_rels_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
        <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
        {pres_rels}</Relationships>"
    );
    entries.push(ZipInput { name: "[Content_Types].xml".into(), data: content_types.into_bytes(), is_dir: false, compress: true });
    entries.push(ZipInput { name: "_rels/.rels".into(), data: root_rels.as_bytes().to_vec(), is_dir: false, compress: true });
    entries.push(ZipInput { name: "ppt/presentation.xml".into(), data: pres_xml.into_bytes(), is_dir: false, compress: true });
    entries.push(ZipInput { name: "ppt/_rels/presentation.xml.rels".into(), data: pres_rels_xml.into_bytes(), is_dir: false, compress: true });
    write_zip(&entries)
}

/// Read legacy binary Office detection helper (used by files.type).
pub fn is_zip_office(data: &[u8]) -> Option<&'static str> {
    if !data.starts_with(b"PK\x03\x04") {
        return None;
    }
    let window = &data[..data.len().min(8192)];
    let has = |needle: &[u8]| window.windows(needle.len()).any(|w| w == needle);
    if has(b"word/document.xml") {
        Some("docx")
    } else if has(b"xl/workbook.xml") {
        Some("xlsx")
    } else if has(b"ppt/presentation.xml") {
        Some("pptx")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docx_create_read_roundtrip() {
        let blocks = vec![
            (1u8, "Project Report".to_string()),
            (0, "Intro paragraph with <special> & chars.".to_string()),
            (2, "Details".to_string()),
            (0, "Line one\nLine two".to_string()),
        ];
        let docx = docx_create(&blocks, Some("Report Title")).unwrap();
        assert_eq!(is_zip_office(&docx), Some("docx"));
        let v = docx_read(&docx, 1 << 20).unwrap();
        let paras: Vec<&str> = v.get_arr("paragraphs").unwrap().iter().filter_map(|p| p.as_str()).collect();
        assert!(paras.contains(&"Project Report"));
        assert!(paras.contains(&"Intro paragraph with <special> & chars."));
        assert!(paras.iter().any(|p| p.contains("Line one\nLine two")));
        let blocks = v.get_arr("blocks").unwrap();
        assert_eq!(blocks[0].get_str("type"), Some("heading"));
        assert_eq!(blocks[0].get_i64("level"), Some(1));
        assert_eq!(blocks[1].get_str("type"), Some("paragraph"));
        assert_eq!(v.get("metadata").unwrap().get_str("title"), Some("Report Title"));
    }

    #[test]
    fn docx_reads_tables() {
        let document = r#"<?xml version="1.0"?><w:document xmlns:w="x"><w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Title</w:t></w:r></w:p>
            <w:tbl>
              <w:tr><w:tc><w:p><w:r><w:t>Name</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc></w:tr>
              <w:tr><w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>1</w:t></w:r></w:p></w:tc></w:tr>
            </w:tbl>
            <w:p><w:r><w:t>After table</w:t></w:r></w:p>
        </w:body></w:document>"#;
        let entries = vec![
            ZipInput { name: "word/document.xml".into(), data: document.as_bytes().to_vec(), is_dir: false, compress: true },
        ];
        let zip = write_zip(&entries).unwrap();
        let v = docx_read(&zip, 1 << 20).unwrap();
        let tables = v.get_arr("tables").unwrap();
        assert_eq!(tables.len(), 1);
        let rows = tables[0].as_arr().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].idx(0).unwrap().as_str(), Some("Name"));
        assert_eq!(rows[1].idx(1).unwrap().as_str(), Some("1"));
        assert!(v.get_arr("paragraphs").unwrap().iter().any(|p| p.as_str() == Some("After table")));
    }

    #[test]
    fn xlsx_roundtrip() {
        let sheets = vec![
            (
                "Sales".to_string(),
                vec![
                    vec!["item".to_string(), "qty".to_string(), "price".to_string()],
                    vec!["Widget".to_string(), "3".to_string(), "9.5".to_string()],
                    vec!["Gadget".to_string(), "10".to_string(), "0.25".to_string()],
                ],
            ),
            ("Empty".to_string(), vec![vec!["only".to_string()]]),
        ];
        let xlsx = xlsx_create(&sheets).unwrap();
        assert_eq!(is_zip_office(&xlsx), Some("xlsx"));
        let v = xlsx_read(&xlsx, 1 << 20).unwrap();
        let sh = v.get_arr("sheets").unwrap();
        assert_eq!(sh.len(), 2);
        assert_eq!(sh[0].get_str("name"), Some("Sales"));
        let rows = sh[0].get_arr("rows").unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].idx(0).unwrap().as_str(), Some("item"));
        assert_eq!(rows[1].idx(1).unwrap().as_i64(), Some(3));
        assert_eq!(rows[1].idx(2).unwrap().as_f64(), Some(9.5));
        assert_eq!(rows[2].idx(0).unwrap().as_str(), Some("Gadget"));
        assert_eq!(sh[0].get_i64("col_count"), Some(3));
        assert_eq!(sh[1].get_str("name"), Some("Empty"));
    }

    #[test]
    fn pptx_read_basic() {
        let slide1 = r#"<?xml version="1.0"?><p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Slide One Title</a:t></a:r></a:p><a:p><a:r><a:t>Bullet point</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let slide2 = r#"<p:sld xmlns:p="p" xmlns:a="a"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Second slide</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:sld>"#;
        let zip = write_zip(&[
            ZipInput { name: "ppt/presentation.xml".into(), data: b"<p:presentation/>".to_vec(), is_dir: false, compress: true },
            ZipInput { name: "ppt/slides/slide2.xml".into(), data: slide2.as_bytes().to_vec(), is_dir: false, compress: true },
            ZipInput { name: "ppt/slides/slide1.xml".into(), data: slide1.as_bytes().to_vec(), is_dir: false, compress: true },
        ])
        .unwrap();
        assert_eq!(is_zip_office(&zip), Some("pptx"));
        let v = pptx_read(&zip, 1 << 20).unwrap();
        assert_eq!(v.get_i64("slide_count"), Some(2));
        let slides = v.get_arr("slides").unwrap();
        assert_eq!(slides[0].get_str("text"), Some("Slide One Title\nBullet point"));
        assert_eq!(slides[1].get_str("text"), Some("Second slide"));
        assert!(pptx_read(b"not a zip", 1000).is_err());
    }
}
