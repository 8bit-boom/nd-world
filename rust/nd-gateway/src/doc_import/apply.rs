//! Writing the reviewed proposals into the world, and taking them out again (docs/DOCUMENT_IMPORT.md, "Apply" and "Undo").
//!
//! Nothing here runs until the GM presses Import. Every entity is written in its own transaction with the entity-history source “Import (document name)”:
//! a new entity gets its first revision (so its history says where it came from), a merge saves the state before it as a revision and changes only what
//! was empty or adds a clearly marked section to the body, never overwriting. Each entity also gets a GM-only note naming the document, the pages and the
//! quote (a note is never shown to players; the body is, when the entity is visible). Relations between the imported entities, and to ones that already
//! existed, are the app's own typed relations (`entity_relations`, no `source_path`, so a vault sync leaves them). The record of what was made is kept for
//! the undo window: ids and the `updated_at` each row had right after the import, which is how “unchanged since” is decided.

use super::dupes;
use super::job::{self, Opts};
use super::proposal::{clean_body, one_line};
use crate::config::Config;
use rusqlite::types::Value as Sql;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Most rows one apply takes.
pub const MAX_ROWS: usize = 5_000;

fn s_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn strings(v: &Value, k: &str, n: usize, each: usize) -> Vec<String> {
    v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(|s| one_line(s, each)).filter(|s| !s.is_empty()).take(n).collect()).unwrap_or_default()
}

pub(crate) fn union(base: &str, extra: &[String], max_chars: usize) -> String {
    let mut have: Vec<String> = base.split([',', ';']).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
    for e in extra {
        if !have.iter().any(|h| h.eq_ignore_ascii_case(e)) {
            have.push(e.clone());
        }
    }
    let mut out = String::new();
    for h in have {
        let next = if out.is_empty() { h.clone() } else { format!("{out}, {h}") };
        if next.chars().count() > max_chars {
            break;
        }
        out = next;
    }
    out
}

/// The history label: "Import (Notes.docx)" / "Import (Notes.docx +2)", at most 60 characters.
pub fn label_for(files: &[String]) -> String {
    let first: String = files.first().map(|f| f.chars().take(40).collect()).unwrap_or_else(|| "document".into());
    let more = if files.len() > 1 { format!(" +{}", files.len() - 1) } else { String::new() };
    format!("Import ({first}{more})")
}

fn loc_text(row: &Value) -> String {
    let pages: Vec<String> = row.get("pages").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|p| p.to_string()).collect()).unwrap_or_default();
    let sections = strings(row, "sections", 3, 200);
    let mut bits = Vec::new();
    if !pages.is_empty() {
        bits.push(format!("page{} {}", if pages.len() > 1 { "s" } else { "" }, pages.join(", ")));
    }
    if !sections.is_empty() {
        bits.push(format!("section {}", sections.join("; ")));
    }
    bits.join(", ")
}

fn norm_text(s: &str) -> String {
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn add_note(db: &Connection, entity_id: i64, user_id: i64, content: &str) -> Option<i64> {
    crate::orm::insert(db, "entity_notes", &[("entity_id", Sql::Integer(entity_id)), ("author_id", Sql::Integer(user_id)), ("content", Sql::Text(content.to_string())), ("visible_to_players", Sql::Integer(0)), ("content_is_html", Sql::Integer(0))])
}

fn source_note(doc: &str, row: &Value, merged: bool) -> String {
    let loc = loc_text(row);
    let mut s = format!("{} “{doc}”{}.", if merged { "Merged in from the document" } else { "Imported from the document" }, if loc.is_empty() { String::new() } else { format!(" ({loc})") });
    let q = s_of(row, "quote");
    if !q.is_empty() {
        s.push_str(&format!(" Quote: “{q}”."));
    }
    s.push_str(" Check it against the source before sharing it with the players.");
    s
}

struct Applied {
    created: Vec<Value>,
    merged: Vec<Value>,
    skipped: usize,
    failed: Vec<Value>,
    /// (entity id, its normalised names) of everything written or merged into, for the relations
    named: Vec<(i64, Vec<String>)>,
    /// (entity id, relations asked for)
    wanted: Vec<(i64, Vec<(String, String)>)>,
}

fn entity_updated(db: &Connection, id: i64) -> String {
    db.query_row("SELECT COALESCE(updated_at,'') FROM entities WHERE id=?1", params![id], |r| r.get(0)).unwrap_or_default()
}

fn begin(db: &Connection) -> bool {
    db.execute_batch("BEGIN IMMEDIATE").is_ok()
}

fn rollback(db: &Connection) {
    let _ = db.execute_batch("ROLLBACK");
}

/// The template an imported entity of this kind gets when it has custom fields: the world's own first, then a built-in one, the oldest first.
fn template_for(db: &Connection, wid: i64, kind: &str) -> Option<(i64, Vec<crate::entity_fields::Field>)> {
    let (id, blob): (i64, String) = db
        .query_row("SELECT id, COALESCE(fields_json,'[]') FROM entity_templates WHERE kind=?1 AND (world_id IS NULL OR world_id=?2) ORDER BY (world_id IS NULL), id LIMIT 1", params![kind, wid], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .ok()
        .flatten()?;
    Some((id, crate::entity_fields::parse_fields(&blob)))
}

fn text_of_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Custom fields of a structured entry against the kind's template: (template id, values by field id, the ones that match no field as (label, text)).
/// A key matches a field by id or by label, ignoring case; list fields are left to the leftovers (a text cell cannot fill a list of items).
pub(crate) fn match_fields(db: &Connection, wid: i64, kind: &str, slug: &str, fields: &serde_json::Map<String, Value>) -> (Option<i64>, serde_json::Map<String, Value>, Vec<(String, String)>) {
    match_fields_in(db, wid, kind, slug, None, fields)
}

/// Whether this world can use the template (a built-in one or its own)
pub(crate) fn template_of_world(db: &Connection, wid: i64, id: i64) -> bool {
    db.query_row("SELECT 1 FROM entity_templates WHERE id=?1 AND (world_id IS NULL OR world_id=?2)", params![id, wid], |_| Ok(())).is_ok()
}

/// The id of the template `match_fields` picks for a kind when nothing else is said
pub(crate) fn default_template(db: &Connection, wid: i64, kind: &str) -> Option<i64> {
    template_for(db, wid, kind).map(|t| t.0)
}

/// `match_fields` against exactly the template `template_id`, when one is given
pub(crate) fn match_fields_in(db: &Connection, wid: i64, kind: &str, slug: &str, template_id: Option<i64>, fields: &serde_json::Map<String, Value>) -> (Option<i64>, serde_json::Map<String, Value>, Vec<(String, String)>) {
    let mut values = serde_json::Map::new();
    let mut left: Vec<(String, String)> = Vec::new();
    // the template the entry had where it came from, when this world has one of that slug; else the kind's own
    let by_slug = if slug.is_empty() {
        None
    } else {
        db.query_row("SELECT id, COALESCE(fields_json,'[]') FROM entity_templates WHERE slug=?1 AND (world_id IS NULL OR world_id=?2)", params![slug, wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .optional()
            .ok()
            .flatten()
            .map(|(id, blob)| (id, crate::entity_fields::parse_fields(&blob)))
    };
    let by_id = template_id.filter(|t| template_of_world(db, wid, *t)).map(|t| (t, crate::entity_fields::template_fields(db, t)));
    let tpl = if fields.is_empty() { None } else { by_id.or(by_slug).or_else(|| template_for(db, wid, kind)) };
    for (k, v) in fields {
        let text = text_of_value(v);
        if text.is_empty() {
            continue;
        }
        // a list field takes a list (an nd-world export keeps them as lists); every other field takes one value
        let is_list_value = matches!(v, Value::Array(_) | Value::Object(_));
        let hit = tpl.as_ref().and_then(|(_, fs)| fs.iter().find(|f| (f.ftype == "list") == is_list_value && (f.id.eq_ignore_ascii_case(k) || f.label.to_lowercase() == k.to_lowercase())));
        match hit {
            Some(f) if is_list_value => {
                values.insert(f.id.clone(), v.clone());
            }
            Some(f) => {
                let val = if f.ftype == "number" { text.replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite()).map(|n| if n.fract() == 0.0 && n.abs() < 1e15 { json!(n as i64) } else { json!(n) }).unwrap_or(json!(text)) } else { json!(text) };
                values.insert(f.id.clone(), val);
            }
            None => left.push((k.clone(), text)),
        }
    }
    (if values.is_empty() { None } else { tpl.map(|t| t.0) }, values, left)
}

/// "## Imported fields" with the fields no template field takes, as a Markdown table.
pub(crate) fn fields_table(left: &[(String, String)]) -> String {
    if left.is_empty() {
        return String::new();
    }
    let cell = |s: &str| s.replace('|', "\\|").replace('\n', " ");
    let mut out = String::from("## Imported fields\n\n| Field | Value |\n| --- | --- |\n");
    for (k, v) in left {
        out.push_str(&format!("| {} | {} |\n", cell(k), cell(v)));
    }
    out
}

/// The line of the GM-only source note for an entry read from an archive file.
fn archive_source_note(archive: &str, row: &Value, merged: bool) -> Option<String> {
    if row["structured"] != json!(true) {
        return None;
    }
    let path = row.get("source").and_then(|s| s.get("path")).and_then(Value::as_str).filter(|p| !p.is_empty())?;
    Some(format!("{} “{archive}” › {path}. Read without the AI; check it before sharing it with the players.", if merged { "Merged in from the archive" } else { "Imported from the archive" }))
}

#[allow(clippy::too_many_arguments)]
fn create_one(db: &Connection, wid: i64, user_id: i64, opts: &Opts, label: &str, doc: &str, archive: &str, row: &Value, kinds: &[String]) -> Result<Value, String> {
    let name = one_line(&s_of(row, "name"), 256);
    if name.is_empty() {
        return Err("The name is empty".into());
    }
    let kind = s_of(row, "kind");
    let kind = if kinds.contains(&kind) { kind } else { return Err(format!("“{kind}” is not one of this world's kinds")) };
    let mut body = clean_body(&s_of(row, "body"), super::proposal::MAX_BODY);
    let (template_id, field_values, left) = match row.get("fields").and_then(Value::as_object) {
        Some(f) if !f.is_empty() => match_fields(db, wid, &kind, &s_of(row, "template"), f),
        _ => (None, serde_json::Map::new(), vec![]),
    };
    let table = fields_table(&left);
    if !table.is_empty() {
        body = if body.trim().is_empty() { table } else { format!("{}\n\n{table}", body.trim_end()) };
    }
    // a structured entry's own folder (the folder it sat in) wins over the one chosen for the whole import
    let own_folder = one_line(&s_of(row, "folder"), 256);
    let folder = if own_folder.is_empty() { opts.folder.clone() } else { own_folder };
    let summary = one_line(&s_of(row, "summary"), 512);
    let subtype = one_line(&s_of(row, "subtype"), 64);
    let mut tags = strings(row, "tags", 12, 40);
    for t in opts.tags.iter().map(|t| t.as_str()).chain(["imported"]) {
        if !tags.iter().any(|x| x.eq_ignore_ascii_case(t)) {
            tags.push(t.to_string());
        }
    }
    let aliases = strings(row, "aliases", 8, 80);
    let opt = |s: String| if s.is_empty() { Sql::Null } else { Sql::Text(s) };
    if !begin(db) {
        return Err("The database is busy; try again".into());
    }
    let done = (|| -> Option<(i64, i64)> {
        let id = crate::orm::insert(db, "entities", &[
            ("world_id", Sql::Integer(wid)),
            ("kind", Sql::Text(kind.clone())),
            ("subtype", opt(subtype)),
            ("name", Sql::Text(name.clone())),
            ("folder", opt(folder)),
            ("template_id", template_id.map_or(Sql::Null, Sql::Integer)),
            ("custom_fields_json", if field_values.is_empty() { Sql::Null } else { Sql::Text(Value::Object(field_values).to_string()) }),
            ("tags", opt(union("", &tags, 500))),
            ("aliases", opt(union("", &aliases, 500))),
            ("summary", opt(summary)),
            ("body", Sql::Text(body)),
            // visibility is the GM's choice for the whole import, never the file's (D-13: everything imported is GM-only unless the GM ticked otherwise)
            ("visible_to_players", Sql::Integer(i64::from(opts.visibility == "players" || (opts.keep_visibility && s_of(row, "visibility") == "players")))),
        ])?;
        // the first revision: the entity as it was imported, labelled with where it came from
        crate::entity_history::snapshot(db, id, label, false)?;
        let note = add_note(db, id, user_id, &archive_source_note(archive, row, false).unwrap_or_else(|| source_note(doc, row, false)))?;
        Some((id, note))
    })();
    match done {
        Some((id, note)) => {
            if db.execute_batch("COMMIT").is_err() {
                rollback(db);
                return Err("The entity could not be saved".into());
            }
            Ok(json!({"row": s_of(row, "id"), "id": id, "name": name, "kind": kind, "updated_at": entity_updated(db, id), "note_id": note}))
        }
        None => {
            rollback(db);
            Err("The entity could not be saved".into())
        }
    }
}

/// How a merge treats the entity: `fill` fills what is empty and adds the marked section (the behaviour before IM-20), `append` only adds the marked
/// section (and unites tags and aliases), `replace` overwrites summary / body / subtype / folder / custom fields with the entry's non-empty values.
pub const STRATEGIES: [&str; 3] = ["fill", "append", "replace"];

pub fn strategy_of(row: &Value) -> &'static str {
    match row.get("strategy").and_then(Value::as_str).unwrap_or("fill") {
        "append" => "append",
        "replace" => "replace",
        _ => "fill",
    }
}

/// The entity as a merge sees it.
pub struct EntityNow {
    pub kind: String,
    pub name: String,
    pub subtype: Option<String>,
    pub summary: Option<String>,
    pub body: Option<String>,
    pub tags: Option<String>,
    pub aliases: Option<String>,
    pub folder: Option<String>,
    pub template_id: Option<i64>,
    pub fields: Option<String>,
}

pub fn load_entity(db: &Connection, wid: i64, id: i64) -> Option<EntityNow> {
    db.query_row("SELECT kind, name, subtype, summary, body, tags, aliases, folder, template_id, custom_fields_json FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| {
        Ok(EntityNow { kind: r.get(0)?, name: r.get(1)?, subtype: r.get(2)?, summary: r.get(3)?, body: r.get(4)?, tags: r.get(5)?, aliases: r.get(6)?, folder: r.get(7)?, template_id: r.get(8)?, fields: r.get(9)? })
    })
    .optional()
    .ok()
    .flatten()
}

/// What a merge would write: (column, new value) pairs and the names of the fields that change. Pure apart from reading the field template; used by the
/// merge itself and by the diff the GM looks at first, so the two can never disagree.
#[allow(clippy::too_many_arguments)]
pub fn merge_plan(db: &Connection, wid: i64, cur: &EntityNow, row: &Value, strategy: &str, merge_body: bool, extra_tags: &[String], folder: &str) -> (Vec<(&'static str, Sql)>, Vec<String>) {
    let empty = |o: &Option<String>| o.as_deref().is_none_or(|s| s.trim().is_empty());
    let mut sets: Vec<(&'static str, Sql)> = Vec::new();
    let mut changes: Vec<String> = Vec::new();
    let replace = strategy == "replace";
    let fill = strategy == "fill";
    let summary = one_line(&s_of(row, "summary"), 512);
    if !summary.is_empty() && ((fill && empty(&cur.summary)) || (replace && cur.summary.as_deref().map(str::trim) != Some(summary.as_str()))) {
        sets.push(("summary", Sql::Text(summary)));
        changes.push("summary".into());
    }
    let subtype = one_line(&s_of(row, "subtype"), 64);
    if !subtype.is_empty() && ((fill && empty(&cur.subtype)) || (replace && cur.subtype.as_deref().map(str::trim) != Some(subtype.as_str()))) {
        sets.push(("subtype", Sql::Text(subtype)));
        changes.push("subtype".into());
    }
    let own_folder = one_line(&s_of(row, "folder"), 256);
    let new_folder = if replace && !own_folder.is_empty() { own_folder } else { folder.to_string() };
    if !new_folder.is_empty() && ((fill && empty(&cur.folder)) || (replace && cur.folder.as_deref().map(str::trim) != Some(new_folder.as_str()))) {
        sets.push(("folder", Sql::Text(new_folder)));
        changes.push("folder".into());
    }
    // tags and aliases are united by every strategy
    let mut tags = strings(row, "tags", 12, 40);
    tags.extend(extra_tags.iter().cloned());
    let new_tags = union(cur.tags.as_deref().unwrap_or(""), &tags, 500);
    if new_tags != cur.tags.clone().unwrap_or_default().trim() && !tags.is_empty() {
        sets.push(("tags", Sql::Text(new_tags)));
        changes.push("tags".into());
    }
    let new_aliases = union(cur.aliases.as_deref().unwrap_or(""), &strings(row, "aliases", 8, 80).into_iter().filter(|a| !a.eq_ignore_ascii_case(&cur.name)).collect::<Vec<_>>(), 500);
    if new_aliases != cur.aliases.clone().unwrap_or_default().trim() && !strings(row, "aliases", 8, 80).is_empty() {
        sets.push(("aliases", Sql::Text(new_aliases)));
        changes.push("aliases".into());
    }
    let body = clean_body(&s_of(row, "body"), super::proposal::MAX_BODY);
    let have = cur.body.clone().unwrap_or_default();
    if replace {
        if !body.trim().is_empty() && have.trim() != body.trim() {
            sets.push(("body", Sql::Text(body.clone())));
            changes.push("body".into());
        }
        // custom fields: the entry's values go over the entity's, the others stay
        if let Some(f) = row.get("fields").and_then(Value::as_object).filter(|f| !f.is_empty()) {
            let (tpl, values, _left) = match_fields(db, wid, &cur.kind, &s_of(row, "template"), f);
            if !values.is_empty() {
                let mut now: serde_json::Map<String, Value> = cur.fields.as_deref().and_then(|b| serde_json::from_str(b).ok()).unwrap_or_default();
                let before = now.clone();
                for (k, v) in values {
                    now.insert(k, v);
                }
                if now != before {
                    sets.push(("custom_fields_json", Sql::Text(Value::Object(now).to_string())));
                    changes.push("fields".into());
                    if cur.template_id.is_none() {
                        if let Some(t) = tpl {
                            sets.push(("template_id", Sql::Integer(t)));
                        }
                    }
                }
            }
        }
    } else if (merge_body || strategy == "append") && !body.trim().is_empty() && !norm_text(&have).contains(&norm_text(&body)) {
        let loc = loc_text(row);
        // an entry read from a file of an archive names that file; the model's entries name the job's document
        let src = row["source"]["path"].as_str().unwrap_or("").to_string();
        let doc = if src.is_empty() { s_of(row, "doc") } else { src };
        let doc = if doc.is_empty() { "the document".to_string() } else { doc };
        let added = format!("{}## Imported from “{doc}”{}\n\n{}\n", if have.trim().is_empty() { String::new() } else { format!("{}\n\n", have.trim_end()) }, if loc.is_empty() { String::new() } else { format!(" ({loc})") }, body.trim());
        sets.push(("body", Sql::Text(added)));
        changes.push("body".into());
    }
    (sets, changes)
}

#[allow(clippy::too_many_arguments)]
fn merge_one(db: &Connection, wid: i64, user_id: i64, label: &str, doc: &str, archive: &str, row: &Value, target: i64, merge_body: bool, extra_tags: &[String], folder: &str) -> Result<Value, String> {
    let cur = load_entity(db, wid, target).ok_or("The entity to merge into is not in this world any more")?;
    let strategy = strategy_of(row);
    // the marked section names the document: the plan reads it from the row
    let mut with_doc = row.clone();
    if let Some(o) = with_doc.as_object_mut() {
        o.insert("doc".into(), json!(doc));
    }
    let (sets, changes) = merge_plan(db, wid, &cur, &with_doc, strategy, merge_body, extra_tags, folder);
    if sets.is_empty() {
        return Ok(json!({"row": s_of(row, "id"), "id": target, "name": cur.name, "changed": false, "changes": [], "strategy": strategy, "updated_at": entity_updated(db, target)}));
    }
    if !begin(db) {
        return Err("The database is busy; try again".into());
    }
    let done = (|| -> Option<(i64, i64)> {
        // the state before is a revision (labelled with the import): that is what Undo puts back
        let rev = crate::entity_history::snapshot(db, target, label, false)?;
        let mut cols: Vec<String> = sets.iter().enumerate().map(|(i, (c, _))| format!("{c} = ?{}", i + 1)).collect();
        cols.push(format!("updated_at = ?{}", sets.len() + 1));
        let mut vals: Vec<Sql> = sets.iter().map(|(_, v)| v.clone()).collect();
        vals.push(Sql::Text(crate::orm::now_stamp()));
        vals.push(Sql::Integer(target));
        vals.push(Sql::Integer(wid));
        db.execute(&format!("UPDATE entities SET {} WHERE id = ?{} AND world_id = ?{}", cols.join(", "), sets.len() + 2, sets.len() + 3), rusqlite::params_from_iter(vals.iter())).ok()?;
        let note = add_note(db, target, user_id, &archive_source_note(archive, row, true).unwrap_or_else(|| source_note(doc, row, true)))?;
        Some((rev, note))
    })();
    match done {
        Some((rev, note)) => {
            if db.execute_batch("COMMIT").is_err() {
                rollback(db);
                return Err("The entity could not be saved".into());
            }
            Ok(json!({"row": s_of(row, "id"), "id": target, "name": cur.name, "changed": true, "changes": changes, "strategy": strategy, "rev": rev, "updated_at": entity_updated(db, target), "note_id": note}))
        }
        None => {
            rollback(db);
            Err("The entity could not be saved".into())
        }
    }
}

/// What each merge strategy would do to the entity this entry would be merged into: `GET /api/doc-import/jobs/{id}/diff?row=<id>[&target=<entity id>]`.
/// Only the fields that change are listed, each with a compact line diff (`entity_history::diff_lines`). The entry is the one the reader found (edits made in
/// the page are not known to the server until Import).
pub fn diff(db: &Connection, wid: i64, jid: i64, row_id: &str, target: Option<i64>) -> Result<Value, (u16, String)> {
    use crate::entity_history::{compact_diff, diff_lines};
    let Some((rows, _)) = job::review(db, wid, jid) else { return Err((404, "No such import in this world".into())) };
    let Some(row) = rows.into_iter().find(|r| r["id"].as_str() == Some(row_id)) else { return Err((404, "No such entry in this import".into())) };
    let tid = target.filter(|t| *t > 0).or_else(|| row["decision"]["target_id"].as_i64().filter(|t| *t > 0)).or_else(|| row["candidates"][0]["id"].as_i64());
    let Some(tid) = tid else { return Err((400, "This entry has no entity to merge into: choose one first".into())) };
    let Some(cur) = load_entity(db, wid, tid) else { return Err((404, "The entity to merge into is not in this world".into())) };
    let (oblob, fblob): (String, String) = db.query_row("SELECT options_json, files_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|_| (404, "No such import in this world".to_string()))?;
    let opts: Opts = serde_json::from_str(&oblob).unwrap_or_default();
    let doc = serde_json::from_str::<Value>(&fblob).ok().and_then(|v| v[0]["name"].as_str().map(str::to_string)).unwrap_or_else(|| "the document".into());
    let mut with_doc = row.clone();
    with_doc["doc"] = json!(doc);
    let before = |col: &str| -> String {
        match col {
            "summary" => cur.summary.clone(),
            "subtype" => cur.subtype.clone(),
            "folder" => cur.folder.clone(),
            "body" => cur.body.clone(),
            "tags" => cur.tags.clone(),
            "aliases" => cur.aliases.clone(),
            "custom_fields_json" => cur.fields.clone(),
            _ => None,
        }
        .unwrap_or_default()
    };
    let mut out = serde_json::Map::new();
    for strategy in STRATEGIES {
        let (sets, _) = merge_plan(db, wid, &cur, &with_doc, strategy, true, &opts.tags, &opts.folder);
        let fields: Vec<Value> = sets
            .iter()
            .filter_map(|(col, v)| {
                let Sql::Text(after) = v else { return None };
                let b = before(col);
                if b.trim() == after.trim() {
                    return None;
                }
                let (lines, added, removed, cut) = compact_diff(&diff_lines(&b, after), 2);
                let name = if *col == "custom_fields_json" { "fields" } else { col };
                Some(json!({"field": name, "before_chars": b.chars().count(), "after_chars": after.chars().count(), "lines": lines, "added": added, "removed": removed, "cut": cut,
                    "before": if b.chars().count() <= 400 { json!(b) } else { Value::Null }, "after": if after.chars().count() <= 400 { json!(after) } else { Value::Null }}))
            })
            .collect();
        out.insert(strategy.to_string(), json!({"changed": !fields.is_empty(), "fields": fields}));
    }
    Ok(json!({"ok": true, "row": row_id, "target": {"id": tid, "name": cur.name}, "strategies": out}))
}

/// The Workbench project the kept originals go to: one per world, "Document imports".
fn import_project(db: &Connection, wid: i64) -> Option<i64> {
    if let Some(pid) = db.query_row("SELECT id FROM ai_projects WHERE world_id=?1 AND instructions_json LIKE '%\"doc_import\"%' ORDER BY id LIMIT 1", params![wid], |r| r.get::<_, i64>(0)).optional().ok().flatten() {
        return Some(pid);
    }
    let now = job::now_secs();
    db.execute(
        "INSERT INTO ai_projects (world_id, name, notes, instructions_json, created_at, updated_at) VALUES (?1,'Document imports','The documents the GM chose to keep when importing entities from them.','{\"system\":\"doc_import\"}',?2,?2)",
        params![wid, now],
    ).ok()?;
    Some(db.last_insert_rowid())
}

fn keep_files(cfg: &Config, db: &Connection, wid: i64, jid: i64) -> Value {
    crate::world_workbench::files::ensure_table(db);
    let rows: Vec<(i64, String, Option<Vec<u8>>, i64)> = db.prepare("SELECT id, name, original, keep FROM doc_import_files WHERE job_id=?1 ORDER BY id").and_then(|mut s| s.query_map(params![jid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    let mut kept = Vec::new();
    let mut skipped = Vec::new();
    for (_, name, original, keep) in rows {
        if keep == 0 {
            continue;
        }
        let Some(bytes) = original else { skipped.push(json!({"name": name, "why": "the original was not kept"})); continue };
        let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
        let fmt = match ext.as_str() { "md" | "markdown" => "md", "txt" | "text" => "txt", "html" | "htm" => "html", "pdf" => "pdf", "docx" => "docx", _ => "" };
        if fmt.is_empty() {
            skipped.push(json!({"name": name, "why": format!("a .{ext} file cannot be kept as a Workbench file (only md, txt, html, pdf and docx)")}));
            continue;
        }
        let Some(pid) = import_project(db, wid) else { skipped.push(json!({"name": name, "why": "the Workbench project could not be made"})); continue };
        match crate::world_workbench::files::store(cfg, db, wid, pid, &crate::world_workbench::files::safe_name(&name, fmt), fmt, bytes, "Document import", jid, 0, &name) {
            Ok(f) => kept.push(json!({"name": name, "project_id": pid, "file": f})),
            Err(why) => skipped.push(json!({"name": name, "why": why})),
        }
    }
    json!({"kept": kept, "not_kept": skipped})
}

/// `POST /api/doc-import/jobs/{id}/apply`. Err is (status, reason).
pub fn apply(cfg: &Config, db: &Connection, wid: i64, user_id: i64, jid: i64, input: &Value) -> Result<Value, (u16, String)> {
    let Some((status, oblob, fblob)) = db.query_row("SELECT status, options_json, files_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).optional().ok().flatten() else {
        return Err((404, "No such import in this world".into()));
    };
    if !matches!(status.as_str(), "done" | "cancelled" | "interrupted" | "error") {
        return Err((409, match status.as_str() {
            "running" => "The import is still reading. Wait for it to finish, or stop it first.".to_string(),
            "applied" | "undone" => "This import was already written to the world.".to_string(),
            _ => "This import cannot be applied (it was discarded).".to_string(),
        }));
    }
    let rows = input.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
    if rows.is_empty() {
        return Err((400, "Nothing to import: tick at least one entry".into()));
    }
    if rows.len() > MAX_ROWS {
        return Err((400, format!("At most {MAX_ROWS} entries at a time")));
    }
    // replacing the text of existing entities needs the GM's explicit second confirmation (docs/IMPORT_PLAN.md IM-20)
    let replacing = rows.iter().filter(|r| r.get("include").and_then(Value::as_bool).unwrap_or(true) && s_of(r, "action") == "merge" && strategy_of(r) == "replace").count();
    if replacing > 0 && input.get("confirm_replace").and_then(Value::as_bool) != Some(true) {
        return Err((400, format!("{replacing} {} set to Replace, which overwrites the text of an entity you already have. Confirm it to go on (the entity's history keeps what was there, and Undo puts it back).", if replacing == 1 { "entry is" } else { "entries are" })));
    }
    // claim the job so a second click (or a second tab) cannot write the same list twice
    let claimed = db.execute("UPDATE doc_import_jobs SET status='applying', note='Writing the entries…', updated_at=?1 WHERE id=?2 AND world_id=?3 AND status IN ('done','cancelled','interrupted','error')", params![job::now_secs(), jid, wid]).unwrap_or(0);
    if claimed == 0 {
        return Err((409, "This import is already being written".into()));
    }
    let opts: Opts = serde_json::from_str(&oblob).unwrap_or_default();
    let files: Vec<String> = serde_json::from_str::<Value>(&fblob).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().filter_map(|f| f["name"].as_str().map(str::to_string)).collect();
    let doc = if files.len() == 1 { files[0].clone() } else { format!("{} (and {} more)", files.first().cloned().unwrap_or_default(), files.len().saturating_sub(1)) };
    let label = label_for(&files);
    let kinds: Vec<String> = job::world_kinds(db, wid).into_iter().map(|k| k.0).collect();
    let archive: String = db.query_row("SELECT COALESCE(a.name,'') FROM doc_import_jobs j JOIN archive_imports a ON a.id=j.batch_id WHERE j.id=?1", params![jid], |r| r.get(0)).unwrap_or_default();
    // what a structured reader found (folder, fields, source, media, links) comes from the stored parts, never from the page
    let server: HashMap<String, Value> = job::review(db, wid, jid).map(|(rows, _)| rows.into_iter().filter_map(|r| Some((r["id"].as_str()?.to_string(), r))).collect()).unwrap_or_default();
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|mut row| {
            if let (Some(srv), Some(o)) = (server.get(&s_of(&row, "id")), row.as_object_mut()) {
                for k in ["structured", "source", "external_id", "fields", "media", "links", "content_sha256", "visibility", "template", "notes"] {
                    o.insert(k.into(), srv.get(k).cloned().unwrap_or(Value::Null));
                }
                // the folder is the GM's to change (a bulk "set folder" in the list); the reader's own is the start
                if !o.get("folder").is_some_and(Value::is_string) {
                    o.insert("folder".into(), srv.get("folder").cloned().unwrap_or(Value::Null));
                }
            }
            row
        })
        .collect();
    let mut a = Applied { created: vec![], merged: vec![], skipped: 0, failed: vec![], named: vec![], wanted: vec![] };
    for row in &rows {
        let action = s_of(row, "action");
        let include = row.get("include").and_then(Value::as_bool).unwrap_or(true);
        if !include || action == "skip" {
            a.skipped += 1;
            continue;
        }
        let id_s = s_of(row, "id");
        let rels: Vec<(String, String)> = row.get("relations").and_then(Value::as_array).map(|x| x.iter().filter_map(|r| Some((one_line(r.get("to")?.as_str()?, 120), one_line(r.get("type").and_then(Value::as_str).unwrap_or(""), 64)))).filter(|r| !r.0.is_empty()).take(12).collect()).unwrap_or_default();
        let names: Vec<String> = std::iter::once(s_of(row, "name")).chain(strings(row, "aliases", 8, 80)).map(|n| dupes::norm_name(&n)).filter(|n| !n.is_empty()).collect();
        let result = if action == "merge" {
            let target = row.get("target_id").and_then(Value::as_i64).unwrap_or(0);
            merge_one(db, wid, user_id, &label, &doc, &archive, row, target, row.get("merge_body").and_then(Value::as_bool).unwrap_or(true), &opts.tags, &opts.folder).map(|v| (true, v))
        } else {
            create_one(db, wid, user_id, &opts, &label, &doc, &archive, row, &kinds).map(|v| (false, v))
        };
        match result {
            Ok((merged, mut v)) => {
                // where the entry was read from (for the batch report and the per-file undo)
                v["source_path"] = row["source"]["path"].clone();
                v["source_idx"] = row["source"]["item_idx"].clone();
                let eid = v["id"].as_i64().unwrap_or(0);
                a.named.push((eid, names));
                a.wanted.push((eid, rels));
                if merged { a.merged.push(v) } else { a.created.push(v) }
            }
            Err(e) => a.failed.push(json!({"row": id_s, "name": s_of(row, "name"), "error": e})),
        }
    }
    // an archive's pictures and clips go to the entries just written (before the relations: both are recorded for Undo)
    let batch_id: i64 = db.query_row("SELECT batch_id FROM doc_import_jobs WHERE id=?1", params![jid], |r| r.get(0)).unwrap_or(0);
    let (media_records, media_report) = if batch_id > 0 {
        let written: Vec<(String, i64, String)> = a.created.iter().chain(a.merged.iter()).filter_map(|v| Some((v["row"].as_str()?.to_string(), v["id"].as_i64()?, v["name"].as_str().unwrap_or("").to_string()))).collect();
        crate::archive_import::media::attach(cfg, db, wid, batch_id, &server, &written)
    } else {
        (vec![], json!({}))
    };
    // the battle maps of the archive belong to no entity: each becomes a schematic (GM-only), recorded apart for Undo
    let (map_records, map_skipped) = if batch_id > 0 { crate::archive_import::media::attach_maps(cfg, db, wid, batch_id) } else { (vec![], vec![]) };
    let mut media_report = media_report;
    if batch_id > 0 {
        media_report["maps"] = json!(map_records.len());
        if let Some(list) = media_report["skipped"].as_array_mut() {
            list.extend(map_skipped);
        } else if !map_skipped.is_empty() {
            media_report["skipped"] = json!(map_skipped);
        }
    }
    if !media_records.is_empty() {
        // attaching changed the entities: what they look like now is what Undo compares against
        for v in a.created.iter_mut().chain(a.merged.iter_mut()) {
            if let Some(id) = v["id"].as_i64() {
                if media_records.iter().any(|r| r["entity_id"].as_i64() == Some(id)) {
                    v["updated_at"] = json!(entity_updated(db, id));
                }
            }
        }
    }
    // the relations: between what was just written, and to what the world already had
    let (mut relations, mut unresolved, mut notes) = relate(db, wid, user_id, &a);
    // the links between an archive's notes, once every entry exists (no source_path on them: the vault sync would delete those)
    let mut links_made = 0usize;
    if batch_id > 0 {
        let written: Vec<(String, i64)> = a.created.iter().chain(a.merged.iter()).filter_map(|v| Some((v["row"].as_str()?.to_string(), v["id"].as_i64()?))).collect();
        let (rel, note_ids, missed, resolved) = crate::archive_import::links::apply(db, wid, user_id, &server, &written);
        links_made = resolved;
        relations.extend(rel);
        notes.extend(note_ids);
        unresolved.extend(missed);
        // the notes an nd-world export carried (GM-only, once each)
        notes.extend(crate::archive_import::notes::apply(db, user_id, &server, &written));
    }
    // remember what each entry became, so the next import of the same source can tell new from changed from unchanged
    let sources_rec = if batch_id > 0 {
        let written: Vec<(String, i64)> = a.created.iter().chain(a.merged.iter()).filter_map(|v| Some((v["row"].as_str()?.to_string(), v["id"].as_i64()?))).collect();
        let key = crate::archive_import::sources::key_for_batch(db, batch_id);
        crate::archive_import::sources::record(db, wid, batch_id, &key, &server, &written)
    } else {
        vec![]
    };
    let kept = if opts.keep_file { keep_files(cfg, db, wid, jid) } else { json!({"kept": [], "not_kept": []}) };
    let any = !a.created.is_empty() || !a.merged.is_empty();
    let record = json!({
        "at": job::now_secs(), "label": label, "created": a.created, "merged": a.merged, "skipped": a.skipped, "failed": a.failed, "relations": relations, "unresolved": unresolved,
        "extra_notes": notes, "kept": kept, "undone": false, "media": media_records, "maps": map_records, "media_report": media_report, "links_resolved": links_made, "sources": sources_rec,
    });
    let summary = format!("Imported: {} created, {} merged, {} skipped{}", a.created.len(), a.merged.len(), a.skipped, if a.failed.is_empty() { String::new() } else { format!(", {} failed", a.failed.len()) });
    if any {
        let _ = db.execute("UPDATE doc_import_jobs SET status='applied', phase='done', note=?1, applied_json=?2, updated_at=?3 WHERE id=?4", params![summary, record.to_string(), job::now_secs(), jid]);
        // the document text and the model's partial results are not needed any more
        job::scrub(db, jid);
    } else {
        // nothing was written (every row failed): the list is still there to try again
        let _ = db.execute("UPDATE doc_import_jobs SET status=?1, note=?2, updated_at=?3 WHERE id=?4", params![status, summary, job::now_secs(), jid]);
    }
    Ok(json!({"ok": true, "created": a.created, "merged": a.merged, "skipped": a.skipped, "failed": a.failed, "relations": record["relations"].as_array().map(|x| x.len()).unwrap_or(0),
        "unresolved": record["unresolved"], "kept": record["kept"], "can_undo": any, "summary": summary, "media": record["media_report"], "links_resolved": links_made}))
}

/// (relation ids made, relations that matched nothing, note ids made for them)
fn relate(db: &Connection, wid: i64, user_id: i64, a: &Applied) -> (Vec<i64>, Vec<Value>, Vec<i64>) {
    let existing = dupes::existing_of(db, wid);
    let mut by_name: HashMap<String, i64> = HashMap::new();
    for e in &existing {
        by_name.entry(e.norm.clone()).or_insert(e.id);
        for al in &e.aliases {
            by_name.entry(dupes::norm_name(al)).or_insert(e.id);
        }
    }
    // what was just written wins over what was there
    for (id, names) in &a.named {
        for n in names {
            by_name.insert(n.clone(), *id);
        }
    }
    let mut made = Vec::new();
    let mut unresolved: Vec<Value> = Vec::new();
    let mut notes = Vec::new();
    for (src, rels) in &a.wanted {
        let mut missed: Vec<String> = Vec::new();
        for (to, ty) in rels {
            let relation = if ty.is_empty() { "related to".to_string() } else { ty.clone() };
            match by_name.get(&dupes::norm_name(to)) {
                Some(t) if t != src => {
                    let have: bool = db.query_row("SELECT 1 FROM entity_relations WHERE world_id=?1 AND source_id=?2 AND target_id=?3 AND lower(relation)=lower(?4)", params![wid, src, t, relation], |_| Ok(())).is_ok();
                    if have {
                        continue;
                    }
                    if let Some(id) = crate::orm::insert(db, "entity_relations", &[("world_id", Sql::Integer(wid)), ("source_id", Sql::Integer(*src)), ("target_id", Sql::Integer(*t)), ("relation", Sql::Text(relation))]) {
                        made.push(id);
                    }
                }
                Some(_) => {}
                None => {
                    unresolved.push(json!({"from": *src, "to": to, "type": ty}));
                    missed.push(if ty.is_empty() { to.clone() } else { format!("{to} ({ty})") });
                }
            }
        }
        if !missed.is_empty() {
            if let Some(n) = add_note(db, *src, user_id, &format!("The document names these connections, but no entry of that name exists in the world: {}.", missed.join("; "))) {
                notes.push(n);
            }
        }
    }
    (made, unresolved, notes)
}

/// `POST /api/doc-import/jobs/{id}/undo`: what this import created is deleted and what it merged into is put back, each only when it has not been changed
/// since (its `updated_at` is still the one it had right after the import, and nothing else was attached to it).
pub fn undo(db: &Connection, wid: i64, jid: i64, file: Option<i64>) -> Result<Value, (u16, String)> {
    // `file`: only what came from this file of the archive (the item number); everything else stays
    let file_path: Option<String> = match file {
        None => None,
        Some(idx) => Some(
            db.query_row("SELECT i.path FROM archive_import_items i JOIN doc_import_jobs j ON j.batch_id=i.batch_id WHERE j.id=?1 AND j.world_id=?2 AND i.idx=?3", params![jid, wid, idx], |r| r.get::<_, String>(0))
                .optional()
                .ok()
                .flatten()
                .ok_or((404, "This import has no such file".to_string()))?,
        ),
    };
    let Some((status, blob)) = db.query_row("SELECT status, applied_json FROM doc_import_jobs WHERE id=?1 AND world_id=?2", params![jid, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten() else {
        return Err((404, "No such import in this world".into()));
    };
    if status != "applied" {
        return Err((409, if status == "undone" { "This import was already undone.".into() } else { "This import has not been written, so there is nothing to undo.".into() }));
    }
    let mut rec: Value = serde_json::from_str(&blob).unwrap_or(json!({}));
    // which entries are taken back: not the ones already undone, and with a file only the ones read from it
    let want = |c: &Value| c["undone"] != json!(true) && file_path.as_deref().is_none_or(|p| c["source_path"].as_str() == Some(p));
    let selected: std::collections::HashSet<i64> = rec["created"].as_array().into_iter().flatten().chain(rec["merged"].as_array().into_iter().flatten()).filter(|c| want(c)).filter_map(|c| c["id"].as_i64()).collect();
    // pictures and clips an archive import attached go first, for the entities nobody edited since
    let media: Vec<Value> = rec["media"].as_array().cloned().unwrap_or_default().into_iter().filter(|m| m["entity_id"].as_i64().is_some_and(|e| selected.contains(&e))).collect();
    let (mut media_removed, mut media_left) = (0, 0);
    if !media.is_empty() {
        let recorded: HashMap<i64, String> = rec["created"].as_array().into_iter().flatten().chain(rec["merged"].as_array().into_iter().flatten()).filter_map(|v| Some((v["id"].as_i64()?, v["updated_at"].as_str()?.to_string()))).collect();
        let unedited = |id: i64| recorded.get(&id).is_some_and(|u| *u == entity_updated(db, id));
        let mut touched: Vec<i64> = Vec::new();
        let (r, l) = crate::archive_import::media::undo(db, wid, &media, &unedited, &mut touched);
        media_removed = r;
        media_left = l;
        for key in ["created", "merged"] {
            if let Some(list) = rec[key].as_array_mut() {
                for v in list.iter_mut() {
                    if v["id"].as_i64().is_some_and(|id| touched.contains(&id)) {
                        v["updated_at"] = json!(entity_updated(db, v["id"].as_i64().unwrap_or(0)));
                    }
                }
            }
        }
    }
    // the maps: with a file, only that file's; otherwise all of them (a map belongs to no entity)
    let (mut maps_removed, mut maps_left) = (0, 0);
    if let Some(list) = rec["maps"].as_array_mut() {
        let (r, l) = crate::archive_import::media::undo_maps(db, wid, list, file_path.as_deref());
        maps_removed = r;
        maps_left = l;
    }
    let ours_rel: Vec<i64> = rec["relations"].as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    let mut removed: Vec<Value> = Vec::new();
    let mut restored: Vec<Value> = Vec::new();
    let mut kept: Vec<Value> = Vec::new();
    for c in rec["created"].as_array().cloned().unwrap_or_default() {
        if !want(&c) {
            continue;
        }
        let id = c["id"].as_i64().unwrap_or(0);
        let name = c["name"].as_str().unwrap_or("").to_string();
        let exists: Option<String> = db.query_row("SELECT COALESCE(updated_at,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).optional().ok().flatten();
        let Some(upd) = exists else {
            kept.push(json!({"id": id, "name": name, "why": "it is already gone"}));
            continue;
        };
        if upd != c["updated_at"].as_str().unwrap_or("") {
            kept.push(json!({"id": id, "name": name, "why": "it was edited after the import"}));
            continue;
        }
        let our_notes: Vec<i64> = std::iter::once(c["note_id"].as_i64().unwrap_or(0)).chain(rec["extra_notes"].as_array().cloned().unwrap_or_default().iter().filter_map(Value::as_i64)).collect();
        let note_ids: Vec<i64> = db.prepare("SELECT id FROM entity_notes WHERE entity_id=?1").and_then(|mut s| s.query_map(params![id], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
        let rel_ids: Vec<i64> = db.prepare("SELECT id FROM entity_relations WHERE source_id=?1 OR target_id=?1").and_then(|mut s| s.query_map(params![id], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
        let linked: bool = db.query_row("SELECT 1 FROM entity_links WHERE source_id=?1 OR target_id=?1", params![id], |_| Ok(())).is_ok();
        let revs: i64 = db.query_row("SELECT COUNT(*) FROM entity_revisions WHERE entity_id=?1", params![id], |r| r.get(0)).unwrap_or(0);
        if note_ids.iter().any(|n| !our_notes.contains(n) && !is_extra(&rec, *n)) || rel_ids.iter().any(|r| !ours_rel.contains(r)) || linked || revs > 1 {
            kept.push(json!({"id": id, "name": name, "why": "something was added to it after the import"}));
            continue;
        }
        if !begin(db) {
            kept.push(json!({"id": id, "name": name, "why": "the database was busy"}));
            continue;
        }
        let ok = (|| -> Option<()> {
            db.execute("DELETE FROM entity_notes WHERE entity_id=?1", params![id]).ok()?;
            db.execute("DELETE FROM entity_relations WHERE source_id=?1 OR target_id=?1", params![id]).ok()?;
            db.execute("DELETE FROM entities WHERE id=?1 AND world_id=?2", params![id, wid]).ok()?;
            Some(())
        })();
        if ok.is_some() && db.execute_batch("COMMIT").is_ok() {
            removed.push(json!({"id": id, "name": name}));
        } else {
            rollback(db);
            kept.push(json!({"id": id, "name": name, "why": "it could not be deleted"}));
        }
    }
    for m in rec["merged"].as_array().cloned().unwrap_or_default() {
        if !want(&m) {
            continue;
        }
        let id = m["id"].as_i64().unwrap_or(0);
        let name = m["name"].as_str().unwrap_or("").to_string();
        if m["changed"] != json!(true) {
            continue;
        }
        let upd: Option<String> = db.query_row("SELECT COALESCE(updated_at,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).optional().ok().flatten();
        let Some(upd) = upd else {
            kept.push(json!({"id": id, "name": name, "why": "it is gone"}));
            continue;
        };
        if upd != m["updated_at"].as_str().unwrap_or("") {
            kept.push(json!({"id": id, "name": name, "why": "it was edited after the import"}));
            continue;
        }
        if !begin(db) {
            kept.push(json!({"id": id, "name": name, "why": "the database was busy"}));
            continue;
        }
        let ok = (|| -> Result<(), &'static str> {
            crate::entity_history::restore_revision(db, id, wid, m["rev"].as_i64().unwrap_or(0))?;
            if let Some(n) = m["note_id"].as_i64() {
                let _ = db.execute("DELETE FROM entity_notes WHERE id=?1 AND entity_id=?2", params![n, id]);
            }
            Ok(())
        })();
        match ok {
            Ok(()) if db.execute_batch("COMMIT").is_ok() => restored.push(json!({"id": id, "name": name})),
            Ok(()) => {
                rollback(db);
                kept.push(json!({"id": id, "name": name, "why": "it could not be written"}));
            }
            Err(why) => {
                rollback(db);
                kept.push(json!({"id": id, "name": name, "why": why}));
            }
        }
    }
    // what the import attached to the entries it took out or put back: its relations and the notes about connections that matched nothing
    let undone: std::collections::HashSet<i64> = removed.iter().chain(restored.iter()).filter_map(|v| v["id"].as_i64()).collect();
    if let Some(recs) = rec["sources"].as_array() {
        crate::archive_import::sources::undo(db, wid, recs, &undone);
    }
    for r in &ours_rel {
        let src: Option<i64> = db.query_row("SELECT source_id FROM entity_relations WHERE id=?1", params![r], |x| x.get(0)).optional().ok().flatten();
        if src.is_some_and(|s| undone.contains(&s)) {
            let _ = db.execute("DELETE FROM entity_relations WHERE id=?1", params![r]);
        }
    }
    for n in rec["extra_notes"].as_array().cloned().unwrap_or_default().iter().filter_map(Value::as_i64) {
        let owner: Option<i64> = db.query_row("SELECT entity_id FROM entity_notes WHERE id=?1", params![n], |x| x.get(0)).optional().ok().flatten();
        if owner.is_some_and(|o| undone.contains(&o)) {
            let _ = db.execute("DELETE FROM entity_notes WHERE id=?1", params![n]);
        }
    }
    let result = json!({"removed": removed, "restored": restored, "kept": kept, "media_removed": media_removed, "media_left": media_left, "maps_removed": maps_removed, "maps_left": maps_left});
    let mut rec = rec;
    // what is taken back is marked, so a later undo (of one file, or of the rest) leaves it alone
    for key in ["created", "merged"] {
        if let Some(list) = rec[key].as_array_mut() {
            for v in list.iter_mut() {
                if v["id"].as_i64().is_some_and(|id| undone.contains(&id)) {
                    v["undone"] = json!(true);
                }
            }
        }
    }
    let left_over = rec["created"].as_array().into_iter().flatten().chain(rec["merged"].as_array().into_iter().flatten()).filter(|c| c["undone"] != json!(true) && c["changed"] != json!(false)).count();
    let finished = file_path.is_none() || left_over == 0;
    if finished {
        rec["undone"] = json!(true);
    }
    rec["undo_result"] = result.clone();
    let new_status = if finished { "undone" } else { "applied" };
    let _ = db.execute("UPDATE doc_import_jobs SET status=?5, note=?1, applied_json=?2, updated_at=?3 WHERE id=?4", params![format!("Undone: {} removed, {} put back, {} left as they are", removed.len(), restored.len(), kept.len()), rec.to_string(), job::now_secs(), jid, new_status]);
    Ok(json!({"ok": true, "removed": result["removed"], "restored": result["restored"], "kept": result["kept"], "media_removed": media_removed, "media_left": media_left, "maps_removed": maps_removed, "maps_left": maps_left}))
}

fn is_extra(rec: &Value, note: i64) -> bool {
    rec["merged"].as_array().is_some_and(|m| m.iter().any(|x| x["note_id"].as_i64() == Some(note))) || rec["extra_notes"].as_array().is_some_and(|m| m.iter().any(|x| x.as_i64() == Some(note)))
}
