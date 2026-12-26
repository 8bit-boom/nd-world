//! Compressed answers for slow links: JSON, text, CSS, JavaScript, XML and SVG of a known size go out as brotli or gzip when the browser takes it.
//! Streams (events, line-by-line answers, files being read as they go), ranges, downloads, answers with a validator and routes that hand out secrets are
//! left as they are: a secret compressed beside text somebody else chose can be worked out from the size of the answer (BREACH).

use std::io::Write;

use axum::body::{Body, HttpBody};
use axum::http::{header, HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use axum::middleware::Next;

/// Smaller answers gain nothing; larger ones would be held in memory twice.
const FROM: u64 = 1024;
const TO: u64 = 8 * 1024 * 1024;
/// From this size the work goes to a thread of its own.
const OFF_THREAD: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    Brotli,
    Gzip,
}

impl Encoding {
    fn name(self) -> &'static str {
        match self {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gzip",
        }
    }
}

/// Whether `Accept-Encoding` takes `name` (`q=0` refuses it).
pub fn accepts(headers: &HeaderMap, name: &str) -> bool {
    headers.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(',')).any(|part| {
        let mut bits = part.split(';').map(str::trim);
        let named = bits.next().is_some_and(|n| n.eq_ignore_ascii_case(name));
        let refused = bits.filter_map(|p| p.strip_prefix("q=").or_else(|| p.strip_prefix("Q="))).any(|q| q.trim().parse::<f32>().is_ok_and(|q| q <= 0.0));
        named && !refused
    })
}

pub fn gzip(body: &[u8]) -> Option<Vec<u8>> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    enc.write_all(body).ok()?;
    enc.finish().ok()
}

fn brotli(body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
        enc.write_all(body).ok()?;
        enc.flush().ok()?;
    }
    Some(out)
}

/// Routes whose answers can hold a password, token, key, passphrase, invite code or account detail.
fn holds_secrets(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    ["backup", "account", "login", "auth", "token", "key", "setting", "secret", "password", "passphrase", "invite", "share", "join", "member", "user", "register"]
        .iter()
        .any(|w| path.contains(w))
}

fn text_type(headers: &HeaderMap) -> bool {
    let Some(value) = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) else { return false };
    let kind = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    matches!(kind.as_str(), "application/json" | "application/manifest+json" | "text/plain" | "text/css" | "text/javascript" | "application/javascript" | "text/xml" | "application/xml" | "image/svg+xml")
}

/// Whether this answer is one to compress, apart from its size.
fn eligible(method: &Method, path: &str, status: StatusCode, headers: &HeaderMap) -> bool {
    let says = |name: header::HeaderName, word: &str| headers.get_all(name).iter().filter_map(|v| v.to_str().ok()).any(|v| v.to_ascii_lowercase().contains(word));
    (method == Method::GET || method == Method::POST)
        && status == StatusCode::OK
        && !headers.contains_key(header::CONTENT_ENCODING)
        && !headers.contains_key(header::CONTENT_RANGE)
        && !headers.contains_key(header::ETAG)
        && !says(header::CACHE_CONTROL, "no-transform")
        && !says(header::CONTENT_DISPOSITION, "attachment")
        && text_type(headers)
        && !holds_secrets(path)
}

pub async fn layer(req: Request<Body>, next: Next) -> Response<Body> {
    let (method, path) = (req.method().clone(), req.uri().path().to_string());
    let encoding = [Encoding::Brotli, Encoding::Gzip].into_iter().find(|e| accepts(req.headers(), e.name()));
    let response = next.run(req).await;
    // only a body whose size is known beforehand: a stream is never held back
    let size = response.body().size_hint().exact();
    if !eligible(&method, &path, response.status(), response.headers()) || !size.is_some_and(|n| (FROM..=TO).contains(&n)) {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    if !parts.headers.get_all(header::VARY).iter().filter_map(|v| v.to_str().ok()).any(|v| v.to_ascii_lowercase().contains("accept-encoding")) {
        parts.headers.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
    let Some(encoding) = encoding else { return Response::from_parts(parts, body) };
    let Ok(plain) = axum::body::to_bytes(body, TO as usize).await else {
        parts.status = StatusCode::INTERNAL_SERVER_ERROR;
        parts.headers.remove(header::CONTENT_LENGTH);
        return Response::from_parts(parts, Body::empty());
    };
    let pack = move |bytes: &[u8]| match encoding {
        Encoding::Brotli => brotli(bytes),
        Encoding::Gzip => gzip(bytes),
    };
    let packed = if plain.len() > OFF_THREAD {
        let copy = plain.clone();
        tokio::task::spawn_blocking(move || pack(&copy)).await.ok().flatten()
    } else {
        pack(&plain)
    };
    match packed.filter(|p| p.len() < plain.len()) {
        Some(packed) => {
            parts.headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static(encoding.name()));
            parts.headers.insert(header::CONTENT_LENGTH, HeaderValue::from(packed.len()));
            Response::from_parts(parts, Body::from(packed))
        }
        None => Response::from_parts(parts, Body::from(plain)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use std::io::Read;
    use tower::ServiceExt;

    fn text() -> String {
        "{\"name\":\"Alva of the harbour\"},".repeat(4000)
    }

    fn app() -> axum::Router {
        let json = |extra: &'static [(&'static str, &'static str)]| {
            get(move || async move {
                let mut r = Response::builder().header("content-type", "application/json; charset=utf-8");
                for (k, v) in extra {
                    r = r.header(*k, *v);
                }
                r.body(Body::from(text())).unwrap()
            })
            .post(move || async move { Response::builder().header("content-type", "application/json").body(Body::from(text())).unwrap() })
        };
        let typed = |kind: &'static str| get(move || async move { Response::builder().header("content-type", kind).body(Body::from(text())).unwrap() });
        axum::Router::new()
            .route("/api/things", json(&[("vary", "Cookie")]))
            .route("/api/tokens", json(&[]))
            .route("/api/backups/auto", json(&[]))
            .route("/api/worlds/1/members", json(&[]))
            .route("/settings/x", json(&[]))
            .route("/etag", json(&[("etag", "\"a\"")]))
            .route("/fixed", json(&[("cache-control", "private, no-transform")]))
            .route("/download", json(&[("content-disposition", "attachment; filename=a.json")]))
            .route("/range", json(&[("content-range", "bytes 0-1/2")]))
            .route("/events", typed("text/event-stream"))
            .route("/lines", typed("application/x-ndjson"))
            .route("/video", typed("video/mp4"))
            .route("/small", get(|| async { ([("content-type", "application/json")], "{}") }))
            .route("/partial", get(|| async { (StatusCode::PARTIAL_CONTENT, [("content-type", "text/plain")], text()) }))
            // a stream of unknown length that never ends: its first part must arrive
            .route(
                "/stream",
                get(|| async {
                    let parts = futures_util::StreamExt::chain(futures_util::stream::iter([Ok::<_, std::io::Error>(text())]), futures_util::stream::pending());
                    Response::builder().header("content-type", "text/plain").body(Body::from_stream(parts)).unwrap()
                }),
            )
            .layer(axum::middleware::from_fn(layer))
    }

    async fn ask(method: &str, path: &str, accept: &str) -> Response<Body> {
        let mut req = Request::builder().method(method).uri(path);
        if !accept.is_empty() {
            req = req.header("accept-encoding", accept);
        }
        app().oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
    }

    async fn bytes(r: Response<Body>) -> Vec<u8> {
        axum::body::to_bytes(r.into_body(), 10_000_000).await.unwrap().to_vec()
    }

    #[tokio::test]
    async fn what_is_compressed_decodes_to_the_same() {
        for (accept, name) in [("gzip, deflate, br", "br"), ("gzip", "gzip"), ("br;q=0, gzip;q=0.5", "gzip")] {
            for method in ["GET", "POST"] {
                let r = ask(method, "/api/things", accept).await;
                assert_eq!(r.headers()["content-encoding"], name, "{accept}");
                let length: usize = r.headers()["content-length"].to_str().unwrap().parse().unwrap();
                let vary: Vec<_> = r.headers().get_all("vary").iter().map(|v| v.to_str().unwrap().to_string()).collect();
                if method == "GET" {
                    assert_eq!(vary, ["Cookie", "Accept-Encoding"]);
                }
                let packed = bytes(r).await;
                assert_eq!(packed.len(), length);
                assert!(packed.len() * 5 < text().len());
                let mut out = String::new();
                if name == "br" {
                    brotli::Decompressor::new(&packed[..], 4096).read_to_string(&mut out).unwrap();
                } else {
                    flate2::read::GzDecoder::new(&packed[..]).read_to_string(&mut out).unwrap();
                }
                assert_eq!(out, text());
            }
        }
    }

    #[tokio::test]
    async fn everything_else_is_left_as_it_is() {
        for accept in ["", "identity", "br;q=0, gzip;q=0"] {
            let r = ask("GET", "/api/things", accept).await;
            assert!(!r.headers().contains_key("content-encoding"), "{accept}");
            assert_eq!(bytes(r).await, text().into_bytes());
        }
        for path in ["/api/tokens", "/api/backups/auto", "/api/worlds/1/members", "/settings/x", "/etag", "/fixed", "/download", "/range", "/events", "/lines", "/video", "/small", "/partial"] {
            let r = ask("GET", path, "br, gzip").await;
            assert!(!r.headers().contains_key("content-encoding"), "{path}");
        }
        assert!(!ask("HEAD", "/api/things", "br").await.headers().contains_key("content-encoding"));
    }

    #[tokio::test]
    async fn a_stream_is_not_held_back() {
        use futures_util::StreamExt;
        let r = tokio::time::timeout(std::time::Duration::from_secs(5), ask("GET", "/stream", "br")).await.unwrap();
        assert!(!r.headers().contains_key("content-encoding"));
        let mut parts = r.into_body().into_data_stream();
        let first = tokio::time::timeout(std::time::Duration::from_secs(5), parts.next()).await.unwrap().unwrap().unwrap();
        assert_eq!(first, text().as_bytes());
    }
}
