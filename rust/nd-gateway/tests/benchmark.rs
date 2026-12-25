//! (SM-25, LM-23) The benchmark against a mock Studio: every case gives a line, the figures are read through the relay, and the database it is pointed at is
//! never written.
mod common;
use axum::body::{to_bytes, Body};
use serde_json::{json, Value};

/// A model that does well at some cases and badly at others
fn answer(body: &Value) -> Value {
    let all = body["messages"].as_array().map(|a| a.iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let schema = body["response_format"].to_string();
    if !body["tools"].is_null() {
        let calls = body["messages"].as_array().unwrap().iter().filter(|m| m["role"] == "tool").count();
        let (name, args) = if calls == 0 { ("search_entities", json!({"query": "harbour"})) } else { ("finish", json!({"answer": "The Guild."})) };
        return json!({"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": name, "arguments": args.to_string()}}]});
    }
    let text = if schema.contains("\"action\"") {
        if all.contains("draft a note") && !all.contains("Staged as draft") {
            json!({"reasoning": "r", "action": "stage", "args": {"kind": "entity", "action": "create", "payload": {"kind": "note", "name": "Harbour ruler", "summary": "s", "body": "b"}}}).to_string()
        } else {
            json!({"reasoning": "r", "action": "finish", "args": {"answer": "Done."}}).to_string()
        }
    } else if schema.contains("\"findings\"") {
        json!({"findings": [{"severity": "low", "kind": "timeline", "title": "Two dates", "quote_a": "built in the year 1201", "quote_b": "built in the year 1450"}]}).to_string()
    } else if body["messages"].to_string().contains("data:image/") {
        "Red.".to_string()
    } else if all.contains("40 rows") {
        "Here it is.\n\n```nd-file pdf Blank table\n| A |\n|---|\n|  |\n```".to_string()
    } else {
        "Harbour Company is run by the Iron Guild [S1].".to_string()
    };
    json!({"role": "assistant", "content": text})
}

async fn mock() -> String {
    let router = axum::Router::new().fallback(axum::routing::any(|req: axum::extract::Request| async move {
        let reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
        let path = req.uri().path().to_string();
        if path == "/api/inference/status" {
            return reply(json!({"active_model": "qwen-test", "context_length": 32768, "is_vision": true}));
        }
        if path.ends_with("/models") {
            return reply(json!({"data": [{"id": "qwen-test"}]}));
        }
        let body: Value = serde_json::from_slice(&to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null);
        let message = answer(&body);
        let timings = json!({"prompt_n": 100, "cache_n": 900, "predicted_n": 20, "prompt_ms": 1000.0, "predicted_ms": 1000.0});
        if body["stream"] != true {
            return reply(json!({"choices": [{"message": message, "finish_reason": "stop"}], "timings": timings}));
        }
        let data = format!("data: {}\n\ndata: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"reasoning_content": "hmm"}}]}),
            json!({"choices": [{"delta": {"content": message["content"]}, "finish_reason": "stop"}], "timings": timings}));
        axum::response::Response::builder().header("content-type", "text/event-stream").body(Body::from(data)).unwrap()
    }));
    common::mock_studio(router).await
}

#[tokio::test]
async fn every_case_gives_a_line_and_the_world_is_not_written() {
    let t = common::start("bench_source").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    for (i, kind) in ["organization", "organization", "creature"].iter().enumerate() {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, 's', 'The harbour is held by the Iron Guild.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')",
            rusqlite::params![900 + i as i64, kind, format!("Harbour Company {i}")]).unwrap();
    }
    let counts = |db: &rusqlite::Connection| -> Vec<i64> {
        ["entities", "users", "ai_projects", "ai_project_chats", "ai_project_changes", "ai_project_jobs", "app_settings", "ai_made_files"].iter()
            .map(|t| db.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0)).unwrap_or(-1)).collect()
    };
    let url_before: Option<String> = db.query_row("SELECT llm_url FROM app_settings LIMIT 1", [], |r| r.get(0)).unwrap_or(None);
    let before = counts(&db);
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let options = nd_gateway::bench::Options { db: t.cfg.db_path.clone(), url: Some(mock().await), key: Some("k".into()), model: Some("qwen-test".into()), runs: 1,
        static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), case_seconds: 60, ..Default::default() };
    let lines = nd_gateway::bench::run(&options, &|l| println!("{}", l.text())).await.unwrap();
    assert_eq!(lines.len(), nd_gateway::bench::CASES.len());
    let of = |n: usize| lines.iter().find(|l| l.case == n).unwrap();
    for n in [1, 2, 3, 8, 10, 11, 12, 14, 15] {
        assert_eq!(of(n).passed, Some(true), "{}", of(n).text());
    }
    // the mock drafts nothing for these, and says so rather than passing them
    for n in [4, 6, 13] {
        assert_eq!(of(n).passed, Some(false), "{}", of(n).text());
    }
    assert!(of(1).requests >= 1 && of(1).reused_tokens == Some(900) && of(1).thinking_chars == 3, "{}", of(1).text());
    assert_eq!(of(1).prompt_speed, Some(100.0));
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    assert_eq!(counts(&db), before, "nothing was written to the database");
    assert_eq!(db.query_row("SELECT llm_url FROM app_settings LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).unwrap_or(None), url_before);
}

#[test]
fn the_command_line_is_checked() {
    let p = |a: &[&str]| nd_gateway::bench::parse(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let o = p(&["--db", "/tmp/x.db", "--cases", "1,12", "--light", "auto", "--runs", "3"]).unwrap();
    assert_eq!((o.cases.clone(), o.light.as_str(), o.runs), (vec![1, 12], "", 3));
    for bad in [&["--cases", "1"][..], &["--db"], &["--db", "x", "--cases", "99"], &["--db", "x", "--light", "huge"], &["--db", "x", "--write", "yes"]] {
        assert!(p(bad).is_err(), "{bad:?}");
    }
}

#[tokio::test]
async fn a_run_writes_nothing_into_the_static_folder() {
    let t = common::start("bench_static").await;
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let statics = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(statics.path().join("maps")).unwrap();
    // large enough that the server's start-up would make a thumbnail of it (a small one: quick to encode in a debug build)
    image::DynamicImage::new_rgb8(600, 40).save(statics.path().join("maps/city.png")).unwrap();
    let options = nd_gateway::bench::Options { db: t.cfg.db_path.clone(), url: Some(mock().await), key: Some("k".into()), model: Some("qwen-test".into()), runs: 1,
        cases: vec![1], static_dir: statics.path().to_path_buf(), templates_dir: repo.join("assets/templates"), case_seconds: 60, ..Default::default() };
    nd_gateway::bench::run(&options, &|_| {}).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let files: Vec<_> = std::fs::read_dir(statics.path().join("maps")).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(files, ["city.png"]);
}
