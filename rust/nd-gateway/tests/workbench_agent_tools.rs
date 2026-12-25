//! The agent's tools and room (SM-18, LM-18, LM-19) against a mock Studio: the strict schema and what happens when a server refuses it, the small toolset,
//! mistakes that use no step, repeated calls, old results, several lookups in one step, the check before finishing.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// One window for every test here: the server keeps it process-wide
const WINDOW: i64 = 32768;

struct Rig {
    t: common::TestApp,
    seen: Arc<Mutex<Vec<Value>>>,
}

/// What the mock server does with a schema: takes it, or answers 400 to one with branches (`oneOf`), or to any
#[derive(Clone, Copy, PartialEq)]
enum Takes {
    All,
    NoBranches,
    Nothing,
}

async fn rig(name: &str, replies: Vec<String>, takes: Takes) -> Rig {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let (q2, s2) = (queue.clone(), seen.clone());
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s) = (q2.clone(), s2.clone());
        async move {
            let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                return reply(200, json!({"active_model": "qwen-test", "context_length": WINDOW}));
            }
            if path.ends_with("/models") {
                return reply(200, json!({"data": [{"id": "qwen-test"}]}));
            }
            let body: Value = serde_json::from_slice(&to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            s.lock().unwrap().push(body.clone());
            let schema = &body["response_format"]["json_schema"]["schema"];
            if (takes == Takes::NoBranches && schema.get("oneOf").is_some()) || (takes == Takes::Nothing && !schema.is_null()) {
                return reply(400, json!({"error": {"message": "Failed to initialize samplers: could not parse grammar"}}));
            }
            let next = q.lock().unwrap().pop_front().unwrap_or_else(|| finish("(script ran out)"));
            reply(200, json!({"choices": [{"message": {"role": "assistant", "content": next}, "finish_reason": "stop"}]}))
        }
    }));
    let url = common::mock_studio(mock).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, seen }
}

fn call(action: &str, args: Value) -> String {
    json!({"reasoning": "r", "action": action, "args": args}).to_string()
}
fn finish(answer: &str) -> String {
    call("finish", json!({"answer": answer}))
}
fn get(id: i64) -> String {
    call("get_entity", json!({"entity_id": id}))
}
fn stage(name: &str) -> String {
    call("stage", json!({"kind": "entity", "action": "create", "title": format!("New {name}"), "payload": {"kind": "note", "name": name, "summary": "s"}}))
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn entity(&self, id: i64, name: &str, body: &str) {
        self.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'note', ?2, 's', ?3, 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, name, body]).unwrap();
    }
    async fn send(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert_eq!(status, StatusCode::OK, "{method} {path}: {text}");
        serde_json::from_str(&text).unwrap()
    }
    async fn wait(&self, jid: i64) -> Value {
        for _ in 0..400 {
            let jobs = self.send("GET", "/api/ai/projects/11/jobs", None).await;
            if let Some(j) = jobs["jobs"].as_array().unwrap().iter().find(|j| j["id"] == jid) {
                if j["status"] != "running" {
                    return j.clone();
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
        panic!("job {jid} never finished");
    }
    async fn run(&self, goal: &str, light: &str, extra: Value) -> Value {
        let mut body = json!({"goal": goal, "light": light});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let jid = self.send("POST", "/api/ai/projects/11/agent", Some(body)).await["job_id"].as_i64().unwrap();
        self.wait(jid).await
    }
    fn sent(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
}

fn messages(request: &Value) -> Vec<String> {
    request["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap_or("").to_string()).collect()
}
/// the last message of a request: what the model was told after its previous step
fn told(request: &Value) -> String {
    messages(request).pop().unwrap_or_default()
}
fn offered(request: &Value) -> Vec<String> {
    let s = &request["response_format"]["json_schema"]["schema"];
    match s["oneOf"].as_array() {
        Some(b) => b.iter().map(|b| b["properties"]["action"]["const"].as_str().unwrap().to_string()).collect(),
        None => s["properties"]["action"]["enum"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default(),
    }
}
fn actions(job: &Value) -> Vec<String> {
    job["result"]["log"].as_array().unwrap().iter().map(|l| l["action"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn a_small_model_is_offered_few_tools_and_one_branch_each() {
    let r = rig("agent_tools_small", vec![finish("done"), finish("done")], Takes::All).await;
    r.run("Who rules the harbour?", "on", json!({})).await;
    r.run("Find the quest and roll dice for it", "on", json!({})).await;
    let sent = r.sent();
    assert_eq!(offered(&sent[0]), ["search_entities", "search_project_sources", "get_entity", "stage", "make_stats", "finish", "ask"]);
    let more = offered(&sent[1]);
    assert!(more.contains(&"list_quests".to_string()) && more.contains(&"roll_dice".to_string()) && !more.contains(&"create_file".to_string()), "{more:?}");
    let system = messages(&sent[0])[0].clone();
    assert!(!system.contains("stage_many") && !system.contains("run_script") && system.contains("get_entity"), "{system}");
    // no plan and no check for a small model
    assert!(!system.contains("\"plan\"") && !sent[0]["response_format"].to_string().contains("\"plan\""));
}

#[tokio::test]
async fn a_server_that_refuses_the_schema_is_asked_with_less() {
    // no branches: the list of names is still sent, and the run goes on without using a step
    let r = rig("agent_tools_nobranch", vec![call("get_rules", json!({})), finish("done")], Takes::NoBranches).await;
    let job = r.run("look", "off", json!({"max_steps": 2})).await;
    assert_eq!((job["status"].as_str(), job["result"]["done"].as_i64()), (Some("completed"), Some(2)), "{job}");
    let sent = r.sent();
    assert_eq!(sent.len(), 3, "one refused request, then the two steps");
    assert!(sent[0]["response_format"]["json_schema"]["schema"]["oneOf"].is_array());
    for later in &sent[1..] {
        assert!(later["response_format"]["json_schema"]["schema"]["properties"]["action"]["enum"].is_array(), "{later}");
    }
    assert_eq!(sent[1]["messages"], sent[0]["messages"], "the refused request left nothing in the conversation");

    // no schema at all: asked without one, and the reply is read however it comes
    let wrapped = format!("Here is my step:\n```json\n{}\n```", finish("Plain."));
    let r = rig("agent_tools_noschema", vec![wrapped], Takes::Nothing).await;
    let job = r.run("look", "off", json!({})).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert!(r.sent().last().unwrap().get("response_format").is_none());
}

#[tokio::test]
async fn three_mistakes_use_no_step_and_the_next_ones_do() {
    let wrong = || call("delete_everything", json!({}));
    let r = rig("agent_tools_mistakes", vec![wrong(), call("get_entity", json!({})), "no".into(), wrong(), finish("done")], Takes::All).await;
    let job = r.run("look", "off", json!({"max_steps": 2})).await;
    assert_eq!((job["status"].as_str(), job["result"]["done"].as_i64()), (Some("completed"), Some(2)), "{job}");
    let log = job["result"]["log"].as_array().unwrap();
    assert_eq!(log.iter().filter(|l| l["free"] == true).count(), 3, "{log:?}");
    assert_eq!(log[3]["free"], false, "{log:?}");
    let sent = r.sent();
    let first = told(&sent[1]);
    assert!(first.starts_with("Observation (no step used)") && first.contains("\"delete_everything\" is not a tool") && first.contains("stage_many") && first.contains("make_stats"), "{first}");
    assert!(told(&sent[2]).contains("needs args {entity_id}"), "{}", told(&sent[2]));
}

#[tokio::test]
async fn a_call_made_twice_in_a_row_is_not_run_again() {
    let r = rig("agent_tools_repeat", vec![get(7), get(7), get(7), finish("done")], Takes::All).await;
    r.entity(7, "Salt Guild", "Salt.");
    let job = r.run("look", "off", json!({"max_steps": 5})).await;
    assert_eq!(actions(&job), ["get_entity", "repeat", "repeat", "finish"], "{job}");
    let sent = r.sent();
    assert!(told(&sent[2]).contains("You already did this"), "{}", told(&sent[2]));
    assert_eq!(offered(&sent[2]), ["stage", "stage_many", "finish", "ask"].iter().filter(|t| **t != "ask").map(|t| t.to_string()).collect::<Vec<_>>(), "the next step may only stage or finish");
    assert!(offered(&sent[1]).contains(&"get_entity".to_string()));
    // two dice rolls with the same notation are two different rolls
    let roll = || call("roll_dice", json!({"notation": "2d6"}));
    let r = rig("agent_tools_dice", vec![roll(), roll(), finish("done")], Takes::All).await;
    assert_eq!(actions(&r.run("roll", "off", json!({})).await), ["roll_dice", "roll_dice", "finish"]);
}

#[tokio::test]
async fn a_small_model_sees_only_three_results_whole() {
    let r = rig("agent_tools_shrink", vec![get(1), get(2), get(3), get(4), get(5), finish("done")], Takes::All).await;
    for i in 1..=5 {
        r.entity(i, &format!("Place {i}"), &"word ".repeat(400));
    }
    r.run("look", "on", json!({"max_steps": 8})).await;
    let last = messages(r.sent().last().unwrap());
    let results: Vec<&String> = last.iter().filter(|m| m.starts_with("Observation (step ")).collect();
    assert_eq!(results.len(), 5);
    assert_eq!(results.iter().filter(|m| m.ends_with("…(shortened)") && m.chars().count() < 320).count(), 2, "{:?}", results.iter().map(|m| m.len()).collect::<Vec<_>>());
    assert!(results[2..].iter().all(|m| m.chars().count() > 1500), "the newest three stay");
}

#[tokio::test]
async fn a_large_model_sees_a_long_entity_whole_and_shortens_only_once_it_must() {
    let mut script: Vec<String> = (1..=14).map(get).collect();
    script.push(finish("done"));
    let r = rig("agent_tools_room", script, Takes::All).await;
    r.entity(1, "Place 1", &format!("{} END-OF-1", "word ".repeat(2900)));
    for i in 2..=14 {
        r.entity(i, &format!("Place {i}"), &format!("{} END-OF-{i}", "word ".repeat(1200)));
    }
    let job = r.run("look", "off", json!({"max_steps": 20})).await;
    assert_eq!(job["status"], "completed", "{job}");
    let sent = r.sent();
    assert!(told(&sent[1]).contains("END-OF-1"), "about 14,500 characters, all of them shown");
    // requests whose earlier messages differ from the request before: each one is the prompt read again
    let changed: Vec<usize> = (1..sent.len()).filter(|&i| {
        let (before, now) = (messages(&sent[i - 1]), messages(&sent[i]));
        now[..before.len()] != before[..]
    }).collect();
    assert_eq!(changed.len(), 1, "shortened in one go, not at every step: {changed:?}");
    let after = messages(&sent[changed[0]]);
    assert!(after.iter().filter(|m| m.ends_with("…(shortened)")).count() >= 3, "several at once");
    assert!(after.last().unwrap().contains("END-OF-"), "the newest stays whole");
    assert_eq!(after[1], messages(&sent[0])[1], "the goal stays");
}

#[tokio::test]
async fn a_compact_model_sees_less_of_each_result() {
    let r = rig("agent_tools_compact", vec![get(1), finish("done")], Takes::All).await;
    r.entity(1, "Place", &format!("{} THE-END", "word ".repeat(2900)));
    r.run("look", "compact", json!({})).await;
    let n = told(&r.sent()[1]).chars().count();
    assert!((7_900..8_100).contains(&n), "{n}");
}

#[tokio::test]
async fn several_lookups_in_one_step_keep_their_order_and_refuse_writing() {
    let read = call("read", json!({"calls": [
        {"action": "get_entity", "args": {"entity_id": 2}},
        {"action": "get_entity", "args": {"entity_id": 999}},
        {"action": "stage", "args": {"kind": "entity", "payload": {"name": "Sneaked"}}},
        {"action": "get_entity", "args": {"entity_id": "E1"}},
        {"action": "get_rules", "args": {}}
    ]}));
    let r = rig("agent_tools_read", vec![read, finish("Both [E1] [E2].")], Takes::All).await;
    r.entity(1, "First Guild", "Alpha text.");
    r.entity(2, "Second Guild", "Beta text.");
    let job = r.run("compare", "off", json!({})).await;
    assert_eq!(actions(&job), ["read", "finish"], "{job}");
    let shown = told(&r.sent()[1]);
    let at = |s: &str| shown.find(s).unwrap_or_else(|| panic!("{s} in {shown}"));
    assert!(at("1. get_entity") < at("Beta text.") && at("Beta text.") < at("2. get_entity") && at("2. get_entity") < at("No such entity"), "{shown}");
    assert!(at("3. stage") < at("Not run: \"stage\" is not a read tool") && at("4. get_entity") < at("Alpha text."), "{shown}");
    assert!(shown.contains("Only the first 4 calls were run.") && !shown.contains("5. "), "{shown}");
    let staged: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_changes", [], |x| x.get(0)).unwrap();
    assert_eq!(staged, 0, "nothing was written through a read");
    let cites = job["result"]["citations"].to_string();
    assert!(cites.contains("E1") && cites.contains("E2"), "{cites}");
    // the schema offers read calls only, one to four of them
    let branch = r.sent()[0]["response_format"]["json_schema"]["schema"]["oneOf"].as_array().unwrap().iter().find(|b| b["properties"]["action"]["const"] == "read").cloned().unwrap();
    assert_eq!(branch["properties"]["args"]["properties"]["calls"]["maxItems"], 4);
    assert!(!branch.to_string().contains("\"const\":\"stage\""));
}

#[tokio::test]
async fn a_large_model_plans_first_and_checks_its_drafts_once_before_finishing() {
    let first = json!({"reasoning": "r", "plan": "Stage the note, then finish.", "action": "stage", "args": {"kind": "entity", "action": "create", "title": "New Lamp", "payload": {"kind": "note", "name": "Lamp", "summary": "s"}}}).to_string();
    let r = rig("agent_tools_check", vec![first, finish("First answer."), finish("Checked answer.")], Takes::All).await;
    let job = r.run("Draft a note about the lamp", "off", json!({"max_steps": 2})).await;
    assert_eq!(actions(&job), ["plan", "stage", "check", "finish"], "{job}");
    assert_eq!((job["status"].as_str(), job["result"]["done"].as_i64()), (Some("completed"), Some(2)), "the check costs no step: {job}");
    let sent = r.sent();
    assert_eq!(sent.len(), 3);
    assert!(sent[0]["response_format"].to_string().contains("\"plan\"") && !sent[1]["response_format"].to_string().contains("\"plan\""), "the first step only");
    assert_eq!(sent[0]["messages"][0], sent[2]["messages"][0], "one system prompt for the run");
    let check = told(&sent[2]);
    assert!(check.starts_with("Before you finish") && check.contains("Draft a note about the lamp") && check.contains("New Lamp"), "{check}");
    let report: String = r.db().query_row("SELECT body FROM ai_project_artifacts WHERE kind='agent_report'", [], |x| x.get(0)).unwrap();
    assert!(report.contains("Checked answer."), "{report}");

    // the check leads to one more draft; if the run then ends without another finish, the answer in hand counts
    let r = rig("agent_tools_check_more", vec![stage("One"), finish("Answer in hand."), stage("Two")], Takes::All).await;
    let job = r.run("Draft two notes", "off", json!({"max_steps": 2})).await;
    assert_eq!((job["status"].as_str(), job["result"]["staged"].as_array().map(Vec::len)), (Some("completed"), Some(2)), "{job}");
    let report: String = r.db().query_row("SELECT body FROM ai_project_artifacts WHERE kind='agent_report'", [], |x| x.get(0)).unwrap();
    assert!(report.contains("Answer in hand."), "{report}");

    // a question with nothing to make is not checked
    let r = rig("agent_tools_nocheck", vec![finish("The guild.")], Takes::All).await;
    r.run("Who rules the harbour?", "off", json!({})).await;
    assert_eq!(r.sent().len(), 1);
}

#[tokio::test]
async fn a_question_to_the_gm_keeps_what_was_read_whole() {
    let ask = call("ask", json!({"questions": [{"id": "tone", "question": "Which tone should the note take?", "options": [{"label": "Grim"}, {"label": "Light"}]}]}));
    let r = rig("agent_tools_resume", vec![get(1), ask, finish("done")], Takes::All).await;
    r.entity(1, "Place", &format!("{} THE-END", "word ".repeat(2000)));
    let job = r.run("look", "off", json!({})).await;
    assert_eq!(job["status"], "waiting", "{job}");
    assert!(job["result"].get("state").is_none(), "the saved conversation is not sent to the page");
    let jid = job["id"].as_i64().unwrap();
    r.send("POST", &format!("/api/ai/projects/11/jobs/{jid}/answer"), Some(json!({"answers": [{"id": "tone", "choices": ["Grim"]}]}))).await;
    assert_eq!(r.wait(jid).await["status"], "completed");
    let sent = r.sent();
    let resumed = messages(sent.last().unwrap());
    assert!(resumed.iter().any(|m| m.contains("THE-END")), "the result was saved whole");
    assert!(resumed.last().unwrap().contains("Observation (the GM answered)"));
    assert_eq!(sent.last().unwrap()["messages"][0], sent[0]["messages"][0], "the run goes on with the prompt it began with");
}
