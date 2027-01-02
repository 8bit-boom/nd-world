//! The deep investigation shell: its page and the job view it reads. Research runs through the agent's own routes; this covers the gate, the ledger,
//! a question answered from the shell, cancel, and that opening the page starts nothing.
mod common;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A model that asks the GM first, then finishes with a cited report
async fn studio(calls: Arc<AtomicUsize>) -> String {
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let calls = calls.clone();
        async move {
            let reply = |v: Value| axum::response::Response::builder().header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(json!({"data": [{"id": "qwen-test"}]}));
            }
            let n = calls.fetch_add(1, Ordering::SeqCst);
            let text = if n == 0 {
                json!({"action": "ask", "args": {"preface": "One thing first.", "questions": [{"id": "era", "header": "Era", "question": "Which era of the Iron Guild?", "type": "single",
                    "options": [{"label": "Founding", "recommended": true}, {"label": "Now"}]}]}})
            } else if n == 1 {
                json!({"action": "get_entity", "args": {"entity_id": 901}})
            } else {
                json!({"action": "finish", "args": {"answer": "The Iron Guild forges in Saltmere [E901]."}})
            };
            reply(json!({"choices": [{"message": {"content": text.to_string()}}]}))
        }
    }));
    common::mock_studio(router).await
}

async fn call(t: &common::TestApp, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, cookie, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn wait(t: &common::TestApp, job: i64, want: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..600 {
        last = call(t, "GET", &format!("/api/ai/projects/11/jobs/{job}"), &t.gm, None).await.1;
        if last["job"]["status"] == want {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("never {want}: {last}");
}

#[tokio::test]
async fn an_investigation_is_followed_answered_and_read_with_its_ledger() {
    let calls = Arc::new(AtomicUsize::new(0));
    let url = studio(calls.clone()).await;
    let t = common::start("investigate_flow").await;
    common::point_ai_at(&t, &url);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 'Smiths of Saltmere.', 'The Iron Guild forges in Saltmere.', 0, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
    db.execute("INSERT INTO ai_project_sources (world_id, project_id, kind, ref, title, included, pinned, status, full_text, excerpt) VALUES (1, 11, 'entity', '901', 'Iron Guild', 1, 1, 'live', 'The Iron Guild forges in Saltmere.', 'The Iron Guild forges in Saltmere.')", []).unwrap();

    // the page starts nothing
    let (s, page) = call(&t, "GET", "/workbench/investigate?project=11", &t.gm, None).await;
    assert_eq!(s, 200);
    assert!(page.as_str().unwrap().contains("workbench-investigate.js"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(db.query_row("SELECT COUNT(*) FROM ai_project_jobs", [], |r| r.get::<_, i64>(0)).unwrap(), 0);

    let (s, started) = call(&t, "POST", "/api/ai/projects/11/agent", &t.gm, Some(json!({"goal": "What does the Iron Guild forge?", "intent": "facts"}))).await;
    assert_eq!(s, 200, "{started}");
    let job = started["job_id"].as_i64().unwrap();
    let view = wait(&t, job, "waiting").await;
    assert_eq!(view["ask"]["questions"][0]["id"], "era", "{view}");
    assert!(view["job"]["result"].get("state").is_none(), "{view}");
    // the waiting question leads to the shell, where it can be answered
    let (_, asks) = call(&t, "GET", "/api/ai/asks", &t.gm, None).await;
    assert_eq!(asks["asks"][0]["url"], format!("/workbench/investigate?project=11&job={job}"), "{asks}");
    let (s, b) = call(&t, "POST", &format!("/api/ai/projects/11/jobs/{job}/answer"), &t.gm, Some(json!({"answers": [{"id": "era", "choices": ["Now"]}]}))).await;
    assert_eq!(s, 200, "{b}");
    let view = wait(&t, job, "completed").await;
    assert!(view["ask"].is_null(), "{view}");
    assert!(view["report"].as_str().unwrap().contains("[E901]"), "{view}");
    assert!(view["ledger"].as_array().unwrap().iter().any(|l| l["source"] == "entity:901" && l["visibility"] == "gm"), "{view}");

    // cancel keeps the run readable
    calls.store(0, Ordering::SeqCst);
    let (_, started) = call(&t, "POST", "/api/ai/projects/11/agent", &t.gm, Some(json!({"goal": "Again"}))).await;
    let job2 = started["job_id"].as_i64().unwrap();
    wait(&t, job2, "waiting").await;
    let (s, _) = call(&t, "POST", &format!("/api/ai/projects/11/jobs/{job2}/cancel"), &t.gm, Some(json!({}))).await;
    assert_eq!(s, 200);
    let view = call(&t, "GET", &format!("/api/ai/projects/11/jobs/{job2}"), &t.gm, None).await.1;
    assert_eq!((&view["job"]["status"], &view["ask"]), (&json!("cancelled"), &Value::Null), "{view}");

    // gates: players and helpers get neither the page nor a run; other projects, worlds and job kinds are not found
    common::add_user(&t, 41, "helper@example.test", "assistant");
    common::add_user(&t, 42, "player@example.test", "player");
    for email in ["helper@example.test", "player@example.test"] {
        let cookie = common::login(&t, email, &format!("pw-{email}")).await;
        for path in ["/workbench/investigate?project=11".to_string(), format!("/api/ai/projects/11/jobs/{job}")] {
            let (s, b) = call(&t, "GET", &path, &cookie, None).await;
            assert!(s == 403 || s == 401, "{email} {path}: {s}");
            assert!(!b.to_string().contains("Iron Guild"), "{email} {path}");
        }
    }
    let (s, _) = call(&t, "GET", &format!("/api/ai/projects/11/jobs/{job}"), "", None).await;
    assert!(s == 401 || s == 403, "{s}");
    db.execute("INSERT INTO worlds (id, slug, name) VALUES (2, 'other', 'Other')", []).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes) VALUES (12, 1, 'Q', ''), (22, 2, 'R', '')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (id, world_id, project_id, playbook, status, plan_json, result_json) VALUES (500, 1, 11, 'deep_audit', 'completed', '[]', '{}')", []).unwrap();
    for path in [format!("/api/ai/projects/12/jobs/{job}"), format!("/api/ai/projects/22/jobs/{job}"), "/api/ai/projects/11/jobs/500".into(), "/api/ai/projects/11/jobs/9999".into()] {
        let (s, b) = call(&t, "GET", &path, &t.gm, None).await;
        assert_eq!(s, 404, "{path}: {b}");
    }
}
