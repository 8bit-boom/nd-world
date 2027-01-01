//! (Pass 5) Fill thin entries (`GET`/`POST …/thin`) and "Also make a draft for …" in the Entities tab. Studio is a scripted mock that answers by the
//! entry asked for, so nothing depends on the order of requests.
mod common;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    /// (a text the request holds, the answer); the first that matches answers
    answers: Arc<Mutex<Vec<(String, String)>>>,
    delay_ms: Arc<AtomicU64>,
    broken: Arc<AtomicBool>,
}

fn studio() -> (Studio, axum::Router) {
    let s = Studio { seen: Default::default(), answers: Default::default(), delay_ms: Default::default(), broken: Default::default() };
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
                let text = common::prompt_of(&v);
                s.seen.lock().unwrap().push(v);
                let d = s.delay_ms.load(Ordering::SeqCst);
                if d > 0 {
                    tokio::time::sleep(Duration::from_millis(d)).await;
                }
                if s.broken.load(Ordering::SeqCst) {
                    return reply(500, json!({"error": {"message": "the model crashed"}}));
                }
                let answer = s.answers.lock().unwrap().iter().find(|(k, _)| text.contains(k)).map(|(_, a)| a.clone()).unwrap_or_else(|| "{}".into());
                reply(200, json!({"choices": [{"message": {"content": answer}, "finish_reason": "stop"}]}))
            }
        }))
    };
    (s, router)
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

const THIN: &str = "/api/ai/projects/11/thin";

fn entry(db: &rusqlite::Connection, id: i64, name: &str, summary: &str, body: &str, tags: &str, visible: bool) {
    db.execute(
        "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, ?3, ?4, ?5, ?6, '2026-12-01 10:00:00', '2026-12-01 10:00:00')",
        rusqlite::params![id, name, summary, body, tags, visible as i64],
    )
    .unwrap();
}

async fn rig(name: &str) -> Rig {
    let (s, router) = studio();
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("DELETE FROM entities WHERE world_id=1", []).unwrap();
    entry(&db, 901, "Mara Voss", "", "Mara sells bait. [gmonly]She poisoned the reeve.[/gmonly]", "", true);
    entry(&db, 902, "Iron Guild", "The Iron Guild rules the north gate.", &"The guild keeps the gate and counts every cart that passes. ".repeat(6), "guild", true);
    entry(&db, 903, "Black Hand", "A hidden cell.", "The Black Hand pays Mara Voss for news.", "", false);
    entry(&db, 904, "Вера Холт", "Служащая в порту.", "Короткий текст.", "порт", true);
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (905, 1, 'note', 'Campaign Summary', '', '', 'campaign-summary', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn as_(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.as_(&self.t.gm, method, path, body).await
    }
    fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(&self.t.cfg.db_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }
    fn answer(&self, key: &str, answer: Value) {
        self.s.answers.lock().unwrap().push((key.to_string(), answer.as_str().map(str::to_string).unwrap_or_else(|| answer.to_string())));
    }
    fn prompts(&self) -> Vec<String> {
        self.s.seen.lock().unwrap().iter().map(common::prompt_of).collect()
    }
    fn job(&self, jid: i64) -> (String, Value, String) {
        let (st, res, err): (String, String, String) = self.db().query_row("SELECT status, result_json, error FROM ai_project_jobs WHERE id=?1", [jid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        (st, serde_json::from_str(&res).unwrap_or(Value::Null), err)
    }
    async fn wait(&self, jid: i64) -> (String, Value, String) {
        let t0 = Instant::now();
        loop {
            let j = self.job(jid);
            if j.0 != "running" {
                return j;
            }
            assert!(t0.elapsed() < Duration::from_secs(90), "the job stayed running: {:?}", j.1);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
    async fn fill(&self, ids: &[i64], fields: &[&str]) -> i64 {
        let (st, v) = self.call("POST", THIN, Some(json!({"entries": ids, "fields": fields}))).await;
        assert_eq!(st, 200, "{v}");
        v["job_id"].as_i64().unwrap()
    }
    fn changes(&self) -> Vec<(i64, String, String, Value, Value)> {
        let db = self.db();
        let mut st = db.prepare("SELECT id, action, status, payload_json, COALESCE(checks_json,'') FROM ai_project_changes WHERE kind='entity' ORDER BY id").unwrap();
        st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))).unwrap().flatten()
            .map(|(id, a, s, p, c)| (id, a, s, serde_json::from_str(&p).unwrap_or(Value::Null), serde_json::from_str(&c).unwrap_or(Value::Null))).collect()
    }
    fn text(&self, id: i64, column: &str) -> String {
        self.db().query_row(&format!("SELECT CAST(COALESCE({column},'') AS TEXT) FROM entities WHERE id=?1"), [id], |r| r.get(0)).unwrap()
    }
    fn snapshot(&self) -> String {
        let db = self.db();
        let mut st = db.prepare("SELECT id, name, summary, body, tags, visible_to_players FROM entities ORDER BY id").unwrap();
        let rows: Vec<String> = st.query_map([], |r| Ok(format!("{} {} {:?} {:?} {:?} {}", r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, i64>(5)?))).unwrap().flatten().collect();
        let n: i64 = db.query_row("SELECT COUNT(*) FROM entity_relations", [], |r| r.get(0)).unwrap();
        format!("{rows:?} {n}")
    }
}

#[tokio::test]
async fn thin_entries_are_listed_with_their_reasons_and_only_for_the_gm() {
    let r = rig("thin_list").await;
    let (st, v) = r.call("GET", THIN, None).await;
    assert_eq!(st, 200, "{v}");
    let of = |id: i64| v["entries"].as_array().unwrap().iter().find(|e| e["id"] == id).cloned().unwrap_or(Value::Null);
    assert_eq!(of(901)["reasons"], json!(["summary", "body", "tags", "links"]), "{v}");
    assert_eq!(of(902)["reasons"], json!(["links"]), "{v}");
    assert_eq!((of(903)["hidden"].clone(), of(903)["reasons"].clone()), (json!(true), json!(["body", "tags", "links", "unnamed"])), "{v}");
    assert_eq!(of(904)["reasons"], json!(["body", "links", "unnamed"]), "{v}");
    assert_eq!((of(905), v["total"].clone(), v["max"].clone()), (Value::Null, json!(4), json!(10)), "the campaign summary is not listed");
    assert_eq!(v["entries"][0]["id"].as_i64().map(|i| [901, 903].contains(&i)), Some(true), "the emptiest first: {v}");
    assert!(r.s.seen.lock().unwrap().is_empty(), "counted without a model");

    for (body, code) in [
        (json!({"fields": ["summary"]}), 400),
        (json!({"entries": [901]}), 400),
        (json!({"entries": [901], "fields": ["name"]}), 400),
        (json!({"entries": [901, 902, 903, 904, 1, 2, 3, 4, 5, 6, 7], "fields": ["summary"]}), 400),
        (json!({"entries": [99999], "fields": ["summary"]}), 404),
        (json!({"entries": [905], "fields": ["summary"]}), 404),
        (json!({"entries": [901], "fields": ["summary"], "output_language": "??"}), 422),
    ] {
        let (st, v) = r.call("POST", THIN, Some(body.clone())).await;
        assert_eq!(st, code, "{body} {v}");
    }
    assert_eq!(r.call("GET", "/api/ai/projects/999/thin", None).await.0, 404);
    assert_eq!(r.call("POST", "/api/ai/projects/999/thin", Some(json!({"entries": [901], "fields": ["summary"]}))).await.0, 404);
    common::add_user(&r.t, 7, "player@example.test", "player");
    common::add_user(&r.t, 8, "helper@example.test", "assistant");
    for who in ["player@example.test", "helper@example.test"] {
        let cookie = common::login(&r.t, who, &format!("pw-{who}")).await;
        assert_eq!(r.as_(&cookie, "GET", THIN, None).await.0, 403, "{who}");
        assert_eq!(r.as_(&cookie, "POST", THIN, Some(json!({"entries": [901], "fields": ["summary"]}))).await.0, 403, "{who}");
    }
    assert_eq!(r.as_("", "GET", THIN, None).await.0, 401);
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_jobs", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "a refused request starts nothing");
}

#[tokio::test]
async fn the_job_makes_update_drafts_and_writes_nothing_even_with_auto_apply() {
    let r = rig("thin_job").await;
    r.db().execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    r.answer("ENTRY TO FILL: Mara Voss", json!({
        "summary": "Mara Voss sells bait on the quay.",
        "body": "She trades with the Iron Guild. [gmonly]made up[/gmonly]",
        "tags": ["harbour"],
        "relations": [{"to": "Iron Guild", "type": "sells to"}, {"to": "Black Hand", "type": "spies for"}, {"to": "Nobody At All", "type": "knows"}],
        "visible_to_players": false, "name": "Someone else"
    }));
    r.answer("ENTRY TO FILL: Iron Guild", json!({"relations": []}));
    let before = r.snapshot();
    let jid = r.fill(&[901, 902], &["summary", "body", "tags", "links", "unnamed"]).await;
    let (status, res, err) = r.wait(jid).await;
    assert_eq!(status, "completed", "{err} {res}");
    assert_eq!((res["done"].as_i64(), res["total"].as_i64()), (Some(2), Some(2)), "{res}");
    assert_eq!(res["items"][1]["state"], "skipped", "{res}");
    assert_eq!(r.snapshot(), before, "nothing is applied, auto-apply or not");

    let changes = r.changes();
    assert_eq!(changes.len(), 1, "{changes:?}");
    let (cid, action, state, payload, checks) = changes[0].clone();
    assert_eq!((action.as_str(), state.as_str()), ("update", "draft"));
    assert_eq!(payload["summary"], "Mara Voss sells bait on the quay.");
    assert_eq!(payload["body"], "Mara sells bait. [gmonly]She poisoned the reeve.[/gmonly]\n\nShe trades with the Iron Guild.", "the old text stays, the new follows it");
    assert_eq!(payload["tags"], json!(["harbour"]));
    assert_eq!(payload["relations"].as_array().unwrap().len(), 1, "{payload}");
    assert!(payload.get("visible_to_players").is_none() && payload.get("name").is_none(), "{payload}");
    let warnings = checks["warnings"].to_string();
    assert!(warnings.contains("Filled by AI") && warnings.contains("Black Hand") && warnings.contains("Nobody At All"), "{warnings}");
    assert_eq!(checks["fill"]["job"], jid, "{checks}");

    // what the model read holds nothing players cannot see
    let prompts = r.prompts();
    assert!(!prompts.is_empty());
    for p in &prompts {
        assert!(!p.contains("poisoned") && !p.contains("Black Hand") && !p.contains("pays Mara"), "{p}");
    }
    // the list says a draft waits
    let (_, v) = r.call("GET", THIN, None).await;
    assert!(v["entries"].as_array().unwrap().iter().any(|e| e["id"] == 901 && e["waiting"] == cid), "{v}");

    // applying it is the GM's step: the old text and visibility stay
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(r.text(901, "body").starts_with("Mara sells bait. [gmonly]She poisoned the reeve.[/gmonly]"));
    assert_eq!(r.text(901, "visible_to_players"), "1");
    assert_eq!(r.text(901, "name"), "Mara Voss");
}

#[tokio::test]
async fn the_name_fix_rewrites_only_a_summary_that_does_not_name_its_entry() {
    let r = rig("thin_unnamed").await;
    r.answer("ENTRY TO FILL: Вера Холт", json!({"summary": "Вера Холт служит в порту.", "body": "Лишнее.", "tags": ["x"]}));
    r.answer("ENTRY TO FILL: Black Hand", json!({"summary": "Still a hidden cell."}));
    let jid = r.fill(&[904, 903, 902], &["unnamed"]).await;
    let (status, res, err) = r.wait(jid).await;
    assert_eq!(status, "completed", "{err} {res}");
    let changes = r.changes();
    assert_eq!(changes.len(), 1, "{res}");
    assert_eq!(changes[0].3, json!({"summary": "Вера Холт служит в порту."}), "only the summary");
    assert_eq!(res["items"][1]["state"], "skipped", "an answer that still does not name it is not staged: {res}");
    assert_eq!(res["items"][2]["state"], "skipped", "nothing ticked is missing: {res}");
    // the entry is Russian and no language was chosen: the request asks for Russian
    assert!(r.prompts().iter().any(|p| p.contains("ENTRY TO FILL: Вера Холт") && p.contains("Пиши по-русски")), "{:?}", r.prompts());
}

#[tokio::test]
async fn cancel_continue_and_a_restart() {
    let r = rig("thin_cancel").await;
    for (name, text) in [("Mara Voss", "Mara Voss sells bait."), ("Вера Холт", "Вера Холт служит в порту."), ("Iron Guild", "x")] {
        r.answer(&format!("ENTRY TO FILL: {name}"), json!({"summary": text, "body": "More."}));
    }
    r.s.delay_ms.store(3_000, Ordering::SeqCst);
    let jid = r.fill(&[901, 904], &["summary", "body"]).await;
    let (st, v) = r.call("POST", THIN, Some(json!({"entries": [901], "fields": ["summary"]}))).await;
    assert_eq!(st, 409, "one at a time: {v}");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), Some(json!({}))).await;
    assert_eq!(st, 409, "a running job is not continued");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200);
    assert_eq!(r.job(jid).0, "cancelled");
    tokio::time::sleep(Duration::from_millis(3_500)).await;
    assert!(r.changes().is_empty(), "the answer of a cancelled job is dropped");

    r.s.delay_ms.store(0, Ordering::SeqCst);
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, err) = r.wait(jid).await;
    assert_eq!(status, "completed", "{err} {res}");
    assert_eq!(r.changes().len(), 2, "{res}");
    assert_eq!(r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), Some(json!({}))).await.0, 409, "all done");

    // a server restart marks a running job interrupted
    r.db().execute("UPDATE ai_project_jobs SET status='running' WHERE id=?1", [jid]).unwrap();
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    assert_eq!(r.job(jid).0, "interrupted");
}

#[tokio::test]
async fn a_failing_model_stops_the_job_and_continue_asks_again() {
    let r = rig("thin_broken").await;
    r.s.broken.store(true, Ordering::SeqCst);
    let jid = r.fill(&[901, 902, 903, 904], &["body", "links"]).await;
    let (status, res, err) = r.wait(jid).await;
    assert_eq!(status, "error", "{err} {res}");
    assert!(err.contains("3 entries in a row"), "{err}");
    assert_eq!(res["items"].as_array().unwrap().iter().filter(|i| i["state"] == "error").count(), 3, "{res}");
    assert!(r.changes().is_empty());
    r.s.broken.store(false, Ordering::SeqCst);
    r.answer("ENTRY TO FILL:", json!({"body": "More."}));
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, err) = r.wait(jid).await;
    assert_eq!(status, "completed", "{err} {res}");
    assert!(res["items"].as_array().unwrap().iter().all(|i| i["state"] != "error" && i["state"] != "pending"), "{res}");
}

// ── "Also make a draft for …" ───────────────────────────────────────────────────────────────────────────────────

const D: &str = "/api/ai/projects/11/entity-drafts";

impl Rig {
    async fn draft(&self, did: i64) -> Value {
        let (st, v) = self.call("GET", &format!("{D}/{did}"), None).await;
        assert_eq!(st, 200, "{v}");
        v["draft"].clone()
    }
    /// Write the draft with the model and wait
    async fn write(&self, did: i64) -> Value {
        let (st, v) = self.call("POST", &format!("{D}/{did}/run"), Some(json!({"step": "write"}))).await;
        assert_eq!(st, 202, "{v}");
        let t0 = Instant::now();
        loop {
            let d = self.draft(did).await;
            if d["run"]["state"] != "running" {
                return d;
            }
            assert!(t0.elapsed() < Duration::from_secs(90), "{d}");
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }
    fn script_writing(&self) {
        // the extraction request carries the written text; the writing request does not
        self.answer("give their facts as JSON", json!(r#"{"entities":[{"name":"Odo","kind":"character","relations":[{"to":"Iron Guild","type":"pays"},{"to":"Saltmarsh Ferry","type":"runs"}]}]}"#));
        self.answer("", json!("# Odo\nSummary: Odo runs the ferry.\n\nHe pays the Iron Guild and runs the Saltmarsh Ferry."));
    }
    fn relations(&self, source: &str) -> Vec<(String, String)> {
        let db = self.db();
        let mut st = db.prepare("SELECT t.name, r.relation FROM entity_relations r JOIN entities s ON s.id=r.source_id JOIN entities t ON t.id=r.target_id WHERE s.name=?1 ORDER BY t.name").unwrap();
        st.query_map([source], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
    }
}

#[tokio::test]
async fn an_unknown_name_gets_a_draft_of_its_own_and_is_linked_when_both_exist() {
    let r = rig("thin_also").await;
    r.script_writing();
    let (st, v) = r.call("POST", D, Some(json!({"idea": "a ferryman"}))).await;
    assert_eq!(st, 200, "{v}");
    let did = v["draft"]["id"].as_i64().unwrap();
    let d = r.write(did).await;
    assert_eq!(d["ideas"]["also"], json!([{"i": 0, "name": "Saltmarsh Ferry", "type": "runs", "drafted": false}]), "{d}");
    assert!(r.changes().is_empty(), "offered, not made");

    let (st, v) = r.call("POST", &format!("{D}/{did}/idea"), Some(json!({"action": "also", "index": 0}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["draft"]["ideas"]["also"][0]["drafted"], true, "{v}");
    // twice makes one
    r.call("POST", &format!("{D}/{did}/idea"), Some(json!({"action": "also", "index": 0}))).await;
    let changes = r.changes();
    assert_eq!(changes.len(), 1, "{changes:?}");
    assert_eq!((changes[0].1.as_str(), changes[0].2.as_str(), changes[0].3["name"].as_str()), ("create", "draft", Some("Saltmarsh Ferry")));
    assert!(changes[0].3.get("visible_to_players").is_none());

    let fields = r.draft(did).await["fields"].clone();
    let revs: serde_json::Map<String, Value> = fields.as_object().unwrap().iter().map(|(k, v)| (k.clone(), v["rev"].clone())).collect();
    let (st, v) = r.call("POST", &format!("{D}/{did}/create"), Some(json!({"revs": revs}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.relations("Odo"), [("Iron Guild".to_string(), "pays".to_string())]);
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{}/apply", changes[0].0), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.relations("Odo"), [("Iron Guild".to_string(), "pays".to_string()), ("Saltmarsh Ferry".to_string(), "runs".to_string())]);

    // dismissed is gone
    let (_, v) = r.call("POST", D, Some(json!({"idea": "another"}))).await;
    let other = v["draft"]["id"].as_i64().unwrap();
    r.db().execute("UPDATE ai_entity_drafts SET ideas_json=?1 WHERE id=?2", rusqlite::params![json!({"also": [{"name": "Grey Dock", "type": ""}]}).to_string(), other]).unwrap();
    let (st, v) = r.call("POST", &format!("{D}/{other}/idea"), Some(json!({"action": "dismiss", "to": "also", "index": 0}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["draft"]["ideas"]["also"], json!([]), "{v}");
    assert_eq!(r.call("POST", &format!("{D}/{other}/idea"), Some(json!({"action": "also", "index": 0}))).await.0, 404);
}

#[tokio::test]
async fn editing_an_entry_also_drafts_the_connection() {
    let r = rig("thin_also_edit").await;
    let (st, v) = r.call("POST", &format!("{D}/edit"), Some(json!({"entity_id": 902}))).await;
    assert_eq!(st, 200, "{v}");
    let did = v["draft"]["id"].as_i64().unwrap();
    r.db().execute("UPDATE ai_entity_drafts SET ideas_json=?1 WHERE id=?2", rusqlite::params![json!({"also": [{"name": "Grey Dock", "type": "owns"}]}).to_string(), did]).unwrap();
    let before = r.snapshot();
    let (st, v) = r.call("POST", &format!("{D}/{did}/idea"), Some(json!({"action": "also", "index": 0}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.snapshot(), before, "drafts only");
    let changes = r.changes();
    assert_eq!(changes.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["create", "update"], "{changes:?}");
    // applied in either order, the connection is made
    for c in [changes[1].0, changes[0].0] {
        let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{c}/apply"), Some(json!({}))).await;
        assert_eq!(st, 200, "{v}");
    }
    assert_eq!(r.relations("Iron Guild"), [("Grey Dock".to_string(), "owns".to_string())]);
}
