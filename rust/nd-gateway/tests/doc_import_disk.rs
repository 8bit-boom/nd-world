//! The document import refuses an upload when the disk would be left below ND_MIN_FREE_MB (its own test binary: the variable is process-wide).
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use tower::ServiceExt;

#[tokio::test]
async fn a_full_disk_refuses_an_upload_with_507_and_keeps_nothing() {
    let t = common::start("di_disk.db").await;
    std::env::set_var("ND_MIN_FREE_MB", "999999999");
    let body = b"Captain Mira commands the ship Gull from Pier 9.".to_vec();
    let req = Request::builder().method("POST").uri("/api/doc-import/files?name=notes.md").header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, body.len()).body(Body::from(body)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let text = String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).to_string();
    assert_eq!(status, 507, "{text}");
    assert!(text.contains("free disk space"), "{text}");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let n: i64 = db.query_row("SELECT COUNT(*) FROM doc_import_files", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    std::env::remove_var("ND_MIN_FREE_MB");
}
