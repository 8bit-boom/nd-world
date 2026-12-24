//! Shared setup for gateway integration tests: a temporary world, the GM signed in, extra users, a request helper and a mock Studio.
#![allow(dead_code)]
use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

pub struct TestApp {
    pub app: axum::Router,
    pub cfg: nd_gateway::Config,
    pub dir: tempfile::TempDir,
    pub gm: String,
}

/// Every route group the gateway serves; what `start` turns on.
pub const ALL_ROUTES: [&str; 9] = ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"];

pub async fn start(db_name: &str) -> TestApp {
    start_with(db_name, &ALL_ROUTES, "isolated-test-key").await
}

/// Like `start`, for a test that needs a smaller route set or its own secret key (what it asserts may depend on them).
pub async fn start_with(db_name: &str, routes: &[&str], secret_key: &str) -> TestApp {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    std::env::set_var("ND_PBKDF2_ITERATIONS", "1000");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(),
        static_dir: repo.join("static"),
        templates_dir: repo.join("assets/templates"),
        accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join(db_name),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: routes.iter().map(|s| s.to_string()).collect(),
        secret_key: Some(secret_key.into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let mut t = TestApp { app, cfg, dir, gm: String::new() };
    t.gm = login(&t, "gm@example.test", "isolated-test-password").await;
    t
}

pub fn add_user(t: &TestApp, id: i64, email: &str, role: &str) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let salt = [7u8; 16];
    let pw = format!("pw-{email}");
    let hash = format!(
        "{}${}",
        nd_gateway::auth::hex_pub(&salt),
        nd_gateway::auth::hex_pub(&nd_gateway::auth::pbkdf2_sha256_pub(pw.as_bytes(), &salt, nd_gateway::auth::iterations_pub()))
    );
    db.execute(
        "INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (?1, ?2, ?3, 'Test', 0, 0, 0)",
        rusqlite::params![id, email, hash],
    ).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, ?1, ?2)", rusqlite::params![id, role]).unwrap();
}

pub async fn login(t: &TestApp, email: &str, password: &str) -> String {
    let body = serde_json::json!({"email": email, "password": password});
    let (_, headers, _) = send(&t.app, "POST", "/api/login", "", Some(body), &[]).await;
    headers.get(header::SET_COOKIE).and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").to_string()).unwrap_or_default()
}

pub async fn send(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder().method(method).uri(path).header(header::ACCEPT, "application/json, text/event-stream");
    if !cookie.is_empty() { builder = builder.header(header::COOKIE, cookie); }
    for (k, v) in headers { builder = builder.header(*k, *v); }
    let req = match body {
        Some(b) => {
            let bytes = serde_json::to_vec(&b).unwrap();
            builder.header(header::CONTENT_TYPE, "application/json").header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap()
        }
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string())
}

/// A form post (`application/x-www-form-urlencoded`) with a raw body string.
pub async fn send_form(app: &axum::Router, path: &str, cookie: &str, body: &str) -> (StatusCode, HeaderMap, String) {
    let mut builder = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded").header(header::CONTENT_LENGTH, body.len());
    if !cookie.is_empty() { builder = builder.header(header::COOKIE, cookie); }
    let response = app.clone().oneshot(builder.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string())
}

pub async fn mock_studio(router: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://127.0.0.1:{port}")
}

pub fn point_ai_at(t: &TestApp, url: &str) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'qwen-test'", [url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'qwen-test')", [url]).unwrap();
    }
}

/// A multipart POST: text fields plus an optional file `(field name, filename, content type, bytes)`.
pub async fn send_multipart(app: &axum::Router, path: &str, cookie: &str, fields: &[(&str, &str)], file: Option<(&str, &str, &str, Vec<u8>)>) -> (StatusCode, HeaderMap, String) {
    let b = "ndtestboundary";
    let mut body: Vec<u8> = vec![];
    for (k, v) in fields {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").into_bytes());
    }
    if let Some((name, filename, ctype, bytes)) = file {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {ctype}\r\n\r\n").into_bytes());
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{b}--\r\n").into_bytes());
    let mut builder = Request::builder().method("POST").uri(path)
        .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}")).header(header::CONTENT_LENGTH, body.len());
    if !cookie.is_empty() { builder = builder.header(header::COOKIE, cookie); }
    let response = app.clone().oneshot(builder.body(Body::from(body)).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string())
}

/// Like `send_multipart`, with extra request headers (for example `Accept: application/json`).
pub async fn send_multipart_h(app: &axum::Router, path: &str, cookie: &str, fields: &[(&str, &str)], file: Option<(&str, &str, &str, Vec<u8>)>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
    let b = "ndtestboundary";
    let mut body: Vec<u8> = vec![];
    for (k, v) in fields {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").into_bytes());
    }
    if let Some((name, filename, ctype, bytes)) = file {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {ctype}\r\n\r\n").into_bytes());
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{b}--\r\n").into_bytes());
    let mut builder = Request::builder().method("POST").uri(path)
        .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}")).header(header::CONTENT_LENGTH, body.len());
    if !cookie.is_empty() { builder = builder.header(header::COOKIE, cookie); }
    for (k, v) in headers { builder = builder.header(*k, *v); }
    let response = app.clone().oneshot(builder.body(Body::from(body)).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string())
}

/// The rules and texts of one model request: the system message and the user messages, in order. (LM-09) A turn's source material, rules and question are in the
/// last user message; the earlier ones are the GM's plain messages.
#[allow(dead_code)]
pub fn prompt_of(sent: &serde_json::Value) -> String {
    sent["messages"].as_array().map(|a| a.iter().filter(|m| m["role"] != "assistant").filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n\n")).unwrap_or_default()
}
