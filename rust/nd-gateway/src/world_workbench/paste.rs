//! Paste-ready entity text (WB-28). When the GM asks the Workbench to write or describe an entity, the answer is not an analysis: it is the text itself,
//! one fenced block per field (```nd-text field: summary), in clean prose the GM can paste into an entity. Models still leak working marks into such text
//! ("How it is **[Proposed]** to operate:**", "The evidence [S1] states ..."), so every block is cleaned here before it is saved; the page has the same
//! cleaner (`static/js/workbench-paste.js`, `wbPaste.clean`) for what streams in before the server has finished.
//! Nothing here logs or stores entity text anywhere but the chat message itself.

use regex::Regex;
use std::sync::OnceLock;

/// The field names a block may carry; anything else is kept as written (a template field the GM asked for)
pub const NOTES_FIELD: &str = "notes";

/// What the system prompt gets while the answer must be paste-ready
pub const PASTE_READY_TEXT: &str = "\n\nPASTE-READY ENTITY TEXT. The GM wants text to paste straight into a world entity, not an analysis. Write each field in its own fenced block: ```nd-text field: name, then ```nd-text field: summary (one or two sentences), then ```nd-text field: description (the full text), and one block per other field the GM asked for (use the template's field names). Inside a block write only the finished text: natural prose in the voice of this world, in the language the GM wrote to you (Russian if they wrote Russian). No citation marks ([S1], [[...]]), no bracket labels ([Proposed], [Open], [Inferred]), no bold or other markdown marks used as labels, no headings unless the entity's template uses them, no \"What it is / Where it sits / Core function\" structure, no quotes of the evidence, no comments about the text. Use what the world already says; where it says nothing, invent in keeping with it and do not mark the invention. Anything you are unsure of, any open question and any choice the GM should make goes into a last block ```nd-text field: notes (\"Notes for you\"), never into the text itself. If you need answers from the GM before you can write, ask the questions first and write the blocks after. If you offer variants, every variant holds its own complete set of blocks.";

/// Words that make a request ask for entity text (written or described, for an entity of this kind)
const VERBS: &[&str] = &["write", "draft", "describe", "compose", "rewrite", "напиши", "написать", "опиши", "описать", "составь", "придумай", "сочини", "перепиши", "оформи", "сформулируй"];
const NOUNS: &[&str] = &[
    "entity", "character", "npc", "location", "place", "organization", "organisation", "faction", "guild", "creature", "monster", "item", "deity", "event", "description", "summary", "page", "lore", "profile", "bio", "backstory",
    "сущност", "персонаж", "нпс", "локаци", "место", "организаци", "фракци", "гильд", "существ", "монстр", "предмет", "божеств", "событи", "описани", "страниц", "лор", "биограф", "предыстори", "арен",
];

/// Does this message ask for entity text? (English and Russian; the page's "Write as entity text" switch is the other way in)
pub fn wants_entity_text(text: &str) -> bool {
    let t = text.to_lowercase();
    VERBS.iter().any(|v| t.contains(v)) && NOUNS.iter().any(|n| t.contains(n))
}

struct Patterns {
    chip: Regex,
    cite: Regex,
    label: Regex,
    bold_label: Regex,
    spaces: Regex,
    before_punct: Regex,
    blank_lines: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        // evidence chips written as [[...]] (the page's own chip syntax) and plain citation marks [S1], [S1, S2], [S3-S4]
        chip: Regex::new(r"\[\[[^\]\n]*\]\]").unwrap(),
        cite: Regex::new(r"\s?\[\s*S\d+(?:\s*[,;–-]\s*S?\d+)*\s*\]").unwrap(),
        // a one- or two-word bracket label that is not a link ([Proposed], [Open], [Inferred], [Предложено])
        label: Regex::new(r"\[\s*[\p{L}][\p{L}'’-]*(?:\s[\p{L}][\p{L}'’-]*)?\s*\](\()?:?").unwrap(),
        bold_label: Regex::new(r"\*\*\s*(?:\[\s*[\p{L}][\p{L}'’-]*(?:\s[\p{L}][\p{L}'’-]*)?\s*\])\s*\*\*").unwrap(),
        spaces: Regex::new(r"[ \t]{2,}").unwrap(),
        before_punct: Regex::new(r"[ \t]+([,.;:!?])").unwrap(),
        blank_lines: Regex::new(r"\n{3,}").unwrap(),
    })
}

/// Remove what leaked into a paste-ready block: evidence chips and citation marks, bracket labels, and bold marks that no longer pair up.
pub fn clean_paste_text(text: &str) -> String {
    let p = patterns();
    let mut s = p.chip.replace_all(text, "").into_owned();
    s = p.bold_label.replace_all(&s, "").into_owned();
    s = p.cite.replace_all(&s, "").into_owned();
    // (a label followed by "(" is the start of a link and stays)
    s = p.label.replace_all(&s, |c: &regex::Captures| if c.get(1).is_some() { c[0].to_string() } else { String::new() }).into_owned();
    let mut lines: Vec<String> = Vec::new();
    for line in s.split('\n') {
        let mut l = line.replace("****", "");
        // bold that opens or closes without its partner is an artifact: drop every mark on that line
        if l.matches("**").count() % 2 == 1 {
            l = l.replace("**", "");
        }
        let l = p.spaces.replace_all(&l, " ");
        let l = p.before_punct.replace_all(&l, "$1");
        lines.push(l.trim_end().to_string());
    }
    let joined = lines.join("\n");
    p.blank_lines.replace_all(joined.trim(), "\n\n").into_owned()
}

/// The `field: name` of a fence's info string ("nd-text field: summary"), lower-cased
fn field_of(info: &str) -> Option<String> {
    let rest = info.trim().strip_prefix("nd-text")?;
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim();
    let name = rest.strip_prefix("field").map(|r| r.trim_start_matches([':', ' ', '=']).trim()).unwrap_or(rest);
    Some(name.to_lowercase())
}

/// Every closed ```nd-text block of an answer: `(field, text)` in order
pub fn blocks(answer: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur: Option<(String, Vec<&str>)> = None;
    for line in answer.lines() {
        let t = line.trim_start();
        match cur.as_mut() {
            Some((_, body)) if t.trim_end() == "```" => {
                let (f, b) = cur.take().unwrap();
                out.push((f, b.join("\n")));
            }
            Some((_, body)) => body.push(line),
            None => {
                if let Some(info) = t.strip_prefix("```") {
                    if let Some(f) = field_of(info) {
                        cur = Some((f, Vec::new()));
                    }
                }
            }
        }
    }
    out
}

/// The answer with every ```nd-text block run through `clean_paste_text` (an unclosed one is cleaned too: the model may have been cut off)
pub fn clean_answer(answer: &str) -> String {
    if !answer.contains("```nd-text") {
        return answer.to_string();
    }
    let mut out: Vec<String> = Vec::new();
    let mut inside: Option<Vec<&str>> = None;
    for line in answer.split('\n') {
        let t = line.trim_start();
        match inside.as_mut() {
            Some(body) if t.trim_end() == "```" => {
                let cleaned = clean_paste_text(&body.join("\n"));
                out.push(cleaned);
                out.push(line.to_string());
                inside = None;
            }
            Some(body) => body.push(line),
            None => {
                out.push(line.to_string());
                if t.strip_prefix("```").is_some_and(|i| field_of(i).is_some()) {
                    inside = Some(Vec::new());
                }
            }
        }
    }
    if let Some(body) = inside {
        out.push(clean_paste_text(&body.join("\n")));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    // the exact text the owner pasted from the Arena / Lattis answer
    const ARENA: &str = "How it is **[Proposed]** to operate:**\nThe evidence [S1] states that the Arena sits under Lattis, and [S2, S3] that fights are held at dusk. [[S1|Lattis]]\n**[Open]** Who owns the Arena?\n**What it is:** a pit.";

    #[test]
    fn the_arena_example_is_cleaned() {
        let c = clean_paste_text(ARENA);
        assert!(!c.contains("**[") && !c.contains("[Proposed]") && !c.contains("[S1]") && !c.contains("[Open]") && !c.contains("[["), "{c}");
        assert!(c.starts_with("How it is to operate:"), "{c}");
        assert!(c.contains("The evidence states that the Arena sits under Lattis, and that fights are held at dusk."), "{c}");
        assert!(c.contains("Who owns the Arena?"), "{c}");
        assert!(c.contains("**What it is:** a pit."), "a balanced bold pair is the author's choice: {c}");
        assert!(!c.contains("  "), "{c}");
    }

    #[test]
    fn labels_marks_and_spacing() {
        assert_eq!(clean_paste_text("Старый порт [Предложено] живёт ночью [S1]."), "Старый порт живёт ночью.");
        assert_eq!(clean_paste_text("A **bold** claim, and a **stray"), "A bold claim, and a stray", "an odd number of marks on a line: all of them go");
        assert_eq!(clean_paste_text("See [the map](https://x.test) [Inferred] now"), "See [the map](https://x.test) now");
        assert_eq!(clean_paste_text("a\n\n\n\nb  \n"), "a\n\nb");
        assert_eq!(clean_paste_text("Plain text stays."), "Plain text stays.");
        assert_eq!(clean_paste_text("x [S1][S2] y"), "x y");
    }

    #[test]
    fn blocks_are_found_and_cleaned_in_place() {
        let a = "Here you go.\n\n```nd-text field: summary\nA pit under Lattis **[Proposed]** [S1].\n```\n\n```nd-text field: Notes\nWho owns it? [Open]\n```\nDone.";
        let b = blocks(a);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].0, "summary");
        assert_eq!(b[1].0, "notes");
        let c = clean_answer(a);
        assert!(c.contains("A pit under Lattis.\n```"), "{c}");
        assert!(c.starts_with("Here you go.") && c.ends_with("Done."), "{c}");
        assert!(!c.contains("[S1]") && !c.contains("[Proposed]") && !c.contains("[Open]"), "{c}");
        assert_eq!(blocks(&c)[1].1, "Who owns it?");
        // other fences and unrelated text are left alone
        assert_eq!(clean_answer("```chart\n{\"a\": [S1]}\n```"), "```chart\n{\"a\": [S1]}\n```");
    }

    #[test]
    fn an_unclosed_block_is_cleaned_too() {
        let c = clean_answer("```nd-text field: description\nIt waits **[Proposed]** under the pier");
        assert!(!c.contains("[Proposed]") && c.contains("It waits under the pier"), "{c}");
    }

    #[test]
    fn requests_for_entity_text_are_recognised() {
        for t in ["Write the description of the Arena under Lattis", "Опиши гильдию воров", "напиши текст для организации Арена", "draft a summary for this NPC", "Придумай персонажа — трактирщика"] {
            assert!(wants_entity_text(t), "{t}");
        }
        for t in ["What does the world say about the Arena?", "Find contradictions", "Спроси меня про арену", "write a Python script"] {
            assert!(!wants_entity_text(t), "{t}");
        }
    }
}
