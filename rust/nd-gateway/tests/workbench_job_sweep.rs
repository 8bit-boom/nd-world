mod common;

#[tokio::test]
async fn a_restart_closes_workbench_agent_audit_and_media_jobs() {
    let t = common::start("sweep.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        for (playbook, status) in [("agent", "running"), ("deep_audit", "running"), ("media_read", "running"), ("summary", "pending")] {
            db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 1, ?1, ?2)", [playbook, status]).unwrap();
        }
        let state = serde_json::json!({
            "goal": "Saved agent",
            "state": {"messages":[],"log":[],"staged":[],"applied":[],"made":[],"cites":[],"seen":[],"source_labels":[],"step":2,"asks":0},
        });
        db.execute("INSERT INTO ai_project_jobs (id, world_id, project_id, playbook, status, result_json) VALUES (99, 1, 1, 'agent', 'running', ?1)", [state.to_string()]).unwrap();
    }
    nd_gateway::startup::sweep_interrupted(&t.cfg);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let row = |playbook: &str| -> (String, String) {
        db.query_row("SELECT status, error FROM ai_project_jobs WHERE playbook = ?1", [playbook], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    };
    for playbook in ["agent", "deep_audit", "media_read"] {
        let (status, error) = row(playbook);
        assert_eq!(status, "error", "{playbook}");
        assert!(error.contains("server restart"), "{error}");
    }
    assert_eq!(row("summary").0, "pending");
    let saved: (String, String) = db.query_row("SELECT status,error FROM ai_project_jobs WHERE id=99", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(saved.0, "interrupted", "an Agent with a saved state is resumable");
    assert!(saved.1.contains("resum"));
}

#[tokio::test]
async fn a_safe_agent_checkpoint_is_auto_resumed_once() {
    let t = common::start("sweep-resume.db").await;
    let state = serde_json::json!({
        "goal": "Saved agent",
        "total": 6,
        "state": {
            "messages":[],"log":[],"staged":[],"applied":[],"made":[],"cites":[],"seen":[],"source_labels":[],
            "step":2,"asks":0
        },
    });
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id,world_id,name,notes,created_at,updated_at) VALUES (11,1,'P','','1','1')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (id,world_id,project_id,playbook,status,result_json) VALUES (44,1,11,'agent','interrupted',?1)", [state.to_string()]).unwrap();
    drop(db);

    assert_eq!(nd_gateway::world_workbench::resume_interrupted_jobs(&t.cfg), 1);
    assert_eq!(nd_gateway::world_workbench::resume_interrupted_jobs(&t.cfg), 0);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let count: i64 = db.query_row("SELECT n FROM shared_state WHERE key='wb-auto-resume:44'", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn an_agent_stopped_before_an_uncertain_write_waits_for_gm_confirmation() {
    let t = common::start("sweep-confirm.db").await;
    let state = serde_json::json!({
        "goal": "Saved agent",
        "total": 6,
        "state": {
            "messages":[],"log":[],"staged":[],"applied":[],"made":[],"cites":[],"seen":[],"source_labels":[],
            "step":2,"asks":0,"pending_action":{"step":3,"action":"stage","args":{"operation_id":"agent-55-3"}}
        },
    });
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    db.execute("INSERT INTO ai_projects (id,world_id,name,notes,created_at,updated_at) VALUES (11,1,'P','','1','1')", []).unwrap();
    db.execute("INSERT INTO ai_project_jobs (id,world_id,project_id,playbook,status,result_json) VALUES (55,1,11,'agent','interrupted',?1)", [state.to_string()]).unwrap();
    drop(db);

    assert_eq!(nd_gateway::world_workbench::resume_interrupted_jobs(&t.cfg), 0);
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let (status, error): (String, String) = db.query_row("SELECT status,error FROM ai_project_jobs WHERE id=55", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(status, "interrupted");
    assert!(error.contains("Continue this job"), "{error}");
    drop(db);

    let (status, _, body) = common::send(&t.app, "POST", "/api/ai/projects/11/jobs/55/restart", &t.gm, Some(serde_json::json!({})), &[]).await;
    assert_eq!(status.as_u16(), 200, "{body}");
}
