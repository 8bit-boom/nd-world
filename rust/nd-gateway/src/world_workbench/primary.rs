//! Primary entities of a chat (docs/WORKBENCH_PRIMARY.md): the GM tags entities, and what is known of them goes into the material first, whole, ahead of the
//! retrieved passages. The tags are saved with the chat. What does not fit the window is named in the answer, never dropped in silence.
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{detail, now_secs, reply};

pub(super) const MAX_TAGS: usize = 8;
const RESULTS: usize = 20;

/// What became of the tagged entities in one answer
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Report {
    /// read whole
    pub used: Vec<String>,
    /// only the start was read: the name and the share of its text, in percent
    pub cut: Vec<(String, u32)>,
    /// did not fit at all
    pub left: Vec<String>,
    /// every tagged and mentioned entry, as the card shows it (focus.rs)
    pub entries: Vec<Read>,
}

/// One entry that was to be read
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Read {
    pub id: i64,
    pub name: String,
    /// "tagged" or "mentioned"
    pub how: String,
    /// how much of it was read, in percent: 100 all of it, 0 nothing
    pub pct: u32,
}

impl Report {
    pub(super) fn is_empty(&self) -> bool {
        self.used.is_empty() && self.cut.is_empty() && self.left.is_empty()
    }
    /// for the answer's detail line
    pub(super) fn note(&self) -> String {
        let mut out = vec![];
        for (name, pct) in &self.cut { out.push(format!("only the first {pct}% of {name} fitted")); }
        if !self.left.is_empty() { out.push(format!("{} did not fit the model's window", self.left.join(", "))); }
        out.join("; ")
    }
}

/// The ids of a request or a saved list: positive, once each, at most `MAX_TAGS`
pub(super) fn ids_of(v: Option<&Value>) -> Option<Vec<i64>> {
    let mut out: Vec<i64> = vec![];
    for id in v?.as_array()?.iter().filter_map(Value::as_i64).filter(|n| *n > 0) {
        if !out.contains(&id) { out.push(id); }
    }
    out.truncate(MAX_TAGS);
    Some(out)
}

pub(super) fn head(db: &Connection, wid: i64, id: i64) -> Option<(String, String, String)> {
    db.query_row(&format!("SELECT name, kind, COALESCE(aliases,'') FROM entities WHERE id=?1 AND world_id=?2 AND {}", crate::campaign_summary::NOT_SUMMARY_SQL), params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten()
}

/// The chips of a list of ids: an entity that was deleted since is left out
pub(super) fn chips(db: &Connection, wid: i64, ids: &[i64]) -> Vec<Value> {
    ids.iter().filter_map(|id| head(db, wid, *id).map(|(name, kind, _)| json!({"id": id, "name": name, "kind": kind}))).collect()
}

/// Every id must be an entity of this world
pub(super) fn all_here(db: &Connection, wid: i64, ids: &[i64]) -> bool {
    ids.iter().all(|id| head(db, wid, *id).is_some())
}

pub(super) fn saved(db: &Connection, wid: i64, pid: i64, cid: i64) -> Vec<i64> {
    let raw: String = db.query_row("SELECT COALESCE(primary_json,'[]') FROM ai_project_chats WHERE id=?1 AND project_id=?2 AND world_id=?3", params![cid, pid, wid], |r| r.get(0)).unwrap_or_default();
    ids_of(serde_json::from_str::<Value>(&raw).ok().as_ref()).unwrap_or_default()
}

/// False when there is no such chat in the project
pub(super) fn save(db: &Connection, wid: i64, pid: i64, cid: i64, ids: &[i64]) -> bool {
    db.execute("UPDATE ai_project_chats SET primary_json=?1, updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5", params![json!(ids).to_string(), now_secs(), cid, pid, wid]).unwrap_or(0) > 0
}

/// `POST /api/ai/projects/{pid}/chats/{cid}/primary` `{ids: [...]}`
pub(super) fn save_route(db: &Connection, wid: i64, pid: i64, cid: i64, input: &serde_json::Map<String, Value>) -> Response<Body> {
    // `not`: a mentioned entry the GM does not want read ("Not this one"), kept with the chat
    if let Some(not) = input.get("not").and_then(Value::as_i64) {
        let mut skip = super::focus::chat_skips(db, wid, pid, cid);
        if !skip.contains(&not) { skip.push(not); }
        if !super::focus::save_chat_skips(db, wid, pid, cid, &skip) { return detail(StatusCode::NOT_FOUND, "No such chat"); }
        if input.get("ids").is_none() { return reply(StatusCode::OK, &json!({"ok": true, "not": skip})); }
    }
    let Some(ids) = ids_of(input.get("ids")) else { return detail(StatusCode::UNPROCESSABLE_ENTITY, "ids must be a list") };
    if !all_here(db, wid, &ids) { return detail(StatusCode::NOT_FOUND, "No such entry in this world"); }
    if !save(db, wid, pid, cid, &ids) { return detail(StatusCode::NOT_FOUND, "No such chat"); }
    reply(StatusCode::OK, &json!({"ok": true, "primary": chips(db, wid, &ids)}))
}

/// How well an entry's name or one of its other names matches `q`, in Latin or Cyrillic spelling: (rank, the other name that matched, if it was one).
/// The rank is lowest for the best: the whole name, then its start, then anywhere; a name before an other name. None: no match.
pub(crate) fn name_match(name: &str, aliases: &str, q: &str) -> Option<(u8, Option<String>)> {
    // both sides in the match form (nd-render plain.rs): "moerte" finds the name written under marks or in fraktur
    let (low, key) = (nd_render::plain::skeleton(q.trim()), super::put::search_key(q));
    std::iter::once(name).chain(aliases.split([',', ';'])).map(str::trim).enumerate().filter(|(_, n)| !n.is_empty()).filter_map(|(i, n)| {
        let (l, k) = (nd_render::plain::skeleton(n), super::put::search_key(n));
        let base = if l == low { 0 } else if l.starts_with(&low) || (!key.is_empty() && k.starts_with(&key)) { 1 } else if l.contains(&low) || (!key.is_empty() && k.contains(&key)) { 2 } else { return None };
        Some((base * 2 + u8::from(i > 0), (i > 0).then(|| n.to_string())))
    }).min_by_key(|x| x.0)
}

/// `GET /api/ai/projects/{pid}/tag-entities?q=`: every entity of the world, by name or other name, in Latin or Cyrillic spelling
pub(super) fn search(db: &Connection, wid: i64, q: &str) -> Response<Body> {
    let rows: Vec<(i64, String, String, String)> = db.prepare(&format!("SELECT id, name, kind, COALESCE(aliases,'') FROM entities WHERE world_id=?1 AND {} ORDER BY name", crate::campaign_summary::NOT_SUMMARY_SQL))
        .and_then(|mut s| s.query_map(params![wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    let mut found: Vec<(u8, String, Value)> = rows.into_iter().filter_map(|(id, name, kind, aliases)| {
        let rank = if q.trim().is_empty() { 3 } else { name_match(&name, &aliases, q)?.0 };
        Some((rank, nd_render::plain::skeleton(&name), json!({"id": id, "name": name, "kind": kind, "aliases": aliases})))
    }).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    reply(StatusCode::OK, &json!({"ok": true, "entities": found.into_iter().take(RESULTS).map(|x| x.2).collect::<Vec<_>>()}))
}
