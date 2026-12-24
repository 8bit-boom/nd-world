//! Input or output bigger than the model's window, handled in parts instead of failing or being cut.
//!
//! * Long OUTPUT: when an answer stops because it hit the length limit, the model is asked to continue from where it stopped (a few rounds, the seams
//!   trimmed so a repeated sentence is not printed twice). See `ai::stream_chat_continuing`.
//! * Long INPUT: before a chat request is sent, the prompt is measured against the window Studio reports. Older turns that do not fit are condensed into a
//!   short digest; a single text that is still too big (a pasted document, a long transcript, a huge lore block) is read in parts: each part is
//!   condensed for the task at hand, the condensed parts are joined (and condensed again if they are still too long), and that replaces the text.
//!   Nothing is done when the window is not known or the prompt fits. A request can opt out with `auto_chunk: false` / `continue_rounds: 0`;
//!   Settings → System → Studio can switch either one for every request (`saved`); the environment (AI_CONTINUE_ROUNDS / AI_AUTO_CHUNK) is the last word before the defaults.
//! Limits to be honest about: condensing loses detail that spans parts, and the task hint for each part is taken from the start and end of the message.
use crate::ai::{chars_per_token, generate_chat, split_chunks, studio_window, Backend};
use serde_json::{json, Map, Value};

pub fn est(text: &str) -> i64 {
    let n = text.chars().count() as i64;
    if n == 0 { 0 } else { (n + chars_per_token(text) - 1) / chars_per_token(text) }
}

/// the window tokens this prompt may use: Studio's reported one, else an explicit LLM_CONTEXT_TOKENS; 0 = not known (then nothing is chunked)
pub fn known_window() -> i64 {
    match studio_window() {
        w if w > 0 => w,
        _ => std::env::var("LLM_CONTEXT_TOKENS").ok().and_then(|v| v.trim().parse::<i64>().ok()).filter(|n| *n >= 2048).unwrap_or(0),
    }
}

/// automatic input chunking on? `_chunk` (the request, or the Settings value `ai::stream_plan` puts there) decides; without it AI_AUTO_CHUNK=0 / off / false
/// turns it off, else it is on
pub fn chunking_on(extra: &Map<String, Value>) -> bool {
    match extra.get("_chunk").and_then(Value::as_bool) {
        Some(b) => b,
        None => !matches!(std::env::var("AI_AUTO_CHUNK").as_deref(), Ok("0") | Ok("off") | Ok("false")),
    }
}

/// the Settings → System → Studio switches stored in ai_models.json beside the database: (continue rounds 0-8, auto chunk); blank or invalid = None (server default)
pub fn saved(cfg: &crate::config::Config) -> (Option<u32>, Option<bool>) {
    let v = cfg.db_path.parent().map(|p| p.join("ai_models.json")).and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or(Value::Null);
    let rounds = v.get("long_continue_rounds").and_then(Value::as_str).and_then(|s| s.trim().parse::<u32>().ok()).filter(|n| *n <= 8);
    let chunk = match v.get("long_auto_chunk").and_then(Value::as_str).map(str::trim) { Some("on") => Some(true), Some("off") => Some(false), _ => None };
    (rounds, chunk)
}

/// how many times a cut-off answer is continued (`_continue` - the request, or the Settings value - else AI_CONTINUE_ROUNDS, else 3; 0 = never)
pub fn continue_rounds(extra: &Map<String, Value>) -> u32 {
    let env = std::env::var("AI_CONTINUE_ROUNDS").ok().and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(3);
    extra.get("_continue").and_then(Value::as_i64).map(|n| n.clamp(0, 8) as u32).unwrap_or(env.min(8))
}

/// `new` without the start it repeats from the end of `prev` (a model that continues often re-types its last sentence); only overlaps of 20+ characters count
pub fn trim_overlap<'a>(prev: &str, new: &'a str) -> &'a str {
    let tail: Vec<char> = prev.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
    let new_chars: Vec<(usize, char)> = new.char_indices().collect();
    let max = tail.len().min(new_chars.len());
    for len in (20..=max).rev() {
        if tail[tail.len() - len..].iter().copied().eq(new_chars[..len].iter().map(|c| c.1)) {
            let cut = new_chars.get(len).map(|c| c.0).unwrap_or(new.len());
            return &new[cut..];
        }
    }
    new
}

fn text_of(m: &Value) -> Option<&str> {
    m.get("content").and_then(Value::as_str)
}

fn clip(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= n { s } else { format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>()) }
}

use crate::world_workbench::compose::{QUESTION_LABEL, SOURCE_END, SOURCE_START};

const EXTRACT_SYSTEM: &str = "You condense ONE PART of a longer text for a later task. Extract everything in this part that could matter for the task: names, numbers, dates, places, quotes, decisions, rules and unresolved threads. Be dense and factual, in the text's own language, with no introduction and no commentary. Keep the order. If nothing in this part matters for the task, reply exactly: NOTHING.";

/// One long text read in parts: each part condensed for `task`, the results joined, condensed again when still over `target_tokens`.
pub async fn condense_long(b: &Backend, model: &str, text: &str, task: &str, window: i64, target_tokens: i64, notify: &(dyn Fn(String) + Sync)) -> String {
    let original = est(text);
    let mut current = text.to_string();
    for pass in 0..2 {
        // a part leaves room for the task, the instruction and the condensed reply
        let part_tokens = ((window as f64) * 0.55) as i64 - est(task) - 400;
        let part_chars = (part_tokens.max(1500) * chars_per_token(&current)) as usize;
        let parts: Vec<String> = split_chunks(&current, part_chars).into_iter().take(24).collect();
        if parts.len() <= 1 && pass > 0 { break; }
        let per_part = (target_tokens / parts.len().max(1) as i64).clamp(300, 1500);
        let mut out: Vec<String> = Vec::new();
        for (i, part) in parts.iter().enumerate() {
            notify(format!("Long input ({original} tokens, over the window): reading part {} of {}…", i + 1, parts.len()));
            let mut opts = Map::new();
            opts.insert("temperature".into(), json!(0.2));
            opts.insert("num_predict".into(), json!(per_part));
        opts.insert("_task".into(), json!("extract"));
            let system = format!("{EXTRACT_SYSTEM}\n\nTASK (what the reader will need this for):\n{task}");
            let reply = generate_chat(b, model, &system, &[json!({"role": "user", "content": part})], false, &opts).await;
            let r = reply.trim();
            if r.starts_with("[AI ") || r.starts_with("[empty response") {
                // the part could not be condensed: its beginning stands in for it rather than losing the part silently
                out.push(format!("[Part {}/{}, not condensed] {}", i + 1, parts.len(), clip(part, (per_part * 3) as usize)));
            } else if !r.eq_ignore_ascii_case("NOTHING") && !r.is_empty() {
                out.push(format!("[Part {}/{}] {}", i + 1, parts.len(), r));
            }
        }
        current = out.join("\n\n");
        if est(&current) <= target_tokens || parts.len() <= 1 { break; }
    }
    if current.trim().is_empty() { current = "(nothing in the long text matched the task)".into(); }
    // still over: the newest parts are kept whole, the oldest cut
    while est(&current) > target_tokens && current.contains("\n\n") { current = current[current.find("\n\n").unwrap() + 2..].to_string(); }
    format!("(Condensed from a longer text of about {original} tokens that did not fit the model's window; dense extracts of its parts, relevant to the task:)\n\n{current}")
}

/// (LM-09) A turn's last message as (up to the start mark, the source material, from the end mark on); None for any other message
/// Less than this after the rules of a system prompt is not worth condensing
const MIN_CONDENSED: i64 = 300;

fn split_material(text: &str) -> Option<(&str, &str, &str)> {
    let start = text.strip_prefix(SOURCE_START)?.len();
    let start = text.len() - start;
    // the last mark: the material itself may quote one
    let end = start + text[start..].rfind(SOURCE_END)?;
    Some((&text[..start], text[start..end].trim_matches('\n'), &text[end..]))
}

/// The prompt made to fit: older turns condensed into a digest, then any single text still too big read in parts. `notify` gets a progress line.
/// Returns the (system, messages) to send, and whether anything changed.
/// The tokens a prompt may take in `window`: the window less the room for the answer (`num_predict`, when one is set) and the thought. (SM-23) A chat turn
/// trims its sources to this before it asks anything.
pub(crate) fn input_budget(window: i64, num_predict: Option<i64>, think: bool) -> i64 {
    let answer = num_predict.filter(|n| *n > 0).unwrap_or(2048).min(window / 3);
    window - (answer + if think { 4096.min(window / 4) } else { 0 } + 512)
}

pub async fn prepare(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, notify: &(dyn Fn(String) + Sync)) -> (String, Vec<Value>, bool) {
    let window = known_window();
    if window <= 0 || !chunking_on(extra) { return (system.to_string(), messages.to_vec(), false); }
    let num_predict = b.options_for(model).get("num_predict").and_then(Value::as_i64).filter(|n| *n > 0).or_else(|| extra.get("num_predict").and_then(Value::as_i64));
    let budget = input_budget(window, num_predict, think);
    if budget < 2000 { return (system.to_string(), messages.to_vec(), false); }
    let total = |sys: &str, msgs: &[Value]| est(sys) + msgs.iter().map(|m| text_of(m).map(est).unwrap_or(0) + 8).sum::<i64>();
    if total(system, messages) <= budget { return (system.to_string(), messages.to_vec(), false); }

    let mut system = system.to_string();
    let mut msgs: Vec<Value> = messages.to_vec();
    // 1. older turns -> a digest, oldest first, until it fits (the newest message always stays)
    let mut dropped: Vec<String> = vec![];
    let allowance = (budget / 8).max(300); // room kept for the digest itself
    while msgs.len() > 1 && total(&system, &msgs) > budget - allowance {
        let m = msgs.remove(0);
        if let Some(t) = text_of(&m) { dropped.push(format!("{}: {}", if m["role"] == "user" { "Q" } else { "A" }, clip(t, if m["role"] == "user" { 240 } else { 320 }))); }
    }
    if !dropped.is_empty() {
        let mut digest = dropped.join("\n");
        while est(&digest) > allowance && digest.contains('\n') { digest = digest[digest.find('\n').unwrap() + 1..].to_string(); }
        system.push_str(&format!("\n\nEARLIER IN THIS CONVERSATION (condensed; the newest turns follow in full):\n{digest}"));
        notify(format!("The conversation was longer than the window: {} older messages condensed.", dropped.len()));
    }
    // 2. a single text still too big: the biggest of the system prompt and the newest message is read in parts, until the prompt fits
    for _ in 0..2 {
        let over = total(&system, &msgs) - budget;
        if over <= 0 { break; }
        let last_user = msgs.iter().rev().find(|m| m["role"] == "user").and_then(text_of).unwrap_or("").to_string();
        // (LM-09) a Workbench turn's last message: only the source material in it may be condensed, the rules and the question are sent as written
        let material = msgs.last().and_then(text_of).and_then(split_material).map(|(a, m, b)| (a.to_string(), m.to_string(), b.to_string()));
        let last_user = match &material { Some((_, _, rest)) => rest.rsplit(QUESTION_LABEL).next().unwrap_or("").trim().to_string(), None => last_user };
        // (SM-23) the rules at the head of a system prompt are never condensed, only the material after them
        let keep = extra.get("_rules_len").and_then(Value::as_u64).map(|n| n as usize).filter(|n| system.is_char_boundary(*n)).unwrap_or(0);
        let sys_tokens = match est(&system[keep..]) { n if keep > 0 && n < MIN_CONDENSED => 0, n => n };
        let last_tokens = match &material { Some((_, m, _)) => est(m), None => msgs.last().and_then(text_of).map(est).unwrap_or(0) };
        if sys_tokens >= last_tokens && sys_tokens > 0 {
            // the system prompt (lore, instructions): condensed for what the user is asking
            let task = format!("The user asks: {}", clip(&last_user, 800));
            let target = (sys_tokens - over - 200).max(budget / 4).max(600);
            let condensed = condense_long(b, model, &system[keep..], &task, window, target, notify).await;
            system.truncate(keep);
            system.push_str(&condensed);
        } else if let Some((before, text, rest)) = material {
            let task = format!("The user asks: {}", clip(&last_user, 800));
            let target = (last_tokens - over - 200).max(budget / 8).max(600);
            let condensed = condense_long(b, model, &text, &task, window, target, notify).await;
            if let Some(last) = msgs.last_mut() { last["content"] = json!(format!("{before}\n{condensed}\n{rest}")); }
        } else if let Some(text) = msgs.last().and_then(text_of).map(str::to_string) {
            // the newest message (a pasted document, a transcript): its start and end say what is wanted of it
            let task = format!("The message begins: {}\n…and ends: {}", clip(&text.chars().take(600).collect::<String>(), 500), clip(&text.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect::<String>(), 500));
            let target = (last_tokens - over - 200).max(budget / 4).max(600);
            let condensed = condense_long(b, model, &text, &task, window, target, notify).await;
            if let Some(last) = msgs.last_mut() { last["content"] = json!(format!("{}\n\n[The instruction is at the start and end of the original message, which was too long to send whole.]\n\n{}", clip(&text.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect::<String>(), 400), condensed)); }
        } else { break; }
    }
    (system, msgs, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_source_material_of_a_turns_message_is_separated() {
        let msg = format!("{SOURCE_START}\nEVIDENCE:\nfacts\n{SOURCE_END}\n\nRULES\n\n{QUESTION_LABEL}\nwhy?");
        let (before, material, rest) = split_material(&msg).unwrap();
        assert_eq!((before, material), (SOURCE_START, "EVIDENCE:\nfacts"));
        assert!(rest.starts_with(SOURCE_END) && rest.ends_with("why?"), "{rest}");
        assert!(split_material("an ordinary long message").is_none());
    }

    #[test]
    fn a_continuation_that_retypes_the_last_sentence_is_joined_cleanly() {
        let prev = "The party reached the gate. The guard lowered his spear and said nothing at all to them.";
        let new = "The guard lowered his spear and said nothing at all to them. Then he stepped aside.";
        assert_eq!(trim_overlap(prev, new), " Then he stepped aside.");
        assert_eq!(trim_overlap(prev, "Then he stepped aside."), "Then he stepped aside.", "no overlap: untouched");
        assert_eq!(trim_overlap("abc", "abc def"), "abc def", "short overlaps are not trusted");
        assert_eq!(trim_overlap("", "x"), "x");
    }

    #[test]
    fn rounds_come_from_the_request_then_the_environment() {
        let mut m = Map::new();
        assert!(continue_rounds(&m) <= 8);
        m.insert("_continue".into(), json!(0));
        assert_eq!(continue_rounds(&m), 0);
        m.insert("_continue".into(), json!(99));
        assert_eq!(continue_rounds(&m), 8);
        assert!(chunking_on(&Map::new()));
        let mut off = Map::new();
        off.insert("_chunk".into(), json!(false));
        assert!(!chunking_on(&off));
        let mut on = Map::new();
        on.insert("_chunk".into(), json!(true));
        assert!(chunking_on(&on), "an explicit request/Settings value wins over the environment");
    }
}
