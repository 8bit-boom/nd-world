//! Bulk statistics (plan D10): one detached job drafts many entities, stages every draft, applies none.
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

mod common;

#[derive(Clone)]
struct Studio {
    answers: Arc<Mutex<VecDeque<String>>>,
    seen: Arc<Mutex<Vec<Value>>>,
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
            s.seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let answer = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| "{\"label\":\"Default\",\"lines\":[{\"key\":\"Health\",\"value\":\"10\"}]}".into());
            reply(200, json!({"choices": [{"message": {"content": answer}}]}))
        }
    }))
}

const ASK: &str = "{\"label\":\"\",\"ask\":{\"questions\":[{\"id\":\"tier\",\"question\":\"Which tier?\",\"options\":[{\"label\":\"1\"},{\"label\":\"2\"}]}]}}";

async fn world(db_name: &str, entities: i64, answers: Vec<&str>) -> (common::TestApp, Studio) {
    let s = Studio { answers: Arc::new(Mutex::new(answers.into_iter().map(str::to_string).collect())), seen: Default::default() };
    let router = studio_router(s.clone());
    let url = common::mock_studio(router).await;
    let t = common::start(db_name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE worlds SET rules_md='## Monsters\nHealth = 5 per tier.\n' WHERE id=1", []).unwrap();
    for i in 1..=entities {
        db.execute(
            "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'creature', ?2, 'A creature', ?3, 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
            rusqlite::params![700 + i, format!("Beast {i}"), format!("Beast {i} prowls the canal.\n")],
        ).unwrap();
    }
    drop(db);
    (t, s)
}

async fn send(t: &common::TestApp, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, cookie, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn bulk(t: &common::TestApp, bid: i64) -> Value {
    for _ in 0..400 {
        let (_, v) = send(t, "GET", &format!("/api/ai-stats/bulk/{bid}"), &t.gm, None).await;
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("bulk {bid} never finished");
}

#[tokio::test]
async fn a_bulk_run_stages_one_draft_per_entity_and_applies_none() {
    let (t, _s) = world("bulk_stages", 3, vec![]).await;
    let (st, v) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"], "limit": 10}))).await;
    assert_eq!(st, 200, "{v}");
    let bid = v["bulk_id"].as_i64().unwrap();
    let done = bulk(&t, bid).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["total"], 3);
    assert_eq!(done["staged"], 3, "{done}");
    assert_eq!(done["errors"], 0);
    let items = done["items"].as_array().cloned().unwrap_or_default();
    assert!(items.iter().all(|i| i["status"] == "staged" && i["change_id"].as_i64().unwrap_or(0) > 0), "{items:?}");
    // nothing was written to the world
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let bodies: Vec<String> = db.prepare("SELECT body FROM entities WHERE kind='creature'").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    assert!(bodies.iter().all(|b| !b.contains("## Stats") && !b.contains("Health**")), "no body was touched: {bodies:?}");
    let changes: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_changes WHERE kind='entity_stats' AND status='draft'", [], |r| r.get(0)).unwrap();
    assert_eq!(changes, 3, "three drafts are waiting in the drafts project");
}

#[tokio::test]
async fn entities_that_already_have_stats_are_skipped_and_the_limit_holds() {
    let (t, _s) = world("bulk_skips", 4, vec![]).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE entities SET body = body || '\n## Stats\n* **Health**: 7\n' WHERE id=701", []).unwrap();
    drop(db);
    let (_, v) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"]}))).await;
    let done = bulk(&t, v["bulk_id"].as_i64().unwrap()).await;
    assert_eq!(done["total"], 3, "the one with stats is left out: {done}");
    let ids: Vec<i64> = done["items"].as_array().unwrap().iter().map(|i| i["entity_id"].as_i64().unwrap()).collect();
    assert!(!ids.contains(&701), "{ids:?}");
    // one bulk per world while one is running
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_stat_bulk (world_id, status, total, created_at, updated_at) VALUES (1, 'running', 1, 1, 1)", []).unwrap();
    drop(db);
    let (st2, v2) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"], "limit": 2}))).await;
    assert_eq!(st2, 409, "one bulk per world while one runs: {v2}");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_stat_bulk SET status='cancelled' WHERE status='running' AND total=1", []).unwrap();
    drop(db);
    // and a limit is a limit
    let (st3, v3) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"], "limit": 2, "only_missing": false}))).await;
    assert_eq!(st3, 200, "{v3}");
    let done2 = bulk(&t, v3["bulk_id"].as_i64().unwrap()).await;
    assert_eq!(done2["total"], 2, "at most two: {done2}");
}

#[tokio::test]
async fn a_question_marks_its_item_and_the_rest_go_on() {
    let (t, _s) = world("bulk_asks", 2, vec![ASK]).await;
    let (_, v) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"]}))).await;
    let done = bulk(&t, v["bulk_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["needs_answer"], 1, "{done}");
    assert_eq!(done["staged"], 1, "the other entity still got a draft: {done}");
    let items = done["items"].as_array().cloned().unwrap_or_default();
    let asked = items.iter().find(|i| i["status"] == "needs_answer").unwrap();
    assert!(asked["run_id"].as_i64().unwrap_or(0) > 0, "its run is waiting for the answer: {asked:?}");
}

#[tokio::test]
async fn a_restart_marks_it_interrupted_and_continue_picks_up_where_it_stopped() {
    let (t, _s) = world("bulk_resume", 2, vec![]).await;
    let (_, v) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"]}))).await;
    let bid = v["bulk_id"].as_i64().unwrap();
    let done = bulk(&t, bid).await;
    assert_eq!(done["staged"], 2);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let before: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_changes WHERE kind='entity_stats'", [], |r| r.get(0)).unwrap();
    // what a restart does
    assert_eq!(nd_gateway::ai_stats::bulk::sweep(&db), 0, "a finished bulk is left alone");
    db.execute("UPDATE ai_stat_bulk SET status='running' WHERE id=?1", rusqlite::params![bid]).unwrap();
    assert_eq!(nd_gateway::ai_stats::bulk::sweep(&db), 1, "one that was running is marked");
    drop(db);
    let (st, cont) = send(&t, "POST", &format!("/api/ai-stats/bulk/{bid}/continue"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 200, "{cont}");
    assert_eq!(cont["ok"], true);
    let again = bulk(&t, bid).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let after: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_changes WHERE kind='entity_stats'", [], |r| r.get(0)).unwrap();
    assert_eq!(after, before, "staged items are not redone: {again}");
}

#[tokio::test]
async fn a_campaign_room_pin_is_a_source_and_a_player_is_refused() {
    let (t, _s) = world("bulk_pins", 2, vec![]).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO game_sessions (id, world_id, session_num, title, created_at, updated_at) VALUES (31, 1, 7, 'Night at the canal', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, sort) VALUES (1, 31, 'entity', '701', 'cast', 'Beast 1', 1)", []).unwrap();
    drop(db);
    let (st, v) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"campaign_id": 31}))).await;
    assert_eq!(st, 200, "{v}");
    let done = bulk(&t, v["bulk_id"].as_i64().unwrap()).await;
    assert_eq!(done["total"], 1, "only the pinned entity: {done}");
    assert_eq!(done["items"][0]["entity_id"], 701);

    common::add_user(&t, 77, "bulk@example.test", "player");
    let cookie = common::login(&t, "bulk@example.test", "pw-bulk@example.test").await;
    for (method, path) in [("POST", "/api/ai-stats/bulk"), ("GET", "/api/ai-stats/bulk")] {
        let (st, _, _) = common::send(&t.app, method, path, &cookie, Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 403, "{method} {path} as a player");
        let (st, _, _) = common::send(&t.app, method, path, "", Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 401, "{method} {path} signed out");
    }
}

#[tokio::test]
async fn the_newest_run_before_any_run_is_an_empty_answer_and_a_missing_id_is_404() {
    let (t, _s) = world("bulk_none", 1, vec![]).await;
    let (st, v) = send(&t, "GET", "/api/ai-stats/bulk", &t.gm, None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["none"], true, "{v}");
    assert!(v["id"].is_null());
    let (st, _) = send(&t, "GET", "/api/ai-stats/bulk/999", &t.gm, None).await;
    assert_eq!(st, 404, "a run that does not exist is still not found");
}

#[tokio::test]
async fn an_applied_or_discarded_draft_is_listed_as_such_not_as_staged_again() {
    let (t, _s) = world("bulk_applied", 3, vec![]).await;
    let (_, v) = send(&t, "POST", "/api/ai-stats/bulk", &t.gm, Some(json!({"kinds": ["creature"], "limit": 10}))).await;
    let bid = v["bulk_id"].as_i64().unwrap();
    let done = bulk(&t, bid).await;
    let pid = done["project_id"].as_i64().unwrap();
    let items = done["items"].as_array().cloned().unwrap();
    let (c0, c1) = (items[0]["change_id"].as_i64().unwrap(), items[1]["change_id"].as_i64().unwrap());
    let (st, v) = send(&t, "POST", &format!("/api/ai/projects/{pid}/changes/{c0}/apply"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = send(&t, "POST", &format!("/api/ai/projects/{pid}/changes/{c1}/discard"), &t.gm, Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, now) = send(&t, "GET", &format!("/api/ai-stats/bulk/{bid}"), &t.gm, None).await;
    let status: Vec<&str> = now["items"].as_array().unwrap().iter().map(|i| i["status"].as_str().unwrap()).collect();
    assert_eq!(status, vec!["applied", "discarded", "staged"], "{now}");
    // the counters of the run itself are about drafting, and stay as they were
    assert_eq!(now["staged"], 3);
}
