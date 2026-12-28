//! Automatic backups with the real restic and rclone: who may use them, a round trip on a folder, over WebDAV and SFTP (served by rclone on 127.0.0.1),
//! restores, secrets, and the Dropbox / OneDrive settings. Without the two programs the tests that need them are skipped, unless
//! ND_REQUIRE_BACKUP_TOOLS is set (CI), where their absence is a failure.
mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{add_user, login, send, send_multipart, start, TestApp};
use nd_gateway::auto_backup::{engine, job, settings};
use serde_json::{json, Value};

const API: &str = "/api/backups/auto";

fn tools() -> bool {
    let there = engine::tool("restic").is_some() && engine::tool("rclone").is_some();
    assert!(there || std::env::var_os("ND_REQUIRE_BACKUP_TOOLS").is_none(), "restic and rclone are required here");
    if !there {
        eprintln!("skipped: restic / rclone are not installed (docker/fetch-backup-tools.sh)");
    }
    there
}

async fn get(t: &TestApp, path: &str) -> (StatusCode, Value) {
    let (s, _, body) = send(&t.app, "GET", path, &t.gm, None, &[]).await;
    (s, serde_json::from_str(&body).unwrap_or(Value::String(body)))
}

async fn post(t: &TestApp, path: &str, body: Value) -> (StatusCode, Value) {
    let (s, _, text) = send(&t.app, "POST", path, &t.gm, Some(body), &[]).await;
    (s, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

async fn ok(t: &TestApp, path: &str, body: Value) -> Value {
    let (s, v) = post(t, path, body).await;
    assert!(s.is_success(), "{path}: {s} {v}");
    v
}

/// Waits for the job that was just started and returns how it ended.
async fn finished(t: &TestApp) -> Value {
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        let (_, v) = get(t, API).await;
        if v["job"].is_null() {
            return v["last_job"].clone();
        }
        assert!(Instant::now() < deadline, "the job did not finish: {v}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn run(t: &TestApp) -> Value {
    ok(t, &format!("{API}/run"), json!({})).await;
    finished(t).await
}

async fn passphrase(t: &TestApp) -> String {
    let p = ok(t, &format!("{API}/passphrase"), json!({})).await["passphrase"].as_str().unwrap().to_string();
    ok(t, &format!("{API}/passphrase/confirm"), json!({"saved": true})).await;
    p
}

async fn destination(t: &TestApp, kind: &str, path: &str, fields: Value) -> String {
    let v = ok(t, &format!("{API}/destinations"), json!({"kind": kind, "name": format!("my {kind}"), "path": path, "encrypted": true, "enabled": true, "fields": fields})).await;
    v["id"].as_str().unwrap().to_string()
}

async fn snapshots(t: &TestApp, id: &str) -> Vec<Value> {
    let (s, v) = get(t, &format!("{API}/destinations/{id}/snapshots")).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    v["snapshots"].as_array().unwrap().clone()
}

fn db(t: &TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

fn count(t: &TestApp, sql: &str) -> i64 {
    db(t).query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Bytes that compression cannot shrink, the same every time.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn write(dir: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p
}

/// World 1 with entries that point at each other, a picture, a file map, and a second world that must not travel with it.
fn seed(t: &TestApp) {
    let c = db(t);
    c.execute_batch(
        "INSERT INTO entities (id, world_id, kind, name, image_url, body) VALUES
            (101, 1, 'npc', 'Alva', 'uploads/portraits/alva.png', 'Friend of [Bram](/entity/102)'),
            (102, 1, 'npc', 'Bram', '', 'see /static/x and uploads/portraits/alva.png');
         INSERT INTO entity_links (source_id, target_id) VALUES (101, 102);
         INSERT INTO worlds (id, slug, name) VALUES (2, 'other', 'Other world');
         INSERT INTO entities (id, world_id, kind, name, image_url, body) VALUES (201, 2, 'npc', 'Zed secret-of-world-two', 'uploads/portraits/zed.png', '');",
    )
    .unwrap();
    let data = t.dir.path();
    write(data, "uploads/portraits/alva.png", &noise(1, 600_000));
    write(data, "uploads/portraits/zed.png", &noise(2, 300_000));
    write(data, "maps/harbor.json", json!({"world_id": 1, "slug": "harbor", "name": "Harbor", "pins": [{"entity_id": 101, "x": 1}]}).to_string().as_bytes());
}

struct Served(Child);
impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `rclone serve <protocol>` of a folder on a free port of this machine.
fn serve(protocol: &str, dir: &Path) -> (Served, u16) {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new(engine::tool("rclone").unwrap())
        .args(["serve", protocol, dir.to_str().unwrap(), "--addr", &format!("127.0.0.1:{port}"), "--user", "gm", "--pass", "nas-password-1"])
        .env("RCLONE_CONFIG", "/dev/null")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let served = Served(child);
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "rclone serve {protocol} did not start");
        std::thread::sleep(Duration::from_millis(100));
    }
    (served, port)
}

#[tokio::test]
async fn only_the_gm_reaches_any_of_it() {
    let t = start("ab_gm.db").await;
    add_user(&t, 2, "player@example.test", "player");
    add_user(&t, 3, "assistant@example.test", "assistant");
    add_user(&t, 4, "owner@example.test", "owner");
    let mut cookies = vec![(String::new(), StatusCode::UNAUTHORIZED)];
    for who in ["player", "assistant", "owner"] {
        let email = format!("{who}@example.test");
        cookies.push((login(&t, &email, &format!("pw-{email}")).await, StatusCode::FORBIDDEN));
    }
    let routes = [
        ("GET", "".to_string()),
        ("POST", "/settings".into()),
        ("POST", "/passphrase".into()),
        ("POST", "/passphrase/confirm".into()),
        ("POST", "/destinations".into()),
        ("POST", "/destinations/0a0a/delete".into()),
        ("POST", "/destinations/0a0a/test".into()),
        ("POST", "/run".into()),
        ("POST", "/identity".into()),
        ("GET", "/discover".into()),
        ("GET", "/estimate".into()),
        ("POST", "/discover".into()),
        ("POST", "/shares".into()),
        ("GET", "/destinations/0a0a/snapshots".into()),
        ("POST", "/destinations/0a0a/restore".into()),
        ("GET", "/download/w-export.json".into()),
    ];
    for (cookie, expected) in &cookies {
        for (method, path) in &routes {
            let body = (*method == "POST").then(|| json!({}));
            let (s, _, text) = send(&t.app, method, &format!("{API}{path}"), cookie, body, &[]).await;
            // the gateway may turn a signed-out or member request away before the handler does
            assert!(s == *expected || s == StatusCode::FORBIDDEN || s == StatusCode::UNAUTHORIZED, "{method} {path}: {s} {text}");
        }
        let (s, _, text) = send(&t.app, "GET", "/export/auto-backup", cookie, None, &[("accept", "text/html")]).await;
        assert!(s != StatusCode::OK && !text.contains("ab-form"), "the page: {s}");
    }
    let (s, _, page) = send(&t.app, "GET", "/export/auto-backup", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(page.contains("ab-form") && page.contains("auto-backup.js") && page.contains("rclone authorize \"dropbox\"") && page.contains("rclone authorize \"onedrive\""));
    let (_, _, hub) = send(&t.app, "GET", "/export", &t.gm, None, &[]).await;
    assert!(hub.contains("/export/auto-backup"));
    // a form from elsewhere is not JSON
    let (s, _, _) = common::send_form(&t.app, &format!("{API}/run"), &t.gm, "destination=x").await;
    assert!(s == StatusCode::UNSUPPORTED_MEDIA_TYPE || s == StatusCode::FORBIDDEN, "{s}");
}

#[tokio::test]
async fn settings_are_checked_and_secrets_stay_on_the_server() {
    let t = start("ab_settings.db").await;
    let (_, v) = get(&t, API).await;
    assert_eq!(v["schedule"]["mode"], "off");
    assert_eq!(v["passphrase"]["exists"], false);
    assert_eq!(v["destinations"], json!([]));

    // an encrypted destination cannot be saved before there is a passphrase to encrypt with
    let (s, v) = post(&t, &format!("{API}/destinations"), json!({"kind": "local", "name": "d", "path": "/nowhere-nd", "encrypted": true, "enabled": true, "fields": {}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");

    let p = ok(&t, &format!("{API}/passphrase"), json!({})).await["passphrase"].as_str().unwrap().to_string();
    assert!(p.len() >= 24, "{p}");
    assert_eq!(get(&t, API).await.1["passphrase"]["value"], json!(p), "shown until the GM says it is saved");
    assert_eq!(post(&t, &format!("{API}/passphrase/confirm"), json!({})).await.0, StatusCode::BAD_REQUEST);
    ok(&t, &format!("{API}/passphrase/confirm"), json!({"saved": true})).await;
    assert_eq!(post(&t, &format!("{API}/passphrase"), json!({})).await.0, StatusCode::BAD_REQUEST, "never a second one over it");
    let (_, v) = get(&t, API).await;
    assert!(!v.to_string().contains(&p));

    for bad in [
        json!({"kind": "local", "name": "d", "path": t.dir.path().join("inside").to_str().unwrap(), "fields": {}}),
        json!({"kind": "local", "name": "d", "path": "relative/path", "fields": {}}),
        json!({"kind": "nope", "name": "d", "fields": {}}),
        json!({"kind": "rclone", "name": "d", "fields": {"section": "[x]\ntype = local\n"}}),
        json!({"kind": "rclone", "name": "d", "fields": {"section": "[x]\ntype = sftp\nhost = h\nssh = /bin/sh -c id\n"}}),
    ] {
        let (s, v) = post(&t, &format!("{API}/destinations"), bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad} {v}");
    }
    for bad in [json!({"schedule": {"mode": "hourly", "hour": 1}}), json!({"schedule": {"mode": "daily", "hour": 24}}), json!({"keep": {"daily": -1, "weekly": 0, "monthly": 0}})] {
        assert_eq!(post(&t, &format!("{API}/settings"), bad).await.0, StatusCode::BAD_REQUEST);
    }
    ok(&t, &format!("{API}/settings"), json!({"schedule": {"mode": "weekly", "hour": "3", "weekday": "2"}, "keep": {"daily": 2, "weekly": 1, "monthly": 1}, "check_days": 3, "worlds": false})).await;
    let (_, v) = get(&t, API).await;
    assert_eq!((v["schedule"]["mode"].clone(), v["schedule"]["hour"].clone(), v["worlds"].clone()), (json!("weekly"), json!(3), json!(false)));
}

#[cfg(unix)]
fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn token(access: &str, refresh: &str, expiry: &str) -> String {
    json!({"access_token": access, "token_type": "bearer", "refresh_token": refresh, "expiry": expiry}).to_string()
}

#[tokio::test]
async fn dropbox_and_onedrive_get_the_settings_rclone_needs_and_keep_a_renewed_token() {
    if !tools() {
        return;
    }
    let t = start("ab_cloud.db").await;
    passphrase(&t).await;

    // a stand-in for Microsoft Graph: it answers which drive the pasted token is for
    let graph = axum::Router::new().route(
        "/me/drive",
        axum::routing::get(|headers: axum::http::HeaderMap| async move {
            if headers.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer od-access-secret") {
                (StatusCode::OK, axum::Json(json!({"id": "b!DRIVE123", "driveType": "business"})))
            } else {
                (StatusCode::UNAUTHORIZED, axum::Json(json!({})))
            }
        }),
    );
    std::env::set_var("ND_GRAPH_URL", common::mock_studio(graph).await);

    let od = token("od-access-secret", "od-refresh-secret", "2099-01-01T00:00:00Z");
    let od_id = destination(&t, "onedrive", "", json!({"token": od, "drive_id": "", "drive_type": ""})).await;
    let od_conf = settings::conf_path(&t.cfg, &od_id);
    let text = std::fs::read_to_string(&od_conf).unwrap();
    for line in ["[nd]", "type = onedrive", "drive_id = b!DRIVE123", "drive_type = business", "od-refresh-secret"] {
        assert!(text.contains(line), "{line} in {text}");
    }
    assert_eq!(mode(&od_conf), 0o600);

    // a token Microsoft refuses, and no drive given by hand: say what to do, save nothing
    let (s, v) = post(&t, &format!("{API}/destinations"), json!({"kind": "onedrive", "name": "x", "fields": {"token": token("stale", "r", "2000-01-01T00:00:00Z")}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(v["detail"].as_str().unwrap().contains("Drive ID"), "{v}");
    // given by hand, nothing is asked
    let manual = destination(&t, "onedrive", "x", json!({"token": token("stale", "r", "2000-01-01T00:00:00Z"), "drive_id": "HAND42", "drive_type": "personal"})).await;
    assert!(std::fs::read_to_string(settings::conf_path(&t.cfg, &manual)).unwrap().contains("drive_id = HAND42"));

    let db_token = token("db-access-secret", "db-refresh-secret", "2000-01-01T00:00:00Z");
    let dropbox = destination(&t, "dropbox", "", json!({"token": format!("Paste the following into your remote machine --->\n{db_token}\n<---End paste")})).await;
    let conf = settings::conf_path(&t.cfg, &dropbox);
    let text = std::fs::read_to_string(&conf).unwrap();
    assert!(text.contains("type = dropbox") && text.contains(&format!("token = {db_token}")), "{text}");
    assert_eq!(mode(&conf), 0o600);

    // what the page gets says a token is there, never what it is
    let (_, v) = get(&t, API).await;
    let shown = v.to_string();
    for secret in ["od-access-secret", "od-refresh-secret", "db-access-secret", "db-refresh-secret"] {
        assert!(!shown.contains(secret), "{secret}");
    }
    assert!(shown.contains("b!DRIVE123") && shown.contains("\"secrets_saved\":[\"token\"]"), "{shown}");

    // rclone renews an expired token and writes it into the same file; the stand-in token server is on this machine
    let renewals = axum::Router::new().fallback(|| async { axum::Json(json!({"access_token": "db-access-renewed", "token_type": "bearer", "refresh_token": "db-refresh-renewed", "expires_in": 14400})) });
    let url = common::mock_studio(renewals).await;
    std::fs::write(&conf, format!("{}token_url = {url}/token\n", std::fs::read_to_string(&conf).unwrap())).unwrap();
    let rclone = engine::tool("rclone").unwrap();
    let conf_for_child = conf.clone();
    tokio::task::spawn_blocking(move || {
        // the listing itself cannot work: every proxy is a closed port, so nothing leaves this machine
        let _ = Command::new(rclone)
            .args(["lsd", "nd:", "--retries", "1", "--low-level-retries", "1", "--contimeout", "2s", "--timeout", "3s"])
            .env("RCLONE_CONFIG", &conf_for_child)
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("HTTP_PROXY", "http://127.0.0.1:9")
            .env("NO_PROXY", "127.0.0.1")
            .env_remove("no_proxy")
            .env_remove("https_proxy")
            .env_remove("http_proxy")
            .output();
    })
    .await
    .unwrap();
    let text = std::fs::read_to_string(&conf).unwrap();
    assert!(text.contains("db-refresh-renewed") && text.contains("db-access-renewed"), "the renewed token is kept: {text}");
    assert_eq!(mode(&conf), 0o600);

    // changing the name without pasting again keeps the renewed one
    ok(&t, &format!("{API}/destinations"), json!({"id": dropbox, "kind": "dropbox", "name": "renamed", "path": "", "encrypted": true, "enabled": true, "fields": {"token": ""}})).await;
    assert!(std::fs::read_to_string(&conf).unwrap().contains("db-refresh-renewed"));
    ok(&t, &format!("{API}/destinations/{dropbox}/delete"), json!({})).await;
    assert!(!conf.exists());
}

// a theme picture and a session's media are named twice (by the database and by their folder): staging them must not touch the live file
#[tokio::test]
async fn a_backup_run_leaves_the_live_files_as_they_were() {
    if !tools() {
        return;
    }
    let t = start("ab_live.db").await;
    seed(&t);
    let data = t.dir.path();
    let theme = write(data, "uploads/themes/1/banner.png", &noise(7, 4_000));
    let media = write(data, "uploads/session_media/9/take.webm", &noise(8, 4_000));
    db(&t)
        .execute_batch(
            "UPDATE worlds SET theme_json = '{\"banner\":\"/uploads/themes/1/banner.png\"}' WHERE id = 1;
             INSERT INTO game_sessions (id, world_id, title) VALUES (9, 1, 'Night');
             UPDATE entities SET body = 'hear /uploads/session_media/9/take.webm' WHERE id = 101;",
        )
        .unwrap();
    passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    destination(&t, "local", away.path().join("repo").to_str().unwrap(), json!({})).await;
    let done = run(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(std::fs::read(theme).unwrap(), noise(7, 4_000));
    assert_eq!(std::fs::read(media).unwrap(), noise(8, 4_000));
}

#[tokio::test]
async fn a_folder_round_trip_uploads_only_changes_and_restores() {
    if !tools() {
        return;
    }
    let t = start("ab_local.db").await;
    seed(&t);
    let secret = passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let id = destination(&t, "local", repo.to_str().unwrap(), json!({})).await;

    let v = ok(&t, &format!("{API}/destinations/{id}/test"), json!({})).await;
    assert_eq!(v["repository"], false, "{v}");

    let first = run(&t).await;
    assert_eq!(first["ok"], true, "{first}");
    let one = first["result"]["destinations"][0].clone();
    assert_eq!(one["ok"], true, "{first}");
    assert!(one["added_bytes"].as_u64().unwrap() > 800_000, "{first}");
    assert_eq!(one["worlds"], 2);
    assert_eq!(ok(&t, &format!("{API}/destinations/{id}/test"), json!({})).await["repository"], true);

    // nothing changed: nothing but bookkeeping is stored
    let again = run(&t).await;
    let added = again["result"]["destinations"][0]["added_bytes"].as_u64().unwrap();
    assert!(added < 100_000, "unchanged data was stored again: {again}");

    // one new picture: about that much, not everything
    write(t.dir.path(), "uploads/portraits/new.png", &noise(9, 200_000));
    db(&t).execute("UPDATE entities SET image_url = 'uploads/portraits/new.png' WHERE id = 102", []).unwrap();
    let third = run(&t).await;
    let added = third["result"]["destinations"][0]["added_bytes"].as_u64().unwrap();
    assert!((200_000..500_000).contains(&added), "{third}");

    let list = snapshots(&t, &id).await;
    let full = list.iter().find(|s| s["kind"] == "full").expect("a full snapshot").clone();
    let world = list.iter().find(|s| s["kind"] == "world" && s["world"]["id"] == 1).expect("a snapshot of world 1").clone();

    // the import file
    ok(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": world["id"], "action": "world_download"})).await;
    let done = finished(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    let name = done["result"]["download"].as_str().unwrap().to_string();
    let (s, _, file) = send(&t.app, "GET", &format!("{API}/download/{name}"), &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(file.contains("Alva") && file.contains("Bram") && !file.contains("secret-of-world-two"), "{file}");

    // as a new world: the old one is untouched and the copy points only at itself
    write(t.dir.path(), "uploads/portraits/alva.png", b"changed since the backup");
    let worlds_before = count(&t, "SELECT COUNT(*) FROM worlds");
    ok(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": world["id"], "action": "world_import"})).await;
    let done = finished(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    let new_world = done["result"]["world"]["id"].as_i64().unwrap();
    assert_eq!(count(&t, "SELECT COUNT(*) FROM worlds"), worlds_before + 1);
    assert_eq!(count(&t, "SELECT COUNT(*) FROM entities WHERE world_id = 1"), 2);
    let c = db(&t);
    let (alva, image, body): (i64, String, String) = c.query_row("SELECT id, image_url, body FROM entities WHERE world_id = ?1 AND name = 'Alva'", [new_world], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    let bram: i64 = c.query_row("SELECT id FROM entities WHERE world_id = ?1 AND name = 'Bram'", [new_world], |r| r.get(0)).unwrap();
    assert!(alva != 101 && bram != 102);
    assert_eq!(body, format!("Friend of [Bram](/entity/{bram})"));
    assert_eq!(c.query_row("SELECT target_id FROM entity_links WHERE source_id = ?1", [alva], |r| r.get::<_, i64>(0)).unwrap(), bram);
    // the file that has since changed is left alone and the copy has its own
    assert_eq!(std::fs::read(t.dir.path().join("uploads/portraits/alva.png")).unwrap(), b"changed since the backup");
    assert!(image.contains("alva-w"), "{image}");
    assert_eq!(std::fs::read(t.dir.path().join(&image)).unwrap(), noise(1, 600_000));
    let map: Value = serde_json::from_slice(&std::fs::read(t.dir.path().join("maps/harbor-2.json")).unwrap()).unwrap();
    assert_eq!((map["world_id"].as_i64(), map["pins"][0]["entity_id"].as_i64()), (Some(new_world), Some(alva)));

    // the whole server: staged, confirmed by name, applied at the next start
    db(&t).execute_batch("DELETE FROM entity_links WHERE source_id = 101; DELETE FROM entities WHERE id = 101;").unwrap();
    let confirm = get(&t, API).await.1["confirm_name"].as_str().unwrap().to_string();
    let (s, _) = post(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": full["id"], "action": "full", "confirm": "wrong"})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    ok(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": full["id"], "action": "full", "confirm": confirm})).await;
    let done = finished(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(get(&t, API).await.1["restore_waiting"], true);
    let (s, _, hub) = send(&t.app, "GET", "/export", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK, "the page still opens with a restore waiting");
    assert!(hub.contains("/admin/backup/restore/cancel"));
    assert_eq!(count(&t, "SELECT COUNT(*) FROM entities WHERE id = 101"), 0, "nothing changes before the restart");
    nd_gateway::restore::apply_staged(&t.cfg);
    assert_eq!(count(&t, "SELECT COUNT(*) FROM entities WHERE id = 101"), 1);
    assert_eq!(std::fs::read(t.dir.path().join("uploads/portraits/alva.png")).unwrap(), noise(1, 600_000));

    // the files in the repository are encrypted
    for entry in walk(&repo) {
        let bytes = std::fs::read(&entry).unwrap();
        assert!(!contains(&bytes, b"secret-of-world-two") && !contains(&bytes, secret.as_bytes()), "{}", entry.display());
    }

    // the disk is gone: the run fails, no empty repository takes its place, and the GM is told
    std::fs::rename(&repo, away.path().join("moved")).unwrap();
    let failed = run(&t).await;
    assert_eq!(failed["ok"], false, "{failed}");
    assert!(failed["error"].as_str().unwrap().contains("is gone"), "{failed}");
    assert!(!repo.join("config").exists());
    let (_, _, page) = send(&t.app, "GET", "/export", &t.gm, None, &[]).await;
    assert!(page.contains("nd-backup-warning") && page.contains("my local"), "the GM is warned on every page");
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn a_nas_over_webdav_and_sftp() {
    if !tools() {
        return;
    }
    let t = start("ab_nas.db").await;
    seed(&t);
    passphrase(&t).await;
    let dav = tempfile::tempdir().unwrap();
    let ssh = tempfile::tempdir().unwrap();
    let (_dav, dav_port) = serve("webdav", dav.path());
    let (_ssh, ssh_port) = serve("sftp", ssh.path());
    let web = destination(&t, "webdav", "backups", json!({"url": format!("http://127.0.0.1:{dav_port}"), "user": "gm", "pass": "nas-password-1"})).await;
    let sftp = destination(&t, "sftp", "backups", json!({"host": "127.0.0.1", "port": ssh_port.to_string(), "user": "gm", "pass": "nas-password-1"})).await;
    let done = run(&t).await;
    for d in done["result"]["destinations"].as_array().unwrap() {
        assert_eq!(d["ok"], true, "{done}");
    }
    assert!(dav.path().join("backups/config").is_file() && ssh.path().join("backups/config").is_file());
    for id in [&web, &sftp] {
        let list = snapshots(&t, id).await;
        assert!(list.iter().any(|s| s["kind"] == "full") && list.iter().any(|s| s["kind"] == "world"), "{list:?}");
    }
    // the world comes back over the network too
    let world = snapshots(&t, &sftp).await.into_iter().find(|s| s["world"]["id"] == 1).unwrap();
    ok(&t, &format!("{API}/destinations/{sftp}/restore"), json!({"snapshot": world["id"], "action": "world_import"})).await;
    let back = finished(&t).await;
    assert_eq!(back["ok"], true, "{back}");

    // a wrong password says so without repeating it
    let bad = destination(&t, "webdav", "backups", json!({"url": format!("http://127.0.0.1:{dav_port}"), "user": "gm", "pass": "not-the-password-77"})).await;
    let (s, v) = post(&t, &format!("{API}/destinations/{bad}/test"), json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(!v.to_string().contains("not-the-password-77"), "{v}");
}

#[tokio::test]
async fn retention_a_wrong_passphrase_and_one_job_at_a_time() {
    if !tools() {
        return;
    }
    let t = start("ab_keep.db").await;
    seed(&t);
    passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let path = away.path().join("repo");
    let id = destination(&t, "local", path.to_str().unwrap(), json!({})).await;
    ok(&t, &format!("{API}/settings"), json!({"keep": {"daily": 1, "weekly": 0, "monthly": 0}, "check_days": 1})).await;
    for n in 0..3 {
        write(t.dir.path(), "uploads/portraits/alva.png", &noise(20 + n, 1000));
        assert_eq!(run(&t).await["ok"], true);
    }
    let list = snapshots(&t, &id).await;
    assert_eq!(list.iter().filter(|s| s["kind"] == "full").count(), 1, "{list:?}");
    assert_eq!(list.iter().filter(|s| s["world"]["id"] == 1).count(), 1, "{list:?}");
    assert!(get(&t, API).await.1["destinations"][0]["last"]["check_at"].as_i64().unwrap() > 0);

    // the same folder with another passphrase does not open, and is not written over
    let other = ok(&t, &format!("{API}/destinations"), json!({"kind": "local", "name": "other", "path": path.to_str().unwrap(), "encrypted": true, "enabled": false,
        "passphrase": "aaaaaa-bbbbbb-cccccc-dddddd", "fields": {}})).await["id"].as_str().unwrap().to_string();
    let (s, v) = post(&t, &format!("{API}/destinations/{other}/test"), json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(!v.to_string().contains("aaaaaa-bbbbbb"), "{v}");

    let slot = job::Slot::take(&t.cfg, "backup").expect("free");
    assert_eq!(post(&t, &format!("{API}/run"), json!({})).await.0, StatusCode::CONFLICT);
    assert_eq!(post(&t, &format!("{API}/destinations/{id}/test"), json!({})).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&t, &format!("{API}/destinations/{id}/delete"), json!({})).await.0, StatusCode::BAD_REQUEST);
    drop(slot);
}

/// Every download the app offers, unpacked, holds no passphrase and no destination password; neither does what is backed up.
#[tokio::test]
async fn no_download_carries_the_passphrase_or_a_destination_password() {
    let t = start("ab_secrets.db").await;
    seed(&t);
    let secret = passphrase(&t).await;
    if engine::tool("rclone").is_none() {
        return;
    }
    destination(&t, "webdav", "backups", json!({"url": "http://127.0.0.1:9", "user": "gm", "pass": "nas-password-zz9", "bearer_token": "bearer-zz9-secret"})).await;
    let obscured = std::fs::read_to_string(settings::conf_path(&t.cfg, &settings::load(&t.cfg).unwrap().destinations[0].id)).unwrap();
    let obscured = obscured.lines().find_map(|l| l.strip_prefix("pass = ")).unwrap().to_string();
    assert_ne!(obscured, "nas-password-zz9");
    let needles = [secret.as_str(), "nas-password-zz9", "bearer-zz9-secret", obscured.as_str()];

    for path in ["/admin/backup.zip", "/worlds/1/export", "/export/training.ndtrain", "/api/backups/auto", "/export/auto-backup", "/export"] {
        let response = tower::ServiceExt::oneshot(
            t.app.clone(),
            axum::http::Request::builder().uri(path).header("cookie", &t.gm).body(axum::body::Body::empty()).unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 64 << 20).await.unwrap();
        let mut parts = vec![(path.to_string(), bytes.to_vec())];
        if bytes.starts_with(b"PK") {
            let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes.to_vec())).unwrap();
            for i in 0..zip.len() {
                let mut f = zip.by_index(i).unwrap();
                assert!(!f.name().contains("auto_backup") && !f.name().contains("rclone"), "{path}: {}", f.name());
                let mut data = vec![];
                std::io::Read::read_to_end(&mut f, &mut data).unwrap();
                parts.push((format!("{path}:{}", f.name()), data));
            }
        }
        for (name, data) in parts {
            for needle in needles {
                assert!(!contains(&data, needle.as_bytes()), "{name} carries a secret");
            }
        }
    }
    // and the staged copies that go into the repository
    let snapshot = nd_gateway::auto_backup::stage::full(&t.cfg).unwrap();
    for path in &snapshot.paths {
        let files = if path.is_dir() { walk(path) } else { vec![path.clone()] };
        for f in files {
            assert!(!f.components().any(|c| c.as_os_str() == "auto_backup") || f.components().any(|c| c.as_os_str() == "stage"), "{}", f.display());
            let data = std::fs::read(&f).unwrap();
            for needle in needles {
                assert!(!contains(&data, needle.as_bytes()), "{} carries a secret", f.display());
            }
        }
    }
}

/// restic on a folder, as another program (or an older version of this one) would use it.
fn restic(repo: &Path, password: &str, args: &[&str]) -> String {
    let out = Command::new(engine::tool("restic").unwrap()).arg("-r").arg(repo).args(args).env("RESTIC_PASSWORD", password).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A second destination on the same folder with a passphrase made elsewhere.
async fn shared(t: &TestApp, path: &Path, passphrase: &str) -> String {
    ok(t, &format!("{API}/destinations"), json!({"kind": "local", "name": "shared", "path": path.to_str().unwrap(), "encrypted": true, "enabled": true, "passphrase": passphrase, "fields": {}}))
        .await["id"].as_str().unwrap().to_string()
}

async fn keep_one(t: &TestApp) {
    ok(t, &format!("{API}/settings"), json!({"keep": {"daily": 1, "weekly": 0, "monthly": 0}})).await;
}

#[tokio::test]
async fn servers_sharing_a_destination_never_remove_each_others_backups() {
    if !tools() {
        return;
    }
    let (a, b) = (start("ab_one.db").await, start("ab_two.db").await);
    seed(&a);
    let secret = passphrase(&a).await;
    passphrase(&b).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let on_a = destination(&a, "local", repo.to_str().unwrap(), json!({})).await;
    keep_one(&a).await;
    keep_one(&b).await;
    assert_eq!(run(&a).await["ok"], true);
    // and one made before servers had names of their own
    let old = tempfile::tempdir().unwrap();
    write(old.path(), "stage/full/manifest.json", b"{}");
    restic(&repo, &secret, &["backup", "--host", "nd-world", "--tag", "full", old.path().to_str().unwrap()]);

    let on_b = shared(&b, &repo, &secret).await;
    assert_eq!(run(&b).await["ok"], true);
    assert_eq!(run(&b).await["ok"], true);

    let fulls: Vec<Value> = snapshots(&b, &on_b).await.into_iter().filter(|s| s["kind"] == "full").collect();
    let count_of = |server: &str| fulls.iter().filter(|s| s["server"] == server).count();
    assert_eq!((count_of("this"), count_of("other"), count_of("unnamed")), (1, 1, 1), "{fulls:?}");
    assert_ne!(settings::instance(&a.cfg).unwrap(), settings::instance(&b.cfg).unwrap());
    // and A's, with its world, is still A's own
    assert!(snapshots(&a, &on_a).await.iter().any(|s| s["kind"] == "world" && s["server"] == "this"));
}

#[tokio::test]
async fn a_copied_data_folder_gets_its_own_name_and_a_cloned_one_stops_removing() {
    let t = start("ab_copy.db").await;
    let first = settings::instance(&t.cfg).unwrap();
    assert_eq!(settings::instance(&t.cfg).unwrap(), first, "the same folder keeps its name");
    // a copy of the file is another file: what a copied data folder looks like
    let file = settings::base(&t.cfg).join("instance");
    let copy = file.with_extension("copy");
    std::fs::copy(&file, &copy).unwrap();
    std::fs::rename(&copy, &file).unwrap();
    let second = settings::instance(&t.cfg).unwrap();
    assert_ne!(first, second);
    if !tools() {
        return;
    }

    // a clone that keeps inodes (a disk image) looks the same: it is noticed by the snapshots this server did not make
    seed(&t);
    let secret = passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let id = destination(&t, "local", repo.to_str().unwrap(), json!({})).await;
    keep_one(&t).await;
    assert_eq!(run(&t).await["ok"], true);
    let other = tempfile::tempdir().unwrap();
    write(other.path(), "stage/full/manifest.json", b"{}");
    restic(&repo, &secret, &["backup", "--host", &job::host(&second), "--tag", "full", other.path().to_str().unwrap()]);
    let done = run(&t).await;
    assert_eq!(done["result"]["destinations"][0]["shared_identity"], true, "{done}");
    let fulls = snapshots(&t, &id).await.iter().filter(|s| s["kind"] == "full").count();
    assert_eq!(fulls, 3, "nothing is removed while another writes under this name");
    let (_, _, page) = send(&t.app, "GET", "/export", &t.gm, None, &[]).await;
    assert!(page.contains("nd-backup-warning"));

    let fresh = ok(&t, &format!("{API}/identity"), json!({})).await["server_id"].as_str().unwrap().to_string();
    assert_ne!(fresh, second);
    assert_eq!(run(&t).await["ok"], true);
    assert_eq!(run(&t).await["result"]["destinations"][0]["shared_identity"], false);
    let list = snapshots(&t, &id).await;
    assert_eq!(list.iter().filter(|s| s["kind"] == "full" && s["server"] == "this").count(), 1, "{list:?}");
    assert_eq!(list.iter().filter(|s| s["kind"] == "full" && s["server"] == "other").count(), 3, "{list:?}");
}

async fn restore_world(t: &TestApp, destination: &str, world: i64) -> Value {
    let snap = snapshots(t, destination).await.into_iter().find(|s| s["world"]["id"] == world).expect("a world snapshot");
    ok(t, &format!("{API}/destinations/{destination}/restore"), json!({"snapshot": snap["id"], "action": "world_import"})).await;
    let done = finished(t).await;
    assert_eq!(done["ok"], true, "{done}");
    done["result"].clone()
}

#[tokio::test]
async fn a_restored_world_has_its_own_files_maps_and_links() {
    if !tools() {
        return;
    }
    let t = start("ab_own.db").await;
    seed(&t);
    let data = t.dir.path();
    write(data, "uploads/portraits/old map (1) [draft].png", &noise(5, 5000));
    write(data, "uploads/theirs/secret.png", &noise(6, 5000));
    // a schematic with the same name as the file map, and another world's map at the name a second "harbor" would take
    write(data, "maps/harbor-2.json", json!({"world_id": 2, "slug": "harbor-2", "name": "Theirs"}).to_string().as_bytes());
    let theirs = std::fs::read(data.join("maps/harbor-2.json")).unwrap();
    let c = db(&t);
    c.execute_batch(
        "INSERT INTO schematics (id, group_id, world_id, name, slug, image_url) VALUES (301, NULL, 1, 'Deck', 'harbor', '/uploads/portraits/alva.png');
         UPDATE entities SET image_url = '/uploads/portraits/alva.png',
            body = 'Map /maps/harbor, deck /maps/schematic/harbor, ![old](/uploads/portraits/old map (1) [draft].png) and /uploads/theirs/secret.png' WHERE id = 101;
         UPDATE entities SET image_url = '/uploads/theirs/secret.png' WHERE id = 102;
         CREATE TABLE IF NOT EXISTS upload_owners (path TEXT PRIMARY KEY, world_id INTEGER, user_id INTEGER, created_at INTEGER);
         INSERT OR REPLACE INTO upload_owners (path, world_id, user_id, created_at) VALUES ('theirs/secret', 2, 0, 0);",
    )
    .unwrap();
    passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let id = destination(&t, "local", away.path().join("repo").to_str().unwrap(), json!({})).await;
    assert_eq!(run(&t).await["ok"], true);
    let report = restore_world(&t, &id, 1).await;
    let world = report["world"]["id"].as_i64().unwrap();
    let (image, body): (String, String) = c.query_row("SELECT image_url, body FROM entities WHERE world_id = ?1 AND name = 'Alva'", [world], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();

    // its own picture, under a name of its own although the original is unchanged on disk
    assert_ne!(image, "/uploads/portraits/alva.png");
    assert_eq!(std::fs::read(data.join(image.trim_start_matches('/'))).unwrap(), noise(1, 600_000));
    // a name with spaces and brackets came along and its link moved
    assert!(!body.contains("(1) [draft].png)"), "{body}");
    let start_at = body.find("![old](/").unwrap() + 8;
    let moved = &body[start_at..body.find(".png)").unwrap() + 4];
    assert_eq!(std::fs::read(data.join(moved)).unwrap(), noise(5, 5000), "{body}");

    // the file map and the schematic of one name stay two things; the other world's map is untouched
    assert_eq!(std::fs::read(data.join("maps/harbor-2.json")).unwrap(), theirs);
    assert!(body.contains("Map /maps/harbor-3, deck /maps/schematic/harbor-2,"), "{body}");
    assert!(data.join("maps/harbor-3.json").is_file());

    // naming another world's picture did not make it this world's: no copy, and no file column that deleting the copy would delete
    let other: String = c.query_row("SELECT image_url FROM entities WHERE world_id = ?1 AND name = 'Bram'", [world], |r| r.get(0)).unwrap();
    assert_eq!(other, "", "{report}");
    assert!(body.contains("and /uploads/theirs/secret.png"));
    assert!(walk(&data.join("uploads")).iter().filter(|p| std::fs::read(p).unwrap() == noise(6, 5000)).count() == 1);

    // deleting the original world leaves the copy whole
    let (s, _, text) = common::send_form(&t.app, "/worlds/1/delete", &t.gm, "").await;
    assert!(s.is_success() || s.is_redirection(), "{s} {text}");
    assert_eq!(count(&t, "SELECT COUNT(*) FROM worlds WHERE id = 1"), 0, "{text}");
    assert!(!data.join("uploads/portraits/alva.png").exists(), "the original world's picture went with it");
    assert!(data.join(image.trim_start_matches('/')).is_file() && data.join(moved).is_file() && data.join("maps/harbor-3.json").is_file());
}

#[tokio::test]
async fn one_world_that_cannot_be_copied_does_not_stop_the_backup() {
    if !tools() {
        return;
    }
    let t = start("ab_partial.db").await;
    seed(&t);
    add_user(&t, 2, "odd@example.test", "player");
    db(&t).execute_batch("UPDATE world_memberships SET world_id = 2 WHERE user_id = 2; UPDATE users SET email = X'FF00' WHERE id = 2;").unwrap();
    passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let id = destination(&t, "local", away.path().join("repo").to_str().unwrap(), json!({})).await;
    let done = run(&t).await;
    assert_eq!(done["ok"], false, "{done}");
    assert!(done["error"].as_str().unwrap().contains("Other world"), "{done}");
    let list = snapshots(&t, &id).await;
    assert!(list.iter().any(|s| s["kind"] == "full") && list.iter().any(|s| s["world"]["id"] == 1), "{list:?}");
    assert!(!list.iter().any(|s| s["world"]["id"] == 2));
}

#[tokio::test]
async fn a_restore_cut_off_after_the_commit_is_finished_at_the_next_start() {
    use nd_gateway::auto_backup::world_import::{recover, write_journal, Journal};
    let t = start("ab_journal.db").await;
    let data = t.dir.path();
    let slug: String = db(&t).query_row("SELECT slug FROM worlds WHERE id = 1", [], |r| r.get(0)).unwrap();
    let note = |world: i64, slug: &str, name: &str| {
        let scratch = settings::base(&t.cfg).join("restore").join(name);
        write(&scratch, "a.png", b"restored");
        write(&scratch, "b.png", b"restored too");
        let moves = vec![(scratch.join("a.png"), data.join(format!("uploads/{name}-a.png"))), (scratch.join("b.png"), data.join("uploads/kept.png"))];
        write_journal(&t.cfg, &Journal { world, slug: slug.into(), scratch: scratch.clone(), moves }).unwrap();
        scratch
    };
    write(data, "uploads/kept.png", b"already here");
    let made = note(1, &slug, "made");
    let never = note(99, "never-made", "never");
    recover(&t.cfg);
    assert_eq!(std::fs::read(data.join("uploads/made-a.png")).unwrap(), b"restored");
    assert!(!data.join("uploads/never-a.png").exists());
    assert_eq!(std::fs::read(data.join("uploads/kept.png")).unwrap(), b"already here", "nothing is written over");
    assert!(!made.exists() && !never.exists());
    assert_eq!(std::fs::read_dir(settings::base(&t.cfg).join("import")).unwrap().count(), 0);
}

#[tokio::test]
async fn the_import_file_says_what_it_does_and_holds_pictures_from_subfolders() {
    let t = start("ab_export.db").await;
    seed(&t);
    db(&t).execute("UPDATE entities SET image_url = '/uploads/portraits/alva.png' WHERE id = 101", []).unwrap();
    let (s, _, file) = send(&t.app, "GET", "/worlds/1/export", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(file.contains("data:image/png;base64,"), "a picture in a subfolder of uploads is in the file");
    let (_, _, page) = send(&t.app, "GET", "/export/auto-backup", &t.gm, None, &[]).await;
    assert!(page.contains("have the same name and kind"));
}

#[tokio::test]
async fn files_deleted_during_a_run_are_still_backed_up() {
    let t = start("ab_links.db").await;
    seed(&t);
    let staged = nd_gateway::auto_backup::stage::full(&t.cfg).unwrap();
    std::fs::remove_file(t.dir.path().join("uploads/portraits/alva.png")).unwrap();
    let uploads = staged.paths.iter().find(|p| p.ends_with("stage/files/uploads")).expect("a linked tree");
    assert_eq!(std::fs::read(uploads.join("portraits/alva.png")).unwrap(), noise(1, 600_000));
    nd_gateway::auto_backup::stage::clean(&t.cfg);
    assert!(!uploads.exists());
    assert!(t.dir.path().join("uploads/portraits/zed.png").is_file(), "removing the links leaves the files");
}

#[tokio::test]
async fn addresses_and_folders_that_would_leak_or_loop_are_refused() {
    let t = start("ab_addr.db").await;
    passphrase(&t).await;
    // a link to the data folder, followed by a folder that does not exist yet
    let away = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(t.dir.path(), away.path().join("link")).unwrap();
    let (s, v) = post(&t, &format!("{API}/destinations"), json!({"kind": "local", "name": "d", "path": away.path().join("link/new/repo").to_str().unwrap(), "fields": {}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    if engine::tool("rclone").is_none() {
        return;
    }
    let (s, v) = post(&t, &format!("{API}/destinations"), json!({"kind": "webdav", "name": "w", "fields": {"url": "http://me:secret@nas.local/dav"}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    let id = destination(&t, "webdav", "b", json!({"url": "http://nas.local:5005", "user": "gm", "pass": "nas-password-1"})).await;
    let change = |url: &str, user: &str, pass: &str| json!({"id": id, "kind": "webdav", "name": "w", "path": "b", "fields": {"url": url, "user": user, "pass": pass}});
    for (url, user) in [("http://elsewhere.example", "gm"), ("http://nas.local:5005", "other")] {
        let (s, v) = post(&t, &format!("{API}/destinations"), change(url, user, "")).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "the saved password must not follow to a new address: {v}");
    }
    ok(&t, &format!("{API}/destinations"), change("http://nas.local:5005", "gm", "")).await;
    ok(&t, &format!("{API}/destinations"), change("http://elsewhere.example", "gm", "typed-again-1")).await;
}

/// World 1 with a session, recordings, music, a video and a text file beside its pictures. Returns the entries' own files.
fn seed_media(t: &TestApp) {
    seed(t);
    let data = t.dir.path();
    write(data, "uploads/audio/theme.MP3", &noise(11, 200_000));
    write(data, "uploads/video/intro.mp4", &noise(12, 250_000));
    write(data, "uploads/live/71/r1/000000.webm", &noise(13, 100_000));
    write(data, "uploads/session_media/71/photo.png", &noise(14, 50_000));
    write(data, "uploads/session_media/71/clip.MOV", &noise(15, 60_000));
    write(data, "uploads/notes/rules.txt", b"roll 2d6");
    db(t).execute_batch(
        "INSERT INTO game_sessions (id, world_id, title) VALUES (71, 1, 'Night one');
         INSERT INTO audio_clips (world_id, name, file_url) VALUES (1, 'Theme', '/uploads/audio/theme.MP3');
         INSERT INTO video_clips (world_id, name, file_url) VALUES (1, 'Intro', '/uploads/video/intro.mp4');
         UPDATE entities SET image_url = '/uploads/portraits/alva.png' WHERE id = 101;
         CREATE TABLE IF NOT EXISTS upload_owners (path TEXT PRIMARY KEY, world_id INTEGER, user_id INTEGER, created_at INTEGER);
         INSERT OR REPLACE INTO upload_owners VALUES ('portraits/alva', 1, 0, 0), ('audio/theme', 1, 0, 0), ('video/intro', 1, 0, 0), ('notes/rules', 1, 0, 0);",
    )
    .unwrap();
}

async fn set_content(t: &TestApp, id: &str, repo: &Path, content: &str) {
    ok(t, &format!("{API}/destinations"), json!({"id": id, "kind": "local", "name": "my local", "path": repo.to_str().unwrap(), "encrypted": true, "enabled": true, "content": content, "fields": {}})).await;
}

/// The files a snapshot holds, by their path below uploads/ or maps/.
fn listed(repo: &Path, password: &str, id: &str) -> Vec<String> {
    restic(repo, password, &["ls", "--json", id])
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["type"] == "file")
        .filter_map(|v| v["path"].as_str().map(|p| p.to_string()))
        .filter_map(|p| ["/uploads/", "/maps/"].iter().find_map(|r| p.split_once(r).map(|(_, rest)| format!("{}{rest}", &r[1..]))).or_else(|| p.ends_with("world.db").then(|| "world.db".into())))
        .collect()
}

#[tokio::test]
async fn each_choice_sends_its_files_and_never_pushes_out_complete_backups() {
    if !tools() {
        return;
    }
    let t = start("ab_content.db").await;
    seed_media(&t);
    let secret = passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let id = destination(&t, "local", repo.to_str().unwrap(), json!({})).await;
    keep_one(&t).await;
    let (s, v) = post(&t, &format!("{API}/destinations"), json!({"kind": "local", "name": "x", "path": away.path().join("x").to_str().unwrap(), "content": "photos", "fields": {}})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(get(&t, API).await.1["destinations"][0]["content"], "all");
    let (_, e) = get(&t, &format!("{API}/estimate")).await;
    assert!(e["all"].as_u64() > e["no_av"].as_u64() && e["no_av"].as_u64() > e["data"].as_u64(), "{e}");

    assert_eq!(run(&t).await["ok"], true);
    let everything = ["uploads/audio/theme.MP3", "uploads/video/intro.mp4", "uploads/live/71/r1/000000.webm", "uploads/session_media/71/clip.MOV", "uploads/session_media/71/photo.png", "uploads/portraits/alva.png", "uploads/notes/rules.txt", "maps/harbor.json", "world.db"];
    let newest = |list: &[Value], kind: &str, content: &str| list.iter().find(|s| s["kind"] == kind && s["content"] == content && (kind == "full" || s["world"]["id"] == 1)).cloned().unwrap_or_else(|| panic!("{kind} {content}: {list:?}"));
    let complete = newest(&snapshots(&t, &id).await, "full", "all");
    let has = listed(&repo, &secret, complete["id"].as_str().unwrap());
    for f in everything {
        assert!(has.contains(&f.to_string()), "{f}: {has:?}");
    }

    for (content, expect) in [
        ("no_av", &["uploads/session_media/71/photo.png", "uploads/portraits/alva.png", "uploads/notes/rules.txt", "maps/harbor.json", "world.db"][..]),
        ("data", &["uploads/notes/rules.txt", "maps/harbor.json", "world.db"][..]),
    ] {
        set_content(&t, &id, &repo, content).await;
        assert_eq!(run(&t).await["ok"], true);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(run(&t).await["ok"], true);
        let list = snapshots(&t, &id).await;
        for kind in ["full", "world"] {
            let snap = newest(&list, kind, content);
            let has = listed(&repo, &secret, snap["id"].as_str().unwrap());
            for f in everything.iter().filter(|f| **f != "uploads/portraits/zed.png") {
                // a world's copy holds only what is the world's
                if kind == "full" || !f.starts_with("uploads/notes") {
                    assert_eq!(has.contains(&f.to_string()), expect.contains(f), "{content} {kind} {f}: {has:?}");
                }
            }
            assert_eq!(list.iter().filter(|s| s["kind"] == kind && s["content"] == content && (kind == "full" || s["world"]["id"] == 1)).count(), 1, "keep one of its own: {list:?}");
            newest(&list, kind, "all");
        }
        let last = get(&t, API).await.1["destinations"][0]["last"].clone();
        assert_eq!(last["content"], content);
        assert!(last["omitted_files"].as_u64().unwrap() >= 4 && last["omitted_bytes"].as_u64().unwrap() > 600_000, "{last}");
    }
    assert!(!settings::base(&t.cfg).join("stage/files-data").exists());
}

#[tokio::test]
async fn restoring_a_partial_backup_takes_nothing_away() {
    if !tools() {
        return;
    }
    let t = start("ab_partial_restore.db").await;
    seed_media(&t);
    passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let id = destination(&t, "local", repo.to_str().unwrap(), json!({})).await;
    set_content(&t, &id, &repo, "data").await;
    assert_eq!(run(&t).await["ok"], true);
    let list = snapshots(&t, &id).await;
    let world = list.iter().find(|s| s["kind"] == "world" && s["world"]["id"] == 1).unwrap()["id"].clone();
    let full = list.iter().find(|s| s["kind"] == "full").unwrap()["id"].clone();
    let data = t.dir.path().to_path_buf();
    // the video is gone from this server since
    std::fs::remove_file(data.join("uploads/video/intro.mp4")).unwrap();
    let restore = |snapshot: Value, action: &'static str, confirm: String| {
        let (t, id) = (&t, id.clone());
        async move {
            ok(t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": snapshot, "action": action, "confirm": confirm})).await;
            let done = finished(t).await;
            assert_eq!(done["ok"], true, "{done}");
            done["result"].clone()
        }
    };

    // the import file: pictures that are here are in it, and importing it keeps what an entry has
    let r = restore(world.clone(), "world_download", String::new()).await;
    assert_eq!(r["content"], "data");
    let (_, _, file) = send(&t.app, "GET", &format!("{API}/download/{}", r["download"].as_str().unwrap()), &t.gm, None, &[]).await;
    assert!(file.contains("data:image/png;base64,"), "{file}");
    std::fs::rename(data.join("uploads/portraits/alva.png"), data.join("alva.aside")).unwrap();
    let r = restore(world.clone(), "world_download", String::new()).await;
    assert!(r["missing"].as_u64().unwrap() >= 2, "{r}");
    let (_, _, file) = send(&t.app, "GET", &format!("{API}/download/{}", r["download"].as_str().unwrap()), &t.gm, None, &[]).await;
    assert!(file.contains("image_omitted"), "{file}");
    db(&t).execute("UPDATE entities SET image_url = '/uploads/portraits/newer.png' WHERE id = 101", []).unwrap();
    let (s, _, text) = send_multipart(&t.app, "/worlds/1/import", &t.gm, &[], Some(("file", "w.json", "application/json", file.into_bytes()))).await;
    assert!(s.is_redirection() || s.is_success(), "{s} {text}");
    let now: String = db(&t).query_row("SELECT image_url FROM entities WHERE id = 101", [], |r| r.get(0)).unwrap();
    assert_eq!(now, "/uploads/portraits/newer.png", "the import did not take the newer picture away");
    std::fs::rename(data.join("alva.aside"), data.join("uploads/portraits/alva.png")).unwrap();
    db(&t).execute("UPDATE entities SET image_url = '/uploads/portraits/alva.png' WHERE id = 101", []).unwrap();

    // as a new world: what is here is copied, what is not stays a link to nothing of anyone's
    let r = restore(world, "world_import", String::new()).await;
    let new = r["world"]["id"].as_i64().unwrap();
    assert_eq!((r["content"].as_str(), r["missing"].as_u64()), (Some("data"), Some(1)), "{r}");
    assert_eq!(r["links_cleared"], 0, "{r}");
    let c = db(&t);
    let url = |sql: &str| -> String { c.query_row(sql, [new], |r| r.get(0)).unwrap() };
    let image = url("SELECT image_url FROM entities WHERE world_id = ?1 AND name = 'Alva'");
    let theme = url("SELECT file_url FROM audio_clips WHERE world_id = ?1");
    let intro = url("SELECT file_url FROM video_clips WHERE world_id = ?1");
    for (mine, original, bytes) in [(&image, "/uploads/portraits/alva.png", noise(1, 600_000)), (&theme, "/uploads/audio/theme.MP3", noise(11, 200_000))] {
        assert!(mine != original && !mine.is_empty(), "{mine}");
        assert_eq!(std::fs::read(data.join(mine.trim_start_matches('/'))).unwrap(), bytes);
        assert_eq!(std::fs::read(data.join(original.trim_start_matches('/'))).unwrap(), bytes, "the original is as it was");
    }
    assert!(!intro.is_empty() && intro != "/uploads/video/intro.mp4" && !data.join(intro.trim_start_matches('/')).exists(), "{intro}");

    // the whole server: nothing on disk is removed or replaced by the lack of it
    let confirm = get(&t, API).await.1["confirm_name"].as_str().unwrap().to_string();
    let r = restore(full, "full", confirm).await;
    assert_eq!((r["content"].as_str(), r["missing"].as_u64()), (Some("data"), Some(1)), "{r}");
    let (_, _, hub) = send(&t.app, "GET", "/export", &t.gm, None, &[]).await;
    assert!(hub.contains("This is a partial backup."));
    nd_gateway::restore::apply_staged(&t.cfg);
    for (file, bytes) in [("uploads/portraits/alva.png", noise(1, 600_000)), ("uploads/audio/theme.MP3", noise(11, 200_000)), ("uploads/live/71/r1/000000.webm", noise(13, 100_000))] {
        assert_eq!(std::fs::read(data.join(file)).unwrap(), bytes, "{file}");
    }
    let restored: String = db(&t).query_row("SELECT file_url FROM video_clips WHERE world_id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(restored, "/uploads/video/intro.mp4", "the reference stays as it was");
}

/// A real picture of this width, the same every time.
fn picture(path: &Path, width: u32, shade: u8) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let img = image::RgbImage::from_fn(width, width / 2, |x, y| image::Rgb([(x % 251) as u8, (y % 241) as u8, shade]));
    image::DynamicImage::ImageRgb8(img).save(path).unwrap();
}

/// Every file below uploads/ and maps/, with its content and time.
fn live_tree(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut out: Vec<_> = ["uploads", "maps"].iter().flat_map(|r| walk(&dir.join(r))).map(|p| (p.clone(), std::fs::read(&p).unwrap(), std::fs::metadata(&p).unwrap().modified().unwrap())).collect();
    out.sort();
    out
}

#[tokio::test]
async fn previews_stay_behind_and_are_made_again() {
    if !tools() {
        return;
    }
    let t = start("ab_previews.db").await;
    seed(&t);
    let data = t.dir.path().to_path_buf();
    let up = data.join("uploads/portraits");
    picture(&up.join("alva.png"), 3000, 1);
    picture(&up.join("alva_thumb.avif"), 440, 1);
    picture(&up.join("alva_display.webp"), 2560, 1);
    // these only look like previews: nothing they could be made from, or too large to be one
    picture(&up.join("lost_thumb.webp"), 100, 2);
    picture(&up.join("own.png"), 900, 3);
    picture(&up.join("own_thumb.webp"), 900, 4);
    db(&t)
        .execute_batch("UPDATE entities SET image_url = '/uploads/portraits/alva.png' WHERE id = 101; UPDATE entities SET body = '/uploads/portraits/lost_thumb.webp /uploads/portraits/own_thumb.webp /uploads/portraits/own.png' WHERE id = 102;")
        .unwrap();
    let secret = passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let id = destination(&t, "local", repo.to_str().unwrap(), json!({})).await;
    assert_eq!(get(&t, API).await.1["skip_previews"], true);

    let before = live_tree(&data);
    let (_, with) = get(&t, &format!("{API}/estimate")).await;
    assert_eq!(run(&t).await["ok"], true);
    assert_eq!(live_tree(&data), before, "a backup changes no file of the server");
    let kept = ["uploads/portraits/alva.png", "uploads/portraits/lost_thumb.webp", "uploads/portraits/own.png", "uploads/portraits/own_thumb.webp"];
    let left = ["uploads/portraits/alva_thumb.avif", "uploads/portraits/alva_display.webp"];
    let list = snapshots(&t, &id).await;
    for snap in list.iter().filter(|s| s["kind"] == "full" || s["world"]["id"] == 1) {
        let has = listed(&repo, &secret, snap["id"].as_str().unwrap());
        assert!(kept.iter().all(|f| has.contains(&f.to_string())), "{has:?}");
        assert!(!left.iter().any(|f| has.contains(&f.to_string())), "{has:?}");
        assert_eq!(snap["content"], "all", "leaving previews out does not make it partial");
    }
    let preview_bytes: u64 = left.iter().map(|f| std::fs::metadata(data.join(f)).unwrap().len()).sum();

    // switched off: they go along
    ok(&t, &format!("{API}/settings"), json!({"skip_previews": false})).await;
    let (_, without) = get(&t, &format!("{API}/estimate")).await;
    assert_eq!(without["all"].as_u64().unwrap() - with["all"].as_u64().unwrap(), preview_bytes);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(run(&t).await["ok"], true);
    let newest = snapshots(&t, &id).await.into_iter().find(|s| s["kind"] == "full").unwrap();
    let has = listed(&repo, &secret, newest["id"].as_str().unwrap());
    assert!(left.iter().all(|f| has.contains(&f.to_string())), "{has:?}");

    // a world from the backup without previews: its pictures get new thumbnails
    let world = list.iter().find(|s| s["kind"] == "world" && s["world"]["id"] == 1).unwrap()["id"].clone();
    ok(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": world, "action": "world_import"})).await;
    let done = finished(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    let image: String = db(&t).query_row("SELECT image_url FROM entities WHERE world_id = ?1 AND name = 'Alva'", [done["result"]["world"]["id"].as_i64().unwrap()], |r| r.get(0)).unwrap();
    let copy = data.join(image.trim_start_matches('/'));
    let thumb = copy.with_file_name(format!("{}_thumb.avif", copy.file_stem().unwrap().to_str().unwrap()));
    assert_ne!(copy, up.join("alva.png"));
    let deadline = Instant::now() + Duration::from_secs(60);
    while !thumb.is_file() {
        assert!(Instant::now() < deadline, "no thumbnail for {image}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // the whole server, over a picture that has changed since: its old previews would show the new one, so they go
    let full = list.iter().find(|s| s["kind"] == "full").unwrap()["id"].clone();
    let original = std::fs::read(up.join("alva.png")).unwrap();
    picture(&up.join("alva.png"), 3000, 200);
    picture(&up.join("alva_thumb.avif"), 440, 200);
    let own_thumb = std::fs::read(up.join("own_thumb.webp")).unwrap();
    let confirm = get(&t, API).await.1["confirm_name"].as_str().unwrap().to_string();
    ok(&t, &format!("{API}/destinations/{id}/restore"), json!({"snapshot": full, "action": "full", "confirm": confirm})).await;
    assert_eq!(finished(&t).await["ok"], true);
    nd_gateway::restore::apply_staged(&t.cfg);
    assert_eq!(std::fs::read(up.join("alva.png")).unwrap(), original);
    assert!(!up.join("alva_thumb.avif").exists() && !up.join("alva_display.webp").exists(), "stale previews");
    assert_eq!(std::fs::read(up.join("own_thumb.webp")).unwrap(), own_thumb);
}

#[tokio::test]
async fn each_destination_chooses_the_world_copies_and_the_smallest_size() {
    if !tools() {
        return;
    }
    let t = start("ab_per_dest.db").await;
    seed(&t);
    let secret = passphrase(&t).await;
    keep_one(&t).await;
    let away = tempfile::tempdir().unwrap();
    let (first, second) = (away.path().join("one"), away.path().join("two"));
    let one = destination(&t, "local", first.to_str().unwrap(), json!({})).await;
    let two = destination(&t, "local", second.to_str().unwrap(), json!({})).await;
    let save = |id: &str, repo: &Path, more: Value| {
        let mut body = json!({"id": id, "kind": "local", "name": "d", "path": repo.to_str().unwrap(), "encrypted": true, "enabled": true, "fields": {}});
        body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        body
    };
    std::os::unix::fs::symlink(t.dir.path().join("maps"), t.dir.path().join("uploads/linked")).unwrap();
    assert_eq!(run(&t).await["ok"], true);
    let warning = get(&t, API).await.1["destinations"][0]["last"]["warning"].to_string();
    assert!(warning.contains("uploads/linked"), "a link nothing follows is said: {warning}");
    std::fs::remove_file(t.dir.path().join("uploads/linked")).unwrap();
    let worlds = |list: &[Value]| list.iter().filter(|s| s["kind"] == "world").map(|s| s["id"].clone()).collect::<Vec<_>>();
    let before = worlds(&snapshots(&t, &one).await);
    assert_eq!(before.len(), 2);

    ok(&t, &format!("{API}/destinations"), save(&one, &first, json!({"worlds": false, "tight": true}))).await;
    // a change that says nothing about them keeps them
    ok(&t, &format!("{API}/destinations"), save(&one, &first, json!({}))).await;
    let d = get(&t, API).await.1["destinations"][0].clone();
    assert_eq!((d["worlds"].clone(), d["tight"].clone()), (json!(false), json!(true)));
    write(t.dir.path(), "uploads/portraits/new.png", &noise(9, 200_000));
    db(&t).execute("UPDATE entities SET image_url = 'uploads/portraits/new.png', body = 'changed' WHERE id = 102", []).unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let done = run(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    let report = done["result"]["destinations"].as_array().unwrap().clone();
    assert_eq!((report[0]["worlds"].as_u64(), report[1]["worlds"].as_u64()), (Some(0), Some(2)), "{done}");
    assert_eq!(worlds(&snapshots(&t, &one).await), before, "the old world snapshots stay");
    assert!(worlds(&snapshots(&t, &two).await).iter().all(|id| !before.contains(id)));
    restic(&first, &secret, &["check"]);
    assert!(get(&t, API).await.1["destinations"][0]["last"]["free_bytes"].as_u64().unwrap() > 0);

    // null: follow the switch of the schedule again
    ok(&t, &format!("{API}/destinations"), save(&one, &first, json!({"worlds": null}))).await;
    assert!(get(&t, API).await.1["destinations"][0]["worlds"].is_null());
    let v = ok(&t, &format!("{API}/destinations/{two}/test"), json!({})).await;
    assert!(v["free_bytes"].as_u64().unwrap() > 0 && v["warning"].is_null(), "{v}");

    // a destination with nothing there yet and too little room says so, and is not stopped
    let three = destination(&t, "local", away.path().join("three").to_str().unwrap(), json!({})).await;
    let huge = std::fs::File::create(t.dir.path().join("uploads/huge.bin")).unwrap();
    huge.set_len(v["free_bytes"].as_u64().unwrap() * 2).unwrap();
    let v = ok(&t, &format!("{API}/destinations/{three}/test"), json!({})).await;
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["warning"].as_str().unwrap().contains("may not fit"), "{v}");
    std::fs::remove_file(t.dir.path().join("uploads/huge.bin")).unwrap();
}

#[tokio::test]
async fn a_backup_divided_over_two_places_comes_back_whole_and_overwrites_nothing() {
    if !tools() {
        return;
    }
    let t = start("ab_divided.db").await;
    seed_media(&t);
    let data = t.dir.path().to_path_buf();
    write(&data, "uploads/maps/town.png", &noise(16, 30_000));
    let secret = passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let (first, second) = (away.path().join("most"), away.path().join("media"));
    let most = destination(&t, "local", first.to_str().unwrap(), json!({})).await;
    let media = destination(&t, "local", second.to_str().unwrap(), json!({})).await;
    set_content(&t, &most, &first, "no_av").await;
    set_content(&t, &media, &second, "av").await;
    let original = live_tree(&data).into_iter().map(|(p, b, _)| (p, b)).collect::<Vec<_>>();
    let rows = |t: &TestApp| -> Vec<String> {
        let c = db(t);
        let mut q = c.prepare("SELECT id || '|' || name || '|' || COALESCE(image_url,'') || '|' || COALESCE(body,'') FROM entities ORDER BY id").unwrap();
        q.query_map([], |r| r.get(0)).unwrap().flatten().collect()
    };
    let before = rows(&t);
    assert_eq!(run(&t).await["ok"], true);
    let has = |repo: &Path, snap: &Value| listed(repo, &secret, snap["id"].as_str().unwrap());
    let a = snapshots(&t, &most).await.into_iter().find(|s| s["kind"] == "full").unwrap();
    let b = snapshots(&t, &media).await.into_iter().find(|s| s["kind"] == "full").unwrap();
    assert_eq!(b["content"], "av");
    let (in_a, in_b) = (has(&first, &a), has(&second, &b));
    assert!(in_b.contains(&"uploads/audio/theme.MP3".to_string()) && !in_b.contains(&"uploads/portraits/alva.png".to_string()), "{in_b:?}");
    assert!(in_a.contains(&"world.db".to_string()) && in_b.contains(&"world.db".to_string()));
    assert_eq!(in_a.iter().filter(|f| in_b.contains(f)).collect::<Vec<_>>(), [&"world.db".to_string()], "no file is sent twice");
    let left: Vec<_> = std::fs::read_dir(data.join("auto_backup/stage")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("files") || n == "worlds").collect();
    assert!(left.is_empty(), "staged files are removed after a run: {left:?}");

    // the server is lost
    std::fs::remove_dir_all(data.join("uploads")).unwrap();
    std::fs::remove_dir_all(data.join("maps")).unwrap();
    db(&t).execute_batch("DELETE FROM entity_links; DELETE FROM entities").unwrap();
    let confirm = get(&t, API).await.1["confirm_name"].as_str().unwrap().to_string();
    ok(&t, &format!("{API}/destinations/{most}/restore"), json!({"snapshot": a["id"], "action": "full", "confirm": confirm})).await;
    assert_eq!(finished(&t).await["ok"], true);
    nd_gateway::restore::apply_staged(&t.cfg);
    assert_eq!(rows(&t), before);
    assert!(!data.join("uploads/audio/theme.MP3").exists());

    // a file that is here and differs stays as it is
    write(&data, "uploads/video/intro.mp4", b"newer");
    db(&t).execute("UPDATE entities SET name = 'renamed since' WHERE id = 102", []).unwrap();
    let after_a = rows(&t);
    ok(&t, &format!("{API}/destinations/{media}/restore"), json!({"snapshot": b["id"], "action": "add_files"})).await;
    let done = finished(&t).await;
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!((done["result"]["present"].as_u64(), done["result"]["failed"].as_u64()), (Some(1), Some(0)), "{done}");
    assert_eq!(done["result"]["added"].as_u64(), Some(3), "{done}");
    assert_eq!(rows(&t), after_a, "the database is not touched");
    assert_eq!(std::fs::read(data.join("uploads/video/intro.mp4")).unwrap(), b"newer");
    let now = live_tree(&data).into_iter().map(|(p, b, _)| (p, b)).collect::<Vec<_>>();
    let expected: Vec<_> = original.into_iter().map(|(p, b)| if p.ends_with("uploads/video/intro.mp4") { (p, b"newer".to_vec()) } else { (p, b) }).collect();
    assert_eq!(now, expected);

    // the map has a picture of another kind now: the backup's must not come to stand in front of it
    std::fs::remove_file(data.join("uploads/maps/town.png")).unwrap();
    write(&data, "uploads/maps/town.jpg", b"the current map");
    ok(&t, &format!("{API}/destinations/{most}/restore"), json!({"snapshot": a["id"], "action": "add_files"})).await;
    assert_eq!(finished(&t).await["ok"], true);
    assert!(!data.join("uploads/maps/town.png").exists(), "not added beside town.jpg");
}

#[tokio::test]
async fn uploaded_model_files_are_never_sent_and_stay_on_the_server() {
    if !tools() {
        return;
    }
    let t = start("ab_models.db").await;
    seed(&t);
    let data = t.dir.path().to_path_buf();
    write(&data, "uploads/ollama_models/big.gguf", &noise(7, 900_000));
    write(&data, "uploads/ollama_models/_chunks/u1/000000.part", b"half");
    // only the folder at the top is for models
    write(&data, "uploads/portraits/ollama_models/own.txt", b"mine");
    let secret = passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let repo = away.path().join("repo");
    let id = destination(&t, "local", repo.to_str().unwrap(), json!({})).await;
    let before = live_tree(&data);
    let (_, sizes) = get(&t, &format!("{API}/estimate")).await;
    assert!(sizes["all"].as_u64().unwrap() < std::fs::metadata(&t.cfg.db_path).unwrap().len() + 900_000 + 900_000, "{sizes}");
    let (_, cold) = get(&t, "/api/cold-archive").await;
    assert_eq!(cold["source_bytes"].as_u64().unwrap() - sizes["all"].as_u64().unwrap(), 900_000, "the cold storage archive still holds them: {cold}");

    // everything (with and without the filtered copy for previews), then a partial choice
    for (content, skip_previews) in [("all", true), ("all", false), ("no_av", true)] {
        ok(&t, &format!("{API}/settings"), json!({"skip_previews": skip_previews})).await;
        set_content(&t, &id, &repo, content).await;
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(run(&t).await["ok"], true);
        let newest = snapshots(&t, &id).await.into_iter().find(|s| s["kind"] == "full").unwrap();
        let has = listed(&repo, &secret, newest["id"].as_str().unwrap());
        assert!(!has.iter().any(|f| f.starts_with("uploads/ollama_models/")), "{content} {skip_previews}: {has:?}");
        assert!(has.contains(&"uploads/portraits/ollama_models/own.txt".to_string()), "{content}: {has:?}");
        assert!(has.contains(&"uploads/portraits/alva.png".to_string()), "{content}: {has:?}");
        assert_eq!(live_tree(&data), before, "the model files stay on the server");
    }
}

#[tokio::test]
async fn each_destination_can_have_its_own_schedule_and_retention() {
    if !tools() {
        return;
    }
    let t = start("ab_own.db").await;
    seed(&t);
    passphrase(&t).await;
    let away = tempfile::tempdir().unwrap();
    let (one, two) = (away.path().join("one"), away.path().join("two"));
    let save = |repo: &Path, id: &str, schedule: Value, keep: Value| json!({"id": id, "kind": "local", "name": "d", "path": repo.to_str().unwrap(), "encrypted": true, "enabled": true, "fields": {}, "schedule": schedule, "keep": keep});
    let off = json!({"mode": "off", "hour": 3, "weekday": 0});
    let a = ok(&t, &format!("{API}/destinations"), save(&one, "", Value::Null, Value::Null)).await["id"].as_str().unwrap().to_string();
    let b = ok(&t, &format!("{API}/destinations"), save(&two, "", off.clone(), json!({"daily": "1", "weekly": 0, "monthly": 0}))).await["id"].as_str().unwrap().to_string();
    ok(&t, &format!("{API}/settings"), json!({"schedule": {"mode": "daily", "hour": 3}, "worlds": false})).await;
    let (_, v) = get(&t, API).await;
    assert_eq!(v["destinations"][0]["schedule"], Value::Null);
    assert_eq!(v["destinations"][1]["schedule"], off);
    assert_eq!(v["destinations"][1]["keep"], json!({"daily": 1, "weekly": 0, "monthly": 0}));
    // not sent: as it was
    set_content(&t, &b, &two, "all").await;
    assert_eq!(get(&t, API).await.1["destinations"][1]["schedule"], off);
    let bad = post(&t, &format!("{API}/destinations"), save(&two, &b, json!({"mode": "hourly", "hour": 1}), Value::Null)).await;
    assert_eq!(bad.0, StatusCode::BAD_REQUEST, "{}", bad.1);

    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    assert!(nd_gateway::auto_backup::job::tick(&std::sync::Arc::new(t.cfg.clone()), now + 2 * 86400));
    assert_eq!(finished(&t).await["ok"], true);
    assert_eq!(snapshots(&t, &a).await.len(), 1);
    assert!(!two.join("config").exists(), "its own schedule is off: nothing was made there");

    // twice to each by hand, all on one day: the shared numbers keep the newest and the oldest, "1 daily" only the newest
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(run(&t).await["ok"], true);
    }
    assert_eq!(snapshots(&t, &a).await.len(), 2);
    assert_eq!(snapshots(&t, &b).await.len(), 1);
}

/// Dismiss hides the failure banner until something fails again. Needs no restic: the state of a failed run is written directly.
#[tokio::test]
async fn the_failure_banner_can_be_dismissed_until_the_next_failure() {
    let t = start("ab_dismiss.db").await;
    let base = nd_gateway::auto_backup::settings::base(&t.cfg);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("config.json"), json!({"destinations": [{"id": "ab12", "name": "DESKTOP-TEST", "kind": "local", "enabled": true}]}).to_string()).unwrap();
    let failed = |at: i64| std::fs::write(base.join("state.json"), json!({"destinations": {"ab12": {"at": at, "failures": 1}}, "dismissed": dismissed(&base)}).to_string()).unwrap();
    failed(100);
    let page = send(&t.app, "GET", "/export", &t.gm, None, &[]).await.2;
    assert!(page.contains("nd-backup-warning") && page.contains("nd-backup-dismiss"), "{page}");
    let token = page.split("data-token=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
    let (s, _) = post(&t, &format!("{API}/dismiss"), json!({})).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    ok(&t, &format!("{API}/dismiss"), json!({"token": token})).await;
    assert!(!send(&t.app, "GET", "/export", &t.gm, None, &[]).await.2.contains("nd-backup-warning"));
    failed(200);
    assert!(send(&t.app, "GET", "/export", &t.gm, None, &[]).await.2.contains("nd-backup-warning"), "a later failure is shown again");
}

fn dismissed(base: &Path) -> Value {
    std::fs::read(base.join("state.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).map_or(json!(""), |v| v["dismissed"].clone())
}
