//! Microphone and speech-to-text helpers for the browser: "transcribe this clip and store nothing" (the AI Chat mic, the entity Ask-AI mic,
//! the Speech tab, audio dropped into the Workbench composer) and, later, the live recording's pre-flight check.
//!
//! Routes:
//! * `POST /api/stt/transcribe`: multipart `file` (+ optional `language`, `prompt`, ignored until the Studio probe says Studio takes them) -> `{text, model, seconds}`.
//! * `POST /api/stt/capabilities/probe` (GM): five short test calls to Studio; which optional form fields it ACCEPTS (not whether it uses them)
//! * `GET /api/stt/capabilities` (GM): what the last probe found for the current model
//! * `GET /api/stt/storage` (GM): how much recorded audio each session of the active world holds, and the free disk space
//! * `GET /api/stt/vocabulary?session_id=` (GM): the campaign's names and the hint that would be sent
//! * `GET|POST /api/stt/settings` (GM): the active world's language, vocabulary switch and extra terms
//! * `GET|POST /api/mic/prefs` (any signed-in user): the person's microphone defaults `{preset, overrides, dictation}`; the device choice stays in the browser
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
    Vocabulary,
    Storage,
    PrefsGet,
    PrefsSet,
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
        ("GET", "/api/stt/vocabulary") => Some(Route::Vocabulary),
        ("GET", "/api/stt/storage") => Some(Route::Storage),
        ("POST", "/api/stt/settings") => Some(Route::SettingsSet),
        ("GET", "/api/mic/prefs") => Some(Route::PrefsGet),
        ("POST", "/api/mic/prefs") => Some(Route::PrefsSet),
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
/// Ok: the active world, and the member asking (None for the GM).
fn gate(db: &rusqlite::Connection, cfg: &Config, uri: &axum::http::Uri, headers: &axum::http::HeaderMap) -> Result<(i64, Option<i64>), Response<Body>> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let Some(p) = crate::layout::build(db, cfg, "POST", uri, headers, now).filter(|p| p.user_id > 0) else {
        return Err(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let wid = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()).unwrap_or(0);
    if p.is_gm {
        return Ok((wid, None));
    }
    let flag = |k: &str| p.world.as_ref().and_then(|w| w.get(k)).and_then(|v| v.as_i64()).unwrap_or(0) != 0;
    if flag("players_can_ask_ai") || flag("players_can_use_ai_chat") {
        return Ok((wid, Some(p.user_id)));
    }
    Err(detail(StatusCode::FORBIDDEN, "Speech-to-text is not available to you in this world."))
}

fn plan(cfg: &Config, route: &Route, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Plan {
    let Some(db) = crate::writes::open(cfg) else { return Plan::Answer(detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable")) };
    if let Route::Check(sid) = route {
        return check_plan(&db, cfg, *sid, uri, headers);
    }
    if matches!(route, Route::PrefsGet | Route::PrefsSet) {
        return prefs_plan(&db, cfg, route, uri, headers, body);
    }
    if matches!(route, Route::Probe | Route::CapsGet | Route::SettingsGet | Route::SettingsSet | Route::Vocabulary | Route::Storage) {
        return gm_plan(&db, cfg, route, uri, headers, body);
    }
    let (wid, member) = match gate(&db, cfg, uri, headers) {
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
            Plan::Go { b, path, model, remove: true, opts: options_for_viewer(&db, wid, &crate::stt::stt_model(cfg), None, member) }
        }
        Route::Check(_) | Route::PrefsGet | Route::PrefsSet | Route::Probe | Route::CapsGet | Route::SettingsGet | Route::SettingsSet | Route::Vocabulary | Route::Storage => unreachable!("handled above"),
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
            // a member has only their own upload transcribed (the transcript is the recording, read out)
            if let Some(user) = member {
                if !crate::ai::player_may_read_upload(&db, root, user, name) {
                    return Plan::Answer(detail(StatusCode::FORBIDDEN, crate::ai::PLAYER_ATTACHMENT_REFUSAL));
                }
            }
            Plan::Go { b, path, model: model.clone(), remove: false, opts: options_for_viewer(&db, wid, &model, None, member) }
        }
    }
}

// ── per-account microphone defaults (MIC-25) ──

const PRESET_IDS: [&str; 4] = ["laptop", "speakerphone", "studio", "custom"];
const BITRATES: [i64; 5] = [16000, 24000, 32000, 48000, 64000];

/// `{preset, overrides: {ec, ns, agc, bitrate}, dictation: {holdMs, silenceStopSec}}` with the rules of `resolvePreset` (an unknown preset is dropped, an override of the
/// wrong type or an unlisted bitrate is dropped, numbers are clamped); every other key is dropped. Pure, tested.
pub(crate) fn clean_prefs(raw: &Value) -> Value {
    let mut out = serde_json::Map::new();
    let Some(o) = raw.as_object() else { return Value::Object(out) };
    if let Some(p) = o.get("preset").and_then(|v| v.as_str()).filter(|p| PRESET_IDS.contains(p)) {
        out.insert("preset".into(), json!(p));
    }
    if let Some(ov) = o.get("overrides").and_then(|v| v.as_object()) {
        let mut m = serde_json::Map::new();
        for k in ["ec", "ns", "agc"] {
            if let Some(b) = ov.get(k).and_then(|v| v.as_bool()) {
                m.insert(k.into(), json!(b));
            }
        }
        if let Some(b) = ov.get("bitrate").and_then(|v| v.as_i64()).filter(|b| BITRATES.contains(b)) {
            m.insert("bitrate".into(), json!(b));
        }
        out.insert("overrides".into(), Value::Object(m));
    }
    if let Some(d) = o.get("dictation").and_then(|v| v.as_object()) {
        let mut m = serde_json::Map::new();
        if let Some(n) = d.get("holdMs").and_then(|v| v.as_f64()).filter(|n| n.is_finite()) {
            m.insert("holdMs".into(), json!((n as i64).clamp(150, 1500)));
        }
        if let Some(n) = d.get("silenceStopSec").and_then(|v| v.as_f64()).filter(|n| n.is_finite()) {
            m.insert("silenceStopSec".into(), json!((n as i64).clamp(5, 120)));
        }
        out.insert("dictation".into(), Value::Object(m));
    }
    Value::Object(out)
}

/// Stored in `user_view_prefs` with section 'mic' (written directly: `view_clean` only knows the layout sections)
fn prefs_plan(db: &rusqlite::Connection, cfg: &Config, route: &Route, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Plan {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let Some(p) = crate::layout::build(db, cfg, "POST", uri, headers, now).filter(|p| p.user_id > 0) else {
        return Plan::Answer(detail(StatusCode::UNAUTHORIZED, "Authentication required"));
    };
    let uid = p.user_id;
    if matches!(route, Route::PrefsSet) {
        let Ok(v) = serde_json::from_slice::<Value>(body) else { return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Send a JSON object")) };
        if !v.is_object() {
            return Plan::Answer(detail(StatusCode::BAD_REQUEST, "Send a JSON object"));
        }
        let text = clean_prefs(&v).to_string();
        use rusqlite::types::Value as Sql;
        let row: Option<i64> = db.query_row("SELECT id FROM user_view_prefs WHERE user_id = ?1 AND section = 'mic' LIMIT 1", [uid], |r| r.get(0)).ok();
        let ok = match row {
            Some(id) => crate::orm::update(db, "user_view_prefs", id, &[("prefs_json", Sql::Text(text))]).is_some(),
            None => crate::orm::insert(db, "user_view_prefs", &[("user_id", Sql::Integer(uid)), ("section", Sql::Text("mic".into())), ("prefs_json", Sql::Text(text))]).is_some(),
        };
        if !ok {
            return Plan::Answer(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save"));
        }
    }
    let raw: Option<String> = db.query_row("SELECT prefs_json FROM user_view_prefs WHERE user_id = ?1 AND section = 'mic' LIMIT 1", [uid], |r| r.get::<_, Option<String>>(0)).ok().flatten();
    let prefs = clean_prefs(&raw.and_then(|r| serde_json::from_str::<Value>(&r).ok()).unwrap_or(json!({})));
    Plan::Answer(answer(&json!({"prefs": prefs})))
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
    options_for_viewer(db, wid, model, session_id, None)
}

/// The names a member (not the GM) may have hinted to the speech model: player characters and the entries they can already see.
/// No pins, session picks or GM terms - a hint can come back in the transcript.
fn member_vocabulary(db: &rusqlite::Connection, wid: i64, user: i64) -> Vec<String> {
    let (mut out, mut seen) = (vec![], std::collections::HashSet::new());
    let viewer = crate::audience::Viewer::Player(user);
    let sql = format!("SELECT name FROM player_characters WHERE world_id = ?1 UNION ALL SELECT name FROM (SELECT name FROM entities WHERE world_id = ?1{} ORDER BY updated_at DESC LIMIT 120)",
        crate::audience::seen_entities_sql("", viewer));
    if let Ok(mut st) = db.prepare(&sql) {
        let names: Vec<String> = st.query_map([wid], |r| r.get::<_, Option<String>>(0)).map(|it| it.flatten().flatten().collect()).unwrap_or_default();
        for n in names {
            push_name(&mut out, &mut seen, &crate::audience::text_for(&n, viewer).unwrap_or_default());
        }
    }
    out.truncate(120);
    out
}

/// [`options_for`] for a caller: `member` is the signed-in user when they are not the GM
fn options_for_viewer(db: &rusqlite::Connection, wid: i64, model: &str, session_id: Option<i64>, member: Option<i64>) -> SttOptions {
    let (language, vocab_on, _extra) = world_settings(db, wid);
    let caps = caps_for(db, model);
    let accepted = |k: &str| caps.as_ref().and_then(|c| c.get("accepted")).and_then(|a| a.get(k)).and_then(|v| v.as_bool()).unwrap_or(false);
    SttOptions {
        language: (!language.is_empty() && accepted("language")).then(|| whisper_code(&language)),
        prompt: if vocab_on && accepted("prompt") {
            let names = match member { Some(user) => member_vocabulary(db, wid, user), None => vocabulary(db, wid, session_id) };
            Some(prompt_for(&names)).filter(|p| !p.is_empty())
        } else { None },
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
        Route::Storage => {
            let Some(root) = cfg.db_path.parent().map(|p| p.join("uploads")) else { return Plan::Answer(detail(StatusCode::INTERNAL_SERVER_ERROR, "No uploads folder")) };
            let mut sessions = vec![];
            let mut total = 0u64;
            if let Ok(mut st) = db.prepare("SELECT id, COALESCE(title, ''), COALESCE(session_num, 0) FROM game_sessions WHERE world_id = ?1 ORDER BY id DESC") {
                let rows: Vec<(i64, String, i64)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()).unwrap_or_default();
                for (id, title, num) in rows {
                    let (bytes, files, oldest, newest) = crate::live_segments::dir_stats(&root.join("live").join(id.to_string()));
                    if files > 0 {
                        total += bytes;
                        sessions.push(json!({"id": id, "title": title, "session_num": num, "bytes": bytes, "segments": files, "oldest": oldest, "newest": newest}));
                    }
                }
            }
            let free = crate::disk::free_bytes(crate::disk::existing_dir(&root));
            Plan::Answer(answer(&json!({"sessions": sessions, "total_bytes": total, "free_bytes": free, "reserve_bytes": crate::disk::reserve_bytes()})))
        }
        Route::Vocabulary => {
            let sid = crate::pages::query_param(uri, "session_id").and_then(|v| v.trim().parse::<i64>().ok()).filter(|s| *s > 0);
            let names = vocabulary(db, wid, sid);
            let (_, vocab_on, _) = world_settings(db, wid);
            let accepts = caps_for(db, &model).and_then(|c| c.get("accepted").and_then(|a| a.get("prompt")).and_then(|v| v.as_bool())).unwrap_or(false);
            Plan::Answer(answer(&json!({"names": names, "prompt": prompt_for(&names), "will_send_prompt": vocab_on && accepts && !names.is_empty()})))
        }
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

// ── Campaign vocabulary: a prompt when Studio takes one, name suggestions when it does not ─────────────────────────────────────────────────────

const MAX_NAMES: usize = 120;
const PROMPT_CHARS: usize = 600;

fn push_name(out: &mut Vec<String>, seen: &mut std::collections::HashSet<String>, name: &str) {
    let n = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if n.chars().count() < 3 || out.len() >= MAX_NAMES || n.chars().count() > 80 {
        return;
    }
    if seen.insert(n.to_lowercase()) {
        out.push(n);
    }
}

/// The names the table is likely to say, at most 120, most important first: the campaign's pins, the parties' members, the session's NPC picks, the extra terms.
pub(crate) fn vocabulary(db: &rusqlite::Connection, wid: i64, session_id: Option<i64>) -> Vec<String> {
    let (mut out, mut seen) = (vec![], std::collections::HashSet::new());
    let text = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Option<String> { db.query_row(sql, p, |r| r.get::<_, Option<String>>(0)).ok().flatten() };
    // 1. the campaign's pins (the session's campaign, else the world's first)
    let campaign: Option<i64> = session_id
        .and_then(|sid| db.query_row("SELECT id FROM campaigns WHERE world_id = ?1 AND session_id = ?2 ORDER BY id LIMIT 1", rusqlite::params![wid, sid], |r| r.get(0)).ok())
        .or_else(|| db.query_row("SELECT MIN(id) FROM campaigns WHERE world_id = ?1", [wid], |r| r.get::<_, Option<i64>>(0)).ok().flatten());
    if let Some(cid) = campaign {
        if let Ok(mut st) = db.prepare("SELECT kind, ref FROM session_room_items WHERE world_id = ?1 AND game_session_id = ?2 AND kind IN ('entity', 'party', 'quest') ORDER BY sort, id") {
            let pins: Vec<(String, String)> = st.query_map(rusqlite::params![wid, cid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default();
            for (kind, r) in pins {
                let id: i64 = r.parse().unwrap_or(0);
                let sql = match kind.as_str() {
                    "entity" => "SELECT name FROM entities WHERE id = ?1 AND world_id = ?2",
                    "party" => "SELECT name FROM parties WHERE id = ?1 AND world_id = ?2",
                    _ => "SELECT title FROM quests WHERE id = ?1 AND world_id = ?2",
                };
                if let Some(n) = text(sql, &[&id, &wid]) {
                    push_name(&mut out, &mut seen, &n);
                }
            }
        }
    }
    // 2. the party members of the world's parties (player characters, and entities listed as members)
    if let Ok(mut st) = db.prepare("SELECT member_pc_ids_json, member_entity_ids_json FROM parties WHERE world_id = ?1 ORDER BY id") {
        let lists: Vec<(Option<String>, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default();
        let ids_of = |raw: Option<String>| -> Vec<i64> {
            match raw.and_then(|r| serde_json::from_str::<Value>(&r).ok()) {
                Some(Value::Array(ids)) => ids.iter().filter_map(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok()))).collect(),
                _ => vec![],
            }
        };
        for (pcs, ents) in lists {
            for id in ids_of(pcs) {
                if let Some(n) = text("SELECT name FROM player_characters WHERE id = ?1", &[&id]) {
                    push_name(&mut out, &mut seen, &n);
                }
            }
            for id in ids_of(ents) {
                if let Some(n) = text("SELECT name FROM entities WHERE id = ?1 AND world_id = ?2", &[&id, &wid]) {
                    push_name(&mut out, &mut seen, &n);
                }
            }
        }
    }
    // 3. the session's own NPC picks
    if let Some(sid) = session_id {
        if let Some(Value::Array(picks)) = text("SELECT npcs_json FROM game_sessions WHERE id = ?1 AND world_id = ?2", &[&sid, &wid]).filter(|r| !r.is_empty()).and_then(|r| serde_json::from_str::<Value>(&r).ok()) {
            for n in picks {
                let Some(eid) = n.get("entity_id").and_then(|v| v.as_i64()) else { continue };
                let sql = if n.get("kind").and_then(|k| k.as_str()) == Some("player_character") { "SELECT name FROM player_characters WHERE id = ?1" } else { "SELECT name FROM entities WHERE id = ?1" };
                if let Some(name) = text(sql, &[&eid]) {
                    push_name(&mut out, &mut seen, &name);
                }
            }
        }
    }
    // 4. the GM's extra terms
    let (_, _, extra) = world_settings(db, wid);
    for t in extra.split(|c| c == ',' || c == '\n') {
        push_name(&mut out, &mut seen, t);
    }
    out
}

/// "Names: A, B, C", cut at a name boundary to about 600 characters (Whisper prompts are limited to about 224 tokens; assumed to hold for Studio's model). Empty for no names.
pub(crate) fn prompt_for(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let mut out = String::from("Names: ");
    for (i, n) in names.iter().enumerate() {
        let add = if i == 0 { n.clone() } else { format!(", {n}") };
        if out.chars().count() + add.chars().count() > PROMPT_CHARS {
            break;
        }
        out.push_str(&add);
    }
    out
}

fn levenshtein(a: &[char], b: &[char]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Letters a speech model hears as one another at the start of a word (v/w, b/p, c/k/s ...)
fn first_letters_alike(a: char, b: char) -> bool {
    a == b || ["vw", "bp", "ck", "ks", "cs", "sz", "dt", "gk", "fv", "jy", "ae", "io"].iter().any(|g| g.contains(a) && g.contains(b))
}

const COMMON_WORDS: &[&str] = &[
    "that", "this", "with", "from", "have", "were", "they", "them", "then", "than", "what", "when", "where", "will", "would", "could", "should", "there", "their", "about", "which",
    "into", "your", "just", "over", "also", "some", "been", "does", "back", "here", "very", "only", "like", "come", "goes", "went", "take", "make", "know", "okay", "yeah", "well",
    "roll", "dice", "turn", "attack", "damage", "check", "save", "move", "that's", "его", "это", "как", "что", "когда", "тогда", "потом", "здесь", "очень", "можно",
];

/// A deterministic fuzzy match of the transcript against the campaign's names: pairs (what was heard, the name) where a word or word group of the text
/// is close to a name (edit distance at most 34 % of the name's length, a first letter that sounds the same, at least 4 letters), not an exact match and not a
/// common word. It never changes the text; the pairs are shown to the GM (MIC-22).
pub(crate) fn suggest_names(text: &str, names: &[String]) -> Vec<(String, String)> {
    let tokens: Vec<String> = text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-').filter(|t| !t.is_empty()).map(|t| t.trim_matches(|c| c == '\'' || c == '-').to_string()).filter(|t| !t.is_empty()).collect();
    let mut out: Vec<(String, String)> = vec![];
    for name in names {
        let words: Vec<&str> = name.split_whitespace().collect();
        let n = words.len().clamp(1, 3);
        let target: Vec<char> = name.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == ' ').collect();
        if target.len() < 4 || tokens.len() < n {
            continue;
        }
        for w in tokens.windows(n) {
            let heard = w.join(" ");
            let cand: Vec<char> = heard.to_lowercase().chars().collect();
            if cand == target || cand.len() < 4 {
                continue;
            }
            if n == 1 && COMMON_WORDS.contains(&heard.to_lowercase().as_str()) {
                continue;
            }
            if !first_letters_alike(cand[0], target[0]) {
                continue;
            }
            let d = levenshtein(&cand, &target);
            if (d as f64) <= 0.34 * target.len() as f64 && !out.iter().any(|(h, nm)| h.eq_ignore_ascii_case(&heard) && nm == name) {
                out.push((heard, name.clone()));
            }
        }
    }
    out
}

#[cfg(test)]
mod vocab_tests {
    use super::*;

    #[test]
    fn suggest_names_finds_close_misspellings() {
        let names = vec!["Varga Orlov".to_string(), "Kessa Morn".to_string()];
        let s = suggest_names("warga orlof drew his blade", &names);
        assert_eq!(s, vec![("warga orlof".to_string(), "Varga Orlov".to_string())]);
        assert!(suggest_names("the cat sat", &names).is_empty());
        assert!(suggest_names("Varga Orlov drew his blade", &names).is_empty(), "an exact match needs no suggestion");
        let one = suggest_names("we met Kesa at the inn", &["Kessa".to_string()]);
        assert_eq!(one, vec![("Kesa".to_string(), "Kessa".to_string())]);
        assert!(suggest_names("then", &["Thorn".to_string()]).is_empty(), "common words are skipped");
    }

    #[test]
    fn the_prompt_is_short_and_cut_at_a_name() {
        assert_eq!(prompt_for(&[]), "");
        assert_eq!(prompt_for(&["Varga Orlov".into(), "Kessa Morn".into()]), "Names: Varga Orlov, Kessa Morn");
        let many: Vec<String> = (0..200).map(|i| format!("Name{i:03}")).collect();
        let p = prompt_for(&many);
        assert!(p.chars().count() <= 600, "{}", p.len());
        assert!(p.ends_with(|c: char| c.is_ascii_digit()), "cut between names, not inside one");
    }
}
