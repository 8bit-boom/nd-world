//! Structured parts (docs/IMPORT_PLAN.md IM-10): entries found without a model carry their source, folder and custom fields, appear in the review list
//! without any model call, and Apply writes them (folder, template fields, a GM-only source note) with everything GM-only.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use nd_gateway::doc_import::job::{self, StructuredPart};
use nd_gateway::doc_import::proposal::{Proposal, Source};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn upload(t: &common::TestApp, name: &str, bytes: Vec<u8>) -> i64 {
    let req = Request::builder().method("POST").uri(format!("/api/archive-import/uploads?name={name}")).header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let v: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap();
    v["batch"]["id"].as_i64().unwrap()
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    c.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
    job::ensure_tables(&c);
    nd_gateway::archive_import::store::ensure_tables(&c);
    c
}

fn prop(name: &str, kind: &str, path: &str, folder: &str) -> Proposal {
    Proposal {
        name: name.into(), kind: kind.into(), summary: format!("About {name}"), body: format!("{name} is described here."), confidence: "high".into(),
        folder: folder.into(), source: Some(Source { item_idx: 1, path: path.into(), line: 0 }), ..Default::default()
    }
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

#[tokio::test]
async fn structured_parts_appear_in_the_review_without_any_model_call() {
    // no model is set up at all: a job of structured parts alone must not need one
    let t = common::start("ais_struct_review.db").await;
    let bid = upload(&t, "vault.zip", zip_of(&[("a.md", b"x")])).await;
    let c = db(&t);
    let parts = vec![StructuredPart { label: "Мира.md".into(), file_idx: 1, proposals: vec![prop("Мира", "character", "Персонажи/Мира.md", "Персонажи")] }, StructuredPart { label: "Pier.md".into(), file_idx: 2, proposals: vec![prop("Pier 9", "location", "Pier.md", "")] }];
    let jid = job::start_for_batch(&t.cfg, &c, 1, 1, bid, &[], parts, &json!({}), "en").unwrap();
    let (st, v) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["status"], "done", "{v}");
    let review = v["review"].as_array().unwrap();
    assert_eq!(review.len(), 2);
    assert_eq!(review[0]["structured"], true);
    assert_eq!(review[0]["source"]["path"], "Персонажи/Мира.md");
    assert_eq!(review[0]["folder"], "Персонажи");
    assert_eq!(review[0]["tick"], true);
    assert_eq!(v["files"].as_array().unwrap().len(), 2);
    // nothing is written before Apply
    let n: i64 = c.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Мира','Pier 9')", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    let batch: i64 = c.query_row(&format!("SELECT batch_id FROM doc_import_jobs WHERE id={jid}"), [], |r| r.get(0)).unwrap();
    assert_eq!(batch, bid);
}

#[tokio::test]
async fn apply_writes_folder_fields_and_the_source_note() {
    let t = common::start("ais_struct_apply.db").await;
    let bid = upload(&t, "bestiary.zip", zip_of(&[("a.md", b"x")])).await;
    let c = db(&t);
    c.execute("INSERT INTO entity_templates (world_id, name, slug, kind, fields_json, is_builtin) VALUES (1, 'Stat block', 'stat-block-t', 'creature', ?1, 0)", [json!([{"id": "hp", "label": "HP", "type": "number"}, {"id": "habitat", "label": "Habitat", "type": "text"}]).to_string()]).unwrap();
    let mut wolf = prop("Dire wolf", "creature", "Bestiary/wolf.md", "Bestiary/Beasts");
    wolf.fields.insert("hp".into(), json!("37"));
    wolf.fields.insert("Habitat".into(), json!("forest"));
    wolf.fields.insert("Loot table".into(), json!("pelt | fang"));
    wolf.visibility = "players".into();
    let jid = job::start_for_batch(&t.cfg, &c, 1, 1, bid, &[], vec![StructuredPart { label: "wolf.md".into(), file_idx: 1, proposals: vec![wolf] }], &json!({"tags": ["beasts"]}), "en").unwrap();
    let (_, v) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    let mut rows = rows_of(&v);
    // the page cannot change what the reader found: a forged folder / fields in the request are ignored
    rows[0]["folder"] = json!("Elsewhere");
    rows[0]["fields"] = json!({"hp": "9999"});
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["created"].as_array().unwrap().len(), 1, "{a}");
    let (folder, cf, tpl, vis, body): (String, String, Option<i64>, i64, String) = c
        .query_row("SELECT folder, custom_fields_json, template_id, visible_to_players, body FROM entities WHERE name='Dire wolf'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap();
    assert_eq!(folder, "Bestiary/Beasts");
    let cf: Value = serde_json::from_str(&cf).unwrap();
    assert_eq!(cf, json!({"hp": 37, "habitat": "forest"}));
    assert!(tpl.is_some());
    assert_eq!(vis, 0, "imported entries are GM-only whatever the file says");
    assert!(body.contains("## Imported fields") && body.contains("Loot table") && body.contains("pelt \\| fang"), "{body}");
    let note: String = c.query_row("SELECT n.content FROM entity_notes n JOIN entities e ON e.id=n.entity_id WHERE e.name='Dire wolf'", [], |r| r.get(0)).unwrap();
    assert!(note.contains("bestiary.zip") && note.contains("Bestiary/wolf.md"), "{note}");
    let gm_only: i64 = c.query_row("SELECT n.visible_to_players FROM entity_notes n JOIN entities e ON e.id=n.entity_id WHERE e.name='Dire wolf'", [], |r| r.get(0)).unwrap();
    assert_eq!(gm_only, 0);
}
