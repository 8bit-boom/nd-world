//! Chat projects (app/routers/ai.py's chat-project block — the /ai sidebar's
use super::*;

// ── Chat projects (app/routers/ai.py's chat-project block — the /ai sidebar's
// Projects section): named groups of chats with notes the client rides into
// every chat's system prompt. GM only, per world; deleting a project only
// ungroups its chats. The name is trimmed, capped at 128 characters and
// falls back to "New project"; the notes are capped at 16000. A body pydantic
// would 422 (not an object, a non-text name/notes) is Python's.
pub(super) fn _project_text(body: &Map<String, Value>, key: &str) -> Option<String> {
    match body.get(key) {
        None => Some(String::new()),
        Some(Value::String(t)) => Some(t.clone()),
        _ => None,
    }
}

pub(super) fn ai_chat_project_create(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let raw_name = _project_text(body, "name")?;
    if raw_name.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch)) {
        return None; // str.strip() reads these as space, trim() does not
    }
    let mut name: String = raw_name.trim().chars().take(128).collect();
    if name.is_empty() {
        name = "New project".to_string();
    }
    let notes: String = _project_text(body, "notes")?.chars().take(16000).collect();
    let instructions = body.get("instructions").and_then(Value::as_object).cloned().unwrap_or_default();
    let instructions_json = nd_render::py_dumps_compact(&Value::Object(instructions));
    let now = utc_now();
    let id = orm::insert(&c.db, "ai_projects", &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("notes", s(&notes)), ("instructions_json", s(&instructions_json)),
        ("created_at", s(&now)), ("updated_at", s(&now))])?;
    json_response(&json!({"id": id, "name": name}))
}

pub(super) fn ai_chat_project_edit(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let raw_name = _project_text(body, "name")?;
    if raw_name.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch)) {
        return None;
    }
    let notes: String = _project_text(body, "notes")?.chars().take(16000).collect();
    let instructions = body.get("instructions").and_then(Value::as_object).cloned();
    let found: Option<String> = c.db.query_row("SELECT name FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid], |r| r.get(0)).ok();
    let Some(old_name) = found else { return Some(crate::idpages::refusal(404)) };
    // Python keeps the stored name when the request's name trims to empty
    let trimmed: String = raw_name.trim().chars().take(128).collect();
    let name = if trimmed.is_empty() { old_name } else { trimmed };
    let mut fields = vec![("name", s(&name)), ("notes", s(&notes)), ("updated_at", s(&utc_now()))];
    if let Some(instructions) = instructions {
        fields.push(("instructions_json", s(&nd_render::py_dumps_compact(&Value::Object(instructions)))));
    }
    orm::update(&c.db, "ai_projects", id, &fields)?;
    json_response(&json!({"ok": true}))
}

pub(super) fn ai_chat_project_delete(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let n = c.db.execute("DELETE FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    // Ungroup, never delete: a project is an arrangement, the chats are content.
    c.db.execute("UPDATE chat_sessions SET project_id = NULL WHERE project_id = ?1 AND world_id = ?2", rusqlite::params![id, wid]).ok()?;
    // its attached files are only the project's: they go with it
    c.db.execute("DELETE FROM ai_project_files WHERE project_id = ?1", rusqlite::params![id]).ok()?;
    // what the World Workbench kept for it (sources, drafts, reports, jobs, chats ...); a table that was never made is simply not there
    for table in ["ai_project_sources", "ai_project_source_chunks", "ai_project_artifacts", "ai_made_files", "ai_project_changes", "ai_project_jobs", "ai_project_media", "ai_project_schedules", "ai_project_chats", "ai_entity_drafts", "ai_audit_findings", "ai_live_starts"] {
        let _ = c.db.execute(&format!("DELETE FROM {table} WHERE project_id = ?1"), rusqlite::params![id]);
    }
    json_response(&json!({"ok": true}))
}

/// `POST /api/ai/projects/<id>/files` (GM): one file in the form field "file" is read and only its text kept (docs: project_files.rs);
/// answers `{id, name, size}`, or a 400 `{"detail": why}` the page shows as it is
pub(super) fn ai_project_file_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use crate::project_files as pf;
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let pid = *ids.first()?;
    let known: Option<i64> = c.db.query_row("SELECT id FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![pid, wid], |r| r.get(0)).ok();
    if known.is_none() {
        return Some(crate::idpages::refusal(404));
    }
    let Some(part) = one_file(c, "file") else { return Some(detail400("Send one file at a time, in the \"file\" field")) };
    let part = part.clone();
    let base = part.filename.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let name: String = if base.is_empty() { "file".to_string() } else { base.chars().take(256).collect() };
    if part.len > pf::MAX_FILE_BYTES {
        return Some(detail400(&format!("“{name}” is too big ({} MB at most per file)", pf::MAX_FILE_BYTES / (1024 * 1024))));
    }
    let bytes = c.upload.as_ref()?.read_part(&part, pf::MAX_FILE_BYTES as usize)?;
    let (count, total): (i64, i64) = c.db.query_row("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM ai_project_files WHERE project_id = ?1", rusqlite::params![pid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    if count >= pf::MAX_FILES {
        return Some(detail400(&format!("A project holds {} files at most — remove one first", pf::MAX_FILES)));
    }
    let text = match pf::extract(&name, &bytes) {
        Ok(t) => t,
        Err(why) => return Some(detail400(&why)),
    };
    let chars = text.chars().count() as i64;
    if total + chars > pf::MAX_TOTAL_CHARS {
        return Some(detail400("This project's files would be too long together — remove one first"));
    }
    let id = orm::insert(&c.db, "ai_project_files", &[("project_id", Sql::Integer(pid)), ("world_id", Sql::Integer(wid)), ("name", s(&name)), ("size", Sql::Integer(chars)),
        ("text", s(&text)), ("created_at", s(&utc_now()))])?;
    json_response(&json!({"id": id, "name": name, "size": chars}))
}

/// `POST /api/ai/projects/<id>/files/<file id>/delete` (GM)
pub(super) fn ai_project_file_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let (pid, fid) = (*ids.first()?, *ids.get(1)?);
    let n = c.db.execute("DELETE FROM ai_project_files WHERE id = ?1 AND project_id = ?2 AND world_id = ?3", rusqlite::params![fid, pid, wid]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    json_response(&json!({"ok": true}))
}

pub(super) fn ai_chat_session_project(c: &mut Ctx, id: &str) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let Some(wid) = c.world_id() else { return Some(crate::idpages::refusal(404)) };
    let id: i64 = id.parse().ok()?;
    let body: Value = serde_json::from_slice(c.body).ok().filter(|_| plain_numbers(c.body))?;
    let body = body.as_object()?;
    let want: i64 = match body.get("project_id") {
        None | Some(Value::Null) => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let found: Option<i64> = c.db.query_row("SELECT id FROM chat_sessions WHERE id = ?1 AND world_id = ?2 AND surface = 'chat'", rusqlite::params![id, wid], |r| r.get(0)).ok();
    if found.is_none() {
        return Some(crate::idpages::refusal(404));
    }
    // _chat_project_id: a project of THIS world, else ungrouped
    let pid: Option<i64> = if want != 0 {
        c.db.query_row("SELECT id FROM ai_projects WHERE id = ?1 AND world_id = ?2", rusqlite::params![want, wid], |r| r.get(0)).ok()
    } else {
        None
    };
    // SQLAlchemy's onupdate bumps updated_at on the move (the list orders by it)
    c.db.execute("UPDATE chat_sessions SET project_id = ?1, updated_at = ?2 WHERE id = ?3", rusqlite::params![pid.map_or(Sql::Null, Sql::Integer), utc_now(), id]).ok()?;
    json_response(&json!({"ok": true, "project_id": pid}))
}

/// `view_prefs_reset_all`: every saved layout of the person gone, the site layout forgotten from the session
pub(super) fn view_pref_reset_all(c: &mut Ctx, _unused: &str) -> Option<Response<Body>> {
    let n = c.db.execute("DELETE FROM user_view_prefs WHERE user_id = ?1", rusqlite::params![c.p.user_id]).ok()?;
    let line = crate::auth::resign(c.cfg, c.headers, |sess| {
        sess.shift_remove("site_layout");
    })?;
    let mut r = json_response(&json!({"reset": n}))?;
    if let Ok(v) = line.parse() {
        r.headers_mut().append(header::SET_COOKIE, v);
    }
    Some(r)
}

/// `_named(db, user_id, section)`: the person's saved views of a section, by name
pub(super) fn named_views(c: &Ctx, section: &str) -> Option<Value> {
    let mut st = c.db.prepare_cached("SELECT id, name, prefs_json FROM saved_views WHERE user_id = ?1 AND section = ?2 ORDER BY name").ok()?;
    let rows: Vec<(i64, Option<String>, Option<String>)> =
        st.query_map(rusqlite::params![c.p.user_id, section], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let mut out = vec![];
    for (id, name, raw) in rows {
        let state = match serde_json::from_str::<Value>(raw.as_deref().filter(|s| !s.is_empty()).unwrap_or("{}")) {
            Ok(v) => v,
            Err(_) => return None, // json.loads' own reading of bad text: Python's
        };
        out.push(json!({"id": id, "name": name, "state": view_clean(section, Some(&state))?}));
    }
    Some(json!({"views": out}))
}

pub(super) fn saved_view_save(c: &mut Ctx, section: &str) -> Option<Response<Body>> {
    let bad = |m: &str| Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m.to_string()));
    if view_section(section).is_none() {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Unknown section"));
    }
    if let Some(r) = json_body_refusal_as(c.body, "Invalid JSON", "JSON object required")? {
        return Some(r);
    }
    let b = c.json()?;
    let name = match b.get("name") {
        Some(Value::String(n)) => take_chars(&nd_render::text::py_split_join(n), 40),
        Some(v) if py_truthy(Some(v)) => return None,
        _ => String::new(),
    };
    if name.is_empty() {
        return bad("Give the view a name");
    }
    let cleaned = view_clean(section, b.get("state"))?;
    let text = nd_render::py_dumps(&cleaned);
    let row: Option<i64> = c
        .db
        .query_row("SELECT id FROM saved_views WHERE user_id = ?1 AND section = ?2 AND name = ?3 LIMIT 1", rusqlite::params![c.p.user_id, section, name], |r| r.get(0))
        .ok();
    match row {
        Some(id) => {
            orm::update(&c.db, "saved_views", id, &[("prefs_json", s(&text))])?;
        }
        None => {
            let n: i64 = c.db.query_row("SELECT COUNT(*) FROM saved_views WHERE user_id = ?1 AND section = ?2", rusqlite::params![c.p.user_id, section], |r| r.get(0)).ok()?;
            if n >= 20 {
                return bad("At most 20 saved views per page - delete one first");
            }
            orm::insert(&c.db, "saved_views", &[("user_id", Sql::Integer(c.p.user_id)), ("section", s(section)), ("name", s(&name)), ("prefs_json", s(&text))])?;
        }
    }
    json_response(&named_views(c, section)?)
}

pub(super) fn saved_view_delete(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (section, id) = key.split_once('/')?;
    let id: i64 = id.parse().ok()?;
    let n = c.db.execute("DELETE FROM saved_views WHERE id = ?1 AND user_id = ?2 AND section = ?3", rusqlite::params![id, c.p.user_id, section]).ok()?;
    if n == 0 {
        return Some(crate::idpages::refusal(404));
    }
    json_response(&named_views(c, section)?)
}
