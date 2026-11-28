use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn request(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Vec<u8>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, cookie)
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
    let dice_count: i64 = db.query_row("SELECT COUNT(*) FROM dice_rolls", [], |r| r.get(0)).unwrap();
    assert_eq!(dice_count, 0);

    let secret_count: i64 = db.query_row(
        "SELECT COUNT(*) FROM direct_interactions WHERE kind='secret_roll'",
        [],
        |r| r.get(0),
    ).unwrap();
    assert_eq!(secret_count, 1);
}
