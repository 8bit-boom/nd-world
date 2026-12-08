//! Audio from Unsloth Studio for a world: speech (narration, character lines), cloned voices, and music / sound effects, with the text, prompt and
//! title taken from the world (a session's summary, an NPC, a place, a faction). GM only. Studio's `/api/inference/audio/run` can take minutes, so a run is a
//! background operation (state in `studio_ops`, followed with `audio/op?id=`); the finished clips are saved as GM-only clips of the world (the audio library),
//! never shown to players until the GM shares them. Which models and voices exist comes from Studio's own catalog (`audio/catalog`).
use crate::ai::Backend;
use crate::studio::send_for;
use crate::studio_export::{db, mark, persist, set};
use crate::Config;
use axum::body::Body;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

/// the scalar fields (and short string lists) of one catalog entry: enough to pick a model without assuming Studio's schema
fn slim(e: &Value) -> Value {
    let Some(o) = e.as_object() else { return e.clone() };
    let mut out = Map::new();
    for (k, v) in o.iter().take(40) {
        match v {
            Value::String(t) => { out.insert(k.clone(), json!(t.chars().take(160).collect::<String>())); }
            Value::Bool(_) | Value::Number(_) => { out.insert(k.clone(), v.clone()); }
            Value::Array(a) if a.len() <= 12 && a.iter().all(|x| x.is_string()) => { out.insert(k.clone(), v.clone()); }
            _ => {}
        }
    }
    Value::Object(out)
}

fn list_of(v: &Value, key: &str) -> Vec<Value> {
    match v { Value::Array(a) => a.clone(), Value::Object(o) => o.get(key).and_then(Value::as_array).cloned().unwrap_or_default(), _ => vec![] }
}

/// GET audio/catalog: Studio's audio models (slimmed) and its saved voices
pub async fn catalog(b: &Backend) -> Option<Response<Body>> {
    let cat = send_for(b, "GET", "/api/inference/audio/catalog", None, 30).await;
    let voices = send_for(b, "GET", "/api/inference/audio/voices", None, 30).await.ok();
    match cat {
        Err(f) => Some(crate::ai_more::detail(StatusCode::from_u16(if f.status == 0 { 502 } else { f.status }).unwrap_or(StatusCode::BAD_GATEWAY), &f.msg)),
        Ok(c) => {
            let models: Vec<Value> = list_of(&c, "models").iter().take(400).map(slim).collect();
            let voices: Vec<Value> = voices.map(|v| list_of(&v, "voices")).unwrap_or_default().iter().take(200).map(slim).collect();
            crate::edits::json_response(&json!({"models": models, "voices": voices}))
        }
    }
}

fn sentence_cut(t: &str, n: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= n { return t; }
    let cut: String = t.chars().take(n).collect();
    match cut.rfind(|c| c == '.' || c == '!' || c == '?') { Some(i) if i > n / 3 => cut[..=i].to_string(), _ => format!("{}…", cut.trim_end()) }
}

/// What to say or play for a thing of the world, as starting text the GM can edit: `kind` = session | entity, `id`
pub fn world_text(kind: &str, name: &str, subtype: &str, summary: &str) -> Value {
    let flavour = match subtype.to_lowercase().as_str() {
        _ if kind == "session" => "Opening title theme for a tabletop role-playing session",
        _ => match kind {
            "location" | "place" => "Atmospheric ambient instrumental underscore for a location",
            "organization" | "faction" => "Anthem and ambience for a faction",
            "creature" | "monster" => "Tense encounter music for a creature",
            "character" | "npc" => "Character theme for a person",
            _ => "Instrumental background music",
        },
    };
    let gist = sentence_cut(summary, 320);
    json!({"name": name, "kind": kind, "text": sentence_cut(summary, 3000),
        "speak": if kind == "session" { format!("Previously, in {name}. {}", sentence_cut(summary, 2500)) } else { sentence_cut(summary, 2500) },
        "music_prompt": format!("{flavour}: {name}. {gist}"),
        "video_prompt": format!("Cinematic shot of {name}. {gist}")})
}

/// GET audio/context?kind=session|entity&id=: the world's own text for that thing, with ready prompts
pub async fn context(cfg: &Arc<Config>, wid: i64, uri: &Uri) -> Option<Response<Body>> {
    let kind = crate::pages::query_param(uri, "kind").unwrap_or_default();
    let id: i64 = crate::pages::query_param(uri, "id")?.parse().ok()?;
    let c = cfg.clone();
    let row = tokio::task::spawn_blocking(move || -> Option<Value> {
        let d = crate::writes::open(&c)?;
        if kind == "session" {
            let (num, title, summary): (Option<i64>, Option<String>, Option<String>) = d.query_row("SELECT session_num, title, summary FROM game_sessions WHERE id=?1 AND world_id=?2", rusqlite::params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
            let name = title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| format!("Session {}", num.unwrap_or(0)));
            Some(world_text("session", &name, "", &summary.unwrap_or_default()))
        } else {
            let (k, name, sub, summary): (Option<String>, Option<String>, Option<String>, Option<String>) = d.query_row("SELECT kind, name, subtype, summary FROM entities WHERE id=?1 AND world_id=?2", rusqlite::params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
            Some(world_text(&k.unwrap_or_default(), &name.unwrap_or_default(), &sub.unwrap_or_default(), &summary.unwrap_or_default()))
        }
    }).await.ok()?;
    match row { Some(v) => crate::edits::json_response(&v), None => Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Nothing like that in this world.")) }
}

/// GET audio/lookup?q=: sessions and entities of this world whose title or name matches (for the picker)
pub async fn lookup(cfg: &Arc<Config>, wid: i64, uri: &Uri) -> Option<Response<Body>> {
    let q = crate::pages::query_param(uri, "q").unwrap_or_default();
    let like = format!("%{}%", q.trim().replace('%', "").replace('_', " ").chars().take(60).collect::<String>());
    let c = cfg.clone();
    let rows = tokio::task::spawn_blocking(move || -> Option<Vec<Value>> {
        let d = crate::writes::open(&c)?;
        let mut out = vec![];
        let mut st = d.prepare("SELECT id, session_num, title FROM game_sessions WHERE world_id=?1 AND (title LIKE ?2 OR CAST(session_num AS TEXT) LIKE ?2) ORDER BY session_num DESC LIMIT 8").ok()?;
        for r in st.query_map(rusqlite::params![wid, like], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?))).ok()?.filter_map(Result::ok) {
            out.push(json!({"kind": "session", "id": r.0, "label": format!("Session {}{}", r.1.unwrap_or(0), r.2.filter(|t| !t.is_empty()).map(|t| format!(" — {t}")).unwrap_or_default())}));
        }
        let mut st = d.prepare("SELECT id, kind, name FROM entities WHERE world_id=?1 AND name LIKE ?2 ORDER BY name LIMIT 15").ok()?;
        for r in st.query_map(rusqlite::params![wid, like], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))).ok()?.filter_map(Result::ok) {
            out.push(json!({"kind": "entity", "id": r.0, "label": format!("{} ({})", r.2.unwrap_or_default(), r.1.unwrap_or_default())}));
        }
        Some(out)
    }).await.ok()??;
    crate::edits::json_response(&json!({"results": rows}))
}

fn scalar_options(v: Option<&Value>) -> Map<String, Value> {
    v.and_then(Value::as_object).map(|o| o.iter().filter(|(k, x)| !k.is_empty() && k.len() <= 60 && (x.is_boolean() || x.is_string() || x.as_f64().is_some())).take(16).map(|(k, x)| (k.clone(), x.clone())).collect()).unwrap_or_default()
}

/// The body for Studio's audio/run, checked: only the workflows nd-world builds a form for, only allowed keys, sizes capped. Err = what to tell the GM.
pub fn run_body(obj: &Map<String, Value>) -> Result<Value, String> {
    let wf = obj.get("workflow").and_then(Value::as_str).unwrap_or("");
    if !matches!(wf, "speak" | "clone" | "music") { return Err("workflow must be speak, clone or music".into()); }
    let text = |k: &str, max: usize| -> Result<String, String> {
        let t = obj.get(k).and_then(Value::as_str).map(str::trim).unwrap_or("");
        if t.chars().count() > max { return Err(format!("{k} is too long (at most {max} characters)")); }
        Ok(t.to_string())
    };
    let mut body = json!({"workflow": wf});
    let main = text("text", 20000)?;
    if main.is_empty() { return Err(if wf == "music" { "Describe the music (style, mood, instruments)." } else { "There is nothing to say yet: write or pick some text." }.into()); }
    body["text"] = json!(main);
    for (k, max) in [("language", 64usize), ("instructions", 2000)] { let t = text(k, max)?; if !t.is_empty() { body[k] = json!(t); } }
    if let Some(m) = obj.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty()) { if m.len() > 200 || m.chars().any(|c| c.is_control()) { return Err("model is not a model id".into()); } body["model"] = json!(m); }
    if let Some(s) = obj.get("speed").and_then(Value::as_f64) { if !(0.25..=4.0).contains(&s) { return Err("speed must be 0.25..4".into()); } body["speed"] = json!(s); }
    if let Some(s) = obj.get("seed").and_then(Value::as_i64).filter(|s| *s >= 0) { body["seed"] = json!(s); }
    let opts = scalar_options(obj.get("options"));
    if !opts.is_empty() { body["options"] = Value::Object(opts); }
    let voice = obj.get("voice_id").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if wf == "clone" {
        if voice.is_empty() || voice.len() > 128 { return Err("Pick a saved voice to clone (Studio keeps voices under Audio → Voices).".into()); }
        body["inputs"] = json!({"reference": {"voice_id": voice}});
    }
    if wf == "music" {
        let mode = obj.get("mode").and_then(Value::as_str).unwrap_or("song");
        if !matches!(mode, "song" | "sfx") { return Err("mode must be song or sfx".into()); }
        body["mode"] = json!(mode);
        if mode == "song" {
            let l = text("lyrics", 4000)?; if !l.is_empty() { body["lyrics"] = json!(l); }
            if obj.get("instrumental").and_then(Value::as_bool) == Some(true) { body["instrumental"] = json!(true); }
        }
        if let Some(d) = obj.get("duration_s").and_then(Value::as_f64) { if !(1.0..=300.0).contains(&d) { return Err("duration_s must be 1..300 seconds".into()); } body["duration_s"] = json!(d); }
        if let Some(v) = obj.get("variations").and_then(Value::as_i64) { if !(1..=4).contains(&v) { return Err("variations must be 1..4".into()); } if v > 1 { body["variations"] = json!(v); } }
    }
    Ok(body)
}

async fn fetch(b: &Backend, path: &str) -> Result<(Vec<u8>, String), String> {
    use http_body_util::BodyExt;
    let req = crate::ai::backend_request(b, "GET", path, None).ok_or("bad address")?;
    let resp = crate::ai::client().request(req).await.map_err(|e| format!("Studio unreachable: {e}"))?;
    let (st, ct) = (resp.status().as_u16(), resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string());
    let bytes = resp.into_body().collect().await.map_err(|e| format!("Studio unreachable: {e}"))?.to_bytes();
    if st >= 400 { return Err(format!("Studio did not give the clip: HTTP {st}")); }
    Ok((bytes.to_vec(), ct))
}

/// POST audio/run: returns the operation at once; the finished clips are in the world's audio library
pub fn start(cfg: &Arc<Config>, b: &Backend, wid: i64, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let body = match run_body(obj) { Ok(v) => v, Err(e) => return bad(&e) };
    if wid <= 0 { return bad("No active world."); }
    let name = obj.get("name").and_then(Value::as_str).map(|n| n.trim().chars().take(80).collect::<String>()).unwrap_or_default();
    let id = { let r: [u8; 6] = rand::random(); format!("nda-{}", r.iter().map(|x| format!("{x:02x}")).collect::<String>()) };
    let state = json!({"id": id, "kind": "audio", "state": "running", "workflow": body["workflow"], "message": "Studio is making the audio (music can take a few minutes)…", "started_at": crate::studio_export::now()});
    persist(cfg, &state);
    mark(&id, true);
    let (b2, c2, id2) = (b.clone(), cfg.clone(), id.clone());
    tokio::spawn(async move {
        let r = async {
            let resp = send_for(&b2, "POST", "/api/inference/audio/run", Some(&body), 1800).await.map_err(|f| format!("Studio could not make it: {}", f.msg))?;
            let mut files: Vec<(Vec<u8>, String)> = vec![];
            for clip in resp.get("clips").and_then(Value::as_array).cloned().unwrap_or_default().iter().take(4) {
                if let Some(cid) = clip.get("id").and_then(Value::as_str).filter(|c| c.len() < 80 && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')) {
                    files.push(fetch(&b2, &format!("/api/inference/audio/gallery/{cid}/file")).await?);
                }
            }
            if files.is_empty() {
                if let Some(data) = resp.pointer("/audio/data").and_then(Value::as_str) {
                    use base64::Engine;
                    let raw = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "Studio sent audio nd-world could not read".to_string())?;
                    files.push((raw, format!("audio/{}", resp.pointer("/audio/format").and_then(Value::as_str).unwrap_or("wav"))));
                }
            }
            if files.is_empty() { return Err("Studio finished but returned no audio.".to_string()); }
            let wf = body["workflow"].as_str().unwrap_or("audio").to_string();
            let desc: String = body["text"].as_str().unwrap_or("").chars().take(160).collect();
            let mut saved = vec![];
            for (i, (bytes, ct)) in files.iter().enumerate() {
                let url = crate::tts::save(&c2, bytes, &format!("studio-{wf}"), crate::tts::audio_extension(ct)).ok_or("could not save the audio")?;
                let n = if name.is_empty() { format!("{} {}", match wf.as_str() { "music" => "Music", "clone" => "Voice", _ => "Speech" }, crate::tts::hh_mm()) } else { name.clone() };
                let n = if files.len() > 1 { format!("{n} ({})", i + 1) } else { n };
                let (c3, n2, u2, d2) = (c2.clone(), n.clone(), url.clone(), format!("Studio {wf}: {desc}"));
                let rid = tokio::task::spawn_blocking(move || {
                    let d = db(&c3)?;
                    crate::orm::insert(&d, "audio_clips", &[("world_id", rusqlite::types::Value::Integer(wid)), ("name", rusqlite::types::Value::Text(n2)), ("description", rusqlite::types::Value::Text(d2)),
                        ("file_url", rusqlite::types::Value::Text(u2)), ("visible_to_players", rusqlite::types::Value::Integer(0))])
                }).await.ok().flatten();
                saved.push(json!({"id": rid, "name": n, "file_url": url}));
            }
            Ok::<Value, String>(json!(saved))
        }.await;
        match r {
            Ok(clips) => set(&c2, &id2, json!({"state": "done", "message": "Saved to this world's audio library (GM-only until you share it).", "clips": clips})),
            Err(e) => set(&c2, &id2, json!({"state": "failed", "message": e})),
        }
        mark(&id2, false);
    });
    crate::edits::json_response(&state)
}
