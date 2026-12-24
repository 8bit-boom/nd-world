//! Import from an archive (docs/IMPORT_PLAN.md, docs/ARCHIVE_IMPORT_EXPORT.md): the GM uploads a .zip or .7z, nd-world lists what is in it, sorts the files
//! into classes, and — after the GM's choices — unpacks the chosen files into a private area and hands them to the document import. GM only, world-scoped.
//!
//! An archive is untrusted input: see `safety.rs` for the rules (path rules, limits, budgets, generated file names), `store.rs` for the tables and the
//! private temp area. The routes (all under `/api/archive-import/`): `GET options`, `POST uploads?name=` (the raw archive as the body, streamed to disk),
//! `POST uploads/chunk` and `POST uploads/complete` (the chunked-upload protocol for archives over 100 MB), `GET batches`, `GET batches/{id}`,
//! `POST batches/{id}/encoding` (read the names again with another code page), `POST batches/{id}/choices` (what to do with each file or folder),
//! `POST batches/{id}/start` (unpack the chosen files, read them, start the linked document-import job), `POST batches/{id}/cancel`,
//! `POST batches/{id}/continue`, `POST batches/{id}/discard`.

pub mod classify;
pub mod detect;
pub mod inventory;
pub mod links;
pub mod media;
pub mod names;
pub mod notes;
pub mod profile;
pub mod run;
pub mod report;
#[cfg(feature = "rar")]
pub mod rar_read;
pub mod safety;
pub mod sources;
pub mod sevenz_read;
pub mod store;
pub mod structured;
pub mod structured_md;
pub mod structured_nd;
pub mod structured_table;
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
    Choices(i64),
    Start(i64),
    Cancel(i64),
    Continue(i64),
    Discard(i64),
    Thumb(i64, i64),
    Theme(i64),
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
        ("POST", ["api", "archive-import", "batches", id, "choices"]) => Some(Route::Choices(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "start"]) => Some(Route::Start(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "cancel"]) => Some(Route::Cancel(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "continue"]) => Some(Route::Continue(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "discard"]) => Some(Route::Discard(num(id)?)),
        ("POST", ["api", "archive-import", "batches", id, "theme"]) => Some(Route::Theme(num(id)?)),
        ("GET", ["api", "archive-import", "batches", id, "items", idx, "thumb"]) => Some(Route::Thumb(num(id)?, idx.parse::<i64>().ok().filter(|n| *n >= 0)?)),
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
    store::reconcile(cfg, &db);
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
    let lang = crate::i18n::chosen_language(&headers).unwrap_or("").to_string();
    let work = tokio::task::spawn_blocking(move || blocking(&cfg, route, wid, user_id, &body, &lang));
    match tokio::time::timeout(std::time::Duration::from_secs(150), work).await {
        Ok(r) => r.ok(),
        Err(_) => Some(detail(StatusCode::GATEWAY_TIMEOUT, "This took too long, so it was given up.")),
    }
}

fn blocking(cfg: &Config, route: Route, wid: i64, user_id: i64, body: &[u8], lang: &str) -> Response<Body> {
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
        Route::Choices(id) => set_choices(&db, wid, id, &input),
        Route::Start(id) => match run::start(cfg, &db, wid, user_id, id, &input, lang) {
            Ok(_) => view(&db, wid, id).map(|v| body_of(StatusCode::OK, &v)).unwrap_or_else(|| detail(StatusCode::NOT_FOUND, "No such archive import in this world")),
            Err((c, m)) => detail(code(c), &m),
        },
        Route::Continue(id) => match run::resume(cfg, &db, wid, user_id, id, lang) {
            Ok(_) => view(&db, wid, id).map(|v| body_of(StatusCode::OK, &v)).unwrap_or_else(|| detail(StatusCode::NOT_FOUND, "No such archive import in this world")),
            Err((c, m)) => detail(code(c), &m),
        },
        Route::Cancel(id) => body_of(StatusCode::OK, &json!({"ok": run::cancel(&db, wid, id)})),
        Route::Discard(id) => discard(cfg, &db, wid, id),
        Route::Theme(id) => offer_theme(cfg, &db, wid, user_id, id, &input),
        Route::Thumb(id, idx) => thumb(cfg, &db, wid, id, idx),
        Route::Upload | Route::Chunk | Route::Complete => detail(StatusCode::NOT_IMPLEMENTED, "Not here"),
    }
}

/// The `theme.ndtheme` at the top of an archive.
fn theme_item(items: &[inventory::Item]) -> Option<&inventory::Item> {
    items.iter().find(|i| i.parent_idx < 0 && i.path == "theme.ndtheme" && i.size > 0 && i.size <= crate::theme::limits::THEME_BUNDLE_MAX_BYTES as i64)
}

/// `POST batches/{id}/theme {font_rights}` (TH-09): the archive's `theme.ndtheme` as this GM's theme draft in this world. It is read with the same
/// checks as a bundle chosen on the theme page; nothing is live until the draft is applied there.
fn offer_theme(cfg: &Config, db: &Connection, wid: i64, user_id: i64, id: i64, input: &Value) -> Response<Body> {
    let row: Option<(String, String, String)> = db.query_row("SELECT status, format, name_encoding FROM archive_imports WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten();
    let Some((status, format, encoding)) = row else { return detail(StatusCode::NOT_FOUND, "No such archive import in this world") };
    if status != "listed" {
        return detail(StatusCode::CONFLICT, "The look can only be taken from an archive before the import is started");
    }
    let items = load_items(db, id);
    let Some(item) = theme_item(&items) else { return detail(StatusCode::NOT_FOUND, "This archive has no theme.ndtheme at its top") };
    let bytes = match member_bytes(cfg, id, &format, &encoding, item.idx) {
        Ok(b) => b,
        Err(why) => return detail(StatusCode::BAD_REQUEST, &why),
    };
    let root = cfg.db_path.parent().map(|p| p.join("uploads")).unwrap_or_else(|| std::path::PathBuf::from("uploads"));
    let refused = |r: crate::theme::intake::Refused| body_of(StatusCode::BAD_REQUEST, &json!({"ok": false, "detail": r.detail, "notes": crate::theme::schema::notes_value(&r.notes)}));
    let read = match crate::theme::intake::read(&bytes, input["font_rights"].as_bool() == Some(true), &root.join("_gateway")) {
        Ok(r) => r,
        Err(r) => return refused(r),
    };
    let failed = || detail(StatusCode::INTERNAL_SERVER_ERROR, "The theme draft could not be saved");
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return failed();
    }
    let now = store::now();
    match crate::theme::intake::store(db, &root, wid, user_id, read, true, now) {
        Ok(done) => {
            if db.execute_batch("COMMIT").is_err() {
                let _ = db.execute_batch("ROLLBACK");
                for f in &done.created {
                    let _ = std::fs::remove_file(f);
                }
                return failed();
            }
            for f in &done.removals {
                let _ = std::fs::remove_file(f);
            }
            body_of(StatusCode::OK, &json!({"ok": true, "detail": done.summary, "notes": crate::theme::schema::notes_value(&done.notes), "url": format!("/worlds/{wid}/theme")}))
        }
        Err(r) => {
            let _ = db.execute_batch("ROLLBACK");
            refused(r)
        }
    }
}

/// One file of a listed archive, unpacked under the import's limits and removed again.
fn member_bytes(cfg: &Config, id: i64, format: &str, encoding: &str, idx: i64) -> Result<Vec<u8>, String> {
    let dir = store::tmp_dir(cfg, id);
    let path = dir.join("archive.bin");
    let gone = || "The archive is not there any more. Upload it again.".to_string();
    if !path.is_file() {
        return Err(gone());
    }
    let format = match format {
        "7z" => detect::Format::SevenZ,
        "rar" => detect::Format::Rar,
        _ => detect::Format::Zip,
    };
    let limits = Limits::from_env();
    let mut budget = safety::Budget::new(limits.clone(), limits.list_secs, Arc::new(std::sync::atomic::AtomicBool::new(false))).with_disk(&dir);
    let mut reader = open_reader(format, &path, Some(encoding).filter(|e| names::is_known(e))).map_err(|r| r.message)?;
    reader.list(&mut budget).map_err(|r| r.message)?;
    let out = tempfile::tempdir_in(&dir).map_err(|_| gone())?;
    let done = reader.extract(&[idx as usize], out.path(), &mut budget).map_err(|r| r.message)?;
    done.into_iter().next().ok_or_else(gone)?.1?;
    std::fs::read(safety::member_path(out.path(), idx as usize)).map_err(|_| gone())
}

/// `GET batches/{id}/items/{idx}/thumb`: an unpacked picture of this batch, for the review list (GM only; never cached).
fn thumb(cfg: &Config, db: &Connection, wid: i64, id: i64, idx: i64) -> Response<Body> {
    let ours: bool = db.query_row("SELECT 1 FROM archive_imports WHERE id=?1 AND world_id=?2", params![id, wid], |_| Ok(())).is_ok();
    let items = load_items(db, id);
    let Some(it) = items.iter().find(|i| i.idx == idx).filter(|i| ours && i.class == "image" && i.status == "extracted" && i.size <= Limits::from_env().max_image_file as i64) else {
        return detail(StatusCode::NOT_FOUND, "No such picture in this import");
    };
    let file = media::file_of(&store::tmp_dir(cfg, id), it);
    let Ok(bytes) = std::fs::read(&file) else { return detail(StatusCode::NOT_FOUND, "The picture is not unpacked") };
    let mime = match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Png) => "image/png",
        Ok(image::ImageFormat::Jpeg) => "image/jpeg",
        Ok(image::ImageFormat::Gif) => "image/gif",
        Ok(image::ImageFormat::WebP) => "image/webp",
        _ => "application/octet-stream",
    };
    Response::builder().status(StatusCode::OK).header("content-type", mime).header("cache-control", "private, no-store").header("x-content-type-options", "nosniff").header("content-security-policy", "default-src 'none'; sandbox").body(Body::from(bytes)).unwrap_or_else(|_| detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not send the picture"))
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
        "profile": profile::load(db, wid, profile::DEFAULT_NAME).iter().map(profile::MapRow::to_json).collect::<Vec<_>>(),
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

/// What the dialog says about an nd-world export: where it came from, when, for whom.
fn nd_export_info(m: &Value) -> Value {
    let world = m["world"]["name"].as_str().unwrap_or("").to_string();
    let audience = m["audience"].as_str().unwrap_or("gm").to_string();
    let created = m["created_at"].as_str().unwrap_or("").to_string();
    let mut text = format!("nd-world export{}{} ({} copy)", if world.is_empty() { String::new() } else { format!(" from {world}") }, if created.is_empty() { String::new() } else { format!(" on {created}") }, if audience == "players" { "player" } else { "GM" });
    if audience == "players" {
        text.push_str(": this is a player copy, the GM-only text is not in it");
    }
    json!({"text": text, "world": world, "audience": audience, "created_at": created, "format": m["format"], "export_id": m["export_id"]})
}

/// One batch of this world as the dialog reads it: the batch, the files with their class and choice, the folder tree, the counts and the rough AI estimate.
pub fn view(db: &Connection, wid: i64, id: i64) -> Option<Value> {
    let batch = db.query_row(&format!("SELECT {BATCH_COLS} FROM archive_imports WHERE id=?1 AND world_id=?2"), params![id, wid], batch_json).optional().ok().flatten()?;
    let mut batch = batch;
    if let Ok(m) = db.query_row("SELECT manifest_json FROM archive_imports WHERE id=?1", params![id], |r| r.get::<_, String>(0)) {
        let m: Value = serde_json::from_str(&m).unwrap_or(json!({}));
        if m.as_object().is_some_and(|o| !o.is_empty()) {
            batch["nd_export"] = nd_export_info(&m);
        }
    }
    if let Some((other, at)) = sources::same_archive(db, wid, id, batch["sha256"].as_str().unwrap_or("")) {
        batch["same_archive"] = json!({"batch_id": other, "date": sources::date_of(at), "text": format!("This exact archive was imported on {}. Entries that have not changed since are skipped by default.", sources::date_of(at))});
    }
    let items = load_items(db, id);
    // TH-09: an nd-world export (or any archive) with the world's look at its top
    if theme_item(&items).is_some() {
        batch["theme_bundle"] = json!(true);
    }
    let ai_ready = crate::ai::backend(db).is_some();
    let window = crate::ai_stats::context::window_for(0);
    let est = inventory::estimate(&items, ai_ready, window, crate::ai_stats::answer::think_room(""), crate::doc_import::job::seconds_per_part(db, ""));
    Some(json!({
        "ok": true, "batch": batch, "items_total": items.len(), "items": items_json(&items, ai_ready), "tree": inventory::tree(&items),
        "counts": inventory::counts(&items, ai_ready), "estimate": est, "ai_ready": ai_ready, "report": report::build(db, wid, id),
    }))
}

/// The files of a batch, in archive order.
pub(crate) fn load_items(db: &Connection, bid: i64) -> Vec<inventory::Item> {
    db.prepare("SELECT idx, path, folder, size, packed, parent_idx, class, format, reason, warnings_json, choice, status, note FROM archive_import_items WHERE batch_id=?1 ORDER BY idx")
        .and_then(|mut s| {
            s.query_map(params![bid], |r| {
                Ok(inventory::Item {
                    idx: r.get(0)?,
                    path: r.get(1)?,
                    folder: r.get(2)?,
                    size: r.get(3)?,
                    packed: r.get(4)?,
                    parent_idx: r.get(5)?,
                    class: r.get(6)?,
                    format: r.get(7)?,
                    reason: r.get(8)?,
                    warnings: serde_json::from_str(&r.get::<_, String>(9)?).unwrap_or_default(),
                    choice: r.get(10)?,
                    status: r.get(11)?,
                    note: r.get(12)?,
                })
            })
            .map(|it| it.flatten().collect())
        })
        .unwrap_or_default()
}

/// The files as the dialog lists them: `choice` is what the GM chose ("" = nothing), `effective` what will happen, `allowed` what may be chosen.
fn items_json(items: &[inventory::Item], ai_ready: bool) -> Vec<Value> {
    items
        .iter()
        .map(|it| {
            let eff = inventory::effective(it, ai_ready);
            let note = if it.choice.is_empty() && eff == "skip" { inventory::default_note(it, ai_ready) } else { String::new() };
            json!({
                "idx": it.idx, "path": it.path, "folder": it.folder, "size": it.size, "packed": it.packed, "parent_idx": it.parent_idx, "class": it.class, "format": it.format,
                "reason": it.reason, "warnings": it.warnings, "choice": it.choice, "effective": eff, "allowed": inventory::allowed_item(it), "default_note": note,
                "status": it.status, "note": it.note,
            })
        })
        .collect()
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

/// The reader for an archive file of a known format.
pub(crate) fn open_reader(format: detect::Format, path: &std::path::Path, enc: Option<&str>) -> Result<Box<dyn safety::ArchiveReader>, safety::Refusal> {
    Ok(match format {
        detect::Format::SevenZ => Box::new(sevenz_read::SevenReader::new(path)),
        #[cfg(feature = "rar")]
        detect::Format::Rar => Box::new(rar_read::RarReader::new(path, enc)),
        _ => Box::new(zip_read::ZipReader::open(path, enc)?),
    })
}

/// List an archive and sort its files into classes: the entries (names decoded and cleaned) and the class of every file, by what its first bytes hold.
pub(crate) fn read_and_classify(reader: &mut dyn safety::ArchiveReader, budget: &mut safety::Budget, limits: &Limits) -> Result<(Vec<safety::Entry>, std::collections::HashMap<usize, classify::Classified>), safety::Refusal> {
    let entries = reader.list(budget)?;
    // the start of every file that could be anything: what it holds decides its class (a PNG called x.txt is a picture)
    let wanted: Vec<(usize, usize)> = entries
        .iter()
        .filter(|e| !e.is_dir && e.refused.is_none() && e.size > 0 && !classify::is_junk(&e.path))
        .map(|e| (e.idx, if classify::ext_of(&e.path) == "json" { 64 * 1024 } else { limits.head_bytes }))
        .collect();
    let mut classes: std::collections::HashMap<usize, classify::Classified> = std::collections::HashMap::new();
    {
        let by_idx: std::collections::HashMap<usize, &safety::Entry> = entries.iter().map(|e| (e.idx, e)).collect();
        reader.heads(&wanted, budget, &mut |idx, head| {
            if let Some(e) = by_idx.get(&idx) {
                classes.insert(idx, classify::classify(&e.path, head, e.size));
            }
        })?;
    }
    let mut sorted: Vec<(String, classify::Classified)> = Vec::new();
    let mut order: Vec<usize> = Vec::new();
    for e in entries.iter().filter(|e| !e.is_dir) {
        let k = classes.remove(&e.idx).unwrap_or_else(|| classify::classify(&e.path, &[], e.size));
        sorted.push((e.path.clone(), k));
        order.push(e.idx);
    }
    classify::promote_linked_notes(&mut sorted);
    Ok((entries, order.into_iter().zip(sorted.into_iter().map(|(_, k)| k)).collect()))
}

/// What listing found, for `counts_json`.
pub(crate) struct Found {
    pub files: i64,
    pub folders: i64,
    pub refused: i64,
    pub special: i64,
    pub encrypted: i64,
    pub bytes: u64,
}

/// Write one item per file (folders only count). An archive found inside another has `parent_idx` = its item and item idx numbers from `base`.
pub(crate) fn insert_entries(tx: &Connection, bid: i64, entries: &[safety::Entry], classified: &mut std::collections::HashMap<usize, classify::Classified>, limits: &Limits, parent_idx: i64, base: i64) -> Result<Found, safety::Refusal> {
    use base64::Engine;
    let mut f = Found { files: 0, folders: 0, refused: 0, special: 0, encrypted: 0, bytes: 0 };
    for e in entries {
        if e.is_dir {
            f.folders += 1;
            continue;
        }
        f.files += 1;
        f.bytes += e.size;
        f.refused += e.refused.is_some() as i64;
        f.special += e.special.is_some() as i64;
        f.encrypted += e.encrypted as i64;
        let mut warnings: Vec<String> = e.notes.clone();
        if e.case_collision {
            warnings.push("Another file has the same name apart from capital letters".into());
        }
        let folder = e.path.rsplit_once('/').map(|(f, _)| f.to_string()).unwrap_or_default();
        let mut k = classified.remove(&e.idx).unwrap_or_else(|| classify::classify(&e.path, &[], e.size));
        if let Some(why) = &e.refused {
            k = classify::Classified { class: "unsupported", format: k.format, reason: why.clone(), frontmatter: false, wikilink: false };
        } else if let Err(msg) = safety::check_entry(e, limits, k.class) {
            k = classify::Classified { class: "unsupported", format: k.format, reason: msg, frontmatter: false, wikilink: false };
        }
        tx.execute(
            "INSERT INTO archive_import_items (batch_id, idx, parent_idx, path, raw_name_b64, folder, size, packed, class, format, reason, warnings_json, status) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'listed')",
            params![bid, base + e.idx as i64, parent_idx, e.path, base64::engine::general_purpose::STANDARD.encode(&e.raw_name), folder, e.size as i64, e.packed as i64, k.class, k.format, k.reason, json!(warnings).to_string()],
        )
        .map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    }
    Ok(f)
}

/// Read the archive's headers and write one item per file. Names are decoded per archive; `enc` forces a code page.
fn list_into_db(cfg: &Config, db: &Connection, bid: i64, format: detect::Format, enc: Option<&str>) -> Result<(), safety::Refusal> {
    let path = store::tmp_dir(cfg, bid).join("archive.bin");
    let limits = Limits::from_env();
    let mut budget = safety::Budget::new(limits.clone(), limits.list_secs, Arc::new(std::sync::atomic::AtomicBool::new(false)));
    let mut reader = open_reader(format, &path, enc)?;
    let (entries, mut classified) = read_and_classify(reader.as_mut(), &mut budget, &limits)?;
    let encoding = reader.encoding();
    let tx = db.unchecked_transaction().map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    let _ = tx.execute("DELETE FROM archive_import_items WHERE batch_id=?1", params![bid]);
    let f = insert_entries(&tx, bid, &entries, &mut classified, &limits, -1, 0)?;
    let counts = json!({"entries": entries.len(), "files": f.files, "folders": f.folders, "refused": f.refused, "special": f.special, "encrypted": f.encrypted, "bytes": f.bytes});
    tx.execute("UPDATE archive_imports SET format=?1, name_encoding=?2, counts_json=?3 WHERE id=?4", params![format.word(), encoding, counts.to_string(), bid]).map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    tx.commit().map_err(|_| safety::Refusal::new(500, "Could not record the files"))?;
    recognise_nd_export(db, bid, reader.as_mut(), &mut budget, &entries);
    // TH-09: the world's look is not a file to read into entries; it has its own button
    let _ = db.execute(
        "UPDATE archive_import_items SET class='ignored', reason='The look of the world: import it with its own button above the list' WHERE batch_id=?1 AND parent_idx=-1 AND path='theme.ndtheme'",
        params![bid],
    );
    Ok(())
}

/// An archive whose root `manifest.json` says it is an nd-world export (docs/IMPORT_PLAN.md EX-09): the manifest is kept at once (the dialog shows
/// "nd-world export from …" before Start), every entity file is an `ndexport` file read exactly (never by the AI), and the files that only describe the
/// export (README, manifest, templates) are left alone.
fn recognise_nd_export(db: &Connection, bid: i64, reader: &mut dyn safety::ArchiveReader, budget: &mut safety::Budget, entries: &[safety::Entry]) {
    let Some(e) = entries.iter().find(|e| !e.is_dir && e.refused.is_none() && e.path == "manifest.json" && e.size > 0 && e.size <= 64 * 1024) else { return };
    let mut manifest: Option<Value> = None;
    let _ = reader.heads(&[(e.idx, 64 * 1024)], budget, &mut |_, head| {
        manifest = serde_json::from_slice::<Value>(head).ok();
    });
    let Some(m) = manifest.filter(|m| m["app"] == "nd-world" && m["format"] == "nd-export") else { return };
    let _ = db.execute("UPDATE archive_imports SET manifest_json=?1 WHERE id=?2", params![m.to_string(), bid]);
    let _ = db.execute(
        "UPDATE archive_import_items SET class='ignored', reason='Describes the nd-world export; nothing to import' WHERE batch_id=?1 AND parent_idx=-1 AND (path IN ('manifest.json','README.md') OR path LIKE 'templates/%.json')",
        params![bid],
    );
    // the entries: notes of a vault, rows of tables (the entity files of a bundle are `ndexport` already); the AI is never offered for them
    let _ = db.execute(
        "UPDATE archive_import_items SET class='ndexport', reason='' WHERE batch_id=?1 AND parent_idx=-1 AND class IN ('structured','prose') AND format IN ('md','csv','tsv') AND path NOT IN ('README.md')",
        params![bid],
    );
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

/// `POST batches/{id}/choices {items:[{idx, choice}], folders:[{path, choice}]}`: folders first (only the files whose class allows the choice change), then
/// single files (a choice the class does not allow is refused). `""` or `"default"` takes a choice back.
fn set_choices(db: &Connection, wid: i64, id: i64, input: &Value) -> Response<Body> {
    let status: Option<String> = db.query_row("SELECT status FROM archive_imports WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).optional().ok().flatten();
    match status.as_deref() {
        None => return detail(StatusCode::NOT_FOUND, "No such archive import in this world"),
        Some("listed") => {}
        Some(_) => return detail(StatusCode::CONFLICT, "The choices can only be changed before the import is started"),
    }
    let norm = |c: &str| if c == "default" { String::new() } else { c.to_string() };
    let check = |c: &str| -> Result<(), String> {
        if c.is_empty() || inventory::known_choice(c) {
            Ok(())
        } else {
            Err(format!("“{c}” is not a choice"))
        }
    };
    let items = load_items(db, id);
    let by_idx: std::collections::HashMap<i64, &inventory::Item> = items.iter().map(|i| (i.idx, i)).collect();
    let mut changes: std::collections::BTreeMap<i64, String> = std::collections::BTreeMap::new();
    let (mut skipped_folder_files, mut applied_folder_files) = (0, 0);
    for f in input.get("folders").and_then(Value::as_array).cloned().unwrap_or_default() {
        let path = f.get("path").and_then(Value::as_str).unwrap_or("").trim_matches('/').to_string();
        let choice = norm(f.get("choice").and_then(Value::as_str).unwrap_or(""));
        if let Err(m) = check(&choice) {
            return detail(StatusCode::BAD_REQUEST, &m);
        }
        let prefix = format!("{path}/");
        for it in &items {
            if !(path.is_empty() || it.folder == path || it.folder.starts_with(&prefix)) {
                continue;
            }
            if choice.is_empty() || inventory::allowed_item(it).contains(&choice.as_str()) {
                changes.insert(it.idx, choice.clone());
                applied_folder_files += 1;
            } else {
                skipped_folder_files += 1;
            }
        }
    }
    for c in input.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
        let (Some(idx), choice) = (c.get("idx").and_then(Value::as_i64), norm(c.get("choice").and_then(Value::as_str).unwrap_or(""))) else { return detail(StatusCode::BAD_REQUEST, "Each item needs an idx and a choice") };
        if let Err(m) = check(&choice) {
            return detail(StatusCode::BAD_REQUEST, &m);
        }
        let Some(it) = by_idx.get(&idx) else { return detail(StatusCode::NOT_FOUND, &format!("There is no file number {idx} in this archive")) };
        if !choice.is_empty() && !inventory::allowed_item(it).contains(&choice.as_str()) {
            let msg = if matches!(choice.as_str(), "structured" | "picture" | "clip" | "map") { format!("“{choice}” is not available in this version for {}", it.path) } else { format!("“{choice}” is not a choice for {} ({} file)", it.path, it.class) };
            return detail(StatusCode::BAD_REQUEST, &msg);
        }
        changes.insert(idx, choice);
    }
    let Ok(tx) = db.unchecked_transaction() else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the choices") };
    for (idx, choice) in &changes {
        let _ = tx.execute("UPDATE archive_import_items SET choice=?1 WHERE batch_id=?2 AND idx=?3", params![choice, id, idx]);
    }
    let _ = tx.execute("UPDATE archive_imports SET updated_at=?1 WHERE id=?2", params![store::now(), id]);
    if tx.commit().is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the choices");
    }
    let mut v = view(db, wid, id).unwrap_or(json!({}));
    v["changed"] = json!(changes.len());
    v["folder_files_changed"] = json!(applied_folder_files);
    v["folder_files_skipped"] = json!(skipped_folder_files);
    body_of(StatusCode::OK, &v)
}
