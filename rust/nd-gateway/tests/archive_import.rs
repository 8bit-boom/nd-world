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
        ("POST", "/api/archive-import/batches/1/choices"),
        ("POST", "/api/archive-import/batches/1/encoding"),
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
    let want = if cfg!(feature = "rar") { json!([".zip", ".7z", ".rar"]) } else { json!([".zip", ".7z"]) };
    assert_eq!(v["formats"], want);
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

// ── listing a zip ────────────────────────────────────────────────────────────────────────────────────────────────────

fn item<'a>(v: &'a Value, path: &str) -> &'a Value {
    v["items"].as_array().unwrap().iter().find(|i| i["path"] == path).unwrap_or_else(|| panic!("no item {path} in {}", v["items"]))
}

async fn discard_all(t: &common::TestApp) {
    let (_, v) = call(t, "GET", "/api/archive-import/batches", None).await;
    for b in v["batches"].as_array().unwrap() {
        let _ = call(t, "POST", &format!("/api/archive-import/batches/{}/discard", b["id"]), Some(json!({}))).await;
    }
}

#[tokio::test]
async fn a_zip_is_listed_with_sizes_and_folders() {
    let t = common::start("ai_list.db").await;
    let body = vec![b'm'; 4000];
    let (st, v) = upload(&t, "vault.zip", zip_of(&[("Harbor/", b""), ("Harbor/Mira.md", &body), ("Harbor/Docks/Pier 9.md", b"Pier"), ("readme.txt", b"hi")])).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["batch"]["format"], "zip");
    assert_eq!(v["batch"]["name_encoding"], "utf8");
    assert_eq!(v["batch"]["counts"]["files"], 3);
    assert_eq!(v["batch"]["counts"]["folders"], 1);
    assert_eq!(v["items_total"], 3);
    let m = item(&v, "Harbor/Mira.md");
    assert_eq!((m["size"].as_i64(), m["folder"].as_str()), (Some(4000), Some("Harbor")));
    assert!(m["packed"].as_i64().unwrap() > 0 && m["packed"].as_i64().unwrap() < 4000);
    assert_eq!(item(&v, "Harbor/Docks/Pier 9.md")["folder"], "Harbor/Docks");
    assert_eq!(item(&v, "readme.txt")["folder"], "");
    // nothing was unpacked: the private folder holds only the archive
    let id = v["batch"]["id"].as_i64().unwrap();
    let names: Vec<String> = std::fs::read_dir(tmp_root(&t).join(id.to_string())).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(names, vec!["archive.bin"]);
    assert_eq!(count(&t, "SELECT COUNT(*) FROM entities WHERE name LIKE '%Mira%'"), 0, "nothing is written to the world");
}

#[tokio::test]
async fn a_cp866_zip_shows_russian_names_and_can_be_switched_to_cp1251() {
    let t = common::start("ai_cp866.db").await;
    let (a, b, c) = (cp866("Персонажи/Мира.md"), cp866("Локации/Гавань.md"), cp866("Заметки.txt"));
    let (st, v) = upload(&t, "ru.zip", zip_raw_names(&[(&a, b"1"), (&b, b"2"), (&c, b"3")])).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(v["batch"]["name_encoding"], "cp866");
    assert_eq!(item(&v, "Персонажи/Мира.md")["folder"], "Персонажи");
    assert_eq!(item(&v, "Заметки.txt")["size"], 1);
    // wrong guess? read the same bytes as CP1251
    let (st, v) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/encoding"), Some(json!({"encoding": "cp1251"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["batch"]["name_encoding"], "cp1251");
    assert!(v["items"].as_array().unwrap().iter().all(|i| i["path"] != "Персонажи/Мира.md"));
    // and back
    let (_, v) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/encoding"), Some(json!({"encoding": "cp866"}))).await;
    assert_eq!(item(&v, "Персонажи/Мира.md")["size"], 1);
    // bad requests
    assert_eq!(call(&t, "POST", &format!("/api/archive-import/batches/{id}/encoding"), Some(json!({"encoding": "klingon"}))).await.0, 400);
    assert_eq!(call(&t, "POST", "/api/archive-import/batches/999/encoding", Some(json!({"encoding": "utf8"}))).await.0, 404);
}

#[tokio::test]
async fn cp1251_utf8_flagged_and_unflagged_names_are_all_read() {
    let t = common::start("ai_enc.db").await;
    let (a, b) = (cp1251("Фракции/Стража порта.md"), cp1251("Заметки сессии 3.txt"));
    let (st, v) = upload(&t, "w.zip", zip_raw_names(&[(&a, b"1"), (&b, b"2")])).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["batch"]["name_encoding"], "cp1251");
    item(&v, "Фракции/Стража порта.md");
    discard_all(&t).await;
    let (_, v) = upload(&t, "u.zip", zip_of(&[("Персонажи/Мира.md", b"x")])).await;
    assert_eq!(v["batch"]["name_encoding"], "utf8");
    item(&v, "Персонажи/Мира.md");
    discard_all(&t).await;
    let n = "Локации/Гавань.md".as_bytes();
    let (_, v) = upload(&t, "n.zip", zip_raw_names(&[(n, b"x")])).await;
    assert_eq!(v["batch"]["name_encoding"], "utf8");
    item(&v, "Локации/Гавань.md");
}

#[tokio::test]
async fn zip_slip_entries_are_refused_and_listed() {
    let t = common::start("ai_slip.db").await;
    let (st, v) = upload(&t, "slip.zip", zip_raw_names(&[(b"../evil.md", b"x"), (b"/abs.md", b"x"), (b"ok.md", b"fine")])).await;
    assert_eq!(st, 200, "{v}");
    let evil = item(&v, "../evil.md");
    assert_eq!(evil["class"], "unsupported");
    assert!(evil["reason"].as_str().unwrap().contains("goes up a folder"), "{evil}");
    let abs = item(&v, "abs.md");
    assert_eq!(abs["reason"], "");
    assert!(abs["warnings"][0].as_str().unwrap().contains("leading slash"), "{abs}");
    assert_eq!(item(&v, "ok.md")["class"], "prose");
    assert_eq!(v["batch"]["counts"]["refused"], 1);
    // no file was created outside the private folder, and none with the archive's names inside it
    assert!(!tmp_root(&t).join("evil.md").exists() && !tmp_root(&t).parent().unwrap().join("evil.md").exists());
}

#[tokio::test]
async fn a_symlink_entry_is_special_and_not_extracted() {
    let t = common::start("ai_link.db").await;
    let (st, v) = upload(&t, "l.zip", zip_with_symlink()).await;
    assert_eq!(st, 200, "{v}");
    let link = item(&v, "link.md");
    assert_eq!(link["class"], "unsupported");
    assert!(link["reason"].as_str().unwrap().contains("symbolic link"), "{link}");
    assert_eq!(v["batch"]["counts"]["special"], 1);
}

#[tokio::test]
async fn an_encrypted_entry_is_unsupported() {
    let t = common::start("ai_enc_entry.db").await;
    let mut e = ZE::new(b"secret.md", b"ciphertext");
    e.flags = 1;
    let (st, v) = upload(&t, "p.zip", zip_raw(&[e, ZE::new(b"open.md", b"plain")])).await;
    assert_eq!(st, 200, "{v}");
    assert!(item(&v, "secret.md")["reason"].as_str().unwrap().contains("password-protected"));
    assert_eq!(item(&v, "open.md")["reason"], "");
    assert_eq!(v["batch"]["counts"]["encrypted"], 1);
}

#[tokio::test]
async fn a_bomb_by_ratio_is_listed_as_refused_and_the_rest_stays_usable() {
    let t = common::start("ai_bomb.db").await;
    let mut e = ZE::new(b"bomb.txt", b"0123456789012345678901234567890123456789");
    e.claim_size = Some(300 * 1024 * 1024);
    let (st, v) = upload(&t, "b.zip", zip_raw(&[e, ZE::new(b"fine.md", b"ok")])).await;
    assert_eq!(st, 200, "{v}");
    assert!(item(&v, "bomb.txt")["reason"].as_str().unwrap().contains("zip bomb"));
    assert_eq!(item(&v, "fine.md")["reason"], "");
}

#[tokio::test]
async fn a_bomb_by_total_size_refuses_the_whole_archive_and_deletes_it() {
    let t = common::start("ai_bomb_total.db").await;
    let data = [0u8; 8];
    let mut es: Vec<ZE> = Vec::new();
    for n in [&b"a"[..], b"b", b"c"] {
        let mut e = ZE::new(n, &data);
        e.claim_size = Some(800 * 1024 * 1024);
        e.claim_packed = Some(8 * 1024 * 1024);
        es.push(e);
    }
    let (st, v) = upload(&t, "total.zip", zip_raw(&es)).await;
    assert_eq!(st, 413, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("unpacks to more than 2 GB"), "{v}");
    assert_eq!(v["batch"]["status"], "refused");
    let id = v["batch"]["id"].as_i64().unwrap();
    assert!(!tmp_root(&t).join(id.to_string()).exists(), "a refused archive is deleted at once");
    // a refused batch does not block the next upload
    assert_eq!(upload(&t, "ok.zip", small_zip()).await.0, 200);
}

#[tokio::test]
async fn too_many_files_refuse_the_archive() {
    let t = common::start("ai_many.db").await;
    let names: Vec<String> = (0..5001).map(|i| format!("n/{i}.md")).collect();
    let es: Vec<ZE> = names.iter().map(|n| ZE::new(n.as_bytes(), b"x")).collect();
    let (st, v) = upload(&t, "many.zip", zip_raw(&es)).await;
    assert_eq!(st, 413, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("more than 5000 files"), "{v}");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_import_items"), 0);
}

#[tokio::test]
async fn a_zip64_archive_is_read() {
    let t = common::start("ai_zip64.db").await;
    let mut buf = Vec::new();
    {
        use std::io::Write;
        let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        zw.start_file("big.md", zip::write::SimpleFileOptions::default().large_file(true)).unwrap();
        zw.write_all(b"zip64 entry").unwrap();
        zw.finish().unwrap();
    }
    let (st, v) = upload(&t, "z64.zip", buf).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(item(&v, "big.md")["size"], 11);
}

#[tokio::test]
async fn a_damaged_zip_is_refused_plainly() {
    let t = common::start("ai_damaged.db").await;
    let z = zip_of(&[("a.md", &vec![b'q'; 4000]), ("b.md", b"two")]);
    let (st, v) = upload(&t, "cut.zip", z[..z.len() / 2].to_vec()).await;
    assert_eq!(st, 422, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("may be damaged"), "{v}");
    assert_eq!(v["batch"]["status"], "refused");
    let id = v["batch"]["id"].as_i64().unwrap();
    assert!(!tmp_root(&t).join(id.to_string()).exists());
    // and a file that is not an archive at all
    let (st, v) = upload(&t, "fake.zip", b"just some notes, renamed".to_vec()).await;
    assert_eq!(st, 415, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("not an archive nd-world can open"), "{v}");
}

// ── other formats: detected and refused with a plain message (IM-05) ─────────────────────────────────────────────────

// without the `rar` feature (the default build) a RAR is refused; with it, RAR is read (tests/archive_import_rar.rs)
#[cfg(not(feature = "rar"))]
#[tokio::test]
async fn a_rar4_and_a_rar5_are_refused_with_the_repack_message() {
    let t = common::start("ai_rar.db").await;
    for (name, sig) in [("old.rar", vec![0x52u8, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00]), ("new.rar", vec![0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00])] {
        let mut bytes = sig.clone();
        bytes.extend(vec![0xABu8; 300]);
        let (st, v) = upload(&t, name, bytes).await;
        assert_eq!(st, 415, "{name}: {v}");
        let d = v["detail"].as_str().unwrap();
        assert!(d.contains("This is a RAR archive") && d.contains("repack it as .zip or .7z"), "{d}");
        assert_eq!(v["batch"]["status"], "refused");
        assert_eq!(v["batch"]["format"], "rar");
        let id = v["batch"]["id"].as_i64().unwrap();
        assert!(!tmp_root(&t).join(id.to_string()).exists(), "the refused file is deleted at once");
    }
    // a refusal never blocks the next upload
    assert_eq!(upload(&t, "ok.zip", small_zip()).await.0, 200);
}

#[tokio::test]
async fn a_tar_gz_is_refused() {
    let t = common::start("ai_targz.db").await;
    let mut gz = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 3];
    gz.extend(vec![1u8; 200]);
    let (st, v) = upload(&t, "vault.tar.gz", gz).await;
    assert_eq!(st, 415, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("tar and gzip archives"), "{v}");
    let mut tar = vec![0u8; 1024];
    tar[257..262].copy_from_slice(b"ustar");
    let (st, v) = upload(&t, "vault.tar", tar).await;
    assert_eq!(st, 415, "{v}");
    assert_eq!(v["batch"]["format"], "tar");
    let mut xz = vec![0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00];
    xz.extend(vec![2u8; 100]);
    assert_eq!(upload(&t, "x.xz", xz).await.0, 415);
    assert_eq!(upload(&t, "x.bz2", b"BZh91AY&SYxxxxxxxxxxxxxxxx".to_vec()).await.0, 415);
}

#[tokio::test]
async fn a_renamed_txt_called_zip_is_refused() {
    let t = common::start("ai_fakezip.db").await;
    let (st, v) = upload(&t, "notes.zip", b"Captain Mira commands the Gull.".to_vec()).await;
    assert_eq!(st, 415, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("not an archive nd-world can open"), "{v}");
    assert_eq!(v["batch"]["format"], "other");
}

// ── 7z ───────────────────────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_7z_is_listed_with_cyrillic_names_and_sizes() {
    let t = common::start("ai_7z.db").await;
    let (st, v) = upload(&t, "vault.7z", seven_of(&[("Персонажи/Мира.md", "Капитан Гавани".as_bytes()), ("readme.txt", &vec![b'r'; 2500])])).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["batch"]["format"], "7z");
    assert_eq!(v["batch"]["name_encoding"], "utf8");
    assert_eq!(v["batch"]["counts"]["files"], 2);
    assert_eq!(item(&v, "Персонажи/Мира.md")["folder"], "Персонажи");
    assert_eq!(item(&v, "readme.txt")["size"], 2500);
    // names are Unicode in a 7z: the code page switch does not apply
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(call(&t, "POST", &format!("/api/archive-import/batches/{id}/encoding"), Some(json!({"encoding": "cp866"}))).await.0, 400);
    let (_, o) = call(&t, "GET", "/api/archive-import/options", None).await;
    let want = if cfg!(feature = "rar") { json!([".zip", ".7z", ".rar"]) } else { json!([".zip", ".7z"]) };
    assert_eq!(o["formats"], want);
}

#[tokio::test]
async fn a_password_protected_7z_is_refused_plainly() {
    let t = common::start("ai_7z_pw.db").await;
    for (i, header) in [true, false].into_iter().enumerate() {
        let (st, v) = upload(&t, "p.7z", seven_encrypted(&[("secret.md", b"top secret text")], "hunter2", header)).await;
        assert_eq!(st, 422, "{v}");
        assert!(v["detail"].as_str().unwrap().contains("password-protected"), "{v}");
        assert_eq!(v["batch"]["status"], "refused");
        assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_imports WHERE status='refused'"), i as i64 + 1);
        let id = v["batch"]["id"].as_i64().unwrap();
        assert!(!tmp_root(&t).join(id.to_string()).exists(), "the refused archive is deleted");
    }
}

#[tokio::test]
async fn a_7z_with_a_disallowed_method_is_refused_naming_it() {
    let t = common::start("ai_7z_method.db").await;
    let (st, v) = upload(&t, "m.7z", seven_with_method(&[("a.md", b"x"), ("b.md", b"y")], 0x0B)).await;
    assert_eq!(st, 422, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("compression method this version cannot read (BCJ_RISCV)"), "{v}");
}

#[tokio::test]
async fn a_7z_bomb_and_a_damaged_7z_are_refused() {
    let t = common::start("ai_7z_bomb.db").await;
    let zeros = vec![0u8; 8 * 1024 * 1024];
    let (st, v) = upload(&t, "bomb.7z", seven_of(&[("zeros.txt", &zeros), ("fine.md", b"ok")])).await;
    assert_eq!(st, 200, "{v}");
    assert!(item(&v, "zeros.txt")["reason"].as_str().unwrap().contains("zip bomb"), "{v}");
    assert_eq!(item(&v, "fine.md")["reason"], "");
    discard_all(&t).await;
    let z = seven_of(&[("a.md", &vec![b'q'; 4000]), ("b.md", b"two")]);
    let (st, v) = upload(&t, "cut.7z", z[..z.len() / 2].to_vec()).await;
    assert_eq!(st, 422, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("may be damaged"), "{v}");
}

// ── the inventory: classes, choices, counts, the estimate (IM-07) ────────────────────────────────────────────────────

fn mixed_zip() -> Vec<u8> {
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx".to_vec();
    let mut ole = vec![0xD0u8, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.extend(vec![0u8; 200]);
    let inner = zip_of(&[("deep.md", b"deep")]);
    zip_of(&[
        ("Харбор/", b""),
        ("Харбор/Мира.md", "Капитан Мира командует кораблём «Чайка» из порта номер девять.".as_bytes()),
        ("Харбор/NPC/Boris.md", b"---\ntitle: Boris\ntags: [npc]\n---\nHarbor master."),
        ("Харбор/portrait.txt", &png),
        ("Харбор/Доки/Пирс 9.txt", b"Pier 9 is where the ferry ends."),
        ("bestiary.csv", b"name,hp\nGoblin,7\n"),
        ("stats.csv", b"id,hp\n1,7\n"),
        ("old/sheet.doc", &ole),
        ("model.xyz", b"\x01\x02\x03"),
        ("__MACOSX/Харбор/._Мира.md", b"junk"),
        (".obsidian/app.json", b"{}"),
        ("song.mp3", b"ID3\x03\0\0\0\0\0\0data"),
        ("inner.zip", &inner),
        ("world.json", br#"{"world":{"name":"W"},"entities":[]}"#),
    ])
}

fn class_of(v: &Value, path: &str) -> String {
    item(v, path)["class"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_inventory_counts_every_class_and_folders_aggregate() {
    let t = common::start("ai_inv.db").await;
    let (st, v) = upload(&t, "mixed.zip", mixed_zip()).await;
    assert_eq!(st, 200, "{v}");
    let expect = [
        ("Харбор/Мира.md", "prose"),
        ("Харбор/NPC/Boris.md", "structured"),
        ("Харбор/portrait.txt", "image"),
        ("Харбор/Доки/Пирс 9.txt", "prose"),
        ("bestiary.csv", "structured"),
        ("stats.csv", "unsupported"),
        ("old/sheet.doc", "unsupported"),
        ("model.xyz", "unsupported"),
        ("__MACOSX/Харбор/._Мира.md", "ignored"),
        (".obsidian/app.json", "ignored"),
        ("song.mp3", "audio"),
        ("inner.zip", "archive"),
        ("world.json", "ndexport"),
    ];
    for (p, c) in expect {
        assert_eq!(class_of(&v, p), c, "{p}");
    }
    assert!(item(&v, "old/sheet.doc")["reason"].as_str().unwrap().contains("save it as .docx or PDF"));
    assert_eq!(item(&v, "model.xyz")["reason"], "nd-world cannot read .xyz files");
    assert_eq!(item(&v, "Харбор/portrait.txt")["format"], "png");
    assert_eq!(v["counts"]["files"], 13);
    assert_eq!(v["counts"]["by_class"]["prose"], 2);
    assert_eq!(v["counts"]["by_class"]["ignored"], 2);
    assert_eq!(v["counts"]["by_class"]["unsupported"], 3);
    // folders aggregate: the root holds everything, a folder its descendants
    let folder = |p: &str| v["tree"].as_array().unwrap().iter().find(|f| f["path"] == p).unwrap_or_else(|| panic!("no folder {p}")).clone();
    assert_eq!(folder("")["files"], 13);
    assert_eq!(folder("Харбор")["files"], 4);
    assert_eq!(folder("Харбор/NPC")["files"], 1);
    assert_eq!(folder("Харбор")["classes"]["prose"], 2);
    // no AI is set up: documents are skipped by default, with the reason
    assert_eq!(v["ai_ready"], false);
    assert_eq!(item(&v, "Харбор/Мира.md")["effective"], "skip");
    assert!(item(&v, "Харбор/Мира.md")["default_note"].as_str().unwrap().contains("AI is not set up"));
    // junk is collapsed (skip) with its reason
    assert_eq!(item(&v, ".obsidian/app.json")["effective"], "skip");
    // set up the AI: prose is read by it by default, the rest is still skipped
    common::point_ai_at(&t, "http://127.0.0.1:9");
    let id = v["batch"]["id"].as_i64().unwrap();
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
    assert_eq!(v["ai_ready"], true);
    assert_eq!(item(&v, "Харбор/Мира.md")["effective"], "ai");
    assert_eq!(item(&v, "Харбор/portrait.txt")["effective"], "picture", "a picture is attached to the entity it matches (what matches nothing stays in the archive)");
    assert_eq!(v["counts"]["by_choice"]["ai"], 3, "prose and the note with frontmatter are read by the AI when it is set up");
    assert_eq!(item(&v, "Харбор/NPC/Boris.md")["allowed"], json!(["skip", "structured", "ai"]));
    assert_eq!(item(&v, "inner.zip")["allowed"], json!(["skip", "open"]));
    // nothing was unpacked and nothing was written to the world
    assert_eq!(std::fs::read_dir(tmp_root(&t).join(id.to_string())).unwrap().count(), 1);
    assert_eq!(count(&t, "SELECT COUNT(*) FROM entities WHERE name LIKE '%Мира%'"), 0);
}

#[tokio::test]
async fn folder_choice_applies_to_compatible_children_only() {
    let t = common::start("ai_choices.db").await;
    common::point_ai_at(&t, "http://127.0.0.1:9");
    let (_, v) = upload(&t, "mixed.zip", mixed_zip()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    let url = format!("/api/archive-import/batches/{id}/choices");
    // skip the whole Харбор folder: every class can be skipped
    let (st, v) = call(&t, "POST", &url, Some(json!({"folders": [{"path": "Харбор", "choice": "skip"}]}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["folder_files_changed"], 4);
    assert_eq!(item(&v, "Харбор/Мира.md")["choice"], "skip");
    assert_eq!(item(&v, "Харбор/Мира.md")["effective"], "skip");
    // "ai" on the folder: prose and notes accept it, the picture does not and keeps its choice
    let (_, v) = call(&t, "POST", &url, Some(json!({"folders": [{"path": "Харбор", "choice": "ai"}]}))).await;
    assert_eq!(v["folder_files_changed"], 3, "{v}");
    assert_eq!(v["folder_files_skipped"], 1);
    assert_eq!(item(&v, "Харбор/Мира.md")["effective"], "ai");
    assert_eq!(item(&v, "Харбор/NPC/Boris.md")["effective"], "ai");
    assert_eq!(item(&v, "Харбор/portrait.txt")["choice"], "skip", "the picture kept the earlier choice");
    // one file back to its default, one explicitly skipped
    let idx_boris = item(&v, "Харбор/NPC/Boris.md")["idx"].as_i64().unwrap();
    let idx_mira = item(&v, "Харбор/Мира.md")["idx"].as_i64().unwrap();
    let (_, v) = call(&t, "POST", &url, Some(json!({"items": [{"idx": idx_boris, "choice": "default"}, {"idx": idx_mira, "choice": "skip"}]}))).await;
    assert_eq!(item(&v, "Харбор/NPC/Boris.md")["choice"], "");
    assert_eq!(item(&v, "Харбор/NPC/Boris.md")["effective"], "ai", "a note with frontmatter is read by the AI by default when it is set up");
    assert_eq!(item(&v, "Харбор/Мира.md")["effective"], "skip");
    // refused: a choice the class does not allow, one that is not a choice, one that exists later, an unknown file
    let idx_png = item(&v, "Харбор/portrait.txt")["idx"].as_i64().unwrap();
    for (idx, choice, want) in [(idx_png, "ai", 400), (idx_png, "clip", 400), (idx_mira, "delete", 400), (9999, "skip", 404)] {
        let (st, r) = call(&t, "POST", &url, Some(json!({"items": [{"idx": idx, "choice": choice}]}))).await;
        assert_eq!(st, want, "{choice}: {r}");
    }
    let (_, r) = call(&t, "POST", &url, Some(json!({"items": [{"idx": idx_png, "choice": "clip"}]}))).await;
    assert!(r["detail"].as_str().unwrap().contains("not available in this version"), "{r}");
    // an archive inside may be opened; nothing else may
    let idx_inner = item(&v, "inner.zip")["idx"].as_i64().unwrap();
    assert_eq!(call(&t, "POST", &url, Some(json!({"items": [{"idx": idx_inner, "choice": "open"}]}))).await.0, 200);
    // after the import started the choices are closed
    db(&t).execute("UPDATE archive_imports SET status='extracting' WHERE id=?1", [id]).unwrap();
    assert_eq!(call(&t, "POST", &url, Some(json!({"items": []}))).await.0, 409);
}

#[tokio::test]
async fn the_estimate_is_rough_and_uses_the_default_when_no_history() {
    let t = common::start("ai_est.db").await;
    common::point_ai_at(&t, "http://127.0.0.1:9");
    let big = "Captain Mira commands the Gull from Pier 9 and she distrusts the harbor master. ".repeat(2500); // about 200 KB
    let (_, v) = upload(&t, "notes.zip", zip_of(&[("big.md", big.as_bytes()), ("small.txt", b"Pier 9 is where the ferry ends."), ("pic.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx")])).await;
    let e = &v["estimate"];
    assert_eq!(e["est_is_rough"], true);
    assert_eq!(e["ai_files"], 2);
    assert_eq!(e["per_part_seconds"], 120, "no history: two minutes a part");
    let parts = e["parts"].as_i64().unwrap();
    assert!(parts >= 5, "200 KB of text is several parts of a 16K window: {e}");
    assert_eq!(e["est_seconds"].as_i64().unwrap(), parts * 120);
    assert_eq!(e["too_large"], false);
    // choosing only the small file shrinks it
    let id = v["batch"]["id"].as_i64().unwrap();
    let big_idx = item(&v, "big.md")["idx"].as_i64().unwrap();
    let (_, v) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/choices"), Some(json!({"items": [{"idx": big_idx, "choice": "skip"}]}))).await;
    assert_eq!((v["estimate"]["ai_files"].as_i64(), v["estimate"]["parts"].as_i64()), (Some(1), Some(1)));
    // more text than the job cap: said plainly
    discard_all(&t).await;
    // text that does not compress to nothing (a repeated word would trip the zip-bomb ratio)
    let mut x: u64 = 88172645463325252;
    let huge: String = (0..260_000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; format!("{:04x} ", x & 0xffff) }).collect();
    let (_, v) = upload(&t, "huge.zip", zip_of(&[("huge.md", huge.as_bytes())])).await;
    assert_eq!(v["estimate"]["too_large"], true);
    assert!(v["estimate"]["warning"].as_str().unwrap().contains("too large for one import"), "{v}");
}

// ── where the dialog is offered ──────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_pages_offer_the_dialog_to_the_gm_only_and_its_scripts_are_served() {
    let t = common::start("ai_pages.db").await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    let (st, _, import) = common::send(&t.app, "GET", "/import", &t.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 200);
    assert!(import.contains("data-archive-import") && import.contains("/static/js/archive-import.js") && import.contains("/static/js/archive-import-core.js"), "the Import page has the card and the scripts");
    assert!(import.contains("chunked-upload.js") && import.contains("doc-import.js"), "and what the dialog hands over to");
    let (st, _, list) = common::send(&t.app, "GET", "/kind/character", &t.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 200);
    assert!(list.contains("data-archive-import") && list.contains("Import from archive"), "the Entities list has the button for the GM");
    let (_, _, plist) = common::send(&t.app, "GET", "/kind/character", &player, None, &[]).await;
    assert!(!plist.contains("data-archive-import") && !plist.contains("archive-import.js"), "a player sees neither the button nor the script");
    for js in ["/static/js/archive-import.js", "/static/js/archive-import-core.js"] {
        let (st, _, body) = common::send(&t.app, "GET", js, "", None, &[]).await;
        assert_eq!(st.as_u16(), 200, "{js}");
        assert!(body.contains("ndArchiveImport"), "{js}");
    }
}
