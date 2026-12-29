//! Image-prompt guides in the Workbench: the routes, who may use them, what a chat turn adds for one, and that hidden parts stay out of a picture's prompt.
mod common;
mod prompt_rig;

use prompt_rig::{last_message, material, rig, Rig};
use serde_json::{json, Value};

const GUIDES: &str = "/api/ai/projects/11/image-guides";
const RULES: &str = "IMAGE PROMPT for ";

fn guide<'a>(list: &'a Value, id: &str) -> &'a Value {
    list["guides"].as_array().unwrap().iter().find(|g| g["id"] == id).unwrap_or_else(|| panic!("no {id} in {list}"))
}

async fn status(r: &Rig, method: &str, path: &str, cookie: &str, body: Option<Value>) -> u16 {
    common::send(&r.t.app, method, path, cookie, body, &[]).await.0.as_u16()
}

#[tokio::test]
async fn only_the_gm_reads_and_changes_guides() {
    let r = rig("image_guides_perm.db", 32768, None).await;
    common::add_user(&r.t, 50, "p@example.test", "player");
    common::add_user(&r.t, 51, "a@example.test", "assistant");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let assistant = common::login(&r.t, "a@example.test", "pw-a@example.test").await;
    for cookie in [&player, &assistant] {
        assert_eq!(status(&r, "GET", GUIDES, cookie, None).await, 403);
        assert_eq!(status(&r, "POST", GUIDES, cookie, Some(json!({"name": "X model", "short": "s"}))).await, 403);
        assert_eq!(status(&r, "POST", &format!("{GUIDES}/krea-2/reset"), cookie, Some(json!({}))).await, 403);
    }
    assert_eq!(status(&r, "GET", GUIDES, "", None).await, 401);
    assert_eq!(status(&r, "GET", "/api/ai/projects/999/image-guides", &r.t.gm, None).await, 404);
}

#[tokio::test]
async fn a_gm_edits_adds_resets_and_deletes_guides() {
    let r = rig("image_guides_routes.db", 32768, None).await;
    let list = r.call("GET", GUIDES, None).await;
    let krea = guide(&list, "krea-2").clone();
    assert_eq!((krea["custom"].as_bool(), krea["edited"].as_bool()), (Some(false), Some(false)));
    assert!(krea["sources"][0]["url"].as_str().unwrap().starts_with("https://"));

    // an edit overlays the built-in one and keeps its sources and names
    let saved = r.call("POST", GUIDES, Some(json!({"id": "krea-2", "name": "Krea 2", "short": "My own rules ```here", "full": "", "template": "<x>", "negative": false, "aliases": ["кря"]}))).await;
    assert_eq!(saved["guide"]["short"], "My own rules '''here");
    assert_eq!(saved["guide"]["full"], "My own rules '''here");
    assert_eq!(saved["guide"]["edited"], true);
    assert_eq!(saved["guide"]["updated"], false);
    assert_eq!(saved["guide"]["sources"], krea["sources"]);
    // a later version of the built-in text leaves the edit alone and says so
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("UPDATE ai_image_guides SET base_hash='an older text' WHERE id='krea-2'", []).unwrap();
    let list = r.call("GET", GUIDES, None).await;
    assert_eq!((guide(&list, "krea-2")["updated"].as_bool(), guide(&list, "krea-2")["short"].as_str()), (Some(true), Some("My own rules '''here")));

    let back = r.call("POST", &format!("{GUIDES}/krea-2/reset"), Some(json!({}))).await;
    assert_eq!(back["deleted"], false);
    assert_eq!(guide(&r.call("GET", GUIDES, None).await, "krea-2")["short"], krea["short"]);

    let added = r.call("POST", GUIDES, Some(json!({"name": "HiDream O1", "short": "Sentences.", "negative": true}))).await;
    assert_eq!(added["guide"]["id"], "hidream-o-1");
    assert_eq!(added["guide"]["custom"], true);
    // the same name again is another guide, not an overwrite
    assert_eq!(r.call("POST", GUIDES, Some(json!({"name": "HiDream O1", "short": "Other."}))).await["guide"]["id"], "hidream-o-1-2");
    assert_eq!(r.call("POST", &format!("{GUIDES}/hidream-o-1/reset"), Some(json!({}))).await["deleted"], true);
    assert!(!r.call("GET", GUIDES, None).await["guides"].as_array().unwrap().iter().any(|g| g["id"] == "hidream-o-1"));

    let gm = r.t.gm.clone();
    for bad in [json!({"name": "", "short": "s"}), json!({"name": "A", "short": ""}), json!({"name": "A", "short": "x".repeat(901)}), json!({"name": "A", "short": "s", "aliases": ["a"]}), json!({"name": "A", "short": "s", "aliases": "no"})] {
        assert_eq!(status(&r, "POST", GUIDES, &gm, Some(bad.clone())).await, 422, "{bad}");
    }
    assert_eq!(status(&r, "POST", GUIDES, &gm, Some(json!({"id": "nope", "name": "A", "short": "s"}))).await, 404);
    assert_eq!(status(&r, "POST", &format!("{GUIDES}/nope/reset"), &gm, Some(json!({}))).await, 404);
}

#[tokio::test]
async fn a_turn_takes_the_guide_of_the_model_it_names_and_says_so() {
    let r = rig("image_guides_turn.db", 32768, None).await;
    let (sent, view) = r.turn(json!({"text": "Write a z image prompt for the north gate"})).await;
    let last = last_message(&sent[0]);
    assert!(last.contains("IMAGE PROMPT for Z-Image Turbo") && last.contains("takes no negative prompt"), "{last}");
    assert_eq!(view["message"]["image_guide"]["id"], "z-image-turbo");
    assert_eq!(view["message"]["image_guide"]["how"], "named");
    // the rules are in the last message only: the system message stays what it was
    assert!(!sent[0]["messages"][0]["content"].as_str().unwrap().contains(RULES));
    // no draft is made and no entity instructions are added
    assert!(!last.contains("nd-draft"), "{last}");

    // a question stays a question
    let (sent, view) = r.turn(json!({})).await;
    assert!(!last_message(&sent[0]).contains(RULES));
    assert!(view["message"].get("image_guide").is_none());

    // a guide the GM added is found by its name, and its negative prompt asked for
    r.call("POST", GUIDES, Some(json!({"name": "Dreamweaver", "short": "Short sentences only.", "negative": true, "negative_default": "blur"}))).await;
    let (sent, view) = r.turn(json!({"text": "dreamweaver prompt of the gate"})).await;
    let last = last_message(&sent[0]);
    assert!(last.contains("Short sentences only.") && last.contains("Negative prompt:") && last.contains("blur"), "{last}");
    assert_eq!(view["message"]["image_guide"]["name"], "Dreamweaver");
}

#[tokio::test]
async fn the_switch_and_the_list_are_saved_and_used() {
    let r = rig("image_guides_picker.db", 32768, None).await;
    let settings = "/api/ai/projects/11/wb-settings";
    r.call("POST", settings, Some(json!({"composer": {"image_model": "chroma", "image_mode": true}}))).await;
    // picked in the list, with the switch on: any message is a picture to describe
    let (sent, view) = r.turn(json!({"text": "the old lighthouse at night", "image_mode": true, "image_model": "chroma"})).await;
    assert!(last_message(&sent[0]).contains("IMAGE PROMPT for Chroma"));
    assert_eq!(view["message"]["image_guide"]["how"], "picker");
    // back to Automatic: the one picked last is used when the message names none
    r.call("POST", settings, Some(json!({"composer": {"image_model": "auto", "image_mode": false}}))).await;
    let (_, view) = r.turn(json!({"text": "image prompt of the north gate", "image_model": "auto"})).await;
    assert_eq!((view["message"]["image_guide"]["id"].as_str(), view["message"]["image_guide"]["how"].as_str()), (Some("chroma"), Some("last")));
    let gm = r.t.gm.clone();
    assert_eq!(status(&r, "POST", settings, &gm, Some(json!({"composer": {"image_model": "../x"}}))).await, 422);
}

async fn finished(r: &Rig, tid: i64) -> Value {
    for _ in 0..600 {
        let v = r.call("GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await;
        if v["status"] != "running" {
            return v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    panic!("the turn never finished");
}

#[tokio::test]
async fn the_picture_switch_combines_with_create_entity_text_and_ask_me_first() {
    let r = rig("image_guides_combined.db", 32768, None).await;
    let turn = |extra: Value| {
        let mut body = json!({"text": "the old lighthouse keeper", "image_mode": true, "image_model": "krea-2"});
        for (k, v) in extra.as_object().unwrap() { body[k] = v.clone(); }
        body
    };
    let both = "This answer has TWO parts";
    let (sent, view) = r.turn(turn(json!({"create": true}))).await;
    let last = last_message(&sent[0]);
    assert!(last.contains(both) && last.contains("nd-draft") && last.contains("IMAGE PROMPT for Krea 2") && last.contains("End with the picture prompt"), "{last}");
    assert_eq!(view["message"]["image_guide"]["id"], "krea-2");

    let (sent, _) = r.turn(turn(json!({"paste_ready": true}))).await;
    let last = last_message(&sent[0]);
    assert!(last.contains(both) && last.contains("nd-text"), "{last}");

    // all four: the questions come first, and the answer after them is the entry and its prompt
    r.seen.lock().unwrap().clear();
    let mut body = turn(json!({"create": true, "paste_ready": true, "ask_first": true, "think": "off", "tier": "off", "window": 32768, "ask_mode": "when_needed"}));
    body["system_template"] = json!("You answer for the GM.\n\nEVIDENCE for the latest question:\n{{EVIDENCE}}");
    let tid = r.call("POST", "/api/ai/projects/11/turns", Some(body)).await["turn_id"].as_i64().unwrap();
    let card = finished(&r, tid).await;
    assert_eq!(card["status"], "waiting", "{card}");
    r.seen.lock().unwrap().clear();
    let id = card["ask"]["questions"][0]["id"].clone();
    let next = r.call("POST", &format!("/api/ai/projects/11/turns/{tid}/answer"), Some(json!({"answers": [{"id": id, "decide": true}]}))).await;
    // creating also confirms what it understood before it writes
    let confirm = finished(&r, next["turn_id"].as_i64().unwrap()).await;
    assert_eq!(confirm["ask"]["kind"], "confirm", "{confirm}");
    r.seen.lock().unwrap().clear();
    let next = r.call("POST", &format!("/api/ai/projects/11/turns/{}/answer", confirm["id"]), Some(json!({"answers": [{"id": "confirm", "choices": ["Looks right"]}]}))).await;
    let done = finished(&r, next["turn_id"].as_i64().unwrap()).await;
    assert_eq!(done["status"], "done", "{done}");
    let sent = r.seen.lock().unwrap().clone();
    let last = last_message(sent.last().unwrap());
    assert!(last.contains(both) && last.contains("IMAGE PROMPT for Krea 2") && last.contains("nd-draft"), "{last}");

    // the switch off: a message that asks for a prompt stays a prompt
    let (sent, _) = r.turn(json!({"text": "krea 2 prompt of the north gate", "create": true, "paste_ready": true})).await;
    let last = last_message(&sent[0]);
    assert!(last.contains("IMAGE PROMPT for Krea 2") && !last.contains(both) && !last.contains("nd-draft") && !last.contains("nd-text"), "{last}");
}

#[tokio::test]
async fn hidden_parts_stay_out_of_a_picture_unless_asked_for() {
    let r = rig("image_guides_secret.db", 32768, None).await;
    let db = rusqlite::Connection::open(&r.t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (999, 1, 'character', 'Zorblat', 'A ferryman', 'Zorblat wears a red coat.\n\n[gmonly]\nZorblat is secretly a lich-king.\n[/gmonly]\n\nZorblat rows at night.', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let (sent, _) = r.turn(json!({"text": "krea 2 portrait prompt of Zorblat"})).await;
    let m = material(&sent[0]);
    assert!(m.contains("red coat") && m.contains("rows at night") && !m.contains("lich-king") && !m.contains("gmonly") && !m.contains("HIDDEN-"), "{m}");
    // asked for: they are read
    let (sent, _) = r.turn(json!({"text": "krea 2 portrait prompt of Zorblat, include the secrets"})).await;
    assert!(material(&sent[0]).contains("lich-king"));
    // an ordinary question of the GM reads everything, as before
    let (sent, _) = r.turn(json!({"text": "Who is Zorblat?"})).await;
    assert!(material(&sent[0]).contains("lich-king"));

    // the same for a source added to the project
    r.call("POST", "/api/ai/projects/11/sources", Some(json!({"kind": "entity", "ref": "999"}))).await;
    let (sent, _) = r.turn(json!({"text": "krea 2 portrait prompt of Zorblat"})).await;
    assert!(material(&sent[0]).contains("red coat") && !material(&sent[0]).contains("lich-king"), "{}", material(&sent[0]));
}
