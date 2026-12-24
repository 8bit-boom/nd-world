//! Drafts (TH-12): an import, paste or preset from the theme page is kept here, one per world and person, until it is applied or discarded. Nothing a player can
//! ask for reads this table: the layout and the draft style sheet take it only for a theme manager asking with `theme_preview=1`, and only their own row.
//! Pictures a draft names are kept by [`super::assets::sweep`].

use super::schema::{notes_value, Note};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub struct Draft {
    pub theme_json: String,
    /// `None` leaves the world's accent as it is.
    pub accent: Option<String>,
    /// The live look when the draft was made, so that Apply can tell whether it changed since.
    pub base_hash: String,
    pub updated_at: i64,
    pub summary: String,
    pub notes: Value,
}

/// A fingerprint of the world's live theme and accent.
pub fn base_hash(db: &Connection, world_id: i64) -> String {
    let (theme, accent): (Option<String>, Option<String>) = db.query_row("SELECT theme_json, accent FROM worlds WHERE id = ?1", [world_id], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten().unwrap_or_default();
    let mut h = Sha256::new();
    h.update(theme.unwrap_or_default().as_bytes());
    h.update([0]);
    h.update(accent.unwrap_or_default().as_bytes());
    h.finalize().iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Puts a draft in place of this person's earlier one for this world.
pub fn save(db: &Connection, world_id: i64, user_id: i64, theme_json: &str, accent: Option<&str>, summary: &str, notes: &[Note], now: i64) -> rusqlite::Result<()> {
    let _ = crate::startup::ensure_theme_tables(db);
    db.execute(
        "INSERT INTO world_theme_drafts (world_id, user_id, theme_json, accent, base_hash, updated_at, summary, notes_json) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(world_id, user_id) DO UPDATE SET theme_json = ?3, accent = ?4, base_hash = ?5, updated_at = ?6, summary = ?7, notes_json = ?8",
        rusqlite::params![world_id, user_id, theme_json, accent, base_hash(db, world_id), now, summary, notes_value(notes).to_string()],
    )
    .map(|_| ())
}

pub fn load(db: &Connection, world_id: i64, user_id: i64) -> Option<Draft> {
    db.query_row(
        "SELECT theme_json, accent, base_hash, updated_at, summary, notes_json FROM world_theme_drafts WHERE world_id = ?1 AND user_id = ?2",
        [world_id, user_id],
        |r| {
            Ok(Draft {
                theme_json: r.get(0)?,
                accent: r.get(1)?,
                base_hash: r.get(2)?,
                updated_at: r.get(3)?,
                summary: r.get(4)?,
                notes: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or(json!([])),
            })
        },
    )
    .ok()
}

/// Puts back the live look a draft was started from (TH-25: saving again from the editor does not move it).
pub fn rebase(db: &Connection, world_id: i64, user_id: i64, base: &str) {
    let _ = db.execute("UPDATE world_theme_drafts SET base_hash = ?3 WHERE world_id = ?1 AND user_id = ?2", rusqlite::params![world_id, user_id, base]);
}

pub fn delete(db: &Connection, world_id: i64, user_id: i64) {
    let _ = db.execute("DELETE FROM world_theme_drafts WHERE world_id = ?1 AND user_id = ?2", [world_id, user_id]);
}

/// The site GM, or the owner of this world.
pub fn manages(db: &Connection, world_id: i64, user_id: i64, is_gm: bool) -> bool {
    is_gm || db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [world_id, user_id], |r| r.get::<_, String>(0)).is_ok_and(|r| r == "owner")
}

/// How many accounts see this world's look: its members and the site GMs.
pub fn people(db: &Connection, world_id: i64) -> i64 {
    db.query_row("SELECT COUNT(*) FROM users u WHERE u.is_gm = 1 OR EXISTS (SELECT 1 FROM world_memberships m WHERE m.world_id = ?1 AND m.user_id = u.id)", [world_id], |r| r.get(0)).unwrap_or(0)
}
