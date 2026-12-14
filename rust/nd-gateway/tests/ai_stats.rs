//! What an AI stats run assembles to read: the entity with its notes, links and stat block, the world's own
//! rules sections, its examples of the same kind, inside a window budget (plan D8).
mod common;
use serde_json::{json, Value};

async fn call(t: &common::TestApp, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, cookie, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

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

// ── AQ-17: the run ─────────────────────────────────────────────────────────────

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<String>>>,
}

/// A Studio that answers chat calls with a stored JSON reply, one per request.
fn json_studio(answers: Vec<&str>) -> (Studio, axum::Router) {
    let s = Studio { seen: Default::default(), answers: Arc::new(Mutex::new(answers.into_iter().map(str::to_string).collect())) };
    let router = {
        let s = s.clone();
        axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
            let s = s.clone();
            async move {
                let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
                if !req.uri().path().ends_with("/chat/completions") {
                    return reply(404, json!({"data": []}));
                }
                let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let answer = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| "{\"label\":\"No more answers\"}".into());
                s.seen.lock().unwrap().push(v);
                reply(200, json!({"choices": [{"message": {"content": answer}}]}))
            }
        }))
    };
    (s, router)
}

/// The world a stats run reads: a creature with a note, a relation, a stat block template, rules and an example.
async fn world(db_name: &str, answers: Vec<&str>) -> (common::TestApp, Studio) {
    let (s, router) = json_studio(answers);
    let url = common::mock_studio(router).await;
    let t = common::start(db_name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Stat Block W', 'sb-w', '[{\"id\":\"health\",\"label\":\"Health / HP\",\"type\":\"number\",\"section\":\"Stat Block\"},{\"id\":\"armor\",\"label\":\"Armor\",\"type\":\"number\",\"section\":\"Stat Block\"}]')", []).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='sb-w'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (601, 1, 'creature', 'Cistern Widow', 'A big spider', 'It waits under the pier.\n\n## Stats\n* **Health**: 18\n', 'spider', 1, ?1, '{\"health\":\"18\",\"armor\":\"2\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![tpl]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (602, 1, 'creature', 'Pier Lurker', 'Waits.\n\n## Stats\n* **Health**: 9\n', 1, ?1, '{\"health\":\"9\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![tpl]).unwrap();
    db.execute("INSERT INTO entity_notes (entity_id, content, content_is_html, visible_to_players, created_at) VALUES (601, 'Its nest is under the third pier.', 0, 0, '2026-12-01 10:00:00')", []).unwrap();
    db.execute("UPDATE worlds SET rules_md='## Monsters\nHealth = 5 per tier. Armor 2 for a large beast.\n' WHERE id=1", []).unwrap();
    drop(db);
    (t, s)
}

async fn poll(t: &common::TestApp, rid: i64) -> Value {
    for _ in 0..200 {
        let (status, _, text) = common::send(&t.app, "GET", &format!("/api/ai-stats/runs/{rid}"), &t.gm, None, &[]).await;
        assert!(status.as_u16() == 200, "{status} {text}");
        let v: Value = serde_json::from_str(&text).unwrap();
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("run {rid} never finished");
}

const TANK: &str = "{\"label\":\"Tank\",\"fields\":{\"health\":\"24\",\"armor\":\"3\"},\"lines\":[{\"key\":\"Health\",\"value\":\"24\",\"cite\":\"R1\"},{\"key\":\"Speed\",\"value\":\"6 m\",\"invented\":true}],\"sections\":[{\"title\":\"Tactics\",\"markdown\":\"Holds the door.\"}],\"assumptions\":[\"four players at tier 2\"]}";

#[tokio::test]
async fn a_run_sends_the_entity_its_note_the_rules_and_an_example() {
    let (t, s) = world("run_prompt.db", vec![TANK]).await;
    let (st, body) = call(&t, "POST", "/api/entities/601/ai-stats", &t.gm, Some(json!({"tier": "2", "party_size": 4, "client_key": "c1"}))).await;
    let v: Value = body.clone();
    assert_eq!(st, 200, "{body}");
    let done = poll(&t, v["run_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = s.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let req = &seen[0];
    assert_eq!(req["response_format"]["type"], "json_schema", "a structured call");
    let all = req.to_string();
    assert!(all.contains("THIS WORLD'S OWN FORMAT"), "the system text is used as written");
    assert!(all.contains("Cistern Widow") && all.contains("Its nest is under the third pier"), "the entity and its GM note go in");
    assert!(all.contains("Health = 5 per tier"), "the world's own rules go in");
    assert!(all.contains("Pier Lurker"), "an example of the same kind goes in");
    assert!(all.contains("health — Health / HP (number)"), "the template's own field ids are the target");
    assert!(all.contains("Tier: 2") && all.contains("Party size: 4"), "the GM's choices go last");
    drop(seen);
    let draft = &done["drafts"][0];
    assert_eq!(draft["built"]["custom_fields"]["health"], "24");
    assert!(draft["built"]["body"].as_str().unwrap_or("").contains("Holds the door"), "tactics go into the body");
    assert!(draft["built"]["body"].as_str().unwrap_or("").contains("It waits under the pier"), "and the prose survives");
    assert!(draft["flags"].as_array().unwrap().iter().any(|f| f["code"] == "invented_without_reason"), "{:?}", draft["flags"]);
    // the dialog's "text it would write": a list of line objects, not a bare tuple (the page reads {t, x} lines)
    let lines = draft["diff"]["body"].as_array().unwrap_or_else(|| panic!("diff.body is a list of lines: {}", draft["diff"]));
    assert!(lines.iter().any(|l| l["t"] == "add" && l["x"].as_str().unwrap_or("").contains("Holds the door")), "{lines:?}");
    assert!(lines.iter().any(|l| l["t"] == "del"), "the old stats line is shown as removed: {lines:?}");
    assert!(draft["diff"]["added"].as_u64().unwrap_or(0) > 0 && draft["diff"]["cut"] == false, "{}", draft["diff"]);
    // and the entity itself was not touched
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let (body_now, cf): (String, String) = db.query_row("SELECT body, custom_fields_json FROM entities WHERE id=601", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(body_now.contains("## Stats\n* **Health**: 18") && cf.contains("\"18\""), "a draft is only a draft: {body_now} {cf}");
}

// Behaviour changed on purpose (AI stats hardening): the single "repair" request that fed the bad answer back with no task is replaced by a ladder of
// three tries (schema, plain JSON, plain list), so a model that answers in prose three times is asked three times, and the error says what happened.
// The cases that do recover are in `ai_stats_ladder.rs`.
#[tokio::test]
async fn invalid_json_climbs_the_ladder_and_then_is_an_error_build_with_a_reason() {
    let (t, s) = world("run_repair.db", vec!["Armor 2, healthy like a horse.", "still not json", "no luck either"]).await;
    let (_, body) = call(&t, "POST", "/api/entities/601/ai-stats", &t.gm, Some(json!({"client_key": "c2"}))).await;
    let rid = body["run_id"].as_i64().unwrap();
    let done = poll(&t, rid).await;
    assert_eq!(done["status"], "error", "{done}");
    assert_eq!(done["drafts"][0]["state"], "error");
    assert_eq!(done["drafts"][0]["error_code"], "not_json");
    assert_eq!(s.seen.lock().unwrap().len(), 3, "schema, plain JSON, plain list");
}

#[tokio::test]
async fn one_running_run_per_entity_and_a_cancelled_one_is_not_reapplied() {
    let (t, _s) = world("run_busy.db", vec![TANK]).await;
    let (_, _) = call(&t, "GET", "/api/entities/601/ai-stats", &t.gm, None).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_stat_runs (world_id, entity_id, status, phase, created_at, updated_at) VALUES (1, 601, 'running', 'writing', 1, 1)", []).unwrap();
    let busy = db.last_insert_rowid();
    drop(db);
    let (st, body) = call(&t, "POST", "/api/entities/601/ai-stats", &t.gm, Some(json!({"client_key": "c3"}))).await;
    assert_eq!(st, 409, "{body}");
    let (st, _) = call(&t, "POST", &format!("/api/ai-stats/runs/{busy}/cancel"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 200);
    // the same client_key returns the run it already started
    let (st, body) = call(&t, "POST", "/api/entities/601/ai-stats", &t.gm, Some(json!({"client_key": "c3"}))).await;
    assert_eq!(st, 200, "{body}");
}

#[tokio::test]
async fn the_stats_routes_are_gm_only_and_world_scoped() {
    let (t, _s) = world("run_access.db", vec![TANK]).await;
    common::add_user(&t, 71, "stats@example.test", "player");
    let cookie = common::login(&t, "stats@example.test", "pw-stats@example.test").await;
    for (method, path) in [("GET", "/api/entities/601/ai-stats"), ("POST", "/api/entities/601/ai-stats"), ("GET", "/api/ai-stats/runs/1"), ("POST", "/api/ai-stats/runs/1/cancel")] {
        let (st, _, _) = common::send(&t.app, method, path, &cookie, Some(json!({})), &[]).await;
        assert_eq!(st, 403, "{method} {path} as a player");
        let (st, _, _) = common::send(&t.app, method, path, "", Some(json!({})), &[]).await;
        assert_eq!(st, 401, "{method} {path} signed out");
    }
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO worlds (id, name, slug, created_at) VALUES (3, 'Elsewhere', 'elsewhere', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (699, 3, 'creature', 'Not Mine', 'Elsewhere.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    drop(db);
    let (st, _) = call(&t, "GET", "/api/entities/699/ai-stats", &t.gm, None).await;
    assert_eq!(st, 404, "another world's entity is not here");
}

#[tokio::test]
async fn a_model_question_makes_the_run_wait_and_the_answer_continues_it() {
    let asking = "{\"label\":\"\",\"ask\":{\"questions\":[{\"id\":\"tier\",\"question\":\"Which tier is this for?\",\"options\":[{\"label\":\"1\"},{\"label\":\"2\"}]}],\"reason\":\"the rules have tiers\"}}";
    let (t, s) = world("run_ask.db", vec![asking, TANK]).await;
    let (_, body) = call(&t, "POST", "/api/entities/601/ai-stats", &t.gm, Some(json!({"client_key": "c4"}))).await;
    let rid = body["run_id"].as_i64().unwrap();
    let mut status = String::new();
    for _ in 0..200 {
        let (_, v) = call(&t, "GET", &format!("/api/ai-stats/runs/{rid}"), &t.gm, None).await;
        status = v["status"].as_str().unwrap_or("").to_string();
        if status != "running" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(status, "waiting", "the run waits for the GM: {status}");
    let (_, view) = call(&t, "GET", &format!("/api/ai-stats/runs/{rid}"), &t.gm, None).await;
    let v: Value = view;
    assert_eq!(v["ask"]["questions"][0]["question"], "Which tier is this for?");
    let (st, _) = call(&t, "POST", &format!("/api/ai-stats/runs/{rid}/answer"), &t.gm, Some(json!({"answers": [{"id": "tier", "choices": ["2"]}]}))).await;
    assert_eq!(st, 200);
    let done = poll(&t, rid).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = s.seen.lock().unwrap();
    let second = seen.last().unwrap().to_string();
    assert!(second.contains("My answers to your questions") && second.contains("Which tier is this for? → 2"), "the answer goes back to the model: {second}");
    assert_eq!(done["drafts"][0]["built"]["custom_fields"]["health"], "24");
}

#[tokio::test]
async fn the_entity_page_shows_the_stats_button_to_the_gm_only() {
    let (t, _s) = world("run_page.db", vec![TANK]).await;
    let (st, _, text2) = common::send(&t.app, "GET", "/entity/601", &t.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 200);
    assert!(text2.contains("data-ai-stats=\"601\""), "the GM gets the button");
    assert!(text2.contains("entity-ai-stats.js") && text2.contains("ai-stats-core.js"), "and the dialog");
    common::add_user(&t, 75, "page@example.test", "player");
    let cookie = common::login(&t, "page@example.test", "pw-page@example.test").await;
    let (_, _, player) = common::send(&t.app, "GET", "/entity/601", &cookie, None, &[]).await;
    assert!(!player.contains("data-ai-stats"), "a player never sees it");
    assert!(!player.contains("entity-ai-stats.js"), "nor the dialog's code");
}
