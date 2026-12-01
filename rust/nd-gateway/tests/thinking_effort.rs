//! Thinking effort reaches the model: the request's own level, else the model's override, else the Settings default - sent as `reasoning_effort`
//! and in the chat template's kwargs, and only while thinking is on.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[tokio::test]
async fn the_level_is_sent_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = seen2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            seen.lock().unwrap().push(v);
            axum::response::Response::builder().header("content-type", "text/event-stream")
                .body(axum::body::Body::from("data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\ndata: [DONE]\n\n")).unwrap()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("te.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-te-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'qwen-test'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'qwen-test')", [&url]).unwrap();
    }
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let ask = |body: Value| {
        let app = app.clone();
        let gm = gm.clone();
        let seen = seen.clone();
        async move {
            seen.lock().unwrap().clear();
            let req = Request::builder().method("POST").uri("/api/ai/stream").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
                .body(Body::from(json!({"messages": [{"role": "user", "content": "hi"}], "system": "", "model": "qwen-test", "surface": "chat"}).as_object().unwrap().iter()
                    .chain(body.as_object().unwrap().iter()).map(|(k, v)| (k.clone(), v.clone())).collect::<serde_json::Map<_, _>>().pipe_to_string())).unwrap();
            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let _ = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            seen.lock().unwrap().last().cloned().unwrap_or(Value::Null)
        }
    };

    // no level anywhere: the model's own
    let sent = ask(json!({"think": true})).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{sent}");
    assert!(sent.get("reasoning_effort").is_none());
    // the request's own level
    let sent = ask(json!({"think": true, "effort": "high"})).await;
    assert_eq!(sent["reasoning_effort"], "high");
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true, "reasoning_effort": "high"}));
    // thinking off sends no level
    let sent = ask(json!({"think": false, "effort": "high"})).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}));
    assert!(sent.get("reasoning_effort").is_none());
    // an effort of off is thinking off
    let sent = ask(json!({"think": true, "effort": "off"})).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}));

    // Settings' default, then the model's own override of it, then the request over both
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO nd_prefs (key, value) VALUES ('thinking_effort', 'medium') ON CONFLICT(key) DO UPDATE SET value = excluded.value", []).unwrap();
    assert_eq!(ask(json!({"think": true})).await["reasoning_effort"], "medium");
    db.execute("UPDATE app_settings SET ollama_model_overrides_json = ?1", [json!({"qwen-test": {"thinking_effort": "low"}}).to_string()]).unwrap();
    assert_eq!(ask(json!({"think": true})).await["reasoning_effort"], "low");
    assert_eq!(ask(json!({"think": true, "effort": "high"})).await["reasoning_effort"], "high");
    assert_eq!(ask(json!({"think": true, "effort": "default"})).await["reasoning_effort"], "low", "default = the model's override");
}

trait PipeToString { fn pipe_to_string(self) -> String; }
impl PipeToString for serde_json::Map<String, Value> {
    fn pipe_to_string(self) -> String { Value::Object(self).to_string() }
}
