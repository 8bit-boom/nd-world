//! Undo for themes (TH-05): every apply, preset, clear and revert first stores the world's old look; the newest `THEME_HISTORY_KEEP` are kept, and besides them
//! the first look the world had without a theme.

use super::limits::THEME_HISTORY_KEEP;
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

fn name_of(theme_json: &Option<String>) -> String {
    theme_json
        .as_deref()
        .and_then(|t| serde_json::from_str::<Value>(t).ok())
        .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Untitled".to_string())
}

/// Stores the world's current theme and accent. `action` says what is about to replace it ("import", "preset Gothic", "clear", "revert").
pub fn push(db: &Connection, world_id: i64, user_id: i64, action: &str, now: i64) {
    let _ = crate::startup::ensure_theme_tables(db);
    let cur: Option<(Option<String>, Option<String>)> = db.query_row("SELECT theme_json, accent FROM worlds WHERE id = ?1", [world_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    let Some((theme, accent)) = cur else { return };
    let theme = theme.filter(|t| !t.trim().is_empty());
    let newest: Option<(Option<String>, Option<String>)> =
        db.query_row("SELECT theme_json, accent FROM world_theme_history WHERE world_id = ?1 ORDER BY id DESC LIMIT 1", [world_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    if newest.as_ref() == Some(&(theme.clone(), accent.clone())) {
        return;
    }
    let was = if theme.is_some() { name_of(&theme) } else { "Default look".to_string() };
    let label: String = format!("{was} — replaced by {action}").chars().take(160).collect();
    // the first look without a theme is pinned: it holds the accent Clear goes back to, and it is not counted among the newest ones (TH-17 e)
    let pinned = theme.is_none() && db.query_row("SELECT COUNT(*) FROM world_theme_history WHERE world_id = ?1 AND pinned = 1", [world_id], |r| r.get::<_, i64>(0)).is_ok_and(|n| n == 0);
    let _ = db.execute(
        "INSERT INTO world_theme_history (world_id, created_at, user_id, label, theme_json, accent, pinned) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![world_id, now, user_id, label, theme, accent, i64::from(pinned)],
    );
    let _ = db.execute(
        "DELETE FROM world_theme_history WHERE world_id = ?1 AND pinned = 0 AND id NOT IN (SELECT id FROM world_theme_history WHERE world_id = ?1 AND pinned = 0 ORDER BY id DESC LIMIT ?2)",
        rusqlite::params![world_id, THEME_HISTORY_KEEP as i64],
    );
}

/// The saved looks of a world, newest first, for the "Revert to …" list.
pub fn list(db: &Connection, world_id: i64) -> Vec<Value> {
    let Ok(mut st) = db.prepare("SELECT id, label, datetime(created_at, 'unixepoch'), accent FROM world_theme_history WHERE world_id = ?1 ORDER BY id DESC") else { return vec![] };
    st.query_map([world_id], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "label": r.get::<_, String>(1)?, "at": r.get::<_, String>(2)?, "accent": r.get::<_, Option<String>>(3)?})))
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
}

/// One saved look of THIS world: (theme_json, accent).
pub fn get(db: &Connection, world_id: i64, id: i64) -> Option<(Option<String>, Option<String>)> {
    db.query_row("SELECT theme_json, accent FROM world_theme_history WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, world_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten()
}

/// The accent the world had before its first theme, when history knows it: the newest saved look that had no theme.
pub fn accent_before_themes(db: &Connection, world_id: i64) -> Option<String> {
    db.query_row("SELECT accent FROM world_theme_history WHERE world_id = ?1 AND (theme_json IS NULL OR theme_json = '') AND accent IS NOT NULL ORDER BY id DESC LIMIT 1", [world_id], |r| r.get::<_, String>(0)).optional().ok().flatten()
}
