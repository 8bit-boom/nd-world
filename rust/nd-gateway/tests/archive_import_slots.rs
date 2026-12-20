//! At most two archive imports unpack at a time, server-wide, and a waiting or running one can be cancelled and continued (its own test binary: the
//! places are process-wide, and this test holds them).
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn upload(t: &common::TestApp, bytes: Vec<u8>) -> Value {
    let req = Request::builder().method("POST").uri("/api/archive-import/uploads?name=v.zip").header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap()
}

async fn status_of(t: &common::TestApp, id: i64) -> Value {
    call(t, "GET", &format!("/api/archive-import/batches/{id}"), None).await.1
}

async fn until(t: &common::TestApp, id: i64, want: &str) -> Value {
    for _ in 0..200 {
        let v = status_of(t, id).await;
        if v["batch"]["status"] == want {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("batch {id} never became {want}: {}", status_of(t, id).await["batch"]);
}

#[tokio::test]
async fn a_waiting_batch_can_be_cancelled_and_continued_and_only_two_run_at_once() {
    let t = common::start("ais_slots.db").await;
    common::point_ai_at(&t, "http://127.0.0.1:9");
    let v = upload(&t, zip_of(&[("a.md", b"Captain Mira commands the Gull from Pier 9."), ("b.txt", b"Pier 9 is where the ferry ends.")])).await;
    let id = v["batch"]["id"].as_i64().unwrap();
    // the two places are taken: the batch waits, and unpacks nothing
    let (g1, g2) = (nd_gateway::archive_import::run::occupy_slot(), nd_gateway::archive_import::run::occupy_slot());
    assert_eq!(call(&t, "POST", &format!("/api/archive-import/batches/{id}/start"), Some(json!({}))).await.0, 200);
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let v = status_of(&t, id).await;
    assert_eq!(v["batch"]["status"], "extracting", "{}", v["batch"]);
    assert!(v["items"].as_array().unwrap().iter().all(|i| i["status"] != "extracted"), "nothing was unpacked while waiting");
    // cancel: the waiting worker gives up
    let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{id}/cancel"), Some(json!({}))).await;
    assert_eq!((st, r["ok"].as_bool()), (200, Some(true)), "{r}");
    let v = until(&t, id, "interrupted").await;
    assert!(v["batch"]["note"].as_str().unwrap().contains("Continue"), "{}", v["batch"]);
    assert!(v["items"].as_array().unwrap().iter().all(|i| i["status"] == "queued" || i["status"] == "listed"));
    // a batch that is not unpacking cannot be cancelled
    assert_eq!(call(&t, "POST", &format!("/api/archive-import/batches/{id}/cancel"), Some(json!({}))).await.1["ok"], false);
    // one place free: Continue finishes it
    drop(g1);
    assert_eq!(call(&t, "POST", &format!("/api/archive-import/batches/{id}/continue"), Some(json!({}))).await.0, 200);
    let v = until(&t, id, "review").await;
    assert!(v["items"].as_array().unwrap().iter().filter(|i| i["effective"] == "ai").all(|i| i["status"] == "extracted"), "{v}");
    drop(g2);
}
