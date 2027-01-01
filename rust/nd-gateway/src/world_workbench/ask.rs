//! Questions the Workbench model asks the GM: the `nd-ask` block, its cleaning, the answers and the texts the model sees.
//!
//! The model writes an optional short preface and then ONE fenced block:
//!
//! ````text
//! ```nd-ask
//! {"questions": [{"id": "tier", "header": "Tier", "question": "Which tier?", "multi": false,
//!                 "options": [{"label": "Tier 1", "description": "Street level"}, {"label": "Tier 2", "description": "Veterans"}]}],
//!  "reason": "The rules define four tiers."}
//! ```
//! ````
//!
//! Everything here is pure (no database, no model call), so the rules of `docs/AI_STATS_AND_QUESTIONS_PLAN.md` D1 are testable on their own.
//! The server, not the model, enforces the limits: at most 4 questions with 2-4 options each, no "Other" option (the page always adds an Other text box),
//! unique ids and labels, and no question asked twice in one chat.
//!
//! Not tried with a real model: how Inkling or Qwen follow this format is unverified; the parser is lenient on purpose.
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The table of questions waiting for, or given, an answer. One table for chat turns now and agent jobs, stats runs and bulk items later.
pub(crate) fn ensure_table(db: &Connection) -> bool {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS ai_asks (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            world_id INTEGER NOT NULL,
            origin TEXT NOT NULL,
            project_id INTEGER NOT NULL DEFAULT 0, chat_id INTEGER NOT NULL DEFAULT 0, turn_id INTEGER NOT NULL DEFAULT 0,
            job_id INTEGER NOT NULL DEFAULT 0, run_id INTEGER NOT NULL DEFAULT 0, entity_id INTEGER NOT NULL DEFAULT 0,
            round INTEGER NOT NULL DEFAULT 1,
            status TEXT NOT NULL DEFAULT 'waiting',
            preface TEXT NOT NULL DEFAULT '', questions_json TEXT NOT NULL DEFAULT '{}', answers_json TEXT NOT NULL DEFAULT '',
            answered_by INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL DEFAULT 0, answered_at INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS ix_ai_asks_world ON ai_asks(world_id, status);",
    )
    .is_ok()
}

pub(crate) const MAX_QUESTIONS: usize = 4;
pub(crate) const MAX_OPTIONS: usize = 4;
const HEADER_MAX: usize = 16;
const QUESTION_MAX: usize = 300;
const LABEL_MAX: usize = 60;
const DESC_MAX: usize = 200;
const REASON_MAX: usize = 300;
const WHY_MAX: usize = 120;
const OTHER_MAX: usize = 1000;
const NOTE_MAX: usize = 2000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Opt {
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// (WB-16) the option the model would pick; at most one per single-choice question; the card preselects it
    #[serde(default, skip_serializing_if = "is_false")]
    pub recommended: bool,
    /// (WB-32) the world entity this option names (set by the server when the label equals an entity's name or alias), and its kind
    #[serde(default, skip_serializing_if = "is_zero")]
    pub entity_id: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Question {
    pub id: String,
    pub header: String,
    pub question: String,
    #[serde(default)]
    pub multi: bool,
    #[serde(default)]
    pub options: Vec<Opt>,
    /// (WB-31) one line on why this is asked (shown under the question)
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// (WB-31) a minor question: folded under "Optional" on the card, and fine to leave empty
    #[serde(default, skip_serializing_if = "is_false")]
    pub optional: bool,
    /// (WB-44) how many options may / must be ticked (0 = no limit); the GM may always tick several, these only bound the count
    #[serde(default, skip_serializing_if = "is_zero")]
    pub min: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub max: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ask {
    pub questions: Vec<Question>,
    #[serde(default)]
    pub reason: String,
    /// (WB-30) questions the world's own text already answers: `[{question, answer, source}]`, shown folded on the card, never asked
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumed_from_lore: Vec<Value>,
    /// (WB-35) "confirm": the "Here is what I understood" card of a creation turn; it is not a round of questions
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// (WB-33) which round of questions this is, and how many the project allows (set when the card is saved; 0 = unknown)
    #[serde(default, skip_serializing_if = "is_zero")]
    pub round: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rounds: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AnswerItem {
    pub id: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub other: String,
    /// (WB-16) "you decide": the model chooses and says what it chose
    #[serde(default, skip_serializing_if = "is_false")]
    pub decide: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Answers {
    pub items: Vec<AnswerItem>,
    #[serde(default)]
    pub note: String,
}

impl Ask {
    pub(crate) fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
    pub(crate) fn from_value(v: &Value) -> Option<Ask> {
        serde_json::from_value(v.clone()).ok().filter(|a: &Ask| !a.questions.is_empty())
    }
}

/// The JSON schema of the ask object (for `response_format` of agent and stats calls).
pub(crate) const ASK_SCHEMA: &str = r#"{"type":"object","properties":{"questions":{"type":"array","minItems":1,"maxItems":5,"items":{"type":"object","properties":{"id":{"type":"string"},"why":{"type":"string","maxLength":120},"optional":{"type":"boolean"},"header":{"type":"string","maxLength":16},"question":{"type":"string","maxLength":300},"multi":{"type":"boolean"},"min":{"type":"integer","minimum":0,"maximum":4},"max":{"type":"integer","minimum":0,"maximum":4},"options":{"type":"array","minItems":2,"maxItems":4,"items":{"type":"object","properties":{"label":{"type":"string","maxLength":60},"description":{"type":"string","maxLength":200},"recommended":{"type":"boolean"}},"required":["label","description"]}}},"required":["question","options"]}},"reason":{"type":"string","maxLength":300}},"required":["questions"]}"#;

// ── the texts the model is given (kept here so one place says what the model is told) ────────────────────────────

/// Added to the system prompt when the project lets the model ask.
pub(crate) const ASK_TEXT: &str = "\n\nASKING THE GM: when something you truly need is missing and the evidence and the conversation do not answer it, you may stop and ask the GM instead of guessing. \
Write at most one short sentence of preface and then ONE fenced block, and nothing after it:\n```nd-ask\n{\"questions\": [{\"id\": \"tier\", \"header\": \"Tier\", \"question\": \"Which tier should this be built for?\", \"multi\": false, \"options\": [{\"label\": \"Tier 1\", \"description\": \"one line about this choice\"}, {\"label\": \"Tier 2\", \"description\": \"one line about this choice\"}]}], \"reason\": \"why you need it\"}\n```\n\
Rules: use \"multi\": true (several answers allowed; optionally \"min\"/\"max\") whenever the GM may want several options at once (factions, themes, tones, members, features: \"pick all that apply\"); ask only questions whose answer changes the result; mark the option you would pick yourself with \"recommended\": true (one per question); ask the biggest design fork first and give each question a one-line \"why\"; mark minor questions \"optional\": true; at most 5 questions (the last ones optional) with 2 to 4 options each; do not write an \"Other\" option (the page always adds one); when a choice is about something that exists in this world (a person, a place, a faction), offer the existing ones from the evidence or the brief as options, spelled exactly as the world spells them, and \"a new one\"; never ask what the evidence or the conversation already answers; never ask for permission; never ask the same thing twice; decide small things yourself and state your assumption in one line; if the GM says \"ask me first\", ask.";
/// Added with the creation setting: ask before making new things.
pub(crate) const ASK_CREATION_TEXT: &str = "\nThis project asks before creating: when the GM wants something NEW made (a character, a place, a creature, an item, a plot) and the request leaves its key choices open (tone, level, role, size, connection to the existing world), ask your clarifying questions first with an nd-ask block, then write it.";
/// Added when questions are switched off, or no ask rounds are left.
/// (WB-22) Assume mode: answer now, and list the two or three choices made as one question block the GM can change with a tap
pub(crate) const ASSUME_TEXT: &str = "\n\nDo not stop to ask the GM questions: answer now. While answering you make two or three choices the GM may want different (tone, size, a name, a role). \
After the whole answer, add ONE ```nd-ask block that lists exactly those choices: each question's options hold the choice you made, marked \"recommended\": true, and one or two real alternatives. Do not add the block when you made no real choice. The block looks like this:\n```nd-ask\n{\"questions\":[{\"id\":\"tone\",\"question\":\"Which tone?\",\"options\":[{\"label\":\"Grim\",\"recommended\":true},{\"label\":\"Light\"}]}]}\n```";
/// (WB-33) Added when the GM already answered a round: a second round only about what the answers opened up
pub(crate) const ROUND_TWO_TEXT: &str = "\n\nThe GM has answered a round of your questions. If those answers opened a NEW fork that blocks a good result (something you could not have asked before), you may ask ONE short further round of at most 2 questions, and this is the last round. If nothing important is open, do not ask: continue the task.";
/// The most questions a second or later round may hold
pub(crate) const LATER_ROUND_QUESTIONS: usize = 2;
/// (WB-35) After the GM answered questions about something to create: say what was understood first; the server adds the "Looks right / Change something" card
pub(crate) const CONFIRM_TEXT: &str = "\n\nThe GM has answered your questions. Do NOT write the entity yet, and do NOT write any block. Write 3 to 5 short lines saying what you understood the GM wants: the kind of thing, the key choices from the answers, and how it fits this world. Then stop: the GM will confirm.";
/// The one-question card that follows that summary
pub(crate) fn confirm_card() -> Ask {
    Ask { kind: "confirm".into(), questions: vec![Question { id: "confirm".into(), header: "Check".into(), question: "Is this what you meant?".into(), multi: false,
        options: vec![Opt { label: "Looks right".into(), description: "Write it now".into(), recommended: true, ..Default::default() }, Opt { label: "Change something".into(), description: "Say what to change under Other".into(), ..Default::default() }], ..Default::default() }], ..Default::default() }
}
pub(crate) const NO_ASK_TEXT: &str = "\n\nDo not ask the GM questions; when something is unclear, decide and state your assumption in one line.";
/// Added when the GM ticked "Ask me first" for this message.
pub(crate) const ASK_FIRST_TEXT: &str = "\n\nThe GM wants you to ask your clarifying questions first, before answering.";
/// Added when the model may offer inline variants.
pub(crate) const VARIANTS_TEXT: &str = "\n\nOPTIONS AS VARIANTS: only when the GM asks for options, alternatives or several takes, you may write 2 to 4 variants in one answer, each as a section that starts with a line `::: variant <short label>` and ends with a line `:::`. Make them clearly different from one another. Do not use variants otherwise.";

/// Added when both options and questions are possible: one set of takes, then ONE ask block outside every take (WB-01).
pub(crate) const VARIANTS_WITH_QUESTIONS_TEXT: &str = "\n\nOPTIONS AND QUESTIONS TOGETHER: if the GM wants options AND you need answers, write the 2 to 4 takes first, then ONE nd-ask block AFTER the last take and outside every take, then nothing. Never write questions inside a take, and never as a numbered list of questions in the text: they go only in the nd-ask block (at most 3 questions). Each take must stand on its own.";
/// The same for several complete answers written one after another (the composer's Variants 2-4): each may end with a small block.
pub(crate) const REQUESTED_VARIANTS_WITH_QUESTIONS_TEXT: &str = "\n\nThe GM asked for several takes and also wants questions: write your take as usual and, only if you truly need an answer, end it with ONE nd-ask block of at most 2 questions (after the text of the take). Never write questions as plain text inside the take.";

/// The follow-up request when the model asked but asking is off or used up.
pub(crate) const FOLLOWUP_NO_ASKS: &str = "Questions are switched off for this answer. Decide yourself: state your assumptions in one line each, and answer now.";
pub(crate) const FOLLOWUP_ENOUGH_ASKS: &str = "You have asked enough questions already. Decide yourself, state your assumptions in one line each, and answer now.";

/// What the system prompt gets for the ask settings of this message. `requested_variants`: the turn writes several complete answers;
/// `wants_questions`: the GM's message asks for questions.
pub(crate) fn prompt_text(mode: &str, asks_left: i64, ask_first: bool, inline_variants: bool, requested_variants: bool, wants_questions: bool) -> String {
    let mut out = String::new();
    if mode == "assume" {
        out.push_str(ASSUME_TEXT);
        if inline_variants { out.push_str(VARIANTS_TEXT); }
        return out;
    }
    let asking = !(mode == "never" || asks_left <= 0);
    if !asking {
        out.push_str(NO_ASK_TEXT);
    } else {
        out.push_str(ASK_TEXT);
        if mode == "creation" {
            out.push_str(ASK_CREATION_TEXT);
        }
        if ask_first || (wants_questions && requested_variants) {
            out.push_str(ASK_FIRST_TEXT);
        }
    }
    if inline_variants {
        out.push_str(VARIANTS_TEXT);
    }
    if asking && inline_variants {
        out.push_str(VARIANTS_WITH_QUESTIONS_TEXT);
    }
    if asking && requested_variants {
        out.push_str(REQUESTED_VARIANTS_WITH_QUESTIONS_TEXT);
    }
    out
}

/// True when the GM's message asks for questions ("give me variants with questions", "задай мне вопросы", "ask me ...").
pub(crate) fn wants_questions(text: &str) -> bool {
    let t = text.to_lowercase();
    ["question", "ask me", "ask first", "clarify", "clarifying", "вопрос", "спроси", "уточни", "спрашив"].iter().any(|w| t.contains(w))
}

// ── labels of takes ────────────────────────────────────────────────────────────────────────────────────────────────

/// A label that says nothing: a letter, a number, "Variant B", "Вариант 2", "Option 1".
pub(crate) fn is_generic_label(label: &str) -> bool {
    let l = label.trim().trim_end_matches([':', '.', ')', '-']).trim().to_lowercase();
    if l.is_empty() {
        return true;
    }
    if l.chars().count() == 1 || l.chars().all(|c| c.is_ascii_digit()) {
        return l.chars().all(|c| c.is_alphanumeric());
    }
    for w in ["variant", "option", "take", "version", "вариант", "опция", "версия", "вариация"] {
        if let Some(rest) = l.strip_prefix(w) {
            let r = rest.trim();
            if r.is_empty() || (r.chars().count() <= 2 && r.chars().all(|c| c.is_alphanumeric())) {
                return true;
            }
        }
    }
    false
}

/// The label a take shows: the model's own when it says something, else the take's first heading or first line (40 characters at most), else "".
pub(crate) fn clean_label(label: &str, body: &str) -> String {
    if !is_generic_label(label) {
        return label.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect();
    }
    let strip = |l: &str| l.trim().trim_start_matches(['#', '>', '-', '*', '•', ' ']).trim().trim_end_matches(['*', ':', ' ']).trim().to_string();
    let lines: Vec<&str> = body.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("```") && !l.starts_with(":::")).collect();
    let pick = lines.iter().find(|l| l.starts_with('#')).or_else(|| lines.first()).map(|l| strip(l)).unwrap_or_default();
    let chars: Vec<char> = pick.chars().collect();
    if chars.len() <= 40 {
        return pick;
    }
    let cut: String = chars[..40].iter().collect();
    match cut.rfind(' ') {
        Some(i) if i >= 15 => cut[..i].trim_end_matches([',', ';', ':', '-']).to_string(),
        _ => cut,
    }
}

/// The letter of take `n` (1 = A)
pub(crate) fn take_letter(n: i64) -> char {
    char::from_u32(64 + n.clamp(1, 26) as u32).unwrap_or('A')
}

/// The first question of an ask that comes with takes: which one to continue from (several = combine). The options are the takes.
pub(crate) fn take_question(takes: &[(i64, String)]) -> Question {
    let options = takes.iter().map(|(n, label)| {
        let text = if label.trim().is_empty() || is_generic_label(label) { take_letter(*n).to_string() } else { format!("{} — {}", take_letter(*n), label.trim()) };
        Opt { label: text.chars().take(LABEL_MAX).collect(), ..Default::default() }
    }).collect();
    Question { id: "take".into(), header: "Take".into(), question: "Which take should I continue from? (tick two or more to combine them)".into(), multi: true, options, ..Default::default() }
}

/// The takes an answer chose (their numbers), when the ask has a `take` question
pub(crate) fn take_numbers(ask: &Ask, answers: &Answers) -> Vec<i64> {
    let Some(q) = ask.questions.iter().find(|q| q.id == "take") else { return vec![] };
    let Some(item) = answers.items.iter().find(|a| a.id == "take") else { return vec![] };
    let mut out: Vec<i64> = item.choices.iter().filter(|c| q.options.iter().any(|o| &o.label == *c)).filter_map(|c| {
        c.chars().next().filter(char::is_ascii_uppercase).map(|l| l as i64 - 64)
    }).collect();
    out.sort();
    out.dedup();
    out
}

/// Several asks as one: a question that repeats an earlier one is dropped, a clashing id is renamed, at most `cap` questions.
pub(crate) fn merge(asks: Vec<Ask>, cap: usize) -> Ask {
    let mut out = Ask::default();
    for a in asks {
        if out.reason.is_empty() {
            out.reason = a.reason.clone();
        }
        for mut q in a.questions {
            if out.questions.len() >= cap || out.questions.iter().any(|e| same_question(e, &q)) {
                continue;
            }
            let mut n = out.questions.len() + 1;
            while out.questions.iter().any(|e| e.id == q.id) {
                q.id = format!("q{n}");
                n += 1;
            }
            out.questions.push(q);
        }
    }
    out
}

/// The `take` question first, then the model's questions (at most `MAX_QUESTIONS` in all)
pub(crate) fn with_take(ask: Ask, takes: &[(i64, String)]) -> Ask {
    let mut questions = vec![take_question(takes)];
    questions.extend(ask.questions.into_iter().filter(|q| q.id != "take"));
    questions.truncate(MAX_QUESTIONS);
    Ask { questions, reason: ask.reason, assumed_from_lore: ask.assumed_from_lore, round: ask.round, rounds: ask.rounds, kind: ask.kind }
}

// ── questions written as prose ─────────────────────────────────────────────────────────────────────────────────────

fn strip_marks(line: &str) -> String {
    line.trim().trim_start_matches(['>', ' ']).replace("**", "").replace('*', "").trim().to_string()
}

fn strip_number(line: &str) -> Option<String> {
    let t = line.trim();
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits <= 2 {
        let rest = &t[digits..];
        if let Some(r) = rest.strip_prefix(['.', ')']) {
            return Some(r.trim().to_string());
        }
    }
    for b in ["- ", "• ", "* ", "– ", "— "] {
        if let Some(r) = t.strip_prefix(b) {
            return Some(r.trim().to_string());
        }
    }
    None
}

fn option_text(line: &str) -> Option<String> {
    let t = line.trim();
    let mut cs = t.chars();
    let (a, b) = (cs.next()?, cs.next()?);
    if a.is_alphabetic() && (b == ')' || b == '.') && t.chars().nth(2).is_some_and(char::is_whitespace) {
        return Some(t.chars().skip(3).collect::<String>().trim().to_string());
    }
    for bullet in ["- ", "• ", "* ", "– ", "— "] {
        if let Some(r) = t.strip_prefix(bullet) {
            return Some(r.trim().to_string());
        }
    }
    None
}

fn marker_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)(?:^|[\s(\[—–-])(?:options|option|choices|choice|варианты ответа|варианты|вариант|выбор|opts)\s*[:：]\s*").unwrap())
}

fn meta_re() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)(?:^|\s)(?:i asked the gm|i asked the game master|i asked you|я спросил[аи]? (?:у )?(?:гм|мастера|вас)[а-я]{0,3}|я задал[аи]? (?:вопросы|гм)[^:\n]{0,20})\s*[:：]\s*$").unwrap())
}

/// `Question? Options: A; B (why); C` → the question and the text after the marker. None when the line holds no `Options:` marker with something after it.
fn split_inline_options(body: &str) -> Option<(String, String)> {
    let m = marker_re().find(body)?;
    let after = body[m.end()..].trim();
    if after.is_empty() {
        return None;
    }
    let before = body[..m.start()].trim().trim_end_matches(['(', '[', '—', '–', '-']).trim();
    Some((before.to_string(), after.to_string()))
}

/// A line that is only `Options: …` (the list of the question above it).
fn options_line(line: &str) -> Option<String> {
    let t = strip_marks(line);
    let t = strip_number(&t).unwrap_or(t);
    let m = marker_re().find(&t)?;
    if t[..m.start()].trim().is_empty() && m.start() <= 1 {
        let after = t[m.end()..].trim();
        return if after.is_empty() { None } else { Some(after.to_string()) };
    }
    None
}

/// `A (why); B; C (why)` → options with their parenthetical hints as descriptions. Splits on `;` outside brackets, else on `|`, else on commas/slashes outside brackets.
fn split_options(s: &str) -> (Vec<Opt>, bool) {
    let mut multi = false;
    let mut s = s.trim().trim_end_matches(['.', ';']).trim().to_string();
    for tail in ["(several may be chosen)", "(multiple)", "(можно несколько)", "(можно выбрать несколько)"] {
        if s.to_lowercase().ends_with(tail) {
            s = s[..s.len() - tail.len()].trim().trim_end_matches(['.', ';']).trim().to_string();
            multi = true;
        }
    }
    let split_on = |s: &str, seps: &[char]| -> Vec<String> {
        let (mut out, mut cur, mut depth) = (Vec::new(), String::new(), 0i32);
        for c in s.chars() {
            match c {
                '(' | '[' | '（' => depth += 1,
                ')' | ']' | '）' => depth = (depth - 1).max(0),
                _ => {}
            }
            if depth == 0 && seps.contains(&c) {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.push(c);
            }
        }
        out.push(cur);
        out.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
    };
    let mut parts = split_on(&s, &[';', '；', '\n']);
    if parts.len() < 2 { parts = split_on(&s, &['|']); }
    if parts.len() < 2 {
        let by = split_on(&s, &[',', '，', '/']);
        if by.len() >= 2 && by.iter().all(|p| p.chars().count() <= 40) { parts = by; }
    }
    let mut out: Vec<Opt> = Vec::new();
    for p in parts {
        let mut p = strip_marks(&p);
        // a leading "A) " / "b. " / "1) "
        let cs: Vec<char> = p.chars().collect();
        if cs.len() > 3 && (cs[0].is_alphanumeric()) && (cs[1] == ')' || cs[1] == '.') && cs[2].is_whitespace() {
            p = cs[3..].iter().collect::<String>().trim().to_string();
        }
        let mut recommended = false;
        for mark in ["★", "(recommended)", "(рекомендую)", "(рекомендуется)", "[recommended]"] {
            if p.to_lowercase().contains(mark) {
                recommended = true;
                p = p.replace(mark, "").replace(&mark.to_uppercase(), "").trim().to_string();
            }
        }
        let p = p.trim().trim_end_matches(['.', ';']).trim().to_string();
        let (label, description) = if let (Some(open), true) = (p.find(['(', '（']), p.ends_with([')', '）'])) {
            let l = p[..open].trim().to_string();
            let d = p[open..].trim_start_matches(['(', '（']).trim_end_matches([')', '）']).trim().to_string();
            if l.is_empty() { (p.clone(), String::new()) } else { (l, d) }
        } else if let Some((l, d)) = [" — ", " – ", " - ", ": "].iter().find_map(|sep| p.split_once(sep)).filter(|(l, _)| l.chars().count() <= 40 && !l.is_empty()) {
            (l.trim().to_string(), d.trim().to_string())
        } else {
            (p.clone(), String::new())
        };
        if !label.is_empty() {
            out.push(Opt { label, description, recommended, ..Default::default() });
        }
    }
    (out, multi)
}

fn is_question_line(line: &str) -> bool {
    let t = strip_marks(line);
    let body = strip_number(&t).unwrap_or_else(|| t.clone());
    let b = body.trim_end();
    b.ends_with('?') || b.ends_with('？') || (strip_number(&t).is_some() && split_inline_options(b).is_some_and(|(q, _)| q.chars().count() >= 8))
}

fn is_questions_header(line: &str) -> bool {
    let t = strip_marks(line).to_lowercase();
    t.ends_with(':') && ["question", "вопрос", "a few questions", "уточн", "clarif", "to decide", "что нужно уточнить", "i asked", "я спросил", "я задал", "key forks", "before i write"].iter().any(|w| t.starts_with(w))
}

/// What a prose scan found: the text without the questions, the questions, and whether the shape was unmistakable (an `Options:` list or the "I asked the GM:" header) so the server may turn it into a card by itself.
pub(crate) struct ProseAsk {
    pub rest: String,
    pub ask: Ask,
    pub strong: bool,
}

/// Remove the "I asked the GM:" style header the history uses (the model copies it): from the end of a line, or a line of its own. Returns the text and whether one was removed.
pub(crate) fn strip_meta(text: &str) -> (String, bool) {
    let mut found = false;
    let mut lines: Vec<String> = Vec::new();
    for l in text.lines() {
        if meta_re().is_match(l) {
            found = true;
            let cut = meta_re().find(l).map(|m| l[..m.start()].trim_end().to_string()).unwrap_or_default();
            if !cut.is_empty() { lines.push(cut); }
        } else {
            lines.push(l.to_string());
        }
    }
    (lines.join("\n").trim().to_string(), found)
}

/// Questions the model wrote as plain text at the end of a text (a run of lines that end in "?", optionally numbered, each with `a)` / `-` option lines
/// or an `Options: A; B (why); C` list under it or after it on the same line): the text without them, and the questions. None when the end of the text holds no such run.
pub(crate) fn scan_prose_questions(text: &str) -> Option<(String, Ask)> {
    scan_prose(text).map(|p| (p.rest, p.ask))
}

pub(crate) fn scan_prose(text: &str) -> Option<ProseAsk> {
    // a header glued to the end of the preface ("…before writing. I asked the GM:") goes onto its own line first
    let spaced = {
        let mut out = String::new();
        for l in text.lines() {
            if let Some(m) = meta_re().find(l) {
                out.push_str(l[..m.start()].trim_end());
                out.push_str("\nI asked the GM:\n");
            } else {
                out.push_str(l);
                out.push('\n');
            }
        }
        out
    };
    // a numbered line whose `Options:` list is on the next line is one line
    let mut joined: Vec<String> = Vec::new();
    for l in spaced.lines() {
        if let Some(o) = options_line(l) {
            if let Some(prev) = joined.last_mut() {
                if !prev.trim().is_empty() && strip_number(&strip_marks(prev)).is_some() && !is_question_line(prev) && options_line(prev).is_none() {
                    *prev = format!("{} Options: {o}", prev.trim_end_matches([':', ' ']));
                    continue;
                }
            }
        }
        joined.push(l.to_string());
    }
    let lines: Vec<&str> = joined.iter().map(String::as_str).collect();
    let mut end = lines.len();
    while end > 0 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    let mut i = end;
    while i > 0 {
        let l = lines[i - 1];
        if l.trim().is_empty() || is_question_line(l) || option_text(l).is_some() || options_line(l).is_some() || is_questions_header(l) {
            i -= 1;
        } else {
            break;
        }
    }
    // the run starts at its first question; bullets above it belong to the text
    let first_q = (i..end).find(|&k| is_question_line(lines[k]))?;
    let mut start = first_q;
    // a "Questions:" line right above stays with them
    let mut above = start;
    while above > 0 && lines[above - 1].trim().is_empty() {
        above -= 1;
    }
    let mut header = false;
    if above > 0 && is_questions_header(lines[above - 1]) {
        start = above - 1;
        let h = strip_marks(lines[above - 1]).to_lowercase();
        header = ["i asked", "я спросил", "я задал"].iter().any(|w| h.starts_with(w));
    }
    // (question, options, multi)
    let mut qs: Vec<(String, Vec<Opt>, bool)> = Vec::new();
    let mut with_options = false;
    for l in &lines[first_q..end] {
        if l.trim().is_empty() || is_questions_header(l) {
            continue;
        }
        if is_question_line(l) {
            let t = strip_marks(l);
            let q = strip_number(&t).unwrap_or(t);
            match split_inline_options(&q) {
                Some((qq, o)) => {
                    let (opts, multi) = split_options(&o);
                    with_options |= opts.len() >= 2;
                    qs.push((qq, opts, multi));
                }
                None => qs.push((q, vec![], false)),
            }
        } else if let Some(o) = options_line(l) {
            if let Some(last) = qs.last_mut() {
                let (opts, multi) = split_options(&o);
                with_options |= opts.len() >= 2;
                last.1 = opts;
                last.2 = multi;
            }
        } else if let (Some(o), Some(last)) = (option_text(l), qs.last_mut()) {
            let (mut one, _) = split_options(&strip_marks(&o));
            if let Some(x) = one.pop() { last.1.push(x); }
        }
    }
    let items: Vec<Value> = qs.iter().enumerate().map(|(n, (q, opts, multi))| {
        let low = q.to_lowercase();
        let multi = *multi || ["all that apply", "pick several", "choose several", "select several", "one or more", "можно несколько", "выберите все подходящие", "все подходящие", "несколько вариантов"].iter().any(|k| low.contains(k));
        let q = if q.trim_end().ends_with(['?', '？']) { q.clone() } else if q.trim().is_empty() { String::new() } else { format!("{}?", q.trim_end_matches([':', '.', ' '])) };
        json!({
            "question": q, "multi": multi, "optional": n >= MAX_QUESTIONS,
            "options": opts.iter().map(|o| json!({"label": o.label, "description": o.description, "recommended": o.recommended})).collect::<Vec<_>>(),
        })
    }).collect();
    let ask = normalize(&json!({"questions": items})).ok()?;
    let rest = lines[..start].join("\n").trim().to_string();
    Some(ProseAsk { rest, ask, strong: with_options || header })
}

// ── parsing ────────────────────────────────────────────────────────────────────────────────────────────────────────

/// Drop commas that sit right before a closing bracket (outside strings).
fn without_trailing_commas(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let (mut in_str, mut esc) = (false, false);
    for (i, &c) in chars.iter().enumerate() {
        if in_str {
            out.push(c);
            if esc { esc = false; } else if c == '\\' { esc = true; } else if c == '"' { in_str = false; }
            continue;
        }
        if c == '"' {
            in_str = true;
        } else if c == ',' {
            let next = chars[i + 1..].iter().find(|x| !x.is_whitespace());
            if matches!(next, Some('}') | Some(']')) {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// A strict parse first, then trailing commas removed, then the first `{`/`[` to the last `}`/`]`. A ```json fence around the object is dropped.
pub(crate) fn parse_lenient(body: &str) -> Option<Value> {
    let mut text = body.trim();
    if text.starts_with("```") {
        text = text.split_once('\n').map(|x| x.1).unwrap_or("");
        text = text.trim_end().strip_suffix("```").unwrap_or(text).trim();
    }
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        return Some(v);
    }
    let fixed = without_trailing_commas(text);
    if let Ok(v) = serde_json::from_str::<Value>(&fixed) {
        return Some(v);
    }
    let start = text.find(['{', '['])?;
    let end = text.rfind(['}', ']'])?;
    if end <= start {
        return None;
    }
    let slice = &text[start..=end];
    serde_json::from_str::<Value>(slice).ok().or_else(|| serde_json::from_str::<Value>(&without_trailing_commas(slice)).ok())
}

fn trunc(s: &str, n: usize) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    t.chars().take(n).collect::<String>().trim().to_string()
}

fn s_of(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_string()
}

fn is_other(label: &str) -> bool {
    let l = label.trim().to_lowercase();
    if l == "something else" || l == "else" {
        return true;
    }
    match l.strip_prefix("other") {
        Some(rest) => rest.is_empty() || rest.starts_with(['s', ' ', '(', ':', '…', '.', '/', '-', '—']),
        None => false,
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 32 && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Clean the model's questions by the D1 rules. Err only when no valid question is left.
pub(crate) fn normalize(v: &Value) -> Result<Ask, String> {
    let list = match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => match o.get("questions") {
            Some(Value::Array(a)) => a.clone(),
            // a single question given without the wrapper
            _ if o.get("question").is_some() => vec![v.clone()],
            _ => vec![],
        },
        _ => vec![],
    };
    let reason = if let Value::Object(o) = v { trunc(&s_of(o.get("reason")), REASON_MAX) } else { String::new() };
    let mut questions: Vec<Question> = Vec::new();
    for raw in list.iter() {
        if questions.len() > MAX_QUESTIONS {
            break;
        }
        let Some(o) = raw.as_object() else { continue };
        let text = trunc(&s_of(o.get("question").or_else(|| o.get("text"))), QUESTION_MAX);
        if text.chars().count() < 3 {
            continue;
        }
        let slot = questions.len() + 1;
        let mut id = s_of(o.get("id")).trim().to_lowercase();
        if !valid_id(&id) || questions.iter().any(|q| q.id == id) {
            id = format!("q{slot}");
            let mut n = slot;
            while questions.iter().any(|q| q.id == id) {
                n += 1;
                id = format!("q{n}");
            }
        }
        let header = {
            let h = trunc(&s_of(o.get("header")), HEADER_MAX);
            if h.is_empty() { trunc(&text, HEADER_MAX).trim_end_matches(['?', ':', '.', ',', ' ']).to_string() } else { h }
        };
        let mut options: Vec<Opt> = Vec::new();
        let multi = o.get("multi").and_then(Value::as_bool).unwrap_or(false);
        let raw_opts = o.get("options").or_else(|| o.get("choices")).and_then(Value::as_array).cloned().unwrap_or_default();
        for ro in raw_opts.iter() {
            let (label, description, recommended) = match ro {
                Value::String(s) => (trunc(s, LABEL_MAX), String::new(), false),
                Value::Object(oo) => (trunc(&s_of(oo.get("label").or_else(|| oo.get("name")).or_else(|| oo.get("title"))), LABEL_MAX), trunc(&s_of(oo.get("description").or_else(|| oo.get("desc"))), DESC_MAX),
                    matches!(oo.get("recommended").or_else(|| oo.get("default")), Some(Value::Bool(true))) || oo.get("recommended").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("true"))),
                _ => continue,
            };
            if label.is_empty() || is_other(&label) || options.iter().any(|x| x.label.to_lowercase() == label.to_lowercase()) {
                continue;
            }
            options.push(Opt { label, description, recommended, ..Default::default() });
        }
        options.truncate(MAX_OPTIONS);
        // a single-choice question has at most one recommended option: the first one the model marked
        if !multi {
            let mut seen = false;
            for op in options.iter_mut() {
                if op.recommended && seen { op.recommended = false; }
                seen |= op.recommended;
            }
        }
        if options.len() < 2 {
            // not enough real choices: the question is answered in free text
            options.clear();
        }
        let why = trunc(&s_of(o.get("why").or_else(|| o.get("because"))), WHY_MAX);
        let optional = matches!(o.get("optional"), Some(Value::Bool(true))) || o.get("optional").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("true"));
        let lim = |k: &str| o.get(k).and_then(Value::as_i64).unwrap_or(0).clamp(0, options.len() as i64);
        let (min, max) = (lim("min"), lim("max"));
        let max = if max > 0 && max < min { min } else { max };
        questions.push(Question { id, header, question: text, multi: o.get("multi").and_then(Value::as_bool).unwrap_or(false) || min > 1 || max > 1, options, why, optional, min, max });
    }
    // the card holds at most MAX_QUESTIONS required questions; a fifth is kept only when it is optional
    if questions.len() > MAX_QUESTIONS && !questions.last().is_some_and(|q| q.optional) {
        questions.truncate(MAX_QUESTIONS);
    }
    if questions.is_empty() {
        return Err("No valid question was found".into());
    }
    Ok(Ask { questions, reason, ..Default::default() })
}

/// The last CLOSED top-level `nd-ask` fence: its byte range in `text` and its body. A fence inside another fence, or one never closed, does not count.
pub(crate) fn find_block(text: &str) -> Option<(usize, usize, String)> {
    let mut found: Option<(usize, usize, String)> = None;
    // (info string, backticks, start of the opening line, start of the body)
    let mut open: Option<(String, usize, usize, usize)> = None;
    let mut pos = 0usize;
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut li = 0usize;
    while li < lines.len() {
        let line = lines[li];
        let start = pos;
        pos += line.len();
        let t = line.trim_end_matches(['\n', '\r']).trim_start_matches(' ');
        let ticks = t.chars().take_while(|c| *c == '`').count();
        match &open {
            None => {
                if ticks >= 3 && line.len() - line.trim_start_matches(' ').len() <= 3 {
                    open = Some((t[ticks..].trim().to_string(), ticks, start, pos));
                }
            }
            Some((info, n, ostart, bstart)) => {
                if ticks >= *n && t[ticks..].trim().is_empty() {
                    if info == "nd-ask" {
                        let mut body = text[*bstart..start].to_string();
                        let mut end = pos;
                        // a ```json fence written inside the block: its closer closed ours, so take the stray closer on the next line too
                        if body.trim_start().starts_with("```") {
                            if let Some(next) = lines.get(li + 1) {
                                if next.trim().chars().all(|c| c == '`') && next.trim().len() >= 3 {
                                    end = pos + next.len();
                                    li += 1;
                                    pos = end;
                                }
                            }
                        }
                        body = body.trim_matches('\n').to_string();
                        found = Some((*ostart, end, body));
                    }
                    open = None;
                }
            }
        }
        li += 1;
    }
    found
}

/// The preface (the text before the block plus any text after it) and the cleaned questions of an answer. None when there is no usable block.
pub(crate) fn split_answer(text: &str) -> Option<(String, Ask)> {
    let (start, end, body) = find_block(text)?;
    let ask = normalize(&parse_lenient(&body)?).ok()?;
    let (before, after) = (text[..start].trim(), text[end..].trim());
    let preface = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => before.to_string(),
        (true, false) => after.to_string(),
        (false, false) => format!("{before}\n\n{after}"),
    };
    Some((preface, ask))
}

/// True when the text has an `nd-ask` fence that is opened and not yet closed (an answer still being written).
pub(crate) fn has_open_block(text: &str) -> bool {
    let mut open: Option<(String, usize)> = None;
    for line in text.lines() {
        let t = line.trim_start_matches(' ');
        let ticks = t.chars().take_while(|c| *c == '`').count();
        match &open {
            None => if ticks >= 3 { open = Some((t[ticks..].trim().to_string(), ticks)); },
            Some((_, n)) => if ticks >= *n && t[ticks..].trim().is_empty() { open = None; },
        }
    }
    matches!(open, Some((info, _)) if info == "nd-ask")
}

// ── a block the model wrote badly (WB-17) ─────────────────────────────────────────────────────────────────────────────

/// What the repair request is told (one non-streamed call, `ASK_SCHEMA` as its format)
pub(crate) const REPAIR_SYSTEM: &str = "You repair a broken block of questions for a game master. The text below was meant to be JSON like {\"questions\": [{\"id\", \"header\", \"question\", \"multi\", \"options\": [{\"label\", \"description\", \"recommended\"}]}]} but is broken or cut off. Reply with the repaired JSON object only. Keep the questions and options that are there; add nothing; drop a question that is cut off in the middle.";

/// A block that is there but cannot be read: a closed `nd-ask` fence whose JSON does not parse, or one left open at the end of the answer (cut off).
/// `(the text without the block, the raw body of the block)`.
pub(crate) fn broken_block(text: &str) -> Option<(String, String)> {
    if let Some((start, end, body)) = find_block(text) {
        if split_answer(text).is_some() {
            return None;
        }
        let (before, after) = (text[..start].trim(), text[end..].trim());
        let rest = [before, after].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join("\n\n");
        return Some((rest, body));
    }
    if has_open_block(text) {
        let mut at = 0usize;
        let mut found: Option<usize> = None;
        for line in text.split_inclusive('\n') {
            if line.trim_start_matches(' ').starts_with("```nd-ask") {
                found = Some(at);
            }
            at += line.len();
        }
        let i = found?;
        let body = text[i..].split_once('\n').map(|x| x.1).unwrap_or("").to_string();
        return Some((text[..i].trim().to_string(), body));
    }
    None
}

/// Why a block could not be used, in a few words (for the message's diagnostics)
pub(crate) fn why_unreadable(raw: &str) -> String {
    match parse_lenient(raw) {
        None => if raw.trim_end().ends_with('}') || raw.trim_end().ends_with(']') { "it is not valid JSON".into() } else { "it is cut off or not valid JSON".into() },
        Some(v) => match normalize(&v) { Err(e) => e.to_lowercase(), Ok(_) => "it could not be used".into() },
    }
}

/// The question sentences that can still be read out of a broken block: every `"question": "…"` value. Never the JSON itself.
pub(crate) fn salvage_questions(raw: &str) -> Vec<String> {
    let re = regex::Regex::new(r#""(?:question|text)"\s*:\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let mut out: Vec<String> = Vec::new();
    for c in re.captures_iter(raw) {
        let q = c[1].replace("\\\"", "\"").replace("\\n", " ").trim().to_string();
        if q.chars().count() >= 3 && !out.contains(&q) {
            out.push(q.chars().take(QUESTION_MAX).collect());
        }
    }
    out.truncate(MAX_QUESTIONS);
    out
}

/// The text that replaces a block that could not be repaired: the questions as a quoted list (from the plain-text scan or what could be read out of the
/// block), else a short sentence. Never raw JSON.
pub(crate) fn unreadable_text(rest: &str, raw: &str) -> String {
    let lines = salvage_questions(raw);
    let list = if lines.is_empty() { "(The AI tried to ask something, but the questions could not be read.)".to_string() } else { lines.iter().map(|q| format!("> {q}")).collect::<Vec<_>>().join("\n") };
    if rest.trim().is_empty() { list } else { format!("{}\n\n{list}", rest.trim()) }
}

// ── no question twice ──────────────────────────────────────────────────────────────────────────────────────────────

/// lower-case alphanumerics with single spaces
pub(crate) fn key(q: &str) -> String {
    let mut out = String::new();
    let mut gap = true;
    for c in q.chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            gap = false;
        } else if !gap {
            out.push(' ');
            gap = true;
        }
    }
    out.trim().to_string()
}

fn words(k: &str) -> std::collections::BTreeSet<&str> {
    k.split(' ').filter(|w| !w.is_empty()).collect()
}

fn same_question(a: &Question, b: &Question) -> bool {
    let (ka, kb) = (key(&a.question), key(&b.question));
    if ka == kb {
        return true;
    }
    let labels = |q: &Question| { let mut l: Vec<String> = q.options.iter().map(|o| key(&o.label)).collect(); l.sort(); l };
    if a.id == b.id && !a.options.is_empty() && labels(a) == labels(b) {
        return true;
    }
    let (wa, wb) = (words(&ka), words(&kb));
    if wa.is_empty() || wb.is_empty() {
        return false;
    }
    let inter = wa.intersection(&wb).count() as f64;
    let union = wa.union(&wb).count() as f64;
    inter / union >= 0.8
}

/// The questions of `new` that were not asked in `earlier`, and how many were dropped.
pub(crate) fn dedupe(new: Ask, earlier: &[Ask]) -> (Ask, usize) {
    let total = new.questions.len();
    let kept: Vec<Question> = new.questions.into_iter().filter(|q| !earlier.iter().any(|a| a.questions.iter().any(|e| same_question(q, e)))).collect();
    let dropped = total - kept.len();
    (Ask { questions: kept, reason: new.reason, assumed_from_lore: new.assumed_from_lore, round: new.round, rounds: new.rounds, kind: new.kind }, dropped)
}

/// (WB-18) Questions the GM already decided for this project (a remembered "Tone: grim"): a question whose header, or whose wording, is the label of a
/// remembered choice is dropped. Returns the rest and how many were dropped.
pub(crate) fn drop_decided(ask: Ask, prefs: &[String]) -> (Ask, usize) {
    if prefs.is_empty() { return (ask, 0); }
    let labels: Vec<String> = prefs.iter().filter_map(|p| p.split_once(':').map(|x| key(x.0))).filter(|k| !k.is_empty()).collect();
    let total = ask.questions.len();
    let kept: Vec<Question> = ask.questions.into_iter().filter(|q| {
        let (h, text) = (key(&q.header), format!(" {} ", key(&q.question)));
        !labels.iter().any(|l| *l == h || text.contains(&format!(" {l} ")))
    }).collect();
    let dropped = total - kept.len();
    (Ask { questions: kept, reason: ask.reason, assumed_from_lore: ask.assumed_from_lore, round: ask.round, rounds: ask.rounds, kind: ask.kind }, dropped)
}

/// (WB-18) What "Remember" stores: one line per ticked question, "Header: the answer" (the GM's choices and Other text). Questions the GM left to the AI are skipped.
pub(crate) fn pref_lines(ask: &Ask, answers: &Answers, ids: &[String]) -> Vec<String> {
    ids.iter().filter_map(|id| {
        let q = ask.questions.iter().find(|q| &q.id == id && q.id != "take")?;
        let item = answers.items.iter().find(|a| &a.id == id)?;
        let words = answer_words_plain(item);
        if words.is_empty() { return None; }
        Some(format!("{}: {}", q.header.trim(), words).chars().take(200).collect())
    }).collect()
}

fn answer_words_plain(item: &AnswerItem) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !item.choices.is_empty() { parts.push(item.choices.join(", ")); }
    if !item.other.is_empty() { parts.push(item.other.clone()); }
    parts.join("; ")
}

// ── answers ────────────────────────────────────────────────────────────────────────────────────────────────────────

/// The GM's answers by the D1 rules: every question needs a choice or an Other text; choices are labels of that question; a single-choice question takes one.
pub(crate) fn validate_answers(ask: &Ask, input: &Value) -> Result<Answers, String> {
    // (WB-16) "Accept recommended": every question not answered explicitly takes its recommended option, and one without a recommendation is left to the model
    let accepted: Value;
    let input = if input.get("accept_recommended").and_then(Value::as_bool).unwrap_or(false) {
        let given: Vec<Value> = input.get("answers").and_then(Value::as_array).cloned().unwrap_or_default();
        let list: Vec<Value> = ask.questions.iter().map(|q| {
            let mine = given.iter().find(|a| a.get("id").and_then(Value::as_str) == Some(q.id.as_str()));
            let filled = mine.is_some_and(|a| a.get("decide").and_then(Value::as_bool).unwrap_or(false) || a.get("choices").and_then(Value::as_array).is_some_and(|c| !c.is_empty()) || a.get("other").and_then(Value::as_str).is_some_and(|o| !o.trim().is_empty()));
            if filled { return mine.cloned().unwrap_or(Value::Null); }
            let picks: Vec<String> = q.options.iter().filter(|o| o.recommended).map(|o| o.label.clone()).collect();
            if picks.is_empty() { json!({"id": q.id, "decide": true}) } else { json!({"id": q.id, "choices": picks}) }
        }).collect();
        accepted = json!({"answers": list, "note": input.get("note").cloned().unwrap_or(Value::Null)});
        &accepted
    } else { input };
    let list = input.get("answers").and_then(Value::as_array).ok_or("answers must be a list")?;
    let note = input.get("note").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if note.chars().count() > NOTE_MAX {
        return Err(format!("The note is too long ({NOTE_MAX} characters at most)"));
    }
    for a in list {
        let id = a.get("id").and_then(Value::as_str).unwrap_or("");
        if !ask.questions.iter().any(|q| q.id == id) {
            return Err(format!("There is no question \"{id}\""));
        }
    }
    let mut items = Vec::new();
    for q in &ask.questions {
        let given: Vec<&Value> = list.iter().filter(|a| a.get("id").and_then(Value::as_str) == Some(q.id.as_str())).collect();
        if given.len() > 1 {
            return Err(format!("Question \"{}\" is answered twice", q.id));
        }
        let a = given.first().copied().unwrap_or(&Value::Null);
        let other = a.get("other").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if other.chars().count() > OTHER_MAX {
            return Err(format!("The free-text answer to \"{}\" is too long ({OTHER_MAX} characters at most)", q.header));
        }
        let decide = a.get("decide").and_then(Value::as_bool).unwrap_or(false);
        let mut choices: Vec<String> = Vec::new();
        for c in a.get("choices").and_then(Value::as_array).cloned().unwrap_or_default() {
            let c = c.as_str().unwrap_or("").trim().to_string();
            let Some(opt) = q.options.iter().find(|o| o.label.to_lowercase() == c.to_lowercase()) else {
                return Err(format!("\"{c}\" is not one of the choices of \"{}\"", q.header));
            };
            if !choices.contains(&opt.label) {
                choices.push(opt.label.clone());
            }
        }
        // (WB-44) the GM may always tick several, even when the model declared a single choice; min / max only bound the count
        if q.max > 0 && choices.len() as i64 > q.max && !decide {
            return Err(format!("\"{}\": pick at most {} (you picked {})", q.header, q.max, choices.len()));
        }
        if q.min > 0 && !choices.is_empty() && (choices.len() as i64) < q.min && !decide {
            return Err(format!("\"{}\": pick at least {} (you picked {})", q.header, q.min, choices.len()));
        }
        // (WB-29) a question may stay open: the model decides it (a card the GM cannot finish must never trap them)
        if decide { choices.clear(); }
        items.push(AnswerItem { id: q.id.clone(), choices, other, decide });
    }
    if note.is_empty() && items.iter().all(|i| i.choices.is_empty() && i.other.is_empty() && !i.decide) {
        return Err("Answer at least one question, write a note, or skip the questions.".into());
    }
    Ok(Answers { items, note })
}

fn answer_line(item: &AnswerItem) -> String {
    let mut parts: Vec<String> = Vec::new();
    if item.choices.len() > 1 {
        parts.push(format!("Selected: {}", item.choices.join(", ")));
    } else if !item.choices.is_empty() {
        parts.push(item.choices.join(", "));
    }
    if !item.other.is_empty() {
        parts.push(format!("Other: \"{}\"", item.other));
    }
    if item.decide && !item.other.is_empty() {
        parts.push("(use that as the constraint; decide the rest and say what you chose)".into());
    }
    if item.decide && parts.is_empty() {
        return "(you decide; say in one line what you chose)".into();
    }
    if parts.is_empty() {
        return "(no answer: decide yourself)".into();
    }
    parts.join("; ")
}

/// "Continue from take B (“Harbor feud”)" / "Combine takes A and C": what a `take` answer says
fn take_sentence(ask: &Ask, answers: &Answers) -> String {
    let nums = take_numbers(ask, answers);
    let Some(q) = ask.questions.iter().find(|q| q.id == "take") else { return String::new() };
    let name = |n: i64| -> String {
        let l = q.options.iter().find(|o| o.label.starts_with(take_letter(n))).map(|o| o.label.clone()).unwrap_or_default();
        match l.split_once(" — ") { Some((_, t)) => format!("take {} (“{}”)", take_letter(n), t), None => format!("take {}", take_letter(n)) }
    };
    match nums.len() {
        0 => "Continue from the take you think best.".into(),
        1 => format!("Continue from {}.", name(nums[0])),
        _ => {
            let letters: Vec<String> = nums.iter().map(|n| take_letter(*n).to_string()).collect();
            let (last, head) = letters.split_last().map(|(l, h)| (l.clone(), h.join(", "))).unwrap_or_default();
            format!("Combine takes {head} and {last}, keeping the best of each.")
        }
    }
}

/// The message the model sees as the GM's reply (D1). A `take` question (variants with questions) is answered first, as a sentence.
pub(crate) fn answer_text(ask: &Ask, answers: &Answers) -> String {
    let has_take = ask.questions.iter().any(|q| q.id == "take");
    let mut out = String::new();
    if has_take {
        out.push_str(&take_sentence(ask, answers));
        if let Some(o) = answers.items.iter().find(|a| a.id == "take").map(|a| a.other.clone()).filter(|o| !o.is_empty()) {
            out.push_str(&format!(" Also: \"{o}\"."));
        }
        out.push('\n');
    }
    let rest: Vec<&Question> = ask.questions.iter().filter(|q| q.id != "take").collect();
    if !rest.is_empty() || !has_take {
        out.push_str("My answers to your questions:");
        for (i, q) in rest.iter().enumerate() {
            let mut line = answers.items.iter().find(|a| a.id == q.id).map(answer_line).unwrap_or_default();
            if q.optional && line == "(no answer: decide yourself)" { line = "(your choice)".into(); }
            out.push_str(&format!("\n{}. {} → {}", i + 1, q.question, line));
        }
    }
    if !answers.note.is_empty() {
        out.push_str(&format!("\nNote: {}", answers.note));
    }
    out.push_str("\nContinue the task now with these answers. Do not ask these questions again.");
    out
}

pub(crate) fn skip_text_for(ask: &Ask) -> String {
    if ask.questions.iter().any(|q| q.id == "take") { format!("{} Continue from the take you think best.", skip_text()) } else { skip_text().to_string() }
}

pub(crate) fn skip_text() -> &'static str {
    "I'd rather not answer these questions. Decide yourself, say in one line each what you assumed, and continue."
}

/// What an asking message is in the history sent with later requests: its preface plus the questions as the very `nd-ask` block the model is told to write
/// (never a prose list such as "I asked the GM: 1. … Options: …": a model copies what it sees in its own earlier turns, and a copied prose list gets no card).
pub(crate) fn history_text(preface: &str, ask: &Ask) -> String {
    let mut out = preface.trim().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    let qs: Vec<Value> = ask.questions.iter().map(|q| {
        let mut o = json!({"id": q.id, "header": q.header, "question": q.question, "multi": q.multi, "options": q.options.iter().map(|o| json!({"label": o.label, "description": o.description})).collect::<Vec<_>>()});
        if !q.why.is_empty() { o["why"] = json!(q.why); }
        o
    }).collect();
    out.push_str(&format!("```nd-ask\n{}\n```", json!({"questions": qs})));
    out
}

/// The questions rendered as a plain quoted list (a second ask the server may not honour is shown, not lost).
pub(crate) fn quoted_list(ask: &Ask) -> String {
    ask.questions.iter().map(|q| format!("> {}", q.question)).collect::<Vec<_>>().join("\n")
}

/// The answer of a turn as the `ask` object saved on its chat message.
pub(crate) fn message_ask(id: i64, status: &str, ask: &Ask) -> Value {
    let mut v = ask.to_value();
    v["id"] = json!(id);
    v["status"] = json!(status);
    v
}

/// `::: variant <label>` … `:::` sections the model wrote in one answer (D4). Only a closed section outside a
/// code fence is a variant, and a single one is not a set: then the text stands as it is. Returns the text
/// with the sections taken out, and the `(label, body)` pairs in order.
pub(crate) fn split_variants(text: &str) -> (String, Vec<(String, String)>) {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut keep: Vec<String> = Vec::new();
    let mut fence = false;
    let mut open: Option<(String, Vec<String>)> = None;
    for line in text.lines() {
        let t = line.trim_end();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            match &mut open { Some(o) => o.1.push(line.to_string()), None => keep.push(line.to_string()) }
            continue;
        }
        if fence {
            // inside a code block: `:::` means nothing here
            match &mut open { Some(o) => o.1.push(line.to_string()), None => keep.push(line.to_string()) }
            continue;
        }
        if let Some(o) = &mut open {
            if t.trim() == ":::" {
                out.push((o.0.clone(), o.1.join("\n").trim().to_string()));
                open = None;
                continue;
            }
            o.1.push(line.to_string());
            continue;
        }
        if let Some(rest) = t.trim().strip_prefix("::: variant") {
            let label: String = rest.trim().chars().take(60).collect();
            if !label.is_empty() {
                open = Some((label, Vec::new()));
                continue;
            }
        }
        keep.push(line.to_string());
    }
    // an unclosed last section was still being written: it stays in the text where it is
    if let Some((label, body)) = open {
        keep.push(format!("::: variant {label}"));
        keep.extend(body);
    }
    if out.len() < 2 {
        return (text.to_string(), Vec::new());
    }
    // the parts around the sections are joined with one blank line, not with the paragraphs they left behind
    let mut rest = keep.join("\n");
    while rest.contains("\n\n\n") {
        rest = rest.replace("\n\n\n", "\n\n");
    }
    (rest.trim().to_string(), out)
}

/// The saved questions of an ask row with the id and the status they have now, for a run or a job view.
pub(crate) fn saved(db: &Connection, ask_id: i64) -> Option<Value> {
    if ask_id <= 0 {
        return None;
    }
    let (q, status, answers): (String, String, String) = db.query_row("SELECT questions_json, status, answers_json FROM ai_asks WHERE id=?1", rusqlite::params![ask_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
    let mut out = serde_json::from_str::<Value>(&q).ok()?;
    out["id"] = json!(ask_id);
    out["status"] = json!(status);
    if let Ok(a) = serde_json::from_str::<Value>(&answers) {
        if a.is_object() {
            out["answers"] = a;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(body: &str) -> String {
        format!("I need a choice.\n```nd-ask\n{body}\n```\n")
    }

    const CLEAN: &str = r#"{"questions": [
        {"id": "tier", "header": "Tier", "question": "Which tier should this enemy be built for?", "multi": false,
         "options": [{"label": "Tier 1", "description": "Street level"}, {"label": "Tier 2", "description": "Veterans"}]},
        {"id": "role", "header": "Role", "question": "What is its job in the fight?", "multi": true,
         "options": [{"label": "Bruiser", "description": "Soaks hits"}, {"label": "Sniper", "description": "Range"}, {"label": "Controller", "description": "Conditions"}]}],
        "reason": "The rules define four tiers."}"#;

    #[test]
    fn a_clean_block_parses() {
        let (pre, ask) = split_answer(&block(CLEAN)).unwrap();
        assert_eq!(pre, "I need a choice.");
        assert_eq!(ask.questions.len(), 2);
        assert_eq!(ask.questions[0].id, "tier");
        assert_eq!(ask.questions[1].options.len(), 3);
        assert!(ask.questions[1].multi && !ask.questions[0].multi);
        assert_eq!(ask.reason, "The rules define four tiers.");
        assert!(serde_json::from_str::<Value>(ASK_SCHEMA).is_ok(), "the schema is valid JSON");
    }

    #[test]
    fn lenient_forms_are_accepted() {
        // a top-level array, `choices`, plain strings as options, a trailing comma
        let v = parse_lenient(r#"[{"question": "Which road?", "choices": ["North", "South",],},]"#).unwrap();
        let ask = normalize(&v).unwrap();
        assert_eq!(ask.questions[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["North", "South"]);
        assert_eq!(ask.questions[0].id, "q1");
        // a json fence inside the block
        let t = "```nd-ask\n```json\n{\"questions\": [{\"question\": \"Which road?\", \"options\": [\"North\", \"South\"]}]}\n```\n```\nafter";
        let (pre, ask) = split_answer(t).unwrap();
        assert_eq!(ask.questions.len(), 1, "{ask:?}");
        assert_eq!(pre, "after");
        // prose around the object
        assert!(parse_lenient("Here: {\"questions\": []} done").is_some());
        assert!(parse_lenient("no json at all").is_none());
    }

    #[test]
    fn other_options_are_dropped_and_limits_apply() {
        let qs: Vec<Value> = (0..5).map(|i| json!({"question": format!("Question number {i}?"), "options": ["a", "b", "Other", "Something else", "c", "d", "e", "f"]})).collect();
        let ask = normalize(&json!({"questions": qs})).unwrap();
        assert_eq!(ask.questions.len(), 4, "5 questions keep the first 4");
        assert_eq!(ask.questions[0].options.len(), 4, "6 options keep 4");
        assert!(ask.questions[0].options.iter().all(|o| !is_other(&o.label)));
        let long = normalize(&json!({"questions": [{"question": "Which?", "header": "A header that is thirty chars", "options": ["x", "y"]}]})).unwrap();
        assert_eq!(long.questions[0].header.chars().count(), 16);
        let dup = normalize(&json!({"questions": [{"id": "a", "question": "First?", "options": ["x", "y"]}, {"id": "a", "question": "Second?", "options": ["x", "y"]}, {"id": "BAD ID!", "question": "Third?", "options": ["x", "y"]}]})).unwrap();
        assert_eq!(dup.questions.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), vec!["a", "q2", "q3"]);
        // labels are unique per question, case-insensitively
        let same = normalize(&json!({"questions": [{"question": "Which?", "options": ["Tier 1", "tier 1", "Tier 2"]}]})).unwrap();
        assert_eq!(same.questions[0].options.len(), 2);
        // a missing header is the first words of the question
        let none = normalize(&json!({"questions": [{"question": "Which tier should this enemy have?", "options": ["x", "y"]}]})).unwrap();
        assert!(!none.questions[0].header.is_empty() && none.questions[0].header.chars().count() <= 16);
        assert!(normalize(&json!({"questions": [{"question": "x"}]})).is_err());
        assert!(normalize(&json!({"nothing": 1})).is_err());
    }

    #[test]
    fn a_question_with_one_option_becomes_free_text() {
        let ask = normalize(&json!({"questions": [{"question": "What is its name?", "options": ["Only one", "Other"]}]})).unwrap();
        assert!(ask.questions[0].options.is_empty());
        // and it is answered with the Other text alone
        let ok = validate_answers(&ask, &json!({"answers": [{"id": "q1", "choices": [], "other": "Grey"}]})).unwrap();
        assert_eq!(ok.items[0].other, "Grey");
    }

    #[test]
    fn a_fence_inside_another_fence_or_unclosed_is_ignored() {
        let inner = "Example of the format:\n```text\n```nd-ask\n{\"questions\": [{\"question\": \"Which?\", \"options\": [\"a\", \"b\"]}]}\n```\ndone";
        assert!(find_block(inner).is_none(), "an nd-ask fence shown inside another fence is not a question");
        let unclosed = "Preface\n```nd-ask\n{\"questions\": [{\"question\": \"Which?\", \"options\": [\"a\", \"b\"]}]}";
        assert!(find_block(unclosed).is_none());
        assert!(has_open_block(unclosed) && !has_open_block(&block(CLEAN)));
        assert!(split_answer("just prose").is_none());
        // the last closed block counts
        let two = format!("{}\n{}", block("{\"questions\": [{\"question\": \"First one?\", \"options\": [\"a\", \"b\"]}]}"), block(CLEAN));
        assert_eq!(split_answer(&two).unwrap().1.questions.len(), 2);
    }

    #[test]
    fn answers_are_checked() {
        let ask = split_answer(&block(CLEAN)).unwrap().1;
        let a = |v: Value| validate_answers(&ask, &v);
        assert!(a(json!({"answers": [{"id": "tier", "choices": ["Tier 9"]}, {"id": "role", "choices": ["Sniper"]}]})).is_err(), "unknown label");
        assert!(a(json!({"answers": [{"id": "tier", "choices": ["Tier 1", "Tier 2"]}, {"id": "role", "choices": ["Sniper"]}]})).is_ok(), "(WB-44) the GM may tick several on a single question");
        // (WB-29) a question may stay open, so a card can never trap the GM; but at least one answer or a note is needed
        let part = a(json!({"answers": [{"id": "tier", "choices": ["Tier 1"]}]})).unwrap();
        assert_eq!(answer_text(&ask, &part).matches("(no answer: decide yourself)").count(), 1);
        assert!(a(json!({"answers": [{"id": "tier", "choices": []}, {"id": "role", "choices": []}]})).is_err(), "nothing at all");
        assert!(a(json!({"answers": [], "note": "just do it"})).is_ok(), "a note alone is an answer");
        assert!(a(json!({"answers": [{"id": "nope", "choices": ["x"]}]})).is_err(), "unknown question");
        assert!(a(json!({"answers": [{"id": "tier", "other": "x".repeat(1001)}, {"id": "role", "choices": ["Sniper"]}]})).is_err());
        let ok = a(json!({"answers": [{"id": "tier", "other": "Tier 2.5"}, {"id": "role", "choices": ["sniper", "Bruiser"]}], "note": "quick"})).unwrap();
        assert_eq!(ok.items[1].choices, vec!["Sniper", "Bruiser"], "labels are matched without case");
        assert_eq!(ok.note, "quick");
        assert!(validate_answers(&ask, &json!({})).is_err());
    }

    #[test]
    fn answer_text_reads_as_specified() {
        let ask = split_answer(&block(CLEAN)).unwrap().1;
        let ans = validate_answers(&ask, &json!({"answers": [{"id": "tier", "choices": ["Tier 2"]}, {"id": "role", "choices": ["Sniper"], "other": "and it poisons"}], "note": "keep it short"})).unwrap();
        assert_eq!(
            answer_text(&ask, &ans),
            "My answers to your questions:\n1. Which tier should this enemy be built for? → Tier 2\n2. What is its job in the fight? → Sniper; Other: \"and it poisons\"\nNote: keep it short\nContinue the task now with these answers. Do not ask these questions again."
        );
        assert!(skip_text().starts_with("I'd rather not answer these questions. Decide yourself"));
        let h = history_text("I need a choice.", &ask);
        assert!(h.starts_with("I need a choice.") && h.contains("```nd-ask") && !h.contains("I asked the GM") && !h.contains("Options:"), "{h}");
        let back = split_answer(&h).expect("the history block is a readable ask block");
        assert_eq!(back.0, "I need a choice.");
        assert_eq!(back.1.questions[0].options[0].description, "Street level");
    }

    #[test]
    fn the_same_question_twice_is_found() {
        let first = split_answer(&block(CLEAN)).unwrap().1;
        let reworded = normalize(&json!({"questions": [
            {"id": "x", "question": "For which tier should this enemy be built?", "options": ["Tier 1", "Tier 2"]},
            {"question": "Which colour is its cloak?", "options": ["red", "blue"]}]})).unwrap();
        let (kept, dropped) = dedupe(reworded, &[first.clone()]);
        assert_eq!((dropped, kept.questions.len()), (1, 1), "the reworded tier question goes, the new colour question stays");
        assert!(kept.questions[0].question.contains("cloak"));
        let same_words = normalize(&json!({"questions": [{"question": "tier this enemy built for should which be the", "options": ["a", "b"]}]})).unwrap();
        let (kept, dropped) = dedupe(same_words, &[first.clone()]);
        assert_eq!((kept.questions.len(), dropped), (0, 1), "the same words in another order are the same question");
        // the same id with the same option labels is the same question
        let by_id = normalize(&json!({"questions": [{"id": "tier", "question": "Pick a level please", "options": ["Tier 2", "Tier 1"]}]})).unwrap();
        assert_eq!(dedupe(by_id, &[first]).1, 1);
        assert_eq!(key("  Which TIER?! "), "which tier");
    }

    #[test]
    fn prompt_text_follows_the_mode() {
        assert!(prompt_text("when_needed", 2, false, false, false, false).contains("```nd-ask"));
        assert!(prompt_text("never", 2, false, false, false, false).contains("Do not ask the GM questions"));
        assert!(prompt_text("when_needed", 0, false, false, false, false).contains("Do not ask the GM questions"));
        assert!(prompt_text("creation", 2, false, false, false, false).contains("asks before creating"));
        assert!(prompt_text("when_needed", 2, true, false, false, false).contains("ask your clarifying questions first"));
        assert!(prompt_text("never", 2, true, true, false, false).contains("::: variant") && !prompt_text("never", 2, true, false, false, false).contains("::: variant"));
        assert!(!prompt_text("never", 2, true, false, false, false).contains("clarifying questions first"), "ask first does nothing when asking is off");
    }

    #[test]
    fn two_closed_variant_sections_become_variants_and_the_text_keeps_the_rest() {
        let (rest, vs) = split_variants("Here are two takes.\n\n::: variant Glass cannon\nFast, fragile.\n:::\n\n::: variant Tank\nSlow, tough.\n:::\n\nPick one.");
        assert_eq!(vs.len(), 2, "{vs:?}");
        assert_eq!(vs[0].0, "Glass cannon");
        assert_eq!(vs[1].1, "Slow, tough.");
        assert!(rest.contains("Here are two takes.") && rest.contains("Pick one."), "{rest}");
        assert!(!rest.contains("Glass cannon") && !rest.contains(":::"), "{rest}");
    }

    #[test]
    fn one_section_a_fenced_one_and_an_unclosed_one_stay_text() {
        let only = "One only.\n::: variant A\nbody\n:::";
        let (rest, vs) = split_variants(only);
        assert!(vs.is_empty(), "{vs:?}");
        assert_eq!(rest, only);
        // inside a code fence it is an example of the format, not a variant
        let (rest2, vs2) = split_variants("```md\n::: variant X\nno\n:::\n```\n::: variant Y\nno\n:::");
        assert!(vs2.is_empty(), "{vs2:?}");
        assert!(rest2.contains("::: variant X"), "{rest2}");
        // an unclosed last section was still being written
        let (rest3, vs3) = split_variants("::: variant A\nx\n:::\n::: variant B\nnever closed");
        assert!(vs3.is_empty(), "{vs3:?}");
        assert!(rest3.contains("never closed"), "{rest3}");
        // a code block inside a variant belongs to it
        let (_r4, vs4) = split_variants("::: variant A\nlook:\n```\ndice\n```\n:::\n::: variant B\nb\n:::");
        assert_eq!(vs4.len(), 2, "{vs4:?}");
        assert!(vs4[0].1.contains("```"), "{:?}", vs4[0].1);
    }

    #[test]
    fn prose_questions_are_found_at_the_end() {
        let (rest, ask) = scan_prose_questions("The guild is old.\n\nQuestions:\n1. Who leads the guild?\n   a) A merchant\n   b) A priest\n2. How dark should it be?\n").unwrap();
        assert_eq!(rest, "The guild is old.");
        assert_eq!(ask.questions.len(), 2);
        assert_eq!(ask.questions[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["A merchant", "A priest"]);
        assert!(ask.questions[1].options.is_empty());
        let (rest, ask) = scan_prose_questions("Описание гильдии.\n\nВопросы:\n1. Кто возглавляет гильдию?\n   а) Купец\n   б) Жрец").unwrap();
        assert_eq!(rest, "Описание гильдии.");
        assert_eq!((ask.questions.len(), ask.questions[0].options.len()), (1, 2), "{ask:?}");
        // no question mark, no questions: a bullet list is only a list
        assert!(scan_prose_questions("Things:\n- one\n- two\n").is_none());
        assert!(scan_prose_questions("Plain text.").is_none());
        // bullets above the questions stay in the text
        let (rest, ask) = scan_prose_questions("Ideas:\n- one\n- two\n\nWhich one?").unwrap();
        assert_eq!((rest.as_str(), ask.questions.len()), ("Ideas:\n- one\n- two", 1));
    }

    #[test]
    fn generic_labels_are_replaced() {
        for l in ["A", "b", "1", "Variant A", "variant 2", "Вариант 1", "Option B", "Take 3", ""] {
            assert!(is_generic_label(l), "{l}");
        }
        for l in ["Harbor feud", "A cautious plan", "Вариант торговца"] {
            assert!(!is_generic_label(l), "{l}");
        }
        assert_eq!(clean_label("A", "# Smugglers\nA band."), "Smugglers");
        assert_eq!(clean_label("Вариант 2", "Старая гильдия порта."), "Старая гильдия порта.");
        assert_eq!(clean_label("Harbor feud", "x"), "Harbor feud");
        assert_eq!(clean_label("B", ""), "");
        assert!(clean_label("B", &"word ".repeat(30)).chars().count() <= 40);
    }

    #[test]
    fn wants_questions_reads_both_languages() {
        for t in ["give me variants with questions", "Ask me first", "задай мне вопросы", "спроси меня", "уточни детали"] {
            assert!(wants_questions(t), "{t}");
        }
        assert!(!wants_questions("Who rules the north gate?"));
    }

    #[test]
    fn a_take_answer_says_which_take() {
        let takes = vec![(1, "Old money".to_string()), (2, "Harbor feud".to_string()), (3, "".to_string())];
        let ask = with_take(normalize(&json!({"questions": [{"id": "tone", "question": "How grim?", "options": ["Grim", "Light"]}]})).unwrap(), &takes);
        assert_eq!(ask.questions[0].id, "take");
        assert_eq!(ask.questions[0].options[1].label, "B — Harbor feud");
        assert_eq!(ask.questions[0].options[2].label, "C");
        let ans = validate_answers(&ask, &json!({"answers": [{"id": "take", "choices": ["B — Harbor feud"]}, {"id": "tone", "choices": ["Grim"]}]})).unwrap();
        let t = answer_text(&ask, &ans);
        assert!(t.starts_with("Continue from take B (“Harbor feud”)."), "{t}");
        assert!(t.contains("1. How grim? → Grim"), "{t}");
        let both = validate_answers(&ask, &json!({"answers": [{"id": "take", "choices": ["A — Old money", "C"]}, {"id": "tone", "choices": ["Light"]}]})).unwrap();
        assert!(answer_text(&ask, &both).starts_with("Combine takes A and C"), "{}", answer_text(&ask, &both));
        assert_eq!(take_numbers(&ask, &both), vec![1, 3]);
        assert!(skip_text_for(&ask).contains("the take you think best"));
    }

    #[test]
    fn merged_questions_drop_repeats_and_clashing_ids() {
        let a = normalize(&json!({"questions": [{"id": "tone", "question": "How grim should it be?", "options": ["a", "b"]}]})).unwrap();
        let b = normalize(&json!({"questions": [{"id": "tone", "question": "How grim should it be?", "options": ["a", "b"]}, {"id": "tone", "question": "Who leads it?", "options": ["x", "y"]}]})).unwrap();
        let m = merge(vec![a, b], 3);
        assert_eq!(m.questions.len(), 2);
        assert_ne!(m.questions[0].id, m.questions[1].id);
    }

    const REC: &str = r#"{"questions": [
        {"id": "tone", "header": "Tone", "question": "How dark should it be?", "options": [{"label": "Grim", "description": "", "recommended": true}, {"label": "Light", "description": "", "recommended": true}, {"label": "Mixed"}]},
        {"id": "roles", "header": "Roles", "question": "Which roles?", "multi": true, "options": [{"label": "Bruiser", "recommended": true}, {"label": "Sniper", "recommended": true}]},
        {"id": "name", "header": "Name", "question": "Any name in mind?"}]}"#;

    #[test]
    fn recommended_is_kept_once_per_single_question() {
        let ask = normalize(&parse_lenient(REC).unwrap()).unwrap();
        let rec = |q: usize| ask.questions[q].options.iter().filter(|o| o.recommended).map(|o| o.label.as_str()).collect::<Vec<_>>();
        assert_eq!(rec(0), vec!["Grim"], "only the first of a single-choice question");
        assert_eq!(rec(1), vec!["Bruiser", "Sniper"], "a multi question may recommend several");
        assert!(ask.questions[2].options.is_empty());
        // an option that is not recommended is not written out (old data stays the same)
        assert!(!serde_json::to_string(&ask.questions[0].options[2]).unwrap().contains("recommended"));
        assert!(ASK_SCHEMA.contains("\"recommended\""));
    }

    #[test]
    fn decide_is_a_valid_answer() {
        let ask = normalize(&parse_lenient(REC).unwrap()).unwrap();
        let a = validate_answers(&ask, &json!({"answers": [{"id": "tone", "decide": true}]})).unwrap();
        assert!(a.items[0].decide && a.items[0].choices.is_empty());
        let text = answer_text(&ask, &a);
        assert!(text.contains("How dark should it be? → (you decide; say in one line what you chose)"), "{text}");
        let constrained = validate_answers(&ask, &json!({"answers": [{"id": "tone", "decide": true, "other": "Keep it public-facing"}]})).unwrap();
        assert_eq!(constrained.items[0].other, "Keep it public-facing");
        let constrained_text = answer_text(&ask, &constrained);
        assert!(constrained_text.contains("use that as the constraint; decide the rest"), "{constrained_text}");
        // a choice and "decide" together: decide wins, the choice is dropped
        let b = validate_answers(&ask, &json!({"answers": [{"id": "tone", "choices": ["Mixed"], "decide": true}]})).unwrap();
        assert!(b.items[0].choices.is_empty() && b.items[0].decide);
    }

    #[test]
    fn accept_recommended_answers_everything_and_keeps_explicit_answers() {
        let ask = normalize(&parse_lenient(REC).unwrap()).unwrap();
        let a = validate_answers(&ask, &json!({"accept_recommended": true})).unwrap();
        assert_eq!(a.items[0].choices, vec!["Grim"]);
        assert_eq!(a.items[1].choices, vec!["Bruiser", "Sniper"]);
        assert!(a.items[2].decide, "no recommendation: the model decides");
        // what the GM already chose is kept
        let b = validate_answers(&ask, &json!({"accept_recommended": true, "answers": [{"id": "tone", "choices": ["Light"]}, {"id": "name", "other": "Mara"}]})).unwrap();
        assert_eq!(b.items[0].choices, vec!["Light"]);
        assert_eq!(b.items[2].other, "Mara");
        assert!(!b.items[2].decide);
    }

    #[test]
    fn a_broken_or_cut_off_block_is_found_and_never_shown_as_json() {
        let closed_bad = "Which way?\n```nd-ask\n{\"questions\": [{\"question\": \"Which road?\", \"options\": [\"North\" \"South\"]}]\n```\nThanks.";
        let (rest, body) = broken_block(closed_bad).expect("closed but unreadable");
        assert_eq!(rest, "Which way?\n\nThanks.");
        assert!(body.contains("Which road?"));
        let cut = "Which way?\n```nd-ask\n{\"questions\": [{\"id\": \"road\", \"question\": \"Which road should the party take?\", \"options\": [{\"label\": \"Nor";
        let (rest, body) = broken_block(cut).expect("cut off");
        assert_eq!(rest, "Which way?");
        assert_eq!(salvage_questions(&body), vec!["Which road should the party take?".to_string()]);
        // a good block and plain text are not broken
        assert!(broken_block(&block(CLEAN)).is_none());
        assert!(broken_block("just text").is_none());
        // what the GM sees when nothing can be repaired
        let shown = unreadable_text(&rest, &body);
        assert!(shown.contains("> Which road should the party take?") && !shown.contains('{'), "{shown}");
        assert!(!unreadable_text("", "{{{").contains('{'));
        // quotes inside a question survive
        assert_eq!(salvage_questions(r#"{"question": "Is it \"cursed\"?"}"#), vec!["Is it \"cursed\"?".to_string()]);
    }

    #[test]
    fn remembered_choices_drop_the_questions_they_answer() {
        let ask = normalize(&parse_lenient(REC).unwrap()).unwrap();
        let (kept, dropped) = drop_decided(ask.clone(), &["Tone: grim".to_string(), "Colour of the door: red".to_string()]);
        assert_eq!((dropped, kept.questions.len()), (1, 2));
        assert!(kept.questions.iter().all(|q| q.id != "tone"));
        // wording, not only the header
        let q2 = Ask { questions: vec![Question { id: "x".into(), header: "Mood".into(), question: "What should the tone be like?".into(), ..Default::default() }], reason: String::new(), ..Default::default() };
        assert_eq!(drop_decided(q2, &["Tone: grim".to_string()]).1, 1);
        assert_eq!(drop_decided(ask, &[]).1, 0);
    }

    #[test]
    fn remember_stores_header_and_answer() {
        let ask = normalize(&parse_lenient(REC).unwrap()).unwrap();
        let a = validate_answers(&ask, &json!({"answers": [{"id": "tone", "choices": ["Grim"]}, {"id": "name", "other": "Mara"}, {"id": "roles", "decide": true}]})).unwrap();
        let lines = pref_lines(&ask, &a, &["tone".into(), "name".into(), "roles".into(), "nope".into()]);
        assert_eq!(lines, vec!["Tone: Grim".to_string(), "Name: Mara".to_string()]);
    }
}

/// (WB-22) What the GM changed in an assumed card: one line per question whose answer is not the option the AI marked, and the labels of those questions.
/// Empty when everything stayed as assumed.
pub(crate) fn assumed_changes(ask: &Ask, answers: &Answers) -> Vec<String> {
    ask.questions.iter().filter_map(|q| {
        let item = answers.items.iter().find(|a| a.id == q.id)?;
        if item.decide { return None; }
        let rec: Vec<&str> = q.options.iter().filter(|o| o.recommended).map(|o| o.label.as_str()).collect();
        let (mut picked, mut rec_sorted) = (item.choices.iter().map(String::as_str).collect::<Vec<_>>(), rec.clone());
        picked.sort_unstable(); rec_sorted.sort_unstable();
        let same = item.other.is_empty() && !item.choices.is_empty() && picked == rec_sorted; // (WB-44) the order of several ticks is not a change
        if same || (item.choices.is_empty() && item.other.is_empty()) { return None; }
        Some(format!("- {} → {}", q.question, answer_words_plain(item)))
    }).collect()
}

// ── WB-36: a quality check for small models ───────────────────────────────────────────────────────────────────────────

/// What `quality` changed (counts only: for the logs, never text)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Quality {
    pub yes_no: usize,
    pub wrong_script: usize,
}

fn script_counts(text: &str) -> (usize, usize) {
    let (mut latin, mut cyr) = (0, 0);
    for c in text.chars() {
        if c.is_alphabetic() {
            if ('\u{0400}'..='\u{04FF}').contains(&c) { cyr += 1 } else if c.is_ascii_alphabetic() { latin += 1 }
        }
    }
    (latin, cyr)
}

/// "cyr" or "lat" for the language the GM wrote in; None when it is too short or mixed to tell
pub(crate) fn request_script(text: &str) -> Option<&'static str> {
    let (l, c) = script_counts(text);
    if l + c < 6 { None } else if c > l * 2 { Some("cyr") } else if l > c * 2 { Some("lat") } else { None }
}

fn looks_yes_no(q: &str) -> bool {
    let t = q.trim().trim_end_matches(['?', '？']).trim().to_lowercase();
    let first = t.split_whitespace().next().unwrap_or("");
    ["is", "are", "do", "does", "did", "should", "would", "could", "can", "will", "shall", "has", "have", "want", "need", "хочешь", "хотите", "нужен", "нужна", "нужно", "стоит", "должен", "должна", "можно"].contains(&first)
        || t.split_whitespace().any(|w| w == "ли")
}

/// Rules for a card that a small model got slightly wrong: a yes/no question without options gets Yes (recommended) and No, a question in the other script than the
/// GM's request is dropped (never all of them), and options stay within their limits. Returns the counts.
pub(crate) fn quality(ask: &mut Ask, request: &str) -> Quality {
    let mut out = Quality::default();
    let want = request_script(request);
    if let Some(w) = want {
        let wrong = |q: &Question| { let (l, c) = script_counts(&q.question); if w == "cyr" { l > c * 2 && l >= 6 } else { c > l * 2 && c >= 6 } };
        let keep: Vec<bool> = ask.questions.iter().map(|q| !wrong(q)).collect();
        if keep.iter().any(|k| *k) && keep.iter().any(|k| !*k) {
            out.wrong_script = keep.iter().filter(|k| !**k).count();
            let mut it = keep.into_iter();
            ask.questions.retain(|_| it.next().unwrap_or(true));
        }
    }
    let ru = want == Some("cyr");
    for q in ask.questions.iter_mut() {
        if q.options.is_empty() && !q.multi && q.id != "take" && looks_yes_no(&q.question) {
            q.options = vec![Opt { label: if ru { "Да" } else { "Yes" }.into(), recommended: true, ..Default::default() }, Opt { label: if ru { "Нет" } else { "No" }.into(), ..Default::default() }];
            out.yes_no += 1;
        }
        for o in q.options.iter_mut() { o.label = trunc(&o.label, LABEL_MAX); }
        q.options.truncate(MAX_OPTIONS);
    }
    out
}

#[cfg(test)]
mod quality_tests {
    use super::*;

    fn q(id: &str, text: &str, opts: &[&str]) -> Question {
        Question { id: id.into(), header: id.into(), question: text.into(), multi: false, options: opts.iter().map(|l| Opt { label: l.to_string(), ..Default::default() }).collect(), ..Default::default() }
    }

    #[test]
    fn a_bare_yes_no_question_gets_buttons() {
        let mut a = Ask { questions: vec![q("a", "Should the smith have a secret?", &[]), q("b", "Which tone?", &[])], reason: String::new(), ..Default::default() };
        let r = quality(&mut a, "make a smith for my game");
        assert_eq!(r.yes_no, 1);
        assert_eq!(a.questions[0].options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["Yes", "No"]);
        assert!(a.questions[0].options[0].recommended && !a.questions[0].options[1].recommended);
        assert!(a.questions[1].options.is_empty(), "an open question stays open");
    }

    #[test]
    fn russian_yes_no_gets_russian_buttons() {
        let mut a = Ask { questions: vec![q("a", "Нужна ли кузнецу тайна?", &[])], reason: String::new(), ..Default::default() };
        quality(&mut a, "придумай кузнеца для моей игры");
        assert_eq!(a.questions[0].options[0].label, "Да");
    }

    #[test]
    fn a_question_in_the_wrong_script_is_dropped_but_never_all() {
        let mut a = Ask { questions: vec![q("a", "Which tone should the smith have?", &["Grim", "Warm"]), q("b", "Какой характер у кузнеца?", &["Мрачный", "Добрый"])], reason: String::new(), ..Default::default() };
        let r = quality(&mut a, "придумай кузнеца для моей игры");
        assert_eq!((r.wrong_script, a.questions.len(), a.questions[0].id.as_str()), (1, 1, "b"));
        let mut only = Ask { questions: vec![q("a", "Which tone should the smith have?", &["Grim", "Warm"])], reason: String::new(), ..Default::default() };
        assert_eq!(quality(&mut only, "придумай кузнеца для моей игры").wrong_script, 0, "one question is kept even in the other script");
        assert_eq!(only.questions.len(), 1);
    }

    #[test]
    fn options_are_trimmed_and_capped() {
        let mut a = Ask { questions: vec![q("a", "Which one?", &["a1", "a2", "a3", "a4", "a5", "a6"])], reason: String::new(), ..Default::default() };
        a.questions[0].options[0].label = "x".repeat(90);
        quality(&mut a, "x");
        assert_eq!(a.questions[0].options.len(), 4);
        assert!(a.questions[0].options[0].label.chars().count() <= 60);
    }

    #[test]
    fn a_short_or_mixed_request_decides_nothing() {
        assert_eq!(request_script("hi"), None);
        assert_eq!(request_script("make a smith for my game"), Some("lat"));
        assert_eq!(request_script("сделай кузнеца"), Some("cyr"));
        assert_eq!(request_script("сделай smith"), None);
    }
}

#[cfg(test)]
mod why_tests {
    use super::*;
    use serde_json::json;

    const RAW: &str = r#"{"questions": [
        {"id":"a","question":"Which tone?","why":"It sets the voice of everything.","options":[{"label":"Grim"},{"label":"Warm"}]},
        {"id":"b","question":"Which size?","options":[{"label":"Small"},{"label":"Big"}]},
        {"id":"c","question":"Which role?","options":[{"label":"Smith"},{"label":"Guard"}]},
        {"id":"d","question":"Which age?","options":[{"label":"Old"},{"label":"Young"}]},
        {"id":"e","question":"Any hobby?","optional":true,"options":[{"label":"Fishing"},{"label":"Chess"}]}]}"#;

    #[test]
    fn why_and_optional_are_kept() {
        let a = normalize(&serde_json::from_str(RAW).unwrap()).unwrap();
        assert_eq!(a.questions.len(), 5, "a fifth optional question is kept");
        assert_eq!(a.questions[0].why, "It sets the voice of everything.");
        assert!(a.questions[4].optional && !a.questions[0].optional);
        assert_eq!(Ask::from_value(&a.to_value()).unwrap(), a, "they survive the round trip");
    }

    #[test]
    fn a_fifth_required_question_is_dropped() {
        let raw = RAW.replace(r#""optional":true,"#, "");
        assert_eq!(normalize(&serde_json::from_str(&raw).unwrap()).unwrap().questions.len(), 4);
    }

    #[test]
    fn optional_questions_may_stay_empty() {
        let a = normalize(&serde_json::from_str(RAW).unwrap()).unwrap();
        let ans = validate_answers(&a, &json!({"answers": [{"id": "a", "choices": ["Grim"]}]})).unwrap();
        let text = answer_text(&a, &ans);
        assert!(text.contains("Any hobby? → (your choice)"), "{text}");
        assert!(text.contains("Which size? → (no answer: decide yourself)"), "{text}");
    }
}

// ── WB-30: do not ask what the world already answers ──────────────────────────────────────────────────────────────────────

/// The longest piece of an entity's text searched for an answer (characters), and the most entities looked at
const LORE_TEXT_CHARS: usize = 6000;
const LORE_MAX_ENTITIES: usize = 3000;

/// A word-boundary test on normalised text: does `hay` hold the phrase `needle`?
fn holds(hay: &str, needle: &str) -> bool {
    !needle.is_empty() && format!(" {hay} ").contains(&format!(" {needle} "))
}

/// Does `hay` name `needle`? Latin words must match whole; a long Cyrillic word matches its stem, because Russian names change their ending ("Гильдия", "Гильдией")
fn names(hay: &str, needle: &str) -> bool {
    if holds(hay, needle) { return true; }
    let hw: Vec<&str> = hay.split(' ').collect();
    let mut any = false;
    for w in needle.split(' ').filter(|w| !w.is_empty()) {
        any = true;
        let cyr = w.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
        let n = w.chars().count();
        let ok = if cyr && n >= 5 { let stem: String = w.chars().take(n - 2).collect(); hw.iter().any(|h| h.starts_with(&stem)) } else { hw.contains(&w) };
        if !ok { return false; }
    }
    any
}

/// Questions whose answer the world's entities state plainly are removed from the card and listed in `assumed_from_lore`. A question goes only when it names an
/// entity (by name or alias), exactly ONE of its options is stated in that entity's text and the other options are not. Everything else is asked.
pub(crate) fn answered_by_world(db: &Connection, wid: i64, mut ask: Ask) -> Ask {
    let Ok(mut st) = db.prepare("SELECT name, COALESCE(aliases,''), COALESCE(summary,''), COALESCE(body,'') FROM entities WHERE world_id=?1 LIMIT ?2") else { return ask };
    let rows: Vec<(String, String, String, String)> = st.query_map(rusqlite::params![wid, LORE_MAX_ENTITIES as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect()).unwrap_or_default();
    // [gmonly] parts are the GM's own: fine here (the card is GM-only) but a question is never dropped for a bare name
    let lore: Vec<(String, Vec<String>, String)> = rows.into_iter().filter(|r| key(&r.0).len() >= 3).map(|(name, aliases, summary, body)| {
        let mut names = vec![key(&name)];
        names.extend(aliases.split([',', ';', '\n']).map(key).filter(|k| k.len() >= 3));
        let text: String = format!("{summary} {body}").chars().take(LORE_TEXT_CHARS).collect();
        (name, names, key(&text))
    }).collect();
    let mut kept = Vec::new();
    for q in std::mem::take(&mut ask.questions) {
        if q.id == "take" || q.multi || q.options.len() < 2 { kept.push(q); continue; }
        let qk = key(&q.question);
        let hit = lore.iter().find_map(|(name, names, text)| {
            if !names.iter().any(|n| self::names(&qk, n)) { return None; }
            let stated: Vec<&Opt> = q.options.iter().filter(|o| { let k = key(&o.label); k.len() >= 3 && holds(text, &k) }).collect();
            if stated.len() == 1 { Some((name.clone(), stated[0].label.clone())) } else { None }
        });
        match hit {
            Some((source, answer)) => ask.assumed_from_lore.push(json!({"question": q.question, "answer": answer, "source": source})),
            None => kept.push(q),
        }
    }
    ask.questions = kept;
    ask
}

#[cfg(test)]
mod lore_tests {
    use super::*;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE entities (id INTEGER PRIMARY KEY, world_id INTEGER, name TEXT, aliases TEXT, summary TEXT, body TEXT);
            INSERT INTO entities VALUES (1, 1, 'Iron Guild', 'The Guild', 'Rulers of the north gate', 'The Iron Guild is led by Mara Voss, a former smuggler.');
            INSERT INTO entities VALUES (2, 1, 'Гильдия', '', 'Торговцы', 'Гильдией руководит Оррин, бывший купец.');").unwrap();
        c
    }
    fn q(id: &str, text: &str, opts: &[&str]) -> Question {
        Question { id: id.into(), header: id.into(), question: text.into(), options: opts.iter().map(|l| Opt { label: l.to_string(), ..Default::default() }).collect(), ..Default::default() }
    }

    #[test]
    fn a_question_the_lore_answers_is_dropped_and_listed() {
        let a = Ask { questions: vec![q("a", "Who leads the Iron Guild?", &["Mara Voss", "Orrin Cale"]), q("b", "How dark should it be?", &["Grim", "Warm"])], ..Default::default() };
        let r = answered_by_world(&db(), 1, a);
        assert_eq!(r.questions.len(), 1);
        assert_eq!(r.questions[0].id, "b");
        assert_eq!(r.assumed_from_lore[0]["answer"], "Mara Voss");
        assert_eq!(r.assumed_from_lore[0]["source"], "Iron Guild");
    }

    #[test]
    fn a_question_the_lore_does_not_answer_is_kept() {
        let a = Ask { questions: vec![q("a", "Who leads the Iron Guild?", &["Orrin Cale", "Ilse Hart"]), q("b", "Who leads the Iron Guild?", &["Mara Voss", "a former smuggler"]), q("c", "Which city?", &["Mara Voss", "Other"])], ..Default::default() };
        let r = answered_by_world(&db(), 1, a);
        assert_eq!(r.questions.len(), 3, "no option stated, or both stated, or no entity named: asked");
        assert!(r.assumed_from_lore.is_empty());
    }

    #[test]
    fn russian_lore_works() {
        let a = Ask { questions: vec![q("a", "Кто руководит Гильдией?", &["Оррин", "Мара"])], ..Default::default() };
        assert_eq!(answered_by_world(&db(), 1, a).assumed_from_lore.len(), 1);
    }
}

// ── WB-32: options from the world itself ──────────────────────────────────────────────────────────────────────────────────

/// An option whose label is the name (or an alias) of exactly one entity of the world gets that entity's id and kind, so the card can badge and link it.
/// Only the GM's own cards carry this: the Workbench is GM-only.
pub(crate) fn ground_options(db: &Connection, wid: i64, ask: &mut Ask) {
    let Ok(mut st) = db.prepare("SELECT id, name, COALESCE(aliases,''), COALESCE(kind,'') FROM entities WHERE world_id=?1 LIMIT ?2") else { return };
    let rows: Vec<(i64, String, String, String)> = st.query_map(rusqlite::params![wid, LORE_MAX_ENTITIES as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map(|it| it.flatten().collect()).unwrap_or_default();
    let mut index: std::collections::HashMap<String, Vec<(i64, String)>> = std::collections::HashMap::new();
    for (id, name, aliases, kind) in rows {
        for n in std::iter::once(name).chain(aliases.split([',', ';', '\n']).map(str::to_string)) {
            let k = key(&n);
            if k.len() >= 3 { index.entry(k).or_default().push((id, kind.clone())); }
        }
    }
    for q in ask.questions.iter_mut().filter(|q| q.id != "take") {
        for o in q.options.iter_mut() {
            if let Some(hits) = index.get(&key(&o.label)) {
                let mut ids: Vec<&(i64, String)> = hits.iter().collect();
                ids.dedup_by_key(|h| h.0);
                if let [(id, kind)] = ids[..] { o.entity_id = *id; o.kind = kind.clone(); }
            }
        }
    }
}

#[cfg(test)]
mod ground_tests {
    use super::*;

    #[test]
    fn options_matching_entities_get_an_id() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE entities (id INTEGER PRIMARY KEY, world_id INTEGER, name TEXT, aliases TEXT, kind TEXT);
            INSERT INTO entities VALUES (1, 1, 'Iron Guild', 'The Guild, Ironmen', 'organization');
            INSERT INTO entities VALUES (2, 1, 'Mara Voss', '', 'character');
            INSERT INTO entities VALUES (3, 1, 'Twin', '', 'character');
            INSERT INTO entities VALUES (4, 1, 'Twin', '', 'location');
            INSERT INTO entities VALUES (5, 2, 'Other World Thing', '', 'item');").unwrap();
        let o = |l: &str| Opt { label: l.into(), ..Default::default() };
        let mut a = Ask { questions: vec![Question { id: "f".into(), header: "Faction".into(), question: "Which?".into(), options: vec![o("iron guild"), o("The Guild"), o("A new one"), o("Twin"), o("Other World Thing")], ..Default::default() }], ..Default::default() };
        ground_options(&c, 1, &mut a);
        let ids: Vec<i64> = a.questions[0].options.iter().map(|x| x.entity_id).collect();
        assert_eq!(ids, vec![1, 1, 0, 0, 0], "a name two entities share, another world's entity and a new one are not grounded");
        assert_eq!(a.questions[0].options[0].kind, "organization");
        assert_eq!(Ask::from_value(&a.to_value()).unwrap(), a);
    }
}

/// (WB-44) The same answer: several picks in another order are not a change
fn same_answer(a: &AnswerItem, b: &AnswerItem) -> bool {
    let sorted = |x: &AnswerItem| { let mut c = x.choices.clone(); c.sort(); c };
    a.id == b.id && a.other == b.other && a.decide == b.decide && sorted(a) == sorted(b)
}

/// (WB-34) One line per question whose answer differs between two sets of answers: "- question → the new answer"
pub(crate) fn changed_answers(ask: &Ask, old: &Answers, new: &Answers) -> Vec<String> {
    ask.questions.iter().filter(|q| q.id != "take").filter_map(|q| {
        let n = new.items.iter().find(|a| a.id == q.id)?;
        let o = old.items.iter().find(|a| a.id == q.id);
        if o.is_some_and(|o| same_answer(o, n)) { return None; }
        if o.is_none() && n.choices.is_empty() && n.other.is_empty() && !n.decide { return None; }
        Some(format!("- {} → {}", q.question, answer_line(n)))
    }).collect()
}

// ── WB-40: which questions get skipped ────────────────────────────────────────────────────────────────────────────────────

/// Counts per question HEADER for one project: how often it was shown and how it ended (answered, left to "you decide", left empty, skipped with the whole
/// card). Local, GM-only, no question text, nothing logged: only for tuning the prompts by hand.
pub(crate) fn stats(db: &Connection, wid: i64, pid: i64) -> Value {
    let mut by: std::collections::BTreeMap<String, [i64; 5]> = std::collections::BTreeMap::new();
    if let Ok(mut st) = db.prepare("SELECT status, questions_json, answers_json FROM ai_asks WHERE world_id=?1 AND project_id=?2 AND origin='turn' AND status IN ('answered','skipped','assumed','waiting','superseded','cancelled') ORDER BY id DESC LIMIT 2000") {
        let rows: Vec<(String, String, String)> = st.query_map(rusqlite::params![wid, pid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()).unwrap_or_default();
        for (status, qj, aj) in rows {
            let Some(ask) = serde_json::from_str::<Value>(&qj).ok().and_then(|v| Ask::from_value(&v)) else { continue };
            let answers: Option<Answers> = serde_json::from_str::<Answers>(&aj).ok();
            for q in ask.questions.iter().filter(|q| q.id != "take" && ask.kind != "confirm") {
                let h = key(&q.header);
                if h.is_empty() { continue; }
                let c = by.entry(h).or_default();
                c[0] += 1; // shown
                match (status.as_str(), &answers) {
                    ("skipped", _) => c[4] += 1,
                    ("answered", Some(a)) => match a.items.iter().find(|i| i.id == q.id) {
                        Some(i) if i.decide => c[2] += 1,
                        Some(i) if !i.choices.is_empty() || !i.other.is_empty() => c[1] += 1,
                        _ => c[3] += 1,
                    },
                    _ => {}
                }
            }
        }
    }
    let mut list: Vec<Value> = by.into_iter().map(|(h, c)| json!({"header": h, "shown": c[0], "answered": c[1], "decided": c[2], "left_empty": c[3], "skipped": c[4]})).collect();
    list.sort_by(|a, b| b["shown"].as_i64().cmp(&a["shown"].as_i64()).then(a["header"].as_str().cmp(&b["header"].as_str())));
    json!({"ok": true, "headers": list})
}

// ── QC-1: plain-text questions with inline `Options:` (the owner's screenshot) ───────────────────────────────────────────

#[cfg(test)]
mod prose_options_tests {
    use super::*;

    const GOLD: &str = include_str!("../../tests/fixtures/wb_great_laboratory_prose.txt");
    const GOLD_RU: &str = include_str!("../../tests/fixtures/wb_great_laboratory_prose_ru.txt");

    #[test]
    fn the_screenshot_text_is_five_questions_with_described_options() {
        let p = scan_prose(GOLD).expect("a card is found");
        assert!(p.strong);
        assert_eq!(p.ask.questions.len(), 5, "the fifth is kept as an optional question");
        assert!(p.ask.questions[4].optional && !p.ask.questions[3].optional);
        let q0 = &p.ask.questions[0];
        assert!(q0.question.ends_with("Lattis?") && !q0.question.contains("Options"), "{}", q0.question);
        assert_eq!(q0.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), vec!["A spire above the upper tier", "A sealed district behind the Bringers' gates", "A complex half-folded out of ordinary space"]);
        assert_eq!(q0.options[1].description, "secretive");
        assert_eq!(p.ask.questions[3].options.len(), 3);
        assert!(p.rest.starts_with("The record is a single placeholder line") && !p.rest.contains("I asked the GM") && !p.rest.contains("Options"), "{}", p.rest);
    }

    #[test]
    fn russian_варианты_work() {
        let p = scan_prose(GOLD_RU).unwrap();
        assert_eq!(p.ask.questions.len(), 3);
        assert_eq!(p.ask.questions[1].options[1].label, "Они его украли");
        assert_eq!(p.ask.questions[1].options[1].description, "скрытый позор");
        assert!(!p.rest.contains("Я спросил"), "{}", p.rest);
    }

    #[test]
    fn options_on_the_next_line_and_missing_question_marks() {
        let p = scan_prose("Intro.\n\n1. Which tone\nOptions: Grim; Warm\n2. Which size?\n   Options: Small (cozy); Big (epic) (several may be chosen)").unwrap();
        assert_eq!(p.ask.questions.len(), 2);
        assert_eq!(p.ask.questions[0].question, "Which tone?");
        assert!(p.ask.questions[1].multi && p.ask.questions[1].options[1].description == "epic");
        assert_eq!(p.rest, "Intro.");
    }

    #[test]
    fn ordinary_text_is_not_questions() {
        assert!(scan_prose("The options: they are listed above.").is_none());
        assert!(scan_prose("A story.\n1. First he walked.\n2. Then he ran.").is_none());
        let weak = scan_prose("Done.\n\nShould I continue?").unwrap();
        assert!(!weak.strong, "a lone closing question is not turned into a card by the server");
    }

    #[test]
    fn the_history_header_is_removed_wherever_it_sits() {
        assert_eq!(strip_meta("Done.\nI asked the GM:\n1. A?"), ("Done.\n1. A?".to_string(), true));
        assert_eq!(strip_meta("Done. I asked the GM:").0, "Done.");
        assert!(!strip_meta("Nothing.").1);
    }

    #[test]
    fn unreadable_blocks_say_why() {
        assert!(why_unreadable("{\"questions\": [").contains("cut off"));
        assert!(why_unreadable("{\"questions\": []}").contains("no valid question"));
    }
}

// ── WB-44: several answers on any question ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod several_tests {
    use super::*;

    fn ask(extra: &str) -> Ask {
        normalize(&serde_json::from_str(&format!(r#"{{"questions": [{{"id": "f", "header": "Factions", "question": "Which factions are involved?", {extra} "options": [{{"label": "Guild"}}, {{"label": "Church"}}, {{"label": "Crown"}}, {{"label": "Thieves"}}]}}]}}"#)).unwrap()).unwrap()
    }
    fn answer(a: &Ask, v: Value) -> Result<Answers, String> { validate_answers(a, &json!({"answers": [v]})) }

    #[test]
    fn the_gm_may_tick_several_even_on_a_single_choice_question() {
        let a = ask("");
        assert!(!a.questions[0].multi);
        let r = answer(&a, json!({"id": "f", "choices": ["Guild", "Crown"], "other": "the old smugglers"})).unwrap();
        assert_eq!(r.items[0].choices, vec!["Guild", "Crown"]);
        let text = answer_text(&a, &r);
        assert!(text.contains("Selected: Guild, Crown; Other: \"the old smugglers\""), "{text}");
        assert!(answer_text(&a, &answer(&a, json!({"id": "f", "choices": ["Guild"]})).unwrap()).contains("→ Guild\n"), "one choice reads as before");
    }

    #[test]
    fn min_and_max_bound_the_count_and_make_the_question_multi() {
        let a = ask(r#""min": 2, "max": 3,"#);
        assert!(a.questions[0].multi && (a.questions[0].min, a.questions[0].max) == (2, 3));
        assert!(answer(&a, json!({"id": "f", "choices": ["Guild", "Church", "Crown", "Thieves"]})).unwrap_err().contains("at most 3"));
        assert!(answer(&a, json!({"id": "f", "choices": ["Guild"]})).unwrap_err().contains("at least 2"));
        assert!(answer(&a, json!({"id": "f", "choices": ["Guild", "Church"]})).is_ok());
        assert_eq!(Ask::from_value(&a.to_value()).unwrap(), a, "the limits survive saving");
    }

    #[test]
    fn a_value_outside_the_choices_is_refused_and_you_decide_or_an_empty_pick_stays_allowed() {
        let a = ask(r#""min": 2,"#);
        assert!(answer(&a, json!({"id": "f", "choices": ["Guild", "Dragons"]})).unwrap_err().contains("not one of the choices"));
        let d = answer(&a, json!({"id": "f", "decide": true, "choices": ["Guild"]})).unwrap();
        assert!(d.items[0].decide && d.items[0].choices.is_empty());
        assert!(answer(&a, json!({"id": "f", "other": "only free text"})).is_ok());
    }

    #[test]
    fn the_order_of_several_ticks_is_not_a_change() {
        let a = ask("");
        let (x, y) = (answer(&a, json!({"id": "f", "choices": ["Guild", "Crown"]})).unwrap(), answer(&a, json!({"id": "f", "choices": ["Crown", "Guild"]})).unwrap());
        assert!(changed_answers(&a, &x, &y).is_empty());
        let z = answer(&a, json!({"id": "f", "choices": ["Crown", "Church"]})).unwrap();
        assert_eq!(changed_answers(&a, &x, &z).len(), 1);
        let mut rec = ask("");
        rec.questions[0].options[0].recommended = true; rec.questions[0].options[2].recommended = true;
        let flipped = answer(&rec, json!({"id": "f", "choices": ["Crown", "Guild"]})).unwrap();
        assert!(assumed_changes(&rec, &flipped).is_empty(), "the recommended picks in another order are still the assumption");
    }

    #[test]
    fn the_plain_text_parser_marks_pick_all_that_apply_as_multi() {
        let p = scan_prose("1. Which factions take part (pick all that apply)? Options: Guild; Church; Crown").unwrap();
        assert!(p.ask.questions[0].multi);
        let ru = scan_prose("1. Какие фракции участвуют (можно несколько)? Варианты: Гильдия; Церковь; Корона").unwrap();
        assert!(ru.ask.questions[0].multi);
    }
}
