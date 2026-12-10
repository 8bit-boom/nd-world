//! entity folders, templates and image (app/main.py)
use super::*;

// ── entity folders, templates and image (app/main.py) ────────────────────────

/// `re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")[:max]` (None for the few letters lower() turns into ASCII: Python's)
pub(super) fn py_slug(text: &str, max: usize) -> Option<String> {
    if text.chars().any(|ch| matches!(ch, '\u{212a}' | '\u{130}' | '\u{17f}' | '\u{1e9e}')) {
        return None;
    }
    let mut slug = String::new();
    let mut dash = false;
    for ch in text.chars().flat_map(|c| c.to_lowercase()) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    Some(slug.trim_matches('-').chars().take(max).collect())
}

pub(super) fn folder_rename(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    let kind = required(&f, "kind")?;
    let old = strip(&required(&f, "old_path")?);
    let new = strip(f.get("new_path").unwrap_or(""));
    if old.is_empty() {
        return None;
    }
    // the same SQL filter as Python's (LIKE: its wildcards and ASCII case-folding included)
    let mut st = c.db.prepare_cached("SELECT id, folder FROM entities WHERE world_id = ?1 AND kind = ?2 AND (folder = ?3 OR folder LIKE ?4)").ok()?;
    let rows: Vec<(i64, Option<String>)> =
        st.query_map(rusqlite::params![wid, kind, old, format!("{old}/%")], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(st);
    let n = old.chars().count();
    for (id, folder) in rows {
        let folder = folder.unwrap_or_default();
        let to = if new.is_empty() {
            Sql::Null
        } else if folder == old {
            s(&new)
        } else {
            s(&format!("{new}{}", folder.chars().skip(n).collect::<String>()))
        };
        orm::update(&c.db, "entities", id, &[("folder", to)])?;
    }
    let mut url = format!("/kind/{kind}");
    if !new.is_empty() {
        url += &format!("?folder={}", utf8_percent_encode(&new, QUOTE));
    }
    redirect(&url)
}

/// `effective_kinds(world)[0]` for a world row (None: the built-ins)
pub(crate) fn kinds_of(world: Option<&Map<String, Value>>) -> Option<Vec<String>> {
    nd_perm::sections::effective_kinds(world.and_then(|w| w.get("custom_kinds_json")).and_then(|v| v.as_str()))
}

/// `raw if json.loads(raw) else "[]"` for a fields_json form value (text serde refuses that json.loads may take: Python's)
pub(super) fn fields_json(f: &Form) -> Option<String> {
    let raw = f.get("fields_json").filter(|v| !v.is_empty()).unwrap_or("[]");
    serde_json::from_str::<Value>(raw).ok()?;
    Some(raw.to_string())
}

pub(super) fn entity_template_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let world = c.p.world.clone();
    let name = strip(f.get("name").unwrap_or(""));
    let name = if name.is_empty() { "Unnamed Template".to_string() } else { name };
    let desc = strip(f.get("description").unwrap_or(""));
    let kind = strip(f.get("kind").unwrap_or(""));
    let kind = (!kind.is_empty() && kinds_of(world.as_ref())?.contains(&kind)).then_some(kind);
    let raw = fields_json(&f)?;
    let base = py_slug(&name, 50)?;
    let base = if base.is_empty() { "template".to_string() } else { base };
    let (mut slug, mut n) = (base.clone(), 1);
    while c.db.query_row("SELECT COUNT(*) FROM entity_templates WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).ok()? > 0 {
        slug = format!("{base}-{n}");
        n += 1;
    }
    let id = orm::insert(
        &c.db,
        "entity_templates",
        &[
            ("world_id", world.as_ref().and_then(|w| w.get("id")?.as_i64()).map_or(Sql::Null, Sql::Integer)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("kind", kind.map_or(Sql::Null, |k| s(&k))),
            ("description", s(&desc)),
            ("is_builtin", Sql::Integer(0)),
            ("fields_json", s(&raw)),
        ],
    )?;
    redirect(&format!("/entity-templates/{id}/edit"))
}

pub(super) fn entity_template_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let tpl = row(&c.db, "SELECT * FROM entity_templates WHERE id = ?1", ids[0])?;
    let mut set: Vec<(&str, Sql)> = vec![];
    if !py_truthy(tpl.get("is_builtin")) {
        let old = tpl.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = strip(f.get("name").unwrap_or(&old));
        set.push(("name", s(if name.is_empty() { &old } else { &name })));
        set.push(("description", s(&strip(f.get("description").unwrap_or("")))));
        let kind = strip(f.get("kind").unwrap_or(""));
        let tpl_world = match tpl.get("world_id").and_then(|v| v.as_i64()).filter(|w| *w != 0) {
            Some(w) => row(&c.db, "SELECT * FROM worlds WHERE id = ?1", w),
            None => None,
        };
        let ok = !kind.is_empty() && kinds_of(tpl_world.as_ref())?.contains(&kind);
        set.push(("kind", if ok { s(&kind) } else { Sql::Null }));
    }
    set.push(("fields_json", s(&fields_json(&f)?)));
    orm::update(&c.db, "entity_templates", ids[0], &set)?;
    redirect(&format!("/entity-templates/{}/edit?saved=1", ids[0]))
}

pub(super) fn entity_template_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let tpl = row(&c.db, "SELECT * FROM entity_templates WHERE id = ?1", ids[0])?;
    if py_truthy(tpl.get("is_builtin")) {
        return None;
    }
    orm::bulk_update(&c.db, "entities", &[("template_id", Sql::Null)], "template_id = ?", &[Sql::Integer(ids[0])])?;
    c.db.execute("DELETE FROM entity_templates WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/entity-templates")
}

/// `_system_from_form(form, fields_raw)`: (system_json text, rules_md) cleaned against the submitted fields
pub(super) fn sheet_system_from_form(f: &Form, fields_raw: &str) -> Option<(String, String)> {
    let loads = |t: &str| -> Option<Option<Value>> {
        if t.contains("NaN") || t.contains("Infinity") || !plain_numbers(t.as_bytes()) {
            return None;
        }
        Some(serde_json::from_str::<Value>(t).ok())
    };
    let fields = match loads(fields_raw)? { Some(Value::Array(a)) => a, _ => vec![] };
    let raw = match f.get("system_json").filter(|v| !v.is_empty()) {
        None => json!({}),
        Some(t) => loads(t)?.unwrap_or_else(|| json!({})),
    };
    let (spec, _) = crate::template_draft::clean_system_spec(&raw, &fields);
    let rules: String = strip(f.get("rules_md").unwrap_or("")).chars().take(20000).collect();
    Some((nd_render::py_dumps(&spec), rules))
}

/// The submitted `fields_json` as the sheet-template routes keep it: the text when it parses, "[]" when it does not (None: JSON the two
/// readers might take differently)
pub(super) fn sheet_fields_raw(f: &Form) -> Option<String> {
    let raw = f.get("fields_json").filter(|v| !v.is_empty()).unwrap_or("[]");
    if raw.contains("NaN") || raw.contains("Infinity") || !plain_numbers(raw.as_bytes()) {
        return None;
    }
    Some(if serde_json::from_str::<Value>(raw).is_ok() { raw.to_string() } else { "[]".to_string() })
}

/// `POST /characters/templates/new` (app/routers/characters.py `template_create`)
pub(super) fn sheet_template_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = strip(f.get("name").unwrap_or(""));
    let name = if name.is_empty() { "Unnamed Template".to_string() } else { name };
    let desc = strip(f.get("description").unwrap_or(""));
    let mode = if f.get("sheet_mode").unwrap_or("nd") == "custom" { "custom" } else { "nd" };
    let raw = sheet_fields_raw(&f)?;
    let base: String = crate::textfold::ascii_fold(&name).split_whitespace().collect::<Vec<_>>().join("-").chars().take(50).collect();
    let base = if base.is_empty() { "template".to_string() } else { base };
    let (mut slug, mut n) = (base.clone(), 1);
    while c.db.query_row("SELECT COUNT(*) FROM sheet_templates WHERE slug = ?1", [&slug], |r| r.get::<_, i64>(0)).ok()? > 0 {
        slug = format!("{base}-{n}");
        n += 1;
    }
    let (system, rules) = sheet_system_from_form(&f, &raw)?;
    let id = orm::insert(
        &c.db,
        "sheet_templates",
        &[
            ("world_id", c.p.world.as_ref().and_then(|w| w.get("id")?.as_i64()).map_or(Sql::Null, Sql::Integer)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("description", s(&desc)),
            ("is_builtin", Sql::Integer(0)),
            ("sheet_mode", s(mode)),
            ("fields_json", s(&raw)),
            ("system_json", s(&system)),
            ("rules_md", s(&rules)),
        ],
    )?;
    redirect(&format!("/characters/templates/{id}/edit"))
}

/// `POST /characters/templates/<id>/edit` (`template_update`)
pub(super) fn sheet_template_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let tpl = row(&c.db, "SELECT * FROM sheet_templates WHERE id = ?1", ids[0])?;
    let mut set: Vec<(&str, Sql)> = vec![];
    if !py_truthy(tpl.get("is_builtin")) {
        let old = tpl.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name = strip(f.get("name").unwrap_or(&old));
        set.push(("name", s(if name.is_empty() { &old } else { &name })));
        set.push(("description", s(&strip(f.get("description").unwrap_or("")))));
        set.push(("sheet_mode", s(if f.get("sheet_mode").unwrap_or("nd") == "custom" { "custom" } else { "nd" })));
    }
    let raw = sheet_fields_raw(&f)?;
    let (system, rules) = sheet_system_from_form(&f, &raw)?;
    set.push(("fields_json", s(&raw)));
    set.push(("system_json", s(&system)));
    set.push(("rules_md", s(&rules)));
    set.push(("updated_at", s(&orm::now_stamp())));
    orm::update(&c.db, "sheet_templates", ids[0], &set)?;
    redirect(&format!("/characters/templates/{}/edit?saved=1", ids[0]))
}

/// `POST /characters/templates/<id>/delete` (`template_delete`); a built-in's 403 is Python's
pub(super) fn sheet_template_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let tpl = row(&c.db, "SELECT * FROM sheet_templates WHERE id = ?1", ids[0])?;
    if py_truthy(tpl.get("is_builtin")) {
        return None;
    }
    c.db.execute("DELETE FROM sheet_templates WHERE id = ?1", [ids[0]]).ok()?;
    redirect("/characters/templates")
}

pub(super) fn entity_set_image(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let url = strip(b.get("image_url")?.as_str()?);
    if !content_editor(c) || url.is_empty() {
        return None;
    }
    world_entity(c, ids[0])?;
    orm::update(&c.db, "entities", ids[0], &[("image_url", s(&url))])?;
    json_response(&json!({"ok": true}))
}

// ── races and professions (app/routers/races.py, professions.py) ─────────────

/// `races_new` / `professions_new`: an entity of `kind` with an optional picture under <uploads>/<folder>
pub(super) fn lore_entry_new(c: &mut Ctx, kind: &str, folder: &str, back: &str) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "file")?;
    let wid = c.world_id()?;
    let name = strip(&required(&f, "name")?);
    let tier = opt(&f, "tier", "standard");
    let tier = if ["standard", "advanced", "exceptional"].contains(&tier) { tier.to_string() } else { "standard".to_string() };
    let image = match &pick {
        Some(p) => save_picture(c, p, folder, true)?,
        None => None,
    };
    let or_null = |v: String| if v.is_empty() { Sql::Null } else { s(&v) };
    orm::insert(
        &c.db,
        "entities",
        &[
            ("world_id", Sql::Integer(wid)),
            ("kind", s(kind)),
            ("subtype", s(&tier)),
            ("name", s(&name)),
            ("summary", or_null(strip(f.get("summary").unwrap_or("")))),
            ("body", or_null(strip(f.get("body").unwrap_or("")))),
            ("image_url", image.map_or(Sql::Null, |u| s(&u))),
        ],
    )?;
    redirect(back)
}

pub(super) fn race_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    lore_entry_new(c, "race", "races", "/races")
}

pub(super) fn profession_new(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    lore_entry_new(c, "profession", "professions", "/professions")
}

pub(super) fn lore_entry_delete(c: &mut Ctx, id: i64, kind: &str, back: &str) -> Option<Response<Body>> {
    let e = world_entity(c, id)?;
    if e.get("kind").and_then(|v| v.as_str()) != Some(kind) {
        return None;
    }
    c.db.execute("DELETE FROM entity_relations WHERE source_id = ?1 OR target_id = ?1", [id]).ok()?;
    let _ = c.db.execute("DELETE FROM entity_map_links WHERE entity_id = ?1", [id]);
    c.db.execute("DELETE FROM entities WHERE id = ?1", [id]).ok()?;
    redirect(back)
}

pub(super) fn race_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lore_entry_delete(c, ids[0], "race", "/races")
}

pub(super) fn profession_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    lore_entry_delete(c, ids[0], "profession", "/professions")
}
