use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

async fn request(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Vec<u8>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let response = app.clone().oneshot(Request::builder()
        .method(method).uri(path)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body)).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, parts.headers, to_bytes(body, 1024 * 1024).await.unwrap().to_vec())
}

#[tokio::test]
async fn fixed_schematic_interactions_replay_stale_and_audit() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    let cfg = nd_gateway::Config {
        listen: "127.0.0.1:8000".into(),
        static_dir: repo.join("static"),
        templates_dir: repo.join("assets/templates"),
        accel_root: dir.path().to_path_buf(),
        db_path: dir.path().join("test.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"]
            .iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-test-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let (status, headers, _) = request(&app, "POST", "/api/login", "", br#"{"email":"gm@example.test","password":"isolated-test-password"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK);
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap();

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute_batch(
        r#"UPDATE schematics SET is_html=0, html_file=NULL,
            elements_json='[{"type":"rect","id":"box-a","x":10,"y":20,"w":30,"h":30,"breakable":true,"visible_to_players":true}]',
            walls_json='[{"id":"door-a","pts":[[0,0],[50,0]],"kind":"door","state":"closed","breakable":true}]',
            fog_json='{"enabled":false,"range":0,"epoch":0,"darkness":0,"personal":2,"strict":false}',
            scene_rev=0
            WHERE slug='city-of-hue';"#,
    ).unwrap();
    drop(db);

    let (status, _, body) = request(&app, "POST", "/maps/schematic/city-of-hue/door", cookie,
        br#"{"wall_id":"door-a","state":"open","scene_rev":0,"operation_id":"door-op-1"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let answer: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(answer["state"], "open");
    assert_eq!(answer["scene_rev"], 1);

    let (status, _, replay) = request(&app, "POST", "/maps/schematic/city-of-hue/door", cookie,
        br#"{"wall_id":"door-a","state":"open","scene_rev":1,"operation_id":"door-op-1"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&replay));
    assert_eq!(serde_json::from_slice::<Value>(&replay).unwrap(), answer);

    let (status, _, stale) = request(&app, "POST", "/maps/schematic/city-of-hue/door", cookie,
        br#"{"wall_id":"door-a","state":"closed","scene_rev":0,"operation_id":"door-op-2"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{}", String::from_utf8_lossy(&stale));
    let stale: Value = serde_json::from_slice(&stale).unwrap();
    assert_eq!(stale["scene_rev"], 1);

    let (status, _, body) = request(&app, "POST", "/maps/schematic/city-of-hue/break", cookie,
        br#"{"kind":"wall","wall_id":"door-a","scene_rev":1,"operation_id":"break-op-1"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let (status, _, replay) = request(&app, "POST", "/maps/schematic/city-of-hue/break", cookie,
        br#"{"kind":"wall","wall_id":"door-a","scene_rev":1,"operation_id":"break-op-1"}"#.to_vec()).await;
    assert_eq!(status, StatusCode::OK);

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let walls: String = db.query_row("SELECT walls_json FROM schematics WHERE slug='city-of-hue'", [], |r| r.get(0)).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&walls).unwrap()[0]["state"], "broken");
    let (status, _, _) = request(&app, "GET", "/api/maps/schematic/city-of-hue/interactions", &cookie, vec![]).await;
    assert_eq!(status, StatusCode::OK);
}
