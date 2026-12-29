//! Primary entities of a chat (docs/WORKBENCH_PRIMARY.md): the GM tags entities, and what is known of them goes into the material first, whole, ahead of the
//! retrieved passages. The tags are saved with the chat. What does not fit the window is named in the answer, never dropped in silence.
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{clean, detail, media, now_secs, reply};

pub(super) const MAX_TAGS: usize = 8;
const RESULTS: usize = 20;
/// A cut entry shorter than this says too little to be worth sending
const MIN_CUT_TOKENS: i64 = 200;
const CUT_NOTE: &str = "\n[Cut here: the rest of this entry did not fit]";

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

fn head(db: &Connection, wid: i64, id: i64) -> Option<(String, String, String)> {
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
    let Some(ids) = ids_of(input.get("ids")) else { return detail(StatusCode::UNPROCESSABLE_ENTITY, "ids must be a list") };
    if !all_here(db, wid, &ids) { return detail(StatusCode::NOT_FOUND, "No such entry in this world"); }
    if !save(db, wid, pid, cid, &ids) { return detail(StatusCode::NOT_FOUND, "No such chat"); }
    reply(StatusCode::OK, &json!({"ok": true, "primary": chips(db, wid, &ids)}))
}

/// `GET /api/ai/projects/{pid}/tag-entities?q=`: every entity of the world, by name or other name, in Latin or Cyrillic spelling
pub(super) fn search(db: &Connection, wid: i64, q: &str) -> Response<Body> {
    let rows: Vec<(i64, String, String, String)> = db.prepare(&format!("SELECT id, name, kind, COALESCE(aliases,'') FROM entities WHERE world_id=?1 AND {} ORDER BY name", crate::campaign_summary::NOT_SUMMARY_SQL))
        .and_then(|mut s| s.query_map(params![wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    let (low, key) = (q.trim().to_lowercase(), super::put::search_key(q));
    let mut found: Vec<(u8, String, Value)> = rows.into_iter().filter_map(|(id, name, kind, aliases)| {
        let rank = if low.is_empty() { 3 } else {
            std::iter::once(name.as_str()).chain(aliases.split(',')).enumerate().filter_map(|(i, n)| {
                let (l, k) = (n.trim().to_lowercase(), super::put::search_key(n));
                let base = if l == low { 0 } else if l.starts_with(&low) || (!key.is_empty() && k.starts_with(&key)) { 1 } else if l.contains(&low) || (!key.is_empty() && k.contains(&key)) { 2 } else { return None };
                Some(base * 2 + u8::from(i > 0))
            }).min()?
        };
        Some((rank, name.to_lowercase(), json!({"id": id, "name": name, "kind": kind, "aliases": aliases})))
    }).collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    reply(StatusCode::OK, &json!({"ok": true, "entities": found.into_iter().take(RESULTS).map(|x| x.2).collect::<Vec<_>>()}))
}

/// What the chat reads of one entity, whole: names, summary, description, media texts, the stat block and what it is directly connected to
fn full_text(db: &Connection, wid: i64, id: i64, open_only: bool, media_text: &std::collections::HashMap<i64, String>, stats: &mut crate::entity_fields::Cache) -> Option<(String, String)> {
    let (name, kind, subtype, aliases, summary, body, tpl, cf): (String, String, String, String, String, String, i64, String) = db.query_row(
        "SELECT name, kind, COALESCE(subtype,''), COALESCE(aliases,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2",
        params![id, wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).optional().ok().flatten()?;
    let open = |t: String| if open_only { super::without_hidden(&t) } else { t };
    let mut parts = vec![format!("Name: {name}\nKind: {kind}{}", if subtype.is_empty() { String::new() } else { format!(" / {subtype}") })];
    if !aliases.trim().is_empty() { parts.push(format!("Other names: {aliases}")); }
    for (label, text) in [("Summary", open(summary)), ("Description", open(body))] {
        if !text.trim().is_empty() { parts.push(format!("{label}:\n{}", text.trim())); }
    }
    if let Some(m) = media_text.get(&id) { parts.push(open(m.clone())); }
    let fields = stats.text(db, tpl, &cf);
    if !fields.is_empty() { parts.push(format!("Stat block{}:\n{}", stats.name(db, tpl).map(|t| format!(" ({t})")).unwrap_or_default(), open(fields))); }
    let list = |sql: &str| -> Vec<String> {
        db.prepare(sql).and_then(|mut s| s.query_map(params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).map(|it| it.flatten()
            .map(|(rel, n, k)| if rel.trim().is_empty() { format!("- {n} ({k})") } else { format!("- {}: {n} ({k})", rel.trim()) }).collect())).unwrap_or_default()
    };
    let mut links = list("SELECT COALESCE(r.relation,''), e.name, e.kind FROM entity_relations r JOIN entities e ON e.id=r.target_id AND e.world_id=?2 WHERE r.source_id=?1 AND r.world_id=?2 ORDER BY r.id LIMIT 40");
    links.extend(list("SELECT COALESCE(r.relation,'') || ' (from them)', e.name, e.kind FROM entity_relations r JOIN entities e ON e.id=r.source_id AND e.world_id=?2 WHERE r.target_id=?1 AND r.world_id=?2 ORDER BY r.id LIMIT 40"));
    links.extend(list("SELECT '', e.name, e.kind FROM entities e WHERE e.world_id=?2 AND e.id IN (SELECT target_id FROM entity_links WHERE source_id=?1 UNION SELECT source_id FROM entity_links WHERE target_id=?1) ORDER BY e.name LIMIT 40"));
    links.dedup();
    if !links.is_empty() { parts.push(format!("Connections:\n{}", links.join("\n"))); }
    Some((format!("{name} ({kind})"), clean(&parts.join("\n\n"), 200_000)))
}

fn tokens_of(text: &str) -> i64 {
    (text.chars().count() as f64 / crate::ai::chars_per_token(text) as f64).ceil() as i64
}

/// The primary passages (`S1`…, in the order tagged) that fit `room` tokens, and what became of each tagged entity
pub(super) fn gather(db: &Connection, wid: i64, ids: &[i64], open_only: bool, room: i64) -> (Vec<Value>, Report, i64) {
    let (mut cites, mut report, mut spent) = (vec![], Report::default(), 0i64);
    if ids.is_empty() { return (cites, report, spent); }
    let media_text = media::corpus_texts(db, wid);
    let mut stats = crate::entity_fields::Cache::default();
    for id in ids {
        let Some((title, text)) = full_text(db, wid, *id, open_only, &media_text, &mut stats) else { continue };
        let name = head(db, wid, *id).map(|h| h.0).unwrap_or_else(|| title.clone());
        let need = tokens_of(&text);
        let excerpt = if need <= room - spent {
            report.used.push(name);
            text
        } else if room - spent >= MIN_CUT_TOKENS {
            let total = text.chars().count();
            let keep = (total as i64 * (room - spent - tokens_of(CUT_NOTE)).max(0) / need.max(1)) as usize;
            let start: String = text.chars().take(keep).collect();
            // end at a line when one is near
            let start = match start.rfind('\n') { Some(i) if i > start.len() * 3 / 4 => start[..i].to_string(), _ => start };
            report.cut.push((name, (start.chars().count() * 100 / total.max(1)) as u32));
            format!("{start}{CUT_NOTE}")
        } else {
            report.left.push(name);
            continue;
        };
        spent += tokens_of(&excerpt);
        cites.push(json!({"id": format!("S{}", cites.len() + 1), "title": title, "kind": "entity", "ref": id.to_string(), "excerpt": excerpt, "url": format!("/entity/{id}"), "primary": true}));
    }
    (cites, report, spent)
}

/// What the model is told about them
pub(super) fn instructions(count: usize, report: &Report) -> String {
    let mut out = String::new();
    if count > 0 {
        let labels: Vec<String> = (1..=count).map(|i| format!("[S{i}]")).collect();
        out = format!("\n\nPRIMARY SOURCES: {} are the entries the GM tagged. Base the answer on them and cite them; use the other passages only to fill what they lack, and where those disagree, the primary ones are right.", labels.join(", "));
    }
    if !report.cut.is_empty() || !report.left.is_empty() {
        let mut gone: Vec<String> = report.cut.iter().map(|(n, p)| format!("{n} (only the first {p}%)")).collect();
        gone.extend(report.left.iter().map(|n| format!("{n} (not at all)")));
        out.push_str(&format!(" Not all of the tagged entries fitted: {}. Do not guess what is missing; say so if it matters.", gone.join(", ")));
    }
    out
}
