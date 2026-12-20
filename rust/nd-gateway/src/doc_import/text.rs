//! Text out of an uploaded document, kept in pieces that remember where they came from (docs/DOCUMENT_IMPORT.md).
//!
//! Formats: Markdown / plain text, HTML, Word `.docx`, OpenDocument `.odt`, RTF and PDF (its text layer). Everything is read in Rust from crates the
//! app already has (zip, roxmltree, lopdf, regex); nothing is converted by an outside program. A legacy binary `.doc` (an OLE container) cannot be read
//! without a converter, so it is recognised by its signature and refused with a plain message; a PDF with no text layer (a scan) is refused too — there
//! is no OCR here. Each piece is a [`Segment`]: its text (Markdown-ish, headings as `#`), the page it starts on when the format has pages, and the
//! heading path it sits under, which is what the prompt and the review list quote as the source.
//!
//! The reader never trusts the file: sizes are capped before and while reading, a zip entry is read through a `take`, PDF pages are read under a time
//! budget, and the original bytes are not kept by this module.

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::time::{Duration, Instant};

/// Largest file taken (bigger: refused with 413 before it is read)
pub const MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
/// Files one import may hold
pub const MAX_FILES: usize = 10;
/// Pages read of one PDF (the rest is left out, with a note)
pub const MAX_PAGES: usize = 400;
/// Characters kept of one document (the rest is left out, with a note)
pub const MAX_DOC_CHARS: usize = 600_000;
/// Characters of all the documents of one import together
pub const MAX_JOB_CHARS: usize = 1_200_000;
/// Time PDF reading may take before it stops and keeps what it has
const PDF_BUDGET: Duration = Duration::from_secs(60);
/// A PDF whose pages hold fewer characters than this on average has no usable text layer
const SCANNED_AVG_CHARS: usize = 25;

/// One piece of a document.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Segment {
    pub text: String,
    /// the page the piece starts on (None: the format has no pages)
    pub page: Option<u32>,
    /// the page it ends on
    pub page_end: Option<u32>,
    /// the headings above it, outermost first
    pub path: Vec<String>,
    /// the heading level of the piece's own first line (0: it starts with plain text)
    pub level: u8,
}

/// What reading a file gave.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Extracted {
    pub format: String,
    pub segments: Vec<Segment>,
    pub pages: u32,
    pub chars: usize,
    /// what the GM should know: cut short, pages left out, ...
    pub notes: Vec<String>,
    pub truncated: bool,
}

/// Why a file cannot be used. `status` is the HTTP status the upload answers with.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

fn refuse(status: u16, code: &'static str, message: impl Into<String>) -> Refusal {
    Refusal { status, code, message: message.into() }
}

/// A file name that is safe to show and to keep: no folders, no control characters or direction overrides, at most 120 characters.
pub fn safe_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let s: String = base.chars().filter(|c| !c.is_control() && !"<>:\"|?*\u{202e}\u{202d}\u{200e}\u{200f}".contains(*c)).collect();
    let s = s.trim().trim_start_matches('.').trim().to_string();
    let s: String = s.chars().take(120).collect();
    if s.is_empty() { "document".into() } else { s }
}

fn ext_of(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => ext.to_lowercase(),
        _ => String::new(),
    }
}

/// The OLE compound-file signature (legacy `.doc`, `.xls`, `.ppt`).
const OLE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// The kind of a file by what it holds first, then by its name.
fn sniff(name: &str, bytes: &[u8]) -> Result<&'static str, Refusal> {
    let ext = ext_of(name);
    if bytes.len() >= 8 && bytes[..8] == OLE {
        return Err(refuse(
            422,
            "legacy_doc",
            format!("“{name}” is an old binary Word file (.doc). It cannot be read here without a converter: open it in Word or LibreOffice and save it as .docx or PDF, then upload that."),
        ));
    }
    if bytes.iter().take(1024).collect::<Vec<_>>().windows(5).any(|w| w.iter().map(|b| **b).eq(*b"%PDF-")) {
        return Ok("pdf");
    }
    if bytes.starts_with(b"PK\x03\x04") {
        let Ok(mut z) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else {
            return Err(refuse(422, "unreadable", format!("“{name}” looks like a zip file but could not be opened (damaged?)")));
        };
        if z.by_name("word/document.xml").is_ok() {
            return Ok("docx");
        }
        if z.by_name("content.xml").is_ok() {
            return Ok("odt");
        }
        return Err(refuse(415, "unsupported", format!("“{name}” is a zip file that is not a Word (.docx) or OpenDocument (.odt) document")));
    }
    if bytes.starts_with(b"{\\rtf") {
        return Ok("rtf");
    }
    match ext.as_str() {
        "md" | "markdown" | "mdown" => Ok("md"),
        "txt" | "text" => Ok("txt"),
        "html" | "htm" | "xhtml" => Ok("html"),
        "doc" | "dot" => Err(refuse(
            422,
            "legacy_doc",
            format!("“{name}” is an old Word file (.doc) whose content is not a modern document. It cannot be read here: save it as .docx or PDF and upload that."),
        )),
        "pdf" | "docx" | "odt" | "rtf" => Err(refuse(422, "unreadable", format!("“{name}” is not a valid .{ext} file (damaged, or not what its name says)"))),
        _ => Err(refuse(415, "unsupported", format!("“{name}” has a format this import does not read (use .md, .txt, .docx, .pdf, .rtf, .odt or .html)"))),
    }
}

/// Read one file. `Err` carries the plain message shown to the GM.
pub fn extract(name: &str, bytes: &[u8]) -> Result<Extracted, Refusal> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(refuse(413, "too_big", format!("“{name}” is {} MB; the limit is {} MB per file", bytes.len().div_ceil(1024 * 1024), MAX_FILE_BYTES / 1024 / 1024)));
    }
    if bytes.is_empty() {
        return Err(refuse(422, "empty", format!("“{name}” is empty")));
    }
    let kind = sniff(name, bytes)?;
    let mut out = match kind {
        "pdf" => read_pdf(name, bytes)?,
        "docx" => read_docx(name, bytes)?,
        "odt" => read_odt(name, bytes)?,
        "rtf" => from_blocks(kind, rtf_blocks(&decode(bytes)), vec![]),
        "html" => from_blocks(kind, html_blocks(&decode(bytes)), vec![]),
        _ => {
            let utf16 = bytes.len() >= 2 && (bytes[..2] == [0xFF, 0xFE] || bytes[..2] == [0xFE, 0xFF]);
            if !utf16 && bytes.iter().take(8192).any(|b| *b == 0) {
                return Err(refuse(422, "binary", format!("“{name}” does not look like a text file (it contains binary data)")));
            }
            from_blocks(kind, text_blocks(&decode(bytes), kind == "md"), vec![])
        }
    };
    let total: usize = out.segments.iter().map(|s| s.text.chars().count()).sum();
    if out.segments.is_empty() || total == 0 {
        return Err(refuse(422, "empty", format!("There is no text in “{name}”")));
    }
    if total > MAX_DOC_CHARS {
        cap_chars(&mut out.segments, MAX_DOC_CHARS);
        out.truncated = true;
        out.notes.push(format!("The document is longer than {MAX_DOC_CHARS} characters: only the first {MAX_DOC_CHARS} were read, the rest is left out."));
    }
    out.chars = out.segments.iter().map(|s| s.text.chars().count()).sum();
    Ok(out)
}

fn cap_chars(segments: &mut Vec<Segment>, max: usize) {
    let mut left = max;
    let mut keep = 0;
    for s in segments.iter_mut() {
        let n = s.text.chars().count();
        if left == 0 {
            break;
        }
        if n > left {
            s.text = s.text.chars().take(left).collect();
            left = 0;
        } else {
            left -= n;
        }
        keep += 1;
    }
    segments.truncate(keep);
}

// ── blocks: lines of text with a heading level and a page ───────────────────────────────────────────────────────────

/// One line-ish piece before it is cut into segments.
#[derive(Debug, Clone)]
pub(crate) enum Block {
    Heading(u8, String),
    Text(String),
    /// the following blocks are on this page
    Page(u32),
    /// a picture the paragraph holds: how the file is named inside the document (`word/media/image1.png` once resolved), for `pictures`
    Picture(String),
}

fn from_blocks(format: &str, blocks: Vec<Block>, notes: Vec<String>) -> Extracted {
    let has_pages = blocks.iter().any(|b| matches!(b, Block::Page(_)));
    let mut segs: Vec<Segment> = Vec::new();
    let mut path: Vec<(u8, String)> = Vec::new();
    let mut page: Option<u32> = if has_pages { Some(1) } else { None };
    let mut cur: Option<Segment> = None;
    let mut pages = 0u32;
    let flush = |cur: &mut Option<Segment>, segs: &mut Vec<Segment>| {
        if let Some(mut s) = cur.take() {
            s.text = s.text.trim_end().to_string();
            if !s.text.trim().is_empty() {
                segs.push(s);
            }
        }
    };
    let fresh = |page: Option<u32>, path: &Vec<(u8, String)>, level: u8| Segment { text: String::new(), page, page_end: page, path: path.iter().map(|p| p.1.clone()).collect(), level };
    for b in blocks {
        match b {
            Block::Heading(level, title) => {
                flush(&mut cur, &mut segs);
                while path.last().is_some_and(|p| p.0 >= level) {
                    path.pop();
                }
                path.push((level, title.clone()));
                let mut s = fresh(page, &path, level);
                s.text = format!("{} {}\n", "#".repeat(level as usize), title);
                cur = Some(s);
            }
            Block::Page(n) => {
                // a new page starts a new piece (under the same headings), so every piece knows its page
                if page != Some(n) && cur.as_ref().is_some_and(|s| !s.text.trim().is_empty()) {
                    flush(&mut cur, &mut segs);
                }
                page = Some(n);
                pages = pages.max(n);
                if let Some(s) = cur.as_mut() {
                    s.page = page;
                    s.page_end = page;
                }
            }
            Block::Picture(_) => {}
            Block::Text(t) => {
                let s = cur.get_or_insert_with(|| fresh(page, &path, 0));
                s.text.push_str(&t);
                s.text.push('\n');
                s.page_end = page;
            }
        }
    }
    flush(&mut cur, &mut segs);
    Extracted { format: format.to_string(), segments: segs, pages: if has_pages { pages.max(1) } else { 0 }, chars: 0, notes, truncated: false }
}

/// UTF-8 (a byte order mark dropped, bad bytes replaced); UTF-16 with a byte order mark is read as that.
fn decode(bytes: &[u8]) -> String {
    if bytes.len() >= 2 && (bytes[..2] == [0xFF, 0xFE] || bytes[..2] == [0xFE, 0xFF]) {
        let le = bytes[0] == 0xFF;
        let units: Vec<u16> = bytes[2..].chunks_exact(2).map(|p| if le { u16::from_le_bytes([p[0], p[1]]) } else { u16::from_be_bytes([p[0], p[1]]) }).collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)).into_owned()
}

fn tidy_line(l: &str) -> String {
    l.replace('\u{0}', "").trim_end().to_string()
}

/// Markdown / plain text: `#` headings (and Setext `===` / `---` underlines) are headings; fenced code is left alone; blank runs are folded.
fn text_blocks(text: &str, markdown: bool) -> Vec<Block> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut blank = 0;
    let mut fenced = false;
    let mut i = 0;
    while i < lines.len() {
        let l = tidy_line(lines[i]);
        let t = l.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fenced = !fenced;
        }
        if !fenced && markdown || !fenced && t.starts_with('#') {
            // ATX heading
            let hashes = t.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&hashes) && t.chars().nth(hashes).is_some_and(|c| c == ' ' || c == '\t') && l.len() - t.len() < 4 {
                let title = t[hashes..].trim().trim_end_matches('#').trim().to_string();
                if !title.is_empty() {
                    out.push(Block::Heading(hashes as u8, title));
                    blank = 0;
                    i += 1;
                    continue;
                }
            }
            // Setext heading: a line followed by === or ---
            if markdown && !t.is_empty() && i + 1 < lines.len() {
                let nxt = lines[i + 1].trim();
                if nxt.len() >= 3 && (nxt.chars().all(|c| c == '=') || nxt.chars().all(|c| c == '-')) && !t.starts_with(['-', '*', '>', '|']) {
                    out.push(Block::Heading(if nxt.starts_with('=') { 1 } else { 2 }, t.to_string()));
                    blank = 0;
                    i += 2;
                    continue;
                }
            }
        }
        if l.trim().is_empty() {
            blank += 1;
            if blank <= 1 {
                out.push(Block::Text(String::new()));
            }
        } else {
            blank = 0;
            out.push(Block::Text(l));
        }
        i += 1;
    }
    out
}

fn re_cache(cell: &'static std::sync::OnceLock<regex::Regex>, pat: &str) -> &'static regex::Regex {
    cell.get_or_init(|| regex::Regex::new(pat).expect("doc_import regex"))
}

/// HTML: `<h1>`..`<h6>` become headings; the rest is read the way the project files read HTML.
fn html_blocks(html: &str) -> Vec<Block> {
    static H: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let r = re_cache(&H, r"(?is)<h([1-6])\b[^>]*>(.*?)</h[1-6]\s*>");
    let marked = r.replace_all(html, |c: &regex::Captures| {
        let inner = crate::project_files::html_to_text(&c[2]).split_whitespace().collect::<Vec<_>>().join(" ");
        format!("\n{} {}\n", "#".repeat(c[1].parse::<usize>().unwrap_or(1)), inner)
    });
    text_blocks(&crate::project_files::html_to_text(&marked), true)
}

// ── PDF ────────────────────────────────────────────────────────────────────────────────────────────────────────────

fn read_pdf(name: &str, bytes: &[u8]) -> Result<Extracted, Refusal> {
    let doc = lopdf::Document::load_mem(bytes).map_err(|_| refuse(422, "unreadable", format!("“{name}” could not be read as a PDF (damaged?)")))?;
    if doc.is_encrypted() {
        return Err(refuse(422, "encrypted", format!("“{name}” is a protected (encrypted) PDF; save an unprotected copy and upload that")));
    }
    let numbers: Vec<u32> = doc.get_pages().keys().copied().collect();
    let total_pages = numbers.len();
    if total_pages == 0 {
        return Err(refuse(422, "empty", format!("“{name}” has no pages")));
    }
    let started = Instant::now();
    let mut blocks: Vec<Block> = Vec::new();
    let mut notes = Vec::new();
    let mut read_pages = 0usize;
    let mut chars = 0usize;
    for (i, n) in numbers.iter().take(MAX_PAGES).enumerate() {
        if started.elapsed() > PDF_BUDGET {
            notes.push(format!("Reading stopped after page {i} of {total_pages} because it was taking too long; the rest is left out."));
            break;
        }
        let page_text = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| doc.extract_text(&[*n]).unwrap_or_default())).unwrap_or_default();
        read_pages += 1;
        blocks.push(Block::Page(i as u32 + 1));
        for line in page_text.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
            let l = tidy_line(line);
            chars += l.chars().filter(|c| !c.is_whitespace()).count();
            blocks.push(Block::Text(l));
        }
    }
    if total_pages > MAX_PAGES && read_pages == MAX_PAGES {
        notes.push(format!("The PDF has {total_pages} pages; only the first {MAX_PAGES} were read."));
    }
    if chars < 40 || chars / read_pages.max(1) < SCANNED_AVG_CHARS {
        return Err(refuse(
            422,
            "scanned",
            format!("“{name}” has almost no text layer (it looks like a scan of paper pages). This version has no OCR: use a PDF with real text, or run the scan through an OCR tool first."),
        ));
    }
    // a line that ends a sentence-less run belongs with the next one: join soft-wrapped lines into paragraphs
    let mut out = from_blocks("pdf", join_wrapped(blocks), notes);
    out.pages = total_pages.min(MAX_PAGES) as u32;
    Ok(out)
}

/// PDF text comes line by line as the page laid it out; a line that does not end a sentence and is followed by a lowercase line is one paragraph.
fn join_wrapped(blocks: Vec<Block>) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    for b in blocks {
        match b {
            Block::Text(t) => {
                if let Some(Block::Text(prev)) = out.last_mut() {
                    let starts_lower = t.chars().next().is_some_and(|c| c.is_lowercase());
                    let prev_open = !prev.is_empty() && !prev.ends_with(['.', '!', '?', ':', ';', '"', '”', ')']);
                    if !t.is_empty() && !prev.is_empty() && (starts_lower || (prev_open && prev.chars().count() > 50)) {
                        prev.push(' ');
                        prev.push_str(t.trim_start());
                        continue;
                    }
                }
                out.push(Block::Text(t));
            }
            other => out.push(other),
        }
    }
    out
}

// ── docx ───────────────────────────────────────────────────────────────────────────────────────────────────────────

fn zip_text(z: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>, name: &str) -> Option<String> {
    let mut xml = String::new();
    z.by_name(name).ok()?.take(40 * 1024 * 1024).read_to_string(&mut xml).ok()?;
    Some(xml)
}

fn w_attr<'a>(n: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

fn heading_level_of(style_id: &str, style_name: &str) -> Option<u8> {
    let n = style_name.to_lowercase().replace(' ', "");
    let id = style_id.to_lowercase().replace(' ', "");
    if n == "title" || id == "title" {
        return Some(1);
    }
    for cand in [&n, &id] {
        if let Some(rest) = cand.strip_prefix("heading") {
            if let Ok(l) = rest.parse::<u8>() {
                if (1..=9).contains(&l) {
                    return Some(l.min(6));
                }
            }
        }
    }
    None
}

/// The blocks of a Word file, with the relationship ids of its pictures (`Block::Picture("rId5")`).
fn docx_blocks(z: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>) -> Option<Vec<Block>> {
    let xml = zip_text(z, "word/document.xml")?;
    let styles_xml = zip_text(z, "word/styles.xml").unwrap_or_default();
    let mut style_names: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    if let Ok(sd) = roxmltree::Document::parse(&styles_xml) {
        for s in sd.descendants().filter(|n| n.has_tag_name("style")) {
            if let (Some(id), Some(nm)) = (w_attr(s, "styleId"), s.children().find(|c| c.has_tag_name("name")).and_then(|c| w_attr(c, "val"))) {
                style_names.insert(id.to_string(), nm.to_string());
            }
        }
    }
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let body = doc.descendants().find(|n| n.has_tag_name("body"))?;
    let mut blocks: Vec<Block> = Vec::new();
    let mut page = 1u32;
    let mut saw_break = false;
    for node in body.children().filter(|n| n.is_element()) {
        match node.tag_name().name() {
            "p" => docx_paragraph(node, &style_names, &mut blocks, &mut page, &mut saw_break),
            "tbl" => docx_table(node, &style_names, &mut blocks, &mut page, &mut saw_break),
            _ => {}
        }
    }
    if saw_break {
        blocks.insert(0, Block::Page(1));
    }
    Some(blocks)
}

fn read_docx(name: &str, bytes: &[u8]) -> Result<Extracted, Refusal> {
    let bad = || refuse(422, "unreadable", format!("“{name}” could not be read as a Word document (damaged?)"));
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| bad())?;
    let blocks = docx_blocks(&mut z).ok_or_else(bad)?;
    Ok(from_blocks("docx", blocks, vec![]))
}

fn docx_runs(p: roxmltree::Node, page: &mut u32, saw_break: &mut bool, blocks: &mut Vec<Block>) -> String {
    let mut s = String::new();
    for n in p.descendants() {
        match n.tag_name().name() {
            "t" => s.push_str(n.text().unwrap_or("")),
            "tab" if n.parent().is_some_and(|p| p.has_tag_name("r")) => s.push('\t'),
            "br" | "cr" => {
                if w_attr(n, "type") == Some("page") {
                    *page += 1;
                    *saw_break = true;
                    blocks.push(Block::Page(*page));
                } else {
                    s.push('\n');
                }
            }
            "lastRenderedPageBreak" => {
                *page += 1;
                *saw_break = true;
                blocks.push(Block::Page(*page));
            }
            _ => {}
        }
    }
    s
}

fn docx_paragraph(p: roxmltree::Node, styles: &std::collections::HashMap<String, String>, blocks: &mut Vec<Block>, page: &mut u32, saw_break: &mut bool) {
    let ppr = p.children().find(|c| c.has_tag_name("pPr"));
    let style_id = ppr.and_then(|n| n.children().find(|c| c.has_tag_name("pStyle"))).and_then(|n| w_attr(n, "val")).unwrap_or("");
    let style_name = styles.get(style_id).map(String::as_str).unwrap_or("");
    let outline = ppr.and_then(|n| n.children().find(|c| c.has_tag_name("outlineLvl"))).and_then(|n| w_attr(n, "val")).and_then(|v| v.parse::<u8>().ok()).filter(|l| *l < 9);
    let level = heading_level_of(style_id, style_name).or(outline.map(|l| l + 1));
    let num = ppr.and_then(|n| n.children().find(|c| c.has_tag_name("numPr")));
    let mut pre: Vec<Block> = Vec::new();
    let text = docx_runs(p, page, saw_break, &mut pre);
    // a page break inside the paragraph moves the page for what follows (the text itself stays with the paragraph's start)
    let t = text.trim().to_string();
    // the pictures of this paragraph sit under the heading above it (or this very heading)
    let pics: Vec<Block> = p.descendants().filter(|n| n.tag_name().name() == "blip").filter_map(|n| n.attributes().find(|a| a.name() == "embed").map(|a| Block::Picture(a.value().to_string()))).collect();
    if t.is_empty() {
        blocks.extend(pre);
        blocks.extend(pics);
        blocks.push(Block::Text(String::new()));
        return;
    }
    if let Some(l) = level {
        blocks.push(Block::Heading(l.min(6), t.replace('\n', " ")));
    } else if let Some(n) = num {
        let depth = n.children().find(|c| c.has_tag_name("ilvl")).and_then(|c| w_attr(c, "val")).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(6);
        let ordered = style_name.to_lowercase().contains("number");
        blocks.push(Block::Text(format!("{}{} {}", "  ".repeat(depth), if ordered { "1." } else { "-" }, t.replace('\n', " "))));
    } else if style_name.to_lowercase().contains("list") {
        blocks.push(Block::Text(format!("- {}", t.replace('\n', " "))));
    } else {
        blocks.push(Block::Text(t));
    }
    blocks.extend(pics);
    blocks.extend(pre);
}

fn docx_table(tbl: roxmltree::Node, styles: &std::collections::HashMap<String, String>, blocks: &mut Vec<Block>, page: &mut u32, saw_break: &mut bool) {
    let mut first = true;
    blocks.push(Block::Text(String::new()));
    for tr in tbl.children().filter(|c| c.has_tag_name("tr")) {
        let cells: Vec<String> = tr
            .children()
            .filter(|c| c.has_tag_name("tc"))
            .map(|tc| {
                let mut parts = Vec::new();
                for p in tc.children().filter(|c| c.has_tag_name("p")) {
                    let mut tmp: Vec<Block> = Vec::new();
                    let _ = styles;
                    let t = docx_runs(p, page, saw_break, &mut tmp);
                    if !t.trim().is_empty() {
                        parts.push(t.trim().replace('\n', " ").replace('|', "\\|"));
                    }
                }
                parts.join(" ")
            })
            .collect();
        if cells.iter().all(|c| c.is_empty()) {
            continue;
        }
        blocks.push(Block::Text(format!("| {} |", cells.join(" | "))));
        if first {
            blocks.push(Block::Text(format!("|{}|", vec![" --- "; cells.len().max(1)].join("|"))));
            first = false;
        }
    }
    blocks.push(Block::Text(String::new()));
}

// ── odt ────────────────────────────────────────────────────────────────────────────────────────────────────────────

fn odt_text(n: roxmltree::Node) -> String {
    let mut s = String::new();
    for c in n.children() {
        if c.is_text() {
            s.push_str(c.text().unwrap_or(""));
        } else if c.is_element() {
            match c.tag_name().name() {
                "s" => s.push(' '),
                "tab" => s.push('\t'),
                "line-break" => s.push('\n'),
                _ => s.push_str(&odt_text(c)),
            }
        }
    }
    s
}

fn odt_walk(n: roxmltree::Node, blocks: &mut Vec<Block>, depth: usize) {
    for c in n.children().filter(|c| c.is_element()) {
        match c.tag_name().name() {
            "h" => {
                let l = c.attributes().find(|a| a.name() == "outline-level").and_then(|a| a.value().parse::<u8>().ok()).unwrap_or(1).clamp(1, 6);
                let t = odt_text(c).trim().replace('\n', " ");
                if !t.is_empty() {
                    blocks.push(Block::Heading(l, t));
                }
                for img in c.descendants().filter(|n| n.tag_name().name() == "image") {
                    if let Some(h) = img.attributes().find(|a| a.name() == "href") {
                        blocks.push(Block::Picture(h.value().to_string()));
                    }
                }
            }
            "p" => {
                for img in c.descendants().filter(|n| n.tag_name().name() == "image") {
                    if let Some(h) = img.attributes().find(|a| a.name() == "href") {
                        blocks.push(Block::Picture(h.value().to_string()));
                    }
                }
                let t = odt_text(c).trim().to_string();
                let in_list = depth > 0;
                if t.is_empty() {
                    blocks.push(Block::Text(String::new()));
                } else if in_list {
                    blocks.push(Block::Text(format!("{}- {}", "  ".repeat(depth - 1), t.replace('\n', " "))));
                } else {
                    blocks.push(Block::Text(t));
                }
            }
            "list" | "list-item" => odt_walk(c, blocks, if c.tag_name().name() == "list" { depth + 1 } else { depth }),
            "table" => {
                let mut first = true;
                for row in c.descendants().filter(|r| r.has_tag_name("table-row")) {
                    let cells: Vec<String> = row.children().filter(|x| x.has_tag_name("table-cell")).map(|x| odt_text(x).trim().replace('\n', " ").replace('|', "\\|")).collect();
                    if cells.iter().all(|x| x.is_empty()) {
                        continue;
                    }
                    blocks.push(Block::Text(format!("| {} |", cells.join(" | "))));
                    if first {
                        blocks.push(Block::Text(format!("|{}|", vec![" --- "; cells.len().max(1)].join("|"))));
                        first = false;
                    }
                }
            }
            _ => odt_walk(c, blocks, depth),
        }
    }
}

fn odt_blocks(z: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>) -> Option<Vec<Block>> {
    let xml = zip_text(z, "content.xml")?;
    let doc = roxmltree::Document::parse(&xml).ok()?;
    let body = doc.descendants().find(|n| n.has_tag_name("text") && n.parent().is_some_and(|p| p.has_tag_name("body")))?;
    let mut blocks = Vec::new();
    odt_walk(body, &mut blocks, 0);
    Some(blocks)
}

fn read_odt(name: &str, bytes: &[u8]) -> Result<Extracted, Refusal> {
    let bad = || refuse(422, "unreadable", format!("“{name}” could not be read as an OpenDocument text file (damaged?)"));
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|_| bad())?;
    let blocks = odt_blocks(&mut z).ok_or_else(bad)?;
    Ok(from_blocks("odt", blocks, vec![]))
}

// ── pictures inside a document (IM-25) ──────────────────────────────────────────────────────────────────────────────

/// Pictures kept of one document (the rest are counted).
pub const MAX_PICTURES: usize = 50;
/// Bytes of one embedded picture.
pub const MAX_PICTURE_BYTES: usize = 20 * 1024 * 1024;

/// A picture found inside a Word or OpenDocument file, with the headings it sits under (outermost first; empty = before the first heading).
#[derive(Debug, Clone, PartialEq)]
pub struct Embedded {
    pub path: Vec<String>,
    /// the file name inside the document (`image1.png`)
    pub name: String,
    pub ext: String,
    pub bytes: Vec<u8>,
}

/// What `pictures` found: the ones kept, and how many were left out and why.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pictures {
    pub kept: Vec<Embedded>,
    /// past the cap of `MAX_PICTURES`
    pub over_cap: usize,
    /// larger than `MAX_PICTURE_BYTES`, not a picture (no image magic) or not readable
    pub unusable: usize,
}

/// The extension of a picture by its first bytes (`None`: not a picture the Media tab keeps).
pub fn image_ext(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn rel_targets(z: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let Some(xml) = zip_text(z, "word/_rels/document.xml.rels") else { return out };
    let Ok(doc) = roxmltree::Document::parse(&xml) else { return out };
    for r in doc.descendants().filter(|n| n.has_tag_name("Relationship")) {
        let (Some(id), Some(target)) = (r.attribute("Id"), r.attribute("Target")) else { continue };
        if r.attribute("TargetMode") == Some("External") {
            continue;
        }
        let full = if let Some(t) = target.strip_prefix('/') { t.to_string() } else { format!("word/{target}") };
        // `word/../x` is `x`; a path that climbs out of the archive is dropped
        let mut parts: Vec<&str> = vec![];
        let mut ok = true;
        for p in full.split('/') {
            match p {
                "" | "." => {}
                ".." => ok &= parts.pop().is_some(),
                x => parts.push(x),
            }
        }
        if ok {
            out.insert(id.to_string(), parts.join("/"));
        }
    }
    out
}

/// The pictures embedded in a .docx or .odt, each with the headings above it: at most `MAX_PICTURES` of at most `MAX_PICTURE_BYTES`, with image magic
/// (png, jpg, gif, webp). Anything else (or any other format) gives nothing. Never fails: a picture that cannot be read is counted.
pub fn pictures(name: &str, bytes: &[u8]) -> Pictures {
    let mut out = Pictures::default();
    let Ok(kind) = sniff(name, bytes) else { return out };
    if kind != "docx" && kind != "odt" {
        return out;
    }
    let Ok(mut z) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) else { return out };
    let (blocks, rels) = if kind == "docx" {
        let Some(b) = docx_blocks(&mut z) else { return out };
        (b, rel_targets(&mut z))
    } else {
        let Some(b) = odt_blocks(&mut z) else { return out };
        (b, std::collections::HashMap::new())
    };
    let mut path: Vec<(u8, String)> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for b in blocks {
        match b {
            Block::Heading(level, title) => {
                while path.last().is_some_and(|p| p.0 >= level) {
                    path.pop();
                }
                path.push((level, title));
            }
            Block::Picture(r) => {
                let member = if kind == "docx" { rels.get(&r).cloned() } else { Some(r.trim_start_matches("./").to_string()) };
                let Some(member) = member else {
                    out.unusable += 1;
                    continue;
                };
                // the same picture used twice under the same headings is kept once
                let key = format!("{member}|{}", path.iter().map(|p| p.1.as_str()).collect::<Vec<_>>().join(" > "));
                if !seen.insert(key) {
                    continue;
                }
                if out.kept.len() >= MAX_PICTURES {
                    out.over_cap += 1;
                    continue;
                }
                let Ok(f) = z.by_name(&member) else {
                    out.unusable += 1;
                    continue;
                };
                if f.size() as usize > MAX_PICTURE_BYTES {
                    out.unusable += 1;
                    continue;
                }
                let mut data = Vec::new();
                if f.take(MAX_PICTURE_BYTES as u64 + 1).read_to_end(&mut data).is_err() || data.len() > MAX_PICTURE_BYTES {
                    out.unusable += 1;
                    continue;
                }
                let Some(ext) = image_ext(&data) else {
                    out.unusable += 1;
                    continue;
                };
                let file = member.rsplit('/').next().unwrap_or("picture").to_string();
                out.kept.push(Embedded { path: path.iter().map(|p| p.1.clone()).collect(), name: file, ext: ext.to_string(), bytes: data });
            }
            _ => {}
        }
    }
    out
}

// ── rtf ────────────────────────────────────────────────────────────────────────────────────────────────────────────

/// RTF: control words dropped (`\par` is a paragraph end, `\tab` a tab, `\'hh` and `\uN` characters kept), groups that hold fonts, styles, pictures or
/// other destinations skipped. Headings are not recognised.
fn rtf_blocks(src: &str) -> Vec<Block> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    // (skipping this group?, unicode skip count)
    let mut stack: Vec<bool> = Vec::new();
    let mut skip = false;
    let mut uc_skip = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '{' => {
                stack.push(skip);
                i += 1;
                // a destination group: {\*\...} or a known non-text group
                if chars.get(i) == Some(&'\\') {
                    let mut j = i + 1;
                    let mut word = String::new();
                    if chars.get(j) == Some(&'*') {
                        skip = true;
                    } else {
                        while j < chars.len() && chars[j].is_ascii_alphabetic() {
                            word.push(chars[j]);
                            j += 1;
                        }
                        if matches!(word.as_str(), "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header" | "footer" | "footnote" | "object" | "themedata" | "colorschememapping" | "latentstyles" | "datastore" | "listtable" | "listoverridetable" | "rsidtbl" | "generator") {
                            skip = true;
                        }
                    }
                }
            }
            '}' => {
                skip = stack.pop().unwrap_or(false);
                i += 1;
            }
            '\\' => {
                i += 1;
                let Some(&n) = chars.get(i) else { break };
                if n.is_ascii_alphabetic() {
                    let mut word = String::new();
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        word.push(chars[i]);
                        i += 1;
                    }
                    let mut param = String::new();
                    if chars.get(i) == Some(&'-') {
                        param.push('-');
                        i += 1;
                    }
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        param.push(chars[i]);
                        i += 1;
                    }
                    if chars.get(i) == Some(&' ') {
                        i += 1;
                    }
                    if skip {
                        continue;
                    }
                    match word.as_str() {
                        "par" | "line" | "sect" | "page" => out.push('\n'),
                        "tab" => out.push('\t'),
                        "emdash" => out.push('—'),
                        "endash" => out.push('–'),
                        "lquote" => out.push('‘'),
                        "rquote" => out.push('’'),
                        "ldblquote" => out.push('“'),
                        "rdblquote" => out.push('”'),
                        "bullet" => out.push('•'),
                        "uc" => uc_skip = param.parse().unwrap_or(1),
                        "u" => {
                            if let Ok(mut v) = param.parse::<i32>() {
                                if v < 0 {
                                    v += 65536;
                                }
                                if let Some(ch) = char::from_u32(v as u32) {
                                    out.push(ch);
                                }
                                // the fallback character(s) that follow are not text
                                let mut k = uc_skip.max(1);
                                while k > 0 && i < chars.len() {
                                    if chars[i] == '\\' && chars.get(i + 1) == Some(&'\'') {
                                        i += 4;
                                    } else if chars[i] != '\\' && chars[i] != '{' && chars[i] != '}' {
                                        i += 1;
                                    } else {
                                        break;
                                    }
                                    k -= 1;
                                }
                            }
                        }
                        _ => {}
                    }
                } else if n == '\'' {
                    let hex: String = chars.iter().skip(i + 1).take(2).collect();
                    i += 3;
                    if !skip {
                        if let Ok(b) = u8::from_str_radix(&hex, 16) {
                            // Windows-1252 for the printable range; a byte above 0x7F is read as Latin-1, which is right for most Western text
                            out.push(b as char);
                        }
                    }
                } else {
                    i += 1;
                    if !skip && matches!(n, '\\' | '{' | '}') {
                        out.push(n);
                    }
                    if !skip && n == '~' {
                        out.push(' ');
                    }
                }
            }
            '\r' | '\n' => i += 1,
            _ => {
                if !skip {
                    out.push(c);
                }
                i += 1;
            }
        }
    }
    text_blocks(&out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_headings_make_segments_with_paths() {
        let e = extract("notes.md", b"# Harbor\nIntro line.\n\n## Docks\nCranes and gulls.\n\n### Pier 9\nWhere the ferry ends.\n\n## Market\nFish.\n").unwrap();
        assert_eq!(e.format, "md");
        let paths: Vec<String> = e.segments.iter().map(|s| s.path.join(" > ")).collect();
        assert_eq!(paths, ["Harbor", "Harbor > Docks", "Harbor > Docks > Pier 9", "Harbor > Market"]);
        assert!(e.segments[0].text.starts_with("# Harbor\nIntro line."));
        assert_eq!(e.segments[2].level, 3);
        assert!(e.segments.iter().all(|s| s.page.is_none()));
    }

    #[test]
    fn the_names_of_files_are_made_safe() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\x\\Notes.docx"), "Notes.docx");
        assert_eq!(safe_name("..hidden.md"), "hidden.md");
        assert_eq!(safe_name("a\u{0}b\u{202e}c.txt"), "abc.txt");
        assert_eq!(safe_name(""), "document");
        assert_eq!(safe_name(&"x".repeat(400)).chars().count(), 120);
    }

    #[test]
    fn a_legacy_doc_is_recognised_by_its_signature() {
        let mut b = OLE.to_vec();
        b.extend(vec![0u8; 600]);
        let e = extract("old.doc", &b).unwrap_err();
        assert_eq!((e.status, e.code), (422, "legacy_doc"));
        assert!(e.message.contains("save it as .docx or PDF"), "{}", e.message);
        // also when it is called .txt
        assert_eq!(extract("sneaky.txt", &b).unwrap_err().code, "legacy_doc");
    }

    #[test]
    fn rtf_is_read_without_its_markup() {
        let rtf = br"{\rtf1\ansi{\fonttbl{\f0 Arial;}}\f0\fs24 Captain Mira\par Her ship is the \'e9clair \u8212? bold.\par}";
        let e = extract("a.rtf", rtf).unwrap();
        let t = &e.segments[0].text;
        assert!(t.contains("Captain Mira\nHer ship is the éclair — bold."), "{t}");
        assert!(!t.contains("Arial") && !t.contains("fonttbl"), "{t}");
    }

    #[test]
    fn html_headings_become_segments() {
        let e = extract("page.html", b"<html><body><h1>Guild</h1><p>Thieves.</p><h2>Boss</h2><p>Old Ket.</p></body></html>").unwrap();
        assert_eq!(e.segments.len(), 2);
        assert_eq!(e.segments[1].path, ["Guild", "Boss"]);
    }

    #[test]
    fn what_is_not_a_document_is_refused_with_a_reason() {
        assert_eq!(extract("pic.png", b"\x89PNG\r\n").unwrap_err().status, 415);
        assert_eq!(extract("blob.txt", b"ab\0cd").unwrap_err().code, "binary");
        assert_eq!(extract("empty.txt", b" \n\n ").unwrap_err().code, "empty");
        assert_eq!(extract("x.docx", b"not a zip").unwrap_err().code, "unreadable");
        assert_eq!(extract("x.pdf", b"not a pdf").unwrap_err().code, "unreadable");
        let big = vec![b'a'; MAX_FILE_BYTES + 1];
        assert_eq!(extract("big.txt", &big).unwrap_err().status, 413);
    }

    #[test]
    fn a_very_long_text_is_cut_with_a_note() {
        let big = "word ".repeat(MAX_DOC_CHARS / 4);
        let e = extract("big.txt", big.as_bytes()).unwrap();
        assert!(e.truncated && e.chars == MAX_DOC_CHARS && e.notes[0].contains("only the first"), "{:?}", e.notes);
    }
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use std::io::Write;

    fn png(shade: u8) -> Vec<u8> {
        // a minimal PNG header is all the magic check needs
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        v.extend_from_slice(&[0, 0, 0, shade]);
        v
    }

    fn docx(n: usize, extra: Option<(&str, Vec<u8>)>) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut z = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let o = zip::write::SimpleFileOptions::default();
            let mut xml = String::from("<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\"><w:body><w:p><w:pPr><w:pStyle w:val=\"Heading1\"/></w:pPr><w:r><w:t>Gallery</w:t></w:r></w:p>");
            let mut rels = String::from("<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
            for i in 0..n {
                xml.push_str(&format!("<w:p><w:r><w:drawing><a:blip r:embed=\"r{i}\"/></w:drawing></w:r></w:p>"));
                rels.push_str(&format!("<Relationship Id=\"r{i}\" Type=\"image\" Target=\"media/p{i}.png\"/>"));
            }
            if let Some((name, _)) = &extra {
                xml.push_str(&format!("<w:p><w:r><w:drawing><a:blip r:embed=\"rx\"/></w:drawing></w:r></w:p>"));
                rels.push_str(&format!("<Relationship Id=\"rx\" Type=\"image\" Target=\"media/{name}\"/>"));
            }
            xml.push_str("</w:body></w:document>");
            rels.push_str("</Relationships>");
            z.start_file("word/document.xml", o).unwrap();
            z.write_all(xml.as_bytes()).unwrap();
            z.start_file("word/_rels/document.xml.rels", o).unwrap();
            z.write_all(rels.as_bytes()).unwrap();
            for i in 0..n {
                z.start_file(format!("word/media/p{i}.png"), o).unwrap();
                z.write_all(&png(i as u8)).unwrap();
            }
            if let Some((name, bytes)) = &extra {
                z.start_file(format!("word/media/{name}"), o).unwrap();
                z.write_all(bytes).unwrap();
            }
            z.finish().unwrap();
        }
        buf
    }

    #[test]
    fn pictures_beyond_the_cap_are_counted_not_kept() {
        let p = pictures("big.docx", &docx(MAX_PICTURES + 3, None));
        assert_eq!(p.kept.len(), MAX_PICTURES);
        assert_eq!(p.over_cap, 3);
        assert_eq!(p.kept[0].path, vec!["Gallery".to_string()]);
        assert_eq!((p.kept[0].ext.as_str(), p.kept[0].name.as_str()), ("png", "p0.png"));
    }

    #[test]
    fn pictures_that_are_not_pictures_or_too_big_are_counted_not_kept() {
        let p = pictures("x.docx", &docx(1, Some(("evil.png", b"MZ not an image".to_vec()))));
        assert_eq!((p.kept.len(), p.unusable), (1, 1));
        let mut huge = png(1);
        huge.resize(MAX_PICTURE_BYTES + 1, 0);
        let p = pictures("x.docx", &docx(0, Some(("huge.png", huge))));
        assert_eq!((p.kept.len(), p.unusable), (0, 1));
        assert_eq!(pictures("a.txt", b"hello"), Pictures::default());
    }

    #[test]
    fn picture_magic_is_checked_by_bytes_not_by_name() {
        assert_eq!(image_ext(b"\x89PNG\r\n\x1a\nxxxx"), Some("png"));
        assert_eq!(image_ext(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(image_ext(b"GIF89a.."), Some("gif"));
        assert_eq!(image_ext(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_ext(b"<svg onload=alert(1)>"), None);
    }
}
