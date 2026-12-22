//! Theme assets (TH-03): drawings and pictures a theme carries. Bytes never sit in `worlds.theme_json`; an import writes them to
//! `uploads/themes/<world_id>/<32 hex of sha256>.<ext>` and the row keeps `{id, type, url}`.

use super::limits::*;
use super::schema::{AssetSrc, Level, Note, Theme};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// What one import wrote, so that a later failure can take it back.
#[derive(Default)]
pub struct Outcome {
    pub files: Vec<PathBuf>,
    pub rows: Vec<i64>,
}

pub fn theme_dir(root: &Path, world_id: i64) -> PathBuf {
    root.join("themes").join(world_id.to_string())
}

fn hex32(bytes: &[u8]) -> (String, String) {
    let d = Sha256::digest(bytes);
    let full: String = d.iter().map(|b| format!("{b:02x}")).collect();
    (full.clone(), full[..32].to_string())
}

fn note(notes: &mut Vec<Note>, name: &str, text: String) {
    notes.push(Note { path: format!("assets.{name}"), level: Level::Dropped, text });
}

/// A drawing, cleaned by the prop library's allow-list plus the theme's size and node limits. Returns the cleaned text.
pub fn clean_svg(raw: &str) -> Result<String, String> {
    if raw.len() > THEME_SVG_MAX_BYTES {
        return Err(format!("larger than {} KiB", THEME_SVG_MAX_BYTES / 1024));
    }
    let cleaned = crate::props::sanitize_svg_text(raw)?;
    let nodes = roxmltree::Document::parse(&cleaned).map(|d| d.descendants().filter(|n| n.is_element()).count()).map_err(|_| "The SVG is not valid".to_string())?;
    if nodes > THEME_SVG_MAX_NODES {
        return Err(format!("more than {THEME_SVG_MAX_NODES} elements"));
    }
    Ok(cleaned)
}

/// A picture re-encoded as WebP, at most `THEME_IMAGE_MAX_SIDE` on a side. Returns (bytes, width, height, note).
pub fn clean_image(raw: &[u8]) -> Result<(Vec<u8>, u32, u32, Option<String>), String> {
    use image::ImageFormat as F;
    let format = image::guess_format(raw).map_err(|_| "it is not a picture this server can read (PNG, JPEG, WebP or GIF)".to_string())?;
    if !matches!(format, F::Png | F::Jpeg | F::WebP | F::Gif) {
        return Err("only PNG, JPEG, WebP and GIF pictures can be used".into());
    }
    let reader = image::ImageReader::with_format(std::io::Cursor::new(raw), format);
    let (w, h) = reader.into_dimensions().map_err(|_| "the picture is damaged".to_string())?;
    if w == 0 || h == 0 || w.max(h) > THEME_IMAGE_MAX_SIDE * 8 {
        return Err("the picture has an unusable size".into());
    }
    let mut img = image::ImageReader::with_format(std::io::Cursor::new(raw), format).decode().map_err(|_| "the picture is damaged".to_string())?;
    let mut said = None;
    if format == F::Gif {
        said = Some("only the first frame of a GIF is used".to_string());
    }
    if img.width().max(img.height()) > THEME_IMAGE_MAX_SIDE {
        img = img.resize(THEME_IMAGE_MAX_SIDE, THEME_IMAGE_MAX_SIDE, image::imageops::FilterType::Lanczos3);
        said = Some(format!("the picture was made smaller, to at most {THEME_IMAGE_MAX_SIDE} px on a side"));
    }
    // a still WebP made by this server (or any plain one: picture chunks only, no metadata, no animation) is kept as it is, so an export and an
    // import give the same bytes and the same hash instead of one more lossy generation
    if format == F::WebP && plain_webp(raw) && img.width().max(img.height()) <= THEME_IMAGE_MAX_SIDE {
        return Ok((raw.to_vec(), img.width(), img.height(), said));
    }
    let framed = crate::imaging::build_frame(&img);
    let tmp = std::env::temp_dir().join(format!("nd-theme-{}-{}.webp", std::process::id(), rand::random::<u64>()));
    crate::imaging::build_encode(&framed, "webp", 90, &tmp).ok_or_else(|| "the picture could not be converted".to_string())?;
    let bytes = std::fs::read(&tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp);
    Ok((bytes?, framed.width(), framed.height(), said))
}

/// A WebP whose chunks are all picture data (`VP8 `, `VP8L`, `VP8X`, `ALPH`): no EXIF, XMP, ICC or animation.
pub fn plain_webp(raw: &[u8]) -> bool {
    if raw.len() < 20 || &raw[0..4] != b"RIFF" || &raw[8..12] != b"WEBP" {
        return false;
    }
    let declared = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize + 8;
    if declared != raw.len() {
        return false;
    }
    let mut at = 12;
    while at + 8 <= raw.len() {
        let fourcc = &raw[at..at + 4];
        let size = u32::from_le_bytes([raw[at + 4], raw[at + 5], raw[at + 6], raw[at + 7]]) as usize;
        if !matches!(fourcc, b"VP8 " | b"VP8L" | b"VP8X" | b"ALPH") {
            return false;
        }
        at += 8 + size + (size & 1);
    }
    at == raw.len() || at == raw.len() + 1
}

fn world_bytes(db: &Connection, world_id: i64) -> u64 {
    db.query_row("SELECT COALESCE(SUM(bytes), 0) FROM world_theme_assets WHERE world_id = ?1", [world_id], |r| r.get::<_, i64>(0)).unwrap_or(0).max(0) as u64
}

/// Writes the inline assets of `theme` and replaces them with stored references. An asset that cannot be used is dropped with a note (and the layers that
/// used it with it). `Err` when the world's quota is exceeded: nothing stays written then (the caller calls [`undo`] with the outcome in `Err`).
pub fn store(db: &Connection, root: &Path, world_id: i64, theme: &mut Theme, notes: &mut Vec<Note>, now: i64) -> Result<Outcome, (String, Outcome)> {
    let _ = crate::startup::ensure_theme_tables(db);
    let mut out = Outcome::default();
    let dir = theme_dir(root, world_id);
    let mut used_bytes = world_bytes(db, world_id);
    let mut result: Vec<(String, AssetSrc)> = vec![];
    for (name, src) in std::mem::take(&mut theme.assets) {
        let (kind, ext, bytes, w, h) = match &src {
            AssetSrc::Stored { .. } => {
                result.push((name, src));
                continue;
            }
            AssetSrc::InlineSvg(text) => match clean_svg(text) {
                Ok(c) => ("svg", "svg", c.into_bytes(), None, None),
                Err(e) => {
                    note(notes, &name, format!("the drawing \"{name}\" was not used: {e}"));
                    continue;
                }
            },
            AssetSrc::InlineImage(raw) => match clean_image(raw) {
                Ok((b, w, h, said)) => {
                    if let Some(s) = said {
                        notes.push(Note { path: format!("assets.{name}"), level: Level::Changed, text: format!("\"{name}\": {s}") });
                    }
                    ("image", "webp", b, Some(w), Some(h))
                }
                Err(e) => {
                    note(notes, &name, format!("the picture \"{name}\" was not used: {e}"));
                    continue;
                }
            },
        };
        let (full, short) = hex32(&bytes);
        let existing: Option<i64> = db.query_row("SELECT id FROM world_theme_assets WHERE world_id = ?1 AND sha256 = ?2", rusqlite::params![world_id, full], |r| r.get(0)).optional().ok().flatten();
        let path = dir.join(format!("{short}.{ext}"));
        let id = match existing {
            Some(id) => {
                if !path.is_file() {
                    if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &bytes)).is_err() {
                        return Err(("The theme's files could not be written.".into(), out));
                    }
                    out.files.push(path.clone());
                }
                id
            }
            None => {
                used_bytes += bytes.len() as u64;
                if used_bytes > THEME_WORLD_ASSETS_MAX_BYTES {
                    return Err((format!("This world's themes may hold at most {} MiB of pictures and drawings.", THEME_WORLD_ASSETS_MAX_BYTES / (1024 * 1024)), out));
                }
                if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &bytes)).is_err() {
                    return Err(("The theme's files could not be written.".into(), out));
                }
                out.files.push(path.clone());
                let ins = db.execute(
                    "INSERT INTO world_theme_assets (world_id, sha256, name, kind, ext, bytes, width, height, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    rusqlite::params![world_id, full, name, kind, ext, bytes.len() as i64, w, h, now],
                );
                if ins.is_err() {
                    return Err(("The theme's pictures could not be recorded.".into(), out));
                }
                let id = db.last_insert_rowid();
                out.rows.push(id);
                id
            }
        };
        result.push((name, AssetSrc::Stored { id, kind: kind.to_string(), url: format!("/uploads/themes/{world_id}/{short}.{ext}") }));
    }
    theme.assets = result;
    theme.prune(notes);
    Ok(out)
}

/// Takes back what [`store`] wrote.
pub fn undo(db: &Connection, out: &Outcome) {
    for id in &out.rows {
        let _ = db.execute("DELETE FROM world_theme_assets WHERE id = ?1", [id]);
    }
    for f in &out.files {
        let _ = std::fs::remove_file(f);
    }
}

fn ids_in(theme_json: &str, into: &mut Vec<i64>) {
    let Ok(Value::Object(o)) = serde_json::from_str::<Value>(theme_json) else { return };
    if let Some(Value::Object(a)) = o.get("assets") {
        for v in a.values() {
            if let Some(id) = v.get("id").and_then(Value::as_i64) {
                into.push(id);
            }
        }
    }
}

/// Assets of a world that neither the live theme, its history nor a saved draft names. Returns the file paths to delete once the transaction commits;
/// the rows are deleted now. Run after an apply, never at start-up.
pub fn sweep(db: &Connection, root: &Path, world_id: i64) -> Vec<PathBuf> {
    let mut keep: Vec<i64> = vec![];
    if let Ok(Some(t)) = db.query_row("SELECT theme_json FROM worlds WHERE id = ?1", [world_id], |r| r.get::<_, Option<String>>(0)) {
        ids_in(&t, &mut keep);
    }
    for (table, col) in [("world_theme_history", "theme_json"), ("world_theme_drafts", "theme_json")] {
        if let Ok(mut st) = db.prepare(&format!("SELECT {col} FROM {table} WHERE world_id = ?1")) {
            if let Ok(rows) = st.query_map([world_id], |r| r.get::<_, Option<String>>(0)) {
                for t in rows.flatten().flatten() {
                    ids_in(&t, &mut keep);
                }
            }
        }
    }
    let mut gone = vec![];
    let rows: Vec<(i64, String, String)> = match db.prepare("SELECT id, sha256, ext FROM world_theme_assets WHERE world_id = ?1") {
        Ok(mut st) => st.query_map([world_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|r| r.flatten().collect()).unwrap_or_default(),
        Err(_) => return gone,
    };
    let dir = theme_dir(root, world_id);
    for (id, sha, ext) in rows {
        if !keep.contains(&id) {
            let _ = db.execute("DELETE FROM world_theme_assets WHERE id = ?1", [id]);
            gone.push(dir.join(format!("{}.{ext}", &sha[..32])));
        }
    }
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'><path d='M0 0L9 9' fill='none' stroke='#fff'/></svg>";

    fn wrap(inner: &str) -> String {
        format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'>{inner}</svg>")
    }

    #[test]
    fn a_plain_drawing_is_accepted_and_rebuilt() {
        let c = clean_svg(GOOD).unwrap();
        assert!(c.contains("<path") && c.contains("xmlns"));
    }

    #[test]
    fn everything_that_can_run_or_fetch_is_refused() {
        let cases = [
            wrap("<script>alert(1)</script>"),
            wrap("<foreignObject><div/></foreignObject>"),
            wrap("<use href='#a'/>"),
            wrap("<image href='http://x/y.png'/>"),
            wrap("<animate attributeName='x' to='1'/>"),
            wrap("<style>*{fill:red}</style>"),
            wrap("<path d='M0 0' onload='alert(1)'/>"),
            wrap("<path d='M0 0' href='http://x'/>"),
            format!("<!DOCTYPE svg [<!ENTITY a 'b'>]>{GOOD}"),
            wrap("<path d='M0 0' fill='url(http://x/y'/>"),
            wrap("<path d='M0 0' mask=\"image-set('http://x' 1x)\"/>"),
            wrap("<path d='M0 0' style='fill:url(//evil.test/a)'/>"),
            wrap("<path d='M0 0' fill='var(--x)'/>"),
            "<html/>".to_string(),
            "not xml".to_string(),
        ];
        for c in cases {
            assert!(clean_svg(&c).is_err(), "must be refused: {c}");
        }
    }

    #[test]
    fn size_and_node_limits() {
        let many = wrap(&"<path d='M0 0'/>".repeat(THEME_SVG_MAX_NODES + 1));
        assert!(clean_svg(&many).unwrap_err().contains("elements"));
        let at_limit = wrap(&"<path d='M0 0'/>".repeat(THEME_SVG_MAX_NODES - 1));
        assert!(clean_svg(&at_limit).is_ok());
        let big = wrap(&" ".repeat(THEME_SVG_MAX_BYTES));
        assert!(clean_svg(&big).unwrap_err().contains("KiB"));
    }

    #[test]
    fn a_picture_is_decoded_by_content_and_re_encoded_and_a_script_named_png_is_refused() {
        let mut png = vec![];
        let img = image::RgbaImage::from_fn(40, 20, |x, y| image::Rgba([x as u8 * 6, y as u8 * 12, 7, 200]));
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let (bytes, w, h, said) = clean_image(&png).unwrap();
        assert_eq!((w, h), (40, 20));
        assert!(said.is_none());
        assert!(bytes.starts_with(b"RIFF") && bytes[8..12] == *b"WEBP");
        // a plain WebP of our own making is kept byte for byte (an export / import round trip keeps the hash)
        let (again, _, _, _) = clean_image(&bytes).unwrap();
        assert_eq!(again, bytes);
        assert!(!plain_webp(b"RIFF\x04\x00\x00\x00WEBPEXIF"));
        assert!(clean_image(b"<script>alert(1)</script>").is_err());
        assert!(clean_image(b"<svg xmlns='http://www.w3.org/2000/svg'/>").is_err(), "an SVG is not a picture here");
        let wide = image::DynamicImage::ImageRgb8(image::RgbImage::new(THEME_IMAGE_MAX_SIDE + 100, 8));
        let mut big = vec![];
        wide.write_to(&mut std::io::Cursor::new(&mut big), image::ImageFormat::Png).unwrap();
        let (_, w, _, said) = clean_image(&big).unwrap();
        assert_eq!(w, THEME_IMAGE_MAX_SIDE);
        assert!(said.unwrap().contains("smaller"));
    }
}
