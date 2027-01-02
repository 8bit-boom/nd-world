//! The GM's table settings of a kind's page (docs/TABLE_VIEWS.md): `POST /api/table-settings/{kind}/save`, what `/kind/{kind}?view=table`
//! then draws, and that a player is never sent anything of the GM's through a column, sort, grouping, search or preview.
mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};

struct Rig {
    t: common::TestApp,
    player: String,
}

async fn rig(name: &str) -> Rig {
    let t = common::start(&format!("{name}.db")).await;
    common::add_user(&t, 50, "pia@example.test", "player");
    let player = common::login(&t, "pia@example.test", "pw-pia@example.test").await;
    assert!(!player.is_empty());
    Rig { t, player }
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&self, id: i64, name: &str, folder: Option<&str>, visible: bool, subtype: &str, summary: &str, body: &str) {
        self.db()
            .execute(
                "INSERT INTO entities (id, world_id, kind, name, folder, visible_to_players, subtype, summary, body, tags, updated_at) VALUES (?1, 1, 'character', ?2, ?3, ?4, ?5, ?6, ?7, '', '2026-03-04 10:00:00')",
                rusqlite::params![id, name, folder, visible, subtype, summary, body],
            )
            .unwrap();
    }

    fn set(&self, id: i64, column: &str, value: &str) {
        self.db().execute(&format!("UPDATE entities SET {column} = ?1 WHERE id = ?2"), rusqlite::params![value, id]).unwrap();
    }

    fn link(&self, a: i64, b: i64) {
        self.db().execute("INSERT INTO entity_links (source_id, target_id) VALUES (?1, ?2)", [a, b]).unwrap();
    }

    async fn get(&self, path: &str, cookie: &str) -> String {
        let (status, _, body) = common::send(&self.t.app, "GET", path, cookie, None, &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        body
    }

    async fn save(&self, kind: &str, cookie: &str, settings: Value) -> (StatusCode, Value) {
        let (status, _, body) = common::send(&self.t.app, "POST", &format!("/api/table-settings/{kind}/save"), cookie, Some(json!({ "settings": settings })), &[]).await;
        (status, serde_json::from_str(&body).unwrap_or(Value::String(body)))
    }

    async fn saved(&self, settings: Value) {
        let (status, body) = self.save("character", &self.t.gm, settings).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    fn stored(&self) -> Option<String> {
        self.db().query_row("SELECT table_views_json FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap()
    }
}

/// the `<div id="tv-area">` part of a page: the table(s) and nothing of the page around it
fn area(page: &str) -> &str {
    let from = page.find("<div id=\"tv-area\">").unwrap_or_else(|| panic!("no table: {page}"));
    let to = page[from..].find("<style>").unwrap();
    &page[from..from + to]
}

/// the names in the order the rows have them
fn order(page: &str) -> Vec<String> {
    area(page).split("class=\"row-cb\"").skip(1).map(|c| c.split("data-name=\"").nth(1).unwrap().split('"').next().unwrap().to_string()).collect()
}

fn headings(page: &str) -> Vec<String> {
    let head = area(page).split("</thead>").next().unwrap().to_string();
    head.split("class=\"tv-sort\"").skip(1).map(|c| c.split_once('>').unwrap().1.split("</a>").next().unwrap().to_string()).collect()
}

fn query(path: &str, settings: &Value) -> String {
    format!("{path}&tvpreview={}", percent_encoding::utf8_percent_encode(&settings.to_string(), percent_encoding::NON_ALPHANUMERIC))
}

const TABLE: &str = "/kind/character?view=table";

#[tokio::test]
async fn with_nothing_saved_the_table_is_the_automatic_one() {
    let r = rig("tv_default").await;
    r.add(1, "Ash", None, true, "Runner", "A **quick** one.", "");
    r.add(2, "Bo", None, true, "", "", "## Entry\nLives on the pier.");
    let gm = r.t.gm.clone();
    let page = r.get(TABLE, &gm).await;
    assert!(area(&page).contains("<table class=\"stat-table\">"), "no classes of the GM's choosing");
    assert_eq!(headings(&page), ["Name", "Description"]);
    assert!(area(&page).contains("A <strong>quick</strong> one.") && area(&page).contains("Lives on the pier."));
    assert!(!area(&page).contains("entity-sub"), "the description table shows no subtype");
    assert!(!area(&page).contains("aria-sort"));
    assert_eq!(r.stored(), None);

    // with stats, the stat columns, and the subtype under the name
    r.set(1, "body", "## Attributes\nBody: 4\nStrength: 3");
    let page = r.get(TABLE, &gm).await;
    assert_eq!(headings(&page), ["Name", "Strength", "Body"]);
    assert!(area(&page).contains("<span class=\"entity-sub\">Runner</span>"));
    assert!(area(&page).contains("no-stats"), "a row without stats stays dimmed");
}

#[tokio::test]
async fn only_the_gm_saves_and_reset_removes() {
    let r = rig("tv_save").await;
    r.add(1, "Ash", None, true, "Runner", "x", "");
    let (gm, player) = (r.t.gm.clone(), r.player.clone());
    assert_eq!(r.save("character", &player, json!({"stripes": true})).await.0, StatusCode::FORBIDDEN);
    assert_ne!(r.save("character", "", json!({"stripes": true})).await.0, StatusCode::OK);
    assert_eq!(r.save("nonsense", &gm, json!({"stripes": true})).await.0, StatusCode::NOT_FOUND);
    assert_eq!(r.save("character", &gm, json!(7)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(r.save("character", &gm, json!({"spacing": "x".repeat(20_000)})).await.0, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(r.stored(), None);

    let (status, body) = r.save("character", &gm, json!({"stripes": true, "spacing": "compact", "borders": "none", "thumb_size": "none", "thumb_shape": "circle", "wrap": "clamp2"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    r.set(1, "image_url", "/uploads/a.png");
    let page = r.get(TABLE, &gm).await;
    for class in ["tv-stripes", "tv-spacing-compact", "tv-borders-none", "tv-thumb-size-none", "tv-thumb-shape-circle", "tv-wrap-clamp2"] {
        assert!(area(&page).split("<thead>").next().unwrap().contains(class), "{class}");
    }
    assert!(!area(&page).contains("tbl-thumb"), "no pictures asked for");
    assert!(area(&page).contains("class=\"tv-box\""), "long text is boxed so it can be cut off");
    assert_eq!(headings(&page), ["Name", "Description"], "no column choice: the automatic columns");
    assert!(page.contains("id=\"tv-open\"") && page.contains("id=\"tv-data\""));
    let seen = r.get(TABLE, &player).await;
    assert!(area(&seen).contains("tv-stripes"), "the look is for everyone");
    assert!(!seen.contains("tv-open") && !seen.contains("tv-data") && !seen.contains("table-settings.js"));
    // another kind is not touched
    assert!(!r.get("/kind/location?view=table", &gm).await.contains("tv-stripes"));

    // all defaults is the same as nothing; null is Reset
    r.saved(json!({})).await;
    assert_eq!(r.stored(), None);
    r.saved(json!({"stripes": true})).await;
    r.saved(Value::Null).await;
    assert_eq!(r.stored(), None);
    assert!(area(&r.get(TABLE, &gm).await).contains("<table class=\"stat-table\">"));
}

#[tokio::test]
async fn chosen_columns_order_names_widths_and_contents() {
    let r = rig("tv_columns").await;
    r.db().execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, is_builtin, fields_json) VALUES (900, 1, 'Crew', 'crew-t', 'character', 0, ?1)",
        [r#"[{"id":"age","label":"Age","type":"number"},{"id":"gear","label":"Gear","type":"list","item_fields":[{"id":"n","label":"Item","type":"text"}]}]"#]).unwrap();
    r.add(1, "Ash", None, true, "Runner", "Quick.", "## Attributes\nBody: 4");
    r.set(1, "tags", "docks, <b>crew</b>");
    r.set(1, "custom_fields_json", r#"{"age": 31, "gear": [{"n": "Rope"}, {"n": "**Hook**"}], "stale": "no"}"#);
    r.db().execute("UPDATE entities SET template_id = 900 WHERE id = 1", []).unwrap();
    r.add(2, "Bo", None, false, "", "", "");
    r.link(1, 2);
    let gm = r.t.gm.clone();
    r.saved(json!({"columns": [
        {"key": "tags", "label": "Marks <i>", "width": 120},
        {"key": "name"},
        {"key": "field:age"}, {"key": "field:gear"}, {"key": "stat:Body"}, {"key": "subtype"},
        {"key": "connections"}, {"key": "visibility"}, {"key": "updated"}
    ]})).await;
    let page = r.get(TABLE, &gm).await;
    assert_eq!(headings(&page), ["Marks &lt;i&gt;", "Name", "Age", "Gear", "Body", "Subtype", "Connections", "Visibility", "Updated"]);
    let a = area(&page);
    assert!(a.contains("style=\"width:120px\""));
    assert!(a.contains("<span class=\"tv-tag\">docks</span>") && a.contains("&lt;b&gt;crew&lt;/b&gt;") && !a.contains("<b>crew"));
    assert!(a.contains(">31</td>") && a.contains("- Rope<br>- <strong>Hook</strong>"));
    assert!(a.contains("<a href=\"/entity/2?w=") && a.contains(">Bo</a>"));
    assert!(a.contains("GM only") && a.contains("Everyone") && a.contains("2026-03-04"));
    assert!(!a.contains("<span class=\"entity-sub\">Runner"), "the subtype has its own column");
    // the dialog is offered the stats and the template's fields
    let offered = page.split("id=\"tv-data\">").nth(1).unwrap().split("</script>").next().unwrap();
    let offered: Value = serde_json::from_str(offered).unwrap();
    let keys: Vec<&str> = offered["available"].as_array().unwrap().iter().map(|a| a["key"].as_str().unwrap()).collect();
    for k in ["name", "summary", "stats", "stat:Body", "field:age", "field:gear"] {
        assert!(keys.contains(&k), "{k}: {keys:?}");
    }
    // "stats" expands to the automatic columns, without one already placed
    r.saved(json!({"columns": [{"key": "name"}, {"key": "stat:Body"}, {"key": "stats"}]})).await;
    assert_eq!(headings(&r.get(TABLE, &gm).await), ["Name", "Body"]);
}

#[tokio::test]
async fn a_player_is_sent_nothing_of_the_gms() {
    let r = rig("tv_leaks").await;
    r.db().execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, is_builtin, fields_json) VALUES (901, 1, 'Crew', 'crew-l', 'character', 0, ?1)",
        [r#"[{"id":"age","label":"Age","type":"text"},{"id":"plan","label":"Plan","type":"text"}]"#]).unwrap();
    r.add(1, "Ash", Some("Crew/Deck"), true, "Runner[gmonly] SECRETSUB[/gmonly]", "Open. [gmonly]SECRETSUM[/gmonly][for=999]SECRETFOR[/for][for=50]yours[/for][reveal=2999-01-01]SECRETLATER[/reveal]",
        "## Attributes\nBody: 4\n[gmonly]\nSecretstat: 9\n[/gmonly]\n## Entry\nPier. [gmonly]SECRETBODY[/gmonly]");
    r.set(1, "tags", "docks[gmonly],SECRETTAG[/gmonly]");
    r.set(1, "custom_fields_json", r#"{"age": "30 [gmonly]SECRETAGE[/gmonly]", "plan": "SECRETPLAN"}"#);
    r.db().execute("UPDATE entities SET template_id = 901 WHERE id = 1", []).unwrap();
    r.add(2, "SECRETNPC", Some("SECRETFOLDER"), false, "", "", "");
    r.add(3, "Friend", Some("Crew"), true, "", "", "[gmonly]## Entry\nSECRETONLY[/gmonly]");
    r.link(1, 2);
    r.link(2, 3);
    r.link(3, 1);
    let (gm, player) = (r.t.gm.clone(), r.player.clone());

    let pages = ["/kind/character?view=table", "/kind/character?view=grid", "/kind/character?folder=Crew", "/kind/character?view=table&sort=summary&dir=desc"];
    for path in pages {
        let seen = r.get(path, &player).await;
        assert!(!seen.contains("SECRET") && !seen.contains("Secretstat"), "{path}: {seen}");
        assert!(r.get(path, &gm).await.contains("SECRET"), "{path}: the GM sees it all");
    }
    assert!(r.get("/kind/character?folder=Crew%2FDeck&view=grid", &player).await.contains("yours"), "a [for=] block is for its player");

    // every column there is, with the GM keeping some from players
    r.saved(json!({"columns": [
        {"key": "name"}, {"key": "subtype"}, {"key": "summary"}, {"key": "tags"}, {"key": "stat:Body"}, {"key": "stat:Secretstat"},
        {"key": "field:age"}, {"key": "field:plan", "label": "GMHEADING", "players": false}, {"key": "connections"},
        {"key": "visibility", "players": true}, {"key": "updated"}
    ], "sort": {"key": "field:plan"}, "group": "visibility"})).await;
    for path in pages {
        let seen = r.get(path, &player).await;
        for word in ["SECRET", "Secretstat", "GMHEADING"] {
            if let Some(at) = seen.find(word) {
                panic!("{path}: {word}: {}", &seen[at.saturating_sub(300)..(at + 100).min(seen.len())]);
            }
        }
        assert!(!seen.contains("id=\"tv-area\"") || (!area(&seen).contains("GM only") && !area(&seen).contains("2026-03-04")), "{path}: who sees it, and when it was edited");
    }
    let seen = r.get(TABLE, &player).await;
    assert_eq!(headings(&seen), ["Name", "Subtype", "Description", "Tags", "Body", "Age", "Connections"]);
    assert!(!area(&seen).contains("group-section"), "grouping by who sees what is the GM's");
    assert!(area(&seen).contains(">Friend</a>"), "a link to an entry they may see stays");
    let all = r.get(TABLE, &gm).await;
    assert!(all.contains("GMHEADING") && all.contains("SECRETPLAN") && area(&all).contains("group-section") && all.contains(">SECRETNPC</a>"));

    // sorting or grouping by a kept column does nothing for a player, whether saved or asked for
    r.add(4, "Aaron", None, true, "", "", "");
    r.add(5, "Zed", None, true, "", "", "");
    r.set(5, "custom_fields_json", r#"{"plan": "a"}"#);
    r.db().execute("UPDATE entities SET template_id = 901 WHERE id = 5", []).unwrap();
    for (key, group) in [("field:plan", "field:plan"), ("visibility", "visibility"), ("updated", "")] {
        r.saved(json!({"columns": [{"key": "name"}, {"key": "field:plan", "players": false}, {"key": "updated"}], "sort": {"key": key, "dir": "desc"}, "group": group})).await;
        let plain = order(&r.get(TABLE, &player).await);
        assert_eq!(order(&r.get(&format!("{TABLE}&sort={}&dir=asc", key.replace(':', "%3A")), &player).await), plain, "{key}");
        assert!(!area(&r.get(TABLE, &player).await).contains("group-section"), "{key}");
        assert_eq!(plain, ["Friend", "Ash", "Aaron", "Zed"], "{key}: the folder-then-name order");
    }

    // a hidden word is not found by a player's search
    for word in ["SECRETBODY", "SECRETSUM", "SECRETTAG"] {
        assert!(r.get(&format!("{TABLE}&q={word}"), &player).await.contains("No characters matching"), "{word}");
        assert!(!r.get(&format!("{TABLE}&q={word}"), &gm).await.contains("No characters matching"), "{word}");
    }
    assert_eq!(order(&r.get(&format!("{TABLE}&q=Pier"), &player).await), ["Ash"]);

    // the preview is the GM's: a player's is ignored
    r.saved(json!({"columns": [{"key": "name"}]})).await;
    let forced = json!({"columns": [{"key": "name"}, {"key": "visibility"}, {"key": "summary"}], "stripes": true});
    let seen = r.get(&query(TABLE, &forced), &player).await;
    assert_eq!(headings(&seen), ["Name"]);
    assert!(!area(&seen).contains("tv-stripes") && !seen.contains("SECRET"));
}

#[tokio::test]
async fn the_gms_preview_shows_unsaved_settings_also_as_players_get_them() {
    let r = rig("tv_preview").await;
    r.add(1, "Ash", None, true, "", "Open [gmonly]SECRET[/gmonly]", "");
    r.add(2, "Hidden one", None, false, "", "", "");
    r.add(3, "Granted", None, false, "", "", "");
    r.db().execute("INSERT INTO entity_player_access (entity_id, user_id) VALUES (3, 50)", []).unwrap();
    let gm = r.t.gm.clone();
    let settings = json!({"columns": [{"key": "name"}, {"key": "summary", "players": true}, {"key": "visibility"}], "stripes": true});
    // the card view is asked; a preview is always the table
    let mine = r.get(&query("/kind/character?view=grid", &settings), &gm).await;
    assert_eq!(headings(&mine), ["Name", "Description", "Visibility"]);
    assert!(area(&mine).contains("tv-stripes") && area(&mine).contains("1 players") && mine.contains("SECRET"));
    let theirs = r.get(&format!("{}&tvas=players", query(TABLE, &settings)), &gm).await;
    assert_eq!(headings(&theirs), ["Name", "Description"]);
    assert_eq!(order(&theirs), ["Ash"], "no personal grants, nothing hidden");
    assert!(!area(&theirs).contains("SECRET"));
    assert_eq!(r.stored(), None, "a preview saves nothing");

    // a kind players may not open shows them nothing
    r.db().execute("UPDATE worlds SET section_access_json = ?1 WHERE id = 1", [r#"{"kind_character": {"player": "none"}}"#]).unwrap();
    let theirs = r.get(&format!("{}&tvas=players", query(TABLE, &settings)), &gm).await;
    assert!(theirs.contains("No characters") && !theirs.contains("id=\"tv-area\""), "{theirs}");
}

#[tokio::test]
async fn sorting_grouping_and_pages() {
    let r = rig("tv_sort").await;
    let zalgo = "B\u{0301}\u{0302}\u{0303}\u{0304}\u{0305}eta";
    r.add(1, "Gamma", Some("Crew/A"), true, "Runner", "", "## Attributes\nBody: 10");
    r.add(2, zalgo, Some("Crew/B"), true, "Fixer", "", "## Attributes\nBody: 9");
    r.add(3, "𝔄lpha", Some("Crew/A"), true, "", "", "");
    r.add(4, "Delta", Some("Crew"), true, "Runner", "", "## Attributes\nBody: -1");
    let gm = r.t.gm.clone();
    let plain = |page: &str| -> Vec<String> { order(page).iter().map(|n| if n.ends_with("eta") && n != "Delta" { "Beta".to_string() } else { n.replace('𝔄', "A") }).collect() };
    let sorted = |k: &str, d: &str| format!("{TABLE}&sort={k}&dir={d}");
    // plain forms: a styled A is an A, a flooded B is a B
    assert_eq!(plain(&r.get(&sorted("name", "asc"), &gm).await), ["Alpha", "Beta", "Delta", "Gamma"]);
    assert_eq!(plain(&r.get(&sorted("name", "desc"), &gm).await), ["Gamma", "Delta", "Beta", "Alpha"]);
    // numbers by value; nothing goes last both ways
    assert_eq!(plain(&r.get(&sorted("stat%3ABody", "asc"), &gm).await), ["Delta", "Beta", "Gamma", "Alpha"]);
    assert_eq!(plain(&r.get(&sorted("stat%3ABody", "desc"), &gm).await), ["Gamma", "Beta", "Delta", "Alpha"]);
    let page = r.get(&sorted("stat%3ABody", "asc"), &gm).await;
    assert!(area(&page).contains("aria-sort=\"ascending\"") && area(&page).contains("sort=stat%3ABody&amp;dir=desc"), "a second click turns it round");
    // a column that is not shown cannot be sorted by
    assert_eq!(order(&r.get(&sorted("tags", "desc"), &gm).await), order(&r.get(TABLE, &gm).await));

    // a saved order, and a folder of folders keeps its sections
    r.saved(json!({"sort": {"key": "name", "dir": "desc"}})).await;
    assert_eq!(plain(&r.get(TABLE, &gm).await), ["Gamma", "Delta", "Beta", "Alpha"]);
    let inside = r.get("/kind/character?folder=Crew", &gm).await;
    assert_eq!(area(&inside).matches("class=\"group-section\"").count(), 3);
    assert_eq!(plain(&inside), ["Gamma", "Alpha", "Beta", "Delta"], "A, B, then the folder itself");

    // groups: counted over all pages, the ones without a value last
    r.saved(json!({"group": "subtype", "sort": {"key": "name"}})).await;
    let page = r.get(TABLE, &gm).await;
    let labels: Vec<&str> = area(&page).split("class=\"group-label\">").skip(1).map(|c| c.split('<').next().unwrap()).collect();
    assert_eq!(labels, ["Fixer", "Runner", "None"]);
    assert_eq!(plain(&page), ["Beta", "Delta", "Gamma", "Alpha"]);

    for n in 0..12 {
        r.add(100 + n, &format!("Crowd {n:02}"), None, true, "Crowd", "", "");
    }
    r.saved(json!({"per_page": 5, "group": "subtype"})).await;
    let first = r.get(&format!("{TABLE}&q=Crowd&sort=name&dir=desc"), &gm).await;
    assert_eq!(order(&first).len(), 5);
    assert_eq!(order(&first)[0], "Crowd 11");
    assert!(first.contains("Page 1 of 3") && first.contains("q=Crowd&amp;view=table&amp;sort=name&amp;dir=desc&amp;page=2"), "{first}");
    assert!(area(&first).contains("<span class=\"group-count\">12</span>"));
    let last = r.get(&format!("{TABLE}&q=Crowd&sort=name&dir=desc&page=3"), &gm).await;
    assert_eq!(order(&last), ["Crowd 01", "Crowd 00"]);
    r.saved(json!({"per_page": 0})).await;
    let all = r.get(TABLE, &gm).await;
    assert!(order(&all).len() == 16 && !all.contains("class=\"pagination\""));
}

#[tokio::test]
async fn a_world_export_carries_the_settings_and_an_import_puts_them_back() {
    let r = rig("tv_export").await;
    r.add(1, "Ash", None, true, "", "x", "");
    let gm = r.t.gm.clone();
    let export = r.get("/worlds/1/export", &gm).await;
    assert!(!export.contains("table_views"), "nothing saved: the file is as before");
    r.saved(json!({"columns": [{"key": "name"}, {"key": "tags", "label": "Marks"}], "stripes": true})).await;
    let export = r.get("/worlds/1/export", &gm).await;
    let file: Value = serde_json::from_str(&export).unwrap();
    assert_eq!(file["world"]["table_views"]["character"]["columns"][1]["label"], "Marks");
    r.saved(Value::Null).await;
    assert_eq!(r.stored(), None);
    let (status, _, body) = common::send_multipart(&r.t.app, "/worlds/1/import", &gm, &[], Some(("file", "w.json", "application/json", export.into_bytes()))).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
    assert_eq!(headings(&r.get(TABLE, &gm).await), ["Name", "Marks"]);
}

#[tokio::test]
async fn an_older_database_gets_the_column_at_start() {
    let r = rig("tv_heal").await;
    r.db().execute_batch("ALTER TABLE worlds DROP COLUMN table_views_json").unwrap();
    nd_gateway::startup::init_db(&r.t.cfg);
    assert_eq!(r.stored(), None);
}
