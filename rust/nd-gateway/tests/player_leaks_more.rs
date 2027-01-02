//! Leftovers of the leak audit: map-event dialog, whispers a map event sends to the GM, spotlight captions, and player edit forms.
mod common;

use axum::http::StatusCode;
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn one(t: &common::TestApp, sql: &str) -> String {
    db(t).query_row(sql, [], |r| r.get(0)).unwrap()
}

async fn world(name: &str) -> (common::TestApp, String, String) {
    let t = common::start(name).await;
    common::add_user(&t, 50, "pia@example.test", "player");
    common::add_user(&t, 51, "ash@example.test", "assistant");
    let pia = common::login(&t, "pia@example.test", "pw-pia@example.test").await;
    let ash = common::login(&t, "ash@example.test", "pw-ash@example.test").await;
    (t, pia, ash)
}

fn open_sections(t: &common::TestApp) {
    let access: serde_json::Map<String, Value> = nd_perm::sections::SECTION_PERMISSION_IDS
        .iter().map(|id| (id.to_string(), json!({"player": "edit", "assistant": "edit"}))).collect();
    db(t).execute("UPDATE worlds SET section_access_json = ?1 WHERE id = 1", [Value::Object(access).to_string()]).unwrap();
}

const SCRIPT: &str = "say Guard: Halt. [gmonly]ZQSAYGM[/gmonly] [for=999]ZQSAYFOR[/for] [reveal=2999-01-01]ZQSAYREVEAL[/reveal]\n\
tell_gm ZQTELLGM they found the door\n\
choice What now? [gmonly]ZQPROMPT[/gmonly]\n  option Leave [gmonly]ZQOPTION[/gmonly]\n    say Fine.\n  option [gmonly]ZQHIDDENOPTION[/gmonly]\n    say Secret.\n";

#[tokio::test]
async fn map_event_dialog_and_its_notes_are_filtered_for_whoever_is_not_the_gm() {
    let (t, pia, ash) = world("leaks-events.db").await;
    open_sections(&t);
    db(&t).execute_batch(
        r#"INSERT INTO schematics (id, world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, created_at, updated_at) VALUES
             (600, 1, 'Dungeon', 'd', 0, 100, 100, '#000000', '[{"id":"e1","type":"pin","x":10,"y":10,"label":"Lever [gmonly]ZQLABEL[/gmonly]"},{"id":"t1","type":"token","x":10,"y":10,"r":10,"pc_id":1}]', 'none', '2026-01-01 00:00:00', '2026-01-01 00:00:00');
           INSERT INTO player_characters (id, world_id, owner_user_id, name, level, created_at, updated_at) VALUES (1, 1, 50, 'Pia hero', 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00');"#,
    ).unwrap();
    let (status, _, body) = common::send(&t.app, "POST", "/api/maps/schematic/d/events/e1", &t.gm, Some(json!({"script": SCRIPT})), &[]).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let secrets = ["ZQSAYGM", "ZQSAYFOR", "ZQSAYREVEAL", "ZQPROMPT", "ZQOPTION", "ZQHIDDENOPTION", "ZQLABEL", "ZQTELLGM"];
    let clean = |what: &str, text: &str| {
        for s in secrets {
            assert!(!text.contains(s), "{what}: {s} in {text}");
        }
    };
    for (who, cookie) in [("player", &pia), ("assistant", &ash)] {
        for path in ["/api/maps/schematic/d/event-targets", "/maps/schematic/d/view.json", "/maps/schematic/d/view"] {
            let (_, _, body) = common::send(&t.app, "GET", path, cookie, None, &[]).await;
            clean(&format!("{who} {path}"), &body);
        }
        let (status, _, first) = common::send(&t.app, "POST", "/api/maps/schematic/d/events/e1/start", cookie,
            Some(json!({"character_id": if who == "player" { Some(1) } else { None }})), &[]).await;
        // an assistant acts for nobody unless the map lets them; only a player with a token is sure to get the scene
        if who == "assistant" && !status.is_success() {
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{who}: {first}");
        clean(who, &first);
        assert!(first.contains("Halt."), "{first}");
        let session = serde_json::from_str::<Value>(&first).unwrap()["session"].as_str().unwrap().to_string();
        let advance = format!("/api/maps/schematic/d/events/session/{session}/advance");
        let (_, _, second) = common::send(&t.app, "POST", &advance, cookie, Some(json!({"seq": 1})), &[]).await;
        clean(who, &second);
        let v: Value = serde_json::from_str(&second).unwrap();
        assert_eq!(v["options"].as_array().map(Vec::len), Some(1), "{second}");
        assert_eq!(v["options"][0]["label"], "Leave", "{second}");
        // a repeated request replays what was sent
        let (_, _, again) = common::send(&t.app, "POST", &advance, cookie, Some(json!({"seq": 1})), &[]).await;
        clean(who, &again);
    }
    // the GM reads the script as written
    let (_, _, gm) = common::send(&t.app, "POST", "/api/maps/schematic/d/events/e1/start", &t.gm, Some(json!({})), &[]).await;
    assert!(gm.contains("ZQSAYGM"), "{gm}");
    // the note the script sends the GM: the GM reads it, the player whose step sent it does not
    let (_, _, mine) = common::send(&t.app, "GET", "/api/direct-interactions", &pia, None, &[]).await;
    assert!(mine.contains("whisper"), "{mine}");
    clean("player's interactions", &mine);
    let (_, _, theirs) = common::send(&t.app, "GET", "/api/direct-interactions", &t.gm, None, &[]).await;
    assert!(theirs.contains("ZQTELLGM"), "{theirs}");
}

#[tokio::test]
async fn a_picture_of_a_hidden_entry_goes_to_the_table_without_its_name() {
    let (t, pia, _) = world("leaks-spot.db").await;
    db(&t).execute_batch(
        "INSERT INTO entities (id, world_id, kind, name, visible_to_players, image_url, updated_at) VALUES
           (900, 1, 'character', 'ZQSECRETNAME', 0, '/uploads/a.png', '2026-01-01 00:00:00'), (901, 1, 'character', 'Open Person', 1, '/uploads/b.png', '2026-01-01 00:00:00');",
    ).unwrap();
    for (url, caption) in [("/uploads/a.png", ""), ("/uploads/b.png", "Open Person")] {
        let (status, _, body) = common::send(&t.app, "POST", "/images/spotlight", &t.gm, Some(json!({"url": url})), &[]).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, _, state) = common::send(&t.app, "GET", "/api/spotlight", &pia, None, &[]).await;
        let v: Value = serde_json::from_str(&state).unwrap();
        assert_eq!(v["label"], caption, "{state}");
        assert!(!state.contains("ZQSECRETNAME"), "{state}");
    }
    // what the GM types is what is shown
    let (_, _, _) = common::send(&t.app, "POST", "/images/spotlight", &t.gm, Some(json!({"url": "/uploads/a.png", "label": "A stranger"})), &[]).await;
    let (_, _, state) = common::send(&t.app, "GET", "/api/spotlight", &pia, None, &[]).await;
    assert!(state.contains("A stranger"), "{state}");
}

#[tokio::test]
async fn a_players_table_with_hidden_text_is_not_theirs_to_open_or_overwrite() {
    let (t, pia, _) = world("leaks-table.db").await;
    open_sections(&t);
    db(&t).execute_batch(
        r#"INSERT INTO random_tables (id, world_id, name, slug, category, description, is_builtin, entries_json, created_by_user_id, created_at, updated_at) VALUES
             (700, 1, 'Mine', 'mine', 'x', 'plain', 0, '[{"label":"coin [gmonly]ZQTABLEENT[/gmonly]","weight":1}]', 50, '2026-01-01 00:00:00', '2026-01-01 00:00:00'),
             (701, 1, 'Also mine', 'also', 'x', 'plain', 0, '[{"label":"coin","weight":1}]', 50, '2026-01-01 00:00:00', '2026-01-01 00:00:00');"#,
    ).unwrap();
    let (status, _, page) = common::send(&t.app, "GET", "/tables/700/edit", &pia, None, &[]).await;
    assert!(!status.is_success() && !page.contains("ZQTABLEENT"), "{status} {page}");
    let (status, _, _) = common::send_form(&t.app, "/tables/700/edit", &pia, "name=Mine&entries_json=%5B%5D").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _, _) = common::send_form(&t.app, "/tables/700/delete", &pia, "").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(one(&t, "SELECT entries_json FROM random_tables WHERE id = 700").contains("ZQTABLEENT"));
    // a table with nothing hidden stays editable, and the GM edits either
    let (status, _, _) = common::send(&t.app, "GET", "/tables/701/edit", &pia, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, page) = common::send(&t.app, "GET", "/tables/700/edit", &t.gm, None, &[]).await;
    assert!(status.is_success() && page.contains("ZQTABLEENT"));
}

#[tokio::test]
async fn saving_a_filtered_quest_keeps_redacted_and_own_passages() {
    let (t, pia, _) = world("leaks-redact.db").await;
    open_sections(&t);
    let body = "Go [redacted]ZQRED[/redacted] north. [for=50]ZQMINE[/for] [gmonly]ZQGM[/gmonly]";
    db(&t).execute(
        "INSERT INTO quests (id, world_id, title, status, category, summary, body, linked_entities_json, visible_to_players, created_by_user_id, created_at, updated_at)
         VALUES (1, 1, 'Quest', 'active', '', '', ?1, '[]', 1, 50, '2026-01-01 00:00:00', '2026-01-01 00:00:00')", [body],
    ).unwrap();
    let enc = |s: &str| percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string();
    let shown = nd_perm::gmonly::strip_gm_only(body, Some(50), nd_render::now_minute()).unwrap();
    let save = |text: String| format!("title=Quest&status=active&summary=&body={}&linked_entities_json=%5B%5D", enc(&text));
    // saved as shown: byte for byte what it was
    let (status, _, _) = common::send_form(&t.app, "/quests/1/edit", &pia, &save(shown.clone())).await;
    assert!(status.is_redirection(), "{status}");
    assert_eq!(one(&t, "SELECT body FROM quests WHERE id = 1"), body);
    // edited: the sealed passage comes back where it was, the GM's block at the end
    common::send_form(&t.app, "/quests/1/edit", &pia, &save(shown.replace("north", "south"))).await;
    let now = one(&t, "SELECT body FROM quests WHERE id = 1");
    assert!(now.contains("[redacted]ZQRED[/redacted] south") && now.contains("ZQGM") && now.contains("ZQMINE"), "{now}");
    assert!(!now.contains("[redacted][/redacted]"), "{now}");
}

#[tokio::test]
async fn a_players_stale_token_move_does_not_send_the_whole_map() {
    let (t, pia, _) = world("leaks-stale.db").await;
    db(&t).execute_batch(
        r#"INSERT INTO combat_sessions (id, world_id, name, combatants_json, round_num, active_idx, rev, is_template, created_at, updated_at) VALUES
             (1, 1, 'Fight', '[{"id":"a","name":"ZQLURKER","visible":false,"source":"manual","hp":5,"max_hp":5,"initiative":3,"notes":"ZQNOTES"}]', 1, 0, 7, 0, '2026-01-01 00:00:00', '2026-01-01 00:00:00');
           INSERT INTO schematics (id, world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, combat_session_id, created_at, updated_at) VALUES
             (600, 1, 'Dungeon', 'd', 0, 100, 100, '#000000', '[{"id":"h","type":"pin","x":1,"y":1,"label":"ZQHIDDEN","hidden":true},{"id":"t1","type":"token","x":10,"y":10,"r":10,"pc_id":1,"name":"Pia [gmonly]ZQTOKEN[/gmonly]"}]', 'none', 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00');
           INSERT INTO player_characters (id, world_id, owner_user_id, name, level, created_at, updated_at) VALUES (1, 1, 50, 'Pia hero', 1, '2026-01-01 00:00:00', '2026-01-01 00:00:00');"#,
    ).unwrap();
    let body = json!({"x": 20, "y": 20, "actor_pc_id": 1, "scene_rev": 0, "combat_rev": 1, "operation_id": "op-1"});
    let (status, _, text) = common::send(&t.app, "PATCH", "/api/maps/schematic/d/tokens/t1", &pia, Some(body), &[]).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    for secret in ["ZQLURKER", "ZQNOTES", "ZQHIDDEN", "ZQTOKEN"] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}
