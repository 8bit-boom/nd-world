//! TH-05: export, history and revert of a world's theme.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn worm() -> Value {
    serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/theme_worm.json")).unwrap()).unwrap()
}

async fn import(t: &common::TestApp, cookie: &str, world: i64, v: &Value) -> StatusCode {
    let (s, _, _) = common::send_multipart(&t.app, &format!("/worlds/{world}/theme/import"), cookie, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), ).await;
    s
}

fn state(t: &common::TestApp, world: i64) -> (String, Option<String>) {
    db(t).query_row("SELECT accent, theme_json FROM worlds WHERE id=?1", [world], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

fn history(t: &common::TestApp, world: i64) -> Vec<i64> {
    let c = db(t);
    let mut st = c.prepare("SELECT id FROM world_theme_history WHERE world_id=?1 ORDER BY id DESC").unwrap();
    st.query_map([world], |r| r.get(0)).unwrap().flatten().collect()
}

fn hashes(t: &common::TestApp, world: i64) -> Vec<String> {
    let c = db(t);
    let mut st = c.prepare("SELECT sha256 FROM world_theme_assets WHERE world_id=?1 ORDER BY sha256").unwrap();
    st.query_map([world], |r| r.get(0)).unwrap().flatten().collect()
}

#[tokio::test]
async fn export_then_import_gives_the_same_theme_and_the_same_asset_hashes() {
    let t = common::start("thx_round.db").await;
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Copy', 'copy', '#00f0ff')", []).unwrap();
    assert!(import(&t, &t.gm, 1, &worm()).await.is_redirection());
    let (s, h, body) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(h.get("content-disposition").unwrap().to_str().unwrap().contains("-theme.json"));
    let file: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(file["name"], "Chronicles of the Worm");
    assert_eq!(file["accent"], "#e8b84a");
    assert!(file["assets"]["worm"]["svg"].as_str().unwrap().contains("<svg"), "the drawing is inline");
    assert!(import(&t, &t.gm, 2, &file).await.is_redirection());
    let (a1, t1) = state(&t, 1);
    let (a2, t2) = state(&t, 2);
    assert_eq!(a1, a2);
    let (mut v1, mut v2): (Value, Value) = (serde_json::from_str(&t1.unwrap()).unwrap(), serde_json::from_str(&t2.unwrap()).unwrap());
    // the addresses name each world's own folder; everything else is the same
    for v in [&mut v1, &mut v2] {
        v["assets"]["worm"]["url"] = json!("-");
        v["assets"]["worm"]["id"] = json!(0);
    }
    assert_eq!(v1, v2);
    assert_eq!(hashes(&t, 1), hashes(&t, 2), "the same drawing bytes");
    // and a second export of the copy is the same file
    let (_, _, again) = common::send(&t.app, "GET", "/worlds/2/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&again).unwrap(), file);
}

#[tokio::test]
async fn a_picture_survives_the_round_trip_byte_for_byte() {
    use base64::Engine;
    let t = common::start("thx_pic.db").await;
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Copy', 'copy', '#00f0ff')", []).unwrap();
    let mut png = vec![];
    let img = image::RgbaImage::from_fn(64, 32, |x, y| image::Rgba([x as u8 * 4, y as u8 * 8, 90, 255]));
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let th = json!({"v": 2, "bg": "#101010", "hero": {"emblem": {"layers": [{"asset": "pic"}]}}, "assets": {"pic": {"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(&png)}}});
    assert!(import(&t, &t.gm, 1, &th).await.is_redirection());
    let (_, _, body) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &t.gm, None, &[]).await;
    let file: Value = serde_json::from_str(&body).unwrap();
    assert!(import(&t, &t.gm, 2, &file).await.is_redirection());
    assert_eq!(hashes(&t, 1), hashes(&t, 2));
    assert_eq!(hashes(&t, 1).len(), 1);
}

#[tokio::test]
async fn only_a_theme_manager_may_export() {
    let t = common::start("thx_perm.db").await;
    import(&t, &t.gm, 1, &worm()).await;
    common::add_user(&t, 80, "ow@example.test", "owner");
    common::add_user(&t, 81, "as@example.test", "assistant");
    common::add_user(&t, 82, "pl@example.test", "player");
    for (who, email, ok) in [("owner", "ow@example.test", true), ("assistant", "as@example.test", false), ("player", "pl@example.test", false)] {
        let c = common::login(&t, email, &format!("pw-{email}")).await;
        let (s, _, b) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &c, None, &[]).await;
        assert_eq!(s == StatusCode::OK, ok, "{who}: {s} {b}");
        if !ok {
            assert!(!b.contains("Chronicles"), "{who} got the theme");
        }
    }
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", "", None, &[]).await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection(), "signed out: {s}");
    // the owner of world 1 cannot export another world, which has a theme too
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent, theme_json) VALUES (2, 'Other', 'other', '#00f0ff', '{\"name\":\"Secret\"}')", []).unwrap();
    let c = common::login(&t, "ow@example.test", "pw-ow@example.test").await;
    let (s, _, b) = common::send(&t.app, "GET", "/worlds/2/theme/export.json", &c, None, &[]).await;
    assert_ne!(s, StatusCode::OK);
    assert!(!b.contains("Secret"));
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/3/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (4, 'Plain', 'plain', '#00f0ff')", []).unwrap();
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/4/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no theme, nothing to export");
}

#[tokio::test]
async fn one_wrong_import_is_undone_with_one_revert_including_the_accent_and_the_drawing() {
    let t = common::start("thx_revert.db").await;
    db(&t).execute("UPDATE worlds SET accent='#123456' WHERE id=1", []).unwrap();
    assert!(import(&t, &t.gm, 1, &worm()).await.is_redirection());
    let worm_state = state(&t, 1);
    assert_eq!(worm_state.0, "#e8b84a");
    // the wrong import
    assert!(import(&t, &t.gm, 1, &json!({"name": "Oops", "accent": "#ff0000", "bg": "#220000"})).await.is_redirection());
    assert_eq!(state(&t, 1).0, "#ff0000");
    assert_eq!(hashes(&t, 1).len(), 1, "history still names the drawing");
    let newest = history(&t, 1)[0];
    let (s, _, _) = common::send_form(&t.app, &format!("/worlds/1/theme/revert/{newest}"), &t.gm, "").await;
    assert!(s.is_redirection(), "{s}");
    assert_eq!(state(&t, 1), worm_state, "accent, theme and drawing are back");
    // a revert can be reverted
    let again = history(&t, 1)[0];
    let (s, _, _) = common::send_form(&t.app, &format!("/worlds/1/theme/revert/{again}"), &t.gm, "").await;
    assert!(s.is_redirection());
    assert_eq!(state(&t, 1).0, "#ff0000");
    // the page lists the saved looks
    let (_, _, page) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[]).await;
    assert!(page.contains("id=\"theme-history\"") && page.contains("/theme/revert/") && page.contains("replaced by import"), "{}", page.len());
    assert!(page.contains("/worlds/1/theme/export.json"));
}

#[tokio::test]
async fn only_ten_looks_are_kept_and_the_oldest_assets_go_with_them() {
    let t = common::start("thx_keep.db").await;
    import(&t, &t.gm, 1, &worm()).await;
    for i in 0..13 {
        assert!(import(&t, &t.gm, 1, &json!({"name": format!("T{i}"), "bg": "#101010"})).await.is_redirection());
    }
    // ten newest looks, and the pinned first one (TH-17 e)
    assert_eq!(history(&t, 1).len(), 11);
    assert_eq!(hashes(&t, 1).len(), 0, "the drawing is no longer named by the live theme or by any kept look");
    // a preset and a clear are saved too
    let before = history(&t, 1).len();
    common::send_form(&t.app, "/worlds/1/theme/preset", &t.gm, "preset=chronicles_of_the_worm").await;
    common::send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await;
    assert_eq!(before, 11);
    assert_eq!(history(&t, 1).len(), 11);
    let labels: Vec<String> = db(&t).prepare("SELECT label FROM world_theme_history WHERE world_id=1 ORDER BY id DESC LIMIT 2").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert!(labels[0].contains("replaced by clear") && labels[1].contains("replaced by preset chronicles_of_the_worm"), "{labels:?}");
}

#[tokio::test]
async fn clear_puts_back_the_accent_from_before_the_first_theme() {
    let t = common::start("thx_clear.db").await;
    db(&t).execute("UPDATE worlds SET accent='#123456' WHERE id=1", []).unwrap();
    import(&t, &t.gm, 1, &json!({"name": "A", "accent": "#abcdef", "bg": "#101010"})).await;
    assert_eq!(state(&t, 1).0, "#abcdef");
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await;
    assert!(s.is_redirection());
    assert_eq!(state(&t, 1), ("#123456".to_string(), None));
    // and "Revert" brings the cleared theme back
    let newest = history(&t, 1)[0];
    common::send_form(&t.app, &format!("/worlds/1/theme/revert/{newest}"), &t.gm, "").await;
    assert_eq!(state(&t, 1).0, "#abcdef");
    // a world that never had a theme keeps its accent when cleared
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'B', 'b', '#778899')", []).unwrap();
    common::send_form(&t.app, "/worlds/2/theme/clear", &t.gm, "").await;
    assert_eq!(state(&t, 2).0, "#778899");
}

#[tokio::test]
async fn revert_is_refused_for_another_worlds_look_a_missing_one_and_for_non_managers() {
    let t = common::start("thx_revperm.db").await;
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#00f0ff')", []).unwrap();
    import(&t, &t.gm, 2, &json!({"name": "W2a", "bg": "#101010"})).await;
    import(&t, &t.gm, 2, &json!({"name": "W2b", "bg": "#202020"})).await;
    let other_hid = history(&t, 2)[0];
    import(&t, &t.gm, 1, &json!({"name": "W1a", "bg": "#101010"})).await;
    import(&t, &t.gm, 1, &json!({"name": "W1b", "bg": "#303030"})).await;
    let mine = history(&t, 1)[0];
    let before = state(&t, 1);
    let (s, _, _) = common::send_form(&t.app, &format!("/worlds/1/theme/revert/{other_hid}"), &t.gm, "").await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a look of another world");
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/revert/99999", &t.gm, "").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_eq!(state(&t, 1), before);
    common::add_user(&t, 90, "as@example.test", "assistant");
    common::add_user(&t, 91, "pl@example.test", "player");
    common::add_user(&t, 92, "ow@example.test", "owner");
    for email in ["as@example.test", "pl@example.test"] {
        let c = common::login(&t, email, &format!("pw-{email}")).await;
        let (s, _, _) = common::send_form(&t.app, &format!("/worlds/1/theme/revert/{mine}"), &c, "").await;
        assert!(!s.is_redirection() && s != StatusCode::OK, "{email}: {s}");
    }
    assert_eq!(state(&t, 1), before);
    let c = common::login(&t, "ow@example.test", "pw-ow@example.test").await;
    let (s, _, _) = common::send_form(&t.app, &format!("/worlds/1/theme/revert/{mine}"), &c, "").await;
    assert!(s.is_redirection(), "the world's owner may revert: {s}");
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/revert/1", "", "").await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection() || s == StatusCode::FORBIDDEN, "signed out: {s}");
}
