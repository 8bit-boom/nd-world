//! sessions (app/routers/sessions.py)
use super::*;

// ── sessions (app/routers/sessions.py) ───────────────────────────────────────

/// `int(form.get(name) or default)`
pub(super) fn int_or(f: &Form, name: &str, default: i64) -> Option<i64> {
    match f.get(name) {
        None | Some("") => Some(default),
        Some(v) => py_int(v),
    }
}

pub(super) fn session_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("sessions")? {
        return None;
    }
    let date = strip(f.get("session_date").unwrap_or(""));
    let id = orm::insert(
        &c.db,
        "game_sessions",
        &[
            ("world_id", Sql::Integer(wid)),
            ("title", s(&field_or(&f, "title", "", "Untitled Session"))),
            ("session_num", Sql::Integer(int_or(&f, "session_num", 1)?)),
            ("session_date", if date.is_empty() { Sql::Null } else { s(&date) }),
            ("summary", s(f.get("summary").unwrap_or(""))),
            ("party_id", opt_int_field(&f, "party_id").ok()?.map_or(Sql::Null, Sql::Integer)),
            ("xp_awarded", Sql::Integer(int_or(&f, "xp_awarded", 0)?)),
        ],
    )?;
    redirect(&format!("/sessions/{id}"))
}

/// The session by id, of the viewer's active world, with session edit rights there (`_require_edit_section` by membership)
pub(super) fn editable_session(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let gs = row(&c.db, "SELECT * FROM game_sessions WHERE id = ?1", id)?;
    // Python checks the SESSION'S own world (`_require_edit_section(request, db.get(World, gs.world_id))`), not the active one: a GM saving a recap from a page
    // opened with ?w=<world> (the save request carries no ?w=, so the active world falls back to the cookie's) must not be refused
    if c.p.is_gm {
        return Some(gs);
    }
    if gs.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_section("sessions")? {
        return None;
    }
    Some(gs)
}

pub(super) fn session_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let id = ids[0];
    let f = c.form()?;
    let gs = editable_session(c, id)?;
    let old_title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let old_num = gs.get("session_num").and_then(|v| v.as_i64())?;
    let date = strip(f.get("session_date").unwrap_or(""));
    // npc_entity_ids: entity ids, and "pc:<id>" for player characters (each list in the order given)
    let (mut ents, mut pcs) = (vec![], vec![]);
    for v in f.0.iter().filter(|(k, _)| k == "npc_entity_ids").map(|(_, v)| v.as_str()) {
        match v.strip_prefix("pc:") {
            Some(p) => pcs.push(py_int(p)?),
            None => ents.push(py_int(v)?),
        }
    }
    let name_of = |table: &str, i: i64| -> Value {
        c.db.query_row(&format!("SELECT name FROM {table} WHERE id = ?1"), [i], |r| r.get::<_, Option<String>>(0)).ok().flatten().map_or(json!(""), |n| json!(n))
    };
    // picks the person saving may not know of are not on their page: they stay
    if !c.p.is_gm {
        let seen = crate::audience::seen_entity_ids(&c.db, gs.get("world_id")?.as_i64()?, crate::audience::Viewer::Player(c.p.user_id)).unwrap_or_default();
        let old = gs.get("npcs_json").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok()).unwrap_or_default();
        for n in old.iter().filter(|n| n.get("kind").and_then(Value::as_str) != Some("player_character")) {
            if let Some(i) = n.get("entity_id").and_then(Value::as_i64).filter(|i| !seen.contains(i) && !ents.contains(i)) {
                ents.push(i);
            }
        }
    }
    let mut npcs = vec![];
    for i in &ents {
        npcs.push(json!({"entity_id": i, "name": name_of("entities", *i), "kind": "entity"}));
    }
    for i in &pcs {
        npcs.push(json!({"entity_id": i, "name": name_of("player_characters", *i), "kind": "player_character"}));
    }
    orm::update(
        &c.db,
        "game_sessions",
        id,
        &[
            ("title", s(&field_or(&f, "title", &old_title, &old_title))),
            ("session_num", Sql::Integer(int_or(&f, "session_num", old_num)?)),
            ("session_date", if date.is_empty() { Sql::Null } else { s(&date) }),
            ("summary", s(f.get("summary").unwrap_or(""))),
            ("party_id", opt_int_field(&f, "party_id").ok()?.map_or(Sql::Null, Sql::Integer)),
            ("npcs_json", s(&nd_render::py_dumps(&Value::Array(npcs)))),
        ],
    )?;
    redirect(&format!("/sessions/{id}?saved=1"))
}

/// The session's prep list (`json.loads(gs.prep_json or "[]")`) - a list, or Python's call
pub(super) fn prep_list(gs: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = gs.get("prep_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw).ok()? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

pub(super) fn save_prep(c: &Ctx, id: i64, prep: Vec<Value>) -> Option<Response<Body>> {
    let v = Value::Array(prep);
    orm::update(&c.db, "game_sessions", id, &[("prep_json", s(&nd_render::py_dumps(&v)))])?;
    json_response(&json!({"prep": v}))
}

pub(super) fn prep_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let gs = editable_session(c, ids[0])?;
    // int(body.get("index", -1)): a missing key is -1; null (int(None)) and other types are Python's
    let idx = match body.get("index") {
        None => -1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        Some(_) => return None,
    };
    let mut prep = prep_list(&gs)?;
    if idx >= 0 && (idx as usize) < prep.len() {
        let item = prep[idx as usize].as_object_mut()?;
        let done = match item.get("done") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => false,
            Some(Value::Bool(true)) => true,
            _ => return None, // `not` of another value: Python's truthiness rules
        };
        item.insert("done".into(), json!(!done));
    }
    save_prep(c, ids[0], prep)
}

pub(super) fn prep_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let gs = editable_session(c, ids[0])?;
    let task = strip(json_text(&body, "task", "")?);
    let mut prep = prep_list(&gs)?;
    if !task.is_empty() {
        prep.push(json!({"task": task, "done": false}));
    }
    save_prep(c, ids[0], prep)
}

pub(super) fn prep_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = editable_session(c, ids[0])?;
    let mut prep = prep_list(&gs)?;
    let idx = ids[1];
    if idx >= 0 && (idx as usize) < prep.len() {
        prep.remove(idx as usize);
    }
    save_prep(c, ids[0], prep)
}

// ── sessions, continued ──────────────────────────────────────────────────────

pub(super) fn session_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let gs = editable_session(c, ids[0])?;
    // pictures uploaded for the session go with it (delete_own_pictures: files, thumbnails, display copies): Python's
    let media = gs.get("recap_media_json").and_then(|v| v.as_str()).unwrap_or("");
    if !media.is_empty() {
        match serde_json::from_str::<Value>(media) {
            Ok(Value::Array(items)) => {
                if items.iter().any(|it| it.get("kind").and_then(|k| k.as_str()) == Some("image") && py_truthy(it.get("own"))) {
                    return None;
                }
            }
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    let id = ids[0];
    orm::bulk_update(&c.db, "combat_sessions", &[("game_session_id", Sql::Null)], "game_session_id = ?", &[Sql::Integer(id)])?;
    orm::bulk_update(&c.db, "facts", &[("game_session_id", Sql::Null)], "game_session_id = ?", &[Sql::Integer(id)])?;
    c.db.execute("DELETE FROM main.game_sessions WHERE id = ?1", [id]).ok()?;
    // the raw-recording archive, <DB_PATH dir>/uploads/live/<id> (shutil.rmtree(..., ignore_errors=True))
    let live = uploads_root(c)?.join("live").join(id.to_string());
    c.removals.push(live);
    redirect("/sessions")
}

pub(super) fn session_recap_publish(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    editable_session(c, ids[0])?;
    let text = f.get("player_summary").unwrap_or("").to_string();
    let published = !opt(&f, "publish", "").is_empty() && !strip(&text).is_empty();
    orm::update(&c.db, "game_sessions", ids[0], &[("player_summary", s(&text)), ("player_summary_published", Sql::Integer(published as i64))])?;
    redirect(&format!("/sessions/{}", ids[0]))
}

pub(super) fn session_live_clear(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    editable_session(c, ids[0])?;
    orm::update(&c.db, "game_sessions", ids[0], &[("live_transcript", s("")), ("live_transcript_segments_json", s(""))])?;
    // the stored segments' texts go with it (the raw audio files stay listed, as before)
    if crate::live_segments::ensure_tables(&c.db) {
        c.db.execute("DELETE FROM live_segments WHERE game_session_id = ?1", [ids[0]]).ok()?;
        c.db.execute("DELETE FROM live_marks WHERE game_session_id = ?1", [ids[0]]).ok()?;
        c.db.execute("UPDATE game_sessions SET live_transcript_legacy = NULL WHERE id = ?1", [ids[0]]).ok()?;
    }
    json_response(&json!({"transcript": ""}))
}

/// A stored JSON list column as `json.loads(col or "[]")` reads it (canonical text only, else Python's)
pub(super) fn stored_list(m: &Map<String, Value>, k: &str) -> Option<Vec<Value>> {
    let raw = m.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match canonical_json(raw)? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

pub(super) fn session_loot(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let gs = editable_session(c, ids[0])?;
    let mut loot = stored_list(&gs, "loot_json")?;
    let action = b.get("action");
    if action.and_then(|v| v.as_str()) == Some("add") {
        let qty = match b.get("qty") {
            None => 1,
            Some(v) if !py_truthy(Some(v)) => 1,
            Some(Value::Number(n)) => n.as_i64()?,
            _ => return None, // int() of text / floats: Python's
        };
        let mut item = Map::new();
        item.insert("name".into(), b.get("name").cloned().unwrap_or(json!("Item")));
        item.insert("qty".into(), json!(qty));
        item.insert("notes".into(), b.get("notes").cloned().unwrap_or(json!("")));
        loot.push(Value::Object(item));
        let list = Value::Array(loot);
        orm::update(&c.db, "game_sessions", ids[0], &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
        return json_response(&json!({"loot": list}));
    }
    let idx = match b.get("index") {
        None => -1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    if !(0..loot.len() as i64).contains(&idx) {
        return None;
    }
    let item = loot.remove(idx as usize);
    let list = Value::Array(loot);
    orm::update(&c.db, "game_sessions", ids[0], &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
    if action.and_then(|v| v.as_str()) == Some("transfer") {
        if let Some(pid) = gs.get("party_id").and_then(|v| v.as_i64()) {
            if let Some(party) = row(&c.db, "SELECT * FROM parties WHERE id = ?1", pid) {
                let mut pl = stored_list(&party, "loot_json")?;
                pl.push(item);
                orm::update(&c.db, "parties", pid, &[("loot_json", s(&nd_render::py_dumps(&Value::Array(pl))))])?;
            }
        }
    }
    json_response(&json!({"loot": list}))
}

pub(super) fn session_xp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let gs = editable_session(c, ids[0])?;
    let delta = match b.get("delta") {
        None => 0,
        Some(Value::Number(n)) => n.as_i64().filter(|v| v.abs() < 1 << 40)?,
        _ => return None,
    };
    let party = gs.get("party_id").and_then(|v| v.as_i64()).and_then(|pid| row(&c.db, "SELECT * FROM parties WHERE id = ?1", pid));
    let given = b.get("pc_ids").cloned().unwrap_or(Value::Null);
    let pc_ids: Vec<i64> = if py_truthy(Some(&given)) {
        given.as_array()?.iter().map(|v| v.as_i64()).collect::<Option<_>>()?
    } else if let Some(p) = &party {
        stored_list(p, "member_pc_ids_json")?.iter().map(|v| v.as_i64()).collect::<Option<_>>()?
    } else {
        vec![]
    };
    let mut pcs: Vec<Map<String, Value>> = vec![];
    let mut seen: Vec<i64> = vec![];
    let mut sorted = pc_ids.clone();
    sorted.sort();
    for id in sorted {
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        if let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) {
            pcs.push(pc);
        }
    }
    let (mut updated, mut awarded) = (vec![], Map::new());
    for pc in &pcs {
        let xp = pc.get("xp")?.as_i64()?; // a NULL xp is Python's TypeError
        let tpl = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0);
        if tpl.is_some() && !pc_maxima(&c.db, pc)?.4 {
            return None; // a custom system's own XP fields (apply_xp_award): Python's
        }
        orm::update(&c.db, "player_characters", pc.get("id")?.as_i64()?, &[("xp", Sql::Integer((xp + delta).max(0)))])?;
        let name = pc.get("name").cloned().unwrap_or(Value::Null);
        updated.push(name.clone());
        match name {
            Value::String(n) => {
                awarded.insert(n, json!(delta));
            }
            _ => return None, // a None name as a dict key: Python's
        }
    }
    let total = col_int(&gs, "xp_awarded") + delta;
    orm::update(&c.db, "game_sessions", ids[0], &[("xp_awarded", Sql::Integer(total))])?;
    if let (Some(p), false) = (&party, awarded.is_empty()) {
        let mut ledger = stored_list(p, "xp_json")?;
        let now = orm::now_stamp();
        ledger.push(json!({"ts": now[..19].replacen(' ', "T", 1), "amount": delta, "session_id": ids[0], "awarded": Value::Object(awarded)}));
        let keep = ledger.split_off(ledger.len().saturating_sub(100));
        orm::update(&c.db, "parties", p.get("id")?.as_i64()?, &[("xp_json", s(&nd_render::py_dumps(&Value::Array(keep))))])?;
    }
    orm::touch(&c.db, gs.get("world_id")?.as_i64()?)?;
    json_response(&json!({"updated": updated, "xp_awarded": total}))
}
