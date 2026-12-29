//! Web evidence sources: the page's text, fetched when the GM adds or refreshes the source.
//!
//! The fetch is the only place the Workbench reaches the open internet, so it is conservative: http(s) only; the host must resolve to public addresses only
//! (no loopback, private, link-local, unique-local, multicast or unspecified address, and no `localhost`); redirects are not followed (a redirect could point
//! inside the network); only text-like content types; at most 1 MB read; 10 seconds. A result (or failure) is remembered for a minute so that adding a source
//! (card text + full text) fetches the page once.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub(super) struct Page {
    pub title: String,
    pub text: String,
}

const MAX_BYTES: usize = 1 << 20;

/// An address a server in someone else's network would be reached at: nothing loopback, private, link-local, shared, multicast or unspecified.
pub(super) fn public_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback() || v4.is_private() || v4.is_link_local() || v4.is_unspecified() || v4.is_multicast() || v4.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64) // 100.64/10 shared address space
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0/24
                || (o[0] == 198 && (o[1] & 0xFE) == 18) // 198.18/15 benchmarking
                || o[0] >= 240)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(&IpAddr::V4(v4));
            }
            let s = v6.segments();
            // NAT64 (64:ff9b::/96) and 6to4 (2002::/16) carry an IPv4 address: it is the one that must be public
            if s[0] == 0x0064 && s[1] == 0xff9b {
                return public_ip(&IpAddr::V4(std::net::Ipv4Addr::new((s[6] >> 8) as u8, s[6] as u8, (s[7] >> 8) as u8, s[7] as u8)));
            }
            if s[0] == 0x2002 {
                return public_ip(&IpAddr::V4(std::net::Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8)));
            }
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast()
                || (s[0] & 0xFE00) == 0xFC00 // unique local
                || (s[0] & 0xFFC0) == 0xFE80 // link-local
                || (s[0] == 0x2001 && s[1] == 0x0DB8)) // documentation
        }
    }
}

/// `scheme://host[:port]/...` split into (scheme, host, port); None for anything but http(s) with a host (userinfo is refused).
fn split_url(url: &str) -> Option<(&str, String, u16)> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") { ("https", r) } else if let Some(r) = url.strip_prefix("http://") { ("http", r) } else { return None };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') || authority.contains(' ') {
        return None;
    }
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']')?;
        (stripped[..end].to_string(), stripped[end + 1..].strip_prefix(':').and_then(|p| p.parse().ok()))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.parse().ok()?)),
            None => (authority.to_string(), None),
        }
    };
    Some((scheme, host.to_lowercase(), port.unwrap_or(if scheme == "https" { 443 } else { 80 })))
}

/// The text of an HTML page (script/style/comments removed, tags dropped, common entities decoded, whitespace folded) and its `<title>`.
pub(super) fn html_to_text(html: &str) -> (String, String) {
    let lower = html.to_ascii_lowercase();
    let title = lower.find("<title").and_then(|a| {
        let start = lower[a..].find('>')? + a + 1;
        let end = lower[start..].find("</title")? + start;
        Some(decode(&html[start..end]))
    }).unwrap_or_default();
    let mut out = String::with_capacity(html.len() / 2);
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            let skip_to = if rest.starts_with("<!--") {
                rest.find("-->").map(|e| i + e + 3)
            } else if rest.starts_with("<script") {
                rest.find("</script").and_then(|e| rest[e..].find('>').map(|g| i + e + g + 1))
            } else if rest.starts_with("<style") {
                rest.find("</style").and_then(|e| rest[e..].find('>').map(|g| i + e + g + 1))
            } else {
                rest.find('>').map(|e| i + e + 1)
            };
            // block-level tags separate words
            out.push(' ');
            match skip_to {
                Some(n) => i = n,
                None => break,
            }
        } else {
            let next = html[i..].find('<').map_or(html.len(), |n| i + n);
            out.push_str(&html[i..next]);
            i = next;
        }
    }
    (title.trim().to_string(), decode(&out).split_whitespace().collect::<Vec<_>>().join(" "))
}

fn decode(s: &str) -> String {
    s.replace("&nbsp;", " ").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&apos;", "'")
}

/// Fetch one page. `allow_private` is for the tests' local mock server only; production code always passes false.
pub(super) async fn fetch_page(url: &str, allow_private: bool) -> Result<Page, String> {
    let (scheme, host, port) = split_url(url.trim()).ok_or("Only http:// and https:// addresses are allowed")?;
    let mut pinned: Option<Vec<std::net::SocketAddr>> = None;
    if !allow_private {
        if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || host.ends_with(".internal") {
            return Err("That address is not a public web page".into());
        }
        let addrs: Vec<IpAddr> = match host.parse::<IpAddr>() {
            Ok(ip) => vec![ip],
            Err(_) => tokio::net::lookup_host((host.as_str(), port)).await.map_err(|_| "The host name did not resolve".to_string())?.map(|a| a.ip()).collect(),
        };
        if addrs.is_empty() || addrs.iter().any(|ip| !public_ip(ip)) {
            return Err("That address is not a public web page".into());
        }
        // the request connects to exactly these addresses: a second lookup could answer a private one (DNS rebinding)
        pinned = Some(addrs.iter().map(|ip| std::net::SocketAddr::new(*ip, port)).collect());
    }
    let _ = scheme;
    let work = async {
        let uri: hyper::Uri = url.trim().parse().map_err(|_| "Not a valid address".to_string())?;
        let req = hyper::Request::builder().method("GET").uri(uri).header("user-agent", "nd-world-workbench/1").header("accept", "text/html,text/plain,application/json;q=0.8")
            .body(http_body_util::Full::new(bytes::Bytes::new())).map_err(|_| "Not a valid address".to_string())?;
        let resp = match pinned {
            Some(addrs) => crate::net::pinned_client(addrs, std::time::Duration::from_secs(10)).request(req).await,
            None => crate::net::client().request(req).await,
        }.map_err(|e| format!("Could not reach the page: {e}"))?;
        let status = resp.status().as_u16();
        if (300..400).contains(&status) {
            return Err(format!("The page redirects (HTTP {status}); add its final address instead"));
        }
        if status != 200 {
            return Err(format!("The page answered HTTP {status}"));
        }
        let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
        let texty = ctype.is_empty() || ctype.starts_with("text/") || ctype.contains("json") || ctype.contains("xml");
        if !texty {
            return Err(format!("Not a text page ({})", ctype.split(';').next().unwrap_or("")));
        }
        use http_body_util::BodyExt;
        let body = http_body_util::Limited::new(resp.into_body(), MAX_BYTES).collect().await.map_err(|_| "The page is larger than 1 MB".to_string())?.to_bytes();
        let raw = String::from_utf8_lossy(&body).to_string();
        let (title, text) = if ctype.contains("html") || raw.trim_start().to_lowercase().starts_with("<!doctype html") || raw.trim_start().starts_with("<html") {
            html_to_text(&raw)
        } else {
            (String::new(), raw.split_whitespace().collect::<Vec<_>>().join(" "))
        };
        if text.is_empty() {
            return Err("The page has no text".into());
        }
        Ok(Page { title, text })
    };
    tokio::time::timeout(Duration::from_secs(10), work).await.map_err(|_| "The page took longer than 10 seconds".to_string())?
}

static CACHE: Mutex<Option<HashMap<String, (Instant, Result<Page, String>)>>> = Mutex::new(None);

/// `fetch_page` from a blocking thread, remembered for a minute. Err("…") when there is no async runtime (the schedule thread) so that a refresh there keeps
/// the text it already has.
pub(super) fn fetch_cached(url: &str) -> Result<Page, String> {
    if let Ok(g) = CACHE.lock() {
        if let Some((at, r)) = g.as_ref().and_then(|m| m.get(url)) {
            if at.elapsed() < Duration::from_secs(60) {
                return r.clone();
            }
        }
    }
    let handle = tokio::runtime::Handle::try_current().map_err(|_| "No network access from here".to_string())?;
    let result = handle.block_on(fetch_page(url, false));
    if let Ok(mut g) = CACHE.lock() {
        let m = g.get_or_insert_with(HashMap::new);
        if m.len() > 64 {
            m.clear();
        }
        m.insert(url.to_string(), (Instant::now(), result.clone()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_whose_lower_case_is_longer_do_not_move_the_tags() {
        let (title, text) = html_to_text("<html><head><title>İİİİ Atlas</title></head><body><p>İİİİİİ</p><script>x()</script><p>Дом</p></body></html>");
        assert_eq!(title, "İİİİ Atlas");
        assert!(text.contains("Дом") && !text.contains("x()"), "{text}");
    }

    #[test]
    fn only_public_addresses_pass() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.1", "169.254.169.254", "0.0.0.0", "100.64.0.1", "224.0.0.1", "::1", "fe80::1", "fd00::1", "::ffff:127.0.0.1", "::"] {
            assert!(!public_ip(&ip.parse().unwrap()), "{ip} must be refused");
        }
        for ip in ["8.8.8.8", "93.184.216.34", "2606:4700:4700::1111"] {
            assert!(public_ip(&ip.parse().unwrap()), "{ip} is public");
        }
    }

    #[test]
    fn urls_are_split_and_odd_ones_refused() {
        assert_eq!(split_url("https://Example.com/a?b").unwrap(), ("https", "example.com".to_string(), 443));
        assert_eq!(split_url("http://example.com:8080/").unwrap().2, 8080);
        assert_eq!(split_url("http://[::1]:9000/x").unwrap(), ("http", "::1".to_string(), 9000));
        for bad in ["ftp://example.com/", "file:///etc/passwd", "http://user:pw@example.com/", "http:///x", "javascript:alert(1)", "example.com"] {
            assert!(split_url(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn html_becomes_text() {
        let (title, text) = html_to_text("<html><head><title>The Vault &amp; more</title><style>p{color:red}</style><script>var x='<b>';</script></head><body><!-- hidden --><h1>Heading</h1><p>First&nbsp;line.</p><p>Second line.</p></body></html>");
        assert_eq!(title, "The Vault & more");
        assert_eq!(text, "The Vault & more Heading First line. Second line.");
    }

    #[tokio::test]
    async fn private_and_odd_targets_are_refused_before_any_request() {
        for url in ["http://127.0.0.1:1/", "http://localhost/", "http://169.254.169.254/latest/meta-data", "http://[::1]/", "http://10.0.0.5/", "ftp://example.com/", "http://intranet.local/"] {
            let e = fetch_page(url, false).await.unwrap_err();
            assert!(e.contains("not a public web page") || e.contains("Only http"), "{url}: {e}");
        }
    }

    #[tokio::test]
    async fn a_page_is_fetched_and_a_redirect_is_not_followed() {
        let app = axum::Router::new()
            .route("/page", axum::routing::get(|| async { ([("content-type", "text/html; charset=utf-8")], "<title>Lore</title><body><p>The Iron Guild was founded in 1204.</p></body>") }))
            .route("/go", axum::routing::get(|| async { (axum::http::StatusCode::FOUND, [("location", "http://169.254.169.254/")], "") }))
            .route("/img", axum::routing::get(|| async { ([("content-type", "image/png")], "x") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let ok = fetch_page(&format!("http://127.0.0.1:{port}/page"), true).await.unwrap();
        assert_eq!(ok.title, "Lore");
        assert!(ok.text.contains("founded in 1204"));
        let e = fetch_page(&format!("http://127.0.0.1:{port}/go"), true).await.unwrap_err();
        assert!(e.contains("redirects"), "{e}");
        let e = fetch_page(&format!("http://127.0.0.1:{port}/img"), true).await.unwrap_err();
        assert!(e.contains("Not a text page"), "{e}");
    }
}

#[cfg(test)]
mod rebinding_tests {
    use super::public_ip;

    fn ip(s: &str) -> std::net::IpAddr { s.parse().unwrap() }

    #[test]
    fn nat64_and_6to4_follow_the_embedded_ipv4_address() {
        assert!(!public_ip(&ip("64:ff9b::7f00:1")));
        assert!(!public_ip(&ip("64:ff9b::a00:1")));
        assert!(!public_ip(&ip("2002:c0a8:0101::1")));
        assert!(public_ip(&ip("64:ff9b::808:808")));
        assert!(public_ip(&ip("2606:4700::1111")));
    }
}
