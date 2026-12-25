//! (SM-17, SM-16, SM-22) Drafts from a small model: broken blocks are put right or repaired once, ✨ Create is made in two steps for Small and Compact
//! models, and outlines and name suggestions that are sentences are dropped. A mock Studio; no real model.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Seen = Arc<Mutex<Vec<Value>>>;
/// What the mock answers: the streamed answers and the other ones, each in order; the last of each is repeated
#[derive(Default)]
struct Script {
    streamed: VecDeque<String>,
    plain: VecDeque<String>,
    /// the server refuses `response_format`
    no_schema: bool,
    /// every streamed answer ends at the length limit
    cut: bool,
}

struct Rig {
    t: common::TestApp,
    seen: Seen,
    script: Arc<Mutex<Script>>,
}

fn next(list: &mut VecDeque<String>) -> String {
    if list.len() > 1 { list.pop_front().unwrap() } else { list.front().cloned().unwrap_or_else(|| "Fine.".into()) }
}

async fn rig(name: &str) -> Rig {
    // a cut answer is not continued: the tests look at what a cut answer leaves
    std::env::set_var("AI_CONTINUE_ROUNDS", "0");
    let seen: Seen = Default::default();
    let script: Arc<Mutex<Script>> = Default::default();
    let (s2, sc2) = (seen.clone(), script.clone());
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (seen, script) = (s2.clone(), sc2.clone());
        async move {
            let reply = |status: u16, kind: &str, body: Body| axum::response::Response::builder().status(status).header("content-type", kind).body(body).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(404, "application/json", Body::from("{}"));
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            seen.lock().unwrap().push(body.clone());
            let mut s = script.lock().unwrap();
            if s.no_schema && body.get("response_format").is_some() {
                return reply(400, "application/json", Body::from(json!({"error": {"message": "response_format is not supported by this server"}}).to_string()));
            }
            if body["stream"] != json!(true) {
                let text = next(&mut s.plain);
                return reply(200, "application/json", Body::from(json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}).to_string()));
            }
            let text = next(&mut s.streamed);
            let finish = if s.cut { "length" } else { "stop" };
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}, "finish_reason": finish}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            reply(200, "text/event-stream", Body::from_stream(stream))
        }
    }));
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    Rig { t, seen, script }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
    fn set(&self, streamed: &[&str], plain: &[&str]) {
        let mut s = self.script.lock().unwrap();
        s.streamed = streamed.iter().map(|t| t.to_string()).collect();
        s.plain = plain.iter().map(|t| t.to_string()).collect();
        self.seen.lock().unwrap().clear();
    }
    async fn wait(&self, tid: i64) -> Value {
        for _ in 0..600 {
            let v = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }
    /// One ✨ Create turn run to its end
    async fn create(&self, extra: Value) -> Value {
        let mut body = json!({"text": "Create a new smuggler with a secret.", "create": true, "create_kind": "character", "light": "on", "think": "off", "tier": "off", "window": 32768, "ask_mode": "never",
            "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        self.wait(tid).await
    }
    fn requests(&self) -> Vec<Value> {
        self.seen.lock().unwrap().clone()
    }
    /// The payloads of the staged entity drafts, oldest first
    fn drafts(&self) -> Vec<Value> {
        let db = rusqlite::Connection::open(&self.t.cfg.db_path).unwrap();
        let mut st = db.prepare("SELECT payload_json FROM ai_project_changes WHERE kind='entity' ORDER BY id").unwrap();
        let rows = st.query_map([], |r| r.get::<_, String>(0)).unwrap();
        rows.map(|r| serde_json::from_str(&r.unwrap()).unwrap()).collect()
    }
}

const PROSE: &str = "# Mara Voss\nSummary: A smuggler of the north quay.\n\nMara runs crates past the gate [S1]. She is quick.\n\nSecrets: She informs for the watch.";
const FOUND: &str = r#"{"entities":[{"name":"Mara Voss","kind":"character","summary":"x","tags":["harbour"],"relations":[{"to":"Iron Guild","type":"enemy"}],"secrets":"She informs for the watch."}]}"#;

/// What the players could ever see of a draft body
fn public(body: &str) -> &str {
    body.split("[gmonly]").next().unwrap()
}

#[tokio::test]
async fn a_small_model_writes_prose_and_the_draft_is_read_out_of_it() {
    let r = rig("blocks_two_step").await;
    r.set(&[PROSE], &[FOUND]);
    let v = r.create(json!({})).await;
    let text = v["text"].as_str().unwrap();
    assert!(text.starts_with("# Mara Voss") && text.contains("[[draft:") && text.contains("|Mara Voss|character|]]"), "{text}");
    let sent = r.requests();
    assert_eq!(sent.len(), 2, "one answer, one extraction");
    let prompt = common::prompt_of(&sent[0]);
    assert!(prompt.contains("plain Markdown") && !prompt.contains("```nd-draft"), "{prompt}");
    assert!(sent[1]["response_format"].is_object() && sent[1]["chat_template_kwargs"]["enable_thinking"] == json!(false), "{}", sent[1]);
    assert!(sent[1]["response_format"]["json_schema"]["schema"]["properties"]["entities"]["items"]["properties"].get("body").is_none(), "nothing is retyped");
    let d = &r.drafts()[0];
    let body = d["body"].as_str().unwrap();
    assert_eq!(public(body).trim(), "Mara runs crates past the gate. She is quick.");
    assert!(body.contains("[gmonly]\nShe informs for the watch.\n[/gmonly]"), "{body}");
    assert_eq!((d["name"].clone(), d["kind"].clone(), d["summary"].clone()), (json!("Mara Voss"), json!("character"), json!("A smuggler of the north quay.")));
    assert_eq!((d["tags"].clone(), d["relations"][0]["to"].clone()), (json!(["harbour"]), json!("Iron Guild")));
}

#[tokio::test]
async fn an_extraction_that_fails_still_leaves_a_draft() {
    let r = rig("blocks_junk").await;
    r.set(&[PROSE], &["Sorry, I cannot."]);
    let v = r.create(json!({})).await;
    assert!(v["text"].as_str().unwrap().contains("[[draft:"), "{v}");
    let d = &r.drafts()[0];
    assert_eq!((d["name"].clone(), d["summary"].clone()), (json!("Mara Voss"), json!("A smuggler of the north quay.")));
    let body = d["body"].as_str().unwrap();
    assert!(!public(body).contains("informs") && body.contains("[gmonly]\nShe informs"), "{body}");
    assert!(v["message"]["ask_diag"].to_string().contains("name, summary and text only"), "{v}");
}

#[tokio::test]
async fn a_server_without_a_schema_still_gives_the_fields() {
    let r = rig("blocks_noschema").await;
    r.script.lock().unwrap().no_schema = true;
    r.set(&[PROSE], &[FOUND]);
    r.create(json!({})).await;
    let sent = r.requests();
    assert_eq!(sent.len(), 3, "answer, refused extraction, extraction without the schema");
    assert!(sent[2].get("response_format").is_none());
    assert_eq!(r.drafts()[0]["tags"], json!(["harbour"]));
}

#[tokio::test]
async fn a_large_model_stays_at_one_step_and_a_question_is_no_draft() {
    let r = rig("blocks_large").await;
    r.set(&["```nd-draft\n{\"kind\":\"character\",\"name\":\"Ann\",\"body\":\"Ann.\"}\n```"], &[]);
    let v = r.create(json!({"light": "off"})).await;
    assert!(v["text"].as_str().unwrap().contains("[[draft:"), "{v}");
    assert_eq!(r.requests().len(), 1);
    assert!(common::prompt_of(&r.requests()[0]).contains("```nd-draft"));
    r.set(&["Grim or light: which do you prefer for this one?"], &[]);
    let v = r.create(json!({})).await;
    assert!(!v["text"].as_str().unwrap().contains("[[draft:"), "{v}");
    assert_eq!((r.requests().len(), r.drafts().len()), (1, 1), "no extraction and no draft for a reply that is no entry");
}

#[tokio::test]
async fn takes_of_a_small_model_hold_entities_too() {
    let r = rig("blocks_takes").await;
    r.set(&[PROSE, "Label: Quiet one\n# Bo Ren\nSummary: A clerk.\n\nBo counts crates.\n\nSecrets: He skims the takings."], &[FOUND, "junk"]);
    let v = r.create(json!({"variants": 2})).await;
    let takes = v["variants"].as_array().unwrap();
    assert_eq!(takes.iter().map(|t| (t["state"].as_str().unwrap(), t["draft"]["name"].as_str().unwrap_or(""))).collect::<Vec<_>>(), [("done", "Mara Voss"), ("done", "Bo Ren")], "{v}");
    assert!(!takes[1]["draft"]["body"].as_str().unwrap().contains("skims"));
    assert!(common::prompt_of(&r.requests()[2]).contains("# Name"), "the second take is asked for the same format");
    assert!(r.drafts().is_empty(), "nothing is staged before the GM chooses");
    r.call("POST", &format!("/api/ai/projects/11/turns/{}/variants/stage", v["id"]), Some(json!({"picks": [2]}))).await;
    let body = r.drafts()[0]["body"].as_str().unwrap().to_string();
    assert!(!public(&body).contains("skims") && body.contains("skims"), "{body}");
    // a take that is rewritten is read the same way
    r.set(&["Label: Loud one\n# Cy Dunn\nSummary: A porter.\n\nCy shouts.\n\nSecrets: He is deaf."], &["junk"]);
    let tid = r.call("POST", &format!("/api/ai/projects/11/turns/{}/variants/1/regenerate", v["id"]), Some(json!({}))).await["turn_id"].as_i64().unwrap();
    r.wait(tid).await;
    let again = r.wait(v["id"].as_i64().unwrap()).await;
    assert_eq!(again["variants"][0]["draft"]["name"], json!("Cy Dunn"), "{again}");
    assert_eq!(again["variants"][0]["draft"]["secrets"], json!("He is deaf."));
    assert_eq!(r.drafts().len(), 1, "a rewrite stages nothing");
}

#[tokio::test]
async fn a_change_that_only_adds_a_secret_keeps_the_entity_s_text() {
    let r = rig("blocks_update").await;
    r.set(&["# Iron Guild\nUpdate: 901\n\nSecrets: The master is a forger."], &["junk"]);
    r.create(json!({"text": "Make the Iron Guild a new secret."})).await;
    let body = r.drafts()[0]["body"].as_str().unwrap().to_string();
    assert!(body.starts_with("The Iron Guild rules the north gate.\n\n[gmonly]") && body.contains("forger"), "{body}");
}

#[tokio::test]
async fn a_block_written_slightly_wrong_is_read() {
    let r = rig("blocks_tidy").await;
    r.set(&["Here she is: ```nd-draft\n{\"kind\":\"character\",\"name\":\"Ann\",\"body\":\"Ann.\"}"], &[]);
    let v = r.create(json!({"light": "off"})).await;
    assert!(v["text"].as_str().unwrap().contains("|Ann|character|]]"), "{v}");
    assert_eq!(r.requests().len(), 1, "no model is needed for that");
}

#[tokio::test]
async fn unreadable_json_gets_one_repair_request_and_nothing_is_added() {
    let r = rig("blocks_repair").await;
    let broken = "```nd-draft\nname: Ann; kind: character; a smith\n```";
    let fixed = r#"{"entities":[{"name":"Ann","kind":"character","body":"a smith"}]}"#;
    r.set(&[broken], &[fixed]);
    let v = r.create(json!({"light": "off"})).await;
    assert!(v["text"].as_str().unwrap().contains("|Ann|character|]]"), "{v}");
    let sent = r.requests();
    assert_eq!(sent.len(), 2);
    assert!(sent[1]["response_format"].is_object() && common::prompt_of(&sent[1]).contains("a smith"), "{}", sent[1]);
    // a repair that invents another entity is refused
    r.set(&[broken], &[r#"{"entities":[{"name":"Boris"}]}"#]);
    let v = r.create(json!({"light": "off"})).await;
    let text = v["text"].as_str().unwrap();
    assert!(text.contains("[draft not staged") && !text.contains("Boris"), "{text}");
    assert_eq!(r.drafts().len(), 1);
    // a server that refuses the schema is asked without it
    r.script.lock().unwrap().no_schema = true;
    r.set(&[broken], &[fixed]);
    let v = r.create(json!({"light": "off"})).await;
    assert!(v["text"].as_str().unwrap().contains("[[draft:"), "{v}");
    assert_eq!(r.requests().len(), 3);
}

#[tokio::test]
async fn a_file_that_the_length_limit_cut_is_not_made() {
    let r = rig("blocks_cut").await;
    r.set(&["```nd-file md Notes\n# Camp\nTen gob"], &[]);
    r.script.lock().unwrap().cut = true;
    let v = r.create(json!({"create": false, "text": "Make a file of the camp."})).await;
    assert_eq!(v["text"], json!("```nd-file md Notes\n# Camp\nTen gob"), "{v}");
    // the same block in a finished answer is closed and made
    r.script.lock().unwrap().cut = false;
    r.set(&["```nd-file md Notes\n# Camp\nTen goblins."], &[]);
    let v = r.create(json!({"create": false, "text": "Make a file of the camp."})).await;
    assert!(v["text"].as_str().unwrap().starts_with("[[file:"), "{v}");
}

#[tokio::test]
async fn a_sentence_is_neither_a_name_nor_a_heading() {
    let r = rig("blocks_suggest").await;
    let bad = "Fine. The Iron Guild rules it [S1].";
    r.set(&[], &[&json!({"items": [bad, "Harbour Wardens", "They watch the gate by night and sleep by day."]}).to_string()]);
    let v = r.call("POST", "/api/ai/projects/11/suggest", Some(json!({"field": "name", "kind": "organization"}))).await;
    assert_eq!(v["suggestions"].as_array().unwrap().iter().map(|s| s["text"].as_str().unwrap()).collect::<Vec<_>>(), ["Harbour Wardens"], "{v}");
    // a summary is a sentence
    r.set(&[], &[&json!({"items": ["The wardens of the harbour."]}).to_string()]);
    let v = r.call("POST", "/api/ai/projects/11/suggest", Some(json!({"field": "summary", "kind": "organization"}))).await;
    assert_eq!(v["suggestions"][0]["text"], json!("The wardens of the harbour."));
}

const HIDING: &str = "The Iron Guild rules the north gate.\n\n[gmonly]\nThe master is a forger.\n[/gmonly]";

fn hide_something(r: &Rig) {
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE entities SET body = ?1 WHERE id = 901", [HIDING]).unwrap();
}

#[tokio::test]
async fn a_short_change_in_prose_keeps_the_hidden_blocks_and_the_summary() {
    let r = rig("blocks_keep_prose").await;
    hide_something(&r);
    r.set(&["# Iron Guild\nUpdate: 901\n\nThey tax every caravan now.\n\nSecrets: The treasury is empty."], &["junk"]);
    r.create(json!({})).await;
    let d = &r.drafts()[0];
    let body = d["body"].as_str().unwrap();
    assert_eq!(public(body).trim(), "They tax every caravan now.");
    assert!(body.contains("The treasury is empty.") && body.contains("The master is a forger."), "{body}");
    assert!(d.get("summary").is_none(), "a change with no Summary: keeps the entity's: {d}");
    let sent = r.requests()[1]["messages"].to_string();
    assert!(!sent.contains("treasury"), "the extraction sees no marked secret: {sent}");
}

#[tokio::test]
async fn a_change_in_a_draft_block_never_drops_the_hidden_text() {
    let r = rig("blocks_keep_json").await;
    hide_something(&r);
    r.set(&["```nd-draft\n[{\"update\": 901, \"body\": \"Short.\"}]\n```"], &[]);
    r.create(json!({"light": "off"})).await;
    assert_eq!(r.drafts()[0]["body"], json!("Short.\n\n[gmonly]\nThe master is a forger.\n[/gmonly]"));
    // secrets alone are added to the text, not put in its place
    r.set(&["```nd-draft\n{\"update\": 901, \"secrets\": \"The treasury is empty.\"}\n```"], &[]);
    r.create(json!({"light": "off"})).await;
    let body = r.drafts()[1]["body"].as_str().unwrap().to_string();
    assert_eq!(body, format!("{HIDING}\n\n[gmonly]\nThe treasury is empty.\n[/gmonly]"));
}
