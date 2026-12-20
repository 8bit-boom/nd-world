//! Documents the Workbench tools make: Markdown is the one source the model writes; this turns it into HTML, Word (.docx) and the document model the PDF writer
//! (`pdfdoc.rs`) lays out. Also the spreadsheet (.xlsx), CSV and zip writers. All hand-written on the `zip`, `roxmltree`-checked and `pulldown-cmark` crates the
//! gateway already links: no new dependency for any of it.
use pulldown_cmark::{html, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::io::Write;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(u8, Vec<Span>),
    Para(Vec<Span>, bool), // quote?
    Item { level: usize, marker: String, spans: Vec<Span> },
    Table(Vec<Vec<Vec<Span>>>), // first row is the header
    Code(String),
    Rule,
}

fn opts() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH
}

/// Markdown to blocks. Raw HTML in the text is kept as plain text (never interpreted); images become their alt text.
pub fn parse(md: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let (mut bold, mut italic) = (0u32, 0u32);
    let mut spans: Vec<Span> = Vec::new();
    let mut heading: Option<u8> = None;
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut pending_marker: Option<(usize, String)> = None;
    let mut quote = 0u32;
    let mut code: Option<String> = None;
    let mut table: Vec<Vec<Vec<Span>>> = Vec::new();
    let mut row: Vec<Vec<Span>> = Vec::new();
    let mut in_table = false;
    let flush = |blocks: &mut Vec<Block>, spans: &mut Vec<Span>, heading: &mut Option<u8>, pending: &mut Option<(usize, String)>, quote: u32| {
        if spans.is_empty() {
            return;
        }
        let s = std::mem::take(spans);
        if let Some(h) = heading.take() {
            blocks.push(Block::Heading(h, s));
        } else if let Some((level, marker)) = pending.take() {
            blocks.push(Block::Item { level, marker, spans: s });
        } else {
            blocks.push(Block::Para(s, quote > 0));
        }
    };
    for ev in Parser::new_ext(md, opts()) {
        match ev {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                heading = Some(match level { HeadingLevel::H1 => 1, HeadingLevel::H2 => 2, HeadingLevel::H3 => 3, _ => 4 });
            }
            Event::End(TagEnd::Heading(_)) | Event::End(TagEnd::Paragraph) => flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote),
            Event::Start(Tag::Paragraph) => {}
            Event::Start(Tag::BlockQuote(_)) => quote += 1,
            Event::End(TagEnd::BlockQuote(_)) => quote = quote.saturating_sub(1),
            Event::Start(Tag::List(start)) => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                lists.push(start);
            }
            Event::End(TagEnd::List(_)) => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                lists.pop();
            }
            Event::Start(Tag::Item) => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                let level = lists.len().saturating_sub(1);
                let marker = match lists.last_mut() {
                    Some(Some(n)) => {
                        let m = format!("{n}.");
                        *n += 1;
                        m
                    }
                    _ => "\u{2022}".to_string(),
                };
                pending_marker = Some((level, marker));
            }
            Event::End(TagEnd::Item) => flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote),
            Event::Start(Tag::CodeBlock(k)) => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                let _ = matches!(k, CodeBlockKind::Fenced(_));
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => {
                if let Some(c) = code.take() {
                    blocks.push(Block::Code(c.trim_end_matches('\n').to_string()));
                }
            }
            Event::Start(Tag::Table(_)) => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                in_table = true;
                table.clear();
            }
            Event::End(TagEnd::Table) => {
                in_table = false;
                blocks.push(Block::Table(std::mem::take(&mut table)));
            }
            Event::Start(Tag::TableHead) | Event::Start(Tag::TableRow) => row.clear(),
            Event::End(TagEnd::TableHead) | Event::End(TagEnd::TableRow) => table.push(std::mem::take(&mut row)),
            Event::Start(Tag::TableCell) => spans.clear(),
            Event::End(TagEnd::TableCell) => row.push(std::mem::take(&mut spans)),
            Event::Start(Tag::Strong) => bold += 1,
            Event::End(TagEnd::Strong) => bold = bold.saturating_sub(1),
            Event::Start(Tag::Emphasis) => italic += 1,
            Event::End(TagEnd::Emphasis) => italic = italic.saturating_sub(1),
            Event::Text(t) | Event::Html(t) | Event::InlineHtml(t) => {
                if let Some(c) = code.as_mut() {
                    c.push_str(&t);
                } else {
                    spans.push(Span { text: t.to_string(), bold: bold > 0, italic: italic > 0, code: false });
                }
            }
            Event::Code(t) => spans.push(Span { text: t.to_string(), bold: false, italic: false, code: true }),
            Event::SoftBreak => spans.push(Span { text: " ".into(), bold: bold > 0, italic: italic > 0, code: false }),
            Event::HardBreak => spans.push(Span { text: "\n".into(), bold: false, italic: false, code: false }),
            Event::Rule => {
                flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
                blocks.push(Block::Rule);
            }
            Event::End(TagEnd::Link) => {}
            _ => {}
        }
    }
    flush(&mut blocks, &mut spans, &mut heading, &mut pending_marker, quote);
    let _ = in_table;
    blocks
}

pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// A link target is kept only when it is http(s), mailto or an in-page anchor: never `javascript:` or `data:`.
fn safe_url(u: &str) -> bool {
    let l = u.trim().to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://") || l.starts_with("mailto:") || l.starts_with('#')
}

/// A standalone HTML page. Raw HTML in the Markdown is escaped, images are dropped to their alt text (no request leaves the page), unsafe links lose their target.
pub fn to_html(title: &str, md: &str) -> String {
    let events = Parser::new_ext(md, opts()).filter_map(|ev| match ev {
        Event::Html(t) | Event::InlineHtml(t) => Some(Event::Text(t)),
        Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => None,
        Event::Start(Tag::Link { link_type, dest_url, title, id }) => {
            Some(Event::Start(Tag::Link { link_type, dest_url: if safe_url(&dest_url) { dest_url } else { "#".into() }, title, id }))
        }
        e => Some(e),
    });
    let mut body = String::new();
    html::push_html(&mut body, events);
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title>\n<style>body{{font:16px/1.55 system-ui,sans-serif;max-width:46rem;margin:0 auto;padding:1rem 16px 3rem;color:#1b1b1f;background:#fff}}h1,h2,h3{{line-height:1.25}}table{{border-collapse:collapse;display:block;overflow-x:auto}}td,th{{border:1px solid #bbb;padding:.35rem .6rem;text-align:left}}th{{background:#eee}}pre{{background:#f3f3f5;padding:.75rem;overflow-x:auto}}code{{background:#f3f3f5;padding:0 .2em}}blockquote{{border-left:3px solid #bbb;margin-left:0;padding-left:1rem;color:#444}}@media(prefers-color-scheme:dark){{body{{background:#17171a;color:#e8e8ec}}th{{background:#2a2a30}}td,th{{border-color:#555}}pre,code{{background:#26262b}}}}</style></head>\n<body>\n{}</body></html>\n",
        esc(title),
        body
    )
}

// ── docx ────────────────────────────────────────────────────────────────────────────────────────────────────────────

/// XML 1.0 text: the characters it cannot hold are dropped.
pub fn xml(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' | '\n' | '\r' => o.push(c),
            c if (c as u32) < 0x20 || c == '\u{fffe}' || c == '\u{ffff}' || (0xd800..0xe000).contains(&(c as u32)) => {}
            c => o.push(c),
        }
    }
    o
}

fn runs(spans: &[Span], force_bold: bool, size: Option<u32>) -> String {
    let mut o = String::new();
    for s in spans {
        for (i, part) in s.text.split('\n').enumerate() {
            if i > 0 {
                o.push_str("<w:r><w:br/></w:r>");
            }
            if part.is_empty() {
                continue;
            }
            let mut rpr = String::new();
            if s.bold || force_bold { rpr.push_str("<w:b/>"); }
            if s.italic { rpr.push_str("<w:i/>"); }
            if s.code { rpr.push_str("<w:rFonts w:ascii=\"Courier New\" w:hAnsi=\"Courier New\"/>"); }
            if let Some(sz) = size { rpr.push_str(&format!("<w:sz w:val=\"{sz}\"/>")); }
            o.push_str(&format!("<w:r>{}<w:t xml:space=\"preserve\">{}</w:t></w:r>", if rpr.is_empty() { String::new() } else { format!("<w:rPr>{rpr}</w:rPr>") }, xml(part)));
        }
    }
    o
}

fn docx_body(blocks: &[Block]) -> String {
    let mut b = String::new();
    for bl in blocks {
        match bl {
            Block::Heading(l, s) => b.push_str(&format!("<w:p><w:pPr><w:pStyle w:val=\"Heading{}\"/></w:pPr>{}</w:p>", (*l).clamp(1, 4), runs(s, false, None))),
            Block::Para(s, q) => b.push_str(&format!("<w:p>{}{}</w:p>", if *q { "<w:pPr><w:ind w:left=\"567\"/></w:pPr>" } else { "" }, runs(s, false, None))),
            Block::Item { level, marker, spans } => {
                let left = 360 + 360 * *level as i32;
                b.push_str(&format!("<w:p><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{}\t</w:t></w:r>{}</w:p>", xml(marker), runs(spans, false, None)));
            }
            Block::Code(c) => {
                for line in c.split('\n') {
                    b.push_str(&format!("<w:p><w:pPr><w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F3F3F5\"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii=\"Courier New\" w:hAnsi=\"Courier New\"/><w:sz w:val=\"18\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>", xml(line)));
                }
            }
            Block::Rule => b.push_str("<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"999999\"/></w:pBdr></w:pPr></w:p>"),
            Block::Table(rows) => {
                let cols = rows.iter().map(|r| r.len()).max().unwrap_or(1).max(1);
                b.push_str("<w:tbl><w:tblPr><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblBorders>");
                for e in ["top", "left", "bottom", "right", "insideH", "insideV"] {
                    b.push_str(&format!("<w:{e} w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"999999\"/>"));
                }
                b.push_str("</w:tblBorders></w:tblPr><w:tblGrid>");
                for _ in 0..cols { b.push_str(&format!("<w:gridCol w:w=\"{}\"/>", 9000 / cols)); }
                b.push_str("</w:tblGrid>");
                for (ri, r) in rows.iter().enumerate() {
                    b.push_str("<w:tr>");
                    for ci in 0..cols {
                        let cell = r.get(ci).cloned().unwrap_or_default();
                        b.push_str(&format!("<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/>{}</w:tcPr><w:p>{}</w:p></w:tc>", 9000 / cols, if ri == 0 { "<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"E8E8EC\"/>" } else { "" }, runs(&cell, ri == 0, None)));
                    }
                    b.push_str("</w:tr>");
                }
                b.push_str("</w:tbl><w:p/>");
            }
        }
    }
    b
}

fn zip_of(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in files {
        if z.start_file(name.as_str(), o).is_ok() {
            let _ = z.write_all(data);
        }
    }
    z.finish().map(|c| c.into_inner()).unwrap_or_default()
}

pub fn to_docx(title: &str, md: &str) -> Vec<u8> {
    let blocks = parse(md);
    let styles = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"120\" w:line=\"276\" w:lineRule=\"auto\"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style>".to_string()
        + [(1, 40), (2, 32), (3, 26), (4, 24)].iter().map(|(l, sz)| format!("<w:style w:type=\"paragraph\" w:styleId=\"Heading{l}\"><w:name w:val=\"heading {l}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:pPr><w:keepNext/><w:spacing w:before=\"240\" w:after=\"80\"/><w:outlineLvl w:val=\"{}\"/></w:pPr><w:rPr><w:b/><w:sz w:val=\"{sz}\"/></w:rPr></w:style>", l - 1)).collect::<String>().as_str()
        + "</w:styles>";
    let document = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>", docx_body(&blocks));
    let files = vec![
        ("[Content_Types].xml".to_string(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/></Types>".to_vec()),
        ("_rels/.rels".to_string(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>".to_vec()),
        ("word/_rels/document.xml.rels".to_string(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>".to_vec()),
        ("word/styles.xml".to_string(), styles.into_bytes()),
        ("word/document.xml".to_string(), document.into_bytes()),
        ("docProps/core.xml".to_string(), format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title></cp:coreProperties>", xml(title)).into_bytes()),
    ];
    zip_of(&files)
}

// ── xlsx / csv ──────────────────────────────────────────────────────────────────────────────────────────────────────

/// One spreadsheet cell as JSON gives it: a number, a bool, text, null, or `{"f": "SUM(A1:A3)"}` for a formula.
pub fn col_name(mut i: usize) -> String {
    let mut s = String::new();
    loop {
        s.insert(0, (b'A' + (i % 26) as u8) as char);
        if i < 26 { break; }
        i = i / 26 - 1;
    }
    s
}

/// A formula is kept only when it has no way to reach outside the file.
pub fn safe_formula(f: &str) -> bool {
    let u = f.to_ascii_uppercase();
    f.len() <= 500
        && f.chars().all(|c| c.is_ascii_alphanumeric() || " ():,.+-*/^<>=$%&;_\"".contains(c))
        && !["HYPERLINK", "WEBSERVICE", "CALL", "EXEC", "REGISTER", "DDE", "RTD", "FILTERXML", "IMPORT", "INDIRECT"].iter().any(|w| u.contains(w))
}

pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<serde_json::Value>>,
    pub header: bool,
}

pub fn sheet_name(raw: &str, taken: &[String]) -> String {
    let mut n: String = raw.chars().filter(|c| !"[]:*?/\\".contains(*c) && !c.is_control()).take(31).collect();
    n = n.trim().trim_matches('\'').to_string();
    if n.is_empty() { n = "Sheet".into(); }
    let base = n.clone();
    let mut k = 2;
    while taken.iter().any(|t| t.eq_ignore_ascii_case(&n)) {
        let suffix = format!(" {k}");
        n = format!("{}{}", base.chars().take(31 - suffix.len()).collect::<String>(), suffix);
        k += 1;
    }
    n
}

pub fn to_xlsx(sheets: &[Sheet]) -> Vec<u8> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut ct = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>");
    let mut wb = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>");
    let mut rels = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">");
    for (i, s) in sheets.iter().enumerate() {
        let n = i + 1;
        ct.push_str(&format!("<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"));
        wb.push_str(&format!("<sheet name=\"{}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>", xml(&s.name)));
        rels.push_str(&format!("<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"));
        let ncols = s.rows.iter().map(|r| r.len()).max().unwrap_or(0);
        let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">");
        if s.header && !s.rows.is_empty() {
            x.push_str("<sheetViews><sheetView workbookViewId=\"0\"><pane ySplit=\"1\" topLeftCell=\"A2\" activePane=\"bottomLeft\" state=\"frozen\"/></sheetView></sheetViews>");
        }
        if ncols > 0 {
            x.push_str("<cols>");
            for c in 0..ncols {
                let w = s.rows.iter().filter_map(|r| r.get(c)).map(|v| match v { serde_json::Value::String(t) => t.chars().count(), serde_json::Value::Null => 0, o => o.to_string().len() }).max().unwrap_or(8);
                x.push_str(&format!("<col min=\"{0}\" max=\"{0}\" width=\"{1}\" customWidth=\"1\"/>", c + 1, (w + 2).clamp(8, 60)));
            }
            x.push_str("</cols>");
        }
        x.push_str("<sheetData>");
        for (ri, r) in s.rows.iter().enumerate() {
            x.push_str(&format!("<row r=\"{}\">", ri + 1));
            for (ci, v) in r.iter().enumerate() {
                let cell = format!("{}{}", col_name(ci), ri + 1);
                let style = if s.header && ri == 0 { " s=\"1\"" } else { "" };
                use serde_json::Value as V;
                match v {
                    V::Null => {}
                    V::Number(num) => x.push_str(&format!("<c r=\"{cell}\"{style}><v>{num}</v></c>")),
                    V::Bool(b) => x.push_str(&format!("<c r=\"{cell}\"{style} t=\"b\"><v>{}</v></c>", *b as u8)),
                    V::Object(o) if o.get("f").and_then(V::as_str).is_some_and(safe_formula) => {
                        x.push_str(&format!("<c r=\"{cell}\"{style}><f>{}</f></c>", xml(o["f"].as_str().unwrap_or("").trim_start_matches('='))));
                    }
                    V::Object(o) if o.contains_key("f") => {
                        x.push_str(&format!("<c r=\"{cell}\"{style} t=\"inlineStr\"><is><t>(formula not allowed)</t></is></c>"));
                    }
                    other => {
                        let t = match other { V::String(t) => t.clone(), o => o.to_string() };
                        x.push_str(&format!("<c r=\"{cell}\"{style} t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", xml(&t.chars().take(32_000).collect::<String>())));
                    }
                }
            }
            x.push_str("</row>");
        }
        x.push_str("</sheetData></worksheet>");
        files.push((format!("xl/worksheets/sheet{n}.xml"), x.into_bytes()));
    }
    ct.push_str("</Types>");
    wb.push_str("</sheets></workbook>");
    rels.push_str(&format!("<Relationship Id=\"rId{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>", sheets.len() + 1));
    files.insert(0, ("[Content_Types].xml".into(), ct.into_bytes()));
    files.insert(1, ("_rels/.rels".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>".to_vec()));
    files.insert(2, ("xl/workbook.xml".into(), wb.into_bytes()));
    files.insert(3, ("xl/_rels/workbook.xml.rels".into(), rels.into_bytes()));
    files.insert(4, ("xl/styles.xml".into(), b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font><font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"2\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/></cellXfs></styleSheet>".to_vec()));
    zip_of(&files)
}

/// CSV text from rows. A text cell that starts with `=`, `+`, `-` or `@` (and is not a number) gets a leading `'` so a spreadsheet will not run it as a formula.
pub fn to_csv(rows: &[Vec<serde_json::Value>]) -> String {
    to_delimited(rows, ',')
}

/// `to_csv` with another delimiter (a tab for TSV); a cell with the delimiter, a quote or a line break is quoted.
pub fn to_delimited(rows: &[Vec<serde_json::Value>], delim: char) -> String {
    use serde_json::Value as V;
    rows.iter()
        .map(|r| {
            r.iter()
                .map(|v| {
                    let t = match v { V::Null => String::new(), V::String(s) => {
                        if s.starts_with(['=', '+', '-', '@']) && s.trim().parse::<f64>().is_err() { format!("'{s}") } else { s.clone() }
                    } o => o.to_string() };
                    if t.contains([delim, '"', '\n', '\r']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t }
                })
                .collect::<Vec<_>>()
                .join(&delim.to_string())
        })
        .collect::<Vec<_>>()
        .join("\r\n")
        + "\r\n"
}

/// Rows from CSV text (quotes and doubled quotes understood).
pub fn parse_csv(text: &str) -> Vec<Vec<serde_json::Value>> {
    let mut rows = Vec::new();
    let (mut row, mut cell, mut q) = (Vec::new(), String::new(), false);
    let mut it = text.chars().peekable();
    let push = |row: &mut Vec<serde_json::Value>, cell: &mut String| {
        let t = std::mem::take(cell);
        row.push(match t.trim().parse::<f64>() { Ok(n) if !t.trim().is_empty() && n.is_finite() && !t.trim().starts_with('+') => serde_json::json!(n), _ => serde_json::Value::String(t) });
    };
    while let Some(c) = it.next() {
        match (c, q) {
            ('"', true) if it.peek() == Some(&'"') => { cell.push('"'); it.next(); }
            ('"', _) => q = !q,
            (',', false) => push(&mut row, &mut cell),
            ('\r', false) => {}
            ('\n', false) => { push(&mut row, &mut cell); rows.push(std::mem::take(&mut row)); }
            (c, _) => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() { push(&mut row, &mut cell); rows.push(row); }
    rows
}

pub fn make_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    zip_of(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_blocks() {
        let b = parse("# T\n\nHello **bold** and `code`.\n\n- a\n- b\n\n1. x\n\n| h | i |\n|---|---|\n| 1 | 2 |\n\n```\nlet x\n```\n");
        assert!(matches!(&b[0], Block::Heading(1, _)));
        assert!(b.iter().any(|x| matches!(x, Block::Item { marker, .. } if marker == "\u{2022}")));
        assert!(b.iter().any(|x| matches!(x, Block::Item { marker, .. } if marker == "1.")));
        assert!(b.iter().any(|x| matches!(x, Block::Table(r) if r.len() == 2 && r[0].len() == 2)));
        assert!(b.iter().any(|x| matches!(x, Block::Code(c) if c == "let x")));
    }

    #[test]
    fn html_is_escape_safe() {
        let h = to_html("<T>", "<script>alert(1)</script>\n\n[x](javascript:alert(1)) ![i](http://e/x.png) <b>hi</b>");
        assert!(!h.contains("<script>alert") && !h.contains("javascript:") && !h.contains("<img") && !h.contains("<b>hi"), "{h}");
        assert!(h.contains("&lt;script&gt;") && h.contains("<title>&lt;T&gt;</title>"));
    }

    #[test]
    fn csv_round_trips_and_defuses_formulas() {
        use serde_json::json;
        let t = to_csv(&[vec![json!("a,b"), json!(1.5), json!("=1+1"), json!("-3"), json!("say \"hi\"")]]);
        assert_eq!(t, "\"a,b\",1.5,'=1+1,-3,\"say \"\"hi\"\"\"\r\n");
        let back = parse_csv(&t);
        assert_eq!(back[0][0], json!("a,b"));
        assert_eq!(back[0][1], json!(1.5));
        assert_eq!(parse_csv("a,b\n1,2\n").len(), 2);
    }

    #[test]
    fn column_names_and_sheet_names() {
        assert_eq!((col_name(0), col_name(25), col_name(26), col_name(701), col_name(702)), ("A".into(), "Z".into(), "AA".into(), "ZZ".into(), "AAA".into()));
        assert_eq!(sheet_name("a/b:c", &[]), "abc");
        assert_eq!(sheet_name("Loot", &["loot".into()]), "Loot 2");
        assert!(safe_formula("SUM(A1:A3)") && !safe_formula("HYPERLINK(\"x\")") && !safe_formula("Sheet2!A1"));
    }
}
