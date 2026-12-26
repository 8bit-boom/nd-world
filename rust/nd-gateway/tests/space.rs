//! "What takes space" (docs/COMPRESSION_PLAN.md, pass 1) and the warnings at the controls that lower quality or delete.
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::http::StatusCode;
use common::{add_user, login, send, start, TestApp};
use serde_json::Value;

async fn get(t: &TestApp, path: &str) -> Value {
    let (s, _, body) = send(&t.app, "GET", path, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

async fn page(t: &TestApp, path: &str) -> String {
    let (s, _, body) = send(&t.app, "GET", path, &t.gm, None, &[("accept", "text/html")]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    body
}

fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
}

/// Every file below the data folder except the database itself, with its content and time.
fn tree(dir: &Path) -> BTreeMap<PathBuf, (Vec<u8>, std::time::SystemTime)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for e in std::fs::read_dir(at).unwrap().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else if !e.file_name().to_string_lossy().contains(".db") {
                out.insert(e.path(), (std::fs::read(e.path()).unwrap(), e.metadata().unwrap().modified().unwrap()));
            }
        }
    }
    out
}

fn webp(side: u32) -> Vec<u8> {
    webp::Encoder::from_rgb(&vec![9; (side * 3) as usize], side, 1).encode_lossless().to_vec()
}

/// Ten files of known sizes: (path, bytes)
fn fixture(t: &TestApp) {
    let d = t.dir.path();
    // a real 10x1 picture, so that its thumbnail is known to be one; padded to a round size
    let mut small = std::io::Cursor::new(vec![]);
    image::DynamicImage::new_rgb8(10, 1).write_to(&mut small, image::ImageFormat::Png).unwrap();
    let mut picture = small.into_inner();
    picture.resize(1000, 0);
    write(d, "uploads/portraits/a.png", &picture);
    write(d, "uploads/portraits/a_thumb.webp", &webp(10));
    write(d, "uploads/portraits/twin.png", &picture);
    write(d, "uploads/photos/b.JPG", &[2; 3000]);
    write(d, "uploads/video/c.mp4", &[3; 5000]);
    write(d, "uploads/audio/d.wav", &[4; 700]);
    write(d, "uploads/live/7/r1/000000.webm", &[5; 900]);
    write(d, "uploads/books/e.pdf", &[6; 400]);
    write(d, "uploads/props/f.svg", &[7; 1000]);
    write(d, "maps/harbor.json", br#"{"world_id":1}"#);
    write(d, "uploads/maps/harbor.png", &[8; 50]);
    write(d, "pre-upgrade/world-1.db.copy", &[9; 123]);
    write(d, "uploads/_chunks/half", &[9; 999]);
}

#[tokio::test]
async fn only_the_gm_sees_what_takes_space() {
    let t = start("space_gm.db").await;
    add_user(&t, 2, "player@example.test", "player");
    add_user(&t, 3, "assistant@example.test", "assistant");
    let mut cookies = vec![String::new()];
    for who in ["player@example.test", "assistant@example.test"] {
        cookies.push(login(&t, who, &format!("pw-{who}")).await);
    }
    for path in ["/api/space", "/api/space/duplicates", "/api/space/unused"] {
        for cookie in &cookies {
            let (s, _, text) = send(&t.app, "GET", path, cookie, None, &[]).await;
            assert!(s == StatusCode::FORBIDDEN || s == StatusCode::UNAUTHORIZED, "{path}: {s} {text}");
        }
    }
    let (_, _, hub) = send(&t.app, "GET", "/export", &cookies[1], None, &[("accept", "text/html")]).await;
    assert!(!hub.contains("space-card"));
    let hub = page(&t, "/export").await;
    assert!(hub.contains("space-card") && hub.contains("/static/js/space.js"));
}

#[tokio::test]
async fn sizes_are_exact_and_looking_changes_nothing() {
    let t = start("space_sizes.db").await;
    fixture(&t);
    let before = tree(t.dir.path());
    let v = get(&t, "/api/space").await;
    let kinds: BTreeMap<String, (u64, u64)> = v["kinds"].as_array().unwrap().iter().map(|k| (k["kind"].as_str().unwrap().into(), (k["files"].as_u64().unwrap(), k["bytes"].as_u64().unwrap()))).collect();
    let thumb = webp(10).len() as u64;
    let want = [("png", (3, 2050)), ("jpeg", (1, 3000)), ("video", (1, 5000)), ("audio", (1, 700)), ("recording", (1, 900)), ("document", (1, 400)), ("preview", (1, thumb)), ("other", (2, 1014))];
    assert_eq!(kinds, want.iter().map(|(k, v)| (k.to_string(), *v)).collect());
    let files: u64 = want.iter().map(|(_, v)| v.1).sum();
    assert_eq!(v["bytes"].as_u64().unwrap(), v["database"].as_u64().unwrap() + files);
    assert_eq!(v["files"], 11);
    assert_eq!(v["estimate"]["jpeg"], 660);
    assert_eq!(v["estimate"]["png"], 697);
    assert_eq!(v["estimate"]["preview"], thumb);
    assert_eq!(v["estimate"]["wav_files"], 700);
    assert_eq!(v["largest"][0], serde_json::json!({"path": "uploads/video/c.mp4", "bytes": 5000, "kind": "video"}));
    assert_eq!(v["not_in_backups"]["pre_upgrade"], 123);
    assert!(v["choices"]["all"].as_u64() > v["choices"]["no_av"].as_u64());

    let d = get(&t, "/api/space/duplicates").await;
    assert_eq!(d["groups"], serde_json::json!([{"bytes": 1000, "paths": ["uploads/portraits/a.png", "uploads/portraits/twin.png"]}]), "a file of the same size with other content is not one");
    assert_eq!((d["count"].as_u64(), d["extra_bytes"].as_u64()), (Some(1), Some(1000)));
    // a second name of one file is not a duplicate
    std::fs::hard_link(t.dir.path().join("uploads/photos/b.JPG"), t.dir.path().join("uploads/photos/b2.JPG")).unwrap();
    assert_eq!(get(&t, "/api/space/duplicates").await["count"], 1);
    std::fs::remove_file(t.dir.path().join("uploads/photos/b2.JPG")).unwrap();

    get(&t, "/api/space/unused").await;
    assert_eq!(tree(t.dir.path()), before, "looking changes nothing");
}

#[tokio::test]
async fn a_file_that_is_named_somewhere_is_not_listed_as_unused() {
    let t = start("space_unused.db").await;
    fixture(&t);
    let d = t.dir.path();
    write(d, "uploads/named/by name only.png", &[1; 10]);
    write(d, "uploads/named/in_text_thumb.webp", &webp(10));
    write(d, "uploads/named/in_text.png", &[1; 11]);
    write(d, "maps/harbor.json", br#"{"world_id":1,"pins":[{"image":"/uploads/photos/b.JPG"}]}"#);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute_batch(
        "INSERT INTO entities (id, world_id, kind, name, image_url, body) VALUES (101, 1, 'npc', 'Alva', '/uploads/portraits/a.png', 'see /uploads/named/in_text_thumb.webp');
         INSERT INTO video_clips (world_id, name, file_url) VALUES (1, 'Intro', '/uploads/video/c.mp4');
         UPDATE entities SET summary = 'by name only.png' WHERE id = 101;",
    )
    .unwrap();
    let v = get(&t, "/api/space/unused").await;
    let mut listed: Vec<&str> = v["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    listed.sort();
    assert_eq!(listed, ["uploads/audio/d.wav", "uploads/books/e.pdf", "uploads/portraits/twin.png", "uploads/props/f.svg"], "{v}");
    assert_eq!(v["bytes"], 700 + 400 + 1000 + 1000);
}

/// The text of the element with this id, up to the end of its paragraph.
fn element<'a>(html: &'a str, id: &str) -> &'a str {
    let at = html.find(&format!("id=\"{id}\"")).unwrap_or_else(|| panic!("no {id}"));
    &html[at..at + html[at..].find("</p>").unwrap()]
}

#[tokio::test]
async fn every_lossy_or_deleting_control_says_so_beside_it() {
    let t = start("space_hints.db").await;
    let settings = page(&t, "/settings").await;
    assert!(settings.contains("aria-describedby=\"static-format-lossless static-format-lossy static-format-same\""));
    let lossy = element(&settings, "static-format-lossy");
    assert!(lossy.contains("class=\"nd-warn\"") && lossy.contains("Lowers quality: new pictures are saved at 90% quality and the uploaded file is deleted. This cannot be undone. Pictures already here are not changed."));
    assert!(element(&settings, "static-format-same").contains("Same quality: the uploaded file is kept exactly as it is."));
    assert!(element(&settings, "animated-format-note").contains("animated pictures are kept exactly as they are uploaded"));
    assert!(!settings.contains("keeping every frame"), "the old claim that animated pictures are re-encoded is gone");

    let import = page(&t, "/import").await;
    assert!(import.contains("aria-describedby=\"convert-images-hint\""));
    assert!(element(&import, "convert-images-hint").contains("The originals are moved aside and take space until you remove them; until then Undo puts them back."));
    assert!(element(&import, "conversions-remove-hint").contains("This cannot be undone."));
    assert!(import.contains("if (!confirm(about + document.getElementById('convert-images-hint').textContent.trim()))"), "the confirmation repeats the hint");

    let video = page(&t, "/video").await;
    assert!(video.contains("aria-describedby=\"video-convert-hint\""));
    assert!(element(&video, "video-convert-hint").contains("Lowers quality: new videos are re-encoded and the uploaded file is deleted. This cannot be undone."));
    assert!(element(&video, "video-remux-hint").contains("the uploaded file is deleted. This cannot be undone."));

    let backups = page(&t, "/export/auto-backup").await;
    assert_eq!(backups.matches("aria-describedby=\"ab-keep-hint\"").count(), 3);
    assert!(element(&backups, "ab-keep-hint").contains("Backups older than this are deleted from the destination. This cannot be undone."));
    assert!(backups.contains("aria-describedby=\"ab-previews-hint\"") && element(&backups, "ab-previews-hint").contains("Same quality, nothing is deleted."));
    assert!(backups.contains("aria-describedby=\"ab-tight-hint\"") && element(&backups, "ab-tight-hint").contains("Same quality, nothing extra is deleted."));
    assert!(element(&backups, "ab-worlds-off").contains("One world alone cannot be restored from here; the whole server can."));
}
