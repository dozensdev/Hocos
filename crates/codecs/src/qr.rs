//! Compact pure-Rust QR Code generator (Byte mode, Versions 1–6, EC Level M).
//! Zero external dependencies; renders to module grid, SVG, Unicode ASCII, or RGBA.

/// QR version parameters for Error Correction Level M (1..=6).
/// `(version, size, total_data_bytes, ec_bytes_per_block, num_blocks, align_pos)`.
const VER_M: [(u8, usize, usize, usize, usize, &'static [usize]); 6] = [
    (1, 21, 16, 10, 1, &[]),
    (2, 25, 28, 16, 1, &[6, 18]),
    (3, 29, 44, 26, 1, &[6, 22]),
    (4, 33, 64, 18, 2, &[6, 26]),
    (5, 37, 86, 24, 2, &[6, 30]),
    (6, 41, 108, 16, 4, &[6, 34]),
];

// ---------------------------------------------------------------------------
// GF(256) Reed-Solomon (primitive polynomial 0x11D)
// ---------------------------------------------------------------------------

struct Gf256 {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf256 {
    fn new() -> Self {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x = 1u16;
        for i in 0..255usize {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11D;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Gf256 { exp, log }
    }
    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            0
        } else {
            self.exp[self.log[a as usize] as usize + self.log[b as usize] as usize]
        }
    }
    fn rs_encode(&self, data: &[u8], ec_len: usize) -> Vec<u8> {
        let mut gen = vec![1u8];
        for i in 0..ec_len {
            let mut next = vec![0u8; gen.len() + 1];
            let factor = self.exp[i];
            for (j, &g) in gen.iter().enumerate() {
                next[j] ^= g;
                next[j + 1] ^= self.mul(g, factor);
            }
            gen = next;
        }
        let mut rem = vec![0u8; ec_len];
        for &b in data {
            let factor = b ^ rem[0];
            rem.remove(0);
            rem.push(0);
            for (j, &g) in gen[1..].iter().enumerate() {
                rem[j] ^= self.mul(g, factor);
            }
        }
        rem
    }
}

// ---------------------------------------------------------------------------
// Bitstream encoding
// ---------------------------------------------------------------------------

struct Bits(Vec<bool>);

impl Bits {
    fn push(&mut self, val: u32, len: usize) {
        for i in (0..len).rev() {
            self.0.push(((val >> i) & 1) == 1);
        }
    }
    fn to_bytes(&self) -> Vec<u8> {
        self.0
            .chunks(8)
            .map(|c| c.iter().enumerate().fold(0u8, |acc, (i, &b)| acc | ((b as u8) << (7 - i))))
            .collect()
    }
}

fn encode_data(payload: &[u8]) -> Result<((u8, usize, usize, usize, usize, &'static [usize]), Vec<u8>), String> {
    let spec = VER_M
        .iter()
        .copied()
        .find(|s| payload.len() + 2 <= s.2)
        .ok_or_else(|| format!("QR payload too long ({} bytes; max 106 bytes for versions 1-6 EC-M)", payload.len()))?;
    let total_data = spec.2;
    let mut bits = Bits(Vec::with_capacity(total_data * 8));
    bits.push(0b0100, 4); // Byte mode
    bits.push(payload.len() as u32, 8); // char count (8 bits for versions 1..=9)
    for &b in payload {
        bits.push(b as u32, 8);
    }
    let cap = total_data * 8;
    let term = (cap - bits.0.len()).min(4);
    bits.push(0, term);
    while bits.0.len() % 8 != 0 {
        bits.0.push(false);
    }
    let mut data = bits.to_bytes();
    let pads = [0xECu8, 0x11u8];
    let mut pi = 0usize;
    while data.len() < total_data {
        data.push(pads[pi & 1]);
        pi += 1;
    }

    let gf = Gf256::new();
    let (_, _, _, ec_per_block, num_blocks, _) = spec;
    let block_len = total_data / num_blocks;
    let mut data_blocks: Vec<Vec<u8>> = Vec::with_capacity(num_blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(num_blocks);
    for b in 0..num_blocks {
        let slice = &data[b * block_len..(b + 1) * block_len];
        data_blocks.push(slice.to_vec());
        ec_blocks.push(gf.rs_encode(slice, ec_per_block));
    }

    let mut out = Vec::with_capacity(total_data + ec_per_block * num_blocks);
    for i in 0..block_len {
        for blk in &data_blocks {
            out.push(blk[i]);
        }
    }
    for i in 0..ec_per_block {
        for blk in &ec_blocks {
            out.push(blk[i]);
        }
    }
    Ok((spec, out))
}

// ---------------------------------------------------------------------------
// Matrix construction
// ---------------------------------------------------------------------------

fn place_finder(grid: &mut [Vec<i8>], r: usize, c: usize) {
    let n = grid.len() as isize;
    for dr in -1isize..=7 {
        for dc in -1isize..=7 {
            let rr = r as isize + dr;
            let cc = c as isize + dc;
            if rr < 0 || cc < 0 || rr >= n || cc >= n {
                continue;
            }
            let dark = (0..=6).contains(&dr)
                && (0..=6).contains(&dc)
                && (dr == 0 || dr == 6 || dc == 0 || dc == 6 || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
            grid[rr as usize][cc as usize] = if dark { 1 } else { 0 };
        }
    }
}

fn place_alignment(grid: &mut [Vec<i8>], r: usize, c: usize) {
    for dr in -2isize..=2 {
        for dc in -2isize..=2 {
            let dark = dr.abs() == 2 || dc.abs() == 2 || (dr == 0 && dc == 0);
            grid[(r as isize + dr) as usize][(c as isize + dc) as usize] = if dark { 1 } else { 0 };
        }
    }
}

fn reserve_format_and_timing(grid: &mut [Vec<i8>], size: usize) {
    for i in 8..size - 8 {
        let v = if i % 2 == 0 { 1 } else { 0 };
        if grid[6][i] == -1 {
            grid[6][i] = v;
        }
        if grid[i][6] == -1 {
            grid[i][6] = v;
        }
    }
    // Dark module
    grid[size - 8][8] = 1;
    // Reserve format strips with sentinel 2
    for i in 0..9 {
        if grid[8][i] == -1 {
            grid[8][i] = 2;
        }
        if grid[i][8] == -1 {
            grid[i][8] = 2;
        }
    }
    for i in size - 8..size {
        grid[8][i] = 2;
    }
    for i in size - 7..size {
        grid[i][8] = 2;
    }
}

fn mask_bit(mask: u8, r: usize, c: usize) -> bool {
    match mask {
        0 => (r + c) % 2 == 0,
        1 => r % 2 == 0,
        2 => c % 3 == 0,
        3 => (r + c) % 3 == 0,
        4 => ((r / 2) + (c / 3)) % 2 == 0,
        5 => ((r * c) % 2 + (r * c) % 3) == 0,
        6 => (((r * c) % 2 + (r * c) % 3) % 2) == 0,
        _ => (((r + c) % 2 + (r * c) % 3) % 2) == 0,
    }
}

fn format_bits_ec_m(mask: u8) -> u16 {
    // EC level M = 0b00
    let data = (mask as u16) << 10;
    let mut rem = data;
    for i in (10..=14).rev() {
        if ((rem >> i) & 1) == 1 {
            rem ^= 0x537u16 << (i - 10);
        }
    }
    (data | rem) ^ 0x5412u16
}

fn apply_format(grid: &mut [Vec<i8>], mask: u8) {
    let size = grid.len();
    let fmt = format_bits_ec_m(mask);
    let bit = |i: usize| ((fmt >> i) & 1) as i8;
    // Top-left copy
    for i in 0..6 {
        grid[8][i] = bit(14 - i);
    }
    grid[8][7] = bit(8);
    grid[8][8] = bit(7);
    grid[7][8] = bit(6);
    for i in 0..6 {
        grid[5 - i][8] = bit(5 - i);
    }
    // Bottom-left + top-right copy
    for i in 0..7 {
        grid[size - 1 - i][8] = bit(14 - i);
    }
    for i in 0..8 {
        grid[8][size - 8 + i] = bit(7 - i);
    }
}

fn penalty(grid: &[Vec<i8>]) -> usize {
    let n = grid.len();
    let mut score = 0usize;
    for r in 0..n {
        let mut run = 1usize;
        for c in 1..n {
            if grid[r][c] == grid[r][c - 1] {
                run += 1;
            } else {
                if run >= 5 {
                    score += run - 2;
                }
                run = 1;
            }
        }
        if run >= 5 {
            score += run - 2;
        }
    }
    for c in 0..n {
        let mut run = 1usize;
        for r in 1..n {
            if grid[r][c] == grid[r - 1][c] {
                run += 1;
            } else {
                if run >= 5 {
                    score += run - 2;
                }
                run = 1;
            }
        }
        if run >= 5 {
            score += run - 2;
        }
    }
    let dark: usize = grid.iter().flat_map(|r| r.iter()).filter(|&&v| v == 1).count();
    let total = n * n;
    let pct = dark * 100 / total;
    score + (pct.abs_diff(50) / 5) * 10
}

#[derive(Debug, Clone)]
pub struct QrCode {
    pub version: u8,
    pub size: usize,
    pub modules: Vec<Vec<bool>>,
}

/// Encode text/bytes into a QR Code (Versions 1–6, EC Level M).
pub fn encode(text: &str) -> Result<QrCode, String> {
    let (spec, codewords) = encode_data(text.as_bytes())?;
    let (version, size, _, _, _, align) = spec;
    let mut base = vec![vec![-1i8; size]; size];
    place_finder(&mut base, 0, 0);
    place_finder(&mut base, 0, size - 7);
    place_finder(&mut base, size - 7, 0);
    for &r in align {
        for &c in align {
            if base[r][c] == -1 {
                place_alignment(&mut base, r, c);
            }
        }
    }
    reserve_format_and_timing(&mut base, size);

    // Place data bits in zig-zag columns
    let mut is_data = vec![vec![false; size]; size];
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut col = size as isize - 1;
    let mut up = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..size {
            let r = if up { size - 1 - step } else { step };
            for dx in 0..2isize {
                let c = (col - dx) as usize;
                if base[r][c] == -1 {
                    let v = if bit_idx < total_bits {
                        ((codewords[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) as i8
                    } else {
                        0
                    };
                    base[r][c] = v;
                    is_data[r][c] = true;
                    bit_idx += 1;
                }
            }
        }
        col -= 2;
        up = !up;
    }

    let mut best_score = usize::MAX;
    let mut best_grid = base.clone();
    for mask in 0..8u8 {
        let mut g = base.clone();
        for r in 0..size {
            for c in 0..size {
                if is_data[r][c] && mask_bit(mask, r, c) {
                    g[r][c] ^= 1;
                }
            }
        }
        apply_format(&mut g, mask);
        let p = penalty(&g);
        if p < best_score {
            best_score = p;
            best_grid = g;
        }
    }
    let modules = best_grid
        .into_iter()
        .map(|row| row.into_iter().map(|v| v == 1).collect())
        .collect();
    Ok(QrCode { version, size, modules })
}

impl QrCode {
    pub fn to_svg(&self, scale: usize, margin: usize) -> String {
        let dim = (self.size + margin * 2) * scale;
        let mut s = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {dim} {dim}\" width=\"{dim}\" height=\"{dim}\" shape-rendering=\"crispEdges\"><rect width=\"100%\" height=\"100%\" fill=\"#fff\"/><path fill=\"#000\" d=\""
        );
        for (r, row) in self.modules.iter().enumerate() {
            for (c, &dark) in row.iter().enumerate() {
                if dark {
                    let x = (c + margin) * scale;
                    let y = (r + margin) * scale;
                    s.push_str(&format!("M{x} {y}h{scale}v{scale}h-{scale}z"));
                }
            }
        }
        s.push_str("\"/></svg>");
        s
    }

    pub fn to_ascii(&self, margin: usize) -> String {
        let total = self.size + margin * 2;
        let at = |r: usize, c: usize| -> bool {
            if r < margin || c < margin || r >= margin + self.size || c >= margin + self.size {
                false
            } else {
                self.modules[r - margin][c - margin]
            }
        };
        let mut out = String::new();
        let mut r = 0;
        while r < total {
            for c in 0..total {
                let top = at(r, c);
                let bot = if r + 1 < total { at(r + 1, c) } else { false };
                out.push(match (top, bot) {
                    (true, true) => '█',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (false, false) => ' ',
                });
            }
            out.push('\n');
            r += 2;
        }
        out
    }

    pub fn to_rgba(&self, scale: usize, margin: usize) -> crate::image::RgbaImage {
        let dim = ((self.size + margin * 2) * scale) as u32;
        let mut pixels = vec![255u8; (dim * dim * 4) as usize];
        for (r, row) in self.modules.iter().enumerate() {
            for (c, &dark) in row.iter().enumerate() {
                if !dark {
                    continue;
                }
                for dy in 0..scale {
                    let py = ((r + margin) * scale + dy) as u32;
                    for dx in 0..scale {
                        let px = ((c + margin) * scale + dx) as u32;
                        let off = ((py * dim + px) * 4) as usize;
                        pixels[off] = 0;
                        pixels[off + 1] = 0;
                        pixels[off + 2] = 0;
                        pixels[off + 3] = 255;
                    }
                }
            }
        }
        crate::image::RgbaImage { width: dim, height: dim, pixels }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_versions_and_renders() {
        let q = encode("https://example.com").unwrap();
        assert_eq!(q.version, 2);
        assert_eq!(q.size, 25);
        assert!(q.modules[0][0] && q.modules[0][6] && q.modules[6][0]);
        assert!(q.to_svg(4, 2).contains("<svg"));
        assert!(!q.to_ascii(1).is_empty());
        let img = q.to_rgba(2, 1);
        assert_eq!(img.width, 54);
    }

    #[test]
    fn rejects_oversize_payload() {
        assert!(encode(&"a".repeat(200)).is_err());
    }
}
