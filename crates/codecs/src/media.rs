//! Native pure-Rust audio/video header metadata reader:
//! - MP3 (ID3v1 / ID3v2 text frames + MPEG frame header bitrate/sample rate/duration)
//! - FLAC (`STREAMINFO` + `VORBIS_COMMENT` tags)
//! - MP4 / MOV (`moov`/`mvhd` duration + `tkhd` video dimensions)

use hocos_core::json::{obj, Value};

fn be_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*b.get(off)?, *b.get(off + 1)?, *b.get(off + 2)?, *b.get(off + 3)?]))
}

fn be_u64(b: &[u8], off: usize) -> Option<u64> {
    let s = b.get(off..off + 8)?;
    Some(u64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

fn synchsafe(b: &[u8]) -> usize {
    (((b[0] & 0x7F) as usize) << 21)
        | (((b[1] & 0x7F) as usize) << 14)
        | (((b[2] & 0x7F) as usize) << 7)
        | ((b[3] & 0x7F) as usize)
}

fn decode_id3_text(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let enc = raw[0];
    let body = &raw[1..];
    let s = match enc {
        0 | 3 => String::from_utf8_lossy(body).into_owned(),
        1 | 2 => {
            let mut u16s = Vec::with_capacity(body.len() / 2);
            let le = body.starts_with(&[0xFF, 0xFE]);
            let start = if body.starts_with(&[0xFF, 0xFE]) || body.starts_with(&[0xFE, 0xFF]) { 2 } else { 0 };
            let mut i = start;
            while i + 1 < body.len() {
                let code = if le {
                    u16::from_le_bytes([body[i], body[i + 1]])
                } else {
                    u16::from_be_bytes([body[i], body[i + 1]])
                };
                if code == 0 {
                    break;
                }
                u16s.push(code);
                i += 2;
            }
            String::from_utf16_lossy(&u16s)
        }
        _ => String::from_utf8_lossy(raw).into_owned(),
    };
    s.trim_matches('\0').trim().to_string()
}

pub fn mp3_info(data: &[u8]) -> Result<Value, String> {
    let mut off = 0usize;
    let mut tags: Vec<(String, Value)> = Vec::new();
    if data.len() >= 10 && &data[..3] == b"ID3" {
        let ver = data[3];
        let tag_size = synchsafe(&data[6..10]);
        let end = (10 + tag_size).min(data.len());
        let mut p = 10usize;
        while p + 10 <= end && (ver == 3 || ver == 4) {
            let id = &data[p..p + 4];
            if id == [0, 0, 0, 0] {
                break;
            }
            let fsize = if ver == 4 {
                synchsafe(&data[p + 4..p + 8])
            } else {
                be_u32(data, p + 4).unwrap_or(0) as usize
            };
            let body_start = p + 10;
            let body_end = body_start.saturating_add(fsize).min(end);
            if fsize == 0 || body_end <= body_start {
                break;
            }
            let key = match id {
                b"TIT2" => Some("title"),
                b"TPE1" => Some("artist"),
                b"TALB" => Some("album"),
                b"TYER" | b"TDRC" => Some("year"),
                b"TCON" => Some("genre"),
                b"TRCK" => Some("track"),
                _ => None,
            };
            if let Some(k) = key {
                let val = decode_id3_text(&data[body_start..body_end]);
                if !val.is_empty() {
                    tags.push((k.to_string(), Value::from(val)));
                }
            }
            p = body_end;
        }
        off = end;
    }

    // ID3v1 fallback at EOF
    if tags.is_empty() && data.len() >= 128 && &data[data.len() - 128..data.len() - 125] == b"TAG" {
        let t = &data[data.len() - 128..];
        let field = |a: usize, b: usize| String::from_utf8_lossy(&t[a..b]).trim_matches('\0').trim().to_string();
        for (k, v) in [("title", field(3, 33)), ("artist", field(33, 63)), ("album", field(63, 93)), ("year", field(93, 97))] {
            if !v.is_empty() {
                tags.push((k.to_string(), Value::from(v)));
            }
        }
    }

    // Find first MPEG Layer III frame sync header
    let mut sample_rate = 0u32;
    let mut bitrate_kbps = 0u32;
    let mut channels = 0u16;
    let br_v1_l3 = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
    let br_v2_l3 = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];
    let sr_v1 = [44100u32, 48000, 32000, 0];
    let sr_v2 = [22050u32, 24000, 16000, 0];
    let sr_v25 = [11025u32, 12000, 8000, 0];

    let mut i = off;
    while i + 4 <= data.len() {
        if data[i] == 0xFF && (data[i + 1] & 0xE0) == 0xE0 {
            let ver_bits = (data[i + 1] >> 3) & 0x03;
            let layer_bits = (data[i + 1] >> 1) & 0x03;
            let br_idx = ((data[i + 2] >> 4) & 0x0F) as usize;
            let sr_idx = ((data[i + 2] >> 2) & 0x03) as usize;
            let ch_mode = (data[i + 3] >> 6) & 0x03;
            if ver_bits != 1 && layer_bits == 1 && br_idx != 0 && br_idx != 15 && sr_idx != 3 {
                sample_rate = match ver_bits {
                    3 => sr_v1[sr_idx],
                    2 => sr_v2[sr_idx],
                    _ => sr_v25[sr_idx],
                };
                bitrate_kbps = if ver_bits == 3 { br_v1_l3[br_idx] } else { br_v2_l3[br_idx] };
                channels = if ch_mode == 3 { 1 } else { 2 };
                break;
            }
        }
        i += 1;
    }
    if sample_rate == 0 {
        return Err("not a valid MP3 file (no MPEG Layer III frame header found)".into());
    }
    let audio_bytes = data.len().saturating_sub(i) as f64;
    let duration_secs = if bitrate_kbps > 0 { audio_bytes * 8.0 / (bitrate_kbps as f64 * 1000.0) } else { 0.0 };
    Ok(obj(vec![
        ("format", Value::from("mp3")),
        ("backend", Value::from("native")),
        ("sample_rate", Value::from(sample_rate)),
        ("channels", Value::from(channels)),
        ("bitrate_kbps", Value::from(bitrate_kbps)),
        ("duration_secs", Value::float((duration_secs * 1000.0).round() / 1000.0)),
        ("tags", Value::obj_owned(tags)),
    ]))
}

pub fn flac_info(data: &[u8]) -> Result<Value, String> {
    if data.len() < 42 || &data[..4] != b"fLaC" {
        return Err("not a valid FLAC file".into());
    }
    let mut pos = 4usize;
    let mut sample_rate = 0u32;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut total_samples = 0u64;
    let mut tags: Vec<(String, Value)> = Vec::new();

    while pos + 4 <= data.len() {
        let hdr = data[pos];
        let is_last = (hdr & 0x80) != 0;
        let btype = hdr & 0x7F;
        let len = ((data[pos + 1] as usize) << 16) | ((data[pos + 2] as usize) << 8) | (data[pos + 3] as usize);
        let body_start = pos + 4;
        let body_end = body_start.saturating_add(len).min(data.len());
        let body = &data[body_start..body_end];

        if btype == 0 && body.len() >= 18 {
            // STREAMINFO
            sample_rate = ((body[10] as u32) << 12) | ((body[11] as u32) << 4) | ((body[12] as u32) >> 4);
            channels = (((body[12] >> 1) & 0x07) + 1) as u16;
            bits = ((((body[12] & 1) as u16) << 4) | ((body[13] as u16) >> 4)) + 1;
            total_samples = (((body[13] & 0x0F) as u64) << 32)
                | ((body[14] as u64) << 24)
                | ((body[15] as u64) << 16)
                | ((body[16] as u64) << 8)
                | (body[17] as u64);
        } else if btype == 4 && body.len() >= 8 {
            // VORBIS_COMMENT (little-endian lengths)
            let vlen = u32::from_le_bytes([body[0], body[1], body[2], body[3]]) as usize;
            let mut p = 4usize.saturating_add(vlen);
            if p + 4 <= body.len() {
                let count = u32::from_le_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as usize;
                p += 4;
                for _ in 0..count.min(256) {
                    if p + 4 > body.len() {
                        break;
                    }
                    let clen = u32::from_le_bytes([body[p], body[p + 1], body[p + 2], body[p + 3]]) as usize;
                    p += 4;
                    if p + clen > body.len() {
                        break;
                    }
                    let s = String::from_utf8_lossy(&body[p..p + clen]);
                    if let Some((k, v)) = s.split_once('=') {
                        tags.push((k.to_ascii_lowercase(), Value::from(v)));
                    }
                    p += clen;
                }
            }
        }
        pos = body_end;
        if is_last {
            break;
        }
    }
    if sample_rate == 0 {
        return Err("corrupt FLAC: missing STREAMINFO block".into());
    }
    let duration_secs = total_samples as f64 / sample_rate as f64;
    Ok(obj(vec![
        ("format", Value::from("flac")),
        ("backend", Value::from("native")),
        ("sample_rate", Value::from(sample_rate)),
        ("channels", Value::from(channels)),
        ("bits", Value::from(bits)),
        ("total_samples", Value::from(total_samples)),
        ("duration_secs", Value::float((duration_secs * 1000.0).round() / 1000.0)),
        ("tags", Value::obj_owned(tags)),
    ]))
}

fn scan_mp4_atoms(data: &[u8], start: usize, end: usize, duration: &mut Option<f64>, dims: &mut Option<(u32, u32)>, depth: usize) {
    if depth > 8 {
        return;
    }
    let mut pos = start;
    while pos + 8 <= end {
        let raw_size = be_u32(data, pos).unwrap_or(0) as usize;
        let kind = &data[pos + 4..pos + 8];
        let (hdr_len, atom_size) = if raw_size == 1 && pos + 16 <= end {
            (16usize, be_u64(data, pos + 8).unwrap_or(0) as usize)
        } else if raw_size == 0 {
            (8usize, end - pos)
        } else {
            (8usize, raw_size)
        };
        if atom_size < hdr_len || pos + atom_size > end {
            break;
        }
        let body = &data[pos + hdr_len..pos + atom_size];
        match kind {
            b"moov" | b"trak" => scan_mp4_atoms(data, pos + hdr_len, pos + atom_size, duration, dims, depth + 1),
            b"mvhd" if body.len() >= 20 => {
                let ver = body[0];
                let (ts, dur) = if ver == 1 && body.len() >= 32 {
                    (be_u32(body, 20).unwrap_or(0) as f64, be_u64(body, 24).unwrap_or(0) as f64)
                } else {
                    (be_u32(body, 12).unwrap_or(0) as f64, be_u32(body, 16).unwrap_or(0) as f64)
                };
                if ts > 0.0 {
                    *duration = Some(dur / ts);
                }
            }
            b"tkhd" if body.len() >= 84 => {
                let ver = body[0];
                let w_off = if ver == 1 { 88 } else { 76 };
                if w_off + 8 <= body.len() {
                    let w = be_u32(body, w_off).unwrap_or(0) >> 16;
                    let h = be_u32(body, w_off + 4).unwrap_or(0) >> 16;
                    if w > 0 && h > 0 {
                        *dims = Some((w, h));
                    }
                }
            }
            _ => {}
        }
        pos += atom_size;
    }
}

pub fn mp4_info(data: &[u8]) -> Result<Value, String> {
    if data.len() < 12 || &data[4..8] != b"ftyp" {
        return Err("not a valid MP4/MOV file (missing ftyp box)".into());
    }
    let brand = String::from_utf8_lossy(&data[8..12]).trim().to_string();
    let mut duration = None;
    let mut dims = None;
    scan_mp4_atoms(data, 0, data.len(), &mut duration, &mut dims, 0);
    let mut pairs = vec![
        ("format", Value::from("mp4")),
        ("brand", Value::from(brand)),
        ("backend", Value::from("native")),
        ("bytes", Value::from(data.len())),
        ("duration_secs", duration.map(|d| Value::float((d * 1000.0).round() / 1000.0)).unwrap_or(Value::Null)),
    ];
    if let Some((w, h)) = dims {
        pairs.push(("width", Value::from(w)));
        pairs.push(("height", Value::from(h)));
    }
    Ok(obj(pairs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flac_streaminfo() {
        let mut d = b"fLaC".to_vec();
        d.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]); // last=1, STREAMINFO, len=34
        let mut si = vec![0u8; 34];
        // 44100 Hz (0x0AC44), 2 ch (bits 1), 16 bps (bits 15), 44100 samples
        let sr = 44100u32;
        si[10] = (sr >> 12) as u8;
        si[11] = ((sr >> 4) & 0xFF) as u8;
        si[12] = (((sr & 0x0F) as u8) << 4) | (1 << 1) | 0; // ch=2, bps high=0
        si[13] = (15u8 << 4) | 0; // bps=16
        si[14..18].copy_from_slice(&44100u32.to_be_bytes());
        d.extend_from_slice(&si);
        let v = flac_info(&d).unwrap();
        assert_eq!(v.get("sample_rate").and_then(|x| x.as_u64()), Some(44100));
        assert_eq!(v.get("channels").and_then(|x| x.as_u64()), Some(2));
        assert_eq!(v.get("bits").and_then(|x| x.as_u64()), Some(16));
        assert_eq!(v.get("duration_secs").and_then(|x| x.as_f64()), Some(1.0));
    }

    #[test]
    fn parses_mp4_ftyp_and_mvhd() {
        let mut d = Vec::new();
        d.extend_from_slice(&16u32.to_be_bytes());
        d.extend_from_slice(b"ftypisom");
        d.extend_from_slice(&0u32.to_be_bytes());
        // moov containing mvhd (ver 0, 100 bytes body)
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes()); // timescale
        mvhd[16..20].copy_from_slice(&5000u32.to_be_bytes()); // duration = 5s
        let mut moov = Vec::new();
        moov.extend_from_slice(&(8u32 + mvhd.len() as u32).to_be_bytes());
        moov.extend_from_slice(b"mvhd");
        moov.extend_from_slice(&mvhd);
        d.extend_from_slice(&(8u32 + moov.len() as u32).to_be_bytes());
        d.extend_from_slice(b"moov");
        d.extend_from_slice(&moov);
        let v = mp4_info(&d).unwrap();
        assert_eq!(v.get("brand").and_then(|x| x.as_str()), Some("isom"));
        assert_eq!(v.get("duration_secs").and_then(|x| x.as_f64()), Some(5.0));
    }
}
