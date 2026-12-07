//! Exporting a fine-tune to GGUF through Studio: checkpoint load, then export, with the operation's state kept for the page; one at a time; cancel by operation id.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[tokio::test]
async fn an_export_loads_the_checkpoint_then_exports_and_reports_its_state() {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 20).await.unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            s.lock().unwrap().push((path.clone(), body.clone()));
            let j = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            match path.as_str() {
                "/v1/models" => j(json!({"data": [{"id": "m"}]})),
                "/api/export/load-checkpoint" => j(json!({"success": true, "message": "loaded"})),
                "/api/export/export/gguf" => { tokio::time::sleep(std::time::Duration::from_millis(700)).await; j(json!({"success": true, "message": "Exported", "details": {"files": ["m-Q4_K_M.gguf"]}})) }
                "/api/export/cancel" => j(json!({"success": true, "message": "cancelled"})),
                _ => axum::response::Response::builder().status(404).body(Body::empty()).unwrap(),
            }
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
    let get = |path: String| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let req = Request::builder().uri(path).header(header::COOKIE, gm).body(Body::empty()).unwrap();
            serde_json::from_slice::<Value>(&to_bytes(app.oneshot(req).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null)
        }
    };
    // bad input is refused here with a hint
    let (st, v) = post("/api/ai/unsloth/export/start", json!({"checkpoint_path": "", "save_directory": "/x"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    let (st, v) = post("/api/ai/unsloth/export/start", json!({"checkpoint_path": "/c", "save_directory": "/x", "quantization_method": "Q4;rm"})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");

    let (st, v) = post("/api/ai/unsloth/export/start", json!({"checkpoint_path": "/runs/ck-1", "save_directory": "/exports/m", "quantization_method": ["Q4_K_M", "Q8_0"], "max_seq_length": 4096})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    // a second one while this runs is refused (Studio has one export worker)
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let (st, _) = post("/api/ai/unsloth/export/start", json!({"checkpoint_path": "/runs/ck-2", "save_directory": "/exports/n"})).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let mut state = Value::Null;
    for _ in 0..60 {
        state = get(format!("/api/ai/unsloth/export/op?id={id}")).await;
        if state["state"] == "done" || state["state"] == "failed" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(state["state"], "done", "{state}");
    assert_eq!(state["details"]["files"], json!(["m-Q4_K_M.gguf"]));
    let calls = seen.lock().unwrap().clone();
    let load = calls.iter().find(|c| c.0 == "/api/export/load-checkpoint").unwrap();
    assert_eq!((load.1["checkpoint_path"].as_str(), load.1["max_seq_length"].as_i64()), (Some("/runs/ck-1"), Some(4096)), "{:?}", load.1);
    let exp = calls.iter().find(|c| c.0 == "/api/export/export/gguf").unwrap();
    assert_eq!((exp.1["expected_checkpoint"].as_str(), exp.1["quantization_method"].clone()), (Some("/runs/ck-1"), json!(["Q4_K_M", "Q8_0"])), "the export is pinned to the loaded checkpoint: {:?}", exp.1);
    assert!(exp.1["op_id"].as_str().unwrap().starts_with(&id));

    // a row left "running" by a process that is gone (nd-world restarted) is shown as interrupted, and does not block a new export
    let stale = json!({"id": "ndx-stale", "state": "exporting", "message": "x", "current_op": "ndx-stale-gguf"}).to_string();
    rusqlite::Connection::open(&cfg.db_path).unwrap().execute("INSERT INTO studio_ops (id, state, json, updated_at) VALUES ('ndx-stale', 'exporting', ?1, 1)", [&stale]).unwrap();
    let v = get("/api/ai/unsloth/export/op?id=ndx-stale".into()).await;
    assert_eq!(v["state"], "interrupted", "{v}");
    assert!(v["message"].as_str().unwrap().contains("restarted"), "{v}");
    let v = get("/api/ai/unsloth/export/op".into()).await;
    assert!(v["ops"].as_array().unwrap().len() >= 2, "the ledger lists past exports: {v}");
    // an id nd-world does not know says so
    let v = get("/api/ai/unsloth/export/op?id=nope".into()).await;
    assert_eq!(v["state"], "unknown");
    // cancelling something not running is refused
    let (st, _) = post("/api/ai/unsloth/export/cancel", json!({"id": id})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
