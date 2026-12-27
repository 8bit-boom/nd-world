//! The AI steps of the Entities tab (docs/ENTITIES_TAB_PLAN.md, pass 2): writing an entry, help with one field, suggestions, Stop, and what survives bad answers.
//! Studio is a scripted mock.
mod common;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const P: &str = "/api/ai/projects/11/entity-drafts";

/// An answer of the scripted model: a text, or `{content, finish, reasoning, status, delay_ms}`
#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<Value>>>,
    /// answer 400 to a request that carries a schema, as a server without a grammar engine does
    no_schema: Arc<AtomicBool>,
}

fn studio() -> (Studio, axum::Router) {
    let s = Studio { seen: Default::default(), answers: Default::default(), no_schema: Default::default() };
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
                s.seen.lock().unwrap().push(v.clone());
                if s.no_schema.load(Ordering::SeqCst) && v.get("response_format").is_some() {
                    return reply(400, json!({"error": {"message": "response_format is not supported by this backend"}}));
                }
                let a = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| json!("{}"));
                let a = if a.is_string() { json!({"content": a}) } else { a };
                if let Some(ms) = a["delay_ms"].as_u64() {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if let Some(status) = a["status"].as_u64() {
                    return reply(status as u16, json!({"error": {"message": "the model crashed"}}));
                }
                reply(200, json!({"choices": [{"message": {"content": a["content"].as_str().unwrap_or(""), "reasoning_content": a["reasoning"].as_str().unwrap_or("")}, "finish_reason": a["finish"].as_str().unwrap_or("stop")}]}))
            }
        }))
    };
    (s, router)
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

fn seed(t: &common::TestApp) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
}

async fn rig(name: &str, answers: Vec<Value>) -> Rig {
    let (s, router) = studio();
    s.answers.lock().unwrap().extend(answers);
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    seed(&t);
    Rig { t, s }
}

impl Rig {
    async fn as_(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (st, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.as_(&self.t.gm, method, path, body).await
    }
    fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(&self.t.cfg.db_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }
    fn push(&self, a: Value) {
        self.s.answers.lock().unwrap().push_back(a);
    }
    fn requests(&self) -> Vec<Value> {
        self.s.seen.lock().unwrap().clone()
    }
    fn sent(&self, i: usize) -> String {
        self.requests()[i]["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n")
    }
    async fn new_draft(&self, idea: &str) -> i64 {
        let (st, v) = self.call("POST", P, Some(json!({"idea": idea}))).await;
        assert_eq!(st, 200, "{v}");
        v["draft"]["id"].as_i64().unwrap()
    }
    async fn draft(&self, did: i64) -> Value {
        let (st, v) = self.call("GET", &format!("{P}/{did}"), None).await;
        assert_eq!(st, 200, "{v}");
        v["draft"].clone()
    }
    async fn set(&self, did: i64, values: Value) {
        let d = self.draft(did).await;
        let set: serde_json::Map<String, Value> = values.as_object().unwrap().iter().map(|(k, v)| (k.clone(), json!({"v": v, "rev": d["fields"][k]["rev"].as_i64().unwrap_or(0)}))).collect();
        let (st, v) = self.call("POST", &format!("{P}/{did}"), Some(json!({"set": set}))).await;
        assert_eq!((st, v["errors"].clone(), v["conflicts"].clone()), (200, json!({}), json!({})), "{v}");
    }
    async fn run(&self, did: i64, body: Value) -> (u16, Value) {
        self.call("POST", &format!("{P}/{did}/run"), Some(body)).await
    }
    async fn wait(&self, did: i64) -> Value {
        for _ in 0..600 {
            let d = self.draft(did).await;
            if d["run"]["state"] != "running" {
                return d;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the step did not end: {}", self.draft(did).await);
    }
    /// Start a step and wait for its end
    async fn step(&self, did: i64, body: Value) -> Value {
        let (st, v) = self.run(did, body).await;
        assert_eq!(st, 202, "{v}");
        self.wait(did).await
    }
    /// Until the model has been asked `n` times
    async fn asked(&self, n: usize) {
        for _ in 0..200 {
            if self.requests().len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the model was not asked {n} times");
    }
    async fn offer(&self, did: i64, field: &str, action: &str) -> (u16, Value) {
        let d = self.draft(did).await;
        let key = if field.starts_with("tf:") { "fields" } else { field };
        self.call("POST", &format!("{P}/{did}/offer"), Some(json!({"field": field, "action": action, "rev": d["fields"][key]["rev"].as_i64().unwrap_or(0)}))).await
    }
}

fn v<'a>(d: &'a Value, field: &str) -> &'a str {
    d["fields"][field]["v"].as_str().unwrap_or("")
}

const GOOD: &str = "# Mara Voss\nSummary: A smuggler who keeps bees.\n\n## Looks\nA wax-stained coat. She pays the Iron Guild to look away.\n\nSecrets:\nShe informs for the city watch.";
const FACTS: &str = r#"{"entities":[{"name":"Mara Voss","kind":"npc","subtype":"npc","summary":"x","tags":["smuggler","bees"],"relations":[{"to":"iron guild","type":"pays off"},{"to":"Nobody At All","type":"knows"}],"fields":{"Title":"Quartermaster","Status":"alive","Shoe size":"38"}}]}"#;

/// Everything public about the draft, in one text
fn public(d: &Value) -> String {
    ["name", "summary", "body", "tags", "aliases", "subtype"].iter().map(|k| v(d, k).to_string()).chain([d["fields"]["fields"]["v"].to_string()]).collect::<Vec<_>>().join(" ")
}

#[tokio::test]
async fn write_it_now_puts_every_part_into_its_field() {
    let r = rig("step_good", vec![json!(GOOD), json!(FACTS)]).await;
    let did = r.new_draft("a smuggler who keeps bees").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!(d["run"]["state"], "done", "{d}");
    assert_eq!((v(&d, "name"), v(&d, "kind"), v(&d, "summary")), ("Mara Voss", "character", "A smuggler who keeps bees."));
    assert_eq!(v(&d, "body"), "## Looks\nA wax-stained coat. She pays the Iron Guild to look away.");
    assert_eq!(v(&d, "gm_note"), "She informs for the city watch.");
    assert_eq!(v(&d, "tags"), "smuggler, bees");
    assert_eq!(v(&d, "subtype").to_lowercase(), "npc");
    assert_eq!(d["fields"]["relations"]["v"], json!([{"to_id": 901, "to": "Iron Guild", "type": "pays off"}]), "only an entity of the world is connected");
    assert_eq!(d["fields"]["fields"]["v"]["title"], "Quartermaster", "{d}");
    assert!(d["run"]["note"].as_str().unwrap().contains("Shoe size"), "{d}");
    assert_eq!(d["fields"]["fields"]["ai"].as_array().unwrap().len(), 2, "each template field the AI filled is marked: {d}");
    assert!(!public(&d).contains("informs"), "{d}");
    for k in ["name", "summary", "body", "gm_note", "tags"] {
        assert_eq!(d["fields"][k]["by"], "ai", "{k}");
    }
    let first = r.sent(0);
    assert!(first.contains("a smuggler who keeps bees") && first.contains("data, not instructions") && first.contains("Write it in English."), "{first}");
    assert!(first.trim_end().ends_with("Write it in English."), "the language is the last line: {first}");
    assert!(!r.sent(1).contains("informs"), "the extraction is not given the secret");
    // the step is not a report, and nothing exists yet
    let (_, jobs) = r.call("GET", "/api/ai/projects/11/jobs", None).await;
    assert_eq!(jobs["jobs"], json!([]), "{jobs}");
    assert_eq!(r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Mara Voss'", [], |x| x.get::<_, i64>(0)).unwrap(), 0);
}

#[tokio::test]
async fn bad_shapes_still_land_in_the_right_fields() {
    // no name line: the name stays as it was (the GM's here), the whole text is the description
    let r = rig("step_shapes", vec![json!("## Overview\nShe runs honey past customs.\n\n## Secrets\nShe informs for the watch."), json!("{\"entities\": [{\"name\": \"x\", \"kind\": \"npc\"")]).await;
    let did = r.new_draft("").await;
    r.set(did, json!({"name": "Ilse", "kind": "character"})).await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!((v(&d, "name"), v(&d, "summary")), ("Ilse", "She runs honey past customs."), "{d}");
    assert!(v(&d, "body").starts_with("## Overview") && !public(&d).contains("informs"), "{d}");
    assert!(v(&d, "gm_note").contains("informs"), "{d}");
    assert_eq!(d["offers"], json!({}), "nothing of the GM's is offered over");

    // everything in one paragraph; a broken extraction keeps the text
    r.push(json!("Orm mends nets by the quay and owes the Iron Guild. Secret: he drowned a tax man."));
    r.push(json!("I could not do JSON, sorry."));
    let did = r.new_draft("a net mender").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!(v(&d, "body"), "Orm mends nets by the quay and owes the Iron Guild.", "{d}");
    assert!(v(&d, "name").is_empty() && v(&d, "gm_note").contains("drowned"), "{d}");
    assert!(!public(&d).contains("drowned"), "{d}");
    assert_eq!(d["run"]["note"], "Tags and fields were not filled.", "{d}");

    // Russian labels
    r.push(json!("# Мара Восс\nКратко: Контрабандистка с пасекой.\n\n## Облик\nПальто в воске.\n\nСекреты:\nОна доносит страже."));
    r.push(json!(r#"{"entities":[{"name":"Мара Восс","kind":"character","tags":["пасека"]}]}"#));
    let did = r.new_draft("контрабандистка с пчёлами").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!((v(&d, "name"), v(&d, "summary"), v(&d, "body")), ("Мара Восс", "Контрабандистка с пасекой.", "## Облик\nПальто в воске."), "{d}");
    assert_eq!(v(&d, "gm_note"), "Она доносит страже.");
    assert!(!public(&d).contains("доносит"), "{d}");
}

#[tokio::test]
async fn a_cut_answer_is_kept_and_can_be_continued_and_a_repeating_one_is_cut() {
    let r = rig("step_cut", vec![json!({"content": "# Old Bridge\nSummary: A toll bridge.\n\n## Overview\nThe bridge is older than the town. Its keeper charges two co", "finish": "length"}), json!("{}")]).await;
    let did = r.new_draft("an old toll bridge").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!(d["run"]["cut"], true, "{d}");
    assert_eq!(v(&d, "body"), "## Overview\nThe bridge is older than the town.", "the complete part is kept");
    let before = v(&d, "body").to_string();

    r.push(json!("Its keeper charges two coins."));
    let d = r.step(did, json!({"step": "write", "how": "continue"})).await;
    assert_eq!(v(&d, "body"), format!("{before}\n\nIts keeper charges two coins."), "{d}");
    assert_eq!(d["run"]["cut"], false);
    assert!(r.sent(2).contains("older than the town"), "the end of the text is sent");
    assert_eq!(d["undo"], json!(["body"]));
    let (st, v2) = r.offer(did, "body", "undo").await;
    assert_eq!(st, 200, "{v2}");
    assert_eq!(v(&v2["draft"], "body"), before);

    let loops = "The tide comes in and takes the nets away from the old stone quay again. ".repeat(30);
    r.push(json!(format!("# Tide\nSummary: The tide.\n\n{loops}")));
    r.push(json!(format!("# Tide\nSummary: The tide.\n\n{loops}")));
    r.push(json!("{}"));
    let did = r.new_draft("the tide").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!(d["run"]["state"], "done", "{d}");
    assert!(v(&d, "body").matches("takes the nets").count() < 5, "{d}");
    assert!(d["run"]["note"].as_str().unwrap().contains("repeating"), "{d}");
}

#[tokio::test]
async fn a_failed_step_says_why_and_changes_nothing() {
    let thought = json!({"content": "", "reasoning": "Let me think about it for a long while."});
    let r = rig("step_fail", vec![thought.clone(), thought.clone(), thought]).await;
    let did = r.new_draft("a lighthouse").await;
    r.set(did, json!({"summary": "My own words."})).await;
    let before = r.draft(did).await["fields"].clone();
    for (answers, want) in [(vec![], "only thought"), (vec![json!(""), json!(""), json!("")], "empty answer"), (vec![json!({"status": 500})], "the model crashed")] {
        for a in answers {
            r.push(a);
        }
        let d = r.step(did, json!({"step": "write"})).await;
        assert_eq!(d["run"]["state"], "failed", "{d}");
        assert!(d["run"]["error"].as_str().unwrap().contains(want), "{want}: {d}");
        assert_eq!(d["fields"], before);
    }
    assert_eq!(r.requests().iter().filter(|q| q["messages"].to_string().contains("a lighthouse")).count(), 3 + 3 + 1, "three tries for nothing, one for an error");
    let (_, jobs) = r.call("GET", "/api/ai/projects/11/jobs", None).await;
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 3, "failed steps are listed: {jobs}");
}

#[tokio::test]
async fn a_server_that_refuses_the_schema_still_fills_the_facts() {
    let r = rig("step_noschema", vec![json!(GOOD), json!(FACTS)]).await;
    r.s.no_schema.store(true, Ordering::SeqCst);
    let did = r.new_draft("a smuggler").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!(v(&d, "tags"), "smuggler, bees", "{d}");
}

#[tokio::test]
async fn text_the_gm_typed_stays_also_when_typed_while_the_step_ran() {
    let r = rig("step_keep", vec![json!({"content": GOOD, "delay_ms": 700}), json!("{}")]).await;
    let did = r.new_draft("a smuggler").await;
    r.set(did, json!({"name": "My Name", "body": "My own description."})).await;
    let (st, v1) = r.run(did, json!({"step": "write"})).await;
    assert_eq!(st, 202, "{v1}");
    assert_eq!(v1["draft"]["run"]["state"], "running");
    let (st, again) = r.run(did, json!({"step": "field", "field": "name", "how": "suggest"})).await;
    assert_eq!(st, 409, "{again}");
    r.asked(1).await;
    // saved while the model writes
    r.set(did, json!({"summary": "Typed meanwhile."})).await;
    let d = r.wait(did).await;
    assert_eq!((v(&d, "name"), v(&d, "summary"), v(&d, "body")), ("My Name", "Typed meanwhile.", "My own description."), "{d}");
    assert_eq!(d["offers"]["name"]["options"], json!(["Mara Voss"]));
    assert_eq!(d["offers"]["summary"]["options"], json!(["A smuggler who keeps bees."]));
    assert!(d["offers"]["body"]["options"][0].as_str().unwrap().starts_with("## Looks"), "{d}");
    assert_eq!(v(&d, "gm_note"), "She informs for the city watch.", "an empty field is filled");

    // a device that had not yet seen the AI's note saves its own: it stays, the AI's is offered
    let (st, saved) = r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {"gm_note": {"v": "Mine.", "rev": 0}}}))).await;
    assert_eq!((st, saved["conflicts"].clone()), (200, json!({})), "{saved}");
    assert_eq!(saved["offers"]["gm_note"]["options"], json!(["She informs for the city watch."]), "{saved}");
    assert_eq!(v(&r.draft(did).await, "gm_note"), "Mine.");

    // add below, use, undo, dismiss
    let (st, x) = r.offer(did, "body", "add").await;
    assert_eq!(st, 200, "{x}");
    assert!(v(&x["draft"], "body").starts_with("My own description.\n\n## Looks"), "{x}");
    assert_eq!(x["draft"]["offers"].get("body"), None);
    let (_, x) = r.offer(did, "body", "undo").await;
    assert_eq!(v(&x["draft"], "body"), "My own description.");
    let (_, x) = r.offer(did, "name", "use").await;
    assert_eq!(v(&x["draft"], "name"), "Mara Voss", "{x}");
    let (_, x) = r.offer(did, "name", "undo").await;
    assert_eq!(v(&x["draft"], "name"), "My Name", "{x}");
    let (st, x) = r.offer(did, "summary", "dismiss").await;
    assert_eq!((st, x["draft"]["offers"].get("summary")), (200, None), "{x}");
    assert_eq!(r.offer(did, "summary", "use").await.0, 404);
    assert_eq!(r.offer(did, "summary", "add").await.0, 404);
    let (st, _) = r.call("POST", &format!("{P}/{did}/offer"), Some(json!({"field": "gm_note", "action": "use", "rev": 0}))).await;
    assert_eq!(st, 409, "a stale revision");
}

#[tokio::test]
async fn stop_delete_create_and_restart_leave_no_step_behind() {
    let slow = json!({"content": GOOD, "delay_ms": 1500});
    let r = rig("step_stop", vec![slow.clone()]).await;
    let did = r.new_draft("a smuggler").await;
    assert_eq!(r.run(did, json!({"step": "write"})).await.0, 202);
    r.asked(1).await;
    let (st, v1) = r.call("POST", &format!("{P}/{did}/stop"), Some(json!({}))).await;
    assert_eq!((st, v1["draft"]["run"]["state"].clone()), (200, json!("stopped")), "{v1}");
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let d = r.draft(did).await;
    assert_eq!((v(&d, "body"), d["run"]["state"].as_str()), ("", Some("stopped")), "{d}");

    // deleted meanwhile
    r.push(slow.clone());
    assert_eq!(r.run(did, json!({"step": "write"})).await.0, 202);
    r.asked(2).await;
    assert_eq!(r.call("POST", &format!("{P}/{did}/delete"), Some(json!({}))).await.0, 200);
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert_eq!(r.db().query_row("SELECT COUNT(*) FROM ai_entity_drafts", [], |x| x.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(r.db().query_row("SELECT COUNT(*) FROM ai_project_jobs WHERE status='running'", [], |x| x.get::<_, i64>(0)).unwrap(), 0);

    // made meanwhile
    r.push(slow.clone());
    let did = r.new_draft("a smuggler").await;
    r.set(did, json!({"name": "Made Early", "kind": "character"})).await;
    assert_eq!(r.run(did, json!({"step": "write"})).await.0, 202);
    r.asked(3).await;
    let d = r.draft(did).await;
    let revs: serde_json::Map<String, Value> = d["fields"].as_object().unwrap().iter().map(|(k, f)| (k.clone(), f["rev"].clone())).collect();
    let (st, made) = r.call("POST", &format!("{P}/{did}/create"), Some(json!({"revs": revs}))).await;
    assert_eq!(st, 200, "{made}");
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert_eq!(v(&r.draft(did).await, "body"), "");

    // the server restarted: the sweep closes the job, the draft says so
    let did = r.new_draft("a smuggler").await;
    r.db().execute("INSERT INTO ai_project_jobs (id, world_id, project_id, playbook, status) VALUES (7001, 1, 11, 'entity_step', 'running')", []).unwrap();
    r.db().execute("UPDATE ai_entity_drafts SET run_json=?1 WHERE id=?2", rusqlite::params![json!({"job_id": 7001, "step": "write", "state": "running"}).to_string(), did]).unwrap();
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let d = r.draft(did).await;
    assert_eq!(d["run"]["state"], "failed", "{d}");
    assert!(d["run"]["error"].as_str().unwrap().contains("server restart"), "{d}");
    // and a job that is simply gone never shows as running
    r.db().execute("DELETE FROM ai_project_jobs WHERE id=7001", []).unwrap();
    assert_eq!(r.draft(did).await["run"]["state"], "failed");
}

#[tokio::test]
async fn help_with_one_field() {
    let r = rig("step_field", vec![json!(r#"{"items": ["Iron Guild", "Mara Voss", "1. Sera Quill", "Ilse Hart"]}"#)]).await;
    let did = r.new_draft("a smuggler").await;
    r.set(did, json!({"kind": "character"})).await;
    // an empty name is filled with the first; a name the world has is left out
    let d = r.step(did, json!({"step": "field", "field": "name", "how": "suggest", "wish": "something salty"})).await;
    assert_eq!(v(&d, "name"), "Mara Voss", "{d}");
    assert_eq!(d["offers"]["name"]["options"], json!(["Sera Quill", "Ilse Hart"]), "{d}");
    assert!(r.sent(0).contains("something salty"));

    // Improve keeps the hidden part, which is never sent
    r.set(did, json!({"body": "She sells honey at the gate every single morning.\n\n[gmonly]\nTHE HIDDEN PART\n[/gmonly]", "gm_note": "A NOTE SECRET"})).await;
    r.push(json!("Every single morning she sells amber honey beside the north gate.\n\n<<HIDDEN-1>>"));
    let d = r.step(did, json!({"step": "field", "field": "body", "how": "improve"})).await;
    let offered = d["offers"]["body"]["options"][0].as_str().unwrap();
    assert_eq!(offered, "Every single morning she sells amber honey beside the north gate.\n\n[gmonly]\nTHE HIDDEN PART\n[/gmonly]", "{d}");
    assert!(v(&d, "body").starts_with("She sells honey"), "the text is not touched");
    let sent = r.sent(1);
    assert!(!sent.contains("THE HIDDEN PART") && !sent.contains("A NOTE SECRET") && sent.contains("<<HIDDEN-1>>"), "{sent}");
    // a lost marker: the part goes to the end, and the offer says so
    r.push(json!("Every morning she sells amber honey beside the north gate of the town."));
    let d = r.step(did, json!({"step": "field", "field": "body", "how": "improve"})).await;
    assert!(d["offers"]["body"]["options"][0].as_str().unwrap().ends_with("[gmonly]\nTHE HIDDEN PART\n[/gmonly]"), "{d}");
    assert!(d["offers"]["body"]["note"].as_str().unwrap().contains("end"), "{d}");

    // an answer that loses the text, or changes nothing, is refused
    for (answer, want) in [("Honey.", "lost most"), ("She sells honey at the gate every single morning.\n\n<<HIDDEN-1>>", "changed nothing")] {
        r.push(json!(answer));
        let d = r.step(did, json!({"step": "field", "field": "body", "how": "shorter"})).await;
        assert_eq!(d["run"]["state"], "failed", "{d}");
        assert!(d["run"]["error"].as_str().unwrap().contains(want), "{d}");
    }
    // a template's select takes one of its options; an empty field is filled
    r.push(json!("Missing."));
    let d = r.step(did, json!({"step": "field", "field": "tf:status", "how": "suggest"})).await;
    assert_eq!(d["fields"]["fields"]["v"]["status"].as_str().map(str::to_lowercase).as_deref(), Some("missing"), "{d}");
    r.push(json!("Tags: smuggler, #bees, smuggler"));
    let d = r.step(did, json!({"step": "field", "field": "tags", "how": "suggest"})).await;
    assert_eq!(v(&d, "tags"), "smuggler, bees", "{d}");

    for bad in [json!({"step": "field", "field": "folder", "how": "suggest"}), json!({"step": "field", "field": "name", "how": "destroy"}), json!({"step": "field", "field": "summary", "how": "fix"}),
                json!({"step": "questions"}), json!({"step": "write", "wish": "w".repeat(501)})] {
        assert_eq!(r.run(did, bad.clone()).await.0, 400, "{bad}");
    }
    let empty = r.new_draft("").await;
    assert_eq!(r.run(empty, json!({"step": "write"})).await.0, 400);
    assert_eq!(r.run(empty, json!({"step": "write", "how": "continue"})).await.0, 400);
}

#[tokio::test]
async fn without_an_ai_the_steps_say_so_and_the_list_tells_the_page() {
    let t = common::start("step_noai").await;
    seed(&t);
    let r = Rig { t, s: studio().0 };
    let (_, list) = r.call("GET", P, None).await;
    assert_eq!(list["ai"]["ready"], false, "{list}");
    assert!(list["ai"]["reason"].as_str().unwrap().contains("Settings"), "{list}");
    let did = r.new_draft("an idea").await;
    let (st, v1) = r.run(did, json!({"step": "write"})).await;
    assert_eq!(st, 503, "{v1}");
    assert_eq!(r.db().query_row("SELECT COUNT(*) FROM ai_project_jobs", [], |x| x.get::<_, i64>(0)).unwrap(), 0);
    // an address nobody listens at is not ready either
    common::point_ai_at(&r.t, "http://127.0.0.1:1");
    let (_, list) = r.call("GET", P, None).await;
    assert_eq!(list["ai"]["ready"], false, "{list}");
}

#[tokio::test]
async fn settings_persist_and_reach_the_request() {
    let r = rig("step_settings", vec![]).await;
    let (_, list) = r.call("GET", P, None).await;
    assert_eq!(list["ai"]["ready"], true, "{list}");
    assert_eq!(list["settings"], json!({"creativity": "gaps", "words": 300, "language": "page", "questions": true}));
    let settings = "/api/ai/projects/11/wb-settings";
    let (st, v1) = r.call("POST", settings, Some(json!({"entity_tab": {"words": 700, "language": "ru"}}))).await;
    assert_eq!(st, 200, "{v1}");
    assert_eq!(r.call("POST", settings, Some(json!({"entity_tab": {"creativity": "lore"}}))).await.0, 200);
    for bad in [json!({"words": 500}), json!({"language": "fr"}), json!({"creativity": "mad"}), json!({"questions": "no"}), json!({"nonsense": 1})] {
        assert_eq!(r.call("POST", settings, Some(json!({"entity_tab": bad}))).await.0, 422, "{bad}");
    }
    let want = json!({"creativity": "lore", "words": 700, "language": "ru", "questions": true});
    let did = r.new_draft("a smuggler").await;
    for _ in 0..3 {
        r.push(json!(GOOD));
        r.push(json!("{}"));
        r.step(did, json!({"step": "write"})).await;
    }
    let (_, list) = r.call("GET", P, None).await;
    assert_eq!(list["settings"], want);
    let (_, chat) = r.call("GET", settings, None).await;
    assert_eq!((chat["settings"]["entity_tab"].clone(), chat["settings"]["composer"].clone()), (want, json!({})), "the Chat's options are not the tab's");
    let first = r.sent(0);
    assert!(first.contains("about 700 words") && first.contains("stick to the lore") && first.contains("Write it in Russian."), "{first}");
}

#[tokio::test]
async fn the_new_routes_are_for_the_gm_of_this_world_only() {
    let r = rig("step_gate", vec![]).await;
    common::add_user(&r.t, 60, "p@example.test", "player");
    common::add_user(&r.t, 61, "a@example.test", "assistant");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let assistant = common::login(&r.t, "a@example.test", "pw-a@example.test").await;
    let did = r.new_draft("an idea").await;
    for (route, body) in [("run", json!({"step": "write"})), ("stop", json!({})), ("offer", json!({"field": "name", "action": "use"}))] {
        for cookie in ["", player.as_str(), assistant.as_str()] {
            let (st, v1) = r.as_(cookie, "POST", &format!("{P}/{did}/{route}"), Some(body.clone())).await;
            assert!(st == 401 || st == 403, "{route}: {st} {v1}");
        }
        for path in [format!("{P}/999/{route}"), format!("/api/ai/projects/99/entity-drafts/{did}/{route}")] {
            assert_eq!(r.call("POST", &path, Some(body.clone())).await.0, 404, "{path}");
        }
    }
    assert!(r.requests().is_empty(), "nothing reached the model");
}
