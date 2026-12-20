//! Battle maps of an archive (docs/IMPORT_PLAN.md IM-14 follow-up): a .dd2vtt / .uvtt becomes a GM-only schematic through the same core as the
//! `import-uvtt` route; it is reported and undone per file.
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


/// A Universal VTT map with a real picture (10 x 10 squares at 32 px).
fn uvtt() -> Vec<u8> {
    use base64::Engine;
    let img = image::RgbImage::from_pixel(320, 320, image::Rgb([30, 60, 120]));
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
    serde_json::to_vec(&json!({
        "format": 0.3,
        "resolution": {"map_origin": {"x": 0, "y": 0}, "map_size": {"x": 10, "y": 10}, "pixels_per_grid": 32},
        "line_of_sight": [[{"x": 1, "y": 1}, {"x": 5, "y": 1}]],
        "portals": [], "lights": [],
        "environment": {"baked_lighting": true, "ambient_light": "ffffffff"},
        "image": base64::engine::general_purpose::STANDARD.encode(buf.into_inner()),
    })).unwrap()
}

fn schematics(t: &common::TestApp) -> Vec<(i64, String)> {
    let c = db(t);
    // the new world already holds a couple of sample schematics (with no picture of their own): only the ones with a stored .webp are ours
    let mut s = c.prepare("SELECT id, slug FROM schematics WHERE image_url LIKE '/uploads/schematics/%' ORDER BY id").unwrap();
    s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
}

async fn report(t: &common::TestApp, bid: i64) -> Value {
    let (_, v) = call(t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    v["report"].clone()
}

fn file_of<'a>(rep: &'a Value, path: &str) -> &'a Value {
    rep["files"].as_array().unwrap().iter().find(|f| f["path"] == path).unwrap_or_else(|| panic!("no {path} in {rep}"))
}

#[tokio::test]
async fn the_import_uvtt_route_still_makes_a_schematic() {
    let t = common::start("ais_maps_route.db").await;
    let (st, _, body) = common::send_multipart(&t.app, "/maps/schematic/import-uvtt", &t.gm, &[("name", "Crypt of Dust")], Some(("file", "crypt.dd2vtt", "application/json", uvtt()))).await;
    assert_eq!(st.as_u16(), 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["slug"], "crypt-of-dust");
    assert_eq!(v["stats"]["wall_lines"], 1);
    assert_eq!(schematics(&t).len(), 1);
    assert!(uploads(&t).join("schematics").join("crypt-of-dust.webp").exists());
    // a second import of the same name does not clash, and a broken file is refused with a plain message
    let (st, _, body) = common::send_multipart(&t.app, "/maps/schematic/import-uvtt", &t.gm, &[("name", "Crypt of Dust")], Some(("file", "crypt.dd2vtt", "application/json", uvtt()))).await;
    assert_eq!(st.as_u16(), 200, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["slug"], "crypt-of-dust-2");
    let (st, _, body) = common::send_multipart(&t.app, "/maps/schematic/import-uvtt", &t.gm, &[], Some(("file", "bad.dd2vtt", "application/json", b"not json".to_vec()))).await;
    assert_eq!(st.as_u16(), 400, "{body}");
}

#[tokio::test]
async fn a_map_in_an_archive_becomes_a_gm_only_schematic_and_is_reported() {
    let t = common::start("ais_maps_import.db").await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("maps/Арена.dd2vtt", &uvtt())]);
    let (bid, jid, job) = review(&t, "v.zip", z).await;
    // the map was unpacked at once: it matches no entity, so it is not part of the review rows
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    let item = v["items"].as_array().unwrap().iter().find(|i| i["path"] == "maps/Арена.dd2vtt").unwrap();
    assert_eq!((item["class"].as_str(), item["effective"].as_str()), (Some("map"), Some("map")), "{item}");
    assert_eq!(item["status"], "extracted");
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["media"]["maps"], 1, "{a}");
    let list = schematics(&t);
    assert_eq!(list.len(), 1);
    let slug = &list[0].1;
    assert_eq!(slug, "imported-map", "a Cyrillic name has no ASCII slug (the route does the same)");
    let name: String = db(&t).query_row("SELECT name FROM schematics WHERE slug=?1", [slug], |r| r.get(0)).unwrap();
    assert_eq!(name, "Арена");
    assert!(uploads(&t).join("schematics").join(format!("{slug}.webp")).exists());
    // GM-only: a player cannot open it
    let (st, _, _) = common::send(&t.app, "GET", &format!("/maps/schematic/{slug}"), &player, None, &[]).await;
    assert_ne!(st.as_u16(), 200, "a player must not see an imported map");
    let (st, _, _) = common::send(&t.app, "GET", &format!("/maps/schematic/{slug}"), &t.gm, None, &[]).await;
    assert_eq!(st.as_u16(), 200);
    // the report line names the map
    let rep = report(&t, bid).await;
    let f = file_of(&rep, "maps/Арена.dd2vtt");
    assert_eq!(f["status"], "imported", "{f}");
    assert_eq!(f["maps"][0]["slug"], *slug);
    assert_eq!(rep["totals"]["media"]["maps"], 1);
}

#[tokio::test]
async fn undo_of_the_map_file_takes_back_the_map_and_keeps_the_entities() {
    let t = common::start("ais_maps_undo_file.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("maps/Арена.dd2vtt", &uvtt())]);
    let (bid, jid, job) = review(&t, "v.zip", z).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    let idx = v["items"].as_array().unwrap().iter().find(|i| i["path"] == "maps/Арена.dd2vtt").unwrap()["idx"].as_i64().unwrap();
    let file = uploads(&t).join("schematics").join("imported-map.webp");
    assert!(file.exists());
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({"file": idx}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["maps_removed"], 1, "{u}");
    assert_eq!(schematics(&t).len(), 0);
    assert!(!file.exists(), "the picture it wrote is gone");
    let c = db(&t);
    let n: i64 = c.query_row("SELECT COUNT(*) FROM entities WHERE name='Мира'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "the entity stays");
    let rep = report(&t, bid).await;
    assert_eq!(file_of(&rep, "maps/Арена.dd2vtt")["status"], "undone");
}

#[tokio::test]
async fn undo_of_everything_takes_back_the_maps_too_but_not_a_map_edited_since() {
    let t = common::start("ais_maps_undo_all.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("maps/one.dd2vtt", &uvtt()), ("maps/two.dd2vtt", &uvtt())]);
    let (_, jid, job) = review(&t, "v.zip", z).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(schematics(&t).len(), 2);
    // the GM adds an element to one of them
    db(&t).execute("UPDATE schematics SET elements_json='[{\"id\":\"a\"}]' WHERE slug='two'", []).unwrap();
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!((u["maps_removed"].as_i64(), u["maps_left"].as_i64()), (Some(1), Some(1)), "{u}");
    let left: Vec<String> = schematics(&t).into_iter().map(|s| s.1).collect();
    assert_eq!(left, vec!["two".to_string()]);
}

#[tokio::test]
async fn a_broken_map_is_reported_and_the_rest_goes_on() {
    let t = common::start("ais_maps_broken.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("maps/bad.dd2vtt", b"this is not json"), ("maps/good.dd2vtt", &uvtt())]);
    let (bid, jid, job) = review(&t, "v.zip", z).await;
    let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(st, 200, "{a}");
    assert_eq!(a["media"]["maps"], 1, "{a}");
    assert_eq!(a["created"].as_array().unwrap().len(), 1);
    assert_eq!(schematics(&t).len(), 1);
    let rep = report(&t, bid).await;
    let bad = file_of(&rep, "maps/bad.dd2vtt");
    assert_eq!(bad["status"], "failed", "{bad}");
    assert!(bad["why"].as_str().unwrap().contains("not a Universal VTT"), "{bad}");
    assert_eq!(file_of(&rep, "maps/good.dd2vtt")["status"], "imported");
}

#[tokio::test]
async fn a_map_set_to_skip_is_not_imported() {
    let t = common::start("ais_maps_skip.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("maps/one.dd2vtt", &uvtt())]);
    let bid = upload(&t, "v.zip", z).await;
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    let idx = v["items"].as_array().unwrap().iter().find(|i| i["class"] == "map").unwrap()["idx"].as_i64().unwrap();
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{bid}/choices"), Some(json!({"items": [{"idx": idx, "choice": "skip"}]}))).await;
    assert_eq!(st, 200, "{r}");
    call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"default_kind": "note"}}))).await;
    let v = settle(&t, bid).await;
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(schematics(&t).len(), 0);
}
