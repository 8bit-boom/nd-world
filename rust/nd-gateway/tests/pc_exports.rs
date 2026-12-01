//! Downloading a player character as .json / .md / .pdf (and .ndc): the GM, and the player who owns it.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn get(app: &axum::Router, path: &str, cookie: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let req = Request::builder().method("GET").uri(path).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, to_bytes(body, 16 * 1024 * 1024).await.unwrap().to_vec())
}

#[tokio::test]
async fn characters_can_be_downloaded() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("pcx.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-pcx-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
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
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-pcx-key", now));

    // a character made the way the importer makes them (stats, equipment, feats ...), one owned by the player
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO player_characters (world_id, name, player_name, race, char_class, level, xp, backstory, notes, stats_json, skills_json, currency_json, equipment_json, feats_json, attacks_json, max_hp, current_hp, owner_user_id, created_at, updated_at)
                VALUES (1, 'Anders de Valliere', 'Pia', 'Human', 'Hunter', 3, 120, 'A quiet exile.', 'n', '{\"STR\": 12, \"DEX\": 14}', '{\"Stealth\": 2}', '{\"gold\": 5}', '[\"Rope\", \"Torch\"]', '[]',
                '[{\"name\": \"Knife\", \"damage\": \"1d4\"}]', 10, 8, 50, '2026-12-02 10:00:00.000000', '2026-12-02 10:00:00.000000')", []).unwrap();
    let id: i64 = db.query_row("SELECT id FROM player_characters ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
    drop(db);

    for round in ["plain", "non-ascii", "russian", "odd"] {
    if round == "non-ascii" {
        // what real players write: an em dash, accents, a curly apostrophe, an emoji
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        db.execute("UPDATE player_characters SET name = ?2, backstory = ?3, notes = 'caf\u{e9}', equipment_json = '[\"Corde \u{e9}paisse\"]' WHERE id = ?1",
            rusqlite::params![id, "Zo\u{eb} O'Neil, the Brave \u{1f319}", "A quiet exile \u{2014} it\u{2019}s complicated"]).unwrap();
    }
    if round == "russian" {
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        db.execute("UPDATE player_characters SET name = ?2, player_name = ?3, race = ?4, char_class = ?5, backstory = ?6, notes = ?7, equipment_json = ?8, skills_json = ?9, attacks_json = ?10 WHERE id = ?1",
            rusqlite::params![id, "\u{410}\u{43d}\u{434}\u{440}\u{435}\u{439} \u{412}\u{430}\u{43b}\u{44c}\u{435}\u{440}", "\u{41f}\u{438}\u{44f}", "\u{427}\u{435}\u{43b}\u{43e}\u{432}\u{435}\u{43a}", "\u{41e}\u{445}\u{43e}\u{442}\u{43d}\u{438}\u{43a}",
                "\u{422}\u{438}\u{445}\u{438}\u{439} \u{438}\u{437}\u{433}\u{43d}\u{430}\u{43d}\u{43d}\u{438}\u{43a} \u{2014} \u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}", "\u{417}\u{430}\u{43c}\u{435}\u{442}\u{43a}\u{430}",
                "[\"\u{412}\u{435}\u{440}\u{435}\u{432}\u{43a}\u{430}\", \"\u{424}\u{430}\u{43a}\u{435}\u{43b}\"]", "{\"\u{421}\u{43a}\u{440}\u{44b}\u{442}\u{43d}\u{43e}\u{441}\u{442}\u{44c}\": 2}",
                "[{\"name\": \"\u{41d}\u{43e}\u{436}\", \"damage\": \"1d4\"}]"]).unwrap();
    }
    if round == "odd" {
        // data no exact builder is sure of: a list where an object belongs, fractions, Russian labels
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        db.execute("UPDATE player_characters SET custom_fields_json = '[1, 2]', stats_json = '{\"STR\": 12.5}', currency_json = '{\"\u{437}\u{43e}\u{43b}\u{43e}\u{442}\u{43e}\": 5.5}', conditions_json = '{\"x\": 1}' WHERE id = ?1", [id]).unwrap();
    }
    for (who, cookie) in [("gm", &gm), ("owner", &player)] {
        for (ext, ctype) in [("json", "json"), ("md", "markdown"), ("pdf", "pdf")] {
            let (status, headers, bytes) = get(&app, &format!("/characters/{id}/export.{ext}"), cookie).await;
            assert_eq!(status, StatusCode::OK, "{round} {who} .{ext}: {} {}", status, String::from_utf8_lossy(&bytes).chars().take(200).collect::<String>());
            let disp = headers.get(header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).unwrap_or("");
            assert!(disp.contains("attachment") && disp.contains(&format!(".{ext}")), "{round} {who} .{ext}: Content-Disposition {disp:?}");
            if round == "non-ascii" { assert!(disp.contains("filename*=UTF-8''Zo%C3%AB%20ONeil%20the%20Brave"), "the saved file keeps the name: {disp}"); }
            assert!(!bytes.is_empty());
            if ext == "pdf" { assert!(bytes.starts_with(b"%PDF"), "{who} a real PDF"); }
            if ext == "json" { let v: Value = serde_json::from_slice(&bytes).unwrap(); assert!(!v["name"].as_str().unwrap().is_empty()); }
            if ext == "md" && round == "odd" { let t = String::from_utf8_lossy(&bytes).to_string(); assert!(t.contains("## Custom fields") && t.contains("5.5"), "the plain listing has the data: {t}"); }
            if ext == "md" { assert!(String::from_utf8_lossy(&bytes).starts_with("# ")); }
            let _ = ctype;
        }
    }
    }
    // somebody else's character is not for download
    let (status, _, _) = get(&app, &format!("/characters/{id}/export.json"), "").await;
    assert!(!status.is_success(), "{status}");
}
