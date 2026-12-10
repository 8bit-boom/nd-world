//! character share links (app/routers/character_share.py)
use super::*;

// ── character share links (app/routers/character_share.py) ──

/// `_manageable`: the character id, when the caller owns it or is a GM (anything else is Python's 401 / 404)
pub(super) fn share_target(c: &Ctx, id: &str) -> Option<i64> {
    let id: i64 = id.parse().ok()?;
    let pc = row(&c.db, "SELECT owner_user_id FROM player_characters WHERE id = ?1", id)?;
    (c.p.is_gm || pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)).then_some(id)
}

pub(super) fn share_revoke_all(c: &Ctx, id: i64) -> Option<()> {
    c.db.execute("UPDATE character_shares SET revoked = 1 WHERE character_id = ?1", [id]).ok().map(|_| ())
}

pub(super) fn share_make(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    let id = share_target(c, id)?;
    // `request.base_url` as uvicorn reads it (the Host as sent, the scheme from a trusted proxy's X-Forwarded-Proto)
    let base = crate::auth::base_url(c.cfg, c.headers)?;
    let host_ok = c.headers.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(|h| !h.is_empty() && h.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.:[]".contains(&b)));
    if !host_ok {
        return None;
    }
    let world: i64 = c.db.query_row("SELECT world_id FROM player_characters WHERE id = ?1", [id], |r| r.get(0)).ok()?;
    share_revoke_all(c, id)?;
    use base64::Engine;
    use rand::RngCore;
    let mut raw = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut raw);
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
    orm::insert(&c.db, "character_shares", &[("world_id", Sql::Integer(world)), ("character_id", Sql::Integer(id)), ("token", s(&token))])?;
    json_response(&json!({"active": true, "url": format!("{}/share/{token}", base.trim_end_matches('/'))}))
}

pub(super) fn share_revoke(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    let id = share_target(c, id)?;
    share_revoke_all(c, id)?;
    json_response(&json!({"active": false, "url": ""}))
}

/// `media_upload`: a dropped picture (kept on the session) or audio file (added to the audio library and attached); a video, which
/// goes through ffmpeg, is Python's
pub(super) fn sm_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return None;
    }
    sm_ingest(c, ids, gs, &f, &filename, SmSource::Pick(pick))
}

/// Where a session-media file comes from: the request's own file part, or the parts of a chunked upload
pub(super) enum SmSource {
    Pick(FilePick),
    Chunks(Vec<std::path::PathBuf>, u64),
}

/// The tail of `media_upload` / `media_upload_complete`: decide the kind, check the room, write the file, add the item
pub(super) fn sm_ingest(c: &mut Ctx, ids: &[i64], gs: Map<String, Value>, f: &Form, filename: &str, source: SmSource) -> Option<Response<Body>> {
    let wid = gs.get("world_id")?.as_i64()?;
    let filename = filename.to_string();
    let ext = py_suffix_lower(&filename)?;
    let mut candidates = vec![];
    if IMAGE_EXTS.contains(&ext.as_str()) {
        candidates.push("image");
    }
    if [".mp4", ".m4v", ".webm", ".ogv", ".mov", ".mkv", ".avi", ".ts", ".wmv", ".flv", ".mpg", ".mpeg"].contains(&ext.as_str()) {
        candidates.push("video");
    }
    if AUDIO_EXTS.contains(&ext.as_str()) {
        candidates.push("audio");
    }
    let hint = strip(f.get("kind").unwrap_or("")).to_lowercase();
    let kind = *candidates.iter().find(|k| **k == hint).or(candidates.first())?;
    if kind == "video" {
        return None;
    }
    if (sm_clip_ids(&gs)?.len() + sm_items(&gs)?.len()) as i64 >= sm_limit(c)? {
        return None;
    }
    let cap = if kind == "image" {
        gallery_cap(c)?
    } else {
        let n: i64 = c.db.query_row("SELECT COUNT(*) FROM audio_clips WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
        if n >= 300 {
            return None;
        }
        upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?
    };
    let size = match &source {
        SmSource::Pick(pick) => pick.len(c)? as i64,
        SmSource::Chunks(_, size) => *size as i64,
    };
    if size > cap {
        return None;
    }
    let folder = if kind == "image" { "gallery" } else { "audio" };
    let dir = uploads_root(c)?.join(folder);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    match &source {
        SmSource::Pick(pick) => pick.write_to(c, &dest)?,
        SmSource::Chunks(parts, _) => reassemble(parts, &dest)?,
    }
    let label = strip(f.get("name").unwrap_or(""));
    let (stem, _) = py_path_parts(&filename)?;
    let visible = ["1", "true", "on", "yes"].contains(&strip(f.get("visible_to_players").unwrap_or("")).to_lowercase().as_str());
    let item = if kind == "image" {
        let url = finalize_picture(c, &dest, "gallery")?;
        let caption = take_chars(if label.is_empty() { &stem } else { &label }, 120);
        let uid = format!("{:010x}", rand::random::<u64>() & 0xff_ffff_ffff);
        let mut items = sm_items(&gs)?;
        let mut m = Map::new();
        m.insert("uid".into(), json!(uid));
        m.insert("kind".into(), json!("image"));
        m.insert("url".into(), json!(url));
        m.insert("caption".into(), json!(caption));
        m.insert("visible".into(), json!(visible));
        m.insert("own".into(), json!(true));
        items.push(m);
        sm_store_media(c, ids[0], &items)?;
        json!({"uid": uid, "url": url, "caption": caption, "visible_to_players": visible, "own": true})
    } else {
        let name = [take_chars(&label, 256), take_chars(&stem, 256)].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| "Session audio".into());
        let title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let desc = take_chars(&format!("Session audio for {title}"), 512);
        let url = format!("/uploads/audio/{}", dest.file_name()?.to_string_lossy());
        let cid = orm::insert(&c.db, "audio_clips", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("description", s(&desc)),
            ("file_url", s(&url)), ("visible_to_players", Sql::Integer(visible as i64))])?;
        let clip = row(&c.db, "SELECT * FROM audio_clips WHERE id = ?1", cid)?;
        let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", ids[0])?;
        sm_attach_audio(c, &gs, &clip, None)?;
        sm_audio_dict(&clip)
    };
    let Value::Object(mut out) = sm_panel_value(c, ids[0])? else { return None };
    out.insert("kind".into(), json!(kind));
    out.insert("item".into(), item);
    json_response(&Value::Object(out))
}

/// `media_upload_chunk`: one part of a large file, stashed under <uploads>/session_media/_chunks
pub(super) fn sm_chunk(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    sm_session(c, ids[0])?;
    let gallery = gallery_cap(c)?;
    let video = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let audio = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    let cap = (128 * 1024 * 1024).min(gallery.max(video).max(audio));
    save_chunk_in(c, "session_media", cap)
}

/// `media_upload_complete`: the chunks put together and added as `media_upload` would add the file
pub(super) fn sm_complete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = sm_session(c, ids[0])?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let (dir, parts, size) = chunk_parts(c, "session_media", &id, total)?;
    let answer = sm_ingest(c, ids, gs, &f, &filename, SmSource::Chunks(parts, size))?;
    c.removals.push(dir);
    Some(answer)
}
