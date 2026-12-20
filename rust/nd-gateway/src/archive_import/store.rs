//! The tables of the archive import and its private temp area (docs/IMPORT_PLAN.md 2.2 and 2.4).
//!
//! Everything an upload brings lives in `<data dir>/import_tmp/<batch id>/` (mode 0700): `archive.bin` and the members written as `m<idx>.bin`.
//! The folder is deleted when the batch is discarded or cancelled, when its text has been taken over by the import job, 24 hours after the batch was last
//! touched (OD-06), and at start-up for every folder whose batch is gone or finished (the crash sweep).

use crate::config::Config;
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Statuses in which a batch still holds its private folder and blocks the next upload.
pub const ACTIVE: &str = "'uploading','listed','extracting','review','interrupted','error'";

pub fn ensure_tables(db: &Connection) -> bool {
    let ok = db
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS archive_imports (
                id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, created_by INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'uploading',
                phase TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
                name TEXT NOT NULL DEFAULT '', format TEXT NOT NULL DEFAULT '', size INTEGER NOT NULL DEFAULT 0, sha256 TEXT NOT NULL DEFAULT '',
                name_encoding TEXT NOT NULL DEFAULT '', manifest_json TEXT NOT NULL DEFAULT '{}', counts_json TEXT NOT NULL DEFAULT '{}',
                options_json TEXT NOT NULL DEFAULT '{}', doc_job_id INTEGER NOT NULL DEFAULT 0, report_json TEXT NOT NULL DEFAULT '{}',
                created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
             CREATE INDEX IF NOT EXISTS ix_archive_imports_world ON archive_imports(world_id, created_by, status);
             CREATE TABLE IF NOT EXISTS archive_import_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT, batch_id INTEGER NOT NULL, idx INTEGER NOT NULL, parent_idx INTEGER NOT NULL DEFAULT -1,
                path TEXT NOT NULL DEFAULT '', raw_name_b64 TEXT NOT NULL DEFAULT '', folder TEXT NOT NULL DEFAULT '',
                size INTEGER NOT NULL DEFAULT 0, packed INTEGER NOT NULL DEFAULT 0,
                class TEXT NOT NULL DEFAULT '',
                format TEXT NOT NULL DEFAULT '', reason TEXT NOT NULL DEFAULT '', warnings_json TEXT NOT NULL DEFAULT '[]',
                choice TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'listed', note TEXT NOT NULL DEFAULT '', sha256 TEXT NOT NULL DEFAULT '', tmp_name TEXT NOT NULL DEFAULT '',
                doc_file_id INTEGER NOT NULL DEFAULT 0, result_json TEXT NOT NULL DEFAULT '{}',
                UNIQUE(batch_id, idx));",
        )
        .is_ok();
    ok && add_column(db, "doc_import_jobs", "batch_id", "INTEGER NOT NULL DEFAULT 0") && super::sources::ensure_table(db) && super::profile::ensure_table(db)
}

/// `ALTER TABLE ... ADD COLUMN` once (checked with PRAGMA table_info); false when the table is missing or the alter fails.
pub fn add_column(db: &Connection, table: &str, column: &str, decl: &str) -> bool {
    let has = db
        .prepare(&format!("PRAGMA table_info({table})"))
        .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(1)).map(|it| it.flatten().collect::<Vec<_>>()))
        .unwrap_or_default();
    if has.is_empty() {
        return false;
    }
    has.iter().any(|c| c == column) || db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}")).is_ok()
}

/// The data folder: where the database lives.
pub fn data_dir(cfg: &Config) -> PathBuf {
    cfg.db_path.parent().map(|p| p.to_path_buf()).filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| ".".into())
}

pub fn tmp_root(cfg: &Config) -> PathBuf {
    data_dir(cfg).join("import_tmp")
}

pub fn tmp_dir(cfg: &Config, batch_id: i64) -> PathBuf {
    tmp_root(cfg).join(batch_id.to_string())
}

/// Create a folder readable by the server only (0700).
pub fn make_private_dir(p: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

/// Delete a batch's private folder.
pub fn remove_tmp(cfg: &Config, batch_id: i64) {
    let _ = std::fs::remove_dir_all(tmp_dir(cfg, batch_id));
}

/// Delete everything of a batch: its folder, the text staged for the import job, the items and the batch row.
pub fn purge_batch(cfg: &Config, db: &Connection, batch_id: i64) {
    remove_tmp(cfg, batch_id);
    let _ = db.execute("DELETE FROM doc_import_files WHERE job_id=0 AND id IN (SELECT doc_file_id FROM archive_import_items WHERE batch_id=?1 AND doc_file_id>0)", params![batch_id]);
    let _ = db.execute("DELETE FROM archive_import_items WHERE batch_id=?1", params![batch_id]);
    let _ = db.execute("DELETE FROM archive_imports WHERE id=?1", params![batch_id]);
}

/// A batch in review follows its document-import job: applied, undone or discarded there means finished here, and its private folder is deleted.
pub fn reconcile(cfg: &Config, db: &Connection) {
    let rows: Vec<(i64, String)> = db
        .prepare("SELECT b.id, j.status FROM archive_imports b JOIN doc_import_jobs j ON j.id=b.doc_job_id WHERE b.status='review' AND j.status IN ('applied','undone','discarded')")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (id, st) in rows {
        let _ = db.execute("UPDATE archive_imports SET status=?1, phase='', updated_at=?2 WHERE id=?3", params![st, now(), id]);
        remove_tmp(cfg, id);
    }
    // the job was purged (a week old) before anybody finished with it
    let gone: Vec<i64> = db
        .prepare("SELECT id FROM archive_imports WHERE status='review' AND doc_job_id>0 AND doc_job_id NOT IN (SELECT id FROM doc_import_jobs)")
        .and_then(|mut s| s.query_map([], |r| r.get(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for id in gone {
        let _ = db.execute("UPDATE archive_imports SET status='discarded', phase='', updated_at=?1 WHERE id=?2", params![now(), id]);
        remove_tmp(cfg, id);
    }
}

/// At start-up and now and then: mark what was running as interrupted, drop what expired, and delete private folders nobody needs.
/// Returns the number of folders removed.
pub fn sweep(cfg: &Config, db: &Connection) -> usize {
    sweep_at(&tmp_root(cfg), cfg, db, now(), super::safety::Limits::default().keep_secs)
}

pub fn sweep_at(root: &Path, cfg: &Config, db: &Connection, now: i64, keep: i64) -> usize {
    if !ensure_tables(db) {
        return 0;
    }
    reconcile(cfg, db);
    let _ = db.execute("UPDATE archive_imports SET status='interrupted', note='The server restarted while the files were being unpacked. Continue to pick up where it stopped.', updated_at=?1 WHERE status='extracting'", params![now]);
    let cutoff = now - keep;
    // batches nobody finished are dropped after the retention; batches in review / applied only lose their folder
    let stale: Vec<(i64, String)> = db
        .prepare("SELECT id, status FROM archive_imports WHERE updated_at < ?1")
        .and_then(|mut s| s.query_map(params![cutoff], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (id, status) in stale {
        match status.as_str() {
            "review" | "applied" | "undone" => remove_tmp(cfg, id),
            _ => purge_batch(cfg, db, id),
        }
    }
    let mut removed = 0;
    let Ok(rd) = std::fs::read_dir(root) else { return 0 };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let path = e.path();
        if name == "_chunks" {
            // half-sent chunked uploads
            if let Ok(inner) = std::fs::read_dir(&path) {
                for c in inner.flatten() {
                    let old = c.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).is_some_and(|t| t < cutoff);
                    if old && std::fs::remove_dir_all(c.path()).is_ok() {
                        removed += 1;
                    }
                }
            }
            continue;
        }
        let live = name.parse::<i64>().ok().is_some_and(|id| {
            db.query_row(&format!("SELECT 1 FROM archive_imports WHERE id=?1 AND status IN ({ACTIVE}) AND updated_at >= ?2"), params![id, cutoff], |_| Ok(())).is_ok()
        });
        if !live && std::fs::remove_dir_all(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Config, Connection) {
        let d = tempfile::tempdir().unwrap();
        let cfg = Config {
            listen: String::new(),
            static_dir: ".".into(),
            templates_dir: ".".into(),
            accel_root: d.path().into(),
            db_path: d.path().join("t.db"),
            accel_token: String::new(),
            trust_proxy: false,
            rust_routes: vec![],
            secret_key: None,
        };
        let db = Connection::open(&cfg.db_path).unwrap();
        db.execute_batch("CREATE TABLE doc_import_jobs (id INTEGER PRIMARY KEY); CREATE TABLE doc_import_files (id INTEGER PRIMARY KEY, job_id INTEGER);").unwrap();
        assert!(ensure_tables(&db));
        (d, cfg, db)
    }

    fn batch(db: &Connection, status: &str, updated: i64) -> i64 {
        db.execute("INSERT INTO archive_imports (world_id, status, updated_at, created_at) VALUES (1, ?1, ?2, ?2)", params![status, updated]).unwrap();
        db.last_insert_rowid()
    }

    #[test]
    fn the_sweep_removes_orphans_and_old_batches() {
        let (d, cfg, db) = fixture();
        let root = tmp_root(&cfg);
        let t = 1_000_000;
        let live = batch(&db, "listed", t - 60);
        let old = batch(&db, "listed", t - 25 * 3600);
        let done = batch(&db, "applied", t - 60);
        let running = batch(&db, "extracting", t - 30);
        for id in [live, old, done, running, 9999] {
            make_private_dir(&root.join(id.to_string())).unwrap();
            std::fs::write(root.join(id.to_string()).join("archive.bin"), b"x").unwrap();
        }
        let n = sweep_at(&root, &cfg, &db, t, 24 * 3600);
        assert!(n >= 2, "the orphan and the finished batch folders go (got {n})");
        assert!(root.join(live.to_string()).exists(), "a live batch keeps its folder");
        assert!(root.join(running.to_string()).exists(), "an interrupted batch keeps its folder so Continue works");
        assert!(!root.join(old.to_string()).exists(), "an expired batch loses its folder");
        assert!(!root.join(done.to_string()).exists(), "an applied batch has no use for the folder");
        assert!(!root.join("9999").exists(), "a folder without a batch is an orphan");
        let rows: i64 = db.query_row("SELECT COUNT(*) FROM archive_imports WHERE id=?1", params![old], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "the expired batch row is gone");
        let st: String = db.query_row("SELECT status FROM archive_imports WHERE id=?1", params![running], |r| r.get(0)).unwrap();
        assert_eq!(st, "interrupted");
        let kept: i64 = db.query_row("SELECT COUNT(*) FROM archive_imports WHERE id=?1", params![done], |r| r.get(0)).unwrap();
        assert_eq!(kept, 1, "an applied batch stays in the history");
        drop(d);
    }

    #[test]
    fn private_dirs_are_0700_and_add_column_is_idempotent() {
        use std::os::unix::fs::PermissionsExt;
        let (d, _cfg, db) = fixture();
        let p = d.path().join("a/b");
        make_private_dir(&p).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(ensure_tables(&db) && ensure_tables(&db));
        assert!(!add_column(&db, "no_such_table", "x", "INTEGER"));
    }
}
