//! Loading the chat model with Studio's memory settings (context, KV-cache type, MoE expert offload, drafter, slots): checked values, one load body, and the facts Studio reports.

mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[tokio::test]
async fn the_chat_model_loads_with_memory_settings_and_studios_facts_are_shown() {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 20).await.unwrap();
            s.lock().unwrap().push((path.clone(), serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
            let j = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            match path.as_str() {
                "/v1/models" => j(json!({"data": [{"id": "m"}]})),
                "/api/inference/status" => j(json!({"active_model": "unsloth/Inkling-2-Mini-GGUF", "context_length": 65536, "max_context_length": 81920, "effective_cache_type_kv": "q8_0", "cache_type_kv_auto_stepped": true,
                    "n_moe_layers": 40, "n_cpu_moe": 12, "spec_fallback_reason": "drafter_moe_spill", "secret_internal": "x",
                    "gguf_variant": "UD-Q3_K_XL", "gpu_memory_mode": "manual", "requested_context_length": 98304, "expert_cache_mib": 4096.0, "offloaded_layers": 20, "offload_total_layers": 40, "overflow_layers": 8,
                    "gpu_weights_mib": 9000.0, "host_weights_mib": 3000.0, "disk_table_mib": 1.0, "offload_overridden": false, "llama_cpp_prebuilt_stale": true, "llama_cpp_installed_tag": "b1", "parallel_slots": 2})),
                "/api/inference/load" => j(json!({"status": "loaded", "context_length": 49152})),
                _ => axum::response::Response::builder().status(404).body(Body::empty()).unwrap(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let common::TestApp { app, cfg, dir: _dir, gm } = common::start_with("load.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'm'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'm')", [&url]).unwrap();
    }
    drop(db);
    let post = |path: &str, body: Value| {
        let (app, gm, path) = (app.clone(), gm.clone(), path.to_string());
        async move {
            let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, gm).body(Body::from(body.to_string())).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let st = resp.status();
            (st, serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
        }
    };
    let get = |path: String| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let req = Request::builder().uri(path).header(header::COOKIE, gm).body(Body::empty()).unwrap();
            serde_json::from_slice::<Value>(&to_bytes(app.oneshot(req).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null)
        }
    };
    let f = get("/api/ai/unsloth/chat/facts".into()).await;
    assert_eq!((f["effective_cache_type_kv"].as_str(), f["context_length"].as_i64(), f["n_moe_layers"].as_i64()), (Some("q8_0"), Some(65536), Some(40)), "{f}");
    assert!(f.get("secret_internal").is_none(), "only the memory and context fields are passed on: {f}");
    for k in ["gguf_variant", "gpu_memory_mode", "requested_context_length", "expert_cache_mib", "offloaded_layers", "offload_total_layers", "overflow_layers", "gpu_weights_mib", "host_weights_mib", "disk_table_mib", "offload_overridden", "llama_cpp_prebuilt_stale"] {
        assert!(!f[k].is_null(), "{k}: {f}");
    }
    let w = f["warnings"].to_string();
    for part in ["lowered the context to 65536 tokens (you asked for 98304)", "2 parallel slots", "Manual placement with a mixture-of-experts model", "out of date"] {
        assert!(w.contains(part), "{part}: {w}");
    }

    for bad in [json!({"repo_id": ""}), json!({"repo_id": "a/b", "cache_type_kv": "q2_k"}), json!({"repo_id": "a/b", "n_cpu_moe": 8}), json!({"repo_id": "a/b", "gpu_memory_mode": "manual", "n_cpu_moe": 8}),
        json!({"repo_id": "a/b", "n_parallel": 99}), json!({"repo_id": "a/b", "reasoning_budget_message": "x".repeat(8193)}), json!({"repo_id": "a/b", "reasoning_budget_message": 3}), json!({"repo_id": "a/b", "max_seq_length": "lots"})] {
        let (st, v) = post("/api/ai/unsloth/chat/load", bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {v}");
    }
    let (st, v) = post("/api/ai/unsloth/chat/load", json!({"repo_id": "unsloth/Inkling-2-Mini-GGUF", "gguf_variant": "UD-Q3_K_XL", "max_seq_length": 65536, "cache_type_kv": "q8_0", "n_parallel": 1,
        "gpu_memory_mode": "manual", "gpu_layers": 99, "n_cpu_moe": 12, "disable_vision": true, "use_saved_settings": true, "reasoning_budget_message": "Answer now.", "evil": "x"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let mut state = Value::Null;
    for _ in 0..60 {
        state = get(format!("/api/ai/unsloth/chat/op?id={id}")).await;
        if state["state"] == "done" || state["state"] == "failed" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(state["state"], "done", "{state}");
    let sent = seen.lock().unwrap().iter().find(|c| c.0 == "/api/inference/load").unwrap().1.clone();
    assert_eq!((sent["model_path"].as_str(), sent["gguf_variant"].as_str(), sent["max_seq_length"].as_i64(), sent["cache_type_kv"].as_str(), sent["n_cpu_moe"].as_i64(), sent["disable_vision"].as_bool()),
        (Some("unsloth/Inkling-2-Mini-GGUF"), Some("UD-Q3_K_XL"), Some(65536), Some("q8_0"), Some(12), Some(true)), "{sent}");
    assert!(sent.get("evil").is_none(), "{sent}");
    assert_eq!((sent["reasoning_budget_message"].as_str(), sent["use_saved_settings"].as_bool(), sent.get("force_reload")), (Some("Answer now."), Some(true), None), "{sent}");
    assert_eq!(state["message"], "Loaded. Studio lowered the context to 49152 tokens (you asked for 65536): take a smaller file or ask for less.", "{state}");

    let req = Request::builder().uri("/settings?tab=system").header(header::COOKIE, gm.clone()).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let st = resp.status();
    let html = String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string();
    assert!(st.is_success() && html.contains("id=\"cl-card\""), "{st}: the Settings page carries the chat load panel");

    let req = Request::builder().uri("/api/ai/unsloth/chat/facts").body(Body::empty()).unwrap();
    assert_ne!(app.oneshot(req).await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn a_studio_that_refuses_the_thinking_cap_still_loads_the_model() {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let url = common::mock_studio(axum::Router::new().route("/api/inference/load", axum::routing::post(move |body: axum::Json<Value>| {
        let s = s2.clone();
        async move {
            s.lock().unwrap().push(body.0.clone());
            if body.0.get("reasoning_budget").is_some() {
                (StatusCode::UNPROCESSABLE_ENTITY, axum::Json(json!({"detail": [{"loc": ["body", "reasoning_budget"], "msg": "Extra inputs are not permitted"}]})))
            } else {
                (StatusCode::OK, axum::Json(json!({"status": "loaded"})))
            }
        }
    }))).await;
    let t = common::start_with("load_cap.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    common::point_ai_at(&t, &url);
    let body = json!({"repo_id": "a/b", "reasoning_budget": 4096, "reasoning_budget_message": "Time is up. Answer now."});
    let (st, _, v) = common::send(&t.app, "POST", "/api/ai/unsloth/chat/load", &t.gm, Some(body), &[]).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = serde_json::from_str::<Value>(&v).unwrap()["id"].as_str().unwrap().to_string();
    let mut state = Value::Null;
    for _ in 0..60 {
        let (_, _, s) = common::send(&t.app, "GET", &format!("/api/ai/unsloth/chat/op?id={id}"), &t.gm, None, &[]).await;
        state = serde_json::from_str(&s).unwrap_or(Value::Null);
        if state["state"] == "done" || state["state"] == "failed" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(state["state"], "done", "{state}");
    // the error names no field, so Studio is not said to have refused the cap
    let message = state["message"].as_str().unwrap();
    assert!(message.contains("without it") && message.contains("Extra inputs are not permitted") && !message.contains("refused"), "{state}");
    let sent = seen.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert!(sent[1].get("reasoning_budget").is_none() && sent[1].get("reasoning_budget_message").is_none() && sent[1]["model_path"] == "a/b", "{sent:?}");
}

/// A load that fails for another reason is not retried and the thinking cap is not blamed; one that names the cap says so
#[tokio::test]
async fn a_load_failure_about_something_else_is_reported_as_it_is() {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let url = common::mock_studio(axum::Router::new().route("/api/inference/load", axum::routing::post(move |body: axum::Json<Value>| {
        let s = s2.clone();
        async move {
            s.lock().unwrap().push(body.0.clone());
            match body.0["model_path"].as_str() {
                Some("a/memory") => (StatusCode::BAD_REQUEST, axum::Json(json!({"detail": "CUDA out of memory"}))),
                _ if body.0.get("reasoning_budget").is_some() => (StatusCode::BAD_REQUEST, axum::Json(json!({"detail": "reasoning_budget is not supported"}))),
                _ => (StatusCode::OK, axum::Json(json!({"status": "loaded"}))),
            }
        }
    }))).await;
    let t = common::start_with("load_other.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    common::point_ai_at(&t, &url);
    for (model, state_want, has, sent) in [("a/memory", "failed", "CUDA out of memory", 1), ("a/named", "done", "Studio refused the thinking cap", 3)] {
        let (st, _, v) = common::send(&t.app, "POST", "/api/ai/unsloth/chat/load", &t.gm, Some(json!({"repo_id": model, "reasoning_budget": 4096})), &[]).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        let id = serde_json::from_str::<Value>(&v).unwrap()["id"].as_str().unwrap().to_string();
        let mut state = Value::Null;
        for _ in 0..60 {
            let (_, _, s) = common::send(&t.app, "GET", &format!("/api/ai/unsloth/chat/op?id={id}"), &t.gm, None, &[]).await;
            state = serde_json::from_str(&s).unwrap_or(Value::Null);
            if state["state"] == "done" || state["state"] == "failed" { break; }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(state["state"], state_want, "{state}");
        assert!(state["message"].as_str().unwrap().contains(has), "{state}");
        assert_eq!(seen.lock().unwrap().len(), sent, "{model}");
    }
}
