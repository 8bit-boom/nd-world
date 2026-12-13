//! The live recorder's server side: one transcription per (recording, segment), raw audio saved on request, Studio errors mapped, players refused.
mod common;
use axum::body::{to_bytes, Body};
use axum::response::Response;
use common::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const RID: &str = "0123456789abcdef0123456789abcdef";

/// A mock Studio: counts transcription calls; `mode` 0 = ok ("chunk n"), 503 = unavailable, 409 = model not downloaded.
async fn studio(mode: u16) -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c2 = calls.clone();
    let router = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let c = c2.clone();
        async move {
            let path = req.uri().path().to_string();
            let _ = to_bytes(req.into_body(), 1 << 22).await;
            let j = |s: u16, v: serde_json::Value| Response::builder().status(s).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path == "/v1/models" {
                return j(200, serde_json::json!({"data": [{"id": "m"}]}));
            }
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            match mode {
                503 => j(503, serde_json::json!({"error": {"message": "busy"}})),
                409 => j(409, serde_json::json!({"error": {"message": "STT model 'small' is not downloaded"}})),
                _ => j(200, serde_json::json!({"text": format!("chunk {n}")})),
            }
        }
    });
    (mock_studio(router).await, calls)
}

fn add_session(t: &TestApp, sid: i64) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (?1, 1, ?1, 'Mic')", [sid]).unwrap();
}

fn transcript(t: &TestApp, sid: i64) -> String {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.query_row("SELECT COALESCE(live_transcript, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).unwrap()
}

async fn append(t: &TestApp, cookie: &str, sid: i64, idx: i64, save: bool, filename: &str) -> (axum::http::StatusCode, String) {
    let idx = idx.to_string();
    let mut fields = vec![("recording_id", RID), ("segment_index", idx.as_str())];
    if save { fields.push(("save_audio", "1")); }
    let (s, _, body) = send_multipart(&t.app, &format!("/api/sessions/{sid}/live-transcript/append"), cookie, &fields, Some(("file", filename, "audio/webm", vec![1u8, 2, 3, 4, 5, 6, 7, 8]))).await;
    (s, body)
}

#[tokio::test]
async fn append_transcribes_once_per_segment_and_a_retry_adds_nothing() {
    const SID: i64 = 701;
    let t = start("live1.db").await;
    add_session(&t, SID);
    let (url, calls) = studio(0).await;
    point_ai_at(&t, &url);
    let (s1, b1) = append(&t, &t.gm, SID, 0, false, "recording.webm").await;
    assert_eq!(s1, 200, "{b1}");
    let (s2, b2) = append(&t, &t.gm, SID, 0, false, "recording.webm").await;
    assert_eq!(s2, 200, "{b2}");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the retry must not call Studio again");
    assert_eq!(transcript(&t, SID), "chunk 1");
}

#[tokio::test]
async fn append_keeps_order_of_text_and_saves_raw_audio_when_asked() {
    const SID: i64 = 702;
    let t = start("live2.db").await;
    add_session(&t, SID);
    let (url, _calls) = studio(0).await;
    point_ai_at(&t, &url);
    for i in 0..2 {
        let (s, b) = append(&t, &t.gm, SID, i, true, "recording.webm").await;
        assert_eq!(s, 200, "{b}");
    }
    assert_eq!(transcript(&t, SID), "chunk 1 chunk 2");
    assert!(t.dir.path().join(format!("uploads/live/{SID}/{RID}/000000.webm")).is_file());
    assert!(t.dir.path().join(format!("uploads/live/{SID}/{RID}/000001.webm")).is_file());
    let (s, _, body) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live-audio"), &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["count"], 2, "{body}");
}

#[tokio::test]
async fn append_accepts_m4a() {
    const SID: i64 = 703;
    let t = start("live3.db").await;
    add_session(&t, SID);
    let (url, _c) = studio(0).await;
    point_ai_at(&t, &url);
    let (s, b) = append(&t, &t.gm, SID, 0, true, "recording.m4a").await;
    assert_eq!(s, 200, "{b}");
    assert!(t.dir.path().join(format!("uploads/live/{SID}/{RID}/000000.m4a")).is_file());
}

#[tokio::test]
async fn append_maps_studio_errors() {
    const SID: i64 = 704;
    let t = start("live4.db").await;
    add_session(&t, SID);
    let (url, _c) = studio(503).await;
    point_ai_at(&t, &url);
    let (s, b) = append(&t, &t.gm, SID, 0, false, "recording.webm").await;
    assert_eq!(s, 503, "{b}");
    let (url, _c) = studio(409).await;
    point_ai_at(&t, &url);
    let (s, b) = append(&t, &t.gm, SID, 1, false, "recording.webm").await;
    assert_eq!(s, 400, "{b}");
    assert!(b.contains("not downloaded"), "{b}");
}

#[tokio::test]
async fn a_player_cannot_append() {
    const SID: i64 = 705;
    let t = start("live5.db").await;
    add_session(&t, SID);
    let (url, calls) = studio(0).await;
    point_ai_at(&t, &url);
    add_user(&t, 50, "p@x.test", "player");
    let cookie = login(&t, "p@x.test", "pw-p@x.test").await;
    assert!(!cookie.is_empty());
    let (s, b) = append(&t, &cookie, SID, 0, true, "recording.webm").await;
    assert_ne!(s, 200, "{b}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(transcript(&t, SID), "");
}

#[tokio::test]
async fn clear_empties_text_and_keys() {
    const SID: i64 = 706;
    let t = start("live6.db").await;
    add_session(&t, SID);
    let (url, calls) = studio(0).await;
    point_ai_at(&t, &url);
    let (s, b) = append(&t, &t.gm, SID, 0, false, "recording.webm").await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(transcript(&t, SID), "chunk 1");
    let (s, _, b) = send(&t.app, "POST", &format!("/api/sessions/{SID}/live-transcript/clear"), &t.gm, Some(serde_json::json!({})), &[]).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(transcript(&t, SID), "");
    let (s, b) = append(&t, &t.gm, SID, 0, false, "recording.webm").await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(calls.load(Ordering::SeqCst), 2, "the same segment can be appended again after a clear");
    assert_eq!(transcript(&t, SID), "chunk 2");
}

#[tokio::test]
async fn raw_audio_is_for_session_editors_only() {
    const SID: i64 = 707;
    let t = start("live7.db").await;
    add_session(&t, SID);
    let (url, _c) = studio(0).await;
    point_ai_at(&t, &url);
    let (s, b) = append(&t, &t.gm, SID, 0, true, "recording.webm").await;
    assert_eq!(s, 200, "{b}");
    add_user(&t, 50, "p@x.test", "player");
    add_user(&t, 51, "a@x.test", "assistant");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    let assistant = login(&t, "a@x.test", "pw-a@x.test").await;
    let set_access = |json: &str| {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE worlds SET section_access_json = ?1", [json]).unwrap();
    };
    let list = format!("/api/sessions/{SID}/live-audio");
    let download = format!("/api/sessions/{SID}/live-audio/download");
    // players may VIEW sessions in this world, assistants only view them: neither may hear the table (a player is stopped by the global gate, 403;
    // an assistant with view access used to get through to the audio)
    set_access(r#"{"sessions": {"player": "read", "assistant": "read"}}"#);
    let (s, _, _) = send(&t.app, "GET", &format!("/sessions/{SID}"), &player, None, &[]).await;
    assert_eq!(s, 200, "the player has view access to sessions");
    for path in [&list, &download] {
        let (s, _, b) = send(&t.app, "GET", path, &player, None, &[]).await;
        assert!(s == 403 || s == 404, "player {path}: {s} {b}");
        let (s, _, b) = send(&t.app, "GET", path, &assistant, None, &[]).await;
        assert_eq!(s, 404, "a view-only assistant gets the answer a missing session gets: {path}: {b}");
    }
    let (s, _, _) = send(&t.app, "GET", "/api/sessions/99999/live-audio/download", &assistant, None, &[]).await;
    assert_eq!(s, 404, "same answer as the unknown session");
    // the GM, and an assistant who may edit sessions, hear it
    for cookie in [&t.gm] {
        let (s, _, b) = send(&t.app, "GET", &list, cookie, None, &[]).await;
        assert_eq!(s, 200, "{b}");
        let (s, _, b) = send(&t.app, "GET", &download, cookie, None, &[]).await;
        assert_eq!(s, 200, "{b}");
    }
    set_access(r#"{"sessions": {"player": "read", "assistant": "edit"}}"#);
    let (s, _, b) = send(&t.app, "GET", &list, &assistant, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let (s, _, b) = send(&t.app, "GET", &download, &assistant, None, &[]).await;
    assert_eq!(s, 200, "{b}");
}

#[tokio::test]
async fn the_download_answers_a_range() {
    const SID: i64 = 708;
    let t = start("live8.db").await;
    add_session(&t, SID);
    let (url, _c) = studio(0).await;
    point_ai_at(&t, &url);
    let (s, b) = append(&t, &t.gm, SID, 0, true, "recording.webm").await;
    assert_eq!(s, 200, "{b}");
    let (s, h, b) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live-audio/download"), &t.gm, None, &[("range", "bytes=0-3")]).await;
    assert_eq!(s, 206, "{b}");
    assert_eq!(b.len(), 4);
    let cr = h.get("content-range").and_then(|v| v.to_str().ok()).unwrap_or("");
    assert!(cr.starts_with("bytes 0-3/"), "{cr}");
}

#[tokio::test]
async fn the_check_reports_a_missing_model() {
    const SID: i64 = 709;
    let t = start("live9.db").await;
    add_session(&t, SID);
    let path = format!("/api/sessions/{SID}/live-transcript/check");
    let (url, calls) = studio(409).await;
    point_ai_at(&t, &url);
    let (s, _, b) = send(&t.app, "GET", &path, &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["ok"], false, "{b}");
    assert!(v["message"].as_str().unwrap().contains("not downloaded"), "{b}");
    assert_eq!(v["model"], "small");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // a working Studio
    let (url, _c) = studio(0).await;
    point_ai_at(&t, &url);
    let (s, _, b) = send(&t.app, "GET", &path, &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["ok"], true, "{b}");
    // nobody else may probe it, and an unknown session is a 404
    add_user(&t, 50, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    let (s, _, _) = send(&t.app, "GET", &path, &player, None, &[]).await;
    assert!(s == 403 || s == 404, "a player never reaches the probe: {s}");
    let (s, _, _) = send(&t.app, "GET", &path, "", None, &[]).await;
    assert_eq!(s, 401);
    let (s, _, _) = send(&t.app, "GET", "/api/sessions/99999/live-transcript/check", &t.gm, None, &[]).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn the_check_without_a_key_says_so() {
    const SID: i64 = 710;
    let t = start("live10.db").await;
    add_session(&t, SID);
    std::env::remove_var("UNSLOTH_API_KEY");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let _ = db.execute("UPDATE app_settings SET llm_api_key = ''", []);
    drop(db);
    let (s, _, b) = send(&t.app, "GET", &format!("/api/sessions/{SID}/live-transcript/check"), &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["ok"], false);
    assert!(v["message"].as_str().unwrap().contains("Studio API key"), "{b}");
}
