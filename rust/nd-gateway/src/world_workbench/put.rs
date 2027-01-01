//! (WB-43) Put generated text into existing entities, or create entities, with the final text computed on the SERVER from the entity's CURRENT text.
//!
//! * `POST …/put/preview`: what a write would produce (the final text, a diff) and a `base_hash` of the target as it is now. Writes nothing.
//! * `POST …/put/apply`: writes it. The text is composed again from the current value; if a `base_hash` came with the request and the target changed since
//!   the preview nothing is written (409 with a fresh preview). A repeated request with the same `op_id` (a double click, a retry) never writes twice.
//! * `POST …/put/bulk`: up to [`MAX_BULK`] of those in one go, each on its own (a failure does not stop the others), with one report.
//! * `GET …/put/entities`: the picker: the entity the chat is about, the ones put into recently, the ones named in the text, then a Cyrillic/Latin-aware search.
//!
//! A write is a normal change of the project (`ai_project_changes`, so it shows in Drafts & Changes with its diff, can be undone, and the entity's
//! revision history keeps the old text), made through the same apply code as every other Workbench write. It never touches `visible_to_players`.
//! Everything is GM-only (the Workbench router refuses everyone else before it gets here).
use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::drafts;
use crate::doc_import::proposal;

pub(crate) const MODES: [&str; 5] = ["replace", "after", "before", "section", "fill"];
/// the heading of a text added as a new `##` section when the text brings none
pub(crate) const SECTION_HEADING: &str = "From the World Workbench";
pub(crate) const MAX_BULK: usize = 24;
pub(crate) const PICKER_LIMIT: usize = 12;
/// how many a search by name shows: any entity of the world can be found
pub(crate) const SEARCH_LIMIT: usize = 50;
/// entities shown first because a Put went into them lately
pub(crate) const RECENT_PUTS: usize = 5;
/// the shortest entity name that counts as "named in the text"
const MIN_NAME_HINT: usize = 3;

type Failure = (StatusCode, String);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Name,
    /// the other names an entity is found by
    Aliases,
    Summary,
    Description,
    Tags,
    GmNote,
    Field(String),
}

impl Target {
    pub(crate) fn parse(s: &str) -> Option<Target> {
        match s {
            "name" => Some(Target::Name),
            "aliases" | "other_names" => Some(Target::Aliases),
            "summary" => Some(Target::Summary),
            "description" | "body" => Some(Target::Description),
            "tags" => Some(Target::Tags),
            "gm_note" | "gm_notes" | "notes" | "note" => Some(Target::GmNote),
            _ => s.strip_prefix("field:").filter(|f| !f.is_empty() && f.len() <= 80).map(|f| Target::Field(f.to_string())),
        }
    }
    pub(crate) fn key(&self) -> String {
        match self {
            Target::Name => "name".into(),
            Target::Aliases => "aliases".into(),
            Target::Summary => "summary".into(),
            Target::Description => "description".into(),
            Target::Tags => "tags".into(),
            Target::GmNote => "gm_note".into(),
            Target::Field(f) => format!("field:{f}"),
        }
    }
}

// ── composing the final text (pure) ─────────────────────────────────────────────────────────────────────────────────────

fn join_paragraphs(a: &str, b: &str) -> String {
    match (a.trim().is_empty(), b.trim().is_empty()) {
        (true, _) => b.trim().to_string(),
        (_, true) => a.trim_end().to_string(),
        _ => format!("{}\n\n{}", a.trim_end(), b.trim()),
    }
}

/// The final text of a text field after `text` was put in with `mode` (Err: the words for the GM). `one_line` joins with a space (a summary).
pub(crate) fn compose_text(current: &str, mode: &str, text: &str, one_line: bool, heading: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() { return Err("There is no text to put in".into()); }
    let cur_empty = current.trim().is_empty();
    let sep = |a: &str, b: &str| if one_line { format!("{} {}", a.trim_end(), b.trim()).trim().to_string() } else { join_paragraphs(a, b) };
    match mode {
        "replace" => Ok(text.to_string()),
        "after" => Ok(if cur_empty { text.to_string() } else { sep(current, text) }),
        "before" => Ok(if cur_empty { text.to_string() } else { sep(text, current) }),
        "section" if one_line => Err("A new ## section needs a field with room for sections: use the description".into()),
        "section" => {
            let has_heading = text.lines().next().is_some_and(|l| l.trim_start().starts_with("## "));
            let block = if has_heading { text.to_string() } else { format!("## {}\n{}", if heading.trim().is_empty() { SECTION_HEADING } else { heading.trim() }, text) };
            Ok(join_paragraphs(current, &block))
        }
        "fill" => Ok(if cur_empty { text.to_string() } else { current.to_string() }),
        other => Err(format!("Unknown mode “{other}”: use replace, after, before, section or fill")),
    }
}

/// The final tags (one comma-separated string) of putting `text` (a list) into `current`
pub(crate) fn compose_tags(current: &str, mode: &str, text: &str) -> Result<String, String> {
    compose_list(current, mode, text, drafts::MAX_TAGS, drafts::MAX_TAG_LEN)
}

/// The same for any list kept as one comma-separated string (tags, other names)
pub(super) fn compose_list(current: &str, mode: &str, text: &str, max: usize, each: usize) -> Result<String, String> {
    let given = drafts::list_of(Some(&Value::String(text.to_string())), max, each);
    if given.is_empty() { return Err("There is nothing to list in the text".into()); }
    match mode {
        "replace" => Ok(drafts::united("", &given, true, 500)),
        "after" => Ok(drafts::united(current, &given, false, 500)),
        "before" => { let mut all = given.clone(); all.extend(current.split([',', ';']).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())); Ok(drafts::united("", &all, true, 500)) }
        "section" => Err("Tags have no sections: use replace, add after, add before or fill only if empty".into()),
        "fill" => Ok(if current.trim().is_empty() { drafts::united("", &given, true, 500) } else { current.to_string() }),
        other => Err(format!("Unknown mode “{other}”")),
    }
}

pub(crate) fn hash_of(s: &str) -> String {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    format!("{:x}-{}", h.finish(), s.len())
}

// ── reading the target ──────────────────────────────────────────────────────────────────────────────────────────────

pub(super) struct Entity {
    id: i64,
    kind: String,
    name: String,
    summary: String,
    body: String,
    tags: String,
    aliases: String,
    template_id: i64,
    fields: Map<String, Value>,
}

pub(super) fn load_entity(db: &Connection, wid: i64, id: i64) -> Option<Entity> {
    db.query_row("SELECT id, kind, name, COALESCE(summary,''), COALESCE(body,''), COALESCE(tags,''), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}'), COALESCE(aliases,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| {
        let cf: String = r.get(7)?;
        Ok(Entity { id: r.get(0)?, kind: r.get(1)?, name: r.get(2)?, summary: r.get(3)?, body: r.get(4)?, tags: r.get(5)?, template_id: r.get(6)?, aliases: r.get(8)?, fields: serde_json::from_str::<Value>(&cf).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default() })
    }).optional().ok().flatten()
}

fn field_label(db: &Connection, e: &Entity, id: &str) -> Result<String, Failure> {
    let fields = crate::entity_fields::template_fields(db, e.template_id);
    match fields.iter().find(|f| f.id == id) {
        Some(f) if f.ftype == "list" => Err((StatusCode::BAD_REQUEST, format!("“{}” is a list field: put text into a text field", f.label))),
        Some(f) => Ok(f.label.clone()),
        None => Err((StatusCode::BAD_REQUEST, format!("“{}” has no template field “{id}”", e.name))),
    }
}

fn label_of(db: &Connection, e: &Entity, t: &Target) -> Result<String, Failure> {
    Ok(match t {
        Target::Name => "Name".into(),
        Target::Aliases => "Other names".into(),
        Target::Summary => "Summary".into(),
        Target::Description => "Description".into(),
        Target::Tags => "Tags".into(),
        Target::GmNote => "GM note".into(),
        Target::Field(f) => field_label(db, e, f)?,
    })
}

fn current_of(db: &Connection, e: &Entity, t: &Target) -> String {
    match t {
        Target::Name => e.name.clone(),
        Target::Aliases => e.aliases.clone(),
        Target::Summary => e.summary.clone(),
        Target::Description => e.body.clone(),
        Target::Tags => e.tags.clone(),
        // a new note is written beside the ones that exist: what counts is whether there are any
        Target::GmNote => db.query_row("SELECT COALESCE(GROUP_CONCAT(content, char(10)), '') FROM entity_notes WHERE entity_id=?1 AND visible_to_players=0", params![e.id], |r| r.get(0)).unwrap_or_default(),
        Target::Field(f) => e.fields.get(f).and_then(Value::as_str).unwrap_or("").to_string(),
    }
}

/// "Replace" keeps the old text's hidden blocks (unless the GM ticked to remove them): how many the new text leaves out, and the text with them added.
/// The new words are cut, never the blocks, when the field has a limit.
fn keeping_hidden(current: &str, new: String, drop_hidden: bool, limit: usize, one_line: bool) -> (String, usize) {
    let hidden = drafts::missing_hidden(current, &new).0;
    if hidden.is_empty() || drop_hidden {
        return (new, hidden.len());
    }
    let room = limit.saturating_sub(hidden.iter().map(|b| b.chars().count() + 2).sum());
    let cut: String = new.chars().take(room).collect();
    let kept = drafts::keep_hidden(current, cut.trim_end()).0;
    (if one_line { kept.split_whitespace().collect::<Vec<_>>().join(" ") } else { kept }, hidden.len())
}

/// What the entity would hold after the put (already cleaned the way the draft pipeline cleans it), the warnings about what was cleaned, and how many
/// hidden blocks of the old text the new one leaves out
fn final_of(db: &Connection, e: &Entity, t: &Target, mode: &str, text: &str, heading: &str, drop_hidden: bool) -> Result<(String, Vec<String>, usize), Failure> {
    let bad = |m: String| (StatusCode::BAD_REQUEST, m);
    let cur = current_of(db, e, t);
    let mut warn = Vec::new();
    let after = match t {
        Target::Name => {
            if mode != "replace" {
                return Err(bad("A name can only be replaced: to keep it and add this one, use “Other names”".into()));
            }
            let name = proposal::one_line(text.trim().trim_start_matches('#'), drafts::MAX_NAME);
            if name.is_empty() {
                return Err(bad("There is no name in the text".into()));
            }
            let taken: bool = db.query_row("SELECT 1 FROM entities WHERE lower(name)=lower(?1) AND id<>?2 AND world_id=(SELECT world_id FROM entities WHERE id=?2)", params![name, e.id], |_| Ok(true)).unwrap_or(false);
            if taken {
                warn.push(format!("Another entity is already called “{name}”."));
            }
            name
        }
        Target::Aliases => compose_list(&cur, mode, text, drafts::MAX_ALIASES, drafts::MAX_ALIAS_LEN).map_err(bad)?,
        Target::Tags => compose_tags(&cur, mode, text).map_err(bad)?,
        Target::Summary => {
            let a = compose_text(&cur, mode, text, true, heading).map_err(bad)?;
            let c = proposal::one_line(&a, drafts::MAX_SUMMARY);
            if c != a.split_whitespace().collect::<Vec<_>>().join(" ") { warn.push(format!("The summary was cut to {} characters.", drafts::MAX_SUMMARY)); }
            c
        }
        Target::GmNote => {
            // a note is added, never merged into an old one: "fill" adds only when there are no GM notes yet
            if mode == "fill" && !cur.trim().is_empty() { cur.clone() } else { compose_text("", "replace", text, false, heading).map_err(bad)? }
        }
        Target::Description | Target::Field(_) => {
            let a = compose_text(&cur, mode, text, false, heading).map_err(bad)?;
            let c = proposal::clean_body(&a, drafts::MAX_BODY);
            if c.chars().count() < a.chars().count() { warn.push(format!("The text was cut to {} characters.", drafts::MAX_BODY)); }
            c
        }
    };
    // text that came out of a chat answer was written from the plain reading: the GM's styled words stay styled
    let after = if mode == "replace" { nd_render::plain::restyle(&cur, &after) } else { after };
    let (after, hidden) = match t {
        Target::Summary if mode == "replace" => keeping_hidden(&cur, after, drop_hidden, drafts::MAX_SUMMARY, true),
        Target::Description | Target::Field(_) if mode == "replace" => keeping_hidden(&cur, after, drop_hidden, drafts::MAX_BODY, false),
        _ => (after, 0),
    };
    Ok((after, warn, hidden))
}

fn diff_of(before: &str, after: &str) -> (Vec<Value>, usize, usize, bool) {
    crate::entity_history::compact_diff(&crate::entity_history::diff_lines(before, after), 2)
}

struct Plan {
    entity: Entity,
    target: Target,
    label: String,
    mode: String,
    before: String,
    after: String,
    warn: Vec<String>,
    /// the GM note that "replace" rewrites
    replaced_note: Option<i64>,
    /// hidden blocks of the old text that the new one leaves out (kept unless `drop_hidden`)
    hidden: usize,
}

fn newest_gm_note(db: &Connection, entity: i64) -> Option<(i64, String)> {
    db.query_row("SELECT id, content FROM entity_notes WHERE entity_id=?1 AND visible_to_players=0 ORDER BY id DESC LIMIT 1", params![entity], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
}

fn s_of<'a>(input: &'a Value, k: &str) -> &'a str { input.get(k).and_then(Value::as_str).unwrap_or("") }

fn plan_of(db: &Connection, wid: i64, input: &Value) -> Result<Plan, Failure> {
    let id = input.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
    let entity = load_entity(db, wid, id).ok_or((StatusCode::NOT_FOUND, "No such entity in this world".to_string()))?;
    let target = Target::parse(s_of(input, "target")).ok_or((StatusCode::BAD_REQUEST, "target must be summary, description, tags, gm_note or field:<id>".to_string()))?;
    let mode = s_of(input, "mode");
    // nothing is replaced unasked where adding is the usual thing
    let mode = if !mode.is_empty() { mode } else if matches!(target, Target::GmNote | Target::Aliases) { "after" } else { "replace" };
    if !MODES.contains(&mode) { return Err((StatusCode::BAD_REQUEST, format!("Unknown mode “{mode}”: use replace, after, before, section or fill"))); }
    let label = label_of(db, &entity, &target)?;
    let drop_hidden = input.get("drop_hidden").and_then(Value::as_bool) == Some(true);
    let (after, mut warn, hidden) = final_of(db, &entity, &target, mode, s_of(input, "text"), s_of(input, "heading"), drop_hidden)?;
    let replaced_note = if target == Target::GmNote && mode == "replace" { newest_gm_note(db, entity.id) } else { None };
    let before = match &replaced_note {
        Some((_, text)) => {
            warn.push("This replaces the newest GM note; the other notes stay.".into());
            text.clone()
        }
        None => current_of(db, &entity, &target),
    };
    Ok(Plan { entity, target, label, mode: mode.to_string(), before, after, warn, replaced_note: replaced_note.map(|n| n.0), hidden })
}

fn plan_json(p: &Plan) -> Value {
    let note = p.target == Target::GmNote && p.replaced_note.is_none();
    // a GM note is added: the diff shows the note that would be added
    let (b, a) = if note { (String::new(), if p.after == p.before { String::new() } else { p.after.clone() }) } else { (p.before.clone(), p.after.clone()) };
    let (lines, added, removed, cut) = diff_of(&b, &a);
    let changed = if note { !a.is_empty() } else { p.before != p.after };
    json!({"ok": true, "entity": {"id": p.entity.id, "kind": p.entity.kind, "name": p.entity.name, "summary": p.entity.summary}, "target": p.target.key(), "label": p.label, "mode": p.mode,
        "before": p.before, "after": p.after, "changed": changed, "added_note": note && changed, "lines": lines, "added": added, "removed": removed, "cut": cut, "base_hash": hash_of(&p.before), "warnings": p.warn, "hidden": p.hidden})
}

/// `POST …/put/preview`
pub(crate) fn preview(db: &Connection, wid: i64, pid: i64, input: &Value) -> Result<Value, Failure> {
    if input.get("create").is_some_and(Value::is_object) { return preview_create(db, wid, pid, input); }
    Ok(plan_json(&plan_of(db, wid, input)?))
}

fn create_fields(db: &Connection, wid: i64, input: &Value) -> Result<Map<String, Value>, Failure> {
    let c = input.get("create").and_then(Value::as_object).cloned().unwrap_or_default();
    let name = proposal::one_line(c.get("name").and_then(Value::as_str).unwrap_or(""), drafts::MAX_NAME);
    if name.is_empty() { return Err((StatusCode::BAD_REQUEST, "A new entity needs a name".into())); }
    let kind_in = c.get("kind").and_then(Value::as_str).unwrap_or("");
    let kind = super::normalize_entity_kind(db, wid, kind_in).ok_or((StatusCode::BAD_REQUEST, format!("Unknown entity kind “{kind_in}”: use one of this world's kinds")))?;
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    out.insert("kind".into(), json!(kind));
    // the text goes into the field the target names; a bulk item may bring several fields at once
    let target = Target::parse(s_of(input, "target")).unwrap_or(Target::Description);
    let text = s_of(input, "text").trim();
    if !text.is_empty() {
        match target {
            Target::Name => {}
            Target::Aliases => { out.insert("aliases".into(), json!(text)); }
            Target::Summary => { out.insert("summary".into(), json!(text)); }
            Target::Tags => { out.insert("tags".into(), json!(text)); }
            Target::GmNote => { out.insert("secrets".into(), json!(text)); }
            _ => { out.insert("body".into(), json!(text)); }
        }
    }
    for k in ["summary", "body", "tags", "aliases", "subtype", "folder", "gm_note"] {
        if let Some(v) = c.get(k).filter(|v| v.as_str().is_some_and(|s| !s.trim().is_empty())) { out.insert(k.into(), v.clone()); }
    }
    // a block for a field the kind's template has goes into that field; another block keeps its own name in the description, its text unchanged
    if let Some(fields) = c.get("fields").and_then(Value::as_object).filter(|f| !f.is_empty()) {
        let (_, values, none) = crate::doc_import::apply::match_fields_in(db, wid, &kind, "", None, fields);
        if !values.is_empty() { out.insert("fields".into(), Value::Object(values)); }
        for (label, value) in none {
            let body = out.get("body").and_then(Value::as_str).unwrap_or("").to_string();
            let block = if value.contains('\n') { format!("**{label}:**\n\n{value}") } else { format!("**{label}:** {value}") };
            out.insert("body".into(), json!(join_paragraphs(&body, &block)));
        }
    }
    Ok(out)
}

fn preview_create(db: &Connection, wid: i64, pid: i64, input: &Value) -> Result<Value, Failure> {
    let f = create_fields(db, wid, input)?;
    let name = f["name"].as_str().unwrap_or("");
    let (clean, checks) = drafts::normalize_entity(db, wid, pid, &f, true);
    let dupes = json!(drafts::dupes(db, wid, pid, &clean, 0));
    let body = clean.get("body").and_then(Value::as_str).unwrap_or("").to_string();
    let mut entity = json!({"id": 0, "kind": f["kind"], "name": name, "summary": clean.get("summary").cloned().unwrap_or(json!(""))});
    for k in ["subtype", "folder", "tags", "aliases", "gm_note"] {
        if let Some(v) = clean.get(k) { entity[k] = v.clone(); }
    }
    if let Some(fields) = clean.get("fields").and_then(Value::as_object) {
        let template = f["kind"].as_str().and_then(|k| crate::doc_import::apply::default_template(db, wid, k)).unwrap_or(0);
        let labels = crate::entity_fields::template_fields(db, template);
        entity["fields"] = fields.iter().map(|(k, v)| json!({"label": labels.iter().find(|l| &l.id == k).map_or(k.as_str(), |l| l.label.as_str()), "value": v})).collect();
    }
    let (lines, added, removed, cut) = diff_of("", &body);
    Ok(json!({"ok": true, "create": true, "entity": entity, "target": "description", "label": "New entity", "mode": "replace",
        "before": "", "after": body, "changed": true, "lines": lines, "added": added, "removed": removed, "cut": cut, "base_hash": "", "dupes": dupes, "warnings": checks.get("warnings").cloned().unwrap_or(json!([]))}))
}

// ── writing ─────────────────────────────────────────────────────────────────────────────────────────────────────────────

fn op_key(op: &str) -> String { format!("put-{}", proposal::one_line(op, 100)) }

fn status_of(db: &Connection, wid: i64, pid: i64, operation: &str) -> Option<(i64, String, String)> {
    db.query_row("SELECT id, status, COALESCE(result_ref,'') FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND operation_id=?3", params![pid, wid, operation], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten()
}

fn stage_and_apply(db: &Connection, wid: i64, pid: i64, user_id: i64, apply_now: bool, operation: &str, title: &str, kind: &str, action: &str, reference: &str, payload: Value, meta: Value) -> Result<(i64, String), Failure> {
    let staged = super::stage_change_in(db, wid, pid, &json!({"kind": kind, "action": action, "ref": reference, "title": title, "operation_id": operation, "payload": payload}))?;
    let _ = staged;
    let (cid, _, _) = status_of(db, wid, pid, operation).ok_or((StatusCode::INTERNAL_SERVER_ERROR, "Could not stage the change".to_string()))?;
    // what this write is, for Drafts & Changes (the write's own record)
    let cur: String = db.query_row("SELECT COALESCE(checks_json,'') FROM ai_project_changes WHERE id=?1", params![cid], |r| r.get(0)).unwrap_or_default();
    let mut checks = serde_json::from_str::<Value>(&cur).ok().filter(Value::is_object).unwrap_or(json!({}));
    checks["put"] = meta;
    let _ = db.execute("UPDATE ai_project_changes SET checks_json=?1 WHERE id=?2", params![checks.to_string(), cid]);
    if !apply_now { return Ok((cid, String::new())); }
    let resp = super::apply_change_by(db, wid, pid, cid, user_id);
    let code = resp.status();
    match status_of(db, wid, pid, operation) {
        Some((_, st, result)) if st == "applied" => Ok((cid, result)),
        _ => Err((if code.is_success() { StatusCode::INTERNAL_SERVER_ERROR } else { code }, "It could not be written; the entity was not changed (the change stays in Drafts & Changes as a draft)".to_string())),
    }
}

pub(super) fn write_note(db: &Connection, wid: i64, pid: i64, user_id: i64, operation: &str, title: &str, e: &Entity, text: &str, replaced: Option<(i64, &str)>, meta: Value) -> Result<(i64, String), Failure> {
    // a note has no draft form: the change row is the record (applied at once), and Undo deletes the note while nobody has touched it
    let now = super::now_secs();
    let failed = || (StatusCode::INTERNAL_SERVER_ERROR, "Could not write the note".to_string());
    let (id, applied) = match replaced {
        Some((id, old)) => {
            db.execute("UPDATE entity_notes SET content=?1 WHERE id=?2 AND entity_id=?3", params![text, id, e.id]).map_err(|_| failed())?;
            (id, json!({"note_id": id, "before": old}))
        }
        None => {
            let id = crate::doc_import::apply::add_note(db, e.id, user_id, text).ok_or_else(failed)?;
            (id, json!({"note_id": id}))
        }
    };
    let checks = json!({"put": meta, "applied": applied});
    db.execute("INSERT INTO ai_project_changes (world_id, project_id, operation_id, kind, action, ref, title, payload_json, before_json, result_ref, status, created_at, updated_at, checks_json) VALUES (?1,?2,?3,'gm_note','create',?4,?5,?6,'{}',?7,'applied',?8,?8,?9)",
        params![wid, pid, operation, e.id.to_string(), title, json!({"text": text}).to_string(), id.to_string(), now, checks.to_string()]).map_err(|_| (StatusCode::CONFLICT, "That operation id is already used".to_string()))?;
    Ok((db.last_insert_rowid(), id.to_string()))
}

/// One put (a single request, or one item of a bulk). Ok: the report of what happened.
pub(crate) fn apply_one(db: &Connection, wid: i64, pid: i64, user_id: i64, input: &Value, group: &str) -> Result<Value, (StatusCode, Value)> {
    let fail = |c: StatusCode, m: String| (c, json!({"ok": false, "detail": m}));
    let op = {
        let o = s_of(input, "op_id");
        if o.is_empty() { let mut h = DefaultHasher::new(); input.to_string().hash(&mut h); format!("auto-{:x}", h.finish()) } else { o.to_string() }
    };
    let operation = op_key(&op);
    // one put at a time: two requests of the same click run on their own connections, and without this both pass the check below and both report the write as theirs
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // a repeated request (a double click, a retry): what the first one did, never a second write
    if let Some((cid, st, result)) = status_of(db, wid, pid, &operation) {
        if st == "applied" || st == "undone" { return Ok(json!({"ok": true, "applied": st == "applied", "replayed": true, "change_id": cid, "entity_id": result.parse::<i64>().unwrap_or(0), "status": st})); }
    }
    // "stage only": the same final text, kept as a draft in Drafts & Changes for the GM to apply (a GM note has no draft form and is always written at once)
    let stage_only = input.get("stage_only").and_then(Value::as_bool) == Some(true);
    let meta_of = |mode: &str, target: &str| json!({"mode": mode, "target": target, "group": group, "op": op});
    if let Some(c) = input.get("create").filter(|c| c.is_object()) {
        let f = create_fields(db, wid, input).map_err(|(c, m)| fail(c, m))?;
        let name = f["name"].as_str().unwrap_or("").to_string();
        let title = format!("Create “{name}” (World Workbench)");
        let _ = c;
        return match stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity", "create", "", Value::Object(f), meta_of("create", "new")) {
            Ok((cid, _)) if stage_only => Ok(json!({"ok": true, "applied": false, "staged": true, "created": false, "change_id": cid, "name": name, "label": "New entity"})),
            Ok((cid, result)) => Ok(json!({"ok": true, "applied": true, "created": true, "change_id": cid, "entity_id": result.parse::<i64>().unwrap_or(0), "name": name, "label": "New entity"})),
            Err((c, m)) => Err(fail(c, m)),
        };
    }
    let p = plan_of(db, wid, input).map_err(|(c, m)| fail(c, m))?;
    let now_hash = hash_of(&p.before);
    let given = s_of(input, "base_hash");
    if !given.is_empty() && given != now_hash {
        // the same click may have been written by a request that ran at the same moment: that is a repeat, not a conflict
        if let Some((cid, st, result)) = status_of(db, wid, pid, &operation) {
            if st == "applied" || st == "undone" { return Ok(json!({"ok": true, "applied": st == "applied", "replayed": true, "change_id": cid, "entity_id": result.parse::<i64>().unwrap_or(0), "status": st})); }
        }
        return Err((StatusCode::CONFLICT, json!({"ok": false, "changed": true, "detail": format!("“{}” changed after the preview, so nothing was written. Check the new preview and apply again.", p.entity.name), "preview": plan_json(&p)})));
    }
    let pj = plan_json(&p);
    if pj["changed"] != json!(true) {
        return Ok(json!({"ok": true, "applied": false, "noop": true, "entity_id": p.entity.id, "name": p.entity.name, "label": p.label, "detail": "Nothing to change: the entity already has this text (or the field is not empty)."}));
    }
    let title = format!("Put into {} · {} ({})", p.entity.name, p.label, p.mode);
    let reference = p.entity.id.to_string();
    let meta = meta_of(&p.mode, &p.target.key());
    let written = match &p.target {
        Target::Name => stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity", "update", &reference, json!({"name": p.after}), meta),
        Target::Aliases => stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity", "update", &reference, json!({"aliases": p.after.split(", ").filter(|a| !a.is_empty()).collect::<Vec<_>>(), "replace_lists": true}), meta),
        Target::Summary => stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity", "update", &reference, json!({"summary": p.after}), meta),
        Target::Description => stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity", "update", &reference, json!({"body": p.after}), meta),
        Target::Tags => stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity", "update", &reference, json!({"tags": p.after.split(", ").collect::<Vec<_>>(), "replace_lists": true}), meta),
        Target::GmNote => write_note(db, wid, pid, user_id, &operation, &title, &p.entity, &p.after, p.replaced_note.map(|id| (id, p.before.as_str())), meta),
        Target::Field(f) => {
            let mut cf = p.entity.fields.clone();
            cf.insert(f.clone(), json!(p.after));
            stage_and_apply(db, wid, pid, user_id, !stage_only, &operation, &title, "entity_stats", "update", &reference, json!({"body": p.entity.body, "custom_fields": cf, "template_id": p.entity.template_id}), meta)
        }
    };
    match written {
        Ok((cid, _)) if stage_only && p.target != Target::GmNote => Ok(json!({"ok": true, "applied": false, "staged": true, "change_id": cid, "entity_id": p.entity.id, "name": p.entity.name, "label": p.label, "mode": p.mode, "added": pj["added"], "removed": pj["removed"], "warnings": p.warn, "hidden": p.hidden})),
        Ok((cid, _)) => Ok(json!({"ok": true, "applied": true, "change_id": cid, "entity_id": p.entity.id, "name": p.entity.name, "label": p.label, "mode": p.mode, "added": pj["added"], "removed": pj["removed"], "warnings": p.warn,
            "hidden_kept": if input.get("drop_hidden").and_then(Value::as_bool) == Some(true) { 0 } else { p.hidden }})),
        Err((c, m)) => Err(fail(c, m)),
    }
}

/// `POST …/put/apply`
pub(crate) fn apply(db: &Connection, wid: i64, pid: i64, user_id: i64, input: &Value) -> (StatusCode, Value) {
    match apply_one(db, wid, pid, user_id, input, "") { Ok(v) => (StatusCode::OK, v), Err((c, v)) => (c, v) }
}

/// `POST …/put/bulk` `{items: [...], group?}`: each item on its own, one report
pub(crate) fn bulk(db: &Connection, wid: i64, pid: i64, user_id: i64, input: &Value) -> (StatusCode, Value) {
    let Some(items) = input.get("items").and_then(Value::as_array).filter(|a| !a.is_empty()) else { return (StatusCode::BAD_REQUEST, json!({"ok": false, "detail": "Send a list of items to put"})) };
    if items.len() > MAX_BULK { return (StatusCode::BAD_REQUEST, json!({"ok": false, "detail": format!("At most {MAX_BULK} items at a time")})); }
    let group = { let g = s_of(input, "group"); if g.is_empty() { format!("g{}", super::now_secs()) } else { proposal::one_line(g, 60) } };
    let (mut applied, mut noop, mut failed) = (0, 0, 0);
    let mut results = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let mut item = item.clone();
        // an item without its own operation id gets one from the group and its place, so a repeated bulk request cannot write twice
        if item.get("op_id").and_then(Value::as_str).unwrap_or("").is_empty() { item["op_id"] = json!(format!("{group}-{i}")); }
        match apply_one(db, wid, pid, user_id, &item, &group) {
            Ok(mut v) => { if v["noop"] == json!(true) { noop += 1; } else if v["applied"] == json!(true) { applied += 1; } v["i"] = json!(i); results.push(v); }
            Err((c, mut v)) => { failed += 1; v["i"] = json!(i); v["status"] = json!(c.as_u16()); results.push(v); }
        }
    }
    (StatusCode::OK, json!({"ok": true, "group": group, "applied": applied, "noop": noop, "failed": failed, "results": results,
        "change_ids": results.iter().filter(|r| r["applied"] == json!(true) && r["replayed"] != json!(true)).filter_map(|r| r["change_id"].as_i64()).collect::<Vec<_>>()}))
}

// ── the picker ──────────────────────────────────────────────────────────────────────────────────────────────────────────

fn translit(c: char) -> &'static str {
    match c {
        'а' => "a", 'б' => "b", 'в' => "v", 'г' => "g", 'д' => "d", 'е' | 'ё' | 'э' => "e", 'ж' => "zh", 'з' => "z", 'и' | 'і' => "i", 'й' | 'ы' => "y", 'к' => "k", 'л' => "l", 'м' => "m",
        'н' => "n", 'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'у' => "u", 'ф' => "f", 'х' => "h", 'ц' => "c", 'ч' => "ch", 'ш' | 'щ' => "sh", 'ю' => "yu", 'я' => "ya", 'ъ' | 'ь' => "",
        _ => "",
    }
}

/// A search key that is the same for a name in Cyrillic and its Latin spelling: lower case, Cyrillic letters turned into Latin ones, only letters and digits kept
pub(crate) fn search_key(s: &str) -> String {
    let mut out = String::new();
    for c in nd_render::plain::skeleton(s).chars() {
        if c.is_ascii_alphanumeric() { out.push(c); } else if ('а'..='я').contains(&c) || c == 'ё' || c == 'і' { out.push_str(translit(c)); } else if c.is_alphanumeric() { out.push(c); }
    }
    // the spellings differ between transliterations (ck/k/c, y/i, double letters): fold them
    let out = out.replace("ck", "k").replace('k', "c").replace('y', "i");
    out.chars().fold(String::new(), |mut acc, c| { if acc.chars().last() != Some(c) { acc.push(c); } acc })
}

/// the entity a chat is about: the one its recent answers cite most
fn about_entity(db: &Connection, wid: i64, pid: i64, chat_id: i64) -> Option<i64> {
    let raw: String = db.query_row("SELECT messages_json FROM ai_project_chats WHERE id=?1 AND project_id=?2 AND world_id=?3", params![chat_id, pid, wid], |r| r.get(0)).optional().ok()??;
    let msgs = serde_json::from_str::<Value>(&raw).ok()?.as_array()?.clone();
    let mut counts: Vec<(i64, usize)> = Vec::new();
    for m in msgs.iter().rev().filter(|m| m["role"] == "assistant").take(6) {
        for c in m.get("citations").and_then(Value::as_array).into_iter().flatten().filter(|c| c["kind"] == "entity") {
            if let Some(id) = c["ref"].as_str().and_then(|r| r.parse::<i64>().ok()) {
                match counts.iter_mut().find(|x| x.0 == id) { Some(x) => x.1 += 1, None => counts.push((id, 1)) }
            }
        }
    }
    counts.into_iter().max_by_key(|x| x.1).map(|x| x.0)
}

/// `GET …/put/entities?q=&chat_id=&hint=`
pub(crate) fn entities(db: &Connection, wid: i64, pid: i64, q: &str, chat_id: i64, hint: &str) -> Value {
    let rows: Vec<(i64, String, String, String, String)> = db.prepare("SELECT id, kind, name, COALESCE(summary,''), COALESCE(aliases,'') FROM entities WHERE world_id=?1 ORDER BY name LIMIT 6000")
        .and_then(|mut s| s.query_map(params![wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    let recent: Vec<i64> = db.prepare("SELECT ref FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND operation_id LIKE 'put-%' AND status='applied' AND kind IN ('entity','entity_stats','gm_note') AND action IN ('update','create') ORDER BY id DESC LIMIT 40")
        .and_then(|mut s| s.query_map(params![pid, wid], |r| r.get::<_, String>(0)).map(|it| it.flatten().filter_map(|x| x.parse::<i64>().ok()).collect())).unwrap_or_default();
    let mut recent_ids: Vec<i64> = Vec::new();
    for r in recent { if !recent_ids.contains(&r) { recent_ids.push(r); } if recent_ids.len() >= RECENT_PUTS { break; } }
    let about = if chat_id > 0 { about_entity(db, wid, pid, chat_id) } else { None };
    let hint_l = hint.to_lowercase();
    let hint_key = search_key(hint);
    let qk = search_key(q);
    let ql = q.trim().to_lowercase();
    let mut out: Vec<(i32, Value)> = Vec::new();
    for (id, kind, name, summary, aliases) in rows {
        // (primary.rs) by name or other name, in either spelling
        let found = (!ql.is_empty()).then(|| super::primary::name_match(&name, &aliases, q)).flatten();
        if !ql.is_empty() && found.is_none() { continue; }
        let nk = search_key(&name);
        let named = !hint.is_empty() && std::iter::once(name.as_str()).chain(aliases.split([',', ';'])).map(str::trim).any(|n| {
            let k = search_key(n);
            n.chars().count() >= MIN_NAME_HINT && (hint_l.contains(&n.to_lowercase()) || (!k.is_empty() && k.len() >= MIN_NAME_HINT && hint_key.contains(&k)))
        });
        let is_about = about == Some(id);
        let is_recent = recent_ids.contains(&id);
        // the best first: the entity the chat is about, then ones put into lately, then the ones the text names, then an exact name, then the rest
        let exact = !ql.is_empty() && (name.to_lowercase() == ql || nk == qk || found.as_ref().is_some_and(|f| f.0 < 2));
        let rank = if is_about { 0 } else if is_recent { 1 } else if named { 2 } else if exact { 3 } else if !ql.is_empty() && (name.to_lowercase().starts_with(&ql) || nk.starts_with(&qk)) { 4 } else { 5 };
        let rank = if !ql.is_empty() && exact { rank.min(0) } else { rank };
        out.push((rank, json!({"id": id, "kind": kind, "name": name, "summary": summary.chars().take(140).collect::<String>(), "about": is_about, "recent": is_recent, "named": named, "exact": exact, "alias": found.and_then(|f| f.1)})));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1["name"].as_str().unwrap_or("").to_lowercase().cmp(&b.1["name"].as_str().unwrap_or("").to_lowercase())));
    let kind_hint = super::create_ctx::kind_hint_of(db, wid, &hint.chars().take(300).collect::<String>()).unwrap_or_default();
    json!({"ok": true, "kind_hint": kind_hint, "entities": out.into_iter().take(if ql.is_empty() { PICKER_LIMIT } else { SEARCH_LIMIT }).map(|x| x.1).collect::<Vec<_>>(), "about": about})
}

/// The template fields (id, label) of an entity that text can be put into
pub(crate) fn fields_of(db: &Connection, wid: i64, id: i64) -> Value {
    let Some(e) = load_entity(db, wid, id) else { return json!({"ok": false}) };
    let fields: Vec<Value> = crate::entity_fields::template_fields(db, e.template_id).iter().filter(|f| f.ftype != "list").map(|f| json!({"id": f.id, "label": f.label, "type": f.ftype})).collect();
    json!({"ok": true, "fields": fields, "kind": e.kind, "name": e.name})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_mode_composes_from_the_current_text() {
        let cur = "The Barracks house the guard.";
        assert_eq!(compose_text(cur, "replace", "New.", false, "").unwrap(), "New.");
        assert_eq!(compose_text(cur, "after", "Also drills.", false, "").unwrap(), "The Barracks house the guard.\n\nAlso drills.");
        assert_eq!(compose_text(cur, "before", "Overview.", false, "").unwrap(), "Overview.\n\nThe Barracks house the guard.");
        assert_eq!(compose_text(cur, "section", "A cellar.", false, "Cellar").unwrap(), "The Barracks house the guard.\n\n## Cellar\nA cellar.");
        assert_eq!(compose_text(cur, "section", "## Own heading\nBody.", false, "").unwrap(), "The Barracks house the guard.\n\n## Own heading\nBody.");
        assert_eq!(compose_text("", "section", "Text.", false, "").unwrap(), format!("## {SECTION_HEADING}\nText."));
        assert_eq!(compose_text(cur, "fill", "Other.", false, "").unwrap(), cur, "not empty: left alone");
        assert_eq!(compose_text("  ", "fill", "Other.", false, "").unwrap(), "Other.");
        assert_eq!(compose_text("", "after", "T.", false, "").unwrap(), "T.", "nothing to add after");
    }

    #[test]
    fn a_summary_stays_one_line_and_refuses_sections() {
        assert_eq!(compose_text("A fort.", "after", "On a hill.", true, "").unwrap(), "A fort. On a hill.");
        assert_eq!(compose_text("A fort.", "before", "Old.", true, "").unwrap(), "Old. A fort.");
        assert!(compose_text("A fort.", "section", "x", true, "").unwrap_err().contains("sections"));
        assert!(compose_text("a", "replace", "   ", false, "").is_err());
        assert!(compose_text("a", "weird", "x", false, "").unwrap_err().contains("Unknown mode"));
    }

    #[test]
    fn tags_are_united_replaced_or_filled() {
        assert_eq!(compose_tags("guard, fort", "after", "Fort, siege").unwrap(), "guard, fort, siege");
        assert_eq!(compose_tags("guard, fort", "replace", "a, b").unwrap(), "a, b");
        assert_eq!(compose_tags("guard", "before", "first").unwrap(), "first, guard");
        assert_eq!(compose_tags("guard", "fill", "x").unwrap(), "guard");
        assert_eq!(compose_tags("", "fill", "x, y").unwrap(), "x, y");
        assert!(compose_tags("a", "section", "x").is_err() && compose_tags("a", "after", " , ").is_err());
    }

    #[test]
    fn the_same_text_has_the_same_hash_and_another_does_not() {
        assert_eq!(hash_of("abc"), hash_of("abc"));
        assert_ne!(hash_of("abc"), hash_of("abd"));
    }

    #[test]
    fn cyrillic_and_latin_names_find_each_other() {
        assert_eq!(search_key("Казармы"), search_key("Kazarmy"));
        assert_eq!(search_key("Барак"), search_key("Barak"));
        assert!(search_key("Железная Гильдия").contains(&search_key("Гильдия")));
        assert!(search_key("Iron Guild").contains(&search_key("guild")));
        assert_eq!(search_key("Ёлка"), search_key("elka"));
        assert!(Target::parse("field:hp") == Some(Target::Field("hp".into())) && Target::parse("nope").is_none());
    }
}
