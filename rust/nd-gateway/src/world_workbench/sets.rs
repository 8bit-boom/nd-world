//! A set of drafts that know each other (docs/WORKBENCH_TOOLS.md, "Sets"): connections between drafts made together, the duplicate stop of
//! "Apply all", and the undo of everything one Apply all made.
//!
//! A connection names its target. When the target is another draft that is still waiting, the connection is remembered on the applied change
//! (`checks.waiting_links`) and made when that draft is applied, so the order of applying does not matter. A connection is bound to a draft by the draft's id;
//! a name two drafts share is never guessed. A connection made between two drafts is recorded as written by both, so undoing either removes it.
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::types::Value as Sql;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::{detail, drafts, now_secs, reply};
use crate::doc_import::dupes;

/// Another draft of the project that waits, or was applied while the draft being looked at was already there
struct Peer {
    change: i64,
    /// the draft's name first, then its other names
    names: Vec<String>,
    /// the entry it made (or was merged into), once applied
    entity: Option<i64>,
}

/// What a draft's connections may point at besides the world as it is
pub(crate) struct Scope {
    change: i64,
    peers: Vec<Peer>,
}

/// Where one connection goes
pub(crate) enum Link {
    /// an entry that exists; `peer`: the draft of this set that made it
    Entity { id: i64, peer: Option<i64> },
    /// a draft that is still waiting
    Waiting(i64),
    /// two drafts of the set have that name
    Ambiguous,
    Unknown,
}

fn checks_of(db: &Connection, cid: i64) -> Map<String, Value> {
    let raw: String = db.query_row("SELECT COALESCE(checks_json,'') FROM ai_project_changes WHERE id=?1", params![cid], |r| r.get(0)).unwrap_or_default();
    serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn save_checks(db: &Connection, cid: i64, checks: Map<String, Value>) {
    let _ = db.execute("UPDATE ai_project_changes SET checks_json=?1 WHERE id=?2", params![Value::Object(checks).to_string(), cid]);
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
}

fn entity_exists(db: &Connection, wid: i64, id: i64) -> bool {
    db.query_row("SELECT 1 FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |_| Ok(())).is_ok()
}

impl Scope {
    /// The scope of change `cid` (0: a draft that is being staged now)
    pub(crate) fn of(db: &Connection, wid: i64, pid: i64, cid: i64) -> Scope {
        let since: i64 = db.query_row("SELECT created_at FROM ai_project_changes WHERE id=?1", params![cid], |r| r.get(0)).unwrap_or_else(|_| now_secs());
        let rows: Vec<(i64, String, String, String, String)> = db.prepare(
            "SELECT id, status, payload_json, result_ref, COALESCE(checks_json,'') FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND kind='entity' AND id<>?3 AND (status IN ('draft','error') OR (status='applied' AND updated_at>=?4)) AND (action='create' OR checks_json LIKE '%\"retargeted\"%') ORDER BY id")
            .and_then(|mut s| s.query_map(params![pid, wid, cid, since], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.flatten().collect())).unwrap_or_default();
        let peers = rows.into_iter().filter_map(|(change, status, payload, result, _)| {
            let p: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
            let mut names = vec![p["name"].as_str().unwrap_or("").trim().to_string()];
            names.extend(drafts::list_of(p.get("aliases"), 40, drafts::MAX_ALIAS_LEN));
            let entity = if status == "applied" {
                // an applied draft whose entry is gone is nothing to connect to
                Some(result.parse::<i64>().ok().filter(|id| entity_exists(db, wid, *id))?)
            } else {
                None
            };
            Some(Peer { change, names, entity })
        }).collect();
        Scope { change: cid, peers }
    }

    fn peer_link(&self, p: &Peer) -> Link {
        match p.entity {
            Some(id) => Link::Entity { id, peer: Some(p.change) },
            None => Link::Waiting(p.change),
        }
    }

    fn maker(&self, id: i64) -> Option<i64> {
        self.peers.iter().find(|p| p.entity == Some(id)).map(|p| p.change)
    }

    /// The drafts whose name matches, at the best level any of them matches: the name, then another name, then the normalised name
    fn named(&self, to: &str) -> Vec<&Peer> {
        let (low, norm) = (to.to_lowercase(), dupes::norm_name(to));
        let level = |p: &Peer| -> Option<u8> {
            p.names.iter().enumerate().filter(|(_, n)| !n.is_empty()).filter_map(|(i, n)| {
                if n.to_lowercase() == low { Some(u8::from(i > 0)) } else if !norm.is_empty() && dupes::norm_name(n) == norm { Some(2) } else { None }
            }).min()
        };
        let best = self.peers.iter().filter_map(level).min();
        self.peers.iter().filter(|p| best.is_some() && level(p) == best).collect()
    }

    /// Where the connection `rel` (`{to, to_id?, to_change?}`) goes
    pub(crate) fn find(&self, db: &Connection, wid: i64, existing: &[dupes::Existing], rel: &Value) -> Link {
        let id_of = |k: &str| rel.get(k).and_then(Value::as_i64).filter(|n| *n > 0);
        if let Some(id) = id_of("to_id").filter(|t| existing.iter().any(|e| e.id == *t)) {
            return Link::Entity { id, peer: self.maker(id) };
        }
        if let Some(change) = id_of("to_change").filter(|c| *c != self.change) {
            if let Some(p) = self.peers.iter().find(|p| p.change == change) {
                return self.peer_link(p);
            }
            // applied before this draft was made
            let made: Option<i64> = db.query_row("SELECT result_ref FROM ai_project_changes WHERE id=?1 AND world_id=?2 AND kind='entity' AND status='applied'", params![change, wid], |r| r.get::<_, String>(0)).ok().and_then(|r| r.parse().ok());
            if let Some(id) = made.filter(|id| entity_exists(db, wid, *id)) {
                return Link::Entity { id, peer: None };
            }
        }
        let to = rel.get("to").and_then(Value::as_str).unwrap_or("").trim();
        if to.is_empty() {
            return Link::Unknown;
        }
        // an entry that was there before the set wins over a draft of the same name
        let before: Vec<dupes::Existing> = existing.iter().filter(|e| self.maker(e.id).is_none()).cloned().collect();
        if let Some(id) = drafts::resolve_name(&before, to) {
            return Link::Entity { id, peer: None };
        }
        match self.named(to).as_slice() {
            [] => drafts::resolve_name(existing, to).map_or(Link::Unknown, |id| Link::Entity { id, peer: self.maker(id) }),
            [one] => self.peer_link(one),
            _ => Link::Ambiguous,
        }
    }
}

fn add_relation_ids(db: &Connection, cid: i64, rids: &[i64]) {
    let mut checks = checks_of(db, cid);
    let Some(applied) = checks.get_mut("applied").and_then(Value::as_object_mut) else { return };
    let mut all = ids(applied.get("relations").unwrap_or(&Value::Null));
    for r in rids {
        if !all.contains(r) {
            all.push(*r);
        }
    }
    applied.insert("relations".into(), json!(all));
    save_checks(db, cid, checks);
}

/// The connections a draft made to entries of its set belong to those drafts too: `(peer change, relation id)`
pub(super) fn share(db: &Connection, shared: &[(i64, i64)]) {
    for (peer, rid) in shared {
        // (an update's undo removes only connections that start at its own entry, so only a created entry needs them)
        if db.query_row("SELECT 1 FROM ai_project_changes WHERE id=?1 AND action='create'", params![peer], |_| Ok(())).is_ok() {
            add_relation_ids(db, *peer, &[*rid]);
        }
    }
}

/// Draft `cid` was applied as entry `entity`: make the connections that were waiting for it
pub(super) fn complete(db: &Connection, wid: i64, pid: i64, cid: i64, entity: i64, created: bool) {
    let rows: Vec<(i64, String)> = db.prepare("SELECT id, result_ref FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND status='applied' AND id<>?3 AND checks_json LIKE '%\"waiting_links\"%'")
        .and_then(|mut s| s.query_map(params![pid, wid, cid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    for (source, result) in rows {
        let Ok(from) = result.parse::<i64>() else { continue };
        let checks = checks_of(db, source);
        let links = checks.get("waiting_links").and_then(Value::as_array).cloned().unwrap_or_default();
        let (mine, other): (Vec<Value>, Vec<Value>) = links.into_iter().partition(|l| l["change"].as_i64() == Some(cid));
        if mine.is_empty() || !entity_exists(db, wid, from) {
            continue;
        }
        let mut made = Vec::new();
        for l in mine {
            let ty = l["type"].as_str().filter(|t| !t.is_empty()).unwrap_or("related to");
            let there = db.query_row("SELECT 1 FROM entity_relations WHERE world_id=?1 AND source_id=?2 AND target_id=?3 AND lower(relation)=lower(?4)", params![wid, from, entity, ty], |_| Ok(())).is_ok();
            if from == entity || there {
                continue;
            }
            made.extend(crate::orm::insert(db, "entity_relations", &[("world_id", Sql::Integer(wid)), ("source_id", Sql::Integer(from)), ("target_id", Sql::Integer(entity)), ("relation", Sql::Text(ty.to_string()))]));
        }
        let mut checks = checks_of(db, source);
        if other.is_empty() { checks.remove("waiting_links"); } else { checks.insert("waiting_links".into(), Value::Array(other)); }
        save_checks(db, source, checks);
        add_relation_ids(db, source, &made);
        if created {
            add_relation_ids(db, cid, &made);
        }
    }
}

/// Forget recorded connections that no longer exist, so a row number used again is never taken for ours
pub(super) fn prune(db: &Connection, wid: i64, pid: i64) {
    let rows: Vec<i64> = db.prepare("SELECT id FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND status='applied' AND checks_json LIKE '%\"relations\"%'")
        .and_then(|mut s| s.query_map(params![pid, wid], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
    for cid in rows {
        let mut checks = checks_of(db, cid);
        let Some(applied) = checks.get_mut("applied").and_then(Value::as_object_mut) else { continue };
        let had = ids(applied.get("relations").unwrap_or(&Value::Null));
        let left: Vec<i64> = had.iter().copied().filter(|r| db.query_row("SELECT 1 FROM entity_relations WHERE id=?1", params![r], |_| Ok(())).is_ok()).collect();
        if left.len() != had.len() {
            applied.insert("relations".into(), json!(left));
            save_checks(db, cid, checks);
        }
    }
}

/// Why "Apply all" holds draft `cid` back: the world already has an entry with that name (the Entities tab's rule: the same name, another name of it,
/// or the same once normalised). The fresh list of duplicates is kept on the card. None: nothing stops it.
pub(super) fn held(db: &Connection, wid: i64, pid: i64, cid: i64) -> Option<Value> {
    let payload: String = db.query_row("SELECT payload_json FROM ai_project_changes WHERE id=?1 AND project_id=?2 AND world_id=?3 AND kind='entity' AND action='create' AND status IN ('draft','error')", params![cid, pid, wid], |r| r.get(0)).optional().ok().flatten()?;
    let payload = serde_json::from_str::<Value>(&payload).ok()?.as_object()?.clone();
    let hits = drafts::dupes(db, wid, pid, &payload, cid);
    let world: Vec<Value> = hits.iter().filter(|h| h.get("id").is_some()).cloned().collect();
    let sure = drafts::sure_duplicate(&world)?.clone();
    let mut checks = checks_of(db, cid);
    checks.insert("dupes".into(), json!(hits));
    save_checks(db, cid, checks);
    Some(json!({"duplicate": sure, "duplicates": world}))
}

/// Mark the changes one "Apply all" made as a set (two or more), in the order they were applied
pub(super) fn mark(db: &Connection, applied: &[i64]) {
    if applied.len() < 2 {
        return;
    }
    for (pos, cid) in applied.iter().enumerate() {
        let mut checks = checks_of(db, *cid);
        checks.insert("set".into(), json!(applied[0]));
        checks.insert("set_pos".into(), json!(pos));
        save_checks(db, *cid, checks);
    }
}

/// Was the record an applied change wrote edited since (so that an undo would overwrite those edits)? What the change wrote is compared, and for an update
/// also every field it kept, because an undo puts all of them back. Entities that a change created or updated are checked by their own undo.
pub(super) fn edited_since(db: &Connection, wid: i64, change: &Value) -> bool {
    let kind = change["kind"].as_str().unwrap_or("");
    let create = change["action"] == "create";
    let id = change["result_ref"].as_str().unwrap_or("").parse::<i64>().unwrap_or(0);
    let sql = match kind {
        "session" => "SELECT json_object('title', title, 'summary', COALESCE(summary,'')) FROM game_sessions WHERE id=?1 AND world_id=?2",
        "random_table" => "SELECT json_object('name', name, 'description', COALESCE(description,''), 'entries', json(COALESCE(NULLIF(entries_json,''),'[]'))) FROM random_tables WHERE id=?1 AND (world_id=?2 OR world_id IS NULL)",
        "quest" => "SELECT json_object('title', title, 'summary', COALESCE(summary,''), 'body', COALESCE(body,''), 'status', COALESCE(status,''), 'category', COALESCE(category,''), 'visible_to_players', COALESCE(visible_to_players,1)) FROM quests WHERE id=?1 AND world_id=?2",
        "fact" => "SELECT json_object('content', content, 'visible_to_players', COALESCE(visible_to_players,1)) FROM facts WHERE id=?1 AND world_id=?2",
        // (a rules draft that added a section is checked by its own undo)
        "rule" if !create => "SELECT json_object('rules_md', COALESCE(rules_md,'')) FROM worlds WHERE id=?2 AND ?1>=0",
        "entity_stats" => "SELECT json_object('body', COALESCE(body,''), 'custom_fields', json(COALESCE(NULLIF(custom_fields_json,''),'{}')), 'template_id', COALESCE(template_id,0)) FROM entities WHERE id=?1 AND world_id=?2",
        _ => return false,
    };
    let Some(now) = db.query_row(sql, params![id, wid], |r| r.get::<_, String>(0)).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return false };
    let (payload, before) = (&change["payload"], &change["before"]);
    // lists and objects are stored as text in some places: compared as values
    let value = |v: &Value| match v.as_str() {
        Some(s) if s.trim_start().starts_with(['[', '{']) => serde_json::from_str(s).unwrap_or_else(|_| json!(s.trim())),
        Some(s) => json!(s.trim()),
        None => v.clone(),
    };
    now.as_object().is_some_and(|now| now.iter().any(|(key, current)| {
        // (statistics that left the text alone: the undo keeps whatever the text is now)
        if kind == "entity_stats" && key == "body" && payload["body"] == before["body"] {
            return false;
        }
        let given = payload.get(key).filter(|v| !v.is_null());
        let kept = if key == "custom_fields" { before.get("custom_fields_json") } else { before.get(key) };
        // what a new record holds where the draft says nothing
        let default = || create.then(|| match key.as_str() { "summary" | "body" | "description" => Some(json!("")), "entries" => Some(json!([])), "status" => Some(json!("active")), "category" => Some(json!("main")), _ => None }).flatten();
        let Some(expected) = given.cloned().or_else(|| kept.cloned()).or_else(default) else { return false };
        let (current, expected) = match key.as_str() {
            "visible_to_players" if create => return false,
            "visible_to_players" => (json!(current.as_i64() != Some(0)), expected),
            "template_id" => (current.clone(), expected.as_str().and_then(|s| s.parse::<i64>().ok()).map_or(expected.clone(), |n| json!(n))),
            "entries" | "custom_fields" => (current.clone(), value(&expected)),
            _ => (json!(current.as_str().unwrap_or("").trim()), json!(expected.as_str().unwrap_or("").trim())),
        };
        current != expected
    }))
}

/// `POST …/changes/undo-set {set}`: take back everything of the set that is as Apply left it, last first. An entry that was edited since stays and is named.
pub(super) fn undo_set(db: &Connection, wid: i64, pid: i64, set: i64) -> Response<Body> {
    let rows: Vec<(i64, String, String, String, String)> = db.prepare("SELECT id, kind, action, result_ref, title FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND status='applied' AND checks_json<>'' AND json_extract(checks_json,'$.set')=?3")
        .and_then(|mut s| s.query_map(params![pid, wid, set], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    if rows.is_empty() {
        return detail(StatusCode::NOT_FOUND, "Nothing of that set is left to undo");
    }
    let mut members: Vec<(i64, (i64, String, String, String, String))> = rows.into_iter().map(|r| (checks_of(db, r.0).get("set_pos").and_then(Value::as_i64).unwrap_or(0), r)).collect();
    members.sort_by_key(|m| std::cmp::Reverse(m.0));
    // the connections the set wrote do not count against any of its entries
    let ours: Vec<i64> = members.iter().flat_map(|m| ids(&Value::Object(checks_of(db, m.1.0))["applied"]["relations"])).collect();
    let (mut undone, mut kept) = (Vec::new(), Vec::new());
    for (_, (cid, kind, action, result, title)) in members {
        let id = result.parse::<i64>().unwrap_or(0);
        let why: Vec<String> = if kind == "entity" && action == "create" {
            let mut applied = Value::Object(checks_of(db, cid))["applied"].clone();
            let mut all = ids(&applied["relations"]);
            all.extend(&ours);
            applied["relations"] = json!(all);
            let why = drafts::undo_blockers(db, id, &applied);
            if !why.is_empty() {
                why
            } else if drafts::delete_created(db, wid, id) && db.execute("UPDATE ai_project_changes SET status='undone', updated_at=?1 WHERE id=?2", params![now_secs(), cid]).is_ok() {
                vec![]
            } else {
                vec!["it could not be removed".into()]
            }
        } else {
            let (status, body) = super::response_json(super::undo_change(db, wid, pid, cid, false));
            if status.is_success() {
                vec![]
            } else {
                let listed: Vec<String> = body["reasons"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                if listed.is_empty() { vec![body["detail"].as_str().unwrap_or("it could not be undone").to_string()] } else { listed }
            }
        };
        if why.is_empty() {
            undone.push(cid);
        } else {
            let name: Option<String> = db.query_row("SELECT name FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).ok().filter(|_| kind == "entity");
            kept.push(json!({"id": cid, "name": name.unwrap_or(title), "reasons": why}));
        }
    }
    prune(db, wid, pid);
    let mut out = super::list_changes(db, wid, pid);
    out["undone"] = json!(undone);
    out["kept"] = json!(kept);
    reply(StatusCode::OK, &out)
}

/// What the review card shows about connections: on a waiting draft, where each one would go (`links`: "exists", "set", "ambiguous" or "missing"); on an
/// applied one, what still waits for another draft (`waiting`; `gone`: that draft was discarded or undone).
pub(super) fn annotate(db: &Connection, wid: i64, pid: i64, rows: &mut [Value]) {
    let mut existing: Option<Vec<dupes::Existing>> = None;
    for row in rows.iter_mut() {
        if row["kind"] != "entity" {
            continue;
        }
        let cid = row["id"].as_i64().unwrap_or(0);
        if row["status"] == "applied" {
            let waiting: Vec<Value> = row["checks"]["waiting_links"].as_array().into_iter().flatten().map(|l| {
                let status: String = db.query_row("SELECT status FROM ai_project_changes WHERE id=?1", params![l["change"].as_i64().unwrap_or(0)], |r| r.get(0)).unwrap_or_default();
                let mut l = l.clone();
                l["gone"] = json!(!matches!(status.as_str(), "draft" | "error"));
                l
            }).collect();
            if !waiting.is_empty() {
                row["waiting"] = json!(waiting);
            }
            continue;
        }
        if row["status"] != "draft" && row["status"] != "error" {
            continue;
        }
        let Some(rels) = row["payload"]["relations"].as_array().filter(|a| !a.is_empty()).cloned() else { continue };
        let existing = existing.get_or_insert_with(|| dupes::existing_of(db, wid));
        let scope = Scope::of(db, wid, pid, cid);
        let name_of = |id: i64| existing.iter().find(|e| e.id == id).map(|e| e.name.clone()).unwrap_or_default();
        let links: Vec<Value> = rels.iter().map(|r| {
            let base = json!({"to": r["to"].as_str().unwrap_or(""), "type": r["type"].as_str().unwrap_or("")});
            let mut l = base;
            match scope.find(db, wid, existing, r) {
                Link::Entity { id, .. } => { l["state"] = json!("exists"); l["id"] = json!(id); l["name"] = json!(name_of(id)); }
                Link::Waiting(change) => { l["state"] = json!("set"); l["change"] = json!(change); }
                Link::Ambiguous => l["state"] = json!("ambiguous"),
                Link::Unknown => l["state"] = json!("missing"),
            }
            l
        }).collect();
        row["links"] = json!(links);
    }
}
