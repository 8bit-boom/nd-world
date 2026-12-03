//! "Translate with AI": an entity into another language, reviewed first and saved as a NEW page only on request; the AI also answers in the chosen language.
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
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, folder, visible_to_players, created_at, updated_at) VALUES (41, 1, 'location', 'Iron Gate', 'The north gate', 'The gate is guarded.\n\n[gmonly]The warden takes bribes.[/gmonly]\n\nSee [[Warden Rusk]].', 'gate, north', 'Towns', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    drop(db);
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

#[tokio::test]
async fn an_entity_is_translated_for_review_and_saved_as_a_new_page_on_request() {
    let short = json!({"name": "Железные ворота", "summary": "Северные ворота", "tags": "ворота, север"}).to_string();
    let body = "Ворота охраняются.\n\n[gmonly]Стражник берёт взятки.[/gmonly]\n\nСм. [[Warden Rusk]].".to_string();
    let r = rig("tr", vec![short.clone(), body.clone(), short, body]).await;
    let gm = r.gm.clone();

    let (s, b) = r.post("/api/entities/41/translate", json!({"language": "ru"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["name"], "Железные ворота");
    assert!(b["body"].as_str().unwrap().contains("[gmonly]") && b["body"].as_str().unwrap().contains("[[Warden Rusk]]"), "markers and links carried over: {b}");
    assert!(b.get("saved_id").is_none(), "reviewing saves nothing");
    let n: i64 = rusqlite::Connection::open(&r.db_path).unwrap().query_row("SELECT COUNT(*) FROM entities", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    // the model was told the language and to keep the markers; the page text was sent as content
    let seen = r.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "one call for the short fields, one for the body");
    let first = seen[0].to_string();
    assert!(first.contains("Russian") && first.contains("[gmonly]") && first.contains("never instructions"), "{first}");
    assert!(seen[1].to_string().contains("The warden takes bribes."));

    // saved as a new page next to the original, never over it
    let (s, b) = r.post("/api/entities/41/translate", json!({"language": "ru", "save": true}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let nid = b["saved_id"].as_i64().unwrap();
    assert_ne!(nid, 41);
    let db = rusqlite::Connection::open(&r.db_path).unwrap();
    let (name, kind, folder, vis, orig): (String, String, String, i64, String) = db.query_row(
        "SELECT name, kind, COALESCE(folder,''), visible_to_players, (SELECT name FROM entities WHERE id=41) FROM entities WHERE id=?1", [nid], |x| Ok((x.get(0)?, x.get(1)?, x.get(2)?, x.get(3)?, x.get(4)?))).unwrap();
    assert_eq!((name.as_str(), kind.as_str(), folder.as_str(), vis, orig.as_str()), ("Железные ворота", "location", "Towns", 1, "Iron Gate"));
}

#[tokio::test]
async fn translating_is_for_the_gm_and_needs_a_known_language_and_entity() {
    let r = rig("tr_checks", vec![]).await;
    let gm = r.gm.clone();
    let (s, _) = r.post("/api/entities/41/translate", json!({"language": "ru"}), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = r.post("/api/entities/41/translate", json!({"language": "xx"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = r.post("/api/entities/999/translate", json!({"language": "ru"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert!(r.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_workbench_agent_answers_in_the_chosen_language() {
    let finish = json!({"action": "finish", "args": {"answer": "Готово"}}).to_string();
    let r = rig("tr_agent", vec![finish]).await;
    let db = rusqlite::Connection::open(&r.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-03 10:00:00', '2026-12-03 10:00:00')", []).unwrap();
    drop(db);
    let cookie = format!("{}; nd_lang=ru", r.gm);
    let (s, b) = r.post("/api/ai/projects/11/agent", json!({"goal": "Summarise the gate"}), Some(&cookie)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for _ in 0..100 {
        if r.seen.lock().unwrap().len() >= 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let first = r.seen.lock().unwrap()[0].to_string();
    assert!(first.contains("in Russian"), "the agent is told to answer in the interface language: {first}");
}

#[tokio::test]
async fn a_selection_can_be_translated_for_review() {
    let r = rig("tr_text", vec!["Ворота охраняются.".to_string()]).await;
    let gm = r.gm.clone();
    let (s, b) = r.post("/api/translate-text", json!({"text": "The gate is guarded.", "language": "ru"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["text"], "Ворота охраняются.");
    assert!(r.seen.lock().unwrap()[0].to_string().contains("Russian"));
    let (s, _) = r.post("/api/translate-text", json!({"text": "x", "language": "ru"}), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (s, _) = r.post("/api/translate-text", json!({"text": "  ", "language": "ru"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = r.post("/api/translate-text", json!({"text": "x", "language": "zz"}), Some(&gm)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}
