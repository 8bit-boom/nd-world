//! The Campaign Room: one place per world (stored as room 0 of `session_room_items`) where the GM pins everything the campaign needs - entities, maps, battle maps, Map Maker
//! projects, quests, parties, fights, pages, audio and video, loose notes and any in-app link - to open at once while running the table.
//! Pins sort themselves into sections by type (NPCs, Locations, Organizations, Creatures, Items ...). The old per-session rooms are merged in.
//! GM only. The page (`/campaign`, in pages.rs) is a shell; everything on it travels through these routes.
//!
//! * `GET  /room`                                   to the current session's room (the newest session of the world)
//! * `GET  /api/session-room/<sid>`                 the session, the world's sessions, and the pinned items resolved to titles and addresses
//! * `POST /api/session-room/<sid>/items`           `{kind, ref?, section?, label?, note?}` pin something (a repeat of the same thing is refused)
//! * `POST /api/session-room/<sid>/items/<iid>`     `{section?, label?, note?, ref?}` change a pin (`ref` only of a link)
//! * `POST /api/session-room/<sid>/items/<iid>/delete`
//! * `POST /api/session-room/<sid>/order`           `{order: [{id, section}]}` the whole arrangement, after a drag
//! * `POST /api/session-room/<sid>/copy-from`       `{from}` pin what another session of this world had pinned (what is already here is skipped)
//! * `GET  /api/session-room/search?q=&kind=`       what can be pinned, found by name

use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

pub const KINDS: [&str; 12] = [
    "entity",
    "map",
    "schematic",
    "project",
    "quest",
    "party",
    "fight",
    "page",
    "audio",
    "video",
    "note",
    "link",
];
const MAX_ITEMS: i64 = 1000;
const MAX_SEARCH_RESULTS: usize = 120;

enum Route {
    Current,
    Room(i64),
    Add(i64),
    Update(i64, i64),
    Delete(i64, i64),
    Order(i64),
    CopyFrom(i64),
    Search,
}

fn parse_route(method: &Method, path: &str) -> Option<Route> {
    let num = |s: &str| -> Option<i64> {
        (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
            .filter(|n| *n > 0)
    };
    if matches!(path, "/room" | "/sessions/room") && method == Method::GET {
        return Some(Route::Current);
    }
    // `/api/campaign-room/...` is the campaign's room (room 0); `/api/session-room/<n>/...` is kept for the same handlers
    let (rest, campaign) = if let Some(r) = path.strip_prefix("/api/campaign-room") {
        (r.trim_start_matches('/'), true)
    } else {
        (path.strip_prefix("/api/session-room/")?, false)
    };
    let mut parts: Vec<&str> = if rest.is_empty() { vec![] } else { rest.split('/').collect() };
    if campaign && parts.first() != Some(&"search") {
        parts.insert(0, "0");
    }
    let num = |s: &str| -> Option<i64> { if s == "0" && campaign { Some(0) } else { num(s) } };
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["search"]) => Some(Route::Search),
        ("GET", [sid]) => Some(Route::Room(num(sid)?)),
        ("POST", [sid, "items"]) => Some(Route::Add(num(sid)?)),
        ("POST", [sid, "items", iid]) => Some(Route::Update(num(sid)?, num(iid)?)),
        ("POST", [sid, "items", iid, "delete"]) => Some(Route::Delete(num(sid)?, num(iid)?)),
        ("POST", [sid, "order"]) => Some(Route::Order(num(sid)?)),
        ("POST", [sid, "copy-from"]) => Some(Route::CopyFrom(num(sid)?)),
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

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse_route(&method, uri.path())?;
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
            Ok(b) => b,
            Err(_) => {
                return Some(detail(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "Request body is too large",
                ))
            }
        }
    } else {
        bytes::Bytes::new()
    };
    tokio::task::spawn_blocking(move || blocking(&cfg, route, &method, &uri, &headers, &body))
        .await
        .ok()
}

// ---- what a pin is ---------------------------------------------------------------------------------------------------------------------------

fn clean(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

fn clean_section(s: &str) -> String {
    clean(&s.split_whitespace().collect::<Vec<_>>().join(" "), 60)
}

/// An in-app address a link may point at: a path of this site, nothing that leaves it.
fn link_ok(r: &str) -> bool {
    r.starts_with('/')
        && !r.starts_with("//")
        && !r.contains('\\')
        && !r.contains('\n')
        && r.len() <= 300
        && !r.starts_with("/api/")
}

struct Item {
    id: i64,
    kind: String,
    reference: String,
    section: String,
    label: String,
    note: String,
    sort: i64,
}

fn items_of(db: &Connection, sid: i64) -> Vec<Item> {
    let Ok(mut st) = db.prepare_cached("SELECT id, kind, ref, section, label, note, sort FROM session_room_items WHERE game_session_id = ?1 ORDER BY sort, id") else { return vec![] };
    let Ok(rows) = st.query_map([sid], |r| {
        Ok(Item {
            id: r.get(0)?,
            kind: r.get(1)?,
            reference: r.get(2)?,
            section: r.get(3)?,
            label: r.get(4)?,
            note: r.get(5)?,
            sort: r.get(6)?,
        })
    }) else {
        return vec![];
    };
    rows.flatten().collect()
}

fn icon_for_entity(kind: &str) -> &'static str {
    match kind {
        "character" | "npc" => "🧑",
        "creature" => "🐺",
        "location" => "📍",
        "item" => "🎒",
        "organization" => "🏛",
        "event" => "📅",
        _ => "📄",
    }
}

fn with_embed(url: &str, world_slug: &str) -> String {
    let glue = if url.contains('?') { '&' } else { '?' };
    format!("{url}{glue}embed=1&w={world_slug}")
}

/// A pin as the page shows it: its title, what it is, where it opens. `missing` when what it pointed at is gone.
fn resolve(db: &Connection, cfg: &Config, wid: i64, world_slug: &str, it: &Item) -> Value {
    let mut v = Map::new();
    let mut put = |k: &str, x: Value| {
        v.insert(k.into(), x);
    };
    put("id", json!(it.id));
    put("kind", json!(it.kind));
    put("ref", json!(it.reference));
    put("section", json!(it.section));
    put("label", json!(it.label));
    put("note", json!(it.note));
    put("sort", json!(it.sort));
    let (mut title, mut subtitle, mut icon, mut url, mut media): (
        Option<String>,
        String,
        &str,
        String,
        Value,
    ) = (None, String::new(), "📌", String::new(), Value::Null);
    let id_ref = it.reference.parse::<i64>().unwrap_or(0);
    match it.kind.as_str() {
        "entity" => {
            if let Some((n, k, s)) = db.query_row("SELECT name, kind, COALESCE(summary, '') FROM entities WHERE id = ?1 AND world_id = ?2", params![id_ref, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional().ok().flatten() {
                icon = icon_for_entity(&k);
                subtitle = if s.is_empty() { k.clone() } else { format!("{k} · {}", clean(&s, 90)) };
                title = Some(n);
                url = format!("/entity/{id_ref}");
            }
        }
        "map" => {
            if let Some(d) = crate::maps::world_maps(db, cfg, wid).and_then(|m| m.into_iter().find(|(slug, _)| *slug == it.reference)) {
                title = Some(d.1.get("name").and_then(Value::as_str).unwrap_or(&it.reference).to_string());
                subtitle = "map".into();
                icon = "🗺";
                url = format!("/maps/{}", it.reference);
            }
        }
        "schematic" => {
            if let Some(n) = db.query_row("SELECT name FROM schematics WHERE slug = ?1 AND world_id = ?2", params![it.reference, wid], |r| r.get::<_, String>(0)).optional().ok().flatten() {
                title = Some(n);
                subtitle = "battle map".into();
                icon = "⚔";
                url = format!("/maps/schematic/{}", it.reference);
            }
        }
        "project" => {
            if let Some(m) = crate::entity_maps::project_manifest(cfg, &it.reference) {
                title = Some(m.get("name").and_then(Value::as_str).unwrap_or(&it.reference).to_string());
                subtitle = "Map Maker".into();
                icon = "🧭";
                url = format!("/cartographer?project={}", it.reference);
            }
        }
        "quest" | "party" | "fight" | "page" => {
            let (table, col, base, ic, what) = match it.kind.as_str() {
                "quest" => ("quests", "title", "/quests/", "🎯", "quest"),
                "party" => ("parties", "name", "/parties/", "👥", "party"),
                "fight" => ("combat_sessions", "name", "/combat/", "⚔", "fight"),
                _ => ("page_docs", "title", "/pages/", "📜", "page"),
            };
            if let Some(n) = db.query_row(&format!("SELECT {col} FROM {table} WHERE id = ?1 AND world_id = ?2"), params![id_ref, wid], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten() {
                title = Some(n);
                subtitle = what.into();
                icon = ic;
                url = format!("{base}{id_ref}");
            }
        }
        "audio" | "video" => {
            let table = if it.kind == "audio" { "audio_clips" } else { "video_clips" };
            if let Some((n, f)) = db.query_row(&format!("SELECT name, file_url FROM {table} WHERE id = ?1 AND world_id = ?2"), params![id_ref, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten() {
                title = Some(n);
                subtitle = it.kind.clone();
                icon = if it.kind == "audio" { "🎵" } else { "🎬" };
                media = json!(f);
            }
        }
        "note" => {
            title = Some(if it.label.is_empty() { "Note".into() } else { it.label.clone() });
            subtitle = "note".into();
            icon = "📝";
        }
        "link" => {
            if link_ok(&it.reference) {
                title = Some(if it.label.is_empty() { it.reference.clone() } else { it.label.clone() });
                subtitle = it.reference.clone();
                icon = "🔗";
                url = it.reference.clone();
            }
        }
        _ => {}
    }
    let missing = title.is_none();
    // a label the GM wrote wins over the name of the thing
    let shown = if !it.label.is_empty() && it.kind != "note" {
        it.label.clone()
    } else {
        title.unwrap_or_else(|| format!("(gone: {} {})", it.kind, it.reference))
    };
    put("title", json!(shown));
    put("subtitle", json!(subtitle));
    put("icon", json!(icon));
    put("missing", json!(missing));
    put("url", json!(url));
    put(
        "embed_url",
        json!(if url.is_empty() {
            String::new()
        } else {
            with_embed(&url, world_slug)
        }),
    );
    put("media", media);
    Value::Object(v)
}

fn session_row(db: &Connection, wid: i64, sid: i64) -> Option<Value> {
    if sid == 0 {
        return Some(json!({"id": 0, "title": "Campaign", "num": null, "date": null}));
    }
    db.query_row("SELECT id, title, session_num, session_date FROM game_sessions WHERE id = ?1 AND world_id = ?2", params![sid, wid],
        |r| Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?, "num": r.get::<_, Option<i64>>(2)?, "date": r.get::<_, Option<String>>(3)?}))).optional().ok().flatten()
}

fn room_json(db: &Connection, cfg: &Config, wid: i64, sid: i64) -> Option<Value> {
    let session = session_row(db, wid, sid)?;
    let slug: String = db
        .query_row("SELECT slug FROM worlds WHERE id = ?1", [wid], |r| r.get(0))
        .unwrap_or_default();
    let sessions: Vec<Value> = db.prepare("SELECT id, title, session_num, session_date FROM game_sessions WHERE world_id = ?1 ORDER BY COALESCE(session_num, 0) DESC, id DESC LIMIT 200")
        .and_then(|mut st| st.query_map([wid], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?, "num": r.get::<_, Option<i64>>(2)?, "date": r.get::<_, Option<String>>(3)?}))).map(|r| r.flatten().collect()))
        .unwrap_or_default();
    let items: Vec<Value> = items_of(db, sid)
        .iter()
        .map(|i| resolve(db, cfg, wid, &slug, i))
        .collect();
    Some(
        json!({"ok": true, "session": session, "sessions": sessions, "items": items, "kinds": KINDS, "world": slug, "campaign": sid == 0,
            "current_session": current_session(db, wid).and_then(|c| session_row(db, wid, c))}),
    )
}

/// A new pin goes to the end of the room (the page groups by section, so it lands at the end of its own section).
fn next_sort(db: &Connection, sid: i64) -> i64 {
    db.query_row(
        "SELECT COALESCE(MAX(sort), 0) + 1 FROM session_room_items WHERE game_session_id = ?1",
        params![sid],
        |r| r.get(0),
    )
    .unwrap_or(1)
}

/// Is `reference` something of this world that can be pinned as `kind`?
fn exists(db: &Connection, cfg: &Config, wid: i64, kind: &str, reference: &str) -> bool {
    let id = reference.parse::<i64>().unwrap_or(0);
    let has = |sql: &str, p: &[&dyn rusqlite::ToSql]| db.query_row(sql, p, |_| Ok(())).is_ok();
    match kind {
        "entity" => has(
            "SELECT 1 FROM entities WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        "map" => crate::maps::world_maps(db, cfg, wid)
            .is_some_and(|m| m.iter().any(|(s, _)| s == reference)),
        "schematic" => has(
            "SELECT 1 FROM schematics WHERE slug = ?1 AND world_id = ?2",
            params![reference, wid],
        ),
        "project" => crate::entity_maps::project_manifest(cfg, reference).is_some(),
        "quest" => has(
            "SELECT 1 FROM quests WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        "party" => has(
            "SELECT 1 FROM parties WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        "fight" => has(
            "SELECT 1 FROM combat_sessions WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        "page" => has(
            "SELECT 1 FROM page_docs WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        "audio" => has(
            "SELECT 1 FROM audio_clips WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        "video" => has(
            "SELECT 1 FROM video_clips WHERE id = ?1 AND world_id = ?2",
            params![id, wid],
        ),
        _ => false,
    }
}

/// The section a new pin lands in when none is given: by what it is, so the room sorts itself into NPCs, Locations, Organizations ...
fn default_section(db: &Connection, wid: i64, kind: &str, reference: &str) -> String {
    let s = match kind {
        "entity" => {
            let k: String = db
                .query_row("SELECT kind FROM entities WHERE id = ?1 AND world_id = ?2", params![reference.parse::<i64>().unwrap_or(0), wid], |r| r.get(0))
                .unwrap_or_default();
            match k.as_str() {
                "npc" | "character" => "NPCs",
                "location" => "Locations",
                "organization" => "Organizations",
                "creature" => "Creatures",
                "item" => "Items",
                "event" => "Events",
                _ => "Other entities",
            }
        }
        "map" | "schematic" | "project" => "Maps",
        "quest" => "Quests",
        "party" => "Parties",
        "fight" => "Fights",
        "page" => "Pages",
        "audio" | "video" => "Music & sound",
        "note" => "Notes",
        _ => "Links",
    };
    s.to_string()
}

/// The newest session of the world: the one a GM is most likely running or preparing.
pub fn current_session(db: &Connection, wid: i64) -> Option<i64> {
    db.query_row("SELECT id FROM game_sessions WHERE world_id = ?1 ORDER BY COALESCE(session_num, 0) DESC, id DESC LIMIT 1", [wid], |r| r.get(0)).optional().ok().flatten()
}

fn search(db: &Connection, cfg: &Config, wid: i64, q: &str, kind: &str, etype: &str) -> Vec<Value> {
    let like = format!(
        "%{}%",
        q.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    );
    let want = |k: &str| kind.is_empty() || kind == k;
    let mut out: Vec<Value> = vec![];
    let mut run = |sql: &str, kind: &str, icon: &str, sub: &str, p: &[&dyn rusqlite::ToSql]| {
        if let Ok(mut st) = db.prepare(sql) {
            if let Ok(rows) = st.query_map(p, |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            }) {
                for (rf, title, extra) in rows.flatten() {
                    let subtitle = match &extra {
                        Some(e) if !e.is_empty() => e.clone(),
                        _ => sub.to_string(),
                    };
                    out.push(json!({"kind": kind, "ref": rf, "title": title, "subtitle": subtitle, "icon": if kind == "entity" { icon_for_entity(&subtitle) } else { icon }}));
                }
            }
        }
    };
    if want("entity") {
        run("SELECT CAST(id AS TEXT), name, kind FROM entities WHERE world_id = ?1 AND name LIKE ?2 ESCAPE '\\' AND (?4 = '' OR kind = ?4) ORDER BY (name LIKE ?3 ESCAPE '\\') DESC, name LIMIT 25",
            "entity", "📄", "entity", params![wid, like, format!("{}%", &like[1..like.len() - 1]), etype]);
    }
    if want("schematic") {
        run("SELECT slug, name, 'battle map' FROM schematics WHERE world_id = ?1 AND COALESCE(is_html, 0) = 0 AND name LIKE ?2 ESCAPE '\\' ORDER BY name LIMIT 15", "schematic", "⚔", "battle map", params![wid, like]);
    }
    if want("quest") {
        run("SELECT CAST(id AS TEXT), title, 'quest' FROM quests WHERE world_id = ?1 AND title LIKE ?2 ESCAPE '\\' ORDER BY title LIMIT 15", "quest", "🎯", "quest", params![wid, like]);
    }
    if want("party") {
        run("SELECT CAST(id AS TEXT), name, 'party' FROM parties WHERE world_id = ?1 AND name LIKE ?2 ESCAPE '\\' ORDER BY name LIMIT 12", "party", "👥", "party", params![wid, like]);
    }
    if want("fight") {
        run("SELECT CAST(id AS TEXT), name, 'fight' FROM combat_sessions WHERE world_id = ?1 AND is_template IS NOT 1 AND name LIKE ?2 ESCAPE '\\' ORDER BY updated_at DESC LIMIT 12", "fight", "⚔", "fight", params![wid, like]);
    }
    if want("page") {
        run("SELECT CAST(id AS TEXT), title, 'page' FROM page_docs WHERE world_id = ?1 AND title LIKE ?2 ESCAPE '\\' ORDER BY title LIMIT 12", "page", "📜", "page", params![wid, like]);
    }
    if want("audio") {
        run("SELECT CAST(id AS TEXT), name, 'audio' FROM audio_clips WHERE world_id = ?1 AND name LIKE ?2 ESCAPE '\\' ORDER BY name LIMIT 12", "audio", "🎵", "audio", params![wid, like]);
    }
    if want("video") {
        run("SELECT CAST(id AS TEXT), name, 'video' FROM video_clips WHERE world_id = ?1 AND name LIKE ?2 ESCAPE '\\' ORDER BY name LIMIT 12", "video", "🎬", "video", params![wid, like]);
    }
    let ql = q.to_lowercase();
    if want("map") {
        for (slug, d) in crate::maps::world_maps(db, cfg, wid).unwrap_or_default() {
            let name = d
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(&slug)
                .to_string();
            if ql.is_empty() || name.to_lowercase().contains(&ql) {
                out.push(json!({"kind": "map", "ref": slug, "title": name, "subtitle": "map", "icon": "🗺"}));
            }
        }
    }
    if want("project") {
        if let Ok(rd) = std::fs::read_dir(cfg.accel_root.join("cartographer").join("data")) {
            for e in rd.flatten() {
                let Some(id) = e.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                let Some(m) = crate::entity_maps::project_manifest(cfg, &id) else {
                    continue;
                };
                let name = m
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_string();
                if ql.is_empty() || name.to_lowercase().contains(&ql) {
                    out.push(json!({"kind": "project", "ref": id, "title": name, "subtitle": "Map Maker", "icon": "🧭"}));
                }
            }
        }
    }
    out.truncate(MAX_SEARCH_RESULTS);
    out
}

fn blocking(
    cfg: &Config,
    route: Route,
    method: &Method,
    uri: &axum::http::Uri,
    headers: &axum::http::HeaderMap,
    body: &[u8],
) -> Response<Body> {
    let Some(db) = writes::open(cfg) else {
        return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable");
    };
    let _ = crate::startup::ensure_session_room(&db);
    let Some(actor) = writes::actor_for(
        &db,
        cfg,
        method.as_str(),
        uri,
        headers,
        now_secs() as u64,
        None,
    ) else {
        return if matches!(route, Route::Current) {
            Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, "/login")
                .body(Body::empty())
                .unwrap()
        } else {
            detail(StatusCode::UNAUTHORIZED, "Authentication required")
        };
    };
    if !di::actor_is_gm(&db, actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "GM access required");
    }
    let wid = actor.world_id;
    let input: Map<String, Value> = if body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(m)) => m,
            _ => return detail(StatusCode::BAD_REQUEST, "Send a JSON object"),
        }
    };
    let text = |k: &str| input.get(k).and_then(Value::as_str);
    let ok_room = |sid: i64| -> Response<Body> {
        match room_json(&db, cfg, wid, sid) {
            Some(v) => reply(StatusCode::OK, &v),
            None => detail(StatusCode::NOT_FOUND, "No such session in this world"),
        }
    };
    let not_found = || detail(StatusCode::NOT_FOUND, "No such session in this world");
    match route {
        Route::Current => {
            let to = "/campaign".to_string();
            Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, to)
                .header(header::CACHE_CONTROL, "private, no-store")
                .body(Body::empty())
                .unwrap()
        }
        Route::Room(sid) => ok_room(sid),
        Route::Search => {
            let q = crate::pages::query_param(uri, "q").unwrap_or_default();
            let kind = crate::pages::query_param(uri, "kind").unwrap_or_default();
            // `entity:npc` narrows the entities to one type
            let (kind, etype) = match kind.split_once(':') {
                Some(("entity", t)) => ("entity".to_string(), t.to_string()),
                _ => (kind, String::new()),
            };
            let results = search(
                &db,
                cfg,
                wid,
                q.trim(),
                if KINDS.contains(&kind.as_str()) {
                    &kind
                } else {
                    ""
                },
                &etype,
            );
            reply(StatusCode::OK, &json!({"ok": true, "results": results}))
        }
        Route::Add(sid) => {
            if session_row(&db, wid, sid).is_none() {
                return not_found();
            }
            let kind = text("kind").unwrap_or("");
            if !KINDS.contains(&kind) {
                return detail(StatusCode::BAD_REQUEST, "Unknown kind of item");
            }
            let count: i64 = db
                .query_row(
                    "SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1",
                    [sid],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if count >= MAX_ITEMS {
                return detail(StatusCode::BAD_REQUEST, "The room is full (1000 items)");
            }
            let label = clean(text("label").unwrap_or(""), 120);
            let note = clean(text("note").unwrap_or(""), 4000);
            let reference = match kind {
                "note" => format!("n{}", now_secs() * 1000 + (count % 1000)),
                "link" => {
                    let r = text("ref").unwrap_or("").trim().to_string();
                    if !link_ok(&r) {
                        return detail(StatusCode::BAD_REQUEST, "A link must be a page of this site, like /tables/12 (it starts with /)");
                    }
                    r
                }
                _ => {
                    let r = text("ref")
                        .map(str::to_string)
                        .or_else(|| {
                            input
                                .get("ref")
                                .and_then(Value::as_i64)
                                .map(|n| n.to_string())
                        })
                        .unwrap_or_default();
                    if !exists(&db, cfg, wid, kind, &r) {
                        return detail(StatusCode::NOT_FOUND, "That is not part of this world");
                    }
                    r
                }
            };
            if kind != "note" && db.query_row("SELECT 1 FROM session_room_items WHERE game_session_id = ?1 AND kind = ?2 AND ref = ?3", params![sid, kind, reference], |_| Ok(())).is_ok() {
                return detail(StatusCode::CONFLICT, "It is already in this room");
            }
            let mut section = clean_section(text("section").unwrap_or(""));
            if section.is_empty() {
                section = default_section(&db, wid, kind, &reference);
            }
            let sort = next_sort(&db, sid);
            let ok = db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![wid, sid, kind, reference, section, label, note, sort, now_secs()]).is_ok();
            if !ok {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save");
            }
            let id = db.last_insert_rowid();
            let mut v = room_json(&db, cfg, wid, sid).unwrap_or(Value::Null);
            v["added"] = json!(id);
            reply(StatusCode::OK, &v)
        }
        Route::Update(sid, iid) => {
            let Some(kind) = db.query_row("SELECT kind FROM session_room_items WHERE id = ?1 AND game_session_id = ?2 AND world_id = ?3", params![iid, sid, wid], |r| r.get::<_, String>(0)).optional().ok().flatten() else {
                return detail(StatusCode::NOT_FOUND, "No such item");
            };
            if let Some(r) = text("ref") {
                if kind != "link" || !link_ok(r.trim()) {
                    return detail(
                        StatusCode::BAD_REQUEST,
                        "Only a link's address can change, and it must be a page of this site",
                    );
                }
                if db.query_row("SELECT 1 FROM session_room_items WHERE game_session_id = ?1 AND kind = 'link' AND ref = ?2 AND id <> ?3", params![sid, r.trim(), iid], |_| Ok(())).is_ok() {
                    return detail(StatusCode::CONFLICT, "It is already in this room");
                }
            }
            if let Some(s) = text("section") {
                let s = clean_section(s);
                let sort = next_sort(&db, sid);
                let _ = db.execute(
                    "UPDATE session_room_items SET section = ?1, sort = ?2 WHERE id = ?3",
                    params![s, sort, iid],
                );
            }
            if let Some(l) = text("label") {
                let _ = db.execute(
                    "UPDATE session_room_items SET label = ?1 WHERE id = ?2",
                    params![clean(l, 120), iid],
                );
            }
            if let Some(n) = text("note") {
                let _ = db.execute(
                    "UPDATE session_room_items SET note = ?1 WHERE id = ?2",
                    params![clean(n, 4000), iid],
                );
            }
            if let Some(r) = text("ref") {
                if kind != "link" || !link_ok(r.trim()) {
                    return detail(
                        StatusCode::BAD_REQUEST,
                        "Only a link's address can change, and it must be a page of this site",
                    );
                }
                let _ = db.execute(
                    "UPDATE session_room_items SET ref = ?1 WHERE id = ?2",
                    params![r.trim(), iid],
                );
            }
            ok_room(sid)
        }
        Route::Delete(sid, iid) => {
            let _ = db.execute("DELETE FROM session_room_items WHERE id = ?1 AND game_session_id = ?2 AND world_id = ?3", params![iid, sid, wid]);
            ok_room(sid)
        }
        Route::Order(sid) => {
            if session_row(&db, wid, sid).is_none() {
                return not_found();
            }
            let Some(Value::Array(order)) = input.get("order") else {
                return detail(
                    StatusCode::BAD_REQUEST,
                    "order must be a list of {id, section}",
                );
            };
            let ids: Vec<i64> = order
                .iter()
                .filter_map(|o| o.get("id").and_then(Value::as_i64))
                .collect();
            if ids.len() != order.len()
                || ids.iter().copied().collect::<HashSet<_>>().len() != ids.len()
            {
                return detail(
                    StatusCode::BAD_REQUEST,
                    "The arrangement contains an invalid or repeated item id",
                );
            }
            let item_count: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2", params![sid, wid], |r| r.get(0)).unwrap_or(-1);
            if item_count < 0 || ids.len() as i64 != item_count {
                return detail(
                    StatusCode::BAD_REQUEST,
                    "The arrangement must contain every item in this room",
                );
            }
            for id in &ids {
                let belongs = db.query_row("SELECT 1 FROM session_room_items WHERE id = ?1 AND game_session_id = ?2 AND world_id = ?3", params![id, sid, wid], |_| Ok(())).is_ok();
                if !belongs {
                    return detail(
                        StatusCode::BAD_REQUEST,
                        "The arrangement contains an item from another room",
                    );
                }
            }
            for (n, o) in order.iter().take(MAX_ITEMS as usize).enumerate() {
                let (Some(id), section) = (
                    o.get("id").and_then(Value::as_i64),
                    clean_section(o.get("section").and_then(Value::as_str).unwrap_or("")),
                ) else {
                    continue;
                };
                let _ = db.execute("UPDATE session_room_items SET section = ?1, sort = ?2 WHERE id = ?3 AND game_session_id = ?4 AND world_id = ?5", params![section, n as i64 + 1, id, sid, wid]);
            }
            ok_room(sid)
        }
        Route::CopyFrom(sid) => {
            let from = input.get("from").and_then(Value::as_i64).unwrap_or(0);
            if session_row(&db, wid, sid).is_none() || session_row(&db, wid, from).is_none() {
                return not_found();
            }
            let mut copied = 0;
            for it in items_of(&db, from) {
                if it.kind != "note" && db.query_row("SELECT 1 FROM session_room_items WHERE game_session_id = ?1 AND kind = ?2 AND ref = ?3", params![sid, it.kind, it.reference], |_| Ok(())).is_ok() {
                    continue;
                }
                let sort = next_sort(&db, sid);
                let reference = if it.kind == "note" {
                    format!("n{}", now_secs() * 1000 + copied)
                } else {
                    it.reference.clone()
                };
                if db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![wid, sid, it.kind, reference, it.section, it.label, it.note, sort, now_secs()]).is_ok() {
                    copied += 1;
                }
            }
            let mut v = room_json(&db, cfg, wid, sid).unwrap_or(Value::Null);
            v["copied"] = json!(copied);
            reply(StatusCode::OK, &v)
        }
    }
}
