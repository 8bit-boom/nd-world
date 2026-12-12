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
//! * `GET  /api/campaign-room/<cid>/items/<iid>/related`   what a pin is connected to (relations, parties, quests), each with `pinned_item_id` when already pinned
//! * `POST /api/campaign-room/<cid>/items/restore`   `{items: [{kind, ref, section, label, note, sort}]}` put removed pins back in their old places (undo)
//! * `GET  /api/campaign-room/<cid>/tonight`   tonight's session: prep, featured entities, open quests, play log
//! * `POST /api/campaign-room/<cid>/log`       `{text, at?}` append a timestamped line to the play-log note of tonight's session
//! * `GET  /api/session-room/search?q=&kind=`       what can be pinned, found by name

use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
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
pub(crate) const MAX_ITEMS: i64 = 1000;
const MAX_SEARCH_RESULTS: usize = 120;

enum Route {
    Current,
    Room(i64),
    Add(i64),
    Update(i64, i64),
    Delete(i64, i64),
    Order(i64),
    Bulk(i64),
    BulkDelete(i64),
    Related(i64, i64),
    Tonight(i64),
    Log(i64),
    Restore(i64),
    Export(i64),
    Search,
    Campaigns,
    CampaignNew,
    CampaignEdit(i64),
    CampaignDelete(i64),
    CampaignDup(i64),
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
    // `/api/campaign-room[/<campaign>]/...`: no campaign id means the world's first campaign (room 0 stands for it until it is resolved)
    let rest = path.strip_prefix("/api/campaign-room")?;
    let rest = rest.trim_start_matches('/');
    let mut parts: Vec<&str> = if rest.is_empty() { vec![] } else { rest.split('/').collect() };
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["search"]) => return Some(Route::Search),
        ("GET", ["campaigns"]) => return Some(Route::Campaigns),
        ("POST", ["campaigns"]) => return Some(Route::CampaignNew),
        ("POST", ["campaigns", c]) => return Some(Route::CampaignEdit(num(c)?)),
        ("POST", ["campaigns", c, "delete"]) => return Some(Route::CampaignDelete(num(c)?)),
        ("POST", ["campaigns", c, "duplicate"]) => return Some(Route::CampaignDup(num(c)?)),
        _ => {}
    }
    if parts.first().map_or(true, |f| !f.bytes().all(|b| b.is_ascii_digit())) {
        parts.insert(0, "0");
    }
    let num = |s: &str| -> Option<i64> { if s == "0" { Some(0) } else { num(s) } };
    match (method.as_str(), parts.as_slice()) {
        ("GET", [sid]) => Some(Route::Room(num(sid)?)),
        ("POST", [sid, "items"]) => Some(Route::Add(num(sid)?)),
        ("POST", [sid, "items", "restore"]) => Some(Route::Restore(num(sid)?)),
        ("POST", [sid, "items", iid]) => Some(Route::Update(num(sid)?, num(iid)?)),
        ("POST", [sid, "items", iid, "delete"]) => Some(Route::Delete(num(sid)?, num(iid)?)),
        ("POST", [sid, "order"]) => Some(Route::Order(num(sid)?)),
        ("POST", [sid, "bulk"]) => Some(Route::Bulk(num(sid)?)),
        ("POST", [sid, "bulk-delete"]) => Some(Route::BulkDelete(num(sid)?)),
        ("GET", [sid, "tonight"]) => Some(Route::Tonight(num(sid)?)),
        ("POST", [sid, "log"]) => Some(Route::Log(num(sid)?)),
        ("GET", [sid, "items", iid, "related"]) => Some(Route::Related(num(sid)?, num(iid)?)),
        ("GET", [sid, "export.md"]) => Some(Route::Export(num(sid)?)),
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

#[derive(Clone)]
pub(crate) struct Item {
    pub(crate) id: i64,
    pub(crate) kind: String,
    pub(crate) reference: String,
    pub(crate) section: String,
    pub(crate) label: String,
    pub(crate) note: String,
    pub(crate) sort: i64,
}

pub(crate) fn items_of(db: &Connection, sid: i64) -> Vec<Item> {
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

type MapFiles = HashMap<String, Map<String, Value>>;

/// What the pins of one request look up in files: the world's map files (read and parsed once, however many map pins there are) and Map
/// Maker manifests (once per project). One `Lookups` is made per request and passed to every `resolve` / `read_pin`.
pub(crate) struct Lookups<'a> {
    cfg: Option<&'a Config>,
    loader: Box<dyn Fn() -> MapFiles + 'a>,
    maps: OnceCell<MapFiles>,
    projects: RefCell<HashMap<String, Option<Value>>>,
    /// `?full=1`: entity pins also carry `summary` (the first 600 characters), for the printed run-sheet
    pub(crate) full: bool,
}

impl<'a> Lookups<'a> {
    pub(crate) fn new(db: &'a Connection, cfg: &'a Config, wid: i64) -> Self {
        let mut l = Self::with_loader(Box::new(move || crate::maps::world_maps(db, cfg, wid).unwrap_or_default().into_iter().collect()));
        l.cfg = Some(cfg);
        l
    }
    pub(crate) fn with_loader(loader: Box<dyn Fn() -> MapFiles + 'a>) -> Self {
        Lookups { cfg: None, loader, maps: OnceCell::new(), projects: RefCell::new(HashMap::new()), full: false }
    }
    /// The data of one of the world's maps by slug (the maps folder is read the first time only)
    pub(crate) fn map(&self, slug: &str) -> Option<&Map<String, Value>> {
        self.maps.get_or_init(|| (self.loader)()).get(slug)
    }
    pub(crate) fn project(&self, id: &str) -> Option<Value> {
        let cfg = self.cfg?;
        self.projects.borrow_mut().entry(id.to_string()).or_insert_with(|| crate::entity_maps::project_manifest(cfg, id)).clone()
    }
}

/// A pin as the page shows it: its title, what it is, where it opens. `missing` when what it pointed at is gone.
pub(crate) fn resolve(db: &Connection, lk: &Lookups, wid: i64, world_slug: &str, it: &Item) -> Value {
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
    let mut full_summary: Option<String> = None;
    match it.kind.as_str() {
        "entity" => {
            if let Some((n, k, s)) = db.query_row("SELECT name, kind, COALESCE(summary, '') FROM entities WHERE id = ?1 AND world_id = ?2", params![id_ref, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional().ok().flatten() {
                icon = icon_for_entity(&k);
                if lk.full {
                    full_summary = Some(clean(&s, 600));
                }
                subtitle = if s.is_empty() { k.clone() } else { format!("{k} · {}", clean(&s, 90)) };
                title = Some(n);
                url = format!("/entity/{id_ref}");
            }
        }
        "map" => {
            if let Some(d) = lk.map(&it.reference) {
                title = Some(d.get("name").and_then(Value::as_str).unwrap_or(&it.reference).to_string());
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
            if let Some(m) = lk.project(&it.reference) {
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
    if let Some(x) = full_summary {
        put("summary", json!(x));
    }
    Value::Object(v)
}

const LAYOUTS: [&str; 3] = ["board", "compact", "focus"];
const MAX_CAMPAIGNS: i64 = 30;

/// A campaign of this world: `{id, name, layout}`.
pub(crate) fn campaign_row(db: &Connection, wid: i64, cid: i64) -> Option<Value> {
    // `session_id` is the session this campaign runs tonight (NULL = the world's newest); a database that does not have the column yet still answers
    db.query_row("SELECT id, name, layout, session_id FROM campaigns WHERE id = ?1 AND world_id = ?2", params![cid, wid],
        |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "layout": r.get::<_, String>(2)?, "session_id": r.get::<_, Option<i64>>(3)?}))).optional().ok().flatten()
        .or_else(|| db.query_row("SELECT id, name, layout FROM campaigns WHERE id = ?1 AND world_id = ?2", params![cid, wid],
            |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "layout": r.get::<_, String>(2)?, "session_id": Value::Null}))).optional().ok().flatten())
}

/// The session this campaign runs tonight: the one the GM chose (if it still exists in this world), else the world's newest.
fn tonight_session(db: &Connection, wid: i64, campaign: &Value) -> Option<i64> {
    campaign["session_id"].as_i64().filter(|s| *s > 0)
        .filter(|s| db.query_row("SELECT 1 FROM game_sessions WHERE id = ?1 AND world_id = ?2", params![s, wid], |_| Ok(())).is_ok())
        .or_else(|| current_session(db, wid))
}

/// The world's first campaign (made on the spot for a world with none): what an address without a campaign means.
pub(crate) fn default_campaign(db: &Connection, wid: i64) -> i64 {
    if let Ok(Some(id)) = db.query_row("SELECT MIN(id) FROM campaigns WHERE world_id = ?1", [wid], |r| r.get::<_, Option<i64>>(0)) {
        return id;
    }
    let _ = db.execute("INSERT INTO campaigns (world_id, name, layout, created_at) VALUES (?1, 'Main campaign', 'board', ?2)", params![wid, now_secs()]);
    db.last_insert_rowid()
}

fn campaigns_of(db: &Connection, wid: i64) -> Vec<Value> {
    db.prepare("SELECT c.id, c.name, c.layout, (SELECT COUNT(*) FROM session_room_items i WHERE i.game_session_id = c.id) FROM campaigns c WHERE c.world_id = ?1 ORDER BY c.id")
        .and_then(|mut st| st.query_map([wid], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "layout": r.get::<_, String>(2)?, "items": r.get::<_, i64>(3)?}))).map(|r| r.flatten().collect()))
        .unwrap_or_default()
}

fn room_json(db: &Connection, cfg: &Config, wid: i64, sid: i64) -> Option<Value> {
    room_json_with(db, cfg, wid, sid, false)
}

fn room_json_with(db: &Connection, cfg: &Config, wid: i64, sid: i64, full: bool) -> Option<Value> {
    let campaign = campaign_row(db, wid, sid)?;
    let slug: String = db
        .query_row("SELECT slug FROM worlds WHERE id = ?1", [wid], |r| r.get(0))
        .unwrap_or_default();
    let mut lookups = Lookups::new(db, cfg, wid);
    lookups.full = full;
    // play-log notes are marked, so the page lets them grow past the usual note size
    let logs: HashSet<i64> = db.prepare("SELECT id FROM session_room_items WHERE game_session_id = ?1 AND log_session_id IS NOT NULL")
        .and_then(|mut st| st.query_map([sid], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    let items: Vec<Value> = items_of(db, sid)
        .iter()
        .map(|i| {
            let mut v = resolve(db, &lookups, wid, &slug, i);
            if logs.contains(&i.id) {
                v["log"] = json!(true);
            }
            v
        })
        .collect();
    // the world's sessions, newest first: "add what a session features" picks from them
    let sessions: Vec<Value> = db.prepare("SELECT id, title, session_num FROM game_sessions WHERE world_id = ?1 ORDER BY COALESCE(session_num, 0) DESC, id DESC LIMIT 100")
        .and_then(|mut st| st.query_map([wid], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?, "num": r.get::<_, Option<i64>>(2)?}))).map(|r| r.flatten().collect()))
        .unwrap_or_default();
    Some(json!({"ok": true, "campaign": campaign, "campaigns": campaigns_of(db, wid), "sessions": sessions, "layouts": LAYOUTS, "items": items, "kinds": KINDS, "world": slug,
        "current_session": current_session(db, wid).and_then(|c| db.query_row("SELECT id, title, session_num FROM game_sessions WHERE id = ?1", [c], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "title": r.get::<_, String>(1)?, "num": r.get::<_, Option<i64>>(2)?}))).optional().ok().flatten())}))
}

/// A new pin goes to the end of the room (the page groups by section, so it lands at the end of its own section).
/// Runs `f` in one transaction (`BEGIN IMMEDIATE` … `COMMIT`; a failure rolls everything back), so that a reorder or a bulk change is saved
/// whole or not at all, with one fsync instead of one per row.
fn in_tx<T>(db: &Connection, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    db.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
    match f() {
        Ok(v) => match db.execute_batch("COMMIT") {
            Ok(()) => Ok(v),
            Err(e) => {
                let _ = db.execute_batch("ROLLBACK");
                Err(e.to_string())
            }
        },
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Text that is safe inside Markdown link text and emphasis: `\ [ ] * _` backtick and `<` are escaped.
fn md_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '[' | ']' | '*' | '_' | '`' | '<') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `campaign-room-<name>.md`: ASCII letters, digits and dashes only (`campaign-room.md` when nothing is left)
fn export_filename(campaign: &str) -> String {
    let mut slug = String::new();
    for c in campaign.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').chars().take(60).collect::<String>();
    let slug = slug.trim_matches('-');
    if slug.is_empty() { "campaign-room.md".into() } else { format!("campaign-room-{slug}.md") }
}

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

const MAX_RELATED: usize = 60;
/// The most a play-log note holds (an ordinary note: 4,000); a fuller log goes on in a second note
const LOG_NOTE_MAX: usize = 20_000;

/// The label of the play-log note of a session: `Play log — Session #12`, or by date when it has no number.
fn log_label(db: &Connection, session: i64) -> String {
    let (num, date): (Option<i64>, Option<String>) = db.query_row("SELECT session_num, session_date FROM game_sessions WHERE id = ?1", [session], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or((None, None));
    match (num, date.filter(|d| !d.trim().is_empty())) {
        (Some(n), _) => format!("Play log — Session #{n}"),
        (None, Some(d)) => format!("Play log — {}", clean(&d, 30)),
        _ => format!("Play log — session {session}"),
    }
}

/// Adds `line` to the play-log note of `session` in campaign `cid` (made in section "Tonight" on first use, and again when one fills up). One transaction.
fn append_log(db: &Connection, wid: i64, cid: i64, session: i64, line: &str) -> Result<i64, String> {
    in_tx(db, || {
        let last: Option<(i64, String)> = db.query_row("SELECT id, note FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2 AND log_session_id = ?3 ORDER BY id DESC LIMIT 1", params![cid, wid, session], |r| Ok((r.get(0)?, r.get(1)?))).optional().map_err(|e| e.to_string())?;
        if let Some((id, note)) = &last {
            if note.chars().count() + 1 + line.chars().count() <= LOG_NOTE_MAX {
                let note = if note.is_empty() { line.to_string() } else { format!("{note}\n{line}") };
                db.execute("UPDATE session_room_items SET note = ?1 WHERE id = ?2", params![note, id]).map_err(|e| e.to_string())?;
                return Ok(*id);
            }
        }
        let count: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1", [cid], |r| r.get(0)).unwrap_or(0);
        if count >= MAX_ITEMS {
            return Err("The room is full (1000 items)".into());
        }
        let n: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2 AND log_session_id = ?3", params![cid, wid, session], |r| r.get(0)).unwrap_or(0);
        let base = log_label(db, session);
        let label = if n == 0 { base } else { format!("{base} ({})", n + 1) };
        let sort = next_sort(db, cid);
        db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at, log_session_id) VALUES (?1, ?2, 'note', ?3, 'Tonight', ?4, ?5, ?6, ?7, ?8)",
            params![wid, cid, format!("n{}", now_secs() * 1000 + (count % 1000)), label, line, sort, now_secs(), session]).map_err(|e| e.to_string())?;
        Ok(db.last_insert_rowid())
    })
}

/// `GET .../tonight`: the session this campaign runs, its prep list, the entities it features, the pinned quests still open and the play log.
fn tonight_json(db: &Connection, wid: i64, cid: i64, campaign: &Value) -> Value {
    let pinned = |kind: &str, r: &str| -> Value {
        db.query_row("SELECT id FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2 AND kind = ?3 AND ref = ?4", params![cid, wid, kind, r], |x| x.get::<_, i64>(0)).optional().ok().flatten().map_or(Value::Null, |n| json!(n))
    };
    let Some(sid) = tonight_session(db, wid, campaign) else {
        return json!({"ok": true, "session": null, "chosen": false, "prep": [], "featured": [], "open_quests": [], "log": {"item_id": null, "lines": []}});
    };
    let (num, title, date, prep_raw, npcs_raw): (Option<i64>, String, Option<String>, Option<String>, Option<String>) = db
        .query_row("SELECT session_num, COALESCE(title, ''), session_date, prep_json, npcs_json FROM game_sessions WHERE id = ?1 AND world_id = ?2", params![sid, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .unwrap_or((None, String::new(), None, None, None));
    let prep: Vec<Value> = prep_raw.and_then(|p| serde_json::from_str::<Vec<Value>>(&p).ok()).unwrap_or_default().iter()
        .filter_map(|p| Some(json!({"task": p.get("task").and_then(Value::as_str)?, "done": p.get("done").and_then(Value::as_bool).unwrap_or(false)})))
        .collect();
    let mut featured: Vec<Value> = vec![];
    for n in npcs_raw.and_then(|p| serde_json::from_str::<Vec<Value>>(&p).ok()).unwrap_or_default() {
        if featured.len() >= 40 {
            break;
        }
        if n.get("kind").and_then(Value::as_str).map_or(false, |k| k != "entity") {
            continue;
        }
        let Some(eid) = n.get("entity_id").and_then(Value::as_i64) else { continue };
        if let Some((name, kind)) = db.query_row("SELECT name, kind FROM entities WHERE id = ?1 AND world_id = ?2", params![eid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten() {
            featured.push(json!({"entity_id": eid, "title": name, "kind": kind, "pinned_item_id": pinned("entity", &eid.to_string())}));
        }
    }
    let open_quests: Vec<Value> = db.prepare("SELECT q.id, COALESCE(q.title, ''), COALESCE(q.status, ''), i.id FROM session_room_items i JOIN quests q ON q.id = CAST(i.ref AS INTEGER) AND q.world_id = ?2 WHERE i.game_session_id = ?1 AND i.world_id = ?2 AND i.kind = 'quest' ORDER BY i.sort, i.id")
        .and_then(|mut st| st.query_map(params![cid, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?))).map(|it| it.flatten().collect::<Vec<_>>()))
        .unwrap_or_default().into_iter()
        .filter(|(_, _, status, _)| !matches!(status.trim().to_lowercase().as_str(), "done" | "completed" | "failed"))
        .map(|(id, title, status, item)| json!({"id": id, "title": title, "status": status, "pinned_item_id": item}))
        .collect();
    let log: Option<(i64, String)> = db.query_row("SELECT id, note FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2 AND log_session_id = ?3 ORDER BY id DESC LIMIT 1", params![cid, wid, sid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    let lines: Vec<&str> = log.as_ref().map(|(_, n)| n.lines().filter(|l| !l.trim().is_empty()).collect()).unwrap_or_default();
    let count = lines.len();
    let lines: Vec<&str> = lines[lines.len().saturating_sub(20)..].to_vec();
    json!({"ok": true, "session": {"id": sid, "num": num, "title": title, "date": date}, "chosen": campaign["session_id"].as_i64().unwrap_or(0) == sid,
        "prep": prep, "featured": featured, "open_quests": open_quests, "log": {"item_id": log.as_ref().map(|(i, _)| *i), "lines": lines, "count": count}})
}

/// What a pin is connected to, for the "Connected…" panel: an entity's relations (both ways), the parties it belongs to and the quests that mention it;
/// a party's members; a quest's mentioned entities. Everything is of this world; each result says whether it is already pinned in campaign `cid`.
/// Other kinds of pin answer an empty list. At most 60 results.
fn related_to(db: &Connection, wid: i64, cid: i64, kind: &str, reference: &str) -> Vec<Value> {
    let id = reference.parse::<i64>().unwrap_or(0);
    let pinned = |k: &str, r: &str| -> Value {
        db.query_row("SELECT id FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2 AND kind = ?3 AND ref = ?4", params![cid, wid, k, r], |x| x.get::<_, i64>(0)).optional().ok().flatten().map_or(Value::Null, |n| json!(n))
    };
    let mut out: Vec<Value> = vec![];
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    let mut push = |out: &mut Vec<Value>, k: &str, rid: i64, title: String, subtitle: String, why: String| {
        if out.len() >= MAX_RELATED || !seen.insert((k.to_string(), rid)) {
            return;
        }
        let url = match k {
            "entity" => format!("/entity/{rid}"),
            "party" => format!("/parties/{rid}"),
            _ => format!("/quests/{rid}"),
        };
        let r = rid.to_string();
        out.push(json!({"kind": k, "ref": r, "title": title, "subtitle": subtitle, "why": why, "url": url, "pinned_item_id": pinned(k, &r)}));
    };
    let ent = |rid: i64| -> Option<(String, String)> { db.query_row("SELECT name, kind FROM entities WHERE id = ?1 AND world_id = ?2", params![rid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten() };
    match kind {
        "entity" => {
            let Some((name, _)) = ent(id) else { return out };
            if let Ok(mut st) = db.prepare("SELECT r.relation, e.id, e.name, e.kind, 1 FROM entity_relations r JOIN entities e ON e.id = r.target_id AND e.world_id = ?2 WHERE r.source_id = ?1 AND r.world_id = ?2 UNION ALL SELECT r.relation, e.id, e.name, e.kind, 0 FROM entity_relations r JOIN entities e ON e.id = r.source_id AND e.world_id = ?2 WHERE r.target_id = ?1 AND r.world_id = ?2 LIMIT 40") {
                let rows: Vec<(String, i64, String, String, i64)> = st.query_map(params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.flatten().collect()).unwrap_or_default();
                for (rel, rid, n, k, outgoing) in rows {
                    let why = if outgoing == 1 { format!("{rel} →") } else { format!("→ {rel} (this)") };
                    push(&mut out, "entity", rid, n, k, why);
                }
            }
            if let Ok(mut st) = db.prepare("SELECT id, name, member_entity_ids_json FROM parties WHERE world_id = ?1 ORDER BY id") {
                let rows: Vec<(i64, String, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()).unwrap_or_default();
                for (pid, pname, members) in rows {
                    let has = members.and_then(|m| serde_json::from_str::<Vec<Value>>(&m).ok()).is_some_and(|v| v.iter().any(|x| x.as_i64() == Some(id)));
                    if has {
                        push(&mut out, "party", pid, pname, "party".into(), "party member".into());
                    }
                }
            }
            let like = format!("%{}%", name.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
            if let Ok(mut st) = db.prepare("SELECT id, title, COALESCE(status, '') FROM quests WHERE world_id = ?1 AND (COALESCE(body, '') LIKE ?2 ESCAPE '\\' OR COALESCE(summary, '') LIKE ?2 ESCAPE '\\') ORDER BY id LIMIT 10") {
                let rows: Vec<(i64, String, String)> = st.query_map(params![wid, like], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()).unwrap_or_default();
                for (qid, title, status) in rows {
                    push(&mut out, "quest", qid, title, if status.is_empty() { "quest".into() } else { format!("quest · {status}") }, "mentions it".into());
                }
            }
        }
        "party" => {
            let members: Option<String> = db.query_row("SELECT member_entity_ids_json FROM parties WHERE id = ?1 AND world_id = ?2", params![id, wid], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten();
            let ids: Vec<i64> = members.and_then(|m| serde_json::from_str::<Vec<Value>>(&m).ok()).unwrap_or_default().iter().filter_map(Value::as_i64).collect();
            for m in ids {
                if let Some((n, k)) = ent(m) {
                    push(&mut out, "entity", m, n, k, "member".into());
                }
            }
        }
        "quest" => {
            let text: Option<String> = db.query_row("SELECT COALESCE(title, '') || ' ' || COALESCE(summary, '') || ' ' || COALESCE(body, '') FROM quests WHERE id = ?1 AND world_id = ?2", params![id, wid], |r| r.get::<_, String>(0)).optional().ok().flatten();
            let Some(text) = text else { return out };
            let hay = text.to_lowercase();
            // longest names first, so "Iron Guild" is found before "Iron"; names under 3 characters match too much
            if let Ok(mut st) = db.prepare("SELECT id, name, kind FROM entities WHERE world_id = ?1 AND LENGTH(name) >= 3 ORDER BY LENGTH(name) DESC, id LIMIT 5000") {
                let rows: Vec<(i64, String, String)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()).unwrap_or_default();
                let mut found = 0;
                for (eid, n, k) in rows {
                    if found >= 20 {
                        break;
                    }
                    if hay.contains(&n.trim().to_lowercase()) && n.trim().chars().count() >= 3 {
                        push(&mut out, "entity", eid, n, k, "named in it".into());
                        found += 1;
                    }
                }
            }
        }
        _ => {}
    }
    out.truncate(MAX_RELATED);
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
            None => detail(StatusCode::NOT_FOUND, "No such campaign in this world"),
        }
    };
    let not_found = || detail(StatusCode::NOT_FOUND, "No such campaign in this world");
    let dflt = default_campaign(&db, wid);
    let route = match route {
        Route::Room(0) => Route::Room(dflt),
        Route::Add(0) => Route::Add(dflt),
        Route::Update(0, i) => Route::Update(dflt, i),
        Route::Delete(0, i) => Route::Delete(dflt, i),
        Route::Order(0) => Route::Order(dflt),
        Route::Bulk(0) => Route::Bulk(dflt),
        Route::BulkDelete(0) => Route::BulkDelete(dflt),
        Route::Related(0, i) => Route::Related(dflt, i),
        Route::Tonight(0) => Route::Tonight(dflt),
        Route::Log(0) => Route::Log(dflt),
        Route::Restore(0) => Route::Restore(dflt),
        Route::Export(0) => Route::Export(dflt),
        other => other,
    };
    match route {
        Route::Campaigns => reply(StatusCode::OK, &json!({"ok": true, "campaigns": campaigns_of(&db, wid)})),
        Route::CampaignNew => {
            let name = clean(text("name").unwrap_or(""), 80);
            if name.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Give the campaign a name");
            }
            let n: i64 = db.query_row("SELECT COUNT(*) FROM campaigns WHERE world_id = ?1", [wid], |r| r.get(0)).unwrap_or(0);
            if n >= MAX_CAMPAIGNS {
                return detail(StatusCode::BAD_REQUEST, "That is the most campaigns a world can have (30)");
            }
            let layout = text("layout").filter(|l| LAYOUTS.contains(l)).unwrap_or("board");
            if db.execute("INSERT INTO campaigns (world_id, name, layout, created_at) VALUES (?1, ?2, ?3, ?4)", params![wid, name, layout, now_secs()]).is_err() {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save");
            }
            let id = db.last_insert_rowid();
            let mut v = room_json(&db, cfg, wid, id).unwrap_or(Value::Null);
            v["created"] = json!(id);
            reply(StatusCode::OK, &v)
        }
        Route::CampaignEdit(cid) => {
            if campaign_row(&db, wid, cid).is_none() {
                return not_found();
            }
            if let Some(n) = text("name") {
                let n = clean(n, 80);
                if n.is_empty() {
                    return detail(StatusCode::BAD_REQUEST, "Give the campaign a name");
                }
                let _ = db.execute("UPDATE campaigns SET name = ?1 WHERE id = ?2", params![n, cid]);
            }
            if let Some(l) = text("layout") {
                if !LAYOUTS.contains(&l) {
                    return detail(StatusCode::BAD_REQUEST, "Unknown layout");
                }
                let _ = db.execute("UPDATE campaigns SET layout = ?1 WHERE id = ?2", params![l, cid]);
            }
            // the session this campaign runs tonight: a session of this world, or 0 / null for "the newest"
            if let Some(v) = input.get("session_id") {
                let sid = match v {
                    Value::Null => 0,
                    Value::Number(n) => match n.as_i64() {
                        Some(n) if n >= 0 => n,
                        _ => return detail(StatusCode::BAD_REQUEST, "session_id must be a session of this world"),
                    },
                    _ => return detail(StatusCode::BAD_REQUEST, "session_id must be a session of this world"),
                };
                if sid > 0 && db.query_row("SELECT 1 FROM game_sessions WHERE id = ?1 AND world_id = ?2", params![sid, wid], |_| Ok(())).is_err() {
                    return detail(StatusCode::BAD_REQUEST, "No such session in this world");
                }
                let _ = db.execute("UPDATE campaigns SET session_id = ?1 WHERE id = ?2", params![if sid > 0 { Some(sid) } else { None }, cid]);
            }
            ok_room(cid)
        }
        Route::CampaignDelete(cid) => {
            if campaign_row(&db, wid, cid).is_none() {
                return not_found();
            }
            let n: i64 = db.query_row("SELECT COUNT(*) FROM campaigns WHERE world_id = ?1", [wid], |r| r.get(0)).unwrap_or(0);
            if n <= 1 {
                return detail(StatusCode::BAD_REQUEST, "A world keeps at least one campaign");
            }
            crate::campaign_summary::forget_campaign(&db, wid, cid);
            let _ = db.execute("DELETE FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2", params![cid, wid]);
            let _ = db.execute("DELETE FROM campaigns WHERE id = ?1 AND world_id = ?2", params![cid, wid]);
            ok_room(default_campaign(&db, wid))
        }
        Route::CampaignDup(cid) => {
            let Some(src) = campaign_row(&db, wid, cid) else { return not_found() };
            let n: i64 = db.query_row("SELECT COUNT(*) FROM campaigns WHERE world_id = ?1", [wid], |r| r.get(0)).unwrap_or(0);
            if n >= MAX_CAMPAIGNS {
                return detail(StatusCode::BAD_REQUEST, "That is the most campaigns a world can have (30)");
            }
            let name = clean(&format!("{} (copy)", src["name"].as_str().unwrap_or("Campaign")), 80);
            let layout = src["layout"].as_str().unwrap_or("board").to_string();
            let _ = db.execute("INSERT INTO campaigns (world_id, name, layout, created_at) VALUES (?1, ?2, ?3, ?4)", params![wid, name, layout, now_secs()]);
            let new = db.last_insert_rowid();
            let copied = in_tx(&db, || {
                for (k, it) in items_of(&db, cid).into_iter().enumerate() {
                    // a note is copied as a new note (a note is never the same note), anything else points at the same thing
                    let reference = if it.kind == "note" { format!("n{}", now_secs() * 1000 + k as i64) } else { it.reference.clone() };
                    db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![wid, new, it.kind, reference, it.section, it.label, it.note, it.sort, now_secs()]).map_err(|e| e.to_string())?;
                }
                Ok(())
            });
            if copied.is_err() {
                let _ = db.execute("DELETE FROM campaigns WHERE id = ?1 AND world_id = ?2", params![new, wid]);
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save");
            }
            let mut v = room_json(&db, cfg, wid, new).unwrap_or(Value::Null);
            v["created"] = json!(new);
            reply(StatusCode::OK, &v)
        }
        Route::Current => {
            let to = "/campaign".to_string();
            let _ = dflt;
            Response::builder()
                .status(StatusCode::SEE_OTHER)
                .header(header::LOCATION, to)
                .header(header::CACHE_CONTROL, "private, no-store")
                .body(Body::empty())
                .unwrap()
        }
        Route::Room(sid) => {
            if crate::pages::query_param(uri, "full").is_some_and(|v| v == "1") {
                return match room_json_with(&db, cfg, wid, sid, true) {
                    Some(v) => reply(StatusCode::OK, &v),
                    None => not_found(),
                };
            }
            ok_room(sid)
        }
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
            if campaign_row(&db, wid, sid).is_none() {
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
            let Some((kind, old_section)) = db.query_row("SELECT kind, section FROM session_room_items WHERE id = ?1 AND game_session_id = ?2 AND world_id = ?3", params![iid, sid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default()))).optional().ok().flatten() else {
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
                // the edit dialog always sends the section: only a real change of section sends the pin to the end of the new one
                if s != old_section {
                    let sort = next_sort(&db, sid);
                    let _ = db.execute(
                        "UPDATE session_room_items SET section = ?1, sort = ?2 WHERE id = ?3",
                        params![s, sort, iid],
                    );
                }
            }
            if let Some(l) = text("label") {
                let _ = db.execute(
                    "UPDATE session_room_items SET label = ?1 WHERE id = ?2",
                    params![clean(l, 120), iid],
                );
            }
            if let Some(n) = text("note") {
                // a play-log note grows with the evening, so it may be much longer than an ordinary note
                let is_log = db.query_row("SELECT 1 FROM session_room_items WHERE id = ?1 AND log_session_id IS NOT NULL", [iid], |_| Ok(())).is_ok();
                let _ = db.execute(
                    "UPDATE session_room_items SET note = ?1 WHERE id = ?2",
                    params![clean(n, if is_log { LOG_NOTE_MAX } else { 4000 }), iid],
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
        Route::Bulk(sid) => {
            if campaign_row(&db, wid, sid).is_none() {
                return not_found();
            }
            // what to pin: every entity of a type (`{from: "kind", kind}`), or the entities a game session features (`{from: "session", id}`)
            let from = text("from").unwrap_or("");
            let refs: Vec<String> = match from {
                "kind" => {
                    let kind = text("kind").unwrap_or("");
                    if kind.is_empty() {
                        return detail(StatusCode::BAD_REQUEST, "Say which kind of entity");
                    }
                    db.prepare("SELECT CAST(id AS TEXT) FROM entities WHERE world_id = ?1 AND kind = ?2 ORDER BY name COLLATE NOCASE LIMIT 300")
                        .and_then(|mut st| st.query_map(params![wid, kind], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()))
                        .unwrap_or_default()
                }
                "session" => {
                    let id = input.get("id").and_then(Value::as_i64).unwrap_or(0);
                    let raw: Option<String> = db.query_row("SELECT npcs_json FROM game_sessions WHERE id = ?1 AND world_id = ?2", params![id, wid], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten();
                    let Some(raw) = raw else { return detail(StatusCode::NOT_FOUND, "No such session in this world") };
                    serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter()
                        .filter(|n| n.get("kind").and_then(Value::as_str).map_or(true, |k| k == "entity"))
                        .filter_map(|n| n.get("entity_id").and_then(Value::as_i64)).map(|n| n.to_string()).collect()
                }
                _ => return detail(StatusCode::BAD_REQUEST, "from must be kind or session"),
            };
            let section_name = clean_section(text("section").unwrap_or(""));
            let count: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1", [sid], |r| r.get(0)).unwrap_or(0);
            let added = in_tx(&db, || {
                let (mut added, mut count, mut sort) = (0, count, next_sort(&db, sid));
                for reference in refs {
                    if count >= MAX_ITEMS {
                        break;
                    }
                    if !exists(&db, cfg, wid, "entity", &reference) || db.query_row("SELECT 1 FROM session_room_items WHERE game_session_id = ?1 AND kind = 'entity' AND ref = ?2", params![sid, reference], |_| Ok(())).is_ok() {
                        continue;
                    }
                    let section = if section_name.is_empty() { default_section(&db, wid, "entity", &reference) } else { section_name.clone() };
                    db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1, ?2, 'entity', ?3, ?4, '', '', ?5, ?6)", params![wid, sid, reference, section, sort, now_secs()]).map_err(|e| e.to_string())?;
                    added += 1;
                    count += 1;
                    sort += 1;
                }
                Ok(added)
            });
            let Ok(added) = added else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save") };
            let mut v = room_json(&db, cfg, wid, sid).unwrap_or(Value::Null);
            v["bulk_added"] = json!(added);
            reply(StatusCode::OK, &v)
        }
        Route::BulkDelete(sid) => {
            let Some(Value::Array(ids)) = input.get("ids") else { return detail(StatusCode::BAD_REQUEST, "ids must be a list") };
            let removed = in_tx(&db, || {
                let mut st = db.prepare_cached("DELETE FROM session_room_items WHERE id = ?1 AND game_session_id = ?2 AND world_id = ?3").map_err(|e| e.to_string())?;
                for id in ids.iter().filter_map(Value::as_i64).take(1000) {
                    st.execute(params![id, sid, wid]).map_err(|e| e.to_string())?;
                }
                Ok(())
            });
            if removed.is_err() {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save");
            }
            ok_room(sid)
        }
        Route::Related(sid, iid) => {
            if campaign_row(&db, wid, sid).is_none() {
                return not_found();
            }
            let Some((kind, reference)) = db.query_row("SELECT kind, ref FROM session_room_items WHERE id = ?1 AND game_session_id = ?2 AND world_id = ?3", params![iid, sid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten() else {
                return detail(StatusCode::NOT_FOUND, "No such item");
            };
            reply(StatusCode::OK, &json!({"ok": true, "item_id": iid, "related": related_to(&db, wid, sid, &kind, &reference)}))
        }
        Route::Restore(sid) => {
            if campaign_row(&db, wid, sid).is_none() {
                return not_found();
            }
            let Some(Value::Array(records)) = input.get("items") else { return detail(StatusCode::BAD_REQUEST, "items must be a list") };
            let restored = in_tx(&db, || {
                let mut count: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id = ?1", [sid], |r| r.get(0)).unwrap_or(0);
                let mut restored = 0;
                for (k, rec) in records.iter().take(MAX_ITEMS as usize).enumerate() {
                    if count >= MAX_ITEMS {
                        break;
                    }
                    let kind = rec.get("kind").and_then(Value::as_str).unwrap_or("");
                    if !KINDS.contains(&kind) {
                        continue;
                    }
                    let given = rec.get("ref").and_then(Value::as_str).unwrap_or("").trim().to_string();
                    // the same checks as pinning: a thing must exist in this world, a link must be a page of this site, a note is always a new note
                    let reference = match kind {
                        "note" => format!("n{}", now_secs() * 1000 + (k as i64 % 1000)),
                        "link" if link_ok(&given) => given,
                        "link" => continue,
                        _ if exists(&db, cfg, wid, kind, &given) => given,
                        _ => continue,
                    };
                    if kind != "note" && db.query_row("SELECT 1 FROM session_room_items WHERE game_session_id = ?1 AND kind = ?2 AND ref = ?3", params![sid, kind, reference], |_| Ok(())).is_ok() {
                        continue;
                    }
                    let mut section = clean_section(rec.get("section").and_then(Value::as_str).unwrap_or(""));
                    if section.is_empty() {
                        section = default_section(&db, wid, kind, &reference);
                    }
                    let label = clean(rec.get("label").and_then(Value::as_str).unwrap_or(""), 120);
                    // a note may have been a long play-log note: keep what it held
                    let note = clean(rec.get("note").and_then(Value::as_str).unwrap_or(""), if kind == "note" { LOG_NOTE_MAX } else { 4000 });
                    let sort = rec.get("sort").and_then(Value::as_i64).filter(|s| (0..1_000_000_000).contains(s)).unwrap_or_else(|| next_sort(&db, sid));
                    db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![wid, sid, kind, reference, section, label, note, sort, now_secs()]).map_err(|e| e.to_string())?;
                    restored += 1;
                    count += 1;
                }
                Ok(restored)
            });
            let Ok(restored) = restored else { return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save") };
            let mut v = room_json(&db, cfg, wid, sid).unwrap_or(Value::Null);
            v["restored"] = json!(restored);
            reply(StatusCode::OK, &v)
        }
        Route::Tonight(sid) => {
            let Some(campaign) = campaign_row(&db, wid, sid) else { return not_found() };
            reply(StatusCode::OK, &tonight_json(&db, wid, sid, &campaign))
        }
        Route::Log(sid) => {
            let Some(campaign) = campaign_row(&db, wid, sid) else { return not_found() };
            let line: String = text("text").unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
            if line.is_empty() {
                return detail(StatusCode::BAD_REQUEST, "Write what happened");
            }
            if line.chars().count() > 500 {
                return detail(StatusCode::BAD_REQUEST, "Keep a log line under 500 characters");
            }
            let Some(session) = tonight_session(&db, wid, &campaign) else {
                return detail(StatusCode::BAD_REQUEST, "There is no session to log for yet: start one first");
            };
            // the page sends its own clock (HH:MM); without it the server's UTC time is used
            let at = text("at").filter(|a| a.len() == 5 && a.as_bytes()[2] == b':' && a.bytes().enumerate().all(|(i, b)| i == 2 || b.is_ascii_digit())).map(str::to_string)
                .unwrap_or_else(|| crate::orm::now_stamp().chars().skip(11).take(5).collect());
            let item = match append_log(&db, wid, sid, session, &format!("{at} {line}")) {
                Ok(id) => id,
                Err(e) => return detail(if e.starts_with("The room is full") { StatusCode::BAD_REQUEST } else { StatusCode::INTERNAL_SERVER_ERROR }, &e),
            };
            let mut v = room_json(&db, cfg, wid, sid).unwrap_or(Value::Null);
            v["logged"] = json!(item);
            reply(StatusCode::OK, &v)
        }
        Route::Export(sid) => {
            let Some(room) = room_json(&db, cfg, wid, sid) else { return not_found() };
            let mut md = format!("# {}\n", room["campaign"]["name"].as_str().unwrap_or("Campaign"));
            let mut sections: Vec<(String, Vec<&Value>)> = vec![];
            let items: Vec<Value> = room["items"].as_array().cloned().unwrap_or_default();
            for it in &items {
                let sec = it["section"].as_str().unwrap_or("").to_string();
                match sections.iter_mut().find(|(n, _)| *n == sec) {
                    Some((_, v)) => v.push(it),
                    None => sections.push((sec, vec![it])),
                }
            }
            for (name, list) in sections {
                md.push_str(&format!("\n## {}\n\n", if name.is_empty() { "Pinned" } else { &name }));
                for it in list {
                    let title = md_escape(it["title"].as_str().unwrap_or(""));
                    let url = it["url"].as_str().unwrap_or("");
                    let sub = md_escape(it["subtitle"].as_str().unwrap_or(""));
                    if it["missing"].as_bool().unwrap_or(false) {
                        md.push_str(&format!("- ~~{title}~~ (gone)"));
                    } else {
                        md.push_str(&if url.is_empty() { format!("- **{title}**") } else { format!("- [{title}]({url})") });
                    }
                    if !sub.is_empty() {
                        md.push_str(&format!(" — {sub}"));
                    }
                    md.push('\n');
                    for l in it["note"].as_str().unwrap_or("").lines() {
                        md.push_str(&format!("  > {l}\n"));
                    }
                }
            }
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/markdown; charset=utf-8")
                .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", export_filename(room["campaign"]["name"].as_str().unwrap_or(""))))
                .header(header::CACHE_CONTROL, "private, no-store")
                .body(Body::from(md))
                .unwrap()
        }
        Route::Order(sid) => {
            if campaign_row(&db, wid, sid).is_none() {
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
            // the room as the server has it now: a page that was arranging an older picture of it (another tab or device pinned something, or the
            // summary pinned its note) gets 409 with the current room, not a plain error
            let current: HashSet<i64> = db.prepare("SELECT id FROM session_room_items WHERE game_session_id = ?1 AND world_id = ?2")
                .and_then(|mut st| st.query_map(params![sid, wid], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()))
                .unwrap_or_default();
            if ids.iter().copied().collect::<HashSet<_>>() != current {
                let mut v = json!({"ok": false, "conflict": true, "detail": "The room changed while you were arranging it. It has been reloaded: try again."});
                v["room"] = room_json(&db, cfg, wid, sid).unwrap_or(Value::Null);
                return reply(StatusCode::CONFLICT, &v);
            }
            let saved = in_tx(&db, || {
                let mut st = db.prepare_cached("UPDATE session_room_items SET section = ?1, sort = ?2 WHERE id = ?3 AND game_session_id = ?4 AND world_id = ?5").map_err(|e| e.to_string())?;
                for (n, o) in order.iter().take(MAX_ITEMS as usize).enumerate() {
                    let (Some(id), section) = (o.get("id").and_then(Value::as_i64), clean_section(o.get("section").and_then(Value::as_str).unwrap_or(""))) else { continue };
                    st.execute(params![section, n as i64 + 1, id, sid, wid]).map_err(|e| e.to_string())?;
                }
                Ok(())
            });
            if saved.is_err() {
                return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save");
            }
            ok_room(sid)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;

    #[test]
    fn markdown_is_escaped_and_the_filename_is_plain() {
        assert_eq!(md_escape("Mara [the *gate*] _x_ `y` <b>"), "Mara \\[the \\*gate\\*\\] \\_x\\_ \\`y\\` \\<b>");
        assert_eq!(export_filename("Salt Wars: Act 2!"), "campaign-room-salt-wars-act-2.md");
        assert_eq!(export_filename("日本"), "campaign-room.md");
    }

    #[test]
    fn lookups_read_the_maps_folder_once() {
        let calls = Rc::new(Cell::new(0));
        let seen = calls.clone();
        let lk = Lookups::with_loader(Box::new(move || {
            seen.set(seen.get() + 1);
            let mut m = MapFiles::new();
            m.insert("cave".into(), serde_json::from_value(json!({"name": "The Cave"})).unwrap());
            m
        }));
        assert_eq!(lk.map("cave").and_then(|d| d.get("name")).and_then(Value::as_str), Some("The Cave"));
        assert!(lk.map("cave").is_some());
        assert!(lk.map("nowhere").is_none());
        assert_eq!(calls.get(), 1, "the loader ran once for three lookups");
        assert!(lk.project("doc_x").is_none(), "no config, no project");
    }
}
