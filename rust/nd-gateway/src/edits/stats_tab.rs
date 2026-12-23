//! The Stats tab of a character or creature page (`POST /api/entity/{id}/stats`).
//!
//! The values live in the entity's `custom_fields_json` under the Stat Block keys, which is where the map's creature
//! tokens and the combat tracker already read them (`combat::entity_combatant`). No template is attached: an entity
//! keeps whatever template it has, and these keys ride beside its fields (the editor keeps them, `keep_stats`).

use super::*;
use super::entity_links::{content_editor, world_entity};

/// The keys the Stats tab owns; `health`, `armor` and `speed` are what a fight reads.
pub(crate) const STAT_KEYS: [&str; 7] = ["health", "armor", "speed", "attackPool", "defensePool", "abilities", "extra_stats"];
const ROWS: usize = 60;

pub(crate) fn has_stats_tab(kind: &str) -> bool {
    matches!(kind, "character" | "creature")
}

/// An entity save from the editor carries only the fields of the chosen template: stats the form did not send stay.
pub(super) fn keep_stats(old: Option<&str>, new: &str) -> Option<String> {
    let old: Map<String, Value> = serde_json::from_str(old?).ok()?;
    let mut sent: Map<String, Value> = serde_json::from_str(new).ok()?;
    let mut kept = false;
    for key in STAT_KEYS {
        if let (false, Some(v)) = (sent.contains_key(key), old.get(key)) {
            sent.insert(key.into(), v.clone());
            kept = true;
        }
    }
    kept.then(|| nd_render::py_dumps(&Value::Object(sent)))
}

fn refuse(msg: &str) -> Option<Response<Body>> {
    Response::builder()
        .status(StatusCode::BAD_REQUEST)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-nd-served-by", "gateway")
        .body(Body::from(json!({"detail": msg}).to_string()))
        .ok()
}

fn text_of(v: Option<&Value>, max: usize) -> String {
    let s = match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    s.trim().chars().take(max).collect()
}

/// `[{a, b}]` rows with empty ones left out
fn rows_of(v: &Value, a: &str, b: &str, a_max: usize, b_max: usize) -> Vec<Value> {
    v.as_array()
        .map(|list| {
            list.iter()
                .take(ROWS)
                .filter_map(|r| {
                    let (x, y) = (text_of(r.get(a), a_max), text_of(r.get(b), b_max));
                    (!x.is_empty() || !y.is_empty()).then(|| json!({a: x, b: y}))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Only the keys in the body change; an empty value takes its key out.
pub(super) fn entity_stats(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let b = c.json()?;
    if !content_editor(c) {
        return None;
    }
    let e = world_entity(c, ids[0])?;
    if !has_stats_tab(e.get("kind").and_then(|v| v.as_str()).unwrap_or("")) {
        return refuse("Only characters and creatures have a Stats tab");
    }
    let raw = e.get("custom_fields_json").and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or("{}");
    let Ok(Value::Object(mut fields)) = serde_json::from_str::<Value>(raw) else {
        return refuse("This entity's custom fields are not readable");
    };
    for key in STAT_KEYS {
        let Some(sent) = b.get(key) else { continue };
        let value = match key {
            "health" | "armor" => {
                let t = text_of(Some(sent), 40);
                if !t.is_empty() && !(t.len() <= 5 && t.bytes().all(|d| d.is_ascii_digit())) {
                    return refuse(if key == "health" { "HP must be a whole number from 0 to 99999" } else { "Armor must be a whole number from 0 to 99999" });
                }
                Value::String(t)
            }
            "abilities" => Value::Array(rows_of(sent, "name", "effect", 120, 2000)),
            "extra_stats" => Value::Array(rows_of(sent, "name", "value", 60, 400)),
            _ => Value::String(text_of(Some(sent), 80)),
        };
        if value.as_str() == Some("") || value.as_array().is_some_and(|a| a.is_empty()) {
            fields.remove(key);
        } else {
            fields.insert(key.into(), value);
        }
    }
    let text = nd_render::py_dumps(&Value::Object(fields.clone()));
    orm::update(&c.db, "entities", ids[0], &[("custom_fields_json", s(&text))])?;
    json_response(&json!({"ok": true, "fields": Value::Object(fields)}))
}
