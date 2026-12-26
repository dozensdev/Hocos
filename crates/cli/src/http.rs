//! Lightweight std-only HTTP/1.1 API server for remote tool invocation.

use crate::mcp;
use hocos_core::engine::error_http_status;
use hocos_core::json::{obj, Value};
use hocos_core::{CallOptions, CancelToken, Engine, ErrorCode, ToolError, BRAND, VERSION};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const MAX_CONCURRENT_CONNS: usize = 64;
const MAX_RATE_LIMIT_IPS: usize = 16_384;
const RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);

struct ConnGuard(Arc<AtomicUsize>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct RateLimiter {
    limit: u32,
    max_ips: usize,
    window: Duration,
    state: Mutex<(HashMap<IpAddr, (Instant, u32)>, Instant)>,
}

impl RateLimiter {
    fn new(limit: u32) -> Self {
        Self::with_bounds(limit, MAX_RATE_LIMIT_IPS, RATE_LIMIT_WINDOW)
    }

    fn with_bounds(limit: u32, max_ips: usize, window: Duration) -> Self {
        RateLimiter {
            limit,
            max_ips,
            window,
            state: Mutex::new((HashMap::new(), Instant::now())),
        }
    }

    fn allow(&self, ip: IpAddr) -> bool {
        if self.limit == 0 {
            return true;
        }
        let now = Instant::now();
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (ref mut map, ref mut last_sweep) = *guard;
        // Periodically evict expired windows so memory stays bounded.
        if now.duration_since(*last_sweep) >= self.window || map.len() >= self.max_ips {
            let win = self.window;
            map.retain(|_, (start, _)| now.duration_since(*start) < win);
            *last_sweep = now;
        }
        if !map.contains_key(&ip) && map.len() >= self.max_ips {
            // Hard cap under IP-flood: fail closed instead of growing unbounded.
            return false;
        }
        let entry = map.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= self.window {
            *entry = (now, 1);
            return true;
        }
        if entry.1 >= self.limit {
            return false;
        }
        entry.1 += 1;
        true
    }
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn status_text(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn write_response(stream: &mut TcpStream, status: u16, body: &str) {
    let hdr = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\r\n",
        status,
        status_text(status),
        body.len()
    );
    let _ = stream.write_all(hdr.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn envelope_status(env: &Value) -> u16 {
    if env.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        return 200;
    }
    let code_str = env
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(|c| c.as_str())
        .unwrap_or("");
    let code = match code_str {
        "invalid_input" | "invalid_param" | "missing_param" | "schema_error" => ErrorCode::InvalidInput,
        "not_found" => ErrorCode::NotFound,
        "permission_denied" | "policy_denied" => ErrorCode::PermissionDenied,
        "limit_exceeded" => ErrorCode::LimitExceeded,
        "timeout" => ErrorCode::Timeout,
        "cancelled" => ErrorCode::Cancelled,
        "unsupported" => ErrorCode::Unsupported,
        "conflict" => ErrorCode::Conflict,
        "parse_error" => ErrorCode::Parse,
        "network_error" => ErrorCode::Network,
        "io_error" => ErrorCode::Io,
        _ => ErrorCode::Internal,
    };
    error_http_status(code)
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = hocos_codecs::encode::url_decode(k).unwrap_or_else(|_| k.to_string());
        let dv = hocos_codecs::encode::url_decode(v).unwrap_or_else(|_| v.to_string());
        map.insert(dk, dv);
    }
    map
}

fn read_http_request(stream: &mut TcpStream, max_body: usize) -> Result<(String, String, HashMap<String, String>, Vec<u8>), (u16, String)> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| (500, e.to_string()))?);
    let mut req_line = String::new();
    let n = reader.read_line(&mut req_line).map_err(|_| (400, "failed to read request line".into()))?;
    if n == 0 {
        return Err((400, "empty request".into()));
    }
    let mut parts = req_line.trim().split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let target = parts.next().unwrap_or("/").to_string();
    if method.is_empty() {
        return Err((400, "invalid request line".into()));
    }

    let mut headers = HashMap::new();
    let mut header_bytes = req_line.len();
    let mut content_len = 0usize;
    let mut is_chunked = false;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|_| (400, "failed to read headers".into()))?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        header_bytes += n;
        if header_bytes > 64 * 1024 {
            return Err((400, "headers too large".into()));
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_len = val.parse::<usize>().map_err(|_| (400, "invalid Content-Length".into()))?;
            } else if key == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            }
            headers.insert(key, val);
        }
    }
    let body = if is_chunked {
        read_chunked_body(&mut reader, max_body)?
    } else {
        if content_len > max_body {
            return Err((413, format!("body exceeds max_body ({} bytes)", max_body)));
        }
        read_exact_incremental(&mut reader, content_len)?
    };
    Ok((method, target, headers, body))
}

fn read_exact_incremental<R: Read>(reader: &mut R, content_len: usize) -> Result<Vec<u8>, (u16, String)> {
    let mut body = Vec::with_capacity(content_len.min(64 * 1024));
    let mut remaining = content_len;
    let mut buf = [0u8; 8192];
    while remaining > 0 {
        let want = remaining.min(buf.len());
        let n = reader.read(&mut buf[..want]).map_err(|_| (400, "truncated request body".into()))?;
        if n == 0 {
            return Err((400, "truncated request body".into()));
        }
        body.extend_from_slice(&buf[..n]);
        remaining -= n;
    }
    Ok(body)
}

fn read_chunked_body<R: BufRead>(reader: &mut R, max_body: usize) -> Result<Vec<u8>, (u16, String)> {
    let mut out = Vec::new();
    let mut size_line = String::new();
    loop {
        size_line.clear();
        let n = reader.read_line(&mut size_line).map_err(|_| (400, "failed to read chunk size".into()))?;
        if n == 0 {
            return Err((400, "truncated chunked request body".into()));
        }
        let hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(hex, 16).map_err(|_| (400, "invalid chunk size".into()))?;
        if size == 0 {
            // Drain trailing headers until empty line.
            loop {
                size_line.clear();
                let m = reader.read_line(&mut size_line).map_err(|_| (400, "failed to read chunk trailer".into()))?;
                if m == 0 || size_line == "\r\n" || size_line == "\n" {
                    break;
                }
            }
            break;
        }
        if out.len().saturating_add(size) > max_body {
            return Err((413, format!("body exceeds max_body ({} bytes)", max_body)));
        }
        let chunk = read_exact_incremental(reader, size)?;
        out.extend_from_slice(&chunk);
        size_line.clear();
        let crlf = reader.read_line(&mut size_line).map_err(|_| (400, "truncated chunk terminator".into()))?;
        if crlf == 0 || !size_line.trim().is_empty() {
            return Err((400, "invalid chunk terminator".into()));
        }
    }
    Ok(out)
}

fn parse_json_body(body: &[u8]) -> Result<Value, String> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(obj(vec![]));
    }
    let s = std::str::from_utf8(body).map_err(|_| "request body is not valid UTF-8".to_string())?;
    hocos_core::json::parse(s).map_err(|e| e.to_string())
}

fn handle_connection(
    mut stream: TcpStream,
    peer_ip: IpAddr,
    engine: Arc<Engine>,
    token: Option<Arc<String>>,
    limiter: Arc<RateLimiter>,
    max_body: usize,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    if !limiter.allow(peer_ip) {
        let err = ToolError::limit("rate limit exceeded").to_value();
        write_response(&mut stream, 429, &obj(vec![("ok", Value::Bool(false)), ("error", err)]).to_json());
        return;
    }

    let (method, target, headers, body) = match read_http_request(&mut stream, max_body) {
        Ok(r) => r,
        Err((code, msg)) => {
            let err = ToolError::invalid(msg).to_value();
            write_response(&mut stream, code, &obj(vec![("ok", Value::Bool(false)), ("error", err)]).to_json());
            return;
        }
    };

    if method == "OPTIONS" {
        let hdr = "HTTP/1.1 204 No Content\r\nAllow: GET, POST, OPTIONS\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nCache-Control: no-store\r\n\r\n";
        let _ = stream.write_all(hdr.as_bytes());
        let _ = stream.flush();
        return;
    }

    if let Some(expected) = &token {
        let provided = headers
            .get("authorization")
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .unwrap_or("");
        if !ct_eq(provided.as_bytes(), expected.as_bytes()) {
            let err = ToolError::permission_denied("missing or invalid bearer token").to_value();
            write_response(&mut stream, 401, &obj(vec![("ok", Value::Bool(false)), ("error", err)]).to_json());
            return;
        }
    }

    let (path, query_str) = target.split_once('?').unwrap_or((&target, ""));
    let query = parse_query(query_str);
    let cancel = CancelToken::new();
    let opts = CallOptions::client("http");

    let (status, resp): (u16, Value) = match (method.as_str(), path) {
        ("GET", "/health") | ("GET", "/") => (
            200,
            obj(vec![
                ("ok", Value::Bool(true)),
                ("name", Value::from(BRAND)),
                ("version", Value::from(VERSION)),
                ("tools", Value::from(engine.registry().len())),
            ]),
        ),
        ("GET", "/metrics") => (200, obj(vec![("ok", Value::Bool(true)), ("result", engine.metrics_snapshot())])),
        ("GET", "/tools") => {
            let mut pairs = Vec::new();
            if let Some(c) = query.get("category") {
                pairs.push(("category", Value::from(c.as_str())));
            }
            if let Some(s) = query.get("search") {
                pairs.push(("search", Value::from(s.as_str())));
            }
            if query.get("full").map(|v| v == "true" || v == "1").unwrap_or(false) {
                pairs.push(("full", Value::Bool(true)));
            }
            let env = engine.execute("tool.list", &obj(pairs), &cancel, &opts);
            (envelope_status(&env), env)
        }
        ("GET", "/search") => {
            let q = query.get("q").or_else(|| query.get("query")).map(|s| s.as_str()).unwrap_or("");
            let mut pairs = vec![("query", Value::from(q))];
            if let Some(c) = query.get("category") {
                pairs.push(("category", Value::from(c.as_str())));
            }
            if let Some(l) = query.get("limit").and_then(|v| v.parse::<u64>().ok()) {
                pairs.push(("limit", Value::from(l)));
            }
            let env = engine.execute("tool.search", &obj(pairs), &cancel, &opts);
            (envelope_status(&env), env)
        }
        ("GET", p) if p.starts_with("/tools/") => {
            let name = &p["/tools/".len()..];
            let env = engine.execute("tool.info", &obj(vec![("tool", Value::from(name))]), &cancel, &opts);
            (envelope_status(&env), env)
        }
        ("POST", "/call") => match parse_json_body(&body) {
            Ok(v) => {
                let name = match v.get("tool").or_else(|| v.get("name")).and_then(|s| s.as_str()) {
                    Some(n) => n,
                    None => {
                        let e = ToolError::invalid_param("tool", "missing 'tool'").to_value();
                        write_response(&mut stream, 400, &obj(vec![("ok", Value::Bool(false)), ("error", e)]).to_json());
                        return;
                    }
                };
                let args = v.get("args").or_else(|| v.get("arguments")).cloned().unwrap_or_else(|| obj(vec![]));
                let call_opts = CallOptions {
                    client: "http",
                    pick: v.get("pick").and_then(|s| s.as_str()).map(|s| s.to_string()),
                    max_output_bytes: None,
                };
                let env = engine.execute(name, &args, &cancel, &call_opts);
                (envelope_status(&env), env)
            }
            Err(e) => (400, obj(vec![("ok", Value::Bool(false)), ("error", ToolError::parse(e).to_value())])),
        },
        ("POST", "/search") => exec_body(&engine, "tool.search", &body, &cancel, &opts),
        ("POST", "/route") => exec_body(&engine, "route", &body, &cancel, &opts),
        ("POST", "/plan") => exec_body(&engine, "plan", &body, &cancel, &opts),
        ("POST", "/chain") => exec_body(&engine, "chain", &body, &cancel, &opts),
        ("POST", "/batch") => exec_body(&engine, "batch", &body, &cancel, &opts),
        ("POST", p) if p.starts_with("/tools/") => {
            let name = &p["/tools/".len()..];
            exec_body(&engine, name, &body, &cancel, &opts)
        }
        ("POST", "/rpc") => match parse_json_body(&body) {
            Ok(v) => {
                let compact = query.get("compact").map(|s| s == "1" || s.eq_ignore_ascii_case("true")).unwrap_or(false);
                let rpc_opts = mcp::McpOpts { compact, categories: Vec::new() };
                match mcp::handle_rpc_opts(&engine, &v, false, "http-rpc", &rpc_opts) {
                    Some(r) => (200, r),
                    None => (200, obj(vec![("ok", Value::Bool(true))])),
                }
            }
            Err(e) => (400, obj(vec![("jsonrpc", Value::from("2.0")), ("id", Value::Null), ("error", obj(vec![("code", Value::from(-32700i64)), ("message", Value::from(e))]))])),
        },
        _ => (404, obj(vec![("ok", Value::Bool(false)), ("error", ToolError::not_found(format!("no route for {} {}", method, path)).to_value())])),
    };

    write_response(&mut stream, status, &resp.to_json());
}

fn exec_body(engine: &Engine, tool: &str, body: &[u8], cancel: &CancelToken, opts: &CallOptions) -> (u16, Value) {
    match parse_json_body(body) {
        Ok(args) => {
            let env = engine.execute(tool, &args, cancel, opts);
            (envelope_status(&env), env)
        }
        Err(e) => (400, obj(vec![("ok", Value::Bool(false)), ("error", ToolError::parse(e).to_value())])),
    }
}

pub fn serve(engine: Arc<Engine>, addr: &str, token: Option<String>, max_body: usize) -> Result<(), String> {
    serve_with_shutdown(engine, addr, token, max_body, None)
}

pub fn serve_with_shutdown(
    engine: Arc<Engine>,
    addr: &str,
    token: Option<String>,
    max_body: usize,
    shutdown: Option<Arc<AtomicBool>>,
) -> Result<(), String> {
    let listener = TcpListener::bind(addr).map_err(|e| format!("failed to bind '{}': {}", addr, e))?;
    if shutdown.is_some() {
        let _ = listener.set_nonblocking(true);
    }
    let local = listener.local_addr().map(|a| a.to_string()).unwrap_or_else(|_| addr.to_string());
    eprintln!("{} {} HTTP API listening on http://{}", BRAND, VERSION, local);
    if token.is_none() {
        if let Ok(a) = local.parse::<std::net::SocketAddr>() {
            if !a.ip().is_loopback() {
                eprintln!("warning: serving non-loopback address without --token");
            }
        }
    }
    let limiter = Arc::new(RateLimiter::new(engine.policy().rate_limit_per_min));
    let tok = token.map(Arc::new);
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        if let Some(ref flag) = shutdown {
            if flag.load(Ordering::Acquire) {
                break;
            }
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if shutdown.is_some() {
                    let _ = stream.set_nonblocking(false);
                }
                let prev = active.fetch_add(1, Ordering::AcqRel);
                if prev >= MAX_CONCURRENT_CONNS {
                    active.fetch_sub(1, Ordering::AcqRel);
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let err = ToolError::limit("server busy: max concurrent connections reached").to_value();
                    write_response(&mut stream, 503, &obj(vec![("ok", Value::Bool(false)), ("error", err)]).to_json());
                    continue;
                }
                let peer_ip = stream.peer_addr().map(|a| a.ip()).unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
                let eng = Arc::clone(&engine);
                let t = tok.clone();
                let lim = Arc::clone(&limiter);
                let guard = ConnGuard(Arc::clone(&active));
                thread::spawn(move || {
                    let _g = guard;
                    handle_connection(stream, peer_ip, eng, t, lim, max_body);
                });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(e) => eprintln!("accept error: {}", e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn rate_limiter_evicts_expired_and_enforces_ip_cap() {
        let rl = RateLimiter::with_bounds(2, 2, Duration::from_millis(40));
        let ip1 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
        let ip2 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));
        let ip3 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 3));

        assert!(rl.allow(ip1));
        assert!(rl.allow(ip1));
        assert!(!rl.allow(ip1));
        assert!(rl.allow(ip2));
        // At IP cap before window expires -> fail closed.
        assert!(!rl.allow(ip3));

        thread::sleep(Duration::from_millis(55));
        // Expired entries swept -> ip3 allowed again.
        assert!(rl.allow(ip3));
        let guard = rl.state.lock().unwrap();
        assert_eq!(guard.0.len(), 1);
    }

    #[test]
    fn conn_guard_decrements_on_drop() {
        let active = Arc::new(AtomicUsize::new(1));
        {
            let _g = ConnGuard(Arc::clone(&active));
            assert_eq!(active.load(Ordering::Acquire), 1);
        }
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[test]
    fn read_chunked_body_decodes_and_enforces_limit() {
        let raw = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut r = BufReader::new(&raw[..]);
        assert_eq!(read_chunked_body(&mut r, 64).unwrap(), b"hello world");

        let mut r2 = BufReader::new(&raw[..]);
        let err = read_chunked_body(&mut r2, 8).unwrap_err();
        assert_eq!(err.0, 413);
    }

    #[test]
    fn read_exact_incremental_rejects_truncated() {
        let raw = b"abc";
        let mut r = &raw[..];
        assert_eq!(read_exact_incremental(&mut r, 3).unwrap(), b"abc");
        let mut r2 = &raw[..];
        assert_eq!(read_exact_incremental(&mut r2, 5).unwrap_err().0, 400);
    }
}
