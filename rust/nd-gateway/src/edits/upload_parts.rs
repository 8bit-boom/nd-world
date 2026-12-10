//! uploads: chunked parts, reassembly, direct uploads (app/uploads.py, audio.py, video.py, pages.py)
use super::*;

// ── uploads: chunked parts, reassembly, direct uploads (app/uploads.py, audio.py, video.py, pages.py) ──

/// `effective_upload_bytes(settings.<col>, int(os.environ.get(env, default)))`
pub(super) fn upload_cap(c: &Ctx, col: &str, env: &str, default: i64) -> Option<i64> {
    let saved: Option<i64> = c.db.query_row(&format!("SELECT {col} FROM app_settings LIMIT 1"), [], |r| r.get(0)).ok()?;
    match saved.filter(|v| *v > 0) {
        Some(mb) => Some(mb * 1024 * 1024),
        None => env_bytes(env, default),
    }
}

/// `int(os.environ.get(env, default))`
pub(super) fn env_bytes(env: &str, default: i64) -> Option<i64> {
    match std::env::var(env) {
        Ok(v) => py_int_text(&v).ok(),
        Err(_) => Some(default),
    }
}

/// `Path(filename)`'s (stem, suffix) for a plain file name (one with a "/", or Python's own idea of other paths: None)
pub(super) fn py_path_parts(filename: &str) -> Option<(String, String)> {
    if filename.contains('/') || filename.contains('\0') {
        return None;
    }
    match filename.rfind('.') {
        Some(i) if i > 0 && i < filename.len() - 1 => Some((filename[..i].to_string(), filename[i..].to_string())),
        _ => Some((filename.to_string(), String::new())),
    }
}

/// `Path(filename).suffix.lower()` (a non-ASCII suffix: Python's lower())
pub(super) fn py_suffix_lower(filename: &str) -> Option<String> {
    let (_, ext) = py_path_parts(filename)?;
    ext.is_ascii().then(|| ext.to_ascii_lowercase())
}

/// `unique_upload_filename(original, ext)`: "<12 hex>-<slug><ext>", or "<32 hex><ext>" when the name has nothing to slugify
pub(super) fn unique_upload_filename(original: &str, ext: &str) -> Option<String> {
    let (stem, _) = py_path_parts(original)?;
    if stem.chars().any(|ch| matches!(ch, '\u{212a}' | '\u{130}' | '\u{17f}' | '\u{1e9e}')) {
        return None; // lower() turns these into ASCII letters (Kelvin sign, dotted I, ...): Python's
    }
    let mut slug = String::new();
    let mut dash = false;
    for ch in stem.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let slug: String = slug.trim_matches('-').chars().take(60).collect();
    let hex = format!("{:032x}", rand::random::<u128>());
    Some(if slug.is_empty() { format!("{hex}{ext}") } else { format!("{}-{slug}{ext}", &hex[..12]) })
}

/// A required `int = Form(...)`: plain digits (pydantic's own reading of other text, and an empty value's 422: Python's)
pub(super) fn form_int_required(f: &Form, k: &str) -> Option<i64> {
    py_int(f.get(k).filter(|v| !v.is_empty())?)
}

/// `sweep_stale_chunk_sessions(root)`: chunk folders untouched for a day go
pub(super) fn sweep_chunks(root: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let cutoff = SystemTime::now() - std::time::Duration::from_secs(24 * 60 * 60);
    for e in rd.flatten() {
        if let Ok(m) = e.metadata() {
            if m.is_dir() && m.modified().map_or(false, |t| t < cutoff) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

pub(super) fn chunk_id_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The one file part named `field` (more than one, or none: Python's)
pub(super) fn one_file<'a>(c: &'a Ctx, field: &str) -> Option<&'a crate::uploads::FileRef> {
    let up = c.upload.as_ref()?;
    let mut it = up.files.iter().filter(|p| p.name == field);
    let first = it.next()?;
    (it.next().is_none() && !up.form.has(field)).then_some(first)
}

/// `save_upload_chunk`: one part of a large file, stashed under <uploads>/<folder>/_chunks/<upload_id>/<index>.part
pub(super) fn save_chunk(c: &mut Ctx, lib: &Lib, folder: &str, cap: i64) -> Option<Response<Body>> {
    lib_editor(c, lib)?;
    save_chunk_in(c, folder, cap)
}

/// The chunk store itself, once the caller is judged allowed
pub(super) fn save_chunk_in(c: &mut Ctx, folder: &str, cap: i64) -> Option<Response<Body>> {
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let index = form_int_required(&f, "chunk_index")?;
    if !chunk_id_ok(&id) || !(0..=2000).contains(&index) {
        return None;
    }
    if one_file(c, "file")?.len as i64 > cap {
        return None; // the 413: Python's
    }
    let root = uploads_root(c)?.join(folder).join("_chunks");
    let dir = root.join(&id);
    if index == 0 && !dir.exists() {
        sweep_chunks(&root);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{index:06}.part"));
    if !dest.exists() {
        c.created.push(dest.clone());
    }
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

pub(super) fn audio_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    save_chunk(c, &AUDIO, "audio", cap)
}

pub(super) fn video_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    save_chunk(c, &VIDEO, "video", cap)
}

pub(super) fn pages_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = env_bytes("MAX_PAGE_UPLOAD_BYTES", 50 * 1024 * 1024)?;
    save_chunk(c, &PAGES, "pages", cap)
}

/// The parts of a chunked upload, all present, and their total size (`verify_upload_chunks_present`)
pub(super) fn chunk_parts(c: &Ctx, folder: &str, id: &str, total: i64) -> Option<(std::path::PathBuf, Vec<std::path::PathBuf>, u64)> {
    if !chunk_id_ok(id) || !(1..=2001).contains(&total) {
        return None;
    }
    let dir = uploads_root(c)?.join(folder).join("_chunks").join(id);
    let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
    let mut size = 0;
    for p in &parts {
        let m = std::fs::metadata(p).ok().filter(|m| m.is_file())?; // a missing part: the 400, Python's
        size += m.len();
    }
    Some((dir, parts, size))
}

/// Concatenate the parts into `dest`
pub(super) fn reassemble(parts: &[std::path::PathBuf], dest: &std::path::Path) -> Option<()> {
    let mut out = std::fs::File::create(dest).ok()?;
    for p in parts {
        let mut src = std::fs::File::open(p).ok()?;
        std::io::copy(&mut src, &mut out).ok()?;
    }
    Some(())
}

/// Shared by the library uploads: the album a form names ("" / not digits = none; another world's: Python's 404)
pub(super) fn form_album(c: &Ctx, lib: &Lib, wid: i64, f: &Form) -> Option<Option<i64>> {
    match digit_field(f.get("album_id").unwrap_or("")).ok()? {
        Some(aid) => Some(Some(lib_album(c, lib, wid, aid)?.get("id")?.as_i64()?)),
        None => Some(None),
    }
}

/// Count of a world's items in a library table
pub(super) fn world_count(c: &Ctx, table: &str, wid: i64) -> Option<i64> {
    c.db.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE world_id = ?1"), [wid], |r| r.get(0)).ok()
}

/// The name a new clip / page gets: the form's, else the file's stem, else `fallback`
pub(super) fn item_name(f: &Form, filename: &str, fallback: &str) -> Option<String> {
    let n = take_chars(&strip(f.get("name").unwrap_or("")), 256);
    if !n.is_empty() {
        return Some(n);
    }
    let stem = take_chars(&py_path_parts(filename)?.0, 256);
    Some(if stem.is_empty() { fallback.to_string() } else { stem })
}

pub(super) const AUDIO_EXTS: [&str; 9] = [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];
pub(super) const PAGE_EXTS: [&str; 2] = [".html", ".htm"];

/// Write a new library item from a finished file at `dest` (already in place under <uploads>/<folder>)
pub(super) fn add_library_item(c: &mut Ctx, lib: &Lib, wid: i64, f: &Form, filename: &str, file_name: &str, album: Option<i64>, with_entity: bool) -> Option<()> {
    add_library_item_with(c, lib, wid, f, filename, file_name, album, with_entity, vec![])
}

/// `add_library_item` with more columns (a video's poster)
pub(super) fn add_library_item_with(c: &mut Ctx, lib: &Lib, wid: i64, f: &Form, filename: &str, file_name: &str, album: Option<i64>, with_entity: bool, extra: Vec<(&str, Sql)>) -> Option<()> {
    let fallback = if lib.sheets { "Untitled page" } else { "Untitled clip" };
    let mut cols: Vec<(&str, Sql)> = vec![
        ("world_id", Sql::Integer(wid)),
        ("name", s(&item_name(f, filename, fallback)?)),
        ("description", s(&take_chars(&strip(f.get("description").unwrap_or("")), 512))),
        ("file_url", s(&format!("/uploads/{}/{file_name}", lib.section))),
        ("visible_to_players", Sql::Integer(flag_param(f, "visible_to_players"))),
        ("album_id", album.map_or(Sql::Null, Sql::Integer)),
    ];
    cols.extend(extra);
    if lib.sheets {
        cols.push(("is_character_sheet_template", Sql::Integer(flag_param(f, "is_character_sheet_template"))));
        cols.push(("is_setting_intro", Sql::Integer(flag_param(f, "is_setting_intro"))));
    }
    if with_entity {
        let ent = match digit_field(f.get("entity_id").unwrap_or("")).ok()? {
            Some(eid) => {
                let w: Option<i64> = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [eid], |r| r.get(0)).ok().flatten();
                if w == Some(wid) { Sql::Integer(eid) } else { Sql::Null }
            }
            None => Sql::Null,
        };
        cols.push(("entity_id", ent));
    }
    orm::insert(&c.db, lib.items, &cols)?;
    Some(())
}

/// The audio / pages `complete` routes: reassemble a chunked upload into the library
pub(super) fn library_complete(c: &mut Ctx, lib: &Lib, exts: &[&str], max_items: i64, cap: i64) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let ext = py_suffix_lower(&filename)?;
    if !exts.contains(&ext.as_str()) || world_count(c, lib.items, wid)? >= max_items {
        return None;
    }
    let (dir, parts, size) = chunk_parts(c, lib.section, &id, total)?;
    if size as i64 > cap {
        return None; // the 413 (and its clean-up): Python's
    }
    let album = form_album(c, lib, wid, &f)?;
    let target = uploads_root(c)?.join(lib.section);
    std::fs::create_dir_all(&target).ok()?;
    let name = unique_upload_filename(&filename, &ext)?;
    let dest = target.join(&name);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    add_library_item(c, lib, wid, &f, &filename, &name, album, false)?;
    c.removals.push(dir);
    json_response(&json!({"ok": true}))
}

pub(super) fn audio_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    library_complete(c, &AUDIO, &AUDIO_EXTS, 300, cap)
}

pub(super) fn pages_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = env_bytes("MAX_PAGE_UPLOAD_BYTES", 50 * 1024 * 1024)?;
    library_complete(c, &PAGES, &PAGE_EXTS, 200, cap)
}

/// The audio / pages direct uploads (one request, the file in it)
pub(super) fn library_upload(c: &mut Ctx, lib: &Lib, exts: &[&str], max_items: i64, cap: i64, with_entity: bool) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    if world_count(c, lib.items, wid)? >= max_items {
        return None;
    }
    let part = one_file(c, "file")?;
    if part.filename.is_empty() || part.len as i64 > cap {
        return None;
    }
    let filename = part.filename.clone();
    let ext = py_suffix_lower(&filename)?;
    if !exts.contains(&ext.as_str()) {
        return None;
    }
    let album = form_album(c, lib, wid, &f)?;
    let target = uploads_root(c)?.join(lib.section);
    std::fs::create_dir_all(&target).ok()?;
    let name = unique_upload_filename(&filename, &ext)?;
    let dest = target.join(&name);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    add_library_item(c, lib, wid, &f, &filename, &name, album, with_entity)?;
    match album {
        Some(a) => redirect(&format!("{}/albums/{a}", lib.base)),
        None => redirect(lib.base),
    }
}

pub(super) fn audio_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    library_upload(c, &AUDIO, &AUDIO_EXTS, 300, cap, true)
}

pub(super) fn pages_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = env_bytes("MAX_PAGE_UPLOAD_BYTES", 50 * 1024 * 1024)?;
    library_upload(c, &PAGES, &PAGE_EXTS, 200, cap, false)
}

// ── video uploads: the conversion ladder and the poster, with the same ffmpeg commands Python runs (app/routers/video.py) ─────

pub(super) const VIDEO_NATIVE_EXTS: [&str; 5] = [".mp4", ".m4v", ".webm", ".ogv", ".mov"];
pub(super) const VIDEO_CONVERTIBLE_EXTS: [&str; 7] = [".mkv", ".avi", ".ts", ".wmv", ".flv", ".mpg", ".mpeg"];

pub(super) fn video_ext_ok(ext: &str) -> bool {
    VIDEO_NATIVE_EXTS.contains(&ext) || VIDEO_CONVERTIBLE_EXTS.contains(&ext)
}

pub(super) fn ffmpeg_ok(args: &[std::ffi::OsString], out: &std::path::Path) -> bool {
    let status = std::process::Command::new("ffmpeg").args(args)
        .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    let good = matches!(status, Ok(st) if st.success()) && std::fs::metadata(out).map_or(false, |m| m.is_file() && m.len() > 0);
    if !good {
        let _ = std::fs::remove_file(out);
    }
    good
}

pub(super) fn os(v: &[&str]) -> Vec<std::ffi::OsString> {
    v.iter().map(std::ffi::OsString::from).collect()
}

/// `_convert_video`: the opt-in AV1 / Opus copy "<stem>-av1.webm" (None on any failure: the original stays)
pub(super) fn video_convert_av1(src: &std::path::Path, dir: &std::path::Path, max_height: Option<i64>, bitrate: Option<i64>) -> Option<std::path::PathBuf> {
    let out = dir.join(format!("{}-av1.webm", src.file_stem()?.to_string_lossy()));
    let kbps = bitrate.filter(|b| *b > 0).unwrap_or(2000);
    let mut a = os(&["-y", "-i"]);
    a.push(src.into());
    a.extend(os(&["-c:v", "libsvtav1", "-b:v", &format!("{kbps}k")]));
    if let Some(h) = max_height.filter(|h| *h > 0) {
        a.extend(os(&["-vf", &format!("scale=-2:min(ih\\,{h})")]));
    }
    a.extend(os(&["-c:a", "libopus", "-b:a", "128k"]));
    a.push(out.clone().into());
    ffmpeg_ok(&a, &out).then_some(out)
}

/// `_remux_or_transcode`: MKV / AVI / TS ... into a playable MP4 beside it (a lossless remux, else an H.264 / AAC transcode)
pub(super) fn video_remux_or_transcode(src: &std::path::Path) -> Option<std::path::PathBuf> {
    let out = src.with_extension("mp4");
    let probe = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name", "-of", "csv=p=0"]).arg(src)
        .stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output();
    let hevc = matches!(&probe, Ok(o) if o.status.success() && String::from_utf8_lossy(&o.stdout).trim().to_lowercase() == "hevc");
    let mut a = os(&["-y", "-i"]);
    a.push(src.into());
    a.extend(os(&["-map", "0:v:0", "-map", "0:a:0", "-c", "copy"]));
    if hevc {
        a.extend(os(&["-tag:v", "hvc1"]));
    }
    a.extend(os(&["-movflags", "+faststart"]));
    a.push(out.clone().into());
    if ffmpeg_ok(&a, &out) {
        return Some(out);
    }
    let mut t = os(&["-y", "-i"]);
    t.push(src.into());
    t.extend(os(&["-map", "0:v:0", "-map", "0:a:0", "-c:v", "libx264", "-crf", "19", "-preset", "medium", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "192k", "-movflags", "+faststart"]));
    t.push(out.clone().into());
    ffmpeg_ok(&t, &out).then_some(out)
}

/// `_generate_poster`: a frame from ~1 s in, at most 480 px wide, "<stem>.jpg" beside the video
pub(super) fn video_poster(video: &std::path::Path, dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let poster = dir.join(format!("{}.jpg", video.file_stem()?.to_string_lossy()));
    let mut a = os(&["-y", "-ss", "1", "-i"]);
    a.push(video.into());
    a.extend(os(&["-frames:v", "1", "-vf", "scale=min(iw\\,480):-2", "-q:v", "4"]));
    a.push(poster.clone().into());
    ffmpeg_ok(&a, &poster).then_some(poster)
}

/// `_finish_stored_file` then `_generate_poster`: the final file and its poster url; every file made is tracked, the replaced original goes after the commit
pub(super) fn video_finish(c: &mut Ctx, wid: i64, dest: &std::path::Path, dir: &std::path::Path) -> Option<(std::path::PathBuf, Option<String>)> {
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid)?;
    let mut final_path = dest.to_path_buf();
    if py_truthy(w.get("video_convert_enabled")) {
        if let Some(conv) = video_convert_av1(dest, dir, w.get("video_convert_max_height").and_then(|v| v.as_i64()), w.get("video_convert_bitrate_kbps").and_then(|v| v.as_i64())) {
            c.created.push(conv.clone());
            c.removals.push(dest.to_path_buf());
            final_path = conv;
        }
    }
    if VIDEO_CONVERTIBLE_EXTS.contains(&py_suffix_lower(&dest.file_name()?.to_string_lossy())?.as_str()) && final_path == dest {
        if let Some(mp4) = video_remux_or_transcode(dest) {
            c.created.push(mp4.clone());
            c.removals.push(dest.to_path_buf());
            final_path = mp4;
        }
    }
    let poster = video_poster(&final_path, dir);
    let poster_url = poster.map(|p| {
        c.created.push(p.clone());
        format!("/uploads/video/{}", p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())
    });
    Some((final_path, poster_url))
}

/// `POST /video/upload` (app/routers/video.py `video_upload`): the file saved, converted when it must be, a poster made, the clip added
pub(super) fn video_upload(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let f = c.form()?;
    let wid = lib_editor(c, &VIDEO)?;
    if world_count(c, VIDEO.items, wid)? >= 100 {
        return None;
    }
    let part = one_file(c, "file")?;
    if part.filename.is_empty() || part.len as i64 > cap {
        return None;
    }
    let filename = part.filename.clone();
    let ext = py_suffix_lower(&filename)?;
    if !video_ext_ok(&ext) {
        return None;
    }
    let album = form_album(c, &VIDEO, wid, &f)?;
    let target = uploads_root(c)?.join("video");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    let (final_path, poster_url) = video_finish(c, wid, &dest, &target)?;
    let final_name = final_path.file_name()?.to_string_lossy().to_string();
    add_library_item_with(c, &VIDEO, wid, &f, &filename, &final_name, album, true, vec![("poster_url", poster_url.map_or(Sql::Null, |u| s(&u)))])?;
    match album {
        Some(a) => redirect(&format!("{}/albums/{a}", VIDEO.base)),
        None => redirect(VIDEO.base),
    }
}

/// `POST /video/upload/complete`: the chunks reassembled, then the same finish as a direct upload
pub(super) fn video_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let cap = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let f = c.form()?;
    let wid = lib_editor(c, &VIDEO)?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let ext = py_suffix_lower(&filename)?;
    if !video_ext_ok(&ext) || world_count(c, VIDEO.items, wid)? >= 100 {
        return None;
    }
    let (dir, parts, size) = chunk_parts(c, VIDEO.section, &id, total)?;
    if size as i64 > cap {
        return None;
    }
    let album = form_album(c, &VIDEO, wid, &f)?;
    let target = uploads_root(c)?.join("video");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    let (final_path, poster_url) = video_finish(c, wid, &dest, &target)?;
    let final_name = final_path.file_name()?.to_string_lossy().to_string();
    add_library_item_with(c, &VIDEO, wid, &f, &filename, &final_name, album, false, vec![("poster_url", poster_url.map_or(Sql::Null, |u| s(&u)))])?;
    c.removals.push(dir);
    json_response(&json!({"ok": true}))
}

/// `POST /audio/<id>/attach` and `/video/<id>/attach`: the clip tied to an entity of its own world (empty or unknown: detached)
pub(super) fn lib_attach(c: &mut Ctx, lib: &Lib, id: i64) -> Option<Response<Body>> {
    let f = c.form()?;
    let Some(clip) = row(&c.db, &format!("SELECT * FROM {} WHERE id = ?1", lib.items), id) else { return Some(crate::idpages::refusal(404)) };
    if !content_editor(c) {
        return None;
    }
    let wid = clip.get("world_id")?.as_i64()?;
    let raw = strip(f.get("entity_id").unwrap_or(""));
    let ent = if raw.is_empty() {
        None
    } else {
        match digit_field(&raw).ok()? {
            Some(eid) => c.db.query_row("SELECT id FROM entities WHERE id = ?1 AND world_id = ?2", [eid, wid], |r| r.get::<_, i64>(0)).ok(),
            None => None,
        }
    };
    orm::update(&c.db, lib.items, id, &[("entity_id", ent.map_or(Sql::Null, Sql::Integer))])?;
    match ent {
        Some(e) => redirect(&format!("/entity/{e}")),
        None => redirect(lib.base),
    }
}

pub(super) fn video_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_attach(c, &VIDEO, ids[0])
}

pub(super) fn audio_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_attach(c, &AUDIO, ids[0])
}

// ── gallery uploads: pictures converted and thumbnailed (crate::imaging) ─────

pub(super) const IMAGE_EXTS: [&str; 6] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];

/// `_effective_gallery_upload_bytes`: the saved limit, else max(MAX_UPLOAD_BYTES, MAX_GALLERY_UPLOAD_BYTES)
pub(super) fn gallery_cap(c: &Ctx) -> Option<i64> {
    let saved: Option<i64> = c.db.query_row("SELECT max_gallery_upload_mb FROM app_settings LIMIT 1", [], |r| r.get(0)).ok()?;
    match saved.filter(|v| *v > 0) {
        Some(mb) => Some(mb * 1024 * 1024),
        None => Some(env_bytes("MAX_UPLOAD_BYTES", 20 * 1024 * 1024)?.max(env_bytes("MAX_GALLERY_UPLOAD_BYTES", 500 * 1024 * 1024)?)),
    }
}

/// `_finalize_album_image(dest)`: convert + thumbnail; the url. Files are tracked for clean-up; the original goes once all is well.
pub(super) fn finalize_picture(c: &mut Ctx, dest: &std::path::Path, folder: &str) -> Option<String> {
    let st: (Option<String>, Option<String>) =
        c.db.query_row("SELECT static_format, preview_format FROM app_settings LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let static_format = st.0.unwrap_or_else(|| "avif".into());
    let preview = st.1.filter(|p| matches!(p.as_str(), "avif" | "webp" | "original")).unwrap_or_else(|| "avif".into());
    let done = crate::imaging::finish_upload(dest, &static_format, &preview)?;
    c.created.extend(done.written.iter().cloned());
    if let Some(r) = done.remove {
        c.removals.push(r);
    }
    Some(format!("/uploads/{folder}/{}", done.path.file_name()?.to_string_lossy()))
}

pub(super) fn gallery_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let album = lib_album(c, &IMAGES, wid, ids[0])?;
    let cap = gallery_cap(c)?;
    let part = one_file(c, "file")?;
    if part.filename.is_empty() || part.len as i64 > cap {
        return None;
    }
    let filename = part.filename.clone();
    let ext = py_suffix_lower(&filename)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let target = uploads_root(c)?.join("gallery");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    let url = finalize_picture(c, &dest, "gallery")?;
    let mut current = album_urls(&album)?;
    if !current.iter().any(|u| u.as_str() == Some(url.as_str())) && current.len() < 500 {
        current.push(json!(url));
    }
    orm::update(&c.db, "image_albums", ids[0], &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    redirect(&format!("/images/albums/{}", ids[0]))
}

pub(super) fn gallery_chunk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    images_editor(c)?;
    let cap = gallery_cap(c)?.min(128 * 1024 * 1024);
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let index = form_int_required(&f, "chunk_index")?;
    if !chunk_id_ok(&id) || !(0..=2000).contains(&index) || one_file(c, "file")?.len as i64 > cap {
        return None;
    }
    let root = uploads_root(c)?.join("gallery").join("_chunks");
    let dir = root.join(&id);
    if index == 0 && !dir.exists() {
        sweep_chunks(&root);
    }
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(format!("{index:06}.part"));
    if !dest.exists() {
        c.created.push(dest.clone());
    }
    let part = one_file(c, "file")?;
    c.upload.as_ref()?.copy_part(part, &dest)?;
    json_response(&json!({"ok": true}))
}

pub(super) fn gallery_complete(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let album_id = form_int_required(&f, "album_id")?;
    let ext = py_suffix_lower(&filename)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let album = lib_album(c, &IMAGES, wid, album_id)?;
    let (dir, parts, size) = chunk_parts(c, "gallery", &id, total)?;
    if size as i64 > gallery_cap(c)? || album_urls(&album)?.len() >= 500 {
        return None; // the 413 / "Album is full": Python's
    }
    let target = uploads_root(c)?.join("gallery");
    std::fs::create_dir_all(&target).ok()?;
    let dest = target.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    reassemble(&parts, &dest)?;
    let url = finalize_picture(c, &dest, "gallery")?;
    let mut current = album_urls(&album)?;
    current.push(json!(url));
    orm::update(&c.db, "image_albums", album_id, &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    c.removals.push(dir);
    json_response(&json!({"url": url}))
}

// ── picture inputs of ordinary forms (entity image, character portrait, calendar day icon) ──

/// A file part: in memory (a small request) or in the streamed body file (crate::uploads)
pub(super) enum FilePick {
    Mem(crate::form::FilePart),
    Disk(usize),
}

impl FilePick {
    pub(super) fn filename<'a>(&'a self, c: &'a Ctx) -> Option<&'a str> {
        match self {
            FilePick::Mem(p) => Some(&p.filename),
            FilePick::Disk(i) => Some(&c.upload.as_ref()?.files.get(*i)?.filename),
        }
    }
    pub(super) fn len(&self, c: &Ctx) -> Option<u64> {
        match self {
            FilePick::Mem(p) => Some(p.data.len() as u64),
            FilePick::Disk(i) => Some(c.upload.as_ref()?.files.get(*i)?.len),
        }
    }
    pub(super) fn write_to(&self, c: &Ctx, dest: &std::path::Path) -> Option<()> {
        match self {
            FilePick::Mem(p) => std::fs::write(dest, &p.data).ok(),
            FilePick::Disk(i) => {
                let up = c.upload.as_ref()?;
                up.copy_part(up.files.get(*i)?, dest)
            }
        }
    }
}

/// A form with one optional file input `field`: the fields, and the file when one was chosen (a part with no name and no bytes is
/// the browser's "no file"). Any other file part, or two of it: Python's.
pub(super) fn form_and_file(c: &Ctx, field: &str) -> Option<(Form, Option<FilePick>)> {
    if let Some(up) = &c.upload {
        if up.form.has(field) || up.files.iter().any(|p| p.name != field) || up.files.len() > 1 {
            return None;
        }
        let pick = up.files.first().filter(|p| !(p.filename.is_empty() && p.len == 0)).map(|_| FilePick::Disk(0));
        return Some((up.form.clone(), pick));
    }
    if content_type(c.headers) == "multipart/form-data" {
        let (f, mut files) = parse_multipart(c.headers, c.body)?;
        if f.has(field) || files.iter().any(|p| p.name != field) || files.len() > 1 {
            return None;
        }
        let pick = files.pop().filter(|p| !(p.filename.is_empty() && p.len == 0)).map(FilePick::Mem);
        return Some((f, pick));
    }
    Some((c.form()?, None))
}

/// `effective_upload_bytes(settings.max_upload_mb, MAX_UPLOAD_BYTES)`
pub(super) fn general_cap(c: &Ctx) -> Option<i64> {
    upload_cap(c, "max_upload_mb", "MAX_UPLOAD_BYTES", 20 * 1024 * 1024)
}

/// `save_upload(file, subdir)` / `_upload_portrait`: Some(None) for no usable file (no name, not a picture extension); the url of
/// the stored, converted (and, with `thumbnail`, thumbnailed) picture; None when the request is Python's (too big, a picture
/// crate::imaging leaves to Pillow)
pub(super) fn save_picture(c: &mut Ctx, pick: &FilePick, subdir: &str, thumbnail: bool) -> Option<Option<String>> {
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return Some(None);
    }
    let ext = py_suffix_lower(&filename)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return Some(None);
    }
    if pick.len(c)? as i64 > general_cap(c)? {
        return None;
    }
    let root = uploads_root(c)?;
    let dir = if subdir.is_empty() { root } else { root.join(subdir) };
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(&filename, &ext)?);
    c.created.push(dest.clone());
    pick.write_to(c, &dest)?;
    let st: (Option<String>, Option<String>) =
        c.db.query_row("SELECT static_format, preview_format FROM app_settings LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let static_format = st.0.unwrap_or_else(|| "avif".into());
    let preview = st.1.filter(|p| matches!(p.as_str(), "avif" | "webp" | "original")).unwrap_or_else(|| "avif".into());
    let done = if thumbnail { crate::imaging::finish_upload(&dest, &static_format, &preview)? } else { crate::imaging::convert_upload(&dest, &static_format)? };
    c.created.extend(done.written.iter().cloned());
    if let Some(r) = done.remove {
        c.removals.push(r);
    }
    let name = done.path.file_name()?.to_string_lossy().to_string();
    Some(Some(if subdir.is_empty() { format!("/uploads/{name}") } else { format!("/uploads/{subdir}/{name}") }))
}

pub(super) fn calendar_icon_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "file")?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let pick = pick?; // File(...) is required
    let (_, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let day = crate::calendar::clamp_day(&days, ids[0]);
    let ext = py_suffix_lower(pick.filename(c)?)?;
    if !IMAGE_EXTS.contains(&ext.as_str()) {
        return None;
    }
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM calendar_day_icons WHERE world_id = ?1 AND day = ?2", [wid, day], |r| r.get(0)).ok()?;
    if n >= 24 {
        return None;
    }
    let url = save_picture(c, &pick, "calendar_icons", false)??;
    let label = take_chars(&strip(f.get("label").unwrap_or("")), 120);
    let id = orm::insert(&c.db, "calendar_day_icons", &[("world_id", Sql::Integer(wid)), ("day", Sql::Integer(day)), ("image_url", s(&url)), ("label", s(&label))])?;
    json_response(&json!({"id": id, "day": day, "image_url": url, "label": label}))
}
