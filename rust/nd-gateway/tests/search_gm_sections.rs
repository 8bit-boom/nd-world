mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn gm_search_finds_facts_maps_and_random_tables_but_players_do_not() {
    let t = common::start("search_gm.db").await;
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("INSERT INTO facts (world_id, content, visible_to_players, created_at, updated_at) VALUES (1, 'The zorbleflax is hidden under the keep.', 1, '2026-12-03 10:00:00.000000', '2026-12-03 10:00:00.000000')", []).unwrap();
        db.execute("INSERT INTO schematics (world_id, name, slug, description, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json) VALUES (1, 'Sunken Vault', 'sunken-vault-zb', 'Home of the zorbleflax', 0, 800, 600, 'dark', '[]', 'square', '{}')", []).unwrap();
        db.execute("INSERT INTO random_tables (world_id,name,slug,category,description,entries_json,is_builtin,created_at,updated_at) VALUES (1,'Zorbleflax encounters','zorbleflax-enc','x','d','[]',0,'2026-12-03','2026-12-03')", []).unwrap();
    }
    let (status, _, body) = common::send(&t.app, "GET", "/search?q=zorbleflax", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("/facts#fact-view-"), "{body}");
    assert!(body.contains("/maps/schematic/sunken-vault-zb"));
    assert!(body.contains("/tables/"));
    common::add_user(&t, 50, "p@example.test", "player");
    let cookie = common::login(&t, "p@example.test", "pw-p@example.test").await;
    let (status, _, body) = common::send(&t.app, "GET", "/search?q=zorbleflax", &cookie, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("/facts#fact-view-"));
    assert!(!body.contains("/maps/schematic/"));
    assert!(!body.contains("/tables/"));
}
