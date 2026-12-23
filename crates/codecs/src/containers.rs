//! Pure-Rust AVI (RIFF) and MKV/WebM (EBML) container header metadata parsers.

use hocos_core::json::{obj, Value};

fn le_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(off)?, *b.get(off + 1)?]))
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(off)?, *b.get(off + 1)?, *b.get(off + 2)?, *b.get(off + 3)?]))
}

// ---------------------------------------------------------------------------
// AVI (RIFF)
// ---------------------------------------------------------------------------

pub fn avi_info(data: &[u8]) -> Result<Value, String> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"AVI " {
        return Err("not a valid AVI file (missing RIFF/AVI header)".into());
    }
    let mut width = 0u32;
    let mut height = 0u32;
    let mut fps = 0.0f64;
    let mut duration_secs = 0.0f64;
    let mut total_frames = 0u32;
    let mut streams: Vec<Value> = Vec::new();
    let mut cur_stream_type = String::new();
    let mut cur_codec = String::new();

    fn walk_avi(
        b: &[u8],
        start: usize,
        end: usize,
        width: &mut u32,
        height: &mut u32,
        fps: &mut f64,
        duration_secs: &mut f64,
        total_frames: &mut u32,
        streams: &mut Vec<Value>,
        cur_type: &mut String,
        cur_codec: &mut String,
    ) {
        let mut p = start;
        while p + 8 <= end {
            let id = &b[p..p + 4];
            let sz = le_u32(b, p + 4).unwrap_or(0) as usize;
            let body_start = p + 8;
            let body_end = body_start.saturating_add(sz).min(end);
            if id == b"LIST" && body_start + 4 <= body_end {
                walk_avi(b, body_start + 4, body_end, width, height, fps, duration_secs, total_frames, streams, cur_type, cur_codec);
            } else if id == b"avih" && body_end - body_start >= 40 {
                let h = &b[body_start..body_end];
                let us_per_frame = le_u32(h, 0).unwrap_or(0);
                let frames = le_u32(h, 16).unwrap_or(0);
                *width = le_u32(h, 32).unwrap_or(0);
                *height = le_u32(h, 36).unwrap_or(0);
                *total_frames = frames;
                if us_per_frame > 0 {
                    *fps = 1_000_000.0 / us_per_frame as f64;
                    *duration_secs = (frames as f64 * us_per_frame as f64) / 1_000_000.0;
                }
            } else if id == b"strh" && body_end - body_start >= 8 {
                let h = &b[body_start..body_end];
                *cur_type = String::from_utf8_lossy(&h[0..4]).trim().to_string();
                *cur_codec = String::from_utf8_lossy(&h[4..8]).trim_matches('\0').trim().to_string();
                streams.push(obj(vec![
                    ("type", Value::from(cur_type.as_str())),
                    ("codec", Value::from(cur_codec.as_str())),
                ]));
            } else if id == b"strf" && cur_type == "auds" && body_end - body_start >= 14 {
                let h = &b[body_start..body_end];
                let ch = le_u16(h, 2).unwrap_or(0);
                let sr = le_u32(h, 4).unwrap_or(0);
                if let Some(Value::Obj(ref mut pairs)) = streams.last_mut() {
                    pairs.push(("channels".into(), Value::from(ch)));
                    pairs.push(("sample_rate".into(), Value::from(sr)));
                }
            }
            p = body_start.saturating_add(sz).saturating_add(sz & 1);
        }
    }

    walk_avi(
        data,
        12,
        data.len(),
        &mut width,
        &mut height,
        &mut fps,
        &mut duration_secs,
        &mut total_frames,
        &mut streams,
        &mut cur_stream_type,
        &mut cur_codec,
    );

    Ok(obj(vec![
        ("format", Value::from("avi")),
        ("backend", Value::from("native")),
        ("bytes", Value::from(data.len())),
        ("width", Value::from(width)),
        ("height", Value::from(height)),
        ("fps", Value::float((fps * 1000.0).round() / 1000.0)),
        ("frames", Value::from(total_frames)),
        ("duration_secs", Value::float((duration_secs * 1000.0).round() / 1000.0)),
        ("streams", Value::Arr(streams)),
    ]))
}

// ---------------------------------------------------------------------------
// MKV / WebM (EBML)
// ---------------------------------------------------------------------------

fn read_vint(b: &[u8], off: usize, keep_marker: bool) -> Option<(u64, usize)> {
    let first = *b.get(off)?;
    if first == 0 {
        return None;
    }
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || off + len > b.len() {
        return None;
    }
    let mut val = if keep_marker {
        first as u64
    } else {
        (first & (0xFFu8 >> len)) as u64
    };
    for i in 1..len {
        val = (val << 8) | (b[off + i] as u64);
    }
    Some((val, len))
}

fn read_uint(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |acc, &x| (acc << 8) | x as u64)
}

fn read_float(b: &[u8]) -> f64 {
    match b.len() {
        4 => f32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64,
        8 => f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        _ => 0.0,
    }
}

pub fn mkv_info(data: &[u8]) -> Result<Value, String> {
    if data.len() < 4 || &data[..4] != &[0x1A, 0x45, 0xDF, 0xA3] {
        return Err("not a valid MKV/WebM file (missing EBML header)".into());
    }
    let mut doc_type = String::from("matroska");
    let mut tc_scale = 1_000_000u64;
    let mut raw_dur = 0.0f64;
    let mut width = 0u64;
    let mut height = 0u64;
    let mut sample_rate = 0.0f64;
    let mut channels = 0u64;
    let mut codecs: Vec<Value> = Vec::new();

    fn walk_ebml(
        b: &[u8],
        start: usize,
        end: usize,
        depth: usize,
        doc_type: &mut String,
        tc_scale: &mut u64,
        raw_dur: &mut f64,
        width: &mut u64,
        height: &mut u64,
        sample_rate: &mut f64,
        channels: &mut u64,
        codecs: &mut Vec<Value>,
    ) {
        if depth > 6 {
            return;
        }
        let mut p = start;
        while p < end {
            let Some((id, id_len)) = read_vint(b, p, true) else { break };
            let Some((sz, sz_len)) = read_vint(b, p + id_len, false) else { break };
            let body_start = p + id_len + sz_len;
            let body_end = if sz == (1u64 << (7 * sz_len)) - 1 {
                end // unknown-size EBML master (common for Segment)
            } else {
                body_start.saturating_add(sz as usize).min(end)
            };
            let body = &b[body_start..body_end];
            match id {
                // Master containers
                0x1A45DFA3 | 0x18538067 | 0x1549A966 | 0x1654AE6B | 0xAE | 0xE0 | 0xE1 => {
                    walk_ebml(b, body_start, body_end, depth + 1, doc_type, tc_scale, raw_dur, width, height, sample_rate, channels, codecs);
                }
                0x4282 => *doc_type = String::from_utf8_lossy(body).trim_matches('\0').to_string(),
                0x2AD7B1 => *tc_scale = read_uint(body),
                0x4489 => *raw_dur = read_float(body),
                0x86 => codecs.push(Value::from(String::from_utf8_lossy(body).trim_matches('\0').to_string())),
                0xB0 => *width = read_uint(body),
                0xBA => *height = read_uint(body),
                0xB5 => *sample_rate = read_float(body),
                0x9F => *channels = read_uint(body),
                _ => {}
            }
            if body_end <= p {
                break;
            }
            p = body_end;
        }
    }

    walk_ebml(
        data,
        0,
        data.len().min(4 * 1024 * 1024),
        0,
        &mut doc_type,
        &mut tc_scale,
        &mut raw_dur,
        &mut width,
        &mut height,
        &mut sample_rate,
        &mut channels,
        &mut codecs,
    );
    let dur_secs = (raw_dur * tc_scale as f64) / 1_000_000_000.0;
    let mut pairs = vec![
        ("format", Value::from(doc_type.as_str())),
        ("backend", Value::from("native")),
        ("bytes", Value::from(data.len())),
        ("duration_secs", Value::float((dur_secs * 1000.0).round() / 1000.0)),
        ("codecs", Value::Arr(codecs)),
    ];
    if width > 0 {
        pairs.push(("width", Value::from(width)));
        pairs.push(("height", Value::from(height)));
    }
    if sample_rate > 0.0 {
        pairs.push(("sample_rate", Value::float(sample_rate)));
        pairs.push(("channels", Value::from(channels)));
    }
    Ok(obj(pairs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avi_header() {
        let mut d = Vec::new();
        d.extend_from_slice(b"RIFF");
        d.extend_from_slice(&0u32.to_le_bytes());
        d.extend_from_slice(b"AVI ");
        let mut avih = vec![0u8; 56];
        avih[0..4].copy_from_slice(&40000u32.to_le_bytes()); // 25 fps
        avih[16..20].copy_from_slice(&250u32.to_le_bytes()); // 10s
        avih[32..36].copy_from_slice(&1280u32.to_le_bytes());
        avih[36..40].copy_from_slice(&720u32.to_le_bytes());
        d.extend_from_slice(b"avih");
        d.extend_from_slice(&(avih.len() as u32).to_le_bytes());
        d.extend_from_slice(&avih);
        let v = avi_info(&d).unwrap();
        assert_eq!(v.get("width").and_then(|x| x.as_u64()), Some(1280));
        assert_eq!(v.get("height").and_then(|x| x.as_u64()), Some(720));
        assert_eq!(v.get("fps").and_then(|x| x.as_f64()), Some(25.0));
        assert_eq!(v.get("duration_secs").and_then(|x| x.as_f64()), Some(10.0));
    }

    #[test]
    fn parses_webm_ebml_header() {
        // EBML header containing DocType = "webm"
        let dt = b"webm";
        let mut hdr_body = vec![0x42, 0x82, 0x80 | dt.len() as u8];
        hdr_body.extend_from_slice(dt);
        let mut d = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80 | hdr_body.len() as u8];
        d.extend_from_slice(&hdr_body);
        let v = mkv_info(&d).unwrap();
        assert_eq!(v.get("format").and_then(|x| x.as_str()), Some("webm"));
    }
}
