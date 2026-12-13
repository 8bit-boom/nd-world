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
//! * `POST /api/sessions/<sid>/live-audio/delete`: deletes the raw audio files, keeps every text (refused while segments are still waiting)
//! * `POST /api/sessions/<sid>/live/retranscribe`: `{model?, recording_id?}`: queues the segments that still have audio again, with another model
//! * `GET  /api/sessions/<sid>/live/segments/<rid>/<idx>/audio`: one stored segment's audio (Range works: an `<audio>` element seeks) (MIC-22)
//! * `POST /api/sessions/<sid>/live/segments/<rid>/<idx>/meta`: `{speaker?, kind?: "ic"|"table"|"rules"|"", text?}` the GM's tags and text fix for one segment (MIC-22)
//! * `POST /api/sessions/<sid>/live/marks`: `{recording_id?, at_ms, kind: "bookmark"|"note", text}` a bookmark or a quick note at a moment (MIC-20); `POST .../live/marks/<id>/delete`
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
    DeleteAudio(i64),
    Retranscribe(i64),
    Marks(i64),
    MarkDelete(i64, i64),
    SegAudio(i64, String, i64),
    SegMeta(i64, String, i64),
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
        ("POST", "live-audio/delete") => Some(Route::DeleteAudio(sid)),
        ("POST", "live/retranscribe") => Some(Route::Retranscribe(sid)),
        ("POST", "live/marks") => Some(Route::Marks(sid)),
        (m, t) if (m == "GET" || m == "POST") && t.starts_with("live/segments/") => {
            let parts: Vec<&str> = t.split('/').collect();
            if parts.len() != 5 || !is_rid(parts[2]) {
                return None;
            }
            let idx = sid_of(parts[3])?;
            match (m, parts[4]) {
                ("GET", "audio") => Some(Route::SegAudio(sid, parts[2].to_string(), idx)),
                ("POST", "meta") => Some(Route::SegMeta(sid, parts[2].to_string(), idx)),
                _ => None,
            }
        }
        ("POST", t) if t.starts_with("live/marks/") && t.ends_with("/delete") => {
            let mid = t.strip_prefix("live/marks/")?.strip_suffix("/delete")?;
            Some(Route::MarkDelete(sid, sid_of(mid)?))
        }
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
            CREATE INDEX IF NOT EXISTS ix_live_segments_queue ON live_segments(status, game_session_id, recording_id, seg_index);
            CREATE TABLE IF NOT EXISTS live_marks (
                id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, game_session_id INTEGER NOT NULL,
                recording_id TEXT NOT NULL DEFAULT '', at_ms INTEGER NOT NULL, kind TEXT NOT NULL DEFAULT 'bookmark', text TEXT NOT NULL DEFAULT '',
                user_id INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL DEFAULT 0);
            CREATE INDEX IF NOT EXISTS ix_live_marks_session ON live_marks(game_session_id, at_ms);",
        )
        .is_ok();
    if ok {
        // the text the session had before it got structured segments (written by the older route); kept apart so the rendered transcript can start with it
        let has: i64 = db.query_row("SELECT COUNT(*) FROM pragma_table_info('game_sessions') WHERE name = 'live_transcript_legacy'", [], |r| r.get(0)).unwrap_or(1);
        if has == 0 {
            let _ = db.execute("ALTER TABLE game_sessions ADD COLUMN live_transcript_legacy TEXT", []);
        }
    }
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
    uid: i64,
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
        return Ok(Access { wid, uid: p.user_id });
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
    if let Route::SegAudio(sid, rid, idx) = &route {
        let (c2, m2, u2, h2, rid2, sid2, idx2) = (cfg.clone(), method.clone(), uri.clone(), headers.clone(), rid.clone(), *sid, *idx);
        let found = tokio::task::spawn_blocking(move || segment_audio_path(&c2, &m2, &u2, &h2, sid2, &rid2, idx2)).await.ok()?;
        return Some(match found {
            Err(r) => r,
            Ok(path) => {
                let ctype = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
                    "webm" => Some("audio/webm"),
                    "ogg" => Some("audio/ogg"),
                    "m4a" | "mp4" => Some("audio/mp4"),
                    "wav" => Some("audio/wav"),
                    _ => None,
                };
                let extra = crate::files::Extra { content_type: ctype.map(str::to_string), headers: vec![(header::CACHE_CONTROL, header::HeaderValue::from_static("private, no-store"))] };
                crate::files::send(&method, &headers, &path, extra).await.unwrap_or_else(|| detail(StatusCode::NOT_FOUND, "The audio of this segment is gone"))
            }
        });
    }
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
        Route::Upload(s) | Route::Status(s) | Route::Retry(s) | Route::DeleteAudio(s) | Route::Retranscribe(s) | Route::Marks(s) | Route::MarkDelete(s, _) | Route::SegAudio(s, _, _) | Route::SegMeta(s, _, _) => s,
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
        Route::DeleteAudio(_) => (delete_audio(cfg, &db, sid), false),
        Route::Retranscribe(_) => retranscribe(&db, sid, body),
        Route::Marks(_) => (add_mark(&db, sid, &acc, body), false),
        Route::MarkDelete(_, id) => (delete_mark(&db, sid, id), false),
        Route::SegMeta(_, rid, idx) => (segment_meta(&db, sid, &rid, idx, body), false),
        // the audio is answered by `serve` (an async file send); only the access check is made here
        Route::SegAudio(..) => (reply(StatusCode::OK, &json!({})), false),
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
    // the first structured segment of a session: whatever text it had so far becomes its "legacy" start (the transcript is rendered from the segments from now on)
    let _ = db.execute("UPDATE game_sessions SET live_transcript_legacy = COALESCE(live_transcript, '') WHERE id = ?1 AND live_transcript_legacy IS NULL", [sid]);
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
    let detail_on = crate::pages::query_param(uri, "detail").is_some_and(|v| v == "1");
    let since = crate::pages::query_param(uri, "since").and_then(|v| v.trim().parse::<i64>().ok()).unwrap_or(0);
    // a segment that was waited for in vain (an earlier one never arrived) lets the later ones through after a while
    // counted BEFORE the rows are read: a segment that finishes in between then shows as done with "waiting" still above 0 (the next poll settles it),
    // never as "transcribing" with nothing waiting
    let waiting = waiting_count(db, sid);
    let committed = commit_ready(db, sid);
    let mut stmt = match db.prepare(
        "SELECT recording_id, seg_index, status, text, error, duration_ms, started_at_ms, updated_at, stats_json, meta_json, audio_rel FROM live_segments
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
                "stats": obj(r.get::<_, String>(8)?), "flags": meta.get("flags").cloned().unwrap_or_else(|| json!([])),
                "audio": !r.get::<_, String>(10)?.is_empty(), "tags": segment_tags(&meta, detail_on)}))
        })
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default();
    let failed: i64 = db.query_row("SELECT COUNT(*) FROM live_segments WHERE game_session_id = ?1 AND status = 'failed'", [sid], |r| r.get(0)).unwrap_or(0);
    let transcript: Option<String> = if since == 0 || !rows.is_empty() || committed {
        db.query_row("SELECT COALESCE(live_transcript, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).ok()
    } else {
        None
    };
    let legacy: Option<String> = if transcript.is_some() { db.query_row("SELECT COALESCE(live_transcript_legacy, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).ok() } else { None };
    reply(StatusCode::OK, &json!({"segments": rows, "transcript": transcript, "legacy": legacy, "marks": marks_json(db, sid), "waiting": waiting, "failed": failed, "now": now_secs(), "now_ms": now_ms()}))
}

/// What the review view needs of a segment's meta: the GM's tags and text fix, the AI's guess (kind_source "ai"), the name suggestions; the timed pieces
/// (`words`, can be long) only when asked for (`?detail=1`)
fn segment_tags(meta: &Value, with_words: bool) -> Value {
    let mut o = Map::new();
    for k in ["speaker", "kind", "kind_source", "text_edited", "name_suggestions"] {
        if let Some(v) = meta.get(k) {
            o.insert(k.into(), v.clone());
        }
    }
    if with_words {
        if let Some(v) = meta.get("words") {
            o.insert("words".into(), v.clone());
        }
    }
    Value::Object(o)
}

/// The file of one stored segment, for an editor; the error is the answer to give
fn segment_audio_path(cfg: &Config, method: &Method, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, sid: i64, rid: &str, idx: i64) -> Result<std::path::PathBuf, Response<Body>> {
    let db = crate::writes::open(cfg).ok_or_else(|| detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable"))?;
    access(&db, cfg, method, uri, headers, sid)?;
    if !ensure_tables(&db) {
        return Err(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the recording tables"));
    }
    let rel: String = db.query_row("SELECT audio_rel FROM live_segments WHERE game_session_id = ?1 AND recording_id = ?2 AND seg_index = ?3", params![sid, rid, idx], |r| r.get(0)).optional().ok().flatten().unwrap_or_default();
    if rel.is_empty() || rel.starts_with('/') || rel.contains("..") || rel.contains('\\') {
        return Err(detail(StatusCode::NOT_FOUND, "No audio is stored for this segment"));
    }
    let root = cfg.db_path.parent().ok_or_else(|| detail(StatusCode::NOT_FOUND, "No uploads folder"))?.join("uploads");
    let path = root.join(&rel);
    if path.is_file() { Ok(path) } else { Err(detail(StatusCode::NOT_FOUND, "The audio of this segment is gone")) }
}

/// `{speaker?, kind?, text?}`: only the keys that are sent change. A kind set here is the GM's (`kind_source` "gm") and always wins over an AI label;
/// a text fix is kept apart (`text_edited`) and the original stays in `text`; sending the original text (or an empty one) removes the fix.
fn segment_meta(db: &Connection, sid: i64, rid: &str, idx: i64, body: &[u8]) -> Response<Body> {
    let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(body) else { return detail(StatusCode::BAD_REQUEST, "Send a JSON object") };
    let Some((id, text, meta_raw)) = db
        .query_row("SELECT id, text, meta_json FROM live_segments WHERE game_session_id = ?1 AND recording_id = ?2 AND seg_index = ?3", params![sid, rid, idx], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
        .optional()
        .ok()
        .flatten()
    else {
        return detail(StatusCode::NOT_FOUND, "No such segment");
    };
    let mut meta = serde_json::from_str::<Value>(&meta_raw).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    if let Some(v) = o.get("speaker") {
        let Some(sp) = v.as_str() else { return detail(StatusCode::BAD_REQUEST, "speaker must be text") };
        let sp: String = sp.chars().filter(|c| !c.is_control() && *c != '*').collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ");
        if sp.chars().count() > 60 {
            return detail(StatusCode::BAD_REQUEST, "A speaker name is at most 60 characters");
        }
        if sp.is_empty() { meta.as_object_mut().map(|m| m.remove("speaker")); } else { meta["speaker"] = json!(sp); }
    }
    if let Some(v) = o.get("kind") {
        match v.as_str() {
            Some("") => {
                if let Some(m) = meta.as_object_mut() {
                    m.remove("kind");
                    m.remove("kind_source");
                }
            }
            Some(k @ ("ic" | "table" | "rules")) => {
                meta["kind"] = json!(k);
                meta["kind_source"] = json!("gm");
            }
            _ => return detail(StatusCode::BAD_REQUEST, "kind must be ic, table, rules or empty"),
        }
    }
    if let Some(v) = o.get("text") {
        let Some(t) = v.as_str() else { return detail(StatusCode::BAD_REQUEST, "text must be text") };
        if t.chars().count() > 20000 {
            return detail(StatusCode::BAD_REQUEST, "A text fix is at most 20000 characters");
        }
        let t = t.trim();
        if t.is_empty() || t == text.trim() { meta.as_object_mut().map(|m| m.remove("text_edited")); } else { meta["text_edited"] = json!(t); }
    }
    if db.execute("UPDATE live_segments SET meta_json = ?1, updated_at = ?2 WHERE id = ?3", params![meta.to_string(), now_ms(), id]).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the change");
    }
    commit_ready(db, sid);
    reply(StatusCode::OK, &json!({"tags": segment_tags(&meta, false), "transcript": db.query_row("SELECT COALESCE(live_transcript, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get::<_, String>(0)).unwrap_or_default()}))
}

// ── bookmarks and notes (MIC-20) ───────────────────────────────────────────────────────────────────────────────────

struct Mark {
    id: i64,
    rid: String,
    at_ms: i64,
    kind: String,
    text: String,
}

fn load_marks(db: &Connection, sid: i64) -> Vec<Mark> {
    let Ok(mut st) = db.prepare("SELECT id, recording_id, at_ms, kind, text FROM live_marks WHERE game_session_id = ?1 ORDER BY at_ms, id") else { return vec![] };
    st.query_map([sid], |r| Ok(Mark { id: r.get(0)?, rid: r.get(1)?, at_ms: r.get(2)?, kind: r.get(3)?, text: r.get(4)? })).map(|it| it.flatten().collect()).unwrap_or_default()
}

fn marks_json(db: &Connection, sid: i64) -> Value {
    Value::Array(load_marks(db, sid).iter().map(|m| json!({"id": m.id, "recording_id": m.rid, "at_ms": m.at_ms, "kind": m.kind, "text": m.text})).collect())
}

/// `{recording_id?, at_ms, kind, text}`: a bookmark (text optional) or a note at the client's clock time of the moment
fn add_mark(db: &Connection, sid: i64, acc: &Access, body: &[u8]) -> Response<Body> {
    let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(body) else { return detail(StatusCode::BAD_REQUEST, "Send a JSON object") };
    let rid = o.get("recording_id").and_then(|v| v.as_str()).unwrap_or("");
    if !rid.is_empty() && !is_rid(rid) {
        return detail(StatusCode::BAD_REQUEST, "Invalid recording id");
    }
    let kind = o.get("kind").and_then(|v| v.as_str()).unwrap_or("bookmark");
    if kind != "bookmark" && kind != "note" {
        return detail(StatusCode::BAD_REQUEST, "kind must be bookmark or note");
    }
    let text: String = o.get("text").and_then(|v| v.as_str()).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() > 500 {
        return detail(StatusCode::BAD_REQUEST, "A note is at most 500 characters");
    }
    if kind == "note" && text.is_empty() {
        return detail(StatusCode::BAD_REQUEST, "A note needs some text");
    }
    let at_ms = o.get("at_ms").and_then(|v| v.as_i64()).filter(|n| *n >= 0).unwrap_or_else(now_ms);
    if db.execute("INSERT INTO live_marks (world_id, game_session_id, recording_id, at_ms, kind, text, user_id, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)", params![acc.wid, sid, rid, at_ms, kind, text, acc.uid, now_ms()]).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the mark");
    }
    let id = db.last_insert_rowid();
    commit_ready(db, sid);
    reply(StatusCode::OK, &json!({"id": id}))
}

fn delete_mark(db: &Connection, sid: i64, id: i64) -> Response<Body> {
    let n = db.execute("DELETE FROM live_marks WHERE id = ?1 AND game_session_id = ?2", params![id, sid]).unwrap_or(0);
    if n == 0 {
        return detail(StatusCode::NOT_FOUND, "No such mark");
    }
    commit_ready(db, sid);
    reply(StatusCode::OK, &json!({"deleted": id}))
}

fn mark_line(m: &Mark, base: i64) -> String {
    let at = clock((m.at_ms - base) / 1000, true);
    if m.text.is_empty() { format!("[\u{2605} {at}] bookmark") } else { format!("[\u{2605} {at}] {}", m.text) }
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

/// Deletes the raw audio of a session (every file under \`uploads/live/<sid>\`) and keeps every text. Refused while a segment is still to be transcribed.
fn delete_audio(cfg: &Config, db: &Connection, sid: i64) -> Response<Body> {
    if waiting_count(db, sid) > 0 {
        return detail(StatusCode::CONFLICT, "Still transcribing: try again when it is done");
    }
    let Some(root) = cfg.db_path.parent() else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "No uploads folder") };
    let dir = root.join("uploads").join("live").join(sid.to_string());
    let (bytes, _, _, _) = dir_stats(&dir);
    if dir.exists() && std::fs::remove_dir_all(&dir).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not delete the audio files");
    }
    let _ = db.execute("UPDATE game_sessions SET live_audio_files_json = '[]' WHERE id = ?1", [sid]);
    let _ = db.execute("UPDATE live_segments SET audio_rel = '', audio_bytes = 0 WHERE game_session_id = ?1", [sid]);
    reply(StatusCode::OK, &json!({"deleted_bytes": bytes}))
}

/// (bytes, files, oldest, newest modification time in seconds) of every file below a folder
pub(crate) fn dir_stats(dir: &std::path::Path) -> (u64, u64, i64, i64) {
    fn walk(d: &std::path::Path, acc: &mut (u64, u64, i64, i64)) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, acc);
            } else if let Ok(m) = e.metadata() {
                let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
                acc.0 += m.len();
                acc.1 += 1;
                acc.2 = if acc.2 == 0 { t } else { acc.2.min(t) };
                acc.3 = acc.3.max(t);
            }
        }
    }
    let mut acc = (0, 0, 0, 0);
    walk(dir, &mut acc);
    acc
}

/// Every finished segment that still has its audio goes back to \`stored\` to be transcribed again (with \`model\`, else the configured one); its old text is kept in
/// \`meta.prev_text\` and is what the transcript shows until the new text is there.
fn retranscribe(db: &Connection, sid: i64, body: &[u8]) -> (Response<Body>, bool) {
    let Value::Object(o) = (if body.is_empty() { json!({}) } else { serde_json::from_slice(body).unwrap_or(Value::Null) }) else { return (detail(StatusCode::BAD_REQUEST, "Send a JSON object"), false) };
    let model = o.get("model").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if model.len() > 120 || !model.chars().all(|c| c.is_ascii_alphanumeric() || "._:/@+-".contains(c)) {
        return (detail(StatusCode::BAD_REQUEST, "Unknown speech model name"), false);
    }
    let rid = o.get("recording_id").and_then(|v| v.as_str()).map(str::to_string);
    if rid.as_deref().is_some_and(|r| !is_rid(r)) {
        return (detail(StatusCode::BAD_REQUEST, "Invalid recording id"), false);
    }
    if waiting_count(db, sid) > 0 {
        return (detail(StatusCode::CONFLICT, "Still transcribing: try again when it is done"), false);
    }
    let Ok(mut st) = db.prepare("SELECT id, text, meta_json, duration_ms FROM live_segments WHERE game_session_id = ?1 AND status IN ('done', 'failed', 'silent') AND audio_rel != '' AND (?2 IS NULL OR recording_id = ?2)") else {
        return (detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the segments"), false);
    };
    let rows: Vec<(i64, String, String, i64)> = st.query_map(params![sid, rid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect()).unwrap_or_default();
    let (mut queued, mut ms) = (0i64, 0i64);
    for (id, text, meta, dur) in rows {
        let mut m = serde_json::from_str::<Value>(&meta).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
        if !text.is_empty() {
            m["prev_text"] = json!(text);
        }
        if db.execute("UPDATE live_segments SET status = 'stored', model = ?1, attempts = 0, error = '', meta_json = ?2, updated_at = ?3 WHERE id = ?4", params![model, m.to_string(), now_ms(), id]).is_ok() {
            queued += 1;
            ms += dur;
        }
    }
    (reply(StatusCode::OK, &json!({"queued": queued, "audio_seconds": ms / 1000})), queued > 0)
}

// ── the transcript in order ────────────────────────────────────────────────────────────────────────────────────────

fn gap_wait_secs() -> i64 {
    std::env::var("ND_LIVE_GAP_WAIT_SECS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(120)
}

/// `3725` -> "1:02:05", `15` -> "0:15" (an hour or more has hours; the offsets in a transcript always do)
pub(crate) fn clock(secs: i64, with_hours: bool) -> String {
    let secs = secs.max(0);
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    if h > 0 || with_hours { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// One stored segment as the transcript sees it
pub(crate) struct Seg {
    pub row_id: i64,
    pub idx: i64,
    pub status: String,
    pub text: String,
    pub created_at: i64,
    pub started_at_ms: i64,
    pub stats: Value,
    pub meta: Value,
}

impl Seg {
    /// The text this segment contributes, or None while it is not ready (stored/transcribing/failed with nothing to show).
    /// A segment being redone (re-transcribed) still shows its previous text until the new one is there.
    fn shown(&self) -> Option<String> {
        let edited = self.meta.get("text_edited").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty());
        match self.status.as_str() {
            "done" => Some(edited.map(str::to_string).unwrap_or_else(|| self.text.clone())),
            "silent" => Some(String::new()),
            _ => self.meta.get("prev_text").and_then(|v| v.as_str()).map(str::to_string),
        }
    }
}

/// Which segments of one recording (in index order) may be in the transcript now: stop at the first segment that is not ready, and at a missing earlier one
/// until it has been waited for. A failed segment is passed over (the GM sees it and can retry it). Pure, tested.
pub(crate) fn visible_indexes(segs: &[Seg], now: i64, gap_wait: i64) -> Vec<i64> {
    let mut out = vec![];
    let mut next = 0i64;
    for sg in segs {
        if sg.idx > next && now - sg.created_at < gap_wait {
            break; // an earlier segment has not arrived yet
        }
        if sg.status == "failed" && sg.shown().is_none() {
            next = sg.idx + 1;
            continue;
        }
        if sg.shown().is_none() {
            break;
        }
        next = sg.idx + 1;
        out.push(sg.idx);
    }
    out
}

fn gap_line(stats: &Value) -> Option<String> {
    let ms = stats.get("gap_before_ms").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if ms < 5000.0 {
        return None;
    }
    let mut kinds: Vec<String> = vec![];
    for k in stats.get("gap_kinds").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()) {
        if !kinds.iter().any(|x| x == k) {
            kinds.push(k.to_string());
        }
    }
    let why = if kinds.is_empty() { "gap".to_string() } else { kinds.join(", ") };
    Some(format!("[\u{2014} {} not recorded ({why}) \u{2014}]", clock((ms / 1000.0).round() as i64, false)))
}

/// The session's transcript as plain text (no HTML): the older text first, then each recording in order, each segment as its own paragraph
/// `[h:mm:ss] text` (the offset from the recording's first segment), with `[— 0:15 not recorded (mic-lost) —]` lines where audio is missing.
/// Bookmarks and notes (`meta.marks`, MIC-20) are interleaved by time as `[★ h:mm:ss] text`.
pub(crate) fn render_transcript(db: &Connection, sid: i64) -> String {
    render_parts(db, sid).iter().map(|p| p.line.as_str()).collect::<Vec<_>>().join("\n\n")
}

/// One paragraph of the rendered transcript with what the post-session pipeline needs to know about it
pub(crate) struct Part {
    pub line: String,
    /// just the words (no timestamp, no speaker); empty for a gap line, a mark or the older text
    pub body: String,
    /// `live_segments.id`, 0 when the paragraph is not a segment
    pub seg_row: i64,
    /// the segment's kind tag ("ic", "table", "rules" or ""), whoever set it
    pub kind: String,
    pub name_suggestions: Vec<(String, String)>,
    pub mark: Option<(String, String)>,
}

fn plain(line: String) -> Part {
    Part { line, body: String::new(), seg_row: 0, kind: String::new(), name_suggestions: vec![], mark: None }
}

fn mark_part(m: &Mark, base: i64) -> Part {
    Part { mark: Some((clock((m.at_ms - base) / 1000, true), if m.text.is_empty() { "bookmark".into() } else { m.text.clone() })), ..plain(mark_line(m, base)) }
}

/// The transcript's paragraphs in order (see `render_transcript`)
pub(crate) fn render_parts(db: &Connection, sid: i64) -> Vec<Part> {
    let legacy: String = db.query_row("SELECT COALESCE(live_transcript_legacy, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).unwrap_or_default();
    let Ok(mut stmt) = db.prepare(
        "SELECT recording_id, seg_index, status, text, created_at, started_at_ms, stats_json, meta_json, id FROM live_segments WHERE game_session_id = ?1
         ORDER BY (SELECT MIN(s2.started_at_ms) FROM live_segments s2 WHERE s2.game_session_id = live_segments.game_session_id AND s2.recording_id = live_segments.recording_id), recording_id, seg_index",
    ) else {
        return if legacy.trim().is_empty() { vec![] } else { vec![plain(legacy.trim().to_string())] };
    };
    let obj = |s: String| serde_json::from_str::<Value>(&s).ok().filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    let all: Vec<(String, Seg)> = stmt
        .query_map([sid], |r| Ok((r.get::<_, String>(0)?, Seg { row_id: r.get(8)?, idx: r.get(1)?, status: r.get(2)?, text: r.get(3)?, created_at: r.get(4)?, started_at_ms: r.get(5)?, stats: obj(r.get(6)?), meta: obj(r.get(7)?) })))
        .map(|it| it.filter_map(|x| x.ok()).collect())
        .unwrap_or_default();
    let now = now_secs();
    let marks = load_marks(db, sid);
    let mut placed: Vec<i64> = vec![];
    let global_base = all.iter().map(|(_, s)| s.started_at_ms).min().or_else(|| marks.first().map(|m| m.at_ms)).unwrap_or(0);
    let mut paragraphs: Vec<Part> = vec![];
    if !legacy.trim().is_empty() {
        paragraphs.push(plain(legacy.trim().to_string()));
    }
    // the recordings in the order of their first segment, each with its segments in index order
    let mut recordings: Vec<(String, Vec<Seg>)> = vec![];
    for (rid, sg) in all {
        match recordings.last_mut() {
            Some((r, v)) if *r == rid => v.push(sg),
            _ => recordings.push((rid, vec![sg])),
        }
    }
    for (rid, segs) in recordings {
        let base = segs.iter().map(|s| s.started_at_ms).min().unwrap_or(0);
        let visible = visible_indexes(&segs, now, gap_wait_secs());
        let mine: Vec<&Mark> = marks.iter().filter(|m| m.rid == rid).collect();
        for sg in segs.iter().filter(|s| visible.contains(&s.idx)) {
            let due: Vec<&&Mark> = mine.iter().filter(|m| m.at_ms < sg.started_at_ms && !placed.contains(&m.id)).collect();
            for m in due {
                paragraphs.push(mark_part(m, base));
                placed.push(m.id);
            }
            if let Some(g) = gap_line(&sg.stats) {
                paragraphs.push(plain(g));
            }
            let text = sg.shown().unwrap_or_default();
            let text = text.trim();
            if !text.is_empty() {
                let who = sg.meta.get("speaker").and_then(|v| v.as_str()).filter(|v| !v.is_empty()).map(|v| format!("**{v}:** ")).unwrap_or_default();
                let sugg = sg.meta.get("name_suggestions").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), p.get(1)?.as_str()?.to_string()))).collect()).unwrap_or_default();
                paragraphs.push(Part { line: format!("[{}] {}{}", clock((sg.started_at_ms - base) / 1000, true), who, text), body: text.to_string(), seg_row: sg.row_id,
                    kind: sg.meta.get("kind").and_then(|v| v.as_str()).unwrap_or("").to_string(), name_suggestions: sugg, mark: None });
            }
        }
        let rest: Vec<&&Mark> = mine.iter().filter(|m| !placed.contains(&m.id)).collect();
        for m in rest {
            paragraphs.push(mark_part(m, base));
            placed.push(m.id);
        }
    }
    // marks of a recording that has no segments (yet): by their own time, from the first recording's start
    for m in marks.iter().filter(|m| !placed.contains(&m.id)) {
        paragraphs.push(mark_part(m, global_base));
    }
    paragraphs
}

/// Writes the rendered transcript to `live_transcript` (and the keys of the segments in it to `live_transcript_segments_json`, so the older route's idempotency stays
/// coherent). True when the transcript changed.
/// For the integration tests (an edit made in the database)
pub fn commit_ready_pub(db: &Connection, sid: i64) -> bool {
    commit_ready(db, sid)
}

pub(crate) fn commit_ready(db: &Connection, sid: i64) -> bool {
    let Some(current) = db.query_row("SELECT COALESCE(live_transcript, '') FROM game_sessions WHERE id = ?1", [sid], |r| r.get::<_, String>(0)).ok() else { return false };
    let rendered = render_transcript(db, sid);
    let keys: Vec<String> = {
        let Ok(mut st) = db.prepare("SELECT recording_id, seg_index FROM live_segments WHERE game_session_id = ?1 AND status IN ('done', 'silent') ORDER BY recording_id, seg_index") else { return false };
        st.query_map([sid], |r| Ok(format!("{}:{}", r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map(|it| it.flatten().collect()).unwrap_or_default()
    };
    let _ = db.execute("UPDATE game_sessions SET live_transcript_segments_json = ?1 WHERE id = ?2 AND COALESCE(live_transcript_segments_json, '') != ?1", params![nd_render::py_dumps(&json!(keys)), sid]);
    if rendered == current {
        return false;
    }
    db.execute("UPDATE game_sessions SET live_transcript = ?1 WHERE id = ?2", params![rendered, sid]).is_ok()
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

/// The quality flags of a segment (shown as small icons): from the browser's measurements and from what the text went through
pub(crate) fn quality_flags(stats: &Value, raw: &str, kept: &str) -> Vec<&'static str> {
    let num = |k: &str| stats.get(k).and_then(|v| v.as_f64());
    let mut out = vec![];
    if stats.get("quality").and_then(|v| v.as_str()) == Some("narrowband") {
        out.push("narrowband");
    }
    if num("clipped_ratio").is_some_and(|r| r > 0.001) {
        out.push("clipped");
    }
    if num("peak_db").is_some_and(|p| p < -35.0) {
        out.push("quiet");
    }
    if num("speech_ratio").is_some_and(|r| r < 0.1) {
        out.push("mostly_silence");
    }
    if !kept.is_empty() && crate::edits::py_strip_pub(raw) != kept && crate::edits::py_strip_pub(raw).split('\n').count() > kept.split('\n').count() {
        out.push("repeats_collapsed");
    }
    out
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
                for f in quality_flags(&row.stats, &r.text, &text) {
                    add_flag(&mut meta, f);
                }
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

    fn seg(idx: i64, st: &str, text: &str, created: i64) -> Seg {
        Seg { row_id: 0, idx, status: st.into(), text: text.into(), created_at: created, started_at_ms: idx * 60_000, stats: json!({}), meta: json!({}) }
    }

    #[test]
    fn commit_waits_for_earlier_segments() {
        // segment 1 is done but 0 has not arrived: nothing yet
        assert!(visible_indexes(&[seg(1, "done", "two", 1000)], 1010, 120).is_empty());
        // 0 is still being transcribed: nothing
        assert!(visible_indexes(&[seg(0, "transcribing", "", 1000), seg(1, "done", "two", 1000)], 1010, 120).is_empty());
        // 0 done: both, in order
        assert_eq!(visible_indexes(&[seg(0, "done", "one", 1000), seg(1, "done", "two", 1000)], 1010, 120), vec![0, 1]);
        // a missing segment that never comes stops blocking after the wait
        assert_eq!(visible_indexes(&[seg(1, "done", "two", 1000)], 1200, 120), vec![1]);
        // a failed segment lets the later ones through and is not shown; a silent one is passed with no text
        let mixed = visible_indexes(&[seg(0, "failed", "", 1000), seg(1, "silent", "", 1000), seg(2, "done", "three", 1000)], 1010, 120);
        assert_eq!(mixed, vec![1, 2]);
        // a segment being redone still shows its previous text and does not block the ones after it
        let mut redo = seg(0, "stored", "", 1000);
        redo.meta = json!({"prev_text": "old words"});
        assert_eq!(visible_indexes(&[redo, seg(1, "done", "two", 1000)], 1010, 120), vec![0, 1]);
    }

    #[test]
    fn clock_formats_offsets() {
        assert_eq!(clock(0, true), "0:00:00");
        assert_eq!(clock(65, true), "0:01:05");
        assert_eq!(clock(3725, true), "1:02:05");
        assert_eq!(clock(15, false), "0:15");
        assert_eq!(clock(3725, false), "1:02:05");
        assert_eq!(clock(-4, false), "0:00");
    }

    #[test]
    fn gaps_of_five_seconds_or_more_get_a_line() {
        assert_eq!(gap_line(&json!({"gap_before_ms": 15000, "gap_kinds": ["mic-lost", "mic-lost", "muted"]})).unwrap(), "[\u{2014} 0:15 not recorded (mic-lost, muted) \u{2014}]");
        assert!(gap_line(&json!({"gap_before_ms": 4999})).is_none());
        assert!(gap_line(&json!({})).is_none());
    }

    #[test]
    fn quality_flags_come_from_the_measurements() {
        assert_eq!(quality_flags(&json!({"quality": "narrowband", "peak_db": -40.0, "speech_ratio": 0.05, "clipped_ratio": 0.01}), "x", "x"), vec!["narrowband", "clipped", "quiet", "mostly_silence"]);
        assert!(quality_flags(&json!({"quality": "fullband", "peak_db": -10.0, "speech_ratio": 0.5}), "x", "x").is_empty());
        assert_eq!(quality_flags(&json!({}), "a\na\na\na\na", "a"), vec!["repeats_collapsed"]);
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
