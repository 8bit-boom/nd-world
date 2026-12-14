//! AI-made game statistics for an entity (docs/AI_STATS_AND_QUESTIONS_PLAN.md, D5 to D8).
//!
//! `format.rs` decides where stats live and writes them, `context.rs` assembles what the model reads,
//! `prompt.rs` holds the texts, `run.rs` runs one entity, `check.rs` flags what looks wrong. This file is the
//! HTTP surface: every route is GM-only and world-scoped, and nothing here writes to the world — a draft is
//! applied through a staged change (AQ-18).

pub mod answer;
pub mod bulk;
pub mod check;
pub mod context;
pub mod format;
pub mod prompt;
pub mod run;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

#[derive(Debug)]
enum Route {
    Panel(i64),
    Start(i64),
    Get(i64),
    Stage(i64),
    BulkStart,
    BulkGet(Option<i64>),
    BulkCancel(i64),
    BulkContinue(i64),
    Cancel(i64),
    Retry(i64),
    Answer(i64, bool),
}

fn num(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|n| *n > 0)
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["api", "entities", id, "ai-stats"]) => Some(Route::Panel(num(id)?)),
        ("POST", ["api", "entities", id, "ai-stats"]) => Some(Route::Start(num(id)?)),
        ("GET", ["api", "ai-stats", "runs", rid]) => Some(Route::Get(num(rid)?)),
        ("POST", ["api", "ai-stats", "runs", rid, "cancel"]) => Some(Route::Cancel(num(rid)?)),
        ("POST", ["api", "ai-stats", "runs", rid, "retry"]) => Some(Route::Retry(num(rid)?)),
        ("POST", ["api", "ai-stats", "runs", rid, "answer"]) => Some(Route::Answer(num(rid)?, false)),
        ("POST", ["api", "ai-stats", "runs", rid, "skip"]) => Some(Route::Answer(num(rid)?, true)),
        ("POST", ["api", "ai-stats", "runs", rid, "stage"]) => Some(Route::Stage(num(rid)?)),
        ("POST", ["api", "ai-stats", "bulk"]) => Some(Route::BulkStart),
        ("GET", ["api", "ai-stats", "bulk"]) => Some(Route::BulkGet(None)),
        ("GET", ["api", "ai-stats", "bulk", bid]) => Some(Route::BulkGet(num(bid))),
        ("POST", ["api", "ai-stats", "bulk", bid, "cancel"]) => Some(Route::BulkCancel(num(bid)?)),
        ("POST", ["api", "ai-stats", "bulk", bid, "continue"]) => Some(Route::BulkContinue(num(bid)?)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn body_of(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").body(Body::from(value.to_string())).unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    body_of(status, &json!({"ok": false, "detail": msg}))
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse(&method, uri.path())?;
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 256 * 1024).await {
            Ok(b) => b,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    tokio::task::spawn_blocking(move || blocking(&cfg, route, &method, &uri, &headers, &body)).await.ok()
}

fn blocking(cfg: &Config, route: Route, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, 0, None) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    if !di::actor_is_gm(&db, actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "GM access required");
    }
    if !run::ensure_tables(&db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the stats tables");
    }
    let wid = actor.world_id;
    let input: Value = if body.is_empty() { json!({}) } else { serde_json::from_slice(body).unwrap_or(json!({})) };
    match route {
        Route::Panel(id) => match run::panel(&db, wid, id, input.get("use_template").and_then(Value::as_i64)) {
            Some(v) => body_of(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such entity in this world"),
        },
        Route::Start(id) => {
            let lang = crate::i18n::chosen_language(headers).unwrap_or("").to_string();
            match run::start(cfg, &db, wid, actor.user_id, id, &input, &lang) {
                Ok(rid) => body_of(StatusCode::OK, &json!({"ok": true, "run_id": rid})),
                Err((code, msg)) => detail(StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &msg),
            }
        }
        Route::Get(rid) => match run::view(&db, wid, rid) {
            Some(v) => body_of(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such run in this world"),
        },
        Route::Retry(rid) => match run::retry(cfg, &db, wid, rid, input.get("n").and_then(Value::as_i64).unwrap_or(1)) {
            Ok(()) => body_of(StatusCode::OK, &json!({"ok": true, "run_id": rid})),
            Err((code, msg)) => detail(StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &msg),
        },
        Route::Cancel(rid) => body_of(StatusCode::OK, &json!({"ok": run::cancel(&db, wid, rid)})),
        Route::Stage(rid) => {
            let n = input.get("n").and_then(Value::as_i64).unwrap_or(1);
            match run::stage(&db, wid, 0, rid, n, input.get("edits")) {
                Ok(mut v) => {
                    if let Some(cid) = v["change_id"].as_i64() {
                        let pid = v["project_id"].as_i64().unwrap_or(0);
                        v["diff"] = crate::world_workbench::change_diff(&db, wid, pid, cid).unwrap_or(json!({"changes": []}));
                    }
                    body_of(StatusCode::OK, &v)
                }
                Err((code, msg)) => detail(StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &msg),
            }
        }
        Route::Answer(rid, skip) => answer(cfg, &db, wid, actor.user_id, rid, &input, skip),
        Route::BulkStart => {
            let lang = crate::i18n::chosen_language(headers).unwrap_or("").to_string();
            match bulk::start(cfg, &db, wid, actor.user_id, &input, &lang) {
                Ok(bid) => body_of(StatusCode::OK, &json!({"ok": true, "bulk_id": bid})),
                Err((code, msg)) => detail(StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &msg),
            }
        }
        Route::BulkGet(bid) => match bulk::view(&db, wid, bid) {
            Some(v) => body_of(StatusCode::OK, &v),
            // "the newest run" before any run was made is an answer, not an error (the dialog asks it every time it opens, and a 404 shows as a console error)
            None if bid.is_none() => body_of(StatusCode::OK, &json!({"ok": true, "none": true})),
            None => detail(StatusCode::NOT_FOUND, "No bulk run in this world"),
        },
        Route::BulkCancel(bid) => body_of(StatusCode::OK, &json!({"ok": bulk::cancel(&db, wid, bid)})),
        Route::BulkContinue(bid) => body_of(StatusCode::OK, &json!({"ok": bulk::resume(cfg, &db, wid, bid)})),
    }
}

/// Answering (or skipping) the question a waiting run asked: the ask row is claimed atomically, the run is
/// set running again and the answer goes into its next request.
fn answer(cfg: &Config, db: &rusqlite::Connection, wid: i64, user_id: i64, rid: i64, input: &Value, skip: bool) -> Response<Body> {
    let Some((status, ask_id)) = db.query_row("SELECT status, ask_id FROM ai_stat_runs WHERE id=?1 AND world_id=?2", rusqlite::params![rid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).ok() else {
        return detail(StatusCode::NOT_FOUND, "No such run in this world");
    };
    if status != "waiting" || ask_id <= 0 {
        return detail(StatusCode::CONFLICT, "This run is not waiting for an answer");
    }
    let Some(ask) = crate::world_workbench::ask::saved(db, ask_id).and_then(|v| crate::world_workbench::ask::Ask::from_value(&v)) else {
        return detail(StatusCode::CONFLICT, "The questions are gone");
    };
    let (text, row) = if skip {
        (crate::world_workbench::ask::skip_text().to_string(), "skipped")
    } else {
        match crate::world_workbench::ask::validate_answers(&ask, input).map(|a| crate::world_workbench::ask::answer_text(&ask, &a)) {
            Ok(t) => (t, "answered"),
            Err(e) => return detail(StatusCode::UNPROCESSABLE_ENTITY, &e),
        }
    };
    let claimed = db.execute("UPDATE ai_asks SET status=?1, answers_json=?2, answered_by=?3, answered_at=?4 WHERE id=?5 AND status='waiting'", rusqlite::params![row, input.get("answers").map(|a| a.to_string()).unwrap_or_default(), user_id, 0i64, ask_id]).unwrap_or(0);
    if claimed == 0 {
        return detail(StatusCode::CONFLICT, "Those questions were already answered");
    }
    run::resume(cfg, db, wid, rid, text);
    body_of(StatusCode::OK, &json!({"ok": true, "run_id": rid}))
}
