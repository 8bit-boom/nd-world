//! Markdown catalogue import: the GM reads a file of "### ID. Name" entries into drafts and creates the checked ones; nobody else can.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, path: &str, cookie: &str, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json");
    if !cookie.is_empty() {
        req = req.header(header::COOKIE, cookie);
    }
    let response = app.clone().oneshot(req.body(Body::from(serde_json::to_vec(&body).unwrap())).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    (parts.status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

const FILE: &str = "# Catalogue\n\n## 2. Rules\n\n### 2.1 Core roll\n\nNot an entry.\n\n## 4. Standard Cyber catalogue\n\n### SC-01. Night Eye\n\nSite: Eye. Standard Cyber; +1 Alteration.\n\nBenefit: See in the dark.\n\n### SC-02. Surveyor\u{2019}s Iris\n\nSite: Eye.\n\nBenefit: Judge distance.\n\n---\n\n## Unique\n\n### UC-01. Reaper v1\n\nTradition: Old. Governing principle: first.\n\n## Unique again\n\n### UC-01. Reaper Chassis\n\nTradition: Execution. Governing principle: A black-iron war body.\n";

#[tokio::test]
async fn gm_reads_a_catalogue_and_creates_the_checked_entries() {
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
        db_path: dir.path().join("mdcat.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-mdcat-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-mdcat-key", now));

    // A player may not, and nothing is read from nothing.
    let (status, _) = call(&app, "/api/import/md-catalogue", &player, json!({"text": FILE})).await;
    assert!(matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED), "{status}");
    let (status, _) = call(&app, "/api/import/md-catalogue", &gm, json!({"text": "  "})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, out) = call(&app, "/api/import/md-catalogue", &gm, json!({"text": "just prose\n\n### 2.1 A heading\n\nmore"})).await;
    assert_eq!(status, StatusCode::OK, "no IDs: every ### heading is an entry: {out}");
    let (status, _) = call(&app, "/api/import/md-catalogue", &gm, json!({"text": FILE, "kind": "not-a-kind"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // The drafts: items by default, the later duplicate kept, the typographic quote written plainly.
    let (status, out) = call(&app, "/api/import/md-catalogue", &gm, json!({"text": FILE, "folder": "Mods", "visible_to_players": false})).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["count"], 3);
    assert_eq!(out["replaced"], json!(["UC-01"]));
    let ents = out["entities"].as_array().unwrap();
    let names: Vec<&str> = ents.iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Night Eye", "Surveyor's Iris", "Reaper Chassis"]);
    assert!(ents.iter().all(|e| e["kind"] == "item" && e["folder"] == "Mods" && e["visible_to_players"] == false));
    assert_eq!(ents[0]["summary"], "See in the dark.");
    assert_eq!(ents[0]["tags"], "SC-01, Standard Cyber, Eye");

    // Created through the importer's own path (the page does exactly this with the checked drafts).
    let mut imports: Vec<Value> = ents.iter().take(2).map(|e| json!({"kind": "entity_single", "data": e})).collect();
    imports.insert(1, json!({"kind": "entity_single", "data": {"kind": "item", "name": ""}})); // a bad item in the middle
    let (status, done) = call(&app, "/api/import/execute", &gm, json!({"json_text": json!({"imports": imports}).to_string(), "kind": "batch"})).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    let results = done["results"].as_array().unwrap();
    assert_eq!(results.iter().map(|r| r["ok"] == true).collect::<Vec<_>>(), [true, false, true], "one bad item does not block the rest: {done}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let (kind, tags, vis, body): (String, String, i64, String) = db
        .query_row("SELECT kind, tags, visible_to_players, body FROM entities WHERE name = 'Night Eye'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
    assert_eq!((kind.as_str(), tags.as_str(), vis), ("item", "SC-01, Standard Cyber, Eye", 0));
    assert!(body.contains("Benefit: See in the dark."));
}
