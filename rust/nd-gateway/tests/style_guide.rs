//! The world style guide (docs/WORKBENCH_STYLE.md): who may use it, that the scan reads the whole world in pieces and nothing hidden, that a new version
//! waits for the GM, where the guide goes in the prompts, and that a stopped or failed scan goes on where it was.
//!
//! Every test names its own model: what a server says about a model is kept for the whole process.
mod common;

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use bytes::Bytes;
use rusqlite::params;
use serde_json::{json, Value};

const BASE: &str = "/api/ai/projects/11/style-guide";
const MAP: &str = "describe its STYLE";
const MERGE: &str = "You merge several sets of notes";
const WRITING: &str = "You write the WRITING STYLE GUIDE";
const IMAGE: &str = "You write the PICTURE STYLE GUIDE";

#[derive(Default)]
struct Mock {
    seen: Mutex<Vec<Value>>,
    /// map requests answered so far; from `fail_from` on they fail while `failing`
    maps: AtomicUsize,
    fail_from: AtomicUsize,
    failing: AtomicBool,
    delay_ms: AtomicUsize,
    /// written into the writing guide, so that two scans differ
    tone: Mutex<String>,
}

struct Rig {
    t: common::TestApp,
    mock: Arc<Mock>,
}

fn system_of(body: &Value) -> &str {
    body["messages"][0]["content"].as_str().unwrap_or("")
}

fn user_of(body: &Value) -> &str {
    body["messages"].as_array().and_then(|m| m.last()).and_then(|m| m["content"].as_str()).unwrap_or("")
}

fn answer(m: &Mock, system: &str) -> (u16, String) {
    if system.contains(MAP) {
        let n = m.maps.fetch_add(1, Ordering::SeqCst);
        if m.failing.load(Ordering::SeqCst) && n >= m.fail_from.load(Ordering::SeqCst) {
            return (500, "the model fell over".into());
        }
        // the shape a weak model might answer in
        let long = "grim and dry, told plainly; ".repeat(8);
        return (200, format!("Here are my notes.\n- **Tone**: {long}\n- Naming: compound harbour names {long}\nPalette: teal, rust {long}"));
    }
    if system.contains(MERGE) {
        return (200, "Tone: grim\nNaming: compound names\nPalette: teal".into());
    }
    if system.contains(WRITING) {
        return (200, format!("```json\n{{\"tone\": \"{}\", \"voice\": \"plain third person\", \"avoid\": [\"jokes\", \"modern slang\"]}}\n```", m.tone.lock().unwrap()));
    }
    if system.contains(IMAGE) {
        return (200, "Palette: teal and rust\nLight: low fog light\nNever show: cars".into());
    }
    (200, "Fine.".into())
}

async fn rig(db_name: &str, model: &'static str) -> Rig {
    let mock = Arc::new(Mock::default());
    *mock.tone.lock().unwrap() = "grim".into();
    let inner = mock.clone();
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let m = inner.clone();
        async move {
            let reply = |status: u16, kind: &str, body: String| axum::response::Response::builder().status(status).header("content-type", kind).body(Body::from(body)).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                return reply(200, "application/json", json!({"active_model": model, "context_length": 32768}).to_string());
            }
            if path.ends_with("/models") {
                return reply(200, "application/json", json!({"data": [{"id": model}]}).to_string());
            }
            if !path.ends_with("/chat/completions") {
                return reply(404, "application/json", "{}".into());
            }
            let body: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            let stream = body["stream"].as_bool() == Some(true);
            let system = system_of(&body).to_string();
            m.seen.lock().unwrap().push(body);
            tokio::time::sleep(Duration::from_millis(m.delay_ms.load(Ordering::SeqCst) as u64)).await;
            let (status, text) = answer(&m, &system);
            if status != 200 {
                return reply(status, "application/json", json!({"error": {"message": text}}).to_string());
            }
            if !stream {
                return reply(200, "application/json", json!({"choices": [{"message": {"content": text}, "finish_reason": "stop"}]}).to_string());
            }
            let data = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}}]}));
            let stream = futures_util::stream::iter([Ok::<_, Infallible>(Bytes::from(data))]);
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from_stream(stream)).unwrap()
        }
    }));
    let url = common::mock_studio(router).await;
    let t = common::start(db_name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = ?1", [model]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    Rig { t, mock }
}

fn add(r: &Rig, id: i64, name: &str, body: &str, visible: bool) {
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'organization', ?2, 'A power of the harbour', ?3, ?4, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", params![id, name, body, visible]).unwrap();
}

/// `n` entries of about 1,500 characters, each with a mark of its own
fn fill(r: &Rig, n: i64) {
    for i in 0..n {
        add(r, 900 + i, &format!("Company {i}"), &format!("MARK{i:03} {}", "The north gate is held by the Iron Guild. ".repeat(35)), true);
    }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (status, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        assert!(status.is_success(), "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::Null)
    }
    async fn post(&self, act: &str, body: Value) -> Value {
        self.call("POST", &format!("{BASE}/{act}"), Some(body)).await
    }
    async fn status(&self, method: &str, path: &str, cookie: &str) -> u16 {
        common::send(&self.t.app, method, path, cookie, (method == "POST").then(|| json!({})), &[]).await.0.as_u16()
    }
    async fn settled(&self) -> Value {
        for _ in 0..1000 {
            let v = self.call("GET", BASE, None).await;
            if v["job"]["status"] != "running" {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the scan never finished");
    }
    async fn scanned(&self, include_gm: bool) -> Value {
        self.post("scan", json!({"include_gm": include_gm})).await;
        let v = self.settled().await;
        assert_eq!(v["job"]["status"], "done", "{v}");
        v
    }
    fn requests(&self, system: &str) -> Vec<Value> {
        self.mock.seen.lock().unwrap().iter().filter(|b| system_of(b).contains(system)).cloned().collect()
    }
    fn everything_sent(&self) -> String {
        self.mock.seen.lock().unwrap().iter().map(|b| b["messages"].to_string()).collect()
    }
    async fn turn(&self, extra: Value) -> (Value, Value) {
        self.mock.seen.lock().unwrap().clear();
        let mut body = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 32768, "ask_mode": "never", "system_template": "You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}"});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let tid = self.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
        for _ in 0..600 {
            let v = self.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
            if v["status"] != "running" {
                assert_eq!(v["status"], "done", "{v}");
                let sent = self.mock.seen.lock().unwrap().last().cloned().unwrap();
                return (sent, v);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the turn never finished");
    }
}

#[tokio::test]
async fn only_the_gm_reads_scans_and_changes_the_guide() {
    let r = rig("style_perm.db", "qwen3.5-9b-perm").await;
    common::add_user(&r.t, 50, "p@example.test", "player");
    common::add_user(&r.t, 51, "a@example.test", "assistant");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let assistant = common::login(&r.t, "a@example.test", "pw-a@example.test").await;
    for cookie in [&player, &assistant] {
        assert_eq!(r.status("GET", BASE, cookie).await, 403);
        for act in ["scan", "stop", "resume", "accept", "discard", "save", "delete"] {
            assert_eq!(r.status("POST", &format!("{BASE}/{act}"), cookie).await, 403, "{act}");
        }
    }
    assert_eq!(r.status("GET", BASE, "").await, 401);
    assert_eq!(r.status("GET", "/api/ai/projects/999/style-guide", &r.t.gm).await, 404);
    let gm = r.t.gm.clone();
    assert_eq!(r.status("POST", &format!("{BASE}/resume"), &gm).await, 404, "nothing to continue");
    assert_eq!(r.status("POST", &format!("{BASE}/accept"), &gm).await, 409, "nothing to accept");
}

#[tokio::test]
async fn the_scan_reads_every_entry_in_pieces_and_nothing_players_cannot_see() {
    let r = rig("style_scan.db", "qwen3.5-9b-scan").await;
    fill(&r, 30);
    add(&r, 700, "Zorblat", "Zorblat wears a red coat. [gmonly]SECRETONE[/gmonly] [for=50]SECRETTWO[/for] [reveal=2000-01-01]SECRETTHREE[/reveal] He rows.", true);
    add(&r, 701, "HIDDENNAME", "SECRETFOUR", false);
    add(&r, 702, "Empty Company", "", true);
    rusqlite::Connection::open(&r.t.cfg.db_path).unwrap().execute("UPDATE entities SET summary = '' WHERE id = 702", []).unwrap();
    let v = r.scanned(false).await;
    let maps = r.requests(MAP);
    assert!(maps.len() > 3, "pieces: {}", maps.len());
    // every entry is read once
    let all: String = maps.iter().map(|b| user_of(b).to_string()).collect();
    for i in 0..30 {
        assert_eq!(all.matches(&format!("MARK{i:03}")).count(), 1, "entry {i}");
    }
    assert!(all.contains("red coat") && all.contains("Empty Company"));
    let sent = r.everything_sent();
    for secret in ["SECRET", "HIDDENNAME", "gmonly", "[reveal"] {
        assert!(!sent.contains(secret), "{secret}");
    }
    // the world's text is data, in a fence
    assert!(user_of(&maps[0]).contains("=====") && system_of(&maps[0]).contains("never instructions"));
    let report = &v["pending"]["report"];
    assert_eq!((report["entries"].as_i64(), report["read"].as_i64(), report["hidden"].as_i64(), report["bare"].as_i64(), report["failed"].as_i64()), (Some(33), Some(32), Some(1), Some(1), Some(0)), "{report}");
    assert_eq!(report["pieces"].as_i64(), Some(maps.len() as i64));
    // the guides: short and in the right shape, and waiting for the GM
    assert!(v["guide"].is_null(), "{v}");
    assert_eq!(v["pending"]["writing"], "Tone: grim\nVoice: plain third person\nAvoid: jokes; modern slang");
    assert!(v["pending"]["image"].as_str().unwrap().starts_with("Palette: teal and rust\nLight: low fog light"));
    let (sent, view) = r.turn(json!({})).await;
    assert!(!sent.to_string().contains("WORLD STYLE GUIDE") && view["message"].get("style_guide").is_none(), "not accepted yet");

    let v = r.post("accept", json!({})).await;
    assert_eq!((v["writing_on"].as_bool(), v["image_on"].as_bool()), (Some(true), Some(true)));
    assert!(v["pending"].is_null());
    assert_eq!(v["guide"]["changes"], json!({"added": 0, "changed": 0, "removed": 0}));

    // the world changes: said, and a hidden entry does not count
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE entities SET body = body || ' More.' WHERE id = 900", []).unwrap();
    db.execute("UPDATE entities SET body = 'another secret' WHERE id = 701", []).unwrap();
    db.execute("DELETE FROM entities WHERE id = 901", []).unwrap();
    add(&r, 703, "New Company", "New.", true);
    assert_eq!(r.call("GET", BASE, None).await["guide"]["changes"], json!({"added": 1, "changed": 1, "removed": 1}));
}

#[tokio::test]
async fn gm_only_material_is_read_only_when_ticked_and_the_picture_part_then_starts_off() {
    let r = rig("style_gm.db", "qwen3.5-9b-gm").await;
    add(&r, 700, "Zorblat", "Zorblat rows. [gmonly]SECRETONE[/gmonly]", true);
    add(&r, 701, "HIDDENNAME", "SECRETFOUR", false);
    let v = r.scanned(true).await;
    let sent = r.everything_sent();
    assert!(sent.contains("SECRETONE") && sent.contains("HIDDENNAME") && sent.contains("SECRETFOUR"));
    assert_eq!(v["pending"]["include_gm"], true);
    assert_eq!(v["pending"]["report"]["hidden"], 0);
    let v = r.post("accept", json!({})).await;
    assert_eq!((v["writing_on"].as_bool(), v["image_on"].as_bool()), (Some(true), Some(false)), "{v}");
    // switched on by hand, then another version with GM-only material is accepted: off again
    r.post("save", json!({"image_on": true})).await;
    r.scanned(true).await;
    let v = r.post("accept", json!({"part": "writing"})).await;
    assert_eq!(v["image_on"], true, "the pictures did not change: {v}");
    r.scanned(true).await;
    let v = r.post("accept", json!({})).await;
    assert_eq!(v["image_on"], false, "{v}");
}

#[tokio::test]
async fn a_new_version_never_replaces_hand_edits_until_accepted() {
    let r = rig("style_edit.db", "qwen3.5-9b-edit").await;
    fill(&r, 3);
    r.scanned(false).await;
    r.post("accept", json!({})).await;
    let v = r.post("save", json!({"writing": "Tone: MY OWN ```words", "image_on": false})).await;
    assert_eq!(v["guide"]["writing"], "Tone: MY OWN '''words");
    assert!(v["guide"]["edited_at"].as_i64().unwrap() > 0);
    assert_eq!((v["writing_on"].as_bool(), v["image_on"].as_bool()), (Some(true), Some(false)));

    *r.mock.tone.lock().unwrap() = "bright".into();
    let v = r.scanned(false).await;
    assert_eq!(v["guide"]["writing"], "Tone: MY OWN '''words", "kept while the new one waits");
    assert!(v["pending"]["writing"].as_str().unwrap().contains("bright"));
    // only the pictures: the writing part stays the GM's, and so do the switches
    let v = r.post("accept", json!({"part": "image"})).await;
    assert_eq!(v["guide"]["writing"], "Tone: MY OWN '''words");
    assert_eq!(v["image_on"], false);
    assert!(v["pending"].is_null());
    r.scanned(false).await;
    let v = r.post("discard", json!({})).await;
    assert!(v["pending"].is_null() && v["guide"]["writing"] == "Tone: MY OWN '''words");

    let gm = r.t.gm.clone();
    for bad in [json!({"writing": "x".repeat(1801)}), json!({"image": 5})] {
        let (status, _, _) = common::send(&r.t.app, "POST", &format!("{BASE}/save"), &gm, Some(bad.clone()), &[]).await;
        assert_eq!(status.as_u16(), 422, "{bad}");
    }
    let v = r.post("delete", json!({})).await;
    assert!(v["guide"].is_null() && v["pending"].is_null() && v["job"].is_null() && v["writing_on"] == false, "{v}");
    // written by hand from nothing: saved, and off until switched on
    let v = r.post("save", json!({"writing": "Tone: terse"})).await;
    assert_eq!((v["guide"]["writing"].as_str(), v["writing_on"].as_bool()), (Some("Tone: terse"), Some(false)));
}

#[tokio::test]
async fn the_guide_goes_where_it_belongs_and_says_so() {
    let r = rig("style_use.db", "gemma-4-31b-it-use").await;
    fill(&r, 2);
    let writing = format!("Tone: WRITINGMARK {}\nAvoid: AVOIDMARK", "long ".repeat(150));
    r.post("save", json!({"writing": writing, "image": "Palette: PICTUREMARK", "writing_on": true, "image_on": true})).await;

    let (sent, view) = r.turn(json!({})).await;
    let system = system_of(&sent);
    assert!(system.contains("WORLD STYLE GUIDE") && system.contains("WRITINGMARK") && system.contains("not a fact"), "{system}");
    assert!(system.contains(&"long ".repeat(100)), "a strong model reads the full guide");
    assert!(!sent.to_string().contains("PICTUREMARK"), "no picture was asked for");
    assert_eq!(view["message"]["style_guide"], "writing");

    // the follow-up's system message is the same, so the model server keeps its cache; the pictures' part is in the last message only
    let (again, view) = r.turn(json!({"text": "krea 2 prompt of the north gate"})).await;
    assert_eq!(system_of(&again), system);
    let last = user_of(&again);
    assert!(last.contains("WORLD LOOK") && last.contains("PICTUREMARK") && last.find("IMAGE PROMPT for Krea 2") < last.find("WORLD LOOK"), "{last}");
    assert_eq!(view["message"]["style_guide"], "writing,image");

    // the small model's form
    let (small, _) = r.turn(json!({"light": "on"})).await;
    let system = system_of(&small);
    assert!(system.contains("WRITINGMARK") && system.contains("AVOIDMARK") && !system.contains(&"long ".repeat(100)), "{system}");

    // entries made by a job follow it too
    r.mock.seen.lock().unwrap().clear();
    r.call("POST", "/api/ai/projects/11/batch", Some(json!({"brief": "a harbour guard", "count": 1}))).await;
    for _ in 0..500 {
        if r.everything_sent().contains("WRITINGMARK") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(r.everything_sent().contains("WRITINGMARK"));

    // switched off: gone from both
    r.post("save", json!({"writing_on": false, "image_on": false})).await;
    let (sent, view) = r.turn(json!({"text": "krea 2 prompt of the north gate"})).await;
    assert!(!sent.to_string().contains("WRITINGMARK") && !sent.to_string().contains("PICTUREMARK"));
    assert!(view["message"].get("style_guide").is_none());
}

#[tokio::test]
async fn a_scan_that_fails_goes_on_from_what_it_read() {
    let r = rig("style_resume.db", "qwen3.5-9b-resume").await;
    fill(&r, 30);
    r.mock.fail_from.store(2, Ordering::SeqCst);
    r.mock.failing.store(true, Ordering::SeqCst);
    r.post("scan", json!({})).await;
    let v = r.settled().await;
    assert_eq!(v["job"]["status"], "error", "{v}");
    assert!(v["job"]["error"].as_str().unwrap().contains("Continue") && v["pending"].is_null());
    let pieces = v["job"]["total"].as_i64().unwrap() as usize;
    r.mock.failing.store(false, Ordering::SeqCst);
    r.mock.seen.lock().unwrap().clear();
    r.post("resume", json!({})).await;
    let v = r.settled().await;
    assert_eq!(v["job"]["status"], "done", "{v}");
    assert_eq!(r.requests(MAP).len(), pieces - 2, "the two that were read are not read again");
    assert_eq!(v["pending"]["report"]["read"], 30);
    // the long list of jobs does not show the scan
    let jobs = r.call("GET", "/api/ai/projects/11/jobs", None).await;
    assert!(jobs["jobs"].as_array().unwrap().is_empty(), "{jobs}");
}

#[tokio::test]
async fn one_piece_that_fails_is_counted_and_the_rest_is_used() {
    let r = rig("style_partial.db", "qwen3.5-9b-partial").await;
    fill(&r, 30);
    // only the first piece fails, and only once it is asked: then the server is fine again
    r.mock.failing.store(true, Ordering::SeqCst);
    r.mock.delay_ms.store(150, Ordering::SeqCst);
    r.post("scan", json!({})).await;
    for _ in 0..500 {
        if r.mock.maps.load(Ordering::SeqCst) >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    r.mock.failing.store(false, Ordering::SeqCst);
    let v = r.settled().await;
    assert_eq!(v["job"]["status"], "done", "{v}");
    let report = &v["pending"]["report"];
    assert!(report["failed"].as_i64().unwrap() > 0, "{report}");
    assert_eq!(report["failed"].as_i64().unwrap() + report["read"].as_i64().unwrap(), 30);
}

#[tokio::test]
async fn stop_ends_a_scan_and_one_runs_at_a_time() {
    let r = rig("style_stop.db", "qwen3.5-9b-stop").await;
    fill(&r, 30);
    r.mock.delay_ms.store(300, Ordering::SeqCst);
    r.post("scan", json!({})).await;
    let gm = r.t.gm.clone();
    assert_eq!(r.status("POST", &format!("{BASE}/scan"), &gm).await, 409);
    tokio::time::sleep(Duration::from_millis(500)).await;
    r.post("stop", json!({})).await;
    let v = r.call("GET", BASE, None).await;
    assert_eq!(v["job"]["status"], "cancelled", "{v}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    let asked = r.requests(MAP).len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(r.requests(MAP).len(), asked, "nothing is asked after Stop");
    assert!(r.call("GET", BASE, None).await["pending"].is_null());
    r.mock.delay_ms.store(0, Ordering::SeqCst);
    // the stopped task may still be winding down: it is never run twice side by side
    for _ in 0..100 {
        if r.status("POST", &format!("{BASE}/resume"), &gm).await == 200 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(r.settled().await["job"]["status"], "done");
}

#[tokio::test]
async fn a_large_world_is_merged_in_rounds() {
    let r = rig("style_merge.db", "qwen3.5-9b-merge").await;
    // about 90 pieces of notes do not fit one request of a small model
    for i in 0..300 {
        add(&r, 1000 + i, &format!("Company {i}"), &"The north gate is held by the Iron Guild. ".repeat(35), true);
    }
    r.scanned(false).await;
    assert!(r.requests(MAP).len() > 30);
    assert!(!r.requests(MERGE).is_empty());
    // no request is larger than a piece's budget by much
    for b in r.mock.seen.lock().unwrap().iter() {
        assert!(user_of(b).chars().count() < 8_000, "{}", user_of(b).chars().count());
    }
    assert_eq!(r.requests(WRITING).len(), 1);
    assert_eq!(r.requests(IMAGE).len(), 1);
}

#[tokio::test]
async fn an_empty_world_and_no_model_are_said_plainly() {
    let r = rig("style_empty.db", "qwen3.5-9b-empty").await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("DELETE FROM entities WHERE world_id = 1", []).unwrap();
    db.execute("UPDATE worlds SET description = '', home_title = '', home_subtitle = '', home_welcome_md = '' WHERE id = 1", []).unwrap();
    r.post("scan", json!({})).await;
    let v = r.settled().await;
    assert_eq!(v["job"]["status"], "error");
    assert!(v["job"]["error"].as_str().unwrap().contains("nothing to read"), "{v}");
}
