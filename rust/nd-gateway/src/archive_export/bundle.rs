//! The nd-world bundle layout (docs/IMPORT_PLAN.md EX-04): lossless for the current state of every entity, one JSON file each, read back by the archive
//! importer's nd-world reader (`archive_import::structured_nd`). Revisions are not included (docs/IMPORT_PLAN.md OD-10; the Full Backup has the history).
//!
//! * `manifest.json`, `entities/<id>.json`, `templates/<slug>.json` for the templates used, `attachments/<entity id>-<n>.<ext>`.
//! * An entity file holds every column the world export has (without the picture as a data URI: the picture is a file), the notes the audience may read,
//!   the pictures and clips with the name of their file in the archive, and the relations to other exported entities (by name and id).

use super::plan::{Audience, Ent, Layout, Plan, Selection};
use super::zipout::ZipOut;
use serde_json::{json, Value};
use std::io::Write;

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default() + "\n"
}

/// One entity as a bundle file.
pub fn entity_json(e: &Ent, plan: &Plan) -> Value {
    let gm = plan.audience == Audience::Gm;
    let mut o = json!({
        "nd_id": plan.nd_id(e.id), "id": e.id, "kind": e.kind, "subtype": e.subtype, "name": e.name, "folder": e.folder,
        "tags": e.tags.join(", "), "aliases": e.aliases, "summary": e.summary, "body": e.body,
        "template_slug": if e.template_slug.is_empty() { Value::Null } else { json!(e.template_slug) },
        "custom_fields_json": e.fields, "created_at": e.created, "updated_at": e.updated,
        "notes": e.notes.iter().map(|n| {
            let mut m = json!({"content": n.content, "content_is_html": n.html, "created_at": n.created});
            if gm { m["visible_to_players"] = json!(n.visible); }
            m
        }).collect::<Vec<_>>(),
        "pictures": e.pictures.iter().map(|p| {
            let mut m = json!({"uid": p.uid, "caption": p.caption, "portrait": p.portrait, "file": p.file});
            if gm { m["visible"] = json!(p.visible); }
            m
        }).collect::<Vec<_>>(),
        "clips": e.clips.iter().map(|c| {
            let mut m = json!({"kind": c.kind, "name": c.name, "description": c.description, "file": c.file});
            if gm { m["visible_to_players"] = json!(c.visible); }
            if !c.transcript.is_empty() { m["transcript"] = json!(c.transcript); }
            m
        }).collect::<Vec<_>>(),
        "relations": e.relations.iter().map(|r| json!({"to": r.to_name, "to_id": r.to_id, "type": r.relation})).collect::<Vec<_>>(),
    });
    // whether players could see it is GM-side information
    if gm {
        o["visible_to_players"] = json!(e.visible);
    }
    o
}

pub fn write<W: Write>(zip: &mut ZipOut<W>, plan: &Plan, selection: &Selection, created_at: &str) -> std::io::Result<()> {
    zip.add_bytes("manifest.json", pretty(&plan.manifest(Layout::Bundle, selection, created_at)).as_bytes())?;
    for e in &plan.ents {
        zip.add_bytes(&format!("entities/{}.json", e.id), pretty(&entity_json(e, plan)).as_bytes())?;
        for p in &e.pictures {
            zip.add_file(&p.file, &p.path)?;
        }
        for c in &e.clips {
            zip.add_file(&c.file, &c.path)?;
        }
    }
    let mut templates: Vec<&super::plan::TemplateOut> = plan.templates.iter().collect();
    templates.sort_by(|a, b| a.slug.cmp(&b.slug));
    for t in templates {
        zip.add_bytes(&format!("templates/{}.json", super::zipout::safe_component(&t.slug)), pretty(&json!({"slug": t.slug, "name": t.name, "kind": t.kind, "description": t.description, "fields": t.fields})).as_bytes())?;
    }
    Ok(())
}
