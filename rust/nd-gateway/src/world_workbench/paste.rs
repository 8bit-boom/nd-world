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
const SYNTAX: &str = "\n\nDESCRIPTION FORMAT (markdown, written for how entity pages render it). Allowed: # and ## headings, short paragraphs of 3 to 5 sentences (never a wall of text), **bold** for key terms and names, *italics* for the tagline and flavour, - bullet lists and 1. numbered lists (steps, ranks, members, hooks), tables with a header row for stats and comparisons, --- between the header and the body, > for an in-world quote. Not allowed: HTML, code fences, [[links]], footnotes, task lists, images. Write other entities' names plainly: the page links them by itself. Use the layout below for this kind of entity; drop a section that has nothing to say rather than padding it.\n";

const SYNTAX_SHORT: &str = "\n\nDESCRIPTION FORMAT (markdown: headings, short paragraphs, lists, tables; no HTML or code). Use this layout and drop what has nothing to say:\n";

const PLAIN_TEXT: &str = "\n\nDESCRIPTION FORMAT: plain prose in short paragraphs (3 to 5 sentences each, a blank line between), no headings, lists, tables or bold.";
const SHORT_TEXT: &str = "\n\nDESCRIPTION FORMAT: short. One tagline sentence in italics, then one paragraph of 3 to 5 sentences, then at most 3 bullet points of hooks. No headings.";

pub const SKELETON_CHARACTER: &str = "# {Name}\n*One-line tagline.*\n\n**Role:** … · **Affiliation:** … · **Status:** …\n\n---\n\n## Overview\nWho they are and what they want (2 short paragraphs).\n\n## Manner and look\n- **Look:** …\n- **Voice:** …\n\n## Ties\n- **Name** — relation\n\n## Secrets and hooks\n1. …\n\n> \"A line they would say.\"";
pub const SKELETON_LOCATION: &str = "# {Name}\n*One-line tagline.*\n\n**Type:** … · **Region:** … · **Status:** …\n\n---\n\n## Overview\nWhat it is and how it feels (2 short paragraphs).\n\n## How it works\n- who runs it, what happens here, the rules of the place\n\n## People and places\n- **Name** — role or what it is\n\n## Open questions\n- hooks the GM can pick up";
pub const SKELETON_FACTION: &str = "# {Name}\n*One-line tagline.*\n\n**Type:** … · **Leader:** … · **Base:** … · **Standing:** …\n\n---\n\n## Overview\nWhat they want and how they act (2 short paragraphs).\n\n## Structure\n| Rank | Role | Known holder |\n|---|---|---|\n| … | … | … |\n\n## Allies and enemies\n- **Name** — why\n\n## Hooks\n1. …";
pub const SKELETON_ITEM: &str = "# {Name}\n*One-line tagline.*\n\n**Type:** … · **Rarity:** … · **Held by:** …\n\n---\n\n## What it is\nLook and feel (1 short paragraph).\n\n## What it does\n- effect, cost, limits\n\n## History\nWho made it and who had it (1 short paragraph).\n\n## Hooks\n1. …";
pub const SKELETON_CREATURE: &str = "# {Name}\n*One-line tagline.*\n\n**Kind:** … · **Habitat:** … · **Danger:** …\n\n---\n\n## Overview\nLook, behaviour, what it wants (2 short paragraphs).\n\n## Abilities\n- **Name** — what it does\n\n## Lair and signs\n- where it lives, what it leaves behind\n\n## Encounters\n1. …";
pub const SKELETON_QUEST: &str = "# {Name}\n*One-line tagline.*\n\n**Giver:** … · **Where:** … · **Reward:** … · **Status:** …\n\n---\n\n## Situation\nWhat is wrong and why now (1 to 2 short paragraphs).\n\n## Steps\n1. …\n2. …\n\n## Complications\n- twists and who gets in the way\n\n## Outcomes\n- success / failure / something else";
pub const SKELETON_EVENT: &str = "# {Name}\n*One-line tagline.*\n\n**When:** … · **Where:** … · **Who:** …\n\n---\n\n## What happened\nThe event in 2 short paragraphs.\n\n## Timeline\n1. **When** — what\n\n## Consequences\n- who is affected and how\n\n## Open questions\n- what nobody knows yet";
pub const SKELETON_LORE: &str = "# {Name}\n*One-line tagline.*\n\n**Topic:** … · **Scope:** … · **Status:** …\n\n---\n\n## Overview\nThe idea in 2 short paragraphs.\n\n## How it works\n- the rules, the customs, the limits\n\n## Who is involved\n- **Name** — part they play\n\n## Open questions\n- what the GM still has to decide";

/// The layout for one kind of entity (anything that is not a known kind gets the general lore layout)
pub fn skeleton_for(kind: &str) -> &'static str {
    match kind_group(kind) {
        "character" => SKELETON_CHARACTER,
        "location" => SKELETON_LOCATION,
        "faction" => SKELETON_FACTION,
        "item" => SKELETON_ITEM,
        "creature" => SKELETON_CREATURE,
        "quest" => SKELETON_QUEST,
        "event" => SKELETON_EVENT,
        _ => SKELETON_LORE,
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
/// their request; `request` is used when no kind was picked. `asks`: this turn may ask the GM; `takes`: it may offer several takes.
pub fn prompt(kind: &str, request: &str, format: &str, asks: bool, takes: bool, short: bool) -> String {
    let mut out = String::from(if short { PASTE_SHORT } else { PASTE_READY_TEXT });
    if asks { out.push_str(ASK_FIRST_SENTENCE); }
    if takes { out.push_str(VARIANTS_SENTENCE); }
    match format {
        FORMAT_PLAIN => out.push_str(PLAIN_TEXT),
        FORMAT_SHORT => out.push_str(SHORT_TEXT),
        _ => {
            out.push_str(if short { SYNTAX_SHORT } else { SYNTAX });
            out.push_str(skeleton_for(if kind.trim().is_empty() { request } else { kind }));
        }
    }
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
        for (k, sk) in [("character", SKELETON_CHARACTER), ("location", SKELETON_LOCATION), ("faction", SKELETON_FACTION), ("item", SKELETON_ITEM), ("creature", SKELETON_CREATURE), ("quest", SKELETON_QUEST), ("event", SKELETON_EVENT), ("lore", SKELETON_LORE)] {
            assert!(sk.chars().count() < 520, "{k} stays short for small models: {}", sk.chars().count());
            let html = nd_render::md::render_md(sk);
            assert!(html.contains("<h1>") && html.contains("<h2>") && html.contains("<hr"), "{k}: {html}");
            assert!(!sk.contains("```") && !sk.contains("[[") && !sk.contains('<'), "{k}");
        }
        assert_eq!(skeleton_for("faction"), SKELETON_FACTION);
        assert_eq!(skeleton_for("Гильдия воров"), SKELETON_FACTION);
        assert_eq!(skeleton_for("казармы, локация"), SKELETON_LOCATION);
        assert_eq!(skeleton_for("something else"), SKELETON_LORE);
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
