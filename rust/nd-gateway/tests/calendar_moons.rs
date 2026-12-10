//! Moon colours: the GM changes the lit colour and the dark side from the calendar; only real colours are stored and drawn.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

async fn send(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let (status, _, text) = common::send(app, method, path, cookie, if body.is_null() { None } else { Some(body) }, &[]).await;
    (status, text)
}

#[tokio::test]
async fn the_gm_recolours_the_moons() {
    let t = common::start("moon.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    common::add_user(&t, 50, "p@example.test", "player");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let config = json!({"era_name": "Year", "current_day": 1, "days_per_week": 7,
        "months": [{"name": "Albivigila", "days": 30}],
        "moons": [{"name": "Pale", "cycle_days": 29, "offset": 0, "color": "#cccccc"}, {"name": "Red", "cycle_days": 11, "offset": 3, "color": "red;position:fixed"}]});
    db.execute("DELETE FROM world_calendars WHERE world_id = 1", []).unwrap();
    db.execute("INSERT INTO world_calendars (world_id, config_json) VALUES (1, ?1)", [config.to_string()]).unwrap();
    drop(db);
    let player = common::login(&t, "p@example.test", "pw-p@example.test").await;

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
