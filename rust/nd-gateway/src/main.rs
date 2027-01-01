// musl's own allocator serializes on a global lock: under 8 concurrent clients the static (musl) build served an entity list at 8 req/s where the same code on glibc
// did 99. mimalloc has per-thread heaps (measured in docs/FORK_STATUS.md).
#[cfg(not(feature = "dhat-heap"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(feature = "dhat-heap")]
#[global_allocator]
static GLOBAL: dhat::Alloc = dhat::Alloc;

use nd_gateway::{router, Config};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--version") {
        println!("nd-gateway {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    // the model benchmark (docs/WORKBENCH_LARGE_MODELS_PLAN.md section 8): works on a temporary copy of a database, serves nothing
    if std::env::args().nth(1).as_deref() == Some("--benchmark") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        std::process::exit(nd_gateway::bench::cli(&args).await);
    }
    if std::env::args().any(|a| a == "--healthcheck") {
        // for a container with no curl: GET /health on the local port, exit 0 on a 200
        let listen = std::env::var("ND_GATEWAY_LISTEN").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| "0.0.0.0:8000".into());
        let port = listen.rsplit(':').next().and_then(|p| p.trim().parse::<u16>().ok()).unwrap_or(8000);
        std::process::exit(if healthcheck(port) { 0 } else { 1 });
    }
    #[cfg(feature = "dhat-heap")]
    if let Some(secs) = std::env::var("ND_DHAT_SECS").ok().and_then(|s| s.parse::<u64>().ok()) {
        let prof = dhat::Profiler::new_heap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(secs));
            drop(prof);
            std::process::exit(0);
        });
    }
    let cfg = Arc::new(Config::from_env());
    for w in nd_gateway::config::startup_warnings(&|k| std::env::var(k).ok().filter(|v| !v.is_empty())) {
        eprintln!("nd-gateway: config: {w}");
    }
    nd_render::set_paths(cfg.static_dir.clone(), cfg.db_path.parent().map(|p| p.join("uploads")).unwrap_or_default());
    let listener = match tokio::net::TcpListener::bind(&cfg.listen).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("nd-gateway: cannot listen on {}: {e}", cfg.listen);
            std::process::exit(1);
        }
    };
    eprintln!("nd-gateway: {} (static: {}, Rust-only)", cfg.listen, cfg.static_dir.display());
    // boot a fresh database (schema snapshot + seed rows) when the volume has none — in the Python-free
    // image this is the only boot that will ever happen
    nd_gateway::startup::init_db(&cfg);
    // the boot sweep: any job mid-flight when the last process stopped is marked interrupted (idempotent)
    nd_gateway::startup::sweep_interrupted(&cfg);
    nd_gateway::startup::db_upkeep(&cfg);
    nd_gateway::startup::backups(&cfg);
    nd_gateway::auto_backup::world_import::recover(&cfg);
    nd_gateway::auto_backup::job::scheduler(&cfg);
    let ai_jobs = cfg.rust_routes.iter().any(|r| r == "ai");
    let fans = cfg.rust_routes.iter().any(|r| r == "fans").then(|| cfg.clone());
    // World Workbench schedules (each project opts in, 1-168 h): refresh sources / run the audit when due. `ND_WORKBENCH_SCHEDULES=0` turns the loop off.
    if ai_jobs && !matches!(std::env::var("ND_WORKBENCH_SCHEDULES").as_deref(), Ok("0") | Ok("off") | Ok("false")) {
        nd_gateway::world_workbench::schedule_loop(&cfg);
    }
    if ai_jobs {
        let resumed = nd_gateway::world_workbench::resume_interrupted_jobs(&cfg);
        if resumed > 0 {
            eprintln!("nd-gateway: auto-resumed {resumed} checkpointed Workbench job(s)");
        }
        tokio::spawn(nd_gateway::world_workbench::keep_window_fresh(cfg.clone()));
    }
    let app_cfg = cfg.clone();
    let app = router(cfg).into_make_service_with_connect_info::<SocketAddr>();
    if let Some(c) = &fans {
        // "follow the GPU temperature", when it was saved as on (docs/RUST_FANS.md)
        nd_gateway::fans::start(c);
    }
    if ai_jobs {
        // the background jobs a previous gateway held (docs/RUST_JOBS.md)
        tokio::task::spawn_blocking(nd_gateway::jobs::adopt);
        // live recording segments stored before the last stop that still need their text
        nd_gateway::live_segments::kick(app_cfg.clone());
    }
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let serve = axum::serve(listener, app).with_graceful_shutdown(async move {
        let _ = rx.await;
    });
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = tx.send(());
        // running jobs are marked interrupted (their ownership kept) so the next start resumes them
        let _ = tokio::task::spawn_blocking(nd_gateway::jobs::stop_all).await;
        // no fan this app holds is left slow while another container may still load the GPU
        if let Some(c) = fans {
            let _ = tokio::task::spawn_blocking(move || nd_gateway::fans::shutdown_safe(&c)).await;
        }
        // long-lived streams (server-sent events) would keep a graceful shutdown waiting for ever; Python has its own drain
        tokio::time::sleep(Duration::from_secs(8)).await;
        std::process::exit(0);
    });
    if let Err(e) = serve.await {
        eprintln!("nd-gateway: {e}");
        std::process::exit(1);
    }
}

async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("signal");
    let mut int = signal(SignalKind::interrupt()).expect("signal");
    tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} }
}

fn healthcheck(port: u16) -> bool {
    use std::io::{Read, Write};
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3)) else { return false };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(3)));
    if s.write_all(b"GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n").is_err() {
        return false;
    }
    let mut buf = Vec::new();
    let _ = s.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    text.lines().next().map_or(false, |l| l.contains(" 200 "))
}
