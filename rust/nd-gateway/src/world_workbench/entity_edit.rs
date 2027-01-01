//! Editing an entity that already exists, in the Entities tab (docs/ENTITIES_TAB_PLAN.md, pass 5).
//!
//! An edit is a draft row like any other (`target_id` names the entity), so the tab's questions, field help and ideas work on it. Its fields start as the
//! entity's own text; `edit_json.base` remembers what that text was. Nothing is written until the GM picks fields in the review: then the final text is
//! composed from the entity's CURRENT text with the Put sheet's own rules, checked against the hash the review showed, and written in one transaction
//! through the same change rows (and so the same Undo) as every other Workbench write. A field changed elsewhere is never overwritten unasked, nothing is
//! ever cut to fit, what a replacement would drop is named first, and GM-only text reaches players only when the GM says so for that field. This never
//! creates an entity and never changes who can see one.
use super::entity_draft::{self, Draft};
use super::entity_steps::{self as steps};
use super::{drafts, entity_run, put};
use crate::config::Config;
use crate::doc_import::{apply as di_apply, dupes, proposal};
use axum::body::Body;
use axum::http::{Response, StatusCode};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

/// The text fields an edit may write, in the order of the form
const TEXT_KEYS: [&str; 8] = ["name", "subtype", "aliases", "summary", "body", "tags", "gm_note", "folder"];
/// What the draft only mirrors: the tab never changes these on an existing entity
pub(super) const FIXED: [&str; 3] = ["kind", "visible", "template_id"];
const MAX_SUBTYPE: usize = 64;
const MAX_FOLDER: usize = 256;
const MAX_LIST_CHARS: usize = 500;
/// A field value over this is never offered for saving here
const HUGE: usize = 4_000_000;
/// Edit drafts one project keeps (they do not count against the limit of new ones)
const MAX_EDITS: i64 = 100;
/// Saves a draft remembers for Undo
const MAX_SAVES: usize = 20;

type Failure = (StatusCode, Value);

fn failure(status: StatusCode, why: &str) -> Failure {
    (status, json!({"ok": false, "detail": why}))
}

fn nl(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The same text for the purpose of saving: trailing space and line endings do not count
fn same(a: &str, b: &str) -> bool {
    nl(a).trim_end() == nl(b).trim_end()
}

// ── the entity as it is now ─────────────────────────────────────────────────────────────────────────────────────────────

pub(super) struct Now {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub visible: bool,
    pub template: i64,
    /// `TEXT_KEYS` as text, and `fields`: `{template field id: value}`
    pub values: Map<String, Value>,
    /// the newest GM note, when it is plain text (`values.gm_note`); 0: none
    note_id: i64,
    notes: i64,
    html_note: bool,
}

impl Now {
    fn text(&self, key: &str) -> String {
        match key.strip_prefix("tf:") {
            Some(id) => self.values.get("fields").and_then(|f| f.get(id)).map(text_of).unwrap_or_default(),
            None => self.values.get(key).map(text_of).unwrap_or_default(),
        }
    }
}

pub(super) fn current(db: &Connection, wid: i64, id: i64) -> Option<Now> {
    let (name, kind, subtype, aliases, summary, body, tags, folder, visible, template, custom): (String, String, String, String, String, String, String, String, i64, i64, String) = db
        .query_row(
            "SELECT name, kind, COALESCE(subtype,''), COALESCE(aliases,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(tags,''), COALESCE(folder,''), COALESCE(visible_to_players,1), COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2",
            params![id, wid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?)),
        )
        .optional()
        .ok()
        .flatten()?;
    let note: Option<(i64, String, i64)> = db.query_row("SELECT id, content, COALESCE(content_is_html,0) FROM entity_notes WHERE entity_id=?1 AND COALESCE(visible_to_players,0)=0 ORDER BY id DESC LIMIT 1", params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional().ok().flatten();
    let notes: i64 = db.query_row("SELECT COUNT(*) FROM entity_notes WHERE entity_id=?1 AND COALESCE(visible_to_players,0)=0", params![id], |r| r.get(0)).unwrap_or(0);
    let html_note = note.as_ref().is_some_and(|n| n.2 != 0);
    let (note_id, gm_note) = note.filter(|n| n.2 == 0).map(|n| (n.0, n.1)).unwrap_or_default();
    let stored = serde_json::from_str::<Value>(&custom).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let fields: Map<String, Value> = crate::entity_fields::template_fields(db, template).into_iter().filter(|f| f.ftype != "list").map(|f| {
        let v = stored.get(&f.id).filter(|v| v.is_string() || v.is_number() || v.is_boolean()).cloned().unwrap_or_else(|| json!(""));
        (f.id, v)
    }).collect();
    let mut values = Map::new();
    for (key, v) in [("name", &name), ("subtype", &subtype), ("aliases", &aliases), ("summary", &summary), ("body", &body), ("tags", &tags), ("gm_note", &gm_note), ("folder", &folder)] {
        values.insert(key.into(), json!(nl(v)));
    }
    values.insert("fields".into(), Value::Object(fields));
    Some(Now { id, name, kind, visible: visible != 0, template, values, note_id, notes, html_note })
}

/// Connections the entity has, either way round: `{to_id, to, type, out, hidden}`
pub(super) fn connections(db: &Connection, wid: i64, id: i64) -> Vec<Value> {
    let sql = "SELECT e.id, e.name, r.relation, r.source_id=?1, COALESCE(e.visible_to_players,1) FROM entity_relations r JOIN entities e ON e.id = CASE WHEN r.source_id=?1 THEN r.target_id ELSE r.source_id END WHERE (r.source_id=?1 OR r.target_id=?1) AND e.world_id=?2 ORDER BY r.id LIMIT 200";
    db.prepare(sql)
        .and_then(|mut s| s.query_map(params![id, wid], |r| Ok(json!({"to_id": r.get::<_, i64>(0)?, "to": r.get::<_, String>(1)?, "type": r.get::<_, String>(2)?, "out": r.get::<_, bool>(3)?, "hidden": r.get::<_, i64>(4)? == 0}))).map(|it| it.flatten().collect()))
        .unwrap_or_default()
}

/// The new connections of the draft that the entity does not have yet
fn new_connections(db: &Connection, wid: i64, d: &Draft) -> Vec<Value> {
    let have = connections(db, wid, d.target);
    d.value("relations").as_array().into_iter().flatten().filter(|r| {
        let id = r["to_id"].as_i64().unwrap_or(0);
        let kind = r["type"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("related to");
        id > 0 && id != d.target && !have.iter().any(|h| h["to_id"] == json!(id) && h["type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case(kind)))
    }).cloned().collect()
}

// ── starting an edit ────────────────────────────────────────────────────────────────────────────────────────────────────

/// `POST …/entity-drafts/edit` `{entity_id}`: the entity's edit in this project, a new one when there is none. The entity itself is only read.
pub(super) fn open(cfg: &Config, db: &Connection, wid: i64, pid: i64, user_id: i64, input: &Map<String, Value>) -> Response<Body> {
    let id = input.get("entity_id").and_then(Value::as_i64).unwrap_or(0);
    let Some(now) = current(db, wid, id) else { return super::detail(StatusCode::NOT_FOUND, "No such entity in this world") };
    static OPENING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = OPENING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let have: Option<i64> = db.query_row("SELECT id FROM ai_entity_drafts WHERE project_id=?1 AND world_id=?2 AND target_id=?3 AND status='open' ORDER BY id DESC LIMIT 1", params![pid, wid, id], |r| r.get(0)).optional().ok().flatten();
    let did = match have {
        Some(did) => did,
        None => {
            let edits: i64 = db.query_row("SELECT COUNT(*) FROM ai_entity_drafts WHERE project_id=?1 AND world_id=?2 AND status='open' AND target_id>0", params![pid, wid], |r| r.get(0)).unwrap_or(0);
            if edits >= MAX_EDITS {
                return super::detail(StatusCode::CONFLICT, "This project already has many entities open for editing. Delete drafts you no longer need; nothing is deleted by itself.");
            }
            let mut fields = Map::new();
            let mut base = now.values.clone();
            base.insert("kind".into(), json!(now.kind));
            base.insert("visible".into(), json!(now.visible));
            base.insert("template_id".into(), json!(now.template));
            for (k, v) in &base {
                fields.insert(k.clone(), json!({"v": v, "rev": 1, "by": "gm"}));
            }
            fields.insert("relations".into(), json!({"v": [], "rev": 1, "by": "gm"}));
            let stamp = super::now_secs();
            let made = db.execute(
                "INSERT INTO ai_entity_drafts (world_id, project_id, created_by, target_id, fields_json, edit_json, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?7)",
                params![wid, pid, user_id, id, Value::Object(fields).to_string(), json!({"base": base, "saves": [], "nonce": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|t| t.as_nanos() as u64).unwrap_or(0)}).to_string(), stamp],
            );
            if made.is_err() {
                return super::detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start the draft");
            }
            db.last_insert_rowid()
        }
    };
    match entity_draft::load(db, wid, pid, did) {
        Some(d) => entity_draft::answer(cfg, db, wid, pid, &d, StatusCode::OK),
        None => entity_draft::missing_draft(),
    }
}

fn set_value(d: &mut Draft, key: &str, value: Value) {
    let rev = d.rev(key);
    d.fields.insert(key.to_string(), json!({"v": value, "rev": rev + 1, "by": "gm"}));
}

fn base_of(d: &Draft) -> Map<String, Value> {
    d.edit.get("base").and_then(Value::as_object).cloned().unwrap_or_default()
}

/// What the entity holds that the draft has not seen: a field the GM left alone follows the entity, one they changed keeps their text (and stays "changed
/// elsewhere" until they choose). True: the draft changed.
fn follow(d: &mut Draft, now: &Now) -> bool {
    let mut base = base_of(d);
    let mut changed = false;
    for key in TEXT_KEYS {
        let (was, cur, mine) = (base.get(key).map(text_of).unwrap_or_default(), now.text(key), d.text(key));
        if was == cur {
            continue;
        }
        if same(&mine, &was) {
            set_value(d, key, json!(cur));
        } else if !same(&mine, &cur) {
            continue;
        }
        base.insert(key.into(), json!(cur));
        changed = true;
    }
    let fixed = [("kind", json!(now.kind)), ("visible", json!(now.visible)), ("template_id", json!(now.template))];
    for (key, cur) in fixed {
        if base.get(key) != Some(&cur) {
            set_value(d, key, cur.clone());
            base.insert(key.into(), cur);
            changed = true;
        }
    }
    let was = base.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    let cur = now.values.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    let mine = d.value("fields").as_object().cloned().unwrap_or_default();
    let (mut new_base, mut new_mine) = (was.clone(), mine.clone());
    for (id, v) in &cur {
        let (w, m) = (was.get(id).map(text_of).unwrap_or_default(), mine.get(id).map(text_of).unwrap_or_default());
        let c = text_of(v);
        if was.contains_key(id) && w == c {
            continue;
        }
        if same(&m, &w) {
            new_mine.insert(id.clone(), v.clone());
        } else if !same(&m, &c) {
            continue;
        }
        new_base.insert(id.clone(), v.clone());
    }
    if new_base != was || new_mine != mine {
        base.insert("fields".into(), Value::Object(new_base));
        set_value(d, "fields", Value::Object(new_mine));
        changed = true;
    }
    if changed {
        d.edit.insert("base".into(), Value::Object(base));
    }
    changed
}

fn store(db: &Connection, d: &Draft) -> bool {
    db.execute("UPDATE ai_entity_drafts SET fields_json=?1, edit_json=?2, undo_json=?3 WHERE id=?4", params![Value::Object(d.fields.clone()).to_string(), Value::Object(d.edit.clone()).to_string(), Value::Object(d.undo.clone()).to_string(), d.id]).is_ok()
}

/// The draft brought up to date with its entity (called whenever an edit draft is read)
pub(super) fn sync(db: &Connection, wid: i64, pid: i64, d: Draft) -> Draft {
    if d.target == 0 || d.status != "open" {
        return d;
    }
    let Some(now) = current(db, wid, d.target) else { return d };
    if !follow(&mut d.clone(), &now) || db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return d;
    }
    let fresh = entity_draft::fetch(db, wid, pid, d.id).map(|mut fresh| {
        if follow(&mut fresh, &now) {
            store(db, &fresh);
        }
        fresh
    });
    if db.execute_batch("COMMIT").is_err() {
        let _ = db.execute_batch("ROLLBACK");
        return d;
    }
    fresh.unwrap_or(d)
}

// ── what differs ────────────────────────────────────────────────────────────────────────────────────────────────────────

/// The fields the draft proposes another text for (never an emptied one: clearing is done on the entity page), and the ones it emptied
fn pending(db: &Connection, wid: i64, d: &Draft) -> (Vec<String>, Vec<String>) {
    let base = base_of(d);
    let (mut out, mut emptied) = (Vec::new(), Vec::new());
    let mut look = |key: String, was: String, mine: String| {
        if same(&was, &mine) {
            return;
        }
        if mine.trim().is_empty() { emptied.push(key) } else { out.push(key) }
    };
    for key in TEXT_KEYS {
        look(key.into(), base.get(key).map(text_of).unwrap_or_default(), d.text(key));
    }
    let was = base.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    let mine = d.value("fields");
    for (id, w) in &was {
        look(format!("tf:{id}"), text_of(w), mine.get(id).map(text_of).unwrap_or_default());
    }
    if !new_connections(db, wid, d).is_empty() {
        out.push("relations".into());
    }
    (out, emptied)
}

/// Fields whose text on the entity is not the text the draft started from, with what it holds now
fn changed_elsewhere(d: &Draft, now: &Now) -> Map<String, Value> {
    let base = base_of(d);
    let mut out = Map::new();
    for key in TEXT_KEYS {
        if !same(&base.get(key).map(text_of).unwrap_or_default(), &now.text(key)) {
            out.insert(key.into(), json!(now.text(key)));
        }
    }
    for (id, w) in base.get("fields").and_then(Value::as_object).into_iter().flatten() {
        let key = format!("tf:{id}");
        if !same(&text_of(w), &now.text(&key)) {
            out.insert(key.clone(), json!(now.text(&key)));
        }
    }
    out
}

fn last_save(d: &Draft) -> Option<Value> {
    d.edit.get("saves").and_then(Value::as_array).and_then(|a| a.last()).cloned()
}

/// What the page is told about the entity being edited
pub(super) fn view(db: &Connection, wid: i64, d: &Draft) -> Value {
    let Some(now) = current(db, wid, d.target) else { return json!({"entity": {"id": d.target, "gone": true}, "pending": [], "emptied": [], "relations": [], "changed": {}, "saved": null}) };
    let (pending, emptied) = if d.status == "open" { pending(db, wid, d) } else { (vec![], vec![]) };
    json!({"entity": {"id": now.id, "name": now.name, "kind": now.kind, "url": format!("/entity/{}", now.id), "visible": now.visible, "gone": false},
           "notes": now.notes, "html_note": now.html_note, "relations": connections(db, wid, now.id), "changed": changed_elsewhere(d, &now), "pending": pending, "emptied": emptied,
           "saved": last_save(d).map(|s| json!({"at": s["at"], "fields": s["keys"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()}))})
}

/// `(entity name, fields waiting to be saved, has been saved)` for the list of drafts
pub(super) fn summary(db: &Connection, wid: i64, d: &Draft) -> (String, usize, bool) {
    let name = db.query_row("SELECT name FROM entities WHERE id=?1 AND world_id=?2", params![d.target, wid], |r| r.get(0)).unwrap_or_default();
    (name, pending(db, wid, d).0.len(), last_save(d).is_some())
}

// ── what a replacement would lose ───────────────────────────────────────────────────────────────────────────────────────

fn words(s: &str) -> Vec<String> {
    nd_render::plain::skeleton(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// The text a player could read of it: hidden blocks out
fn shown(s: &str) -> String {
    let (mut out, kept) = steps::hide_parts(s);
    for i in 0..kept.len() {
        out = out.replace(&format!("<<HIDDEN-{}>>", i + 1), " ");
    }
    out
}

fn links_of(s: &str) -> Vec<String> {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = R.get_or_init(|| regex::Regex::new(r"\]\(\s*<?([^)\s>]+)|\[\[([^\]\n]+)\]\]|(https?://[^\s)\]>]+)").expect("a fixed pattern"));
    re.captures_iter(s).filter_map(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3))).map(|m| m.as_str().trim_end_matches(['.', ',']).to_string()).collect()
}

fn headings_of(s: &str) -> Vec<String> {
    s.lines().filter_map(|l| l.trim_start().strip_prefix('#')).map(|l| l.trim_start_matches('#').trim().to_string()).filter(|l| !l.is_empty()).collect()
}

fn missing<'a>(old: &'a [String], new: &[String]) -> Vec<&'a String> {
    let mut left = new.iter().map(|x| x.to_lowercase()).collect::<Vec<_>>();
    old.iter().filter(|o| match left.iter().position(|n| *n == o.to_lowercase()) {
        Some(i) => { left.remove(i); false }
        None => true,
    }).collect()
}

fn listed(code: &str, items: Vec<&String>) -> Value {
    json!({"code": code, "n": items.len(), "list": items.iter().take(6).collect::<Vec<_>>()})
}

/// What `new` drops of `old`: hidden blocks, links, headings, names of other entities, a large part of the text. `names` are the other entities' names.
pub(super) fn losses(old: &str, new: &str, names: &[String]) -> Vec<Value> {
    let mut out = Vec::new();
    if old.trim().is_empty() {
        return out;
    }
    let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let whole = squeeze(new);
    let hidden = steps::hide_parts(old).1.iter().filter(|b| !whole.contains(&squeeze(b))).count();
    if hidden > 0 {
        out.push(json!({"code": "hidden", "n": hidden}));
    }
    let (ol, nl_) = (links_of(old), links_of(new));
    let gone = missing(&ol, &nl_);
    if !gone.is_empty() {
        out.push(listed("links", gone));
    }
    let (oh, nh) = (headings_of(old), headings_of(new));
    let gone = missing(&oh, &nh);
    if !gone.is_empty() {
        out.push(listed("headings", gone));
    }
    let (ow, nw) = (words(old), words(new));
    let gone: Vec<&String> = names.iter().filter(|n| super::entity_ideas::names_it(&ow, n) && !super::entity_ideas::names_it(&nw, n)).collect();
    if !gone.is_empty() {
        out.push(listed("mentions", gone));
    }
    if ow.len() >= 20 && nw.len() * 10 < ow.len() * 6 {
        out.push(json!({"code": "shorter", "old": ow.len(), "new": nw.len()}));
    } else if ow.len() >= 8 {
        let mut pool: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        nw.iter().for_each(|w| *pool.entry(w.as_str()).or_default() += 1);
        let kept = ow.iter().filter(|w| pool.get_mut(w.as_str()).filter(|n| **n > 0).map(|n| *n -= 1).is_some()).count();
        if kept * 2 < ow.len() {
            out.push(json!({"code": "wording"}));
        }
    }
    out
}

/// The sentences of what only the GM knows about this entity: its hidden blocks and its GM notes
fn secrets(db: &Connection, now: &Now, d: &Draft) -> Vec<String> {
    let mut texts: Vec<String> = db.prepare("SELECT content FROM entity_notes WHERE entity_id=?1 AND COALESCE(visible_to_players,0)=0")
        .and_then(|mut s| s.query_map(params![now.id], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
    texts.push(d.text("gm_note"));
    for t in [now.text("body"), now.text("summary"), d.text("body"), d.text("summary")] {
        texts.extend(steps::hide_parts(&t).1);
    }
    let mut out = Vec::new();
    for t in texts {
        let plain = t.replace("[gmonly]", "\n").replace("[/gmonly]", "\n").replace("[/for]", "\n").replace("[/reveal]", "\n");
        for sentence in plain.split(['.', '!', '?', '\n', ';', '…']) {
            let w = words(sentence.trim_start_matches(|c: char| c == '[' || c == '-'));
            let w: Vec<String> = if sentence.trim_start().starts_with("[for=") || sentence.trim_start().starts_with("[reveal=") { words(sentence.split_once(']').map_or("", |x| x.1)) } else { w };
            if w.len() >= 3 && w.iter().map(|x| x.chars().count()).sum::<usize>() >= 12 {
                out.push(w.join(" "));
            }
        }
    }
    out
}

/// The public text of the entity as it is now, as words
fn public_now(now: &Now) -> String {
    let mut all = String::new();
    for k in ["name", "aliases", "summary", "body", "tags", "subtype"] {
        all.push_str(&shown(&now.text(k)));
        all.push('\n');
    }
    for v in now.values.get("fields").and_then(Value::as_object).into_iter().flatten() {
        all.push_str(&shown(&text_of(v.1)));
        all.push('\n');
    }
    words(&all).join(" ")
}

// ── composing ───────────────────────────────────────────────────────────────────────────────────────────────────────────

pub(super) struct Item {
    pub key: String,
    pub label: String,
    pub mode: String,
    pub modes: Vec<&'static str>,
    pub current: String,
    pub proposed: String,
    pub result: String,
    pub warnings: Vec<Value>,
    pub leak: bool,
    pub conflict: bool,
    /// why it cannot be saved here at all
    pub blocked: Option<&'static str>,
}

impl Item {
    fn hash(&self) -> String {
        put::hash_of(&format!("{}\u{1}{}\u{1}{}", self.current, self.result, self.mode))
    }
    fn json(&self) -> Value {
        json!({"key": self.key, "label": self.label, "mode": self.mode, "modes": self.modes, "current": self.current, "proposed": self.proposed, "result": self.result,
               "warnings": self.warnings, "leak": self.leak, "conflict": self.conflict, "blocked": self.blocked, "hash": self.hash()})
    }
}

const TOO_LONG: &str = "Too long to save here: edit it on the entity page.";

/// What an "add" mode adds: the proposal without the text that is there already
fn new_part(current: &str, proposed: &str) -> String {
    let (c, p) = (current.trim(), proposed.trim());
    if c.is_empty() {
        return p.to_string();
    }
    if let Some(rest) = p.strip_prefix(c) {
        return rest.trim().to_string();
    }
    if let Some(head) = p.strip_suffix(c) {
        return head.trim().to_string();
    }
    p.to_string()
}

fn compose_list(current: &str, mode: &str, proposed: &str, max: usize, each: usize) -> Result<String, &'static str> {
    let all = |s: &str| drafts::list_of(Some(&Value::String(s.to_string())), usize::MAX, usize::MAX / 2);
    let start = if mode == "after" { current.to_string() } else { String::new() };
    // every item in full: when the limits would cut one, nothing is written
    let full = di_apply::union(&di_apply::union("", &all(&start), HUGE), &all(proposed), HUGE);
    let cut = put::compose_list(current, mode, proposed, max, each).map_err(|_| "There is nothing to list in the text")?;
    if full != cut || all(&full).len() > max || full.chars().count() > MAX_LIST_CHARS { Err(TOO_LONG) } else { Ok(cut) }
}

/// The text of one field after `proposed` is put in with `mode`, cleaned as every Workbench write is, and never cut
fn compose(key: &str, ftype: &str, current: &str, mode: &str, proposed: &str) -> Result<String, &'static str> {
    match key {
        "aliases" => return compose_list(current, mode, proposed, drafts::MAX_ALIASES, drafts::MAX_ALIAS_LEN),
        "tags" => return compose_list(current, mode, proposed, drafts::MAX_TAGS, drafts::MAX_TAG_LEN),
        _ => {}
    }
    let block = key == "body" || key == "gm_note" || matches!(ftype, "textarea" | "longtext");
    // a new GM note holds only what is new; the other add modes keep the old text and add to it
    let composed = if mode == "replace" {
        proposed.trim().to_string()
    } else {
        let part = new_part(current, proposed);
        if key == "gm_note" {
            part
        } else if part.is_empty() {
            current.to_string()
        } else {
            put::compose_text(current, mode, &part, !block, "").map_err(|_| "This mode does not fit this field")?
        }
    };
    let text = if block { proposal::clean_body(&composed, HUGE) } else { proposal::one_line(&composed, HUGE) };
    let max = match key {
        "name" => drafts::MAX_NAME,
        "summary" => drafts::MAX_SUMMARY,
        "subtype" => MAX_SUBTYPE,
        "folder" => MAX_FOLDER,
        "body" | "gm_note" => drafts::MAX_BODY,
        _ if block => 20_000,
        _ => 4_000,
    };
    if text.chars().count() > max { Err(TOO_LONG) } else { Ok(text) }
}

fn modes_of(key: &str, ftype: &str, has_note: bool) -> Vec<&'static str> {
    match key {
        "relations" => vec!["add"],
        "name" | "subtype" | "folder" => vec!["replace"],
        "aliases" | "tags" => vec!["replace", "after"],
        "summary" => vec!["replace", "after", "before"],
        "body" => vec!["replace", "after", "before", "section"],
        "gm_note" if has_note => vec!["replace", "after"],
        "gm_note" => vec!["after"],
        _ if matches!(ftype, "select" | "number" | "checkbox") => vec!["replace"],
        _ => vec!["replace", "after", "before"],
    }
}

fn relation_lines(list: &[Value]) -> String {
    list.iter().map(|r| format!("{} {}", r["type"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("related to"), r["to"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")
}

/// Every proposed field as it would be written, with the modes the GM chose
fn items(db: &Connection, wid: i64, d: &Draft, now: &Now, modes: &Map<String, Value>) -> Vec<Item> {
    let names: Vec<String> = dupes::existing_of(db, wid).into_iter().filter(|e| e.id != now.id).map(|e| e.name).collect();
    let hidden_names = super::entity_ideas::hidden_names(db, wid);
    let secrets = secrets(db, now, d);
    let public_before = public_now(now);
    let fields = crate::entity_fields::template_fields(db, now.template);
    let elsewhere = changed_elsewhere(d, now);
    let (keys, _) = pending(db, wid, d);
    let mut out = Vec::new();
    for key in keys {
        let field = key.strip_prefix("tf:").and_then(|id| fields.iter().find(|f| f.id == id));
        let ftype = field.map_or("", |f| f.ftype.as_str());
        let label = match key.as_str() {
            "name" => "Name", "subtype" => "Subtype", "aliases" => "Other names", "summary" => "Summary", "body" => "Description", "tags" => "Tags", "gm_note" => "GM note",
            "folder" => "Folder", "relations" => "Connections", _ => "",
        };
        let label = field.map_or_else(|| label.to_string(), |f| f.label.clone());
        let allowed = modes_of(&key, ftype, now.note_id > 0);
        let asked = modes.get(&key).and_then(Value::as_str).unwrap_or("");
        let mode = allowed.iter().find(|m| **m == asked).copied().unwrap_or(allowed[0]).to_string();
        let mut item = Item { key: key.clone(), label, mode, modes: allowed, current: now.text(&key), proposed: String::new(), result: String::new(), warnings: vec![], leak: false, conflict: elsewhere.contains_key(&key), blocked: None };
        if key == "relations" {
            let new = new_connections(db, wid, d);
            item.current = relation_lines(&connections(db, wid, now.id));
            item.proposed = relation_lines(&new);
            item.result = new_part("", &format!("{}\n{}", item.current, item.proposed));
            out.push(item);
            continue;
        }
        item.proposed = match key.strip_prefix("tf:") {
            Some(id) => d.value("fields").get(id).map(text_of).unwrap_or_default(),
            None => d.text(&key),
        };
        match compose(&key, ftype, &item.current, &item.mode, &item.proposed) {
            Ok(result) => item.result = result,
            Err(why) => { item.blocked = Some(why); item.result = item.proposed.clone(); }
        }
        if let Some(f) = field.filter(|f| matches!(f.ftype.as_str(), "select" | "number")) {
            match steps::field_value(f, &item.result).map(|v| text_of(&v)) {
                Some(v) => item.result = v,
                None => item.blocked = Some("The answer does not fit this field"),
            }
        }
        // nothing to write: the entity already says this
        if item.blocked.is_none() && same(&item.current, &item.result) {
            continue;
        }
        if item.blocked.is_none() && key == "gm_note" && item.result.trim().is_empty() {
            continue;
        }
        match key.as_str() {
            "aliases" | "tags" => {
                let split = |s: &str| drafts::list_of(Some(&Value::String(s.to_string())), usize::MAX, usize::MAX / 2);
                let (old, new) = (split(&item.current), split(&item.result));
                let gone = missing(&old, &new);
                if !gone.is_empty() {
                    item.warnings.push(listed("removed", gone));
                }
            }
            "name" => {
                item.warnings.push(json!({"code": "rename", "name": item.current}));
                let taken = db.prepare("SELECT name FROM entities WHERE world_id=?1 AND id<>?2").and_then(|mut s| s.query_map(params![wid, now.id], |r| r.get::<_, String>(0)).map(|it| it.flatten().any(|n| n.to_lowercase() == item.result.to_lowercase()))).unwrap_or(false);
                if taken {
                    item.warnings.push(json!({"code": "taken", "name": item.result}));
                }
            }
            // a new note leaves the old ones: nothing is lost
            "gm_note" if item.mode != "replace" => {}
            "subtype" | "folder" => {}
            _ => item.warnings.extend(losses(&item.current, &item.result, &names)),
        }
        if !matches!(key.as_str(), "gm_note" | "folder") {
            let after = words(&shown(&item.result)).join(" ");
            item.leak = secrets.iter().any(|s| after.contains(s.as_str()) && !public_before.contains(s.as_str()));
            if item.leak {
                item.warnings.push(json!({"code": "leak"}));
            }
            if now.visible {
                let (after, before) = (words(&shown(&item.result)), words(&public_before));
                let told: Vec<&String> = hidden_names.iter().filter(|n| super::entity_ideas::names_it(&after, n) && !super::entity_ideas::names_it(&before, n)).collect();
                if !told.is_empty() {
                    item.warnings.push(listed("hidden_name", told));
                }
            }
        }
        out.push(item);
    }
    out
}

/// The draft and its entity, for the review and the save
fn both(db: &Connection, wid: i64, pid: i64, did: i64) -> Result<(Draft, Now), Failure> {
    let d = entity_draft::fetch(db, wid, pid, did).filter(|d| d.target > 0).ok_or_else(|| failure(StatusCode::NOT_FOUND, "No such draft in this project"))?;
    let now = current(db, wid, d.target).ok_or_else(|| failure(StatusCode::NOT_FOUND, "The entity of this draft no longer exists"))?;
    Ok((d, now))
}

fn review_json(db: &Connection, wid: i64, d: &Draft, now: &Now, modes: &Map<String, Value>) -> Value {
    let items = items(db, wid, d, now, modes);
    json!({"ok": true, "entity": {"id": now.id, "name": now.name, "visible": now.visible, "url": format!("/entity/{}", now.id)},
           "items": items.iter().map(Item::json).collect::<Vec<_>>(), "emptied": pending(db, wid, d).1})
}

fn reply_of(r: Result<Value, Failure>) -> Response<Body> {
    match r {
        Ok(v) => super::reply(StatusCode::OK, &v),
        Err((c, v)) => super::reply(c, &v),
    }
}

/// `POST …/entity-drafts/{did}/review` `{modes?}`: current and resulting text of every proposed field. Writes nothing.
pub(super) fn review(db: &Connection, wid: i64, pid: i64, did: i64, input: &Map<String, Value>) -> Response<Body> {
    if entity_draft::load(db, wid, pid, did).is_none() {
        return entity_draft::missing_draft();
    }
    let modes = input.get("modes").and_then(Value::as_object).cloned().unwrap_or_default();
    reply_of(both(db, wid, pid, did).map(|(d, now)| review_json(db, wid, &d, &now, &modes)))
}

/// Run `work` as one transaction: all of it is written, or none
fn atomically<T>(db: &Connection, work: impl FnOnce() -> Result<T, Failure>) -> Result<T, Failure> {
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = WRITING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return Err(failure(StatusCode::SERVICE_UNAVAILABLE, "The database is busy; try again"));
    }
    let done = work();
    if done.is_ok() && db.execute_batch("COMMIT").is_ok() {
        return done;
    }
    let _ = db.execute_batch("ROLLBACK");
    done.and_then(|_| Err(failure(StatusCode::INTERNAL_SERVER_ERROR, "Nothing was saved: the entity was not changed")))
}

fn cannot() -> Failure {
    failure(StatusCode::INTERNAL_SERVER_ERROR, "Nothing was saved: the entity was not changed")
}

/// Stage and apply one change row; its id
fn write_change(db: &Connection, wid: i64, pid: i64, user_id: i64, operation: &str, body: Value) -> Result<i64, Failure> {
    super::stage_change_in(db, wid, pid, &body).map_err(|(c, m)| failure(c, &m))?;
    let cid: i64 = db.query_row("SELECT id FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND operation_id=?3", params![pid, wid, operation], |r| r.get(0)).map_err(|_| cannot())?;
    let response = super::apply_change_as(db, wid, pid, cid, user_id, false);
    let status: String = db.query_row("SELECT status FROM ai_project_changes WHERE id=?1", params![cid], |r| r.get(0)).unwrap_or_default();
    if !response.status().is_success() || status != "applied" {
        return Err(cannot());
    }
    Ok(cid)
}

/// The chosen fields, written; returns the record Undo needs
fn write(db: &Connection, wid: i64, pid: i64, user_id: i64, d: &Draft, now: &Now, chosen: &[Item], seq: i64) -> Result<Value, Failure> {
    let title = format!("Edit “{}” (Entities tab)", proposal::one_line(&now.name, drafts::MAX_NAME));
    let nonce = d.edit.get("nonce").and_then(Value::as_u64).unwrap_or(0);
    let op = |part: &str| format!("entities-edit-{nonce}-{}-{seq}-{part}", d.id);
    let reference = now.id.to_string();
    let mut changes = Vec::new();
    let columns: Map<String, Value> = chosen.iter().filter(|i| !i.key.starts_with("tf:") && !matches!(i.key.as_str(), "gm_note" | "relations")).map(|i| (i.key.clone(), json!(i.result))).collect();
    if !columns.is_empty() {
        let mut payload = columns;
        payload.insert("replace_lists".into(), json!(true));
        changes.push(write_change(db, wid, pid, user_id, &op("text"), json!({"kind": "entity", "action": "update", "ref": reference, "title": title, "operation_id": op("text"), "payload": payload}))?);
    }
    let template: Vec<&Item> = chosen.iter().filter(|i| i.key.starts_with("tf:")).collect();
    if !template.is_empty() {
        let (body, custom): (String, String) = db.query_row("SELECT COALESCE(body,''), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1 AND world_id=?2", params![now.id, wid], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|_| cannot())?;
        let mut custom = serde_json::from_str::<Value>(&custom).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        for i in &template {
            custom.insert(i.key.trim_start_matches("tf:").to_string(), json!(i.result));
        }
        changes.push(write_change(db, wid, pid, user_id, &op("fields"), json!({"kind": "entity_stats", "action": "update", "ref": reference, "title": title, "operation_id": op("fields"), "payload": {"body": body, "custom_fields": custom, "template_id": now.template}}))?);
    }
    if let Some(note) = chosen.iter().find(|i| i.key == "gm_note") {
        let entity = put::load_entity(db, wid, now.id).ok_or_else(cannot)?;
        let replaced = (note.mode == "replace" && now.note_id > 0).then_some((now.note_id, note.current.as_str()));
        let meta = json!({"mode": note.mode, "target": "gm_note", "group": "", "op": op("note")});
        let (cid, _) = put::write_note(db, wid, pid, user_id, &op("note"), &title, &entity, &note.result, replaced, meta).map_err(|(c, m)| failure(c, &m))?;
        changes.push(cid);
    }
    let mut made = Vec::new();
    if chosen.iter().any(|i| i.key == "relations") {
        for r in new_connections(db, wid, d) {
            let target = r["to_id"].as_i64().unwrap_or(0);
            if db.query_row("SELECT 1 FROM entities WHERE id=?1 AND world_id=?2", params![target, wid], |_| Ok(())).is_err() {
                return Err(failure(StatusCode::CONFLICT, "A connected entity no longer exists: remove that connection first"));
            }
            let kind = r["type"].as_str().filter(|t| !t.trim().is_empty()).unwrap_or("related to");
            let rid = crate::orm::insert(db, "entity_relations", &[("world_id", rusqlite::types::Value::Integer(wid)), ("source_id", rusqlite::types::Value::Integer(now.id)), ("target_id", rusqlite::types::Value::Integer(target)), ("relation", rusqlite::types::Value::Text(kind.to_string()))]).ok_or_else(cannot)?;
            made.push(rid);
        }
        let stamp = super::now_secs();
        db.execute(
            "INSERT INTO ai_project_changes (world_id, project_id, operation_id, kind, action, ref, title, payload_json, before_json, result_ref, status, created_at, updated_at, checks_json) VALUES (?1,?2,?3,'relation','create',?4,?5,?6,'{}',?4,'applied',?7,?7,?8)",
            params![wid, pid, op("links"), reference, title, json!({"relations": new_connections(db, wid, d)}).to_string(), stamp, json!({"applied": {"relations": made}}).to_string()],
        ).map_err(|_| cannot())?;
        changes.push(db.last_insert_rowid());
    }
    Ok(json!({"at": super::now_secs(), "changes": changes, "relations": made}))
}

/// `POST …/entity-drafts/{did}/apply` `{fields: {key: {mode, hash}}, reveal?: [keys], op?}`
pub(super) fn apply(db: &Connection, wid: i64, pid: i64, did: i64, user_id: i64, input: &Map<String, Value>) -> Response<Body> {
    if entity_draft::load(db, wid, pid, did).is_none() {
        return entity_draft::missing_draft();
    }
    let asked = input.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    let reveal: Vec<&str> = input.get("reveal").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let op = proposal::one_line(input.get("op").and_then(Value::as_str).unwrap_or(""), 80);
    reply_of(atomically(db, || {
        let (mut d, now) = both(db, wid, pid, did)?;
        // the same click a second time: what the first one did
        if let Some(save) = last_save(&d).filter(|s| !op.is_empty() && s["op"] == json!(op)) {
            return Ok(json!({"ok": true, "replayed": true, "saved": save["keys"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(), "entity": {"id": now.id, "name": now.name}}));
        }
        if d.status != "open" {
            return Err(failure(StatusCode::CONFLICT, "This draft has already made its entity"));
        }
        if asked.is_empty() {
            return Err(failure(StatusCode::BAD_REQUEST, "Choose at least one field to save"));
        }
        let modes: Map<String, Value> = asked.iter().map(|(k, v)| (k.clone(), v["mode"].clone())).collect();
        let all = items(db, wid, &d, &now, &modes);
        let changed = || (StatusCode::CONFLICT, json!({"ok": false, "changed": true, "detail": "The entity or the draft changed after the review, so nothing was saved. Check the new review and save again.", "review": review_json(db, wid, &d, &now, &modes)}));
        let mut chosen = Vec::new();
        for (key, want) in &asked {
            let Some(item) = all.iter().position(|i| &i.key == key) else { return Err(changed()) };
            let item = &all[item];
            if item.conflict || want["hash"].as_str() != Some(item.hash().as_str()) {
                return Err(changed());
            }
            if let Some(why) = item.blocked {
                return Err((StatusCode::BAD_REQUEST, json!({"ok": false, "field": key, "detail": why})));
            }
            if item.leak && !reveal.contains(&key.as_str()) {
                return Err((StatusCode::BAD_REQUEST, json!({"ok": false, "leak": key, "detail": "This would put GM-only text where players can read it. Tick the box under that field to do it anyway."})));
            }
            chosen.push(all.iter().position(|i| &i.key == key).unwrap_or(0));
        }
        // in the order of the form
        chosen.sort_unstable();
        let mut all: Vec<Option<Item>> = all.into_iter().map(Some).collect();
        let chosen: Vec<Item> = chosen.into_iter().filter_map(|i| all[i].take()).collect();
        let seq = d.edit.get("seq").and_then(Value::as_i64).unwrap_or(0) + 1;
        let mut save = write(db, wid, pid, user_id, &d, &now, &chosen, seq)?;
        let after = current(db, wid, d.target).ok_or_else(cannot)?;
        // the entity must now read exactly what the review showed: a write that cleaned or left out anything is taken back whole
        if let Some(item) = chosen.iter().find(|i| !matches!(i.key.as_str(), "gm_note" | "relations") && !same(&after.text(&i.key), &i.result)) {
            return Err((StatusCode::BAD_REQUEST, json!({"ok": false, "field": item.key, "detail": format!("Nothing was saved: “{}” would not have been written as shown. Change that text, or edit it on the entity page.", item.label)})));
        }
        // the draft and its entity agree on what was saved; what was not saved stays proposed
        let mut base = base_of(&d);
        let mut keys = Map::new();
        let mut template_base = base.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut template_mine = d.value("fields").as_object().cloned().unwrap_or_default();
        for item in &chosen {
            let key = item.key.as_str();
            d.undo.remove(key);
            if key == "relations" {
                keys.insert(key.into(), json!({"proposed": d.value("relations")}));
                set_value(&mut d, "relations", json!([]));
                continue;
            }
            let written = after.text(key);
            keys.insert(key.into(), json!({"proposed": item.proposed, "after": written}));
            match key.strip_prefix("tf:") {
                Some(id) => {
                    template_base.insert(id.into(), json!(written));
                    template_mine.insert(id.into(), json!(written));
                }
                None => {
                    base.insert(key.into(), json!(written));
                    set_value(&mut d, key, json!(written));
                }
            }
        }
        if keys.keys().any(|k| k.starts_with("tf:")) {
            base.insert("fields".into(), Value::Object(template_base));
            set_value(&mut d, "fields", Value::Object(template_mine));
        }
        save["keys"] = Value::Object(keys);
        save["op"] = json!(op);
        let mut saves = d.edit.get("saves").and_then(Value::as_array).cloned().unwrap_or_default();
        saves.push(save.clone());
        saves.drain(..saves.len().saturating_sub(MAX_SAVES));
        d.edit.insert("base".into(), Value::Object(base));
        d.edit.insert("saves".into(), Value::Array(saves));
        d.edit.insert("seq".into(), json!(seq));
        if !store(db, &d) || db.execute("UPDATE ai_entity_drafts SET updated_at=?1 WHERE id=?2", params![super::now_secs(), did]).is_err() {
            return Err(cannot());
        }
        // a step still writing was writing against the old text
        entity_run::cancel(db, &d);
        Ok(json!({"ok": true, "saved": save["keys"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(), "entity": {"id": after.id, "name": after.name, "url": format!("/entity/{}", after.id)}}))
    }))
}

/// `POST …/entity-drafts/{did}/unsave`: the last save is taken back, while the entity still reads what it wrote. The proposals return to the draft.
pub(super) fn unsave(db: &Connection, wid: i64, pid: i64, did: i64) -> Response<Body> {
    if entity_draft::load(db, wid, pid, did).is_none() {
        return entity_draft::missing_draft();
    }
    reply_of(atomically(db, || {
        let (mut d, now) = both(db, wid, pid, did)?;
        let save = last_save(&d).ok_or_else(|| failure(StatusCode::CONFLICT, "There is nothing to undo"))?;
        let keys = save["keys"].as_object().cloned().unwrap_or_default();
        let edited = || failure(StatusCode::CONFLICT, "The entity was edited after this save, so an undo would overwrite those edits. Use the entity's history instead.");
        // the changes of the save that Drafts & Changes has not undone already, newest first
        let left: Vec<i64> = save["changes"].as_array().into_iter().flatten().rev().filter_map(Value::as_i64)
            .filter(|cid| db.query_row("SELECT 1 FROM ai_project_changes WHERE id=?1 AND project_id=?2 AND status='applied'", params![cid, pid], |_| Ok(())).is_ok()).collect();
        // with nothing left to take back there is nothing to protect: the save is only forgotten
        if !left.is_empty() && keys.iter().any(|(k, v)| k != "relations" && !same(&now.text(k), v["after"].as_str().unwrap_or(""))) {
            return Err(edited());
        }
        for cid in left {
            if !super::undo_change(db, wid, pid, cid, false).status().is_success() {
                return Err(edited());
            }
        }
        let after = current(db, wid, d.target).ok_or_else(cannot)?;
        let mut base = base_of(&d);
        let mut template_base = base.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut template_mine = d.value("fields").as_object().cloned().unwrap_or_default();
        for (key, v) in &keys {
            if key == "relations" {
                set_value(&mut d, "relations", v["proposed"].clone());
                continue;
            }
            // typed into since the save: that text stays
            let proposed = v["proposed"].clone();
            let written = v["after"].as_str().unwrap_or("");
            match key.strip_prefix("tf:") {
                Some(id) => {
                    template_base.insert(id.into(), json!(after.text(key)));
                    let mine = template_mine.get(id).map(text_of).unwrap_or_default();
                    if same(&mine, written) || same(&mine, &after.text(key)) {
                        template_mine.insert(id.into(), proposed);
                    }
                }
                None => {
                    base.insert(key.clone(), json!(after.text(key)));
                    if same(&d.text(key), written) || same(&d.text(key), &after.text(key)) {
                        set_value(&mut d, key, proposed);
                    }
                }
            }
        }
        if keys.keys().any(|k| k.starts_with("tf:")) {
            base.insert("fields".into(), Value::Object(template_base));
            set_value(&mut d, "fields", Value::Object(template_mine));
        }
        let mut saves = d.edit.get("saves").and_then(Value::as_array).cloned().unwrap_or_default();
        saves.pop();
        d.edit.insert("saves".into(), Value::Array(saves));
        d.edit.insert("base".into(), Value::Object(base));
        if !store(db, &d) {
            return Err(cannot());
        }
        Ok(json!({"ok": true, "undone": keys.keys().collect::<Vec<_>>()}))
    }))
}

/// `POST …/entity-drafts/{did}/rebase` `{field, keep: mine|theirs}`: the answer to "changed elsewhere"
pub(super) fn rebase(cfg: &Config, db: &Connection, wid: i64, pid: i64, did: i64, input: &Map<String, Value>) -> Response<Body> {
    if entity_draft::load(db, wid, pid, did).is_none() {
        return entity_draft::missing_draft();
    }
    let key = input.get("field").and_then(Value::as_str).unwrap_or("").to_string();
    let keep = input.get("keep").and_then(Value::as_str).unwrap_or("");
    let done = atomically(db, || {
        let (mut d, now) = both(db, wid, pid, did)?;
        if !matches!(keep, "mine" | "theirs") || !changed_elsewhere(&d, &now).contains_key(&key) {
            return Err(failure(StatusCode::BAD_REQUEST, "There is nothing to choose for this field"));
        }
        let mut base = base_of(&d);
        let theirs = now.text(&key);
        match key.strip_prefix("tf:") {
            Some(id) => {
                let mut fields = base.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
                fields.insert(id.into(), json!(theirs));
                base.insert("fields".into(), Value::Object(fields));
                if keep == "theirs" {
                    let mut mine = d.value("fields").as_object().cloned().unwrap_or_default();
                    mine.insert(id.into(), json!(theirs));
                    set_value(&mut d, "fields", Value::Object(mine));
                }
            }
            None => {
                base.insert(key.clone(), json!(theirs));
                if keep == "theirs" {
                    set_value(&mut d, &key, json!(theirs));
                }
            }
        }
        d.edit.insert("base".into(), Value::Object(base));
        if !store(db, &d) {
            return Err(cannot());
        }
        Ok(())
    });
    match (done, entity_draft::load(db, wid, pid, did)) {
        (Err((c, v)), _) => super::reply(c, &v),
        (Ok(()), Some(d)) => entity_draft::answer(cfg, db, wid, pid, &d, StatusCode::OK),
        (Ok(()), None) => entity_draft::missing_draft(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(v: &[Value]) -> Vec<&str> {
        v.iter().filter_map(|x| x["code"].as_str()).collect()
    }

    #[test]
    fn a_replacement_says_what_it_would_drop() {
        let old = "## Looks\nA wax-stained coat, a [map](/entity/3) and [[Iron Guild]] pins.\n\n[gmonly]\nShe informs.\n[/gmonly]\n\nShe runs honey past the customs house every night for Mayor Odo.";
        let names = vec!["Mayor Odo".to_string(), "Nobody Here".to_string()];
        let got = losses(old, "She sells honey.", &names);
        assert_eq!(codes(&got), ["hidden", "links", "headings", "mentions", "shorter"], "{got:?}");
        assert!(losses(old, &format!("{old}\n\nMore."), &names).is_empty());
        assert!(losses("", "New.", &names).is_empty());
        let rewritten = "An entirely different tale about somebody else who sails boats upon distant foreign waters all winter long without rest.";
        assert_eq!(codes(&losses("The smith keeps a forge beside the old north gate and sells nails to guards.", rewritten, &[])), ["wording"]);
    }

    #[test]
    fn add_modes_add_only_what_is_new_and_nothing_is_cut() {
        assert_eq!(compose("body", "", "Old.", "after", "Old.\n\nNew.").unwrap(), "Old.\n\nNew.");
        assert_eq!(compose("body", "", "Old.", "before", "New.").unwrap(), "New.\n\nOld.");
        assert_eq!(compose("body", "", "Old.", "after", "Old.").unwrap(), "Old.");
        assert_eq!(compose("gm_note", "", "Old.", "after", "Old.\nAnd more.").unwrap(), "And more.");
        assert_eq!(compose("summary", "", "A fort.", "after", "On a hill.").unwrap(), "A fort. On a hill.");
        assert_eq!(compose("tags", "", "a, b", "after", "b, c").unwrap(), "a, b, c");
        assert_eq!(compose("tags", "", "a, b", "replace", "c").unwrap(), "c");
        assert_eq!(compose("name", "", "x", "replace", &"y".repeat(500)), Err(TOO_LONG));
        assert_eq!(compose("body", "", &"long ".repeat(13_000), "after", "more"), Err(TOO_LONG));
        let many = (0..45).map(|i| format!("t{i}")).collect::<Vec<_>>().join(", ");
        assert_eq!(compose("tags", "", &many, "after", "one more"), Err(TOO_LONG));
    }
}
