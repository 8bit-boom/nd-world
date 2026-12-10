//! the formatting toolbar's uploads (app/main.py api_upload_image / api_upload_media, characters.py's player-reachable pair)
use super::*;

// ── the formatting toolbar's uploads (app/main.py api_upload_image / api_upload_media, characters.py's player-reachable pair) ──

/// The one required `file` part, with a name (no name: Python's 400 / 422)
pub(super) fn toolbar_file(c: &Ctx) -> Option<FilePick> {
    let (_, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    (!pick.filename(c)?.is_empty()).then_some(pick)
}

/// `save_inline_av`: an audio / video file stored as uploaded, (url, kind); Some(None) for another extension
pub(super) fn save_inline_av(c: &mut Ctx, pick: &FilePick) -> Option<Option<(String, &'static str)>> {
    let filename = pick.filename(c)?.to_string();
    let ext = py_suffix_lower(&filename)?;
    let (kind, cap) = if [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"].contains(&ext.as_str()) {
        ("audio", env_bytes("MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?)
    } else if [".mp4", ".m4v", ".ogv", ".mov"].contains(&ext.as_str()) {
        ("video", env_bytes("MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?)
    } else {
        return Some(None);
    };
    if pick.len(c)? as i64 > cap {
        return None;
    }
    let dir = uploads_root(c)?;
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    pick.write_to(c, &dest)?;
    Some(Some((format!("/uploads/{}", dest.file_name()?.to_string_lossy()), kind)))
}

pub(super) fn toolbar_picture(c: &mut Ctx, subdir: &str) -> Option<Response<Body>> {
    let pick = toolbar_file(c)?;
    let url = save_picture(c, &pick, subdir, true)??;
    json_response(&json!({"url": url}))
}

pub(super) fn toolbar_any(c: &mut Ctx, subdir: &str) -> Option<Response<Body>> {
    let pick = toolbar_file(c)?;
    let ext = py_suffix_lower(pick.filename(c)?)?;
    if IMAGE_EXTS.contains(&ext.as_str()) {
        let url = save_picture(c, &pick, subdir, true)??;
        return json_response(&json!({"url": url, "kind": "image"}));
    }
    let (url, kind) = save_inline_av(c, &pick)??;
    json_response(&json!({"url": url, "kind": kind}))
}

pub(super) fn toolbar_image(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_picture(c, "")
}

pub(super) fn toolbar_media(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_any(c, "")
}

pub(super) fn toolbar_pc_image(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_picture(c, "portraits")
}

pub(super) fn toolbar_pc_media(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    toolbar_any(c, "portraits")
}

/// `import_entity_note`: a text file or a picture becomes a note (PDF and HTML, which need pypdf / the HTML converters: Python's)
pub(super) fn entity_note_import(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let e = row(&c.db, "SELECT * FROM entities WHERE id = ?1", ids[0])?;
    let ext = py_suffix_lower(pick.filename(c)?)?;
    let content = if [".png", ".jpg", ".jpeg", ".gif", ".webp"].contains(&ext.as_str()) {
        let url = save_picture(c, &pick, "entity_notes", true)??;
        format!("![{}]({url})", e.get("name").and_then(|v| v.as_str()).unwrap_or(""))
    } else if [".md", ".markdown", ".txt"].contains(&ext.as_str()) {
        if pick.len(c)? as i64 > env_bytes("MAX_NOTE_IMPORT_BYTES", 10 * 1024 * 1024)? {
            return None;
        }
        let tmp;
        let data: &[u8] = match &pick {
            FilePick::Mem(p) => &p.data,
            FilePick::Disk(_) => {
                let t = c.uploads_scratch()?;
                pick.write_to(c, &t)?;
                tmp = std::fs::read(&t).ok()?;
                let _ = std::fs::remove_file(&t);
                &tmp
            }
        };
        // undecodable bytes (errors="replace" may differ in detail): Python's
        strip(std::str::from_utf8(data).ok()?)
    } else if ext == ".pdf" {
        if pick.len(c)? as i64 > env_bytes("MAX_NOTE_IMPORT_BYTES", 10 * 1024 * 1024)? {
            return None;
        }
        let tmp;
        let data: &[u8] = match &pick {
            FilePick::Mem(p) => &p.data,
            FilePick::Disk(_) => {
                let t = c.uploads_scratch()?;
                pick.write_to(c, &t)?;
                tmp = std::fs::read(&t).ok()?;
                let _ = std::fs::remove_file(&t);
                &tmp
            }
        };
        match crate::pdftext::extract(data, None)? {
            Ok(text) => strip(&text),
            Err(()) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Could not extract text from this PDF")),
        }
    } else {
        return None;
    };
    if !content.is_empty() {
        let author = if c.p.user_id > 0 { Sql::Integer(c.p.user_id) } else { Sql::Null };
        orm::insert(&c.db, "entity_notes", &[("entity_id", Sql::Integer(ids[0])), ("author_id", author), ("content", s(&content)),
            ("visible_to_players", Sql::Integer(flag_param(&f, "visible"))), ("content_is_html", Sql::Integer(0))])?;
    }
    redirect(&format!("/entity/{}", ids[0]))
}
