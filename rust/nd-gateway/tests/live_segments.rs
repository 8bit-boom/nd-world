//! The live recording's segment store: segments are stored first and transcribed by a background worker, in order, surviving Studio being down.
mod common;
use axum::body::{to_bytes, Body};
use axum::response::Response;
use common::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const RID: &str = "0123456789abcdef0123456789abcdef";

/// A mock Studio: answers "seg <index from the file name>", counts calls, records the model and the other form fields, and can answer 503 a number of times or 409.
#[derive(Clone)]
struct Mock {
    url: String,
    calls: Arc<AtomicUsize>,
    fail_503: Arc<AtomicUsize>,
    mode_409: Arc<AtomicUsize>,
    models: Arc<Mutex<Vec<String>>>,
    /// when set, every answer carries this text instead of "seg N"
    text: Arc<Mutex<Option<String>>>,
}

fn field(body: &str, name: &str) -> Option<String> {
    let k = format!("name=\"{name}\"\r\n\r\n");
    let i = body.find(&k)? + k.len();
    Some(body[i..].split("\r\n").next()?.to_string())
}

async fn studio() -> Mock {
    let m = Mock { url: String::new(), calls: Arc::new(AtomicUsize::new(0)), fail_503: Arc::new(AtomicUsize::new(0)), mode_409: Arc::new(AtomicUsize::new(0)), models: Arc::new(Mutex::new(vec![])), text: Arc::new(Mutex::new(None)) };
    let m2 = m.clone();
    let router = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let m = m2.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 24).await.unwrap_or_default();
            let j = |s: u16, v: Value| Response::builder().status(s).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path == "/v1/models" {
                return j(200, json!({"data": [{"id": "m"}]}));
            }
            let body = String::from_utf8_lossy(&bytes).to_string();
            m.calls.fetch_add(1, Ordering::SeqCst);
            m.models.lock().unwrap().push(field(&body, "model").unwrap_or_default());
            if m.fail_503.load(Ordering::SeqCst) > 0 {
                m.fail_503.fetch_sub(1, Ordering::SeqCst);
                return j(503, json!({"error": {"message": "busy"}}));
            }
            if m.mode_409.load(Ordering::SeqCst) > 0 {
                return j(409, json!({"error": {"message": "STT model 'small' is not downloaded"}}));
            }
            let idx = body.split("filename=\"").nth(1).and_then(|s| s.split('"').next()).and_then(|f| f.split('.').next()).and_then(|n| n.trim_start_matches('0').parse::<i64>().ok().or(Some(0))).unwrap_or(-1);
            if body.contains("verbose_json") {
                return j(200, json!({"text": "seg timed", "segments": [{"start": 0.0, "end": 2.5, "text": " seg timed"}]}));
            }
            if let Some(t) = m.text.lock().unwrap().clone() {
                return j(200, json!({"text": t}));
            }
            j(200, json!({"text": format!("seg {idx}")}))
        }
    });
    Mock { url: mock_studio(router).await, ..m }
}

async fn rig(db: &str) -> (TestApp, Mock) {
    std::env::set_var("ND_LIVE_RETRY_BASE_MS", "10");
    let t = start(db).await;
    let m = studio().await;
    point_ai_at(&t, &m.url);
    let c = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    c.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (801, 1, 801, 'Mic')", []).unwrap();
    (t, m)
}

const SID: i64 = 801;

async fn upload(t: &TestApp, cookie: &str, sid: i64, idx: i64, keep: &str, stats: &str, data: Vec<u8>) -> (axum::http::StatusCode, Value) {
    upload_at(t, cookie, sid, idx, idx * 60_000, keep, stats, data).await
}

async fn upload_at(t: &TestApp, cookie: &str, sid: i64, idx: i64, started_ms: i64, keep: &str, stats: &str, data: Vec<u8>) -> (axum::http::StatusCode, Value) {
    let idx_s = idx.to_string();
    let started = started_ms.to_string();
    let fields = vec![("recording_id", RID), ("segment_index", idx_s.as_str()), ("started_at_ms", started.as_str()), ("duration_ms", "60000"), ("keep_audio", keep), ("stats", stats)];
    let (s, _, body) = send_multipart(&t.app, &format!("/api/sessions/{sid}/live/segments"), cookie, &fields, Some(("file", "recording.webm", "audio/webm", data))).await;
    (s, serde_json::from_str(&body).unwrap_or(json!({"raw": body})))
}

async fn status(t: &TestApp) -> Value {
    let (s, _, body) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live/status"), &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// Polls the status until nothing is waiting (at most `secs`)
async fn settle(t: &TestApp, secs: u64) -> Value {
    let start = std::time::Instant::now();
    loop {
        let v = status(t).await;
        if v["waiting"] == 0 || start.elapsed().as_secs() >= secs {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn row(t: &TestApp, idx: i64) -> (String, i64, String, String, String) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.query_row("SELECT status, attempts, text, error, audio_rel FROM live_segments WHERE game_session_id = ?1 AND seg_index = ?2", [SID, idx],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).unwrap()
}

fn bytes() -> Vec<u8> {
    vec![1, 2, 3, 4, 5, 6, 7, 8]
}

#[tokio::test]
async fn a_stored_segment_is_transcribed_after_the_upload_returns() {
    let (t, _m) = rig("ls1.db").await;
    let (s, v) = upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["stored"], true);
    assert_eq!(v["status"], "stored");
    let v = settle(&t, 5).await;
    assert_eq!(v["transcript"], "[0:00:00] seg 0", "{v}");
    assert_eq!(v["segments"][0]["status"], "done");
    assert_eq!(v["waiting"], 0);
    // the raw audio is listed for the download route
    assert!(t.dir.path().join(format!("uploads/live/{SID}/{RID}/000000.webm")).is_file());
}

#[tokio::test]
async fn segments_commit_in_index_order_even_when_uploaded_out_of_order() {
    let (t, _m) = rig("ls2.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 1, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 5).await;
    assert_eq!(v["segments"][0]["status"], "done");
    assert_eq!(v["transcript"], "", "segment 1 waits for segment 0: {v}");
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 5).await;
    assert_eq!(v["transcript"], "[0:00:00] seg 0\n\n[0:01:00] seg 1", "{v}");
}

#[tokio::test]
async fn a_duplicate_upload_is_harmless() {
    let (t, m) = rig("ls3.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    settle(&t, 5).await;
    let (s, v) = upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await;
    assert_eq!(s, 200);
    assert_eq!(v["duplicate"], true, "{v}");
    assert_eq!(v["status"], "done");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(m.calls.load(Ordering::SeqCst), 1, "Studio is called once");
    assert_eq!(status(&t).await["transcript"], "[0:00:00] seg 0");
}

#[tokio::test]
async fn studio_down_keeps_segments_stored_then_transcribes() {
    let (t, m) = rig("ls4.db").await;
    m.fail_503.store(2, Ordering::SeqCst);
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["segments"][0]["status"], "done", "{v}");
    let r = row(&t, 0);
    assert_eq!(r.0, "done");
    assert_eq!(r.1, 2, "two retries");
    assert_eq!(r.3, "", "the error is cleared once it works");
    assert_eq!(m.calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn a_bad_model_fails_the_segment_with_the_reason() {
    let (t, m) = rig("ls5.db").await;
    m.mode_409.store(1, Ordering::SeqCst);
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 5).await;
    assert_eq!(v["segments"][0]["status"], "failed", "{v}");
    assert!(v["segments"][0]["error"].as_str().unwrap().contains("not downloaded"), "{v}");
    assert_eq!(v["failed"], 1);
    // the model is fixed: retry on the server
    m.mode_409.store(0, Ordering::SeqCst);
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/segments/retry"), &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let v = settle(&t, 5).await;
    assert_eq!(v["segments"][0]["status"], "done", "{v}");
    assert_eq!(v["transcript"], "[0:00:00] seg 0");
    assert_eq!(v["failed"], 0);
}

#[tokio::test]
async fn keep_audio_off_deletes_the_file_after_transcription() {
    let (t, _m) = rig("ls6.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "", "{}", bytes()).await.0, 200);
    let file = t.dir.path().join(format!("uploads/live/{SID}/{RID}/000000.webm"));
    assert!(file.is_file() || row(&t, 0).0 != "stored", "the audio is on disk until it is transcribed");
    settle(&t, 5).await;
    let r = row(&t, 0);
    assert_eq!(r.0, "done");
    assert_eq!(r.4, "", "no audio path any more");
    assert!(!file.exists());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let list: String = db.query_row("SELECT COALESCE(live_audio_files_json, '') FROM game_sessions WHERE id = ?1", [SID], |r| r.get(0)).unwrap();
    assert!(!list.contains("000000"), "{list}");
}

#[tokio::test]
async fn a_player_is_refused_and_signed_out_gets_401_and_another_worlds_session_is_refused() {
    let (t, m) = rig("ls7.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).ok();
        db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (802, 2, 1, 'Elsewhere')", []).unwrap();
        db.execute("UPDATE worlds SET section_access_json = '{\"sessions\": {\"player\": \"read\"}}' WHERE id = 1", []).unwrap();
    }
    add_user(&t, 50, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    assert!(!player.is_empty());
    // a player: refused on every route, nothing stored, Studio never called
    let (s, v) = upload(&t, &player, SID, 0, "1", "{}", bytes()).await;
    assert!(s == 403 || s == 404, "{s} {v}");
    let (s, _, _) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live/status"), &player, None, &[]).await;
    assert!(s == 403 || s == 404, "{s}");
    let (s, _, _) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/segments/retry"), &player, Some(json!({})), &[]).await;
    assert!(s == 403 || s == 404, "{s}");
    // signed out
    let (s, _) = upload(&t, "", SID, 0, "1", "{}", bytes()).await;
    assert!(s == 401 || s == 403, "{s}");
    let (s, _, _) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live/status"), "", None, &[]).await;
    assert!(s == 401 || s == 403, "{s}");
    // a session that does not exist, and a session of another world
    let (s, _, _) = send(&t.app, "GET", "/api/sessions/99999/live/status", &t.gm, None, &[]).await;
    assert_eq!(s, 404);
    let (s, _, _) = send(&t.app, "GET", "/api/sessions/802/live/status", &player, None, &[]).await;
    assert!(s == 403 || s == 404, "{s}");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM live_segments", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    assert_eq!(m.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn restart_sweep_requeues_transcribing_rows() {
    let (t, _m) = rig("ls8.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    assert!(nd_gateway::startup::ensure_live_segments(&db));
    db.execute("INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, status) VALUES (1, ?1, ?2, 0, 'transcribing')", rusqlite::params![SID, RID]).unwrap();
    assert_eq!(nd_gateway::live_segments::sweep(&db), 1);
    let st: String = db.query_row("SELECT status FROM live_segments WHERE seg_index = 0", [], |r| r.get(0)).unwrap();
    assert_eq!(st, "stored");
    // the schema step is idempotent
    assert!(nd_gateway::startup::ensure_live_segments(&db));
}

#[tokio::test]
async fn clearing_the_transcript_drops_the_stored_texts() {
    let (t, _m) = rig("ls9.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    settle(&t, 5).await;
    let (s, _, b) = send_form(&t.app, &format!("/api/sessions/{SID}/live-transcript/clear"), &t.gm, "").await;
    assert!(s == 200 || s == 303, "{s} {b}");
    let v = status(&t).await;
    assert_eq!(v["transcript"], "");
    assert_eq!(v["segments"].as_array().unwrap().len(), 0, "{v}");
}

/// A 16-bit mono 16 kHz WAV of `secs` seconds: silence, or a sine of the given amplitude
fn wav(secs: usize, amp: f64) -> Vec<u8> {
    let n = 16000 * secs;
    let mut b = Vec::with_capacity(44 + 2 * n);
    b.extend(b"RIFF");
    b.extend(((36 + 2 * n) as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(16000u32.to_le_bytes());
    b.extend(32000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(((2 * n) as u32).to_le_bytes());
    for i in 0..n {
        let v = (amp * (2.0 * std::f64::consts::PI * 440.0 * i as f64 / 16000.0).sin() * 32767.0) as i16;
        b.extend(v.to_le_bytes());
    }
    b
}

fn meta(t: &TestApp, idx: i64) -> Value {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let m: String = db.query_row("SELECT meta_json FROM live_segments WHERE game_session_id = ?1 AND seg_index = ?2", [SID, idx], |r| r.get(0)).unwrap();
    serde_json::from_str(&m).unwrap()
}

#[tokio::test]
async fn a_silent_segment_is_not_sent_to_studio() {
    let (t, m) = rig("ls10.db").await;
    let (s, v) = upload(&t, &t.gm, SID, 0, "1", r#"{"silent": true, "speech_ratio": 0, "peak_db": -90}"#, wav(2, 0.0)).await;
    assert_eq!(s, 200, "{v}");
    let v = settle(&t, 10).await;
    assert_eq!(v["segments"][0]["status"], "silent", "{v}");
    assert_eq!(m.calls.load(Ordering::SeqCst), 0, "the GPU is spared");
    assert_eq!(v["transcript"], "");
    assert_eq!(meta(&t, 0)["flags"], json!(["mostly_silence"]));
    // a later segment still commits behind it
    assert_eq!(upload(&t, &t.gm, SID, 1, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["transcript"], "[0:01:00] seg 1", "{v}");
}

#[tokio::test]
async fn a_client_claim_of_silence_is_checked() {
    let (t, m) = rig("ls11.db").await;
    let (s, v) = upload(&t, &t.gm, SID, 0, "1", r#"{"silent": true}"#, wav(2, 0.5)).await;
    assert_eq!(s, 200, "{v}");
    let v = settle(&t, 10).await;
    assert_eq!(v["segments"][0]["status"], "done", "{v}");
    assert_eq!(m.calls.load(Ordering::SeqCst), 1, "a loud tone is transcribed whatever the browser said");
    // a claim on a file ffmpeg cannot read is not trusted either
    assert_eq!(upload(&t, &t.gm, SID, 1, "1", r#"{"silent": true}"#, bytes()).await.0, 200);
    settle(&t, 10).await;
    assert_eq!(m.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_hallucination_on_quiet_audio_is_removed_but_kept_in_meta() {
    let (t, m) = rig("ls12.db").await;
    *m.text.lock().unwrap() = Some("Редактор субтитров А.Семкин Корректор А.Егорова".into());
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", r#"{"speech_ratio": 0.04, "peak_db": -40, "silent": false}"#, bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["segments"][0]["status"], "done");
    assert_eq!(v["segments"][0]["text"], "", "{v}");
    let md = meta(&t, 0);
    assert_eq!(md["raw_text"], "Редактор субтитров А.Семкин Корректор А.Егорова");
    let flags: Vec<&str> = md["flags"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
    assert!(flags.contains(&"hallucination_removed"), "{flags:?}");
    // the same phrase on a segment with real speech is kept and flagged
    *m.text.lock().unwrap() = Some("Thanks for watching!".into());
    assert_eq!(upload(&t, &t.gm, SID, 1, "1", r#"{"speech_ratio": 0.7}"#, bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["transcript"], "[0:01:00] Thanks for watching!", "{v}");
    assert_eq!(meta(&t, 1)["flags"], json!(["hallucination_suspect"]));
}

#[tokio::test]
async fn timed_pieces_are_kept_in_meta_when_studio_supports_them() {
    let (t, _m) = rig("ls13.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        let caps = json!({"model": "small", "accepted": {"language": true, "prompt": false, "temperature": true}, "verbose": true, "probed_at": 1}).to_string();
        db.execute("INSERT INTO nd_prefs (key, value) VALUES ('stt_caps:small', ?1)", [caps]).unwrap();
    }
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["transcript"], "[0:00:00] seg timed", "{v}");
    assert_eq!(meta(&t, 0)["words"], json!([[0.0, 2.5, "seg timed"]]));
}

#[tokio::test]
async fn name_suggestions_are_stored_per_segment_and_the_text_is_untouched() {
    let (t, m) = rig("ls14.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("INSERT INTO entities (id, world_id, kind, name, visible_to_players, created_at, updated_at) VALUES (901, 1, 'character', 'Varga Orlov', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
        db.execute("INSERT INTO campaigns (id, world_id, name, layout, created_at) VALUES (31, 1, 'Main campaign', 'board', 0)", []).unwrap();
        db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (1, 31, 'entity', '901', 'Cast', '', '', 1, 0)", []).unwrap();
    }
    *m.text.lock().unwrap() = Some("warga orlof drew his blade".into());
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["transcript"], "[0:00:00] warga orlof drew his blade", "the text is never edited: {v}");
    assert_eq!(meta(&t, 0)["name_suggestions"], json!([["warga orlof", "Varga Orlov"]]));
}

#[tokio::test]
async fn the_transcript_has_timestamps_and_gap_markers() {
    let (t, _m) = rig("ls15.db").await;
    assert_eq!(upload_at(&t, &t.gm, SID, 0, 0, "1", "{}", bytes()).await.0, 200);
    assert_eq!(upload_at(&t, &t.gm, SID, 1, 65_000, "1", r#"{"gap_before_ms": 15000, "gap_kinds": ["mic-lost"]}"#, bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    let tr = v["transcript"].as_str().unwrap();
    assert_eq!(tr, "[0:00:00] seg 0\n\n[\u{2014} 0:15 not recorded (mic-lost) \u{2014}]\n\n[0:01:05] seg 1", "{tr}");
    // short gaps are not marked
    assert_eq!(upload_at(&t, &t.gm, SID, 2, 130_000, "1", r#"{"gap_before_ms": 3000, "gap_kinds": ["paused"]}"#, bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert!(v["transcript"].as_str().unwrap().ends_with("\n\n[0:02:10] seg 2"), "{v}");
    assert_eq!(v["transcript"].as_str().unwrap().matches("not recorded").count(), 1);
    // the plain text is what the download and the recap read
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let stored: String = db.query_row("SELECT live_transcript FROM game_sessions WHERE id = ?1", [SID], |r| r.get(0)).unwrap();
    assert_eq!(stored, v["transcript"].as_str().unwrap());
}

#[tokio::test]
async fn legacy_text_is_kept_before_structured_segments() {
    let (t, _m) = rig("ls16.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE game_sessions SET live_transcript = 'old words' WHERE id = ?1", [SID]).unwrap();
    }
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    assert_eq!(v["transcript"], "old words\n\n[0:00:00] seg 0", "{v}");
    assert_eq!(v["legacy"], "old words");
    // clearing removes everything, the legacy part too
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live-transcript/clear"), &t.gm, Some(json!({})), &[]).await;
    assert!(s == 200, "{s} {b}");
    assert_eq!(status(&t).await["transcript"], "");
}

#[tokio::test]
async fn flags_are_reported() {
    let (t, _m) = rig("ls17.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", r#"{"quality": "narrowband", "peak_db": -40, "speech_ratio": 0.5}"#, bytes()).await.0, 200);
    let v = settle(&t, 10).await;
    let flags = v["segments"][0]["flags"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect::<Vec<_>>();
    assert!(flags.contains(&"narrowband") && flags.contains(&"quiet"), "{v}");
    assert_eq!(v["segments"][0]["stats"]["quality"], "narrowband");
}

#[tokio::test]
async fn an_edited_text_is_what_the_transcript_shows() {
    let (t, _m) = rig("ls18.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE live_segments SET meta_json = '{\"text_edited\": \"Varga draws\"}' WHERE seg_index = 0", []).unwrap();
        assert!(nd_gateway::live_segments::commit_ready_pub(&db, SID));
    }
    assert_eq!(status(&t).await["transcript"], "[0:00:00] Varga draws");
}

// ── MIC-19: storage ──

fn live_dir(t: &TestApp, sid: i64) -> std::path::PathBuf {
    t.dir.path().join(format!("uploads/live/{sid}"))
}

#[tokio::test]
async fn deleting_audio_keeps_the_transcript() {
    let (t, _m) = rig("ls20.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    let before = status(&t).await["transcript"].clone();
    assert!(live_dir(&t, SID).exists());
    let (s, _, b) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live-audio"), &t.gm, None, &[]).await;
    assert_eq!(s, 200);
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["count"], 1);
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live-audio/delete"), &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["deleted_bytes"], 8);
    assert!(!live_dir(&t, SID).exists(), "the files are gone");
    let (_, _, b) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live-audio"), &t.gm, None, &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["count"], 0);
    assert_eq!(status(&t).await["transcript"], before, "every text stays");
    assert_eq!(row(&t, 0).4, "", "no audio path any more");
    // nothing left to re-transcribe
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/retranscribe"), &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["queued"], 0);
}

#[tokio::test]
async fn delete_is_refused_while_transcribing() {
    let (t, _m) = rig("ls21.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        assert!(nd_gateway::startup::ensure_live_segments(&db));
        // a stored segment the worker is not asked to take (no kick: it was never uploaded through the route)
        db.execute("INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, status, audio_rel) VALUES (1, ?1, ?2, 0, 'stored', 'live/801/x/000000.webm')", rusqlite::params![SID, RID]).unwrap();
    }
    std::fs::create_dir_all(live_dir(&t, SID)).unwrap();
    std::fs::write(live_dir(&t, SID).join("a.webm"), b"audio").unwrap();
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live-audio/delete"), &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 409, "{b}");
    assert!(b.contains("Still transcribing"), "{b}");
    assert!(live_dir(&t, SID).join("a.webm").exists(), "nothing was deleted");
}

#[tokio::test]
async fn retranscribe_uses_the_chosen_model() {
    let (t, m) = rig("ls22.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    assert_eq!(upload(&t, &t.gm, SID, 1, "1", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    assert_eq!(status(&t).await["transcript"], "[0:00:00] seg 0\n\n[0:01:00] seg 1");
    *m.text.lock().unwrap() = Some("better words".into());
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/retranscribe"), &t.gm, Some(json!({"model": "large-v3"})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["queued"], 2, "{b}");
    assert_eq!(v["audio_seconds"], 120);
    let v = settle(&t, 10).await;
    assert_eq!(v["transcript"], "[0:00:00] better words\n\n[0:01:00] better words", "{v}");
    let models = m.models.lock().unwrap().clone();
    assert_eq!(&models[models.len() - 2..], ["large-v3", "large-v3"], "{models:?}");
    let md = meta(&t, 0);
    assert_eq!(md["prev_text"], "seg 0", "the old text is kept per segment");
    // a bad model name is refused; "" means the configured model
    let (s, _, _) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/retranscribe"), &t.gm, Some(json!({"model": "a b;rm"})), &[]).await;
    assert_eq!(s, 400);
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/retranscribe"), &t.gm, Some(json!({"recording_id": RID})), &[]).await;
    assert_eq!(s, 200, "{b}");
    settle(&t, 10).await;
    assert_eq!(m.models.lock().unwrap().last().unwrap(), "small");
}

#[tokio::test]
async fn storage_totals_are_per_world_and_gm_only() {
    let (t, _m) = rig("ls23.db").await;
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", vec![9u8; 100]).await.0, 200);
    settle(&t, 10).await;
    {
        // a session of another world with audio on disk
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).ok();
        db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (802, 2, 1, 'Elsewhere')", []).unwrap();
    }
    std::fs::create_dir_all(live_dir(&t, 802)).unwrap();
    std::fs::write(live_dir(&t, 802).join("x.webm"), vec![1u8; 5000]).unwrap();
    let (s, _, b) = send(&t.app, "GET", "/api/stt/storage", &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["total_bytes"], 100, "only the active world's sessions: {b}");
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(v["sessions"][0]["id"], SID);
    assert_eq!(v["sessions"][0]["bytes"], 100);
    assert_eq!(v["sessions"][0]["segments"], 1);
    assert!(v["free_bytes"].as_u64().unwrap() > 0);
    assert!(v["reserve_bytes"].as_u64().is_some());
    // GM only
    add_user(&t, 70, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    let (s, _, _) = send(&t.app, "GET", "/api/stt/storage", &player, None, &[]).await;
    assert_eq!(s, 403);
    let (s, _, _) = send(&t.app, "GET", "/api/stt/storage", "", None, &[]).await;
    assert!(s == 401 || s == 403);
    // and the delete / re-transcribe routes refuse a player and a signed-out caller
    for path in [format!("/api/sessions/{SID}/live-audio/delete"), format!("/api/sessions/{SID}/live/retranscribe")] {
        let (s, _, _) = send(&t.app, "POST", &path, &player, Some(json!({})), &[]).await;
        assert!(s == 403 || s == 404, "player {path}: {s}");
        let (s, _, _) = send(&t.app, "POST", &path, "", Some(json!({})), &[]).await;
        assert!(s == 401 || s == 403, "signed out {path}: {s}");
    }
    assert!(live_dir(&t, SID).exists(), "a refused delete removes nothing");
    // a member of this world cannot touch the other world's session (the GM is the one global role, as everywhere else)
    let (s, _, _) = send(&t.app, "POST", "/api/sessions/802/live-audio/delete", &player, Some(json!({})), &[]).await;
    assert!(s == 403 || s == 404, "{s}");
    assert!(live_dir(&t, 802).exists());
}

// ── MIC-20: bookmarks and notes ──

async fn mark(t: &TestApp, cookie: &str, body: Value) -> (u16, Value) {
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/marks"), cookie, Some(body), &[]).await;
    (s.as_u16(), serde_json::from_str(&b).unwrap_or(json!({"raw": b})))
}

#[tokio::test]
async fn marks_appear_in_the_transcript_at_their_time() {
    let (t, _m) = rig("ls20.db").await;
    assert_eq!(upload_at(&t, &t.gm, SID, 0, 0, "1", "{}", bytes()).await.0, 200);
    assert_eq!(upload_at(&t, &t.gm, SID, 1, 60_000, "1", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    let (s, v) = mark(&t, &t.gm, json!({"recording_id": RID, "at_ms": 30_000, "kind": "note", "text": "  ambush   planned "})).await;
    assert_eq!(s, 200, "{v}");
    let id = v["id"].as_i64().unwrap();
    let (s, _) = mark(&t, &t.gm, json!({"recording_id": RID, "at_ms": 90_000, "kind": "bookmark"})).await;
    assert_eq!(s, 200);
    let v = status(&t).await;
    assert_eq!(v["transcript"], "[0:00:00] seg 0\n\n[\u{2605} 0:00:30] ambush planned\n\n[0:01:00] seg 1\n\n[\u{2605} 0:01:30] bookmark", "{v}");
    assert_eq!(v["marks"].as_array().unwrap().len(), 2);
    // the stored plain text is what the download and the recap read
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let stored: String = db.query_row("SELECT live_transcript FROM game_sessions WHERE id = ?1", [SID], |r| r.get(0)).unwrap();
    assert!(stored.contains("ambush planned"));
    // bad input
    assert_eq!(mark(&t, &t.gm, json!({"kind": "note", "text": ""})).await.0, 400);
    assert_eq!(mark(&t, &t.gm, json!({"kind": "shout", "text": "x"})).await.0, 400);
    assert_eq!(mark(&t, &t.gm, json!({"kind": "note", "text": "x".repeat(501)})).await.0, 400);
    assert_eq!(mark(&t, &t.gm, json!({"recording_id": "nope", "kind": "note", "text": "x"})).await.0, 400);
    // delete
    let (s, _, _) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/marks/{id}/delete"), &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 200);
    assert!(!status(&t).await["transcript"].as_str().unwrap().contains("ambush"));
    let (s, _, _) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/marks/{id}/delete"), &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn marks_are_editor_only() {
    let (t, _m) = rig("ls21.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE worlds SET section_access_json = '{\"sessions\": {\"player\": \"read\"}}' WHERE id = 1", []).unwrap();
    }
    add_user(&t, 50, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    assert_eq!(mark(&t, &t.gm, json!({"kind": "note", "text": "secret plan", "at_ms": 5})).await.0, 200);
    let (s, _) = mark(&t, &player, json!({"kind": "note", "text": "x"})).await;
    assert!(s == 403 || s == 404, "{s}");
    let (s, _, _) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/marks/1/delete"), &player, Some(json!({})), &[]).await;
    assert!(s == 403 || s == 404, "{s}");
    let (s, _) = mark(&t, "", json!({"kind": "note", "text": "x"})).await;
    assert!(s == 401 || s == 403, "{s}");
    let (s, _, b) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live/status"), &player, None, &[]).await;
    assert!(s == 403 || s == 404, "{s} {b}");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM live_marks", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

// ── MIC-22: segment review ──

async fn meta_post(t: &TestApp, cookie: &str, idx: i64, body: Value) -> (u16, Value) {
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live/segments/{RID}/{idx}/meta"), cookie, Some(body), &[]).await;
    (s.as_u16(), serde_json::from_str(&b).unwrap_or(json!({"raw": b})))
}

#[tokio::test]
async fn segment_audio_is_served_with_range_to_editors_only() {
    let (t, _m) = rig("ls22.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE worlds SET section_access_json = '{\"sessions\": {\"player\": \"read\"}}' WHERE id = 1", []).unwrap();
    }
    assert_eq!(upload(&t, &t.gm, SID, 0, "1", "{}", bytes()).await.0, 200);
    assert_eq!(upload(&t, &t.gm, SID, 1, "0", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    let url = format!("/api/sessions/{SID}/live/segments/{RID}/0/audio");
    let (s, h, body) = send(&t.app, "GET", &url, &t.gm, None, &[("range", "bytes=2-5")]).await;
    assert_eq!(s, 206, "{body}");
    assert_eq!(h.get("content-range").unwrap(), "bytes 2-5/8");
    assert_eq!(h.get("content-type").unwrap(), "audio/webm");
    let (s, _, _) = send(&t.app, "GET", &url, &t.gm, None, &[]).await;
    assert_eq!(s, 200);
    // a segment whose audio was not kept has none to play
    let (s, _, _) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live/segments/{RID}/1/audio"), &t.gm, None, &[]).await;
    assert_eq!(s, 404);
    let (s, _, _) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live/segments/{RID}/9/audio"), &t.gm, None, &[]).await;
    assert_eq!(s, 404);
    // the status says which segments have audio
    let v = status(&t).await;
    assert_eq!(v["segments"][0]["audio"], true);
    assert_eq!(v["segments"][1]["audio"], false);
    // a player of the same world and a signed-out visitor never get the audio
    add_user(&t, 50, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    let (s, _, _) = send(&t.app, "GET", &url, &player, None, &[]).await;
    assert!(s == 403 || s == 404, "{s}");
    let (s, _, _) = send(&t.app, "GET", &url, "", None, &[]).await;
    assert!(s == 401 || s == 403, "{s}");
    // and cannot tag or edit either
    let (s, _) = meta_post(&t, &player, 0, json!({"speaker": "Evil"})).await;
    assert!(s == 403 || s == 404, "{s}");
    let (s, _) = meta_post(&t, "", 0, json!({"speaker": "Evil"})).await;
    assert!(s == 401 || s == 403, "{s}");
    assert!(status(&t).await["segments"][0]["tags"].get("speaker").is_none());
}

#[tokio::test]
async fn meta_sets_speaker_and_kind_and_rerenders() {
    let (t, _m) = rig("ls23.db").await;
    assert_eq!(upload_at(&t, &t.gm, SID, 0, 0, "1", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    let (s, v) = meta_post(&t, &t.gm, 0, json!({"speaker": " *Varga*  ", "kind": "ic"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["transcript"], "[0:00:00] **Varga:** seg 0");
    assert_eq!(v["tags"]["kind"], "ic");
    assert_eq!(v["tags"]["kind_source"], "gm");
    let seg = &status(&t).await["segments"][0];
    assert_eq!(seg["tags"]["speaker"], "Varga");
    // a speaker can be removed and the kind cleared
    let (s, v) = meta_post(&t, &t.gm, 0, json!({"speaker": "", "kind": ""})).await;
    assert_eq!(s, 200);
    assert_eq!(v["transcript"], "[0:00:00] seg 0");
    assert!(v["tags"].get("kind").is_none() && v["tags"].get("kind_source").is_none());
    // bad input and missing segments
    assert_eq!(meta_post(&t, &t.gm, 0, json!({"kind": "loud"})).await.0, 400);
    assert_eq!(meta_post(&t, &t.gm, 0, json!({"speaker": "x".repeat(61)})).await.0, 400);
    assert_eq!(meta_post(&t, &t.gm, 7, json!({"speaker": "A"})).await.0, 404);
}

#[tokio::test]
async fn edited_text_is_used_and_the_original_kept() {
    let (t, _m) = rig("ls24.db").await;
    assert_eq!(upload_at(&t, &t.gm, SID, 0, 0, "1", "{}", bytes()).await.0, 200);
    settle(&t, 10).await;
    let (s, v) = meta_post(&t, &t.gm, 0, json!({"text": "  Varga draws his blade  "})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["transcript"], "[0:00:00] Varga draws his blade");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let text: String = db.query_row("SELECT text FROM live_segments WHERE seg_index = 0", [], |r| r.get(0)).unwrap();
    assert_eq!(text, "seg 0", "the original stays");
    assert_eq!(status(&t).await["segments"][0]["tags"]["text_edited"], "Varga draws his blade");
    // sending the original text again removes the fix
    let (s, v) = meta_post(&t, &t.gm, 0, json!({"text": "seg 0"})).await;
    assert_eq!(s, 200);
    assert_eq!(v["transcript"], "[0:00:00] seg 0");
    assert_eq!(meta_post(&t, &t.gm, 0, json!({"text": "y".repeat(20001)})).await.0, 400);
}
