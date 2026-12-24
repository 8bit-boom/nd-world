//! Inkling's Effort levels as Unsloth Studio's slider offers them: [none, minimal, low, medium, high, xhigh, max] is Off + six levels (no duplicate none),
//! each level reaches the request as itself, a model's own list with `none` is read the same way, and without Studio's list the profile's is used.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// each test has its own quant name: Studio's level list is remembered per model name for the whole test process
const INKLING_B: &str = "unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_XL";
const INKLING_C: &str = "unsloth/Inkling-2-Mini-GGUF:UD-Q3_K_XL";
const INKLING: &str = "unsloth/Inkling-2-Mini-GGUF:UD-IQ3_XXS";

#[derive(Clone)]
struct Studio { seen: Arc<Mutex<Vec<Value>>>, levels: Arc<Mutex<Option<Value>>>, model: String }

fn router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                let mut st = json!({"active_model": s.model, "supports_reasoning": true, "context_length": 65536});
                if let Some(l) = s.levels.lock().unwrap().clone() { st["reasoning_effort_levels"] = l; }
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(st.to_string())).unwrap();
            }
            if !path.ends_with("/chat/completions") {
                return axum::response::Response::builder().status(404).body(Body::from("{}")).unwrap();
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            s.seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(1);
            tokio::spawn(async move {
                let _ = tx.send(Ok(Bytes::from(format!("data: {}\n\n", json!({"choices": [{"delta": {"content": "The Iron Guild rules it [S1]."}}]}))))).await;
                let _ = tx.send(Ok(Bytes::from("data: [DONE]\n\n"))).await;
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }))
}

struct Rig { t: common::TestApp, s: Studio }

/// `model` is both the configured and the loaded model; `levels` what the mock Studio reports (None = nothing)
async fn rig(name: &str, model: &str, levels: Option<Value>) -> Rig {
    let s = Studio { seen: Default::default(), levels: Arc::new(Mutex::new(levels)), model: model.to_string() };
    let url = common::mock_studio(router(s.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = ?1", [model]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn ask(&self, think: &str) -> Value {
        let body = json!({"text": "Who rules the north gate?", "think": think, "tier": "off", "window": 0, "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}"});
        let (st, v) = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await;
        assert_eq!(st, 200, "{v}");
        let tid = v["turn_id"].as_i64().unwrap();
        for _ in 0..300 {
            let (_, t) = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if t["status"] != "running" { return t; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never finished");
    }
    fn last_body(&self) -> Value { self.s.seen.lock().unwrap().last().cloned().unwrap() }
    fn set_override(&self, v: Value) {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap().execute("UPDATE app_settings SET ollama_model_overrides_json = ?1", [v.to_string()]).unwrap();
    }
}

#[tokio::test]
async fn studios_seven_stops_are_off_plus_six_levels_without_a_duplicate_none() {
    let r = rig("el_studio", INKLING, Some(json!(["none", "minimal", "low", "medium", "high", "xhigh", "max"]))).await;
    let (st, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["levels"], json!(["off", "minimal", "low", "medium", "high", "xhigh", "max"]), "{v}");
    assert_eq!((v["source"].clone(), v["native"].clone(), v["off_sends"].clone(), v["same_strength"].clone()), (json!("studio"), json!(true), json!("minimal"), json!(["xhigh", "max"])), "{v}");
    // the chat page's list is the same report
    let (st, c) = r.call("GET", "/api/ai/unsloth/effort-levels", None).await;
    assert_eq!((st, c["levels"].clone(), c["off_sends"].clone()), (200, v["levels"].clone(), json!("minimal")), "{c}");
    // every level reaches the request as itself, in Studio's order; none is never an on-level
    for l in ["minimal", "low", "medium", "high", "xhigh", "max"] {
        r.ask(l).await;
        let b = r.last_body();
        assert_eq!((b["reasoning_effort"].clone(), b["chat_template_kwargs"]["reasoning_effort"].clone()), (json!(l), json!(l)), "{l}: {b}");
    }
    // Off on Inkling is its lowest level, and `none` as a level name is Off too: never sent
    for off in ["off", "none"] {
        r.ask(off).await;
        assert_eq!(r.last_body()["reasoning_effort"], "minimal", "{off}");
    }
    // the experimental per-model switch is the only way `none` is sent
    r.set_override(json!({INKLING: {"short_none": true}}));
    let (_, v2) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!((v2["levels"].clone(), v2["off_sends"].clone()), (v["levels"].clone(), json!("none")), "{v2}");
    r.ask("off").await;
    assert_eq!(r.last_body()["reasoning_effort"], "none");
}

#[tokio::test]
async fn a_models_own_list_with_none_reads_none_as_off() {
    let r = rig("el_own", INKLING_B, Some(json!(["none", "minimal", "low", "medium", "high", "xhigh", "max"]))).await;
    r.set_override(json!({INKLING_B: {"thinking_levels": ["none", "low", "off", "medium", "low", "high"]}}));
    let (_, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!((v["levels"].clone(), v["source"].clone()), (json!(["off", "low", "medium", "high"]), json!("model")), "{v}");
    // saving the Settings form drops none / off from the typed list too
    let form = format!("model={}&thinking_levels=none%2C+minimal%2C+low%2C+off%2C+max", INKLING_B.replace('/', "%2F"));
    let (st, _, body) = common::send_form(&r.t.app, "/settings/system/model-override", &r.t.gm, &form).await;
    assert!(st.is_redirection() || st.is_success(), "{st} {body}");
    let (_, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!(v["levels"], json!(["off", "minimal", "low", "max"]), "{v}");
}

#[tokio::test]
async fn an_on_off_qwen_is_native_and_says_its_levels_only_choose_how_much_is_read() {
    let r = rig("el_switch", "unsloth/Qwen3.5-27B-GGUF", None).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!((v["levels"].clone(), v["source"].clone(), v["native"].clone(), v["switch_only"].clone()), (json!(["off", "low", "medium", "high"]), json!("default"), json!(true), json!(true)), "{v}");
    // High is one request with thinking switched on and no effort: no written-notes passes
    r.ask("high").await;
    let b = r.last_body();
    assert_eq!(b["chat_template_kwargs"], json!({"enable_thinking": true}), "{b}");
    assert!(b.get("reasoning_effort").is_none(), "{b}");
    assert_eq!(r.s.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_level_saved_as_medium_on_qwen4_runs_at_high() {
    let r = rig("el_q4", "unsloth/Qwen4-35B-A3B-GGUF", None).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!((v["levels"].clone(), v["source"].clone(), v["native"].clone(), v["switch_only"].clone()), (json!(["off", "low", "high", "xhigh"]), json!("profile"), json!(true), json!(false)), "{v}");
    r.ask("medium").await;
    let b = r.last_body();
    assert_eq!((b["reasoning_effort"].clone(), b["chat_template_kwargs"]["reasoning_effort"].clone(), b["chat_template_kwargs"]["enable_thinking"].clone()), (json!("high"), json!("high"), json!(true)), "{b}");
    // Off is the switch, with no effort level (the template's encoder rejects the two together)
    r.ask("off").await;
    let b = r.last_body();
    assert_eq!(b["chat_template_kwargs"], json!({"enable_thinking": false}), "{b}");
    assert!(b.get("reasoning_effort").is_none(), "{b}");
}

#[tokio::test]
async fn without_studios_list_the_profile_list_is_used() {
    let r = rig("el_profile", INKLING_C, None).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!(v["levels"], json!(["off", "minimal", "low", "medium", "high", "xhigh", "max"]), "{v}");
    assert_eq!((v["source"].clone(), v["off_sends"].clone()), (json!("profile"), json!("minimal")), "{v}");
}
