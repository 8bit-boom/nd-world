//! Output language (docs/WORKBENCH_LANGUAGE.md): every flow's request ends with the chosen language, one-message choices, invalid values, wrong-script
//! answers, and what stays in another language (names, picture prompts). The model is a scripted mock.
mod common;
use axum::body::Body;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PROJECT: &str = "/api/ai/projects/11";
const RU: &str = "Write in Russian. Пиши по-русски.";

#[derive(Clone, Default)]
struct Model {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<String>>>,
}

fn router(m: Model) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let m = m.clone();
        async move {
            let reply = |kind: &str, body: String| axum::response::Response::builder().header("content-type", kind).body(Body::from(body)).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply("application/json", json!({"data": []}).to_string());
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            m.seen.lock().unwrap().push(v.clone());
            let text = m.answers.lock().unwrap().pop_front().unwrap_or_else(|| "{}".into());
            if v["stream"] == true {
                return reply("text/event-stream", format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}, "finish_reason": "stop"}]})));
            }
            reply("application/json", json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}).to_string())
        }
    }))
}

struct Rig {
    t: common::TestApp,
    m: Model,
}

async fn rig(name: &str) -> Rig {
    let m = Model::default();
    let url = common::mock_studio(router(m.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate.', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    drop(db);
    Rig { t, m }
}

fn text_of(request: &Value) -> String {
    request["messages"].as_array().into_iter().flatten().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n")
}
/// the last message of a request: where the instruction has to be
fn last_of(request: &Value) -> String {
    request["messages"].as_array().and_then(|a| a.last()).and_then(|m| m["content"].as_str()).unwrap_or("").trim_end().to_string()
}

impl Rig {
    async fn send(&self, cookie: &str, method: &str, path: &str, body: Option<Value>, headers: &[(&str, &str)]) -> (u16, Value) {
        let (st, _, text) = common::send(&self.t.app, method, path, cookie, body, headers).await;
        (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.send(&self.t.gm, method, path, body, &[]).await
    }
    fn push(&self, text: &str) {
        self.m.answers.lock().unwrap().push_back(text.to_string());
    }
    fn requests(&self) -> Vec<Value> {
        self.m.seen.lock().unwrap().clone()
    }
    fn forget(&self) {
        self.m.seen.lock().unwrap().clear();
        self.m.answers.lock().unwrap().clear();
    }
    async fn choose(&self, language: &str) {
        let (st, v) = self.call("POST", &format!("{PROJECT}/wb-settings"), Some(json!({"output_language": language}))).await;
        assert_eq!(st, 200, "{v}");
    }
    /// A chat turn, waited for: (the turn as the page sees it, its id)
    async fn turn(&self, extra: Value) -> (Value, i64) {
        let mut body = json!({"client_key": format!("k{}", self.requests().len() as u64 * 1000 + rand_key()), "text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0,
            "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}\n\nBe brief."});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let (st, v) = self.call("POST", &format!("{PROJECT}/turns"), Some(body)).await;
        assert_eq!(st, 200, "{v}");
        let tid = v["turn_id"].as_i64().unwrap();
        for _ in 0..400 {
            let (_, t) = self.call("GET", &format!("{PROJECT}/turns/{tid}"), None).await;
            if t["status"] != "running" {
                return (t, tid);
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("turn {tid} never finished");
    }
    /// Until the model has been asked at least once, then give the request
    async fn first_request(&self) -> Value {
        for _ in 0..400 {
            if let Some(r) = self.requests().first() {
                return r.clone();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the model was not asked");
    }
    async fn entity_step(&self, idea: &str, body: Value, cookie_lang: &str) -> (i64, Value) {
        let drafts = format!("{PROJECT}/entity-drafts");
        let (st, v) = self.call("POST", &drafts, Some(json!({"idea": idea}))).await;
        assert_eq!(st, 200, "{v}");
        let did = v["draft"]["id"].as_i64().unwrap();
        let cookie = if cookie_lang.is_empty() { self.t.gm.clone() } else { format!("{}; nd_lang={cookie_lang}", self.t.gm) };
        let (st, v) = self.send(&cookie, "POST", &format!("{drafts}/{did}/run"), Some(body), &[]).await;
        assert_eq!(st, 202, "{v}");
        for _ in 0..600 {
            let (_, v) = self.call("GET", &format!("{drafts}/{did}"), None).await;
            if v["draft"]["run"]["state"] != "running" {
                return (did, v["draft"].clone());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the step did not end");
    }
}

fn rand_key() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::SeqCst)
}

#[tokio::test]
async fn automatic_follows_the_message_and_the_page() {
    let r = rig("lang_auto").await;
    r.push("Железная гильдия держит северные ворота.");
    r.turn(json!({"text": "Кто держит северные ворота в этом городе?"})).await;
    let last = last_of(&r.requests()[0]);
    assert!(last.ends_with(RU), "a Russian message on an English page: {last}");
    r.forget();
    r.push("The Iron Guild holds it.");
    r.turn(json!({"text": "Who holds the northern gate in this city?"})).await;
    let last = last_of(&r.requests()[0]);
    assert!(last.ends_with("Write in English."), "{last}");
    assert!(!text_of(&r.requests()[0]).contains("Reply in the language the user writes in"), "the page adds no line of its own");
}

#[tokio::test]
async fn the_saved_choice_a_one_message_override_and_the_message_itself() {
    let r = rig("lang_order").await;
    r.choose("de").await;
    r.push("Die Eisengilde hält das Tor.");
    r.turn(json!({})).await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in German."));
    assert!(text_of(&r.requests()[0]).contains("never translate"), "names stay: {}", text_of(&r.requests()[0]));
    r.forget();
    r.push("La Iron Guild tient la porte.");
    r.turn(json!({"output_language": "fr"})).await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in French."), "{}", last_of(&r.requests()[0]));
    let (_, settings) = r.call("GET", &format!("{PROJECT}/wb-settings"), None).await;
    assert_eq!(settings["settings"]["output_language"], "de", "one message does not change the setting: {settings}");
    r.forget();
    r.push("The Iron Guild holds the gate.");
    r.turn(json!({"text": "Who rules the north gate? Answer in English."})).await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in English."), "{}", last_of(&r.requests()[0]));
    r.forget();
    r.choose("other:Esperanto").await;
    r.push("La gildo regas.");
    r.turn(json!({})).await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in Esperanto."));
}

#[tokio::test]
async fn invalid_values_are_refused_and_players_cannot_set_it() {
    let r = rig("lang_refused").await;
    for bad in ["klingon", "other:", "other:<b>", "xx"] {
        let (st, v) = r.call("POST", &format!("{PROJECT}/wb-settings"), Some(json!({"output_language": bad}))).await;
        assert!(st == 400 || st == 422, "{bad}: {st} {v}");
        let (st, v) = r.call("POST", &format!("{PROJECT}/turns"), Some(json!({"client_key": format!("bad-{bad}"), "text": "hi", "output_language": bad, "system_template": "x {{EVIDENCE}}"}))).await;
        assert!(st == 422 || st == 400, "{bad}: {st} {v}");
    }
    common::add_user(&r.t, 7, "player@example.com", "player");
    let player = common::login(&r.t, "player@example.com", "pw").await;
    let (st, _) = r.send(&player, "POST", &format!("{PROJECT}/wb-settings"), Some(json!({"output_language": "fr"})), &[]).await;
    assert!(st == 401 || st == 403 || st == 404, "{st}");
    let (_, v) = r.call("GET", &format!("{PROJECT}/wb-settings"), None).await;
    assert_ne!(v["settings"]["output_language"], "fr");
}

#[tokio::test]
async fn an_answer_in_the_wrong_script_is_stopped_and_asked_once_more() {
    let r = rig("lang_drift").await;
    r.choose("ru").await;
    let english = "The Iron Guild holds the northern gate and takes a toll from every caravan that passes through it. ".repeat(6);
    r.push(&english);
    r.push("Железная гильдия держит северные ворота и берёт пошлину с каждого каравана.");
    let (turn, _) = r.turn(json!({})).await;
    let requests = r.requests();
    assert_eq!(requests.len(), 2, "one retry: {turn}");
    assert!(last_of(&requests[1]).contains("Пиши по-русски"), "{}", last_of(&requests[1]));
    assert!(turn["message"]["content"].as_str().unwrap().contains("гильдия"), "{turn}");
    assert!(turn["message"]["drift"].is_null(), "{turn}");
    // the second try is wrong too: kept, and the page is told
    r.forget();
    r.push(&english);
    r.push(&english);
    let (turn, _) = r.turn(json!({})).await;
    assert_eq!(r.requests().len(), 2);
    assert_eq!(turn["message"]["drift"]["code"], "ru", "{turn}");
}

#[tokio::test]
async fn continuing_keeps_the_language_and_a_picture_prompt_stays_english() {
    let r = rig("lang_continue").await;
    r.push("La Iron Guild tient la porte.");
    let (_, first) = r.turn(json!({"output_language": "fr"})).await;
    r.forget();
    r.push("Encore.");
    r.turn(json!({"text": "Continue writing from exactly where you stopped.", "continue_of": first})).await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in French."), "{}", last_of(&r.requests()[0]));
    r.forget();
    r.choose("ru").await;
    r.push("Вот.\n```text\na harbour at night\n```");
    r.turn(json!({"text": "Нарисуй гавань", "image_mode": true})).await;
    let last = last_of(&r.requests()[0]);
    assert!(last.contains("stays in English") && last.ends_with(RU), "{last}");
}

#[tokio::test]
async fn the_entities_tab_writes_in_the_chosen_language() {
    let r = rig("lang_entity").await;
    r.choose("ru").await;
    r.push("# Мара Восс\nSummary: A smuggler who keeps bees and pays the Iron Guild to look the other way every single night of the long northern winter.\n\n## Внешность\nПальто в пятнах воска.\n\nSecrets:\nОна доносит страже.");
    r.push("Контрабандистка, что держит пчёл и платит Iron Guild, чтобы та закрывала глаза.");
    r.push(r#"{"entities":[]}"#);
    let (_, draft) = r.entity_step("a smuggler", json!({"step": "write"}), "").await;
    let requests = r.requests();
    assert!(last_of(&requests[0]).ends_with(&format!("Write the entry now. {RU}")), "{}", last_of(&requests[0]));
    assert!(text_of(&requests[1]).contains("Rewrite the text above"), "only the wrong field is rewritten: {}", text_of(&requests[1]));
    assert!(draft["fields"]["summary"]["v"].as_str().unwrap().starts_with("Контрабандистка"), "{draft}");
    assert!(draft["run"]["note"].as_str().unwrap().contains("summary"), "{draft}");
    assert!(text_of(&requests[2]).contains("Russian"), "the facts are named in the language: {}", text_of(&requests[2]));
    let (_, list) = r.call("GET", &format!("{PROJECT}/entity-drafts"), None).await;
    assert_eq!(list["output_language"], "ru", "the tab shows the project's choice: {list}");
}

#[tokio::test]
async fn german_secrets_stay_the_gms_and_english_page_stays_english() {
    let r = rig("lang_entity_de").await;
    r.choose("de").await;
    r.push("# Mara Voss\nSummary: Eine Schmugglerin, die Bienen hält.\n\n## Aussehen\nEin Mantel voller Wachs.\n\nSecrets:\nSie berichtet der Stadtwache.");
    r.push("{}");
    let (_, draft) = r.entity_step("a smuggler", json!({"step": "write"}), "").await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in German."));
    assert!(draft["fields"]["gm_note"]["v"].as_str().unwrap().contains("Stadtwache"), "{draft}");
    assert!(!draft["fields"]["body"]["v"].as_str().unwrap().contains("Stadtwache"), "{draft}");
    r.forget();
    r.choose("auto").await;
    r.push("# Mara Voss\nSummary: A smuggler.\n\nShe keeps bees.");
    r.push("{}");
    r.entity_step("a smuggler", json!({"step": "write"}), "").await;
    assert!(last_of(&r.requests()[0]).ends_with("Write in English."), "{}", last_of(&r.requests()[0]));
}

#[tokio::test]
async fn questions_follow_the_language_and_the_built_in_ones_are_translated() {
    let r = rig("lang_questions").await;
    r.push("garbage");
    r.push("garbage");
    r.push("garbage");
    let (_, draft) = r.entity_step("a smuggler", json!({"step": "questions"}), "ja").await;
    assert!(r.first_request().await["messages"].to_string().contains("Write in Japanese."));
    let asked = draft["ask"]["ask"]["questions"].to_string();
    assert!(asked.contains("か？") || asked.contains('？'), "the built-in set is Japanese: {asked} {draft}");
}

#[tokio::test]
async fn jobs_and_tools_end_with_the_chosen_language() {
    let r = rig("lang_jobs").await;
    r.choose("es").await;
    let (st, v) = r.call("POST", &format!("{PROJECT}/batch"), Some(json!({"brief": "two dock workers", "count": 1}))).await;
    assert_eq!(st, 200, "{v}");
    let first = r.first_request().await;
    assert!(last_of(&first).ends_with("Write in Spanish."), "{}", last_of(&first));
    tokio::time::sleep(Duration::from_millis(500)).await;
    r.forget();
    r.push(r#"{"entities":[]}"#);
    let (_, v) = r.call("POST", &format!("{PROJECT}/drafts/from-text"), Some(json!({"text": "Mara Voss keeps bees."}))).await;
    let first = r.first_request().await;
    assert!(last_of(&first).ends_with("Write in Spanish."), "{}: {v}", last_of(&first));
    r.forget();
    let (_, v) = r.call("POST", &format!("{PROJECT}/suggest"), Some(json!({"field": "summary", "draft": {"name": "Mara"}}))).await;
    let first = r.first_request().await;
    assert!(text_of(&first).contains("Write in Spanish."), "{}: {v}", text_of(&first));
    r.forget();
    let (st, v) = r.call("POST", &format!("{PROJECT}/long-text"), Some(json!({"request": "The north gate and its tolls", "words": 2000}))).await;
    assert_eq!(st, 200, "{v}");
    let first = r.first_request().await;
    assert!(last_of(&first).ends_with("Write in Spanish."), "{}", last_of(&first));
}
