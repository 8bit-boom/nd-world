//! The originals of "Bulk Image Format Conversion" (the Import page): moved aside instead of deleted, under `uploads/_originals/<batch>/` with a journal, so
//! that a conversion can be undone. Players are never sent anything from there; backups include it; only "Remove originals" deletes it.
//! An original that anything still names (a body, a note, a session recap, another world...) stays where it was. A converted file that was changed since is never
//! touched.
//!
//! * `GET  /api/import/conversions`                  the batches of the current world
//! * `POST /api/import/conversions/{batch}/undo`     the originals go back and the references with them
//! * `POST /api/import/conversions/{batch}/remove`   the originals are deleted
//!
//! A conversion writes the journal before it makes anything (`converting`), again before the references change (`planned`), and when the originals have been
//! moved (`done`). Stopped anywhere in between, the originals are still in place or in the batch, and undo (or the next conversion) puts things right.

use std::collections::{BTreeMap, BTreeSet, HashSet};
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
    /// what was written at `converted` ("" while it is being made, or in a journal of an earlier version)
    #[serde(default)]
    pub converted_sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Journal {
    pub batch: String,
    pub world_id: i64,
    pub created_at: u64,
    /// orders batches made within one second
    #[serde(default)]
    pub made_ms: u64,
    pub format: String,
    pub state: String,
    pub files: Vec<Picture>,
    pub references: Vec<Reference>,
}

pub fn uploads(cfg: &Config) -> PathBuf {
    cfg.db_path.parent().unwrap_or(Path::new(".")).join("uploads")
}

/// Old URL -> new URL of the originals that "Remove originals" deleted: an earlier revision of an entry may still name one.
const REPLACED: &str = "replaced.json";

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
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        let created_at = now.as_secs();
        Journal { batch: format!("{created_at}-{:08x}", rand::thread_rng().gen::<u32>()), world_id, created_at, made_ms: now.as_millis() as u64, format: format.into(), state: "converting".into(), ..Journal::default() }
    }

    fn order(&self) -> u64 {
        if self.made_ms > 0 { self.made_ms } else { self.created_at * 1000 }
    }

    /// Written whole or not at all.
    pub fn save(&self, cfg: &Config) -> std::io::Result<()> {
        let dir = folder(cfg, &self.batch);
        std::fs::create_dir_all(&dir)?;
        write_whole(&dir.join("journal.json"), &serde_json::to_vec(self)?)
    }

    pub fn load(cfg: &Config, batch: &str) -> Option<Journal> {
        Journal::read(&uploads(cfg), batch)
    }

    fn read(uploads: &Path, batch: &str) -> Option<Journal> {
        if batch.is_empty() || !batch.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return None;
        }
        serde_json::from_slice::<Journal>(&std::fs::read(uploads.join(FOLDER).join(batch).join("journal.json")).ok()?).ok().filter(|j| j.batch == batch)
    }

    pub fn drop_folder(&self, cfg: &Config) {
        let _ = std::fs::remove_dir_all(folder(cfg, &self.batch));
    }

    fn is_map(&self, f: &Picture) -> bool {
        f.original.starts_with("maps/") || self.references.iter().any(|r| r.kind == "map" && r.file == f.original)
    }

    /// Takes a picture out of the journal; returns it.
    fn forget(&mut self, original: &str) {
        self.files.retain(|f| f.original != original);
        self.references.retain(|r| r.file != original);
    }

    /// Moves the originals of the converted pictures into the batch. Called once the references are written. An original that something still names stays
    /// where it is; returns those.
    pub fn retire(&mut self, cfg: &Config, db: &Connection) -> std::io::Result<Vec<String>> {
        let dir = folder(cfg, &self.batch);
        let names: Vec<String> = self.files.iter().filter_map(|f| file_name(&f.original)).collect();
        let named = still_named(cfg, db, &names);
        let mut kept = vec![];
        for f in self.files.clone() {
            let (Some(rel), Some(name), from) = (plain(&f.original), file_name(&f.original), uploads(cfg).join(&f.original)) else { continue };
            if !from.is_file() {
                continue;
            }
            if named.contains(&name) {
                kept.push(f.original.clone());
                // a map is shown by the name of its picture: with the original in place the new one is not wanted
                if self.is_map(&f) {
                    drop_converted(cfg, db, &f, true);
                    self.forget(&f.original);
                }
                continue;
            }
            let to = dir.join(rel);
            std::fs::create_dir_all(to.parent().unwrap_or(&dir))?;
            std::fs::rename(from, to)?;
            self.carry_titles(db, &f);
        }
        self.state = "done".into();
        self.save(cfg)?;
        Ok(kept)
    }

    /// The title given to a picture goes with it to its new address.
    fn carry_titles(&mut self, db: &Connection, f: &Picture) {
        let (old, new) = (format!("/uploads/{}", f.original), format!("/uploads/{}", f.converted));
        let ids: Vec<i64> = db
            .prepare("SELECT id FROM media_titles WHERE url = ?1")
            .and_then(|mut q| q.query_map([&old], |r| r.get(0))?.collect())
            .unwrap_or_default();
        for id in ids {
            if db.execute("UPDATE OR IGNORE media_titles SET url = ?1 WHERE id = ?2", rusqlite::params![new, id]).is_ok_and(|n| n > 0) {
                self.references.push(Reference { kind: "title".into(), id, old: old.clone(), new: new.clone(), file: f.original.clone() });
            }
        }
    }

    /// The originals that are in the batch now: (number, bytes).
    fn held(&self, cfg: &Config) -> (u64, u64) {
        let dir = folder(cfg, &self.batch);
        self.files.iter().filter_map(|f| std::fs::metadata(dir.join(plain(&f.original)?)).ok()).fold((0, 0), |(n, b), m| (n + 1, b + m.len()))
    }
}

fn file_name(rel: &str) -> Option<String> {
    Some(Path::new(rel).file_name()?.to_string_lossy().to_string())
}

fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let part = path.with_extension("part");
    let mut file = std::fs::File::create(&part)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    std::fs::rename(part, path)?;
    if let Some(dir) = path.parent() {
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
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

/// The ways a file name can be written in a text: as it is, percent-encoded, or escaped as JSON with only ASCII.
fn spellings(name: &str) -> Vec<String> {
    let mut out = vec![name.to_string()];
    let encoded: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~()!*'".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let lower = encoded.split('%').enumerate().map(|(i, part)| if i == 0 || part.len() < 2 { part.to_string() } else { format!("%{}{}", part[..2].to_ascii_lowercase(), &part[2..]) }).collect::<Vec<_>>().join("%");
    let escaped: String = name.encode_utf16().map(|u| if u < 128 { (u as u8 as char).to_string() } else { format!("\\u{u:04x}") }).collect();
    for more in [encoded, lower, escaped] {
        if !out.contains(&more) {
            out.push(more);
        }
    }
    out
}

/// Which of the file `names` some current text names: any table of the database (history aside, and the picture titles, which move with their picture), map
/// and Cartographer files, and text files among the uploads. A name counts when no letter, digit, `-` or `_` comes right before it. A database that cannot be
/// read names them all.
pub fn still_named(cfg: &Config, db: &Connection, names: &[String]) -> HashSet<String> {
    let mut by_spelling: BTreeMap<String, &String> = BTreeMap::new();
    for name in names.iter().filter(|n| !n.is_empty()) {
        for s in spellings(name) {
            by_spelling.insert(s, name);
        }
    }
    let mut found = HashSet::new();
    if by_spelling.is_empty() {
        return found;
    }
    // longest first, so that a name is not lost in a shorter one that starts it
    let mut all: Vec<&String> = by_spelling.keys().collect();
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    let pattern = all.iter().map(|s| regex::escape(s)).collect::<Vec<_>>().join("|");
    let Ok(pattern) = regex::RegexBuilder::new(&pattern).size_limit(256 << 20).build() else { return names.iter().cloned().collect() };
    let mut look = |text: &str| {
        for m in pattern.find_iter(text) {
            let glued = text[..m.start()].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_');
            // "%2Fname": the slash before it is percent-encoded
            let after_slash = text[..m.start()].to_ascii_lowercase().ends_with("%2f");
            if !glued || after_slash {
                if let Some(name) = by_spelling.get(m.as_str()) {
                    found.insert((*name).clone());
                }
            }
        }
    };
    let mut in_db = || -> rusqlite::Result<()> {
        let tables: Vec<String> = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for t in tables.iter().filter(|t| crate::auto_backup::stage::ident(t) && !t.contains("history") && !t.contains("revision") && *t != "media_titles") {
            let mut st = db.prepare(&format!("SELECT * FROM \"{t}\""))?;
            let n = st.column_count();
            let mut rows = st.query([])?;
            while let Some(row) = rows.next()? {
                for i in 0..n {
                    if let rusqlite::types::ValueRef::Text(b) = row.get_ref(i)? {
                        look(&String::from_utf8_lossy(b));
                    }
                }
            }
        }
        Ok(())
    };
    let read = in_db();
    if read.is_err() {
        return names.iter().cloned().collect();
    }
    let mut folders: Vec<PathBuf> = vec![uploads(cfg), cfg.accel_root.join("cartographer")];
    folders.extend(crate::maps::maps_dir(cfg));
    while let Some(dir) = folders.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() {
                if e.file_name() != FOLDER {
                    folders.push(path);
                }
                continue;
            }
            let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            if ["json", "html", "htm", "css", "svg", "md", "txt"].contains(&ext.as_str()) && e.metadata().is_ok_and(|m| m.len() <= 16 << 20) {
                if let Ok(bytes) = std::fs::read(&path) {
                    look(&String::from_utf8_lossy(&bytes));
                }
            }
        }
    }
    found
}

/// Whether the converted file is no longer what the conversion wrote (missing counts as unchanged).
fn changed(cfg: &Config, journal: &Journal, f: &Picture) -> bool {
    let path = uploads(cfg).join(&f.converted);
    if !path.is_file() {
        return false;
    }
    if !f.converted_sha256.is_empty() {
        return sha256(&path).map_or(true, |h| h != f.converted_sha256);
    }
    // a journal of an earlier version: a file written after the journal was is somebody else's
    let time = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    time(&path) > time(&folder(cfg, &journal.batch).join("journal.json"))
}

/// Removes a converted picture nothing points at. One that is not what the conversion wrote stays.
fn drop_converted(cfg: &Config, db: &Connection, f: &Picture, is_map: bool) {
    let Some(rel) = plain(&f.converted) else { return };
    let path = uploads(cfg).join(rel);
    if !f.converted_sha256.is_empty() && sha256(&path).map_or(true, |h| h != f.converted_sha256) {
        return;
    }
    let name = file_name(&f.converted).unwrap_or_default();
    // a map's picture is found by its name, not by a reference: left there, it would be shown instead of the original
    if is_map || still_named(cfg, db, std::slice::from_ref(&name)).is_empty() {
        let _ = std::fs::remove_file(path);
    }
}

/// Conversions that were cut off before anything pointed at what they made: it goes, with their journal.
pub fn clear_unfinished(cfg: &Config, db: &Connection, world: i64) {
    for j in batches(cfg, world) {
        let dead = match j.state.as_str() {
            "converting" => true,
            // the references were never written: every original is in its place and no new name is used
            "planned" => {
                let names: Vec<String> = j.files.iter().filter(|f| !j.is_map(f)).filter_map(|f| file_name(&f.converted)).collect();
                still_named(cfg, db, &names).is_empty() && j.files.iter().all(|f| sha256(&uploads(cfg).join(&f.original)).is_ok_and(|h| h == f.sha256))
            }
            _ => false,
        };
        if !dead {
            continue;
        }
        for f in &j.files {
            // without the hash nobody can say whether a map's picture is ours
            if !(f.converted_sha256.is_empty() && j.is_map(f)) {
                drop_converted(cfg, db, f, j.is_map(f));
            }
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

/// Points one reference from `from` to `to`, on the row as it is now: whatever else changed in it stays. Ok(false): it no longer says `from`, and is left as it
/// is. Run it inside a write transaction.
pub fn repoint(db: &Connection, kind: &str, id: i64, from: &str, to: &str, stamp: &str, note: &str) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension;
    let (table, column) = match kind {
        "entity" => ("entities", "image_url"),
        "character" => ("player_characters", "portrait_url"),
        "schematic_bg" => ("schematics", "image_url"),
        "schematic_embed" => ("schematics", "elements_json"),
        "board" => ("invest_boards", "nodes_json"),
        "album" => ("image_albums", "image_urls_json"),
        "title" => ("media_titles", "url"),
        // a map's picture is found by its file name: nothing to rewrite
        _ => return Ok(true),
    };
    let current: Option<String> = db.query_row(&format!("SELECT {column} FROM {table} WHERE id = ?1"), [id], |row| row.get(0)).optional()?.flatten();
    let Some(current) = current else { return Ok(false) };
    let new = if matches!(kind, "schematic_embed" | "board" | "album") {
        let Ok(mut doc) = serde_json::from_str::<Value>(&current) else { return Ok(false) };
        if swap(&mut doc, from, to) == 0 {
            // already there (another visit of the same row, or an undo that was cut off)
            return Ok(swap(&mut doc, to, to) > 0);
        }
        nd_render::py_dumps(&doc)
    } else if current == from {
        to.to_string()
    } else {
        return Ok(current == to);
    };
    if kind == "entity" {
        crate::entity_history::record_change(db, id, &[("image_url", rusqlite::types::Value::Text(new.clone()))], Some(note));
    }
    if matches!(kind, "album" | "title") {
        db.execute(&format!("UPDATE OR IGNORE {table} SET {column} = ?1 WHERE id = ?2"), rusqlite::params![new, id])?;
    } else {
        db.execute(&format!("UPDATE {table} SET {column} = ?1, updated_at = ?2 WHERE id = ?3"), rusqlite::params![new, stamp, id])?;
    }
    Ok(true)
}

/// Whether a later conversion started from what this one made: that one is undone first.
fn covered(cfg: &Config, journal: &Journal) -> bool {
    let made: BTreeSet<&str> = journal.files.iter().map(|f| f.converted.as_str()).collect();
    std::fs::read_dir(uploads(cfg).join(FOLDER))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Journal::load(cfg, &e.file_name().to_string_lossy()))
        .any(|j| j.batch != journal.batch && j.order() >= journal.order() && j.files.iter().any(|f| made.contains(f.original.as_str())))
}

/// Puts a copy of `from` at `to`, whole or not at all.
fn bring_back(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::hard_link(from, to).is_ok() {
        return Ok(());
    }
    let part = to.with_file_name(format!(".{}.back", to.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
    std::fs::copy(from, &part)?;
    std::fs::File::open(&part)?.sync_all()?;
    std::fs::rename(&part, to)
}

/// A map picture other than these two that the map would show (or hide them with).
fn other_map_picture(cfg: &Config, f: &Picture) -> bool {
    let (original, converted) = (uploads(cfg).join(&f.original), uploads(cfg).join(&f.converted));
    ["webp", "jpg", "jpeg", "png", "gif", "avif"].iter().map(|e| original.with_extension(e)).any(|p| p != original && p != converted && p.is_file())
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
        let in_place = |p: &Path| sha256(p).is_ok_and(|h| h == f.sha256);
        // somebody's newer picture: nothing of this entry is touched
        let taken = changed(cfg, journal, f) || (journal.is_map(f) && ((!uploads(cfg).join(&f.converted).is_file() && !in_place(&live)) || other_map_picture(cfg, f)));
        if !taken && !live.exists() && held.is_file() {
            // the batch keeps its copy until the references are back
            bring_back(&held, &live).map_err(|e| format!("{}: {e}", f.original))?;
        }
        if !taken && in_place(&live) {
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
            if !repoint(db, &r.kind, r.id, &r.new, &r.old, &stamp, "Image conversion undone")? {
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
        drop_converted(cfg, db, f, journal.is_map(f));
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

/// Whether the picture that took this original's place is there to be seen.
fn replacement_holds(cfg: &Config, db: &Connection, f: &Picture, is_map: bool) -> bool {
    let path = uploads(cfg).join(&f.converted);
    if !path.is_file() {
        // gone: fine when nothing asks for it any more
        let name = file_name(&f.converted).unwrap_or_default();
        return if is_map { other_map_picture(cfg, f) } else { still_named(cfg, db, std::slice::from_ref(&name)).is_empty() };
    }
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("avif")) {
        // there is no AVIF decoder here: it must be, byte for byte, what was written and synced
        return !f.converted_sha256.is_empty() && sha256(&path).is_ok_and(|h| h == f.converted_sha256);
    }
    crate::imaging::readable(&path).is_some()
}

/// Deletes the originals of one conversion: not those that something names again (they go back to their place), nor those whose replacement is not sound.
fn remove(cfg: &Config, db: &Connection, journal: &mut Journal) -> std::io::Result<Value> {
    let dir = folder(cfg, &journal.batch);
    let names: Vec<String> = journal.files.iter().filter_map(|f| file_name(&f.original)).collect();
    let named = still_named(cfg, db, &names);
    let (mut removed, mut bytes) = (0u64, 0u64);
    let (mut kept, mut failed) = (vec![], vec![]);
    let mut replaced = replaced_at(&uploads(cfg));
    for f in journal.files.clone() {
        let Some(rel) = plain(&f.original) else { continue };
        let (held, live) = (dir.join(rel), uploads(cfg).join(rel));
        let Ok(meta) = std::fs::metadata(&held) else {
            journal.forget(&f.original);
            continue;
        };
        if file_name(&f.original).is_some_and(|n| named.contains(&n)) {
            kept.push(f.original.clone());
            if !live.exists() && !journal.is_map(&f) && std::fs::rename(&held, &live).is_ok() {
                journal.forget(&f.original);
            }
        } else if !replacement_holds(cfg, db, &f, journal.is_map(&f)) {
            kept.push(f.original.clone());
        } else {
            // noted before it goes
            replaced.insert(format!("/uploads/{}", f.original), format!("/uploads/{}", f.converted));
            write_whole(&uploads(cfg).join(FOLDER).join(REPLACED), &serde_json::to_vec(&replaced)?)?;
            match std::fs::remove_file(&held) {
                Ok(()) => {
                    removed += 1;
                    bytes += meta.len();
                    journal.forget(&f.original);
                }
                Err(_) => failed.push(f.original.clone()),
            }
        }
    }
    if journal.held(cfg).0 == 0 {
        std::fs::remove_dir_all(&dir)?;
    } else {
        journal.save(cfg)?;
    }
    Ok(json!({"ok": true, "removed": removed, "bytes": bytes, "kept": kept, "failed": failed}))
}

fn replaced_at(uploads: &Path) -> BTreeMap<String, String> {
    std::fs::read(uploads.join(FOLDER).join(REPLACED)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// After an entry was put back to an earlier revision: the picture it names may have been converted since. An original that is still held returns to its place;
/// one that was removed is replaced by its new address. Run it in the same transaction.
pub fn revive_entity(db: &Connection, entity_id: i64) {
    let Some(data) = db.path().and_then(|p| Path::new(p).parent().map(Path::to_path_buf)) else { return };
    let uploads = data.join("uploads");
    let Ok(url) = db.query_row("SELECT image_url FROM entities WHERE id = ?1", [entity_id], |r| r.get::<_, String>(0)) else { return };
    let Some(rel) = url.strip_prefix("/uploads/").and_then(plain) else { return };
    if uploads.join(rel).exists() {
        return;
    }
    for e in std::fs::read_dir(uploads.join(FOLDER)).into_iter().flatten().flatten() {
        let Some(j) = Journal::read(&uploads, &e.file_name().to_string_lossy()) else { continue };
        let held = e.path().join(rel);
        if j.files.iter().any(|f| Path::new(&f.original) == rel) && held.is_file() && bring_back(&held, &uploads.join(rel)).is_ok() {
            return;
        }
    }
    let replaced = replaced_at(&uploads);
    let mut at = url.clone();
    for _ in 0..16 {
        let Some(next) = replaced.get(&at) else { return };
        at = next.clone();
        if at.strip_prefix("/uploads/").and_then(plain).is_some_and(|r| uploads.join(r).is_file()) {
            let _ = db.execute("UPDATE entities SET image_url = ?1 WHERE id = ?2", rusqlite::params![at, entity_id]);
            return;
        }
    }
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
            if covered(&cfg, &journal) {
                return refuse(StatusCode::CONFLICT, "A later conversion changed these pictures again: undo that one first");
            }
            return match undo(&cfg, &db, &mut journal) {
                Ok(v) => reply(StatusCode::OK, &v),
                Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &e),
            };
        }
        match remove(&cfg, &db, &mut journal) {
            Ok(v) => reply(StatusCode::OK, &v),
            Err(e) => refuse(StatusCode::INTERNAL_SERVER_ERROR, &format!("The originals could not be removed: {e}")),
        }
    })
    .await
    .unwrap_or_else(|e| refuse(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))
}
