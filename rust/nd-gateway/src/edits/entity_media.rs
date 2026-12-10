//! an entity page's Media tab (app/routers/entity_media.py)
use super::*;

// ── an entity page's Media tab (app/routers/entity_media.py) ────────────────────────────────────────────────────────────────────

/// `_editable`: the entity of the active world, for someone who may edit content. None = Python's 403 / 404
pub(super) fn em_entity(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    (c.p.is_gm || c.is_assistant()).then_some(())?;
    world_entity(c, id)
}

/// `_need_section`: a clip belongs to its library - changing one needs that section's edit level (None: Python's 403)
pub(super) fn em_clip_section(c: &Ctx, kind: &str) -> Option<()> {
    if kind != "image" && !c.can_edit_section(kind)? {
        return None;
    }
    Some(())
}

/// The tab's state as it is NOW: the entity row is read again, so the answer holds the change this request just made
pub(super) fn em_state(c: &Ctx, entity_id: i64) -> Option<Response<Body>> {
    let entity = row(&c.db, "SELECT * FROM entities WHERE id = ?1", entity_id)?;
    json_response(&crate::entity_media::state(&c.db, &entity, c.p.is_gm, false)?)
}

pub(super) fn em_bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

pub(super) fn em_missing(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::NOT_FOUND, msg))
}

/// `_set_visible`: the library's switch; a clip the GM hides must not keep playing for the players
pub(super) fn em_set_visible(c: &mut Ctx, table: &str, clip: &Map<String, Value>, vis: bool) -> Option<()> {
    orm::update(&c.db, table, clip["id"].as_i64()?, &[("visible_to_players", Sql::Integer(vis as i64))])?;
    let wid = clip["world_id"].as_i64()?;
    let file = clip["file_url"].as_str()?;
    let playing: Option<Option<String>> = c.db.query_row("SELECT now_playing_url FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok();
    if !vis && playing.flatten().as_deref() == Some(file) {
        let version: i64 = c.db.query_row("SELECT COALESCE(now_playing_version, 0) FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
        orm::update(&c.db, "worlds", wid, &[("now_playing_url", Sql::Null), ("now_playing_label", Sql::Null), ("now_playing_loop", Sql::Integer(0)), ("now_playing_version", Sql::Integer(version + 1))])?;
    }
    Some(())
}

/// `_clip_attached`: the audio / video clip `r` names, attached to this entity. `None` = a ref Python's int() reads its own way;
/// `Some(None)` = Python's 404
pub(super) fn em_clip(c: &Ctx, entity: &Map<String, Value>, kind: &str, r: &str) -> Option<Option<Map<String, Value>>> {
    let Some(cid) = r.parse::<i64>().ok() else { return None };
    let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
    let wid = entity["world_id"].as_i64()?;
    let on_this = entity["id"].as_i64()?;
    let found: Option<Map<String, Value>> = world_clip(c, table, wid, cid).filter(|row| row["entity_id"].as_i64() == Some(on_this));
    Some(found)
}

/// `_kept`: the entity's pictures, and the one with this uid (`None` = Python's 404)
pub(super) fn em_kept(entity: &Map<String, Value>, uid: &str) -> Option<Option<(Vec<Map<String, Value>>, usize)>> {
    let items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
    Some(items.iter().position(|p| p["uid"].as_str() == Some(uid)).map(|at| (items, at)))
}

/// `"<id>/<kind>/<ref>"` of a per-item route: the entity (the caller may edit it), the kind and the ref, the section's edit level checked
pub(super) fn em_item(c: &Ctx, key: &str) -> Option<(Map<String, Value>, String, String)> {
    let p: Vec<&str> = key.split('/').collect();
    let entity = em_entity(c, p[0].parse().ok()?)?;
    let kind = p[1].to_string();
    em_clip_section(c, &kind)?;
    Some((entity, kind, p[2..].join("/")))
}

/// `POST /api/entity/<id>/media/<kind>/<ref>/visibility`: a picture's own switch, or the library's for a clip
pub(super) fn em_visibility(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (entity, kind, r) = em_item(c, key)?;
    let vis = match sm_body(c)?.get("visible_to_players") {
        Some(Value::Bool(v)) => *v,
        _ => return em_bad("visible_to_players must be true or false"),
    };
    let not_found = Some(crate::idpages::refusal(404));
    if kind == "image" {
        let Some((mut items, at)) = em_kept(&entity, &r)? else { return not_found };
        items[at].insert("visible".into(), json!(vis));
        crate::entity_media::store_pictures(&c.db, entity["id"].as_i64()?, &items)?;
    } else {
        // `?` hands back a ref Python would read its own way; a clip that is not on this entity is Python's 404
        let clip = match em_clip(c, &entity, &kind, &r)? {
            Some(clip) => clip,
            None => return not_found,
        };
        em_set_visible(c, if kind == "audio" { "audio_clips" } else { "video_clips" }, &clip, vis)?;
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST .../media/<kind>/<ref>/rename`: a picture's caption (may be emptied), or the clip's own name
pub(super) fn em_rename(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (entity, kind, r) = em_item(c, key)?;
    let name = match sm_body(c)?.get("name") {
        Some(Value::String(n)) => nd_render::text::py_split_join(n),
        _ => return em_bad("name must be text"),
    };
    let not_found = Some(crate::idpages::refusal(404));
    if kind == "image" {
        let Some((mut items, at)) = em_kept(&entity, &r)? else { return not_found };
        items[at].insert("caption".into(), json!(take_chars(&name, 200)));
        crate::entity_media::store_pictures(&c.db, entity["id"].as_i64()?, &items)?;
    } else {
        if name.is_empty() {
            return em_bad("A clip needs a name");
        }
        // `?` hands back a ref Python would read its own way; a clip that is not on this entity is Python's 404
        let clip = match em_clip(c, &entity, &kind, &r)? {
            Some(clip) => clip,
            None => return not_found,
        };
        orm::update(&c.db, if kind == "audio" { "audio_clips" } else { "video_clips" }, clip["id"].as_i64()?, &[("name", s(&take_chars(&name, 200)))])?;
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST .../media/<kind>/<ref>/remove`: the picture unlinked (its file stays in the gallery), the clip back in its library
pub(super) fn em_remove(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (entity, kind, r) = em_item(c, key)?;
    let not_found = Some(crate::idpages::refusal(404));
    if kind == "image" {
        let Some((mut items, at)) = em_kept(&entity, &r)? else { return not_found };
        items.remove(at);
        crate::entity_media::store_pictures(&c.db, entity["id"].as_i64()?, &items)?;
    } else {
        // `?` hands back a ref Python would read its own way; a clip that is not on this entity is Python's 404
        let clip = match em_clip(c, &entity, &kind, &r)? {
            Some(clip) => clip,
            None => return not_found,
        };
        orm::update(&c.db, if kind == "audio" { "audio_clips" } else { "video_clips" }, clip["id"].as_i64()?, &[("entity_id", Sql::Null)])?;
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST /api/entity/<id>/media/attach`: {kind: "image", url} keeps a picture of the gallery on the entity; {kind: "audio"|"video", id | url}
/// makes a clip of the library belong to it
pub(super) fn em_attach(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let entity = em_entity(c, ids[0])?;
    let wid = entity["world_id"].as_i64()?;
    let b = sm_body(c)?;
    let kind = b.get("kind").and_then(|k| k.as_str()).unwrap_or("").to_string();
    let vis = b.get("visible_to_players").and_then(|v| v.as_bool());
    let not_found = |msg: String| em_missing(&msg);
    if kind == "audio" || kind == "video" {
        em_clip_section(c, &kind)?;
        let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
        let cid = match b.get("id") {
            None | Some(Value::Null) => {
                let Some(url) = b.get("url").and_then(|u| u.as_str()) else { return em_bad("id must be a clip id (or url its file address)") };
                let key = take_chars(&strip(url), 512);
                match c.db.query_row(&format!("SELECT id FROM {table} WHERE world_id = ?1 AND file_url = ?2 LIMIT 1"), rusqlite::params![wid, key], |r| r.get::<_, i64>(0)) {
                    Ok(id) => id,
                    Err(_) => return not_found(format!("That address is not one of this world's {kind} clips")),
                }
            }
            Some(Value::Bool(_)) => return em_bad("id must be a clip id (or url its file address)"),
            Some(v) => v.as_i64()?, // a number Python reads its own way: Python's
        };
        let Some(clip) = world_clip(c, table, wid, cid) else { return not_found(format!("No such {kind} clip in this world")) };
        orm::update(&c.db, table, cid, &[("entity_id", Sql::Integer(ids[0]))])?;
        if let Some(v) = vis {
            em_set_visible(c, table, &clip, v)?;
        }
    } else if kind == "image" {
        let url = match b.get("url") {
            Some(Value::String(u)) => u.clone(),
            _ => return not_found("That picture is not one of this world's images".into()),
        };
        let name = crate::gallery::all_world_image_urls(&c.db, wid)?.into_iter().find(|e| e["url"].as_str() == Some(url.as_str())).map(|e| e["name"].clone());
        let Some(Value::String(name)) = name else { return not_found("That picture is not one of this world's images".into()) };
        let mut items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
        if items.len() >= crate::entity_media::MAX_PICTURES {
            return em_bad(&format!("This entity already keeps the maximum of {} pictures - remove one first.", crate::entity_media::MAX_PICTURES));
        }
        if !items.iter().any(|i| i["url"].as_str() == Some(url.as_str())) {
            let mut m = Map::new();
            m.insert("uid".into(), json!(crate::entity_media::new_uid()));
            m.insert("url".into(), json!(url));
            m.insert("caption".into(), json!(take_chars(&name, 200)));
            m.insert("visible".into(), json!(vis.unwrap_or(false)));
            items.push(m);
            crate::entity_media::store_pictures(&c.db, ids[0], &items)?;
        }
    } else {
        return em_bad("kind must be image, audio or video");
    }
    em_state(c, entity["id"].as_i64()?)
}

/// `POST /api/entity/<id>/media/collect`: `{dry_run?}` - every picture, audio clip and video written INTO the overview, the summary and the
/// notes moves onto the Media tab and is taken out of the text. A picture becomes a kept picture (its alt text the caption; shown to players
/// only if players could see it where it was); an audio / video file that is a clip of this world's library is attached to the entity. What
/// cannot move (not a file of this app, a clip that is not in the library or belongs to another page, a full tab) stays where it is and is
/// listed in `skipped`. With `dry_run` nothing changes and the answer says what would.
pub(super) fn em_collect(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use crate::entity_media_text as emt;
    let entity = em_entity(c, ids[0])?;
    let (eid, wid) = (ids[0], entity["world_id"].as_i64()?);
    let b = sm_body(c)?;
    let dry = b.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
    let sources = emt::sources(&c.db, &entity);
    let mut items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
    let gallery = crate::gallery::all_world_image_urls(&c.db, wid)?;
    let (can_audio, can_video) = (c.can_edit_section("audio")? , c.can_edit_section("video")?);
    let (mut pictures, mut audio, mut video, mut already) = (0, 0, 0, 0);
    let mut skipped: Vec<Value> = vec![];
    let mut writes: Vec<(&'static str, Option<i64>, String)> = vec![];
    for src in &sources {
        let mut gone: Vec<(usize, usize)> = vec![];
        let seen_by_players: Vec<String> = emt::player_text(src).map(|t| emt::embeds(&t).into_iter().map(|e| e.url).collect()).unwrap_or_default();
        for e in emt::embeds(&src.text) {
            let skip = |skipped: &mut Vec<Value>, why: &str| skipped.push(json!({"where": src.place, "kind": e.kind.name(), "url": e.url, "reason": why}));
            match e.kind {
                emt::Kind::Image => {
                    if !crate::entity_media::kept_url(&json!(e.url)) {
                        skip(&mut skipped, "not a file of this app");
                    } else if let Some(at) = items.iter().position(|i| i["url"].as_str() == Some(e.url.as_str())) {
                        let _ = at; // already kept on the tab (its own visibility stays as the GM set it): only the copy in the text goes
                        already += 1;
                        gone.push((e.start, e.end));
                    } else if items.len() >= crate::entity_media::MAX_PICTURES {
                        skip(&mut skipped, "the Media tab is full");
                    } else {
                        let name = gallery.iter().find(|g| g["url"].as_str() == Some(e.url.as_str())).and_then(|g| g["name"].as_str()).unwrap_or("");
                        let caption = if e.alt.trim().is_empty() { name } else { e.alt.trim() };
                        let mut m = Map::new();
                        m.insert("uid".into(), json!(crate::entity_media::new_uid()));
                        m.insert("url".into(), json!(e.url));
                        m.insert("caption".into(), json!(take_chars(caption, 200)));
                        m.insert("visible".into(), json!(src.visible && seen_by_players.contains(&e.url)));
                        items.push(m);
                        pictures += 1;
                        gone.push((e.start, e.end));
                    }
                }
                emt::Kind::Audio | emt::Kind::Video => {
                    let audio_kind = e.kind == emt::Kind::Audio;
                    if !(if audio_kind { can_audio } else { can_video }) {
                        skip(&mut skipped, "you cannot edit that library");
                        continue;
                    }
                    let table = if audio_kind { "audio_clips" } else { "video_clips" };
                    let found: Option<(i64, Option<i64>)> = c.db.query_row(&format!("SELECT id, entity_id FROM {table} WHERE world_id = ?1 AND file_url = ?2 LIMIT 1"),
                        rusqlite::params![wid, e.url], |r| Ok((r.get(0)?, r.get(1)?))).ok();
                    match found {
                        None => skip(&mut skipped, "not a clip of this world's library"),
                        Some((_, Some(other))) if other != eid => skip(&mut skipped, "already on another page"),
                        Some((cid, _)) => {
                            if !dry {
                                orm::update(&c.db, table, cid, &[("entity_id", Sql::Integer(eid))])?;
                            }
                            if audio_kind { audio += 1 } else { video += 1 }
                            gone.push((e.start, e.end));
                        }
                    }
                }
            }
        }
        if !gone.is_empty() {
            writes.push((src.place, src.note_id, emt::remove(&src.text, &gone)));
        }
    }
    if !dry {
        for (place, note, text) in &writes {
            match (*place, note) {
                ("overview", _) => { orm::update(&c.db, "entities", eid, &[("body", s(text))])?; }
                ("summary", _) => { orm::update(&c.db, "entities", eid, &[("summary", s(text))])?; }
                (_, Some(n)) => { orm::update(&c.db, "entity_notes", *n, &[("content", s(text))])?; }
                _ => {}
            }
        }
        if pictures > 0 {
            crate::entity_media::store_pictures(&c.db, eid, &items)?;
        }
    }
    let fresh = row(&c.db, "SELECT * FROM entities WHERE id = ?1", eid)?;
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("dry_run".into(), json!(dry));
    out.insert("moved".into(), json!({"pictures": pictures, "audio": audio, "video": video, "already_on_tab": already}));
    out.insert("skipped".into(), Value::Array(skipped));
    out.insert("state".into(), crate::entity_media::state(&c.db, &fresh, c.p.is_gm, false)?);
    json_response(&Value::Object(out))
}

/// `POST /api/entity/<id>/media/organize`: `{items: [{kind, ref}], folder?, set_tags?, add_tags?, remove_tags?}` - file pictures, audio and video of the
/// Media tab: a folder (`""` takes them out of any; `/` nests) and tags (replaced, added to, removed from). Only items that are on this entity are touched.
pub(super) fn em_organize(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use crate::entity_media_meta as emm;
    let entity = em_entity(c, ids[0])?;
    let eid = ids[0];
    let b = sm_body(c)?;
    let Some(Value::Array(list)) = b.get("items") else { return em_bad("items must be a list of {kind, ref}") };
    if list.is_empty() || list.len() > 500 {
        return em_bad("Choose between 1 and 500 items");
    }
    let change = emm::Change {
        folder: match b.get("folder") { None | Some(Value::Null) => None, Some(Value::String(f)) => Some(emm::clean_folder(f)), _ => return em_bad("folder must be text") },
        set_tags: b.get("set_tags").map(emm::clean_tags),
        add_tags: b.get("add_tags").map(emm::clean_tags).unwrap_or_default(),
        remove_tags: b.get("remove_tags").map(emm::clean_tags).unwrap_or_default(),
    };
    if change.folder.is_none() && change.set_tags.is_none() && change.add_tags.is_empty() && change.remove_tags.is_empty() {
        return em_bad("Nothing to change: send folder and/or tags");
    }
    let kept = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
    let meta = emm::load(&c.db, eid);
    let mut done = 0;
    for it in list {
        let (Some(kind), Some(r)) = (it.get("kind").and_then(Value::as_str), it.get("ref").and_then(|r| match r { Value::String(s) => Some(s.clone()), Value::Number(n) => Some(n.to_string()), _ => None })) else { continue };
        let on_entity = match kind {
            "image" => kept.iter().any(|p| p["uid"].as_str() == Some(r.as_str())),
            "audio" | "video" => {
                let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
                r.parse::<i64>().ok().is_some_and(|cid| c.db.query_row(&format!("SELECT 1 FROM {table} WHERE id = ?1 AND entity_id = ?2"), [cid, eid], |_| Ok(())).is_ok())
            }
            _ => false,
        };
        if !on_entity {
            continue;
        }
        let (f0, t0) = meta.get(&(kind.to_string(), r.clone())).cloned().unwrap_or_default();
        let (f, t) = emm::apply(&change, &f0, &t0);
        emm::store(&c.db, eid, kind, &r, &f, &t)?;
        done += 1;
    }
    let fresh = row(&c.db, "SELECT * FROM entities WHERE id = ?1", eid)?;
    let mut state = crate::entity_media::state(&c.db, &fresh, c.p.is_gm, false)?;
    state["changed"] = json!(done);
    json_response(&state)
}

/// Where a file for the tab comes from: the request's own file part, or the parts of a chunked upload
pub(super) enum EmSource {
    Pick(FilePick),
    Chunks(Vec<std::path::PathBuf>, u64),
}

/// The tail of `media_upload` / `media_upload_complete` (`_kind_for`, the section and room checks, the file, the item): decide the kind,
/// check there is room, write the file, keep it on the entity / add it to its library. A video goes through ffmpeg, which is Python's
pub(super) fn em_ingest(c: &mut Ctx, ids: &[i64], entity: &Map<String, Value>, f: &Form, filename: &str, source: EmSource) -> Option<Response<Body>> {
    let ext = py_suffix_lower(filename)?;
    let mut candidates: Vec<&str> = vec![];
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
    em_clip_section(c, kind)?;
    let (folder, cap) = match kind {
        "image" => {
            if crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?.len() >= crate::entity_media::MAX_PICTURES {
                return None; // the 400: Python's
            }
            ("gallery", gallery_cap(c)?)
        }
        "audio" => {
            if world_count(c, "audio_clips", entity["world_id"].as_i64()?)? >= 300 {
                return None;
            }
            ("audio", upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?)
        }
        _ => return None,
    };
    let size = match &source {
        EmSource::Pick(pick) => pick.len(c)? as i64,
        EmSource::Chunks(_, size) => *size as i64,
    };
    if size > cap {
        return None;
    }
    let dir = uploads_root(c)?.join(folder);
    std::fs::create_dir_all(&dir).ok()?;
    let dest = dir.join(unique_upload_filename(filename, &ext)?);
    c.created.push(dest.clone());
    match &source {
        EmSource::Pick(pick) => pick.write_to(c, &dest)?,
        EmSource::Chunks(parts, _) => reassemble(parts, &dest)?,
    }
    let label = strip(f.get("name").unwrap_or(""));
    let (stem, _) = py_path_parts(filename)?;
    let visible = ["1", "true", "on", "yes"].contains(&strip(f.get("visible_to_players").unwrap_or("")).to_lowercase().as_str());
    let item = if kind == "image" {
        let url = finalize_picture(c, &dest, folder)?;
        let caption = take_chars(if label.is_empty() { &stem } else { &label }, 200);
        let uid = crate::entity_media::new_uid();
        let mut items = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str()))?;
        let mut m = Map::new();
        m.insert("uid".into(), json!(uid));
        m.insert("url".into(), json!(url));
        m.insert("caption".into(), json!(caption));
        m.insert("visible".into(), json!(visible));
        items.push(m);
        crate::entity_media::store_pictures(&c.db, ids[0], &items)?;
        json!({"uid": uid, "url": url, "caption": caption, "visible_to_players": visible})
    } else {
        let name = item_name(f, filename, "Entity audio")?;
        let desc = take_chars(&format!("Media for {}", entity["name"].as_str().unwrap_or("")), 512);
        let url = format!("/uploads/audio/{}", dest.file_name()?.to_string_lossy());
        let cid = orm::insert(&c.db, "audio_clips", &[("world_id", Sql::Integer(entity["world_id"].as_i64()?)), ("name", s(&name)), ("description", s(&desc)),
            ("file_url", s(&url)), ("visible_to_players", Sql::Integer(visible as i64)), ("entity_id", Sql::Integer(ids[0]))])?;
        json!({"id": cid, "name": name, "file_url": url, "visible_to_players": visible, "transcript": ""})
    };
    let after = row(&c.db, "SELECT * FROM entities WHERE id = ?1", ids[0])?;
    let Value::Object(mut out) = crate::entity_media::state(&c.db, &after, c.p.is_gm, false)? else { return None };
    out.insert("kind".into(), json!(kind));
    out.insert("item".into(), item);
    json_response(&Value::Object(out))
}

/// `media_upload`: a dropped picture or audio file
pub(super) fn em_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let entity = em_entity(c, ids[0])?;
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let filename = pick.filename(c)?.to_string();
    if filename.is_empty() {
        return None;
    }
    em_ingest(c, ids, &entity, &f, &filename, EmSource::Pick(pick))
}

/// `media_upload_chunk`: one part of a large file, stashed under <uploads>/entity_media/_chunks
pub(super) fn em_chunk(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    em_entity(c, ids[0])?;
    let gallery = gallery_cap(c)?;
    let video = upload_cap(c, "max_video_mb", "MAX_VIDEO_UPLOAD_BYTES", 2 * 1024 * 1024 * 1024)?;
    let audio = upload_cap(c, "max_audio_mb", "MAX_AUDIO_UPLOAD_BYTES", 1024 * 1024 * 1024)?;
    save_chunk_in(c, "entity_media", (128 * 1024 * 1024).min(gallery.max(video).max(audio)))
}

/// `media_upload_complete`: the chunks put together and added as `media_upload` would add the file
pub(super) fn em_complete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let entity = em_entity(c, ids[0])?;
    let f = c.form()?;
    let id = f.get("upload_id").filter(|v| !v.is_empty())?.to_string();
    let filename = f.get("filename").filter(|v| !v.is_empty())?.to_string();
    let total = form_int_required(&f, "total_chunks")?;
    let (dir, parts, size) = chunk_parts(c, "entity_media", &id, total)?;
    let answer = em_ingest(c, ids, &entity, &f, &filename, EmSource::Chunks(parts, size))?;
    c.removals.push(dir);
    Some(answer)
}

#[cfg(test)]
mod schematic_floor_tests {
    use super::*;

    #[test]
    fn physics_stale_revision_is_a_conflict() {
        let body = serde_json::from_value::<Map<String, Value>>(json!({
            "action": "tick",
            "revision": 2
        })).unwrap();
        let result = sc_physics_stale(&body, 3).unwrap();
        let response = result.unwrap_err();
        assert_eq!(response.status(), StatusCode::CONFLICT);

        let missing = serde_json::from_value::<Map<String, Value>>(json!({
            "action": "tick"
        })).unwrap();
        let result = sc_physics_stale(&missing, 3).unwrap();
        assert_eq!(result.unwrap_err().status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn broken_and_breakable_walls_keep_their_state() {
        let sc = serde_json::from_value::<Map<String, Value>>(json!({
            "canvas_width": 1000,
            "canvas_height": 1000
        })).unwrap();
        let data = vec![json!({
            "id":"door-1","kind":"door","state":"broken","breakable":true,"hp":0,
            "pts":[[10,10],[60,10]]
        }), json!({
            "id":"window-1","kind":"window","state":"closed","breakable":true,"hp":5,
            "pts":[[10,20],[60,20]]
        })];
        let (walls, _) = clean_walls(&data, &sc).unwrap();
        assert_eq!(walls[0]["state"], "broken");
        assert_eq!(walls[0]["breakable"], true);
        assert_eq!(walls[0]["hp"], 0);
        assert_eq!(walls[1]["kind"], "window");
        assert_eq!(walls[1]["state"], "closed");
        assert_eq!(walls[1]["breakable"], true);
        assert_eq!(walls[1]["hp"], 5);
    }

    #[test]
    fn floor_navigation_is_ordered_and_marks_the_current_floor() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE schematics (id INTEGER PRIMARY KEY, slug TEXT, is_html INTEGER);
             CREATE TABLE schematic_floors (
                 schematic_id INTEGER PRIMARY KEY, world_id INTEGER, group_id TEXT,
                 floor_order INTEGER, label TEXT
             );
             INSERT INTO schematics VALUES (1, 'lower', 0), (2, 'upper', 0), (3, 'ignored', 1);
             INSERT INTO schematic_floors VALUES
                 (1, 7, 'lower', 1, 'Ground'),
                 (2, 7, 'lower', 2, 'Upper'),
                 (3, 7, 'lower', 3, 'HTML');",
        ).unwrap();
        let current = serde_json::from_value::<Map<String, Value>>(json!({
            "id": 2,
            "world_id": 7,
            "slug": "upper"
        })).unwrap();
        assert_eq!(
            schematic_floor_navigation(&db, &current).unwrap(),
            vec![
                json!({"slug":"lower","label":"Ground","selected":false}),
                json!({"slug":"upper","label":"Upper","selected":true})
            ]
        );
    }
}
