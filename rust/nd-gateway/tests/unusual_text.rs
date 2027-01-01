//! Unusual text (docs/TEXT_STYLES.md): names under floods of combining marks are stored and shown as written, and are still found,
//! linked and named plainly.
mod common;
use common::*;

fn zalgo(s: &str) -> String {
    const MARKS: [char; 6] = ['\u{301}', '\u{316}', '\u{489}', '\u{30d}', '\u{353}', '\u{20dd}'];
    s.chars().enumerate().map(|(i, c)| std::iter::once(c).chain((0..6).map(move |k| MARKS[(i + k) % MARKS.len()])).collect::<String>()).collect()
}

fn seed(t: &TestApp) -> (String, String) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let (name, fraktur) = (zalgo("Moerte"), "𝔊𝔲𝔩𝔡𝔞𝔫".to_string());
    let ins = "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'creature', ?2, ?3, ?4, 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00')";
    db.execute(ins, rusqlite::params![901, name, "God of eternal death.", "It waits."]).unwrap();
    db.execute(ins, rusqlite::params![902, fraktur, "A priest", ""]).unwrap();
    db.execute(ins, rusqlite::params![903, "Acolyte", "Serves quietly", "The acolyte prays to Moerte and to Guldan."]).unwrap();
    (name, fraktur)
}

#[tokio::test]
async fn a_styled_name_is_kept_as_written_and_found_plainly() {
    let t = start("unusual.db").await;
    let (name, fraktur) = seed(&t);

    let (status, _, page) = send(&t.app, "GET", "/entity/901", &t.gm, None, &[]).await;
    assert_eq!(status, 200);
    assert!(page.contains(&name), "the page keeps the text as written");
    let title = page.split("<title>").nth(1).unwrap().split("</title>").next().unwrap();
    assert!(title.starts_with("Moerte"), "the tab shows the plain name: {title}");
    assert!(page.contains("/static/js/nd-text.js") && page.contains("/static/css/nd-text.css"));

    // search: the full-text index cannot see through the marks, the match form can
    for q in ["moerte", "Moerte", "guldan"] {
        let (status, _, found) = send(&t.app, "GET", &format!("/search?q={q}"), &t.gm, None, &[]).await;
        assert_eq!(status, 200);
        let want = if q == "guldan" { &fraktur } else { &name };
        assert!(found.contains(want.as_str()), "search {q}");
    }
    let (_, _, list) = send(&t.app, "GET", "/kind/creature?q=moerte", &t.gm, None, &[]).await;
    assert!(list.contains("/entity/901"), "the list filter finds it");

    let (_, _, picker) = send(&t.app, "GET", "/api/entities/picker", &t.gm, None, &[]).await;
    let picker: serde_json::Value = serde_json::from_str(&picker).unwrap();
    let row = picker["entities"].as_array().unwrap().iter().find(|e| e["id"] == 901).unwrap();
    assert_eq!(row["plain"], "Moerte");
    assert_eq!(row["name"], name.as_str());

    // a plain mention elsewhere links to the styled entry
    let (_, _, mention) = send(&t.app, "GET", "/entity/903", &t.gm, None, &[]).await;
    assert!(mention.contains(r#"<a href="/entity/901" class="auto-entity-link">Moerte</a>"#), "autolink");
    assert!(mention.contains(r#"<a href="/entity/902" class="auto-entity-link">Guldan</a>"#), "autolink to a fraktur name");

    // the download keeps the text and is named by the plain reading
    let (status, headers, md) = send(&t.app, "GET", "/entity/901/download.md", &t.gm, None, &[]).await;
    assert_eq!(status, 200);
    assert!(md.contains(&name));
    let disposition = headers.get("content-disposition").unwrap().to_str().unwrap().to_lowercase();
    assert!(disposition.contains("moerte"), "{disposition}");

    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let stored: String = db.query_row("SELECT name FROM entities WHERE id = 901", [], |r| r.get(0)).unwrap();
    assert_eq!(stored, name, "nothing rewrote the stored name");
}

#[tokio::test]
async fn the_world_may_let_marks_spill() {
    let t = start("spill.db").await;
    let (_, _, page) = send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(!page.contains("data-text-spill"));
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("UPDATE worlds SET text_spill = 1 WHERE id = 1", []).unwrap();
    let (_, _, page) = send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert!(page.contains(r#"data-text-spill="1""#));
    let (status, _, edit) = send(&t.app, "GET", "/worlds/1/edit", &t.gm, None, &[]).await;
    assert_eq!(status, 200);
    assert!(edit.contains(r#"name="text_spill" value="1""#) && edit.contains("checked"));
}

#[tokio::test]
async fn the_tool_has_its_own_page_and_effects_are_drawn() {
    let t = start("styles.db").await;
    let (status, _, page) = send(&t.app, "GET", "/text-styles", &t.gm, None, &[]).await;
    assert_eq!(status, 200);
    assert!(page.contains(r#"id="nd-text-styles-page""#) && page.contains("/static/js/nd-text-styles.js"));
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let body = "[glitch]the gate[/glitch] [static]hiss[/static] [holo]map[/holo] [fae]song[/fae] [eldritch]name[/eldritch] [redacted]the mayor did it[/redacted]";
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (910, 1, 'creature', 'Warden', '', ?1, 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00')", [body]).unwrap();
    let (_, _, page) = send(&t.app, "GET", "/entity/910", &t.gm, None, &[]).await;
    for class in ["nd-fx-glitch", "nd-fx-static", "nd-fx-holo", "nd-fx-fae", "nd-fx-eldritch", "nd-redacted"] {
        assert!(page.contains(class), "{class}");
    }
    assert!(page.contains("the mayor did it"), "the GM can reveal it");

    // a player: the hidden words never leave the server, on the page, in search or in a download
    add_user(&t, 20, "pl@example.com", "player");
    let player = login(&t, "pl@example.com", "pw-pl@example.com").await;
    let (status, _, page) = send(&t.app, "GET", "/entity/910", &player, None, &[]).await;
    assert_eq!(status, 200);
    assert!(!page.contains("the mayor did it") && page.contains("nd-sealed"), "sealed");
    for path in ["/search?q=mayor", "/kind/creature?q=mayor", "/api/entity/910/preview", "/entity/910/download.md", "/api/entities/picker"] {
        let (_, _, out) = send(&t.app, "GET", path, &player, None, &[]).await;
        assert!(!out.contains("mayor did it"), "{path}");
    }
    let (_, _, out) = send(&t.app, "GET", "/search?q=mayor", &player, None, &[]).await;
    assert!(!out.contains("/entity/910"), "a hidden word does not find the page");
    let (status, _, page) = send(&t.app, "GET", "/text-styles", &player, None, &[]).await;
    assert_eq!(status, 200, "{page}");
}

#[tokio::test]
async fn a_world_font_is_checked_served_to_its_people_and_set_aside_not_deleted() {
    let t = start("fonts.db").await;
    let font = std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/fonts/noto/runic.woff2")).unwrap();
    let upload = |name: &'static str, filename: &'static str, bytes: Vec<u8>, who: String| {
        let app = t.app.clone();
        async move { send_multipart(&app, "/worlds/1/fonts", &who, &[("name", name)], Some(("file", filename, "font/woff2", bytes))).await }
    };
    let (status, _, out) = upload("", "Elder Hand.woff2", font.clone(), t.gm.clone()).await;
    assert_eq!(status, 200, "{out}");
    assert!(out.contains("Elder Hand"));
    let (status, _, _) = upload("", "Elder Hand.woff2", font.clone(), t.gm.clone()).await;
    assert_eq!(status, 409);
    let (status, _, _) = upload("Bad", "x.woff2", b"<script>alert(1)</script>".to_vec(), t.gm.clone()).await;
    assert_eq!(status, 400);
    let (status, _, _) = upload("a';}body{", "x.woff2", font.clone(), t.gm.clone()).await;
    assert_eq!(status, 400);
    let (status, _, _) = upload("Big", "big.woff2", vec![0; 3 * 1024 * 1024], t.gm.clone()).await;
    assert_eq!(status, 413);

    add_user(&t, 20, "pl@example.com", "player");
    let player = login(&t, "pl@example.com", "pw-pl@example.com").await;
    let (status, _, _) = upload("Mine", "x.woff2", font.clone(), player.clone()).await;
    assert_eq!(status, 403, "a player adds nothing");
    let (status, _, css) = send(&t.app, "GET", "/text/fonts.css", &player, None, &[]).await;
    assert_eq!(status, 200);
    assert!(css.contains("font-family:'ndf-Elder Hand'") && css.contains(r#"url("/text/fonts/Elder%20Hand?v="#), "{css}");
    let (status, headers, _) = send(&t.app, "GET", "/text/fonts/Elder%20Hand", &player, None, &[]).await;
    assert_eq!(status, 200);
    assert_eq!(headers.get("content-type").unwrap(), "font/woff2");
    let (status, _, list) = send(&t.app, "GET", "/api/text/fonts", &player, None, &[]).await;
    assert!(status == 200 && list.contains("Elder Hand"));
    let (status, _, _) = send(&t.app, "GET", "/text/fonts/Elder%20Hand", "", None, &[]).await;
    assert_ne!(status, 200, "signed out");

    // the edit page offers the upload
    let (_, _, edit) = send(&t.app, "GET", "/worlds/1/edit", &t.gm, None, &[]).await;
    assert!(edit.contains("nd-font-form"));

    let (status, _, out) = send_form(&t.app, "/worlds/1/fonts/delete", &t.gm, "name=Elder+Hand").await;
    assert_eq!(status, 200, "{out}");
    let (_, _, css) = send(&t.app, "GET", "/text/fonts.css", &t.gm, None, &[]).await;
    assert!(!css.contains("Elder Hand"));
    let dir = t.cfg.db_path.parent().unwrap().join("uploads/themes/1/textfonts");
    let kept: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(kept.len() == 1 && kept[0].starts_with("Elder Hand.woff2.removed-"), "{kept:?}");
}
