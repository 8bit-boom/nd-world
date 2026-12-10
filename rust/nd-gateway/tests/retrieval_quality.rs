//! A golden set for retrieval: 30 invented entities, 15 questions. Chat lore (FTS5) and the Workbench evidence ranking are each scored by
//! how many questions find every expected entity. The floors catch a ranking change that makes answers worse.
mod common;
use common::*;
use serde_json::{json, Value};

// today's numbers (docs/IMPROVEMENT_PLAN.md P3-01): chat takes the top 5 entities, the Workbench the top 3 sources; raise the floors when ranking improves
const CHAT_FLOOR: usize = 15;
const WORKBENCH_FLOOR: usize = 15;

#[tokio::test]
async fn retrieval_recall_does_not_regress() {
    let t = start("r.db").await;
    let fixture: Value = serde_json::from_str(include_str!("fixtures/retrieval_world.json")).unwrap();
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    for (i, e) in fixture["entities"].as_array().unwrap().iter().enumerate() {
        db.execute(
            "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, ?4, ?5, 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
            rusqlite::params![1000 + i as i64, e["kind"].as_str().unwrap(), e["name"].as_str().unwrap(), e["summary"].as_str().unwrap(), e["body"].as_str().unwrap()],
        ).unwrap();
    }
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'Golden', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let questions = fixture["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 15);

    let (mut chat, mut bench) = (0usize, 0usize);
    let (mut chat_miss, mut bench_miss) = (vec![], vec![]);
    for q in questions {
        let text = q["q"].as_str().unwrap();
        let expect: Vec<&str> = q["expect"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();

        let found = nd_gateway::retrieval::find_relevant_entities(&db, 1, text, 5, (1, true)).unwrap_or_default();
        let names: Vec<String> = found.iter().filter_map(|e| e.get("name").and_then(|v| v.as_str()).map(str::to_string)).collect();
        if expect.iter().all(|x| names.iter().any(|n| n == x)) { chat += 1 } else { chat_miss.push(text.to_string()) }

        let (s, _, body) = send(&t.app, "POST", "/api/ai/projects/11/evidence", &t.gm, Some(json!({"query": text, "max_tokens": 6000, "limit": 3})), &[]).await;
        assert_eq!(s, 200, "{body}");
        let v: Value = serde_json::from_str(&body).unwrap();
        let titles: Vec<String> = v["matches"].as_array().unwrap().iter().filter_map(|m| m["title"].as_str().map(str::to_string)).collect();
        if expect.iter().all(|x| titles.iter().any(|t| t.starts_with(&format!("{x} (")))) { bench += 1 } else { bench_miss.push(text.to_string()) }
    }
    println!("chat recall@5 = {chat}/15  (missed: {chat_miss:?})");
    println!("workbench recall = {bench}/15  (missed: {bench_miss:?})");
    assert!(chat >= CHAT_FLOOR, "chat recall fell to {chat}/15: {chat_miss:?}");
    assert!(bench >= WORKBENCH_FLOOR, "workbench recall fell to {bench}/15: {bench_miss:?}");
}
