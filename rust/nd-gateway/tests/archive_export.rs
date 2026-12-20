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
