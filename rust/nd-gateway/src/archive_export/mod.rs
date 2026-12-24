//! Export entities as an archive (docs/IMPORT_PLAN.md EX-02 to EX-06): the GM picks what (the whole world, a kind, a folder, a tag, a Campaign Room campaign, or
//! picked ids), the layout (a vault of Markdown notes, an nd-world bundle, tables) and the audience, and downloads one zip that the archive importer reads back.
//! GM only, world-scoped. The default audience is the GM copy (owner decision D-01), so every GM-copy answer carries a warning and every export is logged in
//! `archive_exports` and on stderr (who, when, audience, layout, counts). The player copy goes through `audience.rs`, the one filter the entity pages use too.
//!
//! Routes: `GET /api/archive-export/options`, `POST /api/archive-export/estimate`, `POST /api/archive-export` (prepares the export and returns its download link),
//! `GET /api/archive-export/{id}` (the row), `GET /api/archive-export/{id}/download` (the zip, streamed while it is made; once: a second GET is 410).

pub mod book;
pub mod bundle;
pub mod job;
pub mod plan;
pub mod tables;
pub mod vault;
pub mod zipout;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, Response, StatusCode, Uri};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::io::Write;
use std::sync::Arc;

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;
use plan::{Audience, Include, Layout, Plan, Selection};

/// What every GM-copy answer says (owner decision D-01: the GM copy is the default, so the warning is always there).
pub const GM_COPY_WARNING: &str = "This copy contains GM-only text and hidden entities. Do not share it with players — choose Player copy for that.";
/// How long a prepared export can be downloaded.
pub const PREPARED_SECONDS: i64 = 3600;

#[derive(Debug)]
enum Route {
    Options,
    Estimate,
    Create,
    Get(i64),
    Download(i64),
    Cancel(i64),
    Recent,
}

fn num(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|n| *n > 0)
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["api", "archive-export", "options"]) => Some(Route::Options),
        ("POST", ["api", "archive-export", "estimate"]) => Some(Route::Estimate),
        ("POST", ["api", "archive-export"]) => Some(Route::Create),
        ("GET", ["api", "archive-export", "recent"]) => Some(Route::Recent),
        ("POST", ["api", "archive-export", id, "cancel"]) => Some(Route::Cancel(num(id)?)),
        ("GET", ["api", "archive-export", id]) => Some(Route::Get(num(id)?)),
        ("GET", ["api", "archive-export", id, "download"]) => Some(Route::Download(num(id)?)),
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

pub fn ensure_tables(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS archive_exports (
            id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, created_by INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'prepared',
            audience TEXT NOT NULL DEFAULT 'gm', layout TEXT NOT NULL DEFAULT 'vault', selection_json TEXT NOT NULL DEFAULT '{}',
            include_json TEXT NOT NULL DEFAULT '{}', counts_json TEXT NOT NULL DEFAULT '{}', file_name TEXT NOT NULL DEFAULT '',
            tmp_path TEXT NOT NULL DEFAULT '', size INTEGER NOT NULL DEFAULT 0, sha256 TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0, finished_at INTEGER NOT NULL DEFAULT 0, expires_at INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ix_archive_exports_world ON archive_exports(world_id, created_by, status);",
    )
    .is_ok()
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// `2026-12-20T14:05:09Z`
pub fn iso(secs: i64) -> String {
    let (y, m, d) = crate::export::civil_from_days(secs.div_euclid(86400));
    let rem = secs.rem_euclid(86400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// `<world slug>-<layout>-<YYYYMMDD-HHMM>.zip`, ASCII only (the slug's other characters become `_`).
pub fn file_name(slug: &str, layout: Layout, secs: i64) -> String {
    let (y, m, d) = crate::export::civil_from_days(secs.div_euclid(86400));
    let rem = secs.rem_euclid(86400);
    let slug: String = slug.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{}-{}-{y:04}{m:02}{d:02}-{:02}{:02}.{}", if slug.is_empty() { "world".to_string() } else { slug }, layout.word(), rem / 3600, rem % 3600 / 60, layout.extension())
}

/// Write the whole export into `w` (a streamed zip) and hand `w` back so the caller can flush it.
pub fn write_zip<W: Write>(w: W, plan: &Plan, layout: Layout, selection: &Selection, secs: i64) -> std::io::Result<W> {
    let mut zip = zipout::ZipOut::new(w, secs.max(0) as u64);
    let created = iso(secs);
    match layout {
        Layout::Vault => {
            zip.add_bytes("manifest.json", (serde_json::to_string_pretty(&plan.manifest(layout, selection, &created)).unwrap_or_default() + "\n").as_bytes())?;
            vault::write(&mut zip, plan)?;
        }
        Layout::Bundle => bundle::write(&mut zip, plan, selection, &created)?,
        Layout::BookPdf | Layout::BookDocx => {
            // normally a book is sent as the bare file (`write_export`); inside a zip it comes with the manifest
            zip.add_bytes("manifest.json", (serde_json::to_string_pretty(&plan.manifest(layout, selection, &created)).unwrap_or_default() + "\n").as_bytes())?;
            zip.add_bytes(&format!("{}-book.{}", plan.world_slug, layout.extension()), &book::render(plan, layout, secs))?;
        }
        Layout::Tables => {
            zip.add_bytes("manifest.json", (serde_json::to_string_pretty(&plan.manifest(layout, selection, &created)).unwrap_or_default() + "\n").as_bytes())?;
            tables::write(&mut zip, plan)?;
        }
    }
    if let Some(theme) = &plan.theme {
        zip.add_bytes("theme.ndtheme", theme)?;
    }
    zip.finish()
}

/// What the download sends: a zip, or for a book the one PDF / Word file.
pub fn write_export<W: Write>(mut w: W, plan: &Plan, layout: Layout, selection: &Selection, secs: i64) -> std::io::Result<W> {
    if layout.is_book() {
        w.write_all(&book::render(plan, layout, secs))?;
        return Ok(w);
    }
    write_zip(w, plan, layout, selection, secs)
}

struct Request2 {
    audience: Audience,
    layout: Layout,
    selection: Selection,
    include: Include,
    /// the GM asked for the export to be made in the background
    background: bool,
}

fn read_request(input: &Value) -> Result<Request2, String> {
    let audience = Audience::parse(input["audience"].as_str().unwrap_or("")).ok_or("The audience is \"gm\" or \"players\"")?;
    let layout = Layout::parse(input["layout"].as_str().unwrap_or("")).ok_or("The layout is \"vault\", \"bundle\", \"tables\", \"book_pdf\" or \"book_docx\"")?;
    Ok(Request2 { audience, layout, selection: Selection::from_json(&input["selection"]), include: Include::from_json(&input["include"]), background: input["background"].as_bool().unwrap_or(false) })
}

fn uploads_of(cfg: &Config) -> std::path::PathBuf {
    cfg.db_path.parent().map(|p| p.join("uploads")).unwrap_or_else(|| std::path::PathBuf::from("uploads"))
}

fn counts_json(plan: &Plan) -> Value {
    let m = plan.manifest(Layout::Vault, &Selection::default(), "");
    let mut c = m["counts"].clone();
    // the GM is the one asking: what was left out is for their eyes (the zip of a player copy says nothing about it)
    c["left_out"] = json!(plan.left_out.len());
    c["media_missing"] = json!(plan.media_missing);
    c
}

/// What the Export card shows before the download: the counts, a size, and the warning of a GM copy.
fn estimate_of(plan: &Plan, layout: Layout) -> Value {
    json!({
        "counts": counts_json(plan), "estimate_bytes": plan.estimate_bytes(), "layout": layout.word(), "audience": plan.audience.word(),
        "warning": if plan.audience == Audience::Gm { json!(GM_COPY_WARNING) } else { Value::Null },
        "left_out": plan.left_out.iter().take(50).map(|(id, why)| json!({"id": id, "reason": why})).collect::<Vec<_>>(),
    })
}

fn options(db: &Connection, wid: i64) -> Value {
    let kinds: Vec<Value> = crate::doc_import::job::world_kinds(db, wid).into_iter().map(|k| json!({"id": k.0, "label": k.1})).collect();
    let campaigns: Vec<Value> = db
        .prepare("SELECT id, name FROM campaigns WHERE world_id=?1 ORDER BY id")
        .and_then(|mut s| s.query_map(params![wid], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?}))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    json!({
        "ok": true, "default_audience": Audience::DEFAULT.word(), "default_layout": Layout::DEFAULT.word(),
        "layouts": [
            {"id": "vault", "label": "Vault of notes (Obsidian)", "hint": "One Markdown note per entity, with links and pictures. Opens in Obsidian and comes back into nd-world."},
            {"id": "bundle", "label": "nd-world bundle (exact)", "hint": "One JSON file per entity with every field, notes, pictures and relations. The exact copy."},
            {"id": "tables", "label": "Tables (CSV / TSV)", "hint": "One spreadsheet per kind, with a column per template field. No pictures."},
            {"id": "book_pdf", "label": "Campaign book (PDF)", "hint": "One printable document: contents, then every entity with its text, notes and relations. Text only, up to 2,000 entities."},
            {"id": "book_docx", "label": "Campaign book (Word)", "hint": "The same book as a Word file you can edit. Text only, up to 2,000 entities."},
        ],
        "audiences": [
            {"id": "gm", "label": "GM copy", "hint": "Everything you can see, including GM-only text and hidden entities."},
            {"id": "players", "label": "Player copy", "hint": "Only what players may see."},
        ],
        "include_defaults": Include::default().to_json(), "warning": GM_COPY_WARNING, "prepared_minutes": PREPARED_SECONDS / 60,
        "kinds": kinds, "campaigns": campaigns,
    })
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse(&method, uri.path())?;
    let c2 = cfg.clone();
    let (m2, u2, h2) = (method.clone(), uri.clone(), headers.clone());
    let who_res = tokio::task::spawn_blocking(move || who(&c2, &m2, &u2, &h2)).await.ok()?;
    let (wid, user_id) = match who_res {
        Ok(v) => v,
        Err(resp) => return Some(resp),
    };
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 256 * 1024).await {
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
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    if !ensure_tables(&db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the export table");
    }
    match route {
        Route::Options => body_of(StatusCode::OK, &options(&db, wid)),
        Route::Estimate => match read_request(&input).and_then(|r| plan::build(&db, &uploads_of(cfg), wid, r.audience, &r.selection, &r.include).map(|p| (r, p))) {
            Ok((r, p)) => match if r.layout.is_book() { book::check(&p, job::needs_job(&p, r.background)) } else { Ok(()) } {
                Ok(()) => body_of(StatusCode::OK, &json!({"ok": true, "estimate": estimate_of(&p, r.layout), "job": job::needs_job(&p, r.background)})),
                Err(m) => detail(StatusCode::BAD_REQUEST, &m),
            },
            Err(m) => detail(StatusCode::BAD_REQUEST, &m),
        },
        Route::Create => {
            job::purge(cfg, &db);
            create(cfg, &db, wid, user_id, &input)
        }
        Route::Recent => {
            job::purge(cfg, &db);
            body_of(StatusCode::OK, &job::recent(&db, wid, user_id))
        }
        Route::Cancel(id) => match job::cancel(cfg, &db, wid, id) {
            Ok(()) => body_of(StatusCode::OK, &json!({"ok": true})),
            Err(m) => detail(StatusCode::CONFLICT, &m),
        },
        Route::Get(id) => match row_json(&db, wid, id) {
            Some(v) => body_of(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such export in this world"),
        },
        Route::Download(id) => download(cfg, &db, wid, user_id, id),
    }
}

fn row_json(db: &Connection, wid: i64, id: i64) -> Option<Value> {
    db.query_row(
        "SELECT status, audience, layout, selection_json, include_json, counts_json, file_name, size, error, created_at, finished_at, expires_at FROM archive_exports WHERE id=?1 AND world_id=?2",
        params![id, wid],
        |r| {
            let parse = |s: String| serde_json::from_str::<Value>(&s).unwrap_or(json!({}));
            Ok(json!({"ok": true, "export": {"id": id, "status": r.get::<_, String>(0)?, "audience": r.get::<_, String>(1)?, "layout": r.get::<_, String>(2)?, "selection": parse(r.get(3)?), "include": parse(r.get(4)?),
                "counts": parse(r.get(5)?), "file_name": r.get::<_, String>(6)?, "size": r.get::<_, i64>(7)?, "error": r.get::<_, String>(8)?, "created_at": r.get::<_, i64>(9)?, "finished_at": r.get::<_, i64>(10)?, "expires_at": r.get::<_, i64>(11)?}}))
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn create(cfg: &Config, db: &Connection, wid: i64, user_id: i64, input: &Value) -> Response<Body> {
    let r = match read_request(input) {
        Ok(r) => r,
        Err(m) => return detail(StatusCode::BAD_REQUEST, &m),
    };
    let p = match plan::build(db, &uploads_of(cfg), wid, r.audience, &r.selection, &r.include) {
        Ok(p) => p,
        Err(m) => return detail(StatusCode::BAD_REQUEST, &m),
    };
    if p.ents.is_empty() {
        return detail(StatusCode::BAD_REQUEST, "Nothing to export: the selection holds no entity");
    }
    let as_job = job::needs_job(&p, r.background);
    if r.layout.is_book() {
        if let Err(m) = book::check(&p, as_job) {
            return detail(StatusCode::BAD_REQUEST, &m);
        }
    }
    let t = now();
    let name = file_name(&p.world_slug, r.layout, t);
    let counts = counts_json(&p);
    if as_job {
        let ok = db.execute(
            "INSERT INTO archive_exports (world_id, created_by, status, audience, layout, selection_json, include_json, counts_json, file_name, created_at, expires_at) VALUES (?1,?2,'running',?3,?4,?5,?6,?7,?8,?9,?10)",
            params![wid, user_id, r.audience.word(), r.layout.word(), r.selection.to_json().to_string(), r.include.to_json().to_string(), counts.to_string(), name, t, t + job::KEEP_SECONDS],
        );
        if ok.is_err() {
            return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the export");
        }
        let id = db.last_insert_rowid();
        eprintln!("nd-gateway: export {id} by user {user_id} world {wid} audience={} layout={} entities={} at={} (as a job)", r.audience.word(), r.layout.word(), p.ents.len(), iso(t));
        let estimate = estimate_of(&p, r.layout);
        let _ = db.execute("UPDATE archive_exports SET tmp_path=?1 WHERE id=?2", params![job::path_for(cfg, id, r.layout).to_string_lossy().to_string(), id]);
        if let Err(m) = job::spawn(cfg, id, p, r.layout, r.selection.clone()) {
            let _ = db.execute("DELETE FROM archive_exports WHERE id=?1", params![id]);
            return detail(StatusCode::INSUFFICIENT_STORAGE, &m);
        }
        return body_of(StatusCode::OK, &json!({"ok": true, "id": id, "job": true, "status_url": format!("/api/archive-export/{id}"), "download_url": format!("/api/archive-export/{id}/download"), "file_name": name, "estimate": estimate}));
    }
    let ok = db.execute(
        "INSERT INTO archive_exports (world_id, created_by, status, audience, layout, selection_json, include_json, counts_json, file_name, created_at, expires_at) VALUES (?1,?2,'prepared',?3,?4,?5,?6,?7,?8,?9,?10)",
        params![wid, user_id, r.audience.word(), r.layout.word(), r.selection.to_json().to_string(), r.include.to_json().to_string(), counts.to_string(), name, t, t + PREPARED_SECONDS],
    );
    if ok.is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the export");
    }
    let id = db.last_insert_rowid();
    // the log line of docs/IMPORT_PLAN.md 2.4 (D-01): who, when, for whom, what
    eprintln!("nd-gateway: export {id} by user {user_id} world {wid} audience={} layout={} entities={} at={}", r.audience.word(), r.layout.word(), p.ents.len(), iso(t));
    body_of(StatusCode::OK, &json!({"ok": true, "id": id, "stream": true, "download_url": format!("/api/archive-export/{id}/download"), "file_name": name, "estimate": estimate_of(&p, r.layout)}))
}

/// The finished file of a job: as often as wanted until it expires, then 410.
fn serve_job_file(cfg: &Config, db: &Connection, id: i64, layout: &str, file_name: &str, expires: i64) -> Response<Body> {
    let Some(layout) = Layout::parse(layout) else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "The export record is damaged") };
    if expires < now() {
        job::purge(cfg, db);
        return detail(StatusCode::GONE, "This export has expired and its file was deleted. Prepare it again.");
    }
    let Some(path) = job::finished_file(cfg, id, layout) else {
        return detail(StatusCode::GONE, "The file of this export is gone. Prepare it again.");
    };
    let Ok(f) = std::fs::File::open(&path) else { return detail(StatusCode::GONE, "The file of this export is gone. Prepare it again.") };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let stream = tokio_util::io::ReaderStream::with_capacity(tokio::fs::File::from_std(f), 256 * 1024);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", layout.mime())
        .header("content-length", len)
        .header("content-disposition", format!("attachment; filename=\"{file_name}\""))
        .header("cache-control", "private, no-store")
        .header("x-nd-served-by", "gateway")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the download"))
}

fn download(cfg: &Config, db: &Connection, wid: i64, user_id: i64, id: i64) -> Response<Body> {
    let row: Option<(String, String, String, String, String, String, i64)> = db
        .query_row("SELECT status, audience, layout, selection_json, include_json, file_name, expires_at FROM archive_exports WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
        .optional()
        .ok()
        .flatten();
    let Some((status, audience, layout, sel, inc, file_name, expires)) = row else { return detail(StatusCode::NOT_FOUND, "No such export in this world") };
    if status == "running" {
        return detail(StatusCode::CONFLICT, "This export is still being made. Try again when it is done.");
    }
    if status == "expired" {
        return detail(StatusCode::GONE, "This export has expired and its file was deleted. Prepare it again.");
    }
    if status == "done" {
        return serve_job_file(cfg, db, id, &layout, &file_name, expires);
    }
    if status != "prepared" {
        return detail(StatusCode::GONE, "This download link was used already. Prepare the export again.");
    }
    if expires < now() {
        let _ = db.execute("UPDATE archive_exports SET status='expired' WHERE id=?1", params![id]);
        return detail(StatusCode::GONE, "This download link has expired. Prepare the export again.");
    }
    // one download per link: the row is claimed before a byte is written
    if db.execute("UPDATE archive_exports SET status='streamed' WHERE id=?1 AND status='prepared'", params![id]).unwrap_or(0) == 0 {
        return detail(StatusCode::GONE, "This download link was used already. Prepare the export again.");
    }
    let (Some(audience), Some(layout)) = (Audience::parse(&audience), Layout::parse(&layout)) else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "The export record is damaged") };
    let selection = Selection::from_json(&serde_json::from_str(&sel).unwrap_or(json!({})));
    let include = Include::from_json(&serde_json::from_str(&inc).unwrap_or(json!({})));
    let fail = |m: &str| {
        let _ = db.execute("UPDATE archive_exports SET status='error', error=?1, finished_at=?2 WHERE id=?3", params![m, now(), id]);
        detail(StatusCode::INTERNAL_SERVER_ERROR, m)
    };
    let uploads = uploads_of(cfg);
    let p = match plan::build(db, &uploads, wid, audience, &selection, &include) {
        Ok(p) => p,
        Err(m) => return fail(&m),
    };
    let counts = counts_json(&p);
    let _ = db.execute("UPDATE archive_exports SET counts_json=?1 WHERE id=?2", params![counts.to_string(), id]);
    eprintln!("nd-gateway: export {id} streaming for user {user_id} world {wid} audience={} layout={} entities={}", audience.word(), layout.word(), p.ents.len());
    let started = now();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(8);
    let cfg2 = cfg.clone();
    std::thread::spawn(move || {
        let size = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let w = zipout::CountWriter { inner: zipout::ChanWriter::new(tx.clone()), n: size.clone() };
        let res = write_export(w, &p, layout, &selection, started).and_then(|mut w| w.flush());
        let t = now();
        if let Some(db) = writes::open(&cfg2) {
            match &res {
                Ok(()) => {
                    let _ = db.execute("UPDATE archive_exports SET status='streamed', size=?1, finished_at=?2 WHERE id=?3", params![size.load(std::sync::atomic::Ordering::Relaxed) as i64, t, id]);
                }
                Err(e) => {
                    let _ = db.execute("UPDATE archive_exports SET status='error', error=?1, finished_at=?2 WHERE id=?3", params![e.to_string(), t, id]);
                }
            }
        }
        if let Err(e) = res {
            let _ = tx.blocking_send(Err(e)); // cuts the download off, so a broken export never looks complete
        }
    });
    let stream = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", layout.mime())
        .header("content-disposition", format!("attachment; filename=\"{file_name}\""))
        .header("cache-control", "private, no-store")
        .header("x-accel-buffering", "no")
        .header("x-nd-served-by", "gateway")
        .body(Body::from_stream(stream))
        .unwrap_or_else(|_| detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the download"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_and_times() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(file_name("the-gull", Layout::Vault, 1_766_239_509), "the-gull-vault-20251220-1405.zip");
        assert_eq!(file_name("Мир", Layout::Bundle, 0), "___-bundle-19700101-0000.zip");
        assert_eq!(file_name("", Layout::Tables, 0), "world-tables-19700101-0000.zip");
    }

    #[test]
    fn routes_parse() {
        assert!(handles(&Method::POST, "/api/archive-export"));
        assert!(handles(&Method::GET, "/api/archive-export/options"));
        assert!(handles(&Method::GET, "/api/archive-export/12/download"));
        assert!(!handles(&Method::GET, "/api/archive-export/x/download"));
        assert!(!handles(&Method::DELETE, "/api/archive-export"));
    }
}
