//! characters (app/routers/characters.py, app/pc_stats.py, app/char_extras.py)
use super::*;

// ── characters (app/routers/characters.py, app/pc_stats.py, app/char_extras.py) ──

/// The character by id, when it is of the active world and the viewer may manage it (`_can_manage_character`: the GM or its owner)
pub(super) fn managed_pc(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?;
    if pc.get("world_id")?.as_i64() != c.world_id() {
        return None;
    }
    (c.p.is_gm || pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)).then_some(pc)
}

pub(crate) fn col_int(m: &Map<String, Value>, k: &str) -> i64 {
    m.get(k).and_then(|v| v.as_i64()).unwrap_or(0)
}

/// `stat_values(pc)`; None for stats Python reads its own way (text values, unhashable ids, JSON serde does not take)
pub(crate) fn stat_values(pc: &Map<String, Value>) -> Option<Vec<(String, i64)>> {
    let raw = pc.get("stats_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let stats = match serde_json::from_str::<Value>(raw) {
        Ok(v) => v,
        Err(_) if crate::config::python_free() => Value::Null, // hand-made text: no stats rather than a failed page
        Err(_) => return None,
    };
    let mut out: Vec<(String, i64)> = vec![];
    for s in stats.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let Some(o) = s.as_object() else { continue };
        let id = match o.get("id") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => continue,
            Some(Value::String(x)) if x.is_empty() => continue,
            Some(Value::String(x)) => x.clone(),
            Some(Value::Number(n)) if n.as_f64() == Some(0.0) => continue,
            Some(Value::Number(n)) => format!("\u{0}#{n}"), // a number id: never a stat name
            _ => return None,
        };
        // int(float(value or 0)); float()'s TypeError / ValueError is 0, int() of an infinity or NaN Python's error
        let v = if py_truthy(o.get("value")) {
            match py_float(o.get("value")).ok()? {
                None => 0,
                Some(f) if f.is_finite() && f.abs() < 9e15 => f.trunc() as i64,
                Some(f) if f.is_nan() => 0,
                Some(_) => return None,
            }
        } else {
            0
        };
        out.retain(|(k, _)| *k != id);
        out.push((id, v));
    }
    Some(out)
}

/// `pc_digest_line(pc, tpl, detail=..., viewer_is_gm=...)`: the character as one system-aware line for an AI prompt (None: a value this
/// port would print differently - a float, odd JSON - so the request is Python's)
pub(crate) fn pc_digest_line(db: &Connection, pc: &Map<String, Value>, detail: bool, viewer_is_gm: bool) -> Option<String> {
    pc_digest_inner(db, pc, detail, viewer_is_gm, &mut None)
}

/// (native, system label, identity) of `pc_digest(pc)`: what `_format_pc_line` reads
pub(crate) fn pc_digest_parts(db: &Connection, pc: &Map<String, Value>) -> Option<(bool, String, String)> {
    let mut parts = None;
    pc_digest_inner(db, pc, false, true, &mut parts)?;
    parts
}

pub(super) fn pc_digest_inner(db: &Connection, pc: &Map<String, Value>, detail: bool, viewer_is_gm: bool, parts: &mut Option<(bool, String, String)>) -> Option<String> {
    let text = |v: Option<&Value>| -> Option<String> {
        match v {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
            Some(Value::Bool(b)) => Some(if *b { "True".into() } else { "False".into() }),
            _ => None,
        }
    };
    let (hp, shock, pp, mp, native) = pc_maxima(db, pc)?;
    let tpl = crate::sheets::pc_template(db, pc)?;
    let cf = crate::sheets::custom_fields(pc)?;
    let (mut vital, mut resources, mut key_fields, mut identity): (Option<(String, String, String)>, Vec<(String, String, String)>, Vec<(String, String)>, String) =
        (None, vec![], vec![], String::new());
    let col = |k: &str| -> Option<String> { match pc.get(k) { v if !py_truthy(v) => Some("0".into()), v => text(v) } };
    if native {
        if hp != 0 {
            vital = Some(("HP".into(), col("current_hp")?, hp.to_string()));
        }
        if shock != 0 {
            resources.push(("Shock".into(), col("shock_current")?, shock.to_string()));
        }
        if pp != 0 {
            resources.push(("PP".into(), col("pp_current")?, pp.to_string()));
            resources.push(("MP".into(), col("mp_current")?, mp.to_string()));
        }
        identity = [text(pc.get("race"))?, text(pc.get("char_class"))?].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
        if py_truthy(pc.get("level")) {
            identity = format!("{identity}, level {}", text(pc.get("level"))?).trim_matches(|c| c == ',' || c == ' ').to_string();
        }
    } else if let Some(t) = tpl.as_ref() {
        let track = |v: &Value| -> Option<(String, String, String)> { Some((v["label"].as_str()?.to_string(), text(v.get("current"))?, text(v.get("max"))?)) };
        let v = t.hp_track(&cf)?;
        if let Some(v) = &v {
            vital = Some(track(v)?);
        }
        for r in t.tracks(&cf, false)? {
            if v.as_ref().is_none_or(|v| v["id"] != r["id"]) {
                resources.push(track(&r)?);
            }
        }
        let groups = roster_field_groups(t)?;
        for (title, group) in groups {
            for f in group {
                let ty = f.get("type").and_then(|v| v.as_str());
                if ty == Some("resource") {
                    continue;
                }
                let value = field_value_text(f, &cf)?;
                if value.is_empty() {
                    continue;
                }
                if title == "Identity" && identity.is_empty() {
                    identity = value;
                } else {
                    let label = match f.get("label") { v if py_truthy(v) => v.cloned(), _ => f.get("id").cloned() };
                    let short = match label { Some(Value::String(l)) if !l.is_empty() => sheet_short_label(&l)?, _ => String::new() };
                    key_fields.push((short, value));
                }
            }
        }
    }
    let system = if native || tpl.is_none() { "Neon & Dragons".to_string() } else {
        match tpl.as_ref()?.row.get("name") { v if py_truthy(v) => text(v)?, _ => "a custom system".into() }
    };
    let conditions = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(v) => clean_conditions(&v)?,
        Err(_) => vec![],
    };
    *parts = Some((native, system.clone(), identity.clone()));
    let mut who = if native { vec![] } else { vec![system] };
    if !identity.is_empty() {
        who.push(identity);
    }
    if py_truthy(pc.get("player_name")) {
        who.push(format!("played by {}", text(pc.get("player_name"))?));
    }
    let mut line = text(pc.get("name"))?;
    if !who.is_empty() {
        line.push_str(&format!(" ({})", who.join(", ")));
    }
    let state: Vec<String> = vital.iter().chain(resources.iter()).map(|(l, c, m)| format!("{l} {c}/{m}")).collect();
    if !state.is_empty() {
        line.push_str(&format!(" — {}", state.join(", ")));
    }
    if !conditions.is_empty() {
        line.push_str(&format!("; conditions: {}", conditions.join(", ")));
    }
    if detail {
        if !key_fields.is_empty() {
            line.push_str(&format!(". {}", key_fields.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join("; ")));
        }
        let mut story = text(pc.get("backstory"))?;
        if !story.is_empty() && !viewer_is_gm {
            story = nd_perm::gmonly::strip_gm_only(&story, None, nd_render::now_minute())?;
        }
        if story.chars().any(|ch| ('\x1c'..='\x1f').contains(&ch)) {
            return None; // str.split() also splits there
        }
        let story = story.split_whitespace().collect::<Vec<_>>().join(" ");
        if !story.is_empty() {
            let n = story.chars().count();
            let head: String = story.chars().take(320).collect();
            line.push_str(&format!(". Backstory: {}{}", head.trim_end(), if n > 320 { "…" } else { "" }));
        }
    }
    Some(line)
}

/// `_pc_to_markdown(pc, db)`: the character as the .md export (and the sheet review's prompt) writes it; None for stored JSON this port
/// would read differently
pub(crate) fn pc_markdown(db: &Connection, pc: &Map<String, Value>) -> Option<String> {
    let py = |v: &Value| match v { Value::String(s) => s.clone(), other => crate::ai::py_repr(other) };
    let col = |k: &str| pc.get(k).cloned().unwrap_or(Value::Null);
    let text = |k: &str| match pc.get(k) { Some(Value::String(s)) => s.clone(), _ => String::new() };
    let load = |k: &str, d: &str| -> Option<Value> {
        let raw = pc.get(k).and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or(d);
        serde_json::from_str::<Value>(raw).ok()
    };
    let (_, _, _, _, native) = pc_maxima(db, pc)?;
    let tpl: Option<Map<String, Value>> = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0)
        .and_then(|t| db.query_row("SELECT * FROM sheet_templates WHERE id = ?1", [t], |r| crate::layout::row_map(r)).ok());
    let cf = match load("custom_fields_json", "{}")? { Value::Object(o) => o, _ => return None };
    let is_custom = tpl.as_ref().and_then(|t| t.get("sheet_mode")).and_then(|v| v.as_str()) == Some("custom");
    let mut lines = vec![format!("# {}", { let n = text("name"); if n.is_empty() { "Character".to_string() } else { n } })];
    let mut subtitle = [text("race"), text("char_class")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
    if py_truthy(pc.get("level")) && native {
        subtitle = format!("{subtitle} — Level {}", py(&col("level"))).trim_matches(|c| c == ' ' || c == '—').to_string();
    }
    if !subtitle.is_empty() {
        lines.push(format!("*{subtitle}*"));
    }
    lines.push(String::new());
    let mut sections: Vec<(String, Vec<(String, String)>)> = vec![];
    let lvl = |k: &str| if py_truthy(pc.get(k)) && !is_custom { py(&col(k)) } else { String::new() };
    let basics: Vec<(String, String)> = [("System", tpl.as_ref().and_then(|t| t.get("name")).map(py).unwrap_or_default()), ("Player", text("player_name")),
        ("Race", text("race")), ("Class", text("char_class")), ("Level", lvl("level")), ("XP", lvl("xp"))]
        .into_iter().filter(|(_, v)| !v.is_empty()).map(|(l, v)| (l.to_string(), v)).collect();
    if !basics.is_empty() {
        sections.push(("Basics".into(), basics));
    }
    let conds = match load("conditions_json", "[]") { Some(v) => clean_conditions(&v)?, None => vec![] };
    if !conds.is_empty() {
        sections.push(("Conditions".into(), vec![("Active".into(), conds.join(", "))]));
    }
    let fnum = |v: Option<&Value>, d: f64| -> f64 { match v { Some(Value::Number(n)) => n.as_f64().unwrap_or(d), Some(Value::String(s)) => s.trim().parse().unwrap_or(d), Some(Value::Bool(b)) => *b as i64 as f64, _ => d } };
    if !is_custom {
        let list = |k: &str| -> Option<Vec<Value>> { match load(k, "[]")? { Value::Array(a) => Some(a), _ => None } };
        let (stats, currency, equipment, feats) = (list("stats_json")?, list("currency_json")?, list("equipment_json")?, list("feats_json")?);
        let sv = |id: &str| stats.iter().filter(|s| s.get("id").and_then(|v| v.as_str()) == Some(id)).last().map_or(0, |s| fnum(s.get("value"), 0.0).trunc() as i64);
        let phys = sv("str") + sv("dex") + sv("bod") + sv("per");
        let ment = sv("wil") + sv("int") + sv("cha") + sv("itu");
        let n = |k: &str| pc.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
        let hp_max = if n("max_hp") > 0 { n("max_hp") } else { phys + 10 };
        let shock_max = if n("shock_max") > 0 { n("shock_max") } else { ment };
        let mut resources = vec![("HP".to_string(), format!("{}/{hp_max}", py(&col("current_hp"))))];
        if shock_max != 0 {
            resources.push(("Shock".into(), format!("{}/{shock_max}", n("shock_current"))));
        }
        if n("pp_current") != 0 || n("mp_current") != 0 {
            resources.push(("PP".into(), n("pp_current").to_string()));
            resources.push(("MP".into(), n("mp_current").to_string()));
        }
        if py_truthy(pc.get("armor_class")) { resources.push(("Armor Class".into(), py(&col("armor_class")))); }
        if py_truthy(pc.get("speed")) { resources.push(("Speed".into(), py(&col("speed")))); }
        sections.push(("Resources".into(), resources));
        let get_or = |o: &Value, k: &str, d: Value| o.get(k).cloned().unwrap_or(d);
        let first = |o: &Value, ks: &[&str]| ks.iter().filter_map(|k| o.get(*k)).find(|v| py_truthy(Some(v))).map(py).unwrap_or_default();
        let stat_lines: Vec<(String, String)> = stats.iter().filter(|s| s.is_object() && py_truthy(s.get("id")))
            .map(|s| (first(s, &["label", "id"]), py(&get_or(s, "value", json!(""))))).collect();
        if !stat_lines.is_empty() { sections.push(("Ability Scores".into(), stat_lines)); }
        let cur: Vec<(String, String)> = currency.iter().filter(|c| c.is_object()).map(|c| (first(c, &["label", "abbr"]), py(&get_or(c, "value", json!(0))))).collect();
        if !cur.is_empty() { sections.push(("Currency".into(), cur)); }
        let eq: Vec<(String, String)> = equipment.iter().filter(|e| e.is_object()).map(|e| {
            let notes = get_or(e, "notes", json!(""));
            let tail = if py_truthy(Some(&notes)) { format!(" — {}", py(&notes)) } else { String::new() };
            (py(&get_or(e, "name", json!(""))), format!("x{}{tail}", py(&get_or(e, "qty", json!(1)))))
        }).collect();
        if !eq.is_empty() { sections.push(("Equipment".into(), eq)); }
        let ft: Vec<(String, String)> = feats.iter().filter(|f| f.is_object()).map(|f| (py(&get_or(f, "name", json!(""))), first(f, &["notes", "description"]))).collect();
        if !ft.is_empty() { sections.push(("Feats".into(), ft)); }
    }
    if let Some(t) = &tpl {
        let fields = match serde_json::from_str::<Value>(t.get("fields_json").and_then(|v| v.as_str()).filter(|x| !x.is_empty()).unwrap_or("[]")).ok()? { Value::Array(a) => a, _ => return None };
        let mut groups: Vec<(String, Vec<Value>)> = vec![];
        for f in fields {
            let sec = match f.get("section") { v if py_truthy(v) => py(v?), _ => "Custom".into() };
            match groups.iter_mut().find(|g| g.0 == sec) { Some(g) => g.1.push(f), None => groups.push((sec, vec![f])) }
        }
        for (sec, fs) in groups {
            let mut pairs = vec![];
            for f in fs {
                let fid = f.get("id").cloned().unwrap_or(Value::Null);
                let fid_s = fid.as_str().unwrap_or("").to_string();
                let label = match f.get("label") { v if py_truthy(v) => py(v?), _ => if py_truthy(Some(&fid)) { py(&fid) } else { String::new() } };
                match f.get("type").and_then(|t| t.as_str()) {
                    Some("list") => {
                        let Some(Value::Array(items)) = cf.get(&fid_s) else { continue };
                        let subs = f.get("item_fields").and_then(|v| v.as_array()).cloned().unwrap_or_default();
                        for (i, item) in items.iter().enumerate() {
                            let Value::Object(item) = item else { continue };
                            let parts: Vec<String> = subs.iter().filter_map(|sf| {
                                let sid = sf.get("id").and_then(|v| v.as_str())?;
                                let v = item.get(sid).filter(|v| py_truthy(Some(v)))?;
                                let sl = match sf.get("label") { x if py_truthy(x) => py(x?), _ => sid.to_string() };
                                Some(format!("{sl}: {}", py(v)))
                            }).collect();
                            pairs.push((format!("{label} #{}", i + 1), parts.join("; ")));
                        }
                    }
                    Some("resource") => {
                        let dv = match f.get("default_value") { v if py_truthy(v) => v?.as_str()?.to_string(), _ => "0/0".into() };
                        let half = |s: &str| -> Value { match crate::edits::sheet_num_text_pub(s).ok().flatten() { Some(n) => json!(n), None => json!(0) } };
                        let dcur = half(dv.split('/').next().unwrap_or(""));
                        let dmax = if dv.contains('/') { half(dv.split('/').nth(1).unwrap_or("")) } else { json!(0) };
                        let cur = cf.get(&format!("{fid_s}_current")).cloned().unwrap_or(dcur);
                        let mx = cf.get(&format!("{fid_s}_max")).cloned().unwrap_or(dmax);
                        if !strip(&py(&cur)).is_empty() || !strip(&py(&mx)).is_empty() {
                            let short = sheet_short_label(&label)?;
                            pairs.push((if short.is_empty() { label.clone() } else { short }, format!("{} / {}", py(&cur), py(&mx))));
                        }
                    }
                    _ => {
                        let v = cf.get(&fid_s).cloned().unwrap_or_else(|| f.get("default_value").cloned().unwrap_or(json!("")));
                        if v.is_null() || v == json!("") {
                            continue;
                        }
                        pairs.push((label, py(&v)));
                    }
                }
            }
            if !pairs.is_empty() {
                sections.push((sec, pairs));
            }
        }
    }
    let personality: Vec<(String, String)> = [("Personality Traits", "personality_traits"), ("Ideals", "ideals"), ("Bonds", "bonds"), ("Flaws", "flaws")]
        .iter().filter(|(_, k)| py_truthy(pc.get(*k))).map(|(l, k)| (l.to_string(), py(&col(k)))).collect();
    if !personality.is_empty() {
        sections.push(("Personality".into(), personality));
    }
    for (name, pairs) in sections {
        lines.push(format!("## {name}"));
        for (l, v) in pairs {
            lines.push(format!("- **{l}:** {v}"));
        }
        lines.push(String::new());
    }
    for (h, k) in [("Backstory", "backstory"), ("Notes", "notes")] {
        if py_truthy(pc.get(k)) {
            lines.push(format!("## {h}"));
            lines.push(strip(&text(k)));
            lines.push(String::new());
        }
    }
    Some(format!("{}\n", strip(&lines.join("\n"))))
}

/// `pc_maxima(pc)["native"]`
pub(crate) fn pc_native(db: &Connection, pc: &Map<String, Value>) -> Option<bool> {
    pc_maxima(db, pc).map(|m| m.4)
}

/// `pc_maxima(pc)`: (hp, shock, pp, mp, native)
pub(crate) fn pc_maxima(db: &Connection, pc: &Map<String, Value>) -> Option<(i64, i64, i64, i64, bool)> {
    let stats = stat_values(pc)?;
    let tpl = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0);
    let mut native = !stats.is_empty() || tpl.is_none();
    if native {
        if let Some(t) = tpl {
            let mode: Option<String> = db.query_row("SELECT sheet_mode FROM sheet_templates WHERE id = ?1", [t], |r| r.get(0)).ok().flatten();
            native = mode.as_deref() != Some("custom");
        }
    }
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
    let (phys, ment) = if native {
        (get("str") + get("dex") + get("bod") + get("per"), get("wil") + get("int") + get("cha") + get("itu"))
    } else {
        (0, 0)
    };
    let (hp, shock) = (col_int(pc, "max_hp"), col_int(pc, "shock_max"));
    Some((if hp > 0 { hp } else if native { phys + 10 } else { 0 }, if shock > 0 { shock } else { ment }, phys, ment, native))
}

/// `int_field(body, key)` for a JSON int (floats, numeric text and bools are int()'s: Python's)
/// body_int for the quick-edit routes: int_field's coercion, its 400s answered (see body_int_py)
macro_rules! body_int {
    ($b:expr, $k:expr) => {
        match body_int_py(&$b, $k) {
            Ok(v) => v,
            Err(Some(m)) => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m)),
            Err(None) => return None,
        }
    };
}

/// What Python's int() does with a string: Ok — the value; Invalid — Python raises
/// (a 400 "must be a whole number"); Forward — Python accepts it but this parser
/// cannot do it exactly (Unicode digits, a value beyond i64): decline.
pub(super) enum PyIntStr {
    Ok(i64),
    Invalid,
    Forward,
}

/// Python's int() on a string: surrounding Unicode whitespace stripped (str.isspace, so \x1c-\x1f too),
/// an optional sign, digits with underscores BETWEEN digits, nothing else. Non-ASCII digits
/// (Python reads Unicode decimals) and overflow are Forward.
pub(super) fn py_int_str(s: &str) -> PyIntStr {
    let t: String = s.trim_matches(|c: char| crate::markup::py_space(c)).to_string();
    let rest = t.strip_prefix('+').or_else(|| t.strip_prefix('-')).unwrap_or(&t);
    let neg = t.starts_with('-');
    let b = rest.as_bytes();
    if b.is_empty() {
        return PyIntStr::Invalid;
    }
    for (i, &ch) in b.iter().enumerate() {
        if ch == b'_' {
            let prev_digit = i > 0 && b[i - 1].is_ascii_digit();
            let next_digit = i + 1 < b.len() && b[i + 1].is_ascii_digit();
            if !prev_digit || !next_digit {
                return PyIntStr::Invalid;
            }
        } else if !ch.is_ascii_digit() {
            return PyIntStr::Forward;
        }
    }
    let digits: String = rest.chars().filter(|c| *c != '_').collect();
    match digits.parse::<i64>() {
        Ok(v) => PyIntStr::Ok(if neg { -v } else { v }),
        Err(_) => PyIntStr::Forward,
    }
}

/// int_field (app/pc_stats.py): the quick-edit routes' `int(body[key], default 0)` with the bool check.
/// Ok: the value. Err(Some(msg)): Python's 400 {"detail": msg}. Err(None): a value this parser cannot do
/// exactly (a float beyond i64, Unicode digits) — decline, Python answers.
pub(super) fn body_int_py(b: &Map<String, Value>, key: &str) -> Result<i64, Option<String>> {
    match b.get(key) {
        None => Ok(0),
        Some(Value::Bool(_)) => Err(Some(format!("{key} must be a number"))),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                Ok(i)
            } else if let Some(f) = n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.2e18) {
                Ok(f.trunc() as i64)
            } else {
                Err(None)
            }
        }
        Some(Value::String(sv)) => match py_int_str(sv) {
            PyIntStr::Ok(v) => Ok(v),
            PyIntStr::Invalid => Err(Some(format!("{key} must be a whole number"))),
            PyIntStr::Forward => Err(None),
        },
        Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => Err(Some(format!("{key} must be a whole number"))),
    }
}

/// `char_extras.log` (with `actor_name` of the viewer), keeping the newest 200 per character
pub(super) fn char_log(c: &Ctx, pc: &Map<String, Value>, kind: &str, text: &str, undo: &Value) -> Option<()> {
    let (name, email): (Option<String>, Option<String>) =
        c.db.query_row("SELECT display_name, email FROM users WHERE id = ?1", [c.p.user_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let actor = [name, email].into_iter().flatten().find(|v| !v.is_empty()).unwrap_or_else(|| "Someone".into());
    let pc_id = pc.get("id")?.as_i64()?;
    orm::insert(
        &c.db,
        "character_log",
        &[
            ("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)),
            ("character_id", Sql::Integer(pc_id)),
            ("actor", s(&take_chars(&actor, 120))),
            ("kind", s(&take_chars(kind, 24))),
            ("text", s(&take_chars(text, 300))),
            ("undo_json", s(&nd_render::py_dumps(undo))),
        ],
    )?;
    c.db.execute(
        "DELETE FROM character_log WHERE id IN (SELECT id FROM character_log WHERE character_id = ?1 ORDER BY id DESC LIMIT -1 OFFSET 200)",
        [pc_id],
    )
    .ok()?;
    Some(())
}

/// `_log_num`: a numeric change, with its undo
pub(super) fn log_num(c: &Ctx, pc: &Map<String, Value>, op: &str, label: &str, before: i64, after: i64) -> Option<()> {
    if before != after {
        char_log(c, pc, op, &format!("{label} {before} \u{2192} {after}"), &json!({"op": op, "value": before}))?;
    }
    Some(())
}

/// `POST /api/characters/{}/roll` (app/routers/characters.py `character_roll`): the sheet's two dice
/// engines — a N&D Stat + d10 (+ PP / MP boost) check, or the template system's success pool with a
/// spent track. Random numbers differ per side, so the parity test compares shapes and totals'
/// derivation, not the dice (as with /api/dice/roll).
pub(super) fn pc_roll(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let wid = pc.get("world_id")?.as_i64()?;
    let world = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", wid)?;
    let kind = match b.get("kind") {
        None | Some(Value::Null) => "stat",
        Some(Value::String(k)) => k.as_str(),
        Some(_) => "other",
    };
    if kind == "stat" {
        let (.., native) = pc_maxima(&c.db, &pc)?;
        if !native {
            return Some(detail400("This character's system rolls a dice pool, not Stat + d10"));
        }
        let stat = match b.get("stat") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => t.clone(),
            Some(Value::Bool(x)) => {
                if *x { "True".into() } else { "False".into() }
            }
            Some(Value::Number(n)) => py_num_repr(n)?,
            Some(_) => return None,
        }
        .to_lowercase();
        let pool = match stat.as_str() {
            "str" | "dex" | "bod" | "per" => "pp",
            "wil" | "int" | "cha" | "itu" => "mp",
            _ => return Some(detail400("Unknown stat")),
        };
        let stats = stat_values(&pc)?;
        let value = stats.iter().find(|(id, _)| *id == stat).map_or(0, |(_, v)| *v);
        let boost = body_int!(b, "boost").clamp(0, 2);
        let mode = match b.get("mode") {
            Some(Value::String(m)) if m == "adv" || m == "dis" => m.as_str(),
            _ => "normal",
        };
        let col = format!("{pool}_current");
        let have = col_int(&pc, &col);
        if boost > have {
            return Some(detail400(&format!("Not enough {} to spend {boost}", pool.to_uppercase())));
        }
        use rand::Rng;
        let mut rng = rand::thread_rng();
        let n = if mode == "normal" { 1 } else { 2 };
        let rolls: Vec<i64> = (0..n).map(|_| rng.gen_range(1..=10)).collect();
        let die = if mode == "adv" { *rolls.iter().max()? } else if mode == "dis" { *rolls.iter().min()? } else { rolls[0] };
        let total = value + die + boost;
        let (crit, fail) = (die == 10, die == 1);
        let label_stat = match stat.as_str() {
            "str" => "Strength", "dex" => "Dexterity", "bod" => "Body", "per" => "Perception",
            "wil" => "Willpower", "int" => "Intellect", "cha" => "Charisma", _ => "Intuition",
        };
        if boost > 0 {
            orm::update(&c.db, "player_characters", ids[0], &[(&col, Sql::Integer(have - boost))])?;
            char_log(c, &pc, "resource", &format!("{} {} \u{2192} {} (boosted a {} roll)", pool.to_uppercase(), have, have - boost, label_stat),
                &json!({"op": pool, "value": have}))?;
        }
        let term = if mode == "adv" { "2d10 keep higher" } else if mode == "dis" { "2d10 keep lower" } else { "1d10" };
        let mut parts = vec![
            json!({"term": term, "rolls": rolls, "sum": die}),
            json!({"term": format!("+{value} {}", stat.to_uppercase()), "sum": value}),
        ];
        if boost > 0 {
            parts.push(json!({"term": format!("+{boost} {}", pool.to_uppercase()), "sum": boost}));
        }
        let parts = Value::Array(parts);
        let notation = format!("{}+{value}{}", if mode == "adv" { "2d10kh1" } else if mode == "dis" { "2d10kl1" } else { "1d10" }, if boost > 0 { format!("+{boost}") } else { String::new() });
        let (logged, shared) = save_roll(c, &world, &notation, &parts, total, &format!("{label_stat} check \u{2014} {}", pc.get("name").and_then(|v| v.as_str()).unwrap_or("")))?;
        let (.., pp_max, mp_max, _) = pc_maxima(&c.db, &pc)?;
        let spent = if boost > 0 {
            json!({"pool": pool, "amount": boost, "current": have - boost, "max": if pool == "pp" { pp_max } else { mp_max }})
        } else {
            Value::Null
        };
        orm::touch(&c.db, wid)?;
        return json_response(&json!({"kind": "stat", "total": total, "die": die, "rolls": rolls, "mode": mode, "crit": crit,
            "fail": fail, "shared": shared, "notation": notation, "roll": logged, "spent": spent}));
    }
    if kind != "pool" {
        return Some(detail400("kind must be stat or pool"));
    }
    let tpl = crate::sheets::pc_template(&c.db, &pc).flatten();
    let dice_spec = match &tpl {
        Some(t) => match t.spec.get("dice") {
            Some(Value::Object(d)) if d.get("pools").and_then(|p| p.as_array()).is_some_and(|p| !p.is_empty()) => d.clone(),
            _ => return Some(detail400("This system has no dice-pool rules")),
        },
        None => return Some(detail400("This system has no dice-pool rules")),
    };
    let cf = crate::sheets::custom_fields(&pc)?;
    // pool_dice: the first pool with this id, its dice or its override's when the character's field matches
    let pool_id = match b.get("pool") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(Value::Number(n)) => py_num_repr(n)?,
        Some(Value::Bool(x)) => {
            if *x { "True".into() } else { "False".into() }
        }
        Some(_) => return None,
    };
    let pools = dice_spec.get("pools")?.as_array()?;
    let pool = pools.iter().filter_map(|p| p.as_object()).find(|p| p.get("id").and_then(|v| v.as_str()) == Some(pool_id.as_str()))?;
    let mut base = match pool.get("dice") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    }
    .max(1);
    if let Some(Value::Object(ov)) = pool.get("override") {
        let field = ov.get("field").and_then(|v| v.as_str()).unwrap_or("");
        let have = match cf.get(field) {
            None => String::new(),
            Some(v) => py_str_val(v)?,
        };
        let want = match ov.get("equals") {
            None => String::new(),
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) => py_num_repr(n)?,
            Some(Value::Bool(x)) => {
                if *x { "True".into() } else { "False".into() }
            }
            Some(_) => return None,
        };
        let head = have.split(" (").next().unwrap_or("");
        if nd_render::text::py_strip(head).to_lowercase() == want.to_lowercase() {
            base = match ov.get("dice") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => base,
                Some(Value::Number(n)) => n.as_i64()?,
                _ => return None,
            }
            .max(1);
        }
    }
    let label = pool.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let spend_spec = dice_spec.get("spend").filter(|v| !v.is_null());
    let spend = if spend_spec.is_some() { body_int!(b, "spend").clamp(0, 10) } else { 0 };
    let m0d = body_int!(b, "mod").clamp(-3, 3);
    let need = body_int!(b, "need").clamp(0, 6);
    let mut before = Map::new();
    let mut after = Map::new();
    let mut cf_new = cf.clone();
    if spend > 0 {
        let fid = spend_spec?.get("field").and_then(|v| v.as_str())?.to_string();
        let t = tpl.as_ref()?;
        let tracks = t.tracks(&cf, false)?;
        let have = match tracks.iter().find(|tr| tr.get("id").and_then(|v| v.as_str()) == Some(fid.as_str())) {
            None => 0,
            Some(tr) => match tr.get("current") {
                Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
                Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
                _ => return None,
            },
        };
        let slabel = spend_spec?.get("label").and_then(|v| v.as_str())?.to_string();
        if spend > have {
            return Some(detail400(&format!("Not enough {slabel} to spend {spend}")));
        }
        let cur_key = format!("{fid}_current");
        before.insert(cur_key.clone(), cf.get(&cur_key).cloned().unwrap_or(json!(have)));
        cf_new.insert(cur_key.clone(), json!(have - spend));
        after.insert(cur_key.clone(), json!(have - spend));
        if let Some(tally) = spend_spec?.get("tally").and_then(|v| v.as_str()) {
            let tally = tally.to_string();
            let spent_before = match cf.get(&tally) {
                None => 0,
                Some(v) => py_num_i(v, 0)?,
            };
            before.insert(tally.clone(), cf.get(&tally).cloned().unwrap_or(json!(spent_before)));
            cf_new.insert(tally.clone(), json!(spent_before + spend));
            after.insert(tally.clone(), json!(spent_before + spend));
            let into = spend_spec?.get("into").and_then(|v| v.as_str()).map(str::to_string);
            let every = match spend_spec?.get("every") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
                Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
                Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
                Some(_) => return None,
            };
            if let (Some(into), ev) = (into, every.max(0)) {
                if ev > 0 {
                    let fld = t.fields.iter().find(|f| f.get("id").and_then(|v| v.as_str()) == Some(into.as_str()))?.clone();
                    // top = max([int(_num(o, 0)) for o in options or []] or [3])
                    let mut nums: Vec<i64> = fld.get("options").and_then(|o| o.as_array()).map(|a| a.iter().map(|o| py_num_i(o, 0)).collect::<Option<Vec<_>>>()).unwrap_or(None).unwrap_or_default();
                    let top = nums.pop().map(|m| nums.into_iter().chain([m]).max()).unwrap_or(Some(3)).unwrap_or(3);
                    // cur = int(_num(cf.get(into), _num(fld.default_value, 0)))
                    let default = py_num_i(fld.get("default_value").unwrap_or(&Value::Null), 0)?;
                    let cur = match cf.get(&into) {
                        None => default,
                        Some(v) => py_num_i(v, default)?,
                    };
                    let want = top.min(cur.max((spent_before + spend).div_euclid(ev)));
                    if want != cur {
                        before.insert(into.clone(), cf.get(&into).cloned().unwrap_or(json!(cur.to_string())));
                        cf_new.insert(into.clone(), json!(want.to_string()));
                        after.insert(into.clone(), json!(want.to_string()));
                    }
                }
            }
        }
    }
    let per = match spend_spec {
        Some(sp) => match sp.get("per") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => 1,
            Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
            Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
            Some(_) => return None,
        },
        None => 0,
    };
    let dice_n = (base + spend * per + m0d).clamp(1, 20);
    let threshold = match dice_spec.get("threshold") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 6,
        Some(Value::Number(n)) => n.as_f64()?.trunc() as i64,
        Some(Value::String(t)) => match py_int_str(t) { PyIntStr::Ok(v) => v, _ => return None },
        Some(_) => return None,
    };
    let explode = match dice_spec.get("explode") {
        None => true,
        Some(v) => py_truthy(Some(v)),
    };
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let mut dice_out: Vec<Value> = vec![];
    let mut extra = 0i64;
    let mut pending = dice_n;
    while pending > 0 {
        pending -= 1;
        let v: i64 = rng.gen_range(1..=10);
        let extra_die = dice_out.len() as i64 >= dice_n;
        dice_out.push(json!({"v": v, "ok": v >= threshold, "extra": extra_die}));
        if explode && v == 10 && extra < 40 {
            extra += 1;
            pending += 1;
        }
    }
    let successes = dice_out.iter().filter(|d| d.get("ok").and_then(|o| o.as_bool()).unwrap_or(false)).count() as i64;
    let ok = if need > 0 { json!(successes >= need) } else { Value::Null };
    if !before.is_empty() {
        orm::update(&c.db, "player_characters", ids[0], &[("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf_new))))])?;
        char_log(c, &pc, "resource", &format!("{} \u{2212}{spend} (dice pool)", spend_spec?.get("label").and_then(|v| v.as_str()).unwrap_or("")),
            &json!({"op": "cf", "values": before}))?;
    }
    let parts = json!([{"term": if explode { format!("{dice_n}d10 pool (6+ succeeds, 10 explodes)") } else { format!("{dice_n}d10 pool") },
        "rolls": dice_out.iter().map(|d| d.get("v").cloned().unwrap_or(Value::Null)).collect::<Vec<_>>(), "sum": successes}]);
    let notation = format!("{dice_n}d10 \u{00b7} {threshold}+ \u{00b7} {successes} success{}", if successes != 1 { "es" } else { "" });
    let (logged, shared) = save_roll(c, &world, &notation, &parts, successes, &format!("{label} \u{2014} {}", pc.get("name").and_then(|v| v.as_str()).unwrap_or("")))?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({"kind": "pool", "dice": dice_out, "n": dice_n, "base": base, "spend": spend, "mod": m0d, "successes": successes,
        "need": need, "ok": ok, "shared": shared, "roll": logged, "fields": after, "label": label,
        "spend_label": spend_spec.and_then(|sp| sp.get("label").cloned()).unwrap_or(json!(""))}))
}

/// Python's str() of a JSON number (int: bare; float: repr) - None when the repr would differ
pub(super) fn py_num_repr(n: &serde_json::Number) -> Option<String> {
    if let Some(i) = n.as_i64() {
        return Some(i.to_string());
    }
    let f = n.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        Some(format!("{}", f as i64))
    } else {
        None
    }
}

/// Python's str() of a JSON value as pool_dice / the override read use it
pub(super) fn py_str_val(v: &Value) -> Option<String> {
    match v {
        Value::Null => Some("None".into()),
        Value::String(t) => Some(t.clone()),
        Value::Bool(x) => Some(if *x { "True".into() } else { "False".into() }),
        Value::Number(n) => py_num_repr(n),
        _ => None,
    }
}

/// `int(_num(v, default))` — float() failing reads the default; a value this
/// float() port cannot do exactly (underscores, inf) is None: decline
pub(super) fn py_num_i(v: &Value, default: i64) -> Option<i64> {
    match py_float(Some(v)) {
        Err(_) => None,
        Ok(None) => Some(default),
        Ok(Some(f)) if f.is_finite() && f.abs() < 9e15 => Some(f.trunc() as i64),
        Ok(Some(_)) => None,
    }
}

pub(super) fn detail400(msg: &str) -> Response<Body> {
    crate::ai_more::detail(StatusCode::BAD_REQUEST, msg.to_string())
}

/// `_roll_log` + dice._save_roll: into the shared dice log when this viewer may read the dice
/// section; (the roll's response dict or None, shared?)
pub(super) fn save_roll(c: &Ctx, world: &Map<String, Value>, notation: &str, breakdown: &Value, total: i64, label: &str) -> Option<(Value, bool)> {
    if !crate::pages::section_ok(&c.p, Some(world), "dice")? {
        return Some((Value::Null, false));
    }
    let wid = world.get("id")?.as_i64()?;
    let notation: String = notation.trim().chars().take(120).collect();
    // Python's ch.isprintable(): not a control and not a separator (a plain space stays)
    let label: String = label.chars().filter(|ch: &char| *ch == ' ' || (!ch.is_control() && !ch.is_whitespace())).collect::<String>().trim().to_string();
    let label: String = label.chars().take(80).collect();
    let user_name: Option<String> = c.db.query_row("SELECT display_name FROM users WHERE id = ?1", [c.p.user_id], |r| r.get(0)).ok()?;
    let user_name = user_name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
    let (stored, iso) = crate::writes::timestamps(std::time::SystemTime::now());
    c.db.execute("INSERT INTO main.dice_rolls (world_id, user_id, user_name, notation, label, breakdown, total, created_at, group_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![wid, c.p.user_id, user_name, notation, label, nd_render::py_dumps(breakdown), total, stored, crate::grp::new_row_group(&c.db, Some(wid))]).ok()?;
    let roll_id = c.db.last_insert_rowid();
    orm::signal(&c.db, wid, "dice")?;
    Some((json!({"id": roll_id, "user_name": user_name, "notation": notation, "label": label, "breakdown": breakdown,
        "total": total, "created_at": format!("{iso}Z")}), true))
}

pub(super) fn pc_hp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let action = b.get("action").cloned().unwrap_or(json!("set"));
    let val = body_int!(b, "value");
    let before = col_int(&pc, "current_hp");
    let (max_hp, ..) = pc_maxima(&c.db, &pc)?;
    let temp = col_int(&pc, "temp_hp");
    let mut set: Vec<(&str, Sql)> = vec![];
    let mut after = pc.clone();
    let cur = match action.as_str() {
        Some("delta") => (before + val).min(max_hp + temp).max(0),
        Some("temp") => {
            set.push(("temp_hp", Sql::Integer(val.max(0))));
            after.insert("temp_hp".into(), json!(val.max(0)));
            before
        }
        Some("max") => {
            set.push(("max_hp", Sql::Integer(val.max(0))));
            after.insert("max_hp".into(), json!(val.max(0)));
            let (new_max, ..) = pc_maxima(&c.db, &after)?;
            if new_max != 0 { before.min(new_max) } else { before }
        }
        _ => val.min(max_hp + temp).max(0),
    };
    if action.as_str() != Some("temp") {
        set.push(("current_hp", Sql::Integer(cur)));
        after.insert("current_hp".into(), json!(cur));
    }
    orm::update(&c.db, "player_characters", ids[0], &set)?;
    log_num(c, &pc, "hp", "HP", before, cur)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let (max_after, ..) = pc_maxima(&c.db, &after)?;
    let field = |k: &str| after.get(k).cloned().unwrap_or(Value::Null);
    let or0 = |k: &str| if after.get(k).is_none_or(|v| v.is_null()) { json!(0) } else { field(k) };
    json_response(&json!({
        "current_hp": field("current_hp"),
        "max_hp": max_after,
        "temp_hp": or0("temp_hp"),
        "death_success": or0("death_saves_success"),
        "death_failure": or0("death_saves_failure"),
        "secondary_current": field("secondary_resource_current"),
    }))
}

/// The Shock / PP / MP steppers: (column, log op, label, which maximum, whether "rest" restores half)
pub(super) fn pc_pool(c: &mut Ctx, id: i64, col: &str, op: &str, label: &str, which: usize, rest: bool, max_key: &str) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, id, true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, id)?;
    let action = b.get("action").cloned().unwrap_or(json!("set"));
    let val = body_int!(b, "value");
    let before = col_int(&pc, col);
    let m = pc_maxima(&c.db, &pc)?;
    let max = [m.0, m.1, m.2, m.3][which];
    let cur = match action.as_str() {
        Some("delta") => (before + val).min(max).max(0),
        Some("set") => val.min(max).max(0),
        Some("rest") if rest => (before + max.div_euclid(2)).min(max),
        _ => before,
    };
    orm::update(&c.db, "player_characters", id, &[(col, Sql::Integer(cur))])?;
    log_num(c, &pc, op, label, before, cur)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let mut out = Map::new();
    out.insert(col.into(), json!(cur));
    out.insert(max_key.into(), json!(max));
    json_response(&Value::Object(out))
}

pub(super) fn pc_shock(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    pc_pool(c, ids[0], "shock_current", "shock", "Shock", 1, false, "shock_max")
}

pub(super) fn pc_pp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    pc_pool(c, ids[0], "pp_current", "pp", "PP", 2, true, "pp_max")
}

pub(super) fn pc_mp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    pc_pool(c, ids[0], "mp_current", "mp", "MP", 3, true, "mp_max")
}

/// XP_THRESHOLDS[level] for a level in 1..=19
pub(crate) fn xp_threshold(level: i64) -> i64 {
    XP_THRESHOLDS[level.clamp(0, 19) as usize]
}

pub(super) const XP_THRESHOLDS: [i64; 20] = [0, 300, 900, 2700, 6500, 14000, 23000, 34000, 48000, 64000, 85000, 100000, 120000, 140000, 165000, 195000, 225000, 265000,
                                  305000, 355000];

pub(super) fn pc_xp(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let delta = body_int!(b, "delta");
    let level = pc.get("level")?.as_i64().filter(|l| *l >= 1)?;
    let before = col_int(&pc, "xp");
    let xp = (before + delta).max(0);
    orm::update(&c.db, "player_characters", ids[0], &[("xp", Sql::Integer(xp))])?;
    log_num(c, &pc, "xp", "XP", before, xp)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let lvl = level.min(20) as usize;
    let lo = XP_THRESHOLDS[lvl - 1];
    let hi = (lvl < 20).then(|| XP_THRESHOLDS[lvl]);
    let pct = match hi {
        Some(h) if h > lo => ((xp - lo).max(0) * 100 / (h - lo)).min(100),
        _ => 100,
    };
    json_response(&json!({"xp": xp, "xp_lo": lo, "xp_hi": hi, "xp_pct": pct}))
}

/// `clean_condition` for ASCII text (str.isprintable() beyond ASCII: Python's); None = Python's, Some("") = nothing usable
/// Python's str.isprintable(): everything but Cc, Cf, Cs, Co, Cn, Zl, Zp and Zs (a plain space IS
/// printable). The separator / format blocks are tabled; an unassigned codepoint (Cn, undetectable
/// without Unicode tables) passes — Python would drop it, and only a name made of those diverges.
pub(crate) fn py_printable(c: char) -> bool {
    if c.is_ascii() {
        return (' '..='~').contains(&c);
    }
    let u = c as u32;
    !(matches!(u,
        0x0080..=0x009F | 0x00A0 | 0x00AD | 0x0600..=0x0605 | 0x061C | 0x06DD | 0x070F | 0x08E2
        | 0x1680 | 0x180E | 0x2000..=0x200F | 0x2028..=0x202F | 0x205F..=0x206F | 0x3000
        | 0xFEFF | 0xFFF9..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0001 | 0xE0020..=0xE007F
    ))
}

pub(super) fn clean_condition(v: &Value) -> Option<String> {
    let Value::String(raw) = v else { return Some(String::new()) };
    let text: String = raw.chars().filter(|ch| py_printable(*ch)).collect();
    let joined = nd_render::text::py_split_join(&text);
    let cut: String = joined.chars().take(40).collect();
    Some(cut.trim_matches(|ch: char| crate::markup::py_space(ch)).to_string())
}

pub(crate) fn clean_conditions(seq: &Value) -> Option<Vec<String>> {
    let (mut out, mut seen): (Vec<String>, Vec<String>) = (vec![], vec![]);
    for raw in seq.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let cnd = clean_condition(raw)?;
        if !cnd.is_empty() && !seen.contains(&cnd.to_lowercase()) {
            seen.push(cnd.to_lowercase());
            out.push(cnd);
        }
    }
    out.truncate(12);
    Some(out)
}

pub(super) fn pc_conditions(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let raw = pc.get("conditions_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let current = match serde_json::from_str::<Value>(raw) {
        Ok(v) => clean_conditions(&v)?,
        Err(_) => return None, // json.loads' own idea of bad JSON: Python's
    };
    let action = b.get("action").cloned().unwrap_or(json!("toggle"));
    let new = match action.as_str() {
        Some("set") => {
            let Some(list) = b.get("conditions").filter(|v| v.is_array()) else {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "conditions must be a list"));
            };
            clean_conditions(list)?
        }
        Some(a @ ("add" | "remove" | "toggle")) => {
            let name = clean_condition(b.get("name").unwrap_or(&Value::Null))?;
            if name.is_empty() {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "name is required"));
            }
            let has = current.iter().any(|x| x.eq_ignore_ascii_case(&name));
            if a == "remove" || (a == "toggle" && has) {
                current.iter().filter(|x| !x.eq_ignore_ascii_case(&name)).cloned().collect()
            } else if has {
                current.clone()
            } else if current.len() >= 12 {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "A character can have at most 12 conditions"));
            } else {
                current.iter().cloned().chain([name]).collect()
            }
        }
        _ => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "action must be add, remove, toggle or set")),
    };
    if new != current {
        let gained = new.iter().filter(|x| !current.contains(x)).map(|x| format!("+{x}"));
        let lost = current.iter().filter(|x| !new.contains(x)).map(|x| format!("\u{2212}{x}"));
        let text = gained.chain(lost).collect::<Vec<_>>().join(", ");
        char_log(c, &pc, "condition", &text, &json!({"op": "conditions", "value": current}))?;
    }
    orm::update(&c.db, "player_characters", ids[0], &[("conditions_json", s(&nd_render::py_dumps(&json!(new))))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"conditions": new}))
}

/// `raw` without the whitespace outside string literals, with every non-ASCII char written as the lowercase `\uXXXX` (surrogate pairs) that
/// `ensure_ascii` writes: the form two spellings of the same JSON share
pub(super) fn json_skeleton(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let (mut in_str, mut esc) = (false, false);
    for ch in raw.chars() {
        if in_str {
            if esc {
                esc = false;
                out.push(ch);
            } else if ch == '\\' {
                esc = true;
                out.push(ch);
            } else {
                if ch == '"' {
                    in_str = false;
                }
                if (ch as u32) > 0x7f {
                    let mut b = [0u16; 2];
                    for u in ch.encode_utf16(&mut b) {
                        out.push_str(&format!("\\u{:04x}", u));
                    }
                } else {
                    out.push(ch);
                }
            }
        } else if ch == '"' {
            in_str = true;
            out.push(ch);
        } else if !matches!(ch, ' ' | '\t' | '\n' | '\r') {
            out.push(ch);
        }
    }
    out
}

/// A stored JSON column whose text Python's json.dumps would write again unchanged but for spacing and `\u` escaping (a browser posts it
/// compact; Python re-dumps whole columns on every write, so spacing never reaches a result). Numbers that serde would change (1.0, 1E5,
/// huge ints) still decline: those are Python's
pub(super) fn canonical_json(raw: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(raw).ok()?;
    (json_skeleton(&nd_render::py_dumps(&v)) == json_skeleton(raw)).then_some(v)
}

pub(super) fn pc_currency(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let raw = pc.get("currency_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let mut coins = if raw == "[]" { json!([]) } else { canonical_json(raw)? };
    // str(body.get("abbr") or "").strip().lower(): falsy values (null, false, 0, "", []) all become ""
    let key = match b.get("abbr") {
        None => String::new(),
        Some(v) if !py_truthy(Some(v)) => String::new(),
        Some(v) => match py_str_val(v) {
            Some(t) => strip(&t).to_lowercase(),
            None => return None,
        },
    };
    let text_of = |m: &Map<String, Value>, k: &str| -> Option<String> {
        match m.get(k) {
            None => Some(String::new()),
            Some(v) => py_str_val(v),
        }
    };
    let mut hit = None;
    for (i, coin) in coins.as_array()?.iter().enumerate() {
        let Some(m) = coin.as_object() else { continue };
        let (ab, lb) = (text_of(m, "abbr")?, text_of(m, "label")?);
        if !key.is_empty() && (ab.to_ascii_lowercase() == key || lb.to_ascii_lowercase() == key) {
            hit = Some((i, ab, lb));
            break;
        }
    }
    let Some((i, ab, lb)) = hit else {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such currency on this character"));
    };
    let coin = coins.as_array_mut()?.get_mut(i)?.as_object_mut()?;
    let before = py_num_i(coin.get("value").unwrap_or(&Value::Null), 0)?;
    let val = body_int!(b, "value");
    let after = if b.get("action").and_then(|v| v.as_str()) == Some("delta") { (before + val).max(0) } else { val.max(0) };
    coin.insert("value".into(), json!(after));
    orm::update(&c.db, "player_characters", ids[0], &[("currency_json", s(&nd_render::py_dumps(&coins)))])?;
    let name = if !ab.is_empty() { ab.clone() } else { lb.clone() };
    if after != before {
        let label = if name.is_empty() { "coins".to_string() } else { name.clone() };
        let undo_abbr = if name.is_empty() { Value::Null } else { json!(name) };
        char_log(c, &pc, "currency", &format!("{label} {before} \u{2192} {after}"), &json!({"op": "currency", "abbr": undo_abbr, "value": before}))?;
    }
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"abbr": if name.is_empty() { Value::Null } else { json!(name) }, "value": after}))
}

/// `gi(k, d)`: `int(data.get(k) or d)` (an int() Python reads its own way - signs, spaces, other digits - is Python's)
pub(super) fn form_int(f: &Form, k: &str, d: i64) -> Option<i64> {
    match f.get(k).filter(|v| !v.is_empty()) {
        None => Some(d),
        Some(v) => py_int(v),
    }
}

/// `gs(k, d)`: `str(data.get(k) or d).strip()`
pub(super) fn form_text(f: &Form, k: &str, d: &str) -> String {
    strip(f.get(k).filter(|v| !v.is_empty()).unwrap_or(d))
}

/// `_apply_form(pc, data, partial)`: the columns to write (`cur` = the stored row, empty for a new character)
pub fn apply_pc_form_pub(db: &Connection, f: &Form, cur: &Map<String, Value>, partial: bool) -> Option<Vec<(&'static str, Sql)>> {
    apply_pc_form(db, f, cur, partial)
}

pub(super) fn apply_pc_form(db: &Connection, f: &Form, cur: &Map<String, Value>, partial: bool) -> Option<Vec<(&'static str, Sql)>> {
    let has = |k: &str| !partial || f.has(k);
    let text_col = |k: &str| cur.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut cols: Vec<(&'static str, Sql)> = vec![];
    let mut name = text_col("name");
    for k in ["name", "player_name", "race", "char_class", "backstory", "notes"] {
        if has(k) {
            let v = form_text(f, k, "");
            if k == "name" {
                name = v;
            } else {
                cols.push((k, s(&v)));
            }
        }
    }
    cols.push(("name", s(if name.is_empty() { "Unnamed" } else { &name })));
    cols.push(("race_id", s(&form_text(f, "race_id", &text_col("race_id")))));
    cols.push(("profession_id", s(&form_text(f, "profession_id", &text_col("profession_id")))));
    if has("level") {
        cols.push(("level", Sql::Integer(form_int(f, "level", 1)?.clamp(1, 20))));
    }
    if has("xp") {
        cols.push(("xp", Sql::Integer(form_int(f, "xp", 0)?.max(0))));
    }
    let mut max_hp = col_int(cur, "max_hp");
    if has("max_hp") {
        max_hp = form_int(f, "max_hp", 0)?.max(0);
        cols.push(("max_hp", Sql::Integer(max_hp)));
    }
    let hp_given = has("current_hp") && !strip(f.get("current_hp").unwrap_or("")).is_empty();
    if hp_given {
        cols.push(("current_hp", Sql::Integer(form_int(f, "current_hp", max_hp)?)));
    }
    for k in ["shock_max", "shock_current", "pp_current", "mp_current"] {
        if has(k) {
            cols.push((k, Sql::Integer(form_int(f, k, 0)?.max(0))));
        }
    }
    for k in ["minor_edge", "major_edge"] {
        if has(k) {
            cols.push((k, s(&form_text(f, k, ""))));
        }
    }
    cols.push(("minor_edge_count", Sql::Integer(form_int(f, "minor_edge_count", col_int(cur, "minor_edge_count"))?.max(0))));
    cols.push(("major_edge_count", Sql::Integer(form_int(f, "major_edge_count", col_int(cur, "major_edge_count"))?.max(0))));
    let mut tpl = cur.get("sheet_template_id").and_then(|v| v.as_i64());
    if has("sheet_template_id") {
        tpl = match f.get("sheet_template_id").unwrap_or("") {
            "" => None,
            v if v.bytes().all(|b| b.is_ascii_digit()) && v.len() <= 15 => Some(v.parse().ok()?),
            v if v.is_ascii() => None,
            _ => return None, // str.isdigit() beyond ASCII: Python's
        };
        cols.push(("sheet_template_id", tpl.map_or(Sql::Null, Sql::Integer)));
    }
    for (k, empty) in [("custom_fields_json", "{}"), ("app_extra_json", "{}"), ("stats_json", "[]"), ("skills_json", "[]"), ("currency_json", "[]"),
                       ("equipment_json", "[]"), ("feats_json", "[]"), ("attacks_json", "[]"), ("cyberware_json", "[]"), ("conditions_json", "[]")] {
        if has(k) {
            let raw = f.get(k).filter(|v| !v.is_empty()).unwrap_or(empty);
            // json.loads decides: what it reads (bare NaN / Infinity included) is stored verbatim,
            // what it raises on becomes the default — never a decline
            if serde_json::from_str::<Value>(raw).is_err() {
                let python_ok = {
                    let stripped = raw.replace("NaN", "null").replace("Infinity", "null");
                    serde_json::from_str::<Value>(stripped.as_str()).is_ok()
                };
                if !python_ok {
                    cols.push((k, s(empty)));
                    continue;
                }
            }
            cols.push((k, s(raw)));
        }
    }
    if !partial && !hp_given {
        // pc_maxima of the new, unsaved character: its template relationship is not loaded yet, so a custom sheet counts as native here
        let mut m = Map::new();
        for (k, v) in &cols {
            if let Sql::Text(x) = v {
                m.insert(k.to_string(), json!(x));
            } else if let Sql::Integer(x) = v {
                m.insert(k.to_string(), json!(x));
            }
        }
        let stats = stat_values(&m)?;
        let native = !stats.is_empty() || tpl.filter(|t| *t != 0).is_none();
        let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
        let phys = if native { get("str") + get("dex") + get("bod") + get("per") } else { 0 };
        let _ = db;
        cols.push(("current_hp", Sql::Integer(if max_hp > 0 { max_hp } else if native { phys + 10 } else { 0 })));
    }
    cols.push(("updated_at", s(&orm::now_stamp())));
    Some(cols)
}

pub(super) fn pc_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "portrait")?;
    let world = c.world_id()?;
    let mut owner = Sql::Null;
    if !c.p.is_gm {
        let owned: i64 = c.db.query_row("SELECT COUNT(*) FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2", [world, c.p.user_id], |r| r.get(0)).ok()?;
        let limit = c.p.world.as_ref()?.get("max_characters_per_player").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1).max(1);
        if owned >= limit {
            return None; // the limit's 400: Python's
        }
        owner = Sql::Integer(c.p.user_id);
    }
    let mut cols = apply_pc_form(&c.db, &f, &Map::new(), false)?;
    cols.push(("world_id", Sql::Integer(world)));
    cols.push(("owner_user_id", owner));
    if let Some(p) = &pick {
        if let Some(url) = save_picture(c, p, "portraits", true)? {
            cols.push(("portrait_url", s(&url)));
        }
    }
    let id = orm::insert(&c.db, "player_characters", &cols)?;
    redirect(&format!("/characters/{id}"))
}

pub(super) fn pc_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (f, pick) = form_and_file(c, "portrait")?;
    let pc = managed_pc(c, ids[0])?;
    let mut cols = apply_pc_form(&c.db, &f, &pc, true)?;
    if let Some(p) = &pick {
        if let Some(url) = save_picture(c, p, "portraits", true)? {
            cols.push(("portrait_url", s(&url)));
        }
    }
    orm::update(&c.db, "player_characters", ids[0], &cols)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    redirect(&format!("/characters/{}", ids[0]))
}

pub(super) fn pc_owner(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0]) else {
        return Some(crate::idpages::refusal(404));
    };
    if !c.p.is_gm {
        return Some(crate::idpages::refusal(403));
    }
    let world = pc.get("world_id")?.as_i64()?;
    let raw = opt(&f, "owner_user_id", "");
    if !raw.is_ascii() {
        return None;
    }
    let want = strip(raw);
    let mut cols: Vec<(&str, Sql)> = vec![];
    if want.is_empty() {
        cols.push(("owner_user_id", Sql::Null));
    } else {
        if !want.bytes().all(|b| b.is_ascii_digit()) {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid player"));
        }
        let uid = py_int(&want).filter(|_| want.len() < 16)?; // beyond SQLite's integers Python's query raises (its 500)
        let Ok(target) = c.db.query_row::<(i64, Option<String>, Option<String>), _, _>("SELECT id, display_name, email FROM users WHERE id = ?1 AND is_gm = 0", [uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))) else {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Player not found"));
        };
        let member: i64 = c.db.query_row("SELECT COUNT(*) FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [world, uid], |r| r.get(0)).ok()?;
        if member == 0 {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "That player isn't invited to this world"));
        }
        let others: Vec<String> = {
            let mut st = c.db.prepare_cached("SELECT name FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 AND id != ?3 ORDER BY id").ok()?;
            let rows = st.query_map([world, uid, ids[0]], |r| r.get::<_, Option<String>>(0)).ok()?;
            let mut names = vec![];
            for r in rows {
                match r.ok()? { Some(n) => names.push(n), None => return None }
            }
            names
        };
        let limit = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", world)?.get("max_characters_per_player").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1).max(1);
        if others.len() as i64 >= limit {
            let who = match target.1.clone().filter(|v| !v.is_empty()) { Some(n) => n, None => target.2.clone()? };
            if limit <= 1 {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("{who} already owns \"{}\" in this world \u{2014} unassign that one first.", others[0])));
            }
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("{who} already owns {} characters in this world \u{2014} the limit is {limit}. Unassign one first, or raise the limit in the world's settings.", others.len())));
        }
        cols.push(("owner_user_id", Sql::Integer(target.0)));
        if pc.get("player_name").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            // `target.display_name or target.email`
            let who = match target.1.filter(|v| !v.is_empty()) {
                Some(n) => Some(n),
                None => target.2,
            };
            cols.push(("player_name", who.map_or(Sql::Null, |w| s(&w))));
        }
    }
    orm::update(&c.db, "player_characters", ids[0], &cols)?;
    redirect(&format!("/characters/{}", ids[0]))
}

pub(super) fn pc_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = managed_pc(c, ids[0])?;
    let world = pc.get("world_id")?.as_i64()?;
    drop_pc(c, ids[0], world)?;
    orm::touch(&c.db, world)?;
    redirect("/characters")
}

/// What character_delete and retire-to-NPC both do to the character: sheets unlinked, journal / prefs / log / shares / companions /
/// keepsakes dropped, `detach_pc` (party members, loot claims, calendar events), the row deleted
pub(super) fn drop_pc(c: &Ctx, id: i64, world: i64) -> Option<()> {
    // detach_pc first, read-only, so anything it would rewrite that serde cannot (non-canonical JSON) sends the whole request to Python
    let mut party_writes: Vec<(i64, Vec<(&str, Sql)>)> = vec![];
    let mut stmt = c.db.prepare_cached("SELECT id, member_pc_ids_json, loot_json FROM parties WHERE world_id = ?1").ok()?;
    let parties: Vec<(i64, Option<String>, Option<String>)> =
        stmt.query_map([world], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?.collect::<Result<_, _>>().ok()?;
    drop(stmt);
    for (pid, members, loot) in parties {
        let mut set: Vec<(&str, Sql)> = vec![];
        let members = members.filter(|m| !m.is_empty()).unwrap_or_else(|| "[]".into());
        let ids_in: Vec<i64> = match serde_json::from_str::<Value>(&members) {
            Ok(Value::Array(a)) => {
                if a.iter().any(|x| x.is_f64() || x.is_boolean()) {
                    return None; // isinstance(x, int) of bools / 1.0: Python's
                }
                a.iter().filter_map(|x| x.as_i64()).collect()
            }
            Ok(_) => vec![],
            Err(_) => return None,
        };
        if ids_in.contains(&id) {
            set.push(("member_pc_ids_json", s(&ints_json(&ids_in.into_iter().filter(|x| *x != id).collect::<Vec<_>>()))));
        }
        let loot = loot.filter(|l| !l.is_empty()).unwrap_or_else(|| "[]".into());
        if let Ok(mut lv) = serde_json::from_str::<Value>(&loot) {
            let mut changed = false;
            if let Value::Array(items) = &mut lv {
                for it in items.iter_mut() {
                    let Some(m) = it.as_object_mut() else { continue };
                    let claimed = match m.get("claimed_by") {
                        None | Some(Value::Null) => continue,
                        Some(Value::Array(a)) if !a.iter().any(|x| x.is_boolean()) => a.clone(),
                        _ => return None,
                    };
                    if claimed.iter().any(|x| x.as_i64() == Some(id) || x.as_f64() == Some(id as f64)) {
                        m.insert("claimed_by".into(), Value::Array(claimed.into_iter().filter(|x| x.as_f64() != Some(id as f64)).collect()));
                        changed = true;
                    }
                }
            }
            if changed {
                canonical_json(&loot)?;
                set.push(("loot_json", s(&nd_render::py_dumps(&lv))));
            }
        } else {
            return None; // bad JSON is no loot to Python, but serde also refuses some JSON json.loads takes: Python's
        }
        if !set.is_empty() {
            party_writes.push((pid, set));
        }
    }
    orm::bulk_update(&c.db, "character_sheets", &[("player_character_id", Sql::Null)], "player_character_id = ?", &[Sql::Integer(id)])?;
    for table in ["character_journal_entries", "character_prefs", "character_log", "character_shares", "character_companions", "character_keepsakes"] {
        c.db.execute(&format!("DELETE FROM {table} WHERE character_id = ?1"), [id]).ok()?;
    }
    for (pid, set) in party_writes {
        orm::update(&c.db, "parties", pid, &set)?;
    }
    orm::bulk_update(&c.db, "calendar_events", &[("character_id", Sql::Null)], "character_id = ?", &[Sql::Integer(id)])?;
    c.db.execute("DELETE FROM main.player_characters WHERE id = ?1", [id]).ok()?;
    Some(())
}

pub(super) fn pc_level_up(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let id = _ids[0];
    let pc = managed_pc(c, id)?;
    let level = pc.get("level")?.as_i64()?;
    let (.., native) = pc_maxima(&c.db, &pc)?;
    // _levelup_ready: every False is the same 400 (a level outside 1..19 whose index Python reads
    // its own way is still Python's — only 1..20 is answered here)
    if (1..20).contains(&level) && (!native || col_int(&pc, "xp") < XP_THRESHOLDS[level as usize]) {
        return Some(detail400(&format!("Not enough XP to reach level {} yet.", level + 1)));
    }
    if level >= 20 {
        return Some(detail400(&format!("Not enough XP to reach level {} yet.", level + 1)));
    }
    orm::update(&c.db, "player_characters", id, &[("level", Sql::Integer(level + 1))])?;
    log_num(c, &pc, "level", "Level", level, level + 1)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"level": level + 1, "name": pc.get("name").cloned().unwrap_or(Value::Null)}))
}

/// `str(item.get(k, ""))`: a missing key is "", anything present goes through Python's str() —
/// null is "None", numbers their spelling, containers their repr
pub(super) fn item_text(item: &Map<String, Value>, k: &str) -> Option<String> {
    match item.get(k) {
        None => Some(String::new()),
        Some(v) => py_str_val(v).or_else(|| match v {
            Value::Array(_) | Value::Object(_) => Some(crate::ai::py_repr(v)),
            _ => None,
        }),
    }
}

/// A character's JSON list column (`json.loads(col or "[]")`), when it is canonical `json.dumps` output (or empty)
pub(super) fn pc_list(pc: &Map<String, Value>, k: &str) -> Option<Vec<Value>> {
    let raw = pc.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match canonical_json(raw)? {
        Value::Array(a) => Some(a),
        _ => None,
    }
}

/// A JSON list index Python's `isinstance(index, int)` accepts (bools are ints there: Python's)
/// Python's `index = body.get("index")`: isinstance(index, int) — a bool counts as 0/1, a float or
/// text does not — then the range check; every failure is the same 400 {"detail": "Invalid index"}
pub(super) fn list_index(b: &Map<String, Value>, len: usize) -> Result<usize, Response<Body>> {
    let bad = crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid index");
    let i = match b.get("index") {
        Some(Value::Bool(x)) => *x as i64,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64().unwrap(),
        _ => return Err(bad),
    };
    if (0..len as i64).contains(&i) {
        Ok(i as usize)
    } else {
        Err(bad)
    }
}

pub(super) fn pc_feats(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], false) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let mut feats = pc_list(&pc, "feats_json")?;
    if let Some(r) = list_refusal(&b, &feats, "Feat name is required", false)? {
        return Some(r);
    }
    match b.get("action").cloned().unwrap_or(json!("add")).as_str() {
        Some("add") => {
            let item = match b.get("item") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(o)) => o.clone(),
                _ => return None,
            };
            let name = strip(&item_text(&item, "name")?);
            if name.is_empty() {
                return None;
            }
            let mut e = Map::new();
            e.insert("name".into(), json!(name));
            for k in ["type", "rank", "notes"] {
                e.insert(k.into(), json!(item_text(&item, k)?));
            }
            if let Some(v) = item.get("id").filter(|v| !v.is_null()) {
                e.insert("id".into(), v.clone());
            }
            feats.push(Value::Object(e));
        }
        Some("remove") => {
            let i = match list_index(&b, feats.len()) { Ok(i) => i, Err(r) => return Some(r) };
            feats.remove(i);
        }
        _ => return Some(detail400("Unknown action")),
    }
    let list = Value::Array(feats);
    orm::update(&c.db, "player_characters", ids[0], &[("feats_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"feats": list}))
}

/// A Python number that remembers whether it is an int or a float (they print differently)
#[derive(Clone, Copy)]
pub(super) enum PyNum {
    I(i64),
    F(f64),
}

impl PyNum {
    fn f(self) -> f64 {
        match self {
            PyNum::I(i) => i as f64,
            PyNum::F(f) => f,
        }
    }
    fn json(self) -> Value {
        match self {
            PyNum::I(i) => json!(i),
            PyNum::F(f) => json!(f),
        }
    }
    fn mul(self, o: PyNum) -> PyNum {
        match (self, o) {
            (PyNum::I(a), PyNum::I(b)) => PyNum::I(a * b),
            _ => PyNum::F(self.f() * o.f()),
        }
    }
    fn add(self, o: PyNum) -> PyNum {
        match (self, o) {
            (PyNum::I(a), PyNum::I(b)) => PyNum::I(a + b),
            _ => PyNum::F(self.f() + o.f()),
        }
    }
}

/// `_num(v, default)` = float(v), or the default whenever float() raises (None, a bool is 1.0/0.0,
/// numeric text, a list / dict); None only for what this float() cannot do exactly (underscore /
/// non-ASCII text, and infinities parse the same so they pass through)
pub(super) fn py_num(v: Option<&Value>, default: PyNum) -> Option<PyNum> {
    match v {
        None | Some(Value::Null) => Some(default),
        Some(Value::Number(n)) => Some(PyNum::F(n.as_f64()?)),
        Some(Value::Bool(x)) => Some(PyNum::F(if *x { 1.0 } else { 0.0 })),
        Some(Value::String(t)) => match py_float(Some(&Value::String(t.clone()))) {
            Err(_) => None,
            Ok(None) => Some(default),
            Ok(Some(f)) => Some(PyNum::F(f)),
        },
        Some(Value::Array(_)) | Some(Value::Object(_)) => Some(default),
    }
}

/// `char_extras.carry_info(db, pc)` for the equipment list `equipment`
pub(crate) fn carry_info(db: &Connection, pc: &Map<String, Value>, equipment: &[Value]) -> Option<Value> {
    // used += float(weight or 0) * float(1 if qty is None else qty); an item float() refuses is skipped
    let mut used = 0.0f64;
    for it in equipment {
        let Some(m) = it.as_object() else { continue };
        let w = if py_truthy(m.get("weight")) { py_float(m.get("weight")).ok()? } else { Some(0.0) };
        let q = match m.get("qty") {
            None | Some(Value::Null) => Some(1.0),
            v => py_float(v).ok()?,
        };
        if let (Some(w), Some(q)) = (w, q) {
            used += w * q;
        }
    }
    // {str(id): float(value or 0)}: one value float() refuses empties the whole table
    let raw = pc.get("stats_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let mut stats: Vec<(String, f64)> = vec![];
    match serde_json::from_str::<Value>(raw).or_else(|e| if crate::config::python_free() { Ok(Value::Null) } else { Err(e) }).ok()? {
        Value::Array(a) => {
            for x in a {
                let Some(o) = x.as_object() else { continue };
                let v = if py_truthy(o.get("value")) { py_float(o.get("value")).ok()? } else { Some(0.0) };
                let Some(v) = v else {
                    stats.clear();
                    break;
                };
                let Some(id) = o.get("id").and_then(|v| v.as_str()).map(str::to_string) else { continue }; // str() of another id is never "str" / "bod"
                stats.retain(|(k, _)| *k != id);
                stats.push((id, v));
            }
        }
        _ if crate::config::python_free() => {}
        _ => return None,
    }
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0.0, |(_, v)| *v);
    if !used.is_finite() || !(5.0 * (get("str") + get("bod"))).is_finite() {
        return None;
    }
    let auto = (5.0 * (get("str") + get("bod"))).trunc() as i64;
    let custom = pc_prefs(db, pc.get("id")?.as_i64()?)?.get("carry_limit").cloned();
    let custom = match custom {
        Some(Value::Bool(_)) => return None,
        Some(Value::Number(n)) if n.as_f64()? > 0.0 => Some(n.as_f64()?.trunc() as i64),
        _ => None,
    };
    let limit = custom.unwrap_or(auto);
    let rounded = py_round(used, 1)?;
    Some(json!({"used": rounded, "limit": limit, "default": custom.is_none(), "over": limit > 0 && used > limit as f64}))
}

/// `char_extras.prefs(db, pc_id)` (a stored value serde would read differently from json.loads: Python's)
pub(crate) fn pc_prefs(db: &Connection, pc_id: i64) -> Option<Map<String, Value>> {
    let raw: Option<Option<String>> = db.query_row("SELECT prefs_json FROM character_prefs WHERE character_id = ?1 LIMIT 1", [pc_id], |r| r.get(0)).ok();
    let raw = raw.flatten().filter(|s| !s.is_empty()).unwrap_or_else(|| "{}".into());
    match serde_json::from_str::<Value>(&raw) {
        Ok(Value::Object(o)) => Some(o),
        Ok(_) => Some(Map::new()),
        Err(_) => None,
    }
}

/// Python's 400s for a body json.loads cannot read ("Invalid JSON body") or that is not an object; Some(None) when it is an object,
/// None for a body serde cannot read that Python might (NaN, lone surrogates, a BOM, numbers out of range, deep nesting)
pub(super) fn json_body_refusal(body: &[u8]) -> Option<Option<Response<Body>>> {
    json_body_refusal_as(body, "Invalid JSON body", "JSON body must be an object")
}

/// `json_body_refusal` with a route's own two messages
pub(super) fn json_body_refusal_as(body: &[u8], invalid: &str, not_object: &str) -> Option<Option<Response<Body>>> {
    json_parse_refusal(body, invalid, Some(not_object))
}

/// The 400 for a body json.loads cannot read; with `not_object` also for a body that is not an object (None = any JSON will do)
pub(super) fn json_parse_refusal(body: &[u8], invalid: &str, not_object: Option<&str>) -> Option<Option<Response<Body>>> {
    let detail = crate::ai_more::detail;
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(_)) => Some(None),
        Ok(_) => Some(not_object.map(|m| detail(StatusCode::BAD_REQUEST, m))),
        Err(e) => {
            // json.loads(bytes) reads UTF-16 / 32 by a BOM or NUL bytes up front; anything else is UTF-8, and bytes that are not is its error
            let head = &body[..body.len().min(4)];
            let other_encoding = head.contains(&0) || [&b"\xef\xbb\xbf"[..], b"\xff\xfe", b"\xfe\xff"].iter().any(|b| body.starts_with(b));
            let Ok(text) = std::str::from_utf8(body) else {
                return if other_encoding { None } else { Some(Some(detail(StatusCode::BAD_REQUEST, invalid))) };
            };
            let why = e.to_string();
            if why.contains("out of range") || why.contains("recursion limit") {
                return None;
            }
            if text.contains("NaN") || text.contains("Infinity") || text.contains("\\u") || text.starts_with('\u{feff}') {
                return None;
            }
            Some(Some(detail(StatusCode::BAD_REQUEST, invalid)))
        }
    }
}

/// Python's refusals that come before a character quick-edit reads anything else: (when `body_first`, `_json_dict_raw`'s bad body,) no
/// such character (404), not the GM or its owner (403; Python does not check the world). None when it goes on - or for a body
/// serde cannot read that Python might (NaN, lone surrogates, other encodings), which the handler then declines.
pub(super) fn pc_gate(c: &Ctx, id: i64, body_first: bool) -> Option<Response<Body>> {
    let detail = crate::ai_more::detail;
    if body_first {
        if let Some(r) = json_body_refusal(c.body)? {
            return Some(r);
        }
    }
    let Some(pc) = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id) else {
        return Some(detail(StatusCode::NOT_FOUND, "Not Found"));
    };
    if !(c.p.is_gm || pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)) {
        return Some(detail(StatusCode::FORBIDDEN, "Forbidden"));
    }
    None
}

/// Python's refusal for a bad `index` (missing, not an int, out of range, or not an object when `need_obj`); None to decline on a
/// bool, which Python takes as an int
/// True when Python's index check would refuse: isinstance(index, int) — a bool counts as 0/1 —
/// in range, and (for qty / weight) pointing at a dict. Every failure is the same 400.
pub(super) fn bad_index(b: &Map<String, Value>, list: &[Value], need_obj: bool) -> Option<bool> {
    let i = match b.get("index") {
        Some(Value::Bool(x)) => *x as i64,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return Some(true),
    };
    Some(!(0..list.len() as i64).contains(&i) || (need_obj && !list[i as usize].is_object()))
}

/// The 400s of the equipment / feats lists (`name_msg` for an empty name to add; `qty` and `weight` only when `qty_actions`); Some(None)
/// when it goes on, None to decline
pub(super) fn list_refusal(b: &Map<String, Value>, list: &[Value], name_msg: &str, qty_actions: bool) -> Option<Option<Response<Body>>> {
    let refuse = |m: &str| Some(Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, m)));
    match b.get("action").cloned().unwrap_or(json!("add")).as_str() {
        Some("add") => {
            let empty = match b.get("item") {
                None | Some(Value::Null) => true,
                Some(Value::Object(o)) => match o.get("name") {
                    None => true,
                    Some(Value::String(s)) => strip(s).is_empty(),
                    _ => false,
                },
                Some(v) if !py_truthy(Some(v)) => true,
                _ => return None, // a truthy non-object: Python fails on it
            };
            if empty {
                return refuse(name_msg);
            }
        }
        Some("remove") => if bad_index(b, list, false)? { return refuse("Invalid index") },
        Some("qty" | "weight") if qty_actions => if bad_index(b, list, true)? { return refuse("Invalid index") },
        _ => return refuse("Unknown action"),
    }
    Some(None)
}

pub(super) fn pc_equipment(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], false) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    if let Some(r) = list_refusal(&b, &pc_list(&pc, "equipment_json")?, "Item name is required", true)? {
        return Some(r);
    }
    let before = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]").to_string();
    let mut eq = pc_list(&pc, "equipment_json")?;
    let action = b.get("action").cloned().unwrap_or(json!("add"));
    let mut added_name = None;
    match action.as_str() {
        Some("add") => {
            let item = match b.get("item") {
                None | Some(Value::Null) => Map::new(),
                Some(Value::Object(o)) if o.is_empty() => Map::new(),
                Some(Value::Object(o)) => o.clone(),
                _ => return None,
            };
            let raw_name = item_text(&item, "name")?;
            let name = strip(&raw_name);
            if name.is_empty() {
                return None;
            }
            let qty = py_num(item.get("qty"), PyNum::I(1))?;
            let qty = match qty {
                PyNum::I(i) => i,
                PyNum::F(f) if f.is_finite() && f.abs() < 1e15 => f.trunc() as i64,
                _ => return None,
            };
            let mut e = Map::new();
            e.insert("name".into(), json!(name));
            e.insert("qty".into(), json!(qty));
            e.insert("weight".into(), py_num(item.get("weight"), PyNum::I(0))?.json());
            e.insert("equipped".into(), json!(py_truthy(item.get("equipped"))));
            e.insert("notes".into(), json!(item_text(&item, "notes")?));
            for k in ["id", "category", "cost"] {
                if let Some(v) = item.get(k).filter(|v| !v.is_null()) {
                    e.insert(k.into(), v.clone());
                }
            }
            eq.push(Value::Object(e));
            added_name = Some(raw_name);
        }
        Some("remove") => {
            let i = match list_index(&b, eq.len()) { Ok(i) => i, Err(r) => return Some(r) };
            eq.remove(i);
        }
        Some(a @ ("qty" | "weight")) => {
            let i = match list_index(&b, eq.len()) { Ok(i) => i, Err(r) => return Some(r) };
            let it = match eq.get_mut(i).and_then(|v| v.as_object_mut()) {
                Some(m) => m,
                None => return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Invalid index")),
            };
            if a == "qty" {
                let q = match py_num(it.get("qty"), PyNum::I(1))? {
                    PyNum::I(v) => v,
                    PyNum::F(f) if f.is_finite() && f.abs() < 1e15 => f.trunc() as i64,
                    _ => return None,
                };
                let delta = body_int!(b, "delta");
                it.insert("qty".into(), json!((q + delta).min(9999).max(0)));
            } else {
                // max(0, min(9999, float)): the int bound itself when it wins or ties (min / max return their first argument then)
                let v = match py_num(b.get("value"), PyNum::I(0))? {
                    PyNum::I(_) => PyNum::I(0),
                    PyNum::F(f) => {
                        let m = if f >= 9999.0 { PyNum::I(9999) } else { PyNum::F(f) };
                        if m.f() <= 0.0 && !(m.f() > 0.0) { PyNum::I(0) } else { m }
                    }
                };
                it.insert("weight".into(), v.json());
            }
        }
        _ => return Some(detail400("Unknown action")),
    }
    let list = Value::Array(eq.clone());
    let after = nd_render::py_dumps(&list);
    orm::update(&c.db, "player_characters", ids[0], &[("equipment_json", s(&after))])?;
    if after != before {
        let what = match action.as_str() {
            Some("add") => format!("added {}", added_name.unwrap_or_default()),
            Some("remove") => "removed an item".into(),
            _ => "changed a quantity / weight".into(),
        };
        let undo = if before.chars().count() <= 20000 { json!({"op": "equipment", "value": before}) } else { json!({}) };
        char_log(c, &pc, "equipment", &format!("Equipment: {what}"), &undo)?;
    }
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let mut total = PyNum::I(0);
    for it in &eq {
        if let Some(m) = it.as_object() {
            total = total.add(py_num(m.get("weight"), PyNum::I(0))?.mul(py_num(m.get("qty"), PyNum::I(1))?));
        }
    }
    let carry = carry_info(&c.db, &pc, &eq)?;
    json_response(&json!({"equipment": list, "total_weight": total.json(), "carry": carry}))
}

pub(super) fn pc_carry_limit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if let Some(r) = pc_gate(c, ids[0], true) {
        return Some(r);
    }
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let val = body_int!(b, "value").clamp(0, 99999);
    let existing: Option<i64> = c.db.query_row("SELECT id FROM character_prefs WHERE character_id = ?1 LIMIT 1", [ids[0]], |r| r.get(0)).ok();
    let mut data = if existing.is_some() { pc_prefs(&c.db, ids[0])? } else { Map::new() };
    if val == 0 {
        data.remove("carry_limit");
    } else {
        data.insert("carry_limit".into(), json!(val));
    }
    let text = nd_render::py_dumps(&Value::Object(data));
    match existing {
        Some(pid) => {
            orm::update(&c.db, "character_prefs", pid, &[("prefs_json", s(&text))])?;
        }
        None => {
            orm::insert(&c.db, "character_prefs", &[("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(ids[0])),
                                                    ("prefs_json", s(&text))])?;
        }
    }
    let eq = pc_list(&pc, "equipment_json")?;
    json_response(&json!({"carry": carry_info(&c.db, &pc, &eq)?}))
}

/// Python's `bool(v)` for a JSON value
pub fn py_strip_pub(t: &str) -> String {
    strip(t)
}

pub fn py_truthy_pub(v: Option<&Value>) -> bool {
    py_truthy(v)
}

pub(super) fn py_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `_pc_to_npc_markdown(pc)`
pub(super) fn pc_npc_markdown(db: &Connection, pc: &Map<String, Value>) -> Option<String> {
    let txt = |k: &str| pc.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut parts: Vec<String> = vec![];
    let level = pc.get("level").and_then(|v| v.as_i64()).unwrap_or(0);
    let lvl = if level != 0 && pc_maxima(db, pc)?.4 { format!("Level {level}") } else { String::new() };
    let class_line = [txt("char_class"), txt("race"), lvl].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    if !class_line.is_empty() {
        parts.push(format!("*{class_line}*"));
    }
    let tagline = [txt("background"), txt("alignment")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    if !tagline.is_empty() {
        parts.push(tagline);
    }
    let appearance = [("Age", "age"), ("Height", "height"), ("Weight", "weight_app"), ("Eyes", "eyes"), ("Skin", "skin"), ("Hair", "hair")]
        .iter()
        .filter_map(|(label, k)| {
            let v = match pc.get(*k) {
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
                _ => return None,
            };
            Some(format!("{label}: {v}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    for (heading, text) in [("Appearance", appearance), ("Personality", txt("personality_traits")), ("Ideals", txt("ideals")), ("Bonds", txt("bonds")),
                            ("Flaws", txt("flaws")), ("Backstory", txt("backstory")), ("Notes", txt("notes"))] {
        if !text.is_empty() {
            parts.extend([String::new(), format!("## {heading}"), String::new(), text]);
        }
    }
    Some(strip(&parts.join("\n")))
}

pub(super) fn pc_retire(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
    let world = pc.get("world_id")?.as_i64()?;
    if Some(world) != c.world_id() {
        return None;
    }
    let player = pc.get("player_name").and_then(|v| v.as_str()).unwrap_or("");
    let portrait = pc.get("portrait_url").and_then(|v| v.as_str()).unwrap_or("");
    let eid = orm::insert(
        &c.db,
        "entities",
        &[
            ("world_id", Sql::Integer(world)),
            ("kind", s("character")),
            ("name", pc.get("name").and_then(|v| v.as_str()).map_or(Sql::Null, s)),
            ("summary", if player.is_empty() { Sql::Null } else { s(&format!("Formerly played by {player}.")) }),
            ("body", s(&pc_npc_markdown(&c.db, &pc)?)),
            ("image_url", if portrait.is_empty() { Sql::Null } else { s(portrait) }),
            ("visible_to_players", Sql::Integer(1)),
        ],
    )?;
    drop_pc(c, ids[0], world)?;
    orm::touch(&c.db, world)?;
    redirect(&format!("/entity/{eid}"))
}

pub(super) fn pc_portrait_from_url(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let job_id = b.get("job_id")?.as_i64()?;
    let url = strip(b.get("url")?.as_str()?);
    let pc = managed_pc(c, ids[0])?;
    let job = row(&c.db, "SELECT * FROM image_jobs WHERE id = ?1", job_id)?;
    if job.get("world_id") != pc.get("world_id") || !(c.p.is_gm || job.get("created_by_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id)) {
        return None;
    }
    let raw = job.get("result_urls_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let Ok(Value::Array(urls)) = serde_json::from_str::<Value>(raw) else { return None };
    if !urls.iter().any(|u| u.as_str() == Some(url.as_str())) {
        return None;
    }
    orm::update(&c.db, "player_characters", ids[0], &[("portrait_url", s(&url))])?;
    json_response(&json!({"ok": true}))
}

/// `_apply_sync_json(pc, data)`: the columns to write (`cur` = the stored row, empty for a new character)
pub(super) fn apply_pc_sync(b: &Map<String, Value>, cur: &Map<String, Value>) -> Option<Vec<(&'static str, Sql)>> {
    // gi: int(data.get(k, d)) for a JSON int (floats, text and bools are int()'s: Python's); None / missing = the default
    let gi = |k: &str, d: i64| -> Option<i64> {
        match b.get(k) {
            None | Some(Value::Null) => Some(d),
            Some(Value::Number(n)) => n.as_i64(),
            _ => None,
        }
    };
    let gs = |k: &str, d: &str| -> Option<String> {
        match b.get(k) {
            None | Some(Value::Null) => Some(strip(d)),
            Some(Value::String(v)) => Some(strip(v)),
            _ => None,
        }
    };
    let text_col = |k: &str| cur.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let int_col = |k: &str| cur.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0);
    let mut cols: Vec<(&'static str, Sql)> = vec![];
    for k in ["name", "player_name", "race", "char_class", "backstory", "notes"] {
        let v = gs(k, "")?;
        cols.push((k, s(if k == "name" && v.is_empty() { "Unnamed" } else { &v })));
    }
    cols.push(("race_id", s(&gs("race_id", &text_col("race_id"))?)));
    cols.push(("profession_id", s(&gs("profession_id", &text_col("profession_id"))?)));
    // the scalar loop has just set pc.level / pc.xp to str() text ("" when absent), so `pc.level or 1` / `pc.xp or 0` are 1 / 0 here
    cols.push(("level", Sql::Integer(gi("level", 1)?.clamp(1, 20))));
    cols.push(("xp", Sql::Integer(gi("xp", 0)?.max(0))));
    let max_hp = gi("max_hp", 0)?.max(0);
    cols.push(("max_hp", Sql::Integer(max_hp)));
    cols.push(("current_hp", Sql::Integer(gi("current_hp", max_hp)?)));
    for k in ["shock_max", "shock_current", "pp_current", "mp_current"] {
        cols.push((k, Sql::Integer(gi(k, 0)?.max(0))));
    }
    cols.push(("minor_edge", s(&gs("minor_edge", "")?)));
    cols.push(("major_edge", s(&gs("major_edge", "")?)));
    cols.push(("minor_edge_count", Sql::Integer(gi("minor_edge_count", int_col("minor_edge_count").unwrap_or(0))?.max(0))));
    cols.push(("major_edge_count", Sql::Integer(gi("major_edge_count", int_col("major_edge_count").unwrap_or(0))?.max(0))));
    cols.push((
        "sheet_template_id",
        match b.get("sheet_template_id") {
            None | Some(Value::Null) | Some(Value::Bool(false)) => Sql::Null,
            Some(Value::Number(n)) if n.as_i64() == Some(0) => Sql::Null,
            Some(Value::Number(n)) => Sql::Integer(n.as_i64()?),
            Some(Value::String(v)) if v.is_empty() => Sql::Null,
            _ => return None,
        },
    ));
    for k in ["custom_fields_json", "app_extra_json"] {
        let v = b.get(k).filter(|v| v.is_object()).cloned().unwrap_or(json!({}));
        cols.push((k, s(&nd_render::py_dumps(&v))));
    }
    for k in ["stats_json", "skills_json", "currency_json", "equipment_json", "feats_json", "attacks_json", "cyberware_json", "conditions_json"] {
        let v = b.get(k).filter(|v| v.is_array()).cloned().unwrap_or(json!([]));
        cols.push((k, s(&nd_render::py_dumps(&v))));
    }
    cols.push(("updated_at", s(&orm::now_stamp())));
    Some(cols)
}

/// `_pc_to_sync_dict(pc)` of the stored row
pub(crate) fn pc_sync_dict(pc: &Map<String, Value>) -> Option<Value> {
    let txt = |k: &str| json!(pc.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    let num = |k: &str| json!(pc.get(k).and_then(|v| v.as_i64()).unwrap_or(0));
    let mut d = Map::new();
    d.insert("id".into(), pc.get("id")?.clone());
    d.insert("world_id".into(), pc.get("world_id")?.clone());
    d.insert("updated_at".into(), py_isoformat_pub(pc.get("updated_at")));
    d.insert("portrait_url".into(), txt("portrait_url"));
    d.insert("sheet_template_id".into(), pc.get("sheet_template_id").cloned().unwrap_or(Value::Null));
    for k in ["name", "player_name", "race", "char_class", "backstory", "notes"] {
        d.insert(k.into(), txt(k));
    }
    d.insert("level".into(), json!(pc.get("level").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1)));
    d.insert("xp".into(), num("xp"));
    d.insert("race_id".into(), txt("race_id"));
    d.insert("profession_id".into(), txt("profession_id"));
    for k in ["max_hp", "current_hp", "shock_max", "shock_current", "pp_current", "mp_current", "minor_edge_count", "major_edge_count"] {
        d.insert(k.into(), num(k));
    }
    d.insert("minor_edge".into(), txt("minor_edge"));
    d.insert("major_edge".into(), txt("major_edge"));
    for (k, empty) in [("custom_fields_json", "{}"), ("app_extra_json", "{}"), ("stats_json", "[]"), ("skills_json", "[]"), ("currency_json", "[]"),
                       ("equipment_json", "[]"), ("feats_json", "[]"), ("attacks_json", "[]"), ("cyberware_json", "[]"), ("conditions_json", "[]")] {
        let raw = pc.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or(empty);
        d.insert(k.into(), serde_json::from_str(raw).ok()?);
    }
    Some(Value::Object(d))
}

/// `PUT /api/characters/<id>/sync`
pub(super) fn pc_sync_put(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let cols = apply_pc_sync(&b, &pc)?;
    orm::update(&c.db, "player_characters", ids[0], &cols)?;
    json_response(&pc_sync_dict(&row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?)?)
}

pub(super) fn pc_sync_create(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    if Some(ids[0]) != c.world_id() {
        return None; // another world's access check: Python's
    }
    if !c.p.is_gm {
        let owned: i64 = c.db.query_row("SELECT COUNT(*) FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2", [ids[0], c.p.user_id], |r| r.get(0)).ok()?;
        let limit = c.p.world.as_ref()?.get("max_characters_per_player").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1).max(1);
        if owned >= limit {
            return None;
        }
    }
    let mut cols = apply_pc_sync(&b, &Map::new())?;
    cols.push(("world_id", Sql::Integer(ids[0])));
    cols.push(("owner_user_id", Sql::Integer(c.p.user_id)));
    let id = orm::insert(&c.db, "player_characters", &cols)?;
    json_response(&pc_sync_dict(&row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?)?)
}
