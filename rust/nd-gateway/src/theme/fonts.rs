//! Fonts (TH-08). The families the presets name ship in `static/theme/fonts/` (WOFF2, their licences and `manifest.json`), so no page asks another site
//! for a font. A theme may also carry its own font file (`"type": "font"`); it is checked here and drawn under the family name `nd-theme-<asset id>`.

use super::limits::*;
use super::schema::{Level, Note};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::OnceLock;

#[derive(Deserialize)]
pub struct Face {
    pub file: String,
    pub weight: u32,
    pub style: String,
    pub script: String,
}

#[derive(Deserialize)]
pub struct Family {
    pub family: String,
    pub slug: String,
    pub category: String,
    pub licence: String,
    pub licence_file: String,
    pub scripts: Vec<String>,
    pub bytes: u64,
    /// For a family without Cyrillic letters: the family Russian text is drawn in.
    #[serde(default)]
    pub cyrillic_fallback: Option<String>,
    pub files: Vec<Face>,
}

#[derive(Deserialize)]
pub struct Manifest {
    pub ranges: BTreeMap<String, String>,
    /// A family that may not be shipped, and the shipped one used for it.
    pub substitutes: BTreeMap<String, String>,
    pub families: Vec<Family>,
}

/// The file the image serves as `static/theme/fonts/manifest.json`, compiled in (the Dockerfile copies it into the build stage).
pub fn manifest() -> &'static Manifest {
    static M: OnceLock<Manifest> = OnceLock::new();
    M.get_or_init(|| serde_json::from_str(include_str!("../../../../static/theme/fonts/manifest.json")).expect("static/theme/fonts/manifest.json"))
}

pub fn family(name: &str) -> Option<&'static Family> {
    let m = manifest();
    let wanted = m.substitutes.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map_or(name, |(_, v)| v.as_str());
    m.families.iter().find(|f| f.family.eq_ignore_ascii_case(wanted))
}

/// Families a computer is likely to have, and the CSS generic words: naming one is not worth a note.
const SYSTEM: [&str; 24] = [
    "serif", "sans-serif", "monospace", "cursive", "fantasy", "system-ui", "ui-serif", "ui-sans-serif", "ui-monospace", "inherit", "-apple-system", "blinkmacsystemfont",
    "georgia", "courier new", "courier", "times new roman", "times", "arial", "helvetica", "verdana", "tahoma", "trebuchet ms", "segoe ui", "consolas",
];

/// The names of a `font-family` list, without quotes.
pub fn names(stack: &str) -> Vec<String> {
    stack.split(',').map(|n| n.trim().trim_matches(['\'', '"']).trim().to_string()).filter(|n| !n.is_empty()).collect()
}

/// A font file a theme carries, as the stored row names it.
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeFont {
    pub name: String,
    pub id: i64,
    pub url: String,
    pub cyrillic: bool,
}

pub fn family_of(id: i64) -> String {
    format!("nd-theme-{id}")
}

/// The font files of a stored theme row.
pub fn theme_fonts(stored: &Map<String, Value>) -> Vec<ThemeFont> {
    let Some(assets) = stored.get("assets").and_then(Value::as_object) else { return vec![] };
    assets
        .iter()
        .filter(|(_, a)| a.get("type").and_then(Value::as_str) == Some("font"))
        .filter_map(|(name, a)| {
            let url = a.get("url").and_then(Value::as_str).filter(|u| super::schema::is_stored_url(u))?;
            Some(ThemeFont { name: name.clone(), id: a.get("id")?.as_i64()?, url: url.to_string(), cyrillic: a.get("cyrillic").and_then(Value::as_bool).unwrap_or(false) })
        })
        .collect()
}

/// The `font-family` list a page uses for the theme's: the theme's own files by their family name, substitutes replaced, and, when the first font that would
/// draw has no Cyrillic letters and nothing shipped after it has, a shipped family that does right behind it. The faces it needs are added to `used`.
fn stack(value: &str, own: &[ThemeFont], used: &mut Vec<String>) -> String {
    let list = names(value);
    let sans = list.iter().any(|n| n.eq_ignore_ascii_case("sans-serif"));
    let mut out: Vec<String> = vec![];
    // where the first drawable family without Cyrillic sits, and what stands in for it
    let mut gap: Option<(usize, String)> = None;
    let mut covered = false;
    for n in &list {
        let lower = n.to_ascii_lowercase();
        if let Some(f) = own.iter().find(|f| f.name == *n) {
            used.push(family_of(f.id));
            out.push(format!("'{}'", family_of(f.id)));
            covered |= f.cyrillic;
            if !f.cyrillic && gap.is_none() {
                gap = Some((out.len(), if sans { "Exo 2" } else { "EB Garamond" }.to_string()));
            }
        } else if let Some(f) = family(n) {
            used.push(f.family.clone());
            out.push(format!("'{}'", f.family));
            covered |= f.cyrillic_fallback.is_none();
            if let (Some(fb), None) = (&f.cyrillic_fallback, &gap) {
                gap = Some((out.len(), fb.clone()));
            }
        } else if SYSTEM.contains(&lower.as_str()) && !n.contains(' ') {
            out.push(n.clone());
        } else {
            out.push(format!("'{n}'"));
        }
    }
    if let Some((at, fallback)) = gap.filter(|_| !covered) {
        used.push(fallback.clone());
        out.insert(at, format!("'{fallback}'"));
    }
    out.join(", ")
}

/// The keys of a theme that name fonts.
pub const KEYS: [&str; 3] = ["font", "font_heading", "font_display"];

/// Rewrites the theme's font lists for a page and returns the `@font-face` rules they need (empty when no shipped or theme font is named). `stored` is the
/// row the theme's own files are read from.
pub fn apply(theme: &mut Map<String, Value>, stored: &Map<String, Value>) -> String {
    let own = theme_fonts(stored);
    let mut used = vec![];
    for key in KEYS {
        let Some(v) = theme.get(key).and_then(Value::as_str) else { continue };
        let new = stack(v, &own, &mut used);
        theme.insert(key.to_string(), Value::String(new));
    }
    faces(&used, &own)
}

/// The `@font-face` rules for the families in `used`.
pub fn faces(used: &[String], own: &[ThemeFont]) -> String {
    let m = manifest();
    let mut out = String::new();
    let mut done: Vec<&str> = vec![];
    for name in used {
        if done.contains(&name.as_str()) {
            continue;
        }
        done.push(name);
        if let Some(f) = own.iter().find(|f| family_of(f.id) == *name) {
            let format = match f.url.rsplit('.').next() {
                Some("woff2") => "woff2",
                Some("otf") => "opentype",
                _ => "truetype",
            };
            out.push_str(&format!("@font-face{{font-family:'{name}';src:url('{}') format('{format}');font-display:swap}}\n", f.url));
        } else if let Some(f) = family(name) {
            for face in &f.files {
                let range = m.ranges.get(&face.script).map(|r| format!(";unicode-range:{r}")).unwrap_or_default();
                out.push_str(&format!(
                    "@font-face{{font-family:'{}';font-style:{};font-weight:{};src:url('/static/theme/fonts/{}') format('woff2');font-display:swap{range}}}\n",
                    f.family, face.style, face.weight, face.file
                ));
            }
        }
    }
    out
}

/// What an import says about the fonts it names: one that is not here, and one that cannot write Russian. `own`: (asset name, has Cyrillic).
pub fn notes(flat: &Map<String, Value>, own: &[(String, bool)]) -> Vec<Note> {
    let mut out: Vec<Note> = vec![];
    for key in KEYS {
        let Some(first) = flat.get(key).and_then(Value::as_str).and_then(|v| names(v).into_iter().next()) else { continue };
        let own_font = own.iter().find(|(n, _)| *n == first);
        let shipped = family(&first);
        let text = if let Some((_, cyrillic)) = own_font {
            (!cyrillic).then(|| format!("the font \"{first}\" has no Cyrillic letters: Russian text in it is drawn in a font that has them"))
        } else if let Some(f) = shipped {
            f.cyrillic_fallback.as_ref().map(|fb| format!("{} has no Cyrillic letters: Russian text in it is drawn in {fb}", f.family))
        } else if SYSTEM.contains(&first.to_ascii_lowercase().as_str()) {
            None
        } else {
            Some(format!("\"{first}\" is not a font of this server: a computer that does not have it shows the next one in the list. Carry the font in `assets` to show it everywhere"))
        };
        if let Some(text) = text.filter(|t| !out.iter().any(|n| n.text == *t)) {
            out.push(Note { path: key.to_string(), level: Level::Info, text });
        }
    }
    out
}

/// The families a Google Fonts address asks for, for the note that replaces the address.
pub fn google_families(url: &str) -> Vec<String> {
    url.split(['?', '&'])
        .filter_map(|p| p.strip_prefix("family="))
        .map(|f| f.split(':').next().unwrap_or("").replace(['+'], " ").replace("%20", " "))
        .filter(|f| !f.is_empty() && f.len() <= 60 && f.chars().all(|c| c.is_ascii_alphanumeric() || c == ' ' || c == '-'))
        .collect()
}

/// A font file that passed the check.
#[derive(Debug)]
pub struct Checked {
    pub ext: &'static str,
    pub cyrillic: bool,
}

const MAX_TABLES: usize = 100;

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn has_cyrillic(cmap: &[u8]) -> Result<bool, String> {
    let table = ttf_parser::cmap::Table::parse(cmap).ok_or("its character table cannot be read")?;
    // the letters Russian text needs most
    Ok(['а', 'е', 'о', 'я', 'П'].iter().all(|c| table.subtables.into_iter().any(|s| s.is_unicode() && s.glyph_index(*c as u32).is_some_and(|g| g.0 != 0))))
}

/// Checks a TTF, OTF or WOFF2 file by its signature and header, and reads which letters it has. Nothing of the file is run or converted.
pub fn check(bytes: &[u8]) -> Result<Checked, String> {
    if bytes.len() > THEME_FONT_MAX_BYTES {
        return Err(format!("it is larger than {} KiB", THEME_FONT_MAX_BYTES / 1024));
    }
    match bytes.get(0..4) {
        Some(b"wOF2") => woff2(bytes),
        Some([0, 1, 0, 0]) | Some(b"true") => sfnt(bytes, "ttf"),
        Some(b"OTTO") => sfnt(bytes, "otf"),
        _ => Err("it is not a TTF, OTF or WOFF2 font".into()),
    }
}

fn sfnt(bytes: &[u8], ext: &'static str) -> Result<Checked, String> {
    let bad = || "its header is damaged".to_string();
    let count = usize::from(be16(bytes, 4).ok_or_else(bad)?);
    if count == 0 || count > MAX_TABLES || bytes.len() < 12 + count * 16 {
        return Err(bad());
    }
    let mut cmap = None;
    let mut head = false;
    for i in 0..count {
        let at = 12 + i * 16;
        let tag = bytes.get(at..at + 4).ok_or_else(bad)?;
        let (offset, len) = (be32(bytes, at + 8).ok_or_else(bad)? as usize, be32(bytes, at + 12).ok_or_else(bad)? as usize);
        let data = offset.checked_add(len).and_then(|end| bytes.get(offset..end)).ok_or_else(bad)?;
        match tag {
            b"cmap" => cmap = Some(data),
            b"head" => head = data.len() >= 54,
            _ => {}
        }
    }
    if !head {
        return Err(bad());
    }
    Ok(Checked { ext, cyrillic: has_cyrillic(cmap.ok_or("it has no character table")?)? })
}

/// The `UIntBase128` of a WOFF2 table directory.
fn base128(bytes: &[u8], at: &mut usize) -> Option<usize> {
    let mut v: u32 = 0;
    for i in 0..5 {
        let b = *bytes.get(*at)?;
        *at += 1;
        if (i == 0 && b == 0x80) || v & 0xFE00_0000 != 0 {
            return None;
        }
        v = (v << 7) | u32::from(b & 0x7F);
        if b & 0x80 == 0 {
            return Some(v as usize);
        }
    }
    None
}

/// The known table tags of the WOFF2 directory, by index.
const WOFF2_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm", b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC", b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty", b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

fn woff2(bytes: &[u8]) -> Result<Checked, String> {
    let bad = || "its header is damaged".to_string();
    let too_big = || format!("it unpacks to more than {} MiB", THEME_FONT_UNPACKED_MAX_BYTES / (1024 * 1024));
    let length = be32(bytes, 8).ok_or_else(bad)? as usize;
    let count = usize::from(be16(bytes, 12).ok_or_else(bad)?);
    let reserved = be16(bytes, 14).ok_or_else(bad)?;
    let total_sfnt = be32(bytes, 16).ok_or_else(bad)? as usize;
    let compressed = be32(bytes, 20).ok_or_else(bad)? as usize;
    let flavor = bytes.get(4..8).ok_or_else(bad)?;
    if length != bytes.len() || reserved != 0 || count == 0 || count > MAX_TABLES || flavor == b"ttcf" {
        return Err(bad());
    }
    if total_sfnt > THEME_FONT_UNPACKED_MAX_BYTES {
        return Err(too_big());
    }
    let mut at = 48;
    // where each table lies in the one unpacked stream
    let mut stream = 0usize;
    let mut cmap = None;
    for _ in 0..count {
        let flags = *bytes.get(at).ok_or_else(bad)?;
        at += 1;
        let tag: [u8; 4] = match usize::from(flags & 0x3F) {
            63 => {
                let t: [u8; 4] = bytes.get(at..at + 4).ok_or_else(bad)?.try_into().map_err(|_| bad())?;
                at += 4;
                t
            }
            i => *WOFF2_TAGS[i],
        };
        let version = flags >> 6;
        let original = base128(bytes, &mut at).ok_or_else(bad)?;
        let glyphs = &tag == b"glyf" || &tag == b"loca";
        // `glyf` and `loca` are transformed at version 0, every other table at any other version
        let transformed = if glyphs { version == 0 } else { version != 0 };
        let size = if transformed { base128(bytes, &mut at).ok_or_else(bad)? } else { original };
        if &tag == b"cmap" {
            if transformed {
                return Err(bad());
            }
            cmap = Some((stream, size));
        }
        stream = stream.checked_add(size).filter(|s| *s <= THEME_FONT_UNPACKED_MAX_BYTES).ok_or_else(too_big)?;
    }
    let packed = at.checked_add(compressed).and_then(|end| bytes.get(at..end)).ok_or_else(bad)?;
    let (from, len) = cmap.ok_or("it has no character table")?;
    // one byte more than the directory says, to catch a stream that lies
    let mut data = Vec::new();
    brotli::Decompressor::new(packed, 4096).take(stream as u64 + 1).read_to_end(&mut data).map_err(|_| "its packed data is damaged".to_string())?;
    if data.len() != stream {
        return Err("its packed data is not the size its header says".into());
    }
    let cmap = from.checked_add(len).and_then(|end| data.get(from..end)).ok_or_else(bad)?;
    Ok(Checked { ext: "woff2", cyrillic: has_cyrillic(cmap)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(name: &str) -> Vec<u8> {
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/theme/fonts").join(name)).unwrap()
    }

    #[test]
    fn every_preset_family_is_shipped_and_every_shipped_file_and_licence_exists() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../static/theme/fonts");
        let presets = nd_render::app::data().get("theme_presets_clean").unwrap().as_array().unwrap().clone();
        for p in &presets {
            for pair in p[1].as_array().unwrap() {
                let (k, v) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
                let wanted: Vec<String> = match k {
                    "google_fonts_url" => google_families(v),
                    "font" | "font_heading" | "font_display" => names(v).into_iter().filter(|n| !SYSTEM.contains(&n.to_ascii_lowercase().as_str())).collect(),
                    _ => continue,
                };
                for f in wanted {
                    assert!(family(&f).is_some(), "{f} of {} is neither shipped nor substituted", p[0]);
                }
            }
        }
        let mut total = 0;
        for f in &manifest().families {
            assert!(["OFL-1.1", "Apache-2.0"].contains(&f.licence.as_str()), "{}", f.family);
            let licence = std::fs::read_to_string(dir.join(&f.licence_file)).unwrap();
            assert!(licence.contains(if f.licence == "OFL-1.1" { "SIL OPEN FONT LICENSE" } else { "Apache License" }), "{}", f.family);
            let mut size = 0;
            for face in &f.files {
                size += std::fs::metadata(dir.join(&face.file)).unwrap_or_else(|_| panic!("{} is missing", face.file)).len();
                assert!(manifest().ranges.contains_key(&face.script));
            }
            assert_eq!(size, f.bytes, "{}", f.family);
            total += size;
            assert_eq!(f.cyrillic_fallback.is_some(), !f.scripts.iter().any(|s| s == "cyrillic"), "{}", f.family);
            if let Some(fb) = &f.cyrillic_fallback {
                assert!(family(fb).unwrap().scripts.iter().any(|s| s == "cyrillic"), "{fb}");
            }
        }
        assert!(total <= 8 * 1024 * 1024, "{total}");
    }

    #[test]
    fn a_shipped_woff2_is_read_and_its_letters_are_known() {
        let got = check(&file("eb-garamond-cyrillic-400-normal.woff2")).unwrap();
        assert_eq!((got.ext, got.cyrillic), ("woff2", true));
        let got = check(&file("cinzel-latin-700-normal.woff2")).unwrap();
        assert!(!got.cyrillic, "Cinzel has Latin only");
    }

    /// A TTF made by hand: `head` and a `cmap` of format 4 that maps the given letters to glyph 1.
    pub fn ttf(letters: &str) -> Vec<u8> {
        let mut chars: Vec<u16> = letters.chars().map(|c| c as u16).collect();
        chars.sort_unstable();
        chars.push(0xFFFF);
        let n = chars.len() as u16;
        let mut sub: Vec<u8> = vec![];
        let put = |v: &mut Vec<u8>, x: u16| v.extend(x.to_be_bytes());
        for x in [4u16, 16 + 8 * n, 0, n * 2, 0, 0, 0] {
            put(&mut sub, x);
        }
        chars.iter().for_each(|c| put(&mut sub, *c));
        put(&mut sub, 0);
        chars.iter().for_each(|c| put(&mut sub, *c));
        chars.iter().for_each(|c| put(&mut sub, 1u16.wrapping_sub(*c)));
        chars.iter().for_each(|_| put(&mut sub, 0));
        let mut cmap = vec![0, 0, 0, 1, 0, 3, 0, 1, 0, 0, 0, 12];
        cmap.extend(sub);
        let head = vec![0u8; 54];
        let mut out = vec![0, 1, 0, 0, 0, 2, 0, 32, 0, 1, 0, 0];
        let mut offset = 12 + 2 * 16;
        for (tag, t) in [(b"cmap", &cmap), (b"head", &head)] {
            out.extend(tag);
            out.extend(0u32.to_be_bytes());
            out.extend((offset as u32).to_be_bytes());
            out.extend((t.len() as u32).to_be_bytes());
            offset += t.len();
        }
        out.extend(cmap);
        out.extend(head);
        out
    }

    /// A WOFF2 whose directory says `declared` bytes of `cmap` and whose stream holds `data`.
    fn woff2_of(data: &[u8], declared: usize) -> Vec<u8> {
        let mut packed = vec![];
        {
            let mut w = brotli::CompressorWriter::new(&mut packed, 4096, 5, 22);
            std::io::Write::write_all(&mut w, data).unwrap();
        }
        let mut dir = vec![0u8]; // cmap, untransformed
        let mut digits = vec![(declared & 0x7F) as u8];
        let mut v = declared >> 7;
        while v > 0 {
            digits.push((v & 0x7F) as u8 | 0x80);
            v >>= 7;
        }
        digits.reverse();
        dir.extend(digits);
        let mut out = b"wOF2\x00\x01\x00\x00".to_vec();
        let length = 48 + dir.len() + packed.len();
        out.extend((length as u32).to_be_bytes());
        out.extend([0, 1, 0, 0]);
        out.extend(1000u32.to_be_bytes());
        out.extend((packed.len() as u32).to_be_bytes());
        out.resize(48, 0);
        out.extend(dir);
        out.extend(packed);
        out
    }

    #[test]
    fn bad_signatures_lengths_and_a_bomb_are_refused() {
        let cyr = ttf("аеояП");
        assert!(check(&cyr).unwrap().cyrillic);
        assert!(!check(&ttf("abc")).unwrap().cyrillic);
        for bad in [&b"<script>alert(1)</script>"[..], b"wOFF\x00\x01\x00\x00", b"ttcf\x00\x01\x00\x00", b"", b"wOF2"] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
        // a table that reaches past the end, too many tables, a truncated file
        let mut long = cyr.clone();
        long[12 + 12..12 + 16].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(check(&long).is_err());
        let mut many = cyr.clone();
        many[4..6].copy_from_slice(&5000u16.to_be_bytes());
        assert!(check(&many).is_err());
        assert!(check(&cyr[..40]).is_err());
        let mut short = file("cinzel-latin-700-normal.woff2");
        short.truncate(short.len() - 10);
        assert!(check(&short).is_err(), "the length in the header no longer fits");
        assert!(check(&vec![0, 1, 0, 0].into_iter().chain(std::iter::repeat_n(0, THEME_FONT_MAX_BYTES)).collect::<Vec<u8>>()).unwrap_err().contains("KiB"));
        // 40 MiB of zeros in a few KiB, declared as 100 bytes: unpacking stops at what the directory says
        let zeros = vec![0u8; 40 * 1024 * 1024];
        let bomb = woff2_of(&zeros, 100);
        assert!(bomb.len() < 64 * 1024, "{}", bomb.len());
        assert!(check(&bomb).unwrap_err().contains("size"), "{:?}", check(&bomb));
        assert!(check(&woff2_of(&zeros, zeros.len())).unwrap_err().contains("MiB"), "a declared size over the cap is refused before unpacking");
    }

    #[test]
    fn a_stack_gets_a_cyrillic_family_right_after_the_one_without() {
        let mut t = json!({"font": "'Cinzel Decorative', 'Cinzel', serif", "font_heading": "'Cinzel', Georgia, serif", "font_display": "'Cormorant', serif"}).as_object().unwrap().clone();
        let css = apply(&mut t, &Map::new());
        assert_eq!(t["font"], "'Cinzel Decorative', 'EB Garamond', 'Cinzel', serif");
        assert_eq!(t["font_heading"], "'Cinzel', 'EB Garamond', Georgia, serif");
        assert_eq!(t["font_display"], "'Cormorant', serif", "it has Cyrillic itself");
        assert!(css.contains("font-family:'Cinzel';font-style:normal;font-weight:700;src:url('/static/theme/fonts/cinzel-latin-700-normal.woff2')") && css.contains("font-display:swap;unicode-range:U+"), "{css}");
        assert!(css.contains("eb-garamond-cyrillic-400-normal.woff2"));
        assert!(!css.contains("googleapis") && !css.contains("cormorant-garamond"), "only the families in use");
        let mut t = json!({"font": "Georgia, serif"}).as_object().unwrap().clone();
        assert_eq!(apply(&mut t, &Map::new()), "");
        assert_eq!(t["font"], "Georgia, serif");
    }

    #[test]
    fn a_theme_font_is_drawn_under_its_own_family_name() {
        let stored = json!({"assets": {"myhand": {"id": 7, "type": "font", "url": "/uploads/themes/1/0123456789abcdef0123456789abcdef.woff2", "cyrillic": false}}}).as_object().unwrap().clone();
        let mut t = json!({"font_display": "myhand, cursive"}).as_object().unwrap().clone();
        let css = apply(&mut t, &stored);
        assert_eq!(t["font_display"], "'nd-theme-7', 'EB Garamond', cursive");
        assert!(css.starts_with("@font-face{font-family:'nd-theme-7';src:url('/uploads/themes/1/0123456789abcdef0123456789abcdef.woff2') format('woff2');font-display:swap}"), "{css}");
    }

    #[test]
    fn the_names_in_a_google_address_are_read() {
        assert_eq!(google_families("https://fonts.googleapis.com/css2?family=Cinzel:wght@500;700&family=EB+Garamond:ital@0;1&display=swap"), ["Cinzel", "EB Garamond"]);
        assert!(google_families("https://fonts.googleapis.com/css2?family=<x>").is_empty());
    }
}
