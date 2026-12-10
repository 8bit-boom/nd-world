mod common;
use axum::http::HeaderMap;

fn has_baseline(h: &HeaderMap, what: &str) {
    assert_eq!(h.get("x-content-type-options").map(|v| v.to_str().unwrap()), Some("nosniff"), "{what}");
    assert_eq!(h.get("referrer-policy").map(|v| v.to_str().unwrap()), Some("same-origin"), "{what}");
    assert_eq!(h.get("x-frame-options").map(|v| v.to_str().unwrap()), Some("SAMEORIGIN"), "{what}");
}

#[tokio::test]
async fn every_answer_carries_the_baseline_security_headers() {
    let t = common::start("headers.db").await;
    let (status, h, _) = common::send(&t.app, "GET", "/login", "", None, &[]).await;
    assert_eq!(status, 200);
    has_baseline(&h, "/login");
    let (status, h, _) = common::send(&t.app, "GET", "/", &t.gm, None, &[]).await;
    assert_eq!(status, 200);
    has_baseline(&h, "/");
    let (status, h, _) = common::send(&t.app, "GET", "/api/ai/tasks", &t.gm, None, &[]).await;
    assert_eq!(status, 200);
    has_baseline(&h, "/api/ai/tasks");
    // a refusal carries them too
    let (_, h, _) = common::send(&t.app, "GET", "/api/entities", "", None, &[]).await;
    has_baseline(&h, "a 401");
}
