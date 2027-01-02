//! quests (app/routers/quests.py)
use super::*;

// ── quests (app/routers/quests.py) ───────────────────────────────────────────

/// The quest by id and the viewer's right to edit it (`world_can_edit_row` on the quest's own world): Ok(quest), or Err(Python's 404 / 403).
/// A GM edits any world's quest; anyone else only the active world's.
pub(super) fn editable_quest(c: &Ctx, id: i64) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let Some(q) = row(&c.db, "SELECT * FROM quests WHERE id = ?1", id) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if !c.p.is_gm && q.get("world_id")?.as_i64() != c.world_id() {
        return None;
    }
    let allowed = if c.p.is_gm { true } else { c.can_edit_row("quests", q.get("created_by_user_id").and_then(|v| v.as_i64()))? };
    Some(if allowed { Ok(q) } else { Err(crate::idpages::refusal(403)) })
}

pub(super) fn quest_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("quests")? {
        return None;
    }
    let parent = opt_int_field(&f, "parent_id").ok()?;
    let party = opt_int_field(&f, "assigned_party_id").ok()?;
    let owner = if c.p.is_gm || c.is_assistant() { Sql::Null } else { Sql::Integer(c.p.user_id) };
    let id = orm::insert(
        &c.db,
        "quests",
        &[
            ("world_id", Sql::Integer(wid)),
            ("title", s(&field_or(&f, "title", "", "Untitled Quest"))),
            ("status", s(&field_or(&f, "status", "active", "active"))),
            ("category", s(&field_or(&f, "category", "main", "main"))),
            ("summary", s(&strip(f.get("summary").unwrap_or("")))),
            ("body", s(f.get("body").unwrap_or(""))),
            ("parent_id", parent.map_or(Sql::Null, Sql::Integer)),
            ("assigned_party_id", party.map_or(Sql::Null, Sql::Integer)),
            ("created_by_user_id", owner),
            ("linked_entities_json", s(&links_json(&f)?)),
        ],
    )?;
    redirect(&format!("/quests/{id}"))
}

pub(super) fn quest_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    let q = match editable_quest(c, id)? {
        Ok(q) => q,
        Err(r) => return Some(r),
    };
    let old_title = q.get("title")?.as_str()?.to_string();
    let mut title = field_or(&f, "title", &old_title, &old_title);
    let parent = match f.get("parent_id") {
        None | Some("") => None,
        Some(v) => Some(py_int(v)?).filter(|p| *p != id),
    };
    let party = opt_int_field(&f, "assigned_party_id").ok()?;
    let mut links = links_json(&f)?;
    let mut summary = strip(f.get("summary").unwrap_or(""));
    let mut body = f.get("body").unwrap_or("").to_string();
    // what the page did not show this person is not lost when they save: linked entries they may not know of, and - for a player,
    // whose form holds the filtered text - the hidden blocks
    if !c.p.is_gm {
        links = keep_unseen_links(c, q.get("world_id")?.as_i64()?, q.get("linked_entities_json"), &links);
        if !c.is_assistant() {
            let old = |k: &str| q.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let viewer = crate::audience::Viewer::Player(c.p.user_id);
            title = crate::audience::keep_unshown(&old_title, &title, viewer);
            summary = crate::audience::keep_unshown(&old("summary"), &summary, viewer);
            body = crate::audience::keep_unshown(&old("body"), &body, viewer);
        }
    }
    orm::update(
        &c.db,
        "quests",
        id,
        &[
            ("title", s(&title)),
            ("status", s(&field_or(&f, "status", "active", "active"))),
            ("category", s(&field_or(&f, "category", "main", "main"))),
            ("summary", s(&summary)),
            ("body", s(&body)),
            ("parent_id", parent.map_or(Sql::Null, Sql::Integer)),
            ("assigned_party_id", party.map_or(Sql::Null, Sql::Integer)),
            ("linked_entities_json", s(&links)),
        ],
    )?;
    redirect(&format!("/quests/{id}?saved=1"))
}

/// The saved links to entries the person saving may not know of, added back to the list their form sent.
fn keep_unseen_links(c: &Ctx, world: i64, old: Option<&Value>, sent: &str) -> String {
    let parse = |s: &str| serde_json::from_str::<Vec<Value>>(s).unwrap_or_default();
    let old = old.and_then(Value::as_str).map(parse).unwrap_or_default();
    let seen = crate::audience::seen_entity_ids(&c.db, world, crate::audience::Viewer::Player(c.p.user_id)).unwrap_or_default();
    let mut links = parse(sent);
    let id_of = |v: &Value| v.get("entity_id").and_then(Value::as_i64);
    let have: std::collections::HashSet<i64> = links.iter().filter_map(id_of).collect();
    let hidden: Vec<Value> = old.into_iter().filter(|l| id_of(l).is_some_and(|i| !seen.contains(&i) && !have.contains(&i))).collect();
    if hidden.is_empty() {
        return sent.to_string();
    }
    links.extend(hidden);
    Value::Array(links).to_string()
}

pub(super) fn quest_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    if let Err(r) = editable_quest(c, id)? {
        return Some(r);
    }
    orm::bulk_update(&c.db, "quests", &[("parent_id", Sql::Null)], "quests.parent_id = ?", &[Sql::Integer(id)])?;
    c.db.execute("DELETE FROM main.quests WHERE id = ?1", [id]).ok()?;
    redirect("/quests")
}

pub(super) fn quest_status(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let body = c.json()?;
    let q = match editable_quest(c, id)? {
        Ok(q) => q,
        Err(r) => return Some(r),
    };
    let status = match body.get("status") {
        None => String::new(),
        Some(Value::String(v)) => strip(v),
        Some(_) => return None, // str() of another JSON type ("None", "True", "[1, 2]"): Python's call
    };
    let mut current = q.get("status").cloned().unwrap_or(Value::Null);
    if !status.is_empty() {
        orm::update(&c.db, "quests", id, &[("status", s(&status))])?;
        orm::touch(&c.db, q.get("world_id")?.as_i64()?)?;
        current = json!(status);
    }
    json_response(&json!({"status": current}))
}
