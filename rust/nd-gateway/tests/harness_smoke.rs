mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn the_harness_signs_in_a_gm_and_a_player() {
    let t = common::start("h.db").await;
    assert!(t.gm.starts_with("session="));
    common::add_user(&t, 50, "p@example.test", "player");
    let cookie = common::login(&t, "p@example.test", "pw-p@example.test").await;
    assert!(!cookie.is_empty(), "the player can sign in");
    let (status, _, body) = common::send(&t.app, "GET", "/", &cookie, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.is_empty());
}
