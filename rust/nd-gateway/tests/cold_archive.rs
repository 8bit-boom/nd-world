//! "Archive for cold storage" (docs/COMPRESSION_PLAN.md, pass 9): opened with the real `7z`, it must give back the server's files and database.
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::{add_user, login, send, start, TestApp};
use serde_json::{json, Value};

fn db(t: &TestApp) -> rusqlite::Connection {
    rusqlite::Connection::open(&t.cfg.db_path).unwrap()
}

/// The real 7-Zip. CI and the developers' machines have it; without it the test that needs it is skipped, unless the tools are required.
fn seven_zip() -> Option<&'static str> {
    let found = ["7z", "7za", "7zz"].into_iter().find(|p| Command::new(p).arg("--help").output().is_ok_and(|o| o.status.success()));
    assert!(found.is_some() || std::env::var("ND_REQUIRE_BACKUP_TOOLS").is_err(), "7z is not installed");
    found
}

async fn call(t: &TestApp, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Value) {
    let (s, _, out) = send(&t.app, method, path, &t.gm, body, &[]).await;
    (s, serde_json::from_str(&out).unwrap_or(Value::String(out)))
}

async fn finished(t: &TestApp) -> Value {
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let (_, v) = call(t, "GET", "/api/cold-archive", None).await;
        if v["job"].is_null() && !v["last"].is_null() {
            return v;
        }
        assert!(Instant::now() < deadline, "{v}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn write(dir: &Path, rel: &str, bytes: &[u8]) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 24) as u8
        })
        .collect()
}

fn tree(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(at) = stack.pop() {
        for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                out.insert(e.path().strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(e.path()).unwrap());
            }
        }
    }
    out
}

fn seed(t: &TestApp) {
    let d = t.dir.path();
    write(d, "uploads/portraits/Алва.png", &noise(1, 1_500_000));
    write(d, "uploads/video/intro.mp4", &noise(2, 900_000));
    write(d, "uploads/notes/rules.txt", "roll 2d6\n".repeat(5000).as_bytes());
    write(d, "uploads/notes/empty.txt", b"");
    write(d, "maps/harbor.json", br#"{"world_id":1}"#);
    // half-made files are not part of it
    write(d, "uploads/_chunks/half", b"x");
    db(t).execute("INSERT INTO entities (world_id, kind, name, body) VALUES (1, 'npc', 'Alva', 'keeps the light')", []).unwrap();
}

/// Makes an archive, unpacks it with 7z and compares everything with the server.
async fn round_trip(name: &str, part_mb: u64, password: &str) -> Option<(TestApp, Value)> {
    let seven = seven_zip()?;
    let t = start(name).await;
    seed(&t);
    let mut live = tree(&t.dir.path().join("uploads"));
    live.remove(Path::new("_chunks/half"));
    let before = (tree(&t.dir.path().join("uploads")), tree(&t.dir.path().join("maps")));
    let (s, v) = call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": part_mb, "password": password, "password_confirm": password}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let v = finished(&t).await;
    assert_eq!(v["last"]["ok"], true, "{v}");
    assert_eq!((tree(&t.dir.path().join("uploads")), tree(&t.dir.path().join("maps"))), before, "the server's files are not touched");

    // the parts as they are downloaded
    let away = tempfile::tempdir().unwrap();
    let parts: Vec<String> = v["archive"]["parts"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect();
    for name in &parts {
        std::fs::copy(t.dir.path().join("cold_archive/current").join(name), away.path().join(name)).unwrap();
    }
    let (s, headers, sums) = send(&t.app, "GET", "/api/cold-archive/part/SHA256SUMS.txt", &t.gm, None, &[]).await;
    assert_eq!(s, StatusCode::OK);
    assert!(headers["content-disposition"].to_str().unwrap().starts_with("attachment"));
    assert_eq!(sums.lines().count(), parts.len());
    for line in sums.lines() {
        let (hash, name) = line.split_once("  ").unwrap();
        use sha2::Digest;
        assert_eq!(format!("{:x}", sha2::Sha256::digest(std::fs::read(away.path().join(name)).unwrap())), hash);
    }
    let out = away.path().join("out");
    let run = Command::new(seven).arg("x").arg("-y").arg(format!("-p{password}")).arg(format!("-o{}", out.display())).arg(away.path().join(&parts[0])).output().unwrap();
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert_eq!(tree(&out.join("uploads")), live);
    assert_eq!(tree(&out.join("maps")), before.1);
    let manifest: Value = serde_json::from_slice(&std::fs::read(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["app"], "nd-world");
    let restored = rusqlite::Connection::open(out.join("world.db")).unwrap();
    let body: String = restored.query_row("SELECT body FROM entities WHERE name = 'Alva'", [], |r| r.get(0)).unwrap();
    assert_eq!(body, "keeps the light");
    if !password.is_empty() {
        let wrong = Command::new(seven).arg("l").arg("-pnot-it").arg(away.path().join(&parts[0])).output().unwrap();
        assert!(!wrong.status.success(), "the names are hidden too");
    }
    // getting it back as the docs say: unpacked into restore_staging/, applied at the next start
    let data = t.dir.path();
    std::fs::remove_dir_all(data.join("uploads")).unwrap();
    std::fs::remove_dir_all(data.join("maps")).unwrap();
    db(&t).execute("DELETE FROM entities", []).unwrap();
    let again = data.join("restore_staging");
    let run = Command::new(seven).arg("x").arg("-y").arg(format!("-p{password}")).arg(format!("-o{}", again.display())).arg(away.path().join(&parts[0])).output().unwrap();
    assert!(run.status.success());
    nd_gateway::restore::apply_staged(&t.cfg);
    assert_eq!(tree(&data.join("uploads")), live);
    assert_eq!(tree(&data.join("maps")), before.1);
    let body: String = db(&t).query_row("SELECT body FROM entities WHERE name = 'Alva'", [], |r| r.get(0)).unwrap();
    assert_eq!(body, "keeps the light");
    Some((t, v))
}

#[tokio::test]
async fn parts_open_with_7z_and_a_damaged_one_is_reported() {
    let Some((t, v)) = round_trip("cold_parts.db", 1, "").await else { return };
    let parts = v["archive"]["parts"].as_array().unwrap();
    assert!(parts.len() >= 3 && parts[0]["name"].as_str().unwrap().ends_with(".7z.001"), "{parts:?}");
    // noise does not shrink, text does
    assert!(parts.iter().map(|p| p["size"].as_u64().unwrap()).sum::<u64>() < 2_400_000 + 900_000);
    let (_, ok) = call(&t, "POST", "/api/cold-archive/check", Some(json!({}))).await;
    assert_eq!(ok["damaged"], json!([]), "{ok}");
    // one at a time
    assert_eq!(call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": 0}))).await.0, StatusCode::CONFLICT);

    let home = t.dir.path().join("cold_archive/current");
    let (second, third) = (parts[1]["name"].as_str().unwrap(), parts[2]["name"].as_str().unwrap());
    let mut bytes = std::fs::read(home.join(second)).unwrap();
    bytes[1000] ^= 1;
    std::fs::write(home.join(second), bytes).unwrap();
    std::fs::remove_file(home.join(third)).unwrap();
    let (_, bad) = call(&t, "POST", "/api/cold-archive/check", Some(json!({}))).await;
    assert_eq!(bad["damaged"], json!([second, third]), "{bad}");

    assert_eq!(call(&t, "POST", "/api/cold-archive/delete", Some(json!({}))).await.0, StatusCode::OK);
    assert!(!home.exists() && t.dir.path().join("uploads/video/intro.mp4").is_file());
    let (_, backups) = call(&t, "GET", "/api/auto-backup", None).await;
    assert_ne!(backups["last_job"]["ok"], false, "deleting is not reported as a failed job: {backups}");
}

#[tokio::test]
async fn one_file_with_a_password_opens_with_7z() {
    let Some((_, v)) = round_trip("cold_password.db", 0, "a long password").await else { return };
    assert_eq!(v["archive"]["parts"].as_array().unwrap().len(), 1);
    assert_eq!(v["archive"]["encrypted"], true);
}

#[tokio::test]
async fn only_the_gm_and_only_with_room_and_nothing_half_made_is_offered() {
    let t = start("cold_refused.db").await;
    seed(&t);
    add_user(&t, 2, "player@example.test", "player");
    let player = login(&t, "player@example.test", "pw-player@example.test").await;
    for (method, path) in [("POST", "/export/cold-archive"), ("GET", "/api/cold-archive"), ("POST", "/api/cold-archive/check"), ("POST", "/api/cold-archive/delete"), ("GET", "/api/cold-archive/part/SHA256SUMS.txt")] {
        let (s, _, out) = send(&t.app, method, path, &player, None, &[]).await;
        assert!(s == StatusCode::FORBIDDEN || s == StatusCode::UNAUTHORIZED, "{path}: {s} {out}");
    }
    let (_, _, hub) = send(&t.app, "GET", "/export", &t.gm, None, &[("accept", "text/html")]).await;
    assert!(hub.contains("Same quality, nothing is deleted. Makes a complete copy to keep elsewhere. It does not replace the automatic backups"));
    assert!(hub.contains("Deletes this archive from the server. Downloaded copies are not affected. This cannot be undone here."));

    // what a stop in the middle leaves is not offered, and goes
    write(t.dir.path(), "cold_archive/partial/nd-world-1.7z", b"half");
    assert!(call(&t, "GET", "/api/cold-archive", None).await.1["archive"].is_null());
    assert!(!t.dir.path().join("cold_archive/partial").exists());
    assert_eq!(call(&t, "GET", "/api/cold-archive/part/nd-world-1.7z", None).await.0, StatusCode::NOT_FOUND);

    // a mistyped password
    let (s, v) = call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": 0, "password": "secret", "password_confirm": "secrte"}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert!(call(&t, "GET", "/api/cold-archive", None).await.1["job"].is_null());

    // a file far larger than the disk (it takes no room: it is all holes)
    let huge = std::fs::File::create(t.dir.path().join("uploads/huge.bin")).unwrap();
    huge.set_len(1 << 43).unwrap();
    assert_eq!(call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": 0}))).await.0, StatusCode::ACCEPTED);
    let v = finished(&t).await;
    assert_eq!(v["last"]["ok"], false, "{v}");
    assert!(v["last"]["error"].as_str().unwrap().contains("Not enough free disk space"), "{v}");
    assert!(v["archive"].is_null() && !t.dir.path().join("cold_archive/partial").exists());
}

#[tokio::test]
async fn a_download_can_be_resumed_and_what_was_left_out_is_said() {
    let t = start("cold_range.db").await;
    seed(&t);
    std::os::unix::fs::symlink(t.dir.path().join("maps"), t.dir.path().join("uploads/linked")).unwrap();
    assert_eq!(call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": 0}))).await.0, StatusCode::ACCEPTED);
    let v = finished(&t).await;
    assert_eq!(v["last"]["ok"], true, "{v}");
    assert_eq!(v["archive"]["skipped"], json!(["uploads/linked"]));
    let name = v["archive"]["parts"][0]["name"].as_str().unwrap();
    let whole = std::fs::read(t.dir.path().join("cold_archive/current").join(name)).unwrap();
    let path = format!("/api/cold-archive/part/{name}");
    let get = |range: &'static str| {
        let (app, gm, path) = (t.app.clone(), t.gm.clone(), path.clone());
        async move {
            let request = axum::http::Request::get(path).header("cookie", gm).header("range", range).body(axum::body::Body::empty()).unwrap();
            let response = tower::ServiceExt::oneshot(app, request).await.unwrap();
            let status = response.status();
            let of = response.headers().get("content-range").map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            (status, of, axum::body::to_bytes(response.into_body(), 1 << 26).await.unwrap().to_vec())
        }
    };
    let n = whole.len();
    let (status, of, body) = get("bytes=100-").await;
    assert_eq!((status, of), (StatusCode::PARTIAL_CONTENT, format!("bytes 100-{}/{n}", n - 1)));
    assert!(body == whole[100..]);
    let (status, _, body) = get("bytes=0-9").await;
    assert_eq!((status, body), (StatusCode::PARTIAL_CONTENT, whole[..10].to_vec()));
    let (status, _, body) = get("bytes=-5").await;
    assert_eq!((status, body), (StatusCode::PARTIAL_CONTENT, whole[n - 5..].to_vec()));
    assert_eq!(get("bytes=999999999-").await.0, StatusCode::RANGE_NOT_SATISFIABLE);
}

#[tokio::test]
async fn a_password_is_stretched_as_7zip_does_with_one_salt_and_a_new_iv_each_time() {
    let t = start("cold_kdf.db").await;
    write(t.dir.path(), "uploads/notes/a.txt", b"one");
    write(t.dir.path(), "uploads/notes/b.txt", b"two");
    let (s, v) = call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": 0, "password": "pw", "password_confirm": "pw"}))).await;
    assert_eq!(s, StatusCode::ACCEPTED, "{v}");
    let v = finished(&t).await;
    assert_eq!(v["last"]["ok"], true, "{v}");
    let path = t.dir.path().join("cold_archive/current").join(v["archive"]["parts"][0]["name"].as_str().unwrap());
    let reader = sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::from("pw")).unwrap();
    let (mut salts, mut ivs, mut blocks) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new(), 0);
    for coder in reader.archive().blocks.iter().flat_map(|b| &b.coders).filter(|c| c.encoder_method_id() == [0x06, 0xf1, 0x07, 0x01]) {
        let p = coder.properties();
        assert_eq!(p[0] & 0x3f, 19, "rounds of key derivation");
        let salt = usize::from((p[0] >> 7) + (p[1] >> 4));
        salts.insert(p[2..2 + salt].to_vec());
        ivs.insert(p[2 + salt..].to_vec());
        blocks += 1;
    }
    assert!(blocks >= 4, "{blocks}");
    assert_eq!((salts.len(), ivs.len()), (1, blocks));
}

/// Unpacked only in part, or damaged: the start changes nothing and keeps the folder.
#[tokio::test]
async fn a_half_unpacked_archive_changes_nothing() {
    let Some(seven) = seven_zip() else { return };
    let t = start("cold_half.db").await;
    seed(&t);
    assert_eq!(call(&t, "POST", "/export/cold-archive", Some(json!({"part_mb": 0}))).await.0, StatusCode::ACCEPTED);
    let v = finished(&t).await;
    let archive = t.dir.path().join("cold_archive/current").join(v["archive"]["parts"][0]["name"].as_str().unwrap());
    let data = t.dir.path().to_path_buf();
    let staging = data.join("restore_staging");
    db(&t).execute("UPDATE entities SET body = 'changed since' WHERE name = 'Alva'", []).unwrap();
    write(&data, "uploads/video/intro.mp4", b"a newer video");
    let unpack = || {
        let _ = std::fs::remove_dir_all(&staging);
        assert!(Command::new(seven).arg("x").arg("-y").arg(format!("-o{}", staging.display())).arg(&archive).output().unwrap().status.success());
    };
    let untouched = |what: &str| {
        nd_gateway::restore::apply_staged(&t.cfg);
        let body: String = db(&t).query_row("SELECT body FROM entities WHERE name = 'Alva'", [], |r| r.get(0)).unwrap();
        assert_eq!(body, "changed since", "{what}");
        assert_eq!(std::fs::read(data.join("uploads/video/intro.mp4")).unwrap(), b"a newer video", "{what}");
        assert!(staging.is_dir(), "{what}: kept");
    };
    type Damage = fn(&Path);
    let damages: [(&str, Damage); 6] = [
        ("a file cut short", |s| {
            let f = std::fs::File::options().write(true).open(s.join("uploads/video/intro.mp4")).unwrap();
            f.set_len(1000).unwrap();
        }),
        ("a file missing", |s| std::fs::remove_file(s.join("uploads/portraits/Алва.png")).unwrap()),
        ("world.db cut short", |s| std::fs::write(s.join("world.db"), b"").unwrap()),
        ("no world.db yet", |s| std::fs::remove_file(s.join("world.db")).unwrap()),
        ("no manifest", |s| std::fs::remove_file(s.join("manifest.json")).unwrap()),
        ("unpacked one folder down", |s| {
            let inner = s.with_extension("inner");
            std::fs::rename(s, &inner).unwrap();
            std::fs::create_dir_all(s).unwrap();
            std::fs::rename(&inner, s.join("nd-world")).unwrap();
        }),
    ];
    for (what, damage) in damages {
        unpack();
        damage(&staging);
        untouched(what);
    }
    unpack();
    std::fs::remove_file(staging.join("uploads/notes/rules.txt")).unwrap();
    nd_gateway::restore::apply_staged(&t.cfg);
    let (_, _, hub) = send(&t.app, "GET", "/export", &t.gm, None, &[("accept", "text/html")]).await;
    assert!(hub.contains("Restore not applied") && hub.contains("uploads/notes/rules.txt is missing or not whole"), "the GM is told why");
    // an empty folder is still tidied away
    std::fs::remove_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    nd_gateway::restore::apply_staged(&t.cfg);
    assert!(!staging.exists());
}
