//! what the table sees of a schematic (app/schematic_payload.py player_scene, main.py _schematic_player_payload)
use super::*;

// ── what the table sees of a schematic (app/schematic_payload.py player_scene, main.py _schematic_player_payload) ──

/// The player view of a schematic: everything the player view, view.json and the TV's data.json send
pub struct PlayerScene {
    pub visible: Vec<Value>,
    pub image_url: Option<String>,
    pub fog_part: Map<String, Value>,
    pub own_pc_id: Value,
    pub own_pc_ids: Vec<i64>,
    pub own_pc_currency: Value,
    pub active_combatant_id: Value,
    pub combat_round: Value,
    pub scene_rev: Value,
    pub combat_rev: Value,
    pub physics: Value,
}

/// `player_scene` + `_schematic_player_payload`; None for strict secrecy (what the party has seen is computed and recorded: Python's)
/// and for stored JSON Python reads its own way. `viewer` = (user id, is_gm); None = the TV (no own characters).
pub fn player_scene(db: &Connection, sc: &Map<String, Value>, viewer: Option<(i64, bool)>) -> Option<PlayerScene> {
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let Value::Array(elements) = canonical_json(raw)? else { return None };
    // player_visible
    let visible: Vec<Value> = elements.iter().filter(|el| {
        let Some(o) = el.as_object() else { return false };
        !py_truthy(o.get("hidden")) && (o.get("type").and_then(|t| t.as_str()) != Some("token") || o.get("visible_to_players").map_or(true, |v| py_truthy(Some(v))))
    }).cloned().collect();
    if elements.iter().any(|el| el.as_object().is_some_and(|o| o.get("type").is_some_and(|t| t.is_array() || t.is_object()))) {
        return None;
    }
    // words inside a label or a note follow the same rules as entry text; the GM's own preview keeps them, the TV is the table's
    let audience = match viewer {
        Some((_, true)) => crate::audience::Viewer::Gm,
        Some((uid, false)) => crate::audience::Viewer::Player(uid),
        None => crate::audience::Viewer::Table,
    };
    let visible: Vec<Value> = visible.iter().map(|el| crate::audience::value_text_for(el, audience)).collect();
    // fog_payload
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    let strict = fog["enabled"] == json!(true) && fog["strict"] == json!(true);
    let darkness = fog["darkness"].as_f64()?;
    let active = fog["enabled"] == json!(true) || darkness > 0.0;
    let mut walls = vec![];
    let stored_walls = sc_load(sc, "walls_json", true)?.as_array()?.clone();
    if !active {
        for w in stored_walls.iter().filter_map(|w| w.as_object()) {
            let kind = w.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            if !matches!(kind, "door" | "window" | "secret") {
                continue;
            }
            if w.get("breakable") != Some(&Value::Bool(true)) {
                continue;
            }
            let state = w.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
            if kind == "secret" && state != "broken" {
                continue;
            }
            walls.push(json!({
                "id": w.get("id").cloned().unwrap_or(Value::Null),
                "pts": w.get("pts").cloned().unwrap_or(json!([])),
                "kind": if kind == "secret" { "door" } else { kind },
                "state": state,
                "breakable": true
            }));
        }
    }
    if active {
        for w in sc_load(sc, "walls_json", true)?.as_array()? {
            let Some(w) = w.as_object() else { continue };
            if w.get("kind").and_then(|v| v.as_str()) == Some("secret") {
                let (id, pts) = (w.get("id").cloned().unwrap_or(Value::Null), w.get("pts").cloned().unwrap_or(Value::Null));
                let state = w.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
                walls.push(if state == "broken" {
                    json!({"id": id, "pts": pts, "kind": "door", "state": "broken", "breakable": true})
                } else if state == "open" {
                    json!({"id": id, "pts": pts, "kind": "door", "state": "open"})
                } else {
                    json!({"id": id, "pts": pts, "kind": "wall"})
                });
            } else {
                let mut m = Map::new();
                for k in ["id", "pts", "kind", "state"] {
                    if let Some(v) = w.get(k) {
                        m.insert(k.into(), v.clone());
                    }
                }
                walls.push(Value::Object(m));
            }
        }
    }
    let mut lights = vec![];
    if darkness > 0.0 {
        let stored = sc_load(sc, "lights_json", true)?;
        let (all, _) = clean_lights(stored.as_array()?, sc)?;
        for l in all.into_iter().filter(|l| l["on"] == json!(true)) {
            let mut m = Map::new();
            for k in ["id", "x", "y", "range", "color", "intensity"] {
                m.insert(k.into(), l[k].clone());
            }
            lights.push(Value::Object(m));
        }
    }
    let mut image_url = sc.get("image_url").and_then(|v| v.as_str()).map(str::to_string);
    let mut visible = visible;
    let mut explored = None;
    let rooms = sc_load(sc, "rooms_json", false).unwrap_or(json!({}));
    let walls_for_physics = sc_load(sc, "walls_json", true).unwrap_or(json!([]));
    let physics_graph = crate::map_physics::derive_graph(&rooms, &walls_for_physics);
    let mut physics_state = crate::map_physics::PhysicsState::safe_normalize_json(
        sc.get("physics_json").and_then(Value::as_str)
    );
    physics_state.synchronize_rooms(&physics_graph);
    let mut physics_allowed = None::<std::collections::BTreeSet<String>>;
    if strict {
        // strict secrecy (app/map_strict.py): only what the party has seen; the view records newly explored squares
        let (view, record) = crate::strict::compute(sc, &elements, &fog)?;
        if let Some(rec) = record {
            let _ = db.execute("UPDATE main.schematics SET explored_json = ?1 WHERE id = ?2", rusqlite::params![rec, sc.get("id")?.as_i64()?]);
        }
        let mut allowed = std::collections::BTreeSet::new();
        for node in &physics_graph.nodes {
            if view.touches(node.x, node.y, node.x + node.w, node.y + node.h, false) {
                allowed.insert(node.id.clone());
            }
        }
        physics_allowed = Some(allowed);
        visible = crate::strict::filter_elements(visible, &view);
        walls = crate::strict::filter_walls(walls, &view)?;
        lights = crate::strict::filter_lights(lights, &view);
        let runs = view.runs();
        if image_url.as_deref().is_some_and(|u| !u.is_empty()) {
            image_url = Some(crate::strict::masked_image_url(sc.get("slug")?.as_str()?, &runs["runs"]));
        }
        explored = Some(runs);
    }
    let physics = crate::map_physics::player_overlay(
        &physics_state,
        &physics_graph,
        physics_allowed.as_ref(),
    );
    let mut fog_part = Map::new();
    fog_part.insert("fog".into(), Value::Object(fog));
    fog_part.insert("walls".into(), Value::Array(walls));
    fog_part.insert("lights".into(), Value::Array(lights));
    if let Some(e) = explored {
        fog_part.insert("explored".into(), e);
    }
    // the viewer's own characters (a player's)
    let (mut own_pc_id, mut own_pc_ids, mut own_pc_currency) = (Value::Null, vec![], json!([]));
    if let Some((uid, false)) = viewer {
        if !elements.iter().all(|e| e.is_object()) {
            return None; // _active_own_pc's e.get on a non-object: Python's error
        }
        let wid = sc.get("world_id")?.as_i64()?;
        let mut st = db.prepare_cached("SELECT * FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 ORDER BY id").ok()?;
        let own: Vec<Map<String, Value>> = st.query_map([wid, uid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
        own_pc_ids = own.iter().filter_map(|p| p.get("id").and_then(|v| v.as_i64())).collect();
        let on_map: Vec<i64> = elements.iter().filter_map(|e| e.as_object())
            .filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("token") && py_truthy(e.get("pc_id")))
            .filter_map(|e| e.get("pc_id")?.as_i64()).collect();
        if let Some(pc) = own.iter().find(|p| p.get("id").and_then(|v| v.as_i64()).is_some_and(|i| on_map.contains(&i))).or(own.first()) {
            own_pc_id = pc.get("id")?.clone();
            let raw = pc.get("currency_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
            own_pc_currency = canonical_json(raw)?;
        }
    }
    // the linked fight's active combatant
    let (mut active_combatant_id, mut combat_round) = (Value::Null, Value::Null);
    let mut combat_rev = Value::Null;
    if let Some(cs_id) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0) {
        if let Ok(cs) = db.query_row("SELECT * FROM combat_sessions WHERE id = ?1", [cs_id], |r| crate::layout::row_map(r)) {
            combat_round = cs.get("round_num").cloned().unwrap_or(Value::Null);
            combat_rev = cs.get("rev").cloned().unwrap_or(json!(0));
            let f = Fight::load(cs)?;
            if let Some(i) = f.current()? {
                active_combatant_id = f.combatants[i].get("id").cloned().unwrap_or(Value::Null);
            }
        }
    }
    let scene_rev = sc.get("scene_rev").cloned().unwrap_or(json!(0));
    Some(PlayerScene { visible, image_url, fog_part, own_pc_id, own_pc_ids, own_pc_currency,
        active_combatant_id, combat_round, scene_rev, combat_rev, physics })
}

pub fn safe_image(url: &str) -> String {
    safe_image_url(Some(&json!(url)))
}

/// `combat._candidates(world)`'s payloads: (characters, creatures) the fight pickers offer; a character on a custom system (its vital
/// track) makes it Python's
pub fn combat_candidates(db: &Connection, wid: i64) -> Option<(Vec<Value>, Vec<Value>)> {
    let rows = |sql: &str| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(sql).ok()?;
        let r = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
        Some(r)
    };
    let mut pcs = vec![];
    for pc in rows("SELECT * FROM player_characters WHERE world_id = ?1 ORDER BY name")? {
        let (_, shock, _, _, _) = pc_maxima(db, &pc)?;
        let (hp, max_hp, res) = pc_fight_numbers(db, &pc)?;
        let conds: Vec<Value> = match serde_json::from_str::<Value>(pc.get("conditions_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
            Ok(Value::Array(a)) => a.into_iter().filter(|x| x.is_string()).collect(),
            _ => vec![],
        };
        let stats = stat_values(&pc)?;
        let get = |k: &str| stats.iter().find(|(id, _)| id == k).map_or(0, |(_, v)| *v);
        pcs.push(json!({"id": pc.get("id"), "name": pc.get("name"), "max_hp": max_hp, "hp": hp, "max_shock": shock,
            "shock": col_int(&pc, "shock_current"), "conditions": conds, "portrait_url": pc.get("portrait_url").and_then(|v| v.as_str()).unwrap_or(""),
            "res": res, "speed": get("dex") + get("itu")}));
    }
    let mut ents = vec![];
    for e in rows("SELECT * FROM entities WHERE world_id = ?1 AND kind IN ('character', 'creature') ORDER BY name")? {
        let pre = entity_combatant(&e)?;
        ents.push(json!({"id": e.get("id"), "name": e.get("name"), "kind": e.get("kind"), "max_hp": pre["max_hp"], "armor": pre["armor"],
            "speed": pre["init_bonus"], "image_url": e.get("image_url").and_then(|v| v.as_str()).unwrap_or("")}));
    }
    Some((pcs, ents))
}

/// The active combatant and round of a fight (`combat_turns.active_combatant_id`, `round_num`)
pub fn fight_now(db: &Connection, cs_id: i64) -> Option<Option<(Map<String, Value>, Value, Value)>> {
    let Ok(cs) = db.query_row("SELECT * FROM combat_sessions WHERE id = ?1", [cs_id], |r| crate::layout::row_map(r)) else { return Some(None) };
    let round = cs.get("round_num").cloned().unwrap_or(Value::Null);
    let f = Fight::load(cs.clone())?;
    let active = match f.current()? {
        Some(i) => f.combatants[i].get("id").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    Some(Some((cs, active, round)))
}

/// `combat._full_state(cs)`: everything the GM's tracker holds (None for stored JSON Python reads its own way)
pub fn combat_full_state(cs: &Map<String, Value>) -> Option<Value> {
    let log = match serde_json::from_str::<Value>(cs.get("log_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]")) {
        Ok(Value::Array(a)) => Value::Array(a),
        Ok(_) => json!([]),
        Err(_) => return None, // a NaN serde cannot read, or the [] Python falls back to: not worth telling apart
    };
    let f = Fight::load(cs.clone())?;
    let active = match f.current()? {
        Some(i) => f.combatants[i].get("id").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    let or = |k: &str, d: i64| cs.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(d);
    Some(json!({"combatants": f.combatants, "round_num": or("round_num", 1), "active_idx": or("active_idx", 0), "active_id": active,
        "rev": or("rev", 0), "name": cs.get("name"), "ruleset": cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or(""),
        "turn": Value::Object(f.turn.clone()), "log": log}))
}

/// `combat._player_state(cs)` (`combat_state.player_view`): what a player may know of a fight - enemies as "Enemy A" with a word for
/// their health, a GM-hidden combatant not mentioned (None for values Python reads its own way)
pub fn combat_player_state(cs: &Map<String, Value>) -> Option<Value> {
    let f = Fight::load(cs.clone())?;
    let order: Vec<usize> = if f.fluid { (0..f.combatants.len()).collect() } else { f.order()? };
    let active_id = match f.current()? {
        Some(i) => f.combatants[i].get("id").cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    let acted: Vec<String> = if f.fluid { f.acted() } else { vec![] };
    let picker = if f.fluid { f.turn["picker"].clone() } else { Value::Null };
    let letter = |n: usize| -> String {
        let (mut s, mut n) = (String::new(), n + 1);
        while n > 0 {
            let r = (n - 1) % 26;
            n = (n - 1) / 26;
            s.insert(0, (b'A' + r as u8) as char);
        }
        s
    };
    let (mut rows, mut enemy_n, mut seen_pick, mut shown_active) = (vec![], 0usize, Value::from(""), Value::Null);
    for &i in &order {
        let c = f.combatants[i].as_object()?;
        let id = c.get("id").cloned().unwrap_or(Value::Null);
        if id.is_array() || id.is_object() {
            return None; // `in acted` of an unhashable id: Python's error
        }
        let is_enemy = c.get("source").and_then(|v| v.as_str()) != Some("pc");
        let label = is_enemy.then(|| {
            enemy_n += 1;
            letter(enemy_n - 1)
        });
        let visible = c.get("visible").map_or(true, |v| py_truthy(Some(v)));
        if id == picker && visible && !is_enemy {
            seen_pick = match c.get("name") {
                Some(v) if py_truthy(Some(v)) => v.clone(),
                _ => json!(""),
            };
        }
        if !active_id.is_null() && id == active_id && visible {
            shown_active = active_id.clone();
        }
        if !visible {
            continue;
        }
        let (max_hp, hp) = (cs_int(c.get("max_hp"), 0, 0, i64::MAX).ok()?, cs_int(c.get("hp"), 0, 0, i64::MAX).ok()?);
        let state = if c.get("status").and_then(|v| v.as_str()) == Some("dead") || (max_hp > 0 && hp <= 0) {
            "Down"
        } else if max_hp <= 0 || hp >= max_hp {
            "Unhurt"
        } else if hp * 2 <= max_hp {
            "Bloodied"
        } else {
            "Hurt"
        };
        let is_acted = id.as_str().is_some_and(|s| acted.iter().any(|a| a == s));
        let mut row = Map::new();
        row.insert("id".into(), id.clone());
        row.insert("active".into(), json!(id == active_id));
        row.insert("acted".into(), json!(is_acted));
        row.insert("state".into(), json!(state));
        if is_enemy {
            row.insert("kind".into(), json!("enemy"));
            let name = if py_truthy(c.get("name_known")) { c.get("name").cloned().unwrap_or(Value::Null) } else { json!(format!("Enemy {}", label?)) };
            row.insert("name".into(), name);
        } else {
            row.insert("kind".into(), json!("pc"));
            row.insert("name".into(), c.get("name").cloned().unwrap_or(Value::Null));
            for (k, out) in [("hp", "hp"), ("max_hp", "max_hp"), ("shock", "shock"), ("max_shock", "max_shock")] {
                row.insert(out.into(), c.get(k).cloned().unwrap_or(json!(0)));
            }
            let conds = match c.get("conditions") {
                Some(Value::Array(a)) => Value::Array(a.clone()),
                v if !py_truthy(v) => json!([]),
                _ => return None, // list() of a string or an object: Python's
            };
            row.insert("conditions".into(), conds);
        }
        rows.push(Value::Object(row));
    }
    let or = |k: &str, d: i64| cs.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(d);
    let combatants: Vec<Value> = order.iter().map(|&i| {
        let c = &f.combatants[i];
        json!({"id": c.get("id").cloned().unwrap_or(Value::Null), "initiative": c.get("initiative").cloned().unwrap_or(json!(0))})
    }).collect();
    Some(json!({"rows": rows, "active_id": shown_active, "picker": seen_pick, "round_num": or("round_num", 1), "rev": or("rev", 0),
        "name": cs.get("name"), "ruleset": cs.get("ruleset").and_then(|v| v.as_str()).unwrap_or(""), "fluid": f.fluid,
        "combatants": combatants, "active_idx": or("active_idx", 0)}))
}
