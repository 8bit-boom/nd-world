//! Undo of an applied session, random table, rules or statistics change: it is refused, and says why, once the record was edited since (as "Undo this set" does).
mod common;
use serde_json::{json, Value};

struct Rig {
    t: common::TestApp,
}

async fn rig(name: &str) -> Rig {
    let t = common::start_with(name, &["login", "pages", "writes", "ai", "auth"], "k").await;
    let r = Rig { t };
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    r
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let (status, _, text) = common::send(&self.t.app, "POST", path, &self.t.gm, Some(body), &[]).await;
        (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    /// Stage and apply one change; its id
    async fn applied(&self, op: &str, kind: &str, action: &str, reference: &str, payload: Value) -> i64 {
        let (s, v) = self.post("/api/ai/projects/11/changes", json!({"operation_id": op, "kind": kind, "action": action, "ref": reference, "title": op, "payload": payload})).await;
        assert_eq!(s, 200, "{v}");
        let cid = v["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap();
        let (s, v) = self.post(&format!("/api/ai/projects/11/changes/{cid}/apply"), json!({})).await;
        assert_eq!(s, 200, "{v}");
        cid
    }
    async fn refused(&self, cid: i64, what: &str) {
        let (s, v) = self.post(&format!("/api/ai/projects/11/changes/{cid}/undo"), json!({})).await;
        assert_eq!(s, 409, "{what}: {v}");
        assert!(v["detail"].as_str().unwrap().contains("edited after"), "{what}: {v}");
        assert_eq!(v["reasons"], json!(["it was edited after it was applied"]), "{what}: {v}");
        let status: String = self.db().query_row("SELECT status FROM ai_project_changes WHERE id=?1", [cid], |r| r.get(0)).unwrap();
        assert_eq!(status, "applied", "{what}");
    }
    async fn undone(&self, cid: i64, what: &str) {
        let (s, v) = self.post(&format!("/api/ai/projects/11/changes/{cid}/undo"), json!({})).await;
        assert_eq!(s, 200, "{what}: {v}");
    }
    fn text(&self, sql: &str) -> String {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }
    fn id(&self, sql: &str) -> i64 {
        self.db().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

#[tokio::test]
async fn an_edited_session_is_not_undone() {
    let r = rig("wbu_session.db").await;
    let made = r.applied("s1", "session", "create", "", json!({"title": "The siege", "summary": "recap"})).await;
    let sid = r.id("SELECT id FROM game_sessions WHERE title='The siege'");
    r.db().execute("UPDATE game_sessions SET summary='recap, and the GM added this' WHERE id=?1", [sid]).unwrap();
    r.refused(made, "a created session").await;
    assert_eq!(r.text(&format!("SELECT summary FROM game_sessions WHERE id={sid}")), "recap, and the GM added this");
    // an update: also a field the change did not write, which an undo would put back
    r.db().execute("UPDATE game_sessions SET title='Before', summary='old' WHERE id=?1", [sid]).unwrap();
    let up = r.applied("s2", "session", "update", &sid.to_string(), json!({"title": "After"})).await;
    r.db().execute("UPDATE game_sessions SET summary='typed since' WHERE id=?1", [sid]).unwrap();
    r.refused(up, "an updated session").await;
    assert_eq!(r.text(&format!("SELECT summary FROM game_sessions WHERE id={sid}")), "typed since");
    // untouched again: the undo goes through
    r.db().execute("UPDATE game_sessions SET summary='old' WHERE id=?1", [sid]).unwrap();
    r.undone(up, "an untouched update").await;
    assert_eq!(r.text(&format!("SELECT title FROM game_sessions WHERE id={sid}")), "Before");
}

#[tokio::test]
async fn an_edited_random_table_is_not_undone() {
    let r = rig("wbu_table.db").await;
    let made = r.applied("t1", "random_table", "create", "", json!({"name": "Gate rumours", "description": "d", "entries": [{"label": "A"}]})).await;
    let tid = r.id("SELECT id FROM random_tables WHERE name='Gate rumours'");
    r.db().execute("UPDATE random_tables SET entries_json='[{\"label\":\"A\"},{\"label\":\"B\"}]' WHERE id=?1", [tid]).unwrap();
    r.refused(made, "a created table").await;
    let up = r.applied("t2", "random_table", "update", &tid.to_string(), json!({"entries": [{"label": "C"}]})).await;
    r.db().execute("UPDATE random_tables SET description='typed since' WHERE id=?1", [tid]).unwrap();
    r.refused(up, "an updated table").await;
    assert_eq!(r.text(&format!("SELECT description FROM random_tables WHERE id={tid}")), "typed since");
    r.db().execute("UPDATE random_tables SET description='d' WHERE id=?1", [tid]).unwrap();
    r.undone(up, "an untouched update").await;
    assert!(r.text(&format!("SELECT entries_json FROM random_tables WHERE id={tid}")).contains("\"B\""));
}

#[tokio::test]
async fn edited_rules_are_not_undone() {
    let r = rig("wbu_rules.db").await;
    r.db().execute("UPDATE worlds SET rules_md='Base.' WHERE id=1", []).unwrap();
    let up = r.applied("r1", "rule", "update", "1", json!({"rules_md": "Rewritten."})).await;
    r.db().execute("UPDATE worlds SET rules_md='Rewritten. The GM added this.' WHERE id=1", []).unwrap();
    r.refused(up, "updated rules").await;
    assert_eq!(r.text("SELECT rules_md FROM worlds WHERE id=1"), "Rewritten. The GM added this.");
    r.db().execute("UPDATE worlds SET rules_md='Rewritten.' WHERE id=1", []).unwrap();
    r.undone(up, "untouched rules").await;
    assert_eq!(r.text("SELECT rules_md FROM worlds WHERE id=1"), "Base.");
}

#[tokio::test]
async fn edited_stats_are_not_undone() {
    let r = rig("wbu_stats.db").await;
    r.db().execute("INSERT INTO entities (id, world_id, kind, name, body, custom_fields_json, created_at, updated_at) VALUES (500, 1, 'character', 'Vex', 'Old body', '{}', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let up = r.applied("st1", "entity_stats", "update", "500", json!({"body": "Old body\n\n## Stats\nHP 10", "custom_fields": {"hp": 10}})).await;
    r.db().execute("UPDATE entities SET custom_fields_json='{\"hp\":14}' WHERE id=500", []).unwrap();
    r.refused(up, "a changed number").await;
    assert_eq!(r.text("SELECT custom_fields_json FROM entities WHERE id=500"), "{\"hp\":14}");
    r.db().execute("UPDATE entities SET custom_fields_json='{\"hp\": 10}', body='Old body\n\n## Stats\nHP 10\n\nA line by hand' WHERE id=500", []).unwrap();
    r.refused(up, "a changed text").await;
    r.db().execute("UPDATE entities SET body='Old body\n\n## Stats\nHP 10' WHERE id=500", []).unwrap();
    r.undone(up, "untouched stats").await;
    assert_eq!(r.text("SELECT body FROM entities WHERE id=500"), "Old body");
    // only the numbers were written: text written since stays and does not stop the undo
    let only = r.applied("st2", "entity_stats", "update", "500", json!({"body": "Old body", "custom_fields": {"hp": 3}})).await;
    r.db().execute("UPDATE entities SET body='A newer text' WHERE id=500", []).unwrap();
    r.undone(only, "fields only").await;
    assert_eq!(r.text("SELECT body FROM entities WHERE id=500"), "A newer text");
}
