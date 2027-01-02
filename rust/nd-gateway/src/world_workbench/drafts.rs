//! One shape for an entity draft, wherever it comes from (WB-04, docs/WORKBENCH_BETTER_PLAN.md D1).
//!
//! `normalize_entity` takes what a model, the agent or a hand-written request sent and returns the cleaned payload plus plain-language warnings: nothing is
//! dropped without one. `apply_create` writes a created entity in ONE transaction: the row (aliases, template, custom fields), its first history revision,
//! a GM-only note saying where it came from, and the relations whose target exists by id, exact name, alias or normalised name (never fuzzy).
//! Everything here is pure data work on the GM side: drafts, notes and warnings never reach a player route.
use crate::doc_import::{apply as di_apply, dupes, proposal};
use rusqlite::types::Value as Sql;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

pub(crate) const MAX_NAME: usize = 120;
pub(crate) const MAX_SUMMARY: usize = 500;
pub(crate) const MAX_BODY: usize = 60_000;
pub(crate) const MAX_TAGS: usize = 12;
pub(crate) const MAX_ALIASES: usize = 8;
pub(crate) const MAX_RELATIONS: usize = 12;
pub(crate) const MAX_TAG_LEN: usize = 40;
pub(crate) const MAX_ALIAS_LEN: usize = 80;
const MAX_SUBTYPE: usize = 64;
pub(crate) const MAX_FOLDER: usize = 256;
/// The kind used when a draft names none and the project sets no default
pub(crate) const FALLBACK_KIND: &str = "character";
/// Keys a draft may carry; anything else is reported, not silently dropped
const KNOWN_KEYS: [&str; 19] = ["custom_fields", "gm_note", "name", "kind", "subtype", "summary", "body", "tags", "aliases", "folder", "visible_to_players", "relations", "template_id", "template", "fields", "secrets", "replace_lists", "allow_duplicate", "title"];

/// The kind a draft gets when it names none: the project's `default_kind` setting when it is one of this world's kinds, else `character`.
pub(crate) fn default_kind(db: &Connection, wid: i64, pid: i64) -> String {
    let raw: String = db.query_row("SELECT COALESCE(instructions_json,'{}') FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default();
    let set = serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.get("default_kind").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    super::normalize_entity_kind(db, wid, &set).unwrap_or_else(|| FALLBACK_KIND.to_string())
}

fn truthy(s: &str) -> Option<bool> {
    match s.trim().to_lowercase().as_str() {
        "true" | "yes" | "y" | "1" | "да" => Some(true),
        "false" | "no" | "n" | "0" | "нет" => Some(false),
        _ => None,
    }
}

/// An array of strings, or one string split at commas / semicolons / newlines; trimmed, one-lined, without repeats (any case), at most `n` of `each` characters.
pub(crate) fn list_of(v: Option<&Value>, n: usize, each: usize) -> Vec<String> {
    let raw: Vec<String> = match v {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        Some(Value::String(s)) => s.split([',', ';', '\n']).map(str::to_string).collect(),
        _ => vec![],
    };
    let mut out: Vec<String> = Vec::new();
    for r in raw {
        let t = proposal::one_line(r.trim().trim_start_matches('#'), each);
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    out.truncate(n);
    out
}

/// What `[gmonly]` blocks a text opens and does not close
fn unclosed_hiding(text: &str) -> bool {
    let low = text.to_lowercase();
    low.matches("[gmonly]").count() > low.matches("[/gmonly]").count()
}

/// The blocks of a text that not every reader sees: `[gmonly]`, `[for=IDs]`, `[reveal=DATE]`
pub(crate) fn hidden_blocks() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"(?si)\[gmonly\].*?\[/gmonly\]|\[for=[0-9][^\]]*\].*?\[/for\]|\[reveal=[^\]]*\].*?\[/reveal\]").expect("a fixed pattern"))
}

/// The hidden blocks of `old` that `new` no longer holds, and whether the new public text tells what one of them hid
pub(crate) fn missing_hidden<'a>(old: &'a str, new: &str) -> (Vec<&'a str>, bool) {
    let words = |s: &str| format!(" {} ", s.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
    let inner = |block: &str| {
        let (from, to) = (block.find(']').map_or(0, |i| i + 1), block.rfind('[').unwrap_or(block.len()));
        words(block.get(from..to).unwrap_or(""))
    };
    let hidden_now: Vec<String> = hidden_blocks().find_iter(new).map(|m| inner(m.as_str())).collect();
    let public = words(&hidden_blocks().replace_all(new, " "));
    let (mut missing, mut told) = (Vec::new(), false);
    for block in hidden_blocks().find_iter(old).map(|m| m.as_str()) {
        let said = inner(block);
        if said.trim().is_empty() { continue; }
        told |= said.split_whitespace().count() >= 3 && public.contains(&said);
        if hidden_now.iter().any(|h| h.contains(&said)) { continue; }
        missing.push(block);
    }
    (missing, told)
}

/// A model's new text for an entity must not drop what was hidden in the old one. Returns the new text with every old hidden block it no longer holds
/// added at its end, whether any was added, and whether the new public text tells what one of them hid.
pub(crate) fn keep_hidden(old: &str, new: &str) -> (String, bool, bool) {
    let (missing, told) = missing_hidden(old, new);
    if missing.is_empty() {
        return (new.to_string(), false, told);
    }
    let mut out = new.trim_end().to_string();
    for block in missing {
        out = format!("{out}{}{block}", if out.is_empty() { "" } else { "\n\n" });
    }
    (out, true, told)
}

/// The cleaned payload of an entity draft and what was changed or left out, in words. `create`: a missing kind is a warning and takes the project's default.
pub(crate) fn normalize_entity(db: &Connection, wid: i64, pid: i64, raw: &Map<String, Value>, create: bool) -> (Map<String, Value>, Value) {
    let mut out = Map::new();
    let mut warn: Vec<String> = Vec::new();
    let mut checks = Map::new();
    let s = |k: &str| raw.get(k).and_then(Value::as_str).unwrap_or("");
    let name = proposal::one_line(s("name"), MAX_NAME);
    if name.is_empty() && create {
        warn.push("The draft has no name.".into());
    }
    if raw.get("name").and_then(Value::as_str).is_some_and(|n| n.chars().count() > MAX_NAME) {
        warn.push(format!("The name was cut to {MAX_NAME} characters."));
    }
    if !name.is_empty() {
        out.insert("name".into(), json!(name));
    }
    // kind
    match raw.get("kind").and_then(Value::as_str).map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => { out.insert("kind".into(), json!(super::normalize_entity_kind(db, wid, k).unwrap_or_else(|| k.to_string()))); }
        None if create => {
            let k = default_kind(db, wid, pid);
            warn.push(format!("The draft named no kind, so it uses “{k}”."));
            out.insert("kind".into(), json!(k));
        }
        None => {}
    }
    let kind = out.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    let subtype = proposal::one_line(s("subtype"), MAX_SUBTYPE);
    if !subtype.is_empty() {
        let known: Vec<String> = nd_render::app::data()["subtypes"][kind.as_str()].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()).unwrap_or_default();
        match known.iter().find(|k| k.eq_ignore_ascii_case(&subtype)) {
            Some(k) => { out.insert("subtype".into(), json!(k)); }
            None if known.is_empty() => { out.insert("subtype".into(), json!(subtype)); }
            None => warn.push(format!("Subtype “{subtype}” is not one this app offers for {kind}, so it was left out.")),
        }
    }
    let summary = proposal::one_line(s("summary"), MAX_SUMMARY);
    if !summary.is_empty() {
        out.insert("summary".into(), json!(summary));
    }
    let mut body = proposal::clean_body(s("body"), MAX_BODY);
    // secrets become one closed GM-only block at the end of the body
    let secrets = proposal::clean_body(s("secrets"), MAX_BODY).trim().to_string();
    if !secrets.is_empty() {
        body = format!("{}{}[gmonly]\n{secrets}\n[/gmonly]", body.trim_end(), if body.trim().is_empty() { "" } else { "\n\n" });
    }
    if unclosed_hiding(&body) {
        warn.push("The text opens a [gmonly] block and never closes it: everything after it would be hidden or shown wrongly.".into());
    }
    if !body.trim().is_empty() {
        out.insert("body".into(), json!(body));
    }
    for (key, n, each) in [("tags", MAX_TAGS, MAX_TAG_LEN), ("aliases", MAX_ALIASES, MAX_ALIAS_LEN)] {
        let given = list_of(raw.get(key), usize::MAX, each);
        if given.len() > n {
            warn.push(format!("Only the first {n} {key} were kept."));
        }
        let kept: Vec<String> = given.into_iter().take(n).collect();
        if !kept.is_empty() {
            out.insert(key.into(), json!(kept));
        }
    }
    if let Some(a) = out.get("aliases").and_then(Value::as_array).cloned() {
        let keep: Vec<Value> = a.into_iter().filter(|x| x.as_str().is_some_and(|x| !x.eq_ignore_ascii_case(&name))).collect();
        if keep.is_empty() { out.remove("aliases"); } else { out.insert("aliases".into(), json!(keep)); }
    }
    let folder = proposal::one_line(s("folder"), MAX_FOLDER);
    if !folder.is_empty() {
        out.insert("folder".into(), json!(folder));
    }
    // visibility: a real boolean is kept; any other form is only a suggestion (WB-02), shown in review and never applied
    match raw.get("visible_to_players") {
        Some(Value::Bool(b)) => { out.insert("visible_to_players".into(), json!(b)); }
        Some(Value::String(t)) => {
            if let Some(b) = truthy(t) {
                checks.insert("visibility_suggested".into(), json!(b));
                warn.push(format!("The draft suggests {} for players (written as text). It stays GM-only until you change it.", if b { "showing it" } else { "hiding it" }));
            } else {
                warn.push("The visibility setting was not understood, so the draft is GM-only.".into());
            }
        }
        Some(Value::Null) | None => {}
        Some(_) => warn.push("The visibility setting was not understood, so the draft is GM-only.".into()),
    }
    // a GM-only note saved with the new entity (`secrets` stays a [gmonly] block in the body)
    let gm_note = proposal::clean_body(s("gm_note"), MAX_BODY).trim().to_string();
    if !gm_note.is_empty() {
        out.insert("gm_note".into(), json!(gm_note));
    }
    // relations
    let rels = relations_with_ids(raw.get("relations"));
    if rels.len() > MAX_RELATIONS {
        warn.push(format!("Only the first {MAX_RELATIONS} relations were kept."));
    }
    let rels: Vec<Value> = rels.into_iter().take(MAX_RELATIONS).collect();
    if !rels.is_empty() {
        out.insert("relations".into(), json!(rels));
    }
    // the template and its fields
    if let Some(t) = raw.get("template_id").and_then(Value::as_i64).filter(|t| *t > 0) {
        out.insert("template_id".into(), json!(t));
    }
    let slug = s("template").trim().to_string();
    if !slug.is_empty() {
        out.insert("template".into(), json!(proposal::one_line(&slug, 64)));
    }
    // one name for template fields; `custom_fields` (what the review form once wrote) is read too, and wins as it is the newer edit
    let mut given = raw.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();
    given.extend(raw.get("custom_fields").and_then(Value::as_object).cloned().unwrap_or_default());
    if !given.is_empty() {
        // (an update is matched against its entity's own template: world_workbench/update.rs says what it cannot take)
        if create {
            let (_, _, left) = di_apply::match_fields_in(db, wid, &kind, &slug, out.get("template_id").and_then(Value::as_i64), &given);
            for (label, _) in &left {
                warn.push(format!("Field “{}” is not in this kind's template; its text goes into the body under “Imported fields”.", proposal::one_line(label, 60)));
            }
        }
        out.insert("fields".into(), Value::Object(given));
    }
    for key in ["replace_lists", "allow_duplicate"] {
        if let Some(b) = raw.get(key).and_then(Value::as_bool) {
            out.insert(key.into(), json!(b));
        }
    }
    for k in raw.keys() {
        if !KNOWN_KEYS.contains(&k.as_str()) {
            warn.push(format!("“{k}” is not a field of an entity draft and was ignored."));
        }
    }
    checks.insert("warnings".into(), json!(warn));
    // (WB-26) names and relations the world does not know: a hint in review, never a refusal
    if let Some(lore) = super::lore::local_checks(db, wid, pid, &out, 0) {
        checks.insert("lore".into(), lore);
    }
    (out, Value::Object(checks))
}

/// `relations_of`, keeping the id of an entry that names its target by id (`to_id`: an entry; `to_change`: another draft)
fn relations_with_ids(raw: Option<&Value>) -> Vec<Value> {
    let Some(Value::Array(items)) = raw else { return proposal::relations_of(raw) };
    items.iter().filter_map(|item| {
        let named = ["to_id", "to_change"].into_iter().find_map(|k| item.get(k).and_then(Value::as_i64).filter(|id| *id > 0).map(|id| (k, id)));
        match named {
            Some((key, id)) => {
                let word = |k: &str| proposal::one_line(item.get(k).and_then(Value::as_str).unwrap_or(""), 120);
                let to = word("to");
                let mut out = json!({"to": if to.is_empty() { id.to_string() } else { to }, "type": word("type")});
                out[key] = json!(id);
                Some(out)
            }
            None => proposal::relations_of(Some(&Value::Array(vec![item.clone()]))).into_iter().next(),
        }
    }).collect()
}

fn project_name(db: &Connection, wid: i64, pid: i64) -> String {
    db.query_row("SELECT name FROM ai_projects WHERE id=?1 AND world_id=?2", params![pid, wid], |r| r.get(0)).unwrap_or_default()
}

/// The ids of existing entities by name: exact name, alias, or normalised name (never similar names)
fn resolve(existing: &[dupes::Existing], to: &str) -> Option<i64> {
    let t = to.trim();
    if let Ok(id) = t.parse::<i64>() {
        if existing.iter().any(|e| e.id == id) {
            return Some(id);
        }
    }
    let n = dupes::norm_name(t);
    existing.iter().find(|e| e.name.eq_ignore_ascii_case(t))
        .or_else(|| existing.iter().find(|e| e.aliases.iter().any(|a| a.eq_ignore_ascii_case(t))))
        .or_else(|| existing.iter().find(|e| e.norm == n || e.aliases.iter().any(|a| dupes::norm_name(a) == n)))
        .map(|e| e.id)
}

/// What `apply_create` made
pub(crate) struct Created {
    pub id: i64,
    pub updated_at: String,
    /// the note about connections that matched nothing
    pub note_id: Option<i64>,
    /// every note Apply wrote with its text (the GM note and the one above): an undo is refused once one differs
    pub notes: Vec<(i64, String)>,
    pub relations: Vec<i64>,
    /// connections to entries of the same set: (the draft that made the target, relation id)
    pub shared: Vec<(i64, i64)>,
    /// connections to drafts that still wait: `{to, type, change}`
    pub waiting: Vec<Value>,
    /// connections that went nowhere, as the card lists them
    pub not_applied: Vec<Value>,
}

/// Write a created entity draft in one transaction. `payload` is a stored draft (normalised, or an older one with string tags).
pub(crate) fn apply_create(db: &Connection, wid: i64, pid: i64, cid: i64, user_id: i64, title: &str, payload: &Map<String, Value>, visible: bool) -> Result<Created, String> {
    let (clean, _) = normalize_entity(db, wid, pid, payload, true);
    let name = clean.get("name").and_then(Value::as_str).unwrap_or("").to_string();
    if name.is_empty() {
        return Err("Entity name is required".into());
    }
    let Some(kind) = clean.get("kind").and_then(Value::as_str).and_then(|k| super::normalize_entity_kind(db, wid, k)) else {
        return Err("Unknown entity kind for this world".into());
    };
    let txt = |k: &str| clean.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut body = txt("body");
    let slug = txt("template");
    // a draft that names a template uses exactly that one (when this world has it)
    let chosen = clean.get("template_id").and_then(Value::as_i64).filter(|t| di_apply::template_of_world(db, wid, *t));
    let (template_id, values, left) = match clean.get("fields").and_then(Value::as_object) {
        Some(f) if !f.is_empty() => di_apply::match_fields_in(db, wid, &kind, &slug, chosen, f),
        _ => (None, Map::new(), vec![]),
    };
    let template_id = chosen.or(template_id);
    let table = di_apply::fields_table(&left);
    if !table.is_empty() {
        body = if body.trim().is_empty() { table } else { format!("{}\n\n{table}", body.trim_end()) };
    }
    let tags = list_of(clean.get("tags"), MAX_TAGS, MAX_TAG_LEN);
    let aliases = list_of(clean.get("aliases"), MAX_ALIASES, MAX_ALIAS_LEN);
    let opt = |s: String| if s.is_empty() { Sql::Null } else { Sql::Text(s) };
    let label = format!("Workbench ({})", project_name(db, wid, pid));
    let existing = dupes::existing_of(db, wid);
    let scope = super::sets::Scope::of(db, wid, pid, cid);
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return Err("The database is busy; try again".into());
    }
    let done = (|| -> Option<Created> {
        let id = crate::orm::insert(db, "entities", &[
            ("world_id", Sql::Integer(wid)),
            ("kind", Sql::Text(kind.clone())),
            ("subtype", opt(txt("subtype"))),
            ("name", Sql::Text(name.clone())),
            ("folder", opt(txt("folder"))),
            ("template_id", template_id.map_or(Sql::Null, Sql::Integer)),
            ("custom_fields_json", if values.is_empty() { Sql::Null } else { Sql::Text(Value::Object(values).to_string()) }),
            ("tags", opt(di_apply::union("", &tags, 500))),
            ("aliases", opt(di_apply::union("", &aliases, 500))),
            ("summary", opt(txt("summary"))),
            ("body", Sql::Text(body)),
            ("visible_to_players", Sql::Integer(i64::from(visible))),
        ])?;
        // the first revision: the entity as the Workbench made it
        crate::entity_history::snapshot(db, id, &label, false)?;
        // relations: to entries that exist by id, exact name, alias or normalised name, and to drafts of the same set (sets.rs)
        let (mut made, mut shared, mut waiting, mut unresolved, mut not_applied) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for r in clean.get("relations").and_then(Value::as_array).cloned().unwrap_or_default() {
            let to = r.get("to").and_then(Value::as_str).unwrap_or("");
            let ty = r.get("type").and_then(Value::as_str).unwrap_or("");
            let shown = if ty.is_empty() { to.to_string() } else { format!("{to} ({ty})") };
            match scope.find(db, wid, &existing, &r) {
                super::sets::Link::Entity { id: t, peer } if t != id => {
                    let relation = if ty.is_empty() { "related to".to_string() } else { ty.to_string() };
                    if let Some(rid) = crate::orm::insert(db, "entity_relations", &[("world_id", Sql::Integer(wid)), ("source_id", Sql::Integer(id)), ("target_id", Sql::Integer(t)), ("relation", Sql::Text(relation))]) {
                        made.push(rid);
                        shared.extend(peer.map(|p| (p, rid)));
                    }
                }
                super::sets::Link::Entity { .. } => {}
                super::sets::Link::Waiting(change) => waiting.push(json!({"to": to, "type": ty, "change": change})),
                super::sets::Link::Ambiguous => {
                    not_applied.push(json!({"code": "rel_ambiguous", "name": shown}));
                    unresolved.push(format!("{shown}: two drafts have that name"));
                }
                super::sets::Link::Unknown => {
                    not_applied.push(json!({"code": "rel_unknown", "name": shown}));
                    unresolved.push(shown);
                }
            }
        }
        // no note about where it came from (the first revision says it): only what the GM would otherwise lose
        let note_id = if unresolved.is_empty() {
            None
        } else {
            di_apply::add_note(db, id, user_id, &format!("These connections matched nothing in the world: {}.", unresolved.join("; ")))
        };
        let mut notes = Vec::new();
        if let Some(n) = note_id {
            notes.push(n);
        }
        let gm_note = txt("gm_note");
        if !gm_note.is_empty() {
            // the GM's own note: a note that cannot be written fails the whole create
            notes.push(di_apply::add_note(db, id, user_id, &gm_note)?);
        }
        let notes: Vec<(i64, String)> = notes.into_iter().map(|n| (n, db.query_row("SELECT content FROM entity_notes WHERE id=?1", params![n], |r| r.get::<_, String>(0)).unwrap_or_default())).collect();
        let updated_at: String = db.query_row("SELECT COALESCE(updated_at,'') FROM entities WHERE id=?1", params![id], |r| r.get(0)).unwrap_or_default();
        Some(Created { id, updated_at, note_id, notes, relations: made, shared, waiting, not_applied })
    })();
    match done {
        Some(c) if db.execute_batch("COMMIT").is_ok() => Ok(c),
        _ => {
            let _ = db.execute_batch("ROLLBACK");
            Err("The entity could not be saved".into())
        }
    }
}

/// The id of the existing entity a name, alias or id points to (for the lore check)
pub(crate) fn resolve_name(existing: &[dupes::Existing], to: &str) -> Option<i64> {
    resolve(existing, to)
}

/// The names a draft's relations point at (`to`), whether they are written as objects or as plain strings
pub(crate) fn relations_list(payload: &Map<String, Value>) -> Vec<String> {
    payload.get("relations").and_then(Value::as_array).map(|a| a.iter().filter_map(|r| match r {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("to").and_then(Value::as_str).map(str::to_string),
        _ => None,
    }).collect()).unwrap_or_default()
}

/// The likely duplicates of an entity draft, from the world AND this project's other pending create drafts (`exclude` = the draft's own id):
/// `[{id, name, kind, how, score}]` for an existing entity, `[{change_id, ...}]` for another draft. `how`: exact, alias, normalised, translit, similar.
pub(crate) fn dupes(db: &Connection, wid: i64, pid: i64, payload: &Map<String, Value>, exclude: i64) -> Vec<Value> {
    let name = payload.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if name.is_empty() {
        return vec![];
    }
    let mut items = dupes::existing_of(db, wid);
    // other pending drafts are indexed with a negative id (minus the change id)
    if let Ok(mut st) = db.prepare("SELECT id, payload_json FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND kind='entity' AND action='create' AND status='draft' AND id<>?3") {
        let rows: Vec<(i64, String)> = st.query_map(params![pid, wid, exclude], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default();
        for (cid, blob) in rows {
            let Ok(p) = serde_json::from_str::<Value>(&blob) else { continue };
            let n = p.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
            if n.is_empty() {
                continue;
            }
            let kind = p.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
            items.push(dupes::Existing { id: -cid, norm: dupes::norm_name(&n), name: n, kind, aliases: list_of(p.get("aliases"), MAX_ALIASES, MAX_ALIAS_LEN) });
        }
    }
    let prop = proposal::Proposal { name: name.clone(), kind: payload.get("kind").and_then(Value::as_str).unwrap_or("").to_string(), aliases: list_of(payload.get("aliases"), MAX_ALIASES, MAX_ALIAS_LEN), ..Default::default() };
    dupes::Index::new(items).find(&prop, dupes::SIMILAR_DEFAULT).into_iter().map(|h| {
        if h.id < 0 { json!({"change_id": -h.id, "name": h.name, "kind": h.kind, "how": h.how, "score": h.score}) } else { json!({"id": h.id, "name": h.name, "kind": h.kind, "how": h.how, "score": h.score}) }
    }).collect()
}

/// True when a duplicate is certain (the same name, an alias or the same name once normalised), not just a near name
pub(crate) fn sure_duplicate(hits: &[Value]) -> Option<&Value> {
    hits.iter().find(|h| matches!(h["how"].as_str(), Some("exact" | "alias" | "normalised")))
}

/// The entity's fields as an update draft reads and writes them (also what an undo compares with)
pub(crate) fn entity_now(db: &Connection, wid: i64, id: i64) -> Value {
    db.query_row(
        "SELECT name, COALESCE(summary,''), COALESCE(body,''), COALESCE(subtype,''), COALESCE(tags,''), COALESCE(folder,''), COALESCE(visible_to_players,1), COALESCE(aliases,''), COALESCE(custom_fields_json,'{}'), COALESCE(template_id,0) FROM entities WHERE id=?1 AND world_id=?2",
        params![id, wid],
        |r| Ok(json!({"name":r.get::<_,String>(0)?,"summary":r.get::<_,String>(1)?,"body":r.get::<_,String>(2)?,"subtype":r.get::<_,String>(3)?,"tags":r.get::<_,String>(4)?,"folder":r.get::<_,String>(5)?,"visible_to_players":r.get::<_,i64>(6)?!=0,"aliases":r.get::<_,String>(7)?,"custom_fields_json":r.get::<_,String>(8)?,"template_id":r.get::<_,i64>(9)?})),
    ).optional().ok().flatten().unwrap_or(Value::Null)
}

/// `updated_at` of a row of `table` ("quests" / "facts" / "entities"), as text
pub(crate) fn stamp(db: &Connection, table: &str, id: i64) -> String {
    let t = if ["quests", "facts", "entities"].contains(&table) { table } else { return String::new() };
    db.query_row(&format!("SELECT COALESCE(updated_at,'') FROM {t} WHERE id=?1"), params![id], |r| r.get::<_, String>(0)).unwrap_or_default()
}

/// Why a created entity cannot be removed by an undo (empty: it can). `applied` is what Apply recorded: its `updated_at`, its note and its relations.
pub(crate) fn undo_blockers(db: &Connection, id: i64, applied: &Value) -> Vec<String> {
    let mut why = Vec::new();
    let now = db.query_row("SELECT COALESCE(updated_at,''), COALESCE(created_at,'') FROM entities WHERE id=?1", params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional().ok().flatten();
    let Some((updated, created)) = now else { return vec!["the entity is already gone".into()] };
    let stamp = applied.get("updated_at").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string).unwrap_or(created);
    if updated != stamp {
        why.push("it was edited after it was applied".into());
    }
    let revs: i64 = db.query_row("SELECT COUNT(*) FROM entity_revisions WHERE entity_id=?1", params![id], |r| r.get(0)).unwrap_or(0);
    if revs > 1 {
        why.push("it has more than the one revision Apply made".into());
    }
    // `note_id` is what drafts applied before `note_ids` existed recorded
    let mut ours_notes: Vec<i64> = applied.get("note_ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    ours_notes.extend(applied.get("note_id").and_then(Value::as_i64));
    let notes: Vec<(i64, String, bool)> = db.prepare("SELECT id, content, COALESCE(visible_to_players,0) FROM entity_notes WHERE entity_id=?1").and_then(|mut s| s.query_map(params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0))).map(|it| it.flatten().collect())).unwrap_or_default();
    if notes.iter().any(|n| !ours_notes.contains(&n.0)) {
        why.push("a note was added to it".into());
    }
    if notes.iter().any(|(nid, text, shown)| ours_notes.contains(nid) && (*shown || applied.get("note_texts").and_then(|t| t.get(nid.to_string())).and_then(Value::as_str).is_some_and(|was| was != text))) {
        why.push("its note was changed".into());
    }
    let ours: Vec<i64> = applied.get("relations").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    let rels: Vec<i64> = db.prepare("SELECT id FROM entity_relations WHERE source_id=?1 OR target_id=?1").and_then(|mut s| s.query_map(params![id], |r| r.get(0)).map(|it| it.flatten().collect())).unwrap_or_default();
    if rels.iter().any(|r| !ours.contains(r)) {
        why.push("it was connected to other entities".into());
    }
    if db.query_row("SELECT 1 FROM entity_links WHERE source_id=?1 OR target_id=?1", params![id], |_| Ok(())).is_ok() {
        why.push("other pages link to it".into());
    }
    why
}

/// Delete an untouched created entity with its Workbench note and relations (call `undo_blockers` first)
pub(crate) fn delete_created(db: &Connection, wid: i64, id: i64) -> bool {
    if db.execute_batch("BEGIN IMMEDIATE").is_err() {
        return false;
    }
    let ok = (|| -> Option<()> {
        db.execute("DELETE FROM entity_notes WHERE entity_id=?1", params![id]).ok()?;
        db.execute("DELETE FROM entity_relations WHERE source_id=?1 OR target_id=?1", params![id]).ok()?;
        db.execute("DELETE FROM entities WHERE id=?1 AND world_id=?2", params![id, wid]).ok()?;
        Some(())
    })();
    if ok.is_some() && db.execute_batch("COMMIT").is_ok() { true } else { let _ = db.execute_batch("ROLLBACK"); false }
}

/// The aliases / tags an update draft adds to an entity's text list (united, case-insensitively), or replaces them when the draft says `replace_lists`.
pub(crate) fn united(current: &str, given: &[String], replace: bool, max_chars: usize) -> String {
    if replace { di_apply::union("", given, max_chars) } else { di_apply::union(current, given, max_chars) }
}

/// The first existing entity row of an id, for the apply of an update (name, aliases, tags as stored)
pub(crate) fn lists_of(db: &Connection, wid: i64, id: i64) -> (String, String) {
    db.query_row("SELECT COALESCE(tags,''), COALESCE(aliases,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten().unwrap_or_default()
}

// ── the chat's `nd-draft` block (WB-12) ─────────────────────────────────────────────────────────────────────────────────

/// At most this many entities from one answer, and this many `nd-draft` blocks per answer
pub(crate) const MAX_CHAT_DRAFTS: usize = 8;
pub(crate) const MAX_DRAFT_BLOCKS: usize = 3;

/// The entity objects of a block: one object, an array, or an object holding `items` / `entities` / `drafts` (any lenient JSON).
pub(crate) fn items_of(body: &str) -> Vec<Map<String, Value>> {
    let parsed = super::ask::parse_lenient(body).or_else(|| crate::ai_stats::answer::parse_lenient_with(body, &|v| v.get("name").is_some() || v.get("items").is_some() || v.get("entities").is_some()).map(|p| p.value));
    let Some(v) = parsed else { return vec![] };
    let list: Vec<Value> = match v {
        Value::Array(a) => a,
        Value::Object(o) => {
            let inner = ["items", "entities", "drafts"].iter().find_map(|k| o.get(*k).and_then(Value::as_array).cloned());
            match inner { Some(a) => a, None => vec![Value::Object(o)] }
        }
        _ => vec![],
    };
    list.into_iter().filter_map(|x| match x { Value::Object(mut o) => { drop_self_report(&mut o); Some(o) } _ => None }).collect()
}

/// A model's report on its own work is not part of the entity it wrote (`paste::strip_self_report`)
pub(crate) fn drop_self_report(item: &mut Map<String, Value>) {
    for key in ["body", "secrets"] {
        let Some(text) = item.get(key).and_then(Value::as_str) else { continue };
        let clean = super::paste::strip_self_report(text);
        if clean != text {
            if clean.is_empty() { item.remove(key); } else { item.insert(key.into(), json!(clean)); }
        }
    }
}

fn chip_text(s: &str) -> String {
    nd_render::plain::clip(s.replace(['|', ']', '[', '\n'], " ").trim(), 80).to_string()
}

/// A short stable tag for an operation id, so choosing another take of the same turn stages its own draft
fn tag_of(map: &Map<String, Value>) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(map).unwrap_or_default().hash(&mut h);
    format!("{:x}", h.finish() & 0xffff_ffff)
}

/// Stage the entities of one `nd-draft` block as drafts of this project (never applied): the lines that replace the block, one per entity.
/// `[[draft:CID|Name|kind|flag]]` (flag `dup` for a certain duplicate, `upd` for an update of an existing entity, else empty) or `[draft not staged: why]`.
pub(crate) fn stage_block(db: &Connection, wid: i64, pid: i64, tid: i64, block: usize, body: &str, room: usize) -> Vec<String> {
    stage_block_as(db, wid, pid, &format!("chat-{tid}"), block, body, room)
}

/// [`stage_block`] with its own operation-id prefix: a take the GM staged by hand (`take-{tid}`) is not discarded when the turn is regenerated.
pub(crate) fn stage_block_as(db: &Connection, wid: i64, pid: i64, prefix: &str, block: usize, body: &str, room: usize) -> Vec<String> {
    let items = items_of(body);
    if items.is_empty() {
        return vec!["[draft not staged: the block holds no entity (it must be a JSON object or a list of objects with a name)]".into()];
    }
    let mut lines = Vec::new();
    for (k, mut item) in items.into_iter().enumerate() {
        if k >= room {
            lines.push(format!("[draft not staged: at most {MAX_CHAT_DRAFTS} entities per answer]"));
            break;
        }
        let update = item.remove("update").or_else(|| item.remove("entity_id")).or_else(|| item.remove("id")).and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).filter(|n| *n > 0);
        let name = item.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if name.is_empty() && update.is_none() {
            lines.push("[draft not staged: an entity needs a name]".into());
            continue;
        }
        let exists = update.map(|id| db.query_row("SELECT name, kind FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).ok());
        if let Some(None) = exists {
            lines.push(format!("[draft not staged: entity {} is not in this world]", update.unwrap_or(0)));
            continue;
        }
        let (existing_name, existing_kind) = exists.flatten().unwrap_or_default();
        let op = format!("{prefix}-{block}-{k}-{}", tag_of(&item));
        let shown = if name.is_empty() { existing_name.clone() } else { name.clone() };
        let input = json!({"kind": "entity", "action": if update.is_some() { "update" } else { "create" }, "ref": update.map(|n| n.to_string()).unwrap_or_default(),
            "title": if update.is_some() { format!("Update {existing_name}") } else { format!("Create {shown}") }, "operation_id": op, "payload": Value::Object(item), "keep_hidden": true});
        match super::stage_change_in(db, wid, pid, &input) {
            Ok(_) => {
                let row: Option<(i64, String, String)> = db.query_row("SELECT id, COALESCE(payload_json,'{}'), COALESCE(checks_json,'') FROM ai_project_changes WHERE project_id=?1 AND world_id=?2 AND operation_id=?3", params![pid, wid, op], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok();
                match row {
                    Some((cid, payload, checks)) => {
                        let p: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
                        let c: Value = serde_json::from_str(&checks).unwrap_or(Value::Null);
                        let flag = if update.is_some() { "upd" } else if c["dupes"].as_array().is_some_and(|h| sure_duplicate(h).is_some()) { "dup" } else { "" };
                        lines.push(format!("[[draft:{cid}|{}|{}|{flag}]]", chip_text(&shown), chip_text(p["kind"].as_str().filter(|k| !k.is_empty()).unwrap_or(&existing_kind))));
                    }
                    None => lines.push("[draft not staged: it could not be saved]".into()),
                }
            }
            Err((_, why)) => lines.push(format!("[draft not staged: {}]", chip_text(&why))),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE ai_projects (id INTEGER PRIMARY KEY, world_id INTEGER, name TEXT, instructions_json TEXT DEFAULT '{}'); CREATE TABLE worlds (id INTEGER PRIMARY KEY, name TEXT DEFAULT '', custom_kinds_json TEXT DEFAULT '[]');
            INSERT INTO worlds (id) VALUES (1); INSERT INTO ai_projects (id, world_id, name) VALUES (11, 1, 'P');").unwrap();
        db
    }

    #[test]
    fn dupes_find_exact_alias_translit() {
        let d = db();
        d.execute_batch("CREATE TABLE entities (id INTEGER PRIMARY KEY, world_id INTEGER, name TEXT, kind TEXT, aliases TEXT);
            CREATE TABLE ai_project_changes (id INTEGER PRIMARY KEY, world_id INTEGER, project_id INTEGER, kind TEXT, action TEXT, status TEXT, payload_json TEXT);
            INSERT INTO entities VALUES (1, 1, 'Ivan Petrov', 'character', 'The Fox');
            INSERT INTO entities VALUES (2, 1, 'Iron Guild', 'organization', '');
            INSERT INTO ai_project_changes VALUES (7, 1, 11, 'entity', 'create', 'draft', '{\"name\":\"Mara Voss\",\"kind\":\"character\"}');").unwrap();
        let hit = |name: &str, kind: &str| dupes(&d, 1, 11, &raw(json!({"name": name, "kind": kind})), 0);
        assert_eq!(hit("ivan petrov", "character")[0]["how"], json!("exact"));
        assert_eq!(hit("the fox", "character")[0]["how"], json!("alias"));
        let tr = hit("Иван Петров", "character");
        assert!(!tr.is_empty() && tr[0]["id"] == json!(1), "Cyrillic spelling of the same name is a hint: {tr:?}");
        let pending = hit("Mara Voss", "character");
        assert_eq!(pending[0]["change_id"], json!(7), "another pending draft counts");
        assert!(hit("Completely New Name", "character").is_empty());
        assert!(dupes(&d, 1, 11, &raw(json!({"name": "Mara Voss", "kind": "character"})), 7).is_empty(), "a draft is not its own duplicate");
        assert!(sure_duplicate(&hit("ivan petrov", "character")).is_some());
    }

    #[test]
    fn tags_as_array_or_text() {
        let d = db();
        let (a, _) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "tags": ["Harbor", "harbor", "thief"]})), true);
        assert_eq!(a["tags"], json!(["Harbor", "thief"]));
        let (b, _) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "tags": "harbor, thief; #spy"})), true);
        assert_eq!(b["tags"], json!(["harbor", "thief", "spy"]));
        let many: Vec<String> = (0..20).map(|i| format!("t{i}")).collect();
        let (c, checks) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "tags": many})), true);
        assert_eq!(c["tags"].as_array().unwrap().len(), MAX_TAGS);
        assert!(checks["warnings"][0].as_str().unwrap().contains("first 12 tags"));
    }

    #[test]
    fn string_booleans_are_suggestions_only() {
        let d = db();
        let (p, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "visible_to_players": "false"})), true);
        assert!(p.get("visible_to_players").is_none());
        assert_eq!(c["visibility_suggested"], json!(false));
        let (p, _) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "visible_to_players": true})), true);
        assert_eq!(p["visible_to_players"], json!(true));
        let (_, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "visible_to_players": "да"})), true);
        assert_eq!(c["visibility_suggested"], json!(true));
    }

    #[test]
    fn missing_kind_uses_the_default_and_warns() {
        let d = db();
        let (p, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A"})), true);
        assert_eq!(p["kind"], json!("character"), "never silently a location");
        assert!(c["warnings"][0].as_str().unwrap().contains("named no kind"));
        d.execute("UPDATE ai_projects SET instructions_json='{\"default_kind\":\"location\"}' WHERE id=11", []).unwrap();
        assert_eq!(default_kind(&d, 1, 11), "location");
    }

    #[test]
    fn unknown_subtype_dropped_with_warning() {
        let d = db();
        let (p, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "subtype": "Definitely Not A Subtype"})), true);
        assert!(p.get("subtype").is_none());
        assert!(c["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("Subtype")), "{c}");
        let first = nd_render::app::data()["subtypes"]["character"][0].as_str().unwrap().to_string();
        let (p, _) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "subtype": first.to_uppercase()})), true);
        assert_eq!(p["subtype"], json!(first));
    }

    #[test]
    fn secrets_become_a_closed_gmonly_block() {
        let d = db();
        let (p, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "body": "Public text.", "secrets": "Sells maps to the guild."})), true);
        assert_eq!(p["body"], json!("Public text.\n\n[gmonly]\nSells maps to the guild.\n[/gmonly]"));
        assert_eq!(c["warnings"].as_array().unwrap().len(), 0);
        let (_, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "body": "Text [gmonly] never closed"})), true);
        assert!(c["warnings"][0].as_str().unwrap().contains("never closes"));
    }

    #[test]
    fn russian_text_kept_and_unknown_keys_reported() {
        let d = db();
        let (p, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "Иван Петров", "kind": "character", "summary": "Портовый вор", "tags": "вор, порт", "mood": "grim"})), true);
        assert_eq!(p["name"], json!("Иван Петров"));
        assert_eq!(p["tags"], json!(["вор", "порт"]));
        assert!(c["warnings"][0].as_str().unwrap().contains("“mood”"));
    }

    #[test]
    fn relations_in_any_shape_and_names_cut() {
        let d = db();
        let (p, _) = normalize_entity(&d, 1, 11, &raw(json!({"name": "A", "kind": "character", "relations": ["Bob (ally)", {"to": "Iron Guild", "type": "member of"}]})), true);
        assert_eq!(p["relations"], json!([{"to": "Bob", "type": "ally"}, {"to": "Iron Guild", "type": "member of"}]));
        let (_, c) = normalize_entity(&d, 1, 11, &raw(json!({"name": "x".repeat(200), "kind": "character"})), true);
        assert!(c["warnings"][0].as_str().unwrap().contains("cut"));
    }

    #[test]
    fn a_new_text_never_drops_what_was_hidden() {
        let old = "Open text.\n\n[gmonly]\nHe sells names.\n[/gmonly]\n\n[for=3]The key is here.[/for] [reveal=2030-01-01]The king is dead.[/reveal]";
        let (new, kept, told) = keep_hidden(old, "A shorter text.");
        assert!(kept && !told && new.starts_with("A shorter text.\n\n[gmonly]") && new.contains("[for=3]The key is here.[/for]") && new.contains("[reveal=2030-01-01]"), "{new}");
        // what the new text still hides is not added twice
        let same = format!("Rewritten.\n\n{}", &old[12..]);
        assert_eq!(keep_hidden(old, &same), (same.clone(), false, false));
        // a secret told openly is kept hidden too, and reported
        let (new, kept, told) = keep_hidden("x\n[gmonly]He sells names.[/gmonly]", "Everyone knows he sells names.");
        assert!(kept && told && new.ends_with("[gmonly]He sells names.[/gmonly]"), "{new}");
    }

    #[test]
    fn items_of_reads_an_object_a_list_and_a_wrapped_list() {
        assert_eq!(items_of(r#"{"name":"A","kind":"character"}"#).len(), 1);
        assert_eq!(items_of(r#"[{"name":"A"},{"name":"B"}]"#).len(), 2);
        assert_eq!(items_of(r#"{"entities":[{"name":"A"},{"name":"B"},{"name":"C"}]}"#).len(), 3);
        // a trailing comma and a cut-off tail are repaired
        assert_eq!(items_of("{\"name\":\"A\",\"tags\":[\"x\",],}").len(), 1);
        assert!(items_of("no json here").is_empty());
    }
}
