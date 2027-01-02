//! Routes for map events (see `map_events`): the GM writes an event for a map element, a player runs it.
//!
//! * `GET  /api/maps/schematic/{slug}/events`                         GM: every event with its script, plus the flags
//! * `GET  /api/maps/schematic/{slug}/event-targets`                  anyone in the world: which elements can be interacted with
//! * `POST /api/maps/schematic/{slug}/events/{element}`               GM: save `{script, trigger?}` (a bad script is a 400 naming the line)
//! * `POST /api/maps/schematic/{slug}/events/{element}/delete`        GM
//! * `POST /api/maps/schematic/{slug}/events/{element}/start`         `{character_id?}` -> the first node
//! * `POST /api/maps/schematic/{slug}/events/session/{id}/advance`    `{seq, choice?}` -> the next node
//! * `POST /api/maps/schematic/{slug}/events/flags/reset`             GM: `{flag?}` clears one flag, or all
//!
//! Everything a run may do is in `map_events`; this file only authorises, loads and stores.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode, Uri};
use rand::Rng;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::audience::{self, Viewer};
use crate::config::Config;
use crate::direct_interactions as di;
use crate::map_events as ev;
use crate::writes;

const SESSION_TTL_SECONDS: i64 = 3600;
/// How close (in map pixels) a player's token must be to an element to interact with it.
const REACH_MIN: f64 = 120.0;

enum Route {
    List(String),
    Targets(String),
    Save(String, String),
    Delete(String, String),
    Start(String, String),
    Advance(String, String),
    ResetFlags(String),
    Touch(String),
    Preview(String),
    Tree(String),
}

fn plain(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn parse_route(method: &Method, path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/api/maps/schematic/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let slug = parts.first().filter(|s| plain(s, 200))?.to_string();
    match (method.as_str(), parts.as_slice()) {
        ("GET", [_, "events"]) => Some(Route::List(slug)),
        ("GET", [_, "event-targets"]) => Some(Route::Targets(slug)),
        ("POST", [_, "events", "flags", "reset"]) => Some(Route::ResetFlags(slug)),
        ("POST", [_, "events", "touch"]) => Some(Route::Touch(slug)),
        ("POST", [_, "events", "preview"]) => Some(Route::Preview(slug)),
        ("POST", [_, "events", "tree"]) => Some(Route::Tree(slug)),
        ("POST", [_, "events", "session", id, "advance"]) if plain(id, 64) => Some(Route::Advance(slug, id.to_string())),
        ("POST", [_, "events", el]) if plain(el, 64) && !matches!(*el, "flags" | "session" | "touch" | "preview" | "tree") => Some(Route::Save(slug, el.to_string())),
        ("POST", [_, "events", el, "delete"]) if plain(el, 64) => Some(Route::Delete(slug, el.to_string())),
        ("POST", [_, "events", el, "start"]) if plain(el, 64) => Some(Route::Start(slug, el.to_string())),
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
        match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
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

fn json_body(body: &[u8]) -> Result<Map<String, Value>, Response<Body>> {
    if body.is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(detail(StatusCode::BAD_REQUEST, "Send a JSON object")),
    }
}

struct Scene {
    id: i64,
    elements: Vec<Value>,
}

fn load_scene(db: &Connection, world_id: i64, slug: &str) -> Option<Scene> {
    db.query_row(
        "SELECT id, elements_json FROM main.schematics WHERE slug = ?1 AND world_id = ?2 AND COALESCE(is_html, 0) = 0",
        params![slug, world_id],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
    ).optional().ok().flatten().map(|(id, raw)| {
        let elements = match serde_json::from_str::<Value>(raw.as_deref().unwrap_or("[]")) {
            Ok(Value::Array(a)) => a,
            _ => Vec::new(),
        };
        Scene { id, elements }
    })
}

fn element<'a>(scene: &'a Scene, id: &str) -> Option<&'a Value> {
    scene.elements.iter().find(|e| e.get("id").and_then(Value::as_str) == Some(id))
}

fn hidden(el: &Value) -> bool {
    el.get("hidden").and_then(Value::as_bool) == Some(true)
}

fn load_flags(db: &Connection, scene_id: i64) -> BTreeMap<String, i64> {
    let mut out = BTreeMap::new();
    if let Ok(mut st) = db.prepare_cached("SELECT flag, value FROM main.map_event_flags WHERE schematic_id = ?1") {
        if let Ok(rows) = st.query_map([scene_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
            out.extend(rows.flatten());
        }
    }
    out
}

fn save_flags(db: &Connection, world_id: i64, scene_id: i64, before: &BTreeMap<String, i64>, after: &BTreeMap<String, i64>) -> rusqlite::Result<()> {
    for (flag, value) in after {
        if before.get(flag) != Some(value) {
            db.execute(
                "INSERT INTO main.map_event_flags (schematic_id, world_id, flag, value) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(schematic_id, flag) DO UPDATE SET value = excluded.value",
                params![scene_id, world_id, flag, value],
            )?;
        }
    }
    Ok(())
}

struct StoredEvent {
    trigger: String,
    program: ev::Program,
    revision: i64,
}

fn load_event(db: &Connection, scene_id: i64, element_id: &str) -> Option<StoredEvent> {
    db.query_row(
        "SELECT trigger, script, program_json, revision FROM main.map_events WHERE schematic_id = ?1 AND element_id = ?2",
        params![scene_id, element_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
    ).optional().ok().flatten().and_then(|(trigger, _script, program, revision)| {
        Some(StoredEvent { trigger, program: serde_json::from_str(&program).ok()?, revision })
    })
}

fn character_equipment(db: &Connection, world_id: i64, id: i64) -> Option<(Map<String, Value>, Vec<Value>)> {
    let pc = di::character_row(db, id, world_id)?;
    let items = di::equipment_list(&pc).unwrap_or_default();
    Some((pc, items))
}

/// How far a point is from an element: 0 inside a drawn rectangle, circle or polygon, else the gap to its edge;
/// for a pin, token or other point, the gap to its rim. None if the element has no usable position.
pub fn shape_distance(el: &Value, px: f64, py: f64) -> Option<f64> {
    let num = |k: &str| el.get(k).and_then(Value::as_f64);
    match el.get("type").and_then(Value::as_str).unwrap_or("") {
        "rect" => {
            let (x, y, w, h) = (num("x")?, num("y")?, num("w")?, num("h")?);
            let dx = (x - px).max(0.0).max(px - (x + w));
            let dy = (y - py).max(0.0).max(py - (y + h));
            Some(dx.hypot(dy))
        }
        "circle" => {
            let (cx, cy, rx, ry) = (num("cx")?, num("cy")?, num("rx")?, num("ry").or_else(|| num("rx"))?);
            Some(((px - cx).hypot(py - cy) - rx.max(ry)).max(0.0))
        }
        "poly" | "path" => {
            let pts: Vec<(f64, f64)> = el.get("points").or_else(|| el.get("pts")).and_then(Value::as_array)?
                .iter().filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?))).collect();
            if pts.len() < 3 {
                return None;
            }
            let mut inside = false;
            let mut best = f64::MAX;
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                if (a.1 > py) != (b.1 > py) && px < (b.0 - a.0) * (py - a.1) / (b.1 - a.1) + a.0 {
                    inside = !inside;
                }
                let (vx, vy) = (b.0 - a.0, b.1 - a.1);
                let len2 = vx * vx + vy * vy;
                let t = if len2 == 0.0 { 0.0 } else { (((px - a.0) * vx + (py - a.1) * vy) / len2).clamp(0.0, 1.0) };
                best = best.min((px - (a.0 + t * vx)).hypot(py - (a.1 + t * vy)));
            }
            Some(if inside { 0.0 } else { best })
        }
        _ => {
            let (x, y) = (num("x")?, num("y")?);
            Some(((px - x).hypot(py - y) - num("r").unwrap_or(12.0)).max(0.0))
        }
    }
}

/// The middle of an element: a drawn area's centre, otherwise its own spot.
fn center_of(el: &Value) -> Option<(f64, f64)> {
    let num = |k: &str| el.get(k).and_then(Value::as_f64);
    match el.get("type").and_then(Value::as_str).unwrap_or("") {
        "rect" => Some((num("x")? + num("w")? / 2.0, num("y")? + num("h")? / 2.0)),
        "circle" => Some((num("cx")?, num("cy")?)),
        "poly" | "path" => {
            let pts: Vec<(f64, f64)> = el.get("points").or_else(|| el.get("pts")).and_then(Value::as_array)?
                .iter().filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?))).collect();
            if pts.is_empty() { return None; }
            let n = pts.len() as f64;
            Some((pts.iter().map(|p| p.0).sum::<f64>() / n, pts.iter().map(|p| p.1).sum::<f64>() / n))
        }
        _ => Some((num("x")?, num("y")?)),
    }
}

fn is_area(el: &Value) -> bool {
    matches!(el.get("type").and_then(Value::as_str), Some("rect" | "circle" | "poly" | "path"))
}

/// A player may act only through a character they own (a GM through any), and only from near the element.
fn authorise_character(db: &Connection, scene: &Scene, el: &Value, world_id: i64, user_id: i64, gm: bool, character_id: Option<i64>)
    -> Result<Option<(Map<String, Value>, Vec<Value>)>, Response<Body>> {
    let Some(cid) = character_id else {
        return if gm { Ok(None) } else { Err(detail(StatusCode::BAD_REQUEST, "Pick the character that interacts")) };
    };
    let Some((pc, items)) = character_equipment(db, world_id, cid) else {
        return Err(detail(StatusCode::NOT_FOUND, "Character not found"));
    };
    if !gm && pc.get("owner_user_id").and_then(Value::as_i64) != Some(user_id) {
        return Err(detail(StatusCode::FORBIDDEN, "That is not your character"));
    }
    if !gm {
        let token = scene.elements.iter().find(|e| {
            e.get("type").and_then(Value::as_str) == Some("token") && e.get("pc_id").and_then(Value::as_i64) == Some(cid)
        });
        let Some(token) = token else {
            return Err(detail(StatusCode::CONFLICT, "Put your token on this map first"));
        };
        let at = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
        if let (Some(tx), Some(ty)) = (at(token, "x"), at(token, "y")) {
            let radius = at(token, "r").unwrap_or(20.0);
            let reach = REACH_MIN.max(radius * 4.0);
            if shape_distance(el, tx, ty).is_some_and(|d| d > reach) {
                return Err(detail(StatusCode::CONFLICT, "You are too far away. Move closer."));
            }
        }
    }
    Ok(Some((pc, items)))
}

fn coins_of(pc: &Map<String, Value>) -> Vec<Value> {
    match serde_json::from_str::<Value>(pc.get("currency_json").and_then(Value::as_str).unwrap_or("[]")) {
        Ok(Value::Array(a)) => a.into_iter().filter(Value::is_object).collect(),
        _ => Vec::new(),
    }
}

fn rolling(rng: &mut impl Rng) -> impl FnMut(&str) -> Option<i64> + '_ {
    move |notation| writes::roll(notation, rng).map(|r| r.total)
}

/// A script's words as `viewer` may read them: `[gmonly]`, `[for=]`, `[reveal=]` and `[redacted]` parts removed (a text that cannot be filtered
/// safely is emptied).
fn said(text: &str, viewer: Viewer) -> String {
    audience::text_for(text, viewer).unwrap_or_default().trim().to_string()
}

/// The step a player is shown. An option whose whole label is hidden from them is left out (their numbers stay the script's); a line with nothing
/// left to show reads "…".
fn stop_for(stop: &ev::Stop, viewer: Viewer) -> ev::Stop {
    if viewer.is_gm() {
        return stop.clone();
    }
    let shown = |t: &str| {
        let s = said(t, viewer);
        if s.is_empty() && !t.trim().is_empty() { "…".to_string() } else { s }
    };
    let opt = |t: &Option<String>| t.as_deref().map(|t| said(t, viewer)).filter(|s| !s.is_empty());
    match stop {
        ev::Stop::Say { who, text } => ev::Stop::Say { who: opt(who), text: shown(text) },
        ev::Stop::Choice { prompt, options } => {
            let mut left: Vec<ev::ChoiceView> = options.iter().map(|o| ev::ChoiceView { index: o.index, label: said(&o.label, viewer) })
                .filter(|o| !o.label.is_empty()).collect();
            if left.is_empty() {
                left = options.iter().map(|o| ev::ChoiceView { index: o.index, label: "…".into() }).collect();
            }
            ev::Stop::Choice { prompt: opt(prompt), options: left }
        }
        ev::Stop::End => ev::Stop::End,
    }
}

fn node_json(stop: &ev::Stop, notes: &[String], seq: i64, session: Option<&str>, viewer: Viewer) -> Value {
    let mut out = serde_json::to_value(stop_for(stop, viewer)).unwrap_or(json!({}));
    let notes: Vec<String> = notes.iter().map(|n| if viewer.is_gm() { n.clone() } else { said(n, viewer) }).filter(|n| !n.is_empty()).collect();
    if let Some(o) = out.as_object_mut() {
        o.insert("ok".into(), json!(true));
        o.insert("notes".into(), json!(notes));
        o.insert("seq".into(), json!(seq));
        if let Some(s) = session {
            o.insert("session".into(), json!(s));
        }
    }
    out
}

fn route_blocking(cfg: &Config, route: Route, method: &Method, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    let _ = crate::startup::ensure_map_events(&db);
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, now_secs() as u64, None) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    let gm = di::actor_is_gm(&db, actor.user_id);
    let slug = match &route {
        Route::List(s) | Route::Targets(s) | Route::Save(s, _) | Route::Delete(s, _) | Route::Start(s, _) | Route::Advance(s, _) | Route::ResetFlags(s) | Route::Touch(s) | Route::Preview(s) | Route::Tree(s) => s.clone(),
    };
    let Some(scene) = load_scene(&db, actor.world_id, &slug) else { return detail(StatusCode::NOT_FOUND, "Map not found") };
    let input = match json_body(body) {
        Ok(m) => m,
        Err(r) => return r,
    };

    match route {
        Route::List(_) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let mut events = Vec::new();
            if let Ok(mut st) = db.prepare(
                "SELECT element_id, trigger, script, revision FROM main.map_events WHERE schematic_id = ?1 ORDER BY element_id") {
                if let Ok(rows) = st.query_map([scene.id], |r| Ok(json!({
                    "element_id": r.get::<_, String>(0)?, "trigger": r.get::<_, String>(1)?,
                    "script": r.get::<_, String>(2)?, "revision": r.get::<_, i64>(3)?,
                }))) {
                    events.extend(rows.flatten());
                }
            }
            let mut log = Vec::new();
            if let Ok(mut st) = db.prepare(
                "SELECT l.element_id, l.text, l.created_at, COALESCE(u.display_name, ''), COALESCE(c.name, '')
                 FROM main.map_event_log l LEFT JOIN main.users u ON u.id = l.user_id LEFT JOIN main.player_characters c ON c.id = l.character_id
                 WHERE l.schematic_id = ?1 ORDER BY l.id DESC LIMIT 40") {
                if let Ok(rows) = st.query_map([scene.id], |r| Ok(json!({
                    "element_id": r.get::<_, String>(0)?, "text": r.get::<_, String>(1)?, "at": r.get::<_, i64>(2)?,
                    "user": r.get::<_, String>(3)?, "character": r.get::<_, String>(4)?,
                }))) {
                    log.extend(rows.flatten());
                }
            }
            // The doors and windows of this map, so a script can name them.
            let walls: Vec<Value> = db.query_row("SELECT walls_json FROM main.schematics WHERE id = ?1", [scene.id], |r| r.get::<_, Option<String>>(0))
                .ok().flatten().and_then(|raw| serde_json::from_str::<Vec<Value>>(&raw).ok()).unwrap_or_default();
            let doors: Vec<Value> = walls.iter().filter(|w| matches!(w.get("kind").and_then(Value::as_str), Some("door" | "window" | "secret")))
                .filter_map(|w| Some(json!({
                    "id": w.get("id")?.as_str()?, "kind": w.get("kind"), "state": w.get("state").and_then(Value::as_str).unwrap_or("closed"),
                    "locked": w.get("locked").and_then(Value::as_bool).unwrap_or(false),
                    "x": w.get("pts").and_then(|p| p.get(0)).and_then(|p| p.get(0)),
                    "y": w.get("pts").and_then(|p| p.get(0)).and_then(|p| p.get(1)),
                }))).collect();
            reply(StatusCode::OK, &json!({"ok": true, "events": events, "flags": load_flags(&db, scene.id), "log": log, "doors": doors}))
        }
        Route::Targets(_) => {
            let flags = load_flags(&db, scene.id);
            let mut targets = Vec::new();
            if let Ok(mut st) = db.prepare("SELECT element_id, trigger, program_json FROM main.map_events WHERE schematic_id = ?1") {
                let rows: Vec<(String, String, String)> = st.query_map([scene.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map(|rows| rows.flatten().collect()).unwrap_or_default();
                for (element_id, trigger, program) in rows {
                    // A touch trigger is a trap or tripwire: players never get to see where, the server springs it.
                    if trigger == "touch" {
                        continue;
                    }
                    let Some(el) = element(&scene, &element_id) else { continue };
                    if hidden(el) && !gm {
                        continue;
                    }
                    let Ok(program) = serde_json::from_str::<ev::Program>(&program) else { continue };
                    // Whether a page can run is judged on flags only here; `has:` is decided when the player starts.
                    let available = program.pages.iter().any(|p| p.when.iter().all(|c| match c {
                        ev::Cond::Has { .. } | ev::Cond::Money { .. } => true,
                        other => ev::cond_holds(other, &flags, &[], &[]),
                    }));
                    let label = el.get("label").and_then(Value::as_str).unwrap_or("");
                    let label = audience::text_for(label, audience::of(gm, actor.user_id)).unwrap_or_default();
                    targets.push(json!({
                        "element_id": element_id, "trigger": trigger, "available": available,
                        "label": label,
                        "x": el.get("x"), "y": el.get("y"),
                    }));
                }
            }
            reply(StatusCode::OK, &json!({"ok": true, "targets": targets}))
        }
        Route::Save(_, element_id) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            if element(&scene, &element_id).is_none() {
                return detail(StatusCode::NOT_FOUND, "That element is not on this map");
            }
            let script = input.get("script").and_then(Value::as_str).unwrap_or("");
            let program = match ev::parse_script(script) {
                Ok(p) => p,
                Err(e) => return reply(StatusCode::BAD_REQUEST, &json!({"ok": false, "detail": e, "error": e})),
            };
            let trigger = match input.get("trigger").and_then(Value::as_str).unwrap_or("action") {
                "action" => "action",
                "touch" => "touch",
                _ => return detail(StatusCode::BAD_REQUEST, "The trigger is 'action' (the player clicks) or 'touch' (the player walks up)"),
            };
            let now = now_secs();
            let program_json = serde_json::to_string(&program).unwrap_or_default();
            let saved = db.execute(
                "INSERT INTO main.map_events (schematic_id, element_id, world_id, trigger, script, program_json, revision, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)
                 ON CONFLICT(schematic_id, element_id) DO UPDATE SET trigger = excluded.trigger, script = excluded.script,
                   program_json = excluded.program_json, revision = revision + 1, updated_at = excluded.updated_at",
                params![scene.id, element_id, actor.world_id, trigger, script, program_json, now],
            );
            if saved.is_err() {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the event");
            }
            let _ = crate::orm::touch(&db, actor.world_id);
            reply(StatusCode::OK, &json!({"ok": true, "element_id": element_id, "pages": program.pages.len()}))
        }
        Route::Delete(_, element_id) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let _ = db.execute("DELETE FROM main.map_events WHERE schematic_id = ?1 AND element_id = ?2", params![scene.id, element_id]);
            let _ = db.execute("DELETE FROM main.map_event_sessions WHERE schematic_id = ?1 AND element_id = ?2", params![scene.id, element_id]);
            let _ = crate::orm::touch(&db, actor.world_id);
            reply(StatusCode::OK, &json!({"ok": true}))
        }
        Route::ResetFlags(_) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let one = input.get("flag").and_then(Value::as_str);
            let r = match one {
                Some(f) => db.execute("DELETE FROM main.map_event_flags WHERE schematic_id = ?1 AND flag = ?2", params![scene.id, f]),
                None => db.execute("DELETE FROM main.map_event_flags WHERE schematic_id = ?1", params![scene.id]),
            };
            if r.is_err() {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not reset the flags");
            }
            reply(StatusCode::OK, &json!({"ok": true, "flags": load_flags(&db, scene.id)}))
        }
        Route::Start(_, element_id) => start(&db, &scene, &actor, gm, &element_id, &input),
        Route::Touch(_) => touch(&db, &scene, &actor, gm, &input),
        Route::Tree(_) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            match ev::script_to_tree(input.get("script").and_then(Value::as_str).unwrap_or("")) {
                Ok(tree) => reply(StatusCode::OK, &json!({"ok": true, "tree": tree})),
                Err(e) => reply(StatusCode::BAD_REQUEST, &json!({"ok": false, "detail": e})),
            }
        }
        Route::Preview(_) => {
            if !gm {
                return detail(StatusCode::FORBIDDEN, "GM access required");
            }
            let text_list = |key: &str| -> Vec<String> {
                input.get(key).and_then(Value::as_str).unwrap_or("").split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).take(20).collect()
            };
            let coins: Vec<(String, f64)> = text_list("coins").iter().filter_map(|c| {
                let (n, a) = c.split_once(char::is_whitespace)?;
                let v: f64 = n.parse().ok()?;
                (v.is_finite() && v >= 0.0).then(|| (a.trim().to_ascii_lowercase(), v))
            }).collect();
            let answers: Vec<usize> = input.get("answers").and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_u64).map(|n| n as usize).take(60).collect()).unwrap_or_default();
            let seed = input.get("seed").and_then(Value::as_u64).unwrap_or(1);
            let script = input.get("script").and_then(Value::as_str).unwrap_or("");
            match ev::preview(script, &load_flags(&db, scene.id), &text_list("has"), &coins, &answers, seed) {
                Ok(v) => reply(StatusCode::OK, &v),
                Err(e) => reply(StatusCode::BAD_REQUEST, &json!({"ok": false, "detail": e})),
            }
        }
        Route::Advance(_, session) => advance(&db, &scene, &actor, gm, &session, &input),
    }
}

fn start(db: &Connection, scene: &Scene, actor: &writes::Actor, gm: bool, element_id: &str, input: &Map<String, Value>) -> Response<Body> {
    let Some(el) = element(scene, element_id) else { return detail(StatusCode::NOT_FOUND, "Nothing to interact with here") };
    if hidden(el) && !gm {
        return detail(StatusCode::NOT_FOUND, "Nothing to interact with here");
    }
    let Some(event) = load_event(db, scene.id, element_id) else { return detail(StatusCode::NOT_FOUND, "Nothing to interact with here") };
    if event.trigger != "action" && !gm {
        return detail(StatusCode::NOT_FOUND, "Nothing to interact with here");
    }
    let character_id = input.get("character_id").and_then(Value::as_i64).filter(|id| *id > 0);
    let character = match authorise_character(db, scene, el, actor.world_id, actor.user_id, gm, character_id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    begin(db, scene, actor, element_id, &event, character_id, character)
}

/// Run an event from its first step and, if it stops for the player, remember where.
fn begin(db: &Connection, scene: &Scene, actor: &writes::Actor, element_id: &str, event: &StoredEvent, character_id: Option<i64>,
         character: Option<(Map<String, Value>, Vec<Value>)>) -> Response<Body> {
    let tx = match rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(_) => return detail(StatusCode::SERVICE_UNAVAILABLE, "The map is busy; try again"),
    };
    let _ = tx.execute("DELETE FROM main.map_event_sessions WHERE created_at < ?1", [now_secs() - SESSION_TTL_SECONDS]);
    let before = load_flags(&tx, scene.id);
    let mut flags = before.clone();
    let mut items = character.as_ref().map(|(_, i)| i.clone()).unwrap_or_default();
    let mut coins = character.as_ref().map(|(p, _)| coins_of(p)).unwrap_or_default();
    let Some(page) = ev::pick_page(&event.program, &flags, &items, &coins) else {
        return detail(StatusCode::CONFLICT, "There is nothing to do here right now");
    };
    let mut rng = rand::thread_rng();
    let mut roll = rolling(&mut rng);
    let mut pc = 0usize;
    let mut effects = Vec::new();
    let result = {
        let mut ctx = ev::Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: character.is_some(), effects: &mut effects, roll: &mut roll };
        ev::run(&event.program.pages[page].ops, &mut pc, &mut ctx, false, None)
    };
    let (stop, mut notes) = match result {
        Ok(r) => r,
        Err(e) => return detail(StatusCode::CONFLICT, &e),
    };
    let transition = match finish(&tx, actor, scene, character.as_ref().map(|(p, _)| p), &items, &coins, &before, &flags, &effects, element_id, &mut notes) {
        Ok(t) => t,
        Err(_) => return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the result"),
    };
    let session = format!("s{:032x}", rand::thread_rng().gen::<u128>());
    let viewer = audience::of(di::actor_is_gm(&tx, actor.user_id), actor.user_id);
    let mut answer = node_json(&stop, &notes, 1, if matches!(stop, ev::Stop::End) { None } else { Some(&session) }, viewer);
    if let (Some(t), Some(o)) = (transition, answer.as_object_mut()) {
        o.insert("transition".into(), t);
    }
    if !matches!(stop, ev::Stop::End) {
        let stored = tx.execute(
            "INSERT INTO main.map_event_sessions (id, world_id, schematic_id, element_id, user_id, character_id, revision, page, pc, seq, last_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11)",
            params![session, actor.world_id, scene.id, element_id, actor.user_id, character_id, event.revision, page as i64, pc as i64,
                    nd_render::py_dumps_compact(&answer), now_secs()],
        );
        if stored.is_err() {
            return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the event");
        }
    }
    if tx.commit().is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the result");
    }
    reply(StatusCode::OK, &answer)
}

/// How near a token must come to a "touch" element to spring it: their edges meet, plus a little.
const TOUCH_SLACK: f64 = 30.0;

/// The player moved: spring any touch event the character has just walked into (once per entry).
/// The client never learns where the triggers are; it only asks "did I trip anything?".
fn touch(db: &Connection, scene: &Scene, actor: &writes::Actor, gm: bool, input: &Map<String, Value>) -> Response<Body> {
    let Some(cid) = input.get("character_id").and_then(Value::as_i64).filter(|id| *id > 0) else {
        return reply(StatusCode::OK, &json!({"ok": true, "triggered": false}));
    };
    let Some((pc, items)) = character_equipment(db, actor.world_id, cid) else { return detail(StatusCode::NOT_FOUND, "Character not found") };
    if !gm && pc.get("owner_user_id").and_then(Value::as_i64) != Some(actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "That is not your character");
    }
    let token = scene.elements.iter().find(|e| e.get("type").and_then(Value::as_str) == Some("token") && e.get("pc_id").and_then(Value::as_i64) == Some(cid));
    let Some(token) = token else { return reply(StatusCode::OK, &json!({"ok": true, "triggered": false})) };
    let at = |v: &Value, k: &str| v.get(k).and_then(Value::as_f64);
    let (Some(tx_), Some(ty), tr) = (at(token, "x"), at(token, "y"), at(token, "r").unwrap_or(20.0)) else {
        return reply(StatusCode::OK, &json!({"ok": true, "triggered": false}));
    };
    let ids: Vec<String> = db.prepare("SELECT element_id FROM main.map_events WHERE schematic_id = ?1 AND trigger = 'touch' ORDER BY element_id")
        .and_then(|mut st| st.query_map([scene.id], |r| r.get::<_, String>(0)).map(|rows| rows.flatten().collect()))
        .unwrap_or_default();
    let mut sprung: Option<(String, StoredEvent)> = None;
    for id in ids {
        let Some(el) = element(scene, &id) else { continue };
        let Some(distance) = shape_distance(el, tx_, ty) else { continue };
        // A drawn area is entered when the token's centre is inside it; a point is touched when their edges meet.
        let inside = if is_area(el) { distance <= 0.0 } else { distance <= tr + TOUCH_SLACK };
        let was: Option<i64> = db.query_row(
            "SELECT inside FROM main.map_event_touch WHERE schematic_id = ?1 AND element_id = ?2 AND character_id = ?3",
            params![scene.id, id, cid], |r| r.get(0)).optional().ok().flatten();
        if was != Some(inside as i64) {
            let _ = db.execute(
                "INSERT INTO main.map_event_touch (schematic_id, element_id, character_id, inside) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(schematic_id, element_id, character_id) DO UPDATE SET inside = excluded.inside",
                params![scene.id, id, cid, inside as i64]);
        }
        if inside && was != Some(1) && sprung.is_none() {
            if let Some(event) = load_event(db, scene.id, &id) {
                if ev::pick_page(&event.program, &load_flags(db, scene.id), &items, &coins_of(&pc)).is_some() {
                    sprung = Some((id, event));
                }
            }
        }
    }
    match sprung {
        Some((id, event)) => begin(db, scene, actor, &id, &event, Some(cid), Some((pc, items))),
        None => reply(StatusCode::OK, &json!({"ok": true, "triggered": false})),
    }
}

/// Write back what a run changed: flags, the character's equipment, and the effects it asked for.
/// Returns the map the player should now be shown, when a teleport happened.
fn finish(tx: &Connection, actor: &writes::Actor, scene: &Scene, pc: Option<&Map<String, Value>>, items: &[Value], coins: &[Value],
          before: &BTreeMap<String, i64>, after: &BTreeMap<String, i64>, effects: &[ev::Effect], element_id: &str,
          notes: &mut Vec<String>) -> Result<Option<Value>, ()> {
    save_flags(tx, actor.world_id, scene.id, before, after).map_err(|_| ())?;
    if let Some(pc) = pc {
        let id = pc.get("id").and_then(Value::as_i64).ok_or(())?;
        let old = di::equipment_list(pc).unwrap_or_default();
        if old != items {
            di::character_equipment_update(tx, id, items).ok_or(())?;
            let _ = crate::orm::touch(tx, actor.world_id);
        }
        if coins_of(pc) != coins {
            tx.execute("UPDATE main.player_characters SET currency_json = ?1 WHERE id = ?2",
                       params![nd_render::py_dumps(&Value::Array(coins.to_vec())), id]).map_err(|_| ())?;
            let _ = crate::orm::touch(tx, actor.world_id);
        }
    }
    let mut transition = None;
    let mut spawned = 0i64;
    let mut fights: Vec<(String, i64)> = Vec::new();
    let character_id = pc.and_then(|p| p.get("id")).and_then(Value::as_i64);
    for effect in effects {
        match effect {
            ev::Effect::Log(text) => {
                tx.execute(
                    "INSERT INTO main.map_event_log (world_id, schematic_id, element_id, user_id, character_id, text, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![actor.world_id, scene.id, element_id, actor.user_id, character_id, text, now_secs()]).map_err(|_| ())?;
                let _ = tx.execute("DELETE FROM main.map_event_log WHERE schematic_id = ?1 AND id NOT IN
                    (SELECT id FROM main.map_event_log WHERE schematic_id = ?1 ORDER BY id DESC LIMIT 200)", [scene.id]);
            }
            ev::Effect::Show(target) | ev::Effect::Hide(target) => {
                let show = matches!(effect, ev::Effect::Show(_));
                // Re-read the map: an earlier step of this run (or another player) may have changed it.
                let Some(mut fresh) = load_scene(tx, actor.world_id, &scene_slug(tx, scene.id)) else { continue };
                let Some(el) = fresh.elements.iter_mut().find(|e| e.get("id").and_then(Value::as_str) == Some(target.as_str())) else {
                    notes.push(format!("(nothing named {target} on this map)"));
                    continue;
                };
                if let Some(o) = el.as_object_mut() {
                    if show { o.remove("hidden"); } else { o.insert("hidden".into(), json!(true)); }
                }
                save_elements(tx, actor.world_id, scene.id, &fresh.elements)?;
            }
            ev::Effect::Spawn { name, count } => {
                spawned += *count;
                if spawned > 40 {
                    notes.push("(too many creatures at once)".to_string());
                    continue;
                }
                let Some(mut fresh) = load_scene(tx, actor.world_id, &scene_slug(tx, scene.id)) else { continue };
                if fresh.elements.len() + (*count as usize) > 800 {
                    notes.push("(the map is too crowded for more)".to_string());
                    continue;
                }
                let at = element(&fresh, element_id).and_then(center_of).unwrap_or((1000.0, 750.0));
                let (tokens, _) = creature_tokens(tx, actor.world_id, name, *count, at);
                fresh.elements.extend(tokens);
                save_elements(tx, actor.world_id, scene.id, &fresh.elements)?;
            }
            ev::Effect::Fight { name, count } => {
                fights.push((name.clone(), *count));
            }
            ev::Effect::TellGm(text) => {
                let who = pc.and_then(|p| p.get("name")).and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(&actor.display_name);
                let line = format!("[{} - {}] {}", who, scene_name(tx, scene.id), text);
                if di::queue_whisper_to_gm(tx, actor.world_id, actor.user_id, &line).is_some() {
                    notes.push("The GM has been told.".to_string());
                }
            }
            ev::Effect::Quest { status, title } => {
                let id: Option<i64> = tx.query_row(
                    "SELECT id FROM main.quests WHERE world_id = ?1 AND lower(title) = lower(?2) ORDER BY id LIMIT 1",
                    params![actor.world_id, title], |r| r.get(0)).optional().ok().flatten();
                let Some(id) = id else {
                    notes.push(format!("(no quest called {title})"));
                    continue;
                };
                // The three player-facing states also put the quest in the players' log; "secret" hides it again.
                let visible: i64 = if status == "secret" { 0 } else { 1 };
                tx.execute("UPDATE main.quests SET status = ?1, visible_to_players = ?2, updated_at = ?3 WHERE id = ?4",
                           params![status, visible, crate::orm::now_stamp(), id]).map_err(|_| ())?;
                let _ = crate::orm::touch(tx, actor.world_id);
                match status.as_str() {
                    "active" => notes.push(format!("New quest: {title}")),
                    "complete" => notes.push(format!("Quest complete: {title}")),
                    "failed" => notes.push(format!("Quest failed: {title}")),
                    _ => {}
                }
            }
            ev::Effect::Door { wall, action } => {
                match work_door(tx, actor, scene, wall, action) {
                    Ok(Some(note)) => notes.push(note),
                    Ok(None) => {}
                    Err(why) => notes.push(format!("({why})")),
                }
            }
            ev::Effect::Teleport { slug, x, y } => {
                match teleport(tx, actor, scene, character_id, slug, *x, *y) {
                    Ok(t) => transition = Some(t),
                    Err(why) => notes.push(format!("({why})")),
                }
            }
        }
    }
    if !fights.is_empty() {
        match start_fight(tx, actor, scene, element_id, &fights) {
            Ok(()) => notes.push("A fight breaks out!".to_string()),
            Err(why) => notes.push(format!("({why})")),
        }
    }
    Ok(transition)
}

/// Creature tokens in a ring around `at`, with a matching combatant for each. A creature the world knows
/// (an entity of that name) brings its sheet's numbers; any other name is a plain 10-hp creature.
fn creature_tokens(tx: &Connection, world_id: i64, name: &str, count: i64, at: (f64, f64)) -> (Vec<Value>, Vec<Value>) {
    let found = crate::edits::find_creature_entity(tx, world_id, name);
    let mut tokens = Vec::new();
    let mut combatants = Vec::new();
    for i in 0..count {
        let cb = found.as_ref().and_then(crate::edits::entity_combatant).unwrap_or_else(|| crate::edits::manual_combatant(name));
        // A ring around the element, wide enough that tokens do not sit on each other.
        let angle = (i as f64) * std::f64::consts::TAU / (count as f64).max(1.0);
        let ring = 45.0 + 30.0 * (count as f64 / 6.0).floor();
        let label = if count > 1 { format!("{name} {}", i + 1) } else { name.to_string() };
        let mut t = Map::new();
        t.insert("id".into(), json!(format!("{:08x}", rand::random::<u32>())));
        t.insert("type".into(), json!("token"));
        t.insert("x".into(), json!((at.0 + ring * angle.cos()).round()));
        t.insert("y".into(), json!((at.1 + ring * angle.sin()).round()));
        t.insert("r".into(), json!(20));
        t.insert("layer".into(), json!("Tracks"));
        t.insert("source".into(), json!(if found.is_some() { "entity" } else { "manual" }));
        t.insert("pc_id".into(), Value::Null);
        t.insert("entity_id".into(), cb.get("entity_id").cloned().unwrap_or(Value::Null));
        t.insert("name".into(), json!(label));
        t.insert("color".into(), json!("#e63946"));
        t.insert("hp".into(), cb.get("hp").cloned().unwrap_or(json!(10)));
        t.insert("max_hp".into(), cb.get("max_hp").cloned().unwrap_or(json!(10)));
        t.insert("conditions".into(), json!([]));
        t.insert("visible_to_players".into(), json!(true));
        let mut cb = cb;
        if let Some(o) = cb.as_object_mut() {
            o.insert("name".into(), json!(label));
        }
        tokens.push(Value::Object(t));
        combatants.push(cb);
    }
    (tokens, combatants)
}

/// Begin a combat on this map from an event: every character with a token here, plus the creatures, linked to
/// the map and its tokens (the same shape the one-click Play builds). Initiative is not rolled: the GM runs
/// the rounds from the combat tracker. Refused when the map already has a fight.
fn start_fight(tx: &Connection, actor: &writes::Actor, scene: &Scene, element_id: &str, fights: &[(String, i64)]) -> Result<(), String> {
    let row = tx.query_row("SELECT * FROM main.schematics WHERE id = ?1", [scene.id], |r| crate::layout::row_map(r)).map_err(|_| "the map is gone".to_string())?;
    if row.get("combat_session_id").and_then(Value::as_i64).is_some_and(|c| c != 0) {
        return Err("a fight is already going on".into());
    }
    let total: i64 = fights.iter().map(|f| f.1).sum();
    if total > 40 {
        return Err("too many creatures for one fight".into());
    }
    let Some(mut fresh) = load_scene(tx, actor.world_id, &scene_slug(tx, scene.id)) else { return Err("the map is gone".into()) };
    if fresh.elements.len() + total as usize > 800 {
        return Err("the map is too crowded for more".into());
    }
    // The characters standing on this map.
    let mut combatants: Vec<Value> = Vec::new();
    let mut pc_slots: Vec<(usize, usize)> = Vec::new(); // (element index, combatant index)
    for (i, el) in fresh.elements.iter().enumerate() {
        if el.get("type").and_then(Value::as_str) != Some("token") {
            continue;
        }
        let Some(pcid) = el.get("pc_id").and_then(Value::as_i64) else { continue };
        let Ok(pc) = tx.query_row("SELECT * FROM main.player_characters WHERE id = ?1 AND world_id = ?2", params![pcid, actor.world_id],
                                  |r| crate::layout::row_map(r)) else { continue };
        if let Some(cb) = crate::edits::pc_combatant_db(tx, &pc) {
            pc_slots.push((i, combatants.len()));
            combatants.push(cb);
        }
    }
    let at = element(&fresh, element_id).and_then(center_of).unwrap_or((1000.0, 750.0));
    let mut tokens = Vec::new();
    let mut creature_start = combatants.len();
    for (name, count) in fights {
        let (t, c) = creature_tokens(tx, actor.world_id, name, *count, at);
        tokens.extend(t);
        combatants.extend(c);
    }
    if combatants.len() == creature_start {
        creature_start = 0;
        let _ = creature_start;
        return Err("nobody to fight".into());
    }
    let mut state = Map::new();
    state.insert("combatants".into(), Value::Array(combatants));
    let normalized = crate::edits::cs_normalize(&state).map_err(|_| "could not build the fight".to_string())?;
    let list = normalized.get("combatants").and_then(Value::as_array).cloned().unwrap_or_default();
    let ruleset = crate::edits::world_default_ruleset(tx, actor.world_id).unwrap_or_else(|| "nd".into());
    let name: String = format!("{} - fight", row.get("name").and_then(Value::as_str).unwrap_or("Map")).chars().take(256).collect();
    let combat_id = crate::orm::insert(tx, "combat_sessions", &[
        ("world_id", rusqlite::types::Value::Integer(actor.world_id)),
        ("name", rusqlite::types::Value::Text(name)),
        ("ruleset", rusqlite::types::Value::Text(ruleset)),
        ("combatants_json", rusqlite::types::Value::Text(nd_render::py_dumps(&Value::Array(list.clone())))),
    ]).ok_or("could not start the fight")?;
    // Link the tokens to their combatants.
    for (el_idx, cb_idx) in pc_slots {
        if let (Some(o), Some(cb)) = (fresh.elements[el_idx].as_object_mut(), list.get(cb_idx)) {
            o.insert("combatant_id".into(), cb.get("id").cloned().unwrap_or(Value::Null));
        }
    }
    let first_creature = list.len() - tokens.len();
    for (j, mut t) in tokens.into_iter().enumerate() {
        if let (Some(o), Some(cb)) = (t.as_object_mut(), list.get(first_creature + j)) {
            o.insert("combatant_id".into(), cb.get("id").cloned().unwrap_or(Value::Null));
        }
        fresh.elements.push(t);
    }
    tx.execute("UPDATE main.schematics SET combat_session_id = ?1 WHERE id = ?2", params![combat_id, scene.id]).map_err(|_| "could not link the fight".to_string())?;
    save_elements(tx, actor.world_id, scene.id, &fresh.elements).map_err(|_| "could not place the creatures".to_string())?;
    let _ = crate::orm::signal(tx, actor.world_id, "combat");
    Ok(())
}

/// Open, close, lock or unlock a door or window of this map the way the GM wrote it. A broken one stays broken.
fn work_door(tx: &Connection, actor: &writes::Actor, scene: &Scene, wall_id: &str, action: &str) -> Result<Option<String>, String> {
    let row = tx.query_row("SELECT * FROM main.schematics WHERE id = ?1", [scene.id], |r| crate::layout::row_map(r)).map_err(|_| "the map is gone".to_string())?;
    let raw = row.get("walls_json").and_then(Value::as_str).unwrap_or("[]");
    let Ok(Value::Array(mut walls)) = serde_json::from_str::<Value>(raw) else { return Err("the map's walls could not be read".into()) };
    let Some(wall) = walls.iter_mut().find(|w| w.get("id").and_then(Value::as_str) == Some(wall_id)) else {
        return Err(format!("no door named {wall_id} on this map"));
    };
    let kind = wall.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    if !matches!(kind.as_str(), "door" | "window" | "secret") {
        return Err(format!("{wall_id} is not a door or window"));
    }
    let old_state = wall.get("state").and_then(Value::as_str).unwrap_or("closed").to_string();
    if old_state == "broken" {
        return Ok(Some("The door is broken.".to_string()));
    }
    let locked = wall.get("locked").and_then(Value::as_bool).unwrap_or(false);
    let w = wall.as_object_mut().ok_or("bad wall")?;
    let mut note = None;
    let new_state = match action {
        "open" if locked => { note = Some("It is locked.".to_string()); old_state.clone() }
        "open" => "open".to_string(),
        "close" => "closed".to_string(),
        "lock" => { w.insert("locked".into(), json!(true)); "closed".to_string() }
        "unlock" => { w.remove("locked"); old_state.clone() }
        _ => return Err("unknown door action".into()),
    };
    w.insert("state".into(), json!(new_state));
    let walls_value = Value::Array(walls);
    tx.execute("UPDATE main.schematics SET walls_json = ?1 WHERE id = ?2", params![nd_render::py_dumps(&walls_value), scene.id]).map_err(|_| "could not change the door".to_string())?;
    if old_state != new_state || action == "lock" || action == "unlock" {
        let _ = crate::edits::auto_physics_tick_db(tx, &row, Some(&walls_value));
        crate::orm::bump_scene(tx, scene.id, actor.world_id).ok_or("could not change the door")?;
    }
    Ok(note)
}

fn scene_name(db: &Connection, scene_id: i64) -> String {
    db.query_row("SELECT name FROM main.schematics WHERE id = ?1", [scene_id], |r| r.get(0)).unwrap_or_default()
}

fn scene_slug(db: &Connection, scene_id: i64) -> String {
    db.query_row("SELECT slug FROM main.schematics WHERE id = ?1", [scene_id], |r| r.get(0)).unwrap_or_default()
}

fn save_elements(tx: &Connection, world_id: i64, scene_id: i64, elements: &[Value]) -> Result<(), ()> {
    tx.execute("UPDATE main.schematics SET elements_json = ?1 WHERE id = ?2",
               params![nd_render::py_dumps(&Value::Array(elements.to_vec())), scene_id]).map_err(|_| ())?;
    crate::orm::bump_scene(tx, scene_id, world_id).ok_or(())?;
    Ok(())
}

/// Move the acting character's token to another floor of the same map group. Refused (with a reason the
/// player is shown) while either map is running a combat, so initiative and positions never disagree.
fn teleport(tx: &Connection, actor: &writes::Actor, scene: &Scene, character_id: Option<i64>, slug: &str, x: f64, y: f64) -> Result<Value, String> {
    let Some(cid) = character_id else { return Err("only a character can be taken elsewhere".into()) };
    let group_of = |id: i64| -> Option<String> {
        tx.query_row("SELECT group_id FROM main.schematic_floors WHERE schematic_id = ?1", [id], |r| r.get(0)).ok()
    };
    let Some(group) = group_of(scene.id) else { return Err("this map has no other floors".into()) };
    let dest: Option<(i64, Option<String>, Option<i64>, Option<i64>, Option<i64>)> = tx.query_row(
        "SELECT id, elements_json, canvas_width, canvas_height, combat_session_id FROM main.schematics
         WHERE slug = ?1 AND world_id = ?2 AND COALESCE(is_html, 0) = 0",
        params![slug, actor.world_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).optional().ok().flatten();
    let Some((dest_id, dest_raw, w, h, dest_combat)) = dest else { return Err("that place does not exist".into()) };
    if dest_id == scene.id || group_of(dest_id).as_deref() != Some(group.as_str()) {
        return Err("that place is not another floor of this map".into());
    }
    let source_combat: Option<i64> = tx.query_row("SELECT combat_session_id FROM main.schematics WHERE id = ?1", [scene.id], |r| r.get(0)).ok().flatten();
    if source_combat.is_some_and(|c| c != 0) || dest_combat.is_some_and(|c| c != 0) {
        return Err("you cannot leave while a fight is going on".into());
    }
    if x > w.unwrap_or(2000) as f64 || y > h.unwrap_or(1500) as f64 {
        return Err("that spot is outside the other map".into());
    }
    let source = load_scene(tx, actor.world_id, &scene_slug(tx, scene.id)).ok_or("the map is gone")?;
    let Some(token) = source.elements.iter().find(|e| e.get("type").and_then(Value::as_str) == Some("token") && e.get("pc_id").and_then(Value::as_i64) == Some(cid)).cloned()
        else { return Err("your token is not on this map".into()) };
    let token_id = token.get("id").and_then(Value::as_str).unwrap_or("").to_string();
    let mut moved = token;
    moved["x"] = json!(x);
    moved["y"] = json!(y);
    let mut source_elements = source.elements;
    crate::map_floors::remove_pc_tokens(&mut source_elements, cid, &token_id);
    let mut dest_elements = match serde_json::from_str::<Value>(dest_raw.as_deref().unwrap_or("[]")) {
        Ok(Value::Array(a)) => a,
        _ => return Err("the other map could not be read".into()),
    };
    crate::map_floors::remove_pc_tokens(&mut dest_elements, cid, &token_id);
    dest_elements.push(moved);
    save_elements(tx, actor.world_id, scene.id, &source_elements).map_err(|_| "could not move you".to_string())?;
    save_elements(tx, actor.world_id, dest_id, &dest_elements).map_err(|_| "could not move you".to_string())?;
    Ok(json!({"slug": slug, "url": format!("/maps/schematic/{slug}/view"), "x": x, "y": y}))
}

fn advance(db: &Connection, scene: &Scene, actor: &writes::Actor, gm: bool, session_id: &str, input: &Map<String, Value>) -> Response<Body> {
    let tx = match rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(_) => return detail(StatusCode::SERVICE_UNAVAILABLE, "The map is busy; try again"),
    };
    let row = tx.query_row(
        "SELECT element_id, user_id, character_id, revision, page, pc, seq, last_json FROM main.map_event_sessions
         WHERE id = ?1 AND schematic_id = ?2 AND world_id = ?3",
        params![session_id, scene.id, actor.world_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, Option<i64>>(2)?, r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?, r.get::<_, i64>(5)?, r.get::<_, i64>(6)?, r.get::<_, String>(7)?)),
    ).optional().ok().flatten();
    let Some((element_id, owner, character_id, revision, page, pc, seq, last)) = row else {
        return detail(StatusCode::NOT_FOUND, "This conversation has ended");
    };
    if owner != actor.user_id {
        return detail(StatusCode::NOT_FOUND, "This conversation has ended");
    }
    let sent = input.get("seq").and_then(Value::as_i64);
    if sent == Some(seq - 1) {
        // The same answer arriving twice (a retry): give back what was answered the first time.
        return reply(StatusCode::OK, &serde_json::from_str::<Value>(&last).unwrap_or(json!({"ok": true})));
    }
    if sent != Some(seq) {
        return reply(StatusCode::CONFLICT, &json!({"ok": false, "detail": "Out of step; reopen the conversation", "seq": seq}));
    }
    let Some(event) = load_event(&tx, scene.id, &element_id) else {
        let _ = tx.execute("DELETE FROM main.map_event_sessions WHERE id = ?1", [session_id]);
        let _ = tx.commit();
        return reply(StatusCode::OK, &node_json(&ev::Stop::End, &["The scene changed.".to_string()], seq + 1, None, Viewer::Gm));
    };
    let ops = event.program.pages.get(page as usize).map(|p| p.ops.as_slice());
    let Some(ops) = ops.filter(|_| event.revision == revision) else {
        let _ = tx.execute("DELETE FROM main.map_event_sessions WHERE id = ?1", [session_id]);
        let _ = tx.commit();
        return reply(StatusCode::OK, &node_json(&ev::Stop::End, &["The scene changed.".to_string()], seq + 1, None, Viewer::Gm));
    };
    let character = match character_id {
        Some(cid) => match character_equipment(&tx, actor.world_id, cid) {
            Some(c) if gm || c.0.get("owner_user_id").and_then(Value::as_i64) == Some(actor.user_id) => Some(c),
            _ => return detail(StatusCode::FORBIDDEN, "That is not your character"),
        },
        None => None,
    };
    let before = load_flags(&tx, scene.id);
    let mut flags = before.clone();
    let mut items = character.as_ref().map(|(_, i)| i.clone()).unwrap_or_default();
    let mut coins = character.as_ref().map(|(p, _)| coins_of(p)).unwrap_or_default();
    let choice = input.get("choice").and_then(Value::as_i64).filter(|c| *c >= 0).map(|c| c as usize);
    let mut rng = rand::thread_rng();
    let mut roll = rolling(&mut rng);
    let mut cursor = pc as usize;
    let mut effects = Vec::new();
    let result = {
        let mut ctx = ev::Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: character.is_some(), effects: &mut effects, roll: &mut roll };
        ev::run(ops, &mut cursor, &mut ctx, true, choice)
    };
    let (stop, mut notes) = match result {
        Ok(r) => r,
        Err(e) => return detail(StatusCode::BAD_REQUEST, &e),
    };
    let transition = match finish(&tx, actor, scene, character.as_ref().map(|(p, _)| p), &items, &coins, &before, &flags, &effects, &element_id, &mut notes) {
        Ok(t) => t,
        Err(_) => return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the result"),
    };
    let ended = matches!(stop, ev::Stop::End);
    let mut answer = node_json(&stop, &notes, seq + 1, if ended { None } else { Some(session_id) }, audience::of(gm, actor.user_id));
    if let (Some(t), Some(o)) = (transition, answer.as_object_mut()) {
        o.insert("transition".into(), t);
    }
    let stored = if ended {
        tx.execute("DELETE FROM main.map_event_sessions WHERE id = ?1", [session_id])
    } else {
        tx.execute("UPDATE main.map_event_sessions SET pc = ?1, seq = ?2, last_json = ?3 WHERE id = ?4",
                   params![cursor as i64, seq + 1, nd_render::py_dumps_compact(&answer), session_id])
    };
    if stored.is_err() || tx.commit().is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the result");
    }
    reply(StatusCode::OK, &answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_to_drawn_areas_and_points() {
        let rect = json!({"type": "rect", "x": 100.0, "y": 100.0, "w": 200.0, "h": 100.0});
        assert_eq!(shape_distance(&rect, 150.0, 150.0), Some(0.0));
        assert_eq!(shape_distance(&rect, 50.0, 150.0), Some(50.0));
        assert_eq!(shape_distance(&rect, 330.0, 240.0), Some(50.0));
        let circle = json!({"type": "circle", "cx": 500.0, "cy": 500.0, "rx": 50.0, "ry": 50.0});
        assert_eq!(shape_distance(&circle, 520.0, 500.0), Some(0.0));
        assert_eq!(shape_distance(&circle, 600.0, 500.0), Some(50.0));
        let poly = json!({"type": "poly", "points": [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]]});
        assert_eq!(shape_distance(&poly, 50.0, 50.0), Some(0.0));
        assert_eq!(shape_distance(&poly, 130.0, 50.0), Some(30.0));
        let pin = json!({"type": "pin", "x": 10.0, "y": 10.0, "r": 5.0});
        assert_eq!(shape_distance(&pin, 10.0, 25.0), Some(10.0));
        assert_eq!(shape_distance(&json!({"type": "text"}), 0.0, 0.0), None);
        assert!(is_area(&rect) && !is_area(&pin));
    }

    #[test]
    fn routes_are_closed() {
        let post = Method::POST;
        assert!(handles(&post, "/api/maps/schematic/gate/events/touch"));
        assert!(handles(&post, "/api/maps/schematic/gate/events/guard/start"));
        assert!(!handles(&post, "/api/maps/schematic/gate/events/a/b/c"));
        assert!(!handles(&Method::GET, "/api/maps/schematic/gate/events/guard/start"));
        // reserved words are not element ids
        assert!(matches!(parse_route(&post, "/api/maps/schematic/gate/events/touch"), Some(Route::Touch(_))));
    }
}
