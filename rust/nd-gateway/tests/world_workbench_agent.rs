//! World Workbench: ranked retrieval, the tool-loop agent (reads, stages, never applies; bounded; cancellable), the deep continuity audit and the schedule loop.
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
    /// the model Studio says it holds
    loaded: Arc<Mutex<String>>,
}

/// A gateway on a temp DB with one project (id 11) and a mock model that answers each request with the next scripted (delay in ms, reply text).
async fn rig(name: &str, replies: Vec<(u64, String)>) -> Rig {
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let (q2, s2) = (queue.clone(), seen.clone());
    let loaded = Arc::new(Mutex::new("unsloth/Inkling-2-Mini-GGUF".to_string()));
    let l2 = loaded.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s, l) = (q2.clone(), s2.clone(), l2.clone());
        async move {
            if req.uri().path().ends_with("/models") {
                return axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(json!({"data": [{"id": "test-model"}]}).to_string())).unwrap();
            }
            if req.uri().path() == "/api/inference/status" {
                // what Unsloth Studio reports for the loaded model (its Effort slider)
                let holds = l.lock().unwrap().clone();
                if !holds.contains("Inkling") {
                    return axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(json!({"active_model": holds}).to_string())).unwrap();
                }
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
    Rig { app, gm, cfg, _dir: dir, seen, loaded }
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
    /// A model name no other test uses: what Studio "has loaded" is remembered per asked name for the whole test process (model_profile::detected)
    fn own_model(&self, name: &str) {
        self.db().execute("UPDATE app_settings SET llm_model = ?1", [name]).unwrap();
        *self.loaded.lock().unwrap() = name.into();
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

#[tokio::test]
async fn retrieval_returns_the_passages_that_match_not_the_whole_source() {
    let r = rig("rank", vec![]).await;
    let long = format!(
        "The dragon Vharr sleeps under the north mountain.\nIts hoard is guarded by ash golems.\n{}\nThe tax collector of Brindle takes one coin in ten from every farm.\nHe is hated, and he is never alone.\n{}\nThe harvest festival is in autumn.",
        "Filler about roads and weather. ".repeat(60),
        "More filler about roads and weather. ".repeat(60)
    );
    let db = r.db();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'location', 'Brindle', 'A farming town', ?1, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", [&long]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (802, 1, 'location', 'Saltmere', 'A fishing port', 'Gulls and nets.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (803, 1, 'location', 'Pinned Place', 'Always in view', 'Pinned text about nothing in particular.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    drop(db);
    for id in [801, 802, 803] {
        let (s, b) = r.call("POST", "/api/ai/projects/11/sources", json!({"kind": "entity", "ref": id.to_string()})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    let sid: i64 = r.db().query_row("SELECT id FROM ai_project_sources WHERE ref='803'", [], |x| x.get(0)).unwrap();
    r.db().execute("UPDATE ai_project_sources SET pinned=1 WHERE id=?1", [sid]).unwrap();

    let (s, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "Who is the tax collector?", "limit": 5})).await;
    assert_eq!(s, StatusCode::OK, "{ev}");
    let cites = ev["citations"].as_array().unwrap();
    assert_eq!(cites[0]["title"], "Brindle", "the pinned source does not outrank a strong match: {ev}");
    let excerpt = cites[0]["excerpt"].as_str().unwrap();
    assert!(excerpt.contains("tax collector of Brindle"), "the matching passage is quoted: {excerpt}");
    assert!(!excerpt.contains("dragon Vharr"), "the unrelated passage of the same source is not sent: {excerpt}");
    assert!(excerpt.chars().count() < 2600, "only the best passages, not the whole body ({} chars)", excerpt.chars().count());
    assert!(cites.iter().any(|c| c["title"] == "Pinned Place"), "a pinned source stays in view");
    assert!(!cites.iter().any(|c| c["title"] == "Saltmere"), "a source with no matching word is left out: {ev}");
    let labels: Vec<&str> = cites.iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(labels, ["S1", "S2"]);

    // a token budget instead of a fixed count: it keeps what fits (the first passage always), and numbering stays S1, S2, ...
    let (_, small) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "Who is the tax collector?", "max_tokens": 30})).await;
    assert_eq!(small["citations"].as_array().unwrap().len(), 1, "a tiny budget keeps only the best passage: {small}");
    let (_, big) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "Who is the tax collector?", "max_tokens": 20000, "per_source": 3})).await;
    assert_eq!(big["citations"].as_array().unwrap().len(), 2, "a large budget keeps all the matching sources: {big}");
    // paging: the first page under a tiny budget leaves `more`, the next page continues after it with its own numbering and never repeats a source
    assert_eq!((small["more"].as_bool(), small["next_offset"].as_u64()), (Some(true), Some(1)), "{small}");
    let (_, page2) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "Who is the tax collector?", "max_tokens": 30, "offset": 1, "label_base": 1})).await;
    assert_eq!(page2["citations"][0]["id"], "S2", "{page2}");
    assert_ne!(page2["citations"][0]["title"], small["citations"][0]["title"], "{page2}");
    assert_eq!(page2["more"], false, "{page2}");
    assert!(big["tokens_estimate"].as_u64().unwrap() > 0 && big["tokens_estimate"].as_u64().unwrap() <= 20000, "{big}");
}

#[tokio::test]
async fn the_agent_looks_things_up_and_stages_but_never_applies() {
    let script = vec![
        (0, json!({"action": "search_entities", "args": {"query": "Rusk"}}).to_string()),
        (0, json!({"action": "delete_everything", "args": {}}).to_string()),
        (0, "I think I should look at Rusk".to_string()),
        (0, json!({"action": "get_entity", "args": {"entity_id": 701}}).to_string()),
        (0, json!({"action": "stage", "args": {"kind": "entity", "action": "create", "title": "Rusk's brother", "payload": {"kind": "npc", "name": "Agent Made", "summary": "Rusk's brother"}}}).to_string()),
        (0, json!({"action": "stage", "args": {"kind": "bogus", "payload": {}}}).to_string()),
        (0, json!({"action": "finish", "args": {"answer": "Warden Rusk [E701] has no brother on record; I staged one for review."}}).to_string()),
        // (LM-18) a large model is asked to compare its drafts with the goal, and finishes again
        (0, json!({"action": "finish", "args": {"answer": "Warden Rusk [E701] has no brother on record; I staged one for review."}}).to_string()),
    ];
    let r = rig("agent", script).await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (701, 1, 'character', 'Warden Rusk', 'Keeps the gate', 'b', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();

    let (s, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": ""})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{b}");
    let (s, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "Find Rusk's family", "max_steps": 8})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "completed", "{job}");
    let res = &job["result"];
    // (SM-18) the unknown tool, the reply that is no JSON and the stage of no known kind use no step
    assert_eq!(res["done"], 4);
    let actions: Vec<&str> = res["log"].as_array().unwrap().iter().map(|l| l["action"].as_str().unwrap()).collect();
    assert_eq!(actions, ["search_entities", "refused", "invalid", "get_entity", "stage", "stage", "check", "finish"], "{res}");
    assert_eq!(res["staged"].as_array().unwrap().len(), 1, "only the valid draft was staged: {res}");

    let db = r.db();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE name='Agent Made'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "the agent never applies a change");
    let (status, kind): (String, String) = db.query_row("SELECT status, kind FROM ai_project_changes", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((status.as_str(), kind.as_str()), ("draft", "entity"));
    let (akind, body, cites): (String, String, String) = db.query_row("SELECT kind, body, citations_json FROM ai_project_artifacts", [], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).unwrap();
    assert_eq!(akind, "agent_report");
    assert!(body.contains("has no brother on record") && body.contains("nothing is applied"), "{body}");
    assert!(cites.contains("E701"), "the entity it read is cited: {cites}");
    // the model was shown the observation of its lookup
    let seen = r.seen.lock().unwrap();
    assert!(seen.iter().any(|req| req.to_string().contains("Warden Rusk")), "the lookup result went back to the model");
    assert!(seen.iter().any(|req| req.to_string().contains("is not a tool")), "an unknown tool was refused to the model, not run");
}

#[tokio::test]
async fn the_agent_stops_at_its_step_limit_and_can_be_cancelled() {
    // it never finishes: three steps, then it is stopped
    let looping: Vec<(u64, String)> = (0..10).map(|_| (0, json!({"action": "get_rules", "args": {}}).to_string())).collect();
    let r = rig("agent_limit", looping).await;
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "Loop forever", "max_steps": 3})).await;
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "incomplete", "{job}");
    assert_eq!(job["result"]["done"], 3);
    assert_eq!(r.seen.lock().unwrap().len(), 3, "the model was asked three times, no more");

    // cancelled while the model is thinking: it stays cancelled and leaves no report
    let slow = rig("agent_cancel", vec![(700, json!({"action": "get_rules", "args": {}}).to_string()); 5]).await;
    let (_, b) = slow.call("POST", "/api/ai/projects/11/agent", json!({"goal": "Slow", "max_steps": 5})).await;
    let jid = b["job_id"].as_i64().unwrap();
    let (s, _) = slow.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), json!({})).await;
    assert_eq!(s, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(1800)).await;
    let (status, artifacts): (String, i64) = {
        let db = slow.db();
        (db.query_row("SELECT status FROM ai_project_jobs WHERE id=?1", [jid], |x| x.get(0)).unwrap(), db.query_row("SELECT COUNT(*) FROM ai_project_artifacts", [], |x| x.get(0)).unwrap())
    };
    assert_eq!(status, "cancelled");
    assert_eq!(artifacts, 0);
    assert!(slow.seen.lock().unwrap().len() <= 2, "the loop stopped asking the model once cancelled");
}

#[tokio::test]
async fn the_deep_audit_reports_dangling_references_and_only_quoted_contradictions() {
    let piece_hit = "Duke Voss rules the Iron Guild from the capital";
    let model_reply = json!({"findings": [
        {"severity": "high", "kind": "faction", "title": "Who rules the Iron Guild", "detail": "Two pages disagree", "quote_a": piece_hit, "quote_b": "Duke Voss was exiled before the Iron Guild was founded", "refs": ["E901", "E902"]},
        {"severity": "high", "kind": "timeline", "title": "Invented problem", "detail": "d", "quote_a": "This sentence is not in the world at all", "quote_b": "", "refs": []},
    ]}).to_string();
    // (SM-19) the "high" finding that quotes the text is asked about once more
    let r = rig("deep", vec![(0, model_reply), (0, json!({"contradiction": true}).to_string())]).await;
    let db = r.db();
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap(); // a link whose target was deleted outside the app
    for (id, name, body) in [(901, "Duke Voss", format!("{piece_hit}.")), (902, "Iron Guild", "Duke Voss was exiled before the Iron Guild was founded.".to_string())] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, 'x', ?3, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, name, body]).unwrap();
    }
    db.execute("INSERT INTO entity_links (source_id, target_id) VALUES (901, 998)", []).unwrap();
    db.execute("INSERT INTO entity_links (source_id, target_id) VALUES (901, 902)", []).unwrap();
    db.execute("INSERT INTO game_sessions (world_id, session_num, title, summary, npcs_json, created_at, updated_at) VALUES (1, 1, 'The siege', 's', ?1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')",
        [json!([{"entity_id": 902, "name": "Iron Guild", "kind": "entity"}, {"entity_id": 999, "name": "Gone", "kind": "entity"}, {"pc_id": 5, "name": "A PC", "kind": "pc"}]).to_string()]).unwrap();
    db.execute("INSERT INTO quests (world_id, title, summary, body, linked_entities_json, created_at, updated_at) VALUES (1, 'Find the duke', 's', 'b', '[901, 997]', '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    let before: (i64, i64, i64) = (
        db.query_row("SELECT COUNT(*) FROM entities", [], |x| x.get(0)).unwrap(),
        db.query_row("SELECT COUNT(*) FROM entity_links", [], |x| x.get(0)).unwrap(),
        db.query_row("SELECT COUNT(*) FROM quests", [], |x| x.get(0)).unwrap(),
    );
    drop(db);

    let (s, b) = r.call("POST", "/api/ai/projects/11/audit/deep", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert_eq!(job["result"]["model_findings"], 1, "the finding whose quote is not in the text is dropped: {job}");
    assert_eq!(job["result"]["applied"], false);

    let body: String = r.db().query_row("SELECT body FROM ai_project_artifacts WHERE kind='audit' AND title='Deep continuity audit'", [], |x| x.get(0)).unwrap();
    let findings: Vec<Value> = serde_json::from_str(&body).unwrap();
    let dangling: Vec<&Value> = findings.iter().filter(|f| f["kind"] == "dangling_reference").collect();
    assert_eq!(dangling.len(), 3, "link, session NPC and quest link, each once (a PC and live ids are fine): {body}");
    assert!(dangling.iter().any(|f| f["missing_entity_id"] == 998 && f["entity_id"] == 901));
    assert!(dangling.iter().any(|f| f["missing_entity_id"] == 999 && f["session_id"].is_i64()));
    assert!(dangling.iter().any(|f| f["missing_entity_id"] == 997 && f["quest_id"].is_i64()));
    let model: Vec<&Value> = findings.iter().filter(|f| f["source"] == "model").collect();
    assert_eq!(model.len(), 1);
    assert_eq!(model[0]["verified"], false);
    assert_eq!(model[0]["kind"], "contradiction_faction");
    assert_eq!(model[0]["quotes"].as_array().unwrap().len(), 2);
    assert_eq!((model[0]["confirmed"].as_bool(), model[0]["severity"].as_str()), (Some(true), Some("high")));
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "one piece, one confirmation");
    assert!(seen[1]["messages"].to_string().contains("Is this a real contradiction?"), "{}", seen[1]);

    // a report, not a repair
    let db = r.db();
    let after: (i64, i64, i64) = (
        db.query_row("SELECT COUNT(*) FROM entities", [], |x| x.get(0)).unwrap(),
        db.query_row("SELECT COUNT(*) FROM entity_links", [], |x| x.get(0)).unwrap(),
        db.query_row("SELECT COUNT(*) FROM quests", [], |x| x.get(0)).unwrap(),
    );
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_due_audit_schedule_runs_when_the_loop_ticks() {
    let r = rig("sched", vec![]).await;
    let (s, b) = r.call("POST", "/api/ai/projects/11/schedule", json!({"enabled": true, "mode": "audit", "interval_hours": 6})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    // not due yet: nothing happens
    let cfg = r.cfg.clone();
    tokio::task::spawn_blocking(move || nd_gateway::world_workbench::run_due_schedules(&cfg)).await.unwrap();
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_artifacts", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    // due: it runs once and books the next run
    r.db().execute("UPDATE ai_project_schedules SET next_run_at=1 WHERE project_id=11", []).unwrap();
    let cfg = r.cfg.clone();
    tokio::task::spawn_blocking(move || nd_gateway::world_workbench::run_due_schedules(&cfg)).await.unwrap();
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_artifacts WHERE kind='audit'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    let next: i64 = r.db().query_row("SELECT next_run_at FROM ai_project_schedules WHERE project_id=11", [], |x| x.get(0)).unwrap();
    assert!(next > 1_700_000_000, "the next run is booked: {next}");
}

#[tokio::test]
async fn the_workbench_has_a_nav_entry_a_sidebar_button_and_a_reports_tab() {
    let r = rig("nav", vec![]).await;
    let get = |path: &'static str| {
        let (app, gm) = (r.app.clone(), r.gm.clone());
        async move {
            let req = Request::builder().method("GET").uri(path).header(header::COOKIE, &gm).body(Body::empty()).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let status = resp.status();
            (status, String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string())
        }
    };
    let (s, page) = get("/workbench").await;
    assert_eq!(s, StatusCode::OK, "the Workbench has its own page");
    for needle in ["project-source-list", "data-wb-panel=\"agent\"", "data-wb-panel=\"reports\"", "data-wb-panel=\"project\"", "project-change-list", "/static/js/workbench.js"] {
        assert!(page.contains(needle), "the page holds {needle}");
    }
    // the chat page keeps its sidebar button, and points at the page instead of holding the panels
    let (s, chat) = get("/ai").await;
    assert_eq!(s, StatusCode::OK);
    assert!(chat.contains("onclick=\"openWorkbench()\"") && chat.contains("project-workbench-href"));
    assert!(!chat.contains("project-report-list"), "the panels moved to the Workbench page");
    let (s, home) = get("/quests").await;
    assert_eq!(s, StatusCode::OK);
    assert!(home.contains("/workbench"), "the entry is on every page, not only /ai");
}

#[tokio::test]
async fn the_player_preview_follows_shares_quests_facts_and_hiding_blocks() {
    let r = rig("preview", vec![]).await;
    let db = r.db();
    // a player of world 1
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (77, 'p77@example.test', 'x', 'P77', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 77, 'player')", []).unwrap();
    let member: i64 = db.query_row("SELECT COUNT(*) FROM world_memberships WHERE user_id=77", [], |x| x.get(0)).unwrap();
    assert_eq!(member, 1, "test player exists");
    let ins = |id: i64, name: &str, body: &str, vis: i64| {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, '', ?3, ?4, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, name, body, vis]).unwrap();
    };
    ins(601, "Open Hall", "The hall is open. [gmonly]The throne hides a trapdoor.[/gmonly] Dragons are rumoured.", 1);
    ins(602, "Secret Vault", "The vault holds a dragon egg.", 0);
    ins(603, "Shared Vault", "A vault shared with this player: a dragon scale.", 0);
    db.execute("INSERT INTO entity_player_access (entity_id, user_id) VALUES (603, 77)", []).unwrap();
    db.execute("INSERT INTO quests (world_id, title, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'Dragon hunt', 'Find the dragon', 'b', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO quests (world_id, title, summary, body, visible_to_players, created_at, updated_at) VALUES (1, 'Hidden dragon plot', 'GM dragon plan', 'b', 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO facts (world_id, content, visible_to_players, created_at, updated_at) VALUES (1, 'Every dragon fears silver.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO facts (world_id, content, visible_to_players, created_at, updated_at) VALUES (1, 'The dragon is the duke in disguise.', 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    drop(db);
    let (s, b) = r.call("POST", "/api/ai/projects/11/player-evidence-preview", json!({"player_id": 77, "query": "dragon"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let all = b.to_string();
    let titles: Vec<&str> = b["matches"].as_array().unwrap().iter().map(|m| m["title"].as_str().unwrap()).collect();
    assert!(titles.contains(&"Open Hall") && titles.contains(&"Shared Vault"), "visible and shared entities: {titles:?}");
    assert!(titles.contains(&"Dragon hunt") && titles.iter().any(|t| t.starts_with("Fact #")), "visible quest and fact: {titles:?}");
    assert!(!titles.contains(&"Secret Vault") && !titles.contains(&"Hidden dragon plot"), "hidden things stay out: {titles:?}");
    assert!(!all.contains("trapdoor") && !all.contains("duke in disguise") && !all.contains("dragon egg"), "no GM text reaches the preview: {all}");
    // labels match the order returned
    for (n, m) in b["matches"].as_array().unwrap().iter().enumerate() {
        assert_eq!(m["citation"], format!("P{}", n + 1));
        assert_eq!(b["citations"][n]["id"], m["citation"]);
    }
}

#[tokio::test]
async fn reports_can_be_deleted_and_web_sources_stay_off_private_addresses() {
    let r = rig("web", vec![]).await;
    r.db().execute("INSERT INTO ai_project_artifacts (world_id, project_id, kind, title, body, citations_json, status, created_at, updated_at) VALUES (1, 11, 'report', 'Old', 'b', '[]', 'review', 1, 1)", []).unwrap();
    let aid: i64 = r.db().query_row("SELECT id FROM ai_project_artifacts", [], |x| x.get(0)).unwrap();
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/artifacts/{}/delete", aid + 50), json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, b) = r.call("POST", &format!("/api/ai/projects/11/artifacts/{aid}/delete"), json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert!(b["artifacts"].as_array().unwrap().is_empty());

    // the gateway never fetches an address inside the network: the card says why
    let (s, b) = r.call("POST", "/api/ai/projects/11/sources", json!({"kind": "web", "ref": "http://127.0.0.1:9/secret"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let card = &b["sources"][0];
    assert!(card["excerpt"].as_str().unwrap().contains("not a public web page"), "{card}");
}

#[tokio::test]
async fn a_project_starts_with_the_whole_world_as_its_sources() {
    let r = rig("world_src", vec![]).await;
    let db = r.db();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (501, 1, 'character', 'Captain Orlo', 'A smuggler', 'Orlo smuggles glowstone past the harbour toll.', 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO facts (world_id, content, visible_to_players, created_at, updated_at) VALUES (1, 'Glowstone is outlawed in the harbour district.', 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO ai_project_files (project_id, world_id, name, size, text) VALUES (11, 1, 'smugglers.md', 10, 'The glowstone ring is run from the old lighthouse.')", []).ok();
    drop(db);

    // nothing was added by hand: the built-in groups are there
    let (s, b) = r.call("GET", "/api/ai/projects/11/sources", Value::Null).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let groups: Vec<&str> = b["sources"].as_array().unwrap().iter().filter(|x| x["kind"] == "world").map(|x| x["ref"].as_str().unwrap()).collect();
    assert_eq!(groups, ["rules", "entities", "quests", "facts", "sessions", "files"], "{b}");
    assert!(b["sources"].as_array().unwrap().iter().any(|x| x["title"].as_str().unwrap().starts_with("All world entities (")));
    // listing again adds nothing
    let (_, b2) = r.call("GET", "/api/ai/projects/11/sources", Value::Null).await;
    assert_eq!(b2["sources"].as_array().unwrap().len(), 6);

    // a question finds the world's own text, GM-only pages included (the Workbench is the GM's), with a label per hit
    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "glowstone harbour", "limit": 8})).await;
    let titles: Vec<String> = ev["citations"].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap().to_string()).collect();
    assert!(titles.iter().any(|t| t.starts_with("Captain Orlo")), "{titles:?}");
    assert!(titles.iter().any(|t| t.starts_with("Fact #")), "{titles:?}");
    assert!(titles.iter().any(|t| t == "smugglers.md"), "project files are searched too: {titles:?}");
    assert_eq!(ev["citations"][0]["id"], "S1");

    // an entity also added by hand is not cited twice
    r.call("POST", "/api/ai/projects/11/sources", json!({"kind": "entity", "ref": "501"})).await;
    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "glowstone", "limit": 8})).await;
    assert_eq!(ev["citations"].as_array().unwrap().iter().filter(|c| c["title"].as_str().unwrap().starts_with("Captain Orlo")).count(), 1);

    // built-ins cannot be removed, only switched off
    let (_, b) = r.call("GET", "/api/ai/projects/11/sources", Value::Null).await;
    let ent = b["sources"].as_array().unwrap().iter().find(|x| x["ref"] == "entities" && x["kind"] == "world").unwrap()["id"].as_i64().unwrap();
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/sources/{ent}/delete"), json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/sources/{ent}"), json!({"included": false})).await;
    assert_eq!(s, StatusCode::OK);
    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "glowstone", "limit": 8})).await;
    let titles: Vec<String> = ev["citations"].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap().to_string()).collect();
    assert!(titles.iter().any(|t| t.starts_with("Fact #")) && !titles.iter().any(|t| t.contains("(character)")), "entities are off, facts still on: {titles:?}");

    // the project's source policy narrows it: explicit sources only = no built-ins
    r.db().execute("UPDATE ai_projects SET instructions_json='{\"source_policy\":\"explicit_sources\"}' WHERE id=11", []).unwrap();
    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "glowstone", "limit": 8})).await;
    assert!(!ev["citations"].as_array().unwrap().iter().any(|c| c["title"].as_str().unwrap().starts_with("Fact #")), "{ev}");
}

#[tokio::test]
async fn an_auto_applying_project_writes_the_agents_drafts_and_they_can_be_undone() {
    let stage = |name: &str| json!({"action": "stage", "args": {"kind": "entity", "action": "create", "title": name, "payload": {"kind": "note", "name": name, "summary": "s", "body": "b"}}}).to_string();
    let finish = json!({"action": "finish", "args": {"answer": "Done"}}).to_string();
    let r = rig("auto", vec![(0, stage("Auto Note")), (0, finish.clone()), (0, finish.clone()), (0, stage("Held Note")), (0, finish.clone()), (0, finish)]).await;

    // default policy: only a draft
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "add a note"})).await;
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["result"]["applied"], json!([]), "{job}");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Auto Note'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "propose-only never writes");
    r.db().execute("DELETE FROM ai_project_changes", []).unwrap();

    // auto-apply: written at once, listed as applied, undoable
    r.db().execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "add a note"})).await;
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "completed", "{job}");
    let applied = job["result"]["applied"].as_array().unwrap().clone();
    assert_eq!(applied.len(), 1, "{job}");
    let (name, kind): (String, String) = r.db().query_row("SELECT name, kind FROM entities WHERE name='Held Note'", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((name.as_str(), kind.as_str()), ("Held Note", "note"));
    let status: String = r.db().query_row("SELECT status FROM ai_project_changes WHERE id=?1", [applied[0].as_i64().unwrap()], |x| x.get(0)).unwrap();
    assert_eq!(status, "applied");
    let body: String = r.db().query_row("SELECT body FROM ai_project_artifacts WHERE kind='agent_report' ORDER BY id DESC LIMIT 1", [], |x| x.get(0)).unwrap();
    assert!(body.contains("Applied to the world automatically"), "{body}");
    // the model was warned that its drafts are live
    assert!(r.seen.lock().unwrap().iter().any(|q| q.to_string().contains("auto-applies")));
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{}/undo", applied[0].as_i64().unwrap()), json!({})).await;
    assert_eq!(s, StatusCode::OK);
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Held Note'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "undo removes what the agent added");
}

#[tokio::test]
async fn a_draft_can_be_discarded_but_an_applied_change_cannot() {
    let r = rig("discard", vec![]).await;
    let stage = |op: &'static str, name: &'static str| {
        let r = &r;
        async move {
            let (s, b) = r.call("POST", "/api/ai/projects/11/changes", json!({"operation_id": op, "kind": "entity", "action": "create", "title": name, "payload": {"kind": "note", "name": name, "summary": "s"}})).await;
            assert_eq!(s, StatusCode::OK, "{b}");
            b["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap()
        }
    };
    let (a, b) = (stage("a", "Keep").await, stage("b", "Drop").await);
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{b}/discard"), json!({})).await;
    assert_eq!(s, StatusCode::OK);
    let st: String = r.db().query_row("SELECT status FROM ai_project_changes WHERE id=?1", [b], |x| x.get(0)).unwrap();
    assert_eq!(st, "discarded");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Drop'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "discarding changes nothing in the world");
    // a discarded draft cannot be applied by mistake
    let (_, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{a}/apply"), json!({})).await;
    let (s, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{a}/discard"), json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "an applied change is undone, not discarded");
    let (s, _) = r.call("POST", "/api/ai/projects/11/changes/9999/discard", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn adding_the_same_source_twice_keeps_one() {
    let r = rig("dupe", vec![]).await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (31, 1, 'location', 'Gate', 's', 'b', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    for _ in 0..3 {
        let (s, _) = r.call("POST", "/api/ai/projects/11/sources", json!({"kind": "entity", "ref": "31"})).await;
        assert_eq!(s, StatusCode::OK);
    }
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_sources WHERE kind='entity'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    // adding it again as pinned pins the one that is there
    r.call("POST", "/api/ai/projects/11/sources", json!({"kind": "entity", "ref": "31", "pinned": true})).await;
    let p: i64 = r.db().query_row("SELECT pinned FROM ai_project_sources WHERE kind='entity'", [], |x| x.get(0)).unwrap();
    assert_eq!(p, 1);
}

#[tokio::test]
async fn a_playbook_always_has_a_task_and_the_projects_brief() {
    let r = rig("playbook", vec![]).await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (51, 1, 'organization', 'Iron Guild', 's', 'The Iron Guild is funded by the salt barons of Brindle.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    r.db().execute("UPDATE ai_projects SET notes='Grim tone.', instructions_json='{\"goal\":\"Map the guild politics\",\"style\":\"terse\"}' WHERE id=11", []).unwrap();
    let last_prompt = |r: &Rig| -> (String, String) {
        r.db().query_row("SELECT messages_json, system FROM chat_jobs ORDER BY id DESC LIMIT 1", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap()
    };

    // a goal typed for this run wins, and the evidence is searched for it
    let (s, b) = r.call("POST", "/api/ai/projects/11/playbooks/deep_research/run", json!({"goal": "who funds the Iron Guild"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (msgs, system) = last_prompt(&r);
    assert!(msgs.contains("Goal: who funds the Iron Guild") && msgs.contains("salt barons"), "{msgs}");
    assert!(msgs.contains("Style: terse") && msgs.contains("Project notes: Grim tone.") && msgs.contains("Write the result now"), "{msgs}");
    assert!(system.contains("do not ask the GM for more input"), "the model is told to deliver, not to wait: {system}");
    let job = &b["jobs"][0];
    assert_eq!(job["result"]["goal"], "who funds the Iron Guild");
    assert!(job["result"]["citations"].as_array().is_some_and(|c| !c.is_empty()), "the evidence is kept with the job: {job}");

    // nothing typed: the project's own goal
    r.call("POST", "/api/ai/projects/11/playbooks/rules_audit/run", json!({})).await;
    assert!(last_prompt(&r).0.contains("Goal: Map the guild politics"));
    // no goal anywhere: the playbook's usual task, never an empty request
    r.db().execute("UPDATE ai_projects SET instructions_json='{}' WHERE id=11", []).unwrap();
    r.call("POST", "/api/ai/projects/11/playbooks/continuity_sweep/run", json!({})).await;
    let (msgs, _) = last_prompt(&r);
    assert!(msgs.contains("Sweep the world for continuity problems"), "{msgs}");
    // running a playbook no longer leaves a half-empty \"planned\" report behind
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_artifacts", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn project_chats_are_kept_listed_updated_and_deleted() {
    let r = rig("chats", vec![]).await;
    let (s, b) = r.call("GET", "/api/ai/projects/11/chats", Value::Null).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["chats"], json!([]));
    let msgs = json!([{"role": "user", "content": "Who funds the Iron Guild?"}, {"role": "assistant", "content": "The salt barons [S1].", "citations": [{"id": "S1", "title": "Iron Guild", "excerpt": "x"}]}, {"role": "system", "content": "ignored"}, {"role": "user", "content": ""}]);
    let (s, b) = r.call("POST", "/api/ai/projects/11/chats", json!({"messages": msgs})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let id = b["id"].as_i64().unwrap();
    assert_eq!(b["chats"][0]["title"], "Who funds the Iron Guild?", "the title is the first question");
    let (_, g) = r.call("GET", &format!("/api/ai/projects/11/chats/{id}"), Value::Null).await;
    assert_eq!(g["messages"].as_array().unwrap().len(), 2, "only user and assistant turns with text are kept: {g}");
    assert_eq!(g["messages"][1]["citations"][0]["id"], "S1");
    // updating keeps the id and the title
    let more = json!([{"role": "user", "content": "Who funds the Iron Guild?"}, {"role": "assistant", "content": "A"}, {"role": "user", "content": "And the Salt Guild?"}]);
    let (_, b) = r.call("POST", "/api/ai/projects/11/chats", json!({"id": id, "messages": more})).await;
    assert_eq!(b["id"], id);
    assert_eq!(b["chats"].as_array().unwrap().len(), 1);
    assert_eq!(b["chats"][0]["title"], "Who funds the Iron Guild?");
    // another project's chat is not reachable through this one, and bad input is refused
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (12, 1, 'Q', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let (s, _) = r.call("GET", &format!("/api/ai/projects/12/chats/{id}"), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = r.call("POST", "/api/ai/projects/11/chats", json!({"messages": "no"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = r.call("POST", "/api/ai/projects/11/chats", json!({"id": 9999, "messages": []})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, b) = r.call("POST", &format!("/api/ai/projects/11/chats/{id}/delete"), json!({})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["chats"], json!([]));
}

#[tokio::test]
async fn the_think_levels_really_change_the_work_done() {
    let finish = || (0, json!({"action": "finish", "args": {"answer": "done"}}).to_string());
    let r = rig("think", (0..12).map(|_| finish()).collect()).await;
    r.own_model("think-model");
    let run = |goal: &'static str, extra: Value| {
        let r = &r;
        async move {
            let mut body = json!({"goal": goal});
            if let Value::Object(m) = extra {
                body.as_object_mut().unwrap().extend(m);
            }
            let before = r.seen.lock().unwrap().len();
            let (s, b) = r.call("POST", "/api/ai/projects/11/agent", body).await;
            assert_eq!(s, StatusCode::OK, "{b}");
            let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
            let n = r.seen.lock().unwrap().len() - before;
            (job, n)
        }
    };
    let last = |r: &Rig| r.seen.lock().unwrap().last().cloned().unwrap();

    // off: one plain pass; six steps, twice that for a large model (LM-18)
    let (job, calls) = run("look", json!({})).await;
    assert_eq!((job["result"]["think"].as_str(), job["result"]["total"].as_i64(), calls), (Some("off"), Some(12), 1), "{job}");
    let req = last(&r);
    assert_eq!(req["chat_template_kwargs"]["enable_thinking"], false, "{req}");
    assert!(req.get("reasoning_effort").is_none() && !req.to_string().contains("WORKING NOTES") && !req.to_string().contains("first work through"), "{req}");

    // low: still one call, told to reason first (and asks the model for its own reasoning)
    let (job, calls) = run("look", json!({"think": "low"})).await;
    assert_eq!((job["result"]["total"].as_i64(), calls), (Some(12), 1), "{job}");
    let req = last(&r);
    assert!(req.to_string().contains("in `reasoning`, first work through") && req["reasoning_effort"] == "low", "{req}");

    // medium: a thinking pass, then the action with the notes in front of it
    r.db().execute("UPDATE ai_projects SET instructions_json='{\"think\":\"medium\"}' WHERE id=11", []).unwrap();
    let (job, calls) = run("look", json!({"think": "ludicrous"})).await;
    assert_eq!((job["result"]["think"].as_str(), job["result"]["total"].as_i64(), calls), (Some("medium"), Some(16), 2), "the project's default, two passes: {job}");
    let seen = r.seen.lock().unwrap().clone();
    let (analysis, answer) = (&seen[seen.len() - 2], &seen[seen.len() - 1]);
    assert!(analysis.to_string().contains("THINKING phase") && analysis.get("response_format").is_none(), "{analysis}");
    assert!(answer.to_string().contains("YOUR WORKING NOTES") && answer.get("response_format").is_some(), "{answer}");

    // high: the notes are checked against the evidence before the answer, and the agent gets the most steps
    let (job, calls) = run("look", json!({"think": "high"})).await;
    assert_eq!((job["result"]["total"].as_i64(), calls), (Some(24), 3), "{job}");
    let seen = r.seen.lock().unwrap().clone();
    assert!(seen[seen.len() - 2].to_string().contains("Review the working notes"), "the second pass reviews the first");
    assert_eq!(last(&r)["reasoning_effort"], "high");

    // a playbook's chat job carries the level; its system prompt asks for open reasoning only at low
    for (lvl, has) in [("low", true), ("off", false)] {
        r.call("POST", "/api/ai/projects/11/playbooks/deep_research/run", json!({"think": lvl})).await;
        let (options, system): (String, String) = r.db().query_row("SELECT options_json, system FROM chat_jobs ORDER BY id DESC LIMIT 1", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
        assert_eq!(system.contains("<think>...</think>"), has, "{lvl}: {system}");
        assert_eq!(options.contains("\"_level\":\"low\""), has, "{options}");
    }
}

#[tokio::test]
async fn a_model_with_its_own_thinking_levels_gets_exactly_those() {
    let finish = || (0, json!({"action": "finish", "args": {"answer": "done"}}).to_string());
    let r = rig("levels", (0..12).map(|_| finish()).collect()).await;
    // the usual four until the model says otherwise
    r.own_model("levels-model");
    let (s, b) = r.call("GET", "/api/ai/projects/11/think-levels", Value::Null).await;
    assert_eq!((s, b["levels"].clone()), (StatusCode::OK, json!(["off", "low", "medium", "high"])), "{b}");

    // Qwen3.8 is known: low / medium / high / xhigh (its template's own list; Qwen raises on any other) without any setting
    r.db().execute("UPDATE app_settings SET llm_model = 'qwen3.8-27b-turbo'", []).unwrap();
    *r.loaded.lock().unwrap() = "qwen3.8-27b-turbo".into();
    let (_, b) = r.call("GET", "/api/ai/projects/11/think-levels", Value::Null).await;
    assert_eq!(b["levels"], json!(["off", "low", "medium", "high", "xhigh"]), "{b}");
    r.db().execute("UPDATE app_settings SET llm_model = 'levels-model'", []).unwrap();
    r.db().execute("UPDATE app_settings SET ollama_model_overrides_json = ?1", [json!({"levels-model": {"options": {}, "keep_alive": "", "thinking_levels": ["minimal", "low", "medium", "high", "max"]}}).to_string()]).unwrap();
    let (_, b) = r.call("GET", "/api/ai/projects/11/think-levels", Value::Null).await;
    assert_eq!(b["levels"], json!(["off", "minimal", "low", "medium", "high", "max"]), "{b}");
    assert_eq!(b["model"], "levels-model");

    // each level goes to the model as spelled; the extra work follows its place in the list (first = lightest, last = deepest)
    // (LM-05) a model with levels of its own thinks by itself: one request per step, unless the extra passes are ticked
    for (level, steps, calls, extra_passes) in [("minimal", 12, 1, false), ("medium", 16, 1, false), ("max", 24, 1, false), ("medium", 16, 2, true), ("max", 24, 3, true)] {
        let before = r.seen.lock().unwrap().len();
        let (s, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "look", "think": level, "extra_passes": extra_passes})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
        assert_eq!((job["result"]["think"].as_str(), job["result"]["total"].as_i64()), (Some(level), Some(steps)), "{level}: {job}");
        let seen = r.seen.lock().unwrap().clone();
        assert_eq!(seen.len() - before, calls, "{level}");
        assert_eq!(seen.last().unwrap()["reasoning_effort"], level, "{level}");
    }
    // the audit too: one request for its one piece of the world, two with the extra passes at medium
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'organization', 'Salt Guild', 's', 'The salt barons fund the guild.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    let mut counts = vec![];
    for extra_passes in [false, true] {
        let before = r.seen.lock().unwrap().len();
        let (s, b) = r.call("POST", "/api/ai/projects/11/audit/deep", json!({"think": "medium", "extra_passes": extra_passes})).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
        counts.push((r.seen.lock().unwrap().len() - before) as i64 / job["result"]["pieces_scanned"].as_i64().unwrap().max(1));
    }
    assert_eq!(counts, vec![1, 2]);
    // a level the model does not have is ignored (the project's default, here off, applies)
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "look", "think": "ludicrous"})).await;
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["result"]["think"], "off", "{job}");
}

#[tokio::test]
async fn projects_duplicate_chats_search_and_thinking_can_be_preserved() {
    let finish = || (0, json!({"action": "finish", "args": {"answer": "done"}}).to_string());
    let r = rig("dupe", (0..6).map(|_| finish()).collect()).await;
    r.db().execute("UPDATE ai_projects SET name='Lore', notes='Grim.', instructions_json='{\"goal\":\"G\",\"think\":\"low\"}' WHERE id=11", []).unwrap();
    // a source of its own, with a cut-up text
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'organization', 'Salt Guild', 's', 'The salt barons of Brindle fund the guild.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    let (s, b) = r.call("POST", "/api/ai/projects/11/sources", json!({"kind": "entity", "ref": "801"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (_, src) = r.call("GET", "/api/ai/projects/11/sources", Value::Null).await;
    let n_before = src["sources"].as_array().unwrap().len();
    assert!(n_before > 0);

    // duplicate: the settings and the sources come along (and their chunks), the chats do not
    let (s, d) = r.call("POST", "/api/ai/projects/11/chats", json!({"messages": [{"role": "user", "content": "x"}]})).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let (s, d) = r.call("POST", "/api/ai/projects/11/duplicate", json!({})).await;
    assert_eq!(s, StatusCode::OK, "{d}");
    let new = d["id"].as_i64().unwrap();
    assert_eq!(d["name"], "Lore (copy)");
    let db = r.db();
    let (notes, ins): (String, String) = db.query_row("SELECT notes, instructions_json FROM ai_projects WHERE id=?1", [new], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(notes, "Grim.");
    assert!(ins.contains("\"think\":\"low\""), "{ins}");
    let copied: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_sources WHERE project_id=?1", [new], |x| x.get(0)).unwrap();
    assert_eq!(copied as usize, n_before, "every source is copied once");
    let chunks_old: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks WHERE project_id=11", [], |x| x.get(0)).unwrap();
    let chunks_new: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks WHERE project_id=?1", [new], |x| x.get(0)).unwrap();
    assert_eq!(chunks_old, chunks_new, "the cut-up text is copied too");
    let chats: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_chats WHERE project_id=?1", [new], |x| x.get(0)).unwrap();
    assert_eq!(chats, 0);
    let (_, ev) = r.call("POST", &format!("/api/ai/projects/{new}/evidence"), json!({"query": "salt barons"})).await;
    assert!(ev.to_string().contains("salt barons"), "the copy retrieves from the copied sources: {ev}");
    let (s, _) = r.call("POST", "/api/ai/projects/9999/duplicate", json!({})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // chat search: title or text, accents and case ignored, with a snippet; the working notes and timing are kept
    r.call("POST", "/api/ai/projects/11/chats", json!({"title": "Guild talk", "messages": [
        {"role": "user", "content": "Who funds the Iron Guild?"},
        {"role": "assistant", "content": "The salt barons of Brindle, per [S1]. Café owners too.", "notes": "1. facts", "think": "high", "ms": 4200}]})).await;
    r.call("POST", "/api/ai/projects/11/chats", json!({"title": "Unrelated", "messages": [{"role": "user", "content": "hello there"}]})).await;
    let (_, found) = r.call("GET", "/api/ai/projects/11/chats?q=SALT%20barons", Value::Null).await;
    assert_eq!(found["chats"].as_array().unwrap().len(), 1, "{found}");
    assert_eq!(found["chats"][0]["title"], "Guild talk");
    assert!(found["chats"][0]["snippet"].as_str().unwrap().contains("salt barons"), "{found}");
    let (_, found) = r.call("GET", "/api/ai/projects/11/chats?q=cafe", Value::Null).await;
    assert_eq!(found["chats"].as_array().unwrap().len(), 1, "accent-insensitive: {found}");
    let (_, found) = r.call("GET", "/api/ai/projects/11/chats?q=unrelated", Value::Null).await;
    assert_eq!(found["chats"][0]["title"], "Unrelated", "title matches too");
    let (_, all) = r.call("GET", "/api/ai/projects/11/chats", Value::Null).await;
    assert!(all["chats"].as_array().unwrap().len() >= 3, "no query lists them all");
    let id = found["chats"][0]["id"].as_i64().unwrap();
    let guild = all["chats"].as_array().unwrap().iter().find(|c| c["title"] == "Guild talk").unwrap()["id"].as_i64().unwrap();
    let _ = id;
    let (_, chat) = r.call("GET", &format!("/api/ai/projects/11/chats/{guild}"), Value::Null).await;
    assert_eq!((chat["messages"][1]["notes"].as_str(), chat["messages"][1]["think"].as_str(), chat["messages"][1]["ms"].as_i64()), (Some("1. facts"), Some("high"), Some(4200)), "{chat}");

    // preserve thinking: sent to the template only when asked, and only when thinking is on
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "look", "think": "high", "preserve_thinking": true})).await;
    r.job_after(b["job_id"].as_i64().unwrap()).await;
    let req = r.seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(req["chat_template_kwargs"]["preserve_thinking"], true, "{req}");
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "look", "think": "high"})).await;
    r.job_after(b["job_id"].as_i64().unwrap()).await;
    let req = r.seen.lock().unwrap().last().cloned().unwrap();
    assert!(req["chat_template_kwargs"].get("preserve_thinking").is_none(), "{req}");
}

#[tokio::test]
async fn a_saved_chat_keeps_what_was_attached_to_a_question() {
    let r = rig("attach", vec![]).await;
    let (s, saved) = r.call("POST", "/api/ai/projects/11/chats", json!({"messages": [
        {"role": "user", "content": "What is this?", "attachments": [
            {"kind": "image", "url": "/uploads/ai_attachments/a.png", "name": "a.png", "text": ""},
            {"kind": "audio", "url": "/uploads/ai_attachments/b.wav", "name": "b.wav", "text": "the guard said the gate opens at dawn"},
            {"kind": "image", "url": "https://evil.test/x.png", "name": "x.png"},
            {"kind": "exe", "url": "/uploads/ai_attachments/c.exe", "name": "c.exe"}]},
        {"role": "assistant", "content": "A picture and a recording."}]})).await;
    assert_eq!(s, StatusCode::OK, "{saved}");
    let id = saved["id"].as_i64().unwrap();
    let (_, chat) = r.call("GET", &format!("/api/ai/projects/11/chats/{id}"), Value::Null).await;
    let atts = chat["messages"][0]["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 2, "only our own pictures, audio and documents are kept: {chat}");
    assert_eq!((atts[0]["kind"].as_str(), atts[1]["text"].as_str()), (Some("image"), Some("the guard said the gate opens at dawn")), "{chat}");
    assert!(chat["messages"][1].get("attachments").is_none());
}

#[tokio::test]
async fn the_effort_levels_are_the_ones_studio_reports_for_the_loaded_model() {
    let r = rig("studio_effort", vec![]).await;
    r.db().execute("UPDATE app_settings SET llm_model = 'unsloth/Inkling-2-Mini-GGUF'", []).unwrap();
    let (s, b) = r.call("GET", "/api/ai/projects/11/think-levels", Value::Null).await;
    assert_eq!((s, b["levels"].clone()), (StatusCode::OK, json!(["off", "minimal", "low", "medium", "high", "xhigh"])), "{b}");
    assert_eq!(b["native"], true, "a model with its own Effort needs no extra written-notes passes: {b}");
    // the window Studio runs the model with sizes the context meter and the prompt ceilings (not a fixed 4k / 32k)
    let (_, b) = r.call("GET", "/api/ai/context-info", Value::Null).await;
    assert_eq!((b["studio_window"].as_i64(), b["baseline"].as_i64()), (Some(65536), Some(65536)), "{b}");
    assert!(b["ceiling"].as_i64().unwrap() >= 65536, "{b}");
    // another model in Studio: its own levels count, and an unknown one keeps the usual four
    *r.loaded.lock().unwrap() = "some-other-model".into();
    r.db().execute("UPDATE app_settings SET llm_model = 'some-other-model'", []).unwrap();
    let (_, b) = r.call("GET", "/api/ai/projects/11/think-levels", Value::Null).await;
    assert_eq!((b["levels"].clone(), b["native"].clone()), (json!(["off", "low", "medium", "high"]), json!(false)), "{b}");
}

#[tokio::test]
async fn the_agent_is_told_about_an_existing_entity() {
    let stage = |name: &str, extra: Value| { let mut p = json!({"kind": "note", "name": name, "summary": "s"}); for (k, v) in extra.as_object().unwrap() { p[k] = v.clone(); } json!({"action": "stage", "args": {"kind": "entity", "action": "create", "title": name, "payload": p}}).to_string() };
    let finish = json!({"action": "finish", "args": {"answer": "Done"}}).to_string();
    let r = rig("dupe_agent", vec![(0, stage("iron guild", json!({}))), (0, stage("Iron Guild", json!({"allow_duplicate": true}))), (0, finish)]).await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (31, 1, 'note', 'Iron Guild', 's', 'b', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "add the guild"})).await;
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "completed", "{job}");
    let log = job["result"]["log"].to_string();
    assert!(log.contains("already exists as entity #31"), "{log}");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_changes WHERE kind='entity'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1, "the exact duplicate was refused, the one marked allow_duplicate was staged");
    assert!(r.seen.lock().unwrap().iter().any(|q| q.to_string().contains("Stage an update of it instead")), "the model was told what to do");
}

#[tokio::test]
async fn stage_many_stages_a_batch_in_one_step() {
    let batch: Vec<Value> = (1..=10).map(|i| json!({"kind": "entity", "action": "create", "payload": {"kind": "npc", "name": format!("Missing page {i}"), "summary": "A page the wiki lacks", "tags": "harbour, missing"}})).collect();
    let mut over = batch.clone();
    over.push(json!({"payload": {"name": "Eleventh"}}));
    // one exact duplicate of an existing entity, one bare object without a payload
    let mut mixed = vec![json!({"kind": "entity", "action": "create", "payload": {"kind": "character", "name": "Warden Rusk"}}), json!({"name": "Bare Object", "kind": "location"})];
    mixed.extend(over.iter().take(2).cloned());
    let script = vec![
        (0, json!({"action": "stage_many", "args": {"drafts": over}}).to_string()),
        (0, json!({"action": "stage_many", "args": {"drafts": mixed}}).to_string()),
        (0, json!({"action": "stage_many", "args": {"drafts": []}}).to_string()),
        (0, json!({"action": "finish", "args": {"answer": "Staged the missing pages."}}).to_string()),
    ];
    let r = rig("agent_many", script).await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (701, 1, 'character', 'Warden Rusk', 'Keeps the gate', 'b', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    let (s, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "Make the missing pages", "max_steps": 6})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["status"], "completed", "{job}");
    let drafts: Vec<(String, String)> = {
        let db = r.db();
        let mut st = db.prepare("SELECT status, payload_json FROM ai_project_changes ORDER BY id").unwrap();
        st.query_map([], |x| Ok((x.get(0)?, x.get(1)?))).unwrap().flatten().collect()
    };
    // step 1: ten staged, the eleventh refused; step 2: the duplicate refused, the bare object and the two repeats of step 1 staged as other drafts
    assert!(drafts.iter().all(|d| d.0 == "draft"), "{drafts:?}");
    assert!(drafts.iter().filter(|d| d.1.contains("Missing page")).count() >= 10, "{drafts:?}");
    assert!(!drafts.iter().any(|d| d.1.contains("Eleventh")), "the eleventh was refused");
    assert!(drafts.iter().any(|d| d.1.contains("Bare Object")), "a bare entity object is an entity draft");
    assert!(!drafts.iter().any(|d| d.1.contains("\"name\":\"Warden Rusk\"")), "an exact duplicate of an existing entity is not staged");
    // the model saw one line per draft
    let seen = r.seen.lock().unwrap();
    let all = seen.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("1. Staged as draft change") && all.contains("at most 10 drafts per stage_many") && all.contains("already entity #701"), "{all}");
}

#[tokio::test]
async fn the_agent_sees_the_draft_shape() {
    let r = rig("agent_shape", vec![(0, json!({"action": "finish", "args": {"answer": "ok"}}).to_string())]).await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (701, 1, 'character', 'Warden Rusk', 'Keeps the gate', 'b', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "Create a new character for the gate"})).await;
    r.job_after(b["job_id"].as_i64().unwrap()).await;
    let seen = r.seen.lock().unwrap();
    let sys = seen[0]["messages"][0]["content"].as_str().unwrap_or("").to_string();
    for needle in ["aliases", "relations", "secrets", "stage_many", "GM-only until the GM turns them on", "CREATION BRIEF", "Warden Rusk"] {
        assert!(sys.contains(needle), "{needle} is missing from the agent's system text");
    }
}

#[tokio::test]
async fn an_auto_applied_update_keeps_the_hidden_text() {
    let stage = json!({"action": "stage", "args": {"kind": "entity", "action": "update", "ref": "901", "title": "Shorter", "payload": {"body": "A short new text."}}}).to_string();
    let finish = json!({"action": "finish", "args": {"answer": "Done"}}).to_string();
    let r = rig("auto_hidden", vec![(0, stage), (0, finish.clone()), (0, finish)]).await;
    let db = r.db();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'note', 'Guild', 's', 'Old text.\n\n[gmonly]\nThe master is a forger.\n[/gmonly]', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    db.execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    let (_, b) = r.call("POST", "/api/ai/projects/11/agent", json!({"goal": "shorten the guild"})).await;
    let job = r.job_after(b["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["result"]["applied"].as_array().map(Vec::len), Some(1), "{job}");
    let body: String = r.db().query_row("SELECT body FROM entities WHERE id=901", [], |x| x.get(0)).unwrap();
    assert_eq!(body, "A short new text.\n\n[gmonly]\nThe master is a forger.\n[/gmonly]");
}
