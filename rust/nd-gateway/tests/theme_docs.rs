//! TH-16: the theme documentation cannot go stale. Every `json` example in docs/WORLD_THEMES.md imports without a note, its key table names exactly the keys
//! the parser knows, and the prompt for a chat AI in it is the one the theme page copies. `ND_WRITE_GOLDEN=1` rewrites the prompt in the document.
use nd_gateway::theme::{intake, prompt, schema};

fn path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/WORLD_THEMES.md")
}

fn between<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
    text.split_once(from).and_then(|(_, r)| r.split_once(to)).unwrap_or_else(|| panic!("no {from}")).0
}

/// Whether a text imports with nothing dropped or changed. Colour notes that only say a palette made the colours are not changes.
fn clean(text: &str) {
    let root = tempfile::tempdir().unwrap();
    let read = intake::read(text.as_bytes(), false, root.path()).unwrap_or_else(|r| panic!("{text}: {}", r.detail));
    let notes: Vec<_> = read.notes.iter().filter(|n| n.path != "palette").collect();
    assert!(notes.is_empty(), "{text}: {notes:?}");
}

#[test]
fn every_json_example_is_accepted_without_a_note() {
    let doc = std::fs::read_to_string(path()).unwrap();
    let mut seen = 0;
    for block in doc.split("\n```json\n").skip(1) {
        let block = block.split("\n```").next().unwrap();
        // a few examples show keys of a theme without the braces around them, or two forms side by side
        let text = if block.trim_start().starts_with('{') { block.to_string() } else if block.contains(" or ") { continue } else { format!("{{{block}}}") };
        // the font example carries a placeholder for the file's bytes
        if text.contains("<base64") || text.contains(" ... ") {
            continue;
        }
        clean(&text);
        seen += 1;
    }
    assert!(seen >= 5, "{seen} examples were read");
    clean(prompt::EXAMPLE);
}

#[test]
fn the_key_table_names_the_keys_the_parser_knows() {
    let doc = std::fs::read_to_string(path()).unwrap();
    let mut table: Vec<&str> = between(&doc, "<!-- keys:start -->", "<!-- keys:end -->").lines().filter_map(|l| l.strip_prefix("| `")).filter_map(|l| l.split('`').next()).collect();
    let mut known: Vec<&str> = schema::TOP_KEYS.iter().chain(schema::LOOK_KEYS.iter()).copied().collect();
    table.sort();
    known.sort();
    assert_eq!(table, known);
}

#[test]
fn the_prompt_in_the_document_is_the_one_the_page_copies_and_it_is_short() {
    let prompt = prompt::chat_prompt();
    assert!(prompt.len() < 6000, "{} characters", prompt.len());
    let block = format!("\n````text\n{prompt}\n````\n");
    let doc = std::fs::read_to_string(path()).unwrap();
    if std::env::var("ND_WRITE_GOLDEN").is_ok() {
        let (head, rest) = doc.split_once("<!-- chat-prompt:start -->").unwrap();
        let tail = rest.split_once("<!-- chat-prompt:end -->").unwrap().1;
        std::fs::write(path(), format!("{head}<!-- chat-prompt:start -->{block}<!-- chat-prompt:end -->{tail}")).unwrap();
        return;
    }
    assert_eq!(between(&doc, "<!-- chat-prompt:start -->", "<!-- chat-prompt:end -->"), block, "run with ND_WRITE_GOLDEN=1");
}
