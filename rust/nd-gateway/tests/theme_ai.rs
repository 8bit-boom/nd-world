//! TH-18: ten complete answers as models write them (`fixtures/theme_ai/`), imported as a file and pasted as text, with the stored theme and the notes each
//! one must give (`fixtures/theme_ai/expected.json`; `ND_WRITE_GOLDEN=1` rewrites it). Nine import, the cut-off one is refused.

mod common;

use axum::http::StatusCode;
use serde_json::{json, Map, Value};

fn dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/theme_ai")
}

fn answers() -> Vec<(String, String)> {
    let mut names: Vec<String> = std::fs::read_dir(dir()).unwrap().flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".txt")).map(str::to_string)).collect();
    names.sort();
    assert_eq!(names.len(), 10);
    names.into_iter().map(|n| (n.clone(), std::fs::read_to_string(dir().join(format!("{n}.txt"))).unwrap())).collect()
}

fn stored(t: &common::TestApp) -> Value {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let (accent, theme): (String, Option<String>) = db.query_row("SELECT accent, theme_json FROM worlds WHERE id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let mut theme: Value = theme.map_or(Value::Null, |s| serde_json::from_str(&s).unwrap());
    // the row ids of assets depend on the order of the imports
    if let Some(a) = theme.get_mut("assets").and_then(Value::as_object_mut) {
        a.values_mut().for_each(|v| {
            v.as_object_mut().unwrap().remove("id");
        });
    }
    json!({"accent": accent, "theme": theme})
}

async fn upload(t: &common::TestApp, cookie: &str, text: &str, paste: bool) -> (StatusCode, Value) {
    let path = "/worlds/1/theme/import";
    let accept = [("accept", "application/json")];
    let (s, _, b) = if paste {
        // what a browser sends: the text field and an empty file field
        common::send_multipart_h(&t.app, path, cookie, &[("text", text)], Some(("file", "", "application/octet-stream", vec![])), &accept).await
    } else {
        common::send_multipart_h(&t.app, path, cookie, &[], Some(("file", "theme.json", "application/json", text.as_bytes().to_vec())), &accept).await
    };
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

#[tokio::test]
async fn ten_ai_answers_import_as_expected_from_a_file_and_from_the_paste_box() {
    let t = common::start("th_ai.db").await;
    let expected_path = dir().join("expected.json");
    let mut got = Map::new();
    for (name, text) in answers() {
        let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await;
        assert!(s.is_redirection());
        let before = stored(&t);
        let (status, v) = upload(&t, &t.gm, &text, false).await;
        let after = stored(&t);
        if name.ends_with("cut_off") {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
            assert!(v["detail"].as_str().unwrap().contains("cut off"), "{v}");
            assert_eq!(after, before, "nothing is applied");
        } else {
            assert_eq!(status, StatusCode::OK, "{name}: {v}");
        }
        let notes: Vec<Value> = v["notes"].as_array().map(|n| n.iter().map(|n| n["text"].clone()).collect()).unwrap_or_default();
        got.insert(name.clone(), json!({"status": status.as_u16(), "stored": after, "notes": notes}));

        let (pasted_status, pasted) = upload(&t, &t.gm, &text, true).await;
        assert_eq!(pasted_status, status, "{name} pasted: {pasted}");
        assert_eq!(stored(&t), after, "{name}: the paste box and the file give the same theme");
    }
    if std::env::var("ND_WRITE_GOLDEN").is_ok() {
        std::fs::write(&expected_path, serde_json::to_string_pretty(&Value::Object(got.clone())).unwrap() + "\n").unwrap();
    }
    let expected: Value = serde_json::from_str(&std::fs::read_to_string(&expected_path).unwrap()).unwrap();
    for (name, value) in got {
        assert_eq!(value, expected[&name], "{name}");
    }
}

#[tokio::test]
async fn the_paste_box_is_the_import_route_with_its_rules() {
    let t = common::start("th_ai_roles.db").await;
    common::add_user(&t, 51, "assist@example.test", "assistant");
    common::add_user(&t, 52, "player@example.test", "player");
    let text = "{\"bg\": \"#101010\"}";
    for email in ["assist@example.test", "player@example.test"] {
        let c = common::login(&t, email, &format!("pw-{email}")).await;
        let (s, _) = upload(&t, &c, text, true).await;
        assert!(s == StatusCode::FORBIDDEN || s == StatusCode::NOT_FOUND, "{email}: {s}");
    }
    assert_eq!(stored(&t)["theme"], Value::Null);
    // nothing chosen and nothing pasted: refused, not applied
    let (s, v) = upload(&t, &t.gm, "   ", true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let (s, v) = upload(&t, &t.gm, "{\"bg\": \"#101010\"} {\"bg\": \"#202020\"}", true).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["detail"].as_str().unwrap().contains("more than one"), "{v}");
    let (s, _, page) = common::send(&t.app, "GET", "/worlds/1/theme", &t.gm, None, &[("accept", "text/html")]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(page.contains("Paste the AI's answer here"), "the box is on the settings page");
}
