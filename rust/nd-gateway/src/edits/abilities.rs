//! ability cards (characters.py `_ability_cards`, app/feat_use.py)
use super::*;

// ── ability cards (characters.py `_ability_cards`, app/feat_use.py) ──

/// `str(v)` of a JSON id / name: a string, an integer, or None ("None"); anything else (a float's repr...) is Python's
pub(super) fn py_str_key(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => Some("None".into()),
        Some(Value::String(t)) => Some(t.clone()),
        Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
        _ => None,
    }
}

/// `x or y`: the first truthy JSON value
pub(super) fn py_or<'a>(vals: &[Option<&'a Value>]) -> Option<&'a Value> {
    vals.iter().copied().flatten().find(|v| py_truthy(Some(v)))
}

/// `feat_use.parse_cost`
pub(super) fn feat_cost(desc: &str) -> Map<String, Value> {
    use std::sync::OnceLock;
    static RE: OnceLock<(regex::Regex, regex::Regex)> = OnceLock::new();
    let (cost, token) = RE.get_or_init(|| {
        (regex::Regex::new(r"(?i)\bCost:\s*([^\n]{0,80})").unwrap(), regex::Regex::new(r"(?i)(?:(\d+)\s*)?\b(PP|MP|Shock|Health|HP)\b").unwrap())
    });
    let text = desc.replace('*', "");
    let mut out = Map::new();
    let Some(m) = cost.captures(&text) else { return out };
    for t in token.captures_iter(&m[1]) {
        let key = match t[2].to_ascii_lowercase().as_str() {
            "pp" => "pp",
            "mp" => "mp",
            "shock" => "shock",
            _ => "hp",
        };
        let n: i64 = t.get(1).map_or(1, |d| d.as_str().parse().unwrap_or(i64::MAX / 4));
        let cur = out.get(key).and_then(|v| v.as_i64()).unwrap_or(0);
        out.insert(key.into(), json!(cur.saturating_add(n)));
    }
    for v in out.values_mut() {
        *v = json!(v.as_i64().unwrap_or(0).min(10));
    }
    out
}

/// `feat_use.parse_limit`
pub(super) fn feat_limit(desc: &str) -> Option<&'static str> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?i)\bonce\s+(?:per|a|each)\s+(rest|session|day|scene)\b").unwrap());
    let m = re.captures(desc)?;
    Some(if m[1].eq_ignore_ascii_case("session") { "session" } else { "rest" })
}

/// `feat_use.feat_key`
pub(super) fn feat_key(feat: &Map<String, Value>) -> Option<String> {
    let k = match py_or(&[feat.get("id"), feat.get("name")]) {
        None => String::new(),
        Some(v) => py_str_key(Some(v))?,
    };
    Some(k.to_lowercase())
}

/// `_ability_cards(db, pc)`; None when a feat holds a value Python would read through str() or a non-ASCII lower()
pub(super) fn ability_cards(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<Value>> {
    let look = nd_render::app::data().get("feat_lookup")?;
    let used = pc_prefs(&c.db, pc.get("id")?.as_i64()?)?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
    let used = used.as_object()?.clone();
    let mut cards = vec![];
    for (i, feat) in pc_list(pc, "feats_json")?.iter().enumerate() {
        let Some(feat) = feat.as_object() else { continue };
        let id = py_str_key(feat.get("id"))?;
        let name = py_str_key(Some(feat.get("name").unwrap_or(&json!(""))))?;
        let empty = json!({});
        let cat = look["by_id"].get(&id).or_else(|| look["by_name"].get(name.to_lowercase())).unwrap_or(&empty);
        let desc = match py_or(&[cat.get("description"), feat.get("notes")]) {
            None => String::new(),
            Some(Value::String(t)) => t.clone(),
            Some(_) => return None,
        };
        if desc.chars().any(|ch| ch.is_numeric() && !ch.is_ascii_digit()) {
            return None;
        }
        let desc = strip(&desc.replace("\n---", ""));
        let key = feat_key(feat)?;
        cards.push(json!({"index": i, "name": py_or(&[feat.get("name")]).cloned().unwrap_or(json!("Feat")),
            "type": py_or(&[feat.get("type"), cat.get("category")]).cloned().unwrap_or(json!("")),
            "rank": py_or(&[feat.get("rank"), cat.get("rank")]).cloned().unwrap_or(json!("")),
            "description": take_chars(&desc, 900), "cost": feat_cost(&desc), "limit": feat_limit(&desc), "used": used.get(&key).cloned().unwrap_or(Value::Null)}));
    }
    Some(cards)
}

/// `char_extras.set_prefs(db, pc, key=value)` (None removes the key)
pub(super) fn set_pc_pref(c: &Ctx, pc: &Map<String, Value>, key: &str, value: Option<Value>) -> Option<()> {
    set_pc_pref_db(&c.db, pc, key, value)
}

/// `char_extras.set_prefs(db, pc, key=value)` (None removes the key)
pub(crate) fn set_pc_pref_db(db: &Connection, pc: &Map<String, Value>, key: &str, value: Option<Value>) -> Option<()> {
    let pid = pc.get("id")?.as_i64()?;
    let existing: Option<i64> = db.query_row("SELECT id FROM character_prefs WHERE character_id = ?1 LIMIT 1", [pid], |r| r.get(0)).ok();
    let mut data = if existing.is_some() { pc_prefs(db, pid)? } else { Map::new() };
    match value {
        Some(v) => {
            data.insert(key.into(), v);
        }
        None => {
            data.remove(key);
        }
    }
    let text = nd_render::py_dumps(&Value::Object(data));
    match existing {
        Some(id) => {
            orm::update(db, "character_prefs", id, &[("prefs_json", s(&text))])?;
        }
        None => {
            orm::insert(db, "character_prefs", &[("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(pid)), ("prefs_json", s(&text))])?;
        }
    };
    Some(())
}

pub(super) fn pools(pc: &Map<String, Value>) -> Value {
    json!({"pp": col_int(pc, "pp_current"), "mp": col_int(pc, "mp_current"), "shock": col_int(pc, "shock_current"), "hp": col_int(pc, "current_hp")})
}

pub(super) fn pc_ability_use(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let index = match b.get("index") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return None, // a float, a bool (== an int in Python) or a miss: Python's
    };
    let cards = ability_cards(c, &pc)?;
    let card = cards.iter().find(|k| k["index"].as_i64() == Some(index))?.clone();
    if !card["used"].is_null() && py_truthy(Some(&card["used"])) {
        return None;
    }
    let card_name = card["name"].as_str()?.to_string();
    let cols = [("pp", "pp_current"), ("mp", "mp_current"), ("shock", "shock_current"), ("hp", "current_hp")];
    let mut spend = vec![];
    for (k, _) in cols {
        spend.push(body_int!(b, k).clamp(0, 10));
    }
    let mut before = Map::new();
    let mut set: Vec<(&str, Sql)> = vec![];
    for (i, (_, col)) in cols.iter().enumerate() {
        if spend[i] > 0 {
            let have = col_int(&pc, col);
            if spend[i] > have {
                return None;
            }
            before.insert(col.to_string(), json!(have));
            set.push((col, Sql::Integer(have - spend[i])));
        }
    }
    if !set.is_empty() {
        orm::update(&c.db, "player_characters", ids[0], &set)?;
    }
    let feats = pc_list(&pc, "feats_json")?;
    let key = feat_key(feats.get(index as usize)?.as_object()?)?;
    let limit = card["limit"].as_str();
    if let Some(l) = limit {
        let mut used = pc_prefs(&c.db, ids[0])?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
        used.as_object_mut()?.insert(key.clone(), json!(l));
        set_pc_pref(c, &pc, "feat_used", Some(used))?;
    }
    let label = |k: &str| if k == "hp" { "Health".to_string() } else { k.to_uppercase() };
    let paid: Vec<String> = cols.iter().enumerate().filter(|(i, _)| spend[*i] > 0).map(|(i, (k, _))| format!("{} {}", spend[i], label(k))).collect();
    let text = if paid.is_empty() { format!("Used {card_name}") } else { format!("Used {card_name} ({})", paid.join(", ")) };
    char_log(c, &pc, "ability", &text, &json!({"op": "cols", "values": before, "unuse": if limit.is_some() { json!(key) } else { Value::Null }}))?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
    json_response(&json!({"ok": true, "cards": ability_cards(c, &pc)?, "pools": pools(&pc)}))
}

pub(super) fn pc_ability_ready(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let feats = pc_list(&pc, "feats_json")?;
    let i = match b.get("index") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return None,
    };
    let feat = feats.get(usize::try_from(i).ok()?)?.as_object()?;
    let key = feat_key(feat)?;
    let mut used = pc_prefs(&c.db, ids[0])?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
    let used_map = used.as_object_mut()?;
    used_map.shift_remove(&key);
    let keep = if used_map.is_empty() { None } else { Some(used.clone()) };
    set_pc_pref(c, &pc, "feat_used", keep)?;
    json_response(&json!({"ok": true, "cards": ability_cards(c, &pc)?}))
}

// ── spending XP (app/advance.py, characters.py character_advance) ──

pub(super) const ADV_STATS: [(&str, &str); 8] = [("str", "Strength"), ("dex", "Dexterity"), ("bod", "Body"), ("per", "Perception"),
    ("wil", "Willpower"), ("int", "Intellect"), ("cha", "Charisma"), ("itu", "Intuition")];

/// `advance.rank_num`: the first digit of str(rank); a value read through repr, or another script's digit: Python's
pub(super) fn adv_rank(v: Option<&Value>) -> Option<i64> {
    let t = match py_or(&[v]) {
        None => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(Value::Number(n)) if n.is_i64() => n.to_string(),
        Some(_) => return None,
    };
    if t.chars().any(|ch| ch.is_numeric() && !ch.is_ascii_digit()) {
        return None;
    }
    Some(t.bytes().find(|b| b.is_ascii_digit()).map_or(0, |b| (b - b'0') as i64))
}

/// `advance.slug`
pub(super) fn adv_slug(v: Option<&Value>) -> Option<String> {
    let t = match py_or(&[v]) {
        None => String::new(),
        Some(Value::String(t)) => crate::textfold::ascii_fold(t),
        _ => return None,
    };
    let mut out = String::new();
    for ch in t.chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    Some(out.trim_matches('_').to_string())
}

/// `str(x or "").lower()` for an owned feat's id / name (ASCII only)
pub(super) fn adv_key(v: Option<&Value>) -> Option<String> {
    let t = match py_or(&[v]) {
        None => String::new(),
        Some(x) => py_str_key(Some(x))?,
    };
    Some(t.to_lowercase())
}

pub(super) fn adv_unlocked(ranks: &[i64]) -> i64 {
    let mut top = 1;
    while top < 3 && ranks.iter().filter(|r| **r == top).count() >= 2 {
        top += 1;
    }
    top
}

/// `advance.options(pc, catalog, earned, spent)`
pub(super) fn adv_options(c: &Ctx, pc: &Map<String, Value>) -> Option<Value> {
    let earned = pc.get("xp").and_then(|v| v.as_i64()).unwrap_or(0);
    let spent = match py_or(&[pc_prefs(&c.db, pc.get("id")?.as_i64()?)?.get("xp_spent")]) {
        None => 0,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        Some(_) => return None,
    };
    let mut stats: std::collections::HashMap<String, i64> = Default::default();
    for st in pc_list(pc, "stats_json")? {
        let Some(o) = st.as_object() else { continue };
        let v = match py_or(&[o.get("value")]) {
            None => 0,
            Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
            Some(_) => return None,
        };
        stats.insert(py_str_key(o.get("id"))?, v);
    }
    let owned = pc_list(pc, "feats_json")?;
    let mut ranks = vec![];
    let mut have: Vec<String> = vec![];
    for f in owned.iter().filter_map(|f| f.as_object()) {
        ranks.push(adv_rank(f.get("rank"))?);
        for k in [adv_key(f.get("id"))?, adv_key(f.get("name"))?] {
            if !k.is_empty() {
                have.push(k);
            }
        }
    }
    let available = (earned - spent).max(0);
    let top = adv_unlocked(&ranks);
    let race = match py_or(&[pc.get("race_id")]) {
        Some(v) => v.clone(),
        None => json!(adv_slug(pc.get("race"))?),
    };
    let prof = match py_or(&[pc.get("profession_id")]) {
        Some(v) => v.clone(),
        None => json!(adv_slug(pc.get("char_class"))?),
    };
    let get = |k: &str| stats.get(k).copied().unwrap_or(0);
    let (phys, ment) = (["str", "dex", "bod", "per"].iter().map(|k| get(k)).sum::<i64>(), ["wil", "int", "cha", "itu"].iter().map(|k| get(k)).sum::<i64>());
    let max_hp = pc.get("max_hp").and_then(|v| v.as_i64()).unwrap_or(0);
    let shock_max = pc.get("shock_max").and_then(|v| v.as_i64()).unwrap_or(0);
    let stat_rows: Vec<Value> = ADV_STATS
        .iter()
        .map(|(sid, label)| {
            let v = get(sid);
            let cost = (v + 1) * 2;
            let mut bits = vec![];
            if ["str", "dex", "bod", "per"].contains(sid) {
                bits.push(format!("PP {phys}\u{2192}{}", phys + 1));
                if max_hp <= 0 {
                    bits.push(format!("HP {}\u{2192}{}", phys + 10, phys + 11));
                }
            } else {
                bits.push(format!("MP {ment}\u{2192}{}", ment + 1));
                if shock_max <= 0 {
                    bits.push(format!("Shock {ment}\u{2192}{}", ment + 1));
                }
            }
            if *sid == "dex" || *sid == "itu" {
                let sp = get("dex") + get("itu");
                bits.push(format!("Speed {sp}\u{2192}{}", sp + 1));
            }
            json!({"id": sid, "label": label, "value": v, "cost": cost, "can": v < 10 && cost <= available, "effect": bits.join(", "), "left": (available - cost).max(0)})
        })
        .collect();
    let mut feats = vec![];
    for f in nd_render::app::data().get("advance_feats")?.as_array()? {
        let cat = f["category"].as_str()?;
        if cat == "Race" && f["race"] != race {
            continue;
        }
        if cat == "Profession" && f["profession"] != prof {
            continue;
        }
        if have.iter().any(|h| Some(h.as_str()) == f["idl"].as_str() || Some(h.as_str()) == f["namel"].as_str()) {
            continue;
        }
        let (rk, cost) = (f["rank"].as_i64()?, f["cost"].as_i64()?);
        let mut why = if rk <= top { String::new() } else { format!("Rank {rk} unlocks after you own two Rank {} feats", rk - 1) };
        if why.is_empty() && cost > available {
            why = format!("needs {} more XP", cost - available);
        }
        let hint = if rk < 3 && top == rk && ranks.iter().filter(|r| **r == rk).count() == 1 { format!("unlocks Rank {} feats", rk + 1) } else { String::new() };
        feats.push(json!({"id": f["id"], "name": f["name"], "category": cat, "rank": rk, "cost": cost, "description": f["description"],
                          "can": why.is_empty(), "why": why, "effect": hint, "left": (available - cost).max(0)}));
    }
    Some(json!({"earned": earned, "spent": spent, "available": available, "unlocked_rank": top, "stats": stat_rows, "feats": feats,
                "race": race, "profession": prof}))
}

pub(super) fn pc_advance(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    if !pc_maxima(&c.db, &pc)?.4 {
        return None;
    }
    let state = adv_options(c, &pc)?;
    let spent0 = state["spent"].as_i64()?;
    let available = state["available"].as_i64()?;
    let (spent, text) = match b.get("kind").and_then(|k| k.as_str()) {
        Some("spent") => {
            let xp = pc.get("xp").and_then(|v| v.as_i64()).unwrap_or(0);
            let value = body_int!(b, "value").min(xp).max(0);
            set_pc_pref(c, &pc, "xp_spent", (value != 0).then(|| json!(value)))?;
            let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
            return json_response(&adv_options(c, &pc)?);
        }
        Some("stat") => {
            let want = match b.get("stat") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(t)) => t.clone(),
                _ => return None,
            };
            let row_ = state["stats"].as_array()?.iter().find(|r| r["id"].as_str() == Some(want.as_str()))?;
            let (v, cost, label) = (row_["value"].as_i64()?, row_["cost"].as_i64()?, row_["label"].as_str()?.to_string());
            if v >= 10 || cost > available {
                return None;
            }
            let mut stats = pc_list(&pc, "stats_json")?;
            match stats.iter_mut().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(want.as_str()) && x.is_object()) {
                Some(entry) => {
                    entry.as_object_mut()?.insert("value".into(), json!(v + 1));
                }
                None => stats.push(json!({"id": want, "label": label, "abbr": want.to_uppercase(), "value": v + 1})),
            }
            orm::update(&c.db, "player_characters", ids[0], &[("stats_json", s(&nd_render::py_dumps(&Value::Array(stats))))])?;
            (spent0 + cost, format!("Bought {label} {v} \u{2192} {} for {cost} XP", v + 1))
        }
        Some("feat") => {
            let want = py_str_key(b.get("id"))?;
            let row_ = state["feats"].as_array()?.iter().find(|r| r["id"].as_str() == Some(want.as_str()))?.clone();
            if row_["can"] != json!(true) {
                return None;
            }
            let mut feats = pc_list(&pc, "feats_json")?;
            let rk = row_["rank"].as_i64()?;
            feats.push(json!({"name": row_["name"], "id": row_["id"], "type": row_["category"], "rank": format!("Rank {rk}"), "notes": ""}));
            orm::update(&c.db, "player_characters", ids[0], &[("feats_json", s(&nd_render::py_dumps(&Value::Array(feats))))])?;
            (spent0 + row_["cost"].as_i64()?, format!("Bought the {} feat {} (Rank {rk}) for {} XP", row_["category"].as_str()?, row_["name"].as_str()?, row_["cost"]))
        }
        _ => return None,
    };
    let txt = |k: &str| pc.get(k).and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let feats_before = txt("feats_json");
    let undo = if feats_before.chars().count() <= 30000 {
        json!({"op": "advance", "stats_json": txt("stats_json"), "feats_json": feats_before, "spent": spent0})
    } else {
        json!({})
    };
    set_pc_pref(c, &pc, "xp_spent", Some(json!(spent)))?;
    char_log(c, &pc, "advance", &text, &undo)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", ids[0])?;
    json_response(&adv_options(c, &pc)?)
}

// ── custom-sheet resource tracks (characters.py character_resource_async, app/sheet_systems.py) ──

/// `sheet_systems._num` for integers: Ok(Some(n)) / Ok(None) (nothing, or text that is no number); Err for a float (its repr) - Python's
pub(super) fn sheet_num(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(_)) => Ok(None),
        Some(Value::Number(n)) => n.as_i64().map(Some).ok_or(()),
        Some(Value::String(t)) => sheet_num_text(t),
        Some(_) => Err(()),
    }
}

pub(super) fn sheet_num_text(t: &str) -> Result<Option<i64>, ()> {
    let t = strip(t);
    if t.is_empty() {
        return Ok(None);
    }
    match py_int_text(&t) {
        Ok(n) => Ok(Some(n)),
        Err(PyErr::Value) if t.parse::<f64>().is_err() && t.is_ascii() => Ok(None),
        Err(_) => Err(()),
    }
}

pub fn sheet_num_pub(v: Option<&Value>) -> Result<Option<i64>, ()> {
    sheet_num(v)
}

pub fn sheet_num_text_pub(t: &str) -> Result<Option<i64>, ()> {
    sheet_num_text(t)
}

pub fn sheet_short_label_pub(label: &str) -> Option<String> {
    sheet_short_label(label)
}

/// `roster_field_groups(tpl)`: [(title, fields)] worth comparing across a party - a built-in system's own "roster", else the first
/// number / select fields (not bound, not XP) under "Sheet"
pub(crate) fn roster_field_groups(t: &crate::sheets::Tpl) -> Option<Vec<(String, Vec<&Map<String, Value>>)>> {
    let by_id = |id: &Value| t.fields.iter().find(|f| f.get("id").unwrap_or(&Value::Null) == id);
    let mut groups: Vec<(String, Vec<&Map<String, Value>>)> = vec![];
    if let Some(Value::Array(roster)) = t.spec.get("roster").filter(|r| py_truthy(Some(r))) {
        for g in roster {
            let g = g.as_array()?;
            let title = g.first()?.as_str()?.to_string();
            let picked: Vec<&Map<String, Value>> = g.get(1)?.as_array()?.iter().filter_map(|i| by_id(i)).collect();
            if !picked.is_empty() {
                groups.push((title, picked));
            }
        }
    } else if t.spec.get("roster").is_some_and(|r| py_truthy(Some(r))) {
        return None;
    } else {
        let binds = t.binds()?;
        let picked: Vec<&Map<String, Value>> = t.fields.iter().filter(|f| matches!(f.get("type").and_then(|v| v.as_str()), Some("number" | "select"))
            && !binds.iter().any(|(k, _)| f.get("id") == Some(&json!(k))) && !py_truthy(f.get("xp"))).take(10).collect();
        if !picked.is_empty() {
            groups.push(("Sheet".into(), picked));
        }
    }
    Some(groups)
}

/// `field_value_text(field, cf)` for a field that is not a resource track: its stored value (the default when unsaved), "" for a list
pub(crate) fn field_value_text(f: &Map<String, Value>, cf: &Map<String, Value>) -> Option<String> {
    if f.get("type").and_then(|v| v.as_str()) == Some("list") {
        return Some(String::new());
    }
    let id_key = match f.get("id") { Some(Value::String(i)) => Some(i.clone()), None | Some(Value::Null) => None, _ => return None };
    if f.get("type").and_then(|v| v.as_str()) == Some("resource") {
        // "cur / max" from the stored {id}_current / {id}_max, else the template's default pair ("5/5", a bare "3" -> 3 / 0)
        let dv = match f.get("default_value") {
            None | Some(Value::Null) => "0/0".to_string(),
            Some(Value::String(t)) => if t.is_empty() { "0/0".to_string() } else { t.clone() },
            Some(_) => return None, // dv.split("/") on a number: Python's AttributeError
        };
        // _num: an int when the value is one (or a whole float), else the float - with Python's str() forms
        let py_scalar_str = |v: &Value| -> Option<String> {
            match v {
                Value::Number(n) if n.as_i64().is_some() => Some(n.as_i64().unwrap().to_string()),
                Value::Number(n) => {
                    let x = n.as_f64()?;
                    if x.is_nan() || x.is_infinite() {
                        return None;
                    }
                    if x == x.trunc() && x.abs() < 9e15 {
                        Some((x.trunc() as i64).to_string())
                    } else if x.abs() >= 1e16 || (x != 0.0 && x.abs() < 1e-4) {
                        None // repr's exponent forms are Python's
                    } else {
                        Some(format!("{x}"))
                    }
                }
                Value::String(t) => {
                    let s = nd_render::text::py_strip(t);
                    if let Ok(i) = s.parse::<i64>() {
                        return Some(i.to_string());
                    }
                    match s.parse::<f64>() {
                        Ok(x) if !x.is_nan() && !x.is_infinite() => {
                            if x == x.trunc() && x.abs() < 9e15 {
                                Some((x.trunc() as i64).to_string())
                            } else if x.abs() >= 1e16 || (x != 0.0 && x.abs() < 1e-4) {
                                None
                            } else {
                                Some(format!("{x}"))
                            }
                        }
                        _ => None,
                    }
                }
                _ => None, // str() of a list / dict / bool: Python's
            }
        };
        let side = |suffix: &str| -> Option<Option<String>> {
            let key = format!("{}_{suffix}", id_key.as_deref().unwrap_or("None"));
            match cf.get(&key) {
                Some(v) => py_scalar_str(v).map(Some),
                None => Some(None),
            }
        };
        let parse_half = |t: &str| -> Option<i64> {
            let s = nd_render::text::py_strip(t);
            if let Ok(i) = s.parse::<i64>() {
                return Some(i);
            }
            let x: f64 = s.parse().ok()?;
            if x == x.trunc() && x.abs() < 9e15 { Some(x.trunc() as i64) } else { None }
        };
        let halves: Vec<&str> = dv.split('/').collect();
        let cur0 = parse_half(halves[0]).unwrap_or(0);
        let mx0 = if halves.len() > 1 { parse_half(halves[1]).unwrap_or(0) } else { 0 };
        let cur = match side("current")? {
            Some(t) => t,
            None => cur0.to_string(),
        };
        let mx = match side("max")? {
            Some(t) => t,
            None => mx0.to_string(),
        };
        let blank = |t: &str| nd_render::text::py_strip(t).is_empty();
        return Some(if blank(&cur) && blank(&mx) { String::new() } else { format!("{cur} / {mx}") });
    }
    let dv = match f.get("default_value") { v if !py_truthy(v) => json!(""), Some(v) => v.clone(), None => json!("") };
    let v = id_key.as_ref().and_then(|k| cf.get(k)).cloned().unwrap_or(dv);
    Some(match v {
        Value::Null => String::new(),
        Value::String(t) => strip(&t),
        Value::Number(n) if n.is_i64() => n.to_string(),
        Value::Bool(b) => if b { "True".into() } else { "False".into() },
        _ => return None, // str() of a float, a list: Python's
    })
}

/// `short_label`
pub(super) fn sheet_short_label(label: &str) -> Option<String> {
    if label.contains('\n') || label.chars().any(|ch| ('\x1c'..='\x1f').contains(&ch)) {
        return None;
    }
    let re = regex::Regex::new(r"\s*[(\[—–].*$").ok()?;
    let cut = strip(&re.replace(label, ""));
    Some(if cut.is_empty() { strip(label) } else { cut })
}

pub(super) fn pc_resource(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    let pc = managed_pc(c, ids[0])?;
    let tid = pc.get("sheet_template_id").and_then(|v| v.as_i64()).filter(|t| *t != 0)?;
    let tpl = row(&c.db, "SELECT * FROM sheet_templates WHERE id = ?1", tid)?;
    if tpl.get("sheet_mode").and_then(|v| v.as_str()) != Some("custom") {
        return None;
    }
    let fields = match serde_json::from_str::<Value>(tpl.get("fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a,
        Ok(_) => vec![],
        Err(_) => return None,
    };
    let raw_cf = pc.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}").to_string();
    let mut cf = match canonical_json(&raw_cf) {
        Some(Value::Object(o)) => o,
        Some(_) => Map::new(),
        None => return None,
    };
    let fid = match py_or(&[b.get("field_id")]) {
        None => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return None,
    };
    let field = fields.iter().filter_map(|f| f.as_object()).find(|f| {
        f.get("type").and_then(|t| t.as_str()) == Some("resource") && py_truthy(f.get("id")) && f.get("id").and_then(|i| i.as_str()) == Some(fid.as_str())
    })?;
    // an earlier resource field with a non-string id would still be read by Python: only plain templates are ported
    if fields.iter().filter_map(|f| f.as_object()).any(|f| f.get("type").and_then(|t| t.as_str()) == Some("resource") && py_truthy(f.get("id")) && !f["id"].is_string()) {
        return None;
    }
    let dv = match py_or(&[field.get("default_value")]) {
        None => "0/0".to_string(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return None,
    };
    let mut halves = dv.split('/');
    let dcur = sheet_num_text(halves.next().unwrap_or("")).ok()?.unwrap_or(0);
    let dmax = if dv.contains('/') { sheet_num_text(halves.next().unwrap_or("")).ok()?.unwrap_or(0) } else { 0 };
    let cur = sheet_num(cf.get(&format!("{fid}_current"))).ok()?.unwrap_or(dcur);
    let mx = sheet_num(cf.get(&format!("{fid}_max"))).ok()?.unwrap_or(dmax);
    let label_src = match py_or(&[field.get("label")]) {
        Some(Value::String(t)) => t.clone(),
        Some(_) => String::new(),
        None => fid.clone(),
    };
    let label = sheet_short_label(&label_src)?;
    let val = body_int!(b, "value");
    let delta = b.get("action").map_or(false, |a| a.as_str() == Some("delta"));
    if !delta && b.get("action").is_some_and(|a| !a.is_string()) {
        return None;
    }
    let mut new = if delta { (cur + val).max(0) } else { val.max(0) };
    if mx != 0 {
        new = new.min(mx);
    }
    if new != cur {
        let prev = cf.get(&format!("{fid}_current")).cloned().unwrap_or(json!(cur));
        let mut values = Map::new();
        values.insert(format!("{fid}_current"), prev);
        char_log(c, &pc, "resource", &format!("{label} {cur} \u{2192} {new}"), &json!({"op": "cf", "values": values}))?;
    }
    cf.insert(format!("{fid}_current"), json!(new));
    orm::update(&c.db, "player_characters", ids[0], &[("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf))))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"field_id": fid, "current": new, "max": mx}))
}
