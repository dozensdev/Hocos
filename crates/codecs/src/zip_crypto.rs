//! Pure-Rust ZIP encryption codecs:
//! - Legacy PKZIP ZipCrypto (stream cipher using CRC-32 table)
//! - WinZip AES-256 (AE-2: PBKDF2-HMAC-SHA1 + AES-256-CTR + HMAC-SHA1-80)
//! Zero external dependencies.

use crate::crypto::{constant_time_eq, sha1};
use std::sync::atomic::{AtomicU64, Ordering};

static SALT_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn hmac_sha1(key: &[u8], msg: &[u8]) -> [u8; 20] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let h = sha1(key);
        k[..20].copy_from_slice(&h);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(64 + msg.len());
    for &b in &k {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_hash = sha1(&inner);
    let mut outer = [0u8; 84];
    for i in 0..64 {
        outer[i] = k[i] ^ 0x5C;
    }
    outer[64..84].copy_from_slice(&inner_hash);
    sha1(&outer)
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    constant_time_eq(a, b)
}

#[cfg(windows)]
fn os_csprng(out: &mut [u8]) -> bool {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut core::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    for chunk in out.chunks_mut(u32::MAX as usize) {
        // SAFETY: `chunk` is a valid, uniquely borrowed mutable byte slice whose
        // length fits in `u32`, and `h_algorithm` is null with SYSTEM_PREFERRED_RNG.
        let status = unsafe {
            BCryptGenRandom(
                core::ptr::null_mut(),
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return false;
        }
    }
    true
}

#[cfg(unix)]
fn os_csprng(out: &mut [u8]) -> bool {
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(out).is_ok() {
            return true;
        }
    }
    false
}

#[cfg(not(any(unix, windows)))]
fn os_csprng(_out: &mut [u8]) -> bool {
    false
}

/// Fill `out` with cryptographically secure random bytes using the OS CSPRNG
/// (`BCryptGenRandom` on Windows, `/dev/urandom` on Unix).
pub fn fill_salt(out: &mut [u8]) {
    if out.is_empty() || os_csprng(out) {
        return;
    }
    // Defense-in-depth fallback for exotic targets without OS RNG files/APIs.
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let ctr = SALT_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut seed = nanos ^ ((std::process::id() as u128) << 64) ^ ((ctr as u128) << 96);
    for chunk in out.chunks_mut(20) {
        let mut h_seed = RandomState::new().build_hasher();
        h_seed.write_u128(seed);
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let mut buf = [0u8; 24];
        buf[..16].copy_from_slice(&seed.to_le_bytes());
        buf[16..].copy_from_slice(&h_seed.finish().to_le_bytes());
        let h = sha1(&buf);
        chunk.copy_from_slice(&h[..chunk.len()]);
    }
}

// ---------------------------------------------------------------------------
// Legacy PKZIP ZipCrypto
// ---------------------------------------------------------------------------

fn crc32_byte(crc: u32, b: u8) -> u32 {
    let mut c = crc ^ (b as u32);
    for _ in 0..8 {
        c = if (c & 1) != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
    }
    c
}

struct ZipCryptoKeys([u32; 3]);

impl ZipCryptoKeys {
    fn new(password: &[u8]) -> Self {
        let mut k = ZipCryptoKeys([0x1234_5678, 0x2345_6789, 0x3456_7890]);
        for &b in password {
            k.update(b);
        }
        k
    }
    fn update(&mut self, b: u8) {
        self.0[0] = crc32_byte(self.0[0], b);
        self.0[1] = self.0[1].wrapping_add(self.0[0] & 0xFF);
        self.0[1] = self.0[1].wrapping_mul(134_775_813).wrapping_add(1);
        self.0[2] = crc32_byte(self.0[2], (self.0[1] >> 24) as u8);
    }
    fn keystream_byte(&self) -> u8 {
        let t = (self.0[2] & 0xFFFF) | 2;
        ((t.wrapping_mul(t ^ 1)) >> 8) as u8
    }
}

pub fn zipcrypto_encrypt(data: &[u8], password: &[u8], crc: u32) -> Vec<u8> {
    let mut keys = ZipCryptoKeys::new(password);
    let mut hdr = [0u8; 12];
    fill_salt(&mut hdr[..11]);
    hdr[11] = (crc >> 24) as u8;
    let mut out = Vec::with_capacity(12 + data.len());
    for &b in &hdr {
        let k = keys.keystream_byte();
        keys.update(b);
        out.push(b ^ k);
    }
    for &b in data {
        let k = keys.keystream_byte();
        keys.update(b);
        out.push(b ^ k);
    }
    out
}

pub fn zipcrypto_decrypt(data: &[u8], password: &[u8], expected_crc: u32, mod_time: u16, use_time_check: bool) -> Result<Vec<u8>, String> {
    if data.len() < 12 {
        return Err("corrupt ZipCrypto payload (shorter than 12-byte header)".into());
    }
    let mut keys = ZipCryptoKeys::new(password);
    let mut last = 0u8;
    for &b in &data[..12] {
        let plain = b ^ keys.keystream_byte();
        keys.update(plain);
        last = plain;
    }
    let check_byte = if use_time_check { (mod_time >> 8) as u8 } else { (expected_crc >> 24) as u8 };
    if last != check_byte {
        return Err("wrong ZIP password (ZipCrypto header check failed)".into());
    }
    let mut out = Vec::with_capacity(data.len() - 12);
    for &b in &data[12..] {
        let plain = b ^ keys.keystream_byte();
        keys.update(plain);
        out.push(plain);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// PBKDF2-HMAC-SHA1 (RFC 2898, used by WinZip AES)
// ---------------------------------------------------------------------------

fn pbkdf2_hmac_sha1(password: &[u8], salt: &[u8], iterations: u32, out_len: usize) -> Vec<u8> {
    let mut dk = Vec::with_capacity(out_len);
    let blocks = out_len.div_ceil(20);
    for block_idx in 1..=(blocks as u32) {
        let mut msg = Vec::with_capacity(salt.len() + 4);
        msg.extend_from_slice(salt);
        msg.extend_from_slice(&block_idx.to_be_bytes());
        let mut u = hmac_sha1(password, &msg);
        let mut t = u;
        for _ in 1..iterations {
            u = hmac_sha1(password, &u);
            for i in 0..20 {
                t[i] ^= u[i];
            }
        }
        dk.extend_from_slice(&t);
    }
    dk.truncate(out_len);
    dk
}

// ---------------------------------------------------------------------------
// AES-256 (FIPS 197, 14 rounds)
// ---------------------------------------------------------------------------

const SBOX: [u8; 256] = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
];

const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

fn xtime(a: u8) -> u8 {
    (a << 1) ^ if (a & 0x80) != 0 { 0x1b } else { 0 }
}

fn aes256_expand_key(key: &[u8; 32]) -> [u8; 240] {
    let mut rk = [0u8; 240];
    rk[..32].copy_from_slice(key);
    let mut i = 32usize;
    let mut rcon_i = 0usize;
    let mut temp = [0u8; 4];
    while i < 240 {
        temp.copy_from_slice(&rk[i - 4..i]);
        if i % 32 == 0 {
            let t0 = SBOX[temp[1] as usize] ^ RCON[rcon_i];
            temp = [t0, SBOX[temp[2] as usize], SBOX[temp[3] as usize], SBOX[temp[0] as usize]];
            rcon_i += 1;
        } else if i % 32 == 16 {
            temp = [SBOX[temp[0] as usize], SBOX[temp[1] as usize], SBOX[temp[2] as usize], SBOX[temp[3] as usize]];
        }
        for j in 0..4 {
            rk[i + j] = rk[i - 32 + j] ^ temp[j];
        }
        i += 4;
    }
    rk
}

fn aes256_encrypt_block(rk: &[u8; 240], block: &[u8; 16]) -> [u8; 16] {
    let mut s = *block;
    for i in 0..16 {
        s[i] ^= rk[i];
    }
    for round in 1..=14usize {
        for b in &mut s {
            *b = SBOX[*b as usize];
        }
        // ShiftRows
        let t = s;
        s[1] = t[5]; s[5] = t[9]; s[9] = t[13]; s[13] = t[1];
        s[2] = t[10]; s[6] = t[14]; s[10] = t[2]; s[14] = t[6];
        s[3] = t[15]; s[7] = t[3]; s[11] = t[7]; s[15] = t[11];
        if round < 14 {
            // MixColumns
            for c in 0..4 {
                let off = c * 4;
                let a = s[off]; let b = s[off + 1]; let c0 = s[off + 2]; let d = s[off + 3];
                let t0 = a ^ b ^ c0 ^ d;
                s[off] ^= t0 ^ xtime(a ^ b);
                s[off + 1] ^= t0 ^ xtime(b ^ c0);
                s[off + 2] ^= t0 ^ xtime(c0 ^ d);
                s[off + 3] ^= t0 ^ xtime(d ^ a);
            }
        }
        let roff = round * 16;
        for i in 0..16 {
            s[i] ^= rk[roff + i];
        }
    }
    s
}

/// WinZip AES-CTR uses a 128-bit LITTLE-ENDIAN counter starting at 1.
fn aes256_ctr_winzip(key: &[u8; 32], data: &mut [u8]) {
    let rk = aes256_expand_key(key);
    let mut counter = 1u128;
    for chunk in data.chunks_mut(16) {
        let block = counter.to_le_bytes();
        let ks = aes256_encrypt_block(&rk, &block);
        for (b, k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
        counter = counter.wrapping_add(1);
    }
}

/// Encrypt payload using WinZip AE-2 AES-256.
/// Returns `salt (16) || pw_verify (2) || ciphertext || hmac_tag (10)`.
pub fn aes256_encrypt(data: &[u8], password: &[u8]) -> Vec<u8> {
    let mut salt = [0u8; 16];
    fill_salt(&mut salt);
    let derived = pbkdf2_hmac_sha1(password, &salt, 1000, 66); // 32 enc + 32 mac + 2 verify
    let mut enc_key = [0u8; 32];
    enc_key.copy_from_slice(&derived[0..32]);
    let mac_key = &derived[32..64];
    let pw_verify = &derived[64..66];

    let mut cipher = data.to_vec();
    aes256_ctr_winzip(&enc_key, &mut cipher);
    let mac = hmac_sha1(mac_key, &cipher);

    let mut out = Vec::with_capacity(16 + 2 + cipher.len() + 10);
    out.extend_from_slice(&salt);
    out.extend_from_slice(pw_verify);
    out.extend_from_slice(&cipher);
    out.extend_from_slice(&mac[..10]);
    out
}

/// Decrypt a WinZip AES payload (`strength`: 1=128, 2=192, 3=256; we support AES-256 = 3).
pub fn aes256_decrypt(payload: &[u8], password: &[u8], strength: u8) -> Result<Vec<u8>, String> {
    if strength != 3 {
        return Err(format!("only WinZip AES-256 (strength=3) is supported natively, got strength={}", strength));
    }
    if payload.len() < 16 + 2 + 10 {
        return Err("corrupt WinZip AES payload (too short)".into());
    }
    let salt = &payload[0..16];
    let pw_verify = &payload[16..18];
    let cipher = &payload[18..payload.len() - 10];
    let tag = &payload[payload.len() - 10..];

    let derived = pbkdf2_hmac_sha1(password, salt, 1000, 66);
    let mut enc_key = [0u8; 32];
    enc_key.copy_from_slice(&derived[0..32]);
    let mac_key = &derived[32..64];
    if !ct_eq(pw_verify, &derived[64..66]) {
        return Err("wrong ZIP password (AES verification bytes mismatch)".into());
    }
    let mac = hmac_sha1(mac_key, cipher);
    if !ct_eq(tag, &mac[..10]) {
        return Err("ZIP AES-256 authentication tag mismatch (corrupt or wrong password)".into());
    }
    let mut plain = cipher.to_vec();
    aes256_ctr_winzip(&enc_key, &mut plain);
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips197_aes256_vector() {
        let key: [u8; 32] = [
            0x00,0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08,0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f,
            0x10,0x11,0x12,0x13,0x14,0x15,0x16,0x17,0x18,0x19,0x1a,0x1b,0x1c,0x1d,0x1e,0x1f,
        ];
        let pt: [u8; 16] = [
            0x00,0x11,0x22,0x33,0x44,0x55,0x66,0x77,0x88,0x99,0xaa,0xbb,0xcc,0xdd,0xee,0xff,
        ];
        let expected: [u8; 16] = [
            0x8e,0xa2,0xb7,0xca,0x51,0x67,0x45,0xbf,0xea,0xfc,0x49,0x90,0x4b,0x49,0x60,0x89,
        ];
        let rk = aes256_expand_key(&key);
        assert_eq!(aes256_encrypt_block(&rk, &pt), expected);
    }

    #[test]
    fn zipcrypto_and_aes256_roundtrip() {
        let data = b"secret zip payload 1234567890!".repeat(5);
        let zc = zipcrypto_encrypt(&data, b"hunter2", 0x1234_5678);
        assert_eq!(zipcrypto_decrypt(&zc, b"hunter2", 0x1234_5678, 0, false).unwrap(), data);
        assert!(zipcrypto_decrypt(&zc, b"wrong", 0x1234_5678, 0, false).is_err());

        let ae = aes256_encrypt(&data, b"s3cr3t!");
        assert_eq!(aes256_decrypt(&ae, b"s3cr3t!", 3).unwrap(), data);
        assert!(aes256_decrypt(&ae, b"wrong", 3).is_err());
    }

    #[test]
    fn os_csprng_produces_distinct_entropy() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        assert!(os_csprng(&mut a), "expected OS CSPRNG to succeed on this platform");
        fill_salt(&mut b);
        assert_ne!(a, [0u8; 32]);
        assert_ne!(b, [0u8; 32]);
        assert_ne!(a, b);
    }
}
