//! DEFLATE (RFC 1951) compressor/decompressor, zlib (RFC 1950) and gzip
//! (RFC 1952) wrappers. Pure Rust, no dependencies.
//!
//! Compressor: LZ77 with hash chains + fixed Huffman codes (falls back to
//! stored blocks for incompressible data). Decompressor: full inflate with
//! stored, fixed and dynamic Huffman blocks and an output size limit.

use crate::crypto::crc32;

// ---------------------------------------------------------------------------
// Bit I/O
// ---------------------------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    count: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0, buf: 0, count: 0 }
    }
    fn bit(&mut self) -> Result<u32, String> {
        if self.count == 0 {
            if self.pos >= self.data.len() {
                return Err("unexpected end of compressed stream".into());
            }
            self.buf = self.data[self.pos] as u64;
            self.pos += 1;
            self.count = 8;
        }
        let b = (self.buf & 1) as u32;
        self.buf >>= 1;
        self.count -= 1;
        Ok(b)
    }
    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let mut v = 0u32;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Ok(v)
    }
    /// Discard bits up to the next byte boundary (buffered whole bytes are unread).
    fn align_byte(&mut self) {
        let drop = self.count % 8;
        self.buf >>= drop;
        self.count -= drop;
        let whole = (self.count / 8) as usize;
        self.pos -= whole;
        self.buf = 0;
        self.count = 0;
    }
    fn read_u16_le(&mut self) -> Result<u16, String> {
        if self.pos + 2 > self.data.len() {
            return Err("unexpected end of compressed stream".into());
        }
        let v = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }
}

struct BitWriter {
    out: Vec<u8>,
    buf: u64,
    count: u32,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        BitWriter { out: Vec::with_capacity(cap), buf: 0, count: 0 }
    }
    fn write_bits(&mut self, value: u32, n: u32) {
        if n == 0 {
            return;
        }
        self.buf |= ((value as u64) & ((1u64 << n) - 1)) << self.count;
        self.count += n;
        while self.count >= 8 {
            self.out.push((self.buf & 0xff) as u8);
            self.buf >>= 8;
            self.count -= 8;
        }
    }
    /// Huffman codes are packed most-significant bit first.
    fn write_code(&mut self, code: u32, n: u32) {
        for i in (0..n).rev() {
            self.write_bits((code >> i) & 1, 1);
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.out.push((self.buf & 0xff) as u8);
        }
        self.out
    }
}

// ---------------------------------------------------------------------------
// Inflate
// ---------------------------------------------------------------------------

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CODE_LEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

struct Huff {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huff {
    fn build(lengths: &[u8]) -> Result<Huff, String> {
        let mut count = [0u16; 16];
        for &l in lengths {
            if l > 15 {
                return Err("invalid Huffman code length".into());
            }
            count[l as usize] = count[l as usize].saturating_add(1);
        }
        count[0] = 0;
        let mut left: i32 = 1;
        for c in count.iter().skip(1) {
            left <<= 1;
            left -= *c as i32;
            if left < 0 {
                return Err("oversubscribed Huffman code table".into());
            }
        }
        let mut offs = [0u16; 16];
        for len in 1..15 {
            offs[len + 1] = offs[len] + count[len];
        }
        let total: usize = lengths.iter().filter(|&&l| l != 0).count();
        let mut symbol = vec![0u16; total];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                let off = offs[l as usize] as usize;
                if off >= symbol.len() {
                    return Err("invalid Huffman table".into());
                }
                symbol[off] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Huff { count, symbol })
    }
    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=15 {
            code |= br.bit()? as i32;
            let count = self.count[len] as i32;
            if code - count < first {
                let idx = (index + (code - first)) as usize;
                return self.symbol.get(idx).copied().ok_or_else(|| "invalid Huffman code in stream".to_string());
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code in stream".into())
    }
}

fn fixed_tables() -> Result<(Huff, Huff), String> {
    let mut lit = [0u8; 288];
    for (i, l) in lit.iter_mut().enumerate() {
        *l = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let dist = [5u8; 32];
    Ok((Huff::build(&lit)?, Huff::build(&dist)?))
}

fn dynamic_tables(br: &mut BitReader) -> Result<(Huff, Huff), String> {
    let hlit = br.bits(5)? as usize + 257;
    let hdist = br.bits(5)? as usize + 1;
    let hclen = br.bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("invalid dynamic Huffman header".into());
    }
    let mut cl_lens = [0u8; 19];
    for i in 0..hclen {
        cl_lens[CODE_LEN_ORDER[i]] = br.bits(3)? as u8;
    }
    let cl_huff = Huff::build(&cl_lens)?;
    let total = hlit + hdist;
    let mut lens: Vec<u8> = Vec::with_capacity(total);
    while lens.len() < total {
        let sym = cl_huff.decode(br)?;
        match sym {
            0..=15 => lens.push(sym as u8),
            16 => {
                let prev = *lens.last().ok_or("repeat code with no previous length")?;
                let rep = 3 + br.bits(2)? as usize;
                for _ in 0..rep {
                    lens.push(prev);
                }
            }
            17 => {
                let rep = 3 + br.bits(3)? as usize;
                for _ in 0..rep {
                    lens.push(0);
                }
            }
            18 => {
                let rep = 11 + br.bits(7)? as usize;
                for _ in 0..rep {
                    lens.push(0);
                }
            }
            _ => return Err("invalid code length symbol".into()),
        }
        if lens.len() > total {
            return Err("code length repeat overflows table".into());
        }
    }
    if lens[256] == 0 {
        return Err("dynamic block is missing the end-of-block code".into());
    }
    let lit = Huff::build(&lens[..hlit])?;
    let dist = Huff::build(&lens[hlit..])?;
    Ok((lit, dist))
}

fn inflate_block(
    br: &mut BitReader,
    lit: &Huff,
    dist: &Huff,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), String> {
    loop {
        let sym = lit.decode(br)?;
        if sym < 256 {
            if out.len() >= max_out {
                return Err("decompressed data exceeds the size limit".into());
            }
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            let li = sym as usize - 257;
            if li >= LEN_BASE.len() {
                return Err("invalid length code".into());
            }
            let len = LEN_BASE[li] as usize + br.bits(LEN_EXTRA[li] as u32)? as usize;
            let dcode = dist.decode(br)? as usize;
            if dcode >= DIST_BASE.len() {
                return Err("invalid distance code".into());
            }
            let distance = DIST_BASE[dcode] as usize + br.bits(DIST_EXTRA[dcode] as u32)? as usize;
            if distance == 0 || distance > out.len() {
                return Err("invalid back-reference distance".into());
            }
            if out.len() + len > max_out {
                return Err("decompressed data exceeds the size limit".into());
            }
            let start = out.len() - distance;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
        }
    }
}

/// Decompress a raw DEFLATE stream, refusing output larger than `max_out`.
pub fn inflate_raw_limited(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut br = BitReader::new(data);
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(2).min(max_out).min(1 << 20));
    loop {
        let bfinal = br.bit()?;
        let btype = br.bits(2)?;
        match btype {
            0 => {
                br.align_byte();
                let len = br.read_u16_le()? as usize;
                let nlen = br.read_u16_le()?;
                if nlen != !(len as u16) {
                    return Err("corrupt stored block (length check failed)".into());
                }
                if br.pos + len > br.data.len() {
                    return Err("unexpected end of stored block".into());
                }
                if out.len() + len > max_out {
                    return Err("decompressed data exceeds the size limit".into());
                }
                out.extend_from_slice(&br.data[br.pos..br.pos + len]);
                br.pos += len;
            }
            1 => {
                let (lit, dist) = fixed_tables()?;
                inflate_block(&mut br, &lit, &dist, &mut out, max_out)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut br)?;
                inflate_block(&mut br, &lit, &dist, &mut out, max_out)?;
            }
            _ => return Err("invalid DEFLATE block type".into()),
        }
        if bfinal == 1 {
            break;
        }
    }
    Ok(out)
}

pub fn inflate_raw(data: &[u8]) -> Result<Vec<u8>, String> {
    inflate_raw_limited(data, usize::MAX / 2)
}

// ---------------------------------------------------------------------------
// Deflate
// ---------------------------------------------------------------------------

fn emit_litlen(bw: &mut BitWriter, value: u16) {
    if value <= 143 {
        bw.write_code(0x30 + value as u32, 8);
    } else if value <= 255 {
        bw.write_code(0x190 + (value as u32 - 144), 9);
    } else if value <= 279 {
        bw.write_code(value as u32 - 256, 7);
    } else {
        bw.write_code(0xC0 + (value as u32 - 280), 8);
    }
}

fn emit_match(bw: &mut BitWriter, len: usize, dist: usize) {
    // Length code
    let mut li = 0usize;
    for i in 0..LEN_BASE.len() {
        if len >= LEN_BASE[i] as usize {
            li = i;
        }
    }
    emit_litlen(bw, (257 + li) as u16);
    bw.write_bits((len - LEN_BASE[li] as usize) as u32, LEN_EXTRA[li] as u32);
    // Distance code
    let mut di = 0usize;
    for i in 0..DIST_BASE.len() {
        if dist >= DIST_BASE[i] as usize {
            di = i;
        }
    }
    bw.write_code(di as u32, 5);
    bw.write_bits((dist - DIST_BASE[di] as usize) as u32, DIST_EXTRA[di] as u32);
}

const HASH_BITS: usize = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MAX_CHAIN: usize = 48;
const WINDOW: usize = 32768;
const MAX_MATCH: usize = 258;

fn deflate_fixed(data: &[u8]) -> Vec<u8> {
    let n = data.len();
    let mut bw = BitWriter::new(n / 2 + 16);
    bw.write_bits(1, 1); // BFINAL
    bw.write_bits(1, 2); // BTYPE = fixed Huffman
    if n == 0 {
        emit_litlen(&mut bw, 256);
        return bw.finish();
    }
    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; n];
    let hash3 = |p: usize| -> usize {
        (((data[p] as usize) << 10) ^ ((data[p + 1] as usize) << 5) ^ (data[p + 2] as usize)) & (HASH_SIZE - 1)
    };
    let mut pos = 0usize;
    while pos < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if pos + 3 <= n {
            let h = hash3(pos);
            let mut cand = head[h];
            prev[pos] = cand;
            head[h] = pos as u32;
            let mut chain = 0usize;
            let max_len = MAX_MATCH.min(n - pos);
            while cand != u32::MAX && chain < MAX_CHAIN {
                let c = cand as usize;
                if pos - c > WINDOW {
                    break;
                }
                if max_len > best_len && data[c + best_len] == data[pos + best_len] {
                    let mut l = 0usize;
                    while l < max_len && data[c + l] == data[pos + l] {
                        l += 1;
                    }
                    if l >= 3 && l > best_len {
                        best_len = l;
                        best_dist = pos - c;
                        if l == max_len {
                            break;
                        }
                    }
                }
                cand = prev[c];
                chain += 1;
            }
        }
        if best_len >= 3 {
            emit_match(&mut bw, best_len, best_dist);
            // Insert skipped positions into the hash chains.
            let end = pos + best_len;
            let mut p = pos + 1;
            while p < end && p + 3 <= n {
                let h = hash3(p);
                prev[p] = head[h];
                head[h] = p as u32;
                p += 1;
            }
            pos = end;
        } else {
            emit_litlen(&mut bw, data[pos] as u16);
            pos += 1;
        }
    }
    emit_litlen(&mut bw, 256);
    bw.finish()
}

fn deflate_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 5);
    let mut chunks: Vec<&[u8]> = data.chunks(65535).collect();
    if chunks.is_empty() {
        chunks.push(&[]);
    }
    let total = chunks.len();
    for (i, chunk) in chunks.iter().enumerate() {
        let last = i + 1 == total;
        out.push(if last { 1 } else { 0 });
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

/// Compress with raw DEFLATE (picks the smaller of fixed-Huffman and stored).
pub fn deflate_raw(data: &[u8]) -> Vec<u8> {
    let fixed = deflate_fixed(data);
    let stored = deflate_stored(data);
    if fixed.len() <= stored.len() {
        fixed
    } else {
        stored
    }
}

// ---------------------------------------------------------------------------
// zlib and gzip wrappers
// ---------------------------------------------------------------------------

pub fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

pub fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 16);
    out.push(0x78);
    out.push(0x9c);
    out.extend_from_slice(&deflate_raw(data));
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

pub fn zlib_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if data.len() < 6 {
        return Err("zlib stream is too short".into());
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0f != 8 {
        return Err("unsupported zlib compression method".into());
    }
    if ((cmf as u16) * 256 + flg as u16) % 31 != 0 {
        return Err("corrupt zlib header (checksum mismatch)".into());
    }
    if flg & 0x20 != 0 {
        return Err("zlib preset dictionaries are not supported".into());
    }
    let body = &data[2..data.len() - 4];
    let out = inflate_raw_limited(body, max_out)?;
    let expected = u32::from_be_bytes([data[data.len() - 4], data[data.len() - 3], data[data.len() - 2], data[data.len() - 1]]);
    if adler32(&out) != expected {
        return Err("zlib data checksum mismatch".into());
    }
    Ok(out)
}

pub fn gzip_compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 24);
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
    out.extend_from_slice(&deflate_raw(data));
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

pub fn gzip_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if data.len() < 18 {
        return Err("gzip stream is too short".into());
    }
    if data[0] != 0x1f || data[1] != 0x8b {
        return Err("not a gzip stream (bad magic bytes)".into());
    }
    if data[2] != 8 {
        return Err("unsupported gzip compression method".into());
    }
    let flg = data[3];
    let mut pos = 10usize;
    if flg & 0x04 != 0 {
        if pos + 2 > data.len() {
            return Err("truncated gzip extra field".into());
        }
        let xlen = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos += 2 + xlen;
    }
    if flg & 0x08 != 0 {
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x10 != 0 {
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        pos += 1;
    }
    if flg & 0x02 != 0 {
        pos += 2;
    }
    if pos + 8 > data.len() {
        return Err("truncated gzip header".into());
    }
    let trailer = &data[data.len() - 8..];
    let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let expected_size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    let body = &data[pos..data.len() - 8];
    let out = inflate_raw_limited(body, max_out)?;
    if crc32(&out) != expected_crc {
        return Err("gzip data checksum mismatch".into());
    }
    if out.len() as u32 != expected_size {
        return Err("gzip length check failed".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::hex_decode;

    const SAMPLE: &[u8] = b"the quick brown fox jumps over the lazy dog. the quick brown fox jumps over the lazy dog. ";

    #[test]
    fn deflate_inflate_roundtrip() {
        for data in [
            &b""[..],
            b"a",
            b"hello hello hello hello",
            SAMPLE,
            &[0u8; 5000],
            &(0..5000u32).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>()[..],
        ] {
            let c = deflate_raw(data);
            let back = inflate_raw(&c).unwrap();
            assert_eq!(back, data);
        }
    }

    #[test]
    fn inflate_python_zlib_vectors() {
        let z = hex_decode("789ccb48cdc9c90700062c0215").unwrap();
        assert_eq!(zlib_decompress(&z, 1024).unwrap(), b"hello");
        let z2 = hex_decode("78da2bc94855282ccd4cce56482aca2fcf5348cbaf50c82acd2d2856c82f4b2d5228014ae72456552aa4e4a7eb8179a38a47158f2aa6aa6200e521459c").unwrap();
        let big = b"the quick brown fox jumps over the lazy dog. ".repeat(20);
        assert_eq!(zlib_decompress(&z2, 1 << 20).unwrap(), big);
        let g = hex_decode("1f8b08000000000000ffcb48cdc9c9070086a6103605000000").unwrap();
        assert_eq!(gzip_decompress(&g, 1024).unwrap(), b"hello");
    }

    #[test]
    fn gzip_and_zlib_roundtrip() {
        let c = gzip_compress(SAMPLE);
        assert_eq!(gzip_decompress(&c, 1 << 20).unwrap(), SAMPLE);
        let z = zlib_compress(SAMPLE);
        assert_eq!(zlib_decompress(&z, 1 << 20).unwrap(), SAMPLE);
        // Limit enforcement
        assert!(gzip_decompress(&c, 10).is_err());
        // Corruption detection
        let mut bad = c.clone();
        bad[12] ^= 0xff;
        assert!(gzip_decompress(&bad, 1 << 20).is_err());
    }

    #[test]
    fn adler_and_errors() {
        assert_eq!(adler32(b"hello"), 0x062c0215);
        assert!(zlib_decompress(&[0x78, 0x9c], 100).is_err());
        assert!(gzip_decompress(b"not gzip at all, really not", 100).is_err());
        assert!(inflate_raw(&[0xff, 0xff]).is_err());
    }
}
