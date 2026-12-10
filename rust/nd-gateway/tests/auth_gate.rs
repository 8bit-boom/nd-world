mod common;
use axum::http::StatusCode;

#[tokio::test]
async fn a_path_that_does_not_decode_is_refused_for_everyone() {
    let t = common::start("gate.db").await;
    let (status, _, _) = common::send(&t.app, "GET", "/api/entities%FF", "", None, &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _, _) = common::send(&t.app, "GET", "/api/entities%FF", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}
