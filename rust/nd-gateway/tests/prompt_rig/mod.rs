//! The rig of the workbench_prompt*.rs tests: a mock Studio and a world of 80 entities of about 3,800 characters.
#![allow(dead_code)]
use crate::common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Seen = Arc<Mutex<Vec<Value>>>;

pub const SOURCE_START: &str = "=== SOURCE MATERIAL";
pub const SOURCE_END: &str = "=== END OF SOURCE MATERIAL ===";
pub const HIDDEN: &str = "keep hidden information out of it";

pub struct Rig {
    pub t: common::TestApp,
    pub seen: Seen,
}

/// `window`: what Studio says it runs with. `timings`: the speed it reports with every answer.
pub async fn rig(name: &str, window: i64, timings: Option<Value>) -> Rig {
    let seen: Seen = Default::default();
    let inner = seen.clone();
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (seen, timings) = (inner.clone(), timings.clone());
        async move {
            let reply = |status: u16, kind: &str, body: String| axum::response::Response::builder().status(status).header("content-type", kind).body(Body::from(body)).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                return reply(200, "application/json", json!({"active_model": "qwen-test", "context_length": window}).to_string());
            }
            if !path.ends_with("/chat/completions") {
                return reply(404, "application/json", "{}".into());
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            let condensing = body["messages"][0]["content"].as_str().is_some_and(|s| s.contains("You condense ONE PART"));
            let stream = body["stream"].as_bool() == Some(true);
            seen.lock().unwrap().push(body);
            let text = if condensing { "- The Iron Guild holds the gate." } else { "Fine." };
            if !stream {
                return reply(200, "application/json", json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}).to_string());
            }
            let mut last = json!({"choices": [{"delta": {"content": text}}]});
            if let Some(t) = timings {
                last["timings"] = t;
            }
            let data = format!("data: {last}\n\ndata: [DONE]\n\n");
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }));
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    for i in 0..80 {
        let body = format!("The north gate of harbour {i} is held by the Iron Guild, which taxes every caravan. ").repeat(45);
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'organization', ?2, 'A power of the harbour', ?3, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')",
            rusqlite::params![900 + i, format!("Harbour Company {i}"), body]).unwrap();
    }
    Rig { t, seen }
}

impl Rig {
    pub async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// One finished turn: the requests it made, and the turn as the page reads it
    pub async fn turn(&self, extra: Value) -> (Vec<Value>, Value) {
        self.seen.lock().unwrap().clear();
        let template = format!("You answer for the GM. Everything here is GM-side material: {HIDDEN}.\n\nEVIDENCE for the latest question:\n{{{{EVIDENCE}}}}");
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 32768, "ask_mode": "never", "system_template": template});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..600 {
            let v = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                assert_eq!(v["status"], "done", "{v}");
                return (self.seen.lock().unwrap().clone(), v);
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }
}

pub fn last_message(sent: &Value) -> &str {
    sent["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()
}

/// The passages of a request: what is between the marks of the last message
pub fn material(sent: &Value) -> &str {
    let last = last_message(sent);
    let from = last.find(SOURCE_START).expect("source material");
    &last[from..last.find(SOURCE_END).expect("its end")]
}

pub fn passages(sent: &Value) -> usize {
    material(sent).matches("\n[S").count()
}

