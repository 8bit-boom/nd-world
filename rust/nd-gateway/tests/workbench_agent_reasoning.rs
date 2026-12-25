//! (LM-20) The agent gives a Qwen3.6, 3.8 or Qwen4 model its own earlier reasoning back within one run; no other model, not the visible log, and not a
//! server that refuses it.
mod common;
use axum::body::{to_bytes, Body};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// (every request, the finished job). `refuses`: the server answers 400 to a request whose messages carry `reasoning_content`.
async fn run(name: &str, model: &'static str, think: &str, refuses: bool) -> (Vec<Value>, Value) {
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let s2 = seen.clone();
    let mock = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s2.clone();
        async move {
            let reply = |status: u16, kind: &str, v: String| axum::response::Response::builder().status(status).header("content-type", kind.to_string()).body(Body::from(v)).unwrap();
            let path = req.uri().path().to_string();
            if path == "/api/inference/status" {
                return reply(200, "application/json", json!({"active_model": model, "context_length": 65536}).to_string());
            }
            if path.ends_with("/models") {
                return reply(200, "application/json", json!({"data": [{"id": model}]}).to_string());
            }
            let body: Value = serde_json::from_slice(&to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
            s.lock().unwrap().push(body.clone());
            let messages = body["messages"].as_array().cloned().unwrap_or_default();
            if refuses && messages.iter().any(|m| m.get("reasoning_content").is_some()) {
                return reply(400, "application/json", json!({"error": {"message": "unknown field reasoning_content"}}).to_string());
            }
            let step = messages.iter().filter(|m| m["role"] == "assistant").count() + 1;
            let call = if step < 3 {
                json!({"reasoning": "look", "action": "search_entities", "args": {"query": format!("harbour {step}")}})
            } else {
                json!({"reasoning": "done", "action": "finish", "args": {"answer": "Done."}})
            }.to_string();
            let thought = format!("SECRET THOUGHT {step}");
            if body["stream"] == true {
                let data = format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"reasoning_content": thought}}]}), json!({"choices": [{"delta": {"content": call}, "finish_reason": "stop"}]}));
                return reply(200, "text/event-stream", data);
            }
            reply(200, "application/json", json!({"choices": [{"message": {"content": call, "reasoning_content": thought}, "finish_reason": "stop"}]}).to_string())
        }
    }));
    let url = common::mock_studio(mock).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE app_settings SET llm_model = ?1", [model]).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let send = |method: &'static str, path: &'static str, body: Option<Value>| {
        let t = &t;
        async move {
            let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
            assert!(status.is_success(), "{path}: {status} {text}");
            serde_json::from_str::<Value>(&text).unwrap()
        }
    };
    let jid = send("POST", "/api/ai/projects/11/agent", Some(json!({"goal": "Who rules the harbour?", "think": think, "max_steps": 6}))).await["job_id"].as_i64().unwrap();
    for _ in 0..400 {
        let jobs = send("GET", "/api/ai/projects/11/jobs", None).await;
        if let Some(j) = jobs["jobs"].as_array().unwrap().iter().find(|j| j["id"] == jid && j["status"] != "running") {
            let requests = seen.lock().unwrap().clone();
            return (requests, j.clone());
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    panic!("job never finished");
}

fn reasoning(request: &Value) -> Vec<String> {
    request["messages"].as_array().unwrap().iter().filter_map(|m| m["reasoning_content"].as_str().map(str::to_string)).collect()
}

#[tokio::test]
async fn qwen4_and_qwen36_get_their_reasoning_back_and_the_log_never_shows_it() {
    for (db, model) in [("reasoning_qwen4", "unsloth/Qwen4-35B-A3B-GGUF"), ("reasoning_qwen36", "unsloth/Qwen3.6-27B-GGUF")] {
        let (sent, job) = run(db, model, "medium", false).await;
        assert_eq!(job["status"], "completed", "{job}");
        assert_eq!(sent.len(), 3);
        assert_eq!(reasoning(&sent[2]), ["SECRET THOUGHT 1", "SECRET THOUGHT 2"], "{model}");
        assert!(sent.iter().all(|r| r["chat_template_kwargs"]["preserve_thinking"] == true), "{model}: the template is told to keep it");
        // each later request starts with the one before it, so the server can reuse what it read
        let before = sent[1]["messages"].as_array().unwrap();
        assert_eq!(&sent[2]["messages"].as_array().unwrap()[..before.len()], &before[..]);
        assert!(!job["result"]["log"].to_string().contains("SECRET THOUGHT"), "{job}");
    }
}

#[tokio::test]
async fn other_models_and_a_run_without_thinking_get_none() {
    for (db, model, think) in [("reasoning_qwen35", "unsloth/Qwen3.5-27B-GGUF", "medium"), ("reasoning_inkling", "unsloth/Inkling-2-Mini-GGUF", "medium"), ("reasoning_off", "unsloth/Qwen3.6-35B-A3B-GGUF", "off")] {
        let (sent, job) = run(db, model, think, false).await;
        assert_eq!(job["status"], "completed", "{job}");
        assert!(sent.iter().all(|r| reasoning(r).is_empty()), "{model}");
        assert!(sent.iter().all(|r| r["chat_template_kwargs"].get("preserve_thinking").is_none()), "{model}");
    }
}

#[tokio::test]
async fn a_server_that_refuses_it_is_asked_without_and_no_step_is_lost() {
    let (sent, job) = run("reasoning_refused", "unsloth/Qwen3.8-27B-GGUF", "medium", true).await;
    assert_eq!(job["status"], "completed", "{job}");
    let with: Vec<usize> = sent.iter().map(|r| reasoning(r).len()).collect();
    assert_eq!(with, [0, 1, 0, 0], "refused once, then never sent again");
    assert_eq!(job["result"]["done"], 3, "{job}");
    // the schema was not given up for it
    assert!(sent[2]["response_format"]["json_schema"]["schema"]["oneOf"].is_array());
    // ... nor the thinking
    assert!(sent.iter().all(|r| r["chat_template_kwargs"]["enable_thinking"] == true), "{sent:?}");
}
