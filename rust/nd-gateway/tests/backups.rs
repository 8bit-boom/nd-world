//! Scheduled and manual snapshots: verified, pruned, reported with the last run, GM only.
mod common;
use common::*;

#[tokio::test]
async fn snapshots_are_verified_pruned_and_reported() {
    let t = start("b.db").await;
    let dir = t.dir.path().join("backups");
    std::env::set_var("ND_BACKUP_DIR", &dir);
    std::env::set_var("ND_BACKUP_KEEP", "2");
    add_user(&t, 50, "p@example.test", "player");
    let player = login(&t, "p@example.test", "pw-p@example.test").await;
    assert!(!player.is_empty());

    for _ in 0..3 {
        let (s, _, b) = send(&t.app, "POST", "/api/backups/run", &t.gm, None, &[]).await;
        assert_eq!(s, 200, "{b}");
    }
    let (s, _, b) = send(&t.app, "GET", "/api/backups", &t.gm, None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: serde_json::Value = serde_json::from_str(&b).unwrap();
    let list = v["backups"].as_array().unwrap();
    assert_eq!(list.len(), 2, "{b}");
    assert_eq!(v["last_run"]["ok"], true, "{b}");
    assert!(v["last_run"]["at"].as_u64().unwrap() > 0);
    // the newest two survive, not the oldest
    assert_eq!(v["last_run"]["name"], list[0]["name"], "{b}");
    assert!(dir.join("last-run.json").exists());
    for item in list {
        let c = rusqlite::Connection::open(dir.join(item["name"].as_str().unwrap())).unwrap();
        let r: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
        assert_eq!(r, "ok");
    }

    for (m, p) in [("POST", "/api/backups/run"), ("GET", "/api/backups")] {
        let (s, _, _) = send(&t.app, m, p, &player, None, &[]).await;
        assert_eq!(s, 403, "{m} {p}");
    }
}
