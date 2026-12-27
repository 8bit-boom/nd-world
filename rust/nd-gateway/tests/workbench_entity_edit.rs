//! Editing an entity that already exists, in the Entities tab (docs/ENTITIES_TAB_PLAN.md, pass 5): nothing is written unasked, nothing is lost silently, never a second
//! entity, GM-only text stays GM-only, and Undo puts everything back. Studio is a scripted mock.
mod common;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const P: &str = "/api/ai/projects/11/entity-drafts";

/// An answer of the scripted model: a text, or `{content, finish, reasoning, status, delay_ms}`
#[derive(Clone)]
struct Studio {
    seen: Arc<Mutex<Vec<Value>>>,
    answers: Arc<Mutex<VecDeque<Value>>>,
    /// answer 400 to a request that carries a schema, as a server without a grammar engine does
    no_schema: Arc<AtomicBool>,
}

fn studio() -> (Studio, axum::Router) {
    let s = Studio { seen: Default::default(), answers: Default::default(), no_schema: Default::default() };
    let router = {
        let s = s.clone();
        axum::Router::new().fallback(axum::routing::any(move |req: axum::extract::Request| {
            let s = s.clone();
            async move {
                let reply = |status: u16, v: Value| axum::response::Response::builder().status(status).header("content-type", "application/json").body(axum::body::Body::from(v.to_string())).unwrap();
                if !req.uri().path().ends_with("/chat/completions") {
                    return reply(404, json!({"data": []}));
                }
                let body = axum::body::to_bytes(req.into_body(), 8 << 20).await.unwrap();
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                s.seen.lock().unwrap().push(v.clone());
                if s.no_schema.load(Ordering::SeqCst) && v.get("response_format").is_some() {
                    return reply(400, json!({"error": {"message": "response_format is not supported by this backend"}}));
                }
                let a = s.answers.lock().unwrap().pop_front().unwrap_or_else(|| json!("{}"));
                let a = if a.is_string() { json!({"content": a}) } else { a };
                if let Some(ms) = a["delay_ms"].as_u64() {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                }
                if let Some(status) = a["status"].as_u64() {
                    return reply(status as u16, json!({"error": {"message": "the model crashed"}}));
                }
                reply(200, json!({"choices": [{"message": {"content": a["content"].as_str().unwrap_or(""), "reasoning_content": a["reasoning"].as_str().unwrap_or("")}, "finish_reason": a["finish"].as_str().unwrap_or("stop")}]}))
            }
        }))
    };
    (s, router)
}

struct Rig {
    t: common::TestApp,
    s: Studio,
}

const BODY: &str = "## Looks\nA wax-stained coat and a [map](/entity/901).\n\nShe runs honey past the customs house for the Iron Guild every night of the winter.\n\n[gmonly]\nShe informs for the city watch in secret.\n[/gmonly]";

fn seed(t: &common::TestApp) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let entity = |id: i64, world: i64, kind: &str, name: &str, body: &str, visible: i64| {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, aliases, tags, folder, visible_to_players, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, '', ?5, '', '', '', ?6, '2026-12-01 10:00:00', '2026-12-01 10:00:00')", rusqlite::params![id, world, kind, name, body, visible]).unwrap();
    };
    entity(901, 1, "organization", "Iron Guild", "The Iron Guild rules the north gate.", 1);
    entity(902, 1, "character", "Mara Voss", BODY, 1);
    entity(903, 1, "character", "The Grey Hand", "A spymaster.", 0);
    entity(904, 1, "location", "Old Pier", "Rotting boards.", 1);
    db.execute("INSERT INTO worlds (id, name, slug) VALUES (2, 'Other', 'other')", []).unwrap();
    entity(950, 2, "character", "Elsewhere", "Another world.", 1);
    db.execute("UPDATE entities SET summary='A smuggler.', tags='smuggler, honey', aliases='Honey Mara' WHERE id=902", []).unwrap();
    db.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 902, 901, 'works for')", []).unwrap();
}

async fn rig(name: &str, answers: Vec<Value>) -> Rig {
    let (s, router) = studio();
    s.answers.lock().unwrap().extend(answers);
    let url = common::mock_studio(router).await;
    let t = common::start(name).await;
    common::point_ai_at(&t, &url);
    seed(&t);
    Rig { t, s }
}

impl Rig {
    async fn as_(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (st, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.as_(&self.t.gm, method, path, body).await
    }
    fn db(&self) -> rusqlite::Connection {
        let db = rusqlite::Connection::open(&self.t.cfg.db_path).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db
    }
    fn push(&self, a: Value) {
        self.s.answers.lock().unwrap().push_back(a);
    }
    fn requests(&self) -> Vec<Value> {
        self.s.seen.lock().unwrap().clone()
    }
    fn sent(&self, i: usize) -> String {
        self.requests()[i]["messages"].as_array().unwrap().iter().filter_map(|m| m["content"].as_str()).collect::<Vec<_>>().join("\n")
    }
    async fn new_draft(&self, idea: &str) -> i64 {
        let (st, v) = self.call("POST", P, Some(json!({"idea": idea}))).await;
        assert_eq!(st, 200, "{v}");
        v["draft"]["id"].as_i64().unwrap()
    }
    async fn draft(&self, did: i64) -> Value {
        let (st, v) = self.call("GET", &format!("{P}/{did}"), None).await;
        assert_eq!(st, 200, "{v}");
        v["draft"].clone()
    }
    async fn set(&self, did: i64, values: Value) {
        let d = self.draft(did).await;
        let set: serde_json::Map<String, Value> = values.as_object().unwrap().iter().map(|(k, v)| (k.clone(), json!({"v": v, "rev": d["fields"][k]["rev"].as_i64().unwrap_or(0)}))).collect();
        let (st, v) = self.call("POST", &format!("{P}/{did}"), Some(json!({"set": set}))).await;
        assert_eq!((st, v["errors"].clone(), v["conflicts"].clone()), (200, json!({}), json!({})), "{v}");
    }
    async fn run(&self, did: i64, body: Value) -> (u16, Value) {
        self.call("POST", &format!("{P}/{did}/run"), Some(body)).await
    }
    async fn wait(&self, did: i64) -> Value {
        for _ in 0..600 {
            let d = self.draft(did).await;
            if d["run"]["state"] != "running" {
                return d;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the step did not end: {}", self.draft(did).await);
    }
    /// Start a step and wait for its end
    async fn step(&self, did: i64, body: Value) -> Value {
        let (st, v) = self.run(did, body).await;
        assert_eq!(st, 202, "{v}");
        self.wait(did).await
    }
}

impl Rig {
    async fn edit(&self, entity: i64) -> Value {
        let (st, v) = self.call("POST", &format!("{P}/edit"), Some(json!({"entity_id": entity}))).await;
        assert_eq!(st, 200, "{v}");
        v["draft"].clone()
    }
    async fn review(&self, did: i64, modes: Value) -> Value {
        let (st, v) = self.call("POST", &format!("{P}/{did}/review"), Some(json!({"modes": modes}))).await;
        assert_eq!(st, 200, "{v}");
        v
    }
    /// Save the named fields as the review of `modes` shows them
    async fn save(&self, did: i64, picks: &[&str], modes: Value, reveal: Value) -> (u16, Value) {
        let r = self.review(did, modes).await;
        let mut fields = serde_json::Map::new();
        for k in picks {
            let i = item(&r, k);
            fields.insert((*k).to_string(), json!({"mode": i["mode"], "hash": i["hash"]}));
        }
        self.call("POST", &format!("{P}/{did}/apply"), Some(json!({"fields": fields, "reveal": reveal, "op": format!("op-{}", picks.join("-"))}))).await
    }
    fn col(&self, id: i64, column: &str) -> String {
        self.db().query_row(&format!("SELECT CAST(COALESCE({column},'') AS TEXT) FROM entities WHERE id=?1"), [id], |r| r.get(0)).unwrap()
    }
    fn count(&self, table: &str) -> i64 {
        self.db().query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }
}

fn item<'a>(review: &'a Value, key: &str) -> &'a Value {
    review["items"].as_array().unwrap().iter().find(|i| i["key"] == key).unwrap_or_else(|| panic!("no {key} in {review}"))
}

fn codes(item: &Value) -> Vec<String> {
    item["warnings"].as_array().unwrap().iter().map(|w| w["code"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn an_edit_loads_the_entity_and_writes_nothing() {
    let r = rig("edit_open.db", vec![]).await;
    let before = (r.count("entities"), r.col(902, "body"), r.col(902, "updated_at"));
    let d = r.edit(902).await;
    assert_eq!((d["target_id"].clone(), d["fields"]["name"]["v"].clone(), d["fields"]["body"]["v"].clone(), d["fields"]["aliases"]["v"].clone()), (json!(902), json!("Mara Voss"), json!(BODY), json!("Honey Mara")), "{d}");
    assert_eq!((d["edit"]["pending"].clone(), d["edit"]["relations"][0]["to"].clone()), (json!([]), json!("Iron Guild")));
    assert_eq!(d["edit"]["entity"]["visible"], true);
    // asked again, the same draft comes back
    assert_eq!(r.edit(902).await["id"], d["id"]);
    let did = d["id"].as_i64().unwrap();
    assert_eq!(r.review(did, json!({})).await["items"], json!([]));
    assert_eq!((r.count("entities"), r.col(902, "body"), r.col(902, "updated_at")), before);
    assert_eq!(r.count("ai_project_changes"), 0);
    // the list says what it edits
    let (_, l) = r.call("GET", P, None).await;
    assert_eq!((l["drafts"][0]["target_name"].clone(), l["drafts"][0]["pending"].clone(), l["drafts"][0]["saved"].clone()), (json!("Mara Voss"), json!(0), json!(false)), "{l}");
}

#[tokio::test]
async fn only_the_gm_edits_and_only_this_worlds_entities() {
    let r = rig("edit_auth.db", vec![]).await;
    common::add_user(&r.t, 77, "p@x.test", "user");
    let player = common::login(&r.t, "p@x.test", "secretpass123").await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    for path in [format!("{P}/edit"), format!("{P}/{did}/review"), format!("{P}/{did}/apply"), format!("{P}/{did}/unsave"), format!("{P}/{did}/rebase")] {
        let (st, v) = r.as_(&player, "POST", &path, Some(json!({"entity_id": 902}))).await;
        assert!(st == 403 || st == 404 || st == 401, "{path}: {st} {v}");
        let (st, v) = r.call("POST", &path.replace("projects/11", "projects/999"), Some(json!({"entity_id": 902}))).await;
        assert_eq!(st, 404, "{path}: {v}");
    }
    for id in [950, 12345, 0] {
        let (st, v) = r.call("POST", &format!("{P}/edit"), Some(json!({"entity_id": id}))).await;
        assert_eq!(st, 404, "{id}: {v}");
    }
    // a draft of this project cannot be pointed at another world's entity
    r.db().execute("UPDATE entities SET world_id=2 WHERE id=902", []).unwrap();
    let (st, _) = r.call("POST", &format!("{P}/{did}/review"), Some(json!({}))).await;
    assert_eq!(st, 404);
    let (st, _) = r.call("POST", &format!("{P}/{did}/apply"), Some(json!({"fields": {"name": {"hash": "x"}}}))).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn the_chosen_fields_are_saved_and_undone_and_no_entity_is_made() {
    let r = rig("edit_save.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    let count = r.count("entities");
    r.set(did, json!({"summary": "A honey smuggler.", "tags": "smuggler, watch", "body": "She also keeps bees.", "name": "Mara Vossen", "relations": [{"to_id": 904, "to": "Old Pier", "type": "docks at"}]})).await;
    let rev = r.review(did, json!({"body": "after", "tags": "after"})).await;
    assert_eq!(item(&rev, "body")["result"], format!("{BODY}\n\nShe also keeps bees."));
    assert_eq!(item(&rev, "tags")["result"], "smuggler, honey, watch");
    assert_eq!(item(&rev, "summary")["current"], "A smuggler.");
    assert_eq!(codes(item(&rev, "name")), ["rename"]);
    assert_eq!(item(&rev, "body")["warnings"], json!([]));
    // saving never creates a second entity
    let (st, v) = r.call("POST", &format!("{P}/{did}/create"), Some(json!({"revs": {}, "allow_duplicate": true}))).await;
    assert_eq!(st, 409, "{v}");
    let (st, v) = r.save(did, &["name", "body", "tags", "relations"], json!({"body": "after", "tags": "after"}), json!([])).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((r.col(902, "name"), r.col(902, "body"), r.col(902, "tags"), r.col(902, "summary")), ("Mara Vossen".into(), format!("{BODY}\n\nShe also keeps bees."), "smuggler, honey, watch".into(), "A smuggler.".into()));
    assert_eq!((r.col(902, "visible_to_players"), r.col(902, "kind"), r.col(902, "aliases")), ("1".to_string(), "character".into(), "Honey Mara".into()));
    assert_eq!((r.count("entities"), r.count("entity_relations")), (count, 2));
    // what was not picked stays proposed; the rest is no longer pending
    let d = r.draft(did).await;
    assert_eq!((d["edit"]["pending"].clone(), d["fields"]["summary"]["v"].clone()), (json!(["summary"]), json!("A honey smuggler.")), "{d}");
    assert!(d["edit"]["saved"].is_object());
    // a repeated click writes nothing more
    let changes = r.count("ai_project_changes");
    let (st, v) = r.call("POST", &format!("{P}/{did}/apply"), Some(json!({"fields": {"name": {"hash": "stale"}}, "op": "op-name-body-tags-relations"}))).await;
    assert_eq!((st, v["replayed"].clone(), r.count("ai_project_changes")), (200, json!(true), changes), "{v}");

    let (st, v) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!((r.col(902, "name"), r.col(902, "body"), r.col(902, "tags"), r.count("entity_relations")), ("Mara Voss".into(), BODY.into(), "smuggler, honey".into(), 1));
    let d = r.draft(did).await;
    assert_eq!((d["fields"]["name"]["v"].clone(), d["fields"]["body"]["v"].clone(), d["edit"]["saved"].clone()), (json!("Mara Vossen"), json!("She also keeps bees."), Value::Null), "{d}");
    let (st, _) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn a_save_undone_in_drafts_and_changes_is_not_stuck() {
    let r = rig("edit_undone.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    r.set(did, json!({"summary": "New words.", "relations": [{"to_id": 904, "to": "Old Pier", "type": "docks at"}]})).await;
    let (st, v) = r.save(did, &["summary", "relations"], json!({}), json!([])).await;
    assert_eq!(st, 200, "{v}");
    let ids: Vec<i64> = r.db().prepare("SELECT id FROM ai_project_changes ORDER BY id DESC").unwrap().query_map([], |x| x.get(0)).unwrap().flatten().collect();
    for id in ids {
        let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{id}/undo"), Some(json!({}))).await;
        assert_eq!(st, 200, "{v}");
    }
    assert_eq!((r.col(902, "summary"), r.count("entity_relations")), ("A smuggler.".to_string(), 1));
    r.draft(did).await;
    let (st, v) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!(st, 200, "{v}");
    let d = r.draft(did).await;
    assert_eq!((d["fields"]["summary"]["v"].clone(), d["edit"]["saved"].clone()), (json!("New words."), Value::Null), "{d}");
}

#[tokio::test]
async fn a_replacement_names_what_it_would_lose() {
    let r = rig("edit_loss.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    r.set(did, json!({"body": "She sells honey.", "tags": "bees"})).await;
    let rev = r.review(did, json!({})).await;
    assert_eq!(codes(item(&rev, "body")), ["hidden", "links", "headings", "mentions", "shorter"], "{rev}");
    assert_eq!(item(&rev, "body")["result"], "She sells honey.");
    assert_eq!(codes(item(&rev, "tags")), ["removed"]);
    // adding instead loses nothing
    let rev = r.review(did, json!({"body": "after", "tags": "after"})).await;
    assert_eq!((item(&rev, "body")["warnings"].clone(), item(&rev, "tags")["warnings"].clone()), (json!([]), json!([])), "{rev}");
    // an emptied field is never proposed
    r.set(did, json!({"body": ""})).await;
    let rev = r.review(did, json!({})).await;
    assert_eq!((rev["emptied"].clone(), rev["items"].as_array().unwrap().len()), (json!(["body"]), 1), "{rev}");
}

#[tokio::test]
async fn a_change_made_elsewhere_is_not_overwritten() {
    let r = rig("edit_elsewhere.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    r.set(did, json!({"summary": "Mine."})).await;
    let shown = r.review(did, json!({})).await;
    r.db().execute("UPDATE entities SET summary='Theirs.', tags='new tag' WHERE id=902", []).unwrap();
    // the hash of the old review no longer saves
    let (st, v) = r.call("POST", &format!("{P}/{did}/apply"), Some(json!({"fields": {"summary": {"mode": "replace", "hash": item(&shown, "summary")["hash"]}}}))).await;
    assert_eq!((st, v["changed"].clone(), r.col(902, "summary")), (409, json!(true), "Theirs.".to_string()), "{v}");
    // an untouched field follows the entity; the edited one is flagged, and even a fresh hash does not overwrite it
    let d = r.draft(did).await;
    assert_eq!((d["fields"]["tags"]["v"].clone(), d["fields"]["summary"]["v"].clone(), d["edit"]["changed"].clone()), (json!("new tag"), json!("Mine."), json!({"summary": "Theirs."})), "{d}");
    let (st, v) = r.save(did, &["summary"], json!({}), json!([])).await;
    assert_eq!((st, r.col(902, "summary")), (409, "Theirs.".to_string()), "{v}");
    let (st, v) = r.call("POST", &format!("{P}/{did}/rebase"), Some(json!({"field": "summary", "keep": "mine"}))).await;
    assert_eq!((st, v["draft"]["edit"]["changed"].clone()), (200, json!({})), "{v}");
    let (st, v) = r.save(did, &["summary"], json!({}), json!([])).await;
    assert_eq!((st, r.col(902, "summary")), (200, "Mine.".to_string()), "{v}");
    // edited after the save: Undo would overwrite it, so it refuses
    r.db().execute("UPDATE entities SET summary='Later.' WHERE id=902", []).unwrap();
    let (st, _) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!((st, r.col(902, "summary")), (409, "Later.".to_string()));
    // and "take theirs" drops the proposal
    r.set(did, json!({"summary": "Again."})).await;
    r.db().execute("UPDATE entities SET summary='Newest.' WHERE id=902", []).unwrap();
    let (st, v) = r.call("POST", &format!("{P}/{did}/rebase"), Some(json!({"field": "summary", "keep": "theirs"}))).await;
    assert_eq!((st, v["draft"]["fields"]["summary"]["v"].clone(), v["draft"]["edit"]["pending"].clone()), (200, json!("Newest."), json!([])), "{v}");
}

#[tokio::test]
async fn kind_visibility_and_template_cannot_be_changed_and_cut_text_is_refused() {
    let r = rig("edit_fixed.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    let (st, v) = r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {"kind": {"v": "location", "rev": 1}, "visible": {"v": false, "rev": 1}, "template_id": {"v": 0, "rev": 1}}}))).await;
    assert_eq!((st, v["errors"].as_object().unwrap().len(), v["saved"].clone()), (200, 3, json!({})), "{v}");
    let long = "word ".repeat(13_000);
    r.db().execute("UPDATE entities SET body=?1 WHERE id=904", [&long]).unwrap();
    let did = r.edit(904).await["id"].as_i64().unwrap();
    r.set(did, json!({"body": "A new last line."})).await;
    let rev = r.review(did, json!({"body": "after"})).await;
    assert!(item(&rev, "body")["blocked"].is_string(), "{}", item(&rev, "body")["blocked"]);
    let (st, v) = r.save(did, &["body"], json!({"body": "after"}), json!([])).await;
    assert_eq!((st, r.col(904, "body") == long), (400, true), "{v}");
}

#[tokio::test]
async fn gm_text_does_not_reach_players_unless_the_gm_says_so() {
    let r = rig("edit_leak.db", vec![]).await;
    r.db().execute("INSERT INTO entity_notes (entity_id, author_id, content, visible_to_players, created_at) VALUES (902, 1, 'Her brother is the hangman of the city.', 0, '2026-12-01 10:00:00')", []).unwrap();
    let did = r.edit(902).await["id"].as_i64().unwrap();
    assert_eq!(r.draft(did).await["fields"]["gm_note"]["v"], "Her brother is the hangman of the city.");
    r.set(did, json!({"summary": "A smuggler. She informs for the city watch in secret.", "body": format!("{BODY}\n\nHer brother is the hangman of the city."), "tags": "smuggler, honey, The Grey Hand"})).await;
    let rev = r.review(did, json!({})).await;
    assert_eq!((item(&rev, "summary")["leak"].clone(), item(&rev, "body")["leak"].clone()), (json!(true), json!(true)), "{rev}");
    assert!(codes(item(&rev, "tags")).contains(&"hidden_name".to_string()), "{rev}");
    let (st, v) = r.save(did, &["summary"], json!({}), json!([])).await;
    assert_eq!((st, v["leak"].clone(), r.col(902, "summary")), (400, json!("summary"), "A smuggler.".to_string()), "{v}");
    let (st, v) = r.save(did, &["summary"], json!({}), json!(["summary"])).await;
    assert_eq!(st, 200, "{v}");
    assert!(r.col(902, "summary").contains("informs"));
}

#[tokio::test]
async fn a_gm_note_is_replaced_or_added_and_undone() {
    let r = rig("edit_note.db", vec![]).await;
    let note = |r: &Rig| -> Vec<String> { r.db().prepare("SELECT content FROM entity_notes WHERE entity_id=902 ORDER BY id").unwrap().query_map([], |x| x.get(0)).unwrap().flatten().collect() };
    r.db().execute("INSERT INTO entity_notes (entity_id, author_id, content, visible_to_players, created_at) VALUES (902, 1, 'Old note.', 0, '2026-12-01 10:00:00')", []).unwrap();
    let did = r.edit(902).await["id"].as_i64().unwrap();
    r.set(did, json!({"gm_note": "Old note.\n\nAnd a new thing."})).await;
    let (st, v) = r.save(did, &["gm_note"], json!({"gm_note": "after"}), json!([])).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(note(&r), ["Old note.", "And a new thing."]);
    let (st, v) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(note(&r), ["Old note."]);
    r.set(did, json!({"gm_note": "Rewritten."})).await;
    let (st, v) = r.save(did, &["gm_note"], json!({"gm_note": "replace"}), json!([])).await;
    assert_eq!((st, note(&r)), (200, vec!["Rewritten.".to_string()]), "{v}");
    let (st, _) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!((st, note(&r)), (200, vec!["Old note.".to_string()]));
}

#[tokio::test]
async fn template_fields_are_saved_one_by_one() {
    let r = rig("edit_fields.db", vec![]).await;
    r.db().execute("INSERT INTO entity_templates (id, world_id, name, slug, kind, fields_json) VALUES (70, 1, 'NPC', 'npc-t', 'character', ?1)", [r#"[{"id":"job","label":"Job","type":"text"},{"id":"mood","label":"Mood","type":"text"}]"#]).unwrap();
    r.db().execute("UPDATE entities SET template_id=70, custom_fields_json='{\"job\":\"Beekeeper\",\"mood\":\"Sour\",\"extra\":\"kept\"}' WHERE id=902", []).unwrap();
    let did = r.edit(902).await["id"].as_i64().unwrap();
    assert_eq!(r.draft(did).await["fields"]["fields"]["v"], json!({"job": "Beekeeper", "mood": "Sour"}));
    r.set(did, json!({"fields": {"job": "Smuggler", "mood": "Bright"}})).await;
    let (st, v) = r.save(did, &["tf:job"], json!({}), json!([])).await;
    assert_eq!(st, 200, "{v}");
    let custom: Value = serde_json::from_str(&r.col(902, "custom_fields_json")).unwrap();
    assert_eq!((custom, r.col(902, "body")), (json!({"job": "Smuggler", "mood": "Sour", "extra": "kept"}), BODY.to_string()));
    assert_eq!(r.draft(did).await["edit"]["pending"], json!(["tf:mood"]));
    let (st, v) = r.call("POST", &format!("{P}/{did}/unsave"), None).await;
    assert_eq!(st, 200, "{v}");
    let custom: Value = serde_json::from_str(&r.col(902, "custom_fields_json")).unwrap();
    assert_eq!(custom["job"], "Beekeeper");
}

#[tokio::test]
async fn the_ai_help_rewrites_the_description_without_seeing_what_is_hidden() {
    let r = rig("edit_ai.db", vec![]).await;
    r.db().execute("UPDATE entities SET body=body || '\n\n[for=3]Only player three knows the tunnel.[/for]' WHERE id=902", []).unwrap();
    r.db().execute("INSERT INTO entity_notes (entity_id, author_id, content, visible_to_players, created_at) VALUES (902, 1, 'The hangman is her brother.', 0, '2026-12-01 10:00:00')", []).unwrap();
    let did = r.edit(902).await["id"].as_i64().unwrap();
    // the whole entry is never written over
    let (st, v) = r.run(did, json!({"step": "write"})).await;
    assert_eq!(st, 400, "{v}");
    r.call("POST", &format!("{P}/{did}"), Some(json!({"idea": "Make her older and tired."}))).await;
    r.push(json!("## Looks\nAn old, tired woman in a wax-stained coat with a [map](/entity/901).\n\nShe still runs honey for the Iron Guild.\n\n<<HIDDEN-1>>\n\n<<HIDDEN-2>>"));
    let d = r.step(did, json!({"step": "field", "field": "body", "how": "improve", "wish": "shorter sentences"})).await;
    let sent = r.sent(0);
    assert!(sent.contains("WHAT THE GAME MASTER WANTS CHANGED") && sent.contains("older and tired") && sent.contains("<<HIDDEN-1>>") && sent.contains("works for Iron Guild"), "{sent}");
    assert!(!sent.contains("informs") && !sent.contains("tunnel") && !sent.contains("hangman"), "{sent}");
    let offered = d["offers"]["body"]["options"][0].as_str().unwrap_or_else(|| panic!("{d}")).to_string();
    assert!(offered.contains("[gmonly]") && offered.contains("tunnel"), "{offered}");
    // offered only: the entity is as it was
    assert!(r.col(902, "body").starts_with(&BODY[..20]) && !r.col(902, "body").contains("tired"));
    // the questions are about the change
    r.push(json!("{\"questions\":[]}"));
    r.step(did, json!({"step": "questions"})).await;
    assert!(r.sent(r.requests().len() - 1).contains("added to or changed in this"), "{}", r.sent(1));
}

#[tokio::test]
async fn ideas_leave_out_the_entity_itself_and_what_it_already_has() {
    let r = rig("edit_ideas.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    for a in ["Name One\nName Two", "1 | meets at | the pier", "- A crate of honey goes missing tonight."] {
        r.push(json!(a));
    }
    let d = r.step(did, json!({"step": "ideas"})).await;
    assert_eq!(d["ideas"]["kind"], Value::Null, "{d}");
    let offered: Vec<i64> = d["ideas"]["links"].as_array().unwrap().iter().filter_map(|l| l["to_id"].as_i64()).collect();
    assert!(!offered.contains(&902) && !offered.contains(&901), "{d}");
    assert!(d["checks"]["duplicates"].as_array().unwrap().iter().all(|x| x["id"] != 902), "{d}");
    let listed = (0..r.requests().len()).map(|i| r.sent(i)).find(|s| s.contains("ENTITIES OF THE WORLD")).unwrap_or_default();
    let list = listed.split("ENTITIES OF THE WORLD:").nth(1).unwrap_or("").split("TASK").next().unwrap_or("");
    assert!(!list.contains("Mara Voss") && !list.contains("Iron Guild"), "{list}");
}

#[tokio::test]
async fn deleting_an_edit_draft_or_an_entity_touches_nothing_else() {
    let r = rig("edit_delete.db", vec![]).await;
    let did = r.edit(902).await["id"].as_i64().unwrap();
    r.set(did, json!({"summary": "x y z"})).await;
    let (st, _) = r.call("POST", &format!("{P}/{did}/delete"), None).await;
    assert_eq!((st, r.col(902, "summary")), (200, "A smuggler.".to_string()));
    let did = r.edit(904).await["id"].as_i64().unwrap();
    r.db().execute("DELETE FROM entities WHERE id=904", []).unwrap();
    assert_eq!(r.draft(did).await["edit"]["entity"]["gone"], true);
    let (st, _) = r.call("POST", &format!("{P}/{did}/review"), Some(json!({}))).await;
    assert_eq!(st, 404);
}
