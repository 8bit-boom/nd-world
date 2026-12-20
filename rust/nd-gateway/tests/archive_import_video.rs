//! Video clips of an archive (docs/IMPORT_PLAN.md IM-14 follow-up): attached hidden to the entity they match like audio, 1 GiB at most each, recorded for
//! Undo and reported per file.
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

fn note(kind: &str, text: &str) -> Vec<u8> {
    format!("---\ntype: {kind}\n---\n{text}\n").into_bytes()
}

fn uploads(t: &common::TestApp) -> std::path::PathBuf {
    t.cfg.db_path.parent().unwrap().join("uploads")
}


const MP4: &[u8] = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isomfake video bytes";

async fn report(t: &common::TestApp, bid: i64) -> Value {
    let (_, v) = call(t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
    v["report"].clone()
}

fn file_of<'a>(rep: &'a Value, path: &str) -> &'a Value {
    rep["files"].as_array().unwrap().iter().find(|f| f["path"] == path).unwrap_or_else(|| panic!("no {path} in {rep}"))
}

#[tokio::test]
async fn a_video_clip_is_attached_hidden_and_undone_with_its_entity() {
    let t = common::start("ais_video_clip.db").await;
    let z = zip_of(&[("Cast/Мира.md", &note("npc", "Captain.")), ("clips/Мира.mp4", MP4), ("clips/other.mp4", MP4)]);
    let (bid, jid, job) = review(&t, "v.zip", z).await;
    assert_eq!(job["review"][0]["media"][0]["class"], "video");
    assert_eq!(job["review"][0]["media"].as_array().unwrap().len(), 1, "only the clip named like the entity");
    let (_, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows_of(&job)}))).await;
    assert_eq!(a["media"]["videos"], 1, "{a}");
    let c = db(&t);
    let (vis, url, eid): (i64, String, i64) = c.query_row("SELECT visible_to_players, file_url, entity_id FROM video_clips WHERE entity_id IS NOT NULL", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!(vis, 0, "hidden from players");
    assert!(url.starts_with("/uploads/video/"), "{url}");
    let name_id: i64 = c.query_row("SELECT id FROM entities WHERE name='Мира'", [], |r| r.get(0)).unwrap();
    assert_eq!(eid, name_id);
    let file = uploads(&t).join("video").join(url.rsplit('/').next().unwrap());
    assert_eq!(std::fs::read(&file).unwrap(), MP4, "the file is kept as it is");
    let rep = report(&t, bid).await;
    assert_eq!(file_of(&rep, "clips/Мира.mp4")["status"], "attached");
    assert_eq!(file_of(&rep, "clips/other.mp4")["status"], "skipped", "a clip that matches nothing stays in the archive");
    let (st, u) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(u["media_removed"], 1, "{u}");
    let n: i64 = c.query_row("SELECT COUNT(*) FROM video_clips WHERE entity_id IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);
    assert!(!file.exists());
}

#[tokio::test]
async fn video_attach_refuses_a_file_over_the_limit_and_a_full_library() {
    use nd_gateway::entity_media::{attach_video, MAX_ARCHIVE_VIDEO_BYTES, MAX_VIDEO_CLIPS};
    let t = common::start("ais_video_limits.db").await;
    let c = db(&t);
    c.execute("INSERT INTO entities (world_id, kind, name, visible_to_players, summary, body) VALUES (1,'character','Мира',0,'s','b')", []).unwrap();
    let eid: i64 = c.query_row("SELECT id FROM entities WHERE name='Мира'", [], |r| r.get(0)).unwrap();
    let dir = t.cfg.db_path.parent().unwrap().join("vt");
    std::fs::create_dir_all(&dir).unwrap();
    // a sparse file one byte over 1 GiB: refused before anything is copied
    let big = dir.join("big.mp4");
    std::fs::File::create(&big).unwrap().set_len(MAX_ARCHIVE_VIDEO_BYTES + 1).unwrap();
    let err = attach_video(&c, &uploads(&t), 1, eid, "Мира", &big, "big.mp4", false).err().unwrap();
    assert!(err.contains("the limit is 1024 MB"), "{err}");
    assert!(!uploads(&t).join("video").exists() || std::fs::read_dir(uploads(&t).join("video")).unwrap().count() == 0);
    // a format that is not a video
    let small = dir.join("a.mp4");
    std::fs::write(&small, MP4).unwrap();
    assert!(attach_video(&c, &uploads(&t), 1, eid, "Мира", &small, "a.avi", false).is_err());
    // the world's cap
    for i in 0..MAX_VIDEO_CLIPS {
        c.execute("INSERT INTO video_clips (world_id, name, file_url, visible_to_players) VALUES (1, ?1, '/uploads/video/x.mp4', 0)", [format!("c{i}")]).unwrap();
    }
    let err = attach_video(&c, &uploads(&t), 1, eid, "Мира", &small, "a.mp4", false).err().unwrap();
    assert!(err.contains("already has"), "{err}");
}
