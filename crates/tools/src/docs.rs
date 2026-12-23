//! Document processing tools: PDF, DOCX, XLSX, PPTX (pure Rust codecs).

use crate::common::*;
use hocos_codecs::{csv_ini, diff, office, pdf};
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::collections::BTreeMap;

fn max_decode_bytes(ctx: &Ctx) -> usize {
    ctx.policy.max_input_bytes.max(16 * 1024 * 1024).min(256 * 1024 * 1024) as usize
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn cell_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Str(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Num(n) => n.to_string(),
        other => other.to_json(),
    }
}

fn pdf_options_from_args(args: &Value) -> pdf::PdfOptions {
    let page = opt_str(args, "page_size").unwrap_or("a4").to_ascii_lowercase();
    let mut opts = if page == "letter" {
        pdf::PdfOptions::letter()
    } else {
        pdf::PdfOptions::a4()
    };
    if let Some(title) = opt_str(args, "title") {
        opts.title = Some(title.to_string());
    }
    if let Some(fs) = args.get("font_size").and_then(|v| v.as_f64()) {
        opts.font_size = fs.clamp(6.0, 48.0) as f32;
        opts.line_height = (opts.font_size * 1.35).max(opts.font_size + 2.0);
    }
    if let Some(rot) = args.get("rotate").and_then(|v| v.as_u64()) {
        opts.rotate = ((rot / 90) * 90 % 360) as u16;
    }
    if let Some(wm) = opt_str(args, "watermark") {
        if !wm.is_empty() {
            opts.watermark = Some(wm.to_string());
        }
    }
    if opt_bool(args, "page_numbers", false) {
        opts.page_numbers = true;
    }
    opts
}

fn pdf_info_value(doc: &pdf::PdfDocument) -> Value {
    obj(vec![
        ("title", doc.info.title.as_deref().map(Value::from).unwrap_or(Value::Null)),
        ("author", doc.info.author.as_deref().map(Value::from).unwrap_or(Value::Null)),
        ("producer", doc.info.producer.as_deref().map(Value::from).unwrap_or(Value::Null)),
        ("creator", doc.info.creator.as_deref().map(Value::from).unwrap_or(Value::Null)),
        ("creation_date", doc.info.creation_date.as_deref().map(Value::from).unwrap_or(Value::Null)),
        ("page_count", Value::from(doc.info.page_count)),
        ("extracted_streams", Value::from(doc.pages.len())),
        ("text_length", Value::from(doc.text.len())),
    ])
}

// ---------------------------------------------------------------------------
// PDF tools
// ---------------------------------------------------------------------------

fn t_pdf_info(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let doc = pdf::read_pdf(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    Ok(pdf_info_value(&doc))
}

fn t_pdf_extract_text(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let doc = pdf::read_pdf(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let include_pages = opt_bool(args, "pages", false);
    let mut extra = vec![
        ("page_count", Value::from(doc.info.page_count)),
        ("info", pdf_info_value(&doc)),
    ];
    if include_pages {
        extra.push(("pages", Value::Arr(doc.pages.iter().map(|p| Value::from(p.as_str())).collect())));
    }
    finish_text(ctx, args, &doc.text, extra)
}

fn t_pdf_search(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let query = req_str(args, "query")?;
    let context = opt_u64(args, "context", 0).min(10) as usize;
    let limit = opt_u64(args, "limit", 100).min(1000) as usize;
    let doc = pdf::read_pdf(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let all = pdf::search_text(&doc.text, query, context);
    let total = all.len();
    let matches: Vec<Value> = all.into_iter().take(limit).map(Value::from).collect();
    Ok(obj(vec![
        ("query", Value::from(query)),
        ("match_count", Value::from(total)),
        ("returned", Value::from(matches.len())),
        ("matches", Value::Arr(matches)),
    ]))
}

fn t_pdf_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let opts = pdf_options_from_args(args);
    let pdf_bytes = pdf::create_pdf(&text, &opts);
    finish_bytes(ctx, args, &pdf_bytes)
}

fn t_pdf_compare(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a = bytes_field(ctx, args, "a")?;
    let b = bytes_field(ctx, args, "b")?;
    let limit = max_decode_bytes(ctx);
    let da = pdf::read_pdf(&a, limit).map_err(|e| ToolError::parse(format!("a: {}", e)))?;
    let db = pdf::read_pdf(&b, limit).map_err(|e| ToolError::parse(format!("b: {}", e)))?;
    let td = diff::diff_text(&da.text, &db.text, 3);
    let patch = diff::format_unified(&td.ops, 3, "a.pdf", "b.pdf");
    let identical = da.text == db.text;
    Ok(obj(vec![
        ("identical", Value::Bool(identical)),
        ("pages_a", Value::from(da.info.page_count)),
        ("pages_b", Value::from(db.info.page_count)),
        ("diff", Value::from(patch)),
    ]))
}

// ---------------------------------------------------------------------------
// DOCX tools
// ---------------------------------------------------------------------------

fn t_docx_read(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    office::docx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)
}

fn t_docx_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let title = opt_str(args, "title");
    let mut blocks: Vec<(u8, String)> = Vec::new();
    if let Some(arr) = opt_arr(args, "blocks") {
        for item in arr {
            if let Some(s) = item.as_str() {
                blocks.push((0, s.to_string()));
            } else if item.as_obj().is_some() {
                let level = item.get("level").and_then(|v| v.as_u64()).unwrap_or(0).min(6) as u8;
                let text = item.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
                blocks.push((level, text));
            }
        }
    } else if has_input(args) {
        let text = input_text(ctx, args)?;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("### ") {
                blocks.push((3, rest.to_string()));
            } else if let Some(rest) = line.strip_prefix("## ") {
                blocks.push((2, rest.to_string()));
            } else if let Some(rest) = line.strip_prefix("# ") {
                blocks.push((1, rest.to_string()));
            } else {
                blocks.push((0, line.to_string()));
            }
        }
    } else {
        return Err(ToolError::invalid_param("blocks", "provide blocks=[{level,text}] or input=<text>"));
    }
    let docx_bytes = office::docx_create(&blocks, title).map_err(ToolError::invalid)?;
    finish_bytes(ctx, args, &docx_bytes)
}

fn t_docx_replace(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let find = req_str(args, "find")?;
    let replace = opt_str(args, "replace").unwrap_or("");
    let (out, replacements) = office::docx_replace(&bytes, find, replace, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let mut res = finish_bytes(ctx, args, &out)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("replacements".to_string(), Value::from(replacements)));
        pairs.push(("lossless".to_string(), Value::Bool(true)));
    }
    Ok(res)
}

fn t_docx_to_html(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let doc = office::docx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let mut body = String::new();
    if let Some(blocks) = doc.get("blocks").and_then(|v| v.as_arr()) {
        for b in blocks {
            let level = b.get("level").and_then(|v| v.as_u64()).unwrap_or(0);
            let text = b.get("text").and_then(|v| v.as_str()).unwrap_or("");
            if text.is_empty() {
                continue;
            }
            if (1..=6).contains(&level) {
                body.push_str(&format!("<h{l}>{t}</h{l}>\n", l = level, t = html_escape(text)));
            } else {
                body.push_str(&format!("<p>{}</p>\n", html_escape(text)));
            }
        }
    }
    if let Some(tables) = doc.get("tables").and_then(|v| v.as_arr()) {
        for tbl in tables {
            body.push_str("<table>\n");
            if let Some(rows) = tbl.as_arr() {
                for row in rows {
                    body.push_str("<tr>");
                    if let Some(cells) = row.as_arr() {
                        for cell in cells {
                            body.push_str(&format!("<td>{}</td>", html_escape(&cell_to_string(cell))));
                        }
                    }
                    body.push_str("</tr>\n");
                }
            }
            body.push_str("</table>\n");
        }
    }
    let title = doc.get("metadata").and_then(|m| m.get("title")).and_then(|v| v.as_str()).unwrap_or("Document");
    let html = format!("<!doctype html>\n<html><head><meta charset=\"utf-8\"><title>{}</title></head><body>\n{}</body></html>\n", html_escape(title), body);
    finish_text(ctx, args, &html, vec![("format", Value::from("html"))])
}

fn t_docx_to_text(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let doc = office::docx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let mut lines: Vec<String> = Vec::new();
    if let Some(ps) = doc.get("paragraphs").and_then(|v| v.as_arr()) {
        for p in ps {
            if let Some(s) = p.as_str() {
                lines.push(s.to_string());
            }
        }
    }
    let text = lines.join("\n");
    finish_text(ctx, args, &text, vec![("paragraph_count", Value::from(lines.len()))])
}

// ---------------------------------------------------------------------------
// XLSX tools
// ---------------------------------------------------------------------------

fn select_sheet<'a>(wb: &'a Value, sheet_name: Option<&str>, sheet_index: Option<usize>) -> Result<&'a Value, ToolError> {
    let sheets = wb.get("sheets").and_then(|v| v.as_arr()).ok_or_else(|| ToolError::parse("invalid workbook: missing sheets"))?;
    if sheets.is_empty() {
        return Err(ToolError::parse("workbook has no sheets"));
    }
    if let Some(name) = sheet_name {
        return sheets
            .iter()
            .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(name))
            .ok_or_else(|| ToolError::not_found(format!("sheet '{}' not found", name)));
    }
    let idx = sheet_index.unwrap_or(0);
    sheets.get(idx).ok_or_else(|| ToolError::not_found(format!("sheet index {} out of range (count={})", idx, sheets.len())))
}

fn sheet_rows(sheet: &Value) -> Vec<Vec<Value>> {
    sheet
        .get("rows")
        .and_then(|v| v.as_arr())
        .map(|rows| rows.iter().map(|r| r.as_arr().cloned().unwrap_or_default()).collect())
        .unwrap_or_default()
}

fn t_xlsx_read(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let wb = office::xlsx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    if opt_str(args, "sheet").is_some() || args.get("sheet_index").is_some() {
        let idx = args.get("sheet_index").and_then(|v| v.as_u64()).map(|n| n as usize);
        let sheet = select_sheet(&wb, opt_str(args, "sheet"), idx)?;
        return Ok(sheet.clone());
    }
    Ok(wb)
}

fn t_xlsx_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let mut sheets: Vec<(String, Vec<Vec<String>>)> = Vec::new();
    if let Some(arr) = opt_arr(args, "sheets") {
        for s in arr {
            let name = s.get("name").and_then(|v| v.as_str()).unwrap_or("Sheet1").to_string();
            let rows = s
                .get("rows")
                .and_then(|v| v.as_arr())
                .map(|rs| rs.iter().map(|r| r.as_arr().map(|cs| cs.iter().map(cell_to_string).collect()).unwrap_or_default()).collect())
                .unwrap_or_default();
            sheets.push((name, rows));
        }
    } else if let Some(rows_val) = opt_arr(args, "rows") {
        let name = opt_str(args, "sheet").unwrap_or("Sheet1").to_string();
        let rows: Vec<Vec<String>> = rows_val
            .iter()
            .map(|r| r.as_arr().map(|cs| cs.iter().map(cell_to_string).collect()).unwrap_or_default())
            .collect();
        sheets.push((name, rows));
    } else {
        return Err(ToolError::invalid_param("sheets", "provide sheets=[{name, rows}] or rows=[[...]]"));
    }
    let out = office::xlsx_create(&sheets).map_err(ToolError::invalid)?;
    finish_bytes(ctx, args, &out)
}

fn t_xlsx_export_csv(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let wb = office::xlsx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let idx = args.get("sheet_index").and_then(|v| v.as_u64()).map(|n| n as usize);
    let sheet = select_sheet(&wb, opt_str(args, "sheet"), idx)?;
    let rows: Vec<Vec<String>> = sheet_rows(sheet).into_iter().map(|r| r.iter().map(cell_to_string).collect()).collect();
    let delim = opt_str(args, "delimiter").and_then(|s| s.bytes().next()).unwrap_or(b',');
    let csv = csv_ini::write_rows(&rows, delim, false);
    let name = sheet.get("name").and_then(|v| v.as_str()).unwrap_or("");
    finish_text(ctx, args, &csv, vec![("sheet", Value::from(name)), ("row_count", Value::from(rows.len()))])
}

fn t_xlsx_export_json(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let wb = office::xlsx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let idx = args.get("sheet_index").and_then(|v| v.as_u64()).map(|n| n as usize);
    let sheet = select_sheet(&wb, opt_str(args, "sheet"), idx)?;
    let rows = sheet_rows(sheet);
    let header = opt_bool(args, "header", true);
    let records: Vec<Value> = if header && !rows.is_empty() {
        let headers: Vec<String> = rows[0]
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let s = cell_to_string(v);
                if s.is_empty() { format!("col_{}", i + 1) } else { s }
            })
            .collect();
        rows[1..]
            .iter()
            .map(|r| {
                let mut pairs = Vec::with_capacity(headers.len());
                for (i, h) in headers.iter().enumerate() {
                    pairs.push((h.clone(), r.get(i).cloned().unwrap_or(Value::Null)));
                }
                Value::obj_owned(pairs)
            })
            .collect()
    } else {
        rows.into_iter().map(Value::Arr).collect()
    };
    let name = sheet.get("name").and_then(|v| v.as_str()).unwrap_or("");
    Ok(obj(vec![
        ("sheet", Value::from(name)),
        ("row_count", Value::from(records.len())),
        ("rows", Value::Arr(records)),
    ]))
}

fn t_xlsx_stats(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let wb = office::xlsx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let idx = args.get("sheet_index").and_then(|v| v.as_u64()).map(|n| n as usize);
    let sheet = select_sheet(&wb, opt_str(args, "sheet"), idx)?;
    let rows = sheet_rows(sheet);
    let header = opt_bool(args, "header", true);
    let (headers, data_rows): (Vec<String>, &[Vec<Value>]) = if header && !rows.is_empty() {
        let h = rows[0].iter().enumerate().map(|(i, v)| {
            let s = cell_to_string(v);
            if s.is_empty() { format!("col_{}", i + 1) } else { s }
        }).collect();
        (h, &rows[1..])
    } else {
        let max_c = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        ((0..max_c).map(|i| format!("col_{}", i + 1)).collect(), &rows[..])
    };
    let mut stats_map: BTreeMap<String, Value> = BTreeMap::new();
    for (ci, name) in headers.iter().enumerate() {
        let mut nums: Vec<f64> = Vec::new();
        let mut non_empty = 0usize;
        for r in data_rows {
            if let Some(v) = r.get(ci) {
                if !v.is_null() && !cell_to_string(v).is_empty() {
                    non_empty += 1;
                }
                if let Some(n) = v.as_f64() {
                    nums.push(n);
                } else if let Some(s) = v.as_str() {
                    if let Ok(n) = s.trim().parse::<f64>() {
                        if n.is_finite() {
                            nums.push(n);
                        }
                    }
                }
            }
        }
        let col_stat = if nums.is_empty() {
            obj(vec![("non_empty", Value::from(non_empty)), ("numeric_count", Value::from(0))])
        } else {
            let sum: f64 = nums.iter().sum();
            let mean = sum / nums.len() as f64;
            let min = nums.iter().copied().fold(f64::INFINITY, f64::min);
            let max = nums.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            obj(vec![
                ("non_empty", Value::from(non_empty)),
                ("numeric_count", Value::from(nums.len())),
                ("sum", Value::from(sum)),
                ("mean", Value::from(mean)),
                ("min", Value::from(min)),
                ("max", Value::from(max)),
            ])
        };
        stats_map.insert(name.clone(), col_stat);
    }
    Ok(obj(vec![
        ("sheet", Value::from(sheet.get("name").and_then(|v| v.as_str()).unwrap_or(""))),
        ("row_count", Value::from(data_rows.len())),
        ("columns", Value::obj_owned(stats_map.into_iter().collect())),
    ]))
}

// ---------------------------------------------------------------------------
// PPTX tools
// ---------------------------------------------------------------------------

fn t_pptx_read(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    office::pptx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)
}

fn t_pptx_export(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let pres = office::pptx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let format = opt_str(args, "format").unwrap_or("markdown").to_ascii_lowercase();
    let slides = pres.get("slides").and_then(|v| v.as_arr()).cloned().unwrap_or_default();
    let text = match format.as_str() {
        "json" => pres.to_json_pretty(),
        "txt" | "text" => slides
            .iter()
            .map(|s| {
                let idx = s.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                let body = s.get("text").and_then(|v| v.as_str()).unwrap_or("");
                format!("--- Slide {} ---\n{}", idx, body)
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        "md" | "markdown" => slides
            .iter()
            .map(|s| {
                let idx = s.get("index").and_then(|v| v.as_u64()).unwrap_or(0);
                let body = s.get("text").and_then(|v| v.as_str()).unwrap_or("");
                format!("## Slide {}\n\n{}", idx, body)
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        other => {
            return Err(ToolError::invalid_param("format", format!("unsupported export format '{}'", other))
                .with_hint("supported: markdown, text, json"))
        }
    };
    finish_text(ctx, args, &text, vec![("format", Value::from(format)), ("slide_count", Value::from(slides.len()))])
}

fn t_pdf_merge(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let paths = opt_arr(args, "paths").ok_or_else(|| ToolError::invalid_param("paths", "provide paths=[...] of PDF files"))?;
    let limit = max_decode_bytes(ctx);
    let mut parts = Vec::with_capacity(paths.len());
    for p in paths {
        let s = p.as_str().ok_or_else(|| ToolError::invalid_param("paths", "paths must be strings"))?;
        let abs = ctx.resolve_read(s)?;
        let bytes = ctx.read_bytes(&abs)?;
        let doc = pdf::read_pdf(&bytes, limit).map_err(|e| ToolError::parse(format!("{}: {}", s, e)))?;
        if !doc.text.is_empty() {
            parts.push(doc.text);
        }
    }
    let opts = pdf_options_from_args(args);
    let merged = pdf::create_pdf(&parts.join("\n\n"), &opts);
    let mut res = finish_bytes(ctx, args, &merged)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("source_count".to_string(), Value::from(paths.len())));
        pairs.push(("note".to_string(), Value::from("rebuilt text PDF (non-text graphics not preserved)")));
    }
    Ok(res)
}

fn t_pdf_split(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let doc = pdf::read_pdf(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let out_dir = opt_str(args, "output_dir");
    let prefix = opt_str(args, "prefix").unwrap_or("page");
    let opts = pdf_options_from_args(args);
    let mut items = Vec::with_capacity(doc.pages.len());
    for (i, text) in doc.pages.iter().enumerate() {
        let page_bytes = pdf::create_pdf(text, &opts);
        if let Some(dir) = out_dir {
            let rel = format!("{}/{}_{:03}.pdf", dir.trim_end_matches('/'), prefix, i + 1);
            let abs = ctx.resolve_write(&rel)?;
            ctx.write_bytes(&abs, &page_bytes)?;
            items.push(obj(vec![
                ("page", Value::from(i + 1)),
                ("output_path", Value::from(abs.display().to_string())),
                ("bytes", Value::from(page_bytes.len())),
            ]));
        } else {
            items.push(obj(vec![
                ("page", Value::from(i + 1)),
                ("text", Value::from(text.as_str())),
                ("bytes", Value::from(page_bytes.len())),
            ]));
        }
    }
    Ok(obj(vec![("page_count", Value::from(items.len())), ("pages", Value::Arr(items))]))
}

fn t_pdf_rebuild_with_opts(ctx: &mut Ctx, args: &Value, mut opts: pdf::PdfOptions) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let doc = pdf::read_pdf(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    if opts.title.is_none() {
        opts.title = doc.info.title;
    }
    let out = pdf::create_pdf(&doc.text, &opts);
    let mut res = finish_bytes(ctx, args, &out)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("note".to_string(), Value::from("rebuilt text PDF (non-text graphics not preserved)")));
    }
    Ok(res)
}

fn t_pdf_rotate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let angle = args.get("angle").and_then(|v| v.as_u64()).unwrap_or(90) as u16;
    if let Ok(updated) = hocos_codecs::pdf_extra::rotate_lossless(&bytes, angle) {
        let mut res = finish_bytes(ctx, args, &updated)?;
        if let Value::Obj(ref mut pairs) = res {
            pairs.push(("lossless".to_string(), Value::Bool(true)));
            pairs.push(("rotate".to_string(), Value::from((angle / 90) * 90 % 360)));
        }
        return Ok(res);
    }
    let mut opts = pdf_options_from_args(args);
    opts.rotate = (angle / 90) * 90 % 360;
    t_pdf_rebuild_with_opts(ctx, args, opts)
}

fn t_pdf_watermark(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let mut opts = pdf_options_from_args(args);
    opts.watermark = Some(req_str(args, "text")?.to_string());
    t_pdf_rebuild_with_opts(ctx, args, opts)
}

fn t_pdf_page_numbers(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let mut opts = pdf_options_from_args(args);
    opts.page_numbers = true;
    t_pdf_rebuild_with_opts(ctx, args, opts)
}

fn t_xlsx_filter(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let wb = office::xlsx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let idx = args.get("sheet_index").and_then(|v| v.as_u64()).map(|n| n as usize);
    let sheet = select_sheet(&wb, opt_str(args, "sheet"), idx)?;
    let rows = sheet_rows(sheet);
    if rows.is_empty() {
        return Ok(obj(vec![("row_count", Value::from(0)), ("rows", Value::Arr(Vec::new()))]));
    }
    let col = req_str(args, "column")?;
    let val = req_str(args, "value")?;
    let op = opt_str(args, "op").unwrap_or("eq").to_ascii_lowercase();
    let header = opt_bool(args, "header", true);
    let (ci, data_rows): (usize, &[Vec<Value>]) = if header {
        let pos = rows[0]
            .iter()
            .position(|h| cell_to_string(h) == col)
            .ok_or_else(|| ToolError::not_found(format!("column '{}' not found", col)))?;
        (pos, &rows[1..])
    } else {
        (col.parse::<usize>().map_err(|_| ToolError::invalid_param("column", "use 0-based index when header=false"))?, &rows[..])
    };
    let target_num = val.parse::<f64>().ok();
    let matched: Vec<Value> = data_rows
        .iter()
        .filter(|r| {
            let cell = r.get(ci).map(cell_to_string).unwrap_or_default();
            let cell_num = cell.trim().parse::<f64>().ok();
            match op.as_str() {
                "eq" => cell == val,
                "ne" => cell != val,
                "contains" => cell.to_lowercase().contains(&val.to_lowercase()),
                "gt" => cell_num.zip(target_num).map(|(a, b)| a > b).unwrap_or(cell.as_str() > val),
                "gte" => cell_num.zip(target_num).map(|(a, b)| a >= b).unwrap_or(cell.as_str() >= val),
                "lt" => cell_num.zip(target_num).map(|(a, b)| a < b).unwrap_or(cell.as_str() < val),
                "lte" => cell_num.zip(target_num).map(|(a, b)| a <= b).unwrap_or(cell.as_str() <= val),
                _ => false,
            }
        })
        .cloned()
        .map(Value::Arr)
        .collect();
    Ok(obj(vec![
        ("row_count", Value::from(matched.len())),
        ("rows", Value::Arr(matched)),
    ]))
}

fn t_xlsx_sort(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let wb = office::xlsx_read(&bytes, max_decode_bytes(ctx)).map_err(ToolError::parse)?;
    let idx = args.get("sheet_index").and_then(|v| v.as_u64()).map(|n| n as usize);
    let sheet = select_sheet(&wb, opt_str(args, "sheet"), idx)?;
    let rows = sheet_rows(sheet);
    if rows.is_empty() {
        return Ok(obj(vec![("row_count", Value::from(0)), ("rows", Value::Arr(Vec::new()))]));
    }
    let col = req_str(args, "column")?;
    let desc = opt_bool(args, "desc", false);
    let header = opt_bool(args, "header", true);
    let (ci, mut data): (usize, Vec<Vec<Value>>) = if header {
        let pos = rows[0]
            .iter()
            .position(|h| cell_to_string(h) == col)
            .ok_or_else(|| ToolError::not_found(format!("column '{}' not found", col)))?;
        (pos, rows[1..].to_vec())
    } else {
        (col.parse::<usize>().map_err(|_| ToolError::invalid_param("column", "use 0-based index when header=false"))?, rows)
    };
    data.sort_by(|a, b| {
        let sa = a.get(ci).map(cell_to_string).unwrap_or_default();
        let sb = b.get(ci).map(cell_to_string).unwrap_or_default();
        let ord = match (sa.trim().parse::<f64>(), sb.trim().parse::<f64>()) {
            (Ok(na), Ok(nb)) => na.partial_cmp(&nb).unwrap_or(std::cmp::Ordering::Equal),
            _ => sa.cmp(&sb),
        };
        if desc { ord.reverse() } else { ord }
    });
    Ok(obj(vec![
        ("row_count", Value::from(data.len())),
        ("rows", Value::Arr(data.into_iter().map(Value::Arr).collect())),
    ]))
}

fn t_pptx_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let arr = opt_arr(args, "slides").ok_or_else(|| ToolError::invalid_param("slides", "provide slides=[{title, body}]"))?;
    let mut slides = Vec::with_capacity(arr.len());
    for s in arr {
        if let Some(t) = s.as_str() {
            slides.push((String::new(), t.to_string()));
        } else {
            let title = s.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let body = s.get("body").or_else(|| s.get("text")).and_then(|v| v.as_str()).unwrap_or("").to_string();
            slides.push((title, body));
        }
    }
    let out = office::pptx_create(&slides).map_err(ToolError::invalid)?;
    finish_bytes(ctx, args, &out)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("pdf.info", "docs", "Read metadata and page count from a PDF")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes in base64").optional())
            .permission(Permission::Read)
            .keywords(&["pdf", "metadata", "pages", "info"])
            .returns("{title, author, producer, creator, creation_date, page_count}")
            .handler(t_pdf_info),
        Tool::new("pdf.extract_text", "docs", "Extract text and metadata from a PDF")
            .description("Pure-Rust extractor supporting literal/hex strings and FlateDecode content streams. Encrypted PDFs and CID/object streams are not supported.")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes in base64").optional())
            .param(Param::string("output_path", "write extracted text to file").optional())
            .param(Param::boolean("pages", "also return per-stream text array").default(false))
            .permission(Permission::Read)
            .keywords(&["pdf", "extract", "text", "read pdf"])
            .returns("{text|output_path, page_count, info}")
            .handler(t_pdf_extract_text),
        Tool::new("pdf.search", "docs", "Search text inside a PDF (case-insensitive)")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes in base64").optional())
            .param(Param::string("query", "search text"))
            .param(Param::integer("context", "context lines around each match").default(0).min(0.0).max(10.0))
            .param(Param::integer("limit", "max matches returned").default(100).min(1.0).max(1000.0))
            .permission(Permission::Read)
            .keywords(&["pdf", "search", "grep", "find in pdf"])
            .returns("{query, match_count, returned, matches}")
            .handler(t_pdf_search),
        Tool::new("pdf.create", "docs", "Create a simple PDF document from text")
            .param(Param::any("input", "text content").optional())
            .param(Param::string("input_path", "text file path").optional())
            .param(Param::string("output_path", "destination PDF path").optional())
            .param(Param::string("title", "document title metadata").optional())
            .param(Param::string("page_size", "a4 or letter").values(&["a4", "letter"]).default("a4"))
            .param(Param::number("font_size", "font size in points").default(11.0).min(6.0).max(48.0))
            .param(Param::integer("rotate", "page rotation: 0, 90, 180, 270").default(0))
            .param(Param::string("watermark", "optional diagonal watermark text").optional())
            .param(Param::boolean("page_numbers", "add 'Page X of Y' footers").default(false))
            .permission(Permission::Read)
            .keywords(&["pdf", "create", "generate pdf", "text to pdf"])
            .returns("{output_path|base64, bytes, sha256}")
            .handler(t_pdf_create),
        Tool::new("pdf.compare", "docs", "Compare extracted text of two PDFs")
            .param(Param::string("a_path", "first PDF path").optional())
            .param(Param::string("b_path", "second PDF path").optional())
            .param(Param::string("a_base64", "first PDF base64").optional())
            .param(Param::string("b_base64", "second PDF base64").optional())
            .permission(Permission::Read)
            .keywords(&["pdf", "diff", "compare"])
            .returns("{identical, pages_a, pages_b, diff}")
            .handler(t_pdf_compare),
        Tool::new("docx.read", "docs", "Read paragraphs, headings, tables and metadata from a DOCX")
            .param(Param::string("input_path", "DOCX file path").optional())
            .param(Param::string("input_base64", "DOCX bytes in base64").optional())
            .permission(Permission::Read)
            .keywords(&["docx", "word", "read docx", "extract docx"])
            .returns("{paragraphs, blocks, tables, metadata}")
            .handler(t_docx_read),
        Tool::new("docx.create", "docs", "Create a minimal DOCX from markdown-like text or blocks")
            .param(Param::any("input", "text with optional #/##/### headings").optional())
            .param(Param::string("input_path", "text file path").optional())
            .param(Param::array("blocks", "array of strings or {level, text}").optional())
            .param(Param::string("title", "document title").optional())
            .param(Param::string("output_path", "destination DOCX path").optional())
            .permission(Permission::Read)
            .keywords(&["docx", "word", "create docx", "generate docx"])
            .returns("{output_path|base64, bytes, sha256}")
            .handler(t_docx_create),
        Tool::new("docx.replace", "docs", "Losslessly search and replace text in a DOCX (preserves formatting & media)")
            .param(Param::string("input_path", "DOCX file path").optional())
            .param(Param::string("input_base64", "DOCX bytes in base64").optional())
            .param(Param::string("find", "text to find"))
            .param(Param::string("replace", "replacement text").default(""))
            .param(Param::string("output_path", "destination DOCX path").optional())
            .permission(Permission::Read)
            .keywords(&["docx", "replace", "find replace", "edit word"])
            .returns("{output_path|base64, bytes, sha256, replacements}")
            .handler(t_docx_replace),
        Tool::new("docx.to_html", "docs", "Convert a DOCX document to HTML")
            .param(Param::string("input_path", "DOCX file path").optional())
            .param(Param::string("input_base64", "DOCX bytes in base64").optional())
            .param(Param::string("output_path", "destination HTML path").optional())
            .permission(Permission::Read)
            .keywords(&["docx", "html", "convert docx"])
            .returns("{text|output_path, bytes, format}")
            .handler(t_docx_to_html),
        Tool::new("docx.to_text", "docs", "Convert a DOCX document to plain text")
            .param(Param::string("input_path", "DOCX file path").optional())
            .param(Param::string("input_base64", "DOCX bytes in base64").optional())
            .param(Param::string("output_path", "destination TXT path").optional())
            .permission(Permission::Read)
            .keywords(&["docx", "txt", "text", "convert docx"])
            .returns("{text|output_path, bytes, paragraph_count}")
            .handler(t_docx_to_text),
        Tool::new("xlsx.read", "docs", "Read worksheets and cell values from an XLSX workbook")
            .param(Param::string("input_path", "XLSX file path").optional())
            .param(Param::string("input_base64", "XLSX bytes in base64").optional())
            .param(Param::string("sheet", "select one sheet by name").optional())
            .param(Param::integer("sheet_index", "select one sheet by 0-based index").optional())
            .permission(Permission::Read)
            .keywords(&["xlsx", "excel", "spreadsheet", "read xlsx"])
            .returns("{sheets, sheet_count} or single sheet")
            .handler(t_xlsx_read),
        Tool::new("xlsx.create", "docs", "Create an XLSX workbook from rows or named sheets")
            .param(Param::array("sheets", "array of {name, rows:[[...]]}").optional())
            .param(Param::array("rows", "single sheet rows [[...]]").optional())
            .param(Param::string("sheet", "sheet name when using rows").default("Sheet1"))
            .param(Param::string("output_path", "destination XLSX path").optional())
            .permission(Permission::Read)
            .keywords(&["xlsx", "excel", "create spreadsheet"])
            .returns("{output_path|base64, bytes, sha256}")
            .handler(t_xlsx_create),
        Tool::new("xlsx.export_csv", "docs", "Export an XLSX worksheet to CSV")
            .param(Param::string("input_path", "XLSX file path").optional())
            .param(Param::string("input_base64", "XLSX bytes in base64").optional())
            .param(Param::string("sheet", "sheet name").optional())
            .param(Param::integer("sheet_index", "0-based sheet index").optional())
            .param(Param::string("delimiter", "CSV delimiter").default(","))
            .param(Param::string("output_path", "destination CSV path").optional())
            .permission(Permission::Read)
            .keywords(&["xlsx", "csv", "export", "excel to csv"])
            .returns("{text|output_path, sheet, row_count}")
            .handler(t_xlsx_export_csv),
        Tool::new("xlsx.export_json", "docs", "Export an XLSX worksheet to JSON records")
            .param(Param::string("input_path", "XLSX file path").optional())
            .param(Param::string("input_base64", "XLSX bytes in base64").optional())
            .param(Param::string("sheet", "sheet name").optional())
            .param(Param::integer("sheet_index", "0-based sheet index").optional())
            .param(Param::boolean("header", "treat first row as column headers").default(true))
            .permission(Permission::Read)
            .keywords(&["xlsx", "json", "export", "excel to json"])
            .returns("{sheet, row_count, rows}")
            .handler(t_xlsx_export_json),
        Tool::new("xlsx.stats", "docs", "Calculate basic numeric statistics per column in an XLSX sheet")
            .param(Param::string("input_path", "XLSX file path").optional())
            .param(Param::string("input_base64", "XLSX bytes in base64").optional())
            .param(Param::string("sheet", "sheet name").optional())
            .param(Param::integer("sheet_index", "0-based sheet index").optional())
            .param(Param::boolean("header", "treat first row as column headers").default(true))
            .permission(Permission::Read)
            .keywords(&["xlsx", "stats", "excel statistics", "summary"])
            .returns("{sheet, row_count, columns}")
            .handler(t_xlsx_stats),
        Tool::new("pptx.read", "docs", "Read slides and text from a PPTX presentation")
            .param(Param::string("input_path", "PPTX file path").optional())
            .param(Param::string("input_base64", "PPTX bytes in base64").optional())
            .permission(Permission::Read)
            .keywords(&["pptx", "powerpoint", "slides", "read pptx"])
            .returns("{slides, slide_count}")
            .handler(t_pptx_read),
        Tool::new("pptx.export", "docs", "Export PPTX slide content as Markdown, plain text or JSON")
            .param(Param::string("input_path", "PPTX file path").optional())
            .param(Param::string("input_base64", "PPTX bytes in base64").optional())
            .param(Param::string("format", "markdown, text, or json").values(&["markdown", "md", "text", "txt", "json"]).default("markdown"))
            .param(Param::string("output_path", "destination file path").optional())
            .permission(Permission::Read)
            .keywords(&["pptx", "export", "slides to markdown", "slides to text"])
            .returns("{text|output_path, format, slide_count}")
            .handler(t_pptx_export),
        Tool::new("pdf.merge", "docs", "Merge multiple PDFs into one text PDF")
            .param(Param::array("paths", "ordered PDF file paths"))
            .param(Param::string("output_path", "destination PDF path").optional())
            .param(Param::string("title", "title metadata").optional())
            .param(Param::boolean("page_numbers", "add footer page numbers").default(false))
            .permission(Permission::Read)
            .keywords(&["pdf", "merge", "combine", "join pdf"])
            .returns("{output_path|base64, bytes, source_count}")
            .handler(t_pdf_merge),
        Tool::new("pdf.split", "docs", "Split extracted PDF page streams into separate PDFs")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes").optional())
            .param(Param::string("output_dir", "output directory").optional())
            .param(Param::string("prefix", "file prefix").default("page"))
            .permission(Permission::Read)
            .keywords(&["pdf", "split", "pages"])
            .returns("{page_count, pages}")
            .handler(t_pdf_split),
        Tool::new("pdf.rotate", "docs", "Rotate PDF pages (lossless incremental /Rotate update when possible)")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes").optional())
            .param(Param::integer("angle", "rotation angle: 90, 180, 270").default(90))
            .param(Param::string("output_path", "destination PDF path").optional())
            .permission(Permission::Read)
            .keywords(&["pdf", "rotate", "orientation"])
            .returns("{output_path|base64, bytes}")
            .handler(t_pdf_rotate),
        Tool::new("pdf.watermark", "docs", "Add a diagonal text watermark to a PDF")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes").optional())
            .param(Param::string("text", "watermark text"))
            .param(Param::string("output_path", "destination PDF path").optional())
            .permission(Permission::Read)
            .keywords(&["pdf", "watermark", "stamp"])
            .returns("{output_path|base64, bytes}")
            .handler(t_pdf_watermark),
        Tool::new("pdf.page_numbers", "docs", "Add 'Page X of Y' footers to a PDF")
            .param(Param::string("input_path", "PDF file path").optional())
            .param(Param::string("input_base64", "PDF bytes").optional())
            .param(Param::string("output_path", "destination PDF path").optional())
            .permission(Permission::Read)
            .keywords(&["pdf", "page numbers", "footer"])
            .returns("{output_path|base64, bytes}")
            .handler(t_pdf_page_numbers),
        Tool::new("xlsx.filter", "docs", "Filter rows in an XLSX worksheet")
            .param(Param::string("input_path", "XLSX file path").optional())
            .param(Param::string("input_base64", "XLSX bytes").optional())
            .param(Param::string("column", "column header or 0-based index"))
            .param(Param::string("op", "eq, ne, contains, gt, gte, lt, lte").default("eq"))
            .param(Param::string("value", "comparison value"))
            .param(Param::string("sheet", "sheet name").optional())
            .param(Param::integer("sheet_index", "0-based sheet index").optional())
            .param(Param::boolean("header", "first row is header").default(true))
            .permission(Permission::Read)
            .keywords(&["xlsx", "filter", "spreadsheet"])
            .returns("{row_count, rows}")
            .handler(t_xlsx_filter),
        Tool::new("xlsx.sort", "docs", "Sort rows in an XLSX worksheet by a column")
            .param(Param::string("input_path", "XLSX file path").optional())
            .param(Param::string("input_base64", "XLSX bytes").optional())
            .param(Param::string("column", "column header or 0-based index"))
            .param(Param::boolean("desc", "sort descending").default(false))
            .param(Param::string("sheet", "sheet name").optional())
            .param(Param::integer("sheet_index", "0-based sheet index").optional())
            .param(Param::boolean("header", "first row is header").default(true))
            .permission(Permission::Read)
            .keywords(&["xlsx", "sort", "spreadsheet"])
            .returns("{row_count, rows}")
            .handler(t_xlsx_sort),
        Tool::new("pptx.create", "docs", "Create a minimal PPTX presentation from slides")
            .param(Param::array("slides", "array of strings or {title, body}"))
            .param(Param::string("output_path", "destination PPTX path").optional())
            .permission(Permission::Read)
            .keywords(&["pptx", "create", "powerpoint", "slides"])
            .returns("{output_path|base64, bytes, sha256}")
            .handler(t_pptx_create),
    ]
}
