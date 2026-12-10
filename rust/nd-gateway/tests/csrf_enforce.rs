mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn a_cross_site_post_with_the_session_cookie_is_refused_when_enforced() {
    std::env::set_var("ND_CSRF_ORIGIN_CHECK", "enforce");
    let t = common::start("csrf.db").await;
    let (status, _, body) = common::send(&t.app, "POST", "/api/backups/run", &t.gm, Some(serde_json::json!({})),
        &[("Origin", "http://evil.example"), ("Host", "localhost")]).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("Cross-site request refused"));
    let (status, _, _) = common::send(&t.app, "POST", "/api/backups/run", &t.gm, Some(serde_json::json!({})),
        &[("Origin", "http://localhost"), ("Host", "localhost")]).await;
    assert_ne!(status, StatusCode::FORBIDDEN);
}
