//! TH-13: the ready-made looks. Each file imports without a single note, reads in every look of a person and every mood, and can be previewed (as a draft) or
//! downloaded by the site GM and the world's owner only.
mod common;
use axum::http::StatusCode;
use nd_gateway::theme::{contrast, gallery, intake, surfaces};
use serde_json::Value;

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn read_look(id: &str) -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../assets/themes/{id}.json"))).unwrap_or_else(|e| panic!("{id}: {e}"))
}

#[test]
fn the_folder_and_the_list_are_the_same_and_each_has_a_picture() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files: Vec<String> = std::fs::read_dir(repo.join("assets/themes")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().trim_end_matches(".json").to_string()).collect();
    files.sort();
    let mut listed: Vec<String> = gallery::LOOKS.iter().map(|l| l.0.to_string()).collect();
    listed.sort();
    assert_eq!(files, listed);
    for id in &listed {
        let thumb = std::fs::read(repo.join(format!("static/theme/gallery/{id}.webp"))).unwrap_or_else(|e| panic!("{id}.webp: {e}"));
        assert!(thumb.starts_with(b"RIFF") && thumb.len() < 60_000, "{id}: {} bytes", thumb.len());
    }
}

/// Every look: no note from reading or storing it, and nothing that does not read, in its own colours, its Light and Dark sides and each mood.
#[tokio::test]
async fn every_look_imports_without_a_note_and_reads_in_every_look_and_mood() {
    let t = common::start("gallery_looks.db").await;
    let root = t.cfg.db_path.parent().unwrap().join("uploads");
    let conn = db(&t);
    for (id, _) in gallery::LOOKS {
        let read = intake::read(&read_look(id), false, &root.join("_gateway")).unwrap_or_else(|r| panic!("{id}: {}", r.detail));
        // a display face without Cyrillic is said, and Russian falls back to a shipped one: chosen, not wrong
        let odd: Vec<_> = read.notes.iter().filter(|n| !n.text.contains("has no Cyrillic letters")).collect();
        assert!(odd.is_empty(), "{id}: {odd:?}");
        let theme = read.parsed.clone();
        let done = intake::store(&conn, &root, 1, 1, read, true, 1).unwrap_or_else(|r| panic!("{id}: {}", r.detail));
        assert!(done.notes.iter().all(|n| n.text.contains("has no Cyrillic letters")), "{id}: {:?}", done.notes);
        let accent = theme.flat.get("accent").and_then(Value::as_str).unwrap_or_else(|| panic!("{id} has no accent")).to_string();
        let mut flat = theme.flat.clone();
        contrast::fill_palette(&mut flat);
        let mut said = contrast::report(&flat, &accent);
        for p in surfaces::palettes(&theme, &accent) {
            said.extend(contrast::report(&p.flat, &p.accent));
        }
        said.extend(nd_gateway::theme::areas::report(&theme.skin, &theme.flat, &accent));
        said.extend(nd_gateway::theme::moods::report(&theme, &accent));
        // light looks keep white letters on their buttons (TH-24); that is said, not wrong
        said.retain(|s| !s.contains("Black text on"));
        assert!(said.is_empty(), "{id}: {said:?}");
    }
    assert_eq!(db(&t).query_row("SELECT theme_json FROM worlds WHERE id = 1", [], |r| r.get::<_, Option<String>>(0)).unwrap(), None, "nothing went live");
}

#[tokio::test]
async fn previewing_and_downloading_a_look_is_for_the_gm_and_the_owner() {
    let t = common::start("gallery_routes.db").await;
    for (id, who) in [(2, "owner"), (3, "assistant"), (4, "player")] {
        common::add_user(&t, id, &format!("{who}@x.test"), who);
    }
    db(&t).execute("INSERT INTO worlds (id, name, slug, accent) VALUES (2, 'Other', 'other', '#123456')", []).unwrap();
    let owner = common::login(&t, "owner@x.test", "pw-owner@x.test").await;
    for (who, cookie) in [("gm", t.gm.clone()), ("owner", owner.clone())] {
        let (s, h, body) = common::send(&t.app, "GET", "/worlds/1/theme/gallery/neon-rain.json", &cookie, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{who}");
        assert_eq!(h["content-disposition"], "attachment; filename=\"neon-rain.json\"");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["name"], "Neon Rain");
        let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/draft/gallery", &cookie, "look=gaslight").await;
        assert!(s.is_redirection(), "{who} {s}");
    }
    let (s, _, page) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    for (id, _) in gallery::LOOKS {
        assert!(page.contains(&format!("/worlds/1/theme/gallery/{id}.json")) && page.contains(&format!("/static/theme/gallery/{id}.webp")), "{id}");
    }
    assert!(page.contains("Gaslight") && page.contains("id=\"theme-draft\""));
    let (_, _, editor) = common::send(&t.app, "GET", "/worlds/1/theme/editor.json", &t.gm, None, &[]).await;
    assert_eq!(serde_json::from_str::<Value>(&editor).unwrap()["choices"]["gallery"].as_array().unwrap().len(), 10);
    for who in ["assistant", "player"] {
        let cookie = common::login(&t, &format!("{who}@x.test"), &format!("pw-{who}@x.test")).await;
        assert_eq!(common::send(&t.app, "GET", "/worlds/1/theme/gallery/neon-rain.json", &cookie, None, &[]).await.0, StatusCode::FORBIDDEN, "{who}");
        assert_eq!(common::send_form(&t.app, "/worlds/1/theme/draft/gallery", &cookie, "look=gaslight").await.0, StatusCode::FORBIDDEN, "{who}");
    }
    assert_eq!(common::send(&t.app, "GET", "/worlds/2/theme/gallery/neon-rain.json", &owner, None, &[]).await.0, StatusCode::FORBIDDEN);
    assert_eq!(common::send_form(&t.app, "/worlds/2/theme/draft/gallery", &owner, "look=gaslight").await.0, StatusCode::FORBIDDEN);
    let (s, _, _) = common::send(&t.app, "GET", "/worlds/1/theme/gallery/neon-rain.json", "", None, &[]).await;
    assert!(s == StatusCode::UNAUTHORIZED || s.is_redirection(), "{s}");
    for bad in ["/worlds/1/theme/gallery/nope.json", "/worlds/99/theme/gallery/neon-rain.json"] {
        assert_eq!(common::send(&t.app, "GET", bad, &t.gm, None, &[]).await.0, StatusCode::NOT_FOUND, "{bad}");
    }
    let (s, _, b) = common::send(&t.app, "POST", "/worlds/1/theme/draft/gallery", &t.gm, None, &[]).await;
    assert_ne!(s, StatusCode::OK, "{b}");
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/draft/gallery", &t.gm, "look=../../etc/passwd").await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// "Пепел и Сталь": the owner's world of expeditions into the Anomaly. Its pictures, its two moods, and the movement: current in the roots, predators, a train.
#[test]
fn ash_and_steel_has_its_scene_its_moods_and_its_movement() {
    let look: Value = serde_json::from_slice(&read_look("ash-and-steel")).unwrap();
    assert_eq!(look["name"], "Пепел и Сталь");
    let layers = look["hero"]["emblem"]["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 4);
    assert_eq!((layers[1]["animate"]["name"].as_str(), layers[2]["animate"]["name"].as_str()), (Some("fade"), Some("drift")));
    let train = layers[3]["frames"].as_array().unwrap();
    assert!(train.iter().filter(|f| *f == "train_none").count() > train.len() / 2, "the train is only now and then there");
    let labels: Vec<&str> = look["moods"].as_object().unwrap().values().filter_map(|m| m["label"].as_str()).collect();
    assert_eq!(labels, ["Выброс", "Пепелопад"]);
    for (name, asset) in look["assets"].as_object().unwrap() {
        let svg = asset["svg"].as_str().unwrap_or_else(|| panic!("{name} is not a drawing"));
        assert!(!svg.contains("<image") && !svg.contains("<text") && !svg.contains("href"), "{name}: drawn here, nothing borrowed");
    }
}
