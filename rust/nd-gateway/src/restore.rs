//! Full Backup restore (app/main.py `admin_backup_restore_stage` / `_cancel`, app/database.py `_apply_staged_restore`): an uploaded backup zip is
//! checked and extracted to <data>/restore_staging, and the NEXT start swaps it in. In an image with no Python the gateway does that swap itself.

use std::io::Read;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Response, StatusCode};

use crate::config::Config;
use crate::edits::{redirect, Ctx};

const MAX_ENTRIES: usize = 20000;
const MAX_UNCOMPRESSED: u64 = 8 * 1024 * 1024 * 1024;

fn staging_dir(cfg: &Config) -> Option<PathBuf> {
    Some(cfg.db_path.parent()?.join("restore_staging"))
}

fn bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

#[derive(Debug)]
enum CheckError {
    Message(String),
    Decline,
}

struct BackupCheck {
    names: Vec<String>,
    uncompressed_bytes: u64,
    world_count: i64,
}

/// What every restore asks of the database it is about to stage, wherever it came from; the number of worlds in it.
pub(crate) fn check_database(path: &Path) -> Result<i64, String> {
    let verdict = (|| -> Result<(i64, bool), rusqlite::Error> {
        let t = rusqlite::Connection::open(path)?;
        let worlds = t.query_row("SELECT COUNT(*) FROM worlds", [], |r| r.get::<_, i64>(0))?;
        let mut st = t.prepare("PRAGMA table_info(entities)")?;
        let cols: Vec<String> = st.query_map([], |r| r.get::<_, String>(1))?.collect::<Result<_, _>>()?;
        Ok((worlds, cols.iter().any(|n| n == "aliases")))
    })();
    match verdict {
        Err(_) => Err("world.db inside the zip isn't a valid nd-world database".into()),
        Ok((_, false)) => Err("That backup predates the current schema (no entities.aliases) \u{2014} restore it into an older nd-world release first.".into()),
        Ok((worlds, true)) => Ok(worlds),
    }
}

/// The path an entry lands on inside the staging folder, as Python's `(STAGING / name).resolve()` + `is_relative_to` leave it
/// (None: skipped because it would escape the folder, or because it names the folder itself)
fn staged_rel(name: &str) -> Option<PathBuf> {
    if name.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = vec![];
    for seg in name.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    (!parts.is_empty()).then(|| parts.iter().collect())
}

/// `POST /admin/backup/restore`: GM only; the active world's name typed to confirm, a Full Backup zip checked and staged
pub fn stage(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let staging = staging_dir(c.cfg)?;
    let up = c.upload.as_ref()?;
    let mut files = up.files.iter().filter(|p| p.name == "file");
    let part = files.next()?;
    if files.next().is_some() || up.form.has("file") || part.filename.is_empty() {
        return None;
    }
    let confirm = up.form.get("confirm_name")?.to_string();
    let expected = match &c.p.world {
        Some(w) => w.get("name").and_then(|v| v.as_str())?.to_string(),
        None => "RESTORE".to_string(),
    };
    if !expected.is_ascii() || !confirm.is_ascii() {
        return None;
    }
    if crate::edits::py_strip_pub(&confirm) != expected {
        return bad(&format!("Type \"{expected}\" exactly to confirm."));
    }
    let scratch = c.uploads_scratch()?;
    let tmp_db = scratch.with_extension("db");
    let result = stage_zip(c, part, &scratch, &tmp_db, &staging);
    let _ = std::fs::remove_file(&scratch);
    let _ = std::fs::remove_file(&tmp_db);
    for ext in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{ext}", tmp_db.display()));
    }
    result
}

fn inspect_backup(zf: &mut zip::ZipArchive<std::fs::File>, tmp_db: &Path) -> Result<BackupCheck, CheckError> {
    if zf.len() > MAX_ENTRIES {
        return Err(CheckError::Message(format!("Backup zip has too many entries (>{MAX_ENTRIES})")));
    }
    let mut names: Vec<String> = Vec::with_capacity(zf.len());
    let mut total: u64 = 0;
    for i in 0..zf.len() {
        let f = zf.by_index_raw(i).map_err(|_| CheckError::Decline)?;
        total = total.saturating_add(f.size());
        names.push(f.name().to_string());
    }
    if total > MAX_UNCOMPRESSED {
        return Err(CheckError::Message("Backup zip decompresses to more than 8 GiB \u{2014} not restorable in place".into()));
    }
    let mut seen = std::collections::HashSet::new();
    if !names.iter().all(|n| seen.insert(n.as_str())) || names.iter().any(|n| n.contains('\0')) {
        return Err(CheckError::Decline);
    }
    if !names.iter().any(|n| n == "world.db") || !names.iter().any(|n| n == "manifest.json") {
        return Err(CheckError::Message("Doesn't look like a Full Backup \u{2014} missing world.db/manifest.json".into()));
    }
    {
        let mut db_entry = zf.by_name("world.db").map_err(|_| CheckError::Decline)?;
        let mut out = std::fs::File::create(tmp_db).map_err(|_| CheckError::Decline)?;
        std::io::copy(&mut db_entry, &mut out).map_err(|_| CheckError::Decline)?;
    }
    let world_count = check_database(tmp_db).map_err(CheckError::Message)?;
    Ok(BackupCheck { names, uncompressed_bytes: total, world_count })
}

fn check_failure(error: CheckError) -> Option<Response<Body>> {
    match error {
        CheckError::Message(message) => bad(&message),
        CheckError::Decline => None,
    }
}

fn open_zip(scratch: &Path) -> Result<zip::ZipArchive<std::fs::File>, Option<String>> {
    let file = std::fs::File::open(scratch).map_err(|_| None)?;
    zip::ZipArchive::new(file).map_err(|_| {
        let bytes = std::fs::read(scratch).ok();
        let tail = bytes.as_deref().map(|v| &v[v.len().saturating_sub(65_557)..]).unwrap_or(&[]);
        if tail.windows(4).any(|w| w == b"PK\x05\x06") { None } else { Some("Not a valid zip file".into()) }
    })
}

fn stage_zip(c: &Ctx, part: &crate::uploads::FileRef, scratch: &Path, tmp_db: &Path, staging: &Path) -> Option<Response<Body>> {
    c.upload.as_ref()?.copy_part(part, scratch)?;
    let mut zf = match open_zip(scratch) {
        Ok(zip) => zip,
        Err(Some(message)) => return bad(&message),
        Err(None) => return None,
    };
    let checked = match inspect_backup(&mut zf, tmp_db) {
        Ok(value) => value,
        Err(error) => return check_failure(error),
    };
    let names = checked.names;
    // the staging itself: media first, world.db LAST (a staging folder without it is an incomplete stage the next start discards)
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging).ok()?;
    for name in &names {
        // made-files/ is a readable copy of ai_made_files, which world.db carries: not staged
        if name == "world.db" || name == "manifest.json" || name.ends_with('/') || name.starts_with("made-files/") {
            continue;
        }
        let Some(rel) = staged_rel(name) else { continue };
        let target = staging.join(rel);
        std::fs::create_dir_all(target.parent()?).ok()?;
        let mut data = Vec::new();
        zf.by_name(name).ok()?.read_to_end(&mut data).ok()?;
        std::fs::write(&target, data).ok()?;
    }
    let mut manifest = Vec::new();
    zf.by_name("manifest.json").ok()?.read_to_end(&mut manifest).ok()?;
    std::fs::write(staging.join("manifest.json"), manifest).ok()?;
    // last: a folder without it is never applied
    if std::fs::rename(tmp_db, staging.join("world.db")).is_err() {
        std::fs::copy(tmp_db, staging.join("world.db")).ok()?;
    }
    redirect("/export?restore_staged=1")
}

/// `POST /admin/backup/restore/preview`: validate an uploaded backup without staging it.
pub fn preview(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let up = c.upload.as_ref()?;
    let mut files = up.files.iter().filter(|p| p.name == "file");
    let part = files.next()?;
    if files.next().is_some() || up.form.has("file") || part.filename.is_empty() {
        return None;
    }
    let scratch = c.uploads_scratch()?;
    let tmp_db = scratch.with_extension("db");
    up.copy_part(part, &scratch)?;
    let archive_bytes = std::fs::metadata(&scratch).ok()?.len();
    let result = (|| -> Option<Response<Body>> {
        let mut zf = match open_zip(&scratch) {
            Ok(zip) => zip,
            Err(Some(message)) => return bad(&message),
            Err(None) => return bad("Not a valid zip file"),
        };
        let checked = match inspect_backup(&mut zf, &tmp_db) {
            Ok(value) => value,
            Err(CheckError::Message(message)) => return bad(&message),
            Err(CheckError::Decline) => return bad("Could not safely inspect this backup"),
        };
        let live_db_bytes = std::fs::metadata(&c.cfg.db_path).map(|m| m.len()).unwrap_or(0)
            .saturating_add(std::fs::metadata(format!("{}-wal", c.cfg.db_path.display())).map(|m| m.len()).unwrap_or(0));
        crate::edits::json_response(&serde_json::json!({
            "ok": true,
            "entry_count": checked.names.len(),
            "uncompressed_bytes": checked.uncompressed_bytes,
            "archive_bytes": archive_bytes,
            "world_count": checked.world_count,
            "estimated_additional_bytes": checked.uncompressed_bytes.saturating_add(live_db_bytes),
            "schema": "current"
        }))
    })();
    let _ = std::fs::remove_file(&scratch);
    let _ = std::fs::remove_file(&tmp_db);
    for ext in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{ext}", tmp_db.display()));
    }
    result
}

/// `POST /admin/backup/restore/cancel`: the staged restore dropped
pub fn cancel(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let staging = staging_dir(c.cfg)?;
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok()?;
    }
    redirect("/export")
}

/// In the staging folder once the database has been swapped in.
const DATABASE_APPLIED: &str = "database-applied";

/// In the staging folder when a start would not apply it: why.
pub(crate) const REFUSED: &str = "restore-refused.txt";

/// Whether the staged restore is whole: asked before anything of the server is touched.
fn verify_stage(staging: &Path) -> Result<(), String> {
    let manifest: serde_json::Value = std::fs::read(staging.join("manifest.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|v: &serde_json::Value| v.is_object())
        .ok_or("manifest.json is missing or cut short: the backup was not unpacked completely")?;
    // a cold-storage archive lists every file it holds
    if let Some(files) = manifest["files"].as_object() {
        if !files.contains_key("world.db") {
            return Err("manifest.json does not list world.db".into());
        }
        for (name, want) in files {
            if name != "world.db" && crate::auto_backup::content::below(name).is_none() {
                return Err(format!("manifest.json lists a path outside the backup: {name}"));
            }
            let path = staging.join(name);
            let size = std::fs::symlink_metadata(&path).ok().filter(|m| m.is_file()).map(|m| m.len());
            if size != want["size"].as_u64() || crate::originals::sha256(&path).ok().as_deref() != want["sha256"].as_str() {
                return Err(format!("{name} is missing or not whole"));
            }
        }
    }
    let db = staging.join("world.db");
    check_database(&db)?;
    let sound: String = rusqlite::Connection::open(&db).and_then(|c| c.query_row("PRAGMA quick_check", [], |r| r.get(0))).map_err(|e| format!("world.db cannot be read: {e}"))?;
    if sound != "ok" {
        return Err("world.db is damaged".into());
    }
    Ok(())
}

/// `_apply_staged_restore`, for a start with no Python (ND_PYTHON_FREE): a complete stage replaces world.db (the old one kept aside),
/// its uploads/ and maps/ merged over the live folders. One that is incomplete or damaged changes nothing and is kept; only an empty folder is removed.
pub fn apply_staged(cfg: &Config) {
    let Some(staging) = staging_dir(cfg) else { return };
    let staged_db = staging.join("world.db");
    // the database went in at an earlier start and some files did not: only they are left to do
    let database_done = staging.join(DATABASE_APPLIED).exists();
    if !staged_db.exists() && !database_done {
        // fails unless the folder is empty
        if staging.exists() && std::fs::remove_dir(&staging).is_err() {
            eprintln!("nd-gateway: {} holds no world.db: nothing is restored from it, and it is kept", staging.display());
        }
        return;
    }
    let _ = std::fs::remove_file(staging.join(REFUSED));
    if !database_done {
        if let Err(why) = verify_stage(&staging) {
            eprintln!("nd-gateway: the staged restore in {} was not applied, nothing was changed: {why}", staging.display());
            let _ = std::fs::write(staging.join(REFUSED), why);
            return;
        }
    }
    eprintln!("nd-gateway: applying a staged Full Backup restore from {}", staging.display());
    let db_path = &cfg.db_path;
    let Some(dir) = db_path.parent() else { return };
    if !database_done {
        if db_path.exists() {
            if let Ok(c) = rusqlite::Connection::open(db_path) {
                let _ = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            }
            let aside = dir.join(format!("{}.pre-restore-{}", db_path.file_name().and_then(|n| n.to_str()).unwrap_or("world.db"), stamp()));
            if std::fs::copy(db_path, &aside).is_err() {
                eprintln!("nd-gateway: the pre-restore copy failed; the staged restore is left unapplied");
                return;
            }
            for ext in ["-wal", "-shm"] {
                let side = PathBuf::from(format!("{}{ext}", db_path.display()));
                if side.metadata().map_or(false, |m| m.len() > 0) {
                    let _ = std::fs::copy(&side, format!("{}{ext}", aside.display()));
                }
            }
            eprintln!("nd-gateway: pre-restore database backed up to {}", aside.display());
        }
        if std::fs::rename(&staged_db, db_path).is_err() {
            eprintln!("nd-gateway: could not swap the staged database in; left unapplied");
            return;
        }
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{ext}", db_path.display()));
        }
        if let Err(error) = std::fs::write(staging.join(DATABASE_APPLIED), b"") {
            eprintln!("nd-gateway: could not note that the database was restored: {error}");
        }
        prune_pre_restore(dir, db_path.file_name().and_then(|n| n.to_str()).unwrap_or("world.db"), 3);
    }
    forget_stale_previews(&staging, &dir.join("uploads"));
    let mut restore_errors = Vec::new();
    for sub in ["uploads", "maps"] {
        if let Err(error) = merge_dir(&staging.join(sub), &dir.join(sub)) {
            restore_errors.push(format!("{sub}: {error}"));
        }
    }
    if let Err(error) = merge_dir(&staging.join("cartographer"), &cfg.accel_root.join("cartographer")) {
        restore_errors.push(format!("cartographer: {error}"));
    }
    if !restore_errors.is_empty() {
        eprintln!(
            "nd-gateway: Full Backup database applied, but file restore was incomplete (kept, and tried again at the next start): {}",
            restore_errors.join("; ")
        );
        return;
    }
    if let Err(error) = std::fs::remove_dir_all(&staging) {
        eprintln!("nd-gateway: Full Backup restore applied; could not remove restore staging: {error}");
        return;
    }
    eprintln!("nd-gateway: Full Backup restore applied.");
}

/// A backup that does without previews (they are made again): where it puts back a picture that differs from the one here, the preview of the one here would
/// show the wrong picture. It is removed, so that a new one is made. Previews the backup brings itself are left to the merge.
fn forget_stale_previews(staging: &Path, live: &Path) {
    let manifest: serde_json::Value = std::fs::read(staging.join("manifest.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if manifest["previews_left_out"].as_u64().unwrap_or(0) == 0 {
        return;
    }
    let staged = staging.join("uploads");
    // only what can be made again is ever removed: a file of somebody's own that is merely named like a preview is not in this set
    let remakeable = crate::auto_backup::content::previews(live, &crate::auto_backup::content::files(live, true));
    for (rel, size) in crate::auto_backup::content::files(&staged, false) {
        let stale: Vec<PathBuf> = crate::imaging::with_derived(&rel).into_iter().skip(1).filter(|p| *p != rel && remakeable.contains(p) && !staged.join(p).exists()).collect();
        if stale.is_empty() {
            continue;
        }
        let here = live.join(&rel);
        // nothing there: nothing to be stale
        let Ok(meta) = std::fs::metadata(&here) else { continue };
        if meta.len() == size && same_contents(&here, &staged.join(&rel)).unwrap_or(false) {
            continue;
        }
        for preview in stale {
            let _ = std::fs::remove_file(live.join(preview));
        }
    }
}

/// Compared piece by piece: at a start, whole videos are not read into memory.
fn same_contents(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Keep the newest `keep` `<db name>.pre-restore-<stamp>` safety copies (with their -wal/-shm files) and delete the rest.
fn prune_pre_restore(dir: &Path, db_name: &str, keep: usize) {
    let prefix = format!("{db_name}.pre-restore-");
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut names: Vec<String> = rd
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(&prefix) && !n.ends_with("-wal") && !n.ends_with("-shm"))
        .collect();
    names.sort();
    names.reverse();
    for name in names.iter().skip(keep) {
        for ext in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(dir.join(format!("{name}{ext}")));
        }
    }
}

fn merge_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    let rd = match std::fs::read_dir(from) {
        Ok(rd) => rd,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for e in rd {
        let e = e?;
        let (src, dst) = (e.path(), to.join(e.file_name()));
        // the entry's own kind: a link is not followed
        let kind = e.file_type()?;
        if kind.is_dir() {
            merge_dir(&src, &dst)?;
        } else if kind.is_file() {
            std::fs::create_dir_all(to)?;
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn backup_zip(dir: &Path, include_manifest: bool) -> PathBuf {
        let db_path = dir.join("source.db");
        let db = rusqlite::Connection::open(&db_path).unwrap();
        db.execute("CREATE TABLE worlds (id INTEGER PRIMARY KEY)", []).unwrap();
        db.execute("CREATE TABLE entities (id INTEGER PRIMARY KEY, aliases TEXT)", []).unwrap();
        db.execute("INSERT INTO worlds DEFAULT VALUES", []).unwrap();
        db.execute("INSERT INTO worlds DEFAULT VALUES", []).unwrap();
        drop(db);
        let zip_path = dir.join("backup.zip");
        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("world.db", options).unwrap();
        zip.write_all(&std::fs::read(&db_path).unwrap()).unwrap();
        if include_manifest {
            zip.start_file("manifest.json", options).unwrap();
            zip.write_all(br#"{"created_at":"2026-12-06"}"#).unwrap();
        }
        zip.start_file("uploads/example.txt", options).unwrap();
        zip.write_all(b"example").unwrap();
        zip.finish().unwrap();
        zip_path
    }

    #[test]
    fn preview_inspects_counts_schema_and_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let archive = backup_zip(dir.path(), true);
        let mut zip = open_zip(&archive).unwrap();
        let check = inspect_backup(&mut zip, &dir.path().join("checked.db")).unwrap();
        assert_eq!(check.names.len(), 3);
        assert_eq!(check.world_count, 2);
        assert!(check.uncompressed_bytes > std::fs::metadata(dir.path().join("source.db")).unwrap().len());
    }

    #[test]
    fn preview_rejects_a_zip_without_the_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let archive = backup_zip(dir.path(), false);
        let mut zip = open_zip(&archive).unwrap();
        let error = inspect_backup(&mut zip, &dir.path().join("checked.db")).err().unwrap();
        assert!(matches!(error, CheckError::Message(message) if message.contains("manifest.json")));
    }

    #[test]
    fn a_start_removes_only_previews_that_can_be_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let (staging, live) = (dir.path().join("staging"), dir.path().join("live"));
        std::fs::create_dir_all(staging.join("uploads")).unwrap();
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(staging.join("manifest.json"), r#"{"previews_left_out":1}"#).unwrap();
        for name in ["made", "own"] {
            image::DynamicImage::new_rgb8(900, 900).save(live.join(format!("{name}.png"))).unwrap();
            std::fs::write(staging.join(format!("uploads/{name}.png")), b"the picture of the backup").unwrap();
        }
        let webp = |name: &str, side: u32| std::fs::write(live.join(name), webp::Encoder::from_rgb(&vec![7; (side * side * 3) as usize], side, side).encode_lossless().to_vec()).unwrap();
        webp("made_thumb.webp", 440);
        webp("own_thumb.webp", 300);
        forget_stale_previews(&staging, &live);
        assert!(!live.join("made_thumb.webp").exists(), "it showed the picture that is replaced");
        assert!(live.join("own_thumb.webp").exists(), "somebody's own file");
    }

    #[test]
    fn staged_restore_merges_cartographer_projects() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("restore/cartographer/doc_test");
        let to = dir.path().join("live/cartographer/doc_test");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("manifest.json"), r#"{"id":"doc_test"}"#).unwrap();
        merge_dir(&dir.path().join("restore/cartographer"), &dir.path().join("live/cartographer")).unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("manifest.json")).unwrap(),
            r#"{"id":"doc_test"}"#,
        );
    }

    #[test]
    fn merge_dir_reports_copy_failure() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("restore");
        let to = dir.path().join("live");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("file.txt"), "backup").unwrap();
        std::fs::write(&to, "not a directory").unwrap();
        let error = merge_dir(&from, &to).unwrap_err();
        assert_ne!(error.kind(), std::io::ErrorKind::NotFound);
    }
}

fn stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (y, m, d) = crate::startup::civil_from_days(secs.div_euclid(86400));
    let s = secs.rem_euclid(86400);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", s / 3600, s % 3600 / 60, s % 60)
}
