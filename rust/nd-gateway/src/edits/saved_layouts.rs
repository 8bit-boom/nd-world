//! saved layouts (app/view_prefs.py, app/routers/view_prefs_api.py)
use super::*;

// ── saved layouts (app/view_prefs.py, app/routers/view_prefs_api.py) ─────────

/// A section's spec from app_data.json (view_prefs.SECTIONS)
pub(super) fn view_section(section: &str) -> Option<&'static Map<String, Value>> {
    nd_render::app::data().get("view_sections")?.get(section)?.as_object()
}

pub(super) fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// Python's `str(v)` of a JSON scalar ("" can never be produced by a list / dict, which never match an allowed value)
pub(super) fn py_str_value(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::Bool(b)) => (if *b { "True" } else { "False" }).into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => n.as_f64().map(nd_render::py_float_repr).unwrap_or_default(),
        },
        Some(_) => "\u{0}".into(),
    }
}

pub(super) fn id_ok(x: &str) -> bool {
    (1..=40).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// `view_prefs.clean(section, raw)`; None for an unknown section or a value this port reads differently
pub(super) fn view_clean(section: &str, raw: Option<&Value>) -> Option<Value> {
    let s = view_section(section)?;
    let empty = Map::new();
    let raw = raw.and_then(|v| v.as_object()).unwrap_or(&empty);
    let modes = str_list(s.get("modes"));
    let mode = raw.get("mode").and_then(|v| v.as_str()).filter(|m| modes.iter().any(|x| x == m)).map(str::to_string)
        .unwrap_or_else(|| s.get("default").and_then(|v| v.as_str()).unwrap_or("").to_string());
    let size = match raw.get("size").map(py_int_value) {
        Some(Ok(n)) => n,
        Some(Err(PyErr::Unsure)) => return None,
        _ => 2,
    };
    let size = if (1..=3).contains(&size) { size } else { 2 };
    let sorts = str_list(s.get("sorts"));
    let default_sort = s.get("default_sort").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let sort = match raw.get("sort") {
        Some(Value::String(x)) => {
            let (desc, key) = match x.strip_prefix('-') { Some(k) => (true, k), None => (false, x.as_str()) };
            if sorts.iter().any(|k| k == key) { format!("{}{key}", if desc { "-" } else { "" }) } else { default_sort }
        }
        _ => default_sort, // str() of anything else is never a sort key
    };
    let groups = str_list(s.get("groups"));
    let group = match raw.get("group") {
        Some(Value::String(g)) if groups.iter().any(|x| x == g) => g.clone(),
        Some(Value::String(g)) if g.is_empty() => String::new(),
        _ => s.get("default_group").and_then(|v| v.as_str()).unwrap_or("").to_string(),
    };
    let allowed_filters = str_list(s.get("filters"));
    let mut filters: Vec<String> = vec![];
    for f in str_list(raw.get("filters")) {
        if allowed_filters.contains(&f) && !filters.contains(&f) {
            filters.push(f);
        }
    }
    if let Some(cap) = s.get("max_filters").and_then(|v| v.as_u64()) {
        filters.truncate(cap as usize);
    }
    let mut out = Map::new();
    out.insert("mode".into(), json!(mode));
    out.insert("size".into(), json!(size));
    out.insert("sort".into(), json!(sort));
    out.insert("group".into(), json!(group));
    out.insert("filters".into(), json!(filters));
    let ids = |v: Option<&Value>, cap: usize| -> Vec<String> {
        let mut got: Vec<String> = vec![];
        for x in v.and_then(|x| x.as_array()).cloned().unwrap_or_default() {
            if let Some(x) = x.as_str().filter(|x| id_ok(x)) {
                if !got.iter().any(|g| g == x) {
                    got.push(x.to_string());
                }
            }
        }
        got.truncate(cap);
        got
    };
    if let Some(order) = nd_render::app::data().get("view_lists_order")?.get(section).and_then(|v| v.as_array()) {
        for name in order.iter().filter_map(|v| v.as_str()) {
            let cap = s.get("lists")?.get(name)?.as_u64()? as usize;
            out.insert(name.into(), json!(ids(raw.get(name), cap)));
        }
    }
    if let Some(order) = nd_render::app::data().get("view_options_order")?.get(section).and_then(|v| v.as_array()) {
        let given = raw.get("options").and_then(|v| v.as_object()).unwrap_or(&empty);
        let mut opts = Map::new();
        for k in order.iter().filter_map(|v| v.as_str()) {
            let allowed = str_list(s.get("options")?.get(k));
            let v = py_str_value(given.get(k));
            opts.insert(k.into(), json!(if allowed.contains(&v) { v } else { allowed.first()?.clone() }));
        }
        out.insert("options".into(), Value::Object(opts));
        out.insert("pins".into(), json!(ids(raw.get("pins"), s.get("max_pins").and_then(|v| v.as_u64()).unwrap_or(6) as usize)));
    }
    Some(Value::Object(out))
}

pub(super) fn view_pref_save(c: &mut Ctx, section: &str) -> Option<Response<Body>> {
    // a section Python does not know: its 404 "Unknown section" (names the path filter would not read as one are Python's already)
    if view_section(section).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown section"));
    }
    let raw: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let cleaned = view_clean(section, Some(&raw))?;
    let text = nd_render::py_dumps(&cleaned);
    let row: Option<i64> = c.db.query_row("SELECT id FROM user_view_prefs WHERE user_id = ?1 AND section = ?2 LIMIT 1", rusqlite::params![c.p.user_id, section], |r| r.get(0)).ok();
    match row {
        Some(id) => {
            orm::update(&c.db, "user_view_prefs", id, &[("prefs_json", s(&text))])?;
        }
        None => {
            orm::insert(&c.db, "user_view_prefs", &[("user_id", Sql::Integer(c.p.user_id)), ("section", s(section)), ("prefs_json", s(&text))])?;
        }
    }
    if section == "site" {
        // site_layout.remember: the session carries {options, pins, at, uid}, re-signed like Starlette sends it
        let uid = c.p.user_id;
        let at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let value = cleaned.clone();
        let line = crate::auth::resign(c.cfg, c.headers, move |sess| {
            sess.insert("site_layout".into(), json!({"options": value.get("options"), "pins": value.get("pins"), "at": at, "uid": uid}));
        })?;
        let mut r = json_response(&cleaned)?;
        if let Ok(v) = line.parse() {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
        return Some(r);
    }
    json_response(&cleaned)
}

/// `view_prefs.PRESETS[id]["sets"]`: (section, what the preset sets) - a map of site options, or the mode of the other sections
pub(super) fn preset_sets(id: &str) -> Option<Vec<(&'static str, Value)>> {
    Some(match id {
        "table_night" => vec![("site", json!({"nav": "rail", "density": "compact"})), ("cockpit", json!("rail")), ("combat", json!("compact"))],
        "prep" => vec![("site", json!({"width": "wide"})), ("entity_page", json!("cols")), ("facts", json!("table"))],
        "player_phone" => vec![("site", json!({"nav": "bottom", "density": "touch"})), ("hub", json!("play")), ("entity_page", json!("tabs")), ("recap", json!("sections"))],
        "reading" => vec![("site", json!({"width": "reading"})), ("entity_page", json!("reader")), ("rules", json!("book"))],
        _ => return None,
    })
}

/// Whether `view_prefs.PRESETS` has this preset
pub(crate) fn preset_known(id: &str) -> bool {
    preset_sets(id).is_some()
}

/// `apply_preset(db, user_id, preset_id)`: save every layout a preset sets for one person (merged onto what they had); {section: cleaned}.
/// None: a preset Python does not know, or a stored row this port reads differently
pub(crate) fn apply_preset(db: &Connection, uid: i64, id: &str) -> Option<Map<String, Value>> {
    let sets = preset_sets(id)?;
    let stored = |section: &str| -> Option<Option<Value>> {
        let raw: Option<Option<String>> = db.query_row("SELECT prefs_json FROM user_view_prefs WHERE user_id = ?1 AND section = ?2 LIMIT 1", rusqlite::params![uid, section], |r| r.get(0)).ok();
        let Some(raw) = raw else { return Some(None) };
        let text = raw.filter(|t| !t.is_empty()).unwrap_or_else(|| "{}".into());
        if !plain_numbers(text.as_bytes()) {
            return None;
        }
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => Some(Some(view_clean(section, Some(&v))?)),
            Err(_) => Some(None), // unreadable rows are skipped (saved_for)
        }
    };
    let mut choices = Map::new();
    for (section, val) in &sets {
        let base = match stored(section)? {
            Some(cur) if cur.as_object().is_some_and(|o| !o.is_empty()) => cur,
            _ => view_clean(section, Some(&json!({})))?,
        };
        let mut base = base.as_object()?.clone();
        if *section == "site" {
            let mut options = base.get("options").and_then(|o| o.as_object()).cloned().unwrap_or_default();
            for (k, v) in val.as_object()? {
                options.insert(k.clone(), v.clone());
            }
            base.insert("options".into(), Value::Object(options));
        } else {
            base.insert("mode".into(), val.clone());
        }
        choices.insert(section.to_string(), view_clean(section, Some(&Value::Object(base)))?);
    }
    for (section, cleaned) in &choices {
        let text = nd_render::py_dumps(cleaned);
        let row: Option<i64> = db.query_row("SELECT id FROM user_view_prefs WHERE user_id = ?1 AND section = ?2 LIMIT 1", rusqlite::params![uid, section], |r| r.get(0)).ok();
        match row {
            Some(rid) => {
                orm::update(db, "user_view_prefs", rid, &[("prefs_json", s(&text))])?;
            }
            None => {
                orm::insert(db, "user_view_prefs", &[("user_id", Sql::Integer(uid)), ("section", s(section)), ("prefs_json", s(&text))])?;
            }
        }
    }
    Some(choices)
}

/// `POST /api/view-prefs/preset/<id>` (app/routers/view_prefs_api.py `view_prefs_preset`): one click, several of the person's own layouts - merged onto what
/// they had and saved; the site layout rides in the session. Answers {section: cleaned choice}.
pub(super) fn view_pref_preset(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if preset_sets(id).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown preset"));
    }
    let uid = c.p.user_id;
    let choices = apply_preset(&c.db, uid, id)?;
    let mut r = json_response(&Value::Object(choices.clone()))?;
    if let Some(site) = choices.get("site") {
        let at = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let value = site.clone();
        let line = crate::auth::resign(c.cfg, c.headers, move |sess| {
            sess.insert("site_layout".into(), json!({"options": value.get("options"), "pins": value.get("pins"), "at": at, "uid": uid}));
        })?;
        r.headers_mut().append(header::SET_COOKIE, line.parse().ok()?);
    }
    Some(r)
}

pub(super) fn view_pref_reset(c: &mut Ctx, section: &str) -> Option<Response<Body>> {
    if view_section(section).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown section"));
    }
    c.db.execute("DELETE FROM user_view_prefs WHERE user_id = ?1 AND section = ?2", rusqlite::params![c.p.user_id, section]).ok()?;
    if section == "site" {
        // site_layout.forget: the key out of the session, which Starlette then re-signs
        let line = crate::auth::resign(c.cfg, c.headers, |sess| {
            sess.shift_remove("site_layout");
        })?;
        let mut r = json_response(&json!({"reset": section}))?;
        if let Ok(v) = line.parse() {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
        return Some(r);
    }
    json_response(&json!({"reset": section}))
}

/// `DELETE /api/ai/imagegen/jobs/<id>` (app/routers/ai.py `api_imagegen_job_delete`, image_jobs.delete_job): a finished job's row gone with the
/// pictures it made (and their previews) unless a starred image still points at one; a job in progress is Python's 400
pub(super) fn imagegen_job_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    image_job_delete(c, id, false)
}

/// `DELETE /api/ai/imagegen/player/jobs/<id>`: the same for a player's own job (the world must allow players; someone else's job is a 404)
pub(super) fn imagegen_player_job_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm && !py_truthy(c.p.world.as_ref().and_then(|w| w.get("players_can_use_image_gen"))) {
        return Some(crate::idpages::refusal(403));
    }
    image_job_delete(c, id, true)
}

pub(super) fn image_job_delete(c: &mut Ctx, id: &str, own_only: bool) -> Option<Response<Body>> {
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let uid = if own_only && !c.p.is_gm { c.p.user_id } else { -1 };
    let job = c.db.query_row("SELECT status, result_urls_json, params_json FROM image_jobs WHERE id = ?1 AND world_id = ?2 AND (?3 = -1 OR created_by_user_id = ?3)", rusqlite::params![id, wid, uid],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?))).ok();
    let Some((status, urls, params)) = job else { return Some(crate::idpages::refusal(404)) };
    if matches!(status.as_deref(), Some("pending" | "generating")) {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Job is still in progress \u{2014} cancel it first"));
    }
    // _delete_job_image_files: unreadable result JSON, no urls or no uploads_dir leaves the files alone
    let mut doomed = vec![];
    let list = match serde_json::from_str::<Value>(urls.as_deref().filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(l)) => l,
        Ok(Value::Null) | Err(_) => vec![],
        Ok(_) => return None, // a non-list result: Python's iteration
    };
    if !list.is_empty() {
        let dir = match serde_json::from_str::<Value>(params.as_deref().filter(|t| !t.is_empty()).unwrap_or("{}")) {
            Ok(Value::Object(o)) => o.get("uploads_dir").cloned().unwrap_or(Value::Null),
            Ok(_) => return None, // params that are not an object: Python's AttributeError
            Err(_) => Value::Null,
        };
        match dir {
            Value::Null => {}
            Value::String(d) if d.is_empty() => {}
            Value::String(d) => {
                for u in &list {
                    let Some(url) = u.as_str().filter(|u| u.starts_with("/uploads/ai-images/")) else { continue };
                    let starred: i64 = c.db.query_row("SELECT COUNT(*) FROM starred_images WHERE url = ?1", [url], |r| r.get(0)).ok()?;
                    let fname = &url["/uploads/ai-images/".len()..];
                    if starred > 0 || fname.is_empty() || fname.contains('/') || fname.contains('\\') {
                        continue;
                    }
                    doomed.extend(crate::imaging::with_derived(&std::path::Path::new(&d).join("ai-images").join(fname)));
                }
            }
            _ => return None, // a directory that is not text: Python's reading of it
        }
    }
    c.db.execute("DELETE FROM image_jobs WHERE id = ?1", [id]).ok()?;
    c.removals.extend(doomed);
    json_response(&json!({"ok": true}))
}

/// `POST /api/ai/sessions` (app/routers/ai.py `api_chat_sessions_save`): the Chat page's save-on-every-turn upsert, GM only. `messages` is
/// what pydantic's `ChatMessage.model_dump()` writes back (role, content, attachments of kind / url / name / text, nothing else); a body
/// pydantic would 422 or read differently is Python's
pub(super) fn ai_chat_session_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let sid = match body.get("session_id") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    // project_id (the Projects sidebar): honored ONLY on create — an update
    // ignoring it is what stops a replayed save from undoing a move.
    let want_project: i64 = match body.get("project_id") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let mut msgs = vec![];
    for m in body.get("messages")?.as_array()? {
        let m = m.as_object()?;
        let mut out = Map::new();
        out.insert("role".into(), Value::String(m.get("role")?.as_str()?.to_string()));
        out.insert("content".into(), Value::String(m.get("content")?.as_str()?.to_string()));
        let mut atts = vec![];
        match m.get("attachments") {
            None => {}
            Some(Value::Array(a)) => {
                for x in a {
                    let x = x.as_object()?;
                    let text = |k: &str| -> Option<Value> {
                        match x.get(k) {
                            None => Some(Value::String(String::new())),
                            Some(Value::String(t)) => Some(Value::String(t.clone())),
                            _ => None,
                        }
                    };
                    let mut at = Map::new();
                    at.insert("kind".into(), Value::String(x.get("kind")?.as_str()?.to_string()));
                    at.insert("url".into(), Value::String(x.get("url")?.as_str()?.to_string()));
                    at.insert("name".into(), text("name")?);
                    at.insert("text".into(), text("text")?);
                    atts.push(Value::Object(at));
                }
            }
            _ => return None,
        }
        out.insert("attachments".into(), Value::Array(atts));
        msgs.push(Value::Object(out));
    }
    let stored = nd_render::py_dumps(&Value::Array(msgs.clone()));
    let existing: Option<i64> = if sid != 0 {
        c.db.query_row("SELECT id FROM chat_sessions WHERE id = ?1 AND world_id = ?2 AND surface = 'chat'", rusqlite::params![sid, wid], |r| r.get(0)).ok()
    } else {
        None
    };
    let id = match existing {
        Some(id) => {
            // SQLAlchemy's onupdate bumps updated_at on every UPDATE (the list orders by it)
            orm::update(&c.db, "chat_sessions", id, &[("messages_json", s(&stored)), ("updated_at", s(&utc_now()))])?;
            id
        }
        None => {
            // _chat_session_title: the first user message with text, its first line, 80 characters
            let mut title = "New chat".to_string();
            for m in &msgs {
                if m["role"].as_str() == Some("user") {
                    let content = m["content"].as_str()?;
                    if content.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch)) {
                        return None; // str.strip() reads these as space, trim() does not
                    }
                    let t = content.trim();
                    if !t.is_empty() {
                        title = t.split('\n').next().unwrap_or("").chars().take(80).collect();
                        break;
                    }
                }
            }
            // _chat_project_id: a project of THIS world, else ungrouped (a stale id never fails a save)
            let pid: Option<i64> = if want_project != 0 {
                c.db.query_row("SELECT id FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![want_project, wid], |r| r.get(0)).ok()
            } else {
                None
            };
            orm::insert(&c.db, "chat_sessions", &[("world_id", Sql::Integer(wid)), ("user_id", Sql::Integer(c.p.user_id)), ("surface", s("chat")),
                ("title", s(&title)), ("messages_json", s(&stored)), ("project_id", pid.map_or(Sql::Null, Sql::Integer))])?
        }
    };
    json_response(&json!({"id": id}))
}

/// `POST /api/characters/roll` (app/routers/characters.py `dice_roll`): the sheet's quick roller, "<n>d<sides>[+-mod]" (at most 20 dice, sides 2-1000).
/// Python's 500s (a body that is not an object, an `expr` that is not text) and anything beyond ASCII are Python's.
pub(super) fn characters_roll(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let raw = match body.get("expr") {
        None => "1d20".to_string(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    if !raw.is_ascii() {
        return None;
    }
    let is_space = |ch: char| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'..='\u{1f}');
    let expr = raw.to_ascii_lowercase().trim_matches(is_space).to_string();
    let err = |m: &str| -> Option<Response<Body>> {
        let mut r = json_response(&json!({"error": m}))?;
        *r.status_mut() = StatusCode::BAD_REQUEST;
        Some(r)
    };
    // ^(\d+)d(\d+)([+-]\d+)?$
    let (count_s, rest) = match expr.split_once('d') {
        Some((a, b)) if !a.is_empty() && a.bytes().all(|x| x.is_ascii_digit()) => (a, b),
        _ => return err("Invalid dice expression"),
    };
    let (sides_s, mod_s) = match rest.find(|ch| ch == '+' || ch == '-') {
        Some(i) => (&rest[..i], Some(&rest[i..])),
        None => (rest, None),
    };
    if sides_s.is_empty() || !sides_s.bytes().all(|x| x.is_ascii_digit()) {
        return err("Invalid dice expression");
    }
    if let Some(m) = mod_s {
        if m.len() < 2 || !m[1..].bytes().all(|x| x.is_ascii_digit()) {
            return err("Invalid dice expression");
        }
    }
    if count_s.len() > 300 || sides_s.len() > 300 || mod_s.is_some_and(|m| m.len() > 300) {
        return None; // int() of thousands of digits is Python's limit error
    }
    let count: i64 = count_s.trim_start_matches('0').parse().unwrap_or(0).min(20);
    let sides: i64 = if sides_s.trim_start_matches('0').len() > 4 { i64::MAX } else { sides_s.parse().ok()? };
    let modifier: i64 = match mod_s {
        Some(m) => m.parse().ok()?, // beyond i64: Python's big integer
        None => 0,
    };
    if !(2..=1000).contains(&sides) {
        return err("Invalid die size");
    }
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let rolls: Vec<i64> = (0..count).map(|_| rng.gen_range(1..=sides)).collect();
    let total = rolls.iter().sum::<i64>().checked_add(modifier)?;
    json_response(&json!({"expr": expr, "rolls": rolls, "modifier": modifier, "total": total,
        "crit": count == 1 && sides == 20 && rolls[0] == 20, "fumble": count == 1 && sides == 20 && rolls[0] == 1}))
}

/// `POST /api/ai/imagegen/star` (api_imagegen_star): a picture kept in the starred list - the url once; asked again, the same id with `already`
pub(super) fn imagegen_star(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let url = body.get("url")?.as_str()?.to_string();
    let text = |k: &str| -> Option<String> {
        match body.get(k) {
            None => Some(String::new()),
            Some(Value::String(t)) => Some(t.clone()),
            _ => None,
        }
    };
    let (prompt, negative, model) = (text("prompt")?, text("negative")?, text("model")?);
    let seed = match body.get("seed") {
        None => -1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let params = match body.get("params") {
        None => json!({}),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => return None,
    };
    let existing: Option<i64> = c.db.query_row("SELECT id FROM starred_images WHERE url = ?1 LIMIT 1", [&url], |r| r.get(0)).ok();
    if let Some(id) = existing {
        return json_response(&json!({"ok": true, "id": id, "already": true}));
    }
    let id = orm::insert(&c.db, "starred_images", &[("url", s(&url)), ("prompt", s(&prompt)), ("negative", s(&negative)), ("model", s(&model)),
        ("seed", Sql::Integer(seed)), ("params_json", s(&nd_render::py_dumps(&params)))])?;
    json_response(&json!({"ok": true, "id": id}))
}

/// `POST /api/ai/imagegen/unstar`: the picture off the starred list
pub(super) fn imagegen_unstar(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let body: Value = serde_json::from_slice(c.body).ok()?;
    let url = body.as_object()?.get("url")?.as_str()?.to_string();
    c.db.execute("DELETE FROM starred_images WHERE url = ?1", [&url]).ok()?;
    json_response(&json!({"ok": true}))
}

/// `_load_kiy_plays()`: the saved King in Yellow plays (kiy_plays.json beside the database); an unreadable file is an empty library, a file of
/// something else is Python's
pub(super) fn kiy_load(c: &Ctx) -> Option<Vec<Value>> {
    let path = c.cfg.db_path.parent()?.join("kiy_plays.json");
    let Some(t) = std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) else { return Some(vec![]) };
    if t.contains("NaN") || t.contains("Infinity") || !plain_numbers(t.as_bytes()) {
        return None;
    }
    match serde_json::from_str::<Value>(&t) {
        Ok(Value::Array(a)) => Some(a),
        Ok(Value::Object(o)) if o.is_empty() => Some(vec![]),
        Ok(_) => None,
        Err(_) => Some(vec![]),
    }
}

pub(super) fn kiy_save(c: &Ctx, plays: &[Value]) -> Option<()> {
    let path = c.cfg.db_path.parent()?.join("kiy_plays.json");
    std::fs::write(path, nd_render::py_dumps_indent(&Value::Array(plays.to_vec()), 2)).ok()
}

/// `POST /api/kiy/plays` (lore_extras.py `kiy_save_play`): a play kept in the library the next generation draws its style from. GM only.
pub(super) fn kiy_play_save(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let text = body.get("text")?.as_str()?.to_string();
    let title = match body.get("title") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    let mut plays = kiy_load(c)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let title = if title.is_empty() {
        let (y, m, d, ..) = nd_render::pyvalue::local_civil(now);
        format!("The King in Yellow \u{2014} {y:04}-{m:02}-{d:02}")
    } else {
        title
    };
    let id = format!("{:08x}", rand::random::<u32>());
    plays.push(json!({"id": id, "title": title, "text": text, "ts": now}));
    kiy_save(c, &plays)?;
    json_response(&json!({"id": id, "title": title, "count": plays.len()}))
}

/// `DELETE /api/kiy/plays/<id>`: the play gone from the library (the file is written even when nothing matched, as Python does)
pub(super) fn kiy_play_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let plays = kiy_load(c)?;
    let mut kept = vec![];
    for p in plays {
        if p.as_object()?.get("id")?.as_str().map_or(true, |x| x != id) {
            kept.push(p);
        }
    }
    kiy_save(c, &kept)?;
    json_response(&json!({"count": kept.len()}))
}

/// `DELETE /api/ai/sessions/<id>`: a saved Chat conversation of the active world gone (GM only; another surface's row is a 404)
pub(super) fn ai_chat_session_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let n = c.db.execute("DELETE FROM chat_sessions WHERE id = ?1 AND world_id = ?2 AND surface = 'chat'", rusqlite::params![id, wid]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    json_response(&json!({"ok": true}))
}
