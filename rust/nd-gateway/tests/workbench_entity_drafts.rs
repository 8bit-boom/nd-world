//! The Entities tab (docs/ENTITIES_TAB_PLAN.md, pass 1): one draft row makes exactly one entity, hidden from players, each value in its own column,
//! template field, relation or note. No AI is configured anywhere in this file.
mod common;
use serde_json::{json, Value};

const P: &str = "/api/ai/projects/11/entity-drafts";

struct Rig { t: common::TestApp }

async fn rig(name: &str) -> Rig {
    let t = common::start(name).await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    for id in [11, 12] {
        db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (?1, 1, 'P', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", [id]).unwrap();
    }
    for (id, name, vis) in [(501, "Barracks", 1), (502, "Hidden Vault", 0)] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, created_at, updated_at) VALUES (?1, 1, 'location', ?2, '', '', ?3, '2026-12-01 10:00:00.000000', '2026-12-01 10:00:00.000000')", rusqlite::params![id, name, vis]).unwrap();
    }
    Rig { t }
}

impl Rig {
    async fn as_(&self, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        let (st, _, text) = common::send(&self.t.app, method, path, cookie, body, &[]).await;
        (st.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }
    async fn call(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        self.as_(&self.t.gm, method, path, body).await
    }
    fn db(&self) -> rusqlite::Connection { rusqlite::Connection::open(&self.t.cfg.db_path).unwrap() }
    fn count(&self, sql: &str) -> i64 { self.db().query_row(sql, [], |r| r.get(0)).unwrap() }
    fn text(&self, sql: &str) -> String { self.db().query_row(sql, [], |r| r.get(0)).unwrap() }
    fn entities(&self) -> i64 { self.count("SELECT COUNT(*) FROM entities") }

    async fn new_draft(&self) -> i64 {
        let (st, v) = self.call("POST", P, Some(json!({}))).await;
        assert_eq!(st, 200, "{v}");
        v["draft"]["id"].as_i64().unwrap()
    }
    async fn draft(&self, did: i64) -> Value {
        let (st, v) = self.call("GET", &format!("{P}/{did}"), None).await;
        assert_eq!(st, 200, "{v}");
        v["draft"].clone()
    }
    /// Save values on top of the current revisions
    async fn set(&self, did: i64, values: Value) -> Value {
        let d = self.draft(did).await;
        let set: serde_json::Map<String, Value> = values.as_object().unwrap().iter().map(|(k, v)| (k.clone(), json!({"v": v, "rev": d["fields"][k]["rev"].as_i64().unwrap_or(0)}))).collect();
        let (st, v) = self.call("POST", &format!("{P}/{did}"), Some(json!({"set": set}))).await;
        assert_eq!(st, 200, "{v}");
        assert_eq!(v["errors"], json!({}), "{v}");
        assert_eq!(v["conflicts"], json!({}), "{v}");
        v
    }
    async fn revs(&self, did: i64) -> Value {
        let d = self.draft(did).await;
        Value::Object(d["fields"].as_object().unwrap().iter().map(|(k, f)| (k.clone(), f["rev"].clone())).collect())
    }
    async fn create(&self, did: i64) -> (u16, Value) {
        let revs = self.revs(did).await;
        self.call("POST", &format!("{P}/{did}/create"), Some(json!({"revs": revs}))).await
    }
    /// A draft with just a name and a kind
    async fn simple(&self, name: &str) -> i64 {
        let did = self.new_draft().await;
        self.set(did, json!({"name": name, "kind": "character"})).await;
        did
    }
    async fn undo(&self, change: &Value) -> (u16, Value) {
        self.call("POST", &format!("/api/ai/projects/11/changes/{change}/undo"), Some(json!({}))).await
    }
}

#[tokio::test]
async fn every_route_is_for_the_gm_of_this_world_only() {
    let r = rig("ent_gate").await;
    common::add_user(&r.t, 60, "p@example.test", "player");
    common::add_user(&r.t, 61, "a@example.test", "assistant");
    let player = common::login(&r.t, "p@example.test", "pw-p@example.test").await;
    let assistant = common::login(&r.t, "a@example.test", "pw-a@example.test").await;
    assert!(!player.is_empty() && !assistant.is_empty());
    let did = r.simple("Gate Keeper").await;
    let db = r.db();
    db.execute("INSERT INTO worlds (id, name, slug) VALUES (77, 'Other', 'other')", []).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (90, 77, 'Elsewhere', '', 1, 1)", []).unwrap();
    db.execute("INSERT INTO ai_entity_drafts (id, world_id, project_id, fields_json) VALUES (900, 77, 90, '{}')", []).unwrap();
    drop(db);
    let routes = |base: &str, d: i64| {
        vec![
            ("GET", base.to_string(), None),
            ("POST", base.to_string(), Some(json!({}))),
            ("GET", format!("{base}/{d}"), None),
            ("POST", format!("{base}/{d}"), Some(json!({"set": {"name": {"v": "Taken", "rev": 1}}}))),
            ("POST", format!("{base}/{d}/preview"), Some(json!({}))),
            ("POST", format!("{base}/{d}/create"), Some(json!({"revs": {"name": 1, "kind": 1}}))),
            ("POST", format!("{base}/{d}/delete"), Some(json!({}))),
        ]
    };
    let before = r.entities();
    for (method, path, body) in routes(P, did) {
        for cookie in ["", player.as_str(), assistant.as_str()] {
            let (st, v) = r.as_(cookie, method, &path, body.clone()).await;
            assert!(st == 401 || st == 403, "{method} {path}: {st} {v}");
        }
    }
    // another world's project, and another world's draft through this world's project
    for (method, path, body) in routes("/api/ai/projects/90/entity-drafts", 900) {
        let (st, v) = r.call(method, &path, body).await;
        assert_eq!(st, 404, "{method} {path}: {v}");
    }
    for (method, path, body) in routes(P, 900).into_iter().skip(2) {
        let (st, v) = r.call(method, &path, body).await;
        assert_eq!(st, 404, "{method} {path}: {v}");
    }
    // nor through another project of the same world
    assert_eq!(r.call("GET", &format!("/api/ai/projects/12/entity-drafts/{did}"), None).await.0, 404);
    assert_eq!(r.entities(), before);
    assert_eq!(r.draft(did).await["fields"]["name"]["v"], "Gate Keeper");
}

#[tokio::test]
async fn a_stale_save_keeps_the_other_devices_text_and_saves_the_rest() {
    let r = rig("ent_stale").await;
    let did = r.new_draft().await;
    r.set(did, json!({"name": "Mara", "summary": "A smith"})).await;
    // the second device saves first
    r.set(did, json!({"summary": "A smith who owes the guild"})).await;
    let (st, v) = r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {"summary": {"v": "Old tab text", "rev": 1}, "tags": {"v": "guild", "rev": 0}}, "step": "form"}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["conflicts"]["summary"]["v"], "A smith who owes the guild");
    assert_eq!(v["conflicts"]["summary"]["rev"], 2);
    assert_eq!(v["saved"]["tags"], 1);
    let d = r.draft(did).await;
    assert_eq!(d["fields"]["summary"]["v"], "A smith who owes the guild");
    assert_eq!(d["fields"]["tags"]["v"], "guild");
    assert_eq!(d["step"], "form");
    // the same text with an old revision is a repeat whose answer got lost, not a conflict
    let (_, v) = r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {"tags": {"v": "guild", "rev": 0}}}))).await;
    assert_eq!(v["conflicts"], json!({}));
    assert_eq!(v["saved"]["tags"], 1);
    // a create that has not seen the newest text is refused and writes nothing
    r.set(did, json!({"kind": "character"})).await;
    let before = r.entities();
    let (st, v) = r.call("POST", &format!("{P}/{did}/create"), Some(json!({"revs": {"name": 1, "summary": 1, "tags": 1, "kind": 1}}))).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["changed"], true);
    assert_eq!(r.entities(), before);
}

#[tokio::test]
async fn bad_values_are_refused_field_by_field_and_long_cyrillic_text_is_kept() {
    let r = rig("ent_limits").await;
    let did = r.new_draft().await;
    let long = "я".repeat(60_000);
    let note = "ж".repeat(60_000);
    r.set(did, json!({"body": long, "gm_note": note})).await;
    assert_eq!(r.draft(did).await["fields"]["body"]["v"].as_str().unwrap().chars().count(), 60_000);
    let (st, v) = r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {
        "name": {"v": "x".repeat(121), "rev": 0}, "kind": {"v": "spaceship", "rev": 0}, "template_id": {"v": 99999, "rev": 0},
        "relations": {"v": [{"to": "nobody"}], "rev": 0}, "visible": {"v": "true", "rev": 0}, "nonsense": {"v": 1, "rev": 0}, "folder": {"v": "Ports", "rev": 0}}}))).await;
    assert_eq!(st, 200, "{v}");
    for k in ["name", "kind", "template_id", "relations", "visible", "nonsense"] {
        assert!(v["errors"][k].is_string(), "{k}: {v}");
    }
    assert_eq!(v["saved"], json!({"folder": 1}));
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"step": "elsewhere"}))).await.0, 400);
    assert_eq!(r.call("POST", P, Some(json!({"idea": "x".repeat(4001)}))).await.0, 400);
}

/// Every field of the form, filled in
async fn full(r: &Rig, name: &str) -> i64 {
    let did = r.new_draft().await;
    let npc: i64 = r.count("SELECT id FROM entity_templates WHERE slug='npc-details'");
    r.set(did, json!({
        "name": name, "kind": "character", "subtype": "npc", "aliases": "The Anvil, Мара", "summary": "A smith who owes the guild.",
        "body": "## Forge\nShe works beside the Barracks.\n\n[gmonly]\nShe poisoned the well.\n[/gmonly]", "tags": "smith, #guild", "folder": "Ports/North",
        "template_id": npc, "fields": {"title": "Guild smith", "status": "Missing", "age": ""},
        "relations": [{"to_id": 501, "to": "Barracks", "type": "works at"}, {"to_id": 502, "to": "Hidden Vault", "type": "robbed"}],
        "gm_note": "Secretly the heir of the Vault.", "visible": false,
    })).await;
    did
}

#[tokio::test]
async fn create_puts_every_value_where_it_belongs_and_nothing_else() {
    let r = rig("ent_full").await;
    let did = full(&r, "Mara Voss").await;
    let before = r.entities();
    let (st, v) = r.create(did).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.entities(), before + 1);
    let id = v["entity_id"].as_i64().unwrap();
    assert_eq!(v["url"], format!("/entity/{id}"));
    let col = |c: &str| r.text(&format!("SELECT CAST(COALESCE({c},'') AS TEXT) FROM entities WHERE id={id}"));
    assert_eq!(col("name"), "Mara Voss");
    assert_eq!(col("kind"), "character");
    assert_eq!(col("subtype").to_lowercase(), "npc");
    assert_eq!(col("aliases"), "The Anvil, Мара");
    assert_eq!(col("summary"), "A smith who owes the guild.");
    assert_eq!(col("body"), "## Forge\nShe works beside the Barracks.\n\n[gmonly]\nShe poisoned the well.\n[/gmonly]", "nothing else goes into the body");
    assert_eq!(col("tags"), "smith, guild");
    assert_eq!(col("folder"), "Ports/North");
    assert_eq!(col("visible_to_players"), "0");
    assert_eq!(r.count(&format!("SELECT template_id FROM entities WHERE id={id}")), r.count("SELECT id FROM entity_templates WHERE slug='npc-details'"));
    assert_eq!(serde_json::from_str::<Value>(&col("custom_fields_json")).unwrap(), json!({"title": "Guild smith", "status": "Missing"}));
    assert_eq!(r.count(&format!("SELECT COUNT(*) FROM entity_relations WHERE source_id={id} AND ((target_id=501 AND relation='works at') OR (target_id=502 AND relation='robbed'))")), 2);
    assert_eq!(r.count(&format!("SELECT COUNT(*) FROM entity_notes WHERE entity_id={id}")), 1);
    assert_eq!(r.text(&format!("SELECT content FROM entity_notes WHERE entity_id={id} AND visible_to_players=0 AND author_id>0")), "Secretly the heir of the Vault.");
    // the draft is done: listed under Made here, and no longer editable
    let (_, list) = r.call("GET", P, None).await;
    assert_eq!(list["drafts"], json!([]));
    assert_eq!(list["made"][0]["name"], "Mara Voss");
    assert_eq!(r.draft(did).await["status"], "created");
    assert_eq!(r.call("POST", &format!("{P}/{did}"), Some(json!({"set": {"name": {"v": "Other", "rev": 1}}}))).await.0, 409);
    // without a GM note there is none
    let plain = r.simple("Plain Pete").await;
    let (st, v) = r.create(plain).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.count(&format!("SELECT COUNT(*) FROM entity_notes WHERE entity_id={}", v["entity_id"])), 0);
    assert_eq!(r.count(&format!("SELECT COUNT(*) FROM entities WHERE id={} AND template_id IS NULL AND body=''", v["entity_id"])), 1);
}

#[tokio::test]
async fn the_list_offers_the_worlds_kinds_templates_and_folders() {
    let r = rig("ent_list").await;
    r.db().execute("UPDATE worlds SET custom_kinds_json='[{\"id\":\"custom_ship\",\"label\":\"Ship\",\"icon\":\"S\"}]' WHERE id=1", []).unwrap();
    r.db().execute("UPDATE entities SET folder='Ports' WHERE id=501", []).unwrap();
    let (st, v) = r.call("GET", P, None).await;
    assert_eq!(st, 200, "{v}");
    let kinds = v["kinds"].as_array().unwrap();
    assert!(kinds.iter().any(|k| k["id"] == "custom_ship" && k["label"] == "Ship" && k["icon"] == "S"), "{v}");
    assert!(kinds.iter().any(|k| k["id"] == "character" && k["label"] == "Character"));
    assert!(v["templates"].as_array().unwrap().iter().any(|t| t["name"] == "NPC Details" && t["fields"][3]["options"][1] == "Dead"));
    assert_eq!(v["default_templates"]["character"], r.count("SELECT id FROM entity_templates WHERE slug='npc-details'"));
    assert_eq!(v["folders"], json!(["Ports"]));
    // a world's own kind makes an entity too
    let (_, d) = r.call("POST", P, Some(json!({"kind": "custom_ship", "idea": "a fast one"}))).await;
    let did = d["draft"]["id"].as_i64().unwrap();
    r.set(did, json!({"name": "Grey Gull"})).await;
    let (st, v) = r.create(did).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.text(&format!("SELECT kind FROM entities WHERE id={}", v["entity_id"])), "custom_ship");
}

#[tokio::test]
async fn the_chosen_template_is_the_one_used_and_fields_of_another_are_left_out() {
    let r = rig("ent_template").await;
    let stats = r.count("SELECT id FROM entity_templates WHERE slug='stat-block'");
    let did = r.simple("Brute").await;
    r.set(did, json!({"template_id": stats, "fields": {"health": "12", "speed": "slow", "title": "left over"}})).await;
    let d = r.draft(did).await;
    assert!(d["checks"]["warnings"].to_string().contains("another template"), "{d}");
    let (st, v) = r.create(did).await;
    assert_eq!(st, 200, "{v}");
    let id = v["entity_id"].as_i64().unwrap();
    assert_eq!(r.count(&format!("SELECT template_id FROM entities WHERE id={id}")), stats);
    let cf: Value = serde_json::from_str(&r.text(&format!("SELECT custom_fields_json FROM entities WHERE id={id}"))).unwrap();
    assert_eq!(cf, json!({"health": 12, "speed": "slow"}));
    assert_eq!(r.text(&format!("SELECT body FROM entities WHERE id={id}")), "");
}

#[tokio::test]
async fn name_and_kind_are_required_and_a_vanished_connection_is_reported_first() {
    let r = rig("ent_missing").await;
    let did = r.new_draft().await;
    let (st, v) = r.create(did).await;
    assert_eq!(st, 400, "{v}");
    assert_eq!(v["missing"], json!(["name", "kind"]));
    r.set(did, json!({"name": "Ilse", "kind": "character", "relations": [{"to_id": 501, "to": "Barracks", "type": "guards"}]})).await;
    r.db().execute("DELETE FROM entities WHERE id=501", []).unwrap();
    let before = r.entities();
    let (st, v) = r.create(did).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["gone_relations"][0]["to"], "Barracks");
    assert_eq!(r.entities(), before);
    assert_eq!(r.count("SELECT COUNT(*) FROM entity_notes"), 0, "not turned into a silent note");
}

#[tokio::test]
async fn two_creates_make_one_entity() {
    let r = rig("ent_twice").await;
    let did = r.simple("Twin").await;
    let revs = r.revs(did).await;
    let before = r.entities();
    let path = format!("{P}/{did}/create");
    let body = json!({"revs": revs});
    let (a, b, c) = tokio::join!(r.call("POST", &path, Some(body.clone())), r.call("POST", &path, Some(body.clone())), r.call("POST", &path, Some(body.clone())));
    for (st, v) in [&a, &b, &c] {
        assert_eq!(*st, 200, "{v}");
    }
    assert_eq!(a.1["entity_id"], b.1["entity_id"]);
    assert_eq!(a.1["entity_id"], c.1["entity_id"]);
    assert_eq!([&a, &b, &c].iter().filter(|x| x.1["replayed"] == false).count(), 1);
    // and once more, later
    let (st, v) = r.call("POST", &path, Some(body)).await;
    assert_eq!((st, v["entity_id"].clone()), (200, a.1["entity_id"].clone()), "{v}");
    assert_eq!(r.entities(), before + 1);
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_changes"), 1);
}

#[tokio::test]
async fn auto_apply_does_not_decide_visibility() {
    let r = rig("ent_auto").await;
    r.db().execute("UPDATE ai_projects SET instructions_json='{\"write_policy\":\"auto_apply\"}' WHERE id=11", []).unwrap();
    let hidden = r.simple("Quiet One").await;
    let (_, v) = r.create(hidden).await;
    assert_eq!(r.count(&format!("SELECT visible_to_players FROM entities WHERE id={}", v["entity_id"])), 0);
    let shown = r.simple("Loud One").await;
    r.set(shown, json!({"visible": true})).await;
    let (_, v) = r.create(shown).await;
    assert_eq!(r.count(&format!("SELECT visible_to_players FROM entities WHERE id={}", v["entity_id"])), 1);
}

#[tokio::test]
async fn a_sure_duplicate_is_asked_about_once() {
    let r = rig("ent_dupe").await;
    let did = r.simple("barracks").await;
    let d = r.draft(did).await;
    assert_eq!(d["checks"]["sure_duplicate"]["id"], 501, "{d}");
    let before = r.entities();
    let (st, v) = r.create(did).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(v["duplicate"]["name"], "Barracks");
    assert_eq!(r.entities(), before);
    let revs = r.revs(did).await;
    let (st, v) = r.call("POST", &format!("{P}/{did}/create"), Some(json!({"revs": revs, "allow_duplicate": true}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.entities(), before + 1);
}

#[tokio::test]
async fn undo_removes_the_entity_and_the_draft_can_create_again() {
    let r = rig("ent_undo").await;
    let did = full(&r, "Undo Me").await;
    let before = r.entities();
    let (_, first) = r.create(did).await;
    let (st, v) = r.undo(&first["change_id"]).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.entities(), before);
    assert_eq!(r.count("SELECT COUNT(*) FROM entity_notes"), 0);
    assert_eq!(r.count("SELECT COUNT(*) FROM entity_relations"), 0);
    let d = r.draft(did).await;
    assert_eq!((d["status"].clone(), d["step"].clone(), d["fields"]["gm_note"]["v"].clone()), (json!("open"), json!("form"), json!("Secretly the heir of the Vault.")));
    let (st, second) = r.create(did).await;
    assert_eq!(st, 200, "{second}");
    assert_eq!(second["replayed"], false);
    assert_ne!(second["change_id"], first["change_id"]);
    assert_eq!(r.entities(), before + 1);
}

#[tokio::test]
async fn undo_is_refused_once_the_entity_or_its_note_changed() {
    let r = rig("ent_undo_refused").await;
    let a = full(&r, "Edited Entity").await;
    let (_, va) = r.create(a).await;
    r.db().execute("UPDATE entities SET summary='changed', updated_at='2030-01-01 00:00:00' WHERE id=?1", [va["entity_id"].as_i64()]).unwrap();
    let (st, v) = r.undo(&va["change_id"]).await;
    assert_eq!(st, 409, "{v}");
    let b = r.simple("Noted Person").await;
    r.set(b, json!({"gm_note": "as written"})).await;
    let (st, vb) = r.create(b).await;
    assert_eq!(st, 200, "{vb}");
    r.db().execute("UPDATE entity_notes SET content='rewritten' WHERE entity_id=?1", [vb["entity_id"].as_i64()]).unwrap();
    let (st, v) = r.undo(&vb["change_id"]).await;
    assert_eq!(st, 409, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("note"), "{v}");
    assert_eq!(r.draft(b).await["status"], "created");
}

#[tokio::test]
async fn a_create_that_fails_writes_nothing_and_leaves_the_draft_open() {
    let r = rig("ent_fail").await;
    let did = full(&r, "Unlucky").await;
    r.db().execute_batch("CREATE TRIGGER no_notes BEFORE INSERT ON entity_notes BEGIN SELECT RAISE(ABORT, 'no'); END;").unwrap();
    let before = r.entities();
    let (st, v) = r.create(did).await;
    assert!(st >= 400, "{st} {v}");
    assert_eq!(r.entities(), before);
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_project_changes WHERE status='draft'"), 0);
    assert_eq!(r.draft(did).await["status"], "open");
    r.db().execute_batch("DROP TRIGGER no_notes").unwrap();
    let (st, v) = r.create(did).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.entities(), before + 1);
}

#[tokio::test]
async fn the_preview_as_a_player_holds_no_gm_text() {
    let r = rig("ent_preview").await;
    let did = full(&r, "Mara <b>Voss</b>").await;
    r.set(did, json!({"summary": "Smith. [gmonly]Traitor.[/gmonly]", "fields": {"title": "Smith [gmonly]and spy[/gmonly]"}})).await;
    let gm = r_preview(&r, did, false).await;
    for want in ["Mara &lt;b&gt;Voss&lt;/b&gt;", "Only you", "heir of the Vault", "poisoned the well", "Traitor", "and spy", "Hidden Vault", "The Anvil", "works at", "/entity/501"] {
        assert!(gm.contains(want), "{want} missing in {gm}");
    }
    let player = r_preview(&r, did, true).await;
    for secret in ["Only you", "heir of the Vault", "poisoned", "Traitor", "and spy", "Hidden Vault", "The Anvil", "/entity/502"] {
        assert!(!player.contains(secret), "{secret} leaked: {player}");
    }
    assert!(player.contains("Smith.") && player.contains("Barracks") && player.contains("Players cannot see this entity"), "{player}");
}

async fn r_preview(r: &Rig, did: i64, as_player: bool) -> String {
    let (st, v) = r.call("POST", &format!("{P}/{did}/preview"), Some(json!({"as_player": as_player}))).await;
    assert_eq!(st, 200, "{v}");
    v["html"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn drafts_are_limited_deleted_by_hand_and_go_with_their_project() {
    let r = rig("ent_delete").await;
    let made = r.simple("Stays").await;
    r.create(made).await;
    let mut ids = vec![];
    for _ in 0..50 {
        ids.push(r.new_draft().await);
    }
    let (st, v) = r.call("POST", P, Some(json!({}))).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_entity_drafts WHERE status='open'"), 50, "nothing is deleted by itself");
    let before = r.entities();
    assert_eq!(r.call("POST", &format!("{P}/{}/delete", ids[0]), Some(json!({}))).await.0, 200);
    assert_eq!(r.call("GET", &format!("{P}/{}", ids[0]), None).await.0, 404);
    assert_eq!(r.entities(), before);
    r.new_draft().await;
    let (st, v) = r.call("DELETE", "/api/ai/projects/11", None).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(r.count("SELECT COUNT(*) FROM ai_entity_drafts"), 0);
    assert_eq!(r.entities(), before);
}

#[tokio::test]
async fn a_chat_draft_keeps_its_gm_note_and_secrets_stay_in_the_body() {
    let r = rig("ent_chat_note").await;
    let (st, v) = r.call("POST", "/api/ai/projects/11/changes", Some(json!({"kind": "entity", "title": "t", "payload": {"name": "Chat Made", "kind": "character", "body": "Public.", "secrets": "Hidden bit.", "gm_note": "A note."}}))).await;
    assert_eq!(st, 200, "{v}");
    let cid = v["changes"][0]["id"].as_i64().unwrap();
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/apply"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    let id = r.count("SELECT id FROM entities WHERE name='Chat Made'");
    assert_eq!(r.text(&format!("SELECT body FROM entities WHERE id={id}")), "Public.\n\n[gmonly]\nHidden bit.\n[/gmonly]");
    assert_eq!(r.text(&format!("SELECT content FROM entity_notes WHERE entity_id={id}")), "A note.");
    let (st, v) = r.call("POST", &format!("/api/ai/projects/11/changes/{cid}/undo"), Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
}
