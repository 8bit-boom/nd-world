//! Microphone and speech-to-text helpers for the browser: "transcribe this clip and store nothing" (the AI Chat mic, the entity Ask-AI mic,
//! the Speech tab, audio dropped into the Workbench composer) and, later, the live recording's pre-flight check.
//!
//! Routes:
//! * `POST /api/stt/transcribe`: multipart `file` (+ optional `language`, `prompt`, ignored until the Studio probe says Studio takes them) -> `{text, model, seconds}`.
//! * `POST /api/stt/transcribe-upload`: JSON `{"url": "/uploads/ai_attachments/<name>"}`, a file the attachment upload already stored -> the same answer.
//!
//! Access (both): the GM, or a member of the active world whose world opted into `players_can_ask_ai` or `players_can_use_ai_chat`
//! (the rule of `require_ask_ai`). No audio or text is logged and nothing is kept: the clip lives in a temp file for the length of one call.
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::ai::Backend;
use crate::ai_more::detail;
use crate::config::Config;

const AUDIO_EXTS: &[&str] = &[".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];
const UPLOAD_PREFIX: &str = "/uploads/ai_attachments/";
const LONG_CLIP_HINT: &str = " For recordings longer than about a minute, use the \u{1F512} background job.";

enum Route {
    Transcribe,
    TranscribeUpload,
    /// `GET /api/sessions/<id>/live-transcript/check`
    Check(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match (method.as_str(), path) {
        ("POST", "/api/stt/transcribe") => Some(Route::Transcribe),
        ("POST", "/api/stt/transcribe-upload") => Some(Route::TranscribeUpload),
        ("GET", p) => {
            let id = p.strip_prefix("/api/sessions/")?.strip_suffix("/live-transcript/check")?;
            (!id.is_empty() && id.len() <= 15 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.parse().ok()).flatten().map(Route::Check)
        }
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

/// What the blocking front half decided: an answer, or a clip to transcribe
enum Plan {
    Answer(Response<Body>),
    Go { b: Backend, path: std::path::PathBuf, model: String, remove: bool },
    /// the live recording's pre-flight: one second of tone to Studio's transcription
    Probe { b: Backend, model: String },
}

fn max_bytes() -> usize {
    std::env::var("MAX_AI_ATTACHMENT_BYTES").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(25 * 1024 * 1024)
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let route = parse(req.method(), req.uri().path())?;
    let (parts, body) = req.into_parts();
    let limit = max_bytes() + (1 << 20);
    let bytes = match axum::body::to_bytes(body, limit).await {
        Ok(b) => b,
        Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "File too large")),
    };
    let c2 = cfg.clone();
    let (uri, headers) = (parts.uri.clone(), parts.headers.clone());
    let plan = tokio::task::spawn_blocking(move || plan(&c2, &route, &uri, &headers, &bytes)).await.ok()?;
    let (b, path, model, remove) = match plan {
        Plan::Answer(r) => return Some(r),
        Plan::Probe { b, model } => return Some(probe(&b, &model).await),
        Plan::Go { b, path, model, remove } => (b, path, model, remove),
    };
    let seconds = crate::stt::duration(&path).await;
    let result = crate::stt::one_file(&b, &path, &model).await;
    if remove {
        let _ = std::fs::remove_file(&path);
    }
    match result {
        Ok(t) => {
            let text = crate::edits::py_strip_pub(&crate::stt::collapse_repeats(&t));
            Some(answer(&json!({"text": text, "model": model, "seconds": seconds})))
        }
        Err(e) => {
            let (code, msg) = if e.retryable { (StatusCode::SERVICE_UNAVAILABLE, format!("{}{LONG_CLIP_HINT}", e.message)) } else { (StatusCode::BAD_REQUEST, e.message) };
            Some(detail(code, msg))
        }
    }
}

/// The pre-flight of a live recording: does Studio's speech model answer? `{"ok": true}` or `{"ok": false, "message", "model"}`. A silent second of tone is sent
/// (the HTTP status is the signal, never the text). Studio's first answer after it starts can take a while (it loads the model), so 25 s at most.
async fn probe(b: &Backend, model: &str) -> Response<Body> {
    let call = crate::stt::stt_call_pub(b, crate::studio::tone_wav(), "nd-health-check.wav", model);
    let v = match tokio::time::timeout(std::time::Duration::from_secs(25), call).await {
        Ok(Ok(_)) => json!({"ok": true, "backend": "unsloth", "model": model}),
        Ok(Err((_, msg, _))) => json!({"ok": false, "backend": "unsloth", "model": model, "message": msg}),
        Err(_) => json!({"ok": false, "backend": "unsloth", "model": model, "message": "Studio did not answer within 25 s; it may still be loading the speech model."}),
    };
    answer(&v)
}

fn answer(v: &Value) -> Response<Body> {
    crate::edits::json_response(v).unwrap_or_else(|| detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not build the answer"))
}

/// The ask-AI rule: a GM always; a member only when the active world opted in. Err = the refusal to send.
fn gate(db: &rusqlite::Connection, cfg: &Config, uri: &axum::http::Uri, headers: &axum::http::HeaderMap) -> Result<(), Response<Body>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let Some(p) = crate::layout::build(db, cfg, "POST", uri, headers, now).filter(|p| p.user_id > 0) else {
        return Err(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    if p.is_gm {
        return Ok(());
    }
    let flag = |k: &str| p.world.as_ref().and_then(|w| w.get(k)).and_then(|v| v.as_i64()).unwrap_or(0) != 0;
    if flag("players_can_ask_ai") || flag("players_can_use_ai_chat") {
        return Ok(());
    }
    Err(detail(StatusCode::FORBIDDEN, "Speech-to-text is not available to you in this world."))
}

fn plan(cfg: &Config, route: &Route, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Plan {
    let Some(db) = crate::writes::open(cfg) else { return Plan::Answer(detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable")) };
    if let Route::Check(sid) = route {
        return check_plan(&db, cfg, *sid, uri, headers);
    }
    if let Err(r) = gate(&db, cfg, uri, headers) {
        return Plan::Answer(r);
    }
    let Some(b) = crate::ai::backend(&db) else {
        return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Unsloth Studio STT: no Studio API key is set (Settings \u{2192} System)."));
    };
    let model = crate::stt::stt_model(cfg);
    match route {
        Route::Transcribe => {
            let Some((_form, files)) = crate::form::parse_multipart(headers, body) else {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Send the clip as a multipart form with a file field."));
            };
            let Some(file) = files.iter().find(|x| x.name == "file") else {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, "No file uploaded"));
            };
            let ext = std::path::Path::new(&file.filename).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_else(|| ".webm".into());
            if !AUDIO_EXTS.contains(&ext.as_str()) {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, format!("Unsupported audio type '{ext}' \u{2014} allowed: {}", AUDIO_EXTS.join(", "))));
            }
            if file.data.is_empty() {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, "No audio to transcribe"));
            }
            if file.data.len() > max_bytes() {
                return Plan::Answer(detail(StatusCode::PAYLOAD_TOO_LARGE, "File too large"));
            }
            let path = std::env::temp_dir().join(format!("nd-stt-{:032x}{ext}", rand::random::<u128>()));
            if std::fs::write(&path, &file.data).is_err() {
                return Plan::Answer(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not write the clip to a temporary file"));
            }
            Plan::Go { b, path, model, remove: true }
        }
        Route::Check(_) => unreachable!("handled above"),
        Route::TranscribeUpload => {
            let url = serde_json::from_slice::<Value>(body).ok().and_then(|v| v.get("url").and_then(|u| u.as_str()).map(str::to_string)).unwrap_or_default();
            let Some(name) = url.strip_prefix(UPLOAD_PREFIX) else {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Only files in /uploads/ai_attachments/ can be transcribed"));
            };
            if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") || name.contains('\0') {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Bad file name"));
            }
            let ext = std::path::Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
            if !AUDIO_EXTS.contains(&ext.as_str()) {
                return Plan::Answer(detail(StatusCode::BAD_REQUEST, "That file is not audio"));
            }
            let Some(root) = cfg.db_path.parent() else { return Plan::Answer(detail(StatusCode::INTERNAL_SERVER_ERROR, "No uploads folder")) };
            let path = root.join("uploads").join("ai_attachments").join(name);
            if !path.is_file() {
                return Plan::Answer(detail(StatusCode::NOT_FOUND, "No such uploaded file"));
            }
            Plan::Go { b, path, model, remove: false }
        }
    }
}

/// The session editor rule (the same as the live recorder's append route): a signed-in member who may edit the world's sessions section.
pub(crate) fn is_session_editor(p: &crate::layout::PageCtx, world: &serde_json::Map<String, Value>) -> bool {
    p.user_id > 0 && crate::pages::edit_level(p, world, "sessions") == Some(true)
}

fn check_plan(db: &rusqlite::Connection, cfg: &Config, sid: i64, uri: &axum::http::Uri, headers: &axum::http::HeaderMap) -> Plan {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let Some(p) = crate::layout::build(db, cfg, "GET", uri, headers, now).filter(|p| p.user_id > 0) else {
        return Plan::Answer(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    // a missing session and a session the person may not record into look the same
    let gs = db.query_row("SELECT world_id FROM game_sessions WHERE id = ?1", [sid], |r| r.get::<_, i64>(0)).ok();
    let world = gs.and_then(|wid| db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok());
    let Some(world) = world.filter(|w| is_session_editor(&p, w)) else { return Plan::Answer(crate::idpages::refusal(404)) };
    let _ = world;
    let model = crate::stt::stt_model(cfg);
    match crate::ai::backend(db) {
        None => Plan::Answer(answer(&json!({"ok": false, "backend": "unsloth", "model": model,
            "message": "Speech-to-text runs on Unsloth Studio, but no Studio API key is set (Settings \u{2192} System)."}))),
        Some(b) => Plan::Probe { b, model },
    }
}
