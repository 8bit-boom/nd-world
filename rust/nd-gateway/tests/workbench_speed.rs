//! (LM-08) The speed meter: a turn reads `timings` and `usage` from the model server's last event, shows them with the answer's details, and after three
//! answers the time estimates use the measured speed. A server that sends neither shows nothing.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn router(strict: bool, timed: Arc<AtomicBool>, seen: Arc<Mutex<Vec<Value>>>) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (timed, seen) = (timed.clone(), seen.clone());
        async move {
            if !req.uri().path().ends_with("/chat/completions") {
                return axum::response::Response::builder().status(404).body(Body::from("{}")).unwrap();
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let refused = strict && body.get("stream_options").is_some();
            seen.lock().unwrap().push(body);
            if refused {
                // FastAPI's shape for a field it does not know
                let detail = json!({"detail": [{"loc": ["body", "stream_options"], "msg": "Extra inputs are not permitted"}]});
                return axum::response::Response::builder().status(422).body(Body::from(detail.to_string())).unwrap();
            }
            let mut events = vec![json!({"choices": [{"delta": {"content": "The Iron Guild rules it."}}]})];
            if timed.load(Ordering::SeqCst) {
                // llama.cpp's shape: `timings` on the last choice, `usage` in an event of its own
                events.push(json!({"choices": [{"delta": {}, "finish_reason": "stop"}], "timings": {"cache_n": 400, "prompt_n": 13000, "prompt_ms": 12000.0, "predicted_n": 640, "predicted_ms": 128000.0}}));
                events.push(json!({"choices": [], "usage": {"prompt_tokens": 13400, "completion_tokens": 640}}));
            }
            let data = events.iter().map(|e| format!("data: {e}\n\n")).collect::<String>() + "data: [DONE]\n\n";
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }))
}

#[tokio::test]
async fn a_turn_shows_what_it_cost_and_three_answers_move_the_estimates() {
    let (timed, seen): (Arc<AtomicBool>, Arc<Mutex<Vec<Value>>>) = Default::default();
    let url = common::mock_studio(router(false, timed.clone(), seen.clone())).await;
    let t = common::start("speed").await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let call = |method: &'static str, path: String, body: Option<Value>| {
        let t = &t;
        async move {
            let (status, _, text) = common::send(&t.app, method, &path, &t.gm, body, &[]).await;
            assert_eq!(status.as_u16(), 200, "{text}");
            serde_json::from_str::<Value>(&text).unwrap()
        }
    };
    let turn = || async {
        let body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": "GM.\n\n{{EVIDENCE}}"});
        let tid = call("POST", "/api/ai/projects/11/turns".into(), Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..300 {
            let v = call("GET", format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                assert_eq!(v["status"], "done", "{v}");
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never finished");
    };
    let estimate = || async { call("POST", "/api/ai/projects/11/length-estimate".into(), Some(json!({"words": 600}))).await["estimate"].clone() };

    // a server that says nothing: nothing shown
    let v = turn().await;
    assert!(v["message"].get("speed").is_none(), "{v}");
    assert_eq!(seen.lock().unwrap()[0]["stream_options"], json!({"include_usage": true}));
    let assumed = estimate().await;

    timed.store(true, Ordering::SeqCst);
    let v = turn().await;
    let line = "read 13.4k tokens (400 reused) in 12 s, wrote 640 at 5.0/s";
    assert_eq!(v["message"]["speed"], line, "{v}");
    let chat: String = db.query_row("SELECT messages_json FROM ai_project_chats ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
    assert!(chat.contains(line), "{chat}");
    turn().await;
    assert_eq!(estimate().await, assumed, "two answers are not enough");
    turn().await;
    let measured = estimate().await;
    assert!(measured["one_go_minutes"].as_f64().unwrap() > assumed["one_go_minutes"].as_f64().unwrap() * 3.0, "{assumed} {measured}");
    assert!(measured["assumption"].as_str().unwrap().contains("measured"), "{measured}");
}

#[tokio::test]
async fn a_server_that_refuses_stream_options_is_asked_again_without_it() {
    let (timed, seen): (Arc<AtomicBool>, Arc<Mutex<Vec<Value>>>) = Default::default();
    let url = common::mock_studio(router(true, timed, seen.clone())).await;
    let t = common::start("speed-strict").await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": "GM.\n\n{{EVIDENCE}}"});
    let (status, _, text) = common::send(&t.app, "POST", "/api/ai/projects/11/turns", &t.gm, Some(body), &[]).await;
    assert_eq!(status.as_u16(), 200, "{text}");
    let tid = serde_json::from_str::<Value>(&text).unwrap()["turn_id"].as_i64().unwrap();
    for _ in 0..300 {
        let (_, _, text) = common::send(&t.app, "GET", &format!("/api/ai/projects/11/turns/{tid}"), &t.gm, None, &[]).await;
        let v: Value = serde_json::from_str(&text).unwrap();
        if v["status"] != "running" {
            assert_eq!(v["status"], "done", "{v}");
            assert!(text.contains("The Iron Guild rules it."), "{text}");
            let seen = seen.lock().unwrap();
            assert!(seen.iter().any(|b| b.get("stream_options").is_none()), "{seen:?}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never finished");
}
