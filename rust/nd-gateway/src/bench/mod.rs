//! (SM-25, LM-23) `nd-gateway --benchmark`: the checklist of the small- and large-model plans run against the model that is loaded in Studio, one line a case.
//!
//! It never writes to the world it is pointed at. The database is opened read-only and copied to a temporary folder; the whole application runs on the copy, so
//! every chat, draft, job and file of the run is thrown away with it. Studio is reached through a small local relay (`relay.rs`) that counts the requests and
//! reads the speed figures and the thinking from the answers. The checks are mechanical (a label cited, drafts staged, a secret kept apart ...): they say
//! whether the format held, not whether the prose is good.

mod cases;
mod relay;

use std::path::{Path, PathBuf};
use std::time::Instant;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use tower::ServiceExt;

use crate::Config;

pub use cases::CASES;

/// What to run and against what
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// the database of a restored copy of the world (read only)
    pub db: PathBuf,
    /// which world; the first by default
    pub world: Option<i64>,
    /// Studio's address, key and model; what the database's settings say by default
    pub url: Option<String>,
    pub key: Option<String>,
    pub model: Option<String>,
    /// case numbers; all by default
    pub cases: Vec<usize>,
    pub runs: usize,
    /// the small-model setting: "" (automatic), "on", "compact", "off"
    pub light: String,
    pub static_dir: PathBuf,
    pub templates_dir: PathBuf,
    /// the longest one case may take
    pub case_seconds: u64,
}

/// One case run once
#[derive(Clone, Debug)]
pub struct Line {
    pub case: usize,
    pub name: &'static str,
    /// Some(true) passed, Some(false) failed, None: could not be run here
    pub passed: Option<bool>,
    pub seconds: f64,
    pub requests: usize,
    pub refused: usize,
    pub prompt_tokens: i64,
    pub reused_tokens: Option<i64>,
    pub answer_tokens: i64,
    pub thinking_chars: usize,
    pub prompt_speed: Option<f64>,
    pub answer_speed: Option<f64>,
    pub note: String,
}

impl Line {
    pub fn text(&self) -> String {
        let count = |n: i64| if n >= 1000 { format!("{:.1}k", n as f64 / 1000.0) } else { n.to_string() };
        let speed = |v: Option<f64>| v.map_or("-".to_string(), |v| format!("{v:.0}"));
        format!(
            "{:>2} | {:<34} | {:<4} | {:>6.1} s | {:>2} req{} | read {:>6} (reused {}) | wrote {:>5} | thought {:>6} ch | read {}/s write {}/s | {}",
            self.case, self.name, match self.passed { Some(true) => "pass", Some(false) => "FAIL", None => "n/a" }, self.seconds, self.requests,
            if self.refused > 0 { format!(" ({} refused)", self.refused) } else { String::new() }, count(self.prompt_tokens),
            self.reused_tokens.map_or("?".to_string(), count), count(self.answer_tokens), self.thinking_chars, speed(self.prompt_speed), speed(self.answer_speed), self.note,
        )
    }
}

pub const USAGE: &str = "usage: nd-gateway --benchmark --db <world.db of a restored copy> [--world <id>] [--url <studio>] [--key <key>] [--model <name>]
                   [--cases 1,2,..] [--runs N] [--light auto|on|compact|off] [--static <dir>] [--templates <dir>] [--case-minutes N]
The database is only read: the run works on a temporary copy and writes nothing to the world.";

/// The options of a command line (without the program name and `--benchmark`)
pub fn parse(args: &[String]) -> Result<Options, String> {
    let env = Config::from_env();
    let mut o = Options { runs: 1, static_dir: env.static_dir, templates_dir: env.templates_dir, case_seconds: 900, ..Default::default() };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let value = it.next().ok_or_else(|| format!("{a} needs a value"))?;
        let number = || value.parse::<i64>().map_err(|_| format!("{a}: {value} is not a number"));
        match a.as_str() {
            "--db" => o.db = value.into(),
            "--world" => o.world = Some(number()?),
            "--url" => o.url = Some(value.clone()),
            "--key" => o.key = Some(value.clone()),
            "--model" => o.model = Some(value.clone()),
            "--cases" => o.cases = value.split(',').map(|n| n.trim().parse::<usize>().ok().filter(|n| (1..=CASES.len()).contains(n)).ok_or_else(|| format!("no case {n}: 1 to {}", CASES.len()))).collect::<Result<_, _>>()?,
            "--runs" => o.runs = number()?.clamp(1, 10) as usize,
            "--light" => o.light = match value.as_str() { "auto" => String::new(), "on" | "compact" | "off" => value.clone(), v => return Err(format!("--light is auto, on, compact or off, not {v}")) },
            "--static" => o.static_dir = value.into(),
            "--templates" => o.templates_dir = value.into(),
            "--case-minutes" => o.case_seconds = number()?.clamp(1, 120) as u64 * 60,
            _ => return Err(format!("unknown option {a}")),
        }
    }
    if o.db.as_os_str().is_empty() {
        return Err("--db is required".into());
    }
    Ok(o)
}

/// The command line: prints the lines as they come. The exit code.
pub async fn cli(args: &[String]) -> i32 {
    let options = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return 2;
        }
    };
    match run(&options, &|line| println!("{}", line.text())).await {
        Ok(lines) => {
            let (ran, passed) = (lines.iter().filter(|l| l.passed.is_some()).count(), lines.iter().filter(|l| l.passed == Some(true)).count());
            println!("\n{passed} of {ran} passed, {} could not be run, {:.0} s in all", lines.len() - ran, lines.iter().map(|l| l.seconds).sum::<f64>());
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

/// The copy the run works on, and the application over it
pub(crate) struct Bench {
    pub cfg: Config,
    pub dir: tempfile::TempDir,
    app: axum::Router,
    cookie: String,
    pub wid: i64,
    pub pid: i64,
    pub light: String,
    pub relay: relay::Relay,
}

impl Bench {
    pub fn db(&self) -> Result<crate::writes::Pooled, String> {
        crate::writes::open(&self.cfg).ok_or_else(|| "the copy cannot be opened".to_string())
    }

    /// One request to the application, as the GM
    pub async fn send(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let mut req = Request::builder().method(method).uri(path).header(header::ACCEPT, "application/json").header(header::COOKIE, &self.cookie);
        let bytes = body.map(|b| b.to_string().into_bytes()).unwrap_or_default();
        if !bytes.is_empty() {
            req = req.header(header::CONTENT_TYPE, "application/json").header(header::CONTENT_LENGTH, bytes.len());
        }
        let req = req.body(Body::from(bytes)).map_err(|e| e.to_string())?;
        let res = self.app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
        let status = res.status();
        let text = String::from_utf8_lossy(&to_bytes(res.into_body(), 16 << 20).await.map_err(|e| e.to_string())?).to_string();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !status.is_success() {
            let why = ["detail", "error", "message"].iter().find_map(|k| v[*k].as_str()).map_or_else(|| text.chars().take(200).collect(), str::to_string);
            return Err(format!("{path}: {status} {why}"));
        }
        Ok(v)
    }
}

/// Copy the database without ever writing to it
fn copy_db(from: &Path, to: &Path) -> Result<(), String> {
    if !from.is_file() {
        return Err(format!("{} is not a file", from.display()));
    }
    let db = Connection::open_with_flags(from, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|e| format!("cannot open {}: {e}", from.display()))?;
    db.execute("VACUUM INTO ?1", params![to.to_string_lossy()]).map_err(|e| format!("cannot copy the database: {e}"))?;
    Ok(())
}

const GM_EMAIL: &str = "benchmark@nd.invalid";

async fn prepare(o: &Options) -> Result<Bench, String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let db_path = dir.path().join("world.db");
    copy_db(&o.db, &db_path)?;
    // the map files only (the agent may look at a map); no uploads are copied
    let maps = o.db.parent().map(|p| p.join("maps"));
    if let Some(entries) = maps.and_then(|m| std::fs::read_dir(m).ok()) {
        let to = dir.path().join("maps");
        std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
        for e in entries.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")) {
            let _ = std::fs::copy(e.path(), to.join(e.file_name()));
        }
    }
    std::env::set_var("ND_PYTHON_FREE", "1");
    let cfg = Config {
        listen: "127.0.0.1:0".into(),
        static_dir: o.static_dir.clone(),
        templates_dir: o.templates_dir.clone(),
        accel_root: dir.path().to_path_buf(),
        db_path,
        accel_token: String::new(),
        trust_proxy: false,
        rust_routes: ["login", "pages", "writes", "ai", "auth"].iter().map(|s| s.to_string()).collect(),
        secret_key: Some(format!("benchmark-{}-{}", rand::random::<u64>(), rand::random::<u64>())),
    };
    nd_render::set_paths(cfg.static_dir.clone(), dir.path().join("uploads"));
    crate::startup::init_db_without_thumbnails(&cfg);

    let db = crate::writes::open(&cfg).ok_or("the copy cannot be opened")?;
    let (wid, slug): (i64, String) = db.query_row("SELECT id, slug FROM worlds WHERE (?1 IS NULL OR id=?1) ORDER BY id LIMIT 1", params![o.world], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|_| "there is no such world in this database".to_string())?;

    // Studio: the settings of the copy, unless given
    if db.query_row("SELECT COUNT(*) FROM app_settings", [], |r| r.get::<_, i64>(0)).unwrap_or(0) == 0 {
        db.execute("INSERT INTO app_settings (llm_url) VALUES ('')", []).map_err(|e| e.to_string())?;
    }
    for (column, value) in [("llm_url", &o.url), ("llm_api_key", &o.key), ("llm_model", &o.model)] {
        if let Some(v) = value {
            db.execute(&format!("UPDATE app_settings SET {column}=?1"), [v]).map_err(|e| e.to_string())?;
        }
    }
    let backend = crate::ai::backend(&db).ok_or("no Studio key: pass --key (and --url and --model if the database has none)")?;
    let relay = relay::Relay::start(&format!("{}://{}{}", backend.scheme, backend.host, backend.base_path)).await?;
    db.execute("UPDATE app_settings SET llm_url=?1, llm_api_key=?2", params![relay.url, backend.key]).map_err(|e| e.to_string())?;

    // a GM of the copy, to sign in as
    let password = format!("{:x}{:x}", rand::random::<u64>(), rand::random::<u64>());
    let salt: [u8; 16] = rand::random();
    let hash = format!("{}${}", crate::auth::hex_pub(&salt), crate::auth::hex_pub(&crate::auth::pbkdf2_sha256_pub(password.as_bytes(), &salt, crate::auth::iterations_pub())));
    db.execute("DELETE FROM users WHERE email=?1", [GM_EMAIL]).map_err(|e| e.to_string())?;
    db.execute("INSERT INTO users (email, password_hash, display_name, is_gm, session_version, totp_enabled) VALUES (?1, ?2, 'Benchmark', 1, 0, 0)", params![GM_EMAIL, hash]).map_err(|e| e.to_string())?;
    let now = chrono_like_now();
    db.execute("INSERT INTO ai_projects (world_id, name, notes, created_at, updated_at) VALUES (?1, 'Benchmark', '', ?2, ?2)", params![wid, now]).map_err(|e| e.to_string())?;
    let pid = db.last_insert_rowid();
    drop(db);

    let app = crate::router(std::sync::Arc::new(cfg.clone()));
    let body = json!({"email": GM_EMAIL, "password": password}).to_string();
    let req = Request::builder().method("POST").uri("/api/login").header(header::CONTENT_TYPE, "application/json").header(header::CONTENT_LENGTH, body.len())
        .body(Body::from(body)).map_err(|e| e.to_string())?;
    let res = app.clone().oneshot(req).await.map_err(|e| e.to_string())?;
    let session = res.headers().get(header::SET_COOKIE).and_then(|v| v.to_str().ok()).map(|v| v.split(';').next().unwrap_or("").to_string())
        .ok_or_else(|| format!("could not sign in to the copy ({})", res.status()))?;
    // Studio's window and levels, before the first request
    crate::world_workbench::refresh_levels(&backend, &crate::ai::resolve_model(&backend, "").await.0).await;
    Ok(Bench { cfg, dir, app, cookie: format!("{session}; active_world={slug}"), wid, pid, light: o.light.clone(), relay })
}

/// `YYYY-MM-DD HH:MM:SS` of now, as the app's rows have it
fn chrono_like_now() -> String {
    Connection::open_in_memory().and_then(|db| db.query_row("SELECT datetime('now')", [], |r| r.get(0))).unwrap_or_default()
}

/// Run the cases; `each` is told of every line as it is done.
pub async fn run(o: &Options, each: &dyn Fn(&Line)) -> Result<Vec<Line>, String> {
    let bench = prepare(o).await?;
    let world = cases::World::read(&bench)?;
    let mut out = vec![];
    for (i, (name, _)) in CASES.iter().enumerate() {
        let case = i + 1;
        if !o.cases.is_empty() && !o.cases.contains(&case) {
            continue;
        }
        for _ in 0..o.runs.max(1) {
            bench.relay.take();
            let started = Instant::now();
            let got = tokio::time::timeout(std::time::Duration::from_secs(o.case_seconds), cases::run(&bench, &world, case)).await;
            let outcome = match got {
                Ok(Ok(o)) => o,
                Ok(Err(e)) => cases::Outcome::failed(e),
                Err(_) => cases::Outcome::failed(format!("no result after {} minutes", o.case_seconds / 60)),
            };
            let seen = bench.relay.take();
            let line = Line {
                case, name, passed: outcome.passed, seconds: started.elapsed().as_secs_f64(), requests: seen.requests, refused: seen.refused,
                prompt_tokens: seen.prompt_tokens, reused_tokens: seen.reused_tokens, answer_tokens: seen.answer_tokens, thinking_chars: seen.thinking_chars,
                prompt_speed: seen.prompt_speed(), answer_speed: seen.answer_speed(), note: outcome.note.chars().take(200).collect(),
            };
            each(&line);
            out.push(line);
        }
    }
    Ok(out)
}
