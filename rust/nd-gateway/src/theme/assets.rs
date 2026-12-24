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

/// A drawing for a theme: what `theme::svg` can rewrite is rewritten, then the theme profile of the SVG allow-list and the theme's size and node limits
/// apply. Returns the cleaned text and what was changed.
pub fn clean_svg(raw: &str) -> Result<(String, Vec<String>), String> {
    if raw.len() > THEME_SVG_MAX_BYTES {
        return Err(format!("larger than {} KiB", THEME_SVG_MAX_BYTES / 1024));
    }
    let (cleaned, said) = super::svg::clean(raw)?;
    // the same limit for what is stored as for what is read, so that an exported drawing can be imported again
    if cleaned.len() > THEME_SVG_MAX_BYTES {
        return Err(format!("larger than {} KiB once cleaned", THEME_SVG_MAX_BYTES / 1024));
    }
    let nodes = roxmltree::Document::parse(&cleaned).map(|d| d.descendants().filter(|n| n.is_element()).count()).map_err(|_| "The SVG is not valid".to_string())?;
    if nodes > THEME_SVG_MAX_NODES {
        return Err(format!("more than {THEME_SVG_MAX_NODES} elements"));
    }
    Ok((cleaned, said))
}

/// A picture re-encoded as WebP, turned the way its EXIF says, at most `THEME_IMAGE_MAX_SIDE` on a side. Returns (bytes, width, height, notes).
pub fn clean_image(raw: &[u8]) -> Result<(Vec<u8>, u32, u32, Vec<String>), String> {
    use image::{ImageDecoder, ImageFormat as F};
    let format = image::guess_format(raw).map_err(|_| "it is not a picture this server can read (PNG, JPEG, WebP or GIF)".to_string())?;
    if !matches!(format, F::Png | F::Jpeg | F::WebP | F::Gif) {
        return Err("only PNG, JPEG, WebP and GIF pictures can be used".into());
    }
    let reader = image::ImageReader::with_format(std::io::Cursor::new(raw), format);
    let (w, h) = reader.into_dimensions().map_err(|_| "the picture is damaged".to_string())?;
    if w == 0 || h == 0 || w.max(h) > THEME_IMAGE_MAX_SIDE * 8 || u64::from(w) * u64::from(h) > THEME_IMAGE_MAX_PIXELS {
        return Err("the picture has an unusable size".into());
    }
    let mut decoder = image::ImageReader::with_format(std::io::Cursor::new(raw), format).into_decoder().map_err(|_| "the picture is damaged".to_string())?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = image::DynamicImage::from_decoder(decoder).map_err(|_| "the picture is damaged".to_string())?;
    img.apply_orientation(orientation);
    let mut said = vec![];
    if format == F::Gif {
        said.push("only the first frame of a GIF is used".to_string());
    }
    if img.width().max(img.height()) > THEME_IMAGE_MAX_SIDE {
        img = img.resize(THEME_IMAGE_MAX_SIDE, THEME_IMAGE_MAX_SIDE, image::imageops::FilterType::Lanczos3);
        said.push(format!("the picture was made smaller, to at most {THEME_IMAGE_MAX_SIDE} px on a side"));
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

/// The light and dark ends of an asset (TH-06): the 5th and 95th percentile of its luminance, and whether nothing shows through it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ends {
    pub lo: f64,
    pub hi: f64,
    pub opaque: bool,
}

/// Measures a stored asset: a picture by its pixels (transparent ones do not count), a drawing by the colours it paints with.
pub fn measure(kind: &str, bytes: &[u8]) -> Option<Ends> {
    if kind == "svg" {
        return measure_svg(std::str::from_utf8(bytes).ok()?);
    }
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width().max(img.height()) > MEASURE_SIDE { img.thumbnail(MEASURE_SIDE, MEASURE_SIDE) } else { img };
    let rgba = img.to_rgba8();
    let mut lum: Vec<f64> = rgba.pixels().filter(|p| p.0[3] >= 8).map(|p| super::contrast::luminance([p.0[0], p.0[1], p.0[2]])).collect();
    let opaque = rgba.pixels().all(|p| p.0[3] >= 250);
    if lum.is_empty() {
        return Some(Ends { lo: 0.0, hi: 0.0, opaque: false });
    }
    lum.sort_by(f64::total_cmp);
    let at = |q: f64| lum[((lum.len() - 1) as f64 * q).round() as usize];
    Some(Ends { lo: at(0.05), hi: at(0.95), opaque })
}

fn measure_svg(text: &str) -> Option<Ends> {
    let doc = roxmltree::Document::parse(text).ok()?;
    let mut lum = vec![];
    for n in doc.descendants().filter(|n| n.is_element()) {
        for key in ["fill", "stroke", "stop-color", "flood-color"] {
            if let Some((hex, _)) = n.attribute(key).and_then(super::colors::to_hex) {
                lum.extend(super::contrast::parse_hex(&hex).map(super::contrast::luminance));
            }
        }
        // a shape that names no fill anywhere above it is painted black
        let shape = matches!(n.tag_name().name(), "path" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "text");
        if shape && !n.ancestors().any(|a| a.attribute("fill").is_some()) {
            lum.push(0.0);
        }
    }
    let lo = lum.iter().copied().fold(1.0, f64::min);
    let hi = lum.iter().copied().fold(0.0, f64::max);
    Some(if lum.is_empty() { Ends { lo: 0.0, hi: 0.0, opaque: false } } else { Ends { lo, hi, opaque: false } })
}

/// An asset that has been checked and converted and waits to be written.
pub struct Prepared {
    name: String,
    kind: &'static str,
    ext: &'static str,
    bytes: Vec<u8>,
    width: Option<u32>,
    height: Option<u32>,
    ends: Option<Ends>,
    cyrillic: bool,
}

impl Prepared {
    /// The (name, has Cyrillic) of the fonts among these, for the import's notes.
    pub fn fonts(all: &[Prepared]) -> Vec<(String, bool)> {
        all.iter().filter(|p| p.kind == "font").map(|p| (p.name.clone(), p.cyrillic)).collect()
    }
}

/// The slow half of an import, with no database and no files: cleans and converts the inline assets. One that cannot be used is dropped from the theme with a
/// note, and so are the layers that used it. Runs before the write lock is taken.
pub fn prepare(theme: &mut Theme, notes: &mut Vec<Note>) -> Vec<Prepared> {
    let mut ready = vec![];
    let mut cyrillic: Vec<String> = vec![];
    let mut keep: Vec<(String, AssetSrc)> = vec![];
    for (name, src) in std::mem::take(&mut theme.assets) {
        let (kind, ext, bytes, width, height) = match &src {
            AssetSrc::Stored { .. } => {
                keep.push((name, src));
                continue;
            }
            AssetSrc::InlineSvg(text) => match clean_svg(text) {
                Ok((c, said)) => {
                    for s in said {
                        notes.push(Note { path: format!("assets.{name}"), level: Level::Changed, text: format!("\"{name}\": {s}") });
                    }
                    ("svg", "svg", c.into_bytes(), None, None)
                }
                Err(e) => {
                    note(notes, &name, format!("the drawing \"{name}\" was not used: {e}"));
                    continue;
                }
            },
            AssetSrc::InlineImage(raw) => match clean_image(raw) {
                Ok((b, w, h, said)) => {
                    for s in said {
                        notes.push(Note { path: format!("assets.{name}"), level: Level::Changed, text: format!("\"{name}\": {s}") });
                    }
                    ("image", "webp", b, Some(w), Some(h))
                }
                Err(e) => {
                    note(notes, &name, format!("the picture \"{name}\" was not used: {e}"));
                    continue;
                }
            },
            // a font file is kept as it is (its header is checked, nothing is converted)
            AssetSrc::InlineFont(raw) => match super::fonts::check(raw) {
                Ok(c) => {
                    if c.cyrillic {
                        cyrillic.push(name.clone());
                    }
                    ("font", c.ext, raw.clone(), None, None)
                }
                Err(e) => {
                    note(notes, &name, format!("the font \"{name}\" was not used: {e}"));
                    continue;
                }
            },
        };
        // only what a background shows is measured (the slow part, so it happens here, outside the write lock)
        let ends = theme.background_asset_names().contains(&name.as_str()).then(|| measure(kind, &bytes)).flatten();
        let cyrillic = cyrillic.contains(&name);
        ready.push(Prepared { name: name.clone(), kind, ext, bytes, width, height, ends, cyrillic });
        keep.push((name, src));
    }
    theme.assets = keep;
    theme.prune(notes);
    ready
}

/// The stored assets of a theme, read back from their files and ready to be written into another world as they are (TH-09).
pub fn reuse(db: &Connection, root: &Path, theme: &Theme) -> Result<Vec<Prepared>, String> {
    let gone = |name: &str| format!("The file of the asset \"{name}\" is gone, so the look cannot be copied.");
    let mut out = vec![];
    for (name, src) in &theme.assets {
        let AssetSrc::Stored { id, kind, url, ends, cyrillic } = src else { continue };
        let kind = match kind.as_str() {
            "svg" => "svg",
            "font" => "font",
            _ => "image",
        };
        let ext = ["svg", "png", "jpg", "webp", "gif", "avif", "woff2", "ttf", "otf"].into_iter().find(|e| url.ends_with(&format!(".{e}"))).ok_or_else(|| gone(name))?;
        // the address matched the stored-asset pattern when the row was read
        let bytes = url.strip_prefix("/uploads/").and_then(|rest| std::fs::read(root.join(rest)).ok()).ok_or_else(|| gone(name))?;
        let size = db.query_row("SELECT width, height FROM world_theme_assets WHERE id = ?1", [id], |r| Ok((r.get::<_, Option<u32>>(0)?, r.get::<_, Option<u32>>(1)?))).unwrap_or((None, None));
        out.push(Prepared { name: name.clone(), kind, ext, bytes, width: size.0, height: size.1, ends: *ends, cyrillic: *cyrillic });
    }
    Ok(out)
}

/// The quick half: writes the prepared assets and replaces them with stored references. `Err` when the world's quota is exceeded or a write fails: the caller
/// calls [`undo`] with the outcome in `Err`. Run inside the write transaction (the quota is counted here).
pub fn write(db: &Connection, root: &Path, world_id: i64, theme: &mut Theme, ready: Vec<Prepared>, now: i64) -> Result<Outcome, (String, Outcome)> {
    let _ = crate::startup::ensure_theme_tables(db);
    let mut out = Outcome::default();
    let dir = theme_dir(root, world_id);
    let mut used_bytes = world_bytes(db, world_id);
    for Prepared { name, kind, ext, bytes, width, height, ends, cyrillic } in ready {
        // an asset no layer uses was pruned
        let Some(slot) = theme.assets.iter().position(|(n, _)| *n == name) else { continue };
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
                    rusqlite::params![world_id, full, name, kind, ext, bytes.len() as i64, width, height, now],
                );
                if ins.is_err() {
                    return Err(("The theme's pictures could not be recorded.".into(), out));
                }
                let id = db.last_insert_rowid();
                out.rows.push(id);
                id
            }
        };
        // the measurement is kept on the row; a row made before TH-06 gets it on its first use as a background
        if let Some(e) = ends {
            let _ = db.execute("UPDATE world_theme_assets SET lum_lo = ?1, lum_hi = ?2, opaque = ?3 WHERE id = ?4", rusqlite::params![e.lo, e.hi, e.opaque, id]);
        }
        if kind == "font" {
            let _ = db.execute("UPDATE world_theme_assets SET font_family = ?1, has_cyrillic = ?2 WHERE id = ?3", rusqlite::params![super::fonts::family_of(id), cyrillic, id]);
        }
        theme.assets[slot].1 = AssetSrc::Stored { id, kind: kind.to_string(), url: format!("/uploads/themes/{world_id}/{short}.{ext}"), ends, cyrillic };
    }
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
    // TH-25: and what the editor may bring back with undo
    if let Ok(mut st) = db.prepare("SELECT shelf_json FROM world_theme_drafts WHERE world_id = ?1") {
        if let Ok(rows) = st.query_map([world_id], |r| r.get::<_, Option<String>>(0)) {
            for t in rows.flatten().flatten() {
                ids_in(&t, &mut keep);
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
        let (c, said) = clean_svg(GOOD).unwrap();
        assert!(said.is_empty());
        assert!(c.contains("<path") && c.contains("xmlns"));
    }

    #[test]
    fn everything_that_can_run_or_fetch_is_refused() {
        let cases = [
            wrap("<script>alert(1)</script>"),
            wrap("<foreignObject><div/></foreignObject>"),
            wrap("<use href='#a'/>"),
            wrap("<image href='http://x/y.png'/>"),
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

    /// A PNG whose header says `w` x `h` (nothing behind it: the size is judged before anything is decoded).
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        let crc = |b: &[u8]| !b.iter().fold(!0u32, |c, x| (0..8).fold(c ^ u32::from(*x), |c, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())));
        let chunk = |name: &[u8], data: &[u8]| {
            let body = [name, data].concat();
            [(data.len() as u32).to_be_bytes().to_vec(), body.clone(), crc(&body).to_be_bytes().to_vec()].concat()
        };
        let ihdr = [w.to_be_bytes().to_vec(), h.to_be_bytes().to_vec(), vec![8, 6, 0, 0, 0]].concat();
        [b"\x89PNG\r\n\x1a\n".to_vec(), chunk(b"IHDR", &ihdr), chunk(b"IDAT", &[0x78, 0x9c, 3, 0, 0, 0, 0, 1]), chunk(b"IEND", &[])].concat()
    }

    #[test]
    fn a_picture_with_too_many_pixels_is_refused_before_it_is_decoded() {
        for (w, h) in [(20_480, 20_480), (8_000, 5_001)] {
            assert_eq!(clean_image(&png_header(w, h)).unwrap_err(), "the picture has an unusable size", "{w}x{h}");
        }
        // within the limit it gets as far as decoding
        assert_eq!(clean_image(&png_header(8_000, 5_000)).unwrap_err(), "the picture is damaged");
    }

    #[test]
    fn a_drawing_too_large_once_cleaned_is_refused() {
        // within the limit as written, a little over it once rewritten (`<g/>` comes out as `<g />`)
        let open = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1'>";
        let groups = "<g/>".repeat(THEME_SVG_MAX_NODES - 2);
        let room = THEME_SVG_MAX_BYTES - open.len() - groups.len() - "<path d=''/></svg>".len() - 10;
        let d = format!("{open}{groups}<path d='M0 0{}'/></svg>", " ".repeat(room - 4));
        assert!(d.len() <= THEME_SVG_MAX_BYTES);
        assert!(clean_svg(&d).unwrap_err().contains("once cleaned"), "{:?}", clean_svg(&d).map(|o| o.0.len()));
    }

    #[test]
    fn a_picture_is_decoded_by_content_and_re_encoded_and_a_script_named_png_is_refused() {
        let mut png = vec![];
        let img = image::RgbaImage::from_fn(40, 20, |x, y| image::Rgba([x as u8 * 6, y as u8 * 12, 7, 200]));
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let (bytes, w, h, said) = clean_image(&png).unwrap();
        assert_eq!((w, h), (40, 20));
        assert!(said.is_empty());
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
        assert!(said[0].contains("smaller"));
    }
}
#[cfg(test)]
mod orientation_tests {
    use super::*;

    /// A JPEG with an EXIF orientation tag (little endian TIFF, one entry).
    fn jpeg_turned(w: u32, h: u32, orientation: u16) -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, _| image::Rgb([x as u8, 40, 90])));
        let mut jpg = vec![];
        img.write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        let mut tiff = b"II\x2a\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00".to_vec();
        tiff.extend(orientation.to_le_bytes());
        tiff.extend([0u8; 6]);
        let mut app1 = vec![0xff, 0xe1];
        app1.extend(((2 + 6 + tiff.len()) as u16).to_be_bytes());
        app1.extend(b"Exif\x00\x00");
        app1.extend(tiff);
        let mut out = jpg[..2].to_vec();
        out.extend(app1);
        out.extend(&jpg[2..]);
        out
    }

    #[test]
    fn a_sideways_phone_picture_is_turned_upright() {
        let (_, w, h, said) = clean_image(&jpeg_turned(40, 20, 6)).unwrap();
        assert_eq!((w, h), (20, 40), "orientation 6 turns a landscape upright");
        assert!(said.is_empty(), "{said:?}");
        assert_eq!(clean_image(&jpeg_turned(40, 20, 1)).map(|r| (r.1, r.2)).unwrap(), (40, 20));
    }

    #[test]
    fn a_large_gif_keeps_both_notes() {
        let mut gif = vec![];
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(THEME_IMAGE_MAX_SIDE + 40, 8)).write_to(&mut std::io::Cursor::new(&mut gif), image::ImageFormat::Gif).unwrap();
        let (_, w, _, said) = clean_image(&gif).unwrap();
        assert_eq!(w, THEME_IMAGE_MAX_SIDE);
        assert!(said.len() == 2 && said[0].contains("first frame") && said[1].contains("smaller"), "{said:?}");
    }
}
