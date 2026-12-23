//! Image tools: info, conversion, resize/crop/rotate/flip, thumbnails,
//! optimization, watermarks, borders, palettes, comparison, hashing,
//! duplicate detection, contact sheets, ASCII previews and EXIF (JPEG).

use crate::common::*;
use crate::convert::ext_without_dot;
use hocos_codecs::image as img;
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};

fn load_image(ctx: &mut Ctx, args: &Value) -> Result<(img::RgbaImage, img::ImageFormat), ToolError> {
    let bytes = input_bytes(ctx, args)?;
    img::decode(&bytes).map_err(|e| ToolError::parse(format!("cannot decode image: {}", e)))
}

fn save_image(ctx: &mut Ctx, args: &Value, image: &img::RgbaImage, format: img::ImageFormat) -> Result<Value, ToolError> {
    let bytes = img::encode(image, format).map_err(ToolError::invalid)?;
    let mut v = finish_bytes(ctx, args, &bytes)?;
    v.set("format", Value::from(format.name()));
    v.set("width", Value::from(image.width));
    v.set("height", Value::from(image.height));
    Ok(v)
}

fn out_format(args: &Value, fallback: img::ImageFormat) -> Result<img::ImageFormat, ToolError> {
    if let Some(to) = opt_str(args, "to") {
        return img::ImageFormat::from_name(to).ok_or_else(|| {
            ToolError::invalid_param("to", format!("unsupported native image format '{}'", to))
                .with_hint("native: png, bmp, ppm; for jpeg/webp/avif use image.convert_ffmpeg with --allow-exec")
        });
    }
    if let Some(p) = args.get("output_path").and_then(|v| v.as_str()) {
        if let Some(ext) = ext_without_dot(p) {
            return img::ImageFormat::from_name(&ext).ok_or_else(|| {
                ToolError::invalid_param("output_path", format!("'{}' is not a native output format", ext))
                    .with_hint("native: png, bmp, ppm; jpeg/webp/avif need image.convert_ffmpeg with --allow-exec")
            });
        }
    }
    Ok(fallback)
}

fn t_info(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let (image, format) = img::decode(&bytes).map_err(|e| ToolError::parse(format!("cannot decode image: {}", e)))?;
    Ok(obj(vec![
        ("format", Value::from(format.name())),
        ("width", Value::from(image.width)),
        ("height", Value::from(image.height)),
        ("pixels", Value::from(image.pixel_count())),
        ("has_alpha", Value::Bool(image.has_alpha())),
        ("bytes", Value::from(bytes.len())),
        ("bits_per_pixel", Value::from(32)),
        ("color_mode", Value::from("rgba8")),
    ]))
}

fn t_convert(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let target = out_format(args, format)?;
    save_image(ctx, args, &image, target)
}

fn t_resize(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let width = args.get_u64("width");
    let height = args.get_u64("height");
    let filter = opt_str(args, "filter").unwrap_or("bilinear");
    if filter != "nearest" && filter != "bilinear" {
        return Err(ToolError::invalid_param("filter", "filter must be nearest or bilinear"));
    }
    let (nw, nh) = match (width, height) {
        (Some(w), Some(h)) => (w as u32, h as u32),
        (Some(w), None) => {
            let scale = w as f64 / image.width as f64;
            (w as u32, ((image.height as f64 * scale).round() as u32).max(1))
        }
        (None, Some(h)) => {
            let scale = h as f64 / image.height as f64;
            (((image.width as f64 * scale).round() as u32).max(1), h as u32)
        }
        _ => return Err(ToolError::invalid_param("width", "provide width and/or height")),
    };
    let out = img::resize(&image, nw, nh, filter).map_err(|e| ToolError::invalid_param("width", e))?;
    let target = out_format(args, format)?;
    save_image(ctx, args, &out, target)
}

fn t_thumbnail(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let max_w = opt_u64(args, "max_width", 256).max(1) as u32;
    let max_h = opt_u64(args, "max_height", 256).max(1) as u32;
    let out = img::thumbnail(&image, max_w, max_h).map_err(|e| ToolError::invalid_param("max_width", e))?;
    let target = out_format(args, format)?;
    save_image(ctx, args, &out, target)
}

fn t_crop(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let x = req_i64(args, "x")?.max(0) as u32;
    let y = req_i64(args, "y")?.max(0) as u32;
    let w = req_i64(args, "width")?.max(1) as u32;
    let h = req_i64(args, "height")?.max(1) as u32;
    let out = img::crop(&image, x, y, w, h).map_err(|e| ToolError::invalid_param("x", e))?;
    let target = out_format(args, format)?;
    save_image(ctx, args, &out, target)
}

fn t_rotate(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let degrees = req_i64(args, "degrees")?;
    let out = img::rotate(&image, degrees as i32).map_err(|e| ToolError::invalid_param("degrees", e))?;
    let target = out_format(args, format)?;
    save_image(ctx, args, &out, target)
}

fn t_flip(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let direction = opt_str(args, "direction").unwrap_or("horizontal");
    let out = match direction {
        "horizontal" | "h" => img::flip(&image, true),
        "vertical" | "v" => img::flip(&image, false),
        "both" => img::flip(&img::flip(&image, true), false),
        other => return Err(ToolError::invalid_param("direction", format!("unknown direction '{}'", other)).with_hint("use horizontal, vertical or both")),
    };
    let target = out_format(args, format)?;
    save_image(ctx, args, &out, target)
}

fn t_optimize(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let (image, format) = img::decode(&bytes).map_err(|e| ToolError::parse(format!("cannot decode image: {}", e)))?;
    let target = out_format(args, if format == img::ImageFormat::Bmp || format == img::ImageFormat::Ppm { img::ImageFormat::Png } else { format })?;
    let encoded = img::encode(&image, target).map_err(ToolError::invalid)?;
    let mut v = finish_bytes(ctx, args, &encoded)?;
    v.set("format", Value::from(target.name()));
    v.set("bytes_before", Value::from(bytes.len()));
    v.set("bytes_after", Value::from(encoded.len()));
    v.set("saved_bytes", Value::from(bytes.len().saturating_sub(encoded.len()) as i64));
    v.set("saved_percent", Value::from(if bytes.len() > 0 {
        ((bytes.len() as f64 - encoded.len() as f64) / bytes.len() as f64 * 10000.0).round() / 100.0
    } else { 0.0 }));
    v.set("note", Value::from("PNG re-encoding is lossless and strips metadata; images are kept fully opaque-capable (RGBA/RGB)"));
    Ok(v)
}

fn t_watermark(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (mut image, format) = load_image(ctx, args)?;
    let position = opt_str(args, "position").unwrap_or("bottom_right");
    let opacity = opt_f64(args, "opacity", 0.5).clamp(0.0, 1.0);
    let margin = opt_u64(args, "margin", 10).max(0) as i64;
    let color = hex_color(parse_hex_color(opt_str(args, "color").unwrap_or("#ffffff").trim())?);
    let _ = color;
    if let Some(wp) = opt_str(args, "watermark_path") {
        let resolved = ctx.resolve_read(wp)?;
        let wbytes = ctx.read_bytes(&resolved)?;
        let (stamp, _) = img::decode(&wbytes).map_err(|e| ToolError::parse(format!("cannot decode watermark: {}", e)))?;
        let (x, y) = position_for(position, image.width as i64, image.height as i64, stamp.width as i64, stamp.height as i64, margin);
        image = img::overlay(&image, &stamp, x, y, opacity).map_err(ToolError::invalid)?;
    } else if let Some(text) = opt_str(args, "text") {
        let scale = opt_u64(args, "font_scale", 2).max(1) as u32;
        let text_w = text.chars().count() as i64 * 6 * scale as i64;
        let text_h = 8 * scale as i64;
        let (x, y) = position_for(position, image.width as i64, image.height as i64, text_w, text_h, margin);
        let rgba: [u8; 4] = parse_hex_color(opt_str(args, "color").unwrap_or("#ffffff").trim())?;
        img::draw_text(&mut image, x, y, text, rgba, scale);
    } else {
        return Err(ToolError::invalid_param("text", "provide text or watermark_path"));
    }
    let target = out_format(args, format)?;
    save_image(ctx, args, &image, target)
}

fn position_for(position: &str, w: i64, h: i64, ow: i64, oh: i64, margin: i64) -> (i64, i64) {
    match position {
        "top_left" => (margin, margin),
        "top_right" => (w - ow - margin, margin),
        "bottom_left" => (margin, h - oh - margin),
        "bottom_right" => (w - ow - margin, h - oh - margin),
        "center" => ((w - ow) / 2, (h - oh) / 2),
        other => {
            let _ = other;
            (w - ow - margin, h - oh - margin)
        }
    }
}

fn t_border(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, format) = load_image(ctx, args)?;
    let width = opt_u64(args, "width", 10).max(1) as u32;
    let color = parse_hex_color(opt_str(args, "color").unwrap_or("#000000").trim())?;
    let out = img::border(&image, width, color).map_err(|e| ToolError::invalid_param("width", e))?;
    let target = out_format(args, format)?;
    save_image(ctx, args, &out, target)
}

fn t_palette(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, _) = load_image(ctx, args)?;
    let colors = opt_usize(args, "colors", 5).clamp(1, 64);
    let pal = img::palette(&image, colors);
    let total: usize = pal.iter().map(|(_, n)| *n).sum::<usize>().max(1);
    let list: Vec<Value> = pal
        .iter()
        .map(|(rgb, n)| {
            obj(vec![
                ("hex", Value::from(hex_color([rgb[0], rgb[1], rgb[2], 255]))),
                ("r", Value::from(rgb[0])),
                ("g", Value::from(rgb[1])),
                ("b", Value::from(rgb[2])),
                ("pixels", Value::from(*n)),
                ("percent", Value::from((*n as f64 / total as f64 * 10000.0).round() / 100.0)),
            ])
        })
        .collect();
    let count = list.len();
    Ok(obj(vec![("count", Value::from(count)), ("colors", Value::Arr(list))]))
}

fn t_compare(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let a_bytes = bytes_field(ctx, args, "a")?;
    let b_bytes = bytes_field(ctx, args, "b")?;
    let (a, fa) = img::decode(&a_bytes).map_err(|e| ToolError::parse(format!("cannot decode image a: {}", e)))?;
    let (b, fb) = img::decode(&b_bytes).map_err(|e| ToolError::parse(format!("cannot decode image b: {}", e)))?;
    let identical = a == b;
    let mut pairs = vec![
        ("format_a", Value::from(fa.name())),
        ("format_b", Value::from(fb.name())),
        ("dimensions_a", obj(vec![("width", Value::from(a.width)), ("height", Value::from(b.height))])),
        ("identical", Value::Bool(identical)),
    ];
    match img::compare(&a, &b) {
        Ok(d) => {
            pairs.push(("same_dimensions", Value::Bool(true)));
            pairs.push(("diff_pixels", Value::from(d.diff_pixels)));
            pairs.push(("total_pixels", Value::from(d.total_pixels)));
            pairs.push(("mean_abs_diff", Value::from((d.mean_abs_diff * 1000.0).round() / 1000.0)));
            pairs.push(("max_channel_diff", Value::from(d.max_channel_diff)));
            pairs.push(("similarity", Value::from((d.similarity * 10000.0).round() / 10000.0)));
        }
        Err(e) => {
            pairs.push(("same_dimensions", Value::Bool(false)));
            pairs.push(("error", Value::from(e)));
        }
    }
    pairs.push(("dhash_a", Value::from(format!("{:016x}", img::dhash(&a)))));
    pairs.push(("dhash_b", Value::from(format!("{:016x}", img::dhash(&b)))));
    pairs.push(("hamming_distance", Value::from(img::hamming(img::dhash(&a), img::dhash(&b)))));
    Ok(obj(pairs))
}

fn t_hash(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let (image, format) = img::decode(&bytes).map_err(|e| ToolError::parse(format!("cannot decode image: {}", e)))?;
    let algorithm = opt_str(args, "algorithm").unwrap_or("dhash");
    let hash = match algorithm {
        "dhash" => format!("{:016x}", img::dhash(&image)),
        "sha256" => sha256_hex(&bytes),
        "pixel_sha256" => sha256_hex(&image.pixels),
        other => return Err(ToolError::invalid_param("algorithm", format!("unknown algorithm '{}'", other)).with_hint("use dhash, sha256 or pixel_sha256")),
    };
    Ok(obj(vec![
        ("algorithm", Value::from(algorithm)),
        ("hash", Value::from(hash)),
        ("format", Value::from(format.name())),
        ("width", Value::from(image.width)),
        ("height", Value::from(image.height)),
        ("bytes", Value::from(bytes.len())),
    ]))
}

fn t_duplicates(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let root_arg = opt_str(args, "path").unwrap_or(".");
    let threshold = opt_i64(args, "threshold", 5).clamp(0, 64) as u32;
    let root = ctx.resolve_read(root_arg)?;
    let opts = crate::files::WalkOpts { include_hidden: false, ..Default::default() };
    let mut entries = Vec::new();
    crate::files::walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
    let mut hashes: Vec<(String, u64, (u32, u32), usize)> = Vec::new();
    let mut skipped = 0usize;
    for (rel, abs, is_dir) in entries {
        if is_dir {
            continue;
        }
        ctx.check_cancel()?;
        let ext = ext_without_dot(&rel).unwrap_or_default();
        if !matches!(ext.as_str(), "png" | "bmp" | "ppm") {
            skipped += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(&abs) else { skipped += 1; continue };
        let Ok((image, _)) = img::decode(&bytes) else { skipped += 1; continue };
        hashes.push((rel, img::dhash(&image), (image.width, image.height), bytes.len()));
    }
    let mut groups: Vec<Value> = Vec::new();
    let mut used: Vec<usize> = Vec::new();
    for i in 0..hashes.len() {
        if used.contains(&i) {
            continue;
        }
        let mut group = vec![i];
        for j in (i + 1)..hashes.len() {
            if used.contains(&j) {
                continue;
            }
            if img::hamming(hashes[i].1, hashes[j].1) <= threshold && hashes[i].2 == hashes[j].2 {
                group.push(j);
            }
        }
        if group.len() > 1 {
            for g in &group {
                used.push(*g);
            }
            groups.push(obj(vec![
                ("width", Value::from(hashes[group[0]].2 .0)),
                ("height", Value::from(hashes[group[0]].2 .1)),
                ("files", Value::from(group.iter().map(|g| hashes[*g].0.clone()).collect::<Vec<_>>())),
                ("count", Value::from(group.len())),
            ]));
        }
    }
    let count = groups.len();
    Ok(obj(vec![
        ("root", Value::from(root.display().to_string())),
        ("scanned", Value::from(hashes.len())),
        ("skipped", Value::from(skipped)),
        ("threshold", Value::from(threshold)),
        ("duplicate_groups", Value::from(count)),
        ("groups", Value::Arr(groups)),
    ]))
}

fn t_contact_sheet(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let mut images: Vec<img::RgbaImage> = Vec::new();
    if let Some(paths) = opt_arr(args, "paths") {
        for p in paths {
            let s = p.as_str().ok_or_else(|| ToolError::invalid_param("paths", "paths must be an array of strings"))?;
            let resolved = ctx.resolve_read(s)?;
            let bytes = ctx.read_bytes(&resolved)?;
            let (image, _) = img::decode(&bytes).map_err(|e| ToolError::parse(format!("{}: {}", s, e)))?;
            images.push(image);
        }
    } else if let Some(source) = opt_str(args, "source") {
        let root = ctx.resolve_read(source)?;
        let opts = crate::files::WalkOpts { include_hidden: false, ..Default::default() };
        let mut entries = Vec::new();
        crate::files::walk_paths(ctx, &root, "", 0, &opts, &mut entries)?;
        for (rel, abs, is_dir) in entries {
            if is_dir {
                continue;
            }
            let ext = ext_without_dot(&rel).unwrap_or_default();
            if !matches!(ext.as_str(), "png" | "bmp" | "ppm") {
                continue;
            }
            ctx.check_cancel()?;
            if let Ok(bytes) = std::fs::read(&abs) {
                if let Ok((image, _)) = img::decode(&bytes) {
                    images.push(image);
                }
            }
        }
    } else {
        return Err(ToolError::invalid_param("paths", "provide paths=[...] or source=<dir>"));
    }
    if images.is_empty() {
        return Err(ToolError::invalid("no images found for the contact sheet").with_hint("native image formats: png, bmp, ppm (use image.convert_ffmpeg for others)"));
    }
    let cell_w = opt_u64(args, "cell_width", 200).clamp(16, 4000) as u32;
    let cell_h = opt_u64(args, "cell_height", 150).clamp(16, 4000) as u32;
    let cols = opt_u64(args, "columns", 0) as u32;
    let bg = parse_hex_color(opt_str(args, "background").unwrap_or("#000000").trim())?;
    let sheet = img::contact_sheet(&images, cell_w, cell_h, cols, bg).map_err(|e| ToolError::invalid(e))?;
    save_image(ctx, args, &sheet, img::ImageFormat::Png)
}

fn t_ascii(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let (image, _) = load_image(ctx, args)?;
    let width = opt_u64(args, "width", 80).clamp(8, 200) as u32;
    let default_h = (width * image.height / image.width.max(1)).clamp(4, 100) as u64;
    let height = opt_u64(args, "height", default_h).clamp(4, 100) as u32;
    let lines = img::ascii_preview(&image, width, height);
    let count = lines.len();
    Ok(obj(vec![
        ("width", Value::from(width)),
        ("height", Value::from(height)),
        ("lines", Value::from(count)),
        ("ascii", Value::from(lines.join("\n"))),
    ]))
}

// ---------------------------------------------------------------------------
// EXIF (JPEG)
// ---------------------------------------------------------------------------

fn exif_u16(b: &[u8], off: usize, le: bool) -> Option<u16> {
    let s = b.get(off..off + 2)?;
    Some(if le { u16::from_le_bytes([s[0], s[1]]) } else { u16::from_be_bytes([s[0], s[1]]) })
}
fn exif_u32(b: &[u8], off: usize, le: bool) -> Option<u32> {
    let s = b.get(off..off + 4)?;
    Some(if le { u32::from_le_bytes([s[0], s[1], s[2], s[3]]) } else { u32::from_be_bytes([s[0], s[1], s[2], s[3]]) })
}
fn exif_f64(b: &[u8], off: usize, le: bool) -> Option<f64> {
    let num = exif_u32(b, off, le)? as f64;
    let den = exif_u32(b, off + 4, le)? as f64;
    if den == 0.0 {
        return None;
    }
    Some(num / den)
}

fn exif_value(b: &[u8], ifd_off: usize, entry_off: usize, le: bool) -> Option<Value> {
    let tag = exif_u16(b, entry_off, le)?;
    let ty = exif_u16(b, entry_off + 2, le)?;
    let count = exif_u32(b, entry_off + 4, le)? as usize;
    let type_size = match ty {
        1 | 2 | 6 | 7 => 1usize,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    };
    let total = type_size * count;
    let value_off = if total <= 4 { entry_off + 8 } else { ifd_off + exif_u32(b, entry_off + 8, le)? as usize };
    let value = match ty {
        2 => {
            // ASCII
            let raw = b.get(value_off..value_off + count)?;
            let s: String = raw.iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
            Value::from(s.trim())
        }
        3 => {
            let mut vals: Vec<Value> = (0..count).filter_map(|i| exif_u16(b, value_off + i * 2, le).map(|v| Value::from(v as i64))).collect();
            if vals.len() == 1 { vals.pop().unwrap_or(Value::Null) } else { Value::Arr(vals) }
        }
        4 => {
            let mut vals: Vec<Value> = (0..count).filter_map(|i| exif_u32(b, value_off + i * 4, le).map(|v| Value::from(v as i64))).collect();
            if vals.len() == 1 { vals.pop().unwrap_or(Value::Null) } else { Value::Arr(vals) }
        }
        5 | 10 => {
            let mut vals: Vec<Value> = (0..count).filter_map(|i| exif_f64(b, value_off + i * 8, le).map(|v| Value::float((v * 1e6).round() / 1e6))).collect();
            if vals.len() == 1 { vals.pop().unwrap_or(Value::Null) } else { Value::Arr(vals) }
        }
        _ => Value::Null,
    };
    let _ = tag;
    Some(value)
}

fn parse_ifd(b: &[u8], ifd_off: usize, le: bool, out: &mut Vec<(u16, Value)>) {
    let Some(count) = exif_u16(b, ifd_off, le) else { return };
    let count = (count as usize).min(256);
    for i in 0..count {
        let entry = ifd_off + 2 + i * 12;
        let Some(tag) = exif_u16(b, entry, le) else { return };
        if let Some(v) = exif_value(b, ifd_off, entry, le) {
            out.push((tag, v));
        }
    }
}

fn jpeg_exif(data: &[u8]) -> Result<Option<(usize, usize)>, String> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err("not a JPEG file".into());
    }
    let mut pos = 2usize;
    while pos + 4 <= data.len() {
        if data[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = data[pos + 1];
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            pos += 2;
            continue;
        }
        if marker == 0xDA || marker == 0xD9 {
            break; // start of scan / end of image
        }
        let len = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
        if marker == 0xE1 && len >= 8 && &data[pos + 4..pos + 10] == b"Exif\0\0" {
            let tiff = pos + 10;
            if tiff + 8 <= data.len() {
                return Ok(Some((tiff, tiff)));
            }
        }
        pos += 2 + len;
    }
    Ok(None)
}

fn rational_list(v: &Value) -> Option<Vec<f64>> {
    match v {
        Value::Num(n) => Some(vec![n.as_f64()]),
        Value::Arr(a) => Some(a.iter().filter_map(|x| x.as_f64()).collect()),
        _ => None,
    }
}

fn t_exif(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    if bytes.starts_with(b"\x89PNG") {
        return Ok(obj(vec![
            ("format", Value::from("png")),
            ("exif", Value::Obj(Vec::new())),
            ("note", Value::from("PNG files do not carry EXIF; text chunks are not parsed")),
        ]));
    }
    let (tiff_off, _) = jpeg_exif(&bytes).map_err(|e| ToolError::parse(e))?.ok_or_else(|| ToolError::parse("no EXIF data found in this JPEG"))?;
    let byte_order = &bytes[tiff_off..tiff_off + 2];
    let le = byte_order == b"II";
    if byte_order != b"II" && byte_order != b"MM" {
        return Err(ToolError::parse("invalid EXIF byte order marker"));
    }
    let mut ifd0 = Vec::new();
    let ifd0_off = exif_u32(&bytes, tiff_off + 4, le).ok_or_else(|| ToolError::parse("invalid EXIF: missing IFD0 offset"))? as usize;
    parse_ifd(&bytes, tiff_off + ifd0_off, le, &mut ifd0);
    let mut named: Vec<(String, Value)> = Vec::new();
    let mut orientation: Option<i64> = None;
    let mut exif_ifd_off = None;
    let mut gps_ifd_off = None;
    for (tag, v) in &ifd0 {
        match *tag {
            0x010F => named.push(("make".into(), v.clone())),
            0x0110 => named.push(("model".into(), v.clone())),
            0x0112 => {
                orientation = v.as_i64();
                named.push(("orientation".into(), v.clone()));
            }
            0x0131 => named.push(("software".into(), v.clone())),
            0x0132 => named.push(("datetime".into(), v.clone())),
            0x8769 => exif_ifd_off = v.as_i64(),
            0x8825 => gps_ifd_off = v.as_i64(),
            _ => {}
        }
    }
    if let Some(off) = exif_ifd_off {
        let mut sub = Vec::new();
        parse_ifd(&bytes, tiff_off + off as usize, le, &mut sub);
        for (tag, v) in sub {
            match tag {
                0x829A => named.push(("exposure_time".into(), v)),
                0x829D => named.push(("f_number".into(), v)),
                0x8827 => named.push(("iso".into(), v)),
                0x9003 => named.push(("datetime_original".into(), v)),
                0x920A => named.push(("focal_length_mm".into(), v)),
                0xA002 => named.push(("exif_image_width".into(), v)),
                0xA003 => named.push(("exif_image_height".into(), v)),
                _ => {}
            }
        }
    }
    if let Some(off) = gps_ifd_off {
        let mut gps = Vec::new();
        parse_ifd(&bytes, tiff_off + off as usize, le, &mut gps);
        let get = |tag: u16| gps.iter().find(|(t, _)| *t == tag).map(|(_, v)| v.clone());
        let dms = |vals: Option<Value>| -> Option<f64> {
            rational_list(&vals?).map(|v| {
                let d = v.first().copied().unwrap_or(0.0);
                let m = v.get(1).copied().unwrap_or(0.0);
                let s = v.get(2).copied().unwrap_or(0.0);
                d + m / 60.0 + s / 3600.0
            })
        };
        let lat = dms(get(0x0002)).map(|deg| {
            let sign = get(0x0001).and_then(|r| r.as_str().map(|s| s != "S" && s != "W")).unwrap_or(true);
            if sign { deg } else { -deg }
        });
        let lon = dms(get(0x0004)).map(|deg| {
            let sign = get(0x0003).and_then(|r| r.as_str().map(|s| s != "S" && s != "W" && s != "W")).unwrap_or(true);
            if sign { deg } else { -deg }
        });
        if let Some(lat) = lat {
            named.push(("gps_latitude".into(), Value::float((lat * 1e6).round() / 1e6)));
        }
        if let Some(lon) = lon {
            named.push(("gps_longitude".into(), Value::float((lon * 1e6).round() / 1e6)));
        }
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(obj(vec![
        ("format", Value::from("jpeg")),
        ("has_exif", Value::Bool(!named.is_empty())),
        ("exif", Value::obj_owned(named)),
        ("bytes", Value::from(bytes.len())),
        ("orientation", orientation.map(Value::from).unwrap_or(Value::Null)),
    ]))
}

fn strip_jpeg_metadata(data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
        return Err("not a valid JPEG".into());
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..2]);
    let mut pos = 2usize;
    let mut removed = 0usize;
    while pos + 1 < data.len() {
        if data[pos] != 0xFF {
            out.extend_from_slice(&data[pos..]);
            break;
        }
        let marker = data[pos + 1];
        if marker == 0xDA || marker == 0xD9 {
            out.extend_from_slice(&data[pos..]);
            break;
        }
        if marker == 0x00 || (0xD0..=0xD8).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&data[pos..pos + 2]);
            pos += 2;
            continue;
        }
        if pos + 4 > data.len() {
            return Err("truncated JPEG segment".into());
        }
        let len = u16::from_be_bytes([data[pos + 2], data[pos + 3]]) as usize;
        let end = pos + 2 + len;
        if end > data.len() || len < 2 {
            return Err("corrupt JPEG segment length".into());
        }
        // Strip APP1..APP15 (EXIF/XMP/IPTC/ICC/Adobe) and COM comments; keep APP0 (JFIF) and image data.
        if (0xE1..=0xEF).contains(&marker) || marker == 0xFE {
            removed += 1;
        } else {
            out.extend_from_slice(&data[pos..end]);
        }
        pos = end;
    }
    Ok((out, removed))
}

fn strip_png_metadata(data: &[u8]) -> Result<(Vec<u8>, usize), String> {
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("not a valid PNG".into());
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(&data[..8]);
    let mut pos = 8usize;
    let mut removed = 0usize;
    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let ctype = &data[pos + 4..pos + 8];
        let end = pos + 12 + len;
        if end > data.len() {
            return Err("truncated PNG chunk".into());
        }
        if matches!(ctype, b"tEXt" | b"iTXt" | b"zTXt" | b"eXIf" | b"tIME") {
            removed += 1;
        } else {
            out.extend_from_slice(&data[pos..end]);
        }
        pos = end;
        if ctype == b"IEND" {
            break;
        }
    }
    Ok((out, removed))
}

fn t_strip_metadata(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let bytes = input_bytes(ctx, args)?;
    let (format, cleaned, removed) = if bytes.starts_with(b"\xFF\xD8") {
        let (c, r) = strip_jpeg_metadata(&bytes).map_err(ToolError::parse)?;
        ("jpeg", c, r)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let (c, r) = strip_png_metadata(&bytes).map_err(ToolError::parse)?;
        ("png", c, r)
    } else {
        return Err(ToolError::unsupported("image.strip_metadata supports JPEG and PNG losslessly"));
    };
    let mut res = finish_bytes(ctx, args, &cleaned)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("format".to_string(), Value::from(format)));
        pairs.push(("chunks_removed".to_string(), Value::from(removed)));
        pairs.push(("bytes_saved".to_string(), Value::from(bytes.len().saturating_sub(cleaned.len()))));
        pairs.push(("lossless".to_string(), Value::Bool(true)));
    }
    Ok(res)
}

fn t_qr(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let text = input_text(ctx, args)?;
    let format = opt_str(args, "format").unwrap_or("png").to_ascii_lowercase();
    let scale = opt_u64(args, "scale", 8).clamp(1, 32) as usize;
    let margin = opt_u64(args, "margin", 2).clamp(0, 10) as usize;
    let qr = hocos_codecs::qr::encode(&text).map_err(ToolError::invalid)?;
    match format.as_str() {
        "png" => {
            let rgba = qr.to_rgba(scale, margin);
            let png = img::encode(&rgba, img::ImageFormat::Png).map_err(ToolError::internal)?;
            let mut res = finish_bytes(ctx, args, &png)?;
            if let Value::Obj(ref mut pairs) = res {
                pairs.push(("version".to_string(), Value::from(qr.version)));
                pairs.push(("modules".to_string(), Value::from(qr.size)));
                pairs.push(("width".to_string(), Value::from(rgba.width)));
                pairs.push(("height".to_string(), Value::from(rgba.height)));
            }
            Ok(res)
        }
        "svg" => {
            let svg = qr.to_svg(scale, margin);
            finish_text(ctx, args, &svg, vec![("version", Value::from(qr.version)), ("format", Value::from("svg"))])
        }
        "ascii" | "text" => {
            let ascii = qr.to_ascii(margin);
            finish_text(ctx, args, &ascii, vec![("version", Value::from(qr.version)), ("format", Value::from("ascii"))])
        }
        other => Err(ToolError::invalid_param("format", format!("unsupported QR format '{}'", other))
            .with_hint("supported: png, svg, ascii")),
    }
}

fn t_svg_to_png(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let svg_text = input_text(ctx, args)?;
    let w = args.get("width").and_then(|v| v.as_u64()).map(|n| n as u32);
    let h = args.get("height").and_then(|v| v.as_u64()).map(|n| n as u32);
    let bg = match opt_str(args, "background") {
        Some(s) => parse_hex_color(s)?,
        None => [0, 0, 0, 0],
    };
    let rgba = hocos_codecs::svg::rasterize(&svg_text, w, h, bg).map_err(ToolError::parse)?;
    let png = img::encode(&rgba, img::ImageFormat::Png).map_err(ToolError::internal)?;
    let mut res = finish_bytes(ctx, args, &png)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("width".to_string(), Value::from(rgba.width)));
        pairs.push(("height".to_string(), Value::from(rgba.height)));
    }
    Ok(res)
}

fn t_gif_create(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let paths = opt_arr(args, "paths").ok_or_else(|| ToolError::invalid_param("paths", "provide paths=[...] of PNG/BMP/PPM frames"))?;
    let delay_ms = opt_u64(args, "delay_ms", 200).clamp(20, 60_000) as u16;
    let loop_forever = opt_bool(args, "loop", true);
    let mut frames = Vec::with_capacity(paths.len());
    for p in paths {
        let s = p.as_str().ok_or_else(|| ToolError::invalid_param("paths", "paths must be strings"))?;
        let abs = ctx.resolve_read(s)?;
        let bytes = ctx.read_bytes(&abs)?;
        let (im, _) = img::decode(&bytes).map_err(|e| ToolError::parse(format!("{}: {}", s, e)))?;
        frames.push(im);
    }
    let gif = hocos_codecs::gif::encode_gif(&frames, delay_ms, loop_forever).map_err(ToolError::invalid)?;
    let mut res = finish_bytes(ctx, args, &gif)?;
    if let Value::Obj(ref mut pairs) = res {
        pairs.push(("format".to_string(), Value::from("gif")));
        pairs.push(("frame_count".to_string(), Value::from(frames.len())));
        pairs.push(("delay_ms".to_string(), Value::from(delay_ms)));
    }
    Ok(res)
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("image.info", "image", "Get image dimensions, format and alpha information")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .permission(Permission::Read)
            .keywords(&["image", "size", "dimensions", "info", "width", "height", "identify"])
            .returns("{format, width, height, pixels, has_alpha, bytes}")
            .handler(t_info),
        Tool::new("image.convert", "image", "Convert between PNG, BMP and PPM")
            .description("Native conversions only. For jpeg/webp/avif targets use image.convert_ffmpeg with --allow-exec.")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::string("to", "target format: png, bmp or ppm").optional())
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["convert image", "png to bmp", "format image", "image format"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_convert),
        Tool::new("image.resize", "image", "Resize an image (bilinear or nearest)")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("width", "target width").optional().min(1.0))
            .param(Param::integer("height", "target height").optional().min(1.0))
            .param(Param::string("filter", "bilinear or nearest").values(&["bilinear", "nearest"]).default("bilinear"))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["resize", "scale image", "dimensions", "shrink", "enlarge"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_resize),
        Tool::new("image.thumbnail", "image", "Generate a thumbnail that fits inside max dimensions")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("max_width", "maximum width").default(256).min(1.0))
            .param(Param::integer("max_height", "maximum height").default(256).min(1.0))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["thumbnail", "preview", "small image", "fit"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_thumbnail),
        Tool::new("image.crop", "image", "Crop a rectangle from an image")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("x", "left offset"))
            .param(Param::integer("y", "top offset"))
            .param(Param::integer("width", "crop width"))
            .param(Param::integer("height", "crop height"))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["crop", "cut image", "region", "rectangle"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_crop),
        Tool::new("image.rotate", "image", "Rotate an image by 90/180/270 degrees")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("degrees", "rotation: 90, 180, 270 (or negative)"))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["rotate", "turn image", "90 degrees", "orientation"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_rotate),
        Tool::new("image.flip", "image", "Flip an image horizontally, vertically or both")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::string("direction", "horizontal, vertical or both").values(&["horizontal", "vertical", "both"]).default("horizontal"))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["flip", "mirror", "reverse image"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_flip),
        Tool::new("image.optimize", "image", "Re-encode an image losslessly (PNG/BMP/PPM), stripping metadata")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::string("to", "target format (default: source format, BMP/PPM become PNG)").optional())
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["optimize image", "compress png", "strip metadata", "shrink image"])
            .returns("{format, bytes_before, bytes_after, saved_bytes, saved_percent, base64|output_path}")
            .handler(t_optimize),
        Tool::new("image.watermark", "image", "Add a text or image watermark")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::string("text", "watermark text (5x7 bitmap font)").optional())
            .param(Param::string("watermark_path", "overlay this image instead of text").optional())
            .param(Param::string("position", "top_left, top_right, bottom_left, bottom_right or center").values(&["top_left", "top_right", "bottom_left", "bottom_right", "center"]).default("bottom_right"))
            .param(Param::number("opacity", "overlay opacity 0..1").default(0.5))
            .param(Param::string("color", "text color, e.g. #ffffff").default("#ffffff"))
            .param(Param::integer("font_scale", "text scale factor").default(2).min(1.0).max(32.0))
            .param(Param::integer("margin", "margin in pixels").default(10).min(0.0))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["watermark", "stamp", "overlay image", "label image"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_watermark),
        Tool::new("image.border", "image", "Add a solid border around an image")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("width", "border width in pixels").default(10).min(1.0))
            .param(Param::string("color", "border color, e.g. #000000").default("#000000"))
            .param(Param::string("output_path", "write result to this file").optional())
            .permission(Permission::Read)
            .keywords(&["border", "frame image", "padding"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_border),
        Tool::new("image.palette", "image", "Extract the dominant colors of an image")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("colors", "number of colors to return").default(5).min(1.0).max(64.0))
            .permission(Permission::Read)
            .keywords(&["palette", "dominant colors", "colors", "color analysis"])
            .returns("{count, colors:[{hex, r, g, b, pixels, percent}]}")
            .handler(t_palette),
        Tool::new("image.compare", "image", "Compare two images (pixel diff, similarity, perceptual hash distance)")
            .param(Param::string("a_path", "first image file").optional())
            .param(Param::string("a_base64", "first image as base64").optional())
            .param(Param::string("b_path", "second image file").optional())
            .param(Param::string("b_base64", "second image as base64").optional())
            .permission(Permission::Read)
            .keywords(&["compare images", "image diff", "similar images", "difference"])
            .returns("{identical, same_dimensions, diff_pixels, similarity, dhash_a, dhash_b, hamming_distance}")
            .handler(t_compare),
        Tool::new("image.hash", "image", "Hash an image (dHash perceptual hash or SHA-256)")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::string("algorithm", "dhash, sha256 or pixel_sha256").values(&["dhash", "sha256", "pixel_sha256"]).default("dhash"))
            .permission(Permission::Read)
            .keywords(&["image hash", "perceptual hash", "duplicate detection", "dhash"])
            .returns("{algorithm, hash, format, width, height}")
            .handler(t_hash),
        Tool::new("image.duplicates", "image", "Find duplicate or near-duplicate images in a directory (dHash + dimensions)")
            .description("Scans PNG/BMP/PPM files recursively (JPEG needs image.convert_ffmpeg first). Images are grouped when their perceptual hash distance is within threshold and dimensions match.")
            .param(Param::string("path", "directory to scan").default("."))
            .param(Param::integer("threshold", "maximum dHash hamming distance").default(5).min(0.0).max(64.0))
            .permission(Permission::Read)
            .keywords(&["duplicate images", "similar images", "find duplicates", "cleanup images"])
            .returns("{root, scanned, skipped, duplicate_groups, groups:[{size, files, count}]}")
            .handler(t_duplicates),
        Tool::new("image.contact_sheet", "image", "Compose a contact sheet (grid of thumbnails) from multiple images")
            .param(Param::array("paths", "array of image paths").optional())
            .param(Param::string("source", "directory of images (png/bmp/ppm)").optional())
            .param(Param::string("output_path", "write the sheet to this PNG file").optional())
            .param(Param::integer("cell_width", "cell width").default(200).min(16.0).max(4000.0))
            .param(Param::integer("cell_height", "cell height").default(150).min(16.0).max(4000.0))
            .param(Param::integer("columns", "columns (default: square-ish grid)").optional().min(1.0))
            .param(Param::string("background", "background color").default("#000000"))
            .permission(Permission::Read)
            .keywords(&["contact sheet", "thumbnail grid", "montage", "image grid"])
            .returns("{format, width, height, base64|output_path, bytes}")
            .handler(t_contact_sheet),
        Tool::new("image.ascii", "image", "Render an image as ASCII art")
            .param(Param::string("path", "image file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::integer("width", "output width in characters").default(80).min(8.0).max(200.0))
            .param(Param::integer("height", "output height in characters (default: derived from width)").optional().min(4.0).max(100.0))
            .permission(Permission::Read)
            .keywords(&["ascii art", "text image", "preview"])
            .returns("{width, height, lines, ascii}")
            .handler(t_ascii),
        Tool::new("image.exif", "image", "Extract EXIF metadata from a JPEG (camera, exposure, GPS)")
            .param(Param::string("path", "JPEG file").optional())
            .param(Param::string("input_base64", "base64-encoded JPEG").optional())
            .permission(Permission::Read)
            .keywords(&["exif", "metadata", "camera", "gps", "jpeg info", "photo taken"])
            .returns("{format, has_exif, exif:{make, model, orientation, datetime, exposure_time, f_number, iso, gps_latitude, gps_longitude, ...}}")
            .handler(t_exif),
        Tool::new("image.strip_metadata", "image", "Losslessly strip EXIF/XMP/comment metadata from JPEG or PNG")
            .param(Param::string("path", "JPEG or PNG file").optional())
            .param(Param::string("input_base64", "base64-encoded image").optional())
            .param(Param::string("output_path", "destination cleaned image path").optional())
            .permission(Permission::Read)
            .keywords(&["strip exif", "remove metadata", "privacy", "jpeg", "png", "clean image"])
            .returns("{output_path|base64, bytes, format, chunks_removed, bytes_saved, lossless}")
            .handler(t_strip_metadata),
        Tool::new("image.qr", "image", "Generate a QR code as PNG, SVG, or ASCII (pure Rust, EC-M, up to 106 bytes)")
            .param(Param::any("input", "text or URL to encode").optional())
            .param(Param::string("input_path", "file containing text to encode").optional())
            .param(Param::string("format", "png, svg, or ascii").values(&["png", "svg", "ascii", "text"]).default("png"))
            .param(Param::integer("scale", "pixels per module").default(8).min(1.0).max(32.0))
            .param(Param::integer("margin", "quiet zone in modules").default(2).min(0.0).max(10.0))
            .param(Param::string("output_path", "write PNG/SVG/TXT output to file").optional())
            .permission(Permission::Read)
            .keywords(&["qr", "qrcode", "barcode", "generate qr", "png", "svg"])
            .returns("{output_path|base64|text, version, modules}")
            .handler(t_qr),
        Tool::new("image.svg_to_png", "image", "Rasterize a basic SVG (rect/circle/ellipse/line/poly) to PNG")
            .param(Param::any("input", "SVG XML text").optional())
            .param(Param::string("input_path", "SVG file path").optional())
            .param(Param::integer("width", "output width override").optional().min(1.0).max(4096.0))
            .param(Param::integer("height", "output height override").optional().min(1.0).max(4096.0))
            .param(Param::string("background", "background color (default transparent)").optional())
            .param(Param::string("output_path", "destination PNG path").optional())
            .permission(Permission::Read)
            .keywords(&["svg", "png", "rasterize", "convert svg"])
            .returns("{output_path|base64, bytes, width, height}")
            .handler(t_svg_to_png),
        Tool::new("image.gif_create", "image", "Stitch PNG/BMP/PPM frames into an animated GIF89a (pure Rust)")
            .param(Param::array("paths", "ordered list of PNG/BMP/PPM frame paths"))
            .param(Param::integer("delay_ms", "frame delay in milliseconds").default(200).min(20.0).max(60000.0))
            .param(Param::boolean("loop", "loop animation forever").default(true))
            .param(Param::string("output_path", "destination .gif path").optional())
            .permission(Permission::Read)
            .keywords(&["gif", "animate", "animated gif", "frames to gif"])
            .returns("{output_path|base64, bytes, format, frame_count, delay_ms}")
            .handler(t_gif_create),
    ]
}
