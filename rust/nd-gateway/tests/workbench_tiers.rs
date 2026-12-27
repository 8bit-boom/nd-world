//! Model tiers (world_workbench/light.rs): Studio's status says which quant is loaded, the turn picks the tier from it, shortens the instructions for Small and
//! Compact, sends the profile's sampling (with Qwen4's low-quant values), and says the tier in the answer's details.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn router(active: String, variant: &'static str, seen: Arc<Mutex<Vec<Value>>>) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (seen, active) = (seen.clone(), active.clone());
        async move {
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                let st = json!({"active_model": active, "gguf_variant": variant, "context_length": 65536});
                return axum::response::Response::builder().header("content-type", "application/json").body(Body::from(st.to_string())).unwrap();
            }
            if !path.ends_with("/chat/completions") {
                return axum::response::Response::builder().status(404).body(Body::from("{}")).unwrap();
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": "The Iron Guild rules it."}}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }))
}

/// One turn with `model` configured, `active` / `variant` as Studio reports them: the finished turn and the request that was sent
async fn turn(name: &str, model: &str, active: &str, variant: &'static str, light: &str) -> (Value, Value) {
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let url = common::mock_studio(router(active.to_string(), variant, seen.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = ?1", [model]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let call = |method: &'static str, path: String, body: Option<Value>| {
        let t = &t;
        async move {
            let (status, _, text) = common::send(&t.app, method, &path, &t.gm, body, &[]).await;
            assert_eq!(status.as_u16(), 200, "{text}");
            serde_json::from_str::<Value>(&text).unwrap()
        }
    };
    let body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "light": light, "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}"});
    let tid = call("POST", "/api/ai/projects/11/turns".into(), Some(body)).await["turn_id"].as_i64().unwrap();
    for _ in 0..300 {
        let v = call("GET", format!("/api/ai/projects/11/turns/{tid}"), None).await;
        if v["status"] != "running" {
            let sent = seen.lock().unwrap().last().cloned().unwrap();
            return (v, sent);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never finished");
}

fn system(sent: &Value) -> String { common::prompt_of(sent) }

/// the long tool manual is only in the full instructions
fn full(sent: &Value) -> bool { system(sent).contains("FILES AND CALCULATIONS") }

#[tokio::test]
async fn a_very_low_quant_reported_by_studio_shortens_a_27b() {
    let m = "unsloth/Qwen3.8-27B-GGUF";
    let (v, sent) = turn("tier_low", m, m, "UD-IQ3_XXS", "auto").await;
    assert!(!full(&sent), "{}", system(&sent));
    assert_eq!(v["message"]["model_tier"], "compact model: 27B, IQ3_XXS is below IQ3_S", "{v}");
}

#[tokio::test]
async fn a_four_bit_file_keeps_the_full_instructions_unless_switched() {
    let m = "lab/Qwen3.8-27B-GGUF";
    let (v, sent) = turn("tier_q4", m, m, "UD-Q4_K_XL", "auto").await;
    assert!(full(&sent), "{}", system(&sent));
    assert!(v["message"]["model_tier"].as_str().unwrap().starts_with("large model:"), "{v}");
    let (v, sent) = turn("tier_q4_on", "lab2/Qwen3.8-27B-GGUF", "lab2/Qwen3.8-27B-GGUF", "UD-Q4_K_XL", "compact").await;
    assert!(!full(&sent) && v["message"]["model_tier"] == "compact model: chosen by hand", "{v}");
}

// The owner: "it also should try to identify the LLM model": the file Studio holds counts, not the name left in Settings
#[tokio::test]
async fn the_model_studio_holds_counts_not_the_name_in_settings() {
    let (v, sent) = turn("tier_other", "other/Qwen3.8-27B-GGUF", "unsloth/Llama-70B-GGUF", "UD-IQ2_M", "auto").await;
    assert!(!full(&sent), "{}", system(&sent));
    assert_eq!(v["message"]["model_tier"], "compact model: 70B, IQ2_M is below IQ3_S", "{v}");
}

#[tokio::test]
async fn qwen4_smallest_files_get_the_anti_loop_sampling() {
    let m = "unsloth/Qwen4-35B-A3B-GGUF";
    let (v, sent) = turn("tier_q4loop", m, m, "UD-IQ2_XXS", "auto").await;
    assert_eq!((sent["min_p"].as_f64(), sent["presence_penalty"].as_f64(), sent["temperature"].as_f64()), (Some(0.01), Some(1.5), Some(0.7)), "{sent}");
    assert_eq!(v["message"]["model_tier"], "compact model: 35B, IQ2_XXS is below IQ2_XS", "{v}");
}
