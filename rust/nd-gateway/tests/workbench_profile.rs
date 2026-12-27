//! The profile follows the model Studio really has loaded, not the name in Settings, and a project may choose one by hand; the requests obey both.

mod common;

use axum::body::Body;
use axum::routing::any;
use axum::Router;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The name in Settings. Each rig has its own: what Studio holds is remembered per asked name for the whole process, and the tests run side by side
const SET: &str = "unsloth/Inkling-2-Mini-GGUF";

struct Rig {
    t: common::TestApp,
    seen: Arc<Mutex<Vec<Value>>>,
}

/// A Studio that has `loaded` loaded and lists it, while Settings names `SET`
async fn rig(name: &str, set: &str, loaded: &'static str) -> Rig {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
    let log = seen.clone();
    let studio = Router::new().fallback(any(move |req: axum::http::Request<Body>| {
        let log = log.clone();
        async move {
            let path = req.uri().path().to_string();
            let json_reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path.ends_with("/models") {
                return json_reply(json!({"data": [{"id": loaded}]}));
            }
            if path.ends_with("/api/inference/status") {
                return json_reply(json!({"active_model": loaded}));
            }
            let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
            log.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from("data: {\"choices\": [{\"delta\": {\"content\": \"Fine.\"}}]}\n\ndata: [DONE]\n\n")).unwrap()
        }
    }));
    let url = common::mock_studio(studio).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model=?1", [set]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, seen }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn panel(&self) -> Value {
        self.call("GET", "/api/ai/projects/11/wb-settings", None).await.1
    }
    /// Ask one thing and give back the request the model got
    async fn request(&self) -> Value {
        let (st, v) = self.call("POST", "/api/ai/projects/11/turns", Some(json!({"text": "Who rules the gate?", "think": "off", "tier": "off", "window": 0, "system_template": "GM"}))).await;
        assert!(st == 200 || st == 202, "{st} {v}");
        let tid = v["turn_id"].as_i64().unwrap();
        for _ in 0..300 {
            let (_, v) = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.seen.lock().unwrap().last().cloned().expect("a request reached the model")
    }
}

#[tokio::test]
async fn the_profile_follows_the_loaded_model_and_a_choice_wins() {
    let r = rig("profile_loaded", SET, "unsloth/Qwen3.8-27B-GGUF").await;
    // the first request asks Studio what it holds: Qwen3.8's non-thinking sampling, not Inkling's
    let body = r.request().await;
    assert_eq!((body["temperature"].as_f64(), body["top_k"].as_i64(), body["presence_penalty"].as_f64()), (Some(0.7), Some(20), Some(1.5)), "{body}");
    let p = r.panel().await;
    assert_eq!(p["detected"], "unsloth/Qwen3.8-27B-GGUF", "{p}");
    assert_eq!(p["model"], SET);
    assert_eq!(p["profile"]["name"], "Qwen3.8");
    assert_eq!(p["automatic"], "Qwen3.8");
    assert_eq!(p["choice"], "auto");
    assert!(p["profiles"].as_array().unwrap().len() >= 5, "{p}");
    assert_eq!(p["recommended"]["top_k"], 20);
    // chosen by hand, for this project: saved, shown, and sent
    let id = p["profiles"].as_array().unwrap().iter().find(|x| x["name"].as_str().unwrap().contains("Inkling")).unwrap()["id"].as_str().unwrap().to_string();
    let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"profile": id}))).await;
    assert_eq!(st, 200, "{v}");
    let p = r.panel().await;
    assert_eq!(p["choice"], id.as_str());
    assert!(p["profile"]["name"].as_str().unwrap().contains("Inkling"), "{p}");
    assert_eq!(p["automatic"], "Qwen3.8");
    let body = r.request().await;
    assert_eq!((body["temperature"].as_f64(), body["top_k"].as_i64()), (Some(1.0), Some(0)), "{body}");
    // back to automatic, and an unknown profile is refused
    let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"profile": "gpt"}))).await;
    assert_eq!(st, 422);
    let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"profile": "auto"}))).await;
    assert_eq!((st, v["choice"].as_str()), (200, Some("auto")), "{v}");
    assert_eq!(r.request().await["top_k"], 20);
}

#[tokio::test]
async fn a_model_without_a_profile_is_named_and_gets_none() {
    let r = rig("profile_none", "Inkling-2-Mini-UD-IQ3_XXS", "unsloth/gemma-3-27b-it-GGUF").await;
    let body = r.request().await;
    assert!(body.get("top_k").is_none(), "{body}");
    let p = r.panel().await;
    assert_eq!(p["detected"], "unsloth/gemma-3-27b-it-GGUF", "{p}");
    assert!(p["profile"].is_null() && p["automatic"].is_null() && p["recommended"].is_null(), "{p}");
}
