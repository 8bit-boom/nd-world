//! Applying a staged World Workbench change makes a normal row: real dates (so the page opens), a known kind, and for a random table its slug.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string())
}

#[tokio::test]
async fn applied_changes_make_normal_rows() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("wba.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let stage = |op: &'static str, kind: &'static str, payload: Value| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let (s, draft) = call(&app, "POST", "/api/ai/projects/11/changes", &gm, json!({"operation_id": op, "kind": kind, "action": "create", "title": op, "payload": payload})).await;
            assert_eq!(s, StatusCode::OK, "{draft}");
            let cid = serde_json::from_str::<Value>(&draft).unwrap()["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap();
            call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await
        }
    };

    // an unknown kind is refused when the draft is staged, and nothing is created
    let (s, body) = call(&app, "POST", "/api/ai/projects/11/changes", &gm, json!({"operation_id": "bad-kind", "kind": "entity", "action": "create", "title": "x", "payload": {"kind": "not-a-real-kind", "name": "Nobody"}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("character, location"), "the answer names the kinds: {body}");

    let (s, b) = stage("npc", "entity", json!({"kind": "NPC", "name": "Warden Rusk", "summary": "A warden", "visible_to_players": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("q", "quest", json!({"title": "Hold the gate", "summary": "s", "body": "b"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("f", "fact", json!({"content": "The gate holds."})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("sess", "session", json!({"title": "The siege", "summary": "recap"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("tbl", "random_table", json!({"name": "Gate rumours", "category": "rumours", "description": "d", "entries": [{"label": "A"}]})).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    for (table, col) in [("entities", "name = 'Warden Rusk'"), ("quests", "title = 'Hold the gate'"), ("facts", "content = 'The gate holds.'"), ("game_sessions", "title = 'The siege'")] {
        let ty: String = db.query_row(&format!("SELECT typeof(created_at) || '/' || typeof(updated_at) FROM {table} WHERE {col}"), [], |r| r.get(0)).unwrap();
        assert_eq!(ty, "text/text", "{table}: dates are written as text, as every other writer does");
    }
    let slug: String = db.query_row("SELECT slug FROM random_tables WHERE name = 'Gate rumours'", [], |r| r.get(0)).unwrap();
    assert!(!slug.is_empty());
    let (id, kind): (i64, String) = db.query_row("SELECT id, kind FROM entities WHERE name = 'Warden Rusk'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(kind, "character", "an NPC is a character here");
    let qid: i64 = db.query_row("SELECT id FROM quests WHERE title = 'Hold the gate'", [], |r| r.get(0)).unwrap();
    let sid: i64 = db.query_row("SELECT id FROM game_sessions WHERE title = 'The siege'", [], |r| r.get(0)).unwrap();
    drop(db);
    for path in [format!("/entity/{id}"), format!("/quests/{qid}"), format!("/sessions/{sid}")] {
        let (s, page) = call(&app, "GET", &path, &gm, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{path} opens: {}", page.chars().take(120).collect::<String>());
    }
}

#[tokio::test]
async fn evidence_quotes_the_body_where_it_matches() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("wbe.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let body = format!("{} The silver unicorn drinks only at the cold spring. {}", "Dust and old stone. ".repeat(200), "Nothing more to say. ".repeat(50));
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'location', 'The Hollow', 'A quiet place', ?1, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", [&body]).unwrap();
    drop(db);
    let (s, b) = call(&app, "POST", "/api/ai/projects/11/sources", &gm, json!({"kind": "entity", "ref": "801"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let sources: Value = serde_json::from_str(&b).unwrap();
    let full = sources["sources"][0]["full_text"].as_str().unwrap();
    assert!(full.contains("silver unicorn"), "the source holds the body, not only the summary");
    let (s, b) = call(&app, "POST", "/api/ai/projects/11/evidence", &gm, json!({"query": "unicorn spring"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ev: Value = serde_json::from_str(&b).unwrap();
    let excerpt = ev["citations"][0]["excerpt"].as_str().unwrap();
    assert!(excerpt.starts_with('\u{2026}') && excerpt.contains("silver unicorn"), "the citation quotes where it matched, not the start of the source: {excerpt}");
    // asking again rewrites nothing
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let before: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks", [], |r| r.get(0)).unwrap();
    drop(db);
    call(&app, "POST", "/api/ai/projects/11/evidence", &gm, json!({"query": "unicorn"})).await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let after: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks", [], |r| r.get(0)).unwrap();
    assert_eq!(before, after);
    assert!(before > 0);
}

/// The continuity audit does not cry wolf at the hiding blocks the app is built on; it reports the ones that would leak.
#[tokio::test]
async fn the_audit_flags_unclosed_hiding_blocks_only() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("wau.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    for (id, name, body) in [(901, "Fine Page", "Public text. [gmonly]the secret[/gmonly] more public."), (902, "Leaky Page", "Public text. [gmonly]the secret that never ends"),
                             (903, "Leaky Reveal", "[reveal=2030-01-01]later")] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 's', ?3, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, name, body]).unwrap();
    }
    drop(db);
    let (s, b) = call(&app, "POST", "/api/ai/projects/11/audit", &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let out: Value = serde_json::from_str(&b).unwrap();
    let titles: Vec<String> = out["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "visibility_boundary").map(|f| f["title"].as_str().unwrap().to_string()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles.iter().any(|t| t.contains("Leaky Page")) && titles.iter().any(|t| t.contains("Leaky Reveal")) && !titles.iter().any(|t| t.contains("Fine Page")), "{titles:?}");
}
