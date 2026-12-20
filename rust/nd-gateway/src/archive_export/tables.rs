//! The tables layout (docs/IMPORT_PLAN.md EX-05): one CSV (or TSV) per kind, UTF-8 with a byte-order mark so Excel opens Cyrillic. The columns are the ones the
//! archive importer's table reader knows (`archive_import::structured_table`): `id, name, kind, subtype, folder, tags, aliases, summary, body`, `visible_to_players`
//! in a GM copy, then one column per template field, named by the field's label. A picture or a clip is not a cell: use the vault or the bundle for those.

use super::plan::{Audience, Ent, Plan};
use super::zipout::{safe_component, ZipOut};
use crate::world_workbench::docs::to_delimited;
use serde_json::{json, Value};
use std::io::Write;

/// The byte-order mark Excel needs to read UTF-8.
pub const BOM: &str = "\u{feff}";

/// The fixed columns, in order.
pub const BASE_COLUMNS: &[&str] = &["id", "name", "kind", "subtype", "folder", "tags", "aliases", "summary", "body"];

/// (field id, label) of the fields of the templates the entities of one kind use, in the order they first appear.
pub fn field_columns(plan: &Plan, ents: &[&Ent]) -> Vec<(String, String)> {
    let mut cols: Vec<(String, String)> = vec![];
    for e in ents {
        let Some(t) = plan.templates.iter().find(|t| t.slug == e.template_slug) else { continue };
        for f in &t.fields {
            let (Some(id), label) = (f.get("id").and_then(Value::as_str), f.get("label").and_then(Value::as_str).unwrap_or("")) else { continue };
            if f.get("type").and_then(Value::as_str) == Some("heading") {
                continue;
            }
            let label = if label.trim().is_empty() { id } else { label };
            if !cols.iter().any(|(i, _)| i == id) {
                cols.push((id.to_string(), label.trim().to_string()));
            }
        }
    }
    cols
}

fn cell(v: Option<&Value>) -> Value {
    match v {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(s)) => json!(s),
        Some(Value::Array(a)) => json!(a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(", ")),
        Some(o @ Value::Object(_)) => json!(o.to_string()),
        Some(other) => other.clone(),
    }
}

/// The rows of one kind: the header, then one row per entity.
pub fn rows(plan: &Plan, ents: &[&Ent]) -> Vec<Vec<Value>> {
    let cols = field_columns(plan, ents);
    let gm = plan.audience == Audience::Gm;
    let mut head: Vec<Value> = BASE_COLUMNS.iter().map(|c| json!(c)).collect();
    if gm {
        head.push(json!("visible_to_players"));
    }
    head.extend(cols.iter().map(|(_, l)| json!(l)));
    let mut out = vec![head];
    for e in ents {
        let mut r: Vec<Value> = vec![json!(plan.nd_id(e.id)), json!(e.name), json!(e.kind), json!(e.subtype), json!(e.folder), json!(e.tags.join(", ")), json!(e.aliases.join(", ")), json!(e.summary), json!(e.body)];
        if gm {
            r.push(json!(if e.visible { "true" } else { "false" }));
        }
        for (id, _) in &cols {
            r.push(cell(e.fields.get(id)));
        }
        out.push(r);
    }
    out
}

fn readme(plan: &Plan, ext: &str) -> String {
    let who = match plan.audience {
        Audience::Gm => "This is a GM copy: it holds GM-only text and hidden entities. Do not share it with players.",
        Audience::Players => "This is a player copy: only what players may see.",
    };
    format!(
        "# {} — tables export\n\n{who}\n\nOne .{ext} file per kind (UTF-8 with a byte-order mark; Excel opens it). Columns: {}{}, then one column per field of the kind's template, named by the field's label.\n\n\
         * `id` is the entity's nd-world id, so importing the table again updates the entities instead of making copies.\n\
         * `tags` and `aliases` are comma-separated.\n\
         * A cell that begins with `=`, `+`, `-` or `@` has a leading `'` so a spreadsheet does not run it as a formula; nd-world takes the `'` off when it reads the table back.\n\
         * Pictures, clips, notes and relations are not in tables: use the vault or the bundle for those.\n\
         * Import it back: **Import → Import from an archive**.\n",
        plan.world_name,
        BASE_COLUMNS.join(", "),
        if plan.audience == Audience::Gm { ", visible_to_players" } else { "" },
    )
}

pub fn write<W: Write>(zip: &mut ZipOut<W>, plan: &Plan) -> std::io::Result<()> {
    let (ext, delim) = if plan.include.tsv { ("tsv", '\t') } else { ("csv", ',') };
    zip.add_bytes("README.md", readme(plan, ext).as_bytes())?;
    let mut kinds: Vec<&str> = plan.ents.iter().map(|e| e.kind.as_str()).collect();
    kinds.dedup();
    let mut seen = std::collections::HashSet::new();
    for k in kinds {
        if !seen.insert(k) {
            continue;
        }
        let ents: Vec<&Ent> = plan.ents.iter().filter(|e| e.kind == k).collect();
        let text = format!("{BOM}{}", to_delimited(&rows(plan, &ents), delim));
        zip.add_bytes(&format!("{}.{ext}", safe_component(k)), text.as_bytes())?;
    }
    Ok(())
}
