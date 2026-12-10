//! entity links and notes (app/main.py; auth_gate lets only the GM / assistants reach these)
use super::*;

// ── entity links and notes (app/main.py; auth_gate lets only the GM / assistants reach these) ──

/// The entity by id, when it is of the viewer's active world (another world's is Python's)
pub(super) fn world_entity(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let e = row(&c.db, "SELECT * FROM entities WHERE id = ?1", id)?;
    (e.get("world_id")?.as_i64() == c.world_id()).then_some(e)
}

pub(super) fn entity_link(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (src, tgt) = (world_entity(c, ids[0])?, world_entity(c, ids[1])?);
    if src.get("world_id") != tgt.get("world_id") {
        return None;
    }
    c.db.execute("INSERT OR IGNORE INTO entity_links (source_id, target_id) VALUES (?1, ?2)", [ids[0], ids[1]]).ok()?;
    redirect(&format!("/entity/{}", ids[0]))
}

pub(super) fn entity_unlink(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    world_entity(c, ids[0])?;
    world_entity(c, ids[1])?;
    c.db.execute("DELETE FROM entity_links WHERE source_id = ?1 AND target_id = ?2", [ids[0], ids[1]]).ok()?;
    redirect(&format!("/entity/{}", ids[0]))
}

/// A required FastAPI `Form(...)` text: present and non-empty (an empty value is FastAPI's 422: Python's)
pub(super) fn required(f: &Form, name: &str) -> Option<String> {
    f.get(name).filter(|v| !v.is_empty()).map(str::to_string)
}

/// `bool(visible)` for an optional `Form(None)`: an empty value counts as missing
pub(super) fn flag_param(f: &Form, name: &str) -> i64 {
    f.get(name).map_or(0, |v| !v.is_empty() as i64)
}

pub(super) fn note_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    world_entity(c, ids[0])?;
    let content = strip(&required(&f, "content")?);
    if !content.is_empty() {
        orm::insert(
            &c.db,
            "entity_notes",
            &[
                ("entity_id", Sql::Integer(ids[0])),
                ("author_id", Sql::Integer(c.p.user_id)),
                ("content", s(&content)),
                ("visible_to_players", Sql::Integer(flag_param(&f, "visible"))),
            ],
        )?;
    }
    redirect(&format!("/entity/{}", ids[0]))
}

/// The note, when it belongs to the entity (of the active world)
/// The note by id when it belongs to the entity in the path (Python looks at no world here): Ok(note) or Err(its 404)
pub(super) fn entity_note(c: &Ctx, entity_id: i64, note_id: i64) -> Result<Map<String, Value>, Response<Body>> {
    match row(&c.db, "SELECT * FROM entity_notes WHERE id = ?1", note_id) {
        Some(n) if n.get("entity_id").and_then(|v| v.as_i64()) == Some(entity_id) => Ok(n),
        _ => Err(crate::idpages::refusal(404)),
    }
}

pub(super) fn note_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let n = match entity_note(c, ids[0], ids[1]) {
        Ok(n) => n,
        Err(r) => return Some(r),
    };
    let shown = py_truthy(n.get("visible_to_players"));
    orm::update(&c.db, "entity_notes", ids[1], &[("visible_to_players", Sql::Integer(!shown as i64))])?;
    redirect(&format!("/entity/{}", ids[0]))
}

pub(super) fn note_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(n) = row(&c.db, "SELECT * FROM entity_notes WHERE id = ?1", ids[1]) {
        if n.get("entity_id")?.as_i64() == Some(ids[0]) {
            c.db.execute("DELETE FROM entity_notes WHERE id = ?1", [ids[1]]).ok()?;
        }
    }
    redirect(&format!("/entity/{}", ids[0]))
}

pub(super) fn note_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let content = strip(&required(&f, "content")?);
    if let Err(r) = entity_note(c, ids[0], ids[1]) {
        return Some(r);
    }
    let mut set: Vec<(&str, Sql)> = vec![];
    if !content.is_empty() {
        set.push(("content", s(&content)));
    }
    set.push(("visible_to_players", Sql::Integer(flag_param(&f, "visible"))));
    orm::update(&c.db, "entity_notes", ids[1], &set)?;
    redirect(&format!("/entity/{}", ids[0]))
}

/// `s[:n]` in code points
pub(super) fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A pydantic `str` field: a JSON string (anything else is pydantic's 422: Python's); `default` when absent
pub(super) fn json_str<'a>(b: &'a Map<String, Value>, name: &str, default: Option<&'a str>) -> Option<&'a str> {
    match b.get(name) {
        None => default,
        Some(Value::String(v)) => Some(v),
        _ => None,
    }
}

/// `deps.can_edit_content`: the GM or a GM-assistant
pub(super) fn content_editor(c: &Ctx) -> bool {
    c.p.is_gm || c.is_assistant()
}

pub(super) fn entity_field(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (field, value) = (json_str(&b, "field", None)?, json_str(&b, "value", Some(""))?);
    if !content_editor(c) || field != "subtype" {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let value = take_chars(&nd_render::text::py_split_join(value), 64);
    let old = e.get("subtype").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !value.is_empty() || e.get("subtype").is_some_and(|v| !v.is_null()) {
        let new = if value.is_empty() { Sql::Null } else { s(&value) };
        orm::update(&c.db, "entities", ids[0], &[("subtype", new)])?;
    }
    json_response(&json!({"ok": true, "id": ids[0], "field": "subtype", "value": value, "old": old}))
}

pub(super) fn entity_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let name = json_str(&b, "name", None)?;
    if !content_editor(c) {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    let name = take_chars(&nd_render::text::py_split_join(name), 256);
    let old = e.get("name").and_then(|v| v.as_str())?.to_string();
    if name.is_empty() || name == old {
        return None; // the 422s: Python's
    }
    orm::update(&c.db, "entities", ids[0], &[("name", s(&name))])?;
    json_response(&json!({"ok": true, "id": ids[0], "name": name, "old": old}))
}

pub(super) fn bulk_folder(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let world = c.world_id()?;
    // only plain integer ids (Python's int() also takes numeric strings, floats and bools: those requests are Python's)
    let ids: Vec<i64> = match b.get("entity_ids") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.iter().map(|v| v.as_i64()).collect::<Option<_>>()?,
        _ => return None,
    };
    let folder = strip(json_str(&b, "folder", Some(""))?);
    let folder = if folder.is_empty() { Sql::Null } else { s(&folder) };
    let mut hit: Vec<i64> = vec![];
    for id in ids {
        let w: Option<i64> = c.db.query_row("SELECT world_id FROM entities WHERE id = ?1", [id], |r| r.get(0)).ok().flatten();
        if w == Some(world) && !hit.contains(&id) {
            hit.push(id);
        }
    }
    for id in &hit {
        orm::update(&c.db, "entities", *id, &[("folder", folder.clone())])?;
    }
    json_response(&json!({"updated": hit.len()}))
}

pub(super) fn entity_tag_values(raw: &str) -> Vec<String> {
    let mut tags = vec![];
    for tag in raw.split(',') {
        let tag = take_chars(&strip(tag), 80);
        if !tag.is_empty() && !tags.iter().any(|old: &String| old.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag);
        }
        if tags.len() >= 40 {
            break;
        }
    }
    tags
}

pub(super) fn stored_entity_tag_values(raw: &str) -> Vec<String> {
    let mut tags = vec![];
    for tag in raw.split(',') {
        let tag = strip(tag);
        if !tag.is_empty() && !tags.iter().any(|old: &String| old.to_lowercase() == tag.to_lowercase()) {
            tags.push(tag);
        }
    }
    tags
}

pub(super) fn merged_entity_tags(current: Option<&str>, requested: &str, mode: &str) -> String {
    let mut tags = stored_entity_tag_values(current.unwrap_or(""));
    let changes = entity_tag_values(requested);
    if mode == "remove" {
        tags.retain(|tag| !changes.iter().any(|gone| gone.to_lowercase() == tag.to_lowercase()));
    } else {
        for tag in changes {
            if !tags.iter().any(|old| old.to_lowercase() == tag.to_lowercase()) {
                tags.push(tag);
            }
        }
    }
    tags.join(", ")
}

pub(super) fn bulk_tags(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let world = c.world_id()?;
    let ids = json_ids(b.get("entity_ids"))?;
    let tags = strip(json_str(&b, "tags", None)?);
    let mode = json_str(&b, "mode", Some("add"))?;
    if tags.is_empty() || !matches!(mode, "add" | "remove") {
        return None;
    }
    let hit = world_entity_ids(&c.db, world, &ids, None);
    for id in &hit {
        let current: Option<String> = c.db.query_row("SELECT tags FROM entities WHERE id = ?1", [id], |r| r.get(0)).ok();
        let merged = merged_entity_tags(current.as_deref(), &tags, mode);
        orm::update(&c.db, "entities", *id, &[("tags", if merged.is_empty() { Sql::Null } else { s(&merged) })])?;
    }
    json_response(&json!({"updated": hit.len(), "mode": mode}))
}

#[cfg(test)]
mod entity_tag_tests {
    use super::*;

    #[test]
    fn bulk_tags_add_and_remove_case_insensitively() {
        assert_eq!(merged_entity_tags(Some("Harbor, ally"), "Ally, villain", "add"), "Harbor, ally, villain");
        assert_eq!(merged_entity_tags(Some("Harbor, ally, villain"), "ALLY", "remove"), "Harbor, villain");
        assert_eq!(merged_entity_tags(None, "Rumor, rumor, lead", "add"), "Rumor, lead");
        let many = (1..=41).map(|n| format!("tag{n}")).collect::<Vec<_>>().join(", ");
        assert_eq!(stored_entity_tag_values(&many).len(), 41);
        assert!(merged_entity_tags(Some(&many), "new", "add").ends_with(", new"));
    }
}

/// `urllib.parse.quote(s)` (safe="/")
pub(super) const QUOTE: &percent_encoding::AsciiSet =
    &percent_encoding::NON_ALPHANUMERIC.remove(b'/').remove(b'_').remove(b'.').remove(b'-').remove(b'~');

/// A FastAPI `Form(default)` text: an empty value counts as missing
pub(super) fn opt<'a>(f: &'a Form, name: &str, default: &'a str) -> &'a str {
    f.get(name).filter(|v| !v.is_empty()).unwrap_or(default)
}

/// `_normalize_aliases`: aliases in any script, once each (compared lower-cased), at most 20
pub(super) fn normalize_aliases(raw: &str) -> Option<Option<String>> {
    let (mut seen, mut out): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for part in raw.split(',') {
        let alias = strip(part);
        if alias.is_empty() {
            continue;
        }
        let alias = take_chars(&alias, 64);
        let key = alias.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(alias);
        if out.len() >= 20 {
            break;
        }
    }
    Some((!out.is_empty()).then(|| out.join(", ")))
}

/// The columns the create / edit forms set, as Python sets them, and the players for `_sync_entity_access`
pub(super) struct EntityFields {
    pub(super) cols: Vec<(&'static str, Sql)>,
    pub(super) players: Vec<i64>,
    pub(super) image_url: String,
    /// visibility_mode == "groups": the group ids ticked (to be checked against the world's own groups)
    pub(super) groups: Option<Vec<i64>>,
}

pub(super) fn entity_fields(f: &Form) -> Option<EntityFields> {
    let (kind, name) = (required(f, "kind")?, required(f, "name")?);
    // List[int] = Form([]): every value must be an int to pydantic (only plain digits here)
    let ids: Vec<i64> = f.all("allowed_player_ids").iter().map(|v| py_int(v)).collect::<Option<_>>()?;
    let group_ids: Vec<i64> = f.all("allowed_group_ids").iter().map(|v| py_int(v)).collect::<Option<_>>()?;
    let template = match opt(f, "template_id", "") {
        "" => Sql::Null,
        v if v.bytes().all(|b| b.is_ascii_digit()) && v.len() <= 15 => Sql::Integer(v.parse().ok()?),
        v if v.is_ascii() => Sql::Null,
        _ => return None, // str.isdigit() knows other scripts' digits
    };
    let custom = opt(f, "custom_fields_json", "{}");
    if serde_json::from_str::<Value>(custom).is_err() {
        return None; // json.loads accepts more (NaN, ...) than serde: Python decides
    }
    let visibility = opt(f, "visibility_mode", "everyone");
    let or_null = |v: &str| if v.is_empty() { Sql::Null } else { s(v) };
    let folder = strip(opt(f, "folder", ""));
    let cols = vec![
        ("kind", s(&kind)),
        ("subtype", or_null(opt(f, "subtype", ""))),
        ("folder", or_null(&folder)),
        ("name", s(&name)),
        ("tags", or_null(opt(f, "tags", ""))),
        ("aliases", normalize_aliases(opt(f, "aliases", ""))?.map_or(Sql::Null, |a| s(&a))),
        ("roleplay_personality", s(&take_chars(&strip(opt(f, "roleplay_personality", "")), 4000))),
        ("summary", or_null(opt(f, "summary", ""))),
        ("body", or_null(opt(f, "body", ""))),
        ("visible_to_players", Sql::Integer((visibility == "everyone") as i64)),
        ("group_ids_json", s("")),
        ("rag_priority", Sql::Integer(flag_param(f, "rag_priority"))),
        ("template_id", template),
        ("custom_fields_json", s(custom)),
    ];
    let mut players = vec![];
    if visibility == "players" {
        for id in ids {
            if !players.contains(&id) {
                players.push(id);
            }
        }
    }
    Some(EntityFields { cols, players, image_url: strip(opt(f, "image_url", "")), groups: (visibility == "groups").then_some(group_ids) })
}

/// `_sync_entity_access`
pub(super) fn sync_access(db: &Connection, entity_id: i64, players: &[i64]) -> Option<()> {
    db.execute("DELETE FROM entity_player_access WHERE entity_id = ?1", [entity_id]).ok()?;
    for uid in players {
        db.execute("INSERT INTO entity_player_access (entity_id, user_id) VALUES (?1, ?2)", [entity_id, *uid]).ok()?;
    }
    Some(())
}
