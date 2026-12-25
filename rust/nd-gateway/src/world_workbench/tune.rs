//! WB-42: the two dials next to "Write as entity text": how much the AI may ADD beyond the world's text (creativity), and how LONG the entity text should be.
//!
//! * Creativity is a short prompt block per level, plus a small nudge of the temperature that sits below everything the GM set explicitly
//!   (request > project > nudge > model profile > Settings): an explicit temperature is never changed.
//! * Length is a target in words (10 to 10,000) with presets. The budget maths here (words to tokens, the share of the context window, the thinking reserve, one
//!   go or section by section) is used by the prompt, by `max_tokens`, by the estimate the page shows before anything starts, and by the long-text job.
//!   The words-to-tokens ratios are ASSUMPTIONS (an English worst case, a rougher figure for Cyrillic) until measured on the real model: see
//!   docs/WORKBENCH_TOOLS.md.

use super::light::Tier;

pub const CREATIVITY_LORE: &str = "lore";
pub const CREATIVITY_GAPS: &str = "gaps";
pub const CREATIVITY_INVENTIVE: &str = "inventive";
pub const CREATIVITY_WILD: &str = "wild";
pub const LEVELS: [&str; 4] = [CREATIVITY_LORE, CREATIVITY_GAPS, CREATIVITY_INVENTIVE, CREATIVITY_WILD];
pub const DEFAULT_CREATIVITY: &str = CREATIVITY_GAPS;

/// The level named, or the default for anything else
pub fn creativity_of(s: Option<&str>) -> &'static str {
    LEVELS.iter().copied().find(|l| Some(*l) == s.map(str::trim)).unwrap_or(DEFAULT_CREATIVITY)
}

const LORE_TEXT: &str = "\n\nHOW MUCH TO ADD: stick to the lore. Only restate and organise what the world and the evidence say. Invent nothing: no new names, places, numbers or events.";
const GAPS_TEXT: &str = "\n\nHOW MUCH TO ADD: fill small gaps. Keep every fact of the world. You may add plausible small details that fit the lore (a look, a habit, a minor detail of how something works), but no new named people or places and nothing that changes what the world says.";
const INVENTIVE_TEXT: &str = "\n\nHOW MUCH TO ADD: be inventive. Keep every fact of the world, but you may add new names, places, rivals, hooks and secrets that fit it.";
const WILD_TEXT: &str = "\n\nHOW MUCH TO ADD: go wild. Keep the world's facts as the frame, but surprise the GM: unexpected twists, strange details, bold new names and places.";

/// (SM-13) Where a turn's format has a place for what is invented or unknown. A text may name only what its prompt defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aside {
    /// the `nd-text field: notes` block of entity text
    NotesBlock,
    /// the `Secrets:` part of an entry written as prose (SM-16)
    SecretsLines,
    /// the `secrets` field of an `nd-draft`
    Secrets,
    /// nowhere: a long text's section is the text only
    Nowhere,
}

pub fn creativity_text(level: &str, aside: Aside) -> String {
    let (base, ask, list) = match level {
        CREATIVITY_LORE => (LORE_TEXT, true, ""),
        CREATIVITY_INVENTIVE => (INVENTIVE_TEXT, false, "List everything you invented as new"),
        CREATIVITY_WILD => (WILD_TEXT, false, "List everything you invented"),
        _ => (GAPS_TEXT, false, "List each detail you invented"),
    };
    match (aside, ask) {
        (Aside::Nowhere, _) => base.to_string(),
        (Aside::NotesBlock, true) => format!("{base} Whatever the world does not say goes into the notes block as a question for the GM, not into the text."),
        (Aside::Secrets, true) => format!("{base} Whatever the world does not say goes into `secrets` as a question for the GM, not into `body`."),
        (Aside::SecretsLines, true) => format!("{base} Whatever the world does not say goes under `Secrets:` as a question for the GM, not into the description."),
        (Aside::SecretsLines, false) => format!("{base} {list}, one short line each, under `Secrets:`."),
        (Aside::NotesBlock, false) => format!("{base} {list}, one short line each, in the notes block."),
        (Aside::Secrets, false) => format!("{base} {list}, one short line each, in `secrets`."),
    }
}

/// Multiply the temperature that would be used anyway (None = leave it): lower to stay with the lore, higher to invent
pub fn temperature_factor(level: &str) -> Option<f64> {
    match level {
        CREATIVITY_LORE => Some(0.6),
        CREATIVITY_INVENTIVE => Some(1.15),
        CREATIVITY_WILD => Some(1.3),
        _ => None,
    }
}
pub const MIN_NUDGED_TEMPERATURE: f64 = 0.2;
pub const MAX_NUDGED_TEMPERATURE: f64 = 1.5;

/// The nudged temperature for `level` from the one in force (`effective`), or None when nothing is to change
pub fn nudged_temperature(level: &str, effective: f64) -> Option<f64> {
    let f = temperature_factor(level)?;
    Some(((effective * f).clamp(MIN_NUDGED_TEMPERATURE, MAX_NUDGED_TEMPERATURE) * 100.0).round() / 100.0)
}

// ── length ─────────────────────────────────────────────────────────────────────────────────────────────────────────────

pub const MIN_WORDS: i64 = 10;
pub const MAX_WORDS: i64 = 10_000;
/// (label, words) of the presets the page offers; 0 words = no target
pub const PRESETS: [(&str, i64); 8] = [("No target", 0), ("Tagline only", 25), ("Short", 100), ("Medium", 250), ("Long", 600), ("Very long", 1500), ("Chapter", 4000), ("Book-length", 10_000)];

/// A target in words as it may be used: 0 stays 0 (none), anything else is held to MIN_WORDS..=MAX_WORDS
pub fn clamp_words(n: i64) -> i64 {
    if n <= 0 { 0 } else { n.clamp(MIN_WORDS, MAX_WORDS) }
}

/// ASSUMED tokens per word (measure on the real model and change here): English worst case; Cyrillic is much costlier in most vocabularies
pub const TOKENS_PER_WORD_EN: f64 = 1.33;
pub const TOKENS_PER_WORD_RU: f64 = 2.7;
/// Assumed generation speed for the time estimate (tokens a second on a local 16 GB GPU) and the fixed cost of each request in a job
pub const ASSUMED_TOKENS_PER_SECOND: f64 = 25.0;
/// (LM-08) The measured speed replaces the assumed one once enough answers were timed (speed.rs)
pub const SECONDS_PER_REQUEST: f64 = 8.0;
/// The share of the context window one request may fill (the rest is the margin)
pub const WINDOW_SHARE: f64 = 0.85;
/// Above this many words the page recommends section by section (a lower figure for Cyrillic, which costs more tokens a word)
pub const SECTIONS_ABOVE_WORDS_EN: i64 = 2500;
pub const SECTIONS_ABOVE_WORDS_RU: i64 = 1200;
/// (LM-16) A Large model writes more in one go before sections are recommended
pub const SECTIONS_ABOVE_WORDS_LARGE_EN: i64 = 4000;
pub const SECTIONS_ABOVE_WORDS_LARGE_RU: i64 = 2000;
/// The size one section of a long text is aimed at, in words
pub const SECTION_WORDS_EN: i64 = 600;
pub const SECTION_WORDS_RU: i64 = 350;
/// (SM-21) A Small model's sections are shorter
pub const SECTION_WORDS_SMALL: i64 = 400;

pub(crate) fn section_words(tier: Tier, russian: bool) -> i64 {
    let words = if russian { SECTION_WORDS_RU } else { SECTION_WORDS_EN };
    if tier == Tier::Small { words.min(SECTION_WORDS_SMALL) } else { words }
}

/// Above this many words the tier is recommended section by section
pub(crate) fn sections_above(tier: Tier, russian: bool) -> i64 {
    match (tier, russian) {
        (Tier::Large, false) => SECTIONS_ABOVE_WORDS_LARGE_EN,
        (Tier::Large, true) => SECTIONS_ABOVE_WORDS_LARGE_RU,
        (_, false) => SECTIONS_ABOVE_WORDS_EN,
        (_, true) => SECTIONS_ABOVE_WORDS_RU,
    }
}
/// (LM-06, SM-11) The room kept for a thought, by the model's tier and the level it thinks at (tokens), never more than 40 % of the window. It is a ceiling,
/// not what a thought usually takes. Starting values, not calibrated on a real model.
pub(crate) fn think_budget(tier: Tier, level: &str, window: i64) -> i64 {
    let budget = match (tier, level) {
        (_, "off" | "" | "none") => return 0,
        (Tier::Small, _) => 4_096,
        (Tier::Compact, _) | (Tier::Large, "minimal" | "low") => 8_192,
        (Tier::Large, "medium") => 16_384,
        (Tier::Large, _) => 24_576,
    };
    let window = if window > 0 { window } else { 16_384 };
    budget.min(window * 2 / 5)
}

/// What a thought is guessed to take, for the time estimate only (an estimate from the whole budget would claim a quarter of an hour of thinking)
fn typical_thought(level: &str) -> i64 {
    match level { "off" | "" => 0, "minimal" => 512, "low" => 1024, "medium" => 2500, "high" => 5000, _ => 8000 }
}
/// The prompt of a long-text request is at most this many tokens on top of the world brief (system text, outline, summary)
pub const PROMPT_FLOOR_TOKENS: i64 = 3000;
/// How much longer than the target the output budget (`max_tokens`) is
pub const OUTPUT_HEADROOM: f64 = 1.25;
/// The text counts as too short or too long when it is outside this share of the target
pub const LENGTH_TOLERANCE: f64 = 0.35;

pub fn is_russian(text: &str) -> bool {
    let (mut cyr, mut lat) = (0usize, 0usize);
    for c in text.chars() {
        if ('\u{0400}'..='\u{04ff}').contains(&c) { cyr += 1 } else if c.is_ascii_alphabetic() { lat += 1 }
    }
    cyr > lat
}

pub fn tokens_per_word(russian: bool) -> f64 { if russian { TOKENS_PER_WORD_RU } else { TOKENS_PER_WORD_EN } }

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Estimate {
    pub words: i64,
    pub tokens: i64,
    /// the output tokens as a share of the context window (0 when the window is unknown)
    pub window_share: f64,
    pub think_reserve: i64,
    pub one_go_fits: bool,
    /// "one" or "sections": what the page preselects
    pub recommended: &'static str,
    pub sections: i64,
    pub section_words: i64,
    pub one_go_minutes: f64,
    pub sections_minutes: f64,
    pub max_tokens: i64,
    /// `max_tokens` without the room for thinking: what a request sends when the server adds that room itself (`ai::fit_max_tokens`)
    #[serde(skip)]
    pub answer_tokens: i64,
    pub assumption: &'static str,
}

/// The budget for a target of `words` written in one go or in sections. `window` is the model's context in tokens (0 = unknown: treated as 16,384), `brief_tokens`
/// what the request carries besides the text (the world brief and the instructions).
pub(crate) fn estimate(words: i64, russian: bool, window: i64, brief_tokens: i64, think_level: &str, tier: Tier) -> Estimate {
    estimate_at(words, russian, window, brief_tokens, think_level, tier, crate::speed::current_answer_speed())
}

/// `estimate` with the answer speed given: `measured` tokens a second, or None for the assumed one
fn estimate_at(words: i64, russian: bool, window: i64, brief_tokens: i64, think_level: &str, tier: Tier, measured: Option<f64>) -> Estimate {
    let tps = measured.filter(|t| t.is_finite() && *t > 0.0).unwrap_or(ASSUMED_TOKENS_PER_SECOND);
    let words = clamp_words(words);
    let window = if window > 0 { window } else { 16_384 };
    let tpw = tokens_per_word(russian);
    let tokens = (words as f64 * tpw).ceil() as i64;
    let reserve = think_budget(tier, think_level, window);
    let thought = typical_thought(think_level).min(reserve);
    let prompt = brief_tokens.max(PROMPT_FLOOR_TOKENS);
    let need = prompt + (tokens as f64 * OUTPUT_HEADROOM).ceil() as i64 + reserve;
    let fits = (need as f64) <= window as f64 * WINDOW_SHARE;
    let above = sections_above(tier, russian);
    let section_words = section_words(tier, russian);
    let sections = ((words + section_words - 1) / section_words).max(1);
    let one_secs = tokens as f64 / tps + SECONDS_PER_REQUEST + thought as f64 / tps;
    // an outline first, then each section, each carrying the brief
    let sec_tokens = tokens as f64 + (sections as f64) * (thought as f64 * 0.5) + 400.0;
    let sec_secs = sec_tokens / tps + (sections as f64 + 1.0) * SECONDS_PER_REQUEST;
    let answer_tokens = ((tokens as f64 * OUTPUT_HEADROOM).ceil() as i64).min((window - prompt).max(512));
    let max_tokens = ((tokens as f64 * OUTPUT_HEADROOM).ceil() as i64 + reserve).min((window - prompt).max(512));
    Estimate {
        words, tokens, window_share: ((tokens as f64 / window as f64) * 1000.0).round() / 1000.0, think_reserve: reserve, one_go_fits: fits,
        recommended: if !fits || words > above { "sections" } else { "one" },
        sections, section_words, one_go_minutes: (one_secs / 6.0).round() / 10.0, sections_minutes: (sec_secs / 6.0).round() / 10.0, max_tokens, answer_tokens,
        assumption: if measured.is_some() { "Words-to-tokens ratios are assumptions; the speed is measured from your model's recent answers." } else { "Words-to-tokens ratios and the speed are assumptions, not measurements of your model." },
    }
}

/// The sentence added to a one-go prompt for a target (the length of the DESCRIPTION; the summary stays one or two sentences). `layout`: the prompt gives the
/// description a layout of sections (SM-13: only then is it mentioned)
pub fn length_text(words: i64, russian: bool, layout: bool) -> String {
    let words = clamp_words(words);
    if words == 0 { return String::new(); }
    if words <= 25 {
        return "\n\nLENGTH: the description is a tagline only: one sentence of at most 25 words.".to_string();
    }
    let lo = (words as f64 * (1.0 - LENGTH_TOLERANCE / 2.0)).round() as i64;
    let hi = (words as f64 * (1.0 + LENGTH_TOLERANCE / 2.0)).round() as i64;
    let sections = if layout && words >= 600 { format!(" Spread it over the layout's sections, about {} words each.", words / if russian { 6 } else { 5 }) } else { String::new() };
    format!("\n\nLENGTH: the description is about {words} words (between {lo} and {hi}). Count as you go; do not stop early and do not pad.{sections}")
}

/// Words in a text (markdown marks and fences do not count as words)
pub fn count_words(text: &str) -> i64 {
    text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count() as i64
}

/// How a text compares with its target: "ok", "short" (too short) or "long" (too long); "" when there is no target
pub fn length_check(target: i64, text: &str) -> &'static str {
    if target <= 0 { return ""; }
    let n = count_words(text) as f64;
    let t = target as f64;
    if n < t * (1.0 - LENGTH_TOLERANCE) { "short" } else if n > t * (1.0 + LENGTH_TOLERANCE) { "long" } else { "ok" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creativity_names_only_the_place_the_format_has() {
        for level in LEVELS {
            let notes = creativity_text(level, Aside::NotesBlock);
            let draft = creativity_text(level, Aside::Secrets);
            let section = creativity_text(level, Aside::Nowhere);
            assert!(notes.contains("notes block") && !notes.contains("`secrets`"), "{notes}");
            assert!(draft.contains("`secrets`") && !draft.contains("notes block"), "{draft}");
            assert!(!section.contains("notes") && !section.contains("`secrets`") && !section.contains("List "), "{section}");
        }
    }

    #[test]
    fn levels_default_and_clamp() {
        assert_eq!(creativity_of(None), "gaps");
        assert_eq!(creativity_of(Some("nonsense")), "gaps");
        assert_eq!(creativity_of(Some("wild")), "wild");
        assert_eq!((clamp_words(-5), clamp_words(0), clamp_words(3), clamp_words(250), clamp_words(99_999)), (0, 0, 10, 250, 10_000));
    }

    #[test]
    fn the_temperature_nudge_stays_in_bounds_and_gaps_changes_nothing() {
        assert_eq!(nudged_temperature("gaps", 1.0), None);
        assert_eq!(nudged_temperature("lore", 1.0), Some(0.6));
        assert_eq!(nudged_temperature("lore", 0.2), Some(0.2), "never below the floor");
        assert_eq!(nudged_temperature("wild", 1.4), Some(1.5), "never above the ceiling");
        assert_eq!(nudged_temperature("inventive", 1.0), Some(1.15));
    }

    #[test]
    fn english_ten_thousand_words_fit_one_go_in_a_big_window_and_not_in_a_small_one() {
        let big = estimate(10_000, false, 65_536, 4000, "off", Tier::Large);
        assert_eq!(big.tokens, 13_300);
        assert!(big.one_go_fits, "{big:?}");
        assert_eq!(big.recommended, "sections", "above the threshold sections are recommended even when one go fits");
        assert!(big.window_share > 0.19 && big.window_share < 0.21);
        let small = estimate(10_000, false, 16_384, 4000, "off", Tier::Large);
        assert!(!small.one_go_fits);
        assert_eq!(small.recommended, "sections");
        assert!(big.sections >= 16 && big.sections <= 17, "{}", big.sections);
    }

    #[test]
    fn russian_costs_more_and_thinking_takes_room() {
        let en = estimate(2000, false, 32_768, 3000, "off", Tier::Large);
        let ru = estimate(2000, true, 32_768, 3000, "off", Tier::Large);
        assert!(ru.tokens > en.tokens * 19 / 10, "{} vs {}", ru.tokens, en.tokens);
        assert_eq!(en.recommended, "one");
        assert_eq!(estimate(2100, true, 65_536, 3000, "off", Tier::Large).recommended, "sections", "Russian passes its lower threshold sooner");
        assert_eq!(estimate(2100, false, 65_536, 3000, "off", Tier::Large).recommended, "one");
        let no_think = estimate(4000, false, 16_000, 3000, "off", Tier::Large);
        let think = estimate(4000, false, 16_000, 3000, "high", Tier::Large);
        assert!(no_think.one_go_fits && !think.one_go_fits, "the thinking reserve is part of the budget: {no_think:?} {think:?}");
        assert_eq!(think.think_reserve, 6_400, "40 % of a 16,000 window");
        assert!(think.max_tokens > no_think.max_tokens || think.max_tokens == 16_000 - 3000);
    }

    #[test]
    fn the_thought_budget_follows_the_tier_and_never_passes_two_fifths_of_the_window() {
        use Tier::{Compact, Large, Small};
        for (tier, level, want) in [(Small, "high", 4_096), (Compact, "low", 8_192), (Large, "minimal", 8_192), (Large, "low", 8_192), (Large, "medium", 16_384), (Large, "high", 24_576), (Large, "max", 24_576), (Large, "off", 0), (Small, "", 0)] {
            assert_eq!(think_budget(tier, level, 131_072), want, "{tier:?} {level}");
        }
        assert_eq!((think_budget(Large, "high", 32_768), think_budget(Small, "low", 8_192), think_budget(Compact, "high", 0)), (13_107, 3_276, 6_553));
        let e = estimate(600, false, 65_536, 0, "high", Large);
        assert_eq!((e.think_reserve, e.max_tokens - e.answer_tokens), (24_576, 24_576));
    }

    #[test]
    fn a_large_model_writes_more_in_one_go_and_a_small_one_shorter_sections() {
        use Tier::{Compact, Large, Small};
        for (tier, russian, words, want) in [(Large, false, 4000, "one"), (Large, false, 4001, "sections"), (Large, true, 2000, "one"), (Large, true, 2001, "sections"), (Compact, false, 2501, "sections"), (Small, true, 1201, "sections")] {
            assert_eq!(estimate(words, russian, 131_072, 0, "off", tier).recommended, want, "{tier:?} {words}");
        }
        assert_eq!((section_words(Small, false), section_words(Small, true), section_words(Compact, false), section_words(Large, true)), (400, 350, 600, 350));
        assert_eq!((estimate(1800, false, 32_768, 0, "off", Small).sections, estimate(1800, false, 32_768, 0, "off", Large).sections), (5, 3));
    }

    #[test]
    fn short_targets_use_one_go_and_the_prompt_says_how_long() {
        let e = estimate(250, false, 0, 0, "off", Tier::Large);
        assert_eq!((e.recommended, e.one_go_fits, e.sections), ("one", true, 1));
        assert!(length_text(250, false, true).contains("about 250 words (between 206 and 294)"));
        assert!(length_text(25, false, true).contains("tagline"));
        assert_eq!(length_text(0, false, true), "");
        assert!(length_text(600, false, true).contains("layout") && !length_text(600, false, false).contains("layout"));
    }

    #[test]
    fn the_length_check_warns_far_over_and_under() {
        let text = "word ".repeat(100);
        assert_eq!(length_check(100, &text), "ok");
        assert_eq!(length_check(250, &text), "short");
        assert_eq!(length_check(40, &text), "long");
        assert_eq!(length_check(0, &text), "");
        assert_eq!(count_words("# Title\n\n- **bold** word —\n---"), 3);
    }
}
