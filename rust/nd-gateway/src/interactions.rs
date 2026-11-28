//! Fixed, auditable player interactions for schematic maps.
//!
//! This module deliberately contains no route dispatch and no scripting
//! interface.  A caller may choose only from the enum below; the handlers then
//! validate the target and revision fields and record the operation.

use serde_json::{Map, Value};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Door,
    Break,
    MoveElement,
    BodyVisibility,
    SelfVisibility,
    DropItem,
    MoveToken,
    PickupItem,
    BuyItem,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Door => "door",
            Self::Break => "break",
            Self::MoveElement => "move-element",
            Self::BodyVisibility => "body-visibility",
            Self::SelfVisibility => "self-visibility",
            Self::DropItem => "drop-item",
            Self::MoveToken => "move-token",
            Self::PickupItem => "pickup-item",
            Self::BuyItem => "buy-item",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "door" => Some(Self::Door),
            "break" => Some(Self::Break),
            "move-element" => Some(Self::MoveElement),
            "body-visibility" => Some(Self::BodyVisibility),
            "self-visibility" => Some(Self::SelfVisibility),
            "drop-item" => Some(Self::DropItem),
            "move-token" => Some(Self::MoveToken),
            "pickup-item" => Some(Self::PickupItem),
            "buy-item" => Some(Self::BuyItem),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TargetKind {
    Wall,
    Element,
    Token,
    Character,
    Party,
    Loot,
    Merchant,
}

impl TargetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Wall => "wall",
            Self::Element => "element",
            Self::Token => "token",
            Self::Character => "character",
            Self::Party => "party",
            Self::Loot => "loot",
            Self::Merchant => "merchant",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Target {
    pub kind: TargetKind,
    pub id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Revisions {
    pub operation_id: Option<String>,
    pub scene_rev: Option<i64>,
    pub combat_rev: Option<i64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Replay {
    Fresh,
    Reused,
    Conflict,
}

pub fn parse_action(value: &str) -> Option<Action> {
    Action::parse(value)
}

pub fn fixed_action(value: &str) -> Option<Action> {
    Action::parse(value)
}

pub fn validate_operation_id(value: &Value) -> Option<Option<String>> {
    match value {
        Value::Null => Some(None),
        Value::String(s) if s.len() <= 96
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) =>
        {
            if s.is_empty() { Some(None) } else { Some(Some(s.clone())) }
        }
        _ => None,
    }
}

pub fn operation_id(body: &Map<String, Value>) -> Option<Option<String>> {
    for key in ["operation_id", "operationId", "op_id"] {
        if let Some(value) = body.get(key) {
            return validate_operation_id(value);
        }
    }
    Some(None)
}

pub fn exact_rev(body: &Map<String, Value>, keys: &[&str]) -> Option<Option<i64>> {
    for key in keys {
        if let Some(value) = body.get(*key) {
            return match value {
                Value::Number(n) if n.is_i64() => Some(n.as_i64()),
                _ => None,
            };
        }
    }
    Some(None)
}

pub fn revisions(body: &Map<String, Value>) -> Option<Revisions> {
    Some(Revisions {
        operation_id: operation_id(body)?,
        scene_rev: exact_rev(body, &["scene_rev", "rev", "scene_revision"])?,
        combat_rev: exact_rev(body, &["combat_rev", "combat_revision"])?,
    })
}

pub fn stale_scene(sent: Option<i64>, current: i64) -> bool {
    sent.is_some_and(|sent| sent != current)
}

pub fn stale_combat(sent: Option<i64>, current: i64) -> bool {
    sent.is_some_and(|sent| sent != current)
}

pub fn replay_state(
    stored_action: &str,
    stored_target_kind: &str,
    stored_target_id: &str,
    _stored_scene_rev: i64,
    action: Action,
    target: &Target,
    _scene_rev: i64,
) -> Replay {
    if stored_action != action.as_str()
        || stored_target_kind != target.kind.as_str()
        || stored_target_id != target.id
    {
        Replay::Conflict
    } else {
        Replay::Reused
    }
}

fn text_id(body: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(Value::String(value)) = body.get(*key) {
            let value = value.trim();
            if !value.is_empty() && value.len() <= 160
                && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn target_for(action: Action, body: &Map<String, Value>) -> Option<Target> {
    match action {
        Action::Door | Action::Break => {
            if let Some(id) = text_id(body, &["wall_id", "target_id"]) {
                return Some(Target { kind: TargetKind::Wall, id });
            }
            if let Some(id) = text_id(body, &["element_id", "body_id", "token_id"]) {
                return Some(Target { kind: TargetKind::Element, id });
            }
        }
        Action::MoveElement | Action::BodyVisibility => {
            if let Some(id) = text_id(body, &["element_id", "target_id", "token_id", "body_id"]) {
                return Some(Target { kind: TargetKind::Element, id });
            }
        }
        Action::SelfVisibility => {
            if let Some(id) = text_id(body, &["token_id", "element_id", "target_id", "body_id"]) {
                return Some(Target { kind: TargetKind::Token, id });
            }
            if body.contains_key("pc_id") {
                if let Some(id) = body.get("pc_id").and_then(Value::as_i64) {
                    return Some(Target { kind: TargetKind::Character, id: id.to_string() });
                }
            }
        }
        Action::DropItem => {
            if let Some(id) = text_id(body, &["lid", "loot_id", "item_id", "element_id"]) {
                return Some(Target { kind: TargetKind::Loot, id });
            }
            if let Some(name) = body.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(Target { kind: TargetKind::Loot, id: name.chars().take(120).collect() });
            }
        }
        Action::MoveToken => {
            if let Some(id) = text_id(body, &["token_id", "element_id", "target_id"]) {
                return Some(Target { kind: TargetKind::Token, id });
            }
        }
        Action::PickupItem => {
            if let Some(id) = text_id(body, &["token_id", "element_id", "target_id"]) {
                return Some(Target { kind: TargetKind::Loot, id });
            }
        }
        Action::BuyItem => {
            if let Some(token) = text_id(body, &["token_id", "merchant_id", "target_id"])
                .or_else(|| text_id(body, &["element_id"])) {
                let stock = text_id(body, &["stock_id", "item_id"]).unwrap_or_else(|| "*".to_string());
                return Some(Target { kind: TargetKind::Merchant, id: format!("{token}:{stock}") });
            }
        }
    }
    None
}

pub fn parse_target(action: Action, body: &Map<String, Value>) -> Option<Target> {
    target_for(action, body)
}

pub fn finite_json_number(value: Option<&Value>) -> Option<f64> {
    match value {
        Some(Value::Number(n)) => n.as_f64().filter(|n| n.is_finite()),
        _ => None,
    }
}

pub fn finite_target_position(body: &Map<String, Value>) -> Option<(f64, f64)> {
    let x = finite_json_number(body.get("x"))?;
    let y = finite_json_number(body.get("y"))?;
    Some((x, y))
}

pub fn operation_replay(
    has_stored: bool,
    stored_action: &str,
    stored_target_kind: &str,
    stored_target_id: &str,
    stored_scene_rev: i64,
    action: Action,
    target: &Target,
    scene_rev: i64,
) -> Replay {
    if !has_stored {
        Replay::Fresh
    } else {
        replay_state(stored_action, stored_target_kind, stored_target_id, stored_scene_rev, action, target, scene_rev)
    }
}

pub fn target_ids(elements: &[Value]) -> BTreeSet<String> {
    elements.iter().filter_map(|element| {
        element.as_object()?.get("id")?.as_str().map(str::to_string)
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fixed_actions_are_closed_and_do_not_accept_arbitrary_names() {
        assert_eq!(Action::parse("door"), Some(Action::Door));
        assert_eq!(Action::parse("move-element"), Some(Action::MoveElement));
        assert_eq!(Action::parse("eval"), None);
        assert_eq!(Action::parse("javascript"), None);
    }

    #[test]
    fn target_parsing_is_fixed_by_action() {
        let door = json!({"wall_id":"door-a"}).as_object().unwrap().clone();
        assert_eq!(target_for(Action::Door, &door), Some(Target { kind: TargetKind::Wall, id:"door-a".into() }));
        let item = json!({"element_id":"item-a"}).as_object().unwrap().clone();
        assert_eq!(target_for(Action::PickupItem, &item), Some(Target { kind: TargetKind::Loot, id:"item-a".into() }));
        assert_eq!(target_for(Action::MoveElement, &json!({}).as_object().unwrap().clone()), None);
    }

    #[test]
    fn stale_revisions_and_operation_replay_are_pure() {
        assert!(stale_scene(Some(3), 4));
        assert!(!stale_scene(Some(4), 4));
        assert!(!stale_scene(None, 4));
        let target = Target { kind: TargetKind::Wall, id:"d1".into() };
        assert_eq!(replay_state("door","wall","d1",7,Action::Door,&target,7), Replay::Reused);
        assert_eq!(replay_state("door","wall","d1",7,Action::Door,&target,99), Replay::Reused);
        assert_eq!(replay_state("break","wall","d1",7,Action::Door,&target,7), Replay::Conflict);
        assert_eq!(operation_replay(false,"","","",0,Action::Door,&target,7), Replay::Fresh);
    }

    #[test]
    fn operation_and_positions_accept_only_safe_numbers() {
        let body = json!({"operation_id":"op-1","scene_rev":7,"x":12.5,"y":20}).as_object().unwrap().clone();
        let rev = revisions(&body).unwrap();
        assert_eq!(rev.operation_id.as_deref(), Some("op-1"));
        assert_eq!(rev.scene_rev, Some(7));
        assert_eq!(finite_target_position(&body), Some((12.5, 20.0)));
        let bad = json!({"x":true,"y":20}).as_object().unwrap().clone();
        assert_eq!(finite_target_position(&bad), None);
    }
}
