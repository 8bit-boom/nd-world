//! The folder mapping profile (docs/IMPORT_PLAN.md IM-24): which kind, tags and target folder the GM gave to the folders of an archive. The mapping confirmed
//! when a batch is started is saved as the world's profile (`archive_import_profiles`, name `default`) and offered again, filled in and editable, in the next
//! dialog. It only steers notes read without the AI (`structured.rs`): a note's own frontmatter `kind` still wins.
use rusqlite::{params, Connection};
use serde_json::{json, Value};

pub const DEFAULT_NAME: &str = "default";
/// Rows kept in a profile (the dialog lists at most this many folders).
pub const MAX_ROWS: usize = 100;
const MAX_TAGS: usize = 12;

/// One folder of the archive: `folder` is its path inside the archive (empty = the archive's top level).
#[derive(Debug, Clone, PartialEq)]
pub struct MapRow {
    pub folder: String,
    pub kind: String,
    pub tags: Vec<String>,
    /// where the entities go in the world (empty = keep the folder they came from)
    pub to_folder: String,
}

impl MapRow {
    pub fn is_empty(&self) -> bool {
        self.kind.is_empty() && self.tags.is_empty() && self.to_folder.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({"folder": self.folder, "kind": self.kind, "tags": self.tags, "to_folder": self.to_folder})
    }
}

fn clip(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// The rows of a `folder_map` the dialog sent: trimmed, bounded, rows that set nothing dropped, the same folder once.
pub fn clean(v: &Value) -> Vec<MapRow> {
    let mut out: Vec<MapRow> = vec![];
    for r in v.as_array().into_iter().flatten().take(MAX_ROWS * 2) {
        let folder = clip(r["folder"].as_str().unwrap_or("").trim_matches('/'), 300);
        let tags: Vec<String> = match &r["tags"] {
            Value::Array(a) => a.iter().filter_map(Value::as_str).map(|t| t.to_string()).collect(),
            Value::String(s) => s.split(',').map(str::to_string).collect(),
            _ => vec![],
        }
        .iter()
        .map(|t| clip(t.trim().trim_start_matches('#'), 40).to_lowercase())
        .filter(|t| !t.is_empty())
        .take(MAX_TAGS)
        .collect();
        let row = MapRow { folder, kind: clip(r["kind"].as_str().unwrap_or(""), 40), tags, to_folder: clip(r["to_folder"].as_str().unwrap_or("").trim_matches('/'), 200) };
        if row.is_empty() || out.iter().any(|x| x.folder.to_lowercase() == row.folder.to_lowercase()) {
            continue;
        }
        out.push(row);
        if out.len() >= MAX_ROWS {
            break;
        }
    }
    out
}

pub fn ensure_table(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS archive_import_profiles (
            world_id INTEGER NOT NULL, name TEXT NOT NULL DEFAULT 'default', mapping_json TEXT NOT NULL DEFAULT '[]', updated_at INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (world_id, name));",
    )
    .is_ok()
}

pub fn load(db: &Connection, wid: i64, name: &str) -> Vec<MapRow> {
    db.query_row("SELECT mapping_json FROM archive_import_profiles WHERE world_id=?1 AND name=?2", params![wid, name], |r| r.get::<_, String>(0))
        .ok()
        .map(|t| clean(&serde_json::from_str::<Value>(&t).unwrap_or(json!([]))))
        .unwrap_or_default()
}

/// Remember the mapping as the world's profile. An empty mapping clears it.
pub fn save(db: &Connection, wid: i64, name: &str, rows: &[MapRow], now: i64) {
    if rows.is_empty() {
        let _ = db.execute("DELETE FROM archive_import_profiles WHERE world_id=?1 AND name=?2", params![wid, name]);
        return;
    }
    let json = Value::Array(rows.iter().map(MapRow::to_json).collect()).to_string();
    let _ = db.execute(
        "INSERT INTO archive_import_profiles (world_id, name, mapping_json, updated_at) VALUES (?1,?2,?3,?4) ON CONFLICT(world_id, name) DO UPDATE SET mapping_json=excluded.mapping_json, updated_at=excluded.updated_at",
        params![wid, name, json, now],
    );
}

/// The rows that apply to a note in `folder`: every row whose folder is that folder or above it, the deepest first. A row for the top level (empty folder) applies to all.
pub fn applicable<'a>(rows: &'a [MapRow], folder: &str) -> Vec<&'a MapRow> {
    let f = folder.trim_matches('/').to_lowercase();
    let mut v: Vec<&MapRow> = rows.iter().filter(|r| {
        let rf = r.folder.to_lowercase();
        rf.is_empty() || f == rf || f.starts_with(&format!("{rf}/"))
    }).collect();
    v.sort_by_key(|r| std::cmp::Reverse(r.folder.len()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_bounds_dedupes_and_drops_empty_rows() {
        let v = json!([
            {"folder": "/Персонажи/", "kind": "character", "tags": "NPC, #Crew,,", "to_folder": "Cast/"},
            {"folder": "персонажи", "kind": "creature"},
            {"folder": "Nothing"},
            {"folder": "", "tags": ["all"]},
            "junk"
        ]);
        let rows = clean(&v);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0], MapRow { folder: "Персонажи".into(), kind: "character".into(), tags: vec!["npc".into(), "crew".into()], to_folder: "Cast".into() });
        assert_eq!(rows[1].folder, "");
        assert!(clean(&json!("x")).is_empty());
    }

    #[test]
    fn the_deepest_row_comes_first_and_the_top_level_row_applies_to_all() {
        let rows = clean(&json!([{"folder": "", "tags": ["all"]}, {"folder": "A", "kind": "place"}, {"folder": "A/B", "kind": "character"}, {"folder": "C", "kind": "item"}]));
        let hit: Vec<&str> = applicable(&rows, "a/b/c").iter().map(|r| r.folder.as_str()).collect();
        assert_eq!(hit, vec!["A/B", "A", ""]);
        assert_eq!(applicable(&rows, "AB").len(), 1, "A is not a parent of AB");
    }
}
