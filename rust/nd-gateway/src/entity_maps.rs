//! Links between a Location (an entity) and the maps that show it: a drawn map, a battle-map schematic, or a Map Maker
//! project (optionally one floor of it). The GM links; the Location page lists its maps, and each map page names its
//! Location. A link is hidden from players until the GM switches it on, and a player only ever sees a link to an entity
//! and a map they may already open.
//!
//! * `GET  /api/entities/{id}/maps`            the links of one entity (the GM sees all; others the visible ones)
//! * `POST /api/entities/{id}/maps`            GM: `{kind, ref, floor?, label?, visible?}` add or change a link
//! * `POST /api/entities/{id}/maps/delete`     GM: `{kind, ref, floor?}`
//! * `GET  /api/entities/{id}/brief`           name, kind and a short summary of an entity this person may open (a marker's popup)
//! * `GET  /api/map-links/choices`             GM: what can be linked (maps, schematics, Map Maker projects, locations)
//! * `GET  /api/map-links/for?kind=&ref=&floor=`  the Locations linked to one map, as that viewer may see them

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode, Uri};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

enum Route {
    Entity(i64),
    EntityAdd(i64),
    EntityDelete(i64),
    Brief(i64),
    Choices,
    For,
}

fn parse_route(method: &Method, path: &str) -> Option<Route> {
    let num = |s: &str| -> Option<i64> { (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|n| *n > 0) };
    if let Some(rest) = path.strip_prefix("/api/entities/") {
        let parts: Vec<&str> = rest.split('/').collect();
        return match (method.as_str(), parts.as_slice()) {
            ("GET", [id, "maps"]) => Some(Route::Entity(num(id)?)),
            ("POST", [id, "maps"]) => Some(Route::EntityAdd(num(id)?)),
            ("POST", [id, "maps", "delete"]) => Some(Route::EntityDelete(num(id)?)),
            ("GET", [id, "brief"]) => Some(Route::Brief(num(id)?)),
            _ => None,
        };
    }
    match (method.as_str(), path) {
        ("GET", "/api/map-links/choices") => Some(Route::Choices),
        ("GET", "/api/map-links/for") => Some(Route::For),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse_route(method, path).is_some()
}

fn reply(status: StatusCode, value: &Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::VARY, "Cookie")
        .body(Body::from(nd_render::py_dumps_compact(value)))
        .unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": msg}))
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse_route(&method, uri.path())?;
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 16 * 1024).await {
            Ok(b) => b,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    tokio::task::spawn_blocking(move || route_blocking(&cfg, route, &method, &uri, &headers, &body)).await.ok()
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub(crate) fn plain(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// May this person open this entity? The GM always; others when it is visible to players or shared with them.
fn entity_visible(db: &Connection, world_id: i64, entity_id: i64, user_id: i64, gm: bool) -> Option<(String, String)> {
    db.query_row(
        "SELECT name, kind FROM main.entities WHERE id = ?1 AND world_id = ?2
           AND (?4 != 0 OR visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM main.entity_player_access WHERE user_id = ?3))",
        params![entity_id, world_id, user_id, gm as i64],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    ).optional().ok().flatten()
}

/// The name of what a link points at, or None if it is gone (the link is then skipped).
fn target_name(db: &Connection, cfg: &Config, world_id: i64, kind: &str, reference: &str) -> Option<String> {
    match kind {
        "schematic" => db.query_row("SELECT name FROM main.schematics WHERE slug = ?1 AND world_id = ?2", params![reference, world_id], |r| r.get(0)).optional().ok().flatten(),
        "map" => crate::maps::world_maps(db, cfg, world_id)?.into_iter().find(|(slug, _)| slug == reference)
            .map(|(slug, data)| data.get("name").and_then(Value::as_str).unwrap_or(&slug).to_string()),
        "project" => project_manifest(cfg, reference).map(|m| m.get("name").and_then(Value::as_str).unwrap_or(reference).to_string()),
        _ => None,
    }
}

pub(crate) fn project_manifest(cfg: &Config, project: &str) -> Option<Value> {
    if !project.starts_with("doc_") || !plain(project, 64) {
        return None;
    }
    let raw = std::fs::read(cfg.accel_root.join("cartographer").join("data").join(project).join("manifest.json")).ok()?;
    let m: Value = serde_json::from_slice(&raw).ok()?;
    (m.get("id").and_then(Value::as_str) == Some(project)).then_some(m)
}

fn link_url(kind: &str, reference: &str, floor: &str, gm: bool, world_slug: &str) -> Option<String> {
    match kind {
        "map" => Some(format!("/maps/{reference}")),
        "schematic" => Some(if gm { format!("/maps/schematic/{reference}") } else { format!("/maps/schematic/{reference}/view") }),
        // The studio is GM-only.
        "project" if gm => Some(format!("/cartographer?project={reference}{}{}", if floor.is_empty() { String::new() } else { format!("&floor={floor}") },
                                        if world_slug.is_empty() { String::new() } else { format!("&w={world_slug}") })),
        _ => None,
    }
}

fn route_blocking(cfg: &Config, route: Route, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    let _ = crate::startup::ensure_entity_map_links(&db);
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, now_secs() as u64, None) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    let gm = di::actor_is_gm(&db, actor.user_id);
    let world_slug: String = db.query_row("SELECT slug FROM main.worlds WHERE id = ?1", [actor.world_id], |r| r.get(0)).unwrap_or_default();
    let input: Map<String, Value> = if body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(m)) => m,
            _ => return detail(StatusCode::BAD_REQUEST, "Send a JSON object"),
        }
    };

    match route {
        Route::Entity(id) => {
            if entity_visible(&db, actor.world_id, id, actor.user_id, gm).is_none() {
                return detail(StatusCode::NOT_FOUND, "Not found");
            }
            let rows = links_of(&db, "entity_id = ?1", params![id], actor.world_id);
            reply(StatusCode::OK, &json!({"ok": true, "links": present(&db, cfg, actor.world_id, &world_slug, rows, gm), "pins": pins_of(&db, cfg, actor.world_id, id)}))
        }
        Route::Brief(id) => {
            // A few words about a Location a marker points at: its name and where to open it, if this person may open it.
            let found = db.query_row(
                "SELECT name, kind, COALESCE(summary, '') FROM main.entities WHERE id = ?1 AND world_id = ?2
                   AND (?4 != 0 OR visible_to_players IS NOT 0 OR id IN (SELECT entity_id FROM main.entity_player_access WHERE user_id = ?3))",
                params![id, actor.world_id, actor.user_id, gm as i64], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional().ok().flatten();
            match found {
                Some((name, kind, summary)) if gm || crate::audience::text_for(&summary, crate::audience::Viewer::Player(actor.user_id)).is_some() => {
                    let summary = crate::audience::text_for(&summary, crate::audience::of(gm, actor.user_id)).unwrap_or_default();
                    reply(StatusCode::OK, &json!({
                    "ok": true, "id": id, "name": name, "kind": kind,
                    "summary": summary.chars().filter(|c| !c.is_control()).take(200).collect::<String>(), "url": format!("/entity/{id}"),
                }))
                }
                _ => detail(StatusCode::NOT_FOUND, "Not found"),
            }
        }
        Route::For => {
            let query = uri.query().unwrap_or("");
            let get = |k: &str| -> String {
                query.split('&').filter_map(|p| p.split_once('=')).find(|(key, _)| *key == k).map(|(_, v)| v.to_string()).unwrap_or_default()
            };
            let (kind, reference, floor) = (get("kind"), get("ref"), get("floor"));
            if !matches!(kind.as_str(), "map" | "schematic" | "project") || !(plain(&reference, 200)) || (!floor.is_empty() && !plain(&floor, 64)) {
                return detail(StatusCode::BAD_REQUEST, "Name the map: kind, ref and optionally floor");
            }
            // A link to the whole project counts for every floor of it, a floor link for that floor; asking for a project
            // without naming a floor (the studio's page) returns all of its links.
            let rows = if kind == "project" && floor.is_empty() {
                links_of(&db, "kind = ?1 AND ref = ?2 AND ?3 = ?3", params![kind, reference, floor], actor.world_id)
            } else {
                links_of(&db, "kind = ?1 AND ref = ?2 AND (floor_id = '' OR floor_id = ?3)", params![kind, reference, floor], actor.world_id)
            };
            let mut out = Vec::new();
            for row in rows {
                let Some((name, _)) = entity_visible(&db, actor.world_id, row.entity_id, actor.user_id, gm) else { continue };
                if !gm && !row.visible {
                    continue;
                }
                out.push(json!({"entity_id": row.entity_id, "name": name, "url": format!("/entity/{}", row.entity_id), "visible": row.visible, "floor": row.floor}));
            }
            reply(StatusCode::OK, &json!({"ok": true, "locations": out}))
        }
        Route::Choices => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let maps: Vec<Value> = crate::maps::world_maps(&db, cfg, actor.world_id).unwrap_or_default().into_iter()
                .map(|(slug, d)| json!({"ref": slug, "name": d.get("name").and_then(Value::as_str).unwrap_or(&slug)})).collect();
            let schematics: Vec<Value> = db.prepare("SELECT slug, name FROM main.schematics WHERE world_id = ?1 AND COALESCE(is_html, 0) = 0 ORDER BY name, id")
                .and_then(|mut st| st.query_map([actor.world_id], |r| Ok(json!({"ref": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?}))).map(|r| r.flatten().collect()))
                .unwrap_or_default();
            let mut projects: Vec<Value> = Vec::new();
            if let Ok(rd) = std::fs::read_dir(cfg.accel_root.join("cartographer").join("data")) {
                for entry in rd.flatten() {
                    let Some(id) = entry.file_name().to_str().map(str::to_string) else { continue };
                    let Some(m) = project_manifest(cfg, &id) else { continue };
                    let floors: Vec<Value> = m.get("floors").and_then(Value::as_array).map(|fs| fs.iter().filter_map(|f| {
                        let fid = f.get("id").and_then(Value::as_str).or_else(|| f.as_str())?;
                        Some(json!({"id": fid, "name": f.get("name").and_then(Value::as_str).unwrap_or(fid)}))
                    }).collect()).unwrap_or_default();
                    projects.push(json!({"ref": id, "name": m.get("name").and_then(Value::as_str).unwrap_or(&id), "floors": floors}));
                }
            }
            projects.sort_by(|a, b| a["name"].as_str().unwrap_or("").to_lowercase().cmp(&b["name"].as_str().unwrap_or("").to_lowercase()));
            let locations: Vec<Value> = db.prepare("SELECT id, name FROM main.entities WHERE world_id = ?1 AND kind = 'location' ORDER BY name, id LIMIT 500")
                .and_then(|mut st| st.query_map([actor.world_id], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?}))).map(|r| r.flatten().collect()))
                .unwrap_or_default();
            reply(StatusCode::OK, &json!({"ok": true, "maps": maps, "schematics": schematics, "projects": projects, "locations": locations}))
        }
        Route::EntityAdd(id) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let Some((_, kind_of_entity)) = entity_visible(&db, actor.world_id, id, actor.user_id, true) else { return detail(StatusCode::NOT_FOUND, "Not found") };
            if kind_of_entity != "location" {
                return detail(StatusCode::BAD_REQUEST, "Only Locations are linked to maps");
            }
            let kind = input.get("kind").and_then(Value::as_str).unwrap_or("");
            let reference = input.get("ref").and_then(Value::as_str).unwrap_or("");
            let floor = input.get("floor").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "map" | "schematic" | "project") || !plain(reference, 200) || (!floor.is_empty() && (kind != "project" || !plain(floor, 64))) {
                return detail(StatusCode::BAD_REQUEST, "Pick a map, a battle map or a Map Maker project (and a floor only for a project)");
            }
            if target_name(&db, cfg, actor.world_id, kind, reference).is_none() {
                return detail(StatusCode::NOT_FOUND, "That map does not exist in this world");
            }
            let label: String = input.get("label").and_then(Value::as_str).unwrap_or("").chars().filter(|c| !c.is_control()).take(80).collect();
            let visible = input.get("visible").and_then(Value::as_bool).unwrap_or(false);
            let saved = db.execute(
                "INSERT INTO main.entity_map_links (world_id, entity_id, kind, ref, floor_id, label, visible, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(entity_id, kind, ref, floor_id) DO UPDATE SET label = excluded.label, visible = excluded.visible",
                params![actor.world_id, id, kind, reference, floor, label.trim(), visible as i64, now_secs()]);
            if saved.is_err() {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the link");
            }
            let _ = crate::orm::touch(&db, actor.world_id);
            let rows = links_of(&db, "entity_id = ?1", params![id], actor.world_id);
            reply(StatusCode::OK, &json!({"ok": true, "links": present(&db, cfg, actor.world_id, &world_slug, rows, true)}))
        }
        Route::EntityDelete(id) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let kind = input.get("kind").and_then(Value::as_str).unwrap_or("");
            let reference = input.get("ref").and_then(Value::as_str).unwrap_or("");
            let floor = input.get("floor").and_then(Value::as_str).unwrap_or("");
            let _ = db.execute("DELETE FROM main.entity_map_links WHERE world_id = ?1 AND entity_id = ?2 AND kind = ?3 AND ref = ?4 AND floor_id = ?5",
                               params![actor.world_id, id, kind, reference, floor]);
            let _ = crate::orm::touch(&db, actor.world_id);
            let rows = links_of(&db, "entity_id = ?1", params![id], actor.world_id);
            reply(StatusCode::OK, &json!({"ok": true, "links": present(&db, cfg, actor.world_id, &world_slug, rows, true)}))
        }
    }
}

struct LinkRow {
    entity_id: i64,
    kind: String,
    reference: String,
    floor: String,
    label: String,
    visible: bool,
}

fn links_of(db: &Connection, filter: &str, args: impl rusqlite::Params, world_id: i64) -> Vec<LinkRow> {
    let sql = format!("SELECT entity_id, kind, ref, floor_id, label, visible FROM main.entity_map_links WHERE world_id = {world_id} AND {filter} ORDER BY kind, ref, floor_id");
    db.prepare(&sql).and_then(|mut st| {
        st.query_map(args, |r| Ok(LinkRow { entity_id: r.get(0)?, kind: r.get(1)?, reference: r.get(2)?, floor: r.get(3)?, label: r.get(4)?, visible: r.get::<_, i64>(5)? != 0 }))
            .map(|rows| rows.flatten().collect())
    }).unwrap_or_default()
}

/// Links as the page shows them: with the map's name and a URL this viewer can open; links to a map that is gone are left out,
/// and a player gets only the ones the GM switched on.
fn present(db: &Connection, cfg: &Config, world_id: i64, world_slug: &str, rows: Vec<LinkRow>, gm: bool) -> Vec<Value> {
    rows.into_iter().filter(|r| gm || r.visible).filter_map(|r| {
        let name = target_name(db, cfg, world_id, &r.kind, &r.reference)?;
        let url = link_url(&r.kind, &r.reference, &r.floor, gm, world_slug)?;
        let floor_name = if r.kind == "project" && !r.floor.is_empty() {
            project_manifest(cfg, &r.reference).and_then(|m| m.get("floors").and_then(Value::as_array).and_then(|fs| fs.iter().find_map(|f| {
                (f.get("id").and_then(Value::as_str) == Some(r.floor.as_str())).then(|| f.get("name").and_then(Value::as_str).unwrap_or("").to_string())
            }))).unwrap_or_default()
        } else { String::new() };
        let shown = if !r.label.is_empty() { r.label.clone() } else if floor_name.is_empty() { name.clone() } else { format!("{name} - {floor_name}") };
        Some(json!({"kind": r.kind, "ref": r.reference, "floor": r.floor, "label": r.label, "title": shown, "map_name": name, "url": url, "visible": r.visible}))
    }).collect()
}

/// The markers on drawn maps that open this Location (the GM set "Opens a Location" on them), as `{map, map_name, label, url}`.
/// Only maps this person can open are scanned (`world_maps` already applies the group rule), so a pin never reveals a hidden map.
fn pins_of(db: &Connection, cfg: &Config, world_id: i64, entity_id: i64) -> Vec<Value> {
    let mut out = Vec::new();
    for (slug, data) in crate::maps::world_maps(db, cfg, world_id).unwrap_or_default() {
        let raw: Option<String> = db.query_row("SELECT custom_markers_json FROM main.map_overlays WHERE slug = ?1 ORDER BY id LIMIT 1", [&slug], |r| r.get(0)).optional().ok().flatten().flatten();
        let Some(Value::Array(markers)) = raw.and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { continue };
        let map_name = data.get("name").and_then(Value::as_str).unwrap_or(&slug).to_string();
        for (i, m) in markers.iter().enumerate() {
            if m.get("link_entity").and_then(Value::as_i64) == Some(entity_id) {
                let label = m.get("label").and_then(Value::as_str).unwrap_or("").chars().filter(|c| !c.is_control()).take(80).collect::<String>();
                out.push(json!({"map": slug, "map_name": map_name, "label": label, "url": format!("/maps/{slug}?marker={i}")}));
            }
        }
    }
    out
}
