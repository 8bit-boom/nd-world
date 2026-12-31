//! Applying a staged World Workbench change makes a normal row: real dates (so the page opens), a known kind, and for a random table its slug.
mod common;
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, String) {
    let req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json").header(header::COOKIE, cookie)
        .body(if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) }).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, String::from_utf8_lossy(&to_bytes(body, 8 << 20).await.unwrap()).to_string())
}

#[tokio::test]
async fn applied_changes_make_normal_rows() {
    let common::TestApp { app, cfg, dir: _dir, gm } = common::start_with("wba.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);

    let stage = |op: &'static str, kind: &'static str, payload: Value| {
        let (app, gm) = (app.clone(), gm.clone());
        async move {
            let (s, draft) = call(&app, "POST", "/api/ai/projects/11/changes", &gm, json!({"operation_id": op, "kind": kind, "action": "create", "title": op, "payload": payload})).await;
            assert_eq!(s, StatusCode::OK, "{draft}");
            let cid = serde_json::from_str::<Value>(&draft).unwrap()["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap();
            call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await
        }
    };

    // an unknown kind is refused when the draft is staged, and nothing is created
    let (s, body) = call(&app, "POST", "/api/ai/projects/11/changes", &gm, json!({"operation_id": "bad-kind", "kind": "entity", "action": "create", "title": "x", "payload": {"kind": "not-a-real-kind", "name": "Nobody"}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("character, location"), "the answer names the kinds: {body}");

    let (s, b) = stage("npc", "entity", json!({"kind": "NPC", "name": "Warden Rusk", "summary": "A warden", "visible_to_players": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("q", "quest", json!({"title": "Hold the gate", "summary": "s", "body": "b"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("f", "fact", json!({"content": "The gate holds."})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("sess", "session", json!({"title": "The siege", "summary": "recap"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (s, b) = stage("tbl", "random_table", json!({"name": "Gate rumours", "category": "rumours", "description": "d", "entries": [{"label": "A"}]})).await;
    assert_eq!(s, StatusCode::OK, "{b}");

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    for (table, col) in [("entities", "name = 'Warden Rusk'"), ("quests", "title = 'Hold the gate'"), ("facts", "content = 'The gate holds.'"), ("game_sessions", "title = 'The siege'")] {
        let ty: String = db.query_row(&format!("SELECT typeof(created_at) || '/' || typeof(updated_at) FROM {table} WHERE {col}"), [], |r| r.get(0)).unwrap();
        assert_eq!(ty, "text/text", "{table}: dates are written as text, as every other writer does");
    }
    let slug: String = db.query_row("SELECT slug FROM random_tables WHERE name = 'Gate rumours'", [], |r| r.get(0)).unwrap();
    assert!(!slug.is_empty());
    let (id, kind): (i64, String) = db.query_row("SELECT id, kind FROM entities WHERE name = 'Warden Rusk'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(kind, "character", "an NPC is a character here");
    let qid: i64 = db.query_row("SELECT id FROM quests WHERE title = 'Hold the gate'", [], |r| r.get(0)).unwrap();
    let sid: i64 = db.query_row("SELECT id FROM game_sessions WHERE title = 'The siege'", [], |r| r.get(0)).unwrap();
    drop(db);
    for path in [format!("/entity/{id}"), format!("/quests/{qid}"), format!("/sessions/{sid}")] {
        let (s, page) = call(&app, "GET", &path, &gm, Value::Null).await;
        assert_eq!(s, StatusCode::OK, "{path} opens: {}", page.chars().take(120).collect::<String>());
    }
}

#[tokio::test]
async fn evidence_quotes_the_body_where_it_matches() {
    let common::TestApp { app, cfg, dir: _dir, gm } = common::start_with("wbe.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let body = format!("{} The silver unicorn drinks only at the cold spring. {}", "Dust and old stone. ".repeat(200), "Nothing more to say. ".repeat(50));
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (801, 1, 'location', 'The Hollow', 'A quiet place', ?1, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", [&body]).unwrap();
    drop(db);
    let (s, b) = call(&app, "POST", "/api/ai/projects/11/sources", &gm, json!({"kind": "entity", "ref": "801"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let sources: Value = serde_json::from_str(&b).unwrap();
    let full = sources["sources"][0]["full_text"].as_str().unwrap();
    assert!(full.contains("silver unicorn"), "the source holds the body, not only the summary");
    let (s, b) = call(&app, "POST", "/api/ai/projects/11/evidence", &gm, json!({"query": "unicorn spring"})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let ev: Value = serde_json::from_str(&b).unwrap();
    let excerpt = ev["citations"][0]["excerpt"].as_str().unwrap();
    assert!(excerpt.starts_with('\u{2026}') && excerpt.contains("silver unicorn"), "the citation quotes where it matched, not the start of the source: {excerpt}");
    // asking again rewrites nothing
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let before: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks", [], |r| r.get(0)).unwrap();
    drop(db);
    call(&app, "POST", "/api/ai/projects/11/evidence", &gm, json!({"query": "unicorn"})).await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let after: i64 = db.query_row("SELECT COUNT(*) FROM ai_project_source_chunks", [], |r| r.get(0)).unwrap();
    assert_eq!(before, after);
    assert!(before > 0);
}

/// The continuity audit does not cry wolf at the hiding blocks the app is built on; it reports the ones that would leak.
#[tokio::test]
async fn the_audit_flags_unclosed_hiding_blocks_only() {
    let common::TestApp { app, cfg, dir: _dir, gm } = common::start_with("wau.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    for (id, name, body) in [(901, "Fine Page", "Public text. [gmonly]the secret[/gmonly] more public."), (902, "Leaky Page", "Public text. [gmonly]the secret that never ends"),
                             (903, "Leaky Reveal", "[reveal=2030-01-01]later")] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, 's', ?3, 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", rusqlite::params![id, name, body]).unwrap();
    }
    drop(db);
    let (s, b) = call(&app, "POST", "/api/ai/projects/11/audit", &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let out: Value = serde_json::from_str(&b).unwrap();
    let titles: Vec<String> = out["findings"].as_array().unwrap().iter().filter(|f| f["kind"] == "visibility_boundary").map(|f| f["title"].as_str().unwrap().to_string()).collect();
    assert_eq!(titles.len(), 2, "{titles:?}");
    assert!(titles.iter().any(|t| t.contains("Leaky Page")) && titles.iter().any(|t| t.contains("Leaky Reveal")) && !titles.iter().any(|t| t.contains("Fine Page")), "{titles:?}");
}

/// stage and apply one create draft; the id of the new row's table is read by the caller
async fn stage_apply(app: &axum::Router, gm: &str, op: &str, kind: &str, payload: Value) {
    let (s, draft) = call(app, "POST", "/api/ai/projects/11/changes", gm, json!({"operation_id": op, "kind": kind, "action": "create", "title": op, "payload": payload})).await;
    assert_eq!(s, StatusCode::OK, "{draft}");
    let cid = serde_json::from_str::<Value>(&draft).unwrap()["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap();
    let (s, b) = call(app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
}

#[tokio::test]
async fn created_rows_are_hidden_unless_the_gm_shows_them() {
    let t = common::start_with("wba_vis.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let vis = |db: &rusqlite::Connection, table: &str, col: &str, name: &str| -> i64 { db.query_row(&format!("SELECT visible_to_players FROM {table} WHERE {col}=?1"), [name], |r| r.get(0)).unwrap() };
    stage_apply(&app, &gm, "e1", "entity", json!({"kind": "character", "name": "Missing flag"})).await;
    stage_apply(&app, &gm, "e2", "entity", json!({"kind": "character", "name": "String flag", "visible_to_players": "true"})).await;
    stage_apply(&app, &gm, "e3", "entity", json!({"kind": "character", "name": "Real flag", "visible_to_players": true})).await;
    stage_apply(&app, &gm, "q1", "quest", json!({"title": "Quest default"})).await;
    stage_apply(&app, &gm, "q2", "quest", json!({"title": "Quest shown", "visible_to_players": true})).await;
    stage_apply(&app, &gm, "f1", "fact", json!({"content": "Fact default"})).await;
    stage_apply(&app, &gm, "f2", "fact", json!({"content": "Fact shown", "visible_to_players": true})).await;
    assert_eq!(vis(&db, "entities", "name", "Missing flag"), 0, "no flag: hidden");
    assert_eq!(vis(&db, "entities", "name", "String flag"), 0, "a string is only a suggestion: hidden");
    assert_eq!(vis(&db, "entities", "name", "Real flag"), 1, "an explicit true the GM applied: visible");
    assert_eq!(vis(&db, "quests", "title", "Quest default"), 0);
    assert_eq!(vis(&db, "quests", "title", "Quest shown"), 1);
    assert_eq!(vis(&db, "facts", "content", "Fact default"), 0);
    assert_eq!(vis(&db, "facts", "content", "Fact shown"), 1);
    // under auto-apply nothing is ever created visible
    db.execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    stage_apply(&app, &gm, "e4", "entity", json!({"kind": "character", "name": "Auto flag", "visible_to_players": true})).await;
    stage_apply(&app, &gm, "f3", "fact", json!({"content": "Auto fact", "visible_to_players": true})).await;
    assert_eq!(vis(&db, "entities", "name", "Auto flag"), 0);
    assert_eq!(vis(&db, "facts", "content", "Auto fact"), 0);
}

async fn change_id(app: &axum::Router, gm: &str, op: &str, kind: &str, action: &str, reference: &str, payload: Value) -> i64 {
    let (s, draft) = call(app, "POST", "/api/ai/projects/11/changes", gm, json!({"operation_id": op, "kind": kind, "action": action, "ref": reference, "title": op, "payload": payload})).await;
    assert_eq!(s, StatusCode::OK, "{draft}");
    serde_json::from_str::<Value>(&draft).unwrap()["changes"].as_array().unwrap().iter().find(|c| c["operation_id"] == op).unwrap()["id"].as_i64().unwrap()
}

#[tokio::test]
async fn a_rule_draft_appends_and_undo_restores() {
    let t = common::start_with("wba_rules.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let original = "# House rules\n\nCritical hits double the damage dice.\n\n## Healing\nShort rests heal 1d6.  \n";
    db.execute("UPDATE worlds SET rules_md=?1 WHERE id=1", [original]).unwrap();
    let rules = |db: &rusqlite::Connection| -> String { db.query_row("SELECT COALESCE(rules_md,'') FROM worlds WHERE id=1", [], |r| r.get(0)).unwrap() };
    let cid = change_id(&app, &gm, "r1", "rule", "create", "", json!({"rules_md": "Fumbles lose a turn."})).await;
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let after = rules(&db);
    assert!(after.starts_with(original.trim_end()) && after.contains("## r1\n\nFumbles lose a turn."), "the old rules stay and a section is added: {after}");
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    assert_eq!(rules(&db), original, "byte-identical after undo");
    // a draft that brings its own heading is added as it is; empty rules get just the section
    db.execute("UPDATE worlds SET rules_md='' WHERE id=1", []).unwrap();
    let c2 = change_id(&app, &gm, "r2", "rule", "create", "", json!({"rules_md": "## Armor\nHeavy armor slows you."})).await;
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{c2}/apply"), &gm, json!({})).await;
    assert_eq!(rules(&db), "## Armor\nHeavy armor slows you.\n");
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{c2}/undo"), &gm, json!({})).await;
    assert_eq!(rules(&db), "");
}

#[tokio::test]
async fn rule_undo_after_an_edit_is_refused() {
    let t = common::start_with("wba_rules2.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("UPDATE worlds SET rules_md='Base rules.' WHERE id=1", []).unwrap();
    let cid = change_id(&app, &gm, "r1", "rule", "create", "", json!({"rules_md": "Extra."})).await;
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    db.execute("UPDATE worlds SET rules_md = rules_md || ' The GM edited this.' WHERE id=1", []).unwrap();
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(b.contains("edited after"), "{b}");
    let now: String = db.query_row("SELECT rules_md FROM worlds WHERE id=1", [], |r| r.get(0)).unwrap();
    assert!(now.contains("The GM edited this.") && now.contains("Extra."), "nothing was lost: {now}");
}

#[tokio::test]
async fn a_created_entity_has_aliases_relations_fields_a_revision_and_a_gm_note() {
    let t = common::start_with("wba_entity.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'Harbor project', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, aliases, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 's', 'b', 'The Guild', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let payload = json!({"kind": "npc", "name": "Mara Voss", "summary": "A harbor spy", "body": "Mara watches the docks.", "tags": ["harbor", "spy"], "aliases": "Black Gull, mara",
        "relations": [{"to": "the guild", "type": "works for"}, {"to": "Nobody Known", "type": "hates"}], "secrets": "She sells maps.", "visible_to_players": "true", "mood": "grim"});
    let cid = change_id(&app, &gm, "m1", "entity", "create", "", payload).await;
    // the draft carries its warnings
    let (_, list) = call(&app, "GET", "/api/ai/projects/11/changes", &gm, Value::Null).await;
    let list: Value = serde_json::from_str(&list).unwrap();
    let ch = list["changes"].as_array().unwrap().iter().find(|c| c["id"] == cid).unwrap();
    let warns = ch["checks"]["warnings"].to_string();
    assert!(warns.contains("mood") && warns.contains("written as text"), "{warns}");
    assert_eq!(ch["payload"]["tags"], json!(["harbor", "spy"]), "tags stay a list");
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let (id, kind, aliases, tags, body, vis): (i64, String, String, String, String, i64) = db.query_row("SELECT id, kind, COALESCE(aliases,''), COALESCE(tags,''), body, visible_to_players FROM entities WHERE name='Mara Voss'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).unwrap();
    assert_eq!(kind, "character");
    assert_eq!(aliases, "Black Gull, mara");
    assert_eq!(tags, "harbor, spy", "tags given as an array are kept");
    assert!(body.contains("[gmonly]\nShe sells maps.\n[/gmonly]"), "{body}");
    assert_eq!(vis, 0, "GM-only");
    let revs: i64 = db.query_row("SELECT COUNT(*) FROM entity_revisions WHERE entity_id=?1 AND source='Workbench (Harbor project)'", [id], |r| r.get(0)).unwrap();
    assert_eq!(revs, 1, "the first revision says where it came from");
    let rel: i64 = db.query_row("SELECT COUNT(*) FROM entity_relations WHERE source_id=?1 AND target_id=901 AND relation='works for'", [id], |r| r.get(0)).unwrap();
    assert_eq!(rel, 1, "an alias match relates; no fuzzy match is made");
    let any: i64 = db.query_row("SELECT COUNT(*) FROM entity_relations WHERE source_id=?1", [id], |r| r.get(0)).unwrap();
    assert_eq!(any, 1);
    let (note, note_vis): (String, i64) = db.query_row("SELECT content, visible_to_players FROM entity_notes WHERE entity_id=?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(note_vis, 0, "the note is GM-only");
    assert!(!note.contains("World Workbench") && note.contains("Nobody Known"), "{note}");
}

#[tokio::test]
async fn undo_deletes_an_untouched_created_entity() {
    let t = common::start_with("wba_undo1.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let cid = change_id(&app, &gm, "u1", "entity", "create", "", json!({"kind": "character", "name": "Short Lived", "body": "x"})).await;
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    let n: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE name='Short Lived'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let n: i64 = db.query_row("SELECT COUNT(*) FROM entities WHERE name IN ('Short Lived','[Deleted draft]')", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 0, "deleted, no tombstone");
    let notes: i64 = db.query_row("SELECT COUNT(*) FROM entity_notes", [], |r| r.get(0)).unwrap();
    assert_eq!(notes, 0, "its Workbench note went with it");
}

#[tokio::test]
async fn undo_refuses_after_an_edit_and_says_why() {
    let t = common::start_with("wba_undo2.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let cid = change_id(&app, &gm, "u2", "entity", "create", "", json!({"kind": "character", "name": "Edited Later", "body": "x"})).await;
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    db.execute("UPDATE entities SET body='GM wrote more', updated_at='2030-01-01 00:00:00.000000' WHERE name='Edited Later'", []).unwrap();
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(b.contains("edited after it was applied"), "{b}");
    let body: String = db.query_row("SELECT body FROM entities WHERE name='Edited Later'", [], |r| r.get(0)).unwrap();
    assert_eq!(body, "GM wrote more");
    // a note added by the GM also blocks it
    let cid2 = change_id(&app, &gm, "u3", "entity", "create", "", json!({"kind": "character", "name": "Noted Later"})).await;
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid2}/apply"), &gm, json!({})).await;
    let id: i64 = db.query_row("SELECT id FROM entities WHERE name='Noted Later'", [], |r| r.get(0)).unwrap();
    db.execute("INSERT INTO entity_notes (entity_id, author_id, content, visible_to_players, content_is_html) VALUES (?1, 1, 'my note', 0, 0)", [id]).unwrap();
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid2}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(b.contains("a note was added"), "{b}");
}

#[tokio::test]
async fn undo_of_an_update_detects_drift_and_force_overrides() {
    let t = common::start_with("wba_undo3.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (950, 1, 'location', 'Old Mill', 's', 'original body', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let cid = change_id(&app, &gm, "up1", "entity", "update", "950", json!({"body": "AI body"})).await;
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    db.execute("UPDATE entities SET body='AI body, then the GM polished it' WHERE id=950", []).unwrap();
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    assert!(b.contains("current") && b.contains("force"), "{b}");
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({"force": true})).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    let body: String = db.query_row("SELECT body FROM entities WHERE id=950", [], |r| r.get(0)).unwrap();
    assert_eq!(body, "original body");
    // untouched: undone without force
    let c2 = change_id(&app, &gm, "up2", "entity", "update", "950", json!({"summary": "new summary"})).await;
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{c2}/apply"), &gm, json!({})).await;
    let (s, _) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{c2}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn a_staged_draft_carries_its_duplicates() {
    let t = common::start_with("wba_dupes.db", &["login", "pages", "writes", "ai", "auth"], "k").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, aliases, visible_to_players, created_at, updated_at) VALUES (901, 1, 'character', 'Ivan Petrov', 's', 'b', 'The Fox', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let a = change_id(&app, &gm, "d1", "entity", "create", "", json!({"kind": "character", "name": "Иван Петров"})).await;
    let b = change_id(&app, &gm, "d2", "entity", "create", "", json!({"kind": "character", "name": "Иван Петров"})).await;
    let (_, list) = call(&app, "GET", "/api/ai/projects/11/changes", &gm, Value::Null).await;
    let list: Value = serde_json::from_str(&list).unwrap();
    let find = |id: i64| list["changes"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    let da = find(a)["checks"]["dupes"].clone();
    assert_eq!(da[0]["id"], 901, "the world's entity is found by its Cyrillic spelling: {da}");
    let db2 = find(b)["checks"]["dupes"].clone();
    assert!(db2.as_array().unwrap().iter().any(|h| h["change_id"] == a), "the second draft sees the first one: {db2}");
    let none = change_id(&app, &gm, "d3", "entity", "create", "", json!({"kind": "character", "name": "Zzyzx Quill"})).await;
    let (_, list) = call(&app, "GET", "/api/ai/projects/11/changes", &gm, Value::Null).await;
    let list: Value = serde_json::from_str(&list).unwrap();
    let find = |id: i64| list["changes"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone();
    assert!(find(none)["checks"].get("dupes").is_none());
    drop(db);
}

async fn seeded_project(name: &str) -> common::TestApp {
    let t = common::start_with(name, &["login", "pages", "writes", "ai", "auth"], "k").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    t
}

fn change_of(list: &str, id: i64) -> Value {
    serde_json::from_str::<Value>(list).unwrap()["changes"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap().clone()
}

#[tokio::test]
async fn editing_a_draft_revalidates_it() {
    let t = seeded_project("wba_edit.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', 's', 'b', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let cid = change_id(&app, &gm, "e1", "entity", "create", "", json!({"kind": "character", "name": "Rusk", "tags": "a, b"})).await;
    let path = format!("/api/ai/projects/11/changes/{cid}/edit");
    let (s, body) = call(&app, "POST", &path, &gm, json!({"payload": {"kind": "NPC", "name": "Iron Guild", "summary": "Edited", "tags": "#x, y"}})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let c = change_of(&body, cid);
    assert_eq!(c["payload"]["kind"], "character", "the kind is normalised again: {c}");
    assert_eq!(c["payload"]["summary"], "Edited");
    assert_eq!(c["checks"]["edited"], true);
    assert_eq!(c["checks"]["dupes"][0]["id"], 901, "duplicates are checked again after the edit: {c}");
    assert_eq!(c["title"], "Iron Guild");
    let (s, _) = call(&app, "POST", &path, &gm, json!({"payload": "no"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    // a player and a signed-out visitor
    common::add_user(&t, 74, "pl@example.test", "player");
    let cookie = common::login(&t, "pl@example.test", "pw-pl@example.test").await;
    let (s, _, _) = common::send(&t.app, "POST", &path, &cookie, Some(json!({"payload": {"name": "x"}})), &[]).await;
    assert_eq!(s.as_u16(), 403);
    let (s, _, _) = common::send(&t.app, "POST", &path, "", Some(json!({"payload": {"name": "x"}})), &[]).await;
    assert_eq!(s.as_u16(), 401);
    // once applied it can no longer be edited
    call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), &gm, json!({})).await;
    let (s, _) = call(&app, "POST", &path, &gm, json!({"payload": {"name": "Late"}})).await;
    assert_eq!(s, StatusCode::CONFLICT);
}

#[tokio::test]
async fn retarget_turns_a_create_into_a_merge() {
    let t = seeded_project("wba_retarget.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', '', 'Old text.', 'guild', 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    let new = json!({"kind": "organization", "name": "The Iron Guild", "summary": "Smiths and spies.", "body": "New text.", "tags": ["spies"]});
    let a = change_id(&app, &gm, "r1", "entity", "create", "", new.clone()).await;
    let path = |c: i64| format!("/api/ai/projects/11/changes/{c}/retarget");
    // fill: the empty summary is filled, the old text is kept, nothing is blanked
    let (s, body) = call(&app, "POST", &path(a), &gm, json!({"target_id": 901, "strategy": "fill"})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let c = change_of(&body, a);
    assert_eq!((c["action"].as_str(), c["ref"].as_str()), (Some("update"), Some("901")));
    assert_eq!(c["payload"]["summary"], "Smiths and spies.");
    assert!(c["payload"].get("body").is_none(), "{c}");
    assert!(c["payload"].get("name").is_none(), "the target keeps its own name: {c}");
    let (s, _) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{a}/apply"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::OK);
    let (summary, body_now, tags, vis): (String, String, String, i64) = db.query_row("SELECT summary, body, tags, visible_to_players FROM entities WHERE id=901", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap();
    assert_eq!((summary.as_str(), body_now.as_str(), vis), ("Smiths and spies.", "Old text.", 0));
    assert!(tags.contains("guild") && tags.contains("spies"), "{tags}");
    // append: the new text goes after the old
    let b = change_id(&app, &gm, "r2", "entity", "create", "", new.clone()).await;
    let (_, body) = call(&app, "POST", &path(b), &gm, json!({"target_id": 901, "strategy": "append"})).await;
    assert_eq!(change_of(&body, b)["payload"]["body"], "Old text.\n\nNew text.");
    // replace needs a confirmation
    let r = change_id(&app, &gm, "r3", "entity", "create", "", new.clone()).await;
    let (s, _) = call(&app, "POST", &path(r), &gm, json!({"target_id": 901, "strategy": "replace"})).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, body) = call(&app, "POST", &path(r), &gm, json!({"target_id": 901, "strategy": "replace", "confirm_replace": true})).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(change_of(&body, r)["payload"]["body"], "New text.");
    // a missing target, and a draft that is already an update
    let m = change_id(&app, &gm, "r4", "entity", "create", "", new.clone()).await;
    let (s, _) = call(&app, "POST", &path(m), &gm, json!({"target_id": 99999, "strategy": "fill"})).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = call(&app, "POST", &path(b), &gm, json!({"target_id": 901, "strategy": "fill"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn apply_many_reports_each_result() {
    let t = seeded_project("wba_many.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let a = change_id(&app, &gm, "m1", "entity", "create", "", json!({"kind": "character", "name": "One"})).await;
    let b = change_id(&app, &gm, "m2", "entity", "create", "", json!({"kind": "character", "name": "Two"})).await;
    let bad = change_id(&app, &gm, "m3", "entity", "update", "99999", json!({"summary": "x"})).await;
    let path = "/api/ai/projects/11/changes/apply-many";
    let (s, body) = call(&app, "POST", path, &gm, json!({"ids": [a, bad, b, 424242]})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    let r = v["results"].as_array().unwrap();
    assert_eq!(r.len(), 4);
    assert_eq!((r[0]["id"].as_i64(), r[0]["ok"].as_bool()), (Some(a), Some(true)));
    assert!(r[0]["ref"].as_str().is_some_and(|x| !x.is_empty()));
    assert_eq!(r[1]["ok"], false);
    assert_eq!(r[1]["status"], 404);
    assert!(r[1]["detail"].as_str().is_some_and(|d| !d.is_empty()), "{r:?}");
    assert_eq!(r[2]["ok"], true, "one failure does not stop the rest");
    assert_eq!(r[3]["status"], 404);
    let (s, _) = call(&app, "POST", path, &gm, json!({"ids": []})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = call(&app, "POST", path, &gm, json!({"ids": (1..=101).collect::<Vec<i64>>()})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    common::add_user(&t, 75, "pm@example.test", "player");
    let cookie = common::login(&t, "pm@example.test", "pw-pm@example.test").await;
    let (s, _, _) = common::send(&t.app, "POST", path, &cookie, Some(json!({"ids": [a]})), &[]).await;
    assert_eq!(s.as_u16(), 403);
    let (s, _, _) = common::send(&t.app, "POST", path, "", Some(json!({"ids": [a]})), &[]).await;
    assert_eq!(s.as_u16(), 401);
}

// ── Pass 1: stop losing things ──────────────────────────────────────────────────────────────────────────────────────────

const TPL_FIELDS: &str = r#"[{"id":"motto","label":"Motto","type":"text"},{"id":"hp","label":"HP","type":"number"}]"#;

/// a project, an organization "Iron Guild" (901, with a template that has a Motto and an HP field) and a character "Ivo" (902)
async fn guild(name: &str) -> (common::TestApp, rusqlite::Connection) {
    let t = seeded_project(name).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO entity_templates (world_id, name, slug, fields_json) VALUES (NULL, 'Guild T', 'guild-t', ?1)", [TPL_FIELDS]).unwrap();
    let tpl = db.last_insert_rowid();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, tags, template_id, visible_to_players, created_at, updated_at) VALUES (901, 1, 'organization', 'Iron Guild', '', 'Old text. [gmonly]They owe the crown.[/gmonly]', 'guild', ?1, 0, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", [tpl]).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (902, 1, 'character', 'Ivo', '', '', 1, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", []).unwrap();
    (t, db)
}

async fn post_ok(app: &axum::Router, gm: &str, path: &str, body: Value) -> Value {
    let (s, b) = call(app, "POST", path, gm, body).await;
    assert_eq!(s, StatusCode::OK, "{path}: {b}");
    serde_json::from_str(&b).unwrap()
}

fn one<T: rusqlite::types::FromSql>(db: &rusqlite::Connection, sql: &str) -> T {
    db.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn codes(change: &Value) -> Vec<String> {
    change["checks"]["not_applied"].as_array().map(|a| a.iter().map(|x| x["code"].as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
}

#[tokio::test]
async fn an_update_adds_connections_fields_and_a_gm_note_and_lists_what_it_did_not_apply() {
    let (t, db) = guild("wba_up_full.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let payload = json!({"kind": "location", "relations": [{"to": "Ivo", "type": "led by"}, {"to": "Nobody Known", "type": "hates"}],
        "fields": {"Motto": "Iron holds.", "Colour": "rust red"}, "gm_note": "The treasury is empty."});
    let cid = change_id(&app, &gm, "f1", "entity", "update", "901", payload).await;
    // the card says before Apply what will not happen
    let list = post_ok(&app, &gm, "/api/ai/projects/11/changes", json!({"operation_id": "f1", "kind": "entity", "action": "update", "payload": {}})).await;
    let waiting = list["changes"].as_array().unwrap().iter().find(|c| c["id"] == cid).unwrap().clone();
    assert!(["kind", "rel_unknown", "field_unknown"].iter().all(|w| codes(&waiting).iter().any(|c| c == w)), "{waiting}");
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{cid}/apply"), json!({})).await;
    let applied = out["changes"].as_array().unwrap().iter().find(|c| c["id"] == cid).unwrap().clone();
    assert_eq!(one::<String>(&db, "SELECT group_concat(relation || '>' || target_id) FROM entity_relations WHERE source_id=901"), "led by>902");
    let fields: Value = serde_json::from_str(&one::<String>(&db, "SELECT custom_fields_json FROM entities WHERE id=901")).unwrap();
    assert_eq!(fields["motto"], "Iron holds.");
    assert_eq!(one::<String>(&db, "SELECT group_concat(content || '/' || visible_to_players) FROM entity_notes WHERE entity_id=901"), "The treasury is empty./0");
    assert_eq!(one::<String>(&db, "SELECT kind FROM entities WHERE id=901"), "organization");
    let na = applied["checks"]["not_applied"].to_string();
    assert!(na.contains("Nobody Known") && na.contains("rust red") && na.contains("location"), "{na}");
    // undo takes back exactly what was added
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{cid}/undo"), json!({})).await;
    assert_eq!(one::<i64>(&db, "SELECT COUNT(*) FROM entity_relations"), 0);
    assert_eq!(one::<i64>(&db, "SELECT COUNT(*) FROM entity_notes WHERE entity_id=901"), 0);
    let fields: Value = serde_json::from_str(&one::<String>(&db, "SELECT COALESCE(custom_fields_json,'{}') FROM entities WHERE id=901")).unwrap();
    assert!(fields.get("motto").is_none(), "{fields}");
}

#[tokio::test]
async fn undo_of_an_update_keeps_a_connection_it_did_not_add_and_an_edited_note() {
    let (t, db) = guild("wba_up_keep.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    db.execute("INSERT INTO entity_relations (world_id, source_id, target_id, relation) VALUES (1, 901, 902, 'pays')", []).unwrap();
    let cid = change_id(&app, &gm, "k1", "entity", "update", "901", json!({"relations": [{"to": "Ivo", "type": "pays"}, {"to": "Ivo", "type": "fears"}], "gm_note": "Watch them."})).await;
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{cid}/apply"), json!({})).await;
    assert!(codes(&out["changes"][0]).iter().any(|c| c == "rel_exists"), "{out}");
    db.execute("UPDATE entity_notes SET content='Watch them closely.' WHERE entity_id=901", []).unwrap();
    let (s, b) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "{b}");
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{cid}/undo"), json!({"force": true})).await;
    assert_eq!(one::<String>(&db, "SELECT group_concat(relation) FROM entity_relations"), "pays");
    assert_eq!(one::<String>(&db, "SELECT content FROM entity_notes WHERE entity_id=901"), "Watch them closely.", "an edited note is never deleted");
}

#[tokio::test]
async fn two_update_drafts_on_different_fields_both_apply_and_undo_apart() {
    let (t, db) = guild("wba_two.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let a = change_id(&app, &gm, "t1", "entity", "update", "901", json!({"summary": "Smiths."})).await;
    let b = change_id(&app, &gm, "t2", "entity", "update", "901", json!({"body": "New text."})).await;
    let c = change_id(&app, &gm, "t3", "entity", "update", "901", json!({"summary": "Spies."})).await;
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{a}/apply"), json!({})).await;
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{b}/apply"), json!({})).await;
    let (s, body) = call(&app, "POST", &format!("/api/ai/projects/11/changes/{c}/apply"), &gm, json!({})).await;
    assert_eq!(s, StatusCode::CONFLICT, "the same field was changed since: {body}");
    // undoing the first leaves the second's text alone
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{a}/undo"), json!({})).await;
    assert_eq!(one::<String>(&db, "SELECT summary FROM entities WHERE id=901"), "");
    assert_eq!(one::<String>(&db, "SELECT body FROM entities WHERE id=901"), "New text.");
}

#[tokio::test]
async fn an_update_applied_before_this_change_still_undoes() {
    let (t, db) = guild("wba_oldrow.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    // the row as the older code stored it: whole-entity snapshots, no list of written fields
    let before = json!({"name": "Iron Guild", "summary": "", "body": "Before.", "subtype": "", "tags": "guild", "folder": "", "visible_to_players": false, "aliases": ""});
    let mut written = before.clone();
    written["body"] = json!("After.");
    db.execute("UPDATE entities SET body='After.' WHERE id=901", []).unwrap();
    db.execute("INSERT INTO ai_project_changes (id, world_id, project_id, operation_id, kind, action, ref, title, payload_json, before_json, result_ref, status, created_at, updated_at, checks_json) VALUES (77, 1, 11, 'old', 'entity', 'update', '901', 'o', '{\"body\":\"After.\"}', ?1, '901', 'applied', 1, 1, ?2)",
        [before.to_string(), json!({"applied": written}).to_string()]).unwrap();
    post_ok(&app, &gm, "/api/ai/projects/11/changes/77/undo", json!({})).await;
    assert_eq!(one::<String>(&db, "SELECT body FROM entities WHERE id=901"), "Before.");
}

#[tokio::test]
async fn an_auto_applied_update_never_shows_an_entry_to_players() {
    let (t, db) = guild("wba_auto_vis.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    db.execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    let cid = change_id(&app, &gm, "av", "entity", "update", "901", json!({"summary": "s", "visible_to_players": true})).await;
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{cid}/apply"), json!({})).await;
    assert_eq!(one::<i64>(&db, "SELECT visible_to_players FROM entities WHERE id=901"), 0);
    assert!(codes(&out["changes"][0]).iter().any(|c| c == "visibility"), "{out}");
}

#[tokio::test]
async fn merging_keeps_connections_fields_note_the_new_name_and_hidden_blocks() {
    let (t, db) = guild("wba_merge_all.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let new = json!({"kind": "organization", "name": "The Iron Brotherhood", "summary": "Smiths.", "body": "New text.", "gm_note": "Spies inside.",
        "relations": [{"to": "Ivo", "type": "led by"}], "fields": {"Motto": "Iron holds."}});
    let a = change_id(&app, &gm, "mg", "entity", "create", "", new.clone()).await;
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{a}/retarget"), json!({"target_id": 901, "strategy": "fill"})).await;
    let draft = out["changes"][0].clone();
    assert!(codes(&draft).iter().any(|c| c == "body_kept"), "the unused text is listed: {draft}");
    // "Add below" puts it after the old text
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{a}/retarget"), json!({"add_below": true})).await;
    let draft = out["changes"][0].clone();
    assert!(!codes(&draft).iter().any(|c| c == "body_kept"), "{draft}");
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{a}/apply"), json!({})).await;
    assert_eq!(one::<String>(&db, "SELECT body FROM entities WHERE id=901"), "Old text. [gmonly]They owe the crown.[/gmonly]\n\nNew text.");
    assert_eq!(one::<String>(&db, "SELECT aliases FROM entities WHERE id=901"), "The Iron Brotherhood");
    assert_eq!(one::<String>(&db, "SELECT group_concat(relation) FROM entity_relations WHERE source_id=901"), "led by");
    assert_eq!(one::<String>(&db, "SELECT content FROM entity_notes WHERE entity_id=901"), "Spies inside.");
    assert!(one::<String>(&db, "SELECT custom_fields_json FROM entities WHERE id=901").contains("Iron holds."));
    assert_eq!(one::<i64>(&db, "SELECT visible_to_players FROM entities WHERE id=901"), 0);
    // replace keeps the old hidden block, and a field that has text is replaced only then
    let b = change_id(&app, &gm, "mg2", "entity", "create", "", json!({"kind": "organization", "name": "Iron Guild", "body": "All new.", "fields": {"Motto": "Rust."}})).await;
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{b}/retarget"), json!({"target_id": 901, "strategy": "replace", "confirm_replace": true})).await;
    let draft = out["changes"].as_array().unwrap().iter().find(|c| c["id"] == b).unwrap().clone();
    assert!(draft["payload"]["body"].as_str().unwrap().contains("[gmonly]They owe the crown.[/gmonly]"), "{draft}");
    let c = change_id(&app, &gm, "mg3", "entity", "create", "", json!({"kind": "organization", "name": "Iron Guild", "fields": {"Motto": "Rust."}})).await;
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{c}/retarget"), json!({"target_id": 901, "strategy": "fill"})).await;
    let draft = out["changes"].as_array().unwrap().iter().find(|x| x["id"] == c).unwrap().clone();
    assert!(codes(&draft).iter().any(|x| x == "field_kept"), "{draft}");
    post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{c}/apply"), json!({})).await;
    assert!(one::<String>(&db, "SELECT custom_fields_json FROM entities WHERE id=901").contains("Iron holds."));
}

#[tokio::test]
async fn an_edited_draft_accepts_custom_fields_as_fields() {
    let (t, _db) = guild("wba_cf.db").await;
    let (app, gm) = (t.app.clone(), t.gm.clone());
    let a = change_id(&app, &gm, "cf", "entity", "create", "", json!({"kind": "organization", "name": "X Co"})).await;
    let out = post_ok(&app, &gm, &format!("/api/ai/projects/11/changes/{a}/edit"), json!({"payload": {"name": "X Co", "kind": "organization", "custom_fields": {"motto": "M"}}})).await;
    assert_eq!(out["changes"][0]["payload"]["fields"]["motto"], "M", "{out}");
}
