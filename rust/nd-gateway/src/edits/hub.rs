//! the character hub's turn controls (app/routers/character_hub.py, app/combat_turns.py)
use super::*;

// ── the character hub's turn controls (app/routers/character_hub.py, app/combat_turns.py) ──

/// `combat_turns._init` / `_tie`: int(v or 0), 0 when int() refuses; None for text int() reads its own way
pub(super) fn turn_num(v: Option<&Value>) -> Option<i64> {
    Some(match v {
        None | Some(Value::Null) => 0,
        Some(Value::Bool(b)) => *b as i64,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e15 {
                    return None;
                }
                f.trunc() as i64
            }
        },
        Some(Value::String(t)) => match py_int_text(t) {
            Ok(i) => i,
            Err(PyErr::Value) => 0,
            Err(_) => return None,
        },
        Some(_) => 0,
    })
}

/// `combat_ai_tactics`' roster for the model: (the user message, the ruleset's label, fluid initiative); None for an encounter whose
/// combatants this port would describe differently (odd types: Python's)
pub(crate) fn combat_ai_roster(cs: Map<String, Value>) -> Option<(Vec<String>, String, String, bool)> {
    let f = Fight::load(cs)?;
    let hp_label = f.rules["hp_label"].as_str()?.to_string();
    let label = f.rules["label"].as_str()?.to_string();
    let simple = |v: &Value| match v { Value::String(s) => Some(s.clone()), Value::Number(n) if n.is_i64() => Some(n.to_string()), Value::Null => Some("None".into()),
        Value::Bool(b) => Some(if *b { "True".into() } else { "False".into() }), _ => None };
    let get_or = |c: &Value, k: &str, d: &str| -> Option<String> { match c.get(k) { None => Some(d.to_string()), Some(v) => simple(v) } };
    let active = f.current()?.map(|i| f.combatants[i].get("id").cloned().unwrap_or(Value::Null));
    let acted = f.acted();
    let mut roster = vec![];
    for c in f.combatants.iter().take(20) {
        let side = if c.get("source").and_then(|v| v.as_str()) == Some("pc") { "PLAYER CHARACTER" } else { "NPC/monster" };
        let mut bits = vec![format!("{hp_label} {}/{}", get_or(c, "hp", "?")?, get_or(c, "max_hp", "?")?)];
        if py_truthy(c.get("temp_hp")) {
            bits.push(format!("temp {}", simple(&c["temp_hp"])?));
        }
        if py_truthy(c.get("max_shock")) {
            bits.push(format!("Shock {}/{}", get_or(c, "shock", "0")?, simple(&c["max_shock"])?));
        }
        match c.get("res") {
            v if !py_truthy(v) => {}
            Some(Value::Object(res)) => {
                for (rid, r) in res {
                    if let Value::Object(r) = r {
                        let rl = match r.get("label") { v if !py_truthy(v) => rid.clone(), Some(v) => simple(v)?, None => rid.clone() };
                        let num = |k: &str| match r.get(k) { None => Some("0".to_string()), Some(v) => simple(v) };
                        bits.push(format!("{rl} {}/{}", num("cur")?, num("max")?));
                    }
                }
            }
            _ => return None,
        }
        if py_truthy(c.get("armor")) {
            bits.push(format!("armor {}", simple(&c["armor"])?));
        }
        let mut conds: Vec<(String, i64)> = vec![];
        match c.get("conditions") {
            v if !py_truthy(v) => {}
            Some(Value::Array(a)) => {
                for x in a {
                    let Value::String(x) = x else { return None };
                    match conds.iter_mut().find(|(k, _)| k == x) { Some(e) => e.1 += 1, None => conds.push((x.clone(), 1)) }
                }
            }
            _ => return None,
        }
        if !conds.is_empty() {
            bits.push(format!("conditions: {}", conds.iter().map(|(k, v)| if *v > 1 { format!("{k} x{v}") } else { k.clone() }).collect::<Vec<_>>().join(", ")));
        }
        if f.out(c)? {
            bits.push("OUT (cannot act)".into());
        }
        let id = c.get("id").cloned().unwrap_or(Value::Null);
        if active.as_ref() == Some(&id) {
            bits.push("ACTING NOW".into());
        } else if f.fluid && id.as_str().is_some_and(|i| acted.iter().any(|a| a == i)) {
            bits.push("already acted this round".into());
        }
        if !f.fluid {
            bits.push(format!("initiative {}", get_or(c, "initiative", "0")?));
        }
        if py_truthy(c.get("notes")) {
            bits.push(format!("GM note: {}", simple(&c["notes"])?.chars().take(120).collect::<String>()));
        }
        roster.push(format!("- {} [{side}]: {}", get_or(c, "name", "?")?, bits.join("; ")));
    }
    let name = match f.cs.get("name") { Some(v) => simple(v)?, None => "None".into() };
    let round = match f.cs.get("round_num") { Some(v) => simple(v)?, None => "None".into() };
    let header = format!("Fight: {name}\nRound {round}\n");
    Some((roster, header, label, f.fluid))
}

/// An encounter as the turn helpers read it
pub(crate) struct Fight {
    pub(super) cs: Map<String, Value>,
    pub(super) combatants: Vec<Value>,
    pub(super) rules: Value,
    pub(super) turn: Map<String, Value>,
    pub(super) fluid: bool,
}

impl Fight {
    pub(super) fn load(cs: Map<String, Value>) -> Option<Fight> {
        let combatants: Vec<Value> = match serde_json::from_str::<Value>(cs.get("combatants_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
            Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_object()).collect(),
            Ok(_) => vec![],
            Err(_) => return None,
        };
        let raw = match serde_json::from_str::<Value>(cs.get("turn_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}")) {
            Ok(Value::Object(o)) => o,
            Ok(_) | Err(_) => Map::new(),
        };
        let s_or_null = |k: &str| raw.get(k).filter(|v| v.is_string()).cloned().unwrap_or(Value::Null);
        let acted: Vec<Value> = raw.get("acted").and_then(|a| a.as_array()).map(|a| a.iter().filter(|x| x.is_string()).cloned().collect()).unwrap_or_default();
        let mode = match raw.get("mode").and_then(|m| m.as_str()) { Some(m @ ("initiative" | "fluid")) => m, _ => "" };
        let mut turn = Map::new();
        turn.insert("active_id".into(), s_or_null("active_id"));
        turn.insert("acted".into(), Value::Array(acted));
        turn.insert("picker".into(), s_or_null("picker"));
        turn.insert("mode".into(), json!(mode));
        let all = nd_render::app::data().get("combat_rulesets")?;
        let rules = all.get(cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or("")).unwrap_or(&all["generic"]).clone();
        let fluid = match mode { "fluid" => true, "initiative" => false, _ => rules["fluid"].as_bool()? };
        Some(Fight { cs, combatants, rules, turn, fluid })
    }

    pub(super) fn order(&self) -> Option<Vec<usize>> {
        let mut keys = vec![];
        for (i, c) in self.combatants.iter().enumerate() {
            keys.push((-turn_num(c.get("initiative"))?, -turn_num(c.get("tiebreak"))?, i));
        }
        keys.sort();
        Some(keys.into_iter().map(|k| k.2).collect())
    }

    pub(super) fn active_idx(&self) -> i64 {
        self.cs.get("active_idx").and_then(|v| v.as_i64()).unwrap_or(0)
    }

    pub(super) fn round(&self) -> i64 {
        self.cs.get("round_num").and_then(|v| v.as_i64()).filter(|r| *r != 0).unwrap_or(1)
    }

    /// `current_index`
    pub(super) fn current(&self) -> Option<Option<usize>> {
        if self.combatants.is_empty() {
            return Some(None);
        }
        if self.fluid {
            let aid = self.turn["active_id"].as_str();
            return Some(aid.and_then(|a| self.combatants.iter().position(|c| c.get("id").and_then(|i| i.as_str()) == Some(a))));
        }
        let n = self.combatants.len() as i64;
        Some(Some(self.order()?[self.active_idx().rem_euclid(n) as usize]))
    }

    pub(super) fn find_pc(&self, pc_id: i64) -> Option<usize> {
        self.combatants.iter().position(|c| c.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id) && !c.get("pc_id").is_some_and(|v| v.is_f64()))
    }

    pub(super) fn out(&self, c: &Value) -> Option<bool> {
        combat_is_out(c, &self.rules)
    }

    pub(super) fn acted(&self) -> Vec<String> {
        self.turn["acted"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default()
    }

    /// `advance`: (new round, new active_idx); the turn state is updated in place
    pub(super) fn advance(&mut self) -> Option<(i64, i64)> {
        let mut round = self.round();
        if self.fluid {
            let who = self.turn["active_id"].as_str().map(str::to_string);
            let mut acted = self.acted();
            if let Some(w) = &who {
                if !acted.contains(w) {
                    acted.push(w.clone());
                }
            }
            let mut all = true;
            for c in &self.combatants {
                if !self.out(c)? {
                    let id = c.get("id");
                    if !acted.iter().any(|a| id.and_then(|i| i.as_str()) == Some(a.as_str())) {
                        all = false;
                    }
                }
            }
            if all {
                acted.clear();
                round += 1;
            }
            let picker = match who { Some(w) => json!(w), None => self.turn["picker"].clone() };
            self.turn.insert("acted".into(), json!(acted));
            self.turn.insert("picker".into(), picker);
            self.turn.insert("active_id".into(), Value::Null);
            return Some((round, self.active_idx()));
        }
        if self.combatants.is_empty() {
            return Some((round + 1, self.active_idx()));
        }
        let order = self.order()?;
        let n = self.combatants.len() as i64;
        let mut nxt = self.active_idx() + 1;
        let mut found = false;
        for _ in 0..=n {
            if nxt >= n {
                nxt = 0;
                round += 1;
            }
            if !self.out(&self.combatants[order[nxt as usize]])? {
                found = true;
                break;
            }
            nxt += 1;
        }
        if !found {
            nxt = 0;
        }
        Some((round, nxt))
    }

    pub(super) fn turn_json(&self) -> String {
        nd_render::py_dumps(&json!({"active_id": self.turn["active_id"], "acted": self.turn["acted"], "picker": self.turn["picker"], "mode": self.turn["mode"]}))
    }
}

/// `str(c.get("name") or "")[:60]`
pub(super) fn short_name(c: &Value) -> Option<String> {
    Some(take_chars(&cs_text(c.get("name"), "").ok()?, 60))
}

/// `_combat_now(db, pc)` for the encounter `f` holding the character at `mine`
pub(crate) fn hub_combat_now(f: &Fight, pc_id: i64, mine: usize) -> Option<Value> {
    let me = &f.combatants[mine];
    let my_init = turn_num(me.get("initiative"))?;
    let mut out = Map::new();
    out.insert("round".into(), json!(f.round()));
    out.insert("fluid".into(), json!(f.fluid));
    out.insert("next_is_me".into(), json!(false));
    out.insert("my_initiative".into(), json!(my_init));
    out.insert("can_roll_initiative".into(), json!(!f.fluid && my_init == 0));
    out.insert("name".into(), Value::Null);
    out.insert("choose".into(), json!([]));
    let is_me = |c: &Value| c.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id);
    let is_pc = |c: &Value| c.get("source").and_then(|v| v.as_str()) == Some("pc");
    if f.fluid {
        let cur = f.current()?.map(|i| &f.combatants[i]);
        let picker = f.turn["picker"].as_str();
        if let Some(cur) = cur {
            let turn = if is_me(cur) { "me" } else if is_pc(cur) { "pc" } else { "enemy" };
            out.insert("turn".into(), json!(turn));
            out.insert("name".into(), if turn == "pc" { json!(short_name(cur)?) } else { Value::Null });
        } else if picker.is_some() && picker == me.get("id").and_then(|i| i.as_str()) {
            out.insert("turn".into(), json!("choose"));
            let acted = f.acted();
            let mut choose = vec![];
            for c in &f.combatants {
                let id = c.get("id").and_then(|i| i.as_str());
                if is_pc(c) && c.get("visible") != Some(&Value::Bool(false)) && !id.is_some_and(|i| acted.iter().any(|a| a == i))
                    && c.get("id") != me.get("id") && !f.out(c)? {
                    if c.get("visible").is_some_and(|v| !py_truthy(Some(v))) {
                        continue;
                    }
                    choose.push(json!({"id": c.get("id"), "name": short_name(c)?}));
                }
            }
            out.insert("choose".into(), json!(choose));
        } else {
            let pk = f.combatants.iter().find(|c| picker.is_some() && c.get("id").and_then(|i| i.as_str()) == picker);
            out.insert("turn".into(), json!("choosing"));
            out.insert("name".into(), match pk { Some(p) if is_pc(p) => json!(short_name(p)?), _ => Value::Null });
        }
        return Some(Value::Object(out));
    }
    let order = f.order()?;
    let n = f.combatants.len() as i64;
    let pos = f.active_idx().rem_euclid(n);
    let cur = &f.combatants[order[pos as usize]];
    let nxt = &f.combatants[order[((pos + 1) % n) as usize]];
    let (turn, name) = if is_me(cur) { ("me", Value::Null) } else if is_pc(cur) { ("pc", json!(short_name(cur)?)) } else { ("enemy", Value::Null) };
    out.insert("turn".into(), json!(turn));
    out.insert("name".into(), name);
    out.insert("next_is_me".into(), json!(is_me(nxt) && turn != "me"));
    Some(Value::Object(out))
}

/// `_owned_pc`: the caller's own character, in a world they may still use
pub(super) fn hub_owned_pc(c: &Ctx, id: i64) -> Option<Map<String, Value>> {
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?;
    if pc.get("owner_user_id").and_then(|v| v.as_i64()) != Some(c.p.user_id) {
        return None;
    }
    let wid = pc.get("world_id")?.as_i64()?;
    if !c.p.is_gm {
        let member: Option<i64> = c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [wid, c.p.user_id], |r| r.get(0)).ok();
        member?;
    }
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", wid)?;
    Some(pc)
}

/// `_pc_encounter`: the freshest encounter of the last 12 hours with this character in it, and its place there
pub(super) fn hub_encounter(c: &Ctx, pc: &Map<String, Value>) -> Option<Option<(Fight, usize)>> {
    hub_encounter_db(&c.db, pc)
}

/// `_pc_encounter`: the live encounter (touched in the last 12 hours, newest first) this character is in, and its place there
pub(crate) fn hub_encounter_db(db: &Connection, pc: &Map<String, Value>) -> Option<Option<(Fight, usize)>> {
    let since = orm::stamp_after(-12 * 3600);
    let mut st = db.prepare_cached("SELECT * FROM combat_sessions WHERE world_id = ?1 AND updated_at >= ?2 ORDER BY updated_at DESC LIMIT 8").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map(rusqlite::params![pc.get("world_id")?.as_i64()?, since], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    let pid = pc.get("id")?.as_i64()?;
    for cs in rows {
        let f = Fight::load(cs)?;
        if let Some(i) = f.find_pc(pid) {
            return Some(Some((f, i)));
        }
    }
    Some(None)
}

/// Writes the fight's turn state, round and active index, and bumps its revision (`combat_turns.touch`)
pub(super) fn hub_save_fight(c: &Ctx, f: &Fight, round: i64, active_idx: i64) -> Option<()> {
    let id = f.cs.get("id")?.as_i64()?;
    let mut set: Vec<(&str, Sql)> = vec![("round_num", Sql::Integer(round)), ("active_idx", Sql::Integer(active_idx))];
    if f.fluid {
        set.insert(0, ("turn_json", s(&f.turn_json()))); // an initiative-order fight's turn state is never written
    }
    orm::update(&c.db, "combat_sessions", id, &set)?;
    combat_touch(c, &f.cs)?;
    orm::touch(&c.db, f.cs.get("world_id")?.as_i64()?)?;
    Some(())
}

pub(super) fn hub_after(c: &Ctx, pc: &Map<String, Value>, cs_id: i64) -> Option<Response<Body>> {
    let pid = pc.get("id")?.as_i64()?;
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    let round = cs.get("round_num").cloned().unwrap_or(Value::Null);
    let now = match hub_encounter(c, pc)? {
        Some((f, i)) => hub_combat_now(&f, pid, i)?,
        None => Value::Null,
    };
    json_response(&json!({"ok": true, "round": round, "combat": now}))
}

/// `hub_roll_initiative`: Speed (Dexterity + Intuition) + d10 into the live encounter and the shared dice log, once
pub(super) fn hub_roll_initiative(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    if !pc_maxima(&c.db, &pc)?.4 {
        return None;
    }
    let (mut f, mine) = hub_encounter(c, &pc)??;
    if f.fluid || turn_num(f.combatants[mine].get("initiative"))? != 0 {
        return None;
    }
    let name = pc.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if !name.chars().all(|ch| (' '..='~').contains(&ch)) {
        return None; // _clean_label's printability: Python's
    }
    let stats = stat_values(&pc)?;
    let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
    let speed = get("dex") + get("itu");
    if speed < 0 {
        return None;
    }
    let notation = if speed != 0 { format!("1d10+{speed}") } else { "1d10".to_string() };
    let rolled = crate::writes::roll(&notation, &mut rand::thread_rng())?;
    let label: String = format!("Initiative \u{2014} {name}").trim().chars().take(80).collect();
    let user_name: Option<String> = c.db.query_row("SELECT display_name FROM users WHERE id = ?1", [c.p.user_id], |r| r.get(0)).ok()?;
    let user_name = user_name.filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
    let wid = pc.get("world_id")?.as_i64()?;
    let (stored, iso) = crate::writes::timestamps(std::time::SystemTime::now());
    c.db.execute("INSERT INTO main.dice_rolls (world_id, user_id, user_name, notation, label, breakdown, total, created_at, group_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![wid, c.p.user_id, user_name, notation, label, rolled.breakdown_json, rolled.total, stored, crate::grp::new_row_group(&c.db, Some(wid))]).ok()?;
    let roll_id = c.db.last_insert_rowid();
    orm::signal(&c.db, wid, "dice")?;
    // combat_turns.set_initiative: the same combatant stays active after the re-sort
    let holder = f.current()?;
    f.combatants[mine].as_object_mut()?.insert("initiative".into(), json!(rolled.total.max(1)));
    let mut set: Vec<(&str, Sql)> = vec![("combatants_json", s(&nd_render::py_dumps(&Value::Array(f.combatants.clone()))))];
    if let Some(h) = holder {
        let at = f.order()?.iter().position(|i| *i == h)? as i64;
        set.push(("active_idx", Sql::Integer(at)));
    }
    orm::update(&c.db, "combat_sessions", f.cs.get("id")?.as_i64()?, &set)?;
    combat_touch(c, &f.cs)?;
    orm::touch(&c.db, wid)?;
    let breakdown: Value = serde_json::from_str(&rolled.breakdown_json).ok()?;
    json_response(&json!({"initiative": rolled.total, "roll": {"id": roll_id, "user_name": user_name, "notation": notation, "label": label,
        "breakdown": breakdown, "total": rolled.total, "created_at": format!("{iso}Z")}}))
}

pub(super) fn hub_end_turn(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let (mut f, _) = hub_encounter(c, &pc)??;
    let pid = pc.get("id")?.as_i64()?;
    if f.current()? != f.find_pc(pid) {
        return None;
    }
    let (round, idx) = f.advance()?;
    hub_save_fight(c, &f, round, idx)?;
    hub_after(c, &pc, f.cs.get("id")?.as_i64()?)
}

pub(super) fn hub_pass_turn(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let (mut f, mine) = hub_encounter(c, &pc)??;
    if !f.fluid || !f.turn["active_id"].is_null() || f.turn["picker"].is_null() || f.turn.get("picker") != f.combatants[mine].get("id") {
        return None;
    }
    let body = match serde_json::from_slice::<Value>(c.body) {
        Ok(Value::Object(o)) => o,
        _ if plain_numbers(c.body) => Map::new(),
        _ => return None,
    };
    let choice = cs_text(body.get("next"), "").ok()?;
    if choice == "gm" {
        f.turn.insert("picker".into(), Value::Null);
    } else {
        let target = f.combatants.iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(choice.as_str()))?;
        if target.get("source").and_then(|v| v.as_str()) != Some("pc") || f.acted().contains(&choice) || f.out(target)? {
            return None;
        }
        f.turn.insert("active_id".into(), json!(choice));
        f.turn.insert("picker".into(), Value::Null);
    }
    let (round, idx) = (f.round(), f.active_idx());
    hub_save_fight(c, &f, round, idx)?;
    hub_after(c, &pc, f.cs.get("id")?.as_i64()?)
}

// ── the GM cockpit's saved workspace (app/routers/cockpit.py) ──

/// `str(v or "")`; None for a value str() spells its own way (a float, a list ...)
pub(super) fn py_str_or_empty(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::String(t)) => Some(t.clone()),
        v if !py_truthy(v) => Some(String::new()),
        Some(Value::Bool(true)) => Some("True".into()),
        Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
        _ => None,
    }
}

/// Python's `int(v)` for a JSON value: Some(Ok(n)), Some(Err(())) for its TypeError / ValueError, None where it might read the value
/// its own way (Unicode digits, underscores) or the value is past what this counts
pub(super) fn json_py_int(v: Option<&Value>) -> Option<Result<i128, ()>> {
    Some(match v {
        None | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => Err(()),
        Some(Value::Bool(b)) => Ok(*b as i128),
        Some(Value::Number(n)) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => Ok(i as i128),
            (None, Some(u)) => Ok(u as i128),
            _ => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e30 {
                    return None;
                }
                Ok(f.trunc() as i128)
            }
        },
        Some(Value::String(t)) => {
            if !t.is_ascii() || t.contains('_') {
                return None;
            }
            let w = t.trim_matches(re_space);
            let digits = w.strip_prefix(['+', '-']).unwrap_or(w);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                Err(())
            } else if digits.len() > 30 {
                return None;
            } else {
                Ok(w.parse::<i128>().ok()?)
            }
        }
    })
}

/// `_clamp_int(v, lo, hi, default)`
pub(super) fn clamp_int(v: Option<&Value>, lo: i64, hi: i64, default: i64) -> Option<i64> {
    Some(match json_py_int(v)? {
        Err(()) => default,
        Ok(n) => n.min(hi as i128).max(lo as i128) as i64,
    })
}

/// `_sanitize_vp`
pub(super) fn cockpit_vp(raw: Option<&Value>) -> Option<Option<Value>> {
    let Some(Value::Object(r)) = raw else { return Some(None) };
    let (Ok(w), Ok(h)) = (json_py_int(r.get("w"))?, json_py_int(r.get("h"))?) else { return Some(None) };
    Some(((200..=20000).contains(&w) && (150..=20000).contains(&h)).then(|| json!({"w": w as i64, "h": h as i64})))
}

/// The `\s` of a str pattern, for ASCII
pub(super) fn re_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c'..='\x1f')
}

pub(super) fn cockpit_panels(raw: Option<&Value>) -> Option<Vec<Value>> {
    const TYPES: [&str; 21] = ["map", "wmap", "dice", "party", "quests", "entity", "ecard", "notes", "ai", "ai_chat", "combat", "tables", "calendar",
        "gallery", "audio", "video", "imagestudio", "find", "timer", "page", "campaign"];
    let list = raw?.as_array()?;
    if list.len() > 24 {
        return None;
    }
    let mut out = vec![];
    for p in list {
        let Some(p) = p.as_object() else { continue };
        let ptype = match p.get("type") {
            Some(Value::String(t)) if TYPES.contains(&t.as_str()) => t.as_str(),
            Some(Value::Array(_) | Value::Object(_)) => return None,
            _ => continue,
        };
        let ref_ = py_str_or_empty(p.get("ref"))?;
        if ptype == "page" {
            let ok = ref_.starts_with('/') && !ref_.starts_with("//") && ref_.len() <= 120 && !ref_.chars().any(|ch| re_space(ch) || ch == '\\');
            if !ok {
                continue;
            }
        }
        let accent = py_str_or_empty(p.get("accent"))?;
        let accent_ok = accent.is_empty() || (accent.len() == 7 && accent.starts_with('#') && accent[1..].bytes().all(|b| b.is_ascii_hexdigit()));
        let mut data = Map::new();
        if let Some(Value::Object(d)) = p.get("data") {
            data.insert("text".into(), json!(take_chars(&py_str_or_empty(d.get("text"))?, 8000)));
            if ptype == "timer" {
                if let Some(Value::Object(t)) = d.get("timer") {
                    let minutes = clamp_int(t.get("minutes"), 1, 600, 5)?;
                    data.insert("timer".into(), json!({
                        "mode": if t.get("mode").and_then(|v| v.as_str()) == Some("up") { "up" } else { "down" },
                        "minutes": minutes, "running": py_truthy(t.get("running")), "done": py_truthy(t.get("done")),
                        "endAt": clamp_int(t.get("endAt"), 0, 4_102_444_800_000, 0)?, "startAt": clamp_int(t.get("startAt"), 0, 4_102_444_800_000, 0)?,
                        "remainMs": clamp_int(t.get("remainMs"), 0, 36_000_000, minutes * 60_000)?, "elapsedMs": clamp_int(t.get("elapsedMs"), 0, 360_000_000, 0)?}));
                }
            }
            let zoom = clamp_int(d.get("zoom"), 50, 200, 100)?;
            if zoom != 100 {
                data.insert("zoom".into(), json!(zoom));
            }
        }
        let mut e = Map::new();
        e.insert("id".into(), json!(take_chars(&py_str_or_empty(p.get("id"))?, 40)));
        e.insert("type".into(), json!(ptype));
        e.insert("ref".into(), json!(take_chars(&ref_, 120)));
        e.insert("title".into(), json!(take_chars(&py_str_or_empty(p.get("title"))?, 120)));
        e.insert("x".into(), json!(clamp_int(p.get("x"), 0, 8000, 0)?));
        e.insert("y".into(), json!(clamp_int(p.get("y"), 0, 8000, 0)?));
        e.insert("w".into(), json!(clamp_int(p.get("w"), 160, 8000, 420)?));
        e.insert("h".into(), json!(clamp_int(p.get("h"), 120, 8000, 300)?));
        e.insert("z".into(), json!(clamp_int(p.get("z"), 0, 100000, 0)?));
        e.insert("collapsed".into(), json!(py_truthy(p.get("collapsed"))));
        e.insert("accent".into(), json!(if accent_ok { accent } else { String::new() }));
        e.insert("data".into(), Value::Object(data));
        if p.get("parked") == Some(&Value::Bool(true)) {
            e.insert("parked".into(), json!(true));
        }
        if let Some(Value::Object(l)) = p.get("lap") {
            e.insert("lap".into(), json!({"x": clamp_int(l.get("x"), 0, 8000, 0)?, "y": clamp_int(l.get("y"), 0, 8000, 0)?,
                "w": clamp_int(l.get("w"), 160, 8000, 420)?, "h": clamp_int(l.get("h"), 120, 8000, 300)?, "z": clamp_int(l.get("z"), 0, 100000, 0)?,
                "collapsed": py_truthy(l.get("collapsed")), "parked": py_truthy(l.get("parked"))}));
        }
        out.push(Value::Object(e));
    }
    Some(out)
}

pub(super) fn cockpit_layout(raw: Option<&Value>) -> Option<Value> {
    let empty = Map::new();
    let r = match raw {
        Some(Value::Object(o)) => o,
        _ => &empty,
    };
    let mut out = Map::new();
    out.insert("panels".into(), Value::Array(cockpit_panels(r.get("panels"))?));
    for key in ["vp", "lvp"] {
        if let Some(v) = cockpit_vp(r.get(key))? {
            out.insert(key.into(), v);
        }
    }
    Some(Value::Object(out))
}

/// `cockpit_save_workspace` (GM only): the current arrangement and the named presets, sanitized; the refusals stay Python's
pub(super) fn cockpit_save_workspace(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm {
        return None;
    }
    let wid = c.world_id()?;
    let body = c.json()?;
    let mut presets = Map::new();
    match body.get("presets") {
        None | Some(Value::Null) => {}
        Some(Value::Object(o)) => {
            for (name, layout) in o.iter().take(12) {
                let name = take_chars(&strip(name), 40);
                if name.is_empty() {
                    continue;
                }
                presets.insert(name, cockpit_layout(Some(layout))?);
            }
        }
        _ => return None,
    }
    let ws = json!({"current": cockpit_layout(body.get("current"))?, "presets": presets});
    let dumped = nd_render::py_dumps(&ws);
    if dumped.len() > 128 * 1024 {
        return None;
    }
    orm::update(&c.db, "worlds", wid, &[("cockpit_ws_json", s(&dumped))])?;
    json_response(&json!({"ok": true}))
}

// ── the character hub: handouts seen, companions (app/routers/character_hub.py) ──

/// `_json_body_raw`: the body as an object (anything else: Python's 400)
pub(super) fn hub_body(c: &Ctx) -> Option<Map<String, Value>> {
    c.json()
}

pub(super) fn hub_handouts_seen(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let newest: Option<i64> = c.db.query_row("SELECT id FROM world_handouts WHERE world_id = ?1 ORDER BY id DESC LIMIT 1", [pc.get("world_id")?.as_i64()?], |r| r.get(0)).ok();
    set_pc_pref(c, &pc, "handouts_seen", newest.map(|n| json!(n)))?;
    json_response(&json!({"ok": true}))
}

/// `_place_rows(world)`: the ids of the pages this world offers players (the navigation bar's visibility, as the PLAYER role)
pub(super) fn hub_place_ids(w: &Map<String, Value>) -> Option<Vec<String>> {
    Some(hub_places(w)?.into_iter().filter_map(|(_, r)| r.get("id")?.as_str().map(str::to_string)).collect())
}

/// `_place_rows(world)`: [(group, {id, label, icon, href})] for every page the world offers players
pub(crate) fn hub_places(w: &Map<String, Value>) -> Option<Vec<(&'static str, Value)>> {
    const SKIP: [&str; 7] = ["characters", "cockpit", "schedule", "androidapp", "character_sheets", "editor", "studio_console"];
    let wtext = |k: &str| w.get(k).and_then(|v| v.as_str());
    let mut out = vec![];
    for item in nd_render::app::build_catalog(Some(w))? {
        let id = item.get("id")?.as_str()?;
        let cond = item.get("condition").and_then(|v| v.as_str());
        if SKIP.contains(&id) || matches!(cond, Some("dreamlands_enabled") | Some("king_in_yellow_enabled")) {
            continue;
        }
        match item.get("player_section").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            Some(section) => {
                if nd_perm::sections::section_level(false, Some("player"), wtext("section_access_json"), wtext("custom_kinds_json"), section)? == "none" {
                    continue;
                }
            }
            None if nd_render::app::truthy(item.get("gm_only")) => continue,
            None => {}
        }
        if let Some(cond) = cond {
            if !nd_render::app::truthy(w.get(cond)) {
                continue;
            }
        }
        let href = item.get("href")?.as_str()?;
        let slug = w.get("slug").and_then(|v| v.as_str()).unwrap_or("");
        let href = format!("{href}{}w={slug}", if href.contains('?') { "&" } else { "?" });
        out.push((if id.starts_with("kind_") { "kinds" } else { "tools" },
            json!({"id": id, "label": item.get("label"), "icon": item.get("icon"), "href": href})));
    }
    Some(out)
}

/// `hub_pin_toggle`: pin or unpin one page ({id}); the refusals (a page not open to players, too many pins) stay Python's
pub(super) fn hub_pin_toggle(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let page = match body.get("id") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        Some(_) => return None,
    };
    let w = row(&c.db, "SELECT * FROM worlds WHERE id = ?1", pc.get("world_id")?.as_i64()?)?;
    let valid = hub_place_ids(&w)?;
    let stored = match pc_prefs(&c.db, ids[0])?.get("pins") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.clone(),
        Some(_) => return None,
    };
    let mut pins: Vec<String> = stored.iter().filter_map(|v| v.as_str()).filter(|v| valid.iter().any(|x| x == v)).map(str::to_string).collect();
    if let Some(i) = pins.iter().position(|p| *p == page) {
        pins.remove(i);
    } else {
        if !valid.contains(&page) || pins.len() >= 8 {
            return None;
        }
        pins.push(page);
    }
    set_pc_pref(c, &pc, "pins", (!pins.is_empty()).then(|| json!(pins)))?;
    json_response(&json!({"pins": pins}))
}

/// `hub_rest` (`apply_pc_rest`): a Rest on the character's own system's rules - N&D: +half PP and MP, all Shock; a custom system its
/// Rest rules on its custom fields - with the once-per-Rest feats back, and the snapshot for Undo
pub(super) fn hub_rest(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let kind = match body.get("kind") {
        None => "long".to_string(),
        Some(Value::String(k)) if k == "short" || k == "long" => k.clone(),
        _ => return None,
    };
    let (.., native) = pc_maxima(&c.db, &pc)?;
    let tpl = crate::sheets::pc_template(&c.db, &pc)?;
    // _rest_kinds: N&D has one Rest ("long"); a custom system the kinds it defines
    let kinds: Vec<&str> = if native { vec!["long"] } else {
        ["short", "long"].into_iter().filter(|k| tpl.as_ref().is_some_and(|t| t.spec.get("rest").and_then(|r| r.as_object()).is_some_and(|_| !t.rest_ops(k).is_empty()))).collect()
    };
    if !kinds.contains(&kind.as_str()) {
        return None;
    }
    let (result, entry) = pc_rest(c, &pc, &kind)??;
    char_log(c, &pc, "rest", if kind == "short" { "Took a short rest" } else { "Took a rest" }, &json!({}))?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"kind": kind, "result": result, "snapshot": entry}))
}

/// `apply_pc_rest(db, pc, kind)`: a Rest on one character by its own system's rules - Some(None) when its system has no Rest rules,
/// Some(Some((result, snapshot entry))) once written (not committed)
pub(super) fn pc_rest(c: &Ctx, pc: &Map<String, Value>, kind: &str) -> Option<Option<(Map<String, Value>, Map<String, Value>)>> {
    let pid = pc.get("id")?.as_i64()?;
    let (_, shock, pp, mp, native) = pc_maxima(&c.db, pc)?;
    let tpl = crate::sheets::pc_template(&c.db, pc)?;
    let ops = tpl.as_ref().map(|t| t.rest_ops(kind)).unwrap_or_default();
    if !native && ops.is_empty() {
        return Some(None);
    }
    // _refresh_feats_after_rest
    if let Some(used) = pc_prefs(&c.db, pid)?.get("feat_used").filter(|v| py_truthy(Some(v))) {
        let used = used.as_object()?;
        if used.values().any(|v| v == "rest") {
            let keep: Map<String, Value> = used.iter().filter(|(_, v)| *v != "rest").map(|(k, v)| (k.clone(), v.clone())).collect();
            set_pc_pref(c, pc, "feat_used", (!keep.is_empty()).then(|| Value::Object(keep)))?;
        }
    }
    let (id, name) = (pc.get("id").cloned(), pc.get("name").cloned());
    let mut entry = Map::new();
    entry.insert("id".into(), json!(id));
    entry.insert("name".into(), json!(name));
    let mut result = entry.clone();
    let mut set: Vec<(&str, Sql)> = vec![];
    if native {
        let (cur_pp, cur_mp, cur_shock) = (col_int(&pc, "pp_current"), col_int(&pc, "mp_current"), col_int(&pc, "shock_current"));
        let (new_pp, new_mp) = (pp.min(cur_pp + pp.div_euclid(2)), mp.min(cur_mp + mp.div_euclid(2)));
        entry.insert("pp_current".into(), json!(cur_pp));
        entry.insert("mp_current".into(), json!(cur_mp));
        entry.insert("shock_current".into(), json!(cur_shock));
        set.extend([("pp_current", Sql::Integer(new_pp)), ("mp_current", Sql::Integer(new_mp)), ("shock_current", Sql::Integer(shock))]);
        for (k, v) in [("pp_current", new_pp), ("pp_max", pp), ("mp_current", new_mp), ("mp_max", mp), ("shock_current", shock)] {
            result.insert(k.into(), json!(v));
        }
    }
    if !ops.is_empty() {
        let t = tpl.as_ref()?;
        let raw = pc.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}").to_string();
        entry.insert("custom_fields_json".into(), json!(raw));
        let cf = t.apply_rest(&crate::sheets::custom_fields(pc)?, kind)?;
        set.push(("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf.clone())))));
        result.insert("tracks".into(), Value::Array(t.tracks(&cf, true)?));
    }
    orm::update(&c.db, "player_characters", pid, &set)?;
    Some(Some((result, entry)))
}

/// `party_rest` (`apply_party_rest`): a Rest for every member of a party of the active world, each by its own system (full edit tier)
pub(super) fn party_rest(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (party, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    // parse_json failing reads as {}: a long Rest
    let body = if c.body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(c.body) {
            Ok(Value::Object(o)) if plain_numbers(c.body) => o,
            Ok(Value::Object(_)) => return None,
            Ok(_) => Map::new(),
            Err(_) => {
                let t = String::from_utf8_lossy(c.body);
                if t.contains("NaN") || t.contains("Infinity") { return None; }
                Map::new()
            }
        }
    };
    let kind = match body.get("kind") {
        None => "long".to_string(),
        Some(Value::String(k)) if k == "short" || k == "long" => k.clone(),
        _ => return None, // the 400: Python's
    };
    let ids_list = int_list(party.get("member_pc_ids_json"))?;
    let (mut applied, mut snapshot) = (vec![], vec![]);
    if !ids_list.is_empty() {
        let list = ids_list.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        let mut st = c.db.prepare_cached(&format!("SELECT * FROM player_characters WHERE id IN ({list}) ORDER BY id")).ok()?;
        let pcs: Vec<Map<String, Value>> = st.query_map([], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        drop(st);
        for pc in pcs {
            if let Some((r, e)) = pc_rest(c, &pc, &kind)? {
                applied.push(Value::Object(r));
                snapshot.push(Value::Object(e));
            }
        }
    }
    orm::touch(&c.db, party.get("world_id")?.as_i64()?)?;
    json_response(&json!({"applied": applied, "snapshot": snapshot, "kind": kind}))
}

/// `party_rest_undo` (app/routers/parties.py): put back what `party_rest` changed - only member PCs, only the fields a Rest of their
/// system can change (the same snapshot restore `hub_rest_undo` does), malformed entries skipped, never applied
pub(super) fn party_rest_undo(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (party, level) = party_for_write(c, ids[0])?;
    if level != "full" {
        return None;
    }
    // parse_json's two refusals: a body json.loads fails on is Python's "Invalid JSON body"; a body it reads (a list) has no
    // "snapshot" list -> "snapshot must be a list". A body the two readers disagree on is Python's.
    let body = match json_body_refusal_as(c.body, "Invalid JSON body", "snapshot must be a list")? {
        Some(r) => return Some(r),
        None => serde_json::from_slice::<Value>(c.body).unwrap_or(Value::Null),
    };
    let Some(snapshot) = body.get("snapshot").filter(|v| v.is_array()).and_then(|v| v.as_array()) else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "snapshot must be a list"));
    };
    let members: Value = match party.get("member_pc_ids_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()) {
        Some(t) => match serde_json::from_str(t) {
            Ok(v) => v,
            Err(_) => return None, // a stored list json.loads fails on: Python 500s
        },
        None => json!([]),
    };
    let member_ids = match members {
        Value::Array(a) => {
            // a float member id (5.0) matches pc 5 in Python's set; the port does not, so that stored list is Python's
            if a.iter().any(|m| m.is_number() && m.as_i64().is_none()) {
                return None;
            }
            a
        }
        _ => return None, // a stored list json.loads reads as a non-list: Python's set() of it is not ported
    };
    let mut restored: i64 = 0;
    for entry in snapshot {
        let Some(e) = entry.as_object() else { continue };
        let Some(pid) = e.get("id").and_then(|v| v.as_i64()) else {
            if e.get("id").map_or(false, |v| v.is_boolean()) {
                return None; // isinstance(bool, int) is Python's; decline rather than match a bool to 1
            }
            continue;
        };
        if !member_ids.iter().any(|m| m.as_i64() == Some(pid)) {
            continue;
        }
        let Ok(pc) = c.db.query_row("SELECT * FROM player_characters WHERE id = ?1", [pid], |r| crate::layout::row_map(r)) else {
            continue;
        };
        restore_snapshot(c, &pc, e)?;
        restored += 1;
    }
    orm::touch(&c.db, party.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true, "restored": restored}))
}

/// `restore_pc_snapshot` on one character row: the PP / MP / Shock columns the entry carries, and - when its system has Rest rules -
/// the custom fields they touch, back to the entry's values (a key the Rest saved is unsaved again). Returns None when something the
/// two JSON readers or the sheet port see differently is inside; Python answers that entry's request instead.
pub(super) fn restore_snapshot(c: &Ctx, pc: &Map<String, Value>, e: &Map<String, Value>) -> Option<()> {
    let mut set = vec![];
    for col in ["pp_current", "mp_current", "shock_current"] {
        let v = match e.get(col) {
            None => continue,
            Some(Value::Null) | Some(Value::Bool(false)) => 0,
            Some(Value::Bool(true)) => 1,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) => i,
                None => {
                    let f = n.as_f64()?.trunc();
                    if !f.is_finite() || f.abs() > 9e15 {
                        return None;
                    }
                    f as i64
                }
            },
            Some(_) => return None, // int("12") and friends: Python's setattr accepts more; forwarded
        };
        set.push((col, Sql::Integer(v.max(0))));
    }
    let tpl: Option<crate::sheets::Tpl> = crate::sheets::pc_template(&c.db, pc)?;
    if let (Some(Value::String(raw)), Some(t)) = (e.get("custom_fields_json"), &tpl) {
        if raw.chars().count() <= 200_000 {
            if let Ok(Value::Object(before)) = serde_json::from_str::<Value>(raw) {
                let mut cf = crate::sheets::custom_fields(pc)?;
                for key in t.rest_touched_keys() {
                    match before.get(&key) {
                        None => {
                            cf.shift_remove(&key);
                        }
                        Some(v @ Value::Number(_)) => {
                            cf.insert(key, v.clone());
                        }
                        Some(v @ Value::String(t)) if t.chars().count() <= 100 => {
                            cf.insert(key, v.clone());
                        }
                        Some(Value::Bool(_)) => return None, // isinstance(bool, int): Python's
                        Some(_) => {}
                    }
                }
                set.push(("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf)))));
            } else if raw.contains("NaN") || raw.contains("Infinity") {
                return None;
            }
        }
    }
    if !set.is_empty() {
        let pid = pc.get("id")?.as_i64()?;
        orm::update(&c.db, "player_characters", pid, &set)?;
    }
    Some(())
}

/// `hub_rest_undo` (`restore_pc_snapshot`): PP, MP and Shock put back, and - on a custom system - only the custom fields its Rest can
/// change
pub(super) fn hub_rest_undo(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let snap = body.get("snapshot")?.as_object()?;
    if snap.get("id")?.as_i64()? != ids[0] || matches!(snap.get("id"), Some(Value::Bool(_))) || !snap.get("id")?.is_i64() {
        return None;
    }
    let mut set = vec![];
    for col in ["pp_current", "mp_current", "shock_current"] {
        let v = match snap.get(col) {
            None => continue,
            Some(Value::Null) | Some(Value::Bool(false)) => 0,
            Some(Value::Bool(true)) => 1,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) => i,
                None => {
                    let f = n.as_f64()?.trunc();
                    if !f.is_finite() || f.abs() > 9e15 {
                        return None;
                    }
                    f as i64
                }
            },
            Some(_) => return None,
        };
        set.push((col, Sql::Integer(v.max(0))));
    }
    let tpl = crate::sheets::pc_template(&c.db, &pc)?;
    if let (Some(Value::String(raw)), Some(t)) = (snap.get("custom_fields_json"), &tpl) {
        if raw.chars().count() <= 200_000 {
            if let Ok(Value::Object(before)) = serde_json::from_str::<Value>(raw) {
                let mut cf = crate::sheets::custom_fields(&pc)?;
                for key in t.rest_touched_keys() {
                    match before.get(&key) {
                        None => {
                            cf.shift_remove(&key);
                        }
                        Some(v @ Value::Number(_)) => {
                            cf.insert(key, v.clone());
                        }
                        Some(v @ Value::String(t)) if t.chars().count() <= 100 => {
                            cf.insert(key, v.clone());
                        }
                        Some(Value::Bool(_)) => return None, // isinstance(bool, int): Python's
                        Some(_) => {}
                    }
                }
                set.push(("custom_fields_json", s(&nd_render::py_dumps(&Value::Object(cf)))));
            } else if raw.contains("NaN") || raw.contains("Infinity") {
                return None;
            }
        }
    }
    orm::update(&c.db, "player_characters", ids[0], &set)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true}))
}

/// `char_extras.undo_spec`: the entry's undo as an object with an op, else empty
pub(crate) fn log_undo_spec(e: &Map<String, Value>) -> Map<String, Value> {
    let raw = e.get("undo_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(o)) if py_truthy(o.get("op")) => o,
        _ => Map::new(),
    }
}

/// `_undo_key`; None = a spec Python reads its own way (a non-string op, values that are not an object)
pub(crate) fn log_undo_key(spec: &Map<String, Value>) -> Option<String> {
    let op = match spec.get("op") {
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    Some(match op.as_str() {
        "currency" => match spec.get("abbr") {
            None | Some(Value::Null) => "currency:".into(),
            Some(Value::String(a)) => format!("currency:{}", a.to_lowercase()),
            Some(_) => return None,
        },
        "cf" | "cols" => {
            let mut keys: Vec<String> = match spec.get("values") {
                Some(Value::Object(o)) => o.keys().cloned().collect(),
                v if !py_truthy(v) => vec![],
                _ => return None,
            };
            keys.sort();
            format!("{op}:{}", keys.join(","))
        }
        _ => op,
    })
}

/// A JSON whole number Python's `isinstance(v, int)` takes (a bool is Python's: forwarded)
pub(super) fn log_int(v: Option<&Value>) -> Option<Option<i64>> {
    match v {
        Some(Value::Bool(_)) => None,
        Some(Value::Number(n)) if n.is_i64() => Some(n.as_i64()),
        Some(Value::Number(n)) if n.is_u64() => None,
        _ => Some(None),
    }
}

/// `hub_log_undo` (`char_extras.undo`) for the numbers, coins, conditions and resource columns; the refusals, and the equipment /
/// advance / custom-field undos, stay Python's
pub(super) fn hub_log_undo(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let e = row(&c.db, "SELECT * FROM character_log WHERE id = ?1", ids[1])?;
    if e.get("character_id")?.as_i64()? != ids[0] || py_truthy(e.get("undone")) {
        return None;
    }
    let spec = log_undo_spec(&e);
    let key = log_undo_key(&spec)?;
    // can_undo: nothing later (and not undone) changed the same thing
    let mut st = c.db.prepare_cached("SELECT undo_json FROM character_log WHERE character_id = ?1 AND id > ?2 AND undone = 0").ok()?;
    let later: Vec<Option<String>> = st.query_map([ids[0], ids[1]], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    for raw in later {
        let mut m = Map::new();
        m.insert("undo_json".into(), raw.map_or(Value::Null, Value::String));
        let sp = log_undo_spec(&m);
        if !sp.is_empty() && log_undo_key(&sp)? == key {
            return None;
        }
    }
    let value = spec.get("value");
    let mut set: Vec<(&str, Sql)> = vec![];
    let mut unuse: Option<String> = None;
    match key.split(':').next()? {
        op @ ("hp" | "shock" | "pp" | "mp" | "xp" | "level") => {
            let v = log_int(value)?.filter(|v| *v >= 0)?;
            let col = match op {
                "hp" => "current_hp",
                "shock" => "shock_current",
                "pp" => "pp_current",
                "mp" => "mp_current",
                o => o,
            };
            set.push((col, Sql::Integer(v)));
        }
        "currency" => {
            let v = log_int(value)??;
            let mut coins = match pc.get("currency_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).map(serde_json::from_str::<Value>) {
                None => vec![],
                Some(Ok(Value::Array(a))) => a,
                _ => return None,
            };
            let want = key.strip_prefix("currency:")?.to_string();
            let low = |c: &Map<String, Value>, k: &str| -> Option<String> {
                match c.get(k) {
                    None | Some(Value::Null) => Some(String::new()),
                    Some(Value::String(t)) => Some(t.to_lowercase()),
                    Some(x) if !py_truthy(Some(x)) => Some(String::new()),
                    _ => None,
                }
            };
            let mut hit = None;
            for (i, coin) in coins.iter().enumerate() {
                let Some(o) = coin.as_object() else { continue };
                if low(o, "abbr")? == want || low(o, "label")? == want {
                    hit = Some(i);
                    break;
                }
            }
            coins[hit?].as_object_mut()?.insert("value".into(), json!(v));
            set.push(("currency_json", s(&nd_render::py_dumps(&Value::Array(coins)))));
        }
        "conditions" => {
            let list = value?.as_array()?;
            let mut out = vec![];
            for v in list.iter().take(12) {
                out.push(json!(v.as_str()?.chars().take(40).collect::<String>()));
            }
            if list.iter().skip(12).any(|v| !v.is_string()) {
                return None;
            }
            set.push(("conditions_json", s(&nd_render::py_dumps(&Value::Array(out)))));
        }
        "cols" => {
            let values = spec.get("values")?.as_object()?;
            for (col, v) in values {
                let col = ["pp_current", "mp_current", "shock_current", "current_hp"].into_iter().find(|x| x == col)?;
                if let Some(n) = log_int(Some(v))?.filter(|n| *n >= 0) {
                    set.push((col, Sql::Integer(n)));
                }
            }
            match spec.get("unuse") {
                v if !py_truthy(v) => {}
                Some(Value::String(t)) => unuse = Some(t.clone()),
                _ => return None,
            }
        }
        _ => return None,
    }
    // the dict of values keeps its last write per column, as setattr does
    orm::update(&c.db, "player_characters", ids[0], &set)?;
    if let Some(k) = unuse {
        let used = pc_prefs(&c.db, ids[0])?.get("feat_used").filter(|v| py_truthy(Some(v))).cloned().unwrap_or(json!({}));
        let mut used = used.as_object()?.clone();
        used.shift_remove(&k);
        set_pc_pref(c, &pc, "feat_used", (!used.is_empty()).then(|| Value::Object(used)))?;
    }
    orm::update(&c.db, "character_log", ids[1], &[("undone", Sql::Integer(1))])?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true}))
}

/// `_hub_pc`: (pc, is_owner) for the owning player, or a GM looking in
pub(super) fn hub_viewer_pc(c: &Ctx, id: i64) -> Option<(Map<String, Value>, bool)> {
    let pc = row(&c.db, "SELECT * FROM player_characters WHERE id = ?1", id)?;
    let owner = pc.get("owner_user_id").and_then(|v| v.as_i64()) == Some(c.p.user_id);
    if !owner && !c.p.is_gm {
        return None;
    }
    let wid = pc.get("world_id")?.as_i64()?;
    row(&c.db, "SELECT id FROM worlds WHERE id = ?1", wid)?;
    if !c.p.is_gm {
        let member: Option<i64> = c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [wid, c.p.user_id], |r| r.get(0)).ok();
        member?;
    }
    Some((pc, owner))
}

/// `_clean_keepsake_text`: " ".join(str(value or "").split())[:limit]; None for a value str() would spell its own way
pub(super) fn keepsake_text(v: Option<&Value>, limit: usize) -> Option<String> {
    let t = match v {
        Some(Value::String(t)) => t.as_str(),
        v if !py_truthy(v) => "",
        _ => return None,
    };
    if t.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch) || ch == '\u{85}') {
        return None;
    }
    Some(take_chars(&t.split_whitespace().collect::<Vec<_>>().join(" "), limit))
}

/// `strftime("%Y-%m-%dT%H:%M:%SZ")` of a stored DATETIME (row_map's {"__dt__": ...})
pub(super) fn py_utc_z(v: Option<&Value>) -> Value {
    match v.and_then(|x| x.get("__dt__").unwrap_or(x).as_str()).filter(|t| t.len() >= 19) {
        Some(t) => json!(format!("{}Z", t[..19].replacen(' ', "T", 1))),
        None => Value::Null,
    }
}

pub(super) fn keepsake_out(k: &Map<String, Value>) -> Value {
    let txt = |key: &str| k.get(key).and_then(|v| v.as_str()).unwrap_or("").to_string();
    json!({"id": k.get("id"), "kind": k.get("kind"), "url": txt("url"), "text": txt("text"), "name": k.get("name"), "description": txt("description"),
           "by": k.get("saved_by"), "own": py_truthy(k.get("own")), "at": py_utc_z(k.get("created_at"))})
}

/// `hub_keepsake_add` for a handout shown to the table, or a GM's raw file / text; private notes and Session Log media stay Python's
pub(super) fn hub_keepsake_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let (pc, owner) = hub_viewer_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let src = body.get("source")?.as_object()?;
    let wid = pc.get("world_id")?.as_i64()?;
    let (kind, url, text, default_name) = match src.get("type").and_then(|v| v.as_str())? {
        "handout" => {
            let hid = match src.get("id") {
                Some(Value::Number(n)) => n.as_i64()?,
                _ => return None,
            };
            let h = row(&c.db, "SELECT * FROM world_handouts WHERE id = ?1", hid)?;
            if h.get("world_id")?.as_i64()? != wid {
                return None;
            }
            let label = h.get("label").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("Handout").to_string();
            ("image".to_string(), h.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string(), String::new(), label)
        }
        "raw" if c.p.is_gm => match src.get("kind").and_then(|v| v.as_str())? {
            "text" => {
                let t = match src.get("text") {
                    Some(Value::String(t)) => t.trim().to_string(),
                    _ => return None,
                };
                if t.is_empty() || t.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch) || ch == '\u{85}') {
                    return None;
                }
                ("text".to_string(), String::new(), take_chars(&t, 4000), String::new())
            }
            what @ ("image" | "video" | "audio") => {
                let u = match src.get("url") {
                    Some(Value::String(t)) => t.trim().to_string(),
                    _ => return None,
                };
                if !u.starts_with("/uploads/") || u.contains("..") || u.chars().count() > 500 || u.chars().any(|ch| ('\u{1c}'..='\u{1f}').contains(&ch) || ch == '\u{85}') {
                    return None;
                }
                let tail = u.rsplit('/').next()?.to_string();
                (what.to_string(), u, String::new(), tail)
            }
            _ => return None,
        },
        _ => return None,
    };
    let name = Some(keepsake_text(body.get("name"), 120)?).filter(|n| !n.is_empty()).or_else(|| keepsake_text(Some(&json!(default_name)), 120)).filter(|n| !n.is_empty())?;
    let description = keepsake_text(body.get("description"), 400)?;
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM character_keepsakes WHERE character_id = ?1", [ids[0]], |r| r.get(0)).ok()?;
    if n >= 100 {
        return None;
    }
    let by = if c.p.is_gm && !owner { "gm" } else { "player" };
    let id = orm::insert(&c.db, "character_keepsakes", &[("world_id", Sql::Integer(wid)), ("character_id", Sql::Integer(ids[0])), ("kind", s(&kind)), ("url", s(&url)),
        ("text", s(&text)), ("name", s(&name)), ("description", s(&description)), ("saved_by", s(by))])?;
    json_response(&keepsake_out(&row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", id)?))
}

/// `hub_keepsake_upload`: a player's OWN picture, song or video kept on their character, within the world's per-kind limit (checked before
/// the file is written); the owner only
pub(super) fn hub_keepsake_upload(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let (f, pick) = form_and_file(c, "file")?;
    let pick = pick?;
    let fname = pick.filename(c)?.to_string();
    let ext = py_suffix_lower(&fname)?;
    let (kind, col) = if IMAGE_EXTS.contains(&ext.as_str()) {
        ("image", "personal_images_max")
    } else if [".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"].contains(&ext.as_str()) {
        ("audio", "personal_audio_max")
    } else if [".mp4", ".m4v", ".ogv", ".mov"].contains(&ext.as_str()) {
        ("video", "personal_video_max")
    } else {
        return None;
    };
    let wid = pc.get("world_id")?.as_i64()?;
    let stored: Option<i64> = c.db.query_row(&format!("SELECT {col} FROM worlds WHERE id = ?1"), [wid], |r| r.get(0)).ok()?;
    let cap = stored.map_or(match kind { "image" => 30, "audio" => 10, _ => 5 }, |n| n.clamp(0, 500));
    let have: i64 = c.db.query_row("SELECT COUNT(*) FROM character_keepsakes WHERE character_id = ?1 AND own = 1 AND kind = ?2",
        rusqlite::params![ids[0], kind], |r| r.get(0)).ok()?;
    if cap == 0 || have >= cap {
        return None;
    }
    let url = if kind == "image" {
        save_picture(c, &pick, "portraits", true)??
    } else {
        let (url, saved) = save_inline_av(c, &pick)??;
        if saved != kind {
            return None;
        }
        url
    };
    let text = |k: &str, cap: usize| keepsake_text(f.get(k).map(|v| json!(v)).as_ref(), cap);
    let stem = py_path_parts(if fname.is_empty() { "file" } else { &fname })?.0;
    let label = Some(text("name", 120)?).filter(|t| !t.is_empty())
        .or_else(|| keepsake_text(Some(&json!(stem)), 120).filter(|t| !t.is_empty()))
        .unwrap_or_else(|| "My file".to_string());
    let description = text("description", 400)?;
    let id = orm::insert(&c.db, "character_keepsakes", &[("world_id", Sql::Integer(wid)), ("character_id", Sql::Integer(ids[0])), ("kind", s(kind)),
        ("url", s(&url)), ("name", s(&label)), ("description", s(&description)), ("saved_by", s("player")), ("own", Sql::Integer(1))])?;
    json_response(&keepsake_out(&row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", id)?))
}

pub(super) fn hub_keepsake_of(c: &Ctx, ids: &[i64]) -> Option<Map<String, Value>> {
    hub_viewer_pc(c, ids[0])?;
    let k = row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", ids[1])?;
    (k.get("character_id")?.as_i64()? == ids[0]).then_some(k)
}

pub(super) fn hub_keepsake_edit(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let k = hub_keepsake_of(c, ids)?;
    let body = hub_body(c)?;
    let mut set = vec![];
    if body.contains_key("name") {
        let name = keepsake_text(body.get("name"), 120).filter(|n| !n.is_empty())?;
        set.push(("name", s(&name)));
    }
    if body.contains_key("description") {
        set.push(("description", s(&keepsake_text(body.get("description"), 400)?)));
    }
    orm::update(&c.db, "character_keepsakes", ids[1], &set)?;
    let _ = k;
    json_response(&keepsake_out(&row(&c.db, "SELECT * FROM character_keepsakes WHERE id = ?1", ids[1])?))
}

/// `hub_keepsake_delete` of a kept thing that is not the player's own upload (that one's file goes too: Python's)
pub(super) fn hub_keepsake_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let k = hub_keepsake_of(c, ids)?;
    if py_truthy(k.get("own")) && k.get("url").map_or(false, |u| py_truthy(Some(u))) {
        return None;
    }
    c.db.execute("DELETE FROM character_keepsakes WHERE id = ?1", [ids[1]]).ok()?;
    json_response(&json!({"ok": true}))
}

pub(super) fn hub_companions_json(c: &Ctx, pc_id: i64) -> Option<Value> {
    let mut st = c.db.prepare_cached("SELECT * FROM character_companions WHERE character_id = ?1 ORDER BY id").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([pc_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    let list: Vec<Value> = rows.iter().map(|r| json!({"id": r.get("id"), "name": r.get("name"), "kind": r.get("kind"),
        "hp": r.get("hp").and_then(|v| v.as_i64()).unwrap_or(0), "hp_max": r.get("hp_max").and_then(|v| v.as_i64()).unwrap_or(0),
        "notes": r.get("notes").and_then(|v| v.as_str()).unwrap_or("")})).collect();
    Some(json!({"companions": list}))
}

/// `_companion_int(body, key, low, high)`: int(v) clamped; None for a value int() refuses (Python's 400) or reads its own way
pub(super) fn comp_int(v: Option<&Value>, low: i64, high: i64) -> Option<i64> {
    let n = match v? {
        Value::Bool(b) => *b as i64,
        Value::Number(n) => match n.as_i64() {
            Some(i) => i,
            None => {
                let f = n.as_f64()?;
                if !f.is_finite() || f.abs() > 1e15 {
                    return None;
                }
                f.trunc() as i64
            }
        },
        Value::String(t) => py_int_text(t).ok()?,
        _ => return None,
    };
    Some(n.clamp(low, high))
}

/// `_apply_companion(c, body)` on the stored row `cur`: the columns to write
pub(super) fn comp_apply(cur: &Map<String, Value>, body: &Map<String, Value>) -> Option<Vec<(&'static str, Sql)>> {
    let mut set: Vec<(&'static str, Sql)> = vec![];
    if body.contains_key("name") {
        let name = take_chars(&nd_render::text::py_split_join(&cs_text(body.get("name"), "").ok()?), 80);
        if name.is_empty() {
            return None;
        }
        set.push(("name", s(&name)));
    }
    if body.contains_key("kind") {
        let k = match body.get("kind").and_then(|v| v.as_str()) {
            Some(k @ ("familiar" | "hireling" | "mount" | "vehicle" | "other")) => k,
            _ => "other",
        };
        set.push(("kind", s(k)));
    }
    if body.contains_key("notes") {
        set.push(("notes", s(&take_chars(&strip(&cs_text(body.get("notes"), "").ok()?), 600))));
    }
    let mut hp_max = cur.get("hp_max").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut hp = cur.get("hp").and_then(|v| v.as_i64()).unwrap_or(0);
    let mut hp_set = false;
    if body.contains_key("hp_max") {
        hp_max = comp_int(body.get("hp_max"), 0, 9999)?;
        set.push(("hp_max", Sql::Integer(hp_max)));
    }
    if body.contains_key("hp") {
        hp = comp_int(body.get("hp"), 0, 9999)?;
        hp_set = true;
    }
    if body.contains_key("hp_delta") {
        hp = (hp + comp_int(body.get("hp_delta"), -9999, 9999)?).clamp(0, 9999);
        hp_set = true;
    }
    if hp_max != 0 && hp > hp_max {
        hp = hp_max;
        hp_set = true;
    }
    if hp_set {
        set.push(("hp", Sql::Integer(hp)));
    }
    Some(set)
}

pub(super) fn hub_companion_add(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let n: i64 = c.db.query_row("SELECT COUNT(*) FROM character_companions WHERE character_id = ?1", [ids[0]], |r| r.get(0)).ok()?;
    if n >= 12 || !body.contains_key("name") {
        return None;
    }
    let mut full = Map::new();
    full.insert("kind".into(), json!("familiar"));
    for (k, v) in &body {
        full.insert(k.clone(), v.clone());
    }
    let cur = Map::new();
    let set = comp_apply(&cur, &full)?;
    let mut cols: Vec<(&str, Sql)> = vec![("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(ids[0]))];
    if !set.iter().any(|(k, _)| *k == "name") {
        cols.push(("name", s("x")));
    }
    cols.extend(set);
    orm::insert(&c.db, "character_companions", &cols)?;
    orm::touch(&c.db, pc.get("world_id")?.as_i64()?)?;
    json_response(&hub_companions_json(c, ids[0])?)
}

pub(super) fn hub_companion_target(c: &Ctx, key: &str) -> Option<(i64, Map<String, Value>)> {
    let (pc, cid) = key.split_once('/')?;
    let (pc, cid): (i64, i64) = (pc.parse().ok()?, cid.parse().ok()?);
    hub_owned_pc(c, pc)?;
    let row_ = row(&c.db, "SELECT * FROM character_companions WHERE id = ?1", cid)?;
    (row_.get("character_id")?.as_i64()? == pc).then_some((pc, row_))
}

pub(super) fn hub_companion_edit(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (pc, cur) = hub_companion_target(c, key)?;
    let body = hub_body(c)?;
    let set = comp_apply(&cur, &body)?;
    orm::update(&c.db, "character_companions", cur.get("id")?.as_i64()?, &set)?;
    json_response(&hub_companions_json(c, pc)?)
}

pub(super) fn hub_companion_remove(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (pc, cur) = hub_companion_target(c, key)?;
    c.db.execute("DELETE FROM character_companions WHERE id = ?1", [cur.get("id")?.as_i64()?]).ok()?;
    json_response(&hub_companions_json(c, pc)?)
}

// ── the character hub's journal and goals (character_hub.py hub_entry_*) ──

/// `_party_sessions(db, pc, _party_ids(db, pc))`: the sessions of the parties the character is in, newest number first (60)
pub(super) fn hub_party_sessions(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<Map<String, Value>>> {
    let wid = pc.get("world_id")?.as_i64()?;
    let ids = pc_party_ids(c, pc)?;
    if ids.is_empty() {
        return Some(vec![]);
    }
    let marks: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
    let mut st = c.db.prepare_cached(&format!("SELECT * FROM game_sessions WHERE world_id = ?1 AND party_id IN ({}) ORDER BY session_num DESC LIMIT 60", marks.join(","))).ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    Some(rows)
}

/// `parties_for_pc`: the ids of the world's parties that list the character, name-ordered
pub(super) fn pc_party_ids(c: &Ctx, pc: &Map<String, Value>) -> Option<Vec<i64>> {
    let wid = pc.get("world_id")?.as_i64()?;
    let pid = pc.get("id")?.as_i64()?;
    let mut st = c.db.prepare_cached("SELECT id, member_pc_ids_json FROM parties WHERE world_id = ?1 ORDER BY name").ok()?;
    let parties: Vec<(i64, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let mut ids = vec![];
    for (id, raw) in parties {
        let members = match raw.filter(|t| !t.is_empty()).map(|t| serde_json::from_str::<Value>(&t)) {
            None => continue,
            Some(Ok(Value::Array(a))) => a,
            Some(Ok(_)) | Some(Err(_)) => continue,
        };
        if members.iter().any(|m| m.is_boolean()) {
            return None; // True == 1 in Python's `in`
        }
        if members.iter().any(|m| m.as_i64() == Some(pid) && !m.is_f64()) {
            ids.push(id);
        }
    }
    Some(ids)
}

/// `hub_loot_claim`: claim / unclaim a party-stash item for the character in the URL (owner only)
pub(super) fn hub_loot_claim(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let action = body.get("action").and_then(|v| v.as_str()).filter(|a| *a == "claim" || *a == "unclaim")?.to_string();
    let lid = body.get("lid").and_then(|v| v.as_str()).filter(|l| !l.is_empty())?.to_string();
    let mut hit = None;
    for party_id in pc_party_ids(c, &pc)? {
        let p = row(&c.db, "SELECT * FROM parties WHERE id = ?1", party_id)?;
        let loot = load_loot(&p)?;
        if let Some(i) = loot.iter().position(|it| it.get("lid").and_then(|v| v.as_str()) == Some(lid.as_str())) {
            hit = Some((p, loot, i));
            break;
        }
    }
    let (p, mut loot, i) = hit?;
    let claimed = loot[i].get_mut("claimed_by")?.as_array_mut()?;
    let at = claimed.iter().position(|x| x.as_i64() == Some(ids[0]));
    match (action.as_str(), at) {
        ("claim", None) => claimed.push(json!(ids[0])),
        ("unclaim", Some(k)) => {
            claimed.remove(k);
        }
        _ => {}
    }
    let list = Value::Array(loot.iter().cloned().map(Value::Object).collect());
    orm::update(&c.db, "parties", p.get("id")?.as_i64()?, &[("loot_json", s(&nd_render::py_dumps(&list)))])?;
    orm::touch(&c.db, p.get("world_id")?.as_i64()?)?;
    let mut names: Vec<(i64, String)> = vec![];
    for it in &loot {
        for cid in it.get("claimed_by")?.as_array()? {
            let cid = cid.as_i64()?;
            if !names.iter().any(|(k, _)| *k == cid) {
                if let Ok(n) = c.db.query_row("SELECT name FROM player_characters WHERE id = ?1", [cid], |r| r.get::<_, String>(0)) {
                    names.push((cid, n));
                }
            }
        }
    }
    let view: Vec<Value> = loot.iter().map(|it| {
        let cl: Vec<i64> = it["claimed_by"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
        json!({"lid": it["lid"], "name": it["name"], "qty": it["qty"], "notes": it["notes"], "claimed": !cl.is_empty(), "mine": cl.contains(&ids[0]),
               "claimers": cl.iter().filter_map(|x| names.iter().find(|(k, _)| k == x).map(|(_, n)| n.clone())).collect::<Vec<_>>()})
    }).collect();
    json_response(&json!({"loot": view}))
}

/// A stored DateTime as Python's `.isoformat()`
pub(crate) fn py_isoformat_pub(v: Option<&Value>) -> Value {
    py_isoformat(v)
}

pub(super) fn py_isoformat(v: Option<&Value>) -> Value {
    // row_map wraps DATETIME columns as {"__dt__": "..."}
    match v.and_then(|x| x.get("__dt__").unwrap_or(x).as_str()) {
        Some(t) => {
            let t = t.replacen(' ', "T", 1);
            json!(t.strip_suffix(".000000").map(str::to_string).unwrap_or(t))
        }
        None => Value::Null,
    }
}

pub(crate) fn hub_entry_out(e: &Map<String, Value>, sessions: &[Map<String, Value>]) -> Value {
    let txt = |k: &str| e.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let label = e.get("session_id").and_then(|v| v.as_i64()).and_then(|sid| sessions.iter().find(|s| s.get("id").and_then(|i| i.as_i64()) == Some(sid))).map(|s| {
        let num = s.get("session_num").and_then(|v| v.as_i64()).map_or("None".to_string(), |n| n.to_string());
        let title = s.get("title").and_then(|v| v.as_str()).unwrap_or("None");
        json!(format!("#{num} {title}"))
    });
    json!({"id": e.get("id"), "kind": e.get("kind"), "title": txt("title"), "body": txt("body"), "status": txt("status"),
           "session_id": e.get("session_id"), "session": label.unwrap_or(Value::Null),
           "created_at": py_isoformat(e.get("created_at")), "updated_at": py_isoformat(e.get("updated_at"))})
}

/// `_clean_text(body, key, limit)`: Ok(None) when absent; Err for one too long (Python's 400) or read through str() its own way
pub(super) fn hub_clean(body: &Map<String, Value>, key: &str, limit: usize) -> Result<Option<String>, ()> {
    if !body.contains_key(key) {
        return Ok(None);
    }
    let v = strip(&cs_text(body.get(key), "")?);
    if v.chars().count() > limit {
        return Err(());
    }
    Ok(Some(v))
}

/// `_session_choice(body, allowed)`: Ok(None) absent, Ok(Some(0)) clear, Ok(Some(id)); Err = Python's 400
pub(super) fn hub_session_choice(body: &Map<String, Value>, sessions: &[Map<String, Value>]) -> Result<Option<i64>, ()> {
    if !body.contains_key("session_id") {
        return Ok(None);
    }
    let sid = match body.get("session_id") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => return Ok(Some(0)),
        Some(Value::String(t)) if t.is_empty() => return Ok(Some(0)),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => return Ok(Some(0)),
        Some(v) => comp_int(Some(v), i64::MIN, i64::MAX).ok_or(())?,
    };
    if !sessions.iter().any(|s| s.get("id").and_then(|i| i.as_i64()) == Some(sid)) {
        return Err(());
    }
    Ok(Some(sid))
}

pub(super) const GOAL_STATUSES: [&str; 4] = ["active", "achieved", "failed", "dropped"];

pub(super) fn hub_entry_create(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let body = hub_body(c)?;
    let kind = match body.get("kind") {
        None => "journal",
        Some(Value::String(k)) if k == "journal" || k == "goal" => k.as_str(),
        _ => return None,
    };
    let title = hub_clean(&body, "title", 200).ok()?.unwrap_or_default();
    let text = hub_clean(&body, "body", 20000).ok()?.unwrap_or_default();
    if title.is_empty() && text.is_empty() {
        return None;
    }
    let sessions = hub_party_sessions(c, &pc)?;
    let (status, sid) = if kind == "goal" {
        let st = match body.get("status") {
            None => "active",
            Some(Value::String(t)) if GOAL_STATUSES.contains(&t.as_str()) => t.as_str(),
            _ => return None,
        };
        (st.to_string(), Sql::Null)
    } else {
        let ch = hub_session_choice(&body, &sessions).ok()?;
        (String::new(), ch.filter(|n| *n != 0).map_or(Sql::Null, Sql::Integer))
    };
    let id = orm::insert(&c.db, "character_journal_entries", &[("world_id", Sql::Integer(pc.get("world_id")?.as_i64()?)), ("character_id", Sql::Integer(ids[0])),
        ("kind", s(kind)), ("title", s(&title)), ("body", s(&text)), ("status", s(&status)), ("session_id", sid)])?;
    let e = row(&c.db, "SELECT * FROM character_journal_entries WHERE id = ?1", id)?;
    json_response(&hub_entry_out(&e, &sessions))
}

pub(super) fn hub_owned_entry(c: &Ctx, pc_id: i64, entry_id: i64) -> Option<Map<String, Value>> {
    let e = row(&c.db, "SELECT * FROM character_journal_entries WHERE id = ?1", entry_id)?;
    (e.get("character_id")?.as_i64()? == pc_id).then_some(e)
}

pub(super) fn hub_entry_update(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let pc = hub_owned_pc(c, ids[0])?;
    let e = hub_owned_entry(c, ids[0], ids[1])?;
    let body = hub_body(c)?;
    let title = hub_clean(&body, "title", 200).ok()?;
    let text = hub_clean(&body, "body", 20000).ok()?;
    let txt = |k: &str| e.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let new_title = title.or_else(|| txt("title"));
    let new_text = text.or_else(|| txt("body"));
    if new_title.as_deref().unwrap_or("").is_empty() && new_text.as_deref().unwrap_or("").is_empty() {
        return None;
    }
    let kind = e.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let mut set: Vec<(&str, Sql)> = vec![];
    if body.contains_key("status") {
        let st = body.get("status").and_then(|v| v.as_str()).filter(|t| GOAL_STATUSES.contains(t));
        if kind != "goal" || st.is_none() {
            return None;
        }
        set.push(("status", s(st?)));
    }
    let sessions = hub_party_sessions(c, &pc)?;
    if body.contains_key("session_id") {
        if kind != "journal" {
            return None;
        }
        let ch = hub_session_choice(&body, &sessions).ok()??;
        set.push(("session_id", if ch == 0 { Sql::Null } else { Sql::Integer(ch) }));
    }
    set.push(("title", new_title.map_or(Sql::Null, |t| s(&t))));
    set.push(("body", new_text.map_or(Sql::Null, |t| s(&t))));
    orm::update(&c.db, "character_journal_entries", ids[1], &set)?;
    let e = row(&c.db, "SELECT * FROM character_journal_entries WHERE id = ?1", ids[1])?;
    json_response(&hub_entry_out(&e, &sessions))
}

pub(super) fn hub_entry_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    hub_owned_pc(c, ids[0])?;
    hub_owned_entry(c, ids[0], ids[1])?;
    c.db.execute("DELETE FROM character_journal_entries WHERE id = ?1", [ids[1]]).ok()?;
    json_response(&json!({"ok": true}))
}
