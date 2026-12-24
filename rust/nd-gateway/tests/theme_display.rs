//! TH-23: the second screen, the turn order and handouts follow a theme only when it has `surfaces.display`.

mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};

const PAGES: [&str; 3] = ["/display", "/display/combat/900", "/handout/900"];

async fn get(t: &common::TestApp, cookie: &str, path: &str) -> (StatusCode, String) {
    let (s, _, b) = common::send(&t.app, "GET", path, cookie, None, &[("accept", "text/html,*/*")]).await;
    (s, b)
}

async fn import(t: &common::TestApp, v: &Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

async fn pages(t: &common::TestApp) -> Vec<String> {
    let mut out = vec![];
    for p in PAGES {
        let (s, body) = get(t, &t.gm, p).await;
        assert_eq!(s, StatusCode::OK, "{p}");
        out.push(body);
    }
    out
}

fn theme(display: bool) -> Value {
    let mut v = json!({"v": 2, "name": "TV", "bg": "#150e07", "text": "#e8dcc0", "shape": "soft", "hero": {"emblem": {"layers": [{"builtin": "ouroboros", "animate": {"name": "rotate"}}]}},
        "ambience": "embers", "ornaments": {"frame": {"builtin": "gilded"}}});
    if display {
        v["surfaces"] = json!({"display": {"backgrounds": {"page": "leather"}, "paper": "parchment"}});
    }
    v
}

#[tokio::test]
async fn without_the_key_the_three_pages_are_what_they_were() {
    let t = common::start("thd23_same.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (900, 1, 'note', 'Letter', 'S.', 'Text.', '', 1, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO combat_sessions (id, world_id, name, is_template, created_at) VALUES (900, 1, 'Ambush', 0, '2026-12-01 10:00:00')", []).unwrap();
    let plain = pages(&t).await;
    import(&t, &theme(false)).await;
    assert_eq!(pages(&t).await, plain);
    let (s, _) = get(&t, &t.gm, "/worlds/1/theme.css?surface=display").await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    import(&t, &theme(true)).await;
    let themed = pages(&t).await;
    for (p, body) in PAGES.iter().zip(&themed) {
        assert!(body.contains("/static/theme/display.css") && body.contains("/worlds/1/theme.css?surface="), "{p}");
    }
    assert!(themed[0].contains("nd-bg--idle") && themed[0].contains("idle-emblem") && themed[0].contains("nd-ambience--hero"), "{}", themed[0]);
    assert!(themed[2].contains("nd-bg--paper"));

    let (s, css) = get(&t, &t.gm, "/worlds/1/theme.css?surface=display").await;
    assert!(s == StatusCode::OK && css.contains("#card") && css.contains(".row.active"), "{s} {css}");
    let (s, css) = get(&t, &t.gm, "/worlds/1/theme.css?surface=handout").await;
    assert!(s == StatusCode::OK && css.contains("border-image") && !css.contains("@media print"), "{css}");
    // the players get neither
    common::add_user(&t, 2, "p@x.test", "player");
    let player = common::login(&t, "p@x.test", "pw-p@x.test").await;
    for which in ["display", "handout"] {
        let (s, body) = get(&t, &player, &format!("/worlds/1/theme.css?surface={which}")).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{body}");
    }
    let (s, _) = get(&t, "", "/worlds/1/theme.css?surface=display").await;
    assert_ne!(s, StatusCode::OK);
}
