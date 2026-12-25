//! WB-26: does a draft fit the world? Local hints on every draft (names the world does not know, relations that point nowhere) and a model check on request
//! (`POST …/changes/{cid}/check`) whose conflicts must quote a real passage. GM-only. Studio is a scripted mock.
mod common;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<String>>>,
}

async fn rig(name: &str, answers: Vec<String>) -> (common::TestApp, Studio) {
    let s = Studio { seen: Default::default(), answers: Arc::new(Mutex::new(answers.into_iter().collect())) };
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
                s.seen.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                let a = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| "{\"conflicts\":[]}".into());
                reply(200, json!({"choices": [{"message": {"content": a}}]}))
            }
        }))
    };
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute(
        "INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at, full_text, hash, retrieved_at)
         VALUES (1,11,'project_file','guild.md','The Iron Guild','', '{}',1,1,'live',1,1,'The Iron Guild is led by Marshal Odo Brandt, who took the gate in the year 412. The guild never lets foreign ships into the harbour.','',1)",
        [],
    ).unwrap();
    (t, s)
}

async fn call(t: &common::TestApp, method: &str, path: &str, cookie: Option<&str>, body: Option<Value>) -> (u16, Value) {
    let (st, _, text) = common::send(&t.app, method, path, cookie.unwrap_or(&t.gm), body, &[]).await;
    (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn stage(t: &common::TestApp, payload: Value) -> i64 {
    let (st, v) = call(t, "POST", "/api/ai/projects/11/changes", None, Some(json!({"kind": "entity", "action": "create", "payload": payload}))).await;
    assert_eq!(st, 200, "{v}");
    v["change_id"].as_i64().or_else(|| v["changes"].as_array().and_then(|a| a.iter().filter_map(|c| c["id"].as_i64()).max())).unwrap()
}

fn checks_of(t: &common::TestApp, cid: i64) -> Value {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let s: String = db.query_row("SELECT COALESCE(checks_json,'') FROM ai_project_changes WHERE id=?1", [cid], |r| r.get(0)).unwrap();
    serde_json::from_str(&s).unwrap_or(Value::Null)
}

#[tokio::test]
async fn staging_lists_unknown_names_and_unresolved_relations_without_a_model() {
    let (t, s) = rig("lore_local", vec![]).await;
    let cid = stage(&t, json!({"name": "Captain Hale", "kind": "character", "summary": "A deserter from the Iron Guild.", "body": "Hale left the Iron Guild after Marshal Odo Brandt sent him to the Salt Door.", "relations": [{"to": "Nobody Atall", "kind": "knows"}]})).await;
    let c = checks_of(&t, cid);
    assert_eq!(c["lore"]["unknown_names"], json!(["Salt Door"]), "{c}");
    assert_eq!(c["lore"]["unresolved_relations"], json!(["Nobody Atall"]), "{c}");
    assert!(s.seen.lock().unwrap().is_empty(), "the local checks never call the model");
    // a draft that stays inside the world has no hints at all
    let ok = stage(&t, json!({"name": "Plain Pete", "kind": "character", "summary": "Sells rope.", "body": "Pete sells rope to the Iron Guild."})).await;
    assert!(checks_of(&t, ok).get("lore").is_none(), "{}", checks_of(&t, ok));
    // an edit recomputes the hints and drops a model check made on the old text
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_project_changes SET checks_json=json_set(checks_json,'$.lore_check',json('{\"conflicts\":[]}')) WHERE id=?1", [cid]).unwrap();
    let (st, _) = call(&t, "POST", &format!("/api/ai/projects/11/changes/{cid}/edit"), None, Some(json!({"payload": {"name": "Captain Hale", "kind": "character", "summary": "A deserter.", "body": "Hale left the Iron Guild and hides in the Grey Mill."}}))).await;
    assert_eq!(st, 200);
    let c = checks_of(&t, cid);
    assert_eq!(c["lore"]["unknown_names"], json!(["Grey Mill"]), "{c}");
    assert!(c.get("lore_check").is_none(), "a check of the old text is gone: {c}");
    assert!(c.get("lore").unwrap().get("unresolved_relations").is_none());
}

#[tokio::test]
async fn checking_a_draft_quotes_real_passages() {
    let answer = json!({"conflicts": [
        {"claim": "The draft says Mara leads the Guild.", "passage": "S1", "quote": "is led by Marshal Odo Brandt"},
        {"claim": "Invented clash.", "passage": "S1", "quote": "is led by a council of nine merchants"}
    ]}).to_string();
    let (t, s) = rig("lore_check", vec![answer]).await;
    let cid = stage(&t, json!({"name": "Mara Voss", "kind": "character", "summary": "Leader of the Iron Guild.", "body": "Mara Voss leads the Iron Guild and opens the harbour to foreign ships."})).await;
    let (st, v) = call(&t, "POST", &format!("/api/ai/projects/11/changes/{cid}/check"), None, None).await;
    assert_eq!(st, 200, "{v}");
    let conflicts = v["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "the invented quote is dropped: {v}");
    assert_eq!(conflicts[0]["quote"], "is led by Marshal Odo Brandt");
    assert_eq!(conflicts[0]["title"], "The Iron Guild");
    assert_eq!(v["dropped"], 1);
    assert_eq!(checks_of(&t, cid)["lore_check"]["conflicts"][0]["passage_label"], "S1", "kept on the draft");
    // one request, and it carried the draft and the passage
    let seen = s.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let text = seen[0]["messages"].to_string();
    assert!(text.contains("Mara Voss") && text.contains("Marshal Odo Brandt"), "{text}");
    drop(seen);
    // the change list shows it
    let (_, list) = call(&t, "GET", "/api/ai/projects/11/changes", None, None).await;
    assert_eq!(list["changes"][0]["checks"]["lore_check"]["conflicts"].as_array().unwrap().len(), 1, "{list}");
}

#[tokio::test]
async fn a_project_without_sources_says_so_and_a_model_failure_is_a_clear_error() {
    let (t, _s) = rig("lore_nosrc", vec![]).await;
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("DELETE FROM ai_project_sources", []).unwrap();
    let cid = stage(&t, json!({"name": "Mara Voss", "kind": "character", "summary": "x", "body": "Mara leads."})).await;
    let (st, v) = call(&t, "POST", &format!("/api/ai/projects/11/changes/{cid}/check"), None, None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["passages"], 0);
    assert!(v["note"].as_str().unwrap().contains("Sources"));
    // only a draft of this project can be checked
    let (st, _) = call(&t, "POST", "/api/ai/projects/11/changes/9999/check", None, None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn only_the_gm_can_check_a_draft() {
    let (t, s) = rig("lore_refuse", vec![]).await;
    let cid = stage(&t, json!({"name": "Mara Voss", "kind": "character", "summary": "x", "body": "Mara leads the Iron Guild."})).await;
    let path = format!("/api/ai/projects/11/changes/{cid}/check");
    common::add_user(&t, 7, "player@example.test", "player");
    let cookie = common::login(&t, "player@example.test", "pw-player@example.test").await;
    assert_eq!(call(&t, "POST", &path, Some(&cookie), None).await.0, 403);
    common::add_user(&t, 8, "helper@example.test", "assistant");
    let cookie = common::login(&t, "helper@example.test", "pw-helper@example.test").await;
    assert_eq!(call(&t, "POST", &path, Some(&cookie), None).await.0, 403, "the GM assistant cannot check");
    assert_eq!(call(&t, "POST", &path, Some(""), None).await.0, 401);
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (21, 2, 'Elsewhere', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).ok();
    assert_eq!(call(&t, "POST", &format!("/api/ai/projects/21/changes/{cid}/check"), None, None).await.0, 404, "another world's project");
    assert!(s.seen.lock().unwrap().is_empty(), "a refused check never reaches the model");
}

/// (LM-17, SM-19) How much of the world the check shows: 8 passages usually, 16 long ones for a Large model with a wide window, a few at a time for a Small one
#[tokio::test]
async fn the_check_shows_as_much_as_the_model_can_take() {
    let (t, s) = rig("lore_sizes", vec![]).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    for i in 0..20 {
        let text = format!("The Iron Guild record {i}. {}", (0..90).map(|n| format!("Entry {i}-{n}: Odo keeps the harbour ledger.\n")).collect::<String>());
        db.execute("INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, excerpt, snapshot_json, included, pinned, status, sort, updated_at, full_text, hash, retrieved_at) VALUES (1,11,'project_file',?1,?1,'', '{}',1,0,'live',1,1,?2,'',1)", rusqlite::params![format!("record{i}.md"), text]).unwrap();
    }
    let cid = stage(&t, json!({"name": "Captain Hale", "kind": "character", "summary": "Keeps the harbour ledger of the Iron Guild.", "body": "Hale keeps the ledger."})).await;
    let check = |light: &'static str| {
        let (t, s) = (&t, s.clone());
        async move {
            if !light.is_empty() {
                let (st, v) = call(t, "POST", "/api/ai/projects/11/wb-settings", None, Some(json!({"composer": {"light": light}}))).await;
                assert_eq!(st, 200, "{v}");
            }
            s.seen.lock().unwrap().clear();
            let (st, v) = call(t, "POST", &format!("/api/ai/projects/11/changes/{cid}/check"), None, Some(json!({}))).await;
            assert_eq!(st, 200, "{v}");
            let asked: Vec<String> = s.seen.lock().unwrap().iter().map(|v| v["messages"][1]["content"].as_str().unwrap_or("").to_string()).collect();
            (v["passages"].as_u64().unwrap(), asked)
        }
    };
    let (n, asked) = check("").await;
    assert_eq!((n, asked.len()), (8, 1));
    db.execute("UPDATE app_settings SET llm_context_tokens = 100000", []).unwrap();
    let (n, wide) = check("").await;
    assert_eq!((n, wide.len()), (16, 1));
    assert!(wide[0].chars().count() > 16 * 2_400, "{}", wide[0].chars().count());
    let (n, small) = check("on").await;
    assert_eq!(n, 8);
    assert!(small.len() >= 4 && small.iter().all(|q| q.chars().count() < 5_000), "{:?}", small.iter().map(String::len).collect::<Vec<_>>());
}
