//! `POST /api/map-spec` `{entity_ids: [..]}` is the same for SEVERAL entities at once: one overview map in which each place is an area of its own.
//! `POST /api/entities/{id}/map-spec` — the AI's first draft of a MAP for a Location: its name, summary, text and pictures go to the model, which answers with a
//! room-graph spec (the format the Map Maker studio lays out). GM only; nothing is saved here: the page hands the spec to the studio (`/cartographer/studio/api/docs/{id}/propose`),
//! shows the proposal's preview, and the GM accepts or discards it. When the studio refuses a spec it names the broken rule; the page sends that back here
//! (`previous_spec` + `complaint`) and the model corrects it.
//!
//! The prompt's schema is the studio's own (nd-cartographer `draft.rs` SYSTEM_PROMPT): the model designs rooms, doors and stairs; the layout is computed by the studio.
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, Response, StatusCode};
use serde_json::{json, Map, Value};

use crate::config::Config;
use crate::direct_interactions as di;
use crate::writes;

pub const SYSTEM_PROMPT: &str = r#"You design tabletop battle maps as a room graph. Reply with ONE JSON object and nothing else (no prose, no code fences).

Schema:
{
  "name": string (1-80 chars),
  "floors": [                       // 1-12 floors
    {
      "name": string (unique, 1-40 chars),
      "rooms": [                    // 1-60 rooms per floor
        {"id": string (a-z 0-9 _ -), "name": string, "w": 2-30, "h": 2-30, "kind": "room"|"corridor"|"area", "lit": true|false}
      ],
      "links": [                    // how rooms connect; EVERY room must be reachable from the first room
        {"a": room id, "b": room id, "kind": "door"|"opening"|"secret"}
      ],
      "stairs": [                   // optional, to ANOTHER floor
        {"room": room id, "to_floor": floor name, "to_room": room id on that floor, "label": string}
      ]
    }
  ]
}

Rules: sizes are in squares (a normal room is 4-10). Give rooms evocative names. Use "secret" sparingly. Do not invent fields. Do not describe positions; the layout is computed for you."#;

const MAX_PICTURES: usize = 3;
const MAX_TEXT: usize = 6000;

fn entity_id(method: &Method, path: &str) -> Option<i64> {
    if method != Method::POST {
        return None;
    }
    path.strip_prefix("/api/entities/")?.strip_suffix("/map-spec")?.parse::<i64>().ok().filter(|n| *n > 0)
}

pub fn handles(method: &Method, path: &str) -> bool {
    entity_id(method, path).is_some() || (method == Method::POST && path == "/api/map-spec")
}

/// The text for an overview of several places: each one is an area of the map.
fn describe_many(list: &[Entity], instructions: &str, floors: i64) -> String {
    let mut t = String::from("Design ONE overview map of a region of a tabletop game world. EVERY place below must appear on it as its own room of kind \"area\", with the room's name exactly the place's name, and the places connected by routes (links) that make sense for the world. Add small connecting areas or corridors where the routes need them. Every room must be reachable.\n\nPlaces:");
    for e in list {
        t.push_str(&format!("\n- {}", e.name));
        if !e.subtype.is_empty() {
            t.push_str(&format!(" ({})", e.subtype));
        } else if !e.kind.is_empty() {
            t.push_str(&format!(" ({})", e.kind));
        }
        if !e.summary.trim().is_empty() {
            t.push_str(&format!(": {}", e.summary.trim()));
        }
        let body: String = e.body.trim().chars().take(700).collect();
        if !body.is_empty() {
            t.push_str(&format!("\n  {}", body.replace('\n', " ")));
        }
    }
    if !instructions.trim().is_empty() {
        t.push_str(&format!("\n\nThe GM's instructions for the map: {}", instructions.trim()));
    }
    t.push_str(&format!("\n\nUse about {floors} floor(s)."));
    t
}

fn reply(status: StatusCode, v: &Value) -> Response<Body> {
    Response::builder().status(status).header(header::CONTENT_TYPE, "application/json").header(header::CACHE_CONTROL, "private, no-store")
        .body(Body::from(serde_json::to_vec(v).unwrap_or_default())).unwrap()
}

fn detail(status: StatusCode, msg: &str) -> Response<Body> {
    reply(status, &json!({"ok": false, "detail": msg}))
}

/// The first balanced `{...}` object in a model reply, however it is wrapped (a code fence, a sentence before it).
pub fn extract_json(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    for (i, ch) in text[start..].char_indices() {
        if in_str {
            match (esc, ch) {
                (true, _) => esc = false,
                (false, '\\') => esc = true,
                (false, '"') => in_str = false,
                _ => {}
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + i + 1]);
                }
            }
            _ => {}
        }
    }
    None
}

/// The model's spec, if the reply holds a JSON object with at least one floor of at least one room.
pub fn parse_spec(reply_text: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(extract_json(reply_text)?).ok()?;
    let floors = v.get("floors")?.as_array()?;
    (!floors.is_empty() && floors.iter().all(|f| f.get("rooms").and_then(Value::as_array).is_some_and(|r| !r.is_empty()))).then_some(v)
}

struct Entity {
    name: String,
    kind: String,
    subtype: String,
    summary: String,
    body: String,
    tags: String,
    image_url: String,
}

/// The text the model reads: the location as the GM wrote it.
fn describe(e: &Entity, instructions: &str, floors: i64, pictures: &[(String, String)]) -> String {
    let mut t = format!("Design a map for this location of a tabletop game world.\n\nLocation: {}", e.name);
    if !e.subtype.is_empty() {
        t.push_str(&format!(" ({})", e.subtype));
    } else if !e.kind.is_empty() {
        t.push_str(&format!(" ({})", e.kind));
    }
    if !e.summary.trim().is_empty() {
        t.push_str(&format!("\nSummary: {}", e.summary.trim()));
    }
    if !e.tags.trim().is_empty() {
        t.push_str(&format!("\nTags: {}", e.tags.trim()));
    }
    if !e.body.trim().is_empty() {
        let body: String = e.body.trim().chars().take(MAX_TEXT).collect();
        t.push_str(&format!("\n\nDescription:\n{body}"));
    }
    if !pictures.is_empty() {
        t.push_str("\n\nPictures of this location (some attached): ");
        t.push_str(&pictures.iter().map(|(alt, _)| if alt.is_empty() { "(untitled)".to_string() } else { alt.clone() }).collect::<Vec<_>>().join("; "));
    }
    if !instructions.trim().is_empty() {
        t.push_str(&format!("\n\nThe GM's instructions for the map: {}", instructions.trim()));
    }
    t.push_str(&format!("\n\nUse about {floors} floor(s). Make the map playable: a way in, rooms worth fighting or exploring in, and some choice of routes."));
    t
}

pub async fn serve(cfg: Arc<Config>, req: Request<Body>) -> Option<Response<Body>> {
    let (method, uri, headers) = (req.method().clone(), req.uri().clone(), req.headers().clone());
    let single = entity_id(&method, uri.path());
    if single.is_none() && !(method == Method::POST && uri.path() == "/api/map-spec") {
        return None;
    }
    let body = match axum::body::to_bytes(req.into_body(), 256 * 1024).await {
        Ok(b) => b,
        Err(_) => return Some(detail(StatusCode::PAYLOAD_TOO_LARGE, "Too large")),
    };
    let input: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let lang_line = crate::i18n::reply_language_line(&headers);
    let instructions: String = input.get("instructions").and_then(Value::as_str).unwrap_or("").chars().take(2000).collect();
    let floors = input.get("floors").and_then(Value::as_i64).unwrap_or(1).clamp(1, 6);
    let use_images = input.get("use_images").and_then(Value::as_bool).unwrap_or(false);
    let previous = input.get("previous_spec").filter(|v| v.is_object()).cloned();
    let refine: String = input.get("refine").and_then(Value::as_str).unwrap_or("").chars().take(1500).collect();
    // several places at once: ids from the body (at most 8)
    let many: Vec<i64> = if single.is_some() { vec![] } else { input.get("entity_ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).filter(|n| *n > 0).take(8).collect()).unwrap_or_default() };
    if single.is_none() && many.is_empty() {
        return Some(detail(StatusCode::BAD_REQUEST, "Choose at least one entity (entity_ids)"));
    }
    let complaint: String = input.get("complaint").and_then(Value::as_str).unwrap_or("").chars().take(600).collect();

    let c2 = cfg.clone();
    let loaded = tokio::task::spawn_blocking(move || {
        let db = writes::open(&c2)?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
        let actor = writes::actor_for(&db, &c2, "POST", &uri, &headers, now, None)?;
        if !di::actor_is_gm(&db, actor.user_id) {
            return Some(Err(StatusCode::FORBIDDEN));
        }
        use rusqlite::OptionalExtension;
        let row = db.query_row(
            "SELECT name, COALESCE(kind,''), COALESCE(subtype,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(tags,''), COALESCE(image_url,'') FROM entities WHERE id=?1 AND world_id=?2",
            rusqlite::params![single.unwrap_or(0), actor.world_id],
            |r| Ok(Entity { name: r.get(0)?, kind: r.get(1)?, subtype: r.get(2)?, summary: r.get(3)?, body: r.get(4)?, tags: r.get(5)?, image_url: r.get(6)? }),
        ).optional().ok().flatten();
        if single.is_none() {
            let mut list = Vec::new();
            for eid in &many {
                if let Some(e) = db.query_row(
                    "SELECT name, COALESCE(kind,''), COALESCE(subtype,''), COALESCE(summary,''), COALESCE(body,''), COALESCE(tags,''), COALESCE(image_url,'') FROM entities WHERE id=?1 AND world_id=?2",
                    rusqlite::params![eid, actor.world_id],
                    |r| Ok(Entity { name: r.get(0)?, kind: r.get(1)?, subtype: r.get(2)?, summary: r.get(3)?, body: r.get(4)?, tags: r.get(5)?, image_url: r.get(6)? }),
                ).optional().ok().flatten() {
                    list.push(e);
                }
            }
            if list.is_empty() {
                return Some(Err(StatusCode::NOT_FOUND));
            }
            return Some(Ok((list, Vec::new(), crate::ai::backend(&db))));
        }
        let Some(e) = row else { return Some(Err(StatusCode::NOT_FOUND)) };
        // the pictures: the page's own picture and the ones written into its text, as (alt text, JPEG base64 of at most 768 px a side)
        let uploads = c2.db_path.parent().map(|p| p.join("uploads"));
        let mut urls: Vec<(String, String)> = Vec::new();
        if !e.image_url.is_empty() {
            urls.push((e.name.clone(), e.image_url.clone()));
        }
        for em in crate::entity_media_text::embeds(&e.body) {
            if matches!(em.kind, crate::entity_media_text::Kind::Image) && !urls.iter().any(|u| u.1 == em.url) {
                urls.push((em.alt.clone(), em.url.clone()));
            }
        }
        let mut pics: Vec<(String, String)> = Vec::new();
        for (alt, url) in urls.into_iter().take(8) {
            let b64 = if use_images && pics.len() < MAX_PICTURES {
                url.strip_prefix("/uploads/").and_then(|rel| uploads.as_ref().map(|u| u.join(rel))).filter(|p| p.starts_with(uploads.as_ref().unwrap()) && !rel_has_dots(&url))
                    .and_then(|p| crate::media_rename::picture_b64(Some(p.as_path())))
            } else {
                None
            };
            pics.push((alt, b64.unwrap_or_default()));
        }
        Some(Ok((vec![e], pics, crate::ai::backend(&db))))
    }).await.ok().flatten();
    let (entities, pics, backend) = match loaded {
        None => return Some(detail(StatusCode::UNAUTHORIZED, "Authentication required")),
        Some(Err(StatusCode::FORBIDDEN)) => return Some(detail(StatusCode::FORBIDDEN, "GM access required")),
        Some(Err(_)) => return Some(detail(StatusCode::NOT_FOUND, "No such entity in this world")),
        Some(Ok(v)) => v,
    };
    let Some(b) = backend else { return Some(detail(StatusCode::SERVICE_UNAVAILABLE, "The AI backend is not configured (Settings > System)")) };
    let (model, _) = crate::ai::resolve_model(&b, "").await;

    let system = format!("{SYSTEM_PROMPT}{lang_line}");
    let text = if entities.len() > 1 || single.is_none() { describe_many(&entities, &instructions, floors) } else { describe(&entities[0], &instructions, floors, &pics) };
    let attached: Vec<&String> = pics.iter().map(|p| &p.1).filter(|b| !b.is_empty()).collect();
    let first_content: Value = if attached.is_empty() {
        Value::String(text.clone())
    } else {
        let mut parts = vec![json!({"type": "text", "text": text})];
        for b64 in &attached {
            parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{b64}")}}));
        }
        Value::Array(parts)
    };
    let mut messages = vec![json!({"role": "user", "content": first_content})];
    if let (Some(prev), true, true) = (&previous, !refine.is_empty(), complaint.is_empty()) {
        messages.push(json!({"role": "assistant", "content": prev.to_string()}));
        messages.push(json!({"role": "user", "content": format!("Revise this map as follows: {refine}\nKeep everything the request does not change. Answer with the full JSON object only.")}));
    } else if let (Some(prev), true) = (&previous, !complaint.is_empty()) {
        messages.push(json!({"role": "assistant", "content": prev.to_string()}));
        messages.push(json!({"role": "user", "content": format!("The map engine refused that spec: {complaint}\nAnswer with the corrected JSON object only.")}));
    }
    let extra = Map::new();
    let mut out = crate::ai::generate_chat_format(&b, &model, &system, &messages, false, &extra, None).await;
    // a model that cannot see pictures refuses them: try again with the words alone
    if (out.starts_with("[AI error") || out.starts_with("[AI unavailable")) && !attached.is_empty() {
        let plain = vec![json!({"role": "user", "content": text})];
        out = crate::ai::generate_chat_format(&b, &model, &system, &plain, false, &extra, None).await;
    }
    if out.starts_with("[AI unavailable") || out.starts_with("[AI error") {
        return Some(detail(StatusCode::BAD_GATEWAY, &out));
    }
    let Some(spec) = parse_spec(&out) else {
        return Some(detail(StatusCode::BAD_GATEWAY, "The model did not answer with a usable map (rooms and floors); try again"));
    };
    let used_pictures = attached.len();
    Some(reply(StatusCode::OK, &json!({"ok": true, "spec": spec, "name": spec.get("name").cloned().unwrap_or(Value::Null), "pictures_sent": used_pictures,
        "pictures_found": pics.len()})))
}

fn rel_has_dots(url: &str) -> bool {
    url.split('/').any(|p| p == ".." || p == ".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_are_found_in_chatty_replies() {
        let reply = "Here is your map:\n```json\n{\"name\":\"Crypt\",\"floors\":[{\"name\":\"Ground\",\"rooms\":[{\"id\":\"a\",\"name\":\"Hall\",\"w\":6,\"h\":6,\"kind\":\"room\",\"lit\":true}],\"links\":[]}]}\n```\nEnjoy!";
        let v = parse_spec(reply).unwrap();
        assert_eq!(v["name"], "Crypt");
        assert!(parse_spec("{\"name\":\"x\",\"floors\":[]}").is_none());
        assert!(parse_spec("{\"name\":\"x\",\"floors\":[{\"name\":\"G\",\"rooms\":[]}]}").is_none());
        assert!(parse_spec("no json here").is_none());
        // braces inside strings do not end the object early
        assert!(parse_spec("{\"name\":\"a } b\",\"floors\":[{\"name\":\"G\",\"rooms\":[{\"id\":\"a\"}]}]}").is_some());
    }

    #[test]
    fn the_prompt_carries_the_locations_words() {
        let e = Entity { name: "Iron Gate".into(), kind: "location".into(), subtype: "fortress".into(), summary: "A north gate".into(), body: "Guarded by wardens.".into(), tags: "gate".into(), image_url: String::new() };
        let t = describe(&e, "make it flooded", 2, &[("Gate at dawn".into(), String::new())]);
        for needle in ["Iron Gate", "fortress", "A north gate", "Guarded by wardens.", "Gate at dawn", "make it flooded", "2 floor(s)"] {
            assert!(t.contains(needle), "{needle}");
        }
    }
}
