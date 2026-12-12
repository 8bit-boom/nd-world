//! The AI media renamer (a port of app/media_rename.py's proposal side and app/media_rename_jobs.py): what is known about each audio
//! clip, video clip and image (names, file names, the tags inside the file, transcripts, where an image is used, optionally the picture)
//! becomes a prompt; the model's names come back cleaned. `POST /api/media-rename/suggest` answers a handful of items at once; `POST
//! /api/media-rename/runs` starts a durable run over hundreds, saved after every chunk, which this process works through (the AI slot
//! taken per chunk), owns while it runs and resumes after a restart. Applying, undoing and the listing routes stay Python's.

use axum::body::Body;
use axum::http::{Response, StatusCode};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::ai::{backend, py_repr, Backend};
use crate::ai_more::{crash, detail, failed, Fut};
use crate::config::Config;
use crate::layout::PageCtx;

const MAX_NAME: usize = 80;
const TEXT_BATCH: usize = 8;
const PICTURE_MAX_SIDE: u32 = 768;
const LISTEN_MAX_BYTES: u64 = 24 * 1024 * 1024;
const LISTEN_MAX_SECONDS: f64 = 600.0;
const MAX_SUGGEST_ITEMS: usize = 12;
const MAX_RUN_ITEMS: usize = 2000;
const CHUNK: usize = 6;
const CHUNK_WITH_PICTURES: usize = 3;
pub const RUN_INTERRUPTED_NOTE: &str = "Paused by a server restart - it picks up from the last saved chunk.";

pub(crate) const STYLE_PRESETS: [(&str, &str); 5] = [
    ("descriptive", "Plain, descriptive names: say what the thing is or shows, in Title Case."),
    ("short", "Keep names very short: two to four words."),
    ("lore", "Names that read as part of the setting - use the world's own places, people and tone when the clues support it."),
    ("music", "For music use 'Artist - Title' when both are known, otherwise just the title."),
    ("sfx", "For ambience and sound effects name what the sound IS and where it fits, e.g. 'Tavern Crowd Murmur', 'Door Creak'."),
];

const SYSTEM: &str = "You rename media files in a tabletop-RPG game master's library so they can be found again. For each item you get what is known about it: its current name, its file name, tags read from inside the file, lyrics or a transcript excerpt, where it is used, what the page it belongs to says about it, and sometimes a picture. When the page says what a file is (a caption, the sentence around it, who or what the page is about), that is the most important clue: name it the way the page does. The file's own details (file name, tags inside the file, lyrics, transcript, picture) still count, but they rank below the page: use them to add detail or to decide when the page says nothing about the file, and never let them override what the page says.\nPropose ONE better name per item: specific, short (two to six words, at most 60 characters), no file extension, no quotes, no emoji, no leading list number. Name music by its title (from the tags or the lyrics); name ambience and sound effects by what they ARE; name videos by what happens in them; name pictures by what they show - a person, place, creature, scene or handout - and if the picture contains readable text (a sign, a map title, a document heading) use it. If the current name is already good, return it unchanged; but a placeholder name (a camera or paste name, a date, \"Pasted picture\", \"IMG 0042\") is never good: always replace it. Never invent facts that no clue supports: with nothing to go on, return the current name (but with a picture attached there is always something to go on: say what it shows, using the page's own terms where one fits). Write in the language of the clues.\nReply ONLY with JSON: {\"names\":[{\"id\":\"<the number in brackets>\",\"name\":\"<new name>\"}]}";

const GENERIC_WORDS: [&str; 48] = [
    "img", "image", "images", "dsc", "dscn", "dcim", "pxl", "pic", "picture", "photo", "screenshot", "screen shot", "screen capture", "capture",
    "snapshot", "untitled", "new", "copy of", "video", "vid", "movie", "mov", "clip", "audio", "audio clip", "sound", "recording", "record", "voice",
    "voice memo", "memo", "track", "file", "download", "downloads", "whatsapp audio", "whatsapp video", "whatsapp image", "unknown", "temp", "tmp",
    "output", "result", "generated", "render", "new recording", "new video", "new audio",
];

struct Res {
    ext: regex::Regex,
    prefix: regex::Regex,
    generic: regex::Regex,
    hexish: regex::Regex,
    numeric: regex::Regex,
    lead_label: regex::Regex,
    lead_number: regex::Regex,
    fence: regex::Regex,
    ws: regex::Regex,
    seps: regex::Regex,
    path_chars: regex::Regex,
    word: regex::Regex,
}

fn res() -> &'static Res {
    static R: OnceLock<Res> = OnceLock::new();
    R.get_or_init(|| {
        let ext = r"(?:mp3|wav|ogg|oga|opus|flac|m4a|aac|wma|aiff?|mp4|m4v|mov|mkv|webm|avi|wmv|png|jpe?g|gif|webp|avif|bmp|tiff?)";
        let mut words: Vec<&str> = GENERIC_WORDS.to_vec();
        words.sort_by(|a, b| b.chars().count().cmp(&a.chars().count())); // stable, like Python's sorted
        let alt = words.iter().map(|w| regex::escape(w)).collect::<Vec<_>>().join("|");
        Res {
            ext: regex::Regex::new(&format!(r"(?i)\.{ext}$")).unwrap(),
            prefix: regex::Regex::new(r"^[0-9a-f]{12}-").unwrap(),
            generic: regex::Regex::new(&format!(r"(?i)^(?:(?:{alt})[\s_\-.]*)+(?:(?:\(\d+\)|\(copy\)|copy|\d[\d\-_.:\s]*|at\s[\d.:\sapm]+|[0-9a-f]{{6,}})[\s_\-.]*)*$")).unwrap(),
            hexish: regex::Regex::new(r"(?i)^[0-9a-f]{8,}$").unwrap(),
            numeric: regex::Regex::new(r"^[\d\s\-_.:()]+$").unwrap(),
            lead_label: regex::Regex::new(r"(?i)^(?:suggested\s+)?(?:name|title)\s*:\s*").unwrap(),
            lead_number: regex::Regex::new(r"^\d+[.)]\s+").unwrap(),
            fence: regex::Regex::new(r"(?s)^```(?:json)?\s*|\s*```$").unwrap(),
            ws: regex::Regex::new(r"\s+").unwrap(),
            seps: regex::Regex::new(r"[_\-]+").unwrap(),
            path_chars: regex::Regex::new(r#"[/\\<>:|?*"]+"#).unwrap(),
            word: regex::Regex::new(r"\w").unwrap(),
        }
    })
}

fn strip(s: &str) -> String {
    crate::edits::py_strip_pub(s)
}

/// `re.sub(r"\s+", " ", s)`
fn ws_sub(s: &str) -> String {
    res().ws.replace_all(s, " ").into_owned()
}

fn strip_chars(s: &str, set: &str) -> String {
    s.trim_matches(|c| set.contains(c)).to_string()
}

/// `str(x)` of a JSON value (a string as it is)
pub(crate) fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `_stored_name(text)`: control characters out, white space folded, trimmed, at most 256 characters
pub(crate) fn stored_name(text: &str) -> String {
    let kept: String = text.chars().filter(|c| !matches!(*c, '\u{0}'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{7f}')).collect();
    strip(&ws_sub(&kept)).chars().take(256).collect()
}

/// `readable_filename`
pub fn readable_filename(url: &str) -> String {
    let r = res();
    let name = url.rsplit('/').next().unwrap_or("");
    let name = r.prefix.replace(name, "").into_owned();
    let name = r.ext.replace(&name, "").into_owned();
    let name = if (name.contains('_') || name.contains('-')) && !name.contains(' ') { r.seps.replace_all(&name, " ").into_owned() } else { name.replace('_', " ") };
    strip(&ws_sub(&name))
}

/// `looks_generic`
pub fn looks_generic(name: &str) -> bool {
    let r = res();
    let n = strip(&ws_sub(name));
    if n.is_empty() {
        return true;
    }
    if r.ext.is_match(&n) || r.hexish.is_match(&n) || r.numeric.is_match(&n) || r.generic.is_match(&n) {
        return true;
    }
    !n.contains(' ') && n.contains('_')
}

/// A name that says nothing: a generic or camera name, or just a date and time ("Pasted picture", "2026-11-30 23:28", "IMG_0042").
pub fn looks_placeholder(name: &str) -> bool {
    static DATEISH: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let n = strip(&ws_sub(name));
    let dateish = DATEISH.get_or_init(|| regex::Regex::new(r"^[\d\s:./_\-T]+$").unwrap());
    looks_generic(&n) || dateish.is_match(&n) || n.to_lowercase().starts_with("pasted ")
}

/// `clean_suggestion`
pub fn clean_suggestion(text: &str) -> String {
    let r = res();
    let s: String = text.chars().filter(|c| !matches!(*c as u32, 0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x7f)).collect();
    let s = if strip(&s).is_empty() { String::new() } else { strip(&s).split(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']).next().unwrap_or("").to_string() };
    let s = strip(&strip_chars(&strip(&s), "`\"'“”‘’«»"));
    let s = r.lead_label.replace(&s, "").into_owned();
    let s = r.lead_number.replace(&s, "").into_owned();
    let s = r.ext.replace(&strip(&s), "").into_owned();
    let s = s.replace('_', " ");
    let s = r.path_chars.replace_all(&s, " ").into_owned();
    let s = strip_chars(&strip(&ws_sub(&s)), "`'“”‘’");
    let mut s = strip_chars(&s, " .,;:-–—_");
    if !r.word.is_match(&s) {
        return String::new();
    }
    if s.chars().count() > MAX_NAME {
        let cut: String = s.chars().take(MAX_NAME).collect();
        s = match cut.rsplit_once(' ') { Some((a, _)) => a.to_string(), None => cut };
    }
    strip_chars(&s, " .,;:-–—_")
}

/// `style_text`
fn style_text(preset: &str, free: &str) -> String {
    let mut parts = vec![];
    if let Some((_, t)) = STYLE_PRESETS.iter().find(|(k, _)| *k == preset) {
        parts.push(t.to_string());
    }
    let free = strip(&ws_sub(free));
    if !free.is_empty() {
        parts.push(free);
    }
    parts.join(" ").chars().take(400).collect()
}

/// `_loads_loose`
fn loads_loose(raw: &str) -> Option<Value> {
    let text = strip(&res().fence.replace_all(&strip(raw), ""));
    if text.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        return Some(v);
    }
    for opener in ['{', '['] {
        if let Some(i) = text.find(opener) {
            if let Some(Ok(v)) = serde_json::Deserializer::from_str(&text[i..]).into_iter::<Value>().next() {
                return Some(v);
            }
        }
    }
    None
}

/// `parse_names(raw, ["1".."n"], current)`: (item number, name)
fn parse_names(raw: &str, n: usize, current: &[String]) -> Vec<(usize, String)> {
    let mut data = loads_loose(raw);
    if let Some(Value::Object(o)) = &data {
        if let Some(names) = o.get("names") {
            data = Some(names.clone());
        }
    }
    let pairs: Vec<(Value, Value)> = match data {
        Some(Value::Array(a)) => a.into_iter().filter_map(|e| match e {
            Value::Object(o) if o.contains_key("id") => Some((o["id"].clone(), o.get("name").cloned().unwrap_or(Value::Null))),
            _ => None,
        }).collect(),
        Some(Value::Object(o)) => o.into_iter().map(|(k, v)| (json!(k), v)).collect(),
        _ => vec![],
    };
    let mut out: Vec<(usize, String)> = vec![];
    for (key, value) in pairs {
        let key = py_str(&key);
        let Some(idx) = (1..=n).find(|i| i.to_string() == key) else { continue };
        if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
            continue;
        }
        let cur = &current[idx - 1];
        let kept = match &value { Value::String(v) if !cur.is_empty() && strip(v) == *cur => Some(cur.clone()), _ => None };
        let name = match kept {
            Some(n) => n,
            None => match clean_suggestion(&py_str(&value)) { c if c.is_empty() => continue, c => c },
        };
        match out.iter_mut().find(|(i, _)| *i == idx) {
            Some(e) => e.1 = name,
            None => out.push((idx, name)),
        }
    }
    out
}

/// Everything known about one item (`gather_signals`)
#[derive(Clone)]
pub struct Sig {
    kind: String,
    id: Option<i64>,
    url: Option<String>,
    name: String,
    filename: String,
    album: String,
    attached: String,
    description: String,
    meta: Map<String, Value>,
    transcript: String,
    listened: bool,
    uses: Vec<String>,
    albums: Vec<String>,
    picture: Option<String>,
    thumb: Option<String>,
    /// an audio clip to listen to first (the `listen` option)
    listen_path: Option<PathBuf>,
    /// what the entity page says about this file (only with an `entity_id`)
    page: String,
    /// what the model saw when it looked at the picture (entity mode: described first, then named from the page)
    seen: String,
}

/// `_clock`
fn clock(seconds: f64) -> String {
    let s = seconds.round_ties_even() as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn meta_text(meta: &Map<String, Value>, k: &str) -> String {
    meta.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn take(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `describe_item`
fn describe_item(sig: &Sig, label: usize) -> String {
    let mut lines = vec![format!("[{label}] {}", sig.kind), format!("current name: {}", if sig.name.is_empty() { "(none)" } else { &sig.name })];
    if looks_placeholder(&sig.name) { lines.push("(the current name is only a placeholder: it MUST be replaced with a real name)".into()); }
    if !sig.seen.is_empty() { lines.push(format!("what the picture shows (seen by looking at it): {}", take(&sig.seen, 400))); }
    if !sig.page.is_empty() { lines.push(format!("on the page (most important clue): {}", take(&sig.page, 400))); }
    if !sig.filename.is_empty() { lines.push(format!("file name (lesser clue): {}", sig.filename)); }
    if !sig.album.is_empty() { lines.push(format!("folder: {}", sig.album)); }
    if !sig.albums.is_empty() { lines.push(format!("in albums: {}", sig.albums.iter().take(5).cloned().collect::<Vec<_>>().join(", "))); }
    if !sig.attached.is_empty() { lines.push(format!("attached to: {}", sig.attached)); }
    if !sig.uses.is_empty() { lines.push(format!("used as / in: {}", sig.uses.iter().take(5).cloned().collect::<Vec<_>>().join("; "))); }
    if !sig.description.is_empty() { lines.push(format!("description: {}", take(&sig.description, 300))); }
    let meta = &sig.meta;
    let mut tags: Vec<String> = ["title", "artist", "album", "genre", "year", "description", "comment", "keywords", "software"].iter()
        .filter(|k| !meta_text(meta, k).is_empty()).map(|k| format!("{k}=\"{}\"", meta_text(meta, k))).collect();
    if let Some(d) = meta.get("duration_s").and_then(|v| v.as_f64()).filter(|d| *d != 0.0) {
        tags.push(format!("length={}", clock(d)));
    }
    if let (Some(w), Some(h)) = (meta.get("width").and_then(|v| v.as_i64()), meta.get("height").and_then(|v| v.as_i64())) {
        tags.push(format!("size={w}x{h}"));
    }
    if !tags.is_empty() {
        lines.push(format!("tags: {}", tags.iter().map(|t| if t.chars().count() < 320 { t.clone() } else { format!("{}…\"", take(t, 320)) }).collect::<Vec<_>>().join("; ")));
    }
    if !meta_text(meta, "prompt").is_empty() { lines.push(format!("made from the prompt: {}", take(&meta_text(meta, "prompt"), 500))); }
    if !meta_text(meta, "lyrics").is_empty() { lines.push(format!("lyrics: {}", take(&meta_text(meta, "lyrics"), 700))); }
    if !sig.transcript.is_empty() { lines.push(format!("transcript: {}", take(&sig.transcript, 700))); }
    if sig.picture.is_some() { lines.push("(a picture of it is attached)".into()); }
    lines.join("\n")
}

/// `build_prompt`: the user message for `sigs`
fn build_prompt(sigs: &[Sig], style: &str, world_name: &str, about: &str, entity: &str, taken: &[String]) -> String {
    let mut all = vec![];
    if !entity.is_empty() {
        all.push(format!("{entity}\nName each item for what it shows or is, in the page's own names and terms (its people, places, things). Give every item its own distinct name. If a picture is attached, what it actually shows decides which of the page's terms apply; never name a picture only after the page itself."));
        all.push(String::new());
    }
    if !world_name.is_empty() {
        all.push(if about.is_empty() { format!("Setting: {world_name}") } else { format!("Setting: {world_name} - {}", take(about, 300)) });
    }
    if !style.is_empty() {
        all.push(format!("Naming style: {style}"));
    }
    if !taken.is_empty() {
        all.push(format!("Names already given to other items of this page (do NOT reuse any of them; this item is a different picture, so find what makes it different): {}", taken.iter().take(60).cloned().collect::<Vec<_>>().join("; ")));
    }
    if !all.is_empty() {
        all.push(String::new());
    }
    all.push(sigs.iter().enumerate().map(|(i, s)| describe_item(s, i + 1)).collect::<Vec<_>>().join("\n\n"));
    all.join("\n")
}

/// `_basis`
fn basis(sig: &Sig) -> Vec<&'static str> {
    let has = |k: &str| !meta_text(&sig.meta, k).is_empty();
    let mut out = vec![];
    if ["title", "artist", "album", "genre", "description", "comment", "keywords"].iter().any(|k| has(k)) { out.push("tags"); }
    if has("lyrics") { out.push("lyrics"); }
    if !sig.transcript.is_empty() { out.push(if sig.listened { "listened" } else { "transcript" }); }
    if has("prompt") { out.push("prompt"); }
    if sig.picture.is_some() { out.push("picture"); }
    if !sig.uses.is_empty() || !sig.attached.is_empty() { out.push("usage"); }
    if !sig.filename.is_empty() && !looks_generic(&sig.filename) { out.push("filename"); }
    out
}

/// `_upload_path`
fn upload_path(cfg: &Config, url: &str) -> Option<PathBuf> {
    let rel = url.strip_prefix("/uploads/").filter(|r| !r.is_empty())?;
    let root = cfg.db_path.parent()?.join("uploads").canonicalize().ok()?;
    let path = root.join(rel).canonicalize().ok()?;
    (path.starts_with(&root) && path.is_file()).then_some(path)
}

/// `picture_b64`: the picture as a JPEG of at most 768 px a side, in base64 (the pixels Pillow would send; not its exact bytes)
pub(crate) fn picture_b64(path: Option<&Path>) -> Option<String> {
    use base64::Engine;
    let path = path?;
    // AVIF (what pasted pictures are often stored as), GIF and animated pictures are read by ffmpeg, which the image crate cannot do
    let img = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.decode().ok()).or_else(|| crate::imaging::first_frame(path))?;
    let img = image::DynamicImage::ImageRgb8(img.to_rgb8());
    let img = if img.width() > PICTURE_MAX_SIDE || img.height() > PICTURE_MAX_SIDE {
        img.resize(PICTURE_MAX_SIDE, PICTURE_MAX_SIDE, image::imageops::FilterType::CatmullRom)
    } else {
        img
    };
    let mut buf = std::io::Cursor::new(vec![]);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82).encode_image(&img).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(buf.into_inner()))
}

/// One image of the world: (url, where it is used, its albums, the name it shows)
pub(crate) type ImageUse = (String, Vec<String>, Vec<String>, String);

/// `image_usage`
pub(crate) fn image_usage(db: &rusqlite::Connection, wid: i64) -> Option<Vec<ImageUse>> {
    let mut usage: Vec<ImageUse> = vec![];
    let mut names: Vec<(String, String)> = vec![];
    for entry in crate::gallery::discover(db, wid)? {
        let url = entry.get("url")?.as_str()?.to_string();
        let uses: Vec<String> = entry.get("uses").and_then(|u| u.as_array())
            .map(|a| a.iter().filter_map(|u| u.get("label").and_then(|l| l.as_str()).map(str::to_string)).collect()).unwrap_or_default();
        match usage.iter_mut().find(|u| u.0 == url) {
            Some(u) => u.1 = uses,
            None => usage.push((url.clone(), uses, vec![], String::new())),
        }
        names.retain(|n| n.0 != url);
        names.push((url, entry.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string()));
    }
    let mut st = db.prepare_cached("SELECT name, image_urls_json FROM image_albums WHERE world_id = ?1").ok()?;
    let albums: Vec<(Option<String>, Option<String>)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    for (name, raw) in albums {
        let urls = match serde_json::from_str::<Value>(raw.as_deref().filter(|r| !r.is_empty()).unwrap_or("[]")) { Ok(Value::Array(a)) => a, _ => vec![] };
        for u in urls {
            let Value::String(u) = u else { continue };
            let name = name.clone().unwrap_or_else(|| "None".into());
            match usage.iter_mut().find(|x| x.0 == u) {
                Some(x) => x.2.push(name),
                None => usage.push((u, vec![], vec![name], String::new())),
            }
        }
    }
    let overrides = crate::gallery::title_overrides(db, wid)?;
    for u in usage.iter_mut() {
        let o = overrides.get(&u.0).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(str::to_string);
        let n = names.iter().find(|n| n.0 == u.0).map(|n| n.1.clone()).filter(|s| !s.is_empty());
        u.3 = match o.or(n) { Some(x) => x, None => crate::gallery::display_name(&u.0, &[])? };
    }
    Some(usage)
}

/// `gather_signals` without the network (a clip's listening is left to `suggest`); None: not an item of this world
fn gather(cfg: &Config, db: &rusqlite::Connection, wid: i64, item: &Map<String, Value>, usage: Option<&Vec<ImageUse>>, pictures: bool, listen: bool) -> Option<Sig> {
    let kind = item.get("kind")?.as_str()?;
    if kind == "audio" || kind == "video" {
        let (table, albums) = if kind == "audio" { ("audio_clips", "audio_albums") } else { ("video_clips", "video_albums") };
        let id = crate::ai::reply_int(item.get("id")?).ok()?;
        let row = db.query_row(&format!("SELECT * FROM {table} WHERE id = ?1 AND world_id = ?2"), rusqlite::params![id, wid], |r| crate::layout::row_map(r)).ok()?;
        let s = |k: &str| row.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let name_of = |sql: &str, id: Option<i64>| id.filter(|i| *i != 0).and_then(|i| db.query_row(sql, [i], |r| r.get::<_, Option<String>>(0)).ok().flatten()).unwrap_or_default();
        let album = name_of(&format!("SELECT name FROM {albums} WHERE id = ?1"), row.get("album_id").and_then(|v| v.as_i64()));
        let entity = name_of("SELECT name FROM entities WHERE id = ?1", row.get("entity_id").and_then(|v| v.as_i64()));
        let path = upload_path(cfg, &s("file_url"));
        let meta = path.as_deref().map(|p| crate::media_meta::read_metadata(p, kind)).unwrap_or_default();
        let transcript = strip(&ws_sub(&s("transcript")));
        let listen_path = if transcript.is_empty() && listen && kind == "audio" { path.clone() } else { None };
        let poster = if kind == "video" { Some(s("poster_url")).filter(|p| !p.is_empty()) } else { None };
        let poster_path = poster.as_deref().and_then(|p| upload_path(cfg, p));
        return Some(Sig {
            kind: kind.into(), id: Some(id), url: None, name: s("name"), filename: readable_filename(&s("file_url")), album, attached: entity,
            description: s("description"), meta, transcript, listened: false, uses: vec![], albums: vec![],
            picture: if pictures { picture_b64(poster_path.as_deref()) } else { None }, thumb: poster.as_deref().and_then(nd_render::thumb_url), listen_path, page: String::new(), seen: String::new(),
        });
    }
    if kind == "image" {
        let url = item.get("url")?.as_str()?.to_string();
        let path = upload_path(cfg, &url)?;
        let (_, uses, albums, name) = usage?.iter().find(|u| u.0 == url)?.clone();
        return Some(Sig {
            kind: "image".into(), id: None, url: Some(url.clone()), name, filename: readable_filename(&url), album: String::new(), attached: String::new(),
            description: String::new(), meta: crate::media_meta::read_metadata(&path, "image"), transcript: String::new(), listened: false, uses, albums,
            picture: if pictures { picture_b64(Some(&path)) } else { None }, thumb: nd_render::thumb_url(&url), listen_path: None, page: String::new(), seen: String::new(),
        });
    }
    None
}

/// What the entity page says about one file: the caption it is kept under and the words around where it is embedded
fn page_note(db: &rusqlite::Connection, entity: &Map<String, Value>, sources: &[crate::entity_media_text::Source], sig: &Sig) -> String {
    let mut parts: Vec<String> = vec![];
    if sig.kind == "image" {
        let url = sig.url.clone().unwrap_or_default();
        let kept = crate::entity_media::load_pictures(entity.get("media_images_json").and_then(|v| v.as_str())).unwrap_or_default();
        if let Some(c) = kept.iter().find(|p| p["url"].as_str() == Some(url.as_str())).and_then(|p| p["caption"].as_str()).filter(|c| !c.is_empty()) {
            parts.push(format!("kept under the caption \"{c}\""));
        }
        let sn = crate::entity_media_text::snippet(sources, &url);
        if !sn.is_empty() {
            parts.push(sn);
        }
        if entity.get("image_url").and_then(Value::as_str) == Some(url.as_str()) {
            parts.push("it is this page's portrait".into());
        }
    } else if let Some(id) = sig.id {
        let table = if sig.kind == "audio" { "audio_clips" } else { "video_clips" };
        if let Ok(Some(file)) = db.query_row(&format!("SELECT file_url FROM {table} WHERE id = ?1"), [id], |r| r.get::<_, Option<String>>(0)) {
            let sn = crate::entity_media_text::snippet(sources, &file);
            if !sn.is_empty() {
                parts.push(sn);
            }
        }
    }
    parts.join("; ")
}

/// The signals for some items, and the errors for the ones that are not media of this world (`suggest`'s first half)
pub struct Gathered {
    /// names already used on the page (other pictures, earlier batches): none of them may be given again
    taken: Vec<String>,
    entity: String,
    /// the whole page text (players' view) when it is long enough to be read in pieces first, with the entity it belongs to
    page_text: String,
    entity_id: i64,
    sigs: Vec<Sig>,
    errors: Vec<String>,
    world_name: String,
    about: String,
}

fn gather_all(cfg: &Config, db: &rusqlite::Connection, wid: i64, items: &[Value], pictures: bool, listen: bool, entity: Option<&Map<String, Value>>) -> Option<Gathered> {
    let world = db.query_row("SELECT name, description FROM worlds WHERE id = ?1", [wid], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))).ok()?;
    let needs_usage = items.iter().any(|i| i.get("kind").and_then(|k| k.as_str()) == Some("image"));
    let usage = if needs_usage { Some(image_usage(db, wid)?) } else { None };
    let page_sources = entity.map(|e| crate::entity_media_text::sources(db, e)).unwrap_or_default();
    let (mut sigs, mut errors) = (vec![], vec![]);
    for item in items {
        let ok_kind = item.get("kind").and_then(|k| k.as_str()).is_some_and(|k| matches!(k, "audio" | "video" | "image"));
        let Some(it) = item.as_object().filter(|_| ok_kind) else {
            errors.push(format!("Not a media item: {}", take(&py_str(item), 80)));
            continue;
        };
        match gather(cfg, db, wid, it, usage.as_ref(), pictures, listen) {
            Some(mut s) => {
                if pictures && s.kind == "image" && s.picture.is_none() {
                    errors.push(format!("Could not read the picture file of \"{}\" ({}): it is named without being looked at.", s.name, s.filename));
                }
                if let Some(e) = entity {
                    s.page = page_note(db, e, &page_sources, &s);
                    // on a page, a picture's name is the caption it is kept under (the gallery name is only where the file came from)
                    if s.kind == "image" {
                        let url = s.url.clone().unwrap_or_default();
                        let kept = crate::entity_media::load_pictures(e.get("media_images_json").and_then(|v| v.as_str())).unwrap_or_default();
                        if let Some(c) = kept.iter().find(|p| p["url"].as_str() == Some(url.as_str())).and_then(|p| p["caption"].as_str()) {
                            s.name = c.to_string();
                        }
                    }
                }
                sigs.push(s)
            }
            None => {
                let which = match it.get("id") { Some(v) if crate::edits::py_truthy_pub(Some(v)) => v.clone(), _ => it.get("url").cloned().unwrap_or(Value::Null) };
                errors.push(format!("Could not find {} {} in this world.", it["kind"].as_str().unwrap_or(""), py_str(&which)));
            }
        }
    }
    Some(Gathered { taken: vec![], page_text: entity.map(|_| crate::entity_media_text::readable(&page_sources)).filter(|t| t.chars().count() > PAGE_PIECES_FROM).unwrap_or_default(), entity_id: entity.and_then(|e| e.get("id").and_then(Value::as_i64)).unwrap_or(0), entity: entity.map(|e| crate::entity_media_text::page_block(e, &page_sources)).unwrap_or_default(), sigs, errors, world_name: world.0.unwrap_or_default(), about: strip(&world.1.unwrap_or_default()) })
}

/// `suggest`'s second half: listening, the model calls, the proposals {"results", "errors"}
/// A page longer than this is read in pieces before any picture is named
const PAGE_PIECES_FROM: usize = 2500;
const PIECE_CHARS: usize = 5000;
const MAX_PIECES: usize = 14;
const GLOSSARY_CHARS: usize = 5200;

fn glossary_cache() -> &'static std::sync::Mutex<std::collections::HashMap<u64, String>> {
    static C: OnceLock<std::sync::Mutex<std::collections::HashMap<u64, String>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

const PIECE_SYSTEM: &str = "You read ONE piece of a tabletop-RPG world page so that pictures can be named later. List every named person, place, creature, plant, object, scene or faction in this piece, each with a short description of what it LOOKS like (at most 18 words, plain words, from the text only). Skip rules, prices and game mechanics. Reply ONLY with JSON: {\"things\":[{\"name\":\"<its name as the page writes it>\",\"looks\":\"<what it looks like>\"}]}";

/// What a long page is about, read piece by piece: one model call per piece (each piece sees only its own text), the answers merged into
/// "Name - what it looks like" lines. Kept in memory for a while per page text and model, so naming 50 pictures in batches reads the page once.
async fn page_glossary(b: &Backend, text: &str, entity_id: i64, errors: &mut Vec<String>) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (entity_id, &b.model, text).hash(&mut h);
    let key = h.finish();
    if let Some(hit) = glossary_cache().lock().ok().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let schema = json!({"type": "object", "properties": {"things": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "looks": {"type": "string"}}, "required": ["name"]}}}, "required": ["things"]});
    let pieces = crate::ai::split_doc_chunks(text, PIECE_CHARS, MAX_PIECES);
    let mut opts = Map::new();
    opts.insert("num_predict".into(), json!(1200));
    let mut lines: Vec<String> = vec![];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let (mut ok_pieces, mut chars) = (0usize, 0usize);
    for piece in &pieces {
        let raw = crate::ai::generate_chat_format(b, &b.model, PIECE_SYSTEM, &[json!({"role": "user", "content": piece})], false, &opts, Some(&schema)).await;
        if failed(&raw) {
            errors.push(format!("Reading a piece of the page: {}", take(&raw, 200)));
            continue;
        }
        let Some(Value::Object(o)) = loads_loose(&raw) else { continue };
        let Some(Value::Array(things)) = o.get("things") else { continue };
        ok_pieces += 1;
        for t in things {
            let name = clean_suggestion(&py_str(t.get("name").unwrap_or(&Value::Null)));
            if name.is_empty() || !seen.insert(name.to_lowercase()) {
                continue;
            }
            let looks = take(&strip(&ws_sub(&py_str(t.get("looks").unwrap_or(&Value::Null)))), 160);
            let line = if looks.is_empty() { name } else { format!("{name} - {looks}") };
            chars += line.chars().count() + 1;
            if chars > GLOSSARY_CHARS {
                break;
            }
            lines.push(line);
        }
    }
    let glossary = lines.join("\n");
    if ok_pieces > 0 {
        if let Ok(mut c) = glossary_cache().lock() {
            if c.len() > 64 { c.clear(); }
            c.insert(key, glossary.clone());
        }
    }
    glossary
}

async fn suggest(b: &Backend, stt_model: &str, mut g: Gathered, style: &str, preset: &str) -> Value {
    for sig in g.sigs.iter_mut() {
        let Some(path) = sig.listen_path.take() else { continue };
        // _listen: modest files only, never stored
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(u64::MAX);
        let dur = sig.meta.get("duration_s").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if size > LISTEN_MAX_BYTES || dur > LISTEN_MAX_SECONDS {
            continue;
        }
        if let Ok(text) = crate::stt::one_file(b, &path, stt_model).await {
            let t = take(&strip(&ws_sub(&crate::stt::collapse_repeats(&text))), 1200);
            sig.listened = !t.is_empty();
            sig.transcript = t;
        }
    }
    if !g.page_text.is_empty() {
        let glossary = page_glossary(b, &g.page_text, g.entity_id, &mut g.errors).await;
        if !glossary.is_empty() {
            g.entity.push_str(&format!("\nWhat the page describes (read piece by piece; name each picture with the entry that matches what it shows):\n{glossary}"));
        }
    }
    let guidance = style_text(preset, style);
    let schema = json!({"type": "object", "properties": {"names": {"type": "array", "items": {"type": "object", "properties": {"id": {"type": "string"},
        "name": {"type": "string"}}, "required": ["id", "name"]}}}, "required": ["names"]});
    let model = b.model.clone();
    let entity_mode = !g.entity.is_empty();
    let mut opts = Map::new();
    opts.insert("num_predict".into(), json!(900));
    // On an entity page a picture is first DESCRIBED (the model only looks at it), then NAMED from the page's glossary by that description: a model that
    // is asked to look and to choose among dozens of entries in one go tends to pick the first few entries for everything.
    if entity_mode {
        let mut dopts = Map::new();
        dopts.insert("num_predict".into(), json!(160));
        for sig in g.sigs.iter_mut() {
            let Some(p) = sig.picture.take() else { continue };
            let content = json!([{"type": "text", "text": "Describe what this picture shows in one plain sentence (at most 30 words): the main subject and how it looks, the setting, the mood. Do not guess names."},
                {"type": "image_url", "image_url": {"url": format!("data:{};base64,{p}", if p.starts_with("/9j/") { "image/jpeg" } else { "image/png" })}}]);
            let raw = crate::ai::generate_chat(b, &model, "You describe pictures accurately and briefly.", &[json!({"role": "user", "content": content})], false, &dopts).await;
            let seen = take(&strip(&ws_sub(&raw)), 300);
            if failed(&raw) || seen.is_empty() {
                g.errors.push(format!("Looking at a picture: {}", take(&raw, 160)));
                sig.picture = Some(p); // the naming call looks at it itself
            } else {
                sig.seen = seen;
            }
        }
    }
    let mut groups: Vec<Vec<usize>> = vec![];
    if entity_mode {
        groups.extend((0..g.sigs.len()).map(|i| vec![i]));
    } else {
        groups.extend(g.sigs.iter().enumerate().filter(|(_, s)| s.picture.is_some()).map(|(i, _)| vec![i]));
        let plain: Vec<usize> = g.sigs.iter().enumerate().filter(|(_, s)| s.picture.is_none()).map(|(i, _)| i).collect();
        groups.extend(plain.chunks(TEXT_BATCH).map(|c| c.to_vec()));
    }
    let mut answers: Vec<String> = vec![String::new(); g.sigs.len()];
    let mut duplicate: Vec<bool> = vec![false; g.sigs.len()];
    let mut taken: Vec<String> = g.taken.clone();
    let is_taken = |taken: &[String], n: &str| taken.iter().any(|t| t.to_lowercase() == n.to_lowercase());
    for group in groups {
        let sigs: Vec<Sig> = group.iter().map(|&i| g.sigs[i].clone()).collect();
        let mut tries = 0;
        let mut retry_note = String::new();
        loop {
            let user = build_prompt(&sigs, &guidance, &g.world_name, &g.about, &g.entity, if entity_mode { &taken } else { &[] }) + retry_note.as_str();
            let pics: Vec<&String> = sigs.iter().filter_map(|s| s.picture.as_ref()).collect();
            let content = if pics.is_empty() { json!(user) } else {
                let mut parts = vec![json!({"type": "text", "text": user})];
                parts.extend(pics.iter().map(|p| json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{p}", if p.starts_with("/9j/") { "image/jpeg" } else { "image/png" })}})));
                Value::Array(parts)
            };
            let raw = crate::ai::generate_chat_format(b, &model, SYSTEM, &[json!({"role": "user", "content": content})], false, &opts, Some(&schema)).await;
            if failed(&raw) {
                g.errors.push(take(&raw, 300));
                break;
            }
            let current: Vec<String> = sigs.iter().map(|s| s.name.clone()).collect();
            let named = parse_names(&raw, sigs.len(), &current);
            let again = entity_mode && tries == 0 && named.iter().any(|(_, n)| is_taken(&taken, n));
            if again {
                // the model reused a name: say so once, with the name, and ask again
                tries += 1;
                let reused: Vec<String> = named.iter().filter(|(_, n)| is_taken(&taken, n)).map(|(_, n)| n.clone()).collect();
                retry_note = format!("\n\nYour last answer ({}) is ALREADY USED for another picture. Answer again with a different name that fits what THIS picture shows (pick another entry of the page's list, or describe it plainly in the page's words).", reused.join("; "));
                continue;
            }
            for (n, name) in named {
                if entity_mode {
                    if is_taken(&taken, &name) { duplicate[group[n - 1]] = true; }
                    taken.push(name.clone());
                }
                answers[group[n - 1]] = name;
            }
            break;
        }
    }
    let results: Vec<Value> = g.sigs.iter().zip(answers).zip(duplicate).map(|((sig, new), dup)| {
        json!({"kind": sig.kind, "id": sig.id, "url": sig.url, "old": sig.name, "new": new, "changed": !new.is_empty() && new != sig.name,
            "basis": basis(sig), "generic": looks_generic(&sig.name), "note": if new.is_empty() { "The model gave no name for this one." } else { "" },
            "thumb": sig.thumb, "seen": sig.seen, "duplicate": dup})
    }).collect();
    json!({"results": results, "errors": g.errors})
}

// ── the routes ───────────────────────────────────────────────────────────────

/// The paths `plan` serves
pub fn serves(path: &str) -> bool {
    matches!(path, "/api/media-rename/suggest" | "/api/media-rename/runs")
}

/// `_require_edit`: edit level on the section of every kind touched (anything else is Python's 403)
fn kinds_editable(p: &PageCtx, w: &Map<String, Value>, items: &[Value]) -> bool {
    items.iter().all(|i| {
        let section = match i.as_object().and_then(|o| o.get("kind")).and_then(|k| k.as_str()) {
            Some("audio") => "audio",
            Some("video") => "video",
            Some("image") => "images",
            _ => return false,
        };
        crate::pages::edit_level(p, w, section) == Some(true)
    })
}

/// `POST /api/media-rename/suggest` and `POST /api/media-rename/runs` (None: Python's)
pub fn plan(cfg: Arc<Config>, db: &rusqlite::Connection, p: &PageCtx, path: &str, body: &[u8]) -> Option<Fut> {
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    let answer = |r: Response<Body>| -> Option<Fut> { Some(Box::pin(async move { r })) };
    let data = match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => o,
        Ok(_) => return answer(detail(StatusCode::BAD_REQUEST, "Send a JSON object.")),
        Err(_) if body.windows(3).any(|x| x == b"NaN") || body.windows(8).any(|x| x == b"Infinity") => return None,
        Err(_) => return answer(detail(StatusCode::BAD_REQUEST, "Send a JSON body.")),
    };
    let items = match data.get("items") { Some(Value::Array(a)) if !a.is_empty() => a.clone(), _ => return answer(detail(StatusCode::BAD_REQUEST, "Choose at least one item.")) };
    let suggesting = path.ends_with("/suggest");
    if suggesting && items.len() > MAX_SUGGEST_ITEMS {
        return answer(detail(StatusCode::BAD_REQUEST, format!("At most {MAX_SUGGEST_ITEMS} items per request.")));
    }
    if !kinds_editable(p, w, &items) {
        return None;
    }
    let b = backend(db)?;
    let text = |k: &str| match data.get(k) { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(v) => py_str(v), None => String::new() };
    let flag = |k: &str| crate::edits::py_truthy_pub(data.get(k));
    if suggesting {
        // `entity_id`: the media of one entity page is named from what that page says
        let entity: Option<Map<String, Value>> = match data.get("entity_id") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let Some(eid) = v.as_i64() else { return answer(detail(StatusCode::BAD_REQUEST, "entity_id must be a number.")) };
                if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
                    return None;
                }
                match db.query_row("SELECT * FROM entities WHERE id = ?1", [eid], |r| crate::layout::row_map(r)).ok().filter(|e| e.get("world_id").and_then(Value::as_i64) == Some(wid)) {
                    Some(e) => Some(e),
                    None => return answer(detail(StatusCode::NOT_FOUND, "No such page in this world.")),
                }
            }
        };
        let mut g = gather_all(&cfg, db, wid, &items, flag("pictures"), flag("listen"), entity.as_ref())?;
        // names already used on the page (the other pictures, earlier batches of this run): not to be given again
        if let Some(Value::Array(t)) = data.get("taken") {
            g.taken = t.iter().filter_map(|x| x.as_str()).map(|x| take(&strip(&ws_sub(x)), 80)).filter(|x| !x.is_empty()).take(120).collect();
        }
        let (style, preset, stt) = (text("style"), text("preset"), crate::stt::stt_model(&cfg));
        return Some(Box::pin(async move { crate::edits::json_response(&suggest(&b, &stt, g, &style, &preset).await).unwrap_or_else(crash) }));
    }
    // a run (create_run): saved, then worked through by this process
    if items.len() > MAX_RUN_ITEMS {
        return answer(detail(StatusCode::BAD_REQUEST, format!("At most {MAX_RUN_ITEMS} items in one run - narrow the selection.")));
    }
    let refs: Vec<Value> = items.iter().map(|i| {
        let kind = i["kind"].clone();
        let key = if kind == json!("image") { "url" } else { "id" };
        json!({"kind": kind, key: i.get(key).cloned().unwrap_or(Value::Null)})
    }).collect();
    let options = json!({"preset": take(&text("preset"), 40), "style": take(&text("style"), 400), "pictures": flag("pictures"), "listen": flag("listen")});
    use rusqlite::types::Value as Sql;
    let id = crate::orm::insert(db, "media_rename_runs", &[("world_id", Sql::Integer(wid)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("status", Sql::Text("pending".into())), ("options_json", Sql::Text(nd_render::py_dumps(&options))),
        ("items_json", Sql::Text(nd_render::py_dumps(&Value::Array(refs.clone())))), ("results_json", Sql::Text("[]".into())),
        ("errors_json", Sql::Text("[]".into())), ("total", Sql::Integer(refs.len() as i64)), ("done", Sql::Integer(0))])?;
    start_run(cfg, id);
    answer(crate::edits::json_response(&json!({"id": id})).unwrap_or_else(crash))
}

fn set_run(cfg: &Config, id: i64, fields: &[(&str, rusqlite::types::Value)]) {
    if let Some(db) = crate::writes::open(cfg) {
        crate::orm::update(&db, "media_rename_runs", id, fields);
    }
}

/// `_run(run_id)`: chunk after chunk, each under the AI slot, the proposals saved after every one
pub fn start_run(cfg: Arc<Config>, id: i64) {
    use rusqlite::types::Value as Sql;
    crate::jobs::spawn("media_rename_runs", id, async move {
        let blocking = |f: Box<dyn FnOnce() + Send>| tokio::task::spawn_blocking(f);
        let c = cfg.clone();
        let _ = blocking(Box::new(move || set_run(&c, id, &[("status", Sql::Text("running".into())), ("error", Sql::Text(String::new()))]))).await;
        loop {
            let c = cfg.clone();
            let state = tokio::task::spawn_blocking(move || -> Option<(i64, Vec<Value>, Map<String, Value>, usize)> {
                let db = crate::writes::open(&c)?;
                let run = db.query_row("SELECT * FROM media_rename_runs WHERE id = ?1", [id], |r| crate::layout::row_map(r)).ok()?;
                let raw = |k: &str, d: &'static str| run.get(k).and_then(|v| v.as_str()).filter(|t| !t.is_empty()).unwrap_or(d).to_string();
                let items = match serde_json::from_str::<Value>(&raw("items_json", "[]")).ok()? { Value::Array(a) => a, _ => vec![] };
                let options = match serde_json::from_str::<Value>(&raw("options_json", "{}")).ok()? { Value::Object(o) => o, _ => Map::new() };
                Some((run.get("world_id")?.as_i64()?, items, options, run.get("done").and_then(|v| v.as_i64()).unwrap_or(0).max(0) as usize))
            }).await.ok().flatten();
            let Some((wid, items, options, done)) = state else { return crate::jobs::Ended::Final };
            if done >= items.len() {
                break;
            }
            let pictures = crate::edits::py_truthy_pub(options.get("pictures"));
            let chunk: Vec<Value> = items[done..(done + if pictures { CHUNK_WITH_PICTURES } else { CHUNK }).min(items.len())].to_vec();
            let out = {
                let _slot = crate::jobs::slot("media rename").await;
                let (c, ch, o) = (cfg.clone(), chunk.clone(), options.clone());
                let prepared = tokio::task::spawn_blocking(move || -> Option<Option<(Backend, Gathered, String)>> {
                    let db = crate::writes::open(&c)?;
                    if db.query_row("SELECT 1 FROM worlds WHERE id = ?1", [wid], |_| Ok(())).is_err() {
                        return Some(None);
                    }
                    let flag = |k: &str| crate::edits::py_truthy_pub(o.get(k));
                    Some(Some((backend(&db)?, gather_all(&c, &db, wid, &ch, flag("pictures"), flag("listen"), None)?, crate::stt::stt_model(&c))))
                }).await.ok().flatten();
                match prepared {
                    None => {
                        let c = cfg.clone();
                        let _ = blocking(Box::new(move || set_run(&c, id, &[("status", Sql::Text("error".into())),
                            ("error", Sql::Text("RuntimeError: the run's items could not be read".into()))]))).await;
                        return crate::jobs::Ended::Final;
                    }
                    Some(None) => json!({"results": [], "errors": ["The world no longer exists."]}),
                    Some(Some((b, g, stt))) => {
                        let s = |k: &str| options.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
                        suggest(&b, &stt, g, &s("style"), &s("preset")).await
                    }
                }
            };
            let (c, n) = (cfg.clone(), chunk.len());
            let saved = tokio::task::spawn_blocking(move || -> Option<()> {
                let db = crate::writes::open(&c)?;
                let (results, errors): (Option<String>, Option<String>) = db.query_row("SELECT results_json, errors_json FROM media_rename_runs WHERE id = ?1", [id],
                    |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
                let list = |raw: Option<String>| match serde_json::from_str::<Value>(raw.as_deref().filter(|r| !r.is_empty()).unwrap_or("[]")) { Ok(Value::Array(a)) => a, _ => vec![] };
                let mut results = list(results);
                results.extend(out["results"].as_array().cloned().unwrap_or_default());
                let mut errors = list(errors);
                errors.extend(out["errors"].as_array().cloned().unwrap_or_default());
                errors.truncate(200);
                crate::orm::update(&db, "media_rename_runs", id, &[("results_json", Sql::Text(nd_render::py_dumps(&Value::Array(results)))),
                    ("errors_json", Sql::Text(nd_render::py_dumps(&Value::Array(errors)))), ("done", Sql::Integer((done + n) as i64))])?;
                Some(())
            }).await.ok().flatten();
            if saved.is_none() {
                return crate::jobs::Ended::Final; // the run was deleted
            }
        }
        let c = cfg.clone();
        let _ = blocking(Box::new(move || set_run(&c, id, &[("status", Sql::Text("done".into()))]))).await;
        crate::jobs::Ended::Final
    });
}

/// `GET`-less helpers for the Background Jobs page's "r:<id>" rows. The run named in the key, of this world (a missing or other world's run: Python's 404 "Unknown job")
fn run_row(cfg: &Config, p: &PageCtx, id: i64) -> Result<(crate::writes::Pooled, Map<String, Value>), Response<Body>> {
    let unknown = || detail(StatusCode::NOT_FOUND, "Unknown job");
    let wid = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()).ok_or_else(unknown)?;
    let db = crate::writes::open(cfg).ok_or_else(unknown)?;
    let run = db.query_row("SELECT * FROM media_rename_runs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid], |r| crate::layout::row_map(r)).map_err(|_| unknown())?;
    Ok((db, run))
}

/// whether the world has this run
pub fn exists(cfg: &Config, p: &PageCtx, id: i64) -> bool {
    run_row(cfg, p, id).is_ok()
}

/// `POST /api/live-jobs/r:<id>/restart` (`restart_run`): carry on a cancelled / failed / interrupted run from its last saved chunk
pub fn restart(cfg: Arc<Config>, p: &PageCtx, id: i64) -> Option<Response<Body>> {
    let (db, run) = match run_row(&cfg, p, id) { Ok(x) => x, Err(r) => return Some(r) };
    let no = || Some(detail(StatusCode::BAD_REQUEST, "That job cannot be restarted (it is still running, or the server no longer has it)."));
    if crate::jobs::is_running("media_rename_runs", id) || !matches!(run.get("status").and_then(|v| v.as_str()), Some("cancelled" | "error" | "interrupted")) {
        return no();
    }
    use rusqlite::types::Value as Sql;
    crate::orm::update(&db, "media_rename_runs", id, &[("status", Sql::Text("pending".into())), ("error", Sql::Text(String::new()))])?;
    drop(db);
    start_run(cfg, id);
    crate::edits::json_response(&json!({"ok": true}))
}

/// `DELETE /api/live-jobs/r:<id>` (`delete_run`): drop a finished run from the list; a running one has to be cancelled first
pub fn remove(cfg: &Config, p: &PageCtx, id: i64) -> Option<Response<Body>> {
    let (db, run) = match run_row(cfg, p, id) { Ok(x) => x, Err(r) => return Some(r) };
    if matches!(run.get("status").and_then(|v| v.as_str()), Some("pending" | "running")) {
        return Some(detail(StatusCode::BAD_REQUEST, "Cancel it first, or it is already gone."));
    }
    db.execute("DELETE FROM media_rename_runs WHERE id = ?1", [id]).ok()?;
    crate::edits::json_response(&json!({"ok": true}))
}

/// `POST /api/media-rename/runs/<id>/cancel` for a run this process works on (None: Python's)
pub fn cancel(cfg: &Config, p: &PageCtx, id: i64) -> Option<Response<Body>> {
    let wid = p.world.as_ref()?.get("id")?.as_i64()?;
    let db = crate::writes::open(cfg)?;
    db.query_row("SELECT 1 FROM media_rename_runs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid], |_| Ok(())).ok()?;
    if !crate::jobs::abort("media_rename_runs", id) {
        return None;
    }
    use rusqlite::types::Value as Sql;
    crate::orm::update(&db, "media_rename_runs", id, &[("status", Sql::Text("cancelled".into())), ("error", Sql::Text("Cancelled.".into()))]);
    crate::edits::json_response(&json!({"ok": true}))
}

#[cfg(test)]
mod page_prompt_tests {
    use super::*;

    fn sig(page: &str) -> Sig {
        Sig { kind: "image".into(), id: None, url: Some("/uploads/a.png".into()), name: "IMG_0042".into(), filename: "IMG_0042.png".into(), album: String::new(),
              attached: String::new(), description: String::new(), meta: Map::new(), transcript: String::new(), listened: false, uses: vec![], albums: vec![],
              picture: None, thumb: None, listen_path: None, page: page.into(), seen: String::new() }
    }

    #[test]
    fn the_page_text_comes_before_the_file_details_and_is_marked_as_the_stronger_clue() {
        let d = describe_item(&sig("embedded as \"Warded door\""), 1);
        let (page, file) = (d.find("on the page (most important clue)").unwrap(), d.find("file name (lesser clue)").unwrap());
        assert!(page < file, "{d}");
        assert!(d.contains("Warded door"));
        assert!(!describe_item(&sig(""), 1).contains("on the page"));
        let placeholder = |n: &str| { let mut x = sig(""); x.name = n.into(); describe_item(&x, 1) };
        assert!(placeholder("Pasted picture").contains("MUST be replaced"));
        assert!(placeholder("2026-11-30 23:28").contains("MUST be replaced"));
        assert!(!placeholder("Warded Cellar Door").contains("MUST be replaced"));
    }

    #[test]
    fn the_prompt_names_the_page_and_the_rules_rank_it_above_the_file() {
        let p = build_prompt(&[sig("")], "", "Neon", "", "The media belongs to the page of the location \"Vault\".", &[]);
        assert!(p.starts_with("The media belongs to the page of the location \"Vault\"."), "{p}");
        assert!(p.contains("in the page's own names and terms") && p.contains("distinct name"));
        assert!(SYSTEM.contains("rank below the page"));
    }
}
