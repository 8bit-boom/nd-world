//! TH-09: theme bundles (`.ndtheme`), copying the look of another world, and what a hostile bundle cannot do.

mod common;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use base64::Engine;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use tower::ServiceExt;

async fn get_bytes(t: &common::TestApp, path: &str, cookie: &str) -> (StatusCode, String, Vec<u8>) {
    let mut req = Request::builder().method("GET").uri(path);
    if !cookie.is_empty() {
        req = req.header(header::COOKIE, cookie);
    }
    let r = t.app.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let (parts, body) = r.into_parts();
    let name = parts.headers.get(header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    (parts.status, name, to_bytes(body, 64 * 1024 * 1024).await.unwrap().to_vec())
}

async fn upload(t: &common::TestApp, path: &str, cookie: &str, name: &str, bytes: Vec<u8>, fields: &[(&str, &str)]) -> (StatusCode, Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, path, cookie, fields, Some(("file", name, "application/octet-stream", bytes)), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

async fn import(t: &common::TestApp, bytes: Vec<u8>) -> (StatusCode, Value) {
    upload(t, "/worlds/1/theme/import", &t.gm, "t.ndtheme", bytes, &[("font_rights", "1")]).await
}

fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, bytes) in files {
        z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        z.write_all(bytes).unwrap();
    }
    z.finish().unwrap().into_inner()
}

/// Puts `to` where `from` (the same length) stands, in the local header and in the central directory.
fn rename(mut zip: Vec<u8>, from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut at = 0;
    let mut n = 0;
    while at + from.len() <= zip.len() {
        if &zip[at..at + from.len()] == from.as_bytes() {
            zip[at..at + from.len()].copy_from_slice(to.as_bytes());
            n += 1;
        }
        at += 1;
    }
    assert_eq!(n, 2, "{from}");
    zip
}

/// Marks every entry as encrypted.
fn lock(mut zip: Vec<u8>) -> Vec<u8> {
    for i in 0..zip.len().saturating_sub(10) {
        if zip[i..].starts_with(b"PK\x03\x04") {
            zip[i + 6] |= 1;
        } else if zip[i..].starts_with(b"PK\x01\x02") {
            zip[i + 8] |= 1;
        }
    }
    zip
}

fn with_link(theme: &[u8]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    z.start_file("theme.json", zip::write::SimpleFileOptions::default()).unwrap();
    z.write_all(theme).unwrap();
    z.add_symlink("assets/a.png", "/etc/passwd", zip::write::SimpleFileOptions::default()).unwrap();
    z.finish().unwrap().into_inner()
}

fn unzip(bytes: &[u8]) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    (0..z.len())
        .map(|i| {
            let mut f = z.by_index(i).unwrap();
            let mut out = vec![];
            f.read_to_end(&mut out).unwrap();
            (f.name().to_string(), out)
        })
        .collect()
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn row(t: &common::TestApp, world: i64) -> Value {
    let s: Option<String> = db(t).query_row("SELECT theme_json FROM worlds WHERE id = ?1", [world], |r| r.get(0)).unwrap();
    serde_json::from_str(&s.unwrap_or_else(|| "null".into())).unwrap()
}

/// The asset files a theme row names, by asset name, as hashes.
fn hashes(t: &common::TestApp, theme: &Value) -> std::collections::BTreeMap<String, String> {
    theme["assets"].as_object().unwrap().iter().map(|(n, a)| (n.clone(), sha(&std::fs::read(t.dir.path().join(a["url"].as_str().unwrap().trim_start_matches('/'))).unwrap()))).collect()
}

/// The theme row without what differs between servers: asset ids and addresses.
fn look(theme: &Value) -> Value {
    let mut v = theme.clone();
    let ids: Vec<(i64, String)> = theme["assets"].as_object().map(|m| m.iter().map(|(n, a)| (a["id"].as_i64().unwrap(), n.clone())).collect()).unwrap_or_default();
    if let Some(assets) = v.get_mut("assets").and_then(Value::as_object_mut) {
        for a in assets.values_mut() {
            let o = a.as_object_mut().unwrap();
            o.remove("id");
            o.remove("url");
        }
    }
    let mut text = v.to_string();
    for (id, name) in ids {
        text = text.replace(&format!("nd-theme-{id}"), &format!("nd-theme-({name})"));
    }
    serde_json::from_str(&text).unwrap()
}

fn files_under(dir: &std::path::Path) -> Vec<String> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            out.extend(files_under(&e.path()));
        } else {
            out.push(e.path().to_string_lossy().to_string());
        }
    }
    out
}

const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><circle cx='5' cy='5' r='4' fill='#ccd'/></svg>";

fn png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 4) as u8, (y * 5) as u8, 90]));
    let mut out = std::io::Cursor::new(vec![]);
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn font() -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/theme/fonts/cinzel-latin-700-normal.woff2")).unwrap()
}

fn rich() -> Value {
    let b = |v: &[u8]| base64::engine::general_purpose::STANDARD.encode(v);
    json!({"v": 2, "name": "Rich", "accent": "#aa33cc", "bg": "#101018", "font": "'Exo 2', sans-serif", "font_display": "hand, cursive",
        "hero": {"emblem": {"layers": [{"asset": "moon"}]}}, "surfaces": {"display": {"paper": "parchment"}},
        "backgrounds": {"page": {"layers": [{"asset": "sky"}]}},
        "assets": {"moon": {"type": "svg", "svg": SVG}, "sky": {"type": "image", "data": b(&png())}, "hand": {"type": "font", "data": b(&font())}}})
}

#[tokio::test]
async fn a_bundle_carries_the_look_and_the_same_files_to_another_server() {
    let a = common::start("thb_a.db").await;
    let (s, v) = upload(&a, "/worlds/1/theme/import", &a.gm, "t.json", rich().to_string().into_bytes(), &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let here = row(&a, 1);
    assert_eq!(here["assets"].as_object().unwrap().len(), 3, "{here}\n{v}");

    let (s, name, bundle) = get_bytes(&a, "/worlds/1/theme/export.ndtheme", &a.gm).await;
    assert_eq!(s, StatusCode::OK);
    assert!(name.starts_with("attachment; filename=\"") && name.ends_with(".ndtheme\""), "{name}");
    let files = unzip(&bundle);
    assert_eq!(files.keys().map(String::as_str).collect::<Vec<_>>(), ["LICENSES.txt", "assets/hand.woff2", "assets/moon.svg", "assets/sky.webp", "theme.json"]);
    let theme: Value = serde_json::from_slice(&files["theme.json"]).unwrap();
    assert_eq!(theme["assets"]["sky"], json!({"type": "image", "file": "assets/sky.webp"}));
    assert!(theme.to_string().find("/uploads/").is_none(), "no address of this server: {theme}");
    let licences = String::from_utf8_lossy(&files["LICENSES.txt"]);
    assert!(licences.contains("assets/hand.woff2") && licences.contains("Exo 2"), "{licences}");
    let stored = hashes(&a, &here);
    for (asset, file) in [("hand", "assets/hand.woff2"), ("moon", "assets/moon.svg"), ("sky", "assets/sky.webp")] {
        assert_eq!(sha(&files[file]), stored[asset], "{asset}");
    }

    let b = common::start("thb_b.db").await;
    let (s, v) = import(&b, bundle.clone()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let there = row(&b, 1);
    assert_eq!(look(&there), look(&here));
    assert_eq!(hashes(&b, &there), stored, "the same files");
    let (_, _, again) = get_bytes(&b, "/worlds/1/theme/export.ndtheme", &b.gm).await;
    let again = unzip(&again);
    for (name, bytes) in &files {
        assert_eq!(sha(&again[name]), sha(bytes), "{name}");
    }
    // nothing is left of the unpacking
    assert_eq!(files_under(&b.dir.path().join("uploads/_gateway")), Vec::<String>::new());
    assert_eq!(std::fs::read_dir(b.dir.path().join("uploads/_gateway")).unwrap().count(), 0);

    // without the yes about fonts the font stays out; the rest comes, and a zip made by hand with a skipped file says so
    let c = common::start("thb_c.db").await;
    let extra: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).chain([("assets/spare.png", &b"spare"[..]), ("inner.zip", &b"PK\x03\x04"[..])]).collect();
    let (s, v) = upload(&c, "/worlds/1/theme/draft/import", &c.gm, "t.zip", zip_of(&extra), &[]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let said = v["notes"].to_string();
    assert!(said.contains("tick \\\"I may use the fonts in this file") && said.contains("`assets/spare.png` in the bundle") && said.contains("`inner.zip` in the bundle"), "{said}");
    assert_eq!(row(&c, 1), Value::Null, "a draft, not the live theme");
    let draft: String = db(&c).query_row("SELECT theme_json FROM world_theme_drafts WHERE world_id = 1", [], |r| r.get(0)).unwrap();
    assert!(draft.contains("\"sky\"") && !draft.contains("\"hand\":{"), "{draft}");
}

#[tokio::test]
async fn a_hostile_bundle_is_refused_and_leaves_nothing() {
    let t = common::start("thb_bad.db").await;
    let theme = br##"{"name":"x","bg":"#101010"}"##.as_slice();
    let good = zip_of(&[("theme.json", theme)]);
    let many: Vec<(String, Vec<u8>)> = (0..40).map(|i| (format!("assets/{i}.png"), vec![1])).collect();
    let mut many_files: Vec<(&str, &[u8])> = many.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    many_files.push(("theme.json", theme));
    let zeros = vec![0u8; 4 * 1024 * 1024];
    // (not all one byte, which would be refused as a bomb before its size is looked at)
    let big: Vec<u8> = (0..=4 * 1024 * 1024u64).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    let cases: Vec<(&str, Vec<u8>, &str)> = vec![
        ("parent", rename(zip_of(&[("theme.json", theme), ("aa/evil.png", b"x")]), "aa/evil.png", "../evil.png"), "goes up a folder"),
        ("absolute", rename(zip_of(&[("theme.json", theme), ("atmp/e.png", b"x")]), "atmp/e.png", "/tmp/e.png"), "leading slash"),
        ("bomb", zip_of(&[("theme.json", theme), ("assets/bomb.png", &zeros)]), "zip bomb"),
        ("symlink", with_link(theme), "symbolic link"),
        ("password", lock(good.clone()), "password"),
        ("41 files", zip_of(&many_files), "at most 40 files"),
        ("two themes", rename(zip_of(&[("theme.json", theme), ("thema.json", theme)]), "thema.json", "theme.json"), "twice"),
        ("no theme", zip_of(&[("other.json", theme)]), "no `theme.json`"),
        ("theme too big", zip_of(&[("theme.json", &big)]), "larger than"),
        ("broken", b"PK\x03\x04 and then nothing".to_vec(), "not a zip"),
        ("too big", [good.as_slice(), &vec![7u8; 24 * 1024 * 1024]].concat(), "larger than 24 MiB"),
    ];
    for (what, bytes, needle) in cases {
        let (s, v) = import(&t, bytes).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{what}: {v}");
        assert!(v["detail"].as_str().unwrap_or("").to_lowercase().contains(&needle.to_lowercase()), "{what}: {v}");
    }
    assert_eq!(row(&t, 1), Value::Null);
    assert_eq!(files_under(&t.dir.path().join("uploads")), Vec::<String>::new(), "nothing was written or left behind");
    assert!(!std::path::Path::new("/tmp/e.png").exists() && !t.dir.path().join("uploads/evil.png").exists());

    // a script called a picture, a drawing with a script, a picture over its limit, a missing file and a path outside assets/: each asset is left out
    let fat = vec![3u8; 8 * 1024 * 1024 + 1];
    let v = json!({"v": 2, "name": "y", "bg": "#101010", "backgrounds": {"page": {"layers": [{"asset": "a"}, {"asset": "c"}]}}, "hero": {"emblem": {"layers": [{"asset": "b"}, {"asset": "d"}, {"asset": "e"}]}},
        "assets": {"a": {"type": "image", "file": "assets/a.png"}, "b": {"type": "svg", "file": "assets/b.svg"}, "c": {"type": "image", "file": "assets/c.png"},
            "d": {"type": "svg", "file": "assets/none.svg"}, "e": {"type": "svg", "file": "theme.json"}}})
    .to_string();
    let noise: Vec<u8> = fat.iter().enumerate().map(|(i, _)| (i as u64).wrapping_mul(2_654_435_761).to_le_bytes()[3]).collect();
    let bundle = zip_of(&[("theme.json", v.as_bytes()), ("assets/a.png", b"<script>alert(1)</script>"), ("assets/b.svg", b"<script xmlns='http://www.w3.org/2000/svg'>alert(1)</script>"), ("assets/c.png", &noise)]);
    let (s, body) = import(&t, bundle).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let said = body["notes"].to_string();
    for needle in ["picture \\\"a\\\"", "drawing \\\"b\\\"", "asset \\\"c\\\" was not used", "larger than 8192 KiB", "no file `assets/none.svg`", "no file `theme.json`"] {
        assert!(said.contains(needle), "{needle}: {said}");
    }
    assert!(row(&t, 1).get("assets").is_none(), "{}", row(&t, 1));
    assert!(files_under(&t.dir.path().join("uploads")).is_empty());
}

/// (GM, owner, assistant, player) cookies of world 1.
async fn people(t: &common::TestApp) -> [String; 4] {
    for (id, who) in [(2, "owner"), (3, "assistant"), (4, "player")] {
        common::add_user(t, id, &format!("{who}@example.test"), who);
    }
    let mut c = vec![t.gm.clone()];
    for who in ["owner", "assistant", "player"] {
        c.push(common::login(t, &format!("{who}@example.test"), &format!("pw-{who}@example.test")).await);
    }
    c.try_into().unwrap()
}

#[tokio::test]
async fn copying_a_look_and_the_bundle_are_for_managers_only() {
    let t = common::start("thb_copy.db").await;
    let [gm, owner, assistant, player] = people(&t).await;
    db(&t).execute_batch("INSERT INTO worlds (id, name, slug) VALUES (2, 'Second', 'second'), (3, 'Third', 'third'); INSERT INTO world_memberships (world_id, user_id, role) VALUES (2, 2, 'owner'), (3, 2, 'player')").unwrap();
    let (s, v) = upload(&t, "/worlds/2/theme/import", &gm, "t.json", rich().to_string().into_bytes(), &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    db(&t).execute("UPDATE worlds SET theme_json = '{\"name\":\"Third look\",\"bg\":\"#000000\"}' WHERE id = 3", []).unwrap();
    let source = row(&t, 2);

    db(&t).execute("UPDATE worlds SET theme_json = '{\"name\":\"Here\",\"bg\":\"#111111\"}' WHERE id = 1", []).unwrap();
    for (cookie, status) in [(&gm, StatusCode::OK), (&owner, StatusCode::OK), (&assistant, StatusCode::FORBIDDEN), (&player, StatusCode::FORBIDDEN), (&String::new(), StatusCode::SEE_OTHER)] {
        let (s, _, _) = get_bytes(&t, "/worlds/1/theme/export.ndtheme", cookie).await;
        assert_eq!(s, status);
    }
    let (s, _, _) = get_bytes(&t, "/worlds/3/theme/export.ndtheme", &owner).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "another world");

    db(&t).execute("UPDATE worlds SET theme_json = NULL WHERE id = 1", []).unwrap();

    let copy = |cookie: &str, to: i64, from: i64| {
        let (app, cookie) = (t.app.clone(), cookie.to_string());
        async move { common::send_form(&app, &format!("/worlds/{to}/theme/draft/copy"), &cookie, &format!("from={from}")).await }
    };
    for cookie in [&assistant, &player, &String::new()] {
        let (s, h, body) = copy(cookie, 1, 2).await;
        assert!(s != StatusCode::OK && h.get(header::LOCATION).map_or(true, |l| l != "/worlds/1/theme"), "{s} {body}");
    }
    // the owner of worlds 1 and 2 only plays in world 3: it cannot be read from, nor written to
    let (s, _, body) = copy(&owner, 1, 3).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("another world that you manage"), "{body}");
    let (s, _, _) = copy(&owner, 3, 1).await;
    assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "{s}");
    let (s, _, _) = copy(&owner, 1, 1).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    let n: i64 = db(&t).query_row("SELECT COUNT(*) FROM world_theme_drafts", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0);

    let (s, h, body) = copy(&owner, 1, 2).await;
    assert_eq!(s, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(h.get(header::LOCATION).unwrap(), "/worlds/1/theme");
    assert_eq!(row(&t, 1), Value::Null, "a draft first");
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/draft/apply", &owner, "force=1").await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    let copied = row(&t, 1);
    assert_eq!(look(&copied), look(&source));
    assert_eq!(hashes(&t, &copied), hashes(&t, &source));
    assert!(copied["assets"]["sky"]["url"].as_str().unwrap().starts_with("/uploads/themes/1/"), "{copied}");
    assert_eq!(row(&t, 2), source, "the source is untouched");

    // the page offers the worlds this person manages that have a look
    let (_, _, page) = common::send(&t.app, "GET", "/worlds/1/theme", &owner, None, &[("accept", "text/html,*/*")]).await;
    assert!(page.contains("Copy the look from another world") && page.contains("<option value=\"2\">Second"), "{page}");
    assert!(!page.contains("<option value=\"3\">"), "{page}");
    assert!(page.contains("/worlds/1/theme/export.ndtheme"));
}

async fn export_archive(t: &common::TestApp, body: Value) -> std::collections::BTreeMap<String, Vec<u8>> {
    let (s, _, b) = common::send(&t.app, "POST", "/api/archive-export", &t.gm, Some(body), &[]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let made: Value = serde_json::from_str(&b).unwrap();
    let (s, _, zip) = get_bytes(t, made["download_url"].as_str().unwrap(), &t.gm).await;
    assert_eq!(s, StatusCode::OK);
    unzip(&zip)
}

async fn upload_archive(t: &common::TestApp, bytes: Vec<u8>) -> Value {
    let req = Request::builder().method("POST").uri("/api/archive-import/uploads?name=world.zip").header(header::COOKIE, &t.gm).header(header::CONTENT_TYPE, "application/zip").header(header::CONTENT_LENGTH, bytes.len()).body(Body::from(bytes)).unwrap();
    let r = t.app.clone().oneshot(req).await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(r.into_body(), 4 * 1024 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn a_world_export_can_carry_the_look_and_the_import_offers_it() {
    let a = common::start("thb_exp_a.db").await;
    let (s, v) = upload(&a, "/worlds/1/theme/import", &a.gm, "t.json", rich().to_string().into_bytes(), &[("font_rights", "1")]).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let here = row(&a, 1);
    db(&a).execute("INSERT INTO entities (world_id, kind, name, summary, body, folder, tags, visible_to_players, created_at, updated_at) VALUES (1, 'note', 'A note', '', 'text', '', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    for layout in ["vault", "bundle", "tables"] {
        let files = export_archive(&a, json!({"layout": layout, "include": {"theme": true}})).await;
        let inside = unzip(&files["theme.ndtheme"]);
        assert!(inside.contains_key("theme.json") && inside.contains_key("assets/hand.woff2"), "{layout}");
    }
    assert!(!export_archive(&a, json!({"layout": "bundle"})).await.contains_key("theme.ndtheme"), "only when asked");
    assert!(!export_archive(&a, json!({"layout": "bundle", "audience": "players", "include": {"theme": true}})).await.contains_key("theme.ndtheme"), "a GM copy only");

    let files = export_archive(&a, json!({"layout": "bundle", "include": {"theme": true}})).await;
    let zip = zip_of(&files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect::<Vec<_>>());
    let b = common::start("thb_exp_b.db").await;
    let [_, _, assistant, player] = people(&b).await;
    let view = upload_archive(&b, zip).await;
    let id = view["batch"]["id"].as_i64().unwrap();
    assert_eq!(view["batch"]["theme_bundle"], json!(true), "{view}");
    let item = view["items"].as_array().unwrap().iter().find(|i| i["path"] == "theme.ndtheme").unwrap();
    assert_eq!(item["class"], "ignored", "{item}");

    let url = format!("/api/archive-import/batches/{id}/theme");
    for (cookie, status) in [(&assistant, StatusCode::FORBIDDEN), (&player, StatusCode::FORBIDDEN), (&String::new(), StatusCode::UNAUTHORIZED)] {
        let (s, _, body) = common::send(&b.app, "POST", &url, cookie, Some(json!({"font_rights": true})), &[]).await;
        assert_eq!(s, status, "{body}");
    }
    let (s, _, _) = common::send(&b.app, "POST", "/api/archive-import/batches/999/theme", &b.gm, Some(json!({})), &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, body) = common::send(&b.app, "POST", &url, &b.gm, Some(json!({"font_rights": true})), &[]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(body["url"], "/worlds/1/theme");
    assert_eq!(row(&b, 1), Value::Null, "a draft, not the live theme");
    let (s, _, _) = common::send_form(&b.app, "/worlds/1/theme/draft/apply", &b.gm, "force=1").await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    let there = row(&b, 1);
    assert_eq!(look(&there), look(&here));
    assert_eq!(hashes(&b, &there), hashes(&a, &here));
    // only the archive itself is left in the import's private folder
    let left = files_under(&b.dir.path().join("import_tmp"));
    assert!(left.len() == 1 && left[0].ends_with("archive.bin"), "{left:?}");

    // an archive with no look at its top
    common::send(&b.app, "POST", &format!("/api/archive-import/batches/{id}/discard"), &b.gm, Some(json!({})), &[]).await;
    let plain = upload_archive(&b, zip_of(&[("a.md", b"# A")])).await;
    assert!(plain["batch"].get("theme_bundle").is_none());
    let (s, _, _) = common::send(&b.app, "POST", &format!("/api/archive-import/batches/{}/theme", plain["batch"]["id"]), &b.gm, Some(json!({})), &[]).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}
