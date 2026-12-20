//! Large exports as a detached job (docs/IMPORT_PLAN.md EX-08). A big export (more than `JOB_ENTITIES` entities or `JOB_BYTES` estimated) is not streamed while
//! the request waits: a thread writes `export_tmp/<id>.<ext>` next to the database, the Export card polls the row, and the finished file can be downloaded
//! as often as needed for `KEEP_SECONDS` (24 h, owner decision OD-06), then it is deleted by the purge (at start-up and on every export request).
//!
//! The thread refuses to start when the disk would not hold the export (estimate x 1.2 + the reserve of `ND_MIN_FREE_MB`) and checks again every
//! `RECHECK_BYTES` it writes. The GM can cancel (the partial file is deleted). A restart marks a `running` export `error` ("interrupted by a restart") and
//! deletes its partial file. Progress is in `counts_json`: `done` and `total` bytes.
use super::plan::{Layout, Plan, Selection};
use crate::config::Config;
use crate::writes;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// A selection of more entities than this runs as a job.
pub const JOB_ENTITIES: usize = 2_000;
/// An estimate above this (200 MB) runs as a job.
pub const JOB_BYTES: u64 = 200 * 1024 * 1024;
/// A finished job's file is kept this long (24 h).
pub const KEEP_SECONDS: i64 = 24 * 3600;
/// The disk is looked at again after this many bytes (64 MiB).
pub const RECHECK_BYTES: u64 = 64 * 1024 * 1024;
/// The disk must hold the estimate times this (and the reserve).
pub const SPACE_FACTOR: f64 = 1.2;
/// A book is built in memory: even as a job it has a ceiling.
pub const BOOK_JOB_MAX_TEXT_BYTES: usize = 100 * 1024 * 1024;

fn flags() -> &'static Mutex<HashMap<i64, Arc<AtomicBool>>> {
    static F: OnceLock<Mutex<HashMap<i64, Arc<AtomicBool>>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Does this export run as a job? `background` is the GM's own choice ("make it in the background").
pub fn needs_job(plan: &Plan, background: bool) -> bool {
    background || plan.ents.len() > JOB_ENTITIES || plan.estimate_bytes() > JOB_BYTES
}

/// The folder of the job files, next to the database.
pub fn dir_of(cfg: &Config) -> PathBuf {
    cfg.db_path.parent().map(|p| p.join("export_tmp")).unwrap_or_else(|| PathBuf::from("export_tmp"))
}

/// Does `need` bytes fit on the disk of `dir`, with the reserve left over? Unknown free space counts as fitting.
pub fn disk_fits(free: Option<u64>, need: u64, reserve: u64) -> bool {
    match free {
        Some(f) => f >= (need as f64 * SPACE_FACTOR) as u64 + reserve,
        None => true,
    }
}

/// A file writer that stops when the GM cancelled or the disk is running out, and reports its progress.
struct JobWriter {
    file: std::fs::File,
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicU64>,
    since_check: u64,
}

impl Write for JobWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("cancelled"));
        }
        self.since_check += data.len() as u64;
        if self.since_check >= RECHECK_BYTES {
            self.since_check = 0;
            if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&self.dir)) {
                if free < crate::disk::reserve_bytes() {
                    return Err(std::io::Error::other("the disk is almost full, so the export was stopped"));
                }
            }
        }
        let k = self.file.write(data)?;
        self.done.fetch_add(k as u64, Ordering::Relaxed);
        Ok(k)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Start the job of the row `id` (status `running`). Err is a plain message (the row is then deleted by the caller).
pub fn spawn(cfg: &Config, id: i64, plan: Plan, layout: Layout, selection: Selection) -> Result<(), String> {
    let dir = dir_of(cfg);
    std::fs::create_dir_all(&dir).map_err(|_| "Could not make the export folder".to_string())?;
    let estimate = plan.estimate_bytes();
    if !disk_fits(crate::disk::free_bytes(crate::disk::existing_dir(&dir)), estimate, crate::disk::reserve_bytes()) {
        return Err(format!("There is not enough free disk space for this export (about {} MB are needed). Choose fewer entities or free some space.", crate::disk::mb((estimate as f64 * SPACE_FACTOR) as u64)));
    }
    let path = dir.join(format!("{id}.{}", layout.extension()));
    let file = std::fs::File::create(&path).map_err(|_| "Could not start the export file".to_string())?;
    let cancel = Arc::new(AtomicBool::new(false));
    flags().lock().map_err(|_| "busy".to_string())?.insert(id, cancel.clone());
    let done = Arc::new(AtomicU64::new(0));
    let cfg2 = cfg.clone();
    let started = now();
    std::thread::spawn(move || {
        let total = estimate.max(1);
        // progress: written bytes against the estimate, written to the row now and then
        let watcher_stop = Arc::new(AtomicBool::new(false));
        let w_done = done.clone();
        let w_stop = watcher_stop.clone();
        let w_cfg = cfg2.clone();
        let watcher = std::thread::spawn(move || {
            while !w_stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if let Some(db) = writes::open(&w_cfg) {
                    let _ = db.execute("UPDATE archive_exports SET counts_json=json_set(CASE WHEN json_valid(counts_json) THEN counts_json ELSE '{}' END, '$.done', ?1, '$.total', ?2) WHERE id=?3 AND status='running'", params![w_done.load(Ordering::Relaxed).min(total) as i64, total as i64, id]);
                }
            }
        });
        let w = JobWriter { file, dir: dir.clone(), cancel: cancel.clone(), done: done.clone(), since_check: 0 };
        let res = super::write_export(w, &plan, layout, &selection, started).and_then(|mut w| w.flush());
        watcher_stop.store(true, Ordering::Relaxed);
        let _ = watcher.join();
        if let Ok(mut f) = flags().lock() {
            f.remove(&id);
        }
        let cancelled = cancel.load(Ordering::Relaxed);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if let Some(db) = writes::open(&cfg2) {
            let t = now();
            match &res {
                Ok(()) if !cancelled => {
                    let _ = db.execute(
                        "UPDATE archive_exports SET status='done', size=?1, finished_at=?2, expires_at=?3, counts_json=json_set(CASE WHEN json_valid(counts_json) THEN counts_json ELSE '{}' END, '$.done', ?1, '$.total', ?1) WHERE id=?4 AND status='running'",
                        params![size as i64, t, t + KEEP_SECONDS, id],
                    );
                }
                _ => {
                    let _ = std::fs::remove_file(&path);
                    if cancelled {
                        let _ = db.execute("UPDATE archive_exports SET status='cancelled', error='cancelled', tmp_path='', finished_at=?1 WHERE id=?2", params![t, id]);
                    } else {
                        let msg = res.as_ref().err().map(|e| e.to_string()).unwrap_or_default();
                        let _ = db.execute("UPDATE archive_exports SET status='error', error=?1, tmp_path='', finished_at=?2 WHERE id=?3", params![msg, t, id]);
                    }
                }
            }
        }
    });
    Ok(())
}

/// The row's job file path, kept in `tmp_path`.
pub fn path_for(cfg: &Config, id: i64, layout: Layout) -> PathBuf {
    dir_of(cfg).join(format!("{id}.{}", layout.extension()))
}

/// Ask a running job to stop. Returns whether the row was a running job of this process (a `running` row of an earlier process is cleaned up here too).
pub fn cancel(cfg: &Config, db: &Connection, wid: i64, id: i64) -> Result<(), String> {
    let row: Option<(String, String)> = db.query_row("SELECT status, layout FROM archive_exports WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get(0)?, r.get(1)?))).ok();
    let Some((status, layout)) = row else { return Err("No such export in this world".into()) };
    if status != "running" {
        return Err("This export is not running".into());
    }
    let flag = flags().lock().ok().and_then(|f| f.get(&id).cloned());
    match flag {
        Some(f) => f.store(true, Ordering::Relaxed),
        None => {
            // no thread of this process owns it: clean up the row and the file here
            if let Some(l) = Layout::parse(&layout) {
                let _ = std::fs::remove_file(path_for(cfg, id, l));
            }
            let _ = db.execute("UPDATE archive_exports SET status='cancelled', error='cancelled', tmp_path='', finished_at=?1 WHERE id=?2", params![now(), id]);
        }
    }
    Ok(())
}

/// Delete the files of finished exports past their time, mark the rows `expired`, and remove any file in the folder that no live row owns.
pub fn purge(cfg: &Config, db: &Connection) {
    let t = now();
    let rows: Vec<(i64, String)> = db
        .prepare("SELECT id, layout FROM archive_exports WHERE status='done' AND expires_at < ?1")
        .and_then(|mut s| s.query_map(params![t], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (id, layout) in rows {
        if let Some(l) = Layout::parse(&layout) {
            let _ = std::fs::remove_file(path_for(cfg, id, l));
        }
        let _ = db.execute("UPDATE archive_exports SET status='expired', tmp_path='' WHERE id=?1", params![id]);
    }
    orphans(cfg, db);
}

fn orphans(cfg: &Config, db: &Connection) {
    let Ok(rd) = std::fs::read_dir(dir_of(cfg)) else { return };
    let live: std::collections::HashSet<i64> = db
        .prepare("SELECT id FROM archive_exports WHERE status IN ('running','done')")
        .and_then(|mut s| s.query_map([], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let id: Option<i64> = name.split('.').next().and_then(|s| s.parse().ok());
        if id.map(|i| !live.contains(&i)).unwrap_or(true) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The start-up sweep: a `running` export belongs to a process that is gone. Its partial file goes, the row says why. Then the purge.
pub fn sweep(cfg: &Config, db: &Connection) {
    let rows: Vec<(i64, String)> = db
        .prepare("SELECT id, layout FROM archive_exports WHERE status='running'")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (id, layout) in rows {
        if let Some(l) = Layout::parse(&layout) {
            let _ = std::fs::remove_file(path_for(cfg, id, l));
        }
        let _ = db.execute("UPDATE archive_exports SET status='error', error='interrupted by a restart', tmp_path='', finished_at=?1 WHERE id=?2", params![now(), id]);
    }
    purge(cfg, db);
}

/// The GM's recent exports for the Export card: status, size, progress and, while the file is there, the download link.
pub fn recent(db: &Connection, wid: i64, user_id: i64) -> Value {
    let t = now();
    let list: Vec<Value> = db
        .prepare("SELECT id, status, audience, layout, file_name, size, error, counts_json, created_at, expires_at FROM archive_exports WHERE world_id=?1 AND created_by=?2 AND status IN ('running','done','error','cancelled','expired') ORDER BY id DESC LIMIT 20")
        .and_then(|mut s| {
            s.query_map(params![wid, user_id], |r| {
                let (id, status): (i64, String) = (r.get(0)?, r.get(1)?);
                let expires: i64 = r.get(9)?;
                let counts: Value = serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(json!({}));
                let ready = status == "done" && expires >= t;
                Ok(json!({
                    "id": id, "status": if status == "done" && !ready { "expired".to_string() } else { status }, "audience": r.get::<_, String>(2)?, "layout": r.get::<_, String>(3)?,
                    "file_name": r.get::<_, String>(4)?, "size": r.get::<_, i64>(5)?, "error": r.get::<_, String>(6)?,
                    "done": counts["done"], "total": counts["total"], "created_at": r.get::<_, i64>(8)?, "expires_at": expires,
                    "download_url": if ready { json!(format!("/api/archive-export/{id}/download")) } else { Value::Null },
                }))
            })
            .map(|it| it.flatten().collect())
        })
        .unwrap_or_default();
    json!({"ok": true, "exports": list})
}

/// Is the file there for a download? Used by the download route for a finished job.
pub fn finished_file(cfg: &Config, id: i64, layout: Layout) -> Option<PathBuf> {
    let p = path_for(cfg, id, layout);
    Path::new(&p).is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_guard_wants_the_estimate_plus_a_fifth_plus_the_reserve() {
        let (mb, reserve) = (1024 * 1024u64, 512 * 1024 * 1024u64);
        assert!(disk_fits(Some(100 * mb + reserve + 21 * mb), 100 * mb, reserve) == true, "the margin is there");
        assert!(!disk_fits(Some(110 * mb + reserve), 100 * mb, reserve), "less than 120 MB + the reserve");
        assert!(disk_fits(None, u64::MAX / 4, reserve), "unknown free space is not a reason to refuse");
    }
}
