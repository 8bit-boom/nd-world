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
const OTHER_MAX: usize = 1000;
const NOTE_MAX: usize = 2000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Opt {
    pub label: String,
    #[serde(default)]
    pub description: String,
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
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Ask {
    pub questions: Vec<Question>,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct AnswerItem {
    pub id: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub other: String,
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
pub(crate) const ASK_SCHEMA: &str = r#"{"type":"object","properties":{"questions":{"type":"array","minItems":1,"maxItems":4,"items":{"type":"object","properties":{"id":{"type":"string"},"header":{"type":"string","maxLength":16},"question":{"type":"string","maxLength":300},"multi":{"type":"boolean"},"options":{"type":"array","minItems":2,"maxItems":4,"items":{"type":"object","properties":{"label":{"type":"string","maxLength":60},"description":{"type":"string","maxLength":200}},"required":["label","description"]}}},"required":["question","options"]}},"reason":{"type":"string","maxLength":300}},"required":["questions"]}"#;

// ── the texts the model is given (kept here so one place says what the model is told) ────────────────────────────

/// Added to the system prompt when the project lets the model ask.
pub(crate) const ASK_TEXT: &str = "\n\nASKING THE GM: when something you truly need is missing and the evidence and the conversation do not answer it, you may stop and ask the GM instead of guessing. \
Write at most one short sentence of preface and then ONE fenced block, and nothing after it:\n```nd-ask\n{\"questions\": [{\"id\": \"tier\", \"header\": \"Tier\", \"question\": \"Which tier should this be built for?\", \"multi\": false, \"options\": [{\"label\": \"Tier 1\", \"description\": \"one line about this choice\"}, {\"label\": \"Tier 2\", \"description\": \"one line about this choice\"}]}], \"reason\": \"why you need it\"}\n```\n\
Rules: at most 4 questions with 2 to 4 options each; do not write an \"Other\" option (the page always adds one); never ask what the evidence or the conversation already answers; never ask for permission; never ask the same thing twice; decide small things yourself and state your assumption in one line; if the GM says \"ask me first\", ask.";
/// Added with the creation setting: ask before making new things.
pub(crate) const ASK_CREATION_TEXT: &str = "\nThis project asks before creating: when the GM wants something NEW made (a character, a place, a creature, an item, a plot) and the request leaves its key choices open (tone, level, role, size, connection to the existing world), ask your clarifying questions first with an nd-ask block, then write it.";
/// Added when questions are switched off, or no ask rounds are left.
pub(crate) const NO_ASK_TEXT: &str = "\n\nDo not ask the GM questions; when something is unclear, decide and state your assumption in one line.";
/// Added when the GM ticked "Ask me first" for this message.
pub(crate) const ASK_FIRST_TEXT: &str = "\n\nThe GM wants you to ask your clarifying questions first, before answering.";
/// Added when the model may offer inline variants.
pub(crate) const VARIANTS_TEXT: &str = "\n\nOPTIONS AS VARIANTS: only when the GM asks for options, alternatives or several takes, you may write 2 to 4 variants in one answer, each as a section that starts with a line `::: variant <short label>` and ends with a line `:::`. Make them clearly different from one another. Do not use variants otherwise.";

/// The follow-up request when the model asked but asking is off or used up.
pub(crate) const FOLLOWUP_NO_ASKS: &str = "Questions are switched off for this answer. Decide yourself: state your assumptions in one line each, and answer now.";
pub(crate) const FOLLOWUP_ENOUGH_ASKS: &str = "You have asked enough questions already. Decide yourself, state your assumptions in one line each, and answer now.";

/// What the system prompt gets for the ask settings of this message.
pub(crate) fn prompt_text(mode: &str, asks_left: i64, ask_first: bool, inline_variants: bool) -> String {
    let mut out = String::new();
    if mode == "never" || asks_left <= 0 {
        out.push_str(NO_ASK_TEXT);
    } else {
        out.push_str(ASK_TEXT);
        if mode == "creation" {
            out.push_str(ASK_CREATION_TEXT);
        }
        if ask_first {
            out.push_str(ASK_FIRST_TEXT);
        }
    }
    if inline_variants {
        out.push_str(VARIANTS_TEXT);
    }
    out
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
        if questions.len() >= MAX_QUESTIONS {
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
        let raw_opts = o.get("options").or_else(|| o.get("choices")).and_then(Value::as_array).cloned().unwrap_or_default();
        for ro in raw_opts.iter() {
            let (label, description) = match ro {
                Value::String(s) => (trunc(s, LABEL_MAX), String::new()),
                Value::Object(oo) => (trunc(&s_of(oo.get("label").or_else(|| oo.get("name")).or_else(|| oo.get("title"))), LABEL_MAX), trunc(&s_of(oo.get("description").or_else(|| oo.get("desc"))), DESC_MAX)),
                _ => continue,
            };
            if label.is_empty() || is_other(&label) || options.iter().any(|x| x.label.to_lowercase() == label.to_lowercase()) {
                continue;
            }
            options.push(Opt { label, description });
        }
        options.truncate(MAX_OPTIONS);
        if options.len() < 2 {
            // not enough real choices: the question is answered in free text
            options.clear();
        }
        questions.push(Question { id, header, question: text, multi: o.get("multi").and_then(Value::as_bool).unwrap_or(false), options });
    }
    if questions.is_empty() {
        return Err("No valid question was found".into());
    }
    Ok(Ask { questions, reason })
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
    (Ask { questions: kept, reason: new.reason }, dropped)
}

// ── answers ────────────────────────────────────────────────────────────────────────────────────────────────────────

/// The GM's answers by the D1 rules: every question needs a choice or an Other text; choices are labels of that question; a single-choice question takes one.
pub(crate) fn validate_answers(ask: &Ask, input: &Value) -> Result<Answers, String> {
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
        if !q.multi && choices.len() > 1 {
            return Err(format!("\"{}\" takes one choice", q.header));
        }
        if choices.is_empty() && other.is_empty() {
            return Err(format!("Answer \"{}\" first", q.header));
        }
        items.push(AnswerItem { id: q.id.clone(), choices, other });
    }
    Ok(Answers { items, note })
}

fn answer_line(item: &AnswerItem) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !item.choices.is_empty() {
        parts.push(item.choices.join(", "));
    }
    if !item.other.is_empty() {
        parts.push(format!("Other: \"{}\"", item.other));
    }
    parts.join("; ")
}

/// The message the model sees as the GM's reply (D1).
pub(crate) fn answer_text(ask: &Ask, answers: &Answers) -> String {
    let mut out = String::from("My answers to your questions:");
    for (i, q) in ask.questions.iter().enumerate() {
        let line = answers.items.iter().find(|a| a.id == q.id).map(answer_line).unwrap_or_default();
        out.push_str(&format!("\n{}. {} → {}", i + 1, q.question, line));
    }
    if !answers.note.is_empty() {
        out.push_str(&format!("\nNote: {}", answers.note));
    }
    out.push_str("\nContinue the task now with these answers. Do not ask these questions again.");
    out
}

pub(crate) fn skip_text() -> &'static str {
    "I'd rather not answer these questions. Decide yourself, say in one line each what you assumed, and continue."
}

/// What an asking message is in the history sent with later requests: its preface plus a plain list of the questions and options.
pub(crate) fn history_text(preface: &str, ask: &Ask) -> String {
    let mut out = preface.trim().to_string();
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str("I asked the GM:");
    for (i, q) in ask.questions.iter().enumerate() {
        out.push_str(&format!("\n{}. {}", i + 1, q.question));
        if !q.options.is_empty() {
            let opts: Vec<String> = q.options.iter().map(|o| if o.description.is_empty() { o.label.clone() } else { format!("{} ({})", o.label, o.description) }).collect();
            out.push_str(&format!(" Options: {}{}.", opts.join("; "), if q.multi { " (several may be chosen)" } else { "" }));
        }
    }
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
        assert!(a(json!({"answers": [{"id": "tier", "choices": ["Tier 1", "Tier 2"]}, {"id": "role", "choices": ["Sniper"]}]})).is_err(), "two choices on a single question");
        assert!(a(json!({"answers": [{"id": "tier", "choices": ["Tier 1"]}]})).is_err(), "a question left unanswered");
        assert!(a(json!({"answers": [{"id": "tier", "choices": []}, {"id": "role", "choices": ["Sniper"]}]})).is_err(), "nothing and no other");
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
        assert!(h.starts_with("I need a choice.") && h.contains("1. Which tier should this enemy be built for? Options: Tier 1 (Street level); Tier 2 (Veterans)."), "{h}");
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
        assert!(prompt_text("when_needed", 2, false, false).contains("```nd-ask"));
        assert!(prompt_text("never", 2, false, false).contains("Do not ask the GM questions"));
        assert!(prompt_text("when_needed", 0, false, false).contains("Do not ask the GM questions"));
        assert!(prompt_text("creation", 2, false, false).contains("asks before creating"));
        assert!(prompt_text("when_needed", 2, true, false).contains("ask your clarifying questions first"));
        assert!(prompt_text("never", 2, true, true).contains("::: variant") && !prompt_text("never", 2, true, false).contains("::: variant"));
        assert!(!prompt_text("never", 2, true, false).contains("clarifying questions first"), "ask first does nothing when asking is off");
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
}
