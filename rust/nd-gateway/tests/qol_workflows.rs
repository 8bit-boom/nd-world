//! Cross-page QoL workflows: recoverable drafts, complete search paging, bulk
//! media organization, repeat schedule candidates and named delete review.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(if body.is_null() {
            Body::empty()
        } else {
            Body::from(serde_json::to_vec(&body).unwrap())
        })
        .unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (
        parts.status,
        String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string(),
    )
}

async fn fixture() -> (tempfile::TempDir, nd_gateway::Config, axum::Router, String, String) {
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
        db_path: dir.path().join("qol.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "live", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-qol-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute(
        "INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'player@example.test', 'x', 'Pia', 0, 0, 0)",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    db.execute("INSERT INTO worlds (id, name, slug) VALUES (99, 'Other', 'other-world')", []).unwrap();
    db.execute("INSERT INTO audio_albums (id, world_id, name) VALUES (11, 1, 'Night music')", []).unwrap();
    db.execute("INSERT INTO audio_albums (id, world_id, name) VALUES (22, 99, 'Other world')", []).unwrap();
    db.execute(
        "INSERT INTO audio_clips (id, world_id, name, file_url, visible_to_players, created_at) VALUES
         (31, 1, 'Rain', '/uploads/rain.mp3', 1, '2026-12-01 10:00:00'),
         (32, 1, 'Fire', '/uploads/fire.mp3', 0, '2026-12-01 10:00:00'),
         (33, 99, 'Foreign', '/uploads/foreign.mp3', 1, '2026-12-01 10:00:00')",
        [],
    )
    .unwrap();
    db.execute("UPDATE worlds SET now_playing_url='/uploads/rain.mp3', now_playing_label='Rain' WHERE id=1", []).unwrap();
    db.execute("INSERT INTO video_albums (id, world_id, name) VALUES (12, 1, 'Scenes')", []).unwrap();
    db.execute(
        "INSERT INTO video_clips (id, world_id, name, file_url, visible_to_players, created_at) VALUES
         (41, 1, 'Gate', '/uploads/gate.mp4', 0, '2026-12-01 10:00:00'),
         (42, 1, 'Hall', '/uploads/hall.mp4', 1, '2026-12-01 10:00:00')",
        [],
    )
    .unwrap();
    for id in 1000..1030 {
        db.execute(
            "INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players) VALUES (?1, 1, 'location', ?2, 'QOL paging marker', 1)",
            rusqlite::params![id, format!("QolUniquePaging {id}")],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players) VALUES
         (2000, 1, 'location', 'Public shell', '', '[gmonly]qolsecret[/gmonly]', 1),
         (2001, 1, 'location', 'qolsecret hidden place', '', '', 0)",
        [],
    )
    .unwrap();
    for id in 3000..3030 {
        db.execute(
            "INSERT INTO quests (id, world_id, title, summary, body, status) VALUES (?1, 1, ?2, 'Unique quest search', '', 'active')",
            rusqlite::params![id, format!("QolQuestPaging {id}")],
        )
        .unwrap();
    }
    drop(db);

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#))
        .unwrap();
    let gm = app
        .clone()
        .oneshot(login)
        .await
        .unwrap()
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-qol-key", now));
    (dir, cfg, app, gm, player)
}

#[tokio::test]
async fn media_bulk_changes_only_this_world_and_respects_permissions() {
    let (_dir, cfg, app, gm, player) = fixture().await;
    let (status, body) = call(
        &app,
        "POST",
        "/api/audio/bulk-organize",
        &player,
        json!({"ids": [31], "album_id": 11}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let (status, body) = call(
        &app,
        "POST",
        "/api/audio/bulk-organize",
        &gm,
        json!({"ids": [31, 32, 33], "album_id": 11, "visible_to_players": false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(out["updated"], 2);

    let (status, body) = call(
        &app,
        "POST",
        "/api/audio/bulk-organize",
        &gm,
        json!({"ids": [31], "album_id": 22}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let rows: Vec<(i64, Option<i64>, i64)> = {
        let mut st = db
            .prepare("SELECT id, album_id, visible_to_players FROM audio_clips WHERE id IN (31,32,33) ORDER BY id")
            .unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    assert_eq!(rows, vec![(31, Some(11), 0), (32, Some(11), 0), (33, None, 1)]);
    let playing: Option<String> = db.query_row("SELECT now_playing_url FROM worlds WHERE id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(playing, None, "hiding the broadcast clip clears now-playing");

    let (status, body) = call(
        &app,
        "POST",
        "/api/video/bulk-organize",
        &gm,
        json!({"ids": [41,42], "album_id": 12, "visible_to_players": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn search_paginates_without_repeating_entities() {
    let (_dir, _cfg, app, gm, player) = fixture().await;
    let (status, first) = call(&app, "GET", "/search?q=QolUniquePaging", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(first.contains("30 total match(es) found"), "{first}");
    assert!(first.contains("page=2"));
    let (status, second) = call(&app, "GET", "/search?q=QolUniquePaging&page=2", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let first_count = (1000..1030).filter(|id| first.contains(&format!("/entity/{id}"))).count();
    let second_ids: Vec<i64> = (1000..1030).filter(|id| second.contains(&format!("/entity/{id}"))).collect();
    assert_eq!(first_count, 25);
    assert_eq!(second_ids.len(), 5);
    assert!(second_ids.iter().all(|id| !first.contains(&format!("/entity/{id}"))), "pages overlap");

    let (status, secret) = call(&app, "GET", "/search?q=qolsecret", &player, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!secret.contains("/entity/2000") && !secret.contains("/entity/2001"), "player search leaked a hidden match");
    assert!(!secret.contains("total match(es) found"), "secret-only and hidden counts must not be exposed");

    let (status, quest_first) = call(&app, "GET", "/search?q=QolQuestPaging", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(quest_first.contains("30 total match(es) found"), "{quest_first}");
    assert!(quest_first.contains("page=2"));
    let (status, quest_second) = call(&app, "GET", "/search?q=QolQuestPaging&page=2", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let first_quests = (3000..3030).filter(|id| quest_first.contains(&format!("/quests/{id}"))).count();
    let second_quests = (3000..3030).filter(|id| quest_second.contains(&format!("/quests/{id}"))).count();
    assert_eq!((first_quests, second_quests), (25, 5));
}

#[tokio::test]
async fn all_qol_controls_are_rendered_and_repeat_math_keeps_local_time() {
    let (_dir, _cfg, app, gm, _player) = fixture().await;
    for (path, needle) in [
        ("/new?kind=location", "entity-draft.js"),
        ("/audio", "data-media-bulk=\"audio\""),
        ("/video", "data-media-bulk=\"video\""),
        ("/schedule", "schedule-repeat.js"),
        ("/kind/location?view=table", "entity-bulk-delete.js"),
    ] {
        let (status, page) = call(&app, "GET", path, &gm, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(page.contains(needle), "{path} did not contain {needle}");
    }

    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = r#"
      const r = require(process.argv[1]);
      const weekly = r.repeatedValues("2026-03-22T19:00", 1, 4);
      if (weekly.join("|") !== "2026-03-22T19:00|2026-03-29T19:00|2026-04-05T19:00|2026-04-12T19:00") throw new Error(weekly.join("|"));
      let removed = false;
      const generated = { remove() { removed = true; } };
      const first = { value: "2026-05-01T19:00" };
      const added = [];
      global.document = { readyState: "loading", addEventListener() {}, getElementById(id) {
        if (id === "sch-repeat-interval") return { value: "1" };
        if (id === "sch-repeat-count") return { value: "4" };
        return { textContent: "" };
      }};
      r.addGeneratedRows({
        querySelector(selector) { return selector === "input" ? first : null; },
        querySelectorAll(selector) {
          if (selector === '[data-schedule-generated="1"]') return [generated];
          return [first];
        },
        dispatchEvent(event) { added.push(event.detail.value); }
      });
      if (!removed || added.length !== 3) throw new Error("stale generated dates were not replaced");
      const d = require(process.argv[2]);
      const field = { name: "summary", type: "text", value: "old", checked: false, disabled: false, dispatchEvent() {} };
      const secret = { name: "code", type: "password", autocomplete: "one-time-code", value: "123456", checked: false, disabled: false };
      const form = { elements: [field, secret] };
      const saved = d.snapshot(form);
      if (saved.length !== 1) throw new Error("sensitive draft fields were captured");
      field.value = "new";
      d.applySnapshot(form, saved);
      if (field.value !== "old") throw new Error("draft snapshot did not restore");
    "#;
    let status = std::process::Command::new("node")
        .env("TZ", "Europe/Berlin")
        .arg("-e")
        .arg(script)
        .arg(repo.join("static/js/schedule-repeat.js"))
        .arg(repo.join("static/js/entity-draft.js"))
        .status()
        .unwrap();
    assert!(status.success());
}
