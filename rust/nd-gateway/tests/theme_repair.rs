//! TH-17: what pass 1 left broken. One test for each repaired bug that the server alone can show (the layout ones are in `browser/theme_contain.test.js`).
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn state(t: &common::TestApp) -> (String, Option<String>) {
    db(t).query_row("SELECT accent, theme_json FROM worlds WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

async fn import(t: &common::TestApp, v: &Value) -> (StatusCode, Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

fn report_count(t: &common::TestApp) -> i64 {
    db(t).query_row("SELECT COUNT(*) FROM world_theme_report WHERE world_id = 1", [], |r| r.get(0)).unwrap()
}

/// B1: a file whose only drawing is refused used to store `{}` over the live theme.
#[tokio::test]
async fn a_file_whose_only_drawing_is_refused_changes_nothing() {
    let t = common::start("thr_b1.db").await;
    assert_eq!(import(&t, &json!({"name": "Keep", "bg": "#101010"})).await.0, StatusCode::OK);
    let before = state(&t);
    let bad = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><script>1</script></svg>";
    for extra in [json!({}), json!({"name": "Only a name"}), json!({"name": "A height", "hero": {"min_height": 300}})] {
        let mut file = json!({"v": 2, "hero": {"emblem": {"layers": [{"asset": "a"}]}}, "assets": {"a": {"type": "svg", "svg": bad}}});
        for (k, v) in extra.as_object().unwrap() {
            if k == "hero" {
                file["hero"]["min_height"] = v["min_height"].clone();
            } else {
                file[k] = v.clone();
            }
        }
        let (s, v) = import(&t, &file).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{file}: {v}");
        assert!(v["notes"].as_array().unwrap().iter().any(|n| n["text"].as_str().unwrap().contains("the drawing \"a\" was not used")), "the reasons are listed: {v}");
        assert_eq!(state(&t), before, "{file}");
    }
    let rows: i64 = db(&t).query_row("SELECT COUNT(*) FROM world_theme_assets", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0);
    // a file that still has a palette is applied, with notes
    let (s, v) = import(&t, &json!({"v": 2, "bg": "#202020", "hero": {"emblem": {"layers": [{"asset": "a"}]}}, "assets": {"a": {"type": "svg", "svg": bad}}})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(state(&t).1.unwrap().contains("#202020"));
}

/// B7: after more than ten changes Clear still knows the accent the world had before its first theme.
#[tokio::test]
async fn clear_finds_the_first_accent_after_twelve_imports() {
    let t = common::start("thr_b7.db").await;
    let first = state(&t).0;
    for i in 0..12 {
        assert_eq!(import(&t, &json!({"name": format!("T{i}"), "accent": "#aa0021", "bg": "#101010"})).await.0, StatusCode::OK);
    }
    assert_eq!(state(&t).0, "#aa0021");
    common::send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await;
    assert_eq!(state(&t), (first, None));
    let pinned: i64 = db(&t).query_row("SELECT COUNT(*) FROM world_theme_history WHERE world_id = 1 AND pinned = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(pinned, 1);
}

/// B7: a database made before the column gets it, and its oldest look without a theme is pinned.
#[test]
fn an_older_history_table_gets_the_pinned_column() {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(
        "CREATE TABLE world_theme_history (id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, created_at INTEGER NOT NULL, user_id INTEGER, label TEXT NOT NULL DEFAULT '', theme_json TEXT, accent TEXT);
         INSERT INTO world_theme_history (world_id, created_at, theme_json, accent) VALUES (1, 1, '{}', '#111111'), (1, 2, NULL, '#222222'), (1, 3, NULL, '#333333'), (2, 4, '', '#444444');",
    )
    .unwrap();
    nd_gateway::startup::ensure_theme_tables(&c).unwrap();
    nd_gateway::startup::ensure_theme_tables(&c).unwrap();
    let ids: Vec<i64> = c.prepare("SELECT id FROM world_theme_history WHERE pinned = 1 ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert_eq!(ids, [2, 4]);
}

/// B8: the report of the last import does not stay on the settings page after the look changed another way.
#[tokio::test]
async fn clear_preset_and_revert_forget_the_report() {
    let t = common::start("thr_b8.db").await;
    let file = json!({"name": "A", "bg": "#101010", "mystery": 1});
    for (path, form) in [("/worlds/1/theme/clear", ""), ("/worlds/1/theme/preset", "preset=gothic"), ("revert", "")] {
        assert_eq!(import(&t, &file).await.0, StatusCode::OK);
        assert_eq!(report_count(&t), 1);
        let path = if path == "revert" {
            let id: i64 = db(&t).query_row("SELECT id FROM world_theme_history WHERE world_id = 1 ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
            format!("/worlds/1/theme/revert/{id}")
        } else {
            path.to_string()
        };
        common::send_form(&t.app, &path, &t.gm, form).await;
        assert_eq!(report_count(&t), 0, "{path}");
        let (_, _, body) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[]).await;
        assert!(!body.contains("id=\"theme-report\""), "{path}");
    }
}

/// B6: the hero says how long its title is, and a very long one is not drawn inside a ring.
#[tokio::test]
async fn the_hero_names_the_title_length_and_draws_a_long_title_over_the_emblem() {
    let t = common::start("thr_b6.db").await;
    let ring = json!({"v": 2, "hero": {"emblem": {"place": "around_title", "layers": [{"builtin": "ouroboros"}]}}});
    assert_eq!(import(&t, &ring).await.0, StatusCode::OK);
    for (title, class) in [("Worm", "hero--emblem-around_title hero--len-s"), ("Chronicles of the Worm", "hero--emblem-around_title hero--len-m"), (&"x".repeat(60), "hero--emblem-around_title hero--len-l"), (&"x".repeat(92), "hero--emblem-behind hero--len-xl")] {
        db(&t).execute("UPDATE worlds SET home_title = ?1 WHERE id = 1", [title]).unwrap();
        let (_, _, body) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
        assert!(body.contains(class), "{title}: {class}");
    }
}

/// B10: a sideways phone JPEG arrives upright.
#[tokio::test]
async fn an_imported_photo_is_turned_by_its_exif() {
    use base64::Engine;
    let t = common::start("thr_b10.db").await;
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::new(40, 20));
    let mut jpg = vec![];
    img.write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
    let app1: &[u8] = b"\xff\xe1\x00\x22Exif\x00\x00II\x2a\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x06\x00\x00\x00\x00\x00\x00\x00";
    let turned = [&jpg[..2], app1, &jpg[2..]].concat();
    let file = json!({"v": 2, "hero": {"emblem": {"layers": [{"asset": "p"}]}}, "assets": {"p": {"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(turned)}}});
    assert_eq!(import(&t, &file).await.0, StatusCode::OK);
    let size: (i64, i64) = db(&t).query_row("SELECT width, height FROM world_theme_assets", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(size, (20, 40));
}

/// B11: a picture is converted while another writer can still write; the import then takes the lock for the rows only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn another_write_gets_in_while_a_theme_picture_is_converted() {
    use base64::Engine;
    let t = common::start("thr_b11.db").await;
    let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(3264, 2448, |x, y| image::Rgb([(x / 16) as u8, (x / 13) as u8, (y / 11) as u8])));
    let mut png = vec![];
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let file = json!({"v": 2, "bg": "#101010", "hero": {"emblem": {"layers": [{"asset": "p"}]}}, "assets": {"p": {"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(png)}}});
    let path = t.cfg.db_path.clone();
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = done.clone();
    // the longest stretch in which the write lock could not be had
    let probe = std::thread::spawn(move || {
        let c = rusqlite::Connection::open(path).unwrap();
        c.busy_timeout(std::time::Duration::ZERO).unwrap();
        let (mut since, mut longest) = (None::<std::time::Instant>, std::time::Duration::ZERO);
        while !flag.load(std::sync::atomic::Ordering::SeqCst) {
            match c.execute_batch("BEGIN IMMEDIATE; ROLLBACK") {
                Ok(()) => since = None,
                Err(_) => longest = longest.max(since.get_or_insert_with(std::time::Instant::now).elapsed()),
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        longest
    });
    let started = std::time::Instant::now();
    let (s, v) = import(&t, &file).await;
    let whole = started.elapsed();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let locked = probe.join().unwrap();
    assert_eq!(s, StatusCode::OK, "{v}");
    eprintln!("import took {whole:?}, the write lock was held for at most {locked:?}");
    assert!(locked < whole / 3, "locked {locked:?} of {whole:?}");
}
