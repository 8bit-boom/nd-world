//! Entity revision history (docs/ENTITY_HISTORY.md). Every write path that changes what an entity says goes through `record_change` (the
//! `orm::update` hook, or a direct call for the paths that write SQL by hand): the PREVIOUS state of the row is saved in `entity_revisions`
//! first, in the same transaction. A save that changes nothing records nothing; repeated saves from the same source within `COALESCE_SECS`
//! share one revision (the state before the first of them); at most `MAX_REVISIONS` are kept per entity (the oldest are pruned, never the
//! newest); a revision's text is capped. Routes (GM only): list, one revision, diff, restore (as a new revision) and delete of one revision.
//! Deleting an entity deletes its revisions (a trigger on `entities`, so every delete path is covered).

use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use rusqlite::types::Value as Sql;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

/// the columns of `entities` a GM edits (template_id and media_images_json are bookkeeping, not content; see the docs)
pub const TRACKED: [&str; 14] = [
    "name", "kind", "subtype", "folder", "tags", "aliases", "roleplay_personality", "image_url", "summary", "body", "visible_to_players", "group_ids_json",
    "rag_priority", "custom_fields_json",
];
const INT_COLS: [&str; 2] = ["visible_to_players", "rag_priority"];
pub const COALESCE_SECS: i64 = 60;
pub const MAX_REVISIONS: i64 = 100;
/// characters kept per text field of one revision (a longer field is cut and the revision cannot be restored)
pub const MAX_BODY_CHARS: usize = 400_000;
pub const MAX_FIELD_CHARS: usize = 100_000;

pub const SRC_MANUAL: &str = "Manual edit";
pub const SRC_AI: &str = "AI assist";
pub const SRC_WORKBENCH: &str = "Workbench change";
pub const SRC_SUMMARY: &str = "Campaign Summary";
pub const SRC_BULK: &str = "Bulk edit";
/// Statistics an AI draft wrote into the entity, applied by the GM from the stats dialog.
pub const SRC_AI_STATS: &str = "AI stats";
pub const SRC_IMPORT: &str = "Import";
pub const SRC_RESTORE: &str = "Restore";

pub fn field_label(col: &str) -> &'static str {
    match col {
        "name" => "Name",
        "kind" => "Type",
        "subtype" => "Subtype",
        "folder" => "Folder",
        "tags" => "Tags",
        "aliases" => "Aliases",
        "roleplay_personality" => "Roleplay personality",
        "image_url" => "Picture",
        "summary" => "Summary",
        "body" => "Body",
        "visible_to_players" => "Visibility",
        "group_ids_json" => "Group access",
        "rag_priority" => "AI priority",
        "custom_fields_json" => "Custom fields",
        _ => "",
    }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ── the table ──────────────────────────────────────────────────────────────────────────────────────────────────────

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS entity_revisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_id INTEGER NOT NULL,
    world_id INTEGER NOT NULL,
    rev INTEGER NOT NULL,
    name TEXT, kind TEXT, subtype TEXT, folder TEXT, tags TEXT, aliases TEXT, roleplay_personality TEXT, image_url TEXT,
    summary TEXT, body TEXT, visible_to_players INTEGER, group_ids_json TEXT, rag_priority INTEGER, custom_fields_json TEXT,
    source TEXT NOT NULL DEFAULT '',
    truncated INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL DEFAULT '',
    created_ts INTEGER NOT NULL DEFAULT 0,
    UNIQUE (entity_id, rev)
);
CREATE INDEX IF NOT EXISTS ix_entity_revisions_world ON entity_revisions(world_id, entity_id);
CREATE TRIGGER IF NOT EXISTS entity_revisions_purge AFTER DELETE ON entities
BEGIN
    DELETE FROM entity_revisions WHERE entity_id = OLD.id;
END;";

/// Idempotent: made at start-up and, for a database that skipped it (a restored older backup), the first time something is recorded
pub fn ensure_table(db: &Connection) -> bool {
    db.execute_batch(SCHEMA).is_ok()
}

fn ensured(db: &Connection) -> bool {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let key = db.path().unwrap_or("").to_string();
    let seen = SEEN.get_or_init(|| Mutex::new(HashSet::new()));
    if let Ok(s) = seen.lock() {
        if s.contains(&key) && !key.is_empty() {
            // a swapped-in file (restore) is a new database: check that the table is really there
            if db.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'entity_revisions'", [], |_| Ok(())).is_ok() {
                return true;
            }
        }
    }
    let ok = ensure_table(db);
    if ok && !key.is_empty() {
        if let Ok(mut s) = seen.lock() {
            s.insert(key);
        }
    }
    ok
}

// ── who made the change ────────────────────────────────────────────────────────────────────────────────────────────

thread_local! {
    static SOURCE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Run `f` (synchronous: no `.await` inside) with every entity write in it labelled `label` in the history
pub fn with_source<R>(label: &str, f: impl FnOnce() -> R) -> R {
    let prev = SOURCE.with(|s| s.replace(Some(label.to_string())));
    let out = f();
    SOURCE.with(|s| *s.borrow_mut() = prev);
    out
}

/// The history label for the entity writes a route makes (everything else is a manual edit)
pub fn source_for_route(path: &str) -> &'static str {
    if path.contains("/bulk-") || path == "/folders/rename" {
        SRC_BULK
    } else if path.ends_with("/import") {
        SRC_IMPORT
    } else if path.starts_with("/api/entity/") && path.ends_with("/stats") {
        "Stats tab"
    } else if path.ends_with("/markup") {
        "Text formatting"
    } else if path.ends_with("/media/collect") {
        "Media collect"
    } else {
        SRC_MANUAL
    }
}

fn current_source() -> String {
    SOURCE.with(|s| s.borrow().clone()).unwrap_or_else(|| SRC_MANUAL.to_string())
}

// ── recording ──────────────────────────────────────────────────────────────────────────────────────────────────────

/// A value as the history compares and shows it: no value, an empty text, 0 for a flag and an empty `{}` / `[]` are all "nothing", so filling in a
/// column's default (a form saving an old row) is not a change
fn norm(col: &str, v: &Sql) -> String {
    let t = match v {
        Sql::Text(t) => t.clone(),
        Sql::Integer(i) => i.to_string(),
        Sql::Real(f) => f.to_string(),
        _ => String::new(),
    };
    if INT_COLS.contains(&col) {
        return if t.is_empty() { "0".into() } else { t };
    }
    if col == "custom_fields_json" && matches!(t.trim(), "{}" | "[]") {
        return String::new();
    }
    t
}

fn current_values(db: &Connection, id: i64) -> Option<(i64, Vec<Sql>)> {
    let sql = format!("SELECT world_id, {} FROM entities WHERE id = ?1", TRACKED.join(", "));
    db.query_row(&sql, [id], |r| {
        let world: i64 = r.get(0)?;
        let mut vals = Vec::with_capacity(TRACKED.len());
        for i in 0..TRACKED.len() {
            vals.push(r.get::<_, Sql>(i + 1)?);
        }
        Ok((world, vals))
    })
    .ok()
}

/// The previous state of `entity_id` is saved when any of `new` (column, value) that is tracked differs from what is stored now. Call BEFORE
/// the UPDATE, in its transaction. `source` None = the label of the enclosing `with_source` (else "Manual edit"). True when a revision was written.
/// Never fails the write that follows: a problem here is only logged.
pub fn record_change(db: &Connection, entity_id: i64, new: &[(&str, Sql)], source: Option<&str>) -> bool {
    if !new.iter().any(|(c, _)| TRACKED.contains(c)) {
        return false;
    }
    if !ensured(db) {
        return false;
    }
    let Some((_, cur)) = current_values(db, entity_id) else { return false };
    let differs = new.iter().any(|(c, v)| TRACKED.iter().position(|t| t == c).is_some_and(|i| norm(c, &cur[i]) != norm(c, v)));
    if !differs {
        return false;
    }
    let src = source.map(str::to_string).unwrap_or_else(current_source);
    snapshot(db, entity_id, &src, coalesces(&src)).is_some()
}

/// Only saves a person makes by hand (the editor, inline edits, the text tools) can come in rapid bursts; a Workbench change, a Campaign Summary run,
/// an import or a bulk edit is one deliberate act each time and always gets its own revision.
fn coalesces(source: &str) -> bool {
    matches!(source, SRC_MANUAL | "Text formatting")
}

/// Save the entity's current state as a revision. `coalesce`: skip when the newest revision has the same source and is under `COALESCE_SECS` old.
/// Returns the new revision's number.
pub fn snapshot(db: &Connection, entity_id: i64, source: &str, coalesce: bool) -> Option<i64> {
    if !ensured(db) {
        return None;
    }
    let (world, cur) = current_values(db, entity_id)?;
    let now = now_secs();
    let last: Option<(i64, String, i64)> = db
        .query_row("SELECT rev, source, created_ts FROM entity_revisions WHERE entity_id = ?1 ORDER BY rev DESC LIMIT 1", [entity_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()
        .ok()?;
    if coalesce {
        if let Some((_, s, ts)) = &last {
            if s == source && now - ts < COALESCE_SECS {
                return None;
            }
        }
    }
    let rev = last.map(|l| l.0).unwrap_or(0) + 1;
    let mut truncated = 0;
    let mut vals: Vec<Sql> = Vec::with_capacity(TRACKED.len());
    for (i, col) in TRACKED.iter().enumerate() {
        vals.push(match &cur[i] {
            Sql::Text(t) => {
                let max = if *col == "body" { MAX_BODY_CHARS } else { MAX_FIELD_CHARS };
                if t.chars().count() > max {
                    truncated = 1;
                    Sql::Text(t.chars().take(max).collect())
                } else {
                    Sql::Text(t.clone())
                }
            }
            other => other.clone(),
        });
    }
    let sql = format!(
        "INSERT INTO entity_revisions (entity_id, world_id, rev, {}, source, truncated, created_at, created_ts) VALUES (?1, ?2, ?3, {}, ?{}, ?{}, ?{}, ?{})",
        TRACKED.join(", "),
        (0..TRACKED.len()).map(|i| format!("?{}", i + 4)).collect::<Vec<_>>().join(", "),
        TRACKED.len() + 4,
        TRACKED.len() + 5,
        TRACKED.len() + 6,
        TRACKED.len() + 7
    );
    let mut all: Vec<Sql> = vec![Sql::Integer(entity_id), Sql::Integer(world), Sql::Integer(rev)];
    all.extend(vals);
    all.push(Sql::Text(source.chars().take(60).collect()));
    all.push(Sql::Integer(truncated));
    all.push(Sql::Text(crate::orm::now_stamp()));
    all.push(Sql::Integer(now));
    if let Err(e) = db.execute(&sql, rusqlite::params_from_iter(all.iter())) {
        eprintln!("nd-gateway: entity history: {e}");
        return None;
    }
    let _ = db.execute("DELETE FROM entity_revisions WHERE entity_id = ?1 AND rev <= ?2", params![entity_id, rev - MAX_REVISIONS]);
    Some(rev)
}

// ── diff ───────────────────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tag {
    Eq,
    Add,
    Del,
}

const MAX_DP_CELLS: usize = 2_000_000;
const MAX_DIFF_LINES: usize = 1500;

/// Line diff of two texts: (tag, line). Common first and last lines are peeled off; the middle is an LCS (a huge middle is shown as removed then added).
pub fn diff_lines(a: &str, b: &str) -> Vec<(Tag, String)> {
    let al: Vec<&str> = if a.is_empty() { vec![] } else { a.split('\n').collect() };
    let bl: Vec<&str> = if b.is_empty() { vec![] } else { b.split('\n').collect() };
    let mut p = 0;
    while p < al.len() && p < bl.len() && al[p] == bl[p] {
        p += 1;
    }
    let mut s = 0;
    while s < al.len() - p && s < bl.len() - p && al[al.len() - 1 - s] == bl[bl.len() - 1 - s] {
        s += 1;
    }
    let (ma, mb) = (&al[p..al.len() - s], &bl[p..bl.len() - s]);
    let mut out: Vec<(Tag, String)> = al[..p].iter().map(|l| (Tag::Eq, l.to_string())).collect();
    let (n, m) = (ma.len(), mb.len());
    if n == 0 || m == 0 || n * m > MAX_DP_CELLS {
        out.extend(ma.iter().map(|l| (Tag::Del, l.to_string())));
        out.extend(mb.iter().map(|l| (Tag::Add, l.to_string())));
    } else {
        let w = m + 1;
        let mut t = vec![0u32; (n + 1) * w];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * w + j] = if ma[i] == mb[j] { t[(i + 1) * w + j + 1] + 1 } else { t[(i + 1) * w + j].max(t[i * w + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if ma[i] == mb[j] {
                out.push((Tag::Eq, ma[i].to_string()));
                i += 1;
                j += 1;
            } else if t[(i + 1) * w + j] >= t[i * w + j + 1] {
                out.push((Tag::Del, ma[i].to_string()));
                i += 1;
            } else {
                out.push((Tag::Add, mb[j].to_string()));
                j += 1;
            }
        }
        out.extend(ma[i..].iter().map(|l| (Tag::Del, l.to_string())));
        out.extend(mb[j..].iter().map(|l| (Tag::Add, l.to_string())));
    }
    out.extend(al[al.len() - s..].iter().map(|l| (Tag::Eq, l.to_string())));
    out
}

/// The diff as the page wants it: changed lines with `context` unchanged lines around them, the rest as `{"t":"gap","n":lines}`.
/// Returns (lines, added characters, removed characters, cut-short).
pub fn compact_diff(ops: &[(Tag, String)], context: usize) -> (Vec<Value>, usize, usize, bool) {
    let n = ops.len();
    let mut keep = vec![false; n];
    for (i, (t, _)) in ops.iter().enumerate() {
        if *t != Tag::Eq {
            for k in i.saturating_sub(context)..(i + context + 1).min(n) {
                keep[k] = true;
            }
        }
    }
    let (mut a_no, mut b_no) = (0usize, 0usize);
    let (mut added, mut removed) = (0usize, 0usize);
    let mut lines: Vec<Value> = vec![];
    let mut gap = 0usize;
    let mut cut = false;
    for (i, (t, text)) in ops.iter().enumerate() {
        match t {
            Tag::Eq => {
                a_no += 1;
                b_no += 1;
            }
            Tag::Del => {
                a_no += 1;
                removed += text.chars().count();
            }
            Tag::Add => {
                b_no += 1;
                added += text.chars().count();
            }
        }
        if !keep[i] {
            gap += 1;
            continue;
        }
        if gap > 0 {
            lines.push(json!({"t": "gap", "n": gap}));
            gap = 0;
        }
        if lines.len() >= MAX_DIFF_LINES {
            cut = true;
            continue;
        }
        lines.push(match t {
            Tag::Eq => json!({"t": "eq", "x": text, "a": a_no, "b": b_no}),
            Tag::Del => json!({"t": "del", "x": text, "a": a_no}),
            Tag::Add => json!({"t": "add", "x": text, "b": b_no}),
        });
    }
    if gap > 0 {
        lines.push(json!({"t": "gap", "n": gap}));
    }
    (lines, added, removed, cut)
}

/// "+120/-30" style count of what changed between two strings: what lies between their common start and common end
fn edit_extent(a: &str, b: &str) -> (usize, usize) {
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut p = 0;
    while p < ac.len() && p < bc.len() && ac[p] == bc[p] {
        p += 1;
    }
    let mut s = 0;
    while s < ac.len() - p && s < bc.len() - p && ac[ac.len() - 1 - s] == bc[bc.len() - 1 - s] {
        s += 1;
    }
    (bc.len() - p - s, ac.len() - p - s)
}

// ── reading ────────────────────────────────────────────────────────────────────────────────────────────────────────

/// One state of an entity (a revision or the current row): the tracked fields as strings (NULL = "")
#[derive(Clone)]
pub struct State {
    pub fields: Vec<(String, String)>,
}

fn text_of(v: &Sql) -> String {
    match v {
        Sql::Text(t) => t.clone(),
        Sql::Integer(i) => i.to_string(),
        Sql::Real(f) => f.to_string(),
        _ => String::new(),
    }
}

fn state_from(vals: &[Sql]) -> State {
    State { fields: TRACKED.iter().enumerate().map(|(i, c)| (c.to_string(), norm(c, &vals[i]))).collect() }
}

fn show(col: &str, v: &str) -> String {
    match col {
        "visible_to_players" => if v == "0" || v.is_empty() { "GM only".into() } else { "Visible to players".into() },
        "rag_priority" => if v == "1" { "AI priority: high".into() } else { "AI priority: normal".into() },
        _ => v.to_string(),
    }
}

/// Put the entity back to what revision `rev` saved (the current state is saved first as a "Restore" revision, as the Restore route does). The CALLER owns the
/// transaction. Err says why not: no such revision, or one that was cut short when it was saved.
pub fn restore_revision(db: &Connection, entity_id: i64, world_id: i64, rev: i64) -> Result<i64, &'static str> {
    let Some((vals, _, truncated, _)) = revision_values(db, entity_id, rev) else { return Err("that revision is gone") };
    if truncated != 0 {
        return Err("that revision was cut short when it was saved");
    }
    let new_rev = snapshot(db, entity_id, SRC_RESTORE, false).ok_or("the current state could not be saved first")?;
    let sets: Vec<String> = TRACKED.iter().enumerate().map(|(i, c)| format!("{c} = ?{}", i + 1)).collect();
    let mut all: Vec<Sql> = vals;
    all.push(Sql::Text(crate::orm::now_stamp()));
    all.push(Sql::Integer(entity_id));
    all.push(Sql::Integer(world_id));
    let sql = format!("UPDATE entities SET {}, updated_at = ?{} WHERE id = ?{} AND world_id = ?{}", sets.join(", "), TRACKED.len() + 1, TRACKED.len() + 2, TRACKED.len() + 3);
    db.execute(&sql, rusqlite::params_from_iter(all.iter())).map_err(|_| "the entity could not be written")?;
    crate::originals::revive_entity(db, entity_id);
    Ok(new_rev)
}

fn revision_values(db: &Connection, entity_id: i64, rev: i64) -> Option<(Vec<Sql>, String, i64, String)> {
    let sql = format!("SELECT {}, source, truncated, created_at FROM entity_revisions WHERE entity_id = ?1 AND rev = ?2", TRACKED.join(", "));
    db.query_row(&sql, params![entity_id, rev], |r| {
        let mut vals = vec![];
        for i in 0..TRACKED.len() {
            vals.push(r.get::<_, Sql>(i)?);
        }
        Ok((vals, r.get(TRACKED.len())?, r.get(TRACKED.len() + 1)?, r.get(TRACKED.len() + 2)?))
    })
    .optional()
    .ok()
    .flatten()
}

/// A short "body +120/-30 chars" style description of how `after` differs from `before` (empty when they are the same)
pub fn change_summary(before: &State, after: &State) -> String {
    let mut parts: Vec<String> = vec![];
    for ((col, a), (_, b)) in before.fields.iter().zip(after.fields.iter()) {
        if a == b {
            continue;
        }
        let label = field_label(col).to_lowercase();
        if matches!(col.as_str(), "body" | "summary" | "roleplay_personality" | "custom_fields_json") {
            let (add, del) = edit_extent(a, b);
            parts.push(format!("{label} +{add}/-{del} chars"));
        } else {
            parts.push(format!("{label} changed"));
        }
    }
    if parts.len() > 3 {
        let more = parts.len() - 3;
        parts.truncate(3);
        parts.push(format!("+{more} more"));
    }
    parts.join(", ")
}

fn field_diffs(from: &State, to: &State) -> Value {
    let mut changes = vec![];
    for ((col, a), (_, b)) in from.fields.iter().zip(to.fields.iter()) {
        if a == b {
            continue;
        }
        let ops = diff_lines(&show(col, a), &show(col, b));
        let (lines, added, removed, cut) = compact_diff(&ops, 2);
        changes.push(json!({"field": col, "label": field_label(col), "added": added, "removed": removed, "lines": lines, "cut": cut}));
    }
    Value::Array(changes)
}

// ── routes ─────────────────────────────────────────────────────────────────────────────────────────────────────────

enum Route {
    List(i64),
    One(i64, i64),
    Diff(i64, i64),
    Restore(i64, i64),
    Delete(i64, i64),
}

fn parse(method: &Method, path: &str) -> Option<Route> {
    let rest = path.strip_prefix("/api/entity/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    let num = |s: &str| -> Option<i64> { (!s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten() };
    match (method.as_str(), parts.as_slice()) {
        ("GET", [e, "revisions"]) => Some(Route::List(num(e)?)),
        ("GET", [e, "revisions", r]) => Some(Route::One(num(e)?, num(r)?)),
        ("GET", [e, "revisions", r, "diff"]) => Some(Route::Diff(num(e)?, num(r)?)),
        ("POST", [e, "revisions", r, "restore"]) => Some(Route::Restore(num(e)?, num(r)?)),
        ("POST", [e, "revisions", r, "delete"]) => Some(Route::Delete(num(e)?, num(r)?)),
        _ => None,
    }
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse(method, path).is_some()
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

fn query_param(uri: &axum::http::Uri, key: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

fn blocking(cfg: &Config, route: Route, method: &Method, uri: &axum::http::Uri, headers: &axum::http::HeaderMap, body: &[u8]) -> Response<Body> {
    let Some(db) = writes::open(cfg) else { return detail(StatusCode::SERVICE_UNAVAILABLE, "Database unavailable") };
    let Some(actor) = writes::actor_for(&db, cfg, method.as_str(), uri, headers, now_secs() as u64, None) else {
        return detail(StatusCode::UNAUTHORIZED, "Authentication required");
    };
    if !di::actor_is_gm(&db, actor.user_id) {
        return detail(StatusCode::FORBIDDEN, "GM access required");
    }
    if !ensured(&db) {
        return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not prepare the history table");
    }
    let wid = actor.world_id;
    let eid = match route {
        Route::List(e) | Route::One(e, _) | Route::Diff(e, _) | Route::Restore(e, _) | Route::Delete(e, _) => e,
    };
    let current: Option<(i64, Vec<Sql>, String, String)> = {
        let sql = format!("SELECT world_id, {}, COALESCE(updated_at, ''), name FROM entities WHERE id = ?1", TRACKED.join(", "));
        db.query_row(&sql, [eid], |r| {
            let mut vals = vec![];
            for i in 0..TRACKED.len() {
                vals.push(r.get::<_, Sql>(i + 1)?);
            }
            Ok((r.get::<_, i64>(0)?, vals, r.get::<_, String>(TRACKED.len() + 1)?, r.get::<_, String>(TRACKED.len() + 2)?))
        })
        .optional()
        .ok()
        .flatten()
    };
    let Some((ent_world, cur_vals, updated_at, ent_name)) = current else { return detail(StatusCode::NOT_FOUND, "No such entity") };
    if ent_world != wid {
        return detail(StatusCode::NOT_FOUND, "No such entity in this world");
    }
    let cur_state = state_from(&cur_vals);
    let input: Map<String, Value> = if body.is_empty() {
        Map::new()
    } else {
        match serde_json::from_slice::<Value>(body) {
            Ok(Value::Object(m)) => m,
            _ => return detail(StatusCode::BAD_REQUEST, "Send a JSON object"),
        }
    };
    let no_rev = || detail(StatusCode::NOT_FOUND, "No such revision (it may have been pruned)");
    match route {
        Route::List(_) => {
            let mut st = match db.prepare("SELECT rev, source, created_at, truncated, name, length(COALESCE(body,'')) FROM entity_revisions WHERE entity_id = ?1 ORDER BY rev DESC") {
                Ok(s) => s,
                Err(_) => return detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not read the history"),
            };
            let rows: Vec<(i64, String, String, i64, Option<String>, i64)> =
                st.query_map([eid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).map(|m| m.filter_map(Result::ok).collect()).unwrap_or_default();
            let mut out = vec![];
            // each revision is described by how the state that REPLACED it differs: the next newer revision, or for the newest the entity as it is now
            let mut newer: State = cur_state.clone();
            for (rev, source, at, truncated, name, body_len) in rows {
                let st_rev = revision_values(&db, eid, rev).map(|v| state_from(&v.0));
                let summary = st_rev.as_ref().map(|s| change_summary(s, &newer)).unwrap_or_default();
                if let Some(s) = st_rev {
                    newer = s;
                }
                out.push(json!({"rev": rev, "source": source, "created_at": at, "truncated": truncated != 0, "name": name.unwrap_or_default(), "body_chars": body_len, "change": summary}));
            }
            reply(StatusCode::OK, &json!({"ok": true, "entity": {"id": eid, "name": ent_name, "updated_at": updated_at}, "count": out.len(), "max": MAX_REVISIONS, "revisions": out}))
        }
        Route::One(_, rev) => {
            let Some((vals, source, truncated, at)) = revision_values(&db, eid, rev) else { return no_rev() };
            let mut fields = Map::new();
            for (i, c) in TRACKED.iter().enumerate() {
                fields.insert(c.to_string(), match &vals[i] {
                    Sql::Integer(n) if INT_COLS.contains(c) => json!(*n != 0),
                    Sql::Null => Value::Null,
                    v => json!(text_of(v)),
                });
            }
            reply(StatusCode::OK, &json!({"ok": true, "rev": rev, "source": source, "created_at": at, "truncated": truncated != 0, "fields": fields, "current_updated_at": updated_at}))
        }
        Route::Diff(_, rev) => {
            let Some((vals, _, _, _)) = revision_values(&db, eid, rev) else { return no_rev() };
            let from = state_from(&vals);
            let (to, to_label) = match query_param(uri, "to").as_deref() {
                None | Some("") | Some("current") => (cur_state, json!("current")),
                Some(n) => match n.parse::<i64>().ok().and_then(|r| revision_values(&db, eid, r).map(|v| (r, v))) {
                    Some((r, v)) => (state_from(&v.0), json!(r)),
                    None => return detail(StatusCode::NOT_FOUND, "No such revision to compare with"),
                },
            };
            let changes = field_diffs(&from, &to);
            let same = changes.as_array().is_none_or(|c| c.is_empty());
            reply(StatusCode::OK, &json!({"ok": true, "from": rev, "to": to_label, "same": same, "changes": changes, "summary": change_summary(&from, &to)}))
        }
        Route::Delete(_, rev) => match db.execute("DELETE FROM entity_revisions WHERE entity_id = ?1 AND rev = ?2", params![eid, rev]) {
            Ok(0) => no_rev(),
            Ok(_) => {
                let n: i64 = db.query_row("SELECT COUNT(*) FROM entity_revisions WHERE entity_id = ?1", [eid], |r| r.get(0)).unwrap_or(0);
                reply(StatusCode::OK, &json!({"ok": true, "deleted": rev, "count": n}))
            }
            Err(_) => detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not delete the revision"),
        },
        Route::Restore(_, rev) => {
            let Some((vals, _, truncated, _)) = revision_values(&db, eid, rev) else { return no_rev() };
            if truncated != 0 {
                return detail(StatusCode::CONFLICT, "That revision was cut short when it was saved (the text was too long), so it cannot be restored. You can still read it and copy from it.");
            }
            let force = input.get("force").and_then(Value::as_bool).unwrap_or(false);
            if !force {
                match input.get("expected").and_then(Value::as_str) {
                    None => return detail(StatusCode::BAD_REQUEST, "Send the page's `expected` updated_at (from the history list), or force:true"),
                    Some(e) if e != updated_at => {
                        let mut v = json!({"ok": false, "conflict": true, "current_updated_at": updated_at,
                            "detail": "This page was changed after you opened its history. Reload the history and look again, or restore anyway."});
                        v["entity_name"] = json!(ent_name);
                        return reply(StatusCode::CONFLICT, &v);
                    }
                    _ => {}
                }
            }
            if state_from(&vals).fields == cur_state.fields {
                return reply(StatusCode::OK, &json!({"ok": true, "changed": false, "detail": "The page already says exactly that.", "updated_at": updated_at}));
            }
            if db.execute_batch("BEGIN IMMEDIATE").is_err() {
                return detail(StatusCode::SERVICE_UNAVAILABLE, "The database is busy; try again");
            }
            let done = (|| -> Option<(i64, String)> {
                let new_rev = snapshot(&db, eid, SRC_RESTORE, false)?;
                let now = crate::orm::now_stamp();
                let sets: Vec<String> = TRACKED.iter().enumerate().map(|(i, c)| format!("{c} = ?{}", i + 1)).collect();
                let mut all: Vec<Sql> = vals.clone();
                all.push(Sql::Text(now.clone()));
                all.push(Sql::Integer(eid));
                all.push(Sql::Integer(wid));
                let sql = format!("UPDATE entities SET {}, updated_at = ?{} WHERE id = ?{} AND world_id = ?{}", sets.join(", "), TRACKED.len() + 1, TRACKED.len() + 2, TRACKED.len() + 3);
                db.execute(&sql, rusqlite::params_from_iter(all.iter())).ok()?;
                crate::originals::revive_entity(&db, eid);
                Some((new_rev, now))
            })();
            match done {
                Some((new_rev, now)) => {
                    let _ = db.execute_batch("COMMIT");
                    reply(StatusCode::OK, &json!({"ok": true, "changed": true, "restored": rev, "new_revision": new_rev, "updated_at": now}))
                }
                None => {
                    let _ = db.execute_batch("ROLLBACK");
                    detail(StatusCode::INTERNAL_SERVER_ERROR, "The page could not be restored; nothing was changed")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ops(a: &str, b: &str) -> String {
        diff_lines(a, b).iter().map(|(t, l)| format!("{}{l}", match t { Tag::Eq => ' ', Tag::Add => '+', Tag::Del => '-' })).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn line_diff_marks_added_and_removed_lines() {
        assert_eq!(ops("a\nb\nc", "a\nB\nc"), " a|-b|+B| c");
        assert_eq!(ops("", "x"), "+x");
        assert_eq!(ops("x", ""), "-x");
        assert_eq!(ops("a\nb", "a\nb"), " a| b");
        assert_eq!(ops("a\nb\nc\nd", "a\nc\nd\ne"), " a|-b| c| d|+e");
    }

    #[test]
    fn compact_diff_keeps_context_and_counts_characters() {
        let a: String = (1..=20).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let b = a.replace("line 10", "line ten");
        let (lines, added, removed, cut) = compact_diff(&diff_lines(&a, &b), 2);
        assert!(!cut);
        assert_eq!((added, removed), (8, 7));
        assert_eq!(lines.first().unwrap()["t"], "gap");
        assert_eq!(lines.last().unwrap()["t"], "gap");
        assert_eq!(lines.iter().filter(|l| l["t"] == "eq").count(), 4);
    }

    #[test]
    fn edit_extent_ignores_the_unchanged_ends() {
        assert_eq!(edit_extent("hello world", "hello brave world"), (6, 0));
        assert_eq!(edit_extent("abc", "abc"), (0, 0));
    }
}
