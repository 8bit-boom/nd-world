//! AI attachments: the background audio-job routes (app/routers/ai.py)
use super::*;

// ── AI attachments: the background audio-job routes (app/routers/ai.py) ───────────────────────────────────────

/// `_require_ask_ai_access`: a GM always may; a player only when their active world opted into either AI surface
pub(super) fn require_ask_ai(c: &Ctx) -> Option<()> {
    if c.p.is_gm {
        return Some(());
    }
    let w = c.p.world.as_ref()?;
    let flag = |k: &str| w.get(k).and_then(|v| v.as_i64()).unwrap_or(0) != 0;
    if flag("players_can_ask_ai") || flag("players_can_use_ai_chat") {
        return Some(());
    }
    None
}

/// `_job_to_dict` for an attachment job
pub(super) fn attach_job_dict(j: &Map<String, Value>) -> Value {
    json!({
        "id": j.get("id"), "purpose": j.get("purpose"), "filename": j.get("filename"),
        "status": j.get("status"), "error": j.get("error"),
        "transcript": j.get("transcript"), "attachment_url": j.get("attachment_url"),
        "created_at": crate::edits::py_isoformat_pub(j.get("created_at")),
        "updated_at": crate::edits::py_isoformat_pub(j.get("updated_at")),
    })
}

pub(super) const ATTACH_IMAGE_EXTS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];
pub(super) const ATTACH_DOC_EXTS: [&str; 4] = [".txt", ".md", ".markdown", ".pdf"];

/// `_attachment_kind(ext)`
pub(super) fn attachment_kind(ext: &str) -> Option<&'static str> {
    if ATTACH_IMAGE_EXTS.contains(&ext) { Some("image") } else if ATTACH_DOC_EXTS.contains(&ext) { Some("document") } else if ATTACH_AUDIO_EXTS.contains(&ext) { Some("audio") } else { None }
}

/// `_effective_ai_attachment_bytes(db, kind)`: audio the saved/env audio cap, anything else MAX_AI_ATTACHMENT_BYTES (25 MB)
pub(super) fn attach_cap(c: &Ctx, kind: &str) -> Option<i64> {
    if kind == "audio" { attach_audio_cap(c) } else { env_bytes("MAX_AI_ATTACHMENT_BYTES", 25 * 1024 * 1024) }
}

/// Whether a Studio API key is set (Settings, else the environment): with one, audio is transcribed by Studio - Python's
pub(super) fn studio_key_set(c: &Ctx) -> bool {
    let saved: Option<String> = c.db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten();
    saved.filter(|k| !k.is_empty()).is_some() || std::env::var("UNSLOTH_API_KEY").map_or(false, |k| !k.is_empty())
}

/// `_finish_attachment_upload`: what the picker gets back. A PDF (pypdf; the gateway reads it only without Python) and an audio file with a Studio key (transcription) are Python's.
pub(super) fn attach_finish(c: &Ctx, dest: &std::path::Path, ext: &str, kind: &str, original: &str) -> Option<Response<Body>> {
    let text = match kind {
        "document" => {
            if ext == ".pdf" {
                // pypdf's text (empty when it fails, as `_extract_document_text` returns): only without Python
                crate::pdftext::extract(&std::fs::read(dest).ok()?, None)?.unwrap_or_default()
            } else {
                // read_text(encoding="utf-8", errors="replace") in text mode: newlines translated to \n
                String::from_utf8_lossy(&std::fs::read(dest).ok()?).replace("\r\n", "\n").replace('\r', "\n")
            }
        }
        "audio" => {
            if studio_key_set(c) {
                if !crate::config::python_free() {
                    return None; // Python transcribes it inline
                }
                // the Rust-only image: the page asks POST /api/stt/transcribe-upload for the text next (a long clip does not hold this upload open)
                let url = format!("/uploads/ai_attachments/{}", dest.file_name()?.to_string_lossy());
                return json_response(&json!({"kind": "audio", "url": url, "name": original, "text": "", "needs_transcript": true}));
            }
            String::new()
        }
        _ => String::new(),
    };
    let url = format!("/uploads/ai_attachments/{}", dest.file_name()?.to_string_lossy());
    json_response(&json!({"kind": kind, "url": url, "name": original, "text": text}))
}

/// `POST /api/ai/attachments/upload`
pub(super) fn attach_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let (name, len) = { let part = one_file(c, "file")?; (part.filename.clone(), part.len as i64) };
    if name.is_empty() {
        return None; // the 400 "No file uploaded": Python's
    }
    let ext = py_suffix_lower(&name)?;
    let kind = attachment_kind(&ext)?; // the 400 with the allowed list: Python's
    if len > attach_cap(c, kind)? {
        return None;
    }
    let target = uploads_root(c)?.join("ai_attachments");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&name, &ext)?);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    attach_finish(c, &dest, &ext, kind, &name)
}

/// `POST /api/ai/attachments/upload/chunk`
pub(super) fn attach_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let cap = attach_audio_cap(c)?;
    save_chunk_in(c, "ai_attachments", cap)
}

/// `POST /api/ai/attachments/upload/complete`
pub(super) fn attach_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let name = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let ext = py_suffix_lower(&name)?;
    let kind = attachment_kind(&ext)?;
    let (dir, parts, size) = chunk_parts(c, "ai_attachments", &id, total)?;
    if size as i64 > attach_cap(c, kind)? {
        return None;
    }
    let target = uploads_root(c)?.join("ai_attachments");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&name, &ext)?);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    let answer = attach_finish(c, &dest, &ext, kind, &name)?;
    c.removals.push(dir);
    Some(answer)
}

/// `POST /api/ai/attachments/audio-jobs` (app/routers/ai.py `ai_attachment_audio_job_create`): store the recording and
/// start a durable transcription job (the transcribe-only path: no summarization afterwards)
pub(crate) fn attach_audio_job_create(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let id = attach_audio_job_plan(c, AttachSource::Body)?;
    crate::ai::start_audio_job_pub(id);
    json_response(&json!({"job_id": id}))
}

/// where an attachment audio job's bytes come from: the request's own file part, or the chunks .../chunk assembled
pub(super) enum AttachSource { Body, Chunks }

/// The shared front of the audio-job routes: the ask-AI gate, the world, the file (or the reassembled chunks), the
/// stored recording and the pending job row - the plan's id lands in `plan_job_id`
pub(super) fn attach_audio_job_plan(c: &mut Ctx, src: AttachSource) -> Option<i64> {
    require_ask_ai(c)?;
    let wid = c.world_id()?;
    let filename = match src {
        AttachSource::Body => {
            let part = one_file(c, "file")?;
            let name = part.filename.clone();
            if name.is_empty() {
                return None; // the 400 "No file uploaded": Python's
            }
            name
        }
        // .../complete reassembles the parts uploaded earlier: its own form carries the name, not a file part
        AttachSource::Chunks => {
            let f = c.form()?;
            let name = f.get("filename")?.to_string();
            if name.is_empty() {
                return None; // the 400 "No filename given": Python's
            }
            name
        }
    };
    let ext = py_suffix_lower(&filename)?;
    if !ATTACH_AUDIO_EXTS.contains(&ext.as_str()) {
        return None; // the 400 with the allowed list: Python's
    }
    let uploads = uploads_root(c)?;
    let target = uploads.join("ai_attachments");
    std::fs::create_dir_all(&target).ok()?;
    let (dest, size) = match src {
        AttachSource::Body => {
            let (len, cap) = { let part = one_file(c, "file")?; (part.len, attach_audio_cap(c)?) };
            if len as i64 > cap {
                return None; // the 413: Python's
            }
            let name = unique_upload_filename(&filename, &ext)?;
            let dest = target.join(&name);
            c.created.push(dest.clone());
            let part = one_file(c, "file")?;
            c.upload.as_ref()?.copy_part(part, &dest)?;
            (dest, len as i64)
        }
        AttachSource::Chunks => {
            let f = c.form()?;
            let upload_id = f.get("upload_id")?;
            let total = crate::form::py_int(f.get("total_chunks")?)?;
            let cap = attach_audio_cap(c)?;
            let dir = uploads.join("ai_attachments").join("_chunks").join(upload_id);
            let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
            let mut size = 0i64;
            for part in &parts {
                size += std::fs::metadata(part).ok().filter(|m| m.is_file())?.len() as i64;
            }
            if size > cap || upload_id.is_empty()
                || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || upload_id.len() > 64 || !(1..=2001).contains(&total) {
                return None;
            }
            let name = unique_upload_filename(&filename, &ext)?;
            let dest = target.join(&name);
            c.created.push(dest.clone());
            let mut out = std::fs::File::create(&dest).ok()?;
            for part in &parts {
                std::io::copy(&mut std::fs::File::open(part).ok()?, &mut out).ok()?;
            }
            c.removals.push(dir);
            (dest, size)
        }
    };
    let _ = size;
    let url = format!("/uploads/ai_attachments/{}", dest.file_name()?.to_string_lossy());
    let id = orm::insert(&c.db, "audio_jobs", &[
        ("world_id", Sql::Integer(wid)),
        ("purpose", Sql::Text("attachment".into())),
        ("filename", Sql::Text(filename)),
        ("status", Sql::Text("pending".into())),
        ("created_by_user_id", Sql::Integer(c.p.user_id)),
        ("audio_path", Sql::Text(dest.to_string_lossy().to_string())),
        ("delete_after", Sql::Integer(0)),
        ("attachment_url", Sql::Text(url)),
    ])?;
    Some(id)
}

pub(super) const ATTACH_AUDIO_EXTS: [&str; 9] = [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];

/// `_effective_ai_attachment_bytes(db, "audio")`: the saved AppSettings.max_ai_attachment_mb, else the env default
pub(super) fn attach_audio_cap(c: &Ctx) -> Option<i64> {
    let saved: Option<i64> = c.db.query_row("SELECT max_ai_attachment_mb FROM app_settings LIMIT 1", [], |r| r.get(0)).ok()?;
    match saved.filter(|v| *v > 0) {
        Some(mb) => Some(mb * 1024 * 1024),
        None => env_bytes("MAX_AUDIO_UPLOAD_BYTES", 3 * 1024 * 1024 * 1024),
    }
}

/// `POST /api/ai/attachments/audio-jobs/chunk`: one part of a large recording, capped like the whole file
pub(crate) fn attach_audio_job_chunk(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let f = c.form()?;
    let upload_id = f.get("upload_id")?.to_string();
    let chunk = crate::form::py_int(f.get("chunk_index")?)?;
    if upload_id.is_empty() || upload_id.len() > 64 || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') || !(0..=2000).contains(&chunk) {
        return None;
    }
    let (fname, flen) = { let part = one_file(c, "file")?; (part.filename.clone(), part.len) };
    if fname.is_empty() {
        return None;
    }
    let cap = attach_audio_cap(c)?;
    if flen as i64 > cap {
        return None;
    }
    let dir = uploads_root(c)?.join("ai_attachments").join("_chunks").join(&upload_id);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{chunk:06}.part"));
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

/// `POST /api/sessions/ai/audio-jobs/chunk` (app/routers/sessions.py): one part of a session recording the GM dropped into Sessions; `/complete` reassembles them
pub(crate) fn session_audio_job_chunk(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !(c.p.is_gm || c.can_edit_section("sessions")?) {
        return None;
    }
    let f = c.form()?;
    let upload_id = f.get("upload_id")?.to_string();
    let chunk = crate::form::py_int(f.get("chunk_index")?)?;
    if upload_id.is_empty() || upload_id.len() > 64 || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') || !(0..=2000).contains(&chunk) {
        return None;
    }
    let (fname, flen) = { let part = one_file(c, "file")?; (part.filename.clone(), part.len) };
    if fname.is_empty() {
        return None;
    }
    let cap = match std::env::var("MAX_SESSION_AUDIO_BYTES") {
        Ok(v) => py_int_text(&v).ok()?,
        Err(_) => env_bytes("MAX_AUDIO_UPLOAD_BYTES", 3 * 1024 * 1024 * 1024)?,
    };
    if flen as i64 > cap {
        return None;
    }
    let dir = uploads_root(c)?.join("session_audio").join("_chunks").join(&upload_id);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{chunk:06}.part"));
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

/// `POST /api/ai/attachments/audio-jobs/complete`: reassemble the parts and start the job
pub(crate) fn attach_audio_job_complete(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let id = attach_audio_job_plan(c, AttachSource::Chunks)?;
    crate::ai::start_audio_job_pub(id);
    json_response(&json!({"job_id": id}))
}

/// `GET /api/ai/attachments/audio-jobs/<id>` (app/routers/ai.py): one job of the active world - a player's own only
pub(crate) fn attach_audio_job_status(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let wid = c.world_id()?;
    let sql = if c.p.is_gm {
        "SELECT * FROM audio_jobs WHERE id = ?1 AND world_id = ?2 AND purpose = 'attachment'"
    } else {
        "SELECT * FROM audio_jobs WHERE id = ?1 AND world_id = ?2 AND purpose = 'attachment' AND created_by_user_id = ?3"
    };
    let mut st = c.db.prepare_cached(sql).ok()?;
    let j: Option<Map<String, Value>> = if c.p.is_gm {
        st.query_row(rusqlite::params![ids[0], wid], |r| crate::layout::row_map(r)).ok()
    } else {
        st.query_row(rusqlite::params![ids[0], wid, c.p.user_id], |r| crate::layout::row_map(r)).ok()
    };
    let Some(j) = j else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found")) };
    json_response(&attach_job_dict(&j))
}

/// `GET /api/ai/attachments/audio-jobs`: the recent attachment jobs of the active world (a player's own only)
pub(crate) fn attach_audio_job_list(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    require_ask_ai(c)?;
    let wid = c.world_id()?;
    let sql = if c.p.is_gm {
        "SELECT * FROM audio_jobs WHERE world_id = ?1 AND purpose = 'attachment' ORDER BY created_at DESC, id DESC LIMIT 20"
    } else {
        "SELECT * FROM audio_jobs WHERE world_id = ?1 AND purpose = 'attachment' AND created_by_user_id = ?2 ORDER BY created_at DESC, id DESC LIMIT 20"
    };
    let mut st = c.db.prepare_cached(sql).ok()?;
    let jobs: Vec<Map<String, Value>> = if c.p.is_gm {
        st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?
    } else {
        st.query_map(rusqlite::params![wid, c.p.user_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?
    };
    json_response(&Value::Array(jobs.iter().map(attach_job_dict).collect()))
}

/// `GET /api/ai/attachments/audio-jobs` (the recent-jobs list) routed through the Ctx machinery
pub(super) fn attach_list_get(c: &mut Ctx, _slug: &str) -> Option<Response<Body>> {
    attach_audio_job_list(c, &[])
}

/// `GET /api/ai/attachments/audio-jobs/<id>` through the Ctx machinery (the id carried in the slug slot)
pub(super) fn attach_status_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let id: i64 = slug.parse().ok()?;
    attach_audio_job_status(c, &[id])
}

/// `POST /maps/schematic/new` (app/main.py `schematic_new`): a fresh canvas - the name's slug (uniquified -2, -3, ...),
/// the canvas bounds 100..=20000, the row inserted, a redirect to the editor. Player-safe; the Form coercions (an int
/// field given text, a missing required name) are Python's 422s - forwarded
pub(super) fn schematic_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    let name = f.get("name")?.to_string();
    let description = f.get("description").unwrap_or("").to_string();
    let py_int_form = |v: Option<&str>, default: i64| -> Option<i64> {
        match v {
            None => Some(default),
            Some(t) => {
                if t.is_empty() { return None; } // FastAPI's Form: "" for int is its 422
                crate::form::py_int(t)
            }
        }
    };
    let width = py_int_form(f.get("canvas_width"), 2000)?;
    let height = py_int_form(f.get("canvas_height"), 1500)?;
    let bg = f.get("canvas_bg").unwrap_or("dark").to_string();
    if bg.chars().any(|ch| !ch.is_ascii()) {
        return None;
    }
    // a name in another script is transliterated for the URL slug; one with no ASCII form (CJK, Arabic) gets "schematic"
    let slug = py_slug(&crate::textfold::ascii_fold(&name), 256)?;
    let slug = if slug.is_empty() { "schematic".to_string() } else { slug };
    if !(100..=20000).contains(&width) || !(100..=20000).contains(&height) {
        return None; // the 400 "Canvas width/height must be between 100 and 20000": Python's
    }
    let mut unique = slug.clone();
    let mut i = 2;
    loop {
        let taken: bool = c.db.query_row("SELECT 1 FROM schematics WHERE slug = ?1", [&unique], |r| r.get::<_, i64>(0)).map(|_| true).unwrap_or(false);
        if !taken {
            break;
        }
        unique = format!("{slug}-{i}");
        i += 1;
    }
    let id = orm::insert(&c.db, "schematics", &[
        ("world_id", Sql::Integer(wid)),
        ("name", s(&name)),
        ("slug", s(&unique)),
        ("description", if description.is_empty() { Sql::Null } else { s(&description) }),
        ("is_html", Sql::Integer(0)),
        ("canvas_width", Sql::Integer(width)),
        ("canvas_height", Sql::Integer(height)),
        ("canvas_bg", s(&bg)),
        ("elements_json", s("[]")),
        ("folder", { let fo = crate::map_folders::norm(f.get("folder").unwrap_or("")); if fo.is_empty() { Sql::Null } else { s(&fo) } }),
    ])?;
    let _ = id;
    redirect(&format!("/maps/schematic/{unique}"))
}

/// `POST /worlds/<id>/import` (app/main.py `world_import`): a world JSON export's entities restored - the embedded
/// data-URI image written back under a fresh uploads name, each entity upserted by (name, kind) with EVERY field set
/// outright (a restore reproduces the backup exactly), the redirect counting created and updated.
pub(super) fn world_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = ids[0];
    // the world row itself (any world - this is a GM restore route, no active-world scoping)
    let Some(w) = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid) else {
        return Some(crate::idpages::refusal(404));
    };
    let slug = w.get("slug").and_then(|v| v.as_str())?.to_string();
    if !slug.is_ascii() {
        return None; // the redirect's percent-encoding of a non-ASCII slug: Python's
    }
    let part = one_file(c, "file")?;
    if part.filename.is_empty() {
        return None; // FastAPI's 422 for a missing required file: Python's
    }
    // the file's bytes: json.loads decides
    let scratch = c.uploads_scratch()?;
    c.upload.as_ref()?.copy_part(part, &scratch)?;
    let bytes = std::fs::read(&scratch).ok()?;
    let _ = std::fs::remove_file(&scratch);
    if !crate::edits::plain_numbers(&bytes) {
        return None; // a body json.loads reads differently (NaN, ...): Python's
    }
    let data: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid JSON file")),
    };
    let entities = match data.get("entities") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        _ => return None, // a non-list entities: Python's iteration failure
    };
    let uploads = cfg_uploads(c)?;
    let mut created: i64 = 0;
    let mut updated: i64 = 0;
    for item in &entities {
        let Some(o) = item.as_object() else { continue };
        let name = o.get("name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let kind = o.get("kind").and_then(|v| v.as_str()).unwrap_or("note").to_string();
        if name.is_empty() {
            continue;
        }
        // the embedded image: a data URI written back under a fresh uploads name
        let mut image_url = match o.get("image_url") {
            Some(Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        if let Some(Value::String(img)) = o.get("image_data") {
            if img.starts_with("data:image/") {
                let Some((header, b64)) = img.split_once(',') else { return None };
                let ext_part = header.split('/').nth(1)?.split(';').next()?;
                let ext = if ext_part.starts_with('.') { ext_part.to_string() } else { format!(".{ext_part}") };
                let ext = if ALLOWED_UPLOAD_EXTS.contains(&ext.as_str()) { ext } else { ".jpg".to_string() };
                let bytes = {
                    use base64::Engine;
                    base64::engine::general_purpose::STANDARD.decode(b64).ok()  // a bad payload: Python's 500
                }?;
                let filename = unique_upload_filename(&name, &ext)?;
                std::fs::write(uploads.join(&filename), &bytes).ok()?;
                c.created.push(uploads.join(&filename));
                image_url = Some(format!("/uploads/{filename}"));
            }
        }
        let template_id = resolve_entity_template(c, wid, o);
        let custom_fields = match o.get("custom_fields_json") {
            Some(v @ Value::Object(_)) => v.clone(),
            _ => json!({}),
        };
        let cf_text = nd_render::py_dumps(&custom_fields);
        let visible = crate::edits::py_truthy_pub(o.get("visible_to_players").or(Some(&json!(true))));
        let col = |k: &str| -> Option<Sql> {
            match o.get(k) {
                None | Some(Value::Null) => Some(Sql::Null),
                Some(Value::String(s)) => Some(Sql::Text(s.clone())),
                _ => None, // a list / dict in a passthrough column: Python dies at commit - declined
            }
        };
        let existing: Option<i64> = db_query_one(&c.db,
            "SELECT id FROM entities WHERE name = ?1 AND kind = ?2 AND world_id = ?3 ORDER BY id LIMIT 1", &[&name, &kind, &wid])?;
        use rusqlite::types::Value as Sql;
        if let Some(id) = existing {
            let subtype = col("subtype")?;
            let folder = col("folder")?;
            let tags = col("tags")?;
            let summary = col("summary")?;
            let body = col("body")?;
            crate::orm::update(&c.db, "entities", id, &[
                ("subtype", subtype), ("folder", folder), ("tags", tags),
                ("summary", summary), ("body", body),
                ("image_url", image_url.clone().map_or(Sql::Null, Sql::Text)),
                ("visible_to_players", Sql::Integer(visible as i64)),
                ("template_id", template_id.map_or(Sql::Null, Sql::Integer)),
                ("custom_fields_json", Sql::Text(cf_text)),
            ])?;
            updated += 1;
        } else {
            let subtype = col("subtype")?;
            let folder = col("folder")?;
            let tags = col("tags")?;
            let summary = col("summary")?;
            let body = col("body")?;
            crate::orm::insert(&c.db, "entities", &[
                ("world_id", Sql::Integer(wid)),
                ("name", Sql::Text(name)),
                ("kind", Sql::Text(kind)),
                ("subtype", subtype), ("folder", folder), ("tags", tags),
                ("summary", summary), ("body", body),
                ("image_url", image_url.map_or(Sql::Null, Sql::Text)),
                ("visible_to_players", Sql::Integer(visible as i64)),
                ("template_id", template_id.map_or(Sql::Null, Sql::Integer)),
                ("custom_fields_json", Sql::Text(cf_text)),
            ])?;
            created += 1;
        }
    }
    redirect(&format!("/export?w={slug}&imported={created}&updated={updated}"))
}

pub(super) const ALLOWED_UPLOAD_EXTS: [&str; 6] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];

pub(super) fn cfg_uploads(c: &Ctx) -> Option<std::path::PathBuf> {
    Some(c.cfg.db_path.parent()?.join("uploads"))
}

pub(super) fn db_query_one(db: &rusqlite::Connection, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Option<Option<i64>> {
    let mut st = db.prepare_cached(sql).ok()?;
    st.query_row(params, |r| r.get::<_, i64>(0)).ok().map(Some).or(Some(None))
}

/// `_resolve_entity_template` (importer.py), on a Ctx
pub(super) fn resolve_entity_template(c: &Ctx, wid: i64, ent: &Map<String, Value>) -> Option<i64> {
    match ent.get("template_id") {
        Some(Value::Number(n)) if n.as_i64().is_some() => return Some(n.as_i64().unwrap()),
        Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => return s.parse().ok(),
        _ => {}
    }
    if let Some(slug) = ent.get("template_slug").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        let id: Option<i64> = c.db.query_row("SELECT id FROM entity_templates WHERE slug = ?1", [slug], |r| r.get(0)).ok();
        if let Some(id) = id {
            return Some(id);
        }
    }
    if let Some(nm) = ent.get("template").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        // compared lower-cased in any script (SQL lower() only folds ASCII)
        let want = nm.to_lowercase();
        if let Ok(mut st) = c.db.prepare("SELECT id, name FROM entity_templates WHERE (world_id IS NULL OR world_id = ?1) ORDER BY id") {
            let rows = st.query_map(rusqlite::params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok()?.flatten().collect::<Vec<_>>();
            if let Some((id, _)) = rows.into_iter().find(|(_, n)| n.as_deref().map(str::to_lowercase).as_deref() == Some(want.as_str())) {
                return Some(id);
            }
        }
    }
    None
}

/// `GET /api/characters/<id>/hub/companions` (app/routers/character_hub.py `hub_companions`): the companions and the
/// kind list (the hub_pc gate as hub.rs applies it)
pub(crate) fn hub_companions(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    match hub_pc_row(c, ids[0])? {
        Err(()) => Some(crate::idpages::refusal(404)),
        Ok(_) => {
            // hub_companions_json returns {"companions": [...]} (the panel's shape) - this route lists them bare
            let list = hub_companions_json(c, ids[0])?.get("companions").cloned().unwrap_or(Value::Array(vec![]));
            crate::edits::json_response(&json!({
                "companions": list,
                "kinds": ["familiar", "hireling", "mount", "vehicle", "other"],
            }))
        }
    }
}

/// `_hub_pc` for a GET: the owning player, or a global GM looking in; anyone else - or no such row - Python's 404,
/// answered here (Result's Err is that 404; None declines)
pub(super) fn hub_pc_row(c: &Ctx, id: i64) -> Option<Result<Map<String, Value>, ()>> {
    let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) else {
        return Some(Err(()));
    };
    let is_owner = pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id);
    if !(is_owner || c.p.is_gm) {
        return Some(Err(()));
    }
    let wid = pc.get("world_id")?.as_i64()?;
    if !c.p.is_gm && c.db.query_row("SELECT 1 FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, c.p.user_id], |_| Ok(())).is_err() {
        return Some(Err(()));
    }
    Some(Ok(pc))
}

/// `_live_audio_files` (app/routers/sessions.py): the saved raw segment paths; an unreadable list is "nothing saved"
pub(crate) fn live_audio_files(gs: &Map<String, Value>) -> Option<Vec<String>> {
    let raw = gs.get("live_audio_files_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => {
            let mut out = vec![];
            for p in a {
                match p {
                    Value::String(t) => out.push(t.clone()),
                    Value::Number(n) if n.as_i64().is_some() => out.push(n.as_i64().unwrap().to_string()),
                    Value::Bool(b) => out.push(if b { "True".into() } else { "False".into() }),
                    Value::Null => out.push("None".into()),
                    _ => return None, // str() of a list / dict: Python's repr
                }
            }
            Some(out)
        }
        Ok(_) => Some(vec![]),
        Err(_) => Some(vec![]), // tolerant of corrupt JSON, as Python is
    }
}

/// `_require_view_section` for a session's world (app/routers/sessions.py): Some(None) = allowed, Some(Some(answer)) = Python's 404 / 403,
/// None = this port cannot judge it. Judged by the membership of the RECORD'S world (not the active one): a non-member 404s, a member whose
/// level on the sessions section is "none" 403s.
pub(crate) fn session_view_gate(db: &Connection, p: &crate::layout::PageCtx, wid: i64) -> Option<Option<Response<Body>>> {
    if p.is_gm {
        return Some(None);
    }
    let role: Option<String> = db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, p.user_id], |r| r.get(0)).ok();
    let Some(role) = role else {
        return Some(Some(crate::idpages::refusal(404)));
    };
    let role = if role == "assistant" || role == "owner" { "assistant" } else { "player" };
    let world = db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()?;
    let level = nd_perm::sections::section_level(false, Some(role), world.get("section_access_json").and_then(|v| v.as_str()),
        world.get("custom_kinds_json").and_then(|v| v.as_str()), "sessions")?;
    if level == "none" {
        return Some(Some(crate::idpages::refusal(403)));
    }
    Some(None)
}

/// `GET /api/sessions/<id>/live-audio` (app/routers/sessions.py `api_live_audio_list`): the raw recording's segments and
/// their total size on disk; the sessions read gate as row_world_visible applies it
pub(crate) fn live_audio_list(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let Some(gs) = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", ids[0]) else {
        return Some(crate::idpages::refusal(404));
    };
    let wid = gs.get("world_id")?.as_i64()?;
    if let Some(r) = session_view_gate(&c.db, &c.p, wid)? {
        return Some(r);
    }
    let files = live_audio_files(&gs)?;
    let uploads = c.cfg.db_path.parent()?.join("uploads");
    let mut total: i64 = 0;
    for rel in &files {
        if let Ok(md) = std::fs::metadata(uploads.join(rel)) {
            total += md.len() as i64;
        }
    }
    crate::edits::json_response(&json!({"files": files, "count": files.len(), "total_bytes": total}))
}

/// `GET /api/sessions/<id>/live-audio` / `GET /api/characters/<id>/hub/companions` through the Ctx machinery
pub(super) fn live_audio_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let id: i64 = slug.parse().ok()?;
    live_audio_list(c, &[id])
}

/// `GET /api/characters/<id>/hub/companions` through the Ctx machinery
pub(super) fn companions_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let id: i64 = slug.parse().ok()?;
    hub_companions(c, &[id])
}
