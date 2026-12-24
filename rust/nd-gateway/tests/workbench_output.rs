//! (SM-12) One output format per turn.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Seen = Arc<Mutex<Vec<Value>>>;

struct Rig {
    t: common::TestApp,
    seen: Seen,
}

async fn rig(name: &str) -> Rig {
    let seen: Seen = Default::default();
    let inner = seen.clone();
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let seen = inner.clone();
        async move {
            let reply = |status: u16, kind: &str, body: String| axum::response::Response::builder().status(status).header("content-type", kind).body(Body::from(body)).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(404, "application/json", "{}".into());
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            seen.lock().unwrap().push(body);
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": "Fine."}}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }));
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate and taxes every caravan.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    Rig { t, seen }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
    async fn ask_mode(&self, mode: &str) {
        self.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"ask_mode": mode}))).await;
    }
    /// The system prompt of one finished turn
    async fn system(&self, extra: Value) -> String {
        self.seen.lock().unwrap().clear();
        let template = "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}";
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": template});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..600 {
            if self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await["status"] != "running" {
                return self.seen.lock().unwrap()[0]["messages"][0]["content"].as_str().unwrap().to_string();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }
}

/// Which format texts a prompt holds: (entity text, draft)
fn formats(s: &str) -> (bool, bool) {
    (s.contains("PASTE-READY ENTITY TEXT"), s.contains("MAKING ENTITIES"))
}

#[tokio::test]
async fn a_message_that_reads_both_ways_gets_one_format() {
    let r = rig("output_one").await;
    for (text, want) in [("Опиши новую фракцию в гавани", (false, true)), ("Опиши гильдию воров", (true, false)), ("Create a new NPC and write their description", (false, true)), ("Write the description of the Arena", (true, false)), ("Who rules the north gate?", (false, false))] {
        for light in ["on", "off"] {
            let s = r.system(json!({"text": text, "light": light})).await;
            assert_eq!(formats(&s), want, "{text} ({light}): {s}");
            assert_eq!(s.contains("CREATION BRIEF"), want.1, "{text}: the brief belongs to drafts");
        }
    }
    // the page's switches win; with both on, ✨ Create
    let new = "Create a new smith";
    assert_eq!(formats(&r.system(json!({"text": new, "paste_ready": true})).await), (true, false));
    assert_eq!(formats(&r.system(json!({"paste_ready": true, "create": true})).await), (false, true));
    assert_eq!(formats(&r.system(json!({"text": "Write the description of the Arena", "create": true})).await), (false, true));
}

#[tokio::test]
async fn a_small_model_hears_of_options_and_assumptions_only_when_they_matter() {
    let r = rig("output_small").await;
    for light in ["on", "compact"] {
        r.ask_mode("when_needed").await;
        assert!(!r.system(json!({"light": light})).await.contains("::: variant"), "{light}: no options asked for");
        let s = r.system(json!({"light": light, "text": "Give me two options for the gate tax"})).await;
        assert!(s.contains("OPTIONS AS VARIANTS") && s.contains("OPTIONS AND QUESTIONS TOGETHER"), "{s}");
        // assume mode: no block of assumptions, one plain line
        r.ask_mode("assume").await;
        let s = r.system(json!({"light": light})).await;
        assert!(s.contains("state your assumption in one line") && !s.contains("nd-ask") && !s.contains("Do not stop to ask"), "{s}");
    }
    // a large model keeps both
    let s = r.system(json!({"light": "off"})).await;
    assert!(s.contains("Do not stop to ask the GM questions"), "{s}");
    r.ask_mode("when_needed").await;
    assert!(r.system(json!({"light": "off"})).await.contains("OPTIONS AS VARIANTS"));
}
