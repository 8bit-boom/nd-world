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
    let parts = vec![StructuredPart { label: "Мира.md".into(), heading: false, file_idx: 1, proposals: vec![prop("Мира", "character", "Персонажи/Мира.md", "Персонажи")] }, StructuredPart { label: "Pier.md".into(), heading: false, file_idx: 2, proposals: vec![prop("Pier 9", "location", "Pier.md", "")] }];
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
    let jid = job::start_for_batch(&t.cfg, &c, 1, 1, bid, &[], vec![StructuredPart { label: "wolf.md".into(), heading: false, file_idx: 1, proposals: vec![wolf] }], &json!({"tags": ["beasts"]}), "en").unwrap();
    let (_, v) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    let mut rows = rows_of(&v);
    // the page may choose the folder (IM-22, the bulk "move to folder"), but it cannot change the fields the reader found
    rows[0]["folder"] = json!("Elsewhere");
    rows[0]["fields"] = json!({"hp": "9999"});
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["created"].as_array().unwrap().len(), 1, "{a}");
    let (folder, cf, tpl, vis, body): (String, String, Option<i64>, i64, String) = c
        .query_row("SELECT folder, custom_fields_json, template_id, visible_to_players, body FROM entities WHERE name='Dire wolf'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap();
    assert_eq!(folder, "Elsewhere");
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

// ── IM-11: an Obsidian vault without any model ──────────────────────────────────────────────────────────────────

async fn settle(t: &common::TestApp, id: i64) -> Value {
    for _ in 0..400 {
        let (st, v) = call(t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
        assert_eq!(st, 200, "{v}");
        if v["batch"]["status"] != "extracting" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("batch {id} never left extracting");
}

fn item<'a>(v: &'a Value, path: &str) -> &'a Value {
    v["items"].as_array().unwrap().iter().find(|i| i["path"] == path).unwrap_or_else(|| panic!("no item {path}"))
}

pub fn vault_zip() -> Vec<u8> {
    zip_of(&[
        ("Персонажи/Мира.md", "---\naliases: [Кэп]\ntags: [crew]\nlocation: \"[[Pier 9]]\"\n---\nКапитан Мира командует «Чайкой». ![[mira.png]]\n".as_bytes()),
        ("Места/Pier 9.md", "---\ntype: location\n---\nWhere the ferry ends. See [[Мира]].\n".as_bytes()),
        ("Bestiary/wolf.md", "---\ntitle: Dire wolf\nhp: 37\n---\nA big wolf.\n".as_bytes()),
        ("Sessions/Day 1.md", "---\ndate: 2026-01-01\n---\nThe crew met.\n".as_bytes()),
        ("Notes/loose.md", "---\nstatus: draft\n---\nA loose thought.\n".as_bytes()),
        ("Персонажи/mira.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx"),
        (".obsidian/app.json", b"{}"),
    ])
}

#[tokio::test]
async fn an_obsidian_vault_zip_becomes_reviewable_entities_without_ai() {
    let t = common::start("ais_vault.db").await;
    let bid = upload(&t, "vault.zip", vault_zip()).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert_eq!(v["ai_ready"], false, "no model is set up in this test");
    for p in ["Персонажи/Мира.md", "Места/Pier 9.md", "Bestiary/wolf.md", "Sessions/Day 1.md", "Notes/loose.md"] {
        assert_eq!(item(&v, p)["effective"], "structured", "{p}");
    }
    assert_eq!(item(&v, ".obsidian/app.json")["effective"], "skip");
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"default_kind": "note"}}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(&t, bid).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    assert_eq!(item(&v, "Персонажи/Мира.md")["status"], "read");
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    assert_eq!(job["status"], "done", "{job}");
    let review = job["review"].as_array().unwrap();
    assert_eq!(review.len(), 5);
    let by = |n: &str| review.iter().find(|r| r["name"] == n).unwrap_or_else(|| panic!("no row {n}")).clone();
    assert_eq!((by("Мира")["kind"].as_str(), by("Мира")["folder"].as_str()), (Some("character"), Some("Персонажи")));
    assert_eq!(by("Мира")["aliases"], json!(["Кэп"]));
    assert_eq!(by("Мира")["links"][0]["target"], "Pier 9");
    assert_eq!(by("Мира")["media"].as_array().unwrap().len(), 1);
    assert_eq!(by("Pier 9")["kind"], "location");
    assert_eq!(by("Dire wolf")["kind"], "creature");
    assert_eq!(by("Dire wolf")["fields"]["hp"], "37");
    assert!(by("Day 1")["tags"].as_array().unwrap().contains(&json!("session")));
    // nothing in the world yet
    let c = db(&t);
    let n: i64 = c.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Мира','Pier 9','Dire wolf','Day 1','loose')", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    let rows = rows_of(&job);
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["created"].as_array().unwrap().len(), 5, "{a}");
    let hidden: i64 = c.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Мира','Pier 9','Dire wolf','Day 1','loose') AND visible_to_players=0", [], |r| r.get(0)).unwrap();
    assert_eq!(hidden, 5, "everything imported is GM-only");
}

// ── IM-12: a bestiary table ─────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn a_bestiary_csv_becomes_creatures_with_fields() {
    let t = common::start("ais_table.db").await;
    let c = db(&t);
    c.execute("INSERT INTO entity_templates (world_id, name, slug, kind, fields_json, is_builtin) VALUES (1, 'Stat block', 'stat-block-csv', 'creature', ?1, 0)", [json!([{"id": "hp", "label": "HP", "type": "number"}]).to_string()]).unwrap();
    let csv = "Название;Тип;Описание;HP;Ловкость\nВолк;существо;Серый хищник;37;14\n;;;;\nМедведь;;Большой;60;8\n";
    let bid = upload(&t, "zoo.zip", zip_of(&[("Бестиарий/звери.csv", csv.as_bytes()), ("nameless.csv", b"colour,size\nred,1\n")])).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert_eq!(item(&v, "Бестиарий/звери.csv")["effective"], "structured");
    assert_eq!(item(&v, "nameless.csv")["class"], "unsupported", "no name column");
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"default_kind": "creature"}}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(&t, bid).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    assert_eq!(item(&v, "Бестиарий/звери.csv")["note"], "2 entries");
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    assert_eq!(job["review"].as_array().unwrap().len(), 2);
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert!(a["failed"].as_array().unwrap().is_empty() && a["created"].as_array().unwrap().len() == 2, "{a}");
    let (cf, kind): (String, String) = c.query_row("SELECT custom_fields_json, kind FROM entities WHERE name='Волк'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(kind, "creature");
    let cf: Value = serde_json::from_str(&cf).unwrap();
    assert_eq!(cf, json!({"hp": 37}));
    let body: String = c.query_row("SELECT body FROM entities WHERE name='Волк'", [], |r| r.get(0)).unwrap();
    assert!(body.contains("Ловкость | 14"), "{body}");
}

// ── IM-13: nd-world exports ─────────────────────────────────────────────────────────────────────────────────────

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDRxxxxxxxxxxxxxxxx";

/// A world with two entities (one visible with a picture and a template field, one hidden), exported with the app's own route.
async fn exported_world() -> Vec<u8> {
    let a = common::start("ais_nd_a.db").await;
    let c = db(&a);
    c.execute("INSERT INTO entity_templates (world_id, name, slug, kind, fields_json, is_builtin) VALUES (1, 'NPC sheet', 'npc-sheet-nd', 'character', ?1, 0)", [json!([{"id": "rank", "label": "Rank", "type": "text"}, {"id": "traits", "label": "Traits", "type": "list"}]).to_string()]).unwrap();
    let tid: i64 = c.query_row("SELECT id FROM entity_templates WHERE slug='npc-sheet-nd'", [], |r| r.get(0)).unwrap();
    std::fs::create_dir_all(a.cfg.db_path.parent().unwrap().join("uploads")).unwrap();
    std::fs::write(a.cfg.db_path.parent().unwrap().join("uploads/mira.png"), PNG).unwrap();
    c.execute("INSERT INTO entities (world_id, kind, name, folder, tags, summary, body, visible_to_players, image_url, template_id, custom_fields_json) VALUES (1,'character','Мира','Cast','crew, ship','Captain','Commands the Gull.',1,'/uploads/mira.png',?1,?2)", rusqlite::params![tid, json!({"rank": "Captain", "traits": ["brave", "loud"]}).to_string()]).unwrap();
    c.execute("INSERT INTO entities (world_id, kind, name, summary, body, visible_to_players) VALUES (1,'location','Secret cove','hidden','The GM only knows.',0)", []).unwrap();
    let (st, _, text) = common::send(&a.app, "GET", "/worlds/1/export", &a.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 200, "{text}");
    text.into_bytes()
}

#[tokio::test]
async fn a_world_json_export_becomes_proposals_with_fields_and_pictures() {
    let export = exported_world().await;
    let t = common::start("ais_nd_b.db").await;
    let c = db(&t);
    c.execute("INSERT INTO entity_templates (world_id, name, slug, kind, fields_json, is_builtin) VALUES (1, 'NPC sheet', 'npc-sheet-nd', 'character', ?1, 0)", [json!([{"id": "rank", "label": "Rank", "type": "text"}, {"id": "traits", "label": "Traits", "type": "list"}]).to_string()]).unwrap();
    let manifest = json!({"app": "nd-world", "format": "nd-export", "format_version": 1, "export_id": "ab12", "world": {"name": "Gull"}, "created_at": "2026-12-20", "audience": "players"}).to_string();
    let bid = upload(&t, "gull.zip", zip_of(&[("gull-export.json", &export), ("manifest.json", manifest.as_bytes())])).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert_eq!(item(&v, "gull-export.json")["class"], "ndexport");
    assert_eq!(item(&v, "gull-export.json")["effective"], "structured");
    assert_eq!(item(&v, "manifest.json")["class"], "ignored", "the manifest describes the export (EX-09): it is read when the archive is listed, not imported");
    assert!(v["batch"]["nd_export"]["text"].as_str().unwrap().contains("from Gull"), "the banner is there before Start");
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {}}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(&t, bid).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let banner = v["batch"]["nd_export"]["text"].as_str().unwrap();
    assert!(banner.contains("from Gull") && banner.contains("player copy"), "{banner}");
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    let review = job["review"].as_array().unwrap();
    assert_eq!(review.len(), 2, "{review:?}");
    let mira = review.iter().find(|r| r["name"] == "Мира").unwrap();
    assert_eq!((mira["kind"].as_str(), mira["folder"].as_str(), mira["template"].as_str()), (Some("character"), Some("Cast"), Some("npc-sheet-nd")));
    assert_eq!(mira["fields"]["traits"], json!(["brave", "loud"]));
    assert_eq!(mira["media"].as_array().unwrap().len(), 1, "the embedded picture became a media ref");
    assert!(mira["external_id"].as_str().unwrap().starts_with("nd-json:"));
    // the picture is a file of the batch
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert!(v["items"].as_array().unwrap().iter().any(|i| i["class"] == "image" && i["path"].as_str().unwrap().contains("Мира")), "{}", v["items"]);
    // apply: the visible entity stays GM-only (D-13), the template fields land in their fields
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    let (vis, cf, tpl): (i64, String, Option<i64>) = c.query_row("SELECT visible_to_players, custom_fields_json, template_id FROM entities WHERE name='Мира'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!(vis, 0);
    assert!(tpl.is_some());
    assert_eq!(serde_json::from_str::<Value>(&cf).unwrap(), json!({"rank": "Captain", "traits": ["brave", "loud"]}));
}

#[tokio::test]
async fn visibility_saved_in_an_export_is_kept_only_when_the_gm_asks() {
    let export = exported_world().await;
    let t = common::start("ais_nd_vis.db").await;
    let c = db(&t);
    let bid = upload(&t, "gull.zip", zip_of(&[("gull-export.json", &export)])).await;
    call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"keep_visibility": true}}))).await;
    let v = settle(&t, bid).await;
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    let mut rows = rows_of(&job);
    // a forged visibility in the request changes nothing: it comes from the stored entry
    for r in rows.iter_mut() {
        r["visibility"] = json!("players");
    }
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    let vis = |n: &str| -> i64 { c.query_row("SELECT visible_to_players FROM entities WHERE name=?1", [n], |r| r.get(0)).unwrap() };
    assert_eq!(vis("Мира"), 1, "the export said visible and the GM kept it");
    assert_eq!(vis("Secret cove"), 0, "the export said hidden: forging the request does not make it visible");
}

#[tokio::test]
async fn an_entity_bulk_json_is_read() {
    let t = common::start("ais_nd_bulk.db").await;
    let j = json!([{"kind": "character", "name": "Bob", "summary": "s", "body": "b"}, {"kind": "note", "name": "Rumour", "summary": "s", "body": "b"}]).to_string();
    let bid = upload(&t, "bulk.zip", zip_of(&[("people/bulk.json", j.as_bytes())])).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    assert_eq!(item(&v, "people/bulk.json")["effective"], "structured");
    call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {}}))).await;
    let v = settle(&t, bid).await;
    assert_eq!(v["batch"]["status"], "review", "{}", v["batch"]);
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    assert_eq!(job["review"].as_array().unwrap().len(), 2);
}

// ── IM-24: the folder mapping is remembered per world ───────────────────────────────────────────────────────────

#[tokio::test]
async fn profile_the_mapping_is_remembered_per_world() {
    let t = common::start("ais_profile.db").await;
    let (_, o) = call(&t, "GET", "/api/archive-import/options", None).await;
    assert_eq!(o["profile"], json!([]), "nothing remembered yet");
    let bid = upload(&t, "vault.zip", vault_zip()).await;
    let map = json!([
        {"folder": "Notes", "kind": "creature", "tags": ["Loose", "#odd"], "to_folder": "Odds"},
        {"folder": "Места", "kind": "creature"},
        {"folder": "", "tags": ["vault"]}
    ]);
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"default_kind": "note", "folder_map": map}}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(&t, bid).await;
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    let review = job["review"].as_array().unwrap();
    let by = |n: &str| review.iter().find(|r| r["name"] == n).unwrap_or_else(|| panic!("no row {n}")).clone();
    let loose = by("loose");
    assert_eq!((loose["kind"].as_str(), loose["folder"].as_str()), (Some("creature"), Some("Odds")), "{loose}");
    assert!(loose["tags"].as_array().unwrap().contains(&json!("loose")) && loose["tags"].as_array().unwrap().contains(&json!("odd")) && loose["tags"].as_array().unwrap().contains(&json!("vault")), "{loose}");
    assert_eq!(by("Pier 9")["kind"], "location", "the note's own type wins over the folder mapping");
    assert_eq!(by("Мира")["kind"], "character", "a folder with no mapping row keeps the heuristic");
    assert!(by("Мира")["tags"].as_array().unwrap().contains(&json!("vault")), "the top-level row tags everything");
    // remembered for this world, offered again next time
    let (_, o) = call(&t, "GET", "/api/archive-import/options", None).await;
    let rows = o["profile"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{o}");
    assert_eq!((rows[0]["folder"].as_str(), rows[0]["kind"].as_str(), rows[0]["to_folder"].as_str()), (Some("Notes"), Some("creature"), Some("Odds")));
    assert_eq!(rows[0]["tags"], json!(["loose", "odd"]));
    // another world has its own (none)
    let c = db(&t);
    assert!(nd_gateway::archive_import::profile::load(&c, 2, "default").is_empty());
    assert_eq!(nd_gateway::archive_import::profile::load(&c, 1, "default").len(), 3);
    // a second archive started with an emptied mapping clears the profile
    call(&t, "POST", &format!("/api/archive-import/batches/{bid}/discard"), Some(json!({}))).await;
    let bid2 = upload(&t, "vault2.zip", vault_zip()).await;
    let (st, _) = call(&t, "POST", &format!("/api/archive-import/batches/{bid2}/start"), Some(json!({"options": {"default_kind": "note", "folder_map": []}}))).await;
    assert_eq!(st, 200);
    let (_, o) = call(&t, "GET", "/api/archive-import/options", None).await;
    assert_eq!(o["profile"], json!([]));
}
