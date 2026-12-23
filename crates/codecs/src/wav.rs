//! WAV (RIFF PCM / IEEE float) reader, writer and audio operations.
//! Samples are stored interleaved as normalized f32 in [-1.0, 1.0].

#[derive(Clone, Debug)]
pub struct Wav {
    pub sample_rate: u32,
    pub channels: u16,
    /// Source bit depth (8/16/24/32) or 32 for float files.
    pub bits: u16,
    /// True when the source used IEEE float samples.
    pub is_float: bool,
    /// Interleaved samples, len = frames * channels.
    pub samples: Vec<f32>,
}

impl Wav {
    pub fn frames(&self) -> usize {
        if self.channels == 0 {
            0
        } else {
            self.samples.len() / self.channels as usize
        }
    }
    pub fn duration_secs(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.frames() as f64 / self.sample_rate as f64
        }
    }
}

pub fn decode_wav(data: &[u8]) -> Result<Wav, String> {
    if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a WAV file (missing RIFF/WAVE header)".into());
    }
    let mut pos = 12usize;
    let mut fmt: Option<(u16, u16, u32, u16, u16)> = None; // format, channels, rate, block_align, bits
    let mut sample_data: Option<&[u8]> = None;
    while pos + 8 <= data.len() {
        let id = &data[pos..pos + 4];
        let size = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size).min(data.len());
        if id == b"fmt " {
            if size < 16 || body_start + 16 > data.len() {
                return Err("corrupt WAV: fmt chunk is too short".into());
            }
            let b = &data[body_start..];
            let mut format = u16::from_le_bytes([b[0], b[1]]);
            let channels = u16::from_le_bytes([b[2], b[3]]);
            let rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
            let block_align = u16::from_le_bytes([b[12], b[13]]);
            let bits = u16::from_le_bytes([b[14], b[15]]);
            // WAVE_FORMAT_EXTENSIBLE: the real format is the first 2 bytes of the subformat GUID.
            if format == 0xFFFE && size >= 40 && body_start + 40 <= data.len() {
                format = u16::from_le_bytes([b[24], b[25]]);
            }
            fmt = Some((format, channels, rate, block_align, bits));
        } else if id == b"data" && sample_data.is_none() {
            sample_data = Some(&data[body_start..body_end]);
        }
        pos = body_start + size + (size & 1);
    }
    let (format, channels, sample_rate, _block_align, bits) = fmt.ok_or("corrupt WAV: missing fmt chunk")?;
    let data = sample_data.ok_or("corrupt WAV: missing data chunk")?;
    if channels == 0 || channels > 64 {
        return Err(format!("unsupported channel count {}", channels));
    }
    if sample_rate == 0 || sample_rate > 768_000 {
        return Err(format!("unsupported sample rate {}", sample_rate));
    }
    let is_float = format == 3;
    if format != 1 && format != 3 {
        return Err(format!("unsupported WAV audio format {} (PCM and IEEE float supported)", format));
    }
    if format == 3 && bits != 32 {
        return Err("only 32-bit float WAV files are supported".into());
    }
    if format == 1 && !matches!(bits, 8 | 16 | 24 | 32) {
        return Err(format!("unsupported PCM bit depth {}", bits));
    }
    let bytes_per_sample = (bits / 8) as usize;
    let frame_bytes = bytes_per_sample * channels as usize;
    if frame_bytes == 0 {
        return Err("invalid WAV sample layout".into());
    }
    let frames = data.len() / frame_bytes;
    let mut samples = Vec::with_capacity(frames * channels as usize);
    for f in 0..frames {
        let base = f * frame_bytes;
        for c in 0..channels as usize {
            let s = &data[base + c * bytes_per_sample..base + (c + 1) * bytes_per_sample];
            let v = match (is_float, bits) {
                (true, _) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                (false, 8) => (s[0] as f32 - 128.0) / 128.0,
                (false, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0,
                (false, 24) => {
                    let raw = (s[0] as i32) | ((s[1] as i32) << 8) | ((s[2] as i32) << 16);
                    let signed = if raw & 0x800000 != 0 { raw | !0xFFFFFF } else { raw };
                    signed as f32 / 8_388_608.0
                }
                (false, 32) => i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0,
                _ => 0.0,
            };
            samples.push(v.clamp(-1.0, 1.0));
        }
    }
    Ok(Wav { sample_rate, channels, bits, is_float, samples })
}

/// Encode as 16-bit PCM WAV unless `bits` overrides it (8, 16, 24 or 32).
pub fn encode_wav(wav: &Wav, bits_override: Option<u16>) -> Result<Vec<u8>, String> {
    let bits = bits_override.unwrap_or(16);
    if !matches!(bits, 8 | 16 | 24 | 32) {
        return Err("WAV bit depth must be 8, 16, 24 or 32".into());
    }
    let channels = wav.channels;
    if channels == 0 {
        return Err("WAV must have at least one channel".into());
    }
    let frames = wav.frames();
    let bytes_per_sample = (bits / 8) as usize;
    let data_len = frames * channels as usize * bytes_per_sample;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&wav.sample_rate.to_le_bytes());
    let block_align = channels as u32 * bytes_per_sample as u32;
    out.extend_from_slice(&(wav.sample_rate * block_align).to_le_bytes());
    out.extend_from_slice(&(block_align as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &s in &wav.samples {
        let v = s.clamp(-1.0, 1.0);
        match bits {
            8 => out.push(((v * 127.0).round() as i32 + 128).clamp(0, 255) as u8),
            16 => out.extend_from_slice(&((v * 32767.0).round() as i16).to_le_bytes()),
            24 => {
                let iv = (v * 8_388_607.0).round() as i32;
                out.extend_from_slice(&iv.to_le_bytes()[..3]);
            }
            _ => out.extend_from_slice(&((v as f64 * 2_147_483_647.0).round() as i32).to_le_bytes()),
        }
    }
    Ok(out)
}

pub fn trim(wav: &Wav, start_ms: u64, end_ms: Option<u64>) -> Result<Wav, String> {
    let frames = wav.frames();
    let ch = wav.channels as usize;
    let start_frame = ((start_ms as f64 / 1000.0) * wav.sample_rate as f64).round() as usize;
    let end_frame = match end_ms {
        Some(ms) => ((ms as f64 / 1000.0) * wav.sample_rate as f64).round() as usize,
        None => frames,
    };
    let start_frame = start_frame.min(frames);
    let end_frame = end_frame.min(frames);
    if end_frame <= start_frame {
        return Err("trim range is empty (end must be after start)".into());
    }
    let mut out = wav.clone();
    out.samples = wav.samples[start_frame * ch..end_frame * ch].to_vec();
    Ok(out)
}

pub fn concat(parts: &[Wav]) -> Result<Wav, String> {
    if parts.is_empty() {
        return Err("no audio parts to merge".into());
    }
    let first = &parts[0];
    for (i, p) in parts.iter().enumerate().skip(1) {
        if p.channels != first.channels || p.sample_rate != first.sample_rate {
            return Err(format!(
                "part {} has {} Hz / {} channels but part 1 has {} Hz / {} channels",
                i + 1, p.sample_rate, p.channels, first.sample_rate, first.channels
            ));
        }
    }
    let mut out = first.clone();
    out.samples.clear();
    for p in parts {
        out.samples.extend_from_slice(&p.samples);
    }
    Ok(out)
}

pub fn split(wav: &Wav, part_secs: f64) -> Result<Vec<Wav>, String> {
    if part_secs <= 0.0 {
        return Err("split duration must be positive".into());
    }
    let frames = wav.frames();
    let part_frames = ((part_secs * wav.sample_rate as f64).round() as usize).max(1);
    let ch = wav.channels as usize;
    let mut parts = Vec::new();
    let mut start = 0usize;
    while start < frames {
        let end = (start + part_frames).min(frames);
        let mut p = wav.clone();
        p.samples = wav.samples[start * ch..end * ch].to_vec();
        parts.push(p);
        start = end;
    }
    Ok(parts)
}

pub fn normalize(wav: &Wav, target_peak: f32) -> Result<Wav, String> {
    if !(target_peak > 0.0 && target_peak <= 1.0) {
        return Err("peak must be in (0, 1]".into());
    }
    let peak = wav.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak <= 1e-9 {
        return Ok(wav.clone());
    }
    let gain = target_peak / peak;
    let mut out = wav.clone();
    for s in out.samples.iter_mut() {
        *s = (*s * gain).clamp(-1.0, 1.0);
    }
    Ok(out)
}

pub fn resample(wav: &Wav, new_rate: u32) -> Result<Wav, String> {
    if new_rate == 0 || new_rate > 768_000 {
        return Err("invalid target sample rate".into());
    }
    if new_rate == wav.sample_rate {
        return Ok(wav.clone());
    }
    let ch = wav.channels as usize;
    let frames = wav.frames();
    if frames == 0 {
        let mut out = wav.clone();
        out.sample_rate = new_rate;
        return Ok(out);
    }
    let new_frames = ((frames as f64 * new_rate as f64 / wav.sample_rate as f64).round() as usize).max(1);
    let mut out = wav.clone();
    out.sample_rate = new_rate;
    out.samples = Vec::with_capacity(new_frames * ch);
    for i in 0..new_frames {
        let src_pos = i as f64 * wav.sample_rate as f64 / new_rate as f64;
        let i0 = src_pos.floor() as usize;
        let i1 = (i0 + 1).min(frames - 1);
        let frac = (src_pos - i0 as f64) as f32;
        for c in 0..ch {
            let s0 = wav.samples[i0 * ch + c];
            let s1 = wav.samples[i1 * ch + c];
            out.samples.push(s0 + (s1 - s0) * frac);
        }
    }
    Ok(out)
}

pub fn convert_channels(wav: &Wav, target_channels: u16) -> Result<Wav, String> {
    if target_channels == 0 || target_channels > 8 {
        return Err("target channels must be between 1 and 8".into());
    }
    let src = wav.channels as usize;
    let dst = target_channels as usize;
    if src == dst {
        return Ok(wav.clone());
    }
    let frames = wav.frames();
    let mut out = wav.clone();
    out.channels = target_channels;
    out.samples = Vec::with_capacity(frames * dst);
    for f in 0..frames {
        let frame = &wav.samples[f * src..(f + 1) * src];
        if dst == 1 {
            let sum: f32 = frame.iter().sum();
            out.samples.push(sum / src as f32);
        } else if src == 1 {
            for _ in 0..dst {
                out.samples.push(frame[0]);
            }
        } else {
            for c in 0..dst {
                let v = if c < src { frame[c] } else { frame[c % src] };
                out.samples.push(v);
            }
        }
    }
    Ok(out)
}

/// Peak (min, max) pairs per bucket for waveform visualization.
pub fn waveform(wav: &Wav, points: usize) -> Vec<(f32, f32)> {
    let points = points.max(1);
    let frames = wav.frames();
    if frames == 0 {
        return Vec::new();
    }
    let ch = wav.channels as usize;
    let bucket = ((frames + points - 1) / points).max(1);
    let mut out = Vec::new();
    let mut f = 0usize;
    while f < frames {
        let end = (f + bucket).min(frames);
        let mut mn = 1.0f32;
        let mut mx = -1.0f32;
        for frame in f..end {
            for c in 0..ch {
                let s = wav.samples[frame * ch + c];
                mn = mn.min(s);
                mx = mx.max(s);
            }
        }
        out.push((mn, mx));
        f = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, ms: u64, freq: f64) -> Wav {
        let frames = (rate as u64 * ms / 1000) as usize;
        let mut samples = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f64 / rate as f64;
            samples.push((2.0 * std::f64::consts::PI * freq * t).sin() as f32 * 0.8);
        }
        Wav { sample_rate: rate, channels: 1, bits: 16, is_float: false, samples }
    }

    #[test]
    fn wav_roundtrip() {
        let w = tone(8000, 500, 440.0);
        let bytes = encode_wav(&w, Some(16)).unwrap();
        let back = decode_wav(&bytes).unwrap();
        assert_eq!(back.sample_rate, 8000);
        assert_eq!(back.channels, 1);
        assert_eq!(back.frames(), 4000);
        assert!((back.duration_secs() - 0.5).abs() < 1e-9);
        let max_err = w.samples.iter().zip(back.samples.iter()).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_err < 1e-4, "max err {}", max_err);
        // 8-bit and 24-bit roundtrips
        for bits in [8u16, 24, 32] {
            let b = encode_wav(&w, Some(bits)).unwrap();
            let d = decode_wav(&b).unwrap();
            assert_eq!(d.frames(), 4000);
            assert_eq!(d.bits, bits);
        }
        assert!(decode_wav(b"RIFFxxxxWAVE").is_err());
    }

    #[test]
    fn operations() {
        let w = tone(8000, 1000, 440.0);
        let t = trim(&w, 250, Some(750)).unwrap();
        assert_eq!(t.frames(), 4000);
        assert!(trim(&w, 800, Some(500)).is_err());
        let parts = split(&w, 0.25).unwrap();
        assert_eq!(parts.len(), 4);
        let joined = concat(&parts).unwrap();
        assert_eq!(joined.frames(), w.frames());
        let norm = normalize(&tone(8000, 100, 440.0), 0.9).unwrap();
        let peak = norm.samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!((peak - 0.9).abs() < 0.02);
        let r = resample(&w, 16000).unwrap();
        assert_eq!(r.frames(), 16000);
        assert_eq!(r.sample_rate, 16000);
        let stereo = convert_channels(&tone(8000, 100, 440.0), 2).unwrap();
        assert_eq!(stereo.channels, 2);
        assert_eq!(stereo.frames(), 800);
        let mono = convert_channels(&stereo, 1).unwrap();
        assert_eq!(mono.frames(), 800);
        let wf = waveform(&w, 10);
        assert_eq!(wf.len(), 10);
        assert!(wf.iter().all(|(mn, mx)| *mn <= *mx));
    }
}
