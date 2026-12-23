//! Lossless MPEG Layer III (MP3) frame-boundary parser, trimmer, and concatenator.
//! Operates directly on raw MPEG frames (zero decode / zero re-encode).

#[derive(Debug, Clone, Copy)]
struct FrameHdr {
    offset: usize,
    size: usize,
    sample_rate: u32,
    samples_per_frame: u32,
    bitrate_kbps: u32,
}

fn synchsafe(b: &[u8]) -> usize {
    (((b[0] & 0x7F) as usize) << 21)
        | (((b[1] & 0x7F) as usize) << 14)
        | (((b[2] & 0x7F) as usize) << 7)
        | ((b[3] & 0x7F) as usize)
}

fn audio_bounds(data: &[u8]) -> (usize, usize) {
    let start = if data.len() >= 10 && &data[..3] == b"ID3" {
        (10 + synchsafe(&data[6..10])).min(data.len())
    } else {
        0
    };
    let end = if data.len() >= start + 128 && &data[data.len() - 128..data.len() - 125] == b"TAG" {
        data.len() - 128
    } else {
        data.len()
    };
    (start, end)
}

fn parse_frame_hdr(data: &[u8], off: usize, limit: usize) -> Option<FrameHdr> {
    if off + 4 > limit {
        return None;
    }
    if data[off] != 0xFF || (data[off + 1] & 0xE0) != 0xE0 {
        return None;
    }
    let ver_bits = (data[off + 1] >> 3) & 0x03;
    let layer_bits = (data[off + 1] >> 1) & 0x03;
    let br_idx = ((data[off + 2] >> 4) & 0x0F) as usize;
    let sr_idx = ((data[off + 2] >> 2) & 0x03) as usize;
    let padding = ((data[off + 2] >> 1) & 0x01) as usize;

    // Layer III only, valid version, valid bitrate & sample rate
    if ver_bits == 1 || layer_bits != 1 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    let br_v1_l3 = [0u32, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0];
    let br_v2_l3 = [0u32, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0];
    let sr_v1 = [44100u32, 48000, 32000, 0];
    let sr_v2 = [22050u32, 24000, 16000, 0];
    let sr_v25 = [11025u32, 12000, 8000, 0];

    let sample_rate = match ver_bits {
        3 => sr_v1[sr_idx],
        2 => sr_v2[sr_idx],
        _ => sr_v25[sr_idx],
    };
    let bitrate_kbps = if ver_bits == 3 { br_v1_l3[br_idx] } else { br_v2_l3[br_idx] };
    let coef = if ver_bits == 3 { 144usize } else { 72usize };
    let samples_per_frame = if ver_bits == 3 { 1152u32 } else { 576u32 };
    let size = (coef * (bitrate_kbps as usize * 1000)) / (sample_rate as usize) + padding;
    if size < 4 || off + size > limit {
        return None;
    }
    Some(FrameHdr { offset: off, size, sample_rate, samples_per_frame, bitrate_kbps })
}

fn scan_frames(data: &[u8]) -> Result<Vec<FrameHdr>, String> {
    let (start, end) = audio_bounds(data);
    let mut frames = Vec::new();
    let mut i = start;
    while i + 4 <= end {
        if let Some(f) = parse_frame_hdr(data, i, end) {
            frames.push(f);
            i += f.size;
        } else {
            i += 1;
        }
    }
    if frames.is_empty() {
        return Err("no valid MPEG Layer III frames found".into());
    }
    Ok(frames)
}

/// Losslessly trim an MP3 file to `[start_ms, end_ms]` on MPEG frame boundaries.
/// Returns `(trimmed_bytes, frame_count, duration_secs)`.
pub fn trim(data: &[u8], start_ms: u64, end_ms: Option<u64>) -> Result<(Vec<u8>, usize, f64), String> {
    let frames = scan_frames(data)?;
    let mut out = Vec::new();
    let mut t_ms = 0.0f64;
    let mut kept = 0usize;
    let mut kept_secs = 0.0f64;
    let end_lim = end_ms.map(|e| e as f64);

    for f in &frames {
        let dur_s = f.samples_per_frame as f64 / f.sample_rate as f64;
        let dur_ms = dur_s * 1000.0;
        let f_end = t_ms + dur_ms;
        if f_end > start_ms as f64 && end_lim.map(|e| t_ms < e).unwrap_or(true) {
            out.extend_from_slice(&data[f.offset..f.offset + f.size]);
            kept += 1;
            kept_secs += dur_s;
        }
        t_ms = f_end;
    }
    if kept == 0 {
        return Err("no MP3 frames fall within the requested time range".into());
    }
    Ok((out, kept, (kept_secs * 1000.0).round() / 1000.0))
}

/// Losslessly concatenate multiple MP3 byte streams on frame boundaries
/// (stripping inner ID3v1/ID3v2 tags). Returns `(merged_bytes, frame_count, duration_secs)`.
pub fn concat(parts: &[Vec<u8>]) -> Result<(Vec<u8>, usize, f64), String> {
    if parts.is_empty() {
        return Err("no MP3 parts provided".into());
    }
    let mut out = Vec::new();
    let mut total_frames = 0usize;
    let mut total_secs = 0.0f64;
    for p in parts {
        let frames = scan_frames(p)?;
        for f in &frames {
            out.extend_from_slice(&p[f.offset..f.offset + f.size]);
            total_frames += 1;
            total_secs += f.samples_per_frame as f64 / f.sample_rate as f64;
        }
    }
    Ok((out, total_frames, (total_secs * 1000.0).round() / 1000.0))
}

/// Return frame-level duration and average bitrate stats for an MP3.
pub fn stats(data: &[u8]) -> Result<(usize, f64, u32, u32), String> {
    let frames = scan_frames(data)?;
    let sr = frames[0].sample_rate;
    let dur: f64 = frames.iter().map(|f| f.samples_per_frame as f64 / f.sample_rate as f64).sum();
    let avg_br = (frames.iter().map(|f| f.bitrate_kbps as u64).sum::<u64>() / frames.len() as u64) as u32;
    Ok((frames.len(), (dur * 1000.0).round() / 1000.0, sr, avg_br))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a valid MPEG-1 Layer III 128kbps 44100Hz frame (417 bytes, 1152 samples).
    fn fake_frame() -> Vec<u8> {
        let mut f = vec![0u8; 417];
        f[0] = 0xFF;
        f[1] = 0xFB; // MPEG-1, Layer III, no CRC
        f[2] = 0x90; // 128 kbps, 44100 Hz, no padding
        f[3] = 0x00;
        f
    }

    #[test]
    fn trims_and_concats_losslessly() {
        let mut mp3 = Vec::new();
        for _ in 0..20 {
            mp3.extend_from_slice(&fake_frame());
        }
        let (trimmed, count, dur) = trim(&mp3, 100, Some(300)).unwrap();
        assert!(count > 0 && count < 20);
        assert!(dur > 0.1 && dur < 0.35);
        assert_eq!(trimmed.len(), count * 417);

        let (merged, mcount, _) = concat(&[trimmed.clone(), trimmed]).unwrap();
        assert_eq!(mcount, count * 2);
        assert_eq!(merged.len(), count * 2 * 417);
    }
}
