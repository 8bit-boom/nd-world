//! Fixed private player/player and player/GM interactions.
//!
//! This module deliberately has no scripting or plugin interface.  The only
//! kinds are whisper, trade, and secret_roll.  Bodies stay private: the audit
//! table records metadata only, never P2P text, trade details, or dice results.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, Response, StatusCode, Uri};
use rand::Rng;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::orm;
use crate::writes;

pub const MAX_TEXT: usize = 2000;
pub const MAX_ITEMS: usize = 32;
pub const MAX_OPERATION_ID: usize = 96;
pub const PRESENCE_SECONDS: u64 = 300;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Whisper,
    Trade,
    SecretRoll,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Whisper => "whisper",
            Self::Trade => "trade",
            Self::SecretRoll => "secret_roll",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "whisper" => Some(Self::Whisper),
            "trade" => Some(Self::Trade),
            "secret_roll" => Some(Self::SecretRoll),
            _ => None,
        }
    }

    pub fn parse_optional(value: Option<&Value>) -> Option<Self> {
        value.and_then(Value::as_str).and_then(Self::parse)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Pending,
    Queued,
    Claimed,
    Delivered,
    Read,
    Responded,
    Accepted,
    Declined,
    Cancelled,
    Completed,
    Resolved,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Queued => "queued",
            Self::Claimed => "claimed",
            Self::Delivered => "delivered",
            Self::Read => "read",
            Self::Responded => "responded",
            Self::Accepted => "accepted",
            Self::Declined => "declined",
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::Resolved => "resolved",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "queued" => Some(Self::Queued),
            "claimed" => Some(Self::Claimed),
            "delivered" => Some(Self::Delivered),
            "read" => Some(Self::Read),
            "responded" => Some(Self::Responded),
            "accepted" => Some(Self::Accepted),
            "declined" => Some(Self::Declined),
            "cancelled" => Some(Self::Cancelled),
            "completed" => Some(Self::Completed),
            "resolved" => Some(Self::Resolved),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Replay {
    Fresh,
    Reused,
    Conflict,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Create,
    Read,
    Ack,
    Respond,
    Cancel,
    Accept,
    Decline,
    Claim,
    Release,
    Resolve,
    Presence,
}

impl Action {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Read => "read",
            Self::Ack => "ack",
            Self::Respond => "respond",
            Self::Cancel => "cancel",
            Self::Accept => "accept",
            Self::Decline => "decline",
            Self::Claim => "claim",
            Self::Release => "release",
            Self::Resolve => "resolve",
            Self::Presence => "presence",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Revisions {
    pub operation_id: Option<String>,
    pub revision: Option<i64>,
    pub world_revision: Option<i64>,
    pub group_revision: Option<i64>,
    pub combat_revision: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TradeItem {
    pub lid: Option<String>,
    pub index: Option<i64>,
    pub name: Option<String>,
    pub qty: i64,
}

impl TradeItem {
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        if let Some(lid) = &self.lid {
            m.insert("lid".into(), json!(lid));
        }
        if let Some(index) = self.index {
            m.insert("index".into(), json!(index));
        }
        if let Some(name) = &self.name {
            m.insert("name".into(), json!(name));
        }
        m.insert("qty".into(), json!(self.qty));
        Value::Object(m)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Payload {
    Whisper {
        text: String,
        character_id: Option<i64>,
    },
    Trade {
        party_id: Option<i64>,
        from_character_id: Option<i64>,
        to_character_id: Option<i64>,
        offered: Vec<TradeItem>,
        requested: Vec<TradeItem>,
    },
    SecretRoll {
        notation: String,
        label: String,
        character_id: Option<i64>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ValidatedCreate {
    pub kind: Kind,
    pub operation_id: String,
    pub revision: i64,
    pub world_revision: Option<i64>,
    pub group_revision: Option<i64>,
    pub combat_revision: Option<i64>,
    pub allow_queued: bool,
    pub target_user_id: Option<i64>,
    pub to_gm: bool,
    pub party_id: Option<i64>,
    pub payload: Payload,
}

/// A replay is reused only if the same operation ID is paired with the same
/// kind and payload hash.
pub fn replay_state(
    stored_kind: &str,
    stored_payload_hash: &str,
    kind: Kind,
    payload_hash: &str,
) -> Replay {
    if stored_kind != kind.as_str() {
        Replay::Conflict
    } else if stored_payload_hash != payload_hash {
        Replay::Conflict
    } else {
        Replay::Reused
    }
}

pub fn stale_revision(sent: Option<i64>, current: i64) -> bool {
    sent.is_some_and(|sent| sent != current)
}

pub fn validate_operation_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_OPERATION_ID
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

pub fn operation_id_from(body: &Map<String, Value>) -> Option<String> {
    for key in ["operation_id", "operationId", "op_id"] {
        if let Some(Value::String(value)) = body.get(key) {
            let value = value.trim();
            if validate_operation_id(value) {
                return Some(value.to_string());
            }
        }
    }
    None
}

fn exact_i64(body: &Map<String, Value>, keys: &[&str]) -> Option<Option<i64>> {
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
    let mut operation_id = None;
    for key in ["operation_id", "operationId", "op_id"] {
        if let Some(value) = body.get(key) {
            let Value::String(value) = value else { return None };
            if validate_operation_id(value.trim()) {
                operation_id = Some(value.trim().to_string());
                break;
            }
            return None;
        }
    }
    Some(Revisions {
        operation_id,
        revision: exact_i64(body, &["revision", "base_revision", "rev"])?,
        world_revision: exact_i64(body, &["world_rev", "world_revision"])?,
        group_revision: exact_i64(body, &["group_rev", "group_revision"])?,
        combat_revision: exact_i64(body, &["combat_rev", "combat_revision"])?,
    })
}

fn safe_private_text(value: &str, max: usize) -> Option<String> {
    let text = value.trim();
    if text.is_empty() || text.chars().count() > max {
        return None;
    }
    if text.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return None;
    }
    Some(text.to_string())
}

fn positive_i64(body: &Map<String, Value>, keys: &[&str]) -> Option<Option<i64>> {
    for key in keys {
        if let Some(value) = body.get(*key) {
            return match value {
                Value::Number(n) if n.is_i64() => {
                    let v = n.as_i64()?;
                    (v > 0).then_some(Some(v))
                }
                _ => None,
            };
        }
    }
    Some(None)
}

fn parse_trade_item(value: &Value) -> Option<TradeItem> {
    let object = value.as_object()?;
    if object.keys().any(|k| !matches!(k.as_str(),
        "lid" | "index" | "name" | "qty" | "id" | "category" | "cost" | "weight" | "notes" | "equipped"
    )) {
        return None;
    }
    let lid = match object.get("lid").or_else(|| object.get("id")) {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() || s.len() > 96
                || s.bytes().any(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'-' | b'_' | b'.'))
            {
                return None;
            }
            Some(s.to_string())
        }
        _ => return None,
    };
    let index = match object.get("index") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.is_i64() => {
            let i = n.as_i64()?;
            (i >= 0).then_some(Some(i))?
        }
        _ => return None,
    };
    let name = match object.get("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => safe_private_text(s, 120),
        _ => return None,
    };
    let qty = match object.get("qty") {
        None | Some(Value::Null) => 1,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64()?,
        _ => return None,
    };
    if qty <= 0 || qty > 9999 {
        return None;
    }
    if lid.is_none() && name.is_none() && index.is_none() {
        return None;
    }
    Some(TradeItem { lid, index, name, qty })
}

fn parse_trade_items(body: &Map<String, Value>, keys: &[&str]) -> Option<Vec<TradeItem>> {
    for key in keys {
        if let Some(value) = body.get(*key) {
            let array = match value {
                Value::Array(items) => items.clone(),
                Value::Object(object) => {
                    if let Some(Value::Array(items)) = object.get("items") {
                        items.clone()
                    } else {
                        return None;
                    }
                }
                _ => return None,
            };
            if array.len() > MAX_ITEMS {
                return None;
            }
            let mut items = Vec::with_capacity(array.len());
            for item in &array {
                items.push(parse_trade_item(item)?);
            }
            return Some(items);
        }
    }
    Some(vec![])
}

fn allowed_create_keys() -> BTreeSet<&'static str> {
    BTreeSet::from([
        "kind", "operation_id", "operationId", "op_id",
        "revision", "base_revision", "rev",
        "world_rev", "world_revision", "group_rev", "group_revision",
        "combat_rev", "combat_revision",
        "target_user_id", "recipient_user_id", "to_user_id", "recipient_id",
        "to_gm", "allow_queued", "target",
        "party_id", "character_id", "actor_character_id", "pc_id",
        "from_character_id", "from_pc_id", "to_character_id", "to_pc_id",
        "text", "message", "body",
        "notation", "label",
        "offered_items", "offered", "offer", "requested_items", "requested", "request",
    ])
}

pub fn validate_create(body: &Map<String, Value>) -> Option<ValidatedCreate> {
    if body.keys().any(|key| !allowed_create_keys().contains(key.as_str())) {
        return None;
    }
    let kind = Kind::parse(body.get("kind")?.as_str()?)?;
    let operation_id = operation_id_from(body)?;

    let revision = match exact_i64(body, &["revision", "base_revision", "rev"])?.unwrap_or(0) {
        r if r >= 0 => r,
        _ => return None,
    };
    let world_revision = exact_i64(body, &["world_rev", "world_revision"])?;
    let group_revision = exact_i64(body, &["group_rev", "group_revision"])?;
    let combat_revision = exact_i64(body, &["combat_rev", "combat_revision"])?;
    if world_revision.is_some_and(|v| v < 0)
        || group_revision.is_some_and(|v| v < 0)
        || combat_revision.is_some_and(|v| v < 0)
    {
        return None;
    }

    let to_gm = match body.get("to_gm") {
        None => matches!(body.get("target").and_then(Value::as_str), Some("gm")),
        Some(Value::Bool(v)) => *v,
        _ => return None,
    };
    let target_user_id = positive_i64(body, &["target_user_id", "recipient_user_id", "to_user_id", "recipient_id"])?
        .filter(|_| !to_gm);
    let allow_queued = match body.get("allow_queued") {
        None => true,
        Some(Value::Bool(value)) => *value,
        _ => return None,
    };

    let party_id = positive_i64(body, &["party_id"])?.or(None);
    let character_id = positive_i64(body, &["character_id", "actor_character_id", "pc_id"])?.or(None);

    let payload = match kind {
        Kind::Whisper => {
            let text = match body.get("text").or_else(|| body.get("message")).or_else(|| body.get("body")) {
                Some(Value::String(text)) => safe_private_text(text, MAX_TEXT)?,
                _ => return None,
            };
            if !to_gm && target_user_id.is_none() {
                return None;
            }
            Payload::Whisper { text, character_id }
        }
        Kind::SecretRoll => {
            if !to_gm {
                return None;
            }
            if target_user_id.is_some() {
                return None;
            }
            let notation = match body.get("notation").and_then(Value::as_str) {
                Some(text) => text.trim().to_string(),
                None => return None,
            };
            if notation.is_empty() || notation.chars().count() > 120 {
                return None;
            }
            let label = match body.get("label") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => safe_private_text(text, 80)?,
                _ => return None,
            };
            if !to_gm && target_user_id.is_none() {
                return None;
            }
            Payload::SecretRoll { notation, label, character_id }
        }
        Kind::Trade => {
            if to_gm {
                return None;
            }
            let from_character_id = positive_i64(body, &["from_character_id", "from_pc_id"])?.or(None);
            let to_character_id = positive_i64(body, &["to_character_id", "to_pc_id"])?.or(None);
            if from_character_id.is_none() && to_character_id.is_none() {
                // Party/character aliases may be supplied as character_id.
                if let Some(character_id) = character_id {
                    if to_gm {
                        // GM trades offer the player's character inventory.
                    } else {
                        return None;
                    }
                } else {
                    return None;
                }
            }
            let offered = parse_trade_items(body, &["offered_items", "offered", "offer"])?;
            let requested = parse_trade_items(body, &["requested_items", "requested", "request"])?;
            if offered.is_empty() && requested.is_empty() {
                return None;
            }
            if offered.len() + requested.len() > MAX_ITEMS {
                return None;
            }
            if !to_gm && target_user_id.is_none() {
                return None;
            }
            Payload::Trade {
                party_id,
                from_character_id,
                to_character_id,
                offered,
                requested,
            }
        }
    };

    Some(ValidatedCreate {
        kind,
        operation_id,
        revision,
        world_revision,
        group_revision,
        combat_revision,
        allow_queued,
        target_user_id,
        to_gm,
        party_id,
        payload,
    })
}

pub fn payload_hash(kind: Kind, payload: &Value) -> String {
    let canonical = nd_render::py_dumps_compact(&json!({
        "kind": kind.as_str(),
        "payload": payload,
    }));
    format!("{:x}", Sha256::digest(canonical.as_bytes()))
}

pub fn mutation_revisions(body: &Map<String, Value>) -> Option<(Option<String>, i64)> {
    let rev = exact_i64(body, &["revision", "base_revision", "rev"])?.unwrap_or(-1);
    if rev < 0 {
        return None;
    }
    let operation_id = match body.keys().any(|k| matches!(k.as_str(), "operation_id" | "operationId" | "op_id")) {
        true => {
            let op = operation_id_from(body)?;
            Some(op)
        }
        false => None,
    };
    Some((operation_id, rev))
}

pub fn allowed_transition(kind: Kind, before: Status, action: Action) -> Option<Status> {
    match (kind, before, action) {
        (_, Status::Pending, Action::Cancel) => Some(Status::Cancelled),
        (_, Status::Queued, Action::Cancel) => Some(Status::Cancelled),
        (_, Status::Claimed, Action::Release) => Some(Status::Queued),
        (_, Status::Claimed, Action::Cancel) => Some(Status::Cancelled),
        (Kind::Whisper, Status::Pending | Status::Delivered, Action::Read | Action::Ack) => Some(Status::Read),
        (Kind::Whisper, Status::Pending | Status::Read, Action::Respond) => Some(Status::Responded),
        (Kind::Whisper, Status::Queued | Status::Claimed, Action::Resolve) => Some(Status::Resolved),
        (Kind::Trade, Status::Pending | Status::Claimed, Action::Accept) => Some(Status::Completed),
        (Kind::Trade, Status::Pending | Status::Claimed, Action::Decline) => Some(Status::Declined),
        (Kind::Trade, Status::Queued | Status::Claimed, Action::Resolve) => Some(Status::Resolved),
        (Kind::SecretRoll, Status::Pending | Status::Delivered, Action::Read | Action::Ack) => Some(Status::Read),
        (Kind::SecretRoll, Status::Queued | Status::Claimed, Action::Resolve) => Some(Status::Resolved),
        (_, Status::Queued, Action::Claim) => Some(Status::Claimed),
        _ => None,
    }
}

// ── routes and private HTTP responses ───────────────────────────────────────

#[derive(Clone, Debug, Eq, PartialEq)]
enum Route {
    Create(Option<Kind>),
    List,
    Get(i64),
    Mutation(i64, Action),
    Presence,
    PresenceGet,
    Queue,
    QueueMutation(i64, Action),
    Audit,
}

fn numeric_id(value: &str) -> Option<i64> {
    if value.is_empty()
        || value.len() > 15
        || !value.bytes().all(|b| b.is_ascii_digit())
        || (value.len() > 1 && value.starts_with('0'))
    {
        return None;
    }
    value.parse().ok().filter(|id| *id > 0)
}

fn parse_route(method: &Method, path: &str) -> Option<Route> {
    let fixed_bases = [
        "/api/direct-interactions",
        "/api/interactions",
    ];
    for base in fixed_bases {
        if path == base {
            return match *method {
                Method::POST => Some(Route::Create(None)),
                Method::GET => Some(Route::List),
                _ => None,
            };
        }
        if path == format!("{base}/presence") {
            return match *method {
                Method::POST => Some(Route::Presence),
                Method::GET => Some(Route::PresenceGet),
                _ => None,
            };
        }
        if matches!(path, p if p == format!("{base}/gm/queue") || p == format!("{base}/queue")) {
            return (*method == Method::GET).then_some(Route::Queue);
        }
        if path == format!("{base}/audit") {
            return (*method == Method::GET).then_some(Route::Audit);
        }
        for (suffix, kind) in [
            ("whisper", Kind::Whisper),
            ("trade", Kind::Trade),
            ("whispers", Kind::Whisper),
            ("trades", Kind::Trade),
            ("secret-roll", Kind::SecretRoll),
            ("secret_roll", Kind::SecretRoll),
            ("secret-rolls", Kind::SecretRoll),
        ] {
            if path == format!("{base}/{suffix}") {
                return (*method == Method::POST).then_some(Route::Create(Some(kind)));
            }
        }
        if let Some(rest) = path.strip_prefix(&format!("{base}/")) {
            if let Some((id_text, suffix)) = rest.split_once('/') {
                if let Some(id) = numeric_id(id_text) {
                    let action = match suffix {
                        "read" | "ack" => Some(Action::Read),
                        "respond" => Some(Action::Respond),
                        "cancel" => Some(Action::Cancel),
                        "accept" => Some(Action::Accept),
                        "decline" => Some(Action::Decline),
                        _ => None,
                    };
                    if let Some(action) = action {
                        return (*method == Method::POST).then_some(Route::Mutation(id, action));
                    }
                }
            }
            if let Some(id_text) = rest.strip_suffix("/").and_then(|s| numeric_id(s)) {
                return (*method == Method::GET).then_some(Route::Get(id_text));
            }
            if let Some(id_text) = numeric_id(rest) {
                return (*method == Method::GET).then_some(Route::Get(id_text));
            }
            for (queue_prefix, action) in [
                ("gm/queue/", "claim"),
                ("gm/queue/", "release"),
                ("gm/queue/", "resolve"),
                ("queue/", "claim"),
                ("queue/", "release"),
                ("queue/", "resolve"),
            ] {
                if let Some(rest2) = rest.strip_prefix(queue_prefix) {
                    if let Some((id_text, suffix)) = rest2.split_once('/') {
                        if suffix == action {
                            if let Some(id) = numeric_id(id_text) {
                                let action = match action {
                                    "claim" => Action::Claim,
                                    "release" => Action::Release,
                                    "resolve" => Action::Resolve,
                                    _ => unreachable!(),
                                };
                                return (*method == Method::POST).then_some(Route::QueueMutation(id, action));
                            }
                        }
                    }
                }
            }
        }
    }
    if path == "/api/interactions/direct" {
        return match *method {
            Method::POST => Some(Route::Create(None)),
            Method::GET => Some(Route::List),
            _ => None,
        };
    }
    None
}

pub fn handles(method: &Method, path: &str) -> bool {
    parse_route(method, path).is_some()
}

fn private_response(status: StatusCode, value: &Value) -> Response<Body> {
    let response = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::PRAGMA, "no-cache")
        .header(header::VARY, "Cookie")
        .header("x-nd-served-by", "gateway");
    let body = nd_render::py_dumps_compact(value);
    response.body(Body::from(body)).unwrap_or_else(|_| {
        Response::builder()
            .status(status)
            .header(header::CACHE_CONTROL, "private, no-store")
            .body(Body::empty())
            .unwrap()
    })
}

fn detail(status: StatusCode, detail: impl Into<String>) -> Response<Body> {
    private_response(status, &json!({"ok": false, "detail": detail.into()}))
}

fn conflict(detail: impl Into<String>, revision: i64) -> Response<Body> {
    private_response(StatusCode::CONFLICT, &json!({
        "ok": false,
        "detail": detail.into(),
        "revision": revision,
    }))
}

fn success(status: StatusCode, value: Value) -> Response<Body> {
    private_response(status, &value)
}

fn now_stamp() -> String {
    orm::now_stamp()
}

fn active_group(db: &Connection) -> Option<i64> {
    db.query_row(
        "SELECT gid FROM temp.nd_scope LIMIT 1",
        [],
        |r| r.get::<_, Option<i64>>(0),
    )
    .ok()
    .flatten()
}

fn actor_is_gm(db: &Connection, user_id: i64) -> bool {
    db.query_row("SELECT is_gm FROM users WHERE id = ?1", [user_id], |r| {
        r.get::<_, Option<bool>>(0)
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}

fn actor_queue_admin(db: &Connection, world_id: i64, user_id: i64) -> bool {
    if actor_is_gm(db, user_id) {
        return true;
    }
    db.query_row(
        "SELECT 1 FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 AND role IN ('owner','assistant') LIMIT 1",
        [world_id, user_id],
        |_| Ok(()),
    )
    .is_ok()
}

fn membership_group(db: &Connection, world_id: i64, user_id: i64) -> Option<Option<i64>> {
    db.query_row(
        "SELECT group_id FROM world_memberships WHERE world_id = ?1 AND user_id = ?2 LIMIT 1",
        [world_id, user_id],
        |r| r.get::<_, Option<i64>>(0),
    )
    .optional()
    .ok()
    .flatten()
}

fn target_in_world_and_group(db: &Connection, world_id: i64, actor_group: Option<i64>, target_user_id: i64) -> bool {
    if actor_is_gm(db, target_user_id) {
        return true;
    }
    let target_group = membership_group(db, world_id, target_user_id);
    match (target_group, actor_group) {
        (Some(group), Some(actor)) => group == Some(actor),
        (Some(_), None) => true,
        (None, _) => false,
    }
}

pub fn gm_present(db: &Connection, world_id: i64, group: Option<i64>) -> bool {
    let ids = gm_user_ids(db, world_id);
    let threshold = orm::stamp_after(-(PRESENCE_SECONDS as i64));
    for gm_id in ids {
        let row: Option<(String, Option<i64>, i64)> = db.query_row(
            "SELECT status, group_id,
                    CASE WHEN updated_at >= ?3 THEN 1 ELSE 0 END
             FROM main.direct_interaction_presence
             WHERE world_id = ?1 AND user_id = ?2",
            params![world_id, gm_id, threshold],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, i64>(2)?)),
        ).ok();
        if let Some((status, gm_group, recent)) = row {
            let recent = recent != 0;
            if status == "online"
                && recent
                && (group.is_none()
                    || gm_group.is_none()
                    || gm_group == group)
            {
                return true;
            }
        }
    }
    false
}

fn gm_user_ids(db: &Connection, world_id: i64) -> Vec<i64> {
    let mut ids = Vec::new();
    let mut st = match db.prepare_cached(
        "SELECT id FROM users WHERE is_gm IS NOT 0 UNION
         SELECT user_id FROM world_memberships WHERE world_id = ?1 AND role IN ('owner','assistant')",
    ) {
        Ok(st) => st,
        Err(_) => return ids,
    };
    let rows = match st.query_map([world_id], |r| r.get::<_, i64>(0)) {
        Ok(rows) => rows,
        Err(_) => return ids,
    };
    for row in rows.flatten() {
        if !ids.contains(&row) {
            ids.push(row);
        }
    }
    ids
}

fn party_row(db: &Connection, party_id: i64, world_id: i64) -> Option<Map<String, Value>> {
    let raw: Option<String> = db.query_row(
        "SELECT member_pc_ids_json FROM main.parties WHERE id = ?1 AND world_id = ?2",
        [party_id, world_id],
        |r| r.get(0),
    )
    .ok()
    .flatten();
    let raw = match raw {
        Some(raw) => raw,
        None => return None,
    };
    let mut m = Map::new();
    m.insert("id".into(), json!(party_id));
    m.insert("world_id".into(), json!(world_id));
    m.insert("member_pc_ids_json".into(), json!(raw));
    let group_id: Option<i64> = db.query_row(
        "SELECT group_id FROM main.parties WHERE id = ?1 AND world_id = ?2",
        [party_id, world_id],
        |r| r.get(0),
    )
    .ok()
    .flatten();
    m.insert("group_id".into(), match group_id { Some(v) => json!(v), None => Value::Null });
    let loot: Option<String> = db.query_row(
        "SELECT loot_json FROM main.parties WHERE id = ?1 AND world_id = ?2",
        [party_id, world_id],
        |r| r.get(0),
    )
    .ok()
    .flatten();
    m.insert("loot_json".into(), json!(loot.unwrap_or_else(|| "[]".into())));
    Some(m)
}

fn member_ids(raw: Option<&Value>) -> Option<Vec<i64>> {
    let raw = raw.and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(a)) => {
            if a.iter().any(|v| v.is_boolean()) {
                return None;
            }
            a.iter().map(|v| v.as_i64()).collect()
        }
        _ => Some(vec![]),
    }
}

fn character_row(db: &Connection, character_id: i64, world_id: i64) -> Option<Map<String, Value>> {
    let mut st = db.prepare_cached(
        "SELECT id, world_id, owner_user_id, name, equipment_json, group_id
         FROM main.player_characters WHERE id = ?1 AND world_id = ?2",
    ).ok()?;
    st.query_row([character_id, world_id], |r| {
        let mut m = Map::new();
        m.insert("id".into(), json!(r.get::<_, i64>(0)?));
        m.insert("world_id".into(), json!(r.get::<_, i64>(1)?));
        m.insert("owner_user_id".into(), match r.get::<_, Option<i64>>(2)? { Some(v) => json!(v), None => Value::Null });
        m.insert("name".into(), json!(r.get::<_, Option<String>>(3)?.unwrap_or_default()));
        m.insert("equipment_json".into(), json!(r.get::<_, Option<String>>(4)?.unwrap_or_else(|| "[]".into())));
        m.insert("group_id".into(), match r.get::<_, Option<i64>>(5)? { Some(v) => json!(v), None => Value::Null });
        Ok(m)
    }).ok()
}

fn character_group_ok(db: &Connection, pc: &Map<String, Value>, actor_group: Option<i64>) -> bool {
    match actor_group {
        None => pc.get("group_id").and_then(Value::as_i64).is_none()
            || pc.get("group_id").is_none()
            || pc.get("group_id").is_some_and(|v| v.is_null()),
        Some(g) => pc.get("group_id").and_then(Value::as_i64) == Some(g)
            || pc.get("group_id").is_some_and(|v| v.is_null()),
    }
}

fn party_group_ok(party: &Map<String, Value>, actor_group: Option<i64>) -> bool {
    match actor_group {
        None => party.get("group_id").is_none() || party.get("group_id").is_some_and(|v| v.is_null()),
        Some(g) => party.get("group_id").and_then(Value::as_i64) == Some(g),
    }
}

fn equipment_list(pc: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = pc.get("equipment_json").and_then(Value::as_str).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => Some(items),
        _ => Some(vec![]),
    }
}

fn item_name(item: &Value) -> Option<String> {
    item.as_object()?.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

fn item_qty(item: &Value) -> i64 {
    item.as_object()
        .and_then(|m| m.get("qty"))
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .clamp(0, 9999)
}

fn find_equipment_index(items: &[Value], desired: &TradeItem) -> Option<usize> {
    items.iter().enumerate().position(|(position, item)| {
        let object = match item.as_object() { Some(v) => v, None => return false };
        if let Some(lid) = &desired.lid {
            if object.get("lid").and_then(Value::as_str) == Some(lid.as_str()) {
                return true;
            }
        }
        if let Some(index) = desired.index {
            return index >= 0 && (index as usize) < items.len() && (index as usize) == position;
        }
        if let Some(name) = &desired.name {
            if item_name(item).is_some_and(|n| n.to_lowercase() == name.to_lowercase()) {
                return true;
            }
        }
        false
    })
}

fn equipment_take(items: &mut Vec<Value>, desired: &TradeItem) -> Option<Value> {
    let i = find_equipment_index(items, desired)?;
    let object = items[i].as_object()?.clone();
    let have = item_qty(&items[i]);
    if have < desired.qty {
        return None;
    }
    let mut taken = object.clone();
    taken.insert("qty".into(), json!(desired.qty));
    if have == desired.qty {
        items.remove(i);
    } else {
        let mut left = object;
        left.insert("qty".into(), json!(have - desired.qty));
        items[i] = Value::Object(left);
    }
    Some(Value::Object(taken))
}

fn equipment_add(items: &mut Vec<Value>, incoming: &TradeItem, full: Option<Value>) {
    let mut object = full.and_then(|v| v.as_object().cloned()).unwrap_or_else(|| {
        let mut m = Map::new();
        if let Some(name) = &incoming.name {
            m.insert("name".into(), json!(name));
        }
        m.insert("qty".into(), json!(incoming.qty));
        m.insert("weight".into(), json!(0));
        m.insert("equipped".into(), json!(false));
        m.insert("notes".into(), json!(""));
        m
    });
    object.insert("qty".into(), json!(incoming.qty));
    if let Some(i) = find_equipment_index(items, incoming) {
        let have = item_qty(&items[i]);
        object.insert("qty".into(), json!(have + incoming.qty));
        items[i] = Value::Object(object);
    } else {
        items.push(Value::Object(object));
    }
}

fn loot_list(party: &Map<String, Value>) -> Option<Vec<Value>> {
    let raw = party.get("loot_json").and_then(Value::as_str).unwrap_or("[]");
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Array(items)) => Some(items),
        _ => Some(vec![]),
    }
}

fn loot_take(items: &mut Vec<Value>, desired: &TradeItem) -> Option<Value> {
    let i = items.iter().position(|item| {
        let object = match item.as_object() { Some(v) => v, None => return false };
        if let Some(lid) = &desired.lid {
            if object.get("lid").and_then(Value::as_str) == Some(lid.as_str()) {
                return true;
            }
        }
        if let Some(name) = &desired.name {
            if item_name(item).is_some_and(|n| n.to_lowercase() == name.to_lowercase()) {
                return true;
            }
        }
        false
    })?;
    let object = items[i].as_object()?.clone();
    let have = object.get("qty").and_then(Value::as_i64).unwrap_or(1).clamp(0, 9999);
    if have < desired.qty {
        return None;
    }
    let mut taken = object.clone();
    taken.insert("qty".into(), json!(desired.qty));
    if have == desired.qty {
        items.remove(i);
    } else {
        let mut left = object;
        left.insert("qty".into(), json!(have - desired.qty));
        items[i] = Value::Object(left);
    }
    Some(Value::Object(taken))
}

fn loot_add(items: &mut Vec<Value>, incoming: &TradeItem, full: Value) {
    let mut object = full.as_object().cloned().unwrap_or_else(|| {
        let mut m = Map::new();
        if let Some(name) = &incoming.name {
            m.insert("name".into(), json!(name));
        }
        m.insert("qty".into(), json!(incoming.qty));
        m
    });
    object.insert("qty".into(), json!(incoming.qty));
    if let Some(i) = items.iter().position(|item| {
        object.get("lid").and_then(Value::as_str).is_some_and(|lid| item.as_object().and_then(|m| m.get("lid")).and_then(Value::as_str) == Some(lid))
            || incoming.name.as_deref().is_some_and(|name| item_name(item).is_some_and(|n| n.to_lowercase() == name.to_lowercase()))
    }) {
        let have = item_qty(&items[i]);
        object.insert("qty".into(), json!(have + incoming.qty));
        items[i] = Value::Object(object);
    } else {
        items.push(Value::Object(object));
    }
}

fn party_loot_update(db: &Connection, party_id: i64, loot: &[Value]) -> Option<()> {
    let text = nd_render::py_dumps(&Value::Array(loot.to_vec()));
    db.execute(
        "UPDATE main.parties SET loot_json = ?1, updated_at = ?2 WHERE id = ?3",
        params![text, now_stamp(), party_id],
    ).ok()?;
    Some(())
}

fn character_equipment_update(db: &Connection, character_id: i64, equipment: &[Value]) -> Option<()> {
    let text = nd_render::py_dumps(&Value::Array(equipment.to_vec()));
    db.execute(
        "UPDATE main.player_characters SET equipment_json = ?1, updated_at = ?2 WHERE id = ?3",
        params![text, now_stamp(), character_id],
    ).ok()?;
    Some(())
}

fn payload_for_validated(validated: &ValidatedCreate) -> Value {
    match &validated.payload {
        Payload::Whisper { text, character_id } => json!({
            "text": text,
            "character_id": character_id,
        }),
        Payload::Trade { party_id, from_character_id, to_character_id, offered, requested } => json!({
            "party_id": party_id,
            "from_character_id": from_character_id,
            "to_character_id": to_character_id,
            "offered": offered.iter().map(TradeItem::to_value).collect::<Vec<_>>(),
            "requested": requested.iter().map(TradeItem::to_value).collect::<Vec<_>>(),
        }),
        Payload::SecretRoll { notation, label, character_id } => json!({
            "notation": notation,
            "label": label,
            "character_id": character_id,
        }),
    }
}

fn ensure_audit_operation(db: &Connection, world_id: i64, operation_id: &str,
                          interaction_id: i64, kind: Kind, action: Action,
                          payload_hash: &str) -> Option<Option<(Replay, i64, Status)>> {
    let stored: Option<(i64, String, String, String, String, i64)> = db.query_row(
        "SELECT interaction_id, kind, action, payload_hash, status, http_status
         FROM main.direct_interaction_audit
         WHERE world_id = ?1 AND operation_id = ?2 LIMIT 1",
        params![world_id, operation_id],
        |r| Ok((r.get(0)?,
            r.get::<_, String>(1)?,
            r.get(2)?,
            r.get(3)?,
            r.get(4)?,
            r.get(5)?)),
    ).ok();
    let Some((stored_interaction, stored_kind, stored_action, stored_hash, stored_status, stored_http)) = stored else {
        return Some(None);
    };
    if stored_interaction != interaction_id
        || stored_kind != kind.as_str()
        || stored_action != action.as_str()
        || stored_hash != payload_hash
    {
        return Some(Some((Replay::Conflict, 0, Status::Pending)));
    }
    let status = Status::parse(&stored_status).unwrap_or(Status::Pending);
    Some(Some((Replay::Reused, stored_http as i64, status)))
}

// ── HTTP dispatch ─────────────────────────────────────────────────────────

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let method = req.method().clone();
    let uri = req.uri().clone();
    let headers = req.headers().clone();
    let route = parse_route(&method, uri.path())?;
    let body = if method == Method::POST || method == Method::PATCH {
        match axum::body::to_bytes(req.into_body(), 64 * 1024).await {
            Ok(bytes) => bytes,
            Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Request body is too large")),
        }
    } else {
        bytes::Bytes::new()
    };
    let (cfg2, uri2, headers2) = (cfg.clone(), uri.clone(), headers.clone());
    tokio::task::spawn_blocking(move || {
        route_blocking(&cfg2, route, &method, &uri2, &headers2, &body)
    })
    .await
    .ok()
    .flatten()
}

fn route_blocking(cfg: &Config, route: Route, method: &Method, uri: &Uri,
                  headers: &HeaderMap, body: &[u8]) -> Option<Response<Body>> {
    let db = writes::open(cfg)?;
    let _ = crate::startup::ensure_direct_interactions(&db);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let actor = match writes::actor_for(&db, cfg, method.as_str(), uri, headers, now, None) {
        Some(actor) => actor,
        None => return Some(detail(StatusCode::UNAUTHORIZED, "Authentication required")),
    };
    let gm = actor_is_gm(&db, actor.user_id);
    let group = active_group(&db);

    match route {
        Route::Create(kind_hint) => create_blocking(&db, cfg, &actor, gm, group, kind_hint, body),
        Route::List => list_blocking(&db, &actor, gm, group),
        Route::Get(id) => get_blocking(&db, &actor, gm, group, id),
        Route::Mutation(id, action) => mutation_blocking(&db, &actor, gm, group, id, action, body),
        Route::Presence => presence_post(&db, &actor, gm, group, body),
        Route::PresenceGet => presence_get(&db, &actor, gm, group),
        Route::Queue => queue_get(&db, &actor, gm, group),
        Route::QueueMutation(id, action) => queue_mutation(&db, &actor, gm, group, id, action, body),
        Route::Audit => audit_get(&db, &actor, gm, group),
    }
}

fn parse_object(body: &[u8]) -> Option<Map<String, Value>> {
    if !crate::edits::plain_numbers(body) {
        return None;
    }
    match serde_json::from_slice::<Value>(body).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn world_revision(db: &Connection, world_id: i64) -> i64 {
    db.query_row(
        "SELECT n FROM shared_state WHERE key = ?1",
        [format!("live:{world_id}")],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
}

fn insert_audience(db: &Connection, world_id: i64, interaction_id: i64,
                   user_id: i64, role: &str, can_read: bool) -> Option<()> {
    db.execute(
        "INSERT OR IGNORE INTO main.direct_interaction_audience
         (world_id, interaction_id, user_id, role, can_read_body, created_at)
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![world_id, interaction_id, user_id, role, can_read as i64, now_stamp()],
    ).ok()?;
    Some(())
}

fn insert_audit(db: &Connection, world_id: i64, interaction_id: i64,
                actor_user_id: i64, target_user_id: Option<i64>, kind: Kind,
                action: Action, operation_id: &str, hash: &str, status: &str,
                http_status: StatusCode, result_status: &str) -> Option<()> {
    db.execute(
        "INSERT INTO main.direct_interaction_audit
         (world_id, interaction_id, actor_user_id, target_user_id, kind, action,
          operation_id, payload_hash, status, http_status, result_status, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            world_id, interaction_id, actor_user_id, target_user_id,
            kind.as_str(), action.as_str(), operation_id, hash, status,
            http_status.as_u16() as i64, result_status, now_stamp()
        ],
    ).ok()?;
    Some(())
}

fn direct_row(db: &Connection, id: i64, world_id: i64) -> Option<Map<String, Value>> {
    let mut st = db.prepare_cached(
        "SELECT id, world_id, group_id, kind, status, revision, operation_id,
                from_user_id, target_user_id, party_id, body_json, payload_hash,
                gm_queue, claimed_by_user_id, created_at, updated_at
         FROM main.direct_interactions WHERE id = ?1 AND world_id = ?2",
    ).ok()?;
    st.query_row(params![id, world_id], |r| {
        let mut m = Map::new();
        m.insert("id".into(), json!(r.get::<_, i64>(0)?));
        m.insert("world_id".into(), json!(r.get::<_, i64>(1)?));
        m.insert("group_id".into(), match r.get::<_, Option<i64>>(2)? { Some(v) => json!(v), None => Value::Null });
        m.insert("kind".into(), json!(r.get::<_, String>(3)?));
        m.insert("status".into(), json!(r.get::<_, String>(4)?));
        m.insert("revision".into(), json!(r.get::<_, i64>(5)?));
        m.insert("operation_id".into(), json!(r.get::<_, String>(6)?));
        m.insert("from_user_id".into(), json!(r.get::<_, i64>(7)?));
        m.insert("target_user_id".into(), match r.get::<_, Option<i64>>(8)? { Some(v) => json!(v), None => Value::Null });
        m.insert("party_id".into(), match r.get::<_, Option<i64>>(9)? { Some(v) => json!(v), None => Value::Null });
        m.insert("body_json".into(), json!(r.get::<_, String>(10)?));
        m.insert("payload_hash".into(), json!(r.get::<_, String>(11)?));
        m.insert("gm_queue".into(), json!(r.get::<_, i64>(12)? != 0));
        m.insert("claimed_by_user_id".into(), match r.get::<_, Option<i64>>(13)? { Some(v) => json!(v), None => Value::Null });
        m.insert("created_at".into(), json!(r.get::<_, String>(14)?));
        m.insert("updated_at".into(), json!(r.get::<_, String>(15)?));
        Ok(m)
    }).ok()
}

fn direct_group_visible(db: &Connection, row: &Map<String, Value>, gm: bool, group: Option<i64>) -> bool {
    let _ = db;
    if gm {
        return match group {
            None => true,
            Some(g) => row.get("group_id").and_then(Value::as_i64) == Some(g),
        };
    }
    match (row.get("group_id"), group) {
        (Some(v), Some(g)) => v.as_i64() == Some(g),
        (Some(v), None) => v.is_null(),
        _ => false,
    }
}

fn audience_can_read(db: &Connection, interaction_id: i64, user_id: i64) -> bool {
    db.query_row(
        "SELECT 1 FROM main.direct_interaction_audience
         WHERE interaction_id = ?1 AND user_id = ?2 AND can_read_body IS NOT 0 LIMIT 1",
        [interaction_id, user_id],
        |_| Ok(()),
    ).is_ok()
}

fn user_audience(db: &Connection, interaction_id: i64, user_id: i64) -> bool {
    audience_can_read(db, interaction_id, user_id)
        || db.query_row(
            "SELECT 1 FROM main.direct_interaction_audience
             WHERE interaction_id = ?1 AND user_id = ?2 LIMIT 1",
            [interaction_id, user_id],
            |_| Ok(()),
        ).is_ok()
}

fn direct_public_row(db: &Connection, row: &Map<String, Value>, viewer_id: i64) -> Value {
    let mut out = Map::new();
    for key in [
        "id", "world_id", "group_id", "kind", "status", "revision", "operation_id",
        "from_user_id", "target_user_id", "party_id", "gm_queue",
        "claimed_by_user_id", "created_at", "updated_at",
    ] {
        if let Some(value) = row.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    let interaction_id = row.get("id").and_then(Value::as_i64).unwrap_or(0);
    if audience_can_read(db, interaction_id, viewer_id) {
        let raw = row.get("body_json").and_then(Value::as_str).unwrap_or("{}");
        if let Ok(Value::Object(body)) = serde_json::from_str::<Value>(raw) {
            out.insert("body".into(), Value::Object(body));
        } else {
            out.insert("body".into(), json!({}));
        }
    }
    Value::Object(out)
}

fn body_check_character(db: &Connection, world_id: i64, actor_group: Option<i64>,
                        actor: &writes::Actor, gm: bool, character_id: i64,
                        require_owner: bool) -> Option<Map<String, Value>> {
    let pc = character_row(db, character_id, world_id)?;
    if !character_group_ok(db, &pc, actor_group) {
        return None;
    }
    if require_owner && !gm {
        if pc.get("owner_user_id").and_then(Value::as_i64) != Some(actor.user_id) {
            return None;
        }
    }
    Some(pc)
}

fn create_blocking(db: &Connection, cfg: &Config, actor: &writes::Actor,
                   gm: bool, group: Option<i64>, kind_hint: Option<Kind>,
                   body: &[u8]) -> Option<Response<Body>> {
    let mut map = parse_object(body)?;
    if let Some(kind) = kind_hint {
        if map.get("kind").is_none() {
            map.insert("kind".into(), json!(kind.as_str()));
        } else if map.get("kind").and_then(Value::as_str) != Some(kind.as_str()) {
            return Some(detail(StatusCode::BAD_REQUEST, "Kind does not match this route"));
        }
    }
    // Replay/reuse checks run before full payload validation so an operation
    // ID cannot be reassigned to a different kind or route and return 400.
    if let Some(operation_id) = operation_id_from(&map) {
        let replay_kind: Option<String> = db.query_row(
            "SELECT kind FROM main.direct_interactions
             WHERE world_id = ?1 AND operation_id = ?2",
            params![actor.world_id, operation_id],
            |r| r.get(0),
        ).ok();
        if let Some(stored_kind) = replay_kind {
            let sent_kind = map.get("kind").and_then(Value::as_str).unwrap_or("");
            if sent_kind != stored_kind {
                return Some(detail(StatusCode::CONFLICT, "Operation id was reused for another direct interaction"));
            }
        }
    }
    let validated = match validate_create(&map) {
        Some(v) => v,
        None => return Some(detail(StatusCode::BAD_REQUEST, "Invalid direct interaction payload")),
    };
    if validated.revision != 0 {
        return Some(detail(StatusCode::BAD_REQUEST, "A new interaction starts at revision 0"));
    }
    if let Some(sent) = validated.world_revision {
        let current = world_revision(db, actor.world_id);
        if stale_revision(Some(sent), current) {
            return Some(conflict("The world changed while you were preparing the interaction", 0));
        }
    }
    if let Some(sent) = validated.combat_revision {
        let current = db.query_row(
            "SELECT COALESCE(rev,0) FROM main.combat_sessions
             WHERE world_id = ?1 AND id = (SELECT combat_session_id FROM main.schematics WHERE world_id = ?1 LIMIT 1)",
            [actor.world_id],
            |r| r.get::<_, i64>(0),
        ).unwrap_or(0);
        if stale_revision(Some(sent), current) {
            return Some(conflict("The encounter changed while you were preparing the interaction", 0));
        }
    }

    let payload_json = payload_for_validated(&validated);
    let payload_hash = payload_hash(validated.kind, &payload_json);
    let replay_target = if validated.to_gm { None } else { validated.target_user_id };

    // Replay and conflict checks win before world membership, party or item
    // checks, so a reused operation ID can never trigger a second dice roll or
    // leak a different interaction's result.
    let replay: Option<(i64, String, i64, String, i64, Option<i64>, Option<i64>, String, String, String)> = db.query_row(
        "SELECT id, kind, revision, status, from_user_id, target_user_id, group_id,
                payload_hash, body_json, created_at
         FROM main.direct_interactions WHERE world_id = ?1 AND operation_id = ?2",
        params![actor.world_id, validated.operation_id.clone()],
        |r| Ok((
            r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?,
            r.get(4)?, r.get(5)?, r.get(6)?,
            r.get(7)?, r.get(8)?, r.get(9)?,
        )),
    ).ok();
    if let Some((id, kind, revision, status, from, target, old_group,
                 old_hash, body_json, created_at)) = replay {
        let kind_same = kind == validated.kind.as_str();
        let hash_same = old_hash == payload_hash;
        let from_same = from == actor.user_id;
        let target_same = target == replay_target;
        let group_same = old_group == group;
        if kind_same && hash_same && from_same && target_same && group_same {
            if let Some(row) = direct_row(db, id, actor.world_id) {
                let mut answer = direct_public_row(db, &row, actor.user_id).as_object().cloned().unwrap_or_default();
                answer.insert("ok".into(), json!(true));
                answer.insert("replayed".into(), json!(true));
                answer.insert("revision".into(), json!(revision));
                answer.insert("status".into(), json!(status));
                answer.insert("created_at".into(), json!(created_at));
                let _ = body_json;
                return Some(success(StatusCode::OK, Value::Object(answer)));
            }
        }
        return Some(detail(StatusCode::CONFLICT, "Operation id was reused for another direct interaction"));
    }

    let mut target_user_id = validated.target_user_id;
    if validated.to_gm {
        target_user_id = None;
    } else if let Some(target) = target_user_id {
        if target == actor.user_id && !gm {
            return Some(detail(StatusCode::BAD_REQUEST, "You cannot send a direct interaction to yourself"));
        }
        if !target_in_world_and_group(db, actor.world_id, group, target) {
            return Some(detail(StatusCode::FORBIDDEN, "Target user is not in this world and group"));
        }
    } else if !gm {
        return Some(detail(StatusCode::BAD_REQUEST, "A target user is required"));
    }

    let party_id = match validated.party_id {
        Some(party_id) => {
            let party = match party_row(db, party_id, actor.world_id) {
                Some(party) => party,
                None => return Some(detail(StatusCode::NOT_FOUND, "Party not found")),
            };
            if !party_group_ok(&party, group) {
                return Some(detail(StatusCode::FORBIDDEN, "Party is outside this group"));
            }
            Some(party_id)
        }
        None => None,
    };

    match &validated.payload {
        Payload::Whisper { character_id, .. } => {
            if let Some(character_id) = character_id {
                if body_check_character(db, actor.world_id, group, actor, gm, *character_id, true).is_none() {
                    return Some(detail(StatusCode::FORBIDDEN, "Character is not yours or is outside this world/group"));
                }
                if let Some(party_id) = party_id {
                    let party = party_row(db, party_id, actor.world_id)?;
                    let members = member_ids(party.get("member_pc_ids_json"))?;
                    if !members.contains(character_id) {
                        return Some(detail(StatusCode::BAD_REQUEST, "Character is not in this party"));
                    }
                }
            }
        }
        Payload::SecretRoll { character_id, .. } => {
            if let Some(character_id) = character_id {
                if body_check_character(db, actor.world_id, group, actor, gm, *character_id, true).is_none() {
                    return Some(detail(StatusCode::FORBIDDEN, "Character is not yours or is outside this world/group"));
                }
            }
        }
        Payload::Trade { party_id: trade_party, from_character_id, to_character_id, offered, requested } => {
            let party_id = trade_party.or(party_id);
            let party = match party_id {
                Some(party_id) => match party_row(db, party_id, actor.world_id) {
                    Some(party) => party,
                    None => return Some(detail(StatusCode::NOT_FOUND, "Party not found")),
                },
                None => return Some(detail(StatusCode::BAD_REQUEST, "Trade requires party_id")),
            };
            if !party_group_ok(&party, group) {
                return Some(detail(StatusCode::FORBIDDEN, "Party is outside this group"));
            }
            let members = member_ids(party.get("member_pc_ids_json"))?;

            let from_id = match from_character_id.or_else(|| payload_json.get("character_id").and_then(Value::as_i64)) {
                Some(id) => id,
                None => return Some(detail(StatusCode::BAD_REQUEST, "Trade requires from_character_id")),
            };
            if !members.contains(&from_id) {
                return Some(detail(StatusCode::BAD_REQUEST, "From character is not in this party"));
            }
            let from_pc = match body_check_character(db, actor.world_id, group, actor, gm, from_id, true) {
                Some(pc) => pc,
                None => return Some(detail(StatusCode::FORBIDDEN, "From character is not yours or is outside this world/group")),
            };
            let mut available_from = equipment_list(&from_pc).unwrap_or_default();
            let mut loot = loot_list(&party).unwrap_or_default();

            for item in offered {
                let has_equipment = find_equipment_index(&available_from, item).is_some();
                let has_loot = loot.iter().position(|loot_item| {
                    if let Some(lid) = &item.lid {
                        if loot_item.as_object().and_then(|m| m.get("lid")).and_then(Value::as_str) == Some(lid.as_str()) {
                            return true;
                        }
                    }
                    item.name.as_deref().is_some_and(|name| item_name(loot_item).is_some_and(|n| n.to_lowercase() == name.to_lowercase()))
                }).is_some();
                if !has_equipment && !has_loot {
                    return Some(detail(StatusCode::CONFLICT, "Offered item is no longer available"));
                }
            }

            if validated.to_gm {
                if target_user_id.is_some() {
                    return Some(detail(StatusCode::BAD_REQUEST, "A GM trade cannot specify a player target"));
                }
            } else {
                let to_id = match to_character_id {
                    Some(id) => *id,
                    None => return Some(detail(StatusCode::BAD_REQUEST, "Trade requires to_character_id")),
                };
                if !members.contains(&to_id) {
                    return Some(detail(StatusCode::BAD_REQUEST, "To character is not in this party"));
                }
                let to_pc = match character_row(db, to_id, actor.world_id) {
                    Some(pc) => pc,
                    None => return Some(detail(StatusCode::NOT_FOUND, "To character not found")),
                };
                if !character_group_ok(db, &to_pc, group) {
                    return Some(detail(StatusCode::FORBIDDEN, "To character is outside this group"));
                }
                if let Some(target) = target_user_id {
                    if to_pc.get("owner_user_id").and_then(Value::as_i64) != Some(target) {
                        return Some(detail(StatusCode::FORBIDDEN, "To character is not owned by the target user"));
                    }
                }
                let mut available_to = equipment_list(&to_pc).unwrap_or_default();
                for item in requested {
                    let has_equipment = find_equipment_index(&available_to, item).is_some();
                    let has_loot = loot.iter().position(|loot_item| {
                        if let Some(lid) = &item.lid {
                            if loot_item.as_object().and_then(|m| m.get("lid")).and_then(Value::as_str) == Some(lid.as_str()) {
                                return true;
                            }
                        }
                        item.name.as_deref().is_some_and(|name| item_name(loot_item).is_some_and(|n| n.to_lowercase() == name.to_lowercase()))
                    }).is_some();
                    if !has_equipment && !has_loot {
                        return Some(detail(StatusCode::CONFLICT, "Requested item is no longer available"));
                    }
                }
            }
        }
    }

    let mut body_for_db = payload_json.clone();
    match &validated.payload {
        Payload::SecretRoll { notation, label, .. } => {
            let rolled = match crate::writes::roll(notation, &mut rand::thread_rng()) {
                Some(rolled) => rolled,
                None => return Some(detail(StatusCode::BAD_REQUEST, "Invalid secret dice notation")),
            };
            let breakdown: Value = serde_json::from_str(&rolled.breakdown_json).unwrap_or(json!([]));
            body_for_db.as_object_mut()?.insert("breakdown".into(), breakdown);
            body_for_db.as_object_mut()?.insert("total".into(), json!(rolled.total));
            body_for_db.as_object_mut()?.insert("label".into(), json!(label));
            body_for_db.as_object_mut()?.insert("audience".into(), json!("private"));
        }
        Payload::Whisper { text, .. } => {
            body_for_db.as_object_mut()?.insert("text".into(), json!(text));
        }
        Payload::Trade { .. } => {}
    }

    let gm_available = validated.to_gm && !gm && gm_present(db, actor.world_id, group);
    let mut gm_queue = validated.to_gm;
    if validated.to_gm {
        match validated.kind {
            Kind::SecretRoll => {
                if !gm_available && !gm {
                    return Some(detail(StatusCode::CONFLICT, "GM is not present for a secret roll"));
                }
            }
            Kind::Whisper => {
                if gm_available {
                    gm_queue = false;
                } else if !validated.allow_queued {
                    return Some(detail(StatusCode::CONFLICT, "GM is not present; queue explicitly to allow later delivery"));
                }
            }
            Kind::Trade => {
                return Some(detail(StatusCode::BAD_REQUEST, "Trade interactions do not use GM queue"));
            }
        }
    }
    let status = match validated.kind {
        Kind::Whisper => if gm_queue { Status::Queued } else if validated.to_gm { Status::Delivered } else { Status::Pending },
        Kind::Trade => Status::Pending,
        Kind::SecretRoll => if gm_queue { Status::Queued } else if validated.to_gm { Status::Delivered } else { Status::Delivered },
    };
    let body_text = nd_render::py_dumps(&body_for_db);

    let tx = match db.unchecked_transaction() {
        Ok(tx) => tx,
        Err(_) => return Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not start interaction")),
    };
    let inserted = tx.execute(
        "INSERT INTO main.direct_interactions
         (world_id, group_id, kind, status, revision, operation_id, from_user_id,
          target_user_id, party_id, body_json, payload_hash, gm_queue,
          claimed_by_user_id, created_at, updated_at)
         VALUES (?1,?2,?3,?4,1,?5,?6,?7,?8,?9,?10,?11,NULL,?12,?13)",
        params![
            actor.world_id,
            group,
            validated.kind.as_str(),
            status.as_str(),
            validated.operation_id,
            actor.user_id,
            target_user_id,
            party_id,
            body_text,
            payload_hash,
            gm_queue as i64,
            now_stamp(),
            now_stamp()
        ],
    );
    if inserted.is_err() {
        let _ = tx.rollback();
        if db.query_row(
            "SELECT 1 FROM main.direct_interactions WHERE world_id = ?1 AND operation_id = ?2",
            params![actor.world_id, validated.operation_id.clone()],
            |_| Ok(()),
        ).is_ok() {
            return Some(detail(StatusCode::CONFLICT, "Operation id was reused"));
        }
        return Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not create interaction"));
    }
    let interaction_id = tx.last_insert_rowid();

    if insert_audience(&tx, actor.world_id, interaction_id, actor.user_id, "sender", true).is_none()
        || if let Some(target) = target_user_id {
            insert_audience(
                &tx,
                actor.world_id,
                interaction_id,
                target,
                if gm_queue { "gm" } else { "recipient" },
                true,
            ).is_none()
        } else { false }
    {
        let _ = tx.rollback();
        return Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not create interaction audience"));
    }
    if gm_queue {
        for gm_id in gm_user_ids(&tx, actor.world_id) {
            if insert_audience(&tx, actor.world_id, interaction_id, gm_id, "gm", true).is_none() {
                let _ = tx.rollback();
                return Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not create GM audience"));
            }
        }
        tx.execute(
            "INSERT INTO main.direct_interaction_queue
             (world_id, group_id, interaction_id, queued_by_user_id, gm_user_id,
              status, revision, created_at, updated_at)
             VALUES (?1,?2,?3,?4,NULL,'queued',1,?5,?6)",
            params![actor.world_id, group, interaction_id, actor.user_id, now_stamp(), now_stamp()],
        ).ok()?;
    }

    insert_audit(
        &tx,
        actor.world_id,
        interaction_id,
        actor.user_id,
        target_user_id,
        validated.kind,
        Action::Create,
        &validated.operation_id,
        &payload_hash,
        "ok",
        StatusCode::CREATED,
        status.as_str(),
    )?;
    let _ = orm::touch(&tx, actor.world_id);
    let _ = orm::signal(&tx, actor.world_id, "direct_interactions");
    if gm_queue {
        let _ = orm::signal(&tx, actor.world_id, "gm_interactions");
    }
    tx.commit().ok()?;

    let row = match direct_row(db, interaction_id, actor.world_id) {
        Some(row) => row,
        None => return Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Interaction created but could not be read")),
    };
    let mut answer = direct_public_row(db, &row, actor.user_id).as_object().cloned().unwrap_or_default();
    answer.insert("ok".into(), json!(true));
    answer.insert("replayed".into(), json!(false));
    Some(success(StatusCode::CREATED, Value::Object(answer)))
}

fn list_blocking(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>) -> Option<Response<Body>> {
    let mut rows = Vec::new();
    let mut st = db.prepare_cached(
        "SELECT d.id
         FROM main.direct_interactions d
         WHERE d.world_id = ?1
           AND (
             d.from_user_id = ?2
             OR d.target_user_id = ?2
             OR EXISTS (
               SELECT 1 FROM main.direct_interaction_audience a
               WHERE a.interaction_id = d.id AND a.user_id = ?2
             )
             OR (?3 != 0 AND d.gm_queue != 0)
           )
         ORDER BY d.id DESC LIMIT 200",
    ).ok()?;
    let ids = st.query_map(params![actor.world_id, actor.user_id, gm as i64], |r| r.get::<_, i64>(0))
        .ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    drop(st);
    for id in ids {
        if let Some(row) = direct_row(db, id, actor.world_id) {
            if !direct_group_visible(db, &row, gm, group) {
                continue;
            }
            rows.push(direct_public_row(db, &row, actor.user_id));
        }
    }
    Some(success(StatusCode::OK, json!({
        "ok": true,
        "count": rows.len(),
        "interactions": rows,
    })))
}

fn get_blocking(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>, id: i64) -> Option<Response<Body>> {
    let row = match direct_row(db, id, actor.world_id) {
        Some(row) => row,
        None => return Some(detail(StatusCode::NOT_FOUND, "Interaction not found")),
    };
    if !direct_group_visible(db, &row, gm, group) {
        return Some(detail(StatusCode::NOT_FOUND, "Interaction not found"));
    }
    let is_sender = row.get("from_user_id").and_then(Value::as_i64) == Some(actor.user_id);
    let is_target = row.get("target_user_id").and_then(Value::as_i64) == Some(actor.user_id);
    let is_audience = user_audience(db, id, actor.user_id);
    if !is_sender && !is_target && !is_audience {
        return Some(detail(StatusCode::FORBIDDEN, "This interaction is private"));
    }
    let mut answer = direct_public_row(db, &row, actor.user_id).as_object().cloned().unwrap_or_default();
    answer.insert("ok".into(), json!(true));
    Some(success(StatusCode::OK, Value::Object(answer)))
}

fn mutation_operation_hash(interaction_id: i64, action: Action, revision: i64) -> String {
    let canonical = nd_render::py_dumps_compact(&json!({
        "interaction_id": interaction_id,
        "action": action.as_str(),
        "revision": revision,
    }));
    format!("{:x}", Sha256::digest(canonical.as_bytes()))
}

fn mutation_operation_hash_result(body: &Map<String, Value>) -> Option<(Option<String>, i64)> {
    let revision = exact_i64(body, &["revision", "base_revision", "rev"])?.unwrap_or(-1);
    if revision < 0 {
        return None;
    }
    Some((operation_id_from(body), revision))
}

fn trade_accept(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>,
                row: &Map<String, Value>, current_revision: i64) -> Option<Option<Response<Body>>> {
    let id = row.get("id").and_then(Value::as_i64)?;
    let raw = row.get("body_json").and_then(Value::as_str).unwrap_or("{}").to_string();
    let body_json = serde_json::from_str::<Value>(&raw).unwrap_or(json!({}));
    let body = body_json.as_object()?;

    let party_id = body.get("party_id").and_then(Value::as_i64);
    let from_character_id = body.get("from_character_id").and_then(Value::as_i64);
    let to_character_id = body.get("to_character_id").and_then(Value::as_i64);

    if to_character_id.is_none() {
        let tx = tx_ok(db)?;
        tx.execute(
            "UPDATE main.direct_interactions SET status = 'resolved', revision = ?1, updated_at = ?2
             WHERE id = ?3",
            params![current_revision + 1, now_stamp(), id],
        ).ok()?;
        tx.execute(
            "UPDATE main.direct_interaction_queue SET status = 'resolved', revision = ?1, resolved_at = ?2, updated_at = ?3
             WHERE interaction_id = ?4",
            params![current_revision + 1, now_stamp(), now_stamp(), id],
        ).ok();
        tx.commit().ok()?;
        return Some(None);
    }

    let tx = tx_ok(db)?;
    if party_id.is_none() || from_character_id.is_none() {
        let _ = tx.rollback();
        return Some(Some(detail(StatusCode::CONFLICT, "Trade no longer has valid party/equipment details")));
    }
    let party_id = party_id?;
    let from_id = from_character_id?;
    let party = match party_row(&tx, party_id, actor.world_id) {
        Some(party) => party,
        None => {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "Party no longer exists")));
        }
    };
    if !party_group_ok(&party, group) {
        let _ = tx.rollback();
        return Some(Some(detail(StatusCode::FORBIDDEN, "Party is outside this group")));
    }
    let members = member_ids(party.get("member_pc_ids_json"));
    let members = match members {
        Some(members) => members,
        None => {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "Party roster is invalid")));
        }
    };
    if !members.contains(&from_id) {
        let _ = tx.rollback();
        return Some(Some(detail(StatusCode::CONFLICT, "From character left the party")));
    }

    let from_pc = match character_row(&tx, from_id, actor.world_id) {
        Some(pc) => pc,
        None => {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "From character no longer exists")));
        }
    };
    if !character_group_ok(&tx, &from_pc, group) {
        let _ = tx.rollback();
        return Some(Some(detail(StatusCode::FORBIDDEN, "From character is outside this group")));
    }

    let mut from_eq = equipment_list(&from_pc).unwrap_or_default();
    let mut loot = loot_list(&party).unwrap_or_default();

    let offered = body.get("offered").and_then(Value::as_array).cloned().unwrap_or_default();
    let requested = body.get("requested").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut offered_items = Vec::new();
    for item in offered {
        let Some(item) = parse_trade_item(&item) else {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "Offered item is invalid")));
        };
        offered_items.push(item);
    }
    let mut requested_items = Vec::new();
    for item in requested {
        let Some(item) = parse_trade_item(&item) else {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "Requested item is invalid")));
        };
        requested_items.push(item);
    }

    let to_pc = if let Some(to_id) = to_character_id {
        if !members.contains(&to_id) {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "To character left the party")));
        }
        match character_row(&tx, to_id, actor.world_id) {
            Some(pc) => pc,
            None => {
                let _ = tx.rollback();
                return Some(Some(detail(StatusCode::CONFLICT, "To character no longer exists")));
            }
        }
    } else {
        Map::new()
    };
    let mut to_eq = if to_character_id.is_some() {
        equipment_list(&to_pc).unwrap_or_default()
    } else {
        vec![]
    };

    // Move the offered items: party loot first, then character equipment.
    for item in &offered_items {
        if let Some(full) = loot_take(&mut loot, item) {
            equipment_add(&mut to_eq, item, Some(full));
        } else if let Some(full) = equipment_take(&mut from_eq, item) {
            equipment_add(&mut to_eq, item, Some(full));
        } else {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "Offered item is no longer available")));
        }
    }

    // Move the requested items back in the opposite direction.
    for item in &requested_items {
        if let Some(full) = loot_take(&mut loot, item) {
            equipment_add(&mut from_eq, item, Some(full));
        } else if let Some(full) = equipment_take(&mut to_eq, item) {
            equipment_add(&mut from_eq, item, Some(full));
        } else {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::CONFLICT, "Requested item is no longer available")));
        }
    }

    if let Some(to_id) = to_character_id {
        if !character_group_ok(&tx, &to_pc, group) {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::FORBIDDEN, "To character is outside this group")));
        }
        if let Some(target) = row.get("target_user_id").and_then(Value::as_i64) {
            if to_pc.get("owner_user_id").and_then(Value::as_i64) != Some(target) && !gm {
                let _ = tx.rollback();
                return Some(Some(detail(StatusCode::FORBIDDEN, "To character is not owned by the recipient")));
            }
        }
        if character_equipment_update(&tx, to_id, &to_eq).is_none() {
            let _ = tx.rollback();
            return Some(Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not update to character")));
        }
    }
    if character_equipment_update(&tx, from_id, &from_eq).is_none() {
        let _ = tx.rollback();
        return Some(Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not update from character")));
    }
    if party_loot_update(&tx, party_id, &loot).is_none() {
        let _ = tx.rollback();
        return Some(Some(detail(StatusCode::INTERNAL_SERVER_ERROR, "Could not update party loot")));
    }

    let id = row.get("id").and_then(Value::as_i64)?;
    tx.execute(
        "UPDATE main.direct_interactions SET status = 'completed', revision = ?1, updated_at = ?2
         WHERE id = ?3",
        params![current_revision + 1, now_stamp(), id],
    ).ok()?;
    tx.execute(
        "UPDATE main.direct_interaction_audience SET read_at = COALESCE(read_at, ?1)
         WHERE interaction_id = ?2",
        params![now_stamp(), id],
    ).ok()?;
    tx.execute(
        "UPDATE main.direct_interaction_queue SET status = 'resolved', revision = ?1, resolved_at = ?2, updated_at = ?3
         WHERE interaction_id = ?4",
        params![current_revision + 1, now_stamp(), now_stamp(), id],
    ).ok();
    tx.commit().ok()?;
    Some(None)
}

fn tx_ok(db: &Connection) -> Option<rusqlite::Transaction<'_>> {
    db.unchecked_transaction().ok()
}

fn mutation_blocking(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>,
                     id: i64, action: Action, body: &[u8]) -> Option<Response<Body>> {
    let map = match parse_object(body) {
        Some(map) => map,
        None => return Some(detail(StatusCode::BAD_REQUEST, "Invalid JSON payload")),
    };
    let (operation_id, sent_revision) = match mutation_operation_hash_result(&map) {
        Some(v) => v,
        None => return Some(detail(StatusCode::BAD_REQUEST, "revision is required")),
    };
    if operation_id.is_none() {
        return Some(detail(StatusCode::BAD_REQUEST, "operation_id is required"));
    }

    let row = match direct_row(db, id, actor.world_id) {
        Some(row) => row,
        None => return Some(detail(StatusCode::NOT_FOUND, "Interaction not found")),
    };
    if !direct_group_visible(db, &row, gm, group) {
        return Some(detail(StatusCode::NOT_FOUND, "Interaction not found"));
    }
    let kind = match row.get("kind").and_then(Value::as_str).and_then(Kind::parse) {
        Some(kind) => kind,
        None => return Some(detail(StatusCode::NOT_FOUND, "Interaction kind is invalid")),
    };
    let status = match row.get("status").and_then(Value::as_str).and_then(Status::parse) {
        Some(status) => status,
        None => return Some(detail(StatusCode::CONFLICT, "Interaction state is invalid")),
    };
    let current_revision = row.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let sender = row.get("from_user_id").and_then(Value::as_i64).unwrap_or(0);
    let target = row.get("target_user_id").and_then(Value::as_i64);
    let is_sender = sender == actor.user_id;
    let is_target = target == Some(actor.user_id);
    let gm_queue = row.get("gm_queue").and_then(Value::as_bool).unwrap_or(false);
    let gm_admin = gm || actor_queue_admin(db, actor.world_id, actor.user_id);

    let operation_hash = mutation_operation_hash(id, action, sent_revision);
    if let Some(operation_id) = &operation_id {
        if let Some(Some(replay)) = ensure_audit_operation(db, actor.world_id, operation_id, id, kind, action, &operation_hash) {
            match replay {
                (Replay::Reused, http_status, status) => {
                    let mut answer = json!({
                        "ok": true,
                        "replayed": true,
                        "interaction_id": id,
                        "action": action.as_str(),
                        "status": status.as_str(),
                        "revision": current_revision,
                    });
                    let status_code = StatusCode::from_u16(http_status as u16).unwrap_or(StatusCode::OK);
                    return Some(success(status_code, answer));
                }
                (Replay::Conflict, _, _) => {
                    return Some(detail(StatusCode::CONFLICT, "Operation id was reused for another mutation"));
                }
                _ => {}
            }
        }
    }

    if stale_revision(Some(sent_revision), current_revision) {
        return Some(conflict("Interaction changed while you were editing it", current_revision));
    }
    let next = match allowed_transition(kind, status, action) {
        Some(next) => next,
        None => return Some(detail(StatusCode::CONFLICT, "This action is not allowed in the current state")),
    };

    match action {
        Action::Read | Action::Ack => {
            if !is_sender && !is_target && !user_audience(db, id, actor.user_id) {
                return Some(detail(StatusCode::FORBIDDEN, "This interaction is private"));
            }
            db.execute(
                "UPDATE main.direct_interaction_audience SET read_at = ?1
                 WHERE interaction_id = ?2 AND user_id = ?3",
                params![now_stamp(), id, actor.user_id],
            ).ok()?;
            db.execute(
                "UPDATE main.direct_interactions SET status = ?1, revision = ?2, updated_at = ?3
                 WHERE id = ?4 AND world_id = ?5",
                params![next.as_str(), current_revision + 1, now_stamp(), id, actor.world_id],
            ).ok()?;
        }
        Action::Cancel => {
            if !is_sender && !(gm_queue && gm_admin) {
                return Some(detail(StatusCode::FORBIDDEN, "Only the sender or GM queue owner may cancel this interaction"));
            }
            db.execute(
                "UPDATE main.direct_interactions SET status = 'cancelled', revision = ?1, updated_at = ?2
                 WHERE id = ?3 AND world_id = ?4",
                params![current_revision + 1, now_stamp(), id, actor.world_id],
            ).ok()?;
            db.execute(
                "UPDATE main.direct_interaction_queue SET status = 'cancelled', revision = ?1, resolved_at = ?2, updated_at = ?3
                 WHERE interaction_id = ?4",
                params![current_revision + 1, now_stamp(), now_stamp(), id],
            ).ok();
        }
        Action::Respond => {
            if !is_sender && !is_target && !user_audience(db, id, actor.user_id) {
                return Some(detail(StatusCode::FORBIDDEN, "This interaction is private"));
            }
            let text = match map.get("text").or_else(|| map.get("message")).and_then(Value::as_str) {
                Some(text) => safe_private_text(text, MAX_TEXT)?,
                None => return Some(detail(StatusCode::BAD_REQUEST, "text is required")),
            };
            let raw = row.get("body_json").and_then(Value::as_str).unwrap_or("{}").to_string();
            let mut body_json = serde_json::from_str::<Value>(&raw).unwrap_or(json!({}));
            let responses = body_json.as_object_mut()?.entry("responses".to_string()).or_insert(json!([]));
            if let Value::Array(list) = responses {
                if list.len() >= 200 {
                    return Some(detail(StatusCode::BAD_REQUEST, "Too many responses"));
                }
                list.push(json!({
                    "from_user_id": actor.user_id,
                    "text": text,
                    "created_at": now_stamp(),
                }));
            }
            db.execute(
                "UPDATE main.direct_interactions SET body_json = ?1, status = ?2, revision = ?3, updated_at = ?4
                 WHERE id = ?5 AND world_id = ?6",
                params![nd_render::py_dumps(&body_json), next.as_str(), current_revision + 1, now_stamp(), id, actor.world_id],
            ).ok()?;
        }
        Action::Accept | Action::Decline => {
            if kind != Kind::Trade {
                return Some(detail(StatusCode::CONFLICT, "Only trade interactions can be accepted or declined"));
            }
            if !is_target && !(gm_queue && gm_admin) {
                return Some(detail(StatusCode::FORBIDDEN, "Only the recipient or GM may resolve this trade"));
            }
            if action == Action::Decline {
                db.execute(
                    "UPDATE main.direct_interactions SET status = 'declined', revision = ?1, updated_at = ?2
                     WHERE id = ?3 AND world_id = ?4",
                    params![current_revision + 1, now_stamp(), id, actor.world_id],
                ).ok()?;
            } else if let Some(response) = trade_accept(db, actor, gm, group, &row, current_revision)? {
                return Some(response);
            }
        }
        Action::Claim | Action::Release | Action::Resolve => {
            return Some(detail(StatusCode::BAD_REQUEST, "Use the GM queue routes for queue actions"));
        }
        Action::Create | Action::Presence => {
            return Some(detail(StatusCode::BAD_REQUEST, "Invalid mutation action"));
        }
    }

    let new_revision = current_revision + 1;
    let audit_status = if action == Action::Cancel { "cancelled" } else { next.as_str() };
    let op = operation_id.unwrap_or_else(|| format!("mut-{}-{}-{:08x}", actor.world_id, id, rand::random::<u32>()));
    insert_audit(
        db,
        actor.world_id,
        id,
        actor.user_id,
        target,
        kind,
        action,
        &op,
        &operation_hash,
        "ok",
        StatusCode::OK,
        audit_status,
    )?;
    let _ = orm::touch(db, actor.world_id);
    let _ = orm::signal(db, actor.world_id, "direct_interactions");

    if let Some(row) = direct_row(db, id, actor.world_id) {
        let mut answer = direct_public_row(db, &row, actor.user_id).as_object().cloned().unwrap_or_default();
        answer.insert("ok".into(), json!(true));
        answer.insert("replayed".into(), json!(false));
        answer.insert("revision".into(), json!(new_revision));
        return Some(success(StatusCode::OK, Value::Object(answer)));
    }
    Some(success(StatusCode::OK, json!({"ok": true, "replayed": false, "interaction_id": id, "revision": new_revision})))
}

fn presence_post(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>,
                 body: &[u8]) -> Option<Response<Body>> {
    let map = parse_object(body)?;
    if map.keys().any(|k| !matches!(k.as_str(),
        "status" | "pc_id" | "party_id" | "character_id" |
        "revision" | "base_revision" | "rev" | "operation_id" | "operationId" | "op_id"
    )) {
        return Some(detail(StatusCode::BAD_REQUEST, "Invalid presence payload"));
    }
    let status = match map.get("status").and_then(Value::as_str).unwrap_or("online") {
        "online" => "online",
        "away" => "away",
        "offline" => "offline",
        _ => return Some(detail(StatusCode::BAD_REQUEST, "status must be online, away or offline")),
    };
    let pc_id = match map.get("pc_id").or_else(|| map.get("character_id")) {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.is_i64() => {
            let id = n.as_i64()?;
            if id <= 0 {
                return Some(detail(StatusCode::BAD_REQUEST, "Invalid pc_id"));
            }
            Some(id)
        }
        _ => return Some(detail(StatusCode::BAD_REQUEST, "Invalid pc_id")),
    };
    let party_id = match map.get("party_id") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) if n.is_i64() => {
            let id = n.as_i64()?;
            if id <= 0 {
                return Some(detail(StatusCode::BAD_REQUEST, "Invalid party_id"));
            }
            Some(id)
        }
        _ => return Some(detail(StatusCode::BAD_REQUEST, "Invalid party_id")),
    };
    if let Some(pc_id) = pc_id {
        if body_check_character(db, actor.world_id, group, actor, gm, pc_id, true).is_none() {
            return Some(detail(StatusCode::FORBIDDEN, "Character is not yours or is outside this world/group"));
        }
    }
    if let Some(party_id) = party_id {
        let party = match party_row(db, party_id, actor.world_id) {
            Some(party) => party,
            None => return Some(detail(StatusCode::NOT_FOUND, "Party not found")),
        };
        if !party_group_ok(&party, group) {
            return Some(detail(StatusCode::FORBIDDEN, "Party is outside this group"));
        }
        if let Some(pc_id) = pc_id {
            let members = member_ids(party.get("member_pc_ids_json"))?;
            if !members.contains(&pc_id) {
                return Some(detail(StatusCode::BAD_REQUEST, "Character is not in this party"));
            }
        }
    }
    let sent_revision = exact_i64(&map, &["revision", "base_revision", "rev"])?.unwrap_or(0);
    if operation_id_from(&map).is_none() {
        return Some(detail(StatusCode::BAD_REQUEST, "operation_id is required"));
    }
    let current: (i64, i64) = db.query_row(
        "SELECT revision, 1 FROM main.direct_interaction_presence
         WHERE world_id = ?1 AND user_id = ?2",
        [actor.world_id, actor.user_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap_or((0, 0));
    if sent_revision != 0 && sent_revision != current.0 {
        return Some(conflict("Presence changed while you were editing it", current.0));
    }
    let next_revision = current.0 + 1;
    let stamp = now_stamp();
    db.execute(
        "INSERT INTO main.direct_interaction_presence
         (world_id, user_id, group_id, status, pc_id, party_id, revision, last_seen_at, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,1,?7,?8)
         ON CONFLICT(world_id,user_id) DO UPDATE SET
           group_id = excluded.group_id,
           status = excluded.status,
           pc_id = excluded.pc_id,
           party_id = excluded.party_id,
           revision = revision + 1,
           last_seen_at = excluded.last_seen_at,
           updated_at = excluded.updated_at",
        params![actor.world_id, actor.user_id, group, status, pc_id, party_id, stamp, stamp],
    ).ok()?;
    let _ = orm::touch(db, actor.world_id);
    let _ = orm::signal(db, actor.world_id, "direct_presence");
    Some(success(StatusCode::OK, json!({
        "ok": true,
        "status": status,
        "world_id": actor.world_id,
        "group_id": group,
        "revision": next_revision,
        "pc_id": pc_id,
        "party_id": party_id,
    })))
}

fn presence_get(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>) -> Option<Response<Body>> {
    let mut sql = "SELECT user_id, group_id, status, pc_id, party_id, revision, last_seen_at
                   FROM main.direct_interaction_presence
                   WHERE world_id = ?1".to_string();
    if !gm {
        if let Some(g) = group {
            sql.push_str(" AND (group_id = ?2 OR group_id IS NULL)");
        } else {
            sql.push_str(" AND group_id IS NULL");
        }
    } else if let Some(g) = group {
        sql.push_str(" AND group_id = ?2");
    }
    sql.push_str(" AND status != 'offline' AND datetime(last_seen_at) >= datetime('now','-300 seconds') ORDER BY last_seen_at DESC LIMIT 300");

    let mut st = db.prepare_cached(&sql).ok()?;
    let rows = if !gm {
        if let Some(g) = group {
            st.query_map(params![actor.world_id, g], |r| {
                Ok(json!({
                    "user_id": r.get::<_, i64>(0)?,
                    "group_id": r.get::<_, Option<i64>>(1)?.map_or(json!(null), |v| json!(v)),
                    "status": r.get::<_, String>(2)?,
                    "pc_id": r.get::<_, Option<i64>>(3)?.map_or(json!(null), |v| json!(v)),
                    "party_id": r.get::<_, Option<i64>>(4)?.map_or(json!(null), |v| json!(v)),
                    "revision": r.get::<_, i64>(5)?,
                    "last_seen_at": r.get::<_, String>(6)?,
                }))
            }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
        } else {
            st.query_map([actor.world_id], |r| {
                Ok(json!({
                    "user_id": r.get::<_, i64>(0)?,
                    "group_id": r.get::<_, Option<i64>>(1)?.map_or(json!(null), |v| json!(v)),
                    "status": r.get::<_, String>(2)?,
                    "pc_id": r.get::<_, Option<i64>>(3)?.map_or(json!(null), |v| json!(v)),
                    "party_id": r.get::<_, Option<i64>>(4)?.map_or(json!(null), |v| json!(v)),
                    "revision": r.get::<_, i64>(5)?,
                    "last_seen_at": r.get::<_, String>(6)?,
                }))
            }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
        }
    } else if let Some(g) = group {
        st.query_map(params![actor.world_id, g], |r| {
            Ok(json!({
                "user_id": r.get::<_, i64>(0)?,
                "group_id": r.get::<_, Option<i64>>(1)?.map_or(json!(null), |v| json!(v)),
                "status": r.get::<_, String>(2)?,
                "pc_id": r.get::<_, Option<i64>>(3)?.map_or(json!(null), |v| json!(v)),
                "party_id": r.get::<_, Option<i64>>(4)?.map_or(json!(null), |v| json!(v)),
                "revision": r.get::<_, i64>(5)?,
                "last_seen_at": r.get::<_, String>(6)?,
            }))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    } else {
        st.query_map([actor.world_id], |r| {
            Ok(json!({
                "user_id": r.get::<_, i64>(0)?,
                "group_id": r.get::<_, Option<i64>>(1)?.map_or(json!(null), |v| json!(v)),
                "status": r.get::<_, String>(2)?,
                "pc_id": r.get::<_, Option<i64>>(3)?.map_or(json!(null), |v| json!(v)),
                "party_id": r.get::<_, Option<i64>>(4)?.map_or(json!(null), |v| json!(v)),
                "revision": r.get::<_, i64>(5)?,
                "last_seen_at": r.get::<_, String>(6)?,
            }))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    };
    Some(success(StatusCode::OK, json!({
        "ok": true,
        "count": rows.len(),
        "presence": rows,
    })))
}

fn queue_get(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>) -> Option<Response<Body>> {
    if !actor_queue_admin(db, actor.world_id, actor.user_id) {
        return Some(detail(StatusCode::FORBIDDEN, "GM queue is GM-only"));
    }
    let mut sql = "SELECT interaction_id, queued_by_user_id, gm_user_id, status, revision,
                          created_at, claimed_at, resolved_at
                   FROM main.direct_interaction_queue
                   WHERE world_id = ?1".to_string();
    if let Some(g) = group {
        sql.push_str(" AND (group_id = ?2 OR group_id IS NULL)");
    } else {
        sql.push_str(" AND group_id IS NULL");
    }
    sql.push_str(" ORDER BY id DESC LIMIT 300");
    let mut st = db.prepare_cached(&sql).ok()?;
    let rows = if let Some(g) = group {
        st.query_map(params![actor.world_id, g], |r| {
            Ok(json!({
                "interaction_id": r.get::<_, i64>(0)?,
                "queued_by_user_id": r.get::<_, i64>(1)?,
                "gm_user_id": r.get::<_, Option<i64>>(2)?.map_or(json!(null), |v| json!(v)),
                "status": r.get::<_, String>(3)?,
                "revision": r.get::<_, i64>(4)?,
                "created_at": r.get::<_, String>(5)?,
                "claimed_at": r.get::<_, Option<String>>(6)?.map_or(json!(null), |v| json!(v)),
                "resolved_at": r.get::<_, Option<String>>(7)?.map_or(json!(null), |v| json!(v)),
            }))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    } else {
        st.query_map([actor.world_id], |r| {
            Ok(json!({
                "interaction_id": r.get::<_, i64>(0)?,
                "queued_by_user_id": r.get::<_, i64>(1)?,
                "gm_user_id": r.get::<_, Option<i64>>(2)?.map_or(json!(null), |v| json!(v)),
                "status": r.get::<_, String>(3)?,
                "revision": r.get::<_, i64>(4)?,
                "created_at": r.get::<_, String>(5)?,
                "claimed_at": r.get::<_, Option<String>>(6)?.map_or(json!(null), |v| json!(v)),
                "resolved_at": r.get::<_, Option<String>>(7)?.map_or(json!(null), |v| json!(v)),
            }))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    };
    Some(success(StatusCode::OK, json!({
        "ok": true,
        "count": rows.len(),
        "queue": rows,
    })))
}

fn queue_mutation(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>,
                  interaction_id: i64, action: Action, body: &[u8]) -> Option<Response<Body>> {
    if !actor_queue_admin(db, actor.world_id, actor.user_id) {
        return Some(detail(StatusCode::FORBIDDEN, "GM queue is GM-only"));
    }
    let map = parse_object(body).unwrap_or_default();
    let sent_revision = exact_i64(&map, &["revision", "base_revision", "rev"])?.unwrap_or(-1);
    if sent_revision < 0 {
        return Some(detail(StatusCode::BAD_REQUEST, "revision is required"));
    }
    let row = match direct_row(db, interaction_id, actor.world_id) {
        Some(row) => row,
        None => return Some(detail(StatusCode::NOT_FOUND, "Interaction not found")),
    };
    if !direct_group_visible(db, &row, gm, group) {
        return Some(detail(StatusCode::NOT_FOUND, "Interaction not found"));
    }
    if row.get("gm_queue").and_then(Value::as_bool) != Some(true) {
        return Some(detail(StatusCode::CONFLICT, "Interaction is not in the GM queue"));
    }
    let kind = row.get("kind").and_then(Value::as_str).and_then(Kind::parse)?;
    let status = row.get("status").and_then(Value::as_str).and_then(Status::parse)?;
    let current = row.get("revision").and_then(Value::as_i64).unwrap_or(0);

    let operation_id = operation_id_from(&map);
    if operation_id.is_none() {
        return Some(detail(StatusCode::BAD_REQUEST, "operation_id is required"));
    }
    let hash = mutation_operation_hash(interaction_id, action, sent_revision);
    if let Some(operation_id) = &operation_id {
        if let Some(Some(replay)) = ensure_audit_operation(db, actor.world_id, operation_id, interaction_id, kind, action, &hash) {
            if let (Replay::Reused, http_status, status) = replay {
                let mut answer = json!({
                    "ok": true,
                    "replayed": true,
                    "interaction_id": interaction_id,
                    "action": action.as_str(),
                    "status": status.as_str(),
                    "revision": current,
                });
                let status_code = StatusCode::from_u16(http_status as u16).unwrap_or(StatusCode::OK);
                return Some(success(status_code, answer));
            }
            return Some(detail(StatusCode::CONFLICT, "Operation id was reused for another queue mutation"));
        }
    }

    if stale_revision(Some(sent_revision), current) {
        return Some(conflict("GM queue item changed while you were editing it", current));
    }
    let next = match allowed_transition(kind, status, action) {
        Some(next) => next,
        None => return Some(detail(StatusCode::CONFLICT, "This GM queue action is not allowed")),
    };

    match action {
        Action::Claim => {
            db.execute(
                "UPDATE main.direct_interaction_queue SET gm_user_id = ?1, status = 'claimed',
                         revision = ?2, claimed_at = ?3, updated_at = ?4
                 WHERE interaction_id = ?5",
                params![actor.user_id, current + 1, now_stamp(), now_stamp(), interaction_id],
            ).ok()?;
            db.execute(
                "UPDATE main.direct_interactions SET status = 'claimed', claimed_by_user_id = ?1,
                         revision = ?2, updated_at = ?3
                 WHERE id = ?4",
                params![actor.user_id, current + 1, now_stamp(), interaction_id],
            ).ok()?;
        }
        Action::Release => {
            let claimed = db.query_row(
                "SELECT gm_user_id FROM main.direct_interaction_queue WHERE interaction_id = ?1",
                [interaction_id],
                |r| r.get::<_, Option<i64>>(0),
            ).unwrap_or(None);
            if claimed.is_some_and(|user| user != actor.user_id) && !gm {
                return Some(detail(StatusCode::FORBIDDEN, "Another GM claimed this queue item"));
            }
            db.execute(
                "UPDATE main.direct_interaction_queue SET gm_user_id = NULL, status = 'queued',
                         revision = ?1, claimed_at = NULL, updated_at = ?2
                 WHERE interaction_id = ?3",
                params![current + 1, now_stamp(), interaction_id],
            ).ok()?;
            db.execute(
                "UPDATE main.direct_interactions SET status = 'queued', claimed_by_user_id = NULL,
                         revision = ?1, updated_at = ?2
                 WHERE id = ?3",
                params![current + 1, now_stamp(), interaction_id],
            ).ok()?;
        }
        Action::Resolve => {
            let resolved_status = match map.get("status").and_then(Value::as_str) {
                None => Status::Resolved,
                Some("declined") => Status::Declined,
                Some("resolved") => Status::Resolved,
                Some("cancelled") => Status::Cancelled,
                _ => return Some(detail(StatusCode::BAD_REQUEST, "Invalid resolved status")),
            };
            db.execute(
                "UPDATE main.direct_interaction_queue SET status = 'resolved',
                         revision = ?1, resolved_at = ?2, updated_at = ?3
                 WHERE interaction_id = ?4",
                params![current + 1, now_stamp(), now_stamp(), interaction_id],
            ).ok()?;
            db.execute(
                "UPDATE main.direct_interactions SET status = ?1, claimed_by_user_id = ?2,
                         revision = ?3, updated_at = ?4
                 WHERE id = ?5",
                params![resolved_status.as_str(), actor.user_id, current + 1, now_stamp(), interaction_id],
            ).ok()?;
        }
        _ => return Some(detail(StatusCode::BAD_REQUEST, "Invalid GM queue action")),
    }

    let op = operation_id.unwrap_or_else(|| format!("gm-{}-{}-{:08x}", actor.world_id, interaction_id, rand::random::<u32>()));
    insert_audit(
        db,
        actor.world_id,
        interaction_id,
        actor.user_id,
        row.get("target_user_id").and_then(Value::as_i64),
        kind,
        action,
        &op,
        &hash,
        "ok",
        StatusCode::OK,
        next.as_str(),
    )?;
    let _ = orm::touch(db, actor.world_id);
    let _ = orm::signal(db, actor.world_id, "gm_interactions");

    let mut answer = json!({
        "ok": true,
        "replayed": false,
        "interaction_id": interaction_id,
        "action": action.as_str(),
        "status": next.as_str(),
        "revision": current + 1,
    });
    if let Some(row) = direct_row(db, interaction_id, actor.world_id) {
        if let Some(status) = row.get("status") {
            answer["status"] = status.clone();
        }
    }
    Some(success(StatusCode::OK, answer))
}

fn audit_get(db: &Connection, actor: &writes::Actor, gm: bool, group: Option<i64>) -> Option<Response<Body>> {
    if !actor_queue_admin(db, actor.world_id, actor.user_id) {
        return Some(detail(StatusCode::FORBIDDEN, "GM audit is GM-only"));
    }
    let mut sql = String::from(
        "SELECT id, world_id, interaction_id, actor_user_id, target_user_id,
                kind, action, status, http_status, result_status, created_at
         FROM main.direct_interaction_audit",
    );
    if let Some(g) = group {
        sql.push_str(" WHERE world_id = ?1 AND EXISTS (
            SELECT 1 FROM main.direct_interactions d
            WHERE d.id = direct_interaction_audit.interaction_id
              AND d.world_id = direct_interaction_audit.world_id
              AND d.group_id = ?2
        )");
    } else {
        sql.push_str(" WHERE world_id = ?1");
    }
    sql.push_str(" ORDER BY id DESC LIMIT 300");
    let mut st = db.prepare_cached(&sql).ok()?;
    let rows = if let Some(g) = group {
        st.query_map(params![actor.world_id, g], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "world_id": r.get::<_, i64>(1)?,
                "interaction_id": r.get::<_, i64>(2)?,
                "actor_user_id": r.get::<_, i64>(3)?,
                "target_user_id": r.get::<_, Option<i64>>(4)?.map_or(json!(null), |v| json!(v)),
                "kind": r.get::<_, String>(5)?,
                "action": r.get::<_, String>(6)?,
                "status": r.get::<_, String>(7)?,
                "http_status": r.get::<_, i64>(8)?,
                "result_status": r.get::<_, String>(9)?,
                "created_at": r.get::<_, String>(10)?,
            }))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    } else {
        st.query_map([actor.world_id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "world_id": r.get::<_, i64>(1)?,
                "interaction_id": r.get::<_, i64>(2)?,
                "actor_user_id": r.get::<_, i64>(3)?,
                "target_user_id": r.get::<_, Option<i64>>(4)?.map_or(json!(null), |v| json!(v)),
                "kind": r.get::<_, String>(5)?,
                "action": r.get::<_, String>(6)?,
                "status": r.get::<_, String>(7)?,
                "http_status": r.get::<_, i64>(8)?,
                "result_status": r.get::<_, String>(9)?,
                "created_at": r.get::<_, String>(10)?,
            }))
        }).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    };
    let _ = gm;
    Some(success(StatusCode::OK, json!({
        "ok": true,
        "count": rows.len(),
        "audit": rows,
    })))
}

/// MCP trade acceptance uses the exact same atomic equipment transfer and
/// operation/revision rules as the HTTP route.  It never stores trade details
/// in the audit table.
pub fn mcp_accept_trade(
    db: &Connection,
    user_id: i64,
    is_gm: bool,
    world_id: i64,
    interaction_id: i64,
    operation_id: &str,
    revision: i64,
) -> Result<Value, String> {
    if !validate_operation_id(operation_id) {
        return Err("operation_id is invalid".into());
    }
    if revision < 0 {
        return Err("revision is invalid".into());
    }
    let _ = crate::startup::ensure_direct_interactions(db);
    let row = direct_row(db, interaction_id, world_id)
        .ok_or_else(|| "Interaction not found".to_string())?;
    let kind = row.get("kind").and_then(Value::as_str).and_then(Kind::parse)
        .ok_or_else(|| "Interaction kind is invalid".to_string())?;
    if kind != Kind::Trade {
        return Err("Only trade interactions can be accepted".into());
    }
    let status = row.get("status").and_then(Value::as_str).and_then(Status::parse)
        .ok_or_else(|| "Interaction state is invalid".to_string())?;
    let current = row.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let hash = mutation_operation_hash(interaction_id, Action::Accept, revision);

    if let Some(Some(replay)) =
        ensure_audit_operation(db, world_id, operation_id, interaction_id, kind, Action::Accept, &hash)
    {
        match replay {
            (Replay::Reused, _, status) => {
                return Ok(json!({
                    "ok": true,
                    "replayed": true,
                    "interaction_id": interaction_id,
                    "status": status.as_str(),
                    "revision": current,
                }));
            }
            (Replay::Conflict, _, _) => {
                return Err("Operation id was reused for another mutation".into());
            }
            _ => {}
        }
    }
    if stale_revision(Some(revision), current) {
        return Err(format!("Revision conflict: current revision is {current}"));
    }
    if allowed_transition(kind, status, Action::Accept) != Some(Status::Completed) {
        return Err("This trade cannot be accepted in its current state".into());
    }
    let sender = row.get("from_user_id").and_then(Value::as_i64).unwrap_or(0);
    let target = row.get("target_user_id").and_then(Value::as_i64);
    let is_target = target == Some(user_id);
    let gm_queue = row.get("gm_queue").and_then(Value::as_bool).unwrap_or(false);
    let gm_admin = is_gm || actor_queue_admin(db, world_id, user_id);
    if !is_target && !(gm_queue && gm_admin) {
        return Err("Only the recipient or GM may accept this trade".into());
    }

    let actor = writes::Actor {
        user_id,
        display_name: String::new(),
        world_id,
    };
    match trade_accept(db, &actor, is_gm, None, &row, current) {
        Some(None) => {}
        Some(Some(response)) => {
            let status = response.status();
            if status == StatusCode::CONFLICT
                || status == StatusCode::FORBIDDEN
                || status == StatusCode::INTERNAL_SERVER_ERROR
            {
                return Err(format!("Trade acceptance failed with HTTP {}", status.as_u16()));
            }
        }
        None => return Err("Trade acceptance could not be completed".into()),
    }
    insert_audit(
        db,
        world_id,
        interaction_id,
        user_id,
        target,
        Kind::Trade,
        Action::Accept,
        operation_id,
        &hash,
        "ok",
        StatusCode::OK,
        "completed",
    ).ok_or_else(|| "Could not write trade audit".to_string())?;
    let _ = orm::touch(db, world_id);
    let _ = orm::signal(db, world_id, "direct_interactions");
    Ok(json!({
        "ok": true,
        "replayed": false,
        "interaction_id": interaction_id,
        "status": "completed",
        "revision": current + 1,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_kinds_and_statuses_are_closed() {
        assert_eq!(Kind::parse("whisper"), Some(Kind::Whisper));
        assert_eq!(Kind::parse("trade"), Some(Kind::Trade));
        assert_eq!(Kind::parse("secret_roll"), Some(Kind::SecretRoll));
        assert_eq!(Kind::parse("javascript"), None);
        assert_eq!(Kind::parse("secret-dice"), None);
        assert_eq!(Status::parse("pending"), Some(Status::Pending));
        assert_eq!(Status::parse("accepted"), Some(Status::Accepted));
        assert_eq!(Status::parse("anything"), None);
    }

    #[test]
    fn operation_ids_revisions_and_replay_are_strict() {
        assert!(validate_operation_id("op-1_a.b"));
        assert!(!validate_operation_id(""));
        assert!(!validate_operation_id("op/1"));
        assert!(stale_revision(Some(3), 4));
        assert!(!stale_revision(Some(4), 4));
        assert!(!stale_revision(None, 4));
        assert_eq!(replay_state("whisper", "same", Kind::Whisper, "same"), Replay::Reused);
        assert_eq!(replay_state("whisper", "same", Kind::Trade, "same"), Replay::Conflict);
    }

    #[test]
    fn whisper_payload_requires_text_and_target() {
        let map: Map<String, Value> = serde_json::from_str(
            r#"{"kind":"whisper","operation_id":"whisper-1","target_user_id":7,"text":"Meet me at the east stairs"}"#,
        ).unwrap();
        let validated = validate_create(&map).unwrap();
        assert_eq!(validated.kind, Kind::Whisper);
        assert_eq!(validated.target_user_id, Some(7));
        assert!(matches!(validated.payload, Payload::Whisper { .. }));

        let missing: Map<String, Value> = serde_json::from_str(
            r#"{"kind":"whisper","operation_id":"whisper-2","target_user_id":7}"#,
        ).unwrap();
        assert!(validate_create(&missing).is_none());

        let unknown: Map<String, Value> = serde_json::from_str(
            r#"{"kind":"whisper","operation_id":"bad-1","target_user_id":7,"text":"hi","script":"anything"}"#,
        ).unwrap();
        assert!(validate_create(&unknown).is_none());
    }

    #[test]
    fn secret_roll_and_trade_payloads_are_validated() {
        let roll: Map<String, Value> = serde_json::from_str(
            r#"{"kind":"secret_roll","operation_id":"roll-1","to_gm":true,"notation":"2d6+3","label":"stealth"}"#,
        ).unwrap();
        assert!(validate_create(&roll).is_some());

        let trade: Map<String, Value> = serde_json::from_str(
            r#"{"kind":"trade","operation_id":"trade-1","target_user_id":8,"party_id":3,"from_character_id":11,"to_character_id":12,"offered_items":[{"lid":"sword-1","qty":1}],"requested_items":[{"name":"Medkit","qty":2}]}"#,
        ).unwrap();
        let validated = validate_create(&trade).unwrap();
        assert_eq!(validated.kind, Kind::Trade);
        assert!(matches!(validated.payload, Payload::Trade { .. }));
    }

    #[test]
    fn state_machine_and_routes_are_fixed() {
        assert_eq!(allowed_transition(Kind::Whisper, Status::Pending, Action::Read), Some(Status::Read));
        assert_eq!(allowed_transition(Kind::Trade, Status::Pending, Action::Accept), Some(Status::Completed));
        assert_eq!(allowed_transition(Kind::SecretRoll, Status::Delivered, Action::Read), Some(Status::Read));
        assert_eq!(allowed_transition(Kind::Trade, Status::Cancelled, Action::Accept), None);

        assert!(handles(&Method::POST, "/api/direct-interactions"));
        assert!(handles(&Method::GET, "/api/direct-interactions/presence"));
        assert!(handles(&Method::POST, "/api/direct-interactions/gm/queue/12/claim"));
        assert!(handles(&Method::POST, "/api/interactions/secret-roll"));
        assert!(!handles(&Method::POST, "/api/direct-interactions/arbitrary/plugin"));
        assert!(!handles(&Method::GET, "/api/direct-interactions/1/arbitrary"));
    }

    #[test]
    fn private_payload_hash_changes_with_private_content() {
        let a = payload_hash(Kind::Whisper, &serde_json::from_str::<Value>(r#"{"text":"alpha"}"#).unwrap());
        let b = payload_hash(Kind::Whisper, &serde_json::from_str::<Value>(r#"{"text":"beta"}"#).unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), 64);
    }
}

