//! The post-session pipeline end to end with the REAL durable recap job (one test: the gateway's job runner keeps one configuration per process).
mod common;
use axum::body::{to_bytes, Body};
use axum::response::Response;
use common::*;
use serde_json::{json, Value};

#[tokio::test]
async fn the_pipeline_runs_the_real_recap_job_to_the_end() {
    std::env::set_var("ND_PIPELINE_POLL_MS", "20");
    let t = start("lpr.db").await;
    let router = axum::Router::new().fallback(move |req: axum::extract::Request| async move {
        let path = req.uri().path().to_string();
        let bytes = to_bytes(req.into_body(), 1 << 24).await.unwrap_or_default();
        let j = |v: Value| Response::builder().status(200).header("content-type", "application/json").body(Body::from(v.to_string())).unwrap();
        if path.ends_with("/models") {
            return j(json!({"data": [{"id": "qwen-test"}]}));
        }
        if path.ends_with("/chat/completions") {
            let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            let text = "The party met at the gate and planned an ambush.";
            if v["stream"] == json!(true) {
                let body = format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}}]}));
                return Response::builder().status(200).header("content-type", "text/event-stream").body(Body::from(body)).unwrap();
            }
            return j(json!({"choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]}));
        }
        Response::builder().status(404).body(Body::empty()).unwrap()
    });
    point_ai_at(&t, &mock_studio(router).await);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO game_sessions (id, world_id, session_num, title) VALUES (901, 1, 7, 'The gate')", []).unwrap();
    for (i, text) in ["The gate opened.", "the  gate opened.", "Then we ran."].iter().enumerate() {
        db.execute("INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, started_at_ms, duration_ms, status, text, created_at, updated_at) VALUES (1, 901, '0123456789abcdef0123456789abcdef', ?1, ?2, 60000, 'done', ?3, 1, 1)", rusqlite::params![i as i64, i as i64 * 60_000, text]).unwrap();
    }
    let (s, _, b) = send(&t.app, "POST", "/api/sessions/901/live/pipeline", &t.gm, Some(json!({"recap": true})), &[]).await;
    assert_eq!(s, 200, "{b}");
    let start = std::time::Instant::now();
    let v = loop {
        let (_, _, b) = send(&t.app, "GET", "/api/sessions/901/live/pipeline", &t.gm, None, &[]).await;
        let v: Value = serde_json::from_str(&b).unwrap();
        if v["run"]["status"] != "running" || start.elapsed().as_secs() > 60 {
            break v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(v["run"]["status"], "done", "{v}");
    let (purpose, transcript, status, result): (String, String, String, Option<String>) = db
        .query_row("SELECT purpose, COALESCE(transcript, ''), COALESCE(status, ''), recap FROM audio_jobs WHERE game_session_id = 901", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap();
    assert_eq!(purpose, "session_recap");
    assert_eq!(status, "done", "{result:?}");
    assert_eq!(transcript.matches("gate opened").count(), 1, "the job read the cleaned text: {transcript}");
    let result = result.unwrap_or_default();
    let dump: String = db.query_row("SELECT json_object('status', status, 'error', error, 'recap', recap) FROM audio_jobs WHERE game_session_id = 901", [], |r| r.get(0)).unwrap_or_default();
    assert!(result.contains("ambush"), "{dump}");
}
