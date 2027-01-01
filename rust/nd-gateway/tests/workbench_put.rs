//! (WB-43) Put generated text into existing entities (and create entities): the final text is composed on the server from the entity's CURRENT text, with a
//! diff preview first, no double write, a refusal when the target changed since the preview, bulk with one report, undo, and GM-only everywhere.
mod common;
use serde_json::{json, Value};

struct Rig { t: common::TestApp }

async fn rig(name: &str) -> Rig {
    let t = common::start(name).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (12, 1, 'Other', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    for (id, kind, name, summary, body, vis, tags) in [(501, "location", "Barracks", "A drill yard", "The Barracks house the guard.", 0, "guard, fort"), (502, "organization", "Iron Guild", "", "", 1, ""), (503, "location", "Казармы", "Старые казармы", "Каменные стены.", 1, ""), (504, "character", "Mara", "A smith", "Mara forges.", 1, "")] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6, ?7, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![id, kind, name, summary, body, tags, vis]).unwrap();
    }
    db.execute("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Place T', 'place-t', '[{\"id\":\"history\",\"label\":\"History\",\"type\":\"text\"},{\"id\":\"rooms\",\"label\":\"Rooms\",\"type\":\"list\"}]')", []).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='place-t'", [], |r| r.get(0)).unwrap();
    db.execute("UPDATE entities SET template_id=?1, custom_fields_json='{\"history\":\"Built long ago.\"}' WHERE id=501", [tpl]).unwrap();
    Rig { t }
}

impl Rig {
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (st, _, text) = common::send(&self.t.app, method, path, &self.t.gm, body, &[]).await;
        (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    fn db(&self) -> rusqlite::Connection { rusqlite::Connection::open(&self.t.cfg.db_path).unwrap() }
    fn body(&self, id: i64) -> String { self.db().query_row("SELECT COALESCE(body,'') FROM entities WHERE id=?1", [id], |r| r.get(0)).unwrap() }
    fn col(&self, id: i64, c: &str) -> String { self.db().query_row(&format!("SELECT COALESCE({c},'') FROM entities WHERE id=?1"), [id], |r| r.get(0)).unwrap() }
    fn vis(&self, id: i64) -> i64 { self.db().query_row("SELECT visible_to_players FROM entities WHERE id=?1", [id], |r| r.get(0)).unwrap() }
    fn revs(&self, id: i64) -> Vec<(String, String)> {
        let db = self.db();
        let mut st = db.prepare("SELECT source, COALESCE(body,'') FROM entity_revisions WHERE entity_id=?1 ORDER BY rev").unwrap();
        st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|x| x.unwrap()).collect()
    }
    async fn put(&self, v: Value) -> (u16, Value) { self.call("POST", "/api/ai/projects/11/put/apply", Some(v)).await }
}

#[tokio::test]
async fn every_mode_is_composed_from_the_current_text_and_previewed_first() {
    let r = rig("put_modes").await;
    let cur = "The Barracks house the guard.";
    for (mode, want) in [
        ("replace", "Cellars below.".to_string()),
        ("after", format!("{cur}\n\nCellars below.")),
        ("before", format!("Cellars below.\n\n{cur}")),
        ("section", format!("{cur}\n\n## Cellars\nCellars below.")),
        ("fill", cur.to_string()),
    ] {
        let (st, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(json!({"entity_id": 501, "target": "description", "mode": mode, "text": "Cellars below.", "heading": "Cellars"}))).await;
        assert_eq!(st, 200, "{mode}: {p}");
        assert_eq!(p["after"], want, "{mode}");
        assert_eq!(p["before"], cur);
        assert_eq!(p["changed"], mode != "fill", "{mode}");
        assert!(p["base_hash"].as_str().unwrap().len() > 3);
        assert_eq!(r.body(501), cur, "a preview writes nothing");
    }
    // each mode, written
    let mut at = 0;
    for (mode, want) in [("after", format!("{cur}\n\nAlso drills.")), ("replace", "Only this.".to_string())] {
        at += 1;
        let (st, v) = r.put(json!({"entity_id": 501, "target": "description", "mode": mode, "text": if mode == "after" { "Also drills." } else { "Only this." }, "op_id": format!("m{at}")})).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["applied"], true);
        assert_eq!(r.body(501), want);
    }
    // a section on top of the new text, fill refuses a field that has text
    r.put(json!({"entity_id": 501, "target": "description", "mode": "section", "text": "Gate duty.", "heading": "Duties", "op_id": "m3"})).await;
    assert_eq!(r.body(501), "Only this.\n\n## Duties\nGate duty.");
    let (_, v) = r.put(json!({"entity_id": 501, "target": "description", "mode": "fill", "text": "x", "op_id": "m4"})).await;
    assert_eq!((v["applied"].clone(), v["noop"].clone()), (json!(false), json!(true)));
    // fill into an empty field writes
    let (_, v) = r.put(json!({"entity_id": 502, "target": "description", "mode": "fill", "text": "A trade guild.", "op_id": "m5"})).await;
    assert_eq!(v["applied"], true);
    assert_eq!(r.body(502), "A trade guild.");
    // history: every write is a revision with the old text, by the Workbench; visibility never changes
    let revs = r.revs(501);
    assert_eq!(revs.len(), 3);
    assert!(revs.iter().all(|x| x.0 == "Workbench change"), "{revs:?}");
    assert_eq!(revs[0].1, cur);
    assert_eq!((r.vis(501), r.vis(502)), (0, 1), "visible_to_players untouched");
    // the writes are in Drafts & Changes with a title
    let (_, list) = r.call("GET", "/api/ai/projects/11/changes", None).await;
    assert!(list["changes"].as_array().unwrap().iter().any(|c| c["title"].as_str().unwrap_or("").starts_with("Put into Barracks · Description (after)") && c["status"] == "applied"), "{list}");
}

#[tokio::test]
async fn summary_tags_template_fields_and_gm_notes_are_targets() {
    let r = rig("put_targets").await;
    let (_, v) = r.put(json!({"entity_id": 501, "target": "summary", "mode": "after", "text": "Built on a hill.", "op_id": "t1"})).await;
    assert_eq!(v["applied"], true, "{v}");
    assert_eq!(r.col(501, "summary"), "A drill yard Built on a hill.");
    let (st, v) = r.put(json!({"entity_id": 501, "target": "summary", "mode": "section", "text": "x", "op_id": "t1b"})).await;
    assert_eq!(st, 400, "{v}");
    // tags are united, replaced, or filled
    r.put(json!({"entity_id": 501, "target": "tags", "mode": "after", "text": "Siege, stone", "op_id": "t2"})).await;
    assert_eq!(r.col(501, "tags"), "guard, fort, Siege, stone");
    r.put(json!({"entity_id": 501, "target": "tags", "mode": "replace", "text": "a, b", "op_id": "t3"})).await;
    assert_eq!(r.col(501, "tags"), "a, b");
    // a template field: text fields only
    let (_, p) = r.call("GET", "/api/ai/projects/11/put/fields/501", None).await;
    assert_eq!(p["fields"].as_array().unwrap().len(), 1, "the list field is not offered: {p}");
    assert_eq!(p["fields"][0]["id"], "history");
    let (st, v) = r.put(json!({"entity_id": 501, "target": "field:history", "mode": "after", "text": "Rebuilt twice.", "op_id": "t4"})).await;
    assert_eq!(st, 200, "{v}");
    let cf: Value = serde_json::from_str(&r.col(501, "custom_fields_json")).unwrap();
    assert_eq!(cf["history"], "Built long ago.\n\nRebuilt twice.");
    let (st, v) = r.put(json!({"entity_id": 501, "target": "field:rooms", "mode": "replace", "text": "x", "op_id": "t5"})).await;
    assert_eq!(st, 400, "{v}");
    let (st, _) = r.put(json!({"entity_id": 501, "target": "field:nope", "mode": "replace", "text": "x", "op_id": "t6"})).await;
    assert_eq!(st, 400);
    let (st, _) = r.put(json!({"entity_id": 504, "target": "field:history", "mode": "replace", "text": "x", "op_id": "t7"})).await;
    assert_eq!(st, 400, "an entity without that template field");
    // a GM note is added, GM-only, and undo removes it
    let (st, v) = r.put(json!({"entity_id": 504, "target": "gm_note", "mode": "after", "text": "Mara secretly forges for the guild.", "op_id": "t8"})).await;
    assert_eq!(st, 200, "{v}");
    let (content, vis): (String, i64) = r.db().query_row("SELECT content, visible_to_players FROM entity_notes WHERE entity_id=504", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((content.as_str(), vis), ("Mara secretly forges for the guild.", 0));
    let cid = v["change_id"].as_i64().unwrap();
    let (st, u) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM entity_notes WHERE entity_id=504", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 0);
    // bad input is refused with words
    for (body, word) in [(json!({"entity_id": 999, "target": "summary", "text": "x"}), "No such entity"), (json!({"entity_id": 501, "target": "mood", "text": "x"}), "target must be"), (json!({"entity_id": 501, "target": "summary", "mode": "zap", "text": "x"}), "Unknown mode"), (json!({"entity_id": 501, "target": "summary", "text": " "}), "no text")] {
        let (st, v) = r.call("POST", "/api/ai/projects/11/put/preview", Some(body)).await;
        assert!(st == 400 || st == 404, "{v}");
        assert!(v["detail"].as_str().unwrap().contains(word), "{v}");
    }
    let (st, _) = r.call("POST", "/api/ai/projects/99/put/preview", Some(json!({"entity_id": 501, "target": "summary", "text": "x"}))).await;
    assert_eq!(st, 404, "no such project");
}

#[tokio::test]
async fn a_double_click_writes_once_and_a_target_that_changed_since_the_preview_is_refused() {
    let r = rig("put_safe").await;
    let (_, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(json!({"entity_id": 501, "target": "description", "mode": "after", "text": "Twice?"}))).await;
    let hash = p["base_hash"].clone();
    let req = json!({"entity_id": 501, "target": "description", "mode": "after", "text": "Twice?", "op_id": "click-1", "base_hash": hash});
    let (a, b) = tokio::join!(r.put(req.clone()), r.put(req.clone()));
    assert!(a.0 == 200 && b.0 == 200, "{a:?} {b:?}");
    assert_eq!(r.body(501), "The Barracks house the guard.\n\nTwice?", "applied once");
    assert!(a.1["replayed"] == true || b.1["replayed"] == true, "{a:?} {b:?}");
    let (_, v) = r.put(req.clone()).await;
    assert_eq!(v["replayed"], true);
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM ai_project_changes WHERE operation_id='put-click-1'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    assert_eq!(r.revs(501).len(), 1);
    // preview, then somebody edits the entity: nothing is written, the answer carries a fresh preview
    let (_, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(json!({"entity_id": 502, "target": "summary", "mode": "replace", "text": "New summary."}))).await;
    r.db().execute("UPDATE entities SET summary='Edited by hand.' WHERE id=502", []).unwrap();
    let (st, v) = r.put(json!({"entity_id": 502, "target": "summary", "mode": "replace", "text": "New summary.", "op_id": "click-2", "base_hash": p["base_hash"]})).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["changed"], true);
    assert_eq!(v["preview"]["before"], "Edited by hand.");
    assert_eq!(r.col(502, "summary"), "Edited by hand.");
    // with the fresh hash it goes through
    let (st, v2) = r.put(json!({"entity_id": 502, "target": "summary", "mode": "replace", "text": "New summary.", "op_id": "click-2", "base_hash": v["preview"]["base_hash"]})).await;
    assert_eq!((st, r.col(502, "summary").as_str()), (200, "New summary."), "{v2}");
}

#[tokio::test]
async fn undo_restores_the_old_text_and_is_refused_after_an_edit() {
    let r = rig("put_undo").await;
    let (_, v) = r.put(json!({"entity_id": 501, "target": "description", "mode": "replace", "text": "Brand new.", "op_id": "u1"})).await;
    let cid = v["change_id"].as_i64().unwrap();
    let (st, u) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
    assert_eq!(r.body(501), "The Barracks house the guard.");
    // written again, edited by hand, then the undo is refused (and forced if the GM insists)
    let (_, v) = r.put(json!({"entity_id": 501, "target": "description", "mode": "replace", "text": "Second.", "op_id": "u2"})).await;
    let cid2 = v["change_id"].as_i64().unwrap();
    r.db().execute("UPDATE entities SET body='Second, then edited.' WHERE id=501", []).unwrap();
    let (st, u) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid2}/undo"), Some(json!({}))).await;
    assert_eq!(st, 409, "{u}");
    assert_eq!(r.body(501), "Second, then edited.");
    let (st, _) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid2}/undo"), Some(json!({"force": true}))).await;
    assert_eq!(st, 200);
    assert_eq!(r.body(501), "The Barracks house the guard.");
}

#[tokio::test]
async fn bulk_applies_each_item_on_its_own_with_one_report_and_is_repeat_safe() {
    let r = rig("put_bulk").await;
    let items = json!([
        {"entity_id": 501, "target": "summary", "mode": "replace", "text": "Bulk summary one."},
        {"entity_id": 999, "target": "summary", "mode": "replace", "text": "Nobody home."},
        {"entity_id": 502, "target": "description", "mode": "fill", "text": "Trade guild text."},
        {"entity_id": 504, "target": "description", "mode": "fill", "text": "ignored: Mara already has text"},
        {"create": {"name": "Watch Tower", "kind": "location"}, "target": "description", "text": "A tall tower."},
        {"entity_id": 501, "target": "tags", "mode": "after", "text": "bulk"}
    ]);
    let (st, v) = r.call("POST", "/api/ai/projects/11/put/bulk", Some(json!({"items": items, "group": "g-test"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((v["applied"].clone(), v["noop"].clone(), v["failed"].clone()), (json!(4), json!(1), json!(1)), "{v}");
    let res = v["results"].as_array().unwrap();
    assert_eq!(res[1]["ok"], false);
    assert_eq!(res[1]["status"], 404);
    assert_eq!(res[3]["noop"], true);
    assert_eq!(res[4]["created"], true);
    assert_eq!(r.col(501, "summary"), "Bulk summary one.");
    assert_eq!(r.body(502), "Trade guild text.");
    assert_eq!(r.col(501, "tags"), "guard, fort, bulk");
    // the created entity is GM-only
    let (id, vis): (i64, i64) = r.db().query_row("SELECT id, visible_to_players FROM entities WHERE name='Watch Tower'", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(vis, 0);
    assert_eq!(res[4]["entity_id"], id);
    // repeating the same bulk writes nothing twice
    let (_, again) = r.call("POST", "/api/ai/projects/11/put/bulk", Some(json!({"items": items, "group": "g-test"}))).await;
    assert!(again["results"].as_array().unwrap().iter().all(|x| x["ok"] == false || x["replayed"] == true || x["noop"] == true), "{again}");
    let towers: i64 = r.db().query_row("SELECT COUNT(*) FROM entities WHERE name='Watch Tower'", [], |x| x.get(0)).unwrap();
    assert_eq!(towers, 1);
    // Undo all: each applied change, one by one; a refused one is reported and the rest still go back
    let ids: Vec<i64> = v["change_ids"].as_array().unwrap().iter().filter_map(Value::as_i64).collect();
    assert_eq!(ids.len(), 4);
    r.db().execute("UPDATE entities SET body='Edited after.' WHERE id=502", []).unwrap();
    let mut codes = vec![];
    for cid in ids.iter().rev() { codes.push(r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await.0); }
    assert_eq!(codes.iter().filter(|c| **c == 409).count(), 1, "{codes:?}");
    assert_eq!(r.col(501, "summary"), "A drill yard");
    assert_eq!(r.col(501, "tags"), "guard, fort");
    assert_eq!(r.body(502), "Edited after.", "the refused one is kept");
    // limits
    let many: Vec<Value> = (0..30).map(|i| json!({"entity_id": 501, "target": "summary", "text": format!("s{i}")})).collect();
    assert_eq!(r.call("POST", "/api/ai/projects/11/put/bulk", Some(json!({"items": many}))).await.0, 400);
    assert_eq!(r.call("POST", "/api/ai/projects/11/put/bulk", Some(json!({"items": []}))).await.0, 400);
}

#[tokio::test]
async fn creating_an_entity_is_previewed_gm_only_and_undoable() {
    let r = rig("put_create").await;
    let (st, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(json!({"create": {"name": "Iron Guild", "kind": "organization"}, "target": "description", "text": "Another guild."}))).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["create"], true);
    assert!(!p["dupes"].as_array().unwrap().is_empty(), "a likely duplicate is shown: {p}");
    let (st, v) = r.put(json!({"create": {"name": "Gate House", "kind": "place"}, "target": "description", "text": "Guards the gate.", "op_id": "c1"})).await;
    assert_eq!(st, 200, "{v}");
    let id = v["entity_id"].as_i64().unwrap();
    assert_eq!((r.col(id, "kind").as_str(), r.vis(id), r.body(id).as_str()), ("location", 0, "Guards the gate."), "a place is a location, GM-only");
    let (st, _) = r.put(json!({"create": {"name": "", "kind": "place"}, "target": "description", "text": "x", "op_id": "c2"})).await;
    assert_eq!(st, 400);
    let (st, _) = r.put(json!({"create": {"name": "Odd", "kind": "zzzz"}, "target": "description", "text": "x", "op_id": "c3"})).await;
    assert_eq!(st, 400);
    let (st, u) = r.call("POST", &format!("/api/ai/projects/11/changes/{}/undo", v["change_id"]), Some(json!({}))).await;
    assert_eq!(st, 200, "{u}");
}

#[tokio::test]
async fn the_picker_puts_the_chat_entity_recent_and_named_ones_first_and_reads_cyrillic_and_latin() {
    let r = rig("put_pick").await;
    // a chat whose answers cite Mara
    let msgs = json!([{"role": "user", "content": "q"}, {"role": "assistant", "content": "a", "citations": [{"id": "S1", "kind": "entity", "ref": "504", "title": "Mara"}]}]);
    r.db().execute("INSERT INTO ai_project_chats (id, world_id, project_id, title, messages_json, created_at, updated_at) VALUES (77, 1, 11, 'c', ?1, 1, 1)", [msgs.to_string()]).unwrap();
    let (_, v) = r.call("GET", "/api/ai/projects/11/put/entities?chat_id=77", None).await;
    assert_eq!(v["entities"][0]["name"], "Mara");
    assert_eq!(v["entities"][0]["about"], true);
    assert_eq!(v["about"], 504);
    // a recent put goes next
    r.put(json!({"entity_id": 502, "target": "summary", "mode": "replace", "text": "Guild.", "op_id": "p1"})).await;
    let (_, v) = r.call("GET", "/api/ai/projects/11/put/entities?chat_id=77", None).await;
    assert_eq!((v["entities"][0]["name"].as_str().unwrap(), v["entities"][1]["name"].as_str().unwrap()), ("Mara", "Iron Guild"));
    assert_eq!(v["entities"][1]["recent"], true);
    // named in the text
    let (_, v) = r.call("GET", "/api/ai/projects/11/put/entities?hint=The%20Barracks%20are%20old", None).await;
    assert_eq!((v["entities"][0]["name"].as_str().unwrap(), v["entities"][1]["name"].as_str().unwrap()), ("Iron Guild", "Barracks"), "the recent one first, then the one the text names");
    assert_eq!(v["entities"][1]["named"], true);
    // search: case, Cyrillic, Latin
    for (q, want) in [("barr", "Barracks"), ("BARRACKS", "Barracks"), ("казар", "Казармы"), ("Kazarmy", "Казармы"), ("барракс", "Barracks"), ("Каменн", "")] {
        let (_, v) = r.call("GET", &format!("/api/ai/projects/11/put/entities?q={}", q.replace(' ', "%20")), None).await;
        let names: Vec<&str> = v["entities"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        if want.is_empty() { assert!(names.is_empty(), "{q}: {names:?}"); } else { assert_eq!(names.first().copied(), Some(want), "{q}: {names:?}"); }
    }
    let (_, v) = r.call("GET", "/api/ai/projects/11/put/entities?q=mara", None).await;
    assert_eq!(v["entities"][0]["kind"], "character");
    assert!(!v["entities"][0]["summary"].as_str().unwrap().is_empty());
    // other names are searched too, in either spelling, and named in the answer
    r.db().execute("UPDATE entities SET aliases='The Ferryman; Паромщик' WHERE id=504", []).unwrap();
    for q in ["ferryman", "Paromshik", "паромщ"] {
        let (_, v) = r.call("GET", &format!("/api/ai/projects/11/put/entities?q={q}"), None).await;
        assert_eq!(v["entities"][0]["name"], "Mara", "{q}: {v}");
        assert!(v["entities"][0]["alias"].as_str().is_some_and(|a| !a.is_empty()), "{q}: {v}");
    }
    let (_, v) = r.call("GET", "/api/ai/projects/11/put/entities?q=The%20Ferryman", None).await;
    assert_eq!(v["entities"][0]["exact"], true, "an other name in full is that entry");
}

#[tokio::test]
async fn every_put_route_is_for_the_gm_only() {
    let r = rig("put_gm").await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let cookie = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    let one = json!({"entity_id": 501, "target": "summary", "mode": "replace", "text": "Player wrote this.", "op_id": "x"});
    for (m, path, body) in [
        ("POST", "/api/ai/projects/11/put/preview", Some(one.clone())),
        ("POST", "/api/ai/projects/11/put/apply", Some(one.clone())),
        ("POST", "/api/ai/projects/11/put/bulk", Some(json!({"items": [one.clone()]}))),
        ("GET", "/api/ai/projects/11/put/entities?q=bar", None),
        ("GET", "/api/ai/projects/11/put/fields/501", None),
    ] {
        let (st, _, text) = common::send(&r.t.app, m, path, &cookie, body.clone(), &[]).await;
        assert_eq!(st.as_u16(), 403, "{m} {path}");
        assert!(!text.contains("Barracks"), "a player never sees an entity name from this route: {text}");
        let (st, _, _) = common::send(&r.t.app, m, path, "", body, &[]).await;
        assert_eq!(st.as_u16(), 401, "{m} {path} signed out");
    }
    assert_eq!(r.col(501, "summary"), "A drill yard", "nothing was written");
}

#[tokio::test]
async fn a_search_finds_any_entity_and_a_combined_create_makes_one_without_a_note() {
    let r = rig("put_search_create").await;
    let db = r.db();
    for i in 0..30 {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players) VALUES (?1, 1, 'location', ?2, '', '', 1)", rusqlite::params![600 + i, format!("Village {i:02}")]).unwrap();
    }
    let (_, all) = r.call("GET", "/api/ai/projects/11/put/entities?q=", None).await;
    assert_eq!(all["entities"].as_array().unwrap().len(), 12, "a short list before anything is typed");
    let (_, found) = r.call("GET", "/api/ai/projects/11/put/entities?q=village", None).await;
    assert_eq!(found["entities"].as_array().unwrap().len(), 30, "a search shows them all");

    let items = json!([{"create": {"name": "Skardheim", "kind": "location", "summary": "The court town.", "body": "Snow-built.", "tags": ""}, "target": "gm_note", "text": "", "op_id": "c-0"}]);
    let (st, v) = r.call("POST", "/api/ai/projects/11/put/bulk", Some(json!({"items": items, "group": "c"}))).await;
    assert_eq!(st, 200, "{v}");
    let (n, id): (i64, i64) = db.query_row("SELECT COUNT(*), MAX(id) FROM entities WHERE name='Skardheim'", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!(n, 1, "{v}");
    assert_eq!((r.col(id, "summary"), r.body(id)), ("The court town.".to_string(), "Snow-built.".to_string()));
    let notes: i64 = db.query_row("SELECT COUNT(*) FROM entity_notes WHERE entity_id=?1", [id], |x| x.get(0)).unwrap();
    assert_eq!(notes, 0, "no note about where it came from");
}

#[tokio::test]
async fn an_existing_entity_can_be_renamed_get_other_names_and_have_a_note_replaced_and_undone() {
    let r = rig("put_names_notes").await;
    let undo = |cid: i64| format!("/api/ai/projects/11/changes/{cid}/undo");
    let cid = |v: &Value| v["change_id"].as_i64().unwrap();

    let (st, named) = r.put(json!({"entity_id": 501, "target": "name", "mode": "replace", "text": "The Keep", "op_id": "n1"})).await;
    assert_eq!(st, 200, "{named}");
    assert_eq!(r.col(501, "name"), "The Keep");
    assert_eq!(r.body(501), "The Barracks house the guard.", "the name is not written into the text");
    assert_eq!(r.put(json!({"entity_id": 501, "target": "name", "mode": "after", "text": "X", "op_id": "n2"})).await.0, 400);
    assert_eq!(r.call("POST", &undo(cid(&named)), Some(json!({}))).await.0, 200);
    assert_eq!(r.col(501, "name"), "Barracks");

    let (st, other) = r.put(json!({"entity_id": 501, "target": "aliases", "text": "Guardhouse, The Yard", "op_id": "a1"})).await;
    assert_eq!(st, 200, "{other}");
    assert_eq!(r.col(501, "aliases"), "Guardhouse, The Yard");
    r.put(json!({"entity_id": 501, "target": "aliases", "text": "Keep", "op_id": "a2"})).await;
    assert_eq!(r.col(501, "aliases"), "Guardhouse, The Yard, Keep", "added unless replace is asked for");

    let note = |r: &Rig| -> Vec<String> {
        let db = r.db();
        let mut st = db.prepare("SELECT content FROM entity_notes WHERE entity_id=501 ORDER BY id").unwrap();
        st.query_map([], |x| x.get(0)).unwrap().map(|x| x.unwrap()).collect()
    };
    r.put(json!({"entity_id": 501, "target": "gm_note", "text": "first", "op_id": "g1"})).await;
    r.put(json!({"entity_id": 501, "target": "gm_note", "text": "second", "op_id": "g2"})).await;
    assert_eq!(note(&r), ["first", "second"]);
    let (st, replaced) = r.put(json!({"entity_id": 501, "target": "gm_note", "mode": "replace", "text": "third", "op_id": "g3"})).await;
    assert_eq!(st, 200, "{replaced}");
    assert_eq!(note(&r), ["first", "third"]);
    assert_eq!(r.call("POST", &undo(cid(&replaced)), Some(json!({}))).await.0, 200);
    assert_eq!(note(&r), ["first", "second"]);
}

#[tokio::test]
async fn replace_keeps_hidden_blocks_unless_the_gm_ticks_to_remove_them() {
    let r = rig("put_hidden").await;
    let old = "Open. [gmonly]Secret cellar.[/gmonly] [for=3]Key under the mat.[/for]";
    r.db().execute("UPDATE entities SET body=?1, custom_fields_json=?2 WHERE id=501", [old, "{\"history\":\"Old. [gmonly]Burned once.[/gmonly]\"}"]).unwrap();
    let ask = json!({"entity_id": 501, "target": "description", "mode": "replace", "text": "All new."});
    let (_, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(ask.clone())).await;
    assert_eq!(p["hidden"], 2, "{p}");
    assert!(p["after"].as_str().unwrap().contains("Secret cellar.") && p["after"].as_str().unwrap().contains("Key under the mat."), "{p}");
    let mut drop = ask.clone();
    drop["drop_hidden"] = json!(true);
    let (_, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(drop.clone())).await;
    assert_eq!((p["after"].as_str(), p["hidden"].as_i64()), (Some("All new."), Some(2)), "{p}");
    let mut w = ask.clone();
    w["op_id"] = json!("h1");
    assert_eq!(r.put(w).await.0, 200);
    assert!(r.body(501).starts_with("All new.") && r.body(501).contains("Secret cellar."), "{}", r.body(501));
    drop["op_id"] = json!("h2");
    assert_eq!(r.put(drop).await.0, 200);
    assert_eq!(r.body(501), "All new.");
    let (st, v) = r.put(json!({"entity_id": 501, "target": "field:history", "mode": "replace", "text": "New history.", "op_id": "h3"})).await;
    assert_eq!(st, 200, "{v}");
    assert!(r.col(501, "custom_fields_json").contains("Burned once."), "{}", r.col(501, "custom_fields_json"));
}

#[tokio::test]
async fn creating_from_text_puts_every_block_in_its_own_place() {
    let r = rig("put_places").await;
    r.db().execute("UPDATE entity_templates SET kind='location', world_id=1 WHERE slug='place-t'", []).unwrap();
    let create = json!({"name": "Gull Tower", "kind": "location", "summary": "A tower.", "body": "Tall.", "tags": "sea, watch", "aliases": "The Gull", "folder": "Coast",
        "gm_note": "A smuggler lives here.", "fields": {"history": "Built twice.", "smell": "salt and tar"}});
    let (st, p) = r.call("POST", "/api/ai/projects/11/put/preview", Some(json!({"create": create, "target": "description", "text": ""}))).await;
    assert_eq!(st, 200, "{p}");
    assert_eq!(p["entity"]["gm_note"], "A smuggler lives here.", "{p}");
    let (st, v) = r.put(json!({"create": create, "target": "description", "text": "", "op_id": "g1"})).await;
    assert_eq!(st, 200, "{v}");
    let id = v["entity_id"].as_i64().unwrap();
    assert_eq!((r.col(id, "aliases"), r.col(id, "folder"), r.col(id, "tags")), ("The Gull".to_string(), "Coast".to_string(), "sea, watch".to_string()));
    assert!(r.col(id, "custom_fields_json").contains("Built twice."));
    assert!(r.body(id).contains("**smell:**") && r.body(id).contains("salt and tar") && !r.body(id).contains("smuggler"), "{}", r.body(id));
    let note: String = r.db().query_row("SELECT content FROM entity_notes WHERE entity_id=?1", [id], |x| x.get(0)).unwrap();
    assert_eq!(note, "A smuggler lives here.");
    let (_, k) = r.call("GET", "/api/ai/projects/11/put/entities?hint=A%20merchant%20guild%20of%20the%20coast", None).await;
    assert_eq!(k["kind_hint"], "organization", "{k}");
}
