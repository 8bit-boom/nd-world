//! WB-24: batch creation as a background job (`POST …/batch`): one structured request per entity, each staged as a GM-only draft at once. Studio is a scripted mock.
mod common;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<String>>>,
    delay_ms: Arc<Mutex<u64>>,
}

fn studio(answers: Vec<String>) -> (Studio, axum::Router) {
    let s = Studio { seen: Default::default(), answers: Arc::new(Mutex::new(answers.into_iter().collect())), delay_ms: Default::default() };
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
                let d = *s.delay_ms.lock().unwrap();
                if d > 0 {
                    tokio::time::sleep(Duration::from_millis(d)).await;
                }
                reply(200, json!({"choices": [{"message": {"content": answer}}]}))
            }
        }))
    };
    (s, router)
}

fn one(name: &str, summary: &str) -> String {
    json!({"entities": [{"name": name, "kind": "character", "summary": summary, "body": format!("{name} works at the harbour and knows more than they say."), "tags": ["harbour"]}]}).to_string()
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

async fn rig(name: &str, answers: Vec<String>) -> Rig {
    let (s, router) = studio(answers);
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, cookie: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie.unwrap_or(&self.t.gm), body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn job(&self, jid: i64) -> (String, Value, String) {
        let (st, res, err): (String, String, String) = self.db().query_row("SELECT status, result_json, error FROM ai_project_jobs WHERE id=?1", [jid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        (st, serde_json::from_str(&res).unwrap_or(Value::Null), err)
    }
    async fn wait_status(&self, jid: i64, want: &[&str]) -> (String, Value, String) {
        let t0 = Instant::now();
        loop {
            let j = self.job(jid);
            if want.contains(&j.0.as_str()) {
                return j;
            }
            assert!(t0.elapsed() < Duration::from_secs(25), "the job stayed {:?}: {:?}", j.0, j.1);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
    fn drafts(&self) -> Vec<(i64, Value, Value)> {
        let db = self.db();
        let mut st = db.prepare("SELECT id, payload_json, COALESCE(checks_json,'') FROM ai_project_changes WHERE status='draft' ORDER BY id").unwrap();
        st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).unwrap().flatten()
            .map(|(id, p, c)| (id, serde_json::from_str(&p).unwrap_or(Value::Null), serde_json::from_str(&c).unwrap_or(Value::Null))).collect()
    }
}

#[tokio::test]
async fn a_batch_stages_one_draft_per_item_with_distinct_names() {
    let r = rig("batch_three", vec![one("Mara Voss", "The harbour master."), one("Old Tolliver", "A net mender."), one("Ketch Lindqvist", "A smuggler.")]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "three harbour NPCs, each with a secret", "count": 3, "kind": "character", "folder": "Harbour", "tags": ["batch-test"]}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    assert!(v["jobs"].as_array().unwrap().iter().any(|j| j["id"] == json!(jid) && j["playbook"] == json!("create_batch")), "the job is on the list: {v}");
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    assert_eq!((res["done"].as_i64(), res["total"].as_i64()), (Some(3), Some(3)), "{res}");
    let d = r.drafts();
    assert_eq!(d.len(), 3, "{d:?}");
    let names: Vec<&str> = d.iter().map(|x| x.1["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Mara Voss", "Old Tolliver", "Ketch Lindqvist"]);
    for (_, p, c) in &d {
        assert_eq!(c["batch"], json!(jid), "every draft remembers its batch: {c}");
        assert_eq!(p["kind"], "character");
        assert_eq!(p["folder"], "Harbour");
        let tags = p["tags"].to_string();
        assert!(tags.contains("batch-test") && tags.contains("harbour"), "{tags}");
        // GM-only: the batch never says visible_to_players, so Apply makes it hidden
        assert!(p.get("visible_to_players").is_none(), "{p}");
    }
    // nothing was applied: the world has none of them
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Mara Voss','Old Tolliver','Ketch Lindqvist')", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    // each request after the first was told what the batch had made
    let seen = r.s.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    let text = |i: usize| seen[i]["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n");
    assert!(!text(0).contains("ALREADY MADE"), "the first item has no earlier items");
    assert!(text(1).contains("ALREADY MADE") && text(1).contains("Mara Voss"), "{}", text(1));
    assert!(text(2).contains("Mara Voss") && text(2).contains("Old Tolliver") && text(2).contains("entry 3 of 3"), "{}", text(2));
    assert!(text(0).contains("three harbour NPCs"));
}

#[tokio::test]
async fn cancel_stops_between_items() {
    let r = rig("batch_cancel", vec![one("Mara Voss", "The harbour master."), one("Old Tolliver", "A net mender."), one("Ketch Lindqvist", "A smuggler."), one("Dara Quill", "A clerk.")]).await;
    *r.s.delay_ms.lock().unwrap() = 500;
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "four harbour NPCs", "count": 4}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    // wait for the first draft, then cancel while the second request is in flight
    let t0 = Instant::now();
    while r.drafts().is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(20), "no first draft");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), None, Some(json!({}))).await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (status, _, _) = r.job(jid);
    assert_eq!(status, "cancelled");
    let after = r.drafts().len();
    assert_eq!(after, 1, "the answer that arrived after the cancel was dropped: {:?}", r.drafts());
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(r.drafts().len(), after, "nothing more was made");
    assert!(r.s.seen.lock().unwrap().len() <= 2, "no third request after the cancel");
}

#[tokio::test]
async fn a_restart_marks_a_running_batch_interrupted() {
    let r = rig("batch_sweep", vec![]).await;
    let db = r.db();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status, result_json) VALUES (1, 11, 'create_batch', 'running', '{}')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 11, 'agent', 'running')", []).unwrap();
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let row = |p: &str| -> (String, String) { db.query_row("SELECT status, error FROM ai_project_jobs WHERE playbook=?1", [p], |x| Ok((x.get(0)?, x.get(1)?))).unwrap() };
    let (st, err) = row("create_batch");
    assert_eq!(st, "interrupted");
    assert!(err.contains("restart") && err.contains("Continue"), "{err}");
    assert_eq!(row("agent").0, "error", "the older jobs keep their status");
}

#[tokio::test]
async fn continue_skips_done_items() {
    // item 1 works, items 2 and 3 get nothing usable
    let r = rig("batch_continue", vec![one("Mara Voss", "The harbour master.")]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "three harbour NPCs", "count": 3}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    let (status, res, _) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{res}");
    let states: Vec<&str> = res["items"].as_array().unwrap().iter().map(|i| i["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["done", "error", "error"], "{res}");
    let first_change = res["items"][0]["change_id"].as_i64().unwrap();
    assert_eq!(r.drafts().len(), 1);
    let before = r.s.seen.lock().unwrap().len();
    // the model is fine now: Continue makes only the two that are missing
    r.s.answers.lock().unwrap().extend([one("Old Tolliver", "A net mender."), one("Ketch Lindqvist", "A smuggler.")]);
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), None, Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, _) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{res}");
    let d = r.drafts();
    assert_eq!(d.len(), 3, "{d:?}");
    assert_eq!(d[0].0, first_change, "the first draft was not made again");
    assert_eq!(res["items"][0]["change_id"].as_i64(), Some(first_change));
    assert_eq!(r.s.seen.lock().unwrap().len() - before, 2, "two requests, not three");
    // a batch whose items are all done cannot be continued
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), None, Some(json!({}))).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn an_interrupted_batch_continues_from_its_saved_items() {
    let r = rig("batch_interrupted", vec![one("Old Tolliver", "A net mender.")]).await;
    let saved = json!({"brief": "two harbour NPCs", "kind": "", "count": 2, "folder": "", "tags": [], "lang": "", "done": 1, "total": 2,
        "items": [{"k": 1, "state": "done", "name": "Mara Voss", "kind": "character", "summary": "The harbour master.", "change_id": 0}, {"k": 2, "state": "pending"}]});
    r.db().execute("INSERT INTO ai_project_jobs (id, world_id, project_id, playbook, status, result_json, error) VALUES (77, 1, 11, 'create_batch', 'interrupted', ?1, 'Stopped by a server restart.')", [saved.to_string()]).unwrap();
    let (st, v) = r.call("POST", "/api/ai/projects/11/jobs/77/restart", None, Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, _) = r.wait_status(77, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{res}");
    assert_eq!(r.s.seen.lock().unwrap().len(), 1, "only item 2 was requested");
    let text = r.s.seen.lock().unwrap()[0]["messages"].to_string();
    assert!(text.contains("Mara Voss") && text.contains("entry 2 of 2"), "the model is told the item already made: {text}");
    assert_eq!(r.drafts().len(), 1);
}

#[tokio::test]
async fn three_failures_in_a_row_stop_the_job_and_continue_is_offered() {
    let r = rig("batch_failures", vec![]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "five NPCs", "count": 5}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "error", "{res}");
    assert!(err.contains("in a row"), "{err}");
    assert_eq!(res["done"], json!(3), "it stopped after the third failure: {res}");
    assert!(r.drafts().is_empty());
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), None, Some(json!({}))).await;
    assert_eq!(st, 200, "Continue is allowed after an error");
}

#[tokio::test]
async fn a_batch_refuses_bad_input_one_at_a_time_and_outsiders() {
    let r = rig("batch_refuse", vec![]).await;
    for (body, what) in [
        (json!({"brief": "  ", "count": 3}), "an empty brief"),
        (json!({"brief": "x", "count": 0}), "zero items"),
        (json!({"brief": "x", "count": 13}), "more than 12"),
        (json!({"brief": "x", "count": "many"}), "a count that is not a number"),
        (json!({"brief": "x", "count": 2, "kind": "spaceship"}), "an unknown kind"),
    ] {
        let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(body)).await;
        assert_eq!(st, 400, "{what}: {v}");
    }
    assert!(r.s.seen.lock().unwrap().is_empty(), "nothing reached the model");
    // one batch per project at a time
    r.db().execute("INSERT INTO ai_project_jobs (id, world_id, project_id, playbook, status, result_json) VALUES (50, 1, 11, 'create_batch', 'running', '{}')", []).unwrap();
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "x", "count": 2}))).await;
    assert_eq!(st, 409, "{v}");
    let (st, _) = r.call("POST", "/api/ai/projects/11/jobs/50/restart", None, Some(json!({}))).await;
    assert_eq!(st, 409, "a running batch cannot be continued");
    // GM only; this world's projects only
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/batch", Some(&cookie), Some(json!({"brief": "x", "count": 2}))).await;
    assert_eq!(st, 403);
    common::add_user(&r.t, 8, "helper@example.test", "assistant");
    let cookie = common::login(&r.t, "helper@example.test", "pw-helper@example.test").await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/batch", Some(&cookie), Some(json!({"brief": "x", "count": 2}))).await;
    assert_eq!(st, 403, "the GM assistant cannot start a batch");
    let (st, _) = r.call("POST", "/api/ai/projects/11/batch", Some(""), Some(json!({"brief": "x", "count": 2}))).await;
    assert_eq!(st, 401);
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (21, 2, 'Elsewhere', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).ok();
    let (st, _) = r.call("POST", "/api/ai/projects/21/batch", None, Some(json!({"brief": "x", "count": 2}))).await;
    assert_eq!(st, 404, "another world's project");
    let (st, _) = r.call("POST", "/api/ai/projects/99/batch", None, Some(json!({"brief": "x", "count": 2}))).await;
    assert_eq!(st, 404);
    // another project's job id is not found through this project
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (12, 1, 'Other', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let (st, _) = r.call("POST", "/api/ai/projects/12/jobs/50/restart", None, Some(json!({}))).await;
    assert_ne!(st, 200, "job 50 belongs to project 11");
    assert!(r.s.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn editing_a_batch_draft_keeps_its_batch() {
    let r = rig("batch_edit", vec![one("Mara Voss", "The harbour master.")]).await;
    let (_, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "one NPC", "count": 1}))).await;
    let jid = v["job_id"].as_i64().unwrap();
    r.wait_status(jid, &["completed", "failed", "error"]).await;
    let (cid, payload, checks) = r.drafts().remove(0);
    assert_eq!(checks["batch"], json!(jid));
    let mut p = payload.as_object().unwrap().clone();
    p.insert("summary".into(), json!("The harbour master, edited."));
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/edit"), None, Some(json!({"payload": p}))).await;
    assert_eq!(st, 200);
    let (_, _, checks) = r.drafts().remove(0);
    assert_eq!(checks["batch"], json!(jid), "the edit kept the batch: {checks}");
    assert_eq!(checks["edited"], json!(true));
}

/// (SM-03) A batch answer's `secrets` and template `fields` reach the draft, the secret stays out of the public text, and the request's schema allows both.
#[tokio::test]
async fn a_batch_keeps_the_secret_and_the_template_fields() {
    let answer = json!({"entities": [{"name": "Mara Voss", "kind": "character", "summary": "The harbour master.", "body": "Mara runs the harbour.", "secrets": "Mara sells the tide tables to smugglers.", "fields": {"Health": "24"}}]}).to_string();
    let r = rig("batch_secrets", vec![answer]).await;
    r.db().execute("INSERT INTO entity_templates (world_id, kind, name, slug, fields_json) VALUES (1, 'character', 'Sheet', 'sheet', ?1)", [r#"[{"id":"hp","label":"Health","type":"text"}]"#]).unwrap();
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "one harbour NPC with a secret", "count": 1, "kind": "character"}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, err) = r.wait_status(v["job_id"].as_i64().unwrap(), &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    let d = r.drafts();
    let p = &d[0].1;
    let body = p["body"].as_str().unwrap();
    let (public, hidden) = body.split_once("[gmonly]").unwrap_or_else(|| panic!("no GM-only block: {p}"));
    assert!(public.contains("Mara runs the harbour.") && !public.contains("tide tables"), "{body}");
    assert!(hidden.contains("tide tables") && hidden.contains("[/gmonly]"), "{body}");
    assert_eq!(p["fields"]["Health"], "24", "{p}");
    let seen = r.s.seen.lock().unwrap();
    let schema = &seen[0]["response_format"]["json_schema"]["schema"]["properties"]["entities"];
    assert_eq!(schema["maxItems"], 1, "{schema}");
    assert!(schema["items"]["required"].as_array().unwrap().contains(&json!("secrets")), "{schema}");
    assert!(schema["items"]["properties"]["fields"]["properties"]["Health"].is_object(), "{schema}");
}

/// (LM-17) A window of 64k and more: a Large model is asked for up to four entries a call
fn widen(r: &Rig) {
    r.db().execute("UPDATE app_settings SET llm_context_tokens = 100000", []).unwrap();
}

fn several(names: &[&str]) -> String {
    json!({"entities": names.iter().map(|n| json!({"name": n, "kind": "character", "summary": "A dock hand.", "body": format!("{n} works at the harbour beside the others.")})).collect::<Vec<_>>()}).to_string()
}

fn schema_of(v: &Value) -> &Value {
    &v["response_format"]["json_schema"]["schema"]["properties"]["entities"]
}

#[tokio::test]
async fn a_wide_large_model_makes_entries_together() {
    let r = rig("batch_group", vec![several(&["Ana", "Bo", "Cy", "Dee"]), several(&["Eli", "Fay"])]).await;
    widen(&r);
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "six harbour NPCs", "count": 6, "kind": "character"}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, err) = r.wait_status(v["job_id"].as_i64().unwrap(), &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    assert_eq!((schema_of(&seen[0])["minItems"].as_i64(), schema_of(&seen[0])["maxItems"].as_i64(), schema_of(&seen[1])["maxItems"].as_i64()), (Some(4), Some(4), Some(2)));
    assert!(seen[0]["messages"].to_string().contains("holding exactly 4 entries"));
    assert!(seen[1]["messages"].to_string().contains("- Dee: A dock hand."), "the second call knows the first four");
    let names: Vec<String> = r.drafts().iter().map(|d| d.1["name"].as_str().unwrap().to_string()).collect();
    assert_eq!(names, ["Ana", "Bo", "Cy", "Dee", "Eli", "Fay"]);
}

#[tokio::test]
async fn a_group_that_comes_back_short_is_finished_one_at_a_time() {
    let r = rig("batch_fallback", vec![several(&["Ana", "Ana"]), one("Bo", "Rope."), one("Cy", "Nets.")]).await;
    widen(&r);
    let (_, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "three harbour NPCs", "count": 3, "kind": "character"}))).await;
    let (status, res, err) = r.wait_status(v["job_id"].as_i64().unwrap(), &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.iter().map(|v| schema_of(v)["maxItems"].as_i64().unwrap()).collect::<Vec<_>>(), [3, 1, 1], "the usable entry is kept, the rest are asked one by one");
    assert_eq!(r.drafts().len(), 3);
    assert_eq!(res["done"], 3);
}

// ── (Pass 4) entries that fit the world ───────────────────────────────────────────────────────────────────────────

impl Rig {
    fn entry(&self, id: i64, kind: &str, name: &str, body: &str, visible: i64, tags: &str) {
        self.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, ?3 || ' of the harbour', ?4, ?5, ?6, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
            rusqlite::params![id, kind, name, body, tags, visible]).unwrap();
    }
    fn asked(&self, i: usize) -> String {
        common::prompt_of(&self.s.seen.lock().unwrap()[i])
    }
    async fn batch(&self, body: Value) -> (i64, Value) {
        let (st, v) = self.call("POST", "/api/ai/projects/11/batch", None, Some(body)).await;
        assert_eq!(st, 200, "{v}");
        let jid = v["job_id"].as_i64().unwrap();
        let (status, res, err) = self.wait_status(jid, &["completed", "failed", "error"]).await;
        assert_eq!(status, "completed", "{err} {res}");
        (jid, res)
    }
}

fn links(prompt: &str) -> String {
    let Some(at) = prompt.find("ENTRIES OF THE WORLD") else { return String::new() };
    prompt[at..].lines().skip(1).take_while(|l| l.starts_with("- ")).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn a_batch_is_told_about_the_world_and_offers_no_hidden_connection() {
    let r = rig("batch_context", vec![one("Mara Voss", "A guard."), one("Old Tolliver", "Another guard.")]).await;
    r.entry(801, "organization", "Iron Guild", "The Iron Guild holds the north gate and pays its guards in salt.", 1, "harbour");
    r.entry(802, "character", "Quiet Broker", "The Quiet Broker sells gate passes. [gmonly]The broker is the warden.[/gmonly]", 0, "harbour");
    r.entry(803, "location", "Salt Warehouse", "Where the guild keeps its salt.", 1, "");
    let (_, res) = r.batch(json!({"brief": "two gate guards who answer to the Iron Guild", "count": 2, "primary": [803], "length_words": 600, "creativity": "inventive"})).await;
    for i in 0..2 {
        let p = r.asked(i);
        assert!(p.contains("ENTRIES TO READ FIRST") && p.contains("Where the guild keeps its salt."), "the tagged entry: {p}");
        assert!(p.contains("The Iron Guild holds the north gate"), "the named entry is read: {p}");
        let l = links(&p);
        assert!(l.contains("Iron Guild (organization)") && !l.contains("Quiet Broker"), "no hidden entry is offered: {l}");
        assert!(p.contains("\"secrets\", never into a name, summary or body"), "{p}");
        assert!(p.contains("HOW MUCH TO ADD") && p.contains("LENGTH"), "{p}");
    }
    let seen = r.s.seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "a model of unknown size is asked nothing it was not asked before");
    assert!(seen[0]["response_format"].to_string().find("1900").is_none(), "a long description is not cut by the grammar: {}", seen[0]["response_format"]);
    drop(seen);
    let read: Vec<i64> = res["context"]["read"].as_array().unwrap().iter().filter_map(|e| e["id"].as_i64()).collect();
    assert!(read.contains(&803) && read.contains(&801), "{res}");
    assert_eq!(res["context"]["model"], "qwen-test");
    assert_eq!((res["length_words"].as_i64(), res["creativity"].as_str()), (Some(600), Some("inventive")), "Continue keeps them: {res}");

    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "x", "count": 1, "primary": [99_999]}))).await;
    assert_eq!(st, 404, "{v}");
    let (st, v) = r.call("POST", "/api/ai/projects/11/batch", None, Some(json!({"brief": "x", "count": 1, "look": "always"}))).await;
    assert_eq!(st, 422, "{v}");

    let (st, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None, None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["writers"], json!({"chat": "qwen-test", "make": "qwen-test", "differ": false}));
    assert!(v["kinds"].as_array().unwrap().iter().any(|k| k["id"] == "location"), "{v}");
    let (st, v) = r.call("GET", "/api/ai/projects/11/entity-drafts", None, None).await;
    assert_eq!((st, v["writers"]["make"].as_str()), (200, Some("qwen-test")), "{v}");
}

#[tokio::test]
async fn a_large_model_checks_the_new_drafts_without_being_asked() {
    let r = rig("batch_auto_check", vec![one("Mara Voss", "A guard of the Iron Guild."), "{\"conflicts\":[]}".into()]).await;
    r.entry(801, "organization", "Iron Guild", "The Iron Guild holds the north gate.", 1, "");
    r.db().execute("UPDATE app_settings SET llm_model = 'llama-3.3-70b'", []).unwrap();
    r.batch(json!({"brief": "one guard of the Iron Guild", "count": 1})).await;
    let t0 = Instant::now();
    loop {
        let d = r.drafts();
        if d[0].2["lore_check"].is_object() {
            assert_eq!(d[0].2["lore_check"]["auto"], true, "{:?}", d[0].2);
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "no check: {:?}", d[0].2);
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    assert_eq!(r.s.seen.lock().unwrap().len(), 2);
}
