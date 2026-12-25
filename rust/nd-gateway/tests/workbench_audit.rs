//! SM-19, LM-15: the deep audit reads pieces sized for the model, compares what different pieces say, asks a second time about every serious finding,
//! and offers a full run beside the quick one. Studio is a mock that answers by what it is asked.
mod common;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CLAIM_A: &str = "Duke Voss rules the Iron Guild from the capital";
const CLAIM_B: &str = "Since the siege the Iron Guild is led by Marshal Odo";

#[derive(Clone, Default)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    /// the answer to "is this a real contradiction?"
    confirm: Arc<Mutex<String>>,
    /// when set, the answer to every reading of a piece and to the comparison
    scan: Arc<Mutex<Option<String>>>,
    /// refuse any request that carries a schema, as a server without a grammar engine might
    no_schema: Arc<Mutex<bool>>,
}

fn finding(severity: &str, title: &str, a: &str, b: &str) -> Value {
    json!({"severity": severity, "kind": "faction", "title": title, "detail": "Two pages disagree", "quote_a": a, "quote_b": b, "refs": []})
}

fn answer(s: &Studio, body: &Value) -> String {
    let system = body["messages"][0]["content"].as_str().unwrap_or("");
    let user = body["messages"].as_array().and_then(|a| a.last()).and_then(|m| m["content"].as_str()).unwrap_or("");
    if system.contains("You check one reported contradiction") {
        s.confirm.lock().unwrap().clone()
    } else if let Some(reply) = s.scan.lock().unwrap().clone() {
        reply
    } else if system.contains("read in separate pieces") {
        json!({"findings": [finding("high", "Who leads the Iron Guild", CLAIM_A, CLAIM_B)]}).to_string()
    } else if user.contains(CLAIM_A) {
        json!({"findings": [finding("medium", "Invented", "No such sentence anywhere in the world", "")]}).to_string()
    } else {
        json!({"findings": []}).to_string()
    }
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

async fn rig(name: &str) -> Rig {
    let s = Studio { confirm: Arc::new(Mutex::new("{\"contradiction\": true}".into())), ..Default::default() };
    let router = {
        let s = s.clone();
        axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
            let s = s.clone();
            async move {
                let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
                if !req.uri().path().ends_with("/chat/completions") {
                    return reply(404, json!({}));
                }
                let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
                s.seen.lock().unwrap().push(body.clone());
                if *s.no_schema.lock().unwrap() && body.get("response_format").is_some() {
                    return reply(400, json!({"error": {"message": "unknown field"}}));
                }
                reply(200, json!({"choices": [{"message": {"content": answer(&s, &body)}}]}))
            }
        }))
    };
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn add(&self, id: i64, name: &str, body: &str) {
        self.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, '', ?3, 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, name, body]).unwrap();
    }
    /// The two claims sit in different pieces of a Small model: each page is about 900 characters, a piece 2,500, and pages go by name
    fn contradiction(&self) {
        let filler = "The tide is slow and the ferries are late. ".repeat(25);
        self.add(901, "Aldo Voss", &format!("{CLAIM_A}. {filler}"));
        self.add(902, "Iron Guild", &format!("A guild of smiths. {filler}"));
        for (id, name) in [(903, "Brine"), (904, "Cask")] {
            self.add(id, name, &filler);
        }
        self.add(905, "Zed the Chronicler", &format!("{CLAIM_B}. {filler}"));
    }
    async fn audit(&self, input: Value) -> (Value, Vec<Value>) {
        let (s, b) = self.call("POST", "/api/ai/projects/11/audit/deep", &self.t.gm, Some(input)).await;
        assert_eq!(s, 200, "{b}");
        let jid = b["job_id"].as_i64().unwrap();
        for _ in 0..400 {
            let (status, result): (String, String) = self.db().query_row("SELECT status, result_json FROM ai_project_jobs WHERE id=?1", [jid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            if status != "running" {
                assert_eq!(status, "completed", "{result}");
                let result: Value = serde_json::from_str(&result).unwrap();
                let body: String = self.db().query_row("SELECT body FROM ai_project_artifacts WHERE id=?1", [result["artifact_id"].as_i64().unwrap()], |r| r.get(0)).unwrap();
                let found: Vec<Value> = serde_json::from_str(&body).unwrap();
                return (result, found.into_iter().filter(|f| f["source"] == "model").collect());
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the audit never finished");
    }
    fn requests(&self) -> Vec<String> {
        self.s.seen.lock().unwrap().iter().map(|v| v["messages"].to_string()).collect()
    }
}

#[tokio::test]
async fn a_contradiction_between_two_pieces_is_found_and_confirmed() {
    let r = rig("audit_cross").await;
    r.contradiction();
    let (result, found) = r.audit(json!({"light": "on"})).await;
    let reqs = r.requests();
    let pieces: Vec<&String> = reqs.iter().filter(|q| q.contains("given a piece of the world")).collect();
    assert!(pieces.len() >= 2 && !pieces.iter().any(|p| p.contains(CLAIM_A) && p.contains(CLAIM_B)), "the two claims are in different pieces: {pieces:?}");
    assert_eq!((result["compared"].as_bool(), result["pieces_scanned"].as_u64()), (Some(true), Some(pieces.len() as u64)), "{result}");
    let across = reqs.iter().find(|q| q.contains("read in separate pieces")).expect("the comparison");
    assert!(across.contains("About Iron Guild") && across.contains(CLAIM_A) && across.contains(CLAIM_B), "{across}");
    assert_eq!(found.len(), 1, "the invented quote is dropped, the contradiction stays: {found:?}");
    assert_eq!((found[0]["across_pieces"].as_bool(), found[0]["confirmed"].as_bool(), found[0]["severity"].as_str()), (Some(true), Some(true), Some("high")));
    assert_eq!(reqs.iter().filter(|q| q.contains("Is this a real contradiction?")).count(), 1);
}

#[tokio::test]
async fn a_serious_finding_that_does_not_hold_up_is_dropped_or_lowered() {
    let r = rig("audit_no").await;
    r.contradiction();
    *r.s.confirm.lock().unwrap() = "{\"contradiction\": false}".into();
    let (result, found) = r.audit(json!({"light": "on"})).await;
    assert!(found.is_empty(), "{found:?}");
    assert_eq!(result["rejected_findings"], 1, "{result}");

    *r.s.confirm.lock().unwrap() = "I cannot tell".into();
    let (result, found) = r.audit(json!({"light": "on"})).await;
    assert_eq!((found[0]["severity"].as_str(), found[0]["confirmed"].as_bool()), (Some("medium"), Some(false)), "{found:?}");
    assert_eq!(result["unconfirmed_findings"], 1);
}

#[tokio::test]
async fn a_server_that_refuses_the_schema_is_asked_without_it() {
    let r = rig("audit_noschema").await;
    r.contradiction();
    *r.s.no_schema.lock().unwrap() = true;
    let (result, found) = r.audit(json!({"light": "on"})).await;
    assert_eq!(found.len(), 1, "{result} {found:?}");
    assert_eq!(result["model_note"], "");
}

#[tokio::test]
async fn quick_reads_twelve_pieces_full_reads_them_all_and_the_estimate_says_so_first() {
    let r = rig("audit_full").await;
    for i in 0..30 {
        r.add(900 + i, &format!("Keeper {i:02}"), &"The lamps are trimmed every night. ".repeat(40));
    }
    let (s, est) = r.call("POST", "/api/ai/projects/11/audit/deep/estimate", &r.t.gm, Some(json!({"light": "on"}))).await;
    assert_eq!(s, 200, "{est}");
    let all = est["pieces_in_world"].as_u64().unwrap();
    assert!(all > 12, "{est}");
    assert_eq!((est["quick"]["pieces"].as_u64(), est["full"]["pieces"].as_u64()), (Some(12), Some(all)), "{est}");
    assert!(est["full"]["requests"].as_u64() > est["quick"]["requests"].as_u64() && est["full"]["minutes"].as_f64() > est["quick"]["minutes"].as_f64(), "{est}");
    assert!(r.requests().is_empty(), "an estimate asks the model nothing");

    let (quick, _) = r.audit(json!({"light": "on"})).await;
    assert_eq!((quick["mode"].as_str(), quick["pieces_scanned"].as_u64(), quick["truncated"].as_bool()), (Some("quick"), Some(12), Some(true)), "{quick}");
    let (full, _) = r.audit(json!({"light": "on", "mode": "full"})).await;
    assert_eq!((full["mode"].as_str(), full["pieces_scanned"].as_u64(), full["truncated"].as_bool()), (Some("full"), Some(all), Some(false)), "{full}");

    // the audit reads GM-only text: nothing of it is for players
    common::add_user(&r.t, 7, "p@example.test", "player");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    for (method, path) in [("POST", "/api/ai/projects/11/audit/deep/estimate"), ("POST", "/api/ai/projects/11/audit/deep"), ("GET", "/api/ai/projects/11/artifacts"), ("GET", "/api/ai/projects/11/jobs")] {
        let (s, b) = r.call(method, path, &player, (method == "POST").then(|| json!({}))).await;
        assert!(s == 401 || s == 403, "{method} {path}: {s} {b}");
    }
}

#[tokio::test]
async fn a_serious_finding_with_one_quote_is_lowered_without_a_second_question() {
    let r = rig("audit_one_quote").await;
    r.contradiction();
    *r.s.scan.lock().unwrap() = Some(json!({"findings": [finding("high", "One statement", CLAIM_A, "")]}).to_string());
    *r.s.confirm.lock().unwrap() = "{\"contradiction\": false}".into();
    let (result, found) = r.audit(json!({"light": "on"})).await;
    assert_eq!(found.len(), 1, "{result} {found:?}");
    assert_eq!((found[0]["severity"].as_str(), found[0]["confirmed"].as_bool()), (Some("medium"), Some(false)), "{found:?}");
    assert_eq!((result["unconfirmed_findings"].as_u64(), result["rejected_findings"].as_u64()), (Some(1), Some(0)), "{result}");
    assert!(!r.requests().iter().any(|q| q.contains("Is this a real contradiction?")));
}

#[tokio::test]
async fn replies_that_cannot_be_read_are_not_counted_as_reading() {
    let r = rig("audit_unread").await;
    r.contradiction();
    for reply in ["", "I looked and it all seems fine.", "{\"reasoning\": \"cut"] {
        *r.s.scan.lock().unwrap() = Some(reply.into());
        let (result, _) = r.audit(json!({"light": "on"})).await;
        let unread = result["unread_pieces"].as_u64().unwrap();
        assert!(unread >= 2 && result["pieces_scanned"] == 0 && result["compared"] == false, "{reply:?}: {result}");
        assert!(result["model_note"].as_str().unwrap().contains("could not be read"), "{result}");
    }
    *r.s.scan.lock().unwrap() = Some("{\"findings\": []}".into());
    let (result, _) = r.audit(json!({"light": "on"})).await;
    assert_eq!((result["unread_pieces"].as_u64(), result["compared"].as_bool(), result["model_note"].as_str()), (Some(0), Some(true), Some("")), "{result}");
}
