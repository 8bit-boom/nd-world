//! Notes on entries from the Workbench: the chat's `nd-note` block, the drafts, Apply, Undo, and the Entities tab's Add and "write it for me".
mod common;

use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

struct Rig {
    t: common::TestApp,
    seen: Arc<Mutex<Vec<Value>>>,
    reply: Arc<Mutex<String>>,
}

async fn rig(name: &str, policy: &str) -> Rig {
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let reply: Arc<Mutex<String>> = Default::default();
    let (inner_seen, inner_reply) = (seen.clone(), reply.clone());
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (seen, reply) = (inner_seen.clone(), inner_reply.clone());
        async move {
            let answer = |status: u16, kind: &str, body: String| axum::response::Response::builder().status(status).header("content-type", kind).body(Body::from(body)).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                return answer(200, "application/json", json!({"active_model": "qwen-test", "context_length": 32768}).to_string());
            }
            if !path.ends_with("/chat/completions") {
                return answer(404, "application/json", "{}".into());
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            let stream = body["stream"].as_bool() == Some(true);
            seen.lock().unwrap().push(body);
            let text = reply.lock().unwrap().clone();
            if !stream {
                return answer(200, "application/json", json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}).to_string());
            }
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }));
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, instructions_json, created_at, updated_at) VALUES (11, 1, 'P', '', ?1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')", [json!({"write_policy": policy}).to_string()]).unwrap();
    for (id, name, aliases) in [(900, "Mara Voss", "the Ferrywoman"), (901, "Iron Guild", ""), (902, "Twin", ""), (903, "Twin", "")] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, aliases, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, ?3, 'A power of the harbour', ?4, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')",
            rusqlite::params![id, name, aliases, "Keeps the north gate.\n\n[gmonly]\nSecretly serves the drowned king below the harbour.\n[/gmonly]"]).unwrap();
    }
    Rig { t, seen, reply }
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }

    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, v) = self.call(method, path, body).await;
        assert!(status < 300, "{method} {path}: {status} {v}");
        v
    }

    /// One finished turn in which the model replies `reply`: what it was sent, and the answer's text
    async fn turn(&self, text: &str, reply: &str, extra: Value) -> (Vec<Value>, String) {
        self.seen.lock().unwrap().clear();
        *self.reply.lock().unwrap() = reply.to_string();
        let mut body = json!({"text": text, "think": "off", "tier": "off", "window": 32768, "ask_mode": "never", "system_template": "You answer for the GM.\n\n{{EVIDENCE}}"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.ok("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..600 {
            let v = self.ok("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                assert_eq!(v["status"], "done", "{v}");
                let said = v["message"]["content"].as_str().unwrap_or("").to_string();
                return (self.seen.lock().unwrap().clone(), said);
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }

    fn notes(&self, entity: i64) -> Vec<(String, bool)> {
        let db = self.db();
        let mut st = db.prepare("SELECT content, visible_to_players FROM entity_notes WHERE entity_id=?1 ORDER BY id").unwrap();
        let rows = st.query_map([entity], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))).unwrap().flatten().collect();
        rows
    }

    async fn changes(&self) -> Vec<Value> {
        self.ok("GET", "/api/ai/projects/11/changes", None).await["changes"].as_array().unwrap().clone()
    }
}

fn block(items: Value) -> String {
    format!("Here.\n```nd-note\n{items}\n```")
}

fn system_and_last(sent: &Value) -> String {
    sent["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap_or("")).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn notes_asked_for_in_chat_become_drafts_that_the_gm_applies_and_undoes() {
    let r = rig("notes_chat.db", "propose_only").await;
    r.db().execute("INSERT INTO entity_notes (entity_id, author_id, content, visible_to_players, content_is_html) VALUES (901, 1, 'Owes the ferry five marks.', 0, 0)", []).unwrap();
    let reply = block(json!([
        {"to": "Mara Voss", "text": "Owes the guild money [S1].", "visible_to_players": true},
        {"to": "the Ferrywoman", "text": "Fears deep water."},
        {"to": "Iron Guild", "text": "owes the  ferry five marks."},
        {"to": "Nobody", "text": "x"},
        {"to": "Twin", "text": "Which one?"}
    ]));
    let (sent, said) = r.turn("Add a note to Mara Voss and the Iron Guild about the debt", &reply, json!({})).await;
    let prompt = system_and_last(&sent[0]);
    assert!(prompt.contains("```nd-note") && prompt.contains("visible_to_players is false") && prompt.contains("#900 Mara Voss"), "{prompt}");
    assert!(!prompt.contains("```nd-draft"), "a note is not a new entry: {prompt}");
    assert_eq!(said.matches("[[draft:").count(), 2, "{said}");
    assert!(said.contains("|Mara Voss|note|]]"), "{said}");
    assert!(said.contains("Iron Guild already has this note") && said.contains("no entry is called “Nobody”") && said.contains("several entries are called “Twin”"), "{said}");
    assert!(r.notes(900).is_empty(), "nothing is written before the GM approves");

    let changes = r.changes().await;
    assert_eq!(changes.len(), 2);
    let first = changes.iter().find(|c| c["payload"]["text"] == "Owes the guild money.").expect("the source label is taken out");
    assert_eq!((first["kind"].as_str(), first["action"].as_str(), first["ref"].as_str(), first["status"].as_str()), (Some("entity_note"), Some("create"), Some("900"), Some("draft")));
    assert_eq!(first["payload"]["visible_to_players"], false, "the model's own 'visible' is not followed");
    let cid = first["id"].as_i64().unwrap();
    r.ok("POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), None).await;
    assert_eq!(r.notes(900), [("Owes the guild money.".to_string(), false)]);
    r.ok("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await;
    assert!(r.notes(900).is_empty());

    // the same draft asked for again is not staged twice while one waits
    let (_, said) = r.turn("Add a note to Mara Voss: she fears deep water", &block(json!([{"to": "#900", "text": "Fears deep water."}])), json!({})).await;
    assert!(said.contains("already waiting"), "{said}");
}

#[tokio::test]
async fn undo_keeps_a_note_that_was_edited_and_applying_twice_adds_once() {
    let r = rig("notes_undo.db", "propose_only").await;
    let two = block(json!([{"to": "Mara Voss", "text": "One."}]));
    r.turn("add a note to Mara Voss", &two, json!({})).await;
    let cid = r.changes().await[0]["id"].as_i64().unwrap();
    // the GM's edit of the draft is what gets written; an empty note is refused
    let (status, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/edit"), Some(json!({"payload": {"text": "  "}}))).await;
    assert_eq!(status, 400);
    r.ok("POST", &format!("/api/ai/projects/11/changes/{cid}/edit"), Some(json!({"payload": {"text": "One, edited.", "visible_to_players": true, "junk": 1}}))).await;
    r.ok("POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), None).await;
    r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), None).await;
    assert_eq!(r.notes(900), [("One, edited.".to_string(), true)]);
    r.db().execute("UPDATE entity_notes SET content='Rewritten by hand.' WHERE entity_id=900", []).unwrap();
    let (status, why) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await;
    assert_eq!(status, 409, "{why}");
    assert_eq!(r.notes(900).len(), 1);
    r.ok("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({"force": true}))).await;
    assert!(r.notes(900).is_empty());
}

#[tokio::test]
async fn players_see_a_note_only_when_the_message_asks_and_hidden_words_are_flagged() {
    let r = rig("notes_visible.db", "auto_apply").await;
    let (sent, said) = r.turn("Add a note to Mara Voss, visible to players, about the gate", &block(json!([{"to": "Mara Voss", "text": "She secretly serves the drowned king.", "visible_to_players": true}])), json!({})).await;
    let prompt = system_and_last(&sent[0]);
    assert!(prompt.contains("set visible_to_players to true"), "{prompt}");
    assert!(!prompt.contains("drowned king"), "for a note players will read, the model reads only what they may: {prompt}");
    assert!(said.contains("|note|shown]]") && r.notes(900).is_empty(), "a note players would see waits, even when the project auto-applies: {said}");
    let c = r.changes().await.remove(0);
    assert!(c["checks"]["warnings"].to_string().contains("hidden"), "{c}");
    r.ok("POST", &format!("/api/ai/projects/11/changes/{}/apply", c["id"]), None).await;
    assert_eq!(r.notes(900), [("She secretly serves the drowned king.".to_string(), true)], "the GM approved it after the warning");

    // a hidden note is written at once by an auto-applying project
    let (_, said) = r.turn("add a note to Iron Guild", &block(json!([{"to": "Iron Guild", "text": "Taxes caravans."}])), json!({})).await;
    assert!(said.contains("|Iron Guild|note|done]]"), "{said}");
    assert_eq!(r.notes(901), [("Taxes caravans.".to_string(), false)]);
    let author: i64 = r.db().query_row("SELECT author_id FROM entity_notes WHERE entity_id=901", [], |x| x.get(0)).unwrap();
    assert!(author > 0, "the GM who asked is the author");
}

#[tokio::test]
async fn a_note_block_nobody_asked_for_is_shown_and_not_staged_and_tagged_entries_decide_twins() {
    let r = rig("notes_unasked.db", "auto_apply").await;
    let (_, said) = r.turn("Who keeps the north gate?", &block(json!([{"to": "Mara Voss", "text": "Sneaky."}])), json!({})).await;
    assert!(said.contains("```json") && !said.contains("[[draft:"), "{said}");
    assert!(r.notes(900).is_empty() && r.changes().await.is_empty());
    r.turn("add a note to this one", &block(json!([{"to": "Twin", "text": "The younger."}])), json!({"primary": [903]})).await;
    assert_eq!(r.notes(903).len(), 1);
    assert!(r.notes(902).is_empty());
}

#[tokio::test]
async fn the_entities_tab_adds_a_note_once_undoes_it_and_has_the_model_write_one() {
    let r = rig("notes_add.db", "auto_apply").await;
    let add = "/api/ai/projects/11/notes/add";
    let first = r.ok("POST", add, Some(json!({"entity_id": 900, "text": "Keeps a spare oar.", "visible_to_players": true, "op_id": "a"}))).await;
    assert_eq!((first["applied"].as_bool(), first["name"].as_str()), (Some(true), Some("Mara Voss")), "{first}");
    assert_eq!(r.notes(900), [("Keeps a spare oar.".to_string(), true)], "the GM chose it, whatever the project's policy");
    // the same click again, and the same words another time
    assert_eq!(r.ok("POST", add, Some(json!({"entity_id": 900, "text": "Keeps a spare oar.", "visible_to_players": true, "op_id": "a"}))).await["replayed"], true);
    let again = r.ok("POST", add, Some(json!({"entity_id": 900, "text": "keeps a  spare oar.", "op_id": "b"}))).await;
    assert_eq!((again["applied"].as_bool(), again["skipped"].as_bool()), (Some(false), Some(true)), "{again}");
    r.ok("POST", &format!("/api/ai/projects/11/changes/{}/undo", first["change_id"]), Some(json!({}))).await;
    assert!(r.notes(900).is_empty());
    assert_eq!(r.ok("POST", add, Some(json!({"entity_id": 900, "text": "Keeps a spare oar.", "op_id": "a"}))).await["applied"], true, "after Undo it can be added again");
    assert_eq!(r.notes(900), [("Keeps a spare oar.".to_string(), false)]);

    // a player-visible note that tells something hidden needs a second Add
    let told = json!({"entity_id": 900, "text": "Serves the drowned king below the harbour.", "visible_to_players": true});
    let (status, body) = r.call("POST", add, Some(told.clone())).await;
    assert_eq!((status, body["needs_confirm"].as_bool()), (409, Some(true)), "{body}");
    let mut sure = told;
    sure["confirm_hidden"] = json!(true);
    r.ok("POST", add, Some(sure)).await;
    assert_eq!(r.notes(900).len(), 2);

    for (body, want) in [(json!({"entity_id": 999999, "text": "x"}), 404), (json!({"entity_id": 900, "text": "  "}), 400)] {
        assert_eq!(r.call("POST", add, Some(body)).await.0, want);
    }
    assert_eq!(r.call("POST", "/api/ai/projects/77/notes/add", Some(json!({"entity_id": 900, "text": "x"}))).await.0, 404);

    // "write it for me": nothing is written
    *r.reply.lock().unwrap() = "\"Watches the gate at night [S1].\"".into();
    r.seen.lock().unwrap().clear();
    let w = r.ok("POST", "/api/ai/projects/11/notes/write", Some(json!({"entity_id": 900, "instruction": "say what she does at night"}))).await;
    assert_eq!(w["text"], "Watches the gate at night.", "{w}");
    let sent = system_and_last(&r.seen.lock().unwrap()[0]);
    assert!(sent.contains("drowned king") && sent.contains("say what she does at night") && sent.contains("Only the game master reads"), "{sent}");
    r.seen.lock().unwrap().clear();
    r.ok("POST", "/api/ai/projects/11/notes/write", Some(json!({"entity_id": 900, "instruction": "напиши про ворота", "visible_to_players": true}))).await;
    let sent = system_and_last(&r.seen.lock().unwrap()[0]);
    assert!(!sent.contains("drowned king") && sent.contains("Russian"), "{sent}");
    assert_eq!(r.notes(900).len(), 2, "writing adds nothing");
    assert_eq!(r.call("POST", "/api/ai/projects/11/notes/write", Some(json!({"entity_id": 900, "instruction": " "}))).await.0, 400);
}

#[tokio::test]
async fn only_the_gm_may_add_or_write_notes() {
    let r = rig("notes_perm.db", "propose_only").await;
    common::add_user(&r.t, 50, "p@example.test", "player");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    for path in ["/api/ai/projects/11/notes/add", "/api/ai/projects/11/notes/write"] {
        for (cookie, want) in [(player.as_str(), 403), ("", 401)] {
            let (status, _, _) = common::send(&r.t.app, "POST", path, cookie, Some(json!({"entity_id": 900, "text": "x", "instruction": "x"})), &[]).await;
            assert_eq!(status.as_u16(), want, "{path}");
        }
    }
    assert!(r.notes(900).is_empty());
}
