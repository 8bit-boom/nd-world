//! The Settings → System → Studio switches for long answers / long prompts: validated, stored, and used by the chat stream when the request says nothing.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

fn sse(text: &str, finish: Option<&str>) -> String {
    let mut out = format!("data: {}\n\n", json!({"choices": [{"delta": {"content": text}}]}));
    if let Some(f) = finish { out.push_str(&format!("data: {}\n\n", json!({"choices": [{"delta": {}, "finish_reason": f}]}))); }
    out.push_str("data: [DONE]\n\n");
    out
}

#[tokio::test]
async fn settings_switch_continuation_without_a_restart() {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    // the mock always says it was cut off by the length limit
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = s2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            seen.lock().unwrap().push(v);
            axum::response::Response::builder().header("content-type", "text/event-stream")
                .body(Body::from(sse("The party reached the gate and the guard lowered his spear.", Some("length")))).unwrap()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });

    let t = common::start("lios.db").await;
    let cfg = t.cfg.clone();
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'qwen-test'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'qwen-test')", [&url]).unwrap();
    }
    drop(db);
    let app = t.app.clone();
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    let post_prefs = |body: Value| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let req = Request::builder().method("POST").uri("/api/ai/unsloth/prefs").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm).body(Body::from(body.to_string())).unwrap();
            app.oneshot(req).await.unwrap().status()
        }
    };
    let get_prefs = || {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let req = Request::builder().uri("/api/ai/unsloth/prefs").header(header::COOKIE, &gm).body(Body::empty()).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            serde_json::from_slice::<Value>(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap()
        }
    };
    let stream_calls = || {
        let (app, gm, seen) = (app.clone(), gm.clone(), seen.clone());
        async move {
            seen.lock().unwrap().clear();
            let b = json!({"system": "", "model": "qwen-test", "surface": "chat", "think": false, "messages": [{"role": "user", "content": "tell me"}]});
            let req = Request::builder().method("POST").uri("/api/ai/stream").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm).body(Body::from(b.to_string())).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = to_bytes(resp.into_body(), 1 << 22).await.unwrap();
            let n = seen.lock().unwrap().iter().filter(|c| c.get("messages").is_some()).count();
            n
        }
    };

    // saved and read back
    assert_eq!(post_prefs(json!({"long_continue_rounds": "0"})).await, StatusCode::OK);
    assert_eq!(get_prefs().await["long_continue_rounds"], "0");
    assert_eq!(get_prefs().await["long_auto_chunk"], "");
    assert_eq!(post_prefs(json!({"long_auto_chunk": "off"})).await, StatusCode::OK);
    assert_eq!(get_prefs().await["long_auto_chunk"], "off");
    // refused
    assert_eq!(post_prefs(json!({"long_continue_rounds": "9"})).await, StatusCode::BAD_REQUEST);
    assert_eq!(post_prefs(json!({"long_auto_chunk": "maybe"})).await, StatusCode::BAD_REQUEST);
    assert_eq!(get_prefs().await["long_continue_rounds"], "0", "a refused value changes nothing");

    // "Never continue": a cut-off answer reaches the model once
    assert_eq!(stream_calls().await, 1);
    // back to the server default (3 rounds): it is asked to continue
    assert_eq!(post_prefs(json!({"long_continue_rounds": ""})).await, StatusCode::OK);
    assert!(stream_calls().await > 1);
}
