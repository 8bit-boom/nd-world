//! WB-42: a long entity text written section by section as a background job (`POST …/long-text`). Studio is a scripted mock.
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
    /// the list asked for after each section (SM-21), and the last check (LM-16): answered apart from the queue
    notes: Arc<Mutex<Vec<String>>>,
    check: Arc<Mutex<String>>,
    /// a server that answers 400 to a schema on the two follow-up requests
    no_schema: Arc<Mutex<bool>>,
}

fn studio(answers: Vec<String>) -> (Studio, axum::Router) {
    let s = Studio { seen: Default::default(), answers: Arc::new(Mutex::new(answers.into_iter().collect())), delay_ms: Default::default(), notes: Default::default(), check: Arc::new(Mutex::new("{\"issues\": []}".into())), no_schema: Default::default() };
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
                let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
                let follow_up = system.contains("You note what one section") || system.contains("You proofread a long wiki text");
                if follow_up && *s.no_schema.lock().unwrap() && !v["response_format"].is_null() {
                    s.seen.lock().unwrap().push(v);
                    return reply(400, json!({"error": {"message": "response_format is not supported"}}));
                }
                let answer = if system.contains("You note what one section") {
                    let mut notes = s.notes.lock().unwrap();
                    if notes.is_empty() { json!({"facts": ["The barracks hold forty."], "names": ["Sergeant Orrin Vale"]}).to_string() } else { notes.remove(0) }
                } else if system.contains("You proofread a long wiki text") {
                    s.check.lock().unwrap().clone()
                } else {
                    s.answers.lock().unwrap().pop_front().unwrap_or_default()
                };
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


const OUTLINE: &str = "{\"items\": [\"Overview\", \"Structure\", \"Hooks\"]}";

fn section(k: usize) -> String {
    format!("## Section {k}\nThe text of section {k} begins with a long first paragraph that goes on and on and on and on and on and on and on and on and on and on and on and on and on, well past the summary cut, so MARKER{k}-TAIL is never in a summary.\n\nA second paragraph.")
}

/// The outline and section requests, without the lists and the check
fn all_requests(r: &Rig) -> Vec<String> {
    r.s.seen.lock().unwrap().iter().map(|v| v["messages"].to_string()).filter(|m| !m.contains("You note what one section") && !m.contains("You proofread")).collect()
}

#[tokio::test]
async fn a_long_text_is_outlined_then_written_section_by_section_into_one_draft() {
    let r = rig("long_three", vec![OUTLINE.to_string(), section(1), section(2), section(3), section(4), section(5)]).await;
    // a Large model: three sections of 600 words
    let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "the Barracks of Lattis, its garrison and secrets", "words": 1800, "kind": "location", "creativity": "lore", "language": "en", "light": "off"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["estimate"]["sections"], 3, "1800 words at 600 a section: {v}");
    assert!(v["estimate"]["tokens"].as_i64().unwrap() > 2000);
    let jid = v["job_id"].as_i64().unwrap();
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    assert_eq!((res["done"].as_i64(), res["total"].as_i64()), (Some(3), Some(3)), "{res}");
    assert_eq!(res["outline"], json!(["Overview", "Structure", "Hooks"]));
    // one draft, GM-only, with every section in order, marked as this job's
    let d = r.drafts();
    assert_eq!(d.len(), 1, "{d:?}");
    let body = d[0].1["body"].as_str().unwrap();
    let (a, b, c) = (body.find("## Section 1").unwrap(), body.find("## Section 2").unwrap(), body.find("## Section 3").unwrap());
    assert!(a < b && b < c, "{body}");
    assert_eq!(d[0].2["long"], json!(jid));
    assert!(d[0].1.get("visible_to_players").is_none());
    assert_eq!(d[0].2["length"]["target"], 1800, "{}", d[0].2);
    assert!(["short", "long", "ok"].contains(&d[0].2["length"]["state"].as_str().unwrap()), "the length check is recorded: {}", d[0].2);
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Long text'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0, "nothing was applied");
    // 1 outline + 3 sections; (LM-16) a Large model is shown the earlier sections, as the messages they were
    let reqs = all_requests(&r);
    assert_eq!(reqs.len(), 4, "{}", reqs.len());
    assert!(reqs[1].contains("Write section 1 of 3") && reqs[1].contains("page header"));
    assert!(reqs[3].contains("Write section 3 of 3") && reqs[3].contains("1. Overview") && reqs[3].contains("WHAT THE EARLIER SECTIONS SAID"), "{}", reqs[3]);
    let sent: Vec<Value> = r.s.seen.lock().unwrap().iter().filter(|v| v["messages"][0]["content"].as_str().is_some_and(|c| c.starts_with("You write ONE SECTION"))).map(|v| v["messages"].clone()).collect();
    assert!(!sent[1].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().contains("page header"));
    assert_eq!(sent.iter().map(|m| m.as_array().unwrap().len()).collect::<Vec<_>>(), [2, 4, 6], "system, then a message pair more each time");
    assert_eq!(sent[2].as_array().unwrap()[..4], sent[1].as_array().unwrap()[..], "section 3's request starts with section 2's messages");
    assert!(reqs[3].contains("MARKER1-TAIL") && reqs[3].contains("Sergeant Orrin Vale") && reqs[3].contains("The barracks hold forty."), "{}", reqs[3]);
    assert_eq!(res["check"], json!({"issues": [], "note": ""}), "{res}");
    assert_eq!(d[0].2["long_check"]["issues"], json!([]));
    assert!(reqs[1].contains("stick to the lore") || reqs[1].contains("Stick to the lore") || reqs[1].to_lowercase().contains("how much to add: stick"), "creativity reaches each section");
    assert!(reqs[1].contains("## How it works") || reqs[1].contains("## Overview"), "the layout of the kind is shown");
}

#[tokio::test]
async fn a_small_model_gets_shorter_sections_and_the_lists_of_the_earlier_ones() {
    let outline = "{\"items\": [\"Overview\", \"Structure\", \"Hooks\", \"Allies\", \"Secrets\"]}";
    let r = rig("long_small", vec![outline.to_string(), section(1), section(2), section(3), section(4), section(5)]).await;
    *r.s.notes.lock().unwrap() = vec![json!({"facts": ["The gate is oak."], "names": ["Quartermaster Ysolde"]}).to_string(), "no list at all".into(), "still none".into(), "none".into()];
    let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "the Barracks", "words": 1800, "language": "en", "light": "on"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["estimate"]["sections"].as_i64(), v["estimate"]["section_words"].as_i64()), (Some(5), Some(400)), "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    let reqs = all_requests(&r);
    assert_eq!(reqs.len(), 6, "{}", reqs.len());
    // one message each, never the earlier text; a name from section 1 is still there in section 3, and a section without a list is told by its opening
    assert!(r.s.seen.lock().unwrap().iter().skip(1).all(|v| v["messages"].as_array().unwrap().len() == 2));
    assert!(reqs[3].contains("Quartermaster Ysolde") && reqs[3].contains("The gate is oak.") && reqs[3].contains("- Structure: The text of section 2"), "{}", reqs[3]);
    assert!(!reqs[3].contains("MARKER1-TAIL") && !reqs[3].contains("## Section 1") && reqs[3].contains("MARKER2-TAIL"), "only the last lines written: {}", reqs[3]);
    assert!(res["check"].is_null(), "a Small model checks nothing");
}

#[tokio::test]
async fn the_last_check_only_reports_and_only_what_is_in_the_text() {
    let r = rig("long_check", vec![OUTLINE.to_string(), section(1), section(2), section(3)]).await;
    *r.s.check.lock().unwrap() = json!({"issues": [{"kind": "repeated", "detail": "Sections 1 and 2 tell the same watch", "quote": "The text of section 2 begins"}, {"kind": "name", "detail": "Invented", "quote": "Captain Nobody"}]}).to_string();
    let (_, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "the Barracks", "words": 1800, "light": "off"}))).await;
    let jid = v["job_id"].as_i64().unwrap();
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    let issues = res["check"]["issues"].as_array().unwrap();
    assert_eq!((issues.len(), issues[0]["kind"].as_str()), (1, Some("repeated")), "{res}");
    let d = r.drafts();
    assert_eq!(d[0].2["long_check"]["issues"], res["check"]["issues"]);
    assert!(d[0].1["body"].as_str().unwrap().contains("The text of section 2 begins"), "the text is not changed");
}

#[tokio::test]
async fn cancel_stops_between_sections_and_continue_writes_only_the_missing_ones() {
    let r = rig("long_cancel", vec![OUTLINE.to_string(), section(1), section(2), section(3)]).await;
    *r.s.delay_ms.lock().unwrap() = 400;
    let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "the Barracks", "words": 1800}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    let t0 = Instant::now();
    while r.drafts().is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(20), "no first section");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), None, Some(json!({}))).await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(1400)).await;
    assert_eq!(r.job(jid).0, "cancelled");
    let after = r.drafts()[0].1["body"].as_str().unwrap().to_string();
    assert!(after.contains("Section 1") && !after.contains("Section 3"), "{after}");
    let before = all_requests(&r).len();
    assert!(before <= 3, "no request after the cancel: {before}");
    // Continue: the outline and the written sections stay; only the rest is requested
    *r.s.delay_ms.lock().unwrap() = 0;
    r.s.answers.lock().unwrap().clear();
    r.s.answers.lock().unwrap().extend([section(2), section(3)]);
    let written: usize = r.job(jid).1["done"].as_u64().unwrap() as usize;
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/restart"), None, Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    let made = all_requests(&r).len() - before;
    assert_eq!(made, 3 - written, "only the missing sections: {made} after {written} written");
    let d = r.drafts();
    assert_eq!(d.len(), 1, "still one draft");
    assert!(d[0].1["body"].as_str().unwrap().contains("Section 3"));
}

#[tokio::test]
async fn a_restart_marks_it_interrupted_and_continue_resumes() {
    let r = rig("long_restart", vec![section(2), section(3)]).await;
    let saved = json!({"request": "the Barracks", "words": 1800, "kind": "location", "creativity": "gaps", "russian": false, "lang": "", "name": "", "outline": ["Overview", "Structure", "Hooks"],
        "parts": [section(1), "", ""], "states": ["done", "pending", "pending"], "errors": ["", "", ""], "change_id": 0});
    r.db().execute("INSERT INTO ai_project_jobs (id, world_id, project_id, playbook, status, result_json) VALUES (88, 1, 11, 'long_text', 'running', ?1)", [saved.to_string()]).unwrap();
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let (st, _, err) = r.job(88);
    assert_eq!(st, "interrupted");
    assert!(err.contains("Continue"), "{err}");
    let (code, v) = r.call("POST", "/api/ai/projects/11/jobs/88/restart", None, Some(json!({}))).await;
    assert_eq!(code, 200, "{v}");
    let (status, res, e) = r.wait_status(88, &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{e} {res}");
    assert_eq!(all_requests(&r).len(), 2, "no outline again, section 1 not rewritten");
    let body = r.drafts()[0].1["body"].as_str().unwrap().to_string();
    assert!(body.starts_with("## Section 1") && body.contains("## Section 3"), "{body}");
}

#[tokio::test]
async fn three_failures_in_a_row_stop_it_and_a_short_outline_is_filled_from_the_layout() {
    let r = rig("long_fail", vec!["{\"items\": [\"Only one\"]}".to_string()]).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "a faction", "words": 3000, "kind": "faction"}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["job_id"].as_i64().unwrap();
    let (status, res, err) = r.wait_status(jid, &["completed", "failed", "error"]).await;
    assert_eq!(status, "error", "{res}");
    assert!(err.contains("in a row"), "{err}");
    assert_eq!(res["outline"].as_array().unwrap().len(), 5, "3000 words = 5 sections: {res}");
    assert_eq!(res["outline"][0], "Only one");
    assert_eq!(res["outline"][1], "Situation", "the layout's headings fill the rest");
    assert!(r.drafts().is_empty());
}

#[tokio::test]
async fn bad_input_a_second_job_and_outsiders_are_refused() {
    let r = rig("long_refuse", vec![OUTLINE.to_string()]).await;
    for (body, what) in [(json!({"request": " ", "words": 1000}), "no request"), (json!({"request": "x", "words": 100}), "too short for a job"), (json!({"request": "x", "words": 10001}), "too long"), (json!({"request": "x"}), "no words")] {
        let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(body)).await;
        assert_eq!(st, 400, "{what}: {v}");
    }
    *r.s.delay_ms.lock().unwrap() = 700;
    let (st, _) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "x", "words": 1000}))).await;
    assert_eq!(st, 200);
    let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "y", "words": 1000}))).await;
    assert_eq!(st, 409, "{v}");
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    assert_eq!(r.call("POST", "/api/ai/projects/11/long-text", Some(&cookie), Some(json!({"request": "x", "words": 1000}))).await.0, 403);
    common::add_user(&r.t, 8, "helper@example.test", "assistant");
    let cookie = common::login(&r.t, "helper@example.test", "pw-helper@example.test").await;
    assert_eq!(r.call("POST", "/api/ai/projects/11/long-text", Some(&cookie), Some(json!({"request": "x", "words": 1000}))).await.0, 403, "the GM assistant cannot start it");
    assert_eq!(r.call("POST", "/api/ai/projects/11/long-text", Some(""), Some(json!({"request": "x", "words": 1000}))).await.0, 401);
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (21, 2, 'Elsewhere', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).ok();
    assert_eq!(r.call("POST", "/api/ai/projects/21/long-text", None, Some(json!({"request": "x", "words": 1000}))).await.0, 404);
}

/// The lists and the last check ask for a schema; a server that refuses the field is asked once more without it
#[tokio::test]
async fn a_server_that_refuses_the_schema_is_asked_again_without_it() {
    let r = rig("long_no_schema", vec![OUTLINE.to_string(), section(1), section(2), section(3)]).await;
    *r.s.no_schema.lock().unwrap() = true;
    *r.s.check.lock().unwrap() = json!({"issues": [{"kind": "repeated", "detail": "the same scene", "quote": "MARKER1-TAIL"}]}).to_string();
    let (st, v) = r.call("POST", "/api/ai/projects/11/long-text", None, Some(json!({"request": "the Barracks of Lattis", "words": 1800, "kind": "location", "language": "en", "light": "off"}))).await;
    assert_eq!(st, 200, "{v}");
    let (status, res, err) = r.wait_status(v["job_id"].as_i64().unwrap(), &["completed", "failed", "error"]).await;
    assert_eq!(status, "completed", "{err} {res}");
    // both follow-ups were read although the schema was refused
    assert!(res["memory"].to_string().contains("Sergeant Orrin Vale"), "{res}");
    assert_eq!(res["check"]["issues"][0]["quote"], "MARKER1-TAIL", "{res}");
    let seen = r.s.seen.lock().unwrap();
    for who in ["You note what one section", "You proofread a long wiki text"] {
        let asked: Vec<bool> = seen.iter().filter(|v| v["messages"][0]["content"].as_str().is_some_and(|c| c.contains(who))).map(|v| !v["response_format"].is_null()).collect();
        assert!(asked.first() == Some(&true) && asked.get(1) == Some(&false), "{who}: {asked:?}");
    }
}
