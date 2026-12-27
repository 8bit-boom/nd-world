//! The "?" Hint button: every page of the app has a hint entry (static/hints/*.json), and the pages carry the button.
//!
//! A new page fails here until it has an entry, or a line below saying why it has none. The path matching and the role filtering run in the
//! browser (static/js/nd-hint.js) and are tested in tests/nd_hint.js.
mod common;

use axum::http::StatusCode;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Templates that need no hint. Fragments are left out by their leading underscore.
const NO_HINT_TEMPLATES: &[&str] = &[
    "base.html",              // the frame every page extends, not a page
    "settings_vis_rows.html", // a fragment of the Settings page's Visibility tab
    // Screens shown to the table on a TV or a projector: a button would be part of the picture.
    "display.html",
    "display_combat.html",
    "schematic_tv.html",
    // Files that are downloaded, not pages of the app.
    "board_export.html",
    "world_export.html",
];

/// Paths the router names that are not pages a person reads. A trailing slash means "and everything under it".
const NOT_PAGES: &[&str] = &[
    // the TV screens (see above)
    "/display", "/display/combat/", "/display/map/",
    // downloads, data feeds, fragments and service files
    "/admin/backup.zip", "/export/book.zip", "/export/foundry.json", "/export/rules-and-notes.md", "/export/training.ndtrain",
    "/export/unsloth-studio.zip", "/export/unsloth-studio/", "/export/teacher/", "/facts/fragment", "/settings/visibility-rows", "/bg.webp",
    "/sw.js", "/map-tiles/", "/data.json", "/view.json", "/state", "/stream", "/live-audio/download", "/live-transcript/append",
    "/cartographer/studio/api/docs/",
    // the pieces of a path that the router puts together with starts_with / ends_with
    "/notes", "/recap", "/view", "/delete", "/cancel", "/resume", "/resummarize", "/apply", "/reset-password",
    // form posts and actions; the page that sends them has the hint
    "/account/2fa/backup-codes/regenerate", "/account/2fa/disable", "/account/name", "/account/password", "/account/tokens/new",
    "/ai/summarize-live-transcript-job", "/handouts/print", "/logout", "/lore-forge/", "/settings/lossless-offer", "/settings/system",
    "/settings/system/", "/tools/code-assist/generate", "/tools/code-assist/generate/",
];

fn pages() -> Vec<Value> {
    let mut all = Vec::new();
    for f in std::fs::read_dir(repo().join("static/hints")).unwrap() {
        let path = f.unwrap().path();
        let json: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        all.extend(json["pages"].as_array().unwrap().clone());
    }
    all
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().map(|x| x.as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

/// Every `{"en": .., "ru": ..}` text in an entry.
fn texts<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(o) if o.contains_key("en") => out.push(v),
        Value::Object(o) => o.values().for_each(|x| texts(x, out)),
        Value::Array(a) => a.iter().for_each(|x| texts(x, out)),
        _ => {}
    }
}

fn matches(pattern: &str, path: &str) -> bool {
    let want: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let have: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    want.len() == have.len() && want.iter().zip(&have).all(|(w, h)| w.starts_with(':') || w == h)
}

#[test]
fn every_entry_is_complete_and_plain() {
    let pages = pages();
    let (mut ids, mut paths) = (BTreeSet::new(), BTreeSet::new());
    let loader = std::fs::read_to_string(repo().join("static/js/nd-hint.js")).unwrap();
    for f in std::fs::read_dir(repo().join("static/hints")).unwrap() {
        let name = f.unwrap().path().file_stem().unwrap().to_string_lossy().to_string();
        assert!(loader.contains(&format!("\"{name}\"")), "nd-hint.js does not load hints/{name}.json");
    }
    for page in &pages {
        let id = page["id"].as_str().unwrap();
        assert!(ids.insert(id.to_string()), "two entries called {id}");
        for p in strings(&page["paths"]) {
            assert!(paths.insert(p.clone()), "two entries for {p}");
        }
        for key in ["title", "about"] {
            assert!(page[key]["en"].is_string(), "{id} has no {key}");
        }
        let mut all = Vec::new();
        texts(page, &mut all);
        for t in all {
            let en = t["en"].as_str().unwrap();
            let ru = t["ru"].as_str().unwrap_or_default();
            assert!(ru.chars().any(|c| ('а'..='я').contains(&c)), "{id}: no Russian for {en:?}");
            // what static/js/nd-i18n.js can translate into the other languages
            assert!(en.chars().count() <= 120 && !en.chars().any(|c| c.is_ascii_digit() || "@/\\{}<>=_".contains(c)), "{id}: {en:?}");
            if let Some(who) = t["who"].as_str() {
                assert!(["gm", "edit", "player"].contains(&who), "{id}: unknown who {who}");
            }
        }
    }
    assert!(ids.contains("fallback"), "a page without an entry needs the general hint");
}

#[test]
fn every_page_template_has_a_hint() {
    let root = repo().join("assets/templates");
    let mut templates = BTreeSet::new();
    let mut dirs = vec![root.clone()];
    while let Some(dir) = dirs.pop() {
        for f in std::fs::read_dir(dir).unwrap() {
            let path = f.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "html") && !path.file_name().unwrap().to_string_lossy().starts_with('_') {
                templates.insert(path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let claimed: BTreeSet<String> = pages().iter().flat_map(|p| strings(&p["templates"])).collect();
    let missing: Vec<&String> = templates.iter().filter(|t| !claimed.contains(*t) && !NO_HINT_TEMPLATES.contains(&t.as_str())).collect();
    assert!(missing.is_empty(), "add a hint entry (static/hints/*.json, \"templates\") for: {missing:?}");
    let gone: Vec<&String> = claimed.iter().filter(|t| !templates.contains(*t)).collect();
    assert!(gone.is_empty(), "hint entries name templates that do not exist: {gone:?}");
}

#[test]
fn every_page_route_has_a_hint() {
    let patterns: Vec<String> = pages().iter().flat_map(|p| strings(&p["paths"])).collect();
    let mut routes: BTreeSet<String> = nd_gateway::pages::SIMPLE.iter().map(|s| s.path.to_string()).collect();
    for (before, after) in nd_gateway::idpages::route_shapes() {
        routes.insert(format!("{before}1{after}"));
    }
    // The paths the router itself spells out. Also the pages served outside lib.rs, which it does not name.
    let router = include_str!("../src/lib.rs");
    for literal in router.split('"').filter(|s| s.starts_with('/') && s.len() < 80) {
        let is_path = literal.chars().all(|c| c.is_ascii_alphanumeric() || "/-._".contains(c));
        if is_path && !["/api/", "/static/", "/uploads", "/__", "/mcp"].iter().any(|p| literal.starts_with(p)) {
            routes.insert(literal.to_string());
        }
    }
    routes.extend(["/schedule", "/pages/sheets", "/pages/sheets/1", "/dice", "/cockpit", "/player-cockpit", "/lore-forge", "/cartographer",
                   "/login/2fa", "/join/abc", "/share/abc", "/worlds/1/notes/2", "/maps/schematic/a-map/view"].map(String::from));
    let excluded = |route: &str| NOT_PAGES.iter().any(|n| route == *n || (n.len() > 1 && n.ends_with('/') && route.starts_with(n)));
    let missing: Vec<&String> = routes
        .iter()
        .filter(|r| !excluded(r))
        .filter(|r| {
            if r.len() > 1 && r.ends_with('/') {
                // a prefix (`/kind/`): some entry must be about a page under it
                !patterns.iter().any(|p| p.starts_with(r.as_str()) && p.len() > r.len())
            } else {
                !patterns.iter().any(|p| matches(p, r))
            }
        })
        .collect();
    assert!(missing.is_empty(), "add a hint entry (static/hints/*.json, \"paths\") or a line in NOT_PAGES for: {missing:?}");
}

#[tokio::test]
async fn pages_carry_the_button_and_the_texts_are_public() {
    let t = common::start("hints.db").await;
    common::add_user(&t, 2, "player@example.test", "player");
    let player = common::login(&t, "player@example.test", "pw-player@example.test").await;
    // every page without an id in its address that answers with a page of the app
    let mut seen = BTreeSet::new();
    for path in pages().iter().flat_map(|p| strings(&p["paths"])).filter(|p| !p.contains(':')) {
        let who = if path == "/login" { "" } else { t.gm.as_str() };
        let (status, headers, body) = common::send(&t.app, "GET", &path, who, None, &[]).await;
        let html = headers.get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("text/html"));
        if status == StatusCode::OK && html {
            assert!(body.contains("data-nd-hint-open"), "no Hint button on {path}");
            assert!(body.contains("/static/js/nd-hint.js"), "no Hint script on {path}");
            seen.insert(path);
        }
    }
    for path in ["/", "/search", "/settings", "/rules", "/characters", "/dice", "/cockpit", "/export/auto-backup", "/login"] {
        assert!(seen.contains(path), "{path} was not checked: {seen:?}");
    }
    let (status, _, body) = common::send(&t.app, "GET", "/", &player, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("aria-label=\"Hint\""));
    assert!(!body.contains("data-gm=\"1\""), "the script tells GM-only items apart by this");
    // the TV screen stays clean
    let (status, _, body) = common::send(&t.app, "GET", "/display", &t.gm, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("nd-hint"));
    // signed out pages load the texts too
    for f in std::fs::read_dir(repo().join("static/hints")).unwrap() {
        let name = f.unwrap().file_name().to_string_lossy().to_string();
        let (status, _, body) = common::send(&t.app, "GET", &format!("/static/hints/{name}"), "", None, &[]).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert!(serde_json::from_str::<Value>(&body).is_ok(), "{name}");
    }
}
