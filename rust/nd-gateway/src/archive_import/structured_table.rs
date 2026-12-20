//! Tables read without a model (docs/IMPORT_PLAN.md IM-12): CSV / TSV (UTF-8 or the Windows-1251 Excel writes on a Russian system; comma, semicolon or tab)
//! and JSON arrays of objects. One row = one proposal. Known headers (English and Russian) fill the entry; every other column becomes a custom field.
//! A row without a name is counted, not imported.

use super::structured_md::{self, resolve_media, sha_hex, Ctx};
use crate::doc_import::proposal::{MediaRef, Proposal, Source};
use serde_json::{json, Value};

/// Most rows read from one file.
pub const MAX_ROWS: usize = 5_000;
const MAX_COLS: usize = 100;
const MAX_CELL: usize = 60_000;

/// What reading one table gave.
pub struct Table {
    pub proposals: Vec<Proposal>,
    /// rows with no name
    pub skipped: usize,
    /// rows past the cap
    pub cut: usize,
}

/// Bytes as text: UTF-8 (with or without a BOM), else Windows-1251.
pub fn decode(bytes: &[u8]) -> String {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::WINDOWS_1251.decode_without_bom_handling(b).0.into_owned(),
    }
}

/// The delimiter of a table: the one that occurs most in the header line (a tab file with `.tsv` prefers the tab).
pub fn delimiter(text: &str, ext: &str) -> char {
    let first = text.lines().next().unwrap_or("");
    let n = |c: char| first.matches(c).count();
    if ext == "tsv" && n('\t') > 0 {
        return '\t';
    }
    [',', ';', '\t'].into_iter().max_by_key(|c| (n(*c), *c == ',')).unwrap_or(',')
}

/// Rows of cells, with quotes (and doubled quotes), CRLF and line breaks inside quotes understood. Rows are (line number, cells).
pub fn parse_rows(text: &str, delim: char) -> Vec<(usize, Vec<String>)> {
    let mut rows = Vec::new();
    let (mut row, mut cell, mut quoted) = (Vec::<String>::new(), String::new(), false);
    let (mut line, mut start) = (1usize, 1usize);
    let mut it = text.chars().peekable();
    let end_row = |row: &mut Vec<String>, cell: &mut String, rows: &mut Vec<(usize, Vec<String>)>, start: usize| {
        row.push(std::mem::take(cell));
        let r = std::mem::take(row);
        if r.iter().any(|c| !c.trim().is_empty()) {
            rows.push((start, r));
        }
    };
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                cell.push('"');
                it.next();
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            c if c == delim && !quoted => row.push(std::mem::take(&mut cell)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                line += 1;
                end_row(&mut row, &mut cell, &mut rows, start);
                start = line;
            }
            c => {
                if c == '\n' {
                    line += 1;
                }
                if cell.chars().count() < MAX_CELL {
                    cell.push(c);
                }
            }
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        end_row(&mut row, &mut cell, &mut rows, start);
    }
    rows
}

/// What a header means.
#[derive(Debug, Clone, PartialEq)]
enum Col {
    Name,
    Kind,
    Subtype,
    Summary,
    Body,
    Tags,
    Folder,
    Aliases,
    Image,
    Id,
    /// `visible_to_players` of an nd-world GM copy (read, and honoured only when the GM ticks "keep the visibility saved in the export")
    Visible,
    Field(String),
}

fn col_of(header: &str) -> Col {
    let h = header.trim().trim_matches('\u{feff}').to_lowercase();
    match h.as_str() {
        "name" | "title" | "название" | "имя" | "наименование" => Col::Name,
        "kind" | "type" | "тип" | "вид" => Col::Kind,
        "subtype" | "подтип" => Col::Subtype,
        "summary" | "description" | "описание" | "кратко" => Col::Summary,
        "body" | "text" | "notes" | "текст" | "заметки" => Col::Body,
        "tags" | "теги" => Col::Tags,
        "folder" | "папка" => Col::Folder,
        "aliases" | "alias" | "псевдонимы" | "алиасы" => Col::Aliases,
        "image" | "picture" | "портрет" | "картинка" | "изображение" => Col::Image,
        "id" => Col::Id,
        "visible_to_players" => Col::Visible,
        _ => Col::Field(header.trim().to_string()),
    }
}

fn split_list(s: &str) -> Vec<String> {
    s.split([',', ';']).map(|x| x.trim().trim_start_matches('#').trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// Rows already split into (line, header → value pairs) become proposals.
fn rows_to_proposals(path: &str, item_idx: i64, rows: Vec<(usize, Vec<(Col, String)>)>, ctx: &Ctx, folder_of_file: &str) -> Table {
    let mut proposals = Vec::new();
    let (mut skipped, mut cut) = (0usize, 0usize);
    for (n, (line, cells)) in rows.into_iter().enumerate() {
        if n >= MAX_ROWS {
            cut += 1;
            continue;
        }
        let get = |c: &Col| cells.iter().find(|(k, v)| k == c && !v.trim().is_empty()).map(|(_, v)| v.trim().to_string());
        let Some(name) = get(&Col::Name) else {
            skipped += 1;
            continue;
        };
        let mut kind = ctx.default_kind.to_string();
        let mut fields = serde_json::Map::new();
        if let Some(k) = get(&Col::Kind) {
            match structured_md::kind_from_word(&k, ctx.kinds) {
                Some(id) => kind = id,
                // a `type` column that is not a kind of the world ("beast", "undead") is data about the entry
                None => {
                    fields.insert("type".into(), json!(k));
                }
            }
        }
        for (c, v) in &cells {
            if let Col::Field(h) = c {
                if !v.trim().is_empty() {
                    fields.insert(h.clone(), json!(v.trim()));
                }
            }
        }
        let mut media = Vec::new();
        if let Some(img) = get(&Col::Image) {
            if let Some(i) = resolve_media(path, &img, ctx.media) {
                media.push(MediaRef { item_idx: i, how: "explicit".into() });
            }
        }
        let norm: String = cells.iter().map(|(c, v)| format!("{c:?}={}", v.trim())).collect::<Vec<_>>().join("\u{1f}");
        proposals.push(Proposal {
            name: name.chars().take(120).collect(),
            kind,
            subtype: get(&Col::Subtype).unwrap_or_default(),
            aliases: get(&Col::Aliases).map(|a| split_list(&a)).unwrap_or_default().into_iter().take(8).collect(),
            summary: get(&Col::Summary).unwrap_or_default().chars().take(500).collect(),
            body: get(&Col::Body).unwrap_or_default(),
            tags: get(&Col::Tags).map(|t| split_list(&t)).unwrap_or_default().into_iter().map(|t| t.to_lowercase()).take(12).collect(),
            confidence: "high".into(),
            folder: get(&Col::Folder).unwrap_or_else(|| folder_of_file.to_string()),
            source: Some(Source { item_idx, path: path.to_string(), line: line as u32 }),
            external_id: get(&Col::Id).unwrap_or_default(),
            visibility: if get(&Col::Visible).is_some_and(|v| matches!(v.to_lowercase().as_str(), "true" | "1" | "yes")) { "players".to_string() } else { String::new() },
            fields,
            media,
            content_sha256: sha_hex(norm.as_bytes()),
            ..Default::default()
        });
    }
    Table { proposals, skipped, cut }
}

/// A CSV / TSV file. `ext` is "csv" or "tsv".
/// The cell as it was before a spreadsheet guard: `'=A1` and `'- item` lose the leading apostrophe, `'tis` and `'42` keep it.
pub fn unguard(cell: &str) -> String {
    let mut ch = cell.chars();
    match (ch.next(), ch.next()) {
        (Some('\''), Some(c)) if matches!(c, '=' | '+' | '-' | '@') => cell[1..].to_string(),
        _ => cell.to_string(),
    }
}

pub fn read_csv(path: &str, item_idx: i64, bytes: &[u8], ext: &str, ctx: &Ctx) -> Table {
    let text = decode(bytes);
    let delim = delimiter(&text, ext);
    // a cell that began with `=`, `+`, `-` or `@` was written with a leading `'` so a spreadsheet would not run it (nd-world's own tables do this): take it off
    let mut it = parse_rows(&text, delim).into_iter().map(|(line, cells)| (line, cells.into_iter().map(|c| unguard(&c)).collect::<Vec<_>>()));
    let Some((_, head)) = it.next() else { return Table { proposals: vec![], skipped: 0, cut: 0 } };
    let cols: Vec<Col> = head.iter().take(MAX_COLS).map(|h| col_of(h)).collect();
    let rows = it.map(|(line, cells)| (line, cols.iter().cloned().zip(cells).collect::<Vec<_>>())).collect();
    rows_to_proposals(path, item_idx, rows, ctx, "")
}

/// A JSON array of objects (a bare array, or `{"entities": [...]}`).
pub fn read_json(path: &str, item_idx: i64, bytes: &[u8], ctx: &Ctx) -> Result<Table, String> {
    let v: Value = serde_json::from_str(&decode(bytes)).map_err(|_| "This JSON file could not be read".to_string())?;
    let arr = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.get("entities").and_then(Value::as_array).cloned().ok_or("This JSON file is not a list of entries")?,
        _ => return Err("This JSON file is not a list of entries".into()),
    };
    let text_of = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect::<Vec<_>>().join(", "),
        Value::Null => String::new(),
        o @ Value::Object(_) => o.to_string(),
        other => other.to_string(),
    };
    let rows = arr
        .iter()
        .enumerate()
        .filter_map(|(i, o)| o.as_object().map(|o| (i + 1, o.iter().map(|(k, v)| (col_of(k), text_of(v))).collect::<Vec<_>>())))
        .collect();
    Ok(rows_to_proposals(path, item_idx, rows, ctx, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds() -> Vec<(String, String)> {
        [("character", "Characters / NPCs"), ("creature", "Creatures"), ("note", "Notes")].iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }
    fn ctx(k: &[(String, String)]) -> Ctx<'_> {
        Ctx { kinds: k, default_kind: "creature", media: &[] }
    }

    #[test]
    fn semicolon_csv_in_cp1251_with_russian_headers() {
        let (bytes, _, _) = encoding_rs::WINDOWS_1251.encode("Название;Тип;Описание;ХП;Теги\nВолк;существо;Серый хищник;37;зверь, лес\n;;;;\nМедведь;;Большой;60;\n");
        let k = kinds();
        let t = read_csv("Бестиарий.csv", 2, &bytes, "csv", &ctx(&k));
        assert_eq!(t.proposals.len(), 2);
        assert_eq!(t.skipped, 0, "an all-empty line is not a row");
        let w = &t.proposals[0];
        assert_eq!((w.name.as_str(), w.kind.as_str(), w.summary.as_str()), ("Волк", "creature", "Серый хищник"));
        assert_eq!(w.fields.get("ХП").and_then(|v| v.as_str()), Some("37"));
        assert_eq!(w.tags, vec!["зверь", "лес"]);
        assert_eq!(w.source.as_ref().unwrap().line, 2);
    }

    #[test]
    fn tsv_bestiary_extra_columns_become_fields() {
        let tsv = "name\ttype\thp\tac\nDire wolf\tbeast\t37\t13\nOgre\tgiant\t59\t11\n";
        let k = kinds();
        let t = read_csv("b.tsv", 0, tsv.as_bytes(), "tsv", &ctx(&k));
        assert_eq!(t.proposals.len(), 2);
        assert_eq!(t.proposals[0].fields.get("hp").and_then(|v| v.as_str()), Some("37"));
        assert_eq!(t.proposals[1].fields.get("type").and_then(|v| v.as_str()), Some("giant"), "a type that is no kind of the world is data");
        assert_eq!(t.proposals[0].kind, "creature", "beast is a word for creature");
    }

    #[test]
    fn rows_without_names_are_counted_not_imported() {
        let k = kinds();
        let t = read_csv("a.csv", 0, b"name,hp\nA,1\n,5\n\"\",6\nB,2\n", "csv", &ctx(&k));
        assert_eq!((t.proposals.len(), t.skipped), (2, 2));
    }

    #[test]
    fn quotes_newlines_and_the_row_cap() {
        let k = kinds();
        let t = read_csv("a.csv", 0, b"name,body\n\"Smith, J\",\"line one\nline \"\"two\"\"\"\nNext,x\n", "csv", &ctx(&k));
        assert_eq!(t.proposals[0].name, "Smith, J");
        assert_eq!(t.proposals[0].body, "line one\nline \"two\"");
        assert_eq!(t.proposals[1].source.as_ref().unwrap().line, 4);
        let mut big = String::from("name\n");
        for i in 0..MAX_ROWS + 3 {
            big.push_str(&format!("n{i}\n"));
        }
        let t = read_csv("a.csv", 0, big.as_bytes(), "csv", &ctx(&k));
        assert_eq!((t.proposals.len(), t.cut), (MAX_ROWS, 3));
    }

    #[test]
    fn json_array_of_objects() {
        let k = kinds();
        let j = br#"[{"name":"Mira","kind":"character","tags":["a","b"],"id":"7","ac":13},{"title":"Bob","note":"x"},{"hp":1}]"#;
        let t = read_json("x.json", 0, j, &ctx(&k)).unwrap();
        assert_eq!((t.proposals.len(), t.skipped), (2, 1));
        assert_eq!((t.proposals[0].kind.as_str(), t.proposals[0].external_id.as_str()), ("character", "7"));
        assert_eq!(t.proposals[0].tags, vec!["a", "b"]);
        assert_eq!(t.proposals[0].fields.get("ac").and_then(|v| v.as_str()), Some("13"));
        assert!(read_json("x.json", 0, b"{\"a\":1}", &ctx(&k)).is_err());
    }

    #[test]
    fn a_spreadsheet_guard_is_taken_off_and_visibility_is_read() {
        assert_eq!((unguard("'=A1").as_str(), unguard("'- item").as_str(), unguard("'tis").as_str(), unguard("'42").as_str(), unguard("plain").as_str()), ("=A1", "- item", "'tis", "'42", "plain"));
        let k = kinds();
        let t = read_csv("a.csv", 1, "name,visible_to_players,summary\nWolf,true,'-x\nBear,false,y\n".as_bytes(), "csv", &ctx(&k));
        assert_eq!((t.proposals[0].visibility.as_str(), t.proposals[1].visibility.as_str(), t.proposals[0].summary.as_str()), ("players", "", "-x"));
        assert!(!t.proposals[0].fields.contains_key("visible_to_players"));
    }

    #[test]
    fn the_same_row_has_the_same_hash_and_an_edited_one_differs() {
        let k = kinds();
        let a = read_csv("a.csv", 0, b"name,hp\nWolf,37\n", "csv", &ctx(&k));
        let b = read_csv("a.csv", 0, b"name,hp\nWolf,37\n", "csv", &ctx(&k));
        let c = read_csv("a.csv", 0, b"name,hp\nWolf,38\n", "csv", &ctx(&k));
        assert_eq!(a.proposals[0].content_sha256, b.proposals[0].content_sha256);
        assert_ne!(a.proposals[0].content_sha256, c.proposals[0].content_sha256);
    }
}
