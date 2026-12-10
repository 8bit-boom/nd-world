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

#[tokio::test]
async fn a_background_header_does_not_skip_the_gate() {
    let t = common::start("gate_bg.db").await;
    let bg = [("X-ND-Background", "1")];
    // no cookie: still refused
    let (status, _, _) = common::send(&t.app, "POST", "/api/ai/assist", "", Some(serde_json::json!({})), &bg).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    // a player cannot reach a GM-only path with it
    common::add_user(&t, 50, "p@example.test", "player");
    let player = common::login(&t, "p@example.test", "pw-p@example.test").await;
    assert!(!nd_perm::allow::gate_allows(
        &nd_perm::allow::Viewer { is_gm: false, active_role: Some("player".into()), active_world_id: Some(1) }, "POST", "/api/backups/run"));
    let (status, _, _) = common::send(&t.app, "POST", "/api/backups/run", &player, Some(serde_json::json!({})), &bg).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // the GM is still let through (no AI backend here, so any other status is fine)
    let (status, _, _) = common::send(&t.app, "POST", "/api/ai/assist", &t.gm, Some(serde_json::json!({"op":"rewrite","mode":"text","text":"hi"})), &bg).await;
    assert!(status != StatusCode::UNAUTHORIZED && status != StatusCode::FORBIDDEN, "{status}");
}
