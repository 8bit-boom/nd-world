use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use std::sync::Arc;
use tower::ServiceExt;

#[tokio::test]
async fn entity_forms_can_save_and_return_to_the_same_kind_and_folder() {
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
        db_path: dir.path().join("save-return.db"),
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "auth"]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        secret_key: Some("isolated-save-return-key".into()),
    };
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    nd_gateway::startup::init_db(&cfg);
    let app = nd_gateway::router(Arc::new(cfg.clone()));
    let login = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"email":"gm@example.test","password":"isolated-test-password"}"#,
        ))
        .unwrap();
    let cookie = app
        .clone()
        .oneshot(login)
        .await
        .unwrap()
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let form = |path: String, fields: &[(&str, &str)]| {
        let boundary = "----nd-save-return-boundary";
        let mut body = String::new();
        for (key, value) in fields {
            body.push_str(&format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}\r\n"
            ));
        }
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image_file\"; filename=\"\"\r\nContent-Type: application/octet-stream\r\n\r\n\r\n--{boundary}--\r\n"
        ));
        let len = body.len();
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header(header::CONTENT_LENGTH, len)
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header(header::COOKIE, &cookie)
            .body(Body::from(body))
            .unwrap();
        app.clone().oneshot(request)
    };
    let mut upload_headers = axum::http::HeaderMap::new();
    upload_headers.insert(
        header::CONTENT_TYPE,
        "multipart/form-data; boundary=----nd-save-return-boundary"
            .parse()
            .unwrap(),
    );
    assert!(nd_gateway::edits::handles_upload(
        &axum::http::Method::POST,
        "/new",
        &upload_headers
    ));
    let page = |path: &str| {
        Request::builder()
            .method("GET")
            .uri(path)
            .header(header::COOKIE, &cookie)
            .body(Body::empty())
            .unwrap()
    };

    let (status, html) = {
        let response = app
            .clone()
            .oneshot(page("/new?kind=character"))
            .await
            .unwrap();
        (
            response.status(),
            String::from_utf8_lossy(&to_bytes(response.into_body(), 8 << 20).await.unwrap())
                .to_string(),
        )
    };
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("name=\"save_and_return\""));

    let response = form(
        "/new".to_string(),
        &[
            ("kind", "character"),
            ("name", "Ser Vance"),
            ("folder", "People/Allies"),
            ("save_and_return", "1"),
        ],
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let created_location = response
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(created_location.starts_with("/kind/character?folder=People/Allies&w="));

    let db = rusqlite::Connection::open(&cfg.db_path).unwrap();
    let entity_id: i64 = db
        .query_row(
            "SELECT id FROM entities WHERE world_id = 1 AND name = 'Ser Vance'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let response = form(
        format!("/entity/{entity_id}/edit"),
        &[
            ("kind", "location"),
            ("name", "Ser Vance"),
            ("folder", "Places/Harbor"),
            ("save_and_return", "1"),
        ],
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let edited_location = response
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(edited_location.starts_with("/kind/location?folder=Places/Harbor&w="));

    let response = form(
        format!("/entity/{entity_id}/edit"),
        &[
            ("kind", "location"),
            ("name", "Ser Vance"),
            ("folder", "Places/Harbor"),
        ],
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response.headers().get(header::LOCATION).unwrap(),
        format!("/entity/{entity_id}").as_str()
    );
}
