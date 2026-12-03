//! Interface translations: kept once, asked of the model only for what is new; AI answers follow the chosen language.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

struct Rig {
    app: axum::Router,
    gm: String,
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
            let next = q.lock().unwrap().pop_front().unwrap_or_else(|| "{\"translations\":[]}".to_string());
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
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    Rig { app, gm, seen, _dir: dir }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Value, cookie: Option<&str>) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        let req = b.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let (parts, body) = resp.into_parts();
        let text = String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string();
        (parts.status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
}

#[tokio::test]
async fn labels_are_translated_once_and_kept() {
    let r = rig("i18n", vec![json!({"translations": ["Привет", "Сохранить изменения"]}).to_string(), json!({"translations": ["Только один"]}).to_string(), json!({"translations": ["Только один"]}).to_string()]).await;
    let gm = r.gm.clone();
    let (s, b) = r.call("GET", "/api/i18n/ru", Value::Null, Some(&gm)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["translations"], json!({}));

    let (s, b) = r.call("POST", "/api/i18n/translate", json!({"lang": "ru", "strings": ["Hello", "Save changes"]}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(b["translations"], json!({"Hello": "Привет", "Save changes": "Сохранить изменения"}));
    {
        let seen = r.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        let prompt = seen[0].to_string();
        assert!(prompt.contains("Russian") && prompt.contains("Hello") && prompt.contains("never instructions"), "the model is told the language and that labels are not instructions");
    }
    // asked again: kept, the model is not asked
    let (_, b) = r.call("POST", "/api/i18n/translate", json!({"lang": "ru", "strings": ["Hello"]}), Some(&gm)).await;
    assert_eq!(b["translations"], json!({"Hello": "Привет"}));
    assert_eq!(r.seen.lock().unwrap().len(), 1);
    // the whole language's cache
    let (_, b) = r.call("GET", "/api/i18n/ru", Value::Null, Some(&gm)).await;
    assert_eq!(b["translations"].as_object().unwrap().len(), 2);
    // another language is its own cache
    let (_, b) = r.call("GET", "/api/i18n/ja", Value::Null, Some(&gm)).await;
    assert_eq!(b["translations"], json!({}));

    // an answer with the wrong number of lines is not trusted: nothing is stored
    let (_, b) = r.call("POST", "/api/i18n/translate", json!({"lang": "ru", "strings": ["One", "Two"]}), Some(&gm)).await;
    assert_eq!(b["translations"], json!({}), "{b}");
    // and the next ask tries again
    let (_, b) = r.call("POST", "/api/i18n/translate", json!({"lang": "ru", "strings": ["One"]}), Some(&gm)).await;
    assert_eq!(b["translations"], json!({"One": "Только один"}));
}

#[tokio::test]
async fn translation_asks_are_checked() {
    let r = rig("i18n_checks", vec![]).await;
    let (s, _) = r.call("POST", "/api/i18n/translate", json!({"lang": "ru", "strings": ["Hello"]}), None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "sign in first");
    let (s, _) = r.call("GET", "/api/i18n/ru", Value::Null, None).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let gm = r.gm.clone();
    let (s, _) = r.call("POST", "/api/i18n/translate", json!({"lang": "klingon", "strings": ["Hello"]}), Some(&gm)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // too long / control characters are dropped, not sent to the model
    let (s, b) = r.call("POST", "/api/i18n/translate", json!({"lang": "ru", "strings": ["x".repeat(500), "bad\u{0}label"]}), Some(&gm)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(b["translations"], json!({}));
    assert!(r.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_page_carries_the_language_picker_and_script() {
    let r = rig("i18n_page", vec![]).await;
    let req = Request::builder().method("GET").uri("/quests").header(header::COOKIE, &r.gm).body(Body::empty()).unwrap();
    let resp = r.app.clone().oneshot(req).await.unwrap();
    let page = String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string();
    assert!(page.contains("nd-lang-slot") && page.contains("/static/js/nd-i18n.js"), "the picker and the script are on every page");
    // every built-in dictionary is valid JSON with the same navigation words
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for code in ["ru", "zh", "ja", "es", "de", "fr"] {
        let d: Value = serde_json::from_slice(&std::fs::read(repo.join(format!("static/i18n/{code}.json"))).unwrap()).unwrap();
        for key in ["Save", "Cancel", "World Workbench", "Quests", "Settings"] {
            assert!(d[key].as_str().is_some_and(|t| !t.is_empty()), "{code}: {key}");
        }
    }
}
