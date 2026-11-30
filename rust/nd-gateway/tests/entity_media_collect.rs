//! The Media tab's "move the media written in the text onto the tab": pictures, audio and video embedded in the overview and the notes are kept on
//! the entity and taken out of the text, with what cannot move left where it is.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn post(app: &axum::Router, path: &str, cookie: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(Body::from(serde_json::to_vec(&body).unwrap())).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    (parts.status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn text_media_moves_onto_the_tab() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(),
        static_dir: repo.join("static"),
        templates_dir: repo.join("assets/templates"),
        accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("collect.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-collect-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let body = "The vault.\n\n![Front door](/uploads/door.png)\n\n[gmonly]![Secret room](/uploads/secret.png)[/gmonly]\n\n![Theme](/uploads/theme.mp3 \"audio\")\n\n![Elsewhere](/uploads/other.mp3 \"audio\")\n\n![Pasted](data:image/png;base64,AAAA)\n\nThe end.";
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'location', 'Vault', ?1, 1, '2026-11-30 10:00:00.000000', '2026-11-30 10:00:00.000000')", [body]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, visible_to_players, created_at, updated_at) VALUES (802, 1, 'location', 'Other', 1, '2026-11-30 10:00:00.000000', '2026-11-30 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO entity_notes (entity_id, content, visible_to_players, created_at) VALUES (801, 'Seen: <img src=\"/uploads/note.jpg\" alt=\"Note picture\"> and <video controls src=\"/uploads/clip.mp4\"></video>', 1, '2026-11-30 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, created_at) VALUES (1, 'Theme', '/uploads/theme.mp3', 1, '2026-11-30 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, entity_id, created_at) VALUES (1, 'Elsewhere', '/uploads/other.mp3', 1, 802, '2026-11-30 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO video_clips (world_id, name, file_url, visible_to_players, created_at) VALUES (1, 'Clip', '/uploads/clip.mp4', 0, '2026-11-30 10:00:00.000000')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-collect-key", now));

    let (status, _) = post(&app, "/api/entity/801/media/collect", &player, json!({})).await;
    assert!(!status.is_success(), "players cannot: {status}");

    // A look first: nothing changes.
    let (status, dry) = post(&app, "/api/entity/801/media/collect", &gm, json!({"dry_run": true})).await;
    assert_eq!(status, StatusCode::OK, "{dry}");
    assert_eq!(dry["moved"], json!({"pictures": 3, "audio": 1, "video": 1, "already_on_tab": 0}), "{dry}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let still: String = db.query_row("SELECT body FROM entities WHERE id = 801", [], |r| r.get(0)).unwrap();
    assert!(still.contains("door.png"), "a dry run writes nothing");

    // The move.
    let (status, out) = post(&app, "/api/entity/801/media/collect", &gm, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["moved"]["pictures"], 3);
    let skipped: Vec<String> = out["skipped"].as_array().unwrap().iter().map(|s| format!("{}:{}", s["kind"].as_str().unwrap(), s["reason"].as_str().unwrap())).collect();
    assert_eq!(skipped, ["audio:already on another page", "image:not a file of this app"], "{out}");
    let (body_after, pics): (String, String) = db.query_row("SELECT body, media_images_json FROM entities WHERE id = 801", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(!body_after.contains("door.png") && !body_after.contains("secret.png") && !body_after.contains("theme.mp3"), "{body_after}");
    assert!(body_after.contains("other.mp3") && body_after.contains("data:image/png"), "what cannot move stays: {body_after}");
    assert!(body_after.contains("The vault.") && body_after.contains("The end."));
    let pics: Vec<Value> = serde_json::from_str(&pics).unwrap();
    let by = |u: &str| pics.iter().find(|p| p["url"] == u).unwrap_or_else(|| panic!("{u} in {pics:?}")).clone();
    assert_eq!(by("/uploads/door.png")["caption"], "Front door");
    assert_eq!(by("/uploads/door.png")["visible"], true, "players could see it in the text");
    assert_eq!(by("/uploads/secret.png")["visible"], false, "it was in a GM-only block");
    assert_eq!(by("/uploads/note.jpg")["caption"], "Note picture");
    let note: String = db.query_row("SELECT content FROM entity_notes WHERE entity_id = 801", [], |r| r.get(0)).unwrap();
    assert!(!note.contains("note.jpg") && !note.contains("clip.mp4"), "{note}");
    let on: i64 = db.query_row("SELECT entity_id FROM audio_clips WHERE file_url = '/uploads/theme.mp3'", [], |r| r.get(0)).unwrap();
    assert_eq!(on, 801);
    let on: i64 = db.query_row("SELECT entity_id FROM video_clips WHERE file_url = '/uploads/clip.mp4'", [], |r| r.get(0)).unwrap();
    assert_eq!(on, 801);
    assert_eq!(out["state"]["pictures"].as_array().unwrap().len(), 3);

    // Again: nothing left to move.
    let (_, again) = post(&app, "/api/entity/801/media/collect", &gm, json!({})).await;
    assert_eq!(again["moved"], json!({"pictures": 0, "audio": 0, "video": 0, "already_on_tab": 0}), "{again}");
}
