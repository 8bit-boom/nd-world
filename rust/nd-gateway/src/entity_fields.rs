//! Entity field templates and their values, as text for an AI prompt. The Workbench read tools and the
//! entity corpus used to see only name, summary and body, so a stat block kept in custom fields was
//! invisible to the AI (docs/AI_STATS_AND_QUESTIONS_PLAN.md §1.2, B3). Reading is one way: nothing here
//! writes a row.

use rusqlite::{params, Connection};
use serde_json::{Map, Value};

/// The cap of one entity's stat text, so a huge repeatable list cannot push the world's lore out of the window.
const MAX_TEXT: usize = 4000;

#[derive(Debug, Clone)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub ftype: String,
    pub section: String,
    pub options: Vec<String>,
    pub item_fields: Vec<Field>,
}

impl Field {
    /// The value of this field as one line of text, or "" when it is empty. A list becomes indented items.
    pub(crate) fn value_text(&self, v: &Value) -> String {
        match &self.ftype as &str {
            "list" => {
                let items = match v {
                    Value::Array(a) => a.clone(),
                    Value::Object(o) => o.values().cloned().collect(),
                    _ => return String::new(),
                };
                let mut out = Vec::new();
                for it in items {
                    let parts: Vec<String> = if self.item_fields.is_empty() {
                        match &it {
                            Value::Object(o) => o.values().filter_map(scalar_text).collect(),
                            other => scalar_text(other).into_iter().collect(),
                        }
                    } else {
                        self.item_fields.iter().filter_map(|f| sub_text(f, &it)).collect()
                    };
                    let line = parts.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join(" — ");
                    if !line.trim().is_empty() {
                        out.push(format!("- {line}"));
                    }
                }
                out.join("\n")
            }
            _ => scalar_text(v).unwrap_or_default(),
        }
    }
}

fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.trim().to_string()),
        Value::Bool(b) => Some(if *b { "yes".into() } else { "no".into() }),
        Value::Number(n) => Some(if let Some(i) = n.as_i64() { i.to_string() } else { n.to_string() }),
        _ => None,
    }
}

fn sub_text(field: &Field, item: &Value) -> Option<String> {
    let raw = match item {
        Value::Object(o) => o.get(&field.id).cloned().unwrap_or(Value::Null),
        _ => Value::Null,
    };
    scalar_text(&raw)
}

pub(crate) fn parse_fields(blob: &str) -> Vec<Field> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(blob) else { return Vec::new() };
    list.iter()
        .filter_map(|f| {
            let id = f.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            if id.is_empty() {
                return None;
            }
            Some(Field {
                label: f.get("label").and_then(Value::as_str).unwrap_or(&id).to_string(),
                ftype: f.get("type").and_then(Value::as_str).unwrap_or("text").to_string(),
                section: f.get("section").and_then(Value::as_str).unwrap_or_default().to_string(),
                options: f.get("options").and_then(Value::as_array).map(|o| o.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
                item_fields: f.get("item_fields").and_then(Value::as_array).map(|ifs| {
                    ifs.iter()
                        .filter_map(|i| {
                            let sid = i.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            if sid.is_empty() {
                                return None;
                            }
                            Some(Field {
                                label: i.get("label").and_then(Value::as_str).unwrap_or(&sid).to_string(),
                                id: sid,
                                ftype: i.get("type").and_then(Value::as_str).unwrap_or("text").to_string(),
                                section: String::new(),
                                options: Vec::new(),
                                item_fields: Vec::new(),
                            })
                        })
                        .collect()
                }).unwrap_or_default(),
                id,
            })
        })
        .collect()
}

/// The fields of one entity field template (`entity_templates.fields_json`). No template or a broken blob gives none.
pub fn template_fields(db: &Connection, template_id: i64) -> Vec<Field> {
    if template_id <= 0 {
        return Vec::new();
    }
    let blob: String = db
        .query_row("SELECT COALESCE(fields_json,'[]') FROM entity_templates WHERE id=?1", params![template_id], |r| r.get(0))
        .unwrap_or_default();
    parse_fields(&blob)
}

/// The template's name, for the label of the text ("Stat Block"). None when the id is not a template.
pub fn template_name(db: &Connection, template_id: i64) -> Option<String> {
    if template_id <= 0 {
        return None;
    }
    db.query_row("SELECT name FROM entity_templates WHERE id=?1", params![template_id], |r| r.get::<_, String>(0))
        .ok()
        .filter(|n| !n.trim().is_empty())
}

/// "Label: value" lines in template order, empty values left out, lists as `- …` items. Section headings
/// appear only when the template has more than one section.
pub fn fields_text(fields: &[Field], values: &Map<String, Value>) -> String {
    let sections: Vec<String> = {
        let mut s: Vec<String> = fields.iter().map(|f| f.section.clone()).filter(|x| !x.is_empty()).collect();
        s.sort();
        s.dedup();
        s
    };
    let multi = sections.len() > 1;
    let mut out = String::new();
    let mut shown_section = String::new();
    for f in fields {
        let raw = values.get(&f.id).cloned().unwrap_or(Value::Null);
        let text = f.value_text(&raw);
        if text.trim().is_empty() {
            continue;
        }
        if multi && !f.section.is_empty() && f.section != shown_section {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("{}:\n", f.section));
            shown_section = f.section.clone();
        }
        if f.ftype == "list" {
            out.push_str(&format!("{}:\n{}\n", f.label, text));
        } else {
            out.push_str(&format!("{}: {}\n", f.label, text));
        }
        if out.len() >= MAX_TEXT {
            break;
        }
    }
    out.trim().chars().take(MAX_TEXT).collect()
}

/// The Stats tab's values that the template does not already list (an entity needs no template to have them).
fn loose_stats_text(fields: &[Field], values: &Map<String, Value>) -> String {
    let listed = |id: &str| fields.iter().any(|f| f.id == id);
    let mut out = Vec::new();
    for (key, label) in [("health", "Health / HP"), ("armor", "Armor"), ("speed", "Speed / initiative"), ("attackPool", "Attack pool"), ("defensePool", "Defense pool")] {
        if !listed(key) {
            if let Some(v) = values.get(key).and_then(scalar_text) {
                out.push(format!("{label}: {v}"));
            }
        }
    }
    for (key, value_key, heading) in [("abilities", "effect", "Abilities"), ("extra_stats", "value", "")] {
        if listed(key) {
            continue;
        }
        let rows: Vec<String> = values.get(key).and_then(Value::as_array).map(|a| {
            a.iter().filter_map(|r| {
                let parts: Vec<String> = ["name", value_key].iter().filter_map(|k| r.get(*k).and_then(scalar_text)).collect();
                (!parts.is_empty()).then(|| parts.join(if heading.is_empty() { ": " } else { " — " }))
            }).collect()
        }).unwrap_or_default();
        if rows.is_empty() {
            continue;
        }
        if heading.is_empty() {
            out.extend(rows);
        } else {
            out.push(format!("{heading}:"));
            out.extend(rows.into_iter().map(|r| format!("- {r}")));
        }
    }
    out.join("\n")
}

/// The template's fields and the Stats tab's own values, as one text.
fn all_stats_text(fields: &[Field], custom_fields_json: &str) -> String {
    let values = serde_json::from_str::<Value>(custom_fields_json).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
    let text = [fields_text(fields, &values), loose_stats_text(fields, &values)].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
    text.chars().take(MAX_TEXT).collect()
}

/// The stat block of one entity row as text: "" when it has no values.
pub fn entity_fields_text(db: &Connection, template_id: i64, custom_fields_json: &str) -> String {
    all_stats_text(&template_fields(db, template_id), custom_fields_json)
}

/// The template id and stored values of an entity, for callers that only have its id.
pub fn entity_fields_text_by_id(db: &Connection, entity_id: i64) -> String {
    let row: Option<(i64, String)> = db
        .query_row("SELECT COALESCE(template_id,0), COALESCE(custom_fields_json,'{}') FROM entities WHERE id=?1", params![entity_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .ok();
    row.map(|(tpl, vals)| entity_fields_text(db, tpl, &vals)).unwrap_or_default()
}

/// A template read once per id. The entity corpus walks every entity of a world, and a template lookup per
/// entity there would be one query per row.
#[derive(Default)]
pub struct Cache {
    inner: std::collections::HashMap<i64, (Option<String>, Vec<Field>)>,
}

impl Cache {
    pub fn text(&mut self, db: &Connection, template_id: i64, custom_fields_json: &str) -> String {
        if template_id <= 0 {
            return all_stats_text(&[], custom_fields_json);
        }
        let entry = self.inner.entry(template_id).or_insert_with(|| (template_name(db, template_id), template_fields(db, template_id)));
        all_stats_text(&entry.1, custom_fields_json)
    }

    pub fn name(&mut self, db: &Connection, template_id: i64) -> Option<String> {
        if template_id <= 0 {
            return None;
        }
        self.inner.entry(template_id).or_insert_with(|| (template_name(db, template_id), template_fields(db, template_id))).0.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn map(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn stat_block() -> Vec<Field> {
        parse_fields(r#"[{"id":"attackPool","label":"Attack Pool","type":"text","section":"Stat Block","default_value":"1d10"},{"id":"health","label":"Health / HP","type":"number","section":"Stat Block","default_value":"5"},{"id":"speed","label":"Speed","type":"text","section":"Stat Block"},{"id":"abilities","label":"Abilities","type":"list","section":"Stat Block","item_fields":[{"id":"name","label":"Name","type":"text"},{"id":"effect","label":"Effect","type":"textarea"}]}]"#)
    }

    #[test]
    fn a_seed_template_parses_with_its_types_and_list_subfields() {
        let f = stat_block();
        assert_eq!(f.len(), 4);
        assert_eq!(f[0].label, "Attack Pool");
        assert_eq!(f[1].ftype, "number");
        assert_eq!(f[3].item_fields.len(), 2);
    }

    #[test]
    fn values_read_as_labels_and_empty_ones_are_left_out() {
        let t = fields_text(&stat_block(), &map(json!({"health": "18", "attackPool": "", "speed": "30 ft"})));
        assert!(t.contains("Health / HP: 18"), "{t}");
        assert!(t.contains("Speed: 30 ft"), "{t}");
        assert!(!t.contains("Attack Pool"), "{t}");
    }

    #[test]
    fn a_list_becomes_one_line_per_item() {
        let t = fields_text(&stat_block(), &map(json!({"abilities": [{"name": "Shell up", "effect": "+2 armor"}, {"name": "Bite", "effect": "1d6"}, {"name": "  "}]})));
        assert!(t.contains("Abilities:\n- Shell up — +2 armor\n- Bite — 1d6"), "{t}");
        assert!(!t.contains("\n- \n"), "{t}");
    }

    #[test]
    fn a_number_stored_as_a_number_is_written_plain() {
        let t = fields_text(&stat_block(), &map(json!({"health": 18, "armor": true})));
        assert!(t.contains("Health / HP: 18"), "{t}");
    }

    #[test]
    fn one_section_does_not_print_its_heading_but_two_do() {
        let t = fields_text(&stat_block(), &map(json!({"health": "18"})));
        assert!(!t.contains("Stat Block:"), "{t}");
        let two = parse_fields(r#"[{"id":"a","label":"A","type":"text","section":"One"},{"id":"b","label":"B","type":"text","section":"Two"}]"#);
        let t2 = fields_text(&two, &map(json!({"a": "1", "b": "2"})));
        assert_eq!(t2, "One:\nA: 1\n\nTwo:\nB: 2", "{t2}");
    }

    #[test]
    fn broken_or_huge_input_never_panics_and_stays_capped() {
        assert_eq!(fields_text(&[], &Map::new()), "");
        let big = json!({"speed": "x".repeat(9000)});
        assert!(fields_text(&stat_block(), &map(big)).len() <= MAX_TEXT);
        assert!(parse_fields("not json").is_empty());
    }
}
