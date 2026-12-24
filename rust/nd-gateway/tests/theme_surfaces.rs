//! TH-10: per-page looks and the light pair over HTTP: a player's sheet and pages hold nothing of the GM's surface, each page says which surface it is, a light
//! pair reaches the page, and a sheet too big for the page is refused at import.

mod common;

use axum::http::StatusCode;
use common::{add_user, login, send_form, start, TestApp};
use serde_json::{json, Value};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGNwUBAAIgYIBQANDgHBNVfCUwAAAABJRU5ErkJggg==";

fn theme() -> Value {
    json!({"v": 2, "name": "Surfaces", "bg": "#101014", "text": "#eeeeee", "modes": {"light": {"bg": "#f4e9d0"}},
        "surfaces": {
            "home": {"ambience": "embers"},
            "player_home": {"backgrounds": {"page": "stars"}},
            "entity": {"backgrounds": {"page": "parchment"}, "kinds": {"creature": {"background": "runes", "emblem": {"builtin": "eye"}}}},
            "room": {"motion": false, "emblem": false},
            "gm": {"backgrounds": {"page": {"layers": [{"asset": "villain"}]}}}
        },
        "assets": {"villain": {"type": "image", "data": PNG}}})
}

async fn import(t: &TestApp, cookie: &str, v: &Value) -> (StatusCode, Value) {
    let (status, _, body) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", cookie, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

async fn page(t: &TestApp, cookie: &str, path: &str) -> String {
    let (s, _, b) = common::send(&t.app, "GET", path, cookie, None, &[("accept", "text/html,*/*")]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    b
}

fn db(t: &TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn surface(html: &str) -> Option<&str> {
    let body = &html[html.find("<body")?..];
    let tag = &body[..body.find('>')?];
    tag.split("data-surface=\"").nth(1)?.split('"').next()
}

fn sheet_path(html: &str) -> String {
    let at = html.find("/worlds/1/theme.css?v=").expect("a theme sheet is linked");
    html[at..].split('"').next().unwrap().to_string()
}

#[tokio::test]
async fn a_players_sheet_and_pages_hold_nothing_of_the_gm_surface() {
    let t = start("theme_surfaces_player").await;
    add_user(&t, 2, "p@x.test", "player");
    let gm = t.gm.clone();
    let p = login(&t, "p@x.test", "pw-p@x.test").await;
    let (s, v) = import(&t, &gm, &theme()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row: String = db(&t).query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    let url = serde_json::from_str::<Value>(&row).unwrap()["assets"]["villain"]["url"].as_str().unwrap().to_string();
    let hash = url.rsplit('/').next().unwrap().split('.').next().unwrap().to_string();
    db(&t).execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'creature', 'Beast', '', '', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();

    let gm_search = page(&t, &gm, "/search").await;
    let gm_sheet = page(&t, &gm, &sheet_path(&gm_search)).await;
    assert_eq!(surface(&gm_search), Some("gm"));
    assert!(gm_sheet.contains(&hash) && gm_search.contains("nd-bg-gm-l0"), "{gm_sheet}");

    for path in ["/", "/search", "/entity/900", "/kind/creature"] {
        let html = page(&t, &p, path).await;
        assert!(!html.contains(&hash) && !html.contains("villain") && !html.contains("nd-bg-gm-"), "{path}");
        let href = sheet_path(&html);
        assert_ne!(href, sheet_path(&gm_search), "the hash covers the role");
        let css = page(&t, &p, &href).await;
        assert!(!css.contains(&hash) && !css.contains("villain") && !css.contains("data-surface=\"gm\""), "{path}");
        // and asking with the GM's address changes nothing
        let css = page(&t, &p, &sheet_path(&gm_search)).await;
        assert!(!css.contains(&hash));
    }
}

#[tokio::test]
async fn each_page_has_its_surface_and_the_light_pair_is_in_the_page() {
    let t = start("theme_surfaces_routes").await;
    add_user(&t, 2, "p@x.test", "player");
    let gm = t.gm.clone();
    let p = login(&t, "p@x.test", "pw-p@x.test").await;
    assert_eq!(import(&t, &gm, &theme()).await.0, StatusCode::OK);
    db(&t).execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'creature', 'Beast', '', '', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();

    for (path, want) in [("/", Some("home")), ("/?as=player", Some("player_home")), ("/entity/900", Some("entity")), ("/campaign", Some("room")), ("/search", Some("gm")), ("/dice", None), ("/maps", None), ("/combat", None)] {
        assert_eq!(surface(&page(&t, &gm, path).await), want, "{path}");
    }
    assert_eq!(surface(&page(&t, &p, "/").await), Some("player_home"));
    assert_eq!(surface(&page(&t, &p, "/search").await), Some("player"));

    let home = page(&t, &gm, "/").await;
    assert!(home.contains("nd-ambience--hero"), "the home page's own ambience");
    assert!(home.contains(":root[data-theme=\"light\"]{--bg:#f4e9d0 !important;"), "the light side of the pair");
    assert!(home.contains("@media print { html:root:not(#nd-print)"), "black on white on paper");
    let beast = page(&t, &gm, "/entity/900").await;
    assert!(beast.contains("data-kind=\"creature\"") && beast.contains("nd-bg-kcreature-l0") && beast.contains("class=\"nd-kind-emblem\""));
    let room = page(&t, &gm, "/campaign").await;
    assert!(room.contains("data-still=\"1\"") && !room.contains("nd-ambience--"));
    // an embedded window keeps its surface colours and no decoration
    let embedded = page(&t, &gm, "/entity/900?embed=1").await;
    assert!(!embedded.contains("nd-bg--page"));
    // the export reads back the same
    let file = page(&t, &gm, "/worlds/1/theme/export.json").await;
    let file: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(file["surfaces"]["entity"]["kinds"]["creature"]["emblem"]["builtin"], "eye");
    assert_eq!(file["modes"]["light"]["bg"], "#f4e9d0");
    assert_eq!(import(&t, &gm, &file).await.0, StatusCode::OK);
    let again: Value = serde_json::from_str(&page(&t, &gm, "/worlds/1/theme/export.json").await).unwrap();
    assert_eq!(again, file);
}

#[tokio::test]
async fn a_sheet_over_the_limit_is_refused_with_the_reason_and_changes_nothing() {
    let t = start("theme_surfaces_big").await;
    let gm = t.gm.clone();
    let areas: serde_json::Map<String, Value> = ["nav", "card", "panel", "button", "button_primary", "input", "tab", "chip", "heading", "table", "dialog", "quote", "link"]
        .iter()
        .map(|a| (a.to_string(), json!({"bg": "#202030", "text": "#ffffff", "border": "#ff8800", "radius": 6, "border_width": 3, "border_style": "double", "shadow": "glow", "alpha": 0.9})))
        .collect();
    let surfaces: serde_json::Map<String, Value> = ["home", "player_home", "entity", "room", "gm", "player"].iter().map(|s| (s.to_string(), json!({"areas": areas}))).collect();
    let (s, v) = import(&t, &gm, &json!({"v": 2, "shape": "cut thick glow", "areas": areas, "surfaces": surfaces, "modes": {"light": {"bg": "#ffffff"}}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("style sheet"), "{v}");
    let row: Option<String> = db(&t).query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert!(row.unwrap_or_default().is_empty());
    let (s, _, _) = send_form(&t.app, "/worlds/1/theme/draft/preset", &gm, "preset=gothic").await;
    assert_eq!(s, StatusCode::SEE_OTHER);
}
