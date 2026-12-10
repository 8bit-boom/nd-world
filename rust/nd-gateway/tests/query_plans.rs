//! Hot lookups must use an index: the old Python query-plan guard, rebuilt on the Rust schema.
mod common;
use common::*;

#[tokio::test]
async fn hot_queries_do_not_scan_whole_tables() {
    let t = start("q.db").await;
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let cases = [
        ("schematics", "SELECT * FROM main.schematics WHERE image_url = '/uploads/schematics/x.webp'"),
        ("entity_links", "SELECT source_id FROM main.entity_links WHERE target_id = 1"),
        ("entity_player_access", "SELECT entity_id FROM main.entity_player_access WHERE user_id = 1"),
        ("api_tokens", "SELECT u.id FROM main.api_tokens t JOIN main.users u ON u.id = t.user_id WHERE t.token_hash = 'x'"),
        ("world_memberships", "SELECT m.role FROM main.world_memberships m JOIN main.worlds w ON w.id = m.world_id WHERE m.user_id = 1"),
        ("ai_project_source_chunks", "SELECT COUNT(*) FROM main.ai_project_source_chunks WHERE source_id = 1 AND world_id = 1 AND project_id = 1"),
    ];
    for (table, sql) in cases {
        let mut st = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let details: Vec<String> = st.query_map([], |r| r.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect();
        let bad: Vec<&String> = details.iter().filter(|d| d.starts_with(&format!("SCAN {table}")) || d.starts_with(&format!("SCAN main.{table}"))).collect();
        assert!(bad.is_empty(), "{sql}\nfull scan of {table}: {details:?}");
    }
}
