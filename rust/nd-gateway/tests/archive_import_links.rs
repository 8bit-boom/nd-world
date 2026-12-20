//! Links between the notes of an archive become relations after every entry exists (docs/IMPORT_PLAN.md IM-15): no source_path (the vault sync
//! would delete those), unresolved links in a GM-only note, Undo takes them back.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};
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
        ("Cast/Мира.md", "---\ntype: npc\nlocation: \"[[Pier 9]]\"\n---\nCaptain. Friend of [[Bob]] and foe of [[Nobody At All]].\n".as_bytes()),
        ("Places/Pier 9.md", "---\ntype: location\n---\nWhere [[Мира|the captain]] docks. Also [[Мира#Plans]] again, and itself [[Pier 9]].\n".as_bytes()),
    ])
}

fn relations(c: &rusqlite::Connection) -> Vec<(String, String, String, Option<String>)> {
    c.prepare("SELECT s.name, t.name, r.relation, r.source_path FROM entity_relations r JOIN entities s ON s.id=r.source_id JOIN entities t ON t.id=r.target_id ORDER BY r.id")
        .unwrap().query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().flatten().collect()
}

#[tokio::test]
async fn links_become_relations_after_all_files_are_created() {
    let t = common::start("ais_links.db").await;
    let c = db(&t);
    c.execute("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players) VALUES (1,'character','Bob','s','b',0)", []).unwrap();
    let (_, jid, job) = review(&t, "v.zip", vault()).await;
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["created"].as_array().unwrap().len(), 2, "{a}");
    let rel = relations(&c);
    assert!(rel.contains(&("Мира".into(), "Pier 9".into(), "location".into(), None)), "{rel:?}");
    assert!(rel.contains(&("Мира".into(), "Bob".into(), "mentions".into(), None)), "a link to an entity the world already had: {rel:?}");
    assert!(rel.contains(&("Pier 9".into(), "Мира".into(), "mentions".into(), None)), "both new, each links the other: {rel:?}");
    assert_eq!(rel.iter().filter(|r| r.0 == "Pier 9" && r.1 == "Мира").count(), 1, "the same link twice is one relation");
    assert!(rel.iter().all(|r| r.0 != r.1), "a note linking itself makes nothing");
    assert!(rel.iter().all(|r| r.3.is_none()), "no source_path: the vault sync would delete them");
    assert_eq!(a["links_resolved"].as_i64().unwrap() >= 3, true);
}

#[tokio::test]
async fn unresolved_links_are_listed_in_a_gm_note() {
    let t = common::start("ais_links_note.db").await;
    let c = db(&t);
    let (_, jid, job) = review(&t, "v.zip", vault()).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    let (txt, vis): (String, i64) = c.query_row("SELECT n.content, n.visible_to_players FROM entity_notes n JOIN entities e ON e.id=n.entity_id WHERE e.name='Мира' AND n.content LIKE '%links to%'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(txt.contains("Nobody At All") && txt.contains("Bob"), "{txt}");
    assert_eq!(vis, 0);
}

#[tokio::test]
async fn undo_removes_the_relations() {
    let t = common::start("ais_links_undo.db").await;
    let c = db(&t);
    let (_, jid, job) = review(&t, "v.zip", vault()).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert!(!relations(&c).is_empty());
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["removed"].as_array().unwrap().len(), 2, "{u}");
    assert!(relations(&c).is_empty());
    let n: i64 = c.query_row("SELECT COUNT(*) FROM entity_notes", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
}
