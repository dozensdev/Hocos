//! ZIP (PKZIP / store + deflate) and TAR (ustar + GNU long names) readers and
//! writers, plus archive path sanitization for safe extraction.

use crate::compress::{deflate_raw, inflate_raw_limited};
use crate::crypto::crc32;
use crate::zip_crypto;

// ---------------------------------------------------------------------------
// ZIP (Store, Deflate, ZIP64, ZipCrypto, WinZip AES-256, real DOS timestamps)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZipEncryption {
    None,
    ZipCrypto,
    Aes256,
}

#[derive(Clone, Debug, Default)]
pub struct ZipWriteOpts {
    pub password: Option<String>,
    pub encryption: Option<ZipEncryption>,
    pub comment: Option<String>,
    pub force_zip64: bool,
}

#[derive(Clone, Debug)]
pub struct ZipEntry {
    pub name: String,
    pub method: u16,
    pub flags: u16,
    pub crc32: u32,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub data_offset: usize,
    pub is_dir: bool,
    pub unix_mode: Option<u32>,
    pub mod_time: u16,
    pub mod_date: u16,
    pub encrypted: bool,
    pub aes_version: u16,
    pub aes_strength: u8,
    pub aes_method: u16,
}

#[derive(Debug)]
pub struct ZipArchive {
    pub entries: Vec<ZipEntry>,
    data: Vec<u8>,
    comment: String,
}

fn rd_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn rd_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3], b[off + 4], b[off + 5], b[off + 6], b[off + 7]])
}

/// Current UTC time encoded as MS-DOS `(mod_time, mod_date)`.
pub fn now_dos_datetime() -> (u16, u16) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(315_532_800); // 1980-01-01
    let days = (secs / 86_400) as i64;
    let sod = secs % 86_400;
    let hour = (sod / 3600) as u16;
    let min = ((sod % 3600) / 60) as u16;
    let sec = ((sod % 60) / 2) as u16;
    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let mut y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u16;
    if m <= 2 {
        y += 1;
    }
    let yr = (y - 1980).clamp(0, 127) as u16;
    let mod_time = (hour << 11) | (min << 5) | sec;
    let mod_date = (yr << 9) | (m << 5) | d;
    (mod_time, mod_date)
}

impl ZipArchive {
    /// Parse the central directory (supports standard ZIP and ZIP64, ZipCrypto and WinZip AES-256).
    pub fn read(data: Vec<u8>) -> Result<ZipArchive, String> {
        if data.len() < 22 {
            return Err("not a ZIP archive: file is too short".into());
        }
        let min_pos = data.len().saturating_sub(22 + 65535);
        let mut eocd = None;
        let mut i = data.len() - 22;
        loop {
            if data[i] == 0x50 && data[i + 1] == 0x4b && data[i + 2] == 0x05 && data[i + 3] == 0x06 {
                eocd = Some(i);
                break;
            }
            if i == min_pos {
                break;
            }
            i -= 1;
        }
        let eocd = eocd.ok_or("not a ZIP archive: end-of-central-directory record not found")?;
        let disk = rd_u16(&data, eocd + 4);
        let cd_disk = rd_u16(&data, eocd + 6);
        let mut entries_total = rd_u16(&data, eocd + 10) as u64;
        let mut cd_size = rd_u32(&data, eocd + 12) as u64;
        let mut cd_offset = rd_u32(&data, eocd + 16) as u64;
        let comment_len = rd_u16(&data, eocd + 20) as usize;
        if disk != 0 || cd_disk != 0 {
            return Err("multi-disk ZIP archives are not supported".into());
        }

        // ZIP64 End of Central Directory Locator (20 bytes right before EOCD)
        if (entries_total == 0xffff || cd_size == 0xffff_ffff || cd_offset == 0xffff_ffff) && eocd >= 20 {
            let loc = eocd - 20;
            if rd_u32(&data, loc) == 0x0706_4b50 {
                if let Ok(eocd64_off) = usize::try_from(rd_u64(&data, loc + 8)) {
                    if eocd64_off.checked_add(56).map(|e| e <= data.len()).unwrap_or(false)
                        && rd_u32(&data, eocd64_off) == 0x0606_4b50
                    {
                        entries_total = rd_u64(&data, eocd64_off + 32);
                        cd_size = rd_u64(&data, eocd64_off + 40);
                        cd_offset = rd_u64(&data, eocd64_off + 48);
                    }
                }
            }
        }

        let cd_off_us = cd_offset as usize;
        let cd_size_us = cd_size as usize;
        if cd_off_us.checked_add(cd_size_us).map(|e| e > data.len()).unwrap_or(true) {
            return Err("corrupt ZIP: central directory is out of bounds".into());
        }
        let mut entries = Vec::with_capacity(entries_total.min(65536) as usize);
        let mut pos = cd_off_us;
        let cd_end = cd_off_us + cd_size_us;
        for _ in 0..entries_total {
            if pos + 46 > cd_end || rd_u32(&data, pos) != 0x0201_4b50 {
                return Err("corrupt ZIP: bad central directory entry".into());
            }
            let flags = rd_u16(&data, pos + 8);
            let method = rd_u16(&data, pos + 10);
            let mod_time = rd_u16(&data, pos + 12);
            let mod_date = rd_u16(&data, pos + 14);
            let crc = rd_u32(&data, pos + 16);
            let mut csize = rd_u32(&data, pos + 20) as u64;
            let mut usize_ = rd_u32(&data, pos + 24) as u64;
            let name_len = rd_u16(&data, pos + 28) as usize;
            let extra_len = rd_u16(&data, pos + 30) as usize;
            let e_comment_len = rd_u16(&data, pos + 32) as usize;
            let external_attrs = rd_u32(&data, pos + 38);
            let mut local_off = rd_u32(&data, pos + 42) as u64;
            let name_start = pos + 46;
            let name_end = name_start + name_len;
            let extra_end = name_end + extra_len;
            if extra_end + e_comment_len > cd_end {
                return Err("corrupt ZIP: truncated central directory entry".into());
            }
            let name = String::from_utf8_lossy(&data[name_start..name_end]).into_owned();

            // Parse extra fields: ZIP64 (0x0001) and WinZip AES (0x9901)
            let mut aes_version = 0u16;
            let mut aes_strength = 0u8;
            let mut aes_method = 0u16;
            let mut ep = name_end;
            while ep + 4 <= extra_end {
                let id = rd_u16(&data, ep);
                let sz = rd_u16(&data, ep + 2) as usize;
                let eb = ep + 4;
                if eb + sz > extra_end {
                    break;
                }
                if id == 0x0001 {
                    let mut p = eb;
                    if usize_ == 0xffff_ffff && p + 8 <= eb + sz {
                        usize_ = rd_u64(&data, p);
                        p += 8;
                    }
                    if csize == 0xffff_ffff && p + 8 <= eb + sz {
                        csize = rd_u64(&data, p);
                        p += 8;
                    }
                    if local_off == 0xffff_ffff && p + 8 <= eb + sz {
                        local_off = rd_u64(&data, p);
                    }
                } else if id == 0x9901 && sz >= 7 {
                    aes_version = rd_u16(&data, eb);
                    aes_strength = data[eb + 4];
                    aes_method = rd_u16(&data, eb + 5);
                }
                ep = eb + sz;
            }

            let lo = local_off as usize;
            if lo + 30 > data.len() || rd_u32(&data, lo) != 0x0403_4b50 {
                return Err(format!("corrupt ZIP: bad local header for '{}'", name));
            }
            let l_name_len = rd_u16(&data, lo + 26) as usize;
            let l_extra_len = rd_u16(&data, lo + 28) as usize;
            let data_offset = lo + 30 + l_name_len + l_extra_len;
            if (data_offset as u64).saturating_add(csize) > data.len() as u64 {
                return Err(format!("corrupt ZIP: data for '{}' is out of bounds", name));
            }
            let unix_mode = if external_attrs >> 16 != 0 { Some(external_attrs >> 16) } else { None };
            let is_dir = name.ends_with('/')
                || unix_mode.map(|m| m & 0o170000 == 0o040000).unwrap_or(false)
                || (external_attrs & 0x10 != 0 && usize_ == 0);
            let encrypted = (flags & 1) != 0 || method == 99;
            entries.push(ZipEntry {
                name,
                method,
                flags,
                crc32: crc,
                compressed_size: csize,
                uncompressed_size: usize_,
                data_offset,
                is_dir,
                unix_mode,
                mod_time,
                mod_date,
                encrypted,
                aes_version,
                aes_strength,
                aes_method,
            });
            pos = extra_end + e_comment_len;
        }
        let comment = if comment_len > 0 && eocd + 22 + comment_len <= data.len() {
            String::from_utf8_lossy(&data[eocd + 22..eocd + 22 + comment_len]).into_owned()
        } else {
            String::new()
        };
        Ok(ZipArchive { entries, data, comment })
    }

    pub fn comment(&self) -> &str {
        &self.comment
    }

    /// Extract one entry (unencrypted), enforcing size limit and verifying CRC-32.
    pub fn entry_data(&self, index: usize, max_bytes: usize) -> Result<Vec<u8>, String> {
        self.entry_data_with_password(index, max_bytes, None)
    }

    /// Extract one entry with optional password (supports none, ZipCrypto, and WinZip AES-256).
    pub fn entry_data_with_password(&self, index: usize, max_bytes: usize, password: Option<&str>) -> Result<Vec<u8>, String> {
        let e = self.entries.get(index).ok_or("ZIP entry index out of range")?;
        if e.uncompressed_size > max_bytes as u64 {
            return Err(format!(
                "ZIP entry '{}' would expand to {} bytes, above the limit of {} bytes",
                e.name, e.uncompressed_size, max_bytes
            ));
        }
        let start = e.data_offset;
        let end = start + e.compressed_size as usize;
        let raw = &self.data[start..end];

        let (plain_stream, real_method, check_crc) = if e.method == 99 {
            let pw = password.ok_or_else(|| format!("ZIP entry '{}' is AES-256 encrypted (password required)", e.name))?;
            let dec = zip_crypto::aes256_decrypt(raw, pw.as_bytes(), e.aes_strength)?;
            // AE-2 sets CRC=0; AE-1 verifies CRC-32.
            (dec, e.aes_method, e.aes_version == 1)
        } else if (e.flags & 1) != 0 {
            let pw = password.ok_or_else(|| format!("ZIP entry '{}' is encrypted (password required)", e.name))?;
            let use_time_check = (e.flags & (1 << 3)) != 0;
            let dec = zip_crypto::zipcrypto_decrypt(raw, pw.as_bytes(), e.crc32, e.mod_time, use_time_check)?;
            (dec, e.method, true)
        } else {
            (raw.to_vec(), e.method, true)
        };

        let out = match real_method {
            0 => plain_stream,
            8 => inflate_raw_limited(&plain_stream, max_bytes)?,
            other => return Err(format!("unsupported ZIP compression method {} for '{}'", other, e.name)),
        };
        if out.len() as u64 != e.uncompressed_size {
            return Err(format!("corrupt ZIP entry '{}': size mismatch", e.name));
        }
        if check_crc && crc32(&out) != e.crc32 {
            return Err(format!("corrupt ZIP entry '{}': CRC-32 mismatch", e.name));
        }
        Ok(out)
    }
}

#[derive(Debug)]
pub struct ZipInput {
    pub name: String,
    pub data: Vec<u8>,
    pub is_dir: bool,
    pub compress: bool,
}

/// Build a standard unencrypted ZIP archive in memory.
pub fn write_zip(entries: &[ZipInput]) -> Result<Vec<u8>, String> {
    write_zip_with_opts(entries, &ZipWriteOpts::default())
}

/// Build a ZIP / ZIP64 archive with optional encryption (ZipCrypto or WinZip AES-256),
/// real DOS timestamps, and optional archive comment.
pub fn write_zip_with_opts(entries: &[ZipInput], opts: &ZipWriteOpts) -> Result<Vec<u8>, String> {
    let enc = match (&opts.password, opts.encryption) {
        (Some(pw), Some(mode)) if !pw.is_empty() => mode,
        (Some(pw), None) if !pw.is_empty() => ZipEncryption::Aes256,
        _ => ZipEncryption::None,
    };
    let pw_bytes = opts.password.as_deref().unwrap_or("").as_bytes();
    let (mod_time, mod_date) = now_dos_datetime();
    let comment_bytes = opts.comment.as_deref().unwrap_or("").as_bytes();
    if comment_bytes.len() > 0xffff {
        return Err("ZIP comment exceeds 65535 bytes".into());
    }

    let mut need_zip64 = opts.force_zip64 || entries.len() >= 0xffff;
    let mut out: Vec<u8> = Vec::new();
    let mut central: Vec<u8> = Vec::new();

    for entry in entries {
        let name = entry.name.replace('\\', "/");
        if name.is_empty() {
            return Err("ZIP entry name must not be empty".into());
        }
        let name_bytes = name.as_bytes();
        if name_bytes.len() > 0xffff {
            return Err(format!("ZIP entry name is too long: '{}'", name));
        }

        let crc = crc32(&entry.data);
        let usize_64 = entry.data.len() as u64;
        let (comp_method, comp_bytes): (u16, Vec<u8>) = if entry.is_dir || entry.data.is_empty() {
            (0, Vec::new())
        } else {
            let deflated = if entry.compress { deflate_raw(&entry.data) } else { Vec::new() };
            if entry.compress && deflated.len() < entry.data.len() {
                (8, deflated)
            } else {
                (0, entry.data.clone())
            }
        };

        let mut flags = 0x0800u16; // UTF-8
        let mut header_method = comp_method;
        let mut header_crc = crc;
        let mut extra_aes = Vec::new();
        let payload = if entry.is_dir {
            Vec::new()
        } else {
            match enc {
                ZipEncryption::None => comp_bytes,
                ZipEncryption::ZipCrypto => {
                    flags |= 1;
                    zip_crypto::zipcrypto_encrypt(&comp_bytes, pw_bytes, crc)
                }
                ZipEncryption::Aes256 => {
                    flags |= 1;
                    header_method = 99;
                    header_crc = 0; // AE-2 omits CRC-32 (uses HMAC-SHA1-80 instead)
                    extra_aes.extend_from_slice(&0x9901u16.to_le_bytes());
                    extra_aes.extend_from_slice(&7u16.to_le_bytes());
                    extra_aes.extend_from_slice(&2u16.to_le_bytes()); // AE-2
                    extra_aes.extend_from_slice(b"AE");
                    extra_aes.push(3u8); // AES-256
                    extra_aes.extend_from_slice(&comp_method.to_le_bytes());
                    zip_crypto::aes256_encrypt(&comp_bytes, pw_bytes)
                }
            }
        };

        let csize_64 = payload.len() as u64;
        let local_off_64 = out.len() as u64;
        let entry_z64 = opts.force_zip64 || usize_64 >= 0xffff_ffff || csize_64 >= 0xffff_ffff || local_off_64 >= 0xffff_ffff;
        if entry_z64 {
            need_zip64 = true;
        }
        let ver_needed: u16 = if entry_z64 { 45 } else if enc == ZipEncryption::Aes256 { 51 } else { 20 };

        let mut extra_local = Vec::new();
        let mut extra_cd = Vec::new();
        if entry_z64 {
            let mut z = Vec::new();
            z.extend_from_slice(&0x0001u16.to_le_bytes());
            z.extend_from_slice(&24u16.to_le_bytes());
            z.extend_from_slice(&usize_64.to_le_bytes());
            z.extend_from_slice(&csize_64.to_le_bytes());
            z.extend_from_slice(&local_off_64.to_le_bytes());
            extra_cd.extend_from_slice(&z);

            extra_local.extend_from_slice(&0x0001u16.to_le_bytes());
            extra_local.extend_from_slice(&16u16.to_le_bytes());
            extra_local.extend_from_slice(&usize_64.to_le_bytes());
            extra_local.extend_from_slice(&csize_64.to_le_bytes());
        }
        extra_local.extend_from_slice(&extra_aes);
        extra_cd.extend_from_slice(&extra_aes);

        let hdr_csize = if entry_z64 { 0xffff_ffff } else { csize_64 as u32 };
        let hdr_usize = if entry_z64 { 0xffff_ffff } else { usize_64 as u32 };
        let hdr_off = if entry_z64 { 0xffff_ffff } else { local_off_64 as u32 };

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&ver_needed.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&header_method.to_le_bytes());
        out.extend_from_slice(&mod_time.to_le_bytes());
        out.extend_from_slice(&mod_date.to_le_bytes());
        out.extend_from_slice(&header_crc.to_le_bytes());
        out.extend_from_slice(&hdr_csize.to_le_bytes());
        out.extend_from_slice(&hdr_usize.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(extra_local.len() as u16).to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&extra_local);
        out.extend_from_slice(&payload);

        // Central directory entry
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&0x032Du16.to_le_bytes()); // Unix, spec 4.5
        central.extend_from_slice(&ver_needed.to_le_bytes());
        central.extend_from_slice(&flags.to_le_bytes());
        central.extend_from_slice(&header_method.to_le_bytes());
        central.extend_from_slice(&mod_time.to_le_bytes());
        central.extend_from_slice(&mod_date.to_le_bytes());
        central.extend_from_slice(&header_crc.to_le_bytes());
        central.extend_from_slice(&hdr_csize.to_le_bytes());
        central.extend_from_slice(&hdr_usize.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&(extra_cd.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        let mode: u32 = if entry.is_dir { 0o040755 } else { 0o100644 };
        central.extend_from_slice(&(mode << 16).to_le_bytes());
        central.extend_from_slice(&hdr_off.to_le_bytes());
        central.extend_from_slice(name_bytes);
        central.extend_from_slice(&extra_cd);
    }

    let cd_offset_64 = out.len() as u64;
    let cd_size_64 = central.len() as u64;
    let count_64 = entries.len() as u64;
    if cd_offset_64 >= 0xffff_ffff || cd_size_64 >= 0xffff_ffff {
        need_zip64 = true;
    }
    out.extend_from_slice(&central);

    if need_zip64 {
        let eocd64_off = out.len() as u64;
        // ZIP64 End of Central Directory record (56 bytes)
        out.extend_from_slice(&0x0606_4b50u32.to_le_bytes());
        out.extend_from_slice(&44u64.to_le_bytes()); // remaining size
        out.extend_from_slice(&0x032Du16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&count_64.to_le_bytes());
        out.extend_from_slice(&count_64.to_le_bytes());
        out.extend_from_slice(&cd_size_64.to_le_bytes());
        out.extend_from_slice(&cd_offset_64.to_le_bytes());
        // ZIP64 EOCD Locator (20 bytes)
        out.extend_from_slice(&0x0706_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&eocd64_off.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
    }

    let eocd_count = if need_zip64 { 0xffff } else { count_64 as u16 };
    let eocd_cd_sz = if need_zip64 { 0xffff_ffff } else { cd_size_64 as u32 };
    let eocd_cd_off = if need_zip64 { 0xffff_ffff } else { cd_offset_64 as u32 };

    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&eocd_count.to_le_bytes());
    out.extend_from_slice(&eocd_count.to_le_bytes());
    out.extend_from_slice(&eocd_cd_sz.to_le_bytes());
    out.extend_from_slice(&eocd_cd_off.to_le_bytes());
    out.extend_from_slice(&(comment_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(comment_bytes);
    Ok(out)
}

// ---------------------------------------------------------------------------
// TAR
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TarEntry {
    pub name: String,
    pub size: u64,
    pub mode: u32,
    pub mtime: u64,
    pub typeflag: u8,
    pub linkname: String,
    pub data_offset: usize,
}

pub fn read_tar(data: &[u8]) -> Result<Vec<TarEntry>, String> {
    let mut entries = Vec::new();
    let mut pos = 0usize;
    let mut pending_longname: Option<String> = None;
    let mut pending_pax_path: Option<String> = None;
    while pos + 512 <= data.len() {
        let h = &data[pos..pos + 512];
        if h.iter().all(|&b| b == 0) {
            break;
        }
        // Verify checksum (unsigned sum with the checksum field as spaces).
        let stored = parse_tar_num(&h[148..156])?;
        let mut sum: u64 = 0;
        for (i, &b) in h.iter().enumerate() {
            sum += if (148..156).contains(&i) { 0x20 } else { b as u64 };
        }
        if sum != stored {
            return Err(format!("corrupt TAR header at offset {}: checksum mismatch", pos));
        }
        let mut name = cstr(&h[0..100]);
        let prefix = cstr(&h[345..500]);
        if !prefix.is_empty() {
            name = format!("{}/{}", prefix, name);
        }
        let size = parse_tar_num(&h[124..136])?;
        let mode = parse_tar_num(&h[100..108]).unwrap_or(0o644) as u32;
        let mtime = parse_tar_num(&h[136..148]).unwrap_or(0);
        let typeflag = h[156];
        let linkname = cstr(&h[157..257]);
        let data_offset = pos + 512;
        let padded = ((size + 511) / 512) * 512;
        if data_offset as u64 + padded > data.len() as u64 {
            return Err(format!("corrupt TAR: data for '{}' is truncated", name));
        }
        match typeflag {
            b'L' => {
                let raw = &data[data_offset..data_offset + size as usize];
                pending_longname = Some(cstr(raw));
            }
            b'x' => {
                let raw = &data[data_offset..data_offset + size as usize];
                let text = String::from_utf8_lossy(raw);
                for line in text.lines() {
                    if let Some(rest) = line.strip_prefix("path=") {
                        // pax path format: "path=<len> <content>" or plain
                        pending_pax_path = Some(rest.split_once(' ').map(|(_, v)| v).unwrap_or(rest).to_string());
                    }
                }
            }
            b'g' => {}
            _ => {
                if let Some(long) = pending_longname.take() {
                    name = long;
                }
                if let Some(p) = pending_pax_path.take() {
                    name = p;
                }
                entries.push(TarEntry { name, size, mode, mtime, typeflag, linkname, data_offset });
            }
        }
        pos = data_offset + padded as usize;
    }
    Ok(entries)
}

/// Borrow the data of a TAR entry.
pub fn tar_entry_data<'a>(data: &'a [u8], entry: &TarEntry) -> Result<&'a [u8], String> {
    let end = entry.data_offset as u64 + entry.size;
    if end > data.len() as u64 {
        return Err(format!("TAR entry '{}' data is out of bounds", entry.name));
    }
    Ok(&data[entry.data_offset..end as usize])
}

fn cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn parse_tar_num(field: &[u8]) -> Result<u64, String> {
    if field.is_empty() {
        return Ok(0);
    }
    if field[0] & 0x80 != 0 {
        // GNU base-256 encoding
        let mut v: u64 = (field[0] & 0x7f) as u64;
        for &b in &field[1..] {
            v = v.checked_shl(8).ok_or("TAR number overflow")? | b as u64;
        }
        return Ok(v);
    }
    let s: String = field.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    let t = s.trim();
    if t.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(t, 8).map_err(|_| format!("invalid octal number in TAR header: '{}'", t))
}

#[derive(Debug)]
pub struct TarInput {
    pub name: String,
    pub data: Vec<u8>,
    pub is_dir: bool,
}

fn tar_write_octal(field: &mut [u8], value: u64) {
    let width = field.len() - 1;
    let s = format!("{:0width$o}", value, width = width);
    let bytes = s.as_bytes();
    let start = if bytes.len() > width { bytes.len() - width } else { 0 };
    let n = bytes.len() - start;
    field[..n].copy_from_slice(&bytes[start..]);
    for b in field[n..].iter_mut() {
        *b = 0;
    }
}

fn tar_header(name: &str, prefix: &str, size: u64, mode: u32, typeflag: u8, linkname: &str) -> [u8; 512] {
    let mut h = [0u8; 512];
    let nb = name.as_bytes();
    h[..nb.len().min(100)].copy_from_slice(&nb[..nb.len().min(100)]);
    tar_write_octal(&mut h[100..108], mode as u64);
    tar_write_octal(&mut h[108..116], 0);
    tar_write_octal(&mut h[116..124], 0);
    tar_write_octal(&mut h[124..136], size);
    tar_write_octal(&mut h[136..148], 0);
    for b in h[148..156].iter_mut() {
        *b = b' ';
    }
    h[156] = typeflag;
    let lb = linkname.as_bytes();
    h[157..157 + lb.len().min(100)].copy_from_slice(&lb[..lb.len().min(100)]);
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    let pb = prefix.as_bytes();
    h[345..345 + pb.len().min(155)].copy_from_slice(&pb[..pb.len().min(155)]);
    let sum: u64 = h.iter().map(|&b| b as u64).sum();
    let chk = format!("{:06o}\0 ", sum);
    h[148..156].copy_from_slice(&chk.as_bytes()[..8]);
    h
}

/// Split a long path into ustar prefix/name fields, or None if impossible.
fn split_ustar_path(path: &str) -> Option<(String, String)> {
    if path.len() <= 100 {
        return Some((String::new(), path.to_string()));
    }
    let bytes = path.as_bytes();
    for i in (1..bytes.len()).rev() {
        if bytes[i] == b'/' {
            let prefix = &path[..i];
            let name = &path[i + 1..];
            if prefix.len() <= 155 && !name.is_empty() && name.len() <= 100 {
                return Some((prefix.to_string(), name.to_string()));
            }
        }
    }
    None
}

/// Build a ustar TAR archive (GNU long-name extension for very long paths).
pub fn write_tar(entries: &[TarInput]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    for e in entries {
        let mut name = e.name.replace('\\', "/");
        if e.is_dir && !name.ends_with('/') {
            name.push('/');
        }
        let (prefix, short_name) = match split_ustar_path(&name) {
            Some(v) => v,
            None => {
                // GNU long name entry
                let mut long_data = name.as_bytes().to_vec();
                long_data.push(0);
                let lh = tar_header("././@LongLink", "", long_data.len() as u64, 0o644, b'L', "");
                out.extend_from_slice(&lh);
                out.extend_from_slice(&long_data);
                let pad = (512 - (long_data.len() % 512)) % 512;
                out.extend(std::iter::repeat(0u8).take(pad));
                (String::new(), name.chars().take(100).collect::<String>())
            }
        };
        let typeflag = if e.is_dir { b'5' } else { b'0' };
        let size = if e.is_dir { 0 } else { e.data.len() as u64 };
        let mode = if e.is_dir { 0o755 } else { 0o644 };
        let h = tar_header(&short_name, &prefix, size, mode, typeflag, "");
        out.extend_from_slice(&h);
        if size > 0 {
            out.extend_from_slice(&e.data);
            let pad = (512 - (e.data.len() % 512)) % 512;
            out.extend(std::iter::repeat(0u8).take(pad));
        }
    }
    out.extend(std::iter::repeat(0u8).take(1024));
    out
}

// ---------------------------------------------------------------------------
// Path safety for archive extraction
// ---------------------------------------------------------------------------

/// Validate an archive entry path: must be relative, no drive letters, no
/// `..` segments, no NUL bytes. Returns the cleaned path (forward slashes).
pub fn safe_entry_path(name: &str) -> Option<String> {
    if name.is_empty() || name.contains('\0') {
        return None;
    }
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    // Reject Windows drive letters like "C:" or UNC handled above.
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => return None,
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Check a zip bomb ratio and total size budget. Returns an error string when
/// the archive exceeds the limits.
pub fn check_archive_budget(
    entries: usize,
    total_uncompressed: u64,
    total_compressed: u64,
    max_entries: usize,
    max_bytes: u64,
    max_ratio: u64,
) -> Result<(), String> {
    if entries > max_entries {
        return Err(format!("archive has {} entries, above the limit of {}", entries, max_entries));
    }
    if total_uncompressed > max_bytes {
        return Err(format!(
            "archive expands to {} bytes, above the limit of {} bytes",
            total_uncompressed, max_bytes
        ));
    }
    if total_compressed > 0 && max_ratio > 0 && total_uncompressed / total_compressed.max(1) > max_ratio {
        return Err(format!(
            "archive compression ratio {}:1 exceeds the limit of {}:1 (possible zip bomb)",
            total_uncompressed / total_compressed.max(1),
            max_ratio
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode::base64_decode;

    const ZIP_DEFLATED_B64: &str = "UEsDBBQAAAAIAEiqlF2budo7GwAAANwAAAANAAAAZGlyL2hlbGxvLnR4dPNIzcnJ11FILErOyCxLVSjPL8pJUVTwGBaiAFBLAwQUAAAACABIqpRdAAAAAAIAAAAAAAAACQAAAGVtcHR5LnR4dAMAUEsBAhQAFAAAAAgASKqUXZu52jsbAAAA3AAAAA0AAAAAAAAAAAAAAIABAAAAAGRpci9oZWxsby50eHRQSwECFAAUAAAACABIqpRdAAAAAAIAAAAAAAAACQAAAAAAAAAAAAAAgAFGAAAAZW1wdHkudHh0UEsFBgAAAAACAAIAcgAAAG8AAAAAAA==";
    const ZIP_STORED_B64: &str = "UEsDBBQAAAAAAEiqlF0RVdeZCwAAAAsAAAAFAAAAYS50eHRzdG9yZWQgZGF0YVBLAQIUABQAAAAAAEiqlF0RVdeZCwAAAAsAAAAFAAAAAAAAAAAAAACAAQAAAABhLnR4dFBLBQYAAAAAAQABADMAAAAuAAAAAAA=";

    #[test]
    fn reads_external_zip() {
        let data = base64_decode(ZIP_DEFLATED_B64).unwrap();
        let z = ZipArchive::read(data).unwrap();
        assert_eq!(z.entries.len(), 2);
        assert_eq!(z.entries[0].name, "dir/hello.txt");
        assert!(!z.entries[0].is_dir);
        let text = z.entry_data(0, 1 << 20).unwrap();
        assert_eq!(text, b"Hello, archive world! ".repeat(10));
        assert_eq!(z.entry_data(1, 1 << 20).unwrap(), b"");
        let stored = ZipArchive::read(base64_decode(ZIP_STORED_B64).unwrap()).unwrap();
        assert_eq!(stored.entry_data(0, 1024).unwrap(), b"stored data");
        // Size limit
        assert!(z.entry_data(0, 10).is_err());
    }

    #[test]
    fn zip_write_roundtrip() {
        let entries = vec![
            ZipInput { name: "src/main.rs".into(), data: b"fn main() { println!(\"hi\"); }\n".repeat(20), is_dir: false, compress: true },
            ZipInput { name: "empty/".into(), data: Vec::new(), is_dir: true, compress: false },
            ZipInput { name: "random.bin".into(), data: (0..500u32).map(|i| (i * 37 % 256) as u8).collect(), is_dir: false, compress: true },
        ];
        let zip = write_zip(&entries).unwrap();
        let arc = ZipArchive::read(zip).unwrap();
        assert_eq!(arc.entries.len(), 3);
        assert!(arc.entries[1].is_dir);
        assert_eq!(arc.entry_data(0, 1 << 20).unwrap(), entries[0].data);
        assert_eq!(arc.entry_data(2, 1 << 20).unwrap(), entries[2].data);
        // Deflate should be used for the repetitive text
        assert_eq!(arc.entries[0].method, 8);
        // Corrupt a data byte -> CRC error
        let mut bad = write_zip(&entries).unwrap();
        bad[60] ^= 0xff;
        let arc_bad = ZipArchive::read(bad).unwrap();
        assert!(arc_bad.entry_data(0, 1 << 20).is_err());
        assert!(ZipArchive::read(b"garbage that is not a zip file".to_vec()).is_err());
    }

    #[test]
    fn tar_roundtrip_and_external_layout() {
        let entries = vec![
            TarInput { name: "dir".into(), data: Vec::new(), is_dir: true },
            TarInput { name: "dir/file.txt".into(), data: b"hello tar\n".to_vec(), is_dir: false },
            TarInput { name: "second.txt".into(), data: b"second".to_vec(), is_dir: false },
        ];
        let tar = write_tar(&entries);
        assert_eq!(tar.len() % 512, 0);
        let read = read_tar(&tar).unwrap();
        assert_eq!(read.len(), 3);
        assert_eq!(read[0].name, "dir/");
        assert_eq!(read[0].typeflag, b'5');
        assert_eq!(read[1].name, "dir/file.txt");
        assert_eq!(tar_entry_data(&tar, &read[1]).unwrap(), b"hello tar\n");
        assert_eq!(tar_entry_data(&tar, &read[2]).unwrap(), b"second");
        // Check ustar magic and checksum validity
        assert_eq!(&tar[257..263], b"ustar\0");
        // corrupt checksum
        let mut bad = tar.clone();
        bad[0] = b'X';
        assert!(read_tar(&bad).is_err());
    }

    #[test]
    fn tar_long_names() {
        let long = format!("{}/{}/file.txt", "a".repeat(80), "b".repeat(80));
        let entries = vec![TarInput { name: long.clone(), data: b"x".to_vec(), is_dir: false }];
        let tar = write_tar(&entries);
        let read = read_tar(&tar).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].name, long);
        assert_eq!(tar_entry_data(&tar, &read[0]).unwrap(), b"x");
    }

    #[test]
    fn path_safety_and_budget() {
        assert_eq!(safe_entry_path("a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(safe_entry_path("./a//b.txt").unwrap(), "a/b.txt");
        assert_eq!(safe_entry_path("a\\b.txt").unwrap(), "a/b.txt");
        assert!(safe_entry_path("../evil").is_none());
        assert!(safe_entry_path("a/../../evil").is_none());
        assert!(safe_entry_path("/etc/passwd").is_none());
        assert!(safe_entry_path("C:\\Windows\\x").is_none());
        assert!(safe_entry_path("a/\0b").is_none());
        assert!(safe_entry_path("./").is_none());
        assert!(check_archive_budget(10, 1000, 100, 100, 10000, 50).is_ok());
        assert!(check_archive_budget(101, 1000, 100, 100, 10000, 50).is_err());
        assert!(check_archive_budget(1, 1_000_000, 10, 100, 10_000_000, 50).is_err());
        assert!(check_archive_budget(1, 2_000_000, 10, 100, 1_000_000, 50).is_err());
    }

    #[test]
    fn zip64_aes256_zipcrypto_comment_and_timestamps() {
        let inputs = vec![ZipInput {
            name: "secret.txt".into(),
            data: b"Top secret ZIP payload!".repeat(4),
            is_dir: false,
            compress: true,
        }];
        // AES-256 + ZIP64 + comment
        let opts = ZipWriteOpts {
            password: Some("pw-aes-123".into()),
            encryption: Some(ZipEncryption::Aes256),
            comment: Some("hello zip64".into()),
            force_zip64: true,
        };
        let zbytes = write_zip_with_opts(&inputs, &opts).unwrap();
        let z = ZipArchive::read(zbytes).unwrap();
        assert_eq!(z.comment(), "hello zip64");
        assert!(z.entries[0].encrypted);
        assert_eq!(z.entries[0].aes_strength, 3);
        assert_ne!(z.entries[0].mod_date, 0x0021); // real current date, not 1980-01-01
        assert!(z.entry_data_with_password(0, 1024 * 1024, None).is_err());
        assert!(z.entry_data_with_password(0, 1024 * 1024, Some("wrong")).is_err());
        assert_eq!(z.entry_data_with_password(0, 1024 * 1024, Some("pw-aes-123")).unwrap(), inputs[0].data);

        // Legacy ZipCrypto
        let opts2 = ZipWriteOpts {
            password: Some("legacy99".into()),
            encryption: Some(ZipEncryption::ZipCrypto),
            comment: None,
            force_zip64: false,
        };
        let z2bytes = write_zip_with_opts(&inputs, &opts2).unwrap();
        let z2 = ZipArchive::read(z2bytes).unwrap();
        assert!(z2.entries[0].encrypted);
        assert_eq!(z2.entries[0].aes_strength, 0);
        assert!(z2.entry_data_with_password(0, 1024 * 1024, Some("bad")).is_err());
        assert_eq!(z2.entry_data_with_password(0, 1024 * 1024, Some("legacy99")).unwrap(), inputs[0].data);
    }
}
