//! TH-22: moods over HTTP: who may switch, what a player's pages and sheet hold (only the mood that is on), a mood that is gone, clear, and the second screen.

mod common;

use axum::http::StatusCode;
use common::{add_user, login, send, send_form, start, TestApp};
use serde_json::{json, Value};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAEElEQVR4nGNwUBAAIgYIBQANDgHBNVfCUwAAAABJRU5ErkJggg==";

fn theme() -> Value {
    json!({"v": 2, "name": "Moods", "accent": "#e8b84a", "bg": "#101014", "text": "#eeeeee",
        "hero": {"emblem": {"layers": [{"builtin": "ouroboros"}]}},
        "surfaces": {"display": {}},
        "moods": {
            "blood_moon": {"label": "Blood Moon", "accent": "#c43a2e", "bg": "#0d0505", "ambience": "embers", "hero": {"emblem": {"layers": [{"builtin": "eye"}]}}},
            "secret_betrayal": {"label": "Betrayal Unmasked", "accent": "#33ff77", "backgrounds": {"page": {"layers": [{"asset": "traitor"}]}}}
        },
        "assets": {"traitor": {"type": "image", "data": PNG}}})
}

fn db(t: &TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn mood_of(t: &TestApp) -> Option<String> {
    db(t).query_row("SELECT theme_mood FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap()
}

fn signals(t: &TestApp) -> i64 {
    db(t).query_row("SELECT COALESCE((SELECT n FROM shared_state WHERE key = 'sig:1:mood'), 0)", [], |r| r.get(0)).unwrap()
}

async fn import(t: &TestApp, v: &Value) -> Value {
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    serde_json::from_str(&b).unwrap()
}

async fn set(t: &TestApp, cookie: &str, mood: &str) -> StatusCode {
    send_form(&t.app, "/worlds/1/mood", cookie, &format!("mood={mood}")).await.0
}

async fn page(t: &TestApp, cookie: &str, path: &str) -> String {
    let (s, _, b) = send(&t.app, "GET", path, cookie, None, &[("accept", "text/html,*/*")]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    b
}

/// The page and its theme sheet: everything the theme sends this person.
async fn page_and_sheet(t: &TestApp, cookie: &str, path: &str) -> (String, String) {
    let html = page(t, cookie, path).await;
    let at = html.find("/worlds/1/theme.css?v=").expect("a theme sheet is linked");
    let href = html[at..].split('"').next().unwrap();
    let (s, _, css) = send(&t.app, "GET", href, cookie, None, &[("accept", "text/css")]).await;
    assert_eq!(s, StatusCode::OK, "{href}");
    (html, css)
}

/// The names, labels, colours and file names that belong to the second mood.
fn secrets(t: &TestApp) -> Vec<String> {
    let stored: String = db(t).query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    let stored: Value = serde_json::from_str(&stored).unwrap();
    let url = stored["assets"]["traitor"]["url"].as_str().expect("stored");
    let file = url.rsplit('/').next().unwrap().split('.').next().unwrap();
    ["secret_betrayal", "Betrayal", "#33ff77", "traitor", file].map(str::to_string).to_vec()
}

#[tokio::test]
async fn a_players_pages_and_sheet_name_only_the_mood_that_is_on() {
    let t = start("th_mood_player.db").await;
    add_user(&t, 50, "player@example.test", "player");
    let out = import(&t, &theme()).await;
    assert!(out["ok"].as_bool().unwrap(), "{out}");
    let player = login(&t, "player@example.test", "pw-player@example.test").await;
    let secret = secrets(&t);
    let other = ["blood_moon", "Blood Moon", "#c43a2e", "#0d0505", "nd-amb-1", "eye.svg", "nd-mood\""];
    for path in ["/", "/search", "/account"] {
        let (html, css) = page_and_sheet(&t, &player, path).await;
        for s in secret.iter().map(String::as_str).chain(other) {
            assert!(!html.contains(s), "Normal {path}: {s}");
            assert!(!css.contains(s), "Normal sheet {path}: {s}");
        }
        assert!(!html.contains("id=\"nd-moods\"") && !html.contains("data-nd-mood"), "no list for a player");
        assert!(html.contains("--neon: #e8b84a !important"));
    }

    assert_eq!(set(&t, &t.gm, "blood_moon").await, StatusCode::SEE_OTHER);
    let (html, css) = page_and_sheet(&t, &player, "/").await;
    assert!(html.contains("--neon: #c43a2e !important") && html.contains("--bg: #0d0505 !important") && html.contains("eye.svg") && html.contains("nd-amb-1"), "{html}");
    assert!(css.contains(":root:not(#nd-mood):not([data-theme=\"contrast\"]){--neon:#c43a2e !important;--bg:#0d0505 !important;"), "{css}");
    for s in &secret {
        assert!(!html.contains(s.as_str()) && !css.contains(s.as_str()), "{s}");
    }
    assert!(!html.contains("blood_moon") && !html.contains("Blood Moon") && !html.contains("id=\"nd-moods\""));
    // the world's own accent is not changed, and the settings form still shows it
    let accent: String = db(&t).query_row("SELECT accent FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(accent, "#e8b84a");

    assert_eq!(set(&t, &t.gm, "secret_betrayal").await, StatusCode::SEE_OTHER);
    let (html, css) = page_and_sheet(&t, &player, "/").await;
    assert!(css.contains(&secret[4]) && html.contains("--neon: #33ff77"), "the mood that is on is shown with its picture: {css}");
    assert!(!css.contains("#c43a2e") && !html.contains("eye.svg") && !html.contains("Betrayal"));
    assert_eq!(set(&t, &t.gm, "normal").await, StatusCode::SEE_OTHER);
    assert_eq!(mood_of(&t), None);
}

#[tokio::test]
async fn the_gm_owner_and_assistants_switch_and_nobody_else() {
    let t = start("th_mood_perm.db").await;
    add_user(&t, 50, "owner@example.test", "owner");
    add_user(&t, 51, "assist@example.test", "assistant");
    add_user(&t, 52, "player@example.test", "player");
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#00f0ff')", []).unwrap();
    db(&t).execute("UPDATE worlds SET theme_json = ?1 WHERE id = 2", [json!({"moods": {"dusk": {"label": "Dusk", "accent": "#ffffff"}}}).to_string()]).unwrap();
    import(&t, &theme()).await;
    for who in ["owner@example.test", "assist@example.test"] {
        let c = login(&t, who, &format!("pw-{who}")).await;
        let before = signals(&t);
        assert_eq!(set(&t, &c, "blood_moon").await, StatusCode::SEE_OTHER, "{who}");
        assert_eq!((mood_of(&t).as_deref(), signals(&t)), (Some("blood_moon"), before + 1), "{who}: one signal");
        assert_eq!(set(&t, &c, "blood_moon").await, StatusCode::SEE_OTHER);
        assert_eq!(signals(&t), before + 1, "no signal when nothing changed");
        let html = page(&t, &c, "/").await;
        assert!(html.contains("id=\"nd-moods\"") && html.contains("Betrayal Unmasked"), "{who} has the list");
        assert_eq!(set(&t, &c, "").await, StatusCode::SEE_OTHER);
        let (s, _, _) = send_form(&t.app, "/worlds/2/mood", &c, "mood=dusk").await;
        assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "{who} another world: {s}");
    }
    let player = login(&t, "player@example.test", "pw-player@example.test").await;
    let s = set(&t, &player, "blood_moon").await;
    assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "player: {s}");
    let s = set(&t, "", "blood_moon").await;
    assert!(s == StatusCode::UNAUTHORIZED || s == StatusCode::FORBIDDEN || s == StatusCode::SEE_OTHER || s == StatusCode::NOT_FOUND, "signed out: {s}");
    assert_eq!(mood_of(&t), None, "neither switched");
    assert_eq!(set(&t, &t.gm, "no_such").await, StatusCode::NOT_FOUND);
    for path in ["/campaign", "/cockpit"] {
        let html = page(&t, &t.gm, path).await;
        assert!(html.contains("<select data-nd-mood") && html.contains(">Blood Moon</option>"), "{path}");
    }
}

#[tokio::test]
async fn a_mood_that_is_gone_falls_back_to_normal_and_clear_resets_it() {
    let t = start("th_mood_gone.db").await;
    import(&t, &theme()).await;
    assert_eq!(set(&t, &t.gm, "secret_betrayal").await, StatusCode::SEE_OTHER);
    let mut next = theme();
    next["moods"].as_object_mut().unwrap().shift_remove("secret_betrayal");
    let before = signals(&t);
    import(&t, &next).await;
    assert_eq!((mood_of(&t), signals(&t)), (None, before + 1));
    // a name left in the column that the theme does not have shows as Normal
    db(&t).execute("UPDATE worlds SET theme_mood = 'gone' WHERE id = 1", []).unwrap();
    assert!(page(&t, &t.gm, "/").await.contains("--neon: #e8b84a"));
    import(&t, &next).await;
    assert_eq!(set(&t, &t.gm, "blood_moon").await, StatusCode::SEE_OTHER);
    assert!(send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await.0.is_redirection());
    assert_eq!(mood_of(&t), None);
}

#[tokio::test]
async fn the_second_screen_follows_the_mood_and_the_import_says_what_does_not_read() {
    let t = start("th_mood_screen.db").await;
    let mut v = theme();
    v["moods"]["blood_moon"]["text"] = json!("#222222");
    let out = import(&t, &v).await;
    let notes = out["notes"].to_string();
    assert!(notes.contains("Mood \u{201c}Blood Moon\u{201d}: Body text on the background"), "{notes}");
    let before = page(&t, &t.gm, "/display").await;
    assert!(before.contains("nd-theme-mood.js") && !before.contains("eye.svg"));
    assert_eq!(set(&t, &t.gm, "blood_moon").await, StatusCode::SEE_OTHER);
    let after = page(&t, &t.gm, "/display").await;
    assert!(after.contains("eye.svg") && after.contains("nd-amb-1"), "{after}");
    let link = |h: &str| h[h.find("theme.css?surface=display").unwrap()..].split('"').next().unwrap().to_string();
    assert_ne!(link(&before), link(&after));
    let (s, _, css) = send(&t.app, "GET", &format!("/worlds/1/{}", link(&after)), &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(css.contains("#0d0505"), "{css}");
    // the theme page's preview of a draft shows the draft as Normal
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/draft/import", &t.gm, &[], Some(("file", "t.json", "application/json", theme().to_string().into_bytes())), &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let preview = page(&t, &t.gm, "/?theme_preview=1").await;
    assert!(preview.contains("--neon: #e8b84a") && !preview.contains("id=\"nd-moods\""), "{preview}");
}
