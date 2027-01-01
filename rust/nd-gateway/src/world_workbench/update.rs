//! What an "update this entity" draft really does (docs/WORKBENCH_TOOLS.md, "Drafts").
//!
//! `plan` works out, from the entity as it is now and the draft's payload, what Apply would write: columns, template fields, connections and a GM note,
//! and a list of what it would NOT apply (`not_applied`, shown on the card before and after Apply). Nothing a draft holds is dropped without being on
//! that list. `apply` writes it in one savepoint and records exactly what it wrote, so `undo` takes back that and no more.
//! `merge` turns a "new entity" draft into such an update ("merge into this one instead").
//!
//! `not_applied` entries are `{code, name?, value?}`: the page words them in its own language (static/js/workbench-drafts.js).
use rusqlite::types::Value as Sql;
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};

use super::{drafts, sets};
use crate::doc_import::{apply as di_apply, dupes};

/// The columns an update writes, in the order history keeps them
const COLUMNS: [&str; 8] = ["name", "summary", "body", "subtype", "tags", "folder", "visible_to_players", "aliases"];

pub(crate) struct Plan {
    /// the entity with the draft applied, by column
    new: Map<String, Value>,
    /// the columns that differ from what the entity has
    pub columns: Vec<&'static str>,
    /// template field id → new value
    fields: Map<String, Value>,
    /// the template the entity has after (0 = none)
    template_id: i64,
    /// (target, relation, the draft of the set that made the target)
    relations: Vec<(i64, String, Option<i64>)>,
    /// connections to drafts that still wait: `{to, type, change}`
    pub waiting: Vec<Value>,
    note: Option<String>,
    pub not_applied: Vec<Value>,
}

fn left(code: &str, name: &str, value: &str) -> Value {
    let mut m = Map::new();
    m.insert("code".into(), json!(code));
    if !name.is_empty() { m.insert("name".into(), json!(name)); }
    if !value.is_empty() { m.insert("value".into(), json!(value)); }
    Value::Object(m)
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

fn fields_of(row: &Value) -> Map<String, Value> {
    row.get("custom_fields_json").and_then(Value::as_str).and_then(|s| serde_json::from_str::<Value>(s).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

fn kind_of(db: &Connection, wid: i64, id: i64) -> String {
    db.query_row("SELECT COALESCE(kind,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).unwrap_or_default()
}

/// The values the draft's fields give the template fields of this entity, and those no template field takes
fn matched(db: &Connection, wid: i64, id: i64, template: i64, payload: &Map<String, Value>, fields: &Map<String, Value>) -> (i64, Map<String, Value>, Vec<(String, String)>) {
    let slug = payload.get("template").and_then(Value::as_str).unwrap_or("");
    let chosen = Some(template).filter(|t| *t > 0).or_else(|| payload.get("template_id").and_then(Value::as_i64).filter(|t| di_apply::template_of_world(db, wid, *t)));
    let (found, values, none) = di_apply::match_fields_in(db, wid, &kind_of(db, wid, id), slug, chosen, fields);
    (if template > 0 { template } else { found.unwrap_or(0) }, values, none)
}

/// What applying `payload` to entity `id` would do. `auto`: the project applies by itself, so a draft never changes who sees the entity. None: no such entity.
pub(crate) fn plan(db: &Connection, wid: i64, id: i64, payload: &Map<String, Value>, auto: bool, scope: &sets::Scope) -> Option<Plan> {
    let old = drafts::entity_now(db, wid, id);
    let old_map = old.as_object()?;
    let mut new = old_map.clone();
    let mut not_applied = Vec::new();
    for k in ["name", "summary", "body", "subtype", "folder"] {
        if let Some(v) = payload.get(k).and_then(Value::as_str) {
            new.insert(k.into(), json!(v));
        }
    }
    // (WB-04) lists are united with what the entity has, unless the draft says `replace_lists`; a plain text value replaces as before
    let replace = payload.get("replace_lists").and_then(Value::as_bool).unwrap_or(false);
    for (k, each) in [("tags", 40), ("aliases", 80)] {
        let current = old[k].as_str().unwrap_or("");
        let value = match payload.get(k) {
            Some(Value::Array(_)) => Some(drafts::list_of(payload.get(k), 40, each)),
            Some(Value::String(_)) if k == "aliases" => Some(drafts::list_of(payload.get(k), 40, each)),
            Some(Value::String(t)) => { new.insert(k.into(), json!(t)); None }
            _ => None,
        };
        let Some(given) = value else { continue };
        let united = drafts::united(current, &given, replace, 500);
        let have: Vec<String> = united.split(',').map(|x| x.trim().to_lowercase()).collect();
        let lost: Vec<String> = given.iter().filter(|g| !have.contains(&g.to_lowercase()) && !g.contains(',')).cloned().collect();
        if !lost.is_empty() {
            not_applied.push(left("list_full", "", &lost.join(", ")));
        }
        new.insert(k.into(), json!(united));
    }
    if let Some(v) = payload.get("visible_to_players").and_then(Value::as_bool) {
        if auto && old["visible_to_players"] != json!(v) {
            not_applied.push(left("visibility", "", ""));
        } else {
            new.insert("visible_to_players".into(), json!(v));
        }
    }
    // the kind is never changed by an update: its template and page hang on it
    let kind = kind_of(db, wid, id);
    if let Some(k) = payload.get("kind").and_then(Value::as_str).filter(|k| !k.is_empty() && !k.eq_ignore_ascii_case(&kind)) {
        not_applied.push(left("kind", &kind, k));
    }
    // template fields
    let had: i64 = old["template_id"].as_i64().unwrap_or(0);
    let mut fields = Map::new();
    let mut template_id = had;
    if let Some(given) = payload.get("fields").and_then(Value::as_object).filter(|f| !f.is_empty()) {
        let (template, values, none) = matched(db, wid, id, had, payload, given);
        for (label, text) in none {
            not_applied.push(left("field_unknown", &label, &text));
        }
        let current = fields_of(&old);
        for (key, v) in values {
            if current.get(&key) != Some(&v) {
                fields.insert(key, v);
            }
        }
        if !fields.is_empty() {
            template_id = template;
        }
    }
    let asked = payload.get("template_id").and_then(Value::as_i64).unwrap_or(0);
    if asked > 0 && asked != template_id {
        not_applied.push(left("template", "", ""));
    }
    // connections: to entries that exist by id, exact name, alias or normalised name, and to drafts of the same set (sets.rs)
    let mut relations: Vec<(i64, String, Option<i64>)> = Vec::new();
    let mut waiting = Vec::new();
    let wanted = payload.get("relations").and_then(Value::as_array).cloned().unwrap_or_default();
    if !wanted.is_empty() {
        let existing = dupes::existing_of(db, wid);
        for r in wanted {
            let to = r.get("to").and_then(Value::as_str).unwrap_or("");
            let ty = r.get("type").and_then(Value::as_str).filter(|t| !t.is_empty()).unwrap_or("related to");
            let shown = format!("{to} ({ty})");
            match scope.find(db, wid, &existing, &r) {
                sets::Link::Unknown => not_applied.push(left("rel_unknown", &shown, "")),
                sets::Link::Ambiguous => not_applied.push(left("rel_ambiguous", &shown, "")),
                sets::Link::Waiting(change) => waiting.push(json!({"to": to, "type": ty, "change": change})),
                sets::Link::Entity { id: t, .. } if t == id => not_applied.push(left("rel_self", &shown, "")),
                sets::Link::Entity { id: t, peer } => {
                    let there = db.query_row("SELECT 1 FROM entity_relations WHERE world_id=?1 AND source_id=?2 AND target_id=?3 AND lower(relation)=lower(?4)", params![wid, id, t, ty], |_| Ok(())).is_ok();
                    if there || relations.iter().any(|x| x.0 == t && x.1.eq_ignore_ascii_case(ty)) {
                        not_applied.push(left("rel_exists", &shown, ""));
                    } else {
                        relations.push((t, ty.to_string(), peer));
                    }
                }
            }
        }
    }
    let mut note = payload.get("gm_note").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    if let Some(text) = &note {
        if db.query_row("SELECT 1 FROM entity_notes WHERE entity_id=?1 AND content=?2 AND COALESCE(visible_to_players,0)=0", params![id, text], |_| Ok(())).is_ok() {
            not_applied.push(left("note_exists", "", ""));
            note = None;
        }
    }
    let columns = COLUMNS.into_iter().filter(|c| new.get(*c) != old_map.get(*c)).collect();
    Some(Plan { new, columns, fields, template_id, relations, waiting, note, not_applied })
}

/// The fields a draft would write that changed since it was staged (`expected` is what the entity held then). Additions to tags and other names never
/// conflict: they take nothing away.
pub(crate) fn conflicts(expected: &Map<String, Value>, old: &Value, plan: &mut Plan, payload: &Map<String, Value>) -> Vec<String> {
    if expected.is_empty() {
        return vec![];
    }
    let replace = payload.get("replace_lists").and_then(Value::as_bool).unwrap_or(false);
    let mut out: Vec<String> = plan.columns.iter().filter(|c| {
        let added = matches!(**c, "tags" | "aliases") && !replace && (payload.get(**c).is_some_and(Value::is_array) || **c == "aliases");
        !added && expected.get(**c).is_some_and(|e| Some(e) != old.get(**c))
    }).map(|c| c.to_string()).collect();
    let now = fields_of(old);
    if expected.contains_key("custom_fields_json") {
        let then = fields_of(&Value::Object(expected.clone()));
        out.extend(plan.fields.keys().filter(|k| then.get(*k) != now.get(*k)).cloned());
    } else {
        // a draft staged before fields were remembered: only empty fields are filled, so nothing written since is lost
        let taken: Vec<String> = plan.fields.keys().filter(|k| !text_of(now.get(*k).unwrap_or(&Value::Null)).is_empty()).cloned().collect();
        for k in taken {
            let v = plan.fields.remove(&k).unwrap_or_default();
            plan.not_applied.push(left("field_kept", &k, &text_of(&v)));
        }
    }
    out
}

fn str_of<'a>(m: &'a Map<String, Value>, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Write all columns (and the template fields, when given) of an entity, with its history revision
fn write_row(db: &Connection, wid: i64, id: i64, row: &Map<String, Value>, fields: Option<(&Map<String, Value>, i64)>, source: &str) -> Result<(), String> {
    let visible = row.get("visible_to_players").and_then(Value::as_bool).unwrap_or(true) as i64;
    let mut history: Vec<(&str, Sql)> = vec![("name", str_of(row, "name").to_string().into()), ("summary", str_of(row, "summary").to_string().into()), ("body", str_of(row, "body").to_string().into()),
        ("subtype", str_of(row, "subtype").to_string().into()), ("tags", str_of(row, "tags").to_string().into()), ("folder", str_of(row, "folder").to_string().into()), ("visible_to_players", visible.into())];
    let cf = fields.map(|(f, t)| (nd_render::py_dumps_compact(&Value::Object(f.clone())), t));
    if let Some((text, template)) = &cf {
        history.push(("custom_fields_json", text.clone().into()));
        history.push(("template_id", (*template).into()));
    }
    crate::entity_history::record_change(db, id, &history, Some(source));
    let n = db.execute("UPDATE entities SET name=?1, summary=?2, body=?3, subtype=?4, tags=?5, folder=?6, visible_to_players=?7, updated_at=?8, aliases=?9 WHERE id=?10 AND world_id=?11",
        params![str_of(row, "name"), str_of(row, "summary"), str_of(row, "body"), str_of(row, "subtype"), str_of(row, "tags"), str_of(row, "folder"), visible, crate::orm::now_stamp(), str_of(row, "aliases"), id, wid]).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("No such entity".into());
    }
    if let Some((text, template)) = cf {
        let template = if template > 0 { Sql::Integer(template) } else { Sql::Null };
        db.execute("UPDATE entities SET custom_fields_json=?1, template_id=?2 WHERE id=?3 AND world_id=?4", params![text, template, id, wid]).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Run `work` inside a savepoint (it nests inside a caller's transaction): all of it, or none
fn together<T>(db: &Connection, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    db.execute_batch("SAVEPOINT wb_update").map_err(|_| "The database is busy; try again".to_string())?;
    let done = work();
    if done.is_ok() && db.execute_batch("RELEASE wb_update").is_ok() {
        return done;
    }
    let _ = db.execute_batch("ROLLBACK TO wb_update; RELEASE wb_update");
    done.and_then(|_| Err("The entity could not be saved".into()))
}

/// Write the plan. Returns what was written, for `undo` (kept in the change's `checks.applied`).
pub(crate) fn apply(db: &Connection, wid: i64, id: i64, user_id: i64, plan: &Plan) -> Result<Value, String> {
    together(db, || {
        let old = drafts::entity_now(db, wid, id);
        let mut cf = fields_of(&old);
        let mut before_fields = Map::new();
        for (k, v) in &plan.fields {
            before_fields.insert(k.clone(), cf.get(k).cloned().unwrap_or(Value::Null));
            cf.insert(k.clone(), v.clone());
        }
        let fields = (!plan.fields.is_empty()).then_some((&cf, plan.template_id));
        write_row(db, wid, id, &plan.new, fields, crate::entity_history::SRC_WORKBENCH)?;
        let (mut relations, mut shared) = (Vec::new(), Vec::new());
        for (target, relation, peer) in &plan.relations {
            let rid = crate::orm::insert(db, "entity_relations", &[("world_id", Sql::Integer(wid)), ("source_id", Sql::Integer(id)), ("target_id", Sql::Integer(*target)), ("relation", Sql::Text(relation.clone()))]).ok_or("A connection could not be saved")?;
            relations.push(rid);
            shared.extend(peer.map(|p| (p, rid)));
        }
        let (mut note_ids, mut note_texts) = (Vec::new(), Map::new());
        if let Some(text) = &plan.note {
            let nid = di_apply::add_note(db, id, user_id, text).ok_or("The GM note could not be saved")?;
            note_ids.push(nid);
            note_texts.insert(nid.to_string(), json!(text));
        }
        let mut applied = drafts::entity_now(db, wid, id);
        applied["wrote"] = json!(plan.columns);
        applied["fields_set"] = Value::Object(plan.fields.clone());
        applied["fields_before"] = Value::Object(before_fields);
        applied["relations"] = json!(relations);
        applied["shared"] = json!(shared);
        applied["note_ids"] = json!(note_ids);
        applied["note_texts"] = Value::Object(note_texts);
        Ok(applied)
    })
}

/// Why an undo would lose something written since (empty: it would not). Only for changes that recorded what they wrote.
pub(crate) fn undo_drift(db: &Connection, wid: i64, id: i64, applied: &Value) -> Vec<String> {
    let now = drafts::entity_now(db, wid, id);
    let mut out: Vec<String> = applied["wrote"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|c| now.get(*c) != applied.get(*c)).map(str::to_string).collect();
    let cf = fields_of(&now);
    out.extend(applied["fields_set"].as_object().into_iter().flatten().filter(|(k, v)| cf.get(*k) != Some(*v)).map(|(k, _)| k.clone()));
    let note_changed = applied["note_texts"].as_object().into_iter().flatten().any(|(nid, text)| {
        db.query_row("SELECT content, COALESCE(visible_to_players,0) FROM entity_notes WHERE id=?1", params![nid.parse::<i64>().unwrap_or(0)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0)))
            .is_ok_and(|(content, shown)| shown || text.as_str() != Some(content.as_str()))
    });
    if note_changed {
        out.push("gm_note".into());
    }
    out
}

/// Take back what one applied update wrote, and only that. A note the GM has edited since stays.
pub(crate) fn undo(db: &Connection, wid: i64, id: i64, before: &Value, applied: &Value) -> Result<(), String> {
    together(db, || {
        let now = drafts::entity_now(db, wid, id);
        let mut row = now.as_object().cloned().ok_or("No such entity")?;
        for column in applied["wrote"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some(v) = before.get(column) {
                row.insert(column.into(), v.clone());
            }
        }
        let mut cf = fields_of(&now);
        let restored = applied["fields_before"].as_object().filter(|f| !f.is_empty());
        for (k, v) in restored.into_iter().flatten() {
            if v.is_null() { cf.remove(k); } else { cf.insert(k.clone(), v.clone()); }
        }
        let mut template = now["template_id"].as_i64().unwrap_or(0);
        // a template the change gave the entity goes again, unless fields were filled under it since
        let was = before["template_id"].as_i64().unwrap_or(0);
        if restored.is_some() && template == applied["template_id"].as_i64().unwrap_or(0) && template != was {
            let kept = fields_of(before);
            if cf.iter().all(|(k, v)| kept.contains_key(k) || text_of(v).is_empty()) {
                template = was;
            }
        }
        write_row(db, wid, id, &row, restored.map(|_| (&cf, template)), "Workbench undo")?;
        for rid in applied["relations"].as_array().into_iter().flatten().filter_map(Value::as_i64) {
            db.execute("DELETE FROM entity_relations WHERE id=?1 AND world_id=?2 AND source_id=?3", params![rid, wid, id]).map_err(|e| e.to_string())?;
        }
        for (nid, text) in applied["note_texts"].as_object().into_iter().flatten() {
            db.execute("DELETE FROM entity_notes WHERE id=?1 AND entity_id=?2 AND content=?3 AND COALESCE(visible_to_players,0)=0", params![nid.parse::<i64>().unwrap_or(0), id, text.as_str().unwrap_or("")]).map_err(|e| e.to_string())?;
        }
        Ok(())
    })
}

/// Put `not_applied` into a draft's checks: what a merge left out, then what an apply would not do
pub(crate) fn listed(checks: &mut Map<String, Value>, payload: &Map<String, Value>, plan: Option<&Plan>) {
    let body = payload.get("body").and_then(Value::as_str).unwrap_or("");
    let mut all: Vec<Value> = checks.get("merge_left").and_then(Value::as_array).cloned().unwrap_or_default();
    // text the GM has since put into the draft by hand is used after all
    all.retain(|x| !(x["code"] == "body_kept" && x["value"].as_str().is_some_and(|v| body.contains(v))));
    all.extend(plan.map(|p| p.not_applied.clone()).unwrap_or_default());
    if all.is_empty() { checks.remove("not_applied"); } else { checks.insert("not_applied".into(), Value::Array(all)); }
}

/// The update a "merge into this entity instead" draft carries, and what of the new draft it leaves out. `target` is the entity now (`entity_now`).
/// `fill` fills only what is empty, `append` also adds the new text after the old, `replace` overwrites the fields the draft has. Nothing is ever
/// blanked; tags and other names are united, the new name becomes another name, connections, template fields and the GM note come along, and hidden
/// blocks of the old text stay.
pub(crate) fn merge(db: &Connection, wid: i64, id: i64, target: &Value, payload: &Map<String, Value>, strategy: &str) -> (Map<String, Value>, Vec<Value>) {
    let text = |m: &Value, k: &str| m.get(k).and_then(Value::as_str).unwrap_or("").trim().to_string();
    let given = Value::Object(payload.clone());
    let mut out = Map::new();
    let mut kept = Vec::new();
    for k in ["summary", "subtype", "folder"] {
        let (new, old) = (text(&given, k), text(target, k));
        if new.is_empty() || new == old { continue; }
        if old.is_empty() {
            out.insert(k.into(), json!(new));
        } else if strategy == "replace" {
            out.insert(k.into(), json!(drafts::keep_hidden(&old, &new).0));
        } else {
            kept.push(left(&format!("kept_{k}"), "", &new));
        }
    }
    let (new, old) = (text(&given, "body"), text(target, "body"));
    if !new.is_empty() && new != old {
        if old.is_empty() {
            out.insert("body".into(), json!(new));
        } else if strategy == "replace" {
            out.insert("body".into(), json!(drafts::keep_hidden(&old, &new).0));
        } else if !old.contains(&new) {
            if strategy == "append" { out.insert("body".into(), json!(format!("{old}\n\n{new}"))); } else { kept.push(left("body_kept", "", &new)); }
        }
    }
    let mut aliases = drafts::list_of(payload.get("aliases"), 40, 80);
    let name = text(&given, "name");
    let known: Vec<String> = std::iter::once(text(target, "name")).chain(text(target, "aliases").split([',', ';']).map(|a| a.trim().to_string())).map(|a| a.to_lowercase()).collect();
    if !name.is_empty() && !known.contains(&name.to_lowercase()) && !aliases.iter().any(|a| a.eq_ignore_ascii_case(&name)) {
        aliases.insert(0, name);
    }
    if !aliases.is_empty() { out.insert("aliases".into(), json!(aliases)); }
    let tags = drafts::list_of(payload.get("tags"), 40, 40);
    if !tags.is_empty() { out.insert("tags".into(), json!(tags)); }
    for k in ["kind", "relations", "gm_note", "template_id", "template"] {
        if let Some(v) = payload.get(k) { out.insert(k.into(), v.clone()); }
    }
    if let Some(fields) = payload.get("fields").and_then(Value::as_object) {
        let mut take = fields.clone();
        if strategy != "replace" {
            let current = fields_of(target);
            for (key, v) in fields {
                let one: Map<String, Value> = std::iter::once((key.clone(), v.clone())).collect();
                let (_, values, _) = matched(db, wid, id, target["template_id"].as_i64().unwrap_or(0), payload, &one);
                if values.iter().any(|(f, new)| current.get(f).is_some_and(|old| !text_of(old).is_empty() && old != new)) {
                    take.remove(key);
                    kept.push(left("field_kept", key, &text_of(v)));
                }
            }
        }
        if !take.is_empty() { out.insert("fields".into(), Value::Object(take)); }
    }
    // a merge never changes who sees the entity
    if payload.get("visible_to_players") == Some(&Value::Bool(true)) && target["visible_to_players"] != json!(true) {
        kept.push(left("visibility", "", ""));
    }
    (out, kept)
}
