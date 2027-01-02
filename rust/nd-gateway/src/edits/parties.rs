//! parties (app/routers/parties.py)
use super::*;

// ── parties (app/routers/parties.py) ─────────────────────────────────────────

/// `_can_manage_parties`: the GM or an assistant, with parties:edit
pub(super) fn can_manage_parties(c: &Ctx) -> Option<bool> {
    Some(c.can_edit_section("parties")? && content_editor(c))
}

/// A stored JSON list of plain integers (None for anything else: Python's `in` / `==` would compare it its own way)
pub(super) fn int_list(v: Option<&Value>) -> Option<Vec<i64>> {
    let raw = v.and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Array(a) => a.iter().map(|x| x.as_i64()).collect(),
        _ => None,
    }
}

pub(super) fn ints_json(ids: &[i64]) -> String {
    nd_render::py_dumps(&json!(ids))
}

/// `_party_for_write` + `_party_edit_level`: the party of the active world and the viewer's level ("full" / "member" / "none")
pub(super) fn party_for_write(c: &Ctx, id: i64) -> Option<(Map<String, Value>, &'static str)> {
    let p = row(&c.db, "SELECT * FROM parties WHERE id = ?1", id)?;
    if p.get("world_id")?.as_i64() != c.world_id() {
        return None; // a GM's write in another world, or a 404: Python's
    }
    if can_manage_parties(c)? {
        return Some((p, "full"));
    }
    if !c.can_edit_section("parties")? {
        return Some((p, "none"));
    }
    let pcs = int_list(p.get("member_pc_ids_json"))?;
    let mut mine = false;
    for pc in pcs {
        let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc], |r| r.get(0)).ok().flatten();
        mine |= owner == Some(c.p.user_id);
    }
    Some((p, if mine { "member" } else { "none" }))
}

pub(super) fn party_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let world = c.world_id()?;
    if !can_manage_parties(c)? {
        return None;
    }
    let name = strip(opt(&f, "name", "New Party"));
    let name = if name.is_empty() { "New Party".to_string() } else { name };
    let id = orm::insert(&c.db, "parties", &[("world_id", Sql::Integer(world)), ("name", s(&name))])?;
    orm::touch(&c.db, world)?;
    redirect(&format!("/parties/{id}"))
}

pub(super) fn party_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let (p, level) = party_for_write(c, ids[0])?;
    let world = p.get("world_id")?.as_i64()?;
    // a member's form holds the filtered notes (idpages.rs): what was hidden from them is kept
    let kept = |k: &str| {
        let new = strip(f.get(k).unwrap_or(""));
        if level != "member" || c.p.is_gm {
            return new;
        }
        crate::audience::keep_unshown(p.get(k).and_then(Value::as_str).unwrap_or(""), &new, crate::audience::Viewer::Player(c.p.user_id))
    };
    let mut cols: Vec<(&str, Sql)> = vec![("notes", s(&kept("notes"))), ("goals", s(&kept("goals")))];
    match level {
        "none" => return Some(crate::idpages::refusal(403)), // Python's HTTPException(403): the viewer may not edit this party at all
        "full" => {
            let old = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let name = strip(f.get("name").unwrap_or(&old));
            cols.push(("name", s(if name.is_empty() { &old } else { &name })));
            // [int(v) for v in getlist(...)] — int()'s whitespace / sign; junk is the
            // 400 "Member ids must be numbers"
            let member_ids = |name: &str| -> Result<Vec<i64>, Response<Body>> {
                let mut out = vec![];
                for v in f.all(name) {
                    match py_int_str(v) {
                        PyIntStr::Ok(i) => out.push(i),
                        PyIntStr::Invalid => {
                            return Err(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Member ids must be numbers"))
                        }
                        PyIntStr::Forward => {
                            return Err(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Member ids must be numbers"))
                        }
                    }
                }
                Ok(out)
            };
            let pcs = match member_ids("member_pc_ids") { Ok(v) => v, Err(r) => return Some(r) };
            let ents = match member_ids("member_entity_ids") { Ok(v) => v, Err(r) => return Some(r) };
            let in_world = |table: &str, id: i64| -> bool {
                c.db.query_row(&format!("SELECT world_id FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, Option<i64>>(0)).ok().flatten() == Some(world)
            };
            let pcs: Vec<i64> = pcs.into_iter().filter(|i| in_world("player_characters", *i)).collect();
            let uid = c.p.user_id;
            // _visible_entity_ids: of these ids, the ones in this world the viewer may know exist —
            // a GM every existing one, anyone else only visible_to_players or shared with them
            let seen_of = |ids: &[i64]| -> Option<Vec<i64>> {
                if ids.is_empty() {
                    return Some(vec![]);
                }
                let marks = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
                let vis = if c.p.is_gm { "" } else {
                    " AND (visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?))"
                };
                let mut stmt = c.db.prepare_cached(&format!("SELECT id FROM entities WHERE id IN ({marks}) AND world_id = ?{vis}")).ok()?;
                let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = ids.iter().map(|i| Box::new(*i) as _).collect();
                params.push(Box::new(world));
                if !c.p.is_gm {
                    params.push(Box::new(uid));
                }
                let rows: Vec<i64> = stmt.query_map(rusqlite::params_from_iter(params.iter().map(|b| b.as_ref())), |r| r.get(0)).ok()?.filter_map(Result::ok).collect();
                Some(rows)
            };
            let mut ents: Vec<i64> = {
                let keep = seen_of(&ents)?;
                ents.into_iter().filter(|i| keep.contains(i)).collect()
            };
            if !c.p.is_gm {
                // the assistant's editor only listed the companions they may see; the hidden ones the
                // GM added are carried over untouched
                let old_ids: Vec<i64> = stored_list(&p, "member_entity_ids_json")?.iter().map(|v| v.as_i64()).collect::<Option<_>>()?;
                let seen_old = seen_of(&old_ids)?;
                ents.extend(old_ids.into_iter().filter(|i| !seen_old.contains(i)));
            }
            cols.push(("member_pc_ids_json", s(&ints_json(&pcs))));
            cols.push(("member_entity_ids_json", s(&ints_json(&ents))));
        }
        _ => {}
    }
    orm::update(&c.db, "parties", ids[0], &cols)?;
    orm::touch(&c.db, world)?;
    redirect(&format!("/parties/{}", ids[0]))
}

pub(super) fn party_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    orm::bulk_update(&c.db, "quests", &[("assigned_party_id", Sql::Null)], "assigned_party_id = ?", &[Sql::Integer(ids[0])])?;
    c.db.execute("DELETE FROM main.parties WHERE id = ?1", [ids[0]]).ok()?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    redirect("/parties")
}

pub(super) fn party_location(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    let kind = b.get("kind").and_then(|v| v.as_str());
    let loc = match kind {
        Some(k @ ("map" | "schematic")) => {
            let slug = strip(json_str(&b, "slug", Some(""))?);
            if slug.is_empty() {
                return None;
            }
            // float(x) of a JSON number (strings, bools and the rest: Python's)
            let num = |k: &str| -> Option<f64> { b.get(k).filter(|v| v.is_number())?.as_f64() };
            let (a, bk) = if k == "map" { ("lat", "lng") } else { ("x", "y") };
            let mut m = Map::new();
            m.insert("kind".into(), json!(k));
            m.insert("slug".into(), json!(slug));
            m.insert(a.into(), Value::from(num(a)?));
            m.insert(bk.into(), Value::from(num(bk)?));
            Value::Object(m)
        }
        _ if b.get("kind").map_or(true, |v| v.is_string() || v.is_null()) => json!({}),
        _ => return None,
    };
    if !loc.as_object()?.values().all(|v| !v.as_f64().is_some_and(|f| !f.is_finite())) {
        return None;
    }
    orm::update(&c.db, "parties", ids[0], &[("location_json", s(&nd_render::py_dumps(&loc)))])?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    json_response(&json!({"location": loc}))
}

pub(super) fn party_member_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let (p, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    let text = |k: &str| -> Option<String> {
        match b.get(k) {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Some(String::new()),
            Some(Value::String(v)) => Some(v.clone()),
            _ => None,
        }
    };
    let kind = text("kind")?;
    if kind != "pc" && (kind != "entity" || !c.p.is_gm) {
        return None; // a bad kind's 400, and a non-GM's view of hidden entities: Python's
    }
    let member_id = match b.get("id") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
        Some(Value::String(v)) if v.is_empty() => 0,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    let name = strip(&text("name")?);
    let world = p.get("world_id")?.as_i64()?;
    let table = if kind == "pc" { "player_characters" } else { "entities" };
    let found: Option<(i64, Option<i64>)> = if member_id != 0 {
        c.db.query_row(&format!("SELECT id, world_id FROM {table} WHERE id = ?1"), [member_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()
    } else if !name.is_empty() {
        c.db.query_row(&format!("SELECT id, world_id FROM {table} WHERE world_id = ?1 AND name = ?2 LIMIT 1"), rusqlite::params![world, name],
                       |r| Ok((r.get(0)?, r.get(1)?))).ok()
    } else {
        None
    };
    let (mid, mw) = found?;
    if mw != Some(world) {
        return None;
    }
    let field = if kind == "pc" { "member_pc_ids_json" } else { "member_entity_ids_json" };
    let mut list = int_list(p.get(field))?;
    let added = match list.iter().position(|x| *x == mid) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(mid);
            true
        }
    };
    orm::update(&c.db, "parties", ids[0], &[(field, s(&ints_json(&list)))])?;
    orm::touch(&c.db, world)?;
    json_response(&json!({"ok": true, "added": added}))
}

pub(super) const LOOT_NAME_MAX: usize = 120;
pub(super) const LOOT_NOTES_MAX: usize = 500;
pub(super) const LOOT_QTY_MAX: i64 = 9999;

/// `load_loot` for a stash that is already clean (every item an object with its own string `lid`, text name / notes, an int qty and int
/// claims); None for anything `load_loot` would repair (derived lids, str() of other values): Python's
/// `load_loot` (app/party_refs.py): bad JSON an empty stash, non-dict entries dropped, every item a
/// stable `lid` (a legacy item's is sha1 of "pos|name", derived not random), int qty >= 1, an int
/// `claimed_by` list, name / notes through str() with the falsy defaults. Never declines.
pub(crate) fn load_loot(p: &Map<String, Value>) -> Option<Vec<Map<String, Value>>> {
    let raw = p.get("loot_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let items = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        _ => vec![], // json.loads' ValueError, and every non-list it does parse
    };
    let mut seen: Vec<String> = vec![];
    let mut out = vec![];
    for (pos, it) in items.into_iter().enumerate() {
        let Some(mut m) = (match it {
            Value::Object(m) => Some(m),
            _ => None, // not a dict: dropped
        }) else {
            continue;
        };
        let raw_name = m.get("name").cloned().unwrap_or(Value::Null);
        let lid = match m.get("lid") {
            Some(Value::String(l)) if !l.is_empty() && !seen.iter().any(|x| x == l) => l.clone(),
            _ => {
                // sha1(f"{pos}|{item.get('name')}")[:8], re-hashed on a collision — the raw name as
                // Python's f-string str()s it
                let basis = format!("{}|{}", pos, py_str_val(&raw_name)
                    .or_else(|| match raw_name { Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&raw_name)), _ => None })
                    .unwrap_or_else(|| "None".into()));
                let mut lid = sha1_hex(&basis);
                while seen.iter().any(|x| *x == lid) {
                    lid = sha1_hex(&lid);
                }
                lid
            }
        };
        seen.push(lid.clone());
        // str(name or "Item")[:max]: a falsy name is "Item", str() of a number its spelling
        let name_val = if py_truthy(Some(&raw_name)) { raw_name.clone() } else { json!("Item") };
        let name = py_str_val(&name_val)
            .or_else(|| match name_val { Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&name_val)), _ => None })?;
        let name: String = name.chars().take(LOOT_NAME_MAX as usize).collect();
        // max(1, int(qty or 1)): falsy is 1; int() of a float truncs, of bad text falls back to 1
        let qty = match m.get("qty") {
            None | Some(Value::Null) => 1,
            Some(v) if !py_truthy(Some(v)) => 1,
            Some(Value::Bool(x)) => *x as i64,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) => i,
                None => n.as_f64().filter(|f| f.is_finite() && f.abs() < 9e15).map(|f| f.trunc() as i64).unwrap_or(1),
            },
            Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(i) => i, _ => 1 },
            Some(_) => 1,
        }
        .max(1);
        let notes_val = if py_truthy(m.get("notes")) { m.get("notes").cloned().unwrap() } else { json!("") };
        let notes = py_str_val(&notes_val)
            .or_else(|| match notes_val { Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&notes_val)), _ => None })?;
        let notes: String = notes.chars().take(LOOT_NOTES_MAX as usize).collect();
        // [i for i in claimed_by or [] if isinstance(i, int)] — a bool counts (json true stays true)
        let claimed: Vec<Value> = match m.get("claimed_by") {
            Some(Value::Array(a)) => a.iter().filter(|x| x.is_i64() || x.is_boolean()).cloned().collect(),
            _ => vec![],
        };
        m.insert("lid".into(), json!(lid));
        m.insert("name".into(), json!(name));
        m.insert("qty".into(), json!(qty));
        m.insert("notes".into(), json!(notes));
        m.insert("claimed_by".into(), Value::Array(claimed));
        out.push(m);
    }
    Some(out)
}

/// sha1(text).hexdigest()[:8]
pub(super) fn sha1_hex(text: &str) -> String {
    use sha1::Digest;
    let digest = sha1::Sha1::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>().chars().take(8).collect()
}

/// `_loot_int` with its refusals: Ok(value), Err(Some(400)), Err(None) to decline (a string or float int() reads: Python's)
pub(super) fn loot_int_r(b: &Map<String, Value>, key: &str, default: Option<Value>, lo: Option<i64>, hi: Option<i64>) -> Result<i64, Option<Response<Body>>> {
    let bad = |m: String| Err(Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m)));
    let v = match b.get(key).cloned().or(default) {
        None | Some(Value::Null) | Some(Value::Bool(_)) => return bad(format!("{key} must be a whole number")),
        Some(Value::Number(n)) => n.as_i64().ok_or(None)?,
        Some(Value::Array(_)) | Some(Value::Object(_)) => return bad(format!("{key} must be a whole number")),
        Some(Value::String(t)) => match py_int_str(&t) {
            PyIntStr::Ok(i) => i,
            PyIntStr::Invalid => return bad(format!("{key} must be a whole number")),
            PyIntStr::Forward => return Err(None),
        },
    };
    if lo.map_or(false, |l| v < l) || hi.map_or(false, |h| v > h) {
        return bad(format!("{key} is out of range"));
    }
    Ok(v)
}

/// Python's refusals of a stash edit (no such party, no edit right, a bad body, a bad item / member / action); Some(None) when it goes on
pub(super) fn loot_refusal(c: &Ctx, id: i64) -> Option<Option<Response<Body>>> {
    let detail = crate::ai_more::detail;
    let Some(p) = row(&c.db, "SELECT * FROM parties WHERE id = ?1", id) else {
        return Some(Some(detail(StatusCode::NOT_FOUND, "Not Found")));
    };
    if p.get("world_id")?.as_i64() != c.world_id() {
        return if c.p.is_gm { None } else { Some(Some(detail(StatusCode::NOT_FOUND, "Not Found"))) };
    }
    let (p, level) = party_for_write(c, id)?;
    if level == "none" {
        return Some(Some(detail(StatusCode::FORBIDDEN, "Forbidden")));
    }
    if let Some(r) = json_body_refusal(c.body)? {
        return Some(Some(r));
    }
    let b = c.json()?;
    let loot = load_loot(&p)?;
    let members = int_list(p.get("member_pc_ids_json"))?;
    let bad = |m: &str| Some(Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m.to_string())));
    macro_rules! int_or {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(r) => return r.map(Some),
            }
        };
    }
    let index_ok = || -> Option<Option<Response<Body>>> {
        match b.get("lid") {
            None | Some(Value::Null) => {
                let i = int_or!(loot_int_r(&b, "index", Some(json!(-1)), None, None));
                if !(0..loot.len() as i64).contains(&i) {
                    return bad("Invalid loot item");
                }
            }
            Some(lid) => {
                if !loot.iter().any(|it| it.get("lid") == Some(lid)) {
                    if !lid.is_string() {
                        return None; // Python's == between other types
                    }
                    return Some(Some(detail(StatusCode::CONFLICT, "That loot item no longer exists \u{2014} it was removed or given away. Refresh the page.")));
                }
            }
        }
        Some(None)
    };
    let member_ok = || -> Option<Option<Response<Body>>> {
        let pc = int_or!(loot_int_r(&b, "pc_id", None, None, None));
        if !members.contains(&pc) {
            return bad("That character is not in this party");
        }
        if level != "full" {
            let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc], |r| r.get(0)).ok().flatten();
            if owner != Some(c.p.user_id) {
                return Some(Some(detail(StatusCode::FORBIDDEN, "You can only do that for your own character.")));
            }
        }
        Some(None)
    };
    match b.get("action").and_then(|v| v.as_str()) {
        Some("add") => {
            match b.get("name") {
                Some(Value::String(n)) if !strip(n).is_empty() => {}
                _ => return bad("Item name is required"),
            }
            match b.get("notes") {
                None | Some(Value::String(_)) => {}
                _ => return bad("notes must be text"),
            }
            int_or!(loot_int_r(&b, "qty", Some(json!(1)), Some(1), Some(LOOT_QTY_MAX)));
        }
        Some("remove") => return index_ok(),
        Some("claim" | "unclaim" | "give") => {
            if let Some(r) = index_ok()? {
                return Some(Some(r));
            }
            return member_ok();
        }
        _ => return bad("action must be add, remove, claim, unclaim or give"),
    }
    Some(None)
}

pub(super) fn party_loot(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = loot_refusal(c, ids[0])? {
        return Some(r);
    }
    let b = c.json()?;
    let (p, level) = party_for_write(c, ids[0])?;
    if level == "none" {
        return None;
    }
    let mut loot = load_loot(&p)?;
    let members = int_list(p.get("member_pc_ids_json"))?;
    let index = |loot: &[Map<String, Value>]| -> Result<usize, Response<Body>> {
        match b.get("lid") {
            Some(Value::Null) | None => {
                let gone = crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid loot item");
                match loot_int_r(&b, "index", Some(json!(-1)), None, None) {
                    Ok(i) if (0..loot.len() as i64).contains(&i) => Ok(i as usize),
                    Ok(_) => Err(gone),
                    Err(r) => Err(r.unwrap_or(gone)),
                }
            }
            Some(lid) => loot.iter().position(|it| it.get("lid") == Some(lid)).ok_or_else(|| {
                crate::ai_more::detail(StatusCode::CONFLICT, "That loot item no longer exists \u{2014} it was removed or given away. Refresh the page.")
            }),
        }
    };
    match b.get("action").and_then(|v| v.as_str()) {
        Some("add") => {
            let name = match b.get("name") {
                Some(Value::String(t)) if !strip(t).is_empty() => t.clone(),
                _ => return Some(detail400("Item name is required")),
            };
            let notes = match b.get("notes") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(t)) => t.clone(),
                Some(_) => return Some(detail400("notes must be text")),
            };
            let qty = match loot_int_r(&b, "qty", Some(json!(1)), Some(1), Some(LOOT_QTY_MAX)) {
                Ok(q) => q,
                Err(r) => return r,
            };
            let lid = format!("{:08x}", rand::random::<u32>());
            let mut m = Map::new();
            m.insert("lid".into(), json!(lid));
            m.insert("name".into(), json!(take_chars(&strip(&name), LOOT_NAME_MAX)));
            m.insert("qty".into(), json!(qty));
            m.insert("notes".into(), json!(take_chars(&strip(&notes), LOOT_NOTES_MAX)));
            m.insert("claimed_by".into(), json!([]));
            loot.push(m);
        }
        Some("remove") => {
            let i = index(&loot).ok()?;
            loot.remove(i);
        }
        Some(a @ ("claim" | "unclaim")) => {
            let i = index(&loot).ok()?;
            let pc = match loot_int_r(&b, "pc_id", None, None, None) {
                Ok(v) => v,
                Err(r) => return r,
            };
            if !members.contains(&pc) {
                return Some(detail400("That character is not in this party"));
            }
            if level != "full" {
                let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc], |r| r.get(0)).ok().flatten();
                if owner != Some(c.p.user_id) {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You can only do that for your own character."));
                }
            }
            let claimed = loot[i].get_mut("claimed_by")?.as_array_mut()?;
            let at = claimed.iter().position(|x| x.as_i64() == Some(pc));
            match (a, at) {
                ("claim", None) => claimed.push(json!(pc)),
                ("unclaim", Some(k)) => {
                    claimed.remove(k);
                }
                _ => {}
            }
        }
        Some("give") => {
            let i = index(&loot).ok()?;
            let pc_id = match loot_int_r(&b, "pc_id", None, None, None) {
                Ok(v) => v,
                Err(r) => return r,
            };
            if !members.contains(&pc_id) {
                return Some(detail400("That character is not in this party"));
            }
            if level != "full" {
                let owner: Option<i64> = c.db.query_row("SELECT owner_user_id FROM player_characters WHERE id = ?1", [pc_id], |r| r.get(0)).ok().flatten();
                if owner != Some(c.p.user_id) {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You can only do that for your own character."));
                }
            }
            let have = loot[i].get("qty")?.as_i64()?;
            let n = match loot_int_r(&b, "qty", Some(json!(have)), Some(1), Some(LOOT_QTY_MAX)) {
                Ok(n) => n,
                Err(r) => return r,
            };
            let bad = |m: String| Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m));
            if n > have {
                return bad(format!("Only {have} available"));
            }
            let native = match row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", pc_id) {
                Some(pc) => Some((pc_maxima(&c.db, &pc)?.4, pc)),
                None => None,
            };
            let Some((true, pc)) = native else {
                return bad("Custom-sheet characters keep their inventory in the sheet's own fields \u{2014} add it there instead.".into());
            };
            let name = loot[i].get("name")?.as_str()?.to_string();
            let notes = loot[i].get("notes").cloned().unwrap_or(json!(""));
            let raw = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
            let mut gear = match serde_json::from_str::<Value>(raw).ok()? {
                Value::Array(a) => a,
                _ => vec![],
            };
            let mut hit = None;
            for (k, g) in gear.iter().enumerate() {
                let Some(m) = g.as_object() else { continue };
                let gname = match m.get("name") {
                    None => String::new(),
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => py_str_val(v)?, // str() of another value: Python's
                };
                if strip(&gname).to_lowercase() == name.to_lowercase() {
                    hit = Some(k);
                    break;
                }
            }
            match hit {
                Some(k) => {
                    let m = gear[k].as_object_mut()?;
                    // int(match.get("qty") or 0) + n; a TypeError / ValueError is n
                    let q = match m.get("qty") {
                        None | Some(Value::Null) | Some(Value::Bool(false)) => Some(0),
                        Some(Value::Bool(true)) => Some(1),
                        Some(Value::Number(x)) if x.is_i64() => x.as_i64(),
                        Some(Value::Number(x)) => match x.as_f64() {
                            Some(f) if f.is_finite() && f.abs() < 1e15 => Some(f.trunc() as i64),
                            _ => return None,
                        },
                        Some(Value::String(s)) if s.is_empty() => Some(0), // "" or 0
                        Some(Value::String(s)) => {
                            // int(text): ASCII digits with an optional sign and padding; underscores and other digits are Python's
                            let t = s.trim_matches(|ch: char| ch.is_ascii_whitespace());
                            let digits = t.strip_prefix(['+', '-']).unwrap_or(t);
                            if !s.is_ascii() || s.contains('_') {
                                return None;
                            }
                            if !digits.is_empty() && digits.len() < 16 && digits.bytes().all(|b| b.is_ascii_digit()) { t.parse::<i64>().ok() } else { None }
                        }
                        Some(_) => None,
                    };
                    m.insert("qty".into(), json!(q.map_or(n, |q| q + n)));
                }
                None => gear.push(json!({"name": name, "qty": n, "weight": 0, "equipped": false, "notes": notes})),
            }
            orm::update(&c.db, "player_characters", pc_id, &[("equipment_json", s(&nd_render::py_dumps(&Value::Array(gear))))])?;
            if n == have {
                loot.remove(i);
            } else {
                loot[i].insert("qty".into(), json!(have - n));
            }
        }
        _ => return Some(detail400("action must be add, remove, claim, unclaim or give")),
    }
    let list = Value::Array(loot.into_iter().map(Value::Object).collect());
    orm::update(&c.db, "parties", ids[0], &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    json_response(&json!({"loot": list}))
}
