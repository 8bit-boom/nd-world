//! TH-19: the hero title, subtitle, divider, wide hero and richer emblem layers from one file, as the home page and `theme.css` get them.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

async fn import(t: &common::TestApp, v: &Value) -> StatusCode {
    let (s, _, _) = common::send_multipart(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes()))).await;
    s
}

async fn home(t: &common::TestApp) -> String {
    let (s, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    body
}

async fn sheet(t: &common::TestApp, body: &str) -> String {
    let at = body.find("href=\"/worlds/1/theme.css?v=").expect("the sheet is linked");
    let href = body[at + 6..].split('"').next().unwrap();
    common::send(&t.app, "GET", href, &t.gm, None, &[]).await.2
}

/// The acceptance theme of TH-19: two rings turning opposite ways, an engraved gold title and a vine, with no uploaded drawing.
fn rings() -> Value {
    json!({"v": 2, "bg": "#0b0906", "hero": {"emblem": {"place": "around_title", "size": 420, "layers": [
        {"builtin": "thorn_ring", "animate": {"name": "rotate", "seconds": 120}},
        {"builtin": "rune_ring", "scale": 0.8, "animate": {"name": "rotate", "seconds": 90, "direction": "reverse"}}]},
        "title": {"style": "engraved", "colors": ["#e8b84a"]}, "divider": "vine"}})
}

#[tokio::test]
async fn a_hero_with_two_rings_an_engraved_title_and_a_vine_comes_from_one_file() {
    let t = common::start("tht_rings.db").await;
    assert!(import(&t, &rings()).await.is_redirection());
    let body = home(&t).await;
    assert!(body.contains("hero--titled") && body.contains("hero--divided"), "{body}");
    assert!(body.contains("hero-divider hero-divider--mask"));
    assert!(body.contains("/static/theme/emblems/thorn_ring.svg") && body.contains("/static/theme/emblems/rune_ring.svg"));
    let css = sheet(&t, &body).await;
    assert!(css.contains("nd-th-rotate 120s linear infinite}") && css.contains("nd-th-rotate 90s linear infinite reverse}"), "{css}");
    assert!(css.contains("color:#e8b84a") && css.contains("rgba(0,0,0,.9)") && css.contains("/static/theme/dividers/vine.svg"), "{css}");
    for f in ["emblems/thorn_ring", "emblems/rune_ring", "dividers/vine"] {
        let (s, _, _) = common::send(&t.app, "GET", &format!("/static/theme/{f}.svg"), &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{f}");
    }
    // the export is an import: the same keys come back
    let (s, _, file) = common::send(&t.app, "GET", "/worlds/1/theme/export.json", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    let file: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(file["hero"]["title"], rings()["hero"]["title"]);
    assert_eq!(file["hero"]["divider"], json!({"builtin": "vine"}));
}

#[tokio::test]
async fn a_wide_hero_is_drawn_above_the_page_column_and_only_on_home() {
    let t = common::start("tht_wide.db").await;
    assert!(import(&t, &json!({"hero": {"wide": true, "min_height": 200}})).await.is_redirection());
    let body = home(&t).await;
    let hero = body.find("hero--wide").expect("a wide hero");
    assert!(hero < body.find("<main id=\"main-content\"").unwrap(), "outside the column");
    assert_eq!(body.matches("class=\"hero ").count() + body.matches("class=\"hero\"").count(), 1, "drawn once");
    let (_, _, other) = common::send(&t.app, "GET", "/search?q=a", &t.gm, None, &[]).await;
    assert!(!other.contains("hero--wide"));
    let (_, _, embed) = common::send(&t.app, "GET", "/?embed=1", &t.gm, None, &[]).await;
    assert!(!embed.contains("body > .hero") && !embed[..embed.find("<main").unwrap()].contains("hero--wide"));
}

#[tokio::test]
async fn a_divider_asset_that_is_refused_is_not_used_and_the_rest_applies() {
    let t = common::start("tht_div.db").await;
    let v = json!({"hero": {"divider": {"asset": "x"}, "title": "glow"}, "assets": {"x": {"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg'><script/></svg>"}}});
    let (s, _, body) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("hero.divider"), "{body}");
    let page = home(&t).await;
    assert!(page.contains("hero--titled") && !page.contains("hero-divider"));
}
