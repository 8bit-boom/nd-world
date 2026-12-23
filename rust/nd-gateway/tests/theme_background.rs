//! TH-06: theme backgrounds: on the calm pages only, covering the uploaded home picture, with measured pictures and a dimming the server works out.
mod common;
use axum::http::StatusCode;
use base64::Engine;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn png(colour: [u8; 4]) -> String {
    let mut out = vec![];
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(32, 16, image::Rgba(colour))).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out)
}

async fn import(t: &common::TestApp, v: &Value) -> (StatusCode, Value) {
    let (s, _, body) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&body).unwrap_or(Value::Null))
}

async fn page(t: &common::TestApp, path: &str) -> String {
    let (s, _, body) = common::send(&t.app, "GET", path, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    body
}

async fn sheet(t: &common::TestApp) -> String {
    let body = page(t, "/").await;
    let at = body.find("href=\"/worlds/1/theme.css?v=").expect("the sheet is linked");
    let href = body[at + 6..].split('"').next().unwrap().to_string();
    let (_, h, css) = common::send(&t.app, "GET", &href, &t.gm, None, &[]).await;
    assert_eq!(h.get("cache-control").unwrap(), "private, max-age=31536000, immutable", "the hash in the link is the sheet's");
    css
}

fn theme() -> Value {
    json!({"v": 2, "backgrounds": {"page": "parchment", "hero": {"layers": [{"asset": "sky"}, {"pattern": "stars", "color": "#ffffff"}]}}, "assets": {"sky": {"type": "image", "data": png([255, 255, 255, 255])}}})
}

#[tokio::test]
async fn backgrounds_show_on_calm_pages_and_nowhere_else() {
    let t = common::start("thb_calm.db").await;
    let (s, v) = import(&t, &theme()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let home = page(&t, "/").await;
    assert!(home.contains("nd-bg nd-bg--page") && home.contains("nd-bg nd-bg--hero") && home.contains("hero--bg"), "{home}");
    assert!(home.contains("nd-bg-l nd-bg-l1"), "two layers");
    assert!(page(&t, "/search?q=a").await.contains("nd-bg--page"));
    for p in ["/maps", "/cockpit", "/combat", "/boards", "/dice", "/new", "/settings", "/?embed=1"] {
        let (s, _, body) = common::send(&t.app, "GET", p, &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        assert!(!body.contains("nd-bg--page") && !body.contains("nd-bg--hero"), "{p}");
    }
    let css = sheet(&t).await;
    assert!(css.contains(".nd-bg--hero .nd-bg-l0{background-image:url('/uploads/themes/1/"), "{css}");
    assert!(css.contains("/static/theme/patterns/parchment.webp"), "{css}");
    assert!(css.contains(".nd-bg--hero .nd-bg-o{") && css.contains(".nd-bg--page .nd-bg-o{"), "{css}");
    for p in nd_gateway::theme::limits::PATTERNS {
        let (s, _, _) = common::send(&t.app, "GET", &nd_gateway::theme::background::pattern_url(p.0), &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{}", p.0);
    }
}

#[tokio::test]
async fn a_theme_background_covers_the_uploaded_one_until_it_is_cleared() {
    let t = common::start("thb_cover.db").await;
    db(&t).execute("UPDATE worlds SET home_background_url = '/uploads/home/pic.png' WHERE id = 1", []).unwrap();
    assert!(page(&t, "/").await.contains("url('/uploads/home/pic.png')"));
    import(&t, &theme()).await;
    let body = page(&t, "/").await;
    assert!(!body.contains("/uploads/home/pic.png"), "covered");
    assert!(page(&t, "/worlds/1/home/edit").await.contains("so it is what shows"));
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/1/theme/clear", &t.gm, None, &[]).await;
    assert!(s.is_redirection(), "{s}");
    assert!(page(&t, "/").await.contains("url('/uploads/home/pic.png')"));
}

#[tokio::test]
async fn an_overlay_alone_sets_how_dark_the_uploaded_picture_is_down_to_what_reads() {
    let t = common::start("thb_dim.db").await;
    db(&t).execute("UPDATE worlds SET home_background_url = '/uploads/home/pic.png' WHERE id = 1", []).unwrap();
    let (_, v) = import(&t, &json!({"backgrounds": {"hero": {"overlay": {"strength": 0.9}}}})).await;
    assert_eq!(v["ok"], true, "{v}");
    assert!(page(&t, "/").await.contains("linear-gradient(rgba(5,5,10,0.9),rgba(5,5,10,0.9)),url('/uploads/home/pic.png')"));
    let (_, v) = import(&t, &json!({"backgrounds": {"hero": {"overlay": {"strength": 0.1}}}})).await;
    assert!(v["notes"].as_array().unwrap().iter().any(|n| n["text"].as_str().unwrap().contains("over any picture")), "{v}");
    let body = page(&t, "/").await;
    assert!(!body.contains("rgba(5,5,10,0.1)") && body.contains("rgba(5,5,10,0."), "{body}");
}

#[tokio::test]
async fn a_picture_is_measured_once_and_a_row_without_the_measurement_gets_it_on_first_use() {
    let t = common::start("thb_lum.db").await;
    // first as an emblem: no background, nothing measured
    let emblem = json!({"hero": {"emblem": {"layers": [{"asset": "sky"}]}}, "assets": {"sky": {"type": "image", "data": png([255, 255, 255, 255])}}});
    import(&t, &emblem).await;
    let lum = || db(&t).query_row("SELECT lum_lo, lum_hi, opaque, COUNT(*) FROM world_theme_assets", [], |r| Ok((r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, i64>(3)?))).unwrap();
    assert_eq!(lum(), (None, None, None, 1));
    let (_, v) = import(&t, &json!({"backgrounds": {"page": {"layers": [{"asset": "sky"}]}}, "assets": emblem["assets"]})).await;
    let (lo, hi, opaque, n) = lum();
    assert!(n == 1 && lo.unwrap() > 0.98 && hi.unwrap() > 0.98 && opaque == Some(1), "{lo:?} {hi:?} {opaque:?} {n}");
    let stored: String = db(&t).query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert!(stored.contains("\"lum\": [1"), "{stored}");
    // a white picture under Dark's light letters has to be dimmed hard, and the GM hears it
    assert!(v["notes"].as_array().unwrap().iter().any(|n| n["text"].as_str().unwrap().contains("is dimmed to")), "{v}");
    let css = sheet(&t).await;
    let o: f64 = css.split(".nd-bg--page .nd-bg-o{").nth(1).unwrap().split("opacity:").nth(1).unwrap().split('}').next().unwrap().parse().unwrap();
    assert!(o > 0.7, "{o}");
    // the export is an import: no measurement in the file, the same layers
    let (_, _, file) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &t.gm, None, &[]).await;
    let file: Value = serde_json::from_str(&file).unwrap();
    assert!(!file.to_string().contains("\"lum\""));
    assert_eq!(file["backgrounds"]["page"]["layers"][0]["asset"], "sky");
    let (s, v) = import(&t, &file).await;
    assert_eq!(s, StatusCode::OK, "{v}");
}

#[test]
fn an_older_database_gets_the_columns() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE world_theme_assets (id INTEGER PRIMARY KEY, world_id INTEGER NOT NULL, sha256 TEXT NOT NULL, name TEXT, kind TEXT NOT NULL, ext TEXT NOT NULL, bytes INTEGER, width INTEGER, height INTEGER, font_family TEXT, has_cyrillic INTEGER, created_at INTEGER NOT NULL)").unwrap();
    nd_gateway::startup::ensure_theme_tables(&db).unwrap();
    nd_gateway::startup::ensure_theme_tables(&db).unwrap();
    db.execute("INSERT INTO world_theme_assets (world_id, sha256, kind, ext, created_at, lum_lo, lum_hi, opaque) VALUES (1, 'a', 'image', 'webp', 0, 0.1, 0.9, 1)", []).unwrap();
}

#[test]
fn a_drawing_is_measured_by_its_colours() {
    let m = |s: &str| nd_gateway::theme::assets::measure("svg", s.as_bytes()).unwrap();
    let e = m("<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0' fill='#ffffff'/><stop stop-color='#000000'/></svg>");
    assert_eq!((e.lo, e.hi, e.opaque), (0.0, 1.0, false));
    assert_eq!(m("<svg xmlns='http://www.w3.org/2000/svg'><g fill='#ffffff'><path d='M0 0'/></g></svg>").lo, 1.0);
    assert_eq!(m("<svg xmlns='http://www.w3.org/2000/svg'><path d='M0 0'/></svg>").hi, 0.0, "an unnamed fill is black");
}
