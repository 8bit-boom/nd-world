//! The notes an nd-world export carried for an entity (docs/IMPORT_PLAN.md EX-03, EX-04): written after the entities exist, GM-only whatever they were in the
//! export (docs/IMPORT_PLAN.md OD-13), once each (a note with the same text is not added twice, so importing the same export again adds nothing), and recorded
//! for Undo with the other extra notes of the import.

use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::HashMap;

/// The most notes one entity takes from an import, and the most characters of one.
pub const MAX_NOTES: usize = 200;
pub const MAX_NOTE_CHARS: usize = 100_000;

/// `rows` maps a row id to the server's row (its `notes`); `written` is (row id, entity id). Returns the ids of the notes made.
pub fn apply(db: &Connection, user_id: i64, rows: &HashMap<String, Value>, written: &[(String, i64)]) -> Vec<i64> {
    let mut made = Vec::new();
    for (rid, eid) in written {
        let Some(list) = rows.get(rid).and_then(|r| r["notes"].as_array()) else { continue };
        let have: Vec<String> = db
            .prepare("SELECT COALESCE(content,'') FROM entity_notes WHERE entity_id=?1")
            .and_then(|mut s| s.query_map(params![eid], |r| r.get::<_, String>(0)).map(|it| it.flatten().collect()))
            .unwrap_or_default();
        for n in list.iter().filter_map(Value::as_str).take(MAX_NOTES) {
            let text: String = n.trim().chars().take(MAX_NOTE_CHARS).collect();
            if text.is_empty() || have.iter().any(|h| h.trim() == text) {
                continue;
            }
            use rusqlite::types::Value as Sql;
            if let Some(id) = crate::orm::insert(db, "entity_notes", &[("entity_id", Sql::Integer(*eid)), ("author_id", Sql::Integer(user_id)), ("content", Sql::Text(text)), ("visible_to_players", Sql::Integer(0)), ("content_is_html", Sql::Integer(0))]) {
                made.push(id);
            }
        }
    }
    made
}
