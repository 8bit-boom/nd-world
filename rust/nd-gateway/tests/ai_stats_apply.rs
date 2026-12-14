//! Staging, applying and undoing an AI stats draft (plan D7): the entity is touched only when the GM applies,
//! the change records what was there before, and undo puts it back.
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

mod common;

#[derive(Clone)]
struct Studio {
    answers: Arc<Mutex<VecDeque<String>>>,
}

fn studio_router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(404, json!({"data": []}));
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let _v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let answer = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| "{\"label\":\"No more answers\"}".into());
            reply(200, json!({"choices": [{"message": {"content": answer}}]}))
        }
    }))
}

const TANK: &str = "{\"label\":\"Tank\",\"fields\":{\"health\":\"24\",\"armor\":\"3\"},\"lines\":[{\"key\":\"Health\",\"value\":\"24\",\"cite\":\"R1\"}],\"sections\":[{\"title\":\"Tactics\",\"markdown\":\"Holds the door.\"}]}";

async fn seeded() -> (common::TestApp, i64) {
    let router = studio_router(Studio { answers: Arc::new(Mutex::new(vec![TANK.to_string()].into())) });
    let url = common::mock_studio(router).await;
    let t = common::start("stats_apply.db").await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Stat Block A', 'sb-a', '[{\"id\":\"health\",\"label\":\"Health / HP\",\"type\":\"number\",\"section\":\"Stat Block\"},{\"id\":\"armor\",\"label\":\"Armor\",\"type\":\"number\",\"section\":\"Stat Block\"}]')", []).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='sb-a'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (611, 1, 'creature', 'Cistern Widow', 'A big spider', 'It waits under the pier.\n\n## Lore\nHer nest is dry.', 1, ?1, '{\"health\":\"18\",\"armor\":\"2\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![tpl]).unwrap();
    db.execute("UPDATE worlds SET rules_md='## Monsters\nHealth = 5 per tier.\n' WHERE id=1", []).unwrap();
    drop(db);
    let (_, v) = send(&t, "POST", "/api/entities/611/ai-stats", &t.gm.clone(), Some(json!({"client_key": "s1"}))).await;
    (t, v["run_id"].as_i64().unwrap())
}

async fn send(t: &common::TestApp, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, cookie, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn run_done(t: &common::TestApp, rid: i64) -> Value {
    for _ in 0..200 {
        let (_, v) = send(t, "GET", &format!("/api/ai-stats/runs/{rid}"), &t.gm, None).await;
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("run never finished");
}

async fn entity(t: &common::TestApp) -> (String, String, i64) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.query_row("SELECT body, custom_fields_json, template_id FROM entities WHERE id=611", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
}

#[tokio::test]
async fn staging_makes_a_draft_change_and_touches_nothing() {
    let (t, rid) = seeded().await;
    let done = run_done(&t, rid).await;
    assert_eq!(done["drafts"][0]["state"], "ready", "{done}");
    let (st, v) = send(&t, "POST", &format!("/api/ai-stats/runs/{rid}/stage"), &t.gm, Some(json!({"n": 1}))).await;
    assert_eq!(st, 200, "{v}");
    let cid = v["change_id"].as_i64().unwrap();
    let (_, list) = send(&t, "GET", &format!("/api/ai/projects/{}/changes", v["project_id"].as_i64().unwrap()), &t.gm, None).await;
    let row = list["changes"].as_array().unwrap().iter().find(|c| c["id"] == json!(cid)).cloned().unwrap_or(json!({}));
    assert_eq!(row["kind"], "entity_stats", "{row}");
    assert_eq!(row["status"], "draft", "{row}");
    // the entity is exactly as it was
    let (body, cf, tpl) = entity(&t).await;
    assert!(body.contains("It waits under the pier.") && !body.contains("Holds the door"), "{body}");
    assert!(cf.contains("\"18\""), "{cf}");
    assert!(tpl > 0);
    // and the diff says what applying would change
    let pid = v["project_id"].as_i64().unwrap();
    let (st, d) = send(&t, "GET", &format!("/api/ai/projects/{pid}/changes/{cid}/diff"), &t.gm, None).await;
    assert_eq!(st, 200, "{d}");
    let text = d.to_string();
    assert!(text.contains("Holds the door") && text.contains("Health"), "the diff shows the added lines: {text}");
}

#[tokio::test]
async fn apply_writes_the_stats_and_records_an_ai_stats_revision_then_undo_puts_it_back() {
    let (t, rid) = seeded().await;
    run_done(&t, rid).await;
    let (_, v) = send(&t, "POST", &format!("/api/ai-stats/runs/{rid}/stage"), &t.gm, Some(json!({"n": 1}))).await;
    let cid = v["change_id"].as_i64().unwrap();
    let pid = v["project_id"].as_i64().unwrap();
    let before = entity(&t).await;
    let (st, applied) = send(&t, "POST", &format!("/api/ai/projects/{pid}/changes/{cid}/apply"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 200, "{applied}");
    let (body, cf, _) = entity(&t).await;
    assert!(body.contains("It waits under the pier."), "the prose stays: {body}");
    assert!(body.contains("Holds the door."), "the tactics went in: {body}");
    assert!(cf.contains("\"24\""), "the field took the new number: {cf}");
    // the history says who did it
    let (st, revs) = send(&t, "GET", "/api/entity/611/revisions", &t.gm, None).await;
    assert_eq!(st, 200, "{revs}");
    assert!(revs.to_string().contains("AI stats"), "the revision is labelled: {revs}");
    // undo restores the old numbers
    let (st, undone) = send(&t, "POST", &format!("/api/ai/projects/{pid}/changes/{cid}/undo"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 200, "{undone}");
    let after = entity(&t).await;
    assert_eq!(after.0, before.0, "the body is back");
    assert_eq!(after.1, before.1, "the fields are back");
}

#[tokio::test]
async fn apply_refuses_when_the_entity_changed_since_it_was_staged() {
    let (t, rid) = seeded().await;
    run_done(&t, rid).await;
    let (_, v) = send(&t, "POST", &format!("/api/ai-stats/runs/{rid}/stage"), &t.gm, Some(json!({"n": 1}))).await;
    let cid = v["change_id"].as_i64().unwrap();
    let pid = v["project_id"].as_i64().unwrap();
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE entities SET custom_fields_json='{\"health\":\"40\",\"armor\":\"9\"}' WHERE id=611", []).unwrap();
    drop(db);
    let (st, conflict) = send(&t, "POST", &format!("/api/ai/projects/{pid}/changes/{cid}/apply"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 409, "{conflict}");
    assert!(conflict["current"]["custom_fields_json"].as_str().unwrap_or_default().contains("40"), "the refusal shows what is there now: {conflict}");
    let (_, still, _) = entity(&t).await;
    assert!(still.contains("40"), "nothing was written over the GM's own change: {still}");
}

#[tokio::test]
async fn staging_the_same_build_twice_replays_the_first_change() {
    let (t, rid) = seeded().await;
    run_done(&t, rid).await;
    let (_, a) = send(&t, "POST", &format!("/api/ai-stats/runs/{rid}/stage"), &t.gm, Some(json!({"n": 1}))).await;
    let (_, b) = send(&t, "POST", &format!("/api/ai-stats/runs/{rid}/stage"), &t.gm, Some(json!({"n": 1}))).await;
    let first = a["change_id"].as_i64();
    let second = b["change_id"].as_i64();
    assert_eq!(first, second, "one build stages one change: {a} {b}");
}

#[tokio::test]
async fn a_player_cannot_stage_apply_or_read_the_diff() {
    let (t, rid) = seeded().await;
    run_done(&t, rid).await;
    let (_, v) = send(&t, "POST", &format!("/api/ai-stats/runs/{rid}/stage"), &t.gm, Some(json!({"n": 1}))).await;
    let cid = v["change_id"].as_i64().unwrap();
    let pid = v["project_id"].as_i64().unwrap();
    common::add_user(&t, 73, "st@example.test", "player");
    let cookie = common::login(&t, "st@example.test", "pw-st@example.test").await;
    for (method, path) in [("POST", format!("/api/ai-stats/runs/{rid}/stage")), ("GET", format!("/api/ai/projects/{pid}/changes/{cid}/diff")), ("POST", format!("/api/ai/projects/{pid}/changes/{cid}/apply"))] {
        let (st, _, _) = common::send(&t.app, method, &path, &cookie, Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 403, "{method} {path}");
        let (st, _, _) = common::send(&t.app, method, &path, "", Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 401, "{method} {path} signed out");
    }
}
