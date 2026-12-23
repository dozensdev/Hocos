//! Pure-Rust LZ4 block compressor & decompressor (with bounded output size).
//! Frame wrapper adds a 4-byte magic (`LZ4B`) + 4-byte little-endian original length
//! so streams are self-describing and immune to length-forgery zip bombs.

const MAGIC: &[u8; 4] = b"LZ4B";
const HASH_BITS: usize = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MIN_MATCH: usize = 4;
const MAX_DISTANCE: usize = 65535;

fn hash4(b: &[u8], i: usize) -> usize {
    let v = u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    (v.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize
}

fn write_len(out: &mut Vec<u8>, mut n: usize) {
    while n >= 255 {
        out.push(255);
        n -= 255;
    }
    out.push(n as u8);
}

/// Compress bytes into an LZ4 block with a 4-byte magic + 4-byte LE uncompressed length header.
pub fn compress_block_framed(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + input.len() + input.len() / 255 + 16);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(input.len() as u32).to_le_bytes());

    let n = input.len();
    if n == 0 {
        return out;
    }

    let mut table = vec![u32::MAX; HASH_SIZE];
    let mut anchor = 0usize;
    let mut pos = 0usize;

    if n >= 12 {
        let limit = n - 12;
        while pos <= limit {
            let h = hash4(input, pos);
            let cand = table[h];
            table[h] = pos as u32;

            if cand != u32::MAX {
                let mpos = cand as usize;
                let dist = pos.saturating_sub(mpos);
                if dist > 0 && dist <= MAX_DISTANCE && input[mpos..mpos + 4] == input[pos..pos + 4] {
                    let mut mlen = MIN_MATCH;
                    while pos + mlen < n.saturating_sub(5) && input[mpos + mlen] == input[pos + mlen] {
                        mlen += 1;
                    }
                    let lit_len = pos - anchor;
                    let lit_nib = lit_len.min(15);
                    let match_nib = (mlen - MIN_MATCH).min(15);
                    out.push(((lit_nib as u8) << 4) | (match_nib as u8));
                    if lit_len >= 15 {
                        write_len(&mut out, lit_len - 15);
                    }
                    out.extend_from_slice(&input[anchor..pos]);
                    out.extend_from_slice(&(dist as u16).to_le_bytes());
                    if mlen - MIN_MATCH >= 15 {
                        write_len(&mut out, mlen - MIN_MATCH - 15);
                    }
                    pos += mlen;
                    anchor = pos;
                    continue;
                }
            }
            pos += 1;
        }
    }

    // Trailing literals
    let lit_len = n - anchor;
    let lit_nib = lit_len.min(15);
    out.push((lit_nib as u8) << 4);
    if lit_len >= 15 {
        write_len(&mut out, lit_len - 15);
    }
    out.extend_from_slice(&input[anchor..]);
    out
}

/// Decompress a framed LZ4 block with a strict `max_output` guard.
pub fn decompress_block_framed(input: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    if input.len() < 8 || &input[..4] != MAGIC {
        return Err("invalid LZ4 block header (expected LZ4B magic)".into());
    }
    let expected = u32::from_le_bytes([input[4], input[5], input[6], input[7]]) as usize;
    if expected > max_output {
        return Err(format!("LZ4 output ({} bytes) exceeds limit ({} bytes)", expected, max_output));
    }
    let src = &input[8..];
    let mut out = Vec::with_capacity(expected.min(1024 * 1024));
    let mut pos = 0usize;

    while pos < src.len() {
        let token = src[pos];
        pos += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                let b = *src.get(pos).ok_or("truncated LZ4 literal length")? as usize;
                pos += 1;
                lit_len = lit_len.checked_add(b).ok_or("LZ4 literal length overflow")?;
                if b != 255 {
                    break;
                }
            }
        }
        let lit_end = pos.checked_add(lit_len).ok_or("LZ4 literal offset overflow")?;
        if lit_end > src.len() {
            return Err("truncated LZ4 literals".into());
        }
        if out.len().saturating_add(lit_len) > max_output {
            return Err("LZ4 decompressed data exceeds limit".into());
        }
        out.extend_from_slice(&src[pos..lit_end]);
        pos = lit_end;

        if pos == src.len() {
            break;
        }
        if pos + 2 > src.len() {
            return Err("truncated LZ4 match offset".into());
        }
        let dist = u16::from_le_bytes([src[pos], src[pos + 1]]) as usize;
        pos += 2;
        if dist == 0 || dist > out.len() {
            return Err("invalid LZ4 match offset".into());
        }

        let mut match_len = (token & 0x0F) as usize + MIN_MATCH;
        if (token & 0x0F) == 15 {
            loop {
                let b = *src.get(pos).ok_or("truncated LZ4 match length")? as usize;
                pos += 1;
                match_len = match_len.checked_add(b).ok_or("LZ4 match length overflow")?;
                if b != 255 {
                    break;
                }
            }
        }
        if out.len().saturating_add(match_len) > max_output {
            return Err("LZ4 decompressed data exceeds limit".into());
        }
        for _ in 0..match_len {
            let b = out[out.len() - dist];
            out.push(b);
        }
    }

    if out.len() != expected {
        return Err(format!("LZ4 length mismatch: got {} bytes, expected {}", out.len(), expected));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_empty_small_repetitive_and_random() {
        for data in [
            vec![],
            b"a".to_vec(),
            b"hello world".to_vec(),
            b"abcabcabcabcabcabcabcabcabcabcabcabcabcabc".repeat(50),
            (0u32..5000).map(|i| (i.wrapping_mul(1103515245).wrapping_add(12345) >> 16) as u8).collect(),
        ] {
            let c = compress_block_framed(&data);
            let d = decompress_block_framed(&c, data.len().max(16)).unwrap();
            assert_eq!(d, data);
        }
    }

    #[test]
    fn rejects_bad_magic_and_limit() {
        assert!(decompress_block_framed(b"BAD!", 100).is_err());
        let c = compress_block_framed(&b"hello world!".repeat(20));
        assert!(decompress_block_framed(&c, 10).is_err());
    }
}
