//! The Campaign Summary: an AI job that reads everything pinned in a Campaign Room campaign and writes one Markdown note that sums it all up.
//!
//! The job runs on the server, detached from the connection (like a Workbench chat turn, `world_workbench/turn.rs`): `POST` starts it, `GET` follows it, `cancel`
//! stops it, and closing the page does not matter. It is a map-reduce:
//!
//! 1. **Gather.** Every pin of the campaign is read into text (entities with their notes, tags and relations; quests; parties; fights; maps, battle maps and Map Maker
//!    projects by name and description; pages; notes; clips with their transcripts; links by label), in the room's own sections. A pin that cannot be read is skipped
//!    with a note. The summary entity itself is never read back into itself.
//! 2. **Chunks.** The text is cut into chunks sized to the model's real window (`long_io::known_window`, or the page's value) minus the prompt and the answer. Each
//!    chunk is summarised on its own (low temperature, no thinking: the lowest effort, like the Deep read's extracts) and the partial is saved in
//!    `campaign_summary_partials` the moment it is done. A restart, an error or a cancel therefore costs nothing already done: *Continue* reuses the partials.
//! 3. **Merge.** The partials are merged in rounds while they do not fit one final prompt (a hierarchical merge), then the final Campaign Summary is written.
//! 4. **Save.** One entity ("Campaign Summary — <campaign>", kind `note`, GM only, tag `campaign-summary`) is created, or on a re-run the same one is updated
//!    (the previous text is kept in the entity's revision history), and pinned in the room's "Summaries" section once.
//!
//! Routes (GM only): `GET|POST /api/campaign-room/<cid>/summary`, `POST /api/campaign-room/<cid>/summary/cancel`. `<cid>` 0 is the world's first campaign.
//! The partials are never returned by any route.
use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::task::AbortHandle;

use crate::ai::{chars_per_token, split_chunks};
use crate::config::Config;
use crate::direct_interactions as di;
use crate::long_io::est;
use crate::session_room as room;
use crate::writes;

pub const SECTION: &str = "Summaries";
pub const TAG: &str = "campaign-summary";
const DETAILS: [&str; 3] = ["short", "standard", "detailed"];
const MAX_CHUNKS: usize = 150;
const MAX_DOC_CHARS: usize = 24_000;
const MAX_SKIPPED: usize = 40;
const MAX_MERGE_ROUNDS: i64 = 6;
const NO_MODEL: &str = "The AI is not set up: choose a model in Settings first";
/// Part of every partial's key: bump it when the prompts change, so that notes written under older prompts are not reused
const PROMPT_VERSION: &str = "cs3";
const FOOT_MARK: &str = "\n\n---\n_AI-generated";
/// What can be written from the same notes: (key, the note's title). The chunk and merge notes (and their keys) do not depend on the kind, so they are shared.
const KINDS: [(&str, &str); 4] = [("overview", "Campaign Summary"), ("threads", "Open Threads"), ("npcs", "NPC Cheat Sheet"), ("secrets", "Secrets")];

fn kind_title(kind: &str) -> &'static str {
    KINDS.iter().find(|(k, _)| *k == kind).map(|(_, t)| *t).unwrap_or("Campaign Summary")
}

// ── routes ─────────────────────────────────────────────────────────────────────────────────────────────────────────

enum Route {
    Get(i64),
    Start(i64),
    Cancel(i64),
    Estimate(i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/api/campaign-room/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let cid = |s: &str| -> Option<i64> { (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten() };
    match (method.as_str(), parts.as_slice()) {
        ("GET", [c, "summary"]) => Some(Route::Get(cid(c)?)),
        ("POST", [c, "summary"]) => Some(Route::Start(cid(c)?)),
        ("POST", [c, "summary", "cancel"]) => Some(Route::Cancel(cid(c)?)),
        ("GET", [c, "summary", "estimate"]) => Some(Route::Estimate(cid(c)?)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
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

fn clean(s: &str, max: usize) -> String {
    s.trim().chars().take(max).collect()
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse(&method, uri.path())?;
    let body = if method == Method::POST {
        match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
            Ok(b) => b,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    tokio::task::spawn_blocking(move || blocking(&cfg, route, &method, &uri, &headers, &body)).await.ok()
}

fn blocking(cfg: &Config, route: Route, method: &Method, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    let _ = crate::startup::ensure_session_room(&db);
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, now_secs() as u64, None) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    if !di::actor_is_gm(&db, actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "GM access required");
    }
    if !ensure_tables(&db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the summary tables");
    }
    let wid = actor.world_id;
    let cid = match route {
        Route::Get(c) | Route::Start(c) | Route::Cancel(c) | Route::Estimate(c) => if c == 0 { room::default_campaign(&db, wid) } else { c },
    };
    let Some(campaign) = room::campaign_row(&db, wid, cid) else { return detail(StatusCode::NOT_FOUND, "No such campaign in this world") };
    let input: Map<String, Value> = if body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(m)) => m,
            _ => return detail(StatusCode::BAD_REQUEST, "Send a JSON object"),
        }
    };
    match route {
        Route::Get(_) => {
            let run = latest(&db, wid, cid).map(|r| settle(&db, r)).map(|r| view(&db, &r));
            let lang = crate::i18n::chosen_language(headers).unwrap_or("English");
            reply(StatusCode::OK, &json!({"ok": true, "campaign": campaign, "run": run, "language": lang, "details": DETAILS}))
        }
        Route::Cancel(_) => match latest(&db, wid, cid) {
            Some(r) if r.status == "running" => {
                if let Some(h) = registry().lock().ok().and_then(|mut m| m.remove(&key_of(&db, r.id))) {
                    h.abort();
                }
                let _ = db.execute("UPDATE campaign_summary_runs SET status='cancelled', note='', updated_at=?1, finished_at=?1 WHERE id=?2 AND status='running'", params![now_secs(), r.id]);
                let r = latest(&db, wid, cid).unwrap_or(r);
                reply(StatusCode::OK, &json!({"ok": true, "run": view(&db, &r)}))
            }
            Some(r) => reply(StatusCode::OK, &json!({"ok": true, "run": view(&db, &r)})),
            None => detail(StatusCode::NOT_FOUND, "No summary has been started for this campaign"),
        },
        Route::Start(_) => start(cfg, &db, wid, &campaign, &input, headers),
        Route::Estimate(_) => {
            // the dialog's choices come as query parameters
            let mut q = Map::new();
            if let Some(d) = crate::pages::query_param(uri, "detail") { q.insert("detail".into(), json!(d)); }
            if let Some(f) = crate::pages::query_param(uri, "focus") { q.insert("focus".into(), json!(f)); }
            if let Some(m) = crate::pages::query_param(uri, "media") { q.insert("media".into(), json!(m != "0" && m != "false")); }
            if let Some(w) = crate::pages::query_param(uri, "window").and_then(|w| w.trim().parse::<i64>().ok()) { q.insert("window".into(), json!(w)); }
            if let Some(x) = crate::pages::query_param(uri, "exclude") { q.insert("exclude".into(), json!(x.split(',').filter_map(|v| v.trim().parse::<i64>().ok()).collect::<Vec<_>>())); }
            estimate(cfg, &db, wid, &campaign, &q, headers)
        }
    }
}

// ── tables ─────────────────────────────────────────────────────────────────────────────────────────────────────────

/// The three tables (also made at start-up with the room's own)
pub(crate) fn ensure_tables(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS campaign_summary_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            campaign_id INTEGER NOT NULL,
            status TEXT NOT NULL DEFAULT 'running',
            phase TEXT NOT NULL DEFAULT '',
            note TEXT NOT NULL DEFAULT '',
            detail TEXT NOT NULL DEFAULT 'standard',
            focus TEXT NOT NULL DEFAULT '',
            media INTEGER NOT NULL DEFAULT 1,
            lang TEXT NOT NULL DEFAULT '',
            lang_line TEXT NOT NULL DEFAULT '',
            window INTEGER NOT NULL DEFAULT 0,
            total_chunks INTEGER NOT NULL DEFAULT 0,
            done_chunks INTEGER NOT NULL DEFAULT 0,
            reused_chunks INTEGER NOT NULL DEFAULT 0,
            merge_round INTEGER NOT NULL DEFAULT 0,
            merge_done INTEGER NOT NULL DEFAULT 0,
            merge_total INTEGER NOT NULL DEFAULT 0,
            pins INTEGER NOT NULL DEFAULT 0,
            skipped_json TEXT NOT NULL DEFAULT '[]',
            entity_id INTEGER NOT NULL DEFAULT 0,
            error TEXT NOT NULL DEFAULT '',
            resumed_from INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL DEFAULT 0,
            updated_at INTEGER NOT NULL DEFAULT 0,
            finished_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_campaign_summary_runs ON campaign_summary_runs(campaign_id, id);
        CREATE TABLE IF NOT EXISTS campaign_summary_partials (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            campaign_id INTEGER NOT NULL,
            run_id INTEGER NOT NULL DEFAULT 0,
            stage TEXT NOT NULL DEFAULT 'chunk',
            round INTEGER NOT NULL DEFAULT 0,
            idx INTEGER NOT NULL DEFAULT 0,
            key TEXT NOT NULL,
            text TEXT NOT NULL DEFAULT '',
            created_at INTEGER NOT NULL DEFAULT 0,
            UNIQUE (campaign_id, key)
        );
        CREATE TABLE IF NOT EXISTS campaign_summary_links (
            campaign_id INTEGER PRIMARY KEY,
            world_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS campaign_summary_links2 (
            campaign_id INTEGER NOT NULL,
            kind TEXT NOT NULL DEFAULT 'overview',
            world_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL,
            PRIMARY KEY (campaign_id, kind)
        );
        INSERT OR IGNORE INTO campaign_summary_links2 (campaign_id, kind, world_id, entity_id) SELECT campaign_id, 'overview', world_id, entity_id FROM campaign_summary_links;",
    )
    .is_ok()
        && ensure_column(db, "campaign_summary_runs", "kind", "TEXT NOT NULL DEFAULT 'overview'")
        && ensure_column(db, "campaign_summary_runs", "model", "TEXT NOT NULL DEFAULT ''")
        && ensure_column(db, "campaign_summary_runs", "reused_merges", "INTEGER NOT NULL DEFAULT 0")
        && ensure_column(db, "campaign_summary_runs", "unsupported", "INTEGER NOT NULL DEFAULT 0")
        && ensure_column(db, "campaign_summary_runs", "unsupported_json", "TEXT NOT NULL DEFAULT '[]'")
        && ensure_column(db, "campaign_summary_runs", "pin_ids_json", "TEXT NOT NULL DEFAULT '[]'")
        && ensure_column(db, "campaign_summary_runs", "exclude_json", "TEXT NOT NULL DEFAULT '[]'")
        && ensure_column(db, "campaign_summary_runs", "computed_secs", "INTEGER NOT NULL DEFAULT 0")
        && ensure_column(db, "campaign_summary_runs", "computed_steps", "INTEGER NOT NULL DEFAULT 0")
}

/// `ALTER TABLE … ADD COLUMN` once (checked with `PRAGMA table_info`), so that databases made by an older binary get the column and a second call does nothing
pub(crate) fn ensure_column(db: &Connection, table: &str, column: &str, decl: &str) -> bool {
    let has = db.prepare(&format!("PRAGMA table_info({table})")).and_then(|mut st| st.query_map([], |r| r.get::<_, String>(1)).map(|it| it.flatten().any(|c| c == column))).unwrap_or(false);
    has || db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {decl}")).is_ok()
}

/// At start-up: the runs that were going when the server stopped did not finish; their partials stay so that *Continue* can use them
pub(crate) fn sweep(db: &Connection) -> usize {
    db.execute("UPDATE campaign_summary_runs SET status='interrupted', error='The server restarted while the summary was being written. Continue picks up where it stopped.', note='', updated_at=?1, finished_at=?1 WHERE status='running'", params![now_secs()]).unwrap_or(0)
}

// ── the running jobs ───────────────────────────────────────────────────────────────────────────────────────────────

fn registry() -> &'static Mutex<HashMap<(String, i64), AbortHandle>> {
    static R: OnceLock<Mutex<HashMap<(String, i64), AbortHandle>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn key_of(db: &Connection, id: i64) -> (String, i64) {
    (db.path().unwrap_or("").to_string(), id)
}

fn alive(db: &Connection, id: i64) -> bool {
    registry().lock().map(|r| r.get(&key_of(db, id)).is_some_and(|h| !h.is_finished())).unwrap_or(false)
}

struct Run {
    id: i64,
    campaign_id: i64,
    status: String,
    phase: String,
    note: String,
    detail: String,
    focus: String,
    media: bool,
    lang: String,
    lang_line: String,
    window: i64,
    total_chunks: i64,
    done_chunks: i64,
    reused_chunks: i64,
    merge_round: i64,
    merge_done: i64,
    merge_total: i64,
    pins: i64,
    skipped: Vec<String>,
    entity_id: i64,
    error: String,
    created_at: i64,
    updated_at: i64,
    finished_at: i64,
    model: String,
    reused_merges: i64,
    unsupported: i64,
    unsupported_names: Vec<String>,
    computed_secs: i64,
    computed_steps: i64,
    /// the pins (`session_room_items.id`) the GM left out of this run
    exclude: Vec<i64>,
    /// what this run writes: overview, threads, npcs or secrets
    kind: String,
}

const RUN_COLS: &str = "id, campaign_id, status, phase, note, detail, focus, media, lang, lang_line, window, total_chunks, done_chunks, reused_chunks, merge_round, merge_done, merge_total, pins, skipped_json, entity_id, error, created_at, updated_at, finished_at, model, reused_merges, unsupported, unsupported_json, computed_secs, computed_steps, exclude_json, kind";

fn run_from(r: &rusqlite::Row) -> rusqlite::Result<Run> {
    Ok(Run {
        id: r.get(0)?,
        campaign_id: r.get(1)?,
        status: r.get(2)?,
        phase: r.get(3)?,
        note: r.get(4)?,
        detail: r.get(5)?,
        focus: r.get(6)?,
        media: r.get::<_, i64>(7)? != 0,
        lang: r.get(8)?,
        lang_line: r.get(9)?,
        window: r.get(10)?,
        total_chunks: r.get(11)?,
        done_chunks: r.get(12)?,
        reused_chunks: r.get(13)?,
        merge_round: r.get(14)?,
        merge_done: r.get(15)?,
        merge_total: r.get(16)?,
        pins: r.get(17)?,
        skipped: serde_json::from_str::<Vec<String>>(&r.get::<_, String>(18)?).unwrap_or_default(),
        entity_id: r.get(19)?,
        error: r.get(20)?,
        created_at: r.get(21)?,
        updated_at: r.get(22)?,
        finished_at: r.get(23)?,
        model: r.get(24)?,
        reused_merges: r.get(25)?,
        unsupported: r.get(26)?,
        unsupported_names: serde_json::from_str::<Vec<String>>(&r.get::<_, String>(27)?).unwrap_or_default(),
        computed_secs: r.get(28)?,
        computed_steps: r.get(29)?,
        exclude: serde_json::from_str::<Vec<i64>>(&r.get::<_, String>(30)?).unwrap_or_default(),
        kind: r.get(31)?,
    })
}

fn latest(db: &Connection, wid: i64, cid: i64) -> Option<Run> {
    db.query_row(&format!("SELECT {RUN_COLS} FROM campaign_summary_runs WHERE world_id=?1 AND campaign_id=?2 ORDER BY id DESC LIMIT 1"), params![wid, cid], run_from).optional().ok().flatten()
}

/// A run that says "running" but whose task is gone (a restart the start-up sweep has not seen) is over: interrupted
fn settle(db: &Connection, r: Run) -> Run {
    if r.status == "running" && !alive(db, r.id) {
        let _ = db.execute("UPDATE campaign_summary_runs SET status='interrupted', error='The server restarted while the summary was being written. Continue picks up where it stopped.', note='', updated_at=?1, finished_at=?1 WHERE id=?2 AND status='running'", params![now_secs(), r.id]);
        return reload(db, r.id).unwrap_or(r);
    }
    r
}

fn reload(db: &Connection, id: i64) -> Option<Run> {
    db.query_row(&format!("SELECT {RUN_COLS} FROM campaign_summary_runs WHERE id=?1"), params![id], run_from).optional().ok().flatten()
}

/// A deleted campaign leaves nothing of its summary job behind: the running job is stopped, its runs, partials and link are removed.
/// The summary note (an entity) stays: deleting a campaign removes the pins, not the things.
pub(crate) fn forget_campaign(db: &Connection, wid: i64, cid: i64) {
    ensure_tables(db);
    if let Some(r) = latest(db, wid, cid) {
        if r.status == "running" {
            if let Some(h) = registry().lock().ok().and_then(|mut m| m.remove(&key_of(db, r.id))) {
                h.abort();
            }
            let _ = db.execute("UPDATE campaign_summary_runs SET status='cancelled', note='', updated_at=?1, finished_at=?1 WHERE id=?2 AND status='running'", params![now_secs(), r.id]);
        }
    }
    for table in ["campaign_summary_partials", "campaign_summary_runs", "campaign_summary_links", "campaign_summary_links2"] {
        let _ = db.execute(&format!("DELETE FROM {table} WHERE campaign_id=?1"), params![cid]);
    }
}

fn partial_count(db: &Connection, cid: i64) -> i64 {
    db.query_row("SELECT COUNT(*) FROM campaign_summary_partials WHERE campaign_id=?1", params![cid], |r| r.get(0)).unwrap_or(0)
}

/// Seconds left (a rough guess): the steps still to do at the average time of the steps this run computed, plus twice that for the final text.
/// None before the first step has finished, and when the run is not running.
fn eta_of(r: &Run) -> Option<i64> {
    if r.status != "running" || r.computed_steps < 1 {
        return None;
    }
    let avg = r.computed_secs as f64 / r.computed_steps as f64;
    let chunks_left = (r.total_chunks - r.done_chunks).max(0);
    let merges_left = match r.phase.as_str() {
        "writing" | "saving" => 0,
        "merging" => (r.merge_total - r.merge_done).max(0),
        _ if r.total_chunks > 1 => (r.total_chunks + 3) / 4,
        _ => 0,
    };
    let steps = if matches!(r.phase.as_str(), "writing" | "saving") { 0 } else { chunks_left + merges_left };
    Some(((steps as f64 + 2.0) * avg).round() as i64)
}

/// What the page needs: the state, the counts, the result link. Never the partials.
fn view(db: &Connection, r: &Run) -> Value {
    let running = r.status == "running";
    let resumable = matches!(r.status.as_str(), "interrupted" | "error" | "cancelled");
    json!({
        "id": r.id, "campaign_id": r.campaign_id, "status": r.status, "phase": r.phase, "note": r.note, "detail": r.detail, "focus": r.focus, "media": r.media,
        "language": if r.lang.is_empty() { "English" } else { r.lang.as_str() }, "window": r.window,
        "total_chunks": r.total_chunks, "done_chunks": r.done_chunks, "reused_chunks": r.reused_chunks, "reused_merges": r.reused_merges,
        "unsupported": r.unsupported, "unsupported_names": r.unsupported_names, "eta": eta_of(r), "exclude": r.exclude, "kind": r.kind, "kind_title": kind_title(&r.kind),
        "merge_round": r.merge_round, "merge_done": r.merge_done, "merge_total": r.merge_total,
        "pins": r.pins, "skipped": r.skipped, "error": r.error,
        "entity_id": r.entity_id, "entity_url": if r.entity_id > 0 { format!("/entity/{}", r.entity_id) } else { String::new() },
        "created_at": r.created_at, "updated_at": r.updated_at, "finished_at": r.finished_at,
        "elapsed": if running { (now_secs() - r.created_at).max(0) } else { (r.finished_at - r.created_at).max(0) },
        "resumable": resumable, "saved_chunks": if resumable { partial_count(db, r.campaign_id) } else { 0 },
    })
}

// ── gathering what is pinned ───────────────────────────────────────────────────────────────────────────────────────

struct Doc {
    section: String,
    kind: String,
    title: String,
    text: String,
    /// the room's pin (`session_room_items.id`) this was read from
    item_id: i64,
    /// the entity's other names (empty for anything else)
    aliases: String,
    /// the page of the thing (a path of this site, from the room's own lookup; empty when it has none)
    url: String,
}

#[derive(Default)]
struct Gathered {
    docs: Vec<Doc>,
    skipped: Vec<String>,
    pins: usize,
}

fn cap(s: &str, n: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= n { t.to_string() } else { format!("{} […cut]", t.chars().take(n).collect::<String>()) }
}

fn line(label: &str, v: &str) -> String {
    if v.trim().is_empty() { String::new() } else { format!("{label}: {}\n", v.trim()) }
}

fn names_of(db: &Connection, wid: i64, json_ids: &str) -> Vec<String> {
    let ids: Vec<i64> = serde_json::from_str::<Value>(json_ids).ok().and_then(|v| v.as_array().map(|a| a.iter().filter_map(Value::as_i64).collect())).unwrap_or_default();
    ids.into_iter().take(40).filter_map(|id| db.query_row("SELECT name FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get::<_, String>(0)).optional().ok().flatten()).collect()
}

/// SQL condition (on `entities`) that leaves out the Campaign Summary notes. It matches `lore, campaign-summary` and `lore,campaign-summary`.
/// Workbench search, the agent's corpus and the evidence corpus use it: AI output must not become AI input.
pub(crate) const NOT_SUMMARY_SQL: &str = "(',' || replace(lower(COALESCE(tags,'')), ', ', ',') || ',') NOT LIKE '%,campaign-summary,%'";

pub(crate) fn is_summary_tag(tags: &str) -> bool {
    tags.split(',').any(|t| t.trim().eq_ignore_ascii_case(TAG))
}

/// The text of one pin, or None when it cannot be read
fn read_pin(db: &Connection, lk: &room::Lookups, wid: i64, it: &room::Item, media: bool, ent_media: &HashMap<i64, String>, resolved: &Value) -> Option<String> {
    let id = it.reference.parse::<i64>().unwrap_or(0);
    let mut out = String::new();
    match it.kind.as_str() {
        "entity" => {
            let (kind, subtype, tags, aliases, summary, body, persona, visible) = db.query_row(
                "SELECT kind, COALESCE(subtype,''), COALESCE(tags,''), COALESCE(aliases,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(roleplay_personality,''), COALESCE(visible_to_players,1) FROM entities WHERE id=?1 AND world_id=?2",
                params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, i64>(7)?))).optional().ok()??;
            out.push_str(&line("Kind", &if subtype.is_empty() { kind } else { format!("{kind} ({subtype})") }));
            out.push_str(&line("Visibility", if visible == 0 { "GM only" } else { "visible to players" }));
            out.push_str(&line("Tags", &tags));
            out.push_str(&line("Also called", &aliases));
            out.push_str(&line("Summary", &summary));
            if !body.trim().is_empty() {
                out.push_str(&format!("Body:\n{}\n", cap(&body, MAX_DOC_CHARS)));
            }
            out.push_str(&line("Personality", &cap(&persona, 1500)));
            if let Ok(mut st) = db.prepare("SELECT content, COALESCE(visible_to_players,1) FROM entity_notes WHERE entity_id=?1 ORDER BY id LIMIT 30") {
                for (c, vis) in st.query_map(params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
                    out.push_str(&format!("Note{}: {}\n", if vis == 0 { " (GM only)" } else { "" }, cap(&c, 2000)));
                }
            }
            if let Ok(mut st) = db.prepare("SELECT r.relation, e.name, 1 FROM entity_relations r JOIN entities e ON e.id=r.target_id WHERE r.source_id=?1 AND r.world_id=?2 UNION ALL SELECT r.relation, e.name, 0 FROM entity_relations r JOIN entities e ON e.id=r.source_id WHERE r.target_id=?1 AND r.world_id=?2 LIMIT 30") {
                let rels: Vec<String> = st.query_map(params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))
                    .map(|it| it.flatten().map(|(rel, n, out)| if out == 1 { format!("{rel} → {n}") } else { format!("{n} → {rel} (this)") }).collect()).unwrap_or_default();
                if !rels.is_empty() {
                    out.push_str(&format!("Relations: {}\n", rels.join("; ")));
                }
            }
            if media {
                if let Some(m) = ent_media.get(&id) {
                    out.push_str(&format!("{}\n", cap(m, 6000)));
                }
            }
        }
        "quest" => {
            let (status, category, summary, body) = db.query_row("SELECT COALESCE(status,''), COALESCE(category,''), COALESCE(summary,''), COALESCE(body,'') FROM quests WHERE id=?1 AND world_id=?2", params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).optional().ok()??;
            out.push_str(&line("Status", &status));
            out.push_str(&line("Category", &category));
            out.push_str(&line("Summary", &summary));
            if !body.trim().is_empty() {
                out.push_str(&format!("Body:\n{}\n", cap(&body, MAX_DOC_CHARS)));
            }
        }
        "party" => {
            let (members, pcs, goals, notes) = db.query_row("SELECT COALESCE(member_entity_ids_json,'[]'), COALESCE(member_pc_ids_json,'[]'), COALESCE(goals,''), COALESCE(notes,'') FROM parties WHERE id=?1 AND world_id=?2", params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).optional().ok()??;
            let mut names = names_of(db, wid, &members);
            names.extend(names_of(db, wid, &pcs));
            out.push_str(&line("Members", &names.join(", ")));
            out.push_str(&line("Goals", &cap(&goals, 4000)));
            out.push_str(&line("Notes", &cap(&notes, 6000)));
        }
        "fight" => {
            let (round, combatants, finished, log) = db.query_row("SELECT COALESCE(round_num,0), COALESCE(combatants_json,'[]'), COALESCE(finished_at,''), COALESCE(log_json,'[]') FROM combat_sessions WHERE id=?1 AND world_id=?2", params![id, wid],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))).optional().ok()??;
            let names: Vec<String> = serde_json::from_str::<Value>(&combatants).ok().and_then(|v| v.as_array().map(|a| a.iter().filter_map(|c| c.get("name").and_then(Value::as_str).map(str::to_string)).take(40).collect())).unwrap_or_default();
            out.push_str(&line("Combatants", &names.join(", ")));
            out.push_str(&line("Round", &if round > 0 { round.to_string() } else { String::new() }));
            out.push_str(&line("State", if finished.is_empty() { "not finished" } else { "finished" }));
            let entries: Vec<String> = serde_json::from_str::<Value>(&log).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().rev().take(8).filter_map(|e| match e {
                Value::String(s) => Some(s.clone()),
                o => ["text", "message", "msg"].iter().find_map(|k| o.get(*k).and_then(Value::as_str).map(str::to_string)),
            }).collect();
            if !entries.is_empty() {
                out.push_str(&format!("Latest log lines: {}\n", entries.into_iter().rev().collect::<Vec<_>>().join(" | ")));
            }
        }
        "page" | "audio" | "video" => {
            let table = match it.kind.as_str() { "page" => "page_docs", "audio" => "audio_clips", _ => "video_clips" };
            let (desc, url) = db.query_row(&format!("SELECT COALESCE(description,''), COALESCE(file_url,'') FROM {table} WHERE id=?1 AND world_id=?2"), params![id, wid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok()??;
            out.push_str(&line("Description", &desc));
            if media {
                if it.kind != "page" {
                    let transcript: String = db.query_row(&format!("SELECT COALESCE(transcript,'') FROM {table} WHERE id=?1 AND world_id=?2"), params![id, wid], |r| r.get(0)).unwrap_or_default();
                    if !transcript.trim().is_empty() {
                        out.push_str(&format!("Transcript:\n{}\n", cap(&transcript, MAX_DOC_CHARS)));
                    }
                }
                if let Some(t) = crate::world_workbench::media_cached(db, wid, &url) {
                    out.push_str(&format!("Read from the file:\n{}\n", cap(&t, 6000)));
                }
            }
        }
        "schematic" => {
            let (desc, folder) = db.query_row("SELECT COALESCE(description,''), COALESCE(folder,'') FROM schematics WHERE slug=?1 AND world_id=?2", params![it.reference, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok()??;
            out.push_str("A battle map.\n");
            out.push_str(&line("Description", &desc));
            out.push_str(&line("Folder", &folder));
        }
        "map" => {
            let d = lk.map(&it.reference)?;
            out.push_str("A map.\n");
            for k in ["description", "notes", "summary"] {
                if let Some(t) = d.get(k).and_then(Value::as_str) {
                    out.push_str(&line(k, &cap(t, 3000)));
                }
            }
        }
        "project" => {
            let m = lk.project(&it.reference)?;
            out.push_str("A Map Maker project.\n");
            for k in ["description", "notes", "summary"] {
                if let Some(t) = m.get(k).and_then(Value::as_str) {
                    out.push_str(&line(k, &cap(t, 3000)));
                }
            }
        }
        "note" => {}
        "link" => out.push_str("A link (only its label is known).\n"),
        _ => return None,
    }
    if resolved.get("missing").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    if it.kind == "note" && !it.note.trim().is_empty() {
        out.push_str(&format!("{}\n", cap(&it.note, MAX_DOC_CHARS)));
    } else if !it.note.trim().is_empty() {
        out.push_str(&line("GM's note on this pin", &cap(&it.note, 2000)));
    }
    Some(out)
}

/// The pins in the order the page shows them: sections in the order they first appear, the pins of a section in their sort order (stable).
/// The summary reads them like this so that a chunk is about one kind of thing and a new pin does not shuffle the sections.
fn drawn_order(items: Vec<room::Item>) -> Vec<room::Item> {
    let mut sections: Vec<String> = vec![];
    for it in &items {
        if !sections.contains(&it.section) {
            sections.push(it.section.clone());
        }
    }
    let mut out = Vec::with_capacity(items.len());
    for s in &sections {
        out.extend(items.iter().filter(|i| &i.section == s).cloned());
    }
    out
}

fn gather(db: &Connection, cfg: &Config, wid: i64, cid: i64, media: bool, exclude: &HashSet<i64>) -> Gathered {
    let slug: String = db.query_row("SELECT slug FROM worlds WHERE id=?1", [wid], |r| r.get(0)).unwrap_or_default();
    let items = drawn_order(room::items_of(db, cid));
    let mut g = Gathered { pins: items.len(), ..Default::default() };
    let lookups = room::Lookups::new(db, cfg, wid);
    let ent_media = if media && items.iter().any(|i| i.kind == "entity") { crate::world_workbench::media_texts(db, wid) } else { HashMap::new() };
    for it in &items {
        let resolved = room::resolve(db, &lookups, wid, &slug, it);
        let title = resolved.get("title").and_then(Value::as_str).unwrap_or("").to_string();
        // pins the GM left out of this run
        if exclude.contains(&it.id) {
            g.pins -= 1;
            if g.skipped.len() < MAX_SKIPPED {
                g.skipped.push(format!("{} “{}” was left out by you", it.kind, if title.is_empty() { it.reference.clone() } else { title }));
            }
            continue;
        }
        // the summary of this very campaign is not read back into itself
        let mut aliases = String::new();
        if it.kind == "entity" {
            let (tags, al): (String, String) = db.query_row("SELECT COALESCE(tags,''), COALESCE(aliases,'') FROM entities WHERE id=?1 AND world_id=?2", params![it.reference.parse::<i64>().unwrap_or(0), wid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
            aliases = al;
            if is_summary_tag(&tags) {
                g.pins -= 1;
                continue;
            }
        }
        match read_pin(db, &lookups, wid, it, media, &ent_media, &resolved) {
            Some(text) => g.docs.push(Doc { section: if it.section.is_empty() { "Pinned".into() } else { it.section.clone() }, kind: it.kind.clone(), title, text, item_id: it.id, aliases, url: resolved.get("url").and_then(Value::as_str).unwrap_or("").to_string() }),
            None => {
                if g.skipped.len() < MAX_SKIPPED {
                    g.skipped.push(format!("{} “{}” could not be read (it is gone or unreadable)", it.kind, if title.is_empty() { it.reference.clone() } else { title }));
                }
            }
        }
    }
    g
}

// ── sizing ─────────────────────────────────────────────────────────────────────────────────────────────────────────

struct Budgets {
    chunk_in: i64,
    chunk_out: i64,
    merge_in: i64,
    merge_out: i64,
    final_in: i64,
    final_out: i64,
}

/// The most a chunk (or a merge round) reads, whatever the window: small models lose names in very long prompts ("lost in the middle"), and the same
/// text costs about the same to process in more, shorter requests. Not tested with a real model.
const MAX_CHUNK_IN: i64 = 16_384;

/// How long a note may be compared with the text it summarises: 1/12 (short), 1/8 (standard), 1/5 (detailed)
fn note_ratio(detail: &str) -> (i64, i64) {
    match detail { "short" => (1, 12), "detailed" => (1, 5), _ => (1, 8) }
}

/// Token budgets for a window: what a chunk may hold, what its summary may take, what a merge round may read, and what the final prompt and answer get.
/// 12 % of the window stays free (estimates are rough), the prompts' own text is counted, and the answers are capped to a share of the window.
/// A chunk holds at most `MAX_CHUNK_IN` tokens, and its note may grow with it (in proportion to the detail level) up to a sixth of the window.
fn budgets(window: i64, detail: &str, sys_chunk: i64, sys_merge: i64, sys_final: i64) -> Budgets {
    let w = window.max(2048);
    let usable = w * 88 / 100;
    let base_chunk = match detail { "short" => 400, "detailed" => 1200, _ => 700 };
    let base_final = match detail { "short" => 1000, "detailed" => 4000, _ => 2200 };
    let (num, den) = note_ratio(detail);
    let first_in = (usable - sys_chunk - base_chunk.min(w / 6).max(250) - 120).clamp(400, MAX_CHUNK_IN);
    let chunk_out = (first_in * num / den).max(base_chunk).min(w / 6).max(250);
    let final_out = base_final.min(w / 3).max(500);
    Budgets {
        chunk_in: (usable - sys_chunk - chunk_out - 120).clamp(400, MAX_CHUNK_IN),
        chunk_out,
        merge_in: (usable - sys_merge - chunk_out - 120).clamp(400, MAX_CHUNK_IN),
        merge_out: chunk_out,
        final_in: (usable - sys_final - final_out - 120).max(400),
        final_out,
    }
}

fn render(d: &Doc, part: Option<(usize, usize)>) -> String {
    let p = part.map(|(k, m)| format!(" — part {k} of {m}")).unwrap_or_default();
    format!("### {} [{}] — section: {}{}\n{}", d.title, d.kind, d.section, p, d.text.trim_end())
}

/// The documents packed into chunks of at most `budget` tokens, in the room's order; a document too big for one chunk is split into parts of its own.
/// A new section starts a new chunk when the current one is already more than half full: a change in one section then leaves the chunks of the sections
/// before it as they were, and a chunk is mostly one kind of thing.
fn pack(docs: &[Doc], budget: i64) -> Vec<String> {
    let mut chunks: Vec<String> = vec![];
    let (mut cur, mut used) = (String::new(), 0i64);
    let mut last_section: Option<&str> = None;
    let push = |text: String, t: i64, chunks: &mut Vec<String>, cur: &mut String, used: &mut i64, new_section: bool| {
        if !cur.is_empty() && (*used + t > budget || (new_section && *used > budget / 2)) {
            chunks.push(std::mem::take(cur));
            *used = 0;
        }
        if !cur.is_empty() {
            cur.push_str("\n\n");
        }
        cur.push_str(&text);
        *used += t + 2;
    };
    for d in docs {
        let new_section = last_section.is_some_and(|s| s != d.section);
        last_section = Some(&d.section);
        let whole = render(d, None);
        let t = est(&whole);
        if t <= budget {
            push(whole, t, &mut chunks, &mut cur, &mut used, new_section);
            continue;
        }
        // too big for one chunk: parts, each with its own header so the model knows what it is reading
        let head = est(&render(&Doc { section: d.section.clone(), kind: d.kind.clone(), title: d.title.clone(), text: String::new(), item_id: 0, aliases: String::new(), url: String::new() }, Some((99, 99)))) + 8;
        let size = (((budget - head).max(200)) * chars_per_token(&d.text)) as usize;
        let parts = split_chunks(&d.text, size);
        let m = parts.len();
        for (k, p) in parts.into_iter().enumerate() {
            let r = render(&Doc { section: d.section.clone(), kind: d.kind.clone(), title: d.title.clone(), text: p, item_id: 0, aliases: String::new(), url: String::new() }, Some((k + 1, m)));
            let t = est(&r);
            push(r, t, &mut chunks, &mut cur, &mut used, new_section && k == 0);
        }
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

/// Indices of `texts` grouped greedily so that each group's tokens fit `budget` (a text bigger than the budget forms a group of its own)
fn group_by_budget(texts: &[String], budget: i64) -> Vec<Vec<usize>> {
    let mut groups: Vec<Vec<usize>> = vec![];
    let (mut cur, mut used) = (Vec::<usize>::new(), 0i64);
    for (i, t) in texts.iter().enumerate() {
        let n = est(t) + 12;
        if !cur.is_empty() && used + n > budget {
            groups.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push(i);
        used += n;
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

fn trim_to_tokens(s: &str, tokens: i64) -> String {
    let chars = (tokens.max(50) * chars_per_token(s)) as usize;
    if s.chars().count() <= chars { s.to_string() } else { format!("{} […cut]", s.chars().take(chars).collect::<String>()) }
}

fn sha(parts: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p.as_bytes());
        h.update([0x1f]);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

// ── prompts ────────────────────────────────────────────────────────────────────────────────────────────────────────

const RULES: &str = "Use ONLY what is written in the text you are given. Never invent facts, names, places, dates or connections between things; when something is not stated, say it is unknown or unclear. Keep every name exactly as written. Name the pinned thing a fact comes from in bold, like **Iron Guild**. Mark anything that is GM only as (GM-only).";

fn focus_line(focus: &str) -> String {
    if focus.trim().is_empty() { String::new() } else { format!("\nThe GM asks you to pay special attention to: {}\n(This is a priority, not a licence to invent: the rules above still hold.)", focus.trim()) }
}

/// `Title [kind]` of every document in a rendered chunk, from its `### ` headers (a document cut into parts is listed once)
fn chunk_names(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in text.lines() {
        if let Some(h) = l.strip_prefix("### ") {
            let name = h.split(" — section: ").next().unwrap_or(h).trim().to_string();
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
    }
    out
}

/// The `**bold**` names a set of notes mentions (2-80 characters)
fn bold_names(notes: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for (i, part) in notes.split("**").enumerate() {
        let t = part.trim();
        if i % 2 == 1 && (2..=80).contains(&t.chars().count()) && !t.contains('\n') && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// At most 80 names (and 2,400 characters) as one line; the rest is counted ("and N more")
fn names_line(names: &[String]) -> String {
    let (mut out, mut shown) = (String::new(), 0usize);
    for n in names.iter().take(80) {
        let n: String = n.chars().take(80).collect();
        if out.len() + n.len() + 2 > 2400 {
            break;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&n);
        shown += 1;
    }
    if shown < names.len() {
        out.push_str(&format!(" and {} more", names.len() - shown));
    }
    out
}

fn chunk_system(n: usize, i: usize, p: &Params, words: i64, names: &[String]) -> String {
    let keep = if names.is_empty() { String::new() } else { format!("\nNAMES IN THIS PART (keep each one exactly, with its [kind]): {}", names_line(names)) };
    format!("You are helping a game master (GM) write a Campaign Summary. Below is PART {i} OF {n} of everything pinned in the campaign's Campaign Room, organised by section. Write compact working notes on THIS PART ONLY, as Markdown bullets grouped under the section names, with no introduction. Keep: who or what each thing is; people, factions and how they relate; places and where things are; quests with their status and open threads; recent events; secrets and GM-only matters; contradictions and open questions.\n\nRULES: {RULES}\nAbout {words} words at most.{keep}{}{}", focus_line(&p.focus), p.lang_line)
}

fn merge_system(round: i64, from: usize, to: usize, total: usize, p: &Params, words: i64, names: &[String]) -> String {
    let keep = if names.is_empty() { String::new() } else { format!("\nNAMES TO KEEP (each one must appear in the merged notes): {}", names_line(names)) };
    format!("You are helping a game master (GM) write a Campaign Summary. MERGE ROUND {round}: below are working notes written from parts {from} to {to} of {total} of the campaign. Merge them into ONE set of notes in the same shape (Markdown bullets under section names): remove duplicates, join what belongs together, keep every name, fact, open thread, secret and open question, and add nothing new. If you must shorten, shorten descriptions, never drop a name.\n\nRULES: {RULES}\nAbout {words} words at most.{keep}{}{}", focus_line(&p.focus), p.lang_line)
}

fn final_system(p: &Params, campaign: &str, words: i64) -> String {
    let size = match p.detail.as_str() {
        "short" => "SHORT: only the essentials, a few bullets per heading",
        "detailed" => "DETAILED: thorough, with every named person, place, faction and thread that the notes mention",
        _ => "STANDARD: a clear working summary",
    };
    // what to write: one block per kind, each with its own headings; every one starts "You are writing the CAMPAIGN SUMMARY" (the mock Studio of the tests looks for it)
    let (what, shape) = match p.kind.as_str() {
        "threads" => (" (open threads)", "Write clean Markdown that starts directly with the first heading (no title line, no introduction) and uses exactly these second-level headings in this order: ## Active quests (a table: quest, status, next step, who is involved), ## Open threads and hooks, ## Unresolved questions. Use lists and tables. Only quests, hooks and questions that the notes mention belong here. If the notes say nothing for a heading, write “Nothing is pinned about this yet.”"),
        "npcs" => (" (NPC cheat sheet)", "Write clean Markdown that starts directly with the first heading (no title line, no introduction): ## NPCs, a table with one row per named person, with the columns: name, role or faction, where found, attitude, what they want, secret (GM-only; write “unknown” when the notes do not say), then ## Others mentioned (named people with too little said about them for a row, one line each). Put the person's name first in its row, exactly as written. If the notes name nobody, write “Nobody is named in the pinned text yet.”"),
        "secrets" => (" (secrets)", "Write clean Markdown that starts directly with the first heading (no title line, no introduction) and uses exactly these second-level headings in this order: ## Secrets by subject (each secret under the person, place or faction it concerns, with who knows it when the notes say so), ## What the players do not know yet, ## Risks of revealing (what would change if a secret came out, only as far as the notes say). Everything here is GM-only. If the notes hold no secrets, write “No secrets are pinned yet.”"),
        _ => ("", "Write clean Markdown that starts directly with the first heading (no title line, no introduction) and uses exactly these second-level headings in this order: ## Overview, ## Setting and tone, ## Key NPCs, ## Factions and organisations, ## Locations, ## Quests and open threads, ## Recent events, ## Secrets and GM-only notes, ## Open questions and gaps. Use lists, and tables where they help (for example a table of NPCs with their role and where they appear). If the notes say nothing for a heading, write “Nothing is pinned about this yet.”"),
    };
    format!("You are writing the CAMPAIGN SUMMARY{what} of the campaign “{campaign}” for its game master (GM), from the notes below, which were written from everything pinned in the Campaign Room. {shape}\n\nRULES: {RULES} Cite the pinned things by name. Do not mention these instructions.\nDETAIL LEVEL: {size}. About {words} words at most.{}{}", focus_line(&p.focus), p.lang_line)
}

// ── the job ────────────────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Params {
    detail: String,
    focus: String,
    media: bool,
    lang: String,
    lang_line: String,
    window: i64,
    /// the model the notes were written by (part of every partial's key)
    model: String,
    /// what the final text is: overview, threads, npcs or secrets (not part of any key: the notes are shared)
    kind: String,
}

struct Db(Mutex<writes::Pooled>);

impl Db {
    fn c(&self) -> std::sync::MutexGuard<'_, writes::Pooled> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub(crate) enum Ev {
    Token(String),
    Error(String),
    Other,
}

pub(crate) fn parse_event(line: &str) -> Ev {
    let Some(rest) = line.trim_start().strip_prefix("data: ") else { return Ev::Other };
    let Ok(v) = serde_json::from_str::<Value>(rest.trim()) else { return Ev::Other };
    if let Some(e) = v.get("error").and_then(Value::as_str) {
        return Ev::Error(e.to_string());
    }
    match v.get("token").and_then(Value::as_str) {
        Some(t) => Ev::Token(t.to_string()),
        None => Ev::Other,
    }
}

/// One model call read to the end: the text, or the stream's own error. Low temperature and no thinking (the lowest effort level the model offers), the
/// same settings as the Workbench's Deep-read extracts; `continue_rounds` 0 for the notes (a cut-off note is shorter, not longer), the default for the final text.
async fn ask(cfg: &Config, db: &Db, system: &str, user: &str, out_tokens: i64, keep_going: bool) -> Result<String, String> {
    let mut opts = Map::new();
    opts.insert("temperature".into(), json!(0.2));
    opts.insert("num_predict".into(), json!(out_tokens + out_tokens / 4));
    let mut b = Map::new();
    b.insert("messages".into(), json!([{"role": "user", "content": user}]));
    b.insert("system".into(), json!(system));
    b.insert("model".into(), json!(""));
    b.insert("surface".into(), json!("chat"));
    b.insert("think".into(), json!(false));
    b.insert("effort".into(), json!(""));
    b.insert("preserve_thinking".into(), json!(false));
    b.insert("options".into(), Value::Object(opts));
    if !keep_going {
        b.insert("continue_rounds".into(), json!(0));
    }
    let mut rx = crate::ai::turn_stream(cfg, &db.c(), &b).ok_or_else(|| NO_MODEL.to_string())?;
    let (mut out, mut error) = (String::new(), String::new());
    while let Some(line) = rx.recv().await {
        match parse_event(&line) {
            Ev::Token(t) => out.push_str(&t),
            Ev::Error(e) => error = e,
            Ev::Other => {}
        }
    }
    if !error.is_empty() {
        return Err(error);
    }
    // the leak guard: a reasoning block the server failed to split off never becomes part of a note or of the summary
    let text = crate::ai::strip_leaked_reasoning_logged(&out, "the model", "a campaign summary step");
    let text = unfence(text.trim());
    if text.is_empty() { Err("The model sent back an empty answer".into()) } else { Ok(text) }
}

/// A whole answer wrapped in one ```markdown fence is the answer without it
pub(crate) fn unfence(t: &str) -> String {
    let t = t.trim();
    if let Some(rest) = t.strip_prefix("```") {
        if let Some(nl) = rest.find('\n') {
            let (lang, inner) = rest.split_at(nl);
            if lang.trim().is_empty() || lang.trim().eq_ignore_ascii_case("markdown") || lang.trim().eq_ignore_ascii_case("md") {
                if let Some(body) = inner.trim().strip_suffix("```") {
                    return body.trim().to_string();
                }
            }
        }
    }
    t.to_string()
}

/// Progress written to the run's row; false when the run is no longer running (cancelled), so the job stops
fn step(db: &Db, run: i64, sets: &str, args: &[&dyn rusqlite::ToSql]) -> bool {
    let sql = format!("UPDATE campaign_summary_runs SET {sets}, updated_at=?{} WHERE id=?{} AND status='running'", args.len() + 1, args.len() + 2);
    let now = now_secs();
    let mut all: Vec<&dyn rusqlite::ToSql> = args.to_vec();
    all.push(&now);
    all.push(&run);
    db.c().execute(&sql, all.as_slice()).map(|n| n > 0).unwrap_or(false)
}

fn saved_partial(db: &Db, cid: i64, key: &str) -> Option<String> {
    db.c().query_row("SELECT text FROM campaign_summary_partials WHERE campaign_id=?1 AND key=?2", params![cid, key], |r| r.get(0)).optional().ok().flatten()
}

fn save_partial(db: &Db, wid: i64, cid: i64, run: i64, stage: &str, round: i64, idx: usize, key: &str, text: &str) {
    let _ = db.c().execute("INSERT OR REPLACE INTO campaign_summary_partials (world_id, campaign_id, run_id, stage, round, idx, key, text, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        params![wid, cid, run, stage, round, idx as i64, key, text, now_secs()]);
}

fn words_for(tokens: i64) -> i64 {
    (tokens * 3 / 4 * 8 / 10).max(80)
}

async fn run_job(cfg: Config, wid: i64, cid: i64, run: i64, name: String, p: Params, g: Gathered) {
    let Some(conn) = writes::open(&cfg) else { return };
    let db = Db(Mutex::new(conn));
    let mut used: HashSet<String> = HashSet::new();
    let result = job_body(&cfg, &db, wid, cid, run, &name, &p, &g, &mut used).await;
    let now = now_secs();
    match result {
        Ok(entity) => {
            let changed = db.c().execute("UPDATE campaign_summary_runs SET status='done', phase='done', note='', entity_id=?1, updated_at=?2, finished_at=?2 WHERE id=?3 AND status='running'", params![entity, now, run]).unwrap_or(0);
            // the notes stay for the next run; the ones this run did not use (an older text, other choices) are deleted
            if changed > 0 {
                prune_partials(&db.c(), cid, &used);
            }
        }
        Err(e) if e == "gone" => {}
        Err(e) => {
            let _ = db.c().execute("UPDATE campaign_summary_runs SET status='error', note='', error=?1, updated_at=?2, finished_at=?2 WHERE id=?3 AND status='running'", params![clean(&e, 600), now, run]);
        }
    }
    let key = key_of(&db.c(), run);
    if let Ok(mut r) = registry().lock() {
        r.remove(&key);
    }
}

/// Deletes the saved notes of a campaign whose key was not used by the run that has just finished
fn prune_partials(db: &Connection, cid: i64, used: &HashSet<String>) {
    let _ = db.execute_batch("CREATE TEMP TABLE IF NOT EXISTS cs_used (key TEXT PRIMARY KEY); DELETE FROM cs_used;");
    if let Ok(mut st) = db.prepare("INSERT OR IGNORE INTO cs_used (key) VALUES (?1)") {
        for k in used {
            let _ = st.execute([k]);
        }
    }
    let _ = db.execute("DELETE FROM campaign_summary_partials WHERE campaign_id=?1 AND key NOT IN (SELECT key FROM cs_used)", params![cid]);
    let _ = db.execute_batch("DELETE FROM cs_used");
}

/// The key a chunk's note is saved and found under: the text, the model, the prompt version and every choice that changes the note
fn chunk_key(p: &Params, text: &str) -> String {
    sha(&["chunk", PROMPT_VERSION, &p.model, &p.detail, &p.focus, &p.lang_line, text])
}

/// The budgets for the model's window and the documents packed into chunks (the same for the estimate and for the job)
/// How far long texts are shortened, one step at a time, before a room that needs more than `MAX_CHUNKS` parts is refused: characters per document
const CAP_STEPS: [usize; 3] = [12_000, 6_000, 3_000];

/// The documents packed into at most `max_chunks` chunks. When they do not fit, every document's text is shortened (12,000, 6,000, then 3,000 characters)
/// until they do; nothing is ever dropped by position. Returns the chunks and the cap that was needed (None = no text was cut). None when even 3,000
/// characters each do not fit.
fn fit_to_chunks(docs: &[Doc], budget: i64, max_chunks: usize) -> Option<(Vec<String>, Option<usize>)> {
    let chunks = pack(docs, budget);
    if chunks.len() <= max_chunks {
        return Some((chunks, None));
    }
    for cap_chars in CAP_STEPS {
        let short: Vec<Doc> = docs.iter().map(|d| Doc { section: d.section.clone(), kind: d.kind.clone(), title: d.title.clone(), text: if d.text.chars().count() > cap_chars { cap(&d.text, cap_chars) } else { d.text.clone() }, item_id: d.item_id, aliases: d.aliases.clone(), url: d.url.clone() }).collect();
        let chunks = pack(&short, budget);
        if chunks.len() <= max_chunks {
            return Some((chunks, Some(cap_chars)));
        }
    }
    None
}

/// What `plan_of` decided
struct Plan {
    b: Budgets,
    chunks: Vec<String>,
    /// the cap on a document's characters that was needed (None = none)
    shortened_to: Option<usize>,
    /// even the smallest cap does not fit: the room is too big for one run
    too_big: bool,
}

fn plan_of(p: &Params, name: &str, docs: &[Doc]) -> Plan {
    let window = p.window.max(2048);
    let w_chunk = words_for(window / 6);
    // room for the list of names the prompts carry (up to 80 names): a share of a small window, at most 700 tokens
    let names_room = (window / 12).min(700);
    let sys_c = est(&chunk_system(99, 99, p, w_chunk, &[])) + 20 + names_room;
    let sys_m = est(&merge_system(9, 99, 99, 99, p, w_chunk, &[])) + 20 + names_room;
    let sys_f = est(&final_system(p, name, 2000)) + 20;
    let b = budgets(window, &p.detail, sys_c, sys_m, sys_f);
    match fit_to_chunks(docs, b.chunk_in, MAX_CHUNKS) {
        Some((chunks, shortened_to)) => Plan { b, chunks, shortened_to, too_big: false },
        None => {
            let short: Vec<Doc> = docs.iter().map(|d| Doc { section: d.section.clone(), kind: d.kind.clone(), title: d.title.clone(), text: cap(&d.text, 3_000), item_id: d.item_id, aliases: String::new(), url: String::new() }).collect();
            let chunks = pack(&short, b.chunk_in);
            Plan { b, chunks, shortened_to: Some(3_000), too_big: true }
        }
    }
}

async fn job_body(cfg: &Config, db: &Db, wid: i64, cid: i64, run: i64, name: &str, p: &Params, g: &Gathered, used: &mut HashSet<String>) -> Result<i64, String> {
    let gone = || "gone".to_string();
    let window = p.window.max(2048);
    let Plan { b, chunks, shortened_to, too_big } = plan_of(p, name, &g.docs);
    if too_big {
        return Err("This campaign is too big for one summary: leave out some pins (the estimate lists the biggest)".into());
    }
    let w_note = words_for(b.chunk_out);
    let w_final = words_for(b.final_out);
    let mut skipped = g.skipped.clone();
    if let Some(c) = shortened_to {
        skipped.push(format!("Long texts were shortened to {c} characters each so that the whole room fits one run."));
    }
    let n = chunks.len();
    let skipped_json = serde_json::to_string(&skipped).unwrap_or_else(|_| "[]".into());
    if !step(db, run, "total_chunks=?1, skipped_json=?2, pins=?3, window=?4, phase='reading', note='Reading the pinned things…'", &[&(n as i64), &skipped_json, &(g.pins as i64), &window]) {
        return Err(gone());
    }
    // 1. each chunk on its own; a partial that already exists for this very text and these choices is reused
    let mut partials: Vec<String> = Vec::with_capacity(n);
    let (mut done, mut reused) = (0i64, 0i64);
    for (i, text) in chunks.iter().enumerate() {
        let key = chunk_key(p, text);
        used.insert(key.clone());
        if let Some(t) = saved_partial(db, cid, &key) {
            partials.push(t);
            reused += 1;
        } else {
            if !step(db, run, "phase='reading', note=?1", &[&format!("Reading part {} of {n}…", i + 1)]) {
                return Err(gone());
            }
            // a small chunk is not asked for a long note
            let (num, den) = note_ratio(&p.detail);
            let out = (est(text) * num / den).max(250).min(b.chunk_out);
            let sys = chunk_system(n, i + 1, p, words_for(out), &chunk_names(text));
            let began = std::time::Instant::now();
            let t = ask(cfg, db, &sys, text, out, false).await.map_err(|e| format!("Part {} of {n}: {e}", i + 1))?;
            save_partial(db, wid, cid, run, "chunk", 0, i, &key, &t);
            if !step(db, run, "computed_secs=computed_secs+?1, computed_steps=computed_steps+1", &[&(began.elapsed().as_secs() as i64)]) {
                return Err(gone());
            }
            partials.push(t);
        }
        done += 1;
        if !step(db, run, "done_chunks=?1, reused_chunks=?2", &[&done, &reused]) {
            return Err(gone());
        }
    }
    // the names behind each set of notes (the documents of its chunks), for the merge prompts
    let mut behind: Vec<Vec<String>> = chunks.iter().map(|c| chunk_names(c)).collect();
    // the pinned things by name, for the final text to cite (kept to a small share of the final prompt)
    let mut index = String::new();
    let index_cap = (b.final_in / 6).min(1500);
    for (k, d) in g.docs.iter().enumerate() {
        let also = if d.aliases.trim().is_empty() { String::new() } else { format!(" (also called: {})", d.aliases.trim().chars().take(80).collect::<String>()) };
        let l = format!("- {} [{}] — {}{also}\n", d.title, d.kind, d.section);
        if est(&index) + est(&l) > index_cap {
            index.push_str(&format!("- (and {} more)\n", g.docs.len() - k));
            break;
        }
        index.push_str(&l);
    }
    let parts_budget = (b.final_in - est(&index)).max(300);
    // 2. merge in rounds while the notes do not fit one final prompt
    let mut round = 0i64;
    let mut reused_merges = 0i64;
    while partials.iter().map(|t| est(t) + 12).sum::<i64>() > parts_budget && round < MAX_MERGE_ROUNDS {
        let groups = group_by_budget(&partials, b.merge_in);
        if groups.len() >= partials.len() {
            break; // nothing more can be joined
        }
        round += 1;
        if !step(db, run, "phase='merging', merge_round=?1, merge_done=0, merge_total=?2, note=?3", &[&round, &(groups.len() as i64), &format!("Merging the notes: round {round}…")]) {
            return Err(gone());
        }
        let total = partials.len();
        let mut next: Vec<String> = Vec::with_capacity(groups.len());
        let mut next_behind: Vec<Vec<String>> = Vec::with_capacity(groups.len());
        for (j, grp) in groups.iter().enumerate() {
            let mut names: Vec<String> = vec![];
            for i in grp {
                for n in behind[*i].iter().cloned().chain(bold_names(&partials[*i])) {
                    if !names.contains(&n) {
                        names.push(n);
                    }
                }
            }
            if grp.len() == 1 {
                next.push(partials[grp[0]].clone());
            } else {
                let input = grp.iter().map(|i| partials[*i].as_str()).collect::<Vec<_>>().join("\n\n--- notes from the next part ---\n\n");
                let key = sha(&["merge", PROMPT_VERSION, &p.model, &round.to_string(), &p.detail, &p.focus, &p.lang_line, &input]);
                used.insert(key.clone());
                let t = match saved_partial(db, cid, &key) {
                    Some(t) => {
                        reused_merges += 1;
                        if !step(db, run, "reused_merges=?1", &[&reused_merges]) {
                            return Err(gone());
                        }
                        t
                    }
                    None => {
                        if !step(db, run, "note=?1", &[&format!("Merging the notes: round {round}, group {} of {}…", j + 1, groups.len())]) {
                            return Err(gone());
                        }
                        let sys = merge_system(round, grp[0] + 1, grp[grp.len() - 1] + 1, total, p, w_note, &names);
                        let began = std::time::Instant::now();
                        let t = ask(cfg, db, &sys, &input, b.merge_out, false).await.map_err(|e| format!("Merge round {round}, group {}: {e}", j + 1))?;
                        save_partial(db, wid, cid, run, "merge", round, j, &key, &t);
                        if !step(db, run, "computed_secs=computed_secs+?1, computed_steps=computed_steps+1", &[&(began.elapsed().as_secs() as i64)]) {
                            return Err(gone());
                        }
                        t
                    }
                };
                next.push(t);
            }
            next_behind.push(grp.iter().flat_map(|i| behind[*i].iter().cloned()).fold(vec![], |mut acc, n| { if !acc.contains(&n) { acc.push(n); } acc }));
            if !step(db, run, "merge_done=?1", &[&((j + 1) as i64)]) {
                return Err(gone());
            }
        }
        partials = next;
        behind = next_behind;
    }
    // still too much (a model that wrote more than asked): each set of notes is cut to its share, so the final prompt always fits
    if partials.iter().map(|t| est(t) + 12).sum::<i64>() > parts_budget {
        let share = (parts_budget / partials.len().max(1) as i64 - 12).max(60);
        partials = partials.iter().map(|t| trim_to_tokens(t, share)).collect();
    }
    // 3. the final summary
    if !step(db, run, "phase='writing', note='Writing the Campaign Summary…'", &[]) {
        return Err(gone());
    }
    let user = format!("THE PINNED THINGS (by name):\n{index}\nNOTES WRITTEN FROM READING THEM:\n\n{}", partials.join("\n\n---\n\n"));
    let text = ask(cfg, db, &final_system(p, name, w_final), &user, b.final_out, true).await.map_err(|e| format!("The final summary: {e}"))?;
    let text = link_citations(&text, &link_targets(g));
    if !step(db, run, "phase='saving', note='Saving the summary…'", &[]) {
        return Err(gone());
    }
    save_result(&db.c(), wid, cid, run, name, &text, g, &skipped, p)
}

// ── checking the names ─────────────────────────────────────────────────────────────────────────────────────────────

/// Words a summary puts in bold that are not names of anything
const NOT_NAMES: [&str; 14] = ["overview", "unknown", "gm-only", "gm only", "note", "notes", "warning", "important", "name", "role", "status", "none", "nothing", "unclear"];

/// The things the final text names: every `**bold**` span (2-80 characters) and the first cell of every table row (not the header row, not the separator)
fn named_things(markdown: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut add = |n: &str| {
        let n = n.trim().trim_matches('*').trim();
        if (2..=80).contains(&n.chars().count()) && !NOT_NAMES.contains(&n.to_lowercase().as_str()) && !out.iter().any(|o| o.eq_ignore_ascii_case(n)) {
            out.push(n.to_string());
        }
    };
    for (i, part) in markdown.split("**").enumerate() {
        if i % 2 == 1 && !part.contains('\n') {
            add(part);
        }
    }
    let mut row_in_table = 0usize;
    for l in markdown.lines() {
        let t = l.trim();
        if !t.starts_with('|') {
            row_in_table = 0;
            continue;
        }
        row_in_table += 1;
        let cells: Vec<&str> = t.trim_matches('|').split('|').map(str::trim).collect();
        let separator = cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')));
        if row_in_table == 1 || separator {
            continue; // the header row and the line under it
        }
        if let Some(first) = cells.first() {
            add(first);
        }
    }
    out
}

/// The names whose whole (lower-cased) text is not found in the pinned text: the AI may have invented or misspelt them. At most 30.
fn unsupported(names: &[String], corpus_lower: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for n in names {
        if !corpus_lower.contains(&n.to_lowercase()) && !out.iter().any(|o| o.eq_ignore_ascii_case(n)) {
            out.push(n.clone());
            if out.len() >= 30 {
                break;
            }
        }
    }
    out
}

/// Everything the model was given, lower-cased: titles, texts, aliases, sections and kinds (relations are part of an entity's text)
fn corpus_of(g: &Gathered, campaign: &str) -> String {
    let mut c = campaign.to_lowercase();
    for d in &g.docs {
        for part in [d.title.as_str(), d.text.as_str(), d.aliases.as_str(), d.section.as_str(), d.kind.as_str()] {
            c.push('\n');
            c.push_str(&part.to_lowercase());
        }
    }
    c
}

// ── linking what the summary names ─────────────────────────────────────────────────────────────────────────────────

/// A path of this site that is safe inside a Markdown link
fn site_path(u: &str) -> bool {
    u.starts_with('/') && !u.starts_with("//") && !u.contains(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\\'))
}

/// (name, page) of every gathered thing that has a page: its title and each of its aliases
fn link_targets(g: &Gathered) -> Vec<(String, String)> {
    let mut out = vec![];
    for d in &g.docs {
        if !site_path(&d.url) {
            continue;
        }
        out.push((d.title.clone(), d.url.clone()));
        for a in d.aliases.split(',').map(str::trim).filter(|a| a.chars().count() >= 3) {
            out.push((a.to_string(), d.url.clone()));
        }
    }
    out
}

/// `**Title**` becomes `[**Title**](/entity/12)` when the bold text is the title (or an alias) of a pinned thing with a page: the first 3 times per thing,
/// never in a heading line, a code span or an existing link. The addresses come from the room's lookup, never from the model's text.
fn link_citations(markdown: &str, targets: &[(String, String)]) -> String {
    let mut by_name: HashMap<String, (usize, &str)> = HashMap::new();
    for (i, (name, url)) in targets.iter().enumerate() {
        if site_path(url) {
            by_name.entry(name.to_lowercase()).or_insert((i, url.as_str()));
        }
    }
    let mut used: HashMap<usize, usize> = HashMap::new();
    let mut out = String::with_capacity(markdown.len() + 64);
    for (n, line) in markdown.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        if line.trim_start().starts_with('#') {
            out.push_str(line);
            continue;
        }
        let mut rest = line;
        let mut done = String::new();
        while let Some(open) = rest.find("**") {
            let after = &rest[open + 2..];
            let Some(close) = after.find("**") else { break };
            let name = &after[..close];
            let before = format!("{done}{}", &rest[..open]);
            let in_code = before.matches('`').count() % 2 == 1;
            let in_link_text = before.rfind('[').is_some_and(|b| before.rfind(']').is_none_or(|c| c < b));
            let is_link_after = after[close + 2..].starts_with("](");
            let hit = if in_code || in_link_text || is_link_after || name.is_empty() || name.contains('\n') { None } else { by_name.get(&name.to_lowercase()) };
            match hit {
                Some((i, url)) if *used.get(i).unwrap_or(&0) < 3 => {
                    *used.entry(*i).or_insert(0) += 1;
                    done.push_str(&format!("{}[**{name}**]({url})", &rest[..open]));
                }
                _ => done.push_str(&format!("{}**{name}**", &rest[..open])),
            }
            rest = &after[close + 2..];
        }
        out.push_str(&done);
        out.push_str(rest);
    }
    out
}

// ── saving the result ──────────────────────────────────────────────────────────────────────────────────────────────

fn date_of(stamp: &str) -> String {
    stamp.chars().take(10).collect()
}

/// The tags a re-run saves: the GM's own tags are kept (de-duplicated, case-insensitively) and `campaign-summary` is there exactly once.
#[cfg(test)]
fn merge_tags(existing: &str) -> String {
    merge_tags_for(existing, "overview")
}

/// As `merge_tags`; a kind other than the overview also carries `campaign-summary-<kind>`.
fn merge_tags_for(existing: &str, kind: &str) -> String {
    let mut out: Vec<String> = vec![];
    for t in existing.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    if !out.iter().any(|o| o.eq_ignore_ascii_case(TAG)) {
        out.push(TAG.to_string());
    }
    if kind != "overview" {
        let own = format!("{TAG}-{kind}");
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&own)) {
            out.push(own);
        }
    }
    out.join(", ")
}

/// The entity (made, or on a re-run the same one updated, the old text kept in its revision history) and its pin in the "Summaries" section.
fn save_result(db: &Connection, wid: i64, cid: i64, run: i64, campaign: &str, text: &str, g: &Gathered, skipped: &[String], p: &Params) -> Result<i64, String> {
    let title = clean(&format!("{} — {campaign}", kind_title(&p.kind)), 250);
    let now = crate::orm::now_stamp();
    let today = date_of(&now);
    let mut body = text.trim().to_string();
    body.push_str(&format!("{FOOT_MARK} on {today} from {} pinned things ({} detail). It can be wrong: check it against the things it names. Run “✨ Campaign summary” again to refresh it._", g.docs.len(), p.detail));
    // names the pinned text never mentions: flagged, never removed
    let check = unsupported(&named_things(text), &corpus_of(g, campaign));
    if !check.is_empty() {
        body.push_str(&format!("\n\n_Check these names: they are not found in the pinned text (the AI may have invented or misspelt them): {}._", check.join(", ")));
    }
    if !skipped.is_empty() {
        body.push_str("\n\n_Not read:_\n");
        for s in skipped.iter().take(MAX_SKIPPED) {
            body.push_str(&format!("- {s}\n"));
        }
    }
    let what = match p.kind.as_str() { "threads" => "list of open threads", "npcs" => "NPC cheat sheet", "secrets" => "list of secrets", _ => "overview" };
    let summary = clean(&format!("AI-written {what} of the campaign “{campaign}”: {} pinned things, {} detail, {today}. GM only.", g.docs.len(), p.detail), 500);
    let linked: Option<i64> = db.query_row("SELECT entity_id FROM campaign_summary_links2 WHERE campaign_id=?1 AND kind=?2 AND world_id=?3", params![cid, p.kind, wid], |r| r.get(0)).optional().ok().flatten();
    let existing: Option<(i64, String, String)> = linked.and_then(|id| db.query_row("SELECT id, COALESCE(tags,''), COALESCE(updated_at,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten());
    db.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
    let saved = (|| -> Result<i64, String> {
        // a run that was cancelled (or replaced) while the final text was written saves nothing
        let status: Option<String> = db.query_row("SELECT status FROM campaign_summary_runs WHERE id=?1", params![run], |r| r.get(0)).optional().ok().flatten();
        if status.as_deref() != Some("running") {
            return Err("gone".into());
        }
        // the campaign was deleted meanwhile: no note, no orphan pin
        if db.query_row("SELECT 1 FROM campaigns WHERE id=?1 AND world_id=?2", params![cid, wid], |_| Ok(())).optional().ok().flatten().is_none() {
            return Err("gone".into());
        }
        db.execute("UPDATE campaign_summary_runs SET unsupported=?1, unsupported_json=?2 WHERE id=?3", params![check.len() as i64, serde_json::to_string(&check).unwrap_or_else(|_| "[]".into()), run]).map_err(|e| e.to_string())?;
        let id = match existing {
            Some((id, old_tags, _old_at)) => {
                let tags = merge_tags_for(&old_tags, &p.kind);
                // the old text goes into the entity's revision history (source "Campaign Summary"); nothing is appended to the body any more.
                // An older summary that already carries a "Previous summary" section keeps it until it is replaced by this run's text.
                crate::entity_history::record_change(db, id, &[("name", title.clone().into()), ("summary", summary.clone().into()), ("body", body.clone().into()),
                    ("tags", tags.clone().into()), ("visible_to_players", 0i64.into())], Some(crate::entity_history::SRC_SUMMARY));
                db.execute("UPDATE entities SET name=?1, summary=?2, body=?3, tags=?4, visible_to_players=0, updated_at=?5 WHERE id=?6 AND world_id=?7", params![title, summary, body, tags, now, id, wid]).map_err(|e| e.to_string())?;
                id
            }
            None => {
                db.execute("INSERT INTO entities (world_id, kind, subtype, name, summary, body, tags, visible_to_players, created_at, updated_at) VALUES (?1,'note','lore',?2,?3,?4,?5,0,?6,?6)", params![wid, title, summary, body, merge_tags_for("", &p.kind), now]).map_err(|e| e.to_string())?;
                db.last_insert_rowid()
            }
        };
        db.execute("INSERT OR REPLACE INTO campaign_summary_links2 (campaign_id, kind, world_id, entity_id) VALUES (?1,?2,?3,?4)", params![cid, p.kind, wid, id]).map_err(|e| e.to_string())?;
        // the old binary reads the old table: the overview link is written there too (until a later clean-up)
        if p.kind == "overview" {
            db.execute("INSERT OR REPLACE INTO campaign_summary_links (campaign_id, world_id, entity_id) VALUES (?1,?2,?3)", params![cid, wid, id]).map_err(|e| e.to_string())?;
        }
        // pinned once, in the Summaries section (at the top of the room); a re-run finds the pin and leaves it where the GM put it
        let pinned: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id=?1 AND kind='entity' AND ref=?2", params![cid, id.to_string()], |r| r.get(0)).unwrap_or(0);
        let count: i64 = db.query_row("SELECT COUNT(*) FROM session_room_items WHERE game_session_id=?1", params![cid], |r| r.get(0)).unwrap_or(0);
        if pinned == 0 && count < room::MAX_ITEMS {
            let top: i64 = db.query_row("SELECT COALESCE(MIN(sort), 1) - 1 FROM session_room_items WHERE game_session_id=?1", params![cid], |r| r.get(0)).unwrap_or(0);
            db.execute("INSERT INTO session_room_items (world_id, game_session_id, kind, ref, section, label, note, sort, created_at) VALUES (?1,?2,'entity',?3,?4,'','',?5,?6)", params![wid, cid, id.to_string(), SECTION, top, now_secs()]).map_err(|e| e.to_string())?;
        }
        Ok(id)
    })();
    match saved {
        Ok(id) => {
            db.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            Ok(id)
        }
        Err(e) if e == "gone" => {
            let _ = db.execute_batch("ROLLBACK");
            Err(e)
        }
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(format!("The summary could not be saved: {e}"))
        }
    }
}

// ── the estimate ───────────────────────────────────────────────────────────────────────────────────────────────────

/// `GET …/summary/estimate`: what a run with these choices would cost, without asking the model and without writing anything: the parts, how many of them the
/// saved notes already cover, the biggest pins, what changed since the last finished summary, and a rough time.
fn estimate(cfg: &Config, db: &Connection, wid: i64, campaign: &Value, input: &Map<String, Value>, headers: &axum::http::HeaderMap) -> Response<Body> {
    let cid = campaign["id"].as_i64().unwrap_or(0);
    let name = campaign["name"].as_str().unwrap_or("Campaign");
    let p = match params_from(db, input, headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let exclude = exclude_from(input);
    let g = gather(db, cfg, wid, cid, p.media, &exclude);
    let Plan { chunks, shortened_to, too_big, .. } = plan_of(&p, name, &g.docs);
    let reusable = chunks.iter().filter(|c| partial_exists(db, cid, &chunk_key(&p, c))).count();
    let tokens_in: i64 = chunks.iter().map(|c| est(c)).sum();
    let last_done: Option<Run> = db.query_row(&format!("SELECT {RUN_COLS} FROM campaign_summary_runs WHERE world_id=?1 AND campaign_id=?2 AND status='done' ORDER BY id DESC LIMIT 1"), params![wid, cid], run_from).optional().ok().flatten();
    // seconds for one computed part: from the last finished run of this campaign, else a guess of two minutes
    let per_part = last_done.as_ref().map(|r| ((r.finished_at - r.created_at).max(1) / (r.total_chunks - r.reused_chunks).max(1)).clamp(5, 3600)).unwrap_or(120);
    let to_compute = (chunks.len() - reusable) as i64;
    let est_seconds = (to_compute + 1) * per_part;
    let mut docs: Vec<&Doc> = g.docs.iter().collect();
    docs.sort_by_key(|d| std::cmp::Reverse(est(&d.text)));
    let biggest: Vec<Value> = docs.iter().take(10).map(|d| json!({"item_id": d.item_id, "title": d.title, "kind": d.kind, "tokens": est(&d.text)})).collect();
    let changed = last_done.as_ref().map(|r| changed_since(db, wid, cid, r));
    reply(StatusCode::OK, &json!({
        "ok": true, "chunks": chunks.len(), "reusable_chunks": reusable, "tokens_in": tokens_in, "window": p.window, "pins": g.pins, "skipped": g.skipped,
        "est_seconds": est_seconds, "est_is_rough": true, "per_part_seconds": per_part, "biggest": biggest, "changed_since_last": changed,
        "too_many_chunks": too_big, "shortened_to": shortened_to,
    }))
}

/// `exclude`: pin ids (at most 1,000) the GM leaves out
fn exclude_from(input: &Map<String, Value>) -> HashSet<i64> {
    input.get("exclude").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).filter(|i| *i > 0).take(1000).collect()).unwrap_or_default()
}

fn partial_exists(db: &Connection, cid: i64, key: &str) -> bool {
    db.query_row("SELECT 1 FROM campaign_summary_partials WHERE campaign_id=?1 AND key=?2", params![cid, key], |_| Ok(())).optional().ok().flatten().is_some()
}

/// What changed in the room since the run `r` (a finished one): pins added, pins removed, pinned entities edited
fn changed_since(db: &Connection, wid: i64, cid: i64, r: &Run) -> Value {
    let is_summary = |id: i64| -> bool { db.query_row("SELECT COALESCE(tags,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |x| x.get::<_, String>(0)).map(|t| is_summary_tag(&t)).unwrap_or(false) };
    let mut added = 0i64;
    if let Ok(mut st) = db.prepare("SELECT kind, ref FROM session_room_items WHERE game_session_id=?1 AND world_id=?2 AND created_at>?3") {
        for (kind, reference) in st.query_map(params![cid, wid, r.created_at], |x| Ok((x.get::<_, String>(0)?, x.get::<_, String>(1)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            if !(kind == "entity" && is_summary(reference.parse().unwrap_or(0))) {
                added += 1;
            }
        }
    }
    let before: Vec<i64> = db.query_row("SELECT pin_ids_json FROM campaign_summary_runs WHERE id=?1", params![r.id], |x| x.get::<_, String>(0)).ok().and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    let now: HashSet<i64> = room::items_of(db, cid).iter().map(|i| i.id).collect();
    let removed = before.iter().filter(|id| !now.contains(id)).count();
    let mut entities: Vec<Value> = vec![];
    if let Ok(mut st) = db.prepare("SELECT e.id, e.name, COALESCE(e.updated_at,'') FROM session_room_items i JOIN entities e ON e.id=CAST(i.ref AS INTEGER) AND e.world_id=?2 WHERE i.game_session_id=?1 AND i.world_id=?2 AND i.kind='entity' AND CAST(strftime('%s', e.updated_at) AS INTEGER) > ?3 AND (',' || replace(lower(COALESCE(e.tags,'')), ', ', ',') || ',') NOT LIKE '%,campaign-summary,%' ORDER BY e.updated_at DESC LIMIT 20") {
        entities = st.query_map(params![cid, wid, r.finished_at], |x| Ok(json!({"id": x.get::<_, i64>(0)?, "title": x.get::<_, String>(1)?, "updated_at": x.get::<_, String>(2)?}))).map(|it| it.flatten().collect()).unwrap_or_default();
    }
    json!({"since": r.finished_at, "pins_added": added, "pins_removed": removed, "entities_changed": entities})
}

// ── starting ───────────────────────────────────────────────────────────────────────────────────────────────────────

/// The choices of a new summary from the request (the dialog's fields): detail, focus, media, window; the language from the headers; the model from the settings
fn params_from(db: &Connection, input: &Map<String, Value>, headers: &axum::http::HeaderMap) -> Result<Params, Response<Body>> {
    let d = input.get("detail").and_then(Value::as_str).unwrap_or("standard");
    if !DETAILS.contains(&d) {
        return Err(detail(StatusCode::BAD_REQUEST, "The detail level is short, standard or detailed"));
    }
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("overview");
    if !KINDS.iter().any(|(k, _)| *k == kind) {
        return Err(detail(StatusCode::BAD_REQUEST, "What to write is overview, threads, npcs or secrets"));
    }
    let kind = kind.to_string();
    let known = crate::long_io::known_window();
    let asked = input.get("window").and_then(Value::as_i64).unwrap_or(0).clamp(0, 4_000_000);
    // the window Studio reports is the truth; the page's value is used when Studio did not say (or is the smaller of the two)
    let window = match (known, asked) {
        (k, a) if k > 0 && a > 0 => k.min(a),
        (k, _) if k > 0 => k,
        (_, a) if a >= 2048 => a,
        _ => 16384,
    };
    Ok(Params {
        detail: d.to_string(),
        focus: clean(input.get("focus").and_then(Value::as_str).unwrap_or(""), 1500),
        media: input.get("media").and_then(Value::as_bool).unwrap_or(true),
        lang: crate::i18n::chosen_language(headers).unwrap_or("English").to_string(),
        lang_line: crate::i18n::reply_language_line(headers),
        window,
        model: crate::ai::backend(db).map(|b| b.model).unwrap_or_default(),
        kind,
    })
}

fn start(cfg: &Config, db: &Connection, wid: i64, campaign: &Value, input: &Map<String, Value>, headers: &axum::http::HeaderMap) -> Response<Body> {
    let cid = campaign["id"].as_i64().unwrap_or(0);
    let name = campaign["name"].as_str().unwrap_or("Campaign").to_string();
    if let Some(r) = latest(db, wid, cid) {
        if r.status == "running" {
            if alive(db, r.id) {
                return detail(StatusCode::CONFLICT, "A campaign summary is already being written for this campaign: wait for it, or cancel it first");
            }
            let _ = settle(db, r);
        }
    }
    let wants_continue = input.get("continue").and_then(Value::as_bool).unwrap_or(false);
    let before = if wants_continue { latest(db, wid, cid).filter(|r| matches!(r.status.as_str(), "interrupted" | "error" | "cancelled")) } else { None };
    if wants_continue && before.is_none() {
        return detail(StatusCode::BAD_REQUEST, "There is no stopped summary to continue: start a new one");
    }
    // a Continue keeps what the stopped run chose, so that the saved partials are the very ones it needs
    let p = match &before {
        Some(r) => Params { detail: r.detail.clone(), focus: r.focus.clone(), media: r.media, lang: r.lang.clone(), lang_line: r.lang_line.clone(), window: r.window, model: r.model.clone(), kind: r.kind.clone() },
        None => match params_from(db, input, headers) {
            Ok(p) => p,
            Err(r) => return r,
        },
    };
    if crate::ai::backend(db).is_none() {
        return detail(StatusCode::BAD_REQUEST, NO_MODEL);
    }
    // a Continue keeps the pins the stopped run left out
    let exclude: HashSet<i64> = match &before { Some(r) => r.exclude.iter().copied().collect(), None => exclude_from(input) };
    let g = gather(db, cfg, wid, cid, p.media, &exclude);
    if g.docs.is_empty() {
        let why = if g.pins == 0 && !exclude.is_empty() { "Every pinned thing is left out: keep at least one pin.".to_string() } else if g.pins == 0 { "Nothing is pinned in this campaign yet: pin NPCs, places, quests, notes ... in the room, then ask for a summary.".to_string() } else { format!("None of the {} pinned things could be read: {}", g.pins, g.skipped.first().cloned().unwrap_or_default()) };
        return detail(StatusCode::BAD_REQUEST, &why);
    }
    if plan_of(&p, &name, &g.docs).too_big {
        return detail(StatusCode::BAD_REQUEST, "This campaign is too big for one summary: leave out some pins (the estimate lists the biggest)");
    }
    // The second check, the insert and the registration of the job are one transaction: two starts at the same moment (the early check above
    // cannot see each other, `gather` is slow) make exactly one job. The job is registered before COMMIT, so the other start finds it alive.
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the summary");
    }
    if let Some(r) = latest(db, wid, cid) {
        if r.status == "running" {
            if alive(db, r.id) {
                let _ = db.execute_batch("ROLLBACK");
                return detail(StatusCode::CONFLICT, "A campaign summary is already being written for this campaign: wait for it, or cancel it first");
            }
            let _ = settle(db, r);
        }
    }
    // the saved notes stay: a new run reuses every note whose text, model and choices are the same (the keys say so); a finished run deletes the ones it did not use
    let _ = db.execute("DELETE FROM campaign_summary_partials WHERE campaign_id NOT IN (SELECT id FROM campaigns)", []);
    let now = now_secs();
    let pin_ids = serde_json::to_string(&room::items_of(db, cid).iter().map(|i| i.id).collect::<Vec<_>>()).unwrap_or_else(|_| "[]".into());
    let ins = db.execute("INSERT INTO campaign_summary_runs (world_id, campaign_id, status, phase, note, detail, focus, media, lang, lang_line, window, pins, resumed_from, model, pin_ids_json, exclude_json, created_at, updated_at, kind) VALUES (?1,?2,'running','reading','Preparing…',?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?14,?15)",
        params![wid, cid, p.detail, p.focus, p.media as i64, p.lang, p.lang_line, p.window, g.pins as i64, before.as_ref().map(|r| r.id).unwrap_or(0), p.model, pin_ids, serde_json::to_string(&{ let mut v: Vec<i64> = exclude.iter().copied().collect(); v.sort(); v }).unwrap_or_else(|_| "[]".into()), now, p.kind]);
    if ins.is_err() {
        let _ = db.execute_batch("ROLLBACK");
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the summary");
    }
    let run = db.last_insert_rowid();
    // old runs are not kept for ever: the newest ten of the campaign
    let _ = db.execute("DELETE FROM campaign_summary_runs WHERE campaign_id=?1 AND status<>'running' AND id NOT IN (SELECT id FROM campaign_summary_runs WHERE campaign_id=?1 ORDER BY id DESC LIMIT 10)", params![cid]);
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        let _ = db.execute_batch("ROLLBACK");
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the summary");
    };
    let mut reg = registry().lock().unwrap_or_else(|e| e.into_inner());
    let task = handle.spawn(run_job(cfg.clone(), wid, cid, run, name, p, g));
    let abort = task.abort_handle();
    reg.insert(key_of(db, run), abort.clone());
    drop(reg);
    if db.execute_batch("COMMIT").is_err() {
        abort.abort();
        if let Ok(mut r) = registry().lock() {
            r.remove(&key_of(db, run));
        }
        let _ = db.execute_batch("ROLLBACK");
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the summary");
    }
    let r = reload(db, run);
    reply(StatusCode::OK, &json!({"ok": true, "run": r.map(|r| view(db, &r)), "resumed": before.is_some()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(title: &str, n: usize) -> Doc {
        Doc { section: "NPCs".into(), kind: "entity".into(), title: title.into(), text: format!("{} ", "word").repeat(n), item_id: 0, aliases: String::new(), url: String::new() }
    }

    #[test]
    fn budgets_leave_room_for_the_answer() {
        let b = budgets(8192, "standard", 300, 250, 500);
        assert!(b.chunk_in + 300 + b.chunk_out < 8192 * 88 / 100);
        assert!(b.final_in + 500 + b.final_out <= 8192 * 88 / 100);
        let small = budgets(100, "detailed", 300, 250, 500);
        assert!(small.chunk_in >= 400 && small.chunk_out <= 2048 / 6 + 1, "a tiny window is lifted to 2048 and the answers are capped to a share of it");
        assert!(budgets(65536, "short", 300, 250, 500).final_out < budgets(65536, "detailed", 300, 250, 500).final_out);
    }

    #[test]
    fn chunks_are_capped_for_a_big_window() {
        for d in ["short", "standard", "detailed"] {
            let b = budgets(65536, d, 300, 250, 500);
            assert!(b.chunk_in <= MAX_CHUNK_IN && b.merge_in <= MAX_CHUNK_IN, "{d}: {} {}", b.chunk_in, b.merge_in);
        }
        assert_eq!(budgets(65536, "standard", 300, 250, 500).chunk_in, MAX_CHUNK_IN);
        // a small window is not lifted to the cap
        assert!(budgets(8192, "standard", 300, 250, 500).chunk_in < MAX_CHUNK_IN);
    }

    #[test]
    fn notes_grow_with_the_detail_level_and_stay_within_a_sixth_of_the_window() {
        for w in [2048, 8192, 16384, 65536, 131072] {
            let (s, m, d) = (budgets(w, "short", 300, 250, 500), budgets(w, "standard", 300, 250, 500), budgets(w, "detailed", 300, 250, 500));
            assert!(s.chunk_out <= m.chunk_out && m.chunk_out <= d.chunk_out, "{w}");
            for b in [&s, &m, &d] {
                assert!(b.chunk_out <= w.max(2048) / 6 && b.chunk_out >= 250, "{w}: {}", b.chunk_out);
            }
        }
        // a full chunk of a big window gets a longer note than the old fixed 700 tokens
        assert!(budgets(65536, "standard", 300, 250, 500).chunk_out > 700);
    }

    #[test]
    fn documents_are_packed_in_order_and_a_big_one_is_split() {
        let docs = vec![doc("A", 100), doc("B", 100), doc("C", 3000)];
        let chunks = pack(&docs, 400);
        assert!(chunks.len() > 2, "{}", chunks.len());
        assert!(chunks[0].contains("### A") && chunks[0].contains("### B"));
        assert!(chunks.iter().any(|c| c.contains("— part 2 of")), "the big document is cut into parts that say so");
        assert!(chunks.iter().all(|c| est(c) <= 400 + 40), "{:?}", chunks.iter().map(|c| est(c)).collect::<Vec<_>>());
    }

    fn pin(id: i64, section: &str, sort: i64) -> room::Item {
        room::Item { id, kind: "entity".into(), reference: id.to_string(), section: section.into(), label: String::new(), note: String::new(), sort }
    }

    #[test]
    fn pins_are_read_section_by_section_in_the_order_the_page_shows() {
        let items = vec![pin(1, "NPCs", 1), pin(2, "Locations", 2), pin(3, "NPCs", 3)];
        let order: Vec<i64> = drawn_order(items).iter().map(|i| i.id).collect();
        assert_eq!(order, vec![1, 3, 2], "NPCs, NPCs, Locations");
    }

    fn sdoc(section: &str, title: &str, word: &str, n: usize) -> Doc {
        Doc { section: section.into(), kind: "entity".into(), title: title.into(), text: format!("{word} ").repeat(n), item_id: 0, aliases: String::new(), url: String::new() }
    }

    #[test]
    fn a_change_in_a_later_section_leaves_the_earlier_chunks_unchanged() {
        let make = |third: &str| vec![
            sdoc("NPCs", "A", "alpha", 150), sdoc("NPCs", "B", "beta", 150),
            sdoc("Places", "C", "gamma", 150), sdoc("Places", "D", "delta", 150),
            sdoc("Quests", "E", "epsilon", 150), sdoc("Quests", "F", third, 150),
        ];
        let a = pack(&make("zeta"), 400);
        let b = pack(&make("eta--"), 400);
        assert!(a.len() >= 3, "{}", a.len());
        assert_eq!(a.len(), b.len());
        let changed: Vec<usize> = (0..a.len()).filter(|i| a[*i] != b[*i]).collect();
        assert!(!changed.is_empty());
        for i in changed {
            assert!(a[i].contains("### F") && !a[i].contains("### A") && !a[i].contains("### C"), "only the chunk of the changed document moves: {i}");
        }
        assert!(a.iter().all(|c| !(c.contains("### B") && c.contains("### C"))), "a half-full chunk is not shared across sections");
    }

    #[test]
    fn names_are_read_from_the_chunk_headers() {
        let text = "### Iron Guild [entity] — section: NPCs\nbody\n\n### Mara [entity] — section: NPCs — part 1 of 2\nx\n\n### Mara [entity] — section: NPCs — part 2 of 2\ny";
        assert_eq!(chunk_names(text), vec!["Iron Guild [entity]".to_string(), "Mara [entity]".to_string()]);
        assert_eq!(bold_names("- **Iron Guild** rules; **Mara** and **Iron Guild** again, ** ** x"), vec!["Iron Guild".to_string(), "Mara".to_string()]);
        let many: Vec<String> = (0..100).map(|i| format!("Name {i}")).collect();
        let line = names_line(&many);
        assert!(line.contains("Name 79") && !line.contains("Name 80,") && line.ends_with("and 20 more"), "{line}");
        assert!(chunk_system(2, 1, &Params { detail: "standard".into(), focus: String::new(), media: true, lang: String::new(), lang_line: String::new(), window: 8192, model: String::new(), kind: "overview".into() }, 100, &["A [entity]".to_string()]).contains("NAMES IN THIS PART (keep each one exactly, with its [kind]): A [entity]"));
    }

    #[test]
    fn bold_names_and_table_first_cells_are_found() {
        let md = "## Overview\nThe **Iron Guild** rules; **Overview** and **GM-only** are not names.\n\n| Name | Role |\n|---|---|\n| **Mara** | gatekeeper |\n| Old Tom | smith |\n\nText after.\n| Zed | x |";
        assert_eq!(named_things(md), vec!["Iron Guild".to_string(), "Mara".to_string(), "Old Tom".to_string()], "{:?}", named_things(md));
    }

    #[test]
    fn names_found_in_the_pinned_text_are_not_flagged() {
        let corpus = "### iron guild [entity]\nkind: organization. mara guards the gate.";
        let names: Vec<String> = ["Iron Guild", "MARA", "Zorblax", "zorblax", "Gate Mara"].iter().map(|s| s.to_string()).collect();
        assert_eq!(unsupported(&names, corpus), vec!["Zorblax".to_string(), "Gate Mara".to_string()], "the whole name must occur, not its words");
    }

    fn targets() -> Vec<(String, String)> {
        vec![("Iron Guild".into(), "/entity/7".into()), ("The Guild".into(), "/entity/7".into()), ("Evil".into(), "http://evil.example/".into())]
    }

    #[test]
    fn a_bold_name_of_a_pin_becomes_a_link() {
        assert_eq!(link_citations("The **Iron Guild** and **iron guild** meet **The Guild**.", &targets()), "The [**Iron Guild**](/entity/7) and [**iron guild**](/entity/7) meet [**The Guild**](/entity/7).");
        let four = "**Iron Guild** **Iron Guild** **Iron Guild** **Iron Guild**";
        assert_eq!(link_citations(four, &targets()).matches("](/entity/7)").count(), 3, "at most three links per thing");
    }

    #[test]
    fn a_name_in_a_heading_or_link_is_left_alone() {
        let md = "## **Iron Guild**\nA `**Iron Guild**` code, [**Iron Guild**](/x) and [the **Iron Guild** page](/y).";
        assert_eq!(link_citations(md, &targets()), md);
    }

    #[test]
    fn only_known_paths_are_linked() {
        assert_eq!(link_citations("**Zorblax** and **Evil**", &targets()), "**Zorblax** and **Evil**");
        assert!(site_path("/entity/12") && !site_path("//evil.example") && !site_path("https://x") && !site_path("/a b") && !site_path("/a)b"));
    }

    #[test]
    fn the_eta_is_the_steps_left_at_the_average_time_plus_the_final_text() {
        let mut r = Run { id: 1, campaign_id: 1, status: "running".into(), phase: "reading".into(), note: String::new(), detail: "standard".into(), focus: String::new(), media: true, lang: String::new(), lang_line: String::new(), window: 2048, total_chunks: 8, done_chunks: 2, reused_chunks: 0, merge_round: 0, merge_done: 0, merge_total: 0, pins: 1, skipped: vec![], entity_id: 0, error: String::new(), created_at: 0, updated_at: 0, finished_at: 0, model: String::new(), reused_merges: 0, unsupported: 0, unsupported_names: vec![], computed_secs: 0, computed_steps: 0, exclude: vec![], kind: "overview".into() };
        assert_eq!(eta_of(&r), None, "nothing is known before the first step");
        r.computed_secs = 20;
        r.computed_steps = 2;
        // 6 chunks left + 2 merges (8 chunks / 4) + the final text counted as 2 steps, 10 s each
        assert_eq!(eta_of(&r), Some(100));
        r.phase = "writing".into();
        assert_eq!(eta_of(&r), Some(20), "only the final text is left");
        r.status = "done".into();
        assert_eq!(eta_of(&r), None);
    }

    #[test]
    fn documents_are_shortened_before_anything_is_dropped() {
        let big = |n: usize| -> Vec<Doc> { (0..n).map(|i| Doc { section: "S".into(), kind: "entity".into(), title: format!("Doc {i}"), text: format!("w{i} ").repeat(6_000), item_id: i as i64, aliases: String::new(), url: String::new() }).collect() };
        // fits as it is: nothing is cut
        let (chunks, cap_used) = fit_to_chunks(&big(2), 4_000, 150).unwrap();
        assert!(cap_used.is_none() && chunks.len() <= 150);
        // too many parts as they are: the texts are cut, every document is still there, in order
        let docs = big(120);
        assert!(pack(&docs, 4_000).len() > 150);
        let (chunks, cap_used) = fit_to_chunks(&docs, 4_000, 150).unwrap();
        assert!(cap_used.is_some_and(|c| c <= 12_000), "{cap_used:?}");
        assert!(chunks.len() <= 150);
        let all = chunks.join("\n");
        assert!((0..120).all(|i| all.contains(&format!("### Doc {i} "))), "no pin is dropped");
        assert!(all.contains("[…cut]"));
        // so many that even 3,000 characters each do not fit: refused, never truncated by position
        assert!(fit_to_chunks(&big(3_000), 4_000, 150).is_none());
    }

    #[test]
    fn groups_fit_their_budget_and_a_lone_big_text_stays_alone() {
        let texts: Vec<String> = vec!["a ".repeat(200), "b ".repeat(200), "c ".repeat(200), "d ".repeat(5000)];
        let groups = group_by_budget(&texts, 300);
        assert_eq!(groups.iter().map(Vec::len).sum::<usize>(), 4);
        assert!(groups.iter().any(|g| g == &vec![3]));
        assert!(groups.len() < texts.len());
    }

    #[test]
    fn a_fenced_answer_is_unwrapped_and_the_summary_tag_is_found() {
        assert_eq!(unfence("```markdown\n## Overview\nx\n```"), "## Overview\nx");
        assert_eq!(unfence("## Overview"), "## Overview");
        assert!(is_summary_tag("lore, Campaign-Summary") && !is_summary_tag("campaign-summaries"));
    }

    #[test]
    fn a_rerun_keeps_other_tags_and_has_the_summary_tag_once() {
        assert_eq!(merge_tags(""), "campaign-summary");
        assert_eq!(merge_tags("campaign-summary, prep, act 2"), "campaign-summary, prep, act 2");
        assert_eq!(merge_tags("prep,Prep, Campaign-Summary"), "prep, Campaign-Summary");
        assert_eq!(merge_tags("prep"), "prep, campaign-summary");
    }

    #[test]
    fn partial_keys_depend_on_the_text_and_the_choices() {
        let k = |ver: &str, model: &str, detail: &str, text: &str| sha(&["chunk", ver, model, detail, "", "", text]);
        let a = k(PROMPT_VERSION, "qwen", "standard", "text");
        assert_ne!(a, k(PROMPT_VERSION, "qwen", "short", "text"));
        assert_ne!(a, k(PROMPT_VERSION, "qwen", "standard", "text2"));
        assert_ne!(a, k(PROMPT_VERSION, "inkling", "standard", "text"), "another model, another notes");
        assert_ne!(a, k("cs0", "qwen", "standard", "text"), "another prompt version");
        assert_eq!(a, k(PROMPT_VERSION, "qwen", "standard", "text"));
    }
}
