//! Uploads and snapshots are refused when the disk would be left below ND_MIN_FREE_MB.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use common::*;
use tower::ServiceExt;

#[tokio::test]
async fn a_full_disk_refuses_uploads_and_snapshots() {
    let t = start("d.db").await;
    std::env::set_var("ND_MIN_FREE_MB", "999999999");
    std::env::set_var("UNSLOTH_LORA_DIR", t.dir.path().join("loras"));
    let b = "ndtestboundary";
    let mut body = format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.safetensors\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes();
    body.extend(b"weights");
    body.extend(format!("\r\n--{b}--\r\n").into_bytes());
    let req = Request::builder().method("POST").uri("/api/ai/imagegen/loras/upload/direct")
        .header(header::CONTENT_TYPE, format!("multipart/form-data; boundary={b}"))
        .header(header::CONTENT_LENGTH, body.len()).header(header::COOKIE, &t.gm).body(Body::from(body)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let text = String::from_utf8_lossy(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).to_string();
    assert_eq!(status, 507, "{text}");
    assert!(text.contains("free disk space"), "{text}");
    assert!(!t.dir.path().join("loras").join("a.safetensors").exists());

    let dir = t.dir.path().join("backups");
    std::env::set_var("ND_BACKUP_DIR", &dir);
    let (s, _, text) = send(&t.app, "POST", "/api/backups/run", &t.gm, None, &[]).await;
    assert_eq!(s, 500, "{text}");
    assert!(text.contains("Snapshot failed"), "{text}");
    let any = std::fs::read_dir(&dir).map(|rd| rd.flatten().any(|e| e.file_name().to_string_lossy().starts_with("world-"))).unwrap_or(false);
    assert!(!any);

    let (s, _, text) = send(&t.app, "GET", "/admin/backup.zip", &t.gm, None, &[]).await;
    assert_eq!(s, 507, "{text}");
}
