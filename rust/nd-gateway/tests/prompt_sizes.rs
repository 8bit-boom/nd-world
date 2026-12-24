//! (SM-24, LM-22) How big is every prompt nd-world sends? One run per path against a mock Studio, on a world of 80 entities of about 3,800 characters with a
//! 32,768-token window (the world of the small-model plan's section 3), with a ceiling per path for Small and Compact models. Tokens are characters / 4.
//!
//! See the table: `cargo test -p nd-gateway --test prompt_sizes -- --nocapture`
//!
//! The ceilings are today's sizes plus a little room, so a prompt cannot grow unnoticed. Where the plan asks for less than today's size (Draft / entity
//! text 600, agent 600) the plan's number is the `goal` column: lower the ceiling to it when SM-12 to SM-14 and SM-18 land.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WINDOW: i64 = 32768;
/// marks where the page's template ends: what the server adds after it are the instructions
const END: &str = "<<END OF THE PAGE'S TEMPLATE>>";

type Seen = Arc<Mutex<Vec<Value>>>;

/// A plausible answer to each kind of request, so that jobs go on to their next step
fn answer_for(body: &Value) -> String {
    let all = body["messages"].as_array().map(|a| a.iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let schema = body["response_format"].to_string();
    if schema.contains("\"items\"") {
        json!({"items": ["Overview", "Structure", "Hooks"]}).to_string()
    } else if schema.contains("\"action\"") && all.contains("Look around") && body["messages"].as_array().is_some_and(|a| a.len() == 2) {
        // the first step of the stable-start test: look something up, so that there is a second step
        json!({"reasoning": "look", "action": "search_entities", "args": {"query": "Harbour"}}).to_string()
    } else if schema.contains("\"action\"") {
        json!({"reasoning": "done", "action": "finish", "args": {"answer": "Done."}}).to_string()
    } else if schema.contains("\"findings\"") {
        json!({"findings": []}).to_string()
    } else if all.contains("ENTITY TO") || schema.contains("\"label\"") {
        json!({"label": "x"}).to_string()
    } else if !schema.is_empty() && schema != "null" {
        json!({"kind": "npc", "name": "Mara", "summary": "A pilot.", "body": "Mara pilots the harbour.", "drafts": [], "entities": [], "suggestions": ["Mara"]}).to_string()
    } else {
        "The Iron Guild rules the north gate [S1].".to_string()
    }
}

fn router(seen: Seen) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let seen = seen.clone();
        async move {
            let reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                return reply(json!({"active_model": "test-model", "context_length": WINDOW}));
            }
            if path.ends_with("/models") {
                return reply(json!({"data": [{"id": "test-model"}]}));
            }
            if !path.ends_with("/chat/completions") {
                return axum::response::Response::builder().status(404).body(Body::from("{}")).unwrap();
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            seen.lock().unwrap().push(body.clone());
            let text = answer_for(&body);
            if body["stream"].as_bool() != Some(true) {
                return reply(json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}));
            }
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }))
}

struct Rig {
    t: common::TestApp,
    seen: Seen,
}

async fn rig(name: &str) -> Rig {
    let seen: Seen = Default::default();
    let url = common::mock_studio(router(seen.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    for i in 0..80 {
        let body = format!("The north gate of harbour {i} is held by the Iron Guild, which taxes every caravan. ").repeat(45);
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'organization', ?2, 'A power of the harbour', ?3, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')",
            rusqlite::params![900 + i, format!("Harbour Company {i}"), body]).unwrap();
    }
    Rig { t, seen }
}

fn tokens(chars: usize) -> usize {
    chars / 4
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }

    /// One chat turn run to its end: the requests it made
    async fn turn(&self, extra: Value) -> Vec<Value> {
        self.seen.lock().unwrap().clear();
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": WINDOW, "ask_mode": "never",
            "system_template": format!("You answer for the GM.\n\nEVIDENCE for the latest question:\n{{{{EVIDENCE}}}}\n\n{END}")});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..600 {
            let v = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                return self.seen.lock().unwrap().clone();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("the turn never finished");
    }

    /// A route that starts model work: its first `n` requests, once they have arrived
    async fn job(&self, path: &str, body: Value, n: usize) -> Vec<Value> {
        self.seen.lock().unwrap().clear();
        self.call("POST", path, Some(body)).await;
        for _ in 0..600 {
            if self.seen.lock().unwrap().len() >= n {
                return self.seen.lock().unwrap()[..n].to_vec();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("{path}: {} of {n} requests", self.seen.lock().unwrap().len());
    }
}

#[derive(Debug)]
struct Row {
    path: &'static str,
    requests: usize,
    system: usize,
    evidence: usize,
    instructions: usize,
    user: usize,
}

/// The sizes of the first request of a path. A chat system prompt splits at the evidence and the end of the page's template; a job's system prompt is all
/// instructions.
fn row(path: &'static str, sent: &[Value]) -> Row {
    let first = &sent[0];
    let msgs = first["messages"].as_array().unwrap();
    let system = msgs.iter().find(|m| m["role"] == "system").and_then(|m| m["content"].as_str()).unwrap_or("");
    let user: usize = msgs.iter().filter(|m| m["role"] != "system").map(|m| m["content"].as_str().map_or(0, |s| s.chars().count())).sum();
    let (evidence, instructions) = match system.split_once(END) {
        Some((head, tail)) => (head.split_once("EVIDENCE for the latest question:\n").map_or(0, |(_, e)| e.chars().count()), tail.chars().count()),
        None => (0, system.chars().count()),
    };
    Row { path, requests: sent.len(), system: tokens(system.chars().count()), evidence: tokens(evidence), instructions: tokens(instructions), user: tokens(user) }
}

fn print(rows: &[(Row, Option<usize>, Option<usize>)]) {
    println!("\n| Path | Requests | System | Evidence | Instructions | Messages | Ceiling | Goal |\n|---|---:|---:|---:|---:|---:|---:|---:|");
    let n = |v: Option<usize>| v.map_or("-".to_string(), |v| v.to_string());
    for (r, ceiling, goal) in rows {
        println!("| {} | {} | {} | {} | {} | {} | {} | {} |", r.path, r.requests, r.system, r.evidence, r.instructions, r.user, n(*ceiling), n(*goal));
    }
}

const CREATE: &str = "Create a new NPC who works at the north gate.";
const PASTE: &str = "Write the entity text for the Iron Guild.";
const RU: &str = "Опиши новую фракцию в гавани";

/// Chat paths, per tier. `light` is the composer's choice: on = Small, compact, off = Large.
#[tokio::test]
async fn chat_prompts_stay_within_their_ceilings() {
    let r = rig("sizes_chat").await;
    // (path, what the page sends, ceiling and goal for the instructions of Small and Compact)
    let paths: [(&str, Value, usize, usize); 4] = [
        ("Chat, Think off", json!({}), CEIL_CHAT, 350),
        ("Create", json!({"text": CREATE, "create": true}), CEIL_CREATE, 600),
        ("Entity text (paste-ready)", json!({"text": PASTE, "paste_ready": true}), CEIL_PASTE, 600),
        ("Russian: describe a new faction", json!({"text": RU}), CEIL_RU, 600),
    ];
    let mut rows = vec![];
    for (name, extra, ceiling, goal) in paths {
        for (tier, light) in [("Small", "on"), ("Compact", "compact"), ("Large", "off")] {
            let mut e = extra.clone();
            e["light"] = json!(light);
            let sent = r.turn(e).await;
            let label: &'static str = Box::leak(format!("{name}, {tier}").into_boxed_str());
            let row = row(label, &sent);
            assert!(name.starts_with("Russian") || row.evidence > 1000, "{label}: the world's passages are in the prompt: {row:?}");
            let limited = tier != "Large";
            rows.push((row, limited.then_some(ceiling), limited.then_some(goal)));
        }
    }
    // the thinking paths: Medium and High without a native effort make extra requests, each with the whole prompt
    for (name, extra, requests) in [
        ("Chat, Medium, native effort", json!({"think": "medium", "tier": "medium", "native": true}), 1),
        ("Chat, Medium, extra passes", json!({"think": "medium", "tier": "medium"}), 2),
        ("Chat, High, extra passes", json!({"think": "high", "tier": "high"}), 3),
        ("3 takes, Small", json!({"light": "on", "variants": 3}), 3),
    ] {
        let sent = r.turn(extra).await;
        assert_eq!(sent.len(), requests, "{name}");
        rows.push((row(name, &sent), None, None));
    }
    print(&rows);
    for (row, ceiling, _) in &rows {
        if let Some(c) = ceiling {
            assert!(row.instructions <= *c, "{}: {} tokens of instructions, ceiling {c}", row.path, row.instructions);
        }
    }
}

/// The agent and the background jobs: the same prompt for every tier today.
#[tokio::test]
async fn agent_and_job_prompts_stay_within_their_ceilings() {
    let r = rig("sizes_jobs").await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    let mut rows: Vec<(Row, Option<usize>, Option<usize>)> = vec![];
    // a job's ceiling is its system prompt plus its messages; the goal is for the system prompt
    let sent = r.job("/api/ai/projects/11/agent", json!({"goal": "Who rules the north gate?", "max_steps": 3}), 1).await;
    rows.push((row("Agent step", &sent), Some(CEIL_AGENT), Some(600)));
    wait_for_jobs(&db).await;
    let sent = r.job("/api/ai/projects/11/batch", json!({"brief": "one harbour NPC", "count": 1}), 1).await;
    rows.push((row("Batch item", &sent), Some(CEIL_BATCH), None));
    wait_for_jobs(&db).await;
    let sent = r.job("/api/ai/projects/11/long-text", json!({"request": "the Barracks and its garrison", "words": 1800, "kind": "location", "language": "en"}), 2).await;
    rows.push((row("Long text: outline", &sent[..1]), Some(CEIL_OUTLINE), None));
    rows.push((row("Long text: section", &sent[1..2]), Some(CEIL_SECTION), None));
    wait_for_jobs(&db).await;
    let sent = r.job("/api/ai/projects/11/drafts/from-text", json!({"text": "Mara Vell pilots ships into the harbour. The Iron Guild pays her."}), 1).await;
    rows.push((row("Drafts from text", &sent), Some(CEIL_FROM_TEXT), None));
    let sent = r.job("/api/ai/projects/11/suggest", json!({"field": "name", "kind": "character", "draft": {"summary": "A harbour pilot"}}), 1).await;
    rows.push((row("Name suggestion", &sent), Some(CEIL_SUGGEST), None));
    let sent = r.job("/api/ai/projects/11/audit/deep", json!({}), 1).await;
    rows.push((row("Deep audit piece", &sent), Some(CEIL_AUDIT), None));
    wait_for_jobs(&db).await;
    // last: a stats run is not one of the project's jobs, so its retries could land among a later path's requests
    let sent = r.job("/api/entities/900/ai-stats", json!({"client_key": "sizes"}), 1).await;
    rows.push((row("Stats", &sent), Some(CEIL_STATS), None));
    print(&rows);
    for (row, ceiling, _) in &rows {
        let c = ceiling.unwrap();
        assert!(row.system + row.user <= c, "{}: {} tokens, ceiling {c}", row.path, row.system + row.user);
    }
}

async fn wait_for_jobs(db: &rusqlite::Connection) {
    for _ in 0..600 {
        let running: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_jobs WHERE status='running'", [], |r| r.get(0)).unwrap();
        if running == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("a job never finished");
}

/// (LM-22) The stable start the server already has: every step of an agent run sends the same system prompt and only appends messages.
#[tokio::test]
async fn an_agent_run_keeps_the_start_of_its_prompt() {
    let r = rig("sizes_stable_agent").await;
    let sent = r.job("/api/ai/projects/11/agent", json!({"goal": "Look around", "max_steps": 3}), 2).await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    wait_for_jobs(&db).await;
    let all = r.seen.lock().unwrap().clone();
    assert_eq!(all.len(), 2, "a lookup, then the finish");
    for later in &all {
        assert_eq!(later["messages"][0], sent[0]["messages"][0], "the system prompt is the same at every step");
    }
}

/// (LM-22) The chat's stable start: two turns of one conversation share the system prompt and the earlier messages. Not true yet: the passages are
/// inside the system prompt. LM-09 (step 7 of the combined order) moves them into the last message; then remove the `ignore`.
#[tokio::test]
#[ignore = "needs LM-09: the passages are still in the system prompt"]
async fn two_turns_of_one_chat_keep_the_start_of_the_prompt() {
    let r = rig("sizes_stable_chat").await;
    let first = r.turn(json!({})).await.remove(0);
    let chat: i64 = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap().query_row("SELECT MAX(id) FROM ai_project_chats", [], |x| x.get(0)).unwrap();
    rusqlite::Connection::open(&r.t.cfg.db_path).unwrap().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (999, 1, 'location', 'Saltmere Lighthouse', 'A lighthouse', 'The Saltmere Lighthouse keeper signals smugglers with a green lamp.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let second = r.turn(json!({"text": "What does the Saltmere Lighthouse keeper signal with the green lamp?", "chat_id": chat})).await.remove(0);
    let (a, b) = (first["messages"].as_array().unwrap(), second["messages"].as_array().unwrap());
    assert_eq!(b.len(), a.len() + 2, "the second request continues the same conversation");
    assert_eq!(a[..a.len() - 1], b[..a.len() - 1], "system prompt and earlier messages are byte-identical");
}

// Ceilings in tokens (characters / 4): the sizes measured when this test was written, rounded up; chat is the plan's own 350
const CEIL_CHAT: usize = 350;
const CEIL_CREATE: usize = 850;
const CEIL_PASTE: usize = 900;
const CEIL_RU: usize = 1900;
const CEIL_AGENT: usize = 1150;
const CEIL_BATCH: usize = 560;
const CEIL_OUTLINE: usize = 350;
const CEIL_SECTION: usize = 730;
const CEIL_FROM_TEXT: usize = 560;
const CEIL_SUGGEST: usize = 380;
const CEIL_STATS: usize = 2500;
const CEIL_AUDIT: usize = 1400;
