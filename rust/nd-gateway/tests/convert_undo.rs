//! The reversible "Bulk Image Format Conversion" (docs/COMPRESSION_PLAN.md, pass 8).
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use common::{add_user, login, send, start, TestApp};
use serde_json::{json, Value};

fn db(t: &TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

async fn call(t: &TestApp, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (s, _, out) = send(&t.app, method, path, cookie, body, &[]).await;
    (s, serde_json::from_str(&out).unwrap_or(Value::String(out)))
}

async fn convert(t: &TestApp, more: Value) -> Value {
    let mut body = json!({"format": "webp", "quality": 80});
    body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    let (s, v) = call(t, &t.gm, "POST", "/api/import/convert-images", Some(body)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v
}

/// A picture that lossy WebP makes much smaller.
fn picture(path: &Path, shade: u8) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut seed = shade as u32;
    let img = image::RgbImage::from_fn(300, 200, |x, y| {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        image::Rgb([(x / 2) as u8, y as u8, shade.wrapping_add((seed >> 28) as u8)])
    });
    img.save(path).unwrap();
}

fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for e in std::fs::read_dir(at).unwrap().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                out.insert(e.path().strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(e.path()).unwrap());
            }
        }
    }
    out
}

fn rows(t: &TestApp) -> Vec<String> {
    let c = db(t);
    let mut q = c
        .prepare(
            "SELECT 'e' || id || image_url FROM entities WHERE image_url IS NOT NULL UNION ALL SELECT 'c' || id || portrait_url FROM player_characters
             UNION ALL SELECT 's' || id || COALESCE(image_url, '') || COALESCE(elements_json, '') FROM schematics UNION ALL SELECT 'b' || id || nodes_json FROM invest_boards
             UNION ALL SELECT 'a' || id || image_urls_json FROM image_albums",
        )
        .unwrap();
    q.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

/// One picture for every kind of reference, plus one shared and one that would not get smaller.
fn seed(t: &TestApp) -> PathBuf {
    let up = t.dir.path().join("uploads");
    for (n, rel) in ["portraits/a.png", "portraits/p.png", "schematics/bg.png", "schematics/embeds/e.png", "boards/card.png", "images/al.png", "maps/harbor.png"].iter().enumerate() {
        picture(&up.join(rel), n as u8 * 30);
    }
    // saved at the lowest quality: any new version is larger
    let mut low = std::fs::File::create(up.join("portraits/tiny.jpg")).unwrap();
    let flat = image::RgbImage::from_fn(256, 256, |x, y| image::Rgb([(x * 7 + y * 13) as u8; 3]));
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut low, 1).encode_image(&flat).unwrap();
    std::fs::create_dir_all(t.dir.path().join("maps")).unwrap();
    std::fs::write(t.dir.path().join("maps/harbor.json"), r#"{"world_id":1,"name":"Harbor"}"#).unwrap();
    db(t).execute_batch(
        r#"INSERT INTO entities (id, world_id, kind, name, image_url) VALUES (101, 1, 'npc', 'Alva', '/uploads/portraits/a.png'), (102, 1, 'npc', 'Twin', '/uploads/portraits/a.png'), (103, 1, 'npc', 'Tiny', '/uploads/portraits/tiny.jpg');
           INSERT INTO player_characters (id, world_id, name, portrait_url) VALUES (11, 1, 'Pia', '/uploads/portraits/p.png');
           INSERT INTO schematics (id, world_id, slug, name, image_url, elements_json) VALUES (5, 1, 'deck', 'Deck', '/uploads/schematics/bg.png', '[{"type": "image", "href": "/uploads/schematics/embeds/e.png"}]');
           INSERT INTO invest_boards (id, world_id, slug, name, nodes_json) VALUES (7, 1, 'case', 'Case', '[{"title": "Clue", "image_url": "/uploads/boards/card.png"}]');
           INSERT INTO image_albums (id, world_id, name, image_urls_json) VALUES (9, 1, 'Views', '["/uploads/images/al.png"]');"#,
    )
    .unwrap();
    up
}

async fn batches(t: &TestApp) -> Vec<Value> {
    let (s, v) = call(t, &t.gm, "GET", "/api/import/conversions", None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["batches"].as_array().unwrap().clone()
}

#[tokio::test]
async fn convert_then_undo_gives_back_the_same_rows_and_bytes() {
    let t = start("convert_undo.db").await;
    let up = seed(&t);
    let (files, references) = (tree(&up), rows(&t));

    let about = convert(&t, json!({"preview": true})).await;
    assert_eq!(about["files"], 8, "{about}");
    assert!(about["estimated_bytes"].as_u64().unwrap() < about["bytes"].as_u64().unwrap(), "{about}");
    assert_eq!((tree(&up), rows(&t)), (files.clone(), references.clone()), "a preview changes nothing");

    let done = convert(&t, json!({})).await;
    assert_eq!(done["converted"], 8, "{done}");
    let batch = done["batch"].as_str().unwrap().to_string();
    assert!(up.join("portraits/tiny.jpg").is_file() && !up.join("portraits/tiny.webp").exists(), "not smaller: left alone");
    assert!(!up.join("portraits/a.png").exists() && up.join("portraits/a.webp").is_file());
    assert_eq!(std::fs::read(up.join("_originals").join(&batch).join("portraits/a.png")).unwrap(), files[Path::new("portraits/a.png")]);
    assert!(rows(&t).iter().any(|r| r.contains("/uploads/schematics/embeds/e.webp")));

    // players are never sent an original; the GM may look
    add_user(&t, 2, "player@example.test", "player");
    let player = login(&t, "player@example.test", "pw-player@example.test").await;
    let url = format!("/uploads/_originals/{batch}/portraits/a.png");
    assert_eq!(send(&t.app, "GET", &url, &player, None, &[]).await.0, StatusCode::NOT_FOUND);
    assert_eq!(send(&t.app, "GET", "/uploads/portraits/a.webp", &player, None, &[]).await.0, StatusCode::OK);
    assert_eq!(send(&t.app, "GET", &url, &t.gm, None, &[]).await.0, StatusCode::OK);
    for (method, path) in [("GET", "/api/import/conversions".to_string()), ("POST", format!("/api/import/conversions/{batch}/undo")), ("POST", format!("/api/import/conversions/{batch}/remove"))] {
        assert_eq!(call(&t, &player, method, &path, None).await.0, StatusCode::FORBIDDEN, "{path}");
    }

    let list = batches(&t).await;
    assert_eq!((list.len(), list[0]["originals"].as_u64()), (1, Some(7)), "{list:?}");
    let (s, v) = call(&t, &t.gm, "POST", &format!("/api/import/conversions/{batch}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((v["restored"].as_u64(), v["skipped_files"].clone(), v["changed_since"].clone()), (Some(7), json!([]), json!([])), "{v}");
    assert_eq!(rows(&t), references);
    let now = tree(&up);
    assert_eq!(now.keys().collect::<Vec<_>>(), files.keys().collect::<Vec<_>>());
    for (k, v) in &files {
        assert!(now[k] == *v, "{k:?} differs");
    }
    assert!(batches(&t).await.is_empty());
    // and it can be done again
    assert_eq!(convert(&t, json!({})).await["converted"], 8);
}

#[tokio::test]
async fn what_changed_since_is_left_alone_and_removing_is_a_step_of_its_own() {
    let t = start("convert_changed.db").await;
    let up = seed(&t);
    let done = convert(&t, json!({})).await;
    let batch = done["batch"].as_str().unwrap().to_string();
    db(&t).execute("UPDATE entities SET image_url = '/uploads/portraits/other.png' WHERE id = 101", []).unwrap();
    picture(&up.join("boards/card.png"), 200); // another file has taken the place
    let newer = std::fs::read(up.join("boards/card.png")).unwrap();
    let (s, v) = call(&t, &t.gm, "POST", &format!("/api/import/conversions/{batch}/undo"), None).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["skipped_files"], json!(["boards/card.png"]), "{v}");
    assert_eq!(v["changed_since"].as_array().unwrap().len(), 1, "{v}");
    let now = rows(&t).join("\n");
    assert!(now.contains("e101/uploads/portraits/other.png") && now.contains("e102/uploads/portraits/a.png") && now.contains("/uploads/boards/card.webp"), "{now}");
    assert_eq!(std::fs::read(up.join("boards/card.png")).unwrap(), newer);
    let held = up.join("_originals").join(&batch).join("boards/card.png");
    assert!(held.is_file(), "its original is kept");
    let list = batches(&t).await;
    assert_eq!((list[0]["state"].as_str(), list[0]["originals"].as_u64()), (Some("partly_undone"), Some(1)), "{list:?}");

    let (s, v) = call(&t, &t.gm, "POST", &format!("/api/import/conversions/{batch}/remove"), None).await;
    assert_eq!((s, v["removed"].as_u64()), (StatusCode::OK, Some(1)), "{v}");
    assert!(!held.exists() && up.join("boards/card.webp").is_file());
    assert!(batches(&t).await.is_empty());
    assert_eq!(call(&t, &t.gm, "POST", "/api/import/conversions/..%2F..%2Fportraits/remove", None).await.0, StatusCode::NOT_FOUND);
}

/// A stop at each step of a conversion, made by putting the files and the journal back into the state of that step: undo (or the next run) loses nothing.
#[tokio::test]
async fn a_stop_in_the_middle_loses_nothing() {
    for step in ["references_not_written", "originals_not_moved", "still_converting"] {
        let t = start(&format!("convert_stop_{step}.db")).await;
        let up = seed(&t);
        let (files, references) = (tree(&up), rows(&t));
        let done = convert(&t, json!({})).await;
        let batch = done["batch"].as_str().unwrap().to_string();
        let dir = up.join("_originals").join(&batch);
        let journal_path = dir.join("journal.json");
        let mut journal: Value = serde_json::from_slice(&std::fs::read(&journal_path).unwrap()).unwrap();
        // the originals are still in their places
        for f in journal["files"].as_array().unwrap() {
            let rel = f["original"].as_str().unwrap();
            std::fs::rename(dir.join(rel), up.join(rel)).unwrap();
        }
        journal["state"] = json!("planned");
        if step != "originals_not_moved" {
            let c = db(&t);
            c.execute_batch(
                r#"UPDATE entities SET image_url = replace(image_url, '.webp', '.png'); UPDATE player_characters SET portrait_url = replace(portrait_url, '.webp', '.png');
                   UPDATE schematics SET image_url = replace(image_url, '.webp', '.png'), elements_json = replace(elements_json, '.webp', '.png');
                   UPDATE invest_boards SET nodes_json = replace(nodes_json, '.webp', '.png'); UPDATE image_albums SET image_urls_json = replace(image_urls_json, '.webp', '.png');"#,
            )
            .unwrap();
        }
        if step == "still_converting" {
            journal["state"] = json!("converting");
            journal["references"] = json!([]);
        }
        std::fs::write(&journal_path, journal.to_string()).unwrap();

        if step == "still_converting" {
            // the next run clears what was made and starts over
            assert!(batches(&t).await.is_empty());
            let again = convert(&t, json!({})).await;
            assert_eq!(again["converted"], 8, "{step}: {again}");
            assert!(!dir.exists());
            let batch = again["batch"].as_str().unwrap();
            call(&t, &t.gm, "POST", &format!("/api/import/conversions/{batch}/undo"), None).await;
        } else {
            let (s, v) = call(&t, &t.gm, "POST", &format!("/api/import/conversions/{batch}/undo"), None).await;
            assert_eq!(s, StatusCode::OK, "{step}: {v}");
            assert_eq!(v["changed_since"], json!([]), "{step}: {v}");
        }
        assert_eq!(rows(&t), references, "{step}");
        let now = tree(&up);
        assert_eq!(now.keys().collect::<Vec<_>>(), files.keys().collect::<Vec<_>>(), "{step}");
        assert!(now == files, "{step}");
    }
}

#[tokio::test]
async fn a_file_that_already_has_the_new_name_is_never_overwritten() {
    let t = start("convert_taken.db").await;
    let up = seed(&t);
    std::fs::write(up.join("portraits/a.webp"), b"somebody else's picture").unwrap();
    let done = convert(&t, json!({})).await;
    assert_eq!(done["converted"], 6, "{done}");
    assert_eq!(std::fs::read(up.join("portraits/a.webp")).unwrap(), b"somebody else's picture");
    assert!(up.join("portraits/a.png").is_file());
}

async fn batch_action(t: &TestApp, batch: &str, action: &str) -> (StatusCode, Value) {
    call(t, &t.gm, "POST", &format!("/api/import/conversions/{batch}/{action}"), None).await
}

fn one(t: &TestApp, sql: &str) -> String {
    db(t).query_row(sql, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn an_original_that_something_else_shows_stays_where_it_is() {
    let t = start("convert_named.db").await;
    let up = seed(&t);
    picture(&up.join("portraits/пара ночи.png"), 77);
    db(&t)
        .execute_batch(
            r#"INSERT INTO worlds (id, slug, name) VALUES (60, 'other', 'Other');
               INSERT INTO entities (id, world_id, kind, name, body) VALUES (201, 60, 'npc', 'Elsewhere', 'see ![x](/uploads/portraits/p.png)');
               INSERT INTO entities (id, world_id, kind, name, media_images_json) VALUES (202, 1, 'npc', 'Gallery', '[{"url": "/uploads/images/al.png"}]');
               UPDATE entities SET image_url = '/uploads/portraits/пара ночи.png' WHERE id = 103;
               UPDATE entities SET body = '![n](/uploads/portraits/%D0%BF%D0%B0%D1%80%D0%B0%20%D0%BD%D0%BE%D1%87%D0%B8.png)' WHERE id = 101;
               UPDATE entities SET body = 'the harbour ![m](/uploads/maps/harbor.png)' WHERE id = 102;
               INSERT INTO media_titles (world_id, url, title) VALUES (1, '/uploads/portraits/a.png', 'Alva at night');"#,
        )
        .unwrap();
    let done = convert(&t, json!({})).await;
    for kept in ["portraits/p.png", "images/al.png", "portraits/пара ночи.png", "maps/harbor.png"] {
        assert!(up.join(kept).is_file(), "{kept} is still shown somewhere");
    }
    assert!(!up.join("maps/harbor.webp").exists(), "the map shows its original: the new picture is not left beside it");
    assert!(done["originals_kept"].as_u64().unwrap() >= 4, "{done}");
    assert!(!up.join("portraits/a.png").exists(), "what only the converted rows named is moved");
    assert_eq!(one(&t, "SELECT url FROM media_titles"), "/uploads/portraits/a.webp", "a title goes with its picture");

    // named again after the conversion: "Remove originals" puts it back instead of deleting it
    let batch = done["batch"].as_str().unwrap();
    db(&t).execute("INSERT INTO entity_notes (entity_id, content) VALUES (201, '![b](/uploads/boards/card.png)')", []).unwrap();
    let (s, v) = batch_action(&t, batch, "remove").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(up.join("boards/card.png").is_file() && v["kept"].as_array().unwrap().contains(&json!("boards/card.png")), "{v}");
}

#[tokio::test]
async fn an_earlier_revision_still_finds_its_picture() {
    let t = start("convert_history.db").await;
    let up = seed(&t);
    let done = convert(&t, json!({})).await;
    let batch = done["batch"].as_str().unwrap();
    let restore = |t: &TestApp| {
        let c = db(t);
        let rev: i64 = c.query_row("SELECT MIN(rev) FROM entity_revisions WHERE entity_id = 101", [], |r| r.get(0)).unwrap();
        rev
    };
    let rev = restore(&t);
    // while the original is held it comes back
    let (s, v) = call(&t, &t.gm, "POST", &format!("/api/entity/101/revisions/{rev}/restore"), Some(json!({"force": true}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(one(&t, "SELECT image_url FROM entities WHERE id = 101"), "/uploads/portraits/a.png");
    assert!(up.join("portraits/a.png").is_file());

    // once removed, the revision gets the picture that replaced it
    std::fs::remove_file(up.join("portraits/a.png")).unwrap();
    db(&t).execute("UPDATE entities SET image_url = '/uploads/portraits/a.webp' WHERE id = 101", []).unwrap();
    let (s, v) = batch_action(&t, batch, "remove").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let (s, v) = call(&t, &t.gm, "POST", &format!("/api/entity/101/revisions/{rev}/restore"), Some(json!({"force": true}))).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(one(&t, "SELECT image_url FROM entities WHERE id = 101"), "/uploads/portraits/a.webp");
}

#[tokio::test]
async fn undo_never_touches_a_picture_uploaded_after_the_conversion() {
    let t = start("convert_newer.db").await;
    let up = seed(&t);
    let done = convert(&t, json!({})).await;
    let batch = done["batch"].as_str().unwrap();
    // uploads under the fixed names a map and a schematic use
    picture(&up.join("maps/harbor.webp"), 211);
    picture(&up.join("schematics/bg.webp"), 212);
    let newer = (std::fs::read(up.join("maps/harbor.webp")).unwrap(), std::fs::read(up.join("schematics/bg.webp")).unwrap());
    let (s, v) = batch_action(&t, batch, "undo").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let skipped = v["skipped_files"].to_string();
    assert!(skipped.contains("maps/harbor.png") && skipped.contains("schematics/bg.png"), "{v}");
    assert_eq!((std::fs::read(up.join("maps/harbor.webp")).unwrap(), std::fs::read(up.join("schematics/bg.webp")).unwrap()), newer);
    assert!(!up.join("maps/harbor.png").exists(), "the original would hide the new map");
    assert_eq!(one(&t, "SELECT image_url FROM schematics WHERE id = 5"), "/uploads/schematics/bg.webp");
}

#[tokio::test]
async fn a_conversion_that_a_later_one_built_on_is_not_undone_first() {
    let t = start("convert_order.db").await;
    let up = seed(&t);
    let first = convert(&t, json!({"format": "jpg", "quality": 95})).await;
    let second = convert(&t, json!({"format": "webp", "quality": 30})).await;
    let (first, second) = (first["batch"].as_str().unwrap(), second["batch"].as_str().unwrap());
    let files = tree(&up);
    let (s, v) = batch_action(&t, first, "undo").await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert!(tree(&up) == files);
    assert_eq!(batch_action(&t, second, "undo").await.0, StatusCode::OK);
    assert_eq!(batch_action(&t, first, "undo").await.0, StatusCode::OK);
    assert_eq!(one(&t, "SELECT image_url FROM entities WHERE id = 101"), "/uploads/portraits/a.png");
}

#[tokio::test]
async fn what_was_edited_while_the_pictures_were_converted_is_not_written_over() {
    let t = start("convert_edit.db").await;
    seed(&t);
    // a change that lands after the rows were first read and before the board is written
    db(&t)
        .execute_batch(
            r#"CREATE TRIGGER meanwhile AFTER UPDATE OF image_url ON entities WHEN new.id = 101 BEGIN
                 UPDATE invest_boards SET nodes_json = '[{"title": "Clue", "image_url": "/uploads/boards/card.png"}, {"title": "Added meanwhile"}]' WHERE id = 7;
               END"#,
        )
        .unwrap();
    convert(&t, json!({})).await;
    let nodes = one(&t, "SELECT nodes_json FROM invest_boards WHERE id = 7");
    assert!(nodes.contains("Added meanwhile") && nodes.contains("/uploads/boards/card.webp"), "{nodes}");
}

#[tokio::test]
async fn a_conversion_that_never_wrote_its_references_leaves_no_stray_files() {
    let t = start("convert_orphan.db").await;
    let up = seed(&t);
    let files = tree(&up);
    let done = convert(&t, json!({})).await;
    let batch = done["batch"].as_str().unwrap();
    let dir = up.join("_originals").join(batch);
    let mut journal: Value = serde_json::from_slice(&std::fs::read(dir.join("journal.json")).unwrap()).unwrap();
    for f in journal["files"].as_array().unwrap() {
        let rel = f["original"].as_str().unwrap();
        std::fs::rename(dir.join(rel), up.join(rel)).unwrap();
    }
    journal["state"] = json!("planned");
    std::fs::write(dir.join("journal.json"), journal.to_string()).unwrap();
    db(&t)
        .execute_batch(
            r#"UPDATE entities SET image_url = replace(image_url, '.webp', '.png'); UPDATE player_characters SET portrait_url = replace(portrait_url, '.webp', '.png');
               UPDATE schematics SET image_url = replace(image_url, '.webp', '.png'), elements_json = replace(elements_json, '.webp', '.png');
               UPDATE invest_boards SET nodes_json = replace(nodes_json, '.webp', '.png'); UPDATE image_albums SET image_urls_json = replace(image_urls_json, '.webp', '.png');"#,
        )
        .unwrap();
    // the next conversion, to another format
    let again = convert(&t, json!({"format": "jpg", "quality": 40})).await;
    assert!(!dir.exists(), "{again}");
    let stray: Vec<_> = tree(&up).into_keys().filter(|k| k.extension().is_some_and(|e| e == "webp") && !files.contains_key(k)).collect();
    assert!(stray.is_empty(), "{stray:?}");
}

#[tokio::test]
async fn an_original_is_not_deleted_when_its_replacement_is_broken() {
    let t = start("convert_broken.db").await;
    let up = seed(&t);
    let done = convert(&t, json!({})).await;
    let batch = done["batch"].as_str().unwrap();
    std::fs::write(up.join("portraits/a.webp"), b"RIFF").unwrap();
    let (s, v) = batch_action(&t, batch, "remove").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["kept"], json!(["portraits/a.png"]), "{v}");
    assert!(up.join("_originals").join(batch).join("portraits/a.png").is_file());
    assert_eq!(batches(&t).await[0]["originals"], 1);
}
