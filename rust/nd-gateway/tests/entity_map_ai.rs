//! "Make a map with AI": a Location's words and pictures become a room-graph spec for the Map Maker studio.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

struct Rig {
    app: axum::Router,
    gm: String,
    db_path: std::path::PathBuf,
    seen: Arc<Mutex<Vec<Value>>>,
    _dir: tempfile::TempDir,
}

async fn rig(name: &str, replies: Vec<String>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let queue = Arc::new(Mutex::new(std::collections::VecDeque::from(replies)));
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let (q2, s2) = (queue.clone(), seen.clone());
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let (q, s) = (q2.clone(), s2.clone());
        async move {
            if req.uri().path().ends_with("/models") {
                return axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(json!({"data": [{"id": "m"}]}).to_string())).unwrap();
            }
            let body = to_bytes(req.into_body(), 8 << 20).await.unwrap();
            s.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
            let next = q.lock().unwrap().pop_front().unwrap_or_default();
            axum::response::Response::builder().header("content-type", "application/json")
                .body(axum::body::Body::from(json!({"choices": [{"message": {"role": "assistant", "content": next}}]}).to_string())).unwrap()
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
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'm'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'm')", [&url]).unwrap();
    }
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, folder, image_url, visible_to_players, created_at, updated_at) VALUES (41, 1, 'location', 'Iron Gate', 'The north gate', 'The gate is guarded by wardens. Beyond it: a flooded cellar.\n\n![The gate at dawn](/uploads/gate.png)', 'gate, north', 'Towns', '/uploads/gate.png', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    drop(db);
    std::fs::create_dir_all(dir.path().join("uploads")).unwrap();
    image::RgbImage::from_pixel(64, 48, image::Rgb([30, 90, 160])).save(dir.path().join("uploads/gate.png")).unwrap();
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    Rig { app, gm, db_path: cfg.db_path.clone(), seen, _dir: dir }
}

impl Rig {
    async fn post(&self, path: &str, body: Value, cookie: Option<&str>) -> (StatusCode, Value) {
        let mut b = Request::builder().method("POST").uri(path).header(header::CONTENT_TYPE, "application/json");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        let resp = self.app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let (parts, body) = resp.into_parts();
        let text = String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string();
        (parts.status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

const SPEC: &str = r#"{"name":"Iron Gate","floors":[{"name":"Ground","rooms":[{"id":"gate","name":"Gatehouse","w":8,"h":6,"kind":"room","lit":true},{"id":"yard","name":"Yard","w":10,"h":8,"kind":"area","lit":true}],"links":[{"a":"gate","b":"yard","kind":"door"}]}]}"#;

#[tokio::test]
async fn a_locations_words_and_pictures_become_a_map_spec() {
    let r = rig("mapai", vec![format!("Here you go:\n```json\n{SPEC}\n```"), SPEC.to_string(), SPEC.to_string()]).await;
    let gm = r.gm.clone();
    let (s, b) = r.post("/api/entities/41/map-spec", json!({"instructions": "make the cellar flooded", "floors": 2, "use_images": true}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["spec"]["floors"][0]["rooms"][0]["id"], "gate");
    assert_eq!(b["pictures_found"], 1);
    assert_eq!(b["pictures_sent"], 1, "the picture went to the model");
    let seen = r.seen.lock().unwrap().clone();
    let req = seen[0].to_string();
    assert!(req.contains("Iron Gate") && req.contains("flooded cellar") && req.contains("make the cellar flooded") && req.contains("2 floor(s)"), "{req}");
    assert!(req.contains("data:image/jpeg;base64,"), "the picture is attached: {}", req.chars().take(300).collect::<String>());
    assert!(req.contains("room graph"), "the studio's schema prompt is used");

    // without pictures: words only
    let (_, b) = r.post("/api/entities/41/map-spec", json!({}), Some(&gm)).await;
    assert_eq!(b["pictures_sent"], 0);
    assert!(!r.seen.lock().unwrap()[1].to_string().contains("data:image"));

    // the studio refused a spec: the complaint goes back with the previous answer
    let (s, b) = r.post("/api/entities/41/map-spec", json!({"previous_spec": {"name": "x", "floors": []}, "complaint": "room 'yard' is not reachable"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let third = r.seen.lock().unwrap()[2].to_string();
    assert!(third.contains("not reachable") && third.contains("corrected JSON"), "{third}");
}

#[tokio::test]
async fn map_specs_are_for_the_gm_and_must_be_usable() {
    let r = rig("mapai_checks", vec!["I cannot draw maps, sorry.".to_string()]).await;
    let gm = r.gm.clone();
    let (s, _) = r.post("/api/entities/41/map-spec", json!({}), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = r.post("/api/entities/999/map-spec", json!({}), Some(&gm)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, b) = r.post("/api/entities/41/map-spec", json!({}), Some(&gm)).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY, "{b}");
    assert!(b["detail"].as_str().unwrap().contains("usable map"));
}

#[tokio::test]
async fn a_map_can_be_revised_and_can_cover_several_places() {
    let r = rig("mapai2", vec![SPEC.to_string(), SPEC.to_string(), SPEC.to_string()]).await;
    let gm = r.gm.clone();
    // a revision: the previous map goes back with the change that is asked for
    let (s, b) = r.post("/api/entities/41/map-spec", json!({"previous_spec": {"name": "Iron Gate", "floors": [{"name": "Ground", "rooms": [{"id": "gate"}]}]}, "refine": "add a secret door from the cellar to the barracks"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let req = r.seen.lock().unwrap()[0].to_string();
    assert!(req.contains("Revise this map as follows") && req.contains("secret door from the cellar") && req.contains("full JSON object"), "{req}");

    // several places: one overview map, every place named
    let (s, b) = r.post("/api/map-spec", json!({"entity_ids": [41, 999], "instructions": "a river runs through", "floors": 1}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let req = r.seen.lock().unwrap()[1].to_string();
    assert!(req.contains("ONE overview map") && req.contains("Iron Gate") && req.contains("a river runs through"), "{req}");
    let (s, _) = r.post("/api/map-spec", json!({"entity_ids": []}), Some(&gm)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = r.post("/api/map-spec", json!({"entity_ids": [999]}), Some(&gm)).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "no such entities");
    let (s, _) = r.post("/api/map-spec", json!({"entity_ids": [41]}), None).await;
    assert!(matches!(s, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN));
}
