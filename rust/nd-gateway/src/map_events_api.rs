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
        ("POST", [_, "events", "session", id, "advance"]) if plain(id, 64) => Some(Route::Advance(slug, id.to_string())),
        ("POST", [_, "events", el]) if plain(el, 64) && !matches!(*el, "flags" | "session") => Some(Route::Save(slug, el.to_string())),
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
    script: String,
    program: ev::Program,
    revision: i64,
}

fn load_event(db: &Connection, scene_id: i64, element_id: &str) -> Option<StoredEvent> {
    db.query_row(
        "SELECT trigger, script, program_json, revision FROM main.map_events WHERE schematic_id = ?1 AND element_id = ?2",
        params![scene_id, element_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
    ).optional().ok().flatten().and_then(|(trigger, script, program, revision)| {
        Some(StoredEvent { trigger, script, program: serde_json::from_str(&program).ok()?, revision })
    })
}

fn character_equipment(db: &Connection, world_id: i64, id: i64) -> Option<(Map<String, Value>, Vec<Value>)> {
    let pc = di::character_row(db, id, world_id)?;
    let items = di::equipment_list(&pc).unwrap_or_default();
    Some((pc, items))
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
        if let (Some(tx), Some(ty), Some(ex), Some(ey)) = (at(token, "x"), at(token, "y"), at(el, "x"), at(el, "y")) {
            let radius = at(token, "r").unwrap_or(20.0);
            let reach = REACH_MIN.max(radius * 4.0);
            if (tx - ex).hypot(ty - ey) > reach {
                return Err(detail(StatusCode::CONFLICT, "You are too far away. Move closer."));
            }
        }
    }
    Ok(Some((pc, items)))
}

fn rolling(rng: &mut impl Rng) -> impl FnMut(&str) -> Option<i64> + '_ {
    move |notation| writes::roll(notation, rng).map(|r| r.total)
}

fn node_json(stop: &ev::Stop, notes: &[String], seq: i64, session: Option<&str>) -> Value {
    let mut out = serde_json::to_value(stop).unwrap_or(json!({}));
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
        Route::List(s) | Route::Targets(s) | Route::Save(s, _) | Route::Delete(s, _) | Route::Start(s, _) | Route::Advance(s, _) | Route::ResetFlags(s) => s.clone(),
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
            reply(StatusCode::OK, &json!({"ok": true, "events": events, "flags": load_flags(&db, scene.id)}))
        }
        Route::Targets(_) => {
            let flags = load_flags(&db, scene.id);
            let mut targets = Vec::new();
            if let Ok(mut st) = db.prepare("SELECT element_id, trigger, program_json FROM main.map_events WHERE schematic_id = ?1") {
                let rows: Vec<(String, String, String)> = st.query_map([scene.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .map(|rows| rows.flatten().collect()).unwrap_or_default();
                for (element_id, trigger, program) in rows {
                    let Some(el) = element(&scene, &element_id) else { continue };
                    if hidden(el) && !gm {
                        continue;
                    }
                    let Ok(program) = serde_json::from_str::<ev::Program>(&program) else { continue };
                    // Whether a page can run is judged on flags only here; `has:` is decided when the player starts.
                    let available = program.pages.iter().any(|p| p.when.iter().all(|c| match c {
                        ev::Cond::Has { .. } => true,
                        other => ev::cond_holds(other, &flags, &[]),
                    }));
                    targets.push(json!({
                        "element_id": element_id, "trigger": trigger, "available": available,
                        "label": el.get("label").and_then(Value::as_str).unwrap_or(""),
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
                _ => return detail(StatusCode::BAD_REQUEST, "Only the 'action' trigger exists so far"),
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
        Route::Advance(_, session) => advance(&db, &scene, &actor, gm, &session, &input),
    }
}

fn start(db: &Connection, scene: &Scene, actor: &writes::Actor, gm: bool, element_id: &str, input: &Map<String, Value>) -> Response<Body> {
    let Some(el) = element(scene, element_id) else { return detail(StatusCode::NOT_FOUND, "Nothing to interact with here") };
    if hidden(el) && !gm {
        return detail(StatusCode::NOT_FOUND, "Nothing to interact with here");
    }
    let Some(event) = load_event(db, scene.id, element_id) else { return detail(StatusCode::NOT_FOUND, "Nothing to interact with here") };
    let _ = event.trigger;
    let character_id = input.get("character_id").and_then(Value::as_i64).filter(|id| *id > 0);
    let character = match authorise_character(db, scene, el, actor.world_id, actor.user_id, gm, character_id) {
        Ok(c) => c,
        Err(r) => return r,
    };
    let tx = match rusqlite::Transaction::new_unchecked(db, TransactionBehavior::Immediate) {
        Ok(tx) => tx,
        Err(_) => return detail(StatusCode::SERVICE_UNAVAILABLE, "The map is busy; try again"),
    };
    let _ = tx.execute("DELETE FROM main.map_event_sessions WHERE created_at < ?1", [now_secs() - SESSION_TTL_SECONDS]);
    let before = load_flags(&tx, scene.id);
    let mut flags = before.clone();
    let mut items = character.as_ref().map(|(_, i)| i.clone()).unwrap_or_default();
    let Some(page) = ev::pick_page(&event.program, &flags, &items) else {
        return detail(StatusCode::CONFLICT, "There is nothing to do here right now");
    };
    let mut rng = rand::thread_rng();
    let mut roll = rolling(&mut rng);
    let mut pc = 0usize;
    let result = {
        let mut ctx = ev::Ctx { flags: &mut flags, items: &mut items, has_character: character.is_some(), roll: &mut roll };
        ev::run(&event.program.pages[page].ops, &mut pc, &mut ctx, false, None)
    };
    let (stop, notes) = match result {
        Ok(r) => r,
        Err(e) => return detail(StatusCode::CONFLICT, &e),
    };
    if finish(&tx, actor, scene, character.as_ref().map(|(p, _)| p), &items, &before, &flags).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the result");
    }
    let session = format!("s{:032x}", rand::thread_rng().gen::<u128>());
    let answer = node_json(&stop, &notes, 1, if matches!(stop, ev::Stop::End) { None } else { Some(&session) });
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

/// Write back what a run changed: the flags, and the character's equipment if it differs.
fn finish(tx: &Connection, actor: &writes::Actor, scene: &Scene, pc: Option<&Map<String, Value>>, items: &[Value],
          before: &BTreeMap<String, i64>, after: &BTreeMap<String, i64>) -> Result<(), ()> {
    save_flags(tx, actor.world_id, scene.id, before, after).map_err(|_| ())?;
    if let Some(pc) = pc {
        let id = pc.get("id").and_then(Value::as_i64).ok_or(())?;
        let old = di::equipment_list(pc).unwrap_or_default();
        if old != items {
            di::character_equipment_update(tx, id, items).ok_or(())?;
            let _ = crate::orm::touch(tx, actor.world_id);
        }
    }
    Ok(())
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
        return reply(StatusCode::OK, &node_json(&ev::Stop::End, &["The scene changed.".to_string()], seq + 1, None));
    };
    let ops = event.program.pages.get(page as usize).map(|p| p.ops.as_slice());
    let Some(ops) = ops.filter(|_| event.revision == revision) else {
        let _ = tx.execute("DELETE FROM main.map_event_sessions WHERE id = ?1", [session_id]);
        let _ = tx.commit();
        return reply(StatusCode::OK, &node_json(&ev::Stop::End, &["The scene changed.".to_string()], seq + 1, None));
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
    let choice = input.get("choice").and_then(Value::as_i64).filter(|c| *c >= 0).map(|c| c as usize);
    let mut rng = rand::thread_rng();
    let mut roll = rolling(&mut rng);
    let mut cursor = pc as usize;
    let result = {
        let mut ctx = ev::Ctx { flags: &mut flags, items: &mut items, has_character: character.is_some(), roll: &mut roll };
        ev::run(ops, &mut cursor, &mut ctx, true, choice)
    };
    let (stop, notes) = match result {
        Ok(r) => r,
        Err(e) => return detail(StatusCode::BAD_REQUEST, &e),
    };
    if finish(&tx, actor, scene, character.as_ref().map(|(p, _)| p), &items, &before, &flags).is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the result");
    }
    let ended = matches!(stop, ev::Stop::End);
    let answer = node_json(&stop, &notes, seq + 1, if ended { None } else { Some(session_id) });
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
