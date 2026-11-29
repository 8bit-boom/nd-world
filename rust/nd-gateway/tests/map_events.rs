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

#[tokio::test]
async fn touch_traps_show_hide_log_counters_and_floor_teleport() {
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
        db_path: dir.path().join("touch.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-touch-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    db.execute("INSERT INTO player_characters (id, world_id, name, owner_user_id, equipment_json) VALUES (10, 1, 'Pia the Bold', 50, '[]')", []).unwrap();
    let pc_at = |x: f64, y: f64| json!({"id": "pc10", "type": "token", "pc_id": 10, "x": x, "y": y, "r": 20.0});
    let ground = |pc: Value| json!([
        {"id": "trap", "type": "pin", "x": 800.0, "y": 800.0, "hidden": true},
        {"id": "chest", "type": "pin", "x": 300.0, "y": 900.0, "hidden": true, "label": "Chest"},
        {"id": "stairs", "type": "pin", "x": 100.0, "y": 100.0, "label": "Stairs"},
        {"id": "pit", "type": "pin", "x": 600.0, "y": 600.0, "hidden": true},
        {"id": "ambush", "type": "pin", "x": 160.0, "y": 140.0, "hidden": true},
        {"id": "board", "type": "pin", "x": 100.0, "y": 260.0, "label": "Notice board"},
        {"id": "vendor", "type": "pin", "x": 100.0, "y": 200.0, "label": "Vendor"},
        {"id": "hall", "type": "rect", "x": 1200.0, "y": 200.0, "w": 300.0, "h": 200.0},
        pc,
    ]);
    db.execute("INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json)
                VALUES (1, 'Ground', 'ground', 0, 2000, 1500, 'dark', ?1, 'none', '{}')", [ground(pc_at(100.0, 140.0)).to_string()]).unwrap();
    db.execute("INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json)
                VALUES (1, 'Upper', 'upper', 0, 2000, 1500, 'dark', '[]', 'none', '{}')", []).unwrap();
    let gid: i64 = db.query_row("SELECT id FROM schematics WHERE slug = 'ground'", [], |r| r.get(0)).unwrap();
    let uid: i64 = db.query_row("SELECT id FROM schematics WHERE slug = 'upper'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO schematic_floors (schematic_id, world_id, group_id, floor_order, label) VALUES (?1, 1, 'ground', 1, 'Ground')", [gid]).unwrap();
    db.execute("INSERT INTO schematic_floors (schematic_id, world_id, group_id, floor_order, label) VALUES (?1, 1, 'ground', 2, 'Upper')", [uid]).unwrap();
    // Moving the player's token changes only the token: what an event did to the map (show chest) must survive.
    let set_ground = |pc: Value| {
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        let raw: String = db.query_row("SELECT elements_json FROM schematics WHERE id = ?1", [gid], |r| r.get(0)).unwrap();
        let mut elements: Vec<Value> = serde_json::from_str(&raw).unwrap();
        elements.retain(|e| e["pc_id"] != 10);
        elements.push(pc);
        db.execute("UPDATE schematics SET elements_json = ?1 WHERE id = ?2", rusqlite::params![Value::Array(elements).to_string(), gid]).unwrap();
    };

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let resp = app.clone().oneshot(login).await.unwrap();
    let gm = resp.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-touch-key", now));
    let base = "/api/maps/schematic/ground";

    // A script that uses the new steps is checked like any other.
    let trap = "page\nlog Pia tripped the wire\nadd traps\nshow chest\nsay Click! Something clicked open nearby.\n\npage if flag:traps>=1\nsay The wire is already cut.";
    let (status, _) = call(&app, "POST", &format!("{base}/events/trap"), &gm, json!({"script": trap, "trigger": "touch"})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &format!("{base}/events/chest"), &gm, json!({"script": "say Chest: Locked tight."})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &format!("{base}/events/stairs"), &gm, json!({"script": "teleport upper 300 300"})).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, "POST", &format!("{base}/events/trap"), &gm, json!({"script": "say x", "trigger": "bogus"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The trap is a secret: not offered to the player, and clicking is no way to spring it.
    let (_, targets) = call(&app, "GET", &format!("{base}/event-targets"), &player, Value::Null).await;
    let ids: Vec<&str> = targets["targets"].as_array().unwrap().iter().map(|t| t["element_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["stairs"], "no trap, and the chest is still hidden: {targets}");
    let (status, _) = call(&app, "POST", &format!("{base}/events/trap/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Far from the trap: nothing happens. Walk into it: it springs once, and not again while standing there.
    let (_, none) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(none["triggered"], false);
    set_ground(pc_at(790.0, 800.0));
    let (status, hit) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(status, StatusCode::OK, "{hit}");
    assert_eq!(hit["type"], "say", "{hit}");
    assert!(hit["text"].as_str().unwrap().contains("Click"));
    let (_, again) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(again["triggered"], false, "still standing on it");
    // Away and back: the second page (flag traps>=1) runs.
    set_ground(pc_at(100.0, 140.0));
    call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    set_ground(pc_at(795.0, 805.0));
    let (_, second) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert!(second["text"].as_str().unwrap().contains("already cut"), "{second}");
    // Someone else's character cannot be walked into a trap.
    let (status, _) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 999})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Its effects: the log (GM only), the counter, the chest now visible.
    let (_, listing) = call(&app, "GET", &format!("{base}/events"), &gm, Value::Null).await;
    assert_eq!(listing["flags"]["traps"], 1);
    assert_eq!(listing["log"][0]["text"], "Pia tripped the wire");
    assert_eq!(listing["log"][0]["character"], "Pia the Bold");
    let (_, targets) = call(&app, "GET", &format!("{base}/event-targets"), &player, Value::Null).await;
    let ids: Vec<&str> = targets["targets"].as_array().unwrap().iter().map(|t| t["element_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["chest", "stairs"], "{targets}");

    // A drawn area is a region trigger: entered when the token's centre is inside it, and it works a locked door.
    rusqlite::Connection::open(&cfg.db_path).unwrap().execute(
        "UPDATE schematics SET walls_json = ?1 WHERE id = ?2",
        rusqlite::params![json!([{"id": "w1", "kind": "door", "state": "closed", "locked": true, "pts": [[1200, 150], [1300, 150]]}]).to_string(), gid]).unwrap();
    let (_, listing) = call(&app, "GET", &format!("{base}/events"), &gm, Value::Null).await;
    assert_eq!(listing["doors"][0]["id"], "w1");
    assert_eq!(listing["doors"][0]["locked"], true);
    let (status, _) = call(&app, "POST", &format!("{base}/events/hall"), &gm, json!({"script": "door w1 open\ndoor w1 unlock\ndoor w1 open\ndoor nope open\nsay The hall door swings open.", "trigger": "touch"})).await;
    assert_eq!(status, StatusCode::OK);
    set_ground(pc_at(1190.0, 300.0));   // beside the area, not in it
    let (_, edge) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(edge["triggered"], false, "{edge}");
    set_ground(pc_at(1300.0, 300.0));   // inside
    let (_, region) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(region["type"], "say", "{region}");
    let notes: Vec<&str> = region["notes"].as_array().unwrap().iter().map(|n| n.as_str().unwrap()).collect();
    assert_eq!(notes, ["It is locked.", "(no door named nope on this map)"], "{region}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let walls: Vec<Value> = serde_json::from_str(&db.query_row("SELECT walls_json FROM schematics WHERE id = ?1", [gid], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    assert_eq!(walls[0]["state"], "open");
    assert!(walls[0].get("locked").is_none(), "unlocked: {}", walls[0]);
    drop(db);

    // A shop: the purchase is offered only with the coins, charges them, and hands over the item.
    set_ground(pc_at(100.0, 140.0));
    rusqlite::Connection::open(&cfg.db_path).unwrap().execute(
        "UPDATE player_characters SET currency_json = '[{\"abbr\":\"GP\",\"name\":\"Gold\",\"value\":6}]' WHERE id = 10", []).unwrap();
    let shop = "choice A healing potion, 5 gp.\n  option Buy it if money:5 gp\n    pay 5 gp\n    give Potion\n    say Vendor: Pleasure doing business.\n  option Walk away\n    say Vendor: Suit yourself.";
    let (status, _) = call(&app, "POST", &format!("{base}/events/vendor"), &gm, json!({"script": shop})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, offer) = call(&app, "POST", &format!("{base}/events/vendor/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(offer["options"].as_array().unwrap().len(), 2, "{offer}");
    let sid = offer["session"].as_str().unwrap().to_string();
    let (_, bought) = call(&app, "POST", &format!("{base}/events/session/{sid}/advance"), &player, json!({"seq": 1, "choice": 0})).await;
    assert_eq!(bought["notes"], json!(["You pay 5 gp", "You receive Potion"]), "{bought}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let (cur, gear): (String, String) = db.query_row("SELECT currency_json, equipment_json FROM player_characters WHERE id = 10", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let cur: Vec<Value> = serde_json::from_str(&cur).unwrap();
    assert_eq!(cur[0]["value"], 1.0, "{cur:?}");
    assert!(gear.contains("Potion"));
    drop(db);
    let (_, broke) = call(&app, "POST", &format!("{base}/events/vendor/start"), &player, json!({"character_id": 10})).await;
    let labels: Vec<&str> = broke["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap()).collect();
    assert_eq!(labels, ["Walk away"], "no coins for it now: {broke}");

    // Quest hooks: a notice board hands out one quest, closes another, and tolerates a typo.
    {
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        db.execute("INSERT INTO quests (id, world_id, title, status, visible_to_players) VALUES (901, 1, 'The Missing Cat', 'secret', 0)", []).unwrap();
        db.execute("INSERT INTO quests (id, world_id, title, status, visible_to_players) VALUES (902, 1, 'Old Debt', 'active', 1)", []).unwrap();
    }
    let board = "quest active the missing cat\nquest complete Old Debt\nquest failed No Such Quest\ntell_gm The cat quest was taken.\nsay Pinned up.";
    let (status, _) = call(&app, "POST", &format!("{base}/events/board"), &gm, json!({"script": board})).await;
    assert_eq!(status, StatusCode::OK);
    let (_, posted) = call(&app, "POST", &format!("{base}/events/board/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(posted["notes"], json!(["New quest: the missing cat", "Quest complete: Old Debt", "(no quest called No Such Quest)", "The GM has been told."]), "{posted}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let state = |id: i64| -> (String, i64) { db.query_row("SELECT status, visible_to_players FROM quests WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap() };
    assert_eq!(state(901), ("active".to_string(), 1), "the cat quest is now in the players' log");
    assert_eq!(state(902), ("complete".to_string(), 1));
    drop(db);
    // The GM's queue got the line, with who and where; the player can read it too, nobody else.
    let (_, queue) = call(&app, "GET", "/api/direct-interactions", &gm, Value::Null).await;
    let line = queue["interactions"].as_array().unwrap().iter().find(|i| i["body"]["text"].as_str().is_some_and(|t| t.contains("The cat quest was taken."))).expect("in the GM queue");
    assert_eq!(line["status"], "queued");
    assert_eq!(line["gm_queue"], true);
    assert!(line["body"]["text"].as_str().unwrap().starts_with("[Pia the Bold - Ground]"), "{line}");

    // An ambush: creature tokens appear around the trigger, visible to the players, never beyond the cap.
    let (status, _) = call(&app, "POST", &format!("{base}/events/ambush"), &gm, json!({"script": "spawn Goblin x3\nspawn Ogre\nsay Ambush!", "trigger": "touch"})).await;
    assert_eq!(status, StatusCode::OK);
    set_ground(pc_at(100.0, 140.0));
    let (_, ambushed) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(ambushed["type"], "say", "{ambushed}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let raw: String = db.query_row("SELECT elements_json FROM schematics WHERE id = ?1", [gid], |r| r.get(0)).unwrap();
    let els: Vec<Value> = serde_json::from_str(&raw).unwrap();
    let mut names: Vec<&str> = els.iter().filter(|e| e["color"] == "#e63946").map(|e| e["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["Goblin 1", "Goblin 2", "Goblin 3", "Ogre"], "{raw}");
    for e in els.iter().filter(|e| e["color"] == "#e63946") {
        assert_eq!(e["visible_to_players"], true);
        assert!(e["x"].as_f64().unwrap().hypot(e["y"].as_f64().unwrap() - 140.0) < 400.0);
        assert_eq!(e["hp"], 10);
    }
    drop(db);
    set_ground(pc_at(2.0, 2.0));
    call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    set_ground(pc_at(100.0, 140.0));

    // A fight: the characters on the map and the creatures become a combat linked to the map and its tokens.
    let (status, _) = call(&app, "POST", &format!("{base}/events/pit"), &gm, json!({"script": "fight Goblin x2\nsay Roll initiative!", "trigger": "touch"})).await;
    assert_eq!(status, StatusCode::OK);
    set_ground(pc_at(600.0, 600.0));
    let (_, melee) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(melee["type"], "say", "{melee}");
    assert_eq!(melee["notes"], json!(["A fight breaks out!"]), "{melee}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let combat_id: i64 = db.query_row("SELECT combat_session_id FROM schematics WHERE id = ?1", [gid], |r| r.get(0)).unwrap();
    assert!(combat_id > 0);
    let combatants: Vec<Value> = serde_json::from_str(&db.query_row("SELECT combatants_json FROM combat_sessions WHERE id = ?1", [combat_id], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    let who: Vec<&str> = combatants.iter().map(|c| c["name"].as_str().unwrap()).collect();
    assert_eq!(who.len(), 3, "{who:?}");
    assert!(who.contains(&"Goblin 1") && who.contains(&"Goblin 2"), "{who:?}");
    let raw: String = db.query_row("SELECT elements_json FROM schematics WHERE id = ?1", [gid], |r| r.get(0)).unwrap();
    let els: Vec<Value> = serde_json::from_str(&raw).unwrap();
    let pc_token = els.iter().find(|e| e["pc_id"] == 10).unwrap();
    assert!(combatants.iter().any(|c| c["id"] == pc_token["combatant_id"]), "the character's token is linked to its combatant: {pc_token}");
    for goblin in els.iter().filter(|e| e["name"].as_str().is_some_and(|n| n.starts_with("Goblin ") && e["combatant_id"].is_string())) {
        assert!(combatants.iter().any(|c| c["id"] == goblin["combatant_id"]));
    }
    drop(db);
    // A second fight on a map that already has one is refused, politely.
    set_ground(pc_at(2.0, 2.0));
    call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    set_ground(pc_at(600.0, 600.0));
    let (_, again) = call(&app, "POST", &format!("{base}/events/touch"), &player, json!({"character_id": 10})).await;
    assert_eq!(again["notes"], json!(["(a fight is already going on)"]), "{again}");
    rusqlite::Connection::open(&cfg.db_path).unwrap().execute("UPDATE schematics SET combat_session_id = NULL WHERE id = ?1", [gid]).unwrap();
    set_ground(pc_at(100.0, 140.0));

    // The GM's test run: nothing is saved, a mistake names its line, pretend coins open the shop's option.
    let (status, bad) = call(&app, "POST", &format!("{base}/events/preview"), &gm, json!({"script": "say hi\n  say no"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(bad["detail"].as_str().unwrap().contains("line 2"), "{bad}");
    let (status, run) = call(&app, "POST", &format!("{base}/events/preview"), &gm, json!({"script": shop, "coins": "9 gp", "answers": [0], "seed": 5})).await;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["ended"], true);
    assert_eq!(run["transcript"][1]["text"], "You pay 5 gp");
    let (status, _) = call(&app, "POST", &format!("{base}/events/preview"), &player, json!({"script": shop})).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{status}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let gold: String = db.query_row("SELECT currency_json FROM player_characters WHERE id = 10", [], |r| r.get(0)).unwrap();
    assert!(gold.contains("1.0") || gold.contains(":1"), "the test run did not touch the real character: {gold}");
    drop(db);

    // Teleport: refused during a fight, otherwise the token changes floors.
    set_ground(pc_at(100.0, 140.0));
    {
        // Only the "a fight is on" flag matters here, so skip the check that the combat row exists.
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        db.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        db.execute("UPDATE schematics SET combat_session_id = 1 WHERE id = ?1", [gid]).unwrap();
    }
    let (status, blocked) = call(&app, "POST", &format!("{base}/events/stairs/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(status, StatusCode::OK, "{blocked}");
    assert!(blocked["transition"].is_null());
    assert!(blocked["notes"][0].as_str().unwrap().contains("fight"), "{blocked}");
    rusqlite::Connection::open(&cfg.db_path).unwrap().execute("UPDATE schematics SET combat_session_id = NULL WHERE id = ?1", [gid]).unwrap();
    let (status, moved) = call(&app, "POST", &format!("{base}/events/stairs/start"), &player, json!({"character_id": 10})).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    assert_eq!(moved["type"], "end");
    assert_eq!(moved["transition"]["slug"], "upper");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let load = |id: i64| -> Vec<Value> {
        serde_json::from_str(&db.query_row("SELECT elements_json FROM schematics WHERE id = ?1", [id], |r| r.get::<_, String>(0)).unwrap()).unwrap()
    };
    assert!(!load(gid).iter().any(|e| e["pc_id"] == 10), "left the ground floor");
    let upper = load(uid);
    let token = upper.iter().find(|e| e["pc_id"] == 10).expect("arrived upstairs");
    assert_eq!((token["x"].as_f64(), token["y"].as_f64()), (Some(300.0), Some(300.0)));

    // Deleting the map takes its events, flags, log and open conversations with it (the id may be reused).
    let (status, _) = call(&app, "POST", "/maps/schematic/ground/delete", &gm, json!({})).await;
    assert!(status.is_redirection() || status.is_success(), "{status}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    for table in ["map_events", "map_event_flags", "map_event_sessions", "map_event_touch", "map_event_log"] {
        let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE schematic_id = ?1"), [gid], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "{table} should be empty after the map is deleted");
    }
}

#[tokio::test]
async fn events_written_in_the_studio_reach_the_playable_copy() {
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
        db_path: dir.path().join("studio.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-studio-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let elements = json!([{"id": "own-torch", "type": "pin", "x": 50.0, "y": 50.0, "label": "Torch"}]);
    db.execute("INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json)
                VALUES (1, 'Crypt', 'crypt', 0, 1600, 1200, 'dark', ?1, 'square', '{}')", [elements.to_string()]).unwrap();
    let sid: i64 = db.query_row("SELECT id FROM schematics WHERE slug = 'crypt'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO cartographer_playable (project_id, floor_id, world_id, schematic_id, image_url) VALUES ('doc_crypt', 'f1', 1, ?1, '/uploads/schematics/crypt.webp')", [sid]).unwrap();
    drop(db);

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-studio-key", now));
    let sync = "/api/cartographer/events-sync";
    let body = |events: Value| json!({"project": "doc_crypt", "floor": "f1", "events": events});

    // Only the GM syncs; a floor without a playable copy is a 404.
    let (status, _) = call(&app, "POST", sync, &player, body(json!([]))).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{status}");
    let (status, _) = call(&app, "POST", sync, &gm, json!({"project": "doc_crypt", "floor": "nope", "events": []})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let events = json!([
        {"id": "ev_altar", "x": 400.0, "y": 300.0, "label": "Altar", "script": "say The altar hums.\nset hummed", "trigger": "action"},
        {"id": "ev_trap", "x": 800.0, "y": 600.0, "label": "Trap", "script": "log tripped\nsay Click!", "trigger": "touch"},
        {"id": "ev_bad", "x": 100.0, "y": 100.0, "label": "Bad", "script": "say hi\n  say no", "trigger": "action"},
        {"id": "own-torch", "x": 60.0, "y": 60.0, "label": "Clash", "script": "say hi", "trigger": "action"},
        {"id": "ev_far", "x": 5000.0, "y": 100.0, "label": "Far", "script": "say hi", "trigger": "action"},
    ]);
    let (status, out) = call(&app, "POST", sync, &gm, body(events)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!((out["synced"].as_i64(), out["changed"].as_i64(), out["removed"].as_i64()), (Some(2), Some(2), Some(0)), "{out}");
    let errs: Vec<(&str, &str)> = out["errors"].as_array().unwrap().iter().map(|e| (e["id"].as_str().unwrap(), e["detail"].as_str().unwrap())).collect();
    assert_eq!(errs.len(), 3, "{errs:?}");
    assert!(errs.iter().any(|(id, d)| *id == "ev_bad" && d.contains("line 2")));
    assert!(errs.iter().any(|(id, d)| *id == "own-torch" && d.contains("did not create")));
    assert!(errs.iter().any(|(id, d)| *id == "ev_far" && d.contains("outside")));

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let els: Vec<Value> = serde_json::from_str(&db.query_row("SELECT elements_json FROM schematics WHERE id = ?1", [sid], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    assert!(els.iter().any(|e| e["id"] == "own-torch" && e["label"] == "Torch"), "the GM's own pin is untouched");
    let altar = els.iter().find(|e| e["id"] == "ev_altar").unwrap();
    assert_eq!((altar["x"].as_f64(), altar["y"].as_f64(), altar["studio_event"].as_bool()), (Some(400.0), Some(300.0), Some(true)));
    assert!(altar.get("hidden").is_none(), "a click event is visible");
    assert_eq!(els.iter().find(|e| e["id"] == "ev_trap").unwrap()["hidden"], true, "a walk-up trigger is secret");
    drop(db);

    // The player can use the altar; it was written to the same tables as an event made in the editor.
    let (_, listing) = call(&app, "GET", "/api/maps/schematic/crypt/events", &gm, Value::Null).await;
    let ids: Vec<&str> = listing["events"].as_array().unwrap().iter().map(|e| e["element_id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["ev_altar", "ev_trap"], "{listing}");
    let (_, targets) = call(&app, "GET", "/api/maps/schematic/crypt/event-targets", &player, Value::Null).await;
    assert_eq!(targets["targets"][0]["element_id"], "ev_altar", "{targets}");

    // Syncing again: an unchanged event costs nothing, an edited one changes, a removed marker takes its pin and event.
    let events = json!([{"id": "ev_altar", "x": 410.0, "y": 300.0, "label": "Altar", "script": "say The altar hums.\nset hummed\nsay Louder.", "trigger": "action"}]);
    let (_, out) = call(&app, "POST", sync, &gm, body(events)).await;
    assert_eq!((out["synced"].as_i64(), out["changed"].as_i64(), out["removed"].as_i64()), (Some(1), Some(1), Some(1)), "{out}");
    let (_, again) = call(&app, "POST", sync, &gm, body(json!([{"id": "ev_altar", "x": 410.0, "y": 300.0, "label": "Altar", "script": "say The altar hums.\nset hummed\nsay Louder.", "trigger": "action"}]))).await;
    assert_eq!(again["changed"], 0, "{again}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let left: i64 = db.query_row("SELECT COUNT(*) FROM map_events WHERE schematic_id = ?1", [sid], |r| r.get(0)).unwrap();
    assert_eq!(left, 1);
    let els: Vec<Value> = serde_json::from_str(&db.query_row("SELECT elements_json FROM schematics WHERE id = ?1", [sid], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    assert!(els.iter().any(|e| e["id"] == "own-torch") && !els.iter().any(|e| e["id"] == "ev_trap"));
}
