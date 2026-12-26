//! The originals of "Bulk Image Format Conversion" (the Import page): moved aside instead of deleted, under `uploads/_originals/<batch>/` with a journal, so
//! that a conversion can be undone. Players are never sent anything from there; backups include it; only "Remove originals" deletes it.
//!
//! * `GET  /api/import/conversions`                  the batches of the current world
//! * `POST /api/import/conversions/{batch}/undo`     the originals go back and the references with them
//! * `POST /api/import/conversions/{batch}/remove`   the originals are deleted
//!
//! A conversion writes the journal before it makes anything (`converting`), again before the references change (`planned`), and when the originals have been
//! moved (`done`). Stopped anywhere in between, the originals are still in place or in the batch, and undo (or the next conversion) puts things right.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use rand::Rng;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::config::Config;

pub const FOLDER: &str = "_originals";

/// One conversion, undo or removal at a time (per data folder): they move the same files.
static BUSY: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

pub struct Busy(PathBuf);

pub fn busy(cfg: &Config) -> Option<Busy> {
    let data = uploads(cfg);
    let mut held = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    (!held.contains(&data)).then(|| {
        held.push(data.clone());
        Busy(data)
    })
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p != &self.0);
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Reference {
    /// entity, character, schematic_bg, schematic_embed, board, album or map
    pub kind: String,
    pub id: i64,
    pub old: String,
    pub new: String,
    /// the original behind `old`, relative to `uploads/`
    pub file: String,
}

/// A picture, both paths relative to `uploads/`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Picture {
    pub original: String,
    pub converted: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Journal {
    pub batch: String,
    pub world_id: i64,
    pub created_at: u64,
    pub format: String,
    pub state: String,
    pub files: Vec<Picture>,
    pub references: Vec<Reference>,
}

pub fn uploads(cfg: &Config) -> PathBuf {
    cfg.db_path.parent().unwrap_or(Path::new(".")).join("uploads")
}

fn folder(cfg: &Config, batch: &str) -> PathBuf {
    uploads(cfg).join(FOLDER).join(batch)
}

pub fn sha256(path: &Path) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Journal {
    pub fn new(world_id: i64, format: &str) -> Journal {
        let created_at = crate::util::now_secs();
        Journal { batch: format!("{created_at}-{:08x}", rand::thread_rng().gen::<u32>()), world_id, created_at, format: format.into(), state: "converting".into(), ..Journal::default() }
    }

    /// Written whole or not at all.
    pub fn save(&self, cfg: &Config) -> std::io::Result<()> {
        let dir = folder(cfg, &self.batch);
        std::fs::create_dir_all(&dir)?;
        let part = dir.join(".journal.part");
        std::fs::write(&part, serde_json::to_vec(self)?)?;
        std::fs::File::open(&part)?.sync_all()?;
        std::fs::rename(part, dir.join("journal.json"))
    }

    pub fn load(cfg: &Config, batch: &str) -> Option<Journal> {
        if batch.is_empty() || !batch.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return None;
        }
        serde_json::from_slice::<Journal>(&std::fs::read(folder(cfg, batch).join("journal.json")).ok()?).ok().filter(|j| j.batch == batch)
    }

    pub fn drop_folder(&self, cfg: &Config) {
        let _ = std::fs::remove_dir_all(folder(cfg, &self.batch));
    }

    /// Moves the originals of the converted pictures into the batch. Called once the references are written.
    pub fn retire(&mut self, cfg: &Config) -> std::io::Result<()> {
        let dir = folder(cfg, &self.batch);
        for f in &self.files {
            let (Some(rel), from) = (plain(&f.original), uploads(cfg).join(&f.original)) else { continue };
            if from.is_file() {
                let to = dir.join(rel);
                std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
                std::fs::rename(from, to)?;
            }
        }
        self.state = "done".into();
        self.save(cfg)
    }

    /// The originals that are in the batch now: (number, bytes).
    fn held(&self, cfg: &Config) -> (u64, u64) {
        let dir = folder(cfg, &self.batch);
        self.files.iter().filter_map(|f| std::fs::metadata(dir.join(plain(&f.original)?)).ok()).fold((0, 0), |(n, b), m| (n + 1, b + m.len()))
    }
}

/// A path that stays below the folder it is joined to.
fn plain(rel: &str) -> Option<&Path> {
    let p = Path::new(rel);
    (!rel.is_empty() && p.components().all(|c| matches!(c, std::path::Component::Normal(_)))).then_some(p)
}

fn batches(cfg: &Config, world: i64) -> Vec<Journal> {
    let mut out: Vec<Journal> = std::fs::read_dir(uploads(cfg).join(FOLDER))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Journal::load(cfg, &e.file_name().to_string_lossy()))
        .filter(|j| j.world_id == world)
        .collect();
    out.sort_by(|a, b| b.batch.cmp(&a.batch));
    out
}

/// Whether any current text (history aside) or map file names the file `name`.
fn named(cfg: &Config, db: &Connection, name: &str) -> bool {
    let in_db = || -> rusqlite::Result<bool> {
        let tables: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for t in tables.iter().filter(|t| crate::auto_backup::stage::ident(t) && !t.contains("history") && !t.contains("revision")) {
            let mut st = db.prepare(&format!("SELECT * FROM \"{t}\""))?;
            let n = st.column_count();
            let mut rows = st.query([])?;
            while let Some(row) = rows.next()? {
                for i in 0..n {
                    if matches!(row.get_ref(i)?, rusqlite::types::ValueRef::Text(b) if String::from_utf8_lossy(b).contains(name)) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    };
    let in_maps = crate::maps::maps_dir(cfg)
        .into_iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .any(|e| std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains(name)));
    // a database that cannot be read keeps the file
    in_maps || in_db().unwrap_or(true)
}

/// Removes a converted picture nothing points at.
fn drop_converted(cfg: &Config, db: &Connection, f: &Picture, is_map: bool) {
    let Some(rel) = plain(&f.converted) else { return };
    let name = rel.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    // a map's picture is found by its name, not by a reference: left there, it would be shown instead of the original
    if is_map || !named(cfg, db, &name) {
        let _ = std::fs::remove_file(uploads(cfg).join(rel));
    }
}

/// Conversions that were cut off while still converting: nothing points at what they made, so it goes, with their journal.
pub fn clear_unfinished(cfg: &Config, db: &Connection, world: i64) {
    for j in batches(cfg, world).into_iter().filter(|j| j.state == "converting") {
        for f in &j.files {
            drop_converted(cfg, db, f, false);
        }
        j.drop_folder(cfg);
    }
}

fn swap(value: &mut Value, from: &str, to: &str) -> usize {
    match value {
        Value::String(s) if s == from => {
            *s = to.into();
            1
        }
        Value::Array(a) => a.iter_mut().map(|v| swap(v, from, to)).sum(),
        Value::Object(o) => o.values_mut().map(|v| swap(v, from, to)).sum(),
        _ => 0,
    }
}

/// Points one reference back. Ok(false): it was changed since the conversion, and is left as it is.
fn point_back(db: &Connection, r: &Reference, stamp: &str) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let (table, column) = match r.kind.as_str() {
        "entity" => ("entities", "image_url"),
        "character" => ("player_characters", "portrait_url"),
        "schematic_bg" => ("schematics", "image_url"),
        "schematic_embed" => ("schematics", "elements_json"),
        "board" => ("invest_boards", "nodes_json"),
        "album" => ("image_albums", "image_urls_json"),
        // a map's picture is found by its file name: nothing to rewrite
        _ => return Ok(true),
    };
    let current: Option<String> = db.query_row(&format!("SELECT {column} FROM {table} WHERE id = ?1"), [r.id], |row| row.get(0)).optional()?.flatten();
    let Some(current) = current else { return Ok(false) };
    let restored = if matches!(r.kind.as_str(), "schematic_embed" | "board" | "album") {
        let Ok(mut doc) = serde_json::from_str::<Value>(&current) else { return Ok(false) };
        if swap(&mut doc, &r.new, &r.old) == 0 {
            // already back (an undo that was cut off)
            return Ok(swap(&mut doc, &r.old, &r.old) > 0);
        }
        nd_render::py_dumps(&doc)
    } else if current == r.new {
        r.old.clone()
    } else {
        return Ok(current == r.old);
    };
    if r.kind == "entity" {
        crate::entity_history::record_change(db, r.id, &[("image_url", rusqlite::types::Value::Text(restored.clone()))], Some("Image conversion undone"));
    }
    if r.kind == "album" {
        db.execute(&format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"), rusqlite::params![restored, r.id])?;
    } else {
        db.execute(&format!("UPDATE {table} SET {column} = ?1, updated_at = ?2 WHERE id = ?3"), rusqlite::params![restored, stamp, r.id])?;
    }
    Ok(true)
}

/// The originals go back to their places, then the references, in one transaction. A picture whose place has been taken by another file keeps its original in
/// the batch; a reference that was changed since is left alone; both are listed.
pub fn undo(cfg: &Config, db: &Connection, journal: &mut Journal) -> Result<Value, String> {
    let dir = folder(cfg, &journal.batch);
    let mut back: Vec<Picture> = vec![];
    let mut skipped: Vec<String> = vec![];
    for f in &journal.files {
        let (Some(rel), Some(_)) = (plain(&f.original), plain(&f.converted)) else { continue };
        let (held, live) = (dir.join(rel), uploads(cfg).join(rel));
        if !live.exists() && held.is_file() {
            // the batch keeps its copy until the references are back
            if std::fs::hard_link(&held, &live).is_err() {
                std::fs::copy(&held, &live).map_err(|e| format!("{}: {e}", f.original))?;
            }
        }
        if sha256(&live).is_ok_and(|h| h == f.sha256) {
            back.push(f.clone());
        } else {
            skipped.push(f.original.clone());
        }
    }
    let here: BTreeSet<&str> = back.iter().map(|f| f.original.as_str()).collect();
    let stamp = crate::orm::now_stamp();
    let fail = |e: rusqlite::Error| format!("The references could not be put back: {e}");
    db.execute_batch("BEGIN IMMEDIATE").map_err(fail)?;
    let written = (|| -> rusqlite::Result<Vec<String>> {
        let mut changed = vec![];
        for r in journal.references.iter().filter(|r| here.contains(r.file.as_str())) {
            if !point_back(db, r, &stamp)? {
                changed.push(r.new.clone());
            }
        }
        Ok(changed)
    })();
    let changed = match written.and_then(|c| db.execute_batch("COMMIT").map(|_| c)) {
        Ok(c) => c,
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            return Err(fail(e));
        }
    };
    for f in &back {
        if let Some(rel) = plain(&f.original) {
            let _ = std::fs::remove_file(dir.join(rel));
        }
        let is_map = journal.references.iter().any(|r| r.kind == "map" && r.file == f.original);
        drop_converted(cfg, db, f, is_map);
    }
    let restored = back.len();
    journal.files.retain(|f| !back.iter().any(|b| b.original == f.original));
    if journal.files.is_empty() {
        journal.drop_folder(cfg);
    } else {
        journal.state = "partly_undone".into();
        journal.save(cfg).map_err(|e| e.to_string())?;
    }
    Ok(json!({"ok": true, "restored": restored, "skipped_files": skipped, "changed_since": changed}))
}

fn view(cfg: &Config, j: &Journal) -> Value {
    let (files, bytes) = j.held(cfg);
    json!({"batch": j.batch, "created_at": j.created_at, "format": j.format, "state": j.state, "pictures": j.files.len(), "originals": files, "bytes": bytes})
}

#[derive(Clone)]
enum Route {
    List,
    Undo(String),
    Remove(String),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let rest: Vec<&str> = path.strip_prefix("/api/import/conversions")?.split('/').filter(|s| !s.is_empty()).collect();
    match (method.as_str(), rest.as_slice()) {
        ("GET", []) => Some(Route::List),
        ("POST", [b, "undo"]) => Some(Route::Undo(b.to_string())),
        ("POST", [b, "remove"]) => Some(Route::Remove(b.to_string())),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/json").header("cache-control", "private, no-store").body(Body::from(value.to_string())).expect("response")
}

fn refuse(status: StatusCode, detail: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": detail}))
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Response<Body> {
    let Some(route) = parse(req.method(), req.uri().path()) else { return refuse(StatusCode::NOT_FOUND, "Not found") };
    let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
    tokio::task::spawn_blocking(move || {
        let Some(db) = crate::writes::open(&cfg) else { return refuse(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
        let Some(actor) = crate::writes::actor_for(&db, &cfg, method.as_str(), &uri, &headers, crate::util::now_secs(), None) else { return refuse(StatusCode::UNAUTHORIZED, "Authentication required") };
        if !crate::direct_interactions::actor_is_gm(&db, actor.user_id) {
            return refuse(StatusCode::FORBIDDEN, "GM access required");
        }
        if let Route::List = route {
            return reply(StatusCode::OK, &json!({"ok": true, "batches": batches(&cfg, actor.world_id).iter().filter(|j| j.state != "converting").map(|j| view(&cfg, j)).collect::<Vec<_>>()}));
        }
        let Some(_one) = busy(&cfg) else { return refuse(StatusCode::CONFLICT, "Pictures are being converted or put back. Try again in a moment") };
        let (Route::Undo(batch) | Route::Remove(batch)) = &route else { return refuse(StatusCode::NOT_FOUND, "Not found") };
        let Some(mut journal) = Journal::load(&cfg, batch).filter(|j| j.world_id == actor.world_id && j.state != "converting") else { return refuse(StatusCode::NOT_FOUND, "That conversion is not there") };
        if let Route::Undo(_) = route {
            return match undo(&cfg, &db, &mut journal) {
                Ok(v) => reply(StatusCode::OK, &v),
                Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &e),
            };
        }
        let (files, bytes) = journal.held(&cfg);
        journal.drop_folder(&cfg);
        reply(StatusCode::OK, &json!({"ok": true, "removed": files, "bytes": bytes}))
    })
    .await
    .unwrap_or_else(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}
