//! The ONE place the Workbench's Web feature (docs/WORKBENCH_WEB.md) sends a request. Every request and every redirect passes [`request`], which checks the
//! address against the policy, resolves the host, refuses private addresses, and connects only to the addresses it checked (no second lookup: DNS rebinding).
//!
//! Three kinds of destination:
//! * **pages** and **site APIs** — a host of an enabled allowed site, port 80 / 443 only, public addresses only;
//! * **search engines** — the fixed host of an engine the GM switched on (never used to read a page), public addresses only, no redirects;
//! * **SearXNG** — exactly the scheme, host and port of the address the GM typed, which may be on the home network; still never a link-local or
//!   cloud-metadata address, and no redirects.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use super::Policy;

/// What one page may be; a longer one is cut at this size and says so
pub(super) const MAX_PAGE_BYTES: usize = 3 << 20;
/// What a search API's answer may be
pub(super) const MAX_API_BYTES: usize = 2 << 20;
const MAX_REDIRECTS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const AGENT: &str = "nd-world-workbench/1.0 (self-hosted; reads pages on request)";

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Purpose {
    /// read a page: a host of an enabled allowed site
    Page,
    /// the search API of an allowed site: the same hosts
    SiteApi,
    /// a search engine with a fixed host (never used for reading)
    Engine(&'static str),
    /// the GM's own SearXNG, at exactly the address they typed
    Searxng,
}

/// A checked address: what will be asked for, and of whom
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub url: String,
    pub scheme: &'static str,
    pub host: String,
    pub port: u16,
}

#[derive(Debug)]
pub(crate) struct Response {
    pub url: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    /// the body was longer than the limit and only its start was read
    pub cut: bool,
}

/// `.test` names (RFC 6761: never real) can be given loopback addresses, so that tests run against local mock servers. Compiled into debug builds only:
/// the release image (Dockerfile builds `--release`) has no way to switch it on. Even in a debug build it applies to `*.test` names alone, and the address
/// it gives is checked like any other except that loopback is accepted.
#[cfg(debug_assertions)]
pub mod test_dns {
    use std::collections::{HashMap, VecDeque};
    use std::net::SocketAddr;
    use std::sync::Mutex;

    static MAP: Mutex<Option<HashMap<String, VecDeque<Vec<SocketAddr>>>>> = Mutex::new(None);

    /// Each call of the resolver takes the next answer of the list; the last one stays (so a test can change what a name resolves to)
    pub fn set(name: &str, answers: Vec<Vec<SocketAddr>>) {
        assert!(name.ends_with(".test"), "only .test names");
        MAP.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(name.to_string(), answers.into());
    }

    pub(super) fn has(name: &str) -> bool {
        name.ends_with(".test") && (MAP.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|m| m.contains_key(name)) || from_env(name).is_some())
    }

    /// `ND_WEB_TEST_DNS=a.test=127.0.0.1:4000,b.test=127.0.0.1:4001` (for the browser tests, which run the binary)
    fn from_env(name: &str) -> Option<Vec<SocketAddr>> {
        let list = std::env::var("ND_WEB_TEST_DNS").ok()?;
        let found: Vec<SocketAddr> = list.split(',').filter_map(|p| p.split_once('=')).filter(|(n, _)| *n == name).filter_map(|(_, a)| a.parse().ok()).collect();
        (!found.is_empty()).then_some(found)
    }

    pub(super) fn lookup(name: &str) -> Option<Vec<SocketAddr>> {
        if !name.ends_with(".test") {
            return None;
        }
        let mut guard = MAP.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(q) = guard.as_mut().and_then(|m| m.get_mut(name)) {
            return if q.len() > 1 { q.pop_front() } else { q.front().cloned() };
        }
        drop(guard);
        from_env(name)
    }
}

fn from_test_table(host: &str) -> Option<Vec<SocketAddr>> {
    #[cfg(debug_assertions)]
    {
        test_dns::lookup(host)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = host;
        None
    }
}

/// `http` for a test's mock name (debug builds), else `https`
pub(super) fn scheme_for(host: &str) -> &'static str {
    #[cfg(debug_assertions)]
    if test_dns::has(host) {
        return "http";
    }
    let _ = host;
    "https"
}

/// An address on the open internet: nothing loopback, private, link-local, shared, multicast, reserved, documentation or carrying such an IPv4 inside IPv6
pub(crate) fn public_address(ip: &IpAddr) -> bool {
    if !super::super::web::public_ip(ip) {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !((o[0] == 192 && o[1] == 0 && o[2] == 2) || (o[0] == 198 && o[1] == 51 && o[2] == 100) || (o[0] == 203 && o[1] == 0 && o[2] == 113) || (o[0] == 192 && o[1] == 88 && o[2] == 99))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            !(s[..6] == [0, 0, 0, 0, 0, 0] // IPv4-compatible (::a.b.c.d)
                || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 1) // NAT64 local use
                || (s[0] == 0x0100 && s[1..4] == [0, 0, 0]) // discard
                || (s[0] == 0x2001 && s[1] == 0) // Teredo
                || (s[0] & 0xFFC0) == 0xFEC0) // site-local
        }
    }
}

/// What SearXNG may be reached at: the home network or this machine, never link-local (cloud metadata) or nonsense
fn lan_address(ip: &IpAddr) -> bool {
    let v4 = |v: std::net::Ipv4Addr| !(v.is_link_local() || v.is_unspecified() || v.is_multicast() || v.is_broadcast() || v.octets()[0] == 0 || v.octets() == [100, 100, 100, 200]);
    match ip {
        IpAddr::V4(a) => v4(*a),
        IpAddr::V6(a) => {
            if let Some(m) = a.to_ipv4_mapped() {
                return v4(m);
            }
            let s = a.segments();
            !(a.is_unspecified() || a.is_multicast() || (s[0] & 0xFFC0) == 0xFE80 || s == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x254])
        }
    }
}

/// Spaces and other characters that are not allowed raw in an address are percent-encoded; anything that could be read two ways is refused
fn tidy(url: &str) -> Result<String, String> {
    let url = url.trim();
    let url = url.split('#').next().unwrap_or("");
    if url.len() > 2048 || url.chars().any(|c| c.is_control() || c == '\\') {
        return Err("That is not a web address".into());
    }
    let mut out = String::with_capacity(url.len());
    for c in url.chars() {
        if c.is_ascii() && !matches!(c, ' ' | '"' | '<' | '>' | '^' | '`' | '{' | '|' | '}') {
            out.push(c);
        } else {
            let mut b = [0u8; 4];
            for byte in c.encode_utf8(&mut b).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    Ok(out)
}

/// The address split and checked for the shape every destination must have. The same parsed value is what is sent.
fn parse(url: &str) -> Result<(hyper::Uri, Target), String> {
    let clean = tidy(url)?;
    let lower = clean.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("Only http:// and https:// addresses are allowed".into());
    }
    let uri: hyper::Uri = clean.parse().map_err(|_| "That is not a web address".to_string())?;
    let scheme = match uri.scheme_str() {
        Some("http") => "http",
        Some("https") => "https",
        _ => return Err("Only http:// and https:// addresses are allowed".into()),
    };
    let authority = uri.authority().ok_or("That is not a web address")?;
    if authority.as_str().contains('@') {
        return Err("An address with a user name in it is not allowed".into());
    }
    let mut host = authority.host().to_ascii_lowercase();
    if let Some(h) = host.strip_prefix('[') {
        host = h.strip_suffix(']').unwrap_or(h).to_string();
    }
    let host = host.trim_end_matches('.').to_string();
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':')) {
        return Err("That is not a web address".into());
    }
    // `host:` with something that is not a port number must not silently mean the default port
    let port = match authority.port_u16() {
        Some(p) => p,
        None if authority.as_str().ends_with(':') || authority.as_str().rsplit_once(':').is_some_and(|(_, p)| !p.contains(']') && !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) => return Err("That is not a web address".into()),
        None => if scheme == "https" { 443 } else { 80 },
    };
    Ok((uri, Target { url: clean, scheme, host, port }))
}

/// May this address be asked for at all? (No lookup yet.)
pub(crate) fn check(policy: &Policy, purpose: Purpose, url: &str) -> Result<Target, String> {
    Ok(checked(policy, purpose, url)?.1)
}

fn checked(policy: &Policy, purpose: Purpose, url: &str) -> Result<(hyper::Uri, Target), String> {
    if !policy.enabled {
        return Err("The Web feature is switched off".into());
    }
    let (uri, t) = parse(url)?;
    let default_port = t.port == if t.scheme == "https" { 443 } else { 80 };
    match purpose {
        Purpose::Page | Purpose::SiteApi => {
            if t.host.parse::<IpAddr>().is_ok() || !policy.allows_host(&t.host) {
                return Err(format!("{} is not on the list of allowed sites", t.host));
            }
            if !default_port {
                return Err("Only the standard web ports are used".into());
            }
        }
        Purpose::Engine(host) => {
            let test_host = format!("{}.engine.test", host.split('.').rev().nth(1).unwrap_or(""));
            let ok = (t.host == host && t.scheme == "https" && default_port) || (cfg!(debug_assertions) && t.host == test_host);
            if !ok {
                return Err("That is not the search engine's address".into());
            }
        }
        Purpose::Searxng => {
            let base = policy.searxng.as_deref().ok_or("SearXNG is not set up")?;
            let (_, b) = parse(base)?;
            let base_path = b.url.parse::<hyper::Uri>().ok().map(|u| u.path().trim_end_matches('/').to_string()).unwrap_or_default();
            if t.scheme != b.scheme || t.host != b.host || t.port != b.port || uri.path() != format!("{base_path}/search") {
                return Err("That is not the SearXNG address that was set".into());
            }
        }
    }
    Ok((uri, t))
}

/// The addresses to connect to: every one the name has must be acceptable, or nothing is sent
async fn resolve(t: &Target, lan: bool) -> Result<Vec<SocketAddr>, String> {
    let (addrs, test): (Vec<SocketAddr>, bool) = if let Some(a) = from_test_table(&t.host) {
        (a, true)
    } else {
        match t.host.parse::<IpAddr>() {
            Ok(ip) => (vec![SocketAddr::new(ip, t.port)], false),
            Err(_) => (tokio::net::lookup_host((t.host.as_str(), t.port)).await.map_err(|_| format!("{} did not resolve", t.host))?.collect(), false),
        }
    };
    if addrs.is_empty() {
        return Err(format!("{} did not resolve", t.host));
    }
    let fine = |a: &SocketAddr| {
        let ip = a.ip();
        if lan { lan_address(&ip) } else { public_address(&ip) || (test && ip.is_loopback()) }
    };
    if !addrs.iter().all(fine) {
        return Err(format!("{} points at an address inside a private network; it is not opened", t.host));
    }
    Ok(addrs)
}

/// What a call sends besides the address
#[derive(Default)]
pub(crate) struct Send<'a> {
    pub headers: Vec<(&'static str, String)>,
    /// a JSON body makes it a POST
    pub json: Option<&'a serde_json::Value>,
}

async fn one(uri: hyper::Uri, t: &Target, addrs: Vec<SocketAddr>, send: &Send<'_>, limit: usize) -> Result<(u16, Option<String>, String, Vec<u8>, bool), String> {
    use http_body_util::BodyExt;
    let body = send.json.map(|v| v.to_string()).unwrap_or_default();
    let mut req = hyper::Request::builder().method(if send.json.is_some() { "POST" } else { "GET" }).uri(uri).header("user-agent", AGENT).header("accept-encoding", "identity");
    for (k, v) in &send.headers {
        req = req.header(*k, v.as_str());
    }
    if send.json.is_some() {
        req = req.header("content-type", "application/json");
    }
    let req = req.body(http_body_util::Full::new(bytes::Bytes::from(body))).map_err(|_| "That is not a web address".to_string())?;
    let work = async {
        let resp = crate::net::pinned_client(addrs, TIMEOUT).request(req).await.map_err(|_| format!("Could not reach {}", t.host))?;
        let status = resp.status().as_u16();
        let text = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
        let location = text("location");
        let ctype = text("content-type").unwrap_or_default().to_lowercase();
        let encoding = text("content-encoding").unwrap_or_default().to_lowercase();
        let mut raw: Vec<u8> = Vec::new();
        let mut cut = false;
        if !(300..400).contains(&status) {
            let mut stream = resp.into_body();
            while let Some(frame) = stream.frame().await {
                let frame = frame.map_err(|_| format!("The connection to {} broke", t.host))?;
                if let Ok(data) = frame.into_data() {
                    let room = limit - raw.len();
                    if data.len() > room {
                        raw.extend_from_slice(&data[..room]);
                        cut = true;
                        break;
                    }
                    raw.extend_from_slice(&data);
                }
            }
        }
        // some servers compress although asked not to
        if encoding.contains("gzip") {
            use std::io::Read;
            let mut out = Vec::new();
            let got = flate2::read::GzDecoder::new(&raw[..]).take(limit as u64 + 1).read_to_end(&mut out);
            if got.is_err() && out.is_empty() {
                return Err(format!("{} answered with a page that could not be unpacked", t.host));
            }
            cut |= out.len() > limit || got.is_err();
            out.truncate(limit);
            raw = out;
        } else if !encoding.is_empty() && encoding != "identity" {
            return Err(format!("{} answered with a compression that is not read ({encoding})", t.host));
        }
        Ok((status, location, ctype, raw, cut))
    };
    tokio::time::timeout(TIMEOUT, work).await.map_err(|_| format!("{} took longer than 10 seconds", t.host))?
}

/// `Location` of a redirect, made absolute against the address it came from
fn join(base: &Target, location: &str) -> String {
    let l = location.trim();
    let lower = l.to_ascii_lowercase();
    // anything with a scheme of its own (file:, javascript:) is taken as it is, and refused by the check that follows
    let scheme = lower.split_once(':').map(|(s, _)| s).filter(|s| !s.is_empty() && s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    if scheme.is_some() {
        return l.to_string();
    }
    if let Some(rest) = l.strip_prefix("//") {
        return format!("{}://{rest}", base.scheme);
    }
    let port = if base.port == if base.scheme == "https" { 443 } else { 80 } { String::new() } else { format!(":{}", base.port) };
    let origin = format!("{}://{}{port}", base.scheme, base.host);
    if l.starts_with('/') {
        return format!("{origin}{l}");
    }
    let path = base.url.parse::<hyper::Uri>().ok().map(|u| u.path().to_string()).unwrap_or_default();
    let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
    format!("{origin}{}{l}", if dir.is_empty() { "/" } else { dir })
}

/// The request. Redirects are followed for pages and site APIs only, each address checked and resolved like the first.
pub(crate) async fn request(policy: &Policy, purpose: Purpose, url: &str, send: Send<'_>, limit: usize) -> Result<Response, String> {
    let mut at = url.to_string();
    for _ in 0..=MAX_REDIRECTS {
        let (uri, t) = checked(policy, purpose, &at)?;
        let addrs = resolve(&t, purpose == Purpose::Searxng).await?;
        let (status, location, content_type, body, cut) = one(uri, &t, addrs, &send, limit).await?;
        if (300..400).contains(&status) {
            if !matches!(purpose, Purpose::Page | Purpose::SiteApi) {
                return Err(format!("{} redirects, which is not followed here", t.host));
            }
            at = join(&t, &location.ok_or_else(|| format!("{} redirected to nowhere", t.host))?);
            continue;
        }
        return Ok(Response { url: t.url, status, content_type, body, cut });
    }
    Err("Too many redirects".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_inside_a_network_are_not_public() {
        for ip in ["127.0.0.1", "10.0.0.1", "172.31.255.1", "192.168.0.10", "169.254.169.254", "100.64.0.1", "0.1.2.3", "192.0.2.1", "198.51.100.4", "203.0.113.9", "224.0.0.251", "255.255.255.255",
                   "::1", "::", "fe80::1", "fec0::1", "fc00::1", "fd00:ec2::254", "::ffff:10.0.0.1", "::ffff:169.254.169.254", "::7f00:1", "64:ff9b::a00:1", "64:ff9b:1::1", "2002:7f00:1::1", "2001:0:1::1", "100::1", "ff02::1", "2001:db8::1"] {
            assert!(!public_address(&ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(public_address(&ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn searxng_may_be_at_home_but_never_at_a_metadata_address() {
        for ip in ["192.168.1.20", "10.0.0.2", "172.17.0.2", "127.0.0.1", "::1", "fd12::5"] {
            assert!(lan_address(&ip.parse().unwrap()), "{ip}");
        }
        for ip in ["169.254.169.254", "100.100.100.200", "fe80::1", "fd00:ec2::254", "0.0.0.0", "224.0.0.1", "::ffff:169.254.169.254"] {
            assert!(!lan_address(&ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn odd_addresses_are_refused_and_redirect_targets_are_joined() {
        for bad in ["ftp://a.example/", "file:///etc/passwd", "http://user@a.example/", "http://a.example:99999/", "http://a.example\\@b.example/", "//a.example/x", "javascript:alert(1)", "http://a.exa\nmple/"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let t = parse("https://A.Example./wiki/Заметка#part").unwrap().1;
        assert_eq!((t.host.as_str(), t.port), ("a.example", 443));
        assert!(t.url.contains("/wiki/%D0%97") && !t.url.contains('#'), "{}", t.url);
        assert_eq!(join(&t, "/x"), "https://a.example/x");
        assert_eq!(join(&t, "y"), "https://a.example/wiki/y");
        assert_eq!(join(&t, "//b.example/z"), "https://b.example/z");
        assert_eq!(join(&t, "http://10.0.0.1/"), "http://10.0.0.1/");
        assert_eq!(join(&t, "file:///etc/passwd"), "file:///etc/passwd");
    }
}
