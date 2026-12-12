//! Entity revision history (docs/ENTITY_HISTORY.md): what is recorded, by which write path, what is not, the routes and who may use them.
mod common;
use serde_json::{json, Value};

fn enc(v: &str) -> String {
    percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC).to_string()
}

struct Rig {
    t: common::TestApp,
}

async fn rig(name: &str) -> Rig {
    Rig { t: common::start(name).await }
}

impl Rig {
    fn db(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.t.cfg.db_path).unwrap()
    }
    fn entity(&self, id: i64, name: &str, body: &str) {
        self.db()
            .execute(
                "INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'character', ?2, 'short', ?3, 'tagged', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
                rusqlite::params![id, name, body],
            )
            .unwrap();
    }
    async fn json_as(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (st, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.json_as(&self.t.gm.clone(), method, path, body).await
    }
    /// the entity editor's own form
    async fn edit_form(&self, id: i64, name: &str, body: &str) -> u16 {
        let form = format!("kind=character&name={}&summary=short&body={}&tags=tagged", enc(name), enc(body));
        let (st, _, _) = common::send_form(&self.t.app, &format!("/entity/{id}/edit"), &self.t.gm, &form).await;
        st.as_u16()
    }
    fn revs(&self, id: i64) -> Vec<(i64, String, String)> {
        let db = self.db();
        let mut st = db.prepare("SELECT rev, source, COALESCE(body,'') FROM entity_revisions WHERE entity_id = ?1 ORDER BY rev").unwrap();
        st.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().map(|r| r.unwrap()).collect()
    }
    /// make everything recorded so far look old, so that the next save does not coalesce with it
    fn age(&self) {
        self.db().execute("UPDATE entity_revisions SET created_ts = created_ts - 3600", []).unwrap();
    }
    fn body_of(&self, id: i64) -> String {
        self.db().query_row("SELECT COALESCE(body,'') FROM entities WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    }
    fn updated_at(&self, id: i64) -> String {
        self.db().query_row("SELECT updated_at FROM entities WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    }
}

#[tokio::test]
async fn the_table_is_made_at_start_and_a_save_records_the_previous_state_once() {
    let r = rig("eh_basic").await;
    let n: i64 = r.db().query_row("SELECT COUNT(*) FROM sqlite_master WHERE name = 'entity_revisions'", [], |x| x.get(0)).unwrap();
    assert_eq!(n, 1);
    r.entity(10, "Mara", "Gatekeeper of the north gate.");
    assert_eq!(r.edit_form(10, "Mara", "Gatekeeper of the north gate. She hates salt.").await, 303);
    let revs = r.revs(10);
    assert_eq!(revs.len(), 1, "{revs:?}");
    assert_eq!(revs[0].1, "Manual edit");
    assert_eq!(revs[0].2, "Gatekeeper of the north gate.", "the PREVIOUS state is what is kept");
    assert_eq!(r.body_of(10), "Gatekeeper of the north gate. She hates salt.");
    // the list says what changed
    let (st, v) = r.call("GET", "/api/entity/10/revisions", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["count"], 1);
    assert_eq!(v["revisions"][0]["source"], "Manual edit");
    assert_eq!(v["revisions"][0]["change"], "body +16/-0 chars");
    assert_eq!(v["entity"]["updated_at"].as_str().unwrap(), r.updated_at(10));
    // the full content of one revision
    let (st, v) = r.call("GET", "/api/entity/10/revisions/1", None).await;
    assert_eq!(st, 200);
    assert_eq!(v["fields"]["body"], "Gatekeeper of the north gate.");
    assert_eq!(v["fields"]["name"], "Mara");
    assert_eq!(v["fields"]["visible_to_players"], true);
}

#[tokio::test]
async fn a_save_that_changes_nothing_records_nothing() {
    let r = rig("eh_noop").await;
    r.entity(11, "Mara", "Same text.");
    assert_eq!(r.edit_form(11, "Mara", "Same text.").await, 303);
    assert_eq!(r.revs(11).len(), 0, "an identical save is not a revision");
    // the inline rename to the same name is refused, a field set to the same subtype is a no-op
    let (st, _) = r.call("POST", "/api/entity/11/field", Some(json!({"field": "subtype", "value": ""}))).await;
    assert!(st == 200 || st == 404);
    assert_eq!(r.revs(11).len(), 0);
}

#[tokio::test]
async fn rapid_saves_from_one_source_share_a_revision_and_an_old_one_does_not() {
    let r = rig("eh_coalesce").await;
    r.entity(12, "Mara", "v0");
    for v in ["v1", "v2", "v3"] {
        assert_eq!(r.edit_form(12, "Mara", v).await, 303);
    }
    let revs = r.revs(12);
    assert_eq!(revs.len(), 1, "three quick saves from the editor are one revision: {revs:?}");
    assert_eq!(revs[0].2, "v0", "the state before the first of them");
    // a minute later (here: the revision is made to look old) the next save is a revision of its own
    r.age();
    assert_eq!(r.edit_form(12, "Mara", "v4").await, 303);
    let revs = r.revs(12);
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[1].2, "v3");
    // another source never coalesces with it: a bulk edit right after a manual save is its own revision
    let (st, v) = r.call("POST", "/api/bulk-edit/apply", Some(json!({"find": "v4", "replace": "v5", "targets": [{"target_type": "entity", "field": "body", "target_id": 12}]}))).await;
    assert_eq!(st, 200, "{v}");
    let revs = r.revs(12);
    assert_eq!(revs.len(), 3, "{revs:?}");
    assert_eq!(revs[2].1, "Bulk edit");
    assert_eq!(revs[2].2, "v4");
}

#[tokio::test]
async fn at_most_one_hundred_revisions_are_kept_and_the_oldest_go_first() {
    let r = rig("eh_cap").await;
    r.entity(13, "Mara", "text 0");
    for i in 1..=104 {
        r.age();
        assert_eq!(r.edit_form(13, "Mara", &format!("text {i}")).await, 303);
    }
    let revs = r.revs(13);
    assert_eq!(revs.len(), 100);
    assert_eq!(revs.last().unwrap().0, 104, "the newest is kept");
    assert_eq!(revs.last().unwrap().2, "text 103");
    assert_eq!(revs.first().unwrap().0, 5, "the oldest four were pruned");
    let (_, v) = r.call("GET", "/api/entity/13/revisions", None).await;
    assert_eq!(v["count"], 100);
    assert_eq!(v["revisions"][0]["rev"], 104, "newest first");
}

#[tokio::test]
async fn a_very_long_text_is_cut_in_the_revision_which_then_cannot_be_restored() {
    let r = rig("eh_size").await;
    let long = "x".repeat(nd_gateway::entity_history::MAX_BODY_CHARS + 500);
    r.entity(14, "Mara", &long);
    assert_eq!(r.edit_form(14, "Mara", "short now").await, 303);
    let (_, v) = r.call("GET", "/api/entity/14/revisions", None).await;
    assert_eq!(v["revisions"][0]["truncated"], true);
    let len: i64 = r.db().query_row("SELECT length(body) FROM entity_revisions WHERE entity_id = 14", [], |x| x.get(0)).unwrap();
    assert_eq!(len as usize, nd_gateway::entity_history::MAX_BODY_CHARS);
    let (st, v) = r.call("POST", "/api/entity/14/revisions/1/restore", Some(json!({"force": true}))).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("cut short"));
    assert_eq!(r.body_of(14), "short now");
}

#[tokio::test]
async fn restore_makes_a_new_revision_and_nothing_is_lost() {
    let r = rig("eh_restore").await;
    r.entity(15, "Mara", "first");
    r.edit_form(15, "Mara", "second").await;
    r.age();
    r.edit_form(15, "Mara Vance", "third").await;
    assert_eq!(r.revs(15).len(), 2);
    let (_, list) = r.call("GET", "/api/entity/15/revisions", None).await;
    let expected = list["entity"]["updated_at"].as_str().unwrap().to_string();
    // restoring revision 1 ("first") brings back its text AND its name
    let (st, v) = r.call("POST", "/api/entity/15/revisions/1/restore", Some(json!({"expected": expected}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["changed"], true);
    assert_eq!(r.body_of(15), "first");
    let name: String = r.db().query_row("SELECT name FROM entities WHERE id = 15", [], |x| x.get(0)).unwrap();
    assert_eq!(name, "Mara");
    let revs = r.revs(15);
    assert_eq!(revs.len(), 3, "the text that was replaced is a new revision: {revs:?}");
    assert_eq!(revs[2].1, "Restore");
    assert_eq!(revs[2].2, "third", "'third' is not lost");
    assert_eq!(v["new_revision"], 3);
    // and that can be undone the same way
    let (_, list) = r.call("GET", "/api/entity/15/revisions", None).await;
    let expected = list["entity"]["updated_at"].as_str().unwrap().to_string();
    let (st, _) = r.call("POST", "/api/entity/15/revisions/3/restore", Some(json!({"expected": expected}))).await;
    assert_eq!(st, 200);
    assert_eq!(r.body_of(15), "third");
    // restoring what the page already says changes nothing and adds nothing
    let before = r.revs(15).len();
    let (_, list) = r.call("GET", "/api/entity/15/revisions", None).await;
    let expected = list["entity"]["updated_at"].as_str().unwrap().to_string();
    let (st, v) = r.call("POST", "/api/entity/15/revisions/3/restore", Some(json!({"expected": expected}))).await;
    assert_eq!(st, 200);
    assert_eq!(v["changed"], false, "{v}");
    assert_eq!(r.revs(15).len(), before);
}

#[tokio::test]
async fn restore_refuses_with_409_when_the_page_changed_under_it_unless_forced() {
    let r = rig("eh_conflict").await;
    r.entity(16, "Mara", "first");
    r.edit_form(16, "Mara", "second").await;
    let (_, list) = r.call("GET", "/api/entity/16/revisions", None).await;
    let seen = list["entity"]["updated_at"].as_str().unwrap().to_string();
    // someone saves while the history is open
    std::thread::sleep(std::time::Duration::from_millis(5));
    r.age();
    r.edit_form(16, "Mara", "second, edited elsewhere").await;
    let (st, v) = r.call("POST", "/api/entity/16/revisions/1/restore", Some(json!({"expected": seen}))).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["conflict"], true);
    assert!(v["detail"].as_str().unwrap().contains("changed after you opened"), "{v}");
    assert_eq!(r.body_of(16), "second, edited elsewhere", "nothing was written");
    let (st, v) = r.call("POST", "/api/entity/16/revisions/1/restore", Some(json!({}))).await;
    assert_eq!(st, 400, "a restore must say what it was based on: {v}");
    let (st, v) = r.call("POST", "/api/entity/16/revisions/1/restore", Some(json!({"expected": seen, "force": true}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.body_of(16), "first");
}

#[tokio::test]
async fn the_diff_marks_added_and_removed_lines_against_the_page_or_another_revision() {
    let r = rig("eh_diff").await;
    r.entity(17, "Mara", "line one\nline two\nline three\nline four\nline five\nline six\nline seven\nline eight");
    r.edit_form(17, "Mara", "line one\nline two\nline 3\nline four\nline five\nline six\nline seven\nline eight\nline nine").await;
    r.age();
    r.edit_form(17, "Mara the Warden", "line one\nline two\nline 3\nline four\nline five\nline six\nline seven\nline eight\nline nine").await;
    let (st, v) = r.call("GET", "/api/entity/17/revisions/1/diff", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["to"], "current");
    assert_eq!(v["same"], false);
    let changes = v["changes"].as_array().unwrap();
    let body = changes.iter().find(|c| c["field"] == "body").unwrap();
    let lines = body["lines"].as_array().unwrap();
    let of = |t: &str| lines.iter().filter(|l| l["t"] == t).map(|l| l["x"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
    assert_eq!(of("del"), ["line three"]);
    assert_eq!(of("add"), ["line 3", "line nine"]);
    assert!(lines.iter().any(|l| l["t"] == "gap"), "unchanged lines far from a change are folded: {lines:?}");
    let name = changes.iter().find(|c| c["field"] == "name").unwrap();
    assert!(name["lines"].as_array().unwrap().iter().any(|l| l["t"] == "add" && l["x"] == "Mara the Warden"));
    // revision 1 against revision 2: only what the first save changed (the body); revision 2 against the page: only the name
    let (_, v) = r.call("GET", "/api/entity/17/revisions/1/diff?to=2", None).await;
    assert_eq!(v["changes"].as_array().unwrap().iter().map(|c| c["field"].as_str().unwrap()).collect::<Vec<_>>(), ["body"]);
    assert_eq!(v["to"], 2);
    let (_, v) = r.call("GET", "/api/entity/17/revisions/2/diff", None).await;
    assert_eq!(v["changes"].as_array().unwrap().iter().map(|c| c["field"].as_str().unwrap()).collect::<Vec<_>>(), ["name"]);
    assert_eq!(v["summary"], "name changed");
    let (st, _) = r.call("GET", "/api/entity/17/revisions/1/diff?to=99", None).await;
    assert_eq!(st, 404);
    let (st, _) = r.call("GET", "/api/entity/17/revisions/99/diff", None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn one_old_revision_can_be_deleted() {
    let r = rig("eh_delete_one").await;
    r.entity(18, "Mara", "a");
    r.edit_form(18, "Mara", "b").await;
    r.age();
    r.edit_form(18, "Mara", "c").await;
    let (st, v) = r.call("POST", "/api/entity/18/revisions/1/delete", Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["count"], 1);
    assert_eq!(r.revs(18).len(), 1);
    let (st, _) = r.call("POST", "/api/entity/18/revisions/1/delete", Some(json!({}))).await;
    assert_eq!(st, 404);
    assert_eq!(r.body_of(18), "c", "the page itself is untouched");
}

#[tokio::test]
async fn only_the_gm_can_read_or_change_the_history_and_a_player_never_reaches_it() {
    let r = rig("eh_gm").await;
    common::add_user(&r.t, 7, "player@example.test", "player");
    let player = common::login(&r.t, "player@example.test", "pw-player@example.test").await;
    r.entity(19, "Mara", "secret text");
    r.edit_form(19, "Mara", "other text").await;
    for (method, path, body) in [
        ("GET", "/api/entity/19/revisions", None),
        ("GET", "/api/entity/19/revisions/1", None),
        ("GET", "/api/entity/19/revisions/1/diff", None),
        ("POST", "/api/entity/19/revisions/1/restore", Some(json!({"force": true}))),
        ("POST", "/api/entity/19/revisions/1/delete", Some(json!({}))),
    ] {
        let (st, v) = r.json_as(&player, method, path, body.clone()).await;
        assert_eq!(st, 403, "{method} {path}");
        assert!(!v.to_string().contains("secret text"));
        let (st, _) = r.json_as("", method, path, body).await;
        assert_eq!(st, 401, "{method} {path} without signing in");
    }
    assert_eq!(r.revs(19).len(), 1, "a player's attempts changed nothing");
    // the entity page a player sees, its export and search never mention the history
    let (_, _, page) = common::send(&r.t.app, "GET", "/entity/19", &player, None, &[]).await;
    assert!(!page.contains("secret text") && !page.contains("entity-history"), "the player's page has no history");
    // the GM's page and edit form have the button and the script; a player's have neither
    let (_, _, gm_page) = common::send(&r.t.app, "GET", "/entity/19", &r.t.gm, None, &[]).await;
    assert!(gm_page.contains("data-eh-open=\"19\"") && gm_page.contains("entity-history.js"), "the GM sees the History button");
    let (_, _, gm_form) = common::send(&r.t.app, "GET", "/entity/19/edit", &r.t.gm, None, &[]).await;
    assert!(gm_form.contains("data-eh-open=\"19\""), "and it is on the edit form too");
    let (_, _, player_form) = common::send(&r.t.app, "GET", "/entity/19/edit", &player, None, &[]).await;
    assert!(!player_form.contains("data-eh-open"));
    // a revision of a world's entity cannot be read through another id
    let (st, _) = r.call("GET", "/api/entity/9999/revisions", None).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn deleting_an_entity_deletes_its_revisions() {
    let r = rig("eh_entity_delete").await;
    r.entity(20, "Mara", "a");
    r.entity(21, "Other", "keep");
    r.edit_form(20, "Mara", "b").await;
    r.edit_form(21, "Other", "keep too").await;
    assert_eq!(r.revs(20).len(), 1);
    let (st, _, _) = common::send_form(&r.t.app, "/entity/20/delete", &r.t.gm, "").await;
    assert_eq!(st.as_u16(), 303);
    assert_eq!(r.revs(20).len(), 0, "the revisions of a deleted entity are deleted with it");
    assert_eq!(r.revs(21).len(), 1, "other entities keep theirs");
    // a bulk delete and a direct SQL delete go the same way (the trigger)
    r.db().execute("DELETE FROM entities WHERE id = 21", []).unwrap();
    assert_eq!(r.revs(21).len(), 0);
}

#[tokio::test]
async fn the_database_backup_carries_the_table_and_a_missing_table_is_made_again() {
    let r = rig("eh_backup").await;
    let dir = r.t.dir.path().join("backups");
    std::env::set_var("ND_BACKUP_DIR", &dir);
    r.entity(22, "Mara", "before the backup");
    r.edit_form(22, "Mara", "after").await;
    let (st, _, b) = common::send(&r.t.app, "POST", "/api/backups/run", &r.t.gm, None, &[]).await;
    assert_eq!(st, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap_or(Value::Null);
    let name = v["name"].as_str().map(str::to_string).or_else(|| v["backup"]["name"].as_str().map(str::to_string));
    let file = match name {
        Some(n) => dir.join(n),
        None => std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "db")).expect("a snapshot file"),
    };
    let snap = rusqlite::Connection::open(&file).unwrap();
    let (n, body): (i64, String) = snap.query_row("SELECT COUNT(*), MAX(body) FROM entity_revisions WHERE entity_id = 22", [], |x| Ok((x.get(0)?, x.get(1)?))).unwrap();
    assert_eq!((n, body.as_str()), (1, "before the backup"), "the snapshot holds the history");
    // a backup from before this feature has no table: the first save makes it
    r.db().execute_batch("DROP TRIGGER entity_revisions_purge; DROP TABLE entity_revisions;").unwrap();
    r.entity(23, "Old", "x");
    assert_eq!(r.edit_form(23, "Old", "y").await, 303);
    assert_eq!(r.revs(23).len(), 1);
}

// ── the write paths ────────────────────────────────────────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_inline_edits_the_text_tools_and_the_bulk_tools_each_record_with_their_own_label() {
    let r = rig("eh_paths").await;
    r.entity(30, "Mara", "Mara hates salt.");
    r.entity(31, "Tomas", "Tomas hates sand.");
    // rename (inline)
    let (st, v) = r.call("POST", "/api/entity/30/rename", Some(json!({"name": "Mara Vance"}))).await;
    assert_eq!(st, 200, "{v}");
    // subtype (the card menu)
    r.age();
    let (st, v) = r.call("POST", "/api/entity/30/field", Some(json!({"field": "subtype", "value": "warden"}))).await;
    assert_eq!(st, 200, "{v}");
    // alias
    r.age();
    let (st, v) = r.call("POST", "/api/entity/30/alias", Some(json!({"alias": "The Warden"}))).await;
    assert_eq!(st, 200, "{v}");
    // picture
    r.age();
    let (st, v) = r.call("POST", "/api/entity/30/image", Some(json!({"image_url": "/uploads/mara.png"}))).await;
    assert_eq!(st, 200, "{v}");
    let (_, list) = r.call("GET", "/api/entity/30/revisions", None).await;
    let changes: Vec<String> = list["revisions"].as_array().unwrap().iter().map(|x| x["change"].as_str().unwrap().to_string()).collect();
    assert_eq!(changes, ["picture changed", "aliases changed", "subtype changed", "name changed"], "{list}");
    // bulk tags, folder and visibility
    for (path, body) in [
        ("/api/entities/bulk-tags", json!({"entity_ids": [31], "tags": "city", "mode": "add"})),
        ("/api/entities/bulk-folder", json!({"entity_ids": [31], "folder": "Guards"})),
        ("/api/entities/bulk-visibility", json!({"entity_ids": [31], "visibility_mode": "gm"})),
    ] {
        r.age();
        let (st, v) = r.call("POST", path, Some(body)).await;
        assert_eq!(st, 200, "{path}: {v}");
    }
    let revs = r.revs(31);
    assert_eq!(revs.len(), 3, "{revs:?}");
    assert!(revs.iter().all(|x| x.1 == "Bulk edit"));
    // a text tool (the formatting toolbar)
    r.age();
    let (st, v) = r.call("POST", "/api/entity/30/markup", Some(json!({"field": "body", "action": "bold", "text": "salt", "before": "Mara hates ", "after": "."}))).await;
    assert_eq!(st, 200, "{v}");
    let revs = r.revs(30);
    assert_eq!(revs.last().unwrap().1, "Text formatting", "{v}");
    assert_eq!(revs.last().unwrap().2, "Mara hates salt.");
}

#[tokio::test]
async fn a_workbench_change_and_its_undo_record_and_a_stale_draft_still_refuses() {
    let r = rig("eh_workbench").await;
    r.db().execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    r.entity(40, "Warden", "The old text.");
    let (st, v) = r.call("POST", "/api/ai/projects/11/changes", Some(json!({"operation_id": "u1", "kind": "entity", "action": "update", "ref": "40", "title": "t", "payload": {"body": "The new text from the Workbench."}}))).await;
    assert_eq!(st, 200, "{v}");
    let cid = v["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == "u1").unwrap()["id"].as_i64().unwrap();
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.body_of(40), "The new text from the Workbench.");
    let revs = r.revs(40);
    assert_eq!(revs.len(), 1, "{revs:?}");
    assert_eq!((revs[0].1.as_str(), revs[0].2.as_str()), ("Workbench change", "The old text."));
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.body_of(40), "The old text.");
    let revs = r.revs(40);
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[1].1, "Workbench undo");
    assert_eq!(revs[1].2, "The new text from the Workbench.", "the Workbench's text is still in the history after the undo");
}

#[tokio::test]
async fn the_mcp_update_tool_records_with_its_own_label() {
    use sha2::Digest;
    let r = rig("eh_mcp").await;
    r.entity(50, "Warden", "Before the tool.");
    let gm_id: i64 = r.db().query_row("SELECT id FROM users WHERE is_gm IS NOT 0 ORDER BY id LIMIT 1", [], |x| x.get(0)).unwrap();
    let token = "history-mcp-token";
    r.db().execute("INSERT INTO main.api_tokens (user_id, token_hash) VALUES (?1, ?2)", rusqlite::params![gm_id, format!("{:x}", sha2::Sha256::digest(token.as_bytes()))]).unwrap();
    let call = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "update_entity", "arguments": {"entity_id": 50, "body": "After the tool."}}});
    let (st, _, text) = common::send(&r.t.app, "POST", "/mcp", "", Some(call), &[("Authorization", &format!("Bearer {token}"))]).await;
    assert_eq!(st.as_u16(), 200, "{text}");
    assert_eq!(r.body_of(50), "After the tool.", "{text}");
    let revs = r.revs(50);
    assert_eq!(revs.len(), 1, "{revs:?}");
    assert_eq!((revs[0].1.as_str(), revs[0].2.as_str()), ("MCP tool", "Before the tool."));
}

#[tokio::test]
async fn importing_a_world_file_over_an_existing_entity_records_the_old_text() {
    let r = rig("eh_import").await;
    r.entity(60, "Mara", "Old text from before the import.");
    let file = json!({"entities": [{"kind": "character", "name": "Mara", "body": "Imported text."}]}).to_string();
    let boundary = "----nd-history-import";
    let body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"world.json\"\r\nContent-Type: application/json\r\n\r\n{file}\r\n--{boundary}--\r\n");
    let req = axum::http::Request::builder().method("POST").uri("/worlds/1/import")
        .header("content-type", format!("multipart/form-data; boundary={boundary}")).header("content-length", body.len()).header("cookie", &r.t.gm)
        .body(axum::body::Body::from(body)).unwrap();
    let resp = tower::ServiceExt::oneshot(r.t.app.clone(), req).await.unwrap();
    assert!(resp.status().is_redirection() || resp.status().is_success(), "{}", resp.status());
    assert_eq!(r.body_of(60), "Imported text.");
    let revs = r.revs(60);
    assert_eq!(revs.len(), 1, "{revs:?}");
    assert_eq!((revs[0].1.as_str(), revs[0].2.as_str()), ("Import", "Old text from before the import."));
}
