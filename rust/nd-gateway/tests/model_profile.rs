//! Model profiles in Settings: the profile for a model, its Studio load preset for a 16 GB card with a labelled estimate, the recommended / reset / off controls,
//! and the capability report's profile line.
mod common;
use axum::body::Body;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const INK: &str = "unsloth/Inkling-2-Mini-GGUF";

async fn rig(name: &str, status: Value) -> (common::TestApp, Arc<Mutex<Vec<(String, Value)>>>) {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Default::default();
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let (s, status) = (s2.clone(), status.clone());
        async move {
            let path = req.uri().path().to_string();
            let bytes = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
            s.lock().unwrap().push((path.clone(), serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
            let j = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            match path.as_str() {
                "/v1/models" => j(json!({"data": [{"id": "m"}]})),
                "/api/inference/status" => j(status),
                "/api/inference/load" => j(json!({"status": "loaded"})),
                _ => axum::response::Response::builder().status(404).body(Body::empty()).unwrap(),
            }
        }
    });
    let url = common::mock_studio(mock).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    (t, seen)
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (st, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

#[tokio::test]
async fn a_matching_model_gets_its_profile_a_preset_and_an_honest_estimate() {
    let (t, seen) = rig("mp_preset", json!({})).await;
    let (st, v) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}%3AUD-Q4_K_XL"), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["profile"]["id"].as_str(), v["profile"]["effort_only"].as_bool()), (Some("inkling-2-mini"), Some(true)), "{v}");
    let pre = &v["preset"];
    assert_eq!(pre["label"], "Inkling 2 Mini \u{2014} 16 GB");
    assert_eq!(pre["estimate"]["label"], "rough estimate, not a measurement");
    assert_eq!(pre["estimate"]["moe_layers_from"], "assumed");
    assert!(pre["explain"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("Drafter")), "the drafter caveat is explained: {pre}");
    // Studio's own layer count replaces the assumption
    let (_, v40) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}&n_moe_layers=40"), None).await;
    assert_eq!(v40["preset"]["estimate"]["moe_layers_from"], "studio");
    assert_eq!(v40["preset"]["estimate"]["moe_layers"], 40);
    // a chosen n_cpu_moe is checked: none does not fit 16 GB, the preset's does
    let (_, none) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}&n_cpu_moe=0"), None).await;
    assert_eq!(none["estimate"]["fits"], false, "{none}");
    assert!(none["estimate"]["warnings"][0].as_str().unwrap().contains("not fit") || none["estimate"]["warnings"][0].as_str().unwrap().contains("may not fit"), "{none}");
    let n = pre["settings"]["n_cpu_moe"].as_i64().unwrap();
    let (_, ok) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}&n_cpu_moe={n}"), None).await;
    assert_eq!(ok["estimate"]["fits"], true, "{ok}");
    // the preset is a valid load: it goes to Studio as it is (confirm-before-load stays on the page)
    let mut body = pre["settings"].clone();
    body["repo_id"] = json!(INK);
    body["gguf_variant"] = pre["gguf_variant"].clone();
    let (st, op) = call(&t, "POST", "/api/ai/unsloth/chat/load", Some(body.clone())).await;
    assert_eq!(st, 200, "{op}");
    for _ in 0..60 {
        if seen.lock().unwrap().iter().any(|c| c.0 == "/api/inference/load") { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let sent = seen.lock().unwrap().iter().find(|c| c.0 == "/api/inference/load").unwrap().1.clone();
    assert_eq!((sent["cache_type_kv"].as_str(), sent["n_parallel"].as_i64(), sent["disable_vision"].as_bool(), sent["speculative_type"].as_str(), sent["max_seq_length"].as_i64()), (Some("q8_0"), Some(1), Some(true), Some("off"), Some(65536)), "{sent}");
    assert_eq!(sent["n_cpu_moe"].as_i64(), Some(n));
    // a model with no profile: nothing
    let (_, other) = call(&t, "GET", "/api/ai/unsloth/profile?model=unsloth/gemma-4-26B-A4B-it-GGUF", None).await;
    assert!(other["profile"].is_null() && other.get("preset").is_none(), "{other}");
    let (st, _) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": "gemma", "action": "recommended"}))).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn recommended_reset_and_off_edit_the_models_override_and_the_form_keeps_them() {
    let (t, _) = rig("mp_actions", json!({})).await;
    let db = || rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db().execute("UPDATE app_settings SET ollama_top_k = 40", []).unwrap();
    let (_, v) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}"), None).await;
    assert_eq!(v["conflicts"][0]["key"], "top_k", "a global top_k that differs from the recommendation is named: {v}");
    let (st, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "recommended"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["effective"]["top_k"], json!({"value": 0, "source": "model"}), "the model's own override now beats the global one: {v}");
    assert!(v["conflicts"].as_array().unwrap().is_empty());
    let stored = || -> Value { serde_json::from_str(&db().query_row("SELECT ollama_model_overrides_json FROM app_settings", [], |r| r.get::<_, String>(0)).unwrap()).unwrap() };
    assert_eq!(stored()[INK]["options"], json!({"temperature": 1.0, "top_p": 1.0, "top_k": 0, "min_p": 0.0}));
    // saving the override form keeps min_p (no field of its own once) and the profile switch
    call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "off"}))).await;
    assert_eq!(stored()[INK]["profile"], false);
    let (st, _, _) = common::send_form(&t.app, "/settings/system/model-override", &t.gm, &format!("model={}&temperature=0.9&top_p=&top_k=", INK.replace('/', "%2F"))).await;
    assert!(st.is_redirection() || st.is_success(), "{st}");
    let after = stored();
    assert_eq!(after[INK]["profile"], false, "{after}");
    assert_eq!(after[INK]["options"]["temperature"], 0.9);
    // reset: the sampling goes, the profile is back on
    let (_, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "on"}))).await;
    assert_eq!(v["off"], false);
    let (_, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "reset"}))).await;
    assert_eq!(v["effective"]["top_k"]["source"], "global", "{v}");
    assert!(stored().get(INK).is_none(), "an entry with nothing left is dropped: {}", stored());
    let (st, _) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "bogus"}))).await;
    assert_eq!(st, 422);
}

#[tokio::test]
async fn the_capability_report_names_the_profile_and_the_warnings() {
    let (t, _) = rig("mp_caps", json!({"active_model": INK, "context_length": 32768, "cache_type_kv": "q8_0", "effective_cache_type_kv": "q4_0", "spec_fallback_reason": "drafter_moe_spill",
        "n_cpu_moe": 8, "n_moe_layers": 24, "is_vision": true, "supports_reasoning": true})).await;
    let (st, v) = call(&t, "GET", "/api/ai/unsloth/capabilities", None).await;
    assert_eq!(st, 200, "{v}");
    let rt = v["features"].as_array().unwrap().iter().find(|f| f["feature"] == "chat_runtime").unwrap().clone();
    let notes: Vec<String> = rt["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect();
    let all = notes.join("\n");
    assert!(all.contains("profile Inkling 2 Mini") && all.contains("effort none supported"), "{all}");
    assert!(all.contains("drafter was dropped (drafter_moe_spill)"), "{all}");
    assert!(all.contains("KV cache is q4_0, not the q8_0"), "{all}");
    assert!(all.contains("context granted is 32768 tokens, below this profile's 65536"), "{all}");
    assert!(all.contains("vision part is loaded"), "{all}");
    assert_eq!(rt["facts"]["profile"]["id"], "inkling-2-mini");
    // the Settings page carries the profile panel and the Inkling preset button
    let (st, _, html) = common::send(&t.app, "GET", "/settings?tab=system", &t.gm, None, &[]).await;
    assert!(st.is_success() && html.contains("id=\"mp-card\"") && html.contains("id=\"cl-profile-preset\""), "{st}");
}
