//! A Studio that starts an answer and then goes silent is given up after AI_STREAM_IDLE_SECONDS, with a message to the page.
mod common;
use axum::body::Body;
use bytes::Bytes;
use http_body_util::BodyExt;
use std::convert::Infallible;
use futures_util::StreamExt;
use std::time::Duration;

#[tokio::test]
async fn a_silent_studio_times_out() {
    std::env::set_var("AI_STREAM_IDLE_SECONDS", "30");
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| async move {
        if !req.uri().path().ends_with("/chat/completions") {
            return axum::response::Response::builder().status(404).header("content-type", "application/json").body(Body::from("{}")).unwrap();
        }
        let stream = futures_util::stream::once(async { Ok::<_, Infallible>(Bytes::from(": hello\n\n")) })
            .chain(futures_util::stream::pending::<Result<Bytes, Infallible>>());
        axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
    }));
    let url = common::mock_studio(mock).await;
    let t = common::start("idle.db").await;
    common::point_ai_at(&t, &url);

    let body = serde_json::json!({"messages": [{"role": "user", "content": "hi"}], "model": "qwen-test", "think": false, "system": ""});
    let req = axum::http::Request::builder().method("POST").uri("/api/ai/stream")
        .header("content-type", "application/json").header("cookie", &t.gm).body(Body::from(body.to_string())).unwrap();
    let resp = tower::ServiceExt::oneshot(t.app.clone(), req).await.unwrap();
    let bytes = tokio::time::timeout(Duration::from_secs(60), resp.into_body().collect()).await.expect("the stream ends within 60 s").unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("sent nothing for 30 s"), "{text}");
}
