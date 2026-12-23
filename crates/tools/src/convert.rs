//! Universal format conversion, format detection, validation and batch conversion.

use crate::common::*;
use hocos_codecs::{archive, csv_ini, diff as cdiff};
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::path::Path;

// ---------------------------------------------------------------------------
// Format name normalization & detection
// ---------------------------------------------------------------------------

pub fn norm_format(s: &str) -> String {
    let lower = s.trim().to_ascii_lowercase();
    match lower.trim_start_matches('.') {
        "yml" | "yaml" => "yaml",
        "md" | "markdown" | "mdown" => "markdown",
        "txt" | "text" | "plain" => "text",
        "htm" | "html" => "html",
        "ndjson" | "jsonlines" | "jsonl" => "jsonl",
        "jpg" | "jpeg" => "jpeg",
        "toml" => "toml",
        "json" => "json",
        "json5" => "json5",
        "xml" => "xml",
        "csv" => "csv",
        "tsv" => "tsv",
        "ini" | "cfg" | "conf" => "ini",
        "pdf" => "pdf",
        "docx" => "docx",
        "xlsx" => "xlsx",
        "pptx" => "pptx",
        "png" => "png",
        "bmp" => "bmp",
        "ppm" | "pnm" => "ppm",
        "wav" => "wav",
        "mp3" => "mp3",
        "flac" => "flac",
        "ogg" => "ogg",
        other => return other.to_string(),
    }
    .to_string()
}

pub fn ext_without_dot(path: &str) -> Option<String> {
    Path::new(path).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase())
}

/// Sniff a format from bytes (and an optional file extension). Returns
/// (format, detected_by, confidence 0..1).
pub fn sniff_format(data: &[u8], ext: Option<&str>) -> (String, &'static str, f64) {
    let (fmt, _mime, _cat, by) = crate::files::detect_type(data, ext);
    if by == "magic" {
        return (fmt.to_string(), "magic", 0.99);
    }
    let text = String::from_utf8_lossy(&data[..data.len().min(8192)]);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(v) = hocos_core::json::parse(&text) {
            let looks_jsonl = v.as_arr().map(|a| a.len() > 1).unwrap_or(false) && text.lines().count() > 1 && text.lines().filter(|l| !l.trim().is_empty()).count() > 1 && text.lines().filter(|l| !l.trim().is_empty()).all(|l| hocos_core::json::parse(l.trim()).is_ok());
            if looks_jsonl && ext.map(|e| e == "jsonl" || e == "ndjson").unwrap_or(false) {
                return ("jsonl".into(), "content", 0.9);
            }
            return ("json".into(), "content", 0.95);
        }
    }
    if trimmed.starts_with('<') {
        return (
            if trimmed.to_ascii_lowercase().contains("<html") || trimmed.to_ascii_lowercase().starts_with("<!doctype html") { "html" } else { "xml" }.into(),
            "content",
            0.9,
        );
    }
    if let Some(e) = ext {
        let n = norm_format(e);
        let known = ["yaml", "toml", "ini", "csv", "tsv", "markdown", "text", "json5", "jsonl", "json", "html", "xml"];
        if known.contains(&n.as_str()) {
            // Sanity check that the content is plausibly text of that kind.
            if let Some(delim) = match n.as_str() {
                "csv" => Some(','),
                "tsv" => Some('\t'),
                _ => None,
            } {
                let first = text.lines().take(5).filter(|l| !l.trim().is_empty()).map(|l| l.matches(delim).count()).collect::<Vec<_>>();
                if first.len() >= 1 && first.iter().all(|c| *c >= 1 && *c == first[0]) {
                    return (n, "content", 0.85);
                }
            }
            return (n, "extension", 0.9);
        }
    }
    // Heuristics for ambiguous text without extension
    let lines: Vec<&str> = text.lines().take(20).collect();
    let non_empty: Vec<&str> = lines.iter().copied().filter(|l| !l.trim().is_empty()).collect();
    if non_empty.is_empty() {
        return ("text".into(), "content", 0.5);
    }
    let md_markers = non_empty.iter().filter(|l| {
        let t = l.trim_start();
        t.starts_with("# ") || t.starts_with("## ") || t.starts_with("- ") || t.starts_with("* ") || t.starts_with("```") || t.starts_with("> ")
    }).count();
    if md_markers >= 1 && md_markers * 2 >= non_empty.len() {
        return ("markdown".into(), "content", 0.75);
    }
    let csv_cols: Vec<usize> = non_empty.iter().take(5).map(|l| l.matches(',').count()).collect();
    if csv_cols.len() >= 2 && csv_cols[0] >= 1 && csv_cols.iter().all(|c| *c == csv_cols[0]) {
        return ("csv".into(), "content", 0.75);
    }
    let yaml_like = non_empty.iter().all(|l| {
        let t = l.trim();
        t.starts_with("#") || t.starts_with("- ") || t == "-" || t.starts_with("---") || t.contains(": ") || t.ends_with(':')
    });
    let has_colon = non_empty.iter().any(|l| l.contains(": "));
    let toml_like = non_empty.iter().all(|l| {
        let t = l.trim();
        t.starts_with('#') || (t.starts_with('[') && t.ends_with(']')) || t.contains(" = ")
    });
    let has_eq = non_empty.iter().any(|l| l.contains(" = "));
    if toml_like && has_eq && !has_colon {
        return ("toml".into(), "content", 0.7);
    }
    if yaml_like && has_colon {
        return ("yaml".into(), "content", 0.7);
    }
    ("text".into(), "content", 0.6)
}

// ---------------------------------------------------------------------------
// Structured parse / emit
// ---------------------------------------------------------------------------

struct ConvOpts {
    pretty: bool,
    delimiter: Option<char>,
    header: bool,
    infer_types: bool,
    root: String,
    sheet: Option<String>,
    title: Option<String>,
}

impl ConvOpts {
    fn from_args(args: &Value) -> Self {
        let delimiter = opt_str(args, "delimiter").and_then(|d| d.chars().next());
        ConvOpts {
            pretty: opt_bool(args, "pretty", true),
            delimiter,
            header: opt_bool(args, "header", true),
            infer_types: opt_bool(args, "infer_types", true),
            root: opt_str(args, "root").unwrap_or("root").to_string(),
            sheet: args.get("sheet").map(|v| match v {
                Value::Str(s) => s.clone(),
                other => other.to_json(),
            }),
            title: opt_str(args, "title").map(|s| s.to_string()),
        }
    }
}

fn parse_error(format: &str, msg: impl std::fmt::Display) -> ToolError {
    ToolError::parse(format!("invalid {} input: {}", format, msg)).with_hint("check the input or pass from='<format>' to override detection")
}

fn parse_structured(format: &str, data: &[u8], o: &ConvOpts) -> Option<Result<Value, ToolError>> {
    let text = || String::from_utf8_lossy(data).into_owned();
    match format {
        "json" => Some(hocos_core::json::parse(&text()).map_err(|e| parse_error("JSON", e))),
        "json5" => Some(hocos_codecs::json5::parse(&text()).map_err(|e| parse_error("JSON5", e))),
        "jsonl" => Some(hocos_core::json::parse_jsonl(&text()).map(Value::Arr).map_err(|(line, e)| parse_error("JSONL", format!("line {}: {}", line, e)))),
        "yaml" => Some(hocos_codecs::yaml::parse_all(&text()).map(|docs| {
            if docs.len() == 1 {
                docs.into_iter().next().unwrap_or(Value::Null)
            } else {
                Value::Arr(docs)
            }
        }).map_err(|e| parse_error("YAML", e))),
        "toml" => Some(hocos_codecs::toml::parse(&text()).map_err(|e| parse_error("TOML", e))),
        "xml" => Some(hocos_codecs::xml::parse_to_value(&text()).map_err(|e| parse_error("XML", e))),
        "csv" | "tsv" => {
            let delim = o.delimiter.unwrap_or(if format == "tsv" { '\t' } else { ',' });
            if delim as u32 > 127 {
                return Some(Err(ToolError::invalid_param("delimiter", "delimiter must be a single ASCII character")));
            }
            Some(csv_ini::parse_to_value(&text(), delim as u8, o.header, o.infer_types).map_err(|e| parse_error(format, e)))
        }
        "ini" => Some(csv_ini::ini_parse(&text()).map_err(|e| parse_error("INI", e))),
        _ => None,
    }
}

fn emit_structured(format: &str, v: &Value, o: &ConvOpts) -> Option<Result<String, ToolError>> {
    let delimiter = o.delimiter.unwrap_or(if format == "tsv" { '\t' } else { ',' });
    let r = match format {
        "json" => Ok(if o.pretty { v.to_json_pretty() } else { v.to_json() }),
        "jsonl" => match v {
            Value::Arr(items) => {
                let mut s = String::new();
                for item in items {
                    s.push_str(&item.to_json());
                    s.push('\n');
                }
                Ok(s)
            }
            other => Ok(format!("{}\n", other.to_json())),
        },
        "yaml" => Ok(hocos_codecs::yaml::to_yaml(v)),
        "toml" => hocos_codecs::toml::to_toml(v).map_err(|e| ToolError::invalid(format!("cannot represent this data as TOML: {}", e)).with_hint("TOML needs a top-level object and cannot store null values")),
        "xml" => Ok(if o.pretty { hocos_codecs::xml::value_to_xml(v, &o.root, true) } else { hocos_codecs::xml::value_to_xml(v, &o.root, false) }),
        "csv" | "tsv" => {
            if delimiter as u32 > 127 {
                Err(ToolError::invalid_param("delimiter", "delimiter must be a single ASCII character"))
            } else {
                csv_ini::write_value(v, delimiter as u8, false).map_err(|e| ToolError::invalid(format!("cannot convert to {}: {}", format, e)))
            }
        }
        "ini" => hocos_codecs::csv_ini::ini_write(v).map_err(|e| ToolError::invalid(format!("cannot convert to INI: {}", e))),
        _ => return None,
    };
    Some(r)
}

/// Convert parsed JSON data to an Office/text document format.
fn value_to_text_doc(to: &str, v: &Value, _o: &ConvOpts) -> Result<String, ToolError> {
    match to {
        "markdown" => Ok(match v {
            Value::Arr(items) if items.iter().all(|i| i.as_obj().is_some()) => {
                // Render an array of objects as a Markdown table.
                let mut headers: Vec<String> = Vec::new();
                for it in items {
                    if let Some(pairs) = it.as_obj() {
                        for (k, _) in pairs {
                            if !headers.contains(k) {
                                headers.push(k.clone());
                            }
                        }
                    }
                }
                let mut out = String::new();
                out.push_str("| ");
                out.push_str(&headers.join(" | "));
                out.push_str(" |\n| ");
                out.push_str(&headers.iter().map(|_| "---").collect::<Vec<_>>().join(" | "));
                out.push_str(" |\n");
                for it in items {
                    let cells: Vec<String> = headers.iter().map(|h| cell_str(it.get(h).unwrap_or(&Value::Null)).replace('|', "\\|")).collect();
                    out.push_str("| ");
                    out.push_str(&cells.join(" | "));
                    out.push_str(" |\n");
                }
                out
            }
            other => format!("```json\n{}\n```\n", other.to_json_pretty()),
        }),
        "text" => Ok(match v {
            Value::Str(s) => s.clone(),
            other => other.to_json_pretty(),
        }),
        "html" => Ok(match v {
            Value::Arr(items) if items.iter().all(|i| i.as_obj().is_some()) => {
                let mut out = String::from("<table>\n");
                let headers: Vec<String> = items.first().and_then(|i| i.as_obj()).map(|p| p.iter().map(|(k, _)| k.clone()).collect()).unwrap_or_default();
                out.push_str("<thead><tr>");
                for h in &headers {
                    out.push_str(&format!("<th>{}</th>", hocos_codecs::html::escape_text(h)));
                }
                out.push_str("</tr></thead>\n<tbody>\n");
                for it in items {
                    out.push_str("<tr>");
                    for h in &headers {
                        out.push_str(&format!("<td>{}</td>", hocos_codecs::html::escape_text(&cell_str(it.get(h).unwrap_or(&Value::Null)))));
                    }
                    out.push_str("</tr>\n");
                }
                out.push_str("</tbody>\n</table>\n");
                out
            }
            other => format!("<pre>{}</pre>\n", hocos_codecs::html::escape_text(&other.to_json_pretty())),
        }),
        other => Err(ToolError::unsupported(format!("cannot convert structured data to '{}'", other))),
    }
}

pub(crate) fn cell_str(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Num(n) => n.to_string(),
        other => other.to_json(),
    }
}

fn docx_blocks_markdown(v: &Value) -> String {
    let mut out = String::new();
    if let Some(blocks) = v.get_arr("blocks") {
        for b in blocks {
            match b.get_str("type") {
                Some("heading") => {
                    let level = b.get_i64("level").unwrap_or(1).clamp(1, 6) as usize;
                    out.push_str(&"#".repeat(level));
                    out.push(' ');
                    out.push_str(b.get_str("text").unwrap_or(""));
                    out.push_str("\n\n");
                }
                Some("table") => {
                    if let Some(rows) = b.get_arr("rows") {
                        for (ri, row) in rows.iter().enumerate() {
                            let cells: Vec<String> = row.as_arr().map(|a| a.iter().map(cell_str).collect()).unwrap_or_default();
                            out.push_str("| ");
                            out.push_str(&cells.join(" | "));
                            out.push_str(" |\n");
                            if ri == 0 {
                                out.push_str("| ");
                                out.push_str(&cells.iter().map(|_| "---").collect::<Vec<_>>().join(" | "));
                                out.push_str(" |\n");
                            }
                        }
                        out.push('\n');
                    }
                }
                _ => {
                    out.push_str(b.get_str("text").unwrap_or(""));
                    out.push_str("\n\n");
                }
            }
        }
    } else {
        for p in v.get_arr("paragraphs").map(|a| a.as_slice()).unwrap_or(&[]) {
            out.push_str(&cell_str(p));
            out.push_str("\n\n");
        }
    }
    out.trim_end().to_string() + "\n"
}

fn docx_blocks_html(v: &Value) -> String {
    let mut out = String::new();
    let esc = hocos_codecs::html::escape_text;
    if let Some(blocks) = v.get_arr("blocks") {
        for b in blocks {
            match b.get_str("type") {
                Some("heading") => {
                    let level = b.get_i64("level").unwrap_or(1).clamp(1, 6);
                    out.push_str(&format!("<h{0}>{1}</h{0}>\n", level, esc(b.get_str("text").unwrap_or(""))));
                }
                Some("table") => {
                    out.push_str("<table>\n");
                    if let Some(rows) = b.get_arr("rows") {
                        for (ri, row) in rows.iter().enumerate() {
                            out.push_str("<tr>");
                            for cell in row.as_arr().map(|a| a.as_slice()).unwrap_or(&[]) {
                                let tag = if ri == 0 { "th" } else { "td" };
                                out.push_str(&format!("<{0}>{1}</{0}>", tag, esc(&cell_str(cell))));
                            }
                            out.push_str("</tr>\n");
                        }
                    }
                    out.push_str("</table>\n");
                }
                _ => out.push_str(&format!("<p>{}</p>\n", esc(b.get_str("text").unwrap_or("")))),
            }
        }
    } else {
        for p in v.get_arr("paragraphs").map(|a| a.as_slice()).unwrap_or(&[]) {
            out.push_str(&format!("<p>{}</p>\n", esc(&cell_str(p))));
        }
    }
    out
}

#[derive(Debug)]
pub enum ConvertOut {
    Text(String),
    Binary(Vec<u8>),
}

const STRUCTURED: &[&str] = &["json", "json5", "jsonl", "yaml", "toml", "xml", "csv", "tsv", "ini"];
const IMAGES: &[&str] = &["png", "bmp", "ppm"];

/// Core in-memory conversion. `from` and `to` are normalized format names.
pub fn convert_bytes(from: &str, to: &str, data: &[u8], args: &Value) -> Result<ConvertOut, ToolError> {
    if from == to {
        // No-op conversions still validate text formats lightly.
        if STRUCTURED.contains(&from) {
            let o = ConvOpts::from_args(args);
            if let Some(r) = parse_structured(from, data, &o) {
                r?;
            }
        }
        return Ok(match from {
            "png" | "bmp" | "ppm" | "wav" | "pdf" | "docx" | "xlsx" | "pptx" => ConvertOut::Binary(data.to_vec()),
            _ => ConvertOut::Text(String::from_utf8_lossy(data).into_owned()),
        });
    }
    let o = ConvOpts::from_args(args);
    let text_in = || String::from_utf8_lossy(data).into_owned();

    // --- Images ---
    if IMAGES.contains(&from) {
        let (img, _) = hocos_codecs::image::decode(data).map_err(|e| ToolError::parse(format!("invalid {} image: {}", from, e)))?;
        if let Some(tf) = hocos_codecs::image::ImageFormat::from_name(to) {
            return Ok(ConvertOut::Binary(hocos_codecs::image::encode(&img, tf).map_err(ToolError::invalid)?));
        }
        return Err(ToolError::unsupported(format!("converting {} to {} is not available natively", from, to))
            .with_hint("native image targets: png, bmp, ppm. For jpeg/webp/avif use image.convert_ffmpeg with --allow-exec"));
    }
    if IMAGES.contains(&to) {
        return Err(ToolError::unsupported(format!("converting {} to {} is not supported", from, to))
            .with_hint("image targets are produced from png, bmp or ppm inputs"));
    }
    // --- WAV passthrough / audio ---
    if from == "wav" {
        return Err(ToolError::unsupported(format!("converting audio from WAV to {} is not available natively", to))
            .with_hint("use audio.wav_convert for WAV encodings (8/16/24/32-bit) or audio.convert (ffmpeg) with --allow-exec for mp3/flac/ogg"));
    }
    // --- Documents (non-structured sources) ---
    match from {
        "markdown" => {
            let src = text_in();
            return match to {
                "html" => Ok(ConvertOut::Text(hocos_codecs::markdown::to_html(&src))),
                "text" => Ok(ConvertOut::Text(hocos_codecs::markdown::to_plain(&src))),
                "markdown" => Ok(ConvertOut::Text(hocos_codecs::markdown::cleanup(&src))),
                "pdf" => {
                    let plain = hocos_codecs::markdown::to_plain(&src);
                    let pdf = hocos_codecs::pdf::create_pdf(&plain, &hocos_codecs::pdf::PdfOptions { title: o.title.clone(), ..Default::default() });
                    Ok(ConvertOut::Binary(pdf))
                }
                "docx" => {
                    let blocks = markdown_to_docx_blocks(&src);
                    Ok(ConvertOut::Binary(hocos_codecs::office::docx_create(&blocks, o.title.as_deref()).map_err(ToolError::invalid)?))
                }
                t if STRUCTURED.contains(&t) => {
                    // Markdown -> structured is not defined.
                    Err(ToolError::unsupported(format!("cannot convert markdown to {}", t)).with_hint("supported targets from markdown: html, text, pdf, docx"))
                }
                other => Err(ToolError::unsupported(format!("cannot convert markdown to '{}'", other))),
            };
        }
        "html" => {
            let src = text_in();
            let root = hocos_codecs::html::parse(&src);
            return match to {
                "markdown" => Ok(ConvertOut::Text(hocos_codecs::html::to_markdown(&root))),
                "text" => Ok(ConvertOut::Text(hocos_codecs::html::to_plain_text(&root))),
                "html" => Ok(ConvertOut::Text(hocos_codecs::html::serialize(&root))),
                "pdf" => {
                    let plain = hocos_codecs::html::to_plain_text(&root);
                    Ok(ConvertOut::Binary(hocos_codecs::pdf::create_pdf(&plain, &hocos_codecs::pdf::PdfOptions { title: o.title.clone(), ..Default::default() })))
                }
                other => Err(ToolError::unsupported(format!("cannot convert HTML directly to '{}'", other)).with_hint("convert HTML to markdown or text first")),
            };
        }
        "text" => {
            let src = text_in();
            return match to {
                "markdown" => Ok(ConvertOut::Text(hocos_codecs::markdown::cleanup(&src))),
                "html" => Ok(ConvertOut::Text(format!("<pre>{}</pre>\n", hocos_codecs::html::escape_text(&src)))),
                "pdf" => Ok(ConvertOut::Binary(hocos_codecs::pdf::create_pdf(&src, &hocos_codecs::pdf::PdfOptions { title: o.title.clone(), ..Default::default() }))),
                "docx" => {
                    let blocks: Vec<(u8, String)> = src.lines().map(|l| (0u8, l.to_string())).collect();
                    let blocks = if blocks.is_empty() { vec![(0u8, String::new())] } else { blocks };
                    Ok(ConvertOut::Binary(hocos_codecs::office::docx_create(&blocks, o.title.as_deref()).map_err(ToolError::invalid)?))
                }
                other => Err(ToolError::unsupported(format!("cannot convert plain text to '{}'", other))
                    .with_hint("supported targets from text: markdown, html, pdf, docx")),
            };
        }
        "pdf" => {
            let doc = hocos_codecs::pdf::read_pdf(data, 64 * 1024 * 1024).map_err(|e| ToolError::parse(format!("invalid PDF: {}", e)))?;
            return match to {
                "text" => Ok(ConvertOut::Text(doc.text)),
                "markdown" => Ok(ConvertOut::Text(doc.text)),
                "html" => Ok(ConvertOut::Text(format!("<pre>{}</pre>\n", hocos_codecs::html::escape_text(&doc.text)))),
                other => Err(ToolError::unsupported(format!("cannot convert PDF to '{}'", other)).with_hint("PDF can be converted to text, markdown or html")),
            };
        }
        "docx" => {
            let v = hocos_codecs::office::docx_read(data, 128 * 1024 * 1024).map_err(|e| ToolError::parse(format!("invalid DOCX: {}", e)))?;
            return match to {
                "text" => {
                    let paras: Vec<String> = v.get_arr("paragraphs").map(|a| a.iter().map(cell_str).collect()).unwrap_or_default();
                    Ok(ConvertOut::Text(paras.join("\n\n") + if paras.is_empty() { "" } else { "\n" }))
                }
                "markdown" => Ok(ConvertOut::Text(docx_blocks_markdown(&v))),
                "html" => Ok(ConvertOut::Text(docx_blocks_html(&v))),
                "pdf" => {
                    let md = docx_blocks_markdown(&v);
                    let plain = hocos_codecs::markdown::to_plain(&md);
                    Ok(ConvertOut::Binary(hocos_codecs::pdf::create_pdf(&plain, &hocos_codecs::pdf::PdfOptions { title: o.title.clone(), ..Default::default() })))
                }
                "json" => Ok(ConvertOut::Text(if o.pretty { v.to_json_pretty() } else { v.to_json() })),
                other => Err(ToolError::unsupported(format!("cannot convert DOCX to '{}'", other)).with_hint("DOCX targets: text, markdown, html, pdf, json")),
            };
        }
        "xlsx" => {
            let wb = hocos_codecs::office::xlsx_read(data, 128 * 1024 * 1024).map_err(|e| ToolError::parse(format!("invalid XLSX: {}", e)))?;
            let sheets = wb.get_arr("sheets").cloned().unwrap_or_default();
            let selected = select_sheet(&sheets, o.sheet.as_deref())?;
            return match to {
                "csv" | "tsv" => {
                    let delim = o.delimiter.unwrap_or(if to == "tsv" { '\t' } else { ',' });
                    let rows = sheet_to_string_rows(selected)?;
                    let text = hocos_codecs::csv_ini::write_rows(&rows, delim as u8, false);
                    Ok(ConvertOut::Text(text))
                }
                "json" => {
                    let rows = selected.get_arr("rows").cloned().unwrap_or_default();
                    let value = if o.header {
                        rows_to_objects(&rows)
                    } else {
                        Value::Arr(rows)
                    };
                    Ok(ConvertOut::Text(if o.pretty { value.to_json_pretty() } else { value.to_json() }))
                }
                "markdown" => {
                    let rows = sheet_to_string_rows(selected)?;
                    let mut out = String::new();
                    for (i, row) in rows.iter().enumerate() {
                        let cells: Vec<String> = row.iter().map(|c| c.replace('|', "\\|")).collect();
                        out.push_str("| ");
                        out.push_str(&cells.join(" | "));
                        out.push_str(" |\n");
                        if i == 0 {
                            out.push_str("| ");
                            out.push_str(&cells.iter().map(|_| "---").collect::<Vec<_>>().join(" | "));
                            out.push_str(" |\n");
                        }
                    }
                    Ok(ConvertOut::Text(out))
                }
                "text" => {
                    let rows = sheet_to_string_rows(selected)?;
                    let mut out = String::new();
                    for row in rows {
                        out.push_str(&row.join("\t"));
                        out.push('\n');
                    }
                    Ok(ConvertOut::Text(out))
                }
                other => Err(ToolError::unsupported(format!("cannot convert XLSX to '{}'", other)).with_hint("XLSX targets: csv, tsv, json, markdown, text")),
            };
        }
        "pptx" => {
            let v = hocos_codecs::office::pptx_read(data, 128 * 1024 * 1024).map_err(|e| ToolError::parse(format!("invalid PPTX: {}", e)))?;
            return match to {
                "text" => {
                    let slides = v.get_arr("slides").cloned().unwrap_or_default();
                    let mut out = String::new();
                    for s in slides {
                        out.push_str(&format!("--- Slide {} ---\n{}\n\n", s.get_i64("index").unwrap_or(0), s.get_str("text").unwrap_or("")));
                    }
                    Ok(ConvertOut::Text(out))
                }
                "markdown" => {
                    let slides = v.get_arr("slides").cloned().unwrap_or_default();
                    let mut out = String::new();
                    for s in slides {
                        out.push_str(&format!("## Slide {}\n\n{}\n\n", s.get_i64("index").unwrap_or(0), s.get_str("text").unwrap_or("")));
                    }
                    Ok(ConvertOut::Text(out))
                }
                "json" => Ok(ConvertOut::Text(if o.pretty { v.to_json_pretty() } else { v.to_json() })),
                other => Err(ToolError::unsupported(format!("cannot convert PPTX to '{}'", other)).with_hint("PPTX targets: text, markdown, json")),
            };
        }
        _ => {}
    }
    // --- Structured family ---
    if STRUCTURED.contains(&from) {
        let parsed = match parse_structured(from, data, &o) {
            Some(r) => r?,
            None => return Err(ToolError::unsupported(format!("conversion from '{}' is not supported", from))),
        };
        if let Some(r) = emit_structured(to, &parsed, &o) {
            return r.map(ConvertOut::Text);
        }
        // Structured -> document / image families
        match to {
            "markdown" | "html" | "text" => value_to_text_doc(to, &parsed, &o).map(ConvertOut::Text),
            "pdf" => {
                let plain = match &parsed {
                    Value::Str(s) => s.clone(),
                    other => other.to_json_pretty(),
                };
                let pdf = hocos_codecs::pdf::create_pdf(&plain, &hocos_codecs::pdf::PdfOptions { title: o.title.clone(), ..Default::default() });
                Ok(ConvertOut::Binary(pdf))
            }
            "docx" => {
                let md = value_to_text_doc("markdown", &parsed, &o)?;
                let blocks = markdown_to_docx_blocks(&md);
                Ok(ConvertOut::Binary(hocos_codecs::office::docx_create(&blocks, o.title.as_deref()).map_err(ToolError::invalid)?))
            }
            "jsonp" => Ok(ConvertOut::Text(parsed.to_json_pretty())),
            other => Err(ToolError::unsupported(format!("cannot convert {} to '{}'", from, other))
                .with_hint("structured targets: json, jsonl, yaml, toml, xml, csv, tsv, ini, markdown, html, text, pdf, docx")),
        }
    } else {
        Err(ToolError::unsupported(format!("unsupported source format '{}'", from))
            .with_hint("supported sources: json, json5, jsonl, yaml, toml, xml, csv, tsv, ini, markdown, html, text, pdf, docx, xlsx, pptx, png, bmp, ppm"))
    }
}

fn select_sheet<'a>(sheets: &'a [Value], wanted: Option<&str>) -> Result<&'a Value, ToolError> {
    if sheets.is_empty() {
        return Err(ToolError::invalid("workbook contains no sheets"));
    }
    match wanted {
        None => Ok(&sheets[0]),
        Some(w) => {
            if let Ok(idx) = w.parse::<usize>() {
                return sheets.get(idx).ok_or_else(|| ToolError::invalid_param("sheet", format!("sheet index {} out of range ({} sheets)", idx, sheets.len())));
            }
            sheets.iter().find(|s| s.get_str("name") == Some(w)).ok_or_else(|| {
                let names: Vec<String> = sheets.iter().filter_map(|s| s.get_str("name").map(|n| n.to_string())).collect();
                ToolError::invalid_param("sheet", format!("sheet '{}' not found", w)).with_hint(format!("available sheets: {}", names.join(", ")))
            })
        }
    }
}

fn sheet_to_string_rows(sheet: &Value) -> Result<Vec<Vec<String>>, ToolError> {
    let rows = sheet.get_arr("rows").ok_or_else(|| ToolError::invalid("invalid sheet data"))?;
    Ok(rows
        .iter()
        .map(|r| r.as_arr().map(|cells| cells.iter().map(cell_str).collect()).unwrap_or_default())
        .collect())
}

fn rows_to_objects(rows: &[Value]) -> Value {
    if rows.is_empty() {
        return Value::Arr(Vec::new());
    }
    let headers: Vec<String> = rows[0]
        .as_arr()
        .map(|a| a.iter().enumerate().map(|(i, h)| {
            let s = cell_str(h);
            if s.trim().is_empty() {
                format!("column_{}", i + 1)
            } else {
                s
            }
        }).collect())
        .unwrap_or_default();
    let mut out = Vec::new();
    for row in &rows[1..] {
        let cells = row.as_arr().cloned().unwrap_or_default();
        let mut pairs = Vec::with_capacity(headers.len());
        for (i, h) in headers.iter().enumerate() {
            pairs.push((h.clone(), cells.get(i).cloned().unwrap_or(Value::Null)));
        }
        out.push(Value::Obj(pairs));
    }
    Value::Arr(out)
}

/// Convert Markdown blocks into DOCX paragraph blocks (level 0 = paragraph).
fn markdown_to_docx_blocks(md: &str) -> Vec<(u8, String)> {
    use hocos_codecs::markdown::{Block, Inline};
    fn inline_text(inlines: &[Inline]) -> String {
        hocos_codecs::markdown::plain_inlines(inlines)
    }
    let mut out = Vec::new();
    fn blocks_into(blocks: &[Block], out: &mut Vec<(u8, String)>) {
        for b in blocks {
            match b {
                Block::Heading { level, inlines } => out.push((*level, inline_text(inlines))),
                Block::Paragraph(inlines) => out.push((0, inline_text(inlines))),
                Block::Code { text, .. } => {
                    for line in text.lines() {
                        out.push((0, line.to_string()));
                    }
                }
                Block::BlockQuote(inner) => blocks_into(inner, out),
                Block::List { items, ordered, .. } => {
                    for (i, item) in items.iter().enumerate() {
                        let prefix = if *ordered { format!("{}. ", i + 1) } else { "- ".to_string() };
                        let mut sub = Vec::new();
                        blocks_into(item, &mut sub);
                        if let Some((_, first)) = sub.first_mut() {
                            *first = format!("{}{}", prefix, first);
                        }
                        out.extend(sub);
                    }
                }
                Block::Table { header, rows } => {
                    let h: Vec<String> = header.iter().map(|c| inline_text(c)).collect();
                    out.push((0, h.join(" | ")));
                    for r in rows {
                        let cells: Vec<String> = r.iter().map(|c| inline_text(c)).collect();
                        out.push((0, cells.join(" | ")));
                    }
                }
                Block::Hr => out.push((0, "---".to_string())),
            }
        }
    }
    blocks_into(&hocos_codecs::markdown::parse_blocks(md), &mut out);
    if out.is_empty() {
        out.push((0, String::new()));
    }
    out
}

// ---------------------------------------------------------------------------
// Tool handlers
// ---------------------------------------------------------------------------

/// Detect the source format for a convert-style argument set.
pub fn resolve_from(ctx: &mut Ctx, args: &Value) -> Result<(String, Vec<u8>, String), ToolError> {
    let explicit = opt_str(args, "from").map(norm_format);
    let data = input_bytes(ctx, args)?;
    let ext = args
        .get("input_path")
        .and_then(|v| v.as_str())
        .and_then(ext_without_dot);
    if let Some(f) = explicit {
        if f == "auto" || f.is_empty() {
            let (sniffed, _, _) = sniff_format(&data, ext.as_deref());
            return Ok((sniffed, data, "auto".into()));
        }
        return Ok((f, data, "param".into()));
    }
    if !matches!(args.get("input"), Some(Value::Str(_))) && args.get("input").map(|v| !v.is_null()).unwrap_or(false) {
        return Ok(("json".to_string(), data, "json_value".into()));
    }
    let (sniffed, by, _) = sniff_format(&data, ext.as_deref());
    Ok((sniffed, data, by.to_string()))
}

fn resolve_to(args: &Value) -> Result<String, ToolError> {
    if let Some(t) = opt_str(args, "to") {
        if !t.is_empty() {
            return Ok(norm_format(t));
        }
    }
    if let Some(p) = args.get("output_path").and_then(|v| v.as_str()) {
        if let Some(ext) = ext_without_dot(p) {
            return Ok(norm_format(&ext));
        }
    }
    Err(ToolError::invalid_param("to", "target format not specified and could not be inferred")
        .with_hint("pass to='yaml', 'json', 'csv', 'markdown', 'html', 'pdf', 'docx', 'png', ... or an output_path with an extension"))
}

fn convert_handler(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (from, data, _by) = resolve_from(ctx, args)?;
    let to = resolve_to(args)?;
    let out = convert_bytes(&from, &to, &data, args)?;
    match out {
        ConvertOut::Text(text) => finish_text(ctx, args, &text, vec![("from", Value::from(from.as_str())), ("to", Value::from(to.as_str()))]),
        ConvertOut::Binary(bytes) => {
            let mut v = finish_bytes(ctx, args, &bytes)?;
            v.set("from", Value::from(from.as_str()));
            v.set("to", Value::from(to.as_str()));
            Ok(v)
        }
    }
}

fn t_detect(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    if args.get("path").and_then(|v| v.as_str()).is_some() {
        let p = req_str(args, "path")?;
        let resolved = ctx.resolve_read(p)?;
        let bytes = ctx.read_bytes(&resolved)?;
        let ext = resolved.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
        let (format, by, conf) = sniff_format(&bytes, ext.as_deref());
        let kind = crate::files::detect_type(&bytes[..bytes.len().min(64 * 1024)], ext.as_deref());
        return Ok(obj(vec![
            ("format", Value::from(format)),
            ("mime", Value::from(kind.1)),
            ("category", Value::from(kind.2)),
            ("detected_by", Value::from(by)),
            ("confidence", Value::from(conf)),
            ("size", Value::from(bytes.len())),
        ]));
    }
    let data = if let Some(b64) = args.get("input_base64").and_then(|v| v.as_str()) {
        hocos_codecs::encode::base64_decode(b64).map_err(|e| ToolError::invalid_param("input_base64", e))?
    } else if let Some(s) = args.get("input").and_then(|v| v.as_str()) {
        s.as_bytes().to_vec()
    } else {
        return Err(ToolError::invalid_param("input", "provide path, input_base64 or input"));
    };
    let (format, by, conf) = sniff_format(&data, None);
    let kind = crate::files::detect_type(&data[..data.len().min(64 * 1024)], None);
    Ok(obj(vec![
        ("format", Value::from(format)),
        ("mime", Value::from(kind.1)),
        ("category", Value::from(kind.2)),
        ("detected_by", Value::from(by)),
        ("confidence", Value::from(conf)),
        ("size", Value::from(data.len())),
    ]))
}

fn t_validate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let explicit = opt_str(args, "format").map(norm_format);
    let data = input_bytes(ctx, args)?;
    let ext = args.get("input_path").and_then(|v| v.as_str()).and_then(ext_without_dot);
    let format = match explicit {
        Some(f) if f != "auto" && !f.is_empty() => f,
        _ => sniff_format(&data, ext.as_deref()).0,
    };
    let o = ConvOpts::from_args(args);
    let result: Result<(), String> = match format.as_str() {
        "json" => hocos_core::json::parse(&String::from_utf8_lossy(&data)).map(|_| ()).map_err(|e| e.to_string()),
        "json5" => hocos_codecs::json5::parse(&String::from_utf8_lossy(&data)).map(|_| ()),
        "jsonl" => hocos_core::json::parse_jsonl(&String::from_utf8_lossy(&data)).map(|_| ()).map_err(|(l, e)| format!("line {}: {}", l, e)),
        "yaml" => hocos_codecs::yaml::parse_all(&String::from_utf8_lossy(&data)).map(|_| ()),
        "toml" => hocos_codecs::toml::parse(&String::from_utf8_lossy(&data)).map(|_| ()),
        "xml" => hocos_codecs::xml::parse(&String::from_utf8_lossy(&data)).map(|_| ()),
        "csv" | "tsv" => {
            let delim = o.delimiter.unwrap_or(if format == "tsv" { '\t' } else { ',' });
            hocos_codecs::csv_ini::parse_rows(&String::from_utf8_lossy(&data), delim as u8).map(|_| ())
        }
        "ini" => hocos_codecs::csv_ini::ini_parse(&String::from_utf8_lossy(&data)).map(|_| ()),
        "png" => hocos_codecs::image::decode_png(&data).map(|_| ()),
        "bmp" => hocos_codecs::image::decode_bmp(&data).map(|_| ()),
        "ppm" => hocos_codecs::image::decode_ppm(&data).map(|_| ()),
        "wav" => hocos_codecs::wav::decode_wav(&data).map(|_| ()),
        "pdf" => hocos_codecs::pdf::read_pdf(&data, 64 * 1024 * 1024).map(|_| ()),
        "docx" => hocos_codecs::office::docx_read(&data, 128 * 1024 * 1024).map(|_| ()),
        "xlsx" => hocos_codecs::office::xlsx_read(&data, 128 * 1024 * 1024).map(|_| ()),
        "pptx" => hocos_codecs::office::pptx_read(&data, 128 * 1024 * 1024).map(|_| ()),
        "zip" => archive::ZipArchive::read(data.clone()).map(|_| ()),
        "html" | "markdown" | "text" => Ok(()),
        other => {
            return Ok(obj(vec![
                ("valid", Value::Bool(false)),
                ("format", Value::from(other)),
                ("error", Value::from(format!("unsupported format '{}'", other))),
            ]))
        }
    };
    let mut pairs = vec![("valid", Value::Bool(result.is_ok())), ("format", Value::from(format.as_str())), ("bytes", Value::from(data.len()))];
    if let Err(e) = result {
        pairs.push(("error", Value::from(e)));
    }
    Ok(obj(pairs))
}

fn t_batch(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let jobs = req_arr(args, "jobs")?;
    if jobs.len() > ctx.policy.max_steps * 16 {
        return Err(ToolError::limit("too many batch conversion jobs"));
    }
    let mut results = Vec::new();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    for (i, job) in jobs.iter().enumerate() {
        ctx.check_cancel()?;
        if !matches!(job, Value::Obj(_)) {
            return Err(ToolError::invalid_param("jobs", format!("job {} must be an object", i)));
        }
        let mut jargs = job.clone();
        // Inherit shared options from the outer call.
        for key in ["pretty", "header", "infer_types", "delimiter", "root", "title"] {
            if jargs.get(key).is_none() {
                if let Some(v) = args.get(key) {
                    jargs.set(key, v.clone());
                }
            }
        }
        let res = (|| -> Result<Value, ToolError> {
            let (from, data, _) = resolve_from(ctx, &jargs)?;
            let to = resolve_to(&jargs)?;
            let out = convert_bytes(&from, &to, &data, &jargs)?;
            match out {
                ConvertOut::Text(text) => {
                    let mut v = finish_text(ctx, &jargs, &text, vec![("from", Value::from(from.as_str())), ("to", Value::from(to.as_str()))])?;
                    v.set("input_path", jargs.get("input_path").cloned().unwrap_or(Value::Null));
                    v.set("output_path", jargs.get("output_path").cloned().unwrap_or(Value::Null));
                    Ok(v)
                }
                ConvertOut::Binary(bytes) => {
                    let mut v = finish_bytes(ctx, &jargs, &bytes)?;
                    v.set("from", Value::from(from.as_str()));
                    v.set("to", Value::from(to.as_str()));
                    v.set("input_path", jargs.get("input_path").cloned().unwrap_or(Value::Null));
                    v.set("output_path", jargs.get("output_path").cloned().unwrap_or(Value::Null));
                    Ok(v)
                }
            }
        })();
        match res {
            Ok(v) => {
                succeeded += 1;
                results.push(obj(vec![("index", Value::from(i)), ("ok", Value::Bool(true)), ("result", v)]));
            }
            Err(e) => {
                failed += 1;
                results.push(obj(vec![("index", Value::from(i)), ("ok", Value::Bool(false)), ("error", e.to_value())]));
                if !opt_bool(args, "continue_on_error", true) {
                    break;
                }
            }
        }
    }
    Ok(obj(vec![
        ("ok", Value::Bool(failed == 0)),
        ("count", Value::from(results.len())),
        ("succeeded", Value::from(succeeded)),
        ("failed", Value::from(failed)),
        ("results", Value::Arr(results)),
    ]))
}

fn t_compare(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a_arg = req_str(args, "path_a")?;
    let b_arg = req_str(args, "path_b")?;
    let a_path = ctx.resolve_read(a_arg)?;
    let b_path = ctx.resolve_read(b_arg)?;
    let a = ctx.read_bytes(&a_path)?;
    let b = ctx.read_bytes(&b_path)?;
    let fmt_override = opt_str(args, "format").map(norm_format);
    let fa = fmt_override.clone().unwrap_or_else(|| sniff_format(&a, ext_without_dot(a_arg).as_deref()).0);
    let fb = fmt_override.unwrap_or_else(|| sniff_format(&b, ext_without_dot(b_arg).as_deref()).0);
    let o = ConvOpts::from_args(args);
    let pa = parse_structured(&fa, &a, &o);
    let pb = parse_structured(&fb, &b, &o);
    if let (Some(Ok(va)), Some(Ok(vb))) = (pa, pb) {
        let diffs = cdiff::diff_values(&va, &vb, opt_usize(args, "max_differences", 200));
        let count = diffs.len();
        return Ok(obj(vec![
            ("mode", Value::from("structured")),
            ("format_a", Value::from(fa.as_str())),
            ("format_b", Value::from(fb.as_str())),
            ("equal", Value::Bool(va == vb)),
            ("difference_count", Value::from(count)),
            ("differences", Value::Arr(diffs)),
        ]));
    }
    let ta = String::from_utf8_lossy(&a).into_owned();
    let tb = String::from_utf8_lossy(&b).into_owned();
    let d = cdiff::diff_text(&ta, &tb, opt_usize(args, "context", 3));
    Ok(obj(vec![
        ("mode", Value::from("text")),
        ("format_a", Value::from(fa.as_str())),
        ("format_b", Value::from(fb.as_str())),
        ("equal", Value::Bool(d.unified.is_empty())),
        ("additions", Value::from(d.additions)),
        ("deletions", Value::from(d.deletions)),
        ("similarity", Value::from((d.similarity * 10000.0).round() / 10000.0)),
        ("unified", Value::from(d.unified)),
    ]))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("formats.convert", "formats", "Convert data between formats (JSON, YAML, TOML, XML, CSV, INI, JSONL, Markdown, HTML, PDF, DOCX, XLSX, PPTX, PNG, BMP, PPM and more)")
            .description("The universal converter. Input can be inline (`input`), a file (`input_path`) or base64 (`input_base64`). Source format is auto-detected from `from`, the file extension, magic bytes or content. Output goes to `output_path` or is returned as text (text formats) / base64 (binary formats).")
            .param(Param::any("input", "inline input (text, or a JSON object/array)").optional())
            .param(Param::string("input_path", "read input from this file").optional())
            .param(Param::string("input_base64", "base64-encoded input bytes").optional())
            .param(Param::string("from", "source format (auto-detected when omitted)").optional())
            .param(Param::string("to", "target format (inferred from output_path extension when omitted)").optional())
            .param(Param::string("output_path", "write the result to this file").optional())
            .param(Param::boolean("pretty", "pretty-print JSON/XML outputs").default(true))
            .param(Param::string("delimiter", "CSV/TSV delimiter").optional())
            .param(Param::boolean("header", "CSV/XLSX first row contains column names").default(true))
            .param(Param::boolean("infer_types", "CSV: convert numbers/booleans to JSON types").default(true))
            .param(Param::string("root", "root element name for XML output").default("root"))
            .param(Param::any("sheet", "XLSX sheet name or 0-based index").optional())
            .param(Param::string("title", "title metadata for PDF/DOCX output").optional())
            .permission(Permission::Read)
            .keywords(&["convert", "format", "transform", "json to yaml", "to csv", "to json", "to markdown", "to pdf", "to docx", "translate format"])
            .returns("{from, to, text|base64, bytes} or {from, to, output_path, bytes}")
            .example("{\"input\":\"{\\\"a\\\":1}\",\"to\":\"yaml\"}")
            .handler(convert_handler),
        Tool::new("formats.detect", "formats", "Detect the format of a file or data")
            .param(Param::string("path", "file to inspect").optional())
            .param(Param::string("input_base64", "base64 bytes to inspect").optional())
            .param(Param::any("input", "text to inspect").optional())
            .permission(Permission::Read)
            .keywords(&["detect", "format", "sniff", "what format", "identify"])
            .returns("{format, mime, category, detected_by, confidence, size}")
            .handler(t_detect),
        Tool::new("formats.validate", "formats", "Validate input against a format (JSON, YAML, TOML, XML, CSV, INI, images, PDF, Office, ZIP)")
            .param(Param::any("input", "inline input").optional())
            .param(Param::string("input_path", "file to validate").optional())
            .param(Param::string("input_base64", "base64 bytes to validate").optional())
            .param(Param::string("format", "format to validate against (auto-detected when omitted)").optional())
            .permission(Permission::Read)
            .keywords(&["validate", "check format", "lint", "is valid"])
            .returns("{valid, format, bytes, error?}")
            .handler(t_validate),
        Tool::new("formats.batch", "formats", "Convert many inputs in one call")
            .description("Each job is an object with input_path/input/input_base64, optional from/to/output_path. Output options (pretty, header, delimiter, ...) are inherited from this call.")
            .param(Param::array("jobs", "array of conversion jobs"))
            .param(Param::boolean("continue_on_error", "keep going after a failed job").default(true))
            .param(Param::boolean("pretty", "pretty-print outputs").default(true))
            .param(Param::boolean("header", "CSV header row present").default(true))
            .permission(Permission::Read)
            .permission(Permission::Write)
            .keywords(&["batch convert", "bulk convert", "convert many", "multiple files"])
            .returns("{ok, count, succeeded, failed, results}")
            .handler(t_batch),
        Tool::new("formats.compare", "formats", "Compare two files, structurally for data formats or as text otherwise")
            .param(Param::string("path_a", "first file"))
            .param(Param::string("path_b", "second file"))
            .param(Param::string("format", "force a structured format for both (default: auto-detect)").optional())
            .param(Param::integer("max_differences", "maximum structured differences to list").default(200).min(1.0).max(5000.0))
            .param(Param::integer("context", "context lines for text diffs").default(3).min(0.0).max(50.0))
            .permission(Permission::Read)
            .keywords(&["compare", "diff", "same", "equal", "compare files"])
            .returns("{mode, equal, differences|unified}")
            .handler(t_compare),
    ]
}
