//! Links between the notes of an archive, turned into relations after every entry exists (docs/IMPORT_PLAN.md IM-15).
//!
//! `[[Target|shown#heading]]` is resolved Obsidian-style: first a note of this import whose path (without `.md`) is the target or ends with it (the shortest
//! path wins), then a name or alias of this import, then an entity of the world by exact name or alias. Never fuzzy. A relative `[x](../npc/Mira.md)` is
//! resolved by its path. The relation is labelled by the frontmatter key that held the link (`location: [[X]]` → `location`), else `mentions`. Relations are
//! written with no `source_path`, so the vault sync (which deletes every relation that has one) leaves them alone. Links that point at nothing are listed in a
//! GM-only note on the entry.

use crate::doc_import::dupes::norm_name;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;

/// The default label of a link that sat in the text.
pub const DEFAULT_LABEL: &str = "mentions";

/// An entity as the resolver sees it.
#[derive(Debug, Clone)]
pub struct Ent {
    pub id: i64,
    pub name: String,
    pub aliases: Vec<String>,
    /// the archive path the entry was read from ("" for an entity of the world)
    pub path: String,
}

fn strip_ext(p: &str) -> &str {
    let low = p.to_lowercase();
    if low.ends_with(".md") || low.ends_with(".markdown") {
        &p[..p.len() - if low.ends_with(".md") { 3 } else { 9 }]
    } else {
        p
    }
}

/// The entity a link points at, or None.
pub fn resolve(target: &str, batch: &[Ent], world: &[Ent]) -> Option<i64> {
    let t = target.split(['|', '#']).next().unwrap_or("").trim();
    if t.is_empty() {
        return None;
    }
    if let Some(path) = t.strip_prefix("path:") {
        let want = strip_ext(path).to_lowercase();
        return batch.iter().find(|e| strip_ext(&e.path).to_lowercase() == want).map(|e| e.id);
    }
    let want = strip_ext(&t.replace('\\', "/")).to_lowercase();
    // (a) the note's path: equal, or ending with the target after a folder; the shortest path wins, then the earlier one
    let mut by_path: Vec<&Ent> = batch
        .iter()
        .filter(|e| {
            let p = strip_ext(&e.path).to_lowercase();
            !p.is_empty() && (p == want || p.ends_with(&format!("/{want}")))
        })
        .collect();
    by_path.sort_by(|a, b| a.path.matches('/').count().cmp(&b.path.matches('/').count()).then(a.path.len().cmp(&b.path.len())).then(a.path.cmp(&b.path)));
    if let Some(e) = by_path.first() {
        return Some(e.id);
    }
    // (b) a name or alias of this import, exactly or once accents and case are gone
    let key = norm_name(t);
    let named = |list: &[Ent]| -> Option<i64> {
        list.iter()
            .find(|e| e.name.eq_ignore_ascii_case(t) || e.aliases.iter().any(|a| a.eq_ignore_ascii_case(t)))
            .or_else(|| list.iter().find(|e| !key.is_empty() && (norm_name(&e.name) == key || e.aliases.iter().any(|a| norm_name(a) == key))))
            .map(|e| e.id)
    };
    // (c) the world's own entities, by the same exact rule
    named(batch).or_else(|| named(world))
}

/// Make the relations of the entries just written. `rows` maps a row id to the server's row (its `name`, `aliases`, `source.path`, `links`); `written` is
/// (row id, entity id). Returns (relation ids, note ids, unresolved links as JSON, resolved count).
pub fn apply(db: &Connection, wid: i64, user_id: i64, rows: &HashMap<String, Value>, written: &[(String, i64)]) -> (Vec<i64>, Vec<i64>, Vec<Value>, usize) {
    let batch: Vec<Ent> = written
        .iter()
        .filter_map(|(rid, eid)| {
            let r = rows.get(rid)?;
            Some(Ent {
                id: *eid,
                name: r["name"].as_str().unwrap_or("").to_string(),
                aliases: r["aliases"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
                path: r["source"]["path"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect();
    let world: Vec<Ent> = crate::doc_import::dupes::existing_of(db, wid).into_iter().map(|e| Ent { id: e.id, name: e.name, aliases: e.aliases, path: String::new() }).collect();
    let (mut made, mut notes, mut unresolved, mut resolved) = (Vec::new(), Vec::new(), Vec::new(), 0usize);
    for (rid, eid) in written {
        let Some(links) = rows.get(rid).and_then(|r| r["links"].as_array()) else { continue };
        let mut missed: Vec<String> = Vec::new();
        for l in links {
            let target = l["target"].as_str().unwrap_or("");
            let label = l["label"].as_str().filter(|s| !s.is_empty()).unwrap_or(DEFAULT_LABEL);
            match resolve(target, &batch, &world) {
                Some(t) if t == *eid => {}
                Some(t) => {
                    let have = db.query_row("SELECT 1 FROM entity_relations WHERE world_id=?1 AND source_id=?2 AND target_id=?3 AND lower(relation)=lower(?4)", params![wid, eid, t, label], |_| Ok(())).is_ok();
                    resolved += 1;
                    if have {
                        continue;
                    }
                    use rusqlite::types::Value as Sql;
                    if let Some(id) = crate::orm::insert(db, "entity_relations", &[("world_id", Sql::Integer(wid)), ("source_id", Sql::Integer(*eid)), ("target_id", Sql::Integer(t)), ("relation", Sql::Text(label.to_string()))]) {
                        made.push(id);
                    }
                }
                None => {
                    let shown = target.strip_prefix("path:").unwrap_or(target).to_string();
                    unresolved.push(json!({"from": eid, "to": shown, "type": label}));
                    if !missed.contains(&shown) {
                        missed.push(shown);
                    }
                }
            }
        }
        if !missed.is_empty() {
            let text = format!("The note links to {} that no entity of this import or of the world has: {}.", if missed.len() == 1 { "a name" } else { "names" }, missed.join("; "));
            if let Some(n) = crate::orm::insert(db, "entity_notes", &[("entity_id", rusqlite::types::Value::Integer(*eid)), ("author_id", rusqlite::types::Value::Integer(user_id)), ("content", rusqlite::types::Value::Text(text)), ("visible_to_players", rusqlite::types::Value::Integer(0)), ("content_is_html", rusqlite::types::Value::Integer(0))]) {
                notes.push(n);
            }
        }
    }
    (made, notes, unresolved, resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(id: i64, name: &str, aliases: &[&str], path: &str) -> Ent {
        Ent { id, name: name.into(), aliases: aliases.iter().map(|a| a.to_string()).collect(), path: path.into() }
    }

    #[test]
    fn wiki_link_resolves_by_path_stem_then_name() {
        let batch = vec![e(1, "Captain Mira", &["Cap"], "Cast/Mira.md"), e(2, "Pier 9", &[], "Places/Pier 9.md")];
        let world = vec![e(10, "Bob", &["Bobby"], ""), e(11, "Pier 9", &[], "")];
        assert_eq!(resolve("Mira", &batch, &world), Some(1), "the file stem, though the name is longer");
        assert_eq!(resolve("cast/mira", &batch, &world), Some(1), "a path, any case");
        assert_eq!(resolve("Cap", &batch, &world), Some(1), "an alias of this import");
        assert_eq!(resolve("Pier 9", &batch, &world), Some(2), "this import wins over the world");
        assert_eq!(resolve("Bobby", &batch, &world), Some(10), "the world's alias");
        assert_eq!(resolve("Nobody", &batch, &world), None);
        assert_eq!(resolve("Bo", &batch, &world), None, "never fuzzy");
        assert_eq!(resolve("path:Cast/Mira.md", &batch, &world), Some(1));
    }

    #[test]
    fn alias_and_heading_parts_are_ignored_for_matching() {
        let batch = vec![e(1, "Mira", &[], "Mira.md")];
        assert_eq!(resolve("Mira|the captain", &batch, &[]), Some(1));
        assert_eq!(resolve("Mira#Plans", &batch, &[]), Some(1));
        assert_eq!(resolve("  ", &batch, &[]), None);
    }

    #[test]
    fn ambiguous_stems_prefer_the_shortest_path() {
        let batch = vec![e(1, "Mira (old)", &[], "Archive/Old/Mira.md"), e(2, "Mira", &[], "Cast/Mira.md"), e(3, "Mira top", &[], "Mira.md")];
        assert_eq!(resolve("Mira", &batch, &[]), Some(3));
        assert_eq!(resolve("Old/Mira", &batch, &[]), Some(1));
        let two = vec![e(1, "A", &[], "Archive/Old/Mira.md"), e(2, "B", &[], "Cast/Mira.md")];
        assert_eq!(resolve("Mira", &two, &[]), Some(2), "the shorter path");
    }
}
