//! TH-08: fonts come from this server, and a theme may carry its own font file.

mod common;

use axum::http::StatusCode;
use base64::Engine;
use serde_json::{json, Value};

async fn page(t: &common::TestApp, path: &str) -> String {
    let (s, _, b) = common::send(&t.app, "GET", path, &t.gm, None, &[("accept", "text/html,*/*")]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    b
}

async fn import(t: &common::TestApp, v: &Value, fields: &[(&str, &str)]) -> (StatusCode, Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, fields, Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

fn row(t: &common::TestApp) -> Value {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let s: Option<String> = db.query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    serde_json::from_str(&s.unwrap_or_else(|| "null".into())).unwrap()
}

fn shipped(file: &str) -> String {
    let bytes = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/theme/fonts").join(file)).unwrap();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn note_texts(v: &Value) -> Vec<String> {
    v["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn every_preset_is_drawn_with_fonts_from_this_server_only() {
    let t = common::start("thf_presets.db").await;
    let presets = nd_render::app::data().get("theme_presets_clean").unwrap().as_array().unwrap().clone();
    assert_eq!(presets.len(), 16);
    for p in &presets {
        let name = p[0].as_str().unwrap();
        let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/preset", &t.gm, &format!("preset={name}")).await;
        assert_eq!(s, StatusCode::SEE_OTHER, "{name}");
        let body = page(&t, "/").await;
        assert!(!body.contains("googleapis") && !body.contains("gstatic"), "{name}");
        assert!(body.contains("@font-face{font-family:") && body.contains("/static/theme/fonts/") && body.contains("font-display:swap"), "{name}");
        assert!(body.contains("http-equiv=\"Content-Security-Policy\" content=\"font-src 'self' data:; style-src 'self' 'unsafe-inline'\""), "{name}");
    }
    let (s, h, _) = common::send(&t.app, "GET", "/static/theme/fonts/cinzel-latin-700-normal.woff2", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get("content-type").unwrap(), "font/woff2");
}

#[tokio::test]
async fn a_google_address_is_read_for_names_and_never_linked() {
    let t = common::start("thf_google.db").await;
    let v = json!({"name": "G", "font_heading": "'Cinzel', serif", "google_fonts_url": "https://fonts.googleapis.com/css2?family=Cinzel&family=Lobster&display=swap"});
    let (s, v) = import(&t, &v, &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let notes = note_texts(&v).join("\n");
    assert!(notes.contains("`google_fonts_url` is not used") && notes.contains("This server has: Cinzel") && notes.contains("does not have: Lobster"), "{notes}");
    assert!(notes.contains("Cinzel has no Cyrillic letters: Russian text in it is drawn in EB Garamond"), "{notes}");
    assert!(row(&t).get("google_fonts_url").is_none());
    let body = page(&t, "/").await;
    assert!(body.contains("--font-heading: 'Cinzel', 'EB Garamond', serif"), "{body}");
    assert!(!body.contains("googleapis"));
    // a row saved before this pass keeps its address and it is still never linked
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE worlds SET theme_json = ?1 WHERE id = 1", [r#"{"font": "'Exo 2', sans-serif", "google_fonts_url": "https://fonts.googleapis.com/css2?family=Exo+2"}"#]).unwrap();
    let body = page(&t, "/").await;
    assert!(!body.contains("googleapis") && body.contains("exo-2-cyrillic-400-normal.woff2"), "{body}");
}

#[tokio::test]
async fn a_theme_font_needs_a_yes_is_checked_stored_as_a_file_and_exported() {
    let t = common::start("thf_own.db").await;
    let v = json!({"v": 2, "name": "Own", "font_display": "hand, cursive", "assets": {"hand": {"type": "font", "data": shipped("cinzel-latin-700-normal.woff2")}}});
    let (s, body) = import(&t, &v, &[]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(note_texts(&body).iter().any(|n| n.contains("tick \"I may use the fonts in this file\"")), "{body}");
    assert!(row(&t).get("assets").is_none());

    let (s, body) = import(&t, &v, &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(note_texts(&body).iter().any(|n| n.contains("has no Cyrillic letters")), "{body}");
    let r = row(&t);
    let (id, url) = (r["assets"]["hand"]["id"].as_i64().unwrap(), r["assets"]["hand"]["url"].as_str().unwrap().to_string());
    assert!(url.starts_with("/uploads/themes/1/") && url.ends_with(".woff2"), "{url}");
    assert_eq!(r["assets"]["hand"]["type"], "font");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let (family, cyr): (String, i64) = db.query_row("SELECT font_family, has_cyrillic FROM world_theme_assets WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((family, cyr), (format!("nd-theme-{id}"), 0));
    let html = page(&t, "/").await;
    assert!(html.contains(&format!("@font-face{{font-family:'nd-theme-{id}';src:url('{url}') format('woff2');font-display:swap}}")), "{html}");
    assert!(html.contains(&format!("--font-display: 'nd-theme-{id}', 'EB Garamond', cursive")), "{html}");
    let (s, h, _) = common::send(&t.app, "GET", &url, &t.gm, None, &[]).await;
    assert_eq!((s, h.get("content-type").unwrap().to_str().unwrap()), (StatusCode::OK, "font/woff2"));

    let (s, _, file) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    let file: Value = serde_json::from_str(&file).unwrap();
    assert_eq!((file["assets"]["hand"]["type"].clone(), file["assets"]["hand"]["data"].clone()), (json!("font"), v["assets"]["hand"]["data"].clone()));
    let (s, body) = import(&t, &file, &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert_eq!(row(&t)["assets"]["hand"]["id"].as_i64().unwrap(), id, "the same bytes, the same asset");
}

#[tokio::test]
async fn a_bad_font_and_a_font_used_as_a_drawing_are_refused() {
    let t = common::start("thf_bad.db").await;
    let script = base64::engine::general_purpose::STANDARD.encode("<script>alert(1)</script>");
    let v = json!({"v": 2, "name": "Bad", "bg": "#101010", "font": "evil", "assets": {"evil": {"type": "font", "data": script}}});
    let (s, body) = import(&t, &v, &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(note_texts(&body).iter().any(|n| n.contains("not a TTF, OTF or WOFF2 font")), "{body}");
    assert!(row(&t).get("assets").is_none());
    let dir = t.dir.path().join("uploads/themes/1");
    assert!(!dir.exists() || std::fs::read_dir(dir).unwrap().next().is_none());

    // a font is no picture: a layer that names it is dropped, and nothing else names it, so it is not kept
    let v = json!({"v": 2, "name": "Odd", "hero": {"emblem": {"layers": [{"asset": "hand"}, {"builtin": "moon"}]}}, "assets": {"hand": {"type": "font", "data": shipped("cinzel-latin-700-normal.woff2")}}});
    let (s, body) = import(&t, &v, &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(note_texts(&body).iter().any(|n| n.contains("uses the asset \"hand\"")), "{body}");
    assert!(row(&t).get("assets").is_none(), "{}", row(&t));
}

#[tokio::test]
async fn the_second_screen_has_the_fonts_too() {
    let t = common::start("thf_display.db").await;
    let v = json!({"v": 2, "name": "TV", "font": "'Philosopher', sans-serif", "surfaces": {"display": {"paper": "parchment"}}});
    let (s, body) = import(&t, &v, &[]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let html = page(&t, "/display").await;
    assert!(html.contains("philosopher-cyrillic-400-normal.woff2") && !html.contains("googleapis"), "{html}");
}
