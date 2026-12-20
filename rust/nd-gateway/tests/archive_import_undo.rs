//! The batch report and undo per file (docs/IMPORT_PLAN.md IM-17): every file says what became of it; one file's entries can be taken back while the rest
//! stays; everything an apply attached or recorded goes with them.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};

fn png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30]));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

use tower::ServiceExt;

async fn upload(t: &common::TestApp, name: &str, bytes: Vec<u8>) -> i64 {
    let req = Request::builder().method("POST").uri(format!("/api/archive-import/uploads?name={name}")).header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap();
    v["batch"]["id"].as_i64().unwrap_or_else(|| panic!("{v}"))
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

async fn settle(t: &common::TestApp, id: i64) -> Value {
    for _ in 0..400 {
        let (_, v) = call(t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
        if v["batch"]["status"] != "extracting" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("never left extracting");
}

/// Upload, start, wait for the review; returns (batch id, job id, the job as the page reads it).
async fn review(t: &common::TestApp, name: &str, zip: Vec<u8>) -> (i64, i64, Value) {
    let bid = upload(t, name, zip).await;
    let (st, r) = call(t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"default_kind": "note"}}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(t, bid).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    (bid, jid, job)
}

fn rows_of(job: &Value) -> Vec<Value> {
    job["review"].as_array().unwrap().iter().map(|r| {
        let mut r = r.clone();
        r["include"] = r["tick"].clone();
        r["action"] = r["decision"]["action"].clone();
        r["target_id"] = r["decision"]["target_id"].clone();
        r
    }).collect()
}

fn vault() -> Vec<u8> {
    zip_of(&[
        ("Cast/Мира.md", "---\ntype: npc\nlocation: \"[[Pier 9]]\"\n---\nCaptain of the Gull.\n".as_bytes()),
        ("Places/Pier 9.md", "---\ntype: location\n---\nWhere [[Мира]] docks.\n".as_bytes()),
        ("Cast/Скип.md", "---\ntype: npc\n---\nWill be unticked.\n".as_bytes()),
        ("art/Мира.png", &png()),
        ("art/stray.png", &png()),
        ("stats.csv", b"colour,size\nred,1\n"),
        ("model.xyz", b"???"),
        (".obsidian/app.json", b"{}"),
    ])
}

fn file<'a>(v: &'a Value, path: &str) -> &'a Value {
    v["batch_report"]["files"].as_array().unwrap().iter().find(|f| f["path"] == path).unwrap_or_else(|| panic!("no file {path} in the report"))
}

async fn report(t: &common::TestApp, bid: i64) -> Value {
    let (_, v) = call(t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    json!({"batch_report": v["report"].clone(), "items": v["items"].clone(), "batch": v["batch"].clone()})
}

#[tokio::test]
async fn the_report_lists_skipped_and_failed_files_with_reasons() {
    let t = common::start("ais_report.db").await;
    let c = db(&t);
    let (bid, jid, job) = review(&t, "v.zip", vault()).await;
    // before the apply: what waits for the review
    let r = report(&t, bid).await;
    assert_eq!(file(&r, "Cast/Мира.md")["status"], "waiting");
    assert_eq!(file(&r, "stats.csv")["status"], "skipped");
    assert!(file(&r, "stats.csv")["why"].as_str().unwrap().contains("no name column"));
    assert!(file(&r, "model.xyz")["why"].as_str().unwrap().contains(".xyz"));
    assert_eq!(file(&r, ".obsidian/app.json")["status"], "skipped");
    // a file that failed to unpack says why
    c.execute("UPDATE archive_import_items SET status='failed', note='The file is damaged' WHERE path='art/stray.png'", []).unwrap();
    // untick one note
    let mut rows = rows_of(&job);
    for row in rows.iter_mut() {
        if row["name"] == "Скип" {
            row["include"] = json!(false);
        }
    }
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    let r = report(&t, bid).await;
    assert_eq!(file(&r, "Cast/Мира.md")["status"], "imported");
    assert_eq!(file(&r, "Cast/Мира.md")["entities"][0]["action"], "created");
    assert_eq!(file(&r, "Cast/Скип.md")["status"], "skipped");
    assert!(file(&r, "Cast/Скип.md")["why"].as_str().unwrap().contains("No entry"), "{}", file(&r, "Cast/Скип.md"));
    assert_eq!(file(&r, "art/stray.png")["status"], "failed");
    assert_eq!(file(&r, "art/stray.png")["why"], "The file is damaged");
    assert_eq!(file(&r, "art/Мира.png")["status"], "attached");
    let totals = &r["batch_report"]["totals"];
    assert_eq!((totals["created"].as_i64(), totals["failed"].as_i64()), (Some(2), Some(1)), "{totals}");
    assert_eq!(totals["media"]["portraits"], 1);
    assert!(totals["relations"].as_i64().unwrap() >= 2);
}

#[tokio::test]
async fn undo_per_file_leaves_the_other_files() {
    let t = common::start("ais_undo_file.db").await;
    let c = db(&t);
    let (bid, jid, job) = review(&t, "v.zip", vault()).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(c.query_row::<i64, _, _>("SELECT COUNT(*) FROM entities", [], |r| r.get(0)).unwrap(), 3);
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    let idx = v["items"].as_array().unwrap().iter().find(|i| i["path"] == "Cast/Мира.md").unwrap()["idx"].as_i64().unwrap();
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({"file": idx}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["removed"].as_array().unwrap().len(), 1, "{u}");
    assert_eq!(u["removed"][0]["name"], "Мира");
    assert_eq!(u["media_removed"], 1, "its portrait went with it: {u}");
    let names: Vec<String> = c.prepare("SELECT name FROM entities ORDER BY name").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert!(!names.contains(&"Мира".to_string()) && names.contains(&"Pier 9".to_string()));
    // the job can still be undone for the rest; the report shows the one that was taken back
    let r = report(&t, bid).await;
    assert_eq!(file(&r, "Cast/Мира.md")["status"], "undone");
    assert_eq!(file(&r, "Places/Pier 9.md")["status"], "imported");
    assert_eq!(r["batch"]["status"], "applied", "{}", r["batch"]);
    // the record of the undone entry is gone, the other stays
    let n: i64 = c.query_row("SELECT COUNT(*) FROM import_sources", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 2);
    // asking again for the same file, or for a file the import does not have
    let (st, again) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({"file": idx}))).await;
    assert_eq!(st, 200, "{again}");
    assert!(again["removed"].as_array().unwrap().is_empty(), "nothing is taken back twice");
    assert_eq!(call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({"file": 99999}))).await.0, 404);
    // undoing the whole job takes the rest
    let (st, all) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{all}");
    assert_eq!(all["removed"].as_array().unwrap().len(), 2, "{all}");
    assert_eq!(c.query_row::<i64, _, _>("SELECT COUNT(*) FROM entities", [], |r| r.get(0)).unwrap(), 0);
    assert_eq!(c.query_row::<i64, _, _>("SELECT COUNT(*) FROM import_sources", [], |r| r.get(0)).unwrap(), 0);
    assert_eq!(c.query_row::<i64, _, _>("SELECT COUNT(*) FROM entity_relations", [], |r| r.get(0)).unwrap(), 0);
}

#[tokio::test]
async fn undo_takes_back_media_links_and_sources() {
    let t = common::start("ais_undo_all.db").await;
    let c = db(&t);
    let (_, jid, job) = review(&t, "v.zip", vault()).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert!(c.query_row::<i64, _, _>("SELECT COUNT(*) FROM entity_relations", [], |r| r.get(0)).unwrap() >= 2);
    assert_eq!(c.query_row::<i64, _, _>("SELECT COUNT(*) FROM import_sources", [], |r| r.get(0)).unwrap(), 3);
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["removed"].as_array().unwrap().len(), 3);
    assert_eq!(u["media_removed"], 1);
    for sql in ["SELECT COUNT(*) FROM entity_relations", "SELECT COUNT(*) FROM import_sources", "SELECT COUNT(*) FROM entity_notes", "SELECT COUNT(*) FROM entities"] {
        assert_eq!(c.query_row::<i64, _, _>(sql, [], |r| r.get(0)).unwrap(), 0, "{sql}");
    }
    // a second undo is refused plainly
    assert_eq!(call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await.0, 409);
}
