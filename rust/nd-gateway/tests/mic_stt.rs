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

// ── MIC-16: the Studio probe and the per-world language ──

/// A mock Studio that refuses (400) any request carrying a `prompt` field, and gives `segments` only for `verbose_json`.
async fn picky_studio() -> (String, Arc<Mutex<Vec<String>>>) {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let router = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 22).await.unwrap();
            let j = |st: u16, v: Value| Response::builder().status(st).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            if path == "/v1/models" {
                return j(200, json!({"data": [{"id": "m"}]}));
            }
            let body = String::from_utf8_lossy(&bytes).to_string();
            s.lock().unwrap().push(body.clone());
            if body.contains("name=\"prompt\"") {
                return j(400, json!({"error": {"message": "unknown field prompt"}}));
            }
            if body.contains("verbose_json") {
                return j(200, json!({"text": "hello table", "segments": [{"start": 0.0, "end": 1.2, "text": " hello table"}]}));
            }
            j(200, json!({"text": "hello table"}))
        }
    });
    (mock_studio(router).await, seen)
}

fn store_caps(t: &TestApp, language: bool) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let caps = json!({"model": "small", "accepted": {"language": language, "prompt": false, "temperature": true}, "verbose": false, "probed_at": 1}).to_string();
    db.execute("INSERT INTO nd_prefs (key, value) VALUES ('stt_caps:small', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value", [caps]).unwrap();
}

#[tokio::test]
async fn the_probe_records_what_studio_accepts() {
    let t = start("stt10.db").await;
    let (url, seen) = picky_studio().await;
    point_ai_at(&t, &url);
    let (s, _, b) = send(&t.app, "GET", "/api/stt/capabilities", &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["probed"], false);
    let (s, _, b) = send(&t.app, "POST", "/api/stt/capabilities/probe", &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["ok"], true, "{b}");
    assert_eq!(v["caps"]["accepted"]["prompt"], false, "{b}");
    assert_eq!(v["caps"]["accepted"]["language"], true, "{b}");
    assert_eq!(v["caps"]["accepted"]["temperature"], true, "{b}");
    assert_eq!(v["caps"]["verbose"], true, "{b}");
    assert_eq!(seen.lock().unwrap().len(), 5, "the baseline and four fields");
    let (_, _, b) = send(&t.app, "GET", "/api/stt/capabilities", &t.gm, None, &[]).await;
    let g: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(g["accepted"]["language"], true);
    assert_eq!(g["model"], "small");
}

#[tokio::test]
async fn a_probe_with_a_failing_baseline_stores_nothing() {
    let t = start("stt11.db").await;
    let router = axum::Router::new().fallback(|_req: axum::extract::Request| async {
        Response::builder().status(409).header("content-type", "application/json").body(Body::from(json!({"error": {"message": "STT model 'small' is not downloaded"}}).to_string())).unwrap()
    });
    let url = mock_studio(router).await;
    point_ai_at(&t, &url);
    let (s, _, b) = send(&t.app, "POST", "/api/stt/capabilities/probe", &t.gm, Some(json!({})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["ok"], false);
    assert!(v["message"].as_str().unwrap().contains("not downloaded"), "{b}");
    let (_, _, b) = send(&t.app, "GET", "/api/stt/capabilities", &t.gm, None, &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["probed"], false);
}

#[tokio::test]
async fn language_is_sent_only_when_set_and_accepted() {
    let t = start("stt12.db").await;
    let (url, seen) = picky_studio().await;
    point_ai_at(&t, &url);
    let (s, _, b) = send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"language": "ru"})), &[]).await;
    assert_eq!(s, 200, "{b}");
    // not probed yet: nothing new is sent
    let (s, _, b) = send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert_eq!(s, 200, "{b}");
    assert!(!seen.lock().unwrap()[0].contains("name=\"language\""), "no probe, no language");
    store_caps(&t, true);
    let (s, _, b) = send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert_eq!(s, 200, "{b}");
    let last = seen.lock().unwrap().last().unwrap().clone();
    assert!(last.contains("name=\"language\"\r\n\r\nru"), "the world's language goes to Studio: {last}");
    assert!(!last.contains("response_format"), "timed segments are only for the live recorder's pieces that ask for them");
    store_caps(&t, false);
    let n = seen.lock().unwrap().len();
    let (s, _, _) = send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert_eq!(s, 200);
    assert!(!seen.lock().unwrap()[n].contains("name=\"language\""), "Studio does not accept it: not sent");
    // auto again
    store_caps(&t, true);
    send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"language": ""})), &[]).await;
    let n = seen.lock().unwrap().len();
    send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert!(!seen.lock().unwrap()[n].contains("name=\"language\""));
}

#[tokio::test]
async fn settings_are_gm_only_and_per_world() {
    let t = start("stt13.db").await;
    add_user(&t, 60, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    for (m, path, body) in [("GET", "/api/stt/settings", None), ("POST", "/api/stt/settings", Some(json!({"language": "de"}))), ("GET", "/api/stt/capabilities", None), ("POST", "/api/stt/capabilities/probe", Some(json!({})))] {
        let (s, _, b) = send(&t.app, m, path, &player, body.clone(), &[]).await;
        assert_eq!(s, 403, "player {m} {path}: {b}");
        let (s, _, b) = send(&t.app, m, path, "", body, &[]).await;
        assert!(s == 401 || s == 403, "signed out {m} {path}: {s} {b}");
    }
    let (s, _, b) = send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"language": "de", "vocabulary": true, "extra_terms": "Silver Wardens, Kessa Morn"})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let (_, _, b) = send(&t.app, "GET", "/api/stt/settings", &t.gm, None, &[]).await;
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!((v["language"].as_str(), v["vocabulary"].as_bool(), v["extra_terms"].as_str()), (Some("de"), Some(true), Some("Silver Wardens, Kessa Morn")));
    // kept for the active world only
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let rows: Vec<(i64, String)> = db.prepare("SELECT world_id, language FROM stt_world_settings").unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
    assert_eq!(rows, vec![(1, "de".to_string())]);
    assert_eq!(nd_gateway::mic::world_settings_pub(&db, 2).0, "", "another world has its own, empty, settings");
    // bad input
    let (s, _, _) = send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"language": "xx-nope"})), &[]).await;
    assert_eq!(s, 400);
    let (s, _, _) = send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"extra_terms": "x".repeat(2001)})), &[]).await;
    assert_eq!(s, 400);
    // a partial update keeps the rest
    send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"vocabulary": false})), &[]).await;
    let (_, _, b) = send(&t.app, "GET", "/api/stt/settings", &t.gm, None, &[]).await;
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!((v["language"].as_str(), v["vocabulary"].as_bool()), (Some("de"), Some(false)));
}

// ── MIC-17: campaign vocabulary ──

fn seed_world_names(t: &TestApp) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, visible_to_players, created_at, updated_at) VALUES (901, 1, 'character', 'Varga Orlov', 0, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO campaigns (id, world_id, name, layout, created_at) VALUES (31, 1, 'Main campaign', 'board', 0)", []).unwrap();
    db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (1, 31, 'entity', '901', 'Cast', '', '', 1, 0)", []).unwrap();
    db.execute("INSERT INTO player_characters (id, world_id, name) VALUES (551, 1, 'Kessa Morn')", []).unwrap();
    db.execute("INSERT INTO parties (id, world_id, name, member_pc_ids_json, member_entity_ids_json, created_at, updated_at) VALUES (61, 1, 'The Crew', '[551]', '[]', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
}

#[tokio::test]
async fn vocabulary_comes_from_pins_parties_and_extra_terms() {
    let t = start("stt20.db").await;
    seed_world_names(&t);
    let (s, _, b) = send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"extra_terms": "Silver Wardens,\nVarga Orlov, ab"})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let (s, _, b) = send(&t.app, "GET", "/api/stt/vocabulary", &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert_eq!(v["names"], json!(["Varga Orlov", "Kessa Morn", "Silver Wardens"]), "pins first, then the party, then the extra terms; duplicates and short words dropped: {b}");
    assert_eq!(v["prompt"], "Names: Varga Orlov, Kessa Morn, Silver Wardens");
    assert_eq!(v["will_send_prompt"], false, "the switch is off and Studio was not probed");
    // GM only
    add_user(&t, 62, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    let (s, _, _) = send(&t.app, "GET", "/api/stt/vocabulary", &player, None, &[]).await;
    assert_eq!(s, 403);
    let (s, _, _) = send(&t.app, "GET", "/api/stt/vocabulary", "", None, &[]).await;
    assert!(s == 401 || s == 403);
}

#[tokio::test]
async fn the_prompt_is_sent_only_when_on_and_accepted() {
    let t = start("stt21.db").await;
    seed_world_names(&t);
    let (url, seen) = studio().await;
    point_ai_at(&t, &url);
    let caps = |prompt: bool| {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        let c = json!({"model": "small", "accepted": {"language": false, "prompt": prompt, "temperature": true}, "verbose": false, "probed_at": 1}).to_string();
        db.execute("INSERT INTO nd_prefs (key, value) VALUES ('stt_caps:small', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value", [c]).unwrap();
    };
    let last_has_prompt = |seen: &Arc<Mutex<Vec<String>>>| seen.lock().unwrap().last().unwrap().contains("name=\"prompt\"");
    // switch off, Studio accepts: nothing sent
    caps(true);
    send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert!(!last_has_prompt(&seen));
    // switch on, Studio does not accept: nothing sent
    send(&t.app, "POST", "/api/stt/settings", &t.gm, Some(json!({"vocabulary": true})), &[]).await;
    caps(false);
    send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    assert!(!last_has_prompt(&seen));
    // both: sent
    caps(true);
    send_multipart(&t.app, "/api/stt/transcribe", &t.gm, &[], clip()).await;
    let last = seen.lock().unwrap().last().unwrap().clone();
    assert!(last.contains("name=\"prompt\"\r\n\r\nNames: Varga Orlov, Kessa Morn"), "{last}");
    let (_, _, b) = send(&t.app, "GET", "/api/stt/vocabulary", &t.gm, None, &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&b).unwrap()["will_send_prompt"], true);
}

// ── MIC-25: per-account microphone defaults ──

#[tokio::test]
async fn mic_prefs_round_trip_and_are_per_user() {
    let t = start("stt_prefs.db").await;
    add_user(&t, 50, "p@x.test", "player");
    let player = login(&t, "p@x.test", "pw-p@x.test").await;
    let get = |c: String| { let app = t.app.clone(); async move { let (s, _, b) = send(&app, "GET", "/api/mic/prefs", &c, None, &[]).await; (s.as_u16(), serde_json::from_str::<serde_json::Value>(&b).unwrap_or_default()) } };
    // nothing saved yet
    assert_eq!(get(t.gm.clone()).await, (200, serde_json::json!({"prefs": {}})));
    let junk = serde_json::json!({"preset": "speakerphone", "overrides": {"ns": true, "ec": "yes", "bitrate": 999, "evil": 1}, "dictation": {"holdMs": 5, "silenceStopSec": 9999, "x": 1}, "device": "abc", "deviceId": "z"});
    let (s, _, b) = send(&t.app, "POST", "/api/mic/prefs", &t.gm, Some(junk), &[]).await;
    assert_eq!(s, 200, "{b}");
    let got = get(t.gm.clone()).await.1;
    assert_eq!(got, serde_json::json!({"prefs": {"preset": "speakerphone", "overrides": {"ns": true}, "dictation": {"holdMs": 150, "silenceStopSec": 120}}}), "junk is dropped, numbers clamped, no device kept");
    // another person has their own
    assert_eq!(get(player.clone()).await.1, serde_json::json!({"prefs": {}}));
    let (s, _, _) = send(&t.app, "POST", "/api/mic/prefs", &player, Some(serde_json::json!({"preset": "studio", "overrides": {"bitrate": 48000}})), &[]).await;
    assert_eq!(s, 200);
    assert_eq!(get(player).await.1["prefs"]["preset"], "studio");
    assert_eq!(get(t.gm.clone()).await.1["prefs"]["preset"], "speakerphone");
    // a second save replaces the first (one row), an unknown preset is dropped
    let (s, _, _) = send(&t.app, "POST", "/api/mic/prefs", &t.gm, Some(serde_json::json!({"preset": "karaoke"})), &[]).await;
    assert_eq!(s, 200);
    assert_eq!(get(t.gm.clone()).await.1, serde_json::json!({"prefs": {}}));
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM user_view_prefs WHERE section = 'mic' AND user_id = (SELECT id FROM users WHERE email = 'gm@example.test')", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    // not an object, and signed out
    assert_eq!(send(&t.app, "POST", "/api/mic/prefs", &t.gm, Some(serde_json::json!([1])), &[]).await.0, 400);
    assert_eq!(send(&t.app, "GET", "/api/mic/prefs", "", None, &[]).await.0, 401);
    assert_eq!(send(&t.app, "POST", "/api/mic/prefs", "", Some(serde_json::json!({})), &[]).await.0, 401);
    // the layout-preferences route still answers (the mic row is not a layout section)
    let (s, _, b) = send(&t.app, "GET", "/api/view-prefs", &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    assert!(!b.contains("\"mic\""), "{b}");
}
