//! The pages that carry the microphone panel and the live recorder's device label.
mod common;
use common::*;

#[tokio::test]
async fn settings_page_has_the_microphone_section() {
    let t = start("micpages1.db").await;
    let (s, _, body) = send(&t.app, "GET", "/settings", &t.gm, None, &[]).await;
    assert_eq!(s, 200);
    assert!(body.contains("id=\"mic-settings\""), "the Microphone section");
    assert!(body.contains("id=\"mic-panel-mount\""));
    assert!(body.contains("nd-mic-panel.js"), "the panel script");
    assert!(body.contains("nd-mic-core.js"), "the core script is on every page");
    let core = body.find("nd-mic-core.js").unwrap();
    let guard = body.find("nd-base-fetch-guard.js").unwrap();
    assert!(core < guard, "nd-mic-core.js loads before the recorder code");
}

#[tokio::test]
async fn session_page_has_the_mic_label_slot() {
    let t = start("micpages2.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (701, 1, 1, 'Mic')", []).unwrap();
    drop(db);
    let (s, _, body) = send(&t.app, "GET", "/sessions/701", &t.gm, None, &[]).await;
    assert_eq!(s, 200);
    assert!(body.contains("id=\"live-mic-label\""), "the opened-device label next to the meter");
    assert!(body.contains("id=\"live-level\""));
}

#[tokio::test]
async fn alerts_are_announced() {
    let t = start("micpages3.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (701, 1, 1, 'Mic')", []).unwrap();
    drop(db);
    let (s, _, body) = send(&t.app, "GET", "/sessions/701", &t.gm, None, &[]).await;
    assert_eq!(s, 200);
    let alert = &body[body.find("id=\"live-alert\"").unwrap()..];
    let alert = &alert[..alert.find('>').unwrap()];
    assert!(alert.contains("role=\"alert\"") && alert.contains("aria-live=\"assertive\""), "{alert}");
    let rec = &body[body.find("id=\"live-record-btn\"").unwrap()..];
    assert!(rec[..rec.find('>').unwrap()].contains("aria-pressed=\"false\""), "the record button is a toggle");
    // the new live-panel controls announce themselves
    assert!(body.contains("id=\"live-mark-status\" aria-live=\"polite\"") && body.contains("id=\"live-review-status\" aria-live=\"polite\""));
}
