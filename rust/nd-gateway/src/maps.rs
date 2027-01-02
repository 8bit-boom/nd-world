//! Map pages (app/main.py): the image maps stored as JSON files next to the database, and schematic maps in the database.
//! `None` = not sure: the page goes to Python.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    body::Body,
    http::{HeaderMap, Response, Uri},
};
use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::pages::{render_with, section_ok, Pages};

pub fn maps_dir(cfg: &Config) -> Option<PathBuf> {
    Some(cfg.db_path.parent()?.join("maps"))
}

/// `_iter_world_maps`: (slug, data) of the world's map files, by file name. A file Python reads differently (JSON with NaN, a
/// world id that is not a plain integer, a document that is not an object) makes the whole page Python's.
pub fn world_maps(db: &rusqlite::Connection, cfg: &Config, wid: i64) -> Option<Vec<(String, Map<String, Value>)>> {
    let dir = maps_dir(cfg)?;
    let Ok(entries) = std::fs::read_dir(&dir) else { return Some(vec![]) };
    let mut files: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().map_or(false, |x| x == "json")).collect();
    files.sort();
    let mut out = vec![];
    for f in files {
        let Some(stem) = f.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()) else { return None };
        if !f.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&f).ok()?;
        let data: Value = serde_json::from_str(&text).ok()?;
        let Value::Object(data) = data else { return None };
        let owner = match data.get("world_id") {
            None => 1,
            Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
            Some(Value::String(_)) | Some(Value::Null) | Some(Value::Array(_)) | Some(Value::Object(_)) => continue,
            _ => return None,
        };
        if owner == wid && crate::grp::map_visible(db, &data) {
            out.push((stem, data));
        }
    }
    Some(out)
}

/// The picture of a map: bundled (static/maps) first, then uploaded (uploads/maps)
pub fn map_image(cfg: &Config, slug: &str) -> Option<Option<String>> {
    let uploads = cfg.db_path.parent()?.join("uploads").join("maps");
    let statics = cfg.static_dir.join("maps");
    for ext in [".webp", ".jpg", ".jpeg", ".png", ".avif"] {
        if Path::new(&statics).join(format!("{slug}{ext}")).exists() {
            return Some(Some(format!("/static/maps/{slug}{ext}")));
        }
        if uploads.join(format!("{slug}{ext}")).exists() {
            return Some(Some(format!("/uploads/maps/{slug}{ext}")));
        }
    }
    Some(None)
}

/// `len()` of a JSON value the way Python counts it (None for a type len() refuses)
/// `str(x)` for the folder value: a string as is, a missing/null one is empty (Python's `str(raw or "")`).
fn py_str(v: &Value) -> String {
    match v {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn py_len(v: &Value) -> Option<usize> {
    match v {
        Value::Array(a) => Some(a.len()),
        Value::Object(o) => Some(o.len()),
        Value::String(s) => Some(s.chars().count()),
        _ => None,
    }
}

/// `GET /maps` (app/main.py `maps_page`)
pub fn maps_page(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let world = p.world.clone()?;
    if !section_ok(&p, Some(&world), "maps")? {
        return None;
    }
    let wid = world.get("id")?.as_i64()?;
    let mut maps = vec![];
    for (slug, data) in world_maps(&db, cfg, wid)? {
        let markers = match data.get("markers") {
            None => 0,
            Some(v) => py_len(v)?,
        };
        maps.push(json!({
            "slug": slug,
            "name": data.get("name").cloned().unwrap_or_else(|| json!(slug)),
            "width": data.get("width").cloned().unwrap_or(json!(0)),
            "height": data.get("height").cloned().unwrap_or(json!(0)),
            "markers": markers,
            "image_url": map_image(cfg, &slug)?,
            "workspace_url": crate::cartographer::workspace_url("map", &slug),
            "folder": crate::map_folders::norm(data.get("folder").map_or(String::new(), |v| py_str(v)).as_str()),
        }));
    }
    let mut st = db.prepare_cached("SELECT * FROM schematics WHERE world_id = ?1 ORDER BY name, id").ok()?;
    let mut schematics = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    for schematic in &mut schematics {
        let url = schematic.get("slug").and_then(Value::as_str)
            .and_then(|slug| crate::cartographer::workspace_url("schematic", slug));
        schematic.insert("workspace_url".into(), json!(url));
    }
    if !p.is_gm {
        let viewer = crate::audience::Viewer::Player(p.user_id);
        schematics.iter_mut().for_each(|s| crate::audience::clean_row(s, viewer, &["description"]));
    }
    // a strict map's picture, in any size, is not for someone who does not edit Maps: their card shows none (never the thumbnail)
    if !crate::pages::edit_level(&p, &world, "maps")? {
        let data_dir = cfg.db_path.parent()?;
        for schematic in &mut schematics {
            let url = schematic.get("image_url").and_then(Value::as_str).unwrap_or("");
            let picture = url.split_once("/uploads/").map(|(_, rel)| percent_encoding::percent_decode_str(rel).decode_utf8_lossy().into_owned());
            let veiled = crate::edits::map_is_strict(schematic).unwrap_or(true)
                || match picture {
                    Some(rel) => crate::upload_access::strict_locked(&db, data_dir, p.user_id, &rel)?,
                    None => false,
                };
            if veiled {
                schematic.insert("veiled".into(), json!(true));
                schematic.insert("image_url".into(), Value::Null);
            }
        }
    }
    let sfold = |s: &Map<String, Value>| crate::map_folders::norm(s.get("folder").and_then(|v| v.as_str()).unwrap_or(""));
    let mfold = |m: &Value| m["folder"].as_str().unwrap_or("").to_string();
    let all_folders: Vec<String> = maps.iter().map(mfold).chain(schematics.iter().map(sfold)).collect();
    let fold = crate::map_folders::view(&crate::pages::query_param(uri, "folder").unwrap_or_default(), &all_folders);
    let cur = fold["current"].as_str().unwrap_or("").to_string();
    let maps: Vec<Value> = maps.into_iter().filter(|m| mfold(m) == cur).collect();
    let schematics: Vec<Map<String, Value>> = schematics.into_iter().filter(|s| sfold(s) == cur).collect();
    let gallery = if p.is_gm { crate::gallery::all_world_image_urls(&db, wid)? } else { vec![] };
    p.ctx.insert("fold".into(), fold);
    p.ctx.insert("maps".into(), Value::Array(maps));
    p.ctx.insert("schematics".into(), Value::Array(schematics.into_iter().map(Value::Object).collect()));
    p.ctx.insert("gallery_images".into(), Value::Array(gallery));
    render_with(pages, "maps.html", p.ctx, headers)
}

/// `map_tiles.meta_for`: the finished pyramid's meta; none yet means a cut is queued here and the page shows the single picture (Null); a
/// picture this port cannot cut (AVIF ...) is Python's
fn tiles_meta(cfg: &Config, slug: &str, image_url: &str, map_w: i64, map_h: i64) -> Option<Value> {
    let src = match image_url.strip_prefix("/static/") {
        Some(rest) => cfg.static_dir.join(rest),
        None => cfg.db_path.parent()?.join("uploads").join(image_url.strip_prefix("/uploads/")?),
    };
    match crate::tiles::meta_for(cfg, slug, &src, map_w, map_h) {
        crate::tiles::Meta::Ready(m) => Some(m),
        crate::tiles::Meta::None => Some(Value::Null),
        crate::tiles::Meta::Decline => None,
    }
}

/// `GET /maps/<slug>` (app/main.py `map_viewer`)
pub fn map_viewer(pages: &Pages, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<Response<Body>> {
    let slug = uri.path().strip_prefix("/maps/")?;
    if slug.is_empty() || slug == "new" || !slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    let jf = maps_dir(cfg)?.join(format!("{slug}.json"));
    // Python: a missing json, or one _map_data cannot read, is a 404 (after its auth gate) - the same answer
    let raw = std::fs::read_to_string(&jf);
    let data: Option<Value> = raw.ok().and_then(|t| serde_json::from_str(&t).ok());
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let mut p = crate::layout::build(&db, cfg, "GET", uri, headers, now)?;
    let Some(data) = data else { return Some(crate::idpages::refusal(404)) };
    let Value::Object(data) = data else { return Some(crate::idpages::refusal(404)) };
    let world = p.world.clone()?;
    let wid = world.get("id")?.as_i64()?;
    let owner = match data.get("world_id") {
        None => 1,
        Some(v) => v.as_i64()?,
    };
    if owner != wid || !section_ok(&p, Some(&world), "maps")? || !crate::grp::map_visible(&db, &data) {
        return None;
    }
    let image_url = map_image(cfg, slug)?;
    let tiles = match &image_url {
        Some(u) => {
            let dim = |k: &str| data.get(k).and_then(|v| v.as_f64()).map_or(0, |f| f as i64);
            tiles_meta(cfg, slug, u, dim("width").max(1), dim("height").max(1))?
        }
        None => Value::Null,
    };
    // the map's overlay row: a map seen for the first time gets one from Python
    if db.query_row("SELECT 1 FROM map_overlays WHERE slug = ?1", [slug], |_| Ok(())).is_err() {
        use rusqlite::types::Value as Sql;
        crate::orm::insert(&db, "map_overlays", &[("slug", Sql::Text(slug.into())), ("custom_markers_json", Sql::Text("[]".into())), ("custom_regions_json", Sql::Text("[]".into()))])?;
    }
    let overlay = db.query_row("SELECT * FROM map_overlays WHERE slug = ?1 ORDER BY id LIMIT 1", [slug], |r| crate::layout::row_map(r)).ok()?;
    // {lowercased name: id} of the entities the viewer may see
    let vis = if p.is_gm { "" } else { " AND (visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?2))" };
    let mut st = db.prepare_cached(&format!("SELECT name, id FROM entities WHERE world_id = ?1{vis} ORDER BY id")).ok()?;
    let mut names = Map::new();
    let rows: Vec<(String, i64)> = if p.is_gm {
        st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?
    } else {
        st.query_map([wid, p.user_id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?
    };
    for (n, id) in rows {
        names.insert(n.to_lowercase(), json!(id));
    }
    let mut st = db.prepare_cached("SELECT slug, name FROM schematics WHERE world_id = ?1 ORDER BY name, id").ok()?;
    let schematics: Vec<Value> = st
        .query_map([wid], |r| Ok(json!({"slug": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?})))
        .ok()?
        .collect::<Result<_, _>>()
        .ok()?;
    let mut st = db.prepare_cached("SELECT * FROM parties WHERE world_id = ?1 ORDER BY name, id").ok()?;
    let parties = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    let mut payload = vec![];
    for party in &parties {
        payload.push(json!({"id": party.get("id")?, "name": party.get("name")?, "member_count": crate::pages::party_member_count(&db, &p, party, wid)?}));
    }
    let mut pins = vec![];
    let mut by_id = parties.clone();
    by_id.sort_by_key(|x| x.get("id").and_then(|v| v.as_i64()));
    for party in &by_id {
        let raw = party.get("location_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("{}");
        let Value::Object(loc) = serde_json::from_str::<Value>(raw).ok()? else { return None };
        if loc.get("kind").and_then(|v| v.as_str()) != Some("map") || loc.get("slug").and_then(|v| v.as_str()) != Some(slug) {
            continue;
        }
        pins.push(json!({"id": party.get("id")?, "name": party.get("name")?, "member_count": crate::pages::party_member_count(&db, &p, party, wid)?,
                         "lat": loc.get("lat").cloned().unwrap_or(Value::Null), "lng": loc.get("lng").cloned().unwrap_or(Value::Null)}));
    }
    let c = &mut p.ctx;
    c.insert("map_data".into(), Value::Object(data));
    c.insert("image_url".into(), json!(image_url.unwrap_or_default()));
    c.insert("slug".into(), json!(slug));
    c.insert("map_tiles".into(), tiles);
    c.insert("overlay".into(), Value::Object(overlay));
    c.insert("ename_map".into(), json!(nd_render::py_dumps(&Value::Object(names))));
    c.insert("is_gm".into(), json!(p.is_gm));
    c.insert("schematics_json".into(), json!(nd_render::py_dumps(&Value::Array(schematics))));
    c.insert("world_parties_json".into(), json!(nd_render::py_dumps(&Value::Array(payload))));
    c.insert("party_pins_json".into(), json!(nd_render::py_dumps(&Value::Array(pins))));
    render_with(pages, "map_viewer.html", p.ctx, headers)
}

#[cfg(test)]
mod tests {
    use minijinja::{context, AutoEscape, Environment, Value};
    use serde_json::json;

    fn render_maps(is_gm: bool, can_edit: bool, maps: serde_json::Value, schematics: serde_json::Value) -> String {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| AutoEscape::None);
        env.add_template("base.html", "{% block content %}{% endblock %}").unwrap();
        env.add_template("_views.html", "{% macro pl_bar(section) %}{% endmacro %}{% macro pl_attrs(section, request) %}data-view=\"grid\"{% endmacro %}").unwrap();
        env.add_template("_gallery_picker_modal.html", "").unwrap();
        env.add_template("maps.html", include_str!("../../../assets/templates/maps.html")).unwrap();
        env.add_function("can_edit", move |_: Value| can_edit);
        env.add_function("asset_v", |_: String| "test");
        for filter in ["wq", "urlencode", "thumb"] {
            env.add_filter(filter, |s: String| s);
        }
        env.get_template("maps.html").unwrap().render(context! {
            request => json!({"state": {"user": {"is_gm": is_gm}}}),
            world => json!({"slug": "test-world"}),
            fold => json!({"current": "", "crumbs": [], "subfolders": [], "all": []}),
            maps => maps,
            schematics => schematics,
        }).unwrap()
    }

    #[test]
    fn maps_and_schematics_share_one_collection_without_changing_access() {
        let maps = json!([{"slug":"town", "name":"Town", "width":100, "height":100, "markers":0, "image_url":null, "folder":"", "workspace_url":"/cartographer?kind=map&slug=town"}]);
        let schematics = json!([
            {"slug":"dungeon", "name":"Dungeon", "is_html":false, "image_url":null, "folder":"", "workspace_url":"/cartographer?kind=schematic&slug=dungeon"},
            {"slug":"old-html", "name":"Old HTML", "is_html":true, "image_url":null, "folder":"", "workspace_url":"/cartographer?kind=schematic&slug=old-html"}
        ]);
        for (gm, editor) in [(true, true), (false, true), (false, false)] {
            let html = render_maps(gm, editor, maps.clone(), schematics.clone());
            assert_eq!(html.matches("class=\"maps-grid\"").count(), 1);
            assert!(html.contains("Town") && html.contains("Dungeon") && html.contains("Old HTML"));
            assert!(!html.contains("No maps found."));
            assert_eq!(html.contains("href=\"/cartographer\""), gm);
            assert_eq!(html.contains("map-projects.js"), gm);
            assert_eq!(html.contains("+ New Schematic"), editor);
            if gm {
                assert!(html.contains("href=\"/cartographer?kind=map&slug=town\""));
                assert!(html.contains("href=\"/cartographer?kind=schematic&slug=dungeon\""));
                assert!(html.contains("href=\"/cartographer?kind=schematic&slug=old-html\""));
            } else if editor {
                assert!(html.contains("href=\"/maps/town\""));
                assert!(html.contains("href=\"/maps/schematic/dungeon\""));
                assert!(html.contains("href=\"/maps/schematic/old-html\""));
            } else {
                assert!(html.contains("href=\"/maps/town\""));
                assert!(html.contains("href=\"/maps/schematic/dungeon/view\""));
                assert!(!html.contains("href=\"/maps/schematic/old-html\""));
            }
        }
    }

    #[test]
    fn collection_only_shows_empty_message_when_both_kinds_are_empty() {
        let map = json!([{"slug":"town", "name":"Town", "width":100, "height":100, "markers":0, "image_url":null, "folder":""}]);
        let schematic = json!([{"slug":"dungeon", "name":"Dungeon", "is_html":false, "image_url":null, "folder":""}]);
        assert!(render_maps(true, true, json!([]), json!([])).contains("No maps found."));
        assert!(!render_maps(true, true, map, json!([])).contains("No maps found."));
        assert!(!render_maps(true, true, json!([]), schematic).contains("No maps found."));
    }
}
