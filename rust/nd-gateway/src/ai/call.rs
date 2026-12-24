//! One model call that is read to the end (`generate_chat_format`, `chat_detail`), with a time limit (LM-10).
//!
//! Outside a job the request is sent as before: not streamed. Inside a Workbench job (`in_job`) it is streamed, so that Stop closes the connection while
//! the model is still writing, which stops the model server's work; the pieces are put back together into the same shape as a plain answer. A server
//! that answers a streamed request with plain JSON is read as that; one that refuses `stream` is asked again without it.
use super::{backend_request, client, Backend};
use http_body_util::BodyExt;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// "Does the job that asks still want the answer?"
pub(crate) type Wanted = Arc<dyn Fn() -> bool + Send + Sync>;

tokio::task_local! {
    static JOB: Wanted;
}

/// Run `work` as a job: its model calls can be stopped while they run, once `wanted` says false.
pub(crate) async fn in_job<F: std::future::Future>(wanted: Wanted, work: F) -> F::Output {
    JOB.scope(wanted, work).await
}

/// How often a running call asks whether it is still wanted
const POLL: Duration = Duration::from_millis(400);
/// The least a call may take before it is given up
const MIN_LIMIT_SECS: u64 = 300;
/// Speeds assumed until the model was measured (tokens a second): see tune.rs for the answer's
const ASSUMED_PROMPT_SPEED: f64 = 100.0;
const ASSUMED_ANSWER_SPEED: f64 = 25.0;
/// The length assumed for an answer that was sent no limit (thought and answer)
const ASSUMED_ANSWER_TOKENS: i64 = 8_192;

pub(crate) enum Failure {
    Connect(String),
    Read(String),
    /// the job was cancelled
    Stopped,
    /// no answer within the limit (seconds)
    TooLong(u64),
}

impl Failure {
    pub(crate) fn text(&self) -> String {
        match self {
            Failure::Connect(e) => format!("could not reach the model server: {e}"),
            Failure::Read(e) => format!("the model server's answer could not be read: {e}"),
            Failure::Stopped => "stopped: the job was cancelled".into(),
            Failure::TooLong(secs) => format!("the model gave no answer within {}, so the call was stopped. Check the model in Unsloth Studio, or ask for less.", duration_text(*secs)),
        }
    }
}

fn duration_text(secs: u64) -> String {
    if secs < 120 { format!("{secs} seconds") } else { format!("{} minutes", secs.div_ceil(60)) }
}

/// The longest a call may take: three times its estimate, at least five minutes. AI_CALL_LIMIT_SECONDS replaces it.
pub(crate) fn call_limit(set: Option<u64>, prompt_tokens: i64, answer_tokens: Option<i64>, speeds: (Option<f64>, Option<f64>)) -> Duration {
    if let Some(secs) = set.filter(|s| *s > 0) {
        return Duration::from_secs(secs);
    }
    let positive = |s: Option<f64>, d: f64| s.filter(|s| s.is_finite() && *s > 0.0).unwrap_or(d);
    let estimate = prompt_tokens.max(0) as f64 / positive(speeds.0, ASSUMED_PROMPT_SPEED) + answer_tokens.filter(|n| *n > 0).unwrap_or(ASSUMED_ANSWER_TOKENS) as f64 / positive(speeds.1, ASSUMED_ANSWER_SPEED);
    Duration::from_secs(((estimate * 3.0) as u64).max(MIN_LIMIT_SECS))
}

fn limit_of(model: &str, body: &Map<String, Value>) -> Duration {
    let set = std::env::var("AI_CALL_LIMIT_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok());
    let prompt = body.get("messages").and_then(Value::as_array).map_or(0, |m| super::prompt_estimate(m));
    call_limit(set, prompt, body.get("max_tokens").and_then(Value::as_i64), crate::speed::speeds(model))
}

/// Send one chat request and read its answer: the HTTP status and the body (JSON as a plain answer has it). `guard`: a streamed answer that repeats
/// itself is not read further.
pub(crate) async fn exchange(b: &Backend, model: &str, body: &Map<String, Value>, guard: bool) -> Result<(u16, Vec<u8>), Failure> {
    exchange_within(b, body, limit_of(model, body), JOB.try_with(Clone::clone).ok(), guard).await
}

async fn exchange_within(b: &Backend, body: &Map<String, Value>, limit: Duration, wanted: Option<Wanted>, guard: bool) -> Result<(u16, Vec<u8>), Failure> {
    if wanted.as_ref().is_some_and(|w| !w()) {
        return Err(Failure::Stopped);
    }
    let read = async {
        match &wanted {
            Some(_) => streamed(b, body.clone(), guard).await,
            None => plain(b, body).await,
        }
    };
    let cancelled = async {
        match &wanted {
            Some(w) => while w() { tokio::time::sleep(POLL).await },
            None => std::future::pending().await,
        }
    };
    // dropping the reading future closes the connection, so the model server stops
    tokio::select! {
        r = tokio::time::timeout(limit, read) => r.unwrap_or_else(|_| Err(Failure::TooLong(limit.as_secs()))),
        _ = cancelled => Err(Failure::Stopped),
    }
}

async fn send(b: &Backend, body: &Map<String, Value>) -> Result<hyper::Response<hyper::body::Incoming>, Failure> {
    let req = backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body.clone()))).ok_or_else(|| Failure::Connect("request".into()))?;
    client().request(req).await.map_err(|e| Failure::Connect(e.to_string()))
}

async fn plain(b: &Backend, body: &Map<String, Value>) -> Result<(u16, Vec<u8>), Failure> {
    let resp = send(b, body).await?;
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.map_err(|e| Failure::Read(e.to_string()))?.to_bytes();
    Ok((status, bytes.to_vec()))
}

#[derive(Default)]
struct Pieces {
    content: String,
    reasoning: String,
    finish: Option<String>,
    usage: Option<Value>,
    timings: Option<Value>,
    events: usize,
    done: bool,
}

async fn streamed(b: &Backend, mut body: Map<String, Value>, guard: bool) -> Result<(u16, Vec<u8>), Failure> {
    let original = body.clone();
    body.insert("stream".into(), json!(true));
    body.insert("stream_options".into(), json!({"include_usage": true}));
    let resp = loop {
        let resp = send(b, &body).await?;
        let status = resp.status().as_u16();
        if status < 400 {
            break resp;
        }
        let bytes = resp.into_body().collect().await.map_err(|e| Failure::Read(e.to_string()))?.to_bytes();
        let text = String::from_utf8_lossy(&bytes);
        if matches!(status, 400 | 422) && (text.contains("stream_options") || text.contains("include_usage")) && body.remove("stream_options").is_some() {
            continue;
        }
        // a server that will not stream this request: ask it the plain way
        if matches!(status, 400 | 422) && text.to_lowercase().contains("stream") {
            return plain(b, &original).await;
        }
        return Ok((status, bytes.to_vec()));
    };
    let status = resp.status().as_u16();
    let is_stream = resp.headers().get(hyper::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("event-stream"));
    let mut incoming = resp.into_body();
    if !is_stream {
        let bytes = incoming.collect().await.map_err(|e| Failure::Read(e.to_string()))?.to_bytes();
        return Ok((status, bytes.to_vec()));
    }
    let mut p = Pieces::default();
    let (mut pending, mut checked) = (Vec::<u8>::new(), 0usize);
    'read: while let Some(frame) = incoming.frame().await {
        let Ok(data) = frame.map_err(|e| Failure::Read(e.to_string()))?.into_data() else { continue };
        pending.extend_from_slice(&data);
        while let Some(nl) = pending.iter().position(|c| *c == b'\n') {
            let line: Vec<u8> = pending.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(payload) = line.trim_end_matches(['\n', '\r']).strip_prefix("data:").map(str::trim) else { continue };
            if payload == "[DONE]" {
                p.done = true;
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(payload) else { continue };
            if let Some(err) = ev.get("error").filter(|e| !e.is_null()) {
                let code = err.get("code").and_then(Value::as_i64).filter(|c| (400..=599).contains(c)).unwrap_or(500) as u16;
                let message = match err {
                    Value::String(s) => s.clone(),
                    other => other.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| other.to_string()),
                };
                return Ok((code, json!({"error": {"message": message}}).to_string().into_bytes()));
            }
            p.events += 1;
            for (slot, key) in [(&mut p.usage, "usage"), (&mut p.timings, "timings")] {
                if let Some(v) = ev.get(key).filter(|v| v.is_object()) {
                    *slot = Some(v.clone());
                }
            }
            for choice in ev.get("choices").and_then(Value::as_array).into_iter().flatten() {
                let delta = &choice["delta"];
                if let Some(t) = ["reasoning_content", "reasoning"].iter().find_map(|k| delta[*k].as_str()) {
                    p.reasoning.push_str(t);
                }
                if let Some(t) = delta["content"].as_str() {
                    p.content.push_str(t);
                }
                if let Some(r) = choice["finish_reason"].as_str().filter(|r| !r.is_empty()) {
                    p.finish = Some(r.to_string());
                }
            }
        }
        if guard && p.content.len() >= checked + 500 {
            checked = p.content.len();
            if crate::world_workbench::light::repeating_tail(&p.content).is_some() {
                p.finish = Some("repeating".into());
                break 'read;
            }
        }
    }
    if p.events == 0 {
        return plain(b, &original).await;
    }
    if p.finish.is_none() && !p.done {
        return Err(Failure::Read("the stream ended before the answer did".into()));
    }
    let mut data = json!({"choices": [{"message": {"content": p.content, "reasoning_content": p.reasoning}, "finish_reason": p.finish}]});
    if let Some(u) = p.usage {
        data["usage"] = u;
    }
    if let Some(t) = p.timings {
        data["timings"] = t;
    }
    Ok((status, data.to_string().into_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn backend(url: &str) -> Backend {
        Backend { scheme: "http", host: url.trim_start_matches("http://").into(), base_path: String::new(), key: "k".into(), model: "m".into(), options: Map::new(), per_model: Map::new(), thinking_effort: String::new(), context_tokens: 16384 }
    }

    fn body() -> Map<String, Value> {
        json!({"model": "m", "messages": [{"role": "user", "content": "x"}], "stream": false}).as_object().unwrap().clone()
    }

    async fn serve(router: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://127.0.0.1:{port}")
    }

    fn sse(events: &[Value], done: bool) -> axum::response::Response {
        let mut text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        if done {
            text.push_str("data: [DONE]\n\n");
        }
        axum::response::Response::builder().header("content-type", "text/event-stream").body(axum::body::Body::from(text)).unwrap()
    }

    fn read(r: Result<(u16, Vec<u8>), Failure>) -> (u16, Value) {
        let (status, bytes) = r.unwrap_or_else(|e| panic!("{}", e.text()));
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn the_limit_is_three_estimates_and_never_under_five_minutes() {
        assert_eq!(call_limit(None, 1_000, Some(500), (None, None)), Duration::from_secs(300));
        assert_eq!(call_limit(None, 10_000, Some(10_000), (None, None)), Duration::from_secs(1_500));
        assert_eq!(call_limit(None, 10_000, Some(10_000), (Some(1_000.0), Some(100.0))), Duration::from_secs(330));
        assert_eq!(call_limit(None, 0, None, (None, Some(10.0))), Duration::from_secs(2_457));
        assert_eq!(call_limit(Some(2), 10_000, Some(10_000), (None, None)), Duration::from_secs(2));
    }

    #[tokio::test]
    async fn a_server_that_never_answers_ends_with_a_message() {
        let url = serve(axum::Router::new().fallback(axum::routing::any(|| async { std::future::pending::<&str>().await }))).await;
        let Err(e) = exchange_within(&backend(&url), &body(), Duration::from_millis(200), None, false).await else { panic!("answered") };
        assert!(matches!(e, Failure::TooLong(0)) && e.text().contains("gave no answer within"), "{}", e.text());
    }

    #[tokio::test]
    async fn a_job_reads_a_stream_as_one_answer_and_outside_a_job_nothing_is_streamed() {
        let seen: Arc<Mutex<Vec<Value>>> = Default::default();
        let inner = seen.clone();
        let url = serve(axum::Router::new().fallback(axum::routing::any(move |b: axum::body::Bytes| {
            let seen = inner.clone();
            async move {
                let v: Value = serde_json::from_slice(&b).unwrap();
                seen.lock().unwrap().push(v.clone());
                if v["stream"] != json!(true) {
                    return axum::response::IntoResponse::into_response(axum::Json(json!({"choices": [{"message": {"content": "plain"}, "finish_reason": "stop"}]})));
                }
                sse(&[json!({"choices": [{"delta": {"reasoning_content": "hm "}}]}), json!({"choices": [{"delta": {"content": "Iron "}}]}), json!({"choices": [{"delta": {"content": "Guild"}, "finish_reason": "stop"}]}),
                    json!({"choices": [], "usage": {"prompt_tokens": 9}})], true)
            }
        }))).await;
        let (b, limit) = (backend(&url), Duration::from_secs(20));
        let (status, v) = read(exchange_within(&b, &body(), limit, None, false).await);
        assert_eq!((status, v["choices"][0]["message"]["content"].as_str()), (200, Some("plain")));
        let (_, v) = read(exchange_within(&b, &body(), limit, Some(Arc::new(|| true)), false).await);
        assert_eq!(v["choices"][0]["message"]["content"], "Iron Guild");
        assert_eq!((v["choices"][0]["message"]["reasoning_content"].as_str(), v["choices"][0]["finish_reason"].as_str(), v["usage"]["prompt_tokens"].as_i64()), (Some("hm "), Some("stop"), Some(9)));
        let seen = seen.lock().unwrap();
        assert_eq!((seen[0]["stream"].as_bool(), seen[0].get("stream_options"), seen[1]["stream"].as_bool()), (Some(false), None, Some(true)));
    }

    #[tokio::test]
    async fn a_server_that_refuses_or_ignores_streaming_still_answers() {
        // refuses `stream_options`, then `stream`
        let calls = Arc::new(AtomicUsize::new(0));
        let n = calls.clone();
        let url = serve(axum::Router::new().fallback(axum::routing::any(move |b: axum::body::Bytes| {
            n.fetch_add(1, Ordering::SeqCst);
            async move {
                let v: Value = serde_json::from_slice(&b).unwrap();
                let (status, v) = if v.get("stream_options").is_some() {
                    (400, json!({"error": {"message": "unknown field stream_options"}}))
                } else if v["stream"] == json!(true) {
                    (422, json!({"detail": "stream is not supported with response_format"}))
                } else {
                    (200, json!({"choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}]}))
                };
                (axum::http::StatusCode::from_u16(status).unwrap(), axum::Json(v))
            }
        }))).await;
        let (status, v) = read(exchange_within(&backend(&url), &body(), Duration::from_secs(20), Some(Arc::new(|| true)), false).await);
        assert_eq!((status, v["choices"][0]["message"]["content"].as_str(), calls.load(Ordering::SeqCst)), (200, Some("ok"), 3));
        // ignores it and sends plain JSON
        let url = serve(axum::Router::new().fallback(axum::routing::any(|| async { axum::Json(json!({"choices": [{"message": {"content": "json"}}]})) }))).await;
        let (_, v) = read(exchange_within(&backend(&url), &body(), Duration::from_secs(20), Some(Arc::new(|| true)), false).await);
        assert_eq!(v["choices"][0]["message"]["content"], "json");
    }

    #[tokio::test]
    async fn an_error_in_the_stream_and_a_stream_cut_short_are_failures() {
        let url = serve(axum::Router::new().fallback(axum::routing::any(|| async { sse(&[json!({"error": {"code": 500, "message": "out of memory"}})], false) }))).await;
        let (status, v) = read(exchange_within(&backend(&url), &body(), Duration::from_secs(20), Some(Arc::new(|| true)), false).await);
        assert_eq!((status, v["error"]["message"].as_str()), (500, Some("out of memory")));
        let url = serve(axum::Router::new().fallback(axum::routing::any(|| async { sse(&[json!({"choices": [{"delta": {"content": "half"}}]})], false) }))).await;
        let r = exchange_within(&backend(&url), &body(), Duration::from_secs(20), Some(Arc::new(|| true)), false).await;
        assert!(matches!(r, Err(Failure::Read(_))));
    }

    #[tokio::test]
    async fn stop_closes_the_connection_while_the_model_writes() {
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        let url = serve(axum::Router::new().fallback(axum::routing::any(move || {
            let flag = flag.clone();
            async move {
                let (tx, rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::convert::Infallible>>(1);
                tokio::spawn(async move {
                    while tx.send(Ok(bytes::Bytes::from("data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\n\n"))).await.is_ok() {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    flag.store(true, Ordering::SeqCst);
                });
                let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
                axum::response::Response::builder().header("content-type", "text/event-stream").body(axum::body::Body::from_stream(stream)).unwrap()
            }
        }))).await;
        let wanted = Arc::new(AtomicBool::new(true));
        let (w, stop) = (wanted.clone(), wanted.clone());
        tokio::spawn(async move { tokio::time::sleep(Duration::from_millis(300)).await; stop.store(false, Ordering::SeqCst); });
        let r = exchange_within(&backend(&url), &body(), Duration::from_secs(20), Some(Arc::new(move || w.load(Ordering::SeqCst))), false).await;
        assert!(matches!(r, Err(Failure::Stopped)));
        for _ in 0..100 {
            if closed.load(Ordering::SeqCst) { return; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the model server never saw the connection close");
    }
}
