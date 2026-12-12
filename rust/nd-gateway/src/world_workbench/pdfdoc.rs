//! The PDF writer of the Workbench `create_file` tool: A4, headings, paragraphs, lists, tables and code from the document model of `docs.rs`.
//!
//! Text is set in DejaVu Sans (regular and bold, embedded in the program, licence in `fonts/LICENSE-DejaVu.txt`), so Latin, Cyrillic, Greek and many symbols work.
//! Only the glyphs a document uses are embedded (a subset: the other outlines are emptied), so a page costs a few KB. Limits, honestly: no CJK, Arabic, Hebrew or
//! emoji (they print as `?`), no right-to-left or complex shaping, no italic face (italic is a slant of the regular one), no images.
use super::docs::{Block, Span};
use std::collections::BTreeSet;
use std::io::Write;

const REGULAR: &[u8] = include_bytes!("fonts/DejaVuSans.ttf");
const BOLD: &[u8] = include_bytes!("fonts/DejaVuSans-Bold.ttf");

const PAGE_W: f32 = 595.0;
const PAGE_H: f32 = 842.0;
const MARGIN: f32 = 54.0;

struct Face {
    data: &'static [u8],
    face: ttf_parser::Face<'static>,
    used: BTreeSet<u16>,
}

impl Face {
    fn new(data: &'static [u8]) -> Face {
        Face { data, face: ttf_parser::Face::parse(data, 0).expect("embedded font"), used: BTreeSet::new() }
    }
    fn gid(&self, c: char) -> u16 {
        let c = if c == '\u{a0}' { ' ' } else { c };
        self.face.glyph_index(c).or_else(|| self.face.glyph_index('?')).map(|g| g.0).unwrap_or(0)
    }
    fn adv(&self, g: u16) -> f32 {
        self.face.glyph_hor_advance(ttf_parser::GlyphId(g)).unwrap_or(0) as f32 / self.face.units_per_em() as f32
    }
}

#[derive(Clone)]
struct Word {
    text: String,
    font: usize, // 0 regular, 1 bold
    slant: bool,
    mono: bool,
    w: f32, // in em
}

struct Line {
    x: f32,
    y: f32,
    size: f32,
    words: Vec<(f32, Word)>, // x offset in pt, word
}

struct Doc {
    fonts: [Face; 2],
    pages: Vec<Vec<u8>>, // content streams
    cur: Vec<u8>,
    y: f32,
}

fn clean(c: char) -> Option<char> {
    match c {
        '\t' => Some(' '),
        '\u{200b}' | '\u{feff}' | '\u{ad}' | '\u{fe0f}' => None,
        c if (c as u32) < 0x20 || c == '\u{7f}' => None,
        c => Some(c),
    }
}

impl Doc {
    fn measure(&self, text: &str, font: usize) -> f32 {
        text.chars().filter_map(clean).map(|c| self.fonts[font].adv(self.fonts[font].gid(c))).sum()
    }

    fn words_of(&self, spans: &[Span], force_bold: bool) -> Vec<Word> {
        let mut out: Vec<Word> = Vec::new();
        for s in spans {
            let font = (s.bold || force_bold) as usize;
            let mut cur = String::new();
            let flush = |cur: &mut String, out: &mut Vec<Word>, me: &Doc| {
                if !cur.is_empty() {
                    let w = me.measure(cur, font);
                    out.push(Word { text: std::mem::take(cur), font, slant: s.italic, mono: s.code, w });
                }
            };
            for c in s.text.chars() {
                if c == '\n' {
                    flush(&mut cur, &mut out, self);
                    out.push(Word { text: "\n".into(), font, slant: false, mono: false, w: 0.0 });
                } else if c.is_whitespace() {
                    flush(&mut cur, &mut out, self);
                    out.push(Word { text: " ".into(), font, slant: false, mono: false, w: self.measure(" ", font) });
                } else if let Some(c) = clean(c) {
                    cur.push(c);
                    // a very long unbroken token is cut where the line ends (below), not here
                }
            }
            flush(&mut cur, &mut out, self);
        }
        out
    }

    /// Break words into lines no wider than `width` pt at `size`.
    fn wrap(&self, words: Vec<Word>, size: f32, width: f32) -> Vec<Vec<(f32, Word)>> {
        let mut lines: Vec<Vec<(f32, Word)>> = vec![vec![]];
        let mut x = 0.0f32;
        for w in words {
            if w.text == "\n" {
                lines.push(vec![]);
                x = 0.0;
                continue;
            }
            let wpt = w.w * size;
            if w.text == " " {
                if x > 0.0 && x + wpt <= width {
                    lines.last_mut().unwrap().push((x, w));
                    x += wpt;
                }
                continue;
            }
            if x > 0.0 && x + wpt > width {
                // drop a trailing space, start a new line
                if lines.last().and_then(|l| l.last()).is_some_and(|(_, w)| w.text == " ") {
                    lines.last_mut().unwrap().pop();
                }
                lines.push(vec![]);
                x = 0.0;
            }
            if wpt > width {
                // a token wider than the line: split it by characters
                let mut piece = String::new();
                for c in w.text.chars() {
                    let cw = self.measure(&c.to_string(), w.font) * size;
                    if x + cw > width && !piece.is_empty() {
                        let pw = self.measure(&piece, w.font);
                        lines.last_mut().unwrap().push((x, Word { text: std::mem::take(&mut piece), w: pw, ..w.clone() }));
                        lines.push(vec![]);
                        x = 0.0;
                    }
                    piece.push(c);
                    x += cw;
                    if piece.chars().count() == 1 && lines.last().unwrap().is_empty() { x = cw; }
                }
                if !piece.is_empty() {
                    let pw = self.measure(&piece, w.font);
                    let px = x - pw * size;
                    lines.last_mut().unwrap().push((px.max(0.0), Word { text: piece, w: pw, ..w }));
                }
                continue;
            }
            lines.last_mut().unwrap().push((x, w));
            x += wpt;
        }
        lines
    }

    fn new_page(&mut self) {
        let done = std::mem::take(&mut self.cur);
        self.pages.push(done);
        self.y = PAGE_H - MARGIN;
    }

    fn ensure(&mut self, h: f32) {
        if self.y - h < MARGIN {
            self.new_page();
        }
    }

    fn draw_line(&mut self, l: &Line) {
        for (dx, w) in &l.words {
            if w.text == " " {
                continue;
            }
            let f = &mut self.fonts[w.font];
            let mut hex = String::new();
            for c in w.text.chars().filter_map(clean) {
                let g = f.gid(c);
                f.used.insert(g);
                hex.push_str(&format!("{g:04X}"));
            }
            let skew = if w.slant { 0.2 } else { 0.0 };
            let _ = write!(self.cur, "BT /F{} {:.2} Tf 1 0 {:.2} 1 {:.2} {:.2} Tm <{}> Tj ET\n", w.font + 1, l.size, skew, l.x + dx, l.y, hex);
        }
    }

    /// A run of text as paragraph lines starting at x, wrapping at `width`.
    fn paragraph(&mut self, words: Vec<Word>, size: f32, x: f32, width: f32, lead: f32, before: f32, after: f32) {
        let lines = self.wrap(words, size, width);
        self.y -= before;
        for (i, l) in lines.into_iter().enumerate() {
            // keep a heading-sized first line with at least one more line below when possible
            self.ensure(lead);
            self.y -= lead * 0.8;
            let ln = Line { x, y: self.y, size, words: l };
            self.draw_line(&ln);
            self.y -= lead * 0.2;
            let _ = i;
        }
        self.y -= after;
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Option<(f32, f32, f32)>, stroke: bool) {
        if let Some((r, g, b)) = fill {
            let _ = write!(self.cur, "q {r:.2} {g:.2} {b:.2} rg {x:.2} {y:.2} {w:.2} {h:.2} re f Q\n");
        }
        if stroke {
            let _ = write!(self.cur, "q 0.6 G 0.5 w {x:.2} {y:.2} {w:.2} {h:.2} re S Q\n");
        }
    }

    fn table(&mut self, rows: &[Vec<Vec<Span>>]) {
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let total = PAGE_W - 2.0 * MARGIN;
        let (size, lead, pad) = (9.0f32, 12.0f32, 4.0f32);
        // widths follow the longest cell text, bounded so no column starves
        let natural: Vec<f32> = (0..cols).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|s| self.measure(&super::docs::plain(s), 0) * size).fold(0.0, f32::max) + 2.0 * pad).collect();
        let sum: f32 = natural.iter().sum();
        let widths: Vec<f32> = if sum <= total {
            natural.iter().map(|w| w * total / sum).collect()
        } else {
            let min = (total / cols as f32 * 0.5).min(60.0);
            let mut w: Vec<f32> = natural.iter().map(|n| n.max(min)).collect();
            let s: f32 = w.iter().sum();
            w.iter_mut().for_each(|x| *x = *x * total / s);
            w
        };
        self.y -= 4.0;
        for (ri, r) in rows.iter().enumerate() {
            let cells: Vec<Vec<Vec<(f32, Word)>>> = (0..cols).map(|c| {
                let words = self.words_of(r.get(c).map(|v| v.as_slice()).unwrap_or(&[]), ri == 0);
                self.wrap(words, size, widths[c] - 2.0 * pad)
            }).collect();
            let nlines = cells.iter().map(|c| c.len()).max().unwrap_or(1).max(1);
            let h = nlines as f32 * lead + 2.0 * pad - 2.0;
            self.ensure(h.min(PAGE_H - 2.0 * MARGIN));
            let top = self.y;
            let mut x = MARGIN;
            for (c, lines) in cells.into_iter().enumerate() {
                self.rect(x, top - h, widths[c], h, if ri == 0 { Some((0.91, 0.91, 0.93)) } else { None }, true);
                for (li, l) in lines.into_iter().enumerate() {
                    let ln = Line { x: x + pad, y: top - pad - lead * 0.8 - li as f32 * lead + 1.0, size, words: l };
                    self.draw_line(&ln);
                }
                x += widths[c];
            }
            self.y = top - h;
        }
        self.y -= 8.0;
    }
}

pub fn render(title: &str, blocks: &[Block]) -> Vec<u8> {
    let mut d = Doc { fonts: [Face::new(REGULAR), Face::new(BOLD)], pages: vec![], cur: vec![], y: PAGE_H - MARGIN };
    let width = PAGE_W - 2.0 * MARGIN;
    for b in blocks {
        match b {
            Block::Heading(l, s) => {
                let size = match l { 1 => 20.0, 2 => 16.0, 3 => 13.0, _ => 11.0 };
                let words = d.words_of(s, true);
                d.ensure(size * 3.0);
                d.paragraph(words, size, MARGIN, width, size * 1.3, if d.y < PAGE_H - MARGIN - 1.0 { size * 0.6 } else { 0.0 }, 4.0);
            }
            Block::Para(s, quote) => {
                let words = d.words_of(s, false);
                let ind = if *quote { 18.0 } else { 0.0 };
                if *quote {
                    let top = d.y;
                    d.paragraph(words, 10.5, MARGIN + ind, width - ind, 14.0, 0.0, 6.0);
                    let _ = write!(d.cur, "q 0.7 G 1.5 w {:.2} {:.2} m {:.2} {:.2} l S Q\n", MARGIN + 6.0, top, MARGIN + 6.0, d.y + 6.0);
                } else {
                    d.paragraph(words, 10.5, MARGIN, width, 14.0, 0.0, 6.0);
                }
            }
            Block::Item { level, marker, spans } => {
                let ind = 16.0 + 16.0 * *level as f32;
                let words = d.words_of(spans, false);
                d.ensure(14.0);
                let start = d.y;
                let mw = vec![(0.0, Word { text: marker.clone(), font: 0, slant: false, mono: false, w: d.measure(marker, 0) })];
                d.draw_line(&Line { x: MARGIN + ind - 14.0, y: start - 11.2, size: 10.5, words: mw });
                d.paragraph(words, 10.5, MARGIN + ind, width - ind, 14.0, 0.0, 2.0);
            }
            Block::Code(c) => {
                let size = 8.5;
                let words: Vec<Word> = c.split('\n').flat_map(|line| {
                    let mut v = d.words_of(&[Span { text: line.replace(' ', "\u{a0}"), ..Default::default() }], false);
                    v.push(Word { text: "\n".into(), font: 0, slant: false, mono: true, w: 0.0 });
                    v
                }).collect();
                let lines = d.wrap(words, size, width - 12.0);
                d.y -= 3.0;
                for l in lines {
                    d.ensure(11.5);
                    d.rect(MARGIN, d.y - 11.5, width, 11.5, Some((0.95, 0.95, 0.96)), false);
                    d.y -= 9.0;
                    let ln = Line { x: MARGIN + 6.0, y: d.y, size, words: l };
                    d.draw_line(&ln);
                    d.y -= 2.5;
                }
                d.y -= 8.0;
            }
            Block::Rule => {
                d.ensure(12.0);
                d.y -= 6.0;
                let _ = write!(d.cur, "q 0.6 G 0.5 w {MARGIN:.2} {:.2} m {:.2} {:.2} l S Q\n", d.y, PAGE_W - MARGIN, d.y);
                d.y -= 6.0;
            }
            Block::Table(rows) => d.table(rows),
        }
    }
    d.pages.push(std::mem::take(&mut d.cur));
    assemble(d, title)
}

// ── the font subset ─────────────────────────────────────────────────────────────────────────────────────────────────

fn be16(b: &[u8], o: usize) -> usize {
    u16::from_be_bytes([b[o], b[o + 1]]) as usize
}
fn be32(b: &[u8], o: usize) -> usize {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize
}

/// The font with only `used` glyphs (and the parts of the composite ones) keeping their outlines: glyph ids stay as they are, so no remapping is needed.
pub fn subset(data: &[u8], used: &BTreeSet<u16>) -> Vec<u8> {
    let raw = ttf_parser::RawFace::parse(data, 0).expect("font");
    let tbl = |t: &[u8; 4]| raw.table(ttf_parser::Tag::from_bytes(t)).map(|x| x.to_vec());
    let head = tbl(b"head").unwrap();
    let maxp = tbl(b"maxp").unwrap();
    let n = be16(&maxp, 4);
    let long = be16(&head, 50) == 1;
    let loca = tbl(b"loca").unwrap();
    let glyf = tbl(b"glyf").unwrap();
    let off = |g: usize| if long { be32(&loca, g * 4) } else { be16(&loca, g * 2) * 2 };
    // closure over composite glyphs
    let mut keep: BTreeSet<usize> = used.iter().map(|g| *g as usize).filter(|g| *g < n).collect();
    keep.insert(0);
    let mut stack: Vec<usize> = keep.iter().copied().collect();
    while let Some(g) = stack.pop() {
        let (s, e) = (off(g), off(g + 1));
        if e <= s + 10 || e > glyf.len() || (glyf[s] as i8) >= 0 && glyf[s] & 0x80 == 0 {
            continue;
        }
        if i16::from_be_bytes([glyf[s], glyf[s + 1]]) >= 0 {
            continue;
        }
        let mut p = s + 10;
        loop {
            if p + 4 > e { break; }
            let flags = be16(&glyf, p);
            let comp = be16(&glyf, p + 2);
            if comp < n && keep.insert(comp) {
                stack.push(comp);
            }
            p += 4 + if flags & 1 != 0 { 4 } else { 2 };
            if flags & 0x8 != 0 { p += 2 } else if flags & 0x40 != 0 { p += 4 } else if flags & 0x80 != 0 { p += 8 }
            if flags & 0x20 == 0 { break; }
        }
    }
    let (mut new_glyf, mut new_loca) = (Vec::new(), Vec::with_capacity((n + 1) * 4));
    for g in 0..n {
        new_loca.extend((new_glyf.len() as u32).to_be_bytes());
        if keep.contains(&g) {
            let (s, e) = (off(g), off(g + 1));
            if e > s && e <= glyf.len() {
                new_glyf.extend_from_slice(&glyf[s..e]);
                while new_glyf.len() % 4 != 0 { new_glyf.push(0); }
            }
        }
    }
    new_loca.extend((new_glyf.len() as u32).to_be_bytes());
    let mut head = head;
    head[50] = 0;
    head[51] = 1; // long loca
    head[8..12].copy_from_slice(&[0; 4]);
    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![(*b"glyf", new_glyf), (*b"head", head), (*b"hhea", tbl(b"hhea").unwrap()), (*b"hmtx", tbl(b"hmtx").unwrap()), (*b"loca", new_loca), (*b"maxp", maxp)];
    for t in [b"cvt ", b"fpgm", b"prep"] {
        if let Some(x) = tbl(t) { tables.push((*t, x)); }
    }
    tables.sort_by_key(|t| t.0);
    let nt = tables.len();
    let mut out = Vec::new();
    out.extend([0u8, 1, 0, 0]);
    out.extend((nt as u16).to_be_bytes());
    let mut sr = 1usize;
    let mut es = 0u16;
    while sr * 2 <= nt { sr *= 2; es += 1; }
    out.extend(((sr * 16) as u16).to_be_bytes());
    out.extend(es.to_be_bytes());
    out.extend(((nt * 16 - sr * 16) as u16).to_be_bytes());
    let mut offset = 12 + 16 * nt;
    let mut body = Vec::new();
    for (tag, t) in &tables {
        let sum = t.chunks(4).fold(0u32, |a, c| { let mut w = [0u8; 4]; w[..c.len()].copy_from_slice(c); a.wrapping_add(u32::from_be_bytes(w)) });
        out.extend(tag);
        out.extend(sum.to_be_bytes());
        out.extend((offset as u32).to_be_bytes());
        out.extend((t.len() as u32).to_be_bytes());
        body.extend_from_slice(t);
        while body.len() % 4 != 0 { body.push(0); }
        offset = 12 + 16 * nt + body.len();
    }
    out.extend(body);
    out
}

fn deflate(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = e.write_all(b);
    e.finish().unwrap_or_default()
}

fn pdf_text(s: &str) -> String {
    let mut o = String::from("<FEFF");
    for u in s.encode_utf16() { o.push_str(&format!("{u:04X}")); }
    o.push('>');
    o
}

struct Writer {
    out: Vec<u8>,
    offsets: Vec<usize>,
}
impl Writer {
    fn obj(&mut self, body: &[u8]) -> usize {
        let id = self.offsets.len() + 1;
        self.offsets.push(self.out.len());
        let _ = write!(self.out, "{id} 0 obj\n");
        self.out.extend_from_slice(body);
        self.out.extend_from_slice(b"\nendobj\n");
        id
    }
    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut b = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        b.extend_from_slice(data);
        b.extend_from_slice(b"\nendstream");
        self.obj(&b)
    }
}

fn assemble(d: Doc, title: &str) -> Vec<u8> {
    let mut w = Writer { out: b"%PDF-1.5\n%\xE2\xE3\xCF\xD3\n".to_vec(), offsets: vec![] };
    // object ids are fixed ahead: 1 catalog, 2 pages, then fonts, then per page 2 objects
    let mut font_ids = [0usize; 2];
    let mut body_objs = Vec::new();
    // reserve 1 and 2
    w.offsets.push(0);
    w.offsets.push(0);
    for (i, f) in d.fonts.iter().enumerate() {
        let used: BTreeSet<u16> = if f.used.is_empty() { [0u16].into() } else { f.used.clone() };
        let sub = subset(f.data, &used);
        let file = w.stream(&format!("/Filter /FlateDecode /Length1 {}", sub.len()), &deflate(&sub));
        let name = format!("{}+DejaVuSans{}", ["AAAAAA", "BBBBBB"][i], if i == 1 { "-Bold" } else { "" });
        let fb = f.face.global_bounding_box();
        let upm = f.face.units_per_em() as f32;
        let s = |v: i16| (v as f32 * 1000.0 / upm).round() as i32;
        let desc = w.obj(format!("<< /Type /FontDescriptor /FontName /{name} /Flags 4 /FontBBox [{} {} {} {}] /ItalicAngle 0 /Ascent {} /Descent {} /CapHeight {} /StemV {} /FontFile2 {file} 0 R >>", s(fb.x_min), s(fb.y_min), s(fb.x_max), s(fb.y_max), s(f.face.ascender()), s(f.face.descender()), s(f.face.capital_height().unwrap_or(f.face.ascender() * 7 / 10)), if i == 1 { 140 } else { 80 }).as_bytes());
        let widths: String = used.iter().map(|g| format!("{g} [{}]", (f.adv(*g) * 1000.0).round() as i32)).collect::<Vec<_>>().join(" ");
        // glyph -> character, for copy and search
        let mut map: Vec<(u16, u32)> = Vec::new();
        for c in (0x20u32..0x2000).chain(0x2000..0x2200).chain(0x20a0..0x20c0) {
            if let Some(ch) = char::from_u32(c) {
                if let Some(g) = f.face.glyph_index(ch) {
                    if used.contains(&g.0) && !map.iter().any(|(x, _)| *x == g.0) { map.push((g.0, c)); }
                }
            }
        }
        let mut cmap = String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /Adobe-Identity-UCS def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange\n");
        for chunk in map.chunks(100) {
            cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
            for (g, c) in chunk { cmap.push_str(&format!("<{g:04X}> <{c:04X}>\n")); }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str("endcmap CMapName currentdict /CMap defineresource pop end end");
        let tu = w.stream("", cmap.as_bytes());
        let cid = w.obj(format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {desc} 0 R /CIDToGIDMap /Identity /DW 600 /W [{widths}] >>").as_bytes());
        font_ids[i] = w.obj(format!("<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H /DescendantFonts [{cid} 0 R] /ToUnicode {tu} 0 R >>").as_bytes());
    }
    let res = format!("<< /Font << /F1 {} 0 R /F2 {} 0 R >> >>", font_ids[0], font_ids[1]);
    let n_pages = d.pages.len();
    // page objects follow the contents: ids are allocated in order content, page
    let first = w.offsets.len() + 1;
    for (i, c) in d.pages.iter().enumerate() {
        let content = w.stream("/Filter /FlateDecode", &deflate(c));
        let page_id = first + 2 * i + 1;
        let id = w.obj(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W} {PAGE_H}] /Resources {res} /Contents {content} 0 R >>").as_bytes());
        debug_assert_eq!(id, page_id);
        body_objs.push(id);
    }
    let info = w.obj(format!("<< /Title {} /Producer (nd-world Workbench) >>", pdf_text(title)).as_bytes());
    let kids = body_objs.iter().map(|i| format!("{i} 0 R")).collect::<Vec<_>>().join(" ");
    let pages_body = format!("<< /Type /Pages /Kids [{kids}] /Count {n_pages} >>");
    let cat_body = "<< /Type /Catalog /Pages 2 0 R >>".to_string();
    // write the two reserved objects at the end (any order is legal; the xref says where)
    w.offsets[0] = w.out.len();
    let _ = write!(w.out, "1 0 obj\n{cat_body}\nendobj\n");
    w.offsets[1] = w.out.len();
    let _ = write!(w.out, "2 0 obj\n{pages_body}\nendobj\n");
    let xref = w.out.len();
    let _ = write!(w.out, "xref\n0 {}\n0000000000 65535 f \n", w.offsets.len() + 1);
    for o in &w.offsets {
        let _ = write!(w.out, "{o:010} 00000 n \n");
    }
    let _ = write!(w.out, "trailer\n<< /Size {} /Root 1 0 R /Info {info} 0 R >>\nstartxref\n{xref}\n%%EOF\n", w.offsets.len() + 1);
    w.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pdf_with_cyrillic_opens_and_reads_back() {
        let md = "# Заголовок\n\nПривет, мир! **Жирный** текст и `code`.\n\n- один\n- два\n\n| Имя | HP |\n|---|---|\n| Гоблин | 7 |\n";
        let pdf = render("Тест", &super::super::docs::parse(md));
        assert!(pdf.starts_with(b"%PDF-1.5"));
        let doc = lopdf::Document::load_mem(&pdf).expect("lopdf opens it");
        assert_eq!(doc.get_pages().len(), 1);
        assert!(pdf.len() < 80_000, "the subset keeps it small: {}", pdf.len());
    }

    #[test]
    fn a_long_document_flows_over_pages() {
        let md: String = (0..200).map(|i| format!("Paragraph number {i} with some words to fill the line and then a little more text to wrap around.\n\n")).collect();
        let pdf = render("Long", &super::super::docs::parse(&md));
        let doc = lopdf::Document::load_mem(&pdf).unwrap();
        assert!(doc.get_pages().len() >= 4, "{}", doc.get_pages().len());
    }

    #[test]
    fn an_empty_document_and_a_giant_word_still_make_a_pdf() {
        let pdf = render("", &[]);
        assert_eq!(lopdf::Document::load_mem(&pdf).unwrap().get_pages().len(), 1);
        let pdf = render("x", &super::super::docs::parse(&"W".repeat(3000)));
        assert!(lopdf::Document::load_mem(&pdf).is_ok());
    }
}
