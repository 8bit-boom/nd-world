//! Re-import tracking (docs/IMPORT_PLAN.md IM-16): which entity each imported note, table row or export entry became, and what it looked like (a hash of its
//! source text), so importing the same archive again, or an edited copy of it, shows each entry as new / changed / unchanged instead of making a copy.
//!
//! Identity of an entry: an nd-world export's own id (`nd:…` / `nd-json:…`) when it has one, else the file path (a note), else the file path plus the row's `id`
//! or name (a table row). The archive's own key (`source_key`) is the export id for nd-world exports and the archive's name otherwise; a path that matches under
//! another key is still found when it is the only one (a renamed archive). Nothing here writes to entities.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub fn ensure_table(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS import_sources (
            id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, entity_id INTEGER NOT NULL,
            source_key TEXT NOT NULL DEFAULT '', path TEXT NOT NULL DEFAULT '', external_id TEXT NOT NULL DEFAULT '', content_sha256 TEXT NOT NULL DEFAULT '',
            archive_sha256 TEXT NOT NULL DEFAULT '', batch_id INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
         CREATE INDEX IF NOT EXISTS ix_import_sources_path ON import_sources(world_id, source_key, path);
         CREATE INDEX IF NOT EXISTS ix_import_sources_ext ON import_sources(world_id, external_id);",
    )
    .is_ok()
}

/// "2026-12-20" from epoch seconds.
pub fn date_of(secs: i64) -> String {
    let (y, m, d) = crate::export::civil_from_days(secs.div_euclid(86400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// The key of the batch's source: the nd-world export's id, else the archive's name without its extension, in lower case.
pub fn key_for_batch(db: &Connection, bid: i64) -> String {
    let (name, manifest): (String, String) = db.query_row("SELECT name, manifest_json FROM archive_imports WHERE id=?1", params![bid], |r| Ok((r.get(0)?, r.get(1)?))).unwrap_or_default();
    let m: Value = serde_json::from_str(&manifest).unwrap_or(json!({}));
    if let Some(id) = m["export_id"].as_str().filter(|s| !s.is_empty()) {
        return format!("nd:{id}");
    }
    let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
    format!("name:{}", stem.to_lowercase())
}

/// What identifies a row inside its source (see the module doc).
pub fn identity(row: &Value) -> String {
    let path = row["source"]["path"].as_str().unwrap_or("");
    if path.is_empty() {
        return String::new();
    }
    if row["source"]["line"].as_i64().unwrap_or(0) > 0 {
        let own = row["external_id"].as_str().filter(|s| !s.is_empty() && !s.starts_with("nd")).map(str::to_string).unwrap_or_else(|| row["name"].as_str().unwrap_or("").to_lowercase());
        return format!("{path}#{own}");
    }
    path.to_string()
}

fn global_id(row: &Value) -> Option<&str> {
    row["external_id"].as_str().filter(|s| s.starts_with("nd:") || s.starts_with("nd-json:"))
}

/// What was recorded for this row before.
#[derive(Debug, Clone)]
pub struct Src {
    pub entity_id: i64,
    pub hash: String,
    pub at: i64,
}

fn found(r: &rusqlite::Row) -> rusqlite::Result<Src> {
    Ok(Src { entity_id: r.get(0)?, hash: r.get(1)?, at: r.get(2)? })
}

pub fn lookup(db: &Connection, wid: i64, key: &str, row: &Value) -> Option<Src> {
    if let Some(ext) = global_id(row) {
        if let Some(s) = db.query_row("SELECT entity_id, content_sha256, updated_at FROM import_sources WHERE world_id=?1 AND external_id=?2 ORDER BY updated_at DESC, id DESC LIMIT 1", params![wid, ext], found).optional().ok().flatten() {
            return Some(s);
        }
    }
    let ident = identity(row);
    if ident.is_empty() {
        return None;
    }
    if let Some(s) = db.query_row("SELECT entity_id, content_sha256, updated_at FROM import_sources WHERE world_id=?1 AND source_key=?2 AND path=?3 ORDER BY updated_at DESC, id DESC LIMIT 1", params![wid, key, ident], found).optional().ok().flatten() {
        return Some(s);
    }
    // another archive name: only when exactly one entity answers to this path
    let all: Vec<Src> = db.prepare("SELECT entity_id, content_sha256, updated_at FROM import_sources WHERE world_id=?1 AND path=?2 ORDER BY updated_at DESC, id DESC").and_then(|mut s| s.query_map(params![wid, ident], found).map(|it| it.flatten().collect())).unwrap_or_default();
    let mut ids: Vec<i64> = all.iter().map(|s| s.entity_id).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() == 1 { all.into_iter().next() } else { None }
}

/// Put the re-import verdict on a review row (a JSON row of `job::review`): `reimport` = {state, entity_id, since}; an unchanged entry defaults to skip, a changed
/// one to a merge into the entity it made last time, an entry whose entity is gone to a new one. Returns the state.
pub fn annotate(db: &Connection, wid: i64, key: &str, row: &mut Value) -> &'static str {
    if row["structured"] != json!(true) || row["source"].is_null() {
        return "";
    }
    let hash = row["content_sha256"].as_str().unwrap_or("").to_string();
    let Some(src) = lookup(db, wid, key, row) else {
        row["reimport"] = json!({"state": "new"});
        return "new";
    };
    let since = date_of(src.at);
    let name: Option<String> = db.query_row("SELECT name FROM entities WHERE id=?1 AND world_id=?2", params![src.entity_id, wid], |r| r.get(0)).optional().ok().flatten();
    let (state, warn) = match &name {
        None => ("deleted", format!("The entity this was imported as last time ({since}) is gone: it is offered as a new one.")),
        Some(_) if !hash.is_empty() && hash == src.hash => ("unchanged", format!("Unchanged since the import of {since}.")),
        Some(_) => ("changed", format!("Changed since the import of {since}: it is offered as an update of the entity it made.")),
    };
    row["reimport"] = json!({"state": state, "entity_id": src.entity_id, "since": since});
    if let Some(w) = row["warnings"].as_array_mut() {
        w.push(json!(warn));
    }
    match state {
        "unchanged" => {
            row["tick"] = json!(false);
            row["decision"] = json!({"action": "skip", "target_id": 0});
        }
        "changed" => {
            row["tick"] = json!(true);
            row["decision"] = json!({"action": "merge", "target_id": src.entity_id});
            let kind = row["kind"].clone();
            if let Some(c) = row["candidates"].as_array_mut() {
                if !c.iter().any(|x| x["id"].as_i64() == Some(src.entity_id)) {
                    c.insert(0, json!({"id": src.entity_id, "name": name.unwrap_or_default(), "kind": kind, "how": "tracked", "score": 1.0}));
                }
            }
        }
        _ => {}
    }
    match state {
        "deleted" => "new",
        s => s,
    }
}

/// After Apply: remember what each written entry became. `written` is (row id, entity id). Returns what was there before, for Undo:
/// `[{entity_id, source_key, path, prev: null | {…columns}}]`.
pub fn record(db: &Connection, wid: i64, bid: i64, key: &str, rows: &std::collections::HashMap<String, Value>, written: &[(String, i64)]) -> Vec<Value> {
    let now = crate::doc_import::job::now_secs();
    let archive_sha: String = db.query_row("SELECT sha256 FROM archive_imports WHERE id=?1", params![bid], |r| r.get(0)).unwrap_or_default();
    let mut out = Vec::new();
    for (rid, eid) in written {
        let Some(row) = rows.get(rid) else { continue };
        if row["structured"] != json!(true) {
            continue;
        }
        let ident = identity(row);
        let ext = row["external_id"].as_str().unwrap_or("").to_string();
        if ident.is_empty() && ext.is_empty() {
            continue;
        }
        let hash = row["content_sha256"].as_str().unwrap_or("");
        let prev: Option<Value> = db
            .query_row("SELECT id, content_sha256, archive_sha256, batch_id, updated_at, external_id FROM import_sources WHERE world_id=?1 AND entity_id=?2 AND source_key=?3 AND path=?4", params![wid, eid, key, ident], |r| {
                Ok(json!({"id": r.get::<_, i64>(0)?, "content_sha256": r.get::<_, String>(1)?, "archive_sha256": r.get::<_, String>(2)?, "batch_id": r.get::<_, i64>(3)?, "updated_at": r.get::<_, i64>(4)?, "external_id": r.get::<_, String>(5)?}))
            })
            .optional()
            .ok()
            .flatten();
        match &prev {
            Some(p) => {
                let _ = db.execute("UPDATE import_sources SET content_sha256=?1, archive_sha256=?2, batch_id=?3, external_id=?4, updated_at=?5 WHERE id=?6", params![hash, archive_sha, bid, ext, now, p["id"].as_i64().unwrap_or(0)]);
            }
            None => {
                let _ = db.execute(
                    "INSERT INTO import_sources (world_id, entity_id, source_key, path, external_id, content_sha256, archive_sha256, batch_id, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)",
                    params![wid, eid, key, ident, ext, hash, archive_sha, bid, now],
                );
            }
        }
        out.push(json!({"entity_id": eid, "source_key": key, "path": ident, "prev": prev}));
    }
    out
}

/// Undo of `record` for the entities that were undone (removed or put back): the row goes back to what it was, or is deleted when there was none.
pub fn undo(db: &Connection, wid: i64, records: &[Value], undone: &std::collections::HashSet<i64>) {
    for r in records {
        let eid = r["entity_id"].as_i64().unwrap_or(0);
        if !undone.contains(&eid) {
            continue;
        }
        let (key, path) = (r["source_key"].as_str().unwrap_or(""), r["path"].as_str().unwrap_or(""));
        match r["prev"].as_object() {
            Some(p) => {
                let _ = db.execute(
                    "UPDATE import_sources SET content_sha256=?1, archive_sha256=?2, batch_id=?3, updated_at=?4, external_id=?5 WHERE world_id=?6 AND entity_id=?7 AND source_key=?8 AND path=?9",
                    params![p["content_sha256"].as_str().unwrap_or(""), p["archive_sha256"].as_str().unwrap_or(""), p["batch_id"].as_i64().unwrap_or(0), p["updated_at"].as_i64().unwrap_or(0), p["external_id"].as_str().unwrap_or(""), wid, eid, key, path],
                );
            }
            None => {
                let _ = db.execute("DELETE FROM import_sources WHERE world_id=?1 AND entity_id=?2 AND source_key=?3 AND path=?4", params![wid, eid, key, path]);
            }
        }
    }
}

/// The finished import of this exact archive, if any: (batch id, finished at).
pub fn same_archive(db: &Connection, wid: i64, bid: i64, sha: &str) -> Option<(i64, i64)> {
    if sha.is_empty() {
        return None;
    }
    db.query_row("SELECT id, updated_at FROM archive_imports WHERE world_id=?1 AND sha256=?2 AND id<>?3 AND status IN ('applied') ORDER BY id DESC LIMIT 1", params![wid, sha, bid], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_the_path_for_notes_and_path_plus_id_for_rows() {
        assert_eq!(identity(&json!({"source": {"path": "a/b.md", "line": 0}, "name": "X"})), "a/b.md");
        assert_eq!(identity(&json!({"source": {"path": "z.csv", "line": 3}, "name": "Wolf", "external_id": "7"})), "z.csv#7");
        assert_eq!(identity(&json!({"source": {"path": "z.csv", "line": 3}, "name": "Wolf", "external_id": ""})), "z.csv#wolf");
        assert_eq!(identity(&json!({"name": "AI row"})), "");
    }

    #[test]
    fn dates_are_civil() {
        assert_eq!(date_of(0), "1970-01-01");
        assert_eq!(date_of(1_797_000_000), "2026-12-11");
    }
}
