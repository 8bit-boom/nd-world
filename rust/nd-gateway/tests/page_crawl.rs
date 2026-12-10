mod common;
use axum::http::StatusCode;
use std::collections::BTreeSet;

/// Pages that are known to fail on a bare world (path, reason). Empty means none were found.
const KNOWN: &[&str] = &[];

const SKIP_PREFIXES: &[&str] = &["/logout", "/static/", "/uploads/", "/admin/backup.zip", "/export/", "/cartographer/studio"];

fn hrefs(body: &str, into: &mut BTreeSet<String>) {
    let re = regex::Regex::new(r##"href="(/[^"#?]*)"##).unwrap();
    for c in re.captures_iter(body) {
        let p = c[1].to_string();
        if p.contains('{') || SKIP_PREFIXES.iter().any(|s| p.starts_with(s)) {
            continue;
        }
        into.insert(p);
    }
}

fn seed(t: &common::TestApp) {
    let db = rusqlite::Connection::open(&t.cfg.db_path).unwrap();
    let ts = "'2026-12-01 10:00:00.000000'";
    db.execute(&format!("INSERT INTO entities (id, world_id, kind, name, summary, visible_to_players, created_at, updated_at) VALUES (701, 1, 'location', 'Ironhold Vault', 'A dwarven bank', 1, {ts}, {ts})"), []).unwrap();
    db.execute(&format!("INSERT INTO quests (id, world_id, title, created_at, updated_at) VALUES (5, 1, 'Rob the vault', {ts}, {ts})"), []).unwrap();
    db.execute(&format!("INSERT INTO game_sessions (id, world_id, title, session_num, created_at, updated_at) VALUES (9, 1, 'Opening', 1, {ts}, {ts})"), []).unwrap();
    db.execute(&format!("INSERT INTO facts (world_id, content, visible_to_players, created_at, updated_at) VALUES (1, 'Dragons fear silver.', 1, {ts}, {ts})"), []).unwrap();
    db.execute("INSERT INTO schematics (world_id, name, slug, is_html, canvas_width, canvas_height, canvas_bg, elements_json, grid_type, grid_config_json) VALUES (1, 'Vault floor', 'vault-floor', 0, 800, 600, 'dark', '[]', 'square', '{}')", []).unwrap();
    db.execute("INSERT INTO random_tables (world_id,name,slug,category,description,entries_json,is_builtin,created_at,updated_at) VALUES (1,'Loot','loot','x','d','[]',0,'2026-12-03','2026-12-03')", []).unwrap();
}

async fn failures(t: &common::TestApp, cookie: &str, paths: &BTreeSet<String>, who: &str) -> Vec<String> {
    let mut bad = vec![];
    for p in paths {
        let (status, _, body) = common::send(&t.app, "GET", p, cookie, None, &[]).await;
        if status.as_u16() >= 500 || body.contains("<h1>Not available here</h1>") {
            if KNOWN.contains(&p.as_str()) {
                continue;
            }
            bad.push(format!("{who} GET {p} -> {status}"));
        }
    }
    bad
}

#[tokio::test]
async fn every_linked_page_answers_for_the_gm_and_the_player() {
    let t = common::start("crawl.db").await;
    seed(&t);
    let mut gm_paths = BTreeSet::new();
    for start in ["/", "/entities", "/settings"] {
        let (_, _, body) = common::send(&t.app, "GET", start, &t.gm, None, &[]).await;
        hrefs(&body, &mut gm_paths);
    }
    assert!(gm_paths.len() > 10, "the crawl found only {} links", gm_paths.len());
    let mut bad = failures(&t, &t.gm, &gm_paths, "gm").await;

    common::add_user(&t, 50, "p@example.test", "player");
    let cookie = common::login(&t, "p@example.test", "pw-p@example.test").await;
    let mut player_paths = BTreeSet::new();
    let (status, _, body) = common::send(&t.app, "GET", "/", &cookie, None, &[]).await;
    assert_eq!(status, StatusCode::OK);
    hrefs(&body, &mut player_paths);
    bad.extend(failures(&t, &cookie, &player_paths, "player").await);

    let viewer = nd_perm::allow::Viewer { is_gm: false, active_role: Some("player".into()), active_world_id: Some(1) };
    // GM-only pages. The gate itself refuses /settings; /background-jobs, /workbench and /export pass the gate (they are in the player-safe
    // list) and the page handler then refuses a player: 403, or 501 where the gateway has no player version. Never a 200 page.
    for path in ["/settings", "/background-jobs", "/workbench", "/export"] {
        let gate = nd_perm::allow::gate_allows(&viewer, "GET", path);
        let (status, headers, _) = common::send(&t.app, "GET", path, &cookie, None, &[]).await;
        let to_login = status.is_redirection() && headers.get("location").map_or(false, |l| l.to_str().unwrap_or("").starts_with("/login"));
        if !gate {
            assert!(status == StatusCode::FORBIDDEN || to_login, "player GET {path} -> {status}");
        } else {
            assert!(status != StatusCode::OK, "player GET {path} answers 200 although it is a GM page");
        }
    }
    assert!(bad.is_empty(), "pages that fail:\n{}", bad.join("\n"));
}
