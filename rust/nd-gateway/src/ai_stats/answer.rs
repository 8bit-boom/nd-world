//! Reading what a real model answers, and asking again in a way that works (AI stats, hardening).
//!
//! A stats build asks for one JSON object. Real models (Inkling 2 Mini, Qwen3.8 27B on Unsloth Studio) do not always give it: the reasoning can eat the whole
//! output budget, the schema can be refused or can keep the model from thinking, the object can come in a fence, between prose, with a trailing comma or
//! cut off in the middle. This file holds
//!
//! * `parse_lenient`: finds the object in whatever came back, repairs the usual damage and closes a cut-off one (marked `cut`);
//! * `parse_lines`: the plain `field: value` format of the last try, turned into the same draft;
//! * `ask_build`: the ladder of tries (schema, plain JSON, line format) with a budget that leaves room for thinking and for the answer, and a log of what
//!   every try got back so the GM can see what the model said.
use super::prompt;
use crate::ai::{chat_detail, Backend, ChatOut};
use serde_json::{json, Map, Value};

// ── reading the answer ───────────────────────────────────────────────────────────────

/// What was found in an answer.
#[derive(Debug, Clone)]
pub struct Parsed {
    pub value: Value,
    /// the object was cut off and has been closed: what comes after the last complete part is missing
    pub cut: bool,
    /// the text needed repairs (fence, prose around it, trailing comma, quotes, ...)
    pub fixed: bool,
}

const DRAFT_KEYS: [&str; 6] = ["label", "fields", "lines", "sections", "ask", "assumptions"];

/// Does this object look like a stats draft (and not some other JSON the model made up)?
pub fn is_draft(v: &Value) -> bool {
    v.as_object().is_some_and(|o| DRAFT_KEYS.iter().any(|k| o.contains_key(*k)))
}

/// The JSON object in a model's answer. Strips reasoning that leaked into the text and fences, takes the largest object that closes (respecting strings),
/// repairs trailing commas, comments, single and smart quotes, raw newlines in strings, missing commas, bare keys; an object that is cut off is closed
/// at its last complete part and marked `cut`. A draft-shaped object is preferred over any other.
pub fn parse_lenient(raw: &str) -> Option<Parsed> {
    parse_lenient_with(raw, &is_draft)
}

/// `parse_lenient` for another kind of object (the document importer's `{"entities": [...]}`): `is_shape` says which object is the one wanted, so it
/// is preferred over any other object in the text. Everything else (reasoning strip, fences, repairs, a cut-off object closed and marked) is the same.
pub fn parse_lenient_with(raw: &str, is_shape: &dyn Fn(&Value) -> bool) -> Option<Parsed> {
    let (t, _) = crate::ai::strip_leaked_reasoning(raw);
    let t = t.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        if v.is_object() {
            return Some(Parsed { value: v, cut: false, fixed: false });
        }
    }
    let mut best: Option<((bool, bool, usize), Parsed)> = None; // ((draft-shaped, complete, size), parsed)
    let mut from = 0usize;
    let mut tried = 0;
    while let Some(off) = t[from..].find('{') {
        let pos = from + off;
        tried += 1;
        if tried > 60 {
            break;
        }
        let f = fix_scan(&t[pos..]);
        let parsed = f.candidates.iter().find_map(|c| serde_json::from_str::<Value>(c).ok().filter(Value::is_object).map(|v| (v, c.clone())));
        match parsed {
            Some((v, _)) => {
                // a draft-shaped object beats any other, a complete one beats a cut one, then the larger wins
                let score = (is_shape(&v), f.complete, f.consumed);
                if best.as_ref().map_or(true, |b| score > b.0) {
                    best = Some((score, Parsed { value: v, cut: !f.complete, fixed: true }));
                }
                from = if f.complete { pos + f.consumed.max(1) } else { t.len() };
            }
            None => from = pos + 1,
        }
        if from >= t.len() {
            break;
        }
    }
    best.map(|b| b.1)
}

/// `parse_lenient` for callers that only want the object.
pub fn parse_object(raw: &str) -> Option<Value> {
    parse_lenient(raw).map(|p| p.value)
}

struct Fixed {
    /// the text as JSON: the repaired object (complete) or, for a cut one, the ways of closing it, best first
    candidates: Vec<String>,
    /// bytes of the input the object took
    consumed: usize,
    complete: bool,
}

fn last_sig(out: &str) -> Option<char> {
    out.chars().rev().find(|c| !c.is_whitespace())
}

fn trim_trailing_comma(out: &mut String) {
    let t = out.trim_end().len();
    if out[..t].ends_with(',') {
        out.truncate(t - 1);
    }
}

/// A closer char ends a string only when what follows looks like the end of a value (`,` `:` `}` `]` or the end of the text). A newline then a new
/// quote also ends it (a missing comma between two lines).
fn ends_string(rest: &[(usize, char)]) -> bool {
    let mut i = 0;
    let mut saw_newline = false;
    while i < rest.len() && rest[i].1.is_whitespace() {
        if rest[i].1 == '\n' {
            saw_newline = true;
        }
        i += 1;
    }
    match rest.get(i).map(|c| c.1) {
        None => true,
        Some(',') | Some(':') | Some('}') | Some(']') => true,
        Some('"') | Some('\'') | Some('“') if saw_newline => true,
        Some('/') => rest.get(i + 1).map(|c| c.1) == Some('/'),
        _ => false,
    }
}

/// Walk one JSON-ish value from the start of `s` (which begins with `{`), writing it back as strict JSON.
fn fix_scan(s: &str) -> Fixed {
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let n = chars.len();
    let mut out = String::with_capacity(s.len());
    let mut stack: Vec<char> = Vec::new();
    let mut key_next: Vec<bool> = Vec::new();
    // (out length, the closers needed at that point): where a cut-off object may be closed
    let mut cuts: Vec<(usize, String)> = Vec::new();
    let mut i = 0usize;
    let closers = |st: &Vec<char>| st.iter().rev().collect::<String>();
    let need_comma = |out: &str, stack: &Vec<char>| !stack.is_empty() && !matches!(last_sig(out), None | Some('{') | Some('[') | Some(',') | Some(':'));
    while i < n {
        let c = chars[i].1;
        match c {
            '{' | '[' => {
                if need_comma(&out, &stack) {
                    out.push(',');
                }
                out.push(c);
                stack.push(if c == '{' { '}' } else { ']' });
                key_next.push(c == '{');
                cuts.push((out.len(), closers(&stack)));
                i += 1;
            }
            '}' | ']' => {
                if stack.is_empty() {
                    break;
                }
                trim_trailing_comma(&mut out);
                if last_sig(&out) == Some(':') {
                    out.push_str("null");
                }
                out.push(stack.pop().unwrap());
                key_next.pop();
                i += 1;
                if stack.is_empty() {
                    return Fixed { candidates: vec![out], consumed: chars.get(i).map(|c| c.0).unwrap_or(s.len()), complete: true };
                }
            }
            ',' => {
                if last_sig(&out) == Some(':') {
                    out.push_str("null");
                }
                if !matches!(last_sig(&out), None | Some(',') | Some('{') | Some('[')) {
                    cuts.push((out.len(), closers(&stack)));
                    out.push(',');
                    if stack.last() == Some(&'}') {
                        if let Some(k) = key_next.last_mut() {
                            *k = true;
                        }
                    }
                }
                i += 1;
            }
            ':' => {
                out.push(':');
                if stack.last() == Some(&'}') {
                    if let Some(k) = key_next.last_mut() {
                        *k = false;
                    }
                }
                i += 1;
            }
            '/' if chars.get(i + 1).map(|c| c.1) == Some('/') => {
                while i < n && chars[i].1 != '\n' {
                    i += 1;
                }
            }
            '/' if chars.get(i + 1).map(|c| c.1) == Some('*') => {
                i += 2;
                while i < n && !(chars[i].1 == '*' && chars.get(i + 1).map(|c| c.1) == Some('/')) {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            '"' | '\'' | '“' | '”' | '‘' | '’' => {
                if need_comma(&out, &stack) {
                    out.push(',');
                }
                let closes: &[char] = match c {
                    '"' => &['"'],
                    '\'' => &['\''],
                    '“' | '”' => &['”', '"', '“'],
                    _ => &['’', '\'', '‘'],
                };
                out.push('"');
                i += 1;
                let mut closed = false;
                while i < n {
                    let ch = chars[i].1;
                    if ch == '\\' {
                        match chars.get(i + 1).map(|c| c.1) {
                            Some(e @ ('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't')) => {
                                out.push('\\');
                                out.push(e);
                                i += 2;
                            }
                            Some('u') if chars.len() >= i + 6 && chars[i + 2..i + 6].iter().all(|c| c.1.is_ascii_hexdigit()) => {
                                out.push_str("\\u");
                                i += 2;
                            }
                            Some('\'') => {
                                out.push('\'');
                                i += 2;
                            }
                            Some(other) => {
                                out.push_str("\\\\");
                                if other != '\\' {
                                    out.push(other);
                                }
                                i += 2;
                            }
                            None => i += 1,
                        }
                        continue;
                    }
                    if closes.contains(&ch) && ends_string(&chars[i + 1..]) {
                        closed = true;
                        i += 1;
                        break;
                    }
                    match ch {
                        '"' => out.push_str("\\\""),
                        '\n' => out.push_str("\\n"),
                        '\r' => {}
                        '\t' => out.push_str("\\t"),
                        c if (c as u32) < 0x20 => out.push(' '),
                        c => out.push(c),
                    }
                    i += 1;
                }
                out.push('"');
                if !closed {
                    // cut off inside a string: this is the end of the text
                    break;
                }
            }
            c if c.is_whitespace() => {
                out.push(c);
                i += 1;
            }
            _ => {
                // a bare word or number: a key (quoted), true / false / null (also the Python and JS spellings), a number, or text (quoted)
                let start = i;
                while i < n && !chars[i].1.is_whitespace() && !matches!(chars[i].1, ',' | ':' | '}' | ']' | '{' | '[' | '"') {
                    i += 1;
                }
                let word: String = chars[start..i].iter().map(|c| c.1).collect();
                if need_comma(&out, &stack) {
                    out.push(',');
                }
                let as_key = stack.last() == Some(&'}') && key_next.last().copied().unwrap_or(false);
                let lower = word.to_lowercase();
                if !as_key && matches!(lower.as_str(), "true" | "false" | "null") {
                    out.push_str(&lower);
                } else if !as_key && matches!(lower.as_str(), "none" | "undefined" | "nan") {
                    out.push_str("null");
                } else if !as_key && word.parse::<f64>().is_ok_and(f64::is_finite) {
                    out.push_str(&word);
                } else {
                    out.push('"');
                    out.push_str(&word.replace('\\', "\\\\").replace('"', "\\\""));
                    out.push('"');
                }
            }
        }
    }
    // the text ended inside the object: close it as far as it was finished
    let mut candidates = Vec::new();
    let finish = |prefix: &str, closing: &str| -> String {
        let mut t = prefix.to_string();
        trim_trailing_comma(&mut t);
        if last_sig(&t) == Some(':') {
            t.push_str("null");
        }
        t.push_str(closing);
        t
    };
    candidates.push(finish(&out, &closers(&stack)));
    for (len, closing) in cuts.iter().rev().take(80) {
        candidates.push(finish(&out[..*len], closing));
    }
    Fixed { candidates, consumed: s.len(), complete: false }
}

// ── the plain line format ────────────────────────────────────────────────────────────

fn re_cite() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"(?i)\s*[\[(]\s*([RXGME]\d{0,3})(?:\s*[,;/]\s*[RXGME]\d{0,3})*\s*[\])]\s*$").unwrap())
}

fn re_invented() -> &'static regex::Regex {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    R.get_or_init(|| regex::Regex::new(r"(?i)\s*[\[(]\s*invented\s*(?:[:,;\-–—]\s*(.*?))?\s*[\])]\s*$").unwrap())
}

fn norm_key(k: &str) -> String {
    k.trim().to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect::<String>().trim_matches('_').to_string()
}

/// `field: value` lines (and `## Section` blocks) as the draft the JSON would have been. `fields` are the template's `(id, label)` pairs: a line whose key
/// is one of them goes into `fields`. Returns None when not one `key: value` line is found (plain prose is not a draft).
pub fn parse_lines(raw: &str, fields: &[(String, String)]) -> Option<Value> {
    let (t, _) = crate::ai::strip_leaked_reasoning(raw);
    let mut label = String::new();
    let mut f = Map::new();
    let mut lines: Vec<Value> = Vec::new();
    let mut assumptions: Vec<Value> = Vec::new();
    let mut sections: Vec<(String, String)> = Vec::new();
    #[derive(PartialEq)]
    enum Mode {
        Head,
        Assume,
        Section,
    }
    let mut mode = Mode::Head;
    for line in t.lines() {
        let tl = line.trim();
        if tl.starts_with("```") || tl.starts_with("~~~") {
            continue;
        }
        if tl.starts_with('#') {
            let title = tl.trim_start_matches('#').trim().trim_matches('*').trim().to_string();
            if title.is_empty() {
                continue;
            }
            if title.to_lowercase().starts_with("assumption") {
                mode = Mode::Assume;
            } else {
                mode = Mode::Section;
                sections.push((title, String::new()));
            }
            continue;
        }
        match mode {
            Mode::Section => {
                if let Some(s) = sections.last_mut() {
                    s.1.push_str(line);
                    s.1.push('\n');
                }
            }
            Mode::Assume => {
                let b = tl.trim_start_matches(['-', '*', '•']).trim();
                if !b.is_empty() {
                    assumptions.push(json!(b));
                }
            }
            Mode::Head => {
                if tl.is_empty() {
                    continue;
                }
                let stripped = tl.trim_start_matches(['-', '*', '•', ' ']).trim_start_matches(|c: char| c.is_ascii_digit()).trim_start_matches(['.', ')']).trim();
                let stripped = stripped.replace("**", "").replace("__", "").replace('`', "");
                let Some((k, v)) = stripped.split_once(':') else { continue };
                let (k, v) = (k.trim(), v.trim());
                if k.is_empty() || v.is_empty() || k.chars().count() > 40 || k.split_whitespace().count() > 5 {
                    continue;
                }
                let nk = norm_key(k);
                if matches!(nk.as_str(), "label" | "build" | "build_label") {
                    label = v.to_string();
                    continue;
                }
                if nk.starts_with("assumption") {
                    assumptions.push(json!(v));
                    continue;
                }
                let mut value = v.to_string();
                let (mut cite, mut invented, mut why) = (String::new(), false, String::new());
                for _ in 0..2 {
                    if let Some(c) = re_invented().captures(&value) {
                        invented = true;
                        why = c.get(1).map(|m| m.as_str().trim().to_string()).unwrap_or_default();
                        let cut = c.get(0).unwrap().start();
                        value.truncate(cut);
                    } else if let Some(c) = re_cite().captures(&value) {
                        cite = c.get(1).unwrap().as_str().to_uppercase();
                        let cut = c.get(0).unwrap().start();
                        value.truncate(cut);
                    }
                }
                let value = value.trim().to_string();
                if value.is_empty() {
                    continue;
                }
                let field = fields.iter().find(|(id, lab)| norm_key(id) == nk || norm_key(lab) == nk);
                let shown = match field {
                    Some((id, lab)) => {
                        f.insert(id.clone(), json!(value.clone()));
                        lab.clone()
                    }
                    None => k.to_string(),
                };
                let mut l = Map::new();
                l.insert("key".into(), json!(shown));
                l.insert("value".into(), json!(value));
                if !cite.is_empty() {
                    l.insert("cite".into(), json!(cite));
                }
                if invented {
                    l.insert("invented".into(), json!(true));
                    if !why.is_empty() {
                        l.insert("why".into(), json!(why));
                    }
                }
                lines.push(Value::Object(l));
            }
        }
    }
    if lines.is_empty() {
        return None;
    }
    let mut d = Map::new();
    if !label.is_empty() {
        d.insert("label".into(), json!(label));
    }
    if !f.is_empty() {
        d.insert("fields".into(), Value::Object(f));
    }
    d.insert("lines".into(), Value::Array(lines));
    let secs: Vec<Value> = sections.into_iter().filter(|(_, m)| !m.trim().is_empty()).map(|(t, m)| json!({"title": t, "markdown": m.trim()})).collect();
    if !secs.is_empty() {
        d.insert("sections".into(), Value::Array(secs));
    }
    if !assumptions.is_empty() {
        d.insert("assumptions".into(), Value::Array(assumptions));
    }
    Some(Value::Object(d))
}

// ── making the object what the rest of the code reads ────────────────────────────────

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// A model's draft in the shapes it really uses (lines as an object or as "Key: value" strings, numbers where text is expected, an object wrapped in
/// another one) as the shape `format` and `check` read: `lines` and `sections` as lists of objects with text values, `assumptions` as a list of text.
pub fn normalize_draft(mut v: Value) -> Value {
    if !is_draft(&v) {
        // {"stats": {...}} / {"response": {...}}
        let inner = v.as_object().and_then(|o| if o.len() == 1 { o.values().next().cloned() } else { None }).filter(is_draft);
        if let Some(i) = inner {
            v = i;
        }
    }
    let Some(o) = v.as_object_mut() else { return v };
    if let Some(l) = o.get("label").cloned() {
        if !l.is_string() {
            o.insert("label".into(), json!(text_of(&l)));
        }
    }
    if let Some(lines) = o.get("lines").cloned() {
        let list: Vec<Value> = match lines {
            Value::Array(a) => a,
            Value::Object(m) => m.into_iter().map(|(k, v)| json!({"key": k, "value": v})).collect(),
            _ => vec![],
        };
        let fixed: Vec<Value> = list
            .into_iter()
            .filter_map(|l| match l {
                Value::String(s) => s.split_once(':').map(|(k, v)| json!({"key": k.trim(), "value": v.trim()})),
                Value::Object(mut m) => {
                    let key = m.get("key").or_else(|| m.get("name")).or_else(|| m.get("field")).map(text_of).unwrap_or_default();
                    if key.trim().is_empty() {
                        return None;
                    }
                    let value = m.get("value").map(text_of).unwrap_or_default();
                    m.insert("key".into(), json!(key));
                    m.insert("value".into(), json!(value));
                    for k in ["cite", "why"] {
                        if let Some(c) = m.get(k).cloned() {
                            if !c.is_string() {
                                m.insert(k.into(), json!(text_of(&c)));
                            }
                        }
                    }
                    if let Some(Value::String(s)) = m.get("invented").cloned() {
                        m.insert("invented".into(), json!(matches!(s.to_lowercase().as_str(), "true" | "yes" | "1")));
                    }
                    Some(Value::Object(m))
                }
                _ => None,
            })
            .collect();
        o.insert("lines".into(), Value::Array(fixed));
    }
    if let Some(sections) = o.get("sections").cloned() {
        let list: Vec<Value> = match sections {
            Value::Array(a) => a,
            Value::Object(m) => m.into_iter().map(|(k, v)| json!({"title": k, "markdown": v})).collect(),
            Value::String(s) => vec![json!({"title": "Notes", "markdown": s})],
            _ => vec![],
        };
        let fixed: Vec<Value> = list
            .into_iter()
            .filter_map(|s| match s {
                Value::String(t) => Some(json!({"title": "Notes", "markdown": t})),
                Value::Object(m) => {
                    let title = m.get("title").or_else(|| m.get("name")).map(text_of).unwrap_or_default();
                    let md = m.get("markdown").or_else(|| m.get("text")).or_else(|| m.get("body")).map(|v| match v {
                        Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join("\n"),
                        other => text_of(other),
                    }).unwrap_or_default();
                    (!title.trim().is_empty()).then(|| json!({"title": title, "markdown": md}))
                }
                _ => None,
            })
            .collect();
        o.insert("sections".into(), Value::Array(fixed));
    }
    if let Some(a) = o.get("assumptions").cloned() {
        let list: Vec<Value> = match a {
            Value::Array(a) => a.iter().map(|x| json!(text_of(x))).collect(),
            Value::String(s) => vec![json!(s)],
            _ => vec![],
        };
        o.insert("assumptions".into(), Value::Array(list));
    }
    if let Some(f) = o.get("fields").cloned() {
        match f {
            Value::Object(_) => {}
            Value::Array(a) => {
                let mut m = Map::new();
                for item in a {
                    if let (Some(id), Some(val)) = (item.get("id").or_else(|| item.get("key")).and_then(Value::as_str), item.get("value")) {
                        m.insert(id.to_string(), val.clone());
                    }
                }
                o.insert("fields".into(), Value::Object(m));
            }
            _ => {
                o.remove("fields");
            }
        }
    }
    v
}

// ── the budget ───────────────────────────────────────────────────────────────────────

/// Tokens a stat block with its citations needs: a base for the structure, a little more per template field.
pub fn json_need(field_count: usize) -> i64 {
    (3_500 + 60 * field_count as i64).min(6_000)
}

/// Tokens a model may spend reasoning before it answers, by the level it runs at. `none` is not zero: a model whose template has no switch (or Inkling's
/// lowest level, which "does not fully disable reasoning") still thinks a little.
pub fn think_room(level: &str) -> i64 {
    match level {
        "high" => 10_000,
        "medium" => 6_000,
        "low" => 3_000,
        _ => 1_500,
    }
}

/// The effort a build asks the model to think at, if any. `"brief"` is the low level a Workbench batch item runs at (LM-07); the dialog's own "low" stays
/// "not thinking", as before.
fn asked_level(think: &str) -> Option<&'static str> {
    match think {
        "high" => Some("high"),
        "medium" => Some("medium"),
        "brief" => Some("low"),
        _ => None,
    }
}

/// The level a Thinking choice of the dialog stands for ("off" and the like are the lowest).
pub fn level_of_choice(think: &str) -> &'static str {
    match think {
        "high" => "high",
        "medium" => "medium",
        _ => "low",
    }
}

/// Room to keep free for the answer when the prompt is assembled, for a window of `window` tokens: what the answer and its thinking may need, at most
/// 45 % of the window (a small window still gets most of its room for the evidence).
pub fn answer_reserve(window: i64, think: &str) -> i64 {
    (json_need(0) + think_room(level_of_choice(think))).min(window * 45 / 100)
}

/// The largest output budget any try may ask for.
pub const HARD_CAP: i64 = 24_576;
/// What the prompt does not use of the window is kept back by this much (template tokens, a schema some servers add to the prompt).
pub const MARGIN: i64 = 400;

/// The `max_tokens` of the three tries: the first leaves room for the thinking it is run with and the JSON; the later ones are larger (the first one
/// failed, often for lack of room) and run at the lowest effort, so most of it goes to the answer. All stay inside what the window has left.
pub fn budgets(window: i64, prompt_tokens: i64, field_count: usize, level: &str) -> [i64; 3] {
    budgets_for(window, prompt_tokens, json_need(field_count), level)
}

/// `budgets` for an answer of a known size (`need` tokens of JSON, as the document importer sizes it from the text it sends).
pub fn budgets_for(window: i64, prompt_tokens: i64, need: i64, level: &str) -> [i64; 3] {
    let cap = (window - prompt_tokens - MARGIN).clamp(1_024, HARD_CAP);
    let b1 = (need + think_room(level)).min(cap);
    let b2 = (b1 * 3 / 2).max(need + 4_500).min(cap);
    let b3 = (b2 + 2_048).max(need + 5_000).min(cap);
    [b1, b2, b3.max(b2)]
}

// ── the ladder ───────────────────────────────────────────────────────────────────────

/// What makes the ladder work for another kind of answer than a stat block (the document importer): how its JSON and its plain list are read, how the
/// result is made regular, the plain-list instruction of the last try, and how many tokens a full answer needs. `Ask::kit` None = a stats build.
pub struct Kit<'a> {
    pub parse_json: &'a dyn Fn(&str) -> Option<Parsed>,
    pub parse_lines: &'a dyn Fn(&str) -> Option<Value>,
    pub normalize: fn(Value) -> Value,
    pub system_lines: &'a str,
    pub lines_suffix: String,
    pub need: i64,
}

/// What one build asks the model.
pub struct Ask<'a> {
    pub backend: &'a Backend,
    pub model: &'a str,
    pub system: &'a str,
    pub user: &'a str,
    pub schema: &'a Value,
    /// the template's `(id, label)` pairs for the line format
    pub fields: Vec<(String, String)>,
    /// the dialog's Thinking choice: "off", "medium" or "high"
    pub think: &'a str,
    pub window: i64,
    pub prompt_tokens: i64,
    pub temperature: f64,
    /// 1 = start with the schema; 2 = start in plain mode (the "Try again" button)
    pub start_try: u8,
    pub kit: Option<&'a Kit<'a>>,
}

/// Why a build failed, in words for the GM.
#[derive(Debug, Clone)]
pub struct Failure {
    pub code: &'static str,
    pub text: String,
    pub hint: String,
}

pub struct Answer {
    pub draft: Option<Value>,
    pub cut: bool,
    /// which try made the draft (0 = none did)
    pub via: u8,
    pub mode: &'static str,
    pub attempts: Vec<Value>,
    pub failure: Option<Failure>,
}

fn mode_name(t: u8) -> &'static str {
    match t {
        1 => "schema",
        2 => "plain",
        _ => "lines",
    }
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// What the answer was, as a word: ok, cut (usable but cut off), ran_out, empty, not_json, server, unreachable.
fn classify(out: &ChatOut, parsed: &Option<(Value, bool)>) -> &'static str {
    if out.status == 0 {
        return "unreachable";
    }
    if out.status >= 400 {
        return "server";
    }
    if let Some((_, cut)) = parsed {
        return if *cut { "cut" } else { "ok" };
    }
    if out.text.trim().is_empty() {
        return if out.finish == "length" { "ran_out" } else { "empty" };
    }
    if out.finish == "length" { "ran_out" } else { "not_json" }
}

fn failure_for(code: &'static str, out: &ChatOut) -> Failure {
    let (text, hint) = match code {
        "ran_out" => (
            "The model ran out of room before it finished the answer (token limit reached)".to_string(),
            "The model ran out of room while thinking or writing. Set Thinking to Off, or lower the model's effort in Settings, or raise the output limit / context in Studio, then press Try again.".to_string(),
        ),
        "empty" => (
            if out.reasoning.is_empty() { "The model sent an empty answer".to_string() } else { "The model only thought and sent no answer".to_string() },
            "The model sent nothing usable. It may have spent everything on hidden thinking, or the server dropped the answer. Lower the effort or raise the output limit, then press Try again.".to_string(),
        ),
        "not_json" => (
            "The model answered in text that is not the JSON object or the plain list".to_string(),
            "The model wrote text but not the structured answer. Press Try again (it asks in a plainer format), or load a model that follows formats better.".to_string(),
        ),
        "server" => (
            format!("The model server refused the request (HTTP {}: {})", out.status, clip(&out.error, 200)),
            if out.status == 401 || out.status == 403 {
                "The model server did not accept the key. Check the API key in Settings.".to_string()
            } else if out.status == 404 {
                "The model server does not know this model or address. Check that the model is loaded in Studio and the address in Settings is right.".to_string()
            } else {
                "The model server returned an error. Check that the model is loaded and has enough memory; Try again asks without the structured-output option.".to_string()
            },
        ),
        _ => (
            format!("The model server could not be reached ({})", clip(&out.error, 200)),
            "Check that Unsloth Studio is running and the address in Settings is right, then press Try again.".to_string(),
        ),
    };
    Failure { code, text, hint }
}

/// The last words of the plain try (2): the same task, no schema option. The model never sees a schema (llama.cpp only constrains the output with it), so the
/// shape is shown as one line of JSON (SM-01).
fn plain_note(schema: &Value) -> String {
    format!("\n\nReply with only the JSON object, shaped like this: {}\nNo prose before or after it, no code fence, no comments. Keep any thinking very short and start the object right away.", example_of(schema))
}

/// A one-line example of what a schema asks for: the required keys (else the first three) with placeholder values.
fn example_of(schema: &Value) -> Value {
    if let Some(first) = schema.get("anyOf").and_then(Value::as_array).and_then(|a| a.first()) {
        return example_of(first);
    }
    if let Some(e) = schema.get("enum").and_then(Value::as_array).and_then(|a| a.first()) {
        return e.clone();
    }
    let kind = schema.get("type").map(|t| t.as_array().and_then(|a| a.first()).unwrap_or(t));
    match kind.and_then(Value::as_str) {
        Some("object") => {
            let mut out = Map::new();
            if let Some(p) = schema.get("properties").and_then(Value::as_object) {
                let required: Vec<&str> = schema.get("required").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                for (k, v) in p.iter().filter(|(k, _)| required.is_empty() || required.contains(&k.as_str())).take(if required.is_empty() { 3 } else { usize::MAX }) {
                    out.insert(k.clone(), example_of(v));
                }
            }
            Value::Object(out)
        }
        Some("array") => json!([schema.get("items").map(example_of).unwrap_or(json!("…"))]),
        Some("integer" | "number") => json!(0),
        Some("boolean") => json!(false),
        _ => json!("…"),
    }
}

/// Build one draft, climbing the ladder: (1) the schema, the Thinking the GM chose and a budget with room for both; (2) plain JSON, lowest thinking, a
/// larger budget; (3) `field: value` lines, the same. A cut-off object is kept as a fallback while the next try runs. `progress` is told which try is
/// starting and returns false when the run was stopped.
pub async fn ask_build(a: &Ask<'_>, progress: &dyn Fn(u8, &str) -> bool) -> Answer {
    let level = level_for(a.backend, a.model, a.think);
    let nb = match a.kit {
        Some(k) => budgets_for(a.window, a.prompt_tokens, k.need, level),
        None => budgets(a.window, a.prompt_tokens, a.fields.len(), level),
    };
    let norm = |v: Value| -> Value { match a.kit { Some(k) => (k.normalize)(v), None => normalize_draft(v) } };
    let mut attempts: Vec<Value> = Vec::new();
    let mut fallback: Option<(Value, u8)> = None;
    let mut outs: Vec<(&'static str, ChatOut)> = Vec::new();
    let start = a.start_try.clamp(1, 3);
    for t in start..=3u8 {
        let words = match t {
            1 => "Asking the model…",
            2 => "Asking again in plain mode…",
            _ => "Asking once more, as a plain list…",
        };
        if !progress(t, words) {
            break;
        }
        let max_tokens = nb[(t - 1) as usize];
        let mut extra = Map::new();
        extra.insert("num_predict".into(), json!(max_tokens));
        // the ladder's budgets count the thought (`think_room`) wherever the first try was sized for one
        if level != "none" {
            extra.insert("_roomed".into(), json!(true));
        }
        extra.insert("temperature".into(), json!(if t == 1 { a.temperature } else { a.temperature.min(0.3) }));
        let (system, user, format, think): (&str, String, Option<&Value>, bool) = match t {
            1 => {
                for (k, v) in think_extra(a, 1) {
                    extra.insert(k, v);
                }
                (a.system, a.user.to_string(), Some(a.schema), asked_level(a.think).is_some())
            }
            2 => {
                extra.insert("_task".into(), json!("structured"));
                let why = match outs.last().map(|l| l.0) {
                    Some("ran_out") | Some("empty") => "\n\n(Your last answer did not arrive in time. Think as little as possible and give the object at once.)",
                    _ => "",
                };
                (a.system, format!("{}{}{}", a.user, plain_note(a.schema), why), None, false)
            }
            _ => {
                extra.insert("_task".into(), json!("structured"));
                match a.kit {
                    Some(k) => (k.system_lines, format!("{}{}", a.user, k.lines_suffix), None, false),
                    None => (prompt::STATS_SYSTEM_LINES, format!("{}{}", a.user, prompt::lines_format(&a.fields)), None, false),
                }
            }
        };
        let messages = [json!({"role": "user", "content": user})];
        // (SM-20) a Workbench request (batch, sections, suggestions) that goes round in circles is made again
        let out = match a.kit {
            Some(_) => crate::ai::chat_detail_unlooped(a.backend, a.model, system, &messages, think, &extra, format).await,
            None => chat_detail(a.backend, a.model, system, &messages, think, &extra, format).await,
        };
        // what to read: the answer text; when there is none, a model that put its answer in its reasoning
        let mut from_reasoning = false;
        let mut parsed: Option<(Value, bool)> = None;
        let read_json = |text: &str| -> Option<(Value, bool)> {
            match a.kit {
                Some(k) => (k.parse_json)(text).map(|p| (p.value, p.cut)),
                None => parse_lenient(text).filter(|p| is_draft(&p.value)).map(|p| (p.value, p.cut)),
            }
        };
        let read_lines = |text: &str| -> Option<Value> {
            match a.kit {
                Some(k) => (k.parse_lines)(text),
                None => parse_lines(text, &a.fields),
            }
        };
        let read = |text: &str| -> Option<(Value, bool)> {
            if t == 3 {
                read_lines(text).map(|v| (v, false)).or_else(|| read_json(text))
            } else {
                read_json(text).or_else(|| if t == 2 { read_lines(text).map(|v| (v, false)) } else { None })
            }
        };
        if out.status > 0 && out.status < 400 {
            parsed = read(&out.text);
            if parsed.is_none() && out.text.trim().is_empty() && !out.reasoning.is_empty() {
                parsed = read_json(&out.reasoning).filter(|(_, cut)| !*cut).map(|(v, _)| (v, false));
                from_reasoning = parsed.is_some();
            }
        }
        let code = classify(&out, &parsed);
        let sent = out.sent.clone();
        attempts.push(json!({
            "try": t, "mode": mode_name(t), "outcome": code,
            "status": out.status, "finish": out.finish, "error": clip(&out.error, 400),
            "max_tokens": sent["max_tokens"], "thinking": sent["enable_thinking"], "effort": sent["reasoning_effort"], "schema": sent["response_format"],
            "content_chars": out.content.chars().count(), "reasoning_chars": out.reasoning.chars().count(), "leaked_chars": out.leaked,
            "from_reasoning": from_reasoning,
            "prompt_tokens": a.prompt_tokens, "window": a.window,
            "raw": clip(&out.content, 2000),
            "reasoning_head": if out.content.trim().is_empty() { clip(&out.reasoning, 600) } else { String::new() },
        }));
        match code {
            "ok" => {
                let (d, _) = parsed.unwrap();
                return Answer { draft: Some(norm(d)), cut: false, via: t, mode: mode_name(t), attempts, failure: None };
            }
            "cut" => {
                let (d, _) = parsed.unwrap();
                if fallback.is_none() {
                    fallback = Some((d, t));
                }
            }
            _ => {}
        }
        // a server that says no for good is not asked again
        let hopeless = code == "unreachable" || (code == "server" && matches!(out.status, 401 | 403 | 404 | 429));
        outs.push((code, out));
        if hopeless {
            break;
        }
    }
    if let Some((d, t)) = fallback {
        return Answer { draft: Some(norm(d)), cut: true, via: t, mode: mode_name(t), attempts, failure: None };
    }
    // the most useful reason: a model that ran out of room says so even when a later try only left an empty answer
    let pick = outs.iter().find(|o| o.0 == "ran_out").or(outs.last());
    let failure = match pick {
        Some((code, out)) => failure_for(code, out),
        None => failure_for("empty", &ChatOut::default()),
    };
    Answer { draft: None, cut: false, via: 0, mode: "", attempts, failure: Some(failure) }
}

/// How much the model will reason on the first try, for the budget: what the dialog's Thinking asks for, as the model's template turns it into a level.
pub fn level_for(b: &Backend, model: &str, think: &str) -> &'static str {
    let mut extra = Map::new();
    if let Some(l) = asked_level(think) {
        extra.insert("_effort".into(), json!(l));
    }
    crate::ai::reasoning_level(b, model, extra.contains_key("_effort"), &extra, true)
}

/// The extra options of try 1: the GM's Thinking as the request's own effort, so a profile model does think when it was asked to.
fn think_extra(a: &Ask<'_>, _t: u8) -> Map<String, Value> {
    let mut m = Map::new();
    if let Some(l) = asked_level(a.think) {
        m.insert("_effort".into(), json!(l));
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(raw: &str) -> Parsed {
        parse_lenient(raw).unwrap_or_else(|| panic!("no object in: {raw}"))
    }

    #[test]
    fn plain_fenced_and_surrounded_json_all_read() {
        let obj = r#"{"label":"Tank","fields":{"health":"24"}}"#;
        assert_eq!(draft(obj).value["fields"]["health"], "24");
        assert!(!draft(obj).fixed);
        let fenced = format!("```json\n{obj}\n```");
        assert_eq!(draft(&fenced).value["label"], "Tank");
        let prose = format!("Sure! Here is the stat block you asked for:\n\n{obj}\n\nLet me know if you want changes. {{not json}}");
        assert_eq!(draft(&prose).value["label"], "Tank");
    }

    #[test]
    fn the_largest_balanced_object_wins_and_a_draft_beats_a_stray_one() {
        let raw = r#"I used {"a": 1} as a scale. Result: {"label":"Big","fields":{"health":"9","armor":"2"},"lines":[{"key":"Health","value":"9"}]} and {"x": 2}"#;
        let p = draft(raw);
        assert_eq!(p.value["label"], "Big");
        assert!(!p.cut);
        // braces inside strings do not count
        let tricky = r#"{"label":"Brace } in a string","fields":{"health":"3"}}"#;
        assert_eq!(draft(tricky).value["fields"]["health"], "3");
    }

    #[test]
    fn reasoning_blocks_are_ignored_even_when_they_contain_braces() {
        let raw = "<think>Maybe {\"label\": \"wrong\"} first.</think>\n{\"label\":\"Right\"}";
        assert_eq!(draft(raw).value["label"], "Right");
        // Qwen: only the closing tag comes back
        let raw = "I should output {\"label\":\"wrong\"}...\n</think>\n\n{\"label\":\"Right\"}";
        assert_eq!(draft(raw).value["label"], "Right");
        let raw = "<|content_thinking|>try {\"label\":\"no\"}<|end_message|>{\"label\":\"Yes\"}";
        assert_eq!(draft(raw).value["label"], "Yes");
    }

    #[test]
    fn the_usual_json_damage_is_repaired() {
        let raw = "{\n  // the stats\n  \"label\": 'Tank',\n  \"fields\": {health: 24, \"armor\": \"3\",},\n  \"lines\": [{\"key\": \"Health\", \"value\": \"24\",},],\n  /* done */\n  \"assumptions\": [\"four players\",],\n}";
        let p = draft(raw);
        assert_eq!(p.value["label"], "Tank");
        assert_eq!(p.value["fields"]["health"], 24);
        assert_eq!(p.value["lines"][0]["key"], "Health");
        assert_eq!(p.value["assumptions"][0], "four players");
        assert!(p.fixed && !p.cut);
        // smart quotes as delimiters, a raw newline in a string, an unescaped inner quote, a missing comma, Python literals
        let raw = "{“label”: “Spider”, \"sections\": [{\"title\": \"Tactics\", \"markdown\": \"Line one\nline two with a \"quoted\" word\"}]\n \"ok\": True, \"x\": None}";
        let p = draft(raw);
        assert_eq!(p.value["label"], "Spider");
        assert_eq!(p.value["sections"][0]["markdown"], "Line one\nline two with a \"quoted\" word");
        assert_eq!(p.value["ok"], true);
        assert!(p.value["x"].is_null());
    }

    #[test]
    fn a_cut_off_object_is_closed_at_its_last_complete_part_and_marked() {
        let raw = r#"{"label":"Tank","fields":{"health":"24","armor":"3"},"lines":[{"key":"Health","value":"24","cite":"R1"},{"key":"Speed","value":"6"#;
        let p = draft(raw);
        assert!(p.cut, "{p:?}");
        assert_eq!(p.value["fields"]["armor"], "3");
        assert_eq!(p.value["lines"][0]["cite"], "R1");
        // cut after a key
        let p = draft(r#"{"label":"Tank","fields":{"health":"24"},"assumptions":"#);
        assert!(p.cut);
        assert_eq!(p.value["fields"]["health"], "24");
        // cut in the middle of a key, and of nothing at all
        let p = draft(r#"{"label":"Tank","fie"#);
        assert!(p.cut);
        assert_eq!(p.value["label"], "Tank");
        assert!(parse_lenient("no object here").is_none());
        assert!(parse_lenient("").is_none());
    }

    #[test]
    fn the_line_format_becomes_the_same_draft() {
        let fields = vec![("health".to_string(), "Health / HP".to_string()), ("armor".to_string(), "Armor".to_string())];
        let raw = "Here you go:\n\nlabel: Tank\nhealth: 24 [R1]\n- **Armor**: 3 (R2)\nSpeed: 6 m [invented: spiders are quick]\nBite damage: 1d6+2\n\n## Tactics\nHolds the door.\nBites the first one who leaves.\n\n## Assumptions\n- four players at tier 2\n";
        let d = parse_lines(raw, &fields).unwrap();
        assert_eq!(d["label"], "Tank");
        assert_eq!(d["fields"]["health"], "24");
        assert_eq!(d["fields"]["armor"], "3");
        let lines = d["lines"].as_array().unwrap();
        assert_eq!(lines[0]["key"], "Health / HP");
        assert_eq!(lines[0]["cite"], "R1");
        assert_eq!(lines[2]["invented"], true);
        assert_eq!(lines[2]["why"], "spiders are quick");
        assert_eq!(lines[3]["key"], "Bite damage");
        assert!(d["sections"][0]["markdown"].as_str().unwrap().contains("Holds the door."));
        assert_eq!(d["assumptions"][0], "four players at tier 2");
        assert!(parse_lines("Armor 2, healthy like a horse.", &fields).is_none(), "prose is not a draft");
        assert!(parse_lines("Here is the stat block:", &fields).is_none());
    }

    #[test]
    fn drafts_are_normalised_to_the_shapes_the_rest_reads() {
        let d = normalize_draft(json!({"label": 3, "lines": {"Health": 24, "Armor": "2"}, "sections": {"Tactics": "Holds."}, "assumptions": "a guess", "fields": [{"id": "health", "value": 24}]}));
        assert_eq!(d["label"], "3");
        assert_eq!(d["lines"][0], json!({"key": "Health", "value": "24"}));
        assert_eq!(d["sections"][0], json!({"title": "Tactics", "markdown": "Holds."}));
        assert_eq!(d["assumptions"][0], "a guess");
        assert_eq!(d["fields"]["health"], 24);
        let d = normalize_draft(json!({"stats": {"label": "Wrapped", "lines": [{"key": "A", "value": 5, "cite": 1}, "B: 6"]}}));
        assert_eq!(d["label"], "Wrapped");
        assert_eq!(d["lines"][0]["value"], "5");
        assert_eq!(d["lines"][0]["cite"], "1");
        assert_eq!(d["lines"][1], json!({"key": "B", "value": "6"}));
    }

    #[test]
    fn the_budget_leaves_room_for_thinking_and_the_answer_and_stays_in_the_window() {
        let [b1, b2, b3] = budgets(65_536, 9_000, 10, "medium");
        assert_eq!(b1, json_need(10) + 6_000);
        assert!(b1 > 1_500 * 5, "far more than the old 1500: {b1}");
        assert!(b2 > b1 && b3 > b2);
        // a small window caps every try
        let [a, b, c] = budgets(8_192, 5_000, 0, "high");
        assert!(a <= 8_192 - 5_000 - MARGIN && b <= 8_192 - 5_000 - MARGIN && c <= 8_192 - 5_000 - MARGIN, "{a} {b} {c}");
        assert!(a >= 1_024);
        // the reserve kept for the answer when the prompt is assembled
        assert_eq!(answer_reserve(65_536, "off"), json_need(0) + 3_000);
        assert_eq!(answer_reserve(65_536, "high"), json_need(0) + 10_000);
        assert_eq!(answer_reserve(8_192, "high"), 8_192 * 45 / 100);
    }
}

#[cfg(test)]
mod shape_tests {
    use super::*;

    #[test]
    fn the_plain_try_shows_the_shape_on_one_line_not_a_schema_it_cannot_see() {
        let schema = json!({"type":"object","properties":{"label":{"type":"string"},"lines":{"type":"array","items":{"type":"object","properties":{"key":{"type":"string"},"value":{"type":"string"},"cite":{"type":"string"}},"required":["key","value"]}},"sections":{"type":"array"}},"required":["label","lines"]});
        let note = plain_note(&schema);
        assert!(note.contains(r#"{"label":"…","lines":[{"key":"…","value":"…"}]}"#) && !note.contains("schema above"), "{note}");
        assert_eq!(example_of(&json!({"anyOf":[{"type":"object","properties":{"items":{"type":"array","items":{"type":"string"}}}}]})), json!({"items":["…"]}));
    }
}
