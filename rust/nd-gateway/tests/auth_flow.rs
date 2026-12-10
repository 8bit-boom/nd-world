mod common;
use axum::http::{header, StatusCode};

// The lockout counters are per process and every `common::start` signs the GM in (which clears the GM's counter), so this test uses its own user.
const WRONG: &str = "email=locked%40example.test&password=wrong";

#[tokio::test]
async fn lockout_after_eight_failures_per_email() {
    let t = common::start("auth_flow_lock.db").await;
    common::add_user(&t, 61, "locked@example.test", "player");
    for i in 1..=8 {
        let (status, _, _) = common::send_form(&t.app, "/login", "", WRONG).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "failure {i}");
    }
    let (status, _, body) = common::send_form(&t.app, "/login", "", "email=locked%40example.test&password=pw-locked%40example.test").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(body.contains("Too many failed attempts"), "{body}");
    // a different email is not locked
    common::add_user(&t, 60, "other@example.test", "player");
    let (status, _, _) = common::send_form(&t.app, "/login", "", "email=other%40example.test&password=pw-other%40example.test").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_bumped_session_version_ends_the_old_session() {
    let t = common::start("auth_flow_version.db").await;
    let (status, _, _) = common::send(&t.app, "GET", "/api/ai/tasks", &t.gm, None, &[]).await;
    assert_ne!(status, StatusCode::UNAUTHORIZED, "the fresh session works");
    {
        let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
        db.execute("UPDATE users SET session_version = COALESCE(session_version,0) + 1 WHERE email='gm@example.test'", []).unwrap();
    }
    let (status, _, body) = common::send(&t.app, "GET", "/api/ai/tasks", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(body.contains("Session expired"), "{body}");
}

#[tokio::test]
async fn logout_clears_the_cookie_and_site_data() {
    let t = common::start("auth_flow_logout.db").await;
    let (status, headers, _) = common::send(&t.app, "GET", "/logout", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/login");
    let cookie = headers.get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(cookie.starts_with("session=null"), "{cookie}");
    assert!(headers.get("clear-site-data").is_some());
}

#[test]
fn safe_next_url_only_keeps_same_site_paths() {
    for bad in ["//evil.example", "/\\evil", "https://evil"] {
        assert_eq!(nd_gateway::pages::safe_next_url(Some(bad)), "/", "{bad}");
    }
    assert_eq!(nd_gateway::pages::safe_next_url(Some("/quests/3")), "/quests/3");
}
