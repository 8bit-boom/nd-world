//! The Workbench's per-project Sampling and script follow-up setting, and the model profile reaching the requests the Workbench makes.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const INKLING: &str = "unsloth/Inkling-2-Mini-GGUF";

#[derive(Clone, Default)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    queue: Arc<Mutex<std::collections::VecDeque<Vec<Value>>>>,
}

fn router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            if !req.uri().path().ends_with("/chat/completions") {
                return axum::response::Response::builder().status(404).body(Body::from("{}")).unwrap();
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            s.seen.lock().unwrap().push(v.clone());
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let sse = |d: Value| format!("data: {}\n\n", json!({"choices": [{"delta": d}]}));
            let events: Vec<Value> = if system.contains("extracting facts") {
                vec![json!({"content": "- The north gate is taxed [S1]."})]
            } else {
                s.queue.lock().unwrap().pop_front().unwrap_or_else(|| vec![json!({"content": "The Iron Guild rules it [S1]."})])
            };
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(1);
            tokio::spawn(async move {
                for e in events { let _ = tx.send(Ok(Bytes::from(sse(e)))).await; }
                let _ = tx.send(Ok(Bytes::from("data: [DONE]\n\n"))).await;
            });
            let stream = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|v| (v, rx)) });
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }))
}

struct Rig { t: common::TestApp, s: Studio }

async fn rig(name: &str, model: &str) -> Rig {
    let s = Studio::default();
    let url = common::mock_studio(router(s.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = ?1", [model]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate and taxes every caravan.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    Rig { t, s }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn ask(&self, extra: Value) -> Value {
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}\n\nBe brief."});
        for (k, v) in extra.as_object().unwrap() { body[k] = v.clone(); }
        let (st, v) = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await;
        assert_eq!(st, 200, "{v}");
        let tid = v["turn_id"].as_i64().unwrap();
        for _ in 0..300 {
            let (_, t) = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if t["status"] != "running" { return t; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("never finished");
    }
    fn answers(&self) -> Vec<Value> {
        self.s.seen.lock().unwrap().iter().filter(|v| !v["messages"][0]["content"].as_str().unwrap_or("").contains("extracting facts")).cloned().collect()
    }
    fn set_global(&self, sql: &str) { self.db().execute(sql, []).unwrap(); }
    fn db(&self) -> rusqlite::Connection { rusqlite::Connection::open(&self.t.cfg.db_path).unwrap() }
}

#[tokio::test]
async fn settings_default_validate_persist_and_stay_gm_only() {
    let r = rig("wbs_settings", "plain-model").await;
    let (st, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["settings"]["sampling"].clone(), v["settings"]["script_followup"].clone()), (json!({}), json!(true)), "{v}");
    assert!(v["profile"].is_null() && v["effective"].as_object().unwrap().is_empty(), "no profile for an ordinary model: {v}");
    for (bad, word) in [(json!({"temperature": 2.5}), "Temperature"), (json!({"top_p": -1}), "Top P"), (json!({"top_k": -3}), "Top K"), (json!({"min_p": 1.2}), "Min P"), (json!({"temperature": "warm"}), "number")] {
        let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": bad}))).await;
        assert_eq!(st, 422, "{bad}: {v}");
        assert!(v["detail"].as_str().unwrap().contains(word), "{v}");
    }
    let (st, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"temperature": 0.6, "top_k": "40", "seed": ""}, "script_followup": false}))).await;
    assert_eq!(st, 200, "{v}");
    // a reload (a fresh GET, as another device would) sees the same
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!((v["settings"]["sampling"].clone(), v["settings"]["script_followup"].clone()), (json!({"temperature": 0.6, "top_k": 40}), json!(false)), "{v}");
    assert_eq!(v["effective"]["temperature"]["source"], "project");
    // another project is not touched; a copy keeps the settings
    let (st, _) = r.call("GET", "/api/ai/projects/12/wb-settings", None).await;
    assert_eq!(st, 404);
    let (_, dup) = r.call("POST", "/api/ai/projects/11/duplicate", Some(json!({}))).await;
    let (_, c) = r.call("GET", &format!("/api/ai/projects/{}/wb-settings", dup["id"]), None).await;
    assert_eq!(c["settings"]["sampling"]["temperature"], 0.6, "{c}");
    // reset clears the sampling, not the follow-up choice
    let (_, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"action": "reset"}))).await;
    assert_eq!((v["settings"]["sampling"].clone(), v["settings"]["script_followup"].clone()), (json!({}), json!(false)), "{v}");
    // no recommendation for an ordinary model
    let (st, _) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"action": "recommended"}))).await;
    assert_eq!(st, 422);
    // players may not read or write them
    common::add_user(&r.t, 77, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    for m in ["GET", "POST"] {
        let (st, _, _) = common::send(&r.t.app, m, "/api/ai/projects/11/wb-settings", &cookie, if m == "POST" { Some(json!({"script_followup": true})) } else { None }, &[]).await;
        assert!(st.as_u16() == 403 || st.as_u16() == 401, "{m} {st}");
    }
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["settings"]["script_followup"], false, "the player's write did nothing");
}

#[tokio::test]
async fn layers_name_where_each_value_comes_from() {
    let r = rig("wbs_layers", INKLING).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!(v["profile"]["id"], "inkling-2-mini");
    for (k, want) in [("temperature", 1.0), ("top_p", 1.0), ("top_k", 0.0), ("min_p", 0.0)] {
        assert_eq!((v["effective"][k]["value"].as_f64(), v["effective"][k]["source"].as_str()), (Some(want), Some("profile")), "{k}: {v}");
    }
    assert_eq!(v["line"], "t1.0 p1.0 k0 m0.0");
    // the profile beats the user's Settings values (global), and says so; the project's own value beats the profile
    r.set_global("UPDATE app_settings SET ollama_top_k = 40, ollama_temperature = 0.3");
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!((v["effective"]["top_k"]["source"].as_str(), v["effective"]["top_k"]["value"].as_i64()), (Some("profile"), Some(0)), "{v}");
    let notes: Vec<String> = v["notices"].as_array().unwrap().iter().map(|n| n["message"].as_str().unwrap().to_string()).collect();
    assert!(notes.iter().any(|n| n.contains("top_k 40") && n.contains("your global Settings value") && n.contains("overridden by the model profile (0)") && n.contains("switch the profile off to use this")), "{notes:?}");
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"temperature": 0.8}}))).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!((v["effective"]["temperature"]["source"].as_str(), v["effective"]["temperature"]["value"].as_f64()), (Some("project"), Some(0.8)));
    assert_eq!(v["effective"]["top_p"]["source"], "profile");
    let notes: Vec<String> = v["notices"].as_array().unwrap().iter().map(|n| n["message"].as_str().unwrap().to_string()).collect();
    assert!(notes.iter().any(|n| n.contains("the profile recommends temperature 1.0") && n.contains("this project sets 0.8")), "{notes:?}");
    // the model's own override in Settings loses to the profile too
    r.set_global(&format!("UPDATE app_settings SET ollama_model_overrides_json = '{}'", json!({INKLING: {"options": {"top_p": 0.5}}})));
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"action": "reset"}))).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert_eq!((v["effective"]["top_p"]["source"].as_str(), v["effective"]["top_p"]["value"].as_f64()), (Some("profile"), Some(1.0)), "{v}");
    assert!(v["notices"].as_array().unwrap().iter().any(|n| n["source"] == "model" && n["key"] == "top_p"), "{v}");
    r.set_global("UPDATE app_settings SET ollama_model_overrides_json = '{}'");
    // "use recommended" while the profile is on clears the project's own values for the profile's keys, so the profile applies live
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"temperature": 0.8, "seed": 5}}))).await;
    let (_, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"action": "recommended"}))).await;
    assert_eq!(v["settings"]["sampling"], json!({"seed": 5}), "{v}");
    assert_eq!(v["effective"]["temperature"]["source"], "profile");
    // with the profile off it stores the recommendation as the project's own values
    r.set_global(&format!("UPDATE app_settings SET ollama_model_overrides_json = '{}'", json!({INKLING: {"profile": false}})));
    let (_, v) = r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"action": "recommended"}))).await;
    assert_eq!(v["settings"]["sampling"], json!({"seed": 5, "temperature": 1.0, "top_p": 1.0, "top_k": 0, "min_p": 0.0}), "{v}");
    // the profile switched off in Settings: no profile layer, no recommendation
    r.set_global(&format!("UPDATE app_settings SET ollama_model_overrides_json = '{}'", json!({INKLING: {"profile": false}})));
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"action": "reset"}))).await;
    r.set_global("UPDATE app_settings SET ollama_top_k = NULL, ollama_temperature = NULL");
    let (_, v) = r.call("GET", "/api/ai/projects/11/wb-settings", None).await;
    assert!(v["effective"].as_object().unwrap().is_empty(), "{v}");
}

#[tokio::test]
async fn the_answer_the_extract_pass_and_ask_again_carry_the_right_sampling() {
    let r = rig("wbs_turn", INKLING).await;
    // no setting anywhere: Inkling's profile reaches the request, and "not thinking" is the lowest effort, never none
    let fin = r.ask(json!({})).await;
    assert_eq!(fin["status"], "done", "{fin}");
    let sent = r.answers().pop().unwrap();
    assert_eq!((sent["temperature"].as_f64(), sent["top_p"].as_f64(), sent["top_k"].as_i64(), sent["min_p"].as_f64()), (Some(1.0), Some(1.0), Some(0), Some(0.0)), "{sent}");
    assert_eq!(sent["reasoning_effort"], "minimal", "{sent}");
    assert_eq!(fin["message"]["sampling"], "t1.0 p1.0 k0 m0.0");
    // a project setting wins over the profile, a one-off over the project
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"temperature": 0.4, "top_p": 0.9}}))).await;
    r.s.seen.lock().unwrap().clear();
    let fin = r.ask(json!({})).await;
    let sent = r.answers().pop().unwrap();
    assert_eq!((sent["temperature"].as_f64(), sent["top_p"].as_f64(), sent["top_k"].as_i64()), (Some(0.4), Some(0.9), Some(0)), "{sent}");
    assert_eq!(fin["message"]["sampling"], "t0.4 p0.9 k0 m0.0");
    r.s.seen.lock().unwrap().clear();
    let fin = r.ask(json!({"sampling": {"temperature": 0.9}})).await;
    assert_eq!(r.answers().pop().unwrap()["temperature"].as_f64(), Some(0.9));
    let (cid, tid) = (fin["message"]["turn"].as_i64().unwrap(), 0);
    let _ = tid;
    // ask again: the answer keeps its sampling (the one-off) when the request brings none
    let chat_id = r.call("GET", "/api/ai/projects/11/chats", None).await.1["chats"][0]["id"].as_i64().unwrap();
    let _ = cid;
    r.s.seen.lock().unwrap().clear();
    let fin = r.ask(json!({"regenerate": true, "chat_id": chat_id})).await;
    assert_eq!(fin["status"], "done", "{fin}");
    assert_eq!(r.answers().pop().unwrap()["temperature"].as_f64(), Some(0.9), "ask again keeps the answer's sampling");
    assert_eq!(fin["message"]["sampling"], "t0.9 p0.9 k0 m0.0");
    // an out-of-range one-off is a 422 and starts nothing
    let (st, v) = r.call("POST", "/api/ai/projects/11/turns", Some(json!({"text": "x", "sampling": {"top_p": 7}}))).await;
    assert_eq!(st, 422, "{v}");
}

#[tokio::test]
async fn deep_read_extracts_stay_cool_unless_the_user_sets_a_temperature() {
    let r = rig("wbs_deep", "plain-model").await;
    {
        let db = r.db();
        for i in 0..40 {
            let body = format!("The north gate watch number {i} reports on the gate, the gate wardens and the gate tolls. {}", "Gate gate gate lore. ".repeat(60));
            db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 'gate', ?3, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![1000 + i, format!("Gate watch {i}"), body]).unwrap();
        }
    }
    let extracts = |r: &Rig| -> Vec<Value> { r.s.seen.lock().unwrap().iter().filter(|v| v["messages"][0]["content"].as_str().unwrap_or("").contains("extracting facts")).cloned().collect() };
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"top_p": 0.8}}))).await;
    r.ask(json!({"window": 8192, "deep": true, "text": "What is known about the north gate?"})).await;
    let ex = extracts(&r);
    assert!(!ex.is_empty());
    assert!(ex.iter().all(|e| e["temperature"].as_f64() == Some(0.2) && e["top_p"].as_f64() == Some(0.8)), "extracts: low temperature, the user's other settings: {ex:?}");
    let ans = r.answers().pop().unwrap();
    assert!(ans.get("temperature").is_none() && ans["top_p"].as_f64() == Some(0.8), "an ordinary model with no profile and no setting sends no temperature: {ans}");
    r.s.seen.lock().unwrap().clear();
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"sampling": {"temperature": 0.7}}))).await;
    r.ask(json!({"window": 8192, "deep": true, "text": "What is known about the north gate?"})).await;
    assert!(extracts(&r).iter().all(|e| e["temperature"].as_f64() == Some(0.7)), "an explicit temperature also applies to extracts");
}

#[tokio::test]
async fn the_script_follow_up_follows_the_project_unless_the_request_says() {
    let r = rig("wbs_followup", "plain-model").await;
    let script = || vec![json!({"content": "Compute:\n```nd-script\nprint(10 * 3);\n```\n"})];
    let run = |extra: Value| { let r = &r; async move {
        r.s.seen.lock().unwrap().clear();
        for _ in 0..3 { r.s.queue.lock().unwrap().push_back(script()); }
        let fin = r.ask(extra).await;
        assert_eq!(fin["status"], "done", "{fin}");
        r.answers().len()
    } };
    assert!(run(json!({})).await >= 2, "default on: the output goes back to the model");
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"script_followup": false}))).await;
    assert_eq!(run(json!({})).await, 1, "the project says off");
    assert!(run(json!({"script_followup": true})).await >= 2, "the request's own value wins");
    r.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"script_followup": true}))).await;
    assert_eq!(run(json!({"script_followup": false})).await, 1);
}

#[tokio::test]
async fn separated_reasoning_never_reaches_the_saved_answer_and_structured_steps_skip_it() {
    let r = rig("wbs_reasoning", INKLING).await;
    r.s.queue.lock().unwrap().push_back(vec![json!({"reasoning_content": "Hmm, the guild... "}), json!({"reasoning_content": "yes."}), json!({"content": "The Iron Guild rules it."})]);
    let fin = r.ask(json!({"think": "high", "tier": "high"})).await;
    assert_eq!(fin["status"], "done", "{fin}");
    assert_eq!(fin["message"]["content"], "The Iron Guild rules it.", "{fin}");
    assert!(!fin["message"].to_string().contains("Hmm, the guild"), "the reasoning is not in the saved answer");
    // a native effort model answers in one request, with its level (no extra written-notes passes)
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "no wasted passes: {seen:?}");
    assert_eq!(seen[0]["reasoning_effort"], "high");
}

const QWEN: &str = "unsloth/Qwen3.8-27B-GGUF";

async fn deep_rig(name: &str, model: &str) -> Rig {
    let r = rig(name, model).await;
    let db = r.db();
    for i in 0..40 {
        let body = format!("The north gate watch number {i} reports on the gate, the gate wardens and the gate tolls. {}", "Gate gate gate lore. ".repeat(60));
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 'gate', ?3, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![1000 + i, format!("Gate watch {i}"), body]).unwrap();
    }
    drop(db);
    r
}

fn extracts(r: &Rig) -> Vec<Value> {
    r.s.seen.lock().unwrap().iter().filter(|v| v["messages"][0]["content"].as_str().unwrap_or("").contains("extracting facts")).cloned().collect()
}

#[tokio::test]
async fn inkling_is_never_sent_effort_none_unless_the_model_opted_in() {
    let r = deep_rig("wbs_nonone", INKLING).await;
    // chat with the Effort off, and the Deep read's extracts: the lowest level the template has, never none
    r.ask(json!({"window": 8192, "deep": true, "text": "What is known about the north gate?"})).await;
    let ex = extracts(&r);
    assert!(!ex.is_empty(), "the deep read ran");
    for e in &ex {
        assert_eq!((e["reasoning_effort"].as_str(), e["chat_template_kwargs"]["reasoning_effort"].as_str(), e["chat_template_kwargs"]["enable_thinking"].as_bool()), (Some("minimal"), Some("minimal"), Some(false)), "{e}");
    }
    assert_eq!(r.answers().pop().unwrap()["reasoning_effort"], "minimal");
    // a level the user picked is sent as it is (chat keeps the Effort)
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({"think": "high", "tier": "high"})).await;
    assert_eq!(r.answers().pop().unwrap()["reasoning_effort"], "high");
    // the experimental per-model switch brings effort none back, for chat and extracts alike
    r.set_global(&format!("UPDATE app_settings SET ollama_model_overrides_json = '{}'", json!({INKLING: {"short_none": true}})));
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({"window": 8192, "deep": true, "text": "What is known about the north gate?"})).await;
    assert!(extracts(&r).iter().all(|e| e["reasoning_effort"] == "none"), "{:?}", extracts(&r));
    assert_eq!(r.answers().pop().unwrap()["reasoning_effort"], "none");
    // Studio's own list of levels (or the model's) decides the lowest one
    r.set_global(&format!("UPDATE app_settings SET ollama_model_overrides_json = '{}'", json!({INKLING: {"thinking_levels": ["low", "medium", "high"]}})));
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({})).await;
    assert_eq!(r.answers().pop().unwrap()["reasoning_effort"], "low");
    // with the profile off nothing is sent at all
    r.set_global(&format!("UPDATE app_settings SET ollama_model_overrides_json = '{}'", json!({INKLING: {"profile": false}})));
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({})).await;
    assert!(r.answers().pop().unwrap().get("reasoning_effort").is_none());
}

#[tokio::test]
async fn qwen_reasoning_is_its_switch_and_its_levels_and_never_none() {
    let r = deep_rig("wbs_qwen", QWEN).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/think-levels", None).await;
    assert_eq!((v["levels"].clone(), v["native"].clone()), (json!(["off", "low", "medium", "high", "xhigh"]), json!(true)), "{v}");
    // Effort off: the thinking switch off, no level; sampling is the non-thinking set
    r.ask(json!({})).await;
    let sent = r.answers().pop().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    assert!(sent.get("reasoning_effort").is_none());
    assert_eq!((sent["temperature"].as_f64(), sent["top_p"].as_f64(), sent["top_k"].as_i64()), (Some(0.7), Some(0.8), Some(20)), "{sent}");
    // a level: the switch on and the level sent; no extra written-notes passes (the template reasons natively); the thinking sampling set
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({"think": "medium", "tier": "medium"})).await;
    let seen = r.s.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "no extra passes: {seen:?}");
    assert_eq!((seen[0]["chat_template_kwargs"].clone(), seen[0]["reasoning_effort"].clone()), (json!({"enable_thinking": true, "reasoning_effort": "medium"}), json!("medium")), "{}", seen[0]);
    assert_eq!((seen[0]["temperature"].as_f64(), seen[0]["top_p"].as_f64()), (Some(1.0), Some(0.95)));
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({"think": "xhigh", "tier": "high"})).await;
    assert_eq!(r.answers().pop().unwrap()["reasoning_effort"], "xhigh");
    // the Deep read's extracts are short steps: the switch off, no level
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({"window": 8192, "deep": true, "think": "xhigh", "tier": "high", "text": "What is known about the north gate?"})).await;
    let ex = extracts(&r);
    assert!(!ex.is_empty());
    assert!(ex.iter().all(|e| e["chat_template_kwargs"] == json!({"enable_thinking": false}) && e.get("reasoning_effort").is_none()), "{ex:?}");
    // a Settings default the template would reject (Qwen raises on max / none / minimal) is not sent
    r.db().execute("INSERT INTO nd_prefs (key, value) VALUES ('thinking_effort', 'max') ON CONFLICT(key) DO UPDATE SET value = excluded.value", []).unwrap();
    r.s.seen.lock().unwrap().clear();
    r.ask(json!({"think": "low", "tier": "low"})).await;
    let sent = r.answers().pop().unwrap();
    assert_eq!(sent["reasoning_effort"], "low", "the Workbench's own level wins over Settings");
}

#[tokio::test]
async fn a_reasoning_block_the_server_did_not_split_never_reaches_the_saved_answer() {
    for (model, name) in [(QWEN, "wbs_leak_q"), (INKLING, "wbs_leak_i")] {
        let r = rig(name, model).await;
        // Qwen3.x: the template opened the block, so only the closing tag comes back, in pieces
        r.s.queue.lock().unwrap().push_back(vec![json!({"content": "The user wants the ruler. Check S1... it says the Iron"}), json!({"content": " Guild.\n</thi"}), json!({"content": "nk>\n\nThe Iron Guild rules it [S1]."})]);
        let fin = r.ask(json!({"think": "off"})).await;
        assert_eq!(fin["status"], "done", "{fin}");
        assert_eq!(fin["message"]["content"], "The Iron Guild rules it [S1].", "{model}: {fin}");
        assert!(!fin["message"].to_string().contains("Check S1"), "{fin}");
        // a complete span, and Inkling's own thinking token span
        r.s.queue.lock().unwrap().push_back(vec![json!({"content": "<think>hmm</think>Answer one."})]);
        let fin = r.ask(json!({"think": "off"})).await;
        assert_eq!(fin["message"]["content"], "Answer one.");
        r.s.queue.lock().unwrap().push_back(vec![json!({"content": "<|content_thinking|>hmm<|end_message|>Answer two."})]);
        let fin = r.ask(json!({"think": "off"})).await;
        assert_eq!(fin["message"]["content"], "Answer two.", "{fin}");
    }
}

/// (SM-07) A chat answer carries the penalties from Settings; the ones Studio's chat route has no field for stay out.
#[tokio::test]
async fn a_chat_answer_carries_the_penalties_from_settings() {
    let r = rig("wbs_penalties", "plain-model").await;
    r.set_global("UPDATE app_settings SET ollama_presence_penalty = 1.2, ollama_frequency_penalty = 0.4, ollama_typical_p = 0.9, ollama_repeat_last_n = 64");
    r.ask(json!({})).await;
    let sent = r.answers().pop().unwrap();
    assert_eq!((sent["presence_penalty"].as_f64(), sent["frequency_penalty"].as_f64()), (Some(1.2), Some(0.4)), "{sent}");
    assert!(sent.get("typical_p").is_none() && sent.get("repeat_last_n").is_none(), "{sent}");
}
