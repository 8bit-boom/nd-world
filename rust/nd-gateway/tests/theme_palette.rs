//! TH-24: the palette maker over HTTP and in a theme file: who may ask, a picture of this world only, and `palette` becoming plain colours.

mod common;

use axum::http::StatusCode;
use common::{add_user, login, send, start, TestApp};
use serde_json::{json, Value};

fn db(t: &TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

async fn ask(t: &TestApp, cookie: &str, path: &str) -> (StatusCode, Value) {
    let (s, _, b) = send(&t.app, "GET", path, cookie, None, &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::Null))
}

fn picture(t: &TestApp, name: &str) -> String {
    let uploads = t.cfg.db_path.parent().unwrap().join("uploads/entities");
    std::fs::create_dir_all(&uploads).unwrap();
    let mut img = image::RgbImage::from_pixel(80, 80, image::Rgb([30, 60, 200]));
    for (x, _, p) in img.enumerate_pixels_mut() {
        if x < 20 {
            *p = image::Rgb([220, 180, 40]);
        }
    }
    img.save_with_format(uploads.join(name), image::ImageFormat::Png).unwrap();
    format!("/uploads/entities/{name}")
}

#[tokio::test]
async fn only_a_theme_manager_gets_a_palette_and_only_of_this_world() {
    let t = start("th_palette.db").await;
    add_user(&t, 50, "owner@example.test", "owner");
    add_user(&t, 51, "assist@example.test", "assistant");
    add_user(&t, 52, "player@example.test", "player");
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#00f0ff')", []).unwrap();
    let mine = picture(&t, "mine.png");
    let theirs = picture(&t, "theirs.png");
    db(&t).execute("INSERT INTO entities (world_id, kind, name, image_url) VALUES (1, 'location', 'Here', ?1)", [&mine]).unwrap();
    db(&t).execute("INSERT INTO entities (world_id, kind, name, image_url) VALUES (2, 'location', 'There', ?1)", [&theirs]).unwrap();

    let seed = "/worlds/1/theme/palette.json?seed=%23c43a2e&base=light&feel=warm";
    let (s, v) = ask(&t, &t.gm, seed).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["palette"].as_object().unwrap().len(), 11);
    assert_eq!(ask(&t, &t.gm, seed).await.1, v, "the same input gives the same output");

    let (s, v) = ask(&t, &t.gm, &format!("/worlds/1/theme/palette.json?picture={mine}")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["seeds"].as_array().unwrap().len() >= 2, "{v}");
    for other in [theirs.as_str(), "/uploads/entities/none.png", "/uploads/../world.db", "/etc/passwd", "/uploads/themes/2/0123456789abcdef0123456789abcdef.png"] {
        let (s, v) = ask(&t, &t.gm, &format!("/worlds/1/theme/palette.json?picture={other}")).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{other}: {v}");
    }
    for bad in ["", "?seed=red", "?seed=%23c43a2e&base=grey", "?seed=%23c43a2e&feel=loud"] {
        assert_eq!(ask(&t, &t.gm, &format!("/worlds/1/theme/palette.json{bad}")).await.0, StatusCode::BAD_REQUEST, "{bad}");
    }

    // TH-25: a picture the server cannot read is sampled by the page
    let (s, v) = ask(&t, &t.gm, &format!("/worlds/1/theme/palette.json?sample={}{}", "c43a2e".repeat(40), "1e1e28".repeat(24))).await;
    assert_eq!((s, v["seeds"].as_array().unwrap().len()), (StatusCode::OK, 2), "{v}");
    for bad in ["zz", "c43a2", &"ffffff".repeat(4097)] {
        assert_eq!(ask(&t, &t.gm, &format!("/worlds/1/theme/palette.json?sample={bad}")).await.0, StatusCode::BAD_REQUEST, "{}", bad.len());
    }
    let owner = login(&t, "owner@example.test", "pw-owner@example.test").await;
    assert_eq!(ask(&t, &owner, seed).await.0, StatusCode::OK);
    for who in ["assist@example.test", "player@example.test"] {
        let c = login(&t, who, &format!("pw-{who}")).await;
        let (s, v) = ask(&t, &c, seed).await;
        assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "{who}: {s} {v}");
        assert!(v.get("palette").is_none());
    }
    let (s, v) = ask(&t, &owner, "/worlds/2/theme/palette.json?seed=%23c43a2e").await;
    assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "another world: {s} {v}");
    let (s, v) = ask(&t, "", seed).await;
    assert!(s != StatusCode::OK && v.get("palette").is_none(), "signed out: {s}");
}

#[tokio::test]
async fn a_file_with_a_palette_is_stored_as_plain_colours_and_its_own_keys_win() {
    let t = start("th_palette_file.db").await;
    let file = json!({"name": "One colour", "palette": {"seed": "#c43a2e", "base": "dark", "feel": "warm"}, "text": "#fefefe"});
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", file.to_string().into_bytes())), &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (accent, theme): (String, String) = db(&t).query_row("SELECT accent, theme_json FROM worlds WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let theme: Value = serde_json::from_str(&theme).unwrap();
    assert_eq!(theme["text"], "#fefefe", "the file's own key wins");
    for k in ["bg", "bg2", "bg3", "border", "neon2", "neon3", "yellow", "text_dim", "hero_glow_color"] {
        assert!(theme[k].as_str().is_some_and(|v| v.len() == 7 && v.starts_with('#')), "{k}: {theme}");
    }
    assert!(accent.starts_with('#') && accent != "#00f0ff", "{accent}");
    assert!(theme.get("palette").is_none(), "{theme}");
}
