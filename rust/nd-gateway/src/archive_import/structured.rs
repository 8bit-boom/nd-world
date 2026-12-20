//! The files that become entities without a model (docs/IMPORT_PLAN.md IM-10 to IM-13): each chosen `structured` file is read by the reader of its
//! format into a part of the linked document-import job. Pure over the bytes it is given, so it is testable without a database or an archive.

use super::inventory::Item;
use super::{structured_md, structured_nd, structured_table};
use crate::doc_import::job::{self, StructuredPart};
use rusqlite::Connection;
use serde_json::Value;

/// What reading the chosen files gave: the parts, and for every file its new status and a note.
pub struct Read {
    pub parts: Vec<StructuredPart>,
    pub results: Vec<(i64, String, String)>,
    /// what an nd-world export says about itself
    pub manifest: Option<Value>,
    /// pictures an export carried inside its JSON: (the part's index in `parts`, the entry's index in that part, extension, bytes)
    pub pictures: Vec<(usize, usize, String, Vec<u8>)>,
}

/// Read every file of `items` (already chosen as `structured`) with `bytes_of`. A file that cannot be read fails alone.
pub fn build(db: &Connection, wid: i64, items: &[&Item], all: &[Item], options: &Value, bytes_of: &dyn Fn(&Item) -> Option<Vec<u8>>) -> Read {
    let opts = job::opts_from(db, wid, options);
    let world = job::world_kinds(db, wid);
    let kinds: Vec<(String, String)> = world.iter().filter(|k| opts.kinds.is_empty() || opts.kinds.contains(&k.0) || k.0 == opts.default_kind).map(|k| (k.0.clone(), k.1.clone())).collect();
    let media: Vec<(i64, String)> = all.iter().filter(|i| matches!(i.class.as_str(), "image" | "audio" | "video")).map(|i| (i.idx, i.path.clone())).collect();
    let ctx = structured_md::Ctx { kinds: &kinds, default_kind: &opts.default_kind, media: &media };
    let map = super::profile::clean(&options["folder_map"]);
    let mut out = Read { parts: vec![], results: vec![], manifest: None, pictures: vec![] };
    for it in items {
        let Some(bytes) = bytes_of(it) else {
            out.results.push((it.idx, "failed".into(), "The unpacked file is not there any more: continue the import to unpack it again".into()));
            continue;
        };
        match it.format.as_str() {
            "md" => {
                let text = String::from_utf8_lossy(&bytes);
                let folder = it.path.rsplit_once('/').map(|(f, _)| f).unwrap_or("");
                let hit = super::profile::applicable(&map, folder);
                // the kind goes in by the folder's own name (the note's frontmatter still wins); tags and the target folder are added after
                let pairs: Vec<(String, String)> = hit.iter().filter(|r| !r.kind.is_empty() && !r.folder.is_empty()).map(|r| (r.folder.rsplit('/').next().unwrap_or("").to_string(), r.kind.clone())).collect();
                let mut p = structured_md::note_to_proposal(&it.path, it.idx, &text, &ctx, &pairs);
                for r in &hit {
                    for t in &r.tags {
                        if !p.tags.iter().any(|x| x.to_lowercase() == *t) {
                            p.tags.push(t.clone());
                        }
                    }
                }
                if let Some(to) = hit.iter().find(|r| !r.to_folder.is_empty()) {
                    p.folder = to.to_folder.clone();
                }
                out.parts.push(StructuredPart { label: it.path.clone(), heading: false, file_idx: it.idx as usize, proposals: vec![p] });
                out.results.push((it.idx, "read".into(), String::new()));
            }
            "json" if it.class == "ndexport" => match structured_nd::read(&it.path, it.idx, &bytes, &ctx) {
                Ok(r) => {
                    if r.manifest.is_some() && (out.manifest.is_none() || r.proposals.is_empty()) {
                        out.manifest = r.manifest.clone();
                    }
                    if r.proposals.is_empty() {
                        let note = if r.manifest.is_some() { "The export's manifest".to_string() } else { "No entries with a name were found".to_string() };
                        out.results.push((it.idx, if r.manifest.is_some() { "read".into() } else { "failed".into() }, note));
                    } else {
                        let part = out.parts.len();
                        for p in r.pictures {
                            out.pictures.push((part, p.proposal, p.ext, p.bytes));
                        }
                        let mut note = format!("{} entries from an nd-world export", r.proposals.len());
                        if r.skipped > 0 {
                            note.push_str(&format!("; {} without a name were left out", r.skipped));
                        }
                        out.parts.push(StructuredPart { label: it.path.clone(), heading: false, file_idx: it.idx as usize, proposals: r.proposals });
                        out.results.push((it.idx, "read".into(), note));
                    }
                }
                Err(m) => out.results.push((it.idx, "failed".into(), m)),
            },
            "csv" | "tsv" | "json" => {
                let table = if it.format == "json" {
                    structured_table::read_json(&it.path, it.idx, &bytes, &ctx)
                } else {
                    Ok(structured_table::read_csv(&it.path, it.idx, &bytes, &it.format, &ctx))
                };
                match table {
                    Ok(t) if t.proposals.is_empty() => out.results.push((it.idx, "failed".into(), format!("No rows with a name were found{}", if t.skipped > 0 { format!(" ({} rows have no name)", t.skipped) } else { String::new() }))),
                    Ok(t) => {
                        let mut note = format!("{} entries", t.proposals.len());
                        if t.skipped > 0 {
                            note.push_str(&format!("; {} rows without a name were left out", t.skipped));
                        }
                        if t.cut > 0 {
                            note.push_str(&format!("; {} rows past the limit of {} were not read", t.cut, structured_table::MAX_ROWS));
                        }
                        out.parts.push(StructuredPart { label: it.path.clone(), heading: false, file_idx: it.idx as usize, proposals: t.proposals });
                        out.results.push((it.idx, "read".into(), note));
                    }
                    Err(m) => out.results.push((it.idx, "failed".into(), m)),
                }
            }
            other => out.results.push((it.idx, "failed".into(), format!("There is no reader for .{other} files in this version"))),
        }
    }
    out
}
