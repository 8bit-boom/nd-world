//! Workbench questions: the model asks, the GM answers, the chat goes on (plus the chat-save rules that keep those fields).
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
struct Studio {
    /// every chat request the mock saw
    seen: Arc<Mutex<Vec<Value>>>,
    /// the answer's pieces, and the wait before each one (ms)
    pieces: Arc<Mutex<(Vec<String>, u64)>>,
    /// answer every chat request with this status instead
    fail: Arc<Mutex<u16>>,
    /// a streaming answer found its reader gone
    closed: Arc<AtomicBool>,
    /// answers to the next chat requests, in order (then `pieces` again)
    queue: Arc<Mutex<std::collections::VecDeque<(Vec<String>, u64)>>>,
}

fn studio_router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            let json_reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return json_reply(404, json!({}));
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            s.seen.lock().unwrap().push(v.clone());
            let fail = *s.fail.lock().unwrap();
            if fail != 0 {
                return json_reply(fail, json!({"error": {"message": "the model fell over"}}));
            }
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let sse = |t: &str| format!("data: {}\n\n", json!({"choices": [{"delta": {"content": t}}]}));
            let (pieces, wait) = if system.contains("extracting facts") {
                // one fact, labelled with the first passage of the page it was given
                let label = system.split("PASSAGES:").nth(1).and_then(|p| p.find("[S").map(|i| p[i..].split(']').next().unwrap_or("[S1").to_string())).unwrap_or("[S1".into());
                (vec![format!("- The north gate is taxed {label}].")], 0)
            } else if system.contains("THINKING phase") { (vec!["1. The Iron Guild rules the gate [S1].".to_string()], 0) } else { let next = s.queue.lock().unwrap().pop_front(); next.unwrap_or_else(|| s.pieces.lock().unwrap().clone()) };
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(1);
            let closed = s.closed.clone();
            tokio::spawn(async move {
                for p in pieces {
                    if tx.send(Ok(Bytes::from(sse(&p)))).await.is_err() {
                        closed.store(true, Ordering::SeqCst);
                        return;
                    }
                    if wait < 10_000 {
                        tokio::time::sleep(Duration::from_millis(wait)).await;
                    }
                }
                if wait >= 10_000 {
                    // an answer that never ends (until its reader leaves)
                    loop {
                        if tx.send(Ok(Bytes::from(sse("."))) ).await.is_err() {
                            closed.store(true, Ordering::SeqCst);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
                let _ = tx.send(Ok(Bytes::from("data: [DONE]\n\n"))).await;
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }))
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

async fn rig(name: &str, pieces: Vec<&str>, wait: u64) -> Rig {
    let s = Studio { seen: Default::default(), pieces: Arc::new(Mutex::new((pieces.into_iter().map(String::from).collect(), wait))), fail: Default::default(), closed: Default::default(), queue: Default::default() };
    let url = common::mock_studio(studio_router(s.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
        db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (12, 1, 'Other', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate and taxes every caravan.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    }
    Rig { t, s }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn ask(&self, extra: Value) -> (u16, Value) {
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}\n\nBe brief."});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        self.call("POST", "/api/ai/projects/11/turns", Some(body)).await
    }
    /// the turn once it is no longer running
    async fn finished(&self, tid: i64) -> Value {
        for _ in 0..300 {
            let (_, v) = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("turn {tid} never finished");
    }
    async fn chat(&self, cid: i64) -> Vec<Value> {
        let (st, v) = self.call("GET", &format!("/api/ai/projects/11/chats/{cid}"), None).await;
        assert_eq!(st, 200, "{v}");
        v["messages"].as_array().cloned().unwrap_or_default()
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
}

fn rich_messages() -> Value {
    json!([
        {"role": "user", "content": "Build a wolf"},
        {"role": "assistant", "content": "I need two choices.", "turn": 5, "state": "waiting", "ask_id": 3,
         "ask": {"id": 3, "status": "waiting", "questions": [{"id": "tier", "header": "Tier", "question": "Which tier?", "multi": false, "options": [{"label": "Tier 1", "description": "x"}, {"label": "Tier 2", "description": "y"}]}], "reason": "r"}},
        {"role": "user", "content": "My answers to your questions:\n1. Which tier? → Tier 2", "answers": {"items": [{"id": "tier", "choices": ["Tier 2"], "other": ""}]}, "ask_id": 3},
        {"role": "assistant", "content": "A", "chosen": 2, "parent": 5, "variants": [{"n": 1, "label": "Tank", "content": "one"}, {"n": 2, "label": "Sniper", "content": "two"}]}
    ])
}

#[tokio::test]
async fn a_saved_chat_keeps_ask_variants_and_answers() {
    let r = rig("ask_save", vec!["x"], 0).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/chats", Some(json!({"messages": rich_messages()}))).await;
    assert_eq!(st, 200, "{v}");
    let cid = v["id"].as_i64().unwrap();
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 4, "a waiting assistant message with no text is kept: {msgs:?}");
    assert_eq!(msgs[1]["state"], "waiting");
    assert_eq!(msgs[1]["ask"]["questions"][0]["options"][1]["label"], "Tier 2");
    assert_eq!(msgs[1]["ask_id"], 3);
    assert_eq!(msgs[2]["answers"]["items"][0]["choices"][0], "Tier 2");
    assert_eq!(msgs[3]["variants"].as_array().unwrap().len(), 2);
    assert_eq!(msgs[3]["variants"][1]["label"], "Sniper");
    assert_eq!(msgs[3]["chosen"], 2);
    assert_eq!(msgs[3]["parent"], 5);
}

#[tokio::test]
async fn renaming_a_chat_changes_only_its_title() {
    let r = rig("ask_rename", vec!["x"], 0).await;
    let (_, v) = r.call("POST", "/api/ai/projects/11/chats", Some(json!({"messages": rich_messages()}))).await;
    let cid = v["id"].as_i64().unwrap();
    let before: String = r.db().query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1", [cid], |x| x.get(0)).unwrap();
    let (st, v) = r.call("POST", "/api/ai/projects/11/chats", Some(json!({"id": cid, "title": "Wolf talk"}))).await;
    assert_eq!(st, 200, "{v}");
    let (title, after): (String, String) = r.db().query_row("SELECT title, messages_json FROM ai_project_chats WHERE id=?1", [cid], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(title, "Wolf talk");
    assert_eq!(before, after, "a rename must not touch the messages");
    // another project's chat cannot be renamed through this one
    let (st, _) = r.call("POST", "/api/ai/projects/12/chats", Some(json!({"id": cid, "title": "x"}))).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn a_player_cannot_save_or_rename_a_chat() {
    let r = rig("ask_save_player", vec!["x"], 0).await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "POST", "/api/ai/projects/11/chats", &cookie, Some(json!({"id": 1, "title": "x"})), &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "POST", "/api/ai/projects/11/chats", "", Some(json!({"id": 1, "title": "x"})), &[]).await;
    assert_eq!(st.as_u16(), 401);
}
