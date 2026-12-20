//! The campaign book (docs/IMPORT_PLAN.md EX-07): the exported entities as one printable document, a PDF or a Word file. One Markdown text is built from the
//! plan (so it is already filtered for the audience by `plan::build`, the shared filter of `audience.rs`) and handed to the Workbench writers
//! (`pdfdoc::render`, `docs::to_docx`). Text only: no pictures. No page numbers in the contents list (the PDF writer does not report them).
use super::plan::{Audience, Ent, Layout, Plan};
use crate::world_workbench::{docs, pdfdoc};
use std::collections::BTreeMap;

/// A book is made while the request waits unless it is big enough to run as a job (EX-08), so that has a ceiling; a job has a larger one.
pub const BOOK_MAX_ENTITIES: usize = 2_000;
pub const BOOK_MAX_TEXT_BYTES: usize = 20 * 1024 * 1024;

/// Is this selection small enough for a book? Err is the plain message for the GM.
pub fn check(plan: &Plan, as_job: bool) -> Result<(), String> {
    if as_job {
        // a job lifts the request-time ceiling; what stays is the memory of the writer
        let bytes: usize = plan.ents.iter().map(|e| e.name.len() + e.summary.len() + e.body.len() + e.notes.iter().map(|n| n.content.len()).sum::<usize>()).sum();
        if bytes > super::job::BOOK_JOB_MAX_TEXT_BYTES {
            return Err("The text of this selection is larger than 100 MB, too big for one book. Choose fewer entities (a kind or a folder).".into());
        }
        return Ok(());
    }
    if plan.ents.len() > BOOK_MAX_ENTITIES {
        return Err(format!("A book holds at most {BOOK_MAX_ENTITIES} entities and this selection has {}. Choose fewer entities (a kind or a folder).", plan.ents.len()));
    }
    let bytes: usize = plan.ents.iter().map(|e| e.name.len() + e.summary.len() + e.body.len() + e.notes.iter().map(|n| n.content.len()).sum::<usize>()).sum();
    if bytes > BOOK_MAX_TEXT_BYTES {
        return Err("The text of this selection is larger than 20 MB, too big for a book. Choose fewer entities (a kind or a folder).".into());
    }
    Ok(())
}

/// A heading of the entity's own text must not break the book's outline: it moves two levels down.
fn demote(text: &str) -> String {
    let mut fenced = false;
    text.lines()
        .map(|l| {
            if l.trim_start().starts_with("```") {
                fenced = !fenced;
            }
            if !fenced && l.starts_with('#') {
                format!("##{l}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Notes may be HTML (a note typed in the editor): the tags go, the text stays.
fn plain_note(content: &str, html: bool) -> String {
    if !html {
        return content.to_string();
    }
    let mut out = String::new();
    let mut in_tag = false;
    for c in content.replace("</p>", "\n\n").replace("<br>", "\n").replace("<br/>", "\n").replace("</li>", "\n").chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ")
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn entity_md(e: &Ent, gm: bool, out: &mut String) {
    out.push_str(&format!("## {}\n\n", one_line(&e.name)));
    let summary = one_line(&e.summary);
    if !summary.is_empty() {
        out.push_str(&format!("*{}*\n\n", summary.replace('*', "\\*")));
    }
    if !e.body.trim().is_empty() {
        out.push_str(&demote(e.body.trim()));
        out.push_str("\n\n");
    }
    for n in &e.notes {
        let t = plain_note(&n.content, n.html);
        if t.trim().is_empty() {
            continue;
        }
        let label = if gm && !n.visible { "Note (GM only)" } else { "Note" };
        out.push_str(&format!("**{label}:** {}\n\n", demote(t.trim())));
    }
    if !e.relations.is_empty() {
        out.push_str("**Related:**\n\n");
        for r in &e.relations {
            let rel = one_line(&r.relation).replace('_', " ");
            if rel.is_empty() {
                out.push_str(&format!("- {}\n", one_line(&r.to_name)));
            } else {
                out.push_str(&format!("- {rel}: {}\n", one_line(&r.to_name)));
            }
        }
        out.push('\n');
    }
}

/// The whole book as Markdown: a title page, the contents (kind, then names), then a `#` per kind and a `##` per entity.
pub fn markdown(plan: &Plan, date: &str) -> String {
    let gm = plan.audience == Audience::Gm;
    let mut kinds: BTreeMap<&str, (&str, Vec<&Ent>)> = BTreeMap::new();
    for e in &plan.ents {
        kinds.entry(e.kind.as_str()).or_insert((e.kind_label.as_str(), vec![])).1.push(e);
    }
    let mut md = String::new();
    md.push_str(&format!("**{}**\n\n", one_line(&plan.world_name)));
    md.push_str(&format!("{} · {date}\n\n", if gm { "GM copy" } else { "Player copy" }));
    md.push_str("**Contents**\n\n");
    for (_, (label, list)) in &kinds {
        md.push_str(&format!("- {label}\n"));
        for e in list {
            md.push_str(&format!("    - {}\n", one_line(&e.name)));
        }
    }
    md.push('\n');
    for (_, (label, list)) in &kinds {
        md.push_str(&format!("# {label}\n\n"));
        for e in list {
            entity_md(e, gm, &mut md);
        }
    }
    md
}

/// The bytes of the book for a `book_pdf` or `book_docx` layout.
pub fn render(plan: &Plan, layout: Layout, secs: i64) -> Vec<u8> {
    let date = super::iso(secs)[..10].to_string();
    let md = markdown(plan, &date);
    let title = format!("{} — {}", one_line(&plan.world_name), if plan.audience == Audience::Gm { "GM copy" } else { "Player copy" });
    match layout {
        Layout::BookDocx => docs::to_docx(&title, &md),
        _ => pdfdoc::render(&title, &docs::parse(&md)),
    }
}
