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
