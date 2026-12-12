//! Map events: RPGMaker-style interactions for the map runner, without scripting.
//!
//! A GM attaches an *event* to a map element (an NPC token, a prop, a pin). A player walks up and
//! interacts; the server runs the event step by step. The steps are a closed set (say, choice, check,
//! set, give, take, end) written in a small indented text format, parsed and bounded here, then
//! compiled to a flat list of ops with jumps so a run is just a program counter. There is no
//! expression language, no loops and no way to name a route or a table: a script can only talk, ask,
//! roll, flip a flag on this map, and move items on the player's own character.
//!
//! ```text
//! page
//! say Guard: Halt! Who goes there?
//! choice What do you do?
//!   option Offer a bribe if has:Gold coin
//!     take Gold coin x1
//!     set met_guard
//!     say Guard: Hm. I never saw you.
//!   option Sneak past
//!     check d20+2 vs 12 Stealth
//!       success
//!         say You slip by.
//!       failure
//!         say Guard: Hey! Stop!
//!
//! page if flag:met_guard
//! say Guard: Back again? Make it quick.
//! ```
//!
//! Pages are tried from the last to the first, like RPGMaker: the last page whose conditions hold
//! is the one that runs, so put the default page first and the conditional ones after it. Lines
//! before the first `page` form a page with no conditions.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const MAX_OPS: usize = 400;
pub const MAX_PAGES: usize = 12;
pub const MAX_TEXT: usize = 600;
pub const MAX_SCRIPT: usize = 16 * 1024;
const MAX_DEPTH: usize = 6;
const MAX_RUN_STEPS: usize = 2000;
const MAX_QTY: i64 = 999;
const MAX_FLAG_VALUE: i64 = 1_000_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub enum Cond {
    /// `flag:name` (non-zero), `!flag:name` (zero or unset), `flag:name=3`.
    Flag { name: String, eq: Option<i64>, not: bool },
    /// `has:Item name`: the character carries at least one.
    Has { item: String },
    /// `flag:name>=3` (also `<=`, `>`, `<`).
    Compare { name: String, op: String, value: i64 },
    /// `money:5 gp`: the character carries at least that much of that coin.
    Money { abbr: String, amount: f64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOpt {
    pub label: String,
    pub when: Vec<Cond>,
    pub target: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Op {
    Say { who: Option<String>, text: String },
    Choice { prompt: Option<String>, options: Vec<ChoiceOpt> },
    Check { notation: String, dc: i64, label: Option<String>, fail: usize },
    Jump { to: usize },
    Set { flag: String, value: i64 },
    Give { item: String, qty: i64 },
    Take { item: String, qty: i64 },
    /// `add flag` / `add flag=-2`: a counter.
    Add { flag: String, delta: i64 },
    /// `show id` / `hide id`: reveal or hide another element of this map (a stash, a door, a monster).
    Show { element: String },
    Hide { element: String },
    /// `teleport slug x y`: move the acting character's token to another floor of this map group.
    Teleport { slug: String, x: f64, y: f64 },
    /// `log text`: a line for the GM's event log.
    Log { text: String },
    /// `door wall-id open|close|lock|unlock`: work a door or window of this map.
    Door { wall: String, action: String },
    /// `quest active|complete|failed|secret Title`: change a quest of this world.
    Quest { status: String, title: String },
    /// `tell_gm text`: a line in the GM's private queue.
    TellGm { text: String },
    /// `spawn Goblin x3`: creature tokens appear around the element (an ambush, a summoned guard).
    Spawn { name: String, count: i64 },
    /// `fight Goblin x3`: the creatures appear and a combat starts with the characters on the map.
    Fight { name: String, count: i64 },
    /// `pay 5 gp` / `gain 10 gp`: coins on the acting character.
    Pay { abbr: String, amount: f64 },
    Gain { abbr: String, amount: f64 },
    End,
}

/// What a run asks the server to do beyond flags and items; the server checks and applies each.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Show(String),
    Hide(String),
    Teleport { slug: String, x: f64, y: f64 },
    Log(String),
    Door { wall: String, action: String },
    Quest { status: String, title: String },
    TellGm(String),
    Spawn { name: String, count: i64 },
    Fight { name: String, count: i64 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub when: Vec<Cond>,
    pub ops: Vec<Op>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Program {
    pub pages: Vec<Page>,
}

// ---- parsing ----------------------------------------------------------------------------------

#[derive(Debug)]
struct Line {
    no: usize,
    indent: usize,
    text: String,
}

enum Node {
    Say(Option<String>, String),
    Choice(Option<String>, Vec<(String, Vec<Cond>, Vec<Node>)>),
    Check { notation: String, dc: i64, label: Option<String>, success: Vec<Node>, failure: Vec<Node> },
    Set(String, i64),
    Give(String, i64),
    Take(String, i64),
    Add(String, i64),
    Show(String),
    Hide(String),
    Teleport(String, f64, f64),
    Log(String),
    Door(String, String),
    Pay(String, f64),
    Gain(String, f64),
    Quest(String, String),
    TellGm(String),
    Spawn(String, i64),
    Fight(String, i64),
    End,
}

fn err<T>(no: usize, msg: &str) -> Result<T, String> {
    Err(format!("line {no}: {msg}"))
}

fn clean_text(no: usize, text: &str, max: usize) -> Result<String, String> {
    let t = text.trim();
    if t.is_empty() {
        return err(no, "text is empty");
    }
    if t.chars().count() > max {
        return err(no, &format!("text is longer than {max} characters"));
    }
    if t.chars().any(|c| c.is_control()) {
        return err(no, "control characters are not allowed");
    }
    Ok(t.to_string())
}

fn flag_name(no: usize, s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 40 || !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
        return err(no, "a flag name is 1-40 characters: a-z, 0-9 and _");
    }
    Ok(s.to_string())
}

/// `5 gp` / `2.5 sp` -> (amount, "gp")
fn coin_amount(no: usize, src: &str) -> Result<(f64, String), String> {
    let parts: Vec<&str> = src.split_whitespace().collect();
    if parts.len() != 2 {
        return err(no, "write an amount and a coin, like 5 gp");
    }
    let amount: f64 = parts[0].parse().map_err(|_| format!("line {no}: the amount must be a number"))?;
    if !amount.is_finite() || amount <= 0.0 || amount > 1_000_000.0 {
        return err(no, "the amount must be more than 0 and at most 1000000");
    }
    let abbr = parts[1].to_ascii_lowercase();
    if abbr.is_empty() || abbr.len() > 8 || !abbr.bytes().all(|b| b.is_ascii_lowercase()) {
        return err(no, "a coin is 1-8 letters, like gp");
    }
    Ok((amount, abbr))
}

fn element_id(no: usize, s: &str) -> Result<String, String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 64 || !s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return err(no, "an element id is 1-64 characters: letters, digits, - and _ (the editor shows it under Events)");
    }
    Ok(s.to_string())
}

fn parse_conds(no: usize, src: &str) -> Result<Vec<Cond>, String> {
    let mut out = Vec::new();
    for part in src.split(" and ") {
        let part = part.trim();
        if part.is_empty() {
            return err(no, "empty condition");
        }
        if let Some(rest) = part.strip_prefix("money:") {
            let (amount, abbr) = coin_amount(no, rest)?;
            out.push(Cond::Money { abbr, amount });
        } else if let Some(rest) = part.strip_prefix("has:") {
            out.push(Cond::Has { item: clean_text(no, rest, 80)? });
        } else if let Some(rest) = part.strip_prefix("!flag:") {
            out.push(Cond::Flag { name: flag_name(no, rest)?, eq: None, not: true });
        } else if let Some(rest) = part.strip_prefix("flag:") {
            if let Some(pos) = rest.find(['<', '>']) {
                let name = flag_name(no, &rest[..pos])?;
                let tail = &rest[pos..];
                let (op, num) = if let Some(n) = tail.strip_prefix(">=") { (">=", n) }
                    else if let Some(n) = tail.strip_prefix("<=") { ("<=", n) }
                    else if let Some(n) = tail.strip_prefix('>') { (">", n) }
                    else { ("<", &tail[1..]) };
                let value: i64 = num.trim().parse().map_err(|_| format!("line {no}: the number after {op} must be whole"))?;
                out.push(Cond::Compare { name, op: op.to_string(), value });
                continue;
            }
            match rest.split_once('=') {
                Some((name, value)) => {
                    let v: i64 = value.trim().parse().map_err(|_| format!("line {no}: flag value must be a whole number"))?;
                    out.push(Cond::Flag { name: flag_name(no, name)?, eq: Some(v), not: false });
                }
                None => out.push(Cond::Flag { name: flag_name(no, rest)?, eq: None, not: false }),
            }
        } else {
            return err(no, "a condition is flag:name, !flag:name, flag:name=3, flag:name>=3 (also <=, >, <) or has:Item (join with 'and')");
        }
    }
    Ok(out)
}

/// `text if conds` -> (text, conds)
fn split_if(no: usize, src: &str) -> Result<(String, Vec<Cond>), String> {
    match src.rsplit_once(" if ") {
        Some((head, conds)) => Ok((head.trim().to_string(), parse_conds(no, conds)?)),
        None => Ok((src.trim().to_string(), Vec::new())),
    }
}

fn item_and_qty(no: usize, src: &str) -> Result<(String, i64), String> {
    let src = src.trim();
    let (name, qty) = match src.rsplit_once(" x") {
        Some((name, q)) if !q.is_empty() && q.bytes().all(|b| b.is_ascii_digit()) => {
            (name, q.parse::<i64>().map_err(|_| format!("line {no}: bad quantity"))?)
        }
        _ => (src, 1),
    };
    if qty < 1 || qty > MAX_QTY {
        return err(no, &format!("quantity must be 1-{MAX_QTY}"));
    }
    Ok((clean_text(no, name, 80)?, qty))
}

fn lines_of(src: &str) -> Result<Vec<Line>, String> {
    if src.len() > MAX_SCRIPT {
        return Err(format!("the script is longer than {MAX_SCRIPT} bytes"));
    }
    let mut out = Vec::new();
    for (i, raw) in src.lines().enumerate() {
        let no = i + 1;
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        if raw.contains('\t') {
            return err(no, "use two spaces to indent, not tabs");
        }
        let spaces = raw.len() - raw.trim_start_matches(' ').len();
        if spaces % 2 != 0 {
            return err(no, "indent in steps of two spaces");
        }
        out.push(Line { no, indent: spaces / 2, text: raw.trim().to_string() });
    }
    Ok(out)
}

fn keyword(text: &str) -> (&str, &str) {
    match text.split_once(char::is_whitespace) {
        Some((k, rest)) => (k, rest.trim()),
        None => (text, ""),
    }
}

/// A speaker is one to three capitalised words ("Guard", "Captain Mira"), so a colon inside a sentence
/// ("Be careful: the floor is wet") does not turn its first words into a name.
fn is_speaker(who: &str) -> bool {
    let words: Vec<&str> = who.split_whitespace().collect();
    !words.is_empty() && words.len() <= 3 && who.chars().count() <= 30
        && words.iter().all(|w| w.chars().next().is_some_and(|c| c.is_uppercase() || c.is_ascii_digit())
            && !w.contains(['.', '!', '?', ',', ';']))
}

fn parse_block(lines: &[Line], i: &mut usize, indent: usize, depth: usize, count: &mut usize) -> Result<Vec<Node>, String> {
    if depth > MAX_DEPTH {
        return err(lines[*i].no, &format!("steps are nested more than {MAX_DEPTH} deep"));
    }
    let mut nodes = Vec::new();
    while *i < lines.len() {
        let line = &lines[*i];
        if line.indent < indent {
            break;
        }
        if line.indent > indent {
            return err(line.no, "unexpected indent");
        }
        *count += 1;
        if *count > MAX_OPS {
            return err(line.no, &format!("more than {MAX_OPS} steps"));
        }
        let (kw, rest) = keyword(&line.text);
        let no = line.no;
        *i += 1;
        match kw {
            "say" => {
                let rest = clean_text(no, rest, MAX_TEXT)?;
                // "Speaker: words" names the speaker; a colon later in the sentence does not.
                let node = match rest.split_once(": ") {
                    Some((who, words)) if is_speaker(who) =>
                        Node::Say(Some(who.trim().to_string()), clean_text(no, words, MAX_TEXT)?),
                    _ => Node::Say(None, rest),
                };
                nodes.push(node);
            }
            "choice" => {
                let prompt = if rest.is_empty() { None } else { Some(clean_text(no, rest, 200)?) };
                let mut options = Vec::new();
                while *i < lines.len() && lines[*i].indent == indent + 1 {
                    let ol = &lines[*i];
                    let (okw, orest) = keyword(&ol.text);
                    if okw != "option" {
                        return err(ol.no, "inside a choice only 'option' lines are allowed");
                    }
                    let (label, when) = split_if(ol.no, orest)?;
                    let label = clean_text(ol.no, &label, 120)?;
                    *i += 1;
                    let body = parse_block(lines, i, indent + 2, depth + 1, count)?;
                    options.push((label, when, body));
                    if options.len() > 8 {
                        return err(ol.no, "a choice has at most 8 options");
                    }
                }
                if options.is_empty() {
                    return err(no, "a choice needs at least one 'option' line, indented under it");
                }
                nodes.push(Node::Choice(prompt, options));
            }
            "check" => {
                // check d20+2 vs 12 Stealth
                let Some((notation, tail)) = rest.split_once(" vs ") else {
                    return err(no, "write: check d20+2 vs 12 Label");
                };
                let notation = notation.trim().to_string();
                if notation.is_empty() || notation.len() > 60 {
                    return err(no, "bad dice notation");
                }
                let mut probe_rng = <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(1);
                if crate::writes::roll(&notation, &mut probe_rng).is_none() {
                    return err(no, "that dice notation is not valid");
                }
                let (dc_text, label) = match tail.trim().split_once(char::is_whitespace) {
                    Some((d, l)) => (d, Some(clean_text(no, l, 60)?)),
                    None => (tail.trim(), None),
                };
                let dc: i64 = dc_text.parse().map_err(|_| format!("line {no}: the difficulty must be a whole number"))?;
                if !(-100..=1000).contains(&dc) {
                    return err(no, "the difficulty must be between -100 and 1000");
                }
                let (mut success, mut failure) = (Vec::new(), Vec::new());
                let (mut seen_s, mut seen_f) = (false, false);
                while *i < lines.len() && lines[*i].indent == indent + 1 {
                    let bl = &lines[*i];
                    match bl.text.as_str() {
                        "success" if !seen_s => {
                            seen_s = true;
                            *i += 1;
                            success = parse_block(lines, i, indent + 2, depth + 1, count)?;
                        }
                        "failure" if !seen_f => {
                            seen_f = true;
                            *i += 1;
                            failure = parse_block(lines, i, indent + 2, depth + 1, count)?;
                        }
                        _ => return err(bl.no, "inside a check only one 'success' and one 'failure' line are allowed"),
                    }
                }
                nodes.push(Node::Check { notation, dc, label, success, failure });
            }
            "set" => {
                let (name, value) = match rest.split_once('=') {
                    Some((n, v)) => {
                        let v: i64 = v.trim().parse().map_err(|_| format!("line {no}: the value must be a whole number"))?;
                        if v.abs() > MAX_FLAG_VALUE {
                            return err(no, "the value is too large");
                        }
                        (n, v)
                    }
                    None => (rest, 1),
                };
                nodes.push(Node::Set(flag_name(no, name)?, value));
            }
            "give" => {
                let (item, qty) = item_and_qty(no, rest)?;
                nodes.push(Node::Give(item, qty));
            }
            "take" => {
                let (item, qty) = item_and_qty(no, rest)?;
                nodes.push(Node::Take(item, qty));
            }
            "add" => {
                let (name, delta) = match rest.split_once('=') {
                    Some((n, v)) => (n, v.trim().parse::<i64>().map_err(|_| format!("line {no}: the amount must be a whole number"))?),
                    None => (rest, 1),
                };
                if delta.abs() > MAX_FLAG_VALUE {
                    return err(no, "the amount is too large");
                }
                nodes.push(Node::Add(flag_name(no, name)?, delta));
            }
            "show" => nodes.push(Node::Show(element_id(no, rest)?)),
            "hide" => nodes.push(Node::Hide(element_id(no, rest)?)),
            "teleport" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() != 3 {
                    return err(no, "write: teleport <map slug> <x> <y>");
                }
                let slug = element_id(no, parts[0])?;
                let (x, y): (f64, f64) = match (parts[1].parse(), parts[2].parse()) {
                    (Ok(x), Ok(y)) => (x, y),
                    _ => return err(no, "x and y must be numbers"),
                };
                if !(x.is_finite() && y.is_finite() && (0.0..=20000.0).contains(&x) && (0.0..=20000.0).contains(&y)) {
                    return err(no, "x and y must be between 0 and 20000");
                }
                nodes.push(Node::Teleport(slug, x, y));
            }
            "fight" => {
                let (name, count) = item_and_qty(no, rest)?;
                if count > 20 {
                    return err(no, "fight at most 20 creatures at a time");
                }
                nodes.push(Node::Fight(name, count));
            }
            "spawn" => {
                let (name, count) = item_and_qty(no, rest)?;
                if count > 20 {
                    return err(no, "spawn at most 20 at a time");
                }
                nodes.push(Node::Spawn(name, count));
            }
            "tell_gm" => nodes.push(Node::TellGm(clean_text(no, rest, 300)?)),
            "quest" => {
                let Some((status, title)) = rest.split_once(char::is_whitespace) else {
                    return err(no, "write: quest active|complete|failed|secret <quest title>");
                };
                if !matches!(status, "active" | "complete" | "failed" | "secret") {
                    return err(no, "a quest becomes active, complete, failed or secret");
                }
                nodes.push(Node::Quest(status.to_string(), clean_text(no, title, 120)?));
            }
            "pay" => {
                let (amount, abbr) = coin_amount(no, rest)?;
                nodes.push(Node::Pay(abbr, amount));
            }
            "gain" => {
                let (amount, abbr) = coin_amount(no, rest)?;
                nodes.push(Node::Gain(abbr, amount));
            }
            "log" => nodes.push(Node::Log(clean_text(no, rest, 200)?)),
            "door" => {
                let parts: Vec<&str> = rest.split_whitespace().collect();
                if parts.len() != 2 || !matches!(parts[1], "open" | "close" | "lock" | "unlock") {
                    return err(no, "write: door <wall id> open|close|lock|unlock (the ids are listed under Events)");
                }
                nodes.push(Node::Door(element_id(no, parts[0])?, parts[1].to_string()));
            }
            "end" => nodes.push(Node::End),
            "option" | "success" | "failure" => return err(no, &format!("'{kw}' belongs under a choice or a check")),
            "page" => return err(no, "'page' must start at the left edge"),
            other => return err(no, &format!("unknown step '{other}' (say, choice, check, set, add, give, take, pay, gain, quest, tell_gm, spawn, fight, show, hide, door, teleport, log, end)")),
        }
    }
    Ok(nodes)
}

fn compile(nodes: &[Node], ops: &mut Vec<Op>) -> Result<(), String> {
    for node in nodes {
        match node {
            Node::Say(who, text) => ops.push(Op::Say { who: who.clone(), text: text.clone() }),
            Node::Set(flag, value) => ops.push(Op::Set { flag: flag.clone(), value: *value }),
            Node::Give(item, qty) => ops.push(Op::Give { item: item.clone(), qty: *qty }),
            Node::Take(item, qty) => ops.push(Op::Take { item: item.clone(), qty: *qty }),
            Node::Add(flag, delta) => ops.push(Op::Add { flag: flag.clone(), delta: *delta }),
            Node::Show(element) => ops.push(Op::Show { element: element.clone() }),
            Node::Hide(element) => ops.push(Op::Hide { element: element.clone() }),
            Node::Teleport(slug, x, y) => ops.push(Op::Teleport { slug: slug.clone(), x: *x, y: *y }),
            Node::Log(text) => ops.push(Op::Log { text: text.clone() }),
            Node::Door(wall, action) => ops.push(Op::Door { wall: wall.clone(), action: action.clone() }),
            Node::Fight(name, count) => ops.push(Op::Fight { name: name.clone(), count: *count }),
            Node::Spawn(name, count) => ops.push(Op::Spawn { name: name.clone(), count: *count }),
            Node::TellGm(text) => ops.push(Op::TellGm { text: text.clone() }),
            Node::Quest(status, title) => ops.push(Op::Quest { status: status.clone(), title: title.clone() }),
            Node::Pay(abbr, amount) => ops.push(Op::Pay { abbr: abbr.clone(), amount: *amount }),
            Node::Gain(abbr, amount) => ops.push(Op::Gain { abbr: abbr.clone(), amount: *amount }),
            Node::End => ops.push(Op::End),
            Node::Choice(prompt, options) => {
                let at = ops.len();
                ops.push(Op::Choice { prompt: prompt.clone(), options: Vec::new() });
                let mut opts = Vec::new();
                let mut jumps = Vec::new();
                for (label, when, body) in options {
                    let target = ops.len();
                    compile(body, ops)?;
                    jumps.push(ops.len());
                    ops.push(Op::Jump { to: 0 });
                    opts.push(ChoiceOpt { label: label.clone(), when: when.clone(), target });
                }
                let end = ops.len();
                for j in jumps {
                    ops[j] = Op::Jump { to: end };
                }
                ops[at] = Op::Choice { prompt: prompt.clone(), options: opts };
            }
            Node::Check { notation, dc, label, success, failure } => {
                let at = ops.len();
                ops.push(Op::Check { notation: notation.clone(), dc: *dc, label: label.clone(), fail: 0 });
                compile(success, ops)?;
                let jump = ops.len();
                ops.push(Op::Jump { to: 0 });
                let fail = ops.len();
                compile(failure, ops)?;
                let end = ops.len();
                ops[jump] = Op::Jump { to: end };
                ops[at] = Op::Check { notation: notation.clone(), dc: *dc, label: label.clone(), fail };
            }
        }
        if ops.len() > MAX_OPS * 2 {
            return Err("the script is too large".into());
        }
    }
    Ok(())
}

/// Parse and compile a script. The error names the line.
pub fn parse_script(src: &str) -> Result<Program, String> {
    let lines = lines_of(src)?;
    if lines.is_empty() {
        return Err("the script is empty".into());
    }
    // Split at `page` lines on the left edge.
    let mut segments: Vec<(usize, Vec<Cond>, Vec<Line>)> = Vec::new();
    for line in lines {
        let (kw, rest) = keyword(&line.text);
        if line.indent == 0 && kw == "page" {
            let conds = match rest.strip_prefix("if ") {
                Some(c) => parse_conds(line.no, c)?,
                None if rest.is_empty() => Vec::new(),
                None => return err(line.no, "write 'page' or 'page if flag:name'"),
            };
            segments.push((line.no, conds, Vec::new()));
        } else {
            if segments.is_empty() {
                segments.push((line.no, Vec::new(), Vec::new()));
            }
            segments.last_mut().unwrap().2.push(line);
        }
    }
    if segments.len() > MAX_PAGES {
        return Err(format!("more than {MAX_PAGES} pages"));
    }
    let mut pages = Vec::new();
    let mut total = 0usize;
    for (no, when, body) in segments {
        if body.is_empty() {
            return err(no, "this page has no steps");
        }
        let mut i = 0;
        let mut count = 0usize;
        let nodes = parse_block(&body, &mut i, 0, 0, &mut count)?;
        total += count;
        if total > MAX_OPS {
            return Err(format!("more than {MAX_OPS} steps in all"));
        }
        let mut ops = Vec::new();
        compile(&nodes, &mut ops)?;
        ops.push(Op::End);
        pages.push(Page { when, ops });
    }
    Ok(Program { pages })
}

// ---- running ----------------------------------------------------------------------------------

/// What a run can touch: this map's flags and one character's equipment.
pub struct Ctx<'a> {
    pub flags: &'a mut BTreeMap<String, i64>,
    pub items: &'a mut Vec<Value>,
    /// The character's coins: `[{"abbr": "gp", "name": "Gold", "value": 12}]`.
    pub coins: &'a mut Vec<Value>,
    pub has_character: bool,
    /// Show / hide / teleport / log requests, applied by the server after the run.
    pub effects: &'a mut Vec<Effect>,
    /// Rolls a dice notation to a total.
    pub roll: &'a mut dyn FnMut(&str) -> Option<i64>,
}

fn item_name_matches(item: &Value, name: &str) -> bool {
    item.get("name").and_then(Value::as_str).is_some_and(|n| n.trim().to_lowercase() == name.to_lowercase())
}

fn item_count(items: &[Value], name: &str) -> i64 {
    items.iter().filter(|i| item_name_matches(i, name))
        .map(|i| i.get("qty").and_then(Value::as_i64).unwrap_or(1).max(0)).sum()
}

pub fn cond_holds(cond: &Cond, flags: &BTreeMap<String, i64>, items: &[Value], coins: &[Value]) -> bool {
    match cond {
        Cond::Flag { name, eq, not } => {
            let v = flags.get(name).copied().unwrap_or(0);
            match eq {
                Some(n) => (v == *n) != *not,
                None => (v != 0) != *not,
            }
        }
        Cond::Has { item } => item_count(items, item) > 0,
        Cond::Money { abbr, amount } => coin_value(coins, abbr) + 1e-9 >= *amount,
        Cond::Compare { name, op, value } => {
            let v = flags.get(name).copied().unwrap_or(0);
            match op.as_str() {
                ">=" => v >= *value,
                "<=" => v <= *value,
                ">" => v > *value,
                _ => v < *value,
            }
        }
    }
}

/// The page that runs: the last whose conditions all hold.
pub fn pick_page(program: &Program, flags: &BTreeMap<String, i64>, items: &[Value], coins: &[Value]) -> Option<usize> {
    program.pages.iter().rposition(|p| p.when.iter().all(|c| cond_holds(c, flags, items, coins)))
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Stop {
    Say { who: Option<String>, text: String },
    Choice { prompt: Option<String>, options: Vec<ChoiceView> },
    End,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChoiceView {
    pub index: usize,
    pub label: String,
}

fn eligible(options: &[ChoiceOpt], flags: &BTreeMap<String, i64>, items: &[Value], coins: &[Value]) -> Vec<ChoiceView> {
    options.iter().enumerate()
        .filter(|(_, o)| o.when.iter().all(|c| cond_holds(c, flags, items, coins)))
        .map(|(index, o)| ChoiceView { index, label: o.label.clone() })
        .collect()
}

fn coin_matches(coin: &Value, abbr: &str) -> bool {
    coin.get("abbr").and_then(Value::as_str).is_some_and(|a| a.trim().eq_ignore_ascii_case(abbr))
}

pub fn coin_value(coins: &[Value], abbr: &str) -> f64 {
    coins.iter().filter(|c| coin_matches(c, abbr)).map(|c| c.get("value").and_then(Value::as_f64).unwrap_or(0.0)).sum()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn remove_items(items: &mut Vec<Value>, name: &str, mut qty: i64) -> bool {
    if item_count(items, name) < qty {
        return false;
    }
    let mut i = 0;
    while i < items.len() && qty > 0 {
        if item_name_matches(&items[i], name) {
            let have = items[i].get("qty").and_then(Value::as_i64).unwrap_or(1).max(0);
            if have <= qty {
                qty -= have;
                items.remove(i);
                continue;
            }
            items[i]["qty"] = Value::from(have - qty);
            qty = 0;
        }
        i += 1;
    }
    true
}

fn add_items(items: &mut Vec<Value>, name: &str, qty: i64) {
    if let Some(i) = items.iter().position(|i| item_name_matches(i, name)) {
        let have = items[i].get("qty").and_then(Value::as_i64).unwrap_or(1).max(0);
        items[i]["qty"] = Value::from((have + qty).min(9999));
    } else {
        items.push(serde_json::json!({"name": name, "qty": qty, "weight": 0, "equipped": false, "notes": ""}));
    }
}

/// Run from `*pc` (the op the last run stopped at, or 0 to begin) until the next point that needs the
/// player. `answer` is the chosen option index when the run stopped at a choice. Returns the stop and
/// the messages the player should see (roll results, items gained or lost).
pub fn run(ops: &[Op], pc: &mut usize, ctx: &mut Ctx, started: bool, answer: Option<usize>) -> Result<(Stop, Vec<String>), String> {
    let mut notes = Vec::new();
    if started {
        match ops.get(*pc) {
            Some(Op::Say { .. }) => *pc += 1,
            Some(Op::Choice { options, .. }) => {
                let ok = eligible(options, ctx.flags, ctx.items, ctx.coins);
                let Some(a) = answer.filter(|a| ok.iter().any(|v| v.index == *a)) else {
                    return Err("pick one of the offered options".into());
                };
                *pc = options[a].target;
            }
            _ => return Err("this event is not waiting for an answer".into()),
        }
    }
    for _ in 0..MAX_RUN_STEPS {
        let Some(op) = ops.get(*pc) else { return Ok((Stop::End, notes)) };
        match op {
            Op::Say { who, text } => return Ok((Stop::Say { who: who.clone(), text: text.clone() }, notes)),
            Op::Choice { prompt, options } => {
                let ok = eligible(options, ctx.flags, ctx.items, ctx.coins);
                if ok.is_empty() {
                    *pc += 1;
                    continue;
                }
                return Ok((Stop::Choice { prompt: prompt.clone(), options: ok }, notes));
            }
            Op::Check { notation, dc, label, fail } => {
                let total = (ctx.roll)(notation).ok_or_else(|| "the dice notation could not be rolled".to_string())?;
                let passed = total >= *dc;
                let what = label.as_deref().unwrap_or("Check");
                notes.push(format!("{what}: rolled {total} against {dc} - {}", if passed { "success" } else { "failure" }));
                *pc = if passed { *pc + 1 } else { *fail };
            }
            Op::Jump { to } => *pc = *to,
            Op::Set { flag, value } => {
                ctx.flags.insert(flag.clone(), *value);
                *pc += 1;
            }
            Op::Add { flag, delta } => {
                let v = ctx.flags.get(flag).copied().unwrap_or(0).saturating_add(*delta).clamp(-MAX_FLAG_VALUE, MAX_FLAG_VALUE);
                ctx.flags.insert(flag.clone(), v);
                *pc += 1;
            }
            Op::Show { element } => {
                ctx.effects.push(Effect::Show(element.clone()));
                *pc += 1;
            }
            Op::Hide { element } => {
                ctx.effects.push(Effect::Hide(element.clone()));
                *pc += 1;
            }
            Op::Teleport { slug, x, y } => {
                ctx.effects.push(Effect::Teleport { slug: slug.clone(), x: *x, y: *y });
                *pc += 1;
            }
            Op::Log { text } => {
                ctx.effects.push(Effect::Log(text.clone()));
                *pc += 1;
            }
            Op::Door { wall, action } => {
                ctx.effects.push(Effect::Door { wall: wall.clone(), action: action.clone() });
                *pc += 1;
            }
            Op::Fight { name, count } => {
                ctx.effects.push(Effect::Fight { name: name.clone(), count: *count });
                *pc += 1;
            }
            Op::Spawn { name, count } => {
                ctx.effects.push(Effect::Spawn { name: name.clone(), count: *count });
                *pc += 1;
            }
            Op::TellGm { text } => {
                ctx.effects.push(Effect::TellGm(text.clone()));
                *pc += 1;
            }
            Op::Quest { status, title } => {
                ctx.effects.push(Effect::Quest { status: status.clone(), title: title.clone() });
                *pc += 1;
            }
            Op::Pay { abbr, amount } => {
                if ctx.has_character && coin_value(ctx.coins, abbr) + 1e-9 >= *amount {
                    let mut left = *amount;
                    for coin in ctx.coins.iter_mut().filter(|c| coin_matches(c, abbr)) {
                        let have = coin.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                        let take = have.min(left).max(0.0);
                        coin["value"] = Value::from(round2(have - take));
                        left -= take;
                    }
                    notes.push(format!("You pay {} {abbr}", round2(*amount)));
                } else {
                    notes.push(format!("You cannot afford {} {abbr}", round2(*amount)));
                }
                *pc += 1;
            }
            Op::Gain { abbr, amount } => {
                if ctx.has_character {
                    if let Some(coin) = ctx.coins.iter_mut().find(|c| coin_matches(c, abbr)) {
                        let have = coin.get("value").and_then(Value::as_f64).unwrap_or(0.0);
                        coin["value"] = Value::from(round2(have + *amount));
                    } else {
                        ctx.coins.push(serde_json::json!({"abbr": abbr, "name": abbr.to_uppercase(), "value": round2(*amount)}));
                    }
                    notes.push(format!("You receive {} {abbr}", round2(*amount)));
                } else {
                    notes.push(format!("({} {abbr} could not be given: no character)", round2(*amount)));
                }
                *pc += 1;
            }
            Op::Give { item, qty } => {
                if ctx.has_character {
                    add_items(ctx.items, item, *qty);
                    notes.push(format!("You receive {item}{}", if *qty > 1 { format!(" x{qty}") } else { String::new() }));
                } else {
                    notes.push(format!("({item} could not be given: no character)"));
                }
                *pc += 1;
            }
            Op::Take { item, qty } => {
                if ctx.has_character && remove_items(ctx.items, item, *qty) {
                    notes.push(format!("You hand over {item}{}", if *qty > 1 { format!(" x{qty}") } else { String::new() }));
                } else {
                    notes.push(format!("You do not have {item}"));
                }
                *pc += 1;
            }
            Op::End => return Ok((Stop::End, notes)),
        }
    }
    Err("the event ran too long".into())
}

// ---- the form editor: a script as a tree of plain steps and back (the browser writes the text) ---------

fn tree_block(lines: &[Line], i: &mut usize, indent: usize) -> Vec<Value> {
    let mut out = Vec::new();
    while *i < lines.len() && lines[*i].indent >= indent {
        if lines[*i].indent > indent {
            *i += 1;
            continue;
        }
        let (kw, rest) = keyword(&lines[*i].text);
        let (kw, rest) = (kw.to_string(), rest.to_string());
        *i += 1;
        match kw.as_str() {
            "say" => {
                let (who, text) = match rest.split_once(": ") {
                    Some((w, t)) if is_speaker(w) => (Some(w.trim().to_string()), t.trim().to_string()),
                    _ => (None, rest.clone()),
                };
                out.push(serde_json::json!({"t": "say", "who": who, "text": text}));
            }
            "choice" => {
                let mut options = Vec::new();
                while *i < lines.len() && lines[*i].indent == indent + 1 {
                    let (_, orest) = keyword(&lines[*i].text);
                    let (label, when) = match orest.rsplit_once(" if ") {
                        Some((l, c)) => (l.trim().to_string(), c.split(" and ").map(|x| x.trim().to_string()).collect::<Vec<_>>()),
                        None => (orest.trim().to_string(), Vec::new()),
                    };
                    *i += 1;
                    let steps = tree_block(lines, i, indent + 2);
                    options.push(serde_json::json!({"label": label, "when": when, "steps": steps}));
                }
                out.push(serde_json::json!({"t": "choice", "prompt": rest, "options": options}));
            }
            "check" => {
                let (notation, tail) = rest.split_once(" vs ").unwrap_or((rest.as_str(), ""));
                let (dc, label) = match tail.trim().split_once(char::is_whitespace) {
                    Some((d, l)) => (d.to_string(), l.trim().to_string()),
                    None => (tail.trim().to_string(), String::new()),
                };
                let (mut success, mut failure) = (Vec::new(), Vec::new());
                while *i < lines.len() && lines[*i].indent == indent + 1 {
                    let which = lines[*i].text.clone();
                    *i += 1;
                    let steps = tree_block(lines, i, indent + 2);
                    if which == "success" { success = steps } else { failure = steps }
                }
                out.push(serde_json::json!({"t": "check", "notation": notation.trim(), "dc": dc, "label": label, "success": success, "failure": failure}));
            }
            _ => out.push(serde_json::json!({"t": kw, "arg": rest})),
        }
    }
    out
}

/// A valid script as `{"pages": [{"when": ["flag:x"], "steps": [...]}]}`. Simple steps are `{"t": "give", "arg": "Rope x2"}`.
pub fn script_to_tree(src: &str) -> Result<Value, String> {
    parse_script(src)?;
    let lines = lines_of(src)?;
    let mut pages: Vec<(Vec<String>, Vec<Line>)> = Vec::new();
    for line in lines {
        let (kw, rest) = keyword(&line.text);
        if line.indent == 0 && kw == "page" {
            let when = rest.strip_prefix("if ").map(|c| c.split(" and ").map(|x| x.trim().to_string()).collect()).unwrap_or_default();
            pages.push((when, Vec::new()));
        } else {
            if pages.is_empty() {
                pages.push((Vec::new(), Vec::new()));
            }
            pages.last_mut().unwrap().1.push(line);
        }
    }
    let pages: Vec<Value> = pages.into_iter().map(|(when, body)| {
        let mut i = 0;
        serde_json::json!({"when": when, "steps": tree_block(&body, &mut i, 0)})
    }).collect();
    Ok(serde_json::json!({"pages": pages}))
}

// ---- the GM's test run -----------------------------------------------------------------------

fn describe(effect: &Effect) -> String {
    match effect {
        Effect::Show(id) => format!("show {id}"),
        Effect::Hide(id) => format!("hide {id}"),
        Effect::Teleport { slug, x, y } => format!("teleport the character to {slug} ({x}, {y})"),
        Effect::Log(t) => format!("log: {t}"),
        Effect::Door { wall, action } => format!("{action} door {wall}"),
        Effect::Quest { status, title } => format!("quest \"{title}\" becomes {status}"),
        Effect::TellGm(t) => format!("tell the GM: {t}"),
        Effect::Spawn { name, count } => format!("spawn {count} x {name}"),
        Effect::Fight { name, count } => format!("start a fight with {count} x {name}"),
    }
}

/// Play a script without saving anything: `answers` are the choices picked so far (the offered option's index),
/// `seed` makes the dice repeat, `has` and `coins` pretend what the player carries. Flags are the map's real ones,
/// changes to them stay in the test. Returns the conversation so far, what is waiting, and what the run would do.
pub fn preview(src: &str, flags: &BTreeMap<String, i64>, has: &[String], coins: &[(String, f64)], answers: &[usize], seed: u64) -> Result<Value, String> {
    let program = parse_script(src)?;
    let mut flags = flags.clone();
    let mut items: Vec<Value> = has.iter().map(|n| serde_json::json!({"name": n, "qty": 99})).collect();
    let mut coin_list: Vec<Value> = coins.iter().map(|(a, v)| serde_json::json!({"abbr": a, "name": a.to_uppercase(), "value": v})).collect();
    let Some(page) = pick_page(&program, &flags, &items, &coin_list) else {
        return Err("no page applies with the map's current flags".into());
    };
    let ops = &program.pages[page].ops;
    let mut rng = <rand::rngs::StdRng as rand::SeedableRng>::seed_from_u64(seed);
    let mut roll = |n: &str| crate::writes::roll(n, &mut rng).map(|r| r.total);
    let mut effects = Vec::new();
    let mut transcript = Vec::new();
    let mut pc = 0usize;
    let mut started = false;
    let mut answer: Option<usize> = None;
    let mut next_answer = 0usize;
    for _ in 0..MAX_OPS {
        let (stop, notes) = {
            let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coin_list, has_character: true, effects: &mut effects, roll: &mut roll };
            run(ops, &mut pc, &mut ctx, started, answer.take())?
        };
        for n in notes {
            transcript.push(serde_json::json!({"type": "note", "text": n}));
        }
        match stop {
            Stop::Say { who, text } => {
                transcript.push(serde_json::json!({"type": "say", "who": who, "text": text}));
                started = true;
            }
            Stop::Choice { prompt, options } => {
                let Some(pick) = answers.get(next_answer).copied() else {
                    return Ok(serde_json::json!({
                        "ok": true, "page": page, "pages": program.pages.len(), "transcript": transcript,
                        "waiting": {"prompt": prompt, "options": options}, "ended": false,
                        "effects": effects.iter().map(describe).collect::<Vec<_>>(),
                    }));
                };
                next_answer += 1;
                let label = options.iter().find(|o| o.index == pick).map(|o| o.label.clone());
                transcript.push(serde_json::json!({"type": "chose", "prompt": prompt, "label": label}));
                answer = Some(pick);
                started = true;
            }
            Stop::End => {
                return Ok(serde_json::json!({
                    "ok": true, "page": page, "pages": program.pages.len(), "transcript": transcript,
                    "waiting": null, "ended": true, "effects": effects.iter().map(describe).collect::<Vec<_>>(),
                    "flags": flags,
                }));
            }
        }
    }
    Err("the test run went on too long".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_becomes_a_tree_of_plain_steps() {
        let tree = script_to_tree(GUARD).unwrap();
        let pages = tree["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[1]["when"], serde_json::json!(["flag:met_guard"]));
        let steps = pages[0]["steps"].as_array().unwrap();
        assert_eq!(steps[0], serde_json::json!({"t": "say", "who": "Guard", "text": "Halt! Who goes there?"}));
        let choice = &steps[1];
        assert_eq!(choice["prompt"], "What do you do?");
        assert_eq!(choice["options"][0]["when"], serde_json::json!(["has:Gold coin"]));
        assert_eq!(choice["options"][0]["steps"][0], serde_json::json!({"t": "take", "arg": "Gold coin x1"}));
        let check = &choice["options"][1]["steps"][0];
        assert_eq!((check["t"].as_str(), check["notation"].as_str(), check["dc"].as_str(), check["label"].as_str()),
                   (Some("check"), Some("d20+2"), Some("12"), Some("Stealth")));
        assert_eq!(check["success"][0]["text"], "You slip by.");
        assert_eq!(check["failure"][0]["who"], "Guard");
        assert!(script_to_tree("say hi\n  say no").unwrap_err().contains("line 2"));
    }

    #[test]
    fn what_the_form_editor_writes_is_a_script_the_server_accepts_and_reads_back() {
        // Produced by static/js/map-events-form.js from the Guard tree after two edits.
        let written = "page\nsay Guard: Stop right there!\nchoice What do you do?\n  option Offer a bribe if has:Gold coin\n    take Gold coin x1\n    set bribed\n    say Guard: Hm. I never saw you.\n  option Sneak past\n    check d20+2 vs 12 Stealth\n      success\n        say You slip by.\n      failure\n        say Guard: Hey! Stop!\n\npage if flag:met_guard\nsay Guard: Back again? Make it quick.\nset seen_twice\n";
        let program = parse_script(written).unwrap();
        assert_eq!(program.pages.len(), 2);
        let tree = script_to_tree(written).unwrap();
        assert_eq!(tree["pages"][0]["steps"][0]["text"], "Stop right there!");
        assert_eq!(tree["pages"][1]["steps"][1], serde_json::json!({"t": "set", "arg": "seen_twice"}));
        // and the tree of the original reads back to the same program once written out the same way
        assert_eq!(parse_script(GUARD).unwrap().pages[0].ops.len(), parse_script(&written).unwrap().pages[0].ops.len());
    }

    #[test]
    fn a_preview_replays_the_picked_path_with_repeatable_dice() {
        let src = "choice Well?\n  option Wait\n    say Nothing.\n  option Search\n    check d20 vs 10 Search\n      success\n        give Key\n        log found it\n      failure\n        say Dust.\nsay Done.";
        let flags = BTreeMap::new();
        let first = preview(src, &flags, &[], &[], &[], 7).unwrap();
        assert_eq!(first["waiting"]["options"].as_array().unwrap().len(), 2);
        assert!(first["transcript"].as_array().unwrap().is_empty());
        let a = preview(src, &flags, &[], &[], &[1], 7).unwrap();
        let b = preview(src, &flags, &[], &[], &[1], 7).unwrap();
        assert_eq!(a, b, "the same seed gives the same roll");
        assert_eq!(a["ended"], true);
        assert_eq!(a["transcript"][0]["label"], "Search");
        assert!(a["transcript"][1]["text"].as_str().unwrap().starts_with("Search: rolled"));
        let waited = preview(src, &flags, &[], &[], &[0], 7).unwrap();
        assert_eq!(waited["transcript"][1]["text"], "Nothing.");
        // Mistakes come back with their line, and a page needing a flag that is not set is explained.
        assert!(preview("say hi\n  say no", &flags, &[], &[], &[], 1).unwrap_err().contains("line 2"));
        assert!(preview("page if flag:x\nsay hi", &flags, &[], &[], &[], 1).unwrap_err().contains("no page applies"));
    }

    #[test]
    fn a_preview_can_pretend_items_and_coins() {
        let src = "choice Shop\n  option Buy if money:5 gp and has:Coupon\n    pay 5 gp\n    say Bought.\n  option Leave\n    say Bye.";
        let none = preview(src, &BTreeMap::new(), &[], &[], &[], 1).unwrap();
        assert_eq!(none["waiting"]["options"].as_array().unwrap().len(), 1);
        let rich = preview(src, &BTreeMap::new(), &["Coupon".into()], &[("gp".into(), 9.0)], &[], 1).unwrap();
        assert_eq!(rich["waiting"]["options"].as_array().unwrap().len(), 2);
        let bought = preview(src, &BTreeMap::new(), &["Coupon".into()], &[("gp".into(), 9.0)], &[0], 1).unwrap();
        assert_eq!(bought["transcript"][1]["text"], "You pay 5 gp");
    }

    const GUARD: &str = "\
page
say Guard: Halt! Who goes there?
choice What do you do?
  option Offer a bribe if has:Gold coin
    take Gold coin x1
    set bribed
    say Guard: Hm. I never saw you.
  option Sneak past
    check d20+2 vs 12 Stealth
      success
        say You slip by.
      failure
        say Guard: Hey! Stop!

page if flag:met_guard
say Guard: Back again? Make it quick.
";

    fn session(flags: &mut BTreeMap<String, i64>, items: &mut Vec<Value>, rolls: i64) -> (Program, usize) {
        let program = parse_script(GUARD).unwrap();
        let page = pick_page(&program, flags, items, &[]).unwrap();
        let _ = rolls;
        (program, page)
    }

    fn step(program: &Program, page: usize, pc: &mut usize, started: bool, answer: Option<usize>, flags: &mut BTreeMap<String, i64>,
            items: &mut Vec<Value>, roll: i64) -> Result<(Stop, Vec<String>), String> {
        let mut r = move |_: &str| Some(roll);
        let mut effects = Vec::new();
        let mut coins = Vec::new();
        let mut ctx = Ctx { flags, items, coins: &mut coins, has_character: true, effects: &mut effects, roll: &mut r };
        run(&program.pages[page].ops, pc, &mut ctx, started, answer)
    }

    #[test]
    fn the_last_page_whose_conditions_hold_runs() {
        let (mut flags, mut items) = (BTreeMap::new(), vec![]);
        let (program, page) = session(&mut flags, &mut items, 0);
        assert_eq!(page, 0);
        flags.insert("met_guard".into(), 1);
        assert_eq!(pick_page(&program, &flags, &items, &[]), Some(1));
    }

    #[test]
    fn a_choice_option_hidden_without_its_item_and_the_bribe_path() {
        let (mut flags, mut items) = (BTreeMap::new(), vec![]);
        let (program, page) = session(&mut flags, &mut items, 0);
        let mut pc = 0;
        let (stop, _) = step(&program, page, &mut pc, false, None, &mut flags, &mut items, 0).unwrap();
        assert!(matches!(stop, Stop::Say { ref who, .. } if who.as_deref() == Some("Guard")));
        let (stop, _) = step(&program, page, &mut pc, true, None, &mut flags, &mut items, 0).unwrap();
        let Stop::Choice { options, .. } = stop else { panic!("a choice") };
        assert_eq!(options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Sneak past"]);

        items.push(serde_json::json!({"name": "Gold coin", "qty": 2}));
        let mut pc = 1;
        let (stop, _) = step(&program, page, &mut pc, false, None, &mut flags, &mut items, 0).unwrap();
        let Stop::Choice { options, .. } = stop else { panic!("a choice") };
        assert_eq!(options.len(), 2);
        let (stop, notes) = step(&program, page, &mut pc, true, Some(0), &mut flags, &mut items, 0).unwrap();
        assert!(matches!(stop, Stop::Say { ref text, .. } if text.contains("never saw you")));
        assert_eq!(notes, ["You hand over Gold coin"]);
        assert_eq!(flags.get("bribed"), Some(&1));
        assert_eq!(items[0]["qty"], 1);
    }

    #[test]
    fn a_check_follows_success_or_failure_and_reports_the_roll() {
        for (roll, expect) in [(14, "You slip by."), (9, "Hey! Stop!")] {
            let (mut flags, mut items) = (BTreeMap::new(), vec![]);
            let (program, page) = session(&mut flags, &mut items, roll);
            let mut pc = 1;
            step(&program, page, &mut pc, false, None, &mut flags, &mut items, roll).unwrap();
            // option 0 (the bribe) is hidden without a coin, so "Sneak past" is the offered index 1
            let (stop, notes) = step(&program, page, &mut pc, true, Some(1), &mut flags, &mut items, roll).unwrap();
            assert!(matches!(stop, Stop::Say { ref text, .. } if text.contains(expect)), "{stop:?}");
            assert!(notes[0].starts_with("Stealth: rolled"));
        }
    }

    #[test]
    fn an_answer_that_was_not_offered_is_refused() {
        let (mut flags, mut items) = (BTreeMap::new(), vec![]);
        let (program, page) = session(&mut flags, &mut items, 0);
        let mut pc = 1;
        step(&program, page, &mut pc, false, None, &mut flags, &mut items, 0).unwrap();
        // option 0 needs a Gold coin that is not carried
        assert!(step(&program, page, &mut pc, true, Some(0), &mut flags, &mut items, 0).is_err());
        assert!(step(&program, page, &mut pc, true, Some(9), &mut flags, &mut items, 0).is_err());
        assert!(step(&program, page, &mut pc, true, None, &mut flags, &mut items, 0).is_err());
    }

    #[test]
    fn give_and_take_move_items_on_the_character_only() {
        let program = parse_script("give Rope x2\ntake Torch\nsay done").unwrap();
        let (mut flags, mut items) = (BTreeMap::new(), vec![]);
        let mut pc = 0;
        let (_, notes) = step(&program, 0, &mut pc, false, None, &mut flags, &mut items, 0).unwrap();
        assert_eq!(notes, ["You receive Rope x2", "You do not have Torch"]);
        assert_eq!(items[0]["qty"], 2);
    }

    #[test]
    fn errors_name_the_line() {
        for (src, want) in [
            ("say hi\n  say nested", "line 2: unexpected indent"),
            ("shout loudly", "line 1: unknown step 'shout'"),
            ("choice pick\n  say nope", "line 2: inside a choice only 'option' lines"),
            ("check d20 vs high", "line 1: the difficulty must be a whole number"),
            ("check zz vs 10", "line 1: that dice notation is not valid"),
            ("set Bad-Flag", "line 1: a flag name is"),
            ("say hi\n\tsay tab", "line 2: use two spaces"),
            ("option x", "line 1: 'option' belongs under"),
            ("page when x", "line 1: write 'page'"),
            ("", "the script is empty"),
        ] {
            let e = parse_script(src).unwrap_err();
            assert!(e.contains(want), "{src:?} -> {e}");
        }
    }

    #[test]
    fn limits_hold() {
        let long = "say ".to_string() + "x".repeat(MAX_TEXT + 1).as_str();
        assert!(parse_script(&long).is_err());
        let many = (0..MAX_OPS + 1).map(|i| format!("set f{i}")).collect::<Vec<_>>().join("\n");
        assert!(parse_script(&many).unwrap_err().contains("steps"));
        let deep = (0..8).map(|d| format!("{}choice\n{}option a", "    ".repeat(d), "    ".repeat(d) + "  ")).collect::<Vec<_>>().join("\n");
        assert!(parse_script(&deep).is_err());
        let pages = (0..=MAX_PAGES).map(|_| "page\nsay hi").collect::<Vec<_>>().join("\n");
        assert!(parse_script(&pages).unwrap_err().contains("pages"));
    }

    #[test]
    fn a_say_colon_in_a_sentence_is_not_a_speaker() {
        let p = parse_script("say Be careful: the floor is wet").unwrap();
        assert!(matches!(&p.pages[0].ops[0], Op::Say { who: None, .. }));
        let p = parse_script("say Mira: Be careful").unwrap();
        assert!(matches!(&p.pages[0].ops[0], Op::Say { who: Some(w), .. } if w == "Mira"));
    }

    #[test]
    fn counters_comparisons_and_effects() {
        let program = parse_script("add visits\nadd visits\nadd gold=-5\nshow stash\nhide trap\nteleport upper-floor 340 210.5\nlog Found the key\nsay ok").unwrap();
        let (mut flags, mut items) = (BTreeMap::new(), vec![]);
        let mut effects = Vec::new();
        let mut pc = 0;
        let mut r = |_: &str| Some(1);
        let mut coins = Vec::new();
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: false, effects: &mut effects, roll: &mut r };
        let (stop, _) = run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert!(matches!(stop, Stop::Say { .. }));
        assert_eq!(flags.get("visits"), Some(&2));
        assert_eq!(flags.get("gold"), Some(&-5));
        assert_eq!(effects, [
            Effect::Show("stash".into()), Effect::Hide("trap".into()),
            Effect::Teleport { slug: "upper-floor".into(), x: 340.0, y: 210.5 }, Effect::Log("Found the key".into()),
        ]);
        for (cond, want) in [("flag:visits>=2", true), ("flag:visits>2", false), ("flag:visits<=2", true), ("flag:gold<0", true), ("flag:visits<2", false)] {
            let conds = parse_conds(1, cond).unwrap();
            assert_eq!(conds.iter().all(|c| cond_holds(c, &flags, &[], &[])), want, "{cond}");
        }
    }

    #[test]
    fn spawn_becomes_an_effect_and_is_bounded() {
        let program = parse_script("spawn Goblin x3\nspawn Ogre\nsay Ambush!").unwrap();
        let (mut flags, mut items, mut coins, mut effects) = (BTreeMap::new(), vec![], vec![], Vec::new());
        let mut r = |_: &str| Some(1);
        let mut pc = 0;
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: false, effects: &mut effects, roll: &mut r };
        run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert_eq!(effects, [Effect::Spawn { name: "Goblin".into(), count: 3 }, Effect::Spawn { name: "Ogre".into(), count: 1 }]);
        assert!(parse_script("spawn Rat x21").unwrap_err().contains("at most 20"));
        assert!(parse_script("spawn").is_err());
    }

    #[test]
    fn fight_becomes_an_effect_and_is_bounded() {
        let program = parse_script("fight Goblin x2\nfight Ogre\nsay Roll initiative!").unwrap();
        let (mut flags, mut items, mut coins, mut effects) = (BTreeMap::new(), vec![], vec![], Vec::new());
        let mut r = |_: &str| Some(1);
        let mut pc = 0;
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: false, effects: &mut effects, roll: &mut r };
        run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert_eq!(effects, [Effect::Fight { name: "Goblin".into(), count: 2 }, Effect::Fight { name: "Ogre".into(), count: 1 }]);
        assert!(parse_script("fight Rat x21").unwrap_err().contains("at most 20"));
    }

    #[test]
    fn tell_gm_becomes_an_effect() {
        let program = parse_script("tell_gm The party read the notice\nsay ok").unwrap();
        let (mut flags, mut items, mut coins, mut effects) = (BTreeMap::new(), vec![], vec![], Vec::new());
        let mut r = |_: &str| Some(1);
        let mut pc = 0;
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: false, effects: &mut effects, roll: &mut r };
        run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert_eq!(effects, [Effect::TellGm("The party read the notice".into())]);
        assert!(parse_script("tell_gm").is_err());
    }

    #[test]
    fn quest_steps_become_effects_and_validate() {
        let program = parse_script("quest active The Missing Cat\nsay ok").unwrap();
        let (mut flags, mut items, mut coins, mut effects) = (BTreeMap::new(), vec![], vec![], Vec::new());
        let mut r = |_: &str| Some(1);
        let mut pc = 0;
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: false, effects: &mut effects, roll: &mut r };
        run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert_eq!(effects, [Effect::Quest { status: "active".into(), title: "The Missing Cat".into() }]);
        for bad in ["quest", "quest active", "quest done Cat", "quest complete  "] {
            assert!(parse_script(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn coins_are_paid_and_gained_and_checked() {
        let program = parse_script("page\nchoice A potion is 5 gp.\n  option Buy it if money:5 gp\n    pay 5 gp\n    give Potion\n    say Pleasure.\n  option Walk away\n    say Hm.\n").unwrap();
        let mut flags = BTreeMap::new();
        let mut items = vec![];
        let mut coins = vec![serde_json::json!({"abbr": "GP", "name": "Gold", "value": 7.5})];
        let mut effects = Vec::new();
        let mut r = |_: &str| Some(1);
        let mut pc = 0;
        {
            let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: true, effects: &mut effects, roll: &mut r };
            let (stop, _) = run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
            let Stop::Choice { options, .. } = stop else { panic!("choice") };
            assert_eq!(options.len(), 2);
            let (_, notes) = run(&program.pages[0].ops, &mut pc, &mut ctx, true, Some(0)).unwrap();
            assert_eq!(notes, ["You pay 5 gp", "You receive Potion"]);
        }
        assert_eq!(coins[0]["value"], 2.5);
        // 2.5 gp left: the purchase is no longer offered, and a second pay is refused without charging
        assert!(!cond_holds(&Cond::Money { abbr: "gp".into(), amount: 5.0 }, &flags, &[], &coins));
        let program = parse_script("pay 5 gp\ngain 3 sp\nsay ok").unwrap();
        let mut pc = 0;
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: true, effects: &mut effects, roll: &mut r };
        let (_, notes) = run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert_eq!(notes, ["You cannot afford 5 gp", "You receive 3 sp"]);
        assert_eq!(coins[0]["value"], 2.5);
        assert_eq!(coins[1], serde_json::json!({"abbr": "sp", "name": "SP", "value": 3.0}));
        for bad in ["pay 5", "pay five gp", "pay -1 gp", "pay 5 g p", "gain 5 gold-piece", "page if money:x gp\nsay hi"] {
            assert!(parse_script(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn door_steps_become_effects() {
        let program = parse_script("door w_12 unlock\ndoor w_12 open\nsay ok").unwrap();
        let (mut flags, mut items) = (BTreeMap::new(), vec![]);
        let mut effects = Vec::new();
        let mut pc = 0;
        let mut r = |_: &str| Some(1);
        let mut coins = Vec::new();
        let mut ctx = Ctx { flags: &mut flags, items: &mut items, coins: &mut coins, has_character: false, effects: &mut effects, roll: &mut r };
        run(&program.pages[0].ops, &mut pc, &mut ctx, false, None).unwrap();
        assert_eq!(effects, [
            Effect::Door { wall: "w_12".into(), action: "unlock".into() },
            Effect::Door { wall: "w_12".into(), action: "open".into() },
        ]);
        for bad in ["door w_12", "door w_12 kick", "door ../x open", "door"] {
            assert!(parse_script(bad).unwrap_err().contains("line 1"), "{bad}");
        }
    }

    #[test]
    fn new_steps_reject_bad_input() {
        for (src, want) in [
            ("teleport upper 1", "line 1: write: teleport"),
            ("teleport upper x y", "line 1: x and y must be numbers"),
            ("teleport upper 99999 1", "line 1: x and y must be between"),
            ("show bad id", "line 1: an element id is"),
            ("hide ../x", "line 1: an element id is"),
            ("add Bad", "line 1: a flag name is"),
            ("add n=lots", "line 1: the amount must be a whole number"),
            ("log", "line 1: text is empty"),
            ("page if flag:n>=x\nsay hi", "line 1: the number after >= must be whole"),
        ] {
            let e = parse_script(src).unwrap_err();
            assert!(e.contains(want), "{src:?} -> {e}");
        }
    }

    #[test]
    fn the_program_round_trips_through_json() {
        let p = parse_script(GUARD).unwrap();
        let again: Program = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(p, again);
    }
}
