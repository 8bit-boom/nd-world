//! Theme bundles (TH-09): `.ndtheme`, a zip with `theme.json`, `assets/<name>.<ext>` and `LICENSES.txt`.
//!
//! A bundle is untrusted input. It is read with the archive import's guards (`archive_import::{zip_read, safety}`): no path that leaves the bundle, no
//! password, no links, no zip bombs, limited entries and bytes. Only `theme.json` and the files it names are unpacked, into a private folder that is removed
//! afterwards; nothing inside is opened as another archive; what is unpacked then goes through the same checks as a theme file.

use super::limits::*;
use super::schema::{AssetSrc, Theme};
use crate::archive_export::zipout::ZipOut;
use crate::archive_import::safety::{self, ArchiveReader, Budget, Entry, Limits};
use crate::archive_import::zip_read::ZipReader;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub const THEME_FILE: &str = "theme.json";
const LICENSES: &str = "LICENSES.txt";
const PREVIEW: &str = "preview.webp";
/// The most notes about files a bundle holds and `theme.json` does not name.
const SKIP_NOTES: usize = 10;
const UNPACK_SECONDS: u64 = 60;

/// Whether these bytes are a zip (a bundle), decided by content.
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04") || bytes.starts_with(b"PK\x05\x06")
}

fn limits() -> Limits {
    Limits {
        max_entries: THEME_BUNDLE_MAX_FILES,
        max_files: THEME_BUNDLE_MAX_FILES,
        max_declared_total: THEME_BUNDLE_UNPACKED_MAX_BYTES,
        max_written_total: THEME_BUNDLE_UNPACKED_MAX_BYTES,
        ..Limits::default()
    }
}

fn shown(path: &str) -> String {
    safety::display_name(path).replace(['<', '>', '{', '}', '\\', '`'], "?").chars().take(80).collect()
}

/// The names in the zip's central directory. The zip library keeps only one of two entries with the same name, so that is looked for here.
fn names(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let le16 = |at: usize| Some(usize::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?)));
    let le32 = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize);
    let from = bytes.len().saturating_sub(22 + 65_535);
    let end = (from..bytes.len().saturating_sub(21)).rev().find(|i| bytes[*i..].starts_with(b"PK\x05\x06"))?;
    let (count, mut at) = (le16(end + 10)?, le32(end + 16)?);
    let mut out = vec![];
    for _ in 0..count.min(THEME_BUNDLE_MAX_FILES + 1) {
        if !bytes.get(at..)?.starts_with(b"PK\x01\x02") {
            return None;
        }
        let (name, extra, comment) = (le16(at + 28)?, le16(at + 30)?, le16(at + 32)?);
        out.push(bytes.get(at + 46..at + 46 + name)?.to_vec());
        at += 46 + name + extra + comment;
    }
    Some(out)
}

/// A bundle read into the form an import of a theme file has: `theme.json` with the files it names put in place.
pub struct Unpacked {
    pub data: Map<String, Value>,
    /// What the tolerant reader tidied and which files were skipped.
    pub said: Vec<String>,
}

/// Reads a bundle. `scratch` is where the private folder for the unpacked files is made (and removed before this returns).
pub fn unpack(bytes: &[u8], scratch: &Path) -> Result<Unpacked, String> {
    if bytes.len() > THEME_BUNDLE_MAX_BYTES {
        return Err(format!("That bundle is larger than {} MiB.", THEME_BUNDLE_MAX_BYTES / (1024 * 1024)));
    }
    let damaged = || "That file is not a zip this server can read (it may be damaged).".to_string();
    let all = names(bytes).ok_or_else(damaged)?;
    if all.len() > THEME_BUNDLE_MAX_FILES {
        return Err(format!("A theme bundle holds at most {THEME_BUNDLE_MAX_FILES} files."));
    }
    let mut seen = HashSet::new();
    if let Some(twice) = all.iter().find(|n| !seen.insert(n.to_ascii_lowercase())) {
        return Err(format!("The bundle holds `{}` twice.", shown(&String::from_utf8_lossy(twice))));
    }
    std::fs::create_dir_all(scratch).map_err(|_| "The bundle could not be unpacked here.".to_string())?;
    let dir = tempfile::Builder::new().prefix("theme-").tempdir_in(scratch).map_err(|_| "The bundle could not be unpacked here.".to_string())?;
    let file = dir.path().join("bundle.zip");
    std::fs::write(&file, bytes).map_err(|_| "The bundle could not be unpacked here.".to_string())?;
    let mut zip = ZipReader::open(&file, None).map_err(|_| damaged())?;
    let mut budget = Budget::new(limits(), UNPACK_SECONDS, Arc::new(AtomicBool::new(false))).with_disk(dir.path());
    let entries = zip.list(&mut budget).map_err(|r| format!("That bundle was not opened: {}", r.message))?;
    // one bad entry refuses the whole bundle: a bundle this server writes never has one
    for e in &entries {
        if let Some(why) = e.refused.as_deref().or_else(|| e.notes.first().map(String::as_str)) {
            return Err(format!("The bundle was refused because of `{}`: {why}.", shown(&e.path)));
        }
    }
    let files: Vec<&Entry> = entries.iter().filter(|e| !e.is_dir).collect();
    let mut read = |e: &Entry, cap: usize, budget: &mut Budget| -> Result<Vec<u8>, String> {
        if e.size > cap as u64 {
            return Err(format!("`{}` is larger than {} KiB", shown(&e.path), cap / 1024));
        }
        let done = zip.extract(&[e.idx], dir.path(), budget).map_err(|r| r.message)?;
        done.into_iter().next().ok_or_else(damaged)?.1.map_err(|why| format!("`{}`: {why}", shown(&e.path)))?;
        std::fs::read(safety::member_path(dir.path(), e.idx)).map_err(|_| damaged())
    };
    let Some(theme) = files.iter().find(|e| e.path == THEME_FILE) else { return Err(format!("The bundle has no `{THEME_FILE}` at its top.")) };
    let text = read(theme, THEME_JSON_MAX_BYTES, &mut budget)?;
    let text = std::str::from_utf8(&text).map_err(|_| format!("`{THEME_FILE}` is not UTF-8 text."))?;
    let (mut data, mut said) = super::reader::read(text.strip_prefix('\u{feff}').unwrap_or(text))?;

    let mut named: HashSet<&str> = [THEME_FILE, LICENSES, PREVIEW].into_iter().collect();
    let mut gone = vec![];
    if let Some(assets) = data.get_mut("assets").and_then(Value::as_object_mut) {
        for (name, a) in assets.iter_mut() {
            let Some(o) = a.as_object_mut() else { continue };
            let Some(path) = o.get("file").and_then(Value::as_str).map(str::to_string) else { continue };
            o.remove("file");
            let Some(entry) = files.iter().find(|e| e.path == path && path.starts_with("assets/")) else {
                said.push(format!("the bundle has no file `{}` for the asset \"{}\", it was not used", shown(&path), shown(name)));
                gone.push(name.clone());
                continue;
            };
            named.insert(entry.path.as_str());
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("").to_string();
            let cap = match kind.as_str() {
                "svg" => THEME_SVG_MAX_BYTES,
                "font" => THEME_FONT_MAX_BYTES,
                _ => THEME_IMAGE_MAX_BYTES,
            };
            match read(entry, cap, &mut budget) {
                Ok(b) if kind == "svg" => {
                    o.insert("svg".into(), Value::String(String::from_utf8_lossy(&b).into_owned()));
                }
                Ok(b) => {
                    use base64::Engine;
                    o.insert("data".into(), Value::String(base64::engine::general_purpose::STANDARD.encode(b)));
                }
                Err(why) => {
                    said.push(format!("the asset \"{}\" was not used: {why}", shown(name)));
                    gone.push(name.clone());
                }
            }
        }
        for name in &gone {
            assets.shift_remove(name);
        }
    }
    let skipped: Vec<&str> = files.iter().map(|e| e.path.as_str()).filter(|p| !named.contains(p)).collect();
    for p in skipped.iter().take(SKIP_NOTES) {
        said.push(format!("`{}` in the bundle is not named by {THEME_FILE}, it was skipped", shown(p)));
    }
    if skipped.len() > SKIP_NOTES {
        said.push(format!("{} more files of the bundle were skipped", skipped.len() - SKIP_NOTES));
    }
    Ok(Unpacked { data, said })
}

/// The licence sheet that goes with a bundle.
fn licences(theme: &Theme, own: &[String]) -> String {
    let mut out = String::from("Licences of the files of this theme\n\n");
    for path in own {
        out.push_str(&format!("{path}: a font file. The person who added it confirmed they may use it; the server does not know its licence.\n"));
    }
    let mut shipped: Vec<&str> = vec![];
    for key in super::fonts::KEYS {
        let Some(list) = theme.flat.get(key).and_then(Value::as_str) else { continue };
        for name in super::fonts::names(list) {
            if let Some(f) = super::fonts::family(&name).filter(|f| !shipped.contains(&f.family.as_str())) {
                shipped.push(&f.family);
                out.push_str(&format!("{}: {}. Not in this bundle: every nd-world server ships it, with its licence.\n", f.family, f.licence));
            }
        }
    }
    out.push_str("\nPictures and drawings carry no licence of their own here.\n");
    out
}

/// Writes a theme as a bundle. `read` gives the bytes of a stored asset's address; an asset it cannot read is left out.
pub fn pack(theme: &Theme, accent: Option<&str>, read: &dyn Fn(&str) -> Option<Vec<u8>>, unix_secs: u64) -> Result<Vec<u8>, String> {
    let fail = |e: std::io::Error| format!("The bundle could not be written ({e}).");
    let mut file = theme.to_file(accent, &|_| None);
    let mut assets = Map::new();
    let mut parts: Vec<(String, Vec<u8>)> = vec![];
    let mut fonts = vec![];
    for (name, src) in &theme.assets {
        let AssetSrc::Stored { kind, url, .. } = src else { continue };
        let Some(bytes) = read(url) else { continue };
        let ext = url.rsplit('.').next().unwrap_or("bin");
        let path = format!("assets/{name}.{ext}");
        assets.insert(name.clone(), json!({"type": kind, "file": path}));
        if kind == "font" {
            fonts.push(path.clone());
        }
        parts.push((path, bytes));
    }
    if !assets.is_empty() {
        file.insert("assets".into(), Value::Object(assets));
    }
    let mut zip = ZipOut::new(Vec::new(), unix_secs);
    let text = serde_json::to_string_pretty(&Value::Object(file)).unwrap_or_default() + "\n";
    zip.add_bytes(THEME_FILE, text.as_bytes()).map_err(fail)?;
    for (path, bytes) in &parts {
        zip.add_bytes(path, bytes).map_err(fail)?;
    }
    zip.add_bytes(LICENSES, licences(theme, &fonts).as_bytes()).map_err(fail)?;
    let out = zip.finish().map_err(fail)?;
    if out.len() > THEME_BUNDLE_MAX_BYTES {
        return Err(format!("This theme's files are larger than the {} MiB a bundle may be.", THEME_BUNDLE_MAX_BYTES / (1024 * 1024)));
    }
    Ok(out)
}

/// The bundle of a world's stored theme row, read from the uploads folder.
pub fn of_stored(stored: &Map<String, Value>, accent: Option<&str>, uploads: &Path, unix_secs: u64) -> Result<Vec<u8>, String> {
    let (theme, _) = super::schema::parse(stored, super::schema::Source::Stored);
    // the address matched the stored-asset pattern when the row was read, so it stays inside the uploads folder
    pack(&theme, accent, &|url| url.strip_prefix("/uploads/").and_then(|rest| std::fs::read(uploads.join(rest)).ok()), unix_secs)
}
