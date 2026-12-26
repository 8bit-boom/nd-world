//! Automatic backups when something goes wrong: a restic that reports unreadable files or a failed check, a snapshot that holds a link, a restore whose
//! files cannot all be copied, a second restore staged meanwhile. restic is wrapped by a script here (and only here, hence the file of its own): it
//! misbehaves for a repository that has a `.unreadable` or `.damaged` file beside it.
mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use common::{send, start, TestApp};
use nd_gateway::auto_backup::{engine, job, restore, settings};
use serde_json::{json, Value};

const API: &str = "/api/backups/auto";

/// The real restic, or None when the programs are not installed. Puts the wrapper in its place, once.
fn wrapped() -> Option<&'static PathBuf> {
    static REAL: OnceLock<Option<PathBuf>> = OnceLock::new();
    REAL.get_or_init(|| {
        let there = engine::tool("restic").is_some() && engine::tool("rclone").is_some();
        assert!(there || std::env::var_os("ND_REQUIRE_BACKUP_TOOLS").is_none(), "restic and rclone are required here");
        if !there {
            return None;
        }
        let real = engine::tool("restic").unwrap();
        let script = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("restic-faults-{}", std::process::id()));
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nrepo=; prev=; cmd=\nfor a in \"$@\"; do [ \"$prev\" = -r ] && repo=$a; case $a in backup|check) cmd=$a;; esac; prev=$a; done\n\
                 [ \"$cmd\" = backup ] && echo \"$@\" >> \"$repo.args\"\n\
                 if [ \"$cmd\" = check ] && [ -e \"$repo.damaged\" ]; then echo 'pack is damaged' >&2; exit 1; fi\n\
                 '{}' \"$@\"; code=$?\n\
                 if [ \"$cmd\" = backup ] && [ -e \"$repo.unreadable\" ] && [ $code = 0 ]; then echo 'a file could not be read' >&2; exit 3; fi\n\
                 exit $code\n",
                real.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("ND_RESTIC", &script);
        Some(real)
    })
    .as_ref()
}

async fn ok(t: &TestApp, path: &str, body: Value) -> Value {
    let (s, _, text) = send(&t.app, "POST", path, &t.gm, Some(body), &[]).await;
    assert!(s.is_success(), "{path}: {s} {text}");
    serde_json::from_str(&text).unwrap()
}

async fn get(t: &TestApp, path: &str) -> Value {
    let (_, _, text) = send(&t.app, "GET", path, &t.gm, None, &[]).await;
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

async fn finished(t: &TestApp) -> Value {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let v = get(t, API).await;
        if v["job"].is_null() {
            return v["last_job"].clone();
        }
        assert!(Instant::now() < deadline, "{v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn run(t: &TestApp) -> Value {
    ok(t, &format!("{API}/run"), json!({})).await;
    finished(t).await
}

/// A server with a folder destination, and the passphrase.
async fn ready(name: &str, repo: &Path) -> (TestApp, String, String) {
    let t = start(name).await;
    let secret = ok(&t, &format!("{API}/passphrase"), json!({})).await["passphrase"].as_str().unwrap().to_string();
    ok(&t, &format!("{API}/passphrase/confirm"), json!({"saved": true})).await;
    let v = ok(&t, &format!("{API}/destinations"), json!({"kind": "local", "name": "disk", "path": repo.to_str().unwrap(), "encrypted": true, "enabled": true, "fields": {}})).await;
    ok(&t, &format!("{API}/settings"), json!({"keep": {"daily": 1, "weekly": 0, "monthly": 0}, "check_days": 1, "worlds": false})).await;
    (t, v["id"].as_str().unwrap().to_string(), secret)
}

async fn warned(t: &TestApp) -> bool {
    send(&t.app, "GET", "/export", &t.gm, None, &[]).await.2.contains("nd-backup-warning")
}

#[tokio::test]
async fn a_snapshot_with_unreadable_files_is_degraded_and_removes_nothing() {
    if wrapped().is_none() {
        return;
    }
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let (t, id, _) = ready("abf_unreadable.db", &repo).await;
    assert_eq!(run(&t).await["ok"], true);
    let good = get(&t, API).await["destinations"][0]["last"]["last_success"].as_i64().unwrap();
    std::fs::write(away.path().join("repo.unreadable"), b"").unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let done = run(&t).await;
    assert_eq!(done["result"]["destinations"][0]["degraded"], true, "{done}");
    let v = get(&t, API).await;
    assert_eq!(v["destinations"][0]["last"]["degraded"], true);
    assert_eq!(v["destinations"][0]["last"]["last_success"], good, "not counted as a success");
    assert!(warned(&t).await);
    let list = get(&t, &format!("{API}/destinations/{id}/snapshots")).await;
    assert_eq!(list["snapshots"].as_array().unwrap().len(), 2, "keep one a day, yet the complete one stays: {list}");
}

#[tokio::test]
async fn a_failed_integrity_check_stays_until_a_check_passes() {
    if wrapped().is_none() {
        return;
    }
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let (t, _, _) = ready("abf_damaged.db", &repo).await;
    std::fs::write(away.path().join("repo.damaged"), b"").unwrap();
    assert_eq!(run(&t).await["ok"], false);
    // the next run must not forget about it
    assert_eq!(run(&t).await["ok"], false);
    let last = get(&t, API).await["destinations"][0]["last"].clone();
    assert!(!last["check_error"].as_str().unwrap().is_empty(), "{last}");
    assert!(warned(&t).await);
    std::fs::remove_file(away.path().join("repo.damaged")).unwrap();
    assert_eq!(run(&t).await["ok"], true);
    assert_eq!(get(&t, API).await["destinations"][0]["last"]["check_error"], "");
    assert!(!warned(&t).await);
}

#[tokio::test]
async fn links_in_a_snapshot_are_not_restored() {
    let Some(real) = wrapped() else { return };
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let (t, id, secret) = ready("abf_links.db", &repo).await;
    assert_eq!(run(&t).await["ok"], true);
    // a snapshot someone else put there: a database, a manifest and uploads holding a link to a file of this server
    let made = tempfile::tempdir().unwrap();
    let (full, uploads) = (made.path().join("stage/full"), made.path().join("uploads"));
    std::fs::create_dir_all(&full).unwrap();
    std::fs::create_dir_all(&uploads).unwrap();
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("VACUUM INTO ?1", [full.join("world.db").to_str().unwrap()]).unwrap();
    std::fs::write(full.join("manifest.json"), json!({"roots": {"uploads": uploads}}).to_string()).unwrap();
    std::fs::write(uploads.join("real.txt"), b"real").unwrap();
    std::os::unix::fs::symlink(&t.cfg.db_path, uploads.join("link.txt")).unwrap();
    let out = Command::new(real).arg("-r").arg(&repo).args(["backup", "--json", "--host", &job::host("00000000000000aa"), "--tag", "full"]).arg(&full).arg(&uploads)
        .env("RESTIC_PASSWORD", &secret).output().unwrap();
    assert!(out.status.success());
    let snap = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find_map(|v| v["snapshot_id"].as_str().map(str::to_string)).unwrap();
    let confirm = get(&t, API).await["confirm_name"].as_str().unwrap().to_string();
    ok(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": snap, "action": "full", "confirm": confirm})).await;
    let done = finished(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    let staged = t.dir.path().join("restore_staging/uploads");
    assert!(staged.join("real.txt").is_file());
    assert!(staged.join("link.txt").symlink_metadata().is_err(), "the link is gone");
}

#[test]
fn a_restore_staged_meanwhile_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let (partial, staging) = (dir.path().join("partial"), dir.path().join("restore_staging"));
    std::fs::create_dir_all(&partial).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(partial.join("world.db"), b"from the backup").unwrap();
    std::fs::write(staging.join("world.db"), b"the uploaded zip").unwrap();
    assert!(restore::publish(&partial, &staging).is_err());
    assert_eq!(std::fs::read(staging.join("world.db")).unwrap(), b"the uploaded zip");
}

#[tokio::test]
async fn files_that_could_not_be_restored_are_tried_again_at_the_next_start() {
    let t = start("abf_apply.db").await;
    let data = t.dir.path();
    let staging = data.join("restore_staging");
    std::fs::create_dir_all(staging.join("uploads")).unwrap();
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("VACUUM INTO ?1", [staging.join("world.db").to_str().unwrap()]).unwrap();
    std::fs::write(staging.join("uploads/a.txt"), b"from the backup").unwrap();
    std::fs::write(staging.join("manifest.json"), b"{}").unwrap();
    std::fs::write(data.join("outside.txt"), b"not part of it").unwrap();
    std::os::unix::fs::symlink(data.join("outside.txt"), staging.join("uploads/link.txt")).unwrap();
    // something is in the way of the file
    std::fs::create_dir_all(data.join("uploads/a.txt")).unwrap();
    nd_gateway::restore::apply_staged(&t.cfg);
    assert!(staging.is_dir(), "kept");
    assert!(send(&t.app, "GET", "/export", &t.gm, None, &[]).await.2.contains("Restore incomplete"));
    // the server ran meanwhile: what it wrote must survive the second try
    rusqlite::Connection::open(&t.cfg.db_path).unwrap().execute("INSERT INTO worlds (id, slug, name) VALUES (50, 'later', 'Later')", []).unwrap();
    std::fs::remove_dir(data.join("uploads/a.txt")).unwrap();
    nd_gateway::restore::apply_staged(&t.cfg);
    assert_eq!(std::fs::read(data.join("uploads/a.txt")).unwrap(), b"from the backup");
    assert!(data.join("uploads/link.txt").symlink_metadata().is_err(), "a link is not followed");
    assert!(!staging.exists());
    let later: i64 = rusqlite::Connection::open(&t.cfg.db_path).unwrap().query_row("SELECT COUNT(*) FROM worlds WHERE id = 50", [], |r| r.get(0)).unwrap();
    assert_eq!(later, 1, "the database was not swapped a second time");
}


#[tokio::test]
async fn only_a_database_and_text_backup_is_compressed_harder() {
    if wrapped().is_none() {
        return;
    }
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let (t, id, _) = ready("abf_compress.db", &repo).await;
    for (content, harder) in [("all", false), ("no_av", false), ("data", true)] {
        ok(&t, &format!("{API}/destinations"), json!({"id": id, "kind": "local", "name": "disk", "path": repo.to_str().unwrap(), "encrypted": true, "enabled": true, "content": content, "fields": {}})).await;
        let _ = std::fs::remove_file(away.path().join("repo.args"));
        assert_eq!(run(&t).await["ok"], true);
        let args = std::fs::read_to_string(away.path().join("repo.args")).unwrap();
        assert_eq!(args.contains("--compression max"), harder, "{content}: {args}");
    }
}
