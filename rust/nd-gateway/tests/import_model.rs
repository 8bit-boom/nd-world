//! Which model an import uses (docs/IMPORT_PLAN.md, owner request E): the model chosen in the dialog, else the Import default of AI Chat > Models > Default
//! Models, else the Assist default, else the system default; a bad model name is refused; the job and the report say which model read the documents.
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tower::ServiceExt;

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



fn zip() -> Vec<u8> {
    zip_of(&[("notes.txt", b"Captain Mira commands the ship Gull from Pier 9. She distrusts the harbor master.")])
}

async fn set_default(t: &common::TestApp, surface: &str, model: &str) {
    let (st, v) = call(t, "POST", "/api/ai/defaults", Some(json!({"surface": surface, "model_id": model}))).await;
    assert_eq!(st, 200, "{v}");
}

/// Upload the zip, start with these options, wait for the review; returns (the model the mock saw first, the batch id, the job id).
async fn run(db: &str, defaults: &[(&str, &str)], options: Value) -> (String, common::TestApp, i64, i64) {
    let (t, studio) = world(db, |_, _| json!({"entities": [mira()]}).to_string()).await;
    for (s, m) in defaults {
        set_default(&t, s, m).await;
    }
    let (st, v) = upload(&t, "v.zip", zip()).await;
    assert_eq!(st, 200, "{v}");
    let id = v["batch"]["id"].as_i64().unwrap();
    let (st, v) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/start"), Some(json!({"options": options}))).await;
    assert_eq!(st, 200, "{v}");
    let v = settle(&t, id).await;
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    wait_job(&t, jid).await;
    let model = studio.seen.lock().unwrap().first().map(|r| r["model"].as_str().unwrap_or("").to_string()).unwrap_or_default();
    (model, t, id, jid)
}



#[tokio::test]
async fn with_no_defaults_the_system_model_is_used() {
    let (model, t, id, jid) = run("im_model_sys.db", &[], json!({})).await;
    assert_eq!(model, "qwen-test");
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    assert_eq!(job["options"]["model_used"], "qwen-test", "the job says which model read the documents");
    let (_, v) = call(&t, "GET", &format!("/api/archive-import/batches/{id}"), None).await;
    assert_eq!(v["report"]["model"], "qwen-test", "and so does the batch report");
}

#[tokio::test]
async fn the_assist_default_is_the_fallback_and_the_import_default_wins() {
    let (model, ..) = run("im_model_assist.db", &[("assist", "m-assist")], json!({})).await;
    assert_eq!(model, "m-assist");
    let (model, ..) = run("im_model_import.db", &[("assist", "m-assist"), ("import", "m-import")], json!({})).await;
    assert_eq!(model, "m-import");
    let (model, ..) = run("im_model_import_only.db", &[("import", "m-import")], json!({})).await;
    assert_eq!(model, "m-import");
}

#[tokio::test]
async fn a_model_chosen_in_the_dialog_beats_every_default_and_is_recorded() {
    let (model, t, _, jid) = run("im_model_chosen.db", &[("assist", "m-assist"), ("import", "m-import")], json!({"model": "m-chosen"})).await;
    assert_eq!(model, "m-chosen");
    let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
    assert_eq!(job["options"]["model"], "m-chosen");
    assert_eq!(job["options"]["model_used"], "m-chosen");
}

#[tokio::test]
async fn a_bad_model_name_is_refused_before_anything_starts() {
    let (t, _) = world("im_model_bad.db", |_, _| json!({"entities": []}).to_string()).await;
    let (_, v) = upload(&t, "v.zip", zip()).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    for bad in [json!("x\u{0}y"), json!("a".repeat(301)), json!(5)] {
        let (st, v) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/start"), Some(json!({"options": {"model": bad}}))).await;
        assert_eq!(st, 400, "{v}");
        assert!(v["detail"].as_str().unwrap().contains("model name"), "{v}");
    }
    // the batch is still startable afterwards
    let (st, v) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/start"), Some(json!({"options": {"model": "  "}}))).await;
    assert_eq!(st, 200, "{v}");
}

#[tokio::test]
async fn the_document_import_route_uses_the_same_choice_and_refuses_bad_names() {
    let (t, studio) = world("im_model_doc.db", |_, _| json!({"entities": [mira()]}).to_string()).await;
    set_default(&t, "import", "m-import").await;
    let (st, v) = call(&t, "GET", "/api/doc-import/options", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["model_default"]["model"].as_str(), v["model_default"]["source"].as_str()), (Some("m-import"), Some("import")), "{v}");
    let req = Request::builder().method("POST").uri("/api/doc-import/files?name=a.txt").header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, 60)
        .body(Body::from("Captain Mira commands the ship Gull from Pier 9 in the harbor.")).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let up: Value = serde_json::from_slice(&to_bytes(resp.into_body(), 1 << 20).await.unwrap()).unwrap();
    let fid = up["file"]["id"].as_i64().unwrap_or_else(|| panic!("{up}"));
    let (st, v) = call(&t, "POST", "/api/doc-import/jobs", Some(json!({"file_ids": [fid], "options": {"model": "q\u{7}"}}))).await;
    assert_eq!(st, 400, "{v}");
    let (st, v) = call(&t, "POST", "/api/doc-import/jobs", Some(json!({"file_ids": [fid], "options": {"model": "m-pick"}}))).await;
    assert_eq!(st, 200, "{v}");
    let jid = v["id"].as_i64().or(v["job_id"].as_i64()).unwrap_or_else(|| panic!("{v}"));
    wait_job(&t, jid).await;
    assert_eq!(studio.seen.lock().unwrap()[0]["model"], "m-pick");
}

#[tokio::test]
async fn the_options_say_where_the_default_comes_from() {
    let (t, _) = world("im_model_options.db", |_, _| String::new()).await;
    let (_, v) = call(&t, "GET", "/api/doc-import/options", None).await;
    assert_eq!((v["model_default"]["model"].as_str(), v["model_default"]["source"].as_str()), (Some("qwen-test"), Some("system")), "{v}");
    set_default(&t, "assist", "m-assist").await;
    let (_, v) = call(&t, "GET", "/api/doc-import/options", None).await;
    assert_eq!((v["model_default"]["model"].as_str(), v["model_default"]["source"].as_str()), (Some("m-assist"), Some("assist")));
    set_default(&t, "import", "m-import").await;
    let (_, v) = call(&t, "GET", "/api/doc-import/options", None).await;
    assert_eq!(v["model_default"]["source"], "import");
    // the Default Models list reports the new surface; clearing it falls back again
    let (_, d) = call(&t, "GET", "/api/ai/defaults", None).await;
    assert_eq!(d["import"], "m-import", "{d}");
    set_default(&t, "import", "").await;
    let (_, v) = call(&t, "GET", "/api/doc-import/options", None).await;
    assert_eq!(v["model_default"]["source"], "assist");
}

#[tokio::test]
async fn a_note_with_frontmatter_defaults_to_the_ai_when_it_is_set_up_and_a_table_does_not() {
    let (t, _) = world("im_model_default_ai.db", |_, _| String::new()).await;
    let z = zip_of(&[("Cast/Мира.md", "---\ntype: npc\n---\nCaptain.\n".as_bytes()), ("t.csv", "Name;Type;Description\nWolf;creature;Grey\n".as_bytes())]);
    let (_, v) = upload(&t, "v.zip", z).await;
    let eff = |p: &str| v["items"].as_array().unwrap().iter().find(|i| i["path"] == p).unwrap()["effective"].as_str().unwrap().to_string();
    assert_eq!(eff("Cast/Мира.md"), "ai");
    assert_eq!(eff("t.csv"), "structured");
    // the estimate follows: the note counts as an AI file
    assert_eq!(v["counts"]["by_choice"]["ai"], 1, "{}", v["counts"]);
}

#[tokio::test]
async fn a_note_set_to_no_ai_is_read_without_the_ai_even_when_the_ai_is_set_up() {
    let (t, studio) = world("im_model_noai.db", |_, _| json!({"entities": []}).to_string()).await;
    let z = zip_of(&[("Cast/Boris.md", "---\ntitle: Boris\ntags: [npc]\n---\nThe harbor master.\n".as_bytes())]);
    let (_, v) = upload(&t, "v.zip", z).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    let idx = v["items"][0]["idx"].as_i64().unwrap();
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/choices"), Some(json!({"items": [{"idx": idx, "choice": "structured"}]}))).await;
    assert_eq!(st, 200, "{r}");
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/start"), Some(json!({"options": {"default_kind": "note"}}))).await;
    assert_eq!(st, 200, "{r}");
    let v = settle(&t, id).await;
    let jid = v["batch"]["doc_job_id"].as_i64().unwrap();
    let job = wait_job(&t, jid).await;
    let names: Vec<&str> = job["review"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["Boris"], "{job}");
    assert!(studio.seen.lock().unwrap().is_empty(), "no model was asked");
}
