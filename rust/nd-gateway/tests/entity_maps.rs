//! Locations and their maps: the GM links a Location to a map, a battle map or a Map Maker project (floor); each side shows
//! the other, hidden from players until switched on, and only for things a player may open.
use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Value) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(path).header(header::CONTENT_TYPE, "application/json");
    if !cookie.is_empty() {
        req = req.header(header::COOKIE, cookie);
    }
    let body = if body.is_null() { Body::empty() } else { Body::from(serde_json::to_vec(&body).unwrap()) };
    let response = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1024 * 1024).await.unwrap();
    (parts.status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn page(app: &axum::Router, path: &str, cookie: &str) -> (StatusCode, String) {
    let req = Request::builder().method("GET").uri(path).header(header::COOKIE, cookie).body(Body::empty()).unwrap();
    let response = app.clone().oneshot(req).await.unwrap();
    let (parts, body) = response.into_parts();
    (parts.status, String::from_utf8_lossy(&to_bytes(body, 4 * 1024 * 1024).await.unwrap()).to_string())
}

fn titles(v: &Value) -> Vec<String> {
    v["links"].as_array().unwrap().iter().map(|l| l["title"].as_str().unwrap().to_string()).collect()
}

#[tokio::test]
async fn locations_and_maps_know_each_other() {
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
        db_path: dir.path().join("links.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "dice_roll", "live", "pages", "writes", "ai", "mcp", "fans", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some("isolated-links-key".into()),
    };
    nd_gateway::startup::init_db(&cfg);
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    db.execute("INSERT INTO users (id, email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (50, 'p@example.test', 'x', 'Pia', 0, 0, 0)", []).unwrap();
    db.execute("INSERT INTO world_memberships (world_id, user_id, role) VALUES (1, 50, 'player')", []).unwrap();
    for (id, kind, name, vis) in [(701, "location", "Tavern", 1), (702, "location", "Dungeon", 0), (703, "item", "Sword", 1)] {
        db.execute("INSERT INTO entities (id, world_id, kind, name, visible_to_players, created_at, updated_at) VALUES (?1, 1, ?2, ?3, ?4, '2026-11-29 10:00:00.000000', '2026-11-29 10:00:00.000000')", rusqlite::params![id, kind, name, vis]).unwrap();
    }
    db.execute("INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json)
                VALUES (1, 'Tavern floor', 'tavern-floor', 0, 800, 600, 'dark', '[]', 'square', '{}')", []).unwrap();
    drop(db);
    // a drawn map and a Map Maker project with two floors
    std::fs::create_dir_all(dir.path().join("maps")).unwrap();
    std::fs::write(dir.path().join("maps/city.json"), r#"{"world_id":1,"name":"The City"}"#).unwrap();
    std::fs::create_dir_all(dir.path().join("cartographer/data/doc_inn")).unwrap();
    std::fs::write(dir.path().join("cartographer/data/doc_inn/manifest.json"),
        r#"{"id":"doc_inn","name":"Inn project","floors":[{"id":"f1","name":"Cellar"},{"id":"f2","name":"Upstairs"}]}"#).unwrap();

    let app = nd_gateway::router(std::sync::Arc::new(cfg.clone()));
    let login = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"email":"gm@example.test","password":"isolated-test-password"}"#)).unwrap();
    let gm = app.clone().oneshot(login).await.unwrap().headers().get(header::SET_COOKIE).unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let player = format!("session={}", nd_gateway::session::sign(r#"{"user_id":50,"session_version":0}"#, "isolated-links-key", now));

    // What can be linked.
    let (status, choices) = call(&app, "GET", "/api/map-links/choices", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{choices}");
    assert_eq!(choices["maps"][0]["name"], "The City");
    assert!(choices["schematics"].as_array().unwrap().iter().any(|s| s["ref"] == "tavern-floor"));
    assert_eq!(choices["projects"][0]["floors"][1]["name"], "Upstairs");
    let locations: Vec<&str> = choices["locations"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(locations, ["Dungeon", "Tavern"], "only Locations, not the Sword");
    let (status, _) = call(&app, "GET", "/api/map-links/choices", &player, Value::Null).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{status}");

    // The GM links the Tavern; nothing is shown to players until it is switched on.
    let link = |kind: &str, r: &str, floor: &str, visible: bool| json!({"kind": kind, "ref": r, "floor": floor, "visible": visible});
    let (status, out) = call(&app, "POST", "/api/entities/701/maps", &gm, link("schematic", "tavern-floor", "", false)).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(titles(&out), ["Tavern floor"]);
    assert_eq!(out["links"][0]["url"], "/maps/schematic/tavern-floor", "the GM opens the editor");
    let (_, seen) = call(&app, "GET", "/api/entities/701/maps", &player, Value::Null).await;
    assert!(titles(&seen).is_empty(), "hidden until switched on: {seen}");
    let (_, out) = call(&app, "POST", "/api/entities/701/maps", &gm, link("schematic", "tavern-floor", "", true)).await;
    assert_eq!(out["links"][0]["visible"], true);
    let (_, seen) = call(&app, "GET", "/api/entities/701/maps", &player, Value::Null).await;
    assert_eq!(titles(&seen), ["Tavern floor"]);
    assert_eq!(seen["links"][0]["url"], "/maps/schematic/tavern-floor/view", "a player opens the live view");

    // A drawn map, and a Map Maker floor (GM only: the studio is not for players).
    call(&app, "POST", "/api/entities/701/maps", &gm, link("map", "city", "", true)).await;
    let (_, out) = call(&app, "POST", "/api/entities/701/maps", &gm, json!({"kind": "project", "ref": "doc_inn", "floor": "f1", "label": "", "visible": true})).await;
    assert!(titles(&out).contains(&"Inn project - Cellar".to_string()), "{out}");
    let (_, seen) = call(&app, "GET", "/api/entities/701/maps", &player, Value::Null).await;
    assert_eq!(titles(&seen), ["The City", "Tavern floor"], "the studio link is the GM's alone: {seen}");
    assert_eq!(seen["links"][0]["url"], "/maps/city");

    // The other direction: a map names its Locations, as each viewer may see them.
    call(&app, "POST", "/api/entities/702/maps", &gm, link("schematic", "tavern-floor", "", true)).await;
    let (_, here) = call(&app, "GET", "/api/map-links/for?kind=schematic&ref=tavern-floor", &player, Value::Null).await;
    let names: Vec<&str> = here["locations"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Tavern"], "the Dungeon entity is hidden from players, so its link is too: {here}");
    let (_, here) = call(&app, "GET", "/api/map-links/for?kind=schematic&ref=tavern-floor", &gm, Value::Null).await;
    assert_eq!(here["locations"].as_array().unwrap().len(), 2);
    let (_, floor1) = call(&app, "GET", "/api/map-links/for?kind=project&ref=doc_inn&floor=f1", &gm, Value::Null).await;
    assert_eq!(floor1["locations"][0]["name"], "Tavern");
    let (_, floor2) = call(&app, "GET", "/api/map-links/for?kind=project&ref=doc_inn&floor=f2", &gm, Value::Null).await;
    assert!(floor2["locations"].as_array().unwrap().is_empty(), "a floor link is for that floor only");
    let (status, _) = call(&app, "GET", "/api/map-links/for?kind=bogus&ref=x", &gm, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Refusals: players cannot write; only Locations; real maps only; nothing odd in the names.
    let (status, _) = call(&app, "POST", "/api/entities/701/maps", &player, link("map", "city", "", true)).await;
    assert!(matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN), "{status}");
    let (status, _) = call(&app, "POST", "/api/entities/703/maps", &gm, link("map", "city", "", true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "an item is not a Location");
    let (status, _) = call(&app, "POST", "/api/entities/701/maps", &gm, link("schematic", "no-such-map", "", true)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, "POST", "/api/entities/701/maps", &gm, link("schematic", "../../etc", "", true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&app, "POST", "/api/entities/701/maps", &gm, link("schematic", "tavern-floor", "f1", true)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a floor only belongs to a Map Maker project");
    let (status, _) = call(&app, "GET", "/api/entities/702/maps", &player, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a hidden Location does not even say it has maps");

    // The pages carry the widgets: the Location's page (for the GM with controls, for a player read-only), every map page.
    let (status, html) = page(&app, "/entity/701", &gm).await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains(r#"id="entity-maps""#) && html.contains(r#"data-entity-id="701""#) && html.contains(r#"data-gm="1""#), "GM Location page");
    let (_, html) = page(&app, "/entity/701", &player).await;
    assert!(html.contains(r#"id="entity-maps""#) && html.contains(r#"data-gm="0""#), "player Location page");
    let (_, html) = page(&app, "/entity/703", &gm).await;
    assert!(!html.contains(r#"id="entity-maps""#), "an item has no maps section");
    let (_, html) = page(&app, "/maps/city", &gm).await;
    assert!(html.contains(r#"id="map-location""#) && html.contains(r#"data-kind="map""#) && html.contains(r#"data-ref="city""#), "drawn map page");
    let (_, html) = page(&app, "/maps/schematic/tavern-floor", &gm).await;
    assert!(html.contains(r#"id="map-location""#) && html.contains(r#"data-kind="schematic""#), "battle map editor");
    let (_, html) = page(&app, "/maps/schematic/tavern-floor/view", &player).await;
    assert!(html.contains(r#"id="map-location""#) && html.contains(r#"data-gm="0""#), "live view");
    let (_, html) = page(&app, "/cartographer", &gm).await;
    assert!(html.contains(r#"id="map-location""#) && html.contains(r#"data-kind="project""#), "Map Maker page");
    assert!(html.contains(r#"id="entity-map-ai" data-picker="1""#) && html.contains("/static/js/location-map-ai.js"), "Map Maker page lets the GM pick an entity for the AI to map");

    // A marker on a drawn map can point at a Location: the popup asks for a few words about it, and only gets them for a Location
    // this person may open.
    let (status, brief) = call(&app, "GET", "/api/entities/701/brief", &player, Value::Null).await;
    assert_eq!(status, StatusCode::OK, "{brief}");
    assert_eq!((brief["name"].as_str(), brief["url"].as_str()), (Some("Tavern"), Some("/entity/701")));
    let (status, _) = call(&app, "GET", "/api/entities/702/brief", &player, Value::Null).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "a hidden Location is not described to a player");
    let (status, brief) = call(&app, "GET", "/api/entities/702/brief", &gm, Value::Null).await;
    assert_eq!((status, brief["name"].as_str()), (StatusCode::OK, Some("Dungeon")));
    // (The viewer only draws its marker dialog for a map with a picture, so read the template itself.)
    let template = std::fs::read_to_string(repo.join("assets/templates/map_viewer.html")).unwrap();
    assert!(template.contains(r#"id="dlg-m-entity""#) && template.contains("fillLocationBrief") && template.contains("link_entity"),
        "the marker dialog and popup know about Locations");

    // The Location page also lists the pins that open it, with a link that lands on the pin.
    {
        let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
        let markers = json!([{"lat": 1, "lng": 2, "label": "Elsewhere"}, {"lat": 3, "lng": 4, "label": "Old Tavern", "link_entity": 701}]);
        db.execute("INSERT INTO map_overlays (slug, custom_markers_json, custom_regions_json) VALUES ('city', ?1, '[]')
                                  ON CONFLICT(slug) DO UPDATE SET custom_markers_json = excluded.custom_markers_json", [markers.to_string()]).unwrap();
    }
    for who in [&gm, &player] {
        let (_, out) = call(&app, "GET", "/api/entities/701/maps", who, Value::Null).await;
        let pins = out["pins"].as_array().unwrap();
        assert_eq!(pins.len(), 1, "{out}");
        assert_eq!((pins[0]["label"].as_str(), pins[0]["map_name"].as_str(), pins[0]["url"].as_str()), (Some("Old Tavern"), Some("The City"), Some("/maps/city?marker=1")));
    }
    let (_, out) = call(&app, "GET", "/api/entities/702/maps", &gm, Value::Null).await;
    assert!(out["pins"].as_array().unwrap().is_empty());

    // Removing a link, and deleting a map, take the links with them.
    let (_, out) = call(&app, "POST", "/api/entities/701/maps/delete", &gm, json!({"kind": "map", "ref": "city", "floor": ""})).await;
    assert!(!titles(&out).contains(&"The City".to_string()));
    let (status, _) = call(&app, "POST", "/maps/schematic/tavern-floor/delete", &gm, json!({})).await;
    assert!(status.is_redirection() || status.is_success(), "{status}");
    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let left: i64 = db.query_row("SELECT COUNT(*) FROM entity_map_links WHERE kind = 'schematic'", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0, "links to a deleted map are removed");
}
