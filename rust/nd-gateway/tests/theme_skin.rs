//! TH-07 and TH-21: shapes, areas, ornaments and the brand from one file, as the pages and `theme.css` get them. No new route.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 96 96' width='96' height='96'><rect x='4' y='4' width='88' height='88' fill='none' stroke='#e8b84a' stroke-width='8'/></svg>";

async fn import(t: &common::TestApp, v: &Value) -> (StatusCode, String) {
    let (s, _, body) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, body)
}

async fn page(t: &common::TestApp, path: &str) -> String {
    let (s, _, body) = common::send(&t.app, "GET", path, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    body
}

async fn sheet(t: &common::TestApp, body: &str) -> String {
    let at = body.find("href=\"/worlds/1/theme.css?v=").expect("the sheet is linked");
    let href = body[at + 6..].split('"').next().unwrap();
    common::send(&t.app, "GET", href, &t.gm, None, &[]).await.2
}

#[tokio::test]
async fn gilded_frames_vine_dividers_and_the_worm_as_logo_come_from_built_ins_only() {
    let t = common::start("ths_worm.db").await;
    let v = json!({"v": 2, "shape": "parchment", "ornaments": {"frame": "gilded", "divider": "vine"}, "brand": {"logo": "ouroboros", "text": "world", "tab_icon": true}});
    let (s, body) = import(&t, &v).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let home = page(&t, "/").await;
    assert!(home.contains("class=\"logo logo--brand\"") && home.contains("aria-label=\"") && home.contains(" home\""), "{home}");
    assert!(home.contains("<img class=\"logo-mark\" src=\"/static/theme/emblems/ouroboros.svg\""));
    assert!(home.contains("<link rel=\"icon\" href=\"/static/theme/emblems/ouroboros.svg\">"));
    assert!(!home.contains("N&amp;D <span>WORLD</span>"));
    // the bar and the tab icon are on every page of the world, the sheet with them
    let settings = page(&t, "/settings").await;
    assert!(settings.contains("logo--brand"));
    let css = sheet(&t, &settings).await;
    assert!(css.contains("/static/theme/frames/gilded.svg") && css.contains("/static/theme/dividers/vine.svg") && css.contains("font-variant:small-caps"), "{css}");
    for f in ["frames/gilded", "frames/iron", "frames/thorn", "frames/deco", "frames/runic", "frames/circuit", "frames/tape", "frames/scroll"] {
        let (s, _, _) = common::send(&t.app, "GET", &format!("/static/theme/{f}.svg"), &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{f}");
    }
    let (s, _, file) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    let file: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(file["shape"], "parchment");
    assert_eq!(file["ornaments"]["divider"], json!({"builtin": "vine"}));
    assert_eq!(file["brand"], json!({"logo": {"builtin": "ouroboros"}, "text": "world", "tab_icon": true}));
}

#[tokio::test]
async fn a_brand_name_with_markup_is_shown_as_text_and_the_frame_of_an_upload_is_a_stored_file() {
    let t = common::start("ths_brand.db").await;
    let v = json!({"brand": {"text": "<b>x</b>\"'", "logo": {"asset": "f"}, "tab_icon": true}, "ornaments": {"frame": {"asset": "f", "on": "panel"}},
        "assets": {"f": {"type": "svg", "svg": SVG}}});
    let (s, body) = import(&t, &v).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let home = page(&t, "/").await;
    assert!(home.contains("&lt;b&gt;x&lt;") && !home.contains("<b>x</b>"), "{home}");
    let logo = home.split("<img class=\"logo-mark\" src=\"").nth(1).unwrap().split('"').next().unwrap();
    assert!(logo.starts_with("/uploads/themes/1/") && logo.ends_with(".svg"), "{logo}");
    assert!(home.contains(&format!("<link rel=\"icon\" href=\"{logo}\">")));
    assert!(sheet(&t, &home).await.contains(&format!("border-image:url('{logo}')")));
    let (s, _, _) = common::send(&t.app, "GET", logo, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_skin_with_colours_that_do_not_read_is_reported_and_clear_takes_everything_back() {
    let t = common::start("ths_report.db").await;
    let (s, body) = import(&t, &json!({"areas": {"card": {"bg": "#202020", "text": "#303030"}}, "kinds": {"note": "#101010"}})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("`card` text colour #303030 does not read"), "{body}");
    let settings = page(&t, "/worlds/1/theme").await;
    assert!(settings.contains("`card` text colour #303030 does not read") || settings.contains("does not read on its background"), "{settings}");
    let home = page(&t, "/").await;
    // near-black does not read on the dark page: it is corrected there, and left as written on the light one, where it does read
    let dark = home.split("--kind-note:").nth(1).expect("the kind colour is set").split([';', ' ', '!']).next().unwrap().to_string();
    assert!(dark.starts_with('#') && dark != "#101010", "{dark}");
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/1/theme/clear", &t.gm, None, &[]).await;
    assert!(s.is_redirection(), "{s}");
    let home = page(&t, "/").await;
    assert!(!home.contains("theme.css") && !home.contains("logo--brand"));
}
