//! Map events end to end: the GM writes a script, a player runs it through the real routes.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    if !cookie.is_empty() {
        req = req.header(header::COOKIE, cookie);
    }
    let body = if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
    (parts.status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

const GUARD: &str = "page\nsay Guard: Halt! Who goes there?\nchoice What do you do?\n  option Offer a bribe if has:Gold coin\n    take Gold coin\n    say Guard: Hm.\n  option Sneak past\n    check d20+2 vs 12 Stealth\n      success\n        say You slip by.\n      failure\n        say Guard: Hey!\n";

#[tokio::test]
async fn a_player_runs_a_gm_authored_event_with_reach_ownership_replay_and_items() {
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
        db_path: dir.path().join("events.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-events-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let gm_id: i64 = db.query_row("SELECT id FROM users WHERE email = 'gm@example.test'", [], |r| r.get(0)).unwrap_or(1);
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let elements = json!([
        {"id": "guard", "type": "token", "x": 500.0, "y": 500.0, "r": 20.0, "label": "Guard"},
        {"id": "stash", "type": "pin", "x": 480.0, "y": 520.0, "label": "Stash", "hidden": true},
        {"id": "pc-near", "type": "token", "pc_id": 10, "x": 560.0, "y": 500.0, "r": 20.0},
        {"id": "pc-far", "type": "token", "pc_id": 11, "x": 1900.0, "y": 1400.0, "r": 20.0},
        {"id": "pc-gm", "type": "token", "pc_id": 12, "x": 520.0, "y": 500.0, "r": 20.0},
    ]);
    db.execute(
        "INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json)
         VALUES (1, 'Gate', 'gate', 0, 2000, 1500, 'dark', ?1, 'none', '{}')", [elements.to_string()]).unwrap();
    for (id, owner, gear) in [(10, 50, "[]"), (11, 50, "[]"), (12, gm_id, "[]")] {
        db.execute("INSERT INTO player_characters (id, world_id, name, owner_user_id, equipment_json) VALUES (?1, 1, 'C', ?2, ?3)", rusqlite::params![id, owner, gear]).unwrap();
    }
    drop(db);

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = axum::http::Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let resp = app.clone().oneshot(login).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let gm = resp.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-events-key", now));
    let base = "/api/maps/schematic/gate";

    // The GM's script is checked: a mistake names its line.
    let (status, body) = call(&app, "POST", &format!("{base}/events/guard"), &gm, json!({"script": "say hi\n  say oops"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["detail"].as_str().unwrap().contains("line 2"), "{body}");
    let (status, _) = call(&app, "POST", &format!("{base}/events/ghost"), &gm, json!({"script": "say hi"})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, "POST", &format!("{base}/events/guard"), &gm, json!({"script": GUARD})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &format!("{base}/events/stash"), &gm, json!({"script": "give Rope x2\nset opened\nsay You find a rope."})).await;
    assert_eq!(status, StatusCode::OK);
    // A player cannot write events.
    let (status, _) = call(&app, "POST", &format!("{base}/events/guard"), &player, json!({"script": "say hi"})).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{status}");

    // The player sees the Guard, not the hidden stash.
    let (status, body) = call(&app, "GET", &format!("{base}/event-targets"), &player, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = body["targets"].as_array().unwrap().iter().map(|t| t["element_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["guard"], "{body}");
    // ... and cannot read scripts.
    let (status, _) = call(&app, "GET", &format!("{base}/events"), &player, Value::Null).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{status}");

    // Reach, ownership and the character are enforced.
    let (status, _) = call(&app, "POST", &format!("{base}/events/guard/start"), &player, json!({"character_id": 11})).await;
    assert_eq!(status, StatusCode::CONFLICT, "too far away");
    let (status, _) = call(&app, "POST", &format!("{base}/events/guard/start"), &player, json!({"character_id": 12})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "someone else's character");
    let (status, _) = call(&app, "POST", &format!("{base}/events/guard/start"), &player, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a player must name a character");
    let (status, _) = call(&app, "POST", &format!("{base}/events/stash/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a hidden element is not there for a player");

    // The conversation: say -> choice (the bribe is hidden: no coin) -> check -> say -> end.
    let (status, n1) = call(&app, "POST", &format!("{base}/events/guard/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(status, StatusCode::OK, "{n1}");
    assert_eq!(n1["type"], "say");
    assert_eq!(n1["who"], "Guard");
    let session = n1["session"].as_str().unwrap().to_string();
    let adv = format!("{base}/events/session/{session}/advance");
    let (status, n2) = call(&app, "POST", &adv, &player, json!({"seq": 1})).await;
    assert_eq!(status, StatusCode::OK, "{n2}");
    assert_eq!(n2["type"], "choice");
    let labels: Vec<&str> = n2["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["Sneak past"]);
    // Out of step and not-offered answers are refused; someone else cannot use the session.
    let (status, _) = call(&app, "POST", &adv, &player, json!({"seq": 7, "choice": 1})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(&app, "POST", &adv, &player, json!({"seq": 2, "choice": 0})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the bribe was never offered");
    let (status, _) = call(&app, "POST", &adv, &gm, json!({"seq": 2, "choice": 1})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "another user's conversation");
    let (status, n3) = call(&app, "POST", &adv, &player, json!({"seq": 2, "choice": 1})).await;
    assert_eq!(status, StatusCode::OK, "{n3}");
    assert_eq!(n3["type"], "say");
    assert!(n3["notes"][0].as_str().unwrap().starts_with("Stealth: rolled"), "{n3}");
    // The same answer sent again (a retry) returns the same node and does not roll again.
    let (_, again) = call(&app, "POST", &adv, &player, json!({"seq": 2, "choice": 1})).await;
    assert_eq!(again, n3);
    let (status, n4) = call(&app, "POST", &adv, &player, json!({"seq": 3})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(n4["type"], "end");
    let (status, _) = call(&app, "POST", &adv, &player, json!({"seq": 4})).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "the conversation is over");

    // Items and flags: the GM (any character, any distance) opens the stash.
    let (status, n) = call(&app, "POST", &format!("{base}/events/stash/start"), &gm, json!({"character_id": 12})).await;
    assert_eq!(status, StatusCode::OK, "{n}");
    assert_eq!(n["type"], "say");
    assert_eq!(n["notes"][0], "You receive Rope x2");
    let session = n["session"].as_str().unwrap().to_string();
    let (_, end) = call(&app, "POST", &format!("{base}/events/session/{session}/advance"), &gm, json!({"seq": 1})).await;
    assert_eq!(end["type"], "end");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let gear: Value = serde_json::from_str(&db.query_row("SELECT equipment_json FROM player_characters WHERE id = 12", [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    assert_eq!(gear[0]["name"], "Rope");
    assert_eq!(gear[0]["qty"], 2);
    let (_, listing) = call(&app, "GET", &format!("{base}/events"), &gm, Value::Null).await;
    assert_eq!(listing["flags"]["opened"], 1);
    assert_eq!(listing["events"].as_array().unwrap().len(), 2);
    let (status, cleared) = call(&app, "POST", &format!("{base}/events/flags/reset"), &gm, json!({"flag": "opened"})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(cleared["flags"].as_object().unwrap().is_empty());
}
