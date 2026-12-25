//! WB-41 / WB-42: the preview route renders entity text exactly as an entity page does (and links names of the world), the length-estimate route, GM-only.
mod common;
use serde_json::{json, Value};

async fn rig(name: &str) -> common::TestApp {
    let t = common::start(name).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (501, 1, 'location', 'Lattis', 's', 'b', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    t
}

async fn call(t: &common::TestApp, path: &str, cookie: Option<&str>, body: Value) -> (u16, Value) {
    let (st, _, text) = common::send(&t.app, "POST", path, cookie.unwrap_or(&t.gm), Some(body), &[]).await;
    (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

const MD: &str = "# The Arena\n*Blood and coin.*\n\n---\n\n## Overview\nThe **Arena** lies under Lattis.\n\n| Rank | Purse |\n|---|---|\n| Pit | 2 sp |\n\n1. Sign.\n\n> Dusk comes.";

#[tokio::test]
async fn the_preview_is_the_entity_page_renderer_with_names_linked() {
    let t = rig("wb41_preview").await;
    let (st, v) = call(&t, "/api/ai/projects/11/render-md", None, json!({"text": MD})).await;
    assert_eq!(st, 200, "{v}");
    let html = v["html"].as_str().unwrap();
    let plain = nd_render::md::render_md(MD);
    for tag in ["<h1>The Arena</h1>", "<h2>Overview</h2>", "<table>", "<ol>", "<blockquote>", "<hr", "<em>Blood and coin.</em>"] {
        assert!(html.contains(tag), "{tag}: {html}");
    }
    assert!(html.contains("href=\"/entity/501\""), "the name of an entity of the world is linked like on its page: {html}");
    assert_eq!(html.replace(|c: char| c == '\n', ""), nd_render::text::autolink_entities_excluding(&plain, &[("Lattis".to_string(), 501)], None).unwrap().replace('\n', ""), "same renderer, same links");
    // raw HTML in the text is shown as text, as on the page
    let (_, v) = call(&t, "/api/ai/projects/11/render-md", None, json!({"text": "<script>alert(1)</script> hi"})).await;
    assert!(!v["html"].as_str().unwrap().contains("<script>"));
    assert!([400, 413].contains(&call(&t, "/api/ai/projects/11/render-md", None, json!({"text": "x".repeat(400_001)})).await.0), "too long is refused");
}

#[tokio::test]
async fn the_estimate_route_gives_words_tokens_share_and_a_recommendation() {
    let t = rig("wb42_estimate").await;
    let (st, v) = call(&t, "/api/ai/projects/11/length-estimate", None, json!({"words": 10000, "window": 65536, "think": "off", "language": "en"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["estimate"]["tokens"], 13300);
    assert_eq!(v["estimate"]["one_go_fits"], true);
    assert_eq!(v["estimate"]["recommended"], "sections");
    // (LM-16) a Large model writes more in one go before sections are advised; a Small one does not
    assert_eq!(v["threshold_words"], 4000);
    common::point_ai_at(&t, "http://127.0.0.1:1");
    let (_, small) = call(&t, "/api/ai/projects/11/length-estimate", None, json!({"words": 3000, "window": 65536, "language": "en", "light": "on"})).await;
    assert_eq!((small["threshold_words"].as_i64(), small["estimate"]["recommended"].as_str(), small["estimate"]["section_words"].as_i64()), (Some(2500), Some("sections"), Some(400)), "{small}");
    let (_, v) = call(&t, "/api/ai/projects/11/length-estimate", None, json!({"words": 1000, "window": 16384, "language": "ru"})).await;
    assert_eq!(v["estimate"]["tokens"], 2700);
    assert_eq!(v["russian"], true);
    for bad in [json!({"words": 5}), json!({"words": 10001}), json!({})] {
        assert_eq!(call(&t, "/api/ai/projects/11/length-estimate", None, bad).await.0, 400);
    }
}

#[tokio::test]
async fn only_the_gm_can_preview_or_estimate() {
    let t = rig("wb41_refuse").await;
    common::add_user(&t, 7, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    common::add_user(&t, 8, "helper@example.test", "assistant");
    let helper = common::login(&t, "helper@example.test", "pw-helper@example.test").await;
    for path in ["/api/ai/projects/11/render-md", "/api/ai/projects/11/length-estimate"] {
        assert_eq!(call(&t, path, Some(&player), json!({"text": "x", "words": 100})).await.0, 403, "{path} player");
        assert_eq!(call(&t, path, Some(&helper), json!({"text": "x", "words": 100})).await.0, 403, "{path} GM assistant");
        assert_eq!(call(&t, path, Some(""), json!({"text": "x", "words": 100})).await.0, 401, "{path} signed out");
    }
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (21, 2, 'Elsewhere', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).ok();
    assert_eq!(call(&t, "/api/ai/projects/21/render-md", None, json!({"text": "x"})).await.0, 404);
    assert_eq!(call(&t, "/api/ai/projects/21/length-estimate", None, json!({"words": 100})).await.0, 404);
}

// ── WB-42: the composer's options are saved per project ─────────────────────────────────────────────────────────

async fn get(t: &common::TestApp, path: &str, cookie: Option<&str>) -> (u16, Value) {
    let (st, _, text) = common::send(&t.app, "GET", path, cookie.unwrap_or(&t.gm), None, &[]).await;
    (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

#[tokio::test]
async fn the_composer_options_are_saved_merged_checked_and_reset() {
    let t = rig("wb42_composer").await;
    let (st, v) = get(&t, "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["settings"]["composer"], json!({}), "nothing saved yet");
    let (st, v) = call(&t, "/api/ai/projects/11/wb-settings", None, json!({"composer": {"paste": true, "format": "short", "creativity": "lore", "length_words": 600, "length_mode": "sections", "kind": "location", "variants": 3, "takes": 2, "hints": "sbs", "ask_first": true, "create": false}})).await;
    assert_eq!(st, 200, "{v}");
    // a partial update merges
    let (_, _) = call(&t, "/api/ai/projects/11/wb-settings", None, json!({"composer": {"creativity": "wild"}})).await;
    let (_, v) = get(&t, "/api/ai/projects/11/wb-settings", None).await;
    let c = &v["settings"]["composer"];
    assert_eq!((c["creativity"].as_str(), c["format"].as_str(), c["length_words"].as_i64(), c["paste"].as_bool(), c["variants"].as_i64()), (Some("wild"), Some("short"), Some(600), Some(true), Some(3)), "{c}");
    // each value is checked, and nothing is saved from a refused request
    for bad in [json!({"creativity": "mad"}), json!({"format": "x"}), json!({"length_words": 5}), json!({"length_words": 10001}), json!({"variants": 9}), json!({"paste": "yes"}), json!({"length_mode": "both"}), json!({"nope": 1}), json!({"kind": "a/b"}), json!({"hints": "<b>"})] {
        let (st, v) = call(&t, "/api/ai/projects/11/wb-settings", None, json!({"composer": bad.clone(), "ask_mode": "never"})).await;
        assert_eq!(st, 422, "{bad} {v}");
    }
    let (_, v) = get(&t, "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["settings"]["ask_mode"], "when_needed", "a refused request changed nothing");
    // another project does not see them, and null resets
    let (_, other) = get(&t, "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(other["settings"]["composer"]["creativity"], "wild");
    let (st, _) = call(&t, "/api/ai/projects/11/wb-settings", None, json!({"composer": null})).await;
    assert_eq!(st, 200);
    let (_, v) = get(&t, "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["settings"]["composer"], json!({}));
    // GM only
    common::add_user(&t, 7, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    assert_eq!(call(&t, "/api/ai/projects/11/wb-settings", Some(&player), json!({"composer": {"paste": true}})).await.0, 403);
    assert_eq!(get(&t, "/api/ai/projects/11/wb-settings", Some(&player)).await.0, 403);
}

#[tokio::test]
async fn markdown_description_survives_staging_and_apply_and_renders_like_the_preview() {
    let t = rig("wb41_roundtrip").await;
    let (st, v) = call(&t, "/api/ai/projects/11/changes", None, json!({"kind": "entity", "action": "create", "title": "Create The Arena", "payload": {"name": "The Arena", "kind": "location", "summary": "Duels at dusk.", "body": MD}})).await;
    assert_eq!(st, 200, "{v}");
    let cid = v["changes"][0]["id"].as_i64().unwrap_or_else(|| panic!("{v}"));
    let (st, v) = call(&t, &format!("/api/ai/projects/11/changes/{cid}/apply"), None, json!({})).await;
    assert_eq!(st, 200, "{v}");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let body: String = db.query_row("SELECT body FROM entities WHERE name='The Arena'", [], |r| r.get(0)).unwrap();
    assert_eq!(body.trim(), MD.trim(), "the markdown is stored byte for byte");
    // the page and the preview route draw it with the same renderer
    let (_, pv) = call(&t, "/api/ai/projects/11/render-md", None, json!({"text": body})).await;
    assert!(pv["html"].as_str().unwrap().contains("<table>") && pv["html"].as_str().unwrap().contains("<h2>Overview</h2>"));
}
