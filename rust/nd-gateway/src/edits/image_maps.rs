//! image maps (app/main.py map_rename / map_delete): JSON files next to the database
use super::*;

// ── image maps (app/main.py map_rename / map_delete): JSON files next to the database ──

/// The map file and its data, when it belongs to the active world and the viewer may edit maps
pub(super) fn own_map(c: &Ctx, slug: &str) -> Option<(std::path::PathBuf, Map<String, Value>)> {
    let jf = crate::maps::maps_dir(c.cfg)?.join(format!("{slug}.json"));
    let text = std::fs::read_to_string(&jf).ok()?;
    let Value::Object(data) = serde_json::from_str::<Value>(&text).ok()? else { return None };
    let owner = match data.get("world_id") {
        None => 1,
        Some(Value::Number(n)) => n.as_i64()?,
        _ => return None,
    };
    if Some(owner) != c.world_id() || !c.can_edit_section("maps")? || !crate::grp::map_visible(&c.db, &data) {
        return None;
    }
    Some((jf, data))
}

/// `POST /api/maps/<slug>/overlay` (app/main.py `save_map_overlay`): the GM's own markers and regions on an image map, each list at most 500 long.
/// A body Python cannot read is its 500 (not ours); a map that is not this world's, or no edit right on maps, is Python's 404 / 403.
pub(super) fn map_overlay_save(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    own_map(c, slug)?;
    if !plain_numbers(c.body) {
        return None;
    }
    let Value::Object(body) = c.json_value()? else { return None };
    let list = |k: &str| body.get(k).cloned().unwrap_or_else(|| json!([]));
    let (Value::Array(markers), Value::Array(regions)) = (list("custom_markers"), list("custom_regions")) else {
        return Some(bad400("custom_markers and custom_regions must be lists"));
    };
    if markers.len() > 500 || regions.len() > 500 {
        return Some(bad400("Too many markers/regions \u{2014} limit is 500 each"));
    }
    let (m_text, r_text) = (nd_render::py_dumps(&Value::Array(markers)), nd_render::py_dumps(&Value::Array(regions)));
    let existing: Option<i64> = c.db.query_row("SELECT id FROM map_overlays WHERE slug = ?1 ORDER BY id LIMIT 1", [slug], |r| r.get(0)).ok();
    match existing {
        Some(id) => {
            orm::update(&c.db, "map_overlays", id, &[("custom_markers_json", s(&m_text)), ("custom_regions_json", s(&r_text))])?;
        }
        None => {
            orm::insert(&c.db, "map_overlays", &[("slug", s(slug)), ("custom_markers_json", s(&m_text)), ("custom_regions_json", s(&r_text))])?;
        }
    }
    json_response(&json!({"ok": true}))
}
