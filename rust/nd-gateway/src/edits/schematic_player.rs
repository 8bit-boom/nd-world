//! schematic maps, the players' moves (app/main.py schematic_move_own_token / _pickup_item / _buy_item)
use super::*;

// ── schematic maps, the players' moves (app/main.py schematic_move_own_token / _pickup_item / _buy_item) ──
// Python runs each in BEGIN IMMEDIATE so two players racing for one item cannot both get it; every gateway write runs in BEGIN IMMEDIATE
// too, so the same SQLite lock keeps a request on either server from reading the map while the other writes it.

/// The map by slug and its elements (stored as Python wrote them, every element an object), when the viewer may play on it
/// (`_require_schematic_world_access`: a GM, or a member of the map's world)
pub(super) fn sc_for_player(c: &Ctx, slug: &str) -> Option<(Map<String, Value>, Vec<Value>)> {
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    let wid = sc.get("world_id")?.as_i64()?;
    if c.world_id()? != wid {
        return None;
    }
    if py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file")) {
        return None;
    }
    if !c.p.is_gm {
        let member: Option<i64> = c.db.query_row("SELECT id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1", [wid, c.p.user_id], |r| r.get(0)).ok();
        member?;
    }
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let Value::Array(elements) = canonical_json(&raw)? else { return None };
    if !elements.iter().all(|e| e.is_object()) {
        return None;
    }
    Some((sc, elements))
}

pub(super) fn sc_interaction_revisions(c: &Ctx, sc: &Map<String, Value>, body: &Map<String, Value>) -> Option<Result<crate::interactions::Revisions, Response<Body>>> {
    match crate::interactions::revisions(body) {
        Some(revisions) => {
            if revisions.operation_id.is_none() {
                return Some(Err(bad400("operation_id is required")));
            }
            if revisions.scene_rev.is_none() {
                return Some(Err(bad400("scene_rev is required")));
            }
            if !c.p.is_gm {
                let actor_pc_id = body.get("actor_pc_id").and_then(Value::as_i64)
                    .or_else(|| body.get("pc_id").and_then(Value::as_i64));
                let Some(actor_pc_id) = actor_pc_id.filter(|id| *id > 0) else {
                    return Some(Err(bad400("actor_pc_id is required")));
                };
                let wid = sc.get("world_id").and_then(|v| v.as_i64()).unwrap_or(0);
                let owned = c.db.query_row(
                    "SELECT 1 FROM player_characters WHERE id = ?1 AND world_id = ?2 AND owner_user_id = ?3",
                    rusqlite::params![actor_pc_id, wid, c.p.user_id],
                    |_| Ok(()),
                ).is_ok();
                if !owned {
                    return Some(Err(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours")));
                }
            }
            Some(Ok(revisions))
        },
        None => Some(Err(bad400("scene_rev, combat_rev and operation_id must use supported integer/text types"))),
    }
}

pub(super) fn sc_interaction_replay(c: &Ctx, sc: &Map<String, Value>, action: crate::interactions::Action,
                         target: &crate::interactions::Target, revisions: &crate::interactions::Revisions) -> Option<Option<Response<Body>>> {
    let Some(operation_id) = revisions.operation_id.as_deref() else { return Some(None) };
    let _ = crate::startup::ensure_schematic_interactions(&c.db);
    let sid = sc.get("id")?.as_i64()?;
    let stored: Option<(String, String, String, i64, i64, String)> = c.db.query_row(
        "SELECT action, target_kind, target_id, http_status, success, result_json
         FROM schematic_interactions WHERE schematic_id = ?1 AND operation_id = ?2 LIMIT 1",
        rusqlite::params![sid, operation_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
    ).ok();
    let Some((stored_action, stored_kind, stored_target, status, success, result_json)) = stored else { return Some(None) };
    if stored_action != action.as_str()
        || stored_kind != target.kind.as_str()
        || stored_target != target.id {
        let response = crate::ai_more::detail(
            StatusCode::CONFLICT,
            "Operation id was reused for another interaction".to_string(),
        );
        return Some(Some(response));
    }
    let result = match serde_json::from_str::<Value>(&result_json) {
        Ok(value) => value,
        Err(_) => json!({"ok": success != 0}),
    };
    let status = StatusCode::from_u16(status as u16).unwrap_or(StatusCode::OK);
    let mut response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway");
    if result.is_object() {
        response = response.header(header::VARY, "Cookie");
    }
    Some(Some(response.body(Body::from(nd_render::py_dumps_compact(&result))).ok()?))
}

pub(super) fn sc_interaction_audit(c: &Ctx, sc: &Map<String, Value>, action: crate::interactions::Action,
                        target: &crate::interactions::Target, revisions: &crate::interactions::Revisions,
                        status: StatusCode, result: &Value) -> Option<()> {
    let _ = crate::startup::ensure_schematic_interactions(&c.db);
    let sid = sc.get("id")?.as_i64()?;
    let wid = sc.get("world_id")?.as_i64()?;
    let operation_id = revisions.operation_id.clone().unwrap_or_else(|| {
        format!("auto-{:08x}-{:08x}-{}", c.p.user_id, sid, rand::random::<u32>())
    });
    let combat_rev = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)
        .and_then(|id| row(&c.db, "SELECT rev FROM combat_sessions WHERE id = ?1", id))
        .and_then(|combat| combat.get("rev").and_then(|v| v.as_i64()))
        .unwrap_or(revisions.combat_rev.unwrap_or(0));
    let scene_rev = scene_rev(sc);
    c.db.execute(
        "INSERT INTO main.schematic_interactions (
            world_id, schematic_id, actor_user_id, operation_id, action, target_kind, target_id,
            scene_rev, combat_rev, http_status, success, status, request_json, result_json, created_at
        ) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
        rusqlite::params![
            wid,
            sid,
            c.p.user_id,
            operation_id,
            action.as_str(),
            target.kind.as_str(),
            target.id,
            scene_rev,
            combat_rev,
            status.as_u16() as i64,
            status.is_success() as i64,
            if status.is_success() { "ok" } else { "error" },
            nd_render::py_dumps(&json!({
            "action": action.as_str(),
            "target_kind": target.kind.as_str(),
            "target_id": target.id
        })),
            nd_render::py_dumps(result),
            orm::now_stamp()
        ],
    ).ok()?;
    Some(())
}

pub(super) fn sc_interaction_stale(c: &Ctx, sc: &Map<String, Value>, revisions: &crate::interactions::Revisions,
                        combat_detail: bool) -> Option<Option<Response<Body>>> {
    if combat_detail && revisions.combat_rev.is_none() {
        return Some(Some(bad400("combat_rev is required")));
    }
    let current_scene = scene_rev(sc);
    if crate::interactions::stale_scene(revisions.scene_rev, current_scene) {
        let mut current = stale_scene_payload(c, sc, None);
        current.insert("detail".into(), json!("This scene changed while you were editing it."));
        return Some(Some(stale_conflict_response(&current)));
    }
    if let Some(sent_combat) = revisions.combat_rev {
        if let Some(cid) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0) {
            if let Some(combat) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cid) {
                let current_combat = combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0);
                if crate::interactions::stale_combat(Some(sent_combat), current_combat) {
                    let mut current = stale_scene_payload(c, sc, Some(&combat));
                    current.insert("detail".into(), json!(if combat_detail {
                        "This encounter changed while you were editing it."
                    } else {
                        "This scene changed while you were editing it."
                    }));
                    return Some(Some(stale_conflict_response(&current)));
                }
            }
        }
    }
    Some(None)
}

pub(super) fn stale_scene_payload(c: &Ctx, sc: &Map<String, Value>, combat: Option<&Map<String, Value>>) -> Map<String, Value> {
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let mut elements = serde_json::from_str::<Value>(raw).unwrap_or(json!([]));
    let mut walls = sc.get("walls_json").and_then(|v| v.as_str()).and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or(json!([]));
    let mut combatants = combat.and_then(|c| c.get("combatants_json").and_then(|v| v.as_str()))
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok()).unwrap_or(json!([]));
    if !c.p.is_gm {
        if let Value::Array(list) = &elements {
            let public_elements: Vec<Value> = list.iter().filter(|element| {
                let Some(element) = element.as_object() else { return false };
                if py_truthy(element.get("hidden")) || py_truthy(element.get("locked")) {
                    return false;
                }
                element.get("visible_to_players").is_none_or(|v| py_truthy(Some(v)))
            }).cloned().collect();
            match sc_strict_view(sc, list) {
                Some(Some(view)) => elements = json!(crate::strict::filter_elements(public_elements, &view)),
                Some(None) => elements = json!(public_elements),
                None => elements = json!([]),
            }
            // a player's words follow the entry rules (an assistant edits the map, and may save these back)
            if !c.is_assistant() {
                elements = crate::audience::value_text_for(&elements, crate::audience::Viewer::Player(c.p.user_id));
            }
        }
        if let Value::Array(list) = &walls {
            let public_walls: Vec<Value> = list.iter().filter_map(|wall| {
                let wall = wall.as_object()?;
                let kind = wall.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                let state = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
                if kind == "secret" && state == "closed" {
                    None
                } else {
                    Some(Value::Object(wall.clone()))
                }
            }).collect();
            match sc_strict_view(sc, list) {
                Some(Some(view)) => walls = json!(crate::strict::filter_walls(public_walls, &view).unwrap_or_default()),
                Some(None) => walls = json!(public_walls),
                None => walls = json!([]),
            }
        }
        if let Some(combat) = combat {
            combatants = combat_player_state(combat).unwrap_or(json!([]));
        }
    }
    let cs_rev = combat.and_then(|c| c.get("rev").and_then(|v| v.as_i64())).unwrap_or(0);
    let mut current = Map::new();
    current.insert("scene_rev".into(), json!(scene_rev(sc)));
    current.insert("combat_rev".into(), json!(cs_rev));
    current.insert("elements".into(), elements);
    current.insert("walls".into(), walls);
    current.insert("combatants".into(), combatants);
    current
}

pub(super) fn stale_conflict_response(current: &Map<String, Value>) -> Response<Body> {
    Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&Value::Object(current.clone())))).unwrap_or_else(|_| crate::idpages::refusal(409))
}

pub(super) fn sc_strict_view(sc: &Map<String, Value>, elements: &[Value]) -> Option<Option<strict::View>> {
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    if fog["enabled"] != json!(true) || fog["strict"] != json!(true) {
        return Some(None);
    }
    let (view, _) = crate::strict::compute(sc, elements, &fog)?;
    Some(Some(view))
}

pub(super) fn sc_interaction_element_visible(c: &Ctx, sc: &Map<String, Value>, elements: &[Value], element: &Map<String, Value>) -> bool {
    if c.p.is_gm {
        return true;
    }
    if py_truthy(element.get("hidden")) || py_truthy(element.get("locked")) {
        return false;
    }
    if element.get("visible_to_players").is_some_and(|v| !py_truthy(Some(v))) {
        return false;
    }
    match sc_strict_view(sc, elements) {
        Some(Some(view)) => strict::filter_elements(vec![Value::Object(element.clone())], &view).len() == 1,
        Some(None) => true,
        None => false,
    }
}

pub(super) fn sc_interaction_wall_visible(c: &Ctx, sc: &Map<String, Value>, elements: &[Value], wall: &Map<String, Value>) -> bool {
    if c.p.is_gm {
        return true;
    }
    let kind = wall.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    let state = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
    if kind == "secret" && state == "closed" {
        return false;
    }
    if wall.get("locked").is_some_and(|v| py_truthy(Some(v))) {
        return false;
    }
    match sc_strict_view(sc, elements) {
        Some(Some(view)) => strict::filter_walls(vec![Value::Object(wall.clone())], &view).is_some_and(|v| !v.is_empty()),
        Some(None) => true,
        None => false,
    }
}

pub(super) fn sc_interaction_position_visible(c: &Ctx, sc: &Map<String, Value>, elements: &[Value], x: f64, y: f64) -> bool {
    if c.p.is_gm {
        return true;
    }
    match sc_strict_view(sc, elements) {
        Some(Some(view)) => view.touches(x, y, x, y, true),
        Some(None) => true,
        None => false,
    }
}

pub(super) fn sc_interactions_audit(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let _ = crate::startup::ensure_schematic_interactions(&c.db);
    let sid = sc.get("id")?.as_i64()?;
    let mut st = c.db.prepare_cached(
        "SELECT id, world_id, schematic_id, actor_user_id, operation_id, action, target_kind, target_id,
                scene_rev, combat_rev, http_status, success, status, request_json, result_json, created_at
         FROM schematic_interactions WHERE schematic_id = ?1 ORDER BY id DESC LIMIT 200",
    ).ok()?;
    let rows = st.query_map([sid], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?,
            "world_id": r.get::<_, i64>(1)?,
            "schematic_id": r.get::<_, i64>(2)?,
            "actor_user_id": r.get::<_, i64>(3)?,
            "operation_id": r.get::<_, String>(4)?,
            "action": r.get::<_, String>(5)?,
            "target_kind": r.get::<_, String>(6)?,
            "target_id": r.get::<_, String>(7)?,
            "scene_rev": r.get::<_, i64>(8)?,
            "combat_rev": r.get::<_, i64>(9)?,
            "http_status": r.get::<_, i64>(10)?,
            "success": r.get::<_, i64>(11)? != 0,
            "status": r.get::<_, String>(12)?,
            "request": serde_json::from_str::<Value>(&r.get::<_, String>(13)?).unwrap_or(json!({})),
            "result": serde_json::from_str::<Value>(&r.get::<_, String>(14)?).unwrap_or(json!({})),
            "created_at": r.get::<_, String>(15)?
        }))
    }).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    json_response(&json!({
        "ok": true,
        "count": rows.len(),
        "interactions": rows.clone(),
        "audit": rows.clone(),
        "rows": rows
    }))
}

/// `map_walls._map_for_edit`: the active world's schematic (not an uploaded HTML map), when the viewer may edit Maps
/// `map_walls._map_for_edit` with its refusals: the map to edit (Ok), or Python's answer (Err: no world 404 "No world selected", a map of
/// another world / none / an HTML map 404, no edit right 403); None when it must be Python's
pub(super) fn sc_gate(c: &Ctx, slug: &str) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let detail = crate::ai_more::detail;
    let Some(wid) = c.world_id() else { return Some(Err(detail(StatusCode::NOT_FOUND, "No world selected"))) };
    let Ok(sc) = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if sc.get("world_id")?.as_i64() != Some(wid) || (py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file"))) {
        return Some(Err(crate::idpages::refusal(404)));
    }
    if !c.can_edit_section("maps")? {
        return Some(Err(crate::idpages::refusal(403)));
    }
    Some(Ok(sc))
}

/// Python's 400 for a body `_json_body_raw` cannot read; Ok(the parsed body), Err(its refusal); None to decline
pub(super) fn sc_body(c: &Ctx) -> Option<Result<Value, Response<Body>>> {
    match json_parse_refusal(c.body, "Invalid JSON", None)? {
        Some(r) => Some(Err(r)),
        None => Some(Ok(c.json_value()?)),
    }
}

pub(super) fn bad400(m: &str) -> Response<Body> {
    crate::ai_more::detail(StatusCode::BAD_REQUEST, m.to_string())
}

pub(super) fn schematic_floor_group(db: &Connection, schematic_id: i64) -> Option<String> {
    db.query_row(
        "SELECT group_id FROM schematic_floors WHERE schematic_id = ?1",
        [schematic_id],
        |r| r.get(0),
    )
    .ok()
}

pub fn schematic_floor_navigation(db: &Connection, sc: &Map<String, Value>) -> Option<Vec<Value>> {
    let (Some(sid), Some(wid), Some(slug)) = (
        sc.get("id").and_then(Value::as_i64),
        sc.get("world_id").and_then(Value::as_i64),
        sc.get("slug").and_then(Value::as_str),
    ) else {
        return None;
    };
    let Some(group) = schematic_floor_group(db, sid) else {
        return Some(vec![json!({
            "slug": slug,
            "label": "Floor 1",
            "selected": true
        })]);
    };
    let mut st = db.prepare_cached(
        "SELECT s.slug, f.label FROM schematic_floors f
         JOIN schematics s ON s.id = f.schematic_id
         WHERE f.world_id = ?1 AND f.group_id = ?2 AND s.is_html = 0
         ORDER BY f.floor_order, s.id",
    ).ok()?;
    let floors = st
        .query_map(rusqlite::params![wid, group], |r| {
            let floor_slug: String = r.get(0)?;
            let label: String = r.get(1)?;
            Ok(json!({
                "slug": floor_slug,
                "label": label,
                "selected": floor_slug == slug
            }))
        })
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (!floors.is_empty()).then_some(floors)
}

pub(super) fn floor_slug_of(text: &str) -> String {
    py_slug(text, 256).filter(|v| !v.is_empty()).unwrap_or_else(|| "floor".into())
}

#[cfg(test)]
mod floor_slug_tests {
    use super::floor_slug_of;

    #[test]
    fn non_ascii_floor_names_get_a_usable_slug() {
        assert_eq!(floor_slug_of("Таверна - Подвал"), "floor");
        assert_eq!(floor_slug_of("Tavern - Cellar"), "tavern-cellar");
        assert_eq!(floor_slug_of("Таверна - Floor 2"), "floor-2");
    }
}

pub(super) fn sc_add_floor(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let body = c.json()?;
    let sc = sc_for_manager(c, slug)?;
    let wid = sc.get("world_id")?.as_i64()?;
    if Some(wid) != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    let label = body.get("label").and_then(Value::as_str).unwrap_or("").trim();
    if label.is_empty() || label.chars().count() > 80 || label.chars().any(char::is_control) {
        return Some(bad400("Floor name must be 1–80 characters"));
    }
    let sid = sc.get("id")?.as_i64()?;
    let group = match schematic_floor_group(&c.db, sid) {
        Some(group) => group,
        None => {
            c.db.execute(
                "INSERT INTO schematic_floors (schematic_id, world_id, group_id, floor_order, label)
                 VALUES (?1, ?2, ?3, 1, 'Floor 1')",
                rusqlite::params![sid, wid, slug],
            ).ok()?;
            slug.to_string()
        }
    };
    let next_order: i64 = c.db.query_row(
        "SELECT COALESCE(MAX(floor_order), 0) + 1 FROM schematic_floors
         WHERE world_id = ?1 AND group_id = ?2",
        rusqlite::params![wid, group],
        |r| r.get(0),
    ).ok()?;
    let name = format!(
        "{} - {}",
        sc.get("name").and_then(Value::as_str).unwrap_or("Map"),
        label
    );
    // A name with no ASCII letters or digits (Cyrillic, say) has an empty slug: fall back to "floor".
    let slug_of = floor_slug_of;
    let mut floor_slug = slug_of(&name);
    let mut suffix = 2;
    loop {
        let exists: bool = c.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM schematics WHERE slug = ?1)",
            [&floor_slug],
            |r| r.get(0),
        ).ok()?;
        if !exists {
            break;
        }
        floor_slug = slug_of(&format!("{name}-{suffix}"));
        if floor_slug == "floor" {
            floor_slug = format!("floor-{suffix}");
        }
        suffix += 1;
    }
    let mut fields = vec![
        ("world_id", Sql::Integer(wid)),
        ("name", s(&name)),
        ("slug", s(&floor_slug)),
        ("description", sc.get("description").and_then(Value::as_str).map_or(Sql::Null, |v| Sql::Text(v.to_string()))),
        ("is_html", Sql::Integer(0)),
        ("canvas_width", Sql::Integer(sc.get("canvas_width").and_then(Value::as_i64).unwrap_or(2000))),
        ("canvas_height", Sql::Integer(sc.get("canvas_height").and_then(Value::as_i64).unwrap_or(1500))),
        ("canvas_bg", s(sc.get("canvas_bg").and_then(Value::as_str).unwrap_or("dark"))),
        ("elements_json", s("[]")),
        ("grid_type", s(sc.get("grid_type").and_then(Value::as_str).unwrap_or("none"))),
        ("grid_config_json", s(sc.get("grid_config_json").and_then(Value::as_str).unwrap_or("{}"))),
    ];
    if let Some(folder) = sc.get("folder").and_then(Value::as_str).filter(|v| !v.is_empty()) {
        fields.push(("folder", s(folder)));
    }
    let new_id = orm::insert(&c.db, "schematics", &fields)?;
    c.db.execute(
        "INSERT INTO schematic_floors (schematic_id, world_id, group_id, floor_order, label)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![new_id, wid, group, next_order, label],
    ).ok()?;
    orm::touch(&c.db, wid)?;
    json_response(&json!({
        "ok": true,
        "slug": floor_slug,
        "url": format!("/maps/schematic/{floor_slug}")
    }))
}

pub(super) fn sc_floor_portal(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let body = c.json()?;
    let source = sc_for_manager(c, slug)?;
    let wid = source.get("world_id")?.as_i64()?;
    if Some(wid) != c.world_id() {
        return Some(crate::idpages::refusal(404));
    }
    let source_id = source.get("id")?.as_i64()?;
    let Some(source_group) = schematic_floor_group(&c.db, source_id) else {
        return Some(bad400("Add a floor to this map first; portals link floors of one map group"));
    };
    let destination_slug = body.get("destination_slug")?.as_str()?;
    if destination_slug.is_empty()
        || !destination_slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || destination_slug == slug
    {
        return Some(bad400("Choose another floor in this map group"));
    }
    let destination = c.db.query_row(
        "SELECT * FROM schematics WHERE slug = ?1 AND world_id = ?2 AND is_html = 0",
        rusqlite::params![destination_slug, wid],
        |r| crate::layout::row_map(r),
    ).ok()?;
    let destination_id = destination.get("id")?.as_i64()?;
    if schematic_floor_group(&c.db, destination_id).as_deref() != Some(source_group.as_str()) {
        return Some(bad400("The destination must be another floor in this map group"));
    }
    let finite = |key: &str| body.get(key).and_then(Value::as_f64).filter(|n| n.is_finite());
    let (x, y, destination_x, destination_y) = match (
        finite("x"), finite("y"), finite("destination_x"), finite("destination_y"),
    ) {
        (Some(x), Some(y), Some(dx), Some(dy)) => (x, y, dx, dy),
        _ => return Some(bad400("Portal positions must be finite numbers")),
    };
    let in_bounds = |map: &Map<String, Value>, x: f64, y: f64| {
        x >= 0.0 && y >= 0.0
            && x <= map.get("canvas_width").and_then(Value::as_i64).unwrap_or(2000) as f64
            && y <= map.get("canvas_height").and_then(Value::as_i64).unwrap_or(1500) as f64
    };
    if !in_bounds(&source, x, y) || !in_bounds(&destination, destination_x, destination_y) {
        return Some(bad400("Portal positions must be inside their maps"));
    }
    let label = body.get("label").and_then(Value::as_str).unwrap_or("Stairs").trim();
    if label.is_empty() || label.len() > 60 {
        return Some(bad400("Portal label must be 1–60 characters"));
    }
    let source_name = source.get("name").and_then(Value::as_str).unwrap_or("Previous floor");
    let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_nanos();
    let source_portal_id = format!("floor-portal-{timestamp}-a");
    let destination_portal_id = format!("floor-portal-{timestamp}-b");
    let mut source_elements = parse_elements_json(&source)?;
    let mut destination_elements = parse_elements_json(&destination)?;
    source_elements.push(json!({
        "id": source_portal_id,
        "type": "pin",
        "x": x,
        "y": y,
        "label": label,
        "stroke": "#ffc857",
        "floor_portal": true,
        "destination_slug": destination_slug,
        "destination_x": destination_x,
        "destination_y": destination_y
    }));
    destination_elements.push(json!({
        "id": destination_portal_id,
        "type": "pin",
        "x": destination_x,
        "y": destination_y,
        "label": format!("Return to {source_name}"),
        "stroke": "#ffc857",
        "floor_portal": true,
        "destination_slug": slug,
        "destination_x": x,
        "destination_y": y
    }));
    orm::update(
        &c.db,
        "schematics",
        source_id,
        &[("elements_json", s(&nd_render::py_dumps(&Value::Array(source_elements.clone()))))],
    )?;
    orm::update(
        &c.db,
        "schematics",
        destination_id,
        &[("elements_json", s(&nd_render::py_dumps(&Value::Array(destination_elements))))],
    )?;
    orm::bump_scene(&c.db, source_id, wid)?;
    orm::bump_scene(&c.db, destination_id, wid)?;
    json_response(&json!({
        "ok": true,
        "elements": source_elements,
        "destination_slug": destination_slug
    }))
}

pub(super) fn parse_elements_json(sc: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = sc.get("elements_json").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("[]");
    let Value::Array(elements) = serde_json::from_str(raw).ok()? else { return None };
    elements.iter().all(Value::is_object).then_some(elements)
}

pub fn py_round_pub(x: f64, nd: i32) -> Option<f64> {
    py_round(x, nd)
}

/// `round(x, nd)` where Python's correctly rounded result is certain (a value near a half: Python's)
pub(super) fn py_round(x: f64, nd: i32) -> Option<f64> {
    let k = 10f64.powi(nd);
    let scaled = x * k;
    ((scaled.fract().abs() - 0.5).abs() > 1e-7).then(|| scaled.round() / k)
}

/// `map_walls._num`: a finite JSON number
pub(super) fn wall_num(v: Option<&Value>) -> Option<f64> {
    match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

/// `map_walls.clean_fog`; None when Python's rounding is not certain
pub(crate) fn clean_fog(d: &Map<String, Value>) -> Option<Map<String, Value>> {
    let rng = wall_num(d.get("range"));
    let dark = wall_num(d.get("darkness"));
    let pers = wall_num(d.get("personal"));
    let epoch = match d.get("epoch") {
        Some(Value::Number(n)) if n.is_i64() => n.as_i64().filter(|e| (0..1_000_000_000).contains(e)).unwrap_or(0),
        Some(Value::Number(n)) if n.is_u64() => 0,
        _ => 0,
    };
    let mut out = Map::new();
    out.insert("enabled".into(), json!(d.get("enabled") == Some(&Value::Bool(true))));
    out.insert("range".into(), json!(rng.map_or(0, |r| r.max(0.0).min(100.0).trunc() as i64)));
    out.insert("epoch".into(), json!(epoch));
    out.insert("darkness".into(), json!(match dark { None => 0.0, Some(x) => py_round(x.max(0.0).min(0.95), 2)? }));
    out.insert("personal".into(), json!(if !d.contains_key("personal") { 2.0 } else { match pers { None => 0.0, Some(x) => py_round(x.max(0.0).min(20.0), 1)? } }));
    out.insert("strict".into(), json!(d.get("strict") == Some(&Value::Bool(true))));
    Some(out)
}

/// `_load(raw, default)`: the stored JSON when it has the default's type, else the default; None for text Python reads its own way
/// `schematic_payload.map_is_strict(sc)`: fog on and strict
pub(crate) fn map_is_strict(sc: &Map<String, Value>) -> Option<bool> {
    let fog = clean_fog(sc_load(sc, "fog_json", false)?.as_object()?)?;
    Some(fog["enabled"] == json!(true) && fog["strict"] == json!(true))
}

pub(super) fn sc_load(sc: &Map<String, Value>, col: &str, want_list: bool) -> Option<Value> {
    let raw = sc.get(col).and_then(|v| v.as_str()).unwrap_or("");
    let v = if raw.is_empty() { None } else { canonical_json(raw) };
    if v.is_none() && !raw.is_empty() && serde_json::from_str::<Value>(raw).is_ok() {
        return None;
    }
    Some(match v {
        Some(Value::Array(a)) if want_list => Value::Array(a),
        Some(Value::Object(o)) if !want_list => Value::Object(o),
        _ if want_list => json!([]),
        _ => json!({}),
    })
}

/// `map_walls.clean_lights` -> (lights, warnings); None for what Python spells or rounds its own way
pub(crate) fn clean_lights(data: &[Value], sc: &Map<String, Value>) -> Option<(Vec<Value>, Vec<String>)> {
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64).max(1.0);
    let (cw, ch) = (dim("canvas_width", 2000.0), dim("canvas_height", 1500.0));
    let (mut out, mut warnings, mut seen, mut dropped) = (vec![], vec![], Vec::<String>::new(), 0);
    for (i, l) in data.iter().enumerate() {
        if out.len() >= 60 {
            warnings.push("Only the first 60 lights were kept.".to_string());
            break;
        }
        let Some(l) = l.as_object() else {
            dropped += 1;
            continue;
        };
        let (x, y, r) = (wall_num(l.get("x")), wall_num(l.get("y")), wall_num(l.get("range")));
        let (Some(x), Some(y), Some(r)) = (x, y, r) else {
            dropped += 1;
            continue;
        };
        if r <= 0.0 {
            dropped += 1;
            continue;
        }
        let raw_id = match l.get("id") {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) if n.is_i64() => n.to_string(),
            v if !py_truthy(v) => String::new(),
            _ => return None,
        };
        let mut lid: String = raw_id.chars().filter(|ch| ch.is_ascii_alphanumeric() || "_.:-".contains(*ch)).take(40).collect();
        if lid.is_empty() {
            lid = format!("l{}", i + 1);
        }
        while seen.contains(&lid) {
            lid.push('x');
        }
        seen.push(lid.clone());
        let color = match l.get("color") {
            Some(Value::String(t)) if t.len() == 7 && t.starts_with('#') && t[1..].bytes().all(|b| b.is_ascii_hexdigit()) => t.clone(),
            Some(Value::String(t)) if t.len() == 8 && t.ends_with('\n') => return None, // `$` before a final newline: Python's
            _ => "#ffd9a0".to_string(),
        };
        let k = wall_num(l.get("intensity"));
        let mut m = Map::new();
        m.insert("id".into(), json!(lid));
        m.insert("x".into(), json!(py_round(x.max(0.0).min(cw), 2)?));
        m.insert("y".into(), json!(py_round(y.max(0.0).min(ch), 2)?));
        m.insert("range".into(), json!(py_round(r.max(0.5).min(60.0), 2)?));
        m.insert("color".into(), json!(color));
        m.insert("intensity".into(), json!(match k { None => 1.0, Some(k) => py_round(k.max(0.1).min(1.0), 2)? }));
        m.insert("on".into(), json!(l.get("on") != Some(&Value::Bool(false))));
        m.insert("label".into(), json!(keepsake_text(l.get("label"), 60)?));
        out.push(Value::Object(m));
    }
    if dropped > 0 {
        warnings.push(format!("{dropped} light(s) were skipped because they were not usable."));
    }
    Some((out, warnings))
}

/// `map_walls.clean_walls` -> (walls, warnings); None for what Python spells or rounds its own way
pub(crate) fn clean_walls(data: &[Value], sc: &Map<String, Value>) -> Option<(Vec<Value>, Vec<String>)> {
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64).max(1.0);
    let (cw, ch) = (dim("canvas_width", 2000.0), dim("canvas_height", 1500.0));
    let (mut out, mut warnings, mut total, mut seen, mut dropped) = (vec![], vec![], 0usize, Vec::<String>::new(), 0);
    for (i, w) in data.iter().enumerate() {
        if out.len() >= 5000 {
            warnings.push("Only the first 5000 walls were kept.".to_string());
            break;
        }
        let Some((w, raw_pts)) = w.as_object().and_then(|o| Some((o, o.get("pts")?.as_array()?))) else {
            dropped += 1;
            continue;
        };
        let mut pts: Vec<[f64; 2]> = vec![];
        for p in raw_pts.iter().take(200) {
            let Some(p) = p.as_array().filter(|p| p.len() >= 2) else { continue };
            let (Some(x), Some(y)) = (wall_num(p.first()), wall_num(p.get(1))) else { continue };
            let q = [py_round(x.max(0.0).min(cw), 2)?, py_round(y.max(0.0).min(ch), 2)?];
            if pts.last() != Some(&q) {
                pts.push(q);
            }
        }
        if pts.len() < 2 || total + pts.len() > 20000 {
            dropped += 1;
            continue;
        }
        total += pts.len();
        let kind = match w.get("kind") {
            Some(Value::String(k)) if ["wall", "door", "window", "secret"].contains(&k.as_str()) => k.clone(),
            None | Some(Value::Null) | Some(Value::String(_)) | Some(Value::Number(_)) | Some(Value::Bool(_)) => "wall".to_string(),
            _ => return None,
        };
        let raw_id = match w.get("id") {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) if n.is_i64() => n.to_string(),
            v if !py_truthy(v) => String::new(),
            _ => return None,
        };
        let mut wid: String = raw_id.chars().filter(|ch| ch.is_ascii_alphanumeric() || "_.:-".contains(*ch)).take(40).collect();
        if wid.is_empty() {
            wid = format!("w{}", i + 1);
        }
        while seen.contains(&wid) {
            wid.push('x');
        }
        seen.push(wid.clone());
        let mut item = Map::new();
        item.insert("id".into(), json!(wid));
        item.insert("pts".into(), json!(pts));
        item.insert("kind".into(), json!(kind));
        if kind == "door" || kind == "window" || kind == "secret" {
            let state = match w.get("state").and_then(|v| v.as_str()) {
                Some("open") => "open",
                Some("broken") => "broken",
                _ => "closed",
            };
            item.insert("state".into(), json!(state));
        }
        if w.get("locked") == Some(&Value::Bool(true)) {
            item.insert("locked".into(), json!(true));
        }
        if w.get("breakable") == Some(&Value::Bool(true)) {
            item.insert("breakable".into(), json!(true));
        }
        if let Some(hp) = w.get("hp").and_then(|v| v.as_i64()).filter(|hp| (0..=10000).contains(hp)) {
            item.insert("hp".into(), json!(hp));
        }
        out.push(Value::Object(item));
    }
    if dropped > 0 {
        warnings.push(format!("{dropped} wall(s) were skipped because they were not usable."));
    }
    Some((out, warnings))
}

pub(super) fn sc_walls(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Some(list) = body.get("walls").and_then(|w| w.as_array()) else { return Some(bad400("walls must be a list")) };
    let (walls, warnings) = clean_walls(list, &sc)?;
    let v = Value::Array(walls);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("walls_json", s(&nd_render::py_dumps(&v)))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"walls": v, "warnings": warnings}))
}

/// The editor's own routes check nothing past the GM / Assistant allowlist: the gateway answers only a GM or an Assistant, for a
/// schematic in the active world (anything wider stays Python's)
pub(super) fn sc_for_manager(c: &Ctx, slug: &str) -> Option<Map<String, Value>> {
    if !(c.p.is_gm || c.is_assistant()) {
        return None;
    }
    let sc = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    // Python looks the map up by its slug alone: a GM may write to any world's map; an assistant stays with the world they are in
    (c.p.is_gm || sc.get("world_id")?.as_i64() == c.world_id()).then_some(sc)
}

/// The slug-only routes' first refusal: a GM / assistant naming a map that does not exist gets Python's 404
pub(super) fn sc_missing_404(c: &Ctx, slug: &str) -> Option<Response<Body>> {
    if !(c.p.is_gm || c.is_assistant()) {
        return None;
    }
    let found = c.db.query_row("SELECT 1 FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |_| Ok(())).is_ok();
    (!found).then(|| crate::idpages::refusal(404))
}

pub(super) fn sc_elements(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let body = c.json()?;
    let elements = match body.get("elements") {
        None => vec![],
        Some(Value::Array(a)) if a.iter().all(|e| e.is_object()) => a.clone(),
        _ => return Some(bad400("elements must be a list of objects")),
    };
    let text = nd_render::py_dumps(&Value::Array(elements));
    if text.contains("NaN") || text.contains("Infinity") {
        return None;
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&text))])?;
    let sid = sc.get("id")?.as_i64()?;
    let wid = sc.get("world_id")?.as_i64()?;
    if let Some(cs_id) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0) {
        if let Some(cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) {
            let Value::Array(elements) = serde_json::from_str::<Value>(&text).ok()? else { return None };
            let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &elements, &cs)?;
            if changed {
                orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
                combat_touch(c, &cs)?;
            }
        }
    }
    orm::bump_scene(&c.db, sid, wid)?;
    json_response(&json!({"ok": true}))
}

pub(super) fn sc_grid(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let body = c.json()?;
    let grid = body.get("grid_type").and_then(|v| v.as_str()).filter(|g| ["none", "hex", "square"].contains(g)).unwrap_or("none");
    let config = match body.get("config") {
        Some(Value::Object(o)) => Value::Object(o.clone()),
        _ => json!({}),
    };
    let text = nd_render::py_dumps(&config);
    if text.contains("NaN") || text.contains("Infinity") {
        return None;
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("grid_type", s(grid)), ("grid_config_json", s(&text))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"ok": true}))
}

pub(super) fn sc_link_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let raw = f.get("combat_session_id").unwrap_or("");
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    let t = strip(raw);
    if !t.is_empty() {
        if !t.is_ascii() {
            return None; // other scripts' digits: int() reads them its own way
        }
        // int(text): an optional sign, then digits with single underscores between them; anything else (ASCII) is its ValueError
        let digits = t.strip_prefix(['+', '-']).unwrap_or(&t);
        let grammar = !digits.is_empty() && !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__") && digits.bytes().all(|b| b.is_ascii_digit() || b == b'_');
        if !grammar {
            return Some(bad400("Invalid combat session"));
        }
        if t.len() > 15 {
            return None;
        }
        let n: i64 = digits.replace('_', "").parse().ok()?;
        let cs_id = if t.starts_with('-') { -n } else { n };
        let Ok(found) = c.db.query_row("SELECT id FROM combat_sessions WHERE id = ?1 AND world_id = ?2", [cs_id, sc.get("world_id")?.as_i64()?], |r| r.get::<_, i64>(0)) else {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "Combat session not found in this world"));
        };
        orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("combat_session_id", Sql::Integer(found))])?;
        orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, sc.get("world_id")?.as_i64()?)?;
    }
    redirect(&format!("/maps/schematic/{slug}"))
}

pub(super) fn sc_unlink_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("combat_session_id", Sql::Null)])?;
    let _ = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, sc.get("world_id")?.as_i64()?);
    redirect(&format!("/maps/schematic/{slug}"))
}

/// A stored JSON list of objects exactly as Python reads it (anything else: Python's)
pub(super) fn obj_list(raw: Option<&Value>) -> Option<Vec<Map<String, Value>>> {
    let raw = raw.and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let Value::Array(a) = canonical_json(raw)? else { return None };
    a.into_iter().map(|v| match v { Value::Object(o) => Some(o), _ => None }).collect()
}

/// `list(x.get("conditions", []))` for a list (a string's characters, None's error: Python's)
pub(super) fn cond_list(m: &Map<String, Value>) -> Option<Value> {
    match m.get("conditions") {
        None => Some(json!([])),
        Some(Value::Array(a)) => Some(Value::Array(a.clone())),
        Some(Value::String(s)) => Some(json!(s.chars().map(|c| json!(c.to_string())).collect::<Vec<_>>())),
        _ => Some(json!([])),
    }
}

pub(super) fn scene_rev(sc: &Map<String, Value>) -> i64 {
    sc.get("scene_rev").and_then(|v| v.as_i64()).unwrap_or(0)
}

pub(super) fn stale_scene_response(sc: &Map<String, Value>, cs: Option<&Map<String, Value>>,
                       detail: &str) -> Option<Response<Body>> {
    let cs_rev = cs.and_then(|c| c.get("rev").and_then(|v| v.as_i64())).unwrap_or(0);
    let mut current = Map::new();
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let elements = serde_json::from_str::<Value>(raw).unwrap_or(json!([]));
    let combatants = match cs {
        Some(c) => serde_json::from_str::<Value>(c.get("combatants_json").and_then(|v| v.as_str()).unwrap_or("[]"))
            .unwrap_or(json!([])),
        None => json!([]),
    };
    current.insert("detail".into(), json!(detail));
    current.insert("scene_rev".into(), json!(scene_rev(sc)));
    current.insert("combat_rev".into(), json!(cs_rev));
    current.insert("elements".into(), elements);
    current.insert("combatants".into(), combatants);
    Response::builder().status(StatusCode::CONFLICT).header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&Value::Object(current)))).ok()
}

/// Sync existing linked schematic tokens from combatants (combat -> map).
/// Matching is by combatant_id only. Duplicate combatant ids and duplicate token
/// links are left unambiguous: duplicate combatants are not matched, and the
/// later token link to an already claimed combatant id is removed.
pub(super) fn scene_sync_combat_to_tokens(c: &Ctx, combat_id: i64) -> Option<()> {
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", combat_id)?;
    let combatants = obj_list(cs.get("combatants_json")).unwrap_or_default();
    let mut first_combatant = std::collections::HashMap::<String, usize>::new();
    let mut ambiguous = std::collections::HashSet::<String>::new();
    for (i, cb) in combatants.iter().enumerate() {
        let Some(id) = cb.get("id").and_then(|v| v.as_str()) else { continue };
        if first_combatant.contains_key(id) {
            ambiguous.insert(id.to_string());
        } else {
            first_combatant.insert(id.to_string(), i);
        }
    }
    let mut st = c.db.prepare_cached(
        "SELECT id, world_id, elements_json FROM schematics WHERE combat_session_id = ?1"
    ).ok()?;
    let maps: Vec<(i64, i64, String)> = st.query_map([combat_id], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "[]".into())))
    }).ok()?.collect::<Result<_, _>>().ok()?;
    for (sid, wid, raw) in maps {
        let Value::Array(mut elements) = canonical_json(&raw)? else { continue };
        let mut claimed = std::collections::HashSet::<String>::new();
        let mut changed = false;
        for el in &mut elements {
            let Some(o) = el.as_object_mut() else { continue };
            if o.get("type").and_then(|v| v.as_str()) != Some("token") {
                continue;
            }
            let Some(cid) = o.get("combatant_id").and_then(|v| v.as_str()).map(str::to_string) else { continue };
            if !claimed.insert(cid.clone()) {
                o.remove("combatant_id");
                changed = true;
                continue;
            }
            if ambiguous.contains(&cid) {
                continue;
            }
            let Some(&i) = first_combatant.get(&cid) else { continue };
            let cb = &combatants[i];
            for key in ["name", "hp", "max_hp"] {
                if let Some(v) = cb.get(key) {
                    if o.get(key) != Some(v) {
                        o.insert(key.into(), v.clone());
                        changed = true;
                    }
                }
            }
            let cond = cond_list(cb)?.as_array()?.clone();
            if o.get("conditions").and_then(|v| v.as_array()).map_or(true, |a| a != &cond) {
                o.insert("conditions".into(), Value::Array(cond));
                changed = true;
            }
        }
        if changed {
            orm::update(&c.db, "schematics", sid, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements))))])?;
            let _ = orm::bump_scene(&c.db, sid, wid);
        }
    }
    Some(())
}

pub(super) fn scene_sync_tokens_to_combat(_c: &Ctx, sc: &Map<String, Value>, elements: &[Value], cs: &Map<String, Value>) -> Option<(bool, String)> {
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64())?;
    if cs_id == 0 {
        return Some((false, cs.get("combatants_json").and_then(|v| v.as_str()).unwrap_or("[]").to_string()));
    }
    let mut combatants = obj_list(cs.get("combatants_json"))?;
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for cb in &combatants {
        if let Some(id) = cb.get("id").and_then(|v| v.as_str()) {
            *counts.entry(id.to_string()).or_insert(0) += 1;
        }
    }
    let mut claimed = std::collections::HashSet::<String>::new();
    let mut changed = false;
    for el in elements {
        let Some(o) = el.as_object() else { continue };
        if o.get("type").and_then(|v| v.as_str()) != Some("token") {
            continue;
        }
        let Some(cid) = o.get("combatant_id").and_then(|v| v.as_str()).map(str::to_string) else { continue };
        if !claimed.insert(cid.clone()) || counts.get(&cid).copied().unwrap_or(0) != 1 {
            continue;
        }
        let Some(cb) = combatants.iter_mut().find(|c| c.get("id").and_then(|v| v.as_str()) == Some(cid.as_str())) else { continue };
        for key in ["hp", "max_hp"] {
            if let Some(v) = o.get(key) {
                if cb.get(key) != Some(v) {
                    cb.insert(key.into(), v.clone());
                    changed = true;
                }
            }
        }
        if let Some(Value::Array(a)) = o.get("conditions") {
            let names: Vec<Value> = a.iter().filter_map(|v| v.as_str().map(|s| json!(s))).collect();
            if cb.get("conditions").and_then(|v| v.as_array()).map_or(true, |a| a != &names) {
                cb.insert("conditions".into(), Value::Array(names));
                changed = true;
            }
        }
    }
    let text = nd_render::py_dumps(&Value::Array(combatants.into_iter().map(Value::Object).collect()));
    Some((changed, text))
}

/// `schematic_pull_combat`: a token for every combatant (matched by its combatant_id), refreshed or added
pub(super) fn sc_pull_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0);
    let Some(cs_id) = cs_id else { return Some(crate::idpages::refusal(404)) };
    let cs = match row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) { Some(v) => v, None => return Some(crate::idpages::refusal(404)) };
    let combatants = match obj_list(cs.get("combatants_json")) { Some(v) => v, None => return None };
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let Value::Array(mut elements) = canonical_json(raw)? else { return None };
    // by_combatant_id: the LAST token with that id wins, as a dict built in order keeps it
    let mut by_cid: Vec<(String, usize)> = vec![];
    for (i, e) in elements.iter().enumerate() {
        if e.get("type").and_then(|v| v.as_str()) != Some("token") || !py_truthy(e.get("combatant_id")) {
            continue;
        }
        let cid = e.get("combatant_id")?.as_str()?.to_string();
        by_cid.retain(|(k, _)| *k != cid);
        by_cid.push((cid, i));
    }
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64);
    let (cx, cy) = (dim("canvas_width", 2000.0) / 2.0, dim("canvas_height", 1500.0) / 2.0);
    let mut new_count = 0i64;
    for cb in &combatants {
        let id = match cb.get("id").and_then(|v| v.as_str()) { Some(v) => v.to_string(), None => continue };
        let conditions = cond_list(cb)?;
        if let Some(&(_, i)) = by_cid.iter().find(|(k, _)| *k == id) {
            let t = elements[i].as_object_mut()?;
            for key in ["name", "hp", "max_hp"] {
                if let Some(v) = cb.get(key) {
                    t.insert(key.into(), v.clone());
                } else {
                    let keep = t.get(key).cloned().unwrap_or(Value::Null);
                    t.insert(key.into(), keep);
                }
            }
            t.insert("conditions".into(), conditions);
        } else {
            let source = cb.get("source").cloned().unwrap_or(json!("manual"));
            let src = source.as_str();
            let mut m = Map::new();
            m.insert("id".into(), json!(format!("{:08x}", rand::random::<u32>())));
            m.insert("type".into(), json!("token"));
            m.insert("x".into(), json!(cx + ((new_count % 5) * 45 - 90) as f64));
            m.insert("y".into(), json!(cy + ((new_count / 5) * 45 - 45) as f64));
            m.insert("r".into(), json!(20));
            m.insert("layer".into(), json!("Tracks"));
            m.insert("combatant_id".into(), json!(id));
            m.insert("source".into(), source.clone());
            m.insert("pc_id".into(), cb.get("pc_id").cloned().unwrap_or(Value::Null));
            m.insert("entity_id".into(), cb.get("entity_id").cloned().unwrap_or(Value::Null));
            m.insert("name".into(), cb.get("name").cloned().unwrap_or(json!("Combatant")));
            m.insert("color".into(), json!(match src { Some("pc") => "#4488ff", Some("entity") => "#e63946", _ => "#888888" }));
            m.insert("hp".into(), cb.get("hp").cloned().unwrap_or(json!(0)));
            m.insert("max_hp".into(), cb.get("max_hp").cloned().unwrap_or(json!(0)));
            m.insert("conditions".into(), conditions);
            m.insert("visible_to_players".into(), json!(matches!(src, Some("pc" | "entity"))));
            elements.push(Value::Object(m));
            new_count += 1;
        }
    }
    let list = Value::Array(elements);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&nd_render::py_dumps(&list)))])?;
    let sid = sc.get("id")?.as_i64()?;
    let wid = sc.get("world_id")?.as_i64()?;
    orm::bump_scene(&c.db, sid, wid)?;
    scene_sync_combat_to_tokens(c, cs.get("id")?.as_i64()?)?;
    json_response(&json!({"elements": list}))
}

/// `schematic_push_combat`: each token's hp / max_hp / conditions back onto its combatant
pub(super) fn sc_push_combat(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = sc_for_manager(c, slug)?;
    let cs_id = match sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|i| *i != 0) { Some(v) => v, None => return Some(crate::idpages::refusal(404)) };
    let cs = match row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) { Some(v) => v, None => return Some(crate::idpages::refusal(404)) };
    let elements = obj_list(sc.get("elements_json")).unwrap_or_default();
    let mut combatants = obj_list(cs.get("combatants_json")).unwrap_or_default();
    // by_id: every combatant needs a (string) id; the last of equal ids wins
    let mut ids = vec![];
    for cb in &combatants {
        if let Some(id) = cb.get("id").and_then(|v| v.as_str()) {
            ids.push(id.to_string());
        }
    }
    let mut synced = vec![];
    for el in &elements {
        if el.get("type").and_then(|v| v.as_str()) != Some("token") || !py_truthy(el.get("combatant_id")) {
            continue;
        }
        let cid = el.get("combatant_id")?.as_str()?;
        let Some(i) = ids.iter().rposition(|k| k == cid) else { continue };
        let conditions = cond_list(el)?;
        let cb = &mut combatants[i];
        for key in ["hp", "max_hp"] {
            let v = el.get(key).cloned().unwrap_or_else(|| cb.get(key).cloned().unwrap_or(Value::Null));
            cb.insert(key.into(), v);
        }
        cb.insert("conditions".into(), conditions);
        synced.push(cb.get("name").cloned().unwrap_or(Value::Null));
    }
    let list = Value::Array(combatants.into_iter().map(Value::Object).collect());
    orm::update(&c.db, "combat_sessions", cs.get("id")?.as_i64()?, &[("combatants_json", s(&nd_render::py_dumps(&list)))])?;
    let cs = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs.get("id")?.as_i64()?)?;
    let rev = cs.get("rev").and_then(|v| v.as_i64()).unwrap_or(0) + 1;
    orm::update(&c.db, "combat_sessions", cs.get("id")?.as_i64()?, &[("rev", Sql::Integer(rev))])?;
    orm::signal(&c.db, cs.get("world_id")?.as_i64()?, "combat")?;
    let _ = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, sc.get("world_id")?.as_i64()?);
    json_response(&json!({"synced": synced}))
}

pub(super) fn sc_rename(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let f = c.form()?;
    let name = strip(f.get("name")?);
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    if name.is_empty() {
        return Some(bad400("Name can't be blank"));
    }
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("name", s(&name))])?;
    redirect(&format!("/maps/schematic/{slug}"))
}

/// `schematic_delete` of a drawn schematic (an uploaded HTML one's file: Python's): the row, its background picture and its embedded images
pub(super) fn sc_delete(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    if let Some(r) = sc_missing_404(c, slug) {
        return Some(r);
    }
    let sc = sc_for_manager(c, slug)?;
    if py_truthy(sc.get("is_html")) && py_truthy(sc.get("html_file")) {
        return None;
    }
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]");
    let Ok(Value::Array(elements)) = serde_json::from_str::<Value>(raw) else { return None };
    let dir = c.cfg.db_path.parent()?.join("uploads").join("schematics");
    if py_truthy(sc.get("image_url")) {
        for ext in [".webp", ".jpg", ".jpeg", ".png", ".gif", ".avif"] {
            let img = dir.join(format!("{slug}{ext}"));
            if img.exists() {
                c.removals.push(img);
            }
        }
    }
    for el in &elements {
        if let Some(href) = el.get("href").and_then(|v| v.as_str()).filter(|h| h.starts_with("/uploads/schematics/embeds/")) {
            let name = href.rsplit('/').next()?;
            if name.is_empty() || name == ".." || name == "." {
                return None;
            }
            let f = dir.join("embeds").join(name);
            if f.exists() {
                c.removals.push(f);
            }
        }
    }
    let schematic_id = sc.get("id")?.as_i64()?;
    if let Some(group) = schematic_floor_group(&c.db, schematic_id) {
        let wid = sc.get("world_id")?.as_i64()?;
        let others: Vec<(i64, String, Option<String>)> = {
            let mut st = c.db.prepare_cached(
                "SELECT s.id, s.slug, s.elements_json FROM schematic_floors f
                 JOIN schematics s ON s.id = f.schematic_id
                 WHERE f.world_id = ?1 AND f.group_id = ?2 AND s.id != ?3",
            ).ok()?;
            let rows = st.query_map(rusqlite::params![wid, group, schematic_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            }).ok()?;
            rows.filter_map(|r| r.ok()).collect()
        };
        for (other_id, _, raw) in others {
            let Some(raw) = raw else { continue };
            let Ok(Value::Array(mut other_elements)) = serde_json::from_str::<Value>(&raw) else { continue };
            if crate::map_floors::remove_portals_to(&mut other_elements, slug) {
                orm::update(
                    &c.db,
                    "schematics",
                    other_id,
                    &[("elements_json", s(&nd_render::py_dumps(&Value::Array(other_elements))))],
                )?;
                orm::bump_scene(&c.db, other_id, wid)?;
            }
        }
    }
    c.db.execute("DELETE FROM schematic_floors WHERE schematic_id = ?1", [schematic_id]).ok()?;
    c.db.execute("DELETE FROM cartographer_links WHERE world_id = ?1 AND kind = 'schematic' AND slug = ?2",
        rusqlite::params![sc.get("world_id")?.as_i64()?, slug]).ok()?;
    c.db.execute("DELETE FROM cartographer_playable WHERE schematic_id = ?1", [schematic_id]).ok()?;
    // Map events belong to the map: SQLite may hand this id to the next map, which must not inherit them.
    let _ = c.db.execute("DELETE FROM main.entity_map_links WHERE world_id = ?1 AND kind = 'schematic' AND ref = ?2",
        rusqlite::params![sc.get("world_id")?.as_i64()?, slug]);
    for table in ["map_events", "map_event_flags", "map_event_sessions", "map_event_touch", "map_event_log"] {
        let _ = c.db.execute(&format!("DELETE FROM main.{table} WHERE schematic_id = ?1"), [schematic_id]);
    }
    c.db.execute("DELETE FROM main.schematics WHERE id = ?1", [schematic_id]).ok()?;
    redirect("/maps")
}

/// `map_rooms._int`: a JSON whole number (a bool is not one); Err for a number past i64 (Python's)
pub(super) fn room_int(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        Some(Value::Number(n)) if n.is_i64() => Ok(n.as_i64()),
        Some(Value::Number(n)) if n.is_u64() => Err(()),
        _ => Ok(None),
    }
}

/// `map_rooms.clean_rooms` for a drawing (the refusals, and anything Python spells or rounds its own way: None)
pub(crate) fn clean_rooms(d: &Map<String, Value>) -> Option<Value> {
    if d.is_empty() {
        return Some(json!({}));
    }
    let cell = wall_num(d.get("cell")).filter(|c| (8.0..=400.0).contains(c))?;
    let ox = wall_num(d.get("ox")).unwrap_or(0.0);
    let oy = wall_num(d.get("oy")).unwrap_or(0.0);
    let (cols, rows) = (room_int(d.get("cols")).ok()??, room_int(d.get("rows")).ok()??);
    if !((1..=400).contains(&cols) && (1..=400).contains(&rows)) || cols * rows > 40000 {
        return None;
    }
    let (ox, oy) = (ox.max(0.0).min(cell), oy.max(0.0).min(cell));
    let mut spaces: Vec<Value> = vec![];
    let mut ids: Vec<i64> = vec![];
    if let Some(Value::Array(list)) = d.get("spaces") {
        for sp in list.iter().take(80) {
            let Some(sp) = sp.as_object() else { continue };
            let Some(sid) = room_int(sp.get("id")).ok()? else { continue };
            if !(1..=9999).contains(&sid) || ids.contains(&sid) {
                continue;
            }
            let name = keepsake_text(sp.get("name"), 60)?;
            let name = if name.is_empty() { format!("Room {sid}") } else { name };
            let kind = match sp.get("kind").and_then(|v| v.as_str()) {
                Some(k) if ["hall", "tavern", "bedroom", "kitchen", "storage", "corridor", "cell", "shrine", "library", "armory", "cave", "outdoor", "other"].contains(&k) => k,
                _ => "other",
            };
            ids.push(sid);
            spaces.push(json!({"id": sid, "name": name, "kind": kind}));
        }
    }
    let raw = d.get("cells")?.as_array()?;
    if raw.len() % 2 != 0 {
        return None;
    }
    let (mut runs, mut total): (Vec<i64>, i64) = (vec![], 0);
    for pair in raw.chunks(2) {
        let (sid, n) = (room_int(pair.first()).ok()??, room_int(pair.get(1)).ok()??);
        if n < 1 || sid < 0 {
            return None;
        }
        total = total.checked_add(n)?;
        if total > cols * rows {
            return None;
        }
        let sid = if sid != 0 && !ids.contains(&sid) { 0 } else { sid };
        if runs.len() >= 2 && runs[runs.len() - 2] == sid {
            *runs.last_mut()? += n;
        } else {
            runs.push(sid);
            runs.push(n);
        }
    }
    if total != cols * rows {
        return None;
    }
    let mut marks: Vec<Value> = vec![];
    let mut seen: Vec<(i64, i64, String)> = vec![];
    if let Some(Value::Array(list)) = d.get("marks") {
        for m in list.iter().take(5000) {
            let Some(m) = m.as_array().filter(|m| m.len() == 4) else { continue };
            let (Some(x), Some(y)) = (room_int(m.first()).ok()?, room_int(m.get(1)).ok()?) else { continue };
            let (Some(axis), Some(kind)) = (m[2].as_str(), m[3].as_str()) else { continue };
            if !(axis == "h" || axis == "v") || !["door", "window", "secret", "open"].contains(&kind) {
                continue;
            }
            if !((0..=cols).contains(&x) && (0..=rows).contains(&y)) || (axis == "h" && x >= cols) || (axis == "v" && y >= rows) {
                continue;
            }
            let key = (x, y, axis.to_string());
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            marks.push(json!([x, y, axis, kind]));
        }
    }
    let used: Vec<i64> = runs.iter().step_by(2).copied().filter(|s| *s != 0).collect();
    spaces.retain(|sp| sp["id"].as_i64().is_some_and(|i| used.contains(&i)));
    let mut out = Map::new();
    out.insert("cell".into(), json!(py_round(cell, 2)?));
    out.insert("ox".into(), json!(py_round(ox, 2)?));
    out.insert("oy".into(), json!(py_round(oy, 2)?));
    out.insert("cols".into(), json!(cols));
    out.insert("rows".into(), json!(rows));
    if d.get("clear") == Some(&Value::Bool(true)) {
        out.insert("clear".into(), json!(true));
    }
    out.insert("cells".into(), json!(runs));
    out.insert("spaces".into(), Value::Array(spaces));
    out.insert("marks".into(), Value::Array(marks));
    Some(Value::Object(out))
}

/// `rooms_detect`: the enclosed rooms of the stored walls as room-tool state (nothing stored); a map without a square grid and the
/// detector's refusals are Python's
pub(super) fn sc_rooms_detect(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let cfg = sc_load(&sc, "grid_config_json", false)?;
    let grid = sc.get("grid_type").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("none");
    let Some(cell) = wall_num(cfg.get("cell_size")).filter(|c| *c > 0.0).filter(|_| grid == "square") else {
        return Some(bad400("Finding rooms needs a square grid: switch the map to a square grid first."));
    };
    let off = |k: &str| -> Option<f64> {
        match cfg.get(k) {
            v if !py_truthy(v) => Some(0.0),
            Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            _ => None, // `%` of a string or a bool: Python's
        }
    };
    let (ox, oy) = (off("offset_x")?, off("offset_y")?);
    let Value::Array(stored) = sc_load(&sc, "walls_json", true)? else { return None };
    let (walls, _) = clean_walls(&stored, &sc)?;
    let dim = |k: &str, d: f64| sc.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).map_or(d, |v| v as f64);
    match crate::rooms::detect(&walls, dim("canvas_width", 2000.0), dim("canvas_height", 1500.0), cell, ox, oy)? {
        crate::rooms::Detected::Refused => None,
        crate::rooms::Detected::Rooms(state, info) => {
            let state = clean_rooms(state.as_object()?)?;
            json_response(&json!({"state": state, "info": info}))
        }
    }
}

/// The ValueErrors `map_rooms.clean_rooms` raises, in its order: Some(Some(message)) = Python's 400, Some(None) = no refusal, None = unsure
pub(super) fn rooms_refusal(d: &Map<String, Value>) -> Option<Option<String>> {
    if d.is_empty() {
        return Some(None);
    }
    let cell_ok = wall_num(d.get("cell")).is_some_and(|c| (8.0..=400.0).contains(&c));
    if !cell_ok {
        return Some(Some("cell must be a size between 8 and 400 px".into()));
    }
    let (cols, rows) = (room_int(d.get("cols")).ok()?, room_int(d.get("rows")).ok()?);
    let (Some(cols), Some(rows)) = (cols, rows) else {
        return Some(Some("the room grid must be at most 400 squares a side and 40000 squares in all".into()));
    };
    if !((1..=400).contains(&cols) && (1..=400).contains(&rows)) || cols * rows > 40000 {
        return Some(Some("the room grid must be at most 400 squares a side and 40000 squares in all".into()));
    }
    let raw = match d.get("cells") {
        Some(Value::Array(a)) if a.len() % 2 == 0 => a,
        _ => return Some(Some("cells must be a list of [id, run, ...] pairs".into())),
    };
    let mut total: i64 = 0;
    for pair in raw.chunks(2) {
        let (sid, n) = (room_int(pair.first()).ok()?, room_int(pair.get(1)).ok()?);
        let (Some(sid), Some(n)) = (sid, n) else { return Some(Some("cells must hold whole numbers".into())) };
        if n < 1 || sid < 0 {
            return Some(Some("cells must hold whole numbers".into()));
        }
        total = total.checked_add(n)?;
        if total > cols * rows {
            return Some(Some("cells hold more squares than the grid has".into()));
        }
    }
    if total != cols * rows {
        return Some(Some("cells hold fewer squares than the grid has".into()));
    }
    Some(None)
}

/// `GET /maps/schematic/<slug>/walls.json` (app/routers/map_walls.py `walls_get`): every wall (secret doors too), the fog settings and every
/// light, for the editor
pub(super) fn sc_walls_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let walls = sc_load(&sc, "walls_json", true)?;
    let fog = clean_fog(sc_load(&sc, "fog_json", false)?.as_object()?)?;
    let (lights, _) = clean_lights(sc_load(&sc, "lights_json", true)?.as_array()?, &sc)?;
    json_response(&json!({"walls": walls, "fog": fog, "lights": lights}))
}

/// `GET /maps/schematic/<slug>/rooms.json` (`rooms_get`): the room-drawing tool's state, {} when nothing is drawn
pub(super) fn sc_rooms_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let stored = sc_load(&sc, "rooms_json", false)?;
    json_response(&clean_rooms(stored.as_object()?)?)
}

/// `GET /maps/schematic/<slug>/preview.svg` (app/main.py `schematic_preview_svg`): the elements drawn as a small SVG for the /maps list card,
/// the background picture inlined. Values Python would print its own way (inf / nan, a non-text label) are Python's.
pub(super) fn sc_preview_svg(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    use base64::Engine;
    let Ok(sch) = c.db.query_row("SELECT * FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| crate::layout::row_map(r)) else {
        return Some(crate::idpages::refusal(404));
    };
    let wid = sch.get("world_id")?.as_i64()?;
    if !c.p.is_gm && Some(wid) != c.world_id() {
        return None; // another world's view rights: Python's
    }
    let world = c.db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()?;
    if !crate::pages::section_ok(&c.p, Some(&world), "maps")? {
        return Some(crate::idpages::refusal(403));
    }
    let dim = |k: &str, d: i64| sch.get(k).and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(d);
    let (cw, ch) = (dim("canvas_width", 2000), dim("canvas_height", 1500));
    let svg_resp = |body: String, cache: &str| Response::builder().header(header::CONTENT_TYPE, "image/svg+xml").header(header::CACHE_CONTROL, cache)
        .header("x-nd-served-by", "gateway").body(Body::from(body)).ok();
    if !crate::pages::edit_level(&c.p, &world, "maps")? && map_is_strict(&sch)? {
        return svg_resp(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {cw} {ch}\"><rect width=\"100%\" height=\"100%\" fill=\"#16161d\"/></svg>"), "private, no-cache");
    }
    let bg = sch.get("canvas_bg").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("dark");
    let bg_color = if bg == "dark" || bg == "grid-dark" { "#16161d" } else { "#f5f2ea" };
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let fl = |f: f64| -> Option<String> { f.is_finite().then(|| nd_render::py_float_repr(f)) };
    // `_n(v, d)`: float(v), or the default d AS GIVEN when float() refuses (so a default 4 prints "4", a converted 4 prints "4.0")
    let num = |v: Option<&Value>, d: f64, dlit: &str| -> Option<(f64, String)> {
        let dflt = Some((d, dlit.to_string()));
        let conv = |f: f64| f.is_finite().then(|| (f, nd_render::py_float_repr(f)));
        match v {
            None | Some(Value::Null) => dflt,
            Some(Value::Bool(b)) => conv(if *b { 1.0 } else { 0.0 }),
            Some(Value::Number(n)) => conv(n.as_f64()?),
            Some(Value::String(s)) => match s.trim().parse::<f64>() {
                Ok(f) if f.is_finite() && !s.trim().is_empty() && !s.contains('_') => conv(f),
                Ok(_) => None, // "inf", "nan", "1_0": Python's spelling
                Err(_) => dflt,
            },
            Some(_) => dflt,
        }
    };
    // str(x) of a stored value
    let pystr = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Bool(b) => Some(if *b { "True" } else { "False" }.into()),
            Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
            Value::Number(n) => fl(n.as_f64()?),
            _ => None,
        }
    };
    let truthy = |v: Option<&Value>| crate::edits::py_truthy_pub(v);
    let or = |v: Option<&Value>, d: &str| -> Option<String> { if truthy(v) { pystr(v?) } else { Some(d.to_string()) } };
    let mut parts: Vec<String> = vec![];
    let image_url = sch.get("image_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !image_url.is_empty() {
        let uploads = c.cfg.db_path.parent()?.join("uploads");
        let rel = image_url.split_once("/uploads/").map_or(image_url.as_str(), |(_, r)| r);
        if let (Ok(src), Ok(root)) = (uploads.join(rel).canonicalize(), uploads.canonicalize()) {
            if src.starts_with(&root) && src.is_file() && std::fs::metadata(&src).ok()?.len() <= 4 * 1024 * 1024 {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let mime = match ext.as_str() {
                    "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "webp" => "image/webp", "avif" => "image/avif",
                    "svg" => "image/svg+xml", "bmp" => "image/bmp", "tif" | "tiff" => "image/tiff", "ico" => "image/vnd.microsoft.icon",
                    _ => "image/png",
                };
                let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&src).ok()?);
                parts.push(format!("<image href=\"data:{mime};base64,{data}\" x=\"0\" y=\"0\" width=\"{cw}\" height=\"{ch}\" preserveAspectRatio=\"none\"/>"));
            }
        }
    }
    let raw = sch.get("elements_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    let elements: Vec<Value> = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => a,
        Ok(_) => return None, // a non-list: Python's TypeError
        Err(_) => vec![],
    };
    for e in elements.iter().take(600) {
        let Value::Object(e) = e else { continue };
        let et = or(e.get("type"), "")?.to_lowercase();
        let stroke = esc(&or(e.get("stroke"), "#888888")?);
        let sw = num(e.get("strokeW"), 2.0, "2")?.1;
        let fill = esc(&or(e.get("fill"), "none")?);
        let op = num(e.get("opacity"), 1.0, "1.0")?.0;
        let op_attr = if op != 1.0 { format!(" opacity=\"{}\"", fl(op.min(1.0).max(0.0))?) } else { String::new() };
        let n = |k: &str, d: f64, dl: &str| -> Option<String> { Some(num(e.get(k), d, dl)?.1) };
        match et.as_str() {
            "rect" => parts.push(format!("<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\" rx=\"{}\"{op_attr}/>",
                n("x", 0.0, "0.0")?, n("y", 0.0, "0.0")?, n("w", 50.0, "50")?, n("h", 50.0, "50")?, n("rx", 4.0, "4")?)),
            "circle" => parts.push(format!("<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{op_attr}/>",
                n("cx", 0.0, "0.0")?, n("cy", 0.0, "0.0")?, n("rx", 30.0, "30")?, n("ry", 30.0, "30")?)),
            "line" | "arrow" => {
                let (x1, y1, x2, y2) = (num(e.get("x1"), 0.0, "0.0")?.0, num(e.get("y1"), 0.0, "0.0")?.0, num(e.get("x2"), 0.0, "0.0")?.0, num(e.get("y2"), 0.0, "0.0")?.0);
                if et == "arrow" {
                    let ang = (y2 - y1).atan2(x2 - x1);
                    for off in [-2.5f64, 2.5] {
                        parts.push(format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"/>",
                            fl(x2)?, fl(y2)?, fl(x2 - 10.0 * (ang + off).cos())?, fl(y2 - 10.0 * (ang + off).sin())?));
                    }
                }
                parts.push(format!("<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{op_attr}/>", fl(x1)?, fl(y1)?, fl(x2)?, fl(y2)?));
            }
            "poly" | "pencil" => {
                let pts = if truthy(e.get("points")) { e.get("points") } else { e.get("pts") };
                if let Some(Value::Array(pts)) = pts {
                    if pts.len() >= 2 {
                        let mut out = vec![];
                        for p in pts {
                            if let Value::Array(p) = p {
                                if p.len() >= 2 {
                                    out.push(format!("{},{}", num(p.first(), 0.0, "0.0")?.1, num(p.get(1), 0.0, "0.0")?.1));
                                }
                            }
                        }
                        if !out.is_empty() {
                            parts.push(format!("<polyline points=\"{}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\"{op_attr}/>", out.join(" ")));
                        }
                    }
                }
            }
            "text" => {
                let label = if truthy(e.get("label")) { e.get("label") } else if truthy(e.get("text")) { e.get("text") } else { None };
                let label = match label { None => String::new(), Some(Value::String(s)) => s.clone(), Some(_) => return None };
                let size = if truthy(e.get("size")) { num(e.get("size"), 0.0, "0.0")?.1 } else { "18.0".to_string() };
                parts.push(format!("<text x=\"{}\" y=\"{}\" fill=\"{}\" font-size=\"{}\" font-family=\"sans-serif\">{}</text>",
                    n("x", 0.0, "0.0")?, n("y", 0.0, "0.0")?, if fill != "none" { fill.as_str() } else { "#dddddd" }, size, esc(&label)));
            }
            "token" | "pin" => {
                let ix = num(e.get("x"), 0.0, "0.0")?;
                let iy = num(e.get("y"), 0.0, "0.0")?;
                let cx = num(e.get("cx"), ix.0, &ix.1)?;
                let cy = num(e.get("cy"), iy.0, &iy.1)?;
                let r = num(e.get("r"), 14.0, "14")?;
                let tcolor = esc(&or(e.get("color"), "#c05050")?);
                parts.push(format!("<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{tcolor}\" stroke=\"#111\" stroke-width=\"2\"/>", cx.1, cy.1, r.1));
                let name = if truthy(e.get("name")) { e.get("name") } else { e.get("label") };
                if truthy(name) {
                    parts.push(format!("<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" fill=\"#dddddd\" font-size=\"14\" font-family=\"sans-serif\">{}</text>",
                        cx.1, fl(cy.0 + r.0 + 12.0)?, esc(&pystr(name?)?)));
                }
            }
            _ => {}
        }
    }
    let name = esc(sch.get("name").and_then(|v| v.as_str()).unwrap_or(""));
    let label = if parts.is_empty() && image_url.is_empty() {
        format!("<text x=\"{}\" y=\"{}\" text-anchor=\"end\" font-size=\"20\" font-family=\"sans-serif\" fill=\"#666666\">{name}</text>", cw - 16, ch - 14)
    } else {
        String::new()
    };
    svg_resp(format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {cw} {ch}\" preserveAspectRatio=\"xMidYMid meet\"><rect width=\"{cw}\" height=\"{ch}\" fill=\"{bg_color}\"/>{}{label}</svg>", parts.concat()), "private, max-age=60")
}

pub(super) fn sc_rooms(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let body = match body {
        Value::Null => Map::new(),
        Value::Array(a) if a.is_empty() => Map::new(),
        Value::Object(o) => o,
        _ => return Some(bad400("rooms must be an object")),
    };
    if let Some(msg) = rooms_refusal(&body)? {
        return Some(bad400(&msg));
    }
    let state = clean_rooms(&body)?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("rooms_json", s(&nd_render::py_dumps(&state)))])?;
    json_response(&json!({"rooms": state, "warnings": []}))
}

pub(super) fn sc_lights(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Some(list) = body.get("lights").and_then(|w| w.as_array()) else { return Some(bad400("lights must be a list")) };
    let (lights, warnings) = clean_lights(list, &sc)?;
    let v = Value::Array(lights);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("lights_json", s(&nd_render::py_dumps(&v)))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"lights": v, "warnings": warnings}))
}

pub(super) fn sc_light(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Some(id) = body.get("id").and_then(|v| v.as_str()).map(str::to_string) else { return Some(bad400("id required")) };
    let Value::Object(body) = body else { return None };
    let Value::Array(stored) = sc_load(&sc, "lights_json", true)? else { return None };
    let (mut lights, _) = clean_lights(&stored, &sc)?;
    let Some(l) = lights.iter_mut().find(|l| l["id"] == json!(id)) else { return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such light")) };
    let l = l.as_object_mut()?;
    let on = match body.get("on") {
        Some(Value::Bool(b)) => *b,
        _ => !l["on"].as_bool()?,
    };
    l.insert("on".into(), json!(on));
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("lights_json", s(&nd_render::py_dumps(&Value::Array(lights))))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&json!({"id": id, "on": on}))
}

pub(super) fn sc_fog(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = match sc_body(c)? { Ok(b) => b, Err(r) => return Some(r) };
    let Value::Object(body) = body else { return Some(bad400("JSON object required")) };
    let cur = clean_fog(sc_load(&sc, "fog_json", false)?.as_object()?)?;
    let mut new = cur.clone();
    for key in ["enabled", "strict"] {
        if let Some(v) = body.get(key) {
            let Some(b) = v.as_bool() else { return Some(bad400(&format!("{key} must be true or false"))) };
            new.insert(key.into(), json!(b));
        }
    }
    if body.contains_key("range") {
        let mut one = Map::new();
        one.insert("range".into(), body["range"].clone());
        new.insert("range".into(), clean_fog(&one)?["range"].clone());
    }
    for key in ["darkness", "personal"] {
        if let Some(v) = body.get(key) {
            if !v.is_number() {
                return Some(bad400(&format!("{key} must be a number")));
            }
            new.insert(key.into(), v.clone());
        }
    }
    if body.get("reset") == Some(&Value::Bool(true)) {
        new.insert("epoch".into(), json!(cur["epoch"].as_i64()? + 1));
    }
    let new = clean_fog(&new)?;
    let v = Value::Object(new);
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("fog_json", s(&nd_render::py_dumps(&v)))])?;
    orm::touch(&c.db, sc.get("world_id")?.as_i64()?)?;
    json_response(&v)
}

pub(super) fn sc_physics_graph(sc: &Map<String, Value>, walls_override: Option<&Value>) -> Option<crate::map_physics::PhysicsGraph> {
    let rooms = sc_load(sc, "rooms_json", false)?;
    let walls = match walls_override {
        Some(walls) => walls.clone(),
        None => sc_load(sc, "walls_json", true)?,
    };
    Some(crate::map_physics::derive_graph(&rooms, &walls))
}

pub(super) fn sc_physics_state(sc: &Map<String, Value>) -> crate::map_physics::PhysicsState {
    let raw = sc.get("physics_json").and_then(Value::as_str);
    crate::map_physics::PhysicsState::safe_normalize_json(raw)
}

/// One automatic, bounded physics tick after a topology-changing door/window/container action.
/// It is called only while the stored state is enabled; its revision and tick still
/// participate in stale-write checks for later GM requests.
pub(super) fn sc_auto_physics_tick(c: &mut Ctx, sc: &Map<String, Value>, walls_override: Option<&Value>) -> Option<()> {
    auto_physics_tick_db(&c.db, sc, walls_override)
}

/// The same tick for callers that have a connection but no request context (map events opening a door).
pub(crate) fn auto_physics_tick_db(db: &Connection, sc: &Map<String, Value>, walls_override: Option<&Value>) -> Option<()> {
    let mut state = sc_physics_state(sc);
    let graph = sc_physics_graph(sc, walls_override)?;
    state.synchronize_rooms(&graph);
    if state.enabled {
        crate::map_physics::tick(&mut state, &graph, 1).ok()?;
        let json = nd_render::py_dumps(&state.to_value());
        orm::update(db, "schematics", sc.get("id")?.as_i64()?, &[("physics_json", s(&json))])?;
    }
    Some(())
}

pub(super) fn physics_room_id(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        Value::Number(n) if n.is_i64() => n.as_i64().map(|n| n.to_string()),
        Value::Number(n) if n.is_u64() => n.as_u64().map(|n| n.to_string()),
        _ => None,
    }
}

pub(super) fn sc_physics_stale(body: &Map<String, Value>, current: i64) -> Option<Result<(), Response<Body>>> {
    let requested = match body.get("revision").or_else(|| body.get("rev")).or_else(|| body.get("base_revision")) {
        Some(requested) => requested,
        None => return Some(Err(bad400("revision is required"))),
    };
    let requested = match requested {
        Value::Number(n) if n.is_i64() => n.as_i64()?.max(0),
        _ => return Some(Err(bad400("revision must be a whole number"))),
    };
    if requested != current {
        return Some(Err(crate::ai_more::detail(StatusCode::CONFLICT, "Stale physics revision")));
    }
    Some(Ok(()))
}

/// `GET /maps/schematic/<slug>/physics.json` (and `/physics`) — GM / Assistant only.
pub(super) fn sc_physics_get(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let graph = sc_physics_graph(&sc, None)?;
    let mut state = sc_physics_state(&sc);
    state.synchronize_rooms(&graph);
    json_response(&crate::map_physics::to_value(&state, &graph))
}

/// `POST /maps/schematic/<slug>/physics` with action set/tick/reset.
pub(super) fn sc_physics(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let sc = match sc_gate(c, slug)? { Ok(sc) => sc, Err(r) => return Some(r) };
    let body = if c.body.iter().all(|b| b.is_ascii_whitespace()) {
        Value::Object(Map::new())
    } else {
        match sc_body(c)? { Ok(body) => body, Err(r) => return Some(r) }
    };
    let Value::Object(body) = body else { return Some(bad400("JSON object required")) };

    let action = body.get("action").or_else(|| body.get("op")).or_else(|| body.get("mode"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if c.uri.path().ends_with("/physics/set") {
                "set".to_string()
            } else if c.uri.path().ends_with("/physics/tick") {
                "tick".to_string()
            } else if c.uri.path().ends_with("/physics/reset") {
                "reset".to_string()
            } else if body.get("reset") == Some(&Value::Bool(true)) {
                "reset".to_string()
            } else if body.contains_key("enabled") || body.contains_key("rooms") || body.contains_key("states")
                || body.contains_key("room_states") || body.contains_key("room_id") || body.contains_key("room")
            {
                "set".to_string()
            } else {
                "tick".to_string()
            }
        });
    if !matches!(action.as_str(), "set" | "tick" | "reset") {
        return Some(bad400("action must be set, tick or reset"));
    }

    let graph = sc_physics_graph(&sc, None)?;
    let mut state = sc_physics_state(&sc);
    state.synchronize_rooms(&graph);
    if let Some(stale) = sc_physics_stale(&body, state.revision) {
        if let Err(response) = stale {
            return Some(response);
        }
    }

    if action == "set" {
        if let Some(enabled) = body.get("enabled") {
            let Some(enabled) = enabled.as_bool() else { return Some(bad400("enabled must be true or false")) };
            state.enabled = enabled;
        }
        let room_patch = body.get("rooms")
            .or_else(|| body.get("states"))
            .or_else(|| body.get("room_states"));
        if let Some(patch) = room_patch {
            let known: std::collections::BTreeSet<String> = graph.nodes.iter().map(|node| node.id.clone()).collect();
            if let Err(message) = state.apply_rooms(patch, &known) {
                return Some(bad400(&message));
            }
        }
        if let Some(room_id) = body.get("room_id").and_then(physics_room_id) {
            if !graph.nodes.iter().any(|node| node.id == room_id) {
                return Some(bad400(&format!("Unknown physics room id: {room_id}")));
            }
            let mut patch = Map::new();
            for key in ["water", "fire", "gas", "heat", "pressure"] {
                if let Some(value) = body.get(key) {
                    patch.insert(key.to_string(), value.clone());
                }
            }
            let mut room = state.rooms.get(&room_id).cloned().unwrap_or_default();
            if let Err(message) = room.apply_patch(&patch) {
                return Some(bad400(&message));
            }
            state.rooms.insert(room_id, room);
        }
        if let Some(Value::Object(room) ) = body.get("room") {
            let room_id = room.get("id").or_else(|| room.get("room_id")).and_then(physics_room_id);
            if let Some(room_id) = room_id {
                if !graph.nodes.iter().any(|node| node.id == room_id) {
                    return Some(bad400(&format!("Unknown physics room id: {room_id}")));
                }
                let mut patch = room.clone();
                patch.remove("id");
                patch.remove("room_id");
                let mut state_room = state.rooms.get(&room_id).cloned().unwrap_or_default();
                if let Err(message) = state_room.apply_patch(&patch) {
                    return Some(bad400(&message));
                }
                state.rooms.insert(room_id, state_room);
            }
        }
        state.synchronize_rooms(&graph);
        state.bump_revision();
    } else if action == "tick" {
        let steps = body.get("steps").cloned().unwrap_or(json!(1));
        let steps = match crate::map_physics::normalize_steps(&steps) {
            Ok(steps) => steps,
            Err(message) => return Some(bad400(&message)),
        };
        if let Err(message) = crate::map_physics::tick(&mut state, &graph, steps) {
            return Some(bad400(&message));
        }
    } else {
        if let Some(enabled) = body.get("enabled") {
            let Some(enabled) = enabled.as_bool() else { return Some(bad400("enabled must be true or false")) };
            state.enabled = enabled;
        }
        state.reset(&graph);
    }

    let stored = nd_render::py_dumps(&state.to_value());
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("physics_json", s(&stored))])?;
    let wid = sc.get("world_id")?.as_i64()?;
    orm::touch(&c.db, wid)?;
    orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid)?;
    let mut answer = crate::map_physics::to_value(&state, &graph).as_object()?.clone();
    answer.insert("ok".into(), json!(true));
    answer.insert("action".into(), json!(action));
    json_response(&Value::Object(answer))
}

pub(super) fn sc_door(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::Door, body) {
        Some(target) => target,
        None => return Some(bad400("wall_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::Door, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }

    let wall_id = target.id.clone();
    let unlock = body.get("unlock").and_then(Value::as_bool).unwrap_or(false);
    if body.contains_key("unlock") && body.get("unlock").is_some_and(|v| !v.is_boolean()) {
        return Some(bad400("unlock must be true or false"));
    }
    let want = match body.get("state") {
        None => None,
        Some(Value::String(state)) if matches!(state.as_str(), "open" | "closed") => Some(state.clone()),
        Some(Value::String(state)) if state == "broken" && c.p.is_gm => Some("broken".to_string()),
        Some(Value::String(_)) => return Some(bad400("state must be open, closed or broken")),
        Some(_) => return Some(bad400("state must be open, closed or broken")),
    };
    let Value::Array(mut walls) = sc_load(&sc, "walls_json", true)? else { return None };
    for wall in walls.iter_mut() {
        let wall = wall.as_object_mut()?;
        if wall.get("id").and_then(|v| v.as_str()) != Some(wall_id.as_str()) {
            continue;
        }
        let kind = wall.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(kind, "door" | "window" | "secret") {
            return Some(crate::idpages::refusal(404));
        }
        if !sc_interaction_wall_visible(c, &sc, &elements, wall) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That door is not visible"));
        }
        let state = want.clone().unwrap_or_else(|| {
            let old = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed");
            match (kind, old) {
                ("window", _) => "closed".to_string(),
                (_, "open") => "closed".to_string(),
                (_, "broken") => "broken".to_string(),
                _ => "open".to_string(),
            }
        });
        if state == "broken" && !c.p.is_gm {
            return Some(bad400("Use the break interaction to break a door"));
        }
        if state == "open" && wall.get("locked").is_some_and(|v| py_truthy(Some(v))) {
            if !unlock {
                return Some(crate::ai_more::detail(StatusCode::CONFLICT, "Door is locked"));
            }
            if c.p.is_gm {
                wall.remove("locked");
            } else {
                return Some(crate::ai_more::detail(StatusCode::CONFLICT, "Door is locked"));
            }
        }
        if unlock && c.p.is_gm {
            wall.remove("locked");
        }
        let old_state = wall.get("state").and_then(|v| v.as_str()).unwrap_or("closed").to_string();
        wall.insert("state".into(), json!(state));
        let sid = sc.get("id")?.as_i64()?;
        let walls_value = Value::Array(walls.clone());
        orm::update(&c.db, "schematics", sid, &[("walls_json", s(&nd_render::py_dumps(&walls_value)))])?;
        let mut new_rev = scene_rev(&sc);
        if old_state != state {
            sc_auto_physics_tick(c, &sc, Some(&walls_value));
            if let Some(rev) = orm::bump_scene(&c.db, sid, sc.get("world_id")?.as_i64()?) {
                new_rev = rev;
            }
        }
        sc.insert("scene_rev".into(), json!(new_rev));
        let result = json!({"wall_id": wall_id, "state": state, "scene_rev": new_rev, "ok": true});
        sc_interaction_audit(c, &sc, crate::interactions::Action::Door, &target, &revisions, StatusCode::OK, &result);
        return json_response(&result);
    }
    Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such door"))
}

/// Player/GM interaction that breaks a wall-mounted door/window or a breakable
/// container element. It is idempotent: breaking an already-broken target
/// returns the same result and never drops loot or entity data.
pub(super) fn sc_break(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let wid = sc.get("world_id")?.as_i64()?;
    let body = match sc_body(c)? { Ok(body) => body, Err(r) => return Some(r) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("");

    if kind == "wall" || kind == "door" || kind == "window" {
        let target = body.get("wall_id").and_then(|v| v.as_str()).map(str::to_string)?;
        let target = crate::interactions::Target {
            kind: crate::interactions::TargetKind::Wall,
            id: target,
        };
        if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::Break, &target, &revisions)? {
            return Some(response);
        }
        if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
            return Some(response);
        }
        let Value::Array(mut walls) = sc_load(&sc, "walls_json", true)? else { return None };
        let mut found = false;
        let mut changed = false;
        for wall in walls.iter_mut() {
            let Some(w) = wall.as_object_mut() else { continue };
            if w.get("id").and_then(|v| v.as_str()) == Some(target.id.as_str()) {
                let wall_kind = w.get("kind").and_then(|v| v.as_str()).unwrap_or("");
                if !matches!(wall_kind, "door" | "window" | "secret") {
                    return Some(bad400("Only doors and windows can be broken"));
                }
                if w.get("breakable") != Some(&Value::Bool(true)) {
                    return Some(bad400("That door or window is not breakable"));
                }
                if !sc_interaction_wall_visible(c, &sc, &elements, w) {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That door or window is not visible"));
                }
                let old_state = w.get("state").and_then(|v| v.as_str()).unwrap_or("closed").to_string();
                w.insert("state".into(), json!("broken"));
                w.insert("breakable".into(), json!(true));
                w.remove("locked");
                found = true;
                if old_state != "broken" {
                    changed = true;
                    // The caller below bumps scene once; the physics helper updates
                    // physics_json in the same transaction when it is enabled.
                    sc_auto_physics_tick(c, &sc, Some(&Value::Array(walls.clone())));
                }
                break;
            }
        }
        if !found {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "No such door or window"));
        }
        let sid = sc.get("id")?.as_i64()?;
        orm::update(&c.db, "schematics", sid, &[("walls_json", s(&nd_render::py_dumps(&Value::Array(walls.clone()))))])?;
        let mut new_rev = scene_rev(&sc);
        if changed {
            if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
                new_rev = rev;
            }
        }
        sc.insert("scene_rev".into(), json!(new_rev));
        let result = json!({"kind":"wall","wall_id":target.id,"state":"broken","scene_rev":new_rev,"ok":true});
        sc_interaction_audit(c, &sc, crate::interactions::Action::Break, &target, &revisions, StatusCode::OK, &result);
        return json_response(&result);
    }

    if kind == "element" || kind == "container" {
        let target = body.get("element_id").and_then(|v| v.as_str()).map(str::to_string)?;
        let target = crate::interactions::Target {
            kind: crate::interactions::TargetKind::Element,
            id: target,
        };
        if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::Break, &target, &revisions)? {
            return Some(response);
        }
        if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
            return Some(response);
        }
        let mut found = false;
        let mut changed = false;
        let strict_elements = elements.clone();
        for element in elements.iter_mut() {
            let Some(el) = element.as_object_mut() else { continue };
            if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
                continue;
            }
            let label = el.get("label").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let text = el.get("text").and_then(|v| v.as_str()).unwrap_or("").to_lowercase();
            let container = el.get("breakable").and_then(|v| v.as_bool()) == Some(true)
                || el.get("container").and_then(|v| v.as_bool()) == Some(true)
                || ["container","chest","crate","barrel","cabinet","box"].iter().any(|name| label.contains(name) || text.contains(name));
            if !container {
                return Some(bad400("Only breakable containers can be broken"));
            }
            if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
                return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That container is not visible"));
            }
            let was_broken = el.get("broken").and_then(|v| v.as_bool()) == Some(true)
                || el.get("state").and_then(|v| v.as_str()) == Some("broken");
            el.insert("broken".into(), json!(true));
            el.insert("breakable".into(), json!(true));
            el.insert("hp".into(), json!(0));
            if !was_broken {
                changed = true;
                sc_auto_physics_tick(c, &sc, None);
            }
            found = true;
            break;
        }
        if !found {
            return Some(crate::idpages::refusal(404));
        }
        let text = nd_render::py_dumps(&Value::Array(elements));
        let sid = sc.get("id")?.as_i64()?;
        orm::update(&c.db, "schematics", sid, &[("elements_json", s(&text))])?;
        let mut new_rev = scene_rev(&sc);
        if changed {
            if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
                new_rev = rev;
            }
        }
        sc.insert("scene_rev".into(), json!(new_rev));
        let result = json!({"kind":"element","element_id":target.id,"broken":true,"scene_rev":new_rev,"ok":true});
        sc_interaction_audit(c, &sc, crate::interactions::Action::Break, &target, &revisions, StatusCode::OK, &result);
        return json_response(&result);
    }

    Some(bad400("kind must be wall, door, window, element or container"))
}

pub(super) fn sc_interaction_sync_combat(c: &Ctx, sc: &Map<String, Value>, elements: &[Value]) -> Option<i64> {
    let wid = sc.get("world_id")?.as_i64()?;
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)?;
    let mut combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    let (changed, combat_text) = scene_sync_tokens_to_combat(c, sc, elements, &combat)?;
    if changed {
        orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
        let rev = combat_touch(c, &combat)?;
        combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
        let _ = orm::touch(&c.db, wid);
        return Some(combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(rev));
    }
    Some(combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0))
}

pub(super) fn sc_move_element(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::MoveElement, body) {
        Some(target) => target,
        None => return Some(bad400("element_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::MoveElement, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let (x, y) = match crate::interactions::finite_target_position(body) {
        Some(position) => position,
        None => return Some(bad400("x and y must be finite JSON numbers")),
    };
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(2000) as f64;
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1500) as f64;
    let (x, y) = (x.max(0.0).min(cw), y.max(0.0).min(ch));
    if !sc_interaction_position_visible(c, &sc, &elements, x, y) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
    }
    let wid = sc.get("world_id")?.as_i64()?;
    let own: Vec<i64> = sc_own_pcs(c, wid)?.iter().filter_map(|pc| pc.get("id").and_then(|v| v.as_i64())).collect();
    let mut found = false;
    let mut changed = false;
    let strict_elements = elements.clone();
    for element in elements.iter_mut() {
        let Some(el) = element.as_object_mut() else { continue };
        if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
            continue;
        }
        let own_token = el.get("type").and_then(|v| v.as_str()) == Some("token")
            && el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
        if !c.p.is_gm && !own_token && !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That element is not visible"));
        }
        if py_truthy(el.get("locked")) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "This element is locked"));
        }
        if !c.p.is_gm {
            let own_token = el.get("type").and_then(|v| v.as_str()) == Some("token")
                && el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
            let player_movable = el.get("movable_by_players").and_then(|v| v.as_bool()).unwrap_or(false)
                || el.get("player_movable").and_then(|v| v.as_bool()).unwrap_or(false)
                || el.get("movable").and_then(|v| v.as_bool()).unwrap_or(false);
            if !own_token && !player_movable {
                return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You cannot move that element"));
            }
        }
        if let Some(old) = el.get("x").and_then(Value::as_f64) {
            if old != x {
                changed = true;
            }
            el.insert("x".into(), json!(x));
        } else if el.get("x").is_some() {
            el.insert("x".into(), json!(x));
            changed = true;
        }
        if let Some(old) = el.get("y").and_then(Value::as_f64) {
            if old != y {
                changed = true;
            }
            el.insert("y".into(), json!(y));
        } else if el.get("y").is_some() {
            el.insert("y".into(), json!(y));
            changed = true;
        }
        if el.get("x").is_none() && el.get("cx").is_some() {
            let old = el.get("cx").and_then(Value::as_f64).unwrap_or(x);
            if old != x {
                changed = true;
            }
            el.insert("cx".into(), json!(x));
        }
        if el.get("y").is_none() && el.get("cy").is_some() {
            let old = el.get("cy").and_then(Value::as_f64).unwrap_or(y);
            if old != y {
                changed = true;
            }
            el.insert("cy".into(), json!(y));
        }
        if el.get("x").is_none() && el.get("cx").is_none() && el.get("x1").is_some() && el.get("y1").is_some() {
            let old_x = el.get("x1").and_then(Value::as_f64).unwrap_or(x);
            let old_y = el.get("y1").and_then(Value::as_f64).unwrap_or(y);
            let dx = x - old_x;
            let dy = y - old_y;
            if dx != 0.0 || dy != 0.0 {
                changed = true;
            }
            for key_x in ["x1", "x2"] {
                if let Some(Value::Number(n)) = el.get(key_x) {
                    if let Some(v) = n.as_f64() {
                        el.insert(key_x.into(), json!(v + dx));
                    }
                }
            }
            for key_y in ["y1", "y2"] {
                if let Some(Value::Number(n)) = el.get(key_y) {
                    if let Some(v) = n.as_f64() {
                        el.insert(key_y.into(), json!(v + dy));
                    }
                }
            }
        }
        found = true;
        break;
    }
    if !found {
        return Some(crate::idpages::refusal(404));
    }
    let sid = sc.get("id")?.as_i64()?;
    let element_text = nd_render::py_dumps(&Value::Array(elements.clone()));
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&element_text))])?;
    let mut new_rev = scene_rev(&sc);
    if changed {
        if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
            new_rev = rev;
        }
    }
    let combat_rev = sc_interaction_sync_combat(c, &sc, &elements);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "element_id": target.id,
        "x": x,
        "y": y,
        "scene_rev": new_rev,
        "combat_rev": combat_rev.unwrap_or(0)
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::MoveElement, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

pub(super) fn sc_visibility_value(body: &Map<String, Value>) -> Option<Option<bool>> {
    for key in ["visible_to_players", "visible", "self_visible"] {
        if let Some(value) = body.get(key) {
            return match value {
                Value::Bool(value) => Some(Some(*value)),
                _ => Some(None),
            };
        }
    }
    if let Some(value) = body.get("hidden") {
        return match value {
            Value::Bool(hidden) => Some(Some(!*hidden)),
            _ => Some(None),
        };
    }
    Some(None)
}

pub(super) fn sc_sync_element_visibility(c: &Ctx, sc: &Map<String, Value>, element: &Map<String, Value>, visible: bool) -> Option<i64> {
    let wid = sc.get("world_id")?.as_i64()?;
    let cid = element.get("combatant_id").and_then(|v| v.as_str())?.to_string();
    let cs_id = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)?;
    let combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
    let mut combatants = obj_list(combat.get("combatants_json"))?;
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for combatant in &combatants {
        if let Some(id) = combatant.get("id").and_then(|v| v.as_str()) {
            *counts.entry(id.to_string()).or_insert(0) += 1;
        }
    }
    if counts.get(&cid).copied().unwrap_or(0) != 1 {
        return combat.get("rev").and_then(|v| v.as_i64());
    }
    let mut changed = false;
    for combatant in &mut combatants {
        if combatant.get("id").and_then(|v| v.as_str()) == Some(cid.as_str()) {
            if combatant.get("visible").and_then(|v| v.as_bool()) != Some(visible) {
                combatant.insert("visible".into(), json!(visible));
                changed = true;
            }
            break;
        }
    }
    if changed {
        let text = nd_render::py_dumps(&Value::Array(combatants.into_iter().map(Value::Object).collect()));
        orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&text))])?;
        let rev = combat_touch(c, &combat)?;
        let _ = orm::touch(&c.db, wid);
        return Some(rev);
    }
    combat.get("rev").and_then(|v| v.as_i64())
}

pub(super) fn sc_body_visibility(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::BodyVisibility, body) {
        Some(target) => target,
        None => return Some(bad400("element_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::BodyVisibility, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let visible = match sc_visibility_value(body)? {
        Some(value) => value,
        None => return Some(bad400("visible_to_players, visible or hidden must be true or false")),
    };
    let wid = sc.get("world_id")?.as_i64()?;
    let own: Vec<i64> = sc_own_pcs(c, wid)?.iter().filter_map(|pc| pc.get("id").and_then(|v| v.as_i64())).collect();
    let strict_elements = elements.clone();
    let mut found = false;
    let mut changed = false;
    let mut combat_rev = 0i64;
    for element in elements.iter_mut() {
        let Some(el) = element.as_object_mut() else { continue };
        if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
            continue;
        }
        if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That element is not visible"));
        }
        if !c.p.is_gm {
            let own_token = el.get("type").and_then(|v| v.as_str()) == Some("token")
                && el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
            let body_marker = el.get("body").and_then(|v| v.as_bool()).unwrap_or(false)
                || el.get("corpse").and_then(|v| v.as_bool()).unwrap_or(false)
                || matches!(el.get("source").and_then(|v| v.as_str()), Some("body" | "corpse"));
            if !own_token && body_marker {
                let Some(cid) = el.get("combatant_id").and_then(|v| v.as_str()).map(str::to_string)
                    .or_else(|| el.get("combatant_id").and_then(|v| v.as_i64()).map(|id| id.to_string()))
                    else { return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That body is not linked to a combatant")); };
                let eligible = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)
                    .and_then(|combat_id| row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", combat_id))
                    .and_then(|combat| combat.get("combatants_json").and_then(|v| v.as_str()).map(str::to_string))
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|value| value.as_array().cloned())
                    .is_some_and(|combatants| combatants.iter().any(|combatant| {
                        let id = combatant.get("id").and_then(|v| v.as_str()).map(str::to_string)
                            .or_else(|| combatant.get("id").and_then(|v| v.as_i64()).map(|id| id.to_string()))
                            .unwrap_or_default();
                        if id != cid { return false; }
                        let status_dead = combatant.get("status").and_then(|v| v.as_str()) == Some("dead");
                        let max_hp = combatant.get("max_hp").and_then(|v| v.as_i64()).unwrap_or(0);
                        let hp = combatant.get("hp").and_then(|v| v.as_i64()).unwrap_or(max_hp);
                        let stunned = combatant.get("conditions").and_then(|v| v.as_array())
                            .is_some_and(|conditions| conditions.iter().any(|condition| condition.as_str()
                                .is_some_and(|value| value.to_ascii_lowercase().contains("stun"))));
                        status_dead || (max_hp > 0 && hp <= 0) || stunned
                    }));
                if !eligible {
                    return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That body is not dead or stunned"));
                }
            } else if !own_token && !body_marker {
                return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "You cannot change that element's visibility"));
            }
        }
        let old = el.get("visible_to_players").and_then(|v| v.as_bool()).unwrap_or(true);
        if old != visible {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        } else if !el.contains_key("visible_to_players") {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        }
        found = true;
        combat_rev = sc_sync_element_visibility(c, &sc, el, visible).unwrap_or(combat_rev);
        break;
    }
    if !found {
        return Some(crate::idpages::refusal(404));
    }
    let sid = sc.get("id")?.as_i64()?;
    let element_text = nd_render::py_dumps(&Value::Array(elements.clone()));
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&element_text))])?;
    let mut new_rev = scene_rev(&sc);
    if changed {
        if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
            new_rev = rev;
        }
    }
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "element_id": target.id,
        "visible_to_players": visible,
        "scene_rev": new_rev,
        "combat_rev": combat_rev
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::BodyVisibility, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

pub(super) fn sc_self_visibility(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let wid = sc.get("world_id")?.as_i64()?;
    let own = sc_own_pcs(c, wid)?;
    let requested_pc = body.get("pc_id").and_then(Value::as_i64);
    let active = sc_active_pc(c, wid, &elements)??;
    let pc_id = requested_pc.unwrap_or_else(|| active.get("id").and_then(|v| v.as_i64()).unwrap_or(0));
    if !own.iter().any(|pc| pc.get("id").and_then(|v| v.as_i64()) == Some(pc_id)) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
    }
    let token_id = body.get("token_id").and_then(Value::as_str).map(str::to_string);
    let mut target_id = token_id.clone();
    if target_id.is_none() {
        target_id = elements.iter().find_map(|element| {
            let el = element.as_object()?;
            if el.get("type").and_then(|v| v.as_str()) == Some("token")
                && el.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id) {
                el.get("id").and_then(|v| v.as_str()).map(str::to_string)
            } else {
                None
            }
        });
    }
    let target_id = match target_id {
        Some(id) => id,
        None => return Some(crate::idpages::refusal(404)),
    };
    let target = crate::interactions::Target {
        kind: crate::interactions::TargetKind::Token,
        id: target_id,
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::SelfVisibility, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let visible = match sc_visibility_value(body)? {
        Some(value) => value,
        None => return Some(bad400("visible_to_players, visible or hidden must be true or false")),
    };
    let strict_elements = elements.clone();
    let mut found = false;
    let mut changed = false;
    let mut combat_rev = 0i64;
    for element in elements.iter_mut() {
        let Some(el) = element.as_object_mut() else { continue };
        if el.get("id").and_then(|v| v.as_str()) != Some(target.id.as_str()) {
            continue;
        }
        if el.get("pc_id").and_then(|v| v.as_i64()) != Some(pc_id) && !c.p.is_gm {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not yours"));
        }
        if c.p.is_gm {
            // GM always may reveal or hide.
        } else if el.get("pc_id").and_then(|v| v.as_i64()) == Some(pc_id) {
            // The owner may reveal or conceal their own token even if it is
            // currently hidden from other players.
        } else if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not visible"));
        }
        let old = el.get("visible_to_players").and_then(|v| v.as_bool()).unwrap_or(true);
        if old != visible {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        } else if !el.contains_key("visible_to_players") {
            el.insert("visible_to_players".into(), json!(visible));
            changed = true;
        }
        found = true;
        combat_rev = sc_sync_element_visibility(c, &sc, el, visible).unwrap_or(combat_rev);
        break;
    }
    if !found {
        return Some(crate::idpages::refusal(404));
    }
    let sid = sc.get("id")?.as_i64()?;
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements.clone()))))])?;
    let mut new_rev = scene_rev(&sc);
    if changed {
        if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
            new_rev = rev;
        }
    }
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "token_id": target.id,
        "visible_to_players": visible,
        "scene_rev": new_rev,
        "combat_rev": combat_rev
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::SelfVisibility, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

pub(super) fn sc_drop_item(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let body = match sc_body(c)? { Ok(body) => body, Err(response) => return Some(response) };
    let body = body.as_object()?;
    let revisions = match sc_interaction_revisions(c, &sc, body)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::DropItem, body) {
        Some(target) => target,
        None => return Some(bad400("lid, loot_id or name required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::DropItem, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }
    let wid = sc.get("world_id")?.as_i64()?;
    let pc = sc_active_pc(c, wid, &elements)??;
    if let Some(requested) = body.get("pc_id").and_then(Value::as_i64) {
        if pc.get("id").and_then(|v| v.as_i64()) != Some(requested) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
        }
    }
    let qty = match body.get("qty") {
        None | Some(Value::Null) => 1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?.max(1).min(9999),
        _ => return Some(bad400("qty must be a whole number")),
    };
    let (x, y) = match crate::interactions::finite_target_position(body) {
        Some(position) => position,
        None => return Some(bad400("x and y must be finite JSON numbers")),
    };
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(2000) as f64;
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1500) as f64;
    let (x, y) = (x.max(0.0).min(cw), y.max(0.0).min(ch));
    if !sc_interaction_position_visible(c, &sc, &elements, x, y) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
    }

    let mut name = String::new();
    let mut removed_from = "equipment".to_string();
    if let Some(lid) = body.get("lid").and_then(Value::as_str).or_else(|| body.get("loot_id").and_then(Value::as_str)) {
        let mut found_party = None;
        for party_id in pc_party_ids(c, &pc)? {
            let party = row(&c.db, "SELECT * FROM parties WHERE id = ?1", party_id)?;
            let loot = load_loot(&party)?;
            if let Some(index) = loot.iter().position(|item| item.get("lid").and_then(|v| v.as_str()) == Some(lid)) {
                let mut loot = loot;
                let have = loot[index].get("qty").and_then(|v| v.as_i64()).unwrap_or(1);
                if qty > have {
                    return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("Only {have} available")));
                }
                name = loot[index].get("name").and_then(|v| v.as_str()).unwrap_or("Item").to_string();
                if qty >= have {
                    loot.remove(index);
                } else {
                    loot[index].insert("qty".into(), json!(have - qty));
                }
                let loot_text = nd_render::py_dumps(&Value::Array(
                    loot.into_iter().map(Value::Object).collect()
                ));
                orm::update(&c.db, "parties", party_id, &[("loot_json", s(&loot_text))])?;
                found_party = Some(party_id);
                removed_from = "party-loot".to_string();
                break;
            }
        }
        if found_party.is_none() {
            return Some(crate::ai_more::detail(StatusCode::CONFLICT, "That loot item no longer exists"));
        }
    } else {
        let requested_name = body.get("name").and_then(Value::as_str)
            .map(str::trim).filter(|value| !value.is_empty())
            .map(str::to_string);
        let raw = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|value| !value.is_empty()).unwrap_or("[]");
        let Value::Array(mut equipment) = canonical_json(&raw)? else { return None };
        let mut found = false;
        let name_match = requested_name.clone();
        let mut match_index = None;
        for (index, item) in equipment.iter().enumerate() {
            let item_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let matches = name_match.as_ref().is_some_and(|wanted| strip(wanted).to_ascii_lowercase() == strip(item_name).to_ascii_lowercase());
            if !matches {
                continue;
            }
            match_index = Some(index);
            break;
        }
        if let Some(index) = match_index {
            let item_name = equipment[index].get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let have = equipment[index].get("qty").and_then(|v| v.as_i64()).unwrap_or(1).max(1);
            if qty > have {
                return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("Only {have} available")));
            }
            name = item_name.to_string();
            if qty >= have {
                equipment.remove(index);
            } else {
                equipment[index].as_object_mut()?.insert("qty".into(), json!(have - qty));
            }
            found = true;
        }
        if !found {
            return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is not in your equipment"));
        }
        let pc_id = pc.get("id")?.as_i64()?;
        orm::update(&c.db, "player_characters", pc_id, &[("equipment_json", s(&nd_render::py_dumps(&Value::Array(equipment))))])?;
    }
    if name.is_empty() {
        name = body.get("name").and_then(|v| v.as_str()).unwrap_or("Item").to_string();
    }
    name = take_chars(&strip(&name), 120);
    let mut item_id = format!("drop-{:08x}", rand::random::<u32>());
    while elements.iter().any(|element| element.get("id").and_then(|v| v.as_str()) == Some(item_id.as_str())) {
        item_id = format!("drop-{:08x}", rand::random::<u32>());
    }
    elements.push(json!({
        "id": item_id,
        "type": "token",
        "source": "item",
        "name": name,
        "qty": qty,
        "x": x,
        "y": y,
        "r": 16,
        "color": "#f0c040",
        "visible_to_players": true
    }));
    let sid = sc.get("id")?.as_i64()?;
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements.clone()))))])?;
    let mut new_rev = scene_rev(&sc);
    if let Some(rev) = orm::bump_scene(&c.db, sid, wid) {
        new_rev = rev;
    }
    orm::touch(&c.db, wid);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({
        "ok": true,
        "item_id": item_id,
        "name": name,
        "qty": qty,
        "removed_from": removed_from,
        "x": x,
        "y": y,
        "scene_rev": new_rev
    });
    sc_interaction_audit(c, &sc, crate::interactions::Action::DropItem, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

/// The viewer's characters in the map's world, oldest first
pub(super) fn sc_own_pcs(c: &Ctx, wid: i64) -> Option<Vec<Map<String, Value>>> {
    let mut st = c.db.prepare_cached("SELECT * FROM player_characters WHERE world_id = ?1 AND owner_user_id = ?2 ORDER BY id").ok()?;
    let rows: Vec<Map<String, Value>> = st.query_map([wid, c.p.user_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<_, _>>().ok()?;
    Some(rows)
}

/// `_active_own_pc`: the viewer's character with a token on the map, else their first
pub(super) fn sc_active_pc(c: &Ctx, wid: i64, elements: &[Value]) -> Option<Option<Map<String, Value>>> {
    let own = sc_own_pcs(c, wid)?;
    let on_map: Vec<&Value> = elements.iter().filter(|e| e.get("type").and_then(|t| t.as_str()) == Some("token") && py_truthy(e.get("pc_id"))).filter_map(|e| e.get("pc_id")).collect();
    let hit = own.iter().find(|p| on_map.iter().any(|v| v.as_i64().is_some() && v.as_i64() == p.get("id").and_then(|i| i.as_i64()))).or(own.first());
    Some(hit.cloned())
}

/// `_merge_equipment_item(pc, name, qty)`: the new equipment_json (a list Python reads its own way, or a name lower() changes beyond
/// ASCII: None)
pub(super) fn sc_merge_item(pc: &Map<String, Value>, name: &str, qty: i64) -> Option<String> {
    let raw = pc.get("equipment_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let Value::Array(mut eq) = canonical_json(&raw)? else { return None };
    if !eq.iter().all(|it| it.is_object()) {
        return None;
    }
    let want = strip(name).to_lowercase();
    let mut hit = None;
    for (i, it) in eq.iter().enumerate() {
        let n = match it.get("name") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => strip(t).to_lowercase(),
            _ => return None,
        };
        if n == want {
            hit = Some(i);
            break;
        }
    }
    match hit {
        Some(i) => {
            let it = eq[i].as_object_mut()?;
            let have = match it.get("qty") {
                None | Some(Value::Null) | Some(Value::Bool(false)) => 0,
                Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
                _ => return None,
            };
            it.insert("qty".into(), json!(have + qty));
        }
        None => eq.push(json!({"name": name, "qty": qty, "weight": 0, "equipped": false, "notes": ""})),
    }
    Some(nd_render::py_dumps(&Value::Array(eq)))
}

pub(super) fn sc_find<'a>(elements: &'a mut [Value], token_id: &str, source: Option<&str>) -> Option<&'a mut Map<String, Value>> {
    elements.iter_mut().filter_map(|e| e.as_object_mut()).find(|e| {
        e.get("id").and_then(|i| i.as_str()) == Some(token_id) && e.get("type").and_then(|t| t.as_str()) == Some("token")
            && source.is_none_or(|s| e.get("source").and_then(|v| v.as_str()) == Some(s))
    })
}

/// `not el.get("visible_to_players", True)` / `el.get("locked")`: the token is hidden from players or locked
pub(super) fn sc_closed(el: &Map<String, Value>) -> bool {
    el.get("visible_to_players").is_some_and(|v| !py_truthy(Some(v))) || py_truthy(el.get("locked"))
}

pub(super) fn sc_patch_token(c: &mut Ctx, key: &str) -> Option<Response<Body>> {
    let (slug, token_id) = key.split_once('/')?;
    let found = c.db.query_row("SELECT id FROM schematics WHERE slug = ?1 LIMIT 1", [slug], |r| r.get::<_, i64>(0));
    if found.is_err() {
        return Some(crate::idpages::refusal(404));
    }
    let mut sc = if c.p.is_gm || c.is_assistant() {
        sc_for_manager(c, slug)?
    } else {
        sc_for_player(c, slug)?.0
    };
    let raw = sc.get("elements_json").and_then(|v| v.as_str()).unwrap_or("[]");
    let Value::Array(mut elements) = canonical_json(raw)? else { return None };
    let b = c.json()?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = crate::interactions::Target {
        kind: crate::interactions::TargetKind::Token,
        id: token_id.to_string(),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let combat_rev = revisions.combat_rev;
    let strict_elements = elements.clone();
    let el = sc_find(&mut elements, token_id, None)?;
    let wid = sc.get("world_id")?.as_i64()?;
    let is_gm = c.p.is_gm;
    let own: Vec<i64> = if is_gm {
        vec![]
    } else {
        sc_own_pcs(c, wid)?.iter().filter_map(|p| p.get("id").and_then(|i| i.as_i64())).collect()
    };
    if !c.p.is_gm {
        if el.get("pc_id").and_then(|v| v.as_i64()).is_none_or(|p| !own.contains(&p)) || sc_closed(el) {
            return None;
        }
    }
    let own_token = el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|pc| own.contains(&pc));
    if !is_gm && !own_token && !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not visible"));
    }
    if let Some(x) = b.get("x") {
        let n = match x { Value::Number(n) => n.as_f64(), _ => None }?;
        if !n.is_finite() { return None; }
        el.insert("x".into(), json!(n.max(0.0).min(sc.get("canvas_width").and_then(|v| v.as_i64()).unwrap_or(2000) as f64)));
    }
    if let Some(y) = b.get("y") {
        let n = match y { Value::Number(n) => n.as_f64(), _ => None }?;
        if !n.is_finite() { return None; }
        el.insert("y".into(), json!(n.max(0.0).min(sc.get("canvas_height").and_then(|v| v.as_i64()).unwrap_or(1500) as f64)));
    }
    if let (Some(x), Some(y)) = (el.get("x").and_then(Value::as_f64), el.get("y").and_then(Value::as_f64)) {
        if !sc_interaction_position_visible(c, &sc, &strict_elements, x, y) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
        }
    }
    if let Some(v) = b.get("name") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token names")); }
        if let Some(s) = v.as_str() { el.insert("name".into(), json!(take_chars(&nd_render::text::py_split_join(s), 120))); }
        else { return None; }
    }
    if let Some(v) = b.get("hp") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token HP")); }
        if v.is_i64() || v.is_u64() { el.insert("hp".into(), v.clone()); } else { return None; }
    }
    if let Some(v) = b.get("max_hp") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token HP")); }
        if v.is_i64() || v.is_u64() { el.insert("max_hp".into(), v.clone()); } else { return None; }
    }
    if let Some(v) = b.get("conditions") {
        if !c.p.is_gm { return Some(bad400("Only GM may change token conditions")); }
        if let Value::Array(a) = v {
            let clean: Vec<Value> = a.iter().filter_map(|v| v.as_str().map(|s| json!(s))).collect();
            el.insert("conditions".into(), Value::Array(clean));
        } else { return None; }
    }
    let mut cs = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0)
        .and_then(|id| row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", id));
    if let Some(sent) = combat_rev {
        if let Some(ref combat) = cs {
            if sent != combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0) {
                // the whole map and every combatant only for who edits it: a player gets what they can already see
                if c.p.is_gm || c.is_assistant() {
                    return stale_scene_response(&sc, Some(combat), "This encounter changed while you were editing it.");
                }
                let mut current = stale_scene_payload(c, &sc, Some(combat));
                current.insert("detail".into(), json!("This encounter changed while you were editing it."));
                return Some(stale_conflict_response(&current));
            }
        }
    }
    let element_text = nd_render::py_dumps(&Value::Array(elements.clone()));
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&element_text))])?;
    if let Some(combat) = cs.as_mut() {
        let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &elements, combat)?;
        if changed {
            let cid = combat.get("id")?.as_i64()?;
            orm::update(&c.db, "combat_sessions", cid, &[("combatants_json", s(&combat_text))])?;
            combat_touch(c, combat)?;
            *combat = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cid)?;
        }
    }
    let rev = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("scene_rev".into(), json!(rev));
    if let Some(combat) = cs.as_ref() {
        out.insert("combat_rev".into(), json!(combat.get("rev").and_then(|v| v.as_i64()).unwrap_or(0)));
    }
    out.insert("scene_changed".into(), json!(true));
    sc.insert("scene_rev".into(), json!(rev));
    sc_interaction_audit(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions, StatusCode::OK, &Value::Object(out.clone()));
    json_response(&Value::Object(out))
}

pub(super) fn sc_move_token(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = c.json()?;
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::MoveToken, &b) {
        Some(target) => target,
        None => return Some(bad400("token_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, true)? {
        return Some(response);
    }
    let token = match b.get("token_id") {
        Some(Value::String(t)) if !t.is_empty() => t.clone(),
        _ => return Some(bad400("token_id required")),
    };
    let num = |k: &str| -> Option<f64> {
        match b.get(k) {
            Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
            _ => None,
        }
    };
    let x = match num("x") { Some(v) => v, None => return Some(bad400("x must be a finite JSON number")) };
    let y = match num("y") { Some(v) => v, None => return Some(bad400("y must be a finite JSON number")) };
    let cw = sc.get("canvas_width").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(2000) as f64;
    let ch = sc.get("canvas_height").and_then(|v| v.as_i64()).filter(|v| *v != 0).unwrap_or(1500) as f64;
    if x == 0.0 || y == 0.0 {
        if x.is_sign_negative() || y.is_sign_negative() {
            return Some(bad400("Coordinates must not be negative"));
        }
    }
    let fx = x.max(0.0).min(cw);
    let fy = y.max(0.0).min(ch);
    if !sc_interaction_position_visible(c, &sc, &elements, fx, fy) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That position is not visible"));
    }
    let wid = sc.get("world_id")?.as_i64()?;
    let own: Vec<i64> = if c.p.is_gm { vec![] } else { sc_own_pcs(c, wid)?.iter().filter_map(|p| p.get("id").and_then(|i| i.as_i64())).collect() };
    let is_gm = c.p.is_gm;
    let strict_elements = elements.clone();
    let el = sc_find(&mut elements, &token, None)?;
    if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That token is not visible"));
    }
    if !is_gm {
        let mine = el.get("pc_id").and_then(|v| v.as_i64()).is_some_and(|p| own.contains(&p)) && !el.get("pc_id").is_some_and(|v| v.is_f64());
        if !mine || sc_closed(el) {
            return None;
        }
    }
    let pc_id = el.get("pc_id").and_then(Value::as_i64);
    let token_radius = el.get("r").and_then(Value::as_f64).unwrap_or(20.0);
    let (from_x, from_y) = (
        el.get("x").and_then(Value::as_f64).unwrap_or(fx),
        el.get("y").and_then(Value::as_f64).unwrap_or(fy),
    );
    el.insert("x".into(), Value::Number(serde_json::Number::from_f64(fx)?));
    el.insert("y".into(), Value::Number(serde_json::Number::from_f64(fy)?));
    if let Some(pc_id) = pc_id {
        if let Some((destination_slug, destination_x, destination_y)) =
            crate::map_floors::portal_destination(&elements, pc_id, from_x, from_y, fx, fy, token_radius)
        {
            let source_group = schematic_floor_group(&c.db, sc.get("id")?.as_i64()?);
            let destination = c.db.query_row(
                "SELECT * FROM schematics WHERE slug = ?1 AND world_id = ?2 AND is_html = 0",
                rusqlite::params![destination_slug, wid],
                |r| crate::layout::row_map(r),
            ).ok();
            if let (Some(source_group), Some(destination)) = (source_group, destination) {
                let destination_id = destination.get("id").and_then(Value::as_i64)?;
                let same_group = schematic_floor_group(&c.db, destination_id).as_deref() == Some(source_group.as_str());
                if same_group {
                    if let Some(mut destination_elements) = parse_elements_json(&destination) {
                        let moved_token = elements.iter()
                            .find(|e| e.get("id").and_then(Value::as_str) == Some(token.as_str()))
                            .cloned()?;
                        let mut moved_token = moved_token;
                        moved_token["x"] = json!(destination_x);
                        moved_token["y"] = json!(destination_y);
                        crate::map_floors::remove_pc_tokens(&mut destination_elements, pc_id, &token);
                        destination_elements.push(moved_token);
                        crate::map_floors::remove_pc_tokens(&mut elements, pc_id, &token);
                        let source_text = nd_render::py_dumps(&Value::Array(elements.clone()));
                        let destination_text = nd_render::py_dumps(&Value::Array(destination_elements));
                        let sid = sc.get("id")?.as_i64()?;
                        orm::update(&c.db, "schematics", sid, &[("elements_json", s(&source_text))])?;
                        orm::update(&c.db, "schematics", destination_id, &[("elements_json", s(&destination_text))])?;
                        if let Some(cs_id) = sc.get("combat_session_id").and_then(Value::as_i64).filter(|id| *id != 0) {
                            if let Some(cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) {
                                let Value::Array(source_elements) = serde_json::from_str::<Value>(&source_text).ok()? else { return None };
                                let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &source_elements, &cs)?;
                                if changed {
                                    orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
                                    let fresh = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
                                    combat_touch(c, &fresh)?;
                                }
                            }
                        }
                        let source_rev = orm::bump_scene(&c.db, sid, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
                        orm::bump_scene(&c.db, destination_id, wid)?;
                        sc.insert("scene_rev".into(), json!(source_rev));
                        let result = json!({
                            "ok": true,
                            "transition": {
                                "slug": destination_slug,
                                "url": format!("/maps/schematic/{destination_slug}/view"),
                                "x": destination_x,
                                "y": destination_y
                            },
                            "scene_rev": source_rev
                        });
                        sc_interaction_audit(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions, StatusCode::OK, &result);
                        return json_response(&result);
                    }
                }
            }
        }
    }
    let elements_text = nd_render::py_dumps(&Value::Array(elements));
    let sid = sc.get("id")?.as_i64()?;
    orm::update(&c.db, "schematics", sid, &[("elements_json", s(&elements_text))])?;
    if let Some(cs_id) = sc.get("combat_session_id").and_then(|v| v.as_i64()).filter(|id| *id != 0) {
        if let Some(cs) = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id) {
            let Value::Array(elements) = serde_json::from_str::<Value>(&elements_text).ok()? else { return None };
            let (changed, combat_text) = scene_sync_tokens_to_combat(c, &sc, &elements, &cs)?;
            if changed {
                orm::update(&c.db, "combat_sessions", cs_id, &[("combatants_json", s(&combat_text))])?;
                let fresh = row(&c.db, "SELECT * FROM combat_sessions WHERE id = ?1", cs_id)?;
                combat_touch(c, &fresh)?;
            }
        }
    }
    let new_rev = orm::bump_scene(&c.db, sid, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({"ok": true, "scene_rev": new_rev});
    sc_interaction_audit(c, &sc, crate::interactions::Action::MoveToken, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

pub(super) fn sc_pickup(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = c.json()?;
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::PickupItem, &b) {
        Some(target) => target,
        None => return Some(bad400("token_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::PickupItem, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }
    let token = target.id.clone();
    let wid = sc.get("world_id")?.as_i64()?;
    let pc = sc_active_pc(c, wid, &elements)??;
    if let Some(requested) = b.get("pc_id").and_then(Value::as_i64) {
        if pc.get("id").and_then(|v| v.as_i64()) != Some(requested) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
        }
    }
    let strict_elements = elements.clone();
    let el = match sc_find(&mut elements, &token, Some("item")) {
        Some(e) => e,
        None => return Some(crate::idpages::refusal(404)),
    };
    if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That item is not visible"));
    }
    if let (Some(x), Some(y)) = (el.get("x").and_then(Value::as_f64), el.get("y").and_then(Value::as_f64)) {
        if !sc_interaction_position_visible(c, &sc, &strict_elements, x, y) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That item is not visible"));
        }
    }
    if el.get("visible_to_players").map(|v| crate::edits::py_truthy_pub(Some(v))).unwrap_or(true) == false {
        return Some(crate::idpages::refusal(403));
    }
    if py_truthy(el.get("locked")) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "This item is locked"));
    }
    let qty = match el.get("qty") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 1,
        Some(Value::Number(n)) if n.as_i64() == Some(0) => 1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return Some(bad400("Item quantity must be a whole number")),
    };
    if qty < 1 || qty > 9999 {
        return Some(bad400("Item quantity is out of range"));
    }
    let name = match el.get("name") {
        None | Some(Value::Null) => "Item".to_string(),
        Some(Value::String(t)) if t.is_empty() => "Item".to_string(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    let eq = match sc_merge_item(&pc, &name, qty) {
        Some(t) => t,
        None => { eprintln!("PU: merge declined name={name}"); return None; }
    };
    elements.retain(|e| e.get("id").and_then(|i| i.as_str()) != Some(token.as_str()));
    orm::update(&c.db, "player_characters", pc.get("id")?.as_i64()?, &[("equipment_json", s(&eq))])?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements))))])?;
    let new_rev = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({"ok": true, "name": name, "qty": qty, "scene_rev": new_rev});
    sc_interaction_audit(c, &sc, crate::interactions::Action::PickupItem, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}

/// `float(v or 0)` for a JSON number (text float() reads: Python's)
pub(super) fn py_float_or0(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Some(0.0),
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()),
        Some(Value::String(t)) if t.is_empty() => Some(0.0),
        _ => None,
    }
}

pub(super) fn sc_buy(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = c.json()?;
    let (mut sc, mut elements) = sc_for_player(c, slug)?;
    let revisions = match sc_interaction_revisions(c, &sc, &b)? {
        Ok(revisions) => revisions,
        Err(response) => return Some(response),
    };
    let target = match crate::interactions::target_for(crate::interactions::Action::BuyItem, &b) {
        Some(target) => target,
        None => return Some(bad400("token_id and stock_id required")),
    };
    if let Some(response) = sc_interaction_replay(c, &sc, crate::interactions::Action::BuyItem, &target, &revisions)? {
        return Some(response);
    }
    if let Some(response) = sc_interaction_stale(c, &sc, &revisions, false)? {
        return Some(response);
    }
    let token = b.get("token_id").filter(|v| py_truthy(Some(v)))?.as_str()?.to_string();
    let stock_id = b.get("stock_id").filter(|v| py_truthy(Some(v)))?.as_str()?.to_string();
    let wid = sc.get("world_id")?.as_i64()?;
    let pc = sc_active_pc(c, wid, &elements)??;
    if let Some(requested) = b.get("pc_id").and_then(Value::as_i64) {
        if pc.get("id").and_then(|v| v.as_i64()) != Some(requested) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That character is not yours"));
        }
    }
    let strict_elements = elements.clone();
    let el = match sc_find(&mut elements, &token, Some("merchant")) {
        Some(e) => e,
        None => return Some(crate::idpages::refusal(404)),
    };
    if !sc_interaction_element_visible(c, &sc, &strict_elements, el) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That merchant is not visible"));
    }
    if let (Some(x), Some(y)) = (el.get("x").and_then(Value::as_f64), el.get("y").and_then(Value::as_f64)) {
        if !sc_interaction_position_visible(c, &sc, &strict_elements, x, y) {
            return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "That merchant is not visible"));
        }
    }
    if el.get("visible_to_players").map(|v| crate::edits::py_truthy_pub(Some(v))).unwrap_or(true) == false {
        return Some(crate::idpages::refusal(403));
    }
    if py_truthy(el.get("locked")) {
        return Some(crate::ai_more::detail(StatusCode::FORBIDDEN, "This merchant is locked"));
    }
    let inv = match el.get_mut("inventory") {
        Some(Value::Array(a)) => a,
        _ => return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is out of stock")),
    };
    if !inv.iter().all(|r| r.is_object()) {
        return None;
    }
    let stock = match inv.iter_mut().find(|r| r.get("id").and_then(|i| i.as_str()) == Some(stock_id.as_str())) {
        Some(Value::Object(o)) => o,
        _ => return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is out of stock")),
    };
    let qty = match stock.get("qty") {
        None => -1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        Some(Value::Bool(false)) | Some(Value::Null) => -1, // qty or -1: falsy is -1, "endless"
        _ => return Some(bad400("Stock quantity must be a whole number or -1")),
    };
    if qty != -1 && qty <= 0 {
        return Some(crate::ai_more::detail(StatusCode::NOT_FOUND, "That item is out of stock"));
    }
    // float(stock.get("price") or 0): a numeric text float() reads ("3"), 0 for falsy; text float()
    // raises on is Python's 500 (decline)
    let price = match stock.get("price") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => 0.0,
        Some(Value::String(t)) if t.is_empty() => 0.0,
        Some(v) => match py_float(Some(v)) {
            Err(_) => return None,
            Ok(None) => return None,
            Ok(Some(f)) if f.is_finite() => f,
            Ok(Some(_)) => return None,
        },
    };
    if price < 0.0 {
        return Some(bad400("Price must not be negative"));
    }
    let abbr_raw = match stock.get("currency_abbr") {
        None | Some(Value::Null) => "CR".to_string(),
        Some(Value::String(t)) if t.is_empty() => "CR".to_string(),
        Some(Value::String(t)) => t.clone(),
        _ => return None,
    };
    let abbr = strip(&abbr_raw).to_lowercase();
    let raw_cur = pc.get("currency_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("[]").to_string();
    let Value::Array(mut currency) = canonical_json(&raw_cur)? else { return None };
    if !currency.iter().all(|e| e.is_object()) {
        return None;
    }
    let mut idx = None;
    for (i, e) in currency.iter().enumerate() {
        let a = match e.get("abbr") {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(t)) => strip(t).to_lowercase(),
            _ => return None,
        };
        if a == abbr {
            idx = Some(i);
            break;
        }
    }
    let Some(entry) = currency.get_mut(idx?)?.as_object_mut() else {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, format!("Your character doesn't have {abbr_raw}")));
    };
    let have = py_float_or0(entry.get("value"))?;
    if have < price {
        return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Insufficient funds"));
    }
    let left = have - price;
    entry.insert("value".into(), Value::Number(serde_json::Number::from_f64(left)?));
    let entry_abbr = entry.get("abbr").cloned().unwrap_or(Value::Null);
    if qty != -1 {
        stock.insert("qty".into(), json!(qty - 1));
    }
    let item_name = stock.get("name").cloned().unwrap_or(Value::Null);
    let merge_name = match &item_name {
        Value::Null => "Item".to_string(),
        Value::String(t) if t.is_empty() => "Item".to_string(),
        Value::String(t) => t.clone(),
        _ => return None,
    };
    let mut pc2 = pc.clone();
    let cur_text = nd_render::py_dumps(&Value::Array(currency));
    pc2.insert("currency_json".into(), json!(cur_text));
    let eq = sc_merge_item(&pc2, &merge_name, 1)?;
    orm::update(&c.db, "player_characters", pc.get("id")?.as_i64()?, &[("currency_json", s(&cur_text)), ("equipment_json", s(&eq))])?;
    orm::update(&c.db, "schematics", sc.get("id")?.as_i64()?, &[("elements_json", s(&nd_render::py_dumps(&Value::Array(elements))))])?;
    let new_rev = orm::bump_scene(&c.db, sc.get("id")?.as_i64()?, wid).unwrap_or_else(|| scene_rev(&sc) + 1);
    sc.insert("scene_rev".into(), json!(new_rev));
    let result = json!({"ok": true, "item": {"name": item_name, "qty": 1}, "currency": {"abbr": entry_abbr, "value": left}, "scene_rev": new_rev});
    sc_interaction_audit(c, &sc, crate::interactions::Action::BuyItem, &target, &revisions, StatusCode::OK, &result);
    json_response(&result)
}
