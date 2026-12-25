//! The relay between the benchmark's application and Studio: every request is passed on as it is, and what the answers say about themselves is kept (requests
//! made and refused, `timings` / `usage`, characters of thinking). Streams pass through as they arrive.

use std::convert::Infallible;
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::http::{header, Request, Response, StatusCode};
use futures_util::StreamExt;
use http_body_util::{BodyExt, Full};
use serde_json::Value;

use crate::speed::CallSpeed;

/// What the chat requests of one case came to
#[derive(Clone, Debug, Default)]
pub(crate) struct Seen {
    pub requests: usize,
    pub refused: usize,
    pub prompt_tokens: i64,
    /// None until an answer says how much it reused
    pub reused_tokens: Option<i64>,
    pub answer_tokens: i64,
    pub thinking_chars: usize,
    read_tokens: i64,
    prompt_ms: f64,
    timed_answer_tokens: i64,
    answer_ms: f64,
    /// reused tokens of each request in order, where told
    pub reused_each: Vec<Option<i64>>,
}

impl Seen {
    pub fn prompt_speed(&self) -> Option<f64> {
        (self.prompt_ms > 0.0).then(|| self.read_tokens as f64 * 1000.0 / self.prompt_ms)
    }
    pub fn answer_speed(&self) -> Option<f64> {
        (self.answer_ms > 0.0).then(|| self.timed_answer_tokens as f64 * 1000.0 / self.answer_ms)
    }
    fn add(&mut self, speed: Option<CallSpeed>, thinking: usize) {
        self.thinking_chars += thinking;
        let Some(s) = speed else {
            self.reused_each.push(None);
            return;
        };
        self.prompt_tokens += s.prompt_tokens.unwrap_or(0);
        self.answer_tokens += s.answer_tokens.unwrap_or(0);
        if let Some(r) = s.reused_tokens {
            *self.reused_tokens.get_or_insert(0) += r;
        }
        self.reused_each.push(s.reused_tokens);
        if let (Some(n), Some(ms)) = (s.read_tokens.or(s.prompt_tokens), s.prompt_ms) {
            self.read_tokens += n;
            self.prompt_ms += ms;
        }
        if let (Some(n), Some(ms)) = (s.answer_tokens, s.answer_ms) {
            self.timed_answer_tokens += n;
            self.answer_ms += ms;
        }
    }
}

/// The thinking of one answer or stream event, in characters
fn thinking(v: &Value) -> usize {
    let choice = &v["choices"][0];
    [&choice["message"], &choice["delta"]].iter().filter_map(|m| m["reasoning_content"].as_str().or_else(|| m["reasoning"].as_str())).map(|t| t.chars().count()).sum()
}

pub(crate) struct Relay {
    pub url: String,
    seen: Arc<Mutex<Seen>>,
}

impl Relay {
    /// What has been seen so far, left in place
    pub fn peek(&self) -> Seen {
        self.seen.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// What was seen since the last take
    pub fn take(&self) -> Seen {
        self.seen.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default()
    }

    pub async fn start(target: &str) -> Result<Relay, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
        let url = format!("http://{}", listener.local_addr().map_err(|e| e.to_string())?);
        let seen: Arc<Mutex<Seen>> = Default::default();
        let (target, kept) = (target.trim_end_matches('/').to_string(), seen.clone());
        let app = axum::Router::new().fallback(axum::routing::any(move |req: Request<Body>| {
            let (target, seen) = (target.clone(), kept.clone());
            async move { pass(&target, seen, req).await.unwrap_or_else(|e| Response::builder().status(StatusCode::BAD_GATEWAY).body(Body::from(e)).unwrap_or_default()) }
        }));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Relay { url, seen })
    }
}

async fn pass(target: &str, seen: Arc<Mutex<Seen>>, req: Request<Body>) -> Result<Response<Body>, String> {
    let (parts, body) = req.into_parts();
    let chat = parts.uri.path().ends_with("/chat/completions");
    let body = axum::body::to_bytes(body, 64 << 20).await.map_err(|e| e.to_string())?;
    let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
    let mut out = hyper::Request::builder().method(parts.method).uri(format!("{target}{path}"));
    for (name, value) in &parts.headers {
        if ![header::HOST, header::CONTENT_LENGTH, header::CONNECTION, header::ACCEPT_ENCODING].contains(name) {
            out = out.header(name, value);
        }
    }
    let out = out.body(Full::new(body)).map_err(|e| e.to_string())?;
    let res = crate::net::client().request(out).await.map_err(|e| format!("Studio cannot be reached: {e}"))?;
    let (parts, body) = res.into_parts();
    let streamed = parts.headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/event-stream"));
    if chat {
        if let Ok(mut s) = seen.lock() {
            s.requests += 1;
            if parts.status.as_u16() >= 400 {
                s.refused += 1;
            }
        }
    }
    let mut back = Response::builder().status(parts.status);
    if let Some(t) = parts.headers.get(header::CONTENT_TYPE) {
        back = back.header(header::CONTENT_TYPE, t);
    }
    if !chat || parts.status.as_u16() >= 400 {
        let bytes = body.collect().await.map_err(|e| e.to_string())?.to_bytes();
        return back.body(Body::from(bytes)).map_err(|e| e.to_string());
    }
    if !streamed {
        let bytes = body.collect().await.map_err(|e| e.to_string())?.to_bytes();
        if let (Ok(v), Ok(mut s)) = (serde_json::from_slice::<Value>(&bytes), seen.lock()) {
            s.add(CallSpeed::from_response(&v), thinking(&v));
        }
        return back.body(Body::from(bytes)).map_err(|e| e.to_string());
    }
    // a stream: each event is read on its way through; what it said is added when the stream ends (or is dropped)
    struct Tally {
        seen: Arc<Mutex<Seen>>,
        line: Vec<u8>,
        speed: Option<CallSpeed>,
        thinking: usize,
    }
    impl Tally {
        fn read(&mut self, bytes: &[u8]) {
            for b in bytes {
                if *b != b'\n' {
                    self.line.push(*b);
                    continue;
                }
                if let Some(v) = std::str::from_utf8(&self.line).ok().and_then(|l| l.strip_prefix("data: ")).and_then(|d| serde_json::from_str::<Value>(d.trim()).ok()) {
                    self.thinking += thinking(&v);
                    if let Some(s) = CallSpeed::from_response(&v) {
                        match &mut self.speed {
                            Some(kept) => kept.merge(s),
                            None => self.speed = Some(s),
                        }
                    }
                }
                self.line.clear();
            }
        }
    }
    impl Drop for Tally {
        fn drop(&mut self) {
            if let Ok(mut s) = self.seen.lock() {
                s.add(self.speed.take(), self.thinking);
            }
        }
    }
    let mut tally = Tally { seen, line: vec![], speed: None, thinking: 0 };
    let stream = http_body_util::BodyStream::new(body).filter_map(move |frame| {
        let data: Option<Bytes> = frame.ok().and_then(|f| f.into_data().ok());
        if let Some(d) = &data {
            tally.read(d);
        }
        std::future::ready(data.map(Ok::<_, Infallible>))
    });
    back.body(Body::from_stream(stream)).map_err(|e| e.to_string())
}
