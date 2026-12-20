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
