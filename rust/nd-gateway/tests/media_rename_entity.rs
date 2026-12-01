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
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'test-key'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key) VALUES (?1, 'test-key')", [&url]).unwrap();
    }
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

#[tokio::test]
async fn a_long_page_is_read_in_pieces_once() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // a mock model that records what it is asked and names everything "Mock Name"
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = seen2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let user = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["content"].clone()).unwrap_or(Value::Null);
            seen.lock().unwrap().push(json!({"system": system, "user": user}));
            let answer = if system.contains("ONE piece") {
                "{\"things\":[{\"name\":\"Charcoal-Stag\",\"looks\":\"massive soot-pelted stag with mineral-veined antlers\"}]}"
            } else {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Charcoal-Stag Beside A Marked Tree\"}]}"
            };
            axum::Json(json!({"choices": [{"message": {"content": answer}}]}))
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
        db_path: dir.path().join("mr2.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-mr-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    image::RgbImage::new(8, 8).save(dir.path().join("uploads/IMG_0042.png")).unwrap();
    let long: String = (0..14).map(|i| format!("## Section {i}\n\n**Creature {i}**: {}\n\n", "A dark thing of the wood that hunts at night. ".repeat(30))).collect::<String>() + "**Charcoal-Stag**: massive stags with dark antlers.";
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'test-key'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key) VALUES (?1, 'test-key')", [&url]).unwrap();
    }
    let pics = json!([{"uid": "p1", "url": "/uploads/IMG_0042.png", "caption": "IMG_0042", "visible": true}]).to_string();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, media_images_json, created_at, updated_at)
                VALUES (901, 1, 'region', 'Blackwood', 'A cursed forest', ?2, 1, ?1, '2026-12-02 10:00:00.000000', '2026-12-02 10:00:00.000000')", rusqlite::params![pics, long]).unwrap();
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
    let digests = |seen: &Arc<Mutex<Vec<Value>>>| seen.lock().unwrap().iter().filter(|a| a["system"].as_str().unwrap_or("").contains("ONE piece")).count();
    let first = digests(&seen);
    assert!(first >= 3, "the long page is read in several pieces, one call each: {first}");
    let asked = seen.lock().unwrap().clone();
    let rename = asked.iter().rev().find(|a| !a["system"].as_str().unwrap_or("").contains("ONE piece")).unwrap();
    let prompt = rename["user"].to_string();
    assert!(prompt.contains("read piece by piece") && prompt.contains("Charcoal-Stag - massive soot-pelted stag with mineral-veined antlers"), "{prompt}");
    assert!(prompt.matches("Charcoal-Stag - massive").count() == 1, "the same thing from every piece is listed once");

    // the next batch of pictures of the same page does not read it again
    let req = Request::builder().method("POST").uri("/api/media-rename/suggest").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
        .body(Body::from(json!({"items": [{"kind": "image", "url": "/uploads/IMG_0042.png"}], "entity_id": 901}).to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(digests(&seen), first, "the glossary is kept");
}

#[test]
fn pictures_are_on_by_default_in_the_dialog() {
    let js = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/js/entity-media.js")).unwrap();
    assert!(js.contains("mk('Look at the pictures (best results; needs a vision model)', true"), "the picture is what tells the model which of the page's terms apply");
}

/// Two pictures of one page: each is described first, then named from the page, and a name the model repeats is asked for again.
#[tokio::test]
async fn pictures_are_described_first_and_names_are_not_reused() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = seen2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let user = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["content"].clone()).unwrap_or(Value::Null);
            let text = user.to_string();
            seen.lock().unwrap().push(json!({"system": system, "user": user}));
            let answer = if system.contains("describe pictures") {
                "A towering antlered stag stands in a foggy forest.".to_string()
            } else if text.contains("ALREADY USED") {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Bark-Mimic Owl\"}]}".to_string()
            } else {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Charcoal-Stag\"}]}".to_string()
            };
            axum::Json(json!({"choices": [{"message": {"content": answer}}]}))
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
        db_path: dir.path().join("mr3.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-mr3-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    for n in ["a", "b"] {
        image::RgbImage::new(8, 8).save(dir.path().join(format!("uploads/{n}.png"))).unwrap();
    }
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'test-key'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key) VALUES (?1, 'test-key')", [&url]).unwrap();
    }
    let pics = json!([{"uid": "p1", "url": "/uploads/a.png", "caption": "Pasted picture", "visible": true}, {"uid": "p2", "url": "/uploads/b.png", "caption": "Pasted picture 2", "visible": true}]).to_string();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, media_images_json, created_at, updated_at)
                VALUES (901, 1, 'region', 'Blackwood', 'A forest', '**Charcoal-Stag**: massive stags. **Bark-Mimic Owl**: silent owls.', 1, ?1, '2026-12-02 10:00:00.000000', '2026-12-02 10:00:00.000000')", [pics]).unwrap();
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let req = Request::builder().method("POST").uri("/api/media-rename/suggest").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
        .body(Body::from(json!({"items": [{"kind": "image", "url": "/uploads/a.png"}, {"kind": "image", "url": "/uploads/b.png"}], "entity_id": 901, "pictures": true, "taken": ["Blackwood Sap-Heart"]}).to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let text = String::from_utf8_lossy(&to_bytes(body, 1 << 20).await.unwrap()).to_string();
    assert_eq!(parts.status, StatusCode::OK, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    let names: Vec<&str> = out["results"].as_array().unwrap().iter().map(|r| r["new"].as_str().unwrap()).collect();
    assert_eq!(names, ["Charcoal-Stag", "Bark-Mimic Owl"], "the second picture was asked again when the model repeated itself: {text}");
    assert_eq!(out["results"][0]["seen"], "A towering antlered stag stands in a foggy forest.");
    assert_eq!(out["results"][1]["duplicate"], false);
    let asked = seen.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|a| a["system"].as_str().unwrap_or("").contains("describe pictures")).count(), 2, "each picture is described once");
    let naming: Vec<String> = asked.iter().filter(|a| a["system"].as_str().unwrap_or("").contains("rename media files")).map(|a| a["user"].to_string()).collect();
    assert!(naming.iter().all(|p| !p.contains("image_url")), "naming is text-only once the picture is described");
    assert!(naming[0].contains("what the picture shows (seen by looking at it): A towering antlered stag") && naming[0].contains("Blackwood Sap-Heart"), "{}", naming[0]);
    assert!(naming[1].contains("Charcoal-Stag") && naming[1].contains("do NOT reuse"), "the first picture's name is taken for the second: {}", naming[1]);
    assert_eq!(naming.len(), 3, "second picture asked twice: {}", naming.len());
}

/// Two pictures of one page: each is described first, then named from the page, and a name the model repeats is asked for again.

/// An AVIF picture (the image crate cannot decode it) reaches the model through ffmpeg. Skipped where ffmpeg is not installed.
#[tokio::test]
async fn an_avif_picture_is_read_through_ffmpeg() {
    if std::process::Command::new("ffmpeg").arg("-version").output().map(|o| !o.status.success()).unwrap_or(true) {
        eprintln!("ffmpeg is not installed: skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = seen2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let user = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["content"].clone()).unwrap_or(Value::Null);
            let text = user.to_string();
            seen.lock().unwrap().push(json!({"system": system, "user": user}));
            let answer = if system.contains("describe pictures") {
                "A towering antlered stag stands in a foggy forest.".to_string()
            } else if text.contains("ALREADY USED") {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Bark-Mimic Owl\"}]}".to_string()
            } else {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Charcoal-Stag\"}]}".to_string()
            };
            axum::Json(json!({"choices": [{"message": {"content": answer}}]}))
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
        db_path: dir.path().join("mr5.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-mr5-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    image::RgbImage::new(16, 16).save(dir.path().join("uploads/a.avif")).unwrap();
    image::RgbImage::new(8, 8).save(dir.path().join("uploads/b.png")).unwrap();
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'test-key'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key) VALUES (?1, 'test-key')", [&url]).unwrap();
    }
    let pics = json!([{"uid": "p1", "url": "/uploads/a.avif", "caption": "Pasted picture", "visible": true}, {"uid": "p2", "url": "/uploads/b.png", "caption": "Pasted picture 2", "visible": true}]).to_string();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, media_images_json, created_at, updated_at)
                VALUES (901, 1, 'region', 'Blackwood', 'A forest', '**Charcoal-Stag**: massive stags. **Bark-Mimic Owl**: silent owls.', 1, ?1, '2026-12-02 10:00:00.000000', '2026-12-02 10:00:00.000000')", [pics]).unwrap();
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let req = Request::builder().method("POST").uri("/api/media-rename/suggest").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
        .body(Body::from(json!({"items": [{"kind": "image", "url": "/uploads/a.avif"}, {"kind": "image", "url": "/uploads/b.png"}], "entity_id": 901, "pictures": true, "taken": ["Blackwood Sap-Heart"]}).to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let text = String::from_utf8_lossy(&to_bytes(body, 1 << 20).await.unwrap()).to_string();
    assert_eq!(parts.status, StatusCode::OK, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    let names: Vec<&str> = out["results"].as_array().unwrap().iter().map(|r| r["new"].as_str().unwrap()).collect();
    assert_eq!(names, ["Charcoal-Stag", "Bark-Mimic Owl"], "the second picture was asked again when the model repeated itself: {text}");
    assert_eq!(out["results"][0]["seen"], "A towering antlered stag stands in a foggy forest.");
    assert_eq!(out["results"][1]["duplicate"], false);
    let asked = seen.lock().unwrap().clone();
    assert_eq!(asked.iter().filter(|a| a["system"].as_str().unwrap_or("").contains("describe pictures")).count(), 2, "both pictures, the AVIF one too, were described");
    assert_eq!(out["results"][0]["seen"], "A towering antlered stag stands in a foggy forest.");
}

#[tokio::test]
async fn an_unreadable_picture_is_reported_not_silently_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let seen2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = seen2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let user = v["messages"].as_array().and_then(|m| m.last()).map(|m| m["content"].clone()).unwrap_or(Value::Null);
            let text = user.to_string();
            seen.lock().unwrap().push(json!({"system": system, "user": user}));
            let answer = if system.contains("describe pictures") {
                "A towering antlered stag stands in a foggy forest.".to_string()
            } else if text.contains("ALREADY USED") {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Bark-Mimic Owl\"}]}".to_string()
            } else {
                "{\"names\":[{\"id\":\"1\",\"name\":\"Charcoal-Stag\"}]}".to_string()
            };
            axum::Json(json!({"choices": [{"message": {"content": answer}}]}))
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
        db_path: dir.path().join("mr4.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-mr3-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    std::fs::write(dir.path().join("uploads/a.png"), b"this is not a picture").unwrap();
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'test-key'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key) VALUES (?1, 'test-key')", [&url]).unwrap();
    }
    let pics = json!([{"uid": "p1", "url": "/uploads/a.png", "caption": "Pasted picture", "visible": true}, {"uid": "p2", "url": "/uploads/b.png", "caption": "Pasted picture 2", "visible": true}]).to_string();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, media_images_json, created_at, updated_at)
                VALUES (901, 1, 'region', 'Blackwood', 'A forest', '**Charcoal-Stag**: massive stags. **Bark-Mimic Owl**: silent owls.', 1, ?1, '2026-12-02 10:00:00.000000', '2026-12-02 10:00:00.000000')", [pics]).unwrap();
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let req = Request::builder().method("POST").uri("/api/media-rename/suggest").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm)
        .body(Body::from(json!({"items": [{"kind": "image", "url": "/uploads/a.png"}], "entity_id": 901, "pictures": true}).to_string())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let text = String::from_utf8_lossy(&to_bytes(body, 1 << 20).await.unwrap()).to_string();
    assert_eq!(parts.status, StatusCode::OK, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert!(out["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().contains("Could not read the picture file")), "the dialog is told: {text}");
}
