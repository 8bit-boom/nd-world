//! A new build takes a verified snapshot before its schema heal; only the newest 3 are kept.
use std::sync::Arc;

fn cfg(dir: &std::path::Path) -> nd_gateway::Config {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    nd_gateway::Config {
        listen: "127.0.0.1:8000".into(), static_dir: repo.join("static"), templates_dir: repo.join("assets/templates"), accel_root: dir.to_path_buf(),
        db_path: dir.join("u.db"), accel_token: String::new(), trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "auth"].iter().map(|s| s.to_string()).collect(), secret_key: Some("k".into()),
    }
}

fn count(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir.join("pre-upgrade")).map(|rd| rd.flatten().count()).unwrap_or(0)
}

#[test]
fn a_new_build_snapshots_before_healing_and_keeps_three() {
    let dir = tempfile::tempdir().unwrap();
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_var("ND_PYTHON_FREE", "1");
    std::env::set_var("GM_EMAIL", "gm@example.test");
    std::env::set_var("GM_PASSWORD", "isolated-test-password");
    std::env::set_var("ND_PBKDF2_ITERATIONS", "1000");
    nd_render::set_paths(repo.join("static"), dir.path().join("uploads"));
    let cfg = Arc::new(cfg(dir.path()));

    std::env::set_var("ND_BUILD", "aaaaaaa");
    nd_gateway::startup::init_db(&cfg);
    assert_eq!(count(dir.path()), 0, "a fresh database has nothing to protect");

    std::env::set_var("ND_BUILD", "bbbbbbb");
    nd_gateway::startup::init_db(&cfg);
    assert_eq!(count(dir.path()), 1);
    assert_eq!(std::fs::read_to_string(dir.path().join(".nd-last-build")).unwrap().trim(), "bbbbbbb");

    nd_gateway::startup::init_db(&cfg);
    assert_eq!(count(dir.path()), 1, "the same build does not snapshot again");

    for b in ["ccccccc", "ddddddd", "eeeeeee", "fffffff"] {
        std::env::set_var("ND_BUILD", b);
        nd_gateway::startup::init_db(&cfg);
    }
    assert_eq!(count(dir.path()), 3);
    // the newest copies survive: the oldest (taken at the bbbbbbb -> ccccccc step, labelled bbbbbbb) is gone
    let names: Vec<String> = std::fs::read_dir(dir.path().join("pre-upgrade")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    assert!(names.iter().all(|n| !n.contains("bbbbbbb") && !n.contains("unknown")), "{names:?}");
    for n in &names {
        let c = rusqlite::Connection::open(dir.path().join("pre-upgrade").join(n)).unwrap();
        let r: String = c.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
        assert_eq!(r, "ok");
    }
}
