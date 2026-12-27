//! Workbench variants: several takes of one answer, chosen and rewritten one at a time (plan D4, AQ-07).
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
            } else if common::prompt_of(&v).contains("THINKING phase") { (vec!["1. The Iron Guild rules the gate [S1].".to_string()], 0) } else { let next = s.queue.lock().unwrap().pop_front(); next.unwrap_or_else(|| s.pieces.lock().unwrap().clone()) };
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

impl Rig {
    /// the answer the mock gives to the next chat request
    fn push(&self, text: &str) {
        self.s.queue.lock().unwrap().push_back((vec![text.to_string()], 0));
    }
    /// the bodies of every chat request the mock saw, in order
    fn seen(&self) -> Vec<Value> {
        self.s.seen.lock().unwrap().clone()
    }
    /// the system text of request i (the gateway sends it as the first message)
    fn sys(&self, i: usize) -> String {
        self.seen().get(i).map(common::prompt_of).unwrap_or_default()
    }
    async fn three(&self) -> (i64, i64, Value) {
        let (st, v) = self.ask(json!({"variants": 3, "client_key": "k1"})).await;
        assert_eq!(st, 200, "{v}");
        let tid = v["turn_id"].as_i64().unwrap();
        let cid = v["chat_id"].as_i64().unwrap();
        let done = self.finished(tid).await;
        (tid, cid, done)
    }
}

const V1: &str = "Label: Steady\nA shield wall at the gate.";
const V2: &str = "Label: Sneaky\nAn ambush in the alley.";
const V3: &str = "Label: Loud\nThe watch is called and bluffed.";

#[tokio::test]
async fn three_variants_are_written_one_after_another_with_rising_temperature() {
    let r = rig("variants_three", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (tid, _cid, done) = r.three().await;
    assert_eq!(done["status"], "done", "{done}");
    let vs = done["variants"].as_array().cloned().unwrap_or_default();
    assert_eq!(vs.len(), 3, "{done}");
    assert_eq!(vs[0]["label"], "Steady");
    assert_eq!(vs[0]["source"], "sequential");
    assert_eq!(vs[1]["label"], "Sneaky");
    assert_eq!(vs[1]["content"], "An ambush in the alley.", "the Label line is not part of the answer");
    assert_eq!(vs[2]["state"], "done");
    let seen = r.seen();
    assert_eq!(seen.len(), 3, "one request per variant");    assert!(!r.sys(0).contains("VARIANT 1 of 3"), "the first take is an ordinary answer");
    assert!(r.sys(1).contains("VARIANT 2 of 3"), "the second is told what the first was");
    assert!(r.sys(1).contains("Steady"));
    assert!(r.sys(2).contains("VARIANT 3 of 3"));
    let temps: Vec<f64> = r.seen().iter().map(|b| b["temperature"].as_f64().unwrap_or(0.0)).collect();
    assert_eq!(temps, vec![0.7, 0.85, 1.0], "each take is sampled looser ({temps:?})");
    let db = r.db();
    let blob: String = db.query_row("SELECT variants_json FROM ai_chat_turns WHERE id=?1", rusqlite::params![tid], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&blob).unwrap().as_array().unwrap().len(), 3, "the tabs are saved with the turn");
    let msgs = r.chat(1).await;
    let last = msgs.iter().rev().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(last["variants"].as_array().unwrap().len(), 3);
    assert_eq!(last["content"], "A shield wall at the gate.", "the bubble shows the first take until one is chosen");
}

#[tokio::test]
async fn a_seed_and_an_explicit_temperature_move_per_variant() {
    let r = rig("variants_seed", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (st, v) = r.ask(json!({"variants": 3, "sampling": {"seed": 10, "temperature": 0.5}})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let seen = r.seen();
    let temps: Vec<f64> = seen.iter().map(|b| b["temperature"].as_f64().unwrap_or(0.0)).collect();
    assert_eq!(temps, vec![0.5, 0.65, 0.8], "they rise from what the GM set ({temps:?})");
    let seeds: Vec<i64> = seen.iter().map(|b| b["seed"].as_i64().unwrap_or(0)).collect();
    assert_eq!(seeds, vec![10, 11, 12]);
}

#[tokio::test]
async fn choosing_a_variant_makes_it_what_the_model_sees_next() {
    let r = rig("variants_choose", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (tid, cid, _) = r.three().await;
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/choose"), Some(json!({"n": 2}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["message"]["content"], "An ambush in the alley.");
    let msgs = r.chat(1).await;
    let last = msgs.iter().rev().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(last["chosen"], 2);
    assert_eq!(last["content"], "An ambush in the alley.");
    // the next question is asked with the chosen take in its history, not the two that were left
    r.push("The guard captain fears the alley.");
    let (st, v2) = r.ask(json!({"text": "And what is its weakness?", "client_key": "k2", "chat_id": cid})).await;
    assert_eq!(st, 200, "{v2}");
    r.finished(v2["turn_id"].as_i64().unwrap()).await;
    let hist = r.seen().last().unwrap()["messages"].to_string();
    assert!(hist.contains("An ambush in the alley"), "{hist}");
    assert!(!hist.contains("shield wall"), "the take that was not chosen is no longer the answer");
}

#[tokio::test]
async fn regenerating_one_variant_replaces_only_that_one() {
    let r = rig("variants_regen", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (tid, _cid, _) = r.three().await;
    r.push("Label: Quieter\nSilent alarms, no watch called.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/3/regenerate"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let new_tid = v["turn_id"].as_i64().unwrap();
    assert_ne!(new_tid, tid);
    let done = r.finished(new_tid).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(r.sys(r.seen().len() - 1).contains("REWRITE ONE ANSWER"), "{:?}", r.seen().last());
    let (_, v) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    let vs = v["variants"].as_array().cloned().unwrap_or_default();
    assert_eq!(vs.len(), 3, "no tab was added");
    assert_eq!(vs[0]["label"], "Steady");
    assert_eq!(vs[1]["content"], "An ambush in the alley.");
    assert_eq!(vs[2]["label"], "Quieter");
    assert_eq!(vs[2]["content"], "Silent alarms, no watch called.");
    // the rewrite is not a message of its own in the chat
    let msgs = r.chat(1).await;
    assert!(!msgs.iter().any(|m| m["turn"] == json!(new_tid)), "{msgs:?}");
    let last = msgs.iter().rev().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!(last["variants"].as_array().unwrap()[2]["label"], "Quieter");
}

#[tokio::test]
async fn inline_variant_sections_become_variants() {
    let answer = "Three ways to hold the gate:\n\n::: variant Wall\nShields locked.\n:::\n\n::: variant Gate\nLet them come in.\n:::\n\nPick one.";
    let r = rig("variants_inline", vec![answer], 0).await;
    let (st, v) = r.ask(json!({"client_key": "ki"})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let vs = done["variants"].as_array().cloned().unwrap_or_default();
    assert_eq!(vs.len(), 2, "{done}");
    assert_eq!(vs[0]["source"], "inline");
    assert_eq!(vs[1]["content"], "Let them come in.");
    assert_eq!(done["message"]["content"], "Three ways to hold the gate:\n\nPick one.");
}

#[tokio::test]
async fn variants_write_no_files_until_one_is_chosen() {
    let r = rig("variants_files", vec![], 0).await;
    let with_file = "Label: Ledger\n```nd-file\n{\"name\":\"guard roster\",\"format\":\"md\",\"body\":\"Two on the wall.\"}\n```";
    r.push(with_file);
    r.push(V2);
    r.push(V3);
    let (tid, _cid, done) = r.three().await;
    assert!(!done["message"]["content"].as_str().unwrap_or("").contains("[[file:"), "no file was made while the GM was choosing");
    let (_, files) = r.call("GET", "/api/ai/projects/11/files", None).await;
    assert_eq!(files["files"].as_array().unwrap().len(), 0, "{files}");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/choose"), Some(json!({"n": 1}))).await;
    assert_eq!(st, 200);
    let (_, files) = r.call("GET", "/api/ai/projects/11/files", None).await;
    assert_eq!(files["files"].as_array().unwrap().len(), 1, "the chosen take writes its file: {files}");
}

#[tokio::test]
async fn a_player_cannot_choose_or_regenerate() {
    let r = rig("variants_access", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (tid, _cid, _) = r.three().await;
    common::add_user(&r.t, 8, "pw@example.test", "player");
    let cookie = common::login(&r.t, "pw@example.test", "pw-pw@example.test").await;
    for path in [format!("/api/ai/projects/11/turns/{tid}/choose"), format!("/api/ai/projects/11/turns/{tid}/variants/1/regenerate")] {
        let (st, _, _) = common::send(&r.t.app, "POST", &path, &cookie, Some(json!({"n": 1})), &[]).await;
        assert_eq!(st.as_u16(), 403, "{path}");
        let (st, _, _) = common::send(&r.t.app, "POST", &path, "", Some(json!({"n": 1})), &[]).await;
        assert_eq!(st.as_u16(), 401, "{path}");
    }
    // a turn of another project is not there
    let (st, _) = r.call("POST", "/api/ai/projects/12/turns/1/choose", Some(json!({"n": 1}))).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn choosing_waits_until_the_takes_are_written() {
    let r = rig("variants_busy", vec!["Label: Slow\nStill writing."], 60_000).await;
    let (_, v) = r.ask(json!({"variants": 2, "client_key": "kb"})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let cid = v["chat_id"].as_i64().unwrap();
    let (st, _) = r.ask(json!({"text": "Second question", "client_key": "kb2", "chat_id": cid})).await;
    assert_eq!(st, 409, "the chat is busy with the takes");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/choose"), Some(json!({"n": 1}))).await;
    assert_eq!(st, 409, "choosing waits for the writing");
    r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
}

#[tokio::test]
async fn a_chat_stats_block_starts_a_run_and_leaves_a_chip() {
    let answer = "Drafting those now.\n\n```nd-stats\n{\"entity_id\": 901, \"tier\": \"2\"}\n```\n";
    let r = rig("chat_stats", vec![answer], 0).await;
    let (st, v) = r.ask(json!({"client_key": "cs1"})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let content = done["message"]["content"].as_str().unwrap_or("").to_string();
    assert!(content.contains("[[stats:") && content.contains("|901]]"), "the block became a chip: {content}");
    assert!(!content.contains("nd-stats"), "the request itself is gone: {content}");
    let db = r.db();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM ai_stat_runs WHERE entity_id=901", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "one draft run was started for that entity");
    // and a block the model made up for an entity of another world is refused in words, not dropped
    let r2 = rig("chat_stats_bad", vec!["```nd-stats\n{\"entity_id\": 9999}\n```"], 0).await;
    let (_, v2) = r2.ask(json!({"client_key": "cs2"})).await;
    let d2 = r2.finished(v2["turn_id"].as_i64().unwrap()).await;
    assert!(d2["message"]["content"].as_str().unwrap_or("").contains("[stats not started"), "{d2}");
}

// ── WB-01: variants and questions in one answer (the owner's "stuck" report) ────────────────────────────────────────

/// The shape of the owner's screenshot: three inline takes, the second one holds its questions as prose.
const SCREENSHOT: &str = "Here are three:\n\n::: variant A\nThe guild is old money.\n:::\n\n::: variant B\nA feud in the harbor.\n\nQuestions:\n1. Who leads the guild?\n2. How dark should it be?\n:::\n\n::: variant C\nA guild of smugglers.\n:::";

#[tokio::test]
async fn repro_inline_variants_with_prose_questions_end_with_a_card() {
    let r = rig("wb01_prose", vec![SCREENSHOT], 0).await;
    let (st, v) = r.ask(json!({"client_key": "w1"})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "waiting", "{done}");
    let vs = done["variants"].as_array().cloned().unwrap_or_default();
    assert_eq!(vs.len(), 3, "{done}");
    assert!(!vs[1]["content"].as_str().unwrap().contains("Questions:"), "the questions left the take: {}", vs[1]);
    let qs = done["ask"]["questions"].as_array().cloned().unwrap_or_default();
    assert_eq!(qs.len(), 3, "the take question and the two prose questions: {done}");
    assert_eq!(qs[0]["id"], "take");
    assert_eq!(qs[0]["options"].as_array().unwrap().len(), 3);
    assert!(qs[1]["question"].as_str().unwrap().contains("Who leads the guild"), "{qs:?}");
    assert!(done["message"]["ask"].is_object() && done["message"]["variants"].is_array(), "the message carries both: {}", done["message"]);
}

#[tokio::test]
async fn repro_variants_and_an_ask_block_after_them_are_both_kept() {
    let a = "Two ways:\n\n::: variant Wall\nShields locked.\n:::\n\n::: variant Gate\nLet them come in.\n:::\n\n```nd-ask\n{\"questions\": [{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How grim should it be?\", \"options\": [{\"label\": \"Grim\"}, {\"label\": \"Light\"}]}]}\n```";
    let r = rig("wb01_block", vec![a], 0).await;
    let (_, v) = r.ask(json!({"client_key": "w2"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let content = done["message"]["content"].as_str().unwrap_or("").to_string();
    assert!(!content.contains("::: variant") && !content.contains(":::"), "no raw markup: {content}");
    assert_eq!(done["status"], "waiting", "{done}");
    assert_eq!(done["variants"].as_array().map(|a| a.len()), Some(2), "{done}");
    let qs = done["ask"]["questions"].as_array().cloned().unwrap_or_default();
    assert_eq!((qs[0]["id"].as_str(), qs[1]["id"].as_str()), (Some("take"), Some("tone")), "{qs:?}");
}

#[tokio::test]
async fn an_ask_block_inside_a_take_is_lifted_out() {
    let a = "::: variant Wall\nShields locked.\n\n```nd-ask\n{\"questions\": [{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How grim should it be?\", \"options\": [\"Grim\", \"Light\"]}]}\n```\n:::\n\n::: variant Gate\nLet them come in.\n:::";
    let r = rig("wb01_inside", vec![a], 0).await;
    let (_, v) = r.ask(json!({"client_key": "w3"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "waiting", "{done}");
    let vs = done["variants"].as_array().cloned().unwrap_or_default();
    assert!(!vs[0]["content"].as_str().unwrap().contains("nd-ask"), "{}", vs[0]);
    assert_eq!(done["ask"]["questions"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn requested_variants_may_ask_when_the_gm_wants_questions() {
    let r = rig("wb01_requested", vec![], 0).await;
    let ask_block = "Label: Wall\nShields locked.\n\n```nd-ask\n{\"questions\": [{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How grim should it be?\", \"options\": [\"Grim\", \"Light\"]}]}\n```";
    r.push(ask_block);
    r.push("Label: Gate\nLet them come in.");
    r.push("Label: Sneak\nOver the wall.");
    let (st, v) = r.ask(json!({"variants": 3, "text": "Give me three takes and задай мне вопросы", "client_key": "w4"})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!r.sys(0).contains("Do not ask the GM questions"), "{}", r.sys(0));
    assert_eq!(done["status"], "waiting", "{done}");
    assert_eq!(done["variants"].as_array().map(|a| a.len()), Some(3));
    assert_eq!(done["ask"]["questions"].as_array().unwrap().len(), 2, "the take question and the lifted one: {done}");
    // without a wish for questions, asking stays off for requested variants
    let r2 = rig("wb01_requested_off", vec![], 0).await;
    r2.push("Label: A1\none");
    r2.push("Label: B1\ntwo");
    let (_, v2) = r2.ask(json!({"variants": 2, "text": "Two takes please", "client_key": "w5"})).await;
    r2.finished(v2["turn_id"].as_i64().unwrap()).await;
    assert!(r2.sys(0).contains("Do not ask the GM questions"));
}

#[tokio::test]
async fn answering_take_b_continues_from_the_whole_of_b() {
    let long_b = format!("{}END-OF-B", "The feud runs deep. ".repeat(60));
    let a = format!("::: variant A\nOld money.\n:::\n\n::: variant B\n{long_b}\n:::\n\n```nd-ask\n{{\"questions\": [{{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How grim should it be?\", \"options\": [\"Grim\", \"Light\"]}}]}}\n```");
    let r = rig("wb01_answer", vec![&a], 0).await;
    let (_, v) = r.ask(json!({"client_key": "w6"})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let done = r.finished(tid).await;
    let take_b = done["ask"]["questions"][0]["options"][1]["label"].as_str().unwrap().to_string();
    assert!(take_b.starts_with('B'), "{take_b}");
    r.push("Continuing with B.");
    let (st, ans) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), Some(json!({"answers": [{"id": "take", "choices": [take_b]}, {"id": "tone", "choices": ["Grim"]}], "client_key": "a1"}))).await;
    assert_eq!(st, 200, "{ans}");
    r.finished(ans["turn_id"].as_i64().unwrap()).await;
    let last = r.seen().last().unwrap()["messages"].to_string();
    assert!(last.contains("Continue from take B"), "{last}");
    assert!(last.contains("END-OF-B"), "the whole of B reaches the model, not its first 600 characters");
    let msgs = r.chat(1).await;
    let m = msgs.iter().find(|m| m["turn"] == json!(tid)).unwrap();
    assert_eq!(m["chosen"], 2, "{m}");
}

#[tokio::test]
async fn letter_labels_are_replaced() {
    let r = rig("wb01_labels", vec!["::: variant A\nThe old guild of the harbor.\n:::\n\n::: variant Вариант 2\n# Smugglers\nA band of thieves.\n:::\n\n::: variant Harbor feud\nWar.\n:::"], 0).await;
    let (_, v) = r.ask(json!({"client_key": "w7"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let labels: Vec<String> = done["variants"].as_array().unwrap().iter().map(|v| v["label"].as_str().unwrap_or("").to_string()).collect();
    assert_eq!(labels, vec!["The old guild of the harbor.", "Smugglers", "Harbor feud"], "{labels:?}");
}

// ── WB-28: paste-ready entity text ─────────────────────────────────────────────────────────────────────────────────

/// What the model wrote for the Arena request: the exact leaks the owner pasted (bold brackets, evidence chips, labels)
const LEAKY: &str = "Here is the text.\n\n```nd-text field: summary\nThe Arena under Lattis **[Proposed]** hosts duels at dusk [S1].\n```\n\n```nd-text field: description\nHow it is **[Proposed]** to operate:**\nThe evidence [S1] states that the pit lies under Lattis. [[S1|Iron Guild]]\n```\n\n```nd-text field: notes\n**[Open]** Who owns the Arena?\n```";

fn system_of(r: &Rig) -> String {
    r.s.seen.lock().unwrap().last().map(common::prompt_of).unwrap_or_default()
}

#[tokio::test]
async fn an_entity_text_request_gets_the_paste_ready_prompt_and_clean_blocks() {
    let r = rig("wb28_paste", vec![LEAKY], 0).await;
    let (_, v) = r.ask(json!({"client_key": "p1", "text": "Write the description of the Arena under Lattis"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(system_of(&r).contains("PASTE-READY ENTITY TEXT"), "the request was recognised without a switch");
    let text = done["text"].as_str().unwrap_or("");
    for leak in ["[Proposed]", "[S1]", "[Open]", "[[", "**"] {
        assert!(!text.contains(leak), "{leak} leaked: {text}");
    }
    assert!(text.contains("hosts duels at dusk.") && text.contains("How it is to operate:") && text.contains("The evidence states that the pit lies under Lattis."), "{text}");
    assert!(text.contains("```nd-text field: notes\nWho owns the Arena?\n```"), "{text}");
}

#[tokio::test]
async fn the_paste_ready_switch_works_both_ways() {
    // a plain question gets no such prompt; the switch turns it on; an explicit false turns it off for an entity request
    let r = rig("wb28_switch", vec!["Fine."], 0).await;
    let (_, v) = r.ask(json!({"client_key": "p2"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!system_of(&r).contains("PASTE-READY"), "a plain question");
    let (_, v) = r.ask(json!({"client_key": "p3", "paste_ready": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(system_of(&r).contains("PASTE-READY"), "the switch");
    let (_, v) = r.ask(json!({"client_key": "p4", "text": "Опиши гильдию воров", "paste_ready": false})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!system_of(&r).contains("PASTE-READY"), "the switch is off");
    let (_, v) = r.ask(json!({"client_key": "p5", "text": "Опиши гильдию воров"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let s = system_of(&r);
    assert!(s.contains("PASTE-READY") && s.contains("language the GM wrote"), "a Russian request is recognised");
}

#[tokio::test]
async fn every_variant_of_an_entity_text_is_clean_and_questions_still_come_first() {
    let take = |l: &str| format!("::: variant {l}\n```nd-text field: summary\nA pit **[Proposed]** under Lattis [S2].\n```\n:::");
    let two = format!("{}\n\n{}", take("Dusk duels"), take("Slave pits"));
    let r = rig("wb28_variants", vec![&two], 0).await;
    let (_, v) = r.ask(json!({"client_key": "p6", "text": "Write the summary of the Arena, give me two variants"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let vs = done["variants"].as_array().unwrap();
    assert_eq!(vs.len(), 2, "{done}");
    for t in vs {
        let c = t["content"].as_str().unwrap();
        assert!(c.contains("A pit under Lattis.") && !c.contains("[Proposed]") && !c.contains("[S2]"), "{c}");
    }
    // the model asks first, then writes: the card still parks the turn
    let ask = "```nd-ask\n{\"questions\":[{\"id\":\"tone\",\"header\":\"Tone\",\"question\":\"How dark should the Arena be?\",\"options\":[{\"label\":\"Grim\",\"description\":\"\"},{\"label\":\"Showy\",\"description\":\"\"}]}]}\n```";
    let r2 = rig("wb28_ask", vec![ask], 0).await;
    let (_, v) = r2.ask(json!({"client_key": "p7", "text": "Write the description of the Arena"})).await;
    let done = r2.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "waiting", "{done}");
}

// ── WB-29: the chat never stops working after a question card ─────────────────────────────────────────────────────

const TWO_QUESTIONS: &str = "Two things first.\n```nd-ask\n{\"questions\": [{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How grim should it be?\", \"options\": [\"Grim\", \"Light\"]}, {\"id\": \"size\", \"header\": \"Size\", \"question\": \"How big is the guild?\", \"options\": [\"Small\", \"Large\"]}]}\n```";

/// a turn parked on a card: (turn id, chat id)
async fn parked(r: &Rig, key: &str) -> (i64, i64) {
    let (_, v) = r.ask(json!({"client_key": key})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let done = r.finished(tid).await;
    assert_eq!(done["status"], "waiting", "{done}");
    (tid, v["chat_id"].as_i64().unwrap())
}

#[tokio::test]
async fn repro_a_partly_answered_card_can_still_be_sent() {
    // the owner's "I could not answer": every question was mandatory, and the refusal showed only in a small line under the composer
    let r = rig("wb29_partial", vec![TWO_QUESTIONS], 0).await;
    let (tid, _) = parked(&r, "c1").await;
    r.push("Going on.");
    let (st, ans) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), Some(json!({"answers": [{"id": "tone", "choices": ["Grim"]}], "client_key": "a1"}))).await;
    assert_eq!(st, 200, "a half answered card is still an answer: {ans}");
    r.finished(ans["turn_id"].as_i64().unwrap()).await;
    let last = r.seen().last().unwrap()["messages"].to_string();
    assert!(last.contains("Grim") && last.contains("How big is the guild?") && last.contains("decide yourself"), "the model is told what was left open: {last}");
    // nothing answered and no note is still refused, in words
    let r2 = rig("wb29_empty", vec![TWO_QUESTIONS], 0).await;
    let (tid2, _) = parked(&r2, "c2").await;
    let (st, ans) = r2.call("POST", &format!("/api/ai/projects/11/turns/{tid2}/answer"), Some(json!({"answers": [], "client_key": "a2"}))).await;
    assert_eq!(st, 422, "{ans}");
    assert!(ans["detail"].as_str().unwrap().contains("skip"), "{ans}");
}

#[tokio::test]
async fn repro_a_card_the_server_no_longer_waits_for_does_not_stay_open_in_the_chat() {
    let r = rig("wb29_stale", vec![TWO_QUESTIONS], 0).await;
    let (tid, cid) = parked(&r, "c3").await;
    // the turn row moved on (a restart, another tab, an old build) but the saved chat still shows the card as waiting
    {
        let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
        db.execute("UPDATE ai_chat_turns SET status='cancelled' WHERE id=?1", [tid]).unwrap();
        db.execute("UPDATE ai_asks SET status='cancelled' WHERE turn_id=?1", [tid]).unwrap();
    }
    let msgs = r.chat(cid).await;
    let m = msgs.iter().find(|m| m["turn"] == json!(tid)).unwrap();
    assert_ne!(m["state"], "waiting", "the page would show a card that can never be answered: {m}");
    assert_ne!(m["ask"]["status"], "waiting", "{m}");
    // and answering it says what happened instead of wedging
    let (st, ans) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({"client_key": "s1"}))).await;
    assert_eq!(st, 409, "{ans}");
    assert!(ans["detail"].as_str().unwrap().len() > 10);
}

#[tokio::test]
async fn a_new_message_while_a_card_is_open_supersedes_it_and_the_chat_goes_on() {
    let r = rig("wb29_supersede", vec![TWO_QUESTIONS], 0).await;
    let (tid, cid) = parked(&r, "c4").await;
    r.push("The north gate is held by the guild.");
    let (st, v) = r.ask(json!({"client_key": "c5", "chat_id": cid, "text": "Never mind, who holds the gate?"})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let msgs = r.chat(cid).await;
    let old = msgs.iter().find(|m| m["turn"] == json!(tid)).unwrap();
    assert_eq!(old["state"], "superseded", "{old}");
    // the old card answered late: a clean 409, and the turn row says superseded
    let (st, ans) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), Some(json!({"answers": [{"id": "tone", "choices": ["Grim"]}], "client_key": "a9"}))).await;
    assert_eq!(st, 409, "{ans}");
    let (_, t) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(t["status"], "superseded");
}

#[tokio::test]
async fn dismissing_a_card_frees_the_chat() {
    let r = rig("wb29_dismiss", vec![TWO_QUESTIONS], 0).await;
    let (tid, cid) = parked(&r, "c6").await;
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["status"], "cancelled");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.iter().find(|m| m["turn"] == json!(tid)).unwrap()["state"], "cancelled");
    r.push("Fine.");
    let (st, v) = r.ask(json!({"client_key": "c7", "chat_id": cid, "text": "Carry on"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.finished(v["turn_id"].as_i64().unwrap()).await["status"], "done");
}

#[tokio::test]
async fn a_waiting_card_survives_a_restart_and_can_be_skipped() {
    let r = rig("wb29_restart", vec![TWO_QUESTIONS], 0).await;
    let (tid, cid) = parked(&r, "c8").await;
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let (_, t) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(t["status"], "waiting", "{t}");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.iter().find(|m| m["turn"] == json!(tid)).unwrap()["state"], "waiting");
    r.push("Decided myself.");
    let (st, ans) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({"client_key": "s2"}))).await;
    assert_eq!(st, 200, "{ans}");
    assert_eq!(r.finished(ans["turn_id"].as_i64().unwrap()).await["status"], "done");
    // the same skip sent again (the connection dropped) is the same continuation, not a second one
    let (st, again) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({"client_key": "s2"}))).await;
    assert_eq!(st, 200);
    assert_eq!(again["turn_id"], ans["turn_id"]);
}

#[tokio::test]
async fn variant_mode_stages_only_the_chosen_variant() {
    let r = rig("variants_drafts", vec![], 0).await;
    let take = |n: &str| format!("Label: {n}\n```nd-draft\n{{\"kind\":\"character\",\"name\":\"{n} smith\",\"summary\":\"A smith\"}}\n```");
    r.push(&take("Steady"));
    r.push(&take("Sneaky"));
    r.push(&take("Loud"));
    let (st, v) = r.ask(json!({"variants": 3, "client_key": "kd", "create": true})).await;
    assert_eq!(st, 200, "{v}");
    let tid = v["turn_id"].as_i64().unwrap();
    r.finished(tid).await;
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    assert_eq!(ch["changes"].as_array().unwrap().len(), 0, "nothing is staged while the GM is choosing: {ch}");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/choose"), Some(json!({"n": 2}))).await;
    assert_eq!(st, 200);
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    let list = ch["changes"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{ch}");
    assert_eq!(list[0]["payload"]["name"], "Sneaky smith");
}

// ── WB-20: takes of one entity are cards; staged by hand, singly or mixed ─────────────────────────────────────────────────

fn entity_take(name: &str, summary: &str, secrets: &str) -> String {
    format!("```nd-draft\n{{\"kind\":\"character\",\"name\":\"{name}\",\"summary\":\"{summary}\",\"body\":\"{name} keeps the docks.\",\"tags\":[\"harbour\"],\"secrets\":\"{secrets}\"}}\n```")
}

async fn three_takes(name: &str) -> (Rig, i64) {
    let r = rig(name, vec![], 0).await;
    r.push(&entity_take("Hale Orrin", "Gruff harbour master.", "Takes bribes."));
    r.push(&entity_take("Sera Vane", "Warm harbour master.", "Smuggles quietly."));
    r.push(&entity_take("Tobias Quill", "Anxious harbour master.", "Owes the guild."));
    let (st, v) = r.ask(json!({"text": "make a harbour master", "variants": 3, "client_key": "k1", "create": true})).await;
    assert_eq!(st, 200, "{v}");
    let tid = v["turn_id"].as_i64().unwrap();
    r.finished(tid).await;
    (r, tid)
}

#[tokio::test]
async fn three_entity_takes_are_cards_with_different_names() {
    let (r, tid) = three_takes("take_cards").await;
    let (_, t) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    let vs = t["variants"].as_array().unwrap();
    assert_eq!(vs.len(), 3, "{t}");
    let names: Vec<&str> = vs.iter().map(|v| v["draft"]["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Hale Orrin", "Sera Vane", "Tobias Quill"]);
    assert_eq!(vs[1]["label"], "Sera Vane");
    assert_eq!(vs[1]["source"], "create");
    assert!(vs[1]["content"].as_str().unwrap().contains("Warm harbour master.") && !vs[1]["content"].as_str().unwrap().contains("nd-draft"));
    assert_eq!(vs[1]["draft"]["secrets"], "Smuggles quietly.", "GM-only text is kept on the take");
    // the later takes were told not to reuse the earlier names
    let seen = r.seen();
    let sys = common::prompt_of(seen.last().unwrap());
    assert!(sys.contains("Hale Orrin") && sys.contains("Sera Vane") && sys.contains("do not reuse a name"), "{sys}");
    // nothing is staged until the GM says so
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    assert_eq!(ch["changes"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn staging_two_takes_makes_two_drafts() {
    let (r, tid) = three_takes("take_stage").await;
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/stage"), Some(json!({"picks": [1, 3], "edits": {"3": {"summary": "Edited summary."}}}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["staged"].as_array().unwrap().len(), 2, "{v}");
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    let list = ch["changes"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    assert!(list.iter().any(|c| c["payload"]["name"] == "Tobias Quill" && c["payload"]["summary"] == "Edited summary."), "{ch}");
    // the same take again changes nothing, and a bad pick is refused
    let (_, again) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/stage"), Some(json!({"picks": [1]}))).await;
    assert_eq!(again["staged"].as_array().unwrap().len(), 1);
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    assert_eq!(ch["changes"].as_array().unwrap().len(), 2, "staging the same take twice adds no second draft");
    for bad in [json!({"picks": []}), json!({"picks": [9]}), json!({})] {
        let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/stage"), Some(bad)).await;
        assert_eq!(st, 400);
    }
    let (st, _) = r.call("POST", "/api/ai/projects/11/turns/99999/variants/stage", Some(json!({"picks": [1]}))).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn mix_builds_one_draft_from_three_takes() {
    let (r, tid) = three_takes("take_mix").await;
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/mix"), Some(json!({"fields": {"name": 2, "summary": 1, "secrets": 3}}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    let list = ch["changes"].as_array().unwrap();
    assert_eq!(list.len(), 1, "{ch}");
    let p = &list[0]["payload"];
    assert_eq!((p["name"].as_str(), p["summary"].as_str()), (Some("Sera Vane"), Some("Gruff harbour master.")));
    assert!(p["body"].as_str().unwrap().contains("Hale Orrin"), "an unnamed field comes from the first take: {p}");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/mix"), Some(json!({"fields": {"colour": 1}}))).await;
    assert_eq!(st, 400);
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/mix"), Some(json!({"fields": {}}))).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn a_failed_take_does_not_stop_the_others_and_players_are_refused() {
    let r = rig("take_fail", vec![], 0).await;
    r.push(&entity_take("Hale Orrin", "Gruff.", ""));
    r.push("I could not decide on anyone.");
    r.push(&entity_take("Tobias Quill", "Anxious.", ""));
    let (_, v) = r.ask(json!({"text": "make a harbour master", "variants": 3, "client_key": "k2", "create": true})).await;
    let tid = v["turn_id"].as_i64().unwrap();
    let t = r.finished(tid).await;
    let vs = t["variants"].as_array().unwrap();
    assert_eq!(vs.iter().map(|x| x["state"].as_str().unwrap()).collect::<Vec<_>>(), vec!["done", "error", "done"], "{t}");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/stage"), Some(json!({"picks": [2]}))).await;
    assert_eq!(st, 400, "a take without an entity cannot be staged");
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for tail in ["variants/stage", "variants/mix"] {
        let (st, _, _) = common::send(&r.t.app, "POST", &format!("/api/ai/projects/11/turns/{tid}/{tail}"), &cookie, Some(json!({"picks": [1], "fields": {"name": 1}})), &[]).await;
        assert_eq!(st.as_u16(), 403);
    }
}

// ── WB-25: edit a take, hint presets ───────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn choosing_with_an_edit_keeps_the_edit() {
    let r = rig("variants_edit", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (tid, cid, _) = r.three().await;
    let edited = "An ambush in the alley, polished.\n\n```nd-file\n{\"name\":\"alley plan\",\"format\":\"md\",\"body\":\"Two on the roof.\"}\n```";
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/choose"), Some(json!({"n": 2, "content": edited}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["message"]["content"].as_str().unwrap().starts_with("An ambush in the alley, polished."), "{v}");
    assert!(!v["message"]["content"].as_str().unwrap().contains("An ambush in the alley."), "the original wording is gone: {v}");
    // the blocks of the edited text ran (it is what the GM chose)
    let (_, files) = r.call("GET", "/api/ai/projects/11/files", None).await;
    assert_eq!(files["files"].as_array().unwrap().len(), 1, "{files}");
    // the tab and the saved message carry the edit, marked
    let (_, t) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    let vs = t["variants"].as_array().unwrap();
    assert_eq!(vs[1]["edited"], json!(true));
    assert!(vs[1]["content"].as_str().unwrap().starts_with("An ambush in the alley, polished."));
    assert!(vs[0].get("edited").is_none(), "the other takes are as they were");
    let msgs = r.chat(cid).await;
    let last = msgs.iter().rev().find(|m| m["role"] == "assistant").unwrap();
    assert_eq!((last["chosen"].clone(), last["variants"][1]["edited"].clone()), (json!(2), json!(true)));
    // the next question is asked with the edit in its history
    r.push("The captain fears the roof.");
    let (_, v2) = r.ask(json!({"text": "And its weakness?", "client_key": "k2", "chat_id": cid})).await;
    r.finished(v2["turn_id"].as_i64().unwrap()).await;
    let hist = r.seen().last().unwrap()["messages"].to_string();
    assert!(hist.contains("polished") && !hist.contains("shield wall"), "{hist}");
}

#[tokio::test]
async fn an_edit_that_is_too_long_is_refused() {
    let r = rig("variants_edit_long", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (tid, _cid, _) = r.three().await;
    let path = format!("/api/ai/projects/11/turns/{tid}/choose");
    let (st, v) = r.call("POST", &path, Some(json!({"n": 1, "content": "x".repeat(60_001)}))).await;
    assert_eq!(st, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("too long"), "{v}");
    let (st, _) = r.call("POST", &path, Some(json!({"n": 1, "content": "   "}))).await;
    assert_eq!(st, 400, "an empty edit");
    let (st, _) = r.call("POST", &path, Some(json!({"n": 1, "content": 5}))).await;
    assert_eq!(st, 400, "not text");
    // nothing was chosen or changed by the refusals
    let (_, t) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert!(t["variants"].as_array().unwrap().iter().all(|v| v.get("edited").is_none()));
    let msgs = r.chat(1).await;
    assert!(msgs.iter().rev().find(|m| m["role"] == "assistant").unwrap().get("chosen").map_or(true, |c| c.is_null()));
    // exactly the limit is fine
    let (st, _) = r.call("POST", &path, Some(json!({"n": 1, "content": "y".repeat(60_000)}))).await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn a_hint_preset_reaches_every_take_and_a_rewrite() {
    let r = rig("variants_hints", vec![], 0).await;
    r.push(V1);
    r.push(V2);
    r.push(V3);
    let (st, v) = r.ask(json!({"variants": 3, "client_key": "kh", "variant_hints": ["a safe, conventional choice", "a bold choice", "a strange, unexpected choice"]})).await;
    assert_eq!(st, 200, "{v}");
    let tid = v["turn_id"].as_i64().unwrap();
    r.finished(tid).await;
    assert!(r.sys(0).contains("variant 1 of 3: a safe, conventional choice."), "take 1 is told its hint: {}", r.sys(0));
    assert!(r.sys(1).contains("a bold choice") && r.sys(1).contains("VARIANT 2 of 3"), "{}", r.sys(1));
    assert!(r.sys(2).contains("a strange, unexpected choice"), "{}", r.sys(2));
    // a rewrite with a hint
    r.push("Label: Quiet\nNo watch at all.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/variants/3/regenerate"), Some(json!({"hint": "much shorter"}))).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(r.sys(r.seen().len() - 1).contains("Approach for the new version: much shorter."), "{}", r.sys(r.seen().len() - 1));
    // without hints nothing is added to the first take
    r.push(V1);
    r.push(V2);
    let (_, v) = r.ask(json!({"variants": 2, "client_key": "kh2"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let n = r.seen().len();
    assert!(!r.sys(n - 2).contains("variant 1 of 2:"), "{}", r.sys(n - 2));
}

// ── WB-41 / WB-42: markdown layout per kind, format choice, creativity, length ─────────────────────────────────

fn body_of(r: &Rig) -> Value {
    r.s.seen.lock().unwrap().last().cloned().unwrap_or(Value::Null)
}

#[tokio::test]
async fn the_prompt_carries_the_layout_for_the_kind_and_the_syntax_the_page_renders() {
    for (text, want, not) in [
        ("Write the description of the Barracks location", "## What the place holds", "## Steps"),
        ("Опиши гильдию воров", "## Что держит фракция", "## Lair and signs"),
        ("Describe a character: the ferryman Orrin", "## Manner and look", "## What the faction holds"),
        ("Write the description of a quest to find the courier", "## Steps", "## What the faction holds"),
    ] {
        let r = rig("wb41_kind", vec!["Fine."], 0).await;
        let (_, v) = r.ask(json!({"client_key": "k1", "text": text})).await;
        r.finished(v["turn_id"].as_i64().unwrap()).await;
        let s = system_of(&r);
        assert!(s.contains("DESCRIPTION FORMAT (markdown") && s.contains("the page links them by itself") && s.contains("Not allowed: HTML, code fences, [[links]]"), "{text}: {s}");
        assert!(s.contains(want) && !s.contains(not), "{text}: wanted {want:?}");
        assert!(s.contains("No notes on what you invented or kept."), "{text}");
    }
}

#[tokio::test]
async fn the_format_choice_and_a_picked_kind_change_the_layout() {
    let r = rig("wb41_format", vec!["Fine."], 0).await;
    let (_, v) = r.ask(json!({"client_key": "f1", "text": "Write the description of the Arena", "paste_format": "plain"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let s = system_of(&r);
    assert!(s.contains("plain prose in short paragraphs") && !s.contains("## Overview"), "{s}");
    let (_, v) = r.ask(json!({"client_key": "f2", "text": "Write the description of the Arena", "paste_format": "short"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let s = system_of(&r);
    assert!(s.contains("DESCRIPTION FORMAT: short") && !s.contains("## Overview"));
    // a picked kind beats the words of the request; an unknown format is the structured default
    let (_, v) = r.ask(json!({"client_key": "f3", "text": "Write the description of the Arena", "paste_kind": "creature", "paste_format": "bogus"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(system_of(&r).contains("## Lair and signs"));
    // no skeleton on a turn that is not paste-ready
    let (_, v) = r.ask(json!({"client_key": "f4"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!system_of(&r).contains("DESCRIPTION FORMAT"));
}

#[tokio::test]
async fn creativity_changes_the_prompt_and_nudges_the_temperature_below_the_gms_own() {
    let r = rig("wb42_creativity", vec!["Fine."], 0).await;
    for (level, words) in [("lore", "stick to the lore"), ("gaps", "fill small gaps"), ("inventive", "be inventive"), ("wild", "go wild"), ("nonsense", "fill small gaps")] {
        let (_, v) = r.ask(json!({"client_key": format!("c-{level}"), "paste_ready": true, "creativity": level})).await;
        r.finished(v["turn_id"].as_i64().unwrap()).await;
        assert!(system_of(&r).contains(words), "{level}");
    }
    let (_, v) = r.ask(json!({"client_key": "c-lore-t", "paste_ready": true, "creativity": "lore"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let t = body_of(&r)["temperature"].as_f64().unwrap();
    let (_, v) = r.ask(json!({"client_key": "c-gaps-t", "paste_ready": true, "creativity": "gaps"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let base = body_of(&r)["temperature"].as_f64().unwrap_or(1.0);
    assert!(t < base, "lore runs cooler ({t} < {base})");
    // the GM's explicit temperature is never changed
    let (_, v) = r.ask(json!({"client_key": "c-exp", "paste_ready": true, "creativity": "wild", "sampling": {"temperature": 0.9}})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(body_of(&r)["temperature"].as_f64(), Some(0.9));
    // a plain question is not touched at all
    let (_, v) = r.ask(json!({"client_key": "c-plain", "creativity": "wild"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!system_of(&r).contains("HOW MUCH TO ADD"));
}

#[tokio::test]
async fn a_length_target_reaches_the_prompt_and_the_output_budget() {
    let r = rig("wb42_length", vec!["Fine."], 0).await;
    let (_, v) = r.ask(json!({"client_key": "l1", "paste_ready": true, "length_words": 600})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(system_of(&r).contains("about 600 words"), "{}", system_of(&r));
    let mt = body_of(&r)["max_tokens"].as_i64().unwrap_or(0);
    assert!(mt >= 600 * 133 / 100, "the budget covers the target: {mt}");
    // (LM-06) a turn that thinks gets the room for the thought on top of the length's own budget, never instead of it
    let (_, v) = r.ask(json!({"client_key": "l1t", "paste_ready": true, "length_words": 600, "think": "high", "native": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let thinking = body_of(&r)["max_tokens"].as_i64().unwrap_or(0);
    assert!(thinking >= mt + 4_096, "{thinking} vs {mt}");
    let (_, v) = r.ask(json!({"client_key": "l2", "paste_ready": true, "length_words": 3})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(system_of(&r).contains("about 10 words") || system_of(&r).contains("tagline"), "clamped up to 10 words");
    let (_, v) = r.ask(json!({"client_key": "l3", "paste_ready": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!system_of(&r).contains("LENGTH:"));
}

/// The owner asked for an image prompt and was offered a "Karlund · possible duplicate · Create" card: a prompt is not an entry, whatever the model writes and
/// whatever the ✨ Create switch says.
#[tokio::test]
async fn a_request_for_an_image_prompt_never_stages_a_draft() {
    const ANSWER: &str = "```text\nA city climbing into the sky, level upon level.\n```\n```nd-draft\n{\"kind\":\"location\",\"name\":\"Karlund\",\"body\":\"A city.\"}\n```";
    const ASK: &str = "give me krea 2 prompt of Karlund, but make it a city that grows by levels into sky";
    for (name, extra) in [("prompt_plain", json!({"text": ASK})), ("prompt_toggled", json!({"text": ASK, "create": true, "paste_ready": true}))] {
        let r = rig(name, vec![ANSWER], 0).await;
        let mut body = json!({"client_key": "k1"});
        for (k, v) in extra.as_object().unwrap() { body[k] = v.clone(); }
        let (st, v) = r.ask(body).await;
        assert!(st == 200 || st == 202, "{st} {v}");
        let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
        let text = done["text"].as_str().unwrap_or("");
        assert!(!text.contains("[[draft:") && text.contains("level upon level"), "{name}: {done}");
        let asked = system_of(&r);
        assert!(!asked.contains("MAKING ENTITIES") && !asked.contains("PASTE-READY"), "{name}: {asked}");
        let drafts: i64 = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap().query_row("SELECT COUNT(*) FROM ai_project_changes", [], |x| x.get(0)).unwrap();
        assert_eq!(drafts, 0, "{name}");
    }
}

/// The text the owner was shown ended in the model's own notes; the description keeps only itself, and the GM's notes block keeps what it says.
#[tokio::test]
async fn a_models_report_on_its_own_work_is_not_part_of_the_description() {
    const ANSWER: &str = "```nd-text field: description\n# Karlund\n*A city.*\n\n## Situation\nIt grows.\n\n[gmonly]\ninvented: the mayor; kept: the harbour; deliberately absent: dates\n[/gmonly]\n```";
    let r = rig("self_report", vec![ANSWER], 0).await;
    let (_, v) = r.ask(json!({"client_key": "k1", "text": "Describe the city Karlund"})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    let text = done["text"].as_str().unwrap_or("");
    assert!(text.contains("It grows.\n```") && !text.contains("invented") && !text.contains("gmonly"), "{done}");
}
