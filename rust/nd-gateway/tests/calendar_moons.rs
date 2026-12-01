//! Moon colours: the GM changes the lit colour and the dark side from the calendar; only real colours are stored and drawn.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, String::from_utf8_lossy(&to_bytes(body, 8 * 1024 * 1024).await.unwrap()).to_string())
}

#[tokio::test]
async fn the_gm_recolours_the_moons() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("moon.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-moon-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let config = json!({"era_name": "Year", "current_day": 1, "days_per_week": 7,
        "months": [{"name": "Albivigila", "days": 30}],
        "moons": [{"name": "Pale", "cycle_days": 29, "offset": 0, "color": "#cccccc"}, {"name": "Red", "cycle_days": 11, "offset": 3, "color": "red;position:fixed"}]});
    db.execute("DELETE FROM world_calendars WHERE world_id = 1", []).unwrap();
    db.execute("INSERT INTO world_calendars (world_id, config_json) VALUES (1, ?1)", [config.to_string()]).unwrap();
    drop(db);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-moon-key", now));

    // a colour that is not a colour never reaches the page
    let (status, page) = send(&app, "GET", "/calendar", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(!page.contains("red;position:fixed"), "a style cannot be smuggled in through a moon's colour");
    assert!(page.contains("id=\"moon-colors-btn\""), "the GM has the editor");
    // the editor's script must sit in an inline <script> (a script tag with a src ignores what is written inside it)
    let at = page.find("const MOONS").expect("the editor script is on the page");
    let tag_start = page[..at].rfind("<script").unwrap();
    let tag = &page[tag_start..page[tag_start..].find('>').map(|i| tag_start + i).unwrap()];
    assert!(!tag.contains("src="), "the moon colour script is inside a script tag that has a src: {tag}");
    if let Ok(path) = std::env::var("DUMP_CALENDAR_PAGE") { std::fs::write(path, &page).unwrap(); }

    // players cannot change them
    let (status, _) = send(&app, "POST", "/api/calendar/moon-colors", &player, json!({"moons": [{"index": 0, "color": "#ff0000"}]})).await;
    assert!(!status.is_success(), "{status}");
    // bad input
    let (status, _) = send(&app, "POST", "/api/calendar/moon-colors", &gm, json!({"moons": [{"index": 0, "color": "red"}]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(&app, "POST", "/api/calendar/moon-colors", &gm, json!({"moons": [{"index": 9, "color": "#ff0000"}]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // the change
    let (status, out) = send(&app, "POST", "/api/calendar/moon-colors", &gm, json!({"moons": [{"index": 0, "color": "#ffcc00", "dark_color": "#001133"}, {"index": 1, "color": "#aa0000"}]})).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["moons"][0]["color"], "#ffcc00");
    assert_eq!(out["moons"][0]["dark_color"], "#001133");
    assert_eq!(out["moons"][1]["color"], "#aa0000");
    assert_eq!(out["moons"][0]["name"], "Pale", "the rest of the moon is kept");
    let (_, page) = send(&app, "GET", "/calendar", &gm, Value::Null).await;
    assert!(page.contains("background:#ffcc00") && page.contains("background:#001133") && page.contains("background:#aa0000"), "the calendar draws the new colours");

    // back to the theme's dark side
    let (_, out) = send(&app, "POST", "/api/calendar/moon-colors", &gm, json!({"moons": [{"index": 0, "dark_color": ""}]})).await;
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["moons"][0]["dark_color"], "");
    let (_, page) = send(&app, "GET", "/calendar", &gm, Value::Null).await;
    assert!(!page.contains("background:#001133"));
}
