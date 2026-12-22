//! The agent that stops and asks the GM: a waiting job, its saved state, and the answer that resumes it (plan AQ-09).
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

struct Rig {
    app: axum::Router,
    gm: String,
    cfg: nd_gateway::Config,
    _dir: tempfile::TempDir,
    seen: Arc<Mutex<Vec<Value>>>,
}

/// A gateway on a temp DB with one project (id 11) and a mock model that answers each request with the next scripted (delay in ms, reply text).
async fn rig(name: &str, replies: Vec<(u64, String)>) -> Rig {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let (q2, s2) = (queue.clone(), seen.clone());
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s) = (q2.clone(), s2.clone());
        async move {
            if req.uri().path().ends_with("/models") {
                return axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(json!({"data": [{"id": "test-model"}]}).to_string())).unwrap();
            }
            if req.uri().path() == "/api/inference/status" {
                // what Unsloth Studio reports for the loaded model (its Effort slider)
                return axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(json!({"active_model": "unsloth/Inkling-2-Mini-GGUF", "supports_reasoning": true,
                    "reasoning_style": "enable_thinking_effort", "context_length": 65536, "reasoning_effort_levels": ["minimal", "low", "medium", "high", "xhigh"]}).to_string())).unwrap();
            }
            let body = to_bytes(req.into_body(), 8 << 20).await.unwrap();
            s.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let next = q.lock().unwrap().pop_front().unwrap_or((0, "{\"action\":\"finish\",\"args\":{\"answer\":\"(script ran out)\"}}".to_string()));
            tokio::time::sleep(std::time::Duration::from_millis(next.0)).await;
            axum::response::Response::builder().header("content-type", "application/json")
                .body(axum::body::Body::from(json!({"choices": [{"message": {"role": "assistant", "content": next.1}}]}).to_string())).unwrap()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let common::TestApp { app, cfg, dir, gm } = common::start_with(&format!("{name}.db"), &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    // the mock model is configured on the settings row (not env vars: parallel tests would race)
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'test-model'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'test-model')", [&url]).unwrap();
    }
    drop(db);
    Rig { app, gm, cfg, _dir: dir, seen }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &self.gm)
            .body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
        let response = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = response.into_parts();
        let text = String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string();
        (parts.status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.cfg.db_path).unwrap()
    }
    /// The job once it is no longer running (the agent and the audit run in the background).
    async fn job_after(&self, job_id: i64) -> Value {
        for _ in 0..200 {
            let (_, jobs) = self.call("GET", "/api/ai/projects/11/jobs", Value::Null).await;
            if let Some(j) = jobs["jobs"].as_array().and_then(|a| a.iter().find(|j| j["id"] == job_id)) {
                if j["status"] != "running" {
                    return j.clone();
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("job {job_id} never finished");

    }
}

const ASK_REPLY: &str = "{\"action\":\"ask\",\"args\":{\"preface\":\"One thing I need first\",\"questions\":[{\"id\":\"tier\",\"question\":\"Which tier should this be?\",\"options\":[{\"label\":\"1\",\"description\":\"street\"},{\"label\":\"2\",\"description\":\"veterans\"}]}]}}";
const FINISH_REPLY: &str = "{\"action\":\"finish\",\"args\":{\"answer\":\"Brindle is ruled by the tax collector.\"}}";

async fn started(replies: Vec<(u64, String)>) -> Rig {
    rig("agent_ask", replies).await
}

/// Start an agent job and give back its id.
async fn begin(r: &Rig, steps: i64) -> i64 {
    let (st, v) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "Write up Brindle", "max_steps": steps})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    job_id(&v)
}

fn job_id(v: &Value) -> i64 {
    v["job_id"].as_i64().or_else(|| v["id"].as_i64()).expect("a job id")
}

#[tokio::test]
async fn the_agent_can_ask_and_the_job_waits() {
    let r = started(vec![(0, ASK_REPLY.to_string()), (0, FINISH_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "waiting", "{job}");
    let db = r.db();
    let (origin, round): (String, i64) = db.query_row("SELECT origin, round FROM ai_asks WHERE job_id=?1", [&jid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!((origin.as_str(), round), ("job", 1));
    let state: Value = serde_json::from_str(&db.query_row::<String, _, _>("SELECT result_json FROM ai_project_jobs WHERE id=?1", [&jid], |r| r.get(0)).unwrap()).unwrap();
    assert!(state["state"]["messages"].as_array().map(|m| !m.is_empty()).unwrap_or(false), "the conversation is saved: {state}");
    assert_eq!(state["state"]["step"], 1);
    assert_eq!(state["ask_id"].as_i64().unwrap() > 0, true);
}

#[tokio::test]
async fn answering_resumes_the_agent_and_the_model_sees_the_answers() {
    let r = started(vec![(0, ASK_REPLY.to_string()), (0, FINISH_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    r.job_after(jid).await;
    let (st, a) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/answer"), json!({"answers": [{"id": "tier", "choices": ["2"]}]})).await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let last = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({}));
    let text = last.to_string();
    assert!(text.contains("Observation (the GM answered)") && text.contains("Which tier should this be?") && text.contains("2"), "the answer goes back as an observation: {text}");
    let db = r.db();
    let status: String = db.query_row("SELECT status FROM ai_asks WHERE job_id=?1", [&jid], |r| r.get(0)).unwrap();
    assert_eq!(status, "answered");
}

#[tokio::test]
async fn skipping_lets_the_agent_decide() {
    let r = started(vec![(0, ASK_REPLY.to_string()), (0, FINISH_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    r.job_after(jid).await;
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/skip"), json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let text = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({})).to_string();
    assert!(text.contains("Decide yourself"), "the skip line tells it to go on: {text}");
}

#[tokio::test]
async fn a_waiting_agent_survives_the_restart_sweep() {
    let r = started(vec![(0, ASK_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    r.job_after(jid).await;
    let db = r.db();
    // exactly what start-up does: only a running job of these playbooks is marked
    db.execute("UPDATE ai_project_jobs SET status='error', error='Stopped by a server restart. Run it again.' WHERE status='running' AND playbook IN ('agent','deep_audit','media_read')", []).unwrap();
    let status: String = db.query_row("SELECT status FROM ai_project_jobs WHERE id=?1", [&jid], |r| r.get(0)).unwrap();
    assert_eq!(status, "waiting", "a question for the GM outlives a restart");
    let ask: String = db.query_row("SELECT status FROM ai_asks WHERE job_id=?1", [&jid], |r| r.get(0)).unwrap();
    assert_eq!(ask, "waiting");
}

#[tokio::test]
async fn cancel_ends_a_waiting_agent_and_its_question() {
    let r = started(vec![(0, ASK_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    r.job_after(jid).await;
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), json!({})).await;
    assert_eq!(st, StatusCode::OK);
    let db = r.db();
    let status: String = db.query_row("SELECT status FROM ai_project_jobs WHERE id=?1", [&jid], |r| r.get(0)).unwrap();
    assert_eq!(status, "cancelled");
    let ask: String = db.query_row("SELECT status FROM ai_asks WHERE job_id=?1", [&jid], |r| r.get(0)).unwrap();
    assert_eq!(ask, "cancelled", "nobody will answer it now");
}

#[tokio::test]
async fn asks_off_removes_the_action_from_the_schema() {
    let r = started(vec![(0, FINISH_REPLY.to_string())]).await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", json!({"ask_mode": "never"})).await;
    assert_eq!(st, StatusCode::OK);
    let jid = begin(&r, 3).await;
    r.job_after(jid).await;
    let sent = r.seen.lock().unwrap().first().cloned().unwrap_or(json!({}));
    let enum_list = sent["response_format"]["json_schema"]["schema"]["properties"]["action"]["enum"].as_array().cloned().unwrap_or_default();
    assert!(!enum_list.contains(&json!("ask")), "the model is not offered a question it may not ask: {enum_list:?}");
    assert!(!sent.to_string().contains("\"action\":\"ask\""));
}

#[tokio::test]
async fn a_player_cannot_answer_a_job() {
    let r = started(vec![(0, ASK_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    r.job_after(jid).await;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let db = r.db();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (91, 'ag@example.test', 'x', 'Ag', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 91, 'player')", []).unwrap();
    drop(db);
    let cookie = format!("session={}", nd_gateway::session::sign(r#"{"user_id":91,"session_version":0}"#, "k", now));
    for suffix in ["answer", "skip"] {
        let req = Request::builder().method("POST").uri(format!("/api/ai/projects/11/jobs/{jid}/{suffix}")).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &cookie).body(Body::from("{}")).unwrap();
        assert_eq!(r.app.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN, "{suffix} as a player");
        let anon = Request::builder().method("POST").uri(format!("/api/ai/projects/11/jobs/{jid}/{suffix}")).header(header::CONTENT_TYPE, "application/json").body(Body::from("{}")).unwrap();
        assert_eq!(r.app.clone().oneshot(anon).await.unwrap().status(), StatusCode::UNAUTHORIZED, "{suffix} signed out");
    }
}

const STATS_DRAFT: &str = "{\"label\":\"Tank\",\"fields\":{\"health\":\"24\",\"armor\":\"3\"},\"lines\":[{\"key\":\"Health\",\"value\":\"24\",\"cite\":\"R1\"}],\"sections\":[]}";

#[tokio::test]
async fn the_agent_can_stage_statistics_for_an_entity() {
    let make = "{\"action\":\"make_stats\",\"args\":{\"entity_id\":801,\"tier\":\"2\",\"instruction\":\"a hard fight\"}}";
    let r = started(vec![
        (0, make.to_string()),
        (0, STATS_DRAFT.to_string()),
        (0, FINISH_REPLY.to_string()),
    ]).await;
    let db = r.db();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'creature', 'Brindle Watch', 'A big guard dog', 'It waits at the gate.\n\n## Lore\nFed by the miller.', 1, '2026-12-03 10:00:00', '2026-12-03 10:00:00')", []).unwrap();
    drop(db);
    let jid = begin(&r, 4).await;
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let log = job["result"]["log"].as_array().cloned().unwrap_or_default();
    assert!(log.iter().any(|e| e["action"] == "make_stats" && e["summary"].as_str().unwrap_or("").starts_with("Staged stats draft #")), "{log:?}");
    // a staged change of the new kind, in this project, and the entity itself untouched
    let db = r.db();
    let (kind, status, payload): (String, String, String) = db.query_row("SELECT kind, status, payload_json FROM ai_project_changes WHERE project_id=11 AND kind='entity_stats'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!((kind.as_str(), status.as_str()), ("entity_stats", "draft"));
    assert!(payload.contains("Health**: 24") && payload.contains("## Lore"), "an entity without a template gets a written section: {payload}");
    let body: String = db.query_row("SELECT body FROM entities WHERE id=801", [], |r| r.get(0)).unwrap();
    assert!(body.contains("It waits at the gate.") && !body.contains("Health**: 24"), "a draft never writes the entity: {body}");
    let obs = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({})).to_string();
    assert!(obs.contains("Staged statistics draft #"), "the agent is told what happened: {obs}");
}

#[tokio::test]
async fn make_stats_says_when_the_entity_is_not_there() {
    let make = "{\"action\":\"make_stats\",\"args\":{\"entity_id\":9999}}";
    let r = started(vec![(0, make.to_string()), (0, FINISH_REPLY.to_string())]).await;
    let jid = begin(&r, 3).await;
    let job = r.job_after(jid).await;
    let log = job["result"]["log"].as_array().cloned().unwrap_or_default();
    assert!(log.iter().any(|e| e["action"] == "make_stats" && e["summary"].as_str().unwrap_or("").starts_with("Failed:")), "{log:?}");
    let obs = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({})).to_string();
    assert!(obs.contains("could not be made"), "{obs}");
}

#[tokio::test]
async fn accept_recommended_answers_a_job_too() {
    let reply = json!({"action": "ask", "args": {"preface": "One thing.", "questions": [{"id": "tier", "question": "Which tier should this be?", "options": [{"label": "1", "description": "low"}, {"label": "2", "description": "mid", "recommended": true}]}]}}).to_string();
    let r = started(vec![(0, reply), (0, FINISH_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    r.job_after(jid).await;
    let (st, a) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/answer"), json!({"accept_recommended": true})).await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let text = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({})).to_string();
    assert!(text.contains("Which tier should this be? → 2"), "{text}");
}

fn ask_reply(question: &str, a: &str, b: &str, header: &str) -> String {
    json!({"action": "ask", "args": {"questions": [{"id": "q1", "header": header, "question": question, "options": [{"label": a}, {"label": b}]}]}}).to_string()
}

#[tokio::test]
async fn an_agent_question_the_world_already_answers_is_not_asked() {
    let r = started(vec![(0, ask_reply("Who leads the Iron Guild?", "Mara Voss", "Orrin Cale", "Leader")), (0, FINISH_REPLY.to_string())]).await;
    r.db().execute("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild is led by Mara Voss, a former smuggler.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let jid = begin(&r, 4).await;
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "no card was parked: {job}");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_asks WHERE job_id=?1", [&jid], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    let text = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({})).to_string();
    assert!(text.contains("already answer those questions"), "the agent is told the world answers it: {text}");
}

#[tokio::test]
async fn an_agent_question_the_gm_already_decided_is_not_asked() {
    let r = started(vec![(0, ask_reply("Which tier should this be?", "1", "2", "Tier")), (0, FINISH_REPLY.to_string())]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", json!({"prefs": ["Tier: 2"]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let jid = begin(&r, 4).await;
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_asks WHERE job_id=?1", [&jid], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "a remembered choice is not asked again");
}

#[tokio::test]
async fn an_agent_question_that_is_new_still_waits_and_its_options_are_grounded() {
    let r = started(vec![(0, ask_reply("Who should front the plot?", "Mara Voss", "A stranger", "Face")), (0, FINISH_REPLY.to_string())]).await;
    r.db().execute("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'character', 'Mara Voss', 'A smuggler', 'Runs the docks.', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let jid = begin(&r, 4).await;
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "waiting", "{job}");
    let q: String = r.db().query_row("SELECT questions_json FROM ai_asks WHERE job_id=?1", [&jid], |x| x.get(0)).unwrap();
    let q: Value = serde_json::from_str(&q).unwrap();
    let first = &q["questions"][0]["options"][0];
    assert!(first["entity_id"].as_i64().unwrap_or(0) > 0, "the option that names an entity carries its id: {q}");
}

// ── WB-44 verification: an agent's question with several picks ────────────────────────────────────────────────────────────────────────────────────────────

fn multi_reply() -> String {
    json!({"action": "ask", "args": {"questions": [{"id": "f", "header": "Factions", "question": "Which factions take part?", "multi": true, "options": [{"label": "Guild"}, {"label": "Church"}, {"label": "Crown"}]}]}}).to_string()
}

#[tokio::test]
async fn an_agent_question_takes_several_picks_and_the_model_sees_all_of_them() {
    let r = started(vec![(0, multi_reply()), (0, FINISH_REPLY.to_string())]).await;
    let jid = begin(&r, 4).await;
    assert_eq!(r.job_after(jid).await["status"], "waiting");
    // a value that is not a choice is refused and the job keeps waiting
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/answer"), json!({"answers": [{"id": "f", "choices": ["Guild", "Dragons"]}]})).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{v}");
    let (st, a) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/answer"), json!({"answers": [{"id": "f", "choices": ["Guild", "Crown"], "other": "pirates"}], "remember": ["f"]})).await;
    assert_eq!(st, StatusCode::OK, "{a}");
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    let text = r.seen.lock().unwrap().last().cloned().unwrap_or(json!({})).to_string();
    assert!(text.contains("Selected: Guild, Crown; Other: \\\"pirates\\\""), "the agent gets every pick: {text}");
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", json!({})).await;
    assert_eq!(v["settings"]["prefs"][0], "Factions: Guild, Crown; pirates", "{v}");
    let stored: String = r.db().query_row("SELECT answers_json FROM ai_asks WHERE job_id=?1", [&jid], |x| x.get(0)).unwrap();
    assert!(stored.contains("Guild") && stored.contains("Crown"), "{stored}");
}
