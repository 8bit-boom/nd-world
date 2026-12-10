//! the AI renamer's apply / undo (app/routers/media_rename.py, app/media_rename.py)
use super::*;

// ── the AI renamer's apply / undo (app/routers/media_rename.py, app/media_rename.py) ──

/// The sections the renamer works on, by kind
pub(super) fn rename_section(kind: &str) -> Option<&'static str> {
    match kind {
        "audio" => Some("audio"),
        "video" => Some("video"),
        "image" => Some("images"),
        _ => None,
    }
}

/// `datetime.utcnow()` as the column text SQLAlchemy writes
pub(super) fn utc_now() -> String {
    orm::now_stamp()
}

/// The session's view of `media_titles` while a rename batch runs. Python's session has autoflush off: a query sees the rows as they were when the request began
/// (an attribute changed earlier in the request shows, a delete or an added row does not), and everything is written at the end. A second added title for one URL
/// is a unique-constraint failure there (its 500), so that is `None` here and the request goes to Python.
#[derive(Default)]
pub(super) struct TitleBook {
    pub(super) loaded: std::collections::HashMap<String, (i64, String, bool, bool)>, // url -> (id, title, deleted, changed)
    pub(super) adds: Vec<(String, String)>,
}

impl TitleBook {
    pub(super) fn get(&mut self, db: &Connection, wid: i64, url: &str) -> Option<(i64, String)> {
        if !self.loaded.contains_key(url) {
            if let Ok((id, title)) = db.query_row("SELECT id, title FROM media_titles WHERE world_id = ?1 AND url = ?2 LIMIT 1", rusqlite::params![wid, url], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
                self.loaded.insert(url.to_string(), (id, title, false, false));
            }
        }
        self.loaded.get(url).map(|t| (t.0, t.1.clone()))
    }
    pub(super) fn delete(&mut self, url: &str) {
        if let Some(t) = self.loaded.get_mut(url) {
            t.2 = true;
        }
    }
    pub(super) fn set(&mut self, url: &str, title: &str) {
        if let Some(t) = self.loaded.get_mut(url) {
            t.1 = title.to_string();
            t.3 = true;
        }
    }
    pub(super) fn add(&mut self, url: &str, title: &str) -> Option<()> {
        if self.adds.iter().any(|a| a.0 == url) {
            return None;
        }
        self.adds.push((url.to_string(), title.to_string()));
        Some(())
    }
    pub(super) fn commit(self, db: &Connection, wid: i64) -> Option<()> {
        for (url, title) in &self.adds {
            orm::insert(db, "media_titles", &[("world_id", Sql::Integer(wid)), ("url", s(url)), ("title", s(title))])?;
        }
        for (_, (id, title, deleted, changed)) in &self.loaded {
            if *deleted {
                db.execute("DELETE FROM media_titles WHERE id = ?1", [id]).ok()?;
            } else if *changed {
                orm::update(db, "media_titles", *id, &[("title", s(title)), ("updated_at", s(&utc_now()))])?;
            }
        }
        Some(())
    }
}

/// `POST /api/media-rename/apply` {renames:[{kind, id|url, name}], run_id?}: clips get the new name, an image a MediaTitle (an empty name clears it); every change is logged under
/// one batch id for undo. {batch_id, applied, skipped:[{ref, reason}]}
pub(super) fn media_rename_apply(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    use crate::media_rename::{py_str, stored_name};
    let world = c.p.world.clone()?;
    let wid = world.get("id")?.as_i64()?;
    let body = match json_parse_refusal(c.body, "Send a JSON body.", Some("Send a JSON object."))? {
        Some(r) => return Some(r),
        None => c.json_value()?,
    };
    let Value::Object(body) = body else { return None };
    let renames = match body.get("renames") {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        _ => return Some(bad400("Nothing to rename.")),
    };
    for r in &renames {
        let kind = r.as_object().and_then(|o| o.get("kind")).and_then(|k| k.as_str());
        match kind.and_then(rename_section) {
            Some(section) => {
                if !c.can_edit_section(section)? {
                    return Some(crate::idpages::refusal(403));
                }
            }
            None => {
                if r.as_object().and_then(|o| o.get("kind")).is_some_and(|k| !k.is_string() && !k.is_null()) {
                    return None; // a kind that is not text: `kind not in SECTION` hashes it, Python's
                }
                return Some(crate::idpages::refusal(403));
            }
        }
    }
    if renames.len() > 500 {
        return Some(bad400("At most 500 renames at a time."));
    }
    let batch = format!("{:016x}", rand::random::<u64>());
    let user_id = c.p.user_id;
    let (mut applied, mut skipped) = (0i64, vec![]);
    let skip = |skipped: &mut Vec<Value>, r: &str, reason: &str| skipped.push(json!({"ref": r.chars().take(120).collect::<String>(), "reason": reason}));
    let mut known: Option<Vec<(String, String)>> = None; // {url: the name it shows now}
    let mut book = TitleBook::default();
    for entry in &renames {
        let Some(e) = entry.as_object() else {
            skip(&mut skipped, &py_str(entry), "Not a rename.");
            continue;
        };
        let name = match e.get("name") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
            Some(Value::String(s)) => stored_name(s),
            _ => return None,
        };
        let kind = e.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "audio" | "video" => {
                let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
                let id = match e.get("id").map(py_int_value) {
                    Some(Ok(i)) => Some(i),
                    Some(Err(PyErr::Unsure)) => return None,
                    _ => None,
                };
                let row = id.and_then(|i| c.db.query_row(&format!("SELECT id, name FROM {table} WHERE id = ?1 AND world_id = ?2"), rusqlite::params![i, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok());
                let idtext = e.get("id").map(py_str).unwrap_or_else(|| "None".into());
                match row {
                    None => skip(&mut skipped, &format!("{kind} {idtext}"), "Not found in this world."),
                    Some((rid, _)) if name.is_empty() => skip(&mut skipped, &format!("{kind} {rid}"), "A name cannot be empty."),
                    Some((rid, old)) if old.as_deref() == Some(name.as_str()) => {
                        let _ = old;
                        skip(&mut skipped, &format!("{kind} {rid}"), "Already has that name.")
                    }
                    Some((rid, old)) => {
                        orm::insert(&c.db, "media_rename_log", &[("world_id", Sql::Integer(wid)), ("batch_id", s(&batch)), ("kind", s(kind)), ("ref_id", Sql::Integer(rid)),
                            ("old_name", s(old.as_deref().unwrap_or(""))), ("new_name", s(&name)), ("user_id", Sql::Integer(user_id))])?;
                        orm::update(&c.db, table, rid, &[("name", s(&name))])?;
                        applied += 1;
                    }
                }
            }
            "image" => {
                if known.is_none() {
                    known = Some(known_image_names(&c.db, wid)?);
                }
                let list = known.as_mut()?;
                let Some(url) = e.get("url").and_then(|u| u.as_str()).filter(|u| list.iter().any(|k| k.0 == *u)).map(str::to_string) else {
                    if e.get("url").is_some_and(|u| u.is_array() || u.is_object()) {
                        return None; // `url not in dict` hashes it
                    }
                    skip(&mut skipped, &e.get("url").map(py_str).unwrap_or_else(|| "None".into()), "Not an image of this world.");
                    continue;
                };
                let existing = book.get(&c.db, wid, &url);
                if name.is_empty() {
                    let Some((_, title)) = existing else {
                        skip(&mut skipped, &url, "It has no chosen title to clear.");
                        continue;
                    };
                    orm::insert(&c.db, "media_rename_log", &[("world_id", Sql::Integer(wid)), ("batch_id", s(&batch)), ("kind", s("image")), ("ref_url", s(&url)),
                        ("old_name", s(&title)), ("new_name", s("")), ("user_id", Sql::Integer(user_id))])?;
                    book.delete(&url);
                    applied += 1;
                    continue;
                }
                if list.iter().find(|k| k.0 == url).map(|k| k.1.as_str()) == Some(name.as_str()) {
                    skip(&mut skipped, &url, "Already has that name.");
                    continue;
                }
                orm::insert(&c.db, "media_rename_log", &[("world_id", Sql::Integer(wid)), ("batch_id", s(&batch)), ("kind", s("image")), ("ref_url", s(&url)),
                    ("old_name", s(existing.as_ref().map(|t| t.1.as_str()).unwrap_or(""))), ("new_name", s(&name)), ("user_id", Sql::Integer(user_id))])?;
                if let Some(k) = list.iter_mut().find(|k| k.0 == url) {
                    k.1 = name.clone();
                }
                match existing {
                    Some(_) => book.set(&url, &name),
                    None => book.add(&url, &name)?,
                }
                applied += 1;
            }
            _ => {
                let r = match (e.get("id").filter(|v| py_truthy(Some(v))), e.get("url")) {
                    (Some(v), _) => py_str(v),
                    (None, Some(u)) => py_str(u),
                    (None, None) => "None".into(),
                };
                skip(&mut skipped, &r, "Unknown kind.");
            }
        }
    }
    book.commit(&c.db, wid)?;
    // the proposals came from a background run: they are dealt with now
    if let Some(run_id) = body.get("run_id").filter(|v| !v.is_null()) {
        forget_rename_results(&c.db, wid, run_id, &renames)?;
    }
    json_response(&json!({"batch_id": batch, "applied": applied, "skipped": skipped}))
}

/// `all_world_image_urls`: [(url, the name it shows)] for every image in use or in an album, sorted by URL
pub(super) fn known_image_names(db: &Connection, wid: i64) -> Option<Vec<(String, String)>> {
    let mut names: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for e in crate::gallery::discover(db, wid)? {
        let u = e.get("url")?.as_str()?.to_string();
        names.insert(u, match e.get("name") { Some(Value::String(s)) => s.clone(), _ => return None });
    }
    let overrides = crate::gallery::title_overrides(db, wid)?;
    let mut st = db.prepare_cached("SELECT image_urls_json FROM image_albums WHERE world_id = ?1").ok()?;
    let albums: Vec<Option<String>> = st.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    for raw in albums {
        let urls = match serde_json::from_str::<Value>(raw.as_deref().filter(|r| !r.is_empty()).unwrap_or("[]")) { Ok(Value::Array(a)) => a, _ => vec![] };
        for u in urls {
            let Value::String(u) = u else { continue };
            if !names.contains_key(&u) {
                let name = match overrides.get(&u).filter(|v| py_truthy(Some(v))) {
                    Some(Value::String(t)) => t.clone(),
                    Some(_) => return None,
                    None => crate::gallery::display_name(&u, &[])?,
                };
                names.insert(u, name);
            }
        }
    }
    Some(names.into_iter().collect())
}

/// `forget_results`: drop dealt-with proposals from the run, and a finished run with nothing left to review. A missing / foreign / malformed id is ignored.
pub(super) fn forget_rename_results(db: &Connection, wid: i64, run_id: &Value, refs: &[Value]) -> Option<()> {
    use crate::media_rename::py_str;
    let id = match py_int_value(run_id) {
        Ok(i) => i,
        Err(PyErr::Unsure) => return None,
        Err(_) => return Some(()),
    };
    let Some((rid, status, results)) = db.query_row("SELECT id, status, results_json FROM media_rename_runs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))).ok() else { return Some(()) };
    let key = |v: &Value| -> Option<String> {
        let o = v.as_object()?;
        let kind = o.get("kind").map(py_str).unwrap_or_else(|| "None".into());
        let which = if o.get("kind").and_then(|k| k.as_str()) == Some("image") { o.get("url") } else { o.get("id") };
        Some(format!("{kind}:{}", which.map(py_str).unwrap_or_else(|| "None".into())))
    };
    let gone: Vec<String> = refs.iter().filter_map(key).collect();
    let text = results.filter(|t| !t.is_empty()).unwrap_or_else(|| "[]".into());
    if !plain_numbers(text.as_bytes()) {
        return None;
    }
    let Ok(Value::Array(all)) = serde_json::from_str::<Value>(&text) else { return None };
    let mut kept = vec![];
    for r in all {
        match key(&r) {
            Some(k) if gone.contains(&k) => {}
            Some(_) => kept.push(r),
            None => return None, // `.get` on a non-dict: Python's own failure
        }
    }
    let in_progress = matches!(status.as_deref(), Some("pending" | "running"));
    if kept.is_empty() && !in_progress {
        db.execute("DELETE FROM media_rename_runs WHERE id = ?1", [rid]).ok()?;
    } else {
        orm::update(db, "media_rename_runs", rid, &[("results_json", s(&nd_render::py_dumps(&Value::Array(kept))))])?;
    }
    Some(())
}

/// `POST /api/media-rename/undo` {batch_id}: put a batch back; items renamed again since are left and listed
pub(super) fn media_rename_undo(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let world = c.p.world.clone()?;
    let wid = world.get("id")?.as_i64()?;
    let mut any = false;
    for section in ["audio", "video", "images"] {
        any |= c.can_edit_section(section)?;
    }
    if !any {
        return Some(crate::idpages::refusal(403));
    }
    let body = match json_parse_refusal(c.body, "Send a JSON body.", Some("Send a JSON object."))? {
        Some(r) => return Some(r),
        None => c.json_value()?,
    };
    let Value::Object(body) = body else { return None };
    let batch = match body.get("batch_id") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => String::new(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    if batch.is_empty() {
        return Some(bad400("Say which batch to undo."));
    }
    let mut st = c.db.prepare_cached("SELECT id, kind, ref_id, ref_url, old_name, new_name FROM media_rename_log WHERE world_id = ?1 AND batch_id = ?2 AND undone_at IS NULL").ok()?;
    type LogRow = (i64, String, Option<i64>, Option<String>, Option<String>, Option<String>);
    let logs: Vec<LogRow> = st.query_map(rusqlite::params![wid, batch], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(st);
    let (mut restored, mut skipped) = (0i64, vec![]);
    let mut book = TitleBook::default();
    for (lid, kind, ref_id, ref_url, old, new) in logs {
        if kind == "audio" || kind == "video" {
            let table = if kind == "audio" { "audio_clips" } else { "video_clips" };
            let row = c.db.query_row(&format!("SELECT id, name FROM {table} WHERE id = ?1 AND world_id = ?2"), rusqlite::params![ref_id, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok();
            match row {
                Some((rid, name)) if name == new => {
                    orm::update(&c.db, table, rid, &[("name", s(old.as_deref().unwrap_or("")))])?;
                    restored += 1;
                }
                other => skipped.push(json!({"ref": format!("{kind} {}", ref_id.map(|i| i.to_string()).unwrap_or_else(|| "None".into())),
                    "reason": if other.is_some() { "It was renamed again since." } else { "It no longer exists." }})),
            }
        } else {
            let url = ref_url.clone().unwrap_or_default();
            let title = if ref_url.is_some() { book.get(&c.db, wid, &url) } else { None };
            let current = title.as_ref().map(|t| t.1.clone()).unwrap_or_default();
            if Some(current.as_str()) == new.as_deref() {
                match (old.as_deref().filter(|o| !o.is_empty()), title) {
                    (Some(o), Some(_)) => book.set(&url, o),
                    (Some(o), None) => book.add(ref_url.as_deref()?, o)?,
                    (None, Some(_)) => book.delete(&url),
                    (None, None) => {}
                }
                restored += 1;
            } else {
                skipped.push(json!({"ref": ref_url.clone().unwrap_or_else(|| "None".into()), "reason": "It was renamed again since."}));
            }
        }
        orm::update(&c.db, "media_rename_log", lid, &[("undone_at", s(&utc_now()))])?;
    }
    book.commit(&c.db, wid)?;
    json_response(&json!({"restored": restored, "skipped": skipped}))
}

pub(super) fn map_rename(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = strip(f.get("name")?);
    let (jf, mut data) = own_map(c, slug)?;
    if name.is_empty() {
        return None;
    }
    data.insert("name".into(), Value::String(name));
    std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
    redirect("/maps")
}

/// Where `back` sends the GM after a folder change (app/main.py `_back_to_folder`): `/maps?folder=<quote(f)>` or `/maps`
pub(super) fn back_to_folder(back: &str) -> Option<Response<Body>> {
    let f = crate::map_folders::norm(back);
    if f.is_empty() {
        return redirect("/maps");
    }
    let mut q = String::new();
    for b in f.bytes() {
        if b.is_ascii_alphanumeric() || b"_.-~/".contains(&b) {
            q.push(b as char);
        } else {
            q.push_str(&format!("%{b:02X}"));
        }
    }
    redirect(&format!("/maps?folder={q}"))
}

/// `POST /maps/<slug>/folder` (app/main.py `map_set_folder`): file an image map in a folder (blank = the top level)
pub(super) fn map_set_folder(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let (folder, back) = (f.get("folder").unwrap_or("").to_string(), f.get("back").unwrap_or("").to_string());
    let (jf, mut data) = own_map(c, slug)?;
    let new = crate::map_folders::norm(&folder);
    if new.is_empty() {
        data.remove("folder");
    } else {
        data.insert("folder".into(), Value::String(new));
    }
    std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
    back_to_folder(&back)
}

/// `POST /maps/schematic/<slug>/folder` (app/main.py `schematic_set_folder`)
pub(super) fn sc_set_folder(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let (folder, back) = (f.get("folder").unwrap_or("").to_string(), f.get("back").unwrap_or("").to_string());
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    if sc.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_section("maps")? {
        return None;
    }
    let new = crate::map_folders::norm(&folder);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("folder", if new.is_empty() { Sql::Null } else { s(&new) })])?;
    back_to_folder(&back)
}

/// `POST /map-folders/rename` (app/main.py `map_folder_rename`): every map and schematic under folder `old` follows it to `new`
pub(super) fn map_folder_rename(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("maps")? {
        return None;
    }
    let old = crate::map_folders::norm(f.get("old").unwrap_or(""));
    let new = crate::map_folders::norm(f.get("new").unwrap_or(""));
    if old.is_empty() || new == old || new.starts_with(&format!("{old}/")) {
        return None; // the 400s: Python's
    }
    for (slug, mut data) in crate::maps::world_maps(&c.db, c.cfg, wid)? {
        let cur = data.get("folder").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(to) = crate::map_folders::moved(cur, &old, &new) {
            if to.is_empty() {
                data.remove("folder");
            } else {
                data.insert("folder".into(), Value::String(to));
            }
            let jf = crate::maps::maps_dir(c.cfg)?.join(format!("{slug}.json"));
            std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
        }
    }
    let mut st = c.db.prepare_cached("SELECT id, folder FROM schematics WHERE world_id = ?1").ok()?;
    let rows: Vec<(i64, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(st);
    for (id, cur) in rows {
        if let Some(to) = crate::map_folders::moved(cur.as_deref().unwrap_or(""), &old, &new) {
            orm::update(&c.db, "schematics", id, &[("folder", if to.is_empty() { Sql::Null } else { s(&to) })])?;
        }
    }
    back_to_folder(&new)
}

pub(super) fn map_delete(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (jf, _) = own_map(c, slug)?;
    c.db.execute("DELETE FROM cartographer_links WHERE world_id = ?1 AND kind = 'map' AND slug = ?2",
        rusqlite::params![c.world_id()?, slug]).ok()?;
    let _ = c.db.execute("DELETE FROM entity_map_links WHERE world_id = ?1 AND kind = 'map' AND ref = ?2", rusqlite::params![c.world_id()?, slug]);
    c.db.execute("DELETE FROM map_overlays WHERE id = (SELECT id FROM map_overlays WHERE slug = ?1 ORDER BY id LIMIT 1)", [slug]).ok()?;
    c.removals.push(jf);
    let dir = c.cfg.db_path.parent()?.join("uploads").join("maps");
    for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
        let img = dir.join(format!("{slug}{ext}"));
        if img.exists() {
            c.removals.push(img);
        }
    }
    redirect("/maps")
}

/// `/maps/<slug>/upload`: the slug
pub(super) fn map_upload_slug(path: &str) -> Option<String> {
    let slug = path.strip_prefix("/maps/")?.strip_suffix("/upload")?;
    (!slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')).then(|| slug.to_string())
}

pub(super) const MAP_EXTS: [&str; 6] = [".jpg", ".jpeg", ".png", ".gif", ".webp", ".avif"];

pub(super) fn map_uploads(c: &Ctx) -> Option<std::path::PathBuf> {
    let dir = c.cfg.db_path.parent()?.join("uploads").join("maps");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// A FastAPI `int` form field: missing / empty -> the default; plain digits -> the number; anything else (pydantic's own reading): Python's
pub(super) fn form_plain_int(f: &Form, k: &str, default: i64) -> Option<i64> {
    match f.get(k).filter(|v| !v.is_empty()) {
        None => Some(default),
        Some(v) => {
            let body = v.strip_prefix('-').unwrap_or(v);
            if body.is_empty() || body.len() > 15 || !body.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            v.parse().ok()
        }
    }
}

pub(super) fn map_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let (f, file) = form_and_file(c, "image_file")?;
    let name = f.get("name").filter(|n| !n.is_empty())?.to_string();
    let (width, height) = (form_plain_int(&f, "width", 3072)?, form_plain_int(&f, "height", 3072)?);
    let wid = c.world_id()?;
    if !c.can_edit_section("maps")? {
        return None;
    }
    let mut slug = String::new();
    for ch in strip(&crate::textfold::ascii_fold(&name)).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    let slug = if slug.is_empty() { "map".to_string() } else { slug };
    let dir = crate::maps::maps_dir(c.cfg)?;
    std::fs::create_dir_all(&dir).ok()?;
    let (base, mut slug, mut i) = (slug.clone(), slug, 2);
    while dir.join(format!("{slug}.json")).exists() {
        slug = format!("{base}-{i}");
        i += 1;
    }
    // the picture first: one over the limit is Python's 413 (Python has written the map file by then - its own answer)
    let mut copy: Option<(std::path::PathBuf, Option<std::path::PathBuf>)> = None;
    if let Some(pick) = &file {
        let fname = pick.filename(c)?.to_string();
        if !fname.is_empty() {
            let ext = py_suffix_lower(&fname)?;
            if MAP_EXTS.contains(&ext.as_str()) {
                if pick.len(c)? as i64 > general_cap(c)? {
                    return None;
                }
                copy = Some((map_uploads(c)?.join(format!("{slug}{ext}")), None));
            }
        }
    }
    let url = strip(f.get("image_url").unwrap_or(""));
    if file.as_ref().map_or(true, |p| p.filename(c).map_or(true, str::is_empty)) && !url.is_empty() {
        if let Some(rel) = url.strip_prefix("/uploads/") {
            let root = c.cfg.db_path.parent()?.join("uploads");
            if let (Ok(cand), Ok(root)) = (root.join(rel).canonicalize(), root.canonicalize()) {
                let ext = cand.extension().and_then(|e| e.to_str()).map(|e| format!(".{}", e.to_lowercase())).unwrap_or_default();
                if cand.starts_with(&root) && cand.is_file() && MAP_EXTS.contains(&ext.as_str()) {
                    copy = Some((map_uploads(c)?.join(format!("{slug}{ext}")), Some(cand)));
                }
            }
        }
    }
    let jf = dir.join(format!("{slug}.json"));
    let mut doc = json!({"name": name, "world_id": wid, "width": width, "height": height, "markers": []});
    let folder = crate::map_folders::norm(f.get("folder").unwrap_or(""));
    if !folder.is_empty() {
        doc["folder"] = json!(folder);
    }
    if let Some(g) = crate::grp::new_map_group(&c.db) {
        doc["group_id"] = json!(g); // a group's table: the map belongs to the group that made it
    }
    std::fs::write(&jf, nd_render::py_dumps(&doc)).ok()?;
    c.created.push(jf.clone());
    if let Some((dest, src)) = copy {
        match src {
            Some(src) => {
                std::fs::copy(&src, &dest).ok()?;
                if let Ok(m) = std::fs::metadata(&src).and_then(|m| m.modified()) {
                    let _ = std::fs::File::options().write(true).open(&dest).and_then(|fh| fh.set_modified(m));
                }
            }
            None => file.as_ref()?.write_to(c, &dest)?,
        }
        if want(f.get("match_size")) {
            if let Some((w, h)) = fit_map_size(&dest) {
                doc["width"] = json!(w);
                doc["height"] = json!(h);
                std::fs::write(&jf, nd_render::py_dumps(&doc)).ok()?;
            }
        }
        c.created.push(dest);
    }
    redirect(&format!("/maps/{slug}"))
}

/// `_fit_map_size` (app/main.py): the picture's own size, the longer side cut to 8000, each side at least 200; None when it can't be read
pub(super) fn fit_map_size(path: &std::path::Path) -> Option<(i64, i64)> {
    let (w, h) = image::image_dimensions(path).ok()?;
    let (mut w, mut h) = (w as i64, h as i64);
    if w < 1 || h < 1 {
        return None;
    }
    let m = w.max(h);
    if m > 8000 {
        w = w * 8000 / m;
        h = h * 8000 / m;
    }
    Some((w.max(200), h.max(200)))
}

/// Python's `_want`: a checkbox value that means yes
pub(super) fn want(v: Option<&str>) -> bool {
    matches!(v.unwrap_or("").trim().to_lowercase().as_str(), "1" | "on" | "true" | "yes")
}

pub(super) fn map_upload(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let up = c.upload.as_ref()?;
    if up.form.0.iter().any(|(k, _)| k != "match_size") || up.form.0.len() > 1 || up.files.len() != 1 || up.files[0].name != "file" {
        return None;
    }
    let fit = want(up.form.get("match_size"));
    let fname = up.files[0].filename.clone();
    let len = up.files[0].len;
    let (jf, mut data) = own_map(c, slug)?;
    let ext = py_suffix_lower(&fname)?;
    if !MAP_EXTS.contains(&ext.as_str()) || len as i64 > general_cap(c)? {
        return None;
    }
    let dir = map_uploads(c)?;
    // the new picture goes to a side name first; the old ones (and a same-named one) go after the commit
    let tmp = dir.join(format!(".{slug}{ext}.gw-{}", std::process::id()));
    FilePick::Disk(0).write_to(c, &tmp)?;
    c.created.push(tmp.clone());
    for old in MAP_EXTS {
        let p = dir.join(format!("{slug}{old}"));
        if p.exists() && old != ext {
            c.removals.push(p);
        }
    }
    let dest = dir.join(format!("{slug}{ext}"));
    std::fs::rename(&tmp, &dest).ok()?;
    if fit {
        if let Some((w, h)) = fit_map_size(&dest) {
            data.insert("width".into(), json!(w));
            data.insert("height".into(), json!(h));
            std::fs::write(&jf, nd_render::py_dumps(&Value::Object(data))).ok()?;
        }
    }
    redirect("/maps")
}

/// The schematic editor's two uploads: `/maps/schematic/<slug>/upload` (the background picture) and `/embed-image`
pub(super) fn sc_upload_route(path: &str) -> Option<(SlugHandler, String)> {
    let rest = path.strip_prefix("/maps/schematic/")?;
    let (slug, h) = if let Some(s) = rest.strip_suffix("/upload") {
        (s, sc_upload as SlugHandler)
    } else {
        (rest.strip_suffix("/embed-image")?, sc_embed_image as SlugHandler)
    };
    (!slug.is_empty() && !slug.contains('/')).then(|| (h, slug.to_string()))
}

/// The one `file` part with an allowed picture extension and within the upload limit: (pick, ext)
pub(super) fn sc_picture(c: &Ctx) -> Option<(FilePick, String, String)> {
    let (f, pick) = form_and_file(c, "file")?;
    if !f.0.is_empty() {
        return None;
    }
    let pick = pick?;
    let fname = pick.filename(c)?.to_string();
    let ext = py_suffix_lower(&fname)?;
    if !MAP_EXTS.contains(&ext.as_str()) || pick.len(c)? as i64 > general_cap(c)? {
        return None;
    }
    Some((pick, ext, fname))
}

/// `schematic_upload_image`: the map's background picture, stored as uploaded at uploads/schematics/<slug><ext> (any other extension's
/// copy removed)
pub(super) fn sc_upload(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let (pick, ext, _) = sc_picture(c)?;
    let dir = c.cfg.db_path.parent()?.join("uploads").join("schematics");
    std::fs::create_dir_all(&dir).ok()?;
    let tmp = dir.join(format!(".{slug}{ext}.gw-{}", std::process::id()));
    pick.write_to(c, &tmp)?;
    c.created.push(tmp.clone());
    for old in MAP_EXTS {
        let p = dir.join(format!("{slug}{old}"));
        if p.exists() && old != ext {
            c.removals.push(p);
        }
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("image_url", s(&format!("/uploads/schematics/{slug}{ext}")))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    std::fs::rename(&tmp, dir.join(format!("{slug}{ext}"))).ok()?;
    redirect(&format!("/maps/schematic/{slug}"))
}

/// `schematic_embed_image`: a picture placed on the map, stored under a unique name (nothing in the database changes)
pub(super) fn sc_embed_image(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    sc_for_manager(c, slug)?;
    let (pick, ext, fname) = sc_picture(c)?;
    let dir = c.cfg.db_path.parent()?.join("uploads").join("schematics").join("embeds");
    std::fs::create_dir_all(&dir).ok()?;
    let name = unique_upload_filename(&fname, &ext)?;
    let dest = dir.join(&name);
    pick.write_to(c, &dest)?;
    c.created.push(dest);
    json_response(&json!({"url": format!("/uploads/schematics/embeds/{name}")}))
}
