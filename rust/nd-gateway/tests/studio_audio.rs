//! Studio audio for a world: the catalog, text taken from the world's own sessions and entities, checked run bodies, and a run that ends as a GM-only clip.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

#[tokio::test]
async fn studio_audio_takes_its_text_from_the_world_and_saves_a_gm_only_clip() {
    let seen: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let path = req.uri().path().to_string();
            let bytes = to_bytes(req.into_body(), 1 << 20).await.unwrap();
            s.lock().unwrap().push((path.clone(), serde_json::from_slice(&bytes).unwrap_or(Value::Null)));
            let j = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
            match path.as_str() {
                "/v1/models" => j(json!({"data": [{"id": "m"}]})),
                "/api/inference/audio/catalog" => j(json!({"models": [{"id": "ace-step", "label": "ACE-Step", "workflows": ["music"], "huge": {"x": 1}}, {"id": "kokoro", "workflows": ["speak"]}]})),
                "/api/inference/audio/voices" => j(json!([{"id": "v1", "name": "Old narrator"}])),
                "/api/inference/audio/run" => j(json!({"clips": [{"id": "c1", "url": "/x"}], "model": "ace-step"})),
                "/api/inference/audio/gallery/c1/file" => axum::response::Response::builder().header("content-type", "audio/wav").body(Body::from(vec![1u8, 2, 3, 4])).unwrap(),
                _ => axum::response::Response::builder().status(404).body(Body::empty()).unwrap(),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("load.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'm'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'm')", [&url]).unwrap();
    }
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let post = |path: &str, body: Value| {
        let (app, gm, path) = (app.clone(), gm.clone(), path.to_string());
        async move {
            let req = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, gm).body(Body::from(body.to_string())).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let st = resp.status();
            (st, serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null))
        }
    };
    let get = |path: String| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let req = Request::builder().uri(path).header(header::COOKIE, gm).body(Body::empty()).unwrap();
            serde_json::from_slice::<Value>(&to_bytes(app.oneshot(req).await.unwrap().into_body(), 1 << 20).await.unwrap()).unwrap_or(Value::Null)
        }
    };
    {
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary) VALUES (501, 1, 'location', 'The Moonlit Hollow', 'A damp forest clearing where the hunters meet. Silver light pours through the canopy. Wolves are heard far off.')", []).unwrap();
        db.execute("INSERT INTO game_sessions (id, world_id, session_num, title, summary) VALUES (601, 1, 3, 'The Hunt Begins', 'The party tracked the beast to its lair and barely escaped.')", []).unwrap();
    }
    let cat = get("/api/ai/unsloth/audio/catalog".into()).await;
    assert_eq!(cat["models"].as_array().unwrap().len(), 2, "{cat}");
    assert!(cat["models"][0].get("huge").is_none(), "nested blobs are left out: {cat}");
    assert_eq!(cat["voices"][0]["id"], "v1");

    let l = get("/api/ai/unsloth/audio/lookup?q=hollow".into()).await;
    assert!(l["results"].as_array().unwrap().iter().any(|r| r["kind"] == "entity" && r["id"] == 501), "{l}");
    let l = get("/api/ai/unsloth/audio/lookup?q=hunt".into()).await;
    assert!(l["results"].as_array().unwrap().iter().any(|r| r["kind"] == "session" && r["id"] == 601), "{l}");

    // text from the world, as editable starting points
    let c = get("/api/ai/unsloth/audio/context?kind=entity&id=501".into()).await;
    assert!(c["music_prompt"].as_str().unwrap().contains("The Moonlit Hollow") && c["music_prompt"].as_str().unwrap().contains("ambient"), "{c}");
    assert!(c["video_prompt"].as_str().unwrap().contains("Moonlit Hollow"), "{c}");
    let c = get("/api/ai/unsloth/audio/context?kind=session&id=601".into()).await;
    assert!(c["speak"].as_str().unwrap().starts_with("Previously, in The Hunt Begins."), "{c}");
    let c = get("/api/ai/unsloth/audio/context?kind=entity&id=99999".into()).await;
    assert_ne!(c["name"], "x");

    // bad requests are refused here
    for bad in [json!({"workflow": "separate", "text": "x"}), json!({"workflow": "speak", "text": ""}), json!({"workflow": "clone", "text": "hi"}), json!({"workflow": "music", "text": "x", "duration_s": 9999}), json!({"workflow": "speak", "text": "x", "speed": 9})] {
        let (st, v) = post("/api/ai/unsloth/audio/run", bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {v}");
    }

    let (st, v) = post("/api/ai/unsloth/audio/run", json!({"workflow": "music", "mode": "song", "text": "Atmospheric forest theme", "instrumental": true, "duration_s": 45, "name": "Hollow theme", "evil": "x"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let id = v["id"].as_str().unwrap().to_string();
    let mut state = Value::Null;
    for _ in 0..60 {
        state = get(format!("/api/ai/unsloth/audio/op?id={id}")).await;
        if state["state"] == "done" || state["state"] == "failed" { break; }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(state["state"], "done", "{state}");
    let sent = seen.lock().unwrap().iter().find(|c| c.0 == "/api/inference/audio/run").unwrap().1.clone();
    assert_eq!((sent["workflow"].as_str(), sent["mode"].as_str(), sent["instrumental"].as_bool(), sent["duration_s"].as_f64()), (Some("music"), Some("song"), Some(true), Some(45.0)), "{sent}");
    assert!(sent.get("evil").is_none() && sent.get("name").is_none(), "only allowed keys reach Studio: {sent}");
    // the clip is in the world's library, hidden from players
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let (name, vis, url): (String, i64, String) = db.query_row("SELECT name, visible_to_players, file_url FROM audio_clips WHERE world_id=1 ORDER BY id DESC LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!((name.as_str(), vis), ("Hollow theme", 0));
    assert!(dir.path().join("uploads").join(url.trim_start_matches("/uploads/")).exists(), "{url}");

    // a clone needs a saved voice and sends it as the reference
    let (st, v) = post("/api/ai/unsloth/audio/run", json!({"workflow": "clone", "text": "Welcome, travellers.", "voice_id": "v1"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let sent = seen.lock().unwrap().iter().filter(|c| c.0 == "/api/inference/audio/run").last().unwrap().1.clone();
    assert_eq!(sent["inputs"]["reference"]["voice_id"], "v1", "{sent}");

    // the Audio page carries the panel (and still renders)
    let req = Request::builder().uri("/audio").header(header::COOKIE, gm.clone()).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let st = resp.status();
    let html = String::from_utf8_lossy(&to_bytes(resp.into_body(), 4 << 20).await.unwrap()).to_string();
    assert!(st.is_success() && html.contains("id=\"sa-card\""), "{st}: {}", &html.chars().take(300).collect::<String>());

    // the Video page can start from the world too
    let req = Request::builder().uri("/video").header(header::COOKIE, gm.clone()).body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let st = resp.status();
    let html = String::from_utf8_lossy(&to_bytes(resp.into_body(), 4 << 20).await.unwrap()).to_string();
    assert!(st.is_success() && html.contains("ai-video-pick"), "{st}");

    // not for players
    let req = Request::builder().uri("/api/ai/unsloth/audio/catalog").body(Body::empty()).unwrap();
    assert_ne!(app.oneshot(req).await.unwrap().status(), StatusCode::OK);
}
