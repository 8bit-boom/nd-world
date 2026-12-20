//! Re-import tracking (docs/IMPORT_PLAN.md IM-16): the same archive, or an edited or renamed copy of it, shows each entry as new / changed / unchanged
//! and updates the entity it made instead of making another one.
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

fn vault(mira_text: &str) -> Vec<u8> {
    zip_of(&[
        ("Cast/Мира.md", format!("---\ntype: npc\n---\n{mira_text}\n").as_bytes()),
        ("Places/Pier 9.md", "---\ntype: location\n---\nWhere the ferry ends.\n".as_bytes()),
    ])
}

fn state(job: &Value, name: &str) -> (String, Value) {
    let r = job["review"].as_array().unwrap().iter().find(|r| r["name"] == name).unwrap_or_else(|| panic!("no row {name}"));
    (r["reimport"]["state"].as_str().unwrap_or("").to_string(), r.clone())
}

fn count(c: &rusqlite::Connection, sql: &str) -> i64 {
    c.query_row(sql, [], |r| r.get(0)).unwrap()
}

async fn first_import(t: &common::TestApp) -> i64 {
    let (_, jid, job) = review(t, "vault.zip", vault("Captain of the Gull.")).await;
    assert_eq!(state(&job, "Мира").0, "new");
    let (st, a) = call(t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["created"].as_array().unwrap().len(), 2);
    jid
}

#[tokio::test]
async fn importing_the_same_vault_twice_changes_nothing() {
    let t = common::start("ais_reimport_same.db").await;
    let c = db(&t);
    first_import(&t).await;
    let (_, jid, job) = review(&t, "vault.zip", vault("Captain of the Gull.")).await;
    assert_eq!((state(&job, "Мира").0.as_str(), state(&job, "Pier 9").0.as_str()), ("unchanged", "unchanged"));
    let (_, r) = state(&job, "Мира");
    assert_eq!((r["tick"].clone(), r["decision"]["action"].clone()), (json!(false), json!("skip")));
    assert_eq!(job["meta"]["reimport"]["unchanged"], 2);
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!((a["created"].as_array().unwrap().len(), a["merged"].as_array().unwrap().len(), a["skipped"].as_i64()), (0, 0, Some(2)));
    assert_eq!(count(&c, "SELECT COUNT(*) FROM entities"), 2, "no copies");
}

#[tokio::test]
async fn an_edited_note_is_offered_as_an_update_to_the_same_entity() {
    let t = common::start("ais_reimport_edit.db").await;
    let c = db(&t);
    first_import(&t).await;
    let (_, jid, job) = review(&t, "vault.zip", vault("Captain of the Gull, now retired.")).await;
    let (s, r) = state(&job, "Мира");
    assert_eq!(s, "changed");
    assert_eq!(r["decision"]["action"], "merge");
    let target = r["decision"]["target_id"].as_i64().unwrap();
    assert_eq!(count(&c, &format!("SELECT COUNT(*) FROM entities WHERE id={target} AND name='Мира'")), 1);
    assert_eq!(state(&job, "Pier 9").0, "unchanged");
    assert_eq!(job["meta"]["reimport"]["changed"], 1);
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["merged"].as_array().unwrap().len(), 1, "{a}");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM entities"), 2, "still two entities");
    let body: String = c.query_row("SELECT body FROM entities WHERE name='Мира'", [], |r| r.get(0)).unwrap();
    assert!(body.contains("now retired"), "{body}");
    // and the next import of the edited copy is unchanged
    let (_, _, again) = review(&t, "vault.zip", vault("Captain of the Gull, now retired.")).await;
    assert_eq!(state(&again, "Мира").0, "unchanged");
}

#[tokio::test]
async fn a_deleted_entity_is_offered_as_new() {
    let t = common::start("ais_reimport_deleted.db").await;
    let c = db(&t);
    first_import(&t).await;
    c.execute_batch("DELETE FROM entity_notes WHERE entity_id IN (SELECT id FROM entities WHERE name='Мира'); DELETE FROM entity_revisions WHERE entity_id IN (SELECT id FROM entities WHERE name='Мира'); DELETE FROM entities WHERE name='Мира';").unwrap();
    let (_, jid, job) = review(&t, "vault.zip", vault("Captain of the Gull.")).await;
    let (s, r) = state(&job, "Мира");
    assert_eq!(s, "deleted");
    assert_eq!(r["decision"]["action"], "create");
    assert_eq!(r["tick"], true);
    let (_, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(a["created"].as_array().unwrap().len(), 1, "{a}");
    assert_eq!(count(&c, "SELECT COUNT(*) FROM entities"), 2);
}

#[tokio::test]
async fn a_renamed_archive_is_still_recognised_by_its_paths() {
    let t = common::start("ais_reimport_renamed.db").await;
    first_import(&t).await;
    let (_, _, job) = review(&t, "my-vault-final.zip", vault("Captain of the Gull.")).await;
    assert_eq!(state(&job, "Мира").0, "unchanged");
}

#[tokio::test]
async fn the_same_archive_hash_shows_the_banner() {
    let t = common::start("ais_reimport_banner.db").await;
    first_import(&t).await;
    let bid = upload(&t, "again.zip", vault("Captain of the Gull.")).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert!(v["batch"]["same_archive"]["text"].as_str().unwrap().contains("imported on"), "{}", v["batch"]);
    // another archive has no banner
    call(&t, "POST", &format!("/api/archive-import/batches/{bid}/discard"), Some(json!({}))).await;
    let other = upload(&t, "other.zip", vault("Something else.")).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{other}"), None).await;
    assert!(v["batch"]["same_archive"].is_null());
}

#[tokio::test]
async fn undoing_the_first_import_makes_the_next_one_new_again() {
    let t = common::start("ais_reimport_undo.db").await;
    let jid = first_import(&t).await;
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    let (_, _, job) = review(&t, "vault.zip", vault("Captain of the Gull.")).await;
    assert_eq!(state(&job, "Мира").0, "new", "the record of the undone import is gone");
}
