//! (SM-12, SM-13) One output format per turn, and no text in the prompt that contradicts it or names a block it does not define.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Seen = Arc<Mutex<Vec<Value>>>;

const CITE: &str = "Cite the passages you use as [S1], [S2] (their numbers). ";
const CANON: &str = "If the evidence does not cover something, say so plainly and do not invent canon. ";
const THINK: &str = "\n\nMethod: before you answer, work through the question step by step inside <think>...</think>: what the evidence says, whether each claim you are about to make is supported by it, what is unknown. Then give only the finished answer after the closing tag.";

struct Rig {
    t: common::TestApp,
    seen: Seen,
}

async fn rig(name: &str) -> Rig {
    let seen: Seen = Default::default();
    let inner = seen.clone();
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let seen = inner.clone();
        async move {
            let reply = |status: u16, kind: &str, body: String| axum::response::Response::builder().status(status).header("content-type", kind).body(Body::from(body)).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(404, "application/json", "{}".into());
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            seen.lock().unwrap().push(body);
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": "Fine."}}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }));
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate and taxes every caravan.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    Rig { t, seen }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
    async fn ask_mode(&self, mode: &str) {
        self.call("POST", "/api/ai/projects/11/wb-settings", Some(json!({"ask_mode": mode}))).await;
    }
    /// The system message and the built last message of one finished turn, sent with the page's opening text
    async fn system(&self, extra: Value) -> String {
        self.seen.lock().unwrap().clear();
        let template = format!("You answer for the GM. {CITE}{CANON}Be brief.\n\nEVIDENCE for the latest question:\n{{{{EVIDENCE}}}}{THINK}");
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": template});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..600 {
            if self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await["status"] != "running" {
                return common::prompt_of(&self.seen.lock().unwrap()[0]);
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }
}

/// Which format texts a prompt holds: (entity text, draft)
fn formats(s: &str) -> (bool, bool) {
    (s.contains("PASTE-READY ENTITY TEXT"), s.contains("MAKING ENTITIES"))
}

/// (SM-13) nothing names a block, a field or a layout that the prompt does not define
fn check_nothing_points_at_nothing(s: &str, what: &str) {
    for (names, defined_by) in [
        ("notes block", "```nd-text field: notes"),
        ("nd-text", "PASTE-READY ENTITY TEXT"),
        ("nd-draft", "MAKING ENTITIES"),
        ("`secrets`", "MAKING ENTITIES"),
        ("nd-ask", "```nd-ask\n{"),
        ("layout", "DESCRIPTION FORMAT (markdown"),
        ("offer variants", "OPTIONS AS VARIANTS"),
    ] {
        assert!(!s.contains(names) || s.contains(defined_by), "{what}: \"{names}\" without {defined_by:?}:\n{s}");
    }
}

#[tokio::test]
async fn a_message_that_reads_both_ways_gets_one_format() {
    let r = rig("output_one").await;
    for (text, want) in [("Опиши новую фракцию в гавани", (false, true)), ("Опиши гильдию воров", (true, false)), ("Create a new NPC and write their description", (false, true)), ("Write the description of the Arena", (true, false)), ("Who rules the north gate?", (false, false))] {
        for light in ["on", "off"] {
            let s = r.system(json!({"text": text, "light": light})).await;
            assert_eq!(formats(&s), want, "{text} ({light}): {s}");
            assert_eq!(s.contains("CREATION BRIEF"), want.1, "{text}: the brief belongs to drafts");
        }
    }
    // the page's switches win; with both on, ✨ Create
    let new = "Create a new smith";
    assert_eq!(formats(&r.system(json!({"text": new, "paste_ready": true})).await), (true, false));
    assert_eq!(formats(&r.system(json!({"paste_ready": true, "create": true})).await), (false, true));
    assert_eq!(formats(&r.system(json!({"text": "Write the description of the Arena", "create": true})).await), (false, true));
}

#[tokio::test]
async fn no_output_and_creativity_names_a_block_it_does_not_define() {
    let r = rig("output_blocks").await;
    for mode in ["when_needed", "assume", "never"] {
        r.ask_mode(mode).await;
        for light in ["on", "off"] {
            for (name, extra, want) in [("answer", json!({}), (false, false)), ("entity text", json!({"paste_ready": true}), (true, false)), ("draft", json!({"create": true}), (false, true))] {
                for (level, words) in [("lore", "stick to the lore"), ("gaps", "fill small gaps"), ("inventive", "be inventive"), ("wild", "go wild")] {
                    let mut e = extra.clone();
                    e["light"] = json!(light);
                    e["creativity"] = json!(level);
                    e["length_words"] = json!(600);
                    let s = r.system(e).await;
                    let what = format!("{name}, {level}, {mode}, small {light}");
                    assert_eq!(formats(&s), want, "{what}");
                    assert_eq!(s.contains(words), name != "answer", "{what}");
                    check_nothing_points_at_nothing(&s, &what);
                    // the page's "do not invent canon" is for plain answers only; citation marks are not asked of text that must not hold them
                    assert_eq!((s.contains(CANON), s.contains(CITE)), (name == "answer", name == "answer"), "{what}: {s}");
                }
            }
        }
    }
}

/// The blocks each format's prompt is made of, for a large model with questions allowed
#[tokio::test]
async fn the_texts_of_each_output() {
    let r = rig("output_texts").await;
    let parts = ["PASTE-READY ENTITY TEXT", "DESCRIPTION FORMAT", "HOW MUCH TO ADD", "LENGTH:", "MAKING ENTITIES", "CREATION BRIEF", "ASKING THE GM", "OPTIONS AS VARIANTS", "ask the questions first and write the blocks after", "every variant holds its own"];
    for (name, extra, want) in [
        ("answer", json!({}), vec!["ASKING THE GM", "OPTIONS AS VARIANTS"]),
        ("entity text", json!({"paste_ready": true}), vec!["PASTE-READY ENTITY TEXT", "DESCRIPTION FORMAT", "HOW MUCH TO ADD", "LENGTH:", "ASKING THE GM", "OPTIONS AS VARIANTS", "ask the questions first and write the blocks after", "every variant holds its own"]),
        ("draft", json!({"create": true}), vec!["HOW MUCH TO ADD", "LENGTH:", "MAKING ENTITIES", "CREATION BRIEF", "ASKING THE GM", "OPTIONS AS VARIANTS"]),
    ] {
        // a project that asks before creating: the prompt of a draft turn carries the rules for asking
        r.ask_mode(if name == "draft" { "creation" } else { "when_needed" }).await;
        let mut e = extra.clone();
        e["light"] = json!("off");
        e["length_words"] = json!(100);
        let s = r.system(e).await;
        let got: Vec<&str> = parts.iter().copied().filter(|p| s.contains(p)).collect();
        let want: Vec<&str> = parts.iter().copied().filter(|p| want.contains(p)).collect();
        assert_eq!(got, want, "{name}: {s}");
    }
}

#[tokio::test]
async fn a_small_model_hears_of_options_and_assumptions_only_when_they_matter() {
    let r = rig("output_small").await;
    for light in ["on", "compact"] {
        r.ask_mode("when_needed").await;
        assert!(!r.system(json!({"light": light})).await.contains("::: variant"), "{light}: no options asked for");
        let s = r.system(json!({"light": light, "text": "Give me two options for the gate tax"})).await;
        assert!(s.contains("OPTIONS AS VARIANTS") && s.contains("OPTIONS AND QUESTIONS TOGETHER"), "{s}");
        // assume mode: no block of assumptions, one plain line
        r.ask_mode("assume").await;
        let s = r.system(json!({"light": light})).await;
        assert!(s.contains("state your assumption in one line") && !s.contains("nd-ask") && !s.contains("Do not stop to ask"), "{s}");
    }
    // a large model keeps both, and the block of assumptions is now shown
    let s = r.system(json!({"light": "off"})).await;
    assert!(s.contains("Do not stop to ask the GM questions") && s.contains("```nd-ask\n{\"questions\""), "{s}");
    r.ask_mode("when_needed").await;
    assert!(r.system(json!({"light": "off"})).await.contains("OPTIONS AS VARIANTS"));
}

#[tokio::test]
async fn the_written_think_block_is_only_asked_of_a_model_without_reasoning() {
    let r = rig("output_think").await;
    let low = json!({"think": "low", "tier": "low"});
    assert!(r.system(low.clone()).await.contains("<think>"));
    let mut native = low;
    native["native"] = json!(true);
    assert!(!r.system(native).await.contains("<think>"));
}

/// A project that asks before creating adds the draft rules to every turn; a plain question there still must not invent canon.
#[tokio::test]
async fn a_plain_question_in_an_ask_before_creating_project_keeps_the_canon_rule() {
    let r = rig("output_mode_only").await;
    r.ask_mode("creation").await;
    let s = r.system(json!({})).await;
    assert!(s.contains(CANON) && s.contains(CITE) && s.contains("MAKING ENTITIES"), "{s}");
    let s = r.system(json!({"text": "Create a new smith"})).await;
    assert!(!s.contains(CANON) && s.contains("MAKING ENTITIES"), "{s}");
}
