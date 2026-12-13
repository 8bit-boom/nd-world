//! Microphone and speech-to-text helpers for the browser: "transcribe this clip and store nothing" (the AI Chat mic, the entity Ask-AI mic,
//! the Speech tab, audio dropped into the Workbench composer) and, later, the live recording's pre-flight check.
//!
//! Routes:
//! * `POST /api/stt/transcribe`: multipart `file` (+ optional `language`, `prompt`, ignored until the Studio probe says Studio takes them) -> `{text, model, seconds}`.
//! * `POST /api/stt/capabilities/probe` (GM): five short test calls to Studio; which optional form fields it ACCEPTS (not whether it uses them)
//! * `GET /api/stt/capabilities` (GM): what the last probe found for the current model
//! * `GET|POST /api/stt/settings` (GM): the active world's language, vocabulary switch and extra terms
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
use crate::stt::SttOptions;
use crate::ai_more::detail;
use crate::config::Config;

const AUDIO_EXTS: &[&str] = &[".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];
const UPLOAD_PREFIX: &str = "/uploads/ai_attachments/";
const LONG_CLIP_HINT: &str = " For recordings longer than about a minute, use the \u{1F512} background job.";

enum Route {
    Transcribe,
    TranscribeUpload,
    Probe,
    CapsGet,
    SettingsGet,
    SettingsSet,
    /// `GET /api/sessions/<id>/live-transcript/check`
    Check(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    match (method.as_str(), path) {
        ("POST", "/api/stt/transcribe") => Some(Route::Transcribe),
        ("POST", "/api/stt/transcribe-upload") => Some(Route::TranscribeUpload),
        ("POST", "/api/stt/capabilities/probe") => Some(Route::Probe),
        ("GET", "/api/stt/capabilities") => Some(Route::CapsGet),
        ("GET", "/api/stt/settings") => Some(Route::SettingsGet),
        ("POST", "/api/stt/settings") => Some(Route::SettingsSet),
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
    Go { b: Backend, path: std::path::PathBuf, model: String, remove: bool, opts: SttOptions },
    /// the Studio capability probe (GM): the world it was asked in
    ProbeCaps { b: Backend, model: String },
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
    let (b, path, model, remove, opts) = match plan {
        Plan::Answer(r) => return Some(r),
        Plan::Probe { b, model } => return Some(probe(&b, &model).await),
        Plan::ProbeCaps { b, model } => return Some(probe_caps(&cfg, &b, &model).await),
        Plan::Go { b, path, model, remove, opts } => (b, path, model, remove, opts),
    };
    let seconds = crate::stt::duration(&path).await;
    let result = crate::stt::one_file_with(&b, &path, &model, &opts).await.map(|r| r.text);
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
fn gate(db: &rusqlite::Connection, cfg: &Config, uri: &axum::http::Uri, headers: &axum::http::HeaderMap) -> Result<i64, Response<Body>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let Some(p) = crate::layout::build(db, cfg, "POST", uri, headers, now).filter(|p| p.user_id > 0) else {
        return Err(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let wid = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()).unwrap_or(0);
    if p.is_gm {
        return Ok(wid);
    }
    let flag = |k: &str| p.world.as_ref().and_then(|w| w.get(k)).and_then(|v| v.as_i64()).unwrap_or(0) != 0;
    if flag("players_can_ask_ai") || flag("players_can_use_ai_chat") {
        return Ok(wid);
    }
    Err(detail(StatusCode::FORBIDDEN, "Speech-to-text is not available to you in this world."))
}

fn plan(cfg: &Config, route: &Route, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Plan {
    let Some(db) = crate::writes::open(cfg) else { return Plan::Answer(detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable")) };
    if let Route::Check(sid) = route {
        return check_plan(&db, cfg, *sid, uri, headers);
    }
    if matches!(route, Route::Probe | Route::CapsGet | Route::SettingsGet | Route::SettingsSet) {
        return gm_plan(&db, cfg, route, uri, headers, body);
    }
    let wid = match gate(&db, cfg, uri, headers) {
        Ok(w) => w,
        Err(r) => return Plan::Answer(r),
    };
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
            Plan::Go { b, path, model, remove: true, opts: options_for(&db, wid, &crate::stt::stt_model(cfg), None) }
        }
        Route::Check(_) | Route::Probe | Route::CapsGet | Route::SettingsGet | Route::SettingsSet => unreachable!("handled above"),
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
            Plan::Go { b, path, model: model.clone(), remove: false, opts: options_for(&db, wid, &model, None) }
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

// ── Studio capabilities and the per-world speech-to-text settings (GM only) ──────────────────────────────────────────────────────────────────────

/// `stt_world_settings` (idempotent; also made at start-up)
pub(crate) fn ensure_stt_settings(db: &rusqlite::Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS stt_world_settings (
            world_id INTEGER PRIMARY KEY,
            language TEXT NOT NULL DEFAULT '',
            vocabulary INTEGER NOT NULL DEFAULT 0,
            extra_terms TEXT NOT NULL DEFAULT '',
            updated_at INTEGER NOT NULL DEFAULT 0)",
    )
    .is_ok()
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// (language code or "", vocabulary on, extra terms) for a world
pub(crate) fn world_settings(db: &rusqlite::Connection, wid: i64) -> (String, bool, String) {
    ensure_stt_settings(db);
    db.query_row("SELECT language, vocabulary, extra_terms FROM stt_world_settings WHERE world_id = ?1", [wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0, r.get::<_, String>(2)?)))
        .unwrap_or_default()
}

/// The same, for the integration tests
pub fn world_settings_pub(db: &rusqlite::Connection, wid: i64) -> (String, bool, String) {
    world_settings(db, wid)
}

/// What the last probe stored for this model, or None
pub(crate) fn caps_for(db: &rusqlite::Connection, model: &str) -> Option<Value> {
    let raw: String = db.query_row("SELECT value FROM nd_prefs WHERE key = ?1", [format!("stt_caps:{model}")], |r| r.get(0)).ok()?;
    serde_json::from_str(&raw).ok().filter(|v: &Value| v.is_object())
}

/// The picker's code as Whisper-style servers know it ("zh-TW" has no code of its own: Chinese)
fn whisper_code(code: &str) -> String {
    if code == "zh-TW" { "zh".into() } else { code.to_string() }
}

/// The options a transcription of this world's audio carries: the language only when it is set AND the probe showed Studio accepts it, timed segments only when
/// the probe showed they are supported. `session_id` is for the vocabulary hint (only when that switch is on and Studio accepts a prompt).
pub(crate) fn options_for(db: &rusqlite::Connection, wid: i64, model: &str, session_id: Option<i64>) -> SttOptions {
    let _ = session_id;
    let (language, _vocab_on, _extra) = world_settings(db, wid);
    let caps = caps_for(db, model);
    let accepted = |k: &str| caps.as_ref().and_then(|c| c.get("accepted")).and_then(|a| a.get(k)).and_then(|v| v.as_bool()).unwrap_or(false);
    SttOptions {
        language: (!language.is_empty() && accepted("language")).then(|| whisper_code(&language)),
        prompt: None,
        verbose: caps.as_ref().and_then(|c| c.get("verbose")).and_then(|v| v.as_bool()).unwrap_or(false),
        temperature: None,
    }
}

fn gm_plan(db: &rusqlite::Connection, cfg: &Config, route: &Route, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Plan {
    let method = if matches!(route, Route::Probe | Route::SettingsSet) { "POST" } else { "GET" };
    let Some(p) = crate::layout::build(db, cfg, method, uri, headers, now_secs() as u64).filter(|p| p.user_id > 0) else {
        return Plan::Answer(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    if !p.is_gm {
        return Plan::Answer(detail(StatusCode::FORBIDDEN, "Only the GM can change speech-to-text settings."));
    }
    let Some(wid) = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()) else {
        return Plan::Answer(detail(StatusCode::BAD_REQUEST, "No active world"));
    };
    let model = crate::stt::stt_model(cfg);
    match route {
        Route::Probe => match crate::ai::backend(db) {
            None => Plan::Answer(detail(StatusCode::BAD_REQUEST, "Unsloth Studio STT: no Studio API key is set (Settings \u{2192} System).")),
            Some(b) => Plan::ProbeCaps { b, model },
        },
        Route::CapsGet => Plan::Answer(answer(&caps_for(db, &model).unwrap_or_else(|| json!({"probed": false})))),
        Route::SettingsGet => {
            let (language, vocabulary, extra_terms) = world_settings(db, wid);
            Plan::Answer(answer(&json!({"language": language, "vocabulary": vocabulary, "extra_terms": extra_terms})))
        }
        Route::SettingsSet => {
            let Ok(Value::Object(o)) = serde_json::from_slice::<Value>(body) else { return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Send a JSON object")) };
            let (mut language, mut vocabulary, mut extra) = world_settings(db, wid);
            if let Some(l) = o.get("language") {
                let l = l.as_str().unwrap_or("").trim().to_string();
                if !l.is_empty() && crate::i18n::language_name(&l).is_none() {
                    return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Unknown language"));
                }
                language = l;
            }
            if let Some(v) = o.get("vocabulary") {
                vocabulary = v.as_bool().unwrap_or(false);
            }
            if let Some(t) = o.get("extra_terms") {
                let t = t.as_str().unwrap_or("");
                if t.chars().count() > 2000 {
                    return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Extra terms: at most 2000 characters"));
                }
                extra = t.to_string();
            }
            ensure_stt_settings(db);
            let ok = db.execute(
                "INSERT INTO stt_world_settings (world_id, language, vocabulary, extra_terms, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(world_id) DO UPDATE SET language = excluded.language, vocabulary = excluded.vocabulary, extra_terms = excluded.extra_terms, updated_at = excluded.updated_at",
                rusqlite::params![wid, language, vocabulary as i64, extra, now_secs()],
            ).is_ok();
            if !ok {
                return Plan::Answer(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the settings"));
            }
            Plan::Answer(answer(&json!({"language": language, "vocabulary": vocabulary, "extra_terms": extra})))
        }
        _ => unreachable!("only the GM routes come here"),
    }
}

/// Five short test calls (a second of tone): the baseline, then one optional field each. A field counts as ACCEPTED when its call answers 2xx;
/// `verbose_json` counts as supported only when the answer carries a `segments` array. Whether Studio actually USES a field is not something a tone can show.
async fn probe_caps(cfg: &Arc<Config>, b: &Backend, model: &str) -> Response<Body> {
    use std::time::Duration;
    let wav = crate::studio::tone_wav();
    let call = |opts: SttOptions, secs: u64| {
        let (b, wav, model) = (b.clone(), wav.clone(), model.to_string());
        async move { tokio::time::timeout(Duration::from_secs(secs), crate::stt::stt_call_with(&b, wav, "nd-probe.wav", &model, &opts)).await }
    };
    // the first call may have to wait for Studio to load the speech model
    match call(SttOptions::default(), 120).await {
        Ok(Ok(_)) => {}
        Ok(Err((_, msg, _))) => return answer(&json!({"ok": false, "model": model, "message": msg})),
        Err(_) => return answer(&json!({"ok": false, "model": model, "message": "Studio did not answer within 120 s; it may still be loading the speech model."})),
    }
    let accepted = |r: Result<Result<crate::stt::SttResult, (u16, String, bool)>, tokio::time::error::Elapsed>| matches!(r, Ok(Ok(_)));
    let verbose = matches!(call(SttOptions { verbose: true, ..Default::default() }, 40).await, Ok(Ok(r)) if r.segments.is_some());
    let language = accepted(call(SttOptions { language: Some("en".into()), ..Default::default() }, 40).await);
    let prompt = accepted(call(SttOptions { prompt: Some("Test".into()), ..Default::default() }, 40).await);
    let temperature = accepted(call(SttOptions { temperature: Some(0.0), ..Default::default() }, 40).await);
    let caps = json!({"model": model, "accepted": {"language": language, "prompt": prompt, "temperature": temperature}, "verbose": verbose, "probed_at": now_secs(),
        "note": "accepted means Studio did not refuse the field; whether it uses it is not verified"});
    let (c, key, val) = (cfg.clone(), format!("stt_caps:{model}"), caps.to_string());
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(db) = crate::writes::open(&c) {
            let _ = db.execute("INSERT INTO nd_prefs (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", [key, val]);
        }
    })
    .await;
    answer(&json!({"ok": true, "caps": caps}))
}
