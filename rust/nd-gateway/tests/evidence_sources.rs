//! Sources and citations: every source an answer was given has a stable id and metadata, a finished Workbench turn carries its ledger
//! and says what it claims without a source, and the players' Chronicler is given (and shows) only what the asker could open.
mod common;

use axum::body::Body;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A Studio that keeps every chat request and answers `answer`, streamed or not.
async fn studio(answer: &'static str) -> (String, Arc<Mutex<Vec<Value>>>) {
    let seen: Arc<Mutex<Vec<Value>>> = Default::default();
    let kept = seen.clone();
    let router = axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
        let kept = kept.clone();
        async move {
            let reply = |kind: &str, body: String| axum::response::Response::builder().header("content-type", kind).body(Body::from(body)).unwrap();
            if !req.uri().path().ends_with("/chat/completions") {
                return reply("application/json", json!({"data": []}).to_string());
            }
            let v: Value = serde_json::from_slice(&axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap()).unwrap_or_default();
            let stream = v["stream"].as_bool().unwrap_or(false);
            kept.lock().unwrap().push(v);
            if stream {
                reply("text/event-stream", format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": answer}}]})))
            } else {
                reply("application/json", json!({"choices": [{"message": {"content": answer}}]}).to_string())
            }
        }
    }));
    (common::mock_studio(router).await, seen)
}

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

const AT: &str = "'2026-01-01 00:00:00'";

#[tokio::test]
async fn a_workbench_answer_carries_its_ledger_and_says_what_it_cannot_support() {
    let (url, _) = studio("The Iron Guild rules the north gate [S1]. The Iron Guild also owns a ship. It was said [S9].").await;
    let t = common::start("sources_wb.db").await;
    common::point_ai_at(&t, &url);
    db(&t).execute_batch(&format!(
        "INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', {AT}, {AT});
         INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES
           (901, 1, 'organization', 'Iron Guild', 'Rulers of the north gate', 'The Iron Guild rules the north gate. [gmonly]It is broke.[/gmonly]', 1, {AT}, {AT});"
    )).unwrap();
    let call = |method: &'static str, path: String, body: Option<Value>| {
        let (app, gm) = (t.app.clone(), t.gm.clone());
        async move {
            let (status, _, text) = common::send(&app, method, &path, &gm, body, &[]).await;
            assert_eq!(status.as_u16(), 200, "{text}");
            serde_json::from_str::<Value>(&text).unwrap()
        }
    };
    let ask = json!({"text": "Who rules the north gate?", "think": "off", "tier": "off", "window": 0, "system_template": "EVIDENCE:\n{{EVIDENCE}}"});
    let started = call("POST", "/api/ai/projects/11/turns".into(), Some(ask)).await;
    let (tid, cid) = (started["turn_id"].as_i64().unwrap(), started["chat_id"].as_i64().unwrap());
    let mut turn = Value::Null;
    for _ in 0..300 {
        turn = call("GET", format!("/api/ai/projects/11/turns/{tid}"), None).await;
        if turn["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(turn["status"], "done", "{turn}");
    let cite = &turn["citations"][0];
    assert_eq!((cite["source"].as_str(), cite["world"].as_i64(), cite["visibility"].as_str(), cite["url"].as_str()), (Some("entity:901"), Some(1), Some("mixed"), Some("/entity/901")), "{cite}");
    for message in [&turn["message"], &call("GET", format!("/api/ai/projects/11/chats/{cid}"), None).await["messages"][1]] {
        assert_eq!(message["ledger"][0]["source"], "entity:901", "{message}");
        let check = &message["evidence_check"];
        assert_eq!(check["unknown"], json!(["S9"]), "{message}");
        assert_eq!(check["uncited_count"], 1, "{message}");
    }
}

#[tokio::test]
async fn the_chronicler_is_given_and_shows_only_what_the_asker_could_open() {
    let (url, seen) = studio("The probe tower stands [S1].").await;
    let t = common::start("sources_chron.db").await;
    common::point_ai_at(&t, &url);
    common::add_user(&t, 60, "owner@example.test", "player");
    common::add_user(&t, 61, "other@example.test", "player");
    common::add_user(&t, 62, "help@example.test", "assistant");
    db(&t).execute_batch(&format!(
        "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, tags, created_at, updated_at) VALUES
           (900, 1, 'character', 'Probe Warden', 'probe keeper [for=60]ZQFOROWNER[/for] [gmonly]ZQGM[/gmonly]', 'probe [gmonly]ZQGMBODY[/gmonly]', 1, 'probe', {AT}, {AT}),
           (901, 1, 'character', 'Probe ZQGRANTED', 'probe friend', 'probe', 0, 'probe', {AT}, {AT}),
           (902, 1, 'location', 'Probe ZQCLOSEDKIND', 'probe place', 'probe', 1, 'probe', {AT}, {AT}),
           (903, 1, 'character', 'Probe ZQHIDDEN', 'probe secret', 'probe', 0, 'probe', {AT}, {AT});
         INSERT INTO entity_player_access (entity_id, user_id) VALUES (901, 60);
         INSERT INTO facts (id, world_id, content, visible_to_players, created_at) VALUES
           (5, 1, 'probe fact [gmonly]ZQGMFACT[/gmonly]', 1, {AT}), (6, 1, 'probe ZQHIDFACT', 0, {AT});
         UPDATE worlds SET section_access_json = '{{\"chronicler\":{{\"player\":\"read\",\"assistant\":\"read\"}},\"kind_location\":{{\"player\":\"none\",\"assistant\":\"none\"}}}}',
           players_can_ask_ai = 1 WHERE id = 1;"
    )).unwrap();
    // (who, cookie, may see, may not see)
    let gm = t.gm.clone();
    let cases: [(&str, String, &[&str], &[&str]); 4] = [
        ("gm", gm, &["ZQGRANTED", "ZQCLOSEDKIND", "ZQHIDDEN", "ZQGM"], &[]),
        ("owner", common::login(&t, "owner@example.test", "pw-owner@example.test").await, &["ZQGRANTED"], &["ZQCLOSEDKIND", "ZQHIDDEN", "ZQGM", "ZQHIDFACT"]),
        ("unrelated", common::login(&t, "other@example.test", "pw-other@example.test").await, &[], &["ZQGRANTED", "ZQFOROWNER", "ZQCLOSEDKIND", "ZQHIDDEN", "ZQGM", "ZQHIDFACT"]),
        ("assistant", common::login(&t, "help@example.test", "pw-help@example.test").await, &[], &["ZQGRANTED", "ZQFOROWNER", "ZQCLOSEDKIND", "ZQHIDDEN", "ZQGM", "ZQHIDFACT"]),
    ];
    for (who, cookie, may, may_not) in cases {
        let before = seen.lock().unwrap().len();
        let (status, _, text) = common::send(&t.app, "POST", "/api/chronicler/ask", &cookie, Some(json!({"question": "probe"})), &[]).await;
        assert_eq!(status.as_u16(), 200, "{who}: {text}");
        let frame: Value = serde_json::from_str(text.split("\n\n").next().unwrap().trim_start_matches("data: ")).unwrap();
        let sources = frame["sources"].as_array().unwrap_or_else(|| panic!("{who}: {text}")).clone();
        assert!(sources.iter().any(|s| s["source"] == "entity:900" && s["url"] == "/entity/900"), "{who}: {sources:?}");
        assert!(sources.iter().any(|s| s["source"] == "fact:5"), "{who}: {sources:?}");
        let prompt = seen.lock().unwrap()[before].to_string();
        let shown = frame.to_string();
        for word in may {
            assert!(prompt.contains(word), "{who} should have {word} in the prompt: {prompt}");
        }
        for word in may_not {
            assert!(!prompt.contains(word) && !shown.contains(word), "{who} must not get {word}: {shown} {prompt}");
        }
        // only the GM is told who else may read a source
        assert_eq!(sources[0].get("visibility").is_some(), who == "gm", "{who}: {sources:?}");
        // a repeated question answers from the cache, with the same sources
        let (_, _, again) = common::send(&t.app, "POST", "/api/chronicler/ask", &cookie, Some(json!({"question": "probe"})), &[]).await;
        assert!(again.starts_with("data: ") && again.contains("entity:900"), "{who}: {again}");
    }
}

#[tokio::test]
async fn remembered_choices_fill_what_a_request_leaves_out_and_never_replace_what_it_says() {
    let (url, _) = studio("Done.").await;
    let t = common::start("sources_remembered.db").await;
    common::point_ai_at(&t, &url);
    db(&t).execute_batch(&format!("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', {AT}, {AT});")).unwrap();
    // nothing saved: the shipped defaults
    let (_, used, req) = turn(&t, json!({})).await;
    assert_eq!((used["think"].as_str(), used["creativity"].as_str(), used["deep"].as_bool()), (Some("off"), Some("gaps"), Some(false)), "{used}");
    assert_eq!(req["creativity"], "gaps");
    // saved choices apply where the request says nothing
    let (st, v) = call(&t, "POST", "/api/ai/projects/11/wb-settings", Some(json!({"run": {"think": "high", "deep": true}, "composer": {"creativity": "lore", "format": "plain", "length_words": 250}}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["settings"]["run"]["think"].as_str(), v["settings"]["run"]["deep"].as_bool()), (Some("high"), Some(true)));
    let (first, used, req) = turn(&t, json!({})).await;
    assert_eq!((used["think"].as_str(), used["creativity"].as_str(), used["format"].as_str(), used["words"].as_i64(), used["deep"].as_bool()), (Some("high"), Some("lore"), Some("plain"), Some(250), Some(true)), "{used}");
    assert_eq!((req["level"].as_str(), req["creativity"].as_str()), (Some("high"), Some("lore")), "the stored request holds them too");
    // what the request says wins
    let (_, used, _) = turn(&t, json!({"think": "off", "creativity": "wild", "deep": false, "length_words": 0})).await;
    assert_eq!((used["think"].as_str(), used["creativity"].as_str(), used["deep"].as_bool(), used["words"].as_i64()), (Some("off"), Some("wild"), Some(false), Some(0)), "{used}");
    // continuing an answer keeps that answer's options, not the ones saved since
    let (st, v) = call(&t, "POST", "/api/ai/projects/11/wb-settings", Some(json!({"run": {"think": "low"}, "composer": {"creativity": "inventive"}}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, used, _) = turn(&t, json!({"continue_of": first})).await;
    assert_eq!((used["think"].as_str(), used["creativity"].as_str()), (Some("high"), Some("lore")), "{used}");
    // a stale or damaged saved value is not applied, and a bad one is refused
    assert_eq!(call(&t, "POST", "/api/ai/projects/11/wb-settings", Some(json!({"run": {"think": "very high!"}}))).await.0, 422);
    assert_eq!(call(&t, "POST", "/api/ai/projects/11/wb-settings", Some(json!({"run": {"speed": true}}))).await.0, 422);
    db(&t).execute("UPDATE ai_projects SET wb_settings_json = '{\"run\": {\"think\": 7}, \"composer\": {\"creativity\": \"gone\", \"length_words\": 9999999}}' WHERE id = 11", []).unwrap();
    let (_, used, _) = turn(&t, json!({})).await;
    assert_eq!((used["think"].as_str(), used["creativity"].as_str(), used["words"].as_i64()), (Some("off"), Some("gaps"), Some(10_000)), "{used}");
}

async fn call(t: &common::TestApp, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(&t.app, method, path, &t.gm, body, &[]).await;
    (status.as_u16(), serde_json::from_str::<Value>(&text).unwrap_or(Value::String(text)))
}

/// One finished turn: its id, the "used" line of its question and the request it stored
async fn turn(t: &common::TestApp, extra: Value) -> (i64, Value, Value) {
    let mut body = json!({"text": "Write the entity text for a salt guild", "paste_ready": true, "window": 0, "system_template": "EVIDENCE:\n{{EVIDENCE}}"});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let (st, v) = call(t, "POST", "/api/ai/projects/11/turns", Some(body)).await;
    assert_eq!(st, 200, "{v}");
    let (tid, cid) = (v["turn_id"].as_i64().unwrap(), v["chat_id"].as_i64().unwrap());
    for _ in 0..300 {
        if call(t, "GET", &format!("/api/ai/projects/11/turns/{tid}"), None).await.1["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let chat = call(t, "GET", &format!("/api/ai/projects/11/chats/{cid}"), None).await.1;
    let used = chat["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "user").unwrap()["used"].clone();
    let stored: String = db(t).query_row("SELECT req_json FROM ai_chat_turns WHERE id=?1", [tid], |r| r.get(0)).unwrap();
    (tid, used, serde_json::from_str::<Value>(&stored).unwrap())
}
