//! World Workbench: reading the media of entities (portrait, kept pictures, pictures in the text and notes, audio, video): the cache, the vision call,
//! the transcription, the corpus, the read tool, and what a player never sees. Mock Studio only; temp databases.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

struct Rig {
    app: axum::Router,
    gm: String,
    cfg: nd_gateway::Config,
    dir: tempfile::TempDir,
    /// (path, JSON body) of every request the mock Studio got
    seen: Arc<Mutex<Vec<(String, Value)>>>,
}

const DESCRIPTION: &str = "A red door carved with the words OPEN AT DAWN, a lantern beside it.";

/// A gateway on a temp DB with one project (id 11) and a mock Studio: `vision` is what /api/inference/status reports as is_vision.
async fn rig(name: &str, vision: Option<bool>, description: &'static str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let path = req.uri().path().to_string();
            let json_reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            if path.ends_with("/models") {
                return json_reply(json!({"data": [{"id": "test-model"}]}));
            }
            if path == "/api/inference/status" {
                let mut st = json!({"active_model": "unsloth/vision-test-GGUF", "context_length": 65536});
                if let Some(v) = vision {
                    st["is_vision"] = json!(v);
                }
                return json_reply(st);
            }
            let body = to_bytes(req.into_body(), 32 << 20).await.unwrap();
            let parsed = serde_json::from_slice(&body).unwrap_or(Value::Null);
            s.lock().unwrap().push((path.clone(), if parsed.is_null() { json!({"raw_len": body.len()}) } else { parsed }));
            if path.ends_with("/audio/transcriptions") {
                return json_reply(json!({"text": "The vault opens at midnight, said the ferryman."}));
            }
            json_reply(json!({"choices": [{"message": {"role": "assistant", "content": description}}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join(format!("{name}.db")), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'test-model'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'test-model')", [&url]).unwrap();
    }
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    Rig { app, gm, cfg, dir, seen }
}

impl Rig {
    async fn call_as(&self, cookie: &str, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
        if !cookie.is_empty() {
            b = b.header(header::COOKIE, cookie);
        }
        let req = b.body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
        let (parts, body) = self.app.clone().oneshot(req).await.unwrap().into_parts();
        let text = String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string();
        (parts.status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call_as(&self.gm.clone(), method, path, body).await
    }
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.cfg.db_path).unwrap()
    }
    fn upload(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.dir.path().join("uploads").join(name), bytes).unwrap();
    }
    async fn job_after(&self, job_id: i64) -> Value {
        for _ in 0..200 {
            let (_, jobs) = self.call("GET", "/api/ai/projects/11/jobs", Value::Null).await;
            if let Some(j) = jobs["jobs"].as_array().and_then(|a| a.iter().find(|j| j["id"] == job_id)) {
                if j["status"] != "running" {
                    return j.clone();
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("job {job_id} never finished");
    }
    /// Start a read and wait for it.
    async fn read(&self, body: Value) -> Value {
        let (s, started) = self.call("POST", "/api/ai/projects/11/media/read", body).await;
        assert_eq!(s, StatusCode::OK, "{started}");
        match started["job_id"].as_i64() {
            Some(id) => self.job_after(id).await,
            None => started,
        }
    }
    fn count(&self, suffix: &str) -> usize {
        self.seen.lock().unwrap().iter().filter(|(p, _)| p.ends_with(suffix)).count()
    }
}

fn entity(db: &rusqlite::Connection, id: i64, name: &str, body: &str, image: Option<&str>, kept: &str, visible: i64) {
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, image_url, media_images_json, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 'A place', ?3, ?4, ?5, ?6, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')",
        rusqlite::params![id, name, body, image, kept, visible]).unwrap();
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n-not-really-a-picture-but-a-file-";

#[tokio::test]
async fn a_vision_model_describes_a_picture_once_and_the_description_is_cached() {
    let r = rig("vision", Some(true), DESCRIPTION).await;
    r.upload("door.png", PNG);
    entity(&r.db(), 801, "Vault", "The vault.", Some("/uploads/door.png"), "[]", 1);

    let (_, cov) = r.call("GET", "/api/ai/projects/11/media/coverage", Value::Null).await;
    assert_eq!((cov["total"].as_i64(), cov["read"].as_i64(), cov["pending"].as_i64()), (Some(1), Some(0), Some(1)), "{cov}");

    let job = r.read(json!({})).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert_eq!(job["result"]["read"], 1, "{job}");
    // the model got the picture as an image_url part
    let chats: Vec<Value> = r.seen.lock().unwrap().iter().filter(|(p, _)| p.ends_with("/chat/completions")).map(|(_, b)| b.clone()).collect();
    assert_eq!(chats.len(), 1);
    let parts = chats[0]["messages"].as_array().unwrap().last().unwrap()["content"].as_array().unwrap().clone();
    let image = parts.iter().find(|p| p["type"] == "image_url").expect("an image_url part");
    assert!(image["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"), "{image}");
    assert!(parts.iter().any(|p| p["type"] == "text"));
    // and what it said is stored against the file
    let (text, size): (String, i64) = r.db().query_row("SELECT text, size FROM ai_media_reads WHERE url='/uploads/door.png' AND kind='image'", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(text, DESCRIPTION);
    assert_eq!(size, PNG.len() as i64);

    let (_, cov) = r.call("GET", "/api/ai/projects/11/media/coverage", Value::Null).await;
    assert_eq!((cov["read"].as_i64(), cov["pending"].as_i64()), (Some(1), Some(0)), "{cov}");

    // unchanged file: nothing to do, the model is not asked again
    let again = r.read(json!({})).await;
    assert_eq!(again["job_id"], Value::Null, "{again}");
    assert_eq!(r.count("/chat/completions"), 1);

    // a changed file (different size and time) is read again
    r.upload("door.png", &[PNG, b"-edited"].concat());
    let (_, cov) = r.call("GET", "/api/ai/projects/11/media/coverage", Value::Null).await;
    assert_eq!(cov["pending"], 1, "a changed file is unread again: {cov}");
    let job = r.read(json!({})).await;
    assert_eq!(job["result"]["read"], 1, "{job}");
    assert_eq!(r.count("/chat/completions"), 2);
    let size: i64 = r.db().query_row("SELECT size FROM ai_media_reads WHERE url='/uploads/door.png'", [], |x| x.get(0)).unwrap();
    assert_eq!(size, (PNG.len() + 7) as i64, "the row follows the file");
}

#[tokio::test]
async fn a_model_that_cannot_see_is_skipped_with_a_clear_note() {
    let r = rig("novision", Some(false), DESCRIPTION).await;
    r.upload("door.png", PNG);
    entity(&r.db(), 801, "Vault", "The vault.", Some("/uploads/door.png"), "[]", 1);
    let job = r.read(json!({})).await;
    assert_eq!(job["status"], "completed", "{job}");
    assert_eq!(job["result"]["read"], 0);
    let notes = job["result"]["notes"].to_string();
    assert!(notes.contains("not vision-capable"), "{notes}");
    assert_eq!(r.count("/chat/completions"), 0, "no picture was sent to a model that cannot read it");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_media_reads", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    let (_, cov) = r.call("GET", "/api/ai/projects/11/media/coverage", Value::Null).await;
    assert_eq!(cov["last_run"]["notes"].to_string().contains("not vision-capable"), true, "{cov}");
}

#[tokio::test]
async fn unreadable_media_is_counted_with_the_reason() {
    let r = rig("unreadable", Some(true), DESCRIPTION).await;
    r.upload("big.png", &vec![0u8; 8 * 1024 * 1024 + 1]);
    r.upload("notes.txt", b"hello");
    let kept = json!([{"uid": "a1", "url": "https://example.test/x.png", "caption": "Web", "visible": true}, {"uid": "a2", "url": "/uploads/big.png", "caption": "Big", "visible": false},
        {"uid": "a3", "url": "/uploads/gone.png", "caption": "Gone", "visible": true}, {"uid": "a4", "url": "/uploads/notes.txt", "caption": "Text", "visible": true}]).to_string();
    entity(&r.db(), 801, "Vault", "", None, &kept, 1);
    let (_, cov) = r.call("GET", "/api/ai/projects/11/media/coverage", Value::Null).await;
    assert_eq!((cov["total"].as_i64(), cov["unreadable"].as_i64(), cov["pending"].as_i64()), (Some(4), Some(4), Some(0)), "{cov}");
    let why = cov["reasons"].to_string();
    for needle in ["web address", "over 8 MiB", "missing", "not a png"] {
        assert!(why.contains(needle), "{needle} in {why}");
    }
    // nothing to read, so no job and no model call
    let res = r.read(json!({})).await;
    assert_eq!(res["job_id"], Value::Null);
    assert_eq!(r.seen.lock().unwrap().len(), 0);
}

#[tokio::test]
async fn audio_is_transcribed_unless_it_already_has_a_transcript_and_video_uses_its_poster() {
    let r = rig("audio", Some(true), DESCRIPTION).await;
    r.upload("ferry.mp3", b"ID3-fake-audio");
    r.upload("done.mp3", b"ID3-other-audio");
    r.upload("clip.mp4", b"fake-video");
    r.upload("poster.png", PNG);
    entity(&r.db(), 801, "Ferry", "A ferry.", None, "[]", 1);
    {
        let db = r.db();
        db.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, entity_id, created_at) VALUES (1, 'Ferryman', '/uploads/ferry.mp3', 0, 801, '2026-12-01 10:00:00.000000')", []).unwrap();
        db.execute("INSERT INTO audio_clips (world_id, name, file_url, visible_to_players, entity_id, transcript, created_at) VALUES (1, 'Done', '/uploads/done.mp3', 1, 801, 'Already transcribed words.', '2026-12-01 10:00:00.000000')", []).unwrap();
        db.execute("INSERT INTO video_clips (world_id, name, file_url, poster_url, visible_to_players, entity_id, created_at) VALUES (1, 'Crossing', '/uploads/clip.mp4', '/uploads/poster.png', 1, 801, '2026-12-01 10:00:00.000000')", []).unwrap();
    }
    let (_, cov) = r.call("GET", "/api/ai/projects/11/media/coverage", Value::Null).await;
    assert_eq!((cov["total"].as_i64(), cov["read"].as_i64(), cov["pending"].as_i64()), (Some(3), Some(1), Some(2)), "{cov}");

    let job = r.read(json!({})).await;
    assert_eq!(job["result"]["read"], 2, "{job}");
    assert_eq!(r.count("/audio/transcriptions"), 1, "only the clip without a transcript is sent to speech-to-text");
    assert_eq!(r.count("/chat/completions"), 1, "the poster is described");
    let t: String = r.db().query_row("SELECT text FROM ai_media_reads WHERE kind='audio'", [], |x| x.get(0)).unwrap();
    assert!(t.contains("ferryman"), "{t}");
    // the clip's own row is untouched
    let own: Option<String> = r.db().query_row("SELECT transcript FROM audio_clips WHERE name='Ferryman'", [], |x| x.get(0)).unwrap();
    assert!(own.unwrap_or_default().is_empty());

    // the corpus now carries all of it under a Media heading, labelled by where it comes from
    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "ferryman midnight vault", "limit": 5})).await;
    let excerpt = ev["citations"][0]["excerpt"].as_str().unwrap_or("").to_string();
    assert!(excerpt.contains("[Audio: Ferryman]") && excerpt.contains("opens at midnight"), "{ev}");
}

#[tokio::test]
async fn the_ranked_corpus_finds_an_entity_by_what_its_picture_shows_and_get_entity_lists_the_media() {
    let r = rig("corpus", Some(true), DESCRIPTION).await;
    r.upload("door.png", PNG);
    r.upload("note.png", PNG.iter().chain(b"2").copied().collect::<Vec<_>>().as_slice());
    entity(&r.db(), 801, "Vault", "A dull stone vault.\n\n![inside](/uploads/note.png)", Some("/uploads/door.png"), "[]", 1);
    entity(&r.db(), 802, "Saltmere", "Gulls and nets.", None, "[]", 1);
    r.db().execute("INSERT INTO entity_notes (entity_id, content, visible_to_players, created_at) VALUES (801, 'see <img src=\"/uploads/door.png\">', 0, '2026-12-03 10:00:00.000000')", []).unwrap();

    // before reading, the picture's words are not findable
    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "OPEN AT DAWN lantern", "limit": 5})).await;
    assert!(ev["citations"].as_array().unwrap().is_empty(), "{ev}");
    // building that corpus called no model
    assert_eq!(r.seen.lock().unwrap().len(), 0);

    let job = r.read(json!({})).await;
    assert_eq!(job["result"]["read"], 2, "{job}");

    let (_, ev) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "OPEN AT DAWN lantern", "limit": 5})).await;
    let first = &ev["citations"][0];
    assert_eq!(first["title"], "Vault (location)", "{ev}");
    let excerpt = first["excerpt"].as_str().unwrap();
    assert!(excerpt.contains("[Portrait]") && excerpt.contains("OPEN AT DAWN"), "{excerpt}");

    let (s, tool) = r.call("POST", "/api/ai/projects/11/tools/get_entity/run", json!({"entity_id": 801})).await;
    assert_eq!(s, StatusCode::OK, "{tool}");
    let media = tool["result"]["entity"]["media"].as_array().or_else(|| tool["entity"]["media"].as_array()).unwrap_or_else(|| panic!("media in {tool}")).clone();
    let places: Vec<&str> = media.iter().map(|m| m["place"].as_str().unwrap()).collect();
    assert_eq!(places, ["Portrait", "In the text"], "the note's <img> is the portrait's file, listed once: {media:?}");
    assert!(media.iter().all(|m| m["status"] == "read" && m["text"] == DESCRIPTION), "{media:?}");

    // `entity_ids` and `max_items` limit a run
    entity(&r.db(), 803, "Tower", "", Some("/uploads/note.png"), "[]", 1);
    r.upload("t1.png", b"PNG-one");
    r.upload("t2.png", b"PNG-two!");
    r.db().execute("UPDATE entities SET media_images_json=?1 WHERE id=803", [json!([{"uid": "u1", "url": "/uploads/t1.png", "caption": "", "visible": true}, {"uid": "u2", "url": "/uploads/t2.png", "caption": "", "visible": true}]).to_string()]).unwrap();
    let before = r.count("/chat/completions");
    let job = r.read(json!({"entity_ids": [803], "max_items": 1})).await;
    assert_eq!((job["result"]["read"].as_i64(), job["result"]["total"].as_i64()), (Some(1), Some(1)), "{job}");
    assert_eq!(job["result"]["remaining"], 1, "{job}");
    assert_eq!(r.count("/chat/completions"), before + 1);
}

#[tokio::test]
async fn a_players_view_never_carries_what_was_read_from_a_hidden_picture() {
    let r = rig("leak", Some(true), "SECRETMARK a hidden dragon shrine behind the waterfall.").await;
    r.upload("secret.png", PNG);
    // the entity is public; its only picture is kept hidden from players
    let kept = json!([{"uid": "s1", "url": "/uploads/secret.png", "caption": "Shrine", "visible": false}]).to_string();
    entity(&r.db(), 801, "Waterfall", "A public waterfall.", None, &kept, 1);
    {
        let db = r.db();
        db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
        db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    }
    let job = r.read(json!({})).await;
    assert_eq!(job["result"]["read"], 1, "{job}");

    // the GM's Workbench finds it
    let (_, gm) = r.call("POST", "/api/ai/projects/11/evidence", json!({"query": "SECRETMARK dragon shrine", "limit": 5})).await;
    assert!(gm.to_string().contains("SECRETMARK"), "{gm}");
    // the player preview does not, whether the query aims at it or at the entity's visible words
    for q in ["SECRETMARK dragon shrine", "waterfall", ""] {
        let (s, prev) = r.call("POST", "/api/ai/projects/11/player-evidence-preview", json!({"player_id": 50, "query": q})).await;
        assert_eq!(s, StatusCode::OK, "{prev}");
        let shown = format!("{} {}", prev["matches"], prev["citations"]);
        assert!(!shown.contains("SECRETMARK") && !shown.to_lowercase().contains("dragon shrine"), "query {q:?} leaked: {prev}");
    }
    let (_, prev) = r.call("POST", "/api/ai/projects/11/player-evidence-preview", json!({"player_id": 50, "query": "waterfall"})).await;
    assert_eq!(prev["matches"].as_array().unwrap().len(), 1, "the visible text is still found: {prev}");
}

#[tokio::test]
async fn the_routes_are_gm_only_and_respect_the_source_policy() {
    let r = rig("gm", Some(true), DESCRIPTION).await;
    r.upload("door.png", PNG);
    entity(&r.db(), 801, "Vault", "", Some("/uploads/door.png"), "[]", 1);
    r.db().execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    r.db().execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "k", now));
    for (m, p, b) in [("POST", "/api/ai/projects/11/media/read", json!({})), ("GET", "/api/ai/projects/11/media/coverage", Value::Null)] {
        assert_eq!(r.call_as(&player, m, p, b.clone()).await.0, StatusCode::FORBIDDEN, "{p} for a player");
        assert_eq!(r.call_as("", m, p, b).await.0, StatusCode::UNAUTHORIZED, "{p} signed out");
    }
    assert_eq!(r.seen.lock().unwrap().len(), 0, "a refused call reads nothing");
    assert_eq!(r.call("POST", "/api/ai/projects/99/media/read", json!({})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(r.call("POST", "/api/ai/projects/11/media/read", json!({"entity_ids": "x"})).await.0, StatusCode::BAD_REQUEST);

    // a project that leaves the world's entities out does not read their media
    r.db().execute("UPDATE ai_projects SET instructions_json=?1 WHERE id=11", [json!({"source_policy": "project_files_only"}).to_string()]).unwrap();
    assert_eq!(r.call("POST", "/api/ai/projects/11/media/read", json!({})).await.0, StatusCode::CONFLICT);
    r.db().execute("UPDATE ai_projects SET instructions_json='{}' WHERE id=11", []).unwrap();

    // one run at a time
    r.db().execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 11, 'media_read', 'running')", []).unwrap();
    assert_eq!(r.call("POST", "/api/ai/projects/11/media/read", json!({})).await.0, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_cancelled_read_stops_and_keeps_what_it_had_stored() {
    let r = rig("cancel", Some(true), DESCRIPTION).await;
    for i in 0..3 {
        r.upload(&format!("p{i}.png"), format!("PNG-{i}").as_bytes());
    }
    let kept = json!([0, 1, 2].map(|i| json!({"uid": format!("k{i}"), "url": format!("/uploads/p{i}.png"), "caption": "", "visible": true}))).to_string();
    entity(&r.db(), 801, "Hall", "", None, &kept, 1);
    let (_, started) = r.call("POST", "/api/ai/projects/11/media/read", json!({})).await;
    let jid = started["job_id"].as_i64().unwrap();
    r.call("POST", &format!("/api/ai/projects/11/jobs/{jid}/cancel"), Value::Null).await;
    let job = r.job_after(jid).await;
    assert_eq!(job["status"], "cancelled", "{job}");
}
