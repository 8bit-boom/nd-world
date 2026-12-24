//! What an export holds, decided once for every layout (docs/IMPORT_PLAN.md EX-02): the selection, the audience filter, the pictures and clips that go in,
//! the relations between the exported entities. The writers (`vault`, `bundle`, `tables`) only lay a `Plan` out; they never look at the database, so a
//! player copy cannot get anything the plan did not let through (`audience.rs` is the only place that decides what a player may see).

use crate::audience::{self, Viewer};
use rusqlite::{params, Connection};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

/// Shipped defaults of the "include" choices (the card on the Export page): pictures and notes are in, the rest is opt-in.
pub const DEFAULT_INCLUDE_PICTURES: bool = true;
pub const DEFAULT_INCLUDE_NOTES: bool = true;
pub const DEFAULT_INCLUDE_CLIPS: bool = false;
pub const DEFAULT_INCLUDE_SUMMARY: bool = false;
pub const DEFAULT_INCLUDE_TRANSCRIPTS: bool = false;
pub const DEFAULT_INCLUDE_TSV: bool = false;
/// Format of the export: the manifest's `format_version`.
pub const FORMAT_VERSION: i64 = 1;
/// The most entities one export holds (the same order of size as the importer's own cap on a table).
pub const MAX_ENTITIES: usize = 20_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Include {
    pub pictures: bool,
    pub clips: bool,
    pub notes: bool,
    pub summary: bool,
    pub transcripts: bool,
    pub tsv: bool,
    /// the look of the world as `theme.ndtheme` (TH-09); a GM copy only
    pub theme: bool,
}

impl Default for Include {
    fn default() -> Self {
        Include { pictures: DEFAULT_INCLUDE_PICTURES, clips: DEFAULT_INCLUDE_CLIPS, notes: DEFAULT_INCLUDE_NOTES, summary: DEFAULT_INCLUDE_SUMMARY, transcripts: DEFAULT_INCLUDE_TRANSCRIPTS, tsv: DEFAULT_INCLUDE_TSV, theme: false }
    }
}

impl Include {
    pub fn from_json(v: &Value) -> Include {
        let d = Include::default();
        let b = |k: &str, dflt: bool| v.get(k).and_then(Value::as_bool).unwrap_or(dflt);
        Include { pictures: b("pictures", d.pictures), clips: b("clips", d.clips), notes: b("notes", d.notes), summary: b("summary", d.summary), transcripts: b("transcripts", d.transcripts), tsv: b("tsv", d.tsv), theme: b("theme", d.theme) }
    }

    pub fn to_json(&self) -> Value {
        json!({"pictures": self.pictures, "clips": self.clips, "notes": self.notes, "summary": self.summary, "transcripts": self.transcripts, "tsv": self.tsv, "theme": self.theme})
    }
}

/// Who the copy is for. The GM copy is the default (owner decision D-01): everything the GM can see, with a warning on every download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Gm,
    Players,
}

impl Audience {
    pub const DEFAULT: Audience = Audience::Gm;

    pub fn parse(s: &str) -> Option<Audience> {
        match s {
            "" => Some(Audience::DEFAULT),
            "gm" => Some(Audience::Gm),
            "players" | "player" => Some(Audience::Players),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Audience::Gm => "gm",
            Audience::Players => "players",
        }
    }

    pub fn viewer(self) -> Viewer {
        match self {
            Audience::Gm => Viewer::Gm,
            Audience::Players => Viewer::Table,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Vault,
    Bundle,
    Tables,
    /// the campaign book as one PDF (EX-07)
    BookPdf,
    /// the campaign book as one Word file (EX-07)
    BookDocx,
}

impl Layout {
    pub const DEFAULT: Layout = Layout::Vault;

    pub fn parse(s: &str) -> Option<Layout> {
        match s {
            "" => Some(Layout::DEFAULT),
            "vault" => Some(Layout::Vault),
            "bundle" => Some(Layout::Bundle),
            "tables" => Some(Layout::Tables),
            "book_pdf" => Some(Layout::BookPdf),
            "book_docx" => Some(Layout::BookDocx),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Layout::Vault => "vault",
            Layout::Bundle => "bundle",
            Layout::Tables => "tables",
            Layout::BookPdf => "book_pdf",
            Layout::BookDocx => "book_docx",
        }
    }

    /// A book is one file, not a zip.
    pub fn is_book(self) -> bool {
        matches!(self, Layout::BookPdf | Layout::BookDocx)
    }

    pub fn extension(self) -> &'static str {
        match self {
            Layout::BookPdf => "pdf",
            Layout::BookDocx => "docx",
            _ => "zip",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Layout::BookPdf => "application/pdf",
            Layout::BookDocx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            _ => "application/zip",
        }
    }
}

/// Which entities. Every given filter must match; no filter at all is the whole world.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Selection {
    pub ids: Vec<i64>,
    pub kind: Option<String>,
    /// a folder and everything below it
    pub folder: Option<String>,
    pub tag: Option<String>,
    /// the entities pinned in a Campaign Room campaign
    pub campaign_id: Option<i64>,
}

impl Selection {
    pub fn from_json(v: &Value) -> Selection {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(|x| x.trim().to_string()).filter(|x| !x.is_empty());
        let ids = match v.get("ids") {
            Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_i64().or_else(|| x.as_str().and_then(|t| t.trim().parse().ok()))).collect(),
            Some(Value::String(t)) => t.split(',').filter_map(|x| x.trim().parse().ok()).collect(),
            _ => vec![],
        };
        Selection { ids, kind: s("kind"), folder: s("folder").map(|f| f.trim_matches('/').to_string()).filter(|f| !f.is_empty()), tag: s("tag"), campaign_id: v.get("campaign_id").and_then(Value::as_i64).filter(|c| *c > 0) }
    }

    pub fn to_json(&self) -> Value {
        json!({"ids": self.ids, "kind": self.kind, "folder": self.folder, "tag": self.tag, "campaign_id": self.campaign_id})
    }
}

/// A picture that goes in the export.
#[derive(Debug, Clone)]
pub struct Pic {
    pub uid: String,
    pub caption: String,
    pub visible: bool,
    pub url: String,
    pub path: PathBuf,
    pub portrait: bool,
    /// the name inside the archive (`attachments/<entity id>-<n>.<ext>`)
    pub file: String,
}

#[derive(Debug, Clone)]
pub struct ClipOut {
    pub id: i64,
    /// `audio` or `video`
    pub kind: &'static str,
    pub name: String,
    pub description: String,
    pub visible: bool,
    pub path: PathBuf,
    pub file: String,
    pub transcript: String,
}

#[derive(Debug, Clone)]
pub struct NoteOut {
    pub content: String,
    pub visible: bool,
    pub html: bool,
    pub created: String,
}

#[derive(Debug, Clone)]
pub struct Rel {
    pub to_id: i64,
    pub to_name: String,
    pub relation: String,
}

#[derive(Debug, Clone)]
pub struct Ent {
    pub id: i64,
    pub kind: String,
    pub kind_label: String,
    pub subtype: String,
    pub name: String,
    pub folder: String,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
    pub summary: String,
    pub body: String,
    pub visible: bool,
    pub created: String,
    pub updated: String,
    pub template_slug: String,
    pub fields: Map<String, Value>,
    pub notes: Vec<NoteOut>,
    pub pictures: Vec<Pic>,
    pub clips: Vec<ClipOut>,
    pub relations: Vec<Rel>,
}

#[derive(Debug, Clone)]
pub struct TemplateOut {
    pub slug: String,
    pub name: String,
    pub kind: String,
    pub description: String,
    pub fields: Vec<Value>,
}

pub struct Plan {
    pub world_name: String,
    pub world_slug: String,
    pub export_id: String,
    pub audience: Audience,
    pub include: Include,
    pub ents: Vec<Ent>,
    /// (entity id, why): only ever shown to the GM, never written into a player copy
    pub left_out: Vec<(i64, String)>,
    pub templates: Vec<TemplateOut>,
    /// pictures and clips whose file is gone or is not an upload of this instance
    pub media_missing: usize,
    /// `theme.ndtheme`, when asked for and the world has a look of its own
    pub theme: Option<Vec<u8>>,
}

fn text(m: &Map<String, Value>, k: &str) -> String {
    m.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn split_list(s: &str) -> Vec<String> {
    s.split([',', ';']).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect()
}

/// A stable id of the world, the same in every export of it (and in a restored copy): what an nd-world import uses to recognise its own entities again.
pub fn export_id(wid: i64, slug: &str, created: &str) -> String {
    use sha2::{Digest, Sha256};
    let h: String = Sha256::digest(format!("nd-export:{wid}:{slug}:{created}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    h[..32].to_string()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The file of an `/uploads/…` url inside the uploads folder; `None` for anything else (a built-in image, a link, a path that climbs out).
pub fn upload_path(uploads: &Path, url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("/uploads/")?;
    if rest.is_empty() || rest.starts_with('/') || rest.split('/').any(|p| p == ".." || p == "." || p.is_empty() || p.contains('\\')) {
        return None;
    }
    Some(uploads.join(rest))
}

fn ext_of(path: &Path) -> String {
    let e = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    if !e.is_empty() && e.len() <= 5 && e.chars().all(|c| c.is_ascii_alphanumeric()) { e } else { "bin".to_string() }
}

impl Plan {
    pub fn nd_id(&self, id: i64) -> String {
        format!("nd:{}:{id}", self.export_id)
    }

    /// The manifest (`manifest.json`). A player copy says nothing about what was left out.
    pub fn manifest(&self, layout: Layout, selection: &Selection, created_at: &str) -> Value {
        let pictures: usize = self.ents.iter().map(|e| e.pictures.len()).sum();
        let clips: usize = self.ents.iter().map(|e| e.clips.len()).sum();
        let relations: usize = self.ents.iter().map(|e| e.relations.len()).sum();
        let gm = self.audience == Audience::Gm;
        json!({
            "app": "nd-world", "format": "nd-export", "format_version": FORMAT_VERSION, "export_id": self.export_id,
            "world": {"name": self.world_name, "slug": self.world_slug},
            "created_at": created_at, "audience": self.audience.word(), "layout": layout.word(),
            "selection": selection.to_json(), "include": self.include.to_json(),
            "counts": {"entities": self.ents.len(), "pictures": pictures, "clips": clips, "relations": relations, "left_out": if gm { self.left_out.len() } else { 0 }},
            "left_out": if gm { self.left_out.iter().map(|(id, why)| json!({"id": id, "reason": why})).collect::<Vec<_>>() } else { vec![] },
        })
    }

    /// Rough size of the zip before compression: text plus the media files.
    pub fn estimate_bytes(&self) -> u64 {
        let mut n: u64 = self.theme.as_ref().map_or(0, |t| t.len() as u64);
        for e in &self.ents {
            n += (e.name.len() + e.summary.len() + e.body.len() + 400) as u64 + e.notes.iter().map(|x| x.content.len() as u64).sum::<u64>();
            n += e.pictures.iter().map(|p| std::fs::metadata(&p.path).map(|m| m.len()).unwrap_or(0)).sum::<u64>();
            n += e.clips.iter().map(|c| std::fs::metadata(&c.path).map(|m| m.len()).unwrap_or(0)).sum::<u64>();
        }
        n
    }
}

/// The ids of the entities pinned in a Campaign Room campaign of this world.
fn campaign_entities(db: &Connection, wid: i64, campaign: i64) -> Result<Vec<i64>, String> {
    let exists: bool = db.query_row("SELECT 1 FROM campaigns WHERE id=?1 AND world_id=?2", params![campaign, wid], |_| Ok(())).is_ok();
    if !exists {
        return Err("No such campaign in this world".into());
    }
    let mut st = db.prepare("SELECT ref FROM session_room_items WHERE world_id=?1 AND game_session_id=?2 AND kind='entity' ORDER BY sort, id").map_err(|e| e.to_string())?;
    let ids = st.query_map(params![wid, campaign], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?.flatten().filter_map(|s| s.trim().parse::<i64>().ok()).collect();
    Ok(ids)
}

/// Decide what an export holds. Err is a plain message for the GM.
pub fn build(db: &Connection, uploads: &Path, wid: i64, audience: Audience, sel: &Selection, inc: &Include) -> Result<Plan, String> {
    let w = db.query_row("SELECT * FROM worlds WHERE id=?1", params![wid], |r| crate::layout::row_map(r)).map_err(|_| "No such world".to_string())?;
    let (world_name, world_slug) = (text(&w, "name"), text(&w, "slug"));
    let viewer = audience.viewer();
    let kinds: std::collections::HashMap<String, String> = crate::doc_import::job::world_kinds(db, wid).into_iter().map(|k| (k.0, k.1)).collect();
    let mut st = db.prepare("SELECT * FROM entities WHERE world_id=?1").map_err(|e| e.to_string())?;
    let mut all: Vec<Map<String, Value>> = st.query_map(params![wid], |r| crate::layout::row_map(r)).map_err(|e| e.to_string())?.flatten().collect();
    let pinned = match sel.campaign_id {
        Some(c) => Some(campaign_entities(db, wid, c)?),
        None => None,
    };
    let mut left_out: Vec<(i64, String)> = vec![];
    // ids that were asked for and are not in this world
    for id in &sel.ids {
        if !all.iter().any(|e| e.get("id").and_then(Value::as_i64) == Some(*id)) {
            left_out.push((*id, "not an entity of this world".into()));
        }
    }
    let wants_tag = sel.tag.as_ref().map(|t| t.trim_start_matches('#').to_lowercase());
    all.retain(|e| {
        let id = e.get("id").and_then(Value::as_i64).unwrap_or(0);
        if !sel.ids.is_empty() && !sel.ids.contains(&id) {
            return false;
        }
        if sel.kind.as_ref().is_some_and(|k| text(e, "kind") != *k) {
            return false;
        }
        if let Some(f) = &sel.folder {
            let ef = text(e, "folder");
            let ef = ef.trim_matches('/');
            if !(ef == f || ef.starts_with(&format!("{f}/"))) {
                return false;
            }
        }
        if let Some(t) = &wants_tag {
            if !split_list(&text(e, "tags")).iter().any(|x| x.trim_start_matches('#').to_lowercase() == *t) {
                return false;
            }
        }
        if pinned.as_ref().is_some_and(|p| !p.contains(&id)) {
            return false;
        }
        if !inc.summary && crate::campaign_summary::is_summary_tag(&text(e, "tags")) {
            return false;
        }
        true
    });
    all.sort_by(|a, b| (text(a, "kind"), text(a, "folder"), text(a, "name"), a.get("id").and_then(Value::as_i64)).cmp(&(text(b, "kind"), text(b, "folder"), text(b, "name"), b.get("id").and_then(Value::as_i64))));
    if all.len() > MAX_ENTITIES {
        return Err(format!("This selection has {} entities; an export holds at most {MAX_ENTITIES}. Select a kind or a folder.", all.len()));
    }
    let mut ents: Vec<Ent> = vec![];
    let mut templates: Vec<TemplateOut> = vec![];
    let mut media_missing = 0usize;
    for e in &all {
        let id = e.get("id").and_then(Value::as_i64).unwrap_or(0);
        if !audience::can_see_entity(db, &w, e, viewer) {
            left_out.push((id, "hidden from players".into()));
            continue;
        }
        let Some(body) = audience::text_for(&text(e, "body"), viewer) else {
            left_out.push((id, "its text could not be filtered safely".into()));
            continue;
        };
        let Some(summary) = audience::text_for(&text(e, "summary"), viewer) else {
            left_out.push((id, "its summary could not be filtered safely".into()));
            continue;
        };
        let notes_rows = if inc.notes {
            match audience::notes_for(db, id, viewer) {
                Some(n) => n,
                None => {
                    left_out.push((id, "a note could not be filtered safely".into()));
                    continue;
                }
            }
        } else {
            vec![]
        };
        let notes: Vec<NoteOut> = notes_rows
            .iter()
            .map(|n| NoteOut {
                content: text(n, "content"),
                visible: n.get("visible_to_players").and_then(Value::as_i64).unwrap_or(0) != 0,
                html: n.get("content_is_html").and_then(Value::as_i64).unwrap_or(0) != 0,
                created: text(n, "created_at"),
            })
            .collect();
        let mut pictures: Vec<Pic> = vec![];
        if inc.pictures {
            let note_texts: Vec<String> = notes.iter().filter(|n| !n.html).map(|n| n.content.clone()).collect();
            let list = audience::pictures_for(e, &body, &note_texts, viewer).ok_or("A picture list could not be read")?;
            for p in list {
                let url = p.get("url").and_then(Value::as_str).unwrap_or("").to_string();
                match upload_path(uploads, &url).filter(|f| f.is_file()) {
                    Some(path) => pictures.push(Pic {
                        uid: p.get("uid").and_then(Value::as_str).unwrap_or("").to_string(),
                        caption: p.get("caption").and_then(Value::as_str).unwrap_or("").to_string(),
                        visible: p.get("visible").and_then(Value::as_bool).unwrap_or(true),
                        portrait: p.get("where").and_then(Value::as_str) == Some("portrait"),
                        file: String::new(),
                        url,
                        path,
                    }),
                    None => media_missing += 1,
                }
            }
            // the portrait first: an import makes the first picture the portrait
            pictures.sort_by_key(|p| !p.portrait);
        }
        let mut clips: Vec<ClipOut> = vec![];
        if inc.clips {
            let wid_e = e.get("world_id").and_then(Value::as_i64).unwrap_or(wid);
            let c = audience::clips_for(db, id, wid_e, viewer).ok_or("A clip list could not be read")?;
            for (kind, list) in [("audio", c.audio), ("video", c.video)] {
                let mut list = list;
                list.sort_by_key(|x| x.get("id").and_then(Value::as_i64).unwrap_or(0));
                for x in list {
                    let url = x.get("file_url").and_then(Value::as_str).unwrap_or("");
                    match upload_path(uploads, url).filter(|f| f.is_file()) {
                        Some(path) => clips.push(ClipOut {
                            id: x.get("id").and_then(Value::as_i64).unwrap_or(0),
                            kind,
                            name: text(&x, "name"),
                            description: text(&x, "description"),
                            visible: x.get("visible_to_players").and_then(Value::as_i64).unwrap_or(0) != 0,
                            // a transcript is GM text: only a GM copy, and only when asked for
                            transcript: if viewer == Viewer::Gm && inc.transcripts { text(&x, "transcript") } else { String::new() },
                            file: String::new(),
                            path,
                        }),
                        None => media_missing += 1,
                    }
                }
            }
        }
        // the names inside the archive
        let mut n = 0;
        for p in pictures.iter_mut() {
            n += 1;
            p.file = format!("attachments/{id}-{n}.{}", ext_of(&p.path));
        }
        for c in clips.iter_mut() {
            n += 1;
            c.file = format!("attachments/{id}-{n}.{}", ext_of(&c.path));
        }
        let cf: Map<String, Value> = serde_json::from_str::<Value>(e.get("custom_fields_json").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("{}")).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let fields = audience::fields_for(&cf, viewer);
        let mut template_slug = String::new();
        if let Some(tid) = e.get("template_id").and_then(Value::as_i64) {
            if let Ok((slug, name, kind, desc, fj)) = db.query_row("SELECT COALESCE(slug,''), COALESCE(name,''), COALESCE(kind,''), COALESCE(description,''), COALESCE(fields_json,'[]') FROM entity_templates WHERE id=?1", params![tid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?))) {
                if !slug.is_empty() {
                    if !templates.iter().any(|t| t.slug == slug) {
                        templates.push(TemplateOut { slug: slug.clone(), name, kind, description: desc, fields: serde_json::from_str::<Value>(&fj).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default() });
                    }
                    template_slug = slug;
                }
            }
        }
        let kind = text(e, "kind");
        ents.push(Ent {
            id,
            kind_label: kinds.get(&kind).cloned().unwrap_or_else(|| kind.clone()),
            kind,
            subtype: text(e, "subtype"),
            name: text(e, "name"),
            folder: text(e, "folder").trim_matches('/').to_string(),
            tags: split_list(&text(e, "tags")),
            aliases: split_list(&text(e, "aliases")),
            summary,
            body,
            visible: e.get("visible_to_players").and_then(Value::as_i64).unwrap_or(0) != 0,
            created: text(e, "created_at"),
            updated: text(e, "updated_at"),
            template_slug,
            fields,
            notes,
            pictures,
            clips,
            relations: vec![],
        });
    }
    // relations between exported entities only: a target that is not in the export (or is hidden from this audience) is never named
    let names: std::collections::HashMap<i64, String> = ents.iter().map(|e| (e.id, e.name.clone())).collect();
    for e in ents.iter_mut() {
        let mut st = db.prepare_cached("SELECT target_id, COALESCE(relation,'') FROM entity_relations WHERE world_id=?1 AND source_id=?2 ORDER BY id").map_err(|x| x.to_string())?;
        let rows: Vec<(i64, String)> = st.query_map(params![wid, e.id], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|x| x.to_string())?.flatten().collect();
        for (to, relation) in rows {
            if to != e.id {
                if let Some(n) = names.get(&to) {
                    e.relations.push(Rel { to_id: to, to_name: n.clone(), relation });
                }
            }
        }
    }
    let created = text(&w, "created_at");
    let mut theme = None;
    if inc.theme && audience == Audience::Gm {
        if let Some(Value::Object(stored)) = serde_json::from_str::<Value>(&text(&w, "theme_json")).ok().filter(|v| v.as_object().is_some_and(|o| !o.is_empty())) {
            let accent = Some(text(&w, "accent")).filter(|a| crate::theme::schema::is_hex(a));
            theme = Some(crate::theme::bundle::of_stored(&stored, accent.as_deref(), uploads, now_secs())?);
        }
    }
    Ok(Plan { theme, export_id: export_id(wid, &world_slug, &created), world_name, world_slug, audience, include: inc.clone(), ents, left_out, templates, media_missing })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_paths_stay_inside_uploads() {
        let u = Path::new("/data/uploads");
        assert_eq!(upload_path(u, "/uploads/a.png"), Some(PathBuf::from("/data/uploads/a.png")));
        assert_eq!(upload_path(u, "/uploads/audio/a.mp3"), Some(PathBuf::from("/data/uploads/audio/a.mp3")));
        for bad in ["/uploads/../etc/passwd", "/uploads/", "/static/x.png", "https://x/y.png", "/uploads//x", "/uploads/a\\b"] {
            assert_eq!(upload_path(u, bad), None, "{bad}");
        }
    }

    #[test]
    fn the_selection_and_the_include_read_defaults() {
        let s = Selection::from_json(&json!({"ids": [1, "2", "x"], "kind": " creature ", "folder": "/Cast/", "tag": "", "campaign_id": 0}));
        assert_eq!((s.ids.as_slice(), s.kind.as_deref(), s.folder.as_deref(), s.tag, s.campaign_id), ([1, 2].as_slice(), Some("creature"), Some("Cast"), None, None));
        let i = Include::from_json(&json!({"clips": true}));
        assert!(i.pictures && i.notes && i.clips && !i.summary && !i.transcripts && !i.tsv);
        assert_eq!(Audience::parse(""), Some(Audience::Gm), "the GM copy is the default");
        assert_eq!(Audience::parse("players"), Some(Audience::Players));
        assert_eq!(Audience::parse("x"), None);
    }

    #[test]
    fn the_export_id_is_stable_for_a_world() {
        assert_eq!(export_id(1, "gull", "2026-01-01"), export_id(1, "gull", "2026-01-01"));
        assert_ne!(export_id(1, "gull", "2026-01-01"), export_id(2, "gull", "2026-01-01"));
        assert_eq!(export_id(1, "g", "").len(), 32);
    }
}
