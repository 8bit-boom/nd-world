//! calendar (app/routers/calendar.py)
use super::*;

// ── calendar (app/routers/calendar.py) ───────────────────────────────────────

/// `_safe_int(value, default)` for a JSON value: whole numbers and missing / null only (anything else - a float, text, a bool - is
/// read by Python's int() in its own way: Python's call)
/// `_safe_int(value, default)` = int(value) with the fallback on anything int() raises on (junk
/// text, containers); a bool is 1/0, a float truncs, int()-readable text parses, Unicode digits are
/// Python's (decline)
pub(super) fn safe_int_json(v: Option<&Value>, default: i64) -> Option<i64> {
    match v {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite() && f.abs() < 9e15).map(|f| f.trunc() as i64),
        Some(Value::Bool(x)) => Some(*x as i64),
        Some(Value::String(t)) => match py_int_str(t) {
            PyIntStr::Ok(i) => Some(i),
            PyIntStr::Invalid => Some(default),
            PyIntStr::Forward => None,
        },
        Some(_) => Some(default),
    }
}

/// `int(body[k]) if body.get(k) else None` for a JSON value
pub(super) fn opt_int_json(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) if n.is_i64() => Ok(match n.as_i64() {
            Some(0) => None,
            x => x,
        }),
        Some(Value::String(t)) if t.is_empty() => Ok(None),
        Some(Value::String(t)) => py_int(t).map(Some).ok_or(()),
        Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(1)),
        Some(_) => Err(()),
    }
}

/// `str(body.get(k, default))` for text (or a missing key)
pub(super) fn json_text<'a>(b: &'a Map<String, Value>, k: &str, default: &'a str) -> Option<&'a str> {
    match b.get(k) {
        None => Some(default),
        Some(Value::String(t)) => Some(t),
        Some(_) => None, // str() of another value: a leaked borrowed default is impossible — callers use json_text_val
    }
}

/// `str(body.get(k, default))` owned: numbers their spelling, containers their repr, null "None"
pub(super) fn json_text_val(b: &Map<String, Value>, k: &str, default: &str) -> Option<String> {
    Some(match b.get(k) {
        None => default.to_string(),
        Some(v) => py_str_val(v)
            .or_else(|| match v {
                Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
                _ => None,
            })?,
    })
}

/// `_can_manage_calendar`: calendar edit rights, GM or assistant
pub(super) fn can_manage_calendar(c: &Ctx) -> Option<bool> {
    Some(c.can_edit_section("calendar")? && (c.p.is_gm || c.is_assistant()))
}

pub(super) fn calendar_event_add(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("calendar")? {
        return None;
    }
    let (_, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let day = crate::calendar::clamp_day(&days, safe_int_json(body.get("day"), 1)?);
    let title = strip(&json_text_val(&body, "title", "")?);
    let title = if title.is_empty() { "Event".to_string() } else { title };
    // int(body[k]) if body.get(k) else None: a bool is 1/0, int()-readable text parses, junk text is
    // an uncaught ValueError (a 500: Python's — decline)
    let id_of = |k: &str| -> Option<Sql> {
        match opt_int_json(body.get(k)) {
            Ok(v) => Some(v.map_or(Sql::Null, Sql::Integer)),
            Err(()) => None,
        }
    };
    let owner = if c.p.is_gm || c.is_assistant() { Sql::Null } else { Sql::Integer(c.p.user_id) };
    let id = orm::insert(
        &c.db,
        "calendar_events",
        &[
            ("world_id", Sql::Integer(wid)),
            ("day", Sql::Integer(day)),
            ("title", s(&title)),
            ("notes", s(&json_text_val(&body, "notes", "")?)),
            ("entity_id", id_of("entity_id")?),
            ("session_id", id_of("session_id")?),
            ("character_id", id_of("character_id")?),
            ("party_id", id_of("party_id")?),
            ("color", s(&json_text_val(&body, "color", "#4488ff")?)),
            ("created_by_user_id", owner),
        ],
    )?;
    json_response(&json!({"id": id, "day": day, "title": title}))
}

pub(super) fn calendar_event_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let ev = row(&c.db, "SELECT * FROM calendar_events WHERE id = ?1", ids[0])?;
    if ev.get("world_id")?.as_i64() != c.world_id() || !c.can_edit_row("calendar", ev.get("created_by_user_id").and_then(|v| v.as_i64()))? {
        return None;
    }
    c.db.execute("DELETE FROM main.calendar_events WHERE id = ?1", [ids[0]]).ok()?;
    json_response(&json!({"ok": true}))
}

/// Writes the calendar's config back as `json.dumps(config)` does
pub(super) fn save_calendar(db: &Connection, wid: i64, config: &Value) -> Option<()> {
    let id: i64 = db.query_row("SELECT id FROM world_calendars WHERE world_id = ?1 ORDER BY id LIMIT 1", [wid], |r| r.get(0)).ok()?;
    orm::update(db, "world_calendars", id, &[("config_json", s(&nd_render::py_dumps(config)))])?;
    Some(())
}

pub(super) fn calendar_advance(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let (mut config, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let delta = safe_int_json(body.get("days"), 1)?;
    let stored = safe_int_json(config.get("current_day"), 1)?;
    let day = crate::calendar::clamp_day(&days, stored.checked_add(delta)?);
    config.as_object_mut()?.insert("current_day".into(), json!(day));
    save_calendar(&c.db, wid, &config)?;
    let (y, m, d) = crate::calendar::resolve(&days, day);
    json_response(&json!({"current_day": day, "year": y, "month_idx": m, "dom": d}))
}

/// `POST /api/calendar/moon-colors`: `{moons: [{index, color?, dark_color?}]}` - the colour a moon is lit in and the colour of its dark side, from the calendar
/// itself. Colours are `#rgb` / `#rrggbb`; `dark_color: ""` goes back to the theme's. Whoever may manage the calendar.
pub(super) fn calendar_moon_colors(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let Some(Value::Array(changes)) = body.get("moons") else { return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "moons must be a list of {index, color, dark_color}")) };
    let (mut config, _, _) = crate::calendar::for_write(&c.db, wid)?;
    let moons = config.as_object_mut()?.get_mut("moons").and_then(|m| m.as_array_mut());
    let Some(moons) = moons else { return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "This calendar has no moons")) };
    for ch in changes {
        let Some(i) = ch.get("index").and_then(|v| v.as_i64()).filter(|i| *i >= 0 && (*i as usize) < moons.len()) else {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "No such moon"));
        };
        let moon = moons[i as usize].as_object_mut()?;
        for key in ["color", "dark_color"] {
            if let Some(v) = ch.get(key) {
                let raw = v.as_str().unwrap_or("");
                let ok = crate::calendar::clean_color(raw);
                if !ok.is_empty() {
                    moon.insert(key.into(), json!(ok));
                } else if key == "dark_color" && raw.trim().is_empty() {
                    moon.insert(key.into(), json!(""));
                } else {
                    return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "A colour is #rgb or #rrggbb"));
                }
            }
        }
    }
    save_calendar(&c.db, wid, &config)?;
    json_response(&json!({"ok": true, "moons": config["moons"]}))
}

pub(super) fn calendar_set_date(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let body = c.json()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let (mut config, days, _) = crate::calendar::for_write(&c.db, wid)?;
    let year = safe_int_json(body.get("year"), 1)?.clamp(1, crate::calendar::MAX_YEAR_PUB);
    let idx = safe_int_json(body.get("month_idx"), 0)?.clamp(0, days.len() as i64 - 1) as usize;
    let dom = safe_int_json(body.get("dom"), 1)?.min(days[idx]).max(1);
    let day = crate::calendar::start_of(&days, year, idx) + dom - 1;
    config.as_object_mut()?.insert("current_day".into(), json!(day));
    save_calendar(&c.db, wid, &config)?;
    json_response(&json!({"current_day": day, "year": year, "month_idx": idx, "dom": dom}))
}
