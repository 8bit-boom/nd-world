//! image albums (app/routers/gallery.py)
use super::*;

// ── image albums (app/routers/gallery.py) ────────────────────────────────────

/// The gallery's library: albums only (image albums hold urls, not files)
pub(super) const IMAGES: Lib = Lib { section: "images", base: "/images", albums: "image_albums", items: "", files: &[], entity: false, now_playing: false, sheets: false };

/// The gallery's write check (`_require_edit_section`; no require_can_edit there)
pub(super) fn images_editor(c: &Ctx) -> Option<i64> {
    let wid = c.world_id()?;
    c.can_edit_section("images")?.then_some(wid)
}

/// Every album nested under `root` (media_albums.descendant_albums)
pub(super) fn album_descendants(c: &Ctx, table: &str, root: i64) -> Option<Vec<i64>> {
    let (mut all, mut frontier) = (vec![], vec![root]);
    while !frontier.is_empty() {
        let mut next = vec![];
        for pid in &frontier {
            let mut stmt = c.db.prepare_cached(&format!("SELECT id FROM {table} WHERE parent_id = ?1")).ok()?;
            for r in stmt.query_map([pid], |r| r.get::<_, i64>(0)).ok()? {
                next.push(r.ok()?);
            }
        }
        all.extend(next.iter().copied());
        frontier = next;
    }
    Some(all)
}

pub(super) fn image_album_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    let name = if name.is_empty() { "Untitled Album".to_string() } else { name };
    let count: i64 = c.db.query_row("SELECT COUNT(*) FROM image_albums WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if count >= 100 {
        return None;
    }
    let parent = match digit_field(f.get("parent_id").unwrap_or("")).ok()? {
        Some(pid) => Sql::Integer(lib_album(c, &IMAGES, wid, pid)?.get("id")?.as_i64()?),
        None => Sql::Null,
    };
    let id = orm::insert(&c.db, "image_albums", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("image_urls_json", s("[]")), ("parent_id", parent)])?;
    redirect(&format!("/images/albums/{id}"))
}

pub(super) fn image_album_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    lib_album(c, &IMAGES, wid, ids[0])?;
    let name = take_chars(&strip(f.get("name").unwrap_or("")), 120);
    if !name.is_empty() {
        orm::update(&c.db, "image_albums", ids[0], &[("name", s(&name))])?;
    }
    redirect(&format!("/images/albums/{}", ids[0]))
}

pub(super) fn image_album_move(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = images_editor(c)?;
    lib_album(c, &IMAGES, wid, ids[0])?;
    let raw = strip(f.get("parent_id").unwrap_or(""));
    let parent = if raw.is_empty() {
        Sql::Null
    } else {
        let pid = digit_field(&raw).ok()??; // not digits: the 400, Python's
        let np = lib_album(c, &IMAGES, wid, pid)?.get("id")?.as_i64()?;
        if np == ids[0] || album_descendants(c, "image_albums", ids[0])?.contains(&np) {
            return None;
        }
        Sql::Integer(np)
    };
    orm::update(&c.db, "image_albums", ids[0], &[("parent_id", parent)])?;
    redirect(&format!("/images/albums/{}", ids[0]))
}

pub(super) fn image_album_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    lib_album(c, &IMAGES, wid, ids[0])?;
    for d in album_descendants(c, "image_albums", ids[0])? {
        c.db.execute("DELETE FROM image_albums WHERE id = ?1", [d]).ok()?;
    }
    c.db.execute("DELETE FROM image_albums WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/images")
}

/// `_delete_one_image` (app/routers/gallery.py): one unused image of this world removed (its album links, its title, then the file once the request commits);
/// Ok(None) = done, Ok(Some((status, message))) = refused, Err = a case this port leaves to Python
pub(super) fn delete_one_image(c: &mut Ctx, wid: i64, url: &str, discovered: &[Map<String, Value>]) -> Option<Option<(u16, String)>> {
    let entry = discovered.iter().find(|e| e.get("url").and_then(|v| v.as_str()) == Some(url));
    if let Some(en) = entry {
        let uses = en.get("uses").and_then(|u| u.as_array()).cloned().unwrap_or_default();
        if !uses.is_empty() {
            let mut places = uses.iter().take(3).map(|u| u.get("label").and_then(|l| l.as_str()).unwrap_or("").to_string()).collect::<Vec<_>>().join(", ");
            if uses.len() > 3 {
                places.push_str(&format!(", and {} more", uses.len() - 3));
            }
            return Some(Some((400, format!("Still used in {} place(s) ({places}) \u{2014} remove it there first.", uses.len()))));
        }
    }
    let albums: Vec<Map<String, Value>> = {
        let mut st = c.db.prepare_cached("SELECT * FROM image_albums WHERE world_id = ?1").ok()?;
        let r = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        r
    };
    let mut found = false;
    for album in &albums {
        let urls = album_urls(album)?;
        if urls.iter().any(|u| u.as_str() == Some(url)) {
            found = true;
            let kept: Vec<Value> = urls.into_iter().filter(|u| u.as_str() != Some(url)).collect();
            orm::update(&c.db, "image_albums", album.get("id")?.as_i64()?, &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(kept))))])?;
        }
    }
    if !found && entry.is_none() {
        return Some(Some((404, "Image not found".into())));
    }
    c.db.execute("DELETE FROM media_titles WHERE world_id = ?1 AND url = ?2", rusqlite::params![wid, url]).ok()?;
    remove_upload(c, url);
    Some(None)
}

/// `POST /images/delete`: {"url"}: one unused image gone
pub(super) fn image_delete(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let b = c.json()?;
    let url = match b.get("url") {
        Some(Value::String(u)) if !u.is_empty() => u.clone(),
        _ => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Missing url")),
    };
    let discovered = crate::gallery::discover(&c.db, wid)?;
    match delete_one_image(c, wid, &url, &discovered)? {
        Some((status, msg)) => Some(crate::ai_more::detail(StatusCode::from_u16(status).ok()?, msg)),
        None => json_response(&json!({"ok": true})),
    }
}

/// `POST /images/delete-many`: {"urls": [...]}: each follows the single-image rules; the ones that cannot go are reported, never blocking the rest
pub(super) fn image_delete_many(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = images_editor(c)?;
    let b = c.json()?;
    let urls: Vec<String> = match b.get("urls") {
        Some(Value::Array(a)) if !a.is_empty() && a.len() <= 500 && a.iter().all(|u| matches!(u, Value::String(t) if !t.is_empty())) => {
            a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect()
        }
        _ => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Send up to 500 image urls")),
    };
    let discovered = crate::gallery::discover(&c.db, wid)?;
    let (mut deleted, mut skipped) = (0, vec![]);
    let mut seen: Vec<&String> = vec![];
    for url in &urls {
        if seen.contains(&url) {
            continue;
        }
        seen.push(url);
        match delete_one_image(c, wid, url, &discovered)? {
            Some((_, reason)) => skipped.push(json!({"url": url, "reason": reason})),
            None => deleted += 1,
        }
    }
    json_response(&json!({"deleted": deleted, "skipped": skipped}))
}

/// `_load_urls(album)` (stored text serde would read differently: Python's)
pub(super) fn album_urls(album: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = album.get("image_urls_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    Some(match canonical_json(raw)? {
        Value::Array(a) => a,
        _ => vec![],
    })
}

pub(super) fn image_album_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = images_editor(c)?;
    let album = lib_album(c, &IMAGES, wid, ids[0])?;
    let urls = b.get("urls")?.as_array()?.clone();
    let mut current = album_urls(&album)?;
    for u in urls {
        if u.as_str().is_some_and(|x| !x.is_empty()) && !current.contains(&u) && current.len() < 500 {
            current.push(u);
        }
    }
    let n = current.len();
    orm::update(&c.db, "image_albums", ids[0], &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    json_response(&json!({"ok": true, "count": n}))
}

pub(super) fn image_album_remove(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = images_editor(c)?;
    let album = lib_album(c, &IMAGES, wid, ids[0])?;
    let gone: Vec<Value> = match b.get("urls") {
        Some(Value::Array(a)) => a.clone(),
        _ => vec![b.get("url").cloned().unwrap_or(Value::Null)],
    };
    if gone.iter().any(|g| !(g.is_string() || g.is_null())) {
        return None; // set() of other values (unhashable, or == across types): Python's
    }
    let current: Vec<Value> = album_urls(&album)?.into_iter().filter(|u| !gone.contains(u)).collect();
    if current.iter().any(|u| !(u.is_string() || u.is_null())) {
        return None;
    }
    let n = current.len();
    orm::update(&c.db, "image_albums", ids[0], &[("image_urls_json", s(&nd_render::py_dumps(&Value::Array(current))))])?;
    json_response(&json!({"ok": true, "count": n}))
}
