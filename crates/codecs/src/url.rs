//! URL, query string, HTTP header, cookie, user-agent, IP/CIDR and robots.txt
//! helpers.

use crate::encode::{url_decode, url_encode};
use hocos_core::json::{obj, Value};
use std::net::{IpAddr, Ipv4Addr};

// ---------------------------------------------------------------------------
// URL
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub username: Option<String>,
    pub password: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Url {
    pub fn parse(input: &str) -> Result<Url, String> {
        let s = input.trim();
        let sep = s.find("://").ok_or("URL must include a scheme, e.g. https://example.com/path")?;
        let scheme = s[..sep].to_ascii_lowercase();
        if scheme.is_empty() || !scheme.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
            return Err(format!("invalid URL scheme '{}'", &s[..sep]));
        }
        let mut rest = &s[sep + 3..];
        let fragment = match rest.find('#') {
            Some(p) => {
                let f = rest[p + 1..].to_string();
                rest = &rest[..p];
                Some(f)
            }
            None => None,
        };
        let query = match rest.find('?') {
            Some(p) => {
                let q = rest[p + 1..].to_string();
                rest = &rest[..p];
                Some(q)
            }
            None => None,
        };
        let (authority, path) = match rest.find('/') {
            Some(p) => (&rest[..p], rest[p..].to_string()),
            None => (rest, "/".to_string()),
        };
        if authority.is_empty() {
            return Err("URL is missing a host".into());
        }
        let (userinfo, hostport) = match authority.rfind('@') {
            Some(p) => (Some(&authority[..p]), &authority[p + 1..]),
            None => (None, authority),
        };
        let (username, password) = match userinfo {
            Some(ui) => match ui.split_once(':') {
                Some((u, p)) => (Some(url_decode(u)?), Some(url_decode(p)?)),
                None => (Some(url_decode(ui)?), None),
            },
            None => (None, None),
        };
        let (host, port) = if hostport.starts_with('[') {
            let end = hostport.find(']').ok_or("invalid IPv6 host in URL (missing ']')")?;
            let host = hostport[..=end].to_string();
            let after = &hostport[end + 1..];
            let port = if let Some(p) = after.strip_prefix(':') {
                Some(p.parse::<u16>().map_err(|_| format!("invalid port '{}'", p))?)
            } else if after.is_empty() {
                None
            } else {
                return Err(format!("unexpected characters after IPv6 host: '{}'", after));
            };
            (host, port)
        } else {
            match hostport.rsplit_once(':') {
                Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                    (h.to_string(), Some(p.parse::<u16>().map_err(|_| format!("invalid port '{}'", p))?))
                }
                Some((_, p)) => return Err(format!("invalid port '{}'", p)),
                None => (hostport.to_string(), None),
            }
        };
        if host.is_empty() {
            return Err("URL is missing a host".into());
        }
        Ok(Url { scheme, username, password, host, port, path: if path.is_empty() { "/".into() } else { path }, query, fragment })
    }

    pub fn default_port(&self) -> u16 {
        match self.scheme.as_str() {
            "http" | "ws" => 80,
            "https" | "wss" => 443,
            "ftp" => 21,
            "ssh" => 22,
            _ => 0,
        }
    }

    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or_else(|| self.default_port())
    }

    pub fn path_and_query(&self) -> String {
        match &self.query {
            Some(q) => format!("{}?{}", self.path, q),
            None => self.path.clone(),
        }
    }

    pub fn query_pairs(&self) -> Vec<(String, String)> {
        self.query.as_deref().map(parse_query).unwrap_or_default()
    }

    pub fn to_string_normalized(&self) -> String {
        let mut out = String::new();
        out.push_str(&self.scheme);
        out.push_str("://");
        if let Some(u) = &self.username {
            out.push_str(&url_encode(u));
            if let Some(p) = &self.password {
                out.push(':');
                out.push_str(&url_encode(p));
            }
            out.push('@');
        }
        out.push_str(&self.host);
        if let Some(p) = self.port {
            out.push(':');
            out.push_str(&p.to_string());
        }
        out.push_str(&self.path);
        if let Some(q) = &self.query {
            out.push('?');
            out.push_str(q);
        }
        if let Some(f) = &self.fragment {
            out.push('#');
            out.push_str(f);
        }
        out
    }

    pub fn to_value(&self) -> Value {
        obj(vec![
            ("scheme", Value::from(self.scheme.as_str())),
            ("username", self.username.clone().map(Value::from).unwrap_or(Value::Null)),
            ("password", self.password.clone().map(Value::from).unwrap_or(Value::Null)),
            ("host", Value::from(self.host.as_str())),
            ("port", self.port.map(Value::from).unwrap_or(Value::Null)),
            ("default_port", Value::from(self.default_port())),
            ("path", Value::from(self.path.as_str())),
            ("query", self.query.clone().map(Value::from).unwrap_or(Value::Null)),
            ("fragment", self.fragment.clone().map(Value::from).unwrap_or(Value::Null)),
            ("normalized", Value::from(self.to_string_normalized())),
            ("query_params", Value::Arr(self.query_pairs().into_iter().map(|(k, v)| obj(vec![("key", Value::from(k)), ("value", Value::from(v))])).collect())),
        ])
    }
}

/// Parse an application/x-www-form-urlencoded query string into ordered pairs.
pub fn parse_query(q: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let q = q.strip_prefix('?').unwrap_or(q);
    if q.is_empty() {
        return out;
    }
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        match pair.split_once('=') {
            Some((k, v)) => {
                let k = url_decode(k).unwrap_or_else(|_| k.to_string());
                let v = url_decode(v).unwrap_or_else(|_| v.to_string());
                out.push((k, v));
            }
            None => out.push((url_decode(pair).unwrap_or_else(|_| pair.to_string()), String::new())),
        }
    }
    out
}

pub fn build_query(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

// ---------------------------------------------------------------------------
// Headers and cookies
// ---------------------------------------------------------------------------

/// Parse HTTP header lines (`Name: value`). Continuation lines are supported.
pub fn parse_headers(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            match out.last_mut() {
                Some(last) => {
                    last.1.push(' ');
                    last.1.push_str(line.trim());
                }
                None => return Err(format!("line {}: continuation line without a header", i + 1)),
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim();
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
                return Err(format!("line {}: invalid header name '{}'", i + 1, name));
            }
            out.push((name.to_string(), value.trim().to_string()));
        } else {
            return Err(format!("line {}: expected 'Name: value'", i + 1));
        }
    }
    Ok(out)
}

/// Parse a `Cookie` header ("a=1; b=2") into pairs.
pub fn parse_cookies(header: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for part in header.split(';') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        match p.split_once('=') {
            Some((k, v)) => out.push((k.trim().to_string(), v.trim().trim_matches('"').to_string())),
            None => out.push((p.to_string(), String::new())),
        }
    }
    out
}

/// Parse a single `Set-Cookie` header into `{name, value, attributes}`.
pub fn parse_set_cookie(header: &str) -> Value {
    let mut parts = header.split(';');
    let (name, value) = match parts.next().unwrap_or("").trim().split_once('=') {
        Some((k, v)) => (k.trim().to_string(), v.trim().trim_matches('"').to_string()),
        None => (header.trim().to_string(), String::new()),
    };
    let mut attrs: Vec<(String, Value)> = Vec::new();
    for p in parts {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        match p.split_once('=') {
            Some((k, v)) => attrs.push((k.trim().to_ascii_lowercase(), Value::from(v.trim()))),
            None => attrs.push((p.to_ascii_lowercase(), Value::Bool(true))),
        }
    }
    obj(vec![("name", Value::from(name)), ("value", Value::from(value)), ("attributes", Value::obj_owned(attrs))])
}

// ---------------------------------------------------------------------------
// User-Agent
// ---------------------------------------------------------------------------

fn version_after(ua: &str, token: &str) -> Option<String> {
    let pos = ua.find(token)? + token.len();
    let v: String = ua[pos..].chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '_').collect();
    if v.is_empty() {
        None
    } else {
        Some(v.replace('_', "."))
    }
}

pub fn parse_user_agent(ua: &str) -> Value {
    let lower = ua.to_ascii_lowercase();
    let (browser, bver): (&str, Option<String>) = if lower.contains("edg/") || lower.contains("edga/") || lower.contains("edgios/") {
        ("Edge", version_after(ua, "Edg/").or_else(|| version_after(ua, "EdgA/")).or_else(|| version_after(ua, "EdgiOS/")))
    } else if lower.contains("opr/") || lower.contains("opera") {
        ("Opera", version_after(ua, "OPR/").or_else(|| version_after(ua, "Opera/")))
    } else if lower.contains("headlesschrome") {
        ("Chrome (headless)", version_after(ua, "HeadlessChrome/"))
    } else if lower.contains("chrome/") || lower.contains("crios/") {
        ("Chrome", version_after(ua, "Chrome/").or_else(|| version_after(ua, "CriOS/")))
    } else if lower.contains("firefox/") || lower.contains("fxios/") {
        ("Firefox", version_after(ua, "Firefox/").or_else(|| version_after(ua, "FxiOS/")))
    } else if lower.contains("safari/") && lower.contains("version/") {
        ("Safari", version_after(ua, "Version/"))
    } else if lower.contains("msie ") || lower.contains("trident/") {
        ("Internet Explorer", version_after(ua, "MSIE ").or_else(|| version_after(ua, "rv:")))
    } else if lower.contains("curl/") {
        ("curl", version_after(ua, "curl/"))
    } else if lower.contains("wget/") {
        ("Wget", version_after(ua, "Wget/"))
    } else if lower.contains("postmanruntime/") {
        ("Postman", version_after(ua, "PostmanRuntime/"))
    } else if lower.contains("python-requests/") {
        ("python-requests", version_after(ua, "python-requests/"))
    } else if lower.contains("okhttp/") {
        ("OkHttp", version_after(ua, "okhttp/"))
    } else if lower.contains("go-http-client/") {
        ("Go HTTP client", version_after(ua, "go-http-client/"))
    } else {
        ("unknown", None)
    };
    let (os, osver): (&str, Option<String>) = if lower.contains("windows nt ") {
        let ver = version_after(ua, "Windows NT ").unwrap_or_default();
        let name = match ver.as_str() {
            "10.0" => "Windows 10/11",
            "6.3" => "Windows 8.1",
            "6.2" => "Windows 8",
            "6.1" => "Windows 7",
            "6.0" => "Windows Vista",
            "5.1" | "5.2" => "Windows XP",
            _ => "Windows",
        };
        (name, Some(ver))
    } else if lower.contains("android") {
        ("Android", version_after(ua, "Android "))
    } else if lower.contains("iphone") || lower.contains("ipad") || lower.contains("ipod") {
        ("iOS", lower.find("os ").and_then(|p| version_after(&ua[p..], "OS ")))
    } else if lower.contains("cros") {
        ("ChromeOS", None)
    } else if lower.contains("mac os x") {
        ("macOS", version_after(ua, "Mac OS X "))
    } else if lower.contains("linux") {
        ("Linux", None)
    } else if lower.contains("freebsd") {
        ("FreeBSD", None)
    } else {
        ("unknown", None)
    };
    let engine = if lower.contains("applewebkit") {
        if lower.contains("chrome/") || lower.contains("edg/") || lower.contains("opr/") || lower.contains("crios/") {
            "Blink"
        } else {
            "WebKit"
        }
    } else if lower.contains("gecko/") || lower.contains("firefox/") {
        "Gecko"
    } else {
        "unknown"
    };
    let device = if lower.contains("bot") || lower.contains("crawler") || lower.contains("spider") || lower.contains("slurp") || lower.contains("bingpreview") || lower.contains("facebookexternalhit") {
        "bot"
    } else if lower.contains("ipad") || lower.contains("tablet") {
        "tablet"
    } else if lower.contains("mobile") || lower.contains("iphone") || lower.contains("android") {
        "mobile"
    } else {
        "desktop"
    };
    let bot = device == "bot";
    obj(vec![
        ("browser", Value::from(browser)),
        ("browser_version", bver.map(Value::from).unwrap_or(Value::Null)),
        ("engine", Value::from(engine)),
        ("os", Value::from(os)),
        ("os_version", osver.map(Value::from).unwrap_or(Value::Null)),
        ("device", Value::from(device)),
        ("bot", Value::Bool(bot)),
    ])
}

// ---------------------------------------------------------------------------
// IP / CIDR
// ---------------------------------------------------------------------------

pub fn parse_cidr(s: &str) -> Result<(IpAddr, u8), String> {
    let t = s.trim();
    let (ip_part, prefix_part) = match t.split_once('/') {
        Some((ip, p)) => (ip, Some(p)),
        None => (t, None),
    };
    let ip: IpAddr = ip_part.parse().map_err(|_| format!("invalid IP address '{}'", ip_part))?;
    let max_bits = if ip.is_ipv4() { 32 } else { 128 };
    let prefix = match prefix_part {
        Some(p) => p.parse::<u8>().map_err(|_| format!("invalid CIDR prefix '{}'", p))?,
        None => max_bits,
    };
    if prefix > max_bits {
        return Err(format!("CIDR prefix /{} is out of range for this address family (max /{})", prefix, max_bits));
    }
    Ok((ip, prefix))
}

pub fn ip_to_u128(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(v4) => u32::from(v4) as u128,
        IpAddr::V6(v6) => u128::from(v6),
    }
}

pub fn cidr_contains(cidr: &str, ip: &str) -> Result<bool, String> {
    let (net, prefix) = parse_cidr(cidr)?;
    let addr: IpAddr = ip.trim().parse().map_err(|_| format!("invalid IP address '{}'", ip))?;
    if net.is_ipv4() != addr.is_ipv4() {
        return Ok(false);
    }
    let bits = if net.is_ipv4() { 32u32 } else { 128u32 };
    let shift = bits - prefix as u32;
    let mask = if shift >= 128 { 0 } else { (!0u128) << shift };
    Ok((ip_to_u128(net) & mask) == (ip_to_u128(addr) & mask))
}

pub fn ipv4_to_u32(ip: Ipv4Addr) -> u32 {
    u32::from(ip)
}

pub fn u32_to_ipv4(v: u32) -> Ipv4Addr {
    Ipv4Addr::from(v)
}

/// Compute network and broadcast addresses of an IPv4 CIDR block.
pub fn ipv4_cidr_range(cidr: &str) -> Result<(Ipv4Addr, Ipv4Addr, u64), String> {
    let (net, prefix) = parse_cidr(cidr)?;
    let v4 = match net {
        IpAddr::V4(v) => v,
        _ => return Err("ipv4_cidr_range requires an IPv4 CIDR".into()),
    };
    let mask: u32 = if prefix == 0 { 0 } else { (!0u32) << (32 - prefix as u32) };
    let network = u32::from(v4) & mask;
    let broadcast = network | !mask;
    let total = 1u64 << (32 - prefix as u32);
    let hosts = if prefix >= 31 { total } else { total - 2 };
    Ok((u32_to_ipv4(network), u32_to_ipv4(broadcast), hosts))
}

pub fn ip_info(ip: &str) -> Result<Value, String> {
    let addr: IpAddr = ip.trim().parse().map_err(|_| format!("invalid IP address '{}'", ip))?;
    let private = hocos_core::security::is_private_ip(addr);
    let (version, hex, int_str, compressed) = match addr {
        IpAddr::V4(v4) => ("ipv4", format!("{:08x}", u32::from(v4)), u32::from(v4).to_string(), v4.to_string()),
        IpAddr::V6(v6) => ("ipv6", format!("{:032x}", u128::from(v6)), u128::from(v6).to_string(), v6.to_string()),
    };
    let mut pairs = vec![
        ("input", Value::from(ip)),
        ("valid", Value::Bool(true)),
        ("version", Value::from(version)),
        ("normalized", Value::from(compressed)),
        ("hex", Value::from(hex)),
        ("integer", Value::from(int_str)),
        ("private", Value::Bool(private)),
        ("loopback", Value::Bool(addr.is_loopback())),
        ("multicast", Value::Bool(addr.is_multicast())),
        ("unspecified", Value::Bool(addr.is_unspecified())),
    ];
    if let IpAddr::V4(v4) = addr {
        pairs.push(("binary", Value::from(format!("{:032b}", u32::from(v4)))));
        pairs.push(("octets", Value::Arr(v4.octets().iter().map(|o| Value::from(*o as i64)).collect())));
    }
    Ok(obj(pairs))
}

// ---------------------------------------------------------------------------
// robots.txt
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct RobotsGroup {
    pub agents: Vec<String>,
    pub rules: Vec<(bool, String)>, // (allow, pattern)
    pub crawl_delay: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Robots {
    pub groups: Vec<RobotsGroup>,
    pub sitemaps: Vec<String>,
}

pub fn parse_robots(text: &str) -> Robots {
    let mut robots = Robots::default();
    let mut current: Option<RobotsGroup> = None;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        match key.as_str() {
            "user-agent" => {
                // A new user-agent after rules starts a new group.
                if let Some(g) = &current {
                    if !g.rules.is_empty() || g.crawl_delay.is_some() {
                        robots.groups.push(current.take().unwrap());
                    }
                }
                match current.as_mut() {
                    Some(g) => g.agents.push(value.to_ascii_lowercase()),
                    None => current = Some(RobotsGroup { agents: vec![value.to_ascii_lowercase()], ..Default::default() }),
                }
            }
            "allow" | "disallow" => {
                if current.is_none() {
                    current = Some(RobotsGroup::default());
                }
                let g = current.as_mut().unwrap();
                if value.is_empty() {
                    // "Disallow:" with no path means allow everything; no rule needed.
                } else {
                    g.rules.push((key == "allow", value.to_string()));
                }
            }
            "crawl-delay" => {
                if let Some(g) = current.as_mut() {
                    g.crawl_delay = value.parse::<f64>().ok();
                }
            }
            "sitemap" => robots.sitemaps.push(value.to_string()),
            _ => {}
        }
    }
    if let Some(g) = current {
        robots.groups.push(g);
    }
    robots
}

fn robots_pattern_match(pattern: &str, path: &str) -> bool {
    // Support '*' wildcards and a trailing '$' anchor.
    let (pat, anchored) = match pattern.strip_suffix('$') {
        Some(p) => (p, true),
        None => (pattern, false),
    };
    if !pat.contains('*') {
        return if anchored { path == pat } else { path.starts_with(pat) };
    }
    let parts: Vec<&str> = pat.split('*').collect();
    if !path.starts_with(parts[0]) {
        return false;
    }
    let mut pos = parts[0].len();
    for (i, part) in parts.iter().enumerate().skip(1) {
        if part.is_empty() {
            if i == parts.len() - 1 && anchored {
                return pos == path.len();
            }
            continue;
        }
        match path[pos..].find(part) {
            Some(p) => {
                pos += p + part.len();
                let _ = i;
            }
            None => return false,
        }
    }
    if anchored {
        pos == path.len()
    } else {
        true
    }
}

/// Decide whether `agent` may fetch `path` according to robots.txt rules.
pub fn robots_allowed(robots: &Robots, agent: &str, path: &str) -> bool {
    let ua = agent.to_ascii_lowercase();
    let specific: Vec<&RobotsGroup> = robots
        .groups
        .iter()
        .filter(|g| g.agents.iter().any(|a| a != "*" && !a.is_empty() && ua.contains(a.as_str())))
        .collect();
    let groups: Vec<&RobotsGroup> = if specific.is_empty() {
        robots.groups.iter().filter(|g| g.agents.iter().any(|a| a == "*")).collect()
    } else {
        specific
    };
    let mut best: Option<(usize, bool)> = None;
    for g in groups {
        for (allow, pattern) in &g.rules {
            if robots_pattern_match(pattern, path) {
                let len = pattern.len();
                match best {
                    None => best = Some((len, *allow)),
                    Some((bl, ba)) => {
                        if len > bl || (len == bl && *allow && !ba) {
                            best = Some((len, *allow));
                        }
                    }
                }
            }
        }
    }
    best.map(|(_, allow)| allow).unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parsing() {
        let u = Url::parse("https://user:p%40ss@Example.com:8443/a/b?x=1&y=hello+world#frag").unwrap();
        assert_eq!(u.scheme, "https");
        assert_eq!(u.username.as_deref(), Some("user"));
        assert_eq!(u.password.as_deref(), Some("p@ss"));
        assert_eq!(u.host, "Example.com");
        assert_eq!(u.port, Some(8443));
        assert_eq!(u.path, "/a/b");
        assert_eq!(u.fragment.as_deref(), Some("frag"));
        let pairs = u.query_pairs();
        assert_eq!(pairs[1], ("y".to_string(), "hello world".to_string()));
        assert!(u.to_string_normalized().contains("p%40ss@Example.com:8443/a/b?x=1&y=hello+world#frag"));
        let u2 = Url::parse("http://[::1]:8080/x").unwrap();
        assert_eq!(u2.host, "[::1]");
        assert_eq!(u2.port, Some(8080));
        assert_eq!(u2.effective_port(), 8080);
        let u3 = Url::parse("https://example.com").unwrap();
        assert_eq!(u3.path, "/");
        assert_eq!(u3.effective_port(), 443);
        assert!(Url::parse("example.com/x").is_err());
        assert!(Url::parse("https://example.com:99999/").is_err());
    }

    #[test]
    fn query_roundtrip() {
        let pairs = parse_query("?a=1&b=hello%20world&c&d=%26%3D");
        assert_eq!(pairs[0], ("a".into(), "1".into()));
        assert_eq!(pairs[1], ("b".into(), "hello world".into()));
        assert_eq!(pairs[2], ("c".into(), "".into()));
        assert_eq!(pairs[3], ("d".into(), "&=".into()));
        let built = build_query(&pairs);
        assert!(built.contains("b=hello%20world"));
        assert_eq!(parse_query(&built), pairs);
    }

    #[test]
    fn headers_and_cookies() {
        let h = parse_headers("Content-Type: text/html\nX-Test: a\n  b\nSet-Cookie: id=42; Path=/; HttpOnly\n").unwrap();
        assert_eq!(h[0], ("Content-Type".into(), "text/html".into()));
        assert_eq!(h[1], ("X-Test".into(), "a b".into()));
        assert!(parse_headers("bad header line").is_err());
        let c = parse_cookies("a=1; b=two; c");
        assert_eq!(c[0], ("a".into(), "1".into()));
        assert_eq!(c[1], ("b".into(), "two".into()));
        assert_eq!(c[2], ("c".into(), "".into()));
        let sc = parse_set_cookie("id=42; Path=/; HttpOnly; SameSite=Lax");
        assert_eq!(sc.get_str("name"), Some("id"));
        assert_eq!(sc.get("attributes").unwrap().get_bool("httponly"), Some(true));
        assert_eq!(sc.get("attributes").unwrap().get_str("path"), Some("/"));
    }

    #[test]
    fn user_agents() {
        let chrome = parse_user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36");
        assert_eq!(chrome.get_str("browser"), Some("Chrome"));
        assert_eq!(chrome.get_str("browser_version"), Some("120.0.0.0"));
        assert_eq!(chrome.get_str("os"), Some("Windows 10/11"));
        assert_eq!(chrome.get_str("engine"), Some("Blink"));
        assert_eq!(chrome.get_str("device"), Some("desktop"));
        let iphone = parse_user_agent("Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1");
        assert_eq!(iphone.get_str("browser"), Some("Safari"));
        assert_eq!(iphone.get_str("os"), Some("iOS"));
        assert_eq!(iphone.get_str("device"), Some("mobile"));
        let bot = parse_user_agent("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)");
        assert_eq!(bot.get_bool("bot"), Some(true));
        let curl = parse_user_agent("curl/8.4.0");
        assert_eq!(curl.get_str("browser"), Some("curl"));
        assert_eq!(curl.get_str("browser_version"), Some("8.4.0"));
    }

    #[test]
    fn ip_and_cidr() {
        assert!(cidr_contains("192.168.1.0/24", "192.168.1.77").unwrap());
        assert!(!cidr_contains("192.168.1.0/24", "192.168.2.1").unwrap());
        assert!(cidr_contains("10.0.0.0/8", "10.255.255.255").unwrap());
        assert!(cidr_contains("2001:db8::/32", "2001:db8:abcd::1").unwrap());
        assert!(!cidr_contains("2001:db8::/32", "2001:db9::1").unwrap());
        assert!(!cidr_contains("10.0.0.0/8", "::1").unwrap());
        assert!(parse_cidr("1.2.3.4/33").is_err());
        let (net, bcast, hosts) = ipv4_cidr_range("192.168.1.10/24").unwrap();
        assert_eq!(net.to_string(), "192.168.1.0");
        assert_eq!(bcast.to_string(), "192.168.1.255");
        assert_eq!(hosts, 254);
        let info = ip_info("192.168.1.1").unwrap();
        assert_eq!(info.get_bool("private"), Some(true));
        assert_eq!(info.get("octets").unwrap().idx(0).unwrap().as_i64(), Some(192));
        assert!(ip_info("999.1.1.1").is_err());
    }

    #[test]
    fn robots_rules() {
        let r = parse_robots("User-agent: *\nDisallow: /private/\nAllow: /private/public\nCrawl-delay: 5\n\nUser-agent: BadBot\nDisallow: /\n\nSitemap: https://example.com/sitemap.xml\n");
        assert_eq!(r.sitemaps, vec!["https://example.com/sitemap.xml"]);
        assert!(robots_allowed(&r, "Googlebot", "/index.html"));
        assert!(!robots_allowed(&r, "Googlebot", "/private/secret"));
        assert!(robots_allowed(&r, "Googlebot", "/private/public/page"));
        assert!(!robots_allowed(&r, "BadBot/1.0", "/anything"));
        assert_eq!(r.groups[0].crawl_delay, Some(5.0));
        let r2 = parse_robots("User-agent: *\nDisallow: /*.pdf$\nDisallow: /tmp/*/data\n");
        assert!(!robots_allowed(&r2, "x", "/docs/file.pdf"));
        assert!(robots_allowed(&r2, "x", "/docs/file.pdf?v=2"));
        assert!(!robots_allowed(&r2, "x", "/tmp/a/b/data"));
        assert!(!robots_allowed(&r2, "x", "/tmp/a/b/data/x"));
        assert!(robots_allowed(&r2, "x", "/tmp/a/other/x"));
    }
}
