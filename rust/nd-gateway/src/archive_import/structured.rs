//! The files that become entities without a model (docs/IMPORT_PLAN.md IM-10 to IM-13): each chosen `structured` file is read by the reader of its
//! format into a part of the linked document-import job. Pure over the bytes it is given, so it is testable without a database or an archive.

use super::inventory::Item;
use super::structured_md;
use crate::doc_import::job::{self, StructuredPart};
use rusqlite::Connection;
use serde_json::Value;

/// What reading the chosen files gave: the parts, and for every file its new status and a note.
pub struct Read {
    pub parts: Vec<StructuredPart>,
    pub results: Vec<(i64, String, String)>,
}

/// Read every file of `items` (already chosen as `structured`) with `bytes_of`. A file that cannot be read fails alone.
pub fn build(db: &Connection, wid: i64, items: &[&Item], all: &[Item], options: &Value, bytes_of: &dyn Fn(&Item) -> Option<Vec<u8>>) -> Read {
    let opts = job::opts_from(db, wid, options);
    let world = job::world_kinds(db, wid);
    let kinds: Vec<(String, String)> = world.iter().filter(|k| opts.kinds.is_empty() || opts.kinds.contains(&k.0) || k.0 == opts.default_kind).map(|k| (k.0.clone(), k.1.clone())).collect();
    let media: Vec<(i64, String)> = all.iter().filter(|i| matches!(i.class.as_str(), "image" | "audio" | "video")).map(|i| (i.idx, i.path.clone())).collect();
    let ctx = structured_md::Ctx { kinds: &kinds, default_kind: &opts.default_kind, media: &media };
    let mut out = Read { parts: vec![], results: vec![] };
    for it in items {
        let Some(bytes) = bytes_of(it) else {
            out.results.push((it.idx, "failed".into(), "The unpacked file is not there any more: continue the import to unpack it again".into()));
            continue;
        };
        match it.format.as_str() {
            "md" => {
                let text = String::from_utf8_lossy(&bytes);
                let p = structured_md::note_to_proposal(&it.path, it.idx, &text, &ctx, &[]);
                out.parts.push(StructuredPart { label: it.path.clone(), file_idx: it.idx as usize, proposals: vec![p] });
                out.results.push((it.idx, "read".into(), String::new()));
            }
            other => out.results.push((it.idx, "failed".into(), format!("There is no reader for .{other} files in this version"))),
        }
    }
    out
}
