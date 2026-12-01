//! Folders and tags on the Media tab: the GM files pictures and clips, the page shows the filing (to players too, for what they may see), and
//! only items that are on the entity can be filed.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string())
}

#[tokio::test]
async fn the_gm_files_media_and_the_page_shows_it() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("org.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-org-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let pics = json!([{"uid": "p1", "url": "/uploads/door.png", "caption": "Door", "visible": true}, {"uid": "p2", "url": "/uploads/secret.png", "caption": "Secret", "visible": false}]).to_string();
    db.execute("INSERT INTO entities (id, world_id, kind, name, visible_to_players, media_images_json, created_at, updated_at) VALUES (901, 1, 'location', 'Vault', 1, ?1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", [pics]).unwrap();
    db.execute("INSERT INTO audio_clips (id, world_id, name, file_url, visible_to_players, entity_id, created_at) VALUES (31, 1, 'Murmur', '/uploads/m.mp3', 1, 901, '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO audio_clips (id, world_id, name, file_url, visible_to_players, created_at) VALUES (32, 1, 'Loose', '/uploads/l.mp3', 1, '2026-12-01 10:00:00.000000')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-org-key", now));

    let url = "/api/entity/901/media/organize";
    let (status, _) = send(&app, "POST", url, &player, json!({"items": [{"kind": "image", "ref": "p1"}], "folder": "X"})).await;
    assert!(!status.is_success(), "players cannot file: {status}");
    let (status, _) = send(&app, "POST", url, &gm, json!({"items": [{"kind": "image", "ref": "p1"}]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "nothing to change");

    // file two items of the entity, and one that is not on it
    let (status, body) = send(&app, "POST", url, &gm, json!({"items": [{"kind": "image", "ref": "p1"}, {"kind": "audio", "ref": 31}, {"kind": "audio", "ref": 32}, {"kind": "image", "ref": "nope"}],
        "folder": " Scenes / Cellar ", "add_tags": "Door, night"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let st: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st["changed"], 2, "{body}");
    assert_eq!(st["pictures"][0]["folder"], "Scenes/Cellar");
    assert_eq!(st["pictures"][0]["tags"], json!(["Door", "night"]));
    assert_eq!(st["audio"][0]["folder"], "Scenes/Cellar");

    // more, then taking a tag off and replacing
    send(&app, "POST", url, &gm, json!({"items": [{"kind": "image", "ref": "p1"}], "add_tags": ["Key"], "remove_tags": "door"})).await;
    let (_, body) = send(&app, "POST", url, &gm, json!({"items": [{"kind": "audio", "ref": "31"}], "set_tags": ["ambient"], "folder": ""})).await;
    let st: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(st["pictures"][0]["tags"], json!(["night", "Key"]));
    assert_eq!(st["audio"][0]["tags"], json!(["ambient"]));
    assert_eq!(st["audio"][0]["folder"], "");

    // the page: the GM sees the filter, the data and the controls; a player sees the filing of what they may see, no controls
    let (status, page) = send(&app, "GET", "/entity/901", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("id=\"em-filter\"") && page.contains("data-em-folder=\"Scenes/Cellar\"") && page.contains("data-em-tags=\"night|Key\""), "GM page");
    assert!(page.contains("data-em-bulk=\"folder\"") && page.contains("data-em-act=\"organize\""));
    assert!(page.contains("entity-media-filter.js"));
    let (status, page) = send(&app, "GET", "/entity/901", &player, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(page.contains("data-em-folder=\"Scenes/Cellar\"") && page.contains("#night"), "players see the filing");
    assert!(!page.contains("data-em-bulk") && !page.contains("data-em-act=\"organize\"") && !page.contains("Secret"), "no controls, and the GM-only picture is not there");
}
