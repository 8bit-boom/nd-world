//! The Session Room: the GM pins things for a session, arranges them, copies them to another session; nobody else can; the page opens.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    cookie: &str,
    body: Value,
) -> (StatusCode, Value, Option<String>) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if !cookie.is_empty() {
        req = req.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(
            req.body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(serde_json::to_vec(&body).unwrap())
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let location = parts
        .headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));
    (parts.status, json, location)
}

fn titles(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_gm_prepares_the_campaign_room() {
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
        db_path: dir.path().join("room.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: [
            "login",
            "dice_roll",
            "live",
            "pages",
            "writes",
            "ai",
            "mcp",
            "fans",
            "auth",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        secret_key: Some("isolated-room-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute(
        "INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')",
        [],
    )
    .unwrap();
    for (id, num, title) in [(11, 1, "The Heist"), (12, 2, "The Aftermath")] {
        db.execute("INSERT INTO game_sessions (id, world_id, title, session_num, created_at, updated_at) VALUES (?1, 1, ?2, ?3, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![id, title, num]).unwrap();
    }
    db.execute(
        "UPDATE game_sessions SET summary = 'GM secret', player_summary = 'The crew escaped safely. [gmonly]Spoiler route[/gmonly]', player_summary_published = 1, live_transcript = 'GM recording text' WHERE id = 12",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (701, 1, 'location', 'Ironhold Vault', 'A dwarven bank', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, visible_to_players, created_at, updated_at) VALUES (702, 1, 'creature', 'Vault Warden', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO quests (id, world_id, title, created_at, updated_at) VALUES (5, 1, 'Rob the vault', '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO audio_clips (id, world_id, name, file_url, visible_to_players, created_at) VALUES (9, 1, 'Heist theme', '/uploads/heist.mp3', 0, '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json) VALUES (1, 'Vault floor', 'vault-floor', 0, 800, 600, 'dark', '[]', 'square', '{}')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"email":"gm@example.test","password":"isolated-test-password"}"#,
        ))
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let player = format!(
        "session={}",
        nd_gateway::session::sign(
            r#"{"user_id":50,"session_version":0}"#,
            "isolated-room-key",
            now
        )
    );

    // nobody but the GM
    let (status, _, _) = call(&app, "GET", "/api/campaign-room", &player, Value::Null).await;
    assert!(
        matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED),
        "{status}"
    );
    // /room goes to the campaign room, as do the old per-session addresses
    let (status, _, location) = call(&app, "GET", "/room", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/campaign"));
    let (status, _, location) = call(&app, "GET", "/sessions/12/room", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/campaign"));

    // the page is a shell the script fills
    let (status, page, _) = call(&app, "GET", "/campaign", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(
        page.as_str().unwrap().contains("id=\"sr-board\"")
            && page.as_str().unwrap().contains("session-room.js")
            && page.as_str().unwrap().contains("Campaign Room")
    );
    let (status, _, _) = call(&app, "GET", "/campaign", &player, Value::Null).await;
    assert!(!status.is_success(), "players do not get the page: {status}");

    // finding things
    let (_, found, _) = call(
        &app,
        "GET",
        "/api/campaign-room/search?q=vault",
        &gm,
        Value::Null,
    )
    .await;
    let kinds: Vec<(String, String)> = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["kind"].as_str().unwrap().to_string(),
                r["title"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(
        kinds.contains(&("entity".into(), "Ironhold Vault".into()))
            && kinds.contains(&("entity".into(), "Vault Warden".into())),
        "{kinds:?}"
    );
    assert!(
        kinds.contains(&("quest".into(), "Rob the vault".into()))
            && kinds.contains(&("schematic".into(), "Vault floor".into())),
        "{kinds:?}"
    );
    assert!(!kinds.iter().any(|(_, t)| t == "Heist theme"), "{kinds:?}");
    let (_, found, _) = call(
        &app,
        "GET",
        "/api/campaign-room/search?q=heist&kind=audio",
        &gm,
        Value::Null,
    )
    .await;
    assert_eq!(found["results"][0]["ref"], "9");

    // pin things
    let (status, room, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "entity", "ref": "701", "section": "Opening"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{room}");
    assert_eq!(room["items"][0]["title"], "Ironhold Vault");
    assert_eq!(room["items"][0]["url"], "/entity/701");
    assert_eq!(
        room["items"][0]["embed_url"],
        "/entity/701?embed=1&w=default".replace("default", room["world"].as_str().unwrap())
    );
    assert_eq!(room["items"][0]["icon"], "📍");
    let first = room["added"].as_i64().unwrap();
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "entity", "ref": "701"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "pinned once");
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "entity", "ref": "99999"}),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "nonsense", "ref": "1"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for bad in ["https://evil.test/", "//evil.test", "/api/ai/x", "relative"] {
        let (status, _, _) = call(
            &app,
            "POST",
            "/api/campaign-room/items",
            &gm,
            json!({"kind": "link", "ref": bad}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (_, room, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "audio", "ref": "9", "section": "Opening"}),
    )
    .await;
    assert_eq!(room["items"][1]["media"], "/uploads/heist.mp3");
    call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "quest", "ref": "5", "section": "Scenes"}),
    )
    .await;
    call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "schematic", "ref": "vault-floor", "section": "Scenes"}),
    )
    .await;
    let (_, room, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "link", "ref": "/tables/12", "label": "Loot table"}),
    )
    .await;
    assert_eq!(room["items"][4]["title"], "Loot table");
    let (_, room, _) = call(
        &app,
        "POST",
        "/api/campaign-room/items",
        &gm,
        json!({"kind": "note", "label": "Remember", "note": "The warden is bribed."}),
    )
    .await;
    let note = room["added"].as_i64().unwrap();
    assert_eq!(room["items"][5]["note"], "The warden is bribed.");
    assert_eq!(
        titles(&room),
        [
            "Ironhold Vault",
            "Heist theme",
            "Rob the vault",
            "Vault floor",
            "Loot table",
            "Remember"
        ]
    );

    // change one, arrange all
    let (_, room, _) = call(
        &app,
        "POST",
        &format!("/api/campaign-room/items/{note}"),
        &gm,
        json!({"section": "Scenes", "label": "Key fact"}),
    )
    .await;
    let n = room["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == note)
        .unwrap();
    assert_eq!(
        (n["section"].as_str().unwrap(), n["title"].as_str().unwrap()),
        ("Scenes", "Key fact")
    );
    let ids: Vec<i64> = room["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_i64().unwrap())
        .collect();
    let reversed: Vec<Value> = ids
        .iter()
        .rev()
        .map(|id| json!({"id": id, "section": "All"}))
        .collect();
    let (_, room, _) = call(
        &app,
        "POST",
        "/api/campaign-room/order",
        &gm,
        json!({"order": reversed}),
    )
    .await;
    assert_eq!(room["items"][0]["id"], *ids.last().unwrap());
    assert!(room["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i["section"] == "All"));

    // a reorder cannot omit items or mix in an item from another room: it is refused as a conflict (409) that carries the current room
    let (status, _, _) = call(
        &app,
        "POST",
        "/api/campaign-room/order",
        &gm,
        json!({"order": [{"id": 999999, "section": "All"}]}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // a pin whose thing is gone stays, marked
    rusqlite::Connection::open(&cfg.db_path)
        .unwrap()
        .execute("DELETE FROM quests WHERE id = 5", [])
        .unwrap();
    let (_, room, _) = call(&app, "GET", "/api/campaign-room", &gm, Value::Null).await;
    assert!(room["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|i| i["missing"] == true && i["kind"] == "quest"));

    // take one out
    let (_, room, _) = call(
        &app,
        "POST",
        &format!("/api/campaign-room/items/{first}/delete"),
        &gm,
        json!({}),
    )
    .await;
    assert!(!titles(&room).contains(&"Ironhold Vault".to_string()));
    assert_eq!(room["campaign"]["name"], "Main campaign");
    assert_eq!(room["current_session"]["id"], 12, "the newest session is offered as a link");
    let (status, log, _) = call(&app, "GET", "/session-log", &player, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let html = log.as_str().unwrap();
    assert!(html.contains("The crew escaped safely."));
    assert!(!html.contains("GM secret"));
    assert!(!html.contains("Spoiler route"));
    assert!(!html.contains("GM recording text"));
    assert!(html.contains("Recording captured"));

    // with no section given, a pin lands in the section of its type
    let (_, room, _) = call(&app, "POST", "/api/campaign-room/items", &gm, json!({"kind": "entity", "ref": "701"})).await;
    assert_eq!(room["items"].as_array().unwrap().last().unwrap()["section"], "Locations");
    let (_, room, _) = call(&app, "POST", "/api/campaign-room/items", &gm, json!({"kind": "entity", "ref": "702"})).await;
    assert_eq!(room["items"].as_array().unwrap().last().unwrap()["section"], "Creatures");
    // the type filter narrows a search to one kind of entity
    let (_, found, _) = call(&app, "GET", "/api/campaign-room/search?q=vault&kind=entity%3Acreature", &gm, Value::Null).await;
    assert_eq!(found["results"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["results"][0]["title"], "Vault Warden");

    // several campaigns: each has its own room and layout
    let (status, made, _) = call(&app, "POST", "/api/campaign-room/campaigns", &gm, json!({"name": "Second arc", "layout": "compact"})).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let second = made["created"].as_i64().unwrap();
    assert_eq!((made["campaign"]["layout"].as_str(), made["items"].as_array().unwrap().len()), (Some("compact"), 0));
    let (status, _, _) = call(&app, "POST", "/api/campaign-room/campaigns", &gm, json!({"name": "  "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, room, _) = call(&app, "POST", &format!("/api/campaign-room/{second}/items"), &gm, json!({"kind": "entity", "ref": "701"})).await;
    assert_eq!(room["items"].as_array().unwrap().len(), 1, "the same location may be pinned in another campaign");
    let (_, main, _) = call(&app, "GET", "/api/campaign-room", &gm, Value::Null).await;
    assert!(main["items"].as_array().unwrap().iter().filter(|i| i["ref"] == "701").count() == 1);
    assert_eq!(main["campaigns"].as_array().unwrap().len(), 2);
    let (_, room, _) = call(&app, "POST", &format!("/api/campaign-room/campaigns/{second}"), &gm, json!({"name": "Arc two", "layout": "focus"})).await;
    assert_eq!((room["campaign"]["name"].as_str(), room["campaign"]["layout"].as_str()), (Some("Arc two"), Some("focus")));
    let (status, _, _) = call(&app, "POST", &format!("/api/campaign-room/campaigns/{second}"), &gm, json!({"layout": "nonsense"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (_, dup, _) = call(&app, "POST", &format!("/api/campaign-room/campaigns/{second}/duplicate"), &gm, json!({})).await;
    assert_eq!((dup["campaign"]["name"].as_str(), dup["items"].as_array().unwrap().len()), (Some("Arc two (copy)"), 1));
    let copy = dup["created"].as_i64().unwrap();
    let (_, after, _) = call(&app, "POST", &format!("/api/campaign-room/campaigns/{copy}/delete"), &gm, json!({})).await;
    assert_eq!(after["campaigns"].as_array().unwrap().len(), 2, "deleted");
    let (status, _, _) = call(&app, "GET", &format!("/api/campaign-room/{copy}"), &gm, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "POST", "/api/campaign-room/campaigns", &player, json!({"name": "Sneaky"})).await;
    assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED));
    let (_, list, _) = call(&app, "GET", "/api/campaign-room/campaigns", &gm, Value::Null).await;
    let first = list["campaigns"][0]["id"].as_i64().unwrap();
    let (_, _, _) = call(&app, "POST", &format!("/api/campaign-room/campaigns/{second}/delete"), &gm, json!({})).await;
    let (status, _, _) = call(&app, "POST", &format!("/api/campaign-room/campaigns/{first}/delete"), &gm, json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "the last campaign stays");

    // bulk: every entity of a type, or what a session features; what is pinned already is skipped; then bulk delete
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (703, 1, 'npc', 'Bard Tam', '', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (704, 1, 'npc', 'Cook Mo', '', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (705, 1, 'location', 'Gatehouse', '', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("UPDATE game_sessions SET npcs_json = '[{\"entity_id\": 703}, {\"entity_id\": 705, \"kind\": \"entity\"}, {\"entity_id\": 9, \"kind\": \"player_character\"}]' WHERE id = 12", []).unwrap();
    drop(db);
    let (status, room, _) = call(&app, "POST", "/api/campaign-room/bulk", &gm, json!({"from": "kind", "kind": "npc"})).await;
    assert_eq!(status, StatusCode::OK, "{room}");
    assert_eq!(room["bulk_added"], 2, "{room}");
    let (_, again, _) = call(&app, "POST", "/api/campaign-room/bulk", &gm, json!({"from": "kind", "kind": "npc"})).await;
    assert_eq!(again["bulk_added"], 0, "nothing twice");
    let (_, room, _) = call(&app, "POST", "/api/campaign-room/bulk", &gm, json!({"from": "session", "id": 12, "section": "Session 12"})).await;
    assert_eq!(room["bulk_added"], 1, "the session's location (703 is pinned already, the player character is not an entity): {room}");
    assert!(room["items"].as_array().unwrap().iter().any(|i| i["title"] == "Gatehouse" && i["section"] == "Session 12"), "{room}");
    let (status, _, _) = call(&app, "POST", "/api/campaign-room/bulk", &gm, json!({"from": "session", "id": 99999})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, _) = call(&app, "POST", "/api/campaign-room/bulk", &player, json!({"from": "kind", "kind": "npc"})).await;
    assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED));
    // export as Markdown
    let (status, md, _) = call(&app, "GET", "/api/campaign-room/export.md", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    let md = md.as_str().map(str::to_string).unwrap_or_else(|| md.to_string());
    assert!(md.starts_with("# Main campaign") && md.contains("## NPCs") && md.contains("[Bard Tam](/entity/703)") && md.contains("## Session 12"), "{md}");
    // bulk delete
    let ids: Vec<i64> = room["items"].as_array().unwrap().iter().filter(|i| i["section"] == "NPCs").map(|i| i["id"].as_i64().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    let (_, room, _) = call(&app, "POST", "/api/campaign-room/bulk-delete", &gm, json!({"ids": ids})).await;
    assert!(!room["items"].as_array().unwrap().iter().any(|i| i["section"] == "NPCs"), "{room}");
}

// ---- small rig for the focused tests below -------------------------------------------------------------------------------------------------

async fn gm_call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn db_of(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn add_entity(t: &common::TestApp, id: i64, kind: &str, name: &str) {
    db_of(t)
        .execute(
            "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, '', '', '', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
            rusqlite::params![id, kind, name],
        )
        .unwrap();
}

async fn pin_entity(t: &common::TestApp, cid: i64, id: i64) -> i64 {
    let (st, v) = gm_call(t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "entity", "ref": id.to_string()}))).await;
    assert_eq!(st, 200, "{v}");
    v["added"].as_i64().unwrap()
}

async fn player_cookie(t: &common::TestApp) -> String {
    common::add_user(t, 7, "player@example.test", "player");
    common::login(t, "player@example.test", "pw-player@example.test").await
}

async fn first_campaign(t: &common::TestApp) -> i64 {
    let (_, v) = gm_call(t, "GET", "/api/campaign-room", None).await;
    v["campaign"]["id"].as_i64().unwrap()
}

#[tokio::test]
async fn another_worlds_campaign_is_not_found_and_no_id_means_the_first_campaign() {
    let t = common::start("room-stale.db").await;
    let first = first_campaign(&t).await;
    // a campaign of another world (or one deleted on another device) answers 404, never somebody else's room
    db_of(&t).execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).ok();
    db_of(&t).execute("INSERT INTO campaigns (id, world_id, name, layout, created_at) VALUES (900, 2, 'Foreign', 'board', 1)", []).ok();
    for id in [999_999, 900] {
        let (st, _) = gm_call(&t, "GET", &format!("/api/campaign-room/{id}"), None).await;
        assert_eq!(st, 404, "campaign {id}");
    }
    let (st, v) = gm_call(&t, "GET", "/api/campaign-room", None).await;
    assert_eq!(st, 200);
    assert_eq!(v["campaign"]["id"].as_i64().unwrap(), first);
    assert_eq!(v["world"].as_str().unwrap().is_empty(), false, "the room names its world so the page can remember the campaign per world");
    // pinning without an id lands in the first campaign (what the pin script falls back to)
    add_entity(&t, 801, "npc", "Mara");
    let (st, v) = gm_call(&t, "POST", "/api/campaign-room/items", Some(json!({"kind": "entity", "ref": "801"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["campaign"]["id"].as_i64().unwrap(), first);
}

#[tokio::test]
async fn editing_a_pins_note_or_label_keeps_its_place() {
    let t = common::start("room-edit.db").await;
    let cid = first_campaign(&t).await;
    for (id, name) in [(811, "Aaa"), (812, "Bbb"), (813, "Ccc")] {
        add_entity(&t, id, "npc", name);
    }
    let a = pin_entity(&t, cid, 811).await;
    pin_entity(&t, cid, 812).await;
    pin_entity(&t, cid, 813).await;
    let (_, room) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}"), None).await;
    let section = room["items"][0]["section"].as_str().unwrap().to_string();
    let ids = |v: &Value| v["items"].as_array().unwrap().iter().map(|i| i["id"].as_i64().unwrap()).collect::<Vec<_>>();
    let before = ids(&room);
    assert_eq!(titles(&room), ["Aaa", "Bbb", "Ccc"]);
    // the dialog sends the unchanged section along with the new label and note
    let (st, room) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items/{a}"), Some(json!({"label": "x", "section": section, "note": "n"}))).await;
    assert_eq!(st, 200, "{room}");
    assert_eq!(ids(&room), before, "the pin keeps its place");
    let first = &room["items"][0];
    assert_eq!(first["note"], "n");
    assert!(first["title"] == "x" || first["label"] == "x", "{first}");
    // a different section does move it, to the end of that section
    let (_, room) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items/{a}"), Some(json!({"section": "Elsewhere"}))).await;
    let moved = room["items"].as_array().unwrap().iter().find(|i| i["id"].as_i64() == Some(a)).unwrap();
    assert_eq!(moved["section"], "Elsewhere");
}

#[tokio::test]
async fn a_stale_arrangement_is_refused_with_409_and_the_current_room() {
    let t = common::start("room-stale-order.db").await;
    let cid = first_campaign(&t).await;
    add_entity(&t, 821, "npc", "Aaa");
    add_entity(&t, 822, "npc", "Bbb");
    let a = pin_entity(&t, cid, 821).await;
    pin_entity(&t, cid, 822).await;
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/order"), Some(json!({"order": [{"id": a, "section": "NPCs"}]}))).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["conflict"], true);
    assert_eq!(v["room"]["items"].as_array().unwrap().len(), 2, "the answer carries the current room");
    // a repeated id is still a plain 400
    let (st, _) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/order"), Some(json!({"order": [{"id": a, "section": "x"}, {"id": a, "section": "x"}]}))).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn reordering_and_bulk_removing_a_large_room_works_in_one_go() {
    let t = common::start("room-large.db").await;
    let cid = first_campaign(&t).await;
    {
        let db = db_of(&t);
        for n in 0..300 {
            db.execute(
                "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'npc', ?2, '', '', '', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
                rusqlite::params![2000 + n, format!("Npc {n:03}")],
            )
            .unwrap();
        }
    }
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/bulk"), Some(json!({"from": "kind", "kind": "npc"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["bulk_added"], 300);
    let ids: Vec<i64> = v["items"].as_array().unwrap().iter().map(|i| i["id"].as_i64().unwrap()).collect();
    assert_eq!(titles(&v).first().unwrap(), "Npc 000");
    let order: Vec<Value> = ids.iter().rev().map(|id| json!({"id": id, "section": "NPCs"})).collect();
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/order"), Some(json!({"order": order}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(titles(&v).first().unwrap(), "Npc 299", "the old last is now first");
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/bulk-delete"), Some(json!({"ids": ids}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn map_pins_still_resolve_to_their_names() {
    let t = common::start("room-maps.db").await;
    let cid = first_campaign(&t).await;
    let maps = t.cfg.db_path.parent().unwrap().join("maps");
    std::fs::create_dir_all(&maps).unwrap();
    std::fs::write(maps.join("cave-of-echoes.json"), r#"{"name": "Cave of Echoes", "world_id": 1}"#).unwrap();
    std::fs::write(maps.join("harbour.json"), r#"{"name": "Salt Harbour", "world_id": 1}"#).unwrap();
    for slug in ["cave-of-echoes", "harbour"] {
        let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "map", "ref": slug}))).await;
        assert_eq!(st, 200, "{v}");
    }
    let (_, room) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}"), None).await;
    let mut seen: Vec<(String, String)> = room["items"].as_array().unwrap().iter().map(|i| (i["title"].as_str().unwrap().to_string(), i["url"].as_str().unwrap().to_string())).collect();
    seen.sort();
    assert_eq!(seen, [("Cave of Echoes".to_string(), "/maps/cave-of-echoes".to_string()), ("Salt Harbour".to_string(), "/maps/harbour".to_string())]);
}

#[tokio::test]
async fn the_markdown_export_escapes_titles_and_marks_gone_pins() {
    let t = common::start("room-export.db").await;
    let cid = first_campaign(&t).await;
    add_entity(&t, 831, "npc", "Mara [the *gate*]");
    add_entity(&t, 832, "npc", "Soon gone");
    pin_entity(&t, cid, 831).await;
    pin_entity(&t, cid, 832).await;
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "link", "ref": "/tables/12", "label": "a]b"}))).await;
    assert_eq!(st, 200, "{v}");
    db_of(&t).execute("DELETE FROM entities WHERE id = 832", []).unwrap();
    let (st, headers, text) = common::send(&t.app, "GET", &format!("/api/campaign-room/{cid}/export.md"), &t.gm, None, &[]).await;
    assert_eq!(st, 200);
    assert!(text.contains("Mara \\[the \\*gate\\*\\]"), "{text}");
    assert!(text.contains("a\\]b"), "{text}");
    assert!(text.contains("~~(gone: entity 832)~~ (gone)"), "{text}");
    let disposition = headers.get("content-disposition").unwrap().to_str().unwrap();
    assert!(disposition.contains("campaign-room-"), "{disposition}");
}

#[tokio::test]
async fn a_pin_shows_what_is_connected_to_it() {
    let t = common::start("room-related.db").await;
    let cid = first_campaign(&t).await;
    add_entity(&t, 841, "npc", "Mara");
    add_entity(&t, 842, "organization", "Iron Guild");
    add_entity(&t, 843, "npc", "Unrelated Stranger");
    {
        let db = db_of(&t);
        db.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 841, 842, 'member of')", []).unwrap();
        db.execute("INSERT INTO quests (id, world_id, title, status, summary, body, created_at, updated_at) VALUES (61, 1, 'Find Mara', 'active', 'Somebody must find mara before dawn', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
        db.execute("INSERT INTO parties (id, world_id, name, member_entity_ids_json, created_at, updated_at) VALUES (71, 1, 'The Crew', '[841]', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
        // another world: an entity with the same name and a relation to Mara must never show up
        db.execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).ok();
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (990, 2, 'npc', 'Foreign Friend', '', '', '', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
        db.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (2, 841, 990, 'knows')", []).unwrap();
        db.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 841, 990, 'knows')", []).unwrap();
    }
    let mara = pin_entity(&t, cid, 841).await;
    let guild = pin_entity(&t, cid, 842).await;
    let (st, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/items/{mara}/related"), None).await;
    assert_eq!(st, 200, "{v}");
    let rel = v["related"].as_array().unwrap();
    let find = |kind: &str, title: &str| rel.iter().find(|r| r["kind"] == kind && r["title"] == title).cloned();
    let g = find("entity", "Iron Guild").unwrap_or_else(|| panic!("{v}"));
    assert_eq!(g["pinned_item_id"].as_i64(), Some(guild), "already pinned, so the panel can say so");
    assert_eq!(g["url"], "/entity/842");
    assert!(g["why"].as_str().unwrap().contains("member of"), "{g}");
    let q = find("quest", "Find Mara").unwrap_or_else(|| panic!("{v}"));
    assert!(q["pinned_item_id"].is_null());
    assert_eq!(q["url"], "/quests/61");
    let p = find("party", "The Crew").unwrap_or_else(|| panic!("{v}"));
    assert!(p["pinned_item_id"].is_null());
    assert!(find("entity", "Unrelated Stranger").is_none());
    assert!(find("entity", "Foreign Friend").is_none(), "an entity of another world never appears, even through a stray relation row");
    // a party lists its members, a quest the entities named in it, a note nothing
    pin_entity(&t, cid, 843).await;
    let (_, room) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}"), None).await;
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "party", "ref": "71"}))).await;
    assert_eq!(st, 200, "{v}");
    let party = v["added"].as_i64().unwrap();
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/items/{party}/related"), None).await;
    assert_eq!(v["related"][0]["title"], "Mara", "{v}");
    assert_eq!(v["related"][0]["pinned_item_id"].as_i64(), Some(mara));
    let (_, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "quest", "ref": "61"}))).await;
    let quest = v["added"].as_i64().unwrap();
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/items/{quest}/related"), None).await;
    assert!(v["related"].as_array().unwrap().iter().any(|r| r["title"] == "Mara"), "{v}");
    let (_, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "note", "label": "n"}))).await;
    let note = v["added"].as_i64().unwrap();
    let (st, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/items/{note}/related"), None).await;
    assert_eq!((st, v["related"].as_array().unwrap().len()), (200, 0));
    let (st, _) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/items/999999/related"), None).await;
    assert_eq!(st, 404);
    let _ = room;
    // a player may not ask
    let player = player_cookie(&t).await;
    let (st, _, _) = common::send(&t.app, "GET", &format!("/api/campaign-room/{cid}/items/{mara}/related"), &player, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
}

fn add_session(t: &common::TestApp, id: i64, num: Option<i64>, title: &str, prep: &str, npcs: &str) {
    db_of(t)
        .execute(
            "INSERT INTO game_sessions (id, world_id, title, session_num, session_date, prep_json, npcs_json, created_at, updated_at) VALUES (?1, 1, ?2, ?3, '2026-12-05', ?4, ?5, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')",
            rusqlite::params![id, title, num, prep, npcs],
        )
        .unwrap();
}

#[tokio::test]
async fn tonight_shows_the_chosen_session_its_prep_and_featured_entities() {
    let t = common::start("room-tonight.db").await;
    let cid = first_campaign(&t).await;
    // no session at all: an empty answer, not an error
    let (st, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["session"].is_null());
    add_entity(&t, 851, "npc", "Mara");
    add_entity(&t, 852, "npc", "Brann");
    add_session(&t, 31, Some(1), "The Heist", r#"[{"task":"Draw the vault","done":true},{"task":"Pick music","done":false}]"#, r#"[{"entity_id":851,"name":"Mara","kind":"entity"},{"entity_id":5,"name":"Pia","kind":"player_character"}]"#);
    add_session(&t, 32, Some(2), "The Aftermath", r#"[{"task":"Write a hook","done":false}]"#, r#"[{"entity_id":852,"name":"Brann","kind":"entity"}]"#);
    let mara = pin_entity(&t, cid, 851).await;
    // the default is the newest session
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    assert_eq!(v["session"]["id"], 32);
    assert_eq!(v["session"]["num"], 2);
    assert_eq!(v["chosen"], false);
    assert_eq!(v["prep"][0]["task"], "Write a hook");
    assert_eq!(v["featured"][0]["title"], "Brann");
    assert!(v["featured"][0]["pinned_item_id"].is_null());
    // choosing the older session switches prep and featured; a player character in npcs_json is not a pin
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/campaigns/{cid}"), Some(json!({"session_id": 31}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["campaign"]["session_id"], 31);
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    assert_eq!(v["session"]["id"], 31);
    assert_eq!(v["chosen"], true);
    assert_eq!(v["prep"].as_array().unwrap().len(), 2);
    assert_eq!(v["prep"][0]["done"], true);
    assert_eq!(v["featured"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["featured"][0]["pinned_item_id"].as_i64(), Some(mara));
    // open quests: pinned, not done / completed / failed
    {
        let db = db_of(&t);
        for (id, title, status) in [(81, "Open one", "active"), (82, "Finished", "Completed"), (83, "Lost", "failed"), (84, "No status", "")] {
            db.execute("INSERT INTO quests (id, world_id, title, status, created_at, updated_at) VALUES (?1, 1, ?2, ?3, '2026-12-02 10:00:00', '2026-12-02 10:00:00')", rusqlite::params![id, title, status]).unwrap();
        }
    }
    for q in [81, 82, 83, 84] {
        let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "quest", "ref": q.to_string()}))).await;
        assert_eq!(st, 200, "{v}");
    }
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    let mut open: Vec<String> = v["open_quests"].as_array().unwrap().iter().map(|q| q["title"].as_str().unwrap().to_string()).collect();
    open.sort();
    assert_eq!(open, ["No status", "Open one"]);
    // a session of another world is refused; 0 clears the choice
    db_of(&t).execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).ok();
    db_of(&t).execute("INSERT INTO game_sessions (id, world_id, title, created_at, updated_at) VALUES (99, 2, 'Foreign', '2026-12-01', '2026-12-01')", []).unwrap();
    let (st, _) = gm_call(&t, "POST", &format!("/api/campaign-room/campaigns/{cid}"), Some(json!({"session_id": 99}))).await;
    assert_eq!(st, 400);
    let (st, _) = gm_call(&t, "POST", &format!("/api/campaign-room/campaigns/{cid}"), Some(json!({"session_id": "x"}))).await;
    assert_eq!(st, 400);
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    assert_eq!(v["session"]["id"], 31, "a refused choice changes nothing");
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/campaigns/{cid}"), Some(json!({"session_id": 0}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, v) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    assert_eq!(v["session"]["id"], 32, "cleared: the newest again");
    let player = player_cookie(&t).await;
    let (st, _, _) = common::send(&t.app, "GET", &format!("/api/campaign-room/{cid}/tonight"), &player, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
}

#[tokio::test]
async fn the_play_log_appends_timestamped_lines_to_one_note_per_session() {
    let t = common::start("room-log.db").await;
    let cid = first_campaign(&t).await;
    let log = format!("/api/campaign-room/{cid}/log");
    let (st, _) = gm_call(&t, "POST", &log, Some(json!({"text": "nobody to log for"}))).await;
    assert_eq!(st, 400, "no session yet");
    add_session(&t, 41, Some(7), "Night one", "[]", "[]");
    let (st, v) = gm_call(&t, "POST", &log, Some(json!({"text": "  The   party enters the vault ", "at": "21:05"}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = gm_call(&t, "POST", &log, Some(json!({"text": "Mara betrays them", "at": "21:40"}))).await;
    assert_eq!(st, 200, "{v}");
    let notes: Vec<&Value> = v["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "note").collect();
    assert_eq!(notes.len(), 1, "one note for the session");
    assert_eq!(notes[0]["note"], "21:05 The party enters the vault\n21:40 Mara betrays them");
    assert_eq!(notes[0]["label"], "Play log — Session #7");
    assert_eq!(notes[0]["section"], "Tonight");
    assert_eq!(notes[0]["log"], true);
    assert_eq!(v["logged"], notes[0]["id"]);
    // without `at` the server stamps HH:MM itself
    let (_, v) = gm_call(&t, "POST", &log, Some(json!({"text": "stamped by the server"}))).await;
    let note = v["items"].as_array().unwrap().iter().find(|i| i["kind"] == "note").unwrap()["note"].as_str().unwrap().to_string();
    let last = note.lines().last().unwrap();
    assert!(last.len() > 6 && last.as_bytes()[2] == b':' && last.ends_with("stamped by the server"), "{last}");
    // tonight reports the log
    let (_, tonight) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}/tonight"), None).await;
    assert_eq!(tonight["log"]["lines"].as_array().unwrap().len(), 3);
    assert_eq!(tonight["log"]["count"], 3);
    assert_eq!(tonight["log"]["item_id"], notes[0]["id"]);
    // bad input
    for bad in [json!({"text": ""}), json!({"text": "   "}), json!({"text": "x".repeat(501)}), json!({})] {
        let (st, _) = gm_call(&t, "POST", &log, Some(bad)).await;
        assert_eq!(st, 400);
    }
    // a play-log note may be edited past the ordinary 4,000 characters
    let id = notes[0]["id"].as_i64().unwrap();
    let long = "y".repeat(9000);
    let (_, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items/{id}"), Some(json!({"note": long}))).await;
    assert_eq!(v["items"].as_array().unwrap().iter().find(|i| i["id"] == id).unwrap()["note"].as_str().unwrap().len(), 9000);
    // a full note: the next line starts "(2)"
    let full = "z".repeat(19_990);
    let (_, _) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items/{id}"), Some(json!({"note": full}))).await;
    let (_, v) = gm_call(&t, "POST", &log, Some(json!({"text": "this does not fit the first note", "at": "22:00"}))).await;
    let labels: Vec<String> = v["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "note").map(|i| i["label"].as_str().unwrap().to_string()).collect();
    assert_eq!(labels, ["Play log — Session #7", "Play log — Session #7 (2)"]);
    // switching session makes a second note; an ordinary note is still capped at 4,000
    add_session(&t, 42, Some(8), "Night two", "[]", "[]");
    let (_, v) = gm_call(&t, "POST", &log, Some(json!({"text": "new night", "at": "20:00"}))).await;
    let labels: Vec<String> = v["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "note").map(|i| i["label"].as_str().unwrap().to_string()).collect();
    assert!(labels.contains(&"Play log — Session #8".to_string()), "{labels:?}");
    let (_, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "note", "label": "plain", "note": "q".repeat(5000)}))).await;
    assert_eq!(v["items"].as_array().unwrap().iter().find(|i| i["label"] == "plain").unwrap()["note"].as_str().unwrap().len(), 4000);
    let player = player_cookie(&t).await;
    let (st, _, _) = common::send(&t.app, "POST", &log, &player, Some(json!({"text": "hi"})), &[]).await;
    assert_eq!(st.as_u16(), 403);
}

#[tokio::test]
async fn the_campaigns_table_gets_its_session_column_once() {
    let t = common::start("room-columns.db").await;
    nd_gateway::startup::init_db(&t.cfg);
    nd_gateway::startup::init_db(&t.cfg);
    let db = db_of(&t);
    for (table, column) in [("campaigns", "session_id"), ("session_room_items", "log_session_id")] {
        let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = '{column}'"), [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "{table}.{column}");
    }
    // the room still answers after the second pass
    let (st, v) = gm_call(&t, "GET", "/api/campaign-room", None).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["campaign"]["session_id"].is_null());
}

#[tokio::test]
async fn removed_pins_come_back_in_their_places() {
    let t = common::start("room-restore.db").await;
    let cid = first_campaign(&t).await;
    for (id, name) in [(861, "Aaa"), (862, "Bbb"), (863, "Ccc")] {
        add_entity(&t, id, "npc", name);
    }
    let a = pin_entity(&t, cid, 861).await;
    pin_entity(&t, cid, 862).await;
    let c = pin_entity(&t, cid, 863).await;
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "note", "label": "Remember", "note": "the safe word is plum", "section": "NPCs"}))).await;
    assert_eq!(st, 200, "{v}");
    let note = v["added"].as_i64().unwrap();
    let (_, room) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}"), None).await;
    assert_eq!(titles(&room), ["Aaa", "Bbb", "Ccc", "Remember"]);
    // what the page keeps before removing: kind, ref, section, label, note and sort
    let records: Vec<Value> = room["items"].as_array().unwrap().iter().filter(|i| [a, c, note].contains(&i["id"].as_i64().unwrap()))
        .map(|i| json!({"kind": i["kind"], "ref": i["ref"], "section": i["section"], "label": i["label"], "note": i["note"], "sort": i["sort"]})).collect();
    assert_eq!(records.len(), 3);
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/bulk-delete"), Some(json!({"ids": [a, c, note]}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(titles(&v), ["Bbb"]);
    // a thing of another world and a thing that does not exist are skipped, as is a repeat of what is pinned
    db_of(&t).execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).ok();
    db_of(&t).execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (995, 2, 'npc', 'Foreign', '', '', '', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let mut body = records.clone();
    body.push(json!({"kind": "entity", "ref": "995", "section": "NPCs", "label": "", "note": "", "sort": 1}));
    body.push(json!({"kind": "entity", "ref": "424242", "section": "NPCs", "label": "", "note": "", "sort": 1}));
    body.push(json!({"kind": "link", "ref": "//evil.example", "section": "Links", "label": "x", "note": "", "sort": 1}));
    body.push(json!({"kind": "nonsense", "ref": "1"}));
    let bbb = room["items"].as_array().unwrap().iter().find(|i| i["title"] == "Bbb").unwrap().clone();
    body.push(json!({"kind": "entity", "ref": "862", "section": bbb["section"], "label": "", "note": "", "sort": 99}));
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items/restore"), Some(json!({"items": body}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["restored"], 3, "{v}");
    assert_eq!(titles(&v), ["Aaa", "Bbb", "Ccc", "Remember"], "back in their old places");
    let remembered = v["items"].as_array().unwrap().iter().find(|i| i["title"] == "Remember").unwrap();
    assert_eq!(remembered["note"], "the safe word is plum");
    assert_eq!(remembered["section"], "NPCs");
    assert_ne!(remembered["id"].as_i64().unwrap(), note, "a note comes back as a new note");
    let (st, _) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items/restore"), Some(json!({"items": "no"}))).await;
    assert_eq!(st, 400);
    let (st, _) = gm_call(&t, "POST", "/api/campaign-room/999999/items/restore", Some(json!({"items": []}))).await;
    assert_eq!(st, 404);
    let player = player_cookie(&t).await;
    let (st, _, _) = common::send(&t.app, "POST", &format!("/api/campaign-room/{cid}/items/restore"), &player, Some(json!({"items": []})), &[]).await;
    assert_eq!(st.as_u16(), 403);
}

#[tokio::test]
async fn the_room_can_include_full_entity_summaries_when_asked() {
    let t = common::start("room-full.db").await;
    let cid = first_campaign(&t).await;
    let long = format!("{} ÅÄÖ end", "x".repeat(700));
    db_of(&t)
        .execute(
            "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (871, 1, 'npc', 'Mara', ?1, '', '', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
            [&long],
        )
        .unwrap();
    pin_entity(&t, cid, 871).await;
    let (st, v) = gm_call(&t, "POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "note", "label": "n", "note": "x"}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, plain) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}"), None).await;
    for i in plain["items"].as_array().unwrap() {
        assert!(i.get("summary").is_none(), "without full there is no summary: {i}");
    }
    let (st, full) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}?full=1"), None).await;
    assert_eq!(st, 200, "{full}");
    let mara = full["items"].as_array().unwrap().iter().find(|i| i["title"] == "Mara").unwrap();
    assert_eq!(mara["summary"].as_str().unwrap().chars().count(), 600, "capped at 600 characters");
    let note = full["items"].as_array().unwrap().iter().find(|i| i["kind"] == "note").unwrap();
    assert!(note.get("summary").is_none(), "only entities carry one");
    // anything but 1 is the plain room; a player still cannot ask
    let (_, other) = gm_call(&t, "GET", &format!("/api/campaign-room/{cid}?full=0"), None).await;
    assert!(other["items"][0].get("summary").is_none());
    let player = player_cookie(&t).await;
    let (st, _, _) = common::send(&t.app, "GET", &format!("/api/campaign-room/{cid}?full=1"), &player, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
}
