//! Pure-Rust FLAC lossless encoder & decoder (CONSTANT & VERBATIM subframes).
//! Valid `fLaC` streams with real `STREAMINFO` MD5, CRC-8 frame headers, and
//! CRC-16 frame footers (playable by FFmpeg, VLC, browsers).

use crate::crypto::md5;
use crate::wav::Wav;

fn crc8(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            crc = if (crc & 0x80) != 0 { (crc << 1) ^ 0x07 } else { crc << 1 };
        }
    }
    crc
}

fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if (crc & 0x8000) != 0 { (crc << 1) ^ 0x8005 } else { crc << 1 };
        }
    }
    crc
}

fn write_utf8_u64(val: u64, out: &mut Vec<u8>) {
    if val < 0x80 {
        out.push(val as u8);
    } else if val < 0x800 {
        out.push(0xC0 | ((val >> 6) as u8));
        out.push(0x80 | ((val & 0x3F) as u8));
    } else if val < 0x10000 {
        out.push(0xE0 | ((val >> 12) as u8));
        out.push(0x80 | (((val >> 6) & 0x3F) as u8));
        out.push(0x80 | ((val & 0x3F) as u8));
    } else if val < 0x200000 {
        out.push(0xF0 | ((val >> 18) as u8));
        out.push(0x80 | (((val >> 12) & 0x3F) as u8));
        out.push(0x80 | (((val >> 6) & 0x3F) as u8));
        out.push(0x80 | ((val & 0x3F) as u8));
    } else {
        out.push(0xF8 | ((val >> 24) as u8));
        out.push(0x80 | (((val >> 18) & 0x3F) as u8));
        out.push(0x80 | (((val >> 12) & 0x3F) as u8));
        out.push(0x80 | (((val >> 6) & 0x3F) as u8));
        out.push(0x80 | ((val & 0x3F) as u8));
    }
}

fn read_utf8_u64(b: &[u8], off: &mut usize) -> Option<u64> {
    let first = *b.get(*off)?;
    *off += 1;
    if first < 0x80 {
        return Some(first as u64);
    }
    let extra = first.leading_ones() as usize;
    if extra < 2 || extra > 7 || *off + extra - 1 > b.len() {
        return None;
    }
    let mut val = (first & (0xFFu8 >> extra)) as u64;
    for _ in 1..extra {
        val = (val << 6) | ((b[*off] & 0x3F) as u64);
        *off += 1;
    }
    Some(val)
}

/// Encode a `Wav` into a spec-compliant lossless FLAC stream (16-bit PCM).
pub fn encode_flac(wav: &Wav) -> Result<Vec<u8>, String> {
    let ch = wav.channels as usize;
    if ch == 0 || ch > 8 {
        return Err(format!("FLAC supports 1..=8 channels, got {}", ch));
    }
    let sr = wav.sample_rate;
    if sr == 0 || sr > 655_350 {
        return Err(format!("unsupported FLAC sample rate {}", sr));
    }
    let frames = wav.frames();
    let block_size = 4096usize.min(frames.max(1));
    let bps = 16u16;

    // Convert samples to i16 and compute FLAC MD5 signature (little-endian interleaved).
    let mut pcm = Vec::with_capacity(wav.samples.len());
    let mut raw_le = Vec::with_capacity(wav.samples.len() * 2);
    for &s in &wav.samples {
        let clamped = s.clamp(-1.0, 1.0);
        let v = (clamped * 32767.0).round() as i16;
        pcm.push(v);
        raw_le.extend_from_slice(&v.to_le_bytes());
    }
    let digest = md5(&raw_le);

    let mut out = Vec::with_capacity(42 + raw_le.len());
    out.extend_from_slice(b"fLaC");
    // STREAMINFO block (last=1, type=0, length=34)
    out.extend_from_slice(&[0x80, 0x00, 0x00, 0x22]);
    let min_bs = (block_size as u16).to_be_bytes();
    let max_bs = (block_size as u16).to_be_bytes();
    out.extend_from_slice(&min_bs);
    out.extend_from_slice(&max_bs);
    out.extend_from_slice(&[0, 0, 0]); // min frame size unknown
    out.extend_from_slice(&[0, 0, 0]); // max frame size unknown
    let total_samples = frames as u64;
    out.push((sr >> 12) as u8);
    out.push(((sr >> 4) & 0xFF) as u8);
    out.push((((sr & 0x0F) as u8) << 4) | (((ch as u8) - 1) << 1) | (((bps - 1) >> 4) as u8));
    out.push((((bps - 1) & 0x0F) as u8) << 4 | (((total_samples >> 32) & 0x0F) as u8));
    out.extend_from_slice(&(total_samples as u32).to_be_bytes());
    out.extend_from_slice(&digest);

    // Encode frames (CONSTANT when all samples in channel match, else VERBATIM)
    let mut fpos = 0usize;
    let mut frame_no = 0u64;
    while fpos < frames {
        let n = (frames - fpos).min(block_size);
        let frame_start = out.len();
        out.extend_from_slice(&[0xFF, 0xF8]); // sync + fixed block strategy
        out.push(0x70); // explicit 16-bit block size code (7), sr_code=0 (from STREAMINFO)
        // Channel assignment = (ch - 1) << 4, sample size = 4 (16-bit) << 1
        out.push((((ch as u8) - 1) << 4) | (4 << 1));
        write_utf8_u64(frame_no, &mut out);
        out.extend_from_slice(&((n - 1) as u16).to_be_bytes()); // explicit block_size - 1
        let c8 = crc8(&out[frame_start..]);
        out.push(c8);

        // Subframes (byte-aligned because bps = 16 and subframe headers are 8 bits!)
        for c in 0..ch {
            let first = pcm[fpos * ch + c];
            let all_same = (1..n).all(|k| pcm[(fpos + k) * ch + c] == first);
            if all_same {
                out.push(0x00); // CONSTANT subframe, no wasted bits
                out.extend_from_slice(&first.to_be_bytes());
            } else {
                out.push(0x02); // VERBATIM subframe (type 1 << 1), no wasted bits
                for k in 0..n {
                    out.extend_from_slice(&pcm[(fpos + k) * ch + c].to_be_bytes());
                }
            }
        }
        let c16 = crc16(&out[frame_start..]);
        out.extend_from_slice(&c16.to_be_bytes());
        fpos += n;
        frame_no += 1;
    }
    Ok(out)
}

/// Decode a FLAC file containing CONSTANT and VERBATIM subframes into a `Wav`.
pub fn decode_flac(data: &[u8]) -> Result<Wav, String> {
    if data.len() < 42 || &data[..4] != b"fLaC" {
        return Err("not a valid FLAC file".into());
    }
    let mut pos = 4usize;
    let mut sr = 0u32;
    let mut ch = 0u16;
    let mut bps = 0u16;
    while pos + 4 <= data.len() {
        let is_last = (data[pos] & 0x80) != 0;
        let btype = data[pos] & 0x7F;
        let len = ((data[pos + 1] as usize) << 16) | ((data[pos + 2] as usize) << 8) | (data[pos + 3] as usize);
        let body = data.get(pos + 4..pos + 4 + len).ok_or("truncated FLAC metadata block")?;
        if btype == 0 && body.len() >= 18 {
            sr = ((body[10] as u32) << 12) | ((body[11] as u32) << 4) | ((body[12] as u32) >> 4);
            ch = (((body[12] >> 1) & 0x07) + 1) as u16;
            bps = ((((body[12] & 1) as u16) << 4) | ((body[13] as u16) >> 4)) + 1;
        }
        pos += 4 + len;
        if is_last {
            break;
        }
    }
    if sr == 0 || ch == 0 || bps != 16 {
        return Err("native FLAC decoder supports 16-bit CONSTANT/VERBATIM FLAC (use --allow-exec with ffmpeg for compressed LPC FLAC)".into());
    }

    let mut samples = Vec::new();
    while pos + 4 <= data.len() {
        if data[pos] != 0xFF || (data[pos + 1] & 0xFE) != 0xF8 {
            return Err("invalid FLAC frame sync".into());
        }
        let bs_code = data[pos + 2] >> 4;
        let sr_code = data[pos + 2] & 0x0F;
        pos += 4;
        let _frame_no = read_utf8_u64(data, &mut pos).ok_or("corrupt FLAC frame number")?;
        let block_size = match bs_code {
            1 => 192,
            2..=5 => 576 << (bs_code - 2),
            6 => {
                let v = *data.get(pos).ok_or("truncated block size")? as usize + 1;
                pos += 1;
                v
            }
            7 => {
                let b = data.get(pos..pos + 2).ok_or("truncated block size")?;
                pos += 2;
                u16::from_be_bytes([b[0], b[1]]) as usize + 1
            }
            8..=15 => 256 << (bs_code - 8),
            _ => return Err("reserved FLAC block size".into()),
        };
        if sr_code == 12 {
            pos += 1;
        } else if sr_code == 13 || sr_code == 14 {
            pos += 2;
        }
        pos += 1; // CRC-8

        let ch_count = ch as usize;
        let mut ch_bufs: Vec<Vec<i16>> = Vec::with_capacity(ch_count);
        for _ in 0..ch_count {
            let hdr = *data.get(pos).ok_or("truncated FLAC subframe")?;
            pos += 1;
            let stype = (hdr >> 1) & 0x3F;
            let mut buf = Vec::with_capacity(block_size);
            if stype == 0 {
                // CONSTANT
                let b = data.get(pos..pos + 2).ok_or("truncated CONSTANT subframe")?;
                pos += 2;
                let v = i16::from_be_bytes([b[0], b[1]]);
                buf.resize(block_size, v);
            } else if stype == 1 {
                // VERBATIM
                for _ in 0..block_size {
                    let b = data.get(pos..pos + 2).ok_or("truncated VERBATIM subframe")?;
                    pos += 2;
                    buf.push(i16::from_be_bytes([b[0], b[1]]));
                }
            } else {
                return Err("FLAC uses FIXED/LPC compressed subframes (use --allow-exec with ffmpeg to decode)".into());
            }
            ch_bufs.push(buf);
        }
        pos += 2; // CRC-16
        for i in 0..block_size {
            for buf in &ch_bufs {
                samples.push(buf[i] as f32 / 32768.0);
            }
        }
    }
    Ok(Wav { sample_rate: sr, channels: ch, bits: 16, is_float: false, samples })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flac_roundtrip_constant_and_verbatim() {
        let wav = Wav {
            sample_rate: 8000,
            channels: 2,
            bits: 16,
            is_float: false,
            samples: (0..200)
                .flat_map(|i| {
                    let l = (i as f32 * 0.05).sin() * 0.5;
                    let r = 0.0; // triggers CONSTANT subframe
                    [l, r]
                })
                .collect(),
        };
        let encoded = encode_flac(&wav).unwrap();
        assert!(encoded.starts_with(b"fLaC"));
        let decoded = decode_flac(&encoded).unwrap();
        assert_eq!(decoded.sample_rate, 8000);
        assert_eq!(decoded.channels, 2);
        assert_eq!(decoded.frames(), 200);
        assert!((decoded.samples[10] - wav.samples[10]).abs() < 0.001);
        assert_eq!(decoded.samples[11], 0.0);
    }
}
