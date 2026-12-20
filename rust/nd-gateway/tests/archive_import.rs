//! Import from an archive (docs/IMPORT_PLAN.md): the upload is streamed into a private area and hashed, one batch is open at a time, big archives arrive in
//! chunks, the archive is listed with names decoded and every unsafe entry refused, everything is GM only. Archives are built inside the tests.
//! (Tests that change process-wide limits are in `archive_import_env.rs`.)
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn upload_as(t: &common::TestApp, cookie: &str, name: &str, bytes: Vec<u8>) -> (u16, Value) {
    let req = Request::builder().method("POST").uri(format!("/api/archive-import/uploads?name={}", name.replace(' ', "%20")))
        .header(header::COOKIE, cookie).header(header::CONTENT_TYPE, "application/octet-stream").header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let text = String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn upload(t: &common::TestApp, name: &str, bytes: Vec<u8>) -> (u16, Value) {
    upload_as(t, &t.gm, name, bytes).await
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    nd_gateway::doc_import::job::ensure_tables(&c);
    nd_gateway::archive_import::store::ensure_tables(&c);
    c
}

fn count(t: &common::TestApp, sql: &str) -> i64 {
    db(t).query_row(sql, [], |r| r.get(0)).unwrap()
}

fn tmp_root(t: &common::TestApp) -> std::path::PathBuf {
    t.cfg.db_path.parent().unwrap().join("import_tmp")
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn small_zip() -> Vec<u8> {
    zip_of(&[("Harbor/Mira.md", b"# Mira\nCaptain of the Gull."), ("readme.txt", b"hello")])
}

#[tokio::test]
async fn players_get_403_and_nobody_signed_in_gets_401() {
    let t = common::start("ai_gm.db").await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    assert!(!player.is_empty());
    for (m, p) in [
        ("GET", "/api/archive-import/options"),
        ("GET", "/api/archive-import/batches"),
        ("GET", "/api/archive-import/batches/1"),
        ("POST", "/api/archive-import/batches/1/discard"),
        ("POST", "/api/archive-import/uploads/chunk"),
        ("POST", "/api/archive-import/uploads/complete"),
    ] {
        let (st, _, text) = common::send(&t.app, m, p, &player, Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 403, "{m} {p}: {text}");
        let (st, _, text) = common::send(&t.app, m, p, "", Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 401, "{m} {p}: {text}");
    }
    assert_eq!(upload_as(&t, &player, "a.zip", small_zip()).await.0, 403);
    assert_eq!(upload_as(&t, "", "a.zip", small_zip()).await.0, 401);
    assert!(!tmp_root(&t).exists() || std::fs::read_dir(tmp_root(&t)).unwrap().count() == 0, "a refused request leaves nothing on the disk");
}

#[tokio::test]
async fn the_options_say_what_this_version_reads() {
    let t = common::start("ai_opts.db").await;
    let (st, v) = call(&t, "GET", "/api/archive-import/options", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["formats"], json!([".zip", ".7z"]));
    assert_eq!(v["limits"]["max_upload_mb"], 512);
    assert_eq!(v["limits"]["max_files"], 5000);
    assert_eq!(v["limits"]["max_unpacked_mb"], 2048);
    assert_eq!(v["limits"]["ratio"], 200);
    assert_eq!(v["limits"]["nested_depth"], 1);
    assert_eq!(v["limits"]["keep_hours"], 24);
    assert!(v["active_batch"].is_null());
}

#[tokio::test]
async fn an_upload_is_streamed_to_the_private_area_and_hashed() {
    let t = common::start("ai_up.db").await;
    let bytes = small_zip();
    let (st, v) = upload(&t, "My vault.zip", bytes.clone()).await;
    assert_eq!(st, 200, "{v}");
    let b = &v["batch"];
    let id = b["id"].as_i64().unwrap();
    assert_eq!(b["sha256"], sha256_hex(&bytes));
    assert_eq!(b["size"], bytes.len() as i64);
    assert_eq!(b["name"], "My vault.zip");
    assert_eq!(b["status"], "listed");
    let file = tmp_root(&t).join(id.to_string()).join("archive.bin");
    assert_eq!(std::fs::read(&file).unwrap(), bytes, "the archive is kept as received, under a name that is not the upload's");
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(file.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }
    // the batch can be read again, listed and discarded
    let (st, v) = call(&t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
    assert_eq!((st, v["batch"]["id"].as_i64()), (200, Some(id)));
    let (st, v) = call(&t, "GET", "/api/archive-import/batches", None).await;
    assert_eq!((st, v["batches"].as_array().map(|a| a.len())), (200, Some(1)));
    let (st, v) = call(&t, "GET", "/api/archive-import/options", None).await;
    assert_eq!((st, v["active_batch"]["id"].as_i64()), (200, Some(id)));
    let (st, _) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/discard"), Some(json!({}))).await;
    assert_eq!(st, 200);
    assert!(!tmp_root(&t).join(id.to_string()).exists(), "discard deletes the private folder");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_imports"), 0);
    let (st, _) = call(&t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn an_empty_upload_is_refused_and_leaves_nothing() {
    let t = common::start("ai_empty.db").await;
    let (st, v) = upload(&t, "x.zip", vec![]).await;
    assert_eq!(st, 400, "{v}");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_imports"), 0);
}

#[tokio::test]
async fn a_second_batch_while_one_is_open_is_409() {
    let t = common::start("ai_two.db").await;
    let (st, v) = upload(&t, "a.zip", small_zip()).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    let (st, v) = upload(&t, "b.zip", small_zip()).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("already have an archive import open"), "{v}");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_imports"), 1);
    assert_eq!(std::fs::read_dir(tmp_root(&t)).unwrap().count(), 1, "the refused upload made no folder");
    // after discarding, the next one is fine
    let (st, _) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/discard"), Some(json!({}))).await;
    assert_eq!(st, 200);
    assert_eq!(upload(&t, "c.zip", small_zip()).await.0, 200);
}

fn multipart(fields: &[(&str, &str)], file: Option<&[u8]>) -> (String, Vec<u8>) {
    let b = "ndtestboundary";
    let mut body: Vec<u8> = vec![];
    for (k, v) in fields {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").into_bytes());
    }
    if let Some(bytes) = file {
        body.extend(format!("--{b}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"blob\"\r\nContent-Type: application/octet-stream\r\n\r\n").into_bytes());
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{b}--\r\n").into_bytes());
    (format!("multipart/form-data; boundary={b}"), body)
}

async fn post_multipart(t: &common::TestApp, path: &str, fields: &[(&str, &str)], file: Option<&[u8]>) -> (u16, Value) {
    let (ct, body) = multipart(fields, file);
    let req = Request::builder().method("POST").uri(path).header(header::COOKIE, &t.gm).header(header::CONTENT_TYPE, ct).header(header::CONTENT_LENGTH, body.len()).body(Body::from(body)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let status = resp.status().as_u16();
    let text = String::from_utf8_lossy(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).to_string();
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

#[tokio::test]
async fn chunks_are_joined_in_order() {
    let t = common::start("ai_chunks.db").await;
    let bytes = zip_of(&[("a/one.md", &vec![b'x'; 3000]), ("a/two.md", b"two"), ("three.txt", b"three")]);
    let id = "0123456789abcdef0123456789abcdef";
    let third = bytes.len() / 3;
    let parts = [&bytes[..third], &bytes[third..2 * third], &bytes[2 * third..]];
    // sent out of order: the join is by index
    for i in [2usize, 0, 1] {
        let (st, v) = post_multipart(&t, "/api/archive-import/uploads/chunk", &[("upload_id", id), ("chunk_index", &i.to_string())], Some(parts[i])).await;
        assert_eq!(st, 200, "{v}");
    }
    let (st, v) = post_multipart(&t, "/api/archive-import/uploads/complete", &[("upload_id", id), ("filename", "big vault.zip"), ("total_chunks", "3")], None).await;
    assert_eq!(st, 200, "{v}");
    let bid = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(v["batch"]["sha256"], sha256_hex(&bytes));
    assert_eq!(v["batch"]["name"], "big vault.zip");
    assert_eq!(std::fs::read(tmp_root(&t).join(bid.to_string()).join("archive.bin")).unwrap(), bytes);
    assert!(std::fs::read_dir(tmp_root(&t).join("_chunks")).map(|d| d.count()).unwrap_or(0) == 0, "the parts are removed once joined");
}

#[tokio::test]
async fn bad_chunk_requests_are_refused() {
    let t = common::start("ai_badchunks.db").await;
    let (st, _) = post_multipart(&t, "/api/archive-import/uploads/chunk", &[("upload_id", "short"), ("chunk_index", "0")], Some(b"x")).await;
    assert_eq!(st, 400);
    let (st, _) = post_multipart(&t, "/api/archive-import/uploads/chunk", &[("upload_id", "0123456789abcdef0123456789abcdef"), ("chunk_index", "5000")], Some(b"x")).await;
    assert_eq!(st, 400);
    // a part is missing at the end
    let id = "fedcba9876543210fedcba9876543210";
    assert_eq!(post_multipart(&t, "/api/archive-import/uploads/chunk", &[("upload_id", id), ("chunk_index", "0")], Some(b"x")).await.0, 200);
    let (st, v) = post_multipart(&t, "/api/archive-import/uploads/complete", &[("upload_id", id), ("filename", "a.zip"), ("total_chunks", "2")], None).await;
    assert_eq!(st, 400, "{v}");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_imports"), 0);
}
