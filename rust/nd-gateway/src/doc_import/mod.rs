//! Import entities from documents with the local AI (docs/DOCUMENT_IMPORT.md). GM only, world-scoped.
//!
//! * `text.rs` reads .md/.txt/.html/.docx/.odt/.rtf/.pdf into pieces that remember their page and heading path (no outside converter, no OCR);
//! * `chunk.rs` cuts the pieces into parts that fit the model's window;
//! * `prompt.rs` / `proposal.rs` ask the model per part and read its answer as data, through the hardened ladder of `ai_stats::answer`;
//! * `dupes.rs` merges the same entry found in several parts and finds the entities the world already has;
//! * `job.rs` is the detached job (progress, cancel, continue, restart sweep) and the review list;
//! * `apply.rs` writes what the GM ticked (one transaction per entity, entity history, relations) and undoes it.
//!
//! Nothing is written to the world until the GM presses Import. The routes:
//! `GET /api/doc-import/options`, `POST /api/doc-import/files?name=` (the raw file as the body), `POST /api/doc-import/files/{id}/remove`,
//! `GET|POST /api/doc-import/jobs`, `GET /api/doc-import/jobs/{id}`, `POST /api/doc-import/jobs/{id}/(cancel|continue|discard|apply|undo)`.

pub mod apply;
pub mod chunk;
pub mod dupes;
pub mod headings;
pub mod job;
pub mod prompt;
pub mod proposal;
pub mod text;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

#[derive(Debug)]
enum Route {
    Options,
    Upload,
    RemoveFile(i64),
    List,
    Start,
    Get(i64),
    Cancel(i64),
    Continue(i64),
    Discard(i64),
    Apply(i64),
    Undo(i64),
    Diff(i64),
}

fn num(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|n| *n > 0)
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["api", "doc-import", "options"]) => Some(Route::Options),
        ("POST", ["api", "doc-import", "files"]) => Some(Route::Upload),
        ("POST", ["api", "doc-import", "files", id, "remove"]) => Some(Route::RemoveFile(num(id)?)),
        ("GET", ["api", "doc-import", "jobs"]) => Some(Route::List),
        ("POST", ["api", "doc-import", "jobs"]) => Some(Route::Start),
        ("GET", ["api", "doc-import", "jobs", id]) => Some(Route::Get(num(id)?)),
        ("POST", ["api", "doc-import", "jobs", id, "cancel"]) => Some(Route::Cancel(num(id)?)),
        ("POST", ["api", "doc-import", "jobs", id, "continue"]) => Some(Route::Continue(num(id)?)),
        ("POST", ["api", "doc-import", "jobs", id, "discard"]) => Some(Route::Discard(num(id)?)),
        ("POST", ["api", "doc-import", "jobs", id, "apply"]) => Some(Route::Apply(num(id)?)),
        ("POST", ["api", "doc-import", "jobs", id, "undo"]) => Some(Route::Undo(num(id)?)),
        ("GET", ["api", "doc-import", "jobs", id, "diff"]) => Some(Route::Diff(num(id)?)),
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
    let limit = match route {
        Route::Upload => text::MAX_FILE_BYTES + 1,
        Route::Apply(_) => 48 * 1024 * 1024,
        _ => 512 * 1024,
    };
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), limit).await {
            Ok(b) => b,
            Err(_) => {
                let msg = if matches!(route, Route::Upload) { format!("The file is larger than the limit of {} MB per file", text::MAX_FILE_BYTES / 1024 / 1024) } else { "Request body is too large".to_string() };
                return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, &msg));
            }
        }
    } else {
        bytes::Bytes::new()
    };
    let work = tokio::task::spawn_blocking(move || blocking(&cfg, route, wid, user_id, &uri, &headers, &body));
    // reading a file must never hang the request: a document that takes minutes to read is refused
    match tokio::time::timeout(std::time::Duration::from_secs(150), work).await {
        Ok(r) => r.ok(),
        Err(_) => Some(detail(StatusCode::GATEWAY_TIMEOUT, "Reading this file took too long, so it was given up. Try a smaller file, or save it as plain text.")),
    }
}

fn blocking(cfg: &Config, route: Route, wid: i64, user_id: i64, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    if !job::ensure_tables(&db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the import tables");
    }
    let input: Value = if matches!(route, Route::Upload) || body.is_empty() { json!({}) } else { serde_json::from_slice(body).unwrap_or(json!({})) };
    match route {
        Route::Options => body_of(StatusCode::OK, &options(cfg, &db, wid, user_id)),
        Route::Upload => upload(cfg, &db, wid, user_id, uri, body),
        Route::RemoveFile(id) => {
            let n = db.execute("DELETE FROM doc_import_files WHERE id=?1 AND world_id=?2 AND user_id=?3 AND job_id=0", params![id, wid, user_id]).unwrap_or(0);
            body_of(StatusCode::OK, &json!({"ok": n > 0}))
        }
        Route::List => {
            job::purge(&db);
            body_of(StatusCode::OK, &job::list(&db, wid, user_id))
        }
        Route::Start => {
            let lang = crate::i18n::chosen_language(headers).unwrap_or("").to_string();
            match job::start(cfg, &db, wid, user_id, &input, &lang) {
                Ok(jid) => body_of(StatusCode::OK, &json!({"ok": true, "job_id": jid})),
                Err((c, msg)) => detail(code(c), &msg),
            }
        }
        Route::Get(id) => match job::view(&db, wid, id) {
            Some(v) => body_of(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such import in this world"),
        },
        Route::Cancel(id) => body_of(StatusCode::OK, &json!({"ok": job::cancel(&db, wid, id)})),
        Route::Continue(id) => match job::resume(cfg, &db, wid, user_id, id) {
            Ok(()) => body_of(StatusCode::OK, &json!({"ok": true})),
            Err((c, msg)) => detail(code(c), &msg),
        },
        Route::Discard(id) => body_of(StatusCode::OK, &json!({"ok": job::discard(&db, wid, id)})),
        Route::Apply(id) => match apply::apply(cfg, &db, wid, user_id, id, &input) {
            Ok(v) => body_of(StatusCode::OK, &v),
            Err((c, msg)) => detail(code(c), &msg),
        },
        Route::Diff(id) => match apply::diff(&db, wid, id, &query_param(uri, "row").unwrap_or_default(), query_param(uri, "target").and_then(|t| t.parse().ok())) {
            Ok(v) => body_of(StatusCode::OK, &v),
            Err((c, msg)) => detail(code(c), &msg),
        },
        Route::Undo(id) => match apply::undo(&db, wid, id, input.get("file").and_then(Value::as_i64)) {
            Ok(v) => body_of(StatusCode::OK, &v),
            Err((c, msg)) => detail(code(c), &msg),
        },
    }
}

/// What the dialog needs before it opens: the kinds, the limits, whether the AI is set up, the folders, and the import the GM left unfinished.
fn options(cfg: &Config, db: &Connection, wid: i64, user_id: i64) -> Value {
    job::purge(db);
    let kinds: Vec<Value> = job::world_kinds(db, wid)
        .into_iter()
        .map(|(id, label, subs)| json!({"id": id, "label": label, "icon": nd_render::app::data()["kind_icons"][id.as_str()].clone(), "subtypes": subs}))
        .collect();
    let folders: Vec<String> = db.prepare("SELECT DISTINCT folder FROM entities WHERE world_id=?1 AND folder IS NOT NULL AND folder<>'' ORDER BY folder LIMIT 300").and_then(|mut s| s.query_map(params![wid], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
    let active: Option<(i64, String)> = db.query_row("SELECT id, status FROM doc_import_jobs WHERE world_id=?1 AND created_by=?2 AND status IN ('running','done','cancelled','interrupted','error','applied') ORDER BY id DESC LIMIT 1", params![wid, user_id], |r| Ok((r.get(0)?, r.get(1)?))).ok();
    json!({
        "ok": true, "kinds": kinds, "folders": folders, "ai_ready": crate::ai::backend(db).is_some(), "model_default": job::model_default(cfg, db),
        "limits": {"max_file_mb": text::MAX_FILE_BYTES / 1024 / 1024, "max_files": text::MAX_FILES, "max_pages": text::MAX_PAGES, "max_chars": text::MAX_DOC_CHARS, "max_job_chars": text::MAX_JOB_CHARS, "keep_days": job::KEEP_SECS / 86400},
        "formats": [".md", ".markdown", ".txt", ".docx", ".pdf", ".rtf", ".odt", ".html"],
        "active_job": active.map(|a| json!({"id": a.0, "status": a.1})),
    })
}

fn file_json(id: i64, name: &str, e: &text::Extracted, size: usize, keep: bool) -> Value {
    json!({"id": id, "name": name, "format": e.format, "size": size, "pages": e.pages, "chars": e.chars, "truncated": e.truncated, "notes": e.notes, "keep": keep})
}

fn upload(cfg: &Config, db: &Connection, wid: i64, user_id: i64, uri: &Uri, body: &[u8]) -> Response<Body> {
    job::purge(db);
    let name = text::safe_name(&query_param(uri, "name").unwrap_or_default());
    let want_keep = query_param(uri, "keep").is_some_and(|k| k == "1" || k == "true");
    let staged: i64 = db.query_row("SELECT COUNT(*) FROM doc_import_files WHERE world_id=?1 AND user_id=?2 AND job_id=0", params![wid, user_id], |r| r.get(0)).unwrap_or(0);
    if staged as usize >= text::MAX_FILES {
        return detail(StatusCode::BAD_REQUEST, &format!("At most {} documents at a time: remove one, or start the import first", text::MAX_FILES));
    }
    if body.is_empty() {
        return detail(StatusCode::BAD_REQUEST, &format!("“{name}” is empty"));
    }
    // the disk guard: the text is stored (about the size of the file) and, when kept, the original too
    let dir = cfg.db_path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| ".".into());
    if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&dir)) {
        if free < (body.len() as u64).saturating_mul(3).saturating_add(crate::disk::reserve_bytes()) {
            return detail(StatusCode::INSUFFICIENT_STORAGE, &format!("Not enough free disk space for this file ({} MB free; {} MB are kept in reserve)", free / 1024 / 1024, crate::disk::reserve_bytes() / 1024 / 1024));
        }
    }
    let extracted = match text::extract(&name, body) {
        Ok(e) => e,
        Err(r) => return body_of(code(r.status), &json!({"ok": false, "detail": r.message, "code": r.code, "name": name})),
    };
    let mut extracted = extracted;
    let mut keep = false;
    if want_keep {
        let storable = matches!(extracted.format.as_str(), "md" | "txt" | "html" | "pdf" | "docx");
        if !storable {
            extracted.notes.push(format!("The original cannot be kept: a .{} file cannot be stored as a Workbench file (only md, txt, html, pdf and docx).", extracted.format));
        } else if body.len() > crate::world_workbench::files::MAX_FILE {
            extracted.notes.push(format!("The original cannot be kept: the Workbench stores files up to {} MB.", crate::world_workbench::files::MAX_FILE / 1024 / 1024));
        } else {
            keep = true;
        }
    }
    let now = job::now_secs();
    let ok = db.execute(
        "INSERT INTO doc_import_files (world_id, user_id, name, format, size, pages, chars, notes_json, segments_json, keep, original, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![wid, user_id, name, extracted.format, body.len() as i64, extracted.pages as i64, extracted.chars as i64, json!(extracted.notes).to_string(), serde_json::to_string(&extracted.segments).unwrap_or_default(), keep as i64, if keep { Some(body.to_vec()) } else { None }, now],
    );
    if ok.is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "The file could not be stored");
    }
    let id = db.last_insert_rowid();
    body_of(StatusCode::OK, &json!({"ok": true, "file": file_json(id, &name, &extracted, body.len(), keep)}))
}
