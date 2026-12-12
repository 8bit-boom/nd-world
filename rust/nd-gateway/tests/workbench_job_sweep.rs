mod common;

#[tokio::test]
async fn a_restart_closes_workbench_agent_audit_and_media_jobs() {
    let t = common::start("sweep.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        for (playbook, status) in [("agent", "running"), ("deep_audit", "running"), ("media_read", "running"), ("summary", "pending")] {
            db.execute("INSERT INTO ai_project_jobs (world_id, project_id, playbook, status) VALUES (1, 1, ?1, ?2)", [playbook, status]).unwrap();
        }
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
}
