//! RAR (docs/IMPORT_PLAN.md IM-06, behind the `rar` cargo feature): RAR 4 and RAR 5 archives made in the test with the crate's own writer are listed,
//! unpacked and imported without the AI; password-protected, damaged and cut-short ones are refused plainly. Run with `cargo test --features rar`.
#![cfg(feature = "rar")]
mod common;
#[path = "archive_helpers/mod.rs"]
mod archives;
use archives::*;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use rars::ArchiveVersion::{Rar29, Rar50};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn upload(t: &common::TestApp, name: &str, bytes: Vec<u8>) -> (u16, Value) {
    let req = Request::builder().method("POST").uri(format!("/api/archive-import/uploads?name={name}")).header(header::COOKIE, &t.gm).header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let resp = t.app.clone().oneshot(req).await.unwrap();
    let st = resp.status().as_u16();
    (st, serde_json::from_slice(&to_bytes(resp.into_body(), 8 << 20).await.unwrap()).unwrap_or(Value::Null))
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    nd_gateway::doc_import::job::ensure_tables(&c);
    nd_gateway::archive_import::store::ensure_tables(&c);
    c
}

fn vault(v: rars::ArchiveVersion, solid: bool) -> Vec<u8> {
    let notes: Vec<(&str, &[u8])> = vec![
        ("Персонажи/Мира.md", "---\ntype: npc\naliases: [Кэп]\n---\nКапитан «Чайки».\n".as_bytes()),
        ("Места/Pier 9.md", "---\ntype: location\n---\nWhere [[Мира]] docks.\n".as_bytes()),
        ("Bestiary/wolf.md", "---\ntype: monster\n---\nA big wolf.\n".as_bytes()),
    ];
    let list: Vec<(&[u8], &[u8])> = notes.iter().map(|(n, d)| (n.as_bytes(), *d)).collect();
    rar_with(v, &list, solid, None, false)
}

#[tokio::test]
async fn the_dialog_offers_rar_when_the_build_has_it() {
    let t = common::start("ais_rar_opts.db").await;
    let (_, v) = call(&t, "GET", "/api/archive-import/options", None).await;
    assert!(v["formats"].as_array().unwrap().contains(&json!(".rar")), "{v}");
}

#[tokio::test]
async fn rar4_and_rar5_vaults_become_reviewable_entities_without_the_ai() {
    for (n, (v, solid)) in [(Rar29, false), (Rar50, false), (Rar29, true), (Rar50, true)].into_iter().enumerate() {
        let t = common::start(&format!("ais_rar_vault{n}.db")).await;
        let (st, up) = upload(&t, "vault.rar", vault(v, solid)).await;
        assert_eq!(st, 200, "{v:?} solid={solid}: {up}");
        assert_eq!(up["batch"]["format"], "rar");
        let bid = up["batch"]["id"].as_i64().unwrap();
        let paths: Vec<&str> = up["items"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap()).collect();
        assert!(paths.contains(&"Персонажи/Мира.md"), "{paths:?}");
        assert!(up["items"].as_array().unwrap().iter().all(|i| i["effective"] == "structured"), "{up}");
        let (st, r) = call(&t, "POST", &format!("/api/archive-import/batches/{bid}/start"), Some(json!({"options": {"default_kind": "note"}}))).await;
        assert_eq!(st, 200, "{r}");
        let mut batch = Value::Null;
        for _ in 0..400 {
            let (_, b) = call(&t, "GET", &format!("/api/archive-import/batches/{bid}"), None).await;
            if b["batch"]["status"] != "extracting" {
                batch = b;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_eq!(batch["batch"]["status"], "review", "{v:?} solid={solid}: {batch}");
        let jid = batch["batch"]["doc_job_id"].as_i64().unwrap();
        let (_, job) = call(&t, "GET", &format!("/api/doc-import/jobs/{jid}"), None).await;
        let names: Vec<&str> = job["review"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"Мира") && names.contains(&"Pier 9") && names.contains(&"wolf"), "{names:?}");
        let rows: Vec<Value> = job["review"].as_array().unwrap().iter().map(|r| {
            let mut r = r.clone();
            r["include"] = r["tick"].clone();
            r["action"] = r["decision"]["action"].clone();
            r
        }).collect();
        let (st, a) = call(&t, "POST", &format!("/api/doc-import/jobs/{jid}/apply"), Some(json!({"rows": rows}))).await;
        assert_eq!(st, 200, "{a}");
        let c = db(&t);
        let hidden: i64 = c.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Мира','Pier 9','wolf') AND visible_to_players=0", [], |r| r.get(0)).unwrap();
        assert_eq!(hidden, 3, "everything imported is GM-only");
        let rel: i64 = c.query_row("SELECT COUNT(*) FROM entity_relations", [], |r| r.get(0)).unwrap();
        assert!(rel >= 1, "the link between the notes became a relation");
    }
}

#[tokio::test]
async fn password_protected_damaged_and_cut_short_archives_are_refused_plainly() {
    let t = common::start("ais_rar_refused.db").await;
    // headers encrypted: the whole archive is refused
    let entries: Vec<(&[u8], &[u8])> = vec![(b"secret.md", b"top secret top secret")];
    for v in [Rar29, Rar50] {
        let (st, up) = upload(&t, "locked.rar", rar_with(v, &entries, false, Some("pw"), true)).await;
        assert_eq!(st, 422, "{v:?}: {up}");
        assert!(up["detail"].as_str().unwrap().contains("password-protected"), "{up}");
        assert_eq!(up["batch"]["status"], "refused");
    }
    // junk after a good signature
    let (st, up) = upload(&t, "junk.rar", [&b"Rar!\x1a\x07\x01\x00"[..], &[0xABu8; 300][..]].concat()).await;
    assert_eq!(st, 422, "{up}");
    assert!(up["detail"].as_str().unwrap().contains("not a RAR archive"), "{up}");
    // cut in the middle
    let whole = vault(Rar50, false);
    let (st, up) = upload(&t, "cut.rar", whole[..whole.len() / 2].to_vec()).await;
    assert_eq!(st, 422, "{up}");
    assert!(up["detail"].as_str().unwrap().contains("cut short") || up["detail"].as_str().unwrap().contains("damaged"), "{up}");
    // a refusal never blocks the next upload
    assert_eq!(upload(&t, "ok.rar", vault(Rar50, false)).await.0, 200);
}

#[tokio::test]
async fn a_rar_with_an_encrypted_file_lists_it_as_refused_and_the_rest_goes_on() {
    let t = common::start("ais_rar_entry_pw.db").await;
    let entries: Vec<(&[u8], &[u8])> = vec![(b"secret.md", b"top secret top secret")];
    let (st, up) = upload(&t, "partly.rar", rar_with(Rar50, &entries, false, Some("pw"), false)).await;
    assert_eq!(st, 200, "{up}");
    let item = &up["items"][0];
    assert_eq!(item["class"], "unsupported", "{item}");
    assert!(item["reason"].as_str().unwrap().contains("password-protected"), "{item}");
}
