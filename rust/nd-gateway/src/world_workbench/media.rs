//! The Workbench reads an entity's media: its portrait, kept pictures, pictures written into its text and notes, and its audio and video clips.
//!
//! * Pictures are described once by the loaded Studio model (one chat call with the picture as an `image_url` part), audio is transcribed with the
//!   gateway's own speech-to-text (stt.rs, same chunking and limits), a video uses its stored transcript, else its poster picture, else only its name.
//! * What is read is kept in `ai_media_reads`, keyed by the file (url) and its size and modification time: a changed file is read again, an unchanged
//!   one never is. Nothing here changes the world's own rows.
//! * The ranked world corpus and the `get_entity` read tool use that cache only: building the corpus never calls a model. The text is for the GM's
//!   Workbench; the player preview never touches it (it is built from what a player may see, not from this cache).

use super::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The largest picture file read: a large one is scaled in memory before it is sent
pub(super) const MAX_IMAGE_BYTES: u64 = 40 * 1024 * 1024;
pub(super) const MAX_AUDIO_BYTES: u64 = 200 * 1024 * 1024;
pub(super) const MAX_AUDIO_SECONDS: f64 = 3600.0;
pub(super) const DEFAULT_PER_RUN: usize = 25;
pub(super) const MAX_PER_RUN: usize = 100;
const STORED_CHARS: usize = 4000;
const CORPUS_CHARS: usize = 1500;
const SKIPPED_SHOWN: usize = 50;
/// The room for one description; a map has more to say (LM-21)
pub(super) const PICTURE_TOKENS: i64 = 500;
pub(super) const MAP_TOKENS: i64 = 1200;

const VISION_SYSTEM: &str = "You describe pictures for a tabletop campaign's reference notes so the text can be searched. Be short and factual (at most six sentences): any visible text written out exactly, the people or creatures (what they look like, what they do), the place, notable objects, and the style of the picture. Describe only what is visible; do not guess names or lore.";

/// One picture, clip or poster that belongs to an entity.
#[derive(Clone, Debug)]
pub(crate) struct Medium {
    pub entity_id: i64,
    pub entity: String,
    /// "image" | "audio" | "video"
    pub kind: &'static str,
    /// Portrait / In the text / In a note / Kept picture / Audio / Video
    pub place: String,
    pub url: String,
    pub name: String,
    pub caption: String,
    pub poster: String,
    /// a transcript that is already stored on the clip
    pub stored: String,
    /// players cannot see it: a hidden entry, a hidden kept picture or note, a picture inside a hidden block
    pub hidden: bool,
}

impl Medium {
    /// "[Portrait]", "[Audio: Name]" — the label the text carries.
    pub fn label(&self) -> String {
        let extra = match self.kind {
            "image" if self.place == "Kept picture" && !self.caption.is_empty() => Some(self.caption.as_str()),
            "audio" | "video" if !self.name.is_empty() => Some(self.name.as_str()),
            _ => None,
        };
        match extra {
            Some(e) => format!("{}: {}", self.place, clean(e, 80)),
            None => self.place.clone(),
        }
    }
}

pub(crate) enum State {
    Read { text: String, source: &'static str },
    Pending,
    Unreadable(String),
    NameOnly,
}

impl State {
    fn word(&self) -> &'static str {
        match self {
            State::Read { .. } => "read",
            State::Pending => "pending",
            State::Unreadable(_) => "unreadable",
            State::NameOnly => "name_only",
        }
    }
}

fn ext_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or("");
    path.rsplit('/').next().unwrap_or("").rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default()
}

fn kind_of(url: &str) -> &'static str {
    match ext_of(url).as_str() {
        "mp3" | "wav" | "ogg" | "oga" | "m4a" | "flac" | "opus" | "aac" => "audio",
        "mp4" | "webm" | "mov" | "mkv" | "m4v" => "video",
        _ => "image",
    }
}

pub(super) fn image_mime(url: &str) -> Option<&'static str> {
    match ext_of(url).as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "avif" => Some("image/avif"),
        _ => None,
    }
}

/// The file of an `/uploads/...` url, only when it stays under the uploads folder (same rule as the chat's attachments).
pub(super) fn disk(uploads: &Path, url: &str) -> Option<PathBuf> {
    let rest = url.split(['?', '#']).next()?.strip_prefix("/uploads/")?;
    let root = uploads.canonicalize().ok()?;
    let path = uploads.join(rest).canonicalize().ok()?;
    (path.starts_with(&root) && path.is_file()).then_some(path)
}

/// (size in bytes, modification time in milliseconds)
pub(super) fn stat(path: &Path) -> Option<(i64, i64)> {
    let m = std::fs::metadata(path).ok()?;
    let ms = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
    Some((m.len() as i64, ms))
}

pub(crate) fn uploads_of(db: &Connection) -> PathBuf {
    db.path().map(Path::new).and_then(Path::parent).map(|p| p.join("uploads")).unwrap_or_else(|| PathBuf::from("uploads"))
}

fn html_images(text: &str) -> Vec<String> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)<img\b[^>]*?\bsrc\s*=\s*["']([^"']+)["']"#).unwrap());
    re.captures_iter(text).map(|c| c[1].to_string()).collect()
}

fn s(m: &Map<String, Value>, k: &str) -> String {
    m.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

/// Every medium of one entity, as the GM sees them: `page_pictures` (kept pictures, the portrait, pictures written in the text and in the notes), pictures
/// written as `<img>` in the text or notes, then the clips attached to the entity. A file that is also an attached clip is listed once, as the clip.
pub(super) fn collect(entity: &Map<String, Value>, body: &str, notes: &[String], audio: &[Map<String, Value>], video: &[Map<String, Value>]) -> Vec<Medium> {
    let (entity_id, name) = (entity.get("id").and_then(Value::as_i64).unwrap_or(0), s(entity, "name"));
    let clip_urls: Vec<String> = audio.iter().chain(video.iter()).map(|c| s(c, "file_url")).collect();
    let mut out: Vec<Medium> = vec![];
    let mut seen: Vec<String> = vec![];
    let push = |out: &mut Vec<Medium>, seen: &mut Vec<String>, url: &str, place: &str, caption: &str| {
        if url.is_empty() || seen.iter().any(|u| u == url) || clip_urls.iter().any(|u| u == url) {
            return;
        }
        seen.push(url.to_string());
        out.push(Medium { entity_id, entity: name.clone(), kind: kind_of(url), place: place.to_string(), url: url.to_string(), name: String::new(), caption: caption.to_string(), poster: String::new(), stored: String::new(), hidden: false });
    };
    for p in crate::entity_media::page_pictures(entity, body, notes, true).unwrap_or_default() {
        let place = match p.get("where").and_then(Value::as_str).unwrap_or("") {
            "portrait" => "Portrait",
            "body" => "In the text",
            "note" => "In a note",
            _ => "Kept picture",
        };
        push(&mut out, &mut seen, &s(&p, "url"), place, &s(&p, "caption"));
    }
    for u in html_images(body) {
        push(&mut out, &mut seen, &u, "In the text", "");
    }
    for t in notes {
        for u in html_images(t) {
            push(&mut out, &mut seen, &u, "In a note", "");
        }
    }
    for (rows, kind) in [(audio, "audio"), (video, "video")] {
        for c in rows {
            let url = s(c, "file_url");
            if url.is_empty() {
                continue;
            }
            out.push(Medium { entity_id, entity: name.clone(), kind: if kind == "audio" { "audio" } else { "video" }, place: if kind == "audio" { "Audio".into() } else { "Video".into() },
                url, name: s(c, "name"), caption: String::new(), poster: s(c, "poster_url"), stored: s(c, "transcript"), hidden: c.get("visible_to_players").and_then(Value::as_i64) == Some(0) });
        }
    }
    out
}

/// What is read from a file: its url and the cache kind. A video with no transcript is read through its poster picture.
fn target(m: &Medium) -> Option<(&str, &'static str)> {
    match m.kind {
        "image" => Some((&m.url, "image")),
        "audio" => Some((&m.url, "audio")),
        _ if m.stored.trim().is_empty() && !m.poster.is_empty() => Some((&m.poster, "image")),
        _ => None,
    }
}

type CacheRow = (i64, i64, String);

pub(super) struct World {
    pub uploads: PathBuf,
    ents: Vec<(Map<String, Value>, String)>,
    notes: HashMap<i64, Vec<String>>,
    audio: HashMap<i64, Vec<Map<String, Value>>>,
    video: HashMap<i64, Vec<Map<String, Value>>>,
    cache: HashMap<(String, String), CacheRow>,
    /// entries players cannot see, and the texts of the notes they can
    hidden_entries: std::collections::HashSet<i64>,
    open_notes: HashMap<i64, Vec<String>>,
}

fn clip_rows(db: &Connection, table: &str, wid: i64) -> HashMap<i64, Vec<Map<String, Value>>> {
    let mut out: HashMap<i64, Vec<Map<String, Value>>> = HashMap::new();
    let Ok(mut st) = db.prepare(&format!("SELECT * FROM {table} WHERE world_id=?1 AND entity_id IS NOT NULL ORDER BY created_at DESC, id DESC")) else { return out };
    let rows = st.query_map(params![wid], |r| crate::layout::row_map(r)).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default();
    for r in rows {
        if let Some(e) = r.get("entity_id").and_then(Value::as_i64) {
            out.entry(e).or_default().push(r);
        }
    }
    out
}

fn cache_rows(db: &Connection, wid: i64) -> HashMap<(String, String), CacheRow> {
    let mut out = HashMap::new();
    if let Ok(mut st) = db.prepare("SELECT url, kind, size, mtime, text FROM ai_media_reads WHERE world_id=?1") {
        for (u, k, size, mtime, text) in st.query_map(params![wid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?, r.get::<_, String>(4)?)))
            .map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            out.insert((u, k), (size, mtime, text));
        }
    }
    out
}

/// The world's entities with their notes, clips and the cache. `only` limits it to those entity ids.
pub(super) fn load(db: &Connection, wid: i64, only: Option<&[i64]>) -> World {
    let mut ents = vec![];
    let mut hidden_entries = std::collections::HashSet::new();
    if let Ok(mut st) = db.prepare("SELECT id FROM entities WHERE world_id=?1 AND COALESCE(visible_to_players,1)=0") {
        hidden_entries = st.query_map(params![wid], |r| r.get::<_, i64>(0)).map(|it| it.flatten().collect()).unwrap_or_default();
    }
    if let Ok(mut st) = db.prepare("SELECT id, name, image_url, media_images_json, COALESCE(body,'') FROM entities WHERE world_id=?1 ORDER BY id") {
        let rows = st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, String>(4)?)))
            .map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default();
        for (id, name, image, kept, body) in rows {
            if only.is_some_and(|o| !o.contains(&id)) {
                continue;
            }
            let mut m = Map::new();
            m.insert("id".into(), json!(id));
            m.insert("world_id".into(), json!(wid));
            m.insert("name".into(), json!(name));
            m.insert("image_url".into(), image.map(Value::String).unwrap_or(Value::Null));
            m.insert("media_images_json".into(), kept.map(Value::String).unwrap_or(Value::Null));
            ents.push((m, body));
        }
    }
    let mut notes: HashMap<i64, Vec<String>> = HashMap::new();
    let mut open_notes: HashMap<i64, Vec<String>> = HashMap::new();
    // an older table without the column has no hidden notes
    let visible = if db.prepare("SELECT visible_to_players FROM entity_notes LIMIT 0").is_ok() { "COALESCE(n.visible_to_players,1)" } else { "1" };
    if let Ok(mut st) = db.prepare(&format!("SELECT n.entity_id, COALESCE(n.content,''), {visible} FROM entity_notes n JOIN entities e ON e.id=n.entity_id WHERE e.world_id=?1 ORDER BY n.id")) {
        for (id, text, open) in st.query_map(params![wid], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).map(|it| it.flatten().collect::<Vec<_>>()).unwrap_or_default() {
            if open != 0 {
                open_notes.entry(id).or_default().push(text.clone());
            }
            notes.entry(id).or_default().push(text);
        }
    }
    World { uploads: uploads_of(db), ents, notes, audio: clip_rows(db, "audio_clips", wid), video: clip_rows(db, "video_clips", wid), cache: cache_rows(db, wid), hidden_entries, open_notes }
}

impl World {
    fn state(&self, m: &Medium) -> State {
        if !m.stored.trim().is_empty() {
            return State::Read { text: m.stored.trim().to_string(), source: "transcript" };
        }
        let Some((url, kind)) = target(m) else { return State::NameOnly };
        if url.starts_with("data:") {
            return State::Unreadable("a picture pasted into the text, not a file".into());
        }
        if !url.starts_with("/uploads/") {
            return State::Unreadable(if url.starts_with("http") { "a web address, not an uploaded file".into() } else { "not an uploaded file".into() });
        }
        let Some((path, (size, mtime))) = disk(&self.uploads, url).and_then(|p| stat(&p).map(|st| (p, st))) else { return State::Unreadable("the file is missing".into()) };
        if kind == "image" {
            if image_mime(&path.to_string_lossy()).is_none() {
                return State::Unreadable("not a png, jpg, webp, avif or gif picture".into());
            }
            if size as u64 > MAX_IMAGE_BYTES {
                return State::Unreadable("the picture is over 40 MiB".into());
            }
        } else {
            if kind_of(url) != "audio" {
                return State::Unreadable("not an audio file".into());
            }
            if size as u64 > MAX_AUDIO_BYTES {
                return State::Unreadable("the recording is over 200 MiB".into());
            }
        }
        match self.cache.get(&(url.to_string(), kind.to_string())) {
            Some((cs, cm, text)) if *cs == size && *cm == mtime && !text.trim().is_empty() => State::Read { text: text.clone(), source: "read" },
            _ => State::Pending,
        }
    }

    pub fn all(&self) -> Vec<(Medium, State)> {
        let mut out = vec![];
        for (e, body) in &self.ents {
            out.extend(self.of_entity(e, body));
        }
        out
    }

    fn of_entity(&self, e: &Map<String, Value>, body: &str) -> Vec<(Medium, State)> {
        let id = e.get("id").and_then(Value::as_i64).unwrap_or(0);
        let none: Vec<String> = vec![];
        let none_c: Vec<Map<String, Value>> = vec![];
        let items = collect(e, body, self.notes.get(&id).unwrap_or(&none), self.audio.get(&id).unwrap_or(&none_c), self.video.get(&id).unwrap_or(&none_c));
        let public_body = super::without_hidden(body);
        let portrait = e.get("image_url").and_then(Value::as_str).unwrap_or("").to_string();
        let kept_hidden: Vec<String> = e.get("media_images_json").and_then(Value::as_str).and_then(|j| serde_json::from_str::<Value>(j).ok()).and_then(|v| v.as_array().cloned()).unwrap_or_default()
            .iter().filter(|k| k["visible"].as_bool() != Some(true)).filter_map(|k| k["url"].as_str().map(str::to_string)).collect();
        let entry_hidden = self.hidden_entries.contains(&id);
        items.into_iter().map(|mut m| {
            m.hidden |= entry_hidden || match m.place.as_str() {
                _ if m.url == portrait => false,
                "Kept picture" => kept_hidden.contains(&m.url),
                "In the text" => !public_body.contains(&m.url),
                "In a note" => !self.open_notes.get(&id).is_some_and(|n| n.iter().any(|t| t.contains(&m.url))),
                _ => false,
            };
            let st = self.state(&m);
            (m, st)
        }).collect()
    }

    /// The "Media" text of one entry: what was read of its pictures and clips. `open_pictures`: hidden ones are left out; else they are marked GM-only.
    pub fn text_of(&self, id: i64, open_pictures: bool) -> Option<String> {
        media_lines(self.entity(id), open_pictures)
    }

    /// The pictures of an entry with no description yet, by label (and caption)
    pub fn unread_of(&self, id: i64, open_pictures: bool) -> Vec<String> {
        self.entity(id).into_iter().filter(|(m, st)| m.kind == "image" && !(open_pictures && m.hidden) && !matches!(st, State::Read { .. }))
            .map(|(m, _)| match m.caption.trim() {
                "" => m.label(),
                c if m.place == "Kept picture" => format!("{} (caption: {})", m.place, clean(c, 80)),
                c => format!("{} (caption: {})", m.label(), clean(c, 80)),
            }).collect()
    }

    pub fn entity(&self, id: i64) -> Vec<(Medium, State)> {
        self.ents.iter().find(|(e, _)| e.get("id").and_then(Value::as_i64) == Some(id)).map(|(e, b)| self.of_entity(e, b)).unwrap_or_default()
    }
}

fn media_lines(items: Vec<(Medium, State)>, open_pictures: bool) -> Option<String> {
    let lines: Vec<String> = items.into_iter().filter_map(|(m, st)| match st {
        State::Read { .. } if open_pictures && m.hidden => None,
        State::Read { text, .. } => Some(format!("[{}{}] {}", m.label(), if m.hidden && m.kind == "image" { ", GM-only" } else { "" }, clean(&text, CORPUS_CHARS))),
        _ => None,
    }).collect();
    (!lines.is_empty()).then(|| format!("Media\n{}", lines.join("\n")))
}

/// "Media" section text for each entity that has read media (cache and stored transcripts only; never a model call). `open_pictures`: what players cannot
/// see is left out (an image prompt).
pub(super) fn corpus_texts(db: &Connection, wid: i64, open_pictures: bool) -> HashMap<i64, String> {
    let has = |sql: &str| db.query_row(sql, params![wid], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0;
    let any = has("SELECT EXISTS(SELECT 1 FROM ai_media_reads WHERE world_id=?1)")
        || has("SELECT EXISTS(SELECT 1 FROM audio_clips WHERE world_id=?1 AND entity_id IS NOT NULL AND trim(COALESCE(transcript,''))<>'')")
        || has("SELECT EXISTS(SELECT 1 FROM video_clips WHERE world_id=?1 AND entity_id IS NOT NULL AND trim(COALESCE(transcript,''))<>'')");
    let mut out = HashMap::new();
    if !any {
        return out;
    }
    let world = load(db, wid, None);
    for (e, body) in &world.ents {
        if let Some(text) = media_lines(world.of_entity(e, body), open_pictures) {
            out.insert(e.get("id").and_then(Value::as_i64).unwrap_or(0), text);
        }
    }
    out
}

/// The media of one entity for the `get_entity` read tool: each with its state and, when read, its text.
pub(super) fn describe(db: &Connection, wid: i64, entity_id: i64) -> Value {
    let world = load(db, wid, Some(&[entity_id]));
    Value::Array(world.entity(entity_id).into_iter().map(|(m, st)| {
        let mut v = json!({"kind": m.kind, "place": m.place, "label": m.label(), "url": m.url, "name": m.name, "status": st.word()});
        match st {
            State::Read { text, source } => { v["text"] = json!(clean(&text, STORED_CHARS)); v["source"] = json!(source); }
            State::Unreadable(why) => v["reason"] = json!(why),
            _ => {}
        }
        v
    }).collect())
}

/// How much of the world's media is read, and why the rest is not (counts only: nothing is read or called here).
pub(super) fn coverage(db: &Connection, wid: i64, pid: i64) -> Value {
    let world = load(db, wid, None);
    let (mut total, mut read, mut pending, mut unreadable, mut name_only) = (0, 0, 0, 0, 0);
    let mut by_kind: Map<String, Value> = Map::new();
    let mut reasons: HashMap<String, i64> = HashMap::new();
    let mut examples: Vec<Value> = vec![];
    let mut entities = std::collections::HashSet::new();
    for (m, st) in world.all() {
        total += 1;
        entities.insert(m.entity_id);
        let k = by_kind.entry(m.kind.to_string()).or_insert(json!({"total": 0, "read": 0, "pending": 0, "unreadable": 0, "name_only": 0}));
        k["total"] = json!(k["total"].as_i64().unwrap_or(0) + 1);
        k[st.word()] = json!(k[st.word()].as_i64().unwrap_or(0) + 1);
        match st {
            State::Read { .. } => read += 1,
            State::Pending => pending += 1,
            State::NameOnly => name_only += 1,
            State::Unreadable(why) => {
                unreadable += 1;
                *reasons.entry(why.clone()).or_insert(0) += 1;
                if examples.len() < 20 {
                    examples.push(json!({"entity_id": m.entity_id, "entity": m.entity, "label": m.label(), "url": m.url, "reason": why}));
                }
            }
        }
    }
    let mut reasons: Vec<Value> = reasons.into_iter().map(|(r, n)| json!({"reason": r, "count": n})).collect();
    reasons.sort_by(|a, b| b["count"].as_i64().cmp(&a["count"].as_i64()).then(a["reason"].as_str().cmp(&b["reason"].as_str())));
    let last = db.query_row("SELECT status, result_json, updated_at FROM ai_project_jobs WHERE project_id=?1 AND world_id=?2 AND playbook='media_read' ORDER BY id DESC LIMIT 1", params![pid, wid],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))).optional().ok().flatten().map(|(status, raw, at)| {
        let res = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
        json!({"status": status, "updated_at": at, "done": res["done"], "total": res["total"], "read": res["read"], "notes": res["notes"], "skipped": res["skipped"]})
    }).unwrap_or(Value::Null);
    json!({"ok": true, "total": total, "read": read, "pending": pending, "unreadable": unreadable, "name_only": name_only, "entities_with_media": entities.len(),
        "by_kind": by_kind, "reasons": reasons, "unreadable_examples": examples, "last_run": last, "policy_allows": policy_allows(db, wid, pid, "entities"),
        "per_run_default": DEFAULT_PER_RUN, "per_run_max": MAX_PER_RUN})
}

/// Is a media-read job of this project running right now?
pub(super) fn running(db: &Connection, wid: i64, pid: i64) -> bool {
    db.query_row("SELECT EXISTS(SELECT 1 FROM ai_project_jobs WHERE project_id=?1 AND world_id=?2 AND playbook='media_read' AND status='running')", params![pid, wid], |r| r.get::<_, i64>(0)).unwrap_or(0) > 0
}

pub(super) fn pending_count(db: &Connection, wid: i64, only: Option<&[i64]>) -> usize {
    load(db, wid, only).all().iter().filter(|(_, st)| matches!(st, State::Pending)).count()
}

pub(super) fn store(db: &Connection, wid: i64, url: &str, kind: &str, size: i64, mtime: i64, text: &str, model: &str) {
    let _ = db.execute(
        "INSERT INTO ai_media_reads (world_id,url,kind,size,mtime,text,model,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(world_id,url,kind) DO UPDATE SET size=excluded.size,mtime=excluded.mtime,text=excluded.text,model=excluded.model,created_at=excluded.created_at",
        params![wid, url, kind, size, mtime, clean(text, STORED_CHARS), model, now_secs()],
    );
}

/// The description stored for a picture, when there is one
pub(super) fn stored_description(db: &Connection, wid: i64, url: &str) -> Option<String> {
    // only the description of the file as it is now: a changed file has to be looked at again
    let (size, mtime) = disk(&uploads_of(db), url).and_then(|p| stat(&p))?;
    db.query_row("SELECT text FROM ai_media_reads WHERE world_id=?1 AND url=?2 AND kind='image' AND size=?3 AND mtime=?4", params![wid, url, size, mtime], |r| r.get::<_, String>(0)).ok().filter(|t| !t.trim().is_empty())
}

/// (LM-21) What stands for an attached picture the loaded model cannot read: a text attachment that says so, with what is known about the picture
pub(super) fn unseen_note(db: &Connection, wid: i64, attachment: &Value) -> Value {
    let s = |k: &str| attachment.get(k).and_then(Value::as_str).unwrap_or("").trim();
    let (url, name) = (s("url"), if s("name").is_empty() { "picture" } else { s("name") });
    let known = Some(s("text").to_string()).filter(|t| !t.is_empty()).or_else(|| stored_description(db, wid, url));
    let what = match known {
        Some(t) => format!("A stored description of it: {}", clean(&t, CORPUS_CHARS)),
        None => "No description of it is stored. Do not guess what is in it.".to_string(),
    };
    json!({"kind": "document", "url": url, "name": format!("{name} (a picture, not sent)"),
        "text": format!("The loaded model was loaded without pictures, so this picture was not sent. Say so to the GM.\n{what}")})
}

/// `is_vision` as Studio reports it for the loaded model: `Some(false)` = it cannot read pictures, `None` = not told.
pub(super) async fn vision_capable(b: &crate::ai::Backend) -> Option<bool> {
    let st = crate::studio::send_for(b, "GET", "/api/inference/status", None, 10).await.ok()?;
    st.get("is_vision").and_then(Value::as_bool)
}

/// One picture described by the model: scaled to `side` on its long side (LM-21), in at most `room` tokens
pub(super) async fn describe_image(b: &crate::ai::Backend, model: &str, path: &Path, side: u32, room: i64, ask: &str) -> Result<String, String> {
    use base64::Engine;
    let owned = path.to_path_buf();
    let (mime, bytes) = tokio::task::spawn_blocking(move || crate::imaging::for_model(&owned, side).ok_or_else(|| if crate::imaging::too_large_for_model(&owned) { "the picture is too large for the model" } else { "could not read the file" }))
        .await.map_err(|_| "could not read the file")??;
    let data = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    let messages = [json!({"role": "user", "content": [{"type": "text", "text": ask}, {"type": "image_url", "image_url": {"url": data}}]})];
    let mut extra = Map::new();
    extra.insert("num_predict".into(), json!(room));
    let out = crate::ai::generate_chat(b, model, VISION_SYSTEM, &messages, false, &extra).await;
    if out.starts_with("[AI ") || out.starts_with("[empty response") {
        return Err(clean(&out, 240));
    }
    Ok(out.trim().to_string())
}

/// Read one picture or clip into the world's media cache: a picture through the vision model, a clip
/// through speech-to-text. Ok(the text) when it was stored; Err((why, backend_down)) when it was skipped —
/// `why` is what the job lists, and `backend_down` says the loop should stop rather than try again.
/// The media read job and a single entity's stats run both come through here, so one item never needs a job.
pub(crate) async fn read_one(cfg: &Config, b: &crate::ai::Backend, model: &str, uploads: &Path, wid: i64, m: &Medium, vision: &mut Option<Option<bool>>) -> Result<String, (String, bool)> {
    let Some((url, kind)) = target(m) else { return Err(("nothing to read".into(), false)) };
    let Some(path) = disk(uploads, url) else { return Err(("the file is missing".into(), false)) };
    let Some((size, mtime)) = stat(&path) else { return Err(("the file is missing".into(), false)) };
    let stt_model = crate::stt::stt_model(cfg);
    let result: Result<String, String> = if kind == "image" {
        if vision.is_none() {
            *vision = Some(vision_capable(b).await);
        }
        if *vision == Some(Some(false)) {
            return Err(("the loaded model cannot read pictures".to_string(), false));
        }
        describe_image(b, model, &path, crate::imaging::model_side(url), PICTURE_TOKENS, &format!("Describe this picture. It belongs to: {} ({}).", m.entity, m.place)).await
    } else {
        match crate::stt::duration(&path).await {
            Some(d) if d > MAX_AUDIO_SECONDS => Err(format!("the recording is longer than {} minutes", (MAX_AUDIO_SECONDS / 60.0) as i64)),
            _ => crate::stt::transcribe(b, &path, &stt_model, None, &|_, _| {}, &|_| {}).await.map_err(|e| clean(&e.message, 240)),
        }
    };
    match result {
        Ok(text) if !text.trim().is_empty() => {
            let Some(db) = writes::open(cfg) else { return Err(("the database is busy".into(), false)) };
            store(&db, wid, url, kind, size, mtime, &text, if kind == "audio" { &stt_model } else { model });
            Ok(text.trim().to_string())
        }
        Ok(_) => Err(("the model returned no text".into(), false)),
        Err(why) => Err((why, false)),
    }
}

/// What is known and what is waiting about one entity's media, for a single-entity run.
pub(crate) fn entity_media(db: &Connection, wid: i64, entity_id: i64) -> Vec<(Medium, State)> {
    load(db, wid, None).entity(entity_id)
}

/// Start a read: the job row, then the work in the background. Returns the job id.
pub(super) fn start(cfg: &Config, db: &Connection, wid: i64, pid: i64, only: Option<Vec<i64>>, max_items: usize) -> Option<i64> {
    let pending = pending_count(db, wid, only.as_deref());
    let total = pending.min(max_items);
    let jid = super::agent::insert_job(db, wid, pid, "media_read", &json!([{"step": "read entity media", "detail": format!("{total} of {pending} unread")}]),
        &json!({"phase": "start", "done": 0, "total": total, "unread_in_world": pending, "read": 0, "notes": [], "skipped": []}))?;
    let (cfg, max) = (cfg.clone(), max_items);
    tokio::runtime::Handle::try_current().ok()?.spawn(async move { crate::ai::call::in_job(super::agent::still_running(&cfg, jid), run(cfg, wid, pid, jid, only, max)).await });
    Some(jid)
}

async fn run(cfg: Config, wid: i64, pid: i64, jid: i64, only: Option<Vec<i64>>, max_items: usize) {
    let (work, backend, uploads) = {
        let Some(db) = writes::open(&cfg) else { return };
        let w = load(&db, wid, only.as_deref());
        let work: Vec<Medium> = w.all().into_iter().filter(|(_, st)| matches!(st, State::Pending)).map(|(m, _)| m).collect();
        (work, crate::ai::backend(&db), w.uploads)
    };
    let total = work.len().min(max_items);
    let (mut done, mut read) = (0usize, 0usize);
    let mut notes: Vec<String> = vec![];
    let mut skipped: Vec<Value> = vec![];
    let mut vision: Option<Option<bool>> = None;
    let mut model: Option<String> = None;
    let progress = |db: &Connection, phase: &str, done: usize, read: usize, notes: &[String], skipped: &[Value]| {
        super::agent::job_progress(db, jid, &json!({"phase": phase, "done": done, "total": total, "unread_in_world": work.len(), "read": read, "notes": notes, "skipped": skipped}));
    };
    for m in work.iter().take(max_items) {
        if !super::agent::after_chat(&cfg, jid).await {
            return;
        }
        {
            let Some(db) = writes::open(&cfg) else { return };
            if super::agent::job_status(&db, jid) != "running" {
                return; // cancelled
            }
            progress(&db, "read", done, read, &notes, &skipped);
        }
        done += 1;
        let skip = |skipped: &mut Vec<Value>, why: String| {
            if skipped.len() < SKIPPED_SHOWN {
                skipped.push(json!({"entity": m.entity, "label": m.label(), "url": m.url, "reason": why}));
            }
        };
        let Some(b) = backend.clone() else {
            let n = "The AI backend is not configured (Settings > System), so nothing was read.".to_string();
            if !notes.contains(&n) { notes.push(n); }
            break;
        };
        if model.is_none() {
            model = Some(crate::ai::resolve_model(&b, "").await.0);
        }
        let model_name = model.clone().unwrap_or_default();
        let made = read_one(&cfg, &b, &model_name, &uploads, wid, m, &mut vision).await;
        // stopped while the model was reading: nothing is recorded against this file
        if writes::open(&cfg).is_some_and(|db| super::agent::job_status(&db, jid) != "running") {
            return;
        }
        match made {
            Ok(_) => read += 1,
            Err((why, _)) => {
                let down = why.starts_with("[AI unavailable");
                if why == "the loaded model cannot read pictures" {
                    let n = "The loaded Studio model is not vision-capable (Studio reports is_vision=false), so pictures were not read. Load a vision model (and do not start it with vision disabled), then read again.".to_string();
                    if !notes.contains(&n) { notes.push(n); }
                }
                skip(&mut skipped, why.clone());
                if down {
                    notes.push(format!("Stopped: {why}"));
                    break;
                }
            }
        }
    }
    let Some(db) = writes::open(&cfg) else { return };
    let left = pending_count(&db, wid, only.as_deref());
    let result = json!({"ok": true, "phase": "done", "done": done, "total": total, "unread_in_world": work.len(), "read": read, "remaining": left, "notes": notes, "skipped": skipped, "applied": false});
    let _ = pid;
    super::agent::job_finish(&db, jid, "completed", &result, "");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(image: Option<&str>, kept: &str) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("id".into(), json!(7));
        m.insert("name".into(), json!("Vault"));
        m.insert("image_url".into(), image.map(|i| json!(i)).unwrap_or(Value::Null));
        m.insert("media_images_json".into(), json!(kept));
        m
    }

    fn clip(name: &str, url: &str, transcript: &str, poster: &str) -> Map<String, Value> {
        let mut m = Map::new();
        for (k, v) in [("name", name), ("file_url", url), ("transcript", transcript), ("poster_url", poster)] {
            m.insert(k.into(), json!(v));
        }
        m
    }

    #[test]
    fn every_kind_of_medium_is_listed_once_with_where_it_comes_from() {
        let kept = json!([{"uid": "a", "url": "/uploads/kept.png", "caption": "Front", "visible": false}]).to_string();
        let e = entity(Some("/uploads/portrait.png"), &kept);
        let body = "Text ![in body](/uploads/body.png) and <img src=\"/uploads/html.png\"> and again ![dup](/uploads/portrait.png)";
        let notes = vec!["note ![n](/uploads/note.jpg) <img src='/uploads/note2.webp'>".to_string()];
        let audio = [clip("Theme", "/uploads/theme.mp3", "la la", "")];
        let video = [clip("Crossing", "/uploads/cross.mp4", "", "/uploads/poster.png")];
        let got = collect(&e, body, &notes, &audio, &video);
        let listed: Vec<(String, &str, &str)> = got.iter().map(|m| (m.label(), m.kind, m.url.as_str())).collect();
        assert_eq!(listed, vec![
            ("Kept picture: Front".to_string(), "image", "/uploads/kept.png"),
            ("Portrait".to_string(), "image", "/uploads/portrait.png"),
            ("In the text".to_string(), "image", "/uploads/body.png"),
            ("In a note".to_string(), "image", "/uploads/note.jpg"),
            ("In the text".to_string(), "image", "/uploads/html.png"),
            ("In a note".to_string(), "image", "/uploads/note2.webp"),
            ("Audio: Theme".to_string(), "audio", "/uploads/theme.mp3"),
            ("Video: Crossing".to_string(), "video", "/uploads/cross.mp4"),
        ]);
        assert_eq!(got[6].stored, "la la");
        assert_eq!(got[7].poster, "/uploads/poster.png");
        // a video with no transcript is read through its poster; with one, through the transcript
        assert_eq!(target(&got[7]).map(|t| t.0), Some("/uploads/poster.png"));
        let mut with_text = got[7].clone();
        with_text.stored = "words".into();
        assert!(target(&with_text).is_none());
    }

    #[test]
    fn a_file_that_is_also_an_attached_clip_is_listed_as_the_clip_and_sound_in_the_text_is_audio() {
        let e = entity(None, "[]");
        let got = collect(&e, "![x](/uploads/a.mp3) ![y](/uploads/clip.mp4) ![z](/uploads/b.wav)", &[], &[clip("A", "/uploads/a.mp3", "", "")], &[]);
        let listed: Vec<(&str, &str)> = got.iter().map(|m| (m.kind, m.place.as_str())).collect();
        assert_eq!(listed, vec![("video", "In the text"), ("audio", "In the text"), ("audio", "Audio")]);
    }

    #[test]
    fn the_cache_follows_size_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = dir.path().join("uploads");
        std::fs::create_dir_all(&uploads).unwrap();
        let file = uploads.join("a.png");
        std::fs::write(&file, b"12345").unwrap();
        let (size, mtime) = stat(&file).unwrap();
        let m = Medium { entity_id: 1, entity: "E".into(), kind: "image", place: "Portrait".into(), url: "/uploads/a.png".into(), name: String::new(), caption: String::new(), poster: String::new(), stored: String::new(), hidden: false };
        let mut w = World { uploads: uploads.clone(), ents: vec![], notes: HashMap::new(), audio: HashMap::new(), video: HashMap::new(), cache: HashMap::new(), hidden_entries: Default::default(), open_notes: HashMap::new() };
        assert!(matches!(w.state(&m), State::Pending));
        w.cache.insert(("/uploads/a.png".into(), "image".into()), (size, mtime, "a door".into()));
        assert!(matches!(w.state(&m), State::Read { ref text, .. } if text == "a door"));
        // the same size but a later modification time: read again
        w.cache.insert(("/uploads/a.png".into(), "image".into()), (size, mtime - 5000, "a door".into()));
        assert!(matches!(w.state(&m), State::Pending));
        // a different size
        w.cache.insert(("/uploads/a.png".into(), "image".into()), (size + 1, mtime, "a door".into()));
        assert!(matches!(w.state(&m), State::Pending));
        // a path that climbs out of the uploads folder is not a file of this app
        let escape = Medium { url: "/uploads/../secret.png".into(), ..m.clone() };
        std::fs::write(dir.path().join("secret.png"), b"x").unwrap();
        assert!(matches!(w.state(&escape), State::Unreadable(_)));
    }
}
