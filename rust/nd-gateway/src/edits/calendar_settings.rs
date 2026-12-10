//! calendar settings (app/routers/calendar.py calendar_config_save, app/calendar_config.py)
use super::*;

// ── calendar settings (app/routers/calendar.py calendar_config_save, app/calendar_config.py) ──

/// Why a Python cleaner would stop: ValueError, TypeError, or a value this port does not read the way Python would (that request is Python's)
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum PyErr {
    Value,
    Type,
    Unsure,
}

/// Python's `int(text)` for ASCII text (whitespace, a sign, digits with single underscores); Err(Value) for what int() refuses
pub(super) fn py_int_text(s: &str) -> Result<i64, PyErr> {
    if !s.is_ascii() {
        return Err(PyErr::Unsure);
    }
    let t = s.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\x0b' || ('\x1c'..='\x1f').contains(&c));
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let ok = !body.is_empty() && !body.starts_with('_') && !body.ends_with('_') && !body.contains("__") && body.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    if !ok {
        return Err(PyErr::Value);
    }
    let digits: String = body.chars().filter(|c| *c != '_').collect();
    if digits.len() > 17 {
        return Err(PyErr::Unsure);
    }
    let n: i64 = digits.parse().map_err(|_| PyErr::Unsure)?;
    Ok(if t.starts_with('-') { -n } else { n })
}

/// Python's `int(v)` for a JSON value
pub(super) fn py_int_value(v: &Value) -> Result<i64, PyErr> {
    match v {
        Value::Bool(b) => Ok(*b as i64),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i),
            None => {
                let f = n.as_f64().ok_or(PyErr::Unsure)?;
                if f.is_finite() && f.abs() < 1e17 { Ok(f.trunc() as i64) } else { Err(PyErr::Unsure) }
            }
        },
        Value::String(s) => py_int_text(s),
        _ => Err(PyErr::Type),
    }
}

/// `int(m.get(k) or default)`
pub(super) fn py_int_or(v: Option<&Value>, default: i64) -> Result<i64, PyErr> {
    match v {
        Some(x) if py_truthy(Some(x)) => py_int_value(x),
        _ => Ok(default),
    }
}

/// `str(m.get(k) or default)` for text (str() of other truthy values: Python's)
pub(super) fn py_str_or(v: Option<&Value>, default: &str) -> Result<String, PyErr> {
    match v {
        Some(Value::String(s)) if !s.is_empty() => Ok(s.clone()),
        Some(x) if py_truthy(Some(x)) => Err(PyErr::Unsure),
        _ => Ok(default.to_string()),
    }
}

/// `clean_color`
pub(super) fn clean_color(v: Option<&Value>) -> Result<String, PyErr> {
    let text = strip(&py_str_or(v, "")?);
    let b = text.as_bytes();
    let hex = (b.len() == 4 || b.len() == 7) && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit());
    Ok(if hex { text } else { String::new() })
}

pub(super) fn clean_months(raw: &Value) -> Result<Vec<Value>, PyErr> {
    let list = raw.as_array().ok_or(PyErr::Value)?;
    let mut out = vec![];
    for (i, m) in list.iter().take(60).enumerate() {
        let m = m.as_object().ok_or(PyErr::Value)?;
        let name = take_chars(&strip(&py_str_or(m.get("name"), "")?), 40);
        let mut e = Map::new();
        e.insert("name".into(), json!(if name.is_empty() { format!("Month {}", i + 1) } else { name }));
        e.insert("days".into(), json!(py_int_or(m.get("days"), 1)?.clamp(1, 1000)));
        let season = take_chars(&strip(&py_str_or(m.get("season"), "")?), 40);
        if !season.is_empty() {
            e.insert("season".into(), json!(season));
        }
        let color = clean_color(m.get("color"))?;
        if !color.is_empty() {
            e.insert("color".into(), json!(color));
        }
        out.push(Value::Object(e));
    }
    Ok(out)
}

pub(super) fn clean_moons(raw: &Value) -> Result<Vec<Value>, PyErr> {
    let list = raw.as_array().ok_or(PyErr::Value)?;
    let mut out = vec![];
    for m in list.iter().take(8) {
        let m = m.as_object().ok_or(PyErr::Type)?; // m.get on a non-dict: AttributeError (the form path skips the moons)
        let name = take_chars(&strip(&py_str_or(m.get("name"), "Moon")?), 64);
        out.push(json!({
            "name": if name.is_empty() { "Moon".to_string() } else { name },
            "cycle_days": py_int_or(m.get("cycle_days"), 29)?.max(1),
            "offset": py_int_or(m.get("offset"), 0)?,
            "color": take_chars(&py_str_or(m.get("color"), "#cccccc")?, 16),
            "dark_color": crate::calendar::clean_color(m.get("dark_color").and_then(|v| v.as_str()).unwrap_or("")),
        }));
    }
    Ok(out)
}

/// `month_index(value, months)` against the month names
pub(super) fn month_index(v: Option<&Value>, names: &[String]) -> Result<Option<usize>, PyErr> {
    let n = names.len() as i64;
    match v {
        Some(Value::Bool(_)) => Ok(None),
        Some(Value::Number(x)) if x.is_i64() => {
            let i = x.as_i64().unwrap_or(-1);
            Ok((0..n).contains(&i).then_some(i as usize))
        }
        Some(Value::Number(x)) if x.as_f64() == Some(0.0) => Ok(None),
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let text = strip(s);
            if text.is_empty() {
                return Ok(None);
            }
            if !text.is_ascii() {
                return Err(PyErr::Unsure);
            }
            if text.bytes().all(|b| b.is_ascii_digit()) {
                let i = py_int_text(&text)?;
                return Ok((0..n).contains(&i).then_some(i as usize));
            }
            for (i, name) in names.iter().enumerate() {
                if !name.is_ascii() {
                    return Err(PyErr::Unsure);
                }
                if strip(name).eq_ignore_ascii_case(&text) {
                    return Ok(Some(i));
                }
            }
            Ok(None)
        }
        _ => Err(PyErr::Unsure),
    }
}

pub(super) fn clean_holidays(raw: &Value, months: &[(String, i64)]) -> Result<Vec<Value>, PyErr> {
    let list = raw.as_array().ok_or(PyErr::Value)?;
    let names: Vec<String> = months.iter().map(|m| m.0.clone()).collect();
    let mut out: Vec<(usize, i64, Value)> = vec![];
    for h in list.iter().take(100) {
        let Some(h) = h.as_object() else { continue };
        let name = take_chars(&strip(&py_str_or(h.get("name"), "")?), 60);
        let idx = month_index(h.get("month"), &names)?;
        let (false, Some(idx)) = (name.is_empty(), idx) else { continue };
        let day = py_int_or(h.get("day"), 1)?.min(months[idx].1).max(1);
        let mut e = Map::new();
        e.insert("name".into(), json!(name));
        e.insert("month".into(), json!(idx));
        e.insert("day".into(), json!(day));
        let notes = take_chars(&strip(&py_str_or(h.get("notes"), "")?), 200);
        if !notes.is_empty() {
            e.insert("notes".into(), json!(notes));
        }
        let color = clean_color(h.get("color"))?;
        if !color.is_empty() {
            e.insert("color".into(), json!(color));
        }
        out.push((idx, day, Value::Object(e)));
    }
    out.sort_by_key(|(m, d, _)| (*m, *d));
    Ok(out.into_iter().map(|(_, _, v)| v).collect())
}

/// `clean_weekday_names(raw, days_per_week)`
pub(super) fn clean_weekday_names(raw: &Value, dpw: i64) -> Result<Vec<String>, PyErr> {
    let parts: Vec<String> = match raw {
        Value::String(s) => s.split([',', ';', '\n']).map(str::to_string).collect(),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or(PyErr::Unsure)).collect::<Result<_, _>>()?,
        _ => return Err(PyErr::Value),
    };
    let mut names: Vec<String> = parts.iter().map(|p| take_chars(&strip(p), 24)).collect();
    if names.iter().all(|n| n.is_empty()) {
        return Ok(vec![]);
    }
    names.truncate(dpw as usize);
    while (names.len() as i64) < dpw {
        names.push(String::new());
    }
    Ok(names.into_iter().enumerate().map(|(i, n)| if n.is_empty() { format!("Day {}", i + 1) } else { n }).collect())
}

/// `clean_calendar_config(raw)` for a model's draft: every part cleaned, an unusable part dropped (None: Python's AttributeError, a 500 -
/// a moon that is not an object). Values the cleaners read with str() are turned into Python's str() of them first.
pub(crate) fn clean_calendar_config(raw: &Map<String, Value>) -> Option<Value> {
    let py_s = |v: &Value| -> Value {
        match v {
            Value::String(_) => v.clone(),
            other if !py_truthy(Some(other)) => other.clone(),
            other => json!(crate::ai::py_repr(other)),
        }
    };
    let text_keys = |list: Option<&Value>, keys: &[&str]| -> Option<Value> {
        let Some(Value::Array(a)) = list else { return list.cloned() };
        Some(Value::Array(a.iter().map(|m| match m {
            Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), if keys.contains(&k.as_str()) { py_s(v) } else { v.clone() })).collect()),
            other => other.clone(),
        }).collect()))
    };
    if let Some(Value::Array(moons)) = raw.get("moons") {
        if moons.iter().take(8).any(|m| !m.is_object()) {
            return None;
        }
    }
    let dpw = clean_days_per_week(raw.get("days_per_week")).unwrap_or(7);
    let months_raw = text_keys(raw.get("months"), &["name", "season", "color"]).unwrap_or(Value::Null);
    let months = match clean_months(&months_raw) { Ok(m) if !m.is_empty() => m, _ => DEFAULT_MONTH_NAMES_AI.iter().map(|n| json!({"name": n, "days": 30})).collect() };
    let or_list = |v: Option<&Value>| match v { Some(x) if py_truthy(Some(x)) => x.clone(), _ => json!([]) };
    let weekdays = match or_list(raw.get("weekday_names")) {
        Value::Array(a) => Value::Array(a.iter().map(|x| match x { Value::String(_) => x.clone(), other => json!(crate::ai::py_repr(other)) }).collect()),
        other => other,
    };
    let weekday_names = clean_weekday_names(&weekdays, dpw).unwrap_or_default();
    let moons = clean_moons(&text_keys(Some(&or_list(raw.get("moons"))), &["name", "color"]).unwrap_or(json!([]))).unwrap_or_default();
    let month_pairs: Vec<(String, i64)> = months.iter().map(|m| (m["name"].as_str().unwrap_or("").to_string(), m["days"].as_i64().unwrap_or(1))).collect();
    let holidays_raw = text_keys(Some(&or_list(raw.get("holidays"))), &["name", "notes", "color"]).unwrap_or(json!([]));
    let holidays_raw = match holidays_raw {
        Value::Array(a) => Value::Array(a.into_iter().map(|h| match h {
            Value::Object(mut o) => {
                if let Some(m) = o.get("month").cloned() {
                    if !matches!(m, Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null) {
                        o.insert("month".into(), py_s(&m));
                    }
                }
                Value::Object(o)
            }
            other => other,
        }).collect()),
        other => other,
    };
    let holidays = clean_holidays(&holidays_raw, &month_pairs).unwrap_or_default();
    let text = |k: &str| match raw.get(k) { Some(v) if py_truthy(Some(v)) => match v { Value::String(s) => s.clone(), other => crate::ai::py_repr(other) }, _ => String::new() };
    let era = take_chars(&strip(&text("era_name")), 64);
    let year_format = take_chars(&strip(&text("year_format")), 40);
    Some(json!({
        "era_name": if era.is_empty() { "Year".to_string() } else { era },
        "year_format": if year_format.contains("{year}") { year_format } else { "Year {year}".to_string() },
        "days_per_week": dpw,
        "weekday_names": weekday_names,
        "months": months,
        "moons": moons,
        "holidays": holidays,
    }))
}

pub(super) const DEFAULT_MONTH_NAMES_AI: [&str; 12] =
    ["Frostwake", "Thawmoon", "Greentide", "Sunhigh", "Longlight", "Harvestfall", "Amberfall", "Duskmere", "Stormtide", "Coldreach", "Deepwinter", "Yearsend"];

/// `clean_days_per_week(value)`
pub(super) fn clean_days_per_week(v: Option<&Value>) -> Result<i64, PyErr> {
    match v.map(py_int_value) {
        None | Some(Err(PyErr::Value)) | Some(Err(PyErr::Type)) => Ok(7),
        Some(Err(e)) => Err(e),
        Some(Ok(n)) => Ok(n.clamp(1, 60)),
    }
}

/// The months of a config as `_months_of` gives them: (name, days); None for months this port cannot read
pub(super) fn config_months(config: &Map<String, Value>) -> Option<Vec<(String, i64)>> {
    match config.get("months") {
        Some(Value::Array(a)) if !a.is_empty() => a
            .iter()
            .map(|m| Some((m.get("name")?.as_str()?.to_string(), m.get("days")?.as_i64()?)))
            .collect(),
        Some(v) if py_truthy(Some(v)) => None,
        _ => Some(
            ["Frostwake", "Thawmoon", "Greentide", "Sunhigh", "Longlight", "Harvestfall", "Amberfall", "Duskmere", "Stormtide", "Coldreach", "Deepwinter",
             "Yearsend"]
                .iter()
                .map(|n| (n.to_string(), 30))
                .collect(),
        ),
    }
}

/// `json.loads(str(form.get(k, "[]") or "[]"))` - None when serde refuses text json.loads might take (Python's)
pub(super) fn form_json(f: &Form, k: &str) -> Option<Value> {
    let raw = f.get(k).filter(|v| !v.is_empty()).unwrap_or("[]");
    serde_json::from_str(raw).ok()
}

pub(super) fn calendar_config_save(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let (config, _, _) = crate::calendar::for_write(&c.db, wid)?;
    let mut config = config.as_object()?.clone();
    let era = take_chars(&strip(f.get("era_name").unwrap_or("")), 64);
    config.insert("era_name".into(), json!(if era.is_empty() { "Year".to_string() } else { era }));
    let cur = match f.get("current_day") {
        None => 1,
        Some(v) => match py_int_text(v) {
            Ok(n) => n,
            Err(PyErr::Value) => 1,
            Err(_) => return None,
        },
    };
    config.insert("current_day".into(), json!(cur.max(1)));
    let dpw = clean_days_per_week(f.get("days_per_week").map(|v| json!(v)).as_ref()).ok()?;
    config.insert("days_per_week".into(), json!(dpw));
    // each part on its own: one that fails is skipped (`except Exception: pass`), the stored part kept
    match clean_months(&form_json(&f, "months_json")?) {
        Ok(m) if !m.is_empty() => {
            config.insert("months".into(), Value::Array(m));
        }
        Ok(_) | Err(PyErr::Value) | Err(PyErr::Type) => {}
        Err(PyErr::Unsure) => return None,
    }
    match clean_moons(&form_json(&f, "moons_json")?) {
        Ok(m) => {
            config.insert("moons".into(), Value::Array(m));
        }
        Err(PyErr::Unsure) => return None,
        Err(_) => {}
    }
    let months = config_months(&config)?;
    if f.has("holidays_json") {
        match clean_holidays(&form_json(&f, "holidays_json")?, &months) {
            Ok(h) => {
                config.insert("holidays".into(), Value::Array(h));
            }
            Err(PyErr::Unsure) => return None,
            Err(_) => {}
        }
    }
    if f.has("year_format") {
        let yf = take_chars(&strip(f.get("year_format").unwrap_or("")), 40);
        config.insert("year_format".into(), json!(if yf.contains("{year}") { yf } else { "Year {year}".to_string() }));
    }
    let names = if f.has("weekday_names") {
        json!(f.get("weekday_names").unwrap_or(""))
    } else {
        config.get("weekday_names").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!([]))
    };
    let wn = match clean_weekday_names(&names, dpw) {
        Ok(n) => n,
        Err(PyErr::Value) => {
            // weekday_names_of(config): the stored names fitted to the stored days_per_week, [] when they do not clean
            let stored = config.get("weekday_names").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!([]));
            match clean_weekday_names(&stored, clean_days_per_week(config.get("days_per_week")).ok()?) {
                Ok(n) => n,
                Err(PyErr::Value) => vec![],
                Err(_) => return None,
            }
        }
        Err(_) => return None,
    };
    config.insert("weekday_names".into(), json!(wn));
    let stored_h = config.get("holidays").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!([]));
    let h = match clean_holidays(&stored_h, &months) {
        Ok(h) => h,
        Err(PyErr::Value) => vec![],
        Err(_) => return None, // a TypeError here is Python's 500
    };
    config.insert("holidays".into(), Value::Array(h));
    let days: Vec<i64> = config_months(&config)?.iter().map(|m| m.1).collect();
    let cur = config.get("current_day")?.as_i64()?;
    config.insert("current_day".into(), json!(crate::calendar::clamp_day(&days, cur)));
    save_calendar(&c.db, wid, &Value::Object(config))?;
    redirect("/calendar?saved=1")
}

/// `<DB_PATH dir>/uploads`, where every stored upload lives (Python's UPLOADS_DIR)
pub(super) fn uploads_root(c: &Ctx) -> Option<std::path::PathBuf> {
    Some(std::path::Path::new(&c.cfg.db_path).parent()?.join("uploads"))
}

/// Delete (after the commit) the file behind an `/uploads/...` url when it resolves inside the uploads folder and is a file
/// (`_delete_icon_file` & co.)
pub(super) fn remove_upload(c: &mut Ctx, url: &str) {
    let (Some(rel), Some(root)) = (url.strip_prefix("/uploads/"), uploads_root(c).and_then(|r| r.canonicalize().ok())) else { return };
    if let Ok(path) = root.join(rel).canonicalize() {
        if path.starts_with(&root) && path.is_file() {
            c.removals.push(path);
        }
    }
}

pub(super) fn calendar_icon_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = c.world_id()?;
    if !can_manage_calendar(c)? {
        return None;
    }
    let icon = row(&c.db, "SELECT * FROM calendar_day_icons WHERE id = ?1", ids[0])?;
    if icon.get("world_id")?.as_i64() != Some(wid) {
        return None;
    }
    c.db.execute("DELETE FROM calendar_day_icons WHERE id = ?1", [ids[0]]).ok()?;
    if let Some(url) = icon.get("image_url").and_then(|v| v.as_str()) {
        remove_upload(c, url);
    }
    json_response(&json!({"ok": true}))
}

/// `_ai._normalized_fact_key`: the fact's text lower-cased (any script), whitespace folded, trailing . ! ? dropped
pub(super) fn fact_key(content: &str) -> Option<String> {
    let low = strip(content).to_lowercase();
    let collapsed: String = {
        let mut out = String::new();
        let mut ws = false;
        for ch in low.chars() {
            if ch.is_ascii_whitespace() || ch == '\x0b' || ('\x1c'..='\x1f').contains(&ch) {
                if !ws {
                    out.push(' ');
                }
                ws = true;
            } else {
                out.push(ch);
                ws = false;
            }
        }
        out
    };
    Some(collapsed.trim_end_matches(['.', '!', '?']).to_string())
}

/// `_normalize_tags_field` for a JSON value
pub(super) fn json_tags(v: Option<&Value>) -> Option<Sql> {
    Some(match v {
        Some(Value::Array(a)) => {
            let parts: Vec<String> = a.iter().map(|x| x.as_str().map(strip)).collect::<Option<Vec<_>>>()?.into_iter().filter(|x| !x.is_empty()).collect();
            if parts.is_empty() { Sql::Null } else { s(&parts.join(", ")) }
        }
        Some(Value::String(x)) => {
            let x = strip(x);
            if x.is_empty() { Sql::Null } else { s(&x) }
        }
        _ => Sql::Null,
    })
}

/// `_create_facts_from_items`: the drafted facts written (a repeat of an existing fact is skipped); (created, skipped duplicates)
pub(super) fn create_facts_from_items(c: &Ctx, wid: i64, session: &Sql, items: &[Value]) -> Option<(i64, i64)> {
    let mut seen: Vec<String> = vec![];
    let mut stmt = c.db.prepare_cached("SELECT content FROM facts WHERE world_id = ?1").ok()?;
    let existing: Vec<Option<String>> = stmt.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    drop(stmt);
    for e in existing {
        seen.push(fact_key(&e?)?);
    }
    let (mut created, mut skipped) = (0, 0);
    for it in items {
        let Some(m) = it.as_object() else { continue };
        let content = match m.get("content") {
            None => String::new(),
            Some(Value::String(x)) => strip(x),
            _ => return None, // str() of other values: Python's
        };
        if content.is_empty() {
            continue;
        }
        let key = fact_key(&content)?;
        if seen.contains(&key) {
            skipped += 1;
            continue;
        }
        seen.push(key);
        let visible = m.get("visible_to_players").map_or(true, |v| py_truthy(Some(v)));
        orm::insert(
            &c.db,
            "facts",
            &[
                ("world_id", Sql::Integer(wid)),
                ("game_session_id", session.clone()),
                ("content", s(&content)),
                ("visible_to_players", Sql::Integer(visible as i64)),
                ("tags", json_tags(m.get("tags"))?),
                ("author_id", Sql::Integer(c.p.user_id)),
                ("updated_at", s(&orm::now_stamp())),
            ],
        )?;
        created += 1;
    }
    Some((created, skipped))
}

/// `POST /api/facts/from-job/<id>` (app/routers/facts.py): confirm (or dismiss) the facts a recording job drafted; the job's pending draft is cleared either way
pub(super) fn facts_from_job(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let job = row(&c.db, "SELECT * FROM audio_jobs WHERE id = ?1", ids[0]);
    let Some(job) = job else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found")) };
    let wid = c.world_id()?;
    if job.get("world_id")?.as_i64() != Some(wid) {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Not Found"));
    }
    if !c.can_edit_section("facts")? {
        return None;
    }
    let b = c.json()?;
    let Some(Value::Array(items)) = b.get("facts") else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "\"facts\" must be a list (possibly empty, to dismiss)"));
    };
    let session = match job.get("game_session_id").and_then(|v| v.as_i64()) { Some(g) => Sql::Integer(g), None => Sql::Null };
    let (created, skipped) = create_facts_from_items(c, wid, &session, items)?;
    orm::update(&c.db, "audio_jobs", ids[0], &[("pending_facts_json", s("[]"))])?;
    json_response(&json!({"created": created, "skipped_duplicates": skipped}))
}

pub(super) fn facts_bulk(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("facts")? {
        return None;
    }
    let items = b.get("facts")?.as_array().filter(|a| !a.is_empty())?.clone();
    let session = match b.get("game_session_id") {
        Some(v) if py_truthy(Some(v)) => Sql::Integer(py_int_value(v).ok()?),
        _ => Sql::Null,
    };
    let (created, skipped) = create_facts_from_items(c, wid, &session, &items)?;
    // job_id: `str(job_id).isdigit()` - an int or digit text
    let job = match b.get("job_id") {
        Some(v) if py_truthy(Some(v)) => match v {
            Value::Number(n) => n.as_i64().filter(|i| *i >= 0),
            Value::String(x) if !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) && x.len() < 16 => x.parse().ok(),
            Value::String(x) if !x.is_ascii() => return None,
            Value::Bool(_) | Value::String(_) => None,
            _ => return None,
        },
        _ => None,
    };
    if let Some(jid) = job {
        if let Some(j) = row(&c.db, "SELECT * FROM audio_jobs WHERE id = ?1", jid) {
            if j.get("purpose").and_then(|v| v.as_str()) == Some("facts_parse") && j.get("world_id").and_then(|v| v.as_i64()) == Some(wid) {
                orm::update(&c.db, "audio_jobs", jid, &[("draft_consumed", Sql::Integer(1))])?;
            }
        }
    }
    json_response(&json!({"created": created, "skipped_duplicates": skipped}))
}

pub(super) fn tables_import(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if content_type(c.headers) != "multipart/form-data" {
        return None;
    }
    let (f, files) = parse_multipart(c.headers, c.body)?;
    let wid = c.world_id()?;
    if !c.can_edit_section("tables")? || f.has("file") {
        return None;
    }
    // form.get("file"): the last part named "file"
    let file = files.iter().rev().find(|p| p.name == "file")?;
    let text = std::str::from_utf8(&file.data).ok().filter(|t| !t.starts_with('\u{feff}'))?; // json.loads(bytes) also reads UTF-16/32 and BOMs: Python's
    let Value::Array(items) = serde_json::from_str::<Value>(text).ok()? else { return None };
    let owner = if content_editor(c) { Sql::Null } else { Sql::Integer(c.p.user_id) };
    // every slug from the tables stored before the import (Python adds them all, then commits): two alike in one file are Python's
    let mut rows = vec![];
    let mut slugs: Vec<String> = vec![];
    for it in &items {
        let m = it.as_object()?;
        let name = match m.get("name") {
            None => String::new(),
            Some(Value::String(x)) => strip(x),
            _ => return None,
        };
        let name = if name.is_empty() { "Imported Table".to_string() } else { name };
        let text_or = |k: &str, d: &str| -> Option<String> {
            match m.get(k) {
                None => Some(d.to_string()),
                Some(Value::String(x)) => Some(x.clone()),
                _ => None,
            }
        };
        let slug = table_slug(&c.db, &name)?;
        if slugs.contains(&slug) {
            return None;
        }
        slugs.push(slug.clone());
        let entries = nd_render::py_dumps(m.get("entries").unwrap_or(&json!([])));
        rows.push((name, slug, text_or("category", "general")?, text_or("description", "")?, entries));
    }
    for (name, slug, cat, desc, entries) in rows {
        orm::insert(
            &c.db,
            "random_tables",
            &[("world_id", Sql::Integer(wid)), ("name", s(&name)), ("slug", s(&slug)), ("category", s(&cat)), ("description", s(&desc)),
              ("is_builtin", Sql::Integer(0)), ("entries_json", s(&entries)), ("created_by_user_id", owner.clone())],
        )?;
    }
    redirect("/tables")
}

pub(super) fn quests_apply(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let wid = c.world_id()?;
    if !c.p.is_gm {
        return None;
    }
    const STATUSES: [&str; 4] = ["active", "complete", "failed", "secret"];
    const CATEGORIES: [&str; 3] = ["main", "side", "personal"];
    // `(body.get(k) or [])[:12]`: falsy or missing is empty; a string iterates its CHARACTERS (all
    // skipped — nothing is a dict), a dict its keys (likewise); a number / bool is a TypeError (a
    // 500: Python's — decline)
    let list = |k: &str| -> Option<Vec<Value>> {
        match b.get(k) {
            Some(Value::Array(a)) => Some(a.clone()),
            Some(Value::String(_)) | Some(Value::Object(_)) => Some(vec![]),
            Some(Value::Number(_)) | Some(Value::Bool(_)) => None,
            _ => Some(vec![]),
        }
    };
    // str(v or ""): a falsy value is "", a truthy one str()'d (numbers their spelling, containers
    // their repr, True "True")
    let text = |m: &Map<String, Value>, k: &str| -> Option<String> {
        let v = match m.get(k) {
            Some(v) if py_truthy(Some(v)) => v.clone(),
            _ => return Some(String::new()),
        };
        match py_str_val(&v) {
            Some(t) => Some(t),
            None => match v {
                Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(&v)),
                _ => None,
            },
        }
    };
    let pick = |v: Option<&Value>, from: &[&str], d: &str| -> String {
        v.and_then(|x| x.as_str()).filter(|x| from.contains(x)).unwrap_or(d).to_string()
    };
    // updates first (the unit of work flushes UPDATEs before INSERTs), then the new quests
    let mut updated = 0;
    for u in list("quest_updates")?.iter().take(24) {
        let Some(u) = u.as_object() else { continue };
        // isinstance(quest_id, int): a bool is 1/0 (True == 1 in the dict lookup); anything else skipped
        let qid = match u.get("quest_id") {
            Some(Value::Bool(x)) => *x as i64,
            Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
            _ => continue,
        };
        let Some(q) = row(&c.db, "SELECT * FROM quests WHERE id = ?1", qid) else { continue };
        if q.get("world_id")?.as_i64() != Some(wid) {
            continue;
        }
        let mut set: Vec<(&str, Sql)> = vec![];
        if let Some(st) = u.get("status").and_then(|v| v.as_str()).filter(|x| STATUSES.contains(x)) {
            set.push(("status", s(st)));
        }
        let note = strip(&text(u, "note")?);
        if !note.is_empty() {
            set.push(("summary", s(&take_chars(&note, 512))));
        }
        orm::update(&c.db, "quests", qid, &set)?;
        updated += 1;
    }
    let mut parties: Vec<i64> = vec![];
    let mut stmt = c.db.prepare_cached("SELECT id FROM parties WHERE world_id = ?1").ok()?;
    for r in stmt.query_map([wid], |r| r.get(0)).ok()? {
        parties.push(r.ok()?);
    }
    drop(stmt);
    let mut created = 0;
    for n in list("new_quests")?.iter().take(12) {
        let Some(n) = n.as_object() else { continue };
        let title = strip(&text(n, "title")?);
        if title.is_empty() {
            continue;
        }
        // isinstance(party_id, bool) is excluded FIRST, then isinstance(int), then it must be a
        // party of this world — a bool lands on None either way
        let party = match n.get("assigned_party_id") {
            Some(Value::Number(n)) => n.as_i64().filter(|p| parties.contains(p)),
            _ => None,
        };
        orm::insert(
            &c.db,
            "quests",
            &[
                ("world_id", Sql::Integer(wid)),
                ("title", s(&take_chars(&title, 256))),
                ("assigned_party_id", party.map_or(Sql::Null, Sql::Integer)),
                ("status", s(&pick(n.get("status"), &STATUSES, "active"))),
                ("category", s(&pick(n.get("category"), &CATEGORIES, "side"))),
                ("summary", s(&take_chars(&strip(&text(n, "summary")?), 512))),
                ("body", s(&text(n, "body")?)),
                ("visible_to_players", Sql::Integer(n.get("visible_to_players").map_or(true, |v| py_truthy(Some(v))) as i64)),
                ("created_by_user_id", Sql::Integer(c.p.user_id)),
            ],
        )?;
        created += 1;
    }
    orm::touch(&c.db, wid)?;
    json_response(&json!({"created": created, "updated": updated}))
}
