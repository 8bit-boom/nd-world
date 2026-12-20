//! Archive export (docs/IMPORT_PLAN.md EX-01 to EX-09): the shared audience filter, the export engine, the three layouts and the round trip back
//! through the archive importer. Every test uses a temporary database.
mod common;
use nd_gateway::audience::{self, Viewer};
use serde_json::{json, Map, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    c
}

fn row(c: &rusqlite::Connection, sql: &str) -> Map<String, Value> {
    c.query_row(sql, [], |r| nd_gateway::layout::row_map(r)).unwrap()
}

/// World 1 with one visible entity that carries every kind of private data, one hidden entity, one hidden picture, one hidden note, one hidden clip.
fn seed_audience(c: &rusqlite::Connection) {
    c.execute(
        "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, image_url, media_images_json, custom_fields_json, created_at, updated_at) VALUES (701, 1, 'character', 'Mira', 'Public [gmonly]sum secret[/gmonly]', 'Open. [gmonly]secret[/gmonly] [for=999]for-nine[/for] Done.', 1, '/uploads/portrait.png', ?1, ?2, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
        rusqlite::params![
            json!([{"uid": "p-shown", "url": "/uploads/shown.png", "caption": "shown", "visible": true}, {"uid": "p-hidden", "url": "/uploads/hidden.png", "caption": "hidden", "visible": false}]).to_string(),
            json!({"rank": "Captain [gmonly]traitor[/gmonly]", "traits": [{"t": "brave [gmonly]liar[/gmonly]"}], "hp": 7}).to_string()
        ],
    ).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (702, 1, 'character', 'Hidden one', 'x', 'GM only entity', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    c.execute("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (701, 'player note [gmonly]slip[/gmonly]', 0, 1, '2026-12-01 10:00:00')", []).unwrap();
    c.execute("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (701, 'hidden note text', 0, 0, '2026-12-01 10:01:00')", []).unwrap();
    c.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, entity_id, created_at) VALUES (1, 'Shown clip', '/uploads/a.mp3', 1, 701, '2026-12-01 10:00:00')", []).unwrap();
    c.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, entity_id, created_at) VALUES (1, 'Hidden clip', '/uploads/b.mp3', 0, 701, '2026-12-01 10:00:00')", []).unwrap();
}

#[tokio::test]
async fn audience_hides_hidden_entities_hidden_pictures_and_gmonly_blocks() {
    let t = common::start("ex01-audience.db").await;
    common::add_user(&t, 20, "p20@example.test", "player");
    let c = db(&t);
    seed_audience(&c);
    let w = row(&c, "SELECT * FROM worlds WHERE id = 1");
    let visible = row(&c, "SELECT * FROM entities WHERE id = 701");
    let hidden = row(&c, "SELECT * FROM entities WHERE id = 702");
    // who may see which entity
    for v in [Viewer::Gm, Viewer::Table, Viewer::Player(20)] {
        assert!(audience::can_see_entity(&c, &w, &visible, v), "{v:?}");
    }
    assert!(audience::can_see_entity(&c, &w, &hidden, Viewer::Gm));
    assert!(!audience::can_see_entity(&c, &w, &hidden, Viewer::Table));
    assert!(!audience::can_see_entity(&c, &w, &hidden, Viewer::Player(20)));
    assert!(!audience::can_see_entity(&c, &w, &visible, Viewer::Player(31337)), "not a member of the world");
    // a personal grant counts for that player, never for the table
    c.execute("INSERT INTO entity_player_access (entity_id, user_id) VALUES (702, 20)", []).unwrap();
    assert!(audience::can_see_entity(&c, &w, &hidden, Viewer::Player(20)));
    assert!(!audience::can_see_entity(&c, &w, &hidden, Viewer::Table));
    // text: the GM block and a [for=] block of somebody else are gone, the rest stays
    let body = visible["body"].as_str().unwrap();
    let table = audience::text_for(body, Viewer::Table).unwrap();
    assert!(table.contains("Open.") && table.contains("Done.") && !table.contains("secret") && !table.contains("for-nine"), "{table}");
    assert_eq!(audience::text_for(body, Viewer::Gm).as_deref(), Some(body));
    assert!(audience::text_for(body, Viewer::Player(999)).unwrap().contains("for-nine"), "a block addressed to this player stays for them");
    // notes
    let notes: Vec<String> = audience::notes_for(&c, 701, Viewer::Table).unwrap().iter().map(|n| n["content"].as_str().unwrap().to_string()).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("player note") && !notes[0].contains("slip"), "{notes:?}");
    assert_eq!(audience::notes_for(&c, 701, Viewer::Gm).unwrap().len(), 2);
    // pictures: the hidden one is gone for the table, there for the GM
    let urls = |v: Viewer| -> Vec<String> { audience::pictures_for(&visible, "", &[], v).unwrap().iter().map(|p| p["url"].as_str().unwrap().to_string()).collect() };
    assert!(!urls(Viewer::Table).contains(&"/uploads/hidden.png".to_string()) && urls(Viewer::Table).contains(&"/uploads/shown.png".to_string()));
    assert!(urls(Viewer::Gm).contains(&"/uploads/hidden.png".to_string()));
    // clips
    let clips = audience::clips_for(&c, 701, 1, Viewer::Table).unwrap();
    assert_eq!(clips.audio.iter().map(|a| a["name"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Shown clip"]);
    assert_eq!(audience::clips_for(&c, 701, 1, Viewer::Gm).unwrap().audio.len(), 2);
    // custom fields, also inside lists
    let cf: Map<String, Value> = serde_json::from_str(visible["custom_fields_json"].as_str().unwrap()).unwrap();
    let shown = Value::Object(audience::fields_for(&cf, Viewer::Table)).to_string();
    assert!(!shown.contains("traitor") && !shown.contains("liar") && !shown.contains("gmonly") && shown.contains("Captain") && shown.contains("brave"), "{shown}");
    assert!(Value::Object(audience::fields_for(&cf, Viewer::Gm)).to_string().contains("traitor"));
}

#[tokio::test]
async fn a_player_never_sees_gmonly_text_in_a_custom_field_on_the_entity_page() {
    let t = common::start("ex01-fields-page.db").await;
    common::add_user(&t, 20, "p20@example.test", "player");
    let c = db(&t);
    c.execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (90, 1, 'Sheet', 'sheet-ex01', 'character', ?1, 0)", [json!([{"id": "rank", "label": "Rank", "type": "text"}, {"id": "traits", "label": "Traits", "type": "list", "item_fields": [{"id": "t", "label": "Trait"}]}]).to_string()]).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (711, 1, 'character', 'Mira', 'body', 1, 90, ?1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
        [json!({"rank": "Captain [gmonly]TRAITORSECRET[/gmonly]", "traits": [{"t": "brave [gmonly]LIARSECRET[/gmonly]"}]}).to_string()]).unwrap();
    let player = common::login(&t, "p20@example.test", "pw-p20@example.test").await;
    assert!(!player.is_empty());
    let (st, _, page) = common::send(&t.app, "GET", "/entity/711", &player, None, &[]).await;
    assert_eq!(st.as_u16(), 200, "{page}");
    assert!(page.contains("Captain") && page.contains("brave"), "the visible part of the field is shown");
    assert!(!page.contains("TRAITORSECRET") && !page.contains("LIARSECRET"), "GM-only text in a custom field reached a player");
    // the GM's "view as player" preview is the same page
    let (_, _, preview) = common::send(&t.app, "GET", "/entity/711?as=player", &t.gm, None, &[]).await;
    assert!(preview.contains("Captain") && !preview.contains("TRAITORSECRET") && !preview.contains("LIARSECRET"));
    // the GM sees it all
    let (_, _, gm) = common::send(&t.app, "GET", "/entity/711", &t.gm, None, &[]).await;
    assert!(gm.contains("TRAITORSECRET"));
}

#[tokio::test]
async fn the_download_and_preview_routes_still_filter_through_the_shared_audience() {
    let t = common::start("ex01-downloads.db").await;
    common::add_user(&t, 20, "p20@example.test", "player");
    let c = db(&t);
    seed_audience(&c);
    c.execute("UPDATE worlds SET players_can_download_entities = 1 WHERE id = 1", []).unwrap();
    let player = common::login(&t, "p20@example.test", "pw-p20@example.test").await;
    let (st, _, md) = common::send(&t.app, "GET", "/entity/701/download.md", &player, None, &[]).await;
    assert_eq!(st.as_u16(), 200, "{md}");
    assert!(md.contains("Open.") && md.contains("player note") && !md.contains("secret") && !md.contains("slip") && !md.contains("hidden note"), "{md}");
    let (st, _, _) = common::send(&t.app, "GET", "/entity/702/download.md", &player, None, &[]).await;
    assert_eq!(st.as_u16(), 404);
    let (st, _, pv) = common::send(&t.app, "GET", "/api/entity/701/preview", &player, None, &[]).await;
    assert_eq!(st.as_u16(), 200, "{pv}");
    assert!(!pv.contains("secret") && !pv.contains("for-nine"), "{pv}");
    let (st, _, _) = common::send(&t.app, "GET", "/api/entity/702/preview", &player, None, &[]).await;
    assert_eq!(st.as_u16(), 404);
    // the kind zip lists only what the player may see
    let (st, _, _) = common::send(&t.app, "GET", "/kind/character/download.zip", &player, None, &[]).await;
    assert_eq!(st.as_u16(), 200);
}

// ── EX-02: the export engine ──────────────────────────────────────────────────────────────────────────────────────────

use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use std::io::Read;
use tower::ServiceExt;

/// Raw bytes of a GET (the common helper turns the body into text).
async fn get_bytes(t: &common::TestApp, path: &str, cookie: &str) -> (u16, Vec<u8>) {
    let mut b = Request::builder().method("GET").uri(path);
    if !cookie.is_empty() {
        b = b.header(header::COOKIE, cookie);
    }
    let resp = t.app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let st = resp.status().as_u16();
    (st, to_bytes(resp.into_body(), 256 << 20).await.unwrap().to_vec())
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (st, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// Prepare an export and download it: (the create answer, the zip's entries by name).
async fn export(t: &common::TestApp, body: Value) -> (Value, std::collections::BTreeMap<String, Vec<u8>>) {
    let (st, made) = call(t, "POST", "/api/archive-export", Some(body)).await;
    assert_eq!(st, 200, "{made}");
    let (st, bytes) = get_bytes(t, made["download_url"].as_str().unwrap(), &t.gm).await;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&bytes));
    (made, unzip(&bytes))
}

fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).expect("the download is a zip");
    let mut out = std::collections::BTreeMap::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        let mut data = vec![];
        f.read_to_end(&mut data).unwrap();
        out.insert(f.name().to_string(), data);
    }
    out
}

fn text_of(files: &std::collections::BTreeMap<String, Vec<u8>>, name: &str) -> String {
    String::from_utf8_lossy(files.get(name).unwrap_or_else(|| panic!("no entry {name}: {:?}", files.keys().collect::<Vec<_>>()))).to_string()
}

fn insert_entity(c: &rusqlite::Connection, id: i64, kind: &str, name: &str, folder: &str, tags: &str, visible: i64, body: &str) {
    c.execute(
        "INSERT INTO entities (id, world_id, kind, name, folder, tags, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, '2026-12-01 10:00:00', '2026-12-02 11:00:00')",
        rusqlite::params![id, kind, name, folder, tags, format!("About {name}"), body, visible],
    ).unwrap();
}

fn seed_selection(c: &rusqlite::Connection) {
    insert_entity(c, 801, "character", "Мира", "Cast/Crew", "ship, crew", 1, "Captain of the Gull.");
    insert_entity(c, 802, "character", "Bob", "Cast", "crew", 0, "Secret cook.");
    insert_entity(c, 803, "creature", "Dire wolf", "Bestiary/Beasts", "beast", 1, "Grey.");
    insert_entity(c, 804, "location", "Pier 9", "", "harbor", 1, "Where the ferry ends.");
    insert_entity(c, 805, "note", "Campaign Summary — Gull", "", "lore, campaign-summary", 0, "Generated summary.");
    c.execute("INSERT INTO campaigns (id, world_id, name, layout, created_at) VALUES (7, 1, 'Gull run', '', 0)", []).unwrap();
    for (i, id) in [801, 804, 805].iter().enumerate() {
        c.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, sort, created_at) VALUES (1, 7, 'entity', ?1, 'Cast', ?2, 0)", rusqlite::params![id.to_string(), i as i64]).unwrap();
    }
    c.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, sort, created_at) VALUES (1, 7, 'note', 'free text', 'Cast', 9, 0)", []).unwrap();
}

fn names_in(files: &std::collections::BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let mut v: Vec<String> = files.iter().filter(|(n, _)| n.ends_with(".md") && *n != "README.md").map(|(n, _)| n.rsplit('/').next().unwrap().trim_end_matches(".md").to_string()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn players_get_403_and_nobody_gets_401() {
    let t = common::start("ex02-auth.db").await;
    common::add_user(&t, 20, "p20@example.test", "player");
    let player = common::login(&t, "p20@example.test", "pw-p20@example.test").await;
    for (m, p, b) in [("GET", "/api/archive-export/options", None), ("POST", "/api/archive-export/estimate", Some(json!({}))), ("POST", "/api/archive-export", Some(json!({}))), ("GET", "/api/archive-export/1", None), ("GET", "/api/archive-export/1/download", None)] {
        let (st, _, _) = common::send(&t.app, m, p, &player, b.clone(), &[]).await;
        assert_eq!(st.as_u16(), 403, "{m} {p}");
        let (st, _, _) = common::send(&t.app, m, p, "", b, &[]).await;
        assert_eq!(st.as_u16(), 401, "{m} {p}");
    }
}

#[tokio::test]
async fn the_selection_by_kind_folder_tag_campaign_is_exact() {
    let t = common::start("ex02-select.db").await;
    seed_selection(&db(&t));
    let names = |sel: Value| {
        let t = &t;
        async move {
            let (_, files) = export(t, json!({"layout": "vault", "selection": sel})).await;
            names_in(&files)
        }
    };
    assert_eq!(names(json!({})).await, vec!["Bob", "Dire wolf", "Pier 9", "Мира"], "the whole world; the Campaign Summary is left out unless asked for");
    assert_eq!(names(json!({"kind": "character"})).await, vec!["Bob", "Мира"]);
    assert_eq!(names(json!({"folder": "Cast"})).await, vec!["Bob", "Мира"], "a folder includes what is below it");
    assert_eq!(names(json!({"folder": "Cast/Crew"})).await, vec!["Мира"]);
    assert_eq!(names(json!({"tag": "CREW"})).await, vec!["Bob", "Мира"], "a tag, any case");
    assert_eq!(names(json!({"campaign_id": 7})).await, vec!["Pier 9", "Мира"], "what the campaign pinned, not the summary");
    assert_eq!(names(json!({"ids": [803, 804, 99999]})).await, vec!["Dire wolf", "Pier 9"]);
    assert_eq!(names(json!({"kind": "character", "tag": "ship"})).await, vec!["Мира"], "filters combine");
    let (_, files) = export(&t, json!({"layout": "vault", "include": {"summary": true}})).await;
    assert!(names_in(&files).contains(&"Campaign Summary — Gull".to_string()));
    // a campaign of another world is refused, an empty selection is refused
    let (st, v) = call(&t, "POST", "/api/archive-export", Some(json!({"selection": {"campaign_id": 424242}}))).await;
    assert_eq!(st, 400, "{v}");
    let (st, _) = call(&t, "POST", "/api/archive-export", Some(json!({"selection": {"kind": "feat"}}))).await;
    assert_eq!(st, 400, "nothing to export");
    let (st, _) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "pdf"}))).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn the_zip_has_a_manifest_and_a_stable_order() {
    let t = common::start("ex02-stable.db").await;
    seed_selection(&db(&t));
    let (made, a) = export(&t, json!({"layout": "vault"})).await;
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let (_, b) = export(&t, json!({"layout": "vault"})).await;
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "the same entries");
    for (name, data) in &a {
        if name != "manifest.json" {
            assert_eq!(data, &b[name], "{name} differs between two exports of unchanged data");
        }
    }
    let m: Value = serde_json::from_slice(&a["manifest.json"]).unwrap();
    assert_eq!((m["app"].as_str(), m["format"].as_str(), m["format_version"].as_i64()), (Some("nd-world"), Some("nd-export"), Some(1)));
    assert_eq!((m["audience"].as_str(), m["layout"].as_str(), m["counts"]["entities"].as_i64()), (Some("gm"), Some("vault"), Some(4)));
    assert_eq!(m["export_id"].as_str().unwrap().len(), 32);
    let mb: Value = serde_json::from_slice(&b["manifest.json"]).unwrap();
    assert_eq!(m["export_id"], mb["export_id"], "one id for the world, so a later export is recognised on import");
    assert!(m["created_at"].as_str().unwrap().ends_with('Z'));
    // the file name, Cyrillic kept inside, one folder per kind
    let name = made["file_name"].as_str().unwrap();
    assert!(name.starts_with("neon-dragons-vault-") && name.ends_with(".zip") && name.is_ascii(), "{name}");
    assert!(a.keys().any(|k| k.ends_with("/Мира.md")), "{:?}", a.keys().collect::<Vec<_>>());
    assert!(a.keys().all(|k| !k.contains("..") && !k.starts_with('/')));
}

#[tokio::test]
async fn a_download_link_works_once() {
    let t = common::start("ex02-once.db").await;
    seed_selection(&db(&t));
    let (st, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "tables"}))).await;
    assert_eq!(st, 200, "{made}");
    let url = made["download_url"].as_str().unwrap().to_string();
    let (st, bytes) = get_bytes(&t, &url, &t.gm).await;
    assert_eq!(st, 200);
    assert_eq!(&bytes[..2], b"PK");
    let (st, _) = get_bytes(&t, &url, &t.gm).await;
    assert_eq!(st, 410, "a second GET is gone");
    // an unknown id, and a prepared link that ran out
    let (st, _) = get_bytes(&t, "/api/archive-export/9999/download", &t.gm).await;
    assert_eq!(st, 404);
    let (_, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "tables"}))).await;
    db(&t).execute("UPDATE archive_exports SET expires_at = 1 WHERE id = ?1", [made["id"].as_i64().unwrap()]).unwrap();
    let (st, _) = get_bytes(&t, made["download_url"].as_str().unwrap(), &t.gm).await;
    assert_eq!(st, 410, "expired");
}

#[tokio::test]
async fn the_export_is_logged_in_archive_exports() {
    let t = common::start("ex02-log.db").await;
    seed_selection(&db(&t));
    let (made, _) = export(&t, json!({"layout": "bundle", "audience": "players", "selection": {"kind": "character"}, "include": {"clips": true}})).await;
    let (st, row) = call(&t, "GET", &format!("/api/archive-export/{}", made["id"]), None).await;
    assert_eq!(st, 200, "{row}");
    let e = &row["export"];
    assert_eq!((e["status"].as_str(), e["audience"].as_str(), e["layout"].as_str()), (Some("streamed"), Some("players"), Some("bundle")));
    assert_eq!(e["selection"]["kind"], "character");
    assert_eq!(e["include"]["clips"], true);
    assert_eq!(e["counts"]["entities"], 1, "only Мира is visible to players");
    assert_eq!(e["counts"]["left_out"], 1, "the GM is told one entity was left out");
    assert!(e["size"].as_i64().unwrap() > 0 && e["created_at"].as_i64().unwrap() > 0 && e["finished_at"].as_i64().unwrap() > 0, "{e}");
    let (db_audience, by): (String, i64) = db(&t).query_row("SELECT audience, created_by FROM archive_exports WHERE id=?1", [made["id"].as_i64().unwrap()], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(db_audience, "players");
    assert!(by > 0, "who");
    // the default audience is the GM copy, with the warning
    let (_, made2) = (0, call(&t, "POST", "/api/archive-export", Some(json!({}))).await.1);
    assert_eq!(made2["estimate"]["audience"], "gm");
    assert!(made2["estimate"]["warning"].as_str().unwrap().contains("GM-only text"));
    let (_, opts) = call(&t, "GET", "/api/archive-export/options", None).await;
    assert_eq!(opts["default_audience"], "gm");
    let (_, player_copy) = call(&t, "POST", "/api/archive-export/estimate", Some(json!({"audience": "players"}))).await;
    assert!(player_copy["estimate"]["warning"].is_null());
}

// ── round trip helpers: export world A, import into an empty world B ──────────────────────────────────────────────────────

fn png(shade: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(6, 6, |x, y| image::Rgb([shade, (x * 30) as u8, (y * 30) as u8]));
    let mut out = std::io::Cursor::new(vec![]);
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

const SHEET_FIELDS: &str = r#"[{"id":"hp","label":"HP","type":"number"},{"id":"habitat","label":"Habitat","type":"text"}]"#;

/// World A: the data every round-trip test exports. Pictures are real files in the instance's uploads folder.
fn seed_rich(t: &common::TestApp) {
    let c = db(t);
    let up = t.dir.path().join("uploads");
    std::fs::create_dir_all(&up).unwrap();
    std::fs::write(up.join("mira.png"), png(10)).unwrap();
    std::fs::write(up.join("flag.png"), png(200)).unwrap();
    c.execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (91, 1, 'Stat sheet', 'sheet-rt', 'creature', ?1, 0)", [SHEET_FIELDS]).unwrap();
    c.execute(
        "INSERT INTO entities (id, world_id, kind, subtype, name, folder, tags, aliases, summary, body, visible_to_players, image_url, media_images_json, created_at, updated_at) VALUES (901, 1, 'character', 'captain', 'Мира', 'Cast', 'ship, crew', 'Cap, Gull-Mother', 'Captain of the Gull', 'Captain of the Gull.\n\n- first\n- second\n\nShe trusts [[Pier 9]] more than anyone.', 1, '/uploads/mira.png', ?1, '2026-12-01 10:00:00', '2026-12-02 11:00:00')",
        [json!([{"uid": "kept1", "url": "/uploads/flag.png", "caption": "Her flag", "visible": false}]).to_string()],
    ).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, folder, tags, summary, body, visible_to_players, created_at, updated_at) VALUES (902, 1, 'location', 'Pier 9', 'Places', 'harbor', 'Where the ferry ends', 'Wooden and cold. The ferry leaves at dawn.', 0, '2026-12-01 10:00:00', '2026-12-02 11:00:00')", []).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, folder, tags, summary, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (903, 1, 'creature', 'Dire wolf', 'Bestiary', 'beast', 'Grey and hungry', 'Hunts in packs.', 1, 91, ?1, '2026-12-01 10:00:00', '2026-12-02 11:00:00')", [json!({"hp": 37, "habitat": "Forest"}).to_string()]).unwrap();
    c.execute("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (901, 'GM note: owes the harbor master.', 0, 0, '2026-12-01 10:00:00')", []).unwrap();
    c.execute("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (901, 'Public note: seen at the pier.', 0, 1, '2026-12-01 10:05:00')", []).unwrap();
    c.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 901, 902, 'works_for')", []).unwrap();
    std::fs::create_dir_all(up.join("audio")).unwrap();
    std::fs::write(up.join("audio/theme.mp3"), b"ID3\x03\0\0\0\0\0\0fake audio").unwrap();
    c.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, entity_id, created_at, transcript) VALUES (1, 'Mira theme', '/uploads/audio/theme.mp3', 0, 901, '2026-12-01 10:00:00', 'GM transcript text')", []).unwrap();
}

/// The entries of an export as one zip again (what the GM would upload).
fn rezip(files: &std::collections::BTreeMap<String, Vec<u8>>) -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    let mut z = zip::ZipWriter::new(&mut out);
    for (n, d) in files {
        z.start_file(n.as_str(), zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, d).unwrap();
    }
    z.finish().unwrap();
    out.into_inner()
}

async fn upload_zip(t: &common::TestApp, name: &str, bytes: Vec<u8>) -> i64 {
    let req = Request::builder().method("POST").uri(format!("/api/archive-import/uploads?name={name}")).header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap();
    v["batch"]["id"].as_i64().unwrap_or_else(|| panic!("{v}"))
}

async fn settle(t: &common::TestApp, id: i64) -> Value {
    for _ in 0..600 {
        let (_, v) = call(t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
        if v["batch"]["status"] != "extracting" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("never left extracting");
}

/// Upload, start with `options`, wait for the review: (batch id, job id, the job as the page reads it).
async fn review_with(t: &common::TestApp, name: &str, zip: Vec<u8>, options: Value) -> (i64, i64, Value) {
    let bid = upload_zip(t, name, zip).await;
    let (st, r) = call(t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": options}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(t, bid).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    (bid, jid, job)
}

fn rows_of(job: &Value) -> Vec<Value> {
    job["review"].as_array().unwrap().iter().map(|r| {
        let mut r = r.clone();
        r["include"] = r["tick"].clone();
        r["action"] = r["decision"]["action"].clone();
        r["target_id"] = r["decision"]["target_id"].clone();
        r
    }).collect()
}

/// Import an archive into `t` with the defaults and apply every ticked row.
async fn import_all(t: &common::TestApp, name: &str, zip: Vec<u8>, options: Value) -> Value {
    let (_, jid, job) = review_with(t, name, zip, options).await;
    let (st, a) = call(t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    a
}

fn norm_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn as_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        o => o.to_string().trim_matches('"').to_string(),
    }
}

/// Everything about a world's entities that must survive an export and an import, by name.
fn snapshot(c: &rusqlite::Connection) -> std::collections::BTreeMap<String, Value> {
    let mut out = std::collections::BTreeMap::new();
    let mut st = c.prepare("SELECT id, kind, COALESCE(subtype,''), name, COALESCE(folder,''), COALESCE(tags,''), COALESCE(aliases,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(image_url,''), COALESCE(media_images_json,''), COALESCE(custom_fields_json,''), visible_to_players FROM entities ORDER BY name").unwrap();
    let rows: Vec<(i64, Vec<String>, i64)> = st.query_map([], |r| {
        let mut f: Vec<String> = vec![];
        for i in 1..12 {
            f.push(r.get::<_, String>(i)?);
        }
        Ok((r.get(0)?, f, r.get::<_, i64>(12)?))
    }).unwrap().flatten().collect();
    for (id, f, visible) in rows {
        // the importer's own provenance (the `imported` tag and a note saying where it came from) is not part of the export
        let list = |s: &str| -> Vec<String> { let mut v: Vec<String> = s.split(',').map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty() && x != "imported").collect(); v.sort(); v };
        let aliases: Vec<String> = { let mut v: Vec<String> = f[5].split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(); v.sort(); v };
        let kept = serde_json::from_str::<Value>(&f[9]).ok().and_then(|v| v.as_array().map(|a| a.len())).unwrap_or(0);
        let cf: Value = serde_json::from_str(&f[10]).unwrap_or(json!({}));
        let cf: std::collections::BTreeMap<String, String> = cf.as_object().cloned().unwrap_or_default().iter().map(|(k, v)| (k.clone(), as_text(v))).collect();
        let mut notes: Vec<String> = c.prepare("SELECT content FROM entity_notes WHERE entity_id=?1").unwrap().query_map([id], |r| r.get::<_, String>(0)).unwrap().flatten().filter(|n| !n.starts_with("Imported from the archive")).collect();
        notes.sort();
        let mut rels: Vec<String> = c.prepare("SELECT t.name, r.relation FROM entity_relations r JOIN entities t ON t.id=r.target_id WHERE r.source_id=?1").unwrap().query_map([id], |r| Ok(format!("{}|{}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap().flatten().collect();
        rels.sort();
        let clips: i64 = c.query_row("SELECT (SELECT COUNT(*) FROM audio_clips WHERE entity_id=?1) + (SELECT COUNT(*) FROM video_clips WHERE entity_id=?1)", [id], |r| r.get(0)).unwrap();
        out.insert(f[2].clone(), json!({
            "kind": f[0], "subtype": f[1], "folder": f[3], "tags": list(&f[4]), "aliases": aliases,
            "summary": f[6], "body": norm_ws(&f[7]), "pictures": (!f[8].is_empty()) as usize + kept, "fields": cf, "notes": notes, "relations": rels, "clips": clips, "visible": visible,
        }));
    }
    out
}

// ── EX-03: the vault layout ─────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_vault_has_frontmatter_links_and_attachments() {
    let t = common::start("ex03-vault.db").await;
    seed_rich(&t);
    let (_, files) = export(&t, json!({"layout": "vault", "include": {"pictures": true, "notes": true}})).await;
    let names: Vec<&String> = files.keys().collect();
    assert!(files.contains_key("README.md") && files.contains_key("manifest.json"), "{names:?}");
    let mira = text_of(&files, "Characters _ NPCs/Cast/Мира.md");
    let (fm, body) = nd_gateway::knowledge::parse_frontmatter_pub(&mira);
    let get = |k: &str| fm.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
    assert!(get("nd_id").unwrap().starts_with("nd:") && get("nd_id").unwrap().ends_with(":901"), "{mira}");
    assert_eq!((get("title").as_deref(), get("kind").as_deref(), get("subtype").as_deref(), get("folder").as_deref()), (Some("Мира"), Some("character"), Some("captain"), Some("Cast")));
    assert_eq!(get("visible_to_players").as_deref(), Some("true"), "a GM copy says so");
    assert!(mira.contains("aliases:\n  - \"Cap\"\n  - \"Gull-Mother\"\n"), "{mira}");
    assert!(mira.contains("works_for:\n  - \"[[Pier 9]]\"\n"), "a relation is a link under its own name:\n{mira}");
    assert!(get("image").unwrap().starts_with("attachments/901-"), "the portrait: {mira}");
    assert!(body.contains("She trusts [[Pier 9]]") && body.contains("![[attachments/901-2.png]]"), "the other picture is an embed:\n{body}");
    assert!(body.contains("## Notes\n\nGM note: owes the harbor master.") && body.contains("Public note"), "{body}");
    assert!(files.keys().any(|k| k == "attachments/901-1.png") && files.contains_key("attachments/901-2.png"));
    assert_eq!(files["attachments/901-1.png"], png(10), "the picture bytes are the uploaded file");
    // the wolf keeps its fields, the template, and no portrait line
    let wolf = text_of(&files, "Creatures/Bestiary/Dire wolf.md");
    assert!(wolf.contains("template_slug: \"sheet-rt\"") && wolf.contains("fields:\n  hp: \"37\"\n  habitat: \"Forest\"\n") && !wolf.contains("image:"), "{wolf}");
    // a wiki link by the note's stem
    assert!(files.keys().any(|k| k == "Locations/Places/Pier 9.md"));
    // pictures can be left out
    let (_, plain) = export(&t, json!({"layout": "vault", "include": {"pictures": false, "notes": false}})).await;
    assert!(!plain.keys().any(|k| k.starts_with("attachments/")));
    assert!(!text_of(&plain, "Characters _ NPCs/Cast/Мира.md").contains("## Notes"));
}

#[tokio::test]
async fn names_that_collide_get_the_kind_then_the_id() {
    let t = common::start("ex03-collide.db").await;
    let c = db(&t);
    insert_entity(&c, 1, "character", "Mira", "", "", 1, "a");
    insert_entity(&c, 2, "location", "Mira", "", "", 1, "b");
    insert_entity(&c, 3, "location", "Mira", "", "", 1, "c");
    insert_entity(&c, 4, "note", "AUX", "", "", 1, "x/y: z? \"q\"");
    let (_, files) = export(&t, json!({"layout": "vault"})).await;
    let mut notes: Vec<&String> = files.keys().filter(|k| k.ends_with(".md") && *k != "README.md").collect();
    notes.sort();
    assert_eq!(notes.len(), 4, "{notes:?}");
    let stems: Vec<String> = notes.iter().map(|k| k.rsplit('/').next().unwrap().to_string()).collect();
    assert!(stems.contains(&"Mira.md".to_string()) && stems.contains(&"Mira (location).md".to_string()) && stems.contains(&"Mira (3).md".to_string()), "{stems:?}");
}

#[tokio::test]
async fn the_vault_round_trips_through_the_archive_importer() {
    let a = common::start("ex03-round-a.db").await;
    seed_rich(&a);
    let (_, files) = export(&a, json!({"layout": "vault"})).await;
    let zip_bytes = rezip(&files);
    let b = common::start("ex03-round-b.db").await;
    db(&b).execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (91, 1, 'Stat sheet', 'sheet-rt', 'creature', ?1, 0)", [SHEET_FIELDS]).unwrap();
    let applied = import_all(&b, "gull-vault.zip", zip_bytes.clone(), json!({"default_kind": "note"})).await;
    assert_eq!(applied["created"].as_array().unwrap().len(), 3, "{applied}");
    let (sa, sb) = (snapshot(&db(&a)), snapshot(&db(&b)));
    for name in ["Мира", "Pier 9", "Dire wolf"] {
        let (x, y) = (&sa[name], &sb[name]);
        for k in ["kind", "subtype", "folder", "tags", "aliases", "summary", "body", "fields", "pictures", "relations", "notes"] {
            assert_eq!(x[k], y[k], "{name}: {k}\nA {x}\nB {y}");
        }
    }
    assert_eq!(sb["Мира"]["relations"], json!(["Pier 9|works_for"]), "the relation keeps its label");
    assert_eq!(sb["Мира"]["pictures"], 2);
    // everything imported is GM-only (OD-13), whatever the export said
    assert!(sb.values().all(|e| e["visible"] == 0));
    // and a second import of the same vault changes nothing
    let again = import_all(&b, "gull-vault.zip", zip_bytes, json!({"default_kind": "note"})).await;
    assert_eq!((again["created"].as_array().unwrap().len(), again["merged"].as_array().unwrap().len()), (0, 0), "{again}");
    assert_eq!(snapshot(&db(&b)), sb);
}

// ── EX-04: the bundle layout ──────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_bundle_has_every_field_and_its_pictures_clips_notes_and_relations() {
    let t = common::start("ex04-shape.db").await;
    seed_rich(&t);
    let (_, files) = export(&t, json!({"layout": "bundle", "include": {"clips": true, "transcripts": true}})).await;
    assert!(files.contains_key("manifest.json") && files.contains_key("templates/sheet-rt.json") && files.contains_key("entities/901.json"), "{:?}", files.keys().collect::<Vec<_>>());
    let m: Value = serde_json::from_slice(&files["entities/901.json"]).unwrap();
    assert_eq!((m["name"].as_str(), m["kind"].as_str(), m["subtype"].as_str(), m["folder"].as_str()), (Some("Мира"), Some("character"), Some("captain"), Some("Cast")));
    assert_eq!(m["aliases"], json!(["Cap", "Gull-Mother"]));
    assert_eq!(m["visible_to_players"], true);
    assert_eq!(m["pictures"].as_array().unwrap().len(), 2);
    assert_eq!((m["pictures"][0]["portrait"].clone(), m["pictures"][0]["file"].clone()), (json!(true), json!("attachments/901-1.png")));
    assert_eq!(m["pictures"][1]["visible"], false);
    assert_eq!(m["clips"][0]["transcript"], "GM transcript text", "a GM copy carries the transcript when asked");
    assert_eq!(m["notes"].as_array().unwrap().len(), 2);
    assert_eq!(m["relations"], json!([{"to": "Pier 9", "to_id": 902, "type": "works_for"}]));
    let wolf: Value = serde_json::from_slice(&files["entities/903.json"]).unwrap();
    assert_eq!((wolf["template_slug"].clone(), wolf["custom_fields_json"].clone()), (json!("sheet-rt"), json!({"hp": 37, "habitat": "Forest"})));
    let tpl: Value = serde_json::from_slice(&files["templates/sheet-rt.json"]).unwrap();
    assert_eq!(tpl["fields"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn the_bundle_round_trips_into_an_empty_world() {
    let a = common::start("ex04-round-a.db").await;
    seed_rich(&a);
    let (_, files) = export(&a, json!({"layout": "bundle", "include": {"clips": true}})).await;
    let zip_bytes = rezip(&files);
    let b = common::start("ex04-round-b.db").await;
    db(&b).execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (91, 1, 'Stat sheet', 'sheet-rt', 'creature', ?1, 0)", [SHEET_FIELDS]).unwrap();
    // the GM ticks "keep the visibility saved in the export" (OD-13), which a bundle may offer
    let applied = import_all(&b, "gull-bundle.zip", zip_bytes.clone(), json!({"default_kind": "note", "keep_visibility": true})).await;
    assert_eq!(applied["created"].as_array().unwrap().len(), 3, "{applied}");
    let (sa, sb) = (snapshot(&db(&a)), snapshot(&db(&b)));
    for name in ["Мира", "Pier 9", "Dire wolf"] {
        assert_eq!(sa[name], sb[name], "{name}\nA {}\nB {}", sa[name], sb[name]);
    }
    assert_eq!((sb["Мира"]["pictures"].clone(), sb["Мира"]["clips"].clone(), sb["Мира"]["notes"].as_array().unwrap().len()), (json!(2), json!(1), 2));
    assert_eq!(sb["Dire wolf"]["fields"], json!({"hp": "37", "habitat": "Forest"}));
    assert_eq!(sb["Мира"]["relations"], json!(["Pier 9|works_for"]));
    // by default everything imported is GM-only, whatever the bundle said
    let c = common::start("ex04-round-c.db").await;
    import_all(&c, "gull-bundle.zip", zip_bytes, json!({"default_kind": "note"})).await;
    assert!(snapshot(&db(&c)).values().all(|e| e["visible"] == 0));
}

#[tokio::test]
async fn a_second_import_of_the_same_bundle_changes_nothing() {
    let a = common::start("ex04-twice-a.db").await;
    seed_rich(&a);
    let (_, files) = export(&a, json!({"layout": "bundle"})).await;
    let zip_bytes = rezip(&files);
    let b = common::start("ex04-twice-b.db").await;
    import_all(&b, "gull-bundle.zip", zip_bytes.clone(), json!({"default_kind": "note"})).await;
    let before = snapshot(&db(&b));
    let (bid, jid, job) = review_with(&b, "gull-bundle.zip", zip_bytes.clone(), json!({"default_kind": "note"})).await;
    assert_eq!(job["meta"]["reimport"]["unchanged"], 3, "{}", job["meta"]);
    let (_, a2) = call(&b, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!((a2["created"].as_array().unwrap().len(), a2["merged"].as_array().unwrap().len()), (0, 0), "{a2}");
    assert_eq!(snapshot(&db(&b)), before);
    call(&b, "POST", &format!("/api/archive-import/batches/{bid}/discard"), None).await;
    // the same world exported again later (a new zip, the same ids) is recognised too, and an edit shows as changed
    db(&a).execute("UPDATE entities SET body = body || ' Edited.' WHERE id = 902", []).unwrap();
    let (_, files2) = export(&a, json!({"layout": "bundle"})).await;
    let (_, _, job2) = review_with(&b, "gull-bundle-2.zip", rezip(&files2), json!({"default_kind": "note"})).await;
    let states: std::collections::BTreeMap<String, String> = job2["review"].as_array().unwrap().iter().map(|r| (r["name"].as_str().unwrap().to_string(), r["reimport"]["state"].as_str().unwrap_or("").to_string())).collect();
    assert_eq!((states["Мира"].as_str(), states["Pier 9"].as_str(), states["Dire wolf"].as_str()), ("unchanged", "changed", "unchanged"), "{states:?}");
}

// ── private data never reaches a player copy, in any layout ─────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_player_copy_has_no_gm_only_data_in_any_layout() {
    let t = common::start("ex-leak.db").await;
    let c = db(&t);
    seed_audience(&c);
    let up = t.dir.path().join("uploads");
    std::fs::create_dir_all(up.join("audio")).unwrap();
    for (f, shade) in [("portrait.png", 11u8), ("shown.png", 22), ("hidden.png", 233)] {
        std::fs::write(up.join(f), png(shade)).unwrap();
    }
    std::fs::write(up.join("a.mp3"), b"ID3shown-clip-bytes").unwrap();
    std::fs::write(up.join("b.mp3"), b"ID3HIDDEN-CLIP-BYTES").unwrap();
    std::fs::write(up.join("c.png"), png(77)).unwrap();
    c.execute("UPDATE audio_clips SET file_url = '/uploads/a.mp3', transcript = 'GM TRANSCRIPT' WHERE name = 'Shown clip'", []).unwrap();
    c.execute("UPDATE audio_clips SET file_url = '/uploads/b.mp3', transcript = 'HIDDEN TRANSCRIPT' WHERE name = 'Hidden clip'", []).unwrap();
    c.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 701, 702, 'secret_ally')", []).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, folder, tags, body, visible_to_players, created_at, updated_at) VALUES (703, 1, 'character', 'Pier 9', 'Places', 'campaign-summary', 'A generated summary', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    c.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 701, 703, 'knows')", []).unwrap();
    c.execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (92, 1, 'Sheet', 'sheet-leak', 'character', ?1, 0)", [json!([{"id": "rank", "label": "Rank", "type": "text"}, {"id": "hp", "label": "HP", "type": "number"}]).to_string()]).unwrap();
    c.execute("UPDATE entities SET template_id = 92, custom_fields_json = ?1 WHERE id = 701", [json!({"rank": "Captain [gmonly]TRAITOR[/gmonly]", "hp": 7}).to_string()]).unwrap();
    let secrets = ["secret", "for-nine", "hidden note text", "Hidden one", "TRANSCRIPT", "TRAITOR", "Hidden clip", "HIDDEN-CLIP", "slip", "secret_ally", "sum secret", "Generated summary", "campaign-summary"];
    for layout in ["vault", "bundle", "tables"] {
        let (made, files) = export(&t, json!({"layout": layout, "audience": "players", "include": {"pictures": true, "clips": true, "notes": true, "summary": true, "transcripts": true}})).await;
        let hidden_png = png(233);
        let mut seen_shown = false;
        for (name, data) in &files {
            if data.windows(hidden_png.len()).any(|w| w == hidden_png.as_slice()) {
                panic!("{layout}: the hidden picture is in {name}");
            }
            if data == &png(22) {
                seen_shown = true;
            }
            let text = String::from_utf8_lossy(data);
            for s in secrets {
                assert!(!text.contains(s), "{layout}: {s:?} is in {name}:\n{}", text.chars().take(600).collect::<String>());
            }
            assert!(!text.contains("visible_to_players") || name.ends_with(".png"), "{layout}: a player copy has no visibility flag ({name})");
        }
        assert!(seen_shown || layout == "tables", "{layout}: the visible picture should be in the copy");
        // what players may see is there
        let all: String = files.values().map(|d| String::from_utf8_lossy(d).to_string()).collect::<Vec<_>>().join("\n");
        assert!(all.contains("Open.") && all.contains("Done.") && all.contains("Mira"), "{layout}");
        if layout != "tables" {
            assert!(all.contains("player note"), "{layout}: the visible note");
        }
        let m: Value = serde_json::from_slice(&files["manifest.json"]).unwrap();
        assert_eq!((m["audience"].as_str(), m["counts"]["entities"].as_i64(), m["counts"]["left_out"].as_i64()), (Some("players"), Some(1), Some(0)), "{layout}: {m}");
        assert_eq!(m["left_out"], json!([]), "a player copy does not say what was left out");
        // the GM was told in the answer to the request
        assert!(made["estimate"]["counts"]["left_out"].as_i64().unwrap() >= 2, "{}", made["estimate"]);
    }
    // the GM copy of the same data does carry it (so the test above can fail)
    let (_, gm) = export(&t, json!({"layout": "vault", "include": {"clips": true, "transcripts": true}})).await;
    let all: String = gm.values().map(|d| String::from_utf8_lossy(d).to_string()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("secret") && all.contains("hidden note text") && all.contains("Hidden one") && all.contains("TRAITOR"));
}

// ── EX-05: tables ───────────────────────────────────────────────────────────────────────────────────────────────────────

fn seed_bestiary(c: &rusqlite::Connection) {
    c.execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (91, 1, 'Stat sheet', 'sheet-rt', 'creature', ?1, 0)", [SHEET_FIELDS]).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, subtype, name, folder, tags, aliases, summary, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (951, 1, 'creature', 'beast', 'Dire wolf', 'Bestiary/Wild', 'beast, forest', 'Grey, Howler', 'Grey and hungry', 'Hunts in packs.', 1, 91, ?1, '2026-12-01 10:00:00', '2026-12-02 11:00:00')", [json!({"hp": 37, "habitat": "Forest, north"}).to_string()]).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, folder, tags, summary, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (952, 1, 'creature', 'Cave bear', 'Bestiary', 'beast', '=SUM(1,2) is not a formula', '- claws\n- bite\n\n+ a second list', 0, 91, ?1, '2026-12-01 10:00:00', '2026-12-02 11:00:00')", [json!({"hp": 60, "habitat": "Mountain \"Grey\" caves"}).to_string()]).unwrap();
    c.execute("INSERT INTO entities (id, world_id, kind, name, folder, tags, summary, body, visible_to_players, created_at, updated_at) VALUES (953, 1, 'character', 'Мира', 'Cast', 'crew', 'Captain', 'Captain of the Gull.', 1, '2026-12-01 10:00:00', '2026-12-02 11:00:00')", []).unwrap();
}

#[tokio::test]
async fn a_bestiary_exports_with_stat_columns_and_reimports() {
    let a = common::start("ex05-a.db").await;
    seed_bestiary(&db(&a));
    let (_, files) = export(&a, json!({"layout": "tables"})).await;
    assert!(files.contains_key("creature.csv") && files.contains_key("character.csv") && files.contains_key("README.md") && files.contains_key("manifest.json"), "{:?}", files.keys().collect::<Vec<_>>());
    let csv = text_of(&files, "creature.csv");
    assert!(csv.starts_with('\u{feff}'), "a byte-order mark so Excel opens Cyrillic");
    let head = csv.trim_start_matches('\u{feff}').lines().next().unwrap();
    assert_eq!(head, "id,name,kind,subtype,folder,tags,aliases,summary,body,visible_to_players,HP,Habitat", "the stat columns are the template's labels");
    assert!(csv.contains("'=SUM(1,2) is not a formula") && csv.contains("\"'- claws"), "a cell a spreadsheet would run is guarded:\n{csv}");
    assert!(!text_of(&files, "character.csv").contains("HP"), "a kind without that template has no stat columns");
    assert!(text_of(&files, "README.md").contains("GM copy"));
    // import it into an empty world with the same template, in CSV and in TSV
    for (tsv, name) in [(false, "bestiary-csv.zip"), (true, "bestiary-tsv.zip")] {
        let (_, f) = export(&a, json!({"layout": "tables", "include": {"tsv": tsv}})).await;
        assert_eq!(f.contains_key("creature.tsv"), tsv);
        let b = common::start(if tsv { "ex05-b-tsv.db" } else { "ex05-b-csv.db" }).await;
        db(&b).execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json, is_builtin) VALUES (91, 1, 'Stat sheet', 'sheet-rt', 'creature', ?1, 0)", [SHEET_FIELDS]).unwrap();
        let applied = import_all(&b, name, rezip(&f), json!({"default_kind": "note"})).await;
        assert_eq!(applied["created"].as_array().unwrap().len(), 3, "{applied}");
        let (sa, sb) = (snapshot(&db(&a)), snapshot(&db(&b)));
        for n in ["Dire wolf", "Cave bear", "Мира"] {
            for k in ["kind", "subtype", "folder", "tags", "aliases", "summary", "body", "fields"] {
                assert_eq!(sa[n][k], sb[n][k], "{name} {n}: {k}\nA {}\nB {}", sa[n], sb[n]);
            }
        }
        assert_eq!(sb["Cave bear"]["fields"], json!({"hp": "60", "habitat": "Mountain \"Grey\" caves"}));
        assert_eq!(sb["Cave bear"]["summary"], "=SUM(1,2) is not a formula", "the guard is taken off again");
        // a second import of the same tables finds the rows again
        let again = import_all(&b, name, rezip(&f), json!({"default_kind": "note"})).await;
        assert_eq!((again["created"].as_array().unwrap().len(), again["merged"].as_array().unwrap().len()), (0, 0), "{again}");
    }
    // a player copy has no visibility column and no hidden row
    let (_, p) = export(&a, json!({"layout": "tables", "audience": "players"})).await;
    let pc = text_of(&p, "creature.csv");
    assert!(!pc.contains("visible_to_players") && !pc.contains("Cave bear"), "{pc}");
}

#[tokio::test]
async fn the_export_page_renders_the_card_for_the_gm() {
    let t = common::start("ex06-page.db").await;
    let (st, body) = get_bytes(&t, "/export", &t.gm).await;
    assert_eq!(st, 200);
    let html = String::from_utf8_lossy(&body).to_string();
    let card = html.find("id=\"archive-export-card\"").expect("the card is on the page");
    // it comes first among the export options, before the World Book
    assert!(html.find("export-option\" id=\"archive-export-card\"").unwrap() < html.find("📖 World Book").unwrap());
    assert!(card < html.find("📖 World Book").unwrap());
    for needle in ["Export entities as an archive", "name=\"audience\" value=\"gm\" checked", "name=\"layout\" value=\"vault\" checked", "id=\"ax-warning\"", "archive-export-core.js", "archive-export.js"] {
        assert!(html.contains(needle), "missing {needle}");
    }
    // the World Book no longer claims to be safe for players
    assert!(html.contains("GM-only text and hidden entities, so keep it to yourself"));
    // the entity list pages have the action that opens the card with the picked ids
    let (st, list) = get_bytes(&t, "/kind/npc", &t.gm).await;
    assert_eq!(st, 200);
    assert!(String::from_utf8_lossy(&list).contains("bulk-export-btn"));
}

// ── EX-09: an nd-world export is recognised in the inventory ───────────────────────────────────────────────────────────

fn item<'a>(v: &'a Value, path: &str) -> &'a Value {
    v["items"].as_array().unwrap().iter().find(|i| i["path"] == path).unwrap_or_else(|| panic!("no {path} in {}", v["items"]))
}

#[tokio::test]
async fn an_nd_export_is_recognised_and_preselected() {
    let a = common::start("ex09-a.db").await;
    seed_rich(&a);
    let mut seen = 0;
    for layout in ["vault", "bundle", "tables"] {
        let (_, files) = export(&a, json!({"layout": layout, "include": {"clips": true}})).await;
        let bid = upload_zip(&a, &format!("gull-{layout}.zip"), rezip(&files)).await;
        // right after listing, before Start: the banner and the choices are there
        let (_, v) = call(&a, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
        assert_eq!(v["batch"]["status"], "listed", "{layout}");
        let banner = v["batch"]["nd_export"]["text"].as_str().unwrap_or_else(|| panic!("{layout}: no banner in {}", v["batch"]));
        assert!(banner.starts_with("nd-world export from ") && banner.contains("(GM copy)"), "{banner}");
        assert_eq!(v["batch"]["nd_export"]["audience"], "gm");
        for it in v["items"].as_array().unwrap() {
            let path = it["path"].as_str().unwrap();
            let (class, eff) = (it["class"].as_str().unwrap(), it["effective"].as_str().unwrap());
            if path == "manifest.json" || path == "README.md" || path.starts_with("templates/") {
                assert_eq!((class, eff), ("ignored", "skip"), "{layout}: {path}");
            } else if path.ends_with(".md") || path.ends_with(".csv") || path.ends_with(".json") {
                // an entity file is read exactly: never by the AI, even when the AI is set up
                assert_eq!((class, eff), ("ndexport", "structured"), "{layout}: {path}");
                assert_eq!(it["allowed"], json!(["skip", "structured"]), "{layout}: {path}");
                seen += 1;
            } else if path.starts_with("attachments/") {
                assert!(matches!(eff, "picture" | "clip"), "{layout}: {path} {it}");
            }
        }
        call(&a, "POST", &format!("/api/archive-import/batches/{bid}/discard"), None).await;
    }
    assert!(seen >= 5, "entity files of three layouts were seen: {seen}");
    // a player copy says so
    let (_, files) = export(&a, json!({"layout": "vault", "audience": "players"})).await;
    let bid = upload_zip(&a, "gull-players.zip", rezip(&files)).await;
    let (_, v) = call(&a, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert!(v["batch"]["nd_export"]["text"].as_str().unwrap().contains("player copy"), "{}", v["batch"]["nd_export"]);
    // an archive that is not an export has no banner
    let mut plain = std::collections::BTreeMap::new();
    plain.insert("notes/Mira.md".to_string(), b"---\ntype: npc\n---\nA captain.\n".to_vec());
    plain.insert("manifest.json".to_string(), br#"{"app":"something-else"}"#.to_vec());
    call(&a, "POST", &format!("/api/archive-import/batches/{bid}/discard"), None).await;
    let bid = upload_zip(&a, "plain.zip", rezip(&plain)).await;
    let (_, v) = call(&a, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert!(v["batch"]["nd_export"].is_null(), "{}", v["batch"]);
    assert_eq!(item(&v, "notes/Mira.md")["class"], "structured");
}

#[tokio::test]
async fn re_importing_an_unchanged_export_shows_all_unchanged() {
    let a = common::start("ex09-re-a.db").await;
    seed_rich(&a);
    let (_, files) = export(&a, json!({"layout": "vault"})).await;
    let zip_bytes = rezip(&files);
    let b = common::start("ex09-re-b.db").await;
    import_all(&b, "gull-vault.zip", zip_bytes.clone(), json!({"default_kind": "note"})).await;
    let (bid, jid, job) = review_with(&b, "gull-vault.zip", zip_bytes, json!({"default_kind": "note"})).await;
    assert_eq!(job["meta"]["reimport"], json!({"new": 0, "changed": 0, "unchanged": 3}), "{}", job["meta"]);
    assert!(job["review"].as_array().unwrap().iter().all(|r| r["tick"] == false && r["decision"]["action"] == "skip"));
    let _ = jid;
    call(&b, "POST", &format!("/api/archive-import/batches/{bid}/discard"), None).await;
    // one entry edited and one added in the source world; the second world takes the export twice, with each merge mode
    db(&a).execute("UPDATE entities SET body = body || ' Edited.' WHERE id = 902", []).unwrap();
    insert_entity(&db(&a), 950, "npc", "Newcomer", "", "", 1, "A new face.");
    let (_, files2) = export(&a, json!({"layout": "vault"})).await;
    let zip2 = rezip(&files2);
    let (bid, _, job) = review_with(&b, "gull-vault-2.zip", zip2.clone(), json!({"default_kind": "note"})).await;
    assert_eq!(job["meta"]["reimport"], json!({"new": 1, "changed": 1, "unchanged": 2}), "{}", job["meta"]);
    let by_name = |job: &Value, n: &str| job["review"].as_array().unwrap().iter().find(|r| r["name"] == n).unwrap().clone();
    let changed = by_name(&job, "Pier 9");
    assert_eq!((changed["tick"].clone(), changed["decision"]["action"].clone()), (json!(true), json!("merge")), "update changed, add new is the default");
    assert_eq!(by_name(&job, "Newcomer")["reimport"]["state"], "new");
    call(&b, "POST", &format!("/api/archive-import/batches/{bid}/discard"), None).await;
    let (_, _, job) = review_with(&b, "gull-vault-2.zip", zip2, json!({"default_kind": "note", "merge": "new_only"})).await;
    let changed = by_name(&job, "Pier 9");
    assert_eq!((changed["tick"].clone(), changed["decision"]["action"].clone(), changed["reimport"]["state"].clone()), (json!(false), json!("skip"), json!("changed")), "add new only leaves a changed entry alone");
    let newcomer = by_name(&job, "Newcomer");
    assert_eq!(newcomer["tick"], true, "a new entry is still added");
}

// ---- EX-07: the campaign book ----

/// Every text shown in a PDF made by the Workbench writer: the hex glyph strings decoded through each page font's ToUnicode map.
fn pdf_text(bytes: &[u8]) -> String {
    use lopdf::{Document, Object};
    let doc = Document::load_mem(bytes).expect("the book is a readable PDF");
    let mut out = String::new();
    for (_, page) in doc.get_pages() {
        let mut maps: std::collections::HashMap<Vec<u8>, std::collections::HashMap<u16, char>> = Default::default();
        for (name, font) in doc.get_page_fonts(page).unwrap_or_default() {
            let Ok(Object::Reference(r)) = font.get(b"ToUnicode") else { continue };
            let st = doc.get_object(*r).unwrap().as_stream().unwrap();
            let cmap = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
            let cmap = String::from_utf8_lossy(&cmap).to_string();
            let mut m = std::collections::HashMap::new();
            for l in cmap.lines() {
                let t: Vec<&str> = l.split(['<', '>']).filter(|x| !x.trim().is_empty()).collect();
                if t.len() == 2 {
                    if let (Ok(g), Ok(c)) = (u16::from_str_radix(t[0], 16), u32::from_str_radix(t[1], 16)) {
                        if let Some(ch) = char::from_u32(c) {
                            m.insert(g, ch);
                        }
                    }
                }
            }
            maps.insert(name, m);
        }
        let content = String::from_utf8_lossy(&doc.get_page_content(page).unwrap()).to_string();
        let content = content.replace("ET", "ET\n");
        for l in content.lines() {
            let Some(f) = l.split_whitespace().find(|w| w.starts_with("/F")) else { continue };
            let Some(m) = maps.get(f[1..].as_bytes()) else { continue };
            let (Some(a), Some(b)) = (l.find('<'), l.find('>')) else { continue };
            let hex = &l[a + 1..b];
            for i in (0..hex.len() / 4).map(|i| i * 4) {
                if let Ok(g) = u16::from_str_radix(&hex[i..i + 4], 16) {
                    out.push(*m.get(&g).unwrap_or(&'?'));
                }
            }
            out.push(' ');
        }
    }
    out
}

fn seed_book(c: &rusqlite::Connection) {
    seed_audience(c);
    insert_entity(c, 710, "character", "Мира Волкова", "", "", 1, "Капитан порта. Любит чай.");
    insert_entity(c, 711, "place", "Гавань", "", "", 1, "# Подзаголовок\nСтарый порт.");
    c.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 710, 711, 'captain_of')", []).unwrap();
}

#[tokio::test]
async fn a_cyrillic_book_pdf_opens_and_contains_the_names() {
    let t = common::start("ex07-pdf.db").await;
    seed_book(&db(&t));
    let (st, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "book_pdf", "audience": "gm"}))).await;
    assert_eq!(st, 200, "{made}");
    assert!(made["file_name"].as_str().unwrap().ends_with(".pdf"), "{made}");
    let (st, bytes) = get_bytes(&t, made["download_url"].as_str().unwrap(), &t.gm).await;
    assert_eq!(st, 200);
    assert!(bytes.starts_with(b"%PDF"), "a bare PDF, not a zip");
    let text = pdf_text(&bytes);
    for w in ["Мира Волкова", "Гавань", "Капитан порта", "Подзаголовок", "captain of", "Contents"] {
        assert!(text.contains(w), "{w} missing from {text}");
    }
}

#[tokio::test]
async fn a_player_book_has_no_gm_text() {
    let t = common::start("ex07-player.db").await;
    seed_book(&db(&t));
    c_relation_secret(&db(&t));
    for layout in ["book_pdf", "book_docx"] {
        let (st, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": layout, "audience": "players", "include": {"notes": true}}))).await;
        assert_eq!(st, 200, "{made}");
        let (_, bytes) = get_bytes(&t, made["download_url"].as_str().unwrap(), &t.gm).await;
        let text = if layout == "book_pdf" { pdf_text(&bytes) } else { String::from_utf8_lossy(unzip(&bytes).get("word/document.xml").unwrap()).to_string() };
        assert!(text.contains("Mira") && text.contains("Open."), "{layout}: the visible text is there: {text}");
        for secret in ["secret", "for-nine", "hidden note text", "Hidden one", "GM only entity", "slip", "sum secret", "secret_ally", "secret ally", "GM only"] {
            assert!(!text.contains(secret), "{layout} leaks {secret}");
        }
    }
    // the GM copy does carry them
    let (_, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "book_pdf", "audience": "gm", "include": {"notes": true}}))).await;
    let (_, bytes) = get_bytes(&t, made["download_url"].as_str().unwrap(), &t.gm).await;
    let text = pdf_text(&bytes);
    assert!(text.contains("hidden note text") && text.contains("Hidden one"), "{text}");
}

fn c_relation_secret(c: &rusqlite::Connection) {
    c.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 701, 702, 'secret_ally')", []).unwrap();
}

#[tokio::test]
async fn a_docx_book_has_headings() {
    let t = common::start("ex07-docx.db").await;
    seed_book(&db(&t));
    let (st, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "book_docx"}))).await;
    assert_eq!(st, 200, "{made}");
    assert!(made["file_name"].as_str().unwrap().ends_with(".docx"));
    let (_, bytes) = get_bytes(&t, made["download_url"].as_str().unwrap(), &t.gm).await;
    let files = unzip(&bytes);
    let xml = text_of(&files, "word/document.xml");
    assert!(xml.contains("Heading1") && xml.contains("Heading2"), "{xml}");
    assert!(xml.contains("Мира Волкова") && xml.contains("Гавань"));
}

#[tokio::test]
async fn a_book_over_two_thousand_entities_runs_as_a_job() {
    let t = common::start("ex07-big.db").await;
    let c = db(&t);
    for i in 0..(nd_gateway::archive_export::book::BOOK_MAX_ENTITIES as i64 + 1) {
        c.execute("INSERT INTO entities (world_id, kind, name, visible_to_players, created_at, updated_at) VALUES (1, 'note', ?1, 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", [format!("N{i}")]).unwrap();
    }
    // too many for a book made while the request waits: it is made in the background instead of being refused (EX-08)
    let (st, v) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "book_pdf"}))).await;
    assert_eq!((st, &v["job"]), (200, &json!(true)), "{v}");
}

// ---- EX-08: large exports as a job ----

async fn wait_export(t: &common::TestApp, id: i64, want: &str) -> Value {
    for _ in 0..200 {
        let (_, v) = call(t, "GET", &format!("/api/archive-export/{id}"), None).await;
        if v["export"]["status"] == want {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("export {id} never reached {want}");
}

fn tmp_dir(t: &common::TestApp) -> std::path::PathBuf {
    t.dir.path().join("export_tmp")
}

#[tokio::test]
async fn a_big_export_runs_as_a_job_and_is_downloadable() {
    let t = common::start("ex08-job.db").await;
    seed_selection(&db(&t));
    // the "background" choice stands in for the 2,000-entity / 200 MB thresholds (the same code path)
    let (st, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "vault", "background": true}))).await;
    assert_eq!(st, 200, "{made}");
    assert_eq!(made["job"], true, "{made}");
    let id = made["id"].as_i64().unwrap();
    let done = wait_export(&t, id, "done").await;
    assert!(done["export"]["size"].as_i64().unwrap() > 0);
    // not once: as often as wanted while it is kept
    for _ in 0..2 {
        let (st, bytes) = get_bytes(&t, &format!("/api/archive-export/{id}/download"), &t.gm).await;
        assert_eq!(st, 200);
        assert!(unzip(&bytes).contains_key("manifest.json"));
    }
    let (_, list) = call(&t, "GET", "/api/archive-export/recent", None).await;
    let row = &list["exports"][0];
    assert_eq!((row["id"].as_i64(), row["status"].as_str()), (Some(id), Some("done")), "{list}");
    assert!(row["download_url"].as_str().unwrap().ends_with("/download"));
    let kept = done["export"]["expires_at"].as_i64().unwrap() - done["export"]["finished_at"].as_i64().unwrap();
    assert_eq!(kept, 24 * 3600, "kept 24 hours");
    // a player gets nothing of it
    let (st, _) = get_bytes(&t, &format!("/api/archive-export/{id}/download"), "").await;
    assert_eq!(st, 401);
    // a book as a job: a bare PDF
    seed_book(&db(&t));
    let (_, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "book_pdf", "background": true}))).await;
    let id = made["id"].as_i64().unwrap();
    wait_export(&t, id, "done").await;
    let (_, bytes) = get_bytes(&t, &format!("/api/archive-export/{id}/download"), &t.gm).await;
    assert!(bytes.starts_with(b"%PDF"));
}

#[tokio::test]
async fn cancel_deletes_the_partial_file() {
    let t = common::start("ex08-cancel.db").await;
    seed_selection(&db(&t));
    let (_, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "vault", "background": true}))).await;
    wait_export(&t, made["id"].as_i64().unwrap(), "done").await;
    // a job that is mid-flight in an earlier process (no thread owns it here): its row and partial file
    let c = db(&t);
    c.execute("INSERT INTO archive_exports (id, world_id, created_by, status, layout, file_name, created_at) VALUES (900, 1, 1, 'running', 'vault', 'x.zip', 1)", []).unwrap();
    std::fs::create_dir_all(tmp_dir(&t)).unwrap();
    std::fs::write(tmp_dir(&t).join("900.zip"), b"partial").unwrap();
    let (st, v) = call(&t, "POST", "/api/archive-export/900/cancel", Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(!tmp_dir(&t).join("900.zip").exists());
    let (_, v) = call(&t, "GET", "/api/archive-export/900", None).await;
    assert_eq!(v["export"]["status"], "cancelled");
    // a finished export cannot be cancelled
    let (st, _) = call(&t, "POST", &format!("/api/archive-export/{}/cancel", made["id"]), Some(json!({}))).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn an_expired_export_is_gone_and_410() {
    let t = common::start("ex08-expired.db").await;
    seed_selection(&db(&t));
    let (_, made) = call(&t, "POST", "/api/archive-export", Some(json!({"layout": "tables", "background": true}))).await;
    let id = made["id"].as_i64().unwrap();
    wait_export(&t, id, "done").await;
    assert!(tmp_dir(&t).join(format!("{id}.zip")).exists());
    db(&t).execute("UPDATE archive_exports SET expires_at = 5 WHERE id = ?1", [id]).unwrap();
    let (st, _) = get_bytes(&t, &format!("/api/archive-export/{id}/download"), &t.gm).await;
    assert_eq!(st, 410);
    assert!(!tmp_dir(&t).join(format!("{id}.zip")).exists(), "the file is deleted");
    let (st, _) = get_bytes(&t, &format!("/api/archive-export/{id}/download"), &t.gm).await;
    assert_eq!(st, 410, "still gone after the purge marked it");
    let (_, list) = call(&t, "GET", "/api/archive-export/recent", None).await;
    assert_eq!(list["exports"][0]["status"], "expired");
    assert!(list["exports"][0]["download_url"].is_null());
}

#[tokio::test]
async fn the_restart_sweep_cleans_up() {
    let t = common::start("ex08-sweep.db").await;
    let c = db(&t);
    nd_gateway::archive_export::ensure_tables(&c);
    c.execute("INSERT INTO archive_exports (id, world_id, created_by, status, layout, file_name, created_at) VALUES (910, 1, 1, 'running', 'vault', 'x.zip', 1)", []).unwrap();
    c.execute("INSERT INTO archive_exports (id, world_id, created_by, status, layout, file_name, created_at, expires_at) VALUES (911, 1, 1, 'done', 'vault', 'y.zip', 1, 5)", []).unwrap();
    c.execute("INSERT INTO archive_exports (id, world_id, created_by, status, layout, file_name, created_at, expires_at) VALUES (912, 1, 1, 'done', 'vault', 'z.zip', 1, 99999999999)", []).unwrap();
    let d = tmp_dir(&t);
    std::fs::create_dir_all(&d).unwrap();
    for f in ["910.zip", "911.zip", "912.zip", "999.zip", "junk.txt"] {
        std::fs::write(d.join(f), b"data").unwrap();
    }
    nd_gateway::archive_export::job::sweep(&t.cfg, &c);
    let status = |id: i64| -> (String, String) { c.query_row("SELECT status, error FROM archive_exports WHERE id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap() };
    assert_eq!(status(910), ("error".to_string(), "interrupted by a restart".to_string()));
    assert_eq!(status(911).0, "expired");
    assert_eq!(status(912).0, "done");
    assert!(!d.join("910.zip").exists() && !d.join("911.zip").exists() && !d.join("999.zip").exists() && !d.join("junk.txt").exists());
    assert!(d.join("912.zip").exists(), "a finished export that is still kept stays");
}
