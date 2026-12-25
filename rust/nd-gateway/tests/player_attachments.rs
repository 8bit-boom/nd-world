//! A player's chat attachment names a file by URL, and the server reads that file for the model. Only the chat's own uploads folder may be named:
//! not a map, a portrait or anything else under /uploads/ (some of which the player may not be shown at all).
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// A one-pixel PNG.
fn png() -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    image::DynamicImage::new_rgb8(1, 1).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

async fn studio(seen: Arc<Mutex<Vec<Value>>>) -> String {
    let router = axum::Router::new().fallback(move |body: axum::body::Bytes| {
        let seen = seen.clone();
        async move {
            if let Ok(v) = serde_json::from_slice::<Value>(&body) {
                seen.lock().unwrap().push(v);
            }
            ([("content-type", "text/event-stream")], "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
        }
    });
    common::mock_studio(router).await
}

fn ask(url: &str, kind: &str) -> Value {
    json!({"messages": [{"role": "user", "content": "What is in this?", "attachments": [{"kind": kind, "url": url, "name": "a.png", "text": ""}]}]})
}

fn pictures_sent(seen: &Mutex<Vec<Value>>) -> usize {
    seen.lock().unwrap().iter().map(|v| v.to_string().matches("data:image/").count()).sum()
}

#[tokio::test]
async fn a_player_may_attach_only_what_the_chat_uploaded() {
    let t = common::start("test.db").await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("UPDATE worlds SET players_can_use_ai_chat = 1 WHERE id = 1", []).unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    common::point_ai_at(&t, &studio(seen.clone()).await);
    let uploads = t.dir.path().join("uploads");
    for dir in ["ai_attachments/sub", "schematics"] {
        std::fs::create_dir_all(uploads.join(dir)).unwrap();
    }
    for file in ["ai_attachments/mine.png", "schematics/secret.png", "portrait.png"] {
        std::fs::write(uploads.join(file), png()).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(uploads.join("schematics/secret.png"), uploads.join("ai_attachments/link.png")).unwrap();

    let refused = [
        "/uploads/schematics/secret.png",
        "/uploads/portrait.png",
        "/uploads/ai_attachments/../schematics/secret.png",
        "/uploads/ai_attachments/sub/../../portrait.png",
        #[cfg(unix)]
        "/uploads/ai_attachments/link.png",
    ];
    for url in refused {
        for kind in ["image", "audio", "document"] {
            for path in ["/api/ai/stream", "/api/ai/chat/compact"] {
                let (status, _, body) = common::send(&t.app, "POST", path, &player, Some(ask(url, kind)), &[]).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{path} {kind} {url}: {body}");
            }
        }
    }
    assert!(seen.lock().unwrap().is_empty(), "the model was asked about a refused attachment");

    // what the player uploaded through the chat still goes to the model
    let (status, _, body) = common::send(&t.app, "POST", "/api/ai/stream", &player, Some(ask("/uploads/ai_attachments/mine.png", "image")), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(pictures_sent(&seen), 1);
    // and the GM may attach anything under uploads, as before
    let (status, _, body) = common::send(&t.app, "POST", "/api/ai/stream", &t.gm, Some(ask("/uploads/schematics/secret.png", "image")), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(pictures_sent(&seen), 2);
}
