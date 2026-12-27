//! Paste-ready entity text (WB-28). When the GM asks the Workbench to write or describe an entity, the answer is not an analysis: it is the text itself,
//! one fenced block per field (```nd-text field: summary), in clean prose the GM can paste into an entity. Models still leak working marks into such text
//! ("How it is **[Proposed]** to operate:**", "The evidence [S1] states ..."), so every block is cleaned here before it is saved; the page has the same
//! cleaner (`static/js/workbench-paste.js`, `wbPaste.clean`) for what streams in before the server has finished.
//! Nothing here logs or stores entity text anywhere but the chat message itself.

use regex::Regex;
use std::sync::OnceLock;

/// The field names a block may carry; anything else is kept as written (a template field the GM asked for)
pub const NOTES_FIELD: &str = "notes";

/// The part of the paste-ready prompt every format shares: the blocks, the voice, what must never be in the text (WB-28)
pub const PASTE_READY_TEXT: &str = "\n\nPASTE-READY ENTITY TEXT. The GM wants text to paste straight into a world entity, not an analysis. Write each field in its own fenced block: ```nd-text field: name, then ```nd-text field: summary, then ```nd-text field: description (the full text), and one block per other field the GM asked for (use the template's field names). Write in the voice of this world and in the language the GM wrote to you (Russian if they wrote Russian). The name is plain text; the summary is one or two plain sentences, no markdown. No citation marks ([S1], [[...]]), no bracket labels ([Proposed], [Open], [Inferred]), no quotes of the evidence, no comments about the text. Use what the world already says; where it says nothing, invent in keeping with it and do not mark the invention inside the text. Anything you are unsure of, any open question and any choice the GM should make goes into a last block ```nd-text field: notes (\"Notes for you\"), never into the text itself.";
/// (SM-13) Added only when the turn may ask, and only when it may offer takes
const ASK_FIRST_SENTENCE: &str = " If you need answers from the GM before you can write, ask the questions first and write the blocks after.";
const VARIANTS_SENTENCE: &str = " If you offer variants, every variant holds its own complete set of blocks.";

/// How the description is laid out (WB-41): the choice next to "Write as entity text"
pub const FORMAT_STRUCTURED: &str = "structured";
pub const FORMAT_PLAIN: &str = "plain";
pub const FORMAT_SHORT: &str = "short";
pub const FORMATS: [&str; 3] = [FORMAT_STRUCTURED, FORMAT_PLAIN, FORMAT_SHORT];

/// (SM-15) The short form of the shared part, for small and compact models
const PASTE_SHORT: &str = "\n\nPASTE-READY ENTITY TEXT. Write text to paste into an entity, one fenced block per field: ```nd-text field: name, ```nd-text field: summary (one or two plain sentences), ```nd-text field: description (the full text), and one per other field asked for. Use the world's voice and the GM's language; no [S1] marks, [[links]], [Proposed]-style labels or comments. Keep the world's facts; invent only what fits them. Doubts and questions go into a last block ```nd-text field: notes, never into the text.";

/// What entity pages render (the same renderer as `nd_render::md::render_md`): CommonMark with tables and strikethrough; raw HTML is shown as text. Names of other
/// entities link by themselves when the page is shown, so the text just spells them.
const SYNTAX: &str = "\n\nDESCRIPTION FORMAT (markdown, written for how entity pages render it). Allowed: # and ## headings, short paragraphs of 3 to 5 sentences (never a wall of text), **bold** for key terms and names, *italics* for the tagline and flavour, - bullet lists and 1. numbered lists (steps, ranks, members, hooks), tables with a header row for stats and comparisons, --- between the header and the body, > for an in-world quote. Not allowed: HTML, code fences, [[links]], footnotes, task lists, images. Write other entities' names plainly: the page links them by itself. Use the layout below for this kind of entity (change a label to fit; a section may carry the name, as in \"What Karlund holds\"); drop a section that has nothing to say.\n";

const SYNTAX_SHORT: &str = "\n\nDESCRIPTION FORMAT (markdown; no HTML or code). Use this layout and drop what has nothing to say:\n";

const PLAIN_TEXT: &str = "\n\nDESCRIPTION FORMAT: plain prose in short paragraphs (3 to 5 sentences each, a blank line between), no headings, lists, tables or bold.";
const SHORT_TEXT: &str = "\n\nDESCRIPTION FORMAT: short. One tagline sentence in italics, then one paragraph of 3 to 5 sentences, then at most 3 bullet points of hooks. No headings.";

/// The layout every AI-written description follows: `# Name`, one summary line in italics, a facts line of bold labels joined by " · ", a divider, then `##`
/// sections. One row per kind group: the labels and section names that fit it, in English and Russian. The last section is always the way into play.
struct Shape {
    group: &'static str,
    facts: [&'static [&'static str]; 2],
    /// situation, what it holds, key figure, relations, plot
    sections: [[&'static str; 5]; 2],
}

const SHAPES: [Shape; 8] = [
    Shape { group: "location", facts: [&["Where", "Ruler", "Status"], &["Где", "Правитель", "Статус"]], sections: [
        ["Situation", "What the place holds", "Key figure", "Relations", "Where the plot could enter"],
        ["Положение дел", "Что здесь есть", "Ключевая фигура", "Отношения", "Где может начаться сюжет"]] },
    Shape { group: "character", facts: [&["Role", "Affiliation", "Status"], &["Роль", "С кем", "Статус"]], sections: [
        ["Situation", "What they hold", "Manner and look", "Relations", "Where the plot could enter"],
        ["Положение дел", "Что у него в руках", "Облик и манера", "Отношения", "Где может начаться сюжет"]] },
    Shape { group: "faction", facts: [&["Type", "Leader", "Base"], &["Тип", "Глава", "База"]], sections: [
        ["Situation", "What the faction holds", "Key figure", "Relations", "Where the plot could enter"],
        ["Положение дел", "Что держит фракция", "Ключевая фигура", "Отношения", "Где может начаться сюжет"]] },
    Shape { group: "item", facts: [&["Type", "Rarity", "Held by"], &["Тип", "Редкость", "У кого"]], sections: [
        ["Situation", "What it does", "Who made and held it", "Relations", "Where the plot could enter"],
        ["Положение дел", "Что он делает", "Кто сделал и хранил", "Отношения", "Где может начаться сюжет"]] },
    Shape { group: "creature", facts: [&["Kind", "Habitat", "Danger"], &["Вид", "Обитает", "Угроза"]], sections: [
        ["Situation", "What it can do", "Lair and signs", "Relations", "Where the plot could enter"],
        ["Положение дел", "Что оно умеет", "Логово и следы", "Отношения", "Где может начаться сюжет"]] },
    Shape { group: "quest", facts: [&["Giver", "Where", "Reward", "Status"], &["Заказчик", "Где", "Награда", "Статус"]], sections: [
        ["Situation", "Steps", "Key figure", "Complications", "Where the plot could turn"],
        ["Положение дел", "Шаги", "Ключевая фигура", "Осложнения", "Где сюжет может повернуть"]] },
    Shape { group: "event", facts: [&["When", "Where", "Who"], &["Когда", "Где", "Кто"]], sections: [
        ["Situation", "What changed", "Key figure", "Relations", "Where the plot could enter"],
        ["Что произошло", "Что изменилось", "Ключевая фигура", "Отношения", "Где может начаться сюжет"]] },
    Shape { group: "lore", facts: [&["Topic", "Scope", "Status"], &["Тема", "Охват", "Статус"]], sections: [
        ["Situation", "What it holds", "Key figure", "Relations", "Where the plot could enter"],
        ["Положение дел", "Что в этом кроется", "Ключевая фигура", "Отношения", "Где может начаться сюжет"]] },
];

/// Said wherever a description is asked for: models like to end with a report on their own work
pub const NO_NOTES: &str = "No notes on what you invented or kept.";

fn shape(kind_or_request: &str) -> &'static Shape {
    let group = kind_group(kind_or_request);
    SHAPES.iter().find(|s| s.group == group).unwrap_or(&SHAPES[SHAPES.len() - 1])
}

/// Which of the five sections a text of `words` has: a short one gets fewer (0 = no length target: all of them)
fn chosen(words: i64) -> &'static [usize] {
    match words {
        1..=150 => &[0, 4],
        151..=350 => &[0, 3, 4],
        _ => &[0, 1, 2, 3, 4],
    }
}

fn facts_line(s: &Shape, ru: usize) -> String {
    s.facts[ru].iter().map(|f| format!("**{f}:** …")).collect::<Vec<_>>().join(" · ")
}

/// The layout as a filled-in outline, for the kind (or the words of a request) in the language, with fewer sections for a short text
pub fn skeleton(kind_or_request: &str, russian: bool, words: i64) -> String {
    let (s, ru) = (shape(kind_or_request), usize::from(russian));
    let mut out = format!("# {{Name}}\n*{}*\n\n{}\n\n---", ["One-line summary.", "Суть одной строкой."][ru], facts_line(s, ru));
    for &i in chosen(words) {
        out.push_str(&format!("\n\n## {}\n{}", s.sections[ru][i], match i { 1 | 4 => "- …", 3 => "- **Name** — …", _ => "…" }));
    }
    out
}

/// The same layout in one line, for prompts that only have room for that (drafts, batch, field help)
pub fn layout_line(kind_or_request: &str, russian: bool, words: i64) -> String {
    let (s, ru) = (shape(kind_or_request), usize::from(russian));
    let sections = chosen(words).iter().map(|&i| s.sections[ru][i]).collect::<Vec<_>>().join("; ");
    format!("\nBODY LAYOUT: `# {{Name}}`, *summary*, {}, `---`, then `##`: {sections}. {NO_NOTES}", facts_line(s, ru))
}

/// A description that has sections also opens with its name heading (for the writers that give the name on its own)
pub fn titled(body: &str, name: &str) -> String {
    let body = body.trim();
    if name.trim().is_empty() || body.starts_with("# ") || !format!("\n{body}").contains("\n## ") {
        return body.to_string();
    }
    format!("# {}\n{body}", name.trim())
}

const REPORT_LABELS: [&str; 22] = [
    "invented", "kept", "added", "changed", "removed", "omitted", "assumed", "left out", "not included", "deliberately absent", "deliberately omitted", "intentionally omitted",
    "придумано", "выдумано", "добавлено", "сохранено", "изменено", "опущено", "не включено", "намеренно отсутствует", "намеренно не включено", "намеренно опущено",
];

/// The report label a line or clause opens with ("invented: …", "Kept (from the lore): …")
fn report_label(clause: &str) -> Option<&'static str> {
    let low = clause.trim().trim_start_matches(['-', '*', '•', '(', '_', ' ']).replace("**", "").to_lowercase();
    let (head, _) = low.split_once(':')?;
    let head = head.split('(').next().unwrap_or("").trim();
    REPORT_LABELS.iter().copied().find(|l| *l == head)
}

/// Is this whole text a model's report on its own work, and nothing else? Every line must be a labelled one (or a list under one), and there must be two
/// different labels (or one that only a model writes, "deliberately absent"). Anything less clear is left alone.
pub fn is_self_report(text: &str) -> bool {
    let mut labels: Vec<&str> = Vec::new();
    let (mut listing, mut first) = (false, true);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let low = line.trim_matches(['*', '_', '#', ' ']).to_lowercase();
        if first && matches!(low.as_str(), "notes:" | "author's notes:" | "заметки:") {
            continue;
        }
        first = false;
        if report_label(line).is_some() {
            labels.extend(line.split(';').filter_map(report_label));
            listing = line.trim_end_matches(['*', ' ']).ends_with(':');
        } else if !(listing && (line.starts_with(['-', '*', '•']) || line.starts_with(|c: char| c.is_ascii_digit()))) {
            return false;
        }
    }
    let only_a_model = labels.iter().any(|l| l.starts_with("deliberately") || l.starts_with("намеренно"));
    labels.sort_unstable();
    labels.dedup();
    labels.len() >= 2 || only_a_model
}

/// A model's answer without the report it put after the text: a last `[gmonly]` block (or last paragraph) that is clearly one, or the whole text when it is
/// one. A block that says anything else stays, and so does everything before the end: the GM's own secrets are never touched.
pub fn strip_self_report(text: &str) -> String {
    let t = text.trim_end();
    if is_self_report(t) {
        return String::new();
    }
    let low = t.to_ascii_lowercase();
    if let Some(at) = low.rfind("[gmonly]") {
        let inner = &t[at + "[gmonly]".len()..];
        let inner_low = inner.to_ascii_lowercase();
        let inner = match inner_low.find("[/gmonly]") {
            Some(end) if inner_low[end + "[/gmonly]".len()..].trim().is_empty() => Some(&inner[..end]),
            Some(_) => None,
            None => Some(inner),
        };
        if inner.is_some_and(is_self_report) {
            return strip_self_report(t[..at].trim_end());
        }
        return text.to_string();
    }
    match t.rfind("\n\n") {
        Some(at) if is_self_report(&t[at..]) => t[..at].trim_end().to_string(),
        _ => text.to_string(),
    }
}

/// The layout group of a kind name or of words in a request (English and Russian): character, location, faction, item, creature, quest, event, or lore
pub fn kind_group(text: &str) -> &'static str {
    let t = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    if has(&["quest", "mission", "квест", "задани"]) { "quest" }
    else if has(&["creature", "monster", "beast", "существ", "монстр", "зверь"]) { "creature" }
    else if has(&["faction", "organi", "guild", "order", "clan", "фракци", "организаци", "гильд", "орден", "клан"]) { "faction" }
    else if has(&["location", "place", "city", "town", "village", "tavern", "barracks", "district", "region", "room", "локаци", "место", "город", "деревн", "таверн", "казарм", "район", "регион"]) { "location" }
    else if has(&["item", "weapon", "artifact", "artefact", "armor", "armour", "предмет", "оружи", "артефакт", "доспех"]) { "item" }
    else if has(&["event", "battle", "war", "событи", "битв", "войн"]) { "event" }
    else if has(&["character", "npc", "person", "deity", "god", "персонаж", "нпс", "божеств", "бог "]) { "character" }
    else { "lore" }
}

/// The whole paste-ready prompt: the shared part, then the layout for `format` (and, when structured, the one for this kind). `kind` is the GM's pick or words from
/// their request; `request` is used when no kind was picked. `asks`: this turn may ask the GM; `takes`: it may offer several takes. `words`: the length
/// target (0 = none); the request's own language picks the headings.
#[allow(clippy::too_many_arguments)]
pub fn prompt(kind: &str, request: &str, format: &str, asks: bool, takes: bool, short: bool, words: i64) -> String {
    let mut out = String::from(if short { PASTE_SHORT } else { PASTE_READY_TEXT });
    if asks { out.push_str(ASK_FIRST_SENTENCE); }
    if takes { out.push_str(VARIANTS_SENTENCE); }
    match format {
        FORMAT_PLAIN => out.push_str(PLAIN_TEXT),
        FORMAT_SHORT => out.push_str(SHORT_TEXT),
        _ => {
            out.push_str(if short { SYNTAX_SHORT } else { SYNTAX });
            out.push_str(&skeleton(if kind.trim().is_empty() { request } else { kind }, super::tune::is_russian(request), words));
        }
    }
    out.push('\n');
    out.push_str(NO_NOTES);
    out
}

/// Words that make a request ask for entity text (written or described, for an entity of this kind)
const VERBS: &[&str] = &["write", "draft", "describe", "compose", "rewrite", "напиши", "написать", "опиши", "описать", "составь", "придумай", "сочини", "перепиши", "оформи", "сформулируй"];
const NOUNS: &[&str] = &[
    "entity", "character", "npc", "location", "place", "organization", "organisation", "faction", "guild", "creature", "monster", "item", "deity", "event", "description", "summary", "page", "lore", "profile", "bio", "backstory",
    "сущност", "персонаж", "нпс", "локаци", "место", "организаци", "фракци", "гильд", "существ", "монстр", "предмет", "божеств", "событи", "описани", "страниц", "лор", "биограф", "предыстори", "арен",
];

/// The words of a message, lower-cased
pub(crate) fn words(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

/// Russian words that start like a noun of the list and mean something else (lord, rent)
const NOT_NOUNS: &[&str] = &["лорд", "аренд"];

/// Is `word` this verb or noun? A Russian entry is a stem; an English one is the whole word or a regular form of it, so "place" is not "replace".
fn is_form(word: &str, base: &str, verb: bool) -> bool {
    if !base.is_ascii() {
        return word.starts_with(base) && !NOT_NOUNS.iter().any(|n| word.starts_with(n));
    }
    if base.strip_suffix('y').is_some_and(|stem| word.strip_suffix("ies") == Some(stem)) {
        return true;
    }
    word.strip_prefix(base).is_some_and(|rest| match rest { "" | "s" => true, "d" | "ed" => verb, "es" => !verb, _ => false })
}

/// Does this message ask for entity text? (English and Russian; the page's "Write as entity text" switch is the other way in)
pub fn wants_entity_text(text: &str) -> bool {
    let words = words(text);
    let any = |list: &[&str], verb: bool| words.iter().any(|w| list.iter().any(|base| is_form(w, base, verb)));
    any(VERBS, true) && any(NOUNS, false)
}

/// Does the message ask for options to choose from? (SM-12: small models get the inline-variants rules only then)
pub(crate) fn wants_options(text: &str) -> bool {
    words(text).iter().any(|w| matches!(w.as_str(), "takes" | "versions") || ["variant", "alternative", "вариант", "альтернатив"].iter().any(|s| w.starts_with(s)) || (w.starts_with("option") && !w.starts_with("optional")))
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

/// `[gmonly]` (and `[spoiler]`) hide what follows: they are not labels, and removing one would show a secret to the players
fn is_hiding_tag(found: &str) -> bool {
    let low = found.to_lowercase();
    low.contains("gmonly") || low.contains("spoiler")
}

/// Remove what leaked into a paste-ready block: evidence chips and citation marks, bracket labels, and bold marks that no longer pair up.
pub fn clean_paste_text(text: &str) -> String {
    let p = patterns();
    let mut s = p.chip.replace_all(text, "").into_owned();
    s = p.bold_label.replace_all(&s, |c: &regex::Captures| if is_hiding_tag(&c[0]) { c[0].to_string() } else { String::new() }).into_owned();
    s = p.cite.replace_all(&s, "").into_owned();
    // (a label followed by "(" is the start of a link and stays)
    s = p.label.replace_all(&s, |c: &regex::Captures| if c.get(1).is_some() || is_hiding_tag(&c[0]) { c[0].to_string() } else { String::new() }).into_owned();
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
    // the notes block is where the model is meant to talk about its work
    let mut notes = false;
    let finished = |body: &[&str], notes: bool| { let c = clean_paste_text(&body.join("\n")); if notes { c } else { strip_self_report(&c) } };
    for line in answer.split('\n') {
        let t = line.trim_start();
        match inside.as_mut() {
            Some(body) if t.trim_end() == "```" => {
                out.push(finished(body, notes));
                out.push(line.to_string());
                inside = None;
            }
            Some(body) => body.push(line),
            None => {
                out.push(line.to_string());
                if let Some(field) = t.strip_prefix("```").and_then(field_of) {
                    notes = field == NOTES_FIELD;
                    inside = Some(Vec::new());
                }
            }
        }
    }
    if let Some(body) = inside {
        out.push(finished(&body, notes));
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

    /// A realistic structured answer in the Arena entity-page style: every construct the entity renderer supports
    const GOLDEN: &str = "```nd-text field: name\nThe Arena\n```\n\n```nd-text field: summary\nA pit under Lattis where duels are fought at dusk.\n```\n\n```nd-text field: description\n# The Arena\n*Blood, coin and a crowd that never sleeps.*\n\n**Type:** Location · **Region:** Lattis · **Status:** Open\n\n---\n\n## Overview\nThe **Arena** lies under Lattis. It is run by the guild and fed by wagers.\n\nFights start at dusk.\n\n## How it works\n1. Fighters sign the ledger.\n2. The crowd bets.\n- **Rule:** no blades at the gate\n\n## Ranks\n| Rank | Purse |\n|---|---|\n| Pit | 2 sp |\n| Gold | 20 gp |\n\n> \"Dusk comes, and the sand drinks.\" — a regular\n\nSee [the map](/map).\n```";

    #[test]
    fn a_structured_answer_keeps_every_markdown_construct() {
        let c = clean_answer(GOLDEN);
        assert_eq!(c, GOLDEN, "nothing legitimate is stripped");
        let b = blocks(&c);
        assert_eq!(b.len(), 3);
        assert!(b[2].1.starts_with("# The Arena\n*Blood, coin") && b[2].1.contains("| Pit | 2 sp |") && b[2].1.contains("\n---\n") && b[2].1.contains("> \"Dusk"), "{}", b[2].1);
    }

    #[test]
    fn artifacts_inside_structured_text_still_go() {
        let dirty = GOLDEN.replace("## Overview", "## Overview **[Proposed]**").replace("The **Arena** lies", "The **Arena lies").replace("Fights start at dusk.", "Fights start at dusk [S2]. [Open]");
        let c = clean_answer(&dirty);
        assert!(c.contains("## Overview\n") && !c.contains("[Proposed]") && !c.contains("[S2]") && !c.contains("[Open]"), "{c}");
        assert!(c.contains("The Arena lies under Lattis."), "an unpaired ** goes, the line stays: {c}");
        assert!(c.contains("| Pit | 2 sp |") && c.contains("1. Fighters sign the ledger.") && c.contains("[the map](/map)"), "{c}");
        assert!(c.contains("Fights start at dusk."), "{c}");
    }

    #[test]
    fn the_renderer_the_entity_page_uses_renders_the_golden_sample() {
        // the same function the entity page uses (nd_render::md::render_md): every construct of the layout becomes its element
        let body = blocks(GOLDEN)[2].1.clone();
        let html = nd_render::md::render_md(&body);
        for tag in ["<h1>The Arena</h1>", "<h2>Overview</h2>", "<em>Blood, coin and a crowd that never sleeps.</em>", "<strong>Type:</strong>", "<hr", "<ol>", "<ul>", "<table>", "<th>Rank</th>", "<blockquote>", "<a href=\"/map\">"] {
            assert!(html.contains(tag), "{tag} missing in {html}");
        }
        assert!(!html.contains("&lt;"), "nothing was escaped away: {html}");
    }

    #[test]
    fn every_skeleton_only_uses_what_the_renderer_supports() {
        for kind in ["character", "location", "faction", "item", "creature", "quest", "event", "lore"] {
            for ru in [false, true] {
                let sk = skeleton(kind, ru, 0);
                assert!(sk.chars().count() < 520, "{kind} stays short for small models: {}", sk.chars().count());
                let html = nd_render::md::render_md(&sk);
                assert!(html.contains("<h1>") && html.contains("<h2>") && html.contains("<hr") && html.contains("<em>") && html.contains("<strong>"), "{kind}: {html}");
                assert_eq!(sk.matches("\n## ").count(), 5, "{sk}");
                assert!(sk.contains(" · ") && !sk.contains("```") && !sk.contains("[[") && !sk.contains('<'), "{kind}");
                let line = layout_line(kind, ru, 0);
                assert!(line.chars().count() < 420 && line.ends_with(NO_NOTES), "{}: {line}", line.chars().count());
            }
        }
        let ru = skeleton("локация", true, 0);
        for part in ["**Где:**", "**Правитель:**", "## Положение дел", "## Что здесь есть", "## Отношения", "## Где может начаться сюжет"] {
            assert!(ru.contains(part), "{part}: {ru}");
        }
        assert!(skeleton("Гильдия воров", false, 0).contains("**Leader:**"));
        assert!(skeleton("something else", false, 0).contains("**Topic:**"));
        // a short text has fewer sections, and always the way into play
        for (words, n) in [(100, 2), (250, 3), (600, 5)] {
            let sk = skeleton("location", false, words);
            assert_eq!(sk.matches("\n## ").count(), n, "{words}: {sk}");
            assert!(sk.contains("## Where the plot could enter"), "{sk}");
        }
    }

    #[test]
    fn every_entity_text_prompt_has_the_layout_and_forbids_a_report() {
        for short in [false, true] {
            let p = prompt("", "Опиши город Карлунд", FORMAT_STRUCTURED, false, false, short, 0);
            assert!(p.contains("## Положение дел") && p.ends_with(NO_NOTES), "{p}");
            assert!(prompt("location", "Describe Karlund", FORMAT_PLAIN, false, false, short, 0).ends_with(NO_NOTES));
        }
    }

    #[test]
    fn a_report_after_the_text_goes_and_secrets_stay() {
        let text = "# Karlund\n*A city.*\n\n## Situation\nIt grows.";
        for tail in [
            "[gmonly]\ninvented: the mayor; kept: the harbour; deliberately absent: dates\n[/gmonly]",
            "[gmonly] Invented: the mayor; deliberately absent: dates [/gmonly]",
            "[GMONLY]\n**Notes:**\n- **Invented:**\n- the mayor\n- Kept: the harbour\n[/GMONLY]",
            "[gmonly]\nПридумано: мэр; сохранено: гавань\n[/gmonly]",
            "[gmonly]\ninvented: x; kept: y",
            "Invented: the mayor; kept: the harbour.",
        ] {
            assert_eq!(strip_self_report(&format!("{text}\n\n{tail}")), text, "{tail}");
        }
        for keep in [
            "[gmonly]\nThe mayor sells maps.\n[/gmonly]",
            "[gmonly]\ninvented: the mayor; kept: the harbour\nThe mayor sells maps.\n[/gmonly]",
            "[gmonly]\nKept: a key under the altar.\n[/gmonly]",
            "[gmonly]\ninvented: x; kept: y\n[/gmonly]\n\nAnd more text.",
        ] {
            let whole = format!("{text}\n\n{keep}");
            assert_eq!(strip_self_report(&whole), whole, "{keep}");
        }
        // the GM's own block before the report stays
        let own = format!("{text}\n\n[gmonly]\nHe sells names.\n[/gmonly]");
        assert_eq!(strip_self_report(&format!("{own}\n\n[gmonly]\ninvented: a; added: b\n[/gmonly]")), own);
        // in an answer, the description loses it and the notes block keeps what it says
        let answer = "```nd-text field: description\nText.\n\n[gmonly]\ninvented: a; kept: b\n[/gmonly]\n```\n```nd-text field: notes\nInvented: a; kept: b\n```";
        let clean = clean_answer(answer);
        assert!(clean.starts_with("```nd-text field: description\nText.\n```") && clean.contains("Invented: a; kept: b"), "{clean}");
    }

    #[test]
    fn the_cleaner_keeps_the_tags_that_hide_secrets() {
        let text = "Open.\n\n[gmonly]\nHe sells names.\n[/gmonly]";
        assert_eq!(clean_paste_text(text), text);
    }

    #[test]
    fn a_description_with_sections_gets_its_name_heading_once() {
        assert_eq!(titled("*x*\n\n## Situation\ny", "Karlund"), "# Karlund\n*x*\n\n## Situation\ny");
        assert_eq!(titled("# Karlund\n## Situation", "Karlund"), "# Karlund\n## Situation");
        assert_eq!(titled("Just prose.", "Karlund"), "Just prose.");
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
        // (SM-12) whole words and stems, not pieces of other words
        for t in ["Replace the word in that sentence and rewrite it", "How do we prevent this? Write it down", "Draft the eventual plan", "напиши, где арендовать лодку", "напиши письмо лорду", "write about biology"] {
            assert!(!wants_entity_text(t), "{t}");
        }
        for t in ["describes two factions", "rewritten? no: rewrite the pages", "write summaries of the entities", "drafted places"] {
            assert!(wants_entity_text(t), "{t}");
        }
    }

    #[test]
    fn requests_for_options_are_recognised() {
        for t in ["give me two options", "Three variants of the name", "any alternatives?", "дай несколько вариантов", "two takes please"] {
            assert!(wants_options(t), "{t}");
        }
        for t in ["Who rules the north gate?", "Is the tax optional?", "it takes a week"] {
            assert_eq!(wants_options(t), t == "it takes a week", "{t}");
        }
    }
}
