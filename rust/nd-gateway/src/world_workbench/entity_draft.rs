//! The Entities tab of the World Workbench (docs/ENTITIES_TAB_PLAN.md): one draft row makes one entity.
//!
//! The work in progress lives in `ai_entity_drafts`, one row per draft, every form field with its own revision number, so two devices never overwrite each
//! other silently and a reload loses nothing. **Create** builds the payload from the row (never from the request) and writes it through the same
//! `stage_change` / apply path as every other Workbench write, under a fixed operation id, so a double click makes one entity and Undo works as usual.
//! GM-only: the Workbench router refuses everyone else before it gets here, and has already checked that the project belongs to the world.
use super::{drafts, entity_run};
use crate::config::Config;
use crate::doc_import::{apply as di_apply, proposal};
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

/// Unfinished drafts one project keeps; the next one is refused, nothing is deleted by itself
const MAX_OPEN: i64 = 50;
const MAX_IDEA: usize = 4_000;
const MAX_ALIAS_TEXT: usize = 800;
const MAX_TAG_TEXT: usize = 600;
const MAX_FIELD_VALUES: usize = 100;
const MAX_FIELD_CHARS: usize = 40_000;
const STEPS: [&str; 5] = ["idea", "questions", "ideas", "form", "preview"];
/// Most recently made entities listed under "Made here"
const MADE_SHOWN: usize = 10;

#[derive(Clone)]
pub(super) struct Draft {
    pub id: i64,
    pub status: String,
    pub step: String,
    pub idea: String,
    pub fields: Map<String, Value>,
    /// suggestions not used yet: `{field: {options, cut, note}}`
    pub offers: Map<String, Value>,
    /// the value of a field before a suggestion was used: `{field: {v, by}}`
    pub undo: Map<String, Value>,
    /// the last AI step (see `entity_run`)
    pub run: Map<String, Value>,
    /// the questions, their answers and how often others were asked for (see `entity_ask`)
    pub ask: Map<String, Value>,
    /// what the Ideas step found and what the GM set aside (see `entity_ideas`)
    pub ideas: Map<String, Value>,
    pub change_id: i64,
    pub entity_id: i64,
    pub creates: i64,
    pub updated_at: i64,
    /// the entity this draft edits; 0: the draft makes a new one
    pub target: i64,
    /// an edit's memory: the entity's text it started from, and its saves (see `entity_edit`)
    pub edit: Map<String, Value>,
    /// the entries the GM tagged and the ones they said not to read: `{ids, not}` (focus.rs)
    pub primary: Map<String, Value>,
    /// "Look at pictures" for this draft; "" = the project's setting
    pub look: String,
}

impl Draft {
    pub(super) fn value(&self, key: &str) -> Value {
        self.fields.get(key).and_then(|f| f.get("v")).cloned().unwrap_or(Value::Null)
    }
    pub(super) fn text(&self, key: &str) -> String {
        self.value(key).as_str().unwrap_or("").to_string()
    }
    fn ids(&self, key: &str) -> Vec<i64> {
        self.primary.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default()
    }
    pub(super) fn tagged(&self) -> Vec<i64> {
        self.ids("ids")
    }
    pub(super) fn not_these(&self) -> Vec<i64> {
        self.ids("not")
    }
    pub(super) fn rev(&self, key: &str) -> i64 {
        self.fields.get(key).and_then(|f| f.get("rev")).and_then(Value::as_i64).unwrap_or(0)
    }
}

const COLUMNS: &str = "id, status, step, idea, fields_json, change_id, entity_id, creates, updated_at, offers_json, undo_json, run_json, ask_json, ideas_json, target_id, edit_json, primary_json, look";

fn object_at(r: &rusqlite::Row, i: usize) -> rusqlite::Result<Map<String, Value>> {
    Ok(serde_json::from_str::<Value>(&r.get::<_, String>(i)?).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default())
}

fn row_of(r: &rusqlite::Row) -> rusqlite::Result<Draft> {
    Ok(Draft {
        id: r.get(0)?,
        status: r.get(1)?,
        step: r.get(2)?,
        idea: r.get(3)?,
        fields: object_at(r, 4)?,
        offers: object_at(r, 9)?,
        undo: object_at(r, 10)?,
        run: object_at(r, 11)?,
        ask: object_at(r, 12)?,
        ideas: object_at(r, 13)?,
        change_id: r.get(5)?,
        entity_id: r.get(6)?,
        creates: r.get(7)?,
        updated_at: r.get(8)?,
        target: r.get(14)?,
        edit: object_at(r, 15)?,
        primary: object_at(r, 16)?,
        look: r.get(17)?,
    })
}

pub(super) fn fetch(db: &Connection, wid: i64, pid: i64, did: i64) -> Option<Draft> {
    db.query_row(&format!("SELECT {COLUMNS} FROM ai_entity_drafts WHERE id=?1 AND project_id=?2 AND world_id=?3"), params![did, pid, wid], row_of).optional().ok().flatten()
}

/// The draft as it really is: one whose entity was undone (here or in Drafts & Changes) is in progress again, ready to be created anew.
pub(super) fn load(db: &Connection, wid: i64, pid: i64, did: i64) -> Option<Draft> {
    let d = fetch(db, wid, pid, did)?;
    if d.status != "created" {
        // an edit follows its entity: see `entity_edit::sync`
        return Some(super::entity_edit::sync(db, wid, pid, d));
    }
    let change: Option<String> = db.query_row("SELECT status FROM ai_project_changes WHERE id=?1 AND project_id=?2", params![d.change_id, pid], |r| r.get(0)).optional().ok().flatten();
    if change.as_deref() != Some("undone") {
        return Some(d);
    }
    let _ = db.execute("UPDATE ai_entity_drafts SET status='open', step='form', entity_id=0, change_id=0, creates=creates+1, updated_at=?1 WHERE id=?2 AND status='created' AND change_id=?3", params![super::now_secs(), did, d.change_id]);
    fetch(db, wid, pid, did)
}

pub(super) fn missing_draft() -> Response<Body> {
    super::detail(StatusCode::NOT_FOUND, "No such draft in this project")
}

// ── what the world offers the form ──────────────────────────────────────────────────────────────────────────────────────

fn world_row(db: &Connection, wid: i64) -> Option<Map<String, Value>> {
    db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()
}

/// `[{id, label, icon, subtypes}]`: the world's kinds, its own ones with their labels
pub(super) fn kinds(db: &Connection, wid: i64) -> Vec<Value> {
    let world = world_row(db, wid);
    let Some((ids, icons, subtypes)) = nd_render::app::effective_kind_tables(world.as_ref()) else { return vec![] };
    let customs: Vec<Value> = world.as_ref().and_then(|w| w.get("custom_kinds_json")).and_then(Value::as_str).and_then(|s| serde_json::from_str::<Vec<Value>>(s).ok()).unwrap_or_default();
    ids.as_array().map(|a| a.iter().filter_map(Value::as_str).map(|id| {
        let label = customs.iter().rev().find(|c| c["id"] == id).and_then(|c| c["label"].as_str()).map(str::to_string).unwrap_or_else(|| {
            let mut c = id.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        });
        json!({"id": id, "label": label, "icon": icons.get(id).cloned().unwrap_or(json!("🏷")), "subtypes": subtypes.get(id).cloned().unwrap_or(json!([]))})
    }).collect()).unwrap_or_default()
}

fn templates(db: &Connection, wid: i64) -> Vec<Value> {
    let rows: Vec<(i64, String, String, String)> = db.prepare("SELECT id, name, COALESCE(kind,''), COALESCE(fields_json,'[]') FROM entity_templates WHERE world_id IS NULL OR world_id=?1 ORDER BY (world_id IS NULL), id")
        .and_then(|mut s| s.query_map(params![wid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect())).unwrap_or_default();
    rows.into_iter().map(|(id, name, kind, blob)| {
        let fields: Vec<Value> = crate::entity_fields::parse_fields(&blob).into_iter().map(|f| json!({"id": f.id, "label": f.label, "type": f.ftype, "section": f.section, "options": f.options})).collect();
        json!({"id": id, "name": name, "kind": kind, "fields": fields})
    }).collect()
}

fn folders(db: &Connection, wid: i64) -> Vec<String> {
    db.prepare("SELECT DISTINCT folder FROM entities WHERE world_id=?1 AND COALESCE(folder,'')<>'' ORDER BY folder LIMIT 500")
        .and_then(|mut s| s.query_map(params![wid], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default()
}

// ── the payload of a create, from the row alone ─────────────────────────────────────────────────────────────────────────

/// The template the draft's fields are written with: the one chosen (when it fits the kind), none when the GM chose none, else the kind's own.
pub(super) fn template_of(db: &Connection, wid: i64, d: &Draft, kind: &str) -> Option<i64> {
    let fits = |t: i64| db.query_row("SELECT 1 FROM entity_templates WHERE id=?1 AND (world_id IS NULL OR world_id=?2) AND (COALESCE(kind,'')='' OR kind=?3)", params![t, wid, kind], |_| Ok(())).is_ok();
    match d.value("template_id").as_i64() {
        // an entity that exists keeps its own template, whatever it is
        t if d.target > 0 => t.filter(|t| *t > 0),
        Some(0) => None,
        Some(t) if fits(t) => Some(t),
        _ => di_apply::default_template(db, wid, kind),
    }
}

/// The values of the fields the template has, and how many filled ones it does not have (they are not written)
fn template_values(db: &Connection, d: &Draft, template: Option<i64>) -> (Map<String, Value>, usize) {
    let known = template.map(|t| crate::entity_fields::template_fields(db, t)).unwrap_or_default();
    let (mut out, mut left) = (Map::new(), 0);
    for (id, v) in d.value("fields").as_object().cloned().unwrap_or_default() {
        if v.as_str().is_some_and(|s| s.trim().is_empty()) || v.is_null() {
            continue;
        }
        if known.iter().any(|f| f.id == id && f.ftype != "list") {
            out.insert(id, v);
        } else {
            left += 1;
        }
    }
    (out, left)
}

/// The payload and the number of filled template fields it leaves out
fn payload_of(db: &Connection, wid: i64, d: &Draft) -> (Map<String, Value>, usize) {
    let mut p = Map::new();
    for key in ["name", "kind", "subtype", "aliases", "summary", "body", "tags", "folder", "gm_note"] {
        let v = d.text(key);
        if !v.trim().is_empty() {
            p.insert(key.into(), json!(v));
        }
    }
    p.insert("visible_to_players".into(), json!(d.value("visible") == json!(true)));
    let relations = d.value("relations");
    if relations.as_array().is_some_and(|a| !a.is_empty()) {
        p.insert("relations".into(), relations);
    }
    let template = template_of(db, wid, d, &d.text("kind"));
    let (values, left) = template_values(db, d, template);
    if let Some(t) = template.filter(|t| !values.is_empty() || d.value("template_id").as_i64() == Some(*t)) {
        p.insert("template_id".into(), json!(t));
    }
    if !values.is_empty() {
        p.insert("fields".into(), Value::Object(values));
    }
    (p, left)
}

/// Connections whose entity is no longer in this world
fn gone_relations(db: &Connection, wid: i64, d: &Draft) -> Vec<Value> {
    d.value("relations").as_array().map(|a| a.iter().filter(|r| {
        let id = r.get("to_id").and_then(Value::as_i64).unwrap_or(0);
        db.query_row("SELECT 1 FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |_| Ok(())).is_err()
    }).cloned().collect()).unwrap_or_default()
}

/// What is missing, thin or already in the world: computed when read, never stored
fn checks(db: &Connection, wid: i64, pid: i64, d: &Draft) -> Value {
    let (payload, left) = payload_of(db, wid, d);
    let missing: Vec<&str> = ["name", "kind"].into_iter().filter(|k| d.text(k).trim().is_empty()).collect();
    let mut gaps: Vec<&str> = Vec::new();
    if d.text("summary").trim().is_empty() { gaps.push("summary"); }
    if d.text("body").split_whitespace().count() < 40 { gaps.push("body"); }
    if d.text("tags").trim().is_empty() { gaps.push("tags"); }
    if !payload.contains_key("relations") && (d.target == 0 || super::entity_edit::connections(db, wid, d.target).is_empty()) { gaps.push("relations"); }
    if let Some(t) = template_of(db, wid, d, &d.text("kind")) {
        let filled = payload.get("fields").and_then(Value::as_object).map_or(0, Map::len);
        if crate::entity_fields::template_fields(db, t).iter().filter(|f| f.ftype != "list").count() > filled { gaps.push("fields"); }
    }
    let mut warnings: Vec<Value> = if missing.is_empty() {
        drafts::normalize_entity(db, wid, pid, &payload, true).1["warnings"].as_array().cloned().unwrap_or_default()
    } else {
        vec![]
    };
    if left > 0 {
        warnings.push(json!(format!("{left} filled field(s) belong to another template and will not be saved.")));
    }
    let mut duplicates = if d.status == "open" { drafts::dupes(db, wid, pid, &payload, 0) } else { vec![] };
    // the entity being edited is not a duplicate of itself
    duplicates.retain(|x| d.target == 0 || x["id"] != json!(d.target));
    let sure = drafts::sure_duplicate(&duplicates).cloned();
    json!({"missing": missing, "gaps": gaps, "warnings": warnings, "duplicates": duplicates, "sure_duplicate": sure, "gone_relations": gone_relations(db, wid, d)})
}

pub(super) fn draft_json(cfg: &Config, db: &Connection, wid: i64, pid: i64, d: &Draft) -> Value {
    let (newer, job) = entity_run::settle(db, wid, pid, d);
    let d = newer.as_ref().unwrap_or(d);
    let entity = (d.entity_id > 0).then(|| {
        let name: Option<String> = db.query_row("SELECT name FROM entities WHERE id=?1 AND world_id=?2", params![d.entity_id, wid], |r| r.get(0)).optional().ok().flatten();
        name.map(|n| json!({"id": d.entity_id, "name": n, "url": format!("/entity/{}", d.entity_id)}))
    }).flatten();
    json!({"id": d.id, "status": d.status, "step": d.step, "idea": d.idea, "fields": d.fields, "change_id": d.change_id, "entity": entity, "updated_at": d.updated_at,
           "offers": d.offers, "undo": d.undo.keys().collect::<Vec<_>>(), "run": entity_run::run_view(cfg, db, d, &job), "ask": super::entity_ask::view(d), "ideas": super::entity_ideas::view(db, wid, pid, d),
           "target_id": d.target, "edit": (d.target > 0).then(|| super::entity_edit::view(db, wid, d)),
           "primary": super::primary::chips(db, wid, &d.tagged()), "look": d.look,
           "checks": checks(db, wid, pid, d)})
}

pub(super) fn answer(cfg: &Config, db: &Connection, wid: i64, pid: i64, d: &Draft, status: StatusCode) -> Response<Body> {
    super::reply(status, &json!({"ok": true, "draft": draft_json(cfg, db, wid, pid, d)}))
}

// ── routes ──────────────────────────────────────────────────────────────────────────────────────────────────────────────

/// `GET …/entity-drafts`: the drafts in progress, the entities made here, and what the form needs from the world
pub(super) fn list(cfg: &Config, db: &Connection, wid: i64, pid: i64) -> Response<Body> {
    let ids = |status: &str| -> Vec<i64> {
        db.prepare("SELECT id FROM ai_entity_drafts WHERE project_id=?1 AND world_id=?2 AND status=?3 ORDER BY updated_at DESC, id DESC LIMIT 200")
            .and_then(|mut s| s.query_map(params![pid, wid, status], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default()
    };
    // reading the made ones first puts undone drafts back in progress
    let mut made = Vec::new();
    for id in ids("created") {
        let Some(d) = load(db, wid, pid, id).filter(|d| d.status == "created") else { continue };
        if made.len() >= MADE_SHOWN {
            continue;
        }
        let row: Option<(String, String)> = db.query_row("SELECT name, kind FROM entities WHERE id=?1 AND world_id=?2", params![d.entity_id, wid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
        if let Some((name, kind)) = row {
            made.push(json!({"id": d.id, "entity_id": d.entity_id, "name": name, "kind": kind, "url": format!("/entity/{}", d.entity_id), "updated_at": d.updated_at}));
        }
    }
    let open: Vec<Value> = ids("open").into_iter().filter_map(|id| load(db, wid, pid, id)).map(|d| {
        let mut row = json!({"id": d.id, "name": d.text("name"), "idea": d.idea.chars().take(80).collect::<String>(), "kind": d.text("kind"), "step": d.step, "updated_at": d.updated_at});
        if d.target > 0 {
            let (entity, pending, saved) = super::entity_edit::summary(db, wid, &d);
            row["target_id"] = json!(d.target);
            row["target_name"] = json!(entity);
            row["pending"] = json!(pending);
            row["saved"] = json!(saved);
        }
        row
    }).collect();
    let kinds = kinds(db, wid);
    let defaults: Map<String, Value> = kinds.iter().filter_map(|k| k["id"].as_str()).filter_map(|k| di_apply::default_template(db, wid, k).map(|t| (k.to_string(), json!(t)))).collect();
    super::reply(StatusCode::OK, &json!({"ok": true, "drafts": open, "made": made, "kinds": kinds, "templates": templates(db, wid), "default_templates": defaults, "folders": folders(db, wid),
        "ai": entity_run::ai_state(db, wid, pid), "writers": super::world_fit::writers(cfg, db), "settings": super::settings::project_entity_tab(db, wid, pid), "output_language": super::settings::entity_output_language(db, wid, pid), "look_pictures": super::settings::look_pictures(db, wid, pid)}))
}

/// `POST …/entity-drafts` `{idea?, kind?}`
pub(super) fn create_draft(cfg: &Config, db: &Connection, wid: i64, pid: i64, user_id: i64, input: &Map<String, Value>) -> Response<Body> {
    let idea = input.get("idea").and_then(Value::as_str).unwrap_or("");
    if idea.chars().count() > MAX_IDEA {
        return super::detail(StatusCode::BAD_REQUEST, "The idea is too long (at most 4,000 characters)");
    }
    let mut fields = Map::new();
    if let Some(k) = input.get("kind").and_then(Value::as_str).filter(|k| !k.is_empty()) {
        let Some(k) = super::normalize_entity_kind(db, wid, k) else { return super::detail(StatusCode::BAD_REQUEST, "Unknown entity kind for this world") };
        fields.insert("kind".into(), json!({"v": k, "rev": 1, "by": "gm"}));
    }
    let open: i64 = db.query_row("SELECT COUNT(*) FROM ai_entity_drafts WHERE project_id=?1 AND world_id=?2 AND status='open' AND target_id=0", params![pid, wid], |r| r.get(0)).unwrap_or(0);
    if open >= MAX_OPEN {
        return super::detail(StatusCode::CONFLICT, "This project already has 50 drafts in progress. Delete one you no longer need; nothing is deleted by itself.");
    }
    let now = super::now_secs();
    let ok = db.execute(
        "INSERT INTO ai_entity_drafts (world_id, project_id, created_by, idea, fields_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?6)",
        params![wid, pid, user_id, idea, Value::Object(fields).to_string(), now],
    );
    match ok.ok().and_then(|_| load(db, wid, pid, db.last_insert_rowid())) {
        Some(d) => answer(cfg, db, wid, pid, &d, StatusCode::OK),
        None => super::detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the draft"),
    }
}

/// `GET …/entity-drafts/{did}`
pub(super) fn read(cfg: &Config, db: &Connection, wid: i64, pid: i64, did: i64) -> Response<Body> {
    match load(db, wid, pid, did) {
        Some(d) => answer(cfg, db, wid, pid, &d, StatusCode::OK),
        None => missing_draft(),
    }
}

fn short_text(v: &Value, max: usize) -> Result<Value, String> {
    let s = v.as_str().ok_or("This must be text")?;
    if s.chars().count() > max {
        return Err(format!("Too long (at most {max} characters)"));
    }
    Ok(json!(s))
}

/// The value of one field as it is kept, or why it is refused. What was typed is kept as typed: it is cleaned once, at Create.
pub(super) fn accept(db: &Connection, wid: i64, key: &str, v: &Value) -> Result<Value, String> {
    match key {
        "name" => short_text(v, drafts::MAX_NAME),
        "kind" => match v.as_str() {
            Some("") => Ok(json!("")),
            Some(k) => super::normalize_entity_kind(db, wid, k).map(|k| json!(k)).ok_or_else(|| "Unknown entity kind for this world".to_string()),
            None => Err("This must be text".into()),
        },
        "subtype" => short_text(v, 64),
        "aliases" => short_text(v, MAX_ALIAS_TEXT),
        "summary" => short_text(v, drafts::MAX_SUMMARY),
        "body" | "gm_note" => short_text(v, drafts::MAX_BODY),
        "tags" => short_text(v, MAX_TAG_TEXT),
        "folder" => short_text(v, drafts::MAX_FOLDER),
        "visible" => v.as_bool().map(Value::Bool).ok_or_else(|| "This must be true or false".into()),
        "template_id" => match v {
            Value::Null => Ok(Value::Null),
            _ => v.as_i64().filter(|t| *t == 0 || di_apply::template_of_world(db, wid, *t)).map(|t| json!(t)).ok_or_else(|| "No such template in this world".into()),
        },
        "fields" => {
            let o = v.as_object().ok_or("This must be a set of fields")?;
            let size: usize = o.iter().map(|(k, v)| k.chars().count() + v.as_str().map_or(16, |s| s.chars().count())).sum();
            if o.len() > MAX_FIELD_VALUES || size > MAX_FIELD_CHARS {
                return Err("Too much text in the template fields".into());
            }
            if o.values().any(|v| !(v.is_string() || v.is_number() || v.is_boolean())) {
                return Err("A field holds one value".into());
            }
            Ok(v.clone())
        }
        "relations" => {
            let a = v.as_array().ok_or("This must be a list of connections")?;
            if a.len() > drafts::MAX_RELATIONS {
                return Err(format!("At most {} connections", drafts::MAX_RELATIONS));
            }
            let mut out = Vec::new();
            for r in a {
                let id = r.get("to_id").and_then(Value::as_i64).filter(|id| *id > 0).ok_or("A connection needs an entity")?;
                let word = |k: &str, n: usize| proposal::clean_body(r.get(k).and_then(Value::as_str).unwrap_or(""), n).replace('\n', " ");
                out.push(json!({"to_id": id, "to": word("to", drafts::MAX_NAME), "type": word("type", 64)}));
            }
            Ok(Value::Array(out))
        }
        _ => Err("Not a field of an entity".into()),
    }
}

/// `POST …/entity-drafts/{did}` `{step?, idea?, set: {field: {v, rev}}}`. A field whose `rev` is old was changed elsewhere: it is left alone and returned
/// under `conflicts`; the others are saved.
pub(super) fn save(db: &Connection, wid: i64, pid: i64, did: i64, input: &Map<String, Value>) -> Response<Body> {
    let step = input.get("step").and_then(Value::as_str);
    if step.is_some_and(|s| !STEPS.contains(&s)) {
        return super::detail(StatusCode::BAD_REQUEST, "Unknown step");
    }
    let idea = input.get("idea").and_then(Value::as_str);
    if idea.is_some_and(|s| s.chars().count() > MAX_IDEA) {
        return super::detail(StatusCode::BAD_REQUEST, "The idea is too long (at most 4,000 characters)");
    }
    if load(db, wid, pid, did).is_none() {
        return missing_draft();
    }
    // the entries tagged on the draft, the ones not to read, and its own "Look at pictures"
    let tagged = match input.get("primary") {
        None => None,
        Some(v) => match super::primary::ids_of(Some(v)) {
            Some(ids) if super::primary::all_here(db, wid, &ids) => Some(ids),
            Some(_) => return super::detail(StatusCode::NOT_FOUND, "No such entry in this world"),
            None => return super::detail(StatusCode::UNPROCESSABLE_ENTITY, "primary must be a list"),
        },
    };
    let not = input.get("not").and_then(Value::as_i64);
    let look = match input.get("look") {
        None => None,
        Some(v) => match v.as_str().filter(|l| l.is_empty() || super::entity_pictures::SETTINGS.contains(l)) {
            Some(l) => Some(l.to_string()),
            None => return super::detail(StatusCode::UNPROCESSABLE_ENTITY, "look must be auto, tagged or off"),
        },
    };
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return super::detail(StatusCode::SERVICE_UNAVAILABLE, "The database is busy; try again");
    }
    let done = (|| {
        let d = fetch(db, wid, pid, did)?;
        if d.status != "open" {
            return Some(Err("This draft has already made its entity"));
        }
        let mut fields = d.fields.clone();
        let (mut offers, mut undo) = (d.offers.clone(), d.undo.clone());
        let (mut saved, mut conflicts, mut errors) = (Map::new(), Map::new(), Map::new());
        for (key, change) in input.get("set").and_then(Value::as_object).cloned().unwrap_or_default() {
            // on an entity that exists, the tab never changes its kind, its template or who can see it
            if d.target > 0 && super::entity_edit::FIXED.contains(&key.as_str()) {
                errors.insert(key, json!("This is changed on the entity page, not here"));
                continue;
            }
            let value = match accept(db, wid, &key, change.get("v").unwrap_or(&Value::Null)) {
                Ok(v) => v,
                Err(e) => { errors.insert(key, json!(e)); continue; }
            };
            let rev = d.rev(&key);
            let seen = change.get("rev").and_then(Value::as_i64).unwrap_or(0);
            // typed while an AI step wrote into the field this device still saw empty: what was typed stays, the AI's text becomes a suggestion
            let over_ai = seen != rev && d.fields.get(&key).is_some_and(|f| f["by"] == "ai" && f["over"].as_i64() == Some(seen));
            let value = if over_ai { entity_run::yield_to_gm(&key, d.value(&key), value, &mut offers) } else { value };
            if seen != rev && !over_ai {
                // the same text already there is a repeat of a save whose answer got lost, not a conflict
                if d.value(&key) == value {
                    saved.insert(key, json!(rev));
                } else {
                    conflicts.insert(key.clone(), d.fields.get(&key).cloned().unwrap_or_else(|| json!({"v": null, "rev": 0})));
                }
                continue;
            }
            let mut entry = json!({"v": value, "rev": rev + 1, "by": "gm"});
            // the other template fields the AI filled keep their mark
            if let Some(now) = value.as_object().filter(|_| key == "fields") {
                entry["ai"] = Value::Array(entity_run::ai_ids(&d, now));
            }
            fields.insert(key.clone(), entry);
            // one step back is for the suggestion just used, not for what was typed after it
            undo.remove(&key);
            saved.insert(key, json!(rev + 1));
        }
        if tagged.is_some() || not.is_some() || look.is_some() {
            let ids = tagged.clone().unwrap_or_else(|| d.tagged());
            let mut skip = d.not_these();
            skip.extend(not.filter(|n| !skip.contains(n)));
            // tagging an entry again takes back "Not this one"
            skip.retain(|s| !ids.contains(s));
            db.execute("UPDATE ai_entity_drafts SET primary_json=?1, look=?2 WHERE id=?3", params![json!({"ids": ids, "not": skip}).to_string(), look.clone().unwrap_or_else(|| d.look.clone()), did]).ok()?;
        }
        db.execute(
            "UPDATE ai_entity_drafts SET fields_json=?1, step=?2, idea=?3, updated_at=?4, offers_json=?5, undo_json=?6 WHERE id=?7",
            params![Value::Object(fields).to_string(), step.unwrap_or(&d.step), idea.unwrap_or(&d.idea), super::now_secs(), Value::Object(offers).to_string(), Value::Object(undo).to_string(), did],
        ).ok()?;
        Some(Ok((saved, conflicts, errors)))
    })();
    match done {
        Some(Ok((saved, conflicts, errors))) if db.execute_batch("COMMIT").is_ok() => {
            let now = fetch(db, wid, pid, did);
            let checks = now.as_ref().map(|d| checks(db, wid, pid, d));
            let offers = now.as_ref().map(|d| d.offers.clone());
            let edit = now.as_ref().filter(|d| d.target > 0).map(|d| super::entity_edit::view(db, wid, d));
            let undo = now.map(|d| d.undo.keys().cloned().collect::<Vec<_>>());
            let primary = fetch(db, wid, pid, did).map(|d| super::primary::chips(db, wid, &d.tagged())).unwrap_or_default();
            super::reply(StatusCode::OK, &json!({"ok": true, "saved": saved, "conflicts": conflicts, "errors": errors, "checks": checks, "offers": offers, "undo": undo, "edit": edit, "primary": primary}))
        }
        other => {
            let _ = db.execute_batch("ROLLBACK");
            match other {
                Some(Err(why)) => super::detail(StatusCode::CONFLICT, why),
                _ => super::detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not save the draft"),
            }
        }
    }
}

/// `POST …/entity-drafts/{did}/delete`: the draft only; entities already made are not touched
pub(super) fn delete(db: &Connection, wid: i64, pid: i64, did: i64) -> Response<Body> {
    if let Some(d) = fetch(db, wid, pid, did) {
        entity_run::cancel(db, &d);
    }
    match db.execute("DELETE FROM ai_entity_drafts WHERE id=?1 AND project_id=?2 AND world_id=?3", params![did, pid, wid]) {
        Ok(1) => super::reply(StatusCode::OK, &json!({"ok": true})),
        Ok(_) => missing_draft(),
        Err(_) => super::detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not delete the draft"),
    }
}

// ── preview ─────────────────────────────────────────────────────────────────────────────────────────────────────────────

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The parts of the entity page in its order, rendered by the page's own functions (markdown, name links, the player filter)
fn preview_html(db: &Connection, wid: i64, d: &Draft, as_player: bool) -> Option<String> {
    use crate::audience::{fields_for, text_for, Viewer};
    let viewer = if as_player { Viewer::Table } else { Viewer::Gm };
    let see = if as_player { "e.visible_to_players IS NOT 0" } else { "1" };
    let names = crate::pages::autolink_names_all(db, wid, see)?;
    let link = |html: &str| nd_render::text::autolink_entities_excluding(html, &names, None).unwrap_or_else(|| html.to_string());
    let kind_id = d.text("kind");
    let kinds = kinds(db, wid);
    let kind = kinds.iter().find(|k| k["id"] == kind_id.as_str());
    let mut h = String::new();
    if as_player && d.value("visible") != json!(true) {
        h.push_str("<p class=\"wb-ent-note\">Players cannot see this entity until you make it visible.</p>");
    }
    h.push_str(&format!("<div class=\"wb-ent-pv-meta\"><span class=\"entity-kind\">{} {}</span>", esc(kind.and_then(|k| k["icon"].as_str()).unwrap_or("")), esc(&kind_id)));
    if !d.text("subtype").is_empty() {
        h.push_str(&format!(" <span class=\"entity-sub\">{}</span>", esc(&d.text("subtype"))));
    }
    let name = d.text("name");
    h.push_str(&format!("</div><h2 data-i18n-skip>{}</h2>", esc(if name.trim().is_empty() { "(no name yet)" } else { name.trim() })));
    let summary = text_for(&d.text("summary"), viewer)?;
    if !summary.trim().is_empty() {
        h.push_str(&format!("<p class=\"detail-summary\" data-i18n-skip>{}</p>", esc(&summary)));
    }
    let tags = drafts::list_of(Some(&d.value("tags")), drafts::MAX_TAGS, drafts::MAX_TAG_LEN);
    if !tags.is_empty() {
        h.push_str("<div class=\"tags\" data-i18n-skip>");
        tags.iter().for_each(|t| h.push_str(&format!("<span class=\"tag\">{}</span> ", esc(t))));
        h.push_str("</div>");
    }
    // the entity page does not print other names, so a player never reads them there
    let aliases = drafts::list_of(Some(&d.value("aliases")), drafts::MAX_ALIASES, drafts::MAX_ALIAS_LEN);
    if !as_player && !aliases.is_empty() {
        h.push_str(&format!("<p class=\"wb-ent-pv-aka\"><span>Also known as</span> <span data-i18n-skip>{}</span></p>", esc(&aliases.join(", "))));
    }
    let body = text_for(&d.text("body"), viewer)?;
    if !body.trim().is_empty() {
        let html = nd_render::md::render_md(&nd_render::text::strip_legacy_anchors(&body));
        h.push_str(&format!("<div class=\"detail-body prose rendered-md\">{}</div>", link(&html)));
    }
    let template = template_of(db, wid, d, &kind_id);
    let (values, _) = template_values(db, d, template);
    let values = fields_for(&values, viewer);
    let fields = template.map(|t| crate::entity_fields::template_fields(db, t)).unwrap_or_default();
    let rows: String = fields.iter().filter_map(|f| {
        let v = f.value_text(values.get(&f.id)?);
        (!v.trim().is_empty()).then(|| format!("<div class=\"wb-ent-pv-field\"><dt data-i18n-skip>{}</dt><dd data-i18n-skip>{}</dd></div>", esc(&f.label), esc(&v)))
    }).collect();
    if !rows.is_empty() {
        h.push_str(&format!("<dl class=\"wb-ent-pv-fields\">{rows}</dl>"));
    }
    // an entity being edited shows what it is connected to already, then the new connections
    let mut all: Vec<Value> = if d.target > 0 { super::entity_edit::connections(db, wid, d.target).into_iter().filter(|r| r["out"] == json!(true)).collect() } else { vec![] };
    all.extend(d.value("relations").as_array().cloned().unwrap_or_default());
    let links: String = all.iter().filter_map(|r| {
        let id = r["to_id"].as_i64().unwrap_or(0);
        let target: Option<(String, bool)> = db.query_row("SELECT name, COALESCE(visible_to_players,1) FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |x| Ok((x.get(0)?, x.get::<_, i64>(1)? != 0))).optional().ok().flatten();
        let relation = r["type"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("related to");
        match target {
            Some((_, false)) if as_player => None,
            Some((n, _)) => Some(format!("<li data-i18n-skip>{} <a href=\"/entity/{id}\" target=\"_blank\" rel=\"noopener\">{}</a></li>", esc(relation), esc(&n))),
            None if as_player => None,
            None => Some(format!("<li data-i18n-skip>{} {} <em>(this entity no longer exists)</em></li>", esc(relation), esc(r["to"].as_str().unwrap_or("")))),
        }
    }).collect();
    if !links.is_empty() {
        h.push_str(&format!("<h3>Connections</h3><ul class=\"wb-ent-pv-links\">{links}</ul>"));
    }
    let note = d.text("gm_note");
    if !as_player && !note.trim().is_empty() {
        h.push_str(&format!("<aside class=\"wb-ent-pv-gm\"><strong>Only you</strong><div class=\"rendered-md\">{}</div></aside>", link(&nd_render::md::render_md(note.trim()))));
    }
    Some(h)
}

/// `POST …/entity-drafts/{did}/preview` `{as_player}`: no model
pub(super) fn preview(db: &Connection, wid: i64, pid: i64, did: i64, input: &Map<String, Value>) -> Response<Body> {
    let Some(d) = load(db, wid, pid, did) else { return missing_draft() };
    match preview_html(db, wid, &d, input.get("as_player").and_then(Value::as_bool) == Some(true)) {
        Some(html) => super::reply(StatusCode::OK, &json!({"ok": true, "html": html})),
        None => super::detail(StatusCode::INTERNAL_SERVER_ERROR, "The preview could not be made"),
    }
}

// ── create ──────────────────────────────────────────────────────────────────────────────────────────────────────────────

fn made(d: &Draft, name: &str, replayed: bool) -> Response<Body> {
    super::reply(StatusCode::OK, &json!({"ok": true, "entity_id": d.entity_id, "url": format!("/entity/{}", d.entity_id), "change_id": d.change_id, "name": name, "replayed": replayed}))
}

fn mark_created(db: &Connection, d: &mut Draft, cid: i64) -> bool {
    let entity: i64 = db.query_row("SELECT result_ref FROM ai_project_changes WHERE id=?1", params![cid], |r| r.get::<_, String>(0)).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    d.status = "created".into();
    d.change_id = cid;
    d.entity_id = entity;
    entity > 0 && db.execute("UPDATE ai_entity_drafts SET status='created', change_id=?1, entity_id=?2, updated_at=?3 WHERE id=?4", params![cid, entity, super::now_secs(), d.id]).is_ok()
}

/// `POST …/entity-drafts/{did}/create` `{revs, allow_duplicate?}`: exactly one entity, hidden from players unless the draft's own box says otherwise
pub(super) fn create(cfg: &Config, db: &Connection, wid: i64, pid: i64, did: i64, user_id: i64, input: &Map<String, Value>) -> Response<Body> {
    // one create at a time: the two requests of a double click run on their own connections
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(mut d) = load(db, wid, pid, did) else { return missing_draft() };
    if d.status == "created" {
        return made(&d, &d.text("name"), true);
    }
    // saving an edit must never make a second entity
    if d.target > 0 {
        return super::detail(StatusCode::CONFLICT, "This draft edits an entity that already exists: use Review changes and save.");
    }
    let revs = input.get("revs").and_then(Value::as_object).cloned().unwrap_or_default();
    if d.fields.keys().any(|k| revs.get(k).and_then(Value::as_i64).unwrap_or(0) != d.rev(k)) {
        return super::reply(StatusCode::CONFLICT, &json!({"ok": false, "changed": true, "detail": "The draft was changed on another device. Check it and press Create again.", "draft": draft_json(cfg, db, wid, pid, &d)}));
    }
    let operation = format!("entities-tab-{did}-{}", d.creates);
    let staged = |db: &Connection| -> Option<(i64, String)> {
        db.query_row("SELECT id, status FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND operation_id=?3", params![pid, wid, operation], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
    };
    // applied but not recorded on the draft (the server stopped in between)
    if let Some((cid, status)) = staged(db) {
        if status == "applied" && mark_created(db, &mut d, cid) {
            return made(&d, &d.text("name"), true);
        }
    }
    let missing: Vec<&str> = ["name", "kind"].into_iter().filter(|k| d.text(k).trim().is_empty()).collect();
    if !missing.is_empty() {
        return super::reply(StatusCode::BAD_REQUEST, &json!({"ok": false, "missing": missing, "detail": format!("Fill in the {} first.", missing.join(" and the "))}));
    }
    let gone = gone_relations(db, wid, &d);
    if !gone.is_empty() {
        let names: Vec<&str> = gone.iter().filter_map(|r| r["to"].as_str()).collect();
        return super::reply(StatusCode::CONFLICT, &json!({"ok": false, "gone_relations": gone, "detail": format!("A connected entity no longer exists: {}. Remove that connection first.", names.join(", "))}));
    }
    let (mut payload, _) = payload_of(db, wid, &d);
    // connections to the drafts made from this one ("Also make a draft for …")
    let also = super::entity_ideas::also_relations(db, wid, pid, &d);
    if !also.is_empty() {
        let mut all = payload.get("relations").and_then(Value::as_array).cloned().unwrap_or_default();
        all.extend(also);
        all.truncate(drafts::MAX_RELATIONS);
        payload.insert("relations".into(), Value::Array(all));
    }
    if input.get("allow_duplicate").and_then(Value::as_bool) != Some(true) {
        let hits = drafts::dupes(db, wid, pid, &payload, 0);
        // one the GM called a different entity is not asked about again
        let asked: Vec<Value> = hits.iter().filter(|h| !super::entity_ideas::dismissed(&d, &format!("dup:{}", h["id"]))).cloned().collect();
        if let Some(sure) = drafts::sure_duplicate(&asked) {
            return super::reply(StatusCode::CONFLICT, &json!({"ok": false, "duplicate": sure, "duplicates": hits, "detail": format!("There is already a {}.", sure["name"].as_str().unwrap_or("entity with this name"))}));
        }
    }
    let title = format!("Create “{}” (Entities tab)", proposal::one_line(&d.text("name"), drafts::MAX_NAME));
    if let Err((status, why)) = super::stage_change_in(db, wid, pid, &json!({"kind": "entity", "action": "create", "title": title, "operation_id": operation, "payload": payload})) {
        return super::detail(status, &why);
    }
    let Some((cid, _)) = staged(db) else { return super::detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not stage the entity") };
    // `false`: the visibility is the GM's own box, so auto-apply (which hides what the AI proposes) does not change it
    let (status, body) = super::response_json(super::apply_change_as(db, wid, pid, cid, user_id, false));
    if staged(db).is_some_and(|(_, s)| s == "applied") && mark_created(db, &mut d, cid) {
        // an AI step still writing has nothing to write into any more
        entity_run::cancel(db, &d);
        return made(&d, &entity_name(db, d.entity_id), false);
    }
    // nothing was written: the staged change goes, the draft stays, and the next try has its own operation id
    let _ = db.execute("UPDATE ai_project_changes SET status='discarded', updated_at=?1 WHERE id=?2 AND status='draft'", params![super::now_secs(), cid]);
    let _ = db.execute("UPDATE ai_entity_drafts SET creates=creates+1 WHERE id=?1", params![did]);
    let why = body.get("detail").and_then(Value::as_str).unwrap_or("The entity could not be saved");
    super::detail(if status.is_success() { StatusCode::INTERNAL_SERVER_ERROR } else { status }, why)
}

fn entity_name(db: &Connection, id: i64) -> String {
    db.query_row("SELECT name FROM entities WHERE id=?1", params![id], |r| r.get(0)).unwrap_or_default()
}
