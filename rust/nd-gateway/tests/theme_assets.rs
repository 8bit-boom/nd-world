//! TH-03: the pictures and drawings a theme carries: stored as files, never inside `theme_json`, served with a locked-down policy, cleaned up with care.
mod common;
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn worm() -> Value {
    serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/theme_worm.json")).unwrap()).unwrap()
}

async fn import(t: &common::TestApp, cookie: &str, world: i64, v: &Value) -> (StatusCode, Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, &format!("/worlds/{world}/theme/import"), cookie, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

fn theme_row(t: &common::TestApp, world: i64) -> Value {
    let s: Option<String> = db(t).query_row("SELECT theme_json FROM worlds WHERE id=?1", [world], |r| r.get(0)).unwrap();
    serde_json::from_str(&s.unwrap_or_else(|| "null".into())).unwrap()
}

fn files(t: &common::TestApp, world: i64) -> Vec<String> {
    let dir = t.dir.path().join("uploads/themes").join(world.to_string());
    let mut v: Vec<String> = std::fs::read_dir(dir).map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()).unwrap_or_default();
    v.sort();
    v
}

fn asset_rows(t: &common::TestApp, world: i64) -> i64 {
    db(t).query_row("SELECT COUNT(*) FROM world_theme_assets WHERE world_id=?1", [world], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn the_worm_import_stores_the_drawing_as_a_file_and_a_small_row() {
    let t = common::start("tha_worm.db").await;
    let (s, v) = import(&t, &t.gm, 1, &worm()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["notes"].as_array().unwrap().is_empty(), "{v}");
    let row = theme_row(&t, 1);
    let text = row.to_string();
    assert!(!text.contains("<svg") && !text.contains("linearGradient"), "no asset bytes in the row");
    assert!(text.len() <= nd_gateway::theme::limits::THEME_ROW_MAX_BYTES);
    assert_eq!(row["v"], 2);
    let url = row["assets"]["worm"]["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("/uploads/themes/1/") && url.ends_with(".svg"), "{url}");
    assert_eq!(files(&t, 1).len(), 1);
    assert_eq!(asset_rows(&t, 1), 1);
    // served to a signed-in person, as a picture only
    let (s, h, body) = common::send(&t.app, "GET", &url, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get("content-security-policy").unwrap(), "default-src 'none'; style-src 'unsafe-inline'; sandbox");
    assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
    assert!(body.contains("<path") && !body.contains("<script"));
    // a player can load the picture, a signed-out visitor cannot
    common::add_user(&t, 60, "pl@example.test", "player");
    let pc = common::login(&t, "pl@example.test", "pw-pl@example.test").await;
    let (s, _, _) = common::send(&t.app, "GET", &url, &pc, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "players see the home page, so they load its picture");
    let (s, _, _) = common::send(&t.app, "GET", &url, "", None, &[]).await;
    assert_ne!(s, StatusCode::OK, "signed out");
}

#[tokio::test]
async fn the_same_drawing_twice_is_one_file_and_an_unused_one_is_swept() {
    let t = common::start("tha_dedupe.db").await;
    import(&t, &t.gm, 1, &worm()).await;
    let first = theme_row(&t, 1)["assets"]["worm"]["id"].clone();
    import(&t, &t.gm, 1, &worm()).await;
    assert_eq!(theme_row(&t, 1)["assets"]["worm"]["id"], first);
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (1, 1));
    // another drawing replaces it: the history still names the old one, so both stay until the history lets go of it
    let mut other = worm();
    other["assets"]["worm"]["svg"] = json!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><circle cx='5' cy='5' r='4' fill='#c00'/></svg>");
    let (s, v) = import(&t, &t.gm, 1, &other).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (2, 2), "the saved look keeps its drawing");
    assert_ne!(theme_row(&t, 1)["assets"]["worm"]["id"], first);
    db(&t).execute("DELETE FROM world_theme_history", []).unwrap();
    import(&t, &t.gm, 1, &other).await;
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (1, 1), "nothing names the old drawing now: swept");
}

#[tokio::test]
async fn an_asset_named_by_the_history_or_a_draft_is_kept() {
    let t = common::start("tha_history.db").await;
    nd_gateway::startup::ensure_theme_tables(&db(&t)).unwrap();
    import(&t, &t.gm, 1, &worm()).await;
    let old = theme_row(&t, 1);
    db(&t).execute("INSERT INTO world_theme_history (world_id, created_at, label, theme_json) VALUES (1, 1, 'before', ?1)", [old.to_string()]).unwrap();
    let (s, _) = import(&t, &t.gm, 1, &json!({"name": "Plain", "bg": "#101010"})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (1, 1), "history still names the drawing");
    db(&t).execute("DELETE FROM world_theme_history", []).unwrap();
    import(&t, &t.gm, 1, &json!({"name": "Plain 2", "bg": "#101010"})).await;
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (0, 0), "nothing names it any more");
}

#[tokio::test]
async fn a_bad_drawing_is_dropped_with_a_reason_and_leaves_nothing_behind() {
    let t = common::start("tha_bad.db").await;
    let mut bad = worm();
    bad["assets"]["worm"]["svg"] = json!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><script>alert(1)</script></svg>");
    let (s, v) = import(&t, &t.gm, 1, &bad).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let text: Vec<String> = v["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect();
    assert!(text.iter().any(|x| x.contains("\"worm\" was not used")), "{text:?}");
    assert!(text.iter().any(|x| x.contains("no usable layer")), "{text:?}");
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (0, 0));
    let row = theme_row(&t, 1);
    assert!(row["hero"].get("emblem").is_none() && row.get("assets").is_none(), "the emblem needs its drawing: {row}");
    assert_eq!(row["bg"], "#0b0906", "the palette still applied");
}

#[tokio::test]
async fn a_world_that_is_over_its_quota_gets_nothing_written() {
    let t = common::start("tha_quota.db").await;
    nd_gateway::startup::ensure_theme_tables(&db(&t)).unwrap();
    db(&t).execute("INSERT INTO world_theme_assets (world_id, sha256, name, kind, ext, bytes, created_at) VALUES (1, 'ff', 'big', 'svg', 'svg', ?1, 1)", [nd_gateway::theme::limits::THEME_WORLD_ASSETS_MAX_BYTES as i64]).unwrap();
    let (s, v) = import(&t, &t.gm, 1, &worm()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("at most 64 MiB"), "{v}");
    assert_eq!((asset_rows(&t, 1), files(&t, 1).len()), (1, 0), "no new row, no file");
    assert!(db(&t).query_row::<Option<String>, _, _>("SELECT theme_json FROM worlds WHERE id=1", [], |r| r.get(0)).unwrap().is_none());
}

#[tokio::test]
async fn drawings_no_layer_uses_are_not_kept_and_files_match_rows() {
    let t = common::start("tha_big.db").await;
    let mut big = worm();
    let layers: Vec<Value> = (0..24).map(|i| json!({"asset": format!("a{i}"), "animate": {"name": "rotate", "seconds": 60}})).collect();
    // a row that is valid but long: many names in the name field cannot do it (120 chars), so many assets with long layers
    let mut assets = serde_json::Map::new();
    for i in 0..24 {
        assets.insert(format!("a{i}"), json!({"type": "svg", "svg": format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><circle cx='5' cy='5' r='{}' fill='#c00'/></svg>", i % 5 + 1)}));
    }
    big["assets"] = Value::Object(assets);
    big["hero"]["emblem"]["layers"] = Value::Array(layers);
    let (s, v) = import(&t, &t.gm, 1, &big).await;
    // only four layers are used: the row is small and applies; the unused drawings are not kept
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(asset_rows(&t, 1) <= 4);
    assert_eq!(files(&t, 1).len() as i64, asset_rows(&t, 1));
}

#[tokio::test]
async fn a_picture_is_re_encoded_and_the_assets_per_theme_are_capped() {
    let t = common::start("tha_png.db").await;
    let mut png = vec![];
    let img = image::RgbaImage::from_fn(64, 32, |x, y| image::Rgba([x as u8 * 4, y as u8 * 8, 90, 255]));
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let mut th = worm();
    th["assets"] = json!({"pic": {"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(&png)}, "junk": {"type": "image", "data": "!!!"}});
    th["hero"]["emblem"]["layers"] = json!([{"asset": "pic"}, {"asset": "junk"}]);
    let (s, v) = import(&t, &t.gm, 1, &th).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let row = theme_row(&t, 1);
    let url = row["assets"]["pic"]["url"].as_str().unwrap();
    assert!(url.ends_with(".webp"), "{url}");
    let notes = v["notes"].to_string();
    assert!(notes.contains("not valid base64"), "{notes}");
    let (s, h, _) = common::send(&t.app, "GET", url, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(h.get("content-type").unwrap().to_str().unwrap().contains("webp"));
    // too many assets
    let mut many = serde_json::Map::new();
    for i in 0..30 {
        many.insert(format!("n{i}"), json!({"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1'/>"}));
    }
    let (_, v) = import(&t, &t.gm, 1, &json!({"bg": "#101010", "assets": Value::Object(many)})).await;
    assert!(v["notes"].to_string().contains("at most 24 assets"), "{v}");
}

#[tokio::test]
async fn deleting_a_world_removes_its_theme_files_and_rows() {
    let t = common::start("tha_delete.db").await;
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Gone', 'gone', '#00f0ff')", []).unwrap();
    let (s, v) = import(&t, &t.gm, 2, &worm()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(files(&t, 2).len(), 1);
    let (s, _, b) = common::send_form(&t.app, "/worlds/2/delete", &t.gm, "confirm=Gone").await;
    assert!(s.is_redirection() || s == StatusCode::OK, "{s} {b}");
    assert_eq!(asset_rows(&t, 2), 0);
    assert!(!t.dir.path().join("uploads/themes/2").exists(), "the folder is gone");
}

#[tokio::test]
async fn another_world_cannot_reach_or_reuse_a_drawing() {
    let t = common::start("tha_other.db").await;
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#00f0ff')", []).unwrap();
    import(&t, &t.gm, 1, &worm()).await;
    import(&t, &t.gm, 2, &worm()).await;
    let a = theme_row(&t, 1)["assets"]["worm"]["url"].as_str().unwrap().to_string();
    let b = theme_row(&t, 2)["assets"]["worm"]["url"].as_str().unwrap().to_string();
    assert_ne!(a, b, "each world has its own folder");
    assert!(b.starts_with("/uploads/themes/2/"));
    // a stored row of one world cannot be forged into another through an import: references in a file are never trusted
    let forged = json!({"v": 2, "bg": "#101010", "hero": {"emblem": {"layers": [{"asset": "w"}]}}, "assets": {"w": {"id": 1, "type": "svg", "url": a}}});
    let (_, v) = import(&t, &t.gm, 2, &forged).await;
    assert!(theme_row(&t, 2).get("assets").is_none(), "{v}");
}
