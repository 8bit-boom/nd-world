//! TH-04: the hero emblem from one JSON file: the compiled style sheet route, its caching and permissions, and the markup the home page gets.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn worm() -> Value {
    serde_json::from_str(&std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/theme_worm.json")).unwrap()).unwrap()
}

async fn import(t: &common::TestApp, v: &Value) -> StatusCode {
    let (s, _, _) = common::send_multipart(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes()))).await;
    s
}

fn css_link(body: &str) -> Option<String> {
    let at = body.find("href=\"/worlds/1/theme.css?v=")?;
    Some(body[at + 6..].split('"').next()?.to_string())
}

#[tokio::test]
async fn importing_the_worm_file_gives_the_home_page_an_emblem_and_a_style_sheet() {
    let t = common::start("thh_home.db").await;
    assert!(import(&t, &worm()).await.is_redirection());
    let (s, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("class=\"hero hero--emblem hero--emblem-around_title\""), "the hero says it has an emblem");
    assert!(body.contains("<img class=\"hero-emblem-layer hero-emblem-layer--0\" src=\"/uploads/themes/1/"), "the layer is an <img>, never inline");
    assert!(body.contains("hero-emblem-glow") && body.contains("aria-hidden=\"true\""));
    assert!(!body.contains("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 400 400\"") && !body.contains("hero-graphic--circle"), "no inline drawing; the old circle is replaced");
    assert!(body.contains("nd-theme-motion.js"));
    let href = css_link(&body).expect("the sheet is linked");
    let (s, h, css) = common::send(&t.app, "GET", &href, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(h.get("cache-control").unwrap(), "private, max-age=31536000, immutable");
    assert!(h.get("content-type").unwrap().to_str().unwrap().starts_with("text/css"));
    assert!(css.contains(".hero--emblem{--emblem-size:420px;"), "{css}");
    assert!(css.contains("@media (max-width:640px){.hero--emblem{--emblem-size:300px}}"));
    assert!(css.contains(".hero-emblem-glow{--glow-color:#e8b84a;--glow-size:1.3;--glow-strength:0.5;animation:nd-th-pulse 9s ease-in-out infinite}"));
    assert!(css.contains(".hero-emblem-layer--0{--o:1;--s:1;animation:nd-th-rotate 120s linear infinite reverse}"));
    assert!(css.contains(".hero--emblem{min-height:460px}"));
    for bad in ["<", "javascript:", "@import", "</style>"] {
        assert!(!css.contains(bad));
    }
}

#[tokio::test]
async fn the_style_sheet_route_is_cached_by_hash_and_changes_with_the_theme() {
    let t = common::start("thh_cache.db").await;
    import(&t, &worm()).await;
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    let href = css_link(&body).unwrap();
    let (_, h, a) = common::send(&t.app, "GET", "/worlds/1/theme.css", &t.gm, None, &[]).await;
    assert_eq!(h.get("cache-control").unwrap(), "no-cache", "no ?v= is not immutable");
    let (_, h, _) = common::send(&t.app, "GET", "/worlds/1/theme.css?v=stale", &t.gm, None, &[]).await;
    assert_eq!(h.get("cache-control").unwrap(), "no-cache");
    let mut other = worm();
    other["hero"]["emblem"]["size"] = json!(300);
    import(&t, &other).await;
    let (_, _, body2) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    let href2 = css_link(&body2).unwrap();
    assert_ne!(href, href2, "a new hash after a change");
    let (_, _, b) = common::send(&t.app, "GET", &href2, &t.gm, None, &[]).await;
    assert!(b.contains("--emblem-size:300px") && !a.contains("--emblem-size:300px;--emblem-w"));
}

#[tokio::test]
async fn the_style_sheet_is_for_people_of_that_world_only() {
    let t = common::start("thh_perm.db").await;
    import(&t, &worm()).await;
    common::add_user(&t, 70, "pl@example.test", "player");
    common::add_user(&t, 71, "as@example.test", "assistant");
    common::add_user(&t, 72, "ow@example.test", "owner");
    for (who, email) in [("player", "pl@example.test"), ("assistant", "as@example.test"), ("owner", "ow@example.test")] {
        let c = common::login(&t, email, &format!("pw-{email}")).await;
        let (s, _, css) = common::send(&t.app, "GET", "/worlds/1/theme.css", &c, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{who}");
        assert!(css.contains("hero-emblem"), "{who}");
        // the player's home page shows the emblem too
        let (s, _, home) = common::send(&t.app, "GET", "/", &c, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{who}");
        assert!(home.contains("hero--emblem"), "{who} sees the emblem on the home page");
    }
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/1/theme.css", "", None, &[]).await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection(), "signed out gets the sign-in page or a refusal: {s}");
    // another world: one the person has no membership in, and one with no theme
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent, theme_json) VALUES (2, 'Other', 'other', '#00f0ff', ?1)", [json!({"v": 2, "hero": {"min_height": 300}}).to_string()]).unwrap();
    let c = common::login(&t, "pl@example.test", "pw-pl@example.test").await;
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/2/theme.css", &c, None, &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a world the player is not in");
    let (s, _, css) = common::send(&t.app, "GET", "/worlds/2/theme.css", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(css.contains(".hero{min-height:300px}"));
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (3, 'Plain', 'plain', '#00f0ff')", []).unwrap();
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/3/theme.css", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "a world with no theme");
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/99/theme.css", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/1/theme.css", &t.gm, None, &[]).await;
    assert_ne!(s, StatusCode::OK, "read only");
}

#[tokio::test]
async fn an_old_theme_renders_as_before_with_no_style_sheet_and_the_old_graphic() {
    let t = common::start("thh_old.db").await;
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/preset", &t.gm, "preset=chronicles_of_the_worm").await;
    assert!(s.is_redirection());
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(body.contains("hero-graphic hero-graphic--circle"), "the preset's circle is unchanged");
    assert!(!body.contains("theme.css") && !body.contains("hero--emblem") && !body.contains("nd-theme-motion"));
}

#[tokio::test]
async fn the_everywhere_banner_marks_its_emblem_still() {
    let t = common::start("thh_still.db").await;
    import(&t, &worm()).await;
    db(&t).execute("UPDATE worlds SET hero_style='everywhere' WHERE id=1", []).unwrap();
    let (_, _, body) = common::send(&t.app, "GET", "/search?q=x", &t.gm, None, &[]).await;
    assert!(body.contains("hero--still"), "outside the home pages the emblem does not move");
    let (_, _, home) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(home.contains("hero--emblem"));
}

#[test]
fn the_keyframes_and_the_reduced_motion_rules_are_in_the_style_sheet() {
    let css = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/style.css")).unwrap();
    for k in ["rotate", "pulse", "float", "flicker", "drift"] {
        assert!(css.contains(&format!("@keyframes nd-th-{k}")), "{k}");
    }
    assert!(css.contains("html[data-motion=\"reduced\"] .hero-emblem *"));
    assert!(css.contains("@media (prefers-reduced-motion: reduce) { html:not([data-motion=\"full\"]) .hero-emblem *"));
    for name in nd_gateway::theme::limits::BUILTIN_EMBLEMS {
        let f = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../static/theme/emblems/{name}.svg"));
        let text = std::fs::read_to_string(&f).unwrap_or_else(|_| panic!("{name}.svg is missing"));
        assert!(nd_gateway::theme::assets::clean_svg(&text).is_ok(), "{name}.svg must pass the same allow-list as an imported drawing");
    }
}
