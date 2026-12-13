//! The free-space guard (ND_MIN_FREE_MB) on every write of live-recording audio. Its own test binary: it sets a process-wide environment variable.
mod common;
use common::*;

const RID: &str = "0123456789abcdef0123456789abcdef";

#[tokio::test]
async fn the_disk_guard_refuses_with_507() {
    let t = start("lsd.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (810, 1, 1, 'Mic')", []).unwrap();
    }
    std::env::set_var("ND_MIN_FREE_MB", "99999999");
    let fields = vec![("recording_id", RID), ("segment_index", "0"), ("keep_audio", "1")];
    let (s, _, body) = send_multipart(&t.app, "/api/sessions/810/live/segments", &t.gm, &fields, Some(("file", "recording.webm", "audio/webm", vec![1u8; 64]))).await;
    assert_eq!(s, 507, "{body}");
    assert!(body.contains("free disk space"), "{body}");
    assert!(body.contains("kept in your browser"), "{body}");
    assert!(!t.dir.path().join("uploads/live/810").exists(), "nothing was written");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM live_segments", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    // the older append route honours the same guard when it saves raw audio
    let fields = vec![("recording_id", RID), ("segment_index", "0"), ("save_audio", "1")];
    let (s, _, body) = send_multipart(&t.app, "/api/sessions/810/live-transcript/append", &t.gm, &fields, Some(("file", "recording.webm", "audio/webm", vec![1u8; 64]))).await;
    assert_eq!(s, 507, "{body}");
    assert!(body.contains("free disk space"), "{body}");
    assert!(!t.dir.path().join("uploads/live/810").exists());
    std::env::remove_var("ND_MIN_FREE_MB");
}
