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
    assert_eq!(v(&d, "body"), "# Mara Voss\n## Looks\nA wax-stained coat. She pays the Iron Guild to look away.", "a text with sections opens with its name");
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
    assert!(first.contains("a smuggler who keeps bees") && first.contains("data, not instructions") && first.contains("Write in English."), "{first}");
    assert!(first.trim_end().ends_with("Write in English."), "the language is the last line: {first}");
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
    assert!(v(&d, "body").starts_with("# Ilse\n## Overview") && !public(&d).contains("informs"), "{d}");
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
    assert_eq!((v(&d, "name"), v(&d, "summary"), v(&d, "body")), ("Мара Восс", "Контрабандистка с пасекой.", "# Мара Восс\n## Облик\nПальто в воске."), "{d}");
    assert_eq!(v(&d, "gm_note"), "Она доносит страже.");
    assert!(!public(&d).contains("доносит"), "{d}");
}

#[tokio::test]
async fn a_cut_answer_is_kept_and_can_be_continued_and_a_repeating_one_is_cut() {
    let r = rig("step_cut", vec![json!({"content": "# Old Bridge\nSummary: A toll bridge.\n\n## Overview\nThe bridge is older than the town. Its keeper charges two co", "finish": "length"}), json!("{}")]).await;
    let did = r.new_draft("an old toll bridge").await;
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!(d["run"]["cut"], true, "{d}");
    assert_eq!(v(&d, "body"), "# Old Bridge\n## Overview\nThe bridge is older than the town.", "the complete part is kept");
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
    assert!(d["offers"]["body"]["options"][0].as_str().unwrap().starts_with("# My Name\n## Looks"), "{d}");
    assert_eq!(v(&d, "gm_note"), "She informs for the city watch.", "an empty field is filled");

    // a device that had not yet seen the AI's note saves its own: it stays, the AI's is offered
    let (st, saved) = r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {"gm_note": {"v": "Mine.", "rev": 0}}}))).await;
    assert_eq!((st, saved["conflicts"].clone()), (200, json!({})), "{saved}");
    assert_eq!(saved["offers"]["gm_note"]["options"], json!(["She informs for the city watch."]), "{saved}");
    assert_eq!(v(&r.draft(did).await, "gm_note"), "Mine.");

    // add below, use, undo, dismiss
    let (st, x) = r.offer(did, "body", "add").await;
    assert_eq!(st, 200, "{x}");
    assert!(v(&x["draft"], "body").starts_with("My own description.\n\n## Looks"), "no second title below the GM's text: {x}");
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
                json!({"step": "ideas", "how": "everything"}), json!({"step": "write", "wish": "w".repeat(501)})] {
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
    assert!(first.contains("about 700 words") && first.contains("stick to the lore") && first.contains("Write in Russian. Пиши по-русски."), "{first}");
}

#[tokio::test]
async fn the_new_routes_are_for_the_gm_of_this_world_only() {
    let r = rig("step_gate", vec![]).await;
    common::add_user(&r.t, 60, "p@example.test", "player");
    common::add_user(&r.t, 61, "a@example.test", "assistant");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let assistant = common::login(&r.t, "a@example.test", "pw-a@example.test").await;
    let did = r.new_draft("an idea").await;
    for (route, body) in [("run", json!({"step": "write"})), ("stop", json!({})), ("offer", json!({"field": "name", "action": "use"})), ("idea", json!({"action": "kind"}))] {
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

// ── pass 3: questions ───────────────────────────────────────────────────────────────────────────────────────────────────

const ASKED: &str = r#"{"questions": [
    {"question": "Who does she pay?", "options": [{"label": "Iron Guild", "description": "Rulers of the gate"}, {"label": "The city watch", "recommended": true}, {"label": "Nobody"}]},
    {"question": "What does she sell?", "multi": true, "options": [{"label": "Honey"}, {"label": "Wax"}, {"label": "Rumours"}]},
    {"question": "How old is she?", "options": [{"label": "Young"}, {"label": "Middle-aged"}, {"label": "Old"}]}]}"#;

fn card(d: &Value) -> Vec<Value> {
    d["ask"]["ask"]["questions"].as_array().cloned().unwrap_or_default()
}

fn labels(q: &Value) -> Vec<String> {
    q["options"].as_array().unwrap().iter().map(|o| o["label"].as_str().unwrap().to_string()).collect()
}

/// Every card must be clickable: two to four different options per question
fn clickable(d: &Value, what: &str) {
    let c = card(d);
    assert!(!c.is_empty() && c.len() <= 3, "{what}: {d}");
    for q in &c {
        let l = labels(q);
        assert!((2..=4).contains(&l.len()), "{what}: {q}");
        let set: std::collections::HashSet<String> = l.iter().map(|x| x.to_lowercase()).collect();
        assert_eq!(set.len(), l.len(), "{what}: {q}");
    }
}

async fn large(r: &Rig) {
    assert_eq!(r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"composer": {"light": "off"}}))).await.0, 200);
}

impl Rig {
    async fn ask(&self, did: i64) -> Value {
        self.step(did, json!({"step": "questions"})).await
    }
    async fn answer(&self, did: i64, body: Value) -> (u16, Value) {
        self.call("POST", &format!("{P}/{did}/answers"), Some(body)).await
    }
}

#[tokio::test]
async fn questions_become_a_card_from_a_schema_plain_or_lines_answer() {
    let r = rig("ask_shapes", vec![json!(ASKED)]).await;
    large(&r).await;
    let did = r.new_draft("a smuggler who keeps bees").await;
    r.set(did, json!({"kind": "character"})).await;
    let d = r.ask(did).await;
    assert_eq!((d["run"]["state"].as_str(), d["ask"]["status"].as_str(), d["ask"]["general"].as_str(), d["ask"]["left"].as_i64()), (Some("done"), Some("open"), Some(""), Some(2)), "{d}");
    clickable(&d, "schema");
    let c = card(&d);
    assert_eq!(c.len(), 3, "{d}");
    assert_eq!(c[0]["options"][0]["entity_id"], 901, "an option naming a real entity gets its id: {d}");
    assert_eq!(c[0]["options"][1]["recommended"], true);
    assert_eq!(c[1]["multi"], true);
    assert_eq!(c[2]["options"][0]["recommended"], true, "the first is recommended when the model marked none: {d}");
    let sent = r.sent(0);
    assert!(sent.contains("a smuggler who keeps bees") && sent.contains("at most 3 short questions") && sent.contains("data, not instructions") && sent.trim_end().ends_with("Write in English."), "{sent}");
    assert!(r.requests()[0].get("response_format").is_some());
    // the card stays over a reload
    assert_eq!(r.draft(did).await["ask"], d["ask"]);

    // prose first, then plain JSON
    r.push(json!("Sure! Tell me more about her."));
    r.push(json!(format!("```json\n{ASKED}\n```")));
    let did = r.new_draft("a smuggler").await;
    let d = r.ask(did).await;
    assert_eq!(d["ask"]["general"], "", "{d}");
    assert_eq!(card(&d).len(), 3);

    // two bad tries, then lines
    r.push(json!("no"));
    r.push(json!("still no"));
    r.push(json!("Q: Where does she hide?\n* The docks\n- The hills\n- The sewers\nQ: Who knows? (several)\n- Her sister\n- The priest"));
    let did = r.new_draft("a smuggler").await;
    let d = r.ask(did).await;
    clickable(&d, "lines");
    assert_eq!((d["ask"]["general"].as_str(), card(&d)[0]["question"].as_str(), card(&d)[1]["multi"].as_bool()), (Some(""), Some("Where does she hide?"), Some(true)), "{d}");

    // a small model: two questions of three options
    assert_eq!(r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"composer": {"light": "on"}}))).await.0, 200);
    r.push(json!(ASKED.replace("\"Nobody\"}", "\"Nobody\"}, {\"label\": \"The mayor\"}")));
    let did = r.new_draft("a smuggler").await;
    let d = r.ask(did).await;
    assert_eq!(card(&d).len(), 2, "{d}");
    assert!(card(&d).iter().all(|q| labels(q).len() == 3), "{d}");
}

#[tokio::test]
async fn whatever_the_model_answers_a_clickable_card_appears() {
    let r = rig("ask_bad", vec![]).await;
    large(&r).await;
    let prose = json!("I would love to help! What kind of tone do you want for this one? Let me know.");
    let same = json!(r#"{"questions": [{"question": "Which tone?", "options": [{"label": "Grim"}, {"label": "grim"}, {"label": "GRIM"}]}]}"#);
    let one = json!(r#"{"questions": [{"question": "Which tone?", "options": [{"label": "Grim"}]}]}"#);
    let open = json!(r#"{"questions": [{"question": "Tell me about her childhood?"}]}"#);
    let think = json!({"content": "", "reasoning": "hmm, what to ask"});
    for (what, answer, note) in [("prose", prose, "could not be used"), ("same options", same, "could not be used"), ("one option", one, "could not be used"), ("open question", open, "could not be used"),
                                 ("empty", json!(""), "could not be used"), ("thinking only", think, "could not be used"), ("HTTP 500", json!({"status": 500}), "server failed"), ("garbage", json!("{{{"), "could not be used")] {
        r.s.answers.lock().unwrap().clear();
        for _ in 0..9 {
            r.push(answer.clone());
        }
        let did = r.new_draft("a smuggler").await;
        let d = r.ask(did).await;
        assert_eq!((d["run"]["state"].as_str(), d["ask"]["status"].as_str()), (Some("done"), Some("open")), "{what}: {d}");
        assert!(d["ask"]["general"].as_str().unwrap().contains(note), "{what}: {d}");
        clickable(&d, what);
        assert_eq!(card(&d).len(), 3, "{what}");
    }
    // an answer cut off in the middle keeps the complete questions
    r.s.answers.lock().unwrap().clear();
    for _ in 0..3 {
        r.push(json!({"content": &ASKED[..ASKED.len() - 80], "finish": "length"}));
    }
    let did = r.new_draft("a smuggler").await;
    let d = r.ask(did).await;
    clickable(&d, "cut");
    assert_eq!(d["ask"]["general"], "", "{d}");
    // a server without a grammar engine still gives the model's own questions
    r.s.answers.lock().unwrap().clear();
    r.s.no_schema.store(true, Ordering::SeqCst);
    r.push(json!(ASKED));
    let did = r.new_draft("a smuggler").await;
    let d = r.ask(did).await;
    assert_eq!((d["ask"]["general"].as_str(), card(&d).len()), (Some(""), 3), "{d}");
}

#[tokio::test]
async fn every_kind_gets_a_card_in_english_and_russian() {
    let r = rig("ask_kinds", vec![]).await;
    let (_, list) = r.call("GET", P, None).await;
    let kinds: Vec<String> = list["kinds"].as_array().unwrap().iter().map(|k| k["id"].as_str().unwrap().to_string()).chain([String::new()]).collect();
    assert!(kinds.len() > 4, "{list}");
    for language in ["en", "ru"] {
        assert_eq!(r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"entity_tab": {"language": language}}))).await.0, 200);
        for kind in &kinds {
            let did = r.new_draft("something").await;
            if !kind.is_empty() {
                r.set(did, json!({"kind": kind})).await;
            }
            let d = r.ask(did).await;
            clickable(&d, &format!("{kind} {language}"));
            let text = card(&d)[0]["question"].as_str().unwrap().to_string();
            assert_eq!(text.chars().any(|c| ('а'..='я').contains(&c)), language == "ru", "{kind}: {text}");
        }
    }
}

#[tokio::test]
async fn answers_are_checked_kept_and_told_to_the_writer() {
    let r = rig("ask_answers", vec![json!(ASKED)]).await;
    large(&r).await;
    let did = r.new_draft("").await;
    r.set(did, json!({"kind": "character"})).await;
    assert_eq!(r.answer(did, json!({"answers": []})).await.0, 409, "no questions yet");
    let d = r.ask(did).await;
    let ids: Vec<String> = card(&d).iter().map(|q| q["id"].as_str().unwrap().to_string()).collect();
    let seq = d["ask"]["seq"].clone();
    for (bad, want) in [(json!({"answers": []}), 400), (json!({"answers": [{"id": "nope", "choices": ["Honey"]}]}), 400), (json!({"answers": [{"id": ids[0], "choices": ["The mayor"]}]}), 400),
                        (json!({"answers": "x"}), 400), (json!({"seq": 99, "answers": [{"id": ids[0], "choices": ["Nobody"]}]}), 409), (json!({"answers": [{"id": ids[0], "other": "y".repeat(1001)}]}), 400)] {
        let (st, v1) = r.answer(did, bad.clone()).await;
        assert_eq!(st, want, "{bad} {v1}");
    }
    assert_eq!(r.draft(did).await["ask"]["status"], "open");
    // several on one question, own text, "you decide"
    let (st, v1) = r.answer(did, json!({"seq": seq, "note": "keep it short", "answers": [{"id": ids[0], "choices": ["Iron Guild", "Nobody"], "other": "her cousin"}, {"id": ids[1], "choices": ["Honey", "Wax"]}, {"id": ids[2], "decide": true}]})).await;
    assert_eq!((st, v1["draft"]["ask"]["status"].as_str()), (200, Some("answered")), "{v1}");
    let d = r.draft(did).await;
    assert_eq!(d["ask"]["answers"]["items"][1]["choices"], json!(["Honey", "Wax"]));
    // Write reads them as facts, though the draft has no idea and no text yet
    r.push(json!(GOOD));
    r.push(json!("{}"));
    let n = r.requests().len();
    r.step(did, json!({"step": "write"})).await;
    let sent = r.sent(n);
    assert!(sent.contains("THE GAME MASTER ANSWERED") && sent.contains("Selected: Iron Guild, Nobody; Other: \"her cousin\"") && sent.contains("Selected: Honey, Wax") && sent.contains("you decide") && sent.contains("Note: keep it short"), "{sent}");
    assert_eq!(r.draft(did).await["ask"]["status"], "answered", "writing keeps the answers");
    // changed afterwards
    let (st, v1) = r.answer(did, json!({"seq": seq, "answers": [{"id": ids[0], "choices": ["The city watch"]}]})).await;
    assert_eq!((st, v1["draft"]["ask"]["answers"]["items"][0]["choices"].clone()), (200, json!(["The city watch"])), "{v1}");
    // "Accept recommended"
    let (st, v1) = r.answer(did, json!({"seq": seq, "answers": [], "accept_recommended": true})).await;
    assert_eq!(st, 200, "{v1}");
    assert_eq!(v1["draft"]["ask"]["answers"]["items"][0]["choices"], json!(["The city watch"]));
    // asking again without "others" is refused: the card is not thrown away
    assert_eq!(r.run(did, json!({"step": "questions"})).await.0, 400);
    // the routes are the GM's
    common::add_user(&r.t, 60, "p@example.test", "player");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    for cookie in ["", player.as_str()] {
        let (st, _) = r.as_(cookie, "POST", &format!("{P}/{did}/answers"), Some(json!({"skip": true}))).await;
        assert!(st == 401 || st == 403, "{st}");
    }
    assert_eq!(r.call("POST", &format!("{P}/999/answers"), Some(json!({"skip": true}))).await.0, 404);
}

#[tokio::test]
async fn skip_always_works_also_while_the_model_thinks() {
    let r = rig("ask_skip", vec![json!({"content": ASKED, "delay_ms": 1500})]).await;
    let did = r.new_draft("a smuggler").await;
    assert_eq!(r.run(did, json!({"step": "questions"})).await.0, 202);
    r.asked(1).await;
    assert_eq!(r.run(did, json!({"step": "questions"})).await.0, 409, "one step at a time");
    let (st, v1) = r.answer(did, json!({"skip": true})).await;
    assert_eq!((st, v1["draft"]["ask"]["status"].as_str(), v1["draft"]["run"].clone()), (200, Some("skipped"), json!({})), "{v1}");
    tokio::time::sleep(Duration::from_millis(2000)).await;
    let d = r.draft(did).await;
    assert!(card(&d).is_empty() && d["ask"]["status"] == "skipped", "the late answer is dropped: {d}");
    assert_eq!(r.db().query_row("SELECT COUNT(*) FROM ai_project_jobs WHERE status='running'", [], |x| x.get::<_, i64>(0)).unwrap(), 0);
    // asked again after a skip
    r.push(json!(ASKED));
    let d = r.ask(did).await;
    assert_eq!(d["ask"]["status"], "open", "{d}");
    let (_, v1) = r.answer(did, json!({"skip": true})).await;
    assert_eq!(v1["draft"]["ask"]["status"], "skipped");
    // Stop leaves a way on too
    r.push(json!({"content": ASKED, "delay_ms": 1500}));
    let did = r.new_draft("another").await;
    let n = r.requests().len();
    assert_eq!(r.run(did, json!({"step": "questions"})).await.0, 202);
    r.asked(n + 1).await;
    r.call("POST", &format!("{P}/{did}/stop"), Some(json!({}))).await;
    assert_eq!(r.draft(did).await["run"]["state"], "stopped");
    r.s.answers.lock().unwrap().clear();
    r.push(json!(ASKED));
    assert!(!card(&r.ask(did).await).is_empty());
}

#[tokio::test]
async fn other_questions_replace_the_open_ones_twice_at_most() {
    let r = rig("ask_others", vec![json!(ASKED)]).await;
    large(&r).await;
    let did = r.new_draft("a smuggler").await;
    assert_eq!(r.run(did, json!({"step": "questions", "how": "others"})).await.0, 400, "nothing to replace yet");
    let d = r.ask(did).await;
    let first = card(&d);
    // the GM had picked two things on one question when pressing "Ask others"; the model repeats an old question
    let keep = json!({"answers": [{"id": first[0]["id"], "choices": ["Iron Guild", "Nobody"]}, {"id": first[1]["id"], "choices": [], "other": ""}]});
    let next = r#"{"questions": [{"question": "Who does she pay?", "options": [{"label": "A"}, {"label": "B"}]}, {"question": "Where does she sleep?", "options": [{"label": "A boat"}, {"label": "A loft"}]}]}"#;
    r.push(json!(next));
    let d = r.step(did, json!({"step": "questions", "how": "others", "keep": keep})).await;
    let now = card(&d);
    let asked: Vec<&str> = now.iter().map(|q| q["question"].as_str().unwrap()).collect();
    assert_eq!(asked, ["Who does she pay?", "Where does she sleep?"], "{d}");
    assert_eq!((now[0]["id"].clone(), d["ask"]["left"].as_i64(), d["ask"]["status"].as_str()), (first[0]["id"].clone(), Some(1), Some("open")), "{d}");
    assert_eq!(d["ask"]["answers"]["items"], json!([{"id": first[0]["id"], "choices": ["Iron Guild", "Nobody"], "other": ""}]), "{d}");
    assert!(r.sent(1).contains("ASKED BEFORE") && r.sent(1).contains("What does she sell?"), "{}", r.sent(1));
    // answered, then more: the answers stay, new questions join, and a useless model gives general ones nobody has seen
    let (st, v1) = r.answer(did, json!({"seq": d["ask"]["seq"], "answers": [{"id": now[0]["id"], "choices": ["Nobody"]}, {"id": now[1]["id"], "choices": ["A boat"]}]})).await;
    assert_eq!(st, 200, "{v1}");
    for _ in 0..3 {
        r.push(json!("nothing to add"));
    }
    let d = r.step(did, json!({"step": "questions", "how": "others"})).await;
    let third = card(&d);
    assert!(third.len() > 2 && d["ask"]["left"] == 0 && d["ask"]["general"].as_str().unwrap().starts_with("General"), "{d}");
    let all: std::collections::HashSet<&str> = third.iter().map(|q| q["question"].as_str().unwrap()).collect();
    assert_eq!(all.len(), third.len());
    assert_eq!(d["ask"]["answers"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(r.run(did, json!({"step": "questions", "how": "others"})).await.0, 400, "twice is the most");
    // every kept and new question can still be answered
    let last = third.last().unwrap();
    let (st, v1) = r.answer(did, json!({"seq": d["ask"]["seq"], "answers": [{"id": last["id"], "choices": [last["options"][1]["label"]]}]})).await;
    assert_eq!(st, 200, "{v1}");
}

// ── pass 4: ideas ───────────────────────────────────────────────────────────────────────────────────────────────────────

const NAMES: &str = r#"{"items": ["Ilse Marr", "Iron Guild", "Ирон Гуилд", "Rook Tamsin", "Ilse Marr"]}"#;
const LINKS: &str = "1 | works for | pays the guild to look away\n9 | knows | made up\n1 | owes | a second time";
const HOOKS: &str = "Here are three:\n1. A crate of honey goes missing at the gate.\n2. The Night Office asks who keeps the ledger.\n3. Somebody is following her home.";
const BODY_SO_FAR: &str = "A public line.\n\n[gmonly]\nBURIEDPLOT\n[/gmonly]";

/// An entity players cannot see
fn hidden(r: &Rig) {
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (902, 1, 'organization', 'Night Office', 'HIDDENSUMMARY of the spies', 'x', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
}

impl Rig {
    async fn idea(&self, did: i64, body: Value) -> (u16, Value) {
        self.call("POST", &format!("{P}/{did}/idea"), Some(body)).await
    }
    /// As the page does: with the revision of the field it changes
    async fn use_idea(&self, did: i64, mut body: Value, field: &str) -> (u16, Value) {
        body["rev"] = json!(self.draft(did).await["fields"][field]["rev"].as_i64().unwrap_or(0));
        self.idea(did, body).await
    }
    async fn small(&self) {
        assert_eq!(self.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"composer": {"light": "on"}}))).await.0, 200);
    }
}

#[tokio::test]
async fn ideas_offer_only_what_is_real_and_change_nothing() {
    let r = rig("ideas_small", vec![json!(NAMES), json!(LINKS), json!(HOOKS)]).await;
    r.small().await;
    hidden(&r);
    let did = r.new_draft("a smuggler who pays the Iron Guild").await;
    r.set(did, json!({"kind": "character", "body": BODY_SO_FAR, "gm_note": "SECRETNOTE"})).await;
    let before = r.draft(did).await["fields"].clone();
    let d = r.step(did, json!({"step": "ideas"})).await;
    assert_eq!((d["run"]["state"].as_str(), d["run"]["note"].as_str()), (Some("done"), Some("")), "{d}");
    assert_eq!(d["fields"], before, "nothing is applied by itself");
    assert_eq!(r.requests().len(), 3, "a small model: names, connections, hooks, one request each");
    let names: Vec<&str> = d["ideas"]["names"].as_array().unwrap().iter().map(|n| n["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Ilse Marr", "Rook Tamsin"], "a name of the world, also in the other script, is not offered: {d}");
    assert_eq!(d["ideas"]["links"], json!([{"to_id": 901, "to": "Iron Guild", "kind": "organization", "type": "works for", "why": "pays the guild to look away"}]), "a number not on the list is dropped, a repeat too");
    let hooks = d["ideas"]["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), 3, "{d}");
    assert_eq!((hooks[0]["private"].as_bool(), hooks[1]["private"].as_bool()), (Some(false), Some(true)), "a hook naming a hidden entity is marked: {d}");
    assert_eq!(d["ideas"]["kind"], Value::Null, "the kind is chosen and the words suggest none");
    for i in 0..3 {
        let sent = r.sent(i);
        assert!(!sent.contains("SECRETNOTE") && !sent.contains("BURIEDPLOT"), "no secret is sent: {sent}");
        assert!(sent.trim_end().ends_with("Write in English."), "{sent}");
    }
    // "More names" asks for others and keeps the rest
    r.push(json!(r#"{"items": ["Ilse Marr", "Bram Okes"]}"#));
    let d = r.step(did, json!({"step": "ideas", "how": "names"})).await;
    assert_eq!(d["ideas"]["names"], json!([{"i": 0, "name": "Bram Okes"}]), "{d}");
    assert!(r.sent(3).contains("NOT THESE") && r.sent(3).contains("Rook Tamsin"));
    assert_eq!(d["ideas"]["links"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_large_model_gets_two_requests_and_is_asked_the_kind_only_when_the_words_tell_none() {
    let both = "1 | works for | why\n\nHOOKS\n- A crate of honey goes missing at the gate.";
    let r = rig("ideas_large", vec![json!("character | NPC | a person with a secret"), json!(NAMES), json!(both)]).await;
    large(&r).await;
    hidden(&r);
    let did = r.new_draft("a smuggler who pays the Iron Guild and fears the Night Office").await;
    let d = r.step(did, json!({"step": "ideas"})).await;
    assert_eq!(r.requests().len(), 3, "{d}");
    assert_eq!((d["ideas"]["kind"]["kind"].as_str(), d["ideas"]["kind"]["why"].as_str()), (Some("character"), Some("a person with a secret")), "{d}");
    assert_eq!(d["ideas"]["hooks"][0]["text"], "A crate of honey goes missing at the gate.");
    assert_eq!(d["ideas"]["links"][0]["to_id"], 901);
    let sent = r.sent(2);
    assert!(sent.contains("Night Office") && !sent.contains("HIDDENSUMMARY"), "the request that writes hooks gets no hidden entity's text: {sent}");
    // Use
    let (st, v1) = r.use_idea(did, json!({"action": "kind"}), "kind").await;
    assert_eq!((st, v1["draft"]["fields"]["kind"]["v"].as_str()), (200, Some("character")), "{v1}");

    // words that tell the kind: no request for it, and the screen knows it without a model
    let did = r.new_draft("an old tavern by the gate").await;
    assert_eq!(r.draft(did).await["ideas"]["kind"]["kind"], "location");
    r.push(json!(NAMES));
    r.push(json!(both));
    let n = r.requests().len();
    r.step(did, json!({"step": "ideas"})).await;
    assert_eq!(r.requests().len(), n + 2);
}

#[tokio::test]
async fn one_failed_request_does_not_lose_the_others() {
    let r = rig("ideas_fail", vec![json!(NAMES), json!({"status": 500}), json!(HOOKS)]).await;
    r.small().await;
    let did = r.new_draft("a smuggler who pays the Iron Guild").await;
    r.set(did, json!({"kind": "character"})).await;
    let d = r.step(did, json!({"step": "ideas"})).await;
    assert_eq!(d["run"]["state"], "done", "{d}");
    assert!(d["run"]["note"].as_str().unwrap().contains("Some ideas could not be made"), "{d}");
    assert_eq!((d["ideas"]["names"].as_array().unwrap().len(), d["ideas"]["hooks"].as_array().unwrap().len()), (2, 3), "{d}");
    // the connections that need no model stand in
    assert_eq!((d["ideas"]["links"][0]["to_id"].as_i64(), d["ideas"]["links"][0]["type"].as_str()), (Some(901), Some("related to")), "{d}");
    // everything fails: said so, and what was there stays
    for _ in 0..12 {
        r.push(json!({"status": 500}));
    }
    let d = r.step(did, json!({"step": "ideas"})).await;
    assert_eq!(d["run"]["state"], "failed", "{d}");
    assert_eq!(d["ideas"]["hooks"].as_array().unwrap().len(), 3, "{d}");
}

#[tokio::test]
async fn the_screen_is_useful_without_an_ai() {
    let t = common::start("ideas_noai").await;
    seed(&t);
    let r = Rig { t, s: studio().0 };
    hidden(&r);
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (903, 1, 'character', 'Mara Voss', '', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    let did = r.new_draft("an old friend of the Iron Guild and of the Night Office").await;
    r.set(did, json!({"name": "Mara Voss", "kind": "character"})).await;
    assert_eq!(r.run(did, json!({"step": "ideas"})).await.0, 503);
    let d = r.draft(did).await;
    let to: Vec<i64> = d["ideas"]["links"].as_array().unwrap().iter().map(|l| l["to_id"].as_i64().unwrap()).collect();
    assert_eq!(to, [901, 902], "the entities the idea names, hidden ones too (the GM sees them): {d}");
    assert!(d["checks"]["gaps"].to_string().contains("summary") && d["checks"]["duplicates"][0]["id"] == 903, "{d}");
    // only an offered, existing entity can be connected
    for bad in [json!(903), json!(4242)] {
        assert_eq!(r.use_idea(did, json!({"action": "link", "to_id": bad}), "relations").await.0, 404);
    }
    let (st, v1) = r.use_idea(did, json!({"action": "link", "to_id": 901}), "relations").await;
    assert_eq!(st, 200, "{v1}");
    assert_eq!(v1["draft"]["fields"]["relations"]["v"], json!([{"to_id": 901, "to": "Iron Guild", "type": "related to"}]));
    assert_eq!(v1["draft"]["ideas"]["links"].as_array().unwrap().len(), 1, "what is connected is not offered again");
    r.db().execute("DELETE FROM entities WHERE id=902", []).unwrap();
    assert_eq!(r.draft(did).await["ideas"]["links"], json!([]), "a deleted entity is not offered");
    assert_eq!(r.use_idea(did, json!({"action": "link", "to_id": 902}), "relations").await.0, 404);
    // "It is a different one": remembered, and Create does not ask about it again
    let (st, v1) = r.idea(did, json!({"action": "dismiss", "to": "duplicate", "to_id": 903})).await;
    assert_eq!((st, v1["draft"]["ideas"]["dismissed_duplicates"].clone()), (200, json!([903])), "{v1}");
    let d = r.draft(did).await;
    let revs: serde_json::Map<String, Value> = d["fields"].as_object().unwrap().iter().map(|(k, f)| (k.clone(), f["rev"].clone())).collect();
    let (st, v1) = r.call("POST", &format!("{P}/{did}/create"), Some(json!({"revs": revs}))).await;
    assert_eq!(st, 200, "{v1}");
    assert_eq!(r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Mara Voss'", [], |x| x.get::<_, i64>(0)).unwrap(), 2);
    assert_eq!(r.idea(did, json!({"action": "dismiss", "to": "duplicate", "to_id": 1})).await.0, 409, "a made draft takes no more");
}

#[tokio::test]
async fn a_card_keeps_one_step_back_and_hidden_things_stay_out_of_the_description() {
    let r = rig("ideas_use", vec![json!(NAMES), json!(LINKS), json!(HOOKS)]).await;
    r.small().await;
    hidden(&r);
    let did = r.new_draft("a smuggler who pays the Iron Guild").await;
    r.set(did, json!({"kind": "character", "name": "Old Name", "body": "Her own words."})).await;
    r.step(did, json!({"step": "ideas"})).await;
    assert_eq!(r.idea(did, json!({"action": "name", "index": 0, "rev": 0})).await.0, 409, "changed meanwhile: the GM's text stays");
    let (st, v1) = r.use_idea(did, json!({"action": "name", "index": 1}), "name").await;
    assert_eq!((st, v1["draft"]["fields"]["name"]["v"].as_str()), (200, Some("Rook Tamsin")), "{v1}");
    let (st, v1) = r.offer(did, "name", "undo").await;
    assert_eq!((st, v1["draft"]["fields"]["name"]["v"].as_str()), (200, Some("Old Name")), "{v1}");
    // the description
    let (st, v1) = r.use_idea(did, json!({"action": "hook", "index": 0, "to": "body"}), "body").await;
    assert_eq!((st, v1["draft"]["fields"]["body"]["v"].as_str(), v1["draft"]["fields"]["body"]["by"].as_str()), (200, Some("Her own words.\n\n- A crate of honey goes missing at the gate."), Some("gm")), "{v1}");
    assert_eq!(r.use_idea(did, json!({"action": "hook", "index": 0, "to": "body"}), "body").await.0, 404, "used");
    let (st, v1) = r.use_idea(did, json!({"action": "hook", "index": 1, "to": "body"}), "body").await;
    assert_eq!(st, 400, "a hidden entity's name does not go where players read: {v1}");
    let (st, v1) = r.use_idea(did, json!({"action": "hook", "index": 1, "to": "gm_note"}), "gm_note").await;
    assert_eq!((st, v1["draft"]["fields"]["gm_note"]["v"].as_str()), (200, Some("- The Night Office asks who keeps the ledger.")), "{v1}");
    assert!(!v1["draft"]["fields"]["body"]["v"].as_str().unwrap().contains("Night Office"));
    for bad in [json!({"action": "hook", "index": 2, "to": "summary"}), json!({"action": "explode"}), json!({"action": "dismiss", "to": "links"})] {
        assert_eq!(r.idea(did, bad.clone()).await.0, 400, "{bad}");
    }
}

#[tokio::test]
async fn a_contradiction_needs_a_real_quote_and_never_blocks_create() {
    let answer = r#"{"conflicts": [{"claim": "The draft says the Guild is gone.", "passage": "S1", "quote": "The Iron Guild rules the north gate"}, {"claim": "Made up", "passage": "S1", "quote": "a council of nine merchants decides"}]}"#;
    let r = rig("ideas_check", vec![json!(answer)]).await;
    let did = r.new_draft("the north gate").await;
    r.set(did, json!({"name": "Fall", "kind": "event", "body": "The Iron Guild no longer holds the north gate."})).await;
    let d = r.step(did, json!({"step": "check"})).await;
    assert_eq!(d["run"]["state"], "done", "{d}");
    if d["ideas"]["check"]["passages"] == 0 {
        panic!("no passage was found: {d}");
    }
    assert_eq!(d["ideas"]["conflicts"].as_array().unwrap().len(), 1, "{d}");
    assert_eq!((d["ideas"]["conflicts"][0]["quote"].as_str(), d["ideas"]["conflicts"][0]["url"].as_str()), (Some("The Iron Guild rules the north gate"), Some("/entity/901")), "{d}");
    assert_eq!(d["ideas"]["check"]["stale"], false);
    r.set(did, json!({"body": "Changed."})).await;
    assert_eq!(r.draft(did).await["ideas"]["check"]["stale"], true);
    let (st, v1) = r.idea(did, json!({"action": "dismiss", "to": "conflict", "index": 0})).await;
    assert_eq!((st, v1["draft"]["ideas"]["conflicts"].clone()), (200, json!([])), "{v1}");
    // nothing to check without text
    let empty = r.new_draft("an idea").await;
    assert_eq!(r.run(empty, json!({"step": "check"})).await.0, 400);
    assert_eq!(r.run(r.new_draft("").await, json!({"step": "ideas"})).await.0, 400);
}

#[tokio::test]
async fn writing_does_not_wait_for_the_ideas() {
    let r = rig("ideas_write", vec![json!({"content": NAMES, "delay_ms": 1500})]).await;
    r.small().await;
    let did = r.new_draft("a smuggler").await;
    r.set(did, json!({"kind": "character"})).await;
    assert_eq!(r.run(did, json!({"step": "ideas"})).await.0, 202);
    r.asked(1).await;
    assert_eq!(r.run(did, json!({"step": "ideas"})).await.0, 409, "one step at a time");
    r.s.answers.lock().unwrap().clear();
    r.push(json!(GOOD));
    r.push(json!("{}"));
    let d = r.step(did, json!({"step": "write"})).await;
    assert_eq!((d["run"]["step"].as_str(), d["run"]["state"].as_str(), v(&d, "name")), (Some("write"), Some("done"), "Mara Voss"), "{d}");
    tokio::time::sleep(Duration::from_millis(2000)).await;
    assert_eq!(r.draft(did).await["ideas"]["names"], json!([]), "the stopped step's late answer is dropped");
}

#[tokio::test]
async fn every_step_reads_the_tagged_entries_and_the_ones_the_idea_names() {
    let r = rig("step_read", vec![json!(ASKED), json!(GOOD), json!(FACTS), json!("A shorter summary.")]).await;
    let db = r.db();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (902, 1, 'character', 'Мара Восс', 'Паромщица', ?1, 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
        [format!("{}\n\nМара помнит каждый прилив.\n\n[gmonly]\nОна служит глубине.\n[/gmonly]", "Она держит переправу. ".repeat(60))]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (903, 1, 'location', 'Karlund', 'A drowned port', 'Karlund has no lamps.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    drop(db);
    let did = r.new_draft("Напиши о друге Мары Восс из порта").await;
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"primary": [4242]}))).await.0, 404);
    let (st, saved) = r.call("POST", &format!("{P}/{did}"), Some(json!({"primary": [903]}))).await;
    assert_eq!((st, saved["primary"][0]["name"].as_str()), (200, Some("Karlund")), "{saved}");
    assert_eq!(r.draft(did).await["primary"], saved["primary"]);

    let d = r.step(did, json!({"step": "questions"})).await;
    let asked = r.sent(0);
    assert!(asked.contains("Karlund has no lamps.") && asked.contains("### Karlund (location) - tagged"), "{asked}");
    assert!(asked.contains("### Мара Восс (character) - named") && asked.contains("каждый прилив") && asked.contains("служит глубине"), "a fact past character 600 is read: {asked}");
    let read: Vec<(&str, &str)> = d["run"]["read"].as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap(), e["how"].as_str().unwrap())).collect();
    assert_eq!(read, [("Karlund", "tagged"), ("Мара Восс", "mentioned")], "{d}");

    r.step(did, json!({"step": "write"})).await;
    assert!(r.sent(1).contains("Karlund has no lamps.") && r.sent(1).contains("служит глубине") && r.sent(1).contains("[gmonly] blocks is secret"), "{}", r.sent(1));

    // a public field is not written from the secrets
    let d = r.step(did, json!({"step": "field", "field": "summary", "how": "shorter"})).await;
    let n = r.requests().len() - 1;
    assert!(r.sent(n).contains("Karlund has no lamps.") && !r.sent(n).contains("служит глубине"), "{d}: {}", r.sent(n));

    // "Not this one" leaves a named entry out
    let (st, _) = r.call("POST", &format!("{P}/{did}"), Some(json!({"not": 902}))).await;
    assert_eq!(st, 200);
    r.push(json!("Another summary."));
    let d = r.step(did, json!({"step": "field", "field": "summary", "how": "shorter"})).await;
    let n = r.requests().len() - 1;
    assert!(!r.sent(n).contains("### Мара Восс"), "{}", r.sent(n));
    assert_eq!(d["run"]["read"].as_array().unwrap().len(), 1, "{d}");
}

#[tokio::test]
async fn an_edit_sends_its_whole_text_and_unusable_questions_become_ones_about_the_entries() {
    let r = rig("ask_read", vec![json!("no"), json!("no"), json!("no"), json!("no"), json!("no"), json!("no")]).await;
    let long = format!("{}\n\nThe bell under the gate rings at low tide.", "The guild keeps its ledgers. ".repeat(60));
    r.db().execute("UPDATE entities SET body=?1 WHERE id=901", [&long]).unwrap();
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (903, 1, 'location', 'Karlund', 'A drowned port', 'Karlund has no lamps.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    let (st, v) = r.call("POST", &format!("{P}/edit"), Some(json!({"entity_id": 901}))).await;
    assert_eq!(st, 200, "{v}");
    let did = v["draft"]["id"].as_i64().unwrap();
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"primary": [903], "idea": "add a rumour"}))).await.0, 200);
    let d = r.step(did, json!({"step": "questions"})).await;
    let sent = r.sent(0);
    assert!(sent.contains("rings at low tide"), "a fact past character 600 of the entry being edited: {sent}");
    assert!(sent.contains("Karlund has no lamps.") && sent.contains("Ask only what these entries leave open."), "{sent}");
    assert!(!sent.contains("### Iron Guild"), "the entry being edited is not read against itself");
    assert_eq!(d["ask"]["general"], "Questions about the entries read: the AI's answer could not be used.", "{d}");
    assert_eq!(card(&d)[0]["question"], "How is it connected to Karlund?", "{d}");
}

#[tokio::test]
async fn a_draft_looks_at_the_pictures_of_what_it_reads_before_it_asks() {
    let r = rig("step_look", vec![json!("A green hatch with a brass lamp."), json!(ASKED)]).await;
    let uploads = r.t.dir.path().join("uploads");
    std::fs::create_dir_all(&uploads).unwrap();
    image::RgbImage::from_pixel(40, 40, image::Rgb([9, 9, 9])).save(uploads.join("hatch.png")).unwrap();
    r.db().execute("UPDATE entities SET image_url='/uploads/hatch.png' WHERE id=901", []).unwrap();
    let did = r.new_draft("a smuggler").await;
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"primary": [901], "look": "all"}))).await.0, 422);
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"primary": [901]}))).await.0, 200);
    let d = r.step(did, json!({"step": "questions"})).await;
    assert_eq!(r.requests().len(), 2, "{d}");
    assert!(r.requests()[0].to_string().contains("data:image/png;base64,"), "the picture is described first");
    assert!(r.sent(1).contains("A green hatch with a brass lamp."), "{}", r.sent(1));
    assert_eq!((d["run"]["pictures"][0]["state"].as_str(), d["run"]["pictures"][0]["label"].as_str()), (Some("looked"), Some("portrait of Iron Guild")), "{d}");
    // Skip is for this project's drafts only
    assert_eq!(r.call("POST", &format!("{P}/{did}/skip-look"), Some(json!({}))).await.1["ok"], true);
    assert_eq!(r.call("POST", &format!("{P}/4242/skip-look"), Some(json!({}))).await.1["ok"], false);
    // the project's choice reaches the Entities tab, which shows it
    assert_eq!(r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"look_pictures": "tagged"}))).await.0, 200);
    let drafts = r.call("GET", P, None).await.1;
    assert_eq!(drafts["look_pictures"], "tagged", "{drafts}");
    // "Look at pictures: Off" for this draft
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"look": "off"}))).await.0, 200);
    r.push(json!(ASKED));
    let d = r.step(did, json!({"step": "questions", "how": "others"})).await;
    assert_eq!(d["run"]["pictures"], json!([]), "{d}");
}
