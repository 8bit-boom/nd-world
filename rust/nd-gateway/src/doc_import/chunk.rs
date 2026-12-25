//! Cutting extracted text into parts that fit the model's window (docs/DOCUMENT_IMPORT.md, "Chunking").
//!
//! A part is sized from the real window (`context::window_for`: what Studio reports, else 16k) after the system text, the options, the thinking room and the
//! answer have been paid for: the answer repeats most of what it reads (bodies keep the author's wording), so a part may be about half of what is left.
//! Parts are cut at the headings and paragraphs the extractor found, a section longer than a part is split at paragraph / sentence ends, and each part after
//! the first repeats the end of the one before it, marked as context, so an entry that straddles a cut is still read whole by one of them. The same text
//! with the same options always gives the same parts, which is what lets a stopped job continue from the parts it already finished.

use super::text::Segment;
use serde::{Deserialize, Serialize};

/// Tokens the system text, the options block and the closing reminder take, by estimate.
pub const PROMPT_TOKENS: i64 = 1_700;
/// Smallest and largest part, in tokens of document text.
pub const MIN_TOKENS: i64 = 350;
pub const MAX_TOKENS: i64 = 6_000;
/// (LM-17) The largest part for a Large model with a wide window, only while the answer (which repeats most of it) still fits
pub const MAX_TOKENS_WIDE: i64 = 12_000;

/// How the GM wants the document split into entries.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Split {
    /// the model decides
    Ai,
    /// every heading is one entry
    Heading,
    /// every top-level list item or table row is one entry
    List,
}

impl Split {
    pub fn from_str(s: &str) -> Split {
        match s {
            "heading" => Split::Heading,
            "list" => Split::List,
            _ => Split::Ai,
        }
    }
}

/// Tokens of document text one part may hold for a window of `window` tokens and a thinking room of `think_room`.
pub fn part_tokens(window: i64, think_room: i64) -> i64 {
    part_tokens_capped(window, think_room, MAX_TOKENS)
}

fn part_tokens_capped(window: i64, think_room: i64, cap: i64) -> i64 {
    let left = window - PROMPT_TOKENS - 400 - think_room;
    (left * 10 / 19).clamp(MIN_TOKENS, cap.max(MIN_TOKENS))
}

/// The cap for a wide model: the answer (about 1,200 tokens more than the part) and the thinking must fit the longest answer asked for.
pub fn wide_cap(think_room: i64) -> i64 {
    (crate::ai_stats::answer::HARD_CAP - 1_200 - think_room).clamp(MAX_TOKENS, MAX_TOKENS_WIDE)
}

/// The document outline sent as context with every part (docs/IMPORT_PLAN.md IM-21): at most this many heading paths and this many tokens.
pub const OUTLINE_MAX_LINES: usize = 60;
pub const OUTLINE_MAX_TOKENS: i64 = 400;

/// The heading paths of a document, one per line ("Harbor > Crew"), in reading order and without repeats, cut at [`OUTLINE_MAX_LINES`] lines or
/// [`OUTLINE_MAX_TOKENS`] tokens with a closing "… and N more headings". Empty when the document has fewer than two headings (nothing to orient by).
pub fn outline_of(segs: &[Segment]) -> String {
    let mut paths: Vec<String> = Vec::new();
    for s in segs.iter().filter(|s| s.level > 0 && !s.path.is_empty()) {
        let p = s.path.join(" > ");
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    if paths.len() < 2 {
        return String::new();
    }
    let total = paths.len();
    let mut lines: Vec<String> = Vec::new();
    let mut tokens = 0;
    for p in paths {
        let line: String = p.chars().take(160).collect();
        let t = crate::long_io::est(&line) + 1;
        if lines.len() >= OUTLINE_MAX_LINES - 1 && total > OUTLINE_MAX_LINES || tokens + t > OUTLINE_MAX_TOKENS - 12 {
            break;
        }
        tokens += t;
        lines.push(line);
    }
    if lines.len() < total {
        lines.push(format!("… and {} more headings", total - lines.len()));
    }
    lines.join("\n")
}

/// [`part_tokens`] for a document that sends `outline` with every part: the outline's tokens are paid for before the part text.
pub fn part_tokens_for(window: i64, think_room: i64, outline: &str, cap: i64) -> i64 {
    part_tokens_capped(window, think_room + crate::long_io::est(outline), if cap > 0 { cap } else { MAX_TOKENS })
}

/// One part of one file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Chunk {
    /// position among all the job's parts
    pub idx: usize,
    /// which file of the job
    pub file: usize,
    /// the text sent (the repeated end of the previous part first, when there is one)
    pub text: String,
    /// how much of `text` is that repeated context
    pub context_chars: usize,
    /// "Harbor > Docks, pages 3–4": where this part is, for the progress line and the sources
    pub label: String,
    pub path: Vec<String>,
    pub page: Option<u32>,
    pub page_end: Option<u32>,
    /// where each piece of the part begins in `text`: (character offset, its heading path, its page); how a proposal is placed in the document
    #[serde(default)]
    pub marks: Vec<Mark>,
}

/// The start of one piece inside a part.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Mark {
    pub at: usize,
    pub path: Vec<String>,
    pub page: Option<u32>,
}

impl Chunk {
    /// The piece that holds character offset `at` of the part's text.
    pub fn mark_at(&self, at: usize) -> Option<&Mark> {
        self.marks.iter().rev().find(|m| m.at <= at).or_else(|| self.marks.first())
    }
}

fn page_label(a: Option<u32>, b: Option<u32>) -> String {
    match (a, b) {
        (Some(a), Some(b)) if a != b => format!("pages {a}–{b}"),
        (Some(a), _) => format!("page {a}"),
        _ => String::new(),
    }
}

fn label_of(path: &[String], page: Option<u32>, page_end: Option<u32>) -> String {
    let mut bits = Vec::new();
    if !path.is_empty() {
        bits.push(path.join(" > "));
    }
    let p = page_label(page, page_end);
    if !p.is_empty() {
        bits.push(p);
    }
    bits.join(", ")
}

/// The end of `text` (at most `max` characters), starting at a paragraph or line start when one is near.
fn tail_of(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max {
        return text.to_string();
    }
    let start = chars.len() - max;
    let window: String = chars[start..].iter().collect();
    match window.find("\n\n").or_else(|| window.find('\n')) {
        Some(i) if i < window.len() / 2 => window[i..].trim_start().to_string(),
        _ => window.trim_start().to_string(),
    }
}

/// The parts of one file. `max_chars` is the most document text a part holds (without the repeated context), `overlap` how much of the previous
/// part is repeated. Parts are numbered from `first_idx`.
pub fn chunks_for_file(file: usize, segments: &[Segment], max_chars: usize, overlap: usize, split: Split, first_idx: usize) -> Vec<Chunk> {
    let max_chars = max_chars.max(300);
    // pieces: a segment, or the parts of a segment that is longer than a part
    struct Piece {
        text: String,
        path: Vec<String>,
        page: Option<u32>,
        page_end: Option<u32>,
        heading: bool,
    }
    let mut pieces: Vec<Piece> = Vec::new();
    for s in segments {
        if s.text.chars().count() <= max_chars {
            pieces.push(Piece { text: s.text.clone(), path: s.path.clone(), page: s.page, page_end: s.page_end, heading: s.level > 0 });
        } else {
            for (i, part) in crate::ai::split_chunks(&s.text, max_chars).into_iter().enumerate() {
                pieces.push(Piece { text: part, path: s.path.clone(), page: s.page, page_end: s.page_end, heading: i == 0 && s.level > 0 });
            }
        }
    }
    type Cur = (String, Vec<String>, Option<u32>, Option<u32>, Vec<Mark>);
    let mut out: Vec<Chunk> = Vec::new();
    let mut cur: Option<Cur> = None;
    let mut bodies: Vec<String> = Vec::new();
    let flush = |cur: &mut Option<Cur>, out: &mut Vec<Chunk>, bodies: &mut Vec<String>| {
        if let Some((text, path, page, page_end, marks)) = cur.take() {
            let idx = first_idx + out.len();
            let prev_tail = bodies.last().map(|p| tail_of(p, overlap));
            let (full, ctx) = match prev_tail.filter(|t| overlap > 0 && !t.trim().is_empty()) {
                Some(t) => {
                    let head = "[Repeated from the end of the previous part, for context only:]\n";
                    let tail = "\n[End of the repeated text. The part itself starts here:]\n";
                    (format!("{head}{t}{tail}{text}"), head.chars().count() + t.chars().count() + tail.chars().count())
                }
                None => (text.clone(), 0),
            };
            let marks = marks.into_iter().map(|m| Mark { at: m.at + ctx, ..m }).collect();
            out.push(Chunk { idx, file, text: full, context_chars: ctx, label: label_of(&path, page, page_end), path, page, page_end, marks });
            bodies.push(text);
        }
    };
    for p in pieces {
        let n = p.text.chars().count();
        let cur_n = cur.as_ref().map(|c| c.0.chars().count()).unwrap_or(0);
        // a heading entry per part when the GM asked for one entry per heading: a part never holds two headings of a different section unless both are short
        let new_section = split == Split::Heading && p.heading && cur_n > max_chars / 3;
        if cur.is_some() && (cur_n + n + 1 > max_chars || new_section) {
            flush(&mut cur, &mut out, &mut bodies);
        }
        match cur.as_mut() {
            Some(c) => {
                let at = c.0.chars().count() + 1;
                c.0.push('\n');
                c.0.push_str(&p.text);
                c.3 = p.page_end.or(c.3);
                c.4.push(Mark { at, path: p.path.clone(), page: p.page });
            }
            None => {
                let mark = Mark { at: 0, path: p.path.clone(), page: p.page };
                cur = Some((p.text, p.path, p.page, p.page_end, vec![mark]));
            }
        }
    }
    flush(&mut cur, &mut out, &mut bodies);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(path: &[&str], page: Option<u32>, text: &str, level: u8) -> Segment {
        Segment { text: text.into(), page, page_end: page, path: path.iter().map(|s| s.to_string()).collect(), level }
    }

    #[test]
    fn the_part_size_follows_the_window_and_the_thinking_room() {
        assert_eq!(part_tokens(65_536, 1_500), MAX_TOKENS);
        assert_eq!(part_tokens(2_048, 1_500), MIN_TOKENS);
        let a = part_tokens(8_192, 1_500);
        let b = part_tokens(8_192, 6_000);
        assert!(a > b && b >= MIN_TOKENS, "{a} {b}");
    }

    #[test]
    fn parts_follow_the_sections_and_repeat_the_end_of_the_previous_one() {
        let segs: Vec<Segment> = (1..=6).map(|i| seg(&["Book", &format!("Chapter {i}")], Some(i), &format!("## Chapter {i}\n{}", format!("Sentence number {i} about the harbor. ").repeat(12)), 2)).collect();
        let parts = chunks_for_file(0, &segs, 1_000, 200, Split::Ai, 0);
        assert!(parts.len() >= 3, "{}", parts.len());
        assert_eq!(parts[0].context_chars, 0);
        assert!(parts[1].text.starts_with("[Repeated from the end of the previous part"), "{}", parts[1].text);
        assert!(parts[1].context_chars > 0);
        assert!(parts.iter().all(|p| p.text.chars().count() <= 1_000 + 400), "no part is far over the size");
        assert!(parts[0].label.contains("Book > Chapter 1") && parts[0].label.contains("page"), "{}", parts[0].label);
        // the same input gives the same parts (what Continue relies on)
        assert_eq!(parts, chunks_for_file(0, &segs, 1_000, 200, Split::Ai, 0));
    }

    #[test]
    fn the_outline_is_the_heading_paths_within_its_budget() {
        let segs: Vec<Segment> = (1..=5).map(|i| seg(&["Book", &format!("Chapter {i}")], None, &format!("## Chapter {i}\ntext"), 2)).collect();
        let o = outline_of(&segs);
        assert_eq!(o.lines().count(), 5);
        assert!(o.starts_with("Book > Chapter 1\nBook > Chapter 2"));
        assert_eq!(outline_of(&segs[..1]), "", "one heading is no outline");
        assert_eq!(outline_of(&[seg(&[], None, "plain", 0)]), "");
        // a huge document is cut at 60 lines / 400 tokens and says how many headings are left out
        let many: Vec<Segment> = (0..300).map(|i| seg(&["Book", &format!("A fairly long chapter title number {i} about the harbor and its many docks")], None, "## x\ny", 2)).collect();
        let o = outline_of(&many);
        assert!(o.lines().count() <= OUTLINE_MAX_LINES, "{}", o.lines().count());
        assert!(crate::long_io::est(&o) <= OUTLINE_MAX_TOKENS + 20, "{}", crate::long_io::est(&o));
        assert!(o.lines().last().unwrap().starts_with("… and ") && o.lines().last().unwrap().ends_with(" more headings"));
        // its tokens are taken from the part budget
        assert!(part_tokens_for(8_192, 1_500, &o, 0) < part_tokens(8_192, 1_500));
        assert_eq!(part_tokens_for(8_192, 1_500, "", 0), part_tokens(8_192, 1_500));
        // (LM-17) a wide Large model reads bigger parts, while the answer still fits
        assert_eq!((part_tokens_for(65_536, 1_500, "", 0), part_tokens_for(65_536, 1_500, "", wide_cap(1_500))), (MAX_TOKENS, MAX_TOKENS_WIDE));
        assert_eq!((wide_cap(10_000), wide_cap(20_000)), (12_000, MAX_TOKENS));
    }

    #[test]
    fn one_long_section_is_split_at_paragraph_ends() {
        let long = (0..40).map(|i| format!("Paragraph {i} says something about the old lighthouse and its keeper.")).collect::<Vec<_>>().join("\n\n");
        let parts = chunks_for_file(2, &[seg(&["Lore"], None, &long, 1)], 800, 0, Split::Ai, 5);
        assert!(parts.len() > 3);
        assert_eq!(parts[0].idx, 5);
        assert!(parts.iter().all(|p| p.file == 2 && p.text.chars().count() <= 800));
        assert!(parts.iter().all(|p| !p.text.ends_with("Paragraph") && p.context_chars == 0));
    }

    #[test]
    fn heading_mode_starts_a_part_at_a_heading_once_the_part_has_some_text() {
        let segs = vec![
            seg(&["A"], None, &format!("# A\n{}", "text ".repeat(200)), 1),
            seg(&["A", "B"], None, "## B\nshort", 2),
        ];
        let ai = chunks_for_file(0, &segs, 2_000, 0, Split::Ai, 0);
        let h = chunks_for_file(0, &segs, 2_000, 0, Split::Heading, 0);
        assert_eq!(ai.len(), 1);
        assert_eq!(h.len(), 2);
    }
}
