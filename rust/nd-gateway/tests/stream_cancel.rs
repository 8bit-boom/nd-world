//! A reader that goes away (Esc, the page closed) stops the answer at Studio too: the connection to Studio is closed instead of being read to the end.
mod common;
use axum::body::Body;
use bytes::Bytes;
use http_body_util::BodyExt;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn a_stopped_chat_closes_the_connection_to_studio() {
    let closed = Arc::new(AtomicBool::new(false));
    let c2 = closed.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let closed = c2.clone();
        async move {
            if !req.uri().path().ends_with("/chat/completions") {
                return axum::response::Response::builder().status(404).header("content-type", "application/json").body(Body::from("{}")).unwrap();
            }
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(1);
            tokio::spawn(async move {
                let chunk = format!("data: {}\n\n", serde_json::json!({"choices": [{"delta": {"content": "x"}}]}));
                for _ in 0..300 {
                    if tx.send(Ok(Bytes::from(chunk.clone()))).await.is_err() {
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }));
    let url = common::mock_studio(mock).await;
    let t = common::start("cancel.db").await;
    common::point_ai_at(&t, &url);

    let body = serde_json::json!({"messages": [{"role": "user", "content": "hi"}], "model": "qwen-test", "think": false, "system": ""});
    let req = axum::http::Request::builder().method("POST").uri("/api/ai/stream")
        .header("content-type", "application/json").header("cookie", &t.gm).body(Body::from(body.to_string())).unwrap();
    let resp = tower::ServiceExt::oneshot(t.app.clone(), req).await.unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    let mut body = resp.into_body();
    let first = tokio::time::timeout(Duration::from_secs(20), body.frame()).await.expect("a first frame arrives");
    assert!(first.is_some());
    drop(body);

    for _ in 0..100 {
        if closed.load(Ordering::SeqCst) { return; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Studio's connection was still open 10 s after the reader left");
}
