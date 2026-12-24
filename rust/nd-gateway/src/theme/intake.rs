//! Taking a theme in: a JSON file, a pasted answer or a bundle is read and checked without the database ([`read`]), then stored as the live look or as a
//! person's draft ([`store`]). The theme page, the import routes, the copy from another world and the archive import all go through here.

use super::limits::*;
use super::schema::{self, Level, Note};
use super::{assets, bundle, draft, fonts, history, report};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Why nothing was applied.
pub struct Refused {
    pub detail: String,
    pub notes: Vec<Note>,
}

impl Refused {
    fn new(detail: impl Into<String>) -> Refused {
        Refused { detail: detail.into(), notes: vec![] }
    }
}

/// A theme that was read and whose pictures are converted: nothing is written yet.
pub struct Read {
    pub parsed: schema::Theme,
    pub notes: Vec<Note>,
    pub ready: Vec<assets::Prepared>,
}

pub struct Done {
    pub summary: String,
    pub notes: Vec<Note>,
    /// Files written, to take back if the transaction does not commit.
    pub created: Vec<PathBuf>,
    /// Files nothing names any more, to delete once it has.
    pub removals: Vec<PathBuf>,
}

/// Reads a theme file, a pasted answer or a bundle (told apart by content). The slow part: run it outside the write lock. `font_rights`: the person says
/// they may use the fonts in it. `scratch`: a folder for unpacking a bundle.
pub fn read(bytes: &[u8], font_rights: bool, scratch: &Path) -> Result<Read, Refused> {
    let (data, tidied) = if bundle::is_zip(bytes) {
        let b = bundle::unpack(bytes, scratch).map_err(Refused::new)?;
        (b.data, b.said)
    } else {
        if bytes.len() > THEME_JSON_MAX_BYTES {
            return Err(Refused::new(format!("That file is larger than {} MiB.", THEME_JSON_MAX_BYTES / (1024 * 1024))));
        }
        let text = std::str::from_utf8(bytes).map_err(|_| Refused::new("That file is not UTF-8 text."))?;
        schema_text(text.strip_prefix('\u{feff}').unwrap_or(text))?
    };
    let (parsed, mut notes) = schema::parse(&data, schema::Source::File);
    for text in tidied.into_iter().rev() {
        notes.insert(0, Note { path: String::new(), level: Level::Info, text });
    }
    check(parsed, notes, font_rights)
}

/// The editor's document (TH-25): a theme file as a value, whose stored assets are taken from `kept`.
pub fn read_document(data: &serde_json::Map<String, Value>, kept: &[(String, schema::AssetSrc)], font_rights: bool) -> Result<Read, Refused> {
    let (parsed, notes) = schema::parse_with(data, schema::Source::File, kept);
    check(parsed, notes, font_rights)
}

fn check(parsed: schema::Theme, mut notes: Vec<Note>, font_rights: bool) -> Result<Read, Refused> {
    if parsed.has_nothing(false) {
        return Err(Refused { detail: "Nothing in that file is a theme setting this server can use, so nothing was applied.".into(), notes });
    }
    let mut parsed = parsed;
    let had_emblem = parsed.hero.emblem.is_some();
    // TH-08: a font file is only kept when the person says they may use it
    if !font_rights {
        let before = parsed.assets.len();
        // a font that is stored already was allowed when it came in
        let new_font = |a: &schema::AssetSrc| matches!(a, schema::AssetSrc::InlineFont(_));
        parsed.assets.retain(|(name, a)| {
            if new_font(a) {
                notes.push(Note { path: format!("assets.{name}"), level: Level::Dropped, text: format!("the font \"{name}\" was not used: tick \"I may use the fonts in this file\" and import it again") });
            }
            !new_font(a)
        });
        if parsed.assets.len() < before {
            parsed.prune(&mut notes);
        }
    }
    // the slow part (cleaning, decoding, converting) holds no write lock (TH-17 g)
    let ready = assets::prepare(&mut parsed, &mut notes);
    // and again: a drawing that was refused can leave nothing behind, and then the live theme must stay as it is (TH-17 a)
    if parsed.has_nothing(had_emblem) {
        return Err(Refused { detail: "Nothing in that file could be used once its drawings and pictures were checked, so nothing was applied.".into(), notes });
    }
    Ok(Read { parsed, notes, ready })
}

fn schema_text(text: &str) -> Result<(serde_json::Map<String, Value>, Vec<String>), Refused> {
    super::reader::read(text).map_err(Refused::new)
}

fn world_accent(db: &Connection, world: i64) -> Option<String> {
    db.query_row("SELECT accent FROM worlds WHERE id = ?1", [world], |r| r.get::<_, Option<String>>(0)).optional().ok().flatten().flatten()
}

/// Writes what [`read`] prepared into a world, as its live theme or as `user`'s draft. Run inside a write transaction. On `Err` nothing is left behind.
pub fn store(db: &Connection, root: &Path, world: i64, user: i64, read: Read, as_draft: bool, now: i64) -> Result<Done, Refused> {
    let Read { mut parsed, mut notes, ready } = read;
    let _ = crate::startup::ensure_theme_tables(db);
    let own_fonts = assets::Prepared::fonts(&ready);
    let written = match assets::write(db, root, world, &mut parsed, ready, now) {
        Ok(w) => w,
        Err((why, partial)) => {
            assets::undo(db, &partial);
            return Err(Refused { detail: why, notes });
        }
    };
    let accent = parsed.flat.get("accent").and_then(Value::as_str).map(str::to_string);
    let stored_text = nd_render::py_dumps(&Value::Object(parsed.to_stored()));
    let shown_accent = accent.clone().or_else(|| world_accent(db, world)).unwrap_or_default();
    // TH-10: a sheet over the limit would be shown as nothing at all, so it is refused here with the reason
    // TH-22: each mood makes a sheet of its own
    let sheet_bytes = super::moods::each(&parsed, &shown_accent)
        .iter()
        .map(|(_, t, a)| super::compile::compile_full(t, a, true).len())
        .fold(super::compile::compile_full(&parsed, &shown_accent, true).len(), usize::max);
    let too_big = if stored_text.len() > THEME_ROW_MAX_BYTES {
        Some(format!("That theme is larger than {} KiB once cleaned.", THEME_ROW_MAX_BYTES / 1024))
    } else if sheet_bytes > THEME_CSS_MAX_BYTES {
        Some(format!("That theme makes a style sheet of {} KiB, more than the {} KiB a page takes, so nothing was applied. Use fewer `areas`, `surfaces` or background layers.", sheet_bytes / 1024, THEME_CSS_MAX_BYTES / 1024))
    } else {
        None
    };
    if let Some(detail) = too_big {
        assets::undo(db, &written);
        return Err(Refused { detail, notes });
    }
    let mut removals = vec![];
    if !as_draft {
        history::push(db, world, user, "import", now);
        let applied = match &accent {
            Some(a) => db.execute("UPDATE worlds SET accent = ?1, theme_json = ?2 WHERE id = ?3", rusqlite::params![a, stored_text, world]),
            None => db.execute("UPDATE worlds SET theme_json = ?1 WHERE id = ?2", rusqlite::params![stored_text, world]),
        };
        if applied.is_err() {
            assets::undo(db, &written);
            return Err(Refused { detail: "The theme could not be saved.".into(), notes });
        }
        super::moods::reconcile(db, world);
        removals = assets::sweep(db, root, world);
    }
    // the dimming is worked out now that the pictures are measured
    notes.extend(super::background::notes(&parsed, &shown_accent));
    notes.extend(super::areas::notes(&parsed.skin, &parsed.flat, &shown_accent));
    notes.extend(fonts::notes(&parsed.flat, &own_fonts));
    notes.extend(super::moods::notes(&parsed, &shown_accent));
    let done = if as_draft { "Draft ready" } else { "Applied" };
    let summary = if notes.is_empty() { format!("{done}.") } else { format!("{done}; {} thing(s) were changed or left out.", notes.len()) };
    if as_draft {
        if draft::save(db, world, user, &stored_text, accent.as_deref(), &summary, &notes, now).is_err() {
            assets::undo(db, &written);
            return Err(Refused { detail: "The draft could not be saved.".into(), notes });
        }
        removals = assets::sweep(db, root, world);
    } else {
        report::save(db, world, user, true, &summary, &notes, now);
    }
    Ok(Done { summary, notes, created: written.files, removals })
}

/// The look of world `from`, as something [`store`] can put into another world: the same files, not converted again. The accent goes along.
pub fn from_world(db: &Connection, root: &Path, from: i64) -> Result<Read, Refused> {
    let row: Option<(Option<String>, Option<String>)> = db.query_row("SELECT theme_json, accent FROM worlds WHERE id = ?1", [from], |r| Ok((r.get(0)?, r.get(1)?))).optional().ok().flatten();
    let (text, accent) = row.ok_or_else(|| Refused::new("No such world."))?;
    let Some(Value::Object(stored)) = text.as_deref().and_then(|t| serde_json::from_str::<Value>(t).ok()) else { return Err(Refused::new("That world has no theme to copy.")) };
    let (mut parsed, _) = schema::parse(&stored, schema::Source::Stored);
    if let Some(a) = accent.filter(|a| schema::is_hex(a)) {
        parsed.flat.insert("accent".into(), Value::String(a));
    }
    let ready = assets::reuse(db, root, &parsed).map_err(Refused::new)?;
    Ok(Read { parsed, notes: vec![], ready })
}
