//! Folders and tags for the pictures, audio and video kept on an entity's Media tab. A folder is a name (`/` nests: "Maps/Handouts"); tags are
//! short words. Both live in `entity_media_meta`, keyed by (entity, kind, ref) where ref is a picture's uid or a clip's id, so the picture list
//! itself (and the clips' libraries) stay as they were.

use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::HashMap;

pub const MAX_TAGS: usize = 20;
const MAX_TAG: usize = 32;
const MAX_FOLDER: usize = 80;

fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A folder name: spaces squeezed, nested parts trimmed, no empty parts; "" for none.
pub fn clean_folder(s: &str) -> String {
    let parts: Vec<String> = s.split('/').map(squash).filter(|p| !p.is_empty()).collect();
    parts.join("/").chars().take(MAX_FOLDER).collect::<String>().trim_end_matches('/').to_string()
}

/// A list of tags from free text ("a, b; c") or an array: trimmed, no commas, one of each (ignoring case), at most MAX_TAGS.
pub fn clean_tags(v: &Value) -> Vec<String> {
    let raw: Vec<String> = match v {
        Value::String(s) => s.split(|c| c == ',' || c == ';' || c == '\n').map(str::to_string).collect(),
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        _ => vec![],
    };
    let mut out: Vec<String> = vec![];
    for t in raw {
        let t: String = squash(&t.replace(['|', ','], " ")).chars().take(MAX_TAG).collect();
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t) || o.to_lowercase() == t.to_lowercase()) {
            out.push(t);
        }
        if out.len() >= MAX_TAGS {
            break;
        }
    }
    out
}

fn split_stored(s: &str) -> Vec<String> {
    s.split('|').filter(|t| !t.is_empty()).map(str::to_string).collect()
}

/// (folder, tags) of every filed item of an entity, by (kind, ref).
pub fn load(db: &Connection, entity_id: i64) -> HashMap<(String, String), (String, Vec<String>)> {
    let mut out = HashMap::new();
    if let Ok(mut st) = db.prepare_cached("SELECT kind, ref, folder, tags FROM entity_media_meta WHERE entity_id = ?1") {
        if let Ok(rows) = st.query_map([entity_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))) {
            for (k, r, f, t) in rows.flatten() {
                out.insert((k, r), (f, split_stored(&t)));
            }
        }
    }
    out
}

/// Write one item's filing (a row with no folder and no tags is deleted).
pub fn store(db: &Connection, entity_id: i64, kind: &str, r: &str, folder: &str, tags: &[String]) -> Option<()> {
    if folder.is_empty() && tags.is_empty() {
        db.execute("DELETE FROM entity_media_meta WHERE entity_id = ?1 AND kind = ?2 AND ref = ?3", params![entity_id, kind, r]).ok()?;
    } else {
        db.execute("INSERT INTO entity_media_meta (entity_id, kind, ref, folder, tags) VALUES (?1, ?2, ?3, ?4, ?5)
                    ON CONFLICT(entity_id, kind, ref) DO UPDATE SET folder = excluded.folder, tags = excluded.tags",
            params![entity_id, kind, r, folder, tags.join("|")]).ok()?;
    }
    Some(())
}

/// What a bulk change does to one item's filing: `folder` (Some = set, "" = unfile), then tags replaced, added to, removed from.
pub struct Change {
    pub folder: Option<String>,
    pub set_tags: Option<Vec<String>>,
    pub add_tags: Vec<String>,
    pub remove_tags: Vec<String>,
}

pub fn apply(change: &Change, folder: &str, tags: &[String]) -> (String, Vec<String>) {
    let folder = change.folder.clone().unwrap_or_else(|| folder.to_string());
    let mut tags: Vec<String> = change.set_tags.clone().unwrap_or_else(|| tags.to_vec());
    for t in &change.add_tags {
        if tags.len() < MAX_TAGS && !tags.iter().any(|x| x.to_lowercase() == t.to_lowercase()) {
            tags.push(t.clone());
        }
    }
    tags.retain(|x| !change.remove_tags.iter().any(|r| r.to_lowercase() == x.to_lowercase()));
    (folder, tags)
}

/// Put `folder` and `tags` on every picture and clip of a Media tab value (`{pictures, audio, video}`).
pub fn decorate(db: &Connection, entity_id: i64, tab: &mut Value) {
    let meta = load(db, entity_id);
    let put = |item: &mut Value, kind: &str, key: String| {
        let (f, t) = meta.get(&(kind.to_string(), key)).cloned().unwrap_or_default();
        if let Some(o) = item.as_object_mut() {
            o.insert("folder".into(), json!(f));
            o.insert("tags".into(), json!(t));
        }
    };
    if let Some(a) = tab.get_mut("pictures").and_then(Value::as_array_mut) {
        for p in a {
            let uid = p.get("uid").and_then(Value::as_str).unwrap_or("").to_string();
            put(p, "image", uid);
        }
    }
    for (field, kind) in [("audio", "audio"), ("video", "video")] {
        if let Some(a) = tab.get_mut(field).and_then(Value::as_array_mut) {
            for c in a {
                let id = c.get("id").and_then(Value::as_i64).map(|i| i.to_string()).unwrap_or_default();
                put(c, kind, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_and_tags_are_cleaned() {
        assert_eq!(clean_folder("  Maps /  Handouts// "), "Maps/Handouts");
        assert_eq!(clean_folder("///"), "");
        assert_eq!(clean_tags(&json!("Door, door ; Ambient\nwind|x")), ["Door", "Ambient", "wind x"]);
        assert_eq!(clean_tags(&json!(["a", "A", " b "])), ["a", "b"]);
        assert_eq!(clean_tags(&json!(5)), Vec::<String>::new());
    }

    #[test]
    fn a_change_sets_adds_and_removes() {
        let c = Change { folder: Some("Scenes".into()), set_tags: None, add_tags: vec!["Night".into(), "door".into()], remove_tags: vec!["old".into()] };
        assert_eq!(apply(&c, "", &["Door".into(), "Old".into()]), ("Scenes".to_string(), vec!["Door".to_string(), "Night".to_string()]));
        let keep = Change { folder: None, set_tags: Some(vec![]), add_tags: vec![], remove_tags: vec![] };
        assert_eq!(apply(&keep, "X", &["a".into()]), ("X".to_string(), vec![]));
    }
}
