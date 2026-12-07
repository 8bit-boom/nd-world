//! "What can Studio do?": read-only checks that name each feature supported / forbidden / unsupported / unreachable, with what Studio reports about the loaded models.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

#[tokio::test]
async fn the_capability_report_names_each_feature_from_read_only_checks() {
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| async move {
        let path = req.uri().path().to_string();
        assert_eq!(req.method(), "GET", "capability checks never change anything: {path}");
        let j = |st: u16, v: Value| axum::response::Response::builder().status(st).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
        match path.as_str() {
            "/v1/models" => j(200, json!({"data": [{"id": "m"}]})),
            "/api/inference/status" => j(200, json!({"active_model": "unsloth/Inkling-2-Mini-GGUF", "supports_reasoning": true, "reasoning_effort_levels": ["low", "high", "xhigh"], "supports_tools": true})),
            "/api/inference/images/status" => j(200, json!({"loaded": true, "family": "krea-2", "supports_lora": false, "workflows": ["create"]})),
            "/v1/fine_tuning/jobs" => j(403, json!({"detail": "inference-only key"})),
            "/api/inference/audio/catalog" => j(200, json!({"models": [{"id": "a"}, {"id": "b"}], "voices": [{"id": "v"}], "version": "x"})),
            "/openapi.json" => j(200, json!({"paths": {"/a": {}, "/b": {}}})),
            _ => j(404, json!({"detail": "no"})),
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
    let req = Request::builder().uri("/api/ai/unsloth/capabilities").header(header::COOKIE, gm.clone()).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    let state = |f: &str| v["features"].as_array().unwrap().iter().find(|x| x["feature"] == f).unwrap().clone();
    assert_eq!(state("chat")["state"], "supported", "{v}");
    assert_eq!(state("chat_runtime")["facts"]["effort_levels"], json!(["low", "high", "xhigh"]), "{v}");
    assert_eq!(state("audio")["facts"]["models"], 2, "{v}");
    assert_eq!(state("audio")["facts"]["models_example"]["id"], "a", "the first entry shows the catalog's field names: {v}");
    assert_eq!(state("images")["state"], "supported");
    assert_eq!(state("images")["notes"], json!(["the loaded image model takes no LoRAs"]));
    assert_eq!(state("fine_tuning")["state"], "forbidden", "{v}");
    assert_eq!(state("video")["state"], "unsupported", "{v}");
    assert_eq!(v["schema"]["routes"], 2);
    assert_eq!(v["schema"]["sha256"].as_str().map(str::len), Some(64));

    // players do not get the report
    let req = Request::builder().uri("/api/ai/unsloth/capabilities").body(Body::empty()).unwrap();
    assert_ne!(app.oneshot(req).await.unwrap().status(), StatusCode::OK);
}
