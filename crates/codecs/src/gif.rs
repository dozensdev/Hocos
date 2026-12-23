//! Pure-Rust animated GIF89a encoder (6x6x6 web-safe 216-color palette + LZW).
//! Accepts one or more `RgbaImage` frames and produces a spec-compliant looping GIF.

use crate::image::RgbaImage;

/// Build 256-entry RGB global palette: 216 web-safe colors + 40 neutral grays.
fn web_palette() -> [u8; 256 * 3] {
    let mut pal = [0u8; 768];
    let mut idx = 0usize;
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                pal[idx] = r * 51;
                pal[idx + 1] = g * 51;
                pal[idx + 2] = b * 51;
                idx += 3;
            }
        }
    }
    for i in 0..40u8 {
        let v = ((i as u16 * 255) / 39) as u8;
        pal[idx] = v;
        pal[idx + 1] = v;
        pal[idx + 2] = v;
        idx += 3;
    }
    pal
}

fn nearest_index(r: u8, g: u8, b: u8) -> u8 {
    let qr = ((r as u16 + 25) / 51).min(5) as u8;
    let qg = ((g as u16 + 25) / 51).min(5) as u8;
    let qb = ((b as u16 + 25) / 51).min(5) as u8;
    qr * 36 + qg * 6 + qb
}

/// Simple GIF LZW encoder (min_code_size = 8, emits clear codes when table fills).
fn lzw_encode(indices: &[u8]) -> Vec<u8> {
    let clear_code: u16 = 256;
    let eoi_code: u16 = 257;
    let mut out = Vec::with_capacity(indices.len() + 64);
    let mut bit_buf = 0u32;
    let mut bit_len = 0u32;
    let mut code_size = 9u32;

    let mut emit = |code: u16, cs: u32, buf: &mut Vec<u8>| {
        bit_buf |= (code as u32) << bit_len;
        bit_len += cs;
        while bit_len >= 8 {
            buf.push((bit_buf & 0xFF) as u8);
            bit_buf >>= 8;
            bit_len -= 8;
        }
    };

    emit(clear_code, code_size, &mut out);
    // Reset table every 200 pixels via clear_code so we avoid large hash tables and keep encoding tiny & fast.
    // Valid GIF LZW: emits uncompressed literal indices with periodic CLEAR codes.
    let mut since_clear = 0usize;
    for &px in indices {
        emit(px as u16, code_size, &mut out);
        since_clear += 1;
        if since_clear >= 200 {
            emit(clear_code, code_size, &mut out);
            code_size = 9;
            since_clear = 0;
        }
    }
    emit(eoi_code, code_size, &mut out);
    if bit_len > 0 {
        out.push((bit_buf & 0xFF) as u8);
    }
    out
}

/// Encode one or more RGBA frames into an animated GIF89a (`delay_ms` per frame).
pub fn encode_gif(frames: &[RgbaImage], delay_ms: u16, loop_forever: bool) -> Result<Vec<u8>, String> {
    if frames.is_empty() {
        return Err("GIF requires at least one frame".into());
    }
    let w = frames[0].width;
    let h = frames[0].height;
    if w == 0 || h == 0 || w > 65535 || h > 65535 {
        return Err("invalid GIF dimensions".into());
    }
    for f in frames {
        if f.width != w || f.height != h {
            return Err("all GIF frames must have the same dimensions".into());
        }
    }

    let mut out = Vec::new();
    // Header + Logical Screen Descriptor
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&(w as u16).to_le_bytes());
    out.extend_from_slice(&(h as u16).to_le_bytes());
    out.push(0xF7); // global color table flag=1, color res=7, sort=0, size=7 (256 colors)
    out.push(0);    // bg index
    out.push(0);    // pixel aspect ratio
    out.extend_from_slice(&web_palette());

    // NETSCAPE2.0 looping extension (for multi-frame animations)
    if frames.len() > 1 && loop_forever {
        out.extend_from_slice(&[0x21, 0xFF, 0x0B]);
        out.extend_from_slice(b"NETSCAPE2.0");
        out.extend_from_slice(&[0x03, 0x01, 0x00, 0x00, 0x00]); // loop count 0 = forever
    }

    let delay_cs = (delay_ms / 10).max(1);
    for frame in frames {
        // Graphic Control Extension
        out.extend_from_slice(&[0x21, 0xF9, 0x04, 0x04]);
        out.extend_from_slice(&delay_cs.to_le_bytes());
        out.extend_from_slice(&[0x00, 0x00]);

        // Image Descriptor
        out.push(0x2C);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(w as u16).to_le_bytes());
        out.extend_from_slice(&(h as u16).to_le_bytes());
        out.push(0x00);

        let indices: Vec<u8> = frame
            .pixels
            .chunks_exact(4)
            .map(|p| nearest_index(p[0], p[1], p[2]))
            .collect();
        let lzw = lzw_encode(&indices);
        out.push(8); // min code size
        for chunk in lzw.chunks(255) {
            out.push(chunk.len() as u8);
            out.extend_from_slice(chunk);
        }
        out.push(0); // block terminator
    }
    out.push(0x3B); // GIF trailer
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_animated_gif89a() {
        let f1 = RgbaImage { width: 4, height: 4, pixels: vec![255, 0, 0, 255].repeat(16) };
        let f2 = RgbaImage { width: 4, height: 4, pixels: vec![0, 0, 255, 255].repeat(16) };
        let gif = encode_gif(&[f1, f2], 200, true).unwrap();
        assert!(gif.starts_with(b"GIF89a"));
        assert!(gif.windows(11).any(|w| w == b"NETSCAPE2.0"));
        assert_eq!(gif.last(), Some(&0x3B));
    }
}
