//! Raster image codec and operations: PNG (RGBA8/RGB8/gray/palette, adaptive
//! filters), BMP and PPM decoding/encoding, resizing, cropping, rotating,
//! flipping, borders, alpha compositing, palettes, perceptual hashes, diffs,
//! contact sheets and tiny bitmap text drawing. Pure std.

use crate::compress::{zlib_compress, zlib_decompress};
use crate::crypto::crc32;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>, // RGBA, row-major, len = width*height*4
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Bmp,
    Ppm,
}

impl ImageFormat {
    pub fn name(self) -> &'static str {
        match self {
            ImageFormat::Png => "png",
            ImageFormat::Bmp => "bmp",
            ImageFormat::Ppm => "ppm",
        }
    }
    pub fn from_name(s: &str) -> Option<ImageFormat> {
        match s.to_ascii_lowercase().trim_start_matches('.') {
            "png" => Some(ImageFormat::Png),
            "bmp" => Some(ImageFormat::Bmp),
            "ppm" | "pnm" | "pnm_rgb" => Some(ImageFormat::Ppm),
            _ => None,
        }
    }
    pub fn extension(self) -> &'static str {
        self.name()
    }
}

pub fn detect_format(data: &[u8]) -> Option<ImageFormat> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(ImageFormat::Png)
    } else if data.starts_with(b"BM") {
        Some(ImageFormat::Bmp)
    } else if data.starts_with(b"P6") || data.starts_with(b"P5") || data.starts_with(b"P3") {
        Some(ImageFormat::Ppm)
    } else {
        None
    }
}

impl RgbaImage {
    pub fn new(width: u32, height: u32, color: [u8; 4]) -> RgbaImage {
        let count = (width as usize) * (height as usize);
        let mut pixels = Vec::with_capacity(count * 4);
        for _ in 0..count {
            pixels.extend_from_slice(&color);
        }
        RgbaImage { width, height, pixels }
    }
    pub fn from_rgba(width: u32, height: u32, pixels: Vec<u8>) -> Result<RgbaImage, String> {
        if width == 0 || height == 0 {
            return Err("image dimensions must be greater than zero".into());
        }
        if pixels.len() != width as usize * height as usize * 4 {
            return Err("pixel buffer size does not match image dimensions".into());
        }
        Ok(RgbaImage { width, height, pixels })
    }
    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y as usize) * (self.width as usize) + x as usize) * 4;
        [self.pixels[i], self.pixels[i + 1], self.pixels[i + 2], self.pixels[i + 3]]
    }
    pub fn set(&mut self, x: u32, y: u32, c: [u8; 4]) {
        let i = ((y as usize) * (self.width as usize) + x as usize) * 4;
        self.pixels[i..i + 4].copy_from_slice(&c);
    }
    pub fn has_alpha(&self) -> bool {
        self.pixels.chunks_exact(4).any(|p| p[3] != 255)
    }
    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

pub fn decode(data: &[u8]) -> Result<(RgbaImage, ImageFormat), String> {
    match detect_format(data) {
        Some(ImageFormat::Png) => Ok((decode_png(data)?, ImageFormat::Png)),
        Some(ImageFormat::Bmp) => Ok((decode_bmp(data)?, ImageFormat::Bmp)),
        Some(ImageFormat::Ppm) => Ok((decode_ppm(data)?, ImageFormat::Ppm)),
        None => {
            if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
                Err("JPEG decoding is not available in the native codec (use the ffmpeg backend tools for JPEG/WebP/GIF)".to_string())
            } else {
                Err("unrecognized image format (supported natively: PNG, BMP, PPM)".to_string())
            }
        }
    }
}

pub fn encode(img: &RgbaImage, format: ImageFormat) -> Result<Vec<u8>, String> {
    match format {
        ImageFormat::Png => Ok(encode_png(img)),
        ImageFormat::Bmp => Ok(encode_bmp(img)),
        ImageFormat::Ppm => Ok(encode_ppm(img)),
    }
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

fn png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let pa = (p - a as i16).abs();
    let pb = (p - b as i16).abs();
    let pc = (p - c as i16).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn filter_row(filter: u8, row: &[u8], prev: &[u8], bpp: usize, out: &mut Vec<u8>) {
    out.push(filter);
    for i in 0..row.len() {
        let a = if i >= bpp { row[i - bpp] } else { 0 };
        let b = prev[i];
        let c = if i >= bpp { prev[i - bpp] } else { 0 };
        let v = match filter {
            0 => row[i],
            1 => row[i].wrapping_sub(a),
            2 => row[i].wrapping_sub(b),
            3 => row[i].wrapping_sub(((a as u16 + b as u16) / 2) as u8),
            _ => row[i].wrapping_sub(paeth(a, b, c)),
        };
        out.push(v);
    }
}

/// Encode as PNG. RGB is used when the image is fully opaque, RGBA otherwise.
pub fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let has_alpha = img.has_alpha();
    let channels = if has_alpha { 4usize } else { 3usize };
    let w = img.width as usize;
    let h = img.height as usize;
    let stride = w * channels;
    let mut raw: Vec<u8> = Vec::with_capacity(h * (stride + 1));
    let mut prev = vec![0u8; stride];
    let mut row = vec![0u8; stride];
    let mut candidate = Vec::with_capacity(stride + 1);
    let mut best = Vec::with_capacity(stride + 1);
    for y in 0..h {
        let src = &img.pixels[y * w * 4..(y + 1) * w * 4];
        if has_alpha {
            row.copy_from_slice(src);
        } else {
            for x in 0..w {
                row[x * 3] = src[x * 4];
                row[x * 3 + 1] = src[x * 4 + 1];
                row[x * 3 + 2] = src[x * 4 + 2];
            }
        }
        let mut best_score = u64::MAX;
        for f in 0..=4u8 {
            candidate.clear();
            filter_row(f, &row, &prev, channels, &mut candidate);
            let score: u64 = candidate[1..].iter().map(|&b| (b as i8).unsigned_abs() as u64).sum();
            if score < best_score {
                best_score = score;
                std::mem::swap(&mut best, &mut candidate);
            }
        }
        // The filter byte was pushed into `candidate`/`best` at index 0.
        raw.extend_from_slice(&best);
        prev.copy_from_slice(&row);
    }
    let compressed = zlib_compress(&raw);
    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&img.width.to_be_bytes());
    ihdr.extend_from_slice(&img.height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(if has_alpha { 6 } else { 2 }); // color type
    ihdr.extend_from_slice(&[0, 0, 0]); // compression, filter, interlace
    png_chunk(&mut out, b"IHDR", &ihdr);
    png_chunk(&mut out, b"IDAT", &compressed);
    png_chunk(&mut out, b"IEND", &[]);
    out
}

pub fn decode_png(data: &[u8]) -> Result<RgbaImage, String> {
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err("not a PNG file (bad signature)".into());
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u8;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    let mut seen_ihdr = false;
    while pos + 12 <= data.len() {
        let len = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let kind = &data[pos + 4..pos + 8];
        let start = pos + 8;
        let end = start.checked_add(len).ok_or("corrupt PNG: chunk length overflow")?;
        if end + 4 > data.len() {
            return Err("corrupt PNG: truncated chunk".into());
        }
        let expected = u32::from_be_bytes([data[end], data[end + 1], data[end + 2], data[end + 3]]);
        if crc32(&data[pos + 4..end]) != expected {
            return Err(format!("corrupt PNG: CRC mismatch in {} chunk", String::from_utf8_lossy(kind)));
        }
        let body = &data[start..end];
        match kind {
            b"IHDR" => {
                if len != 13 {
                    return Err("corrupt PNG: invalid IHDR length".into());
                }
                width = u32::from_be_bytes([body[0], body[1], body[2], body[3]]);
                height = u32::from_be_bytes([body[4], body[5], body[6], body[7]]);
                bit_depth = body[8];
                color_type = body[9];
                if body[10] != 0 || body[11] != 0 {
                    return Err("unsupported PNG compression/filter method".into());
                }
                interlace = body[12];
                seen_ihdr = true;
            }
            b"PLTE" => {
                palette = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            }
            b"tRNS" => trns = body.to_vec(),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos = end + 4;
    }
    if !seen_ihdr {
        return Err("corrupt PNG: missing IHDR chunk".into());
    }
    if width == 0 || height == 0 || width > 65_535 || height > 65_535 {
        return Err(format!("unsupported PNG dimensions {}x{}", width, height));
    }
    if bit_depth != 8 && !(bit_depth == 1 || bit_depth == 2 || bit_depth == 4) {
        return Err(format!("unsupported PNG bit depth {} (8-bit and sub-byte palette/gray supported)", bit_depth));
    }
    if interlace != 0 {
        return Err("interlaced (Adam7) PNG files are not supported".into());
    }
    let channels: usize = match color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        other => return Err(format!("unsupported PNG color type {}", other)),
    };
    let pixels = (width as usize) * (height as usize);
    if pixels > 40_000_000 {
        return Err("PNG image is too large to decode safely".into());
    }
    let bits_per_pixel = channels * bit_depth as usize;
    let row_bytes = (width as usize * bits_per_pixel + 7) / 8;
    let bpp = ((bits_per_pixel + 7) / 8).max(1);
    let expected = (row_bytes + 1).checked_mul(height as usize).ok_or("PNG size overflow")?;
    let raw = zlib_decompress(&idat, expected + 1)?;
    if raw.len() < expected {
        return Err("corrupt PNG: image data is shorter than expected".into());
    }
    // Unfilter
    let mut lines = vec![0u8; row_bytes * height as usize];
    let mut prev = vec![0u8; row_bytes];
    for y in 0..height as usize {
        let f = raw[y * (row_bytes + 1)];
        let src = &raw[y * (row_bytes + 1) + 1..y * (row_bytes + 1) + 1 + row_bytes];
        let dst = &mut lines[y * row_bytes..(y + 1) * row_bytes];
        for i in 0..row_bytes {
            let a = if i >= bpp { dst[i - bpp] } else { 0 };
            let b = prev[i];
            let c = if i >= bpp { prev[i - bpp] } else { 0 };
            dst[i] = match f {
                0 => src[i],
                1 => src[i].wrapping_add(a),
                2 => src[i].wrapping_add(b),
                3 => src[i].wrapping_add(((a as u16 + b as u16) / 2) as u8),
                4 => src[i].wrapping_add(paeth(a, b, c)),
                other => return Err(format!("corrupt PNG: unknown filter type {}", other)),
            };
        }
        prev.copy_from_slice(dst);
    }
    // Convert to RGBA
    let mut out = vec![255u8; pixels * 4];
    let get_sample = |row: &[u8], x: usize, sample: usize| -> u8 {
        if bit_depth == 8 {
            row[x * channels + sample]
        } else {
            let bits = bit_depth as usize;
            let samples_per_byte = 8 / bits;
            let byte = row[x / samples_per_byte];
            let shift = 8 - bits * (x % samples_per_byte + 1);
            let mask = (1u8 << bits) - 1;
            let v = (byte >> shift) & mask;
            // scale to 0..255
            ((v as u16 * 255) / mask as u16) as u8
        }
    };
    for y in 0..height as usize {
        let row = &lines[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..width as usize {
            let o = (y * width as usize + x) * 4;
            match color_type {
                0 => {
                    let v = if bit_depth == 8 { row[x] } else { get_sample(row, x, 0) };
                    out[o] = v;
                    out[o + 1] = v;
                    out[o + 2] = v;
                }
                2 => {
                    out[o] = row[x * 3];
                    out[o + 1] = row[x * 3 + 1];
                    out[o + 2] = row[x * 3 + 2];
                }
                3 => {
                    let idx = if bit_depth == 8 {
                        row[x] as usize
                    } else {
                        // raw index, not scaled
                        let bits = bit_depth as usize;
                        let spb = 8 / bits;
                        let byte = row[x / spb];
                        let shift = 8 - bits * (x % spb + 1);
                        ((byte >> shift) & ((1u8 << bits) - 1)) as usize
                    };
                    let p = palette.get(idx).copied().ok_or("corrupt PNG: palette index out of range")?;
                    out[o] = p[0];
                    out[o + 1] = p[1];
                    out[o + 2] = p[2];
                    if let Some(a) = trns.get(idx) {
                        out[o + 3] = *a;
                    }
                }
                4 => {
                    let v = row[x * 2];
                    out[o] = v;
                    out[o + 1] = v;
                    out[o + 2] = v;
                    out[o + 3] = row[x * 2 + 1];
                }
                6 => {
                    out[o] = row[x * 4];
                    out[o + 1] = row[x * 4 + 1];
                    out[o + 2] = row[x * 4 + 2];
                    out[o + 3] = row[x * 4 + 3];
                }
                _ => unreachable!(),
            }
        }
    }
    Ok(RgbaImage { width, height, pixels: out })
}

// ---------------------------------------------------------------------------
// BMP
// ---------------------------------------------------------------------------

pub fn decode_bmp(data: &[u8]) -> Result<RgbaImage, String> {
    if data.len() < 54 || &data[0..2] != b"BM" {
        return Err("not a BMP file".into());
    }
    let pixel_offset = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;
    let dib_size = u32::from_le_bytes([data[14], data[15], data[16], data[17]]);
    if dib_size < 40 {
        return Err("unsupported BMP header (OS/2 bitmaps are not supported)".into());
    }
    let width_i = i32::from_le_bytes([data[18], data[19], data[20], data[21]]);
    let height_i = i32::from_le_bytes([data[22], data[23], data[24], data[25]]);
    let planes = u16::from_le_bytes([data[26], data[27]]);
    let bpp = u16::from_le_bytes([data[28], data[29]]);
    let compression = u32::from_le_bytes([data[30], data[31], data[32], data[33]]);
    if planes != 1 {
        return Err("corrupt BMP: planes must be 1".into());
    }
    if compression != 0 {
        return Err("compressed BMP files are not supported (only uncompressed BI_RGB)".into());
    }
    if !(bpp == 24 || bpp == 32) {
        return Err(format!("unsupported BMP bit depth {} (24 and 32 supported)", bpp));
    }
    let width = width_i.unsigned_abs();
    let height = height_i.unsigned_abs();
    let top_down = height_i < 0;
    if width == 0 || height == 0 || width > 30_000 || height > 30_000 {
        return Err("unsupported BMP dimensions".into());
    }
    let bytes_per_pixel = (bpp / 8) as usize;
    let row_size = (width as usize * bytes_per_pixel + 3) & !3;
    if pixel_offset as u64 + row_size as u64 * height as u64 > data.len() as u64 {
        return Err("corrupt BMP: pixel data is truncated".into());
    }
    let mut out = vec![255u8; width as usize * height as usize * 4];
    for y in 0..height as usize {
        let src_y = if top_down { y } else { height as usize - 1 - y };
        let row = &data[pixel_offset + src_y * row_size..];
        for x in 0..width as usize {
            let s = x * bytes_per_pixel;
            let o = (y * width as usize + x) * 4;
            out[o] = row[s + 2];
            out[o + 1] = row[s + 1];
            out[o + 2] = row[s];
            out[o + 3] = if bytes_per_pixel == 4 { row[s + 3] } else { 255 };
        }
    }
    Ok(RgbaImage { width, height, pixels: out })
}

pub fn encode_bmp(img: &RgbaImage) -> Vec<u8> {
    let w = img.width as usize;
    let h = img.height as usize;
    let row_size = w * 4; // 32-bit BGRA rows are already 4-byte aligned
    let image_size = row_size * h;
    let file_size = 54 + image_size;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(img.width as i32).to_le_bytes());
    out.extend_from_slice(&(img.height as i32).to_le_bytes()); // bottom-up
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes()); // 72 DPI
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get(x as u32, y as u32);
            out.push(p[2]);
            out.push(p[1]);
            out.push(p[0]);
            out.push(p[3]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// PPM (P6 binary / P3 ASCII RGB)
// ---------------------------------------------------------------------------

fn ppm_tokens(data: &[u8], count: usize) -> Result<(Vec<String>, usize), String> {
    let mut tokens = Vec::with_capacity(count);
    let mut i = 0usize;
    while tokens.len() < count {
        while i < data.len() && (data[i].is_ascii_whitespace() || data[i] == b'#') {
            if data[i] == b'#' {
                while i < data.len() && data[i] != b'\n' {
                    i += 1;
                }
            } else {
                i += 1;
            }
        }
        let start = i;
        while i < data.len() && !data[i].is_ascii_whitespace() && data[i] != b'#' {
            i += 1;
        }
        if i == start {
            return Err("corrupt PPM header".into());
        }
        tokens.push(String::from_utf8_lossy(&data[start..i]).into_owned());
    }
    Ok((tokens, i))
}

pub fn decode_ppm(data: &[u8]) -> Result<RgbaImage, String> {
    if data.len() < 2 || data[0] != b'P' || !matches!(data[1], b'3' | b'6') {
        return Err("not a PPM file (P6/P3 supported)".into());
    }
    let ascii = data[1] == b'3';
    let (tokens, mut pos) = ppm_tokens(&data[2..], 3)?;
    pos += 2;
    let width: u32 = tokens[0].parse().map_err(|_| "invalid PPM width")?;
    let height: u32 = tokens[1].parse().map_err(|_| "invalid PPM height")?;
    let maxval: u32 = tokens[2].parse().map_err(|_| "invalid PPM maxval")?;
    if width == 0 || height == 0 || width > 30_000 || height > 30_000 {
        return Err("unsupported PPM dimensions".into());
    }
    if maxval != 255 {
        return Err("only 8-bit PPM files (maxval 255) are supported".into());
    }
    let count = width as usize * height as usize;
    let mut out = vec![255u8; count * 4];
    if ascii {
        let (vals, _) = ppm_tokens(&data[pos..], count * 3)?;
        for i in 0..count {
            for c in 0..3 {
                let v: u16 = vals[i * 3 + c].parse().map_err(|_| "invalid PPM sample")?;
                out[i * 4 + c] = v.min(255) as u8;
            }
        }
    } else {
        // Skip exactly one whitespace byte after the header.
        if pos >= data.len() {
            return Err("corrupt PPM: missing pixel data".into());
        }
        pos += 1;
        if pos + count * 3 > data.len() {
            return Err("corrupt PPM: pixel data is truncated".into());
        }
        for i in 0..count {
            out[i * 4] = data[pos + i * 3];
            out[i * 4 + 1] = data[pos + i * 3 + 1];
            out[i * 4 + 2] = data[pos + i * 3 + 2];
        }
    }
    Ok(RgbaImage { width, height, pixels: out })
}

pub fn encode_ppm(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::with_capacity(img.pixels.len() / 4 * 3 + 32);
    out.extend_from_slice(format!("P6\n{} {}\n255\n", img.width, img.height).as_bytes());
    for p in img.pixels.chunks_exact(4) {
        out.push(p[0]);
        out.push(p[1]);
        out.push(p[2]);
    }
    out
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

pub fn resize(img: &RgbaImage, new_w: u32, new_h: u32, filter: &str) -> Result<RgbaImage, String> {
    if new_w == 0 || new_h == 0 {
        return Err("resize dimensions must be greater than zero".into());
    }
    if new_w > 20_000 || new_h > 20_000 {
        return Err("resize target is too large".into());
    }
    let w = img.width as usize;
    let h = img.height as usize;
    let mut out = vec![0u8; new_w as usize * new_h as usize * 4];
    if filter == "nearest" {
        for y in 0..new_h as usize {
            let sy = (y * h / new_h as usize).min(h - 1);
            for x in 0..new_w as usize {
                let sx = (x * w / new_w as usize).min(w - 1);
                let si = (sy * w + sx) * 4;
                let di = (y * new_w as usize + x) * 4;
                out[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
            }
        }
        return Ok(RgbaImage { width: new_w, height: new_h, pixels: out });
    }
    // Bilinear with premultiplied alpha to avoid dark fringes.
    for y in 0..new_h as usize {
        let fy = ((y as f64 + 0.5) * h as f64 / new_h as f64 - 0.5).clamp(0.0, (h - 1) as f64);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(h - 1);
        let wy = fy - y0 as f64;
        for x in 0..new_w as usize {
            let fx = ((x as f64 + 0.5) * w as f64 / new_w as f64 - 0.5).clamp(0.0, (w - 1) as f64);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(w - 1);
            let wx = fx - x0 as f64;
            let mut acc = [0.0f64; 4];
            let weights = [
                (y0 * w + x0, (1.0 - wx) * (1.0 - wy)),
                (y0 * w + x1, wx * (1.0 - wy)),
                (y1 * w + x0, (1.0 - wx) * wy),
                (y1 * w + x1, wx * wy),
            ];
            for (pi, wt) in weights {
                let p = &img.pixels[pi * 4..pi * 4 + 4];
                let a = p[3] as f64 / 255.0;
                acc[0] += p[0] as f64 * a * wt;
                acc[1] += p[1] as f64 * a * wt;
                acc[2] += p[2] as f64 * a * wt;
                acc[3] += a * wt;
            }
            let di = (y * new_w as usize + x) * 4;
            if acc[3] > 1e-9 {
                out[di] = (acc[0] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[di + 1] = (acc[1] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[di + 2] = (acc[2] / acc[3]).round().clamp(0.0, 255.0) as u8;
                out[di + 3] = (acc[3] * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    Ok(RgbaImage { width: new_w, height: new_h, pixels: out })
}

pub fn thumbnail(img: &RgbaImage, max_w: u32, max_h: u32) -> Result<RgbaImage, String> {
    if max_w == 0 || max_h == 0 {
        return Err("thumbnail bounds must be greater than zero".into());
    }
    let scale = (max_w as f64 / img.width as f64).min(max_h as f64 / img.height as f64).min(1.0);
    let nw = ((img.width as f64 * scale).round() as u32).max(1);
    let nh = ((img.height as f64 * scale).round() as u32).max(1);
    resize(img, nw, nh, "bilinear")
}

pub fn crop(img: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> Result<RgbaImage, String> {
    if w == 0 || h == 0 {
        return Err("crop width and height must be greater than zero".into());
    }
    if x as u64 + w as u64 > img.width as u64 || y as u64 + h as u64 > img.height as u64 {
        return Err(format!(
            "crop rectangle {}x{}+{}+{} is outside the {}x{} image",
            w, h, x, y, img.width, img.height
        ));
    }
    let mut out = vec![0u8; w as usize * h as usize * 4];
    for row in 0..h as usize {
        let src_start = ((y as usize + row) * img.width as usize + x as usize) * 4;
        let dst_start = row * w as usize * 4;
        out[dst_start..dst_start + w as usize * 4].copy_from_slice(&img.pixels[src_start..src_start + w as usize * 4]);
    }
    Ok(RgbaImage { width: w, height: h, pixels: out })
}

pub fn rotate(img: &RgbaImage, degrees: i32) -> Result<RgbaImage, String> {
    let deg = ((degrees % 360) + 360) % 360;
    let (w, h) = (img.width, img.height);
    match deg {
        0 => Ok(img.clone()),
        90 => {
            let mut out = RgbaImage::new(h, w, [0; 4]);
            for y in 0..h {
                for x in 0..w {
                    out.set(h - 1 - y, x, img.get(x, y));
                }
            }
            Ok(out)
        }
        180 => {
            let mut out = RgbaImage::new(w, h, [0; 4]);
            for y in 0..h {
                for x in 0..w {
                    out.set(w - 1 - x, h - 1 - y, img.get(x, y));
                }
            }
            Ok(out)
        }
        270 => {
            let mut out = RgbaImage::new(h, w, [0; 4]);
            for y in 0..h {
                for x in 0..w {
                    out.set(y, w - 1 - x, img.get(x, y));
                }
            }
            Ok(out)
        }
        other => Err(format!("rotation of {} degrees is not supported natively (use 90/180/270 or the ffmpeg backend)", other)),
    }
}

pub fn flip(img: &RgbaImage, horizontal: bool) -> RgbaImage {
    let mut out = RgbaImage::new(img.width, img.height, [0; 4]);
    for y in 0..img.height {
        for x in 0..img.width {
            let (nx, ny) = if horizontal { (img.width - 1 - x, y) } else { (x, img.height - 1 - y) };
            out.set(nx, ny, img.get(x, y));
        }
    }
    out
}

pub fn grayscale(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels.chunks_exact_mut(4) {
        let g = ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8;
        p[0] = g;
        p[1] = g;
        p[2] = g;
    }
    out
}

pub fn invert(img: &RgbaImage) -> RgbaImage {
    let mut out = img.clone();
    for p in out.pixels.chunks_exact_mut(4) {
        p[0] = 255 - p[0];
        p[1] = 255 - p[1];
        p[2] = 255 - p[2];
    }
    out
}

pub fn border(img: &RgbaImage, width: u32, color: [u8; 4]) -> Result<RgbaImage, String> {
    if width == 0 || width > 2000 {
        return Err("border width must be between 1 and 2000".into());
    }
    let nw = img.width + width * 2;
    let nh = img.height + width * 2;
    if nw > 20_000 || nh > 20_000 {
        return Err("resulting image is too large".into());
    }
    let mut out = RgbaImage::new(nw, nh, color);
    for y in 0..img.height {
        for x in 0..img.width {
            out.set(x + width, y + width, img.get(x, y));
        }
    }
    Ok(out)
}

/// Composite `top` over `base` at (x, y) using straight-alpha source-over.
pub fn overlay(base: &RgbaImage, top: &RgbaImage, x: i64, y: i64, opacity: f64) -> Result<RgbaImage, String> {
    let mut out = base.clone();
    let opacity = opacity.clamp(0.0, 1.0);
    for ty in 0..top.height as i64 {
        let dy = y + ty;
        if dy < 0 || dy >= out.height as i64 {
            continue;
        }
        for tx in 0..top.width as i64 {
            let dx = x + tx;
            if dx < 0 || dx >= out.width as i64 {
                continue;
            }
            let s = top.get(tx as u32, ty as u32);
            let sa = s[3] as f64 / 255.0 * opacity;
            if sa <= 0.0 {
                continue;
            }
            let d = out.get(dx as u32, dy as u32);
            let da = d[3] as f64 / 255.0;
            let oa = sa + da * (1.0 - sa);
            if oa <= 0.0 {
                out.set(dx as u32, dy as u32, [0, 0, 0, 0]);
                continue;
            }
            let blend = |sc: u8, dc: u8| -> u8 {
                (((sc as f64 * sa + dc as f64 * da * (1.0 - sa)) / oa).round()).clamp(0.0, 255.0) as u8
            };
            out.set(dx as u32, dy as u32, [blend(s[0], d[0]), blend(s[1], d[1]), blend(s[2], d[2]), (oa * 255.0).round() as u8]);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

pub fn to_luma(img: &RgbaImage) -> Vec<u8> {
    img.pixels
        .chunks_exact(4)
        .map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114) / 1000) as u8)
        .collect()
}

pub fn ascii_preview(img: &RgbaImage, cols: u32, rows: u32) -> Vec<String> {
    let cols = cols.clamp(8, 200);
    let rows = rows.clamp(4, 100);
    let small = resize(img, cols, rows, "nearest").unwrap_or_else(|_| img.clone());
    let luma = to_luma(&small);
    const RAMP: &[u8] = b" .:-=+*#%@";
    let mut lines = Vec::with_capacity(rows as usize);
    for y in 0..rows as usize {
        let mut line = String::with_capacity(cols as usize);
        for x in 0..cols as usize {
            let v = luma[y * cols as usize + x] as usize * (RAMP.len() - 1) / 255;
            line.push(RAMP[v] as char);
        }
        lines.push(line);
    }
    lines
}

/// Dominant colors grouped in 5-bit-per-channel buckets, sorted by pixel count.
pub fn palette(img: &RgbaImage, count: usize) -> Vec<([u8; 3], usize)> {
    let mut buckets: HashMap<u16, (u64, u64, u64, usize)> = HashMap::new();
    for p in img.pixels.chunks_exact(4) {
        if p[3] < 8 {
            continue;
        }
        let key = ((p[0] as u16 >> 3) << 10) | ((p[1] as u16 >> 3) << 5) | (p[2] as u16 >> 3);
        let e = buckets.entry(key).or_insert((0, 0, 0, 0));
        e.0 += p[0] as u64;
        e.1 += p[1] as u64;
        e.2 += p[2] as u64;
        e.3 += 1;
    }
    let mut v: Vec<([u8; 3], usize)> = buckets
        .into_values()
        .filter(|e| e.3 > 0)
        .map(|(r, g, b, n)| ([(r / n as u64) as u8, (g / n as u64) as u8, (b / n as u64) as u8], n))
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(count.max(1));
    v
}

/// Difference metric between two same-size images.
#[derive(Debug)]
pub struct ImageDiff {
    pub diff_pixels: usize,
    pub total_pixels: usize,
    pub mean_abs_diff: f64,
    pub max_channel_diff: u8,
    pub similarity: f64,
}

pub fn compare(a: &RgbaImage, b: &RgbaImage) -> Result<ImageDiff, String> {
    if a.width != b.width || a.height != b.height {
        return Err(format!(
            "image dimensions differ: {}x{} vs {}x{}",
            a.width, a.height, b.width, b.height
        ));
    }
    let total = a.pixel_count();
    let mut diff_pixels = 0usize;
    let mut sum = 0u64;
    let mut max = 0u8;
    for (pa, pb) in a.pixels.chunks_exact(4).zip(b.pixels.chunks_exact(4)) {
        let mut differs = false;
        for c in 0..4 {
            let d = pa[c].abs_diff(pb[c]);
            sum += d as u64;
            if d > max {
                max = d;
            }
            if d > 0 {
                differs = true;
            }
        }
        if differs {
            diff_pixels += 1;
        }
    }
    let mean = sum as f64 / (total.max(1) * 4) as f64;
    Ok(ImageDiff {
        diff_pixels,
        total_pixels: total,
        mean_abs_diff: mean,
        max_channel_diff: max,
        similarity: 1.0 - mean / 255.0,
    })
}

/// 64-bit difference hash (dHash): resize to 9x8 luma, compare horizontal neighbours.
pub fn dhash(img: &RgbaImage) -> u64 {
    let small = resize(img, 9, 8, "bilinear").unwrap_or_else(|_| img.clone());
    let luma = to_luma(&small);
    let mut hash = 0u64;
    let mut bit = 0u32;
    for y in 0..8usize {
        for x in 0..8usize {
            let l = luma[y * 9 + x];
            let r = luma[y * 9 + x + 1];
            if l > r {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

/// Hamming distance between two perceptual hashes (0 = identical).
pub fn hamming(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

// ---------------------------------------------------------------------------
// Tiny 5x7 bitmap font for labels / text watermarks
// ---------------------------------------------------------------------------

pub fn glyph_5x7(c: char) -> [u8; 7] {
    match c.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    }
}

pub fn draw_text(img: &mut RgbaImage, x: i64, y: i64, text: &str, color: [u8; 4], scale: u32) {
    let scale = scale.max(1);
    let mut cursor = x;
    for ch in text.chars() {
        let glyph = glyph_5x7(ch);
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5u32 {
                if bits & (0x10 >> col) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = cursor + (col as i64) * scale as i64 + sx as i64;
                            let py = y + (row as i64) * scale as i64 + sy as i64;
                            if px >= 0 && py >= 0 && px < img.width as i64 && py < img.height as i64 {
                                img.set(px as u32, py as u32, color);
                            }
                        }
                    }
                }
            }
        }
        cursor += 6 * scale as i64;
    }
}

/// Compose a grid of thumbnails (contact sheet).
pub fn contact_sheet(images: &[RgbaImage], cell_w: u32, cell_h: u32, cols: u32, bg: [u8; 4]) -> Result<RgbaImage, String> {
    if images.is_empty() {
        return Err("contact sheet needs at least one image".into());
    }
    if cell_w == 0 || cell_h == 0 || cell_w > 4000 || cell_h > 4000 {
        return Err("contact sheet cell size must be between 1 and 4000".into());
    }
    let n = images.len() as u32;
    let cols = if cols == 0 { (n as f64).sqrt().ceil() as u32 } else { cols };
    let cols = cols.max(1);
    let rows = (n + cols - 1) / cols;
    let sheet_w = cols.checked_mul(cell_w).filter(|v| *v <= 20_000).ok_or("contact sheet is too wide")?;
    let sheet_h = rows.checked_mul(cell_h).filter(|v| *v <= 20_000).ok_or("contact sheet is too tall")?;
    let mut sheet = RgbaImage::new(sheet_w, sheet_h, bg);
    for (i, img) in images.iter().enumerate() {
        let thumb = thumbnail(img, cell_w.saturating_sub(8).max(1), cell_h.saturating_sub(8).max(1))?;
        let cx = (i as u32 % cols) * cell_w;
        let cy = (i as u32 / cols) * cell_h;
        let ox = cx + (cell_w - thumb.width) / 2;
        let oy = cy + (cell_h - thumb.height) / 2;
        let composed = overlay(&sheet, &thumb, ox as i64, oy as i64, 1.0)?;
        sheet = composed;
    }
    Ok(sheet)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> RgbaImage {
        let mut img = RgbaImage::new(16, 12, [10, 20, 30, 255]);
        for y in 0..12 {
            for x in 0..16 {
                img.set(x, y, [(x * 16) as u8, (y * 20) as u8, 128, 255]);
            }
        }
        img
    }

    #[test]
    fn png_roundtrip_opaque_and_alpha() {
        let img = sample();
        let png = encode_png(&img);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        let dec = decode_png(&png).unwrap();
        assert_eq!(dec, img);
        let mut alpha = img.clone();
        alpha.set(3, 4, [200, 100, 50, 64]);
        alpha.set(15, 11, [0, 0, 0, 0]);
        let png2 = encode_png(&alpha);
        let dec2 = decode_png(&png2).unwrap();
        assert_eq!(dec2, alpha);
        assert!(decode_png(b"not a png").is_err());
        // corrupt CRC
        let mut bad = png.clone();
        let n = bad.len();
        bad[n - 20] ^= 0xff;
        assert!(decode_png(&bad).is_err());
    }

    #[test]
    fn bmp_and_ppm_roundtrip() {
        let img = sample();
        let bmp = encode_bmp(&img);
        assert_eq!(decode_bmp(&bmp).unwrap(), img);
        let ppm = encode_ppm(&img);
        assert_eq!(decode_ppm(&ppm).unwrap(), img);
        assert_eq!(decode(&png_bytes(&img)).unwrap().1, ImageFormat::Png);
        assert!(decode(b"GIF89a...").is_err());
    }

    fn png_bytes(img: &RgbaImage) -> Vec<u8> {
        encode(img, ImageFormat::Png).unwrap()
    }

    #[test]
    fn resize_crop_rotate_flip() {
        let img = sample();
        let r = resize(&img, 8, 6, "bilinear").unwrap();
        assert_eq!((r.width, r.height), (8, 6));
        let rn = resize(&img, 32, 24, "nearest").unwrap();
        assert_eq!(rn.get(0, 0), img.get(0, 0));
        let t = thumbnail(&img, 8, 8).unwrap();
        assert_eq!((t.width, t.height), (8, 6));
        let c = crop(&img, 2, 3, 4, 5).unwrap();
        assert_eq!(c.get(0, 0), img.get(2, 3));
        assert!(crop(&img, 14, 0, 4, 4).is_err());
        let rot = rotate(&img, 90).unwrap();
        assert_eq!((rot.width, rot.height), (12, 16));
        assert_eq!(rot.get(11, 0), img.get(0, 0));
        assert_eq!(rotate(&rotate(&img, 90).unwrap(), 90).unwrap(), rotate(&img, 180).unwrap());
        assert_eq!(rotate(&img, 360).unwrap(), img);
        assert!(rotate(&img, 45).is_err());
        let f = flip(&img, true);
        assert_eq!(f.get(15, 0), img.get(0, 0));
        let fv = flip(&img, false);
        assert_eq!(fv.get(0, 11), img.get(0, 0));
    }

    #[test]
    fn border_overlay_text() {
        let img = sample();
        let b = border(&img, 2, [255, 255, 255, 255]).unwrap();
        assert_eq!((b.width, b.height), (20, 16));
        assert_eq!(b.get(0, 0), [255, 255, 255, 255]);
        assert_eq!(b.get(2, 2), img.get(0, 0));
        let stamp = RgbaImage::new(4, 4, [255, 0, 0, 255]);
        let o = overlay(&img, &stamp, 2, 2, 1.0).unwrap();
        assert_eq!(o.get(2, 2), [255, 0, 0, 255]);
        assert_eq!(o.get(8, 8), img.get(8, 8));
        let mut text_img = RgbaImage::new(40, 16, [0, 0, 0, 255]);
        draw_text(&mut text_img, 1, 1, "HI 42", [255, 255, 255, 255], 1);
        assert!(text_img.pixels.chunks_exact(4).any(|p| p[0] == 255));
    }

    #[test]
    fn analysis_palette_diff_hash() {
        let mut img = RgbaImage::new(10, 10, [255, 0, 0, 255]);
        for y in 0..5 {
            for x in 0..10 {
                img.set(x, y, [0, 0, 255, 255]);
            }
        }
        let pal = palette(&img, 2);
        assert_eq!(pal.len(), 2);
        assert_eq!(pal[0].0, [0, 0, 255]);
        assert_eq!(pal[0].1, 50);
        let mut other = img.clone();
        other.set(0, 0, [1, 2, 3, 255]);
        let d = compare(&img, &other).unwrap();
        assert_eq!(d.diff_pixels, 1);
        assert_eq!(d.total_pixels, 100);
        assert!(d.similarity > 0.99);
        assert!(compare(&img, &sample()).is_err());
        assert_eq!(dhash(&img), dhash(&img.clone()));
        assert_eq!(hamming(dhash(&img), dhash(&img)), 0);
        let gray = grayscale(&img);
        assert!(gray.get(0, 0)[0] == gray.get(0, 0)[1]);
        let inv = invert(&img);
        assert_eq!(inv.get(0, 0)[0], 255 - img.get(0, 0)[0]);
        let preview = ascii_preview(&img, 20, 10);
        assert_eq!(preview.len(), 10);
    }

    #[test]
    fn sheet_layout() {
        let imgs: Vec<RgbaImage> = (0..3).map(|_| sample()).collect();
        let sheet = contact_sheet(&imgs, 40, 30, 2, [0, 0, 0, 255]).unwrap();
        assert_eq!((sheet.width, sheet.height), (80, 60));
        assert!(contact_sheet(&[], 10, 10, 0, [0; 4]).is_err());
    }
}
