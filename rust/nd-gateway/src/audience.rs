//! One audience filter for everything a player may be shown of an entity (docs/IMPORT_PLAN.md EX-01).
//!
//! The entity page, its hover preview, the Markdown downloads and every archive export go through these functions, so a player copy can never be
//! looser than what a player sees on screen. The rules themselves live in `nd_perm` (`gmonly::strip_gm_only`, `sections::section_level`) and
//! `entity_media`; this module is the single place that decides which of them applies to which viewer.

use rusqlite::Connection;
use serde_json::{Map, Value};

/// Who is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewer {
    /// The GM: everything.
    Gm,
    /// Any player at the table, with no personal grants: `[for=ID]` blocks are removed and `entity_player_access` is ignored. What a player copy of an
    /// export carries (docs/IMPORT_PLAN.md OD-12: "as player X" comes later).
    Table,
    /// One signed-in player (or assistant): their own `[for=ID]` blocks and their personal grants count.
    Player(i64),
}

impl Viewer {
    pub fn is_gm(self) -> bool {
        self == Viewer::Gm
    }

    fn user_id(self) -> Option<i64> {
        match self {
            Viewer::Player(id) => Some(id),
            _ => None,
        }
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|i| i != 0).or_else(|| n.as_f64().map(|f| f != 0.0)).unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty() && s != "0",
        _ => false,
    }
}

/// May this viewer see the entity at all? `w` is the entity's world row, `e` the entity row. A member only (for a signed-in player), the kind's section
/// not `none`, and the entity marked visible (or granted to this player). The GM sees everything.
pub fn can_see_entity(db: &Connection, w: &Map<String, Value>, e: &Map<String, Value>, viewer: Viewer) -> bool {
    if viewer.is_gm() {
        return true;
    }
    let Some(wid) = e.get("world_id").and_then(Value::as_i64) else { return false };
    let Some(id) = e.get("id").and_then(Value::as_i64) else { return false };
    let kind = e.get("kind").and_then(Value::as_str).unwrap_or("");
    let mut role = "player".to_string();
    if let Viewer::Player(uid) = viewer {
        let Ok(r) = db.query_row("SELECT role FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, uid], |r| r.get::<_, Option<String>>(0)) else { return false };
        if matches!(r.as_deref(), Some("assistant") | Some("owner")) {
            role = "assistant".into();
        }
    }
    let s = |k: &str| w.get(k).and_then(Value::as_str);
    match nd_perm::sections::section_level(false, Some(&role), s("section_access_json"), s("custom_kinds_json"), &format!("kind_{kind}")) {
        Some(level) if level != "none" => {}
        _ => return false,
    }
    if truthy(e.get("visible_to_players")) {
        return true;
    }
    match viewer {
        Viewer::Player(uid) => db.query_row("SELECT 1 FROM entity_player_access WHERE entity_id = ?1 AND user_id = ?2", [id, uid], |_| Ok(())).is_ok(),
        _ => false,
    }
}

/// A text as this viewer may read it: `[gmonly]` blocks removed (and `[for=]` blocks that are not theirs, `[reveal=]` blocks not due). `None` means the
/// text could not be filtered safely (non-ASCII digits in a marker): the caller leaves it out, never passes it through.
pub fn text_for(text: &str, viewer: Viewer) -> Option<String> {
    if viewer.is_gm() || text.is_empty() {
        return Some(text.to_string());
    }
    nd_perm::gmonly::strip_gm_only(text, viewer.user_id(), nd_render::now_minute())
}

/// A signed-in page's viewer.
pub fn of(is_gm: bool, user_id: i64) -> Viewer {
    if is_gm {
        Viewer::Gm
    } else {
        Viewer::Player(user_id)
    }
}

/// What to store when `viewer`, whose edit form held the filtered copy of `old`, saves `sent`. An untouched field keeps `old` byte for byte.
/// An edited one gets the hidden blocks back: each empty `[redacted]` pair the form held is the original passage again (in order; one that was
/// deleted goes to the end), and `[gmonly]` / `[for=]` / `[reveal=]` blocks are added at the end.
pub fn keep_unshown(old: &str, sent: &str, viewer: Viewer) -> String {
    if viewer.is_gm() {
        return sent.to_string();
    }
    let plain = |s: &str| s.replace("\r\n", "\n").trim().to_string();
    if text_for(old, viewer).is_some_and(|shown| plain(&shown) == plain(sent)) {
        return old.to_string();
    }
    static REDACTED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let redacted = REDACTED.get_or_init(|| regex::Regex::new(r"(?si)\[redacted\].*?\[/redacted\]").expect("a fixed pattern"));
    // blocks already inside a hidden block come back with that block
    let outside = crate::world_workbench::drafts::hidden_blocks().replace_all(old, "");
    let mut passages = redacted.find_iter(&outside).map(|m| m.as_str()).filter(|m| m.len() > "[redacted][/redacted]".len());
    let mut text = String::new();
    let mut rest = sent;
    while let Some(at) = rest.find("[redacted][/redacted]") {
        let Some(passage) = passages.next() else { break };
        text.push_str(&rest[..at]);
        text.push_str(passage);
        rest = &rest[at + "[redacted][/redacted]".len()..];
    }
    text.push_str(rest);
    for passage in passages {
        text = format!("{}\n\n{passage}", text.trim_end());
    }
    crate::world_workbench::drafts::keep_hidden(old, &text).0
}

/// [`text_for`] on the named columns of a database row. A text that cannot be filtered safely is emptied, never passed through.
pub fn clean_row(row: &mut Map<String, Value>, viewer: Viewer, columns: &[&str]) {
    if viewer.is_gm() {
        return;
    }
    for k in columns {
        if let Some(Value::String(s)) = row.get(*k) {
            let t = text_for(s, viewer).unwrap_or_default();
            row.insert((*k).to_string(), Value::String(t));
        }
    }
}

/// [`clean_row`] over a list of rows.
pub fn clean_rows(rows: &mut [Value], viewer: Viewer, columns: &[&str]) {
    for r in rows.iter_mut() {
        if let Value::Object(o) = r {
            clean_row(o, viewer, columns);
        }
    }
}

/// [`clean_row`] for a column holding JSON text (a table's entries, a list of loot): every string inside is filtered.
pub fn clean_json_column(row: &mut Map<String, Value>, viewer: Viewer, columns: &[&str]) {
    if viewer.is_gm() {
        return;
    }
    for k in columns {
        if let Some(Value::String(s)) = row.get(*k) {
            let t = serde_json::from_str::<Value>(s).map(|v| value_text_for(&v, viewer).to_string()).unwrap_or_default();
            row.insert((*k).to_string(), Value::String(t));
        }
    }
}

/// `AND ...` for a query over `entities` (`alias` is "entities." or "e." or empty): the ones this viewer may know exist.
pub fn seen_entities_sql(alias: &str, viewer: Viewer) -> String {
    match viewer {
        Viewer::Gm => String::new(),
        Viewer::Table => format!(" AND {alias}visible_to_players IS NOT 0"),
        Viewer::Player(uid) => format!(" AND ({alias}visible_to_players IS NOT 0 OR {alias}id IN (SELECT entity_id FROM entity_player_access WHERE user_id = {uid}))"),
    }
}

/// The ids of a world's entities this viewer may know exist. `None` for the GM (every one).
pub fn seen_entity_ids(db: &Connection, world_id: i64, viewer: Viewer) -> Option<std::collections::HashSet<i64>> {
    if viewer.is_gm() {
        return None;
    }
    let sql = format!("SELECT id FROM entities WHERE world_id = ?1{}", seen_entities_sql("", viewer));
    let ids = db.prepare_cached(&sql).and_then(|mut st| st.query_map([world_id], |r| r.get::<_, i64>(0))?.collect::<Result<_, _>>());
    Some(ids.unwrap_or_default())
}

/// A custom-field value (or a board's nodes, a list of cards ...) with every text inside it filtered.
pub fn value_text_for(v: &Value, viewer: Viewer) -> Value {
    if viewer.is_gm() {
        return v.clone();
    }
    value_for(v, viewer).unwrap_or(Value::Null)
}

/// The notes of an entity this viewer may read, content already filtered. `None` when a note's text could not be filtered.
pub fn notes_for(db: &Connection, entity_id: i64, viewer: Viewer) -> Option<Vec<Map<String, Value>>> {
    let vis = if viewer.is_gm() { "" } else { " AND visible_to_players IS 1" };
    let mut st = db.prepare_cached(&format!("SELECT * FROM entity_notes WHERE entity_id = ?1{vis} ORDER BY created_at, id")).ok()?;
    let mut notes = st.query_map([entity_id], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    for n in notes.iter_mut() {
        if let Some(Value::String(c)) = n.get("content").cloned() {
            n.insert("content".into(), Value::String(text_for(&c, viewer)?));
        }
    }
    Some(notes)
}

/// The pictures of an entity page this viewer may see (`entity_media::page_pictures`: kept pictures marked visible, the portrait, the ones written in the
/// body and notes). `body` and `note_texts` must already be filtered for this viewer.
pub fn pictures_for(entity: &Map<String, Value>, body: &str, note_texts: &[String], viewer: Viewer) -> Option<Vec<Map<String, Value>>> {
    crate::entity_media::page_pictures(entity, body, note_texts, viewer.is_gm())
}

/// The audio and video clips attached to an entity this viewer may see.
pub struct Clips {
    pub audio: Vec<Map<String, Value>>,
    pub video: Vec<Map<String, Value>>,
}

pub fn clips_for(db: &Connection, entity_id: i64, world_id: i64, viewer: Viewer) -> Option<Clips> {
    let gm = viewer.is_gm();
    Some(Clips {
        audio: crate::entity_media::attached(db, "audio_clips", entity_id, world_id, gm)?,
        video: crate::entity_media::attached(db, "video_clips", entity_id, world_id, gm)?,
    })
}

/// One custom-field value for this viewer: strings are filtered, lists and objects are filtered inside; a string that cannot be filtered safely is dropped.
fn value_for(v: &Value, viewer: Viewer) -> Option<Value> {
    match v {
        Value::String(s) => text_for(s, viewer).map(Value::String),
        Value::Array(a) => Some(Value::Array(a.iter().filter_map(|x| value_for(x, viewer)).collect())),
        Value::Object(o) => Some(Value::Object(o.iter().filter_map(|(k, x)| value_for(x, viewer).map(|y| (k.clone(), y))).collect())),
        other => Some(other.clone()),
    }
}

/// The custom fields of an entity (`custom_fields_json`) as this viewer may read them.
pub fn fields_for(fields: &Map<String, Value>, viewer: Viewer) -> Map<String, Value> {
    if viewer.is_gm() {
        return fields.clone();
    }
    fields.iter().filter_map(|(k, v)| value_for(v, viewer).map(|x| (k.clone(), x))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_for_strips_gm_blocks_and_keeps_the_rest() {
        let t = "open [gmonly]secret[/gmonly] [for=999]mine[/for] end";
        assert_eq!(text_for(t, Viewer::Gm).as_deref(), Some(t));
        let table = text_for(t, Viewer::Table).unwrap();
        assert!(!table.contains("secret") && !table.contains("mine") && !table.contains("[for"), "{table}");
        assert!(table.contains("open") && table.contains("end"));
        assert!(!text_for(t, Viewer::Player(5)).unwrap().contains("secret"));
        assert!(!text_for(t, Viewer::Player(5)).unwrap().contains("mine"));
        assert!(text_for(t, Viewer::Player(999)).unwrap().contains("mine"), "a [for=] block is for its player");
    }

    #[test]
    fn fields_are_filtered_inside_lists_and_objects() {
        let f = json!({"a": "ok [gmonly]no[/gmonly]", "n": 3, "l": [{"x": "[gmonly]no[/gmonly]y"}, "z[gmonly]q[/gmonly]"]});
        let out = fields_for(f.as_object().unwrap(), Viewer::Table);
        let s = Value::Object(out).to_string();
        assert!(!s.contains("gmonly") && !s.contains("no\"") && s.contains("ok") && s.contains('3'), "{s}");
        assert_eq!(fields_for(f.as_object().unwrap(), Viewer::Gm), *f.as_object().unwrap());
    }
}
