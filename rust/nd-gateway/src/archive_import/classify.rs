//! Sorting the files of an archive into classes (docs/IMPORT_PLAN.md 2.6): what each file *is* (by what it holds first, then by its name), what this
//! version can do with it, and the plain reason when it cannot.
//!
//! Classes: `prose` (md/txt/html/docx/odt/rtf/pdf for the AI), `structured` (notes with frontmatter, tables, JSON arrays: read without a model in a later
//! version), `ndexport` (an nd-world export), `image`, `audio`, `video`, `map`, `archive` (an archive inside the upload), `ignored` (junk), `unsupported`.

/// What a file turned out to be.
#[derive(Debug, Clone, PartialEq)]
pub struct Classified {
    pub class: &'static str,
    /// the short format word: "md", "pdf", "png", "csv", ...
    pub format: String,
    /// why it is ignored / unsupported (or a note on the class), in plain words
    pub reason: String,
    /// markdown only: the note has frontmatter / holds a `[[wiki link]]` (used for the "folder of linked notes" rule)
    pub frontmatter: bool,
    pub wikilink: bool,
}

fn c(class: &'static str, format: &str, reason: &str) -> Classified {
    Classified { class, format: format.to_string(), reason: reason.to_string(), frontmatter: false, wikilink: false }
}

const OLE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

pub fn ext_of(name: &str) -> String {
    let base = name.rsplit('/').next().unwrap_or(name);
    match base.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

/// Junk and program data that is skipped without asking: macOS and Windows litter, Obsidian / git / editor folders, Office and LibreOffice temp files.
pub fn is_junk(path: &str) -> bool {
    let comps: Vec<&str> = path.split('/').collect();
    let base = comps.last().copied().unwrap_or("");
    if comps[..comps.len().saturating_sub(1)].iter().any(|d| matches!(*d, "__MACOSX" | ".obsidian" | ".trash" | ".git" | "node_modules")) {
        return true;
    }
    let low = base.to_lowercase();
    matches!(low.as_str(), ".ds_store" | "thumbs.db" | "desktop.ini")
        || base.starts_with("~$")
        || base.starts_with("._")
        || (base.starts_with(".~lock.") && base.ends_with('#'))
        || low.ends_with(".tmp")
}

/// The text of the head when it is plain text (valid UTF-8 apart from a cut character at the end, no NUL bytes).
fn head_text(head: &[u8]) -> Option<&str> {
    if head.contains(&0) {
        return None;
    }
    match std::str::from_utf8(head) {
        Ok(s) => Some(s),
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&head[..e.valid_up_to()]).ok(),
        Err(_) => None,
    }
}

fn strip_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

/// `---` first line and a closing `---` / `...` line later (inside the head).
fn has_frontmatter(text: &str) -> bool {
    let t = strip_bom(text);
    let mut lines = t.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return false;
    }
    lines.any(|l| matches!(l.trim_end(), "---" | "..."))
}

fn csv_header(head: &[u8]) -> Option<Vec<String>> {
    let text = match std::str::from_utf8(head) {
        Ok(t) => t.to_string(),
        Err(_) => encoding_rs::WINDOWS_1251.decode_without_bom_handling(head).0.into_owned(),
    };
    let first = strip_bom(&text).lines().next()?.to_string();
    let delim = [',', ';', '\t'].into_iter().max_by_key(|d| first.matches(*d).count()).unwrap_or(',');
    Some(first.split(delim).map(|c| c.trim().trim_matches('"').trim().to_lowercase()).collect())
}

fn has_name_column(cols: &[String]) -> bool {
    cols.iter().any(|c| matches!(c.as_str(), "name" | "title" | "название" | "имя"))
}

/// A JSON file: nd-world export, entity arrays, other import kinds the Import page reads, or nothing nd-world knows.
fn classify_json(head: &[u8], size: u64) -> Classified {
    let whole = head.len() as u64 >= size;
    if whole {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(head) {
            if v.get("app").and_then(|a| a.as_str()) == Some("nd-world") && v.get("format").and_then(|a| a.as_str()) == Some("nd-export") {
                return c("ndexport", "json", "");
            }
            if v.get("entities").is_some_and(|e| e.is_array()) && (v.get("world").is_some() || v.get("name").is_some() || v.as_object().is_some_and(|o| o.len() <= 3)) {
                return c("ndexport", "json", "");
            }
            let kinds = nd_perm::sections::effective_kinds(None).unwrap_or_default();
            if let Some(k) = crate::importer::detect_kind(&v, &kinds).and_then(|m| m.get("kind").and_then(|k| k.as_str()).map(String::from)) {
                return if k == "entity_single" || k == "entity_bulk" {
                    c("ndexport", "json", "")
                } else {
                    c("unsupported", "json", &format!("This is a {} file: import it on the Import page, not from an archive", k.replace('_', " ")))
                };
            }
            if v.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|x| x.get("name").is_some())) {
                return c("structured", "json", "");
            }
            return c("unsupported", "json", "nd-world does not recognise what this JSON file holds");
        }
        return c("unsupported", "json", "This JSON file is not valid JSON");
    }
    // too big to parse from the head: look at how it starts
    let t = head_text(head).unwrap_or("").trim_start();
    if t.starts_with('{') && t.contains("\"entities\"") {
        return c("ndexport", "json", "");
    }
    if t.starts_with('[') && t.contains("\"name\"") {
        return c("structured", "json", "");
    }
    c("unsupported", "json", "nd-world does not recognise what this JSON file holds")
}

/// Classify one file. `head` is the first bytes of the file (empty when they were not read: then only the name decides).
pub fn classify(path: &str, head: &[u8], size: u64) -> Classified {
    if is_junk(path) {
        return c("ignored", &ext_of(path), "Junk or program data (skipped without asking)");
    }
    let ext = ext_of(path);
    let ole = head.len() >= 8 && head[..8] == OLE;
    if ole || matches!(ext.as_str(), "doc" | "dot" | "xls" | "ppt") {
        let (what, save) = match ext.as_str() {
            "xls" => ("an old Excel file (.xls)", "save it as CSV"),
            "ppt" => ("an old PowerPoint file (.ppt)", "save it as PDF"),
            _ => ("an old binary Word file (.doc)", "save it as .docx or PDF"),
        };
        return c("unsupported", if ole && ext.is_empty() { "ole" } else { &ext }, &format!("This is {what}, which cannot be read here without a converter: open it and {save}, then upload that"));
    }
    if size == 0 {
        return c("unsupported", &ext, "The file is empty");
    }
    // what it holds first
    if head.len() >= 5 && head[..5] == *b"%PDF-" || head.windows(5).take(1024).any(|w| w == b"%PDF-") {
        return c("prose", "pdf", "");
    }
    if head.starts_with(b"{\\rtf") {
        return c("prose", "rtf", "");
    }
    if !head.is_empty() {
        if let Ok(f) = image::guess_format(head) {
            return c("image", &format!("{f:?}").to_lowercase(), "");
        }
    }
    let zip_magic = head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06");
    let sevenz_magic = head.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]);
    let rar_magic = head.starts_with(b"Rar!\x1a\x07");
    if zip_magic || sevenz_magic || rar_magic || matches!(ext.as_str(), "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz") {
        match ext.as_str() {
            "docx" => return c("prose", "docx", ""),
            "odt" => return c("prose", "odt", ""),
            "xlsx" | "ods" | "xlsm" => return c("unsupported", &ext, "This is a spreadsheet: save it as CSV and upload that"),
            "pptx" | "odp" => return c("unsupported", &ext, "This is a presentation: save it as PDF and upload that"),
            "epub" | "jar" | "apk" => return c("unsupported", &ext, &format!("nd-world cannot read .{ext} files")),
            _ => {}
        }
        if rar_magic || matches!(ext.as_str(), "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz") {
            return c("unsupported", &ext, "An archive of this kind cannot be opened in this version: repack it as .zip or .7z");
        }
        if zip_magic && !matches!(ext.as_str(), "zip" | "") {
            // a zip under another name that is not Word / OpenDocument (checked above)
            return c("unsupported", &ext, &format!("nd-world cannot read .{ext} files"));
        }
        return c("archive", if sevenz_magic || ext == "7z" { "7z" } else { "zip" }, "");
    }
    match ext.as_str() {
        "docx" => c("prose", "docx", ""),
        "odt" => c("prose", "odt", ""),
        "pdf" => c("prose", "pdf", ""),
        "rtf" => c("prose", "rtf", ""),
        "html" | "htm" | "xhtml" => c("prose", "html", ""),
        "txt" | "text" => c("prose", "txt", ""),
        "md" | "markdown" | "mdown" => {
            let text = head_text(head).unwrap_or("");
            let mut r = c("prose", "md", "");
            r.frontmatter = has_frontmatter(text);
            r.wikilink = text.contains("[[");
            if r.frontmatter {
                r.class = "structured";
            }
            r
        }
        "csv" | "tsv" => match csv_header(head) {
            Some(cols) if has_name_column(&cols) => c("structured", &ext, ""),
            Some(_) => c("unsupported", &ext, "This table has no name column (name, title, название or имя), so it cannot become entities"),
            None => c("unsupported", &ext, "This table is empty"),
        },
        "json" => classify_json(head, size),
        "yaml" | "yml" => c("unsupported", &ext, "There is no YAML reader in this version"),
        "dd2vtt" | "uvtt" => c("map", &ext, ""),
        "mp3" | "ogg" | "opus" | "wav" | "flac" | "m4a" | "aac" => c("audio", &ext, ""),
        "mp4" | "webm" | "mov" | "mkv" => c("video", &ext, ""),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "bmp" | "tif" | "tiff" => {
            // named like a picture but not one (or the head was not read)
            if head.is_empty() { c("image", &ext, "") } else { c("unsupported", &ext, "This file is named like a picture but is not one") }
        }
        "" => match head_text(head) {
            Some(t) if !t.trim().is_empty() => c("prose", "txt", ""),
            _ => c("unsupported", "", "nd-world cannot tell what this file is (no extension)"),
        },
        other => c("unsupported", other, &format!("nd-world cannot read .{other} files")),
    }
}

/// After the first pass: notes in a folder tree that holds at least three notes with `[[links]]` are structured too (a vault without frontmatter).
/// `files` is (path, classified) in place; the tree is the first folder of the path ("" for files at the root).
pub fn promote_linked_notes(files: &mut [(String, Classified)]) {
    use std::collections::HashMap;
    let top = |p: &str| p.split_once('/').map(|(a, _)| a.to_string()).unwrap_or_default();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (p, k) in files.iter() {
        if k.format == "md" && k.wikilink {
            *counts.entry(top(p)).or_default() += 1;
        }
    }
    for (p, k) in files.iter_mut() {
        if k.class == "prose" && k.format == "md" && counts.get(&top(p)).copied().unwrap_or(0) >= 3 {
            k.class = "structured";
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn junk_is_ignored() {
        for p in ["__MACOSX/x", "__MACOSX/Мира/._Мира.md", ".obsidian/app.json", "vault/.obsidian/plugins/x/main.js", "~$Doc.docx", "a/.DS_Store", "Thumbs.db", "desktop.ini", "a/._notes.md", "work.tmp", ".~lock.notes.odt#", ".git/config", "node_modules/x/readme.md", ".trash/old.md"] {
            assert_eq!(classify(p, b"anything", 8).class, "ignored", "{p}");
        }
        assert_eq!(classify("notes/obsidian.md", b"# x", 3).class, "prose");
        assert_eq!(classify("a/tmp.md", b"# x", 3).class, "prose");
    }

    #[test]
    fn frontmatter_notes_are_structured() {
        let k = classify("npc/Mira.md", b"---\ntitle: Mira\ntags: [npc]\n---\nCaptain.", 40);
        assert_eq!((k.class, k.format.as_str(), k.frontmatter), ("structured", "md", true));
        let k = classify("\u{feff}x.md", "\u{feff}---\r\ntitle: A\r\n---\r\ntext".as_bytes(), 30);
        assert!(k.frontmatter);
        // a thematic break in the middle is not frontmatter
        let k = classify("a.md", b"# Title\n\n---\n\ntext\n---\n", 24);
        assert_eq!((k.class, k.frontmatter), ("prose", false));
        // a lone opening --- with no close
        assert_eq!(classify("a.md", b"---\nno close here\n", 18).class, "prose");
        let k = classify("a.md", b"A link to [[Mira]] here", 23);
        assert!(k.wikilink && k.class == "prose");
    }

    #[test]
    fn a_folder_of_linked_notes_is_structured() {
        let mk = |p: &str, link: bool| (p.to_string(), classify(p, if link { b"see [[B]]" } else { b"plain" }, 9));
        let mut v = vec![mk("vault/a.md", true), mk("vault/b.md", true), mk("vault/c.md", true), mk("vault/d.md", false), mk("other/e.md", true), mk("root.md", false)];
        promote_linked_notes(&mut v);
        assert!(v[..4].iter().all(|(_, k)| k.class == "structured"), "the three linked notes and their neighbour");
        assert_eq!(v[4].1.class, "prose", "one linked note is not a vault");
        assert_eq!(v[5].1.class, "prose");
    }

    #[test]
    fn csv_with_a_name_column_is_structured_and_without_is_unsupported() {
        assert_eq!(classify("b.csv", b"name,hp,ac\nGoblin,7,15\n", 25).class, "structured");
        assert_eq!(classify("b.csv", "Название;Тип;ПЗ\nГоблин;враг;7\n".as_bytes(), 40).class, "structured");
        assert_eq!(classify("b.tsv", "имя\tтип\nМира\tNPC\n".as_bytes(), 30).class, "structured");
        let k = classify("b.csv", b"id,hp\n1,7\n", 11);
        assert_eq!(k.class, "unsupported");
        assert!(k.reason.contains("no name column"), "{}", k.reason);
        // CP1251 bytes (Excel on a Russian system)
        let (cp, _, _) = encoding_rs::WINDOWS_1251.encode("Название;Тип\nГоблин;враг\n");
        assert_eq!(classify("b.csv", &cp, 30).class, "structured");
    }

    #[test]
    fn json_shapes() {
        // the importer's own reading of entity arrays comes first
        assert_eq!(classify("e.json", br#"[{"name":"Goblin","kind":"creature"}]"#, 36).class, "ndexport");
        assert_eq!(classify("w.json", br#"{"world":{"name":"W"},"entities":[]}"#, 38).class, "ndexport");
        let k = classify("m.json", br##"{"rules_md":"# Rules"}"##, 22);
        assert_eq!(k.class, "unsupported");
        assert!(k.reason.contains("world rules"), "{}", k.reason);
        assert_eq!(classify("x.json", br#"{"hello":1}"#, 11).class, "unsupported");
        assert_eq!(classify("bad.json", b"{not json", 9).class, "unsupported");
        // too big to parse from the head
        assert_eq!(classify("big.json", br#"{"world":{"name":"W"},"entities":[{"name":"A"#, 9_000_000).class, "ndexport");
    }

    #[test]
    fn an_nd_export_manifest_marks_ndexport() {
        let k = classify("manifest.json", br#"{"app":"nd-world","format":"nd-export","format_version":1,"export_id":"ab"}"#, 70);
        assert_eq!(k.class, "ndexport");
    }

    #[test]
    fn legacy_doc_by_signature_is_unsupported_with_the_save_as_reason() {
        let mut ole = OLE.to_vec();
        ole.extend(vec![0u8; 100]);
        let k = classify("sheet.doc", &ole, 108);
        assert_eq!(k.class, "unsupported");
        assert!(k.reason.contains("save it as .docx or PDF"), "{}", k.reason);
        // by signature whatever the name says
        assert_eq!(classify("disguised.txt", &ole, 108).class, "unsupported");
        assert!(classify("old.xls", &ole, 108).reason.contains("save it as CSV"));
        assert!(classify("old.ppt", &ole, 108).reason.contains("PDF"));
        // by name when the head was not read
        assert_eq!(classify("old.doc", &[], 5000).class, "unsupported");
        assert!(classify("t.xlsx", b"PK\x03\x04", 100).reason.contains("save it as CSV"));
    }

    #[test]
    fn images_by_magic_not_by_name() {
        let k = classify("notes/x.txt", PNG, 400);
        assert_eq!((k.class, k.format.as_str()), ("image", "png"));
        assert_eq!(classify("pic.jpg", b"\xff\xd8\xff\xe0\0\x10JFIF", 400).class, "image");
        // named like a picture, holding text
        assert_eq!(classify("fake.png", b"just words here", 15).class, "unsupported");
        // head unknown: the name decides
        assert_eq!(classify("pic.webp", &[], 400).class, "image");
    }

    #[test]
    fn prose_media_maps_and_nested_archives() {
        assert_eq!(classify("a.txt", b"Mira", 4).class, "prose");
        assert_eq!(classify("a.docx", b"PK\x03\x04", 4000).class, "prose");
        assert_eq!(classify("a.odt", b"PK\x03\x04", 4000).class, "prose");
        assert_eq!(classify("a.pdf", b"%PDF-1.5\n", 4000).class, "prose");
        assert_eq!(classify("scan.txt", b"%PDF-1.4 renamed", 4000).format, "pdf");
        assert_eq!(classify("a.rtf", b"{\\rtf1 hi", 20).class, "prose");
        assert_eq!(classify("page.html", b"<h1>x</h1>", 10).class, "prose");
        assert_eq!(classify("song.mp3", b"ID3", 9000).class, "audio");
        assert_eq!(classify("clip.webm", b"\x1a\x45\xdf\xa3", 9000).class, "video");
        assert_eq!(classify("battle.dd2vtt", b"{}", 2).class, "map");
        assert_eq!(classify("inner.zip", b"PK\x03\x04", 900).class, "archive");
        assert_eq!(classify("inner.7z", &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C], 900).class, "archive");
        assert_eq!(classify("inner.rar", b"Rar!\x1a\x07\x00", 900).class, "unsupported");
        assert_eq!(classify("data.yaml", b"a: 1", 4).class, "unsupported");
        let k = classify("model.xyz", b"\x01\x02", 2);
        assert_eq!((k.class, k.reason.as_str()), ("unsupported", "nd-world cannot read .xyz files"));
        assert_eq!(classify("README", b"Some text without an extension", 30).class, "prose");
        assert_eq!(classify("blob", b"\0\0\x01\x02", 4).class, "unsupported");
        assert_eq!(classify("empty.md", b"", 0).class, "unsupported");
    }
}
