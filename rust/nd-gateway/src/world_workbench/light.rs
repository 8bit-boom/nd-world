//! Help for small and heavily quantised local models: a guard that stops an answer that has started repeating itself (for every model), and
//! "small-model mode", which sends far shorter instructions (only the tool notes the question needs, and a short way of asking).

/// Is this a model that does better with short instructions: up to 12B, or a 2- or 3-bit "extra small" quant, or a small context window?
pub(crate) fn small_model(model: &str, window: i64) -> bool {
    if window > 0 && window < 16_384 {
        return true;
    }
    let name = model.to_lowercase();
    // the quant tag: Q2 / IQ2 of any kind, and the XXS / XS 3-bit ones ("xss" is how some file lists spell XXS)
    if ["q2_", "-q2", ":q2", "iq2", "q3_xxs", "q3_xs", "q3_xss", "iq3_xxs", "iq3_xs"].iter().any(|t| name.contains(t)) {
        return true;
    }
    // the size in the name: "9b", "0.8b", "12b" ("27b" and "8x7b" style names are not small)
    name.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
        .filter_map(|part| part.strip_suffix('b').and_then(|n| n.parse::<f64>().ok()))
        .any(|billions| billions <= 12.0)
}

/// `light`: "on", "off", or anything else for automatic
pub(crate) fn wanted(light: Option<&str>, model: &str, window: i64) -> bool {
    match light {
        Some("on") => true,
        Some("off") => false,
        _ => small_model(model, window),
    }
}

const FILES: &str = "\n\nFILES: to make a file write ```nd-file pdf Name\\n<content>\\n``` (formats: pdf, docx, md, html, csv, xlsx, txt, json). Put the whole file inside the block.";
const SCRIPT: &str = "\n\nMATHS AND DICE: write ```nd-script\\nprint(roll(\"2d6\").total);\\n``` and the server runs it. Never guess a number you can compute.";
const CHART: &str = "\n\nCHARTS: write ```chart\\n{\"type\":\"bar\",\"title\":\"T\",\"x\":{\"values\":[\"a\",\"b\"]},\"series\":[{\"name\":\"n\",\"values\":[1,2]}]}\\n``` with real numbers only.";
const STATS: &str = "\n\nSTATS of an entity: write ```nd-stats\\n{\"entity_id\":12}\\n``` and the server drafts them. Do not invent numbers.";

/// The tool notes of small-model mode: only those the latest request mentions (English or Russian)
pub(crate) fn tool_text(request: &str) -> String {
    let t = request.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| t.contains(w));
    let mut out = String::new();
    if has(&["file", "pdf", "docx", "handout", "download", "csv", "xlsx", "zip", "файл", "скача", "раздат", "документ"]) { out.push_str(FILES); }
    if has(&["roll", "dice", "odds", "chance", "calculat", "random", "average", "generate a table", "кубик", "бросок", "шанс", "посчит", "рассчит", "случайн"]) { out.push_str(SCRIPT); }
    if has(&["chart", "graph", "plot", "диаграм", "график"]) { out.push_str(CHART); }
    if has(&["stat", "стат", "характеристик"]) { out.push_str(STATS); }
    out
}

/// The short form of `ask::ASK_TEXT`
pub(crate) const ASK_SHORT: &str = "\n\nIf something important is missing, ask before answering: one short sentence, then only this block:\n```nd-ask\n{\"questions\":[{\"id\":\"tone\",\"question\":\"Which tone?\",\"options\":[{\"label\":\"Grim\",\"recommended\":true},{\"label\":\"Light\"}]}]}\n```\nAt most 3 questions with 2-4 options. Do not ask what the evidence already answers.";

// ── the repeat guard ─────────────────────────────────────────────────────────

const LOOK_BACK: usize = 4000;
const MAX_UNIT: usize = 800;
const MIN_REPEATS: usize = 5;
const MIN_LOOPED: usize = 400;

/// When `text` ends in the same stretch of words over and over: how many bytes of it to keep (everything up to and including the first copy).
/// Runs of punctuation (`-----`, `=====`) are not a loop.
pub(crate) fn repeating_tail(text: &str) -> Option<usize> {
    let tail: Vec<(usize, char)> = {
        let mut v: Vec<(usize, char)> = text.char_indices().rev().take(LOOK_BACK).collect();
        v.reverse();
        v
    };
    let n = tail.len();
    if n < MIN_LOOPED {
        return None;
    }
    for unit in 1..=MAX_UNIT.min(n / MIN_REPEATS) {
        // how far back every character equals the one a unit later
        let mut matched = 0;
        while matched + unit < n && tail[n - 1 - matched].1 == tail[n - 1 - matched - unit].1 {
            matched += 1;
        }
        let looped = matched + unit;
        if looped >= MIN_LOOPED && looped / unit >= MIN_REPEATS && tail[n - unit..].iter().any(|(_, c)| c.is_alphabetic()) {
            let start = n - looped;
            return Some(tail.get(start + unit).map_or(text.len(), |(at, _)| *at));
        }
    }
    None
}

pub(crate) const STOPPED: &str = "\n\n*(Stopped here: the model started repeating itself. Ask again, or lower the temperature.)*";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_and_low_quant_models_are_recognised() {
        for m in ["unsloth/Qwen3.5-9B-GGUF:Q4_K_M", "gemma-3-4b-it", "qwen3.5-0.8b", "Qwen3.8-27B-GGUF:UD-IQ2_M", "Inkling-2-Mini-GGUF:Q3_XXS", "model-Q2_K_XL", "x:q3_xss"] {
            assert!(small_model(m, 65_536), "{m}");
        }
        for m in ["unsloth/Qwen3.8-27B-GGUF:UD-Q4_K_XL", "Inkling-2-Mini-GGUF:UD-Q4_K_XL", "llama-70b:Q3_K_M", "qwen3-32b", ""] {
            assert!(!small_model(m, 65_536), "{m}");
        }
        assert!(small_model("anything", 8192) && !small_model("anything", 0));
        assert!(wanted(Some("on"), "llama-70b", 0) && !wanted(Some("off"), "gemma-3-4b", 0) && wanted(None, "gemma-3-4b", 0));
    }

    #[test]
    fn only_the_tool_notes_the_request_needs() {
        assert_eq!(tool_text("Who rules the harbour?"), "");
        assert!(tool_text("make a PDF handout").contains("nd-file") && !tool_text("make a PDF handout").contains("nd-script"));
        assert!(tool_text("брось кубик").contains("nd-script"));
        assert!(tool_text("draw a chart of the odds").contains("```chart"));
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
    fn ordinary_text_rules_and_short_repeats_are_left_alone() {
        let prose: String = (0..60).map(|i| format!("Room {i} holds {} crates of salt. ", i * 7)).collect();
        assert_eq!(repeating_tail(&prose), None);
        assert_eq!(repeating_tail(&format!("{prose}{}", "-".repeat(900))), None);
        assert_eq!(repeating_tail(&format!("{prose}{}", "Name: ______\n".repeat(6))), None);
    }
}
