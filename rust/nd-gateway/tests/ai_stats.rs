//! What an AI stats run assembles to read: the entity with its notes, links and stat block, the world's own
//! rules sections, its examples of the same kind, inside a window budget (plan D8).
mod common;

fn db_of(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

#[tokio::test]
async fn gather_reads_notes_relations_fields_and_the_media_cache() {
    let t = common::start("ctx_gather.db").await;
    let up = t.dir.path().join("uploads");
    std::fs::create_dir_all(&up).unwrap();
    let file = up.join("widow.png");
    std::fs::write(&file, b"a picture of a spider, not really a png").unwrap();
    let md = std::fs::metadata(&file).unwrap();
    let size = md.len() as i64;
    let mtime = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;

    let db = db_of(&t);
    db.execute("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Stat Block T', 'sb-t', '[{\"id\":\"health\",\"label\":\"Health / HP\",\"type\":\"number\",\"section\":\"Stat Block\"}]')", []).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='sb-t'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, image_url, template_id, custom_fields_json, created_at, updated_at) VALUES (501, 1, 'creature', 'Cistern Widow', 'A big spider', 'It waits under the pier.\n\n## Stats\n* **Health**: 18\n', 'spider, water', 1, '/uploads/widow.png', ?1, '{\"health\":\"18\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![tpl]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (502, 1, 'character', 'Harbor Master', 'Runs the pier', 'Quiet man.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entity_links (source_id, target_id) VALUES (501, 502)", []).unwrap();
    db.execute("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (501, 'Its nest is under the third pier. Weak to salt.', 0, 0, '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO ai_media_reads (world_id, url, kind, size, mtime, text, model, created_at) VALUES (1, '/uploads/widow.png', 'image', ?1, ?2, 'A pale spider on wet stone.', 'vision-model', 1)", rusqlite::params![size, mtime]).unwrap();
    db.execute("UPDATE worlds SET rules_md = ?1 WHERE id=1", rusqlite::params!["## Weather\nRain most days.\n\n## Monsters\nHealth = 5 per tier. Armor 2 for a large beast.\n"]).unwrap();
    drop(db);

    let db = db_of(&t);
    let ctx = nd_gateway::ai_stats::context::gather(&db, 1, 501, &Default::default()).expect("gather");
    assert!(ctx.entity_block.contains("Cistern Widow"), "{}", ctx.entity_block);
    assert!(ctx.entity_block.contains("Its nest is under the third pier"), "the GM notes come along: {}", ctx.entity_block);
    assert!(ctx.entity_block.contains("Harbor Master"), "the connections come along");
    assert!(ctx.entity_block.contains("CURRENT STATS") && ctx.entity_block.contains("Health / HP: 18"), "the old block is marked as the thing to replace:\n{}", ctx.entity_block);
    assert!(!ctx.entity_block.contains("It waits under the pier.\n\n## Stats"), "the body's own stats section is not shown twice");
    assert!(ctx.entity_block.contains("It waits under the pier."), "and the prose around it stays");
    assert!(ctx.media.iter().any(|m| m.text.contains("pale spider")), "a media read of its picture is reused: {:?}", ctx.media);
    assert!(ctx.rules.iter().any(|r| r.text.contains("Health = 5 per tier")), "{:?}", ctx.rules.iter().map(|r| (&r.id, &r.title)).collect::<Vec<_>>());
    assert!(ctx.rules.iter().all(|r| !r.text.contains("Rain most days")), "the weather section is not about stats");
    assert!(ctx.target_text.contains("health — Health / HP"), "{}", ctx.target_text);
    assert!(nd_gateway::ai_stats::context::gather(&db, 1, 999999, &Default::default()).is_err(), "an entity of another world is not gathered");
}

#[tokio::test]
async fn empty_world_rules_fall_back_to_the_core_rules() {
    let t = common::start("ctx_core.db").await;
    let db = db_of(&t);
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (511, 1, 'creature', 'Mud Lurker', 'It waits.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("UPDATE worlds SET rules_md='' WHERE id=1", []).unwrap();
    drop(db);
    let db = db_of(&t);
    let ctx = nd_gateway::ai_stats::context::gather(&db, 1, 511, &Default::default()).expect("gather");
    let all: String = ctx.rules.iter().map(|r| format!("{} {}", r.title, r.text)).collect();
    assert!(all.contains("Health"), "the bundled core rules stand in for an empty world: {all}");
}

#[tokio::test]
async fn examples_are_same_kind_with_stats_only() {
    let t = common::start("ctx_examples.db").await;
    let db = db_of(&t);
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (521, 1, 'creature', 'Pier Lurker', 'A skinny thing', 'Waits.\n\n## Stats\n* **Health**: 9\n* **Armor**: 1\n', 'spider', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (522, 1, 'creature', 'No Numbers', 'prose only', 'Nothing structured here at all.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (523, 1, 'item', 'Coin', '## Stats\n* **Cost**: 1\n', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (524, 1, 'creature', 'The Target', 'No stats of its own.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    drop(db);
    let db = db_of(&t);
    let ctx = nd_gateway::ai_stats::context::gather(&db, 1, 524, &Default::default()).expect("gather");
    let names: Vec<&str> = ctx.examples.iter().map(|e| e.title.as_str()).collect();
    assert_eq!(names, vec!["Pier Lurker"], "only this kind, only with stats, never itself: {names:?}");
    assert!(ctx.examples[0].text.contains("Health**: 9"));
    assert_eq!(ctx.examples[0].url, "/entity/521");
}

#[tokio::test]
async fn the_budget_respects_a_small_window() {
    let t = common::start("ctx_budget.db").await;
    let db = db_of(&t);
    let filler = "Long tail of lore that goes on about the harbour, its crews and its debts. ".repeat(300);
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (531, 1, 'creature', 'Tiny Window', ?1, 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![format!("A creature. {filler}\n\n## Stats\n* **Health**: 4\n")]).unwrap();
    db.execute("UPDATE worlds SET rules_md=?1", rusqlite::params![format!("## Monsters\nHealth = 5 per tier. {}\n", "More words about tiers and damage. ".repeat(300))]).unwrap();
    drop(db);
    let db = db_of(&t);
    let opts = nd_gateway::ai_stats::context::Opts { window: 8192, ..Default::default() };
    let ctx = nd_gateway::ai_stats::context::gather(&db, 1, 531, &opts).expect("gather");
    let total = nd_gateway::long_io::est(&ctx.entity_block)
        + ctx.rules.iter().map(|r| nd_gateway::long_io::est(&r.text)).sum::<i64>()
        + ctx.examples.iter().map(|r| nd_gateway::long_io::est(&r.text)).sum::<i64>()
        + ctx.data.iter().map(|r| nd_gateway::long_io::est(&r.text)).sum::<i64>();
    assert!(total <= 8192, "what was gathered fits the window it was given ({total})");
    assert!(!ctx.entity_block.is_empty() && !ctx.rules.is_empty(), "and it still says something ({} rules)", ctx.rules.len());
}
