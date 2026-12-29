//! Help for small and heavily quantised local models: a guard that stops an answer that has started repeating itself (for every model), and
//! the model TIERS: which models get far shorter instructions (only the tool notes the question needs, and a short way of asking), and the settings per tier.

/// How much help a model needs (section 5 of docs/WORKBENCH_LARGE_MODELS_PLAN.md)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tier {
    /// up to 12B, or a window below 16k
    Small,
    /// above 12B, from a file compressed enough to be unreliable
    Compact,
    /// above 12B otherwise
    Large,
}

impl Tier {
    pub(crate) fn name(self) -> &'static str {
        match self { Tier::Small => "small", Tier::Compact => "compact", Tier::Large => "large" }
    }
}

/// The tier and the settings that follow from it. Callers ask for a setting, never for a model name.
#[derive(Clone, Debug)]
pub(crate) struct Caps {
    pub tier: Tier,
    /// why this tier, for the turn's details
    pub reason: String,
    /// short tool notes and ask rules (Small and Compact)
    pub short_instructions: bool,
    /// (SM-14) evidence tokens at off/low and at medium/high; `None` = by time (LM-13)
    pub evidence_cap: Option<(i64, i64)>,
    /// the thought is bounded by characters too, not only by a token budget (SM-10)
    pub thinking_char_cap: bool,
    /// ✨ Create in two steps (prose, then extraction)
    pub two_step_create: bool,
    /// (SM-18) the agent offers few tools, and shortens every result older than three steps
    pub small_toolset: bool,
    /// (LM-21) pictures one agent run may send to the model; 0 = it is not offered `look`
    pub looks: i64,
    /// (LM-19) the agent may make several read calls in one step
    pub several_reads: bool,
    /// (LM-18) the agent writes a plan first and checks its drafts against the goal before it finishes
    pub plan_and_check: bool,
    /// (LM-18) characters of one result the agent is shown
    pub observation_chars: usize,
    /// characters of each of its own replies the agent keeps
    pub stored_reply_chars: usize,
    /// the most steps one agent run may take
    pub agent_steps: i64,
    /// (SM-19) characters per audit piece; `None` = up to a quarter of the window (LM-15)
    pub audit_piece_chars: Option<usize>,
}

fn tier_caps(tier: Tier, reason: String) -> Caps {
    let small = tier == Tier::Small;
    Caps {
        tier,
        reason,
        short_instructions: tier != Tier::Large,
        evidence_cap: match tier { Tier::Small => Some((4_000, 6_000)), Tier::Compact => Some((12_000, 20_000)), Tier::Large => None },
        thinking_char_cap: small,
        two_step_create: tier != Tier::Large,
        small_toolset: small,
        looks: match tier { Tier::Small => 0, Tier::Compact => 2, Tier::Large => 6 },
        several_reads: !small,
        plan_and_check: !small,
        observation_chars: match tier { Tier::Small => 5_000, Tier::Compact => 8_000, Tier::Large => 16_000 },
        stored_reply_chars: if small { 4_000 } else { 12_000 },
        agent_steps: if tier == Tier::Large { 24 } else { 14 },
        audit_piece_chars: match tier { Tier::Small => Some(2_500), Tier::Compact => Some(8_000), Tier::Large => None },
    }
}

/// The settings of a tier a saved job ran with
pub(crate) fn of_name(name: &str) -> Option<Caps> {
    [Tier::Small, Tier::Compact, Tier::Large].into_iter().find(|t| t.name() == name).map(|t| tier_caps(t, "as the run began".into()))
}

/// Without a profile: a file below this is compressed enough to need help (the 2-bit and XXS / XS 3-bit ones)
const COMPACT_BELOW: &str = "iq3_s";

/// The size in the name: "9b", "0.8b", "12b" (the smallest named; "8x7b" style names are unknown)
pub(super) fn size_in_name(model: &str) -> Option<f64> {
    model.to_lowercase().split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter_map(|part| part.strip_suffix('b').and_then(|n| n.parse::<f64>().ok()))
        .reduce(f64::min)
}

/// `setting`: "on" (Small), "compact", "off" (Large), anything else automatic. `variant` is Studio's `gguf_variant` for the loaded file.
pub(crate) fn caps(setting: Option<&str>, model: &str, variant: Option<&str>, window: i64, profile: Option<&crate::model_profile::Profile>) -> Caps {
    match setting {
        Some("on") => return tier_caps(Tier::Small, "switched on by hand".into()),
        Some("compact") => return tier_caps(Tier::Compact, "chosen by hand".into()),
        Some("off") => return tier_caps(Tier::Large, "small-model mode switched off by hand".into()),
        _ => {}
    }
    if window > 0 && window < 16_384 {
        return tier_caps(Tier::Small, format!("a window of {window} tokens is below 16k"));
    }
    // the variant comes last, so it wins over what the name says
    let quant = crate::model_profile::quant_tag(&format!("{model}:{}", variant.unwrap_or("")));
    let size = profile.and_then(|p| p.layout).map(|l| l.billions).or_else(|| size_in_name(model));
    let file = quant.as_deref().map_or_else(String::new, |q| format!(", {}", q.to_uppercase()));
    if let Some(b) = size.filter(|b| *b <= 12.0) {
        return tier_caps(Tier::Small, format!("{b}B is 12B or less{file}"));
    }
    let below = profile.map_or(COMPACT_BELOW, |p| p.compact_below);
    let low = quant.as_deref().is_some_and(|q| crate::model_profile::quant_rank(q) < crate::model_profile::quant_rank(below));
    let what = size.map_or_else(|| "size unknown".to_string(), |b| format!("{b}B"));
    match (low, size) {
        // an unknown size with a very low quant is treated as small, as before
        (true, None) => tier_caps(Tier::Small, format!("{what}{file} is a very low quant")),
        (true, Some(_)) => tier_caps(Tier::Compact, format!("{what}{file} is below {}", below.to_uppercase())),
        (false, _) => tier_caps(Tier::Large, format!("{what}{file}")),
    }
}

/// The tier of `model` as `b` talks to it, from the variant Studio reported and `setting` (the composer's "light" choice; None = automatic)
/// (LM-17) From this window a Large model is given more at once: a wider world brief, more lore passages, bigger import parts, several batch entries a call
pub(crate) const WIDE_FROM: i64 = 64_000;

pub(crate) fn wide(b: &crate::ai::Backend, model: &str, setting: Option<&str>, window: i64) -> bool {
    window >= WIDE_FROM && caps_for(b, model, setting, window).tier == Tier::Large
}

/// The "small model" setting of a request: what it sends, else what the project's composer keeps
pub(crate) fn setting_of(db: &rusqlite::Connection, wid: i64, pid: i64, sent: Option<&str>) -> String {
    sent.map(str::to_string).or_else(|| super::settings::project_composer(db, wid, pid).get("light").and_then(serde_json::Value::as_str).map(str::to_string)).unwrap_or_default()
}

/// The window the server last reported, else the one set in Settings, else 0
pub(crate) fn window_now(b: &crate::ai::Backend) -> i64 {
    match crate::long_io::known_window() {
        w if w > 0 => w,
        _ => b.context_tokens.max(0),
    }
}

pub(crate) fn caps_for(b: &crate::ai::Backend, model: &str, setting: Option<&str>, window: i64) -> Caps {
    let variant = super::model_facts(model).and_then(|f| f.variant);
    caps(setting, &crate::model_profile::detected(model), variant.as_deref(), window, crate::model_profile::active(&b.per_model, model))
}

const FILES: &str = "\n\nFILES: to make a file write ```nd-file pdf Name\n<content>\n``` (formats: pdf, docx, md, html, csv, xlsx, txt, json). Put the whole file inside the block.";
const SCRIPT: &str = "\n\nMATHS AND DICE: write ```nd-script\nprint(roll(\"2d6\").total);\n``` and the server runs it. Never guess a number you can compute.";
const CHART: &str = "\n\nCHARTS: write ```chart\n{\"type\":\"bar\",\"title\":\"T\",\"x\":{\"values\":[\"a\",\"b\"]},\"series\":[{\"name\":\"n\",\"values\":[1,2]}]}\n``` with real numbers only.";
const STATS: &str = "\n\nSTATS of an entity: write ```nd-stats\n{\"entity_id\":12}\n``` and the server drafts them. Do not invent numbers.";

/// A keyword and the words that start like it but mean something else.
pub(super) type Stem = (&'static str, &'static [&'static str]);

/// Does a word of the request start with one of the stems (and not with one of its exceptions)? So "state" is not "stat" and "scroll" is not "roll".
pub(super) fn has_word(words: &[&str], stems: &[Stem]) -> bool {
    words.iter().any(|w| stems.iter().any(|(stem, not)| w.starts_with(stem) && !not.iter().any(|n| w.starts_with(n))))
}

/// The tool notes of small-model mode: only those the latest request mentions (English or Russian). The stats note names an entity by id, so it is left out
/// when the prompt shows none (SM-05, SM-14).
pub(crate) fn tool_text(request: &str, knows_an_id: bool) -> String {
    let t = request.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let mut out = String::new();
    if has_word(&words, &[("file", &[]), ("pdf", &[]), ("docx", &[]), ("handout", &[]), ("download", &[]), ("csv", &[]), ("xlsx", &[]), ("zip", &[]), ("файл", &[]), ("скача", &[]), ("раздат", &[]), ("документ", &[])]) { out.push_str(FILES); }
    if has_word(&words, &[("roll", &[]), ("dice", &[]), ("odds", &[]), ("chance", &["chancel"]), ("calculat", &[]), ("random", &[]), ("average", &[]), ("кубик", &[]), ("бросок", &[]), ("брось", &[]), ("шанс", &[]), ("посчит", &[]), ("рассчит", &[]), ("случайн", &[])])
        || t.contains("generate a table") { out.push_str(SCRIPT); }
    if has_word(&words, &[("chart", &["charter"]), ("graph", &[]), ("plot", &[]), ("диаграм", &[]), ("график", &[])]) { out.push_str(CHART); }
    if has_word(&words, &[("stat", &["state", "station", "statu", "static"]), ("стат", &["статья", "статье", "статьи", "статей", "стать", "стату", "статич"]), ("характеристик", &[])]) && knows_an_id { out.push_str(STATS); }
    out
}

/// The short form of `ask::ASK_TEXT`
pub(crate) const ASK_SHORT: &str = "\n\nIf something important is missing, ask before answering: one short sentence, then only this block:\n```nd-ask\n{\"questions\":[{\"id\":\"tone\",\"question\":\"Which tone?\",\"options\":[{\"label\":\"Grim\",\"recommended\":true},{\"label\":\"Light\"}]}]}\n```\nAt most 3 questions with 2-4 options. Do not ask what the evidence already answers.";

// ── the repeat guard ─────────────────────────────────────────────────────────

const LOOK_BACK: usize = 4000;
const MAX_UNIT: usize = 800;
const MIN_REPEATS: usize = 5;
const MIN_LOOPED: usize = 400;
/// Inside a file, a paste-ready text or a table, rows repeat on purpose: only this much of it is a loop (SM-06)
const BLOCK_LOOPED: usize = 1500;
const BLOCK_REPEATS: usize = 40;
/// ... with numbers blanked a loop needs more copies: a short table of levels or prices is alike too
const MIN_NEAR_REPEATS: usize = 12;
const MIN_NEAR_LOOPED: usize = 600;

/// The fence still open at the end of `text`: its length in backticks and its info string
fn open_fence(text: &str) -> Option<(usize, &str)> {
    let mut open = None;
    for line in text.lines() {
        let t = line.trim_start();
        let ticks = t.len() - t.trim_start_matches('`').len();
        match open {
            None if ticks >= 3 => open = Some((ticks, t[ticks..].trim())),
            Some((n, _)) if ticks >= n && t[ticks..].trim().is_empty() => open = None,
            _ => {}
        }
    }
    open
}

/// Is `text` at this point inside a block where repeated rows are expected?
fn in_rows(text: &str) -> bool {
    open_fence(text).is_some_and(|(_, info)| info.starts_with("nd-file") || info.starts_with("nd-text"))
        || text.rfind('\n').and_then(|end| text[..end].lines().last()).is_some_and(|line| line.trim_start().starts_with('|'))
}

/// When `text` ends in the same stretch of words over and over: how many bytes of it to keep (everything up to and including the first copy).
/// Runs of punctuation (`-----`, `=====`) are not a loop.
pub(crate) fn repeating_tail(text: &str) -> Option<usize> {
    let tail = last_chars(text);
    // (SM-20) a loop that counts as it goes ("Room 12 holds 84 crates", "Room 13 holds 91 crates") is one with every number read as `#`
    loop_in(text, &tail, MIN_REPEATS, MIN_LOOPED).or_else(|| loop_in(text, &numbers_blanked(&tail), MIN_NEAR_REPEATS, MIN_NEAR_LOOPED))
}

/// The same without the counting loops, for a thought: a model that works through many like sums is not going round
pub(crate) fn repeating_exactly(text: &str) -> Option<usize> {
    loop_in(text, &last_chars(text), MIN_REPEATS, MIN_LOOPED)
}

fn last_chars(text: &str) -> Vec<(usize, char)> {
    let mut v: Vec<(usize, char)> = text.char_indices().rev().take(LOOK_BACK).collect();
    v.reverse();
    v
}

/// Each run of digits as one `#`, at the place of its first digit
fn numbers_blanked(tail: &[(usize, char)]) -> Vec<(usize, char)> {
    let mut out: Vec<(usize, char)> = Vec::with_capacity(tail.len());
    let mut in_number = false;
    for &(at, c) in tail {
        let digit = c.is_ascii_digit();
        if !(digit && in_number) {
            out.push((at, if digit { '#' } else { c }));
        }
        in_number = digit;
    }
    out
}

fn loop_in(text: &str, tail: &[(usize, char)], min_repeats: usize, min_looped: usize) -> Option<usize> {
    let n = tail.len();
    if n < min_looped {
        return None;
    }
    for unit in 1..=MAX_UNIT.min(n / min_repeats) {
        // how far back every character equals the one a unit later
        let mut matched = 0;
        while matched + unit < n && tail[n - 1 - matched].1 == tail[n - 1 - matched - unit].1 {
            matched += 1;
        }
        let looped = matched + unit;
        if looped >= min_looped && looped / unit >= min_repeats && tail[n - unit..].iter().any(|(_, c)| c.is_alphabetic()) {
            // blanks to fill in and table rules are not a loop
            let filler = tail[n - unit..].iter().filter(|(_, c)| matches!(c, '_' | '|' | '-' | '.') || c.is_whitespace()).count();
            if filler * 2 > unit {
                continue;
            }
            let start = n - looped;
            let keep = tail.get(start + unit).map_or(text.len(), |(at, _)| *at);
            if (looped >= BLOCK_LOOPED || looped / unit >= BLOCK_REPEATS) || !in_rows(&text[..keep]) {
                return Some(keep);
            }
        }
    }
    None
}

/// Cut a loop off the end of the answer that began at `start`, closing a block the cut falls inside, and say so. True when something was cut.
pub(crate) fn stop_loop(text: &mut String, start: usize) -> bool {
    let Some(keep) = repeating_tail(&text[start..]) else { return false };
    text.truncate(start + keep);
    if let Some(ticks) = open_fence(&text[start..]).map(|(n, _)| n) {
        if !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&"`".repeat(ticks));
    }
    text.push_str(STOPPED);
    true
}

pub(crate) const STOPPED: &str = "\n\n*(Stopped here: the model started repeating itself. Ask again, or lower the temperature.)*";

#[cfg(test)]
mod tests {
    use super::*;

    fn tier(model: &str, variant: Option<&str>, window: i64) -> Tier {
        caps(None, model, variant, window, crate::model_profile::for_model(model)).tier
    }

    #[test]
    fn every_example_of_the_tier_table_lands_in_its_tier() {
        use Tier::{Compact, Large, Small};
        let (q38, ink, q4) = ("unsloth/Qwen3.8-27B-GGUF", "unsloth/Inkling-2-Mini-GGUF", "unsloth/Qwen4-35B-A3B-GGUF");
        let table: &[(&str, &str, Tier)] = &[
            ("unsloth/Qwen3.5-9B-GGUF", "Q4_K_M", Small), ("unsloth/Qwen3.5-9B-GGUF", "UD-IQ3_XXS", Small),
            (q38, "UD-Q2_K_XL", Compact), (q38, "UD-IQ2_M", Compact), (q38, "UD-IQ3_XXS", Compact), (q38, "UD-IQ3_S", Large), (q38, "UD-Q3_K_XL", Large), (q38, "UD-Q4_K_XL", Large),
            (ink, "UD-IQ2_M", Compact), (ink, "UD-IQ3_XXS", Compact), (ink, "UD-Q3_K_XL", Large), (ink, "UD-Q4_K_XL", Large),
            (q4, "UD-IQ1_S", Compact), (q4, "UD-IQ1_M", Compact), (q4, "UD-IQ2_XXS", Compact), (q4, "UD-IQ2_XS", Large), (q4, "UD-IQ3_XXS", Large), (q4, "UD-Q2_K_XL", Large),
            ("unsloth/Qwen3.5-27B-GGUF", "UD-IQ3_XXS", Compact), ("unsloth/Qwen3.6-35B-A3B-GGUF", "UD-Q4_K_XL", Large),
        ];
        for (model, variant, want) in table {
            assert_eq!(tier(model, Some(variant), 65_536), *want, "{model} {variant}");
        }
    }

    #[test]
    fn without_a_profile_the_name_and_the_tags_decide() {
        use Tier::{Compact, Large, Small};
        // above 12B a low quant gives Compact; an unknown size counts as before
        for (m, want) in [("gemma-3-4b-it", Small), ("x-12b:Q8_0", Small), ("llama-70b:Q2_K", Compact), ("llama-70b:IQ3_XXS", Compact), ("llama-70b:Q3_K_M", Large), ("qwen3-32b", Large),
            ("model-Q2_K_XL", Small), ("x:q3_xss", Small), ("x:IQ1_S", Small), ("x:ternary", Small), ("", Large), ("Mini", Large)] {
            assert_eq!(tier(m, None, 65_536), want, "{m}");
        }
        assert_eq!((tier("anything", None, 8192), tier("anything", None, 0)), (Small, Large));
        // Studio's variant beats what the configured name says
        assert_eq!(tier("llama-70b:Q8_0", Some("UD-IQ2_M"), 0), Compact);
    }

    #[test]
    fn the_setting_overrides_and_the_reason_says_why() {
        let c = |s| caps(Some(s), "llama-70b", None, 0, None);
        assert_eq!((c("on").tier, c("off").tier, c("compact").tier), (Tier::Small, Tier::Large, Tier::Compact));
        assert!(c("on").short_instructions && c("compact").short_instructions && !c("off").short_instructions);
        assert_eq!((c("on").evidence_cap, c("compact").audit_piece_chars, c("off").two_step_create), (Some((4_000, 6_000)), Some(8_000), false));
        let q = "unsloth/Qwen3.8-27B-GGUF";
        let r = caps(Some("auto"), q, Some("UD-IQ3_XXS"), 65_536, crate::model_profile::for_model(q));
        assert_eq!((r.tier, r.reason.as_str()), (Tier::Compact, "27B, IQ3_XXS is below IQ3_S"));
    }

    #[test]
    fn only_the_tool_notes_the_request_needs() {
        assert_eq!(tool_text("Who rules the harbour?", true), "");
        assert!(tool_text("make a PDF handout", true).contains("nd-file") && !tool_text("make a PDF handout", true).contains("nd-script"));
        assert!(tool_text("брось кубик", true).contains("nd-script"));
        assert!(tool_text("draw a chart of the odds", true).contains("```chart"));
        assert_eq!(tool_text("give me its stats", false), "", "no id to name");
    }

    #[test]
    fn words_that_only_look_like_a_keyword_add_nothing() {
        for q in ["What is the current state of the paragraph about the scroll in the station?", "Show the profile of the chancellor's charter", "Статья о статуе и статусе гавани"] {
            assert_eq!(tool_text(q, true), "", "{q}");
        }
        for (q, note) in [("make a PDF handout", "nd-file"), ("roll 2d6", "nd-script"), ("посчитай шанс", "nd-script"), ("give me its stats", "nd-stats"), ("Статистика стража", "nd-stats")] {
            let out = tool_text(q, true);
            assert!(out.contains(note) && out.matches("\n\n").count() == 1, "{q}: {out:?}");
        }
    }

    #[test]
    fn no_prompt_shows_a_literal_backslash_n() {
        use super::super::{ask, tools};
        for text in [FILES, SCRIPT, CHART, STATS, ASK_SHORT, tools::CHAT_TEXT, tools::AGENT_TEXT, tools::DRAFT_TEXT, tools::DRAFT_SHORT, tools::DRAFT_PROSE, ask::ASK_TEXT] {
            assert!(!text.contains("\\n"), "{text}");
        }
        assert!(STATS.contains("```nd-stats\n{\"entity_id\":12}\n```"));
    }

    #[test]
    fn a_loop_is_cut_after_its_first_copy() {
        let start = "The harbour is quiet tonight. ";
        let line = "The guard walks the pier and looks at the water.\n";
        let text = format!("{start}{}", line.repeat(20));
        let keep = repeating_tail(&text).expect("a loop");
        assert!(keep <= start.len() + line.len() * 2 && text[..keep].starts_with(start), "{keep}");
        assert!(repeating_tail(&format!("Дом. {}", "и снова дождь, ".repeat(60))).is_some());
    }

    #[test]
    fn a_blank_form_survives() {
        let form = "Name: ______   HP: ____\n".repeat(40);
        assert_eq!(repeating_tail(&format!("```nd-file pdf Sheet\n{form}")), None);
        assert_eq!(repeating_tail(&format!("Print this.\n\n{form}")), None);
    }

    #[test]
    fn rows_inside_a_file_or_a_table_may_repeat_up_to_a_point() {
        let row = "Goblin scout, spear, leather, camp watch\n";
        for head in ["```nd-file csv Camp\n", "```nd-text\n", "| who | gear |\n|---|---|\n"] {
            let row = if head.starts_with('|') { "| Goblin scout | spear and leather, camp watch |\n" } else { row };
            assert_eq!(repeating_tail(&format!("{head}{}", row.repeat(15))), None, "{head}");
            assert!(repeating_tail(&format!("{head}{}", row.repeat(45))).is_some(), "{head}");
        }
        assert!(repeating_tail(&format!("Camp:\n{}", row.repeat(15))).is_some(), "the same rows in prose are a loop");
    }

    #[test]
    fn a_loop_inside_a_block_ends_closed_with_the_note_outside() {
        let mut text = format!("Before. ```nd-draft\n{{\"name\":\"A\",\"body\":\"{}", "The guard walks the pier. ".repeat(40));
        let start = 0;
        text = text.replacen("Before. ", "Here it is.\n", 1);
        assert!(stop_loop(&mut text, start));
        assert!(text.ends_with(&format!("\n```{STOPPED}")), "{text}");
        assert!(open_fence(&text).is_none() && text.len() < 200, "{text}");
        let mut prose = "The guard walks the pier. ".repeat(40);
        assert!(stop_loop(&mut prose, 0) && prose.ends_with(STOPPED) && !prose.contains("```"));
    }

    #[test]
    fn ordinary_text_rules_and_short_repeats_are_left_alone() {
        let prose: String = ["salt", "rope", "amber", "iron", "silk", "tar", "grain", "wine", "coal", "fur", "glass", "oil", "lime", "wax", "hemp", "tin", "lead", "dye", "honey", "paper"].iter().enumerate()
            .flat_map(|(i, w)| [format!("Room {i} holds {} crates of {w}. ", i * 7), format!("Its door is marked with the sign of {w}. ")]).collect();
        assert_eq!(repeating_tail(&prose), None);
        assert_eq!(repeating_tail(&format!("{prose}{}", "-".repeat(900))), None);
        assert_eq!(repeating_tail(&format!("{prose}{}", "Name: ______\n".repeat(6))), None);
        // a short progression differs only in its numbers, and is not a loop
        let levels: String = (1..=10).map(|i| format!("Level {i}: +{i} to hit and {} hit points.\n", i * 6)).collect();
        assert_eq!(repeating_tail(&format!("{prose}\n{levels}")), None);
    }

    #[test]
    fn a_loop_that_only_counts_is_caught() {
        let start = "The vault is described below. ";
        let drifting: String = (0..60).map(|i| format!("Room {i} holds {} crates of salt. ", i * 7)).collect();
        let text = format!("{start}{drifting}");
        let keep = repeating_tail(&text).expect("a counting loop");
        assert!(keep < start.len() + 250 && text[..keep].starts_with(start), "{keep}");
    }
}
