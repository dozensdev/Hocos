//! Security policy, path sandboxing, cancellation and the per-call context.

use crate::error::{ErrorCode, ToolError};
use std::fs;
use std::net::IpAddr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Runtime policy. Every tool goes through a `Ctx` built from this.
#[derive(Clone, Debug)]
pub struct Policy {
    /// Base directory for relative paths (canonicalized).
    pub base: PathBuf,
    /// Directories tools may touch. Empty means "only base".
    pub roots: Vec<PathBuf>,
    /// Deny every write/delete operation.
    pub read_only: bool,
    /// Allow outbound network requests at all.
    pub allow_network: bool,
    /// If non-empty, only these hostnames (or their subdomains) are reachable.
    pub net_allowlist: Vec<String>,
    /// Allow requests to loopback / private / link-local addresses.
    pub allow_private_net: bool,
    /// Allow spawning external backend binaries (ffmpeg, sqlite3, 7z, curl).
    pub allow_exec: bool,
    /// Skip confirmation for destructive tools / actions.
    pub assume_yes: bool,
    pub max_input_bytes: u64,
    pub max_output_bytes: u64,
    pub timeout_ms: u64,
    pub max_steps: usize,
    pub max_archive_entries: usize,
    pub max_archive_bytes: u64,
    pub max_archive_ratio: u64,
    pub audit_log: Option<PathBuf>,
    /// Accepted plaintext (non-loopback) request budget per minute for the HTTP server.
    pub rate_limit_per_min: u32,
}

impl Default for Policy {
    fn default() -> Self {
        let base = std::env::current_dir()
            .ok()
            .and_then(|p| fs::canonicalize(&p).ok())
            .map(strip_verbatim_prefix)
            .unwrap_or_else(|| PathBuf::from("."));
        Policy {
            roots: vec![base.clone()],
            base,
            read_only: false,
            allow_network: false,
            net_allowlist: Vec::new(),
            allow_private_net: false,
            allow_exec: false,
            assume_yes: false,
            max_input_bytes: 64 * 1024 * 1024,
            max_output_bytes: 16 * 1024 * 1024,
            timeout_ms: 30_000,
            max_steps: 64,
            max_archive_entries: 10_000,
            max_archive_bytes: 512 * 1024 * 1024,
            max_archive_ratio: 200,
            audit_log: None,
            rate_limit_per_min: 0,
        }
    }
}

impl Policy {
    /// Add an allowed root directory (canonicalized if it exists).
    pub fn allow_dir(&mut self, dir: &Path) -> std::io::Result<()> {
        let c = strip_verbatim_prefix(fs::canonicalize(dir)?);
        if !self.roots.iter().any(|r| r == &c) {
            self.roots.push(c);
        }
        Ok(())
    }
}

/// Cooperative cancellation token (cheap to clone, shared across threads).
#[derive(Clone, Default, Debug)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<(), ToolError> {
        if self.is_cancelled() {
            Err(ToolError::cancelled())
        } else {
            Ok(())
        }
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Per-call context passed to every tool handler.
#[derive(Debug)]
pub struct Ctx<'a> {
    pub policy: &'a Policy,
    pub cancel: CancelToken,
    pub deadline: Option<Instant>,
    pub timeout_ms: u64,
    /// Directory for scratch files, owned by the engine.
    pub temp_dir: &'a Path,
    /// Which interface is calling: "cli", "mcp", "http", "test".
    pub client: &'a str,
}

impl<'a> Ctx<'a> {
    pub fn new(
        policy: &'a Policy,
        cancel: CancelToken,
        timeout_ms: u64,
        temp_dir: &'a Path,
        client: &'a str,
    ) -> Self {
        Ctx {
            policy,
            cancel,
            deadline: if timeout_ms == 0 { None } else { Some(Instant::now() + Duration::from_millis(timeout_ms)) },
            timeout_ms,
            temp_dir,
            client,
        }
    }

    pub fn check_cancel(&self) -> Result<(), ToolError> {
        self.cancel.check()
    }

    pub fn check_deadline(&self) -> Result<(), ToolError> {
        if let Some(d) = self.deadline {
            if Instant::now() >= d {
                return Err(ToolError::timeout(self.timeout_ms));
            }
        }
        self.cancel.check()
    }

    /// Resolve a user-supplied path against the sandbox.
    /// With `write = true` this also enforces read-only mode.
    pub fn resolve_path(&self, input: &str, write: bool) -> Result<PathBuf, ToolError> {
        if input.is_empty() {
            return Err(ToolError::invalid_param("path", "path must not be empty"));
        }
        if input.contains('\0') {
            return Err(ToolError::invalid_param("path", "path contains a NUL byte"));
        }
        if write && self.policy.read_only {
            return Err(ToolError::permission_denied("policy is read-only: write operations are disabled")
                .with_hint("remove --read-only to allow writes"));
        }
        let raw = Path::new(input);
        let joined = if raw.is_absolute() { raw.to_path_buf() } else { self.policy.base.join(raw) };
        let lex = lexical_normalize(&joined);
        let resolved = resolve_with_existing_ancestor(&lex);
        let roots: Vec<PathBuf> = if self.policy.roots.is_empty() { vec![self.policy.base.clone()] } else { self.policy.roots.clone() };
        let allowed = roots.iter().any(|r| resolved.starts_with(r));
        if !allowed {
            return Err(ToolError::permission_denied(format!(
                "path '{}' is outside the allowed directories",
                input
            ))
            .with_param("path")
            .with_hint(format!(
                "allowed roots: {}; add one with --allow-dir <dir>",
                roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join(", ")
            )));
        }
        Ok(resolved)
    }

    pub fn resolve_read(&self, input: &str) -> Result<PathBuf, ToolError> {
        self.resolve_path(input, false)
    }

    pub fn resolve_write(&self, input: &str) -> Result<PathBuf, ToolError> {
        self.resolve_path(input, true)
    }

    /// Read a file with the size limit enforced.
    pub fn read_bytes(&self, path: &Path) -> Result<Vec<u8>, ToolError> {
        let md = fs::metadata(path).map_err(|e| map_io(e, path))?;
        if !md.is_file() {
            return Err(ToolError::invalid(format!("'{}' is not a regular file", path.display())));
        }
        if md.len() > self.policy.max_input_bytes {
            return Err(ToolError::limit(format!(
                "file '{}' is {} bytes, above the limit of {} bytes",
                path.display(),
                md.len(),
                self.policy.max_input_bytes
            ))
            .with_hint("raise --max-input-bytes"));
        }
        let data = fs::read(path).map_err(|e| map_io(e, path))?;
        if data.len() as u64 > self.policy.max_input_bytes {
            return Err(ToolError::limit(format!(
                "input of {} bytes exceeds the limit of {} bytes",
                data.len(),
                self.policy.max_input_bytes
            )));
        }
        Ok(data)
    }

    pub fn read_text(&self, path: &Path) -> Result<String, ToolError> {
        let bytes = self.read_bytes(path)?;
        decode_text(&bytes, path)
    }

    /// Write bytes to an already-resolved path (creates parent directories).
    pub fn write_bytes(&self, path: &Path, data: &[u8]) -> Result<(), ToolError> {
        if self.policy.read_only {
            return Err(ToolError::permission_denied("policy is read-only: write operations are disabled"));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| map_io(e, parent))?;
        }
        fs::write(path, data).map_err(|e| map_io(e, path))
    }

    /// A fresh scratch file path inside the engine-owned temp directory.
    pub fn temp_path(&self, prefix: &str, ext: &str) -> Result<PathBuf, ToolError> {
        fs::create_dir_all(self.temp_dir).map_err(|e| map_io(e, self.temp_dir))?;
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let clean: String = prefix.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(32).collect();
        let name = if ext.is_empty() {
            format!("{}-{}-{}-{}", clean, std::process::id(), nanos, n)
        } else {
            format!("{}-{}-{}-{}.{}", clean, std::process::id(), nanos, n, ext.trim_start_matches('.'))
        };
        Ok(self.temp_dir.join(name))
    }

    /// Network gate: explicit permission, allowlist, and SSRF protection.
    pub fn check_host(&self, host: &str) -> Result<(), ToolError> {
        if !self.policy.allow_network {
            return Err(ToolError::permission_denied("network access is disabled")
                .with_hint("pass --allow-network (and --allow-host <domain> or --allow-private-net as needed)"));
        }
        let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if h.is_empty() {
            return Err(ToolError::invalid("host must not be empty"));
        }
        if !self.policy.net_allowlist.is_empty() {
            let ok = self.policy.net_allowlist.iter().any(|a| {
                let a = a.trim().trim_end_matches('.').to_ascii_lowercase();
                h == a || h.ends_with(&format!(".{}", a))
            });
            if !ok {
                return Err(ToolError::permission_denied(format!(
                    "host '{}' is not in the network allowlist",
                    host
                ))
                .with_hint(format!("allowed hosts: {}", self.policy.net_allowlist.join(", "))));
            }
        }
        if !self.policy.allow_private_net {
            let bare = h.trim_start_matches('[').trim_end_matches(']');
            if let Ok(ip) = bare.parse::<IpAddr>() {
                self.check_ip(ip)?;
            } else if h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h == "localhost.localdomain" {
                return Err(ToolError::permission_denied(format!(
                    "host '{}' resolves to a private/loopback address",
                    host
                ))
                .with_hint("pass --allow-private-net to allow local network targets"));
            }
        }
        Ok(())
    }

    /// Check a resolved IP address against the private-network policy.
    pub fn check_ip(&self, ip: IpAddr) -> Result<(), ToolError> {
        if self.policy.allow_private_net {
            return Ok(());
        }
        if is_private_ip(ip) {
            return Err(ToolError::permission_denied(format!(
                "address {} is private/loopback/link-local and blocked by policy",
                ip
            ))
            .with_hint("pass --allow-private-net to allow local network targets"));
        }
        Ok(())
    }

    /// Confirmation gate for destructive actions that are not already guarded
    /// by the engine-level `Destructive` permission check.
    pub fn confirm(&self, action: &str) -> Result<(), ToolError> {
        if self.policy.assume_yes {
            return Ok(());
        }
        Err(ToolError::permission_denied(format!("'{}' requires confirmation", action))
            .with_hint("pass --yes to confirm destructive operations"))
    }
}

pub fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.octets()[0] == 0
                || (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1])) // CGNAT
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // unique local
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link local
                || v6.to_ipv4_mapped().map(|v4| is_private_ip(IpAddr::V4(v4))).unwrap_or(false)
        }
    }
}

/// Decode bytes as UTF-8, stripping an optional BOM; errors mention the path.
pub fn decode_text(bytes: &[u8], path: &Path) -> Result<String, ToolError> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(s.to_string()),
        Err(e) => Err(ToolError::new(
            ErrorCode::Parse,
            format!(
                "'{}' is not valid UTF-8 (first bad byte at offset {})",
                path.display(),
                e.valid_up_to()
            ),
        )
        .with_hint("use files.read with encoding='latin1' or files.convert_encoding")),
    }
}

/// Decode bytes with a best-effort simple encoding (utf-8, latin1, win1252, utf-16le/be with BOM).
pub fn decode_with_encoding(bytes: &[u8], encoding: &str) -> Result<String, ToolError> {
    match encoding.to_ascii_lowercase().replace(['_', '-'], "").as_str() {
        "utf8" | "" | "auto" => {
            if bytes.starts_with(&[0xFF, 0xFE]) {
                return decode_utf16(&bytes[2..], true);
            }
            if bytes.starts_with(&[0xFE, 0xFF]) {
                return decode_utf16(&bytes[2..], false);
            }
            let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
            Ok(String::from_utf8_lossy(b).into_owned())
        }
        "latin1" | "iso88591" => Ok(bytes.iter().map(|&b| b as char).collect()),
        "win1252" | "cp1252" => Ok(bytes.iter().map(|&b| cp1252_char(b)).collect()),
        "utf16le" => decode_utf16(bytes, true),
        "utf16be" => decode_utf16(bytes, false),
        "ascii" => Ok(bytes.iter().map(|&b| if b < 128 { b as char } else { '?' }).collect()),
        other => Err(ToolError::invalid_param(
            "encoding",
            format!("unsupported encoding '{}'", other),
        )
        .with_hint("supported: utf-8, latin1, win1252, utf-16le, utf-16be, ascii")),
    }
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, ToolError> {
    if bytes.len() % 2 != 0 {
        return Err(ToolError::parse("odd byte count for UTF-16 input"));
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| if little_endian { u16::from_le_bytes([c[0], c[1]]) } else { u16::from_be_bytes([c[0], c[1]]) })
        .collect();
    Ok(String::from_utf16_lossy(&units))
}

fn cp1252_char(b: u8) -> char {
    const HIGH: [char; 32] = [
        '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
        '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
        '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
        '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
    ];
    match b {
        0x80..=0x9F => HIGH[(b - 0x80) as usize],
        _ => b as char,
    }
}

fn map_io(e: std::io::Error, path: &Path) -> ToolError {
    let code = match e.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::NotFound,
        std::io::ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        std::io::ErrorKind::TimedOut => ErrorCode::Timeout,
        _ => ErrorCode::Io,
    };
    ToolError::new(code, format!("{}: {}", path.display(), e))
}

/// Lexically resolve `.` and `..` without touching the filesystem.
pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    // Keep leading ".." for relative paths (will fail sandbox check).
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

/// Strip Windows extended-length (`\\?\`) verbatim prefix produced by
/// `std::fs::canonicalize` so user-facing paths stay clean (`C:\...`).
pub fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{}", rest));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

/// Canonicalize the longest existing ancestor and re-append the rest.
pub fn resolve_with_existing_ancestor(path: &Path) -> PathBuf {
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if let Ok(c) = fs::canonicalize(&cur) {
            let mut out = strip_verbatim_prefix(c);
            for s in suffix.iter().rev() {
                out.push(s);
            }
            return out;
        }
        match cur.file_name() {
            Some(name) => {
                suffix.push(name.to_os_string());
                if !cur.pop() {
                    break;
                }
            }
            None => break,
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ips_detected() {
        assert!(is_private_ip("127.0.0.1".parse().unwrap()));
        assert!(is_private_ip("10.1.2.3".parse().unwrap()));
        assert!(is_private_ip("192.168.1.1".parse().unwrap()));
        assert!(is_private_ip("::1".parse().unwrap()));
        assert!(!is_private_ip("8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn lexical_normalize_handles_dots() {
        assert_eq!(lexical_normalize(Path::new("/a/b/../c/./d")), PathBuf::from("/a/c/d"));
    }

    #[test]
    fn encoding_decoding() {
        assert_eq!(decode_with_encoding(&[0xE9], "latin1").unwrap(), "é");
        assert_eq!(decode_with_encoding(&[0x80], "win1252").unwrap(), "€");
        assert_eq!(decode_with_encoding(&[0xFF, 0xFE, b'h', 0, b'i', 0], "auto").unwrap(), "hi");
    }
}
