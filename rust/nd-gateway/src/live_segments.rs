//! The live recording's server-side segment store: **store first, transcribe later**.
//!
//! A recorder uploads each audio segment to `POST /api/sessions/<sid>/live/segments`. The segment is written to disk and a row in `live_segments` is made
//! (status `stored`); the answer comes back at once, so the page can say "safe on the server" and be closed. A single background worker ([`kick`]) takes the
//! `stored` rows in order, transcribes them on Unsloth Studio (one live call at a time, the same lock the older `/live-transcript/append` route takes), retries
//! when Studio is down, and appends each text to the session's `live_transcript` in segment order, only once every earlier segment of that recording is finished.
//!
//! Routes (session editors only; anybody else gets a 404 for a session they cannot edit, a 403 for a player of the same world, a 401 when signed out):
//! * `POST /api/sessions/<sid>/live/segments`: multipart `file` + `recording_id` (32 hex), `segment_index`, `started_at_ms`, `duration_ms`, `keep_audio`, `stats` (JSON)
//! * `GET  /api/sessions/<sid>/live/status?since=<updated_at ms>`: the segments changed since, the transcript, and counts of waiting and failed ones
//! * `POST /api/sessions/<sid>/live/segments/retry`: `{recording_id?, index?}`: failed segments go back to `stored`
//!
//! Audio and text are sensitive: nothing here logs them (ids and sizes only), and no route is reachable by a player.
use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;

const MAX_STATS_BYTES: usize = 4096;
/// after this many retryable failures a segment is `failed` (the GM can retry it by hand)
const MAX_ATTEMPTS: i64 = 20;

enum Route {
    Upload(i64),
    Status(i64),
    Retry(i64),
}

fn sid_of(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/api/sessions/")?;
    let (id, tail) = rest.split_once('/')?;
    let sid = sid_of(id)?;
    match (method.as_str(), tail) {
        ("POST", "live/segments") => Some(Route::Upload(sid)),
        ("GET", "live/status") => Some(Route::Status(sid)),
        ("POST", "live/segments/retry") => Some(Route::Retry(sid)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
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

fn max_chunk_bytes() -> usize {
    std::env::var("MAX_LIVE_CHUNK_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(25 * 1024 * 1024)
}

// ── tables ─────────────────────────────────────────────────────────────────────────────────────────────────────────

/// `live_segments` (idempotent; also made at start-up). Additive columns are added with a `PRAGMA table_info` check.
pub(crate) fn ensure_tables(db: &Connection) -> bool {
    let ok = db
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS live_segments (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                world_id INTEGER NOT NULL, game_session_id INTEGER NOT NULL,
                recording_id TEXT NOT NULL, seg_index INTEGER NOT NULL,
                started_at_ms INTEGER NOT NULL DEFAULT 0,
                duration_ms INTEGER NOT NULL DEFAULT 0,
                audio_rel TEXT NOT NULL DEFAULT '',
                audio_bytes INTEGER NOT NULL DEFAULT 0,
                keep_audio INTEGER NOT NULL DEFAULT 1,
                status TEXT NOT NULL DEFAULT 'stored',
                attempts INTEGER NOT NULL DEFAULT 0,
                text TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
                model TEXT NOT NULL DEFAULT '',
                stats_json TEXT NOT NULL DEFAULT '{}',
                meta_json TEXT NOT NULL DEFAULT '{}',
                created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0,
                UNIQUE(game_session_id, recording_id, seg_index));
            CREATE INDEX IF NOT EXISTS ix_live_segments_queue ON live_segments(status, game_session_id, recording_id, seg_index);",
        )
        .is_ok();
    ok
}

/// Segments the previous process was transcribing go back to `stored` (called at start-up)
pub fn sweep(db: &Connection) -> usize {
    if !ensure_tables(db) {
        return 0;
    }
    db.execute("UPDATE live_segments SET status = 'stored', updated_at = ?1 WHERE status = 'transcribing'", [now_ms()]).unwrap_or(0)
}

// ── access ─────────────────────────────────────────────────────────────────────────────────────────────────────────

struct Access {
    wid: i64,
}

/// The session editor rule. 401 signed out; 404 for a missing session or a session of a world the person cannot edit; 403 for a member of the same (active) world.
fn access(db: &Connection, cfg: &Config, method: &Method, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, sid: i64) -> Result<Access, Response<Body>> {
    let Some(p) = crate::layout::build(db, cfg, method.as_str(), uri, headers, now_secs() as u64).filter(|p| p.user_id > 0) else {
        return Err(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let Some(wid) = db.query_row("SELECT world_id FROM game_sessions WHERE id = ?1", [sid], |r| r.get::<_, i64>(0)).ok() else {
        return Err(crate::idpages::refusal(404));
    };
    let world = db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok();
    let Some(world) = world else { return Err(crate::idpages::refusal(404)) };
    if crate::mic::is_session_editor(&p, &world) {
        return Ok(Access { wid });
    }
    let active = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64());
    if active == Some(wid) {
        Err(detail(StatusCode::FORBIDDEN, "Only people who can edit this world's sessions may use the recording."))
    } else {
        Err(crate::idpages::refusal(404))
    }
}

// ── serve ──────────────────────────────────────────────────────────────────────────────────────────────────────────

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse(&method, uri.path())?;
    let limit = match route {
        Route::Upload(_) => max_chunk_bytes() + (1 << 20),
        _ => 64 * 1024,
    };
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), limit).await {
            Ok(b) => b,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "File too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    let c2 = cfg.clone();
    let (resp, kick_now) = tokio::task::spawn_blocking(move || blocking(&c2, route, &method, &uri, &headers, &body)).await.ok()?;
    if kick_now {
        kick(cfg);
    }
    Some(resp)
}

fn blocking(cfg: &Config, route: Route, method: &Method, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> (Response<Body>, bool) {
    let Some(db) = crate::writes::open(cfg) else { return (detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable"), false) };
    let sid = match route {
        Route::Upload(s) | Route::Status(s) | Route::Retry(s) => s,
    };
    let acc = match access(&db, cfg, method, uri, headers, sid) {
        Ok(a) => a,
        Err(r) => return (r, false),
    };
    if !ensure_tables(&db) {
        return (detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the recording tables"), false);
    }
    match route {
        Route::Upload(_) => upload(cfg, &db, sid, &acc, headers, body),
        Route::Status(_) => (status(&db, sid, uri), false),
        Route::Retry(_) => retry(&db, sid, body),
    }
}

fn is_rid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The client's per-segment measurements: a JSON object of at most 4 KB, only the known keys, each of a plain type
pub(crate) fn clean_stats(raw: &str) -> Value {
    if raw.len() > MAX_STATS_BYTES {
        return json!({});
    }
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(raw) else { return json!({}) };
    let mut out = Map::new();
    for k in ["speech_ratio", "peak_db", "noise_db", "clipped_ratio", "gap_before_ms"] {
        if let Some(n) = o.get(k).and_then(|v| v.as_f64()).filter(|n| n.is_finite()) {
            out.insert(k.into(), json!(n));
        }
    }
    for k in ["quality", "label", "preset"] {
        if let Some(s) = o.get(k).and_then(|v| v.as_str()) {
            out.insert(k.into(), json!(s.chars().take(160).collect::<String>()));
        }
    }
    if let Some(b) = o.get("silent").and_then(|v| v.as_bool()) {
        out.insert("silent".into(), json!(b));
    }
    if let Some(a) = o.get("gap_kinds").and_then(|v| v.as_array()) {
        let kinds: Vec<Value> = a.iter().filter_map(|v| v.as_str()).take(8).map(|s| json!(s.chars().take(40).collect::<String>())).collect();
        out.insert("gap_kinds".into(), Value::Array(kinds));
    }
    Value::Object(out)
}

fn waiting_count(db: &Connection, sid: i64) -> i64 {
    db.query_row("SELECT COUNT(*) FROM live_segments WHERE game_session_id = ?1 AND status IN ('stored', 'transcribing')", [sid], |r| r.get(0)).unwrap_or(0)
}

fn upload(cfg: &Config, db: &Connection, sid: i64, acc: &Access, headers: &axum::http::HeaderMap, body: &[u8]) -> (Response<Body>, bool) {
    let bad = |m: &str| (detail(StatusCode::BAD_REQUEST, m), false);
    let Some((f, files)) = crate::form::parse_multipart(headers, body) else { return bad("Send the segment as a multipart form with a file field.") };
    let Some(file) = files.iter().find(|x| x.name == "file") else { return bad("No file uploaded") };
    let rid = f.get("recording_id").unwrap_or("").to_string();
    if !is_rid(&rid) {
        return bad("Invalid recording id");
    }
    let idx = match f.get("segment_index").and_then(crate::form::py_int) {
        Some(i) if i >= 0 => i,
        _ => return bad("Invalid segment index"),
    };
    let num = |k: &str| f.get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| n.is_finite() && *n >= 0.0).map(|n| n as i64).unwrap_or(0);
    let (started_at_ms, duration_ms) = (num("started_at_ms"), num("duration_ms"));
    let keep = !f.get("keep_audio").unwrap_or("").trim().is_empty() && f.get("keep_audio") != Some("0");
    let stats = clean_stats(f.get("stats").unwrap_or(""));
    let ext = std::path::Path::new(&file.filename).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_else(|| ".webm".into());
    if !crate::ai::LIVE_AUDIO_EXTS.contains(&ext.as_str()) {
        let mut allowed: Vec<&str> = crate::ai::LIVE_AUDIO_EXTS.to_vec();
        allowed.sort();
        return bad(&format!("Unsupported audio type '{ext}' \u{2014} allowed: {}", allowed.join(", ")));
    }
    if file.data.is_empty() {
        return bad("No audio to store");
    }
    if file.data.len() > max_chunk_bytes() {
        return (detail(StatusCode::PAYLOAD_TOO_LARGE, "File too large"), false);
    }
    // a finished segment is never written again
    let existing: Option<String> = db
        .query_row("SELECT status FROM live_segments WHERE game_session_id = ?1 AND recording_id = ?2 AND seg_index = ?3", params![sid, rid, idx], |r| r.get(0))
        .optional()
        .ok()
        .flatten();
    if let Some(st) = existing.as_deref().filter(|s| ["done", "silent", "transcribing"].contains(s)) {
        return (reply(StatusCode::OK, &json!({"stored": true, "status": st, "duplicate": true})), false);
    }
    let Some(root) = cfg.db_path.parent() else { return (detail(StatusCode::INTERNAL_SERVER_ERROR, "No uploads folder"), false) };
    let uploads = root.join("uploads");
    if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&uploads)) {
        let reserve = crate::disk::reserve_bytes();
        if free < (file.data.len() as u64).saturating_add(reserve) {
            return (
                detail(
                    StatusCode::from_u16(507).unwrap(),
                    &format!("Not enough free disk space to store this recording segment (ND_MIN_FREE_MB={}). It is kept in your browser; free some space and it will be sent again.", reserve / (1024 * 1024)),
                ),
                false,
            );
        }
    }
    let dir = uploads.join("live").join(sid.to_string()).join(&rid);
    let dest = dir.join(format!("{idx:06}{ext}"));
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&dest, &file.data)) {
        return (
            detail(StatusCode::from_u16(507).unwrap(), &format!("Couldn't store this segment ({e}) \u{2014} the server's disk may be full. It is kept in your browser and will be sent again.")),
            false,
        );
    }
    let rel = format!("live/{sid}/{rid}/{idx:06}{ext}");
    let now = now_ms();
    let r = db.execute(
        "INSERT INTO live_segments (world_id, game_session_id, recording_id, seg_index, started_at_ms, duration_ms, audio_rel, audio_bytes, keep_audio, status, attempts, text, error, stats_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'stored', 0, '', '', ?10, ?11, ?12)
         ON CONFLICT(game_session_id, recording_id, seg_index) DO UPDATE SET started_at_ms = excluded.started_at_ms, duration_ms = excluded.duration_ms,
           audio_rel = excluded.audio_rel, audio_bytes = excluded.audio_bytes, keep_audio = excluded.keep_audio, status = 'stored', attempts = 0, error = '',
           stats_json = excluded.stats_json, updated_at = excluded.updated_at",
        params![acc.wid, sid, rid, idx, started_at_ms, duration_ms, rel, file.data.len() as i64, keep as i64, stats.to_string(), now / 1000, now],
    );
    if r.is_err() {
        return (detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the segment"), false);
    }
    if keep {
        if let Some(gs) = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [sid], |r| crate::layout::row_map(r)).ok() {
            if let Some(mut list) = crate::edits::live_audio_files(&gs) {
                if !list.contains(&rel) {
                    list.push(rel);
                    let _ = crate::orm::update(db, "game_sessions", sid, &[("live_audio_files_json", rusqlite::types::Value::Text(nd_render::py_dumps(&json!(list))))]);
                }
            }
        }
    }
    (reply(StatusCode::OK, &json!({"stored": true, "status": "stored", "waiting": waiting_count(db, sid)})), true)
}

fn status(db: &Connection, sid: i64, uri: &axum::http::Uri) -> Response<Body> {
    let since = crate::pages::query_param(uri, "since").and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0);
    // a segment that was waited for in vain (an earlier one never arrived) lets the later ones through after a while
    let committed = commit_ready(db, sid);
    let mut stmt = match db.prepare(
        "SELECT recording_id, seg_index, status, text, error, duration_ms, started_at_ms, updated_at, stats_json, meta_json FROM live_segments
         WHERE game_session_id = ?1 AND updated_at > ?2 ORDER BY started_at_ms, recording_id, seg_index",
    ) {
        Ok(s) => s,
        Err(_) => return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the segments"),
    };
    let rows: Vec<Value> = stmt
        .query_map(params![sid, since], |r| {
            let obj = |s: String| serde_json::from_str::<Value>(&s).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
            let meta = obj(r.get::<_, String>(9)?);
            Ok(json!({"recording_id": r.get::<_, String>(0)?, "index": r.get::<_, i64>(1)?, "status": r.get::<_, String>(2)?, "text": r.get::<_, String>(3)?,
                "error": r.get::<_, String>(4)?, "duration_ms": r.get::<_, i64>(5)?, "started_at_ms": r.get::<_, i64>(6)?, "updated_at": r.get::<_, i64>(7)?,
                "stats": obj(r.get::<_, String>(8)?), "flags": meta.get("flags").cloned().unwrap_or_else(|| json!([]))}))
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default();
    let failed: i64 = db.query_row("SELECT COUNT(*) FROM live_segments WHERE game_session_id = ?1 AND status = 'failed'", [sid], |r| r.get(0)).unwrap_or(0);
    let transcript: Option<String> = if since == 0 || !rows.is_empty() || committed {
        db.query_row("SELECT COALESCE(live_transcript, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).ok()
    } else {
        None
    };
    reply(StatusCode::OK, &json!({"segments": rows, "transcript": transcript, "waiting": waiting_count(db, sid), "failed": failed, "now": now_secs(), "now_ms": now_ms()}))
}

fn retry(db: &Connection, sid: i64, body: &[u8]) -> (Response<Body>, bool) {
    let input: Value = if body.is_empty() { json!({}) } else { serde_json::from_slice(body).unwrap_or(Value::Null) };
    let Value::Object(o) = input else { return (detail(StatusCode::BAD_REQUEST, "Send a JSON object"), false) };
    let rid = o.get("recording_id").and_then(|v| v.as_str()).map(str::to_string);
    let idx = o.get("index").and_then(|v| v.as_i64());
    if rid.as_deref().is_some_and(|r| !is_rid(r)) {
        return (detail(StatusCode::BAD_REQUEST, "Invalid recording id"), false);
    }
    let n = db
        .execute(
            "UPDATE live_segments SET status = 'stored', attempts = 0, error = '', updated_at = ?1 WHERE game_session_id = ?2 AND status = 'failed'
             AND (?3 IS NULL OR recording_id = ?3) AND (?4 IS NULL OR seg_index = ?4)",
            params![now_ms(), sid, rid, idx],
        )
        .unwrap_or(0);
    (reply(StatusCode::OK, &json!({"requeued": n, "waiting": waiting_count(db, sid)})), n > 0)
}

// ── the transcript in order ────────────────────────────────────────────────────────────────────────────────────────

fn gap_wait_secs() -> i64 {
    std::env::var("ND_LIVE_GAP_WAIT_SECS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(120)
}

fn terminal(status: &str) -> bool {
    matches!(status, "done" | "silent" | "failed")
}

/// What `commit_ready` decides, pure so it is tested alone: given a recording's segments `(index, status, text, created_at)` in index order, the keys already
/// in the transcript and the time, which segments to append now (their index, text), and which keys to remember.
pub(crate) fn plan_commit(rid: &str, rows: &[(i64, String, String, i64)], keys: &[String], now: i64, gap_wait: i64) -> Vec<(i64, String)> {
    let mut out = vec![];
    let mut next = 0i64;
    for (idx, status, text, created) in rows {
        if *idx > next && now - *created < gap_wait {
            break; // an earlier segment has not arrived yet
        }
        if !terminal(status) {
            break;
        }
        next = idx + 1;
        let key = format!("{rid}:{idx}");
        if keys.contains(&key) {
            continue;
        }
        if status == "done" || status == "silent" {
            out.push((*idx, if status == "done" { text.clone() } else { String::new() }));
        }
    }
    out
}

/// Appends every segment that became eligible to `live_transcript` (a space between texts, as the older route did) and remembers its key in
/// `live_transcript_segments_json`. True when the transcript changed.
pub(crate) fn commit_ready(db: &Connection, sid: i64) -> bool {
    let Some((mut transcript, raw_keys)) = db
        .query_row("SELECT COALESCE(live_transcript, ''), COALESCE(live_transcript_segments_json, '') FROM game_sessions WHERE id = ?1", [sid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .ok()
    else {
        return false;
    };
    let mut keys: Vec<String> = match serde_json::from_str::<Value>(&raw_keys) {
        Ok(Value::Array(a)) => a.iter().map(|k| match k { Value::String(s) => s.clone(), o => o.to_string() }).collect(),
        _ => vec![],
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT recording_id, seg_index, status, text, created_at FROM live_segments WHERE game_session_id = ?1
         ORDER BY (SELECT MIN(s2.started_at_ms) FROM live_segments s2 WHERE s2.game_session_id = live_segments.game_session_id AND s2.recording_id = live_segments.recording_id), recording_id, seg_index",
    ) else {
        return false;
    };
    let all: Vec<(String, i64, String, String, i64)> = stmt
        .query_map([sid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default();
    let now = now_secs();
    let mut changed = false;
    let mut i = 0;
    while i < all.len() {
        let rid = all[i].0.clone();
        let mut j = i;
        while j < all.len() && all[j].0 == rid {
            j += 1;
        }
        let rows: Vec<(i64, String, String, i64)> = all[i..j].iter().map(|(_, idx, st, tx, c)| (*idx, st.clone(), tx.clone(), *c)).collect();
        for (idx, text) in plan_commit(&rid, &rows, &keys, now, gap_wait_secs()) {
            if !text.is_empty() {
                if !transcript.is_empty() {
                    transcript.push(' ');
                }
                transcript.push_str(&text);
            }
            keys.push(format!("{rid}:{idx}"));
            changed = true;
        }
        i = j;
    }
    if changed {
        let _ = db.execute(
            "UPDATE game_sessions SET live_transcript = ?1, live_transcript_segments_json = ?2 WHERE id = ?3",
            params![transcript, nd_render::py_dumps(&json!(keys)), sid],
        );
    }
    changed
}

// ── the worker ─────────────────────────────────────────────────────────────────────────────────────────────────────

/// ffmpeg's loudest sample at or below this (dB) confirms a segment the browser called silent
const SILENT_MAX_DB: f64 = -45.0;

fn add_flag(meta: &mut Value, flag: &str) {
    if !meta.is_object() {
        *meta = json!({});
    }
    let flags = meta["flags"].as_array().cloned().unwrap_or_default();
    if !flags.iter().any(|f| f.as_str() == Some(flag)) {
        let mut f = flags;
        f.push(json!(flag));
        meta["flags"] = Value::Array(f);
    }
}

/// What to keep of a transcribed text: a known silence-hallucination on a mostly silent segment is dropped (the raw text stays in `meta.raw_text`);
/// the same phrase on a segment with speech is kept and only flagged. Returns the text to store and the new meta.
pub(crate) fn judge_text(text: String, stats: &Value, mut meta: Value) -> (String, Value) {
    if crate::stt::hallucination_only(&text) {
        let ratio = stats.get("speech_ratio").and_then(|v| v.as_f64());
        if ratio.is_some_and(|r| r < 0.2) {
            meta["raw_text"] = json!(text);
            add_flag(&mut meta, "hallucination_removed");
            return (String::new(), meta);
        }
        add_flag(&mut meta, "hallucination_suspect");
    }
    (text, meta)
}

/// One worker per database file (a process has one in production; a test run has one per temporary database)
fn running() -> &'static std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>> {
    static R: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<std::path::PathBuf>>> = std::sync::OnceLock::new();
    R.get_or_init(Default::default)
}
fn claim(path: &std::path::Path) -> bool {
    running().lock().map(|mut s| s.insert(path.to_path_buf())).unwrap_or(false)
}
fn release(path: &std::path::Path) {
    if let Ok(mut s) = running().lock() {
        s.remove(path);
    }
}

fn retry_base_ms() -> u64 {
    std::env::var("ND_LIVE_RETRY_BASE_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(5000)
}

/// The wait before the next try of a segment Studio could not take: 5 s, 10 s, 20 s, 40 s, then 60 s at most (scaled by `ND_LIVE_RETRY_BASE_MS`)
pub(crate) fn backoff_ms(attempts: i64, base: u64) -> u64 {
    base.saturating_mul(1u64 << (attempts - 1).clamp(0, 4)).min(base.max(60_000))
}

struct Row {
    id: i64,
    sid: i64,
    wid: i64,
    audio_rel: String,
    keep_audio: bool,
    model: String,
    attempts: i64,
    stats: Value,
    meta: Value,
}

fn next_row(db: &Connection) -> Option<Row> {
    db.query_row(
        "SELECT id, game_session_id, world_id, audio_rel, keep_audio, model, attempts, stats_json, meta_json FROM live_segments WHERE status = 'stored'
         ORDER BY game_session_id, (SELECT MIN(s2.started_at_ms) FROM live_segments s2 WHERE s2.game_session_id = live_segments.game_session_id AND s2.recording_id = live_segments.recording_id), recording_id, seg_index LIMIT 1",
        [],
        |r| {
            let obj = |s: String| serde_json::from_str::<Value>(&s).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
            Ok(Row { id: r.get(0)?, sid: r.get(1)?, wid: r.get(2)?, audio_rel: r.get(3)?, keep_audio: r.get::<_, i64>(4)? != 0, model: r.get(5)?, attempts: r.get(6)?, stats: obj(r.get(7)?), meta: obj(r.get(8)?) })
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// Starts the background worker when it is not running. It stops by itself when no `stored` segment is left (or there is no Studio key).
pub fn kick(cfg: Arc<Config>) {
    if !claim(&cfg.db_path) {
        return;
    }
    tokio::spawn(async move {
        loop {
            let blocked = worker(&cfg).await;
            release(&cfg.db_path);
            // a segment stored between the last look and the flag going down must not wait for the next kick
            let c2 = cfg.clone();
            let more = !blocked && tokio::task::spawn_blocking(move || crate::writes::open(&c2).is_some_and(|db| ensure_tables(&db) && next_row(&db).is_some())).await.unwrap_or(false);
            if !more || !claim(&cfg.db_path) {
                break;
            }
        }
    });
}

async fn blocking_db<T: Send + 'static>(cfg: &Arc<Config>, f: impl FnOnce(&Connection) -> T + Send + 'static) -> Option<T> {
    let c = cfg.clone();
    tokio::task::spawn_blocking(move || crate::writes::open(&c).map(|db| f(&db))).await.ok().flatten()
}

/// Works through the `stored` segments. Returns true when it stopped because there is no backend (nothing to retry until a key is set).
async fn worker(cfg: &Arc<Config>) -> bool {
    loop {
        let Some(row) = blocking_db(cfg, |db| if ensure_tables(db) { next_row(db) } else { None }).await.flatten() else { return false };
        let backend = blocking_db(cfg, |db| crate::ai::backend(db)).await.flatten();
        let Some(backend) = backend else { return true };
        let model = if row.model.is_empty() { crate::stt::stt_model(cfg) } else { row.model.clone() };
        let id = row.id;
        let _ = blocking_db(cfg, move |db| db.execute("UPDATE live_segments SET status = 'transcribing', updated_at = ?1 WHERE id = ?2", params![now_ms(), id])).await;
        let Some(root) = cfg.db_path.parent().map(|p| p.join("uploads")) else { return true };
        let path = root.join(&row.audio_rel);
        // A segment the browser called silent is checked by ffmpeg before the GPU is spared (the client alone is never trusted)
        if row.stats.get("silent").and_then(|v| v.as_bool()) == Some(true) {
            if let Some(loudest) = crate::stt::max_volume_db(&path).await.filter(|v| *v <= SILENT_MAX_DB) {
                let mut meta = row.meta.clone();
                add_flag(&mut meta, "mostly_silence");
                meta["max_volume_db"] = json!(loudest);
                let (sid, keep) = (row.sid, row.keep_audio);
                if !keep {
                    let _ = std::fs::remove_file(&path);
                }
                let _ = blocking_db(cfg, move |db| {
                    let _ = db.execute(
                        "UPDATE live_segments SET status = 'silent', text = '', error = '', meta_json = ?1, audio_rel = CASE WHEN ?2 = 0 THEN '' ELSE audio_rel END, updated_at = ?3 WHERE id = ?4",
                        params![meta.to_string(), keep as i64, now_ms(), id],
                    );
                    commit_ready(db, sid);
                })
                .await;
                continue;
            }
        }
        // the world's language (and timed segments) when Studio was probed to accept them
        let (wid, sid0, m2) = (row.wid, row.sid, model.clone());
        let opts = blocking_db(cfg, move |db| crate::mic::options_for(db, wid, &m2, Some(sid0))).await.unwrap_or_default();
        let result = {
            let _one_at_a_time = crate::ai::live_stt_lock().lock().await;
            crate::stt::one_file_with(&backend, &path, &model, &opts).await
        };
        let (sid, keep, attempts, rel) = (row.sid, row.keep_audio, row.attempts, row.audio_rel.clone());
        match result {
            Ok(r) => {
                let text = crate::edits::py_strip_pub(&crate::stt::collapse_repeats(&r.text));
                let (text, mut meta) = judge_text(text, &row.stats, row.meta.clone());
                // names the campaign knows that the text seems to misspell (never edits the text; shown in the review view)
                let (wid1, sid1, heard) = (row.wid, row.sid, text.clone());
                if !heard.is_empty() {
                    let sugg = blocking_db(cfg, move |db| { let names = crate::mic::vocabulary(db, wid1, Some(sid1)); crate::mic::suggest_names(&heard, &names) }).await.unwrap_or_default();
                    if !sugg.is_empty() {
                        meta["name_suggestions"] = json!(sugg.iter().map(|(h, n)| json!([h, n])).collect::<Vec<_>>());
                    }
                }
                // timed pieces (for click-to-seek, MIC-22): [[start s, end s, text], ...]
                if let Some(segs) = &r.segments {
                    meta["words"] = json!(segs.iter().map(|(a, b, t)| json!([a, b, t])).collect::<Vec<_>>());
                }
                if !keep {
                    let _ = std::fs::remove_file(&path);
                }
                let _ = blocking_db(cfg, move |db| {
                    let _ = db.execute(
                        "UPDATE live_segments SET status = 'done', text = ?1, error = '', meta_json = ?5, audio_rel = CASE WHEN ?2 = 0 THEN '' ELSE audio_rel END, updated_at = ?3 WHERE id = ?4",
                        params![text, keep as i64, now_ms(), id, meta.to_string()],
                    );
                    commit_ready(db, sid);
                })
                .await;
                let _ = rel;
            }
            Err(e) if e.retryable && attempts + 1 < MAX_ATTEMPTS => {
                let msg = e.message.clone();
                let next = attempts + 1;
                let _ = blocking_db(cfg, move |db| db.execute("UPDATE live_segments SET status = 'stored', attempts = ?1, error = ?2, updated_at = ?3 WHERE id = ?4", params![next, msg, now_ms(), id])).await;
                tokio::time::sleep(std::time::Duration::from_millis(backoff_ms(next, retry_base_ms()))).await;
            }
            Err(e) => {
                let msg = e.message.clone();
                let next = attempts + 1;
                let _ = blocking_db(cfg, move |db| {
                    let _ = db.execute("UPDATE live_segments SET status = 'failed', attempts = ?1, error = ?2, updated_at = ?3 WHERE id = ?4", params![next, msg, now_ms(), id]);
                    commit_ready(db, sid);
                })
                .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(idx: i64, st: &str, text: &str, created: i64) -> (i64, String, String, i64) {
        (idx, st.into(), text.into(), created)
    }

    #[test]
    fn commit_waits_for_earlier_segments() {
        let rid = "a".repeat(32);
        // segment 1 is done but 0 has not arrived: nothing yet
        assert!(plan_commit(&rid, &[row(1, "done", "two", 1000)], &[], 1010, 120).is_empty());
        // 0 is still being transcribed: nothing
        assert!(plan_commit(&rid, &[row(0, "transcribing", "", 1000), row(1, "done", "two", 1000)], &[], 1010, 120).is_empty());
        // 0 done: both, in order
        let both = plan_commit(&rid, &[row(0, "done", "one", 1000), row(1, "done", "two", 1000)], &[], 1010, 120);
        assert_eq!(both, vec![(0, "one".to_string()), (1, "two".to_string())]);
        // a key already in the transcript is not appended again
        let again = plan_commit(&rid, &[row(0, "done", "one", 1000), row(1, "done", "two", 1000)], &[format!("{rid}:0")], 1010, 120);
        assert_eq!(again, vec![(1, "two".to_string())]);
        // a missing segment that never comes stops blocking after the wait
        assert_eq!(plan_commit(&rid, &[row(1, "done", "two", 1000)], &[], 1200, 120), vec![(1, "two".to_string())]);
        // a failed segment lets the later ones through and is not appended; a silent one is remembered with no text
        let mixed = plan_commit(&rid, &[row(0, "failed", "", 1000), row(1, "silent", "", 1000), row(2, "done", "three", 1000)], &[], 1010, 120);
        assert_eq!(mixed, vec![(1, String::new()), (2, "three".to_string())]);
    }

    #[test]
    fn a_hallucination_is_dropped_only_on_mostly_silent_audio() {
        let (t, m) = judge_text("Thanks for watching!".into(), &json!({"speech_ratio": 0.05}), json!({}));
        assert_eq!(t, "");
        assert_eq!(m["raw_text"], "Thanks for watching!");
        assert_eq!(m["flags"], json!(["hallucination_removed"]));
        let (t, m) = judge_text("Thanks for watching!".into(), &json!({"speech_ratio": 0.6}), json!({}));
        assert_eq!(t, "Thanks for watching!");
        assert_eq!(m["flags"], json!(["hallucination_suspect"]));
        let (t, m) = judge_text("Thanks for watching!".into(), &json!({}), json!({}));
        assert_eq!((t.as_str(), m["flags"].clone()), ("Thanks for watching!", json!(["hallucination_suspect"])), "no stats: keep it, flag it");
        let (t, m) = judge_text("The goblin attacks".into(), &json!({"speech_ratio": 0.0}), json!({}));
        assert_eq!(t, "The goblin attacks");
        assert!(m.get("flags").is_none());
    }

    #[test]
    fn the_retry_wait_grows_and_is_capped() {
        assert_eq!(backoff_ms(1, 5000), 5000);
        assert_eq!(backoff_ms(2, 5000), 10000);
        assert_eq!(backoff_ms(5, 5000), 60000);
        assert_eq!(backoff_ms(19, 5000), 60000);
        assert_eq!(backoff_ms(3, 10), 40);
    }

    #[test]
    fn stats_keep_only_known_keys_of_plain_types() {
        let s = clean_stats(r#"{"speech_ratio":0.4,"peak_db":-12,"silent":true,"quality":"wideband","evil":"x","gap_kinds":["mic-lost",5],"label":{"a":1}}"#);
        assert_eq!(s["speech_ratio"], 0.4);
        assert_eq!(s["silent"], true);
        assert_eq!(s["quality"], "wideband");
        assert_eq!(s["gap_kinds"], json!(["mic-lost"]));
        assert!(s.get("evil").is_none() && s.get("label").is_none());
        assert_eq!(clean_stats("not json"), json!({}));
        assert_eq!(clean_stats(&format!("{{\"label\":\"{}\"}}", "x".repeat(5000))), json!({}), "over 4 KB is dropped");
    }
}
