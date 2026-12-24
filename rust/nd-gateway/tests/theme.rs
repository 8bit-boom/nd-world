//! World themes: the three v1 routes (clear / preset / import), what a page makes of a stored theme, and the TH-01 fixes.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn world_row(t: &common::TestApp, id: i64) -> (String, Option<String>) {
    db(t).query_row("SELECT accent, theme_json FROM worlds WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

async fn import(t: &common::TestApp, cookie: &str, world: i64, text: &str) -> (StatusCode, String) {
    let (s, _, b) = common::send_multipart(&t.app, &format!("/worlds/{world}/theme/import"), cookie, &[], Some(("file", "theme.json", "application/json", text.as_bytes().to_vec()))).await;
    (s, b)
}

#[tokio::test]
async fn all_presets_store_the_theme_they_always_stored() {
    let t = common::start("th_presets.db").await;
    let presets = nd_render::app::data().get("theme_presets_clean").unwrap().as_array().unwrap().clone();
    assert_eq!(presets.len(), 16, "12 genre and 4 game presets");
    let golden_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/theme_presets_golden.json");
    let mut got = serde_json::Map::new();
    for p in &presets {
        let key = p[0].as_str().unwrap();
        let (s, _, b) = common::send_form(&t.app, "/worlds/1/theme/preset", &t.gm, &format!("preset={key}")).await;
        assert!(s.is_redirection(), "{key}: {s} {b}");
        let (accent, theme) = world_row(&t, 1);
        got.insert(key.into(), json!({"accent": accent, "theme_json": theme}));
    }
    if std::env::var("ND_WRITE_GOLDEN").is_ok() {
        std::fs::write(&golden_path, serde_json::to_string_pretty(&Value::Object(got.clone())).unwrap() + "\n").unwrap();
    }
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(&golden_path).unwrap()).unwrap();
    assert_eq!(Value::Object(got), golden, "the stored row of every preset is unchanged");
}

#[tokio::test]
async fn a_v1_file_imports_and_clear_removes_it() {
    let t = common::start("th_import.db").await;
    let file = json!({"name": "Old", "accent": "#112233", "bg": "#0a0b0c", "font": "Georgia, serif", "hero_graphic": "Moon", "junk": 5, "text": "reddish"}).to_string();
    let (s, b) = import(&t, &t.gm, 1, &file).await;
    assert!(s.is_redirection() || s == StatusCode::OK, "{s} {b}");
    let (accent, theme) = world_row(&t, 1);
    assert_eq!(accent, "#112233");
    let theme: Value = serde_json::from_str(&theme.unwrap()).unwrap();
    assert_eq!(theme, json!({"bg": "#0a0b0c", "font": "Georgia, serif", "hero_graphic": "moon", "name": "Old"}));
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await;
    assert!(s.is_redirection());
    assert_eq!(world_row(&t, 1).1, None);
}

#[tokio::test]
async fn only_the_site_gm_or_the_world_owner_may_post_theme_routes() {
    let t = common::start("th_perm.db").await;
    common::add_user(&t, 50, "owner@example.test", "owner");
    common::add_user(&t, 51, "assist@example.test", "assistant");
    common::add_user(&t, 52, "player@example.test", "player");
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#00f0ff')", []).unwrap();
    let file = json!({"name": "T", "bg": "#101010"}).to_string();
    for (who, email, ok) in [("owner", "owner@example.test", true), ("assistant", "assist@example.test", false), ("player", "player@example.test", false)] {
        let c = common::login(&t, email, &format!("pw-{email}")).await;
        let (s, _) = import(&t, &c, 1, &file).await;
        assert_eq!(s.is_redirection(), ok, "{who} import: {s}");
        if !ok {
            assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "{who}: {s}");
        }
        let (s, _) = import(&t, &c, 2, &file).await;
        assert!(!s.is_redirection(), "{who} must not reach another world: {s}");
    }
    let (s, _) = import(&t, "", 1, &file).await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection() || s == StatusCode::FORBIDDEN, "signed out: {s}");
    assert_eq!(world_row(&t, 2).1, None, "the other world is untouched");
}

fn set_theme(t: &common::TestApp, theme: Value, accent: &str) {
    db(t).execute("UPDATE worlds SET theme_json=?1, accent=?2 WHERE id=1", rusqlite::params![theme.to_string(), accent]).unwrap();
}

#[tokio::test]
async fn the_inline_theme_never_beats_high_contrast_and_a_partial_palette_is_complete() {
    let t = common::start("th_inline.db").await;
    set_theme(&t, json!({"bg": "#102030"}), "#00f0ff");
    let (s, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains(":root:not([data-theme=\"contrast\"])"), "the theme's variables skip High contrast");
    assert!(!body.contains("<style>:root {\n    --neon"), "no unguarded block");
    assert!(body.contains("--bg: #102030 !important"));
    for dark in ["--text: #c8d0e0 !important", "--text-dim: #7c849d !important", "--bg2: #", "--border: #"] {
        assert!(body.contains(dark), "a one-key dark theme is completed: {dark}");
    }
    // a light one-key theme gets Light's letters, not Dark's (B4)
    set_theme(&t, json!({"bg": "#f4e9d0"}), "#00f0ff");
    let (_, _, light) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(light.contains("--text: #1c1e29 !important") && light.contains("--text-dim: #5a5f72 !important"), "completed from Light");
    // an accent-only theme sets no palette
    set_theme(&t, json!({"name": "A"}), "#00f0ff");
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(!body.contains("--bg: "), "{}", body.split("<style>:root").nth(1).unwrap_or("").chars().take(300).collect::<String>());
}

#[tokio::test]
async fn a_weak_accent_gets_a_readable_link_colour() {
    let t = common::start("th_links.db").await;
    set_theme(&t, json!({"name": "Dim"}), "#3a1a50");
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    let dark = body.lines().find(|l| l.contains(":not([data-theme=\"dim\"]){")).expect("the Dark block");
    assert!(dark.contains("--neon-ink:#") && !dark.contains("--neon-ink:#3a1a50"), "a weak accent gets a readable link colour: {dark}");
    set_theme(&t, json!({"name": "Bright"}), "#00f0ff");
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(body.contains("--neon-ink:#00f0ff"), "a strong accent is left alone on a dark page");
    // the settings page says what does not read, after an import and after a preset
    set_theme(&t, json!({"name": "Weak", "bg": "#0a0a0f"}), "#3a1a50");
    let (_, _, edit) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[]).await;
    assert!(edit.contains("id=\"theme-contrast\"") && edit.contains("needs 4.5:1. The page shows them in `#"), "the report is shown");
    common::send_form(&t.app, "/worlds/1/theme/preset", &t.gm, "preset=gothic").await;
    let (_, _, edit) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[]).await;
    assert!(edit.contains("id=\"theme-contrast\""), "gothic's accent is weak on its background");
    // a world without a theme is not touched
    db(&t).execute("UPDATE worlds SET theme_json=NULL, accent='#00f0ff' WHERE id=1", []).unwrap();
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(!body.contains("--neon-ink:") && !body.contains("--on-neon:"), "no overrides without a theme");
}

#[tokio::test]
async fn a_background_address_cannot_leave_its_url() {
    let t = common::start("th_bg.db").await;
    for bad in ["/a.png'), url('/injected.png", "/a.png\"); background:red;(\"", "javascript:alert(1)", "//evil.test/x.png"] {
        db(&t).execute("UPDATE worlds SET home_background_url=?1 WHERE id=1", [bad]).unwrap();
        let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
        assert!(body.contains("class=\"hero"), "{bad}");
        assert!(!body.contains("injected.png"), "{bad}");
        assert!(!body.contains("background:red"), "{bad}");
        assert!(!body.contains("linear-gradient(rgba(5,5,10,.55)"), "an unsafe address gives no background: {bad}");
    }
    db(&t).execute("UPDATE worlds SET home_background_url='/uploads/home/a_b-1.png' WHERE id=1", []).unwrap();
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(body.contains("url('/uploads/home/a_b-1.png')"));
    db(&t).execute("UPDATE worlds SET home_background_url='https://x.test/a.png''),url(''/i.png' WHERE id=1", []).unwrap();
    let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    let style = body.split("class=\"hero\" style=\"").nth(1).unwrap_or("").split('"').next().unwrap_or("");
    assert_eq!(style.matches("url(").count(), 1, "one picture only: {style}");
}

#[tokio::test]
async fn a_new_pasted_outside_background_is_not_accepted_but_the_saved_one_stays() {
    let t = common::start("th_bgpaste.db").await;
    db(&t).execute("UPDATE worlds SET home_background_url='https://old.test/a.png' WHERE id=1", []).unwrap();
    let post = |url: &'static str| {
        let t = &t;
        async move { common::send_multipart(&t.app, "/worlds/1/home/edit", &t.gm, &[("home_background_url", url)], None).await }
    };
    let _ = post("https://new.test/b.png").await;
    let cur: String = db(&t).query_row("SELECT home_background_url FROM worlds WHERE id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(cur, "https://old.test/a.png");
    let _ = post("/uploads/home/own.png").await;
    let cur: String = db(&t).query_row("SELECT home_background_url FROM worlds WHERE id=1", [], |r| r.get(0)).unwrap();
    assert_eq!(cur, "/uploads/home/own.png");
}

#[tokio::test]
async fn the_hero_everywhere_banner_stays_out_of_embedded_panels() {
    let t = common::start("th_embed.db").await;
    db(&t).execute("UPDATE worlds SET hero_style='everywhere' WHERE id=1", []).unwrap();
    let (_, _, body) = common::send(&t.app, "GET", "/search?q=x", &t.gm, None, &[]).await;
    assert!(body.contains("class=\"hero"));
    let (_, _, body) = common::send(&t.app, "GET", "/search?q=x&embed=1", &t.gm, None, &[]).await;
    assert!(!body.contains("class=\"hero"), "no banner in an embed window");
}

#[test]
fn the_style_sheet_holds_no_template_code() {
    let css = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/style.css")).unwrap();
    assert!(!css.contains("{%") && !css.contains("{{"), "style.css is served as it is");
    for kind in ["character", "location", "organization", "creature", "event", "item", "feat", "note"] {
        assert!(css.contains(&format!(".dash-card.kind-{kind}:hover {{ border-color: var(--kind-{kind}); }}")), "{kind}");
    }
}

async fn import_json(t: &common::TestApp, cookie: &str, world: i64, bytes: Vec<u8>) -> (StatusCode, Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, &format!("/worlds/{world}/theme/import"), cookie, &[], Some(("file", "theme.json", "application/json", bytes)), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

#[tokio::test]
async fn an_import_says_what_it_dropped_and_what_it_changed() {
    let t = common::start("th_report.db").await;
    let file = json!({"name": 5, "accent": "#112233", "bg": "#101010", "text": "reddish", "mystery": 1, "hero": {"min_height": 9000}, "hero_letter_spacing": "5em"});
    let (s, v) = import_json(&t, &t.gm, 1, file.to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true);
    let notes = v["notes"].as_array().unwrap();
    let text: Vec<&str> = notes.iter().map(|n| n["text"].as_str().unwrap()).collect();
    for want in ["`name` must be text, it was not used", "`hero.min_height` was 9000, used 720", "`hero_letter_spacing` was 5em, used 1em"] {
        assert!(text.contains(&want), "{want}: {text:?}");
    }
    assert!(notes.iter().any(|n| n["path"] == "mystery" && n["level"] == "dropped"), "{notes:?}");
    assert!(notes.iter().any(|n| n["path"] == "text" && n["level"] == "dropped"), "{notes:?}");
    let (accent, theme) = world_row(&t, 1);
    assert_eq!(accent, "#112233");
    let theme: Value = serde_json::from_str(&theme.unwrap()).unwrap();
    assert_eq!(theme["bg"], "#101010");
    assert_eq!(theme["hero_letter_spacing"], "1em");
    assert_eq!(theme["v"], 2);
    // the settings page shows the report
    let (s, _, body) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("id=\"theme-report\"") && body.contains("`hero.min_height` was 9000, used 720"), "the page names what was changed");
}

#[tokio::test]
async fn a_broken_file_is_refused_with_a_reason_and_changes_nothing() {
    let t = common::start("th_broken.db").await;
    let (s, v) = import_json(&t, &t.gm, 1, b"{\n  \"name\": \"x\",\n  oops\n}".to_vec()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert_eq!(v["ok"], false);
    assert!(v["detail"].as_str().unwrap().contains("line 3"), "{v}");
    let (s, v) = import_json(&t, &t.gm, 1, b"[1,2]".to_vec()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["detail"].as_str().unwrap().contains("JSON object"), "{v}");
    let (s, v) = import_json(&t, &t.gm, 1, json!({"nothing": 1, "bg": "reddish"}).to_string().into_bytes()).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["notes"].as_array().unwrap().len() >= 2, "{v}");
    let (s, v) = import_json(&t, &t.gm, 1, vec![0xff, 0xfe, 0x00]).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let big = vec![b' '; nd_gateway::theme::limits::THEME_JSON_MAX_BYTES + 1];
    let (s, v) = import_json(&t, &t.gm, 1, big).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(world_row(&t, 1).1, None, "nothing was applied");
    // a browser gets a readable page, escaped
    let (s, h, body) = common::send_multipart(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", b"<script>".to_vec()))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(h.get("content-type").unwrap().to_str().unwrap().starts_with("text/html"));
    assert!(body.contains("not valid JSON") && !body.contains("<script>"), "{body}");
}

#[tokio::test]
async fn a_file_with_a_byte_order_mark_imports() {
    let t = common::start("th_bom.db").await;
    let mut bytes = vec![0xef, 0xbb, 0xbf];
    bytes.extend(json!({"name": "Bom", "bg": "#101010"}).to_string().into_bytes());
    let (s, v) = import_json(&t, &t.gm, 1, bytes).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(world_row(&t, 1).1.unwrap().contains("Bom"));
}
