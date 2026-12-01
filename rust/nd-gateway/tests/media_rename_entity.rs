//! The AI rename of an entity's Media tab reads the page: the prompt a (mock) model receives names the entity and quotes its text.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[tokio::test]
async fn the_model_is_told_what_the_page_says() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // a mock model that records what it is asked and names everything "Mock Name"
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = seen2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let user = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["content"].clone()).unwrap_or(Value::Null);
            seen.lock().unwrap().push(json!({"system": v["messages"][0]["content"], "user": user}));
            axum::Json(json!({"choices": [{"message": {"content": "{\"names\":[{\"id\":\"1\",\"name\":\"Warded Cellar Door\"}]}"}}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    std::env::set_var("UNSLOTH_API_KEY", "test-key");
    std::env::set_var("UNSLOTH_URL", format!("http://127.0.0.1:{port}"));
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("mr.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-mr-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    image::RgbImage::new(8, 8).save(dir.path().join("uploads/IMG_0042.png")).unwrap();
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let pics = json!([{"uid": "p1", "url": "/uploads/IMG_0042.png", "caption": "IMG_0042", "visible": true}]).to_string();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, media_images_json, created_at, updated_at)
                VALUES (901, 1, 'location', 'Ironhold Vault', 'A dwarven bank under the mountain', 'The cellar door is warded with a rune of silence. Only the key opens it.', 1, ?1, '2026-12-02 10:00:00.000000', '2026-12-02 10:00:00.000000')", [pics]).unwrap();
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let req = Request::builder().method("POST").uri("/api/media-rename/suggest").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
        .body(Body::from(json!({"items": [{"kind": "image", "url": "/uploads/IMG_0042.png"}], "entity_id": 901, "preset": "descriptive"}).to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let text = String::from_utf8_lossy(&to_bytes(body, 1 << 20).await.unwrap()).to_string();
    assert_eq!(parts.status, StatusCode::OK, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(out["results"][0]["new"], "Warded Cellar Door", "{text}");
    let asked = seen.lock().unwrap().clone();
    let prompt = asked.iter().map(|a| a["user"].to_string()).collect::<Vec<_>>().join("\n");
    println!("PROMPT: {prompt}");
    assert!(prompt.contains("current name: IMG_0042"), "the caption, not the gallery name, is the current name: {prompt}");
    assert!(prompt.contains("Ironhold Vault") && prompt.contains("warded with a rune of silence") && prompt.contains("A dwarven bank"), "the page text reaches the model: {prompt}");
}

#[test]
fn pictures_are_on_by_default_in_the_dialog() {
    let js = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/js/entity-media.js")).unwrap();
    assert!(js.contains("mk('Look at the pictures (best results; needs a vision model)', true"), "the picture is what tells the model which of the page's terms apply");
}
