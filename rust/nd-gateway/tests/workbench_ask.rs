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
            } else if common::prompt_of(&v).contains("THINKING phase") { (vec!["1. The Iron Guild rules the gate [S1].".to_string()], 0) } else { let next = s.queue.lock().unwrap().pop_front(); next.unwrap_or_else(|| s.pieces.lock().unwrap().clone()) };
            // a request that is not streamed (the repair of a broken question block, the "Ask me first" questions) is answered as plain JSON
            if !v["stream"].as_bool().unwrap_or(false) {
                if let Some(thought) = pieces.concat().strip_prefix("REASONING:") {
                    return json_reply(200, json!({"choices": [{"message": {"content": "", "reasoning_content": thought}, "finish_reason": "stop"}]}));
                }
                return json_reply(200, json!({"choices": [{"message": {"content": pieces.concat()}}]}));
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
    // (WB-29) turn 5 has no row on the server, so its card could never be answered: the chat shows it as cancelled instead of waiting
    assert_eq!(msgs[1]["state"], "cancelled");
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

/// the system prompt of the last chat request the model saw
fn last_system(r: &Rig) -> String {
    common::prompt_of(r.s.seen.lock().unwrap().last().unwrap())
}

async fn set(r: &Rig, body: Value) {
    let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(body)).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn the_ask_text_follows_the_project_setting() {
    let r = rig("ask_text", vec!["Fine."], 0).await;
    // the shipped default: ask when needed, two rounds
    let (_, v) = r.ask(json!({})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let sys = last_system(&r);
    assert!(sys.contains("```nd-ask") && !sys.contains("Do not ask the GM questions"), "{sys}");
    assert!(sys.contains("::: variant"), "inline variants are on by default");
    set(&r, json!({"ask_mode": "never", "inline_variants": false})).await;
    let (_, v) = r.ask(json!({})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let sys = last_system(&r);
    assert!(sys.contains("Do not ask the GM questions") && !sys.contains("```nd-ask") && !sys.contains("::: variant"), "{sys}");
    set(&r, json!({"ask_mode": "creation"})).await;
    let (_, v) = r.ask(json!({})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(last_system(&r).contains("asks before creating"));
    // no rounds left: the same as never
    set(&r, json!({"ask_mode": "when_needed", "max_asks": 0})).await;
    let (_, v) = r.ask(json!({})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(last_system(&r).contains("Do not ask the GM questions"));
}

// ── "Ask me first": a card whatever the model does (Qwen3.8 27B answered straight away) ─────────────────────────────────────

const QWEN38: &str = "unsloth/Qwen3.8-27B-GGUF";
const DIRECT: &str = "The north gate belongs to the Iron Guild, and has for thirty years.";
const GOOD: &str = "{\"questions\": [{\"question\": \"Which side of the gate matters?\", \"options\": [{\"label\": \"Its tax\", \"description\": \"\"}, {\"label\": \"Its guard\", \"description\": \"\"}]}]}";

async fn qwen(name: &str) -> Rig {
    let r = rig(name, vec![DIRECT], 0).await;
    r.db().execute("UPDATE app_settings SET llm_model=?1", [QWEN38]).unwrap();
    r
}

fn requests(r: &Rig) -> Vec<Value> {
    r.s.seen.lock().unwrap().clone()
}

#[tokio::test]
async fn ask_me_first_asks_in_a_request_of_its_own() {
    let r = qwen("first_own").await;
    r.queue(GOOD);
    let (tid, _, v) = r.asked(json!({"ask_first": true, "think": "high"})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["message"]["content"], "Before I write, a few questions:");
    assert_eq!(v["ask"]["questions"][0]["question"], "Which side of the gate matters?");
    let seen = requests(&r);
    assert_eq!(seen.len(), 1, "one small request, no answer written first");
    let body = &seen[0];
    assert_eq!(body["model"], QWEN38);
    assert!(body["response_format"].is_object(), "{body}");
    assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false, "{body}");
    // room for a model that thinks however it is asked: 900 tokens ran out before the first question
    assert!(body["max_tokens"].as_i64().unwrap() >= 4000, "{body}");
    let text = common::prompt_of(body);
    assert!(text.contains("Who rules the north gate?") && text.contains("The Iron Guild rules the north gate"), "the request and what the world says: {text}");
    // the answer is written once the card is answered, and it is not asked again
    let (st, a) = r.answer(tid, json!({"answers": [{"id": v["ask"]["questions"][0]["id"], "choices": ["Its tax"]}]})).await;
    assert_eq!(st, 200, "{a}");
    let done = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["message"]["content"], DIRECT);
    // asking the answer again, with the box still ticked, writes it again: no second card
    let (st, a) = r.call("POST", "/api/ai/projects/11/turns", Some(json!({"chat_id": a["chat_id"], "regenerate": true, "ask_first": true, "think": "off", "tier": "off", "system_template": "GM"}))).await;
    assert_eq!(st, 200, "{a}");
    let done = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
}

#[tokio::test]
async fn ask_me_first_has_a_card_even_when_the_model_gives_none() {
    for (name, first, second) in [
        ("direct", DIRECT, DIRECT),
        ("thought_only", "REASONING:```nd-ask\n{\"questions\":[]}\n```", "REASONING:Q: never shown"),
        ("malformed", "{\"questions\": [{\"question\": \"Which", "```nd-ask\n{oops\n```"),
        ("empty", "", ""),
    ] {
        let r = qwen(&format!("first_{name}")).await;
        r.queue(first);
        r.queue(second);
        let (_, _, v) = r.asked(json!({"ask_first": true})).await;
        assert_eq!(v["status"], "waiting", "{name}: {v}");
        assert_eq!(v["message"]["content"], "The AI's own questions could not be used, so these are general ones:", "{name}");
        let q = v["ask"]["questions"].as_array().unwrap();
        assert_eq!(q.len(), 3, "{name}: {v}");
        assert!(q.iter().all(|q| q["options"].as_array().unwrap().len() == 4 && !q["id"].as_str().unwrap().is_empty()), "{name}: {v}");
        assert!(!v.to_string().contains("Iron Guild, and has"), "{name}: nothing is answered before the card");
        assert!(v.to_string().contains("The model gave no usable questions ("), "{name}: it says why: {v}");
    }
}

#[tokio::test]
async fn questions_written_as_lines_are_read() {
    let r = qwen("first_lines").await;
    r.queue("Sure! I'd like to know a few things.");
    r.queue("Q: Whose side is the gate on?\n* The Guild\n- The city");
    let (_, _, v) = r.asked(json!({"ask_first": true, "text": "Расскажи о воротах"})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["ask"]["questions"][0]["question"], "Whose side is the gate on?");
    assert_eq!(v["message"]["content"], "Сначала несколько вопросов:");
}

#[tokio::test]
async fn ask_me_first_wins_over_a_project_that_does_not_ask_and_applies_once() {
    let r = qwen("first_never").await;
    for settings in [json!({"ask_mode": "never"}), json!({"ask_mode": "assume"}), json!({"ask_mode": "when_needed", "max_asks": 0})] {
        set(&r, settings.clone()).await;
        r.queue(GOOD);
        let (_, _, v) = r.asked(json!({"ask_first": true})).await;
        assert_eq!(v["status"], "waiting", "{settings}: {v}");
    }
    let (_, v) = r.ask(json!({})).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "it applies to one message only: {done}");
}

#[tokio::test]
async fn wb_settings_keeps_and_checks_the_ask_settings() {
    let r = rig("ask_settings", vec!["x"], 0).await;
    let (st, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(st, 200);
    assert_eq!(v["settings"]["ask_mode"], "when_needed");
    assert_eq!(v["settings"]["max_asks"], 2);
    assert_eq!(v["settings"]["variants"], 1);
    assert_eq!(v["settings"]["inline_variants"], true);
    for bad in [json!({"ask_mode": "sometimes"}), json!({"max_asks": 9}), json!({"variants": 7}), json!({"inline_variants": "yes"})] {
        let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(bad.clone())).await;
        assert_eq!(st, 422, "{bad}");
    }
    let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"ask_mode": "creation", "max_asks": 3, "variants": 3, "inline_variants": false}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!((v["settings"]["ask_mode"].as_str(), v["settings"]["max_asks"].as_i64(), v["settings"]["variants"].as_i64(), v["settings"]["inline_variants"].as_bool()), (Some("creation"), Some(3), Some(3), Some(false)));
    // the sampling saved earlier is not lost by saving these
    let (_, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"temperature": 0.5}}))).await;
    let (_, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"max_asks": 1}))).await;
    assert_eq!(v["settings"]["sampling"]["temperature"], 0.5);
    assert_eq!(v["settings"]["ask_mode"], "creation");
}

// ── the question flow ─────────────────────────────────────────────────────────────────────────────────────────────

const ASKING: &str = "I need two choices.\n```nd-ask\n{\"questions\": [{\"id\": \"tier\", \"header\": \"Tier\", \"question\": \"Which tier should this enemy be built for?\", \"options\": [{\"label\": \"Tier 1\", \"description\": \"Street level\"}, {\"label\": \"Tier 2\", \"description\": \"Veterans\"}]}, {\"id\": \"role\", \"header\": \"Role\", \"question\": \"What is its job in the fight?\", \"multi\": true, \"options\": [{\"label\": \"Bruiser\", \"description\": \"Soaks hits\"}, {\"label\": \"Sniper\", \"description\": \"Range\"}]}], \"reason\": \"The rules define tiers.\"}\n```";

fn answers() -> Value {
    json!({"answers": [{"id": "tier", "choices": ["Tier 2"], "other": ""}, {"id": "role", "choices": ["Sniper"], "other": "and it poisons"}], "note": "keep it short"})
}

impl Rig {
    fn queue(&self, text: &str) {
        self.s.queue.lock().unwrap().push_back((vec![text.to_string()], 0));
    }
    /// ask a question and wait until the turn has left `running`
    async fn asked(&self, extra: Value) -> (i64, i64, Value) {
        let (st, v) = self.ask(extra).await;
        assert_eq!(st, 200, "{v}");
        let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
        let done = self.finished(tid).await;
        (tid, cid, done)
    }
    async fn answer(&self, tid: i64, body: Value) -> (u16, Value) {
        self.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), Some(body)).await
    }
}

#[tokio::test]
async fn an_answer_that_asks_ends_waiting_and_the_chat_keeps_the_questions() {
    let r = rig("ask_waiting", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["message"]["state"], "waiting");
    assert_eq!(v["message"]["content"], "I need two choices.", "the content is the preface, not the JSON");
    assert_eq!(v["ask"]["questions"].as_array().unwrap().len(), 2);
    assert_eq!(v["message"]["ask"]["status"], "waiting");
    let status: String = r.db().query_row("SELECT status FROM ai_asks WHERE turn_id=?1", [tid], |x| x.get(0)).unwrap();
    assert_eq!(status, "waiting");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["state"], "waiting");
    assert_eq!(msgs[1]["ask"]["questions"][1]["multi"], true);
    assert_eq!(msgs[1]["content"], "I need two choices.");
}

#[tokio::test]
async fn a_waiting_question_survives_the_restart_sweep() {
    let r = rig("ask_sweep", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let (_, v) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(v["status"], "waiting");
    assert_eq!(v["ask"]["questions"][0]["id"], "tier");
    assert_eq!(r.chat(cid).await[1]["state"], "waiting");
    // and it can still be answered afterwards
    r.queue("Built for tier 2.");
    let (st, v) = r.answer(tid, answers()).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn answering_continues_the_chat_and_the_model_sees_the_answers() {
    let r = rig("ask_answer", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({"ask_first": true, "think": "off"})).await;
    r.queue("A tier 2 sniper, as asked.");
    let (st, v) = r.answer(tid, answers()).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["chat_id"], cid);
    let next = v["turn_id"].as_i64().unwrap();
    let done = r.finished(next).await;
    assert_eq!(done["status"], "done", "{done}");
    // the model's last request: the answers as a user message, and its own earlier question in the history
    let seen = r.s.seen.lock().unwrap().clone();
    let last = seen.last().unwrap()["messages"].as_array().unwrap().clone();
    let user = last.last().unwrap();
    assert_eq!(user["role"], "user");
    let text = user["content"].as_str().unwrap();
    assert!(text.contains("My answers to your questions") && text.contains("Tier 2") && text.contains("Other: \"and it poisons\""), "{text}");
    let earlier = last.iter().find(|m| m["role"] == "assistant").unwrap()["content"].as_str().unwrap().to_string();
    assert!(earlier.contains("Which tier should this enemy be built for?") && earlier.contains("Tier 1"), "{earlier}");
    // the continuation keeps the options of the first turn: "Ask me first" was for that message only
    assert!(!seen.last().unwrap()["messages"][0]["content"].as_str().unwrap().contains("clarifying questions first"));
    // the chat: question, answered card, answers, answer
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 4, "{msgs:?}");
    assert_eq!(msgs[1]["state"], "answered");
    assert_eq!(msgs[1]["ask"]["status"], "answered");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["answers"]["items"][0]["choices"][0], "Tier 2");
    assert_eq!(msgs[3]["content"], "A tier 2 sniper, as asked.");
    assert_eq!(msgs[3]["state"], "done");
    let (kind, parent): (String, i64) = r.db().query_row("SELECT kind, parent_id FROM ai_chat_turns WHERE id=?1", [next], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((kind.as_str(), parent), ("answer", tid));
}

#[tokio::test]
async fn answering_twice_is_refused() {
    let r = rig("ask_twice", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Done.");
    let (st, v) = r.answer(tid, answers()).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let (st, _) = r.answer(tid, answers()).await;
    assert_eq!(st, 409);
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({}))).await;
    assert_eq!(st, 409);
    let (st, _) = r.answer(99999, answers()).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn a_bad_answer_is_refused() {
    let r = rig("ask_bad", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    for bad in [
        json!({"answers": [{"id": "tier", "choices": ["Tier 9"]}, {"id": "role", "choices": ["Sniper"]}]}),
        json!({"answers": [{"id": "tier", "choices": []}, {"id": "role", "choices": []}]}),
        json!({"answers": "no"}),
    ] {
        let (st, _) = r.answer(tid, bad.clone()).await;
        assert_eq!(st, 422, "{bad}");
    }
    let (_, v) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(v["status"], "waiting", "nothing changed");
    assert_eq!(r.chat(cid).await.len(), 2);
}

#[tokio::test]
async fn skip_lets_the_model_decide() {
    let r = rig("ask_skip", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    r.queue("I assumed tier 1.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let last = r.s.seen.lock().unwrap().last().unwrap()["messages"].as_array().unwrap().clone();
    assert!(last.last().unwrap()["content"].as_str().unwrap().contains("Decide yourself"));
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["ask"]["status"], "skipped");
    assert_eq!(msgs[3]["content"], "I assumed tier 1.");
}

#[tokio::test]
async fn a_new_message_supersedes_the_waiting_question() {
    let r = rig("ask_supersede", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    r.queue("Just a plain answer.");
    let (st, v) = r.ask(json!({"chat_id": cid, "text": "Never mind, make it a tavern instead."})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["state"], "superseded");
    assert_eq!(msgs[1]["ask"]["status"], "superseded");
    let st: String = r.db().query_row("SELECT status FROM ai_asks WHERE turn_id=?1", [tid], |x| x.get(0)).unwrap();
    assert_eq!(st, "superseded");
    // it can no longer be answered; the model still saw what it had asked
    let (code, _) = r.answer(tid, answers()).await;
    assert_eq!(code, 409);
    let last = r.s.seen.lock().unwrap().last().unwrap()["messages"].as_array().unwrap().clone();
    assert!(last.iter().any(|m| m["content"].as_str().unwrap_or("").contains("Which tier should this enemy be built for?")));
}

#[tokio::test]
async fn stopping_a_waiting_turn_cancels_its_question() {
    let r = rig("ask_stop", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["status"], "cancelled");
    assert_eq!(r.chat(cid).await[1]["state"], "cancelled");
    let (code, _) = r.answer(tid, answers()).await;
    assert_eq!(code, 409);
}

#[tokio::test]
async fn asking_past_the_limit_becomes_assumptions() {
    let r = rig("ask_limit", vec![], 0).await;
    set(&r, json!({"max_asks": 1})).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    // the GM answers; the model asks again with a different question: the limit is used up, so one follow-up tells it to decide
    r.queue("Now which colour is the cloak?\n```nd-ask\n{\"questions\": [{\"question\": \"What colour is its cloak?\", \"options\": [\"red\", \"blue\"]}]}\n```");
    r.queue("Assuming a red cloak. A tier 2 sniper.");
    let (_, v) = r.answer(tid, answers()).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let text = done["message"]["content"].as_str().unwrap();
    assert!(text.contains("Assuming a red cloak") && !text.contains("nd-ask"), "{text}");
    let seen = r.s.seen.lock().unwrap().clone();
    let last = seen.last().unwrap()["messages"].as_array().unwrap().clone();
    assert!(last.last().unwrap()["content"].as_str().unwrap().contains("decide yourself") || last.last().unwrap()["content"].as_str().unwrap().contains("Decide yourself"), "{:?}", last.last());
    let waiting: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_asks WHERE status='waiting'", [], |x| x.get(0)).unwrap();
    assert_eq!(waiting, 0);
}

#[tokio::test]
async fn the_same_question_is_not_asked_twice() {
    let r = rig("ask_dup", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    // after the answer the model asks the tier question again, reworded: it is dropped and a follow-up brings the earlier answer
    r.queue("One more thing.\n```nd-ask\n{\"questions\": [{\"question\": \"For which tier should this enemy be built?\", \"options\": [\"Tier 1\", \"Tier 2\"]}]}\n```");
    r.queue("Built for tier 2, as you said.");
    let (_, v) = r.answer(tid, answers()).await;
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(done["message"]["content"].as_str().unwrap().contains("Built for tier 2"));
    let seen = r.s.seen.lock().unwrap().clone();
    let nudge = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(nudge.contains("already asked") && nudge.contains("Tier 2"), "{nudge}");
}

#[tokio::test]
async fn questions_off_means_no_waiting() {
    let r = rig("ask_off", vec![], 0).await;
    set(&r, json!({"ask_mode": "never"})).await;
    r.queue(ASKING);
    r.queue("I assumed tier 1 and wrote it.");
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "{v}");
    let text = v["message"]["content"].as_str().unwrap();
    assert!(text.contains("I assumed tier 1") && !text.contains("nd-ask"), "{text}");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "one follow-up request");
    assert!(seen[1]["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().contains("switched off"));
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_asks", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn the_same_client_key_answers_once() {
    let r = rig("ask_key", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Done once.");
    let mut body = answers();
    body["client_key"] = json!("k-1");
    let (st, first) = r.answer(tid, body.clone()).await;
    assert_eq!(st, 200, "{first}");
    let ask_id: i64 = r.db().query_row("SELECT id FROM ai_asks WHERE turn_id=?1", [tid], |x| x.get(0)).unwrap();
    let intent = json!({"answer_status":"answered","answers":{"items":[{"id":"tier","choices":["Tier 2"]}]},"client_key":format!("answer{tid}-k-1")});
    r.db().execute("UPDATE ai_asks SET status='answering',answers_json=?1 WHERE id=?2", [intent.to_string(), ask_id.to_string()]).unwrap();
    let (st, again) = r.answer(tid, body).await;
    assert_eq!(st, 200, "{again}");
    assert_eq!(again["turn_id"], first["turn_id"]);
    assert_eq!(again["resumed"], true);
    let settled: String = r.db().query_row("SELECT status FROM ai_asks WHERE id=?1", [ask_id], |x| x.get(0)).unwrap();
    assert_eq!(settled, "answered", "the existing continuation settles a crashed answer intent");
    r.finished(first["turn_id"].as_i64().unwrap()).await;
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_chat_turns WHERE parent_id=?1", [tid], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn a_crash_before_the_continuation_returns_the_question_to_waiting() {
    let r = rig("ask_intent_crash", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    let ask_id: i64 = r.db().query_row("SELECT id FROM ai_asks WHERE turn_id=?1", [tid], |x| x.get(0)).unwrap();
    let intent = json!({"answer_status":"answered","answers":{"items":[]},"client_key":format!("answer{tid}-lost")});
    r.db().execute("UPDATE ai_asks SET status='answering',answers_json=?1 WHERE id=?2", [intent.to_string(), ask_id.to_string()]).unwrap();
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let status: String = r.db().query_row("SELECT status FROM ai_asks WHERE id=?1", [ask_id], |x| x.get(0)).unwrap();
    assert_eq!(status, "waiting");
    assert_eq!(r.call("GET", "/api/ai/asks", None).await.1["asks"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_player_or_a_stranger_cannot_answer() {
    let r = rig("ask_access", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for path in [format!("/api/ai/projects/11/turns/{tid}/answer"), format!("/api/ai/projects/11/turns/{tid}/skip")] {
        let (st, _, _) = common::send(&r.t.app, "POST", &path, &cookie, Some(answers()), &[]).await;
        assert_eq!(st.as_u16(), 403, "{path}");
        let (st, _, _) = common::send(&r.t.app, "POST", &path, "", Some(answers()), &[]).await;
        assert_eq!(st.as_u16(), 401, "{path}");
    }
    // a turn belongs to its project
    let (st, _) = r.call("POST", &format!("/api/ai/projects/12/turns/{tid}/answer"), Some(answers())).await;
    assert_eq!(st, 404);
    let (_, v) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(v["status"], "waiting");
}

/// The questions are a project setting and a composer switch, not a prompt the GM has to remember to type.
#[tokio::test]
async fn the_settings_page_controls_exist() {
    let r = rig("wb_ask_controls.db", vec![], 0).await;
    let (status, page) = r.call("GET", "/workbench?project=11", None).await;
    assert_eq!(status, 200, "{status}");
    let html = page.as_str().unwrap_or_default().to_string();
    for id in ["wb-ask-first", "wb-ask-mode", "wb-ask-rounds", "wb-variants-count", "wb-inline-variants", "wb-ask-save", "wb-chat-ask"] {
        assert!(html.contains(&format!("id=\"{id}\"")), "the Workbench page is missing #{id}");
    }
    assert!(html.contains("workbench-ask.js") && html.contains("workbench-variants.js"), "the question helpers are not loaded");
}

/// A question asked by a job or a run while the GM is elsewhere must be findable, and only by the GM of
/// the world it belongs to.
#[tokio::test]
async fn the_waiting_list_is_gm_only_and_world_scoped() {
    let r = rig("wb_ask_waiting", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    let db = r.db();
    // a waiting question of another world, and an answered one of this world: neither belongs on the list
    db.execute(
        "INSERT INTO ai_asks (world_id, origin, project_id, chat_id, status, questions_json, created_at) VALUES (2,'turn',1,1,'waiting','{\"questions\":[{\"id\":\"x\",\"question\":\"Elsewhere?\"}]}',1)",
        [],
    ).unwrap();
    db.execute(
        "INSERT INTO ai_asks (world_id, origin, project_id, chat_id, status, questions_json, created_at) VALUES (1,'job',11,0,'answered','{\"questions\":[{\"id\":\"y\",\"question\":\"Already answered\"}]}',2)",
        [],
    ).unwrap();
    drop(db);

    let (st, v) = r.call("GET", "/api/ai/asks", None).await;
    assert_eq!(st, 200, "{v}");
    let asks = v["asks"].as_array().cloned().unwrap_or_default();
    assert_eq!(asks.len(), 1, "only this world's waiting questions: {asks:?}");
    assert_eq!(asks[0]["origin"], "turn");
    assert_eq!(asks[0]["first_question"], "Which tier should this enemy be built for?");
    assert_eq!(asks[0]["count"], 2);
    assert_eq!(asks[0]["url"], format!("/workbench?project=11&chat={cid}#chat"));
    let _ = tid;

    common::add_user(&r.t, 9, "askwatch@example.test", "player");
    let cookie = common::login(&r.t, "askwatch@example.test", "pw-askwatch@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "GET", "/api/ai/asks", &cookie, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "GET", "/api/ai/asks", "", None, &[]).await;
    assert_eq!(st.as_u16(), 401);
}

// ── WB-16: a recommended option, "you decide", Accept recommended ───────────────────────────────────────────────────────

const RECOMMENDING: &str = "Three choices.\n```nd-ask\n{\"questions\": [{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How dark should it be?\", \"options\": [{\"label\": \"Grim\", \"description\": \"Dark\", \"recommended\": true}, {\"label\": \"Light\", \"description\": \"Bright\"}]}, {\"id\": \"size\", \"header\": \"Size\", \"question\": \"How big is the place?\", \"options\": [{\"label\": \"Hamlet\", \"description\": \"\"}, {\"label\": \"City\", \"description\": \"\", \"recommended\": true}]}, {\"id\": \"name\", \"header\": \"Name\", \"question\": \"Any name in mind for it?\"}]}\n```";

#[tokio::test]
async fn the_card_carries_the_recommended_option() {
    let r = rig("ask_recommended", vec![], 0).await;
    r.queue(RECOMMENDING);
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["ask"]["questions"][0]["options"][0]["recommended"], true, "{v}");
    assert!(v["ask"]["questions"][0]["options"][1].get("recommended").is_none());
    assert!(common::prompt_of(&r.s.seen.lock().unwrap()[0]).contains("recommended"));
}

#[tokio::test]
async fn accept_recommended_answers_everything() {
    let r = rig("ask_accept", vec![], 0).await;
    r.queue(RECOMMENDING);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Built it grim, in a city.");
    let (st, v) = r.answer(tid, json!({"accept_recommended": true})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = r.s.seen.lock().unwrap().clone();
    let text = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(text.contains("How dark should it be? → Grim") && text.contains("How big is the place? → City"), "{text}");
    assert!(text.contains("Any name in mind for it? → (you decide; say in one line what you chose)"), "{text}");
}

#[tokio::test]
async fn you_decide_is_an_answer_and_a_player_cannot_use_it() {
    let r = rig("ask_decide", vec![], 0).await;
    r.queue(RECOMMENDING);
    let (tid, _, _) = r.asked(json!({})).await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), &cookie, Some(json!({"accept_recommended": true})), &[]).await;
    assert_eq!(st.as_u16(), 403);
    r.queue("Decided.");
    let (st, v) = r.answer(tid, json!({"answers": [{"id": "tone", "decide": true}]})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let seen = r.s.seen.lock().unwrap().clone();
    let text = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(text.contains("How dark should it be? → (you decide"), "{text}");
}

// ── WB-17: a broken question block is repaired, or shown as a list, never as JSON ──────────────────────────────────────────

const BROKEN: &str = "Which way?\n```nd-ask\n{\"questions\": [{\"id\": \"road\", \"question\": \"Which road should the party take?\", \"options\": [{\"label\": \"North\"} {\"label\": \"South\"}]}]\n```";
const REPAIRED: &str = "{\"questions\": [{\"id\": \"road\", \"header\": \"Road\", \"question\": \"Which road should the party take?\", \"options\": [{\"label\": \"North\", \"description\": \"\"}, {\"label\": \"South\", \"description\": \"\"}]}]}";

#[tokio::test]
async fn a_broken_ask_block_is_repaired() {
    let r = rig("ask_repair", vec![], 0).await;
    r.queue(BROKEN);
    r.queue(REPAIRED);
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["ask"]["questions"][0]["options"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!(v["message"]["content"], "Which way?");
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "one answer and one repair request");
    assert!(seen[1]["messages"][0]["content"].as_str().unwrap().contains("repair a broken block"));
}

#[tokio::test]
async fn an_unrepairable_block_becomes_a_quoted_list() {
    let r = rig("ask_unrepairable", vec![], 0).await;
    r.queue(BROKEN);
    r.queue("I cannot repair this, sorry.");
    let (_, cid, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "{v}");
    let text = v["message"]["content"].as_str().unwrap();
    assert!(text.contains("> Which road should the party take?") && !text.contains('{') && !text.contains("nd-ask"), "{text}");
    assert!(!r.chat(cid).await[1]["content"].as_str().unwrap().contains('{'));
}

#[tokio::test]
async fn a_cut_off_ask_is_repaired() {
    let r = rig("ask_cut", vec![], 0).await;
    r.queue("Which way?\n```nd-ask\n{\"questions\": [{\"id\": \"road\", \"question\": \"Which road should the party take?\", \"options\": [{\"label\": \"North\"}, {\"label\": \"Sou");
    r.queue(REPAIRED);
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["ask"]["questions"][0]["id"], "road");
}

#[tokio::test]
async fn with_questions_off_a_broken_block_is_a_list_and_no_repair_is_asked() {
    let r = rig("ask_repair_off", vec![], 0).await;
    set(&r, json!({"ask_mode": "never"})).await;
    r.queue(BROKEN);
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "{v}");
    assert!(v["message"]["content"].as_str().unwrap().contains("> Which road"), "{v}");
    assert_eq!(r.s.seen.lock().unwrap().len(), 1);
}

// ── WB-18: a choice ticked "Remember" is kept for the project and not asked again ─────────────────────────────────────────

#[tokio::test]
async fn a_remembered_answer_reaches_the_next_chat() {
    let r = rig("ask_remember", vec![], 0).await;
    r.queue(RECOMMENDING);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Built it grim.");
    let (st, v) = r.answer(tid, json!({"answers": [{"id": "tone", "choices": ["Grim"]}], "remember": ["tone"]})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["settings"]["prefs"].as_array().unwrap().len(), 1, "{v}");
    let pref = v["settings"]["prefs"][0].as_str().unwrap().to_string();
    assert!(pref.ends_with(": Grim"), "{pref}");
    // a fresh chat: the model is told, in its system prompt
    r.queue("Ok.");
    let (st, v) = r.ask(json!({"message": "hello again"})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let sys = last_system(&r);
    assert!(sys.contains("GM PREFERENCES") && sys.contains(&pref), "{sys}");
}

#[tokio::test]
async fn a_remembered_question_is_not_asked_again() {
    let r = rig("ask_remember_skip", vec![], 0).await;
    set(&r, json!({"prefs": ["Tier: Tier 2"]})).await;
    // the model asks the tier question anyway: it is dropped, and the other one stays
    r.queue("Two things.\n```nd-ask\n{\"questions\": [{\"header\": \"Tier\", \"question\": \"Which tier?\", \"options\": [\"Tier 1\", \"Tier 2\"]}, {\"header\": \"Role\", \"question\": \"Which role?\", \"options\": [\"Sniper\", \"Tank\"]}]}\n```");
    let (_, _, v) = r.asked(json!({})).await;
    let qs = v["ask"]["questions"].as_array().unwrap().clone();
    assert_eq!(qs.len(), 1, "{v}");
    assert_eq!(qs[0]["header"], "Role");
}

#[tokio::test]
async fn prefs_are_validated_and_gm_only() {
    let r = rig("ask_prefs_bad", vec![], 0).await;
    for bad in [json!({"prefs": 5}), json!({"prefs": [1]}), json!({"prefs": ["x".repeat(201)]}), json!({"prefs": (0..31).map(|i| format!("Choice {i}: yes")).collect::<Vec<_>>()})] {
        let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(bad)).await;
        assert_eq!(st, 422);
    }
    set(&r, json!({"prefs": ["Tone: grim", "  ", "Tone: grim"]})).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert!(v["settings"]["prefs"].as_array().unwrap().len() <= 2);
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "POST", "/api/ai/projects/11/wb-settings", &cookie, Some(json!({"prefs": ["x"]})), &[]).await;
    assert_eq!(st.as_u16(), 403);
}

// ── WB-22: assume mode ────────────────────────────────────────────────────────────────────────────────────────────────

const ASSUMING: &str = "The tavern is grim and small, run by Mara.\n```nd-ask\n{\"questions\": [{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How dark is the tavern?\", \"options\": [{\"label\": \"Grim\", \"recommended\": true}, {\"label\": \"Cosy\"}]}, {\"id\": \"size\", \"header\": \"Size\", \"question\": \"How big is it?\", \"options\": [{\"label\": \"Small\", \"recommended\": true}, {\"label\": \"Huge\"}]}]}\n```";

async fn assumed(name: &str) -> (Rig, i64, i64) {
    let r = rig(name, vec![], 0).await;
    set(&r, json!({"ask_mode": "assume"})).await;
    r.queue(ASSUMING);
    let (tid, cid, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "an assumed answer is finished, not waiting: {v}");
    (r, tid, cid)
}

#[tokio::test]
async fn assume_mode_answers_and_attaches_assumptions() {
    let (r, tid, cid) = assumed("assume_attach").await;
    assert!(last_system(&r).contains("Do not stop to ask the GM questions: answer now"), "the prompt tells it to answer and list its choices");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["content"], "The tavern is grim and small, run by Mara.", "the card block is not in the text");
    assert_eq!(msgs[1]["state"], "done");
    assert_eq!(msgs[1]["ask"]["status"], "assumed");
    assert_eq!(msgs[1]["ask"]["questions"][0]["options"][0]["recommended"], true);
    let (status, round): (String, i64) = r.db().query_row("SELECT status, round FROM ai_asks WHERE turn_id=?1", [tid], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((status.as_str(), round), ("assumed", 0));
    // an assumed card never waits and uses no question round: the model may still ask later
    let (_, v) = r.call("GET", "/api/ai/projects/11/asks/waiting", None).await;
    assert!(!v.to_string().contains("How dark"), "{v}");
}

#[tokio::test]
async fn revising_an_assumption_continues() {
    let (r, tid, cid) = assumed("assume_revise").await;
    r.queue("The tavern is cosy and small, run by Mara.");
    let (st, v) = r.answer(tid, json!({"answers": [{"id": "tone", "choices": ["Cosy"]}, {"id": "size", "choices": ["Small"]}]})).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = r.s.seen.lock().unwrap().clone();
    let text = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(text.contains("Revise your last answer with these changes") && text.contains("How dark is the tavern? → Cosy"), "{text}");
    assert!(!text.contains("How big is it?"), "only what changed is sent: {text}");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["ask"]["status"], "answered");
    assert_eq!(msgs.last().unwrap()["content"], "The tavern is cosy and small, run by Mara.");
    // changed once: a second answer to the same card is refused
    let (st, _) = r.answer(tid, json!({"answers": [{"id": "tone", "choices": ["Grim"]}]})).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn unchanged_assumptions_start_nothing() {
    let (r, tid, _) = assumed("assume_same").await;
    let before = r.s.seen.lock().unwrap().len();
    let (st, v) = r.answer(tid, json!({"answers": [{"id": "tone", "choices": ["Grim"]}, {"id": "size", "choices": ["Small"]}]})).await;
    assert_eq!((st, &v["unchanged"]), (200, &json!(true)), "{v}");
    assert!(v.get("turn_id").is_none());
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({}))).await;
    assert_eq!((st, &v["unchanged"]), (200, &json!(true)), "{v}");
    assert_eq!(r.s.seen.lock().unwrap().len(), before, "no model request was made");
    let status: String = r.db().query_row("SELECT status FROM ai_asks WHERE turn_id=?1", [tid], |x| x.get(0)).unwrap();
    assert_eq!(status, "assumed", "the card can still be changed later");
    // a bad answer is refused, a player cannot answer
    let (st, _) = r.answer(tid, json!({"answers": [{"id": "tone", "choices": ["Nope"]}]})).await;
    assert_eq!(st, 422);
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), &cookie, Some(json!({"answers": [{"id": "tone", "choices": ["Cosy"]}]})), &[]).await;
    assert_eq!(st.as_u16(), 403);
}

#[tokio::test]
async fn assume_mode_never_waits_after_a_restart_sweep() {
    let (r, tid, cid) = assumed("assume_sweep").await;
    nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let (_, v) = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
    assert_eq!(v["status"], "done");
    assert_eq!(r.chat(cid).await[1]["ask"]["status"], "assumed");
    // a new message leaves the card as it is
    r.queue("Next.");
    let (_, v) = r.ask(json!({"text": "and the cellar?"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(r.chat(cid).await[1]["ask"]["status"], "assumed");
}

#[tokio::test]
async fn a_creation_turn_assumes_unless_asked_first() {
    let r = rig("assume_create", vec![], 0).await;
    r.queue("Done.");
    let (_, v) = r.ask(json!({"create": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(last_system(&r).contains("Do not stop to ask the GM questions: answer now"), "✨ Create answers at once");
    r.queue("Done.");
    let (_, v) = r.ask(json!({"create": true, "ask_first": true})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!last_system(&r).contains("Do not stop to ask the GM questions: answer now"), "Ask me first keeps the questions");
}

// ── WB-36: quality check ──────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_bare_yes_no_question_reaches_the_card_with_buttons() {
    let r = rig("ask_yesno", vec![], 0).await;
    r.queue("One thing.\n```nd-ask\n{\"questions\": [{\"id\": \"sec\", \"header\": \"Secret\", \"question\": \"Should the smith have a secret?\"}]}\n```");
    let (_, _, v) = r.asked(json!({})).await;
    let opts = v["ask"]["questions"][0]["options"].as_array().unwrap().clone();
    assert_eq!(opts.iter().map(|o| o["label"].as_str().unwrap()).collect::<Vec<_>>(), vec!["Yes", "No"], "{v}");
    assert_eq!(opts[0]["recommended"], true);
}

// ── WB-31: why, optional, a fifth optional question ───────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_card_carries_why_and_optional_and_a_fifth_optional_question() {
    let r = rig("ask_why", vec![], 0).await;
    let qs: Vec<String> = (1..=5).map(|n| format!("{{\"id\": \"q{n}\", \"header\": \"H{n}\", \"question\": \"Question number {n} please?\", \"why\": \"because {n}\", \"optional\": {}, \"options\": [{{\"label\": \"A{n}\"}}, {{\"label\": \"B{n}\"}}]}}", n >= 4)).collect();
    r.queue(&format!("Questions.\n```nd-ask\n{{\"questions\": [{}]}}\n```", qs.join(",")));
    let (tid, _, v) = r.asked(json!({})).await;
    let qs = v["ask"]["questions"].as_array().unwrap();
    assert_eq!(qs.len(), 5, "{v}");
    assert_eq!((qs[0]["why"].as_str(), qs[0]["optional"].as_bool()), (Some("because 1"), None));
    assert_eq!(qs[4]["optional"], true);
    // the required ones are enough
    r.queue("Done.");
    let (st, a) = r.answer(tid, json!({"answers": [{"id": "q1", "choices": ["A1"]}, {"id": "q2", "choices": ["A2"]}, {"id": "q3", "choices": ["B3"]}]})).await;
    assert_eq!(st, 200, "{a}");
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    let seen = r.s.seen.lock().unwrap().clone();
    let text = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(text.contains("Question number 5 please? → (your choice)"), "{text}");
}

// ── WB-30: do not ask what the world already answers ──────────────────────────────────────────────────────────────────────

const LORE_Q: &str = "{\"id\": \"does\", \"header\": \"Guild\", \"question\": \"What does the Iron Guild do?\", \"options\": [{\"label\": \"Rules the north gate\"}, {\"label\": \"Guards the south road\"}]}";
const TONE_Q: &str = "{\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How dark should it be?\", \"options\": [{\"label\": \"Grim\"}, {\"label\": \"Warm\"}]}";

#[tokio::test]
async fn a_question_the_lore_answers_is_not_asked() {
    let r = rig("ask_lore", vec![], 0).await;
    r.queue(&format!("Two things.\n```nd-ask\n{{\"questions\": [{LORE_Q}, {TONE_Q}]}}\n```"));
    let (_, _, v) = r.asked(json!({})).await;
    let qs = v["ask"]["questions"].as_array().unwrap();
    assert_eq!(qs.len(), 1, "{v}");
    assert_eq!(qs[0]["id"], "tone");
    let lore = &v["ask"]["assumed_from_lore"][0];
    assert_eq!((lore["answer"].as_str(), lore["source"].as_str()), (Some("Rules the north gate"), Some("Iron Guild")), "{v}");
}

#[tokio::test]
async fn when_the_lore_answers_everything_there_is_no_card() {
    let r = rig("ask_lore_all", vec![], 0).await;
    r.queue(&format!("One thing.\n```nd-ask\n{{\"questions\": [{LORE_Q}]}}\n```"));
    r.queue("Written with the gate in mind.");
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "{v}");
    assert!(v["ask"].is_null(), "no card: {v}");
    let seen = r.s.seen.lock().unwrap().clone();
    let nudge = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(nudge.contains("The world already answers these") && nudge.contains("Rules the north gate"), "{nudge}");
}

// ── WB-32: options from the world ─────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn an_option_naming_an_entity_carries_its_id_and_players_cannot_read_the_card() {
    let r = rig("ask_ground", vec![], 0).await;
    r.queue("Which one?\n```nd-ask\n{\"questions\": [{\"id\": \"f\", \"header\": \"Faction\", \"question\": \"Which faction is behind it?\", \"options\": [{\"label\": \"Iron Guild\"}, {\"label\": \"A new one\"}]}]}\n```");
    let (tid, cid, v) = r.asked(json!({})).await;
    let opts = &v["ask"]["questions"][0]["options"];
    assert_eq!((opts[0]["entity_id"].as_i64(), opts[0]["kind"].as_str()), (Some(901), Some("organization")), "{v}");
    assert!(opts[1].get("entity_id").is_none());
    // the card is part of the GM's chat: a player gets neither the turn nor the chat
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for path in [format!("/api/ai/projects/11/turns/{tid}"), format!("/api/ai/projects/11/chats/{cid}")] {
        let (st, _, _) = common::send(&r.t.app, "GET", &path, &cookie, None, &[]).await;
        assert_eq!(st.as_u16(), 403, "{path}");
    }
}

// ── WB-33: rounds ─────────────────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_second_round_is_marked_and_the_third_is_refused() {
    let r = rig("ask_rounds", vec![], 0).await;
    set(&r, json!({"max_asks": 2})).await;
    r.queue(ASKING);
    let (tid, _, v) = r.asked(json!({})).await;
    assert_eq!((v["ask"]["round"].as_i64(), v["ask"]["rounds"].as_i64()), (Some(1), Some(2)), "{v}");
    // round 2: the model is told to ask only about what opened up, and the card is short even when the model wrote four questions
    r.queue("More.\n```nd-ask\n{\"questions\": [{\"question\": \"What colour is its cloak?\", \"options\": [\"red\", \"blue\"]}, {\"question\": \"What does it carry?\", \"options\": [\"bow\", \"knife\"]}, {\"question\": \"Where does it sleep?\", \"options\": [\"roof\", \"cellar\"]}]}\n```");
    let (_, a) = r.answer(tid, answers()).await;
    let tid2 = a["turn_id"].as_i64().unwrap();
    let v2 = r.finished(tid2).await;
    assert_eq!(v2["status"], "waiting", "{v2}");
    assert_eq!((v2["ask"]["round"].as_i64(), v2["ask"]["rounds"].as_i64()), (Some(2), Some(2)), "{v2}");
    assert_eq!(v2["ask"]["questions"].as_array().unwrap().len(), 2, "a later round holds at most two questions");
    assert!(last_system(&r).contains("you may ask ONE short further round"));
    // round 3 is refused: one follow-up tells the model to decide
    r.queue("Third.\n```nd-ask\n{\"questions\": [{\"question\": \"What is its name?\", \"options\": [\"Ash\", \"Birch\"]}]}\n```");
    r.queue("Named it Ash myself.");
    let (_, a) = r.answer(tid2, json!({"answers": [{"id": "q1", "choices": ["red"]}]})).await;
    let v3 = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(v3["status"], "done", "{v3}");
    assert!(v3["ask"].is_null());
}

// ── WB-34: change my answer ───────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn changing_an_answer_revises_the_last_answer() {
    let r = rig("ask_change", vec![], 0).await;
    r.queue(ASKING);
    let (tid, cid, _) = r.asked(json!({})).await;
    r.queue("A tier 2 sniper.");
    let (_, a) = r.answer(tid, answers()).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    r.queue("A tier 1 sniper, revised.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(json!({"answers": [{"id": "tier", "choices": ["Tier 1"]}, {"id": "role", "choices": ["Sniper"], "other": "and it poisons"}]}))).await;
    assert_eq!(st, 200, "{v}");
    let done = r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = r.s.seen.lock().unwrap().clone();
    let text = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(text.contains("Revise your last answer: these answers changed") && text.contains("Which tier should this enemy be built for? → Tier 1"), "{text}");
    assert!(!text.contains("What job"), "only what changed is sent: {text}");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["ask"]["status"], "answered");
    assert_eq!(msgs[1]["ask"]["answers"]["items"][0]["choices"][0], "Tier 1", "the card shows the new answer");
    assert_eq!(msgs.last().unwrap()["content"], "A tier 1 sniper, revised.");
    // the answer written for the old choices is kept but marked as replaced; the revised one is not
    let old_cont = msgs.iter().find(|m| m["content"] == "A tier 2 sniper.").expect("the first continuation is still in the chat");
    assert_eq!(old_cont["replaced"], true, "{old_cont}");
    assert!(msgs.last().unwrap().get("replaced").is_none(), "the newest answer is live");
    // changing again replaces the second one too
    r.queue("A tier 2 sniper, again.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(json!({"answers": [{"id": "tier", "choices": ["Tier 2"]}, {"id": "role", "choices": ["Sniper"], "other": "and it poisons"}]}))).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.iter().filter(|m| m["replaced"] == json!(true)).count(), 2, "both earlier answers are marked: {msgs:?}");
    assert!(msgs.last().unwrap().get("replaced").is_none());
}

#[tokio::test]
async fn an_unchanged_answer_starts_nothing_and_strangers_are_refused() {
    let r = rig("ask_change_same", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    // a card that is still waiting cannot be "changed"
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(answers())).await;
    assert_eq!(st, 409);
    r.queue("Done.");
    let (_, a) = r.answer(tid, answers()).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    let before = r.s.seen.lock().unwrap().len();
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(answers())).await;
    assert_eq!((st, &v["unchanged"]), (200, &json!(true)), "{v}");
    assert_eq!(r.s.seen.lock().unwrap().len(), before);
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(json!({"answers": [{"id": "tier", "choices": ["Nope"]}]}))).await;
    assert_eq!(st, 422);
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), &cookie, Some(answers()), &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), "", Some(answers()), &[]).await;
    assert_eq!(st.as_u16(), 401);
}

// ── WB-35: "here is what I understood" ────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_confirm_card_does_not_use_a_round() {
    let r = rig("ask_confirm", vec![], 0).await;
    set(&r, json!({"max_asks": 2})).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({"create": true, "ask_first": true, "text": "a sniper for the north gate"})).await;
    // the answer to questions about something to create: first what was understood, then the card
    r.queue("You want a tier 2 sniper who poisons, guarding the north gate.");
    let (_, a) = r.answer(tid, answers()).await;
    let tid2 = a["turn_id"].as_i64().unwrap();
    let v = r.finished(tid2).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert!(last_system(&r).contains("Do NOT write the entity yet"));
    // (SM-12, SM-13) the confirmation's own text only: no draft rules, no block it would have to name, nothing about asking or writing
    let s = last_system(&r);
    for absent in ["MAKING ENTITIES", "nd-draft", "nd-ask", "PASTE-READY", "HOW MUCH TO ADD", "further round"] {
        assert!(!s.contains(absent), "{absent}: {s}");
    }
    assert!(s.contains("CREATION BRIEF"), "{s}");
    assert_eq!(v["ask"]["kind"], "confirm");
    assert_eq!(v["ask"]["questions"][0]["options"][0]["label"], "Looks right");
    assert_eq!(v["message"]["content"], "You want a tier 2 sniper who poisons, guarding the north gate.");
    let round: i64 = r.db().query_row("SELECT round FROM ai_asks WHERE turn_id=?1", [tid2], |x| x.get(0)).unwrap();
    assert_eq!(round, 0, "a confirm card is not a round");
    assert!(v["ask"].get("round").is_none());
    // "Looks right": the entity is written now, and no second summary is asked for
    r.queue("```nd-draft\n{\"kind\":\"character\",\"name\":\"Ash\",\"summary\":\"A poisoner.\"}\n```");
    let (st, a) = r.answer(tid2, json!({"answers": [{"id": "confirm", "choices": ["Looks right"]}]})).await;
    assert_eq!(st, 200, "{a}");
    let done = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert!(!last_system(&r).contains("Do NOT write the entity yet"));
    let (_, ch) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    assert_eq!(ch["changes"].as_array().unwrap().len(), 1, "{ch}");
}

#[tokio::test]
async fn skipping_the_questions_skips_the_confirmation() {
    let r = rig("ask_confirm_skip", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({"create": true, "ask_first": true, "text": "a sniper"})).await;
    r.queue("```nd-draft\n{\"kind\":\"character\",\"name\":\"Ash\",\"summary\":\"A poisoner.\"}\n```");
    let (st, a) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/skip"), Some(json!({}))).await;
    assert_eq!(st, 200, "{a}");
    let done = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
}

// ── WB-37: question templates per kind ────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_creation_turn_gets_the_question_hints_of_its_kind() {
    let r = rig("ask_hints", vec!["Fine."], 0).await;
    let (_, v) = r.ask(json!({"create": true, "create_kind": "character", "ask_first": true, "text": "a sniper for the gate"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let sys = last_system(&r);
    assert!(sys.contains("QUESTIONS WORTH ASKING") || sys.to_lowercase().contains("role"), "{sys}");
    // a Russian request gets Russian hints; questions off means no hints at all
    let (_, v) = r.ask(json!({"create": true, "create_kind": "character", "ask_first": true, "text": "снайпер для ворот"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(last_system(&r).contains("роль"), "{}", last_system(&r));
    set(&r, json!({"ask_mode": "never"})).await;
    let (_, v) = r.ask(json!({"create": true, "create_kind": "character", "text": "a sniper"})).await;
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    assert!(!last_system(&r).contains("role,"), "no hints when the AI may not ask");
}

#[tokio::test]
async fn a_remembered_choice_can_be_deleted() {
    let r = rig("ask_pref_delete", vec![], 0).await;
    r.queue(RECOMMENDING);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Grim it is.");
    let (_, a) = r.answer(tid, json!({"answers": [{"id": "tone", "choices": ["Grim"]}, {"id": "size", "choices": ["City"]}], "remember": ["tone", "size"]})).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    let prefs: Vec<String> = v["settings"]["prefs"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(prefs.len(), 2, "{v}");
    // delete one: the list shrinks and the model is no longer told about it
    let keep = prefs.iter().find(|p| p.ends_with("City")).unwrap().clone();
    set(&r, json!({"prefs": [keep.clone()]})).await;
    r.queue("Ok.");
    let (_, n) = r.ask(json!({})).await;
    r.finished(n["turn_id"].as_i64().unwrap()).await;
    let sys = last_system(&r);
    assert!(sys.contains(&keep) && !sys.contains("Grim"), "{sys}");
    set(&r, json!({"prefs": []})).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["settings"]["prefs"], json!([]));
}

// ── WB-40: which questions get skipped ────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn ask_stats_count_skips() {
    let r = rig("ask_stats", vec![], 0).await;
    // card 1: answered / decided / left empty
    r.queue(RECOMMENDING);
    let (t1, _, _) = r.asked(json!({})).await;
    r.queue("One.");
    let (_, a) = r.answer(t1, json!({"answers": [{"id": "tone", "choices": ["Grim"]}, {"id": "size", "decide": true}]})).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    // card 2: skipped as a whole
    r.queue(RECOMMENDING);
    let (t2, _, _) = r.asked(json!({"text": "another place please", "chat_id": null})).await;
    r.queue("Two.");
    let (st, a) = r.call("POST", &format!("/api/ai/projects/11/turns/{t2}/skip"), Some(json!({}))).await;
    assert_eq!(st, 200, "{a}");
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    let (st, v) = r.call("GET", "/api/ai/projects/11/ask-stats", None).await;
    assert_eq!(st, 200, "{v}");
    let h = |name: &str| v["headers"].as_array().unwrap().iter().find(|x| x["header"] == name).cloned().unwrap_or(Value::Null);
    let (tone, size, name) = (h("tone"), h("size"), h("name"));
    assert_eq!((tone["shown"].as_i64(), tone["answered"].as_i64(), tone["skipped"].as_i64()), (Some(2), Some(1), Some(1)), "{v}");
    assert_eq!((size["decided"].as_i64(), size["skipped"].as_i64()), (Some(1), Some(1)), "{v}");
    assert_eq!((name["left_empty"].as_i64(), name["skipped"].as_i64()), (Some(1), Some(1)), "{v}");
    assert!(!v.to_string().contains("How dark"), "no question text, only headers: {v}");
    // GM only, signed in, this world's projects only
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let (st, _, _) = common::send(&r.t.app, "GET", "/api/ai/projects/11/ask-stats", &cookie, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "GET", "/api/ai/projects/11/ask-stats", "", None, &[]).await;
    assert_eq!(st.as_u16(), 401);
    let (st, _) = r.call("GET", "/api/ai/projects/99/ask-stats", None).await;
    assert_eq!(st, 404);
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (21, 2, 'Elsewhere', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).ok();
    let (st, _) = r.call("GET", "/api/ai/projects/21/ask-stats", None).await;
    assert_eq!(st, 404, "another world's project");
}

// ── QC-1: the owner's screenshot: questions written as plain text still become a card ───────────────────────────────────

const GOLD: &str = include_str!("fixtures/wb_great_laboratory_prose.txt");
const GOLD_RU: &str = include_str!("fixtures/wb_great_laboratory_prose_ru.txt");

fn diag_text(v: &Value) -> String {
    v["message"]["ask_diag"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" | ")).unwrap_or_default()
}

#[tokio::test]
async fn golden_plain_numbered_questions_with_options_become_a_card() {
    let r = rig("ask_gold", vec![], 0).await;
    r.queue(GOLD);
    let (tid, cid, v) = r.asked(json!({"text": "Write about Great Laboratory Place of flashwarping and research. HQ of Bringers of Change. Upper tier of Lattis"})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    let qs = v["ask"]["questions"].as_array().unwrap();
    assert_eq!(qs.len(), 5, "{v}");
    assert_eq!(qs[4]["optional"], true);
    assert_eq!(qs[0]["options"].as_array().unwrap().len(), 3);
    assert_eq!(qs[0]["options"][1]["description"], "secretive");
    let content = v["message"]["content"].as_str().unwrap();
    assert!(content.contains("single placeholder line") && !content.contains("I asked the GM") && !content.contains("Options:") && !content.contains("1."), "{content}");
    assert!(diag_text(&v).contains("plain text"), "{}", diag_text(&v));
    // the card can be answered and the chat continues
    r.queue("Here is the Great Laboratory.");
    let (st, a) = r.answer(tid, json!({"answers": [{"id": "q1", "choices": ["A spire above the upper tier"]}], "note": "go"})).await;
    assert_eq!(st, 200, "{a}");
    let done = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(r.chat(cid).await.last().unwrap()["content"], "Here is the Great Laboratory.");
}

#[tokio::test]
async fn golden_paste_ready_turn_gets_the_card_too() {
    let r = rig("ask_gold_paste", vec![], 0).await;
    r.queue(GOLD);
    let (_, _, v) = r.asked(json!({"text": "Write about Great Laboratory Place of flashwarping and research. HQ of Bringers of Change. Upper tier of Lattis", "paste_ready": true, "paste_kind": "location"})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["ask"]["questions"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn golden_russian_questions_become_a_card() {
    let r = rig("ask_gold_ru", vec![], 0).await;
    r.queue(GOLD_RU);
    let (_, _, v) = r.asked(json!({"text": "Напиши про Великую Лабораторию флэшварпинга в верхнем ярусе Латтиса"})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["ask"]["questions"].as_array().unwrap().len(), 3);
    assert_eq!(v["ask"]["questions"][1]["options"][2]["description"], "холодная бюрократия");
    assert!(!v["message"]["content"].as_str().unwrap().contains("Я спросил"));
}

#[tokio::test]
async fn golden_with_a_broken_block_next_to_it_still_makes_a_card() {
    let r = rig("ask_gold_broken", vec![], 0).await;
    r.queue(&format!("{GOLD}\n```nd-ask\n{{\"questions\": [{{\"id\": \"x\", \"question\": \"Cut"));
    r.queue("I cannot repair this.");
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    assert_eq!(v["ask"]["questions"].as_array().unwrap().len(), 5, "{v}");
    assert!(diag_text(&v).contains("could not be read"), "{}", diag_text(&v));
}

#[tokio::test]
async fn with_questions_off_the_meta_header_is_removed_and_the_reason_kept() {
    let r = rig("ask_gold_off", vec![], 0).await;
    set(&r, json!({"ask_mode": "never"})).await;
    r.queue(GOLD);
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "{v}");
    let content = v["message"]["content"].as_str().unwrap();
    assert!(!content.contains("I asked the GM") && content.contains("Great Laboratory"), "{content}");
    assert!(diag_text(&v).contains("stay text"), "{}", diag_text(&v));
}

#[tokio::test]
async fn an_ordinary_closing_question_is_not_made_a_card() {
    let r = rig("ask_closing", vec![], 0).await;
    r.queue("The gate is taxed.\n\nWould you like me to go on?");
    let (_, _, v) = r.asked(json!({})).await;
    assert_eq!(v["status"], "done", "{v}");
    assert_eq!(v["message"]["content"], "The gate is taxed.\n\nWould you like me to go on?");
}

#[tokio::test]
async fn the_history_shows_the_model_an_ask_block_never_a_prose_list() {
    let r = rig("ask_history", vec![], 0).await;
    r.queue(ASKING);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Done.");
    let (_, a) = r.answer(tid, answers()).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    let seen = r.s.seen.lock().unwrap().clone();
    let all = seen.last().unwrap()["messages"].to_string();
    assert!(all.contains("nd-ask") && !all.contains("I asked the GM") && !all.contains("Options:"), "{all}");
}

#[tokio::test]
async fn when_no_second_round_is_needed_the_message_says_so() {
    let r = rig("ask_round_none", vec![], 0).await;
    set(&r, json!({"max_asks": 2})).await;
    r.queue(ASKING);
    let (tid, _, v) = r.asked(json!({})).await;
    assert_eq!(v["ask"]["rounds"], 2);
    r.queue("A tier 2 sniper.");
    let (_, a) = r.answer(tid, answers()).await;
    let v2 = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(v2["status"], "done", "{v2}");
    assert!(diag_text(&v2).starts_with("No more questions needed"), "{}", diag_text(&v2));
    // a project with one round never says it
    let r1 = rig("ask_round_one", vec![], 0).await;
    set(&r1, json!({"max_asks": 1})).await;
    r1.queue(ASKING);
    let (t1, _, _) = r1.asked(json!({})).await;
    r1.queue("Done.");
    let (_, a1) = r1.answer(t1, answers()).await;
    let v3 = r1.finished(a1["turn_id"].as_i64().unwrap()).await;
    assert!(diag_text(&v3).is_empty(), "{}", diag_text(&v3));
}

// ── WB-46: a long chat is compacted, not refused; a refusal is structured and loses nothing ────────────────────────────────

fn heavy_chat(pairs: usize, excerpt: usize, notes: usize, text: usize) -> Vec<Value> {
    let cites: Vec<Value> = (1..=16).map(|i| json!({"id": format!("S{i}"), "title": format!("Passage {i}"), "kind": "entity", "ref": "901", "excerpt": "x".repeat(excerpt)})).collect();
    let mut out = vec![];
    for n in 0..pairs {
        out.push(json!({"role": "user", "content": format!("Question {n}")}));
        out.push(json!({"role": "assistant", "content": format!("Answer {n} {}", "w ".repeat(text / 2)), "citations": cites, "notes": "n".repeat(notes), "think": "high", "turn": 1000 + n, "state": "done", "sampling_opts": {"temperature": 0.7}}));
    }
    out
}

fn put_chat(r: &Rig, msgs: &[Value]) -> i64 {
    let db = r.db();
    db.execute("INSERT INTO ai_project_chats (world_id, project_id, title, messages_json, created_at, updated_at) VALUES (1, 11, 'Long', ?1, 1, 1)", [Value::Array(msgs.to_vec()).to_string()]).unwrap();
    db.last_insert_rowid()
}

#[tokio::test]
async fn a_realistic_long_chat_is_saved_slim_and_not_refused() {
    let r = rig("chat_size_slim", vec!["Fine."], 0).await;
    // twelve answers with 16 passages of 3,000 characters each: 600+ KB by the old measure
    let msgs = heavy_chat(12, 3000, 6000, 3000);
    let raw = Value::Array(msgs.clone()).to_string().len();
    let (st, v) = r.call("POST", "/api/ai/projects/11/chats", Some(json!({"messages": msgs}))).await;
    assert_eq!(st, 200, "{v}");
    let cid = v["id"].as_i64().unwrap();
    let stored: String = r.db().query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1", [cid], |x| x.get(0)).unwrap();
    eprintln!("WB-46 measurement: 12 answers = {raw} bytes raw, {} bytes stored (passage excerpts cut to 400 characters)", stored.len());
    assert!(raw > 600_000 && stored.len() < raw / 2, "raw {raw}, stored {}", stored.len());
    let (st, v) = r.ask(json!({"chat_id": cid, "text": "Go on", "think": "off"})).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn a_heavy_chat_is_compacted_when_the_next_question_starts() {
    let r = rig("chat_size_soft", vec!["Fine."], 0).await;
    // this is about the saved chat's size, not about summarising (compaction has its own tests)
    let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"auto_compact": false}))).await;
    assert_eq!(st, 200);
    let cid = put_chat(&r, &heavy_chat(40, 3000, 20000, 3000));
    let before: usize = r.db().query_row("SELECT length(messages_json) FROM ai_project_chats WHERE id=?1", [cid], |x| x.get(0)).unwrap();
    assert!(before > 2_600_000, "{before}");
    let (st, v) = r.ask(json!({"chat_id": cid, "text": "Go on", "think": "off"})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 40 * 2 + 2, "order and count are kept");
    assert_eq!(msgs[0]["content"], "Question 0");
    assert!(msgs[1]["content"].as_str().unwrap().starts_with("Answer 0 w w"), "text is kept in full");
    assert!(msgs[1].get("notes").is_none() && msgs[1]["citations"][0]["excerpt"].as_str().unwrap().len() <= 120, "old bulk is dropped");
    assert_eq!(msgs[1]["citations"][0]["id"], "S1");
    assert!(msgs[77].get("notes").is_some(), "the newest answers stay whole");
}

#[tokio::test]
async fn a_chat_that_stays_too_long_gives_a_structured_413_and_can_be_compacted() {
    let r = rig("chat_size_hard", vec!["Fine."], 0).await;
    let cid = put_chat(&r, &heavy_chat(80, 100, 10, 55_000));
    let (st, v) = r.ask(json!({"chat_id": cid, "text": "Go on", "think": "off"})).await;
    assert_eq!((st, v["code"].as_str()), (413, Some("chat_too_long")), "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Compact"), "{v}");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/chats/{cid}/compact"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["saved_bytes"].as_u64().unwrap() > 1_000_000, "{v}");
    let msgs = r.chat(cid).await;
    assert_eq!(msgs.len(), 160);
    assert!(msgs[1]["content"].as_str().unwrap().contains("compacted") && msgs[1]["content"].as_str().unwrap().starts_with("Answer 0"));
    assert_eq!(msgs[159]["content"].as_str().unwrap().len() > 50_000, true, "the newest answers keep their full text");
    let (st, v) = r.ask(json!({"chat_id": cid, "text": "Go on", "think": "off"})).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn only_the_gm_can_compact_a_chat() {
    let r = rig("chat_size_perm", vec!["x"], 0).await;
    let cid = put_chat(&r, &heavy_chat(1, 10, 10, 10));
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let path = format!("/api/ai/projects/11/chats/{cid}/compact");
    let (st, _, _) = common::send(&r.t.app, "POST", &path, &cookie, Some(json!({})), &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&r.t.app, "POST", &path, "", Some(json!({})), &[]).await;
    assert_eq!(st.as_u16(), 401);
    // another project's chat id is not reachable through this project
    let (st, _) = r.call("POST", &format!("/api/ai/projects/12/chats/{cid}/compact"), Some(json!({}))).await;
    assert_eq!(st, 404);
}

// ── WB-44 verification: several picks through remembered choices, Change answers and a reloaded chat ──────────────────────────────────────────────────────────

const FACTIONS: &str = "Who takes part?\n```nd-ask\n{\"questions\": [{\"id\": \"f\", \"header\": \"Factions\", \"question\": \"Which factions take part in the story?\", \"multi\": true, \"options\": [{\"label\": \"Guild\"}, {\"label\": \"Church\"}, {\"label\": \"Crown\"}, {\"label\": \"Thieves\"}]}, {\"id\": \"tone\", \"header\": \"Tone\", \"question\": \"How dark should it be?\", \"options\": [{\"label\": \"Grim\"}, {\"label\": \"Light\"}]}]}\n```";

#[tokio::test]
async fn remembered_choices_keep_every_pick_and_the_question_is_not_asked_again() {
    let r = rig("ask_remember_many", vec![], 0).await;
    r.queue(FACTIONS);
    let (tid, _, _) = r.asked(json!({})).await;
    r.queue("Done.");
    let (st, v) = r.answer(tid, json!({"answers": [{"id": "f", "choices": ["Guild", "Crown"], "other": "the old smugglers"}, {"id": "tone", "choices": ["Grim"]}], "remember": ["f"]})).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    let prefs: Vec<String> = v["settings"]["prefs"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    assert_eq!(prefs, vec!["Factions: Guild, Crown; the old smugglers".to_string()], "only the ticked question, with every pick");
    // the next chat: the model is told, and the same question is dropped when it asks again
    r.queue(FACTIONS);
    let (_, _, v) = r.asked(json!({"message": "again"})).await;
    let qs = v["ask"]["questions"].as_array().unwrap().clone();
    assert_eq!(qs.len(), 1, "{v}");
    assert_eq!(qs[0]["header"], "Tone");
    assert!(last_system(&r).contains("Factions: Guild, Crown; the old smugglers"));
    // remembering the same question again replaces its line instead of adding a second
    set(&r, json!({"prefs": prefs.clone()})).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["settings"]["prefs"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn change_answers_with_several_picks_sends_only_what_changed() {
    let r = rig("ask_change_many", vec![], 0).await;
    r.queue(FACTIONS);
    let (tid, cid, _) = r.asked(json!({})).await;
    r.queue("First.");
    let (_, a) = r.answer(tid, json!({"answers": [{"id": "f", "choices": ["Guild", "Crown"]}, {"id": "tone", "choices": ["Grim"]}]})).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    // the same picks in another order are no change at all
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(json!({"answers": [{"id": "f", "choices": ["Crown", "Guild"]}, {"id": "tone", "choices": ["Grim"]}]}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["unchanged"], true, "the order of the ticks is not a change: {v}");
    // one pick swapped, one added: the revision names the factions and not the tone
    r.queue("Revised.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(json!({"answers": [{"id": "f", "choices": ["Guild", "Church", "Thieves"], "other": "pirates"}, {"id": "tone", "choices": ["Grim"]}]}))).await;
    assert_eq!(st, 200, "{v}");
    r.finished(v["turn_id"].as_i64().unwrap()).await;
    let seen = r.s.seen.lock().unwrap().clone();
    let text = seen.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(text.contains("Selected: Guild, Church, Thieves; Other: \"pirates\""), "{text}");
    assert!(!text.contains("How dark"), "the unchanged tone is not sent: {text}");
    // an empty list with no other text is refused for a question that needs an answer
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer/change"), Some(json!({"answers": [{"id": "f", "choices": ["Dragons"]}, {"id": "tone", "choices": ["Grim"]}]}))).await;
    assert_eq!(st, 422, "{v}");
    // the card after the change, reloaded from the server, has all three picks
    let msgs = r.chat(cid).await;
    assert_eq!(msgs[1]["ask"]["answers"]["items"][0]["choices"], json!(["Guild", "Church", "Thieves"]));
    assert_eq!(msgs[1]["ask"]["answers"]["items"][0]["other"], "pirates");
}

#[tokio::test]
async fn a_saved_and_reloaded_chat_keeps_several_picks_and_the_remembered_flag_survives() {
    let r = rig("ask_reload_many", vec![], 0).await;
    r.queue(FACTIONS);
    let (tid, cid, _) = r.asked(json!({})).await;
    r.queue("First.");
    let (_, a) = r.answer(tid, json!({"answers": [{"id": "f", "choices": ["Guild", "Church", "Crown"], "other": "x"}, {"id": "tone", "choices": ["Light"]}]})).await;
    r.finished(a["turn_id"].as_i64().unwrap()).await;
    // the page saves a chat only to rename it, but a full save (an older page, an import) must not flatten the picks either
    let msgs = r.chat(cid).await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/chats", Some(json!({"messages": msgs}))).await;
    assert_eq!(st, 200, "{v}");
    let copy = r.chat(v["id"].as_i64().unwrap()).await;
    let ask_msg = copy.iter().find(|m| m.get("ask").is_some()).expect("the card is kept");
    assert_eq!(ask_msg["ask"]["answers"]["items"][0]["choices"], json!(["Guild", "Church", "Crown"]));
    assert_eq!(ask_msg["ask"]["questions"][0]["multi"], true);
    let user_msg = copy.iter().find(|m| m.get("answers").is_some()).expect("the answer message is kept");
    assert_eq!(user_msg["answers"]["items"][0]["choices"].as_array().unwrap().len(), 3);
    assert!(user_msg["content"].as_str().unwrap().contains("Selected: Guild, Church, Crown; Other: \"x\""), "{user_msg}");
}

fn seed_entries(r: &Rig) {
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    for (id, name, body) in [
        (902, "Мара Восс", format!("{}\n\nМара держит паром у старой пристани.\n\n[gmonly]\nОна служит глубине.\n[/gmonly]", "Она родом из порта. ".repeat(40))),
        (903, "Karlund", format!("{}\n\nKarlund has no lamps.", "A drowned port. ".repeat(60))),
    ] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, '', ?3, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![id, name, body]).unwrap();
    }
}

#[tokio::test]
async fn questions_are_asked_after_the_tagged_and_named_entries_are_read() {
    let r = qwen("first_read").await;
    seed_entries(&r);
    r.queue(r#"{"questions":[{"question":"What does Karlund lack?","options":[{"label":"no lamps","recommended":true},{"label":"no water"}]},{"question":"What should Karlund be to the hero?","options":[{"label":"A home"},{"label":"A trap"}]}]}"#);
    let (tid, _, v) = r.asked(json!({"ask_first": true, "text": "Расскажи историю о Маре Восс", "primary": [903]})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    let sent = common::prompt_of(&requests(&r)[0]);
    assert!(sent.contains("Karlund has no lamps.") && sent.contains("- PRIMARY") && sent.contains("держит паром") && sent.contains("- MENTIONED"), "{sent}");
    assert!(sent.contains("Ask only what these entries leave open. Do not ask what they already say. Name the entry a question is about."), "{sent}");
    let q: Vec<&str> = v["ask"]["questions"].as_array().unwrap().iter().filter_map(|q| q["question"].as_str()).collect();
    assert_eq!(q, ["What should Karlund be to the hero?"], "what an entry states is not asked: {v}");
    let read: Vec<(&str, &str)> = v["message"]["primary"]["entries"].as_array().unwrap().iter().map(|e| (e["name"].as_str().unwrap(), e["how"].as_str().unwrap())).collect();
    assert_eq!(read, [("Karlund", "tagged"), ("Мара Восс", "mentioned")], "{v}");

    // the answer reads the same entries again
    let (st, a) = r.answer(tid, json!({"answers": [{"id": v["ask"]["questions"][0]["id"], "choices": ["A trap"]}]})).await;
    assert_eq!(st, 200, "{a}");
    let done = r.finished(a["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["message"]["primary"]["entries"].as_array().unwrap().len(), 2, "{done}");
}

#[tokio::test]
async fn a_broken_reply_gives_questions_about_the_entries_read() {
    let r = qwen("first_read_broken").await;
    seed_entries(&r);
    r.queue("I would rather not.");
    r.queue("No.");
    let (_, _, v) = r.asked(json!({"ask_first": true, "text": "Write about a smuggler", "primary": [903, 902]})).await;
    assert_eq!(v["message"]["content"], "The AI's own questions could not be used, so these are about the entries read:", "{v}");
    let q = v["ask"]["questions"].as_array().unwrap();
    assert_eq!(q.len(), 3, "{v}");
    assert_eq!(q[0]["question"], "How is it connected to Karlund?");
    assert_eq!(q[1]["question"], "How is it connected to Мара Восс?");
    assert_eq!(q[2]["options"][0]["label"], "Karlund");
}

#[tokio::test]
async fn image_prompt_questions_hold_no_hidden_text() {
    let r = qwen("first_read_image").await;
    seed_entries(&r);
    r.queue(GOOD);
    let (_, _, v) = r.asked(json!({"ask_first": true, "text": "krea 2 portrait prompt of Мара Восс"})).await;
    assert_eq!(v["status"], "waiting", "{v}");
    let sent = common::prompt_of(&requests(&r)[0]);
    assert!(sent.contains("держит паром") && !sent.contains("служит глубине"), "{sent}");
}
