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
