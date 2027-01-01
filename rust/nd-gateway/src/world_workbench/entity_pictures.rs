//! Pass 2c (docs/WORKBENCH_PRIMARY.md): Workbench looks at the pictures of the entries it reads, before it asks or writes.
//!
//! The portrait comes first, then the pictures in the text, then the kept ones; every entry gets one before any gets a second, tagged entries first. A
//! picture is described once by the flow's model and kept in `ai_media_reads` (by address, size and time), so questions, confirmation and answer all use
//! the same text. The model is given a smaller copy made in memory; nothing about the stored file changes. Pictures players cannot see never reach an image
//! prompt.
use crate::config::Config;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use super::focus::{MENTIONED, TAGGED};
use super::light::Tier;
use super::{clean, media, writes};

/// The values of "Look at pictures": the project's setting, and what one message or draft may say instead
pub(super) const SETTINGS: [&str; 3] = ["auto", "tagged", "off"];
pub(super) const BLIND: &str = "This model was loaded without its vision part, so pictures were not looked at. Load it with the vision projector in Unsloth Studio.";
/// The most pictures that also go to the model with the final writing request
const SENT: usize = 4;
/// The most pictures a card lists
const LISTED: usize = 12;
/// A Large model with at least this window is also given the pictures themselves
const PICTURE_WINDOW: i64 = 32_000;

/// How many pictures one message may have described for the first time
pub(super) fn limit_of(tier: Tier, window: i64) -> usize {
    match tier {
        Tier::Large if window >= PICTURE_WINDOW => 4,
        Tier::Large => 3,
        Tier::Compact => 2,
        Tier::Small => 1,
    }
}

pub(super) fn sends_pictures(tier: Tier, window: i64) -> bool {
    tier == Tier::Large && window >= PICTURE_WINDOW
}

/// One picture of an entry that was read
#[derive(Clone, Debug)]
pub(super) struct Picture {
    pub entity_id: i64,
    pub entity: String,
    pub how: &'static str,
    pub url: String,
    pub label: String,
    /// where it is on the entry: "portrait", "text", "kept" or "note"
    pub place: &'static str,
    pub caption: String,
    pub hidden: bool,
    /// "new" (to be looked at), "looked", "known", "limit", "off", "blind", "skipped", "failed"
    pub state: &'static str,
    pub why: String,
    path: PathBuf,
    scaled: bool,
}

/// Can the file be sent? Its header says so here (cheap, for every picture listed); `readable` decodes the few that are looked at. Ok(true): a smaller copy
/// is made of it.
fn usable(path: &std::path::Path, side: u32) -> Result<bool, &'static str> {
    let len = std::fs::metadata(path).map_err(|_| "the file is missing")?.len();
    if len > media::MAX_IMAGE_BYTES {
        return Err("the picture is over 40 MiB");
    }
    if crate::imaging::too_large_for_model(path) {
        return Err("the picture is too large for the model");
    }
    let reader = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).ok_or("the file cannot be read")?;
    // this build cannot decode AVIF: ffprobe says its size
    if reader.format() == Some(image::ImageFormat::Avif) {
        return Ok(crate::imaging::first_frame_dims(path).is_some_and(|(w, h)| w.max(h) > side));
    }
    let (w, h) = reader.into_dimensions().map_err(|_| "the file is not a picture that can be read")?;
    Ok(w.max(h) > side)
}

/// The whole file decodes, so one broken picture cannot fail a request
fn readable(path: &std::path::Path) -> bool {
    image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).is_some_and(|r| r.format() == Some(image::ImageFormat::Avif) || r.decode().is_ok())
}

/// The pictures of the entries, in the order they are looked at. `setting`: "off" lists none; "tagged" leaves those of named entries unlooked.
pub(super) fn choose(db: &Connection, wid: i64, tagged: &[i64], mentioned: &[i64], setting: &str, open_pictures: bool) -> Vec<Picture> {
    let ids: Vec<(i64, &'static str)> = tagged.iter().map(|i| (*i, TAGGED)).chain(mentioned.iter().filter(|i| !tagged.contains(i)).map(|i| (*i, MENTIONED))).collect();
    if setting == "off" || ids.is_empty() {
        return vec![];
    }
    let only: Vec<i64> = ids.iter().map(|x| x.0).collect();
    let world = media::load(db, wid, Some(&only));
    let mut per_entry: Vec<Vec<Picture>> = vec![];
    for (id, how) in ids {
        let portrait: String = db.query_row("SELECT COALESCE(image_url,'') FROM entities WHERE id=?1 AND world_id=?2", params![id, wid], |r| r.get(0)).unwrap_or_default();
        let mut found: Vec<(u8, Picture)> = world.entity(id).into_iter().filter(|(m, _)| m.kind == "image" && !(open_pictures && m.hidden)).map(|(m, _)| {
            let (rank, place, mut label) = match m.place.as_str() {
                _ if m.url == portrait => (0, "portrait", format!("portrait of {}", m.entity)),
                "In the text" => (1, "text", format!("picture in the text of {}", m.entity)),
                "In a note" => (3, "note", format!("picture in a note of {}", m.entity)),
                _ => (2, "kept", format!("kept picture of {}", m.entity)),
            };
            if !m.caption.trim().is_empty() && m.url != portrait {
                label.push_str(&format!(": {}", clean(&m.caption, 60)));
            }
            let mut p = Picture { entity_id: id, entity: m.entity.clone(), how, url: m.url.clone(), label, place, caption: clean(&m.caption, 60), hidden: m.hidden, state: "new", why: String::new(), path: PathBuf::new(), scaled: false };
            match media::disk(&world.uploads, &m.url).filter(|_| media::image_mime(&m.url).is_some()) {
                None => (p.state, p.why) = ("failed", "not an uploaded picture".into()),
                Some(path) => {
                    match usable(&path, crate::imaging::model_side(&m.url)) {
                        Err(why) => (p.state, p.why) = ("failed", why.into()),
                        Ok(scaled) => {
                            p.scaled = scaled;
                            if media::stored_description(db, wid, &m.url).is_some() {
                                p.state = "known";
                            } else if setting == "tagged" && how == MENTIONED {
                                (p.state, p.why) = ("off", "Look at pictures is set to Tagged only".into());
                            }
                        }
                    }
                    p.path = path;
                }
            }
            (rank, p)
        }).collect();
        found.sort_by_key(|x| x.0);
        per_entry.push(found.into_iter().map(|x| x.1).collect());
    }
    let mut out: Vec<Picture> = vec![];
    let rounds = per_entry.iter().map(Vec::len).max().unwrap_or(0);
    // the tagged entries' pictures of a round come before the named ones'
    for round in 0..rounds {
        for list in &per_entry {
            if let Some(p) = list.get(round) {
                if !out.iter().any(|o| o.url == p.url) {
                    out.push(p.clone());
                }
            }
        }
    }
    out
}

fn flags() -> &'static Mutex<HashSet<(String, String)>> {
    static F: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    F.get_or_init(Default::default)
}

fn flag(db_path: &std::path::Path, key: &str) -> (String, String) {
    (db_path.display().to_string(), key.to_string())
}

/// "Skip" while pictures are being looked at
pub(super) fn request_skip(db_path: &std::path::Path, key: &str) {
    if let Ok(mut f) = flags().lock() {
        f.insert(flag(db_path, key));
    }
}

fn skipped(db_path: &std::path::Path, key: &str) -> bool {
    flags().lock().is_ok_and(|f| f.contains(&flag(db_path, key)))
}

pub(super) fn clear_skip(db_path: &std::path::Path, key: &str) {
    if let Ok(mut f) = flags().lock() {
        f.remove(&flag(db_path, key));
    }
}

/// Models Studio says nothing about that failed on a picture: not tried again
fn remembered_blind(db_path: &std::path::Path, model: &str) -> bool {
    skipped(db_path, &format!("blind:{model}"))
}

/// Does the model read pictures? None: not told.
pub(super) async fn vision(cfg: &Config, b: &crate::ai::Backend, model: &str) -> Option<bool> {
    if super::model_facts(model).and_then(|f| f.is_vision) == Some(false) || remembered_blind(&cfg.db_path, model) {
        return Some(false);
    }
    media::vision_capable(b).await
}

async fn describe_one(cfg: &Config, b: &crate::ai::Backend, model: &str, wid: i64, p: &Picture) -> Result<(), String> {
    let (size, mtime) = media::stat(&p.path).ok_or("the file is missing")?;
    let what = format!("Describe this picture. It is the {}.", p.label);
    let text = media::describe_image(b, model, &p.path, crate::imaging::model_side(&p.url), media::PICTURE_TOKENS, &what).await?;
    if text.is_empty() {
        return Err("the model returned no text".into());
    }
    let db = writes::open(cfg).ok_or("the database is busy")?;
    media::store(&db, wid, &p.url, "image", size, mtime, &text, model);
    Ok(())
}

/// Describe up to `limit` of the pictures that have no description yet, one at a time. `key` names this run for Skip; `progress` is told what is being
/// looked at. True when the model cannot read pictures.
#[allow(clippy::too_many_arguments)]
pub(super) async fn look(cfg: &Config, b: &crate::ai::Backend, model: &str, wid: i64, pictures: &mut [Picture], limit: usize, key: &str, progress: &mut (dyn FnMut(String) + Send)) -> bool {
    let waiting = pictures.iter().filter(|p| p.state == "new").count();
    let seen = if waiting > 0 || pictures.iter().any(|p| p.state == "known") { vision(cfg, b, model).await } else { None };
    let mut blind = seen == Some(false);
    let total = waiting.min(limit);
    let mut n = 0;
    for p in pictures.iter_mut().filter(|p| p.state == "new") {
        if blind {
            (p.state, p.why) = ("blind", BLIND.into());
            continue;
        }
        if n == total {
            (p.state, p.why) = ("limit", "limit".into());
            continue;
        }
        n += 1;
        if skipped(&cfg.db_path, key) {
            (p.state, p.why) = ("skipped", "skipped".into());
            continue;
        }
        if !readable(&p.path) {
            (p.state, p.why) = ("failed", "the file is not a picture that can be read".into());
            continue;
        }
        progress(format!("Looking at the {} ({n} of {total})", p.label));
        let made = tokio::select! {
            r = describe_one(cfg, b, model, wid, p) => Some(r),
            _ = async { while !skipped(&cfg.db_path, key) { tokio::time::sleep(Duration::from_millis(100)).await; } } => None,
        };
        match made {
            None => (p.state, p.why) = ("skipped", "skipped".into()),
            Some(Ok(())) => p.state = "looked",
            Some(Err(why)) => {
                // Studio says nothing about pictures and the server refused this one: taken as a model that cannot see
                if seen.is_none() && why.starts_with("[AI ") && !why.starts_with("[AI unavailable") {
                    request_skip(&cfg.db_path, &format!("blind:{model}"));
                    blind = true;
                    (p.state, p.why) = ("blind", BLIND.into());
                } else {
                    eprintln!("[pictures] {model}: {} not read: {}", p.url, clean(&why, 240));
                    (p.state, p.why) = ("failed", clean(&why, 160));
                }
            }
        }
    }
    clear_skip(&cfg.db_path, key);
    blind
}

/// The pictures that go with the final writing request: those with a description, tagged first
pub(super) fn to_send(pictures: &[Picture], setting: &str) -> Vec<Picture> {
    pictures.iter().filter(|p| matches!(p.state, "looked" | "known") && !(setting == "tagged" && p.how == MENTIONED)).take(SENT).cloned().collect()
}

fn named(p: &Picture) -> String {
    format!("{}{}", p.label, if p.hidden { " (GM-only)" } else { "" })
}

/// The pictures as attachments of the question's message (the model request builds its scaled copies)
pub(super) fn attachments(sent: &[Picture]) -> Vec<Value> {
    sent.iter().map(|p| json!({"kind": "image", "url": p.url, "name": named(p)})).collect()
}

/// The same pictures as parts of a plain message (the Entities tab)
pub(super) fn parts(sent: &[Picture]) -> Vec<Value> {
    use base64::Engine;
    sent.iter().filter_map(|p| crate::imaging::for_model(&p.path, crate::imaging::model_side(&p.url)))
        .map(|(mime, bytes)| json!({"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))}})).collect()
}

pub(super) fn sent_note(sent: &[Picture]) -> String {
    if sent.is_empty() {
        return String::new();
    }
    let list: Vec<String> = sent.iter().enumerate().map(|(i, p)| format!("{}. {}", i + 1, named(p))).collect();
    format!("\n\nPICTURES SENT WITH THIS MESSAGE, in this order: {}. Use what they show. What is marked GM-only stays out of what players read.", list.join("; "))
}

/// What the card and the answer say about the pictures
pub(super) fn report(pictures: &[Picture]) -> Vec<Value> {
    pictures.iter().take(LISTED).map(|p| {
        let state = if p.state == "new" { "limit" } else { p.state };
        json!({"entity_id": p.entity_id, "entity": p.entity, "how": p.how, "url": p.url, "label": p.label, "place": p.place, "caption": p.caption, "state": state, "why": p.why, "gm_only": p.hidden,
            "scaled": p.scaled && matches!(state, "looked" | "known")})
    }).collect()
}

/// `POST /api/ai/projects/{pid}/pictures/look` `{entity_id, url, again?}`: "Look at this too" and "Look again". Only a picture of an entry of this world.
pub(super) async fn look_route(cfg: &Config, wid: i64, pid: i64, entity_id: i64, url: &str, again: bool) -> Result<String, (axum::http::StatusCode, String)> {
    use axum::http::StatusCode;
    let no = |s: StatusCode, w: &str| (s, w.to_string());
    let (picture, b) = {
        let db = writes::open(cfg).ok_or_else(|| no(StatusCode::SERVICE_UNAVAILABLE, "The database is busy"))?;
        let known = db.query_row("SELECT 1 FROM entities WHERE id=?1 AND world_id=?2", params![entity_id, wid], |_| Ok(())).optional().ok().flatten().is_some();
        let mut all = if known { choose(&db, wid, &[entity_id], &[], "auto", false) } else { vec![] };
        all.retain(|p| p.url == url);
        let picture = all.pop().ok_or_else(|| no(StatusCode::NOT_FOUND, "No such picture of an entry in this world"))?;
        if picture.state == "failed" {
            return Err((StatusCode::UNPROCESSABLE_ENTITY, picture.why));
        }
        if picture.state == "known" && !again {
            return media::stored_description(&db, wid, url).ok_or_else(|| no(StatusCode::NOT_FOUND, "No description"));
        }
        let b = super::settings::backend_for(&db, wid, pid).ok_or_else(|| no(StatusCode::SERVICE_UNAVAILABLE, "The AI is not set up: choose a model in Settings first"))?;
        (picture, b)
    };
    let model = crate::ai::resolve_model(&b, &b.model).await.0;
    if vision(cfg, &b, &model).await == Some(false) {
        return Err(no(StatusCode::CONFLICT, BLIND));
    }
    describe_one(cfg, &b, &model, wid, &picture).await.map_err(|why| (StatusCode::BAD_GATEWAY, clean(&why, 200)))?;
    writes::open(cfg).and_then(|db| media::stored_description(&db, wid, url)).ok_or_else(|| no(StatusCode::INTERNAL_SERVER_ERROR, "The description could not be saved"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_follow_the_model() {
        assert_eq!((limit_of(Tier::Large, 65_536), limit_of(Tier::Large, 16_000), limit_of(Tier::Compact, 65_536), limit_of(Tier::Small, 8_000)), (4, 3, 2, 1));
        assert!(sends_pictures(Tier::Large, 32_768) && !sends_pictures(Tier::Large, 16_000) && !sends_pictures(Tier::Compact, 65_536));
    }
}
