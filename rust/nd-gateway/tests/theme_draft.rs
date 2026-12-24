//! TH-12: drafts and the preview. A draft is one person's, seen only by them and only with `theme_preview=1`; Apply, Discard and the 409; the routes' roles;
//! the pictures a draft names.
mod common;
use axum::http::{header, StatusCode};
use serde_json::{json, Value};

fn db(t: &common::TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn live(t: &common::TestApp, world: i64) -> (String, Option<String>) {
    db(t).query_row("SELECT COALESCE(accent, ''), theme_json FROM worlds WHERE id = ?1", [world], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}

fn drafts(t: &common::TestApp) -> i64 {
    db(t).query_row("SELECT COUNT(*) FROM world_theme_drafts", [], |r| r.get(0)).unwrap_or(0)
}

async fn draft(t: &common::TestApp, cookie: &str, v: &Value) -> (StatusCode, Value) {
    let (s, _, b) = common::send_multipart_h(&t.app, "/worlds/1/theme/draft/import", cookie, &[], Some(("file", "t.json", "application/json", v.to_string().into_bytes())), &[("accept", "application/json")]).await;
    (s, serde_json::from_str(&b).unwrap_or(Value::String(b)))
}

async fn get(t: &common::TestApp, cookie: &str, path: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    common::send(&t.app, "GET", path, cookie, None, &[("accept", "text/html")]).await
}

fn theme() -> Value {
    json!({"name": "Draft one", "accent": "#aa2200", "bg": "#112233", "v": 2, "hero": {"emblem": {"layers": [{"asset": "a"}]}},
           "assets": {"a": {"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><circle cx='4' cy='4' r='3' fill='#fff'/></svg>"}}})
}

const PREVIEW: &str = "/?theme_preview=1";

/// (GM, owner, assistant, player) cookies of world 1.
async fn people(t: &common::TestApp) -> [String; 4] {
    for (id, who) in [(2, "owner"), (3, "assistant"), (4, "player")] {
        common::add_user(t, id, &format!("{who}@x.test"), who);
    }
    let mut out = vec![t.gm.clone()];
    for who in ["owner", "assistant", "player"] {
        out.push(common::login(t, &format!("{who}@x.test"), &format!("pw-{who}@x.test")).await);
    }
    out.try_into().unwrap()
}

#[tokio::test]
async fn a_draft_is_seen_by_its_author_in_the_preview_and_by_nobody_else() {
    let t = common::start("thd_see.db").await;
    let [gm, owner, assistant, player] = people(&t).await;
    let before = live(&t, 1);
    let (s, v) = draft(&t, &gm, &theme()).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["detail"].as_str().unwrap().starts_with("Draft ready"), "{v}");
    assert_eq!(live(&t, 1), before, "the live theme is untouched");
    assert_eq!(drafts(&t), 1);

    let (s, h, body) = get(&t, &gm, PREVIEW).await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("#112233") && body.contains("data-preview=\"1\"") && body.contains("theme-preview.js"));
    assert!(body.contains("draft=1\">"), "the draft's own sheet");
    assert_eq!(h.get(header::CACHE_CONTROL).unwrap(), "no-store");
    // the same page without the parameter is the live look
    let (_, h, body) = get(&t, &gm, "/").await;
    assert!(!body.contains("#112233") && !body.contains("data-preview"), "parameterless");
    assert_ne!(h.get(header::CACHE_CONTROL).map(|v| v.to_str().unwrap()), Some("no-store"));
    // another manager (the owner), an assistant, a player: the parameter does nothing for the draft
    for (who, cookie) in [("owner", &owner), ("assistant", &assistant), ("player", &player)] {
        for path in [PREVIEW, "/"] {
            let (s, _, body) = get(&t, cookie, path).await;
            assert_eq!(s, StatusCode::OK, "{who} {path}");
            assert!(!body.contains("#112233") && !body.contains("draft=1"), "{who} {path}");
            if who != "owner" {
                assert!(!body.contains("data-preview"), "{who} {path}");
            }
        }
    }
    // the look chosen for the preview, without changing the person's own
    let (_, _, body) = get(&t, &gm, "/?theme_preview=1&pv_look=light").await;
    assert!(body.contains("data-acct-theme=\"light\""));
    let (_, _, body) = get(&t, &gm, "/?theme_preview=1&pv_look=%22%3E").await;
    assert!(!body.contains("data-acct-theme=\"\">\""));
    let (_, _, body) = get(&t, &player, "/?theme_preview=1&pv_look=light").await;
    assert!(!body.contains("data-acct-theme=\"light\""));

    // the style sheet: the author's draft, everybody else the live one (there is none)
    let sheet = "/worlds/1/theme.css?draft=1";
    let (s, h, css) = get(&t, &gm, sheet).await;
    assert_eq!(s, StatusCode::OK);
    assert!(css.contains(".hero-emblem-layer--0"), "{css}");
    assert_eq!(h.get(header::CACHE_CONTROL).unwrap(), "no-store");
    for cookie in [&owner, &assistant, &player] {
        assert_eq!(get(&t, cookie, sheet).await.0, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn apply_makes_the_draft_live_discard_forgets_it_and_its_pictures() {
    let t = common::start("thd_apply.db").await;
    let assets = |t: &common::TestApp| db(t).query_row("SELECT COUNT(*) FROM world_theme_assets", [], |r| r.get::<_, i64>(0)).unwrap();
    let files = |t: &common::TestApp| std::fs::read_dir(t.dir.path().join("uploads/themes/1")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(draft(&t, &t.gm, &theme()).await.0, StatusCode::OK);
    assert_eq!((assets(&t), files(&t)), (1, 1));
    // a live change sweeps what nothing names: the draft's picture stays
    let (s, _, _) = common::send_form(&t.app, "/worlds/1/theme/preset", &t.gm, "preset=gothic").await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!((assets(&t), files(&t)), (1, 1));
    // the live theme changed since: 409, and nothing moves
    let before = live(&t, 1);
    let (s, _, body) = common::send(&t.app, "POST", "/worlds/1/theme/draft/apply", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::CONFLICT, "{body}");
    let (s, _, page) = common::send_form(&t.app, "/worlds/1/theme/draft/apply", &t.gm, "").await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert!(page.contains("Apply anyway") && page.contains("Look at the new one") && page.contains("name=\"force\""));
    assert_eq!((live(&t, 1), drafts(&t)), (before, 1));
    // anyway
    let (s, h, _) = common::send_form(&t.app, "/worlds/1/theme/draft/apply", &t.gm, "force=1").await;
    assert_eq!(s, StatusCode::SEE_OTHER);
    assert_eq!(h.get(header::LOCATION).unwrap(), "/worlds/1/theme");
    let (accent, text) = live(&t, 1);
    assert_eq!(accent, "#aa2200");
    assert!(text.unwrap().contains("Draft one"));
    assert_eq!(drafts(&t), 0);
    assert_eq!(assets(&t), 1);
    // the look before is in the history
    let label: String = db(&t).query_row("SELECT label FROM world_theme_history ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).unwrap();
    assert!(label.ends_with("replaced by apply draft"), "{label}");
    // a second apply has nothing to apply
    assert_eq!(common::send_form(&t.app, "/worlds/1/theme/draft/apply", &t.gm, "").await.0, StatusCode::NOT_FOUND);

    // a preset draft, then discard
    common::send_form(&t.app, "/worlds/1/theme/clear", &t.gm, "").await;
    let other = json!({"name": "Two", "v": 2, "hero": {"emblem": {"layers": [{"asset": "b"}]}},
                       "assets": {"b": {"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><rect width='5' height='5' fill='#fff'/></svg>"}}});
    assert_eq!(draft(&t, &t.gm, &other).await.0, StatusCode::OK);
    let n = assets(&t);
    assert_eq!(common::send_form(&t.app, "/worlds/1/theme/draft/discard", &t.gm, "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(drafts(&t), 0);
    assert_eq!(assets(&t), n - 1, "the draft's own picture is swept");
    // a preset goes to a draft too
    let before = live(&t, 1);
    assert_eq!(common::send_form(&t.app, "/worlds/1/theme/draft/preset", &t.gm, "preset=gothic").await.0, StatusCode::SEE_OTHER);
    assert_eq!((live(&t, 1), drafts(&t)), (before, 1));
    let (_, _, page) = get(&t, &t.gm, "/worlds/1/theme").await;
    assert!(page.contains("id=\"theme-draft\"") && page.contains("<span>Applies to</span> <span data-i18n-skip>1</span> <span>person</span>") && page.contains("theme-frame"));
    // a refused file leaves the earlier draft as it is
    let (s, v) = draft(&t, &t.gm, &json!({"mystery": 1})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(drafts(&t), 1);
}

#[tokio::test]
async fn only_a_theme_manager_of_the_world_reaches_the_page_and_the_drafts() {
    let t = common::start("thd_roles.db").await;
    let [gm, owner, assistant, player] = people(&t).await;
    let (s, _, _) = common::send(&t.app, "POST", "/api/worlds", &gm, Some(json!({"name": "Other"})), &[]).await;
    assert_eq!(s, StatusCode::OK);
    let posts = [("/theme/draft/preset", "preset=gothic"), ("/theme/draft/apply", "force=1"), ("/theme/draft/discard", "")];
    for (who, cookie, ok) in [("gm", &gm, true), ("owner", &owner, true), ("assistant", &assistant, false), ("player", &player, false), ("signed out", &String::new(), false)] {
        let (s, _, _) = get(&t, cookie, "/worlds/1/theme").await;
        assert_eq!(s == StatusCode::OK, ok, "{who} page: {s}");
        for (path, form) in posts {
            let (s, _, _) = common::send_form(&t.app, &format!("/worlds/1{path}"), cookie, form).await;
            if ok {
                assert!(s == StatusCode::SEE_OTHER, "{who} {path}: {s}");
            } else {
                assert!(!s.is_success() && s != StatusCode::SEE_OTHER || s == StatusCode::SEE_OTHER && who == "signed out", "{who} {path}: {s}");
            }
        }
        let (s, _) = draft(&t, cookie, &json!({"name": "X", "bg": "#101010"})).await;
        assert_eq!(s.is_success(), ok, "{who} import: {s}");
        if !ok {
            assert_eq!(drafts(&t), 0, "{who}");
        } else {
            common::send_form(&t.app, "/worlds/1/theme/draft/discard", cookie, "").await;
        }
    }
    // another world: the owner of world 1 is not its owner
    let (s, _, _) = get(&t, &owner, "/worlds/2/theme").await;
    assert_ne!(s, StatusCode::OK, "owner, world 2");
    let (s, _, _) = common::send_form(&t.app, "/worlds/2/theme/draft/preset", &owner, "preset=gothic").await;
    assert_ne!(s, StatusCode::SEE_OTHER, "owner, world 2");
    assert_eq!(drafts(&t), 0);
    assert_eq!(get(&t, &gm, "/worlds/2/theme").await.0, StatusCode::OK);
    assert_eq!(get(&t, &gm, "/worlds/999/theme").await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn deleting_a_world_removes_its_drafts() {
    let t = common::start("thd_del.db").await;
    let (s, _, _) = common::send(&t.app, "POST", "/api/worlds", &t.gm, Some(json!({"name": "Gone"})), &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(common::send_form(&t.app, "/worlds/2/theme/draft/preset", &t.gm, "preset=gothic").await.0, StatusCode::SEE_OTHER);
    assert_eq!(drafts(&t), 1);
    common::send_form(&t.app, "/worlds/2/delete", &t.gm, "").await;
    assert_eq!(drafts(&t), 0);
}
