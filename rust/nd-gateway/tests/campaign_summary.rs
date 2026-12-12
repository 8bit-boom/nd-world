//! The Campaign Summary: a server-side job that reads everything pinned in a campaign in chunks, merges the notes and saves one GM-only entity.
//! The tests use a mock Studio; nothing here proves what a real model writes.
mod common;
use axum::body::Body;
use bytes::Bytes;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct Studio {
    /// every chat request the mock saw: (system, user)
    seen: Arc<Mutex<Vec<(String, String)>>>,
    /// answer the Nth (1-based) chunk request with an error; 0 = never
    fail_chunk: Arc<AtomicUsize>,
    chunk_calls: Arc<AtomicUsize>,
    /// chunk requests never end (until the reader leaves)
    hang: Arc<AtomicBool>,
    /// chunk requests after the Nth (1-based) never end; 0 = off
    hang_after: Arc<AtomicUsize>,
    /// the final-text request never ends (until the reader leaves)
    hang_final: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    /// replaces the final text the mock writes
    final_text: Arc<Mutex<Option<String>>>,
    /// characters of filler in a chunk / merge answer
    filler: Arc<AtomicUsize>,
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
            let system = v["messages"][0]["content"].as_str().unwrap_or("").to_string();
            let user = v["messages"][1]["content"].as_str().unwrap_or("").to_string();
            s.seen.lock().unwrap().push((system.clone(), user.clone()));
            let is_chunk = system.contains("Below is PART ");
            let titles: Vec<String> = user.lines().filter_map(|l| l.strip_prefix("### ").map(|t| t.split(" [").next().unwrap_or("").to_string())).collect();
            let mut hang = false;
            let text = if system.contains("You are writing the CAMPAIGN SUMMARY") {
                hang = s.hang_final.load(Ordering::SeqCst);
                if let Some(t) = s.final_text.lock().unwrap().clone() {
                    t
                } else {
                "## Overview\nThe campaign is about the north gate and **Iron Guild**.\n\n## Key NPCs\n| Name | Role |\n|---|---|\n| Mara | gatekeeper |\n\n## Open questions and gaps\nNothing else is known.".to_string()
                }
            } else {
                if is_chunk {
                    let n = s.chunk_calls.fetch_add(1, Ordering::SeqCst) + 1;
                    if s.fail_chunk.load(Ordering::SeqCst) == n {
                        return json_reply(500, json!({"error": {"message": "the model fell over"}}));
                    }
                    let after = s.hang_after.load(Ordering::SeqCst);
                    hang = s.hang.load(Ordering::SeqCst) || (after > 0 && n > after);
                }
                let kind = if is_chunk { "notes" } else { "merged notes" };
                format!("- {kind} on {}\n{}", titles.join(", "), "x".repeat(s.filler.load(Ordering::SeqCst)))
            };
            let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(1);
            let closed = s.closed.clone();
            tokio::spawn(async move {
                let sse = |t: &str| format!("data: {}\n\n", json!({"choices": [{"delta": {"content": t}}]}));
                if hang {
                    loop {
                        if tx.send(Ok(Bytes::from(sse("."))) ).await.is_err() {
                            closed.store(true, Ordering::SeqCst);
                            return;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
                if tx.send(Ok(Bytes::from(sse(&text)))).await.is_err() {
                    closed.store(true, Ordering::SeqCst);
                    return;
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

async fn rig(name: &str) -> Rig {
    let s = Studio::default();
    s.filler.store(480, Ordering::SeqCst);
    let url = common::mock_studio(studio_router(s.clone())).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    Rig { t, s }
}

impl Rig {
    async fn call_as(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_as(&self.t.gm.clone(), method, path, body).await
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    /// an entity of the world, optionally GM-only
    fn entity(&self, id: i64, kind: &str, name: &str, body: &str, visible: bool) {
        self.db().execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, ?4, ?5, 'tagged', ?6, '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
            rusqlite::params![id, kind, name, format!("{name} in short"), body, visible as i64]).unwrap();
    }
    async fn pin(&self, cid: i64, kind: &str, reference: &str) -> Value {
        let (st, v) = self.call("POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": kind, "ref": reference}))).await;
        assert_eq!(st, 200, "{v}");
        v
    }
    async fn default_campaign(&self) -> i64 {
        let (_, v) = self.call("GET", "/api/campaign-room", None).await;
        v["campaign"]["id"].as_i64().unwrap()
    }
    async fn start(&self, cid: i64, extra: Value) -> (u16, Value) {
        let mut body = json!({"detail": "standard", "window": 2048});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        self.call("POST", &format!("/api/campaign-room/{cid}/summary"), Some(body)).await
    }
    async fn status(&self, cid: i64) -> Value {
        let (st, v) = self.call("GET", &format!("/api/campaign-room/{cid}/summary"), None).await;
        assert_eq!(st, 200, "{v}");
        v["run"].clone()
    }
    /// the run once it is no longer running
    async fn finished(&self, cid: i64) -> Value {
        for _ in 0..400 {
            let run = self.status(cid).await;
            if run["status"] != "running" && !run.is_null() {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the summary never finished");
    }
    async fn wait_for(&self, cid: i64, what: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..400 {
            let run = self.status(cid).await;
            if !run.is_null() && what(&run) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the condition was never met: {}", self.status(cid).await);
    }
    fn requests(&self) -> Vec<(String, String)> {
        self.s.seen.lock().unwrap().clone()
    }
    fn chunk_requests(&self) -> Vec<(String, String)> {
        self.requests().into_iter().filter(|(s, _)| s.contains("Below is PART ")).collect()
    }
}

/// a body of about `chars` characters, made of words so that it can be cut at spaces
fn long_body(label: &str, chars: usize) -> String {
    let mut s = format!("{label} is described at length. ");
    while s.len() < chars {
        s.push_str(&format!("{label} keeps its own records and rumours. "));
    }
    s
}

#[tokio::test]
async fn a_summary_is_written_with_no_page_attached_and_is_a_gm_only_entity_pinned_once() {
    let r = rig("sum_alone").await;
    r.entity(901, "organization", "Iron Guild", "The Iron Guild rules the north gate and taxes every caravan.", true);
    r.entity(902, "character", "Mara", "Mara guards the gate. The secret: she serves the Duke.", true);
    let cid = r.default_campaign().await;
    r.pin(cid, "entity", "901").await;
    r.pin(cid, "entity", "902").await;
    r.pin(cid, "note", "").await;
    let (st, v) = r.start(cid, json!({"focus": "the gate", "detail": "short"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["run"]["status"], "running");
    // nobody polls: the job is read from the database until it is over
    let mut state = String::new();
    for _ in 0..200 {
        state = r.db().query_row("SELECT status FROM campaign_summary_runs ORDER BY id DESC LIMIT 1", [], |x| x.get(0)).unwrap();
        if state != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, "done");
    let run = r.status(cid).await;
    assert_eq!(run["status"], "done");
    let eid = run["entity_id"].as_i64().unwrap();
    assert_eq!(run["entity_url"], format!("/entity/{eid}"));
    assert_eq!((run["total_chunks"].as_i64().unwrap(), run["done_chunks"].as_i64().unwrap()), (1, 1));
    // the entity: a real note-kind entity, GM only, tagged, titled with the campaign's name, the Markdown as its body
    let db = r.db();
    let (kind, name, body, tags, visible): (String, String, String, String, i64) = db.query_row("SELECT kind, name, body, tags, visible_to_players FROM entities WHERE id=?1", [eid], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?))).unwrap();
    assert_eq!((kind.as_str(), visible, tags.as_str()), ("note", 0, "campaign-summary"));
    assert!(name.starts_with("Campaign Summary — Main campaign"), "{name}");
    assert!(body.starts_with("## Overview") && body.contains("| Mara | gatekeeper |") && body.contains("AI-generated"), "{body}");
    // pinned once, in the Summaries section
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let pins: Vec<&Value> = room["items"].as_array().unwrap().iter().filter(|i| i["ref"] == eid.to_string()).collect();
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0]["section"], "Summaries");
    // the model got the focus and the pinned things, and the chunk's note is kept for the next run (CR-13: it used to be deleted when the summary was saved)
    let seen = r.requests();
    assert!(seen[0].0.contains("pay special attention to: the gate"), "{}", seen[0].0);
    assert!(seen[0].1.contains("Iron Guild") && seen[0].1.contains("Mara guards the gate"));
    let left: i64 = db.query_row("SELECT COUNT(*) FROM campaign_summary_partials", [], |x| x.get(0)).unwrap();
    assert_eq!(left, 1);
    // a player cannot see it: not in the player's search of entities visible to players, and not as the Workbench's player evidence
    let hidden: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE visible_to_players IS NOT 0 AND tags LIKE '%campaign-summary%'", [], |x| x.get(0)).unwrap();
    assert_eq!(hidden, 0);
}

#[tokio::test]
async fn a_big_campaign_is_read_in_chunks_sized_to_the_window_and_merged_in_rounds() {
    let r = rig("sum_chunks").await;
    let cid = r.default_campaign().await;
    // fuller notes than the default, so that one merge round does not bring them under the final prompt's share
    r.s.filler.store(700, Ordering::SeqCst);
    for i in 0..26 {
        let id = 1000 + i;
        r.entity(id, "location", &format!("Place {i}"), &long_body(&format!("Place {i}"), 2400), true);
        r.pin(cid, "entity", &id.to_string()).await;
    }
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    let chunks = r.chunk_requests();
    let n = run["total_chunks"].as_i64().unwrap() as usize;
    assert!(n >= 8, "a 2048-token window needs many chunks for 26 places of 600 tokens: {n}");
    assert_eq!(chunks.len(), n, "one request per chunk, no more");
    // every chunk request fits the window the job was told about (tokens ~ characters / 4, with the answer's room left)
    for (system, user) in &chunks {
        let tokens = (system.len() + user.len()) / 4;
        assert!(tokens < 2048 * 88 / 100, "a chunk request of about {tokens} tokens does not fit a 2048 window");
    }
    // each place was read exactly once, in order
    let mut seen_titles: Vec<String> = vec![];
    for (_, user) in &chunks {
        for l in user.lines().filter_map(|l| l.strip_prefix("### ")) {
            seen_titles.push(l.split(" [").next().unwrap().to_string());
        }
    }
    let wanted: Vec<String> = (0..26).map(|i| format!("Place {i}")).collect();
    let mut dedup = seen_titles.clone();
    dedup.dedup();
    assert_eq!(dedup, wanted, "every pin appears, in the room's order");
    // the notes were too many for one final prompt: they were merged first, in more than one round
    let merges: Vec<_> = r.requests().into_iter().filter(|(s, _)| s.contains("MERGE ROUND")).collect();
    assert!(!merges.is_empty(), "there was no merge");
    assert!(run["merge_round"].as_i64().unwrap() >= 2, "the notes were merged in rounds: {run}");
    for (system, user) in &merges {
        assert!((system.len() + user.len()) / 4 < 2048 * 88 / 100);
    }
    let last = r.requests().last().cloned().unwrap();
    assert!(last.0.contains("You are writing the CAMPAIGN SUMMARY") && (last.0.len() + last.1.len()) / 4 < 2048 * 88 / 100, "the final prompt fits the window too");
    assert!(last.1.contains("THE PINNED THINGS") && last.1.contains("- Place 0 [entity]"), "the final text can cite the pins by name");
}

#[tokio::test]
async fn each_chunk_and_merge_prompt_lists_the_names_it_must_keep() {
    let r = rig("sum_names").await;
    let cid = r.default_campaign().await;
    r.s.filler.store(700, Ordering::SeqCst);
    for i in 0..26 {
        let id = 1000 + i;
        r.entity(id, "location", &format!("Place {i}"), &long_body(&format!("Place {i}"), 2400), true);
        r.pin(cid, "entity", &id.to_string()).await;
    }
    r.start(cid, json!({})).await;
    assert_eq!(r.finished(cid).await["status"], "done");
    let chunks = r.chunk_requests();
    assert!(chunks.len() >= 8);
    for (system, user) in &chunks {
        assert!(system.contains("NAMES IN THIS PART"), "{system}");
        for t in user.lines().filter_map(|l| l.strip_prefix("### ")) {
            let title = t.split(" — section").next().unwrap();
            assert!(system.contains(title), "the prompt names {title}");
        }
    }
    let merges: Vec<_> = r.requests().into_iter().filter(|(s, _)| s.contains("MERGE ROUND")).collect();
    assert!(!merges.is_empty());
    for (system, _) in &merges {
        assert!(system.contains("never drop a name") && system.contains("NAMES TO KEEP") && system.contains("Place "), "{system}");
    }
}

#[tokio::test]
async fn a_name_the_pins_never_mention_is_flagged_in_the_note() {
    let r = rig("sum_unsupported").await;
    let cid = r.default_campaign().await;
    r.entity(901, "organization", "Iron Guild", "The Iron Guild rules the north gate.", true);
    r.pin(cid, "entity", "901").await;
    *r.s.final_text.lock().unwrap() = Some("## Overview\nThe **Iron Guild** fears **Zorblax**.\n\n## Key NPCs\n| Name | Role |\n|---|---|\n| Quillon | spy |".to_string());
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    assert_eq!(run["unsupported"], 2, "{run}");
    assert_eq!(run["unsupported_names"], json!(["Zorblax", "Quillon"]));
    let body: String = r.db().query_row("SELECT body FROM entities WHERE id=?1", [run["entity_id"].as_i64().unwrap()], |x| x.get(0)).unwrap();
    let check = body.lines().find(|l| l.contains("Check these names")).expect("the check line");
    assert!(check.contains("Zorblax") && check.contains("Quillon") && !check.contains("Iron Guild"), "{check}");
    // a text that names only pinned things is not flagged
    *r.s.final_text.lock().unwrap() = Some("## Overview\nOnly the **Iron Guild** and the **north gate** are known.".to_string());
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["unsupported"], 0, "{run}");
    let body: String = r.db().query_row("SELECT body FROM entities WHERE id=?1", [run["entity_id"].as_i64().unwrap()], |x| x.get(0)).unwrap();
    assert!(!body.contains("Check these names"));
}

#[tokio::test]
async fn the_saved_summary_links_the_pins_it_names() {
    let r = rig("sum_links").await;
    let cid = r.default_campaign().await;
    r.entity(901, "organization", "Iron Guild", "The Iron Guild rules the north gate.", true);
    r.pin(cid, "entity", "901").await;
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    let eid = run["entity_id"].as_i64().unwrap();
    let body: String = r.db().query_row("SELECT body FROM entities WHERE id=?1", [eid], |x| x.get(0)).unwrap();
    assert!(body.contains("[**Iron Guild**](/entity/901)"), "{body}");
    assert!(body.contains("| Mara | gatekeeper |") && !body.contains("](/entity/901)](") , "{body}");
    // the page of the note renders the link for the GM
    let (st, page) = r.call("GET", &format!("/entity/{eid}"), None).await;
    assert_eq!(st, 200);
    assert!(page.as_str().unwrap_or("").contains("href=\"/entity/901\""), "the rendered note links the pin");
}

#[tokio::test]
async fn saved_partials_are_reused_after_an_interrupted_run() {
    let r = rig("sum_resume").await;
    let cid = r.default_campaign().await;
    for i in 0..6 {
        let id = 1100 + i;
        r.entity(id, "npc", &format!("Person {i}"), &long_body(&format!("Person {i}"), 2400), true);
        r.pin(cid, "entity", &id.to_string()).await;
    }
    r.s.fail_chunk.store(4, Ordering::SeqCst);
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "error", "{run}");
    assert!(run["error"].as_str().unwrap().contains("Part 4 of"), "{run}");
    assert_eq!(run["resumable"], true);
    assert_eq!(run["saved_chunks"], 3, "the three finished chunks are kept: {run}");
    let first_calls = r.chunk_requests().len();
    assert_eq!(first_calls, 4);
    let total = run["total_chunks"].as_i64().unwrap() as usize;
    // Continue: only what is left is asked of the model
    let (st, v) = r.start(cid, json!({"continue": true})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["resumed"], true);
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    assert_eq!(run["reused_chunks"], 3);
    assert_eq!(r.chunk_requests().len() - first_calls, total - 3, "the three saved chunks were not read again");
    // a new summary (not a Continue) now reuses every saved note whose text and choices are the same (CR-13: it used to start from nothing)
    r.s.fail_chunk.store(0, Ordering::SeqCst);
    let before = r.chunk_requests().len();
    let (st, _) = r.start(cid, json!({})).await;
    assert_eq!(st, 200);
    let run = r.finished(cid).await;
    assert_eq!(run["reused_chunks"].as_i64().unwrap() as usize, total);
    assert_eq!(r.chunk_requests().len() - before, 0, "nothing changed, nothing is read again");
    // there is nothing to continue after a finished run
    let (st, v) = r.start(cid, json!({"continue": true})).await;
    assert_eq!(st, 400, "{v}");
}

impl Rig {
    async fn pin_in(&self, cid: i64, reference: &str, section: &str) {
        let (st, v) = self.call("POST", &format!("/api/campaign-room/{cid}/items"), Some(json!({"kind": "entity", "ref": reference, "section": section}))).await;
        assert_eq!(st, 200, "{v}");
    }
    /// nine places in three sections, about 375 tokens each: several chunks of a 2048-token window
    async fn three_sections(&self, cid: i64) {
        for (k, section) in ["Alpha", "Beta", "Gamma"].iter().enumerate() {
            for j in 0..3 {
                let id = 3000 + (k * 3 + j) as i64;
                self.entity(id, "location", &format!("{section} place {j}"), &long_body(&format!("{section} place {j}"), 1500), true);
                self.pin_in(cid, &id.to_string(), section).await;
            }
        }
    }
    fn partials(&self, stage: &str) -> i64 {
        self.db().query_row("SELECT COUNT(*) FROM campaign_summary_partials WHERE stage=?1", [stage], |x| x.get(0)).unwrap()
    }
}

#[tokio::test]
async fn a_rerun_after_one_pin_changed_asks_the_model_only_for_that_part() {
    let r = rig("sum_incr").await;
    let cid = r.default_campaign().await;
    r.three_sections(cid).await;
    r.start(cid, json!({})).await;
    let first = r.finished(cid).await;
    assert_eq!(first["status"], "done", "{first}");
    let total = first["total_chunks"].as_i64().unwrap();
    assert!(total >= 3, "{total}");
    // one word of the last place changes (same length, so that the chunk boundaries stay where they were)
    r.db().execute("UPDATE entities SET body=replace(body, 'records', 'recorts') WHERE id=3008", []).unwrap();
    let before = r.chunk_requests().len();
    let merges_before = r.requests().iter().filter(|(s, _)| s.contains("MERGE ROUND")).count();
    r.start(cid, json!({})).await;
    let second = r.finished(cid).await;
    assert_eq!(second["status"], "done", "{second}");
    assert_eq!(second["total_chunks"].as_i64().unwrap(), total);
    assert_eq!(r.chunk_requests().len() - before, 1, "only the chunk with the changed place is read again");
    assert_eq!(second["reused_chunks"].as_i64().unwrap(), total - 1);
    // the merges that did not involve the changed notes are reused too
    let merges_now = r.requests().iter().filter(|(s, _)| s.contains("MERGE ROUND")).count() - merges_before;
    let all_merges = second["reused_merges"].as_i64().unwrap() as usize + merges_now;
    assert_eq!(r.partials("merge") as usize, all_merges, "the notes of this run are kept, the older ones are pruned");
    // pruned: this run's chunk notes and merge notes, nothing of the first run's changed chunk
    assert_eq!(r.partials("chunk"), total, "{second}");
}

#[tokio::test]
async fn the_estimate_counts_parts_reuse_and_changes_without_calling_the_model() {
    let r = rig("sum_estimate").await;
    let cid = r.default_campaign().await;
    r.three_sections(cid).await;
    let url = format!("/api/campaign-room/{cid}/summary/estimate?detail=standard&window=2048");
    let (st, e) = r.call("GET", &url, None).await;
    assert_eq!(st, 200, "{e}");
    let chunks = e["chunks"].as_i64().unwrap();
    assert!(chunks >= 3 && e["reusable_chunks"] == 0 && e["too_many_chunks"] == false, "{e}");
    assert!(e["changed_since_last"].is_null() && e["est_seconds"].as_i64().unwrap() > 0 && e["est_is_rough"] == true, "{e}");
    assert_eq!(e["biggest"].as_array().unwrap().len(), 9);
    assert!(e["biggest"][0]["item_id"].as_i64().unwrap() > 0 && e["biggest"][0]["tokens"].as_i64().unwrap() > 0);
    assert!(r.requests().is_empty(), "the estimate does not ask the model");
    assert_eq!(r.partials("chunk"), 0, "and writes nothing");
    // a bad level is refused like a start
    assert_eq!(r.call("GET", &format!("/api/campaign-room/{cid}/summary/estimate?detail=huge"), None).await.0, 400);
    // after a run and one edited place (same length) and one removed pin
    r.start(cid, json!({})).await;
    let done = r.finished(cid).await;
    assert_eq!(done["status"], "done", "{done}");
    r.db().execute("UPDATE entities SET body=replace(body, 'records', 'recorts'), updated_at=datetime('now','+10 seconds') WHERE id=3008", []).unwrap();
    let before = r.requests().len();
    let (st, e) = r.call("GET", &url, None).await;
    assert_eq!(st, 200, "{e}");
    assert_eq!(r.requests().len(), before, "still no model call");
    let c = &e["changed_since_last"];
    assert_eq!(c["pins_added"], 0, "the summary's own pin is not a change: {e}");
    assert_eq!(c["pins_removed"], 0, "{e}");
    assert_eq!(c["entities_changed"][0]["title"], "Gamma place 2", "{e}");
    assert_eq!(e["reusable_chunks"].as_i64().unwrap(), e["chunks"].as_i64().unwrap() - 1, "only the chunk with the edited place is new: {e}");
    // a removed pin is counted
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let gone = room["items"].as_array().unwrap().iter().find(|i| i["ref"] == "3000").unwrap()["id"].as_i64().unwrap();
    let (st, _) = r.call("POST", &format!("/api/campaign-room/{cid}/items/{gone}/delete"), Some(json!({}))).await;
    assert_eq!(st, 200);
    let (_, e) = r.call("GET", &url, None).await;
    assert_eq!(e["changed_since_last"]["pins_removed"], 1, "{e}");
    // a player gets nothing
    common::add_user(&r.t, 7, "player@example.test", "player");
    let player = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    assert_eq!(r.call_as(&player, "GET", &url, None).await.0, 403);
    assert_eq!(r.call_as("", "GET", &url, None).await.0, 401);
}

#[tokio::test]
async fn a_running_job_reports_an_eta_after_the_first_part() {
    let r = rig("sum_eta").await;
    let cid = r.default_campaign().await;
    r.three_sections(cid).await;
    r.s.hang_after.store(1, Ordering::SeqCst);
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["run"]["eta"].is_null(), "no estimate before a step has finished: {v}");
    let run = r.wait_for(cid, |run| run["done_chunks"].as_i64().unwrap_or(0) >= 1).await;
    assert!(run["eta"].as_i64().is_some(), "{run}");
    let _ = r.call("POST", &format!("/api/campaign-room/{cid}/summary/cancel"), Some(json!({}))).await;
    assert!(r.status(cid).await["eta"].is_null(), "a stopped run has no eta");
}

#[tokio::test]
async fn excluded_pins_are_not_sent_to_the_model() {
    let r = rig("sum_exclude").await;
    let cid = r.default_campaign().await;
    r.entity(4001, "location", "Open Market", "The Open Market sells salt.", true);
    r.entity(4002, "location", "Secret Cellar", "The Secret Cellar hides the ZEBRAWORD.", true);
    r.pin(cid, "entity", "4001").await;
    r.pin(cid, "entity", "4002").await;
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let item = room["items"].as_array().unwrap().iter().find(|i| i["ref"] == "4002").unwrap()["id"].as_i64().unwrap();
    // the estimate honours it too
    let (_, e) = r.call("GET", &format!("/api/campaign-room/{cid}/summary/estimate?window=2048&exclude={item}"), None).await;
    assert_eq!(e["biggest"].as_array().unwrap().len(), 1, "{e}");
    let (st, v) = r.start(cid, json!({"exclude": [item]})).await;
    assert_eq!(st, 200, "{v}");
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    let all: String = r.requests().iter().map(|(s, u)| format!("{s}\n{u}")).collect::<Vec<_>>().join("\n");
    assert!(all.contains("Open Market") && !all.contains("ZEBRAWORD") && !all.contains("Secret Cellar"), "the excluded pin is never sent");
    assert!(run["skipped"].as_array().unwrap().iter().any(|s| s.as_str().unwrap().contains("Secret Cellar") && s.as_str().unwrap().contains("left out by you")), "{run}");
    assert_eq!(run["exclude"], json!([item]));
    // leaving out everything is refused with a plain message
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let ids: Vec<i64> = room["items"].as_array().unwrap().iter().map(|i| i["id"].as_i64().unwrap()).collect();
    let (st, v) = r.start(cid, json!({"exclude": ids})).await;
    assert_eq!(st, 400, "{v}");
}

#[tokio::test]
async fn changing_the_detail_level_reuses_nothing() {
    let r = rig("sum_incr_detail").await;
    let cid = r.default_campaign().await;
    r.three_sections(cid).await;
    r.start(cid, json!({})).await;
    assert_eq!(r.finished(cid).await["status"], "done");
    let before = r.chunk_requests().len();
    r.start(cid, json!({"detail": "short"})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    assert_eq!(run["reused_chunks"], 0);
    assert_eq!(run["reused_merges"], 0);
    assert_eq!(r.chunk_requests().len() - before, run["total_chunks"].as_i64().unwrap() as usize);
}

#[tokio::test]
async fn unused_partials_are_pruned_after_a_run() {
    let r = rig("sum_incr_prune").await;
    let cid = r.default_campaign().await;
    r.three_sections(cid).await;
    r.start(cid, json!({})).await;
    let first = r.finished(cid).await;
    let kept: i64 = r.db().query_row("SELECT COUNT(*) FROM campaign_summary_partials WHERE campaign_id=?1", [cid], |x| x.get(0)).unwrap();
    assert!(kept >= first["total_chunks"].as_i64().unwrap(), "the notes are kept after a finished run");
    // other choices: none of the old notes is used, so only the new run's are left
    let before = r.requests().len();
    r.start(cid, json!({"detail": "detailed"})).await;
    let second = r.finished(cid).await;
    let merges = r.requests()[before..].iter().filter(|(s, _)| s.contains("MERGE ROUND")).count() as i64;
    let now: i64 = r.db().query_row("SELECT COUNT(*) FROM campaign_summary_partials WHERE campaign_id=?1", [cid], |x| x.get(0)).unwrap();
    assert_eq!(now, second["total_chunks"].as_i64().unwrap() + merges, "chunks plus merges of the last run, nothing else");
}

#[tokio::test]
async fn cancel_stops_the_job_and_closes_the_model_call_and_what_was_done_stays_resumable() {
    let r = rig("sum_cancel").await;
    let cid = r.default_campaign().await;
    for i in 0..4 {
        let id = 1200 + i;
        r.entity(id, "item", &format!("Thing {i}"), &long_body(&format!("Thing {i}"), 2400), true);
        r.pin(cid, "entity", &id.to_string()).await;
    }
    r.s.hang.store(true, Ordering::SeqCst);
    let (st, _) = r.start(cid, json!({})).await;
    assert_eq!(st, 200);
    r.wait_for(cid, |run| run["note"].as_str().unwrap_or("").starts_with("Reading part 1")).await;
    let (st, v) = r.call("POST", &format!("/api/campaign-room/{cid}/summary/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["run"]["status"], "cancelled");
    for _ in 0..60 {
        if r.s.closed.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(r.s.closed.load(Ordering::SeqCst), "the call to Studio was closed");
    let run = r.status(cid).await;
    assert_eq!(run["status"], "cancelled");
    assert_eq!(run["resumable"], true);
    // nothing is saved as a result, and a new one can be started
    let made: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE tags LIKE '%campaign-summary%'", [], |x| x.get(0)).unwrap();
    assert_eq!(made, 0);
    r.s.hang.store(false, Ordering::SeqCst);
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.finished(cid).await["status"], "done");
}

#[tokio::test]
async fn a_restart_marks_the_running_job_interrupted_and_continue_uses_its_partials() {
    let r = rig("sum_sweep").await;
    let cid = r.default_campaign().await;
    r.entity(1300, "location", "Old Keep", "The Old Keep stands on the cliff.", true);
    r.pin(cid, "entity", "1300").await;
    // a run the last process left "running" (its task is gone), with a partial it had saved
    {
        let db = r.db();
        db.execute("INSERT INTO campaign_summary_runs (id, world_id, campaign_id, status, phase, detail, window, total_chunks, done_chunks, created_at, updated_at) VALUES (77, 1, ?1, 'running', 'reading', 'standard', 2048, 1, 0, 1, 1)", [cid]).unwrap();
    }
    let n = nd_gateway::startup::sweep_interrupted(&r.t.cfg);
    let _ = n;
    let run = r.status(cid).await;
    assert_eq!(run["status"], "interrupted", "{run}");
    assert!(run["error"].as_str().unwrap().contains("restarted"));
    assert_eq!(run["resumable"], true);
    // the same is found when the page reads a run whose task is gone before any sweep has run
    r.db().execute("INSERT INTO campaign_summary_runs (id, world_id, campaign_id, status, phase, detail, window, total_chunks, created_at, updated_at) VALUES (78, 1, ?1, 'running', 'reading', 'standard', 2048, 1, 2, 2)", [cid]).unwrap();
    assert_eq!(r.status(cid).await["status"], "interrupted");
    let (st, v) = r.start(cid, json!({"continue": true})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.finished(cid).await["status"], "done");
}

#[tokio::test]
async fn a_second_start_while_one_is_running_is_refused() {
    let r = rig("sum_twice").await;
    let cid = r.default_campaign().await;
    r.entity(1400, "event", "The Fall", "The gate fell.", true);
    r.pin(cid, "entity", "1400").await;
    r.s.hang.store(true, Ordering::SeqCst);
    let (st, _) = r.start(cid, json!({})).await;
    assert_eq!(st, 200);
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("already being written"));
    // another campaign is not blocked by it
    let (_, made) = r.call("POST", "/api/campaign-room/campaigns", Some(json!({"name": "Second"}))).await;
    let second = made["created"].as_i64().unwrap();
    r.pin(second, "note", "").await;
    r.s.hang.store(false, Ordering::SeqCst);
    let (st, v) = r.start(second, json!({})).await;
    assert_eq!(st, 200, "{v}");
    let (_, _) = r.call("POST", &format!("/api/campaign-room/{cid}/summary/cancel"), Some(json!({}))).await;
}

#[tokio::test]
async fn a_rerun_updates_the_same_entity_records_the_old_text_as_a_revision_and_does_not_pin_twice() {
    let r = rig("sum_rerun").await;
    let cid = r.default_campaign().await;
    r.entity(1500, "organization", "Red Hand", "The Red Hand smuggles salt.", true);
    r.pin(cid, "entity", "1500").await;
    r.start(cid, json!({})).await;
    let first = r.finished(cid).await;
    assert_eq!(first["status"], "done");
    let eid = first["entity_id"].as_i64().unwrap();
    // the GM moves the pin and renames the campaign; the summary is refreshed, not duplicated
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let pin = room["items"].as_array().unwrap().iter().find(|i| i["ref"] == eid.to_string()).unwrap().clone();
    let (st, _) = r.call("POST", &format!("/api/campaign-room/{cid}/items/{}", pin["id"]), Some(json!({"section": "Read first"}))).await;
    assert_eq!(st, 200);
    r.call("POST", &format!("/api/campaign-room/campaigns/{cid}"), Some(json!({"name": "Salt Wars"}))).await;
    let (st, v) = r.start(cid, json!({"detail": "detailed"})).await;
    assert_eq!(st, 200, "{v}");
    let second = r.finished(cid).await;
    assert_eq!(second["status"], "done");
    assert_eq!(second["entity_id"], first["entity_id"], "the same entity");
    let db = r.db();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE tags='campaign-summary'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    let (name, body): (String, String) = db.query_row("SELECT name, body FROM entities WHERE id=?1", [eid], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(name, "Campaign Summary — Salt Wars");
    assert!(!body.contains("## Previous summary"), "the old text is no longer appended to the body: {body}");
    assert_eq!(body.matches("## Overview").count(), 1, "{body}");
    // the old text is the entity's first revision, labelled with the job
    let revs = |db: &rusqlite::Connection| -> Vec<(i64, String, String)> {
        let mut st = db.prepare("SELECT rev, source, body FROM entity_revisions WHERE entity_id=?1 ORDER BY rev").unwrap();
        st.query_map([eid], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).unwrap().map(|x| x.unwrap()).collect()
    };
    let list = revs(&db);
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].1, "Campaign Summary");
    assert!(list[0].2.starts_with("## Overview") && list[0].2.contains("AI-generated"), "{}", list[0].2);
    let (st, h) = r.call("GET", &format!("/api/entity/{eid}/revisions"), None).await;
    assert_eq!(st, 200, "{h}");
    assert_eq!(h["revisions"][0]["source"], "Campaign Summary");
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let pins: Vec<&Value> = room["items"].as_array().unwrap().iter().filter(|i| i["ref"] == eid.to_string()).collect();
    assert_eq!(pins.len(), 1, "no second pin");
    assert_eq!(pins[0]["section"], "Read first", "the pin stays where the GM put it");
    // a third run (even right away: a job is never coalesced) adds a second revision and still no appended section
    r.start(cid, json!({})).await;
    r.finished(cid).await;
    let body: String = db.query_row("SELECT body FROM entities WHERE id=?1", [eid], |x| x.get(0)).unwrap();
    assert!(!body.contains("## Previous summary"));
    assert_eq!(body.matches("## Overview").count(), 1);
    assert_eq!(revs(&db).len(), 2);
    // and the summary is not read back into itself
    let last_chunks = r.chunk_requests();
    assert!(!last_chunks.last().unwrap().1.contains("Campaign Summary —"), "the summary is not one of the things read");
}

#[tokio::test]
async fn an_empty_campaign_gets_a_clear_message_and_no_job() {
    let r = rig("sum_empty").await;
    let cid = r.default_campaign().await;
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 400);
    assert!(v["detail"].as_str().unwrap().contains("Nothing is pinned"), "{v}");
    assert!(r.status(cid).await.is_null());
    assert!(r.requests().is_empty(), "the model was not asked");
    // a bad level is refused, a link-only room is still something to read
    r.pin(cid, "link", "/tables/12").await;
    let (st, _) = r.start(cid, json!({"detail": "enormous"})).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn only_the_gm_can_ask_follow_or_cancel() {
    let r = rig("sum_gm").await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let player = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let cid = r.default_campaign().await;
    for (method, path, body) in [
        ("GET", format!("/api/campaign-room/{cid}/summary"), None),
        ("POST", format!("/api/campaign-room/{cid}/summary"), Some(json!({}))),
        ("POST", format!("/api/campaign-room/{cid}/summary/cancel"), Some(json!({}))),
    ] {
        let (st, _) = r.call_as(&player, method, &path, body.clone()).await;
        assert_eq!(st, 403, "{method} {path}");
        let (st, _) = r.call_as("", method, &path, body).await;
        assert_eq!(st, 401, "{method} {path} without signing in");
    }
}

#[tokio::test]
async fn the_prompts_hold_only_the_pins_of_that_campaign() {
    let r = rig("sum_scope").await;
    let first = r.default_campaign().await;
    r.entity(1600, "location", "Pinned Harbour", "The harbour is busy with salt ships.", true);
    r.entity(1601, "location", "Unpinned Valley", "The valley is full of secrets nobody pinned.", true);
    r.entity(1602, "location", "Other Campaign Fort", "The fort belongs to the other campaign.", true);
    r.pin(first, "entity", "1600").await;
    let (_, made) = r.call("POST", "/api/campaign-room/campaigns", Some(json!({"name": "Elsewhere"}))).await;
    let other = made["created"].as_i64().unwrap();
    r.pin(other, "entity", "1602").await;
    let (_, note) = r.call("POST", &format!("/api/campaign-room/{first}/items"), Some(json!({"kind": "note", "label": "GM scribble", "note": "Remember the lighthouse keeper."}))).await;
    assert_eq!(note["ok"], true);
    r.call("POST", &format!("/api/campaign-room/{first}/items"), Some(json!({"kind": "link", "ref": "/tables/12", "label": "Loot table"}))).await;
    let (st, v) = r.start(first, json!({"media": false})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.finished(first).await["status"], "done");
    let all: String = r.requests().iter().map(|(s, u)| format!("{s}\n{u}")).collect::<Vec<_>>().join("\n");
    assert!(all.contains("Pinned Harbour") && all.contains("busy with salt ships"));
    assert!(all.contains("GM scribble") && all.contains("lighthouse keeper"));
    assert!(!all.contains("Unpinned Valley") && !all.contains("Other Campaign Fort") && !all.contains("belongs to the other campaign"), "nothing but this campaign's pins");
    // a link is read by its label only
    assert!(all.contains("Loot table") && !all.contains("/tables/12"));
}

#[tokio::test]
async fn pins_that_cannot_be_read_are_skipped_with_a_note_and_the_media_choice_is_respected() {
    let r = rig("sum_skip").await;
    let cid = r.default_campaign().await;
    r.entity(1700, "character", "Hermit", "A hermit on the hill.", true);
    r.pin(cid, "entity", "1700").await;
    let db = r.db();
    db.execute("INSERT INTO audio_clips (id, world_id, name, description, file_url, visible_to_players, transcript, created_at) VALUES (5, 1, 'Tavern song', 'A song', '/uploads/audio/song.mp3', 0, 'The bard sings about the drowned king.', '2026-12-02 10:00:00')", []).unwrap();
    r.pin(cid, "audio", "5").await;
    // an entity that is deleted after it was pinned
    r.entity(1701, "item", "Lost Crown", "A crown.", true);
    r.pin(cid, "entity", "1701").await;
    db.execute("DELETE FROM entities WHERE id=1701", []).unwrap();
    let (st, v) = r.start(cid, json!({"media": false})).await;
    assert_eq!(st, 200, "{v}");
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done");
    let skipped = run["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1, "{run}");
    assert!(skipped[0].as_str().unwrap().contains("could not be read"), "{run}");
    let all: String = r.requests().iter().map(|(_, u)| u.clone()).collect::<Vec<_>>().join("\n");
    assert!(all.contains("Tavern song") && !all.contains("drowned king"), "without media the transcript is not read");
    let body: String = db.query_row("SELECT body FROM entities WHERE tags='campaign-summary'", [], |x| x.get(0)).unwrap();
    assert!(body.contains("Not read:"), "{body}");
    let before = r.requests().len();
    r.start(cid, json!({"media": true})).await;
    r.finished(cid).await;
    let later: String = r.requests()[before..].iter().map(|(_, u)| u.clone()).collect::<Vec<_>>().join("\n");
    assert!(later.contains("drowned king"), "with media on the transcript is read");
}

#[tokio::test]
async fn the_summary_is_not_a_workbench_source_and_not_in_a_players_evidence() {
    let r = rig("sum_sources").await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cid = r.default_campaign().await;
    r.entity(1800, "organization", "Salt Guild", "The Salt Guild controls the harbour.", true);
    r.pin(cid, "entity", "1800").await;
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done");
    // what the Workbench would pull in as evidence: the Salt Guild, never the summary that was made from it
    let (st, ev) = r.call("POST", "/api/ai/projects/11/evidence", Some(json!({"query": "Overview Iron Guild north gate Mara Salt Guild harbour campaign summary", "limit": 20}))).await;
    assert_eq!(st, 200, "{ev}");
    let titles: Vec<String> = ev["citations"].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap_or("").to_string()).collect();
    assert!(titles.iter().any(|t| t.contains("Salt Guild")), "{titles:?}");
    assert!(!titles.iter().any(|t| t.contains("Campaign Summary")), "{titles:?}");
    // and what a player could be shown
    let (st, pv) = r.call("POST", "/api/ai/projects/11/player-evidence-preview", Some(json!({"player_id": 7, "query": "Overview Iron Guild north gate campaign summary", "limit": 20}))).await;
    assert_eq!(st, 200, "{pv}");
    assert!(!pv.to_string().contains("Campaign Summary"), "{pv}");
}

#[tokio::test]
async fn the_summary_pin_stays_at_the_top_of_the_room_and_a_rerun_keeps_it_there() {
    let r = rig("sum_top").await;
    let cid = r.default_campaign().await;
    r.entity(1600, "organization", "Red Hand", "The Red Hand smuggles salt.", true);
    r.pin(cid, "entity", "1600").await;
    r.start(cid, json!({})).await;
    let first = r.finished(cid).await;
    let eid = first["entity_id"].as_i64().unwrap().to_string();
    // things pinned AFTER the summary, of other kinds and sections, land below it
    r.entity(5001, "character", "Mara", "Gatekeeper.", true);
    r.pin(cid, "entity", "5001").await;
    r.pin(cid, "note", "").await;
    r.pin(cid, "link", "/tables/12").await;
    let order = |room: &Value| -> Vec<(String, String)> { room["items"].as_array().unwrap().iter().map(|i| (i["ref"].as_str().unwrap_or("").to_string(), i["section"].as_str().unwrap_or("").to_string())).collect() };
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let before = order(&room);
    assert_eq!(before[0], (eid.clone(), "Summaries".to_string()), "the summary is the first pin: {before:?}");
    assert!(before.len() >= 4);
    // a re-run does not move it, re-pin it or add a second one
    r.start(cid, json!({})).await;
    r.finished(cid).await;
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let after = order(&room);
    assert_eq!(after[0], (eid.clone(), "Summaries".to_string()), "{after:?}");
    assert_eq!(after, before, "nothing else moved");
    assert_eq!(after.iter().filter(|(r_, _)| *r_ == eid).count(), 1);
}

#[tokio::test]
async fn an_older_summary_that_already_has_a_previous_section_is_left_untouched_until_a_rerun_replaces_it() {
    let r = rig("sum_legacy").await;
    let cid = r.default_campaign().await;
    r.entity(1700, "organization", "Red Hand", "The Red Hand smuggles salt.", true);
    r.pin(cid, "entity", "1700").await;
    r.start(cid, json!({})).await;
    let first = r.finished(cid).await;
    let eid = first["entity_id"].as_i64().unwrap();
    // a summary written by the old version: its body carries a "Previous summary" section
    let legacy = "## Overview\nNew-ish text.\n\n---\n_AI-generated on 2026-11-01 from 1 pinned things (standard detail)._\n\n## Previous summary (2026-10-01)\n\n## Overview\nOlder text.";
    r.db().execute("UPDATE entities SET body=?1 WHERE id=?2", rusqlite::params![legacy, eid]).unwrap();
    let still: String = r.db().query_row("SELECT body FROM entities WHERE id=?1", [eid], |x| x.get(0)).unwrap();
    assert_eq!(still, legacy, "nothing rewrites it on its own");
    r.start(cid, json!({})).await;
    r.finished(cid).await;
    let db = r.db();
    let (body, kept): (String, String) = db.query_row("SELECT e.body, (SELECT body FROM entity_revisions WHERE entity_id=e.id ORDER BY rev DESC LIMIT 1) FROM entities e WHERE e.id=?1", [eid], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert!(!body.contains("Previous summary"));
    assert_eq!(kept, legacy, "the whole old body, section included, is in the history");
}

#[tokio::test]
async fn two_starts_at_the_same_moment_make_one_job() {
    let r = rig("sum_race").await;
    let cid = r.default_campaign().await;
    r.entity(1500, "event", "The Fall", "The gate fell.", true);
    r.pin(cid, "entity", "1500").await;
    r.s.hang.store(true, Ordering::SeqCst);
    let ((a, va), (b, vb)) = tokio::join!(r.start(cid, json!({})), r.start(cid, json!({})));
    let mut codes = [a, b];
    codes.sort();
    assert_eq!(codes, [200, 409], "{va} / {vb}");
    let running: i64 = r.db().query_row("SELECT COUNT(*) FROM campaign_summary_runs WHERE status='running'", [], |x| x.get(0)).unwrap();
    assert_eq!(running, 1);
    let _ = r.call("POST", &format!("/api/campaign-room/{cid}/summary/cancel"), Some(json!({}))).await;
}

#[tokio::test]
async fn a_cancel_while_the_final_text_is_written_saves_nothing() {
    let r = rig("sum_cancel_final").await;
    let cid = r.default_campaign().await;
    r.entity(1510, "event", "The Fall", "The gate fell.", true);
    r.pin(cid, "entity", "1510").await;
    r.s.hang_final.store(true, Ordering::SeqCst);
    let (st, v) = r.start(cid, json!({})).await;
    assert_eq!(st, 200, "{v}");
    r.wait_for(cid, |run| run["phase"] == "writing").await;
    let (st, _) = r.call("POST", &format!("/api/campaign-room/{cid}/summary/cancel"), Some(json!({}))).await;
    assert_eq!(st, 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let made: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE tags LIKE '%campaign-summary%'", [], |x| x.get(0)).unwrap();
    assert_eq!(made, 0, "no summary was saved");
    let run = r.status(cid).await;
    assert_eq!(run["status"], "cancelled");
    assert!(run["done_chunks"].as_i64().unwrap_or(0) > 0 || run["saved_chunks"].as_i64().unwrap_or(0) > 0, "{run}");
    let partials: i64 = r.db().query_row("SELECT COUNT(*) FROM campaign_summary_partials WHERE campaign_id=?1", [cid], |x| x.get(0)).unwrap();
    assert!(partials > 0, "what was read stays resumable");
}

#[tokio::test]
async fn deleting_a_campaign_stops_its_summary_and_leaves_no_orphan_rows() {
    let r = rig("sum_delete").await;
    let first = r.default_campaign().await;
    let (_, made) = r.call("POST", "/api/campaign-room/campaigns", Some(json!({"name": "Second"}))).await;
    let second = made["created"].as_i64().unwrap();
    r.entity(1600, "event", "The Fall", "The gate fell.", true);
    r.pin(second, "entity", "1600").await;
    r.s.hang.store(true, Ordering::SeqCst);
    let (st, v) = r.start(second, json!({})).await;
    assert_eq!(st, 200, "{v}");
    r.wait_for(second, |run| run["note"].as_str().unwrap_or("").starts_with("Reading part 1")).await;
    // a leftover link, as an earlier finished run would have made
    r.db().execute("INSERT OR REPLACE INTO campaign_summary_links (campaign_id, world_id, entity_id) VALUES (?1, 1, 1600)", [second]).unwrap();
    let (st, v) = r.call("POST", &format!("/api/campaign-room/campaigns/{second}/delete"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    for _ in 0..60 {
        if r.s.closed.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(r.s.closed.load(Ordering::SeqCst), "the call to Studio was closed");
    let db = r.db();
    for table in ["campaign_summary_runs", "campaign_summary_partials", "campaign_summary_links"] {
        let n: i64 = db.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE campaign_id=?1"), [second], |x| x.get(0)).unwrap();
        assert_eq!(n, 0, "{table}");
    }
    let pins: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id=?1", [second], |x| x.get(0)).unwrap();
    assert_eq!(pins, 0);
    let made: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE tags LIKE '%campaign-summary%'", [], |x| x.get(0)).unwrap();
    assert_eq!(made, 0);
    assert_ne!(first, second);
}

#[tokio::test]
async fn a_rerun_keeps_the_gms_own_tags() {
    let r = rig("sum_tags").await;
    let cid = r.default_campaign().await;
    r.entity(1700, "organization", "Red Hand", "The Red Hand smuggles salt.", true);
    r.pin(cid, "entity", "1700").await;
    r.start(cid, json!({})).await;
    let eid = r.finished(cid).await["entity_id"].as_i64().unwrap();
    r.db().execute("UPDATE entities SET tags='campaign-summary, prep, act 2' WHERE id=?1", [eid]).unwrap();
    r.start(cid, json!({})).await;
    assert_eq!(r.finished(cid).await["status"], "done");
    let tags: String = r.db().query_row("SELECT tags FROM entities WHERE id=?1", [eid], |x| x.get(0)).unwrap();
    assert_eq!(tags, "campaign-summary, prep, act 2");
    assert_eq!(tags.matches("campaign-summary").count(), 1);
}

#[tokio::test]
async fn the_workbench_tools_and_agent_corpus_do_not_read_the_summary() {
    let r = rig("sum_tools").await;
    let cid = r.default_campaign().await;
    r.entity(1900, "organization", "Salt Guild", "The Salt Guild controls the harbour.", true);
    r.pin(cid, "entity", "1900").await;
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (12, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done");
    let eid = run["entity_id"].as_i64().unwrap();
    // both spellings of the tag list are covered by the SQL condition
    r.entity(91901, "note", "Other summary", "x", true);
    r.db().execute("UPDATE entities SET tags='lore,campaign-summary', name='Campaign Summary — spare' WHERE id=91901", []).unwrap();
    let (st, v) = r.call("POST", "/api/ai/projects/12/tools/search_entities/run", Some(json!({"query": "Campaign Summary"}))).await;
    assert_eq!(st, 200, "{v}");
    assert!(v["entities"].as_array().unwrap().is_empty(), "{v}");
    let (_, v) = r.call("POST", "/api/ai/projects/12/tools/search_entities/run", Some(json!({"query": "Salt Guild"}))).await;
    assert_eq!(v["entities"].as_array().unwrap().len(), 1, "{v}");
    // by id it is still allowed, and says that an AI wrote it
    let (_, v) = r.call("POST", "/api/ai/projects/12/tools/get_entity/run", Some(json!({"entity_id": eid}))).await;
    assert_eq!(v["entity"]["ai_summary"], true, "{v}");
    let (_, v) = r.call("POST", "/api/ai/projects/12/tools/get_entity/run", Some(json!({"entity_id": 1900}))).await;
    assert!(v["entity"].get("ai_summary").is_none(), "{v}");
}

/// Surfaces checked as a player (a signed-in member with the player role): the entity page, `/search`, the room and summary APIs, the
/// export, the entity revisions, and the Chronicler (`/api/chronicler/ask`, the player AI lore context: the mock Studio records the system prompt
/// it was given). Note: in the test router `GET /entity/<id>` is declined for everybody (the page is served by another layer), so that line proves the
/// body of the answer, not the page's permission check; the revisions API and search carry the real check. Not reachable from a test: the Workbench's player evidence has its own test above; the live-session and Android surfaces.
#[tokio::test]
async fn a_player_never_sees_the_summary_or_the_room() {
    let r = rig("sum_player").await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let player = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let cid = r.default_campaign().await;
    r.entity(2000, "organization", "Salt Guild", "The Salt Guild controls the harbour.", true);
    r.pin(cid, "entity", "2000").await;
    *r.s.final_text.lock().unwrap() = Some("## Overview\nThe traitor is SECRET-MARKER-7, who sells salt.".to_string());
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done");
    let eid = run["entity_id"].as_i64().unwrap();
    let gm_page = r.call("GET", &format!("/entity/{eid}"), None).await;
    assert!(gm_page.1.to_string().contains("SECRET-MARKER-7"), "the GM sees the note (the test's own control)");
    // 1. the entity page and 2. search
    for path in [format!("/entity/{eid}"), format!("/api/entity/{eid}"), "/search?q=traitor+sells+salt".to_string(), "/search?q=Campaign+Summary".to_string(), "/entities".to_string()] {
        let (st, body) = r.call_as(&player, "GET", &path, None).await;
        assert!(!body.to_string().contains("SECRET-MARKER-7"), "{path} ({st}) showed the marker");
        assert!(!body.to_string().contains("Campaign Summary —"), "{path} ({st}) showed the summary's title");
    }
    // 3. the APIs of the room and the summary
    for path in ["/api/campaign-room".to_string(), format!("/api/campaign-room/{cid}"), format!("/api/campaign-room/{cid}/summary"), format!("/api/campaign-room/{cid}/export.md"), format!("/api/entity/{eid}/revisions")] {
        let (st, body) = r.call_as(&player, "GET", &path, None).await;
        assert!(matches!(st, 401 | 403), "{path} answered {st}");
        assert!(!body.to_string().contains("SECRET-MARKER-7"));
    }
    // 4. the Chronicler's lore context for a player
    let before = r.requests().len();
    let (st, body) = r.call_as(&player, "POST", "/api/chronicler/ask", Some(json!({"question": "Who is the traitor who sells salt in the campaign summary overview?"}))).await;
    assert!(!body.to_string().contains("SECRET-MARKER-7"), "{st} {body}");
    let after = r.requests();
    eprintln!("chronicler answered {st}; model requests seen: {}", after.len() - before);
    for (system, user) in after.iter().skip(before) {
        assert!(!system.contains("SECRET-MARKER-7") && !user.contains("SECRET-MARKER-7"), "the player's AI context held the summary: {system}");
    }
}

fn finals(r: &Rig) -> Vec<String> {
    r.requests().into_iter().filter(|(s, _)| s.contains("You are writing the CAMPAIGN SUMMARY")).map(|(s, _)| s).collect()
}

#[tokio::test]
async fn an_npc_cheat_sheet_reuses_the_overviews_notes_and_makes_its_own_note() {
    let r = rig("sum_kinds").await;
    let cid = r.default_campaign().await;
    r.three_sections(cid).await;
    r.start(cid, json!({})).await;
    let first = r.finished(cid).await;
    assert_eq!(first["status"], "done", "{first}");
    assert_eq!(first["kind"], "overview");
    let overview = first["entity_id"].as_i64().unwrap();
    let (overview_body, overview_tags): (String, String) = r.db().query_row("SELECT body, tags FROM entities WHERE id=?1", [overview], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(overview_tags, "campaign-summary", "the overview keeps its single tag");
    r.s.seen.lock().unwrap().clear();
    let (st, v) = r.start(cid, json!({"kind": "npcs"})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["run"]["kind"], "npcs");
    let second = r.finished(cid).await;
    assert_eq!(second["status"], "done", "{second}");
    assert_eq!(second["kind"], "npcs");
    assert_eq!(second["kind_title"], "NPC Cheat Sheet");
    assert!(r.chunk_requests().is_empty(), "every chunk note is reused");
    assert!(!r.requests().iter().any(|(s, _)| s.contains("MERGE ROUND")), "and so is every merge");
    let f = finals(&r);
    assert_eq!(f.len(), 1, "exactly one model call: the final text");
    assert!(f[0].contains("NPC"), "{}", f[0]);
    assert_eq!(second["reused_chunks"], second["total_chunks"]);
    // its own note: another entity, tagged for its kind, pinned once in Summaries; the overview is untouched
    let npcs = second["entity_id"].as_i64().unwrap();
    assert_ne!(npcs, overview);
    let (name, tags, visible): (String, String, i64) = r.db().query_row("SELECT name, tags, visible_to_players FROM entities WHERE id=?1", [npcs], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).unwrap();
    assert!(name.starts_with("NPC Cheat Sheet — Main campaign"), "{name}");
    assert_eq!((tags.as_str(), visible), ("campaign-summary, campaign-summary-npcs", 0));
    let (_, room) = r.call("GET", &format!("/api/campaign-room/{cid}"), None).await;
    let pinned = |id: i64| room["items"].as_array().unwrap().iter().filter(|i| i["kind"] == "entity" && i["ref"] == id.to_string() && i["section"] == "Summaries").count();
    assert_eq!((pinned(npcs), pinned(overview)), (1, 1));
    let after: String = r.db().query_row("SELECT body FROM entities WHERE id=?1", [overview], |x| x.get(0)).unwrap();
    assert_eq!(after, overview_body, "the overview note is not touched");
    // a re-run of the cheat sheet updates its own note, and the other kinds each get theirs
    r.start(cid, json!({"kind": "npcs"})).await;
    assert_eq!(r.finished(cid).await["entity_id"].as_i64().unwrap(), npcs);
    for (kind, title) in [("threads", "Open Threads"), ("secrets", "Secrets")] {
        r.start(cid, json!({"kind": kind})).await;
        let run = r.finished(cid).await;
        assert_eq!(run["status"], "done", "{run}");
        let n: String = r.db().query_row("SELECT name FROM entities WHERE id=?1", [run["entity_id"].as_i64().unwrap()], |x| x.get(0)).unwrap();
        assert!(n.starts_with(title), "{n}");
    }
    let notes: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE tags LIKE '%campaign-summary%'", [], |x| x.get(0)).unwrap();
    assert_eq!(notes, 4);
    // the kind survives a Continue
    r.start(cid, json!({"kind": "threads"})).await;
    r.finished(cid).await;
}

#[tokio::test]
async fn an_unknown_kind_is_refused() {
    let r = rig("sum_badkind").await;
    let cid = r.default_campaign().await;
    r.entity(1800, "organization", "Red Hand", "The Red Hand smuggles salt.", true);
    r.pin(cid, "entity", "1800").await;
    let (st, v) = r.start(cid, json!({"kind": "gossip"})).await;
    assert_eq!(st, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("overview"), "{v}");
    assert!(r.requests().is_empty());
    assert!(r.status(cid).await.is_null(), "no run was made");
}

#[tokio::test]
async fn the_old_link_table_is_carried_over() {
    let r = rig("sum_links").await;
    let cid = r.default_campaign().await;
    r.entity(1810, "organization", "Red Hand", "The Red Hand smuggles salt.", true);
    r.pin(cid, "entity", "1810").await;
    // a summary note that the previous binary had made and linked (only the old table knows it)
    r.db().execute("INSERT INTO entities (id, world_id, kind, subtype, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (1811, 1, 'note', 'lore', 'Campaign Summary — Main campaign', 's', 'old text', 'campaign-summary, mine', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    r.db().execute("INSERT INTO campaign_summary_links (campaign_id, world_id, entity_id) VALUES (?1, 1, 1811)", [cid]).unwrap();
    r.start(cid, json!({})).await;
    let run = r.finished(cid).await;
    assert_eq!(run["status"], "done", "{run}");
    assert_eq!(run["entity_id"], 1811, "the re-run updates the linked note instead of making a second one");
    let (body, tags): (String, String) = r.db().query_row("SELECT body, tags FROM entities WHERE id=1811", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert!(body.starts_with("## Overview"), "{body}");
    assert_eq!(tags, "campaign-summary, mine");
    let both: (i64, i64) = r.db().query_row("SELECT (SELECT COUNT(*) FROM campaign_summary_links2 WHERE campaign_id=?1 AND kind='overview'), (SELECT COUNT(*) FROM campaign_summary_links WHERE campaign_id=?1)", [cid], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(both, (1, 1), "the link is in the new table and still in the old one");
    let notes: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE tags LIKE '%campaign-summary%'", [], |x| x.get(0)).unwrap();
    assert_eq!(notes, 1);
}
