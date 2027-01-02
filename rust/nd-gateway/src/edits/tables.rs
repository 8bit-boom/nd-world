//! random tables (app/routers/tables.py)
use super::*;

// ── random tables (app/routers/tables.py) ────────────────────────────────────

/// `_slugify`: lowercase ASCII words joined by "-", at most 50 characters, unique over every table ("-2", "-3", ...); None for a non-ASCII
/// name (Python lowercases first, which can turn a non-ASCII letter into an ASCII one)
pub fn table_slug_pub(db: &Connection, name: &str) -> Option<String> {
    table_slug(db, name)
}

pub(super) fn table_slug(db: &Connection, name: &str) -> Option<String> {
    let mut slug = String::new();
    let mut dash = false;
    for ch in crate::textfold::ascii_fold(name).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let base: String = slug.trim_matches('-').chars().take(50).collect();
    let base = if base.is_empty() { "table".to_string() } else { base };
    let taken = |sl: &str| -> Option<bool> {
        db.query_row("SELECT count(*) FROM random_tables WHERE slug = ?1", [sl], |r| r.get::<_, i64>(0)).ok().map(|n| n > 0)
    };
    let mut slug = base.clone();
    let mut n = 2;
    while taken(&slug)? {
        slug = format!("{base}-{n}");
        n += 1;
    }
    Some(slug)
}

/// `str(form.get("entries_json", "[]") or "[]")` kept when it parses as JSON, else "[]"
pub(super) fn entries_json(f: &Form) -> Option<String> {
    let raw = match f.get("entries_json") {
        None | Some("") => "[]",
        Some(v) => v,
    };
    if serde_json::from_str::<Value>(raw).is_ok() {
        return Some(raw.to_string());
    }
    // Python: json.loads raises -> raw_entries = "[]" (a 303 with the entries reset); what it READS
    // (bare NaN / Infinity, detected by re-parsing with the tokens nulled) is stored verbatim, as
    // Python stores the raw text
    let python_ok = {
        let stripped = raw.replace("NaN", "null").replace("Infinity", "null");
        serde_json::from_str::<Value>(stripped.as_str()).is_ok()
    };
    if python_ok {
        return Some(raw.to_string());
    }
    Some("[]".to_string())
}

pub(super) fn table_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("tables")? {
        return None;
    }
    let name = field_or(&f, "name", "", "Unnamed Table");
    let owner = if c.p.is_gm || c.is_assistant() { Sql::Null } else { Sql::Integer(c.p.user_id) };
    let slug = table_slug(&c.db, &name)?;
    let id = orm::insert(
        &c.db,
        "random_tables",
        &[
            ("world_id", Sql::Integer(wid)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("category", s(&field_or(&f, "category", "", "general"))),
            ("description", s(&strip(f.get("description").unwrap_or("")))),
            ("is_builtin", Sql::Integer(0)),
            ("entries_json", s(&entries_json(&f)?)),
            ("created_by_user_id", owner),
        ],
    )?;
    redirect(&format!("/tables/{id}/edit"))
}

/// The table by id and the viewer's right to edit it (`_can_edit_table_row`, judged by the table's own world): Ok(table), or Err(Python's
/// 404 / 403 answer). A GM edits any world's table; anyone else only a global one or the active world's (their role elsewhere is not known here).
pub(super) fn editable_table(c: &Ctx, id: i64, builtin_delete: bool) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let Some(t) = row(&c.db, "SELECT * FROM random_tables WHERE id = ?1", id) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if builtin_delete && t.get("is_builtin").and_then(|v| v.as_i64()).unwrap_or(0) != 0 {
        return Some(Err(crate::ai_more::detail(StatusCode::FORBIDDEN, "Cannot delete built-in tables")));
    }
    match t.get("world_id").and_then(|v| v.as_i64()) {
        None => {}
        Some(w) if Some(w) == c.world_id() || c.p.is_gm => {}
        Some(_) => return None,
    }
    if crate::pages::can_edit_table_row(&c.db, &c.p, &t)? {
        Some(Ok(t))
    } else {
        Some(Err(crate::idpages::refusal(403)))
    }
}

pub(super) fn table_update(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    let t = match editable_table(c, id, false)? {
        Ok(t) => t,
        Err(r) => return Some(r),
    };
    let mut set: Vec<(&str, Sql)> = vec![];
    let name;
    if t.get("is_builtin").and_then(|v| v.as_i64()).unwrap_or(0) == 0 {
        let old = t.get("name")?.as_str()?.to_string();
        name = field_or(&f, "name", &old, &old);
        set.push(("name", s(&name)));
        set.push(("category", s(&field_or(&f, "category", "", "general"))));
        set.push(("description", s(&strip(f.get("description").unwrap_or("")))));
    }
    set.push(("entries_json", s(&entries_json(&f)?)));
    orm::update(&c.db, "random_tables", id, &set)?;
    redirect(&format!("/tables/{id}/edit?saved=1"))
}

pub(super) fn table_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    if let Err(r) = editable_table(c, id, true)? {
        return Some(r);
    }
    c.db.execute("DELETE FROM random_tables WHERE id = ?1", [id]).ok()?;
    redirect("/tables")
}

pub(super) fn table_roll(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    use rand::Rng;
    let t = row(&c.db, "SELECT * FROM random_tables WHERE id = ?1", ids[0])?;
    // world_row_visible: a global table, or one of the viewer's active world with the section open to them
    if let Some(w) = t.get("world_id").and_then(|v| v.as_i64()) {
        let world = c.p.world.clone()?;
        if Some(w) != c.world_id() || !crate::pages::section_ok(&c.p, Some(&world), "tables")? {
            return None;
        }
    }
    let raw = t.get("entries_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let entries = serde_json::from_str::<Value>(raw).ok()?.as_array()?.clone();
    if entries.is_empty() {
        return None;
    }
    // weights: max(0, int(e.get("weight", 1) or 1)) - whole numbers only here
    let mut weights = vec![];
    for e in &entries {
        let e = e.as_object()?;
        let w = match e.get("weight") {
            None | Some(Value::Null) => 1,
            Some(Value::Number(n)) if n.is_i64() => match n.as_i64()? {
                0 => 1,
                x => x.max(0),
            },
            Some(Value::Bool(false)) => 1,
            _ => return None,
        };
        weights.push(w);
    }
    let sum: i64 = weights.iter().sum();
    let total = if sum == 0 { entries.len() as i64 } else { sum };
    if sum == 0 {
        weights = vec![1; entries.len()];
    }
    let mut rng = rand::thread_rng();
    let roll = rng.gen_range(1..=total);
    let pick_sum: i64 = weights.iter().sum();
    let mut x = rng.gen_range(0..pick_sum);
    let mut chosen = &entries[entries.len() - 1];
    for (e, w) in entries.iter().zip(&weights) {
        if x < *w {
            chosen = e;
            break;
        }
        x -= w;
    }
    // an entry's [gmonly] / [for=] / [reveal=] / [redacted] parts are not read out to anyone but the GM
    let label = crate::audience::value_text_for(&chosen.get("label").cloned().unwrap_or(json!("")), crate::audience::of(c.p.is_gm, c.p.user_id));
    json_response(&json!({"result": label, "roll": roll, "total": total}))
}
