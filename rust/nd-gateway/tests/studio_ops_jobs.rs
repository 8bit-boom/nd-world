//! Studio operations (GGUF export, audio, chat-model load) are listed on the Background Jobs page's feed for the GM, for 24 hours.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

#[tokio::test]
async fn studio_operations_are_listed_in_live_jobs() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("ops.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("CREATE TABLE IF NOT EXISTS studio_ops (id TEXT PRIMARY KEY, kind TEXT NOT NULL DEFAULT 'export', state TEXT NOT NULL, json TEXT NOT NULL, updated_at INTEGER NOT NULL)", []).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let put = |v: Value, at: i64| {
        db.execute("INSERT INTO studio_ops (id, state, json, updated_at) VALUES (?1, ?2, ?3, ?4)", rusqlite::params![v["id"].as_str().unwrap(), v["state"].as_str().unwrap(), v.to_string(), at]).unwrap();
    };
    put(json!({"id": "ndx-done", "state": "done", "checkpoint_path": "/outputs/run1/checkpoint-100", "message": "Exported.", "started_at": now - 120}), now);
    put(json!({"id": "nda-run", "kind": "audio", "state": "running", "workflow": "music", "message": "Studio is making the audio", "started_at": now - 30}), now);
    put(json!({"id": "ndc-old", "kind": "chat_load", "state": "failed", "model": "unsloth/x", "message": "old", "started_at": now - 3 * 86400}), now - 3 * 86400);
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let studio_rows = |resp: axum::response::Response| async move {
        if resp.status() != StatusCode::OK { return vec![]; }
        let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null);
        v["jobs"].as_array().cloned().unwrap_or_default().into_iter().filter(|j| j["key"].as_str().is_some_and(|k| k.starts_with("s:"))).collect::<Vec<Value>>()
    };
    let req = Request::builder().uri("/api/live-jobs").header(header::COOKIE, gm).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let rows = studio_rows(resp).await;
    assert_eq!(rows.len(), 2, "{rows:?}");
    let by = |k: &str| rows.iter().find(|r| r["key"] == k).unwrap_or_else(|| panic!("{k} in {rows:?}")).clone();
    let export = by("s:ndx-done");
    assert_eq!((export["label"].as_str(), export["status"].as_str(), export["detail"].as_str()), (Some("Studio: export to GGUF"), Some("done"), Some("checkpoint-100")));
    let audio = by("s:nda-run");
    assert_eq!((audio["label"].as_str(), audio["status"].as_str()), (Some("Studio: audio (music)"), Some("interrupted")));
    assert!(audio["error"].as_str().unwrap().contains("making this audio"), "{audio}");
    assert_eq!(audio["source"], "studio");
    assert_eq!(audio["can_cancel"], false);

    // not a GM: no Studio rows
    let anon = app.oneshot(Request::builder().uri("/api/live-jobs").body(Body::empty()).unwrap()).await.unwrap();
    assert!(studio_rows(anon).await.is_empty());
}
