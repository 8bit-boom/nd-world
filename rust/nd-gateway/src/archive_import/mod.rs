//! Import from an archive (docs/IMPORT_PLAN.md, docs/ARCHIVE_IMPORT_EXPORT.md): the GM uploads a .zip or .7z, nd-world lists what is in it, sorts the files
//! into classes, and — after the GM's choices — unpacks the chosen files into a private area and hands them to the document import. GM only, world-scoped.
//!
//! An archive is untrusted input: see `safety.rs` for the rules (path rules, limits, budgets, generated file names), `store.rs` for the tables and the
//! private temp area. The routes (all under `/api/archive-import/`): `GET options`, `POST uploads?name=` (the raw archive as the body, streamed to disk),
//! `POST uploads/chunk` and `POST uploads/complete` (the chunked-upload protocol for archives over 100 MB), `GET batches`, `GET batches/{id}`,
//! `POST batches/{id}/encoding` (read the names again with another code page), `POST batches/{id}/discard`.

pub mod detect;
pub mod names;
pub mod safety;
pub mod sevenz_read;
pub mod store;
pub mod zip_read;

#[cfg(test)]
#[path = "../../tests/archive_helpers/mod.rs"]
pub(crate) mod testutil;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::sync::Arc;

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;
use safety::{Limits, MIB};

/// A chunk of a chunked upload (the browser sends 80 MB parts) is read whole, so it has a cap of its own.
const MAX_CHUNK_BYTES: usize = 81 * 1024 * 1024;

#[derive(Debug)]
enum Route {
    Options,
    Upload,
    Chunk,
    Complete,
    List,
    Get(i64),
    Encoding(i64),
    Discard(i64),
}

fn num(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|n| *n > 0)
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["api", "archive-import", "options"]) => Some(Route::Options),
        ("POST", ["api", "archive-import", "uploads"]) => Some(Route::Upload),
        ("POST", ["api", "archive-import", "uploads", "chunk"]) => Some(Route::Chunk),
        ("POST", ["api", "archive-import", "uploads", "complete"]) => Some(Route::Complete),
        ("GET", ["api", "archive-import", "batches"]) => Some(Route::List),
        ("GET", ["api", "archive-import", "batches", id]) => Some(Route::Get(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "encoding"]) => Some(Route::Encoding(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "discard"]) => Some(Route::Discard(num(id)?)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn body_of(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").header("cache-control", "private, no-store").body(Body::from(value.to_string())).unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    body_of(status, &json!({"ok": false, "detail": msg}))
}

fn code(c: u16) -> StatusCode {
    StatusCode::from_u16(c).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// The signed-in GM and the world: Err is the answer to send (401 not signed in, 403 not the GM).
fn who(cfg: &Config, method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<(i64, i64), Response<Body>> {
    let Some(db) = writes::open(cfg) else { return Err(detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable")) };
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, 0, None) else {
        return Err(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    if !di::actor_is_gm(&db, actor.user_id) {
        return Err(detail(StatusCode::FORBIDDEN, "GM access required"));
    }
    Ok((actor.world_id, actor.user_id))
}

fn query_param(uri: &Uri, key: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| percent_encoding::percent_decode_str(&v.replace('+', " ")).decode_utf8_lossy().to_string())
    })
}

fn open_db(cfg: &Config) -> Result<writes::Pooled, Response<Body>> {
    let Some(db) = writes::open(cfg) else { return Err(detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable")) };
    if !store::ensure_tables(&db) {
        // the document import's tables come first: the batch table links to its jobs
        let _ = crate::doc_import::job::ensure_tables(&db);
        if !store::ensure_tables(&db) {
            return Err(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the archive import tables"));
        }
    }
    Ok(db)
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse(&method, uri.path())?;
    // signed in as the GM before a byte of the body is read
    let c2 = cfg.clone();
    let (m2, u2, h2) = (method.clone(), uri.clone(), headers.clone());
    let who_res = tokio::task::spawn_blocking(move || who(&c2, &m2, &u2, &h2)).await.ok()?;
    let (wid, user_id) = match who_res {
        Ok(v) => v,
        Err(resp) => return Some(resp),
    };
    match route {
        Route::Upload => return Some(upload_stream(cfg, wid, user_id, &uri, &headers, req.into_body()).await),
        Route::Chunk | Route::Complete => {
            let body = match axum::body::to_bytes(req.into_body(), MAX_CHUNK_BYTES).await {
                Ok(b) => b,
                Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "This part of the upload is too large")),
            };
            let chunk = matches!(route, Route::Chunk);
            let work = tokio::task::spawn_blocking(move || if chunk { chunk_part(&cfg, wid, user_id, &headers, &body) } else { chunk_complete(&cfg, wid, user_id, &headers, &body) });
            return match tokio::time::timeout(std::time::Duration::from_secs(600), work).await {
                Ok(r) => r.ok(),
                Err(_) => Some(detail(StatusCode::GATEWAY_TIMEOUT, "Putting the upload together took too long")),
            };
        }
        _ => {}
    }
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 512 * 1024).await {
            Ok(b) => b,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    let work = tokio::task::spawn_blocking(move || blocking(&cfg, route, wid, user_id, &body));
    match tokio::time::timeout(std::time::Duration::from_secs(150), work).await {
        Ok(r) => r.ok(),
        Err(_) => Some(detail(StatusCode::GATEWAY_TIMEOUT, "This took too long, so it was given up.")),
    }
}

fn blocking(cfg: &Config, route: Route, wid: i64, user_id: i64, body: &[u8]) -> Response<Body> {
    let input: Value = if body.is_empty() { json!({}) } else { serde_json::from_slice(body).unwrap_or(json!({})) };
    let db = match open_db(cfg) {
        Ok(d) => d,
        Err(r) => return r,
    };
    match route {
        Route::Options => body_of(StatusCode::OK, &options(&db, wid, user_id)),
        Route::List => body_of(StatusCode::OK, &list(&db, wid, user_id)),
        Route::Get(id) => match view(&db, wid, id) {
            Some(v) => body_of(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such archive import in this world"),
        },
        Route::Encoding(id) => set_encoding(cfg, &db, wid, id, &input),
        Route::Discard(id) => discard(cfg, &db, wid, id),
        Route::Upload | Route::Chunk | Route::Complete => detail(StatusCode::NOT_IMPLEMENTED, "Not here"),
    }
}

// ── what the dialog needs ───────────────────────────────────────────────────────────────────────────────────────────

fn options(db: &Connection, wid: i64, user_id: i64) -> Value {
    let l = Limits::from_env();
    let active: Option<Value> = db
        .query_row(&format!("SELECT id, status FROM archive_imports WHERE world_id=?1 AND created_by=?2 AND status IN ({}) ORDER BY id DESC LIMIT 1", store::ACTIVE), params![wid, user_id], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "status": r.get::<_, String>(1)?})))
        .ok();
    json!({
        "ok": true,
        "formats": detect::formats(),
        "limits": {
            "max_upload_mb": l.upload_bytes / MIB, "max_unpacked_mb": l.max_declared_total / MIB, "max_files": l.max_files, "max_entries": l.max_entries,
            "max_text_file_mb": l.max_text_file / MIB, "ratio": l.ratio, "nested_depth": l.max_depth, "keep_hours": l.keep_secs / 3600,
            "chunk_over_mb": 100,
        },
        "active_batch": active,
    })
}

fn batch_json(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let s = |i: usize| r.get::<_, String>(i);
    let parse = |t: String| serde_json::from_str::<Value>(&t).unwrap_or(json!({}));
    Ok(json!({
        "id": r.get::<_, i64>(0)?, "status": s(1)?, "phase": s(2)?, "note": s(3)?, "error": s(4)?, "name": s(5)?, "format": s(6)?, "size": r.get::<_, i64>(7)?,
        "sha256": s(8)?, "name_encoding": s(9)?, "counts": parse(s(10)?), "doc_job_id": r.get::<_, i64>(11)?, "created_at": r.get::<_, i64>(12)?, "updated_at": r.get::<_, i64>(13)?,
    }))
}

const BATCH_COLS: &str = "id, status, phase, note, error, name, format, size, sha256, name_encoding, counts_json, doc_job_id, created_at, updated_at";

/// One batch of this world as the dialog reads it.
pub fn view(db: &Connection, wid: i64, id: i64) -> Option<Value> {
    let batch = db.query_row(&format!("SELECT {BATCH_COLS} FROM archive_imports WHERE id=?1 AND world_id=?2"), params![id, wid], batch_json).optional().ok().flatten()?;
    let items = items_json(db, id);
    Some(json!({"ok": true, "batch": batch, "items_total": items.len(), "items": items}))
}

/// The files of a batch as the dialog lists them.
fn items_json(db: &Connection, bid: i64) -> Vec<Value> {
    db.prepare("SELECT idx, path, folder, size, packed, class, format, reason, warnings_json, choice, status, note FROM archive_import_items WHERE batch_id=?1 ORDER BY idx")
        .and_then(|mut s| {
            s.query_map(params![bid], |r| {
                let warnings: Value = serde_json::from_str(&r.get::<_, String>(8)?).unwrap_or(json!([]));
                Ok(json!({
                    "idx": r.get::<_, i64>(0)?, "path": r.get::<_, String>(1)?, "folder": r.get::<_, String>(2)?, "size": r.get::<_, i64>(3)?, "packed": r.get::<_, i64>(4)?,
                    "class": r.get::<_, String>(5)?, "format": r.get::<_, String>(6)?, "reason": r.get::<_, String>(7)?, "warnings": warnings, "choice": r.get::<_, String>(9)?,
                    "status": r.get::<_, String>(10)?, "note": r.get::<_, String>(11)?,
                }))
            })
            .map(|it| it.flatten().collect())
        })
        .unwrap_or_default()
}

fn list(db: &Connection, wid: i64, user_id: i64) -> Value {
    let rows: Vec<Value> = db
        .prepare(&format!("SELECT {BATCH_COLS} FROM archive_imports WHERE world_id=?1 AND created_by=?2 ORDER BY id DESC LIMIT 20"))
        .and_then(|mut s| s.query_map(params![wid, user_id], batch_json).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    json!({"ok": true, "batches": rows})
}

fn discard(cfg: &Config, db: &Connection, wid: i64, id: i64) -> Response<Body> {
    let status: Option<String> = db.query_row("SELECT status FROM archive_imports WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).optional().ok().flatten();
    match status.as_deref() {
        None => detail(StatusCode::NOT_FOUND, "No such archive import in this world"),
        Some("extracting") | Some("uploading") => detail(StatusCode::CONFLICT, "This import is busy. Stop it first, then discard it."),
        Some("applied") | Some("undone") => detail(StatusCode::CONFLICT, "This import was applied; it stays in the history."),
        Some(_) => {
            store::purge_batch(cfg, db, id);
            body_of(StatusCode::OK, &json!({"ok": true}))
        }
    }
}

// ── the upload ──────────────────────────────────────────────────────────────────────────────────────────────────────

/// A name that is safe to show and to keep.
fn safe_name(raw: &str) -> String {
    crate::doc_import::text::safe_name(raw)
}

/// Check the disk and open the batch (one open batch per GM and world, atomically). Err is the answer.
fn open_batch(cfg: &Config, db: &Connection, wid: i64, user_id: i64, name: &str, expect_bytes: u64) -> Result<i64, Response<Body>> {
    let dir = store::data_dir(cfg);
    if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&dir)) {
        if free < expect_bytes.saturating_add(crate::disk::reserve_bytes()) {
            return Err(detail(StatusCode::INSUFFICIENT_STORAGE, &format!("Not enough free disk space for this archive ({} MB free; {} MB are kept in reserve)", free / MIB, crate::disk::reserve_bytes() / MIB)));
        }
    }
    let now = store::now();
    let n = db
        .execute(
            &format!("INSERT INTO archive_imports (world_id, created_by, status, phase, note, name, created_at, updated_at) SELECT ?1, ?2, 'uploading', 'upload', 'Receiving the archive…', ?3, ?4, ?4 WHERE NOT EXISTS (SELECT 1 FROM archive_imports WHERE world_id=?1 AND created_by=?2 AND status IN ({}))", store::ACTIVE),
            params![wid, user_id, name, now],
        )
        .unwrap_or(0);
    if n == 0 {
        return Err(detail(StatusCode::CONFLICT, "You already have an archive import open in this world. Finish it, or discard it, before you start another."));
    }
    let id = db.last_insert_rowid();
    if store::make_private_dir(&store::tmp_dir(cfg, id)).is_err() {
        store::purge_batch(cfg, db, id);
        return Err(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not make the private folder for this import"));
    }
    Ok(id)
}

async fn upload_stream(cfg: Arc<Config>, wid: i64, user_id: i64, uri: &Uri, headers: &HeaderMap, body: Body) -> Response<Body> {
    use http_body_util::BodyExt;
    use tokio::io::AsyncWriteExt;
    let limits = Limits::from_env();
    let name = safe_name(&query_param(uri, "name").unwrap_or_default());
    let declared: Option<u64> = headers.get(axum::http::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    if declared.is_some_and(|n| n > limits.upload_bytes) {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, &format!("The archive is larger than the limit of {} MB", limits.upload_bytes / MIB));
    }
    if declared == Some(0) {
        return detail(StatusCode::BAD_REQUEST, &format!("“{name}” is empty"));
    }
    let expect = declared.unwrap_or(limits.upload_bytes);
    let (c2, n2) = (cfg.clone(), name.clone());
    let opened = tokio::task::spawn_blocking(move || -> Result<i64, Response<Body>> {
        let db = open_db(&c2)?;
        open_batch(&c2, &db, wid, user_id, &n2, expect)
    })
    .await;
    let bid = match opened {
        Ok(Ok(id)) => id,
        Ok(Err(resp)) => return resp,
        Err(_) => return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the upload"),
    };
    let path = store::tmp_dir(&cfg, bid).join("archive.bin");
    let fail = |cfg: Arc<Config>, status: StatusCode, msg: String| async move {
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(db) = writes::open(&cfg) {
                store::purge_batch(&cfg, &db, bid);
            }
        })
        .await;
        detail(status, &msg)
    };
    let mut file = match tokio::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).await {
        Ok(f) => f,
        Err(_) => return fail(cfg, StatusCode::INTERNAL_SERVER_ERROR, "Could not write the archive".into()).await,
    };
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut body = body;
    loop {
        match body.frame().await {
            None => break,
            Some(Err(_)) => {
                drop(file);
                return fail(cfg, StatusCode::BAD_REQUEST, "The upload was interrupted".into()).await;
            }
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else { continue };
                total += data.len() as u64;
                if total > limits.upload_bytes {
                    drop(file);
                    return fail(cfg, StatusCode::PAYLOAD_TOO_LARGE, format!("The archive is larger than the limit of {} MB", limits.upload_bytes / MIB)).await;
                }
                hasher.update(&data);
                if file.write_all(&data).await.is_err() {
                    drop(file);
                    return fail(cfg, StatusCode::INSUFFICIENT_STORAGE, "The archive could not be written (is the disk full?)".into()).await;
                }
            }
        }
    }
    if file.flush().await.is_err() {
        drop(file);
        return fail(cfg, StatusCode::INSUFFICIENT_STORAGE, "The archive could not be written (is the disk full?)".into()).await;
    }
    drop(file);
    let sha = hex(&hasher.finalize());
    finish_in_blocking(cfg, wid, bid, total, sha, name).await
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

async fn finish_in_blocking(cfg: Arc<Config>, wid: i64, bid: i64, size: u64, sha: String, name: String) -> Response<Body> {
    let work = tokio::task::spawn_blocking(move || finish_upload(&cfg, wid, bid, size, &sha, &name));
    match tokio::time::timeout(std::time::Duration::from_secs(150), work).await {
        Ok(Ok(r)) => r,
        _ => detail(StatusCode::GATEWAY_TIMEOUT, "Listing the archive took too long, so it was given up. Try a smaller archive."),
    }
}

/// The archive is on disk: say what it is, list it, and record the files. A refused archive is deleted at once.
fn finish_upload(cfg: &Config, wid: i64, bid: i64, size: u64, sha: &str, name: &str) -> Response<Body> {
    let db = match open_db(cfg) {
        Ok(d) => d,
        Err(r) => return r,
    };
    let now = store::now();
    if size == 0 {
        store::purge_batch(cfg, &db, bid);
        return detail(StatusCode::BAD_REQUEST, &format!("“{name}” is empty"));
    }
    let _ = db.execute("UPDATE archive_imports SET size=?1, sha256=?2, phase='listing', note='Listing the archive…', updated_at=?3 WHERE id=?4", params![size as i64, sha, now, bid]);
    let path = store::tmp_dir(cfg, bid).join("archive.bin");
    let mut head = vec![0u8; 512];
    if let Ok(mut f) = std::fs::File::open(&path) {
        use std::io::Read;
        let n = f.read(&mut head).unwrap_or(0);
        head.truncate(n);
    }
    let format = detect::sniff(&head, name);
    if !detect::supported(format) {
        let (status, message) = detect::refusal(format);
        let _ = db.execute("UPDATE archive_imports SET format=?1 WHERE id=?2", params![format.word(), bid]);
        return refuse(cfg, &db, wid, bid, safety::Refusal::new(status, message));
    }
    match list_into_db(cfg, &db, bid, format, None) {
        Ok(()) => {
            let _ = db.execute("UPDATE archive_imports SET status='listed', phase='listed', note='', updated_at=?1 WHERE id=?2", params![store::now(), bid]);
            match view(&db, wid, bid) {
                Some(v) => body_of(StatusCode::OK, &v),
                None => detail(StatusCode::INTERNAL_SERVER_ERROR, "The import was lost"),
            }
        }
        Err(r) => refuse(cfg, &db, wid, bid, r),
    }
}

/// The archive cannot be used: keep the row (with the reason, so the dialog can say it), delete the file and the folder.
fn refuse(cfg: &Config, db: &Connection, wid: i64, bid: i64, r: safety::Refusal) -> Response<Body> {
    store::remove_tmp(cfg, bid);
    let _ = db.execute("DELETE FROM archive_import_items WHERE batch_id=?1", params![bid]);
    let _ = db.execute("UPDATE archive_imports SET status='refused', phase='', note='', error=?1, updated_at=?2 WHERE id=?3", params![r.message, store::now(), bid]);
    let mut v = view(db, wid, bid).unwrap_or(json!({}));
    v["ok"] = json!(false);
    v["detail"] = json!(r.message);
    body_of(code(r.status), &v)
}

/// Read the archive's headers and write one item per file (folders only count). Names are decoded per archive; `enc` forces a code page.
fn list_into_db(cfg: &Config, db: &Connection, bid: i64, format: detect::Format, enc: Option<&str>) -> Result<(), safety::Refusal> {
    use base64::Engine;
    use safety::ArchiveReader;
    let path = store::tmp_dir(cfg, bid).join("archive.bin");
    let limits = Limits::from_env();
    let mut budget = safety::Budget::new(limits.clone(), limits.list_secs, Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let (entries, encoding) = match format {
        detect::Format::SevenZ => (sevenz_read::SevenReader::new(&path).list(&mut budget)?, "utf8".to_string()),
        _ => {
            let mut reader = zip_read::ZipReader::open(&path, enc)?;
            let entries = reader.list(&mut budget)?;
            (entries, reader.encoding.clone())
        }
    };
    let tx = db.unchecked_transaction().map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    let _ = tx.execute("DELETE FROM archive_import_items WHERE batch_id=?1", params![bid]);
    let (mut files, mut folders, mut refused, mut special, mut encrypted, mut bytes) = (0i64, 0i64, 0i64, 0i64, 0i64, 0u64);
    for e in &entries {
        if e.is_dir {
            folders += 1;
            continue;
        }
        files += 1;
        bytes += e.size;
        if e.refused.is_some() {
            refused += 1;
        }
        special += e.special.is_some() as i64;
        encrypted += e.encrypted as i64;
        let mut warnings: Vec<String> = e.notes.clone();
        if e.case_collision {
            warnings.push("Another file has the same name apart from capital letters".into());
        }
        let folder = e.path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
        let class = if e.refused.is_some() { "unsupported" } else { "" };
        tx.execute(
            "INSERT INTO archive_import_items (batch_id, idx, path, raw_name_b64, folder, size, packed, class, reason, warnings_json, status) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'listed')",
            params![bid, e.idx as i64, e.path, base64::engine::general_purpose::STANDARD.encode(&e.raw_name), folder, e.size as i64, e.packed as i64, class, e.refused.clone().unwrap_or_default(), json!(warnings).to_string()],
        )
        .map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    }
    let counts = json!({"entries": entries.len(), "files": files, "folders": folders, "refused": refused, "special": special, "encrypted": encrypted, "bytes": bytes});
    tx.execute("UPDATE archive_imports SET format=?1, name_encoding=?2, counts_json=?3 WHERE id=?4", params![format.word(), encoding, counts.to_string(), bid]).map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    tx.commit().map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    Ok(())
}

/// `POST batches/{id}/encoding {encoding}`: read the names again from the stored raw bytes with another code page (zip names only).
fn set_encoding(cfg: &Config, db: &Connection, wid: i64, id: i64, input: &Value) -> Response<Body> {
    use base64::Engine;
    let Some(enc) = input.get("encoding").and_then(Value::as_str).filter(|e| names::is_known(e)) else {
        return detail(StatusCode::BAD_REQUEST, "encoding must be one of utf8, cp866, cp1251, cp437");
    };
    let row: Option<(String, String)> = db.query_row("SELECT status, format FROM archive_imports WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    match row {
        None => return detail(StatusCode::NOT_FOUND, "No such archive import in this world"),
        Some((st, _)) if st != "listed" => return detail(StatusCode::CONFLICT, "The names can only be changed before the import is started"),
        Some((_, f)) if f != "zip" => return detail(StatusCode::BAD_REQUEST, "The names in this archive are Unicode already"),
        _ => {}
    }
    let limits = Limits::from_env();
    let rows: Vec<(i64, String, String, String)> = db
        .prepare("SELECT idx, raw_name_b64, reason, class FROM archive_import_items WHERE batch_id=?1")
        .and_then(|mut s| s.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    let Ok(tx) = db.unchecked_transaction() else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not change the names") };
    for (idx, b64, reason, class) in rows {
        let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(b64) else { continue };
        let decoded = if raw.is_ascii() { String::from_utf8_lossy(&raw).into_owned() } else { names::decode(&raw, enc) };
        let (path, new_reason, new_class) = match safety::clean_path(&decoded, &limits) {
            Ok((p, _)) => {
                // a name that was refused only for its path is usable now; other reasons stay
                if reason.starts_with("Not opened:") { (p, String::new(), if class == "unsupported" { String::new() } else { class }) } else { (p, reason, class) }
            }
            Err(why) => (safety::display_name(&decoded), format!("Not opened: {why}"), "unsupported".to_string()),
        };
        let folder = path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
        let _ = tx.execute("UPDATE archive_import_items SET path=?1, folder=?2, reason=?3, class=?4 WHERE batch_id=?5 AND idx=?6", params![path, folder, new_reason, new_class, id, idx]);
    }
    let _ = tx.execute("UPDATE archive_imports SET name_encoding=?1, updated_at=?2 WHERE id=?3", params![enc, store::now(), id]);
    if tx.commit().is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not change the names");
    }
    let _ = cfg;
    match view(db, wid, id) {
        Some(v) => body_of(StatusCode::OK, &v),
        None => detail(StatusCode::NOT_FOUND, "No such archive import in this world"),
    }
}

// ── chunked uploads (archives over 100 MB; the protocol of static/js/chunked-upload.js) ────────────────────────────────

fn id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn chunk_root(cfg: &Config) -> std::path::PathBuf {
    store::tmp_root(cfg).join("_chunks")
}

fn chunk_dir(cfg: &Config, wid: i64, uid: i64, id: &str) -> std::path::PathBuf {
    chunk_root(cfg).join(format!("{wid}_{uid}_{id}"))
}

fn chunk_part(cfg: &Config, wid: i64, user_id: i64, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    let Some((form, files)) = crate::form::parse_multipart(headers, body) else { return detail(StatusCode::BAD_REQUEST, "The upload part could not be read") };
    let (Some(id), Some(index)) = (form.get("upload_id"), form.get("chunk_index").and_then(crate::form::py_int)) else { return detail(StatusCode::BAD_REQUEST, "upload_id and chunk_index are needed") };
    if !id_ok(id) || !(0..=2000).contains(&index) {
        return detail(StatusCode::BAD_REQUEST, "Bad upload id or part number");
    }
    let [part] = files.as_slice() else { return detail(StatusCode::BAD_REQUEST, "Exactly one file part is needed") };
    let limits = Limits::from_env();
    let dir = chunk_dir(cfg, wid, user_id, id);
    let have: u64 = std::fs::read_dir(&dir).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
    if have + part.len as u64 > limits.upload_bytes {
        let _ = std::fs::remove_dir_all(&dir);
        return detail(StatusCode::PAYLOAD_TOO_LARGE, &format!("The archive is larger than the limit of {} MB", limits.upload_bytes / MIB));
    }
    if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&store::data_dir(cfg))) {
        if free < (part.len as u64).saturating_mul(2).saturating_add(crate::disk::reserve_bytes()) {
            return detail(StatusCode::INSUFFICIENT_STORAGE, "Not enough free disk space for this archive");
        }
    }
    if store::make_private_dir(&dir).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not make the folder for the upload");
    }
    let dest = dir.join(format!("{index:06}.part"));
    if std::fs::write(&dest, &part.data).is_err() {
        return detail(StatusCode::INSUFFICIENT_STORAGE, "The part could not be written (is the disk full?)");
    }
    body_of(StatusCode::OK, &json!({"ok": true}))
}

fn chunk_complete(cfg: &Config, wid: i64, user_id: i64, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    let Some((form, _)) = crate::form::parse_multipart(headers, body) else { return detail(StatusCode::BAD_REQUEST, "The request could not be read") };
    let (Some(id), Some(total)) = (form.get("upload_id"), form.get("total_chunks").and_then(crate::form::py_int)) else { return detail(StatusCode::BAD_REQUEST, "upload_id and total_chunks are needed") };
    if !id_ok(id) || !(1..=2001).contains(&total) {
        return detail(StatusCode::BAD_REQUEST, "Bad upload id or part count");
    }
    let name = safe_name(form.get("filename").unwrap_or(""));
    let limits = Limits::from_env();
    let dir = chunk_dir(cfg, wid, user_id, id);
    let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
    let mut size = 0u64;
    for p in &parts {
        match std::fs::metadata(p) {
            Ok(m) if m.is_file() => size += m.len(),
            _ => return detail(StatusCode::BAD_REQUEST, "A part of the upload is missing: upload the archive again"),
        }
    }
    if size > limits.upload_bytes {
        let _ = std::fs::remove_dir_all(&dir);
        return detail(StatusCode::PAYLOAD_TOO_LARGE, &format!("The archive is larger than the limit of {} MB", limits.upload_bytes / MIB));
    }
    let db = match open_db(cfg) {
        Ok(d) => d,
        Err(r) => return r,
    };
    // the joined file is a second copy while the parts exist
    let bid = match open_batch(cfg, &db, wid, user_id, &name, size) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let dest = store::tmp_dir(cfg, bid).join("archive.bin");
    let joined = (|| -> std::io::Result<(u64, String)> {
        use std::os::unix::fs::OpenOptionsExt;
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&dest)?;
        let mut h = Sha256::new();
        let mut n = 0u64;
        let mut buf = vec![0u8; MIB as usize];
        for p in &parts {
            let mut src = std::fs::File::open(p)?;
            loop {
                let k = std::io::Read::read(&mut src, &mut buf)?;
                if k == 0 {
                    break;
                }
                h.update(&buf[..k]);
                out.write_all(&buf[..k])?;
                n += k as u64;
            }
        }
        out.flush()?;
        Ok((n, hex(&h.finalize())))
    })();
    let _ = std::fs::remove_dir_all(&dir);
    match joined {
        Ok((n, sha)) => finish_upload(cfg, wid, bid, n, &sha, &name),
        Err(_) => {
            store::purge_batch(cfg, &db, bid);
            detail(StatusCode::INSUFFICIENT_STORAGE, "The parts could not be joined (is the disk full?)")
        }
    }
}
