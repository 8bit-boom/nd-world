//! The vault layout (docs/IMPORT_PLAN.md EX-03): one Markdown note per entity in Obsidian's own conventions, readable in Obsidian and read back by the archive
//! importer's note reader (`archive_import::structured_md`) with the same keys, so export and import stay one format.
//!
//! * `<Kind>/<folder>/<Name>.md` with frontmatter (`nd_id`, `title`, `kind`, `subtype`, `aliases`, `tags`, `folder`, `summary`, `visible_to_players` (GM copy
//!   only), `template_slug`, `image`, `created`, `updated`), the custom fields under `fields:` (one `key: "value"` line each), relations as keys named after
//!   the relation (`works_for:` then `- "[[Target]]"`), the body, the other pictures and clips as `![[attachments/…]]` embeds, and the notes after `## Notes`.
//! * Values are one line each (the reader has no multi-line YAML): a line break in a summary or a field becomes a space. The body keeps its line breaks.
//! * `attachments/<entity id>-<n>.<ext>` and a `README.md`.

use super::plan::{Audience, Ent, Plan};
use super::zipout::{safe_component, unique_path, ZipOut};
use std::collections::{HashMap, HashSet};
use std::io::Write;

/// The separator between notes in the `## Notes` section (and what the importer splits them on).
pub const NOTE_SEPARATOR: &str = "\n\n---\n\n";
/// The heading of the notes section.
pub const NOTES_HEADING: &str = "## Notes";

/// Frontmatter keys the note reader gives a meaning of its own: a relation or a custom field called like one cannot be written under its own name.
const RESERVED: &[&str] = &[
    "title", "name", "название", "имя", "kind", "type", "category", "тип", "категория", "aliases", "alias", "псевдонимы", "алиасы", "tags", "tag", "теги", "summary", "description", "описание",
    "кратко", "image", "cover", "portrait", "picture", "картинка", "портрет", "изображение", "nd_id", "nd_world", "folder", "subtype", "visibility", "visible_to_players", "public",
    "published", "created", "updated", "cssclasses", "cssclass", "template_slug", "fields",
];

/// One line, quoted: the reader strips one pair of surrounding quotes and nothing else, so a quote inside needs no escape.
pub fn yq(s: &str) -> String {
    let one: String = s.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).collect();
    format!("\"{}\"", one.trim())
}

fn key_ok(k: &str) -> bool {
    !k.is_empty() && !k.contains([':', '\n', '\r', '#']) && !k.starts_with(['-', '[', '"', '\'']) && k.trim() == k
}

fn list_lines(out: &mut String, key: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    out.push_str(key);
    out.push_str(":\n");
    for i in items {
        out.push_str(&format!("  - {}\n", yq(i)));
    }
}

fn value_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        serde_json::Value::Array(a) => a.iter().map(value_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        other => other.to_string(),
    }
}

/// The note stems, one per entity, unique across the vault (a link `[[Stem]]` must point at one note): the name, then `Name (kind)`, then `Name (id)`.
pub fn stems(ents: &[Ent]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    ents.iter()
        .map(|e| {
            let base = safe_component(&e.name);
            for cand in [base.clone(), safe_component(&format!("{} ({})", e.name, e.kind)), safe_component(&format!("{} ({})", e.name, e.id))] {
                if seen.insert(cand.to_lowercase()) {
                    return cand;
                }
            }
            // the id makes it unique already; this is unreachable unless a name ends like "(12)" on purpose
            let mut n = 2;
            loop {
                let c = format!("{base} ({}) ({n})", e.id);
                if seen.insert(c.to_lowercase()) {
                    return c;
                }
                n += 1;
            }
        })
        .collect()
}

/// The text of one note.
pub fn note_text(e: &Ent, plan: &Plan, stem: &str, stems_by_id: &HashMap<i64, String>) -> String {
    let mut fm = String::from("---\n");
    fm.push_str(&format!("nd_id: {}\n", yq(&plan.nd_id(e.id))));
    fm.push_str(&format!("nd_world: {}\n", yq(&plan.world_slug)));
    fm.push_str(&format!("title: {}\n", yq(&e.name)));
    fm.push_str(&format!("kind: {}\n", yq(&e.kind)));
    if !e.subtype.is_empty() {
        fm.push_str(&format!("subtype: {}\n", yq(&e.subtype)));
    }
    list_lines(&mut fm, "aliases", &e.aliases);
    list_lines(&mut fm, "tags", &e.tags);
    if !e.folder.is_empty() {
        fm.push_str(&format!("folder: {}\n", yq(&e.folder)));
    }
    if !e.summary.trim().is_empty() {
        fm.push_str(&format!("summary: {}\n", yq(&e.summary)));
    }
    if plan.audience == Audience::Gm {
        fm.push_str(&format!("visible_to_players: {}\n", e.visible));
    }
    if !e.template_slug.is_empty() {
        fm.push_str(&format!("template_slug: {}\n", yq(&e.template_slug)));
    }
    if let Some(p) = e.pictures.iter().find(|p| p.portrait) {
        fm.push_str(&format!("image: {}\n", yq(&p.file)));
    }
    if !e.created.is_empty() {
        fm.push_str(&format!("created: {}\n", yq(&e.created)));
    }
    if !e.updated.is_empty() {
        fm.push_str(&format!("updated: {}\n", yq(&e.updated)));
    }
    // custom fields: a key the reader would take for something else is written as `field_<key>`
    let fields: Vec<(String, String)> = e.fields.iter().map(|(k, v)| (k.clone(), value_text(v))).filter(|(k, v)| key_ok(k) && !v.trim().is_empty()).collect();
    if !fields.is_empty() {
        fm.push_str("fields:\n");
        for (k, v) in fields {
            let k = if RESERVED.contains(&k.to_lowercase().as_str()) { format!("field_{k}") } else { k };
            fm.push_str(&format!("  {k}: {}\n", yq(&v)));
        }
    }
    // relations: one key per relation label, each target a link by its note's stem
    let mut by_label: Vec<(String, Vec<String>)> = vec![];
    for r in &e.relations {
        let Some(stem) = stems_by_id.get(&r.to_id) else { continue };
        let label = r.relation.trim().to_lowercase();
        let label = if key_ok(&label) && !RESERVED.contains(&label.as_str()) { label } else { "mentions".to_string() };
        let link = format!("[[{stem}]]");
        match by_label.iter_mut().find(|(l, _)| *l == label) {
            Some((_, v)) => v.push(link),
            None => by_label.push((label, vec![link])),
        }
    }
    for (label, links) in by_label {
        list_lines(&mut fm, &label, &links);
    }
    fm.push_str("---\n");
    // the body: a picture written in it points at its file in the archive; every other picture and clip is an embed after it
    let mut body = e.body.clone();
    let mut embeds: Vec<String> = vec![];
    for p in &e.pictures {
        if e.body.contains(&p.url) {
            body = body.replace(&p.url, &p.file);
        } else if !p.portrait {
            embeds.push(format!("![[{}]]", p.file));
        }
    }
    for c in &e.clips {
        embeds.push(format!("![[{}]]", c.file));
    }
    let mut out = fm;
    out.push_str(body.trim_end());
    if !embeds.is_empty() {
        out.push_str("\n\n");
        out.push_str(&embeds.join("\n"));
    }
    let notes: Vec<&str> = e.notes.iter().filter(|n| !n.html && !n.content.trim().is_empty()).map(|n| n.content.trim()).collect();
    if !notes.is_empty() {
        out.push_str(&format!("\n\n{NOTES_HEADING}\n\n{}", notes.join(NOTE_SEPARATOR)));
    }
    out.push('\n');
    out
}

fn readme(plan: &Plan) -> String {
    let who = match plan.audience {
        Audience::Gm => "This is a GM copy: it holds GM-only text, hidden entities and hidden pictures. Do not share it with players.",
        Audience::Players => "This is a player copy: only what players may see.",
    };
    format!(
        "# {} — vault export\n\n{who}\n\nOne note per entity, in folders by kind. Open the folder in Obsidian, or import it back into nd-world: **Import → Import from an archive**, then choose this zip. \
         The notes keep their ids (`nd_id`), so importing again updates the entities instead of making copies.\n\n\
         * Frontmatter values are one line each; a line break in a summary or a field value becomes a space.\n\
         * Relations are frontmatter keys named after the relation, each holding links (`works_for: - \"[[Pier 9]]\"`).\n\
         * Pictures and clips are in `attachments/`; notes are after `## Notes` (the last `## Notes` section of an nd-world note is read back as its notes).\n",
        plan.world_name
    )
}

pub fn write<W: Write>(zip: &mut ZipOut<W>, plan: &Plan) -> std::io::Result<()> {
    zip.add_bytes("README.md", readme(plan).as_bytes())?;
    let stem_list = stems(&plan.ents);
    let stems_by_id: HashMap<i64, String> = plan.ents.iter().zip(stem_list.iter()).map(|(e, s)| (e.id, s.clone())).collect();
    let mut used: HashSet<String> = HashSet::new();
    used.insert("readme.md".into());
    for (e, stem) in plan.ents.iter().zip(stem_list.iter()) {
        let mut parts = vec![safe_component(&e.kind_label)];
        parts.extend(e.folder.split('/').filter(|p| !p.trim().is_empty()).map(safe_component));
        parts.push(format!("{stem}.md"));
        let path = unique_path(&mut used, &parts.join("/"));
        zip.add_bytes(&path, note_text(e, plan, stem, &stems_by_id).as_bytes())?;
        for p in &e.pictures {
            let name = unique_path(&mut used, &p.file);
            zip.add_file(&name, &p.path)?;
        }
        for c in &e.clips {
            let name = unique_path(&mut used, &c.file);
            zip.add_file(&name, &c.path)?;
        }
    }
    Ok(())
}
