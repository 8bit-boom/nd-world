//! Loading an image model with Studio's load-time settings (engine, memory mode, kind, LoRAs baked into the build) and "Reapply LoRAs":
//! a reload only when the loaded build's adapters really differ from the selection.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[tokio::test]
async fn load_settings_reach_studio_and_reapply_only_reloads_when_the_adapters_differ() {
    let loads: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let baked: Arc<Mutex<Value>> = Arc::new(Mutex::new(json!([{"id": "a", "weight": 1.0}])));
    let (l2, b2) = (loads.clone(), baked.clone());
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let (l, bk) = (l2.clone(), b2.clone());
        async move {
            let path = req.uri().path().to_string();
            let json_resp = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path.ends_with("/models") { return json_resp(json!({"data": [{"id": "m"}]})); }
            if path == "/api/inference/images/status" { return json_resp(json!({"loaded": true, "baked_lora_specs": bk.lock().unwrap().clone()})); }
            if path == "/api/inference/images/load" {
                let bytes = to_bytes(req.into_body(), 1 << 20).await.unwrap();
                l.lock().unwrap().push(serde_json::from_slice(&bytes).unwrap());
                return json_resp(json!({"status": "loading"}));
            }
            axum::response::Response::builder().status(404).body(Body::empty()).unwrap()
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("load.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'm'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'm')", [&url]).unwrap();
    }
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let post = |path: &str, body: Value| {
        let (app, gm, path) = (app.clone(), gm.clone(), path.to_string());
        async move {
            let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, gm).body(Body::from(body.to_string())).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let st = resp.status();
            (st, serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
        }
    };

    // load settings are passed on, a whole pipeline needs no file name
    let (st, v) = post("/api/ai/unsloth/image/load", json!({"repo_id": "unsloth/some-pipe", "model_kind": "pipeline", "memory_mode": "low_vram", "cpu_offload": true,
        "engine": "diffusers", "attention_backend": "sdpa", "loras": [{"id": "a", "weight": 0.7}, {"id": "b", "weight": 9}]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let sent = loads.lock().unwrap().last().cloned().unwrap();
    assert_eq!((sent["model_kind"].as_str(), sent["memory_mode"].as_str(), sent["engine"].as_str(), sent["cpu_offload"].as_bool()), (Some("pipeline"), Some("low_vram"), Some("diffusers"), Some(true)), "{sent}");
    assert!(sent.get("gguf_filename").is_none(), "{sent}");
    assert_eq!(sent["loras"], json!([{"id": "a", "weight": 0.7}, {"id": "b", "weight": 2.0}]), "weights are clamped to Studio's 0..2");

    // a value Studio would refuse is refused here with a hint
    let (st, v) = post("/api/ai/unsloth/image/load", json!({"repo_id": "x/y", "memory_mode": "turbo"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("memory_mode must be one of"), "{v}");
    let n = loads.lock().unwrap().len();

    // Reapply: the loaded build already has exactly {a}: nothing is reloaded (a weight alone changes live)
    let (st, v) = post("/api/ai/unsloth/image/reapply", json!({"repo_id": "x/y", "loras": [{"id": "a", "weight": 0.3}]})).await;
    assert_eq!((st, v["reloaded"].as_bool()), (StatusCode::OK, Some(false)), "{v}");
    assert_eq!(loads.lock().unwrap().len(), n, "no load for a weight-only change");

    // a different set: one load that bakes the new set in
    let (st, v) = post("/api/ai/unsloth/image/reapply", json!({"repo_id": "x/y", "loras": [{"id": "a", "weight": 1}, {"id": "c", "weight": 0.5}]})).await;
    assert_eq!((st, v["reloaded"].as_bool()), (StatusCode::OK, Some(true)), "{v}");
    let sent = loads.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["loras"].as_array().map(|a| a.len()), Some(2), "{sent}");
    assert_eq!(loads.lock().unwrap().len(), n + 1);
    let _ = baked;
}
