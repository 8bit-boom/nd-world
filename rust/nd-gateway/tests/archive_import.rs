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
    assert_eq!(item(&v, "ok.md")["class"], "");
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
    assert_eq!(o["formats"], json!([".zip", ".7z"]));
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
