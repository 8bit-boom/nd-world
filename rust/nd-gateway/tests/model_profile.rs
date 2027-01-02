//! Model profiles in Settings: the profile for a model, its Studio load preset for a 16 GB card with a labelled estimate, the recommended / reset / off controls,
//! and the capability report's profile line.
mod common;
use axum::body::Body;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const INK: &str = "unsloth/Inkling-2-Mini-GGUF";
const QWEN: &str = "unsloth/Qwen3.8-27B-GGUF";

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
    // the automatic presets come first; placing it by hand is the advanced one and says what it costs
    assert_eq!((v["preset"]["settings"]["gpu_memory_mode"].as_str(), v["preset"]["gguf_variant"].as_str(), v["presets"].as_array().unwrap().len()), (Some("auto"), Some("UD-Q3_K_XL"), 2), "{v}");
    assert!(v["advanced"]["explain"][0].as_str().unwrap().contains("switches off Studio's expert cache"), "{v}");
    let (_, q) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}&auto_variant=UD-Q4_K_XL&ctx=65536&kv=q8_0&vision=0"), None).await;
    assert_eq!((q["estimate"]["kind"].as_str(), q["estimate"]["quant"].as_str()), (Some("auto"), Some("UD-Q4_K_XL")), "{q}");
    let pre = &v["advanced"];
    assert_eq!(pre["label"], "Inkling 2 Mini \u{2014} 16 GB");
    assert_eq!(pre["estimate"]["label"], "rough estimate, not a measurement");
    assert_eq!(pre["estimate"]["moe_layers_from"], "assumed");
    assert!(pre["explain"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("Drafter")), "the drafter caveat is explained: {pre}");
    // Studio's own layer count replaces the assumption
    let (_, v40) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}&n_moe_layers=40"), None).await;
    assert_eq!(v40["advanced"]["estimate"]["moe_layers_from"], "studio");
    assert_eq!(v40["advanced"]["estimate"]["moe_layers"], 40);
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
async fn the_profile_beats_settings_says_so_and_off_gives_the_settings_values_back() {
    let (t, _) = rig("mp_actions", json!({})).await;
    let db = || rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db().execute("UPDATE app_settings SET ollama_top_k = 40", []).unwrap();
    let (_, v) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}"), None).await;
    assert_eq!(v["effective"]["top_k"], json!({"value": 0, "source": "profile"}), "the profile beats the global value: {v}");
    assert_eq!(v["conflicts"][0]["key"], "top_k", "the Settings value it replaces is named: {v}");
    let msg = v["conflicts"][0]["message"].as_str().unwrap();
    assert!(msg.contains("top_k 40") && msg.contains("overridden by the model profile") && msg.contains("switch the profile off to use this"), "{msg}");
    // the model's own override loses too (the form saves it as before)
    let (st, _, _) = common::send_form(&t.app, "/settings/system/model-override", &t.gm, &format!("model={}&temperature=0.9&top_p=&top_k=", INK.replace('/', "%2F"))).await;
    assert!(st.is_redirection() || st.is_success(), "{st}");
    let stored = || -> Value { serde_json::from_str(&db().query_row("SELECT ollama_model_overrides_json FROM app_settings", [], |r| r.get::<_, String>(0)).unwrap()).unwrap() };
    assert_eq!(stored()[INK]["options"]["temperature"], 0.9);
    let (_, v) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}"), None).await;
    assert_eq!(v["effective"]["temperature"], json!({"value": 1.0, "source": "profile"}), "{v}");
    assert!(v["conflicts"].as_array().unwrap().iter().any(|c| c["key"] == "temperature" && c["source"] == "model"), "{v}");
    // "recommended" does not touch the Settings values: it only makes sure the profile is on
    let (st, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "recommended"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(stored()[INK]["options"]["temperature"], 0.9, "the user's own value is left alone");
    // switching the profile off gives the Settings values back (and keeps the other switches the form has no field for)
    let (_, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "off"}))).await;
    assert_eq!(v["off"], true);
    assert_eq!((v["effective"]["temperature"].clone(), v["effective"]["top_k"].clone()), (json!({"value": 0.9, "source": "model"}), json!({"value": 40, "source": "global"})), "{v}");
    assert!(v["conflicts"].as_array().unwrap().is_empty() && v.get("preset").is_none(), "{v}");
    assert_eq!(stored()[INK]["profile"], false);
    let (st, _, _) = common::send_form(&t.app, "/settings/system/model-override", &t.gm, &format!("model={}&temperature=0.8&top_p=&top_k=", INK.replace('/', "%2F"))).await;
    assert!(st.is_redirection() || st.is_success(), "{st}");
    assert_eq!(stored()[INK]["profile"], false, "{}", stored());
    assert_eq!(stored()[INK]["options"]["temperature"], 0.8);
    // on again, then reset: the model's own sampling goes; the global one stays, replaced by the profile
    call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "on"}))).await;
    let (_, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "reset"}))).await;
    assert_eq!(v["off"], false);
    assert_eq!(v["effective"]["top_k"]["source"], "profile", "{v}");
    assert!(stored().get(INK).is_none(), "an entry with nothing left is dropped: {}", stored());
    let (st, _) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "bogus"}))).await;
    assert_eq!(st, 422);
    // a model without a profile: Settings alone, no conflicts, nothing to switch
    let (_, other) = call(&t, "GET", "/api/ai/unsloth/profile?model=gemma-4", None).await;
    assert!(other["profile"].is_null() && other.get("conflicts").is_none(), "{other}");
}

#[tokio::test]
async fn the_experimental_no_thinking_switch_is_off_by_default_and_kept_by_the_form() {
    let (t, _) = rig("mp_shortnone", json!({})).await;
    let db = || rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let stored = || -> Value { serde_json::from_str(&db().query_row("SELECT ollama_model_overrides_json FROM app_settings", [], |r| r.get::<_, String>(0)).unwrap()).unwrap_or(Value::Null) };
    let (_, v) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={INK}"), None).await;
    assert_eq!((v["short_none"].clone(), v["short_none_available"].clone()), (json!(false), json!(true)), "{v}");
    let (st, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "short_none_on"}))).await;
    assert_eq!((st, v["short_none"].clone()), (200, json!(true)), "{v}");
    assert_eq!(stored()[INK]["short_none"], true);
    let (st, _, _) = common::send_form(&t.app, "/settings/system/model-override", &t.gm, &format!("model={}&temperature=0.9&top_p=&top_k=", INK.replace('/', "%2F"))).await;
    assert!(st.is_redirection() || st.is_success(), "{st}");
    assert_eq!(stored()[INK]["short_none"], true, "the override form keeps it");
    let (_, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": INK, "action": "short_none_off"}))).await;
    assert_eq!(v["short_none"], false);
    assert!(stored()[INK].get("short_none").is_none());
    // Qwen3.8 has no effort none: the switch is refused, and the panel says it is not available
    let (st, v) = call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": QWEN, "action": "short_none_on"}))).await;
    assert_eq!(st, 422, "{v}");
    let (_, q) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={QWEN}"), None).await;
    assert_eq!(q["short_none_available"], false, "{q}");
}

#[tokio::test]
async fn ternary_bonsai_gets_its_profile_and_presets_from_the_route() {
    let (t, _) = rig("mp_bonsai", json!({})).await;
    let (st, v) = call(&t, "GET", "/api/ai/unsloth/profile?model=prism-ml%2FTernary-Bonsai-2.5-27B-GGUF%3AQ2_0", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["profile"]["id"].as_str(), v["profile"]["effort_levels"].clone()), (Some("ternary-bonsai-2.5-27b"), json!(["medium", "xhigh"])), "{v}");
    assert_eq!(v["presets"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!((v["preset"]["gguf_variant"].as_str(), v["preset"]["settings"]["max_seq_length"].as_i64(), v["preset"]["settings"]["speculative_type"].as_str()), (Some("Q2_0"), Some(65_536), Some("off")), "{v}");
}

#[tokio::test]
async fn the_qwen_preset_is_a_valid_load_with_an_honest_dense_estimate() {
    let (t, seen) = rig("mp_qwen", json!({})).await;
    let (st, v) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={QWEN}%3AUD-Q4_K_XL"), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["profile"]["id"].as_str(), v["profile"]["thinking_switch"].as_bool(), v["profile"]["none_supported"].as_bool()), (Some("qwen3.8"), Some(true), Some(false)), "{v}");
    assert_eq!(v["profile"]["effort_levels"], json!(["low", "medium", "high", "xhigh"]));
    assert_eq!((v["preset"]["settings"]["gpu_memory_mode"].as_str(), v["preset"]["settings"]["speculative_type"].as_str(), v["presets"].as_array().unwrap().len()), (Some("auto"), Some("off"), 3), "{v}");
    let pre = &v["advanced"];
    assert_eq!(pre["label"], "Qwen3.8 27B \u{2014} 16 GB");
    assert_eq!(pre["gguf_variant"], "UD-Q4_K_XL");
    assert_eq!(pre["estimate"]["label"], "rough estimate, not a measurement");
    assert_eq!((pre["estimate"]["kind"].as_str(), pre["estimate"]["fits_whole"].as_bool(), pre["estimate"]["fits"].as_bool()), (Some("dense"), Some(false), Some(true)), "{pre}");
    let s = &pre["settings"];
    assert_eq!((s["cache_type_kv"].as_str(), s["n_parallel"].as_i64(), s["disable_vision"].as_bool(), s["gpu_memory_mode"].as_str()), (Some("q8_0"), Some(1), Some(true), Some("manual")), "{pre}");
    assert!(s["gpu_layers"].as_i64().unwrap() < 64 && s.get("n_cpu_moe").is_none(), "{pre}");
    // the typed settings are re-estimated: all 64 layers with a long context is called out as not fitting
    let (_, all) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={QWEN}&gpu_layers=64&ctx=65536&kv=f16&vision=1"), None).await;
    assert_eq!(all["estimate"]["fits"], false, "{all}");
    assert!(all["estimate"]["warnings"][0].as_str().unwrap().contains("Lower the GPU layers"), "{all}");
    // the preset goes to Studio as it is
    let mut body = s.clone();
    body["repo_id"] = json!(QWEN);
    body["gguf_variant"] = pre["gguf_variant"].clone();
    let (st, op) = call(&t, "POST", "/api/ai/unsloth/chat/load", Some(body)).await;
    assert_eq!(st, 200, "{op}");
    for _ in 0..60 {
        if seen.lock().unwrap().iter().any(|c| c.0 == "/api/inference/load") { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let sent = seen.lock().unwrap().iter().find(|c| c.0 == "/api/inference/load").unwrap().1.clone();
    assert_eq!((sent["max_seq_length"].as_i64(), sent["cache_type_kv"].as_str(), sent["gpu_memory_mode"].as_str(), sent["gpu_layers"].as_i64(), sent["disable_vision"].as_bool(), sent["speculative_type"].as_str()),
        (Some(32768), Some("q8_0"), Some("manual"), s["gpu_layers"].as_i64(), Some(true), Some("off")), "{sent}");
    // validation: a layer count without manual placement, or out of range, is refused
    for bad in [json!({"repo_id": QWEN, "gpu_layers": 40}), json!({"repo_id": QWEN, "gpu_memory_mode": "manual", "gpu_layers": 5000})] {
        let (st, v) = call(&t, "POST", "/api/ai/unsloth/chat/load", Some(bad.clone())).await;
        assert_eq!(st, 400, "{bad}: {v}");
    }
    // the profile switched off: no preset
    call(&t, "POST", "/api/ai/unsloth/profile", Some(json!({"model": QWEN, "action": "off"}))).await;
    let (_, off) = call(&t, "GET", &format!("/api/ai/unsloth/profile?model={QWEN}"), None).await;
    assert!(off.get("preset").is_none() && off["off"] == true, "{off}");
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
    assert!(all.contains("profile Inkling 2 Mini") && all.contains("effort none exists (not used unless switched on for short steps)"), "{all}");
    assert!(all.contains("drafter was dropped (drafter_moe_spill)"), "{all}");
    assert!(all.contains("KV cache is q4_0, not the q8_0"), "{all}");
    assert!(all.contains("context granted is 32768 tokens, below this profile's 65536"), "{all}");
    assert!(all.contains("vision part is loaded"), "{all}");
    assert_eq!(rt["facts"]["profile"]["id"], "inkling-2-mini");
    // the Settings page carries the profile panel and the Inkling preset button
    let (st, _, html) = common::send(&t.app, "GET", "/settings?tab=system", &t.gm, None, &[]).await;
    assert!(st.is_success() && html.contains("id=\"mp-card\"") && html.contains("id=\"cl-profile-presets\"") && html.contains("id=\"cl-advanced\"") && html.contains("id=\"cl-saved\""), "{st}");
}

#[tokio::test]
async fn the_capability_report_has_a_line_for_qwen_and_its_layers_on_the_cpu() {
    let (t, _) = rig("mp_caps_q", json!({"active_model": QWEN, "context_length": 32768, "gpu_layers": 47, "n_layers": 65, "supports_reasoning": true, "is_vision": false})).await;
    let (st, v) = call(&t, "GET", "/api/ai/unsloth/capabilities", None).await;
    assert_eq!(st, 200, "{v}");
    let rt = v["features"].as_array().unwrap().iter().find(|f| f["feature"] == "chat_runtime").unwrap().clone();
    let all = rt["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_string()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("profile Qwen3.8") && all.contains("thinking is an on/off switch plus effort levels (never effort none)"), "{all}");
    assert!(all.contains("47 of 65 layers are on the GPU"), "{all}");
    assert!(all.contains("thinking is switched per request (enable_thinking)") && all.contains("low, medium, high (Unsloth GGUF template only) and xhigh"), "{all}");
    assert_eq!(rt["facts"]["profile"]["id"], "qwen3.8");
}

#[tokio::test]
async fn the_settings_the_user_saved_for_a_model_are_read_and_win_and_nothing_is_loaded() {
    let seen: Arc<Mutex<Vec<String>>> = Default::default();
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let (path, query) = (req.uri().path().to_string(), req.uri().query().unwrap_or("").to_string());
            s.lock().unwrap().push(format!("{} {path}?{query}", req.method()));
            let j = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            let status = |c: u16| axum::response::Response::builder().status(c).body(Body::empty()).unwrap();
            match path.as_str() {
                "/api/settings/openai-auto-switch/overrides" if query.contains("manual") => j(json!({"overrides": {}, "resolved": {"gpu_memory_mode": "manual", "gpu_layers": 30, "n_cpu_moe": 4, "custom_context_length": 24576, "max_seq_length": 99999,
                    "kv_cache_dtype": "f16", "speculative_type": "ngram-simple", "n_parallel": 2, "disable_vision": true, "llama_extra_args": ["--x"]}})),
                // an older Studio: no `resolved`, the list is keyed by the name
                "/api/settings/openai-auto-switch/overrides" if query.contains("older") => j(json!({"overrides": {"ORG/Older:ud-q4_k_xl": {"max_seq_length": 40000}}})),
                "/api/settings/openai-auto-switch/overrides" if query.contains("broken") => status(403),
                "/api/settings/openai-auto-switch/overrides" => j(json!({"overrides": {}, "resolved": null})),
                _ => status(404),
            }
        }
    });
    let url = common::mock_studio(mock).await;
    let t = common::start("mp_saved").await;
    common::point_ai_at(&t, &url);
    let db = || rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let get = |m: &'static str| { let t = &t; async move { call(t, "GET", &format!("/api/ai/unsloth/chat/saved?model={m}&variant=UD-Q4_K_XL"), None).await } };
    let (st, v) = get("org/manual").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["settings"], json!({"max_seq_length": 99999, "cache_type_kv": "f16", "n_parallel": 2, "disable_vision": true, "gpu_memory_mode": "manual", "gpu_layers": 30, "n_cpu_moe": 4}), "a value the form cannot carry is left to Studio: {v}");
    assert_eq!((v["checked"].as_bool(), v["placement"].as_bool(), v["sources"]["cache_type_kv"].as_str()), (Some(true), Some(true), Some("studio")), "{v}");
    let (_, v) = get("org/older").await;
    assert_eq!((v["settings"].clone(), v["placement"].as_bool()), (json!({"max_seq_length": 40000}), Some(false)), "{v}");
    let (_, v) = get("org/none").await;
    assert_eq!((v["settings"].clone(), v["checked"].as_bool()), (json!({}), Some(true)), "{v}");
    // nd-world's saved context window wins over a preset's context, but not over Studio's saved one
    db().execute("UPDATE app_settings SET llm_context_tokens = 49152", []).unwrap();
    let (_, v) = get("org/none").await;
    assert_eq!((v["settings"].clone(), v["sources"]["max_seq_length"].as_str()), (json!({"max_seq_length": 49152}), Some("nd-world")), "{v}");
    let (_, v) = get("org/older").await;
    assert_eq!(v["settings"]["max_seq_length"], 40000, "{v}");
    let (_, v) = get("org/broken").await;
    assert_eq!((v["checked"].as_bool(), v["settings"]["max_seq_length"].as_i64()), (Some(false), Some(49152)), "unreadable is said: {v}");
    assert!(seen.lock().unwrap().iter().all(|r| r.starts_with("GET ")), "reads only, never a load: {:?}", seen.lock().unwrap());
    assert!(seen.lock().unwrap().iter().any(|r| r.contains("model_id=org%2Fmanual&gguf_variant=UD%2DQ4%5FK%5FXL")), "{:?}", seen.lock().unwrap());
    // not for a signed-out visitor
    let (st, _, _) = common::send(&t.app, "GET", "/api/ai/unsloth/chat/saved?model=a", "", None, &[]).await;
    assert_ne!(st.as_u16(), 200);
}

#[tokio::test]
async fn the_model_page_gives_advice_in_russian_too_and_says_what_was_measured() {
    let (t, _) = rig("mp_advice", json!({})).await;
    let (_, v) = call(&t, "GET", "/api/ai/unsloth/profile?model=unsloth/nobody-measured-GGUF", None).await;
    assert_eq!(v["measured"], json!({"prompt": null, "answer": null}));
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let page = std::fs::read_to_string(repo.join("assets/templates/settings.html")).unwrap();
    let advice = page.split_once("id=\"mp-advice\"").unwrap().1.split_once("</ul>").unwrap().0;
    let ru: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(repo.join("static/i18n/ru.json")).unwrap()).unwrap();
    let lines: Vec<&str> = advice.split("<li>").skip(1).map(|l| l.split_once("</li>").unwrap().0).collect();
    assert_eq!(lines.len(), 7);
    for line in lines.iter().chain(&["Which model for what", "Measured here since nd-world started, tokens a second:", "writing {n}", "reading {n}"]) {
        assert!(ru[*line].as_str().is_some_and(|t| !t.is_empty()), "no Russian for {line}");
    }
    assert!(lines.iter().any(|l| l.contains("not measured")) && lines.iter().any(|l| l.starts_with("Update Studio first")));
}
