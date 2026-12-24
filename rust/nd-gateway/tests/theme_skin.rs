//! TH-07: areas and kind colours from one file, as the pages get them and as the GM is told about them. No new route.
mod common;
use axum::http::StatusCode;
use serde_json::{json, Value};

async fn import(t: &common::TestApp, v: &Value) -> (StatusCode, String) {
    let (s, _, body) = common::send_multipart_h(&t.app, "/worlds/1/theme/import", &t.gm, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, body)
}

async fn page(t: &common::TestApp, path: &str) -> String {
    let (s, _, body) = common::send(&t.app, "GET", path, &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "{path}");
    body
}

#[tokio::test]
async fn a_skin_with_colours_that_do_not_read_is_reported_and_clear_takes_everything_back() {
    let t = common::start("ths_report.db").await;
    let (s, body) = import(&t, &json!({"areas": {"card": {"bg": "#202020", "text": "#303030"}}, "kinds": {"note": "#101010"}})).await;
    assert_eq!(s, StatusCode::OK, "{body}");
    assert!(body.contains("`card` text colour #303030 does not read"), "{body}");
    let settings = page(&t, "/worlds/1/edit").await;
    assert!(settings.contains("`card` text colour #303030 does not read") || settings.contains("does not read on its background"), "{settings}");
    let home = page(&t, "/").await;
    // near-black does not read on the dark page: it is corrected there, and left as written on the light one, where it does read
    let dark = home.split("--kind-note:").nth(1).expect("the kind colour is set").split([';', ' ', '!']).next().unwrap().to_string();
    assert!(dark.starts_with('#') && dark != "#101010", "{dark}");
    let (s, _, _) = common::send(&t.app, "POST", "/worlds/1/theme/clear", &t.gm, None, &[]).await;
    assert!(s.is_redirection(), "{s}");
    let home = page(&t, "/").await;
    assert!(!home.contains("theme.css"));
}
