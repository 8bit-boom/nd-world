//! Starting an archive import (docs/IMPORT_PLAN.md IM-09): the chosen files are unpacked into the private folder, read into text, and handed to a document
//! import job linked to the batch; one file that cannot be read fails alone; inner archives are opened one level deep; nothing reaches the world before
//! Apply; GM only. The model is a mock Studio.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

// ── the mock Studio (a copy of the small block in doc_import.rs) ─────────────────────────────────────────────────────

type Handler = Arc<dyn Fn(usize, &str) -> String + Send + Sync>;

#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    handler: Handler,
}

fn user_text(v: &Value) -> String {
    v["messages"].as_array().and_then(|m| m.iter().rev().find(|x| x["role"] == "user")).and_then(|m| m["content"].as_str()).unwrap_or("").to_string()
}

fn router(s: Studio) -> axum::Router {
    axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let s = s.clone();
        async move {
            let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply(404, json!({"data": []}));
            }
            let body = to_bytes(req.into_body(), 8 << 20).await.unwrap();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let n = {
                let mut seen = s.seen.lock().unwrap();
                seen.push(v.clone());
                seen.len()
            };
            let content = (s.handler)(n, &user_text(&v));
            reply(200, json!({"choices": [{"message": {"content": content}, "finish_reason": "stop"}]}))
        }
    }))
}

async fn world(db: &str, handler: impl Fn(usize, &str) -> String + Send + Sync + 'static) -> (common::TestApp, Studio) {
    let studio = Studio { seen: Default::default(), handler: Arc::new(handler) };
    let url = common::mock_studio(router(studio.clone())).await;
    let t = common::start(db).await;
    common::point_ai_at(&t, &url);
    (t, studio)
}

/// Answers every part with the entities whose trigger word the part contains.
fn by_words(table: Vec<(&'static str, Value)>) -> impl Fn(usize, &str) -> String + Send + Sync + 'static {
    move |_, user| {
        let doc = user.split("DOCUMENT PART").nth(1).unwrap_or(user);
        let list: Vec<Value> = table.iter().filter(|(w, _)| doc.contains(w)).map(|(_, e)| e.clone()).collect();
        json!({"entities": list}).to_string()
    }
}

fn mira() -> Value {
    json!({"name": "Captain Mira", "kind": "character", "subtype": "NPC", "summary": "Commands the Gull.", "body": "Captain Mira commands the ship Gull from Pier 9.", "tags": ["ship"], "quote": "Captain Mira commands the ship Gull", "confidence": "high"})
}

fn pier() -> Value {
    json!({"name": "Pier 9", "kind": "location", "summary": "Where the ferry ends.", "body": "Pier 9 is where the ferry ends and the gulls begin.", "quote": "Pier 9 is where the ferry ends", "confidence": "medium"})
}

fn pdf(pages: &[&str]) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Document, Object, Stream};
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let font_id = doc.add_object(dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"});
    let resources_id = doc.add_object(dictionary! {"Font" => dictionary! {"F1" => font_id}});
    let mut kids: Vec<Object> = vec![];
    for text in pages {
        let mut ops = vec![Operation::new("BT", vec![]), Operation::new("Tf", vec!["F1".into(), 12.into()]), Operation::new("Td", vec![50.into(), 700.into()])];
        if !text.is_empty() {
            ops.push(Operation::new("Tj", vec![Object::string_literal(*text)]));
        }
        ops.push(Operation::new("ET", vec![]));
        let content_id = doc.add_object(Stream::new(dictionary! {}, Content { operations: ops }.encode().unwrap()));
        kids.push(doc.add_object(dictionary! {"Type" => "Page", "Parent" => pages_id, "Contents" => content_id}).into());
    }
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type" => "Pages", "Kids" => kids, "Count" => pages.len() as i64, "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()]}));
    let catalog_id = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages_id});
    doc.trailer.set("Root", catalog_id);
    let mut buf = Vec::new();
    doc.save_to(&mut buf).unwrap();
    buf
}

// ── requests ─────────────────────────────────────────────────────────────────────────────────────────────────────────

async fn upload_as(t: &common::TestApp, cookie: &str, name: &str, bytes: Vec<u8>) -> (u16, Value) {
    let req = Request::builder().method("POST").uri(format!("/api/archive-import/uploads?name={}", name.replace(' ', "%20")))
        .header(header::COOKIE, cookie).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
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

fn item<'a>(v: &'a Value, path: &str) -> &'a Value {
    v["items"].as_array().unwrap().iter().find(|i| i["path"] == path).unwrap_or_else(|| panic!("no item {path} in {}", v["items"]))
}

fn bpath(id: i64, tail: &str) -> String {
    format!("/api/archive-import/batches/{id}{tail}")
}

/// Wait until the batch leaves `extracting`.
async fn settle(t: &common::TestApp, id: i64) -> Value {
    for _ in 0..400 {
        let (st, v) = call(t, "GET", &bpath(id, ""), None).await;
        assert_eq!(st, 200, "{v}");
        if v["batch"]["status"] != "extracting" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("batch {id} never left extracting");
}

async fn wait_job(t: &common::TestApp, jid: i64) -> Value {
    for _ in 0..400 {
        let (_, v) = call(t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("job {jid} never finished");
}

async fn start(t: &common::TestApp, id: i64, options: Value) -> (u16, Value) {
    call(t, "POST", &bpath(id, "/start"), Some(json!({"options": options}))).await
}

const NOTES_MD: &str = "# Harbor\nThe harbor town of Gullhaven.\n\n## Crew\nCaptain Mira commands the ship Gull from Pier 9. She distrusts the harbor master.\n";

fn vault() -> Vec<u8> {
    zip_of(&[
        ("Харбор/notes.md", NOTES_MD.as_bytes()),
        ("Харбор/docks.txt", b"Pier 9 is where the ferry ends and the gulls begin. Nobody sails past the lighthouse after dark."),
        ("book.pdf", &pdf(&["Captain Mira commands the ship Gull from Pier 9 in the harbor.", "The harbor master distrusts everybody who arrives without a flag."])),
        ("pic.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx"),
        (".obsidian/app.json", b"{}"),
    ])
}

// ── tests ────────────────────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn players_get_403_and_nobody_signed_in_gets_401() {
    let (t, _) = world("ais_gm.db", by_words(vec![])).await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    for p in ["/api/archive-import/batches/1/start", "/api/archive-import/batches/1/cancel", "/api/archive-import/batches/1/continue"] {
        let (st, _, text) = common::send(&t.app, "POST", p, &player, Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 403, "{p}: {text}");
        let (st, _, text) = common::send(&t.app, "POST", p, "", Some(json!({})), &[]).await;
        assert_eq!(st.as_u16(), 401, "{p}: {text}");
    }
}

#[tokio::test]
async fn prose_files_become_a_doc_import_job_linked_to_the_batch() {
    let (t, studio) = world("ais_job.db", by_words(vec![("Captain Mira", mira()), ("Pier 9", pier())])).await;
    let (st, v) = upload(&t, "vault.zip", vault()).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(item(&v, "Харбор/notes.md")["effective"], "ai");
    assert_eq!(item(&v, "pic.png")["effective"], "picture");
    let (st, v) = start(&t, id, json!({"default_kind": "note", "tags": ["vault"]})).await;
    assert_eq!(st, 200, "{v}");
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    assert!(jid > 0);
    for p in ["Харбор/notes.md", "Харбор/docks.txt", "book.pdf"] {
        assert_eq!(item(&v, p)["status"], "extracted", "{p}: {}", item(&v, p));
        assert!(item(&v, p)["note"].is_string());
    }
    assert_eq!(item(&v, "pic.png")["status"], "listed", "what was not chosen is untouched");
    // the job knows its batch and holds the three documents (no ten-file cap, no upload route used)
    assert_eq!(count(&t, &format!("SELECT batch_id FROM doc_import_jobs WHERE id={jid}")), id);
    assert_eq!(count(&t, &format!("SELECT COUNT(*) FROM doc_import_files WHERE job_id={jid}")), 3);
    let names: Vec<String> = db(&t).prepare(&format!("SELECT name FROM doc_import_files WHERE job_id={jid} ORDER BY id")).unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert!(names.contains(&"Харбор/notes.md".to_string()) && names.contains(&"book.pdf".to_string()), "{names:?}");
    // the unpacked members are gone (their text is staged for the job), the private folder only holds the archive
    let left: Vec<String> = std::fs::read_dir(tmp_root(&t).join(id.to_string())).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(left, vec!["archive.bin"]);
    // the job reads, and the proposals appear in the usual review
    let job = wait_job(&t, jid).await;
    assert_eq!(job["status"], "done", "{job}");
    let names: Vec<&str> = job["review"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"Captain Mira") && names.contains(&"Pier 9"), "{names:?}");
    assert!(!studio.seen.lock().unwrap().is_empty());
    // nothing is written to the world before Apply
    assert_eq!(count(&t, "SELECT COUNT(*) FROM entities WHERE name IN ('Captain Mira','Pier 9')"), 0);
    // apply with the usual route: the batch finishes with it and its folder goes
    let rows: Vec<Value> = job["review"].as_array().unwrap().iter().map(|r| {
        let mut r = r.clone();
        r["include"] = r["tick"].clone();
        r["action"] = r["decision"]["action"].clone();
        r["target_id"] = r["decision"]["target_id"].clone();
        r
    }).collect();
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    assert!(count(&t, "SELECT COUNT(*) FROM entities WHERE name IN ('Captain Mira','Pier 9')") >= 1);
    let (_, v) = call(&t, "GET", &bpath(id, ""), None).await;
    assert_eq!(v["batch"]["status"], "applied", "{}", v["batch"]);
    assert!(!tmp_root(&t).join(id.to_string()).exists(), "an applied batch has no use for its private folder");
    // and a new upload is possible again
    assert_eq!(upload(&t, "next.zip", zip_of(&[("a.md", b"x")])).await.0, 200);
}

#[tokio::test]
async fn a_scanned_pdf_fails_alone_and_the_rest_goes_on() {
    let (t, _) = world("ais_scan.db", by_words(vec![("Pier 9", pier())])).await;
    let z = zip_of(&[("scan.pdf", &pdf(&["", ""])), ("old.txt", b"Pier 9 is where the ferry ends and the gulls begin to cry loudly at night.")]);
    let (_, v) = upload(&t, "mixed.zip", z).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let scan = item(&v, "scan.pdf");
    assert_eq!(scan["status"], "failed");
    assert!(scan["note"].as_str().unwrap().to_lowercase().contains("text"), "{scan}");
    assert_eq!(item(&v, "old.txt")["status"], "extracted");
    assert_eq!(count(&t, &format!("SELECT COUNT(*) FROM doc_import_files WHERE job_id={}", v["batch"]["doc_job_id"])), 1);
}

#[tokio::test]
async fn when_nothing_can_be_read_the_batch_ends_in_error_with_the_first_reason() {
    let (t, _) = world("ais_allfail.db", by_words(vec![])).await;
    let (_, v) = upload(&t, "scans.zip", zip_of(&[("a.pdf", &pdf(&[""])), ("b.pdf", &pdf(&[""]))])).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "error");
    assert!(v["batch"]["error"].as_str().unwrap().contains("None of the chosen files could be read"), "{}", v["batch"]);
    // the error is not a dead end: it can be discarded and the next upload goes
    assert_eq!(call(&t, "POST", &bpath(id, "/discard"), Some(json!({}))).await.0, 200);
    assert_eq!(upload(&t, "next.zip", zip_of(&[("a.md", b"x")])).await.0, 200);
}

#[tokio::test]
async fn start_needs_the_ai_and_a_choice_and_only_once() {
    let t = common::start("ais_needs.db").await;
    let (_, v) = upload(&t, "vault.zip", vault()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    // no AI set up: prose is skipped by default, so there is nothing chosen
    let (st, v) = start(&t, id, json!({})).await;
    assert_eq!(st, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Choose at least one file"), "{v}");
    // choosing the AI for a file while it is not set up
    let (_, b) = call(&t, "GET", &bpath(id, ""), None).await;
    let idx = item(&b, "Харбор/notes.md")["idx"].as_i64().unwrap();
    assert_eq!(call(&t, "POST", &bpath(id, "/choices"), Some(json!({"items": [{"idx": idx, "choice": "ai"}]}))).await.0, 200);
    let (st, v) = start(&t, id, json!({})).await;
    assert_eq!(st, 400, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("The AI is not set up"), "{v}");
    assert_eq!(call(&t, "POST", "/api/archive-import/batches/9999/start", Some(json!({}))).await.0, 404);
    // continue only for an interrupted or failed batch
    assert_eq!(call(&t, "POST", &bpath(id, "/continue"), Some(json!({}))).await.0, 409);
    common::point_ai_at(&t, "http://127.0.0.1:9");
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let again = start(&t, id, json!({})).await;
    assert_eq!(again.0, 409, "{}", again.1);
}

#[tokio::test]
async fn a_restart_marks_the_batch_interrupted_and_continue_finishes() {
    let (t, _) = world("ais_restart.db", by_words(vec![("Pier 9", pier())])).await;
    let (_, v) = upload(&t, "vault.zip", vault()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    // what a restart finds: a batch that was unpacking
    db(&t).execute("UPDATE archive_imports SET status='extracting' WHERE id=?1", [id]).unwrap();
    nd_gateway::archive_import::store::sweep(&t.cfg, &db(&t));
    let (_, v) = call(&t, "GET", &bpath(id, ""), None).await;
    assert_eq!(v["batch"]["status"], "interrupted", "{}", v["batch"]);
    assert!(tmp_root(&t).join(id.to_string()).join("archive.bin").exists(), "an interrupted batch keeps its archive so Continue works");
    // continue (the options chosen at the start are used; none were stored, so the defaults)
    let (st, _) = call(&t, "POST", &bpath(id, "/continue"), Some(json!({}))).await;
    assert_eq!(st, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    assert_eq!(item(&v, "book.pdf")["status"], "extracted");
}

#[tokio::test]
async fn discard_deletes_the_private_folder_and_staged_text() {
    let (t, _) = world("ais_discard.db", by_words(vec![])).await;
    let (_, v) = upload(&t, "vault.zip", vault()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    // text staged for a job that was never started (what an interrupted run leaves)
    let c = db(&t);
    c.execute("INSERT INTO doc_import_files (world_id, user_id, name, format, size, chars, segments_json, created_at) VALUES (1, 1, 'Харбор/notes.md', 'md', 10, 10, '[]', strftime('%s','now'))", []).unwrap();
    let fid = c.last_insert_rowid();
    c.execute("UPDATE archive_import_items SET doc_file_id=?1, status='extracted' WHERE batch_id=?2 AND path='Харбор/notes.md'", rusqlite::params![fid, id]).unwrap();
    c.execute("UPDATE archive_imports SET status='interrupted' WHERE id=?1", [id]).unwrap();
    drop(c);
    assert!(tmp_root(&t).join(id.to_string()).exists());
    assert_eq!(call(&t, "POST", &bpath(id, "/discard"), Some(json!({}))).await.0, 200);
    assert!(!tmp_root(&t).join(id.to_string()).exists());
    assert_eq!(count(&t, "SELECT COUNT(*) FROM doc_import_files"), 0, "the staged text is deleted with it");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_import_items"), 0);
    assert_eq!(count(&t, "SELECT COUNT(*) FROM archive_imports"), 0);
}

#[tokio::test]
async fn a_batch_whose_archive_is_gone_ends_in_error() {
    let (t, _) = world("ais_gone.db", by_words(vec![])).await;
    let (_, v) = upload(&t, "vault.zip", vault()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    std::fs::remove_file(tmp_root(&t).join(id.to_string()).join("archive.bin")).unwrap();
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "error");
    assert!(v["batch"]["error"].as_str().unwrap().contains("Upload it again"), "{}", v["batch"]);
}

#[tokio::test]
async fn the_job_cap_is_said_plainly_and_nothing_is_started() {
    let (t, _) = world("ais_cap.db", by_words(vec![])).await;
    // four documents of about 400,000 characters each: more than the 1,200,000 one job takes (and none compresses to nothing)
    let mut x: u64 = 88172645463325252;
    let mut text = |_: usize| -> String { (0..80_000).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; format!("{:04x} ", x & 0xffff) }).collect() };
    let docs: Vec<String> = (0..4).map(&mut text).collect();
    let (_, v) = upload(&t, "huge.zip", zip_of(&[("a.md", docs[0].as_bytes()), ("b.md", docs[1].as_bytes()), ("c.md", docs[2].as_bytes()), ("d.md", docs[3].as_bytes())])).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "error", "{}", v["batch"]);
    assert!(v["batch"]["error"].as_str().unwrap().contains("limit for one import"), "{}", v["batch"]);
    assert_eq!(count(&t, "SELECT COUNT(*) FROM doc_import_jobs"), 0);
}

#[tokio::test]
async fn a_lying_header_fails_that_file_alone() {
    let (t, _) = world("ais_lie.db", by_words(vec![("Pier 9", pier())])).await;
    // a deflated entry whose size field is patched down: it holds more than it says
    let body = "Captain Mira commands the ship Gull from Pier 9 and watches the harbor. ".repeat(40);
    let mut z = zip_of(&[("liar.txt", body.as_bytes()), ("honest.txt", b"Pier 9 is where the ferry ends and the gulls begin to cry loudly.")]);
    let size = (body.len() as u32).to_le_bytes();
    let mut patched = 0;
    for i in 0..z.len() - 4 {
        if z[i..i + 4] == size {
            z[i..i + 4].copy_from_slice(&50u32.to_le_bytes());
            patched += 1;
        }
    }
    assert!(patched >= 1, "the size field was found");
    let (st, v) = upload(&t, "liar.zip", z).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let liar = item(&v, "liar.txt");
    assert_eq!(liar["status"], "failed", "{liar}");
    assert!(!liar["note"].as_str().unwrap().is_empty());
    assert_eq!(item(&v, "honest.txt")["status"], "extracted");
}

#[tokio::test]
async fn a_7z_vault_goes_through_the_same_job() {
    let (t, _) = world("ais_7z.db", by_words(vec![("Captain Mira", mira())])).await;
    let z = seven_solid(&[("Харбор/notes.md", NOTES_MD.as_bytes()), ("Харбор/docks.txt", b"Pier 9 is where the ferry ends."), ("pic.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx")]);
    let (st, v) = upload(&t, "vault.7z", z).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    let idx = item(&v, "Харбор/docks.txt")["idx"].as_i64().unwrap();
    assert_eq!(call(&t, "POST", &bpath(id, "/choices"), Some(json!({"items": [{"idx": idx, "choice": "skip"}]}))).await.0, 200);
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    assert_eq!(item(&v, "Харбор/notes.md")["status"], "extracted");
    assert_eq!(item(&v, "Харбор/docks.txt")["status"], "listed");
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    assert_eq!(count(&t, &format!("SELECT COUNT(*) FROM doc_import_files WHERE job_id={jid}")), 1);
}

#[tokio::test]
async fn an_inner_archive_is_opened_one_level_deep() {
    let (t, _) = world("ais_nested.db", by_words(vec![("Pier 9", pier())])).await;
    let deeper = zip_of(&[("never.md", b"too deep")]);
    let inner = zip_of(&[("deep/Пирс.md", "Pier 9 is where the ferry ends and the gulls begin.".as_bytes()), ("deeper.zip", &deeper), (".DS_Store", b"x")]);
    let (_, v) = upload(&t, "outer.zip", zip_of(&[("readme.txt", b"Top level notes about the harbor and its gulls."), ("inner.zip", &inner)])).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    assert_eq!(item(&v, "inner.zip")["class"], "archive");
    let idx = item(&v, "inner.zip")["idx"].as_i64().unwrap();
    assert_eq!(call(&t, "POST", &bpath(id, "/choices"), Some(json!({"items": [{"idx": idx, "choice": "open"}]}))).await.0, 200);
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    // opening goes back to the listing with the inner files as new items
    assert_eq!(v["batch"]["status"], "listed", "{}", v["batch"]);
    assert!(v["batch"]["note"].as_str().unwrap().contains("Opened 1 inner archive"), "{}", v["batch"]);
    assert_eq!(item(&v, "inner.zip")["status"], "opened");
    let deep = item(&v, "deep/Пирс.md");
    assert_eq!(deep["parent_idx"].as_i64().unwrap(), idx);
    assert_eq!(deep["class"], "prose");
    assert_eq!(item(&v, "deeper.zip")["class"], "archive");
    assert_eq!(item(&v, "deeper.zip")["allowed"], json!(["skip"]), "depth is one");
    assert!(item(&v, "deeper.zip")["default_note"].as_str().unwrap().contains("not opened"));
    let didx = item(&v, "deeper.zip")["idx"].as_i64().unwrap();
    let (st, e) = call(&t, "POST", &bpath(id, "/choices"), Some(json!({"items": [{"idx": didx, "choice": "open"}]}))).await;
    assert_eq!(st, 400, "{e}");
}

#[tokio::test]
async fn files_of_an_inner_archive_are_read_by_the_job() {
    let (t, _) = world("ais_nested2.db", by_words(vec![("Pier 9", pier())])).await;
    let inner = zip_of(&[("deep/Пирс.md", "Pier 9 is where the ferry ends and the gulls begin.".as_bytes())]);
    let (_, v) = upload(&t, "outer.zip", zip_of(&[("readme.txt", b"Top level notes about the harbor and its gulls."), ("inner.zip", &inner)])).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    let idx = item(&v, "inner.zip")["idx"].as_i64().unwrap();
    call(&t, "POST", &bpath(id, "/choices"), Some(json!({"items": [{"idx": idx, "choice": "open"}]}))).await;
    start(&t, id, json!({})).await;
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "listed");
    // the batch is "listed" again: the GM may start (the inner archive is opened already and is not opened twice)
    let (st, r) = start(&t, id, json!({})).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    assert_eq!(item(&v, "readme.txt")["status"], "extracted");
    assert_eq!(item(&v, "deep/Пирс.md")["status"], "extracted");
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    assert_eq!(count(&t, &format!("SELECT COUNT(*) FROM doc_import_files WHERE job_id={jid}")), 2);
    let job = wait_job(&t, jid).await;
    let names: Vec<&str> = job["review"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert!(names.contains(&"Pier 9"), "{names:?}");
}

#[tokio::test]
async fn only_twenty_inner_archives_are_opened_and_a_non_archive_is_refused() {
    let t = common::start("ais_nested_cap.db").await;
    common::point_ai_at(&t, "http://127.0.0.1:9");
    let inner = zip_of(&[("a.md", b"x")]);
    let names: Vec<String> = (0..21).map(|i| format!("in{i}.zip")).collect();
    let mut entries: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), inner.as_slice())).collect();
    entries.insert(0, ("fake.zip", b"this is only text named like a zip file"));
    let (_, v) = upload(&t, "outer.zip", zip_of(&entries)).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    let all: Vec<Value> = v["items"].as_array().unwrap().iter().filter(|i| i["class"] == "archive").map(|i| json!({"idx": i["idx"], "choice": "open"})).collect();
    assert_eq!(all.len(), 22, "21 real archives and the fake one, all named like archives");
    assert_eq!(call(&t, "POST", &bpath(id, "/choices"), Some(json!({"items": all}))).await.0, 200);
    assert_eq!(start(&t, id, json!({})).await.0, 200);
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "listed", "{}", v["batch"]);
    let opened = v["items"].as_array().unwrap().iter().filter(|i| i["status"] == "opened").count();
    let failed: Vec<&Value> = v["items"].as_array().unwrap().iter().filter(|i| i["status"] == "failed").collect();
    assert_eq!(opened, 20);
    assert_eq!(failed.len(), 2, "{failed:?}");
    let notes: Vec<&str> = failed.iter().map(|f| f["note"].as_str().unwrap()).collect();
    assert!(notes.iter().any(|n| n.contains("At most 20 inner archives")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("not an archive nd-world can open")), "{notes:?}");
}

#[tokio::test]
async fn the_heading_split_without_ai_works_on_an_archive_batch_and_never_calls_the_model() {
    let (t, studio) = world("ais_headings.db", by_words(vec![])).await;
    let (_, v) = upload(&t, "vault.zip", vault()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    let (st, v) = start(&t, id, json!({"split": "heading_noai", "heading_level": 2, "default_kind": "note"})).await;
    assert_eq!(st, 200, "{v}");
    let v = settle(&t, id).await;
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let job = wait_job(&t, jid).await;
    assert_eq!(job["status"], "done", "{job}");
    let names: Vec<&str> = job["review"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Crew"], "{job}");
    assert!(job["note"].as_str().unwrap().contains("no heading with text"), "the files without headings are named: {job}");
    assert_eq!(job["review"][0]["source"]["path"], "Харбор/notes.md");
    assert!(studio.seen.lock().unwrap().is_empty());
}

// ── IM-25: pictures inside a .docx ──────────────────────────────────────────────────────────────────────────────────

fn png_bytes(shade: u8) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 30, 30]));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

/// A Word file: `blocks` are (style, text) paragraphs; a text starting with `@` is a paragraph holding the picture `rIdN` instead.
fn docx_with_pictures(blocks: &[(&str, &str)], pics: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write;
    let mut buf = Vec::new();
    {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
        let o = zip::write::SimpleFileOptions::default();
        let mut xml = String::from("<?xml version=\"1.0\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><w:body>");
        for (style, text) in blocks {
            if let Some(rid) = text.strip_prefix('@') {
                xml.push_str(&format!("<w:p><w:r><w:drawing><a:graphic><a:graphicData><a:blip r:embed=\"{rid}\"/></a:graphicData></a:graphic></w:drawing></w:r></w:p>"));
            } else {
                let ppr = if style.is_empty() { String::new() } else { format!("<w:pPr><w:pStyle w:val=\"{style}\"/></w:pPr>") };
                xml.push_str(&format!("<w:p>{ppr}<w:r><w:t>{text}</w:t></w:r></w:p>"));
            }
        }
        xml.push_str("</w:body></w:document>");
        z.start_file("word/document.xml", o).unwrap();
        z.write_all(xml.as_bytes()).unwrap();
        let mut rels = String::from("<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
        for (rid, _) in pics {
            rels.push_str(&format!("<Relationship Id=\"{rid}\" Type=\"image\" Target=\"media/{rid}.png\"/>"));
        }
        rels.push_str("</Relationships>");
        z.start_file("word/_rels/document.xml.rels", o).unwrap();
        z.write_all(rels.as_bytes()).unwrap();
        for (rid, bytes) in pics {
            z.start_file(format!("word/media/{rid}.png"), o).unwrap();
            z.write_all(bytes).unwrap();
        }
        z.finish().unwrap();
    }
    buf
}

#[tokio::test]
async fn a_docx_picture_under_a_heading_attaches_to_that_entity() {
    let (t, studio) = world("ais_docx_picture.db", by_words(vec![])).await;
    let docx = docx_with_pictures(
        &[("Heading1", "Harbor"), ("Heading2", "Mira"), ("", "Captain of the Gull."), ("Heading2", "Pier 9"), ("", "Where the ferry ends."), ("", "@rId7"), ("Heading2", "Lighthouse"), ("", "Dark after dusk.")],
        &[("rId7", png_bytes(210))],
    );
    let (_, v) = upload(&t, "book.zip", zip_of(&[("Харбор/book.docx", &docx)])).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    let (st, v) = start(&t, id, json!({"split": "heading_noai", "heading_level": 2, "default_kind": "note"})).await;
    assert_eq!(st, 200, "{v}");
    let v = settle(&t, id).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let job = wait_job(&t, jid).await;
    let rows = job["review"].as_array().unwrap();
    let by = |n: &str| rows.iter().find(|r| r["name"] == n).unwrap_or_else(|| panic!("no row {n}: {job}")).clone();
    assert_eq!(by("Pier 9")["media"].as_array().unwrap().len(), 1, "{job}");
    assert_eq!(by("Pier 9")["media"][0]["how"], "document");
    assert!(by("Mira")["media"].as_array().unwrap().is_empty() && by("Lighthouse")["media"].as_array().unwrap().is_empty(), "only the section the picture sits in");
    let payload: Vec<Value> = rows.iter().map(|r| { let mut r = r.clone(); r["include"] = r["tick"].clone(); r["action"] = r["decision"]["action"].clone(); r["target_id"] = r["decision"]["target_id"].clone(); r }).collect();
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": payload}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!((a["media"]["portraits"].as_i64(), a["media"]["pictures"].as_i64()), (Some(0), Some(1)), "a Media picture, never the portrait: {a}");
    let c = db(&t);
    let (img, media): (Option<String>, String) = c.query_row("SELECT image_url, COALESCE(media_images_json,'[]') FROM entities WHERE name='Pier 9'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(img.unwrap_or_default().is_empty());
    let list: Value = serde_json::from_str(&media).unwrap();
    assert_eq!((list.as_array().unwrap().len(), &list[0]["visible"]), (1, &json!(false)), "hidden from players: {media}");
    assert!(studio.seen.lock().unwrap().is_empty(), "no model was asked");
    // Undo takes the picture back
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["media_removed"], 1, "{u}");
}
