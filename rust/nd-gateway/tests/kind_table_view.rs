//! `GET /kind/{kind}`: the card / table switch is on every kind's page, its root included, with and without folders.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use tower::ServiceExt;

async fn get(app: &axum::Router, path: &str, cookie: &str) -> String {
    let req = Request::builder().uri(path).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    String::from_utf8_lossy(&to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap()).to_string()
}

fn add(db: &rusqlite::Connection, id: i64, kind: &str, name: &str, folder: Option<&str>, visible: bool) {
    db.execute(
        "INSERT INTO entities (id, world_id, kind, name, folder, body, visible_to_players) VALUES (?1, 1, ?2, ?3, ?4, ?6, ?5)",
        rusqlite::params![id, kind, name, folder, visible, "## Attributes\nBody: 4"],
    )
    .unwrap();
}

/// how many of these entities have a row in a table on the page
fn rows(page: &str, ids: std::ops::Range<i64>) -> usize {
    ids.filter(|id| page.contains(&format!("class=\"row-cb\" data-id=\"{id}\""))).count()
}

#[tokio::test]
async fn every_kind_root_has_the_switch_and_a_table_of_everything() {
    let common::TestApp { app, cfg, dir: _dir, gm } = common::start_with("kind_table.db", &["login", "pages", "writes", "live", "auth"], "isolated-table-key").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'pl@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-table-key", now));

    // without folders, each kind
    for (n, kind) in ["character", "organization", "creature"].into_iter().enumerate() {
        let base = 1000 + 100 * n as i64;
        add(&db, base, kind, "Seen", None, true);
        add(&db, base + 1, kind, "Unseen", None, false);
        let root = get(&app, &format!("/kind/{kind}"), &gm).await;
        assert!(root.contains("class=\"view-toggle\"") && root.contains("view=table"), "{kind}: no switch");
        assert_eq!(rows(&root, base..base + 2), 0, "{kind}: the root still opens as cards");
        let table = get(&app, &format!("/kind/{kind}?view=table"), &gm).await;
        assert!(table.contains("class=\"stat-table\""), "{kind}");
        assert_eq!(rows(&table, base..base + 2), 2, "{kind}");
        assert_eq!(table.contains(">Body</a></th>"), kind != "organization", "{kind}: stat columns where the kind has them");
        let seen = get(&app, &format!("/kind/{kind}?view=table"), &player).await;
        assert!(seen.contains("class=\"view-toggle\""), "{kind}");
        assert_eq!(rows(&seen, base..base + 2), 1, "{kind}: a hidden entity in a player's table");
        assert!(!seen.contains("Unseen"), "{kind}");
    }

    // with folders: the root table holds all of them, and no folder cards
    for (n, kind) in ["character", "organization", "creature"].into_iter().enumerate() {
        let base = 2000 + 100 * n as i64;
        add(&db, base, kind, "Filed", Some("Docks/North"), true);
        add(&db, base + 1, kind, "Filed hidden", Some("Docks"), false);
        let old = 1000 + 100 * n as i64;
        let root = get(&app, &format!("/kind/{kind}"), &gm).await;
        assert!(root.contains("class=\"view-toggle\"") && root.contains("id=\"root-folders\""), "{kind}");
        let table = get(&app, &format!("/kind/{kind}?view=table"), &gm).await;
        assert!(!table.contains("id=\"root-folders\""), "{kind}");
        assert_eq!(rows(&table, base..base + 2) + rows(&table, old..old + 2), 4, "{kind}");
        let seen = get(&app, &format!("/kind/{kind}?view=table"), &player).await;
        assert_eq!(rows(&seen, base..base + 2) + rows(&seen, old..old + 2), 2, "{kind}");
        assert!(!seen.contains("Filed hidden"), "{kind}");
        // a folder still opens as a table and can be switched to cards
        let inside = get(&app, &format!("/kind/{kind}?folder=Docks"), &gm).await;
        assert!(inside.contains("class=\"view-toggle\"") && inside.contains("class=\"stat-table\""), "{kind}");
    }

    // 50 to a page; a search stays and keeps the view
    for id in 3000..3060 {
        add(&db, id, "character", &format!("Crowd {id}"), None, true);
    }
    let first = get(&app, "/kind/character?view=table&q=Crowd", &gm).await;
    assert_eq!(rows(&first, 3000..3060), 50);
    assert!(first.contains("Page 1 of 2") && first.contains("q=Crowd&") && first.contains("name=\"view\" value=\"table\""), "{first}");
    let second = get(&app, "/kind/character?view=table&q=Crowd&page=2", &gm).await;
    assert_eq!(rows(&second, 3000..3060), 10);
}
