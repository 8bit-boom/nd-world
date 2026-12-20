//! Pictures and clips of an archive attached to the entities they match (docs/IMPORT_PLAN.md IM-14): by name, hidden unless it is the portrait of an
//! entity that had none, recorded for Undo; the thumbnail route is GM only.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};
use tower::ServiceExt;

fn png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30]));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    buf.into_inner()
}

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

fn note(kind: &str, text: &str) -> Vec<u8> {
    format!("---\ntype: {kind}\n---\n{text}\n").into_bytes()
}

fn uploads(t: &common::TestApp) -> std::path::PathBuf {
    t.cfg.db_path.parent().unwrap().join("uploads")
}

#[tokio::test]
async fn a_portrait_named_like_the_entity_becomes_its_picture() {
    let t = common::start("ais_media_portrait.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain of the Gull.")), ("art/Мира.png", &png()), ("art/unrelated.png", &png())]);
    let (bid, jid, job) = review(&t, "v.zip", z).await;
    let row = &job["review"][0];
    assert_eq!(row["media"].as_array().unwrap().len(), 1, "only the picture named like the entity: {}", row["media"]);
    assert_eq!(row["media"][0]["how"], "name");
    // the picture that matched nothing was not even unpacked
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    let unrelated = v["items"].as_array().unwrap().iter().find(|i| i["path"] == "art/unrelated.png").unwrap();
    assert_eq!(unrelated["status"], "listed");
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["media"]["portraits"], 1, "{a}");
    let c = db(&t);
    let (img, media): (String, Option<String>) = c.query_row("SELECT image_url, media_images_json FROM entities WHERE name='Мира'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(img.starts_with("/uploads/gallery/"), "{img}");
    assert!(uploads(&t).join("gallery").join(img.rsplit('/').next().unwrap()).exists());
    assert!(media.unwrap_or_default().len() < 5, "the portrait is not also a Media picture");
}

#[tokio::test]
async fn an_entity_with_a_picture_keeps_it_and_gets_a_hidden_media_picture() {
    let t = common::start("ais_media_keep.db").await;
    let c = db(&t);
    c.execute("INSERT INTO entities (world_id, kind, name, image_url, visible_to_players, summary, body) VALUES (1,'character','Мира','/uploads/old.png',1,'s','b')", []).unwrap();
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain of the Gull.")), ("Cast/Мира.png", &png())]);
    let (_, jid, job) = review(&t, "v.zip", z).await;
    let rows = rows_of(&job);
    assert_eq!(rows[0]["action"], "merge", "the note is offered as a merge into the entity that exists");
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!((a["media"]["portraits"].as_i64(), a["media"]["pictures"].as_i64()), (Some(0), Some(1)), "{a}");
    let (img, media): (String, String) = c.query_row("SELECT image_url, media_images_json FROM entities WHERE name='Мира'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(img, "/uploads/old.png");
    let list: Value = serde_json::from_str(&media).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["visible"], false);
}

#[tokio::test]
async fn a_folder_picture_is_a_hidden_media_picture_never_the_portrait() {
    let t = common::start("ais_media_folder.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("Мира/photo.png", &png())]);
    let (_, jid, job) = review(&t, "v.zip", z).await;
    assert_eq!(job["review"][0]["media"][0]["how"], "folder");
    let (_, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!((a["media"]["portraits"].as_i64(), a["media"]["pictures"].as_i64()), (Some(0), Some(1)), "{a}");
    let c = db(&t);
    let img: Option<String> = c.query_row("SELECT image_url FROM entities WHERE name='Мира'", [], |r| r.get(0)).unwrap();
    assert!(img.unwrap_or_default().is_empty());
}

#[tokio::test]
async fn a_clip_is_attached_hidden() {
    let t = common::start("ais_media_clip.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("audio/Мира.mp3", b"ID3\x03\0\0\0\0\0\0fake audio")]);
    let (_, jid, job) = review(&t, "v.zip", z).await;
    assert_eq!(job["review"][0]["media"][0]["class"], "audio");
    let (_, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(a["media"]["clips"], 1, "{a}");
    let c = db(&t);
    let (vis, url, eid): (i64, String, i64) = c.query_row("SELECT visible_to_players, file_url, entity_id FROM audio_clips WHERE entity_id IS NOT NULL", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!(vis, 0);
    assert!(url.starts_with("/uploads/audio/"));
    let name_id: i64 = c.query_row("SELECT id FROM entities WHERE name='Мира'", [], |r| r.get(0)).unwrap();
    assert_eq!(eid, name_id);
}

#[tokio::test]
async fn undo_removes_attached_media() {
    let t = common::start("ais_media_undo.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("art/Мира.png", &png()), ("Cast/Боб.md", &note("npc", "Bob.")), ("Боб/x.png", &png()), ("a/Боб.mp3", b"ID3\x03\0\0\0\0\0\0fake")]);
    let (_, jid, job) = review(&t, "v.zip", z).await;
    let (_, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(a["media"]["portraits"], 1, "{a}");
    let c = db(&t);
    let files_before = std::fs::read_dir(uploads(&t).join("gallery")).map(|d| d.count()).unwrap_or(0);
    assert!(files_before >= 2);
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["removed"].as_array().unwrap().len(), 2, "both entities went: {u}");
    assert_eq!(u["media_removed"], 3, "{u}");
    let n: i64 = c.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Мира','Боб')", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    let clips: i64 = c.query_row("SELECT COUNT(*) FROM audio_clips WHERE entity_id IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(clips, 0);
    let files_after = std::fs::read_dir(uploads(&t).join("gallery")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(files_after, 0, "the files this import wrote are gone");
}

#[tokio::test]
async fn the_thumbnail_is_gm_only_and_never_cached() {
    let t = common::start("ais_media_thumb.db").await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("art/Мира.png", &png())]);
    let (bid, _, job) = review(&t, "v.zip", z).await;
    let idx = job["review"][0]["media"][0]["item_idx"].as_i64().unwrap();
    let path = format!("/api/archive-import/batches/{bid}/items/{idx}/thumb");
    let (st, _, _) = common::send(&t.app, "GET", &path, &player, None, &[]).await;
    assert_eq!(st.as_u16(), 403);
    let (st, _, _) = common::send(&t.app, "GET", &path, "", None, &[]).await;
    assert_eq!(st.as_u16(), 401);
    let (st, h, _) = common::send(&t.app, "GET", &path, &t.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 200);
    assert_eq!(h.get("content-type").unwrap(), "image/png");
    assert_eq!(h.get("cache-control").unwrap(), "private, no-store");
    let (st, _, _) = common::send(&t.app, "GET", &format!("/api/archive-import/batches/{bid}/items/99999/thumb"), &t.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 404);
}
