//! the blocking recap / facts routes (app/routers/sessions.py, app/routers/facts.py): answered here, inline or as a background task
use super::*;

// ── the blocking recap / facts routes (app/routers/sessions.py, app/routers/facts.py): answered here, inline or as a background task ──

/// What one of these routes will do once planned (permissions and body read): its answer comes from `answer_sync`
pub(super) enum SyncAi {
    Expand { b: Backend, model: String, notes: String, think: bool, instr: String },
    Condense { b: Backend, model: String, recap: String, think: bool, extra: String, min_t: Option<i64>, max_t: Option<i64>, strictness: String },
    /// `echo`: with recap_failed (summarize-transcript), else the live route's {transcript, recap}
    Transcript { b: Backend, model: String, transcript: String, think: bool, instr: String, echo: bool },
    FromFacts { b: Backend, model: String, facts: Vec<String>, think: bool, instr: String },
    Facts { b: Backend, model: String, text: String, think: bool, lore: String, extra: String },
    FolkTale(Assist),
    /// `POST /api/ai/rewrite`: a short passage rewritten as a preview
    Rewrite { b: Backend, how: String, text: String },
    Compact { b: Backend, model: String, history: String, think: bool },
    /// `generate(prompt)`: the default system prompt, one user message
    Generate { b: Backend, prompt: String },
    /// `parse_entity_from_text` (one draft) or `parse_entities_batch_from_text` (many)
    EntityText { b: Backend, text: String, hint: String, batch: bool },
    /// `parse_character_from_images` (character) / `parse_entity_from_images`
    Images { b: Backend, images: Vec<Vec<u8>>, hint: String, character: bool },
    /// `/api/npc-talk/<id>/speak`: one of the caller's NPC replies spoken (the voice hint derived first when there is none)
    NpcSpeak(Box<NpcSpeak>),
    /// `/api/sessions/<id>/recap-song`: the lyrics performed, saved as a clip and attached to the recap
    RecapSong { cfg: std::sync::Arc<Config>, b: Backend, wid: i64, gs_id: i64, title: String, lyrics: String, spoken: String, model: String, voice: String,
        instructions: String, language: String, name: String, visible: bool },
    /// `/audio/<id>/transcribe`, `/video/<id>/transcribe`: the clip's transcript replaced
    ClipTranscript { cfg: std::sync::Arc<Config>, b: Backend, table: &'static str, id: i64, path: std::path::PathBuf, model: String },
    /// `/api/bulk-edit/parse`: an instruction turned into a find/replace pair
    BulkParse { b: Backend, instruction: String },
    /// `/api/ai/tts`: speech saved as a GM-only clip of the world
    Tts { cfg: std::sync::Arc<Config>, b: Backend, wid: i64, text: String, model: String, voice: String, instructions: String, language: String, name: String, description: String, body_model: String },
    Chat { b: Backend, model: String, system: String, messages: Vec<Value>, options: Map<String, Value> },
    Refuse(StatusCode, String),
    /// a route of crate::ai_more: its answer, ready to run
    Fut(std::pin::Pin<Box<dyn std::future::Future<Output = Response<Body>> + Send>>),
}

pub(super) fn sync_ai_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<(SyncAi, i64)> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let path = uri.path();
    if let Some(plan) = crate::ai_more::plan(cfg, &db, &p, path, headers, body) {
        return plan.map(|f| (SyncAi::Fut(f), p.user_id));
    }
    if matches!(path, "/api/ai/character-from-images" | "/api/ai/entity-from-images") {
        return images_plan(&db, &p, headers, body, path.ends_with("/character-from-images")).map(|plan| (plan, p.user_id));
    }
    let b = if body.is_empty() { Map::new() } else { match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None } };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let think_default_true = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    let world_instr = |w: &Map<String, Value>| crate::edits::py_strip_pub(w.get("recap_instructions").and_then(|v| v.as_str()).unwrap_or(""));
    let combine = |a: &str, z: &str| [crate::edits::py_strip_pub(a), crate::edits::py_strip_pub(z)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n\n");
    let section_ok = |w: &Map<String, Value>, s: &str| crate::pages::edit_level(&p, w, s) == Some(true);
    let recap_model = || surface_default(cfg, "recap");
    let refuse = |code: StatusCode, m: &str| Some((SyncAi::Refuse(code, m.to_string()), p.user_id));
    let plan = match path {
        "/api/sessions/ai/expand-notes" | "/api/sessions/ai/condense-recap" | "/api/sessions/ai/summarize-transcript" => {
            let w = p.world.as_ref()?;
            if !section_ok(w, "sessions") {
                return None;
            }
            let bk = backend(&db)?;
            match path {
                "/api/sessions/ai/expand-notes" => {
                    let notes = text("notes")?;
                    if notes.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No notes provided"); }
                    SyncAi::Expand { b: bk, model: recap_model()?, notes, think: think_default_true, instr: world_instr(w) }
                }
                "/api/sessions/ai/condense-recap" => {
                    let recap = text("recap")?;
                    if recap.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No recap provided"); }
                    let (min_t, max_t) = (body_int(b.get("min_tokens")).ok()?, body_int(b.get("max_tokens")).ok()?);
                    if min_t.is_some_and(|v| v < 1) || max_t.is_some_and(|v| v < 1) || matches!((min_t, max_t), (Some(a), Some(z)) if a > z) {
                        return None;
                    }
                    let strictness = match b.get("strictness") {
                        None | Some(Value::Null) => "guideline".to_string(),
                        Some(Value::String(s)) if s.is_empty() => "guideline".to_string(),
                        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
                        Some(_) => return None,
                    };
                    if !["guideline", "firm", "strict"].contains(&strictness.as_str()) { return None; }
                    let extra = text("extra_instructions")?;
                    let all = format!("{recap}{extra}");
                    let cpt = chars_per_token(&all);
                    if (all.chars().count() as i64 + cpt - 1) / cpt > max_auto_ctx() - 512 { return None; }
                    let model = { let m = text("model")?; if m.is_empty() { recap_model()? } else { m } };
                    SyncAi::Condense { b: bk, model, recap, think: think_default_true, extra, min_t, max_t, strictness }
                }
                _ => {
                    let transcript = text("transcript")?;
                    if transcript.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No transcript provided"); }
                    let instr = combine(&world_instr(w), &text("extra_instructions")?);
                    SyncAi::Transcript { b: bk, model: recap_model()?, transcript, think: think_default_true, instr, echo: true }
                }
            }
        }
        _ if path.starts_with("/api/sessions/") && !path.ends_with("/recap-song") => {
            let sid: i64 = path.strip_prefix("/api/sessions/")?.split('/').next()?.parse().ok()?;
            let (wid, live): (i64, Option<String>) = db.query_row("SELECT world_id, live_transcript FROM game_sessions WHERE id = ?1", [sid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
            let w = p.world.as_ref()?;
            if w.get("id")?.as_i64()? != wid {
                return None; // the section check reads the session's own world: Python's
            }
            if path.ends_with("/ai/summarize-live-transcript") {
                let live = live.unwrap_or_default();
                if crate::edits::py_strip_pub(&live).is_empty() { return None; }
                if !section_ok(w, "sessions") { return None; }
                let bk = backend(&db)?;
                SyncAi::Transcript { b: bk, model: recap_model()?, transcript: live, think: think_default_true, instr: world_instr(w), echo: false }
            } else {
                let mut st = db.prepare_cached("SELECT content FROM facts WHERE game_session_id = ?1 ORDER BY created_at").ok()?;
                let facts: Vec<String> = st.query_map([sid], |r| r.get::<_, Option<String>>(0)).ok()?.filter_map(Result::ok).map(|f| f.unwrap_or_default()).collect();
                if facts.is_empty() || !section_ok(w, "sessions") { return None; }
                let bk = backend(&db)?;
                SyncAi::FromFacts { b: bk, model: recap_model()?, facts, think: think_default_true, instr: world_instr(w) }
            }
        }
        "/api/ai/generate/entity" | "/api/ai/generate/npc" | "/api/ai/generate/location" | "/api/ai/generate/quest" => {
            if !p.is_gm {
                return None; // the routes check nothing themselves: a GM's here, the rest Python's
            }
            let req = |k: &str| match b.get(k) { Some(Value::String(s)) => Some(s.clone()), _ => None };
            let opt = |k: &str| text_raw(&b, k);
            let prompt = match path.rsplit('/').next()? {
                "entity" => format!("Write an expanded description for this {} named '{}'. Existing notes: {}", req("type")?, req("name")?, opt("description")?),
                "npc" => format!("Create a backstory and personality for an NPC named '{}' who is a {}. Notes: {}", req("name")?, req("role")?, opt("notes")?),
                "location" => format!("Describe the location '{}' in the region '{}'. Notes: {}", req("name")?, req("region")?, opt("notes")?),
                _ => format!("Create a quest hook for '{}'. World context: {}", req("title")?, opt("context")?),
            };
            let kind = match path.rsplit('/').next()? { "entity" => req("type")?, other => other.to_string() };
            let prompt = format!("{prompt}{}", entity_layout(&kind, &prompt));
            SyncAi::Generate { b: backend(&db)?, prompt }
        }
        "/api/ai/rewrite" => {
            if !p.is_gm {
                return None;
            }
            let Some(Value::String(t)) = b.get("text") else { return None };
            let text = crate::edits::py_strip_pub(t);
            if text.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No text provided");
            }
            if text.chars().count() > 4000 {
                return refuse(StatusCode::BAD_REQUEST, "Select a smaller part (4000 characters at most).");
            }
            let style = text_raw(&b, "style")?;
            let instruction = text_raw(&b, "instruction")?;
            let how = match style.as_str() {
                "shorter" => "Make it shorter and tighter. Keep every fact.".to_string(),
                "longer" => "Expand it with a little more vivid detail. Do not contradict or add major new facts.".to_string(),
                "creepier" => "Make the tone eerie and unsettling. Keep every fact.".to_string(),
                "simpler" => "Say it in simpler, plainer words. Keep every fact.".to_string(),
                "grammar" => "Fix spelling, grammar and punctuation only. Change nothing else.".to_string(),
                _ => crate::edits::py_strip_pub(&instruction).chars().take(300).collect(),
            };
            if how.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "Say how to rewrite it.");
            }
            SyncAi::Rewrite { b: backend(&db)?, how, text }
        }
        "/api/ai/entity-from-text" | "/api/ai/entities-from-text-batch" => {
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) || p.world.is_none() {
                return None;
            }
            let Some(Value::String(t)) = b.get("text") else { return None };
            let text = crate::edits::py_strip_pub(t);
            if text.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No text provided");
            }
            let batch = path.ends_with("-batch");
            let hint = if batch { String::new() } else {
                let k = crate::edits::py_strip_pub(&text_raw(&b, "kind")?);
                if entity_kinds().contains(&k) { k } else { String::new() }
            };
            SyncAi::EntityText { b: backend(&db)?, text, hint, batch }
        }
        _ if path.starts_with("/api/sessions/") && path.ends_with("/recap-song") => {
            let gs_id: i64 = path.strip_prefix("/api/sessions/")?.strip_suffix("/recap-song")?.parse().ok()?;
            if !p.is_gm {
                return None;
            }
            let wid = p.world.as_ref()?.get("id")?.as_i64()?;
            let gs = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [gs_id], |r| crate::layout::row_map(r)).ok()?;
            if gs.get("world_id").and_then(|v| v.as_i64()) != Some(wid) {
                return None;
            }
            let title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let lyrics = reply_str(b.get("lyrics"));
            if lyrics.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No lyrics to perform");
            }
            if lyrics.chars().count() > 20000 {
                return refuse(StatusCode::BAD_REQUEST, "Lyrics are too long (over 20000 characters)");
            }
            if (crate::edits::sm_clip_ids(&gs)?.len() + crate::edits::sm_items(&gs)?.len()) as i64 >= crate::edits::sm_limit_db(&db)? {
                return None; // require_room's 400: Python's
            }
            let spoken = lyrics_for_speech(&lyrics);
            if spoken.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No lyrics to perform");
            }
            let (model, d_voice, d_instr, language) = crate::tts::prefs(cfg);
            let voice = { let v = reply_str(b.get("voice")); if v.is_empty() { d_voice } else { v } };
            let style = match b.get("style") { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(Value::String(t)) => t.clone(), Some(other) => py_repr(other), None => String::new() };
            let feel = SONG_STYLES.iter().find(|(k, _)| *k == crate::edits::py_strip_pub(&style).to_lowercase()).map_or(SONG_STYLES[0].1, |s| s.1);
            let instructions = crate::edits::py_strip_pub(&format!("Sing these lyrics as {feel}: melodic, rhythmic and expressive, as a bard would perform it, not read flatly. {}", crate::edits::py_strip_pub(&d_instr)));
            let visible = matches!(b.get("visible_to_players"), Some(Value::Bool(true)));
            SyncAi::RecapSong { cfg: std::sync::Arc::new(cfg.clone()), b: backend(&db)?, wid, gs_id, title, lyrics, spoken, model, voice, instructions, language,
                name: reply_str(b.get("name")), visible }
        }
        _ if (path.starts_with("/audio/") || path.starts_with("/video/")) && path.ends_with("/transcribe") => {
            let video = path.starts_with("/video/");
            let id: i64 = path.strip_prefix(if video { "/video/" } else { "/audio/" })?.strip_suffix("/transcribe")?.parse().ok()?;
            let w = p.world.as_ref()?;
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) || !section_ok(w, if video { "video" } else { "audio" }) {
                return None;
            }
            let table = if video { "video_clips" } else { "audio_clips" };
            let clip = db.query_row(&format!("SELECT world_id, file_url FROM {table} WHERE id = ?1"), [id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok()?;
            if clip.0 != w.get("id")?.as_i64()? {
                return None;
            }
            let uploads = cfg.db_path.parent()?.join("uploads");
            let found = clip.1.as_deref().and_then(|u| u.strip_prefix("/uploads/")).and_then(|rel| {
                let (root, path) = (uploads.canonicalize().ok()?, uploads.join(rel).canonicalize().ok()?);
                (path.starts_with(&root) && path.is_file()).then_some(path)
            });
            let Some(file) = found else { return refuse(StatusCode::NOT_FOUND, "Clip file not found") };
            SyncAi::ClipTranscript { cfg: std::sync::Arc::new(cfg.clone()), b: backend(&db)?, table, id, path: file, model: crate::stt::stt_model(cfg) }
        }
        _ if path.starts_with("/api/npc-talk/") && path.ends_with("/speak") => {
            let eid: i64 = path.strip_prefix("/api/npc-talk/")?.strip_suffix("/speak")?.parse().ok()?;
            return npc_speak_plan(cfg, &db, &p, eid, &b).map(|plan| (plan, p.user_id));
        }
        "/api/bulk-edit/parse" => {
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
                return None;
            }
            let Some(w) = p.world.as_ref() else { return refuse(StatusCode::BAD_REQUEST, "No active world") };
            if !section_ok(w, "bulk_edit") {
                return None;
            }
            let Some(Value::String(i)) = b.get("instruction") else { return None };
            let instruction = crate::edits::py_strip_pub(i);
            if instruction.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No instruction provided");
            }
            SyncAi::BulkParse { b: backend(&db)?, instruction }
        }
        "/api/ai/tts" => {
            if !p.is_gm {
                return None;
            }
            let Some(Value::String(text)) = b.get("text") else { return None };
            let f = |k: &str| text_raw(&b, k);
            let (name, description, voice, model, instructions, language) = (f("name")?, f("description")?, f("voice")?, f("model")?, f("instructions")?, f("language")?);
            let text = crate::edits::py_strip_pub(text);
            if text.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No text to speak");
            }
            if text.chars().count() > 20000 {
                return refuse(StatusCode::BAD_REQUEST, "Text too long for one TTS call (over 20k chars) — split it up");
            }
            let Some(wid) = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()) else {
                return refuse(StatusCode::BAD_REQUEST, "No active world");
            };
            let (d_model, d_voice, d_instr, d_lang) = crate::tts::prefs(cfg);
            let or = |v: &str, d: String| { let v = crate::edits::py_strip_pub(v); if v.is_empty() { d } else { v } };
            SyncAi::Tts { cfg: std::sync::Arc::new(cfg.clone()), b: backend(&db)?, wid, text, model: or(&model, d_model.clone()), voice: or(&voice, d_voice),
                instructions: or(&instructions, d_instr), language: or(&language, d_lang), name, description,
                body_model: if model.is_empty() { d_model } else { model } }
        }
        "/api/ai/generate/entity-smart" => {
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
                return None;
            }
            let req = |k: &str| match b.get(k) { Some(Value::String(s)) => Some(s.clone()), _ => None };
            let (name, kind, subtype, summary) = (req("name")?, req("kind")?, text_raw(&b, "subtype")?, text_raw(&b, "summary")?);
            let related = match p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()) {
                Some(wid) => {
                    let found = crate::retrieval::find_relevant_entities(&db, wid, &format!("{name} {summary}"), 12, (p.user_id, p.is_gm))?;
                    crate::retrieval::format_context(&db, &found, !p.is_gm, "")?
                }
                None => String::new(),
            };
            let mut prompt = format!("Write an expanded lore entry for this {kind}");
            if !subtype.is_empty() { prompt.push_str(&format!(" ({subtype})")); }
            prompt.push_str(&format!(" named '{name}'."));
            if !summary.is_empty() { prompt.push_str(&format!(" Summary: {summary}.")); }
            if !related.is_empty() { prompt.push_str(&format!("\n\nRelated world lore for context:\n{related}")); }
            let prompt = format!("{prompt}{}", entity_layout(&kind, &format!("{name} {summary}")));
            SyncAi::Generate { b: backend(&db)?, prompt }
        }
        "/api/ai/chat" | "/api/ai/chat/compact" => {
            let compact = path.ends_with("/compact");
            if !p.is_gm {
                // /chat: a GM's (the route itself checks nothing); /compact: the AI-chat access rule
                let w = p.world.as_ref()?;
                let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
                if !compact || !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
                    return None;
                }
            }
            let model = text_raw(&b, "model")?;
            let system = text_raw(&b, "system")?;
            text_raw(&b, "surface")?;
            let think = match b.get("think") { None => false, Some(Value::Bool(t)) => *t, Some(_) => return None };
            let options = match b.get("options") { None => Map::new(), Some(o @ Value::Object(_)) => clamp_options(o)?, Some(_) => return None };
            let uploads = cfg.db_path.parent().map(|d| d.join("uploads"));
            if !p.is_gm && !player_may_attach(&db, b.get("messages"), cfg.db_path.parent(), p.user_id) {
                return refuse(StatusCode::FORBIDDEN, PLAYER_ATTACHMENT_REFUSAL);
            }
            let messages = build_messages(b.get("messages")?, uploads.as_deref())?;
            let bk = backend(&db)?;
            let model = if model.is_empty() { bk.model.clone() } else { model };
            if !compact {
                SyncAi::Chat { b: bk, model, system, messages, options }
            } else {
                if messages.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No messages to compact"); }
                let text_of = |m: &Value| -> String { match &m["content"] { Value::String(t) => t.clone(), Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(), _ => String::new() } };
                let all: String = messages.iter().map(|m| text_of(m)).collect();
                let cpt = chars_per_token(&all);
                let tokens = (all.chars().count() as i64 + cpt - 1) / cpt;
                let ceiling = max_auto_ctx() - 512;
                if tokens > ceiling {
                    return refuse(StatusCode::BAD_REQUEST, &format!("Too much conversation to compact in one call (≈{tokens} tokens > the {ceiling}-token ceiling) — try compacting more often, or clear the chat instead"));
                }
                // _chat_history_to_text
                let history = messages.iter().filter_map(|m| {
                    let c = crate::edits::py_strip_pub(&text_of(m));
                    (!c.is_empty()).then(|| format!("{}: {c}", if m["role"] == "user" { "GM" } else { "Assistant" }))
                }).collect::<Vec<_>>().join("\n\n");
                SyncAi::Compact { b: bk, model, history, think }
            }
        }
        "/api/facts/parse" => {
            let raw = text("text")?;
            if raw.is_empty() || raw.chars().count() > 200_000 { return None; }
            if let Some(w) = p.world.as_ref() {
                if !section_ok(w, "facts") { return None; }
            }
            let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
            let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
            if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) { return None; }
            let lore = if use_rag {
                let wid = p.world.as_ref()?.get("id")?.as_i64()?;
                crate::retrieval::build_rag_context(&db, wid, &raw, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[])?
            } else { String::new() };
            let model = { let m = text("model")?; if m.is_empty() { recap_model()? } else { m } };
            let bk = backend(&db)?;
            SyncAi::Facts { b: bk, model, text: raw, think: crate::edits::py_truthy_pub(b.get("think")), lore, extra: text("extra_instructions")? }
        }
        "/api/facts/folk-tale" => {
            let w = p.world.as_ref()?;
            if !section_ok(w, "facts") { return None; }
            let wid = w.get("id")?.as_i64()?;
            let gs = match b.get("game_session_id") {
                v if !crate::edits::py_truthy_pub(v) => None,
                Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
                Some(Value::String(s)) if s.bytes().all(|c| c.is_ascii_digit()) => s.parse().ok(),
                _ => return None,
            };
            let sql = format!("SELECT content FROM facts WHERE world_id = ?1{} ORDER BY created_at", if gs.is_some() { " AND game_session_id = ?2" } else { "" });
            let mut st = db.prepare_cached(&sql).ok()?;
            let rows: Vec<Option<String>> = match gs {
                Some(g) => st.query_map(rusqlite::params![wid, g], |r| r.get(0)).ok()?.filter_map(Result::ok).collect(),
                None => st.query_map([wid], |r| r.get(0)).ok()?.filter_map(Result::ok).collect(),
            };
            if rows.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, &format!("No facts logged yet{}.", if gs.is_some() { " for that session" } else { "" }));
            }
            let content = rows.into_iter().map(|f| format!("- {}", f.unwrap_or_else(|| "None".into()))).collect::<Vec<_>>().join("\n");
            let instruction = text("instruction")?;
            let model = { let m = text("model")?; if m.is_empty() { surface_default(cfg, "assist")? } else { m } };
            let think = crate::edits::py_truthy_pub(b.get("think"));
            let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
            let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
            if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) { return None; }
            let lore = if use_rag {
                crate::retrieval::build_rag_context(&db, wid, &content, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[])?
            } else { String::new() };
            let bk = backend(&db)?;
            let model = if model.is_empty() { bk.model.clone() } else { model };
            match assist_prompt("folk_tale", &content, "", &instruction, "") {
                Ok((system, user)) => {
                    let extra = assist_options(&bk, think);
                    SyncAi::FolkTale(Assist { backend: bk, op: "folk_tale".into(), model, system: with_world_context(&system, &lore), user, think, extra })
                }
                Err(Some(m)) => SyncAi::Refuse(StatusCode::BAD_REQUEST, m),
                Err(None) => return None,
            }
        }
        _ => return None,
    };
    Some((plan, p.user_id))
}

pub(super) async fn answer_sync(plan: SyncAi) -> Response<Body> {
    let failed = |t: &str| t.starts_with("[AI ") || t.starts_with("[empty response");
    let ok = |v: Value| crate::edits::json_response(&v).unwrap_or_else(|| Response::new(Body::empty()));
    let err = |code: StatusCode, m: String| Response::builder().status(code).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": m})))).unwrap();
    let model_or = |b: &Backend, m: &str| if m.is_empty() { b.model.clone() } else { m.to_string() };
    match plan {
        SyncAi::Refuse(code, m) => err(code, m),
        SyncAi::Expand { b, model, notes, think, instr } => {
            let mut system = recap_text("_EXPAND_NOTES_SYSTEM");
            if !instr.is_empty() { system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {instr}"); }
            let opts = assist_options(&b, think);
            let recap = generate_chat(&b, &model_or(&b, &model), &system, &[json!({"role": "user", "content": notes})], think, &opts).await;
            ok(json!({"recap": recap}))
        }
        SyncAi::Condense { b, model, recap, think, extra, min_t, max_t, strictness } => {
            let out = condense(&b, &recap, &model_or(&b, &model), think, &extra, min_t, max_t, "", false, &strictness).await;
            ok(json!({"recap": out}))
        }
        SyncAi::Transcript { b, model, transcript, think, instr, echo } => {
            let recap = summarize_transcript(&b, &transcript, &model_or(&b, &model), &instr, think, "", false, &RecapLength::none(), None, &|_, _| {}, &|_| {}).await;
            let f = failed(&recap);
            // summarize-transcript adds recap_failed; the live-transcript route answers the two fields alone
            if echo { ok(json!({"transcript": transcript, "recap": recap, "recap_failed": f})) } else { ok(json!({"transcript": transcript, "recap": recap})) }
        }
        SyncAi::FromFacts { b, model, facts, think, instr } => {
            let recap = summarize_facts(&b, &facts, &model_or(&b, &model), &instr, think, None, None, "guideline", "").await;
            let f = failed(&recap);
            ok(json!({"recap": recap, "recap_failed": f}))
        }
        SyncAi::Facts { b, model, text, think, lore, extra } => match parse_facts(&b, &text, &model_or(&b, &model), think, &lore, &extra, |_, _| {}).await {
            Ok(facts) => ok(json!({"facts": facts})),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        },
        SyncAi::Compact { b, model, history, think } => {
            let summary = if history.is_empty() { String::new() } else {
                generate_chat(&b, &model, &recap_text("_COMPACT_CHAT_SYSTEM"), &[json!({"role": "user", "content": history})], think, &assist_options(&b, think)).await
            };
            if failed(&summary) { err(StatusCode::BAD_GATEWAY, format!("Compaction failed: {summary}")) } else { ok(json!({"summary": summary})) }
        }
        SyncAi::EntityText { b, text, hint, batch } => match entity_from_text(&b, &text, &hint, batch).await {
            Ok(v) => ok(v),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        },
        SyncAi::NpcSpeak(n) => npc_speak(*n).await,
        SyncAi::Fut(f) => f.await,
        SyncAi::BulkParse { b, instruction } => {
            let schema = json!({"type": "object", "properties": {"understood": {"type": "boolean"}, "find": {"type": "string"}, "replace": {"type": "string"},
                "note": {"type": "string"}}, "required": ["understood"]});
            let model = b.model.clone();
            let msgs = [json!({"role": "system", "content": recap_text("_FIND_REPLACE_SYSTEM")}), json!({"role": "user", "content": instruction})];
            match chat_with_schema(&b, &model, &msgs, false, &schema).await {
                Err(e) => err(StatusCode::BAD_GATEWAY, e),
                Ok(reply) => match serde_json::from_str::<Value>(&reply) {
                    Ok(Value::Object(o)) => {
                        let find = reply_str(o.get("find"));
                        let understood = crate::edits::py_truthy_pub(o.get("understood")) && !find.is_empty();
                        ok(json!({"understood": understood, "find": find, "replace": reply_str(o.get("replace")), "note": reply_str(o.get("note"))}))
                    }
                    _ => err(StatusCode::BAD_GATEWAY, "The model returned malformed JSON — try again or switch models.".into()),
                },
            }
        }
        SyncAi::ClipTranscript { cfg, b, table, id, path, model } => {
            let text = match crate::stt::one_file(&b, &path, &model).await {
                Ok(t) => crate::stt::collapse_repeats(&t),
                Err(e) => return err(StatusCode::BAD_REQUEST, e.message),
            };
            if text.is_empty() {
                return err(StatusCode::BAD_REQUEST, "Speech-to-text finished this clip but found no speech in it.".into());
            }
            let saved = tokio::task::spawn_blocking(move || {
                let db = crate::writes::open(&cfg)?;
                crate::orm::update(&db, table, id, &[("transcript", rusqlite::types::Value::Text(text))])
            }).await.ok().flatten();
            match saved {
                Some(_) => ok(json!({"ok": true})),
                None => Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .header("x-nd-served-by", "gateway").body(Body::from("Internal Server Error")).unwrap(),
            }
        }
        SyncAi::RecapSong { cfg, b, wid, gs_id, title, lyrics, spoken, model, voice, instructions, language, name, visible } => {
            let (audio, ctype) = match crate::tts::speech(&b, &spoken, &model, &voice, &instructions, &language).await {
                Ok(a) => a,
                Err((code, m)) => return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), format!("Unsloth Studio TTS: {m}")),
            };
            let crash = || Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .header("x-nd-served-by", "gateway").body(Body::from("Internal Server Error")).unwrap();
            let Some(url) = crate::tts::save(&cfg, &audio, "song", crate::tts::audio_extension(&ctype)) else { return crash() };
            let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
            let name = { let n = cut(&name, 256); if n.is_empty() { cut(&format!("Song: {title}"), 256) } else { n } };
            let (y, mo, d, ..) = nd_render::pyvalue::local_civil(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64);
            let description = cut(&format!("Performed lyrics for {title} ({}, {y:04}-{mo:02}-{d:02})", if model.is_empty() { "TTS" } else { &model }), 512);
            let answer = tokio::task::spawn_blocking(move || -> Option<Value> {
                use rusqlite::types::Value as Sql;
                let db = crate::writes::open(&cfg)?;
                let cid = crate::orm::insert(&db, "audio_clips", &[("world_id", Sql::Integer(wid)), ("name", Sql::Text(name)), ("description", Sql::Text(description)),
                    ("file_url", Sql::Text(url)), ("visible_to_players", Sql::Integer(visible as i64)), ("transcript", Sql::Text(lyrics))])?;
                // _attach (room was checked before the speech)
                let gs = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [gs_id], |r| crate::layout::row_map(r)).ok()?;
                let mut ids = crate::edits::sm_clip_ids(&gs)?;
                if !ids.contains(&cid) {
                    ids.push(cid);
                    let ids: Vec<Value> = ids.iter().take(50).map(|i| json!(i)).collect();
                    crate::orm::update(&db, "game_sessions", gs_id, &[("recap_audio_json", Sql::Text(nd_render::py_dumps(&Value::Array(ids))))])?;
                }
                let clip = db.query_row("SELECT * FROM audio_clips WHERE id = ?1", [cid], |r| crate::layout::row_map(r)).ok()?;
                let Value::Object(mut out) = crate::edits::sm_panel_db(&db, gs_id)? else { return None };
                out.insert("clip".into(), crate::edits::sm_audio_dict(&clip));
                Some(Value::Object(out))
            }).await.ok().flatten();
            match answer { Some(v) => ok(v), None => crash() }
        }
        SyncAi::Tts { cfg, b, wid, text, model, voice, instructions, language, name, description, body_model } => {
            let (audio, ctype) = match crate::tts::speech(&b, &text, &model, &voice, &instructions, &language).await {
                Ok(a) => a,
                Err((code, m)) => return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), format!("Unsloth Studio TTS: {m}")),
            };
            let Some(url) = crate::tts::save(&cfg, &audio, "tts", crate::tts::audio_extension(&ctype)) else {
                return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error".into());
            };
            let cut = |s: &str, n: usize| crate::edits::py_strip_pub(s).chars().take(n).collect::<String>();
            let name = { let n = cut(&name, 80); if n.is_empty() { format!("TTS {}", crate::tts::hh_mm()) } else { n } };
            let description = { let d = cut(&description, 200); if d.is_empty() { format!("Generated speech ({body_model})") } else { d } };
            let (n2, u2) = (name.clone(), url.clone());
            let id = tokio::task::spawn_blocking(move || {
                let db = crate::writes::open(&cfg)?;
                crate::orm::insert(&db, "audio_clips", &[("world_id", rusqlite::types::Value::Integer(wid)), ("name", rusqlite::types::Value::Text(n2)),
                    ("description", rusqlite::types::Value::Text(description)), ("file_url", rusqlite::types::Value::Text(u2)), ("visible_to_players", rusqlite::types::Value::Integer(0))])
            }).await.ok().flatten();
            match id {
                Some(id) => ok(json!({"id": id, "name": name, "file_url": url, "bytes": audio.len()})),
                None => err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error".into()),
            }
        }
        SyncAi::Images { b, images, hint, character } => match draft_from_images(&b, &images, &hint, character).await {
            Ok(v) => ok(v),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        },
        SyncAi::Generate { b, prompt } => {
            let result = generate_chat(&b, &b.model, &recap_text("_SYSTEM"), &[json!({"role": "user", "content": prompt})], false, &Map::new()).await;
            ok(json!({"result": crate::world_workbench::paste::strip_self_report(&result)}))
        }
        SyncAi::Rewrite { b, how, text } => {
            let system = "You rewrite short passages of tabletop role-playing game notes. Follow the instruction exactly. Keep the same language, the same point of view and any markdown. Never add [gmonly], [spoiler] or other bracket tags. Reply with ONLY the rewritten passage - no preface, no quotes, no explanation.";
            let mut opts = Map::new();
            opts.insert("temperature".into(), json!(0.7));
            let out = generate_chat(&b, &b.model, system, &[json!({"role": "user", "content": format!("Instruction: {how}\n\nPassage:\n{text}")})], false, &opts).await;
            let out = crate::edits::py_strip_pub(&out);
            if out.is_empty() || out.starts_with("[AI ") || out.starts_with("[empty response") || out.chars().count() > 8000 {
                return err(StatusCode::BAD_GATEWAY, "The AI gave no usable answer.".into());
            }
            ok(json!({"text": out}))
        }
        SyncAi::Chat { b, model, system, messages, options } => {
            let result = generate_chat(&b, &model, &system, &messages, false, &options).await;
            ok(json!({"result": result}))
        }
        SyncAi::FolkTale(a) => {
            let text = clean_degenerate(&generate_chat(&a.backend, &a.model, &a.system, &[json!({"role": "user", "content": a.user})], a.think, &a.extra).await);
            if failed(&text) { err(StatusCode::BAD_GATEWAY, text) } else { ok(json!({"op": a.op, "mode": "text", "text": text, "model": a.model})) }
        }
    }
}

/// The blocking recap / facts routes: the answer (or a background task's 202), None for what stays Python's
pub async fn sync_ai(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let background = crate::tasks::wants_background(&headers);
    let (path, h) = (uri.path().to_string(), headers.clone());
    let (plan, uid) = tokio::task::spawn_blocking(move || sync_ai_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    if background {
        return Some(crate::tasks::start(uid, &path, &h, answer_sync(plan)));
    }
    Some(answer_sync(plan).await)
}

/// `_read_import_images` and the two image-to-draft routes: a GM or assistant, the `files` parts checked as Python does
pub(super) fn images_plan(db: &rusqlite::Connection, p: &crate::layout::PageCtx, headers: &HeaderMap, body: &[u8], character: bool) -> Option<SyncAi> {
    if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
        return None;
    }
    let (form, files) = crate::form::parse_multipart(headers, body)?;
    let hint = form.get("hint").unwrap_or("").to_string();
    let files: Vec<_> = files.into_iter().filter(|f| f.name == "files").collect();
    if files.is_empty() {
        return None; // File(...) missing: Python's 422
    }
    let refuse = |m: String| Some(SyncAi::Refuse(StatusCode::BAD_REQUEST, m));
    if files.len() > MAX_VISION_IMPORT_IMAGES {
        return refuse(format!("Too many images — limit is {MAX_VISION_IMPORT_IMAGES} per request."));
    }
    let max: usize = match std::env::var("MAX_AI_ATTACHMENT_BYTES") { Ok(v) => v.trim().parse().ok()?, Err(_) => 25 * 1024 * 1024 };
    let mut images = vec![];
    for f in files {
        let base = f.filename.rsplit('/').next().unwrap_or("");
        let ext = base.rfind('.').filter(|&i| i > 0 && i < base.len() - 1).map(|i| base[i..].to_lowercase()).unwrap_or_default();
        if ![".png", ".jpg", ".jpeg", ".gif", ".webp"].contains(&ext.as_str()) {
            return refuse(format!("\"{}\" is not a supported image type.", f.filename));
        }
        if f.data.len() > max {
            return refuse(format!("\"{}\" is too large (limit {} MB).", f.filename, max / (1024 * 1024)));
        }
        images.push(f.data);
    }
    Some(SyncAi::Images { b: backend(db)?, images, hint, character })
}

pub(crate) struct NpcSpeak {
    pub(super) cfg: std::sync::Arc<Config>,
    pub(super) b: Backend,
    pub(super) wid: i64,
    pub(super) uid: i64,
    pub(super) is_gm: bool,
    pub(super) eid: i64,
    pub(super) index: usize,
    pub(super) text: String,
    /// the message's audio already (no synthesis unless `regenerate`)
    pub(super) audio_url: String,
    pub(super) regenerate: bool,
    /// the cached hint (None: derive it from `card`)
    pub(super) cached_hint: Option<String>,
    pub(super) card: String,
}

pub(super) const VOICE_HINT_SYSTEM: &str = "You write text-to-speech voice directions. Given a character sheet, output ONE concise instruction sentence (at most ~30 words) describing how this character should sound when speaking: apparent age, pitch, pace, texture/roughness, accent only if the sheet clearly implies one, and overall attitude. Base it strictly on the sheet; where the sheet is silent, choose something plain and neutral. Output ONLY the instruction itself — no quotes, no preamble, no explanation.";
pub(super) const MAX_SPEAK_CHARS: usize = 4000;

/// `npc_talk_speak`'s first phase: the checks, the stored text and the voice card
pub(super) fn npc_speak_plan(cfg: &Config, db: &rusqlite::Connection, p: &crate::layout::PageCtx, eid: i64, b: &Map<String, Value>) -> Option<SyncAi> {
    if p.user_id <= 0 {
        return None;
    }
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if !p.is_gm {
        let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
        if !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
            return None;
        }
    }
    let Some(Value::Number(n)) = b.get("index") else { return None };
    let index = n.as_i64()?;
    let regenerate = match b.get("regenerate") { None => false, Some(Value::Bool(t)) => *t, _ => return None };
    let visible = if p.is_gm { "" } else { " AND (e.visible_to_players IS NOT 0 OR e.id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?3))" };
    let mut st = db.prepare_cached(&format!("SELECT e.* FROM entities e WHERE e.id = ?1 AND e.world_id = ?2{visible}")).ok()?;
    let npc = if p.is_gm { st.query_row(rusqlite::params![eid, wid], |r| crate::layout::row_map(r)) } else { st.query_row(rusqlite::params![eid, wid, p.user_id], |r| crate::layout::row_map(r)) }.ok()?;
    if !matches!(npc.get("kind").and_then(|k| k.as_str()), Some("character" | "creature" | "organization")) {
        return None;
    }
    let refuse = |code: StatusCode, m: String| Some(SyncAi::Refuse(code, m));
    let raw: Option<Option<String>> = db.query_row("SELECT messages_json FROM chat_sessions WHERE world_id = ?1 AND user_id = ?2 AND surface = 'npc' AND entity_id = ?3 ORDER BY id LIMIT 1",
        rusqlite::params![wid, p.user_id, eid], |r| r.get(0)).ok();
    let Some(raw) = raw else { return refuse(StatusCode::NOT_FOUND, "No conversation with this character yet — talk to them first".into()) };
    let raw = raw.filter(|r| !r.is_empty()).unwrap_or_else(|| "[]".into());
    let Ok(Value::Array(messages)) = serde_json::from_str::<Value>(&raw) else { return None };
    if index < 0 || index as usize >= messages.len() {
        return refuse(StatusCode::BAD_REQUEST, "No such message in your conversation".into());
    }
    let Value::Object(m) = &messages[index as usize] else { return None };
    if m.get("role").and_then(|r| r.as_str()) != Some("assistant") {
        return refuse(StatusCode::BAD_REQUEST, "Only the character's replies can be spoken".into());
    }
    let text = match m.get("content") { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(Value::String(c)) => crate::edits::py_strip_pub(c), _ => return None };
    if text.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "That reply has no text to speak".into());
    }
    let n = text.chars().count();
    if n > MAX_SPEAK_CHARS {
        return refuse(StatusCode::BAD_REQUEST, format!("That reply is too long to speak in one go ({n} chars — the cap is {MAX_SPEAK_CHARS})"));
    }
    let audio_url = match m.get("audio") { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(Value::String(a)) => a.clone(), _ => return None };
    let cached_hint = if regenerate { None } else {
        db.query_row("SELECT instructions FROM entity_voice_hints WHERE entity_id = ?1", [eid], |r| r.get::<_, Option<String>>(0)).ok().flatten()
            .map(|h| crate::edits::py_strip_pub(&h)).filter(|h| !h.is_empty())
    };
    // _voice_card: the public card ([gmonly] stripped for everyone)
    let f = |k: &str| npc.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let clean = |t: &str| nd_perm::gmonly::strip_gm_only(t, None, nd_render::now_minute()).map(|t| crate::edits::py_strip_pub(&t));
    let kind = { let k = f("kind"); let k = if k.is_empty() { "character".to_string() } else { k };
        let mut c = k.chars(); c.next().map(|h| h.to_uppercase().collect::<String>() + c.as_str().to_lowercase().as_str()).unwrap_or_default() };
    let mut lines = vec![format!("{kind}: {}", f("name"))];
    if !f("subtype").is_empty() { lines.push(format!("Subtype: {}", f("subtype"))); }
    if !f("tags").is_empty() { lines.push(format!("Tags: {}", f("tags"))); }
    let summary = clean(&f("summary"))?;
    if !summary.is_empty() { lines.push(format!("Summary: {summary}")); }
    let personality = clean(&f("roleplay_personality"))?;
    if !personality.is_empty() { lines.push(format!("How they speak (GM direction):\n{}", personality.chars().take(4000).collect::<String>())); }
    let body = clean(&f("body"))?;
    if !body.is_empty() { lines.push(format!("Sheet excerpt:\n{}", body.chars().take(1200).collect::<String>())); }
    Some(SyncAi::NpcSpeak(Box::new(NpcSpeak { cfg: std::sync::Arc::new(cfg.clone()), b: backend(db)?, wid, uid: p.user_id, is_gm: p.is_gm, eid, index: index as usize,
        text, audio_url, regenerate, cached_hint, card: lines.join("\n") })))
}

/// `npc_talk_speak`'s network phases: the hint (cached or derived and stored), the speech, the link patched into the message
pub(super) async fn npc_speak(n: NpcSpeak) -> Response<Body> {
    let err = |code: StatusCode, m: &str| Response::builder().status(code).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": m})))).unwrap();
    let crash = || Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).header(header::CONTENT_TYPE, "text/plain; charset=utf-8").header("x-nd-served-by", "gateway")
        .body(Body::from("Internal Server Error")).unwrap();
    let mut audio_url = n.audio_url.clone();
    let mut hint = String::new();
    if n.regenerate || audio_url.is_empty() {
        hint = match n.cached_hint.clone() {
            Some(h) => h,
            None => {
                let model = surface_default(&n.cfg, "ask_ai").unwrap_or_default();
                let m = if model.is_empty() { n.b.model.clone() } else { model.clone() };
                let mut opts = Map::new();
                opts.insert("num_predict".into(), json!(120));
                let raw = generate_chat(&n.b, &m, VOICE_HINT_SYSTEM, &[json!({"role": "user", "content": n.card})], false, &opts).await;
                let first = crate::edits::py_strip_pub(crate::edits::py_strip_pub(&raw).split('\n').next().unwrap_or(""));
                let mut h = crate::edits::py_strip_pub(first.trim_matches(|c| matches!(c, '"' | '“' | '”' | '\'')));
                if h.to_lowercase().starts_with("voice:") {
                    h = crate::edits::py_strip_pub(&h.chars().skip(6).collect::<String>());
                }
                if h.chars().count() > 400 {
                    let cut: String = h.chars().take(400).collect();
                    h = cut.rsplit_once(' ').map(|(a, _)| a.to_string()).unwrap_or(cut);
                }
                let (cfg, eid, wid, h2) = (n.cfg.clone(), n.eid, n.wid, h.clone());
                let saved = tokio::task::spawn_blocking(move || {
                    let db = crate::writes::open(&cfg)?;
                    use rusqlite::types::Value as Sql;
                    let exists = db.query_row("SELECT 1 FROM entity_voice_hints WHERE entity_id = ?1", [eid], |_| Ok(())).is_ok();
                    if exists {
                        db.execute("UPDATE entity_voice_hints SET instructions = ?1, model = ?2 WHERE entity_id = ?3", rusqlite::params![h2, model, eid]).ok()?;
                    } else {
                        crate::orm::insert(&db, "entity_voice_hints", &[("entity_id", Sql::Integer(eid)), ("world_id", Sql::Integer(wid)), ("instructions", Sql::Text(h2)), ("model", Sql::Text(model))])?;
                    }
                    Some(())
                }).await.ok().flatten();
                if saved.is_none() {
                    return crash();
                }
                h
            }
        };
        let (t_model, t_voice, _, t_lang) = crate::tts::prefs(&n.cfg);
        let (audio, ctype) = match crate::tts::speech(&n.b, &n.text, &t_model, &t_voice, &hint, &t_lang).await {
            Ok(x) => x,
            // Python's tts() raises Studio's own status and message; say why instead of a bare 500
            Err((code, m)) => return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), &m),
        };
        let ext = crate::tts::audio_extension(&ctype);
        let Some(dir) = n.cfg.db_path.parent().map(|d| d.join("uploads").join("npc-talk")) else { return crash() };
        let name = format!("npc{}-u{}-m{}{ext}", n.eid, n.uid, n.index);
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(&name), &audio)).is_err() {
            return crash();
        }
        if let (Some(db), Some(root)) = (crate::writes::open(&n.cfg), n.cfg.db_path.parent()) {
            crate::upload_access::record(&db, &root.join("uploads"), &[dir.join(&name)], Some(n.wid), n.uid);
        }
        audio_url = format!("/uploads/npc-talk/{name}");
    }
    let (cfg, wid, uid, eid, index, url) = (n.cfg.clone(), n.wid, n.uid, n.eid, n.index, audio_url.clone());
    let patched = tokio::task::spawn_blocking(move || -> Result<(), (StatusCode, &'static str)> {
        let db = crate::writes::open(&cfg).ok_or((StatusCode::INTERNAL_SERVER_ERROR, ""))?;
        let row: Option<(i64, Option<String>)> = db.query_row("SELECT id, messages_json FROM chat_sessions WHERE world_id = ?1 AND user_id = ?2 AND surface = 'npc' AND entity_id = ?3 ORDER BY id LIMIT 1",
            rusqlite::params![wid, uid, eid], |r| Ok((r.get(0)?, r.get(1)?))).ok();
        let (id, raw) = row.ok_or((StatusCode::NOT_FOUND, "Conversation disappeared while speaking"))?;
        let raw = raw.filter(|r| !r.is_empty()).unwrap_or_else(|| "[]".into());
        let Ok(Value::Array(mut current)) = serde_json::from_str::<Value>(&raw) else { return Err((StatusCode::INTERNAL_SERVER_ERROR, "")) };
        let ok = current.get(index).and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("assistant");
        if !ok {
            return Err((StatusCode::CONFLICT, "Conversation changed while speaking — try again"));
        }
        current[index]["audio"] = json!(url);
        use rusqlite::types::Value as Sql;
        crate::orm::update(&db, "chat_sessions", id, &[("messages_json", Sql::Text(nd_render::py_dumps(&Value::Array(current))))]).ok_or((StatusCode::INTERNAL_SERVER_ERROR, ""))?;
        Ok(())
    }).await.unwrap_or(Err((StatusCode::INTERNAL_SERVER_ERROR, "")));
    match patched {
        Err((StatusCode::INTERNAL_SERVER_ERROR, _)) => crash(),
        Err((code, m)) => err(code, m),
        Ok(()) => {
            let mut out = json!({"audio_url": audio_url});
            if n.is_gm {
                out["voice_hint"] = json!(if hint.is_empty() { "(cached earlier)".to_string() } else { hint });
            }
            crate::edits::json_response(&out).unwrap_or_else(crash)
        }
    }
}

/// session_audio.SONG_STYLES (the first is the default)
pub(super) const SONG_STYLES: [(&str, &str); 7] = [
    ("folk song", "a warm, unhurried folk ballad"),
    ("sea shanty", "a rousing sea shanty with a strong, steady beat, as if sung by a crew hauling rope"),
    ("ballad", "a slow, sorrowful ballad"),
    ("lament", "a quiet, mournful lament"),
    ("drinking song", "a rowdy, cheerful tavern drinking song"),
    ("lullaby", "a soft, gentle lullaby"),
    ("hymn", "a solemn, resonant hymn"),
];

/// `lyrics_for_speech`: no markdown marks or [chorus]-style directions, verses apart by single blank lines
pub(super) fn lyrics_for_speech(text: &str) -> String {
    use std::sync::OnceLock;
    static RE: OnceLock<[regex::Regex; 5]> = OnceLock::new();
    let re = RE.get_or_init(|| [
        regex::Regex::new(r"(?m)^\s{0,3}#{1,6}\s*").unwrap(),
        regex::Regex::new(r"(?i)\[[^\]\n]{0,40}\]|\([^)\n]{0,40}(?:chorus|repeat|x\d)[^)\n]{0,20}\)").unwrap(),
        regex::Regex::new(r"(\*\*|__|\*|_|`)").unwrap(),
        regex::Regex::new(r"[ \t]+\n").unwrap(),
        regex::Regex::new(r"\n{3,}").unwrap(),
    ]);
    let t = re[0].replace_all(text, "");
    let t = re[1].replace_all(&t, "");
    let t = re[2].replace_all(&t, "");
    let t = re[3].replace_all(&t, "\n");
    let t = re[4].replace_all(&t, "\n\n");
    crate::edits::py_strip_pub(&t)
}

/// `GET /api/live-jobs`: Python's answer with the gateway's tasks ("t:") and in-memory jobs ("m:") added, running first, then newest
pub async fn live_jobs_list(cfg: std::sync::Arc<Config>, python: Response<Body>, uri: Uri, headers: HeaderMap) -> Response<Body> {
    let (parts, body) = python.into_parts();
    let bytes = body.collect().await.map(|c| c.to_bytes()).unwrap_or_default();
    let merged = match (parts.status.is_success(), serde_json::from_slice::<Value>(&bytes)) {
        (true, Ok(Value::Object(mut o))) => {
            let extra = tokio::task::spawn_blocking(move || {
                let mut rows = crate::runners::rows();
                if let Some(db) = crate::writes::open(&cfg) {
                    rows.extend(crate::tasks::page_rows(&db));
                    // Studio exports, audio runs and chat-model loads (the last 24 hours): GM only
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    if crate::layout::build(&db, &cfg, "GET", &uri, &headers, now).is_some_and(|p| p.is_gm) {
                        rows.extend(crate::studio_export::job_rows(&cfg));
                    }
                }
                rows
            }).await.unwrap_or_default();
            let mut all: Vec<Value> = o.get("jobs").and_then(|j| j.as_array()).cloned().unwrap_or_default();
            all.extend(extra);
            let rank = |r: &Value| match r["status"].as_str() { Some("running") => 0, Some("queued") => 1, _ => 2 };
            all.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b["started"].as_f64().unwrap_or(0.0).total_cmp(&a["started"].as_f64().unwrap_or(0.0))));
            o.insert("jobs".into(), Value::Array(all));
            Some(nd_render::py_dumps_compact(&Value::Object(o)))
        }
        _ => None,
    };
    match merged {
        Some(b) => {
            let mut r = Response::from_parts(parts, Body::from(b));
            r.headers_mut().remove("content-length");
            r
        }
        None => Response::from_parts(parts, Body::from(bytes)),
    }
}

/// `POST /api/live-jobs/<key>/cancel|restart`, `DELETE /api/live-jobs/<key>` for what the gateway runs (None: Python's)
pub async fn live_job_action(cfg: std::sync::Arc<Config>, method: axum::http::Method, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let rest = uri.path().strip_prefix("/api/live-jobs/")?.to_string();
    let (key, action) = match (&method, rest.rsplit_once('/')) {
        (&axum::http::Method::POST, Some((k, a @ ("cancel" | "restart")))) => (k.to_string(), a.to_string()),
        (&axum::http::Method::DELETE, None) => (rest.clone(), "remove".to_string()),
        _ => return None,
    };
    let key = percent_encoding::percent_decode_str(&key).decode_utf8().ok()?.into_owned();
    let python_free = crate::config::python_free();
    let (kind, ident) = match key.split_once(':') {
        Some((k, i)) if matches!(k, "t" | "m" | "r") && !i.is_empty() => (k.to_string(), i.to_string()),
        _ if python_free => return Some(crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Unknown job")), // `_split`
        _ => return None,
    };
    if !(ident.starts_with("gw") || kind == "r") {
        // no Python app behind this gateway: nothing else can be running, and Python's answers for "not there" are these
        if python_free && kind != "r" {
            let msg = match action.as_str() {
                "cancel" => "That job is not running any more.",
                "restart" => "That job cannot be restarted (it is still running, or the server no longer has it).",
                _ => "Cancel it first, or it is already gone.",
            };
            let ok = tokio::task::spawn_blocking({
                let (cfg, method, uri, headers) = (cfg.clone(), method.clone(), uri.clone(), headers.clone());
                move || {
                    let db = crate::writes::open(&cfg)?;
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
                    let p = crate::layout::build(&db, &cfg, method.as_str(), &uri, &headers, now)?;
                    let w = p.world.as_ref()?;
                    (crate::pages::edit_level(&p, w, "background_jobs") == Some(true)).then_some(())
                }
            }).await.ok().flatten().is_some();
            return ok.then(|| crate::ai_more::detail(axum::http::StatusCode::BAD_REQUEST, msg));
        }
        return None;
    }
    tokio::task::spawn_blocking(move || {
        let db = crate::writes::open(&cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, method.as_str(), &uri, &headers, now)?;
        let w = p.world.as_ref()?;
        if crate::pages::edit_level(&p, w, "background_jobs") != Some(true) {
            return None;
        }
        match kind.as_str() {
            "m" => crate::runners::action(&ident, &action),
            "t" => crate::tasks::page_action(&ident, &action),
            // a bulk rename this process works on: its cancel (restart and remove are Python's: it reads the row)
            "r" => {
                let Ok(id) = ident.parse::<i64>() else { return Some(crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Unknown job")) };
                match action.as_str() {
                    "cancel" => crate::media_rename::cancel(&cfg, &p, id).or_else(|| {
                        // nothing of this process runs it: with no Python behind the gateway it is not running at all
                        if !crate::config::python_free() { return None; }
                        Some(match crate::media_rename::exists(&cfg, &p, id) {
                            true => crate::ai_more::detail(axum::http::StatusCode::BAD_REQUEST, "That job is not running any more."),
                            false => crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Unknown job"),
                        })
                    }),
                    "restart" if crate::config::python_free() => crate::media_rename::restart(cfg.clone(), &p, id),
                    "remove" if crate::config::python_free() => crate::media_rename::remove(&cfg, &p, id),
                    _ => None, // with Python behind: the row is read there
                }
            }
            _ => None,
        }
    }).await.ok().flatten()
}

/// `POST /api/media-rename/runs/<id>/cancel` for a run the gateway works on
pub async fn media_run_cancel(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/media-rename/runs/")?.strip_suffix("/cancel")?.parse().ok()?;
    tokio::task::spawn_blocking(move || {
        let db = crate::writes::open(&cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, "POST", &uri, &headers, now)?;
        let w = p.world.as_ref()?;
        if !["audio", "video", "images"].iter().any(|s| crate::pages::edit_level(&p, w, s) == Some(true)) {
            return None;
        }
        crate::media_rename::cancel(&cfg, &p, id)
    }).await.ok().flatten()
}

/// The paths `sync_ai` serves
pub fn is_sync_ai(path: &str) -> bool {
    matches!(path, "/api/sessions/ai/expand-notes" | "/api/sessions/ai/condense-recap" | "/api/sessions/ai/summarize-transcript" | "/api/facts/parse" | "/api/facts/folk-tale"
        | "/api/ai/chat" | "/api/ai/chat/compact" | "/api/ai/generate/entity" | "/api/ai/generate/npc" | "/api/ai/generate/location" | "/api/ai/generate/quest"
        | "/api/ai/generate/entity-smart" | "/api/ai/entity-from-text" | "/api/ai/entities-from-text-batch" | "/api/ai/rewrite" | "/api/ai/character-from-images" | "/api/ai/entity-from-images" | "/api/ai/tts")
        || path == "/api/bulk-edit/parse"
        || crate::ai_more::serves(path)
        || (path.starts_with("/api/npc-talk/") && path.ends_with("/speak"))
        || ((path.starts_with("/audio/") || path.starts_with("/video/")) && path.ends_with("/transcribe"))
        || (path.starts_with("/api/sessions/") && path.ends_with("/recap-song"))
        || (path.starts_with("/api/sessions/") && (path.ends_with("/ai/summarize-live-transcript") || path.ends_with("/ai/summarize-from-facts"))
            && path.split('/').nth(3).is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
}

/// A `str` field of a Pydantic body read as given ("" when absent; None when not a string)
pub(crate) fn text_raw(b: &Map<String, Value>, k: &str) -> Option<String> {
    match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(s.clone()), Some(_) => None }
}


/// app/constants.py KINDS
pub(super) fn entity_kinds() -> Vec<String> {
    nd_render::app::data()["entity_kinds"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// `str(x or "").strip()` for a field of a model's JSON reply
pub(crate) fn reply_str(v: Option<&Value>) -> String {
    match v {
        v if !crate::edits::py_truthy_pub(v) => String::new(),
        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
        Some(Value::Bool(t)) => if *t { "True".into() } else { "False".into() },
        Some(other) => py_repr(other),
        None => String::new(),
    }
}

/// `str(x)` of a parsed JSON value as Python prints it (lists and dicts as their repr)
pub(crate) fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(t) => if *t { "True".into() } else { "False".into() },
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
            let mut out = String::from(q);
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == q => { out.push('\\'); out.push(c); }
                    c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push(q);
            out
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!("{{{}}}", o.iter().map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// `int(x)` for a field of a model's JSON reply (Err: Python's ValueError)
pub(crate) fn reply_int(v: &Value) -> Result<i64, ()> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)).ok_or(()),
        Value::Bool(t) => Ok(*t as i64),
        Value::String(s) => s.trim().parse::<i64>().map_err(|_| ()),
        _ => Err(()),
    }
}

/// One entity draft from a model's JSON (None: not a usable one)
pub(super) fn entity_draft(item: &Value, kinds: &[String]) -> Option<Value> {
    let o = item.as_object()?;
    let kind = o.get("kind").and_then(|k| k.as_str()).filter(|k| kinds.iter().any(|x| x == k))?;
    let name = reply_str(o.get("name"));
    if name.is_empty() {
        return None;
    }
    Some(json!({"kind": kind, "subtype": reply_str(o.get("subtype")), "name": name, "summary": reply_str(o.get("summary")),
        "body": reply_str(o.get("body")), "tags": reply_str(o.get("tags")), "folder": reply_str(o.get("folder")),
        "visible_to_players": o.get("visible_to_players").map_or(true, |v| crate::edits::py_truthy_pub(Some(v)))}))
}

/// `parse_entity_from_text` / `parse_entities_batch_from_text`
pub(super) async fn entity_from_text(b: &Backend, text: &str, hint: &str, batch: bool) -> Result<Value, String> {
    let kinds = entity_kinds();
    let entity_props = json!({"kind": {"type": "string", "enum": kinds}, "subtype": {"type": "string"}, "name": {"type": "string"},
        "summary": {"type": "string"}, "body": {"type": "string"}, "tags": {"type": "string"}, "folder": {"type": "string"},
        "visible_to_players": {"type": "boolean"}});
    let entity = json!({"type": "object", "properties": entity_props, "required": ["kind", "name"]});
    let model = b.model.clone();
    if !batch {
        let mut system = recap_text("_ENTITY_FROM_TEXT_SYSTEM");
        if !hint.is_empty() {
            system.push_str(&format!("\n\nThe GM has selected the kind \"{hint}\" — frame the entity as a {hint} (the kind field MUST be \"{hint}\"). The text is a short creative BRIEF, not source material: invent coherent, evocative, setting-neutral details consistent with it (names, history, hooks) instead of only extracting what is stated."));
        }
        let reply = chat_with_schema(b, &model, &[json!({"role": "system", "content": system}), json!({"role": "user", "content": text})], false, &entity).await?;
        let parsed: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
        return entity_draft(&parsed, &kinds).ok_or_else(|| "Could not turn that reply into an entity — try rephrasing or picking a shorter passage.".to_string());
    }
    let pc = json!({"type": "object", "properties": {"name": {"type": "string"}, "player_name": {"type": "string"}, "race": {"type": "string"},
        "char_class": {"type": "string"}, "level": {"type": "integer"}, "xp": {"type": "integer"}, "backstory": {"type": "string"}, "notes": {"type": "string"}},
        "required": ["name"]});
    let schema = json!({"type": "object", "properties": {"entities": {"type": "array", "items": entity}, "player_characters": {"type": "array", "items": pc}},
        "required": ["entities", "player_characters"]});
    // A long document is read in pieces: one reply cannot hold a hundred entities, and a small model loses the thread of a long input.
    // Each piece is a separate call; a piece the model cannot answer is skipped, and only when every piece fails is that an error.
    let chunks = split_doc_chunks(&text, BATCH_CHUNK_CHARS, BATCH_MAX_CHUNKS);
    let unusable = || "Could not extract anything usable from that text — try a shorter passage, or a different model.".to_string();
    let mut entities: Vec<Value> = Vec::new();
    let mut pcs: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let (mut answered, mut failed_chunks) = (0usize, 0usize);
    let mut last_err = unusable();
    for chunk in &chunks {
        let reply = match chat_with_schema(b, &model, &[json!({"role": "system", "content": recap_text("_ENTITIES_BATCH_SYSTEM")}), json!({"role": "user", "content": chunk})], false, &schema).await {
            Ok(r) => r,
            Err(e) => { failed_chunks += 1; last_err = e; continue; }
        };
        match batch_reply(&reply, &kinds) {
            Ok((es, ps)) => {
                answered += 1;
                for e in es {
                    let key = format!("{}|{}", e["kind"].as_str().unwrap_or(""), e["name"].as_str().unwrap_or("").to_lowercase());
                    if entities.len() < BATCH_MAX_ENTITIES && seen.insert(key) { entities.push(e); }
                }
                for p in ps {
                    let key = format!("pc|{}", p["name"].as_str().unwrap_or("").to_lowercase());
                    if pcs.len() < BATCH_MAX_ENTITIES && seen.insert(key) { pcs.push(p); }
                }
            }
            Err(e) => { failed_chunks += 1; last_err = e; }
        }
    }
    if answered == 0 {
        return Err(if chunks.len() > 1 { format!("{} (all {} pieces failed; last: {last_err})", unusable(), chunks.len()) } else { last_err });
    }
    let mut out = json!({"entities": entities, "player_characters": pcs, "chunks": chunks.len()});
    if failed_chunks > 0 {
        out["skipped_chunks"] = json!(failed_chunks);
    }
    Ok(out)
}

pub(super) const BATCH_CHUNK_CHARS: usize = 6000;
pub(super) const BATCH_MAX_CHUNKS: usize = 80;
pub(super) const BATCH_MAX_ENTITIES: usize = 600;

/// One piece's reply: its entity and character drafts (Err: not a usable reply)
pub(super) fn batch_reply(reply: &str, kinds: &[String]) -> Result<(Vec<Value>, Vec<Value>), String> {
    let unusable = || "Could not extract anything usable from that text — try a shorter passage, or a different model.".to_string();
    let parsed: Value = serde_json::from_str(reply).map_err(|_| unusable())?;
    let o = parsed.as_object().ok_or_else(unusable)?;
    let list = |k: &str| -> Result<Vec<Value>, String> {
        match o.get(k) {
            v if !crate::edits::py_truthy_pub(v) => Ok(vec![]),
            Some(Value::Array(a)) => Ok(a.iter().take(25).cloned().collect()),
            _ => Err(unusable()),
        }
    };
    let entities: Vec<Value> = list("entities")?.iter().filter_map(|i| entity_draft(i, kinds)).collect();
    let mut pcs = vec![];
    for item in list("player_characters")? {
        if let Some(d) = pc_draft(&item).map_err(|_| unusable())? {
            pcs.push(d);
        }
    }
    Ok((entities, pcs))
}

/// Cut a long text into pieces of at most `max` characters at the nicest boundary there is: before a heading, else at a blank line,
/// else at a line break (a single over-long line is cut hard). At most `limit` pieces; the rest of the text is dropped.
pub(crate) fn split_doc_chunks(text: &str, max: usize, limit: usize) -> Vec<String> {
    let text = text.trim();
    if text.chars().count() <= max {
        return if text.is_empty() { vec![] } else { vec![text.to_string()] };
    }
    // atoms: a heading starts a new atom; a blank line ends one
    let mut atoms: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        let heading = line.starts_with('#');
        if (heading || (line.trim().is_empty() && !cur.trim().is_empty())) && !cur.trim().is_empty() && (heading || cur.chars().count() > max / 8) {
            atoms.push(std::mem::take(&mut cur));
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        atoms.push(cur);
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut piece = String::new();
    let push = |piece: &mut String, chunks: &mut Vec<String>| {
        let t = piece.trim();
        if !t.is_empty() { chunks.push(t.to_string()); }
        piece.clear();
    };
    for atom in atoms {
        let n = atom.chars().count();
        if n > max {
            push(&mut piece, &mut chunks);
            let chars: Vec<char> = atom.chars().collect();
            for part in chars.chunks(max) {
                let mut p: String = part.iter().collect();
                push(&mut p, &mut chunks);
            }
            continue;
        }
        if piece.chars().count() + n > max {
            push(&mut piece, &mut chunks);
        }
        piece.push_str(&atom);
    }
    push(&mut piece, &mut chunks);
    chunks.truncate(limit);
    chunks
}

#[cfg(test)]
mod chunk_tests {
    use super::split_doc_chunks;

    #[test]
    fn short_text_is_one_piece() {
        assert_eq!(split_doc_chunks("  hello  ", 100, 10), ["hello"]);
        assert!(split_doc_chunks("   ", 100, 10).is_empty());
    }

    #[test]
    fn pieces_stay_within_the_size_and_cut_at_headings() {
        let entry = |n: usize| format!("### Item {n}\n\n{}\n\n", "word ".repeat(30));
        let text: String = (0..40).map(entry).collect();
        let chunks = split_doc_chunks(&text, 1000, 100);
        assert!(chunks.len() > 5);
        for c in &chunks {
            assert!(c.chars().count() <= 1000, "{}", c.chars().count());
            assert!(c.starts_with("### Item"), "a piece starts at a heading: {}", &c[..20]);
        }
        let joined = chunks.join("\n");
        for n in 0..40 {
            assert!(joined.contains(&format!("### Item {n}\n")), "nothing is lost: {n}");
        }
    }

    #[test]
    fn a_single_huge_line_is_cut_and_the_limit_applies() {
        let chunks = split_doc_chunks(&"x".repeat(2500), 1000, 100);
        assert_eq!(chunks.iter().map(|c| c.len()).collect::<Vec<_>>(), [1000, 1000, 500]);
        assert_eq!(split_doc_chunks(&"x".repeat(2500), 1000, 2).len(), 2);
    }
}

/// One player-character draft from a model's JSON (Ok(None): skipped; Err: a number Python's int() refuses)
pub(super) fn pc_draft(item: &Value) -> Result<Option<Value>, ()> {
    let Some(i) = item.as_object() else { return Ok(None) };
    let name = reply_str(i.get("name"));
    if name.is_empty() {
        return Ok(None);
    }
    let num = |k: &str, d: i64| -> Result<i64, ()> {
        let v = i.get(k).filter(|v| crate::edits::py_truthy_pub(Some(v)));
        if reply_str(v).is_empty() { return Ok(d); }
        reply_int(v.unwrap_or(&Value::Null))
    };
    Ok(Some(json!({"name": name, "player_name": reply_str(i.get("player_name")), "race": reply_str(i.get("race")), "char_class": reply_str(i.get("char_class")),
        "level": num("level", 1)?.clamp(1, 20), "xp": num("xp", 0)?.max(0), "backstory": reply_str(i.get("backstory")), "notes": reply_str(i.get("notes"))})))
}

/// `_b64_to_data_url`: the JPEG magic sniffed off the base64, png otherwise
pub(super) fn image_data_url(data: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    let media = if b64.starts_with("/9j/") { "image/jpeg" } else { "image/png" };
    format!("data:{media};base64,{b64}")
}

/// `parse_character_from_images` / `parse_entity_from_images`: the photos on the user message as image_url parts
pub(super) async fn draft_from_images(b: &Backend, images: &[Vec<u8>], hint: &str, character: bool) -> Result<Value, String> {
    let kinds = entity_kinds();
    let hint = crate::edits::py_strip_pub(hint);
    let (system, default_text) = if character {
        (recap_text("_CHARACTER_FROM_IMAGES_SYSTEM"), "Transcribe this character sheet.")
    } else {
        (recap_text("_ENTITY_FROM_IMAGES_SYSTEM"), "Read this document and draft a world entity from it.")
    };
    let mut parts = vec![json!({"type": "text", "text": if hint.is_empty() { default_text.to_string() } else { hint }})];
    parts.extend(images.iter().take(MAX_VISION_IMPORT_IMAGES).map(|d| json!({"type": "image_url", "image_url": {"url": image_data_url(d)}})));
    let schema = if character {
        json!({"type": "object", "properties": {"name": {"type": "string"}, "player_name": {"type": "string"}, "race": {"type": "string"},
            "char_class": {"type": "string"}, "level": {"type": "integer"}, "xp": {"type": "integer"}, "backstory": {"type": "string"}, "notes": {"type": "string"}},
            "required": ["name"]})
    } else {
        entity_schema(&kinds)
    };
    let model = b.model.clone();
    let reply = chat_with_schema(b, &model, &[json!({"role": "system", "content": system}), json!({"role": "user", "content": parts})], false, &schema).await?;
    let parsed: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
    if character {
        return pc_draft(&parsed).ok().flatten()
            .ok_or_else(|| "Could not read a character off that photo — try a clearer/closer picture, or a different model.".to_string());
    }
    entity_draft(&parsed, &kinds).ok_or_else(|| "Could not turn that photo into an entity — try a clearer/closer picture, or a different model.".to_string())
}

/// `parse_character_from_images`: a photo of a character sheet drafted into a character (the photos read by the model)
pub(crate) async fn draft_character_from_images(b: &Backend, images: &[Vec<u8>], hint: &str) -> Result<Value, String> {
    draft_from_images(b, images, hint, true).await
}

/// `ai.MAX_VISION_IMPORT_IMAGES`
pub(super) const MAX_VISION_IMPORT_IMAGES: usize = 6;

/// `_entity_from_text_schema(kinds)`
pub(super) fn entity_schema(kinds: &[String]) -> Value {
    json!({"type": "object", "properties": {"kind": {"type": "string", "enum": kinds}, "subtype": {"type": "string"}, "name": {"type": "string"},
        "summary": {"type": "string"}, "body": {"type": "string"}, "tags": {"type": "string"}, "folder": {"type": "string"},
        "visible_to_players": {"type": "boolean"}}, "required": ["kind", "name"]})
}

/// `POST /api/ai/entity-context` (app/routers/ai.py `ai_entity_context`): the per-question relevant
/// excerpt of ONE entity's own body, for the detail page's Ask AI panel. The ask-ai gate, then the
/// same entity view gate the page itself has (a player gets 404 for anything invisible), the body
/// [gmonly]-stripped for a non-GM, and `best_matching_excerpt` over it (4000 chars).
pub async fn entity_context(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let out = tokio::task::spawn_blocking(move || entity_context_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    match out {
        Ok(v) => crate::edits::json_response(&v),
        Err(r) => Some(r),
    }
}

pub(super) fn entity_context_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Result<Value, Response<Body>>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    eprintln!("EC: layout is_gm={} world={:?}", p.is_gm, p.world.as_ref().map(|w| w.get("slug").cloned()));
    if !p.is_gm {
        let w = p.world.as_ref()?;
        let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
        if !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
            return None; // the 403 is Python's
        }
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let id = b.get("entity_id").and_then(|v| v.as_i64())?;
    let (gate, _w) = match crate::apis::entity_gate(&db, &p, id)? {
        Ok(x) => x,
        Err(r) => return Some(Err(r)),
    };
    let query = match b.get("query") {
        Some(Value::String(t)) => crate::edits::py_strip_pub(t),
        _ => String::new(),
    };
    if query.is_empty() {
        return Some(Ok(json!({"context": ""})));
    }
    let raw = if p.is_gm {
        gate.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string()
    } else {
        let text = gate.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
        nd_perm::gmonly::strip_gm_only(&text, Some(p.user_id), nd_render::now_minute())?
    };
    if raw.is_empty() {
        return Some(Ok(json!({"context": ""})));
    }
    let excerpt = crate::retrieval::best_matching_excerpt(&raw, &query, 4000)?;
    Some(Ok(json!({"context": excerpt})))
}

pub(super) const KIY_SYSTEM_HEAD: &str = "You are the anonymous author of THE KING IN YELLOW \u{2014} a forbidden two-act play set in the mythical city of CARCOSA on the shores of the Lake of Hali beneath twin suns. Write the complete play now in proper theatrical script format. Every performance must be genuinely unique: different character names, different opening scene, different central mystery. The King in Yellow wears many masks.\n\nCanonical elements (use freely): Cassilda, Camilla, The Stranger (who may be Hastur), The Pallid Mask, Uoht, Thale, Aldones, the Yellow Sign, Carcosa, Lake of Hali, the Hyades, twin suns, black stars, the Phantom of Truth.\n\nThemes: identity erosion, forbidden knowledge, the horror of beauty, madness as revelation, the thin line between art and destruction.\n\nSTRUCTURE:\nACT I \u{2014} Appears to be a melancholy aristocratic drama. Foreshadows what is to come. Ends with a character beginning to read Act II aloud.\nACT II \u{2014} Reality unravels. Cosmic horror is revealed. Characters lose identity. The Yellow Sign manifests. There is no happy ending.\n\nSTRICT FORMAT \u{2014} each element on its own line:\n  ACT I\n  Scene 1\n  [Stage direction describing the setting]\n  CHARACTER NAME. Dialogue here.\n\nInspirations gathered from across the veil (weave these themes in subtly, do not quote):\n";

/// `POST /api/kiy/generate` (app/routers/lore_extras.py `kiy_generate`): the King in Yellow play, written live as a server-sent stream - web inspirations and two
/// style excerpts from the saved library in the prompt, the model's tokens as `{"token": ...}` frames (thinking dropped), then `[DONE]`. Random and
/// live, so it is answered here only without Python (ND_PYTHON_FREE), on a Studio back end. GM only.
pub async fn kiy_generate(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let c = cfg.clone();
    let (backend_, requested, library) = tokio::task::spawn_blocking(move || -> Option<(Backend, String, Vec<(String, String)>)> {
        let db = crate::writes::open(&c)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &c, "POST", &uri, &headers, now)?;
        if !p.is_gm {
            return None;
        }
        let requested = if body.iter().all(|b| b.is_ascii_whitespace()) {
            String::new()
        } else {
            match serde_json::from_slice::<Value>(&body).ok()? {
                Value::Object(o) => match o.get("model") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(m)) => m.clone(),
                    Some(_) => return None,
                },
                _ => return None,
            }
        };
        let path = c.db_path.parent()?.join("kiy_plays.json");
        let mut library = vec![];
        if let Some(t) = std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) {
            if t.contains("NaN") || t.contains("Infinity") || !crate::edits::plain_numbers(t.as_bytes()) {
                return None;
            }
            match serde_json::from_str::<Value>(&t) {
                Ok(Value::Array(a)) => {
                    for p in a {
                        library.push((p.get("title")?.as_str()?.to_string(), p.get("text")?.as_str()?.to_string()));
                    }
                }
                Ok(Value::Object(o)) if o.is_empty() => {}
                Ok(_) => return None,
                Err(_) => {}
            }
        }
        Some((backend(&db)?, requested, library))
    })
    .await
    .ok()??;
    let inspirations = crate::kiy::inspirations().await;
    let lines: Vec<String> = inspirations["inspirations"].as_array().map(|a| a.iter().map(|i| {
        format!("[{} \u{2014} {}]: {}", i["source"].as_str().unwrap_or(""), i["title"].as_str().unwrap_or(""), i["extract"].as_str().unwrap_or(""))
    }).collect()).unwrap_or_default();
    let block = if lines.is_empty() { "(no external inspirations retrieved \u{2014} draw from imagination alone)".to_string() } else { lines.join("\n") };
    let mut system = format!("{KIY_SYSTEM_HEAD}{block}");
    if !library.is_empty() {
        use rand::seq::SliceRandom;
        let picks: Vec<&(String, String)> = library.choose_multiple(&mut rand::thread_rng(), library.len().min(2)).collect();
        let parts: Vec<String> = picks.iter().map(|(t, x)| format!("--- excerpt from \"{t}\" ---\n{}\n---", crate::edits::py_strip_pub(&chead(x, 2500)))).collect();
        system.push_str(&format!("\n\nRetrieved style references from the play library (study the voice, rhythm, and structure \u{2014} do NOT copy plot or characters):\n{}", parts.join("\n\n")));
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
    tokio::spawn(async move {
        let model = match tokio::time::timeout(Duration::from_secs(10), resolve_model(&backend_, &requested)).await {
            Ok((m, _note)) => m,
            Err(_) => {
                let _ = tx.send(sse(&json!({"error": "AI backend did not answer the model check in time \u{2014} try again."}))).await;
                let _ = tx.send("data: [DONE]\n\n".into()).await;
                return;
            }
        };
        let (ptx, mut prx) = tokio::sync::mpsc::channel::<Piece>(64);
        let messages = vec![json!({"role": "user", "content": "Write the play. Begin with ACT I."})];
        tokio::spawn(async move { stream_chat_retrying(&backend_, &model, &system, &messages, false, &Map::new(), &ptx).await });
        loop {
            match tokio::time::timeout(HEARTBEAT, prx.recv()).await {
                Err(_) => {
                    if tx.send(": keep-alive\n\n".into()).await.is_err() {
                        return;
                    }
                }
                Ok(None) => break,
                Ok(Some(Piece::Thinking(_))) => {}
                Ok(Some(piece)) => {
                    let line = match piece {
                        Piece::Error(t) => sse(&json!({"error": t})),
                        Piece::Content(t) => sse(&json!({"token": t})),
                        Piece::Thinking(_) | Piece::Finish(_) | Piece::Note(_) | Piece::Speed(_) => continue,
                    };
                    if tx.send(line).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = tx.send("data: [DONE]\n\n".into()).await;
    });
    Some(stream_response(rx))
}

/// The house layout of an entity description, for the one-field writers of the entity pages; the headings follow the language of `said`
fn entity_layout(kind: &str, said: &str) -> String {
    crate::world_workbench::paste::layout_line(kind, crate::world_workbench::is_russian(said), 0)
}
