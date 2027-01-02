//! World Workbench project evidence: GM-only live-world and project-file sources.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

mod common;

async fn call(
    app: &axum::Router,
    method: &str,
    path: &str,
    cookie: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if !cookie.is_empty() {
        req = req.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(
            req.body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(serde_json::to_vec(&body).unwrap())
            })
            .unwrap(),
        )
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));
    (parts.status, json)
}

#[tokio::test]
async fn the_gm_manages_project_evidence() {
    let common::TestApp { app, cfg, dir, gm } = common::start_with("workbench.db", &["login", "pages", "writes", "ai", "auth"], "isolated-workbench-key").await;
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute(
        "INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'Northern Campaign', 'Keep the tone bleak', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (701, 1, 'location', 'Ironhold Vault', 'A dwarven bank', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    drop(db);

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let player = format!(
        "session={}",
        nd_gateway::session::sign(
            r#"{"user_id":50,"session_version":0}"#,
            "isolated-workbench-key",
            now
        )
    );

    let (status, _) = call(
        &app,
        "GET",
        "/api/ai/projects/11/sources",
        &player,
        Value::Null,
    )
    .await;
    assert!(
        matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED),
        "{status}"
    );

    let (status, result) = call(
        &app,
        "POST",
        "/api/ai/projects/11/sources",
        &gm,
        json!({"kind":"entity","ref":"701","pinned":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["sources"][0]["title"], "Ironhold Vault");
    assert_eq!(result["sources"][0]["pinned"], true);
    let sid = result["sources"][0]["id"].as_i64().unwrap();

    let (status, refreshed) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/sources/{sid}"),
        &gm,
        json!({"refresh":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");
    assert_eq!(refreshed["sources"][0]["status"], "live");
    assert!(!refreshed["sources"][0]["hash"]
        .as_str()
        .unwrap_or("")
        .is_empty());

    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/sources/{sid}"),
        &gm,
        json!({"included":false,"title":"Vault canon"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, result) = call(&app, "GET", "/api/ai/projects/11/sources", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["sources"][0]["included"], false);
    assert_eq!(result["sources"][0]["title"], "Vault canon");

    let (status, conflict_draft) = call(
        &app,
        "POST",
        "/api/ai/projects/11/changes",
        &gm,
        json!({
            "operation_id":"conflict-ironhold",
            "kind":"entity","action":"update","ref":"701","title":"Rename Ironhold",
            "payload":{"name":"Ironhold Crown"}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{conflict_draft}");
    let conflict_id = conflict_draft["changes"][0]["id"].as_i64().unwrap();
    let db = rusqlite::Connection::open(dir.path().join("workbench.db")).unwrap();
    db.execute(
        "UPDATE entities SET name='Renamed outside the draft' WHERE id=701",
        [],
    )
    .unwrap();
    drop(db);
    let (status, conflict) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/changes/{conflict_id}/apply"),
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");

    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/sources/{sid}/delete"),
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, result) = call(&app, "GET", "/api/ai/projects/11/sources", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    // only the built-in world groups are left (they cannot be removed)
    assert!(result["sources"].as_array().unwrap().iter().all(|s| s["kind"] == "world"));

    let (status, draft) = call(&app, "POST", "/api/ai/projects/11/changes", &gm, json!({
        "operation_id":"draft-northern-npc",
        "kind":"entity",
        "action":"create",
        "title":"Create Warden Rusk",
        "payload":{"kind":"npc","name":"Warden Rusk","summary":"A stern border warden","body":"Keeps the northern gate.","visible_to_players":false}
    })).await;
    assert_eq!(status, StatusCode::OK, "{draft}");
    let cid = draft["changes"][0]["id"].as_i64().unwrap();

    let (status, replay) = call(
        &app,
        "POST",
        "/api/ai/projects/11/changes",
        &gm,
        json!({
            "operation_id":"draft-northern-npc",
            "kind":"entity",
            "action":"create",
            "title":"Duplicate replay",
            "payload":{"kind":"npc","name":"Duplicate Warden"}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(replay.get("replayed").is_some());

    let (status, applied) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/changes/{cid}/apply"),
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let change = applied["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_i64() == Some(cid))
        .unwrap();
    assert_eq!(change["status"], "applied");
    assert!(!change["result_ref"].as_str().unwrap_or("").is_empty());

    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/changes/{cid}/undo"),
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, playbooks) = call(
        &app,
        "GET",
        "/api/ai/projects/11/playbooks",
        &gm,
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(playbooks["playbooks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "prepare_session"));

    let (status, jobs) = call(
        &app,
        "POST",
        "/api/ai/projects/11/playbooks/prepare_session/run",
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{jobs}");
    assert!(["pending", "generating", "done", "error"]
        .contains(&jobs["jobs"][0]["status"].as_str().unwrap_or("")));
    assert!(!jobs["jobs"][0]["plan"].as_array().unwrap().is_empty());

    let (status, media) = call(&app, "POST", "/api/ai/projects/11/media", &gm, json!({
        "kind":"image","title":"Warden portrait","prompt":"A grim northern warden","source_ref":"701","visible_to_players":false
    })).await;
    assert_eq!(status, StatusCode::OK, "{media}");
    assert_eq!(media["media"][0]["kind"], "image");

    let mid = media["media"][0]["id"].as_i64().unwrap();
    let (status, attached) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/media/{mid}/attach"),
        &gm,
        json!({"kind":"entity","ref":"701"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{attached}");
    let (status, regenerated) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/media/{mid}/regenerate"),
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{regenerated}");

    let (status, _) = call(
        &app,
        "POST",
        &format!("/api/ai/projects/11/media/{mid}/delete"),
        &gm,
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, media) = call(&app, "POST", "/api/ai/projects/11/media", &gm, json!({
        "kind":"video","title":"Vault opening","prompt":"A cutscene of the vault opening","seconds":5,"size":"1280x720"
    })).await;
    assert_eq!(status, StatusCode::OK, "{media}");
    assert_eq!(media["media"][0]["kind"], "video");
    assert!(["needs_verified_backend", "queued"]
        .contains(&media["media"][0]["status"].as_str().unwrap_or("")));

    let (status, evidence) = call(
        &app,
        "POST",
        "/api/ai/projects/11/evidence",
        &gm,
        json!({"query":"Ironhold vault","limit":8}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{evidence}");
    assert!(
        evidence["matches"].as_array().unwrap().is_empty()
            || !evidence["citations"].as_array().unwrap().is_empty()
    );

    let (status, artifact) = call(&app, "POST", "/api/ai/projects/11/artifacts", &gm, json!({
        "kind":"report","title":"Northern findings","body":"The vault is canon.","citations":[{"id":"S1","source_id":1}]
    })).await;
    assert_eq!(status, StatusCode::OK, "{artifact}");
    assert!(artifact["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["title"] == "Northern findings"));

    let (status, audit) = call(&app, "POST", "/api/ai/projects/11/audit", &gm, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{audit}");
    assert!(audit["findings"].is_array());

    let (status, tools) = call(&app, "GET", "/api/ai/projects/11/tools", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{tools}");
    assert!(tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|tool| tool["name"] == "search_entities"));

    let (status, refreshed) =
        call(&app, "POST", "/api/ai/projects/11/refresh", &gm, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{refreshed}");

    let (status, tool) = call(
        &app,
        "POST",
        "/api/ai/projects/11/tools/search_entities/run",
        &gm,
        json!({"query":"Ironhold","operation_id":"read-1","limit":10}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{tool}");
    assert_eq!(tool["operation_id"], "read-1");

    let (status, player_evidence) = call(
        &app,
        "POST",
        "/api/ai/projects/11/player-evidence-preview",
        &gm,
        json!({"player_id":50,"query":"Ironhold","limit":8}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{player_evidence}");
    assert!(player_evidence["matches"].is_array());

    let (status, plan) = call(
        &app,
        "POST",
        "/api/ai/projects/11/plan",
        &gm,
        json!({"goal":"Audit northern factions","mode":"continuity_sweep"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["approved"], false);

    let (status, executed) = call(
        &app,
        "POST",
        "/api/ai/projects/11/plan/execute",
        &gm,
        json!({"approved":true,"goal":"northern factions"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{executed}");
    assert_eq!(executed["writes"].as_array().unwrap().len(), 0);

    let (status, schedule) = call(
        &app,
        "POST",
        "/api/ai/projects/11/schedule",
        &gm,
        json!({"enabled":true,"mode":"audit","interval_hours":24,"run_now":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{schedule}");
    assert_eq!(schedule["enabled"], true);

    let db = rusqlite::Connection::open(dir.path().join("workbench.db")).unwrap();
    db.execute(
        "UPDATE ai_project_schedules SET next_run_at=?1 WHERE project_id=11",
        rusqlite::params![1],
    )
    .unwrap();
    drop(db);
    nd_gateway::world_workbench::run_due_schedules(&cfg);
    let db = rusqlite::Connection::open(dir.path().join("workbench.db")).unwrap();
    let last: i64 = db
        .query_row(
            "SELECT last_run_at FROM ai_project_schedules WHERE project_id=11",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(last > 0);
}

#[tokio::test]
async fn project_list_says_what_needs_attention() {
    let t = common::start_with("workbench-attention.db", &["login", "pages", "ai", "auth"], "isolated-attention-key").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (11, 1, 'Northern Campaign', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO ai_project_changes (world_id, project_id, kind, status) VALUES (1, 11, 'entity', 'draft')", []).unwrap();
    db.execute("INSERT INTO ai_project_changes (world_id, project_id, kind, status) VALUES (1, 11, 'rule', 'error')", []).unwrap();
    db.execute("INSERT INTO ai_project_changes (world_id, project_id, kind, status) VALUES (1, 11, 'quest', 'applied')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 11, 'agent', 'running')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 11, 'audit', 'done')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 11, 'style_guide', 'running')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 11, 'entity_step', 'pending')", []).unwrap();
    db.execute("INSERT INTO chat_jobs (id, world_id, created_by_user_id, prompt, messages_json, system, model, options_json, status, created_at, updated_at) VALUES (51, 1, 1, '', '[]', '', '', '{}', 'done', 1, 1)", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status, result_json) VALUES (1, 11, 'prepare_session', 'pending', '{\"chat_job_id\":51}')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status, result_json) VALUES (1, 11, 'agent', 'waiting', 'not-json')", []).unwrap();
    db.execute("INSERT INTO ai_asks (world_id, origin, project_id, chat_id, status, questions_json, created_at) VALUES (1, 'turn', 11, 0, 'waiting', '{\"questions\":[]}', 1)", []).unwrap();
    db.execute("INSERT INTO ai_asks (world_id, origin, project_id, chat_id, status, questions_json, created_at) VALUES (1, 'turn', 11, 0, 'answered', '{\"questions\":[]}', 2)", []).unwrap();
    drop(db);

    let (status, list) = call(&t.app, "GET", "/api/ai/projects", &t.gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    let project = list["projects"].as_array().unwrap().iter().find(|p| p["id"] == 11).unwrap();
    assert_eq!(project["attention"], json!({"drafts": 2, "jobs": 4, "asks": 1, "findings": 0}), "{list}");
    let (status, jobs) = call(&t.app, "GET", "/api/ai/projects/11/jobs", &t.gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{jobs}");
    assert_eq!(jobs["active_jobs"], 4, "{jobs}");
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 4, "display filters remain separate from the active count");
    let (status, asks) = call(&t.app, "GET", "/api/ai/asks", &t.gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{asks}");
    assert_eq!(asks["attention"]["11"], json!({"asks": 1, "url": "/workbench?project=11&chat=0#chat"}), "{asks}");
}

#[tokio::test]
async fn a_refresh_that_changes_the_text_drops_the_old_chunk_rows() {
    let t = common::start("chunks.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (12, 1, 'Mills', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (801, 1, 'location', 'Salt Mill', 'A mill that grinds salt', 1, '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    let chunks = |sid: i64| -> Vec<String> {
        let mut st = db.prepare("SELECT text FROM ai_project_source_chunks WHERE source_id=?1 AND project_id=12 AND world_id=1").unwrap();
        st.query_map([sid], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect()
    };

    let (status, added) = call(&t.app, "POST", "/api/ai/projects/12/sources", &t.gm, json!({"kind":"entity","ref":"801"})).await;
    assert_eq!(status, StatusCode::OK, "{added}");
    let sid = added["sources"].as_array().unwrap().iter().find(|s| s["kind"] == "entity").unwrap()["id"].as_i64().unwrap();
    let (status, _) = call(&t.app, "POST", "/api/ai/projects/12/evidence", &t.gm, json!({"query":"salt mill"})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(chunks(sid).iter().any(|c| c.contains("grinds salt")), "the first search writes the chunk rows");

    db.execute("UPDATE entities SET summary='A mill that now grinds quartz' WHERE id=801", []).unwrap();
    let (status, _) = call(&t.app, "POST", &format!("/api/ai/projects/12/sources/{sid}"), &t.gm, json!({"refresh":true})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(chunks(sid).is_empty(), "a refresh that changed the text drops the old chunks");

    let (status, _) = call(&t.app, "POST", "/api/ai/projects/12/evidence", &t.gm, json!({"query":"quartz"})).await;
    assert_eq!(status, StatusCode::OK);
    let after = chunks(sid);
    assert!(!after.is_empty() && after.iter().all(|c| c.contains("quartz") && !c.contains("grinds salt")), "{after:?}");

    // a refresh that changes nothing keeps them
    let (status, _) = call(&t.app, "POST", &format!("/api/ai/projects/12/sources/{sid}"), &t.gm, json!({"refresh":true})).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!chunks(sid).is_empty());
}

/// A request as the GM, answered as (status, parsed body).
async fn gmcall(app: &axum::Router, cookie: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let (status, _, text) = common::send(app, method, path, cookie, body, &[]).await;
    (status.as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// A stat block kept in custom fields is the world's own format. The Workbench used to read only name,
/// summary and body, so it could neither see one nor copy its scale (plan §1.2, B3).
#[tokio::test]
async fn get_entity_and_the_corpus_carry_the_stat_block_fields() {
    let t = common::start("statfields.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (14, 1, 'Stat review', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute(
        "INSERT INTO entity_templates (world_id, name, slug, kind, description, is_builtin, fields_json) VALUES (NULL, 'Stat Block Test', 'stat-block-test', NULL, '', 1, ?1)",
        rusqlite::params![r#"[{"id":"health","label":"Health / HP","type":"number","section":"Stat Block"},{"id":"armor","label":"Armor","type":"number","section":"Stat Block"},{"id":"abilities","label":"Abilities","type":"list","section":"Stat Block","item_fields":[{"id":"name","label":"Name","type":"text"},{"id":"effect","label":"Effect","type":"textarea"}]}]"#.to_string()],
    ).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='stat-block-test'", [], |r| r.get(0)).unwrap();
    db.execute(
        "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (711, 1, 'creature', 'Cistern Widow', 'A big spider', 'It waits under the pier.', 1, ?1, '{\"health\":\"18\",\"armor\":\"2\",\"abilities\":[{\"name\":\"Web shot\",\"effect\":\"restrains\"}]}', '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
        rusqlite::params![tpl],
    ).unwrap();
    drop(db);

    let (status, body) = gmcall(&t.app, &t.gm, "POST", "/api/ai/projects/14/tools/get_entity/run", Some(json!({"entity_id": 711}))).await;
    assert_eq!(status, 200, "{body}");
    let entity = body["entity"].clone();
    assert_eq!(entity["template"], "Stat Block Test");
    let fields = entity["fields_text"].as_str().unwrap_or("");
    assert!(fields.contains("Health / HP: 18") && fields.contains("Armor: 2") && fields.contains("- Web shot — restrains"), "{fields}");
    assert!(entity.get("custom_fields_json").is_none(), "the raw blob is not handed out");

    let (status, ev) = gmcall(&t.app, &t.gm, "POST", "/api/ai/projects/14/evidence", Some(json!({"query": "health 18 armor spider"}))).await;
    assert_eq!(status, 200, "{ev}");
    let hits: Vec<&str> = ev.get("matches").and_then(Value::as_array).map(|a| a.iter().filter_map(|m| m["excerpt"].as_str()).collect()).unwrap_or_default();
    assert!(hits.iter().any(|h| h.contains("Health / HP: 18")), "the stat block is searchable: {hits:?}");
}

/// The player preview keeps its promise: what a player may see, and never a field value.
#[tokio::test]
async fn the_player_preview_never_carries_custom_fields() {
    let t = common::start("statfields_player.db").await;
    common::add_user(&t, 61, "pv@example.test", "player");
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id, world_id, name, notes, created_at, updated_at) VALUES (15, 1, 'Preview', '', '2026-12-02 10:00:00', '2026-12-02 10:00:00')", []).unwrap();
    db.execute(
        "INSERT INTO entity_templates (world_id, name, slug, kind, description, is_builtin, fields_json) VALUES (NULL, 'Secret Stat Block', 'secret-stat-block', NULL, '', 1, '[{\"id\":\"weakness\",\"label\":\"Weakness\",\"type\":\"text\",\"section\":\"Stat Block\"}]')",
        [],
    ).unwrap();
    let tpl: i64 = db.query_row("SELECT id FROM entity_templates WHERE slug='secret-stat-block'", [], |r| r.get(0)).unwrap();
    db.execute(
        "INSERT INTO entities (id, world_id, kind, name, summary, body, visible_to_players, template_id, custom_fields_json, created_at, updated_at) VALUES (712, 1, 'creature', 'Pier Lurker', 'It waits in the water', 'A skinny thing with a health of 9 words.', 1, ?1, '{\"weakness\":\"salt water, the widow fears it\"}', '2026-12-02 10:00:00', '2026-12-02 10:00:00')",
        rusqlite::params![tpl],
    ).unwrap();
    drop(db);

    let (status, ev) = gmcall(&t.app, &t.gm, "POST", "/api/ai/projects/15/player-evidence-preview", Some(json!({"player_id": 61, "query": "weakness salt water fears"}))).await;
    assert_eq!(status, 200, "{ev}");
    let text = ev.to_string();
    assert!(!text.contains("salt water, the widow fears"), "a field value never reaches a player preview: {text}");
    assert!(!text.contains("Weakness"), "{text}");
}
