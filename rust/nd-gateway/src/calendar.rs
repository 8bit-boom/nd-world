//! `GET /calendar` - the month view (app/routers/calendar.py `calendar_view`), with the calendar arithmetic of that router and of
//! app/calendar_config.py ported. The gateway answers only for a calendar whose stored JSON has the shape the settings form,
//! the presets and world creation write (app/calendar_config.py `clean_calendar_config`); anything else - a world with no
//! calendar row yet (Python creates it), hand-edited JSON with odd types, a query parameter Python's int() would read
//! differently, a confirmed session plan to show at the top - goes to Python unchanged.

use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    body::Body,
    http::{HeaderMap, Response, Uri},
};
use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::pages::{edit_level, query_param, render_with, section_ok, Pages};

const MAX_YEAR: i64 = 99_999;
const PICKER_ROWS: i64 = 500;
const DEFAULT_MOON_COLOR: &str = "#cccccc";
const DEFAULT_MOON_CYCLE_DAYS: i64 = 29;
const PHASES: [&str; 8] =
    ["New Moon", "Waxing Crescent", "First Quarter", "Waxing Gibbous", "Full Moon", "Waning Gibbous", "Last Quarter", "Waning Crescent"];
const DEFAULT_MONTH_NAMES: [&str; 12] =
    ["Frostwake", "Thawmoon", "Greentide", "Sunhigh", "Longlight", "Harvestfall", "Amberfall", "Duskmere", "Stormtide", "Coldreach", "Deepwinter", "Yearsend"];

/// `_default_config()` (app/routers/calendar.py): the stored shape a first visit creates
fn default_config() -> Value {
    json!({"era_name": "Year 1", "current_day": 1, "months": default_months(), "days_per_week": 7, "moons": []})
}

fn default_months() -> Vec<Value> {
    DEFAULT_MONTH_NAMES.iter().map(|n| json!({"name": n, "days": 30})).collect()
}

/// Python's falsiness for a JSON value
fn falsy(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    }
}

/// A key that is missing, null or a string: its text ("" for missing/null), or None for any other type
fn opt_str<'a>(o: &'a Map<String, Value>, k: &str) -> Option<&'a str> {
    match o.get(k) {
        None | Some(Value::Null) => Some(""),
        Some(Value::String(s)) => Some(s),
        _ => None,
    }
}

/// A key that is missing, null or an integer (not a bool): the integer or `default`, None for any other type
fn opt_int(o: &Map<String, Value>, k: &str, default: i64) -> Option<i64> {
    match o.get(k) {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    }
}

fn chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub(crate) fn clean_color(s: &str) -> String {
    let t = nd_render::text::py_strip(s);
    let hex = t.len() > 1 && t.starts_with('#') && t[1..].chars().all(|c| c.is_ascii_hexdigit());
    if hex && (t.len() == 4 || t.len() == 7) { t.to_string() } else { String::new() }
}

/// `_safe_int` over a query parameter: None = hand the request to Python (a value its int() might read some other way)
fn safe_int_param(v: Option<String>, default: i64) -> Option<i64> {
    let Some(s) = v else { return Some(default) };
    let body = s.strip_prefix('-').unwrap_or(&s);
    if !body.is_empty() && body.chars().all(|c| c.is_ascii_digit()) {
        return s.parse::<i64>().ok().filter(|n| n.abs() < 1_000_000_000_000);
    }
    if s.chars().any(|c| c.is_numeric() || c.is_whitespace() || c == '+' || c == '_') { None } else { Some(default) }
}

struct Month {
    name: String,
    days: i64,
}

fn year_len(months: &[Month]) -> i64 {
    months.iter().map(|m| m.days).sum::<i64>().max(1)
}

fn resolve_date(months: &[Month], day: i64) -> (i64, usize, i64) {
    let total = year_len(months);
    let mut remaining = (day - 1).rem_euclid(total);
    let year = (day - 1).div_euclid(total) + 1;
    let mut idx = months.len() - 1;
    for (i, m) in months.iter().enumerate() {
        if remaining < m.days {
            idx = i;
            break;
        }
        remaining -= m.days;
    }
    (year, idx, remaining + 1)
}

fn month_start(months: &[Month], year: i64, idx: usize) -> i64 {
    (year - 1) * year_len(months) + months[..idx].iter().map(|m| m.days).sum::<i64>() + 1
}

fn normalise_month(n_months: usize, year: i64, idx: i64) -> (i64, usize) {
    let n = n_months.max(1) as i64;
    let year = year.clamp(1, MAX_YEAR);
    let absolute = ((year - 1) * n + idx).clamp(0, MAX_YEAR * n - 1);
    (absolute / n + 1, (absolute % n) as usize)
}

fn plural(n: i64, unit: &str) -> String {
    if n == 1 { format!("{n} {unit}") } else { format!("{n} {unit}s") }
}

/// `_span_label`: "2 years, 3 months" ("" for none)
fn span_label(total_months: i64, per_year: i64) -> String {
    let (years, months) = (total_months.div_euclid(per_year.max(1)), total_months.rem_euclid(per_year.max(1)));
    let mut parts = vec![];
    if years != 0 {
        parts.push(plural(years, "year"));
    }
    if months != 0 {
        parts.push(plural(months, "month"));
    }
    parts.join(", ")
}

fn relative_months_label(delta: i64, per_year: i64) -> String {
    if delta == 0 {
        return "this month".into();
    }
    if delta.abs() == 1 && per_year > 1 {
        return if delta > 0 { "next month" } else { "last month" }.into();
    }
    let span = span_label(delta.abs(), per_year);
    if delta > 0 { format!("in {span}") } else { format!("{span} ago") }
}

fn month_href(year: i64, idx: usize) -> String {
    format!("/calendar?year={year}&month={idx}")
}

/// `format_year`: the year as the world writes it ("Year 427", "427 Y.S.F.")
fn format_year(cfg: &Map<String, Value>, year: i64) -> Option<String> {
    let fmt = chars(nd_render::text::py_strip(opt_str(cfg, "year_format")?), 40);
    let fmt = if fmt.contains("{year}") { fmt } else { "Year {year}".to_string() };
    let era = nd_render::text::py_strip(opt_str(cfg, "era_name")?);
    let text = fmt.replace("{year}", &year.to_string()).replace("{era}", era);
    Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// `moon_phase_for_day`
fn moon_phase(m: &Map<String, Value>, day: i64) -> Option<Value> {
    let cycle = match opt_int(m, "cycle_days", 0)? {
        0 => DEFAULT_MOON_CYCLE_DAYS,
        c => c,
    }
    .max(1);
    let offset = opt_int(m, "offset", 0)?;
    let t = (day - 1 - offset).rem_euclid(cycle) as f64 / cycle as f64;
    let illum = (1.0 - (2.0 * std::f64::consts::PI * t).cos()) / 2.0;
    let phase = ((t * 8.0).round_ties_even() as i64).rem_euclid(8) as usize;
    let waxing = t < 0.5;
    let dark = ((1.0 - illum) * 100.0).round_ties_even() as i64;
    let name = opt_str(m, "name")?;
    // colours are written into a style attribute: only #rgb / #rrggbb get through
    let color = clean_color(opt_str(m, "color")?);
    let dark_hex = clean_color(opt_str(m, "dark_color")?);
    Some(json!({
        "name": if name.is_empty() { "Moon" } else { name },
        "color": if color.is_empty() { DEFAULT_MOON_COLOR.to_string() } else { color },
        "dark_color": dark_hex,
        "phase_name": PHASES[phase],
        "illum_pct": (illum * 100.0).round_ties_even() as i64,
        "dark_pct": dark,
        "waxing": waxing,
        "lit_offset_pct": if waxing { dark } else { -dark },
    }))
}

/// `weekday_names_of` for a stored list of names (anything else: None, Python's turn)
fn weekday_names(cfg: &Map<String, Value>, dpw: usize) -> Option<Vec<String>> {
    let raw = cfg.get("weekday_names").filter(|v| !falsy(v));
    let Some(raw) = raw else { return Some(vec![]) };
    let mut names = vec![];
    for x in raw.as_array()? {
        names.push(chars(nd_render::text::py_strip(x.as_str()?), 24));
    }
    if names.iter().all(|n| n.is_empty()) {
        return Some(vec![]);
    }
    names.truncate(dpw);
    names.resize(dpw, String::new());
    Some(names.into_iter().enumerate().map(|(i, n)| if n.is_empty() { format!("Day {}", i + 1) } else { n }).collect())
}

/// `holiday_index`: {(month_idx, day): [holiday, ...]}
fn holidays(cfg: &Map<String, Value>, months: &[Month]) -> Option<Vec<(usize, i64, Value)>> {
    let raw = cfg.get("holidays").filter(|v| !falsy(v));
    let Some(raw) = raw else { return Some(vec![]) };
    let mut out = vec![];
    for h in raw.as_array()?.iter().take(100) {
        let Some(h) = h.as_object() else { continue };
        let name = chars(nd_render::text::py_strip(opt_str(h, "name")?), 60);
        let idx = match h.get("month") {
            None | Some(Value::Null) | Some(Value::Bool(_)) => None,
            Some(Value::Number(n)) => Some(n.as_i64()?).filter(|i| (0..months.len() as i64).contains(i)).map(|i| i as usize),
            Some(Value::String(s)) => {
                if !s.is_ascii() {
                    return None;
                }
                let t = s.trim();
                if t.is_empty() {
                    None
                } else if t.chars().all(|c| c.is_ascii_digit()) {
                    t.parse::<usize>().ok().filter(|i| *i < months.len())
                } else {
                    months.iter().position(|m| nd_render::text::py_strip(&m.name).to_lowercase() == t.to_lowercase())
                }
            }
            _ => return None,
        };
        let (true, Some(idx)) = (!name.is_empty(), idx) else { continue };
        let day = match opt_int(h, "day", 0)? {
            0 => 1,
            d => d,
        }
        .clamp(1, months[idx].days);
        let mut e = Map::new();
        e.insert("name".into(), json!(name));
        e.insert("month".into(), json!(idx));
        e.insert("day".into(), json!(day));
        let notes = chars(nd_render::text::py_strip(opt_str(h, "notes")?), 200);
        if !notes.is_empty() {
            e.insert("notes".into(), json!(notes));
        }
        let color = clean_color(opt_str(h, "color")?);
        if !color.is_empty() {
            e.insert("color".into(), json!(color));
        }
        out.push((idx, day, Value::Object(e)));
    }
    out.sort_by_key(|(m, d, _)| (*m, *d));
    Some(out)
}

/// A world's calendar as the month / year / agenda pages read it - only in the stored shape the app writes (None: Python's)
struct Cal {
    config: Value,
    months_v: Vec<Value>,
    months: Vec<Month>,
    current_day: i64,
}

/// `_get_or_create_calendar`: the row is created on first use (Python commits it at once; this
/// INSERT joins the caller's transaction — the write routes run in one, and the page handlers open
/// a write connection)
pub fn get_or_create(db: &rusqlite::Connection, wid: i64) -> Option<()> {
    let exists: Option<i64> = db.query_row("SELECT id FROM world_calendars WHERE world_id = ?1 ORDER BY id LIMIT 1", [wid], |r| r.get(0)).ok();
    if exists.is_none() {
        let inserted = crate::orm::insert(db, "world_calendars", &[
            ("world_id", rusqlite::types::Value::Integer(wid)),
            ("config_json", rusqlite::types::Value::Text(nd_render::py_dumps(&default_config()))),
        ]);
        // two first requests at once: the other one created the row (Python's page 500s there); the row is all this needs
        if inserted.is_none() {
            db.query_row("SELECT id FROM world_calendars WHERE world_id = ?1 ORDER BY id LIMIT 1", [wid], |r| r.get::<_, i64>(0)).ok()?;
        }
    }
    Some(())
}

fn load(db: &rusqlite::Connection, wid: i64) -> Option<Cal> {
    let raw: Option<String> = db.query_row("SELECT config_json FROM world_calendars WHERE world_id = ?1 ORDER BY id LIMIT 1", [wid], |r| r.get(0)).ok()?;
    let raw = raw.filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into());
    let parsed: Value = serde_json::from_str(&raw).ok()?;
    load_parsed(parsed)
}

/// The calendar's config as a reader that does not create the row sees it (the hub's Schedule tab): no row or unreadable JSON is {},
/// and {} is the default calendar. Some((config, labeller)) where the labeller is `date_label(config, day)`.
pub fn read_only(db: &rusqlite::Connection, wid: i64) -> Option<(Value, impl Fn(i64) -> Option<String>)> {
    let raw: Option<Option<String>> = match db.query_row("SELECT config_json FROM world_calendars WHERE world_id = ?1 ORDER BY id LIMIT 1", [wid], |r| r.get(0)) {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(_) => return None,
    };
    let text = raw.flatten().filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into());
    let parsed = match serde_json::from_str::<Value>(&text) {
        Ok(v) => v,
        Err(_) if text.contains("NaN") || text.contains("Infinity") => return None,
        Err(_) => json!({}),
    };
    let cal = load_parsed(parsed)?;
    let config = cal.config.clone();
    let label = move |day: i64| -> Option<String> {
        let (y, i, d) = resolve_date(&cal.months, day.max(1));
        Some(format!("{} {}, {}", cal.months[i].name, d, format_year(cal.config.as_object()?, y)?))
    };
    Some((config, label))
}

fn load_parsed(parsed: Value) -> Option<Cal> {
    let config = if falsy(&parsed) {
        json!({"era_name": "Year 1", "current_day": 1, "months": default_months(), "days_per_week": 7, "moons": []})
    } else {
        parsed
    };
    let c = config.as_object()?;
    let months_v: Vec<Value> = match c.get("months").filter(|v| !falsy(v)) {
        Some(v) => v.as_array()?.clone(),
        None => default_months(),
    };
    let mut months = vec![];
    for m in &months_v {
        let o = m.as_object()?;
        opt_str(o, "season")?;
        opt_str(o, "color")?;
        months.push(Month { name: o.get("name")?.as_str()?.to_string(), days: o.get("days")?.as_i64()? });
    }
    if months.iter().any(|m| m.days < 0) {
        return None;
    }
    match c.get("era_name") {
        None | Some(Value::String(_)) => {}
        _ => return None,
    }
    let max_day = MAX_YEAR * year_len(&months);
    let current_day = opt_int(c, "current_day", 1)?.clamp(1, max_day);
    Some(Cal { config, months_v, months, current_day })
}

/// `days_per_week` as `clean_days_per_week` reads it (None: a value Python's int() might read differently)
fn days_per_week(c: &Map<String, Value>) -> Option<i64> {
    Some(match c.get("days_per_week") {
        None | Some(Value::Null) => 7,
        Some(Value::Number(n)) => match n.as_i64()?.clamp(1, 60) {
            0 => 7,
            x => x,
        },
        _ => return None,
    })
}

/// The viewer's page context and world id for a read-only calendar page (section gate as `_calendar_ctx`)
fn page_ctx(db: &rusqlite::Connection, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<(crate::layout::PageCtx, i64)> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(db, cfg, "GET", uri, headers, now)?;
    let world = p.world.clone()?;
    if !section_ok(&p, Some(&world), "calendar")? {
        return None;
    }
    let wid = world.get("id")?.as_i64()?;
    Some((p, wid))
}

pub fn calendar_view(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let world = p.world.clone()?;
    if !section_ok(&p, Some(&world), "calendar")? {
        return None;
    }
    let wid = world.get("id")?.as_i64()?;
    // the next confirmed session is shown at the top of the month ("Next game night")
    let next_session = crate::hub::next_session_info(&db, wid)?.unwrap_or(Value::Null);
    get_or_create(&db, wid)?;
    let Cal { config, months_v, months, current_day } = load(&db, wid)?;
    let c = config.as_object()?;
    let (cur_year, cur_idx, cur_dom) = resolve_date(&months, current_day);
    let year_q = safe_int_param(query_param(uri, "year"), cur_year)?;
    let month_q = safe_int_param(query_param(uri, "month"), cur_idx as i64)?;
    let (year, idx) = normalise_month(months.len(), year_q, month_q);
    let month = months_v[idx].as_object()?;
    let start = month_start(&months, year, idx);
    let end = start + months[idx].days - 1;

    let mut st = db
        .prepare_cached(
            "SELECT e.id, e.title, e.notes, e.color, e.entity_id, en.name AS entity_label, e.session_id, gs.id AS gs_id, gs.session_num, \
             gs.title AS gs_title, e.character_id, pc.name AS character_label, e.party_id, pa.name AS party_label, e.created_by_user_id, e.day \
             FROM calendar_events e LEFT JOIN entities en ON en.id = e.entity_id LEFT JOIN game_sessions gs ON gs.id = e.session_id \
             LEFT JOIN player_characters pc ON pc.id = e.character_id LEFT JOIN parties pa ON pa.id = e.party_id \
             WHERE e.world_id = ?1 AND e.day >= ?2 AND e.day <= ?3 ORDER BY e.day, e.id",
        )
        .ok()?;
    let mut events: std::collections::HashMap<i64, Vec<Value>> = Default::default();
    let rows = st.query_map(rusqlite::params![wid, start, end], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let viewer = crate::audience::of(p.is_gm, p.user_id);
    let seen = crate::audience::seen_entity_ids(&db, wid, viewer);
    for mut f in rows {
        as_seen(&mut f, viewer, seen.as_ref());
        let day = f.get("day")?.as_i64()?;
        // Python's joinedload gives None for a link to a row that is gone; the LEFT JOIN does the same
        let session_label = if f.get("gs_id")?.is_null() {
            Value::Null
        } else {
            json!(format!("#{} {}", py_text(f.get("session_num")?)?, py_text(f.get("gs_title")?)?))
        };
        let mut e = Map::new();
        for k in ["id", "title", "notes", "color", "entity_id", "entity_label", "session_id"] {
            e.insert(k.into(), f.get(k)?.clone());
        }
        e.insert("session_label".into(), session_label);
        for k in ["character_id", "character_label", "party_id", "party_label", "created_by_user_id"] {
            e.insert(k.into(), f.get(k)?.clone());
        }
        events.entry(day).or_default().push(Value::Object(e));
    }
    let mut st = db
        .prepare_cached("SELECT id, image_url, label, day FROM calendar_day_icons WHERE world_id = ?1 AND day >= ?2 AND day <= ?3 ORDER BY created_at, id")
        .ok()?;
    let mut icons: std::collections::HashMap<i64, Vec<Value>> = Default::default();
    for f in st.query_map(rusqlite::params![wid, start, end], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()? {
        let v = json!({"id": f.get("id")?, "image_url": f.get("image_url")?, "label": f.get("label")?});
        icons.entry(f.get("day")?.as_i64()?).or_default().push(v);
    }

    let moons: Vec<&Map<String, Value>> = match c.get("moons") {
        Some(Value::Array(a)) => a.iter().map(|m| m.as_object()).collect::<Option<_>>()?,
        _ => vec![],
    };
    let moon_list: Vec<Value> = moons.iter().enumerate().map(|(i, m)| {
        let name = m.get("name").and_then(Value::as_str).unwrap_or("");
        let lit = clean_color(m.get("color").and_then(Value::as_str).unwrap_or(""));
        let lit = if lit.is_empty() { DEFAULT_MOON_COLOR.to_string() } else { lit };
        let dark = clean_color(m.get("dark_color").and_then(Value::as_str).unwrap_or(""));
        json!({"index": i, "name": if name.is_empty() { "Moon" } else { name }, "color": lit, "dark_color": dark})
    }).collect();
    let hols = holidays(c, &months)?;
    let mut days = vec![];
    for i in 0..months[idx].days {
        let dn = start + i;
        let hs: Vec<Value> = hols.iter().filter(|(m, d, _)| *m == idx && *d == i + 1).map(|(_, _, h)| h.clone()).collect();
        let ms = moons.iter().map(|m| moon_phase(m, dn)).collect::<Option<Vec<_>>>()?;
        let mut d = Map::new();
        d.insert("day_num".into(), json!(dn));
        d.insert("dom".into(), json!(i + 1));
        d.insert("is_current".into(), json!(dn == current_day));
        d.insert("events".into(), Value::Array(events.remove(&dn).unwrap_or_default()));
        d.insert("icons".into(), Value::Array(icons.remove(&dn).unwrap_or_default()));
        d.insert("holidays".into(), Value::Array(hs));
        d.insert("moons".into(), Value::Array(ms));
        days.push(Value::Object(d));
    }
    let dpw = days_per_week(c)?;
    let lead_pad = (start - 1).rem_euclid(dpw);
    let n = months.len() as i64;
    let first = (year, idx) == (1, 0);
    let last = year == MAX_YEAR && idx as i64 == n - 1;
    let (py, pm) = normalise_month(months.len(), year, idx as i64 - 1);
    let (ny, nm) = normalise_month(months.len(), year, idx as i64 + 1);
    let opt = |cond: bool, s: String| if cond { Value::Null } else { json!(s) };
    let nav = json!({
        "prev_month": opt(first, month_href(py, pm)),
        "next_month": opt(last, month_href(ny, nm)),
        "prev_year": opt(year <= 1, month_href(year - 1, idx)),
        "next_year": opt(year >= MAX_YEAR, month_href(year + 1, idx)),
        "prev_decade": opt(year <= 1, month_href((year - 10).max(1), idx)),
        "next_decade": opt(year >= MAX_YEAR, month_href((year + 10).min(MAX_YEAR), idx)),
        "today": month_href(cur_year, cur_idx),
        "year": format!("/calendar/year?year={year}"),
        "prev_event": format!("/calendar/event-jump?dir=prev&from={start}"),
        "next_event": format!("/calendar/event-jump?dir=next&from={end}"),
    });
    let offset_label = relative_months_label(((year - 1) * n + idx as i64) - ((cur_year - 1) * n + cur_idx as i64), n);
    let none_notice = match query_param(uri, "none").as_deref() {
        Some("next") => json!("No later events on the calendar."),
        Some("prev") => json!("No earlier events on the calendar."),
        _ => Value::Null,
    };
    let rows = |sql: &str| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(sql).ok()?;
        let r = st.query_map(rusqlite::params![wid, PICKER_ROWS], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok();
        r
    };
    let named = |sql: &str| -> Option<Vec<Value>> { rows(sql)?.into_iter().map(|r| Some(json!({"id": r.get("id")?, "name": r.get("name")?}))).collect() };
    let vis = crate::audience::seen_entities_sql("", viewer);
    let entities = named(&format!("SELECT id, name FROM entities WHERE world_id = ?1{vis} ORDER BY name, id LIMIT ?2"))?;
    let sessions = rows("SELECT id, session_num, title FROM game_sessions WHERE world_id = ?1 ORDER BY session_num DESC, id LIMIT ?2")?
        .into_iter()
        .map(|r| Some(json!({"id": r.get("id")?, "label": format!("#{} {}", py_text(r.get("session_num")?)?, py_text(r.get("title")?)?)})))
        .collect::<Option<Vec<_>>>()?;
    let characters = named("SELECT id, name FROM player_characters WHERE world_id = ?1 ORDER BY name, id LIMIT ?2")?;
    let parties = named("SELECT id, name FROM parties WHERE world_id = ?1 ORDER BY name, id LIMIT ?2")?;
    let can_add = edit_level(&p, &world, "calendar")?;
    let can_manage = can_add && (p.is_gm || p.role.as_deref() == Some("assistant"));
    let era_name = match c.get("era_name") {
        None => json!("Year"),
        Some(v @ Value::String(_)) => v.clone(),
        _ => return None,
    };
    let date_label = format!("{} {}, {}", months[cur_idx].name, cur_dom, format_year(c, cur_year)?);
    let ins = |k: &str, v: Value, ctx: &mut Map<String, Value>| {
        ctx.insert(k.into(), v);
    };
    let ctx = &mut p.ctx;
    ins("config", config.clone(), ctx);
    ins("months", Value::Array(months_v.clone()), ctx);
    ins("month", Value::Object(month.clone()), ctx);
    ins("month_idx", json!(idx), ctx);
    ins("year", json!(year), ctx);
    ins("days", Value::Array(days), ctx);
    ins("moon_list", Value::Array(moon_list), ctx);
    ins("era_name", era_name, ctx);
    ins("days_per_week", json!(dpw), ctx);
    ins("lead_pad", json!((0..lead_pad).collect::<Vec<_>>()), ctx);
    ins("current_day", json!(current_day), ctx);
    ins("cur_year", json!(cur_year), ctx);
    ins("cur_month_idx", json!(cur_idx), ctx);
    ins("cur_dom", json!(cur_dom), ctx);
    ins("prev_month", json!(pm), ctx);
    ins("next_month", json!(nm), ctx);
    ins("nav", nav, ctx);
    ins("offset_label", json!(offset_label), ctx);
    ins("none_notice", none_notice, ctx);
    ins("max_year", json!(MAX_YEAR), ctx);
    ins("month_start", json!(start), ctx);
    ins("weekday_names", json!(weekday_names(c, dpw as usize)?), ctx);
    ins("season", json!(opt_str(month, "season")?), ctx);
    ins("month_color", json!(opt_str(month, "color")?), ctx);
    ins("year_text", json!(format_year(c, year)?), ctx);
    ins("cur_year_text", json!(format_year(c, cur_year)?), ctx);
    ins("today_label", json!(date_label), ctx);
    ins("next_session", next_session, ctx);
    ins("entities", Value::Array(entities), ctx);
    ins("sessions", Value::Array(sessions), ctx);
    ins("characters", Value::Array(characters), ctx);
    ins("parties", Value::Array(parties), ctx);
    ins("can_manage", json!(can_manage), ctx);
    ins("can_add_event", json!(can_add), ctx);
    ins("current_user_id", json!(p.user_id), ctx);
    render_with(pages, "calendar/month.html", p.ctx, headers)
}

/// A calendar event as this viewer may read it: hidden blocks gone, and nothing of an entry they may not know of (its name or its id).
fn as_seen(e: &mut Map<String, Value>, viewer: crate::audience::Viewer, seen: Option<&std::collections::HashSet<i64>>) {
    crate::audience::clean_row(e, viewer, &["title", "notes"]);
    let hidden = e.get("entity_id").and_then(Value::as_i64).is_some_and(|i| seen.is_some_and(|s| !s.contains(&i)));
    if hidden {
        e.insert("entity_id".into(), Value::Null);
    }
    if hidden && e.contains_key("entity_label") {
        e.insert("entity_label".into(), Value::Null);
    }
}

/// a value as Python's f-string writes it (None for null); None = a type the gateway leaves to Python
fn py_text(v: &Value) -> Option<String> {
    Some(match v {
        Value::Null => "None".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) if n.is_i64() => n.to_string(),
        _ => return None,
    })
}

fn era_name(c: &Map<String, Value>) -> Value {
    c.get("era_name").cloned().unwrap_or_else(|| json!("Year"))
}

/// `GET /calendar/agenda` (app/routers/calendar.py `calendar_agenda`): every day with an event or icon, in order (at most 1,000 of each)
pub fn calendar_agenda(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let (mut p, wid) = page_ctx(&db, cfg, uri, headers)?;
    get_or_create(&db, wid)?; // _get_or_create_calendar: the row is made on first use, so a first request never finds none
    let Cal { config, months, .. } = load(&db, wid)?;
    let c = config.as_object()?;
    let mut st = db
        .prepare_cached(
            "SELECT e.id, e.title, e.notes, e.color, e.entity_id, en.name AS entity_label, gs.id AS gs_id, gs.session_num, gs.title AS gs_title, \
             pc.name AS character_label, pa.name AS party_label, e.day FROM calendar_events e LEFT JOIN entities en ON en.id = e.entity_id \
             LEFT JOIN game_sessions gs ON gs.id = e.session_id LEFT JOIN player_characters pc ON pc.id = e.character_id \
             LEFT JOIN parties pa ON pa.id = e.party_id WHERE e.world_id = ?1 ORDER BY e.day, e.id LIMIT 1000",
        )
        .ok()?;
    let events = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let mut st = db.prepare_cached("SELECT image_url, label, day FROM calendar_day_icons WHERE world_id = ?1 ORDER BY day, id LIMIT 1000").ok()?;
    let icons = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let mut by_day: std::collections::BTreeMap<i64, (Vec<Value>, Vec<Value>)> = Default::default();
    let viewer = crate::audience::of(p.is_gm, p.user_id);
    let seen = crate::audience::seen_entity_ids(&db, wid, viewer);
    let mut events = events;
    events.iter_mut().for_each(|f| as_seen(f, viewer, seen.as_ref()));
    for f in &events {
        let session_label = if f.get("gs_id")?.is_null() {
            Value::Null
        } else {
            json!(format!("#{} {}", py_text(f.get("session_num")?)?, py_text(f.get("gs_title")?)?))
        };
        let mut e = Map::new();
        for k in ["id", "title", "notes", "color", "entity_label"] {
            e.insert(k.into(), f.get(k)?.clone());
        }
        e.insert("session_label".into(), session_label);
        for k in ["character_label", "party_label"] {
            e.insert(k.into(), f.get(k)?.clone());
        }
        by_day.entry(f.get("day")?.as_i64()?).or_default().0.push(Value::Object(e));
    }
    for ic in &icons {
        by_day.entry(ic.get("day")?.as_i64()?).or_default().1.push(json!({"image_url": ic.get("image_url")?, "label": ic.get("label")?}));
    }
    let mut rows = vec![];
    for (day, (evs, ics)) in by_day {
        let (year, idx, dom) = resolve_date(&months, day);
        rows.push(json!({"day_num": day, "year": year, "month_idx": idx, "month_name": months[idx].name, "dom": dom,
                         "year_text": format_year(c, year)?, "events": evs, "icons": ics}));
    }
    p.ctx.insert("era_name".into(), era_name(c));
    p.ctx.insert("rows".into(), Value::Array(rows));
    p.ctx.insert("truncated".into(), json!(events.len() >= 1000 || icons.len() >= 1000));
    render_with(pages, "calendar/agenda.html", p.ctx, headers)
}

/// `GET /calendar/year` (app/routers/calendar.py `calendar_year`): every month of one year as a small grid
pub fn calendar_year(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let (mut p, wid) = page_ctx(&db, cfg, uri, headers)?;
    get_or_create(&db, wid)?; // _get_or_create_calendar: the row is made on first use, so a first request never finds none
    let Cal { config, months_v, months, current_day } = load(&db, wid)?;
    let c = config.as_object()?;
    let (cur_year, cur_idx, _) = resolve_date(&months, current_day);
    let year = safe_int_param(query_param(uri, "year"), cur_year)?.clamp(1, MAX_YEAR);
    let year_start = month_start(&months, year, 0);
    let year_end = year_start + year_len(&months) - 1;
    let mut titles: std::collections::HashMap<i64, Vec<String>> = Default::default();
    let mut st = db
        .prepare_cached("SELECT day, title FROM calendar_events WHERE world_id = ?1 AND day >= ?2 AND day <= ?3 ORDER BY day, id LIMIT 5000")
        .ok()?;
    for r in st.query_map(rusqlite::params![wid, year_start, year_end], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).ok()? {
        let (d, t) = r.ok()?;
        titles.entry(d).or_default().push(t);
    }
    let mut st = db.prepare_cached("SELECT DISTINCT day FROM calendar_day_icons WHERE world_id = ?1 AND day >= ?2 AND day <= ?3").ok()?;
    let icon_days = st.query_map(rusqlite::params![wid, year_start, year_end], |r| r.get::<_, i64>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let dpw = days_per_week(c)?;
    let hols = holidays(c, &months)?;
    let mut grid = vec![];
    for (idx, m) in months.iter().enumerate() {
        let start = month_start(&months, year, idx);
        let mut days = vec![];
        let mut count = 0;
        for i in 0..m.days {
            let dn = start + i;
            let t = titles.get(&dn).cloned().unwrap_or_default();
            count += t.len();
            let names: Vec<String> = hols.iter().filter(|(mi, d, _)| *mi == idx && *d == i + 1).filter_map(|(_, _, h)| h.get("name")?.as_str().map(|s| format!("✦ {s}"))).collect();
            let mut parts = names.clone();
            parts.extend(t.iter().take(4).cloned());
            let title = parts.join("; ") + if t.len() > 4 { " …" } else { "" };
            days.push(json!({"day_num": dn, "dom": i + 1, "is_current": dn == current_day, "has_content": !t.is_empty() || icon_days.contains(&dn),
                             "is_holiday": !names.is_empty(), "title": title}));
        }
        let mo = months_v[idx].as_object()?;
        grid.push(json!({"idx": idx, "name": m.name, "days": days, "lead_pad": (0..(start - 1).rem_euclid(dpw)).collect::<Vec<_>>(),
                         "season": opt_str(mo, "season")?, "color": opt_str(mo, "color")?, "events": count, "href": month_href(year, idx),
                         "is_current": (year, idx) == (cur_year, cur_idx)}));
    }
    let opt = |cond: bool, s: String| if cond { Value::Null } else { json!(s) };
    let nav = json!({
        "prev_year": opt(year <= 1, format!("/calendar/year?year={}", year - 1)),
        "next_year": opt(year >= MAX_YEAR, format!("/calendar/year?year={}", year + 1)),
        "prev_decade": opt(year <= 1, format!("/calendar/year?year={}", (year - 10).max(1))),
        "next_decade": opt(year >= MAX_YEAR, format!("/calendar/year?year={}", (year + 10).min(MAX_YEAR))),
        "today": format!("/calendar/year?year={cur_year}"),
        "month_view": month_href(year, if year == cur_year { cur_idx } else { 0 }),
    });
    let n = months.len() as i64;
    let ctx = &mut p.ctx;
    ctx.insert("era_name".into(), era_name(c));
    ctx.insert("year".into(), json!(year));
    ctx.insert("cur_year".into(), json!(cur_year));
    ctx.insert("max_year".into(), json!(MAX_YEAR));
    ctx.insert("grid".into(), Value::Array(grid));
    ctx.insert("weekday_names".into(), json!(weekday_names(c, dpw as usize)?));
    ctx.insert("year_text".into(), json!(format_year(c, year)?));
    ctx.insert("prev_year_text".into(), json!(format_year(c, (year - 1).max(1))?));
    ctx.insert("next_year_text".into(), json!(format_year(c, (year + 1).min(MAX_YEAR))?));
    ctx.insert("days_per_week".into(), json!(dpw));
    ctx.insert("nav".into(), nav);
    ctx.insert("offset_label".into(), json!(span_label((year - cur_year).abs() * n, n)));
    ctx.insert("year_delta".into(), json!(year - cur_year));
    render_with(pages, "calendar/year.html", p.ctx, headers)
}

/// `GET /calendar/config` (app/routers/calendar.py `calendar_config_form`): the calendar settings, for GM / assistant with calendar edit
pub fn calendar_config(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let world = p.world.clone()?;
    if !(edit_level(&p, &world, "calendar")? && (p.is_gm || p.role.as_deref() == Some("assistant"))) {
        return None;
    }
    let wid = world.get("id")?.as_i64()?;
    get_or_create(&db, wid)?; // _get_or_create_calendar: the row is made on first use, so a first request never finds none
    let Cal { config, months, .. } = load(&db, wid)?;
    let c = config.as_object()?;
    let current_day = opt_int(c, "current_day", 1)?.max(1);
    let (cur_year, cur_idx, cur_dom) = resolve_date(&months, current_day);
    let mut presets = Map::new();
    for pair in nd_render::app::data().get("calendar_presets_clean")?.as_array()? {
        let mut inner = Map::new();
        for kv in pair.get(1)?.as_array()? {
            inner.insert(kv.get(0)?.as_str()?.to_string(), kv.get(1)?.clone());
        }
        presets.insert(pair.get(0)?.as_str()?.to_string(), Value::Object(inner));
    }
    let dpw = days_per_week(c)?;
    let fmt = chars(nd_render::text::py_strip(opt_str(c, "year_format")?), 40);
    let ctx = &mut p.ctx;
    ctx.insert("config".into(), config.clone());
    ctx.insert("calendar_presets".into(), Value::Object(presets));
    ctx.insert("weekday_names_text".into(), json!(weekday_names(c, dpw as usize)?.join(", ")));
    ctx.insert("year_format".into(), json!(if fmt.contains("{year}") { fmt } else { "Year {year}".to_string() }));
    ctx.insert("holidays".into(), Value::Array(holidays(c, &months)?.into_iter().map(|(_, _, h)| h).collect()));
    ctx.insert("cur_year".into(), json!(cur_year));
    ctx.insert("cur_month_idx".into(), json!(cur_idx));
    ctx.insert("cur_dom".into(), json!(cur_dom));
    render_with(pages, "calendar/config.html", p.ctx, headers)
}

// ── for the calendar writes (crate::edits) ──

/// A world's calendar for a write: (the stored config as Python reads it - `json.loads(...) or _default_config()`, month lengths,
/// current day clamped). None: no calendar row yet, or a config this port is not sure of (Python's)
pub fn for_write(db: &rusqlite::Connection, wid: i64) -> Option<(Value, Vec<i64>, i64)> {
    get_or_create(db, wid)?;
    let Cal { config, months, current_day, .. } = load(db, wid)?;
    Some((config, months.iter().map(|m| m.days).collect(), current_day))
}

fn months_of(days: &[i64]) -> Vec<Month> {
    days.iter().map(|d| Month { name: String::new(), days: *d }).collect()
}

/// `_clamp_day`
pub fn clamp_day(days: &[i64], day: i64) -> i64 {
    day.clamp(1, MAX_YEAR * year_len(&months_of(days)))
}

/// `_resolve_date`: (year, month index, day of month)
pub fn resolve(days: &[i64], day: i64) -> (i64, usize, i64) {
    resolve_date(&months_of(days), day)
}

/// `_month_start_day`
pub fn start_of(days: &[i64], year: i64, idx: usize) -> i64 {
    month_start(&months_of(days), year, idx)
}

pub const MAX_YEAR_PUB: i64 = MAX_YEAR;

/// Python's round() of a non-negative float: half to even
fn round_half_even(x: f64) -> i64 {
    let f = x.floor();
    let d = x - f;
    let n = if d > 0.5 || (d == 0.5 && (f as i64) % 2 != 0) { f + 1.0 } else { f };
    n as i64
}

/// `_relative_days_label`: "today", "5 days ago", "in 3 months"
fn relative_days_label(delta: i64, year_days: i64, per_year: i64) -> String {
    match delta {
        0 => return "today".into(),
        1 => return "tomorrow".into(),
        -1 => return "yesterday".into(),
        _ => {}
    }
    let span = if delta.abs() < 60 {
        plural(delta.abs(), "day")
    } else {
        let month_len = (year_days as f64 / per_year.max(1) as f64).max(1.0);
        let s = span_label(round_half_even(delta.abs() as f64 / month_len), per_year);
        if s.is_empty() { plural(delta.abs(), "day") } else { s }
    };
    if delta > 0 { format!("in {span}") } else { format!("{span} ago") }
}

/// `GET /api/calendar/search` (app/routers/calendar.py `calendar_search`): events by title, notes or the name of what they link to,
/// nearest to a day first
pub fn search_api(cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let Some(world) = p.world.clone() else { return Some(crate::idpages::refusal(404)) };
    if !section_ok(&p, Some(&world), "calendar")? {
        return Some(crate::idpages::refusal(403));
    }
    let wid = world.get("id")?.as_i64()?;
    get_or_create(&db, wid)?;
    let cal = load(&db, wid)?;
    let q = |k: &str| crate::pages::query_param(uri, k);
    let text: String = nd_render::text::py_strip(&q("q").unwrap_or_default()).chars().take(100).collect();
    if text.is_empty() {
        return crate::edits::json_response(&json!({"results": [], "truncated": false}));
    }
    let limit = safe_int_param(q("limit"), 20)?.clamp(1, 50);
    let max_day = MAX_YEAR * year_len(&cal.months);
    let near = safe_int_param(q("near"), cal.current_day)?.clamp(1, max_day);
    let pattern = format!("%{}%", text.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
    let like = |col: &str| format!("lower({col}) LIKE lower(?2) ESCAPE '\\'");
    let viewer = crate::audience::of(p.is_gm, p.user_id);
    let seen = crate::audience::seen_entity_ids(&db, wid, viewer);
    let ent = format!("{}{}", like("e.name"), crate::audience::seen_entities_sql("e.", viewer));
    let sql = format!(
        "SELECT ev.* FROM calendar_events ev WHERE ev.world_id = ?1 AND ({} OR {} \
         OR EXISTS (SELECT 1 FROM entities e WHERE e.id = ev.entity_id AND {ent}) \
         OR EXISTS (SELECT 1 FROM player_characters c WHERE c.id = ev.character_id AND {}) \
         OR EXISTS (SELECT 1 FROM parties pa WHERE pa.id = ev.party_id AND {}) \
         OR EXISTS (SELECT 1 FROM game_sessions s WHERE s.id = ev.session_id AND {})) \
         ORDER BY abs(ev.day - ?3), ev.day, ev.id LIMIT ?4",
        like("ev.title"), like("ev.notes"), like("c.name"), like("pa.name"), like("s.title"));
    let mut st = db.prepare_cached(&sql).ok()?;
    // somebody other than the GM is searched against what they may read: the database matched the words as written, so the matches are
    // read again with the hidden blocks gone, and counted after that
    let fetch = if p.is_gm { limit + 1 } else { -1 };
    let mut rows = st.query_map(rusqlite::params![wid, pattern, near, fetch], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    if !p.is_gm {
        let needle = text.to_lowercase();
        let has = |v: Option<&Value>| v.and_then(Value::as_str).is_some_and(|t| t.to_lowercase().contains(&needle));
        let linked = |table: &str, column: &str, id: Option<&Value>| -> bool {
            let Some(id) = id.and_then(Value::as_i64) else { return false };
            db.query_row(&format!("SELECT {column} FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, Option<String>>(0)).ok().flatten().is_some_and(|t| t.to_lowercase().contains(&needle))
        };
        rows.retain_mut(|ev| {
            as_seen(ev, viewer, seen.as_ref());
            has(ev.get("title")) || has(ev.get("notes"))
                || (ev.get("entity_id").and_then(Value::as_i64).is_some() && linked("entities", "name", ev.get("entity_id")))
                || linked("player_characters", "name", ev.get("character_id"))
                || linked("parties", "name", ev.get("party_id"))
                || linked("game_sessions", "title", ev.get("session_id"))
        });
        rows.truncate((limit + 1) as usize);
    }
    let c = cal.config.as_object()?;
    let year_days = year_len(&cal.months);
    let mut results = vec![];
    for ev in rows.iter().take(limit as usize) {
        let day = ev.get("day")?.as_i64()?;
        let (year, idx, _) = resolve_date(&cal.months, day);
        let (ly, li, ld) = resolve_date(&cal.months, day.max(1));
        let label = format!("{} {}, {}", cal.months[li].name, ld, format_year(c, ly)?);
        let notes: String = ev.get("notes").and_then(|v| v.as_str()).unwrap_or("").chars().take(140).collect();
        let delta = day - cal.current_day;
        let href = format!("{}{}w={}", if day != 0 { format!("{}&day={day}", month_href(year, idx)) } else { month_href(year, idx) },
            "&", world.get("slug")?.as_str()?);
        results.push(json!({"id": ev.get("id"), "day": day, "title": ev.get("title"), "notes": notes, "color": ev.get("color"),
            "label": label, "delta_days": delta, "when": relative_days_label(delta, year_days, cal.months.len() as i64), "href": href}));
    }
    crate::edits::json_response(&json!({"results": results, "truncated": rows.len() as i64 > limit}))
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(relative_days_label(0, 360, 12), "today");
        assert_eq!(relative_days_label(-1, 360, 12), "yesterday");
        assert_eq!(relative_days_label(59, 360, 12), "in 59 days");
        assert_eq!(relative_days_label(-75, 360, 12), "2 months ago"); // 2.5 -> 2, Python's round
        assert_eq!(relative_days_label(105, 360, 12), "in 4 months"); // 3.5 -> 4
        assert_eq!(relative_days_label(400, 360, 12), "in 1 year, 1 month");
    }
}


/// `GET /calendar/event-jump` (app/routers/calendar.py `calendar_event_jump`): the month view at the next / previous event from a day
pub fn event_jump(cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let Some(world) = p.world.clone() else { return Some(crate::idpages::refusal(404)) };
    if !section_ok(&p, Some(&world), "calendar")? {
        return Some(crate::idpages::refusal(403));
    }
    let wid = world.get("id")?.as_i64()?;
    get_or_create(&db, wid)?; // _get_or_create_calendar: the row is made on first use, so a first request never finds none
    let cal = load(&db, wid)?;
    let dir = query_param(uri, "dir");
    let next = match dir.as_deref() {
        Some("next") => true,
        Some("prev") => false,
        _ => return Some(crate::ai_more::detail(axum::http::StatusCode::BAD_REQUEST, "dir must be 'next' or 'prev'")),
    };
    let max_day = MAX_YEAR * year_len(&cal.months);
    let frm = safe_int_param(query_param(uri, "from"), cal.current_day)?.clamp(1, max_day);
    let sql = if next {
        "SELECT day FROM calendar_events WHERE world_id = ?1 AND day > ?2 ORDER BY day, id LIMIT 1"
    } else {
        "SELECT day FROM calendar_events WHERE world_id = ?1 AND day < ?2 ORDER BY day DESC, id LIMIT 1"
    };
    let day: Option<i64> = match db.query_row(sql, [wid, frm], |r| r.get(0)) {
        Ok(d) => Some(d),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(_) => return None,
    };
    let target = match day {
        Some(d) => {
            let (y, i, _) = resolve_date(&cal.months, d);
            if d != 0 { format!("{}&day={d}", month_href(y, i)) } else { month_href(y, i) }
        }
        None => {
            let (y, i, _) = resolve_date(&cal.months, frm);
            format!("{}&none={}", month_href(y, i), if next { "next" } else { "prev" })
        }
    };
    let loc = format!("{target}&w={}", world.get("slug")?.as_str()?);
    Response::builder().status(303).header("location", loc).header("x-nd-served-by", "gateway").body(Body::empty()).ok()
}
