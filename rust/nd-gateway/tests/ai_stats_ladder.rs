//! A stats build against a model that misbehaves the way real ones do (Unsloth Studio with Inkling 2 Mini / Qwen3.8 27B): the answer in a fence or in prose,
//! reasoning that eats the whole output budget, a cut-off object, a refused `response_format`, plain text, a plain list. Every case ends in a usable draft
//! or in a specific reason, the requests show the budget and the order of the tries, and the dialog's "What the model said" log is kept for the GM.
mod common;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// One scripted reply of the mock Studio.
#[derive(Clone)]
enum Reply {
    /// 200 with this content
    Say(String),
    /// 200 with content, reasoning_content and a finish_reason
    Full { content: String, reasoning: String, finish: String },
    /// an HTTP error with this message
    Err(u16, String),
}

fn say(s: &str) -> Reply {
    Reply::Say(s.to_string())
}

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    script: Arc<Mutex<VecDeque<Reply>>>,
    /// when the script is empty: what to do (None = a plain TANK answer)
    fallback: Arc<Mutex<Option<Reply>>>,
    /// a Studio that really counts tokens: (tokens of hidden reasoning when thinking is on, when it is off); the answer needs `JSON_TOKENS`
    realistic: Option<(i64, i64)>,
}

const TANK: &str = "{\"label\":\"Tank\",\"fields\":{\"health\":\"24\",\"armor\":\"3\"},\"lines\":[{\"key\":\"Health\",\"value\":\"24\",\"cite\":\"R1\"},{\"key\":\"Speed\",\"value\":\"6 m\",\"invented\":true,\"why\":\"spiders are quick\"}],\"sections\":[{\"title\":\"Tactics\",\"markdown\":\"Holds the door.\"}],\"assumptions\":[\"four players at tier 2\"]}";

/// The size of a real stat block answer, in tokens (3 characters each), for the realistic mock.
const JSON_TOKENS: i64 = 2_600;

fn big_answer() -> String {
    // a complete draft that is JSON_TOKENS long: a long Tactics section
    let pad = "It circles the pier and waits for the lamp to gutter. ".repeat(((JSON_TOKENS * 3) as usize) / 54);
    format!("{{\"label\":\"Tank\",\"fields\":{{\"health\":\"24\",\"armor\":\"3\"}},\"lines\":[{{\"key\":\"Health\",\"value\":\"24\",\"cite\":\"R1\"}}],\"sections\":[{{\"title\":\"Tactics\",\"markdown\":\"{pad}\"}}]}}")
}

fn router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(404, json!({"data": []}));
            }
            let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            s.seen.lock().unwrap().push(v.clone());
            if let Some((think_on, think_off)) = s.realistic {
                // hidden reasoning is paid for from max_tokens first; the answer gets what is left
                let max = v["max_tokens"].as_i64().unwrap_or(i64::MAX / 4);
                let thinking = v["chat_template_kwargs"]["enable_thinking"] == json!(true);
                let spent = if thinking { think_on } else { think_off };
                let left = max - spent;
                if left <= 0 {
                    return reply(200, json!({"choices": [{"message": {"content": "", "reasoning_content": "Let me think about the spider. ".repeat(50)}, "finish_reason": "length"}]}));
                }
                let full = big_answer();
                let room = (left * 3) as usize;
                let (content, finish) = if full.len() <= room { (full, "stop") } else { (full[..room].to_string(), "length") };
                return reply(200, json!({"choices": [{"message": {"content": content, "reasoning_content": "Thinking it over."}, "finish_reason": finish}]}));
            }
            let next = s.script.lock().unwrap().pop_front().or_else(|| s.fallback.lock().unwrap().clone()).unwrap_or(Reply::Say(TANK.to_string()));
            match next {
                Reply::Say(c) => reply(200, json!({"choices": [{"message": {"content": c}, "finish_reason": "stop"}]})),
                Reply::Full { content, reasoning, finish } => reply(200, json!({"choices": [{"message": {"content": content, "reasoning_content": reasoning}, "finish_reason": finish}]})),
                Reply::Err(code, msg) => reply(code, json!({"error": {"message": msg}})),
            }
        }
    }))
}

async fn world(db_name: &str, studio: Studio) -> (common::TestApp, Studio) {
    let url = common::mock_studio(router(studio.clone())).await;
    let t = common::start(db_name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Stat Block L', 'sb-l', '[{\"id\":\"health\",\"label\":\"Health / HP\",\"type\":\"number\",\"section\":\"Stat Block\"},{\"id\":\"armor\",\"label\":\"Armor\",\"type\":\"number\",\"section\":\"Stat Block\"}]')", []).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='sb-l'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (601, 1, 'creature', 'Cistern Widow', 'A big spider', 'It waits under the pier.\n\n## Stats\n* **Health**: 18\n', 'spider', 1, ?1, '{\"health\":\"18\",\"armor\":\"2\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![tpl]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (602, 1, 'creature', 'Pier Lurker', 'Waits.\n\n## Stats\n* **Health**: 9\n', 1, ?1, '{\"health\":\"9\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![tpl]).unwrap();
    db.execute("UPDATE worlds SET rules_md='## Monsters\nHealth = 5 per tier. Armor 2 for a large beast.\n' WHERE id=1", []).unwrap();
    drop(db);
    (t, studio)
}

fn studio(script: Vec<Reply>) -> Studio {
    Studio { seen: Default::default(), script: Arc::new(Mutex::new(script.into())), fallback: Default::default(), realistic: None }
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn poll(t: &common::TestApp, rid: i64) -> Value {
    for _ in 0..300 {
        let (st, v) = call(t, "GET", &format!("/api/ai-stats/runs/{rid}"), None).await;
        assert_eq!(st, 200, "{v}");
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("run {rid} never finished");
}

async fn run_with(t: &common::TestApp, key: &str, extra: Value) -> Value {
    let mut body = json!({"client_key": key});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        body[k] = v;
    }
    let (st, v) = call(t, "POST", "/api/entities/601/ai-stats", Some(body)).await;
    assert_eq!(st, 200, "{v}");
    poll(t, v["run_id"].as_i64().unwrap()).await
}

async fn run(t: &common::TestApp, key: &str) -> Value {
    run_with(t, key, json!({})).await
}

fn requests(s: &Studio) -> Vec<Value> {
    s.seen.lock().unwrap().clone()
}

// ── the answer is in the wrong wrapper ───────────────────────────────────────────────

#[tokio::test]
async fn fenced_json_is_a_draft_on_the_first_try() {
    let (t, s) = world("lad_fence.db", studio(vec![say(&format!("```json\n{TANK}\n```"))])).await;
    let done = run(&t, "f1").await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["drafts"][0]["built"]["custom_fields"]["health"], "24");
    assert_eq!(done["drafts"][0]["via"]["try"], 1);
    assert_eq!(requests(&s).len(), 1, "no second request for a fenced answer");
}

#[tokio::test]
async fn prose_around_the_json_and_a_think_block_are_ignored() {
    let (t, s) = world("lad_prose.db", studio(vec![say(&format!("Sure, here is the stat block for the widow:\n\n{TANK}\n\nI hope that helps! {{just kidding}}"))])).await;
    let done = run(&t, "p1").await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["drafts"][0]["label"], "Tank");
    assert_eq!(requests(&s).len(), 1);

    let (t, s) = world("lad_think.db", studio(vec![say(&format!("<think>The rules say {{\"label\": \"decoy\"}} maybe.</think>\n{TANK}"))])).await;
    let done = run(&t, "t1").await;
    assert_eq!(done["drafts"][0]["label"], "Tank", "{done}");
    assert_eq!(requests(&s).len(), 1);
    // Qwen3.x: the template opens the block, only the closing tag comes back
    let (t, _s) = world("lad_think2.db", studio(vec![say(&format!("Let me work out the armor... {{\"x\": 1}}\n</think>\n\n{TANK}"))])).await;
    let done = run(&t, "t2").await;
    assert_eq!(done["drafts"][0]["label"], "Tank", "{done}");
}

#[tokio::test]
async fn damaged_json_is_repaired_without_asking_again() {
    let damaged = "{\n  // stats\n  \"label\": 'Tank',\n  \"fields\": {\"health\": 24, \"armor\": \"3\",},\n  \"lines\": [{\"key\": \"Health\", \"value\": 24, \"cite\": \"R1\",}],\n  \"assumptions\": [\"four players\",],\n}";
    let (t, s) = world("lad_damaged.db", studio(vec![say(damaged)])).await;
    let done = run(&t, "d1").await;
    assert_eq!(done["status"], "done", "{done}");
    let d = &done["drafts"][0];
    assert_eq!(d["label"], "Tank");
    assert_eq!(d["built"]["custom_fields"]["health"].to_string().trim_matches('"'), "24", "a number for a number field");
    assert_eq!(d["lines"][0]["value"], "24", "a number where text was expected is text");
    assert_eq!(requests(&s).len(), 1);
}

// ── the model runs out of room ───────────────────────────────────────────────────────

#[tokio::test]
async fn reasoning_only_with_finish_length_is_asked_again_with_a_bigger_budget_and_no_schema() {
    let spent = Reply::Full { content: String::new(), reasoning: "Let me think about the spider and its pier. ".repeat(200), finish: "length".into() };
    let (t, s) = world("lad_spent.db", studio(vec![spent, say(TANK)])).await;
    let done = run(&t, "r1").await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["drafts"][0]["via"]["try"], 2);
    assert_eq!(done["drafts"][0]["via"]["mode"], "plain");
    let seen = requests(&s);
    assert_eq!(seen.len(), 2, "one request per try");
    assert_eq!(seen[0]["response_format"]["type"], "json_schema", "try 1 asks for the schema");
    assert!(seen[1].get("response_format").is_none(), "try 2 is plain");
    let (m1, m2) = (seen[0]["max_tokens"].as_i64().unwrap(), seen[1]["max_tokens"].as_i64().unwrap());
    assert!(m1 >= 4_000, "far more than the old 1500: {m1}");
    assert!(m2 > m1, "the second try has a bigger budget: {m1} then {m2}");
    assert_eq!(seen[1]["chat_template_kwargs"]["enable_thinking"], json!(false), "and does not think");
    assert!(seen[1]["messages"][1]["content"].as_str().unwrap().contains("Reply with only the JSON object"), "with the plain instruction");
    // the dialog's log
    let log = &done["attempts"]["1"];
    assert_eq!(log[0]["outcome"], "ran_out");
    assert_eq!(log[0]["finish"], "length");
    assert!(log[0]["reasoning_chars"].as_i64().unwrap() > 1_000);
    assert_eq!(log[0]["content_chars"], 0);
    assert!(log[0]["reasoning_head"].as_str().unwrap().contains("Let me think"));
    assert_eq!(log[1]["outcome"], "ok");
    assert_eq!(log[1]["mode"], "plain");
}

#[tokio::test]
async fn the_old_budget_could_not_work_and_the_new_one_does_against_a_studio_that_counts_tokens() {
    // reasoning costs 3000 tokens with thinking on and 800 with it off ("minimal does not fully disable reasoning"); the stat block itself is 2600 tokens.
    // With the old 1500 the model never reaches its answer; with the budget of this change the first try is enough.
    let s = Studio { realistic: Some((3_000, 800)), ..studio(vec![]) };
    let (t, s) = world("lad_real.db", s).await;
    let done = run(&t, "q1").await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["drafts"][0]["via"]["try"], 1, "{}", done["attempts"]);
    assert_eq!(done["drafts"][0]["cut"], false);
    let seen = requests(&s);
    assert_eq!(seen.len(), 1);
    let max = seen[0]["max_tokens"].as_i64().unwrap();
    assert!(max > 800 + JSON_TOKENS, "room for the reasoning and the whole answer: {max}");
    // the same model with Thinking on: the headroom grows with the effort
    let s2 = Studio { realistic: Some((6_000, 800)), ..studio(vec![]) };
    let (t2, s2) = world("lad_real2.db", s2).await;
    let done = run_with(&t2, "q2", json!({"think": "medium"})).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen2 = requests(&s2);
    assert!(seen2[0]["max_tokens"].as_i64().unwrap() > 6_000 + JSON_TOKENS, "{}", seen2[0]["max_tokens"]);
    assert!(seen2[0]["max_tokens"].as_i64().unwrap() > max, "more thinking, more room");
}

#[tokio::test]
async fn too_small_a_budget_is_raised_by_the_ladder() {
    // a Studio whose reasoning costs 5000 even with thinking off: try 1 (about 6000 in all) cannot finish the 2600-token answer, try 2 and its larger budget can
    let s = Studio { realistic: Some((5_000, 5_000)), ..studio(vec![]) };
    let (t, s) = world("lad_raise.db", s).await;
    let done = run(&t, "u1").await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = requests(&s);
    assert!(seen.len() >= 2, "{}", done["attempts"]);
    assert_eq!(done["attempts"]["1"][0]["outcome"], "cut", "{}", done["attempts"]);
    assert!(seen[1]["max_tokens"].as_i64().unwrap() > seen[0]["max_tokens"].as_i64().unwrap());
    assert_eq!(done["drafts"][0]["cut"], false, "a complete answer from a later try replaces the cut one: {done}");
}

#[tokio::test]
async fn a_truncated_object_is_closed_and_marked_when_no_try_does_better() {
    let cut = "{\"label\":\"Tank\",\"fields\":{\"health\":\"24\",\"armor\":\"3\"},\"lines\":[{\"key\":\"Health\",\"value\":\"24\",\"cite\":\"R1\"},{\"key\":\"Speed\",\"va";
    let full = Reply::Full { content: cut.into(), reasoning: String::new(), finish: "length".into() };
    let s = studio(vec![full.clone(), full.clone(), full]);
    let (t, s) = world("lad_cut.db", s).await;
    let done = run(&t, "c1").await;
    assert_eq!(done["status"], "done", "a cut-short draft is still a draft: {done}");
    let d = &done["drafts"][0];
    assert_eq!(d["cut"], true);
    assert_eq!(d["built"]["custom_fields"]["health"], "24");
    assert!(d["flags"].as_array().unwrap().iter().any(|f| f["code"] == "cut_short" && f["level"] == "warn"), "{:?}", d["flags"]);
    assert_eq!(requests(&s).len(), 3, "the ladder was climbed to the end before settling for it");
}

#[tokio::test]
async fn a_truncated_object_then_a_complete_one_gives_the_complete_one() {
    let cut = "{\"label\":\"Tank\",\"fields\":{\"health\":\"24\"},\"lines\":[{\"key\":\"Hea";
    let (t, s) = world("lad_cut2.db", studio(vec![Reply::Full { content: cut.into(), reasoning: String::new(), finish: "length".into() }, say(TANK)])).await;
    let done = run(&t, "c2").await;
    assert_eq!(done["drafts"][0]["cut"], false, "{done}");
    assert_eq!(done["drafts"][0]["via"]["try"], 2);
    assert_eq!(done["drafts"][0]["built"]["custom_fields"]["armor"], "3");
    assert_eq!(requests(&s).len(), 2);
}

// ── the server says no ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_400_on_the_schema_falls_back_to_plain_mode() {
    let (t, s) = world("lad_400.db", studio(vec![Reply::Err(400, "Failed to parse grammar: unsupported schema".into()), say(TANK)])).await;
    let done = run(&t, "e1").await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["drafts"][0]["via"]["try"], 2);
    let seen = requests(&s);
    assert_eq!(seen.len(), 2);
    assert!(seen[0].get("response_format").is_some() && seen[1].get("response_format").is_none());
    assert_eq!(done["attempts"]["1"][0]["outcome"], "server");
    assert_eq!(done["attempts"]["1"][0]["status"], 400);
    assert!(done["attempts"]["1"][0]["error"].as_str().unwrap().contains("grammar"));
}

#[tokio::test]
async fn a_server_that_always_refuses_gives_a_specific_error_not_the_generic_one() {
    let s = studio(vec![]);
    *s.fallback.lock().unwrap() = Some(Reply::Err(500, "llama-server: out of memory".into()));
    let (t, s) = world("lad_500.db", s).await;
    let done = run(&t, "e2").await;
    assert_eq!(done["status"], "error");
    let d = &done["drafts"][0];
    assert_eq!(d["error_code"], "server");
    let msg = d["error"].as_str().unwrap();
    assert!(msg.contains("HTTP 500") && msg.contains("out of memory"), "{msg}");
    assert!(!msg.contains("did not answer with the JSON object, even when asked again"), "{msg}");
    assert!(d["hint"].as_str().unwrap().len() > 20);
    assert_eq!(done["error"], d["error"], "the run says the same");
    assert_eq!(requests(&s).len(), 3);
    // a refused key is not asked three times
    let s = studio(vec![]);
    *s.fallback.lock().unwrap() = Some(Reply::Err(401, "bad key".into()));
    let (t, s) = world("lad_401.db", s).await;
    let done = run(&t, "e3").await;
    assert_eq!(done["drafts"][0]["error_code"], "server");
    assert!(done["drafts"][0]["hint"].as_str().unwrap().contains("key"));
    assert_eq!(requests(&s).len(), 1);
}

// ── plain text, and the plain list ───────────────────────────────────────────────────

#[tokio::test]
async fn a_plain_list_answer_becomes_the_same_draft() {
    let list = "label: Tank\nhealth: 24 [R1]\nArmor: 3 [X1]\nSpeed: 6 m [invented: spiders are quick]\n\n## Tactics\nHolds the door.\n\n## Assumptions\n- four players at tier 2\n";
    let (t, s) = world("lad_lines.db", studio(vec![say("Armor 2, healthy like a horse."), say("I would make it tough."), say(list)])).await;
    let done = run(&t, "l1").await;
    assert_eq!(done["status"], "done", "{done}");
    let d = &done["drafts"][0];
    assert_eq!(d["via"], json!({"try": 3, "mode": "lines"}));
    assert_eq!(d["label"], "Tank");
    assert_eq!(d["built"]["custom_fields"]["health"], "24");
    assert_eq!(d["built"]["custom_fields"]["armor"], "3");
    assert!(d["built"]["body"].as_str().unwrap().contains("Holds the door"));
    assert!(d["assumptions"][0].as_str().unwrap().contains("four players"));
    assert!(d["lines"].as_array().unwrap().iter().any(|l| l["key"] == "Speed" && l["invented"] == true));
    let seen = requests(&s);
    assert_eq!(seen.len(), 3);
    assert!(seen[2].get("response_format").is_none());
    assert!(seen[2]["messages"][0]["content"].as_str().unwrap().contains("plain list"), "its own system text");
    assert!(seen[2]["messages"][1]["content"].as_str().unwrap().contains("ANSWER FORMAT") && seen[2]["messages"][1]["content"].as_str().unwrap().contains("health: <value>"), "with the template's own ids");
    assert!(d["flags"].as_array().unwrap().iter().any(|f| f["code"] == "fallback_mode"), "{:?}", d["flags"]);
}

#[tokio::test]
async fn plain_text_every_time_is_a_specific_failure_with_what_the_model_said() {
    let (t, s) = world("lad_text.db", studio(vec![say("Armor 2, healthy like a horse."), say("still not json"), say("nope, sorry")])).await;
    let done = run(&t, "n1").await;
    assert_eq!(done["status"], "error", "{done}");
    let d = &done["drafts"][0];
    assert_eq!(d["state"], "error");
    assert_eq!(d["error_code"], "not_json");
    assert!(d["error"].as_str().unwrap().contains("not the JSON object"), "{}", d["error"]);
    assert_eq!(requests(&s).len(), 3, "the three tries of the ladder (this replaces the old single repair request)");
    let log = done["attempts"]["1"].as_array().unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(log[0]["raw"], "Armor 2, healthy like a horse.", "what the model said is kept");
    assert_eq!(log[2]["raw"], "nope, sorry");
    assert_eq!(log.iter().map(|a| a["mode"].as_str().unwrap()).collect::<Vec<_>>(), vec!["schema", "plain", "lines"]);
}

#[tokio::test]
async fn an_empty_answer_every_time_says_so() {
    let s = studio(vec![]);
    *s.fallback.lock().unwrap() = Some(Reply::Full { content: String::new(), reasoning: String::new(), finish: "stop".into() });
    let (t, _s) = world("lad_empty.db", s).await;
    let done = run(&t, "m1").await;
    assert_eq!(done["drafts"][0]["error_code"], "empty");
    assert!(done["drafts"][0]["error"].as_str().unwrap().contains("empty answer"));
    // all reasoning, never an answer, every time it ran out of room
    let s = studio(vec![]);
    *s.fallback.lock().unwrap() = Some(Reply::Full { content: String::new(), reasoning: "hmm ".repeat(500), finish: "length".into() });
    let (t, _s) = world("lad_empty2.db", s).await;
    let done = run(&t, "m2").await;
    assert_eq!(done["drafts"][0]["error_code"], "ran_out");
    assert!(done["drafts"][0]["error"].as_str().unwrap().contains("ran out of room"));
    assert!(done["drafts"][0]["hint"].as_str().unwrap().contains("Thinking to Off"));
}

#[tokio::test]
async fn an_answer_given_only_in_the_reasoning_is_found_there() {
    let (t, _s) = world("lad_inreason.db", studio(vec![Reply::Full { content: String::new(), reasoning: format!("So the final object is:\n{TANK}"), finish: "stop".into() }])).await;
    let done = run(&t, "i1").await;
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["attempts"]["1"][0]["from_reasoning"], true);
}

// ── Try again ────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn try_again_reruns_that_build_starting_in_plain_mode() {
    let (t, s) = world("lad_retry.db", studio(vec![say("no"), say("no"), say("no")])).await;
    let done = run(&t, "y1").await;
    assert_eq!(done["status"], "error");
    let rid = done["id"].as_i64().unwrap();
    let before = requests(&s).len();
    let (st, v) = call(&t, "POST", &format!("/api/ai-stats/runs/{rid}/retry"), Some(json!({"n": 1}))).await;
    assert_eq!(st, 200, "{v}");
    let again = poll(&t, rid).await;
    assert_eq!(again["status"], "done", "{again}");
    assert_eq!(again["error"], "");
    assert_eq!(again["drafts"][0]["state"], "ready");
    assert_eq!(again["drafts"][0]["via"]["try"], 2, "it began at plain mode");
    let seen = requests(&s);
    assert_eq!(seen.len(), before + 1);
    assert!(seen[before].get("response_format").is_none(), "no schema on a retry");
    assert!(seen[before]["max_tokens"].as_i64().unwrap() > seen[0]["max_tokens"].as_i64().unwrap(), "and a bigger budget than the first try had");
    // bad requests
    let (st, _) = call(&t, "POST", &format!("/api/ai-stats/runs/{rid}/retry"), Some(json!({"n": 3}))).await;
    assert_eq!(st, 400);
    let (st, _) = call(&t, "POST", "/api/ai-stats/runs/99999/retry", Some(json!({"n": 1}))).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn try_again_keeps_the_other_builds() {
    let (t, s) = world("lad_retry3.db", studio(vec![say(TANK), say("nothing useful"), say("nothing useful"), say("nothing useful"), say(TANK)])).await;
    let done = run_with(&t, "y3", json!({"variants": 3})).await;
    let states: Vec<String> = done["drafts"].as_array().unwrap().iter().map(|d| d["state"].as_str().unwrap().to_string()).collect();
    assert_eq!(states[0], "ready", "{states:?}");
    assert_eq!(states[1], "error");
    let rid = done["id"].as_i64().unwrap();
    let before = requests(&s).len();
    let (st, _) = call(&t, "POST", &format!("/api/ai-stats/runs/{rid}/retry"), Some(json!({"n": 2}))).await;
    assert_eq!(st, 200);
    let again = poll(&t, rid).await;
    assert_eq!(again["drafts"].as_array().unwrap().len(), 3);
    assert_eq!(again["drafts"][1]["state"], "ready", "{again}");
    assert_eq!(again["drafts"][0]["state"], "ready");
    assert_eq!(requests(&s).len() - before, 1, "only build 2 was asked again");
    assert!(again["attempts"]["1"].is_array() && again["attempts"]["2"].is_array(), "the logs of every build stay");
}

// ── bulk and the Workbench use the same function ─────────────────────────────────────

#[tokio::test]
async fn bulk_and_the_workbench_hook_read_a_fenced_answer_too_and_say_why_when_they_cannot() {
    let (t, s) = world("lad_bulk.db", studio(vec![say(&format!("```json\n{TANK}\n```")), say(&format!("Here you go: {TANK} done."))])).await;
    let (st, v) = call(&t, "POST", "/api/ai-stats/bulk", Some(json!({"entity_ids": [601, 602], "limit": 5, "only_missing": false}))).await;
    assert_eq!(st, 200, "{v}");
    let bid = v["bulk_id"].as_i64().unwrap();
    let mut done = Value::Null;
    for _ in 0..400 {
        let (_, b) = call(&t, "GET", &format!("/api/ai-stats/bulk/{bid}"), None).await;
        if b["status"] != "running" {
            done = b;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(done["status"], "done", "{done}");
    assert_eq!(done["staged"], 2, "{done}");
    assert_eq!(requests(&s).len(), 2, "one request each: the repair is in the parser, not in a second call");

    // the Workbench's make_stats goes through build_and_stage: a run that cannot be read says why
    let (t2, _s2) = world("lad_hook.db", studio(vec![say("nope"), say("nope"), say("nope")])).await;
    let pid = 0; // the world's own "AI stats (drafts)" project
    let err = nd_gateway::ai_stats::run::build_and_stage(&t2.cfg, 1, pid, 601, &json!({})).await.unwrap_err();
    assert!(err.0.contains("not the JSON object"), "the reason reaches the agent and the bulk item: {}", err.0);
    let (t3, _s3) = world("lad_hook2.db", studio(vec![say(&format!("```json\n{TANK}\n```"))])).await;
    let ok = nd_gateway::ai_stats::run::build_and_stage(&t3.cfg, 1, pid, 601, &json!({})).await;
    assert!(ok.is_ok(), "{ok:?}");
}

// ── the prompt and the window ────────────────────────────────────────────────────────

fn tokens(s: &Value) -> i64 {
    s["messages"].as_array().unwrap().iter().map(|m| nd_gateway::long_io::est(m["content"].as_str().unwrap_or(""))).sum()
}

#[tokio::test]
async fn the_evidence_shrinks_so_that_prompt_and_answer_fit_the_window() {
    let (t, s) = world("lad_window.db", studio(vec![])).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE worlds SET rules_md=?1 WHERE id=1", rusqlite::params![format!("## Monsters\nHealth = 5 per tier. {}\n", "More words about tiers and damage and armor. ".repeat(400))]).unwrap();
    for i in 0..6 {
        db.execute("INSERT INTO entities (id, world_id, kind, name, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'creature', ?2, ?3, 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![650 + i, format!("Example {i}"), format!("Waits.\n\n## Stats\n* **Health**: {}\n{}", 8 + i, "Long description of its habits. ".repeat(80))]).unwrap();
    }
    drop(db);
    let done = run_with(&t, "w1", json!({"window": 6144, "think": "medium"})).await;
    assert_eq!(done["status"], "done", "{done}");
    let seen = requests(&s);
    let req = &seen[0];
    let max = req["max_tokens"].as_i64().unwrap();
    assert!(tokens(req) + max <= 6144, "prompt {} + answer {} fit a 6144-token window", tokens(req), max);
    assert!(max >= 3_000, "and the answer still has room: {max}");
    assert!(req["messages"].to_string().contains("Cistern Widow"), "the entity itself is never what goes");
}

#[tokio::test]
async fn the_message_layout_is_one_system_and_one_user_turn_with_no_assistant_prefill() {
    let (t, s) = world("lad_layout.db", studio(vec![say("x"), say("y"), say("z")])).await;
    let _ = run(&t, "z1").await;
    for r in requests(&s) {
        let roles: Vec<String> = r["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap().to_string()).collect();
        assert_eq!(roles, vec!["system", "user"], "{roles:?}");
    }
    let seen = requests(&s);
    // the retries repeat the whole task, not only a "reply with JSON" line
    assert!(seen[1]["messages"][1]["content"].as_str().unwrap().contains("Cistern Widow"));
    assert!(seen[1]["messages"][1]["content"].as_str().unwrap().contains("Health = 5 per tier"));
}

#[tokio::test]
async fn the_attempt_log_is_for_the_gm_only() {
    let (t, _s) = world("lad_gm.db", studio(vec![say("hello"), say("hello"), say("hello")])).await;
    let done = run(&t, "g1").await;
    let rid = done["id"].as_i64().unwrap();
    assert_eq!(done["attempts"]["1"][0]["raw"], "hello");
    common::add_user(&t, 81, "ladder@example.test", "player");
    let cookie = common::login(&t, "ladder@example.test", "pw-ladder@example.test").await;
    let (st, _, body) = common::send(&t.app, "GET", &format!("/api/ai-stats/runs/{rid}"), &cookie, None, &[]).await;
    assert_eq!(st.as_u16(), 403, "{body}");
    assert!(!body.contains("hello"));
    let (st, _, _) = common::send(&t.app, "POST", &format!("/api/ai-stats/runs/{rid}/retry"), &cookie, Some(json!({"n": 1})), &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&t.app, "POST", &format!("/api/ai-stats/runs/{rid}/retry"), "", Some(json!({"n": 1})), &[]).await;
    assert_eq!(st.as_u16(), 401);
}
