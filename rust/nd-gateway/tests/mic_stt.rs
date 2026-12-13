//! "Transcribe this clip and store nothing", and audio attachments that ask for their transcript in the Rust-only image.
mod common;
use axum::body::{to_bytes, Body};
use axum::response::Response;
use common::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// A mock Studio answering `{"text":"hello table"}`; every transcription call's multipart body is kept.
async fn studio() -> (String, Arc<Mutex<Vec<String>>>) {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let router = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 22).await.unwrap();
            let j = |v: Value| Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path == "/v1/models" {
                return j(json!({"data": [{"id": "m"}]}));
            }
            s.lock().unwrap().push(String::from_utf8_lossy(&bytes).to_string());
            j(json!({"text": "hello table"}))
        }
    });
    (mock_studio(router).await, seen)
}

fn clip() -> Option<(&'static str, &'static str, &'static str, Vec<u8>)> {
    Some(("file", "clip.webm", "audio/webm", vec![1u8, 2, 3, 4, 5, 6, 7, 8]))
}

fn files_under(dir: &std::path::Path) -> usize {
    fn walk(d: &std::path::Path, n: &mut usize) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                if e.path().is_dir() { walk(&e.path(), n) } else { *n += 1 }
            }
        }
    }
    let mut n = 0;
    walk(dir, &mut n);
    n
}

#[tokio::test]
async fn transcribe_returns_the_text_and_stores_nothing() {
    let t = start("stt1.db").await;
    let (url, seen) = studio().await;
    point_ai_at(&t, &url);
    let before = files_under(&t.dir.path().join("uploads"));
    let (s, _, body) = send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert_eq!(s, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["text"], "hello table", "{body}");
    assert_eq!(v["model"], "small", "{body}");
    assert_eq!(files_under(&t.dir.path().join("uploads")), before, "nothing is stored");
    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("name=\"model\"") && calls[0].contains("small"), "the model field goes to Studio");
}

#[tokio::test]
async fn an_audio_attachment_asks_for_its_transcript_then_gets_it() {
    let t = start("stt2.db").await;
    let (url, _seen) = studio().await;
    point_ai_at(&t, &url);
    let (s, _, body) = send_multipart(&t.app, "/api/ai/attachments/upload", &t.gm, &[], clip()).await;
    assert_eq!(s, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["kind"], "audio");
    assert_eq!(v["needs_transcript"], true, "{body}");
    let (s, _, body) = send(&t.app, "POST", "/api/stt/transcribe-upload", &t.gm, Some(json!({"url": v["url"]})), &[]).await;
    assert_eq!(s, 200, "{body}");
    let r: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(r["text"], "hello table");
}

#[tokio::test]
async fn transcribe_upload_refuses_paths_outside_ai_attachments() {
    let t = start("stt3.db").await;
    let (url, seen) = studio().await;
    point_ai_at(&t, &url);
    for bad in ["/uploads/ai_attachments/../world.db", "/uploads/live/x.webm", "/uploads/ai_attachments/a/b.webm", "/uploads/ai_attachments/..%2Fx.webm", "/etc/passwd", "/uploads/ai_attachments/notes.txt"] {
        let (s, _, body) = send(&t.app, "POST", "/api/stt/transcribe-upload", &t.gm, Some(json!({"url": bad})), &[]).await;
        assert_eq!(s, 400, "{bad}: {body}");
    }
    let (s, _, _) = send(&t.app, "POST", "/api/stt/transcribe-upload", &t.gm, Some(json!({"url": "/uploads/ai_attachments/missing.webm"})), &[]).await;
    assert_eq!(s, 404);
    assert!(seen.lock().unwrap().is_empty(), "Studio was never called");
}

#[tokio::test]
async fn a_player_without_ai_access_is_refused() {
    let t = start("stt4.db").await;
    let (url, seen) = studio().await;
    point_ai_at(&t, &url);
    add_user(&t, 50, "p@x.test", "player");
    let cookie = login(&t, "p@x.test", "pw-p@x.test").await;
    let (s, _, body) = send_multipart(&t.app, "/api/stt/transcribe", &cookie, &[], clip()).await;
    assert_eq!(s, 403, "{body}");
    assert!(seen.lock().unwrap().is_empty());
    let (s, _, _) = send_multipart(&t.app, "/api/stt/transcribe", "", &[], clip()).await;
    assert_eq!(s, 401, "signed out");
    // the world opts in: the same player may transcribe
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE worlds SET players_can_ask_ai = 1", []).unwrap();
    drop(db);
    let (s, _, body) = send_multipart(&t.app, "/api/stt/transcribe", &cookie, &[], clip()).await;
    assert_eq!(s, 200, "{body}");
}

#[tokio::test]
async fn no_key_is_a_clear_400() {
    let t = start("stt5.db").await;
    std::env::remove_var("UNSLOTH_API_KEY");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let _ = db.execute("UPDATE app_settings SET llm_api_key = ''", []);
    drop(db);
    let (s, _, body) = send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("Studio API key"), "{body}");
}
