//! TH-20: ambience: on the calm pages only, its tiles served, and the World effects switch of each person.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

async fn import(t: &common::TestApp, v: &Value) -> Value {
    let (s, _, body) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    serde_json::from_str(&body).unwrap()
}

async fn page(t: &common::TestApp, path: &str) -> String {
    let (s, _, body) = common::send(&t.app, "GET", path, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    body
}

#[tokio::test]
async fn ambience_is_on_calm_pages_only_and_its_tiles_are_served() {
    let t = common::start("tha_calm.db").await;
    import(&t, &json!({"ambience": "embers"})).await;
    let home = page(&t, "/").await;
    assert_eq!(home.matches("class=\"nd-ambience ").count(), 1, "{home}");
    assert!(home.contains("nd-ambience--hero") && home.contains("hero--amb") && home.contains("nd-theme-motion.js") && home.contains("theme.css?v="));
    for p in ["/maps", "/cockpit", "/combat", "/new", "/settings", "/?embed=1", "/search"] {
        assert!(!page(&t, p).await.contains("class=\"nd-ambience "), "{p}");
    }
    import(&t, &json!({"ambience": {"kind": "stars", "where": "page"}})).await;
    for p in ["/", "/search", "/kind/character"] {
        let body = page(&t, p).await;
        assert!(body.contains("nd-ambience nd-ambience--page nd-ambience--still"), "{p}");
    }
    for p in ["/maps", "/cockpit", "/new", "/?embed=1"] {
        assert!(!page(&t, p).await.contains("class=\"nd-ambience "), "{p}");
    }
    for k in &nd_gateway::theme::ambience::KINDS {
        let (s, _, body) = common::send(&t.app, "GET", &format!("/static/theme/ambience/{}.svg", k.name), &t.gm, None, &[]).await;
        assert_eq!(s, StatusCode::OK, "{}", k.name);
        assert!(body.starts_with("<svg") && body.contains("width=\"480\""), "{}", k.name);
    }
}

#[tokio::test]
async fn each_person_can_turn_world_effects_off() {
    let t = common::start("tha_fx.db").await;
    assert!(page(&t, "/").await.contains("data-fx=\"on\""));
    let (s, _, body) = common::send(&t.app, "POST", "/api/view-prefs/site", &t.gm, Some(json!({"options": {"fx": "off"}})), &[]).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    // saved to the account; the browser test follows it through a signed-in session to the page
    let saved: Value = serde_json::from_str(&body).unwrap();
    assert!(saved.to_string().contains("\"fx\":\"off\""), "{saved}");
}
