//! The Stats tab: what it saves is what a map token and a fight read, the editor keeps it, and only editors reach it.
use serde_json::{json, Value};

mod common;

async fn seeded() -> common::TestApp {
    let t = common::start("stats_tab.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, custom_fields_json, created_at, updated_at) VALUES (701, 1, 'creature', 'Pier Widow', '', 'It waits.', 1, '{\"mood\":\"calm\"}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, custom_fields_json, created_at, updated_at) VALUES (702, 1, 'location', 'Pier', '', '', 1, '{}', '2026-12-01 10:00:00', '2026-12-01 10:00:00')", []).unwrap();
    db.execute("INSERT INTO schematics (world_id, name, slug) VALUES (1, 'Docks', 'docks')", []).unwrap();
    t
}

async fn send(t: &common::TestApp, method: &str, path: &str, cookie: &str, body: Option<Value>) -> (u16, String) {
    let (status, _, text) = common::send(&t.app, method, path, cookie, body, &[]).await;
    (status.as_u16(), text)
}

fn fields(t: &common::TestApp) -> Value {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let raw: String = db.query_row("SELECT custom_fields_json FROM entities WHERE id=701", [], |r| r.get(0)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

#[tokio::test]
async fn saved_stats_show_on_the_page_reach_the_map_and_survive_an_edit() {
    let t = seeded().await;
    let body = json!({"health": "24", "armor": "3", "speed": "2", "attackPool": "2d10", "defensePool": "",
                      "abilities": [{"name": "Bite", "effect": "1d6"}, {"name": "", "effect": ""}], "extra_stats": [{"name": "Strength", "value": "14"}]});
    let (st, text) = send(&t, "POST", "/api/entity/701/stats", &t.gm, Some(body)).await;
    assert_eq!(st, 200, "{text}");
    let f = fields(&t);
    assert_eq!(f["health"], "24");
    assert_eq!(f["mood"], "calm", "other fields are left alone: {f}");
    assert_eq!(f["abilities"], json!([{"name": "Bite", "effect": "1d6"}]));
    assert!(f.get("defensePool").is_none(), "{f}");

    let (st, page) = send(&t, "GET", "/entity/701", &t.gm, None).await;
    assert_eq!(st, 200);
    assert!(page.contains("data-stats-entity=\"701\"") && page.contains("value=\"24\"") && page.contains("Strength"), "the tab shows the values");
    let (st, map) = send(&t, "GET", "/maps/schematic/docks", &t.gm, None).await;
    assert_eq!(st, 200);
    let at = map.find("Pier Widow").expect("the creature is offered for placing");
    assert!(map[at..at + 200].contains("24"), "with its HP: {}", &map[at..at + 200]);

    // the editor sends only its template's fields (none here)
    let form = "kind=creature&name=Pier+Widow&body=It+waits+still.&visibility_mode=everyone&custom_fields_json=%7B%7D";
    let (st, _, text) = common::send_form(&t.app, "/entity/701/edit", &t.gm, form).await;
    assert!(st.as_u16() < 400, "{st} {text}");
    assert_eq!(fields(&t)["health"], "24", "an edit keeps the stats");

    // clearing a box takes the value out
    let (st, _) = send(&t, "POST", "/api/entity/701/stats", &t.gm, Some(json!({"armor": "", "abilities": []}))).await;
    assert_eq!(st, 200);
    let f = fields(&t);
    assert!(f.get("armor").is_none() && f.get("abilities").is_none() && f["health"] == "24", "{f}");
}

#[tokio::test]
async fn bad_numbers_other_kinds_and_players_are_refused() {
    let t = seeded().await;
    common::add_user(&t, 50, "player@x.io", "player");
    let player = common::login(&t, "player@x.io", "pw-player@x.io").await;
    for bad in ["lots", "-1", "1234567"] {
        let (st, text) = send(&t, "POST", "/api/entity/701/stats", &t.gm, Some(json!({"health": bad}))).await;
        assert_eq!(st, 400, "{bad}: {text}");
    }
    let (st, _) = send(&t, "POST", "/api/entity/702/stats", &t.gm, Some(json!({"health": "3"}))).await;
    assert_eq!(st, 400, "a location has no stats tab");
    let (st, _) = send(&t, "POST", "/api/entity/701/stats", &player, Some(json!({"health": "999"}))).await;
    assert_ne!(st, 200);
    assert!(fields(&t).get("health").is_none());
    let (_, page) = send(&t, "GET", "/entity/701", &player, None).await;
    assert!(!page.contains("data-stats-entity"), "players get no tab");
    let (_, page) = send(&t, "GET", "/entity/702", &t.gm, None).await;
    assert!(!page.contains("data-stats-entity"));
}
