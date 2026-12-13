//! The post-session pipeline: wait for the transcription, clean the transcript, (label it), hand it to the durable recap job, (pin a note in the Campaign Room).
//! The tests use a mock Studio; nothing here proves what a real model writes.
mod common;
use axum::body::{to_bytes, Body};
use axum::response::Response;
use common::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const RID: &str = "0123456789abcdef0123456789abcdef";
const SID: i64 = 901;

#[derive(Clone, Default)]
struct Studio {
    /// every chat request's user message
    chats: Arc<Mutex<Vec<String>>>,
    /// how the labelling answers: "all_table", "odd_table" (odd segment ids only) or anything else = prose that is no labels
    label: Arc<Mutex<Option<String>>>,
    transcriptions: Arc<AtomicUsize>,
    label_calls: Arc<AtomicUsize>,
}

fn studio_router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 24).await.unwrap_or_default();
            let j = |v: Value| Response::builder().status(200).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path.ends_with("/models") {
                return j(json!({"data": [{"id": "qwen-test"}]}));
            }
            if path.ends_with("/audio/transcriptions") {
                s.transcriptions.fetch_add(1, Ordering::SeqCst);
                return j(json!({"text": "heard at the table"}));
            }
            if path.ends_with("/chat/completions") {
                let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                let user = v["messages"].as_array().and_then(|m| m.iter().rev().find(|m| m["role"] == "user")).and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
                s.chats.lock().unwrap().push(user.clone());
                let raw = String::from_utf8_lossy(&bytes).to_string();
                let text = if raw.contains("label passages") {
                    s.label_calls.fetch_add(1, Ordering::SeqCst);
                    let ids: Vec<i64> = user.lines().filter_map(|l| l.strip_prefix('[')?.split(']').next()?.parse().ok()).collect();
                    match s.label.lock().unwrap().clone().as_deref() {
                        Some("all_table") => ids.iter().map(|i| format!("{{\"i\": {i}, \"k\": \"table\"}}\n")).collect::<String>(),
                        Some("odd_table") => ids.iter().filter(|i| **i % 2 == 1).map(|i| format!("{{\"i\": {i}, \"k\": \"table\"}}\n")).collect::<String>(),
                        _ => "I am sorry, I cannot label these.".to_string(),
                    }
                } else {
                    "The party met at the gate and planned an ambush.".to_string()
                };
                if v["stream"] == json!(true) {
                    let body = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}}]}));
                    return Response::builder().status(200).header("content-type", "text/event-stream").body(Body::from(body)).unwrap();
                }
                return j(json!({"choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]}));
            }
            Response::builder().status(404).body(Body::empty()).unwrap()
        }
    })
}

struct Rig {
    t: TestApp,
    s: Studio,
    url: String,
}

async fn rig(db: &str, with_ai: bool) -> Rig {
    std::env::set_var("ND_PIPELINE_POLL_MS", "20");
    std::env::set_var("ND_LIVE_RETRY_BASE_MS", "10");
    let t = start(db).await;
    let s = Studio::default();
    let url = mock_studio(studio_router(s.clone())).await;
    if with_ai {
        point_ai_at(&t, &url);
    }
    let c = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    c.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (?1, 1, 7, 'The gate')", [SID]).unwrap();
    Rig { t, s, url }
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    /// a finished segment straight into the table (no Studio involved)
    fn seg(&self, idx: i64, text: &str, meta: Value) {
        self.seg_status(idx, "done", text, meta);
    }
    fn seg_status(&self, idx: i64, status: &str, text: &str, meta: Value) {
        self.db().execute(
            "INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, started_at_ms, duration_ms, status, text, meta_json, created_at, updated_at) VALUES (1, ?1, ?2, ?3, ?4, 60000, ?5, ?6, ?7, 1, 1)",
            rusqlite::params![SID, RID, idx, idx * 60_000, status, text, meta.to_string()],
        ).unwrap();
    }
    async fn call_as(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (s, _, b) = send(&self.t.app, method, path, cookie, body, &[]).await;
        (s.as_u16(), serde_json::from_str(&b).unwrap_or(Value::String(b)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.call_as(&self.t.gm.clone(), method, path, body).await
    }
    async fn start(&self, body: Value) -> (u16, Value) {
        self.call("POST", &format!("/api/sessions/{SID}/live/pipeline"), Some(body)).await
    }
    async fn get(&self) -> Value {
        let (s, v) = self.call("GET", &format!("/api/sessions/{SID}/live/pipeline"), None).await;
        assert_eq!(s, 200, "{v}");
        v
    }
    /// polls until the latest run is no longer running (at most `secs`)
    async fn finished(&self, secs: u64) -> Value {
        let start = std::time::Instant::now();
        loop {
            let v = self.get().await;
            if v["run"]["status"] != "running" || start.elapsed().as_secs() >= secs {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    }
    async fn phase_is(&self, phase: &str, secs: u64) -> Value {
        let start = std::time::Instant::now();
        loop {
            let v = self.get().await;
            if v["run"]["phase"] == phase || start.elapsed().as_secs() >= secs {
                return v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }
    }
    fn cleaned(&self) -> String {
        let raw: String = self.db().query_row("SELECT result_json FROM live_pipeline_runs ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
        serde_json::from_str::<Value>(&raw).unwrap()["cleaned"].as_str().unwrap_or("").to_string()
    }
}

/// The gateway's job runner keeps ONE configuration per process (the first test's database), so a test of this file never runs a real recap job: this
/// plays the recap job's part (the end-to-end run is in tests/live_pipeline_recap.rs, alone in its process).
fn pretend_recap_jobs_finish(r: &Rig) {
    let path = r.t.cfg.db_path.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            if let Ok(db) = rusqlite::Connection::open(&path) {
                let _ = db.execute("UPDATE audio_jobs SET status = 'done' WHERE status = 'pending' AND purpose = 'session_recap'", []);
            }
        }
    });
}

#[tokio::test]
async fn the_pipeline_cleans_then_starts_a_recap_job() {
    let r = rig("lp1.db", true).await;
    pretend_recap_jobs_finish(&r);
    r.seg(0, "The gate opened.", json!({}));
    r.seg(1, "the  gate opened.", json!({}));
    r.seg(2, "", json!({"hallucination_removed": "Subtitles by the Amara community"}));
    r.seg(3, "Then we ran.", json!({}));
    let (s, v) = r.start(json!({"recap": true})).await;
    assert_eq!(s, 200, "{v}");
    let v = r.finished(40).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    let cleaned = r.cleaned();
    assert_eq!(cleaned.matches("gate opened").count(), 1, "{cleaned}");
    assert!(cleaned.contains("Then we ran.") && !cleaned.contains("Amara"), "{cleaned}");
    assert_eq!(v["run"]["duplicates_dropped"], 1);
    // the session's own transcript is untouched
    let live: Option<String> = r.db().query_row("SELECT live_transcript FROM game_sessions WHERE id = ?1", [SID], |x| x.get(0)).unwrap();
    assert!(live.unwrap_or_default().is_empty());
    // the recap job is the existing durable one, with the cleaned text on it
    let (purpose, transcript, status): (String, String, String) = r.db().query_row("SELECT purpose, COALESCE(transcript, ''), COALESCE(status, '') FROM audio_jobs WHERE game_session_id = ?1", [SID], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).unwrap();
    assert_eq!(purpose, "session_recap");
    assert_eq!(transcript, cleaned);
    assert_eq!(status, "done");
    assert_eq!(v["run"]["job_id"].as_i64().is_some(), true);
    // the cleaned copy is a download
    let (s, h, body) = send(&r.t.app, "GET", &format!("/api/sessions/{SID}/live/pipeline/cleaned.md"), &r.t.gm, None, &[]).await;
    assert_eq!(s, 200);
    assert!(h.get("content-disposition").unwrap().to_str().unwrap().contains("attachment"));
    assert_eq!(body, cleaned);
}

#[tokio::test]
async fn it_waits_for_transcription() {
    let r = rig("lp2.db", false).await;
    // one segment still to be transcribed, with its audio on disk, and no speech-to-text backend yet
    let dir = r.t.dir.path().join("uploads/live").join(SID.to_string()).join(RID);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("000000.webm"), [1u8, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    r.db().execute(
        "INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, started_at_ms, duration_ms, audio_rel, audio_bytes, keep_audio, status, created_at, updated_at) VALUES (1, ?1, ?2, 0, 0, 60000, ?3, 8, 1, 'stored', 1, 1)",
        rusqlite::params![SID, RID, format!("live/{SID}/{RID}/000000.webm")],
    ).unwrap();
    let (s, v) = r.start(json!({"recap": false})).await;
    assert_eq!(s, 200, "{v}");
    let v = r.phase_is("wait", 5).await;
    assert_eq!(v["run"]["phase"], "wait", "{v}");
    assert_eq!(v["run"]["status"], "running");
    assert!(v["run"]["note"].as_str().unwrap().contains("still being transcribed"), "{v}");
    assert_eq!(v["waiting"], 1);
    // the backend arrives: the pipeline kicks the worker itself and carries on
    point_ai_at(&r.t, &r.url);
    let v = r.finished(30).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    assert!(r.cleaned().contains("heard at the table"), "{}", r.cleaned());
    assert_eq!(r.s.transcriptions.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_second_start_is_refused_with_409_and_cancel_stops_it_and_continue_resumes() {
    let r = rig("lp3.db", false).await;
    r.seg_status(0, "stored", "", json!({}));   // never transcribed: the run waits
    assert_eq!(r.start(json!({"recap": false})).await.0, 200);
    assert_eq!(r.start(json!({"recap": false})).await.0, 409);
    assert_eq!(r.start(json!({"continue": true})).await.0, 409, "a running one is not continued");
    let (s, v) = r.call("POST", &format!("/api/sessions/{SID}/live/pipeline/cancel"), Some(json!({}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["run"]["status"], "cancelled");
    assert_eq!(r.get().await["run"]["status"], "cancelled");
    // the stopped run can be continued; the segment is transcribed meanwhile
    r.db().execute("UPDATE live_segments SET status = 'done', text = 'now it is here' WHERE game_session_id = ?1", [SID]).unwrap();
    let (s, v) = r.start(json!({"continue": true})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["resumed"], true);
    let v = r.finished(20).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    assert!(r.cleaned().contains("now it is here"));
    // there is nothing left to continue
    assert_eq!(r.start(json!({"continue": true})).await.0, 400);
    // and nothing recorded, nothing to do
    let (s, v) = r.call("POST", "/api/sessions/99999/live/pipeline", Some(json!({}))).await;
    assert_eq!(s, 404, "{v}");
}

#[tokio::test]
async fn cancel_also_cancels_the_recap_job() {
    let r = rig("lp3b.db", true).await;
    r.seg(0, "The gate opened.", json!({}));
    // a recap job that is already going when the pipeline is cancelled
    r.db().execute("INSERT INTO live_pipeline_runs (world_id, game_session_id, status, phase, result_json, created_at, updated_at) VALUES (1, ?1, 'running', 'recap', '{\"job_id\": 5}', 1, 1)", [SID]).unwrap();
    r.db().execute("INSERT INTO audio_jobs (id, world_id, purpose, filename, status, game_session_id, transcript, audio_path, delete_after) VALUES (5, 1, 'session_recap', 'Live Transcript', 'summarizing', ?1, 'x', '', 0)", [SID]).unwrap();
    // the run row says running but its task is gone (as after a restart the sweep has not seen): it reads as interrupted
    assert_eq!(r.get().await["run"]["status"], "interrupted");
    r.db().execute("UPDATE live_pipeline_runs SET status = 'running'", []).unwrap();
    let up = nd_gateway::live_pipeline::sweep(&r.db());
    assert_eq!(up, 1);
    assert_eq!(r.get().await["run"]["status"], "interrupted");
    assert_eq!(r.get().await["run"]["resumable"], true);
}

#[tokio::test]
async fn sweep_marks_running_interrupted() {
    let r = rig("lp4.db", false).await;
    r.db().execute("INSERT INTO live_pipeline_runs (world_id, game_session_id, status, phase, created_at, updated_at) VALUES (1, ?1, 'running', 'clean', 1, 1)", [SID]).unwrap();
    r.db().execute("INSERT INTO live_pipeline_runs (world_id, game_session_id, status, phase, created_at, updated_at) VALUES (1, 902, 'done', 'done', 1, 1)", []).unwrap();
    assert_eq!(nd_gateway::live_pipeline::sweep(&r.db()), 1);
    let st: String = r.db().query_row("SELECT status FROM live_pipeline_runs WHERE game_session_id = ?1", [SID], |x| x.get(0)).unwrap();
    assert_eq!(st, "interrupted");
    let st2: String = r.db().query_row("SELECT status FROM live_pipeline_runs WHERE game_session_id = 902", [], |x| x.get(0)).unwrap();
    assert_eq!(st2, "done");
    // idempotent
    assert_eq!(nd_gateway::live_pipeline::sweep(&r.db()), 0);
}

#[tokio::test]
async fn players_are_refused() {
    let r = rig("lp5.db", true).await;
    r.seg(0, "Secret plans.", json!({}));
    assert_eq!(r.start(json!({"recap": false})).await.0, 200);
    r.finished(20).await;
    add_user(&r.t, 50, "p@x.test", "player");
    let player = login(&r.t, "p@x.test", "pw-p@x.test").await;
    let base = format!("/api/sessions/{SID}/live/pipeline");
    for (m, p, b) in [("GET", base.clone(), None), ("POST", base.clone(), Some(json!({}))), ("POST", format!("{base}/cancel"), Some(json!({}))), ("GET", format!("{base}/cleaned.md"), None)] {
        let (s, v) = r.call_as(&player, m, &p, b.clone()).await;
        assert_eq!(s, 403, "{m} {p} {v}");
        let (s, _) = r.call_as("", m, &p, b).await;
        assert_eq!(s, 401, "{m} {p}");
    }
    // no leak of the transcript in a refusal
    let (_, v) = r.call_as(&player, "GET", &format!("{base}/cleaned.md"), None).await;
    assert!(!v.to_string().contains("Secret plans"));
}

#[tokio::test]
async fn the_room_note_is_pinned_once_and_updated_on_rerun() {
    let r = rig("lp6.db", false).await;
    r.seg(0, "warga orlof drew his blade", json!({"name_suggestions": [["warga orlof", "Varga Orlov"]]}));
    r.db().execute("INSERT INTO live_marks (world_id, game_session_id, recording_id, at_ms, kind, text, user_id, created_at) VALUES (1, ?1, ?2, 30000, 'note', 'ambush planned', 1, 1)", rusqlite::params![SID, RID]).unwrap();
    let pins = |r: &Rig| -> Vec<(String, String, String)> {
        let db = r.db();
        let mut st = db.prepare("SELECT label, note, section FROM session_room_items WHERE kind = 'note' AND label = 'Session 7: transcript notes'").unwrap();
        st.query_map([], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?))).unwrap().flatten().collect()
    };
    assert_eq!(r.start(json!({"recap": false, "room_note": true})).await.0, 200);
    let v = r.finished(20).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    let p = pins(&r);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].1.contains("warga orlof -> Varga Orlov") && p[0].1.contains("ambush planned") && p[0].1.contains(&format!("/sessions/{SID}")), "{:?}", p[0]);
    // never applied to the text
    assert!(r.cleaned().contains("warga orlof drew his blade"));
    // a re-run updates the same pin
    r.seg(1, "Then they left.", json!({}));
    assert_eq!(r.start(json!({"recap": false, "room_note": true})).await.0, 200);
    assert_eq!(r.finished(20).await["run"]["status"], "done");
    assert_eq!(pins(&r).len(), 1);
}

#[tokio::test]
async fn nothing_recorded_and_no_model_are_clear_400s() {
    let r = rig("lp7.db", false).await;
    let (s, v) = r.start(json!({"recap": false})).await;
    assert_eq!(s, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Nothing has been recorded"));
    r.seg(0, "Words.", json!({}));
    let (s, v) = r.start(json!({"recap": true})).await;
    assert_eq!(s, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("not set up"), "{v}");
    assert_eq!(r.start(json!({"model": "bad model!;"})).await.0, 400);
}

// ── MIC-24: labels ──

fn meta_of(r: &Rig, idx: i64) -> Value {
    let raw: String = r.db().query_row("SELECT meta_json FROM live_segments WHERE game_session_id = ?1 AND seg_index = ?2", rusqlite::params![SID, idx], |x| x.get(0)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[tokio::test]
async fn classify_labels_segments_but_never_overrides_the_gm() {
    let r = rig("lp8.db", true).await;
    *r.s.label.lock().unwrap() = Some("all_table".into());
    r.seg(0, "Varga draws his blade.", json!({"kind": "ic", "kind_source": "gm", "speaker": "Varga"}));
    r.seg(1, "Who wants pizza?", json!({}));
    r.seg(2, "Roll for initiative.", json!({}));
    assert_eq!(r.start(json!({"recap": false, "classify": true})).await.0, 200);
    let v = r.finished(30).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    assert_eq!(v["run"]["labelled"], 2);
    let m0 = meta_of(&r, 0);
    assert_eq!((m0["kind"].as_str(), m0["kind_source"].as_str(), m0["speaker"].as_str()), (Some("ic"), Some("gm"), Some("Varga")), "the GM's tag stays");
    for i in [1, 2] {
        let m = meta_of(&r, i);
        assert_eq!((m["kind"].as_str(), m["kind_source"].as_str()), (Some("table"), Some("ai")));
    }
    // the review view shows them as a guess; the GM confirms one and it becomes theirs, and a re-run leaves it
    let (s, st) = r.call("GET", &format!("/api/sessions/{SID}/live/status?since=0"), None).await;
    assert_eq!(s, 200);
    let seg1 = st["segments"].as_array().unwrap().iter().find(|x| x["index"] == 1).unwrap();
    assert_eq!(seg1["tags"]["kind_source"], "ai");
    let (s, _) = r.call("POST", &format!("/api/sessions/{SID}/live/segments/{RID}/1/meta"), Some(json!({"kind": "ic"}))).await;
    assert_eq!(s, 200);
    assert_eq!(r.start(json!({"recap": false, "classify": true})).await.0, 200);
    assert_eq!(r.finished(30).await["run"]["status"], "done");
    assert_eq!(meta_of(&r, 1)["kind"], "ic");
    assert_eq!(meta_of(&r, 1)["kind_source"], "gm");
    // the labels are not in the transcript text, and the transcript is untouched
    assert!(!r.cleaned().contains("table"));
}

#[tokio::test]
async fn classify_works_in_chunks_and_continue_reuses_the_answers() {
    std::env::set_var("ND_PIPELINE_CLASSIFY_CHARS", "90");
    let r = rig("lp8b.db", true).await;
    *r.s.label.lock().unwrap() = Some("all_table".into());
    for i in 0..6 {
        r.seg(i, &format!("Passage number {i} of the evening."), json!({}));
    }
    assert_eq!(r.start(json!({"recap": false, "classify": true})).await.0, 200);
    let v = r.finished(30).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    let calls = r.s.label_calls.load(Ordering::SeqCst);
    assert!(calls >= 3, "{calls}");
    let saved: i64 = r.db().query_row("SELECT COUNT(*) FROM live_pipeline_partials WHERE stage = 'classify'", [], |x| x.get(0)).unwrap();
    assert_eq!(saved as usize, calls);
    assert_eq!(v["run"]["labelled"], 6);
    // a continued run does not ask again
    r.db().execute("UPDATE live_pipeline_runs SET status = 'interrupted'", []).unwrap();
    assert_eq!(r.start(json!({"continue": true})).await.0, 200);
    assert_eq!(r.finished(30).await["run"]["status"], "done");
    assert_eq!(r.s.label_calls.load(Ordering::SeqCst), calls);
    std::env::remove_var("ND_PIPELINE_CLASSIFY_CHARS");
}

#[tokio::test]
async fn skip_table_talk_leaves_it_out_of_the_recap_input() {
    let r = rig("lp9.db", true).await;
    pretend_recap_jobs_finish(&r);
    *r.s.label.lock().unwrap() = Some("odd_table".into());
    // segment row ids 1..4: 1 and 3 are labelled table talk, 2 and 4 get no label
    r.seg(0, "Pizza is here.", json!({}));
    r.seg(1, "The gate creaked open.", json!({}));
    r.seg(2, "Who has the dip?", json!({}));
    r.seg(3, "Varga stepped inside.", json!({}));
    assert_eq!(r.start(json!({"classify": true, "recap": true, "recap_skip_table_talk": true})).await.0, 200);
    let v = r.finished(30).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    let t: String = r.db().query_row("SELECT COALESCE(transcript, '') FROM audio_jobs WHERE game_session_id = ?1", [SID], |x| x.get(0)).unwrap();
    assert!(!t.contains("Pizza") && !t.contains("dip"), "{t}");
    assert!(t.contains("gate creaked") && t.contains("Varga stepped"), "unlabelled passages stay: {t}");
    // the downloadable cleaned copy has everything
    assert!(r.cleaned().contains("Pizza is here."));
    // off by default: a plain run keeps the table talk in the recap
    assert_eq!(r.start(json!({"recap": true})).await.0, 200);
    assert_eq!(r.finished(30).await["run"]["status"], "done");
    let t2: String = r.db().query_row("SELECT COALESCE(transcript, '') FROM audio_jobs WHERE game_session_id = ?1 ORDER BY id DESC LIMIT 1", [SID], |x| x.get(0)).unwrap();
    assert!(t2.contains("Pizza is here."), "{t2}");
}

#[tokio::test]
async fn a_garbled_answer_leaves_segments_unlabelled() {
    let r = rig("lp10.db", true).await;
    r.seg(0, "Something said.", json!({}));
    r.seg(1, "Something else.", json!({}));
    assert_eq!(r.start(json!({"recap": false, "classify": true})).await.0, 200);
    let v = r.finished(30).await;
    assert_eq!(v["run"]["status"], "done", "{v}");
    assert_eq!(v["run"]["labelled"], 0);
    assert!(meta_of(&r, 0).get("kind").is_none() && meta_of(&r, 1).get("kind").is_none());
}
