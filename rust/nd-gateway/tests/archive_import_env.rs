//! The archive import's limits that come from process-wide settings (its own test binary, like doc_import_disk.rs): the upload size limit
//! (ND_ARCHIVE_MAX_MB) and the free-disk reserve (ND_MIN_FREE_MB). The tests take a lock so they never see each other's settings.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::Value;
use std::sync::Mutex;
use tower::ServiceExt;

static ENV: Mutex<()> = Mutex::new(());

async fn upload(t: &common::TestApp, bytes: Vec<u8>) -> (u16, Value) {
    let req = Request::builder().method("POST").uri("/api/archive-import/uploads?name=a.zip").header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let text = String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).to_string();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn batches(t: &common::TestApp) -> i64 {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    nd_gateway::archive_import::store::ensure_tables(&db);
    db.query_row("SELECT COUNT(*) FROM archive_imports", [], |r| r.get(0)).unwrap()
}

fn folders(t: &common::TestApp) -> usize {
    std::fs::read_dir(t.cfg.db_path.parent().unwrap().join("import_tmp")).map(|d| d.count()).unwrap_or(0)
}

#[tokio::test]
async fn an_upload_over_the_limit_is_413_and_leaves_nothing() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let t = common::start("aie_413.db").await;
    std::env::set_var("ND_ARCHIVE_MAX_MB", "1");
    // announced too big: refused before a byte is read
    let big = zip_of(&[("big.md", &vec![b'q'; 1]), ("pad.bin", &vec![7u8; 1024])]);
    let mut huge = big.clone();
    huge.extend(vec![0u8; 2 * 1024 * 1024]);
    let (st, v) = upload(&t, huge.clone()).await;
    assert_eq!(st, 413, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("1 MB"), "{v}");
    // announced fine but sent more (no content-length): stopped while streaming
    let req = Request::builder().method("POST").uri("/api/archive-import/uploads?name=a.zip").header(header::COOKIE, &t.gm).body(Body::from(huge)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status().as_u16(), 413);
    assert_eq!(batches(&t), 0, "no uploading row is left");
    assert_eq!(folders(&t), 0, "no folder is left");
    // under the limit works
    assert_eq!(upload(&t, big).await.0, 200);
    std::env::remove_var("ND_ARCHIVE_MAX_MB");
}

#[tokio::test]
async fn the_disk_guard_refuses_with_507() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let t = common::start("aie_507.db").await;
    std::env::set_var("ND_MIN_FREE_MB", "999999999");
    let (st, v) = upload(&t, zip_of(&[("a.md", b"x")])).await;
    assert_eq!(st, 507, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("free disk space"), "{v}");
    assert_eq!(batches(&t), 0);
    assert_eq!(folders(&t), 0);
    std::env::remove_var("ND_MIN_FREE_MB");
    assert_eq!(upload(&t, zip_of(&[("a.md", b"x")])).await.0, 200);
}

#[tokio::test]
async fn extraction_refuses_when_the_disk_guard_trips() {
    let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
    let t = common::start("aie_start507.db").await;
    common::point_ai_at(&t, "http://127.0.0.1:9");
    let (st, v) = upload(&t, zip_of(&[("a.md", b"Captain Mira commands the Gull from Pier 9.")])).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    std::env::set_var("ND_MIN_FREE_MB", "999999999");
    let (status, _, text) = common::send(&t.app, "POST", &format!("/api/archive-import/batches/{id}/start"), &t.gm, Some(serde_json::json!({})), &[]).await;
    std::env::remove_var("ND_MIN_FREE_MB");
    assert_eq!(status.as_u16(), 507, "{text}");
    assert!(text.contains("free disk space"), "{text}");
    // nothing was started: still listed, nothing unpacked
    let (_, _, text) = common::send(&t.app, "GET", &format!("/api/archive-import/batches/{id}"), &t.gm, None, &[]).await;
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["batch"]["status"], "listed");
}
