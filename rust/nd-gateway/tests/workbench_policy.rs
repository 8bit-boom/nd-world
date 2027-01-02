//! What an agent run may claim and invent: grounding for goals about the world, the lore-reliance setting for goals that make new material.
mod common;
use axum::body::to_bytes;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct Rig {
    t: common::TestApp,
    seen: Arc<Mutex<Vec<Value>>>,
}

/// A project (id 11) and a model that answers each request with the next scripted reply, then finishes.
async fn rig(name: &str, replies: Vec<Value>) -> Rig {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let (q2, s2) = (queue.clone(), seen.clone());
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s) = (q2.clone(), s2.clone());
        async move {
            let reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            if req.uri().path().ends_with("/models") {
                return reply(json!({"data": [{"id": "test-model"}]}));
            }
            if req.uri().path() == "/api/inference/status" {
                return reply(json!({"active_model": "test-model", "context_length": 65536}));
            }
            let body = to_bytes(req.into_body(), 8 << 20).await.unwrap();
            s.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let next = q.lock().unwrap().pop_front().unwrap_or_else(|| finish("Done."));
            reply(json!({"choices": [{"message": {"role": "assistant", "content": next.to_string()}}]}))
        }
    }));
    let url = common::mock_studio(mock).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = 'test-model'", []).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, seen }
}

fn finish(answer: &str) -> Value {
    json!({"action": "finish", "args": {"answer": answer}})
}

impl Rig {
    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn job_after(&self, jid: i64) -> Value {
        for _ in 0..400 {
            let (_, jobs) = self.send("GET", "/api/ai/projects/11/jobs", None).await;
            if let Some(j) = jobs["jobs"].as_array().unwrap().iter().find(|j| j["id"] == jid && j["status"] != "running") {
                return j.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        panic!("job never finished");
    }
    async fn run(&self, body: Value) -> Value {
        let (status, v) = self.send("POST", "/api/ai/projects/11/agent", Some(body)).await;
        assert_eq!(status, 200, "{v}");
        self.job_after(v["job_id"].as_i64().unwrap()).await
    }
    fn last(&self) -> Value {
        self.seen.lock().unwrap().last().cloned().unwrap()
    }
}

fn system(request: &Value) -> String {
    request["messages"][0]["content"].as_str().unwrap_or("").to_string()
}

#[tokio::test]
async fn a_goal_about_the_world_is_held_to_its_sources_whatever_creativity_says() {
    let r = rig("policy_facts", vec![finish("The harbour is ruled by a council of nine.")]).await;
    let job = r.run(json!({"goal": "Who rules the harbour?", "creativity": "wild", "think": "off"})).await;
    let sys = system(&r.last());
    assert!(sys.contains("GROUNDING:") && sys.contains("state as fact only what a source says"), "{sys}");
    assert!(!sys.contains("go wild"), "a factual run is not told to invent");
    assert_eq!(job["result"]["options"], json!({"intent": "facts", "creativity": "wild", "think": "off"}), "{job}");
    // the report read nothing, and says so
    assert_eq!(job["result"]["evidence_check"]["no_sources"], true, "{job}");
}

#[tokio::test]
async fn a_goal_that_makes_something_follows_the_lore_setting_and_is_not_forbidden_to_invent() {
    let r = rig("policy_create", vec![finish("Staged nothing yet.")]).await;
    let job = r.run(json!({"goal": "Create a smuggler for the docks", "creativity": "wild", "think": "off"})).await;
    let sent = r.last();
    let sys = system(&sent);
    assert!(sys.contains("go wild") && sys.contains("What you invent is new material"), "{sys}");
    assert!(!sys.contains("state as fact only what a source says"));
    assert!(sent["temperature"].as_f64().unwrap() > 0.7, "the creativity nudge: {sent}");
    assert_eq!(job["result"]["options"]["intent"], "create", "{job}");
    assert!(job["result"].get("evidence_check").is_none(), "{job}");
}

#[tokio::test]
async fn what_the_request_leaves_out_is_the_projects_saved_choice_and_the_request_can_say_the_intent() {
    let r = rig("policy_saved", vec![finish("ok"), finish("ok")]).await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_projects SET wb_settings_json = ?1 WHERE id = 11", [json!({"composer": {"creativity": "lore"}}).to_string()]).unwrap();
    let job = r.run(json!({"goal": "Create a smuggler for the docks", "think": "off"})).await;
    assert!(system(&r.last()).contains("Invent nothing"), "{}", system(&r.last()));
    assert_eq!(job["result"]["options"]["creativity"], "lore", "{job}");
    // "the world as it is" holds a goal worded like creation to the sources
    let job = r.run(json!({"goal": "Make a list of the factions", "intent": "facts", "think": "off"})).await;
    assert!(system(&r.last()).contains("state as fact only what a source says"));
    assert_eq!(job["result"]["options"]["intent"], "facts", "{job}");
}

#[tokio::test]
async fn an_answered_agent_keeps_the_rules_it_started_with() {
    let ask = json!({"action": "ask", "args": {"preface": "One thing", "questions": [{"id": "tier", "question": "Which tier should the smuggler be?", "options": [{"label": "1", "description": "street"}, {"label": "2", "description": "veteran"}]}]}});
    let r = rig("policy_resume", vec![ask, finish("Done.")]).await;
    let first = r.run(json!({"goal": "Create a smuggler", "creativity": "inventive", "think": "off", "max_steps": 4})).await;
    assert_eq!(first["status"], "waiting", "{first}");
    let before = r.last();
    let jid = first["id"].as_i64().unwrap();
    // the saved choice changes meanwhile; the run does not
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_projects SET wb_settings_json = ?1 WHERE id = 11", [json!({"composer": {"creativity": "lore"}}).to_string()]).unwrap();
    let (status, v) = r.send("POST", &format!("/api/ai/projects/11/jobs/{jid}/answer"), Some(json!({"answers": [{"id": "tier", "choices": ["2"]}]}))).await;
    assert_eq!(status, 200, "{v}");
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let after = r.last();
    assert!(system(&after).contains("be inventive"), "{}", system(&after));
    assert_eq!(after["temperature"], before["temperature"], "the same sampling");
    assert_eq!(job["result"]["options"]["creativity"], "inventive", "{job}");
}
