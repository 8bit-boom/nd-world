//! The post-session pipeline: **transcript → cleaned transcript → (labels) → session recap → (a Campaign Room note)**, as one server job.
//!
//! The job runs on the server, detached from the connection (like a Workbench chat turn and the Campaign Summary, `campaign_summary.rs`): `POST` starts it, `GET` follows
//! it, `cancel` stops it, and closing the page does not matter. Phases (each saves its progress in the run row; a restart or *Continue* reuses what is done):
//!
//! 1. **wait**: while a segment is still `stored` / `transcribing`, poll (every 10 s; `ND_PIPELINE_POLL_MS`) and kick the transcription worker.
//! 2. **clean** (deterministic, no model): the rendered transcript (MIC-18) minus seam duplicates (a paragraph equal to the one before it), repeats collapsed again;
//!    the GM's text fixes are already in it and hallucinations are already empty. The campaign names the transcript seems to misspell are collected into
//!    "names to check" (never applied). The result is `result_json.cleaned`; the session's own `live_transcript` is **never** touched.
//! 3. **classify** (optional, a model): one label per segment (in character / table talk / rules), see `classify_phase`. The GM's own tags always win.
//! 4. **recap**: an `audio_jobs` row (`session_recap`, the transcript on the row) exactly as the "Summarize in the background" button makes it, so the existing durable recap
//!    job (checkpoints, RAG, retry ladder) writes the summary. The pipeline only *starts* and *watches* it; cancelling the pipeline cancels the job too.
//! 5. **room note** (optional): a GM-only note pin "Session <n>: transcript notes" (names to check, bookmarks, a link to the session) in the session's campaign,
//!    made once and updated on a re-run.
//!
//! Routes (GM only; the session must belong to the active world; a player gets 403, signed out 401):
//! * `GET|POST /api/sessions/<sid>/live/pipeline` (POST: `{clean, classify, recap, room_note, recap_skip_table_talk, model}` or `{continue: true}`; 409 while one is running)
//! * `POST /api/sessions/<sid>/live/pipeline/cancel`
//! * `GET  /api/sessions/<sid>/live/pipeline/cleaned.md`  the cleaned transcript as a download
//!
//! Transcripts are sensitive: nothing here logs their text (ids and counts only), and no route is reachable by a player.
use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::task::AbortHandle;

use crate::config::Config;
use crate::live_segments::{render_parts, Part};
use crate::writes;

const MAX_NAMES: usize = 100;
const NO_MODEL: &str = "The AI is not set up: choose a model in Settings first";
/// Part of every saved label answer's key: bump it when the prompt changes
const PROMPT_VERSION: &str = "lp1";

// ── routes ─────────────────────────────────────────────────────────────────────────────────────────────────────────

enum Route {
    Get(i64),
    Start(i64),
    Cancel(i64),
    Cleaned(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/api/sessions/")?;
    let (id, tail) = rest.split_once('/')?;
    let sid = (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten()?;
    match (method.as_str(), tail) {
        ("GET", "live/pipeline") => Some(Route::Get(sid)),
        ("POST", "live/pipeline") => Some(Route::Start(sid)),
        ("POST", "live/pipeline/cancel") => Some(Route::Cancel(sid)),
        ("GET", "live/pipeline/cleaned.md") => Some(Route::Cleaned(sid)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::VARY, "Cookie")
        .body(Body::from(nd_render::py_dumps_compact(value)))
        .unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": msg}))
}

fn poll_ms() -> u64 {
    std::env::var("ND_PIPELINE_POLL_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000).max(5)
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse(&method, uri.path())?;
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
            Ok(b) => b,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    tokio::task::spawn_blocking(move || blocking(&cfg, route, &method, &uri, &headers, &body)).await.ok()
}

fn blocking(cfg: &Config, route: Route, method: &Method, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, now_secs() as u64, None) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    if !crate::direct_interactions::actor_is_gm(&db, actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "GM access required");
    }
    if !crate::live_segments::ensure_tables(&db) || !ensure_tables(&db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the pipeline tables");
    }
    let sid = match route {
        Route::Get(s) | Route::Start(s) | Route::Cancel(s) | Route::Cleaned(s) => s,
    };
    // the session must be one of the active world (anything else is as good as missing)
    let in_world: Option<i64> = db.query_row("SELECT world_id FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).optional().ok().flatten();
    if in_world != Some(actor.world_id) {
        return crate::idpages::refusal(404);
    }
    let wid = actor.world_id;
    match route {
        Route::Get(_) => {
            let run = latest(&db, sid).map(|r| settle(&db, r)).map(|r| view(&db, &r));
            reply(StatusCode::OK, &json!({"ok": true, "run": run, "waiting": waiting(&db, sid), "segments": segment_count(&db, sid)}))
        }
        Route::Cleaned(_) => {
            let cleaned = latest(&db, sid).and_then(|r| r.result.get("cleaned").and_then(Value::as_str).map(str::to_string)).filter(|c| !c.trim().is_empty());
            match cleaned {
                Some(c) => Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/markdown; charset=utf-8")
                    .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"session-{sid}-cleaned-transcript.md\""))
                    .header(header::CACHE_CONTROL, "private, no-store")
                    .body(Body::from(c))
                    .unwrap(),
                None => detail(StatusCode::NOT_FOUND, "No cleaned transcript yet: run the pipeline first"),
            }
        }
        Route::Cancel(_) => match latest(&db, sid) {
            Some(r) if r.status == "running" => {
                cancel_run(&db, &r);
                reply(StatusCode::OK, &json!({"ok": true, "run": reload(&db, r.id).map(|r| view(&db, &r))}))
            }
            Some(r) => reply(StatusCode::OK, &json!({"ok": true, "run": view(&db, &r)})),
            None => detail(StatusCode::NOT_FOUND, "No pipeline has been started for this session"),
        },
        Route::Start(_) => {
            let input: Map<String, Value> = if body.is_empty() {
                Map::new()
            } else {
                match serde_json::from_slice::<Value>(body) {
                    Ok(Value::Object(m)) => m,
                    _ => return detail(StatusCode::BAD_REQUEST, "Send a JSON object"),
                }
            };
            start(cfg, &db, wid, sid, actor.user_id, &input)
        }
    }
}

// ── tables ─────────────────────────────────────────────────────────────────────────────────────────────────────────

/// `live_pipeline_runs` and `live_pipeline_partials` (idempotent; also made at start-up)
pub(crate) fn ensure_tables(db: &Connection) -> bool {
    let ok = db
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS live_pipeline_runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                world_id INTEGER NOT NULL, game_session_id INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'running',
                phase TEXT NOT NULL DEFAULT '',
                total_chunks INTEGER NOT NULL DEFAULT 0, done_chunks INTEGER NOT NULL DEFAULT 0,
                options_json TEXT NOT NULL DEFAULT '{}', result_json TEXT NOT NULL DEFAULT '{}',
                error TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0,
                created_by INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS ix_live_pipeline_runs ON live_pipeline_runs(game_session_id, id);
            CREATE TABLE IF NOT EXISTS live_pipeline_partials (
                run_id INTEGER NOT NULL, stage TEXT NOT NULL, idx INTEGER NOT NULL, key TEXT NOT NULL DEFAULT '', text TEXT NOT NULL DEFAULT '',
                PRIMARY KEY (run_id, stage, idx));",
        )
        .is_ok();
    ok && crate::campaign_summary::ensure_column(db, "live_pipeline_runs", "note", "TEXT NOT NULL DEFAULT ''") && crate::campaign_summary::ensure_column(db, "live_pipeline_runs", "finished_at", "INTEGER NOT NULL DEFAULT 0")
}

/// At start-up: the runs that were going when the server stopped did not finish (what they saved stays; *Continue* picks it up)
pub fn sweep(db: &Connection) -> usize {
    if !ensure_tables(db) {
        return 0;
    }
    db.execute("UPDATE live_pipeline_runs SET status='interrupted', note='', error='The server restarted while the pipeline was running. Continue picks up where it stopped.', updated_at=?1, finished_at=?1 WHERE status='running'", params![now_secs()]).unwrap_or(0)
}

// ── the running jobs ───────────────────────────────────────────────────────────────────────────────────────────────

fn registry() -> &'static Mutex<HashMap<(String, i64), AbortHandle>> {
    static R: OnceLock<Mutex<HashMap<(String, i64), AbortHandle>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key_of(db: &Connection, id: i64) -> (String, i64) {
    (db.path().unwrap_or("").to_string(), id)
}

fn alive(db: &Connection, id: i64) -> bool {
    registry().lock().map(|r| r.get(&key_of(db, id)).is_some_and(|h| !h.is_finished())).unwrap_or(false)
}

struct Run {
    id: i64,
    sid: i64,
    status: String,
    phase: String,
    note: String,
    total: i64,
    done: i64,
    options: Value,
    result: Value,
    error: String,
    created_at: i64,
    updated_at: i64,
    finished_at: i64,
    created_by: i64,
}

const RUN_COLS: &str = "id, game_session_id, status, phase, note, total_chunks, done_chunks, options_json, result_json, error, created_at, updated_at, finished_at, created_by";

fn run_from(r: &rusqlite::Row) -> rusqlite::Result<Run> {
    let obj = |s: String| serde_json::from_str::<Value>(&s).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    Ok(Run {
        id: r.get(0)?,
        sid: r.get(1)?,
        status: r.get(2)?,
        phase: r.get(3)?,
        note: r.get(4)?,
        total: r.get(5)?,
        done: r.get(6)?,
        options: obj(r.get(7)?),
        result: obj(r.get(8)?),
        error: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        finished_at: r.get(12)?,
        created_by: r.get(13)?,
    })
}

fn latest(db: &Connection, sid: i64) -> Option<Run> {
    db.query_row(&format!("SELECT {RUN_COLS} FROM live_pipeline_runs WHERE game_session_id=?1 ORDER BY id DESC LIMIT 1"), [sid], run_from).optional().ok().flatten()
}

fn reload(db: &Connection, id: i64) -> Option<Run> {
    db.query_row(&format!("SELECT {RUN_COLS} FROM live_pipeline_runs WHERE id=?1"), [id], run_from).optional().ok().flatten()
}

/// A run that says "running" but whose task is gone is over: interrupted
fn settle(db: &Connection, r: Run) -> Run {
    if r.status == "running" && !alive(db, r.id) {
        let _ = db.execute("UPDATE live_pipeline_runs SET status='interrupted', note='', error='The server restarted while the pipeline was running. Continue picks up where it stopped.', updated_at=?1, finished_at=?1 WHERE id=?2 AND status='running'", params![now_secs(), r.id]);
        return reload(db, r.id).unwrap_or(r);
    }
    r
}

fn waiting(db: &Connection, sid: i64) -> i64 {
    db.query_row("SELECT COUNT(*) FROM live_segments WHERE game_session_id = ?1 AND status IN ('stored', 'transcribing')", [sid], |r| r.get(0)).unwrap_or(0)
}

fn segment_count(db: &Connection, sid: i64) -> i64 {
    db.query_row("SELECT COUNT(*) FROM live_segments WHERE game_session_id = ?1", [sid], |r| r.get(0)).unwrap_or(0)
}

/// What the page needs: the state, the counts, the names to check, the job's id. Never the transcript text (the download route has it).
fn view(_db: &Connection, r: &Run) -> Value {
    let running = r.status == "running";
    let names: Vec<Value> = r.result.get("names_to_check").and_then(Value::as_array).map(|a| a.iter().take(MAX_NAMES).cloned().collect()).unwrap_or_default();
    json!({
        "id": r.id, "session_id": r.sid, "created_by": r.created_by, "status": r.status, "phase": r.phase, "note": r.note, "total": r.total, "done": r.done, "options": r.options, "error": r.error,
        "cleaned_chars": r.result.get("cleaned").and_then(Value::as_str).map(|c| c.chars().count()).unwrap_or(0),
        "names_to_check": names, "marks": r.result.get("marks").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0),
        "duplicates_dropped": r.result.get("duplicates_dropped").cloned().unwrap_or(json!(0)),
        "labelled": r.result.get("labelled").cloned().unwrap_or(json!(0)),
        "job_id": r.result.get("job_id").cloned().unwrap_or(Value::Null),
        "room_note": r.result.get("room_note").cloned().unwrap_or(Value::Null),
        "created_at": r.created_at, "updated_at": r.updated_at, "finished_at": r.finished_at,
        "elapsed": if running { (now_secs() - r.created_at).max(0) } else { (r.finished_at - r.created_at).max(0) },
        "resumable": matches!(r.status.as_str(), "interrupted" | "error" | "cancelled"),
    })
}

/// Stops a running run: the task, and the recap job it started, if that is still going
fn cancel_run(db: &Connection, r: &Run) {
    if let Some(h) = registry().lock().ok().and_then(|mut m| m.remove(&key_of(db, r.id))) {
        h.abort();
    }
    let _ = db.execute("UPDATE live_pipeline_runs SET status='cancelled', note='', updated_at=?1, finished_at=?1 WHERE id=?2 AND status='running'", params![now_secs(), r.id]);
    if let Some(job) = r.result.get("job_id").and_then(Value::as_i64) {
        cancel_recap_job(db, job);
    }
}

fn cancel_recap_job(db: &Connection, job: i64) {
    let status: String = db.query_row("SELECT COALESCE(status, '') FROM audio_jobs WHERE id = ?1", [job], |r| r.get(0)).unwrap_or_default();
    if matches!(status.as_str(), "pending" | "transcribing" | "summarizing") {
        crate::jobs::abort("audio_jobs", job);
        use rusqlite::types::Value as Sql;
        crate::orm::update(db, "audio_jobs", job, &[("status", Sql::Text("cancelled".into())), ("error", Sql::Text("Cancelled together with the post-session pipeline.".into())), ("finished_at", Sql::Text(crate::orm::now_stamp()))]);
    }
}

// ── start ──────────────────────────────────────────────────────────────────────────────────────────────────────────

fn flag(input: &Map<String, Value>, key: &str, default: bool) -> bool {
    input.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn start(cfg: &Config, db: &Connection, wid: i64, sid: i64, uid: i64, input: &Map<String, Value>) -> Response<Body> {
    let wants_continue = flag(input, "continue", false);
    // the check, the insert and the registration of the task are one transaction: two starts at the same moment make exactly one run
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the pipeline");
    }
    let fail = |status: StatusCode, msg: &str| {
        let _ = db.execute_batch("ROLLBACK");
        detail(status, msg)
    };
    let before = latest(db, sid);
    if let Some(r) = &before {
        if r.status == "running" {
            if alive(db, r.id) {
                return fail(StatusCode::CONFLICT, "The pipeline is already running for this session: wait for it, or cancel it first");
            }
            if let Some(rr) = reload(db, r.id) {
                let _ = settle(db, rr);
            }
        }
    }
    let (run, options) = if wants_continue {
        let Some(r) = before.as_ref().and_then(|b| reload(db, b.id)).filter(|r| matches!(r.status.as_str(), "interrupted" | "error" | "cancelled")) else {
            return fail(StatusCode::BAD_REQUEST, "There is no stopped pipeline to continue: start a new one");
        };
        if db.execute("UPDATE live_pipeline_runs SET status='running', error='', note='', finished_at=0, updated_at=?1 WHERE id=?2", params![now_secs(), r.id]).is_err() {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the pipeline");
        }
        (r.id, r.options)
    } else {
        let model = input.get("model").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if model.len() > 120 || !model.chars().all(|c| c.is_ascii_alphanumeric() || "._:/@+- ".contains(c)) {
            return fail(StatusCode::BAD_REQUEST, "Unknown model name");
        }
        let options = json!({"clean": flag(input, "clean", true), "classify": flag(input, "classify", false), "recap": flag(input, "recap", true), "room_note": flag(input, "room_note", false),
            "recap_skip_table_talk": flag(input, "recap_skip_table_talk", false), "model": model});
        let has_text: bool = segment_count(db, sid) > 0 || db.query_row("SELECT COALESCE(live_transcript, '') != '' FROM game_sessions WHERE id = ?1", [sid], |r| r.get::<_, bool>(0)).unwrap_or(false);
        if !has_text {
            return fail(StatusCode::BAD_REQUEST, "Nothing has been recorded for this session yet");
        }
        if (options["recap"] == json!(true) || options["classify"] == json!(true)) && crate::ai::backend(db).is_none() {
            return fail(StatusCode::BAD_REQUEST, NO_MODEL);
        }
        let now = now_secs();
        if db.execute("INSERT INTO live_pipeline_runs (world_id, game_session_id, status, phase, options_json, created_at, updated_at, created_by) VALUES (?1,?2,'running','wait',?3,?4,?4,?5)", params![wid, sid, options.to_string(), now, uid]).is_err() {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the pipeline");
        }
        let id = db.last_insert_rowid();
        // old runs are not kept for ever: the newest five of the session
        let _ = db.execute("DELETE FROM live_pipeline_runs WHERE game_session_id=?1 AND status<>'running' AND id NOT IN (SELECT id FROM live_pipeline_runs WHERE game_session_id=?1 ORDER BY id DESC LIMIT 5)", params![sid]);
        let _ = db.execute("DELETE FROM live_pipeline_partials WHERE run_id NOT IN (SELECT id FROM live_pipeline_runs)", []);
        (id, options)
    };
    let Ok(handle) = tokio::runtime::Handle::try_current() else { return fail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the pipeline") };
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let task = handle.spawn(run_job(cfg.clone(), wid, sid, run, uid, options));
    let abort = task.abort_handle();
    reg.insert(key_of(db, run), abort.clone());
    drop(reg);
    if db.execute_batch("COMMIT").is_err() {
        abort.abort();
        if let Ok(mut r) = registry().lock() {
            r.remove(&key_of(db, run));
        }
        let _ = db.execute_batch("ROLLBACK");
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the pipeline");
    }
    reply(StatusCode::OK, &json!({"ok": true, "run": reload(db, run).map(|r| view(db, &r)), "resumed": wants_continue}))
}

// ── the job ────────────────────────────────────────────────────────────────────────────────────────────────────────

struct Db(Mutex<writes::Pooled>);

impl Db {
    fn c(&self) -> std::sync::MutexGuard<'_, writes::Pooled> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Progress written to the run's row; false when the run is no longer running (cancelled), so the job stops
fn step(db: &Db, run: i64, phase: &str, note: &str, done: Option<(i64, i64)>) -> bool {
    let c = db.c();
    let n = match done {
        Some((d, t)) => c.execute("UPDATE live_pipeline_runs SET phase=?1, note=?2, done_chunks=?3, total_chunks=?4, updated_at=?5 WHERE id=?6 AND status='running'", params![phase, note, d, t, now_secs(), run]),
        None => c.execute("UPDATE live_pipeline_runs SET phase=?1, note=?2, updated_at=?3 WHERE id=?4 AND status='running'", params![phase, note, now_secs(), run]),
    };
    n.map(|n| n > 0).unwrap_or(false)
}

fn set_result(db: &Db, run: i64, pairs: &[(&str, Value)]) -> bool {
    let c = db.c();
    let Some(raw) = c.query_row("SELECT result_json FROM live_pipeline_runs WHERE id=?1 AND status='running'", [run], |r| r.get::<_, String>(0)).optional().ok().flatten() else { return false };
    let mut v = serde_json::from_str::<Value>(&raw).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    for (k, val) in pairs {
        v[*k] = val.clone();
    }
    c.execute("UPDATE live_pipeline_runs SET result_json=?1, updated_at=?2 WHERE id=?3 AND status='running'", params![v.to_string(), now_secs(), run]).is_ok()
}

fn result_of(db: &Db, run: i64) -> Value {
    db.c().query_row("SELECT result_json FROM live_pipeline_runs WHERE id=?1", [run], |r| r.get::<_, String>(0)).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).filter(|v| v.is_object()).unwrap_or_else(|| json!({}))
}

fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

async fn run_job(cfg: Config, wid: i64, sid: i64, run: i64, uid: i64, options: Value) {
    let Some(conn) = writes::open(&cfg) else { return };
    let db = Db(Mutex::new(conn));
    let result = job_body(&cfg, &db, wid, sid, run, uid, &options).await;
    let now = now_secs();
    match result {
        Ok(()) => {
            let _ = db.c().execute("UPDATE live_pipeline_runs SET status='done', phase='done', note='', updated_at=?1, finished_at=?1 WHERE id=?2 AND status='running'", params![now, run]);
        }
        Err(e) if e == "gone" => {}
        Err(e) => {
            let _ = db.c().execute("UPDATE live_pipeline_runs SET status='error', note='', error=?1, updated_at=?2, finished_at=?2 WHERE id=?3 AND status='running'", params![clip(&e, 600), now, run]);
        }
    }
    let key = key_of(&db.c(), run);
    if let Ok(mut r) = registry().lock() {
        r.remove(&key);
    }
}

async fn job_body(cfg: &Config, db: &Db, wid: i64, sid: i64, run: i64, uid: i64, options: &Value) -> Result<(), String> {
    let on = |k: &str| options.get(k).and_then(Value::as_bool).unwrap_or(false);
    // 1. wait for the transcription
    loop {
        let n = waiting(&db.c(), sid);
        if n == 0 {
            break;
        }
        if !step(db, run, "wait", &format!("{n} segment{} still being transcribed", if n == 1 { " is" } else { "s are" }), None) {
            return Err("gone".into());
        }
        crate::live_segments::kick(Arc::new(cfg.clone()));
        tokio::time::sleep(std::time::Duration::from_millis(poll_ms())).await;
    }
    // 2. clean
    if !step(db, run, "clean", "", None) {
        return Err("gone".into());
    }
    let parts = render_parts(&db.c(), sid);
    let cleaned = clean_parts(&parts, on("clean"));
    if cleaned.text.trim().is_empty() && cleaned.marks.is_empty() {
        return Err("The transcript is empty: nothing was transcribed".into());
    }
    let ok = set_result(db, run, &[("cleaned", json!(cleaned.text)), ("names_to_check", json!(cleaned.names)), ("marks", json!(cleaned.marks)), ("duplicates_dropped", json!(cleaned.dropped))]);
    if !ok {
        return Err("gone".into());
    }
    // 3. classify (a model labels each segment; the GM's own tags win)
    if on("classify") {
        classify_phase(cfg, db, sid, run).await?;
    }
    // 4. recap
    if on("recap") {
        recap_phase(cfg, db, wid, sid, run, uid, options).await?;
    }
    // 5. a note in the Campaign Room
    if on("room_note") {
        if !step(db, run, "room", "", None) {
            return Err("gone".into());
        }
        let r = result_of(db, run);
        let note = room_note(&db.c(), wid, sid, &r)?;
        if !set_result(db, run, &[("room_note", note)]) {
            return Err("gone".into());
        }
    }
    Ok(())
}

// ── clean ──────────────────────────────────────────────────────────────────────────────────────────────────────────

pub(crate) struct Cleaned {
    pub text: String,
    pub names: Vec<Value>,
    pub marks: Vec<Value>,
    pub dropped: usize,
}

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// The paragraphs of the transcript as one text. With `dedupe`: a segment whose words equal the previous segment's (the seam between two chunks repeated) is left out, and
/// the speech model's own repeat-collapsing already ran per segment. The names the transcript seems to misspell and the bookmarks are collected either way.
pub(crate) fn clean_parts(parts: &[Part], dedupe: bool) -> Cleaned {
    let (mut lines, mut names, mut marks, mut dropped) = (vec![], vec![], vec![], 0usize);
    let mut last_body = String::new();
    let mut seen_names: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    for p in parts {
        for (heard, name) in &p.name_suggestions {
            if seen_names.insert((heard.to_lowercase(), name.clone())) && names.len() < MAX_NAMES {
                names.push(json!([heard, name]));
            }
        }
        if let Some((at, text)) = &p.mark {
            marks.push(json!({"at": at, "text": text}));
        }
        if dedupe && p.seg_row > 0 && !p.body.is_empty() {
            let b = squash(&p.body);
            if b == last_body {
                dropped += 1;
                continue;
            }
            last_body = b;
            lines.push(p.line.clone());
            continue;
        }
        lines.push(p.line.clone());
    }
    Cleaned { text: lines.join("\n\n"), names, marks, dropped }
}

// ── classify (MIC-24) ──────────────────────────────────────────────────────────────────────────────────────────────

const SYSTEM_PROMPT: &str = "You label passages of a tabletop role-playing session recording that was transcribed by a speech model. \
Label each passage with exactly one of: \"ic\" (in character: the story, what characters say and do), \"table\" (table talk: jokes, food, breaks, phones, anything outside the game) or \"rules\" (rules talk: dice, \
rulings, game mechanics, character sheets). Each passage starts with its id in square brackets. Answer with one JSON object per line and nothing else, like {\"i\": 12, \"k\": \"ic\"}. \
Label every passage you can; skip a passage you cannot judge.";

/// Characters of passages in one request (the model's window, half of it for the input; `ND_PIPELINE_CLASSIFY_CHARS` for tests)
fn classify_chars() -> usize {
    if let Some(n) = std::env::var("ND_PIPELINE_CLASSIFY_CHARS").ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n >= 50) {
        return n;
    }
    let window = match crate::long_io::known_window() { 0 => 16384, w => w.max(2048) };
    (((window / 2 - 600).max(400)) as usize) * 3
}

/// The passages (segment row id, words) cut into requests: whole passages only, at most 120 per request. Pure, tested.
pub(crate) fn classify_chunks(items: &[(i64, String)], max_chars: usize) -> Vec<Vec<(i64, String)>> {
    let (mut out, mut cur, mut size): (Vec<Vec<(i64, String)>>, Vec<(i64, String)>, usize) = (vec![], vec![], 0);
    for (id, body) in items {
        let body: String = body.chars().take(600).collect();
        let len = body.chars().count() + 12;
        if !cur.is_empty() && (size + len > max_chars || cur.len() >= 120) {
            out.push(std::mem::take(&mut cur));
            size = 0;
        }
        size += len;
        cur.push((*id, body));
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `{"i": 12, "k": "table"}` lines out of a model's answer: only ids that were asked about and the three kinds; anything else (prose, broken lines) is ignored. Pure, tested.
pub(crate) fn parse_labels(answer: &str, asked: &[i64]) -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = vec![];
    for l in answer.lines() {
        let l = l.trim().trim_end_matches(',');
        let Some(start) = l.find('{') else { continue };
        let Some(end) = l.rfind('}') else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&l[start..=end]) else { continue };
        let (Some(i), Some(k)) = (v.get("i").and_then(Value::as_i64), v.get("k").and_then(Value::as_str)) else { continue };
        let k = k.trim().to_lowercase();
        if asked.contains(&i) && matches!(k.as_str(), "ic" | "table" | "rules") && !out.iter().any(|(x, _)| *x == i) {
            out.push((i, k));
        }
    }
    out
}

async fn classify_ask(cfg: &Config, db: &Db, user: &str) -> Result<String, String> {
    let mut opts = Map::new();
    opts.insert("temperature".into(), json!(0.1));
    opts.insert("num_predict".into(), json!(4096));
    let mut b = Map::new();
    b.insert("messages".into(), json!([{"role": "user", "content": user}]));
    b.insert("system".into(), json!(SYSTEM_PROMPT));
    b.insert("model".into(), json!(""));
    b.insert("surface".into(), json!("chat"));
    b.insert("think".into(), json!(false));
    b.insert("effort".into(), json!(""));
    b.insert("preserve_thinking".into(), json!(false));
    b.insert("options".into(), Value::Object(opts));
    b.insert("continue_rounds".into(), json!(0));
    let mut rx = crate::ai::turn_stream(cfg, &db.c(), &b).ok_or_else(|| NO_MODEL.to_string())?;
    let (mut out, mut error) = (String::new(), String::new());
    while let Some(line) = rx.recv().await {
        match crate::campaign_summary::parse_event(&line) {
            crate::campaign_summary::Ev::Token(t) => out.push_str(&t),
            crate::campaign_summary::Ev::Error(e) => error = e,
            crate::campaign_summary::Ev::Other => {}
        }
    }
    if !error.is_empty() {
        return Err(error);
    }
    // the leak guard: a reasoning block the server failed to split off is never read as labels
    let text = crate::ai::strip_leaked_reasoning_logged(&out, "the model", "labelling a session transcript");
    Ok(crate::campaign_summary::unfence(text.trim()))
}

/// One label per passage, by the model, in requests sized to its window. Each answer is saved as it comes (`live_pipeline_partials`), so a restart or Continue costs nothing
/// already done. A label goes into `meta.kind` (`kind_source` "ai") only where the GM has not set one; an unparsable answer leaves its passages unlabelled.
async fn classify_phase(cfg: &Config, db: &Db, sid: i64, run: i64) -> Result<(), String> {
    let model = crate::ai::backend(&db.c()).map(|b| b.model).unwrap_or_default();
    let items: Vec<(i64, String)> = render_parts(&db.c(), sid).into_iter().filter(|p| p.seg_row > 0 && !p.body.trim().is_empty()).map(|p| (p.seg_row, p.body)).collect();
    let chunks = classify_chunks(&items, classify_chars());
    let total = chunks.len() as i64;
    let mut labelled = 0usize;
    for (n, chunk) in chunks.iter().enumerate() {
        if !step(db, run, "classify", "", Some((n as i64, total))) {
            return Err("gone".into());
        }
        let user: String = chunk.iter().map(|(id, b)| format!("[{id}] {}\n", b.replace('\n', " "))).collect();
        let key = sha(&[PROMPT_VERSION, &model, &user]);
        let saved: Option<String> = db.c().query_row("SELECT text FROM live_pipeline_partials WHERE run_id=?1 AND stage='classify' AND idx=?2 AND key=?3", params![run, n as i64, key], |r| r.get(0)).optional().ok().flatten();
        let answer = match saved {
            Some(a) => a,
            None => {
                let a = classify_ask(cfg, db, &user).await?;
                let _ = db.c().execute("INSERT OR REPLACE INTO live_pipeline_partials (run_id, stage, idx, key, text) VALUES (?1,'classify',?2,?3,?4)", params![run, n as i64, key, a]);
                a
            }
        };
        let asked: Vec<i64> = chunk.iter().map(|(id, _)| *id).collect();
        for (id, kind) in parse_labels(&answer, &asked) {
            if apply_label(&db.c(), id, &kind) {
                labelled += 1;
            }
        }
    }
    if !step(db, run, "classify", "", Some((total, total))) || !set_result(db, run, &[("labelled", json!(labelled))]) {
        return Err("gone".into());
    }
    Ok(())
}

/// Sets an AI label on a segment unless the GM tagged it (read again here, so a tag made while the run was going still wins). True when it was set.
pub(crate) fn apply_label(db: &Connection, seg_row: i64, kind: &str) -> bool {
    let Some(raw) = db.query_row("SELECT meta_json FROM live_segments WHERE id = ?1", [seg_row], |r| r.get::<_, String>(0)).optional().ok().flatten() else { return false };
    let mut meta = serde_json::from_str::<Value>(&raw).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    if meta.get("kind_source").and_then(Value::as_str) == Some("gm") {
        return false;
    }
    meta["kind"] = json!(kind);
    meta["kind_source"] = json!("ai");
    db.execute("UPDATE live_segments SET meta_json = ?1, updated_at = ?2 WHERE id = ?3", params![meta.to_string(), now_secs() * 1000, seg_row]).is_ok()
}

// ── recap ──────────────────────────────────────────────────────────────────────────────────────────────────────────

/// The text the recap reads: the cleaned transcript; with `recap_skip_table_talk` the passages whose kind is table talk (whoever set it) are left out, unlabelled ones stay
fn recap_text(db: &Db, sid: i64, result: &Value, options: &Value) -> String {
    if options.get("recap_skip_table_talk").and_then(Value::as_bool).unwrap_or(false) {
        let parts: Vec<Part> = render_parts(&db.c(), sid).into_iter().filter(|p| p.kind != "table").collect();
        return clean_parts(&parts, options.get("clean").and_then(Value::as_bool).unwrap_or(true)).text;
    }
    result.get("cleaned").and_then(Value::as_str).unwrap_or("").to_string()
}

async fn recap_phase(_cfg: &Config, db: &Db, wid: i64, sid: i64, run: i64, uid: i64, options: &Value) -> Result<(), String> {
    if !step(db, run, "recap", "Starting the recap job", None) {
        return Err("gone".into());
    }
    let result = result_of(db, run);
    // a job this run started before (a Continue) is watched again, unless it ended badly: then a new one is made
    let mut job: Option<i64> = result.get("job_id").and_then(Value::as_i64);
    if let Some(j) = job {
        let st: String = db.c().query_row("SELECT COALESCE(status, '') FROM audio_jobs WHERE id = ?1", [j], |r| r.get(0)).unwrap_or_default();
        if st.is_empty() || matches!(st.as_str(), "error" | "cancelled") {
            job = None;
        }
    }
    let job = match job {
        Some(j) => j,
        None => {
            let text = recap_text(db, sid, &result, options);
            if text.trim().is_empty() {
                return Err("There is no text to summarize".into());
            }
            let model = options.get("model").and_then(Value::as_str).unwrap_or("");
            let Some(j) = crate::ai::queue_session_recap(&db.c(), wid, sid, uid, &text, model) else { return Err(NO_MODEL.into()) };
            if !set_result(db, run, &[("job_id", json!(j))]) {
                cancel_recap_job(&db.c(), j);
                return Err("gone".into());
            }
            crate::ai::start_session_recap(j);
            j
        }
    };
    // watch it until it ends
    loop {
        let (st, err): (String, String) = db.c().query_row("SELECT COALESCE(status, ''), COALESCE(error, '') FROM audio_jobs WHERE id = ?1", [job], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
        match st.as_str() {
            "done" => return Ok(()),
            "error" => return Err(format!("The recap job #{job} failed: {}", clip(&err, 300))),
            "cancelled" => return Err(format!("The recap job #{job} was cancelled")),
            "" => return Err(format!("The recap job #{job} is gone")),
            _ => {
                if !step(db, run, "recap", &format!("The recap job #{job} is {}", if st == "pending" { "waiting for the AI" } else { "writing" }), None) {
                    return Err("gone".into());
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(poll_ms().min(3000))).await;
    }
}

// ── the room note ──────────────────────────────────────────────────────────────────────────────────────────────────

/// The note pin "Session <n>: transcript notes" in the session's campaign: made once, updated on a re-run. GM-only by where it lives (the Campaign Room is a GM tool).
fn room_note(db: &Connection, wid: i64, sid: i64, result: &Value) -> Result<Value, String> {
    let (num, title): (i64, String) = db.query_row("SELECT COALESCE(session_num, 0), COALESCE(title, '') FROM game_sessions WHERE id = ?1", [sid], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?;
    let cid: i64 = db
        .query_row("SELECT id FROM campaigns WHERE world_id = ?1 AND session_id = ?2 ORDER BY id LIMIT 1", params![wid, sid], |r| r.get(0))
        .unwrap_or_else(|_| crate::session_room::default_campaign(db, wid));
    let label = format!("Session {num}: transcript notes");
    let mut body = format!("{}\nTranscript notes for /sessions/{sid}\n", if title.is_empty() { String::new() } else { format!("{title}\n") });
    let names = result.get("names_to_check").and_then(Value::as_array).cloned().unwrap_or_default();
    if !names.is_empty() {
        body.push_str("\nNames to check (the speech model may have misspelt them):\n");
        for n in names.iter().take(40) {
            body.push_str(&format!("- {} -> {}\n", n[0].as_str().unwrap_or(""), n[1].as_str().unwrap_or("")));
        }
    }
    let marks = result.get("marks").and_then(Value::as_array).cloned().unwrap_or_default();
    if !marks.is_empty() {
        body.push_str("\nBookmarks and notes:\n");
        for m in marks.iter().take(60) {
            body.push_str(&format!("- {} {}\n", m["at"].as_str().unwrap_or(""), m["text"].as_str().unwrap_or("")));
        }
    }
    let body = clip(&body, 3900);
    let existing: Option<i64> = db.query_row("SELECT id FROM session_room_items WHERE game_session_id = ?1 AND kind = 'note' AND label = ?2 ORDER BY id LIMIT 1", params![cid, label], |r| r.get(0)).optional().ok().flatten();
    let pin = match existing {
        Some(id) => {
            db.execute("UPDATE session_room_items SET note = ?1 WHERE id = ?2", params![body, id]).map_err(|e| e.to_string())?;
            id
        }
        None => {
            let count: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1", [cid], |r| r.get(0)).unwrap_or(0);
            if count >= crate::session_room::MAX_ITEMS {
                return Err("The campaign room is full: no room for the note".into());
            }
            let sort: i64 = db.query_row("SELECT COALESCE(MAX(sort), 0) + 1 FROM session_room_items WHERE game_session_id = ?1", [cid], |r| r.get(0)).unwrap_or(1);
            db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1,?2,'note',?3,'Notes',?4,?5,?6,?7)",
                params![wid, cid, format!("n{}", now_secs() * 1000 + (count % 1000)), label, body, sort, now_secs()]).map_err(|e| e.to_string())?;
            db.last_insert_rowid()
        }
    };
    Ok(json!({"campaign_id": cid, "pin_id": pin, "label": label}))
}

fn sha(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0u8]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(line: &str, body: &str, seg: i64) -> Part {
        Part { line: line.into(), body: body.into(), seg_row: seg, kind: String::new(), name_suggestions: vec![], mark: None }
    }

    #[test]
    fn a_repeated_segment_is_dropped_only_when_cleaning() {
        let parts = vec![part("[0:00:00] The gate opened.", "The gate opened.", 1), part("[0:01:00] the  gate opened.", "the  gate opened.", 2), part("[0:02:00] Then we ran.", "Then we ran.", 3)];
        let c = clean_parts(&parts, true);
        assert_eq!(c.text, "[0:00:00] The gate opened.\n\n[0:02:00] Then we ran.");
        assert_eq!(c.dropped, 1);
        let raw = clean_parts(&parts, false);
        assert_eq!(raw.dropped, 0);
        assert_eq!(raw.text.matches("\n\n").count(), 2);
    }

    #[test]
    fn passages_are_cut_into_whole_requests() {
        let items: Vec<(i64, String)> = (1..=7).map(|i| (i, "x".repeat(40))).collect();
        let c = classify_chunks(&items, 120);
        assert!(c.len() >= 3 && c.iter().all(|ch| ch.len() <= 2), "{}", c.len());
        assert_eq!(c.iter().map(|x| x.len()).sum::<usize>(), 7);
        assert_eq!(classify_chunks(&items, 100_000).len(), 1);
        assert!(classify_chunks(&[], 100).is_empty());
    }

    #[test]
    fn labels_are_read_leniently_and_only_for_asked_ids() {
        let a = "Sure!\n{\"i\": 1, \"k\": \"table\"},\n{\"i\": 2, \"k\": \"IC\"}\n{\"i\": 3, \"k\": \"loud\"}\n{\"i\": 99, \"k\": \"ic\"}\n{\"i\": 1, \"k\": \"rules\"}\nnot json {";
        assert_eq!(parse_labels(a, &[1, 2, 3]), vec![(1, "table".to_string()), (2, "ic".to_string())]);
        assert!(parse_labels("I cannot help with that.", &[1]).is_empty());
    }

    #[test]
    fn names_and_marks_are_collected_once() {
        let mut a = part("[0:00:00] warga orlof drew", "warga orlof drew", 1);
        a.name_suggestions = vec![("warga orlof".into(), "Varga Orlov".into())];
        let mut b = part("[0:01:00] Warga Orlof spoke", "Warga Orlof spoke", 2);
        b.name_suggestions = vec![("Warga Orlof".into(), "Varga Orlov".into())];
        let mut m = part("[\u{2605} 0:00:30] ambush", "", 0);
        m.mark = Some(("0:00:30".into(), "ambush".into()));
        let c = clean_parts(&[a, m, b], true);
        assert_eq!(c.names, vec![json!(["warga orlof", "Varga Orlov"])]);
        assert_eq!(c.marks, vec![json!({"at": "0:00:30", "text": "ambush"})]);
    }
}
