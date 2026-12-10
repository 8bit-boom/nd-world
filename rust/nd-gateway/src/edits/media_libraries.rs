//! media libraries: audio, video, pages (app/routers/audio.py, video.py, pages.py)
use super::*;

// ── media libraries: audio, video, pages (app/routers/audio.py, video.py, pages.py) ──

/// One media library's tables and rules
pub(super) struct Lib {
    pub(super) section: &'static str,
    pub(super) base: &'static str,
    pub(super) albums: &'static str,
    pub(super) items: &'static str,
    /// the item's columns holding files it owns (deleted with it)
    pub(super) files: &'static [&'static str],
    /// an entity can be attached (audio, video)
    pub(super) entity: bool,
    /// the "now playing" broadcast follows its clips (audio)
    pub(super) now_playing: bool,
    /// items can be character-sheet templates, and those in use cannot be deleted (pages)
    pub(super) sheets: bool,
}

pub(super) const AUDIO: Lib = Lib { section: "audio", base: "/audio", albums: "audio_albums", items: "audio_clips", files: &["file_url"], entity: true, now_playing: true, sheets: false };
pub(super) const VIDEO: Lib =
    Lib { section: "video", base: "/video", albums: "video_albums", items: "video_clips", files: &["file_url", "poster_url"], entity: true, now_playing: false, sheets: false };
pub(super) const PAGES: Lib = Lib { section: "pages", base: "/pages", albums: "page_albums", items: "page_docs", files: &["file_url"], entity: false, now_playing: false, sheets: true };

pub(super) fn audio_album_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_new(c, &AUDIO, ids)
}
pub(super) fn audio_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_rename(c, &AUDIO, ids)
}
pub(super) fn audio_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_delete(c, &AUDIO, ids)
}
pub(super) fn audio_item_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_edit(c, &AUDIO, ids)
}
pub(super) fn audio_item_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_delete(c, &AUDIO, ids)
}
pub(super) fn audio_bulk_organize(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    lib_bulk_organize(c, &AUDIO)
}
pub(super) fn video_album_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_new(c, &VIDEO, ids)
}
pub(super) fn video_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_rename(c, &VIDEO, ids)
}
pub(super) fn video_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_delete(c, &VIDEO, ids)
}
pub(super) fn video_item_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_edit(c, &VIDEO, ids)
}
pub(super) fn video_item_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_delete(c, &VIDEO, ids)
}
pub(super) fn video_bulk_organize(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    lib_bulk_organize(c, &VIDEO)
}
pub(super) fn pages_album_new(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_new(c, &PAGES, ids)
}
pub(super) fn pages_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_rename(c, &PAGES, ids)
}
pub(super) fn pages_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_album_delete(c, &PAGES, ids)
}
pub(super) fn pages_item_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_edit(c, &PAGES, ids)
}
pub(super) fn pages_item_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lib_item_delete(c, &PAGES, ids)
}

/// `require_can_edit` + the library's `_require_edit_section`: the active world's id
pub(super) fn lib_editor(c: &Ctx, lib: &Lib) -> Option<i64> {
    let wid = c.world_id()?;
    (content_editor(c) && c.can_edit_section(lib.section)?).then_some(wid)
}

/// `str(value).strip()` that is digits (`isdigit()`): Ok(Some(n)); Ok(None) when it is not; Err for text whose isdigit() is Python's
pub(super) fn digit_field(v: &str) -> Result<Option<i64>, ()> {
    let v = strip(v);
    if !v.is_ascii() {
        return Err(());
    }
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    if v.len() > 15 {
        return Err(());
    }
    Ok(v.parse().ok())
}

/// `_album_or_404`: the album id, when it is one of the world's (a 404 is Python's)
pub(super) fn lib_album(c: &Ctx, lib: &Lib, wid: i64, id: i64) -> Option<Map<String, Value>> {
    let a = row(&c.db, &format!("SELECT * FROM {} WHERE id = ?1", lib.albums), id)?;
    (a.get("world_id")?.as_i64() == Some(wid)).then_some(a)
}

pub(super) fn lib_album_new(c: &mut Ctx, lib: &Lib, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    let name = if name.is_empty() { "Untitled Album".to_string() } else { name };
    let count: i64 = c.db.query_row(&format!("SELECT COUNT(*) FROM {} WHERE world_id = ?1", lib.albums), [wid], |r| r.get(0)).ok()?;
    if count >= 100 {
        return None;
    }
    let parent = match digit_field(f.get("parent_id").unwrap_or("")).ok()? {
        Some(pid) => Sql::Integer(lib_album(c, lib, wid, pid)?.get("id")?.as_i64()?),
        None => Sql::Null,
    };
    let id = orm::insert(&c.db, lib.albums, &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("parent_id", parent)])?;
    redirect(&format!("{}/albums/{id}", lib.base))
}

pub(super) fn lib_album_rename(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    lib_album(c, lib, wid, ids[0])?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    if !name.is_empty() {
        orm::update(&c.db, lib.albums, ids[0], &[("name", s(&name))])?;
    }
    redirect(&format!("{}/albums/{}", lib.base, ids[0]))
}

/// The files an item owns (`_delete_clip_file` / `_delete_doc_file`)
pub(super) fn lib_item_files(lib: &Lib, item: &Map<String, Value>) -> Vec<String> {
    lib.files.iter().filter_map(|k| item.get(*k).and_then(|v| v.as_str()).map(str::to_string)).collect()
}

/// `_sheets_referencing_count(db, doc_ids)`
pub(super) fn sheets_using(c: &Ctx, doc_ids: &[i64]) -> Option<i64> {
    let mut n = 0;
    for id in doc_ids {
        n += c.db.query_row("SELECT COUNT(*) FROM character_sheets WHERE template_id = ?1", [id], |r| r.get::<_, i64>(0)).ok()?;
    }
    Some(n)
}

pub(super) fn lib_album_delete(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let wid = lib_editor(c, lib)?;
    let album = lib_album(c, lib, wid, ids[0])?;
    // the album and everything nested under it (media_albums.descendant_albums)
    let mut all = vec![ids[0]];
    let mut frontier = vec![ids[0]];
    while !frontier.is_empty() {
        let mut next = vec![];
        for pid in &frontier {
            let mut stmt = c.db.prepare_cached(&format!("SELECT id FROM {} WHERE parent_id = ?1", lib.albums)).ok()?;
            for r in stmt.query_map([pid], |r| r.get::<_, i64>(0)).ok()? {
                next.push(r.ok()?);
            }
        }
        all.extend(next.iter().copied());
        frontier = next;
    }
    let mut items = vec![];
    for aid in &all {
        let mut stmt = c.db.prepare_cached(&format!("SELECT * FROM {} WHERE album_id = ?1", lib.items)).ok()?;
        let rows: Vec<Map<String, Value>> = stmt.query_map([aid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        items.extend(rows);
    }
    let item_ids: Vec<i64> = items.iter().filter_map(|i| i.get("id").and_then(|v| v.as_i64())).collect();
    if lib.sheets && sheets_using(c, &item_ids)? > 0 {
        return None; // the 400: Python's
    }
    let mut files = vec![];
    for it in &items {
        files.extend(lib_item_files(lib, it));
        c.db.execute(&format!("DELETE FROM {} WHERE id = ?1", lib.items), [it.get("id")?.as_i64()?]).ok()?;
    }
    for aid in &all {
        c.db.execute(&format!("DELETE FROM {} WHERE id = ?1", lib.albums), [aid]).ok()?;
    }
    for f in files {
        remove_upload(c, &f);
    }
    match album.get("parent_id").and_then(|v| v.as_i64()) {
        Some(p) if p != 0 => redirect(&format!("{}/albums/{p}", lib.base)),
        _ => redirect(lib.base),
    }
}

/// `_clip_or_404` / `_doc_or_404`
pub(super) fn lib_item(c: &Ctx, lib: &Lib, wid: i64, id: i64) -> Option<Map<String, Value>> {
    let it = row(&c.db, &format!("SELECT * FROM {} WHERE id = ?1", lib.items), id)?;
    (it.get("world_id")?.as_i64() == Some(wid)).then_some(it)
}

/// The world's now-playing broadcast is this item's file
pub(super) fn now_playing_is(c: &Ctx, wid: i64, item: &Map<String, Value>) -> Option<bool> {
    let w = row(&c.db, "SELECT now_playing_url FROM worlds WHERE id = ?1", wid)?;
    Some(w.get("now_playing_url").filter(|v| !v.is_null()) == item.get("file_url"))
}

pub(super) fn lib_item_edit(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = lib_editor(c, lib)?;
    let item = lib_item(c, lib, wid, ids[0])?;
    let mut set: Vec<(&str, Sql)> = vec![];
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 256);
    if !name.is_empty() {
        set.push(("name", s(&name)));
    }
    set.push(("description", s(&take_chars(&strip(f.get("description").unwrap_or("")), 512))));
    let visible = flag_param(&f, "visible_to_players");
    set.push(("visible_to_players", Sql::Integer(visible)));
    if lib.sheets {
        set.push(("is_character_sheet_template", Sql::Integer(flag_param(&f, "is_character_sheet_template"))));
        set.push(("is_setting_intro", Sql::Integer(flag_param(&f, "is_setting_intro"))));
    }
    if lib.entity {
        let ent = match digit_field(f.get("entity_id").unwrap_or("")).ok()? {
            Some(eid) => {
                let w: Option<i64> = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [eid], |r| r.get(0)).ok().flatten();
                if w == Some(wid) { Sql::Integer(eid) } else { Sql::Null }
            }
            None => Sql::Null,
        };
        set.push(("entity_id", ent));
    }
    if lib.now_playing && visible == 0 && now_playing_is(c, wid, &item)? {
        if !crate::config::python_free() {
            return None; // hiding the clip players are hearing stops the broadcast and clears Python's in-memory spotlight cache: Python's
        }
        clear_now_playing(c, wid)?;
    }
    let album = match digit_field(f.get("album_id").unwrap_or("")).ok()? {
        Some(aid) => Some(lib_album(c, lib, wid, aid)?.get("id")?.as_i64()?),
        None => None,
    };
    set.push(("album_id", album.map_or(Sql::Null, Sql::Integer)));
    orm::update(&c.db, lib.items, ids[0], &set)?;
    match album {
        Some(a) => redirect(&format!("{}/albums/{a}", lib.base)),
        None => redirect(lib.base),
    }
}

/// Organize several prevalidated clips in one request. Missing ids and ids from another world are ignored.
pub(super) fn lib_bulk_organize(c: &mut Ctx, lib: &Lib) -> Option<Response<Body>> {
    let body = c.json()?;
    let Some(wid) = lib_editor(c, lib) else {
        return Some(crate::idpages::refusal(403));
    };
    let ids = json_ids(body.get("ids"))?;
    if ids.is_empty() {
        return Some(bad400("Select at least one clip."));
    }
    if ids.len() > 500 {
        return Some(bad400("Select at most 500 clips at once."));
    }
    let album = match body.get("album_id") {
        None => None,
        Some(Value::Null) => Some(Sql::Null),
        Some(Value::Number(n)) => {
            let id = n.as_i64()?;
            if lib_album(c, lib, wid, id).is_none() {
                return Some(bad400("That album does not belong to this world."));
            }
            Some(Sql::Integer(id))
        }
        _ => return Some(bad400("album_id must be a clip album id or null.")),
    };
    let visibility = match body.get("visible_to_players") {
        None => None,
        Some(Value::Bool(v)) => Some(if *v { 1 } else { 0 }),
        _ => return Some(bad400("visible_to_players must be true or false.")),
    };
    if album.is_none() && visibility.is_none() {
        return Some(bad400("Choose an album or visibility change."));
    }
    let mut hit = Vec::new();
    let mut stop_broadcast = false;
    for id in ids {
        if hit.contains(&id) {
            continue;
        }
        let Some(item) = lib_item(c, lib, wid, id) else {
            continue;
        };
        if lib.now_playing && visibility == Some(0) {
            let current = c.db.query_row(
                "SELECT now_playing_url FROM worlds WHERE id = ?1",
                [wid],
                |r| r.get::<_, Option<String>>(0),
            ).ok();
            if current.flatten() == item.get("file_url").and_then(|v| v.as_str()).map(str::to_string) {
                stop_broadcast = true;
            }
        }
        hit.push(id);
    }
    if stop_broadcast && !crate::config::python_free() {
        return None;
    }
    for id in &hit {
        let mut set = Vec::new();
        if let Some(ref value) = album {
            set.push(("album_id", value.clone()));
        }
        if let Some(value) = visibility {
            set.push(("visible_to_players", Sql::Integer(value)));
        }
        orm::update(&c.db, lib.items, *id, &set)?;
    }
    if stop_broadcast {
        clear_now_playing(c, wid)?;
    }
    json_response(&json!({"updated": hit.len()}))
}

/// `_clear_now_playing(world)`: the broadcast of a clip to the players stops (the version moves on so open pages notice)
pub(super) fn clear_now_playing(c: &mut Ctx, wid: i64) -> Option<()> {
    let version: i64 = c.db.query_row("SELECT COALESCE(now_playing_version, 0) FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
    orm::update(&c.db, "worlds", wid, &[("now_playing_url", Sql::Null), ("now_playing_label", Sql::Null), ("now_playing_loop", Sql::Integer(0)), ("now_playing_version", Sql::Integer(version + 1))])?;
    Some(())
}

/// `POST /audio/<id>/play-for-players`: the clip starts playing on every player's screen (only a clip the players can see)
pub(super) fn audio_play_for_players(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !crate::config::python_free() {
        return None; // next to Python its in-memory spotlight cache must be cleared too
    }
    let f = c.form()?;
    let wid = lib_editor(c, &AUDIO)?;
    let clip = lib_item(c, &AUDIO, wid, ids[0]);
    let Some(clip) = clip else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found")) };
    if !py_truthy(clip.get("visible_to_players")) {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Only a clip visible to players can be played for them"));
    }
    let version: i64 = c.db.query_row("SELECT COALESCE(now_playing_version, 0) FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
    let label = take_chars(clip.get("name").and_then(|v| v.as_str()).unwrap_or(""), 256);
    let looping = !opt(&f, "loop", "").is_empty();
    orm::update(&c.db, "worlds", wid, &[("now_playing_url", clip.get("file_url").and_then(|v| v.as_str()).map_or(Sql::Null, s)), ("now_playing_label", s(&label)),
        ("now_playing_loop", Sql::Integer(looping as i64)), ("now_playing_version", Sql::Integer(version + 1))])?;
    json_response(&json!({"ok": true}))
}

/// `POST /audio/now-playing/stop`
pub(super) fn audio_now_playing_stop(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !crate::config::python_free() {
        return None;
    }
    let wid = lib_editor(c, &AUDIO)?;
    clear_now_playing(c, wid)?;
    json_response(&json!({"ok": true}))
}

/// `POST /video/settings`: the world's space-saving video conversion preferences (a GM)
pub(super) fn video_settings_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    if !c.p.is_gm {
        return None;
    }
    let wid = lib_editor(c, &VIDEO)?;
    let positive = |k: &str| -> Option<Sql> {
        let t = strip(f.get(k).unwrap_or(""));
        if !t.is_empty() && !t.is_ascii() {
            return None; // isdigit() of other scripts: Python's
        }
        Some(match t.parse::<i64>() { Ok(n) if t.bytes().all(|b| b.is_ascii_digit()) && n > 0 => Sql::Integer(n), _ => Sql::Null })
    };
    let enabled = !opt(&f, "video_convert_enabled", "").is_empty();
    orm::update(&c.db, "worlds", wid, &[("video_convert_enabled", Sql::Integer(enabled as i64)), ("video_convert_max_height", positive("video_convert_max_height")?),
        ("video_convert_bitrate_kbps", positive("video_convert_bitrate_kbps")?)])?;
    redirect("/video")
}

/// `POST /api/backups/run` (app/routers/backups.py): a snapshot now, in ND_BACKUP_DIR (a GM)
pub(super) fn backups_run(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let dir = std::env::var("ND_BACKUP_DIR").unwrap_or_default();
    if dir.trim().is_empty() {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Scheduled backups are not configured \u{2014} set ND_BACKUP_DIR"));
    }
    let keep: usize = std::env::var("ND_BACKUP_KEEP").ok().and_then(|v| v.parse().ok()).unwrap_or(7);
    match crate::startup::backup_now(c.cfg, std::path::Path::new(dir.trim()), keep) {
        Some(path) => json_response(&json!({"name": path.file_name()?.to_string_lossy(), "size_bytes": std::fs::metadata(&path).ok()?.len()})),
        None => Some(crate::ai_more::detail(StatusCode::INTERNAL_SERVER_ERROR, "Snapshot failed: the database could not be copied")),
    }
}

pub(super) fn lib_item_delete(c: &mut Ctx, lib: &Lib, ids: &[i64]) -> Option<Response<Body>> {
    let wid = lib_editor(c, lib)?;
    let item = lib_item(c, lib, wid, ids[0])?;
    if lib.sheets && sheets_using(c, &[ids[0]])? > 0 {
        return None;
    }
    if lib.now_playing && now_playing_is(c, wid, &item)? {
        if !crate::config::python_free() {
            return None; // the broadcast of this clip ends with it, and Python's in-memory spotlight cache is cleared: Python's
        }
        clear_now_playing(c, wid)?;
    }
    c.db.execute(&format!("DELETE FROM {} WHERE id = ?1", lib.items), [ids[0]]).ok()?;
    for f in lib_item_files(lib, &item) {
        remove_upload(c, &f);
    }
    match item.get("album_id").and_then(|v| v.as_i64()) {
        Some(a) if a != 0 => redirect(&format!("{}/albums/{a}", lib.base)),
        _ => redirect(lib.base),
    }
}
