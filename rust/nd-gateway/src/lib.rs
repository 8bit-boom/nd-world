//! nd-world gateway (docs/RUST_REWRITE_PLAN.md, phase 1).
//!
//! In front of the Python app it answers what needs no Python: `/static/` (with the build's pre-compressed `.br` / `.gz` twins) and the file
//! itself of an `/uploads/` request - after Python has decided that the request may have it. Everything else is passed on, streamed in both
//! directions, to the Python server. See `docs/RUST_GATEWAY.md`.
pub mod bench;
pub mod boards;
#[cfg(test)]
pub(crate) mod schema_check;
pub mod theme;
pub(crate) mod util;
pub mod disk;
pub mod cartographer;
pub mod grp;
pub mod md_catalogue;
pub mod entity_media_text;
pub mod entity_media_meta;
pub mod session_room;
pub mod sources;
pub(crate) mod speed;
pub mod campaign_summary;
pub mod live_pipeline;
pub mod live_segments;
pub mod mic;
pub mod entity_history;
pub mod entity_fields;
pub mod ai_stats;
pub mod archive_import;
pub mod archive_export;
pub mod auto_backup;
pub mod audience;
pub mod doc_import;
pub mod calendar;
pub mod misc_apis;
pub mod tiles;
pub mod share;
pub mod space;
pub mod compress;
pub mod cold_archive;
pub mod originals;
pub mod devtools;
pub mod charsheets;
pub mod export;
pub mod account;
pub mod qr;
pub mod catalog;
pub mod config;
pub mod strict;
pub mod rooms;
pub mod entity_maps;
pub mod map_events;
pub mod map_events_api;
pub mod map_physics;
pub mod interactions;
pub mod direct_interactions;
pub mod sheets;
pub mod retrieval;
pub mod ai;
pub mod world_workbench;
pub mod text_styles;
pub mod table_view;
pub mod textfold;
pub mod i18n;
pub mod translate;
pub mod entity_map_ai;
pub mod jobs;
pub mod stt;
pub mod tasks;
pub mod tts;
pub mod ai_more;
pub mod knowledge;
pub mod runners;
pub mod map_layout;
pub mod mcp;
pub mod tuning;
pub mod fans;
pub mod auth;
pub mod apis;
pub mod ai_runners;
pub mod template_draft;
pub mod media_meta;
pub mod media_rename;
pub mod idpages;
pub mod edits;
pub mod files;
pub mod form;
pub mod entity_media;
pub mod gallery;
pub mod home;
pub mod hub;
pub mod bulk_edit;
pub mod importer;
pub mod settings_overrides;
pub mod studio;
pub mod teacher;
pub mod lore_forge;
pub mod sysstats;
pub mod long_io;
pub mod studio_audio;
pub mod studio_chat;
pub mod model_profile;
pub mod studio_profile;
pub mod studio_export;
pub mod studio_key;
pub mod settings_system;
pub mod kiy;
pub mod perf;
pub mod minipdf;
pub mod assets;
pub mod tags;
pub mod net;
pub mod pdftext;
pub mod project_files;
pub mod sheet_import;
pub mod startup;
pub mod restore;
pub mod imaging;
pub mod markup;
pub mod layout;
pub mod live;
pub mod map_folders;
pub mod props;
pub mod uvtt;
pub mod map_floors;
pub mod maps;
pub mod orm;
pub mod media;
pub mod pages;
pub mod proxy;
pub mod schedule;
pub mod search;
pub mod settings;
pub mod session;
pub mod speedtest;
pub mod static_files;
pub mod uploads;
pub mod upload_access;
pub mod upload_files;
pub mod writes;

use axum::{body::Body, extract::State, http::Request, response::Response, Router};
use std::sync::Arc;

pub use config::Config;

/// Page builds (and the session check in front of every request) run on a small pool of their own: `ND_PAGE_THREADS` threads (default one per core, at least 4).
/// Every blocking thread has its own allocator heap that keeps the pages it freed, so under a burst of parallel requests the memory held grew with the number of
/// threads the default pool started, not with the work done (16 clients, 640 entity pages: 281 MB peak; on 4 threads 94 MB, and no slower, the cores being the limit
/// anyway). The AI, job and upload threads stay on tokio's own pool, so a long generation can never hold up a page.
pub(crate) async fn page_blocking<T, F>(f: F) -> Result<T, tokio::task::JoinError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    use std::sync::OnceLock;
    static POOL: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = POOL.get_or_init(|| {
        let n = std::env::var("ND_PAGE_THREADS").ok().and_then(|s| s.parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or_else(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).max(4));
        tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(n).thread_name("nd-page").build().expect("page pool")
    });
    rt.handle().spawn_blocking(f).await
}

pub fn router(cfg: Arc<Config>) -> Router {
    let proxy = proxy::Proxy::new(cfg.clone());
    let pages = Arc::new(pages::Pages::new(&cfg));
    jobs::init(cfg.clone());
    // The map studio is compiled in (ndcart_server) and mounted under
    // /cartographer/studio, gated by the GM session. Built once here, inside the
    // tokio runtime (it spawns an autosave task). Empty in the hybrid image.
    let studio = if config::python_free() && cfg.rust_routes.iter().any(|r| r == "pages") {
        cartographer::studio_router(&cfg)
    } else {
        Router::new()
    };
    let state = App { cfg, proxy, pages, studio };
    Router::new().fallback(handle).with_state(state).layer(axum::middleware::from_fn(compress::layer)).layer(axum::middleware::from_fn(time_request))
}

/// Every page / API request timed for /api/perf/* and the slow-request log (perf.rs)
async fn time_request(req: Request<Body>, next: axum::middleware::Next) -> Response {
    let (m, p) = (req.method().to_string(), req.uri().path().to_string());
    if perf::skip(&p) {
        return next.run(req).await;
    }
    let t0 = std::time::Instant::now();
    let resp = next.run(req).await;
    perf::record(&m, &p, resp.status().as_u16(), t0.elapsed().as_secs_f64() * 1000.0);
    resp
}

#[derive(Clone)]
pub struct App {
    pub cfg: Arc<Config>,
    pub proxy: proxy::Proxy,
    pub pages: Arc<pages::Pages>,
    /// The compiled-in map studio, mounted under /cartographer/studio (empty in
    /// the hybrid image).
    pub studio: Router,
}

/// What the gate's own failure (a panic) answers: refused, never let through
fn error_500() -> Response {
    Response::builder().status(500).header("content-type", "application/json").body(Body::from(r#"{"detail":"Internal error"}"#)).unwrap()
}

async fn handle(State(app): State<App>, mut req: Request<Body>) -> Response {
    let (m, p) = (req.method().to_string(), req.uri().path().to_string());
    if p == "/__test__/reset" {
        auth::test_reset();
    }
    // the session refreshed up front (auth): every page and API below reads the fresh one, the browser gets it with the answer
    let mut fresh_cookie = None;
    if app.cfg.rust_routes.iter().any(|r| r == "auth") && !p.starts_with("/static/") && !p.starts_with("/uploads/") {
        let (cfg, headers) = (app.cfg.clone(), req.headers().clone());
        if let Ok(Some((value, line))) = page_blocking(move || auth::refresh(&cfg, &headers)).await {
            let rewritten = req.headers().get(axum::http::header::COOKIE).and_then(|v| v.to_str().ok()).map(|c| {
                c.split(';').map(|part| {
                    let t = part.trim();
                    if t.starts_with("session=") { format!("session={value}") } else { t.to_string() }
                }).collect::<Vec<_>>().join("; ")
            });
            if let Some(Ok(v)) = rewritten.map(|r| r.parse()) {
                req.headers_mut().insert(axum::http::header::COOKIE, v);
                fresh_cookie = Some(line);
            }
        }
    }
    // a state-changing request from another site that carries the session cookie (ND_CSRF_ORIGIN_CHECK: off | log (default) | enforce)
    if matches!(m.as_str(), "POST" | "PUT" | "PATCH" | "DELETE") && !p.starts_with("/mcp") && !p.starts_with("/__") {
        let mode = std::env::var("ND_CSRF_ORIGIN_CHECK").unwrap_or_default().trim().to_lowercase();
        if mode != "off" {
            if let Some(origin) = origin_mismatch(req.headers(), app.cfg.trust_proxy) {
                if mode == "enforce" {
                    let mut r = Response::builder().status(403).header("content-type", "application/json").body(Body::from(r#"{"detail":"Cross-site request refused"}"#)).unwrap();
                    baseline_headers(r.headers_mut());
                    return r;
                }
                eprintln!("nd-gateway: CSRF-ORIGIN would refuse {m} {p} from {origin}");
            }
        }
    }
    // auth_gate: the refusals no route is reached for (sign in first, an expired session, a path this role may not use)
    let gated = app.cfg.rust_routes.iter().any(|r| r == "auth") && !p.starts_with("/static/")
        && !p.starts_with("/__") && p != "/mcp" && !p.starts_with("/mcp/");
    let refused = if gated {
        let (pages, cfg, method, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.method().to_string(), req.uri().clone(), req.headers().clone());
        match page_blocking(move || auth::gate(&pages, &cfg, &method, &uri, &headers)).await {
            Ok(r) => r,
            Err(_) => Some(error_500()),
        }
    } else {
        None
    };
    let mut resp = match refused {
        Some(r) => r,
        None => handle_inner(State(app), req).await,
    };
    if let Some(line) = fresh_cookie {
        let sets_session = resp.headers().get_all(axum::http::header::SET_COOKIE).iter().any(|v| v.to_str().is_ok_and(|t| t.starts_with("session=")));
        if !sets_session {
            if let Ok(v) = line.parse() {
                resp.headers_mut().append(axum::http::header::SET_COOKIE, v);
            }
        }
    }
    if resp.headers().get("x-nd-served-by").is_some_and(|v| v == "gateway") {
        proxy::census("GW", &m, &p);
    }
    baseline_headers(resp.headers_mut());
    resp
}

/// Protective headers every answer carries unless the route set its own: no sniffing of the type, no referrer to other sites, no framing by other sites
fn baseline_headers(h: &mut axum::http::HeaderMap) {
    for (name, value) in [("x-content-type-options", "nosniff"), ("referrer-policy", "same-origin"), ("x-frame-options", "SAMEORIGIN")] {
        if !h.contains_key(name) {
            h.insert(axum::http::HeaderName::from_static(name), axum::http::HeaderValue::from_static(value));
        }
    }
}

/// `Some(origin)` for a request that carries the session cookie and an `Origin` that is not this site (the Host, or the forwarded host behind a trusted proxy)
fn origin_mismatch(headers: &axum::http::HeaderMap, trust_proxy: bool) -> Option<String> {
    let origin = headers.get("origin")?.to_str().ok()?.trim();
    if origin.is_empty() || origin == "null" {
        return None;
    }
    let cookie = headers.get("cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !cookie.split(';').any(|c| c.trim().starts_with("session=")) {
        return None;
    }
    let host = trust_proxy.then(|| headers.get("x-forwarded-host").and_then(|v| v.to_str().ok())).flatten()
        .or_else(|| headers.get("host").and_then(|v| v.to_str().ok()))?;
    let host = host.split(',').next().unwrap_or("").trim();
    let origin_host = origin.split_once("://").map_or(origin, |(_, rest)| rest).split('/').next().unwrap_or("");
    if origin_host.eq_ignore_ascii_case(host) { None } else { Some(origin.to_string()) }
}

#[cfg(test)]
mod origin_tests {
    use super::origin_mismatch;
    use axum::http::HeaderMap;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs { h.insert(*k, v.parse().unwrap()); }
        h
    }

    #[test]
    fn only_a_cookie_carrying_request_from_another_site_is_a_mismatch() {
        let same = headers(&[("origin", "http://localhost:8000"), ("host", "localhost:8000"), ("cookie", "session=abc")]);
        assert_eq!(origin_mismatch(&same, false), None);
        let other = headers(&[("origin", "http://evil.example"), ("host", "localhost:8000"), ("cookie", "session=abc")]);
        assert_eq!(origin_mismatch(&other, false), Some("http://evil.example".into()));
        let no_cookie = headers(&[("origin", "http://evil.example"), ("host", "localhost:8000")]);
        assert_eq!(origin_mismatch(&no_cookie, false), None);
        let null = headers(&[("origin", "null"), ("host", "localhost:8000"), ("cookie", "session=abc")]);
        assert_eq!(origin_mismatch(&null, false), None);
        let proxied = headers(&[("origin", "https://nd.example"), ("host", "10.0.0.2:8000"), ("x-forwarded-host", "nd.example"), ("cookie", "session=abc")]);
        assert_eq!(origin_mismatch(&proxied, true), None);
        assert!(origin_mismatch(&proxied, false).is_some());
    }
}

async fn handle_inner(State(app): State<App>, req: Request<Body>) -> Response {
    let peer = req.extensions().get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0);
    let path = req.uri().path();
    if path == "/__gateway/health" {
        let up = app.proxy.upstream_up().await;
        return Response::builder()
            .header("content-type", "application/json")
            .header("cache-control", "no-store")
            .body(Body::from(format!("{{\"gateway\":\"ok\",\"upstream\":{up}}}")))
            .unwrap();
    }
    if path == "/sw.js" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (method, headers) = (req.method().clone(), req.headers().clone());
        if let Some(resp) = static_files::serve_sw(&app.cfg, &method, &headers).await {
            return resp;
        }
    }
    if path.starts_with("/map-tiles/") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
        if let Some(resp) = tiles::serve_tile(&app.cfg, &method, &uri, &headers).await {
            return resp;
        }
    }
    if path.starts_with("/static/") {
        let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
        if let Some(resp) = static_files::serve(&app.cfg, &method, &uri, &headers).await {
            return resp;
        }
    }
    if (req.method() == axum::http::Method::GET || req.method() == axum::http::Method::HEAD) && req.uri().path().starts_with("/uploads/")
        && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // the upload's access decision (app/main.py serve_upload), then the file
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        match tokio::task::spawn_blocking(move || upload_files::decide(&cfg, &uri, &headers)).await.ok().flatten() {
            Some(Ok(d)) => {
                if let Some(resp) = upload_files::send(req.method(), req.headers(), d).await {
                    return resp;
                }
            }
            Some(Err(())) => {
                // not kept: the same address may be allowed for the next person, or once the file is shared
                let mut r = idpages::refusal(404);
                r.headers_mut().insert(axum::http::header::CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
                return r;
            }
            None => {}
        }
    }
    // TH-14: "Describe the theme" asks the model, so it runs outside the write transaction of the other theme forms
    if theme::ai::handles(req.method(), req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        return theme::ai::serve(app.cfg.clone(), req).await;
    }
    if theme::routes::handles(req.method(), req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        if let Some(resp) = theme::routes::serve(app.cfg.clone(), req).await {
            return resp;
        }
        return axum::http::Response::builder().status(axum::http::StatusCode::NOT_FOUND).body(axum::body::Body::empty()).unwrap();
    }
    if entity_history::handles(req.method(), req.uri().path()) {
        return entity_history::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if mic::handles(req.method(), req.uri().path()) {
        return mic::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if live_pipeline::handles(req.method(), req.uri().path()) {
        return live_pipeline::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if live_segments::handles(req.method(), req.uri().path()) {
        return live_segments::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if ai_stats::handles(req.method(), req.uri().path()) {
        return ai_stats::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if archive_import::handles(req.method(), req.uri().path()) {
        return archive_import::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if archive_export::handles(req.method(), req.uri().path()) {
        return archive_export::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/settings/lossless-offer" {
        return settings::lossless_offer(app.cfg.clone(), req).await;
    }
    if cold_archive::handles(req.method(), req.uri().path()) {
        return cold_archive::serve(app.cfg.clone(), req).await;
    }
    if originals::handles(req.method(), req.uri().path()) {
        return originals::serve(app.cfg.clone(), req).await;
    }
    if space::handles(req.method(), req.uri().path()) {
        return space::serve(app.cfg.clone(), req).await;
    }
    if auto_backup::handles(req.method(), req.uri().path()) {
        return auto_backup::serve(app.cfg.clone(), req).await;
    }
    if doc_import::handles(req.method(), req.uri().path()) {
        return doc_import::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if campaign_summary::handles(req.method(), req.uri().path()) {
        return campaign_summary::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if session_room::handles(req.method(), req.uri().path()) {
        return session_room::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if entity_map_ai::handles(req.method(), req.uri().path()) {
        return entity_map_ai::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if translate::handles(req.method(), req.uri().path()) {
        return translate::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if let Some(route) = text_styles::parse(req.method(), req.uri().path()) {
        if app.cfg.rust_routes.iter().any(|r| r == "pages") {
            let path = req.uri().path().to_string();
            return text_styles::serve(app.cfg.clone(), app.pages.clone(), route, req).await.unwrap_or_else(|| {
                eprintln!("nd-gateway: {path}: no answer");
                ai_more::detail(axum::http::StatusCode::SERVICE_UNAVAILABLE, "Try again")
            });
        }
    }
    if i18n::handles(req.method(), req.uri().path()) {
        return i18n::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if world_workbench::handles(req.method(), req.uri().path()) {
        return world_workbench::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if md_catalogue::handles(req.method(), req.uri().path()) {
        return md_catalogue::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder().status(axum::http::StatusCode::NOT_IMPLEMENTED).body(axum::body::Body::empty()).unwrap()
        });
    }
    if entity_maps::handles(req.method(), req.uri().path()) {
        return entity_maps::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder()
                .status(axum::http::StatusCode::NOT_IMPLEMENTED)
                .header(axum::http::header::CACHE_CONTROL, "private, no-store")
                .body(axum::body::Body::empty())
                .unwrap()
        });
    }
    if map_events_api::handles(req.method(), req.uri().path()) {
        return map_events_api::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder()
                .status(axum::http::StatusCode::NOT_IMPLEMENTED)
                .header(axum::http::header::CACHE_CONTROL, "private, no-store")
                .body(axum::body::Body::empty())
                .unwrap()
        });
    }
    if direct_interactions::handles(req.method(), req.uri().path()) {
        return direct_interactions::serve(app.cfg.clone(), req).await.unwrap_or_else(|| {
            axum::http::Response::builder()
                .status(axum::http::StatusCode::NOT_IMPLEMENTED)
                .header(axum::http::header::CACHE_CONTROL, "private, no-store")
                .body(axum::body::Body::empty())
                .unwrap()
        });
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/dice/roll" && app.cfg.rust_routes.iter().any(|r| r == "dice_roll") {
        return writes::dice_roll(app.cfg.clone(), &app.proxy, req, peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path().starts_with("/worlds/") && req.uri().path().ends_with("/reset-password") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 16).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), parts.uri.clone(), parts.headers.clone());
        if let Ok(Some(resp)) = page_blocking(move || idpages::member_reset_password(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/dice/record" && app.cfg.rust_routes.iter().any(|r| r == "dice_roll") {
        // the 3D tray's roll (app/routers/dice.py `api_dice_record`)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (cfg, uri, headers, b) = (app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || writes::dice_record_blocking(&cfg, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/dice" && app.cfg.rust_routes.iter().any(|r| r == "dice_roll") {
        // the dice page's form (app/routers/dice.py `dice_roll_form`): a roll that is stored answers with the redirect
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (cfg, uri, headers, b) = (app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || writes::dice_form_blocking(&cfg, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if app.cfg.rust_routes.iter().any(|r| r == "writes") && edits::handles_upload(req.method(), req.uri().path(), req.headers()) {
        return edits::serve_upload(app.cfg.clone(), &app.proxy, req, peer).await;
    }
    if app.cfg.rust_routes.iter().any(|r| r == "writes") && edits::handles(req.method(), req.uri().path()) {
        return edits::serve(app.cfg.clone(), &app.proxy, req, peer).await;
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/api/display/stream" && app.cfg.rust_routes.iter().any(|r| r == "live") {
        if let Some(resp) = live::serve_display(app.cfg.clone(), req.uri(), req.headers()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/api/live" && app.cfg.rust_routes.iter().any(|r| r == "live") {
        if let Some(resp) = live::serve(app.cfg.clone(), req.uri(), req.headers()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        if let Some(i) = pages::SIMPLE.iter().position(|s| s.path == req.uri().path()) {
            let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
            if let Ok(Some(resp)) = page_blocking(move || pages::simple(&pages_, &cfg, &pages::SIMPLE[i], &uri, &headers)).await {
                return resp;
            }
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/entity/") && req.uri().path()[8..].bytes().all(|b| b.is_ascii_digit())
        && req.uri().path().len() > 8 && app.cfg.rust_routes.iter().any(|r| r == "pages")
    {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::entity_detail(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && matches!(req.uri().path(), "/groups" | "/sessions" | "/session-log" | "/image-gen" | "/imagestudio" | "/tools/code-assist" | "/npc-talk" | "/account" | "/races" | "/professions" | "/quests" | "/parties" | "/characters" | "/ai" | "/workbench" | "/workbench/investigate" | "/ai-chat" | "/import" | "/facts" | "/tables" | "/combat" | "/calendar" | "/facts/fragment" | "/calendar/agenda" | "/calendar/year" | "/calendar/config" | "/characters/new" | "/characters/ai-new" | "/maps/schematic/new") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        let f = match uri.path() {
            "/groups" => pages::groups_page,
            "/sessions" => pages::sessions_list,
            "/account" => crate::account::page,
            "/session-log" => pages::session_log_list,
            "/image-gen" => devtools::image_gen,
            "/imagestudio" => devtools::imagestudio,
            "/tools/code-assist" => devtools::code_assist,
            "/npc-talk" => pages::npc_talk_page,
            "/races" => crate::catalog::races,
            "/professions" => crate::catalog::professions,
            "/quests" => pages::quests_list,
            "/parties" => pages::parties_list,
            "/characters" => pages::characters_list,
            "/ai" => pages::ai_page,
            "/workbench" => pages::workbench_page,
            "/workbench/investigate" => pages::workbench_investigate_page,
            "/ai-chat" => pages::ai_chat_player,
            "/import" => pages::import_page,
            "/characters/new" => pages::characters_new,
            "/characters/ai-new" => pages::characters_ai_new,
            "/maps/schematic/new" => pages::schematic_new_form,
            "/tables" => pages::tables_list,
            "/combat" => pages::combat_list,
            "/calendar" => crate::calendar::calendar_view,
            "/calendar/agenda" => crate::calendar::calendar_agenda,
            "/calendar/year" => crate::calendar::calendar_year,
            "/calendar/config" => crate::calendar::calendar_config,
            _ => pages::facts_list,
        };
        if let Ok(Some(resp)) = page_blocking(move || f(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "pages") && idpages::route(req.uri().path()).is_some() {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || idpages::serve(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "pages")
        && (req.uri().path() == "/pages" || req.uri().path().starts_with("/pages/albums/"))
    {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || media::pages_library(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let lib = match req.uri().path() {
            "/audio" => Some(&media::AUDIO),
            "/video" => Some(&media::VIDEO),
            p if p.starts_with("/audio/albums/") => Some(&media::AUDIO),
            p if p.starts_with("/video/albums/") => Some(&media::VIDEO),
            _ => None,
        };
        if let Some(lib) = lib {
            let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
            if let Ok(Some(resp)) = page_blocking(move || media::clip_library(lib, &pages_, &cfg, &uri, &headers)).await {
                return resp;
            }
        }
    }
    if req.method() == axum::http::Method::GET && (req.uri().path() == "/images" || req.uri().path().starts_with("/images/albums/"))
        && app.cfg.rust_routes.iter().any(|r| r == "pages")
    {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        let f = if uri.path() == "/images" { gallery::images_gallery } else { gallery::album_detail };
        if let Ok(Some(resp)) = page_blocking(move || f(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && matches!(req.uri().path(), "/account/2fa/disable" | "/account/2fa/backup-codes/regenerate")
        && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let is_disable = parts.uri.path() == "/account/2fa/disable";
        let (cfg, pages, uri, headers, b) = (app.cfg.clone(), app.pages.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        let answer = if is_disable {
            account::twofa_disable_srv(cfg, pages, uri, headers, b).await
        } else {
            account::twofa_regen_srv(cfg, pages, uri, headers, b).await
        };
        if let Some(resp) = answer {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/settings/system" && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        // the big System-tab save (settings_system.rs): validation errors re-render the page at 400
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        match settings_system::settings_system_save_srv(app.cfg.clone(), app.pages.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            Some(resp) => return resp,
            None => return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await,
        }
    }
    if req.method() == axum::http::Method::POST && matches!(req.uri().path(), "/settings/system/model-override" | "/settings/system/model-override/delete")
        && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let is_delete = parts.uri.path().ends_with("/delete");
        let (cfg, pages, uri, headers, b) = (app.cfg.clone(), app.pages.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        let answer = if is_delete {
            settings_overrides::delete_srv(cfg, pages, uri, headers, b).await
        } else {
            settings_overrides::save_srv(cfg, pages, uri, headers, b).await
        };
        if let Some(resp) = answer {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/settings/system/studio-key"
        && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        // the Studio-key save: it talks to Studio live (one GET), so it runs outside spawn_blocking
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = studio_key::studio_key_srv(app.cfg.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/account/password" && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        // the password change with the gateway's own lockout counter (batch G: Python's in-memory counter is replaced)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        match account::password_change_srv(app.cfg.clone(), app.pages.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            Some(resp) => return resp,
            None => return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await,
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/import/execute" && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 4 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = importer::execute(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/import/convert-images" && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = importer::convert_images(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && matches!(req.uri().path(), "/api/bulk-edit/preview" | "/api/bulk-edit/apply") && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        let apply = req.uri().path().ends_with("/apply");
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = bulk_edit::handle(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone(), apply).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/import/detect" && app.cfg.rust_routes.iter().any(|r| r == "writes") {
        // the importer's read-only sniff (app/routers/importer.py)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = importer::detect(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/export/rules-and-notes.md" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || export::rules_and_notes(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/export/training.ndtrain" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || export::training_bundle(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && config::python_free() && req.uri().path() == "/export/unsloth-studio.zip" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        // the card(s) this machine sees (nvidia-smi / AMD sysfs, as the Settings page's "Detected hardware" reads them): the settings are for it unless another card is picked
        let detected = tuning::detect_hardware(None, "").await;
        let detected = teacher::routes::detected_for(&app.cfg, &uri, &headers, detected).await;
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || teacher::routes::studio(&cfg, &uri, &headers, &detected)).await {
            return resp;
        }
    }
    if config::python_free() && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let action = match (req.method().as_str(), req.uri().path()) {
            ("POST", "/export/unsloth-studio/train") => Some("train"),
            ("GET", "/export/unsloth-studio/job") => Some("job"),
            ("GET", "/export/unsloth-studio/jobs") => Some("jobs"),
            ("POST", "/export/unsloth-studio/job/cancel") => Some("cancel"),
            ("POST", "/export/unsloth-studio/job/pause") => Some("pause"),
            ("POST", "/export/unsloth-studio/job/resume") => Some("resume"),
            _ => None,
        };
        if let Some(action) = action {
            let detected = tuning::detect_hardware(None, "").await;
            let detected = teacher::routes::detected_for(&app.cfg, req.uri(), req.headers(), detected).await;
            if let Some(resp) = teacher::routes::studio_train(app.cfg.clone(), req.uri().clone(), req.headers().clone(), detected, action).await {
                return resp;
            }
        }
    }
    if req.method() == axum::http::Method::GET && config::python_free() && req.uri().path() == "/export/teacher/status" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || teacher::routes::status(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && config::python_free() && matches!(req.uri().path(), "/export/teacher/start" | "/export/teacher/stop" | "/export/teacher/clear")
        && app.cfg.rust_routes.iter().any(|r| r == "pages")
    {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 16).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = teacher::routes::post(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    // Lore Forge, embedded (crate::lore_forge): one-click install / delete of the ND Lore Forge training worker plus
    // fine-tune runs driven from the gateway itself. Rust-only (the worker is a subprocess this process manages;
    // there is no Python counterpart), so answered only without Python - in hybrid the request goes to Python as before.
    if config::python_free() && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let path = req.uri().path();
        if req.method() == axum::http::Method::GET && matches!(path, "/lore-forge" | "/lore-forge/status") {
            let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let is_page = path == "/lore-forge";
            if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || lore_forge::routes::get(&pages_, &cfg, &uri, &headers, is_page)).await {
                return resp;
            }
        }
        if req.method() == axum::http::Method::POST
            && (matches!(path, "/lore-forge/install" | "/lore-forge/setup-env" | "/lore-forge/uninstall" | "/lore-forge/train")
                || (path.starts_with("/lore-forge/runs/") && path.matches('/').count() == 4))
        {
            let (parts, body) = req.into_parts();
            let Ok(bytes) = axum::body::to_bytes(body, 1 << 16).await else {
                return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
            };
            if let Some(resp) = lore_forge::routes::post(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
                return resp;
            }
            return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
        }
    }
    // The embedded nd-cartographer map studio (crate::cartographer + ndcart_server):
    // compiled into the gateway and mounted under /cartographer/studio on this origin,
    // gated by the GM session. GM-only, Rust-only (no Python counterpart).
    if config::python_free() && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let path = req.uri().path();
        let studio_prefix = format!("{}/", cartographer::STUDIO_BASE);
        if path == cartographer::STUDIO_BASE || path.starts_with(&studio_prefix) {
            // The studio has no auth of its own here; nd-world gates it by the GM
            // session, then hands the whole request to the compiled-in router (its
            // own body limits and SSE streaming apply — no body pre-buffering).
            let (c, u, h, m) = (app.cfg.clone(), req.uri().clone(), req.headers().clone(), req.method().as_str().to_string());
            let gm = tokio::task::spawn_blocking(move || cartographer::gm_ctx(&c, &m, &u, &h).map(|_| ())).await;
            if !matches!(gm, Ok(Some(_))) {
                return Response::builder()
                    .status(axum::http::StatusCode::FORBIDDEN)
                    .header(axum::http::header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{\"detail\":\"GM access required\"}"))
                    .unwrap();
            }
            let mut req = req;
            let studio_css = req.method() == axum::http::Method::GET
                && req.uri().path() == format!("{}/app.css", cartographer::STUDIO_BASE);
            let deleted_project = if req.method() == axum::http::Method::DELETE {
                req.uri().path().strip_prefix("/cartographer/studio/api/docs/")
                    .filter(|id| !id.is_empty() && !id.contains('/')).map(str::to_owned)
            } else { None };
            let is_app_js = req.method() == axum::http::Method::GET
                && req.uri().path() == format!("{}/app.js", cartographer::STUDIO_BASE);
            if studio_css || is_app_js {
                req.headers_mut().remove(axum::http::header::IF_NONE_MATCH);
                req.headers_mut().remove(axum::http::header::IF_MODIFIED_SINCE);
            }
            use tower::ServiceExt;
            return match app.studio.clone().oneshot(req).await {
                Ok(resp) if studio_css => cartographer::fix_studio_css(resp).await,
                Ok(resp) if is_app_js => cartographer::patch_app_js(resp).await,
                Ok(resp) => {
                    if resp.status().is_success() {
                        if let Some(project) = deleted_project {
                            let cfg = app.cfg.clone();
                            let result = tokio::task::spawn_blocking(move || cartographer::remove_project_links(&cfg, &project)).await;
                            if !matches!(result, Ok(Ok(()))) {
                                eprintln!("nd-gateway: project was deleted, but its Map Maker links could not be removed: {result:?}");
                                return Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
                                    .body(Body::from("Project deleted, but its map links could not be removed; check the server log")).unwrap();
                            }
                        }
                    }
                    resp
                },
                Err(infallible) => match infallible {},
            };
        }
        if req.method() == axum::http::Method::GET && matches!(path, "/cartographer" | "/api/cartographer/status") {
            let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let is_page = path == "/cartographer";
            if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || cartographer::get(&pages_, &cfg, &uri, &headers, is_page)).await {
                return resp;
            }
        }
        if req.method() == axum::http::Method::GET && path.starts_with("/api/cartographer/map-overlays/") {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            return match tokio::task::spawn_blocking(move || cartographer::import_map_overlays(&cfg, &uri, &headers)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not load map overlays")).unwrap(),
            };
        }
        if req.method() == axum::http::Method::GET && path.starts_with("/api/cartographer/schematic-floors/") {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            return match tokio::task::spawn_blocking(move || cartographer::import_schematic_floors(&cfg, &uri, &headers)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not load schematic floors")).unwrap(),
            };
        }
        if req.method() == axum::http::Method::POST && path == "/api/cartographer/playable-floors" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
            };
            return match tokio::task::spawn_blocking(move || cartographer::playable_floors(&cfg, &uri, &headers, &body)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not link playable floors")).unwrap(),
            };
        }
        if req.method() == axum::http::Method::POST && path == "/api/cartographer/playable-preview" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
            };
            return match tokio::task::spawn_blocking(move || cartographer::playable_preview(&cfg, &uri, &headers, &body)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not inspect playable scene")).unwrap(),
            };
        }
        if req.method() == axum::http::Method::POST && path == "/api/cartographer/events-sync" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
            };
            return match tokio::task::spawn_blocking(move || cartographer::events_sync(&cfg, &uri, &headers, &body)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not sync events")).unwrap(),
            };
        }
        if req.method() == axum::http::Method::POST && path == "/api/cartographer/update-run" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let body = match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
            };
            return match tokio::task::spawn_blocking(move || cartographer::update_run(&cfg, &uri, &headers, &body)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage playable update run")).unwrap(),
            };
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::POST) && path == "/api/cartographer/links" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let post = req.method() == axum::http::Method::POST;
            let body = if post {
                match axum::body::to_bytes(req.into_body(), 4096).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
                }
            } else { None };
            return match tokio::task::spawn_blocking(move || cartographer::links(&cfg, &uri, &headers, body.as_deref())).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage project links")).unwrap(),
            };
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::POST | axum::http::Method::DELETE) && path == "/api/cartographer/bindings" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let method = req.method().as_str().to_string();
            let body = if method != "GET" {
                match axum::body::to_bytes(req.into_body(), 4096).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
                }
            } else { None };
            return match tokio::task::spawn_blocking(move || cartographer::bindings(&cfg, &uri, &headers, &method, body.as_deref())).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage map object bindings")).unwrap(),
            };
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::POST) && path == "/api/cartographer/publications" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let method = req.method().as_str().to_string();
            let body = if method != "GET" {
                match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
                }
            } else { None };
            return match tokio::task::spawn_blocking(move || cartographer::publications(&cfg, &uri, &headers, &method, body.as_deref())).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage Map Maker publications")).unwrap(),
            };
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::POST) && path == "/api/cartographer/scene-instances" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let method = req.method().as_str().to_string();
            let body = if method != "GET" {
                match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
                }
            } else { None };
            return match tokio::task::spawn_blocking(move || cartographer::scene_instances(&cfg, &uri, &headers, &method, body.as_deref())).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage Map Maker scene instances")).unwrap(),
            };
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::POST) && path == "/api/cartographer/discoveries" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let method = req.method().as_str().to_string();
            let body = if method != "GET" {
                match axum::body::to_bytes(req.into_body(), 4096).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
                }
            } else { None };
            return match tokio::task::spawn_blocking(move || cartographer::discoveries(&cfg, &uri, &headers, &method, body.as_deref())).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage Map Maker discoveries")).unwrap(),
            };
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::POST) && path == "/api/cartographer/runtime-objects" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let method = req.method().as_str().to_string();
            let body = if method != "GET" {
                match axum::body::to_bytes(req.into_body(), 1024 * 1024).await {
                    Ok(bytes) => Some(bytes),
                    Err(_) => return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap(),
                }
            } else { None };
            return match tokio::task::spawn_blocking(move || cartographer::runtime_objects(&cfg, &uri, &headers, &method, body.as_deref())).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not manage Map Maker runtime objects")).unwrap(),
            };
        }
        if req.method() == axum::http::Method::GET && path == "/api/cartographer/interop-status" {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            return match tokio::task::spawn_blocking(move || cartographer::interop_status(&cfg, &uri, &headers)).await {
                Ok(resp) => resp,
                Err(_) => Response::builder().status(axum::http::StatusCode::INTERNAL_SERVER_ERROR).body(Body::from("Could not report Map Maker interoperability")).unwrap(),
            };
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/export/foundry.json" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || export::foundry_world(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/admin/backup.zip" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || export::admin_backup(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/export/book.zip" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || export::book_zip(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && (req.uri().path() == "/maps" || req.uri().path().starts_with("/maps/"))
        && app.cfg.rust_routes.iter().any(|r| r == "pages")
    {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        let f = if uri.path() == "/maps" { maps::maps_page } else { maps::map_viewer };
        if let Ok(Some(resp)) = page_blocking(move || f(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/media-rename" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::media_rename_page(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/boards/") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        let f = if uri.path().ends_with("/notes") {
            Some(boards::board_notes as fn(&pages::Pages, &config::Config, &axum::http::Uri, &axum::http::HeaderMap) -> Option<Response<Body>>)
        } else if uri.path().ends_with("/export") {
            Some(boards::board_export as fn(&pages::Pages, &config::Config, &axum::http::Uri, &axum::http::HeaderMap) -> Option<Response<Body>>)
        } else {
            Some(boards::board_view as fn(&pages::Pages, &config::Config, &axum::http::Uri, &axum::http::HeaderMap) -> Option<Response<Body>>)
        };
        if let Some(f) = f {
        if let Ok(Some(resp)) = page_blocking(move || f(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
        }
    }
    if req.method() == axum::http::Method::GET && matches!(req.uri().path(), "/" | "/new" | "/rules" | "/search" | "/settings" | "/settings/visibility-rows") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        let f = match uri.path() {
            "/new" => idpages::new_entity_form,
            "/search" => search::search_page,
            "/settings" => settings::settings_page,
            "/settings/visibility-rows" => settings::visibility_rows_page,
            "/" => home::home,
            _ => idpages::rules_page,
        };
        if let Ok(Some(resp)) = page_blocking(move || f(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/kind/") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::kind_list(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "live")
        && ((req.uri().path().starts_with("/maps/schematic/") && (req.uri().path().ends_with("/view") || req.uri().path().ends_with("/view.json")))
            || (req.uri().path().starts_with("/display/map/") && req.uri().path().ends_with("/data.json"))) {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::schematic_views(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "live")
        && (req.uri().path().starts_with("/api/combat/") || req.uri().path().starts_with("/api/display/combat/")) && req.uri().path().ends_with("/state") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::combat_state_json(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if app.cfg.rust_routes.iter().any(|r| r == "ai") && req.uri().path().starts_with("/api/ai/tasks") {
        // the background AI tasks (app/routers/ai_tasks.py): the gateway's own ids here, the list merged with Python's
        if req.uri().path() == "/api/ai/tasks" && req.method() == axum::http::Method::GET {
            let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
            let mut req = req;
            req.headers_mut().remove(axum::http::header::ACCEPT_ENCODING); // a plain body to merge into
            let python = if config::python_free() {
                // no Python tasks to list: an empty list of its shape for the gateway's own to join
                Response::builder().status(axum::http::StatusCode::OK).header("content-type", "application/json").body(Body::from("{\"tasks\":[]}")).unwrap()
            } else {
                app.proxy.forward(req, peer).await
            };
            return tasks::list(cfg, uri, headers, python).await;
        }
        if matches!(*req.method(), axum::http::Method::GET | axum::http::Method::DELETE) {
            if let Some(resp) = tasks::task_route(app.cfg.clone(), &req.method().clone(), req.uri().clone(), req.headers().clone()).await {
                return resp;
            }
        }
    }
    if app.cfg.rust_routes.iter().any(|r| r == "ai") && ai_runners::serves(req.method(), req.uri().path()) {
        // the in-memory AI jobs: a start the gateway runs, a poll of a job it holds
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 64 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = ai_runners::route(app.cfg.clone(), &parts.method, &parts.uri, &parts.headers, bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if app.cfg.rust_routes.iter().any(|r| r == "ai") && req.uri().path().starts_with("/api/live-jobs") {
        // the Background Jobs page's list: Python's rows with the gateway's own tasks and in-memory jobs merged in
        if req.uri().path() == "/api/live-jobs" && req.method() == axum::http::Method::GET {
            let cfg = app.cfg.clone();
            let (jobs_uri, jobs_headers) = (req.uri().clone(), req.headers().clone());
            let mut req = req;
            req.headers_mut().remove(axum::http::header::ACCEPT_ENCODING);
            let python = if config::python_free() {
                // nothing behind the gateway: Python's own part of the list (the rename runs) is read here
                let (c, u, h) = (cfg.clone(), req.uri().clone(), req.headers().clone());
                match tokio::task::spawn_blocking(move || apis::live_jobs_python_part(&c, &u, &h)).await {
                    Ok(Some(r)) => r,
                    _ => app.proxy.forward(req, peer).await,
                }
            } else {
                app.proxy.forward(req, peer).await
            };
            return ai::live_jobs_list(cfg, python, jobs_uri, jobs_headers).await;
        }
        if let Some(resp) = ai::live_job_action(app.cfg.clone(), req.method().clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && pages::notes_path(req.uri().path()).is_some() && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages_, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::private_notes(&pages_, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && hub::serves(req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || hub::get(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/handouts/print" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (pages_, cfg, uri, headers, b) = (app.pages.clone(), app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::handouts_print(&pages_, &cfg, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST
        && matches!(req.uri().path(), "/api/ai/unsloth/hub/download" | "/api/ai/unsloth/image/load" | "/api/ai/unsloth/image/reapply" | "/api/ai/unsloth/export/start" | "/api/ai/unsloth/audio/run" | "/api/ai/unsloth/chat/load" | "/api/ai/unsloth/profile" | "/api/ai/unsloth/export/cancel" | "/api/ai/unsloth/image/unload" | "/api/ai/unsloth/auto-switch" | "/api/ai/unsloth/context-overrides" | "/api/ai/unsloth/update" | "/api/ai/unsloth/stt-check" | "/api/ai/unsloth/tts-check")
        && app.cfg.rust_routes.iter().any(|r| r == "pages")
    {
        // Unsloth Studio's actions: sent on to Studio with Python's wording for what it answers
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = studio::post(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), &bytes).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && apis::is_post(req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (cfg, uri, headers, b) = (app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || apis::post(cfg, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/tools/code-assist/generate" && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        // Code Assist: a coding model drafts a change to one of the app's own files (the job engine is the AI assist job's)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = devtools::code_assist_generate(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/tools/code-assist/generate/") && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || devtools::code_assist_status(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if misc_apis::serves(req.method(), req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (cfg, method, uri, headers, b) = (app.cfg.clone(), parts.method.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || misc_apis::handle(&cfg, &method, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if charsheets::serves(req.method(), req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // player-fillable character sheets (app/routers/character_sheets.py)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (pages_, cfg, method, uri, headers, b) = (app.pages.clone(), app.cfg.clone(), parts.method.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || charsheets::handle(&pages_, &cfg, &method, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::GET && export::route(req.uri().path()).is_some() && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // the GM's JSON exports of a world's entities
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || export::get(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && matches!(req.uri().path(), "/api/ai/models" | "/api/ai/resident" | "/api/ai/debug") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // the model catalogue and what is resident, on a Studio back end
        if let Some(resp) = studio::ai_models_route(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/ai/prompt-presets" && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = tokio::task::spawn_blocking({
            let cfg = app.cfg.clone();
            let uri = parts.uri.clone();
            let headers = parts.headers.clone();
            let body = bytes.clone();
            move || apis::prompt_preset_create(&cfg, &uri, &headers, &body)
        }).await.ok().flatten() {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/api/ai/status" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // the AI dot's poll, on a Studio back end
        if let Some(resp) = studio::ai_status_route(app.cfg.clone()).await {
            return resp;
        }
    }
    if req.uri().path().starts_with("/api/system/speed-test") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // the System Monitor's speed report (speedtest.rs): a gateway feature, GM only
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 16).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = speedtest::route(app.cfg.clone(), parts.method.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && config::python_free() && req.uri().path() == "/api/kiy/generate" && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        // the King in Yellow play, written live: random and web-fed, answered here only where there is no Python to do it
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = ai::kiy_generate(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && config::python_free() && matches!(req.uri().path(), "/api/ai/imagegen/tags/fetch" | "/api/ai/imagegen/tags/activate" | "/api/ai/imagegen/tags/delete") {
        // the prompt tag lists: Python's files, answered here only where there is no Python (its parsed-list cache would go stale)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = tags::post(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), &bytes).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if matches!((req.method(), req.uri().path()), (&axum::http::Method::POST, "/api/ai/imagegen/restart" | "/api/ai/imagegen/update" | "/api/ai/imagegen/free-memory") | (&axum::http::Method::DELETE, "/api/ai/imagegen/models/downloaded"))
        && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, m, uri, headers) = (app.cfg.clone(), req.method().clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || knowledge::swarm_local(&cfg, &m, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/api/ai/test-chat" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        if let Some(resp) = knowledge::test_chat(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/api/kiy/inspirations" && config::python_free() {
        // public web fetches, random and live: answered here only where there is no Python to do it
        if let Some(resp) = edits::json_response(&kiy::inspirations().await) {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && (req.uri().path().starts_with("/api/ai/unsloth/") || matches!(req.uri().path(), "/api/ai/imagegen/models" | "/api/ai/imagegen/progress" | "/api/ai/imagegen/samplers-schedulers" | "/api/ai/imagegen/loras")) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // Unsloth Studio's status routes: what Studio answers, with Python's wording for its errors (no key: apis.rs's 400)
        if let Some(resp) = studio::route(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET
        && matches!(req.uri().path(),
            "/api/ai/imagegen/status" | "/api/ai/imagegen/models" | "/api/ai/imagegen/loras"
            | "/api/ai/imagegen/upscalers" | "/api/ai/imagegen/refiners"
            | "/api/ai/imagegen/ipadapter-models" | "/api/ai/imagegen/progress"
            | "/api/ai/imagegen/updates" | "/api/ai/imagegen/backends"
            | "/api/ai/imagegen/samplers-schedulers")
        && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        if let Some(resp) = ai::legacy_imagegen_read(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && apis::is_get(req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || apis::get(cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if schedule::serves(req.method(), req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        // the session planner (app/routers/schedule.py)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let (pages_, cfg, method, uri, headers, b) = (app.pages.clone(), app.cfg.clone(), parts.method.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || schedule::handle(&pages_, &cfg, &method, &uri, &headers, &b)).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    // Python has no POST /logout: Starlette's router raises HTTPException(405) for the known path with the wrong method
    // ({"detail": "Method Not Allowed"}), never reading the body
    if req.method() == axum::http::Method::POST && req.uri().path() == "/logout" && app.cfg.rust_routes.iter().any(|r| r == "auth") {
        return crate::idpages::refusal(405);
    }
    if (matches!((req.method().as_str(), req.uri().path()), ("POST", "/login") | ("POST", "/api/login") | ("GET", "/logout") | ("GET", "/login/2fa") | ("POST", "/login/2fa") | ("GET", "/account/2fa/setup") | ("POST", "/account/2fa/setup") | ("POST", "/account/name") | ("POST", "/account/tokens/new"))
        || (req.method() == axum::http::Method::POST && req.uri().path().starts_with("/join/")))
        && app.cfg.rust_routes.iter().any(|r| r == "auth") {
        // signing in and out (app/routers/auth.py)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = auth::route(app.pages.clone(), app.cfg.clone(), parts.method.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone(), peer).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if matches!(req.uri().path(), "/api/system/fans" | "/api/system/fans/check") && app.cfg.rust_routes.iter().any(|r| r == "fans")
        && (req.method() == axum::http::Method::POST || (req.method() == axum::http::Method::GET && req.uri().path() == "/api/system/fans")) {
        // fan control (app/fan_control.py): the gateway owns the fan headers (Python's loop stands down with ND_FANS_OWNER=gateway)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = fans::route(app.cfg.clone(), parts.method.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/api/ai/hardware" && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        // Settings > System's "Detected hardware" panel (app/ollama_tuning.py)
        if let Some(resp) = tuning::hardware(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == "/mcp" && app.cfg.rust_routes.iter().any(|r| r == "mcp") {
        // the MCP server (app/mcp_server.py): a bearer token, one JSON-RPC message per POST
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 4 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = mcp::handle(app.cfg.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && ai::is_sync_ai(req.uri().path()) && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let (parts, body) = req.into_parts();
        let limit = if parts.uri.path().ends_with("-from-images") { 160 << 20 } else { 8 << 20 }; // six photos of up to 25 MB
        let Ok(bytes) = axum::body::to_bytes(body, limit).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = ai::sync_ai(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::DELETE && (req.uri().path().starts_with("/api/ai/chat/jobs/") || req.uri().path().starts_with("/api/ai/imagegen/model-templates/custom/") || req.uri().path().starts_with("/api/ai/prompt-presets/")) && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = tokio::task::spawn_blocking(move || apis::delete(&cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::DELETE && req.uri().path().starts_with("/api/audio-jobs/") && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        if let Some(resp) = ai::audio_job_delete(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::DELETE && req.uri().path().starts_with("/api/video-jobs/") && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        if let Some(resp) = ai::video_job_delete(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path().ends_with("/cancel") && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let resp = if req.uri().path().starts_with("/api/audio-jobs/") {
            ai::audio_job_cancel(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await
        } else if req.uri().path().starts_with("/api/video-jobs/") {
            ai::video_job_cancel(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await
        } else if req.uri().path().starts_with("/api/ai/imagegen/jobs/") {
            ai::image_job_cancel(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await
        } else if req.uri().path().starts_with("/api/ai/chat/jobs/") {
            ai::chat_job_cancel(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await
        } else if req.uri().path().starts_with("/api/media-rename/runs/") {
            ai::media_run_cancel(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await
        } else {
            None
        };
        if let Some(resp) = resp {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path().starts_with("/api/audio-jobs/") && req.uri().path().ends_with("/resume") && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        if let Some(resp) = ai::audio_job_resume(app.cfg.clone(), req.uri().clone(), req.headers().clone()).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::POST && req.uri().path().starts_with("/api/audio-jobs/") && req.uri().path().ends_with("/resummarize") && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(resp) = ai::audio_job_resummarize(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::POST && config::python_free() && req.uri().path().starts_with("/api/sessions/") && req.uri().path().ends_with("/live-transcript/append")
        && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        // a recorded chunk of the live recording (a minute or so of audio: more than the 1 MiB the other AI routes read)
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 64 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        if let Some(mut resp) = ai::live_transcript_append(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes).await {
            resp.headers_mut().insert("x-nd-served-by", axum::http::HeaderValue::from_static("gateway"));
            return resp;
        }
        return proxy::not_in_this_image_pub(&parts.method, parts.uri.path(), &parts.headers);
    }
    if req.method() == axum::http::Method::POST && (matches!(req.uri().path(), "/api/chronicler/ask" | "/api/ai/assist-job" | "/api/ai/chat/jobs" | "/api/ai/world-summary" | "/api/sessions/ai/condense-job" | "/api/facts/parse-job" | "/api/sessions/ai/audio-jobs/from-clip" | "/api/sessions/ai/audio-jobs/complete" | "/api/ai/imagegen/jobs" | "/api/ai/imagegen/player/generate" | "/api/ai/entity-context" | "/api/video-jobs/start" | "/api/ai/stream" | "/api/ai/assist") || (req.uri().path().starts_with("/api/npc-talk/") && req.uri().path().ends_with("/stream")) || (req.uri().path().starts_with("/api/session-log/") && req.uri().path().ends_with("/recap")) || (req.uri().path().starts_with("/api/sessions/") && req.uri().path().ends_with("/ai/summarize-live-transcript-job"))) && app.cfg.rust_routes.iter().any(|r| r == "ai") {
        let (parts, body) = req.into_parts();
        let Ok(bytes) = axum::body::to_bytes(body, 1 << 20).await else {
            return Response::builder().status(axum::http::StatusCode::PAYLOAD_TOO_LARGE).body(Body::empty()).unwrap();
        };
        let served = if parts.uri.path().ends_with("/ai/summarize-live-transcript-job") {
            ai::text_recap_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path().starts_with("/api/session-log/") {
            ai::session_log_recap(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path().starts_with("/api/npc-talk/") {
            ai::npc_talk_stream(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/video-jobs/start" {
            ai::video_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/imagegen/jobs" {
            ai::imagegen_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/imagegen/player/generate" {
            ai::imagegen_player_generate(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/entity-context" {
            ai::entity_context(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path().starts_with("/api/sessions/ai/audio-jobs/") {
            ai::audio_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/facts/parse-job" {
            ai::facts_parse_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/sessions/ai/condense-job" {
            ai::condense_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/world-summary" {
            ai::world_summary_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/chat/jobs" {
            ai::chat_job_create(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/assist-job" {
            ai::ai_assist_job(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/assist" {
            ai::ai_assist(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else if parts.uri.path() == "/api/ai/stream" {
            ai::ai_stream(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        } else {
            ai::chronicler_ask(app.cfg.clone(), parts.uri.clone(), parts.headers.clone(), bytes.clone()).await
        };
        if let Some(resp) = served {
            return resp;
        }
        return app.proxy.forward(Request::from_parts(parts, Body::from(bytes)), peer).await;
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "live")
        && req.uri().path().starts_with("/maps/schematic/") && req.uri().path().ends_with("/bg.webp") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::schematic_masked_background(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "live")
        && req.uri().path().strip_prefix("/characters/").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::character_sheet(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "live")
        && req.uri().path().strip_prefix("/combat/").is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::combat_tracker(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && app.cfg.rust_routes.iter().any(|r| r == "live")
        && req.uri().path().strip_prefix("/maps/schematic/").is_some_and(|s| !s.is_empty() && !s.contains('/')) {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::schematic_editor(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && (req.uri().path() == "/display" || req.uri().path().starts_with("/display/map/") || req.uri().path().starts_with("/display/combat/"))
        && !req.uri().path().ends_with("/data.json") && app.cfg.rust_routes.iter().any(|r| r == "live") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::display_pages(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && matches!(req.uri().path(), "/cockpit" | "/player-cockpit") && app.cfg.rust_routes.iter().any(|r| r == "live") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        let f = if uri.path() == "/cockpit" { pages::cockpit } else { pages::player_cockpit };
        if let Ok(Some(resp)) = page_blocking(move || f(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/api/sessions/") && req.uri().path().ends_with("/live-audio/download") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (cfg, uri, headers) = (app.cfg.clone(), req.uri().clone(), req.headers().clone());
        match tokio::task::spawn_blocking(move || apis::live_audio_download(&cfg, &uri, &headers)).await {
            Ok(Some(apis::LiveDownload::Answer(r))) => return r,
            Ok(Some(apis::LiveDownload::Concat(segs, out, name))) => {
                if let Err(msg) = apis::concat_live_segments(&segs, &out).await {
                    return ai_more::detail(axum::http::StatusCode::BAD_REQUEST, msg);
                }
                let extra = files::Extra {
                    content_type: None,
                    headers: vec![(axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"").parse().unwrap()), (axum::http::HeaderName::from_static("x-nd-served-by"), axum::http::HeaderValue::from_static("gateway"))],
                };
                if let Some(r) = files::send(req.method(), req.headers(), &out, extra).await {
                    return r;
                }
            }
            Ok(Some(apis::LiveDownload::File(path, name))) => {
                let extra = files::Extra {
                    content_type: None,
                    headers: vec![(axum::http::header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"").parse().unwrap()), (axum::http::HeaderName::from_static("x-nd-served-by"), axum::http::HeaderValue::from_static("gateway"))],
                };
                if let Some(r) = files::send(req.method(), req.headers(), &path, extra).await {
                    return r;
                }
            }
            _ => {}
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/join/") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || share::join_form(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path().starts_with("/share/") && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || share::share_page(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if req.method() == axum::http::Method::GET && req.uri().path() == "/dice" && app.cfg.rust_routes.iter().any(|r| r == "pages") {
        let (pages, cfg, uri, headers) = (app.pages.clone(), app.cfg.clone(), req.uri().clone(), req.headers().clone());
        if let Ok(Some(resp)) = page_blocking(move || pages::dice(&pages, &cfg, &uri, &headers)).await {
            return resp;
        }
    }
    if let Some(resp) = app.pages.serve(req.method(), req.uri(), req.headers()) {
        return resp;
    }
    app.proxy.forward(req, peer).await
}
