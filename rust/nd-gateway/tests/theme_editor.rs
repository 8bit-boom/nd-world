//! TH-25: the editor's two routes. `editor.json` gives the draft or the live theme as a document with its files named; `draft/save` makes a document the
//! person's draft. Who may use them, that a document cannot reach another world's files, that a file taken out can be brought back, and that a later save
//! keeps the look the draft started from.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

const SAVE: &str = "/worlds/1/theme/draft/save";
const DATA: &str = "/worlds/1/theme/editor.json";
const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><circle cx='4' cy='4' r='3' fill='#fff'/></svg>";

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

async fn save(t: &common::TestApp, cookie: &str, path: &str, theme: &Value) -> (StatusCode, Value) {
    let (s, _, b) = common::send(&t.app, "POST", path, cookie, Some(json!({"theme": theme})), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

async fn data(t: &common::TestApp, cookie: &str, path: &str) -> (StatusCode, Value) {
    let (s, _, b) = common::send(&t.app, "GET", path, cookie, None, &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

fn layered(layers: Value, assets: Value) -> Value {
    json!({"name": "Mine", "accent": "#aa2200", "hero": {"emblem": {"layers": layers}}, "assets": assets})
}

fn files(t: &common::TestApp, world: i64) -> usize {
    let dir = t.cfg.db_path.parent().unwrap().join("uploads/themes").join(world.to_string());
    std::fs::read_dir(dir).map(|d| d.count()).unwrap_or(0)
}

fn row_of_draft(t: &common::TestApp, user_theme: &str) -> Value {
    let text: String = db(t).query_row(&format!("SELECT {user_theme} FROM world_theme_drafts WHERE world_id = 1"), [], |r| r.get(0)).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn only_the_gm_and_the_worlds_owner_may_read_and_save() {
    let t = common::start("the_roles.db").await;
    for (id, who) in [(2, "owner"), (3, "assistant"), (4, "player")] {
        common::add_user(&t, id, &format!("{who}@x.test"), who);
    }
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#123456')", []).unwrap();
    let theme = json!({"name": "A", "bg": "#112233"});
    let owner = common::login(&t, "owner@x.test", "pw-owner@x.test").await;
    for (who, cookie) in [("gm", t.gm.clone()), ("owner", owner.clone())] {
        let (s, v) = save(&t, &cookie, SAVE, &theme).await;
        assert_eq!(s, StatusCode::OK, "{who} {v}");
        let (s, v) = data(&t, &cookie, DATA).await;
        assert_eq!(s, StatusCode::OK, "{who} {v}");
        assert_eq!(v["theme"]["bg"], "#112233", "{who}");
        assert_eq!(v["draft"], true);
        assert!(v["choices"]["emblems"].as_array().unwrap().len() > 10 && v["choices"]["animations"]["rotate"].is_array(), "{who}");
    }
    for who in ["assistant", "player"] {
        let cookie = common::login(&t, &format!("{who}@x.test"), &format!("pw-{who}@x.test")).await;
        assert_eq!(save(&t, &cookie, SAVE, &theme).await.0, StatusCode::FORBIDDEN, "{who}");
        assert_eq!(data(&t, &cookie, DATA).await.0, StatusCode::FORBIDDEN, "{who}");
    }
    // another world: the owner of world 1 is nobody there
    assert_eq!(save(&t, &owner, "/worlds/2/theme/draft/save", &theme).await.0, StatusCode::FORBIDDEN);
    assert_eq!(data(&t, &owner, "/worlds/2/theme/editor.json").await.0, StatusCode::FORBIDDEN);
    // signed out: the sign-in page, never the answer
    let (s, v) = save(&t, "", SAVE, &theme).await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection() || s == StatusCode::FORBIDDEN, "{s} {v}");
    let (s, v) = data(&t, "", DATA).await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection(), "{s} {v}");
    assert_eq!(data(&t, &t.gm, "/worlds/99/theme/editor.json").await.0, StatusCode::NOT_FOUND);
    assert_eq!(db(&t).query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get::<_, Option<String>>(0)).unwrap(), None, "saving a draft changes nothing live");
}

#[tokio::test]
async fn a_new_file_is_stored_once_named_afterwards_and_comes_back_after_being_taken_out() {
    let t = common::start("the_files.db").await;
    let new = layered(json!([{"asset": "a"}]), json!({"a": {"type": "svg", "svg": SVG}}));
    let (s, v) = save(&t, &t.gm, SAVE, &new).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["assets"]["a"]["url"].as_str().unwrap().starts_with("/uploads/themes/1/"), "{v}");
    assert_eq!(files(&t, 1), 1);
    // the document that comes back names the file, and saving it keeps the same one
    let (_, d) = data(&t, &t.gm, DATA).await;
    assert_eq!(d["theme"]["assets"]["a"], json!({"type": "svg", "stored": true}), "{d}");
    let stored = row_of_draft(&t, "theme_json");
    let (s, v) = save(&t, &t.gm, SAVE, &d["theme"]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(row_of_draft(&t, "theme_json"), stored, "the round trip loses nothing");
    // taken out, then put back (undo): the file is still there
    let (s, _) = save(&t, &t.gm, SAVE, &layered(json!([{"builtin": "moon"}]), json!({}))).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(files(&t, 1), 1, "kept for undo");
    let back = layered(json!([{"asset": "a"}]), json!({"a": {"type": "svg", "stored": true}}));
    let (s, v) = save(&t, &t.gm, SAVE, &back).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(row_of_draft(&t, "theme_json")["assets"], stored["assets"]);
    // Discard forgets the shelf and the file
    common::send(&t.app, "POST", "/worlds/1/theme/draft/discard", &t.gm, None, &[]).await;
    assert_eq!(files(&t, 1), 0);
}

#[tokio::test]
async fn a_document_cannot_name_another_worlds_file_and_bad_input_changes_nothing() {
    let t = common::start("the_foreign.db").await;
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#123456')", []).unwrap();
    let (s, v) = save(&t, &t.gm, "/worlds/2/theme/draft/save", &layered(json!([{"asset": "secret"}]), json!({"secret": {"type": "svg", "svg": SVG}}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let url = v["assets"]["secret"]["url"].clone();
    // by name, or with the other world's address written out
    for entry in [json!({"type": "svg", "stored": true}), json!({"type": "svg", "stored": true, "id": 1, "url": url})] {
        let (s, v) = save(&t, &t.gm, SAVE, &json!({"name": "x", "bg": "#000000", "hero": {"emblem": {"layers": [{"asset": "secret"}]}}, "assets": {"secret": entry}})).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(v["notes"].to_string().contains("not kept any more"), "{v}");
        assert!(!row_of_draft(&t, "theme_json").to_string().contains("uploads"), "{v}");
    }
    let before = row_of_draft(&t, "theme_json");
    for bad in [json!({}), json!({"name": "only a name"}), json!("text"), json!([1])] {
        let (s, v) = save(&t, &t.gm, SAVE, &bad).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad} {v}");
        assert_eq!(v["ok"], false);
    }
    assert_eq!(row_of_draft(&t, "theme_json"), before);
    // what the server does not know is said, not an error
    let (s, v) = save(&t, &t.gm, SAVE, &json!({"bg": "#101010", "wobble": 1})).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["notes"].to_string().contains("wobble"), "{v}");
}

#[tokio::test]
async fn a_later_save_still_notices_that_the_live_theme_changed() {
    let t = common::start("the_base.db").await;
    let (_, v) = save(&t, &t.gm, SAVE, &json!({"bg": "#111111"})).await;
    assert_eq!(v["stale"], false, "{v}");
    db(&t).execute("UPDATE worlds SET theme_json = '{\"bg\": \"#222222\"}' WHERE id = 1", []).unwrap();
    let (_, v) = save(&t, &t.gm, SAVE, &json!({"bg": "#333333"})).await;
    assert_eq!(v["stale"], true, "{v}");
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/1/theme/draft/apply", &t.gm, None, &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

/// The editor is told the look it loaded with and sends it back: a look applied while the page was open (before the first save) is noticed
#[tokio::test]
async fn the_first_save_notices_a_look_applied_since_the_editor_loaded() {
    let t = common::start("the_base_load.db").await;
    let (_, d) = data(&t, &t.gm, "/worlds/1/theme/editor.json").await;
    let base = d["base"].as_str().unwrap().to_string();
    db(&t).execute("UPDATE worlds SET theme_json = '{\"bg\": \"#222222\"}' WHERE id = 1", []).unwrap();
    let body = json!({"theme": {"bg": "#333333"}, "base": base});
    let (s, _, v) = common::send(&t.app, "POST", SAVE, &t.gm, Some(body), &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(serde_json::from_str::<Value>(&v).unwrap()["stale"], true, "{v}");
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/1/theme/draft/apply", &t.gm, None, &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::CONFLICT);
    // a page loaded now has the draft's own base
    let (_, d) = data(&t, &t.gm, "/worlds/1/theme/editor.json").await;
    assert_eq!(d["base"], json!(base));
}
