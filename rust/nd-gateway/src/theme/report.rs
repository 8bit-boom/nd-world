//! The answer to the last theme import of a world (TH-02): what was applied and what was dropped, shown on the world settings page.

use super::schema::{notes_value, Note};
use rusqlite::Connection;
use serde_json::{json, Value};

pub fn save(db: &Connection, world_id: i64, user_id: i64, applied: bool, summary: &str, notes: &[Note], now: i64) {
    let _ = crate::startup::ensure_theme_tables(db);
    let _ = db.execute(
        "INSERT INTO world_theme_report (world_id, user_id, created_at, applied, summary, notes_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(world_id) DO UPDATE SET user_id = ?2, created_at = ?3, applied = ?4, summary = ?5, notes_json = ?6",
        rusqlite::params![world_id, user_id, now, i64::from(applied), summary, notes_value(notes).to_string()],
    );
}

/// Forgets the report of the last import: it says nothing about the look after a preset, a clear or a revert (TH-17 e).
pub fn clear(db: &Connection, world_id: i64) {
    let _ = db.execute("DELETE FROM world_theme_report WHERE world_id = ?1", [world_id]);
}

pub fn load(db: &Connection, world_id: i64) -> Option<Value> {
    db.query_row("SELECT applied, summary, notes_json, created_at FROM world_theme_report WHERE world_id = ?1", [world_id], |r| {
        let notes: Value = serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or(json!([]));
        Ok(json!({"applied": r.get::<_, i64>(0)? != 0, "summary": r.get::<_, String>(1)?, "notes": notes, "at": r.get::<_, i64>(3)?}))
    })
    .ok()
}
