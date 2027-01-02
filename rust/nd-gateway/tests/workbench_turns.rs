//! Workbench chat turns that run on the server: they finish with no page attached, can be followed from an offset, stopped, and are marked interrupted by a restart.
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
            } else if common::prompt_of(&v).contains("THINKING phase") && s.queue.lock().unwrap().front().is_some_and(|(p, _)| p.first().is_some_and(|t| t.starts_with("THINK:"))) { s.queue.lock().unwrap().pop_front().unwrap() } else if common::prompt_of(&v).contains("THINKING phase") { (vec!["1. The Iron Guild rules the gate [S1].".to_string()], 0) } else { let next = s.queue.lock().unwrap().pop_front(); next.unwrap_or_else(|| s.pieces.lock().unwrap().clone()) };
            // a request that did not ask for a stream (the answer ladder's: the chat summary) gets one JSON answer
            if !v["stream"].as_bool().unwrap_or(false) {
                if wait < 10_000 { tokio::time::sleep(Duration::from_millis(wait)).await; }
                return json_reply(200, json!({"choices": [{"message": {"content": pieces.concat()}, "finish_reason": "stop"}]}));
            }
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

#[tokio::test]
async fn a_turn_finishes_and_is_saved_with_no_page_attached() {
    let r = rig("turn_alone", vec!["The Iron Guild ", "rules it [S1]."], 0).await;
    let (st, v) = r.ask(json!({"think": "off"})).await;
    assert_eq!(st, 200, "{v}");
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    // the question is in the saved chat at once; nothing polls the turn: the row is read from the database until it is done
    let early = r.chat(cid).await;
    assert_eq!(early[0]["role"], "user");
    assert_eq!(early[0]["content"], "Who rules the north gate?");
    let mut state = String::new();
    for _ in 0..200 {
        state = r.db().query_row("SELECT status FROM ai_chat_turns WHERE id=?1", [tid], |x| x.get(0)).unwrap();
        if state != "running" { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "done");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[1]["content"], "The Iron Guild rules it [S1].");
    assert_eq!(msgs[1]["state"], "done");
    assert_eq!(msgs[1]["think"], "off");
    assert!(msgs[1]["ms"].as_i64().is_some());
    assert_eq!(msgs[1]["citations"][0]["title"], "Iron Guild (organization)");
    assert_eq!(msgs[1]["citations"][0]["url"], "/entity/901");
    // what the model was given: the passages and the question in the last message, the page's text without them in the system message (LM-09)
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    let system = seen[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.starts_with("You answer for the GM.\n\nBe brief.") && !system.contains("taxes every caravan") && !system.contains("{{EVIDENCE}}") && !system.contains("EVIDENCE for"), "{system}");
    let sent = seen[0]["messages"][1]["content"].as_str().unwrap();
    assert!(sent.contains("[S1] Iron Guild (organization, id 901):") && sent.contains("taxes every caravan") && sent.contains("THE GM'S MESSAGE:\nWho rules the north gate?\n\nNow reply"), "{sent}");
    // the chat is listed, titled by its first question
    let (_, list) = r.call("GET", "/api/ai/projects/11/chats", None).await;
    assert!(list["chats"][0]["title"].as_str().unwrap().starts_with("Who rules"));
}

#[tokio::test]
async fn a_poll_from_an_offset_returns_only_the_new_text() {
    let r = rig("turn_offset", vec!["alpha ", "beta ", "gamma ", "delta ", "epsilon "], 500).await;
    let (_, v) = r.ask(json!({})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let url = format!("/api/ai/projects/11/turns/{tid}");
    let mut got = String::new();
    let mut offset = 0i64;
    let mut polls_with_text = 0;
    for _ in 0..200 {
        let (_, p) = r.call("GET", &format!("{url}?from={offset}"), None).await;
        let piece = p["text"].as_str().unwrap();
        if !piece.is_empty() {
            polls_with_text += 1;
            // never the text already had
            assert!(!got.is_empty() == (p["from"].as_i64().unwrap() > 0), "from {} with {} had", p["from"], got.len());
            got.push_str(piece);
        }
        offset = p["offset"].as_i64().unwrap();
        assert_eq!(offset as usize, got.chars().count());
        if p["status"] != "running" {
            assert_eq!(p["message"]["content"], "alpha beta gamma delta epsilon ");
            break;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    assert_eq!(got, "alpha beta gamma delta epsilon ");
    assert!(polls_with_text >= 2, "the text arrived in one piece: {polls_with_text}");
    // an offset past the end starts over instead of returning nothing for ever
    let (_, p) = r.call("GET", &format!("{url}?from=99999"), None).await;
    assert_eq!(p["reset"], true);
    assert_eq!(p["text"], "alpha beta gamma delta epsilon ");
}

#[tokio::test]
async fn stopping_a_turn_closes_studio_and_keeps_what_was_written() {
    let r = rig("turn_cancel", vec!["partial text "], 10_000).await;
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let url = format!("/api/ai/projects/11/turns/{tid}");
    for _ in 0..100 {
        let (_, p) = r.call("GET", &url, None).await;
        if p["text"].as_str().unwrap_or("").contains("partial") { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (st, c) = r.call("POST", &format!("{url}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!(c["status"], "cancelled");
    for _ in 0..100 {
        if r.s.closed.load(Ordering::SeqCst) { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(r.s.closed.load(Ordering::SeqCst), "Studio's connection was still open after the turn was stopped");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["state"], "cancelled");
    assert!(msgs[1]["content"].as_str().unwrap().starts_with("partial text"));
    // it stays stopped (nothing writes over it) and the chat can take a new question
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(r.chat(cid).await[1]["state"], "cancelled");
    *r.s.pieces.lock().unwrap() = (vec!["fine".into()], 0);
    let (st, again) = r.ask(json!({"chat_id": cid})).await;
    assert_eq!(st, 200, "{again}");
}

#[tokio::test]
async fn a_stopped_turn_with_nothing_written_leaves_only_the_question() {
    let r = rig("turn_cancel_empty", vec![], 10_000).await;
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let (_, c) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
    assert_eq!(c["status"], "cancelled");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert_eq!(msgs[0]["role"], "user");
}

#[tokio::test]
async fn a_restart_marks_the_running_turn_interrupted_and_the_chat_says_so() {
    let r = rig("turn_sweep", vec!["half an answer "], 10_000).await;
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    for _ in 0..100 {
        let (_, p) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
        if p["text"].as_str().unwrap_or("").contains("half") { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let (_, p) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(p["status"], "interrupted");
    assert!(p["error"].as_str().unwrap().contains("server restart"));
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["state"], "interrupted");
    let content = msgs[1]["content"].as_str().unwrap();
    assert!(content.starts_with("half an answer") && content.contains("restarted"), "{content}");
    // the task that was still going (the process did not really restart) writes nothing over it
    tokio::time::sleep(Duration::from_millis(1000)).await;
    assert_eq!(r.chat(cid).await[1]["state"], "interrupted");
    assert_eq!(r.db().query_row::<String, _, _>("SELECT status FROM ai_chat_turns WHERE id=?1", [tid], |x| x.get(0)).unwrap(), "interrupted");
}

#[tokio::test]
async fn an_interrupted_turn_resumes_once_from_its_saved_partial_answer() {
    let r = rig("turn_resume", vec!["half an answer"], 10_000).await;
    let (_, first) = r.ask(json!({})).await;
    let tid = first["turn_id"].as_i64().unwrap();
    let cid = first["chat_id"].as_i64().unwrap();
    for _ in 0..100 {
        let (_, state) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
        if state["text"].as_str().unwrap_or("").contains("half") { break; }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    r.s.queue.lock().unwrap().push_back((vec![" and a finished ending.".into()], 0));
    let (status, resumed) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/resume"), Some(json!({"client_key":"resume-once"}))).await;
    assert_eq!(status, 200, "{resumed}");
    let next = resumed["turn_id"].as_i64().unwrap();
    let (status, again) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/resume"), Some(json!({"client_key":"resume-once"}))).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["turn_id"], json!(next));
    assert_eq!(again["resumed"], true);
    let done = r.finished(next).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = r.s.seen.lock().unwrap();
    let request = seen.last().unwrap();
    assert!(common::prompt_of(request).contains("Continue the interrupted answer"));
    assert!(request["messages"].as_array().unwrap().iter().any(|m| m["content"].as_str().unwrap_or("").contains("half an answer")), "{request}");
    drop(seen);
    assert_eq!(r.db().query_row::<String, _, _>("SELECT kind FROM ai_chat_turns WHERE id=?1", [next], |x| x.get(0)).unwrap(), "resume");
    assert_eq!(r.chat(cid).await.iter().filter(|m| m["role"] == "assistant").count(), 2);
}

#[tokio::test]
async fn a_second_turn_in_the_same_chat_is_refused_while_one_runs() {
    let r = rig("turn_second", vec!["still going "], 10_000).await;
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let (st, no) = r.ask(json!({"chat_id": cid, "text": "And the south gate?"})).await;
    assert_eq!(st, 409, "{no}");
    assert!(no["detail"].as_str().unwrap().contains("already being written"));
    // the refused question is not in the chat
    assert_eq!(r.chat(cid).await.len(), 2);
    // another chat is free to run
    let (st, other) = r.ask(json!({"text": "Something else"})).await;
    assert_eq!(st, 200, "{other}");
    r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
    let (st, ok) = r.ask(json!({"chat_id": cid, "text": "And the south gate?"})).await;
    assert_eq!(st, 200, "{ok}");
}

#[tokio::test]
async fn a_repeated_submit_with_the_same_key_starts_one_turn() {
    let r = rig("turn_key", vec!["once"], 0).await;
    let (_, a) = r.ask(json!({"client_key": "abc123"})).await;
    let (_, b) = r.ask(json!({"client_key": "abc123"})).await;
    assert_eq!(a["turn_id"], b["turn_id"]);
    assert_eq!(b["resumed"], true);
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(r.s.seen.lock().unwrap().len(), 1);
    assert_eq!(r.chat(a["chat_id"].as_i64().unwrap()).await.len(), 2);
}

#[tokio::test]
async fn a_player_cannot_start_or_read_a_turn() {
    let r = rig("turn_player", vec!["x"], 0).await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (_, v) = r.ask(json!({})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let body = json!({"text": "hi", "think": "off", "system_template": "x"});
    let (st, _, _) = common::send(&r.t.app, "POST", "/api/ai/projects/11/turns", &cookie, Some(body), &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "GET", &format!("/api/ai/projects/11/turns/{tid}"), &cookie, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), &cookie, Some(json!({})), &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "POST", "/api/ai/projects/11/turns", "", Some(json!({"text": "hi"})), &[]).await;
    assert_eq!(st.as_u16(), 401);
    // a turn belongs to its project
    let (st, _) = r.call("GET", &format!("/api/ai/projects/12/turns/{tid}"), None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn the_thinking_passes_and_the_answer_go_through_studio_in_order() {
    let r = rig("turn_think", vec!["The Iron Guild [S1]."], 0).await;
    let (_, v) = r.ask(json!({"think": "high", "tier": "high", "native": false, "preserve": true})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let done = r.finished(tid).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 3, "the notes, their review and the answer: {seen:?}");
    let sys = |i: usize| common::prompt_of(&seen[i]);
    assert!(sys(0).contains("THINKING phase") && sys(1).contains("THINKING phase"));
    assert_eq!(seen[1]["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().starts_with("Review the working notes"), true);
    assert!(!sys(2).contains("THINKING phase") && sys(2).contains("YOUR WORKING NOTES") && sys(2).contains("The Iron Guild rules the gate"), "{}", sys(2));
    for s in &seen {
        assert_eq!(s["reasoning_effort"], "high", "{s}");
    }
    assert_eq!(done["message"]["notes"], "1. The Iron Guild rules the gate [S1].");
    assert_eq!(done["message"]["content"], "The Iron Guild [S1].");
    assert_eq!(done["message"]["think"], "high");

    // a model with its own Effort skips the written passes (one request), unless they were asked for
    r.s.seen.lock().unwrap().clear();
    let (_, v) = r.ask(json!({"think": "high", "tier": "high", "native": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(r.s.seen.lock().unwrap().len(), 1);
    r.s.seen.lock().unwrap().clear();
    let (_, v) = r.ask(json!({"think": "medium", "tier": "medium", "native": true, "extra_passes": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(r.s.seen.lock().unwrap().len(), 2, "one notes pass and the answer");
}

#[tokio::test]
async fn an_error_from_studio_is_saved_and_shown() {
    let r = rig("turn_error", vec!["x"], 0).await;
    *r.s.fail.lock().unwrap() = 500;
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let done = r.finished(tid).await;
    assert_eq!(done["status"], "error", "{done}");
    assert!(!done["error"].as_str().unwrap().is_empty());
    assert!(done["message"]["content"].as_str().unwrap().starts_with("⚠ "), "{done}");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1]["state"], "error");
    assert!(msgs[1]["content"].as_str().unwrap().contains('⚠'));
    // and the chat goes on: ask again, then regenerate the answer
    *r.s.fail.lock().unwrap() = 0;
    *r.s.pieces.lock().unwrap() = (vec!["Better.".into()], 0);
    let (st, again) = r.ask(json!({"chat_id": cid, "regenerate": true, "text": ""})).await;
    assert_eq!(st, 200, "{again}");
    r.finished(again["turn_id"].as_i64().unwrap()).await;
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 2, "the failed answer is replaced, the question stays: {msgs:?}");
    assert_eq!(msgs[0]["content"], "Who rules the north gate?");
    assert_eq!(msgs[1]["content"], "Better.");
}

#[tokio::test]
async fn the_chat_keeps_the_running_answer_through_a_rename_and_follow_ups_see_the_history() {
    let r = rig("turn_history", vec!["First answer."], 0).await;
    let (_, v) = r.ask(json!({})).await;
    let cid = v["chat_id"].as_i64().unwrap();
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let (_, v2) = r.ask(json!({"chat_id": cid, "text": "And its taxes?"})).await;
    r.finished(v2["turn_id"].as_i64().unwrap()).await;
    let seen = r.s.seen.lock().unwrap().clone();
    let last = seen.last().unwrap()["messages"].as_array().unwrap().clone();
    let texts: Vec<&str> = last.iter().skip(1).map(|m| m["content"].as_str().unwrap()).collect();
    assert_eq!(texts[..2], ["Who rules the north gate?", "First answer."], "the history is the plain messages");
    assert!(texts.len() == 3 && texts[2].contains("THE GM'S MESSAGE:\nAnd its taxes?\n\n"), "{texts:?}");
    // the follow-up's passages were looked up with the question before it too (a follow-up has no names)
    assert!(texts[2].contains("Iron Guild"));
    let stored = r.chat(cid).await;
    assert!(stored.iter().all(|m| !m["content"].as_str().unwrap_or("").contains("SOURCE MATERIAL")), "the passages are never saved: {stored:?}");
    // saving the chat from the page (a rename) keeps what a turn wrote, its state included
    let msgs = r.chat(cid).await;
    let (st, _) = r.call("POST", "/api/ai/projects/11/chats", Some(json!({"id": cid, "title": "Gates", "messages": msgs}))).await;
    assert_eq!(st, 200);
    let after = r.chat(cid).await;
    assert_eq!(after.len(), 4);
    assert_eq!(after[3]["state"], "done");
    assert!(after[3]["turn"].as_i64().is_some());
}

#[tokio::test]
async fn a_deep_read_condenses_the_sources_that_did_not_fit_and_cites_them() {
    let r = rig("turn_deep", vec!["Taxed, it seems [S1]."], 0).await;
    {
        let db = r.db();
        for i in 0..40 {
            let body = format!("The north gate watch number {i} reports on the gate, the gate wardens and the gate tolls. {}", "Gate gate gate lore. ".repeat(60));
            db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 'gate', ?3, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![1000 + i, format!("Gate watch {i}"), body]).unwrap();
        }
    }
    // a window of 8192 tokens: the share for evidence holds only part of the sources, so the rest is read in pages
    let (_, v) = r.ask(json!({"window": 8192, "deep": true, "text": "What is known about the north gate?"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = r.s.seen.lock().unwrap().clone();
    let extracts = seen.iter().filter(|s| s["messages"][0]["content"].as_str().unwrap_or("").contains("extracting facts")).count();
    assert!(extracts >= 1, "no deep read request in {} calls", seen.len());
    let last = common::prompt_of(seen.last().unwrap());
    assert!(last.contains("FURTHER FINDINGS FROM A DEEPER READ") && last.contains("The north gate is taxed"), "{last}");
    let cites = done["message"]["citations"].as_array().unwrap();
    let first_page = last.matches("\n[S").count();
    assert!(cites.len() > 1 && first_page >= 1, "{} citations", cites.len());
    // without the Deep read box the same question reads one page only
    r.s.seen.lock().unwrap().clear();
    let (_, v) = r.ask(json!({"window": 8192, "deep": false, "text": "What is known about the north gate?"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(r.s.seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_chat_answer_with_file_and_script_blocks_makes_the_file_and_shows_the_output() {
    let r = rig("turn_tools", vec!["Here is the handout.\n\n```nd-file pdf Gate tax\n# Gate tax\n\nOne coin in ten.\n```\n\nAnd the maths:\n```nd-script\nprint(10 * 3);\n```\nDone."], 0).await;
    let (st, v) = r.ask(json!({"script_followup": false})).await;
    assert_eq!(st, 200, "{v}");
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let fin = r.finished(tid).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let text = fin["message"]["content"].as_str().unwrap();
    assert!(text.contains("[[file:1|Gate tax.pdf|pdf|") && text.contains("```nd-output\n30\n```"), "{text}");
    assert!(!text.contains("```nd-file"));
    // the saved chat has the same answer, the file is in Reports and downloads
    assert_eq!(r.chat(cid).await[1]["content"], text);
    let (_, files) = r.call("GET", "/api/ai/projects/11/files", None).await;
    assert_eq!(files["files"][0]["source"], "chat");
    let (s, _, body) = common::send(&r.t.app, "GET", files["files"][0]["download_url"].as_str().unwrap(), &r.t.gm, None, &[]).await;
    assert_eq!(s.as_u16(), 200);
    assert!(body.starts_with("%PDF-"));
    // the model was told how to ask for files
    assert!(r.s.seen.lock().unwrap()[0]["messages"][0]["content"].as_str().unwrap().contains("nd-file"));
}

fn chat_requests(r: &Rig) -> Vec<Value> {
    r.s.seen.lock().unwrap().iter().filter(|v| !v["messages"][0]["content"].as_str().unwrap_or("").contains("extracting facts")).cloned().collect()
}

#[tokio::test]
async fn a_script_output_goes_back_to_the_model_in_a_second_request_of_the_same_turn() {
    let r = rig("turn_followup", vec![], 0).await;
    r.s.queue.lock().unwrap().push_back((vec!["Let me compute.\n```nd-script\nprint(10 * 3);\n```\n".into()], 0));
    r.s.queue.lock().unwrap().push_back((vec!["So the tax is 30 coins.".into()], 0));
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let fin = r.finished(tid).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let reqs = chat_requests(&r);
    assert_eq!(reqs.len(), 2, "{reqs:?}");
    let msgs = reqs[1]["messages"].as_array().unwrap();
    let last = msgs.last().unwrap();
    assert_eq!(last["role"], "user");
    assert!(last["content"].as_str().unwrap().contains("Output:\n30"), "{last}");
    assert!(msgs[msgs.len() - 2]["content"].as_str().unwrap().contains("Let me compute"), "the model sees its own first answer");
    let text = fin["message"]["content"].as_str().unwrap();
    // the first answer with its output block (page folds it), then the continuation, in one saved message
    assert!(text.contains("```nd-output\n30\n```") && text.trim_end().ends_with("So the tax is 30 coins."), "{text}");
    assert_eq!(r.chat(cid).await[1]["content"], text);
}

#[tokio::test]
async fn follow_ups_stop_after_two_rounds() {
    let r = rig("turn_followup_cap", vec!["More maths:\n```nd-script\nprint(1 + 1);\n```\n"], 0).await;
    let (_, v) = r.ask(json!({})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    assert_eq!(chat_requests(&r).len(), 3, "the answer and two follow-ups, no more");
    assert_eq!(fin["message"]["content"].as_str().unwrap().matches("```nd-output\n2\n```").count(), 3);
}

#[tokio::test]
async fn no_script_means_one_request_and_the_switch_turns_the_follow_up_off() {
    let r = rig("turn_followup_none", vec!["Plain answer, no maths."], 0).await;
    let (_, v) = r.ask(json!({})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(chat_requests(&r).len(), 1);
    *r.s.pieces.lock().unwrap() = (vec!["```nd-script\nprint(7);\n```".into()], 0);
    let before = chat_requests(&r).len();
    let (_, v) = r.ask(json!({"script_followup": false})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(chat_requests(&r).len(), before + 1);
    assert!(fin["message"]["content"].as_str().unwrap().contains("```nd-output\n7\n```"));
}

#[tokio::test]
async fn stopping_during_the_follow_up_keeps_the_first_answer_and_its_output() {
    let r = rig("turn_followup_cancel", vec![], 0).await;
    r.s.queue.lock().unwrap().push_back((vec!["First.\n```nd-script\nprint(5);\n```\n".into()], 0));
    r.s.queue.lock().unwrap().push_back((vec!["second part ".into()], 10_000));
    let (_, v) = r.ask(json!({})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    let url = format!("/api/ai/projects/11/turns/{tid}");
    for _ in 0..100 {
        let (_, p) = r.call("GET", &url, None).await;
        if p["text"].as_str().unwrap_or("").contains("second part") { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (_, c) = r.call("POST", &format!("{url}/cancel"), Some(json!({}))).await;
    assert_eq!(c["status"], "cancelled");
    for _ in 0..100 {
        if r.s.closed.load(Ordering::SeqCst) { break; }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(r.s.closed.load(Ordering::SeqCst), "Studio's connection stayed open");
    let m = r.chat(cid).await;
    let text = m[1]["content"].as_str().unwrap();
    assert_eq!(m[1]["state"], "cancelled");
    assert!(text.contains("```nd-output\n5\n```") && text.contains("second part"), "{text}");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(chat_requests(&r).len(), 2);
}

#[tokio::test]
async fn a_follow_up_that_would_not_fit_the_window_is_not_sent() {
    let r = rig("turn_followup_budget", vec!["```nd-script\nprint(9);\n```"], 0).await;
    let template = format!("You answer for the GM. {}\n\n{{{{EVIDENCE}}}}", "word ".repeat(7000));
    let (_, v) = r.ask(json!({"window": 8192, "system_template": template})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    assert_eq!(chat_requests(&r).len(), 1);
    assert!(fin["message"]["content"].as_str().unwrap().contains("context limit"));
}

#[tokio::test]
async fn a_failing_follow_up_keeps_the_finished_answer() {
    let r = rig("turn_followup_fail", vec![], 0).await;
    r.s.queue.lock().unwrap().push_back((vec!["Maths:\n```nd-script\nprint(4);\n```\n".into()], 0));
    let (_, v) = r.ask(json!({})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    // the second request fails
    for _ in 0..200 {
        if !r.s.seen.lock().unwrap().is_empty() { break; }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    *r.s.fail.lock().unwrap() = 500;
    let fin = r.finished(tid).await;
    assert_eq!(fin["status"], "done", "{fin}");
    assert!(fin["message"]["content"].as_str().unwrap().contains("```nd-output\n4\n```"));
}

async fn made_sources_of(r: &Rig) -> Vec<Value> {
    let (_, v) = r.call("GET", "/api/ai/projects/11/sources", None).await;
    v["sources"].as_array().unwrap().iter().filter(|s| s["kind"] == "made_file").cloned().collect()
}

#[tokio::test]
async fn chat_files_join_the_sources_only_with_the_flag_or_the_box() {
    let answer = "A:\n```nd-file md plain\nThe Zindel vault is empty.\n```\nB:\n```nd-file md +source flagged\nThe Quorbit vault is full.\n```\n";
    let r = rig("turn_addsrc", vec![answer], 0).await;
    let (_, v) = r.ask(json!({"script_followup": false})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let text = fin["message"]["content"].as_str().unwrap();
    // only the flagged file is in the project, the chip line says so; the "+source" word is not part of the name
    let ms = made_sources_of(&r).await;
    assert_eq!(ms.len(), 1, "{ms:?}");
    assert_eq!(ms[0]["title"], "flagged.md");
    assert!(text.contains("|flagged.md|md|") && text.contains("|1]]"), "{text}");
    assert_eq!(text.matches("|1]]").count(), 1);
    // the box ticked: every file of the turn is added
    let (_, v) = r.ask(json!({"script_followup": false, "add_files_to_sources": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(made_sources_of(&r).await.len(), 3, "the flagged file of turn one and both files of turn two");
}

// ── WB-12: the chat stages drafts ───────────────────────────────────────────────────────────────────────────────────────

const DRAFT_ANSWER: &str = "I made the smith.\n\n```nd-draft\n{\"kind\":\"npc\",\"name\":\"Brokk Anvilhand\",\"summary\":\"Dwarven smith of Ironhold\",\"body\":\"A broad dwarf with a burn-scarred apron.\",\"tags\":[\"smith\",\"dwarf\"],\"secrets\":\"Forges for the Iron Guild.\",\"visible_to_players\":true}\n```\n\nThat is all.";

async fn changes_of(r: &Rig) -> Vec<Value> {
    let (st, v) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    assert_eq!(st, 200, "{v}");
    v["changes"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn a_draft_block_stages_entities_and_becomes_chips() {
    let r = rig("turn_draft", vec![DRAFT_ANSWER], 0).await;
    let (st, v) = r.ask(json!({"text": "Create a dwarven smith for Ironhold"})).await;
    assert_eq!(st, 200, "{v}");
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let text = fin["message"]["content"].as_str().unwrap();
    assert!(text.contains("[[draft:") && text.contains("|Brokk Anvilhand|character|"), "{text}");
    assert!(!text.contains("```nd-draft") && text.contains("That is all."), "{text}");
    let ch = changes_of(&r).await;
    assert_eq!(ch.len(), 1, "{ch:?}");
    assert_eq!((ch[0]["kind"].as_str(), ch[0]["action"].as_str(), ch[0]["status"].as_str()), (Some("entity"), Some("create"), Some("draft")));
    // it is a draft: nothing is in the world yet, and secrets are a closed GM-only block
    let db = r.db();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE name='Brokk Anvilhand'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    let body = ch[0]["payload"]["body"].as_str().unwrap();
    assert!(body.contains("[gmonly]") && body.contains("[/gmonly]"), "{body}");
    // the chip points at the staged change
    let cid = ch[0]["id"].as_i64().unwrap();
    assert!(text.contains(&format!("[[draft:{cid}|")), "{text}");
}

#[tokio::test]
async fn draft_text_and_the_brief_are_only_sent_for_creation_turns() {
    let r = rig("turn_draft_text", vec!["ok"], 0).await;
    let (_, v) = r.ask(json!({"text": "Who rules the north gate?"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let sys = common::prompt_of(&chat_requests(&r)[0]);
    assert!(!sys.contains("nd-draft") && !sys.contains("CREATION BRIEF"), "plain question");
    let (_, v) = r.ask(json!({"text": "создай нового торговца для порта"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let sys = common::prompt_of(chat_requests(&r).last().unwrap());
    assert!(sys.contains("nd-draft") && sys.contains("CREATION BRIEF") && sys.contains("KINDS"), "russian creation request");
    // the toggle works for any wording
    let (_, v) = r.ask(json!({"text": "Something for the harbour", "create": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(common::prompt_of(chat_requests(&r).last().unwrap()).contains("nd-draft"));
}

#[tokio::test]
async fn a_regenerated_answer_discards_its_old_drafts() {
    let r = rig("turn_draft_regen", vec![DRAFT_ANSWER], 0).await;
    let (_, v) = r.ask(json!({"text": "Create a dwarven smith for Ironhold"})).await;
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    r.finished(tid).await;
    assert_eq!(changes_of(&r).await.iter().filter(|c| c["status"] == "draft").count(), 1);
    let (st, v) = r.call("POST", "/api/ai/projects/11/turns", Some(json!({"chat_id": cid, "regenerate": true, "think": "off", "tier": "off", "window": 0, "system_template": "S\n{{EVIDENCE}}"}))).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let ch = changes_of(&r).await;
    assert_eq!(ch.iter().filter(|c| c["status"] == "draft").count(), 1, "{ch:?}");
    assert_eq!(ch.iter().filter(|c| c["status"] == "discarded").count(), 1, "{ch:?}");
}

#[tokio::test]
async fn a_broken_draft_block_says_why() {
    let r = rig("turn_draft_bad", vec!["Here.\n\n```nd-draft\nnot json at all\n```\n\n```nd-draft\n{\"summary\":\"no name\"}\n```\n\n```nd-draft\n{\"update\": 987654, \"name\": \"x\"}\n```"], 0).await;
    let (_, v) = r.ask(json!({"text": "Create a thing", "create": true})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let text = fin["message"]["content"].as_str().unwrap();
    assert!(text.contains("[draft not staged: the block holds no entity"), "{text}");
    assert!(text.contains("[draft not staged: an entity needs a name]"), "{text}");
    assert!(text.contains("is not in this world]"), "{text}");
    assert!(changes_of(&r).await.is_empty());
}

#[tokio::test]
async fn auto_apply_does_not_apply_chat_drafts() {
    let r = rig("turn_draft_auto", vec![DRAFT_ANSWER], 0).await;
    r.db().execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    let (_, v) = r.ask(json!({"text": "Create a dwarven smith for Ironhold"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let ch = changes_of(&r).await;
    assert_eq!(ch.len(), 1);
    assert_eq!(ch[0]["status"], "draft", "{ch:?}");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Brokk Anvilhand'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn a_draft_of_a_name_that_exists_is_flagged_and_an_update_names_its_target() {
    let r = rig("turn_draft_dup", vec!["```nd-draft\n[{\"kind\":\"organization\",\"name\":\"Iron Guild\"},{\"update\":901,\"summary\":\"Rulers of everything\"}]\n```"], 0).await;
    let (_, v) = r.ask(json!({"text": "Create a guild", "create": true})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let text = fin["message"]["content"].as_str().unwrap();
    assert!(text.contains("|Iron Guild|organization|dup]]"), "{text}");
    assert!(text.contains("|Iron Guild|organization|upd]]"), "{text}");
    let ch = changes_of(&r).await;
    assert_eq!(ch.len(), 2);
    assert!(ch.iter().any(|c| c["action"] == "update" && c["ref"] == "901"), "{ch:?}");
}

// ── (WB-46) auto-compaction, Compact now, Undo, summary edits, stars, paging ─────────────────────────────────────────────

/// a saved chat of `n` long messages (user / assistant), `words` words each
fn seed_chat(r: &Rig, n: usize, words: usize) -> i64 {
    let msgs: Vec<Value> = (0..n).map(|i| json!({"role": if i % 2 == 0 { "user" } else { "assistant" }, "content": format!("Message number {i}. {}", "The council of Lattis debated the harbour tax. ".repeat(words))})).collect();
    let db = r.db();
    db.execute("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (1, 11, 'Long', ?1, 1, 1)", [Value::Array(msgs).to_string()]).unwrap();
    db.last_insert_rowid()
}

/// the system prompt of the last chat request the model saw
fn last_system(r: &Rig) -> String {
    let seen = r.s.seen.lock().unwrap().clone();
    common::prompt_of(seen.last().unwrap())
}

#[tokio::test]
async fn a_long_chat_is_summarised_before_the_turn_and_the_summary_reaches_the_model() {
    let r = rig("compact_auto", vec!["The tax stays."], 0).await;
    let cid = seed_chat(&r, 30, 15);
    // the next two model requests: the summary, then the answer
    r.s.queue.lock().unwrap().push_back((vec!["The GM and the AI settled the harbour tax at two silver.".into()], 0));
    let (st, v) = r.ask(json!({"chat_id": cid, "text": "And the dock fees?", "window": 16384})).await;
    assert_eq!(st, 200, "{v}");
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let msgs = r.chat(cid).await;
    assert!(msgs[0]["auto_summary"].as_bool().unwrap(), "{:?}", msgs[0]);
    assert_eq!(msgs[0]["content"], "The GM and the AI settled the harbour tax at two silver.");
    assert_eq!(msgs[0]["fallback"], false);
    assert_eq!(msgs[0]["archive_count"].as_i64().unwrap(), msgs[0]["summarised"].as_i64().unwrap());
    assert!(msgs[0].get("archive").is_none(), "the page never gets the archive with the chat");
    // the newest messages stay whole; the question and the answer are at the end
    assert!(msgs[msgs.len() - 1]["content"].as_str().unwrap().contains("The tax stays."));
    assert_eq!(msgs[msgs.len() - 1]["compacted"], true, "the page is told to show the chat again");
    assert_eq!(msgs[msgs.len() - 2]["content"], "And the dock fees?");
    assert!(msgs.len() < 31, "{} messages", msgs.len());
    // the model was asked to summarise (a transcript), then answered with the summary in its system prompt
    let seen = r.s.seen.lock().unwrap().clone();
    assert!(seen.iter().any(|b| b["messages"].to_string().contains("=====TRANSCRIPT=====")), "no summary request");
    let sys = last_system(&r);
    assert!(sys.contains("SUMMARY OF THE EARLIER CONVERSATION") && sys.contains("two silver"), "{sys}");
    // the originals can be read from the archive
    let id = msgs[0]["id"].as_str().unwrap();
    let (st, a) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}/archive?id={id}"), None).await;
    assert_eq!(st, 200);
    assert!(a["messages"][0]["content"].as_str().unwrap().starts_with("Message number 0."), "{a}");
    // a second question does not summarise again (the history fits now)
    let before = r.s.seen.lock().unwrap().len();
    let (_, v2) = r.ask(json!({"chat_id": cid, "text": "Thanks.", "window": 16384})).await;
    r.finished(v2["turn_id"].as_i64().unwrap()).await;
    let after = r.s.seen.lock().unwrap().clone();
    assert_eq!(after.len(), before + 1, "one request: the answer");
}

#[tokio::test]
async fn auto_compaction_can_be_switched_off_and_a_short_window_chat_is_left_alone() {
    let r = rig("compact_off", vec!["Ok."], 0).await;
    let cid = seed_chat(&r, 30, 40);
    let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"auto_compact": false}))).await;
    assert_eq!(st, 200);
    let (_, v) = r.ask(json!({"chat_id": cid, "text": "Next?", "window": 8192})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(r.chat(cid).await.iter().all(|m| m.get("auto_summary").is_none()));
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"auto_compact": true}))).await;
    let (_, s) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!((s["settings"]["auto_compact"].clone(), s["settings"]["compact_at"].clone(), s["settings"]["compact_keep"].clone()), (json!(true), json!(85), json!(8)));
    for bad in [json!({"auto_compact": "yes"}), json!({"compact_at": 10}), json!({"compact_keep": 2})] {
        let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(bad)).await;
        assert_eq!(st, 422);
    }
}

#[tokio::test]
async fn starred_messages_and_open_question_cards_are_not_summarised_and_a_failed_summary_falls_back_to_a_digest() {
    let r = rig("compact_fallback", vec!["Fine."], 0).await;
    let cid = seed_chat(&r, 30, 40);
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 4, "on": true}))).await;
    assert_eq!(st, 200);
    // three empty replies: the whole ladder fails, so the oldest messages are shortened instead
    for _ in 0..3 { r.s.queue.lock().unwrap().push_back((vec!["".into()], 0)); }
    let (_, v) = r.ask(json!({"chat_id": cid, "text": "Go on.", "window": 8192})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let msgs = r.chat(cid).await;
    let s = msgs.iter().find(|m| m["auto_summary"] == true).expect("a summary");
    assert_eq!(s["fallback"], true);
    assert!(s["content"].as_str().unwrap().contains("could not write a summary"), "{s}");
    let star = msgs.iter().find(|m| m["starred"] == true).expect("the starred message stays");
    assert!(star["content"].as_str().unwrap().starts_with("Message number 4."));
    // and it is not in the archive
    let (_, a) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}/archive?id={}", s["id"].as_str().unwrap()), None).await;
    assert!(a["messages"].as_array().unwrap().iter().all(|m| !m["content"].as_str().unwrap().starts_with("Message number 4.")));
}

#[tokio::test]
async fn compact_now_undo_edit_star_and_paging() {
    let r = rig("compact_now", vec!["x"], 0).await;
    let cid = seed_chat(&r, 20, 5);
    // paging: the newest 5, then the 5 before them; without a limit the whole chat
    let (_, p1) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}?limit=5"), None).await;
    assert_eq!((p1["start"].clone(), p1["total"].clone(), p1["has_earlier"].clone(), p1["messages"].as_array().unwrap().len()), (json!(15), json!(20), json!(true), 5));
    let (_, p2) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}?limit=5&before=15"), None).await;
    assert_eq!((p2["start"].clone(), p2["messages"].as_array().unwrap().len()), (json!(10), 5));
    assert!(p2["messages"][0]["content"].as_str().unwrap().starts_with("Message number 10."));
    assert_eq!(r.chat(cid).await.len(), 20);
    // Compact now: ignores the threshold
    r.s.queue.lock().unwrap().push_back((vec!["Short story of the first twelve.".into()], 0));
    let (st, c) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/summarise"), Some(json!({"window": 32768}))).await;
    assert_eq!(st, 200, "{c}");
    assert_eq!((c["compacted"].clone(), c["fallback"].clone()), (json!(12), json!(false)));
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 9);
    assert_eq!(msgs[0]["summarised"], 12);
    // the GM edits the summary
    let id = msgs[0]["id"].as_str().unwrap().to_string();
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/summary"), Some(json!({"id": id, "text": "Edited: the harbour tax is two silver."}))).await;
    assert_eq!(st, 200);
    let m0 = r.chat(cid).await.remove(0);
    assert_eq!((m0["content"].as_str().unwrap(), m0["edited"].clone()), ("Edited: the harbour tax is two silver.", json!(true)));
    for bad in [json!({"id": id, "text": "  "}), json!({"id": "nope", "text": "x"})] {
        let (st, _) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/summary"), Some(bad)).await;
        assert!(st == 400 || st == 404);
    }
    // nothing left to compact now: said plainly, nothing changes
    let (_, none) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/summarise"), Some(json!({"window": 32768}))).await;
    assert_eq!(none["compacted"], 0);
    // Undo last compaction restores every original
    let (st, u) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/compact/undo"), Some(json!({}))).await;
    assert_eq!((st, u["restored"].clone()), (200, json!(12)));
    let back = r.chat(cid).await;
    assert_eq!(back.len(), 20);
    assert!(back[11]["content"].as_str().unwrap().starts_with("Message number 11."));
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/compact/undo"), Some(json!({}))).await;
    assert_eq!(st, 409);
    // star and unstar; a bad index is refused
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 99}))).await;
    assert_eq!(st, 400);
    r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 2, "on": true}))).await;
    assert_eq!(r.chat(cid).await[2]["starred"], true);
    r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 2, "on": false}))).await;
    assert!(r.chat(cid).await[2].get("starred").is_none());
    // a chat saved from the page keeps its stars and summaries
    r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 3, "on": true}))).await;
    let msgs = r.chat(cid).await;
    r.call("POST", "/api/ai/projects/11/chats", Some(json!({"id": cid, "title": "Kept", "messages": msgs}))).await;
    assert_eq!(r.chat(cid).await[3]["starred"], true);
}

#[tokio::test]
async fn the_compaction_routes_are_for_the_gm_only() {
    let r = rig("compact_player", vec!["x"], 0).await;
    let cid = seed_chat(&r, 20, 5);
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for (m, path, body) in [
        ("POST", format!("/api/ai/projects/11/chats/{cid}/summarise"), Some(json!({}))),
        ("POST", format!("/api/ai/projects/11/chats/{cid}/compact/undo"), Some(json!({}))),
        ("POST", format!("/api/ai/projects/11/chats/{cid}/summary"), Some(json!({"id": "x", "text": "y"}))),
        ("POST", format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 0}))),
        ("GET", format!("/api/ai/projects/11/chats/{cid}/archive?id=x"), None),
        ("GET", format!("/api/ai/projects/11/chats/{cid}?limit=5"), None),
    ] {
        let (st, _, _) = common::send(&r.t.app, m, &path, &cookie, body.clone(), &[]).await;
        assert_eq!(st.as_u16(), 403, "{m} {path}");
        let (st, _, _) = common::send(&r.t.app, m, &path, "", body, &[]).await;
        assert_eq!(st.as_u16(), 401, "{m} {path} signed out");
    }
    assert_eq!(r.chat(cid).await.len(), 20, "nothing changed");
}

/// (WB-46) numbers on a realistic long chat: 200 messages, answers of ~1800 characters with six cited passages, a 32k window
#[tokio::test]
async fn measure_a_realistic_long_chat() {
    let r = rig("compact_measure", vec!["Fine."], 0).await;
    let cites: Vec<Value> = (1..=6).map(|i| json!({"id": format!("S{i}"), "title": format!("Source {i}"), "kind": "entity", "ref": "901", "excerpt": "The Iron Guild rules the north gate and taxes every caravan. ".repeat(7), "url": "/entity/901"})).collect();
    let msgs: Vec<Value> = (0..200).map(|i| if i % 2 == 0 {
        json!({"role": "user", "content": format!("Question {i}: who holds the harbour, what do they want and how does it touch the guild?")})
    } else {
        json!({"role": "assistant", "content": format!("Answer {i}. {}", "The harbour is held by the council, which wants a lower tax and a quiet winter [S1]. ".repeat(21)), "citations": cites, "think": "off", "ms": 9000})
    }).collect();
    let raw = Value::Array(msgs.clone()).to_string();
    let db = r.db();
    db.execute("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (1, 11, 'Measured', ?1, 1, 1)", [&raw]).unwrap();
    let cid = db.last_insert_rowid();
    let tokens = |v: &[Value]| v.iter().map(|m| (m["content"].as_str().unwrap_or("").chars().count() as i64 + 3) / 4 + 8).sum::<i64>();
    let before_tokens = tokens(&msgs);
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    r.s.queue.lock().unwrap().push_back((vec!["Summary. ".repeat(120)], 0));
    let (_, page) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}?limit=60"), None).await;
    let (_, whole) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}"), None).await;
    let t0 = std::time::Instant::now();
    let (st, c) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/summarise"), Some(json!({"window": 32768}))).await;
    let took = t0.elapsed();
    assert_eq!(st, 200, "{c}");
    let (_, now) = r.call("GET", &format!("/api/ai/projects/11/chats/{cid}"), None).await;
    let after: Vec<Value> = now["messages"].as_array().unwrap().clone();
    let stored: i64 = r.db().query_row("SELECT length(messages_json) FROM ai_project_chats WHERE id=?1", [cid], |x| x.get(0)).unwrap();
    println!("MEASURE messages 200 -> {} ; compacted {} ; history tokens {} -> {} (budget at 32k window: 8192) ; stored bytes {} -> {} (archive kept) ; GET before: whole {} bytes, newest page of 60 {} bytes ; summary calls {} ; route time {:?}",
        after.len(), c["compacted"], before_tokens, tokens(&after), raw.len(), stored, whole.to_string().len(), page.to_string().len(), r.s.seen.lock().unwrap().len(), took);
    assert!(tokens(&after) < 8192, "the compacted history fits the budget");
    assert!(page.to_string().len() < whole.to_string().len());
}

#[tokio::test]
async fn an_answer_that_loops_is_stopped_and_the_stream_closed() {
    let mut pieces = vec!["The harbour is quiet. "];
    pieces.extend(std::iter::repeat_n("The guard walks the pier and looks at the water. ", 200));
    let r = rig("turn_loop", pieces, 2).await;
    let (_, v) = r.ask(json!({})).await;
    let fin = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let text = fin["message"]["content"].as_str().unwrap();
    assert!(text.contains("repeating itself") && text.len() < 400, "{} {text}", text.len());
    for _ in 0..100 {
        if r.s.closed.load(Ordering::SeqCst) { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(r.s.closed.load(Ordering::SeqCst), "Studio stops generating");
}

#[tokio::test]
async fn small_model_mode_sends_much_shorter_instructions_and_only_the_tools_asked_for() {
    let r = rig("turn_small", vec!["Fine."], 0).await;
    for (i, extra) in [json!({}), json!({"light": "on"}), json!({"light": "on", "text": "Make a PDF handout about the north gate"}), json!({"window": 8192}), json!({"window": 8192, "light": "off"})].into_iter().enumerate() {
        let (st, v) = r.ask(extra).await;
        assert_eq!(st, 200, "{i}: {v}");
        r.finished(v["turn_id"].as_i64().unwrap()).await;
    }
    // each was a new chat, so the system message and the one built message are the whole prompt
    let systems: Vec<String> = chat_requests(&r).iter().map(common::prompt_of).collect();
    assert!(systems[0].contains("FILES AND CALCULATIONS"));
    assert!(!systems[1].contains("FILES AND CALCULATIONS") && !systems[1].contains("nd-file") && systems[1].contains("nd-ask"), "{}", systems[1]);
    assert!(systems[0].len() - systems[1].len() > 2500, "{} vs {}", systems[0].len(), systems[1].len());
    assert!(systems[2].contains("nd-file") && !systems[2].contains("nd-script"));
    assert!(!systems[3].contains("FILES AND CALCULATIONS"), "a small window switches it on by itself");
    assert!(systems[4].contains("FILES AND CALCULATIONS"));
}

const ENTITY: &str = r#"{"entities": [{"name": "Mara Voss", "kind": "character", "summary": "The harbour master.", "body": "Mara Voss works at the harbour and knows more than she says.", "tags": []}]}"#;

impl Rig {
    fn requests(&self) -> usize {
        self.s.seen.lock().unwrap().len()
    }
    /// Wait until `n` requests have reached the model server
    async fn reached(&self, n: usize) {
        for _ in 0..200 {
            if self.requests() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("{} of {n} requests", self.requests());
    }
    async fn job(&self, jid: i64) -> Value {
        let (_, v) = self.call("GET", "/api/ai/projects/11/jobs", None).await;
        v["jobs"].as_array().unwrap().iter().find(|j| j["id"] == json!(jid)).cloned().unwrap()
    }
    async fn batch(&self) -> i64 {
        let (st, v) = self.call("POST", "/api/ai/projects/11/batch", Some(json!({"brief": "one harbour NPC", "count": 1}))).await;
        assert_eq!(st, 200, "{v}");
        v["job_id"].as_i64().unwrap()
    }
    /// A chat turn whose answer never ends
    async fn endless_turn(&self) -> i64 {
        self.s.queue.lock().unwrap().push_back((vec!["partial ".into()], 10_000));
        let (_, v) = self.ask(json!({})).await;
        let before = self.requests();
        self.reached(before.max(1)).await;
        v["turn_id"].as_i64().unwrap()
    }
    async fn cancel_turn(&self, tid: i64) {
        let (st, v) = self.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
        assert_eq!(st, 200, "{v}");
    }
}

#[tokio::test]
async fn a_job_step_waits_for_a_chat_turn_and_goes_on_after_it() {
    let r = rig("turn_before_job", vec![ENTITY], 0).await;
    let tid = r.endless_turn().await;
    r.reached(1).await;
    let jid = r.batch().await;
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    assert_eq!(r.requests(), 1, "the job asked the model while the chat turn ran");
    let job = r.job(jid).await;
    assert_eq!((job["status"].as_str(), job["waiting_for_chat"].as_bool()), (Some("running"), Some(true)), "{job}");
    r.cancel_turn(tid).await;
    r.reached(2).await;
    for _ in 0..200 {
        if r.job(jid).await["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let job = r.job(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert!(job.get("waiting_for_chat").is_none());
}

#[tokio::test]
async fn stop_releases_a_waiting_job() {
    let r = rig("turn_job_stopped", vec![ENTITY], 0).await;
    let tid = r.endless_turn().await;
    r.reached(1).await;
    let jid = r.batch().await;
    for _ in 0..100 {
        if r.job(jid).await["waiting_for_chat"] == json!(true) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    tokio::time::sleep(Duration::from_millis(800)).await;
    r.cancel_turn(tid).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((r.job(jid).await["status"].as_str(), r.requests()), (Some("cancelled"), 1));
}

/// (LM-10) Stop while a job's model call is running closes the connection, so the model server stops writing
#[tokio::test]
async fn stopping_a_job_ends_its_model_call() {
    let r = rig("job_call_stopped", vec!["{"], 10_000).await;
    let jid = r.batch().await;
    r.reached(1).await;
    assert_eq!(r.s.seen.lock().unwrap()[0]["stream"], json!(true));
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    for _ in 0..100 {
        if r.s.closed.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(r.s.closed.load(Ordering::SeqCst), "the model server was left writing");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((r.job(jid).await["status"].as_str(), r.requests()), (Some("cancelled"), 1), "no further try after Stop");
}

/// (LM-10) The takes of one question differ only in their last lines
#[tokio::test]
async fn takes_share_everything_but_the_tail() {
    let r = rig("takes_tail", vec!["The Iron Guild rules it [S1]."], 0).await;
    let (st, v) = r.ask(json!({"variants": 2})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.finished(v["turn_id"].as_i64().unwrap()).await["status"], "done");
    let seen = r.s.seen.lock().unwrap().clone();
    let takes: Vec<String> = seen.iter().map(|b| b["messages"].as_array().unwrap().iter().map(|m| m["content"].as_str().unwrap()).collect::<Vec<_>>().join("\u{1}")).collect();
    assert_eq!(takes.len(), 2, "{takes:?}");
    let common = takes[0].bytes().zip(takes[1].bytes()).take_while(|(a, b)| a == b).count();
    assert_eq!((&seen[0]["messages"][0], seen[0]["messages"].as_array().unwrap().len()), (&seen[1]["messages"][0], seen[1]["messages"].as_array().unwrap().len()));
    assert!(takes[1].len() - common < 400 * 4 && common > takes[0].find("Who rules the north gate?").unwrap(), "{}: {}", takes[1].len() - common, &takes[1][common..]);
}

/// (SM-20) A working pass that only counts upwards is cut and made again, warmer and with a presence penalty
#[tokio::test]
async fn a_looping_thinking_pass_is_made_again() {
    let r = rig("turn_loop_pass", vec!["The Iron Guild rules it [S1]."], 0).await;
    let drifting: String = (0..200).map(|i| format!("Gate {i} is taxed at {} coins today. ", i * 7)).collect();
    r.s.queue.lock().unwrap().push_back((vec![format!("THINK: {drifting}")], 0));
    let (st, v) = r.ask(json!({"think": "medium", "tier": "high", "native": false})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["message"]["content"], "The Iron Guild rules it [S1].", "{done}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4, "the pass, the pass again, its review and the answer");
    assert_eq!(seen[0]["messages"], seen[1]["messages"]);
    assert!(seen[0]["presence_penalty"].as_f64().unwrap_or(0.0) < 1.0, "{}", seen[0]);
    assert_eq!(seen[1]["presence_penalty"].as_f64(), Some(1.0), "{}", seen[1]);
    assert!(seen[1]["temperature"].as_f64().unwrap() > seen[0]["temperature"].as_f64().unwrap_or(0.7) - 0.001, "{}", seen[1]);
    assert!(!seen[3]["messages"].to_string().contains("Gate 150"), "the loop went into the notes");
}

/// (SM-20) The same for a batch item: its JSON is asked for again, warmer
#[tokio::test]
async fn a_looping_batch_item_is_asked_again() {
    let r = rig("batch_loop", vec![ENTITY], 0).await;
    let looped = format!(r#"{{"entities": [{{"name": "Mara", "body": "{}"#, (0..100).map(|i| format!("She owes {i} coins to the guild. ")).collect::<String>());
    r.s.queue.lock().unwrap().push_back((vec![looped], 0));
    let jid = r.batch().await;
    for _ in 0..200 {
        if r.job(jid).await["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let job = r.job(jid).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert_eq!(job["result"]["items"][0]["name"], "Mara Voss", "{job}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    let t = |i: usize| seen[i]["temperature"].as_f64().unwrap();
    assert!((t(1) - t(0) - 0.2).abs() < 0.001, "{} then {}", t(0), t(1));
}

#[tokio::test]
async fn an_unknown_window_still_compacts_and_says_what_it_assumed_and_kept() {
    let r = rig("compact_unknown", vec!["Ok."], 0).await;
    let cid = seed_chat(&r, 30, 40);
    r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 4, "on": true}))).await;
    r.s.queue.lock().unwrap().push_back((vec!["They settled the tax.".into()], 0));
    let (_, v) = r.ask(json!({"chat_id": cid, "text": "Next?", "window": 0})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let msgs = r.chat(cid).await;
    let s = msgs.iter().find(|m| m["auto_summary"] == true).expect("a summary");
    let why = &s["why"];
    assert_eq!((why["trigger"].as_str(), why["newest"].as_i64(), why["starred"].as_i64(), why["at"].as_i64()), (Some("auto"), Some(8), Some(1), Some(85)), "{why}");
    assert!(why["window"].as_i64().unwrap() >= 2048 && ["assumed", "server"].contains(&why["window_source"].as_str().unwrap()), "{why}");
    assert!(why["history_tokens"].as_i64().unwrap() * 100 > why["budget_tokens"].as_i64().unwrap() * 85);
    assert_eq!(msgs[msgs.len() - 2]["content"], "Next?", "the latest request stays");
}

#[tokio::test]
async fn a_star_meant_for_one_message_never_lands_on_another_after_a_compaction() {
    let r = rig("compact_star", vec!["x"], 0).await;
    let cid = seed_chat(&r, 20, 5);
    // the page loaded the chat, then it was compacted: its places moved
    let before = r.chat(cid).await;
    r.s.queue.lock().unwrap().push_back((vec!["Summary.".into()], 0));
    let (st, c) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/summarise"), Some(json!({}))).await;
    assert_eq!((st, c["compacted"].as_i64()), (200, Some(12)), "{c}");
    let m = &before[15];
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 15, "on": true, "role": m["role"], "content": m["content"]}))).await;
    assert_eq!(st, 200, "{v}");
    let starred: Vec<Value> = r.chat(cid).await.into_iter().filter(|m| m["starred"] == true).collect();
    assert_eq!(starred.len(), 1);
    assert_eq!(starred[0]["content"], m["content"]);
    // a message that is now inside the summary is refused, not swapped for the one in its old place
    let gone = &before[2];
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/star"), Some(json!({"index": 2, "on": true, "role": gone["role"], "content": gone["content"]}))).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn a_turn_stopped_while_it_is_summarising_leaves_the_chat_as_it_was() {
    let r = rig("compact_stop", vec!["Ok."], 0).await;
    let cid = seed_chat(&r, 30, 40);
    r.s.queue.lock().unwrap().push_back((vec!["Late summary.".into()], 1500));
    let (_, v) = r.ask(json!({"chat_id": cid, "text": "Next?", "window": 8192})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    for _ in 0..100 {
        if !r.s.seen.lock().unwrap().is_empty() { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let msgs = r.chat(cid).await;
    assert!(msgs.iter().all(|m| m.get("auto_summary").is_none()), "{msgs:?}");
    assert!(msgs.len() >= 30);
}

#[tokio::test]
async fn a_resumed_answer_keeps_its_question_and_partial_text_through_compaction() {
    let r = rig("compact_resume", vec!["half an answer "], 10_000).await;
    let cid = seed_chat(&r, 30, 40);
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"auto_compact": false, "compact_keep": 4}))).await;
    let (_, v) = r.ask(json!({"chat_id": cid, "text": "And the dock fees?", "window": 8192})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    for _ in 0..100 {
        let (_, p) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
        if p["text"].as_str().is_some_and(|t| t.contains("half")) { break; }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    // the server stops, comes back, and compaction is on again when the GM resumes
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"auto_compact": true}))).await;
    *r.s.pieces.lock().unwrap() = (vec!["and the rest.".into()], 0);
    r.s.queue.lock().unwrap().push_back((vec!["Earlier talk.".into()], 0));
    let (st, resumed) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/resume"), Some(json!({"client_key": "resume-compact"}))).await;
    assert_eq!(st, 200, "{resumed}");
    r.finished(resumed["turn_id"].as_i64().unwrap()).await;
    let msgs = r.chat(cid).await;
    assert!(msgs.iter().any(|m| m["auto_summary"] == true), "{msgs:?}");
    assert!(msgs.iter().any(|m| m["content"] == "And the dock fees?"), "the question stays");
    assert!(msgs.iter().any(|m| m["turn"] == tid), "the cut-off answer stays resumable or finished: {msgs:?}");
}

