//! GET /health reports the database and free disk, and answers 503 when the database cannot be read.
mod common;
use common::*;

#[tokio::test]
async fn health_checks_the_database() {
    let t = start("h.db").await;
    let (s, _, b) = send(&t.app, "GET", "/health", "", None, &[]).await;
    assert_eq!(s, 200, "{b}");
    let v: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!((v["status"].as_str(), v["db"].as_str()), (Some("ok"), Some("ok")), "{b}");
    assert!(v["build"].is_string() && v["mode"].is_string());
    assert!(v["disk_free_mb"].is_u64(), "{b}");

    std::fs::remove_file(&t.cfg.db_path).unwrap();
    let (s, _, b) = send(&t.app, "GET", "/health", "", None, &[]).await;
    assert_eq!(s, 503, "{b}");
    let v: serde_json::Value = serde_json::from_str(&b).unwrap();
    assert_eq!((v["status"].as_str(), v["db"].as_str()), (Some("degraded"), Some("error")), "{b}");
}
