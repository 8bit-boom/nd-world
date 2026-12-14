//! Where an entity's statistics live and how the AI's draft is written there (plan D5).
//!
//! Three targets, in this order: the entity's field template (what the combat tracker reads), the
//! `## Attributes` block (what the item card, the table columns and the bundled N&D data use), and a plain
//! `## Stats` section. A re-run replaces only its own section: text outside it is never touched. An
//! HTML-comment marker is not an option — raw HTML in a body is shown, not hidden (`nd-render/md.rs`).

use crate::entity_fields::{template_fields, Field};
use rusqlite::{params, Connection};
use serde_json::{Map, Value};

/// The longest value we will store for one field, matching what the entity editor accepts.
const MAX_VALUE: usize = 4000;
/// A repeatable list longer than this is almost certainly the model looping; keep the head and warn.
const MAX_LIST_ITEMS: usize = 30;

#[derive(Debug, Clone)]
pub enum Mode {
    /// Fill the field template's ids. The combat tracker reads health / armor / speed from here.
    Fields { template_id: i64, fields: Vec<Field> },
    /// Rewrite the body's `## Attributes` block.
    Attributes,
    /// Write a `## Stats` section.
    Section,
}

#[derive(Debug, Clone)]
pub struct Target {
    pub mode: Mode,
    /// The heading this target owns (`"Stats"` / `"Attributes"`), empty for a template.
    pub heading: &'static str,
    /// A template target also keeps the tactics / loot the fields cannot hold in a `## Stats` section.
    pub section_names: &'static [&'static str],
}

impl Target {
    pub fn template_id(&self) -> Option<i64> {
        match &self.mode {
            Mode::Fields { template_id, .. } => Some(*template_id),
            _ => None,
        }
    }

    /// Human words for the dialog and the run row.
    pub fn describe(&self) -> String {
        match &self.mode {
            Mode::Fields { fields, .. } => format!("field template ({} fields)", fields.len()),
            Mode::Attributes => "## Attributes block".into(),
            Mode::Section => "## Stats section".into(),
        }
    }
}

/// Is this template usable for this world: it exists and is built-in or the world's own.
fn template_usable(db: &Connection, wid: i64, template_id: i64) -> bool {
    template_id > 0
        && db
            .query_row("SELECT 1 FROM entity_templates WHERE id=?1 AND (world_id IS NULL OR world_id=?2)", params![template_id, wid], |_| Ok(()))
            .is_ok()
}

/// Pick the target for one entity row (it needs `kind`, `body`, `template_id`).
///
/// A template is never attached unless `use_template` asks for it, so writing stats cannot silently change
/// which fields the entity editor shows.
pub fn target_for(db: &Connection, wid: i64, entity: &Map<String, Value>, use_template: Option<i64>) -> Target {
    if let Some(tid) = use_template {
        if template_usable(db, wid, tid) {
            let fields = template_fields(db, tid);
            if !fields.is_empty() {
                return Target { mode: Mode::Fields { template_id: tid, fields }, heading: "Stats", section_names: &["Stats", "Stat block", "Statistics"] };
            }
        }
    }
    let current = entity.get("template_id").and_then(Value::as_i64).unwrap_or(0);
    if template_usable(db, wid, current) {
        let fields = template_fields(db, current);
        if !fields.is_empty() {
            return Target { mode: Mode::Fields { template_id: current, fields }, heading: "Stats", section_names: &["Stats", "Stat block", "Statistics"] };
        }
    }
    let kind = entity.get("kind").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let body = entity.get("body").and_then(Value::as_str).unwrap_or("");
    if kind == "item" || kind == "feat" || find_section(body, &["Attributes"]).is_some() {
        return Target { mode: Mode::Attributes, heading: "Attributes", section_names: &["Attributes"] };
    }
    Target { mode: Mode::Section, heading: "Stats", section_names: &["Stats", "Stat block", "Statistics"] }
}

/// `#`/`##`/… level of a line, when it is a heading. Leading spaces up to three are allowed, as CommonMark.
fn heading_level(t: &str) -> Option<usize> {
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &t[hashes..];
    (rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t')).then_some(hashes)
}

fn title_of(t: &str) -> String {
    match heading_level(t) {
        Some(n) => t[n..].trim().to_lowercase(),
        None => String::new(),
    }
}

/// The byte range of the first `## <name>` section, from its heading to the next `#` or `##` heading, or
/// the end of the body. `###` subsections stay inside. A heading inside a fenced block is not a section,
/// and a fence that opens inside one ends it (we never rewrite code we did not write).
pub fn find_section(body: &str, names: &[&str]) -> Option<std::ops::Range<usize>> {
    let wanted: Vec<String> = names.iter().map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty()).collect();
    let mut pos = 0usize;
    let mut fence = 0usize;
    let mut start: Option<usize> = None;
    for line in body.split_inclusive('\n') {
        let t = line.trim_end_matches(['\r', '\n']).trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            if fence == 0 {
                fence = 3;
                if let Some(s) = start {
                    return Some(s..pos);
                }
            } else {
                fence = 0;
            }
            pos += line.len();
            continue;
        }
        if fence == 0 && heading_level(t).is_some() {
            let level = heading_level(t).unwrap_or(0);
            if start.is_none() {
                if level == 2 && wanted.iter().any(|w| *w == title_of(t)) {
                    start = Some(pos);
                }
            } else if level <= 2 {
                return Some(start.unwrap()..pos);
            }
        }
        pos += line.len();
    }
    start.map(|s| s..body.len())
}

/// Replace the section, or add it at the end when it is missing. `inner` is the body without its heading.
pub fn replace_section(body: &str, names: &[&str], heading: &str, inner: &str) -> String {
    let had_newline_at_end = body.ends_with('\n');
    let block = if inner.trim().is_empty() { format!("## {heading}") } else { format!("## {heading}\n\n{}", inner.trim_end()) };
    let before = body[..find_section(body, names).map(|r| r.start).unwrap_or(body.len())].trim_end();
    let after = match find_section(body, names) {
        Some(r) => body[r.end..].trim_start_matches(['\r', '\n']),
        None => "",
    };
    let mut out = String::new();
    if !before.is_empty() {
        out.push_str(before);
        out.push_str("\n\n");
    }
    out.push_str(&block);
    if after.is_empty() {
        out.push('\n');
    } else {
        out.push_str("\n\n");
        out.push_str(after);
        if had_newline_at_end && !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// Take a section out of a body completely (the AI is shown its own current stats separately, as the thing to
/// replace, so reading them twice would only waste the window). Text around it is kept.
pub fn remove_section(body: &str, names: &[&str]) -> String {
    match find_section(body, names) {
        None => body.to_string(),
        Some(r) => {
            let before = body[..r.start].trim_end();
            let after = body[r.end..].trim_start_matches(['\r', '\n']);
            match (before.is_empty(), after.is_empty()) {
                (true, true) => String::new(),
                (true, false) => after.to_string(),
                (false, true) => format!("{before}\n"),
                (false, false) => format!("{before}\n\n{after}"),
            }
        }
    }
}

/// Does this entity already have statistics somewhere the AI could reuse or replace.
pub fn has_stats(db: &Connection, entity: &Map<String, Value>) -> bool {
    let body = entity.get("body").and_then(Value::as_str).unwrap_or("");
    if find_section(body, &["Attributes", "Stats", "Stat block", "Statistics"]).is_some() {
        return true;
    }
    let tpl = entity.get("template_id").and_then(Value::as_i64).unwrap_or(0);
    let values: Map<String, Value> = entity
        .get("custom_fields_json")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    if tpl <= 0 || values.is_empty() {
        return false;
    }
    template_fields(db, tpl).iter().any(|f| !field_value_is_empty(f, values.get(&f.id).unwrap_or(&Value::Null)))
}

fn field_value_is_empty(f: &Field, v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty() || a.iter().all(|it| it.as_object().map(|o| o.values().all(|x| field_value_is_empty(f, x))).unwrap_or(false)),
        _ => false,
    }
}

/// The Markdown of one stats block: `* **Key**: value` lines, `### Title` subsections, and the GM-only
/// note about invented values last. Built from structured data, so the format never depends on what the
/// model happened to write.
pub fn section_md(lines: &[(String, String)], sections: &[(String, String)], ai_notes: Option<&str>) -> String {
    let mut out = String::new();
    for (key, value) in lines {
        let k = key.replace('*', r"\*").replace('\n', " ").trim().to_string();
        let v = value.replace('\n', " ").trim().to_string();
        if k.is_empty() || v.is_empty() {
            continue;
        }
        out.push_str(&format!("* **{k}**: {v}\n"));
    }
    for (title, markdown) in sections {
        let t = title.trim();
        let m = markdown.trim();
        if t.is_empty() || m.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("### {t}\n\n{m}\n"));
    }
    if let Some(note) = ai_notes.map(str::trim).filter(|n| !n.is_empty()) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("[gmonly]{note}[/gmonly]\n"));
    }
    out.trim_end().to_string()
}

/// Merge what the model proposed into the stored values, keeping only the template's own ids.
/// A select that is not one of its options keeps the current value; the GM sees a warning, never a silent change.
pub fn merge_fields(fields: &[Field], current: &Map<String, Value>, proposed: &Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
    let mut out = current.clone();
    let mut warnings = Vec::new();
    for f in fields {
        let Some(raw) = proposed.get(&f.id) else { continue };
        match f.ftype.as_str() {
            "number" => match number_text(raw) {
                Some(v) => {
                    out.insert(f.id.clone(), Value::String(v));
                }
                None => warnings.push(format!("{}: expected a number, got \"{}\" — kept the old value", f.label, flatten(raw))),
            },
            "select" => {
                let v = flatten(raw);
                if f.options.iter().any(|o| o.eq_ignore_ascii_case(&v)) {
                    out.insert(f.id.clone(), Value::String(v));
                } else if v.is_empty() {
                    out.insert(f.id.clone(), Value::String(String::new()));
                } else {
                    warnings.push(format!("{}: \"{}\" is not one of {} — kept the old value", f.label, v, f.options.join(" / ")));
                }
            }
            "list" => {
                let (items, warn) = merge_list(f, raw);
                if let Some(w) = warn {
                    warnings.push(format!("{}: {w}", f.label));
                }
                out.insert(f.id.clone(), items);
            }
            _ => {
                let v = flatten(raw);
                out.insert(f.id.clone(), Value::String(v.chars().take(MAX_VALUE).collect()));
            }
        }
    }
    for key in proposed.keys() {
        if !fields.iter().any(|f| f.id == *key) {
            warnings.push(format!("\"{key}\" is not a field of this template — dropped"));
        }
    }
    (out, warnings)
}

fn number_text(v: &Value) -> Option<String> {
    match v {
        Value::Number(n) => Some(if let Some(i) = n.as_i64() { i.to_string() } else { n.to_string() }),
        Value::String(s) => {
            let t = s.trim();
            if !t.is_empty() && t.parse::<f64>().is_ok() {
                Some(t.to_string())
            } else {
                None
            }
        }
        _ => None,
    }
}

fn flatten(v: &Value) -> String {
    match v {
        Value::String(s) => s.replace('\n', " ").trim().to_string(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => (if *b { "yes" } else { "no" }).to_string(),
        Value::Null => String::new(),
        other => other.to_string().replace('\n', " "),
    }
}

/// A list value: objects holding only the sub-field ids, at most `MAX_LIST_ITEMS`, each with something said.
fn merge_list(f: &Field, raw: &Value) -> (Value, Option<String>) {
    let mut warn = None;
    let items: Vec<&Value> = match raw {
        Value::Array(a) => a.iter().collect(),
        Value::String(s) if !s.trim().is_empty() => {
            warn = Some("its items were written as one text, kept as a single entry".to_string());
            vec![raw]
        }
        _ => Vec::new(),
    };
    let mut out: Vec<Value> = Vec::new();
    for it in items {
        if out.len() >= MAX_LIST_ITEMS {
            warn = Some(format!("only the first {MAX_LIST_ITEMS} items were kept"));
            break;
        }
        match it {
            Value::Object(o) => {
                let mut row = Map::new();
                for sub in &f.item_fields {
                    let v = flatten(o.get(&sub.id).unwrap_or(&Value::Null));
                    if !v.is_empty() {
                        row.insert(sub.id.clone(), Value::String(v.chars().take(MAX_VALUE).collect()));
                    }
                }
                if !row.is_empty() {
                    out.push(Value::Object(row));
                }
            }
            other => {
                let v = flatten(other);
                if !v.is_empty() {
                    let mut row = Map::new();
                    let first = f.item_fields.first().map(|s| s.id.clone()).unwrap_or_else(|| "value".into());
                    row.insert(first, Value::String(v.chars().take(MAX_VALUE).collect()));
                    out.push(Value::Object(row));
                }
            }
        }
    }
    (Value::Array(out), warn)
}

#[derive(Debug, Clone)]
pub struct Built {
    pub body: String,
    pub custom_fields: Map<String, Value>,
    pub template_id: Option<i64>,
    /// The stats text alone, for the diff and the dialog table.
    pub section_md: String,
    pub warnings: Vec<String>,
}

/// Turn one draft (plan D6) into the values and the body text to stage.
pub fn build(target: &Target, entity: &Map<String, Value>, draft: &Value) -> Built {
    let body_now = entity.get("body").and_then(Value::as_str).unwrap_or("").to_string();
    let current: Map<String, Value> = entity
        .get("custom_fields_json")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let notes = draft.get("ai_notes").and_then(Value::as_str);
    let lines: Vec<(String, String)> = draft
        .get("lines")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|l| Some((l.get("key").and_then(Value::as_str)?.to_string(), l.get("value").and_then(Value::as_str)?.to_string()))).collect())
        .unwrap_or_default();
    let sections: Vec<(String, String)> = draft
        .get("sections")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| Some((s.get("title").and_then(Value::as_str)?.to_string(), s.get("markdown").and_then(Value::as_str)?.to_string()))).collect())
        .unwrap_or_default();
    let proposed: Map<String, Value> = draft.get("fields").and_then(Value::as_object).cloned().unwrap_or_default();

    match &target.mode {
        Mode::Fields { template_id, fields } => {
            let (merged, warnings) = merge_fields(fields, &current, &proposed);
            // what the fields cannot hold still goes in the body, but only when the model had something to say
            let text = section_md(&lines, &sections, notes);
            let body = if text.is_empty() { body_now.clone() } else { replace_section(&body_now, target.section_names, "Stats", &text) };
            Built { body, custom_fields: merged, template_id: Some(*template_id), section_md: text, warnings }
        }
        Mode::Attributes => {
            let text = section_md(&lines, &sections, notes);
            let body = replace_section(&body_now, &["Attributes"], "Attributes", &text);
            Built { body, custom_fields: current, template_id: read_i64(entity, "template_id"), section_md: text, warnings: Vec::new() }
        }
        Mode::Section => {
            let text = section_md(&lines, &sections, notes);
            let body = replace_section(&body_now, &["Stats", "Stat block", "Statistics"], "Stats", &text);
            Built { body, custom_fields: current, template_id: read_i64(entity, "template_id"), section_md: text, warnings: Vec::new() }
        }
    }
}

fn read_i64(entity: &Map<String, Value>, key: &str) -> Option<i64> {
    match entity.get(key) {
        Some(Value::Number(n)) => n.as_i64().filter(|v| *v > 0),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok().filter(|v| *v > 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute("CREATE TABLE entity_templates (id INTEGER PRIMARY KEY, world_id INTEGER, name TEXT, slug TEXT, kind TEXT, description TEXT, is_builtin INTEGER DEFAULT 0, fields_json TEXT)", []).unwrap();
        db.execute("INSERT INTO entity_templates (id, world_id, name, slug, fields_json) VALUES (1, NULL, 'Stat Block', 'stat-block', '[{\"id\":\"health\",\"label\":\"Health / HP\",\"type\":\"number\",\"section\":\"Stat Block\"},{\"id\":\"status\",\"label\":\"Status\",\"type\":\"select\",\"section\":\"Stat Block\",\"options\":[\"Alive\",\"Dead\"]},{\"id\":\"abilities\",\"label\":\"Abilities\",\"type\":\"list\",\"section\":\"Stat Block\",\"item_fields\":[{\"id\":\"name\",\"label\":\"Name\",\"type\":\"text\"},{\"id\":\"effect\",\"label\":\"Effect\",\"type\":\"textarea\"}]}]')", []).unwrap();
        db.execute("INSERT INTO entity_templates (id, world_id, name, slug, fields_json) VALUES (2, 9, 'Other world', 'other', '[]')", []).unwrap();
        db
    }

    fn entity(kind: &str, body: &str, template_id: Value) -> Map<String, Value> {
        json!({"kind": kind, "body": body, "template_id": template_id, "custom_fields_json": "{}"}).as_object().unwrap().clone()
    }

    #[test]
    fn a_stats_section_is_replaced_in_place_and_the_rest_is_untouched() {
        let body = "Intro prose.\n\n## Stats\n* **Health**: 10\n\n## Lore\nSecret stuff.\n";
        let out = replace_section(body, &["Stats", "Stat block", "Statistics"], "Stats", "* **Health**: 18\n* **Armor**: 2");
        assert_eq!(out, "Intro prose.\n\n## Stats\n\n* **Health**: 18\n* **Armor**: 2\n\n## Lore\nSecret stuff.\n", "{out}");
        assert!(out.contains("Intro prose.") && out.contains("Secret stuff."));
        assert_eq!(out.matches("## Stats").count(), 1);
    }

    #[test]
    fn a_missing_section_is_appended() {
        let out = replace_section("Only prose.\n", &["Stats"], "Stats", "* **Health**: 4");
        assert_eq!(out, "Only prose.\n\n## Stats\n\n* **Health**: 4\n", "{out}");
        let empty = replace_section("", &["Stats"], "Stats", "* **Health**: 4");
        assert_eq!(empty, "## Stats\n\n* **Health**: 4\n", "{empty}");
    }

    #[test]
    fn headings_in_code_fences_are_ignored() {
        let body = "Text.\n\n```md\n## Stats\n* **Health**: 99\n```\n\nMore text.\n";
        assert_eq!(find_section(body, &["Stats"]), None);
        assert_eq!(replace_section(body, &["Stats"], "Stats", "* **Health**: 5"), "Text.\n\n```md\n## Stats\n* **Health**: 99\n```\n\nMore text.\n\n## Stats\n\n* **Health**: 5\n");
    }

    #[test]
    fn h3_inside_the_section_stays_inside() {
        let body = "## Stats\n* **Health**: 10\n\n### Attacks\nBite 1d6.\n\n## Lore\nElse.\n";
        let r = find_section(body, &["Stats"]).unwrap();
        assert_eq!(&body[r.clone()], "## Stats\n* **Health**: 10\n\n### Attacks\nBite 1d6.\n\n");
        let out = replace_section(body, &["Stats"], "Stats", "* **Health**: 12\n\n### Attacks\nBite 2d6.");
        assert!(out.contains("### Attacks\nBite 2d6.") && !out.contains("1d6"), "{out}");
        assert!(out.contains("## Lore\nElse."), "{out}");
    }

    #[test]
    fn items_target_attributes_and_creatures_with_a_template_target_fields() {
        let db = db();
        let t = target_for(&db, 1, &entity("item", "A gun.", Value::Null), None);
        assert!(matches!(t.mode, Mode::Attributes));
        let t = target_for(&db, 1, &entity("feat", "Quick hands.", Value::Null), None);
        assert!(matches!(t.mode, Mode::Attributes));
        let t = target_for(&db, 1, &entity("creature", "Big spider.", json!(1)), None);
        assert!(matches!(t.mode, Mode::Fields { template_id: 1, .. }), "{t:?}");
        let t = target_for(&db, 1, &entity("creature", "Big spider.", Value::Null), None);
        assert!(matches!(t.mode, Mode::Section), "{t:?}");
        // a template is asked for, never invented: another world's template does not count
        let t = target_for(&db, 1, &entity("creature", "Big spider.", Value::Null), Some(2));
        assert!(matches!(t.mode, Mode::Section), "{t:?}");
        let t = target_for(&db, 1, &entity("location", "A room with ## Attributes already.\n\n## Attributes\n* **Light**: dim\n", Value::Null), None);
        assert!(matches!(t.mode, Mode::Attributes), "{t:?}");
    }

    #[test]
    fn merge_keeps_only_template_fields_and_checks_selects() {
        let db = db();
        let fields = template_fields(&db, 1);
        let current = json!({"health": "10", "status": "Alive", "notes": "keep me"}).as_object().unwrap().clone();
        let proposed = json!({"health": "18", "status": "Unalive", "abilities": [{"name": "Web", "effect": "restrains"}, {"name": "  "}], "made_up": "x"}).as_object().unwrap().clone();
        let (merged, warnings) = merge_fields(&fields, &current, &proposed);
        assert_eq!(merged["health"], "18");
        assert_eq!(merged["status"], "Alive", "a bad select keeps the old value");
        assert_eq!(merged["notes"], "keep me", "fields the model did not touch survive");
        assert_eq!(merged["abilities"].as_array().unwrap().len(), 1);
        assert_eq!(merged["abilities"][0]["name"], "Web");
        assert!(warnings.iter().any(|w| w.contains("Status")), "{warnings:?}");
        assert!(warnings.iter().any(|w| w.contains("made_up")), "{warnings:?}");
        // a number written as a number is stored the way the editor stores it
        let (m2, w2) = merge_fields(&fields, &current, &json!({"health": 7, "status": "Dead"}).as_object().unwrap().clone());
        assert_eq!(m2["health"], "7");
        assert_eq!(m2["status"], "Dead");
        assert!(w2.is_empty(), "{w2:?}");
    }

    #[test]
    fn an_attributes_block_we_write_is_read_back_by_parse_stats() {
        let db = db();
        let ent = entity("item", "A heavy gun.\n\n## Lore\nStolen from a convoy.\n", Value::Null);
        let t = target_for(&db, 1, &ent, None);
        let draft = json!({"lines": [{"key": "Damage", "value": "2d6+2"}, {"key": "Cost", "value": "4000"}], "sections": []});
        let built = build(&t, &ent, &draft);
        assert!(built.body.contains("## Attributes"), "{}", built.body);
        let rows = nd_render::text::parse_stats(&built.body);
        let got: Vec<(String, String)> = rows.iter().map(|r| (r["key"].as_str().unwrap_or_default().to_string(), r["val"].as_str().unwrap_or_default().to_string())).collect();
        assert!(got.contains(&("Damage".into(), "2d6+2".into())) && got.contains(&("Cost".into(), "4000".into())), "{got:?}");
    }

    #[test]
    fn ai_notes_are_gm_only_and_a_template_target_also_writes_the_leftovers() {
        let db = db();
        let ent = entity("creature", "Big spider.\n\n## Lore\nIts nest.", json!(1));
        let t = target_for(&db, 1, &ent, None);
        let draft = json!({
            "fields": {"health": "18", "abilities": [{"name": "Web shot", "effect": "restrains"}]},
            "sections": [{"title": "Tactics", "markdown": "It holds the door."}],
            "ai_notes": "AI notes: Speed 6 m is invented."
        });
        let built = build(&t, &ent, &draft);
        assert_eq!(built.custom_fields["health"], "18");
        assert!(built.body.contains("### Tactics\n\nIt holds the door."), "{}", built.body);
        assert!(built.body.contains("[gmonly]AI notes: Speed 6 m is invented.[/gmonly]"), "{}", built.body);
        let stripped = nd_perm::gmonly::strip_gm_only(&built.body, None, nd_render::now_minute()).unwrap_or_default();
        assert!(!stripped.contains("AI notes"), "{stripped}");
        assert!(built.body.contains("## Lore\nIts nest."), "the lore section survives: {}", built.body);
    }

    #[test]
    fn a_key_with_an_asterisk_survives_as_text_and_a_huge_value_is_cut() {
        let text = section_md(&[("A * B".into(), "1".repeat(9000))], &[], None);
        assert!(text.contains(r"* **A \* B**: "), "{text}");
        assert!(text.chars().count() < 9100);
        assert_eq!(section_md(&[], &[], None), "");
    }

    #[test]
    fn removing_a_section_leaves_the_rest_alone() {
        let body = "Intro.\n\n## Stats\n* **Health**: 10\n\n## Lore\nSecret.\n";
        assert_eq!(remove_section(body, &["Stats", "Stat block", "Statistics"]), "Intro.\n\n## Lore\nSecret.\n");
        assert_eq!(remove_section("Only prose.\n", &["Stats"]), "Only prose.\n");
        assert_eq!(remove_section("## Stats\n* **Health**: 10\n", &["Stats"]), "");
    }

    #[test]
    fn has_stats_finds_a_section_or_a_filled_field() {
        let db = db();
        assert!(has_stats(&db, &entity("creature", "## Stat block\n* **Health**: 5\n", Value::Null)));
        assert!(!has_stats(&db, &entity("creature", "No numbers here.", Value::Null)));
        let mut e = entity("creature", "No numbers here.", json!(1));
        e.insert("custom_fields_json".into(), json!({"health": ""}).to_string().into());
        assert!(!has_stats(&db, &e), "an empty field is not stats");
        e.insert("custom_fields_json".into(), json!({"health": "12"}).to_string().into());
        assert!(has_stats(&db, &e));
    }
}
