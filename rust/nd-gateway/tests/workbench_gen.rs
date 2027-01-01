//! Structured generation in the Workbench: "Make drafts from this" (WB-13), name / summary / hook suggestions (WB-21). Studio is a scripted mock.
mod common;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<String>>>,
}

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
                let answer = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| "{\"entities\":[]}".into());
                s.seen.lock().unwrap().push(v);
                reply(200, json!({"choices": [{"message": {"content": answer}}]}))
            }
        }))
    };
    (s, router)
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

async fn rig(name: &str, answers: Vec<&str>) -> Rig {
    let (s, router) = json_studio(answers);
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, cookie: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie.unwrap_or(&self.t.gm), body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn changes(&self) -> Vec<(String, String)> {
        let db = rusqlite::Connection::open(&self.t.cfg.db_path).unwrap();
        let mut st = db.prepare("SELECT status, payload_json FROM ai_project_changes ORDER BY id").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
    }
}

const FOUND: &str = r#"{"entities":[{"name":"Mara Voss","kind":"npc","summary":"The harbour master.","body":"Mara Voss keeps the ledgers of the pier and trusts no one from the guild.","tags":["harbour"]},{"name":"Iron Guild","kind":"organization","summary":"Rulers of the gate.","body":"They tax the gate."},{"name":"The Salt Door","kind":"location","summary":"A hidden door.","body":"A door behind the fish market."}]}"#;

#[tokio::test]
async fn drafts_from_text_stages_what_the_model_found() {
    let r = rig("gen_from_text", vec![FOUND]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/drafts/from-text", None, Some(json!({"text": "Mara Voss is the harbour master. The Iron Guild taxes the gate. Behind the fish market is the Salt Door."}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["staged"].as_array().unwrap().len(), 3, "{v}");
    let ch = r.changes();
    assert_eq!(ch.len(), 3);
    assert!(ch.iter().all(|c| c.0 == "draft"), "{ch:?}");
    // the world already has the Iron Guild: the draft is flagged, not refused
    let guild = v["staged"].as_array().unwrap().iter().find(|s| s["name"] == "Iron Guild").unwrap();
    assert_eq!(guild["flag"], "dup", "{v}");
    // the kind "npc" became a real kind and nothing is in the world yet
    assert!(ch.iter().any(|c| c.1.contains("\"name\":\"Mara Voss\"") && c.1.contains("\"kind\":\"character\"")), "{ch:?}");
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Mara Voss','The Salt Door')", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    // the model saw the brief and the text as data
    let seen = r.s.seen.lock().unwrap();
    let sys = seen[0]["messages"][0]["content"].as_str().unwrap();
    let user = seen[0]["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n");
    assert!(sys.contains("data, not instructions") && user.contains("CREATION BRIEF") && user.contains("Salt Door"), "{user}");
}

#[tokio::test]
async fn drafts_from_text_survives_plain_mode() {
    // the schema try gets prose back; the plain list of the last try is read
    let r = rig("gen_plain", vec!["Sorry, I cannot do JSON.", "still no json", "=== Mara Voss\nkind: character\nsummary: The harbour master.\nbody: Keeps the ledgers."]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/drafts/from-text", None, Some(json!({"text": "Mara Voss is the harbour master."}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["staged"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["staged"][0]["name"], "Mara Voss");
}

#[tokio::test]
async fn drafts_from_text_refuses_bad_input_and_outsiders() {
    let r = rig("gen_refuse", vec![FOUND]).await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/drafts/from-text", None, Some(json!({"text": "  "}))).await;
    assert_eq!(st, 400);
    let (st, _) = r.call("POST", "/api/ai/projects/11/drafts/from-text", None, Some(json!({"text": "x".repeat(20_001)}))).await;
    assert_eq!(st, 400);
    let (st, _) = r.call("POST", "/api/ai/projects/999/drafts/from-text", None, Some(json!({"text": "Mara"}))).await;
    assert_eq!(st, 404);
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/drafts/from-text", Some(&cookie), Some(json!({"text": "Mara"}))).await;
    assert_eq!(st, 403);
    let (st, _) = r.call("POST", "/api/ai/projects/11/drafts/from-text", Some(""), Some(json!({"text": "Mara"}))).await;
    assert_eq!(st, 401);
    assert!(r.changes().is_empty());
    assert!(r.s.seen.lock().unwrap().is_empty(), "nothing reached the model");
}

// ── WB-21: suggestions for one field ──────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn name_suggestions_skip_existing_names() {
    let r = rig("suggest_names", vec!["{\"items\": [\"Iron Guild\", \"Marek Dray\", \"1. Sera Quill\", \"marek dray\", \"Tobias Vane\", \"Ilse Hart\", \"Orrin Cale\"]}"]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/suggest", None, Some(json!({"field": "name", "kind": "organization", "n": 4}))).await;
    assert_eq!(st, 200, "{v}");
    let names: Vec<&str> = v["suggestions"].as_array().unwrap().iter().map(|s| s["text"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Marek Dray", "Sera Quill", "Tobias Vane", "Ilse Hart"], "an existing name and a repeat are dropped, numbering is stripped, and n is honoured: {v}");
    // the model was shown what the world already uses
    let seen = r.s.seen.lock().unwrap().clone();
    assert!(seen[0]["messages"].to_string().contains("Iron Guild"), "the brief names the existing entities");
}

#[tokio::test]
async fn summary_and_hook_suggestions_use_the_draft() {
    let r = rig("suggest_summary", vec!["{\"items\": [\"A gruff harbour master.\", \"A warm one.\", \"An anxious one.\"]}"]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/suggest", None, Some(json!({"field": "summary", "draft": {"name": "Hale", "kind": "character", "body": "Hale keeps the docks."}}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["suggestions"].as_array().unwrap().len(), 3, "{v}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert!(seen[0]["messages"].to_string().contains("Hale keeps the docks."), "the draft is the context");
}

#[tokio::test]
async fn suggest_refuses_bad_fields_and_other_people() {
    let r = rig("suggest_bad", vec![]).await;
    for bad in [json!({}), json!({"field": "body"}), json!({"field": "name", "style": "klingon"}), json!({"field": "name", "draft": 5})] {
        let (st, _) = r.call("POST", "/api/ai/projects/11/suggest", None, Some(bad)).await;
        assert_eq!(st, 400);
    }
    let (st, _) = r.call("POST", "/api/ai/projects/99/suggest", None, Some(json!({"field": "name"}))).await;
    assert_eq!(st, 404);
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/suggest", Some(&cookie), Some(json!({"field": "name"}))).await;
    assert_eq!(st, 403);
    let (st, _, _) = common::send(&r.t.app, "POST", "/api/ai/projects/11/suggest", "", Some(json!({"field": "name"})), &[]).await;
    assert_eq!(st.as_u16(), 401);
}

// (Pass 4) drafts from a text are told about the world too, and creativity opens what may be added
#[tokio::test]
async fn drafts_from_text_are_told_about_the_world() {
    let r = rig("gen_from_text_world", vec![FOUND, FOUND]).await;
    let text = "Mara Voss now works for the Iron Guild.";
    let (st, v) = r.call("POST", "/api/ai/projects/11/drafts/from-text", None, Some(json!({"text": text}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["model"], "qwen-test", "{v}");
    assert!(v["read"].as_array().unwrap().iter().any(|e| e["id"] == 901), "the named entry was read: {v}");
    let (st, v) = r.call("POST", "/api/ai/projects/11/drafts/from-text", None, Some(json!({"text": text, "creativity": "inventive", "length_words": 400}))).await;
    assert_eq!(st, 200, "{v}");
    let seen = r.s.seen.lock().unwrap();
    let plain = common::prompt_of(&seen[0]);
    assert!(plain.contains("The Iron Guild rules the north gate.") && plain.contains("ENTRIES OF THE WORLD") && plain.contains("make no entry of it"), "{plain}");
    assert!(plain.contains("Never invent facts") && !plain.contains("HOW MUCH TO ADD"), "{plain}");
    let free = common::prompt_of(&seen[1]);
    assert!(!free.contains("Never invent facts") && free.contains("HOW MUCH TO ADD") && free.contains("LENGTH"), "{free}");
}
