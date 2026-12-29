//! Entries tagged as primary sources of a Workbench chat: the routes and who may use them, that they are saved with the chat, that they come first and whole,
//! that what does not fit is named, and that hidden parts follow the chat's rules.
mod common;
mod prompt_rig;

use prompt_rig::{last_message, material, rig, Rig};
use serde_json::{json, Value};

const SEARCH: &str = "/api/ai/projects/11/tag-entities";

fn db(r: &Rig) -> rusqlite::Connection {
    rusqlite::Connection::open(&r.t.cfg.db_path).unwrap()
}

fn add(r: &Rig, id: i64, world: i64, name: &str, aliases: &str, body: &str) {
    db(r).execute("INSERT INTO entities (id, world_id, kind, name, aliases, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, ?2, 'character', ?3, ?4, 'A ferryman', ?5, 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')",
        rusqlite::params![id, world, name, aliases, body]).unwrap();
}

async fn status(r: &Rig, method: &str, path: &str, cookie: &str, body: Option<Value>) -> u16 {
    common::send(&r.t.app, method, path, cookie, body, &[]).await.0.as_u16()
}

#[tokio::test]
async fn only_the_gm_searches_and_tags_entries_of_this_world() {
    let r = rig("primary_perm.db", 32768, None).await;
    add(&r, 999, 1, "Zorblat", "Зорб, The Ferryman", "x");
    db(&r).execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).unwrap();
    add(&r, 998, 2, "Zorblat of elsewhere", "", "x");
    common::add_user(&r.t, 50, "p@example.test", "player");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let gm = r.t.gm.clone();

    for q in ["zorb", "зорб", "ferry", "Зорблат"] {
        let found = r.call("GET", &format!("{SEARCH}?q={}", urlencode(q)), None).await;
        let ids: Vec<i64> = found["entities"].as_array().unwrap().iter().filter_map(|e| e["id"].as_i64()).collect();
        assert_eq!(ids, [999], "{q}: {found}");
    }
    assert_eq!(status(&r, "GET", SEARCH, &player, None).await, 403);
    assert_eq!(status(&r, "GET", SEARCH, "", None).await, 401);
    assert_eq!(status(&r, "GET", "/api/ai/projects/999/tag-entities", &gm, None).await, 404);

    let (_, view) = r.turn(json!({})).await;
    let chat = view["chat_id"].as_i64().unwrap();
    let save = format!("/api/ai/projects/11/chats/{chat}/primary");
    assert_eq!(status(&r, "POST", &save, &player, Some(json!({"ids": [999]}))).await, 403);
    assert_eq!(status(&r, "POST", &save, &gm, Some(json!({"ids": [998]}))).await, 404, "another world's entry");
    assert_eq!(status(&r, "POST", &save, &gm, Some(json!({"ids": "999"}))).await, 422);
    assert_eq!(status(&r, "POST", "/api/ai/projects/11/chats/4242/primary", &gm, Some(json!({"ids": [999]}))).await, 404);
    assert_eq!(status(&r, "POST", "/api/ai/projects/11/turns", &gm, Some(json!({"text": "x", "primary": [998]}))).await, 404);

    let saved = r.call("POST", &save, Some(json!({"ids": [999, 999]}))).await;
    assert_eq!(saved["primary"], json!([{"id": 999, "name": "Zorblat", "kind": "character"}]));
    assert_eq!(r.call("GET", &format!("/api/ai/projects/11/chats/{chat}"), None).await["primary"], saved["primary"]);
    // a deleted entry leaves the list
    db(&r).execute("DELETE FROM entities WHERE id=999", []).unwrap();
    assert_eq!(r.call("GET", &format!("/api/ai/projects/11/chats/{chat}"), None).await["primary"], json!([]));
}

fn urlencode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[tokio::test]
async fn tagged_entries_come_first_and_whole_and_stay_with_the_chat() {
    let r = rig("primary_turn.db", 32768, None).await;
    add(&r, 999, 1, "Zorblat", "Зорб", "Zorblat wears a red coat.\n\n[gmonly]\nZorblat is secretly a lich-king.\n[/gmonly]\n\nZorblat rows at night.");
    db(&r).execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 999, 900, 'works for')", []).unwrap();

    let (sent, view) = r.turn(json!({"primary": [999]})).await;
    let m = material(&sent[0]);
    let start = &m[m.find("[S1]").unwrap()..m.find("[S2]").unwrap()];
    for part in ["Zorblat (character, id 999) - PRIMARY", "Other names: Зорб", "A ferryman", "red coat", "rows at night", "lich-king", "works for: Harbour Company 0"] {
        assert!(start.contains(part), "{part}: {start}");
    }
    assert!(m.contains("Harbour Company"), "the other passages still come, after it");
    assert_eq!(m.matches("(character, id 999)").count(), 1, "it is not found a second time");
    let last = last_message(&sent[0]);
    assert!(last.contains("PRIMARY SOURCES: [S1] are the entries the GM tagged"), "{last}");
    assert_eq!(view["message"]["primary"]["used"], json!(["Zorblat"]));
    assert_eq!(view["message"]["citations"][0]["ref"], "999");

    // the next message of the chat still has it, without saying so again
    let chat = view["chat_id"].as_i64().unwrap();
    let (sent, _) = r.turn(json!({"chat_id": chat, "text": "What does he wear?"})).await;
    assert!(material(&sent[0]).contains("- PRIMARY") && material(&sent[0]).contains("red coat"));
    // an image prompt leaves the hidden part out, as for any source
    let (sent, _) = r.turn(json!({"chat_id": chat, "text": "krea 2 portrait prompt of him"})).await;
    assert!(material(&sent[0]).contains("- PRIMARY") && !material(&sent[0]).contains("lich-king"), "{}", material(&sent[0]));
    // the same in entity text and Deep read
    let (sent, _) = r.turn(json!({"chat_id": chat, "paste_ready": true})).await;
    assert!(last_message(&sent[0]).contains("PRIMARY SOURCES"));
    let (sent, _) = r.turn(json!({"chat_id": chat, "deep": true, "tier": "high"})).await;
    let answer = sent.last().unwrap();
    assert!(material(answer).contains("- PRIMARY") && material(answer).contains("lich-king"), "{}", material(answer));
    // removed: gone from the chat
    let (sent, view) = r.turn(json!({"chat_id": chat, "primary": []})).await;
    assert!(!last_message(&sent[0]).contains("PRIMARY"));
    assert!(view["message"].get("primary").is_none());
}

#[tokio::test]
async fn what_does_not_fit_is_named() {
    let r = rig("primary_fit.db", 8192, None).await;
    add(&r, 999, 1, "Bigone", "", &"The big one remembers every tide of the harbour. ".repeat(900));
    add(&r, 998, 1, "Second", "", &"The second remembers every rope of the harbour. ".repeat(900));
    let (sent, view) = r.turn(json!({"primary": [999, 998], "window": 8192})).await;
    let p = &view["message"]["primary"];
    assert_eq!(p["cut"][0][0], "Bigone", "{view}");
    assert!(p["cut"][0][1].as_u64().unwrap() < 100);
    assert_eq!(p["left"], json!(["Second"]));
    assert!(material(&sent[0]).contains("[Cut here: the rest of this entry did not fit]"));
    let last = last_message(&sent[0]);
    assert!(last.contains("Not all of the tagged entries fitted: Bigone (only the first") && last.contains("Second (not at all)"), "{last}");
    assert!(view["message"]["model_tier"].as_str().unwrap().contains("Second did not fit"), "{view}");
}
