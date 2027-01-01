//! A set of drafts that know each other (world_workbench/sets.rs): connections between drafts in either order, the duplicate stop of "Apply all", the undo
//! of a set, and what the review card is told.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    let text = String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string();
    (parts.status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

struct W {
    t: common::TestApp,
    db: rusqlite::Connection,
}

const BASE: &str = "/api/ai/projects/11/changes";

async fn world(name: &str) -> W {
    let t = common::start_with(name, &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    W { t, db }
}

impl W {
    async fn post(&self, path: &str, body: Value) -> Value {
        let (s, v) = call(&self.t.app, "POST", path, &self.t.gm, body).await;
        assert_eq!(s, StatusCode::OK, "{path}: {v}");
        v
    }
    async fn stage(&self, op: &str, action: &str, reference: &str, payload: Value) -> i64 {
        let v = self.post(BASE, json!({"operation_id": op, "kind": "entity", "action": action, "ref": reference, "title": op, "payload": payload})).await;
        v["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap()
    }
    /// a new character draft that connects to each of `to`
    async fn draft(&self, op: &str, name: &str, to: &[&str]) -> i64 {
        let rels: Vec<Value> = to.iter().map(|t| json!({"to": t, "type": "knows"})).collect();
        self.stage(op, "create", "", json!({"kind": "character", "name": name, "relations": rels})).await
    }
    async fn apply(&self, cid: i64) {
        self.post(&format!("{BASE}/{cid}/apply"), json!({})).await;
    }
    async fn change(&self, cid: i64) -> Value {
        let (s, v) = call(&self.t.app, "GET", BASE, &self.t.gm, Value::Null).await;
        assert_eq!(s, StatusCode::OK);
        v["changes"].as_array().unwrap().iter().find(|c| c["id"] == cid).unwrap().clone()
    }
    fn entity(&self, name: &str) -> i64 {
        self.db.query_row("SELECT id FROM entities WHERE name=?1", [name], |r| r.get(0)).unwrap()
    }
    fn there(&self, name: &str) -> bool {
        self.db.query_row("SELECT 1 FROM entities WHERE name=?1", [name], |_| Ok(())).is_ok()
    }
    fn links(&self) -> Vec<(String, String)> {
        let mut st = self.db.prepare("SELECT s.name, t.name FROM entity_relations r JOIN entities s ON s.id=r.source_id JOIN entities t ON t.id=r.target_id ORDER BY 1, 2").unwrap();
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
    }
    fn notes(&self) -> i64 {
        self.db.query_row("SELECT COUNT(*) FROM entity_notes", [], |r| r.get(0)).unwrap()
    }
    fn entry(&self, id: i64, name: &str, aliases: &str) {
        self.db.execute("INSERT INTO entities (id, world_id, kind, name, aliases, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, ?3, '', '', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![id, name, aliases]).unwrap();
    }
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

fn states(change: &Value) -> Vec<String> {
    change["links"].as_array().map(|a| a.iter().map(|l| l["state"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
}

#[tokio::test]
async fn drafts_that_name_each_other_are_connected_in_either_order() {
    for (file, first) in [("wbs_ab.db", 0), ("wbs_ba.db", 1)] {
        let w = world(file).await;
        let ids = [w.draft("a", "Ada", &["Bram"]).await, w.draft("b", "Bram", &["Ada"]).await];
        assert_eq!(states(&w.change(ids[0]).await), ["set"], "marked before anything is applied");
        w.apply(ids[first]).await;
        let card = w.change(ids[first]).await;
        assert_eq!(card["waiting"][0]["change"], json!(ids[1 - first]), "remembered: {card}");
        assert_eq!(card["waiting"][0]["gone"], json!(false));
        assert!(w.links().is_empty());
        assert_eq!(w.notes(), 0, "a connection that waits is not reported as missing");
        w.apply(ids[1 - first]).await;
        assert_eq!(w.links(), pairs(&[("Ada", "Bram"), ("Bram", "Ada")]));
        assert!(w.change(ids[first]).await.get("waiting").is_none());
        // undoing the one applied second takes its connections with it, both ways
        w.post(&format!("{BASE}/{}/undo", ids[1 - first]), json!({})).await;
        assert!(w.links().is_empty());
        w.post(&format!("{BASE}/{}/undo", ids[first]), json!({})).await;
        assert_eq!(w.db.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Ada','Bram')", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

#[tokio::test]
async fn a_name_two_drafts_share_is_never_guessed() {
    let w = world("wbs_amb.db").await;
    let a = w.draft("a", "Ada", &["Bram"]).await;
    let b1 = w.draft("b1", "Bram", &[]).await;
    let b2 = w.draft("b2", "Bram", &[]).await;
    assert_eq!(states(&w.change(a).await), ["ambiguous"]);
    w.apply(b1).await;
    w.apply(a).await;
    w.post(&format!("{BASE}/{b2}/apply"), json!({})).await;
    assert!(w.links().is_empty(), "{:?}", w.links());
    let card = w.change(a).await;
    assert_eq!(card["checks"]["not_applied"][0]["code"], json!("rel_ambiguous"));
    assert_eq!(w.notes(), 1, "and the entry says what was not connected");
}

#[tokio::test]
async fn the_card_marks_each_connection_and_the_gm_can_point_it_elsewhere() {
    let w = world("wbs_card.db").await;
    w.entry(901, "Iron Guild", "The Smiths");
    let b = w.draft("b", "Bram", &[]).await;
    let a = w.draft("a", "Ada", &["The Smiths", "Bram", "Nobody"]).await;
    let card = w.change(a).await;
    assert_eq!(states(&card), ["exists", "set", "missing"]);
    assert_eq!((card["links"][0]["id"].as_i64(), card["links"][0]["name"].as_str()), (Some(901), Some("Iron Guild")));
    assert_eq!(card["links"][1]["change"], json!(b));
    let (_, list) = call(&w.t.app, "GET", BASE, &w.t.gm, Value::Null).await;
    assert!(list["kinds"].as_array().unwrap().contains(&json!("organization")), "the form offers the world's kinds: {list}");
    // the GM chooses a draft of another name for the missing one, and an entry for the second
    let c = w.draft("c", "Cyn", &[]).await;
    let mut payload = card["payload"].clone();
    payload["relations"][2] = json!({"to": "Cyn the Elder", "to_change": c, "type": "owes"});
    payload["relations"][1] = json!({"to": "Iron Guild", "to_id": 901, "type": "member of"});
    w.post(&format!("{BASE}/{a}/edit"), json!({"payload": payload})).await;
    assert_eq!(states(&w.change(a).await), ["exists", "exists", "set"]);
    w.apply(a).await;
    w.apply(c).await;
    assert_eq!(w.links(), pairs(&[("Ada", "Cyn"), ("Ada", "Iron Guild"), ("Ada", "Iron Guild")]));
}

#[tokio::test]
async fn an_update_waits_for_a_draft_and_a_merged_draft_is_connected_to_the_entry_it_joined() {
    let w = world("wbs_upd.db").await;
    w.entry(901, "Iron Guild", "");
    w.entry(902, "Ivo", "");
    let b = w.draft("b", "Bram", &[]).await;
    let u = w.stage("u", "update", "902", json!({"relations": [{"to": "Bram", "type": "serves"}]})).await;
    assert!(w.change(u).await["checks"].get("not_applied").is_none(), "a draft in the set is not reported as unknown");
    w.apply(u).await;
    assert_eq!(w.change(u).await["waiting"][0]["change"], json!(b));
    w.post(&format!("{BASE}/{b}/retarget"), json!({"target_id": 901, "strategy": "fill"})).await;
    w.apply(b).await;
    assert_eq!(w.links(), pairs(&[("Ivo", "Iron Guild")]));
    // undoing the update takes its connection back
    w.post(&format!("{BASE}/{u}/undo"), json!({})).await;
    assert!(w.links().is_empty());
}

#[tokio::test]
async fn a_discarded_draft_is_said_on_the_entry_that_waited_for_it() {
    let w = world("wbs_gone.db").await;
    let a = w.draft("a", "Ada", &["Bram"]).await;
    let b = w.draft("b", "Bram", &[]).await;
    w.apply(a).await;
    w.post(&format!("{BASE}/{b}/discard"), json!({})).await;
    assert_eq!(w.change(a).await["waiting"][0]["gone"], json!(true));
}

#[tokio::test]
async fn apply_all_holds_back_a_likely_duplicate_until_the_gm_says() {
    let w = world("wbs_dup.db").await;
    w.entry(901, "Ivo", "The Ferryman");
    let dup = w.draft("d", "the ferryman", &[]).await;
    let new = w.draft("n", "Ada", &["Ivo"]).await;
    let twin = w.draft("t", "ada", &[]).await;
    let path = format!("{BASE}/apply-many");
    let v = w.post(&path, json!({"ids": [dup, new, twin]})).await;
    let r = v["results"].as_array().unwrap();
    assert_eq!((r[0]["ok"].as_bool(), r[0]["held"].as_bool()), (Some(false), Some(true)), "{r:?}");
    assert_eq!(r[0]["duplicates"][0]["id"], json!(901));
    assert_eq!(r[1]["ok"], json!(true), "one held draft does not stop the rest");
    assert_eq!(r[2]["held"], json!(true), "the first of two twins is made, the second held: {r:?}");
    assert_eq!(w.db.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Ivo','the ferryman')", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    assert_eq!(w.change(dup).await["status"], json!("draft"), "held, not lost");
    assert_eq!(w.links(), pairs(&[("Ada", "Ivo")]), "the entry that was there before is the one meant");
    let v = w.post(&path, json!({"ids": [dup], "allow_duplicate": [dup]})).await;
    assert_eq!(v["results"][0]["ok"], json!(true), "create anyway: {v}");
}

#[tokio::test]
async fn a_set_is_undone_together_and_an_edited_entry_stays() {
    let w = world("wbs_set.db").await;
    w.entry(901, "Iron Guild", "");
    let a = w.draft("a", "Ada", &["Bram", "Iron Guild"]).await;
    let b = w.draft("b", "Bram", &["Cyn"]).await;
    let c = w.draft("c", "Cyn", &["Ada"]).await;
    let u = w.stage("u", "update", "901", json!({"summary": "Smiths.", "relations": [{"to": "Ada", "type": "employs"}]})).await;
    let v = w.post(&format!("{BASE}/apply-many"), json!({"ids": [a, b, c, u]})).await;
    assert!(v["results"].as_array().unwrap().iter().all(|x| x["ok"] == true), "{v}");
    assert_eq!(w.links(), pairs(&[("Ada", "Bram"), ("Ada", "Iron Guild"), ("Bram", "Cyn"), ("Cyn", "Ada"), ("Iron Guild", "Ada")]));
    let set = w.change(a).await["checks"]["set"].as_i64().unwrap();
    assert_eq!(w.change(u).await["checks"]["set"], json!(set));
    w.db.execute("UPDATE entities SET summary='Mine now', updated_at='2030-01-01 00:00:00.000000' WHERE name='Bram'", []).unwrap();
    let out = w.post(&format!("{BASE}/undo-set"), json!({"set": set})).await;
    assert_eq!(out["undone"].as_array().unwrap().len(), 3, "{out}");
    assert_eq!(out["kept"][0]["name"], json!("Bram"));
    assert!(out["kept"][0]["reasons"][0].as_str().unwrap().contains("edited"), "{out}");
    assert!(w.there("Bram") && !w.there("Ada") && !w.there("Cyn"));
    assert!(w.links().is_empty(), "{:?}", w.links());
    let summary: String = w.db.query_row("SELECT summary FROM entities WHERE id=901", [], |r| r.get(0)).unwrap();
    assert_eq!(summary, "", "the update was taken back too");
    assert_eq!(w.change(b).await["status"], json!("applied"));
    // nothing left but the kept one, which stays kept
    let again = w.post(&format!("{BASE}/undo-set"), json!({"set": set})).await;
    assert_eq!((again["undone"].as_array().unwrap().len(), again["kept"].as_array().unwrap().len()), (0, 1));
}

#[tokio::test]
async fn an_entry_the_gm_connected_by_hand_stays_and_only_the_gm_may_undo_a_set() {
    let w = world("wbs_hand.db").await;
    w.entry(901, "Iron Guild", "");
    let a = w.draft("a", "Ada", &["Bram"]).await;
    let b = w.draft("b", "Bram", &[]).await;
    w.post(&format!("{BASE}/apply-many"), json!({"ids": [a, b]})).await;
    let set = w.change(a).await["checks"]["set"].as_i64().unwrap();
    w.db.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 901, ?1, 'hunts')", [w.entity("Ada")]).unwrap();
    let path = format!("{BASE}/undo-set");
    common::add_user(&w.t, 75, "pm@example.test", "player");
    let cookie = common::login(&w.t, "pm@example.test", "pw-pm@example.test").await;
    let (s, _, _) = common::send(&w.t.app, "POST", &path, &cookie, Some(json!({"set": set})), &[]).await;
    assert_eq!(s.as_u16(), 403);
    let (s, _, _) = common::send(&w.t.app, "POST", &path, "", Some(json!({"set": set})), &[]).await;
    assert_eq!(s.as_u16(), 401);
    let (s, _) = call(&w.t.app, "POST", &path, &w.t.gm, json!({"set": 999999})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let out = w.post(&path, json!({"set": set})).await;
    assert_eq!(out["kept"][0]["name"], json!("Ada"), "{out}");
    assert!(w.there("Ada") && !w.there("Bram"));
    assert_eq!(w.links(), pairs(&[("Iron Guild", "Ada")]), "the GM's own connection stays");
}

#[tokio::test]
async fn a_set_undo_leaves_a_session_or_table_edited_since() {
    let w = world("wbs_other.db").await;
    let stage = |op: &'static str, kind: &'static str, payload: Value| {
        let w = &w;
        async move {
            let v = w.post(BASE, json!({"operation_id": op, "kind": kind, "action": "create", "title": op, "payload": payload})).await;
            v["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap()
        }
    };
    let s = stage("s", "session", json!({"title": "The siege", "summary": "recap"})).await;
    let t = stage("t", "random_table", json!({"name": "Rumours", "description": "d", "entries": [{"label": "A"}]})).await;
    let kept = stage("k", "session", json!({"title": "The march", "summary": "recap"})).await;
    w.post(&format!("{BASE}/apply-many"), json!({"ids": [s, t, kept]})).await;
    let set = w.change(s).await["checks"]["set"].as_i64().unwrap();
    w.db.execute("UPDATE game_sessions SET summary='Rewritten by hand' WHERE title='The march'", []).unwrap();
    let out = w.post(&format!("{BASE}/undo-set"), json!({"set": set})).await;
    assert_eq!(out["undone"].as_array().unwrap().len(), 2, "{out}");
    assert_eq!(out["kept"][0]["id"], json!(kept));
    let summary: String = w.db.query_row("SELECT summary FROM game_sessions WHERE title='The march'", [], |r| r.get(0)).unwrap();
    assert_eq!(summary, "Rewritten by hand");
}
