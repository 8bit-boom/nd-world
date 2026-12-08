//! Input or output bigger than the window is handled in parts: a cut-off answer is continued (seam trimmed, only while it was cut by the length limit), and a prompt
//! bigger than the window is condensed (older turns into a digest, a huge text read in parts) before it is sent. Either can be turned off per request.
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
async fn long_answers_are_continued_and_long_prompts_are_read_in_parts() {
    std::env::set_var("LLM_CONTEXT_TOKENS", "8192");
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(vec![]));
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
        let seen = s2.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            seen.lock().unwrap().push(v.clone());
            let msgs = v["messages"].as_array().cloned().unwrap_or_default();
            let system = msgs.first().and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
            let last = msgs.last().and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
            if system.contains("You condense ONE PART") {
                return axum::response::Response::builder().header("content-type", "application/json")
                    .body(Body::from(json!({"choices": [{"message": {"role": "assistant", "content": "the key fact of this part"}, "finish_reason": "stop"}]}).to_string())).unwrap();
            }
            let text = if last.starts_with("Continue exactly") { sse("The guard lowered his spear and said nothing at all. Then he stepped aside.", Some("stop")) }
                else if last.contains("LONGANSWER") { sse("The party reached the gate. The guard lowered his spear and said nothing at all.", Some("length")) }
                else { sse("ok", Some("stop")) };
            axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from(text)).unwrap()
        }
    }));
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
        db_path: dir.path().join("lio.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let url = format!("http://127.0.0.1:{port}");
    if db.execute("UPDATE app_settings SET llm_url = ?1, llm_api_key = 'k', llm_model = 'qwen-test'", [&url]).unwrap() == 0 {
        db.execute("INSERT INTO app_settings (llm_url, llm_api_key, llm_model) VALUES (?1, 'k', 'qwen-test')", [&url]).unwrap();
    }
    drop(db);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();

    // the answer text, notes and the requests the model saw
    let ask = |body: Value| {
        let (app, gm, seen) = (app.clone(), gm.clone(), seen.clone());
        async move {
            seen.lock().unwrap().clear();
            let mut b = json!({"system": "", "model": "qwen-test", "surface": "chat", "think": false});
            for (k, v) in body.as_object().unwrap() { b[k] = v.clone(); }
            let req = Request::builder().method("POST").uri("/api/ai/stream").header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, &gm).body(Body::from(b.to_string())).unwrap();
            let resp = app.oneshot(req).await.unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let raw = String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 22).await.unwrap()).to_string();
            let (mut text, mut notes) = (String::new(), vec![]);
            for line in raw.lines().filter_map(|l| l.strip_prefix("data: ")) {
                if let Ok(v) = serde_json::from_str::<Value>(line) {
                    if let Some(t) = v["token"].as_str() { text.push_str(t); }
                    if let Some(n) = v["note"].as_str() { notes.push(n.to_string()); }
                }
            }
            (text, notes, seen.lock().unwrap().iter().filter(|c| c.get("messages").is_some()).cloned().collect::<Vec<Value>>())
        }
    };

    // ── long OUTPUT: cut by the length limit -> continued, the repeated sentence not printed twice
    let (text, notes, calls) = ask(json!({"messages": [{"role": "user", "content": "LONGANSWER please"}]})).await;
    assert_eq!(text, "The party reached the gate. The guard lowered his spear and said nothing at all. Then he stepped aside.", "{text}");
    assert!(notes.iter().any(|n| n.contains("continuing automatically")), "{notes:?}");
    assert_eq!(calls.len(), 2, "{calls:?}");
    let second = calls[1]["messages"].as_array().unwrap();
    assert_eq!(second[second.len() - 2]["role"], "assistant", "the first half goes back to the model: {second:?}");
    assert_eq!(calls[1]["chat_template_kwargs"]["enable_thinking"], false, "the continuation spends no budget on thinking");
    // not cut (finish = stop): one request; and opted out: one request
    let (_, _, calls) = ask(json!({"messages": [{"role": "user", "content": "hello"}]})).await;
    assert_eq!(calls.len(), 1);
    let (text, _, calls) = ask(json!({"messages": [{"role": "user", "content": "LONGANSWER please"}], "continue_rounds": 0})).await;
    assert_eq!((calls.len(), text.as_str()), (1, "The party reached the gate. The guard lowered his spear and said nothing at all."));

    // ── long INPUT: a document far over the window is read in parts and replaced by their extracts
    let doc = format!("{}\nWhat did the guard say?", "The long chronicle goes on and on about the harvest and the roads. ".repeat(900));
    let (_, notes, calls) = ask(json!({"messages": [{"role": "user", "content": doc.clone()}]})).await;
    let extractions = calls.iter().filter(|c| c["messages"][0]["content"].as_str().unwrap_or("").contains("You condense ONE PART")).count();
    assert!(extractions >= 2, "the document was read in several parts: {extractions} / {}", calls.len());
    assert!(notes.iter().any(|n| n.contains("reading part")), "{notes:?}");
    let last = calls.last().unwrap()["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().to_string();
    assert!(last.contains("Condensed from a longer text") && last.contains("the key fact of this part") && last.contains("What did the guard say?"), "{last}");
    assert!(last.chars().count() < doc.chars().count() / 3, "the prompt the model finally got is far smaller ({} vs {})", last.chars().count(), doc.chars().count());
    // opted out: sent whole
    let (_, _, calls) = ask(json!({"messages": [{"role": "user", "content": doc.clone()}], "auto_chunk": false})).await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap().chars().count(), doc.chars().count());

    // ── a long conversation: older turns become a digest in the system prompt, the newest stay
    let mut msgs = vec![];
    for i in 0..30 { msgs.push(json!({"role": "user", "content": format!("Question number {i} {}", "word ".repeat(300))})); msgs.push(json!({"role": "assistant", "content": format!("Answer number {i} {}", "text ".repeat(300))})); }
    msgs.push(json!({"role": "user", "content": "And the last question?"}));
    let (_, notes, calls) = ask(json!({"messages": msgs})).await;
    let sent = calls.last().unwrap();
    assert!(sent["messages"][0]["content"].as_str().unwrap().contains("EARLIER IN THIS CONVERSATION"), "{}", sent["messages"][0]);
    assert_eq!(sent["messages"].as_array().unwrap().last().unwrap()["content"], "And the last question?");
    assert!(notes.iter().any(|n| n.contains("older messages condensed")), "{notes:?}");
}
