//! Networking and web tools: HTTP requests, download/upload, DNS, status,
//! link/meta extraction, robots.txt, sitemaps, email validation and IP checks.
//! Native HTTP/1.1 over TCP for http:// URLs; https:// is delegated to `curl`
//! when --allow-exec is enabled (std has no TLS).

use crate::common::*;
use hocos_codecs::compress::{gzip_decompress, zlib_decompress};
use hocos_codecs::encode::{base64_encode, hex_encode};
use hocos_codecs::url::{self as urlutil, Url};
use hocos_core::json::{obj, Value};
use hocos_core::util::*;
use hocos_core::{Ctx, Param, Permission, Tool, ToolError};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::dev::secure_random_bytes;

// ---------------------------------------------------------------------------
// HTTP client
// ---------------------------------------------------------------------------

pub(crate) struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub final_url: String,
    pub redirects: Vec<Value>,
    pub elapsed_ms: u64,
}

fn resolve_and_check(ctx: &Ctx, host: &str, port: u16) -> Result<Vec<SocketAddr>, ToolError> {
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let addrs: Vec<SocketAddr> = (bare, port)
        .to_socket_addrs()
        .map_err(|e| ToolError::network(format!("DNS lookup failed for '{}': {}", bare, e)))?
        .collect();
    if addrs.is_empty() {
        return Err(ToolError::network(format!("no addresses found for '{}'", bare)));
    }
    for a in &addrs {
        ctx.check_ip(a.ip())?;
    }
    Ok(addrs)
}

fn find_header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn parse_head_block(block: &[u8]) -> Result<(u16, String, Vec<(String, String)>), String> {
    let text = String::from_utf8_lossy(block);
    let mut lines = text.lines();
    let status_line = lines.next().ok_or("empty HTTP response")?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(format!("invalid HTTP status line '{}'", status_line));
    }
    let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or_else(|| format!("invalid HTTP status line '{}'", status_line))?;
    let status_text = parts.next().unwrap_or("").to_string();
    let mut headers = Vec::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok((status, status_text, headers))
}

fn decode_chunked(mut data: &[u8], max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = find_bytes(data, b"\r\n") else {
            return Err("truncated chunked body".into());
        };
        let line = String::from_utf8_lossy(&data[..pos]);
        let size_str = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| "invalid chunk size".to_string())?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            return Err("truncated chunk data".into());
        }
        if out.len() + size > max_bytes {
            return Err("response body exceeds the size limit".into());
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        } else if data.starts_with(b"\n") {
            data = &data[1..];
        }
    }
    Ok(out)
}

fn decode_content_encoding(headers: &[(String, String)], body: Vec<u8>, max_bytes: usize) -> Result<Vec<u8>, String> {
    let enc = find_header(headers, "content-encoding").unwrap_or("").to_ascii_lowercase();
    if enc.contains("gzip") {
        gzip_decompress(&body, max_bytes)
    } else if enc.contains("deflate") {
        zlib_decompress(&body, max_bytes).or_else(|_| hocos_codecs::compress::inflate_raw_limited(&body, max_bytes))
    } else {
        Ok(body)
    }
}

fn join_redirect(base: &Url, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return Ok(loc.to_string());
    }
    let scheme = &base.scheme;
    if let Some(rest) = loc.strip_prefix("//") {
        return Ok(format!("{}://{}", scheme, rest));
    }
    let origin = format!("{}://{}{}", scheme, base.host, base.port.map(|p| format!(":{}", p)).unwrap_or_default());
    if loc.starts_with('/') {
        return Ok(format!("{}{}", origin, loc));
    }
    // Relative to the current directory.
    let dir = match base.path.rfind('/') {
        Some(p) => &base.path[..=p],
        None => "/",
    };
    Ok(format!("{}{}{}", origin, dir, loc))
}

fn validate_headers(headers: &[(String, String)]) -> Result<(), ToolError> {
    for (k, v) in headers {
        if k.trim().is_empty() {
            return Err(ToolError::invalid_param("headers", "header name must not be empty"));
        }
        if k.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0' | b':')) {
            return Err(ToolError::invalid_param("headers", format!("invalid characters in header name '{}'", k)));
        }
        if v.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0')) {
            return Err(ToolError::invalid_param("headers", format!("invalid control character in header '{}' value", k)));
        }
    }
    Ok(())
}

fn http_native(
    ctx: &Ctx,
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &Option<Vec<u8>>,
    max_bytes: usize,
    follow: bool,
) -> Result<HttpResponse, ToolError> {
    let started = Instant::now();
    let timeout_ms = ctx.timeout_ms.clamp(1000, 120_000);
    let mut current = url.clone();
    let mut redirects: Vec<Value> = Vec::new();
    let mut cur_method = method.to_ascii_uppercase();
    let mut cur_body = body.clone();
    validate_headers(headers)?;
    for _hop in 0..=5 {
        ctx.check_cancel()?;
        if current.scheme != "http" {
            return Err(ToolError::unsupported(format!("native HTTP client only supports http:// URLs (got '{}')", current.scheme)));
        }
        let bare_host = current.host.trim_start_matches('[').trim_end_matches(']');
        ctx.check_host(bare_host)?;
        let port = current.effective_port();
        let addrs = resolve_and_check(ctx, &current.host, port)?;
        let timeout = Duration::from_millis(timeout_ms);
        let mut stream = None;
        let mut last_err = String::new();
        for addr in &addrs {
            match TcpStream::connect_timeout(addr, timeout.min(Duration::from_millis(10_000))) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        let mut stream = stream.ok_or_else(|| ToolError::network(format!("cannot connect to {}:{}: {}", bare_host, port, last_err)))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        let mut req = Vec::with_capacity(256 + body.as_ref().map(|b| b.len()).unwrap_or(0));
        req.extend_from_slice(format!("{} {} HTTP/1.1\r\n", cur_method, current.path_and_query()).as_bytes());
        let host_header = if current.host.contains(':') || current.host.starts_with('[') { format!("{}:{}", current.host, port) } else if port == 80 { current.host.clone() } else { format!("{}:{}", current.host, port) };
        req.extend_from_slice(format!("Host: {}\r\n", host_header).as_bytes());
        req.extend_from_slice(format!("User-Agent: {}/{}\r\nAccept: */*\r\nAccept-Encoding: gzip, identity\r\nConnection: close\r\n", hocos_core::BRAND, hocos_core::VERSION).as_bytes());
        for (k, v) in headers {
            let lk = k.to_ascii_lowercase();
            if matches!(lk.as_str(), "host" | "connection" | "content-length" | "transfer-encoding") {
                continue;
            }
            req.extend_from_slice(format!("{}: {}\r\n", k, v).as_bytes());
        }
        if let Some(b) = &cur_body {
            req.extend_from_slice(format!("Content-Length: {}\r\n", b.len()).as_bytes());
        }
        req.extend_from_slice(b"\r\n");
        if let Some(b) = &cur_body {
            req.extend_from_slice(b);
        }
        stream.write_all(&req).map_err(|e| ToolError::network(format!("failed to send request: {}", e)))?;
        let _ = stream.flush();

        // Read response
        let mut raw: Vec<u8> = Vec::new();
        let mut buf = [0u8; 16 * 1024];
        let header_cap = 256 * 1024;
        let mut header_end: Option<usize> = None;
        let mut is_chunked = false;
        let body_limit = max_bytes.saturating_add(1024 * 1024);
        loop {
            ctx.check_cancel()?;
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        header_end = find_bytes(&raw, b"\r\n\r\n").map(|p| p + 4).or_else(|| find_bytes(&raw, b"\n\n").map(|p| p + 2));
                        if let Some(he) = header_end {
                            is_chunked = String::from_utf8_lossy(&raw[..he])
                                .to_ascii_lowercase()
                                .contains("transfer-encoding: chunked");
                        } else if raw.len() > header_cap {
                            return Err(ToolError::limit("HTTP response headers are too large"));
                        }
                    }
                    if let Some(he) = header_end {
                        let encoded_limit = if is_chunked { max_bytes.saturating_mul(2).saturating_add(65536) } else { body_limit };
                        if raw.len() - he > encoded_limit {
                            return Err(ToolError::limit(format!("response body exceeds the limit of {} bytes", max_bytes))
                                .with_hint("raise max_bytes if you trust the source"));
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(ToolError::timeout(timeout_ms));
                }
                Err(e) => return Err(ToolError::network(format!("failed to read response: {}", e))),
            }
        }
        let Some(he) = header_end else {
            return Err(ToolError::network("malformed HTTP response (no header terminator)"));
        };
        let (status, status_text, resp_headers) = parse_head_block(&raw[..he]).map_err(ToolError::network)?;
        let body_raw = raw[he..].to_vec();
        let body = if cur_method == "HEAD" {
            Vec::new()
        } else if find_header(&resp_headers, "transfer-encoding").map(|v| v.to_ascii_lowercase().contains("chunked")).unwrap_or(false) {
            decode_chunked(&body_raw, max_bytes).map_err(ToolError::network)?
        } else {
            body_raw
        };
        let body = decode_content_encoding(&resp_headers, body, max_bytes).map_err(ToolError::network)?;
        if body.len() > max_bytes {
            return Err(ToolError::limit(format!("response body exceeds the limit of {} bytes", max_bytes)));
        }
        if follow && matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = find_header(&resp_headers, "location") {
                let next_url = join_redirect(&current, loc).map_err(ToolError::network)?;
                let next = Url::parse(&next_url).map_err(ToolError::network)?;
                redirects.push(obj(vec![
                    ("status", Value::from(status)),
                    ("location", Value::from(loc)),
                    ("url", Value::from(next_url.as_str())),
                ]));
                if status == 303 || ((status == 301 || status == 302) && cur_method == "POST") {
                    cur_method = "GET".to_string();
                    cur_body = None;
                }
                current = next;
                continue;
            }
        }
        return Ok(HttpResponse {
            status,
            status_text,
            headers: resp_headers,
            body,
            final_url: current.to_string_normalized(),
            redirects,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }
    Err(ToolError::network("too many redirects (limit 5)").with_hint("pass follow_redirects=false or use the final URL"))
}

fn curl_output_to_response(out: &[u8], final_url: &str, started: Instant) -> Result<HttpResponse, ToolError> {
    // With `curl -i`, redirects produce multiple header blocks; use the last one.
    let mut offset = 0usize;
    let mut last: Option<(u16, String, Vec<(String, String)>, Vec<u8>)> = None;
    while offset < out.len() {
        if !out[offset..].starts_with(b"HTTP/") {
            break;
        }
        let Some(rel) = find_bytes(&out[offset..], b"\r\n\r\n") else { break };
        let head_end = offset + rel;
        let (status, text, headers) = parse_head_block(&out[offset..head_end]).map_err(ToolError::network)?;
        let body_start = head_end + 4;
        // Find the start of the next status block (redirect chain) or end.
        let mut next_block = None;
        let mut search = body_start;
        while let Some(p) = find_bytes(&out[search..], b"\r\nHTTP/") {
            let abs = search + p + 2;
            if out[abs..].starts_with(b"HTTP/") && out[abs..].starts_with(b"HTTP/1") {
                next_block = Some(abs);
                break;
            }
            search = abs + 4;
        }
        match next_block {
            Some(nb) => {
                offset = nb;
                continue;
            }
            None => {
                last = Some((status, text, headers, out[body_start..].to_vec()));
                break;
            }
        }
    }
    let Some((status, status_text, mut headers, body)) = last else {
        return Err(ToolError::network("could not parse curl response"));
    };
    let body = decode_content_encoding(&headers, body, usize::MAX / 2).unwrap_or_default();
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("content-encoding")) {
        // already decoded or not encoded
    }
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-encoding") && !k.eq_ignore_ascii_case("transfer-encoding") && !k.eq_ignore_ascii_case("content-length"));
    Ok(HttpResponse { status, status_text, headers, body, final_url: final_url.to_string(), redirects: Vec::new(), elapsed_ms: started.elapsed().as_millis() as u64 })
}

fn http_via_curl(
    ctx: &Ctx,
    method: &str,
    url: &Url,
    headers: &[(String, String)],
    body: &Option<Vec<u8>>,
    max_bytes: usize,
    follow: bool,
    output_file: Option<&std::path::Path>,
) -> Result<HttpResponse, ToolError> {
    if !ctx.policy.allow_exec {
        return Err(ToolError::unsupported("HTTPS requires the external curl backend, which is disabled")
            .with_hint("pass --allow-exec --allow-network (the native client only speaks http://)"));
    }
    let curl = find_in_path("curl").ok_or_else(|| ToolError::unsupported("HTTPS needs curl, but curl was not found on PATH").with_hint("install curl or use an http:// URL"))?;
    validate_headers(headers)?;
    let started = Instant::now();
    let timeout_secs = ((ctx.timeout_ms.clamp(1000, 120_000) as f64) / 1000.0).ceil() as u64;
    let mut current = url.clone();
    let mut cur_method = method.to_ascii_uppercase();
    let mut cur_body = body.clone();
    let mut redirects: Vec<Value> = Vec::new();

    for _hop in 0..=5 {
        ctx.check_cancel()?;
        if current.scheme != "https" {
            return Err(ToolError::permission_denied(format!(
                "refusing redirect to non-HTTPS scheme '{}'",
                current.scheme
            )));
        }
        let bare_host = current.host.trim_start_matches('[').trim_end_matches(']');
        ctx.check_host(bare_host)?;
        // Resolve and apply the private-network policy on every hop before invoking curl.
        let _ = resolve_and_check(ctx, &current.host, current.effective_port())?;

        let mut cmd = std::process::Command::new(&curl);
        cmd.arg("-sS")
            .arg("--proto")
            .arg("=https")
            .arg("--proto-redir")
            .arg("=https")
            .arg("--max-time")
            .arg(timeout_secs.to_string())
            .arg("--max-filesize")
            .arg(max_bytes.to_string());
        cmd.arg("-X").arg(&cur_method);
        for (k, v) in headers {
            let lk = k.to_ascii_lowercase();
            if matches!(lk.as_str(), "host" | "connection" | "content-length" | "transfer-encoding") {
                continue;
            }
            cmd.arg("-H").arg(format!("{}: {}", k, v));
        }
        cmd.arg("--compressed");
        let mut temp_body: Option<std::path::PathBuf> = None;
        if let Some(b) = &cur_body {
            let p = ctx.temp_path("httpbody", "bin")?;
            std::fs::write(&p, b).map_err(|e| ToolError::io(format!("cannot write temp body: {}", e)))?;
            cmd.arg("--data-binary").arg(format!("@{}", p.display()));
            temp_body = Some(p);
        }
        if let Some(of) = output_file {
            cmd.arg("-o").arg(of);
            cmd.arg("-D").arg("-");
        } else {
            cmd.arg("-i");
        }
        cmd.arg("--").arg(current.to_string_normalized());
        let output = cmd.output();
        if let Some(p) = temp_body {
            let _ = std::fs::remove_file(p);
        }
        let output = output.map_err(|e| ToolError::network(format!("failed to run curl: {}", e)))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ToolError::network(format!("curl failed ({}): {}", output.status, stderr.trim().chars().take(400).collect::<String>())));
        }
        let mut resp = curl_output_to_response(&output.stdout, &current.to_string_normalized(), started)?;
        if resp.body.len() > max_bytes {
            return Err(ToolError::limit(format!("response exceeds the limit of {} bytes", max_bytes)));
        }
        if follow && matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = find_header(&resp.headers, "location") {
                let next_url = join_redirect(&current, loc).map_err(ToolError::network)?;
                let next = Url::parse(&next_url).map_err(ToolError::network)?;
                redirects.push(obj(vec![
                    ("status", Value::from(resp.status)),
                    ("location", Value::from(loc)),
                    ("url", Value::from(next_url.as_str())),
                ]));
                if resp.status == 303 || ((resp.status == 301 || resp.status == 302) && cur_method == "POST") {
                    cur_method = "GET".to_string();
                    cur_body = None;
                }
                current = next;
                continue;
            }
        }
        resp.redirects = redirects;
        return Ok(resp);
    }
    Err(ToolError::network("too many redirects (limit 5)").with_hint("pass follow_redirects=false or use the final URL"))
}

/// Perform an HTTP(S) request honouring the policy.
pub(crate) fn http_request(
    ctx: &Ctx,
    method: &str,
    url_str: &str,
    headers: &[(String, String)],
    body: &Option<Vec<u8>>,
    max_bytes: usize,
    follow: bool,
) -> Result<HttpResponse, ToolError> {
    let url = Url::parse(url_str).map_err(|e| ToolError::invalid_param("url", e))?;
    match url.scheme.as_str() {
        "http" => http_native(ctx, method, &url, headers, body, max_bytes, follow),
        "https" => http_via_curl(ctx, method, &url, headers, body, max_bytes, follow, None),
        other => Err(ToolError::unsupported(format!("unsupported URL scheme '{}' (use http:// or https://)", other))),
    }
}

fn header_arg(v: Option<&Value>) -> Result<Vec<(String, String)>, ToolError> {
    match v {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Obj(pairs)) => Ok(pairs.iter().map(|(k, val)| (k.clone(), match val {
            Value::Str(s) => s.clone(),
            other => other.to_json(),
        })).collect()),
        Some(Value::Str(s)) => urlutil::parse_headers(s).map_err(|e| ToolError::invalid_param("headers", e)),
        Some(Value::Arr(items)) => {
            let mut out = Vec::new();
            for it in items {
                let name = it.get_str("name").ok_or_else(|| ToolError::invalid_param("headers", "array items need 'name' and 'value'"))?;
                let value = it.get_str("value").unwrap_or("").to_string();
                out.push((name.to_string(), value));
            }
            Ok(out)
        }
        _ => Err(ToolError::invalid_param("headers", "headers must be an object, a header string, or an array of {name, value}")),
    }
}

fn response_to_value(resp: &HttpResponse, max_text: usize) -> Value {
    let content_type = find_header(&resp.headers, "content-type").unwrap_or("").to_string();
    let headers: Vec<Value> = resp.headers.iter().map(|(k, v)| obj(vec![("name", Value::from(k.as_str())), ("value", Value::from(v.as_str()))])).collect();
    let body_is_text = std::str::from_utf8(&resp.body).is_ok() && (content_type.starts_with("text/") || content_type.contains("json") || content_type.contains("xml") || content_type.contains("javascript") || content_type.is_empty() || content_type.contains("form-urlencoded"));
    let mut pairs = vec![
        ("status", Value::from(resp.status)),
        ("ok", Value::Bool((200..300).contains(&resp.status))),
        ("status_text", Value::from(resp.status_text.as_str())),
        ("url", Value::from(resp.final_url.as_str())),
        ("content_type", Value::from(content_type.as_str())),
        ("bytes", Value::from(resp.body.len())),
        ("elapsed_ms", Value::from(resp.elapsed_ms)),
        ("redirects", Value::Arr(resp.redirects.clone())),
        ("headers", Value::Arr(headers)),
    ];
    if body_is_text && resp.body.len() <= max_text {
        pairs.push(("encoding", Value::from("text")));
        pairs.push(("body", Value::from(String::from_utf8_lossy(&resp.body).into_owned())));
    } else {
        pairs.push(("encoding", Value::from("base64")));
        pairs.push(("body_base64", Value::from(base64_encode(&resp.body))));
    }
    obj(pairs)
}

fn t_http(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let method = opt_str(args, "method").unwrap_or("GET").to_ascii_uppercase();
    let headers = header_arg(args.get("headers"))?;
    let body: Option<Vec<u8>> = if let Some(b64) = args.get("body_base64").and_then(|v| v.as_str()) {
        Some(hocos_codecs::encode::base64_decode(b64).map_err(|e| ToolError::invalid_param("body_base64", e))?)
    } else if let Some(Value::Str(s)) = args.get("body") {
        Some(s.as_bytes().to_vec())
    } else if let Some(other) = args.get("body") {
        if other.is_null() {
            None
        } else {
            Some(other.to_json().into_bytes())
        }
    } else {
        None
    };
    let max_bytes = opt_usize(args, "max_bytes", 8 * 1024 * 1024).min(ctx.policy.max_input_bytes.min(64 * 1024 * 1024) as usize).max(1);
    let follow = opt_bool(args, "follow_redirects", true);
    let resp = http_request(ctx, &method, url, &headers, &body, max_bytes, follow)?;
    let max_text = opt_usize(args, "max_text", 2 * 1024 * 1024);
    Ok(response_to_value(&resp, max_text))
}

fn t_download(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let out_arg = req_str(args, "output_path")?;
    let headers = header_arg(args.get("headers"))?;
    let max_bytes = opt_usize(args, "max_bytes", 64 * 1024 * 1024).min(ctx.policy.max_input_bytes.min(512 * 1024 * 1024) as usize).max(1);
    let resolved = ctx.resolve_write(out_arg)?;
    if let Some(parent) = resolved.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ToolError::io(e.to_string()))?;
    }
    let parsed = Url::parse(url).map_err(|e| ToolError::invalid_param("url", e))?;
    let resp = if parsed.scheme == "https" {
        if !ctx.policy.allow_exec {
            return Err(ToolError::unsupported("HTTPS downloads require the external curl backend, which is disabled")
                .with_hint("pass --allow-exec --allow-network, or use an http:// URL"));
        }
        let started = Instant::now();
        let r = http_via_curl(ctx, "GET", &parsed, &headers, &None, max_bytes, true, Some(&resolved))?;
        // curl -o wrote the body to the output file; body in memory is only headers.
        let _ = started;
        return Ok(obj(vec![
            ("url", Value::from(r.final_url.as_str())),
            ("output_path", Value::from(resolved.display().to_string())),
            ("status", Value::from(r.status)),
            ("ok", Value::Bool((200..300).contains(&r.status))),
            ("content_type", Value::from(find_header(&r.headers, "content-type").unwrap_or(""))),
            ("bytes", Value::from(std::fs::metadata(&resolved).map(|m| m.len()).unwrap_or(0))),
            ("sha256", Value::from(sha256_hex(&std::fs::read(&resolved).map_err(|e| ToolError::io(e.to_string()))?))),
            ("elapsed_ms", Value::from(r.elapsed_ms)),
        ]));
    } else {
        http_request(ctx, "GET", url, &headers, &None, max_bytes, true)?
    };
    ctx.write_bytes(&resolved, &resp.body)?;
    Ok(obj(vec![
        ("url", Value::from(resp.final_url.as_str())),
        ("output_path", Value::from(resolved.display().to_string())),
        ("status", Value::from(resp.status)),
        ("ok", Value::Bool((200..300).contains(&resp.status))),
        ("content_type", Value::from(find_header(&resp.headers, "content-type").unwrap_or(""))),
        ("bytes", Value::from(resp.body.len())),
        ("sha256", Value::from(sha256_hex(&resp.body))),
        ("redirects", Value::Arr(resp.redirects)),
        ("elapsed_ms", Value::from(resp.elapsed_ms)),
    ]))
}

fn t_upload(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let path_arg = req_str(args, "file_path")?;
    let method = opt_str(args, "method").unwrap_or("POST").to_ascii_uppercase();
    let field_name = opt_str(args, "field").unwrap_or("file");
    let resolved = ctx.resolve_read(path_arg)?;
    let data = ctx.read_bytes(&resolved)?;
    let uploaded_len = data.len();
    let filename = resolved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "upload.bin".into());
    let mut headers = header_arg(args.get("headers"))?;
    let body: Vec<u8> = if method == "PUT" {
        headers.push(("Content-Type".into(), "application/octet-stream".into()));
        data
    } else {
        let boundary = format!("----hocos{}", hex_encode(&secure_random_bytes(12)));
        headers.push(("Content-Type".into(), format!("multipart/form-data; boundary={}", boundary)));
        let mut b = Vec::new();
        b.extend_from_slice(format!("--{}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n", boundary, field_name, filename.replace('"', "_")).as_bytes());
        b.extend_from_slice(&data);
        b.extend_from_slice(format!("\r\n--{}--\r\n", boundary).as_bytes());
        b
    };
    let max_bytes = 8 * 1024 * 1024usize.min(ctx.policy.max_input_bytes.min(64 * 1024 * 1024) as usize).max(1);
    let resp = http_request(ctx, &method, url, &headers, &Some(body), max_bytes, true)?;
    let mut v = response_to_value(&resp, 256 * 1024);
    v.set("uploaded_bytes", Value::from(uploaded_len));
    v.set("filename", Value::from(filename));
    Ok(v)
}

fn t_dns(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let host = req_str(args, "host")?;
    ctx.check_host(host)?;
    let addrs = resolve_and_check(ctx, host, 80)?;
    let mut seen = std::collections::HashSet::new();
    let list: Vec<Value> = addrs
        .iter()
        .filter(|a| seen.insert(a.ip()))
        .map(|a| {
            obj(vec![
                ("ip", Value::from(a.ip().to_string())),
                ("family", Value::from(if a.is_ipv4() { "ipv4" } else { "ipv6" })),
                ("private", Value::Bool(hocos_core::security::is_private_ip(a.ip()))),
            ])
        })
        .collect();
    let count = list.len();
    Ok(obj(vec![("host", Value::from(host)), ("count", Value::from(count)), ("addresses", Value::Arr(list))]))
}

fn t_status(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let headers = header_arg(args.get("headers"))?;
    let resp = http_request(ctx, "HEAD", url, &headers, &None, 64 * 1024, true)?;
    Ok(obj(vec![
        ("url", Value::from(resp.final_url.as_str())),
        ("status", Value::from(resp.status)),
        ("ok", Value::Bool((200..300).contains(&resp.status))),
        ("status_text", Value::from(resp.status_text.as_str())),
        ("content_type", Value::from(find_header(&resp.headers, "content-type").unwrap_or(""))),
        ("content_length", Value::from(find_header(&resp.headers, "content-length").unwrap_or(""))),
        ("redirects", Value::Arr(resp.redirects)),
        ("elapsed_ms", Value::from(resp.elapsed_ms)),
    ]))
}

fn fetch_text(ctx: &Ctx, url: &str, max_bytes: usize) -> Result<(HttpResponse, String), ToolError> {
    let resp = http_request(ctx, "GET", url, &[], &None, max_bytes, true)?;
    if !(200..300).contains(&resp.status) {
        return Err(ToolError::network(format!("request failed with HTTP {} {}", resp.status, resp.status_text)));
    }
    let text = String::from_utf8_lossy(&resp.body).into_owned();
    Ok((resp, text))
}

fn t_links(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let max_bytes = opt_usize(args, "max_bytes", 5 * 1024 * 1024).max(1024);
    let max_links = opt_usize(args, "limit", 500).clamp(1, 10_000);
    let (resp, text) = fetch_text(ctx, url, max_bytes)?;
    let root = hocos_codecs::html::parse(&text);
    let all = hocos_codecs::html::extract_links(&root);
    let total = all.len();
    let links: Vec<Value> = all.into_iter().take(max_links).map(|l| match l {
        Value::Obj(pairs) => {
            let href = pairs.iter().find(|(k, _)| k == "href").and_then(|(_, v)| v.as_str()).unwrap_or("").to_string();
            let abs = match Url::parse(&resp.final_url) {
                Ok(base) => join_redirect(&base, &href).unwrap_or(href.clone()),
                Err(_) => href.clone(),
            };
            let mut p = pairs;
            p.push(("absolute".into(), Value::from(abs)));
            Value::Obj(p)
        }
        other => other,
    }).collect();
    Ok(obj(vec![
        ("url", Value::from(resp.final_url.as_str())),
        ("status", Value::from(resp.status)),
        ("count", Value::from(links.len())),
        ("total", Value::from(total)),
        ("links", Value::Arr(links)),
    ]))
}

fn t_meta(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let max_bytes = opt_usize(args, "max_bytes", 5 * 1024 * 1024).max(1024);
    let (resp, text) = fetch_text(ctx, url, max_bytes)?;
    let root = hocos_codecs::html::parse(&text);
    let meta = hocos_codecs::html::extract_meta(&root);
    let mut pairs = vec![
        ("url", Value::from(resp.final_url.as_str())),
        ("status", Value::from(resp.status)),
        ("meta", meta.clone()),
        ("title", meta.get("title").cloned().unwrap_or(Value::Null)),
        ("description", meta.get("description").cloned().unwrap_or(Value::Null)),
    ];
    if let Some(og) = meta.get("meta") {
        for key in ["og:title", "og:description", "og:image", "og:url", "og:site_name", "twitter:card"] {
            if let Some(v) = og.get(key) {
                pairs.push((key, v.clone()));
            }
        }
    }
    Ok(obj(pairs))
}

fn t_robots(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url_arg = req_str(args, "url")?;
    let agent = opt_str(args, "agent").unwrap_or("hocos");
    let path = opt_str(args, "path").unwrap_or("/");
    let parsed = Url::parse(url_arg).map_err(|e| ToolError::invalid_param("url", e))?;
    let origin = format!("{}://{}{}", parsed.scheme, parsed.host, parsed.port.map(|p| format!(":{}", p)).unwrap_or_default());
    let robots_url = if parsed.path.ends_with("robots.txt") { parsed.to_string_normalized() } else { format!("{}/robots.txt", origin) };
    let resp = http_request(ctx, "GET", &robots_url, &[], &None, 1024 * 1024, true)?;
    let status = resp.status;
    let text = if (200..300).contains(&status) { String::from_utf8_lossy(&resp.body).into_owned() } else { String::new() };
    let robots = urlutil::parse_robots(&text);
    let groups: Vec<Value> = robots
        .groups
        .iter()
        .map(|g| {
            obj(vec![
                ("agents", Value::from(g.agents.clone())),
                ("rules", Value::Arr(g.rules.iter().map(|(allow, p)| obj(vec![("allow", Value::Bool(*allow)), ("path", Value::from(p.as_str()))])).collect())),
                ("crawl_delay", g.crawl_delay.map(Value::from).unwrap_or(Value::Null)),
            ])
        })
        .collect();
    let allowed = if (200..300).contains(&status) { urlutil::robots_allowed(&robots, agent, path) } else { true };
    Ok(obj(vec![
        ("robots_url", Value::from(robots_url.as_str())),
        ("status", Value::from(status)),
        ("agent", Value::from(agent)),
        ("path", Value::from(path)),
        ("allowed", Value::Bool(allowed)),
        ("sitemaps", Value::from(robots.sitemaps.clone())),
        ("groups", Value::Arr(groups)),
        ("bytes", Value::from(resp.body.len())),
    ]))
}

fn t_sitemap(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let url = req_str(args, "url")?;
    let max_bytes = opt_usize(args, "max_bytes", 10 * 1024 * 1024).max(1024);
    let (resp, text) = fetch_text(ctx, url, max_bytes)?;
    let mut v = crate::parse::parse_sitemap_text(&text)?;
    v.set("url", Value::from(resp.final_url.as_str()));
    v.set("status", Value::from(resp.status));
    Ok(v)
}

fn t_email_validate(_ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let input = req_str(args, "input")?.trim();
    let valid = hocos_codecs::textutil::valid_email(input);
    let (local, domain) = match input.rsplit_once('@') {
        Some((l, d)) => (Some(Value::from(l)), Some(Value::from(d))),
        None => (None, None),
    };
    let mut pairs = vec![
        ("input", Value::from(input)),
        ("valid", Value::Bool(valid)),
        ("local", local.unwrap_or(Value::Null)),
        ("domain", domain.unwrap_or(Value::Null)),
    ];
    if !valid {
        pairs.push(("reason", Value::from(if !input.contains('@') { "missing '@'" } else { "invalid local part, domain, or TLD" })));
    }
    Ok(obj(pairs))
}

fn t_ip(ctx: &mut Ctx, args: &Value) -> Result<Value, ToolError> {
    let _ = ctx;
    let input = req_str(args, "input")?.trim();
    let info = urlutil::ip_info(input).map_err(|e| ToolError::parse(e).with_param("input"))?;
    let mut pairs = vec![("ip", info)];
    if let Some(cidr) = opt_str(args, "cidr") {
        let contains = urlutil::cidr_contains(cidr, input).map_err(|e| ToolError::invalid_param("cidr", e))?;
        let (net, prefix) = urlutil::parse_cidr(cidr).map_err(|e| ToolError::invalid_param("cidr", e))?;
        let mut cp = vec![
            ("cidr", Value::from(cidr)),
            ("prefix", Value::from(prefix)),
            ("contains", Value::Bool(contains)),
            ("network_address", Value::from(net.to_string())),
        ];
        if net.is_ipv4() {
            if let Ok((network, broadcast, hosts)) = urlutil::ipv4_cidr_range(cidr) {
                cp.push(("network", Value::from(network.to_string())));
                cp.push(("broadcast", Value::from(broadcast.to_string())));
                cp.push(("usable_hosts", Value::from(hosts)));
            }
        }
        pairs.push(("cidr_check", obj(cp)));
    }
    Ok(obj(pairs))
}

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new("net.http", "net", "Perform an HTTP(S) request (GET, POST, PUT, PATCH, DELETE, HEAD)")
            .description("Native HTTP/1.1 client for http:// URLs (redirects, gzip/deflate, chunked bodies). https:// is delegated to the external curl binary when --allow-exec is enabled. Network access requires --allow-network and is subject to host allowlists and private-network blocking.")
            .param(Param::string("url", "request URL"))
            .param(Param::string("method", "HTTP method").values(&["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"]).default("GET"))
            .param(Param::any("headers", "object {name: value}, raw header lines, or array of {name, value}").optional())
            .param(Param::any("body", "request body (string or JSON value)").optional())
            .param(Param::string("body_base64", "base64-encoded request body").optional())
            .param(Param::integer("max_bytes", "maximum response body size").default(8388608).min(1.0).max(67108864.0))
            .param(Param::integer("max_text", "bodies up to this size are returned as text (otherwise base64)").default(2097152).min(0.0).max(67108864.0))
            .param(Param::boolean("follow_redirects", "follow 3xx redirects (max 5)").default(true))
            .permission(Permission::Network)
            .keywords(&["http", "request", "fetch", "get", "post", "api", "curl", "download url"])
            .returns("{status, ok, headers, body|body_base64, bytes, url, redirects, elapsed_ms}")
            .handler(t_http),
        Tool::new("net.download", "net", "Download a URL to a file")
            .param(Param::string("url", "URL to download"))
            .param(Param::string("output_path", "destination file"))
            .param(Param::any("headers", "extra request headers").optional())
            .param(Param::integer("max_bytes", "maximum download size").default(67108864).min(1.0).max(536870912.0))
            .permission(Permission::Network)
            .permission(Permission::Write)
            .keywords(&["download", "fetch file", "wget", "save url", "download url"])
            .returns("{url, output_path, status, bytes, sha256, content_type}")
            .handler(t_download),
        Tool::new("net.upload", "net", "Upload a file via HTTP POST (multipart/form-data) or PUT")
            .param(Param::string("url", "destination URL"))
            .param(Param::string("file_path", "local file to upload"))
            .param(Param::string("method", "POST (multipart) or PUT (raw body)").values(&["POST", "PUT"]).default("POST"))
            .param(Param::string("field", "form field name for POST").default("file"))
            .param(Param::any("headers", "extra request headers").optional())
            .permission(Permission::Network)
            .permission(Permission::Read)
            .keywords(&["upload", "post file", "multipart", "send file"])
            .returns("{status, ok, body|body_base64, uploaded_bytes, filename}")
            .handler(t_upload),
        Tool::new("net.dns", "net", "Resolve a hostname to IP addresses")
            .param(Param::string("host", "hostname to resolve"))
            .permission(Permission::Network)
            .keywords(&["dns", "resolve", "lookup", "ip", "hostname"])
            .returns("{host, count, addresses:[{ip, family, private}]}")
            .handler(t_dns),
        Tool::new("net.status", "net", "Check a URL: status code, content type, redirects and response time")
            .param(Param::string("url", "URL to check"))
            .param(Param::any("headers", "extra request headers").optional())
            .permission(Permission::Network)
            .keywords(&["status", "check url", "http status", "health check", "ping url"])
            .returns("{url, status, ok, content_type, content_length, redirects, elapsed_ms}")
            .handler(t_status),
        Tool::new("net.links", "net", "Fetch a web page and extract links (absolute URLs resolved)")
            .param(Param::string("url", "page URL"))
            .param(Param::integer("limit", "maximum links to return").default(500).min(1.0).max(10000.0))
            .param(Param::integer("max_bytes", "maximum page size").default(5242880).min(1024.0))
            .permission(Permission::Network)
            .keywords(&["links", "extract links", "crawl", "href", "webpage links"])
            .returns("{url, status, count, links:[{href, text, rel?, absolute}]}")
            .handler(t_links),
        Tool::new("net.meta", "net", "Fetch a web page and extract metadata (title, description, OpenGraph, canonical)")
            .param(Param::string("url", "page URL"))
            .param(Param::integer("max_bytes", "maximum page size").default(5242880).min(1024.0))
            .permission(Permission::Network)
            .keywords(&["metadata", "og tags", "title", "description", "preview", "opengraph"])
            .returns("{url, status, meta, title, description, og:*} ")
            .handler(t_meta),
        Tool::new("net.robots", "net", "Fetch and parse robots.txt and check whether a path is allowed for an agent")
            .param(Param::string("url", "site URL or robots.txt URL"))
            .param(Param::string("agent", "user-agent name to check").default("cli"))
            .param(Param::string("path", "path to check").default("/"))
            .permission(Permission::Network)
            .keywords(&["robots.txt", "robots", "crawler", "allowed", "crawl delay"])
            .returns("{robots_url, status, allowed, sitemaps, groups:[{agents, rules, crawl_delay}]}")
            .handler(t_robots),
        Tool::new("net.sitemap", "net", "Fetch and parse a sitemap.xml (urlset or sitemapindex)")
            .param(Param::string("url", "sitemap URL"))
            .param(Param::integer("max_bytes", "maximum sitemap size").default(10485760).min(1024.0))
            .permission(Permission::Network)
            .keywords(&["sitemap", "seo", "urls", "sitemapindex"])
            .returns("{type, count, urls, sitemaps}")
            .handler(t_sitemap),
        Tool::new("net.email_validate", "net", "Validate an email address (syntax)")
            .param(Param::string("input", "email address"))
            .permission(Permission::Read)
            .keywords(&["email", "validate email", "check email", "address"])
            .returns("{input, valid, local, domain, reason?}")
            .handler(t_email_validate),
        Tool::new("net.ip", "net", "Inspect an IP address and optionally test membership in a CIDR block")
            .param(Param::string("input", "IPv4 or IPv6 address"))
            .param(Param::string("cidr", "CIDR block to test, e.g. 10.0.0.0/8").optional())
            .permission(Permission::Read)
            .keywords(&["ip", "cidr", "subnet", "ip info", "ipv4", "ipv6"])
            .returns("{ip:{...}, cidr_check?}")
            .handler(t_ip),
    ]
}
