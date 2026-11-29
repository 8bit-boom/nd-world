use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use serde_json::{json, Value};
use sha2::Digest;
use tower::ServiceExt;

async fn request(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Vec<u8>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path);
    if let Some(auth) = cookie.strip_prefix("Authorization: ") {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {}", auth));
    } else {
        builder = builder.header(header::COOKIE, cookie);
    }
    let response = app.clone().oneshot(builder
        .header(header::ACCEPT, "application/json, text/event-stream")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body))
        .unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, to_bytes(body, 1024 * 1024).await.unwrap().to_vec())
}

#[tokio::test]
async fn private_interactions_replay_queue_audit_and_presence() {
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
        db_path: dir.path().join("test.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"]
            .iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-test-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));

    let (status, headers, _) = request(&app, "POST", "/api/login", "", br#"{"email":"gm@example.test","password":"isolated-test-password"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap();

    let (status, _, body) = request(&app, "GET", "/direct-interactions", cookie, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("direct-interactions-page"));

    let whisper = json!({
        "kind": "whisper",
        "operation_id": "whisper-op-1",
        "revision": 0,
        "to_gm": true,
        "text": "Private GM whisper"
    });
    let (status, headers, body) = request(
        &app,
        "POST",
        "/api/direct-interactions/whisper",
        cookie,
        serde_json::to_vec(&whisper).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    let created: Value = serde_json::from_slice(&body).unwrap();
    let id = created["id"].as_i64().unwrap();
    assert_eq!(created["kind"], "whisper");
    assert_eq!(created["status"], "queued");

    let (status, _, replay) = request(
        &app,
        "POST",
        "/api/direct-interactions/whisper",
        cookie,
        serde_json::to_vec(&whisper).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK);
    let replay: Value = serde_json::from_slice(&replay).unwrap();
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["id"], id);

    let conflict = json!({
        "kind": "trade",
        "operation_id": "whisper-op-1",
        "revision": 0,
        "to_gm": true,
        "party_id": 1,
        "from_character_id": 1,
        "offered_items": [{"lid": "loot-1", "qty": 1}],
    });
    let (status, _, _) = request(
        &app,
        "POST",
        "/api/direct-interactions",
        cookie,
        serde_json::to_vec(&conflict).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let secret = json!({
        "kind": "secret_roll",
        "operation_id": "secret-op-1",
        "revision": 0,
        "to_gm": true,
        "notation": "2d6+3",
        "label": "Private roll",
    });
    let (status, headers, body) = request(
        &app,
        "POST",
        "/api/direct-interactions/secret-roll",
        cookie,
        serde_json::to_vec(&secret).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    let secret_answer: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(secret_answer["kind"], "secret_roll");
    assert_eq!(secret_answer["body"]["audience"], "private");
    assert!(secret_answer["body"]["total"].is_i64());
    let first_secret_total = secret_answer["body"]["total"].clone();
    let first_secret_breakdown = secret_answer["body"]["breakdown"].clone();

    let (status, _, replay) = request(
        &app,
        "POST",
        "/api/direct-interactions/secret-roll",
        cookie,
        serde_json::to_vec(&secret).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK);
    let replay: Value = serde_json::from_slice(&replay).unwrap();
    assert_eq!(replay["replayed"], true);
    assert_eq!(replay["body"]["total"], first_secret_total);
    assert_eq!(replay["body"]["breakdown"], first_secret_breakdown);

    let (status, _, body) = request(&app, "GET", "/api/direct-interactions/gm/queue", cookie, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let queue: Value = serde_json::from_slice(&body).unwrap();
    assert!(queue["count"].as_i64().unwrap_or(0) >= 2);

    let claim = json!({"revision": 1, "operation_id": format!("claim-op-{id}")});
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/api/direct-interactions/gm/queue/{id}/claim"),
        cookie,
        serde_json::to_vec(&claim).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let claim_answer: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(claim_answer["replayed"], false);

    let stale = json!({"revision": 1, "operation_id": "claim-stale"});
    let (status, _, _) = request(
        &app,
        "POST",
        &format!("/api/direct-interactions/gm/queue/{id}/claim"),
        cookie,
        serde_json::to_vec(&stale).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::CONFLICT);

    let resolve = json!({"revision": 2, "operation_id": format!("resolve-op-{id}") , "status": "resolved"});
    let (status, _, body) = request(
        &app,
        "POST",
        &format!("/api/direct-interactions/gm/queue/{id}/resolve"),
        cookie,
        serde_json::to_vec(&resolve).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let (status, headers, body) = request(
        &app,
        "POST",
        "/api/direct-interactions/presence",
        cookie,
        br#"{"status":"online","revision":0,"operation_id":"presence-op-1"}"#.to_vec(),
    ).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["status"], "online");

    let (status, _, body) = request(&app, "GET", "/api/direct-interactions/audit", cookie, vec![]).await;
    assert_eq!(status, StatusCode::OK);
    let audit: Value = serde_json::from_slice(&body).unwrap();
    assert!(audit["audit"].as_array().unwrap().len() >= 3);
    for row in audit["audit"].as_array().unwrap() {
        assert!(row.get("body").is_none());
        assert!(row.get("body_json").is_none());
        assert!(row.get("trade").is_none());
        assert!(row.get("breakdown").is_none());
        assert!(row.get("total").is_none());
    }

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let gm_id: i64 = db.query_row("SELECT id FROM users WHERE is_gm IS NOT 0 ORDER BY id LIMIT 1", [], |r| r.get(0)).unwrap();
    let token = "direct-mcp-test-token";
    let token_hash = format!("{:x}", sha2::Sha256::digest(token.as_bytes()));
    db.execute(
        "INSERT INTO main.api_tokens (user_id, token_hash) VALUES (?1, ?2)",
        rusqlite::params![gm_id, token_hash],
    ).ok();
    drop(db);

    let mcp = json!({
        "jsonrpc": "2.0",
        "id": 91,
        "method": "tools/call",
        "params": {
            "name": "send_secret_roll",
            "arguments": {
                "world_id": 1,
                "to_gm": true,
                "notation": "d20",
                "label": "MCP private",
                "operation_id": "mcp-secret-op-1"
            }
        }
    });
    let (status, headers, body) = request(
        &app,
        "POST",
        "/mcp",
        &format!("Authorization: {}", token),
        serde_json::to_vec(&mcp).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    let mcp_text = String::from_utf8_lossy(&body);
    assert!(mcp_text.contains("secret_roll"));

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let dice_count: i64 = db.query_row("SELECT COUNT(*) FROM dice_rolls", [], |r| r.get(0)).unwrap();
    assert_eq!(dice_count, 0);

    let secret_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM direct_interactions WHERE kind='secret_roll'",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(secret_count, 2);
}

#[tokio::test]
async fn atomic_trade_moves_party_equipment_and_replays_accept() {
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
        db_path: dir.path().join("trade.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"]
            .iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-trade-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let gm_id: i64 = db.query_row(
        "SELECT id FROM users WHERE email = 'gm@example.test'",
        [],
        |r| r.get(0),
    ).unwrap_or(1);
    db.execute(
        "INSERT INTO main.parties
         (id, world_id, name, member_pc_ids_json, loot_json)
         VALUES (100, 1, 'Trade Party', '[10,11]', '[]')",
        [],
    ).unwrap();
    db.execute(
        "INSERT INTO main.player_characters
         (id, world_id, name, owner_user_id, equipment_json)
         VALUES (10, 1, 'Sword Bearer', ?1, '[{\"lid\":\"sword-1\",\"name\":\"Sword\",\"qty\":1,\"weight\":2,\"equipped\":false,\"notes\":\"\"}]')",
        [gm_id],
    ).unwrap();
    db.execute(
        "INSERT INTO main.player_characters
         (id, world_id, name, owner_user_id, equipment_json)
         VALUES (11, 1, 'Medkit Bearer', ?1, '[{\"lid\":\"medkit-1\",\"name\":\"Medkit\",\"qty\":2,\"weight\":1,\"equipped\":false,\"notes\":\"\"}]')",
        [gm_id],
    ).unwrap();
    drop(db);

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let (status, headers, _) = request(
        &app,
        "POST",
        "/api/login",
        "",
        br#"{"email":"gm@example.test","password":"isolated-test-password"}"#.to_vec(),
    ).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap();

    let trade = json!({
        "kind": "trade",
        "operation_id": "trade-op-1",
        "revision": 0,
        "target_user_id": gm_id,
        "party_id": 100,
        "from_character_id": 10,
        "to_character_id": 11,
        "offered_items": [{"lid": "sword-1", "qty": 1}],
        "requested_items": [{"lid": "medkit-1", "name": "Medkit", "qty": 2}],
    });
    let (status, headers, body) = request(
        &app,
        "POST",
        "/api/direct-interactions/trade",
        cookie,
        serde_json::to_vec(&trade).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    let created: Value = serde_json::from_slice(&body).unwrap();
    let id = created["id"].as_i64().unwrap();

    let accept = json!({
        "revision": 1,
        "operation_id": "trade-accept-op-1",
    });
    let (status, headers, body) = request(
        &app,
        "POST",
        &format!("/api/direct-interactions/{id}/accept"),
        cookie,
        serde_json::to_vec(&accept).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "private, no-store");

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let sword_bearer: String = db.query_row(
        "SELECT equipment_json FROM player_characters WHERE id = 10",
        [],
        |r| r.get(0),
    ).unwrap();
    let medkit_bearer: String = db.query_row(
        "SELECT equipment_json FROM player_characters WHERE id = 11",
        [],
        |r| r.get(0),
    ).unwrap();
    let sword_bearer: Value = serde_json::from_str(&sword_bearer).unwrap();
    let medkit_bearer: Value = serde_json::from_str(&medkit_bearer).unwrap();
    assert_eq!(
        sword_bearer.as_array().unwrap().iter().any(|item| item["lid"] == "medkit-1" && item["qty"] == 2),
        true,
    );
    assert_eq!(
        medkit_bearer.as_array().unwrap().iter().any(|item| item["lid"] == "sword-1" && item["qty"] == 1),
        true,
    );
    let trade_status: String = db.query_row(
        "SELECT status FROM direct_interactions WHERE id = ?1",
        [id],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(trade_status, "completed");

    let (status, _, replay) = request(
        &app,
        "POST",
        &format!("/api/direct-interactions/{id}/accept"),
        cookie,
        serde_json::to_vec(&accept).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::OK);
    let replay: Value = serde_json::from_slice(&replay).unwrap();
    assert_eq!(replay["replayed"], true);

    let stale = json!({
        "revision": 3,
        "operation_id": "trade-accept-op-stale",
    });
    let (status, _, _) = request(
        &app,
        "POST",
        &format!("/api/direct-interactions/{id}/accept"),
        cookie,
        serde_json::to_vec(&stale).unwrap(),
    ).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_trade_never_spends_the_party_stash() {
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
        db_path: dir.path().join("stash.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"]
            .iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-stash-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let gm_id: i64 = db.query_row("SELECT id FROM users WHERE email = 'gm@example.test'", [], |r| r.get(0)).unwrap_or(1);
    // The stash holds a Sword and a Torch; character 10 carries its own Sword; character 11 carries nothing.
    db.execute(
        "INSERT INTO main.parties (id, world_id, name, member_pc_ids_json, loot_json)
         VALUES (100, 1, 'Stash Party', '[10,11]',
                 '[{\"lid\":\"loot-sword\",\"name\":\"Sword\",\"qty\":1},{\"lid\":\"loot-torch\",\"name\":\"Torch\",\"qty\":1}]')",
        [],
    ).unwrap();
    db.execute(
        "INSERT INTO main.player_characters (id, world_id, name, owner_user_id, equipment_json)
         VALUES (10, 1, 'Carrier', ?1, '[{\"lid\":\"sword-1\",\"name\":\"Sword\",\"qty\":1,\"weight\":2,\"equipped\":false,\"notes\":\"\"}]')",
        [gm_id],
    ).unwrap();
    db.execute(
        "INSERT INTO main.player_characters (id, world_id, name, owner_user_id, equipment_json)
         VALUES (11, 1, 'Empty', ?1, '[]')",
        [gm_id],
    ).unwrap();
    drop(db);

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let (status, headers, _) = request(&app, "POST", "/api/login", "",
        br#"{"email":"gm@example.test","password":"isolated-test-password"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap();
    let trade = |op: &str, item: Value| json!({
        "kind": "trade", "operation_id": op, "revision": 0, "target_user_id": gm_id, "party_id": 100,
        "from_character_id": 10, "to_character_id": 11, "offered_items": [item], "requested_items": [],
    });

    // An item that only the stash holds cannot be offered.
    let (status, _, _) = request(&app, "POST", "/api/direct-interactions/trade", cookie,
        serde_json::to_vec(&trade("stash-op-1", json!({"lid": "loot-torch", "qty": 1}))).unwrap()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    // More than the character carries cannot be offered either.
    let (status, _, _) = request(&app, "POST", "/api/direct-interactions/trade", cookie,
        serde_json::to_vec(&trade("stash-op-2", json!({"lid": "sword-1", "qty": 2}))).unwrap()).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // A Sword the sender owns moves from the sender; the stash's Sword stays put.
    let (status, _, body) = request(&app, "POST", "/api/direct-interactions/trade", cookie,
        serde_json::to_vec(&trade("stash-op-3", json!({"name": "Sword", "qty": 1}))).unwrap()).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    let id = serde_json::from_slice::<Value>(&body).unwrap()["id"].as_i64().unwrap();
    let (status, _, body) = request(&app, "POST", &format!("/api/direct-interactions/{id}/accept"), cookie,
        serde_json::to_vec(&json!({"revision": 1, "operation_id": "stash-accept-1"})).unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let loot: String = db.query_row("SELECT loot_json FROM parties WHERE id = 100", [], |r| r.get(0)).unwrap();
    let loot: Value = serde_json::from_str(&loot).unwrap();
    assert_eq!(loot.as_array().unwrap().len(), 2, "the stash must be untouched: {loot}");
    let carrier: Value = serde_json::from_str(&db.query_row(
        "SELECT equipment_json FROM player_characters WHERE id = 10", [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    let empty: Value = serde_json::from_str(&db.query_row(
        "SELECT equipment_json FROM player_characters WHERE id = 11", [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
    assert!(carrier.as_array().unwrap().is_empty(), "the sender gave away its own Sword: {carrier}");
    assert!(empty.as_array().unwrap().iter().any(|i| i["lid"] == "sword-1"), "the recipient got the sender's Sword: {empty}");
}
