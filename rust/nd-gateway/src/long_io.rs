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
use std::borrow::Cow;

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

/// The text of a message: its content, or the text parts of one that also holds pictures
fn text_of(m: &Value) -> Option<Cow<'_, str>> {
    match m.get("content")? {
        Value::String(s) => Some(Cow::Borrowed(s)),
        Value::Array(parts) => Some(Cow::Owned(parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n\n"))),
        _ => None,
    }
}

/// Put `text` in place of the message's text; pictures stay
fn set_text(m: &mut Value, text: String) {
    match m.get_mut("content") {
        Some(Value::Array(parts)) => {
            parts.retain(|p| p.get("text").is_none());
            parts.insert(0, json!({"type": "text", "text": text}));
        }
        Some(c) => *c = json!(text),
        None => {}
    }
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
    // the first mark: the sources are cleaned of it (compose::neutral), while a text attached after the question may quote it
    let end = start + text[start..].find(SOURCE_END)?;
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

/// How much of each end of a long typed question is sent as written
const QUESTION_ENDS: usize = 700;

/// The parts of a turn's last message after its sources: the rules and the question's label, what the GM typed, the texts attached to it, and the lines that
/// follow (`after`, which `ai::job_from` passes on as `_after`)
struct Asked<'a> {
    rules: &'a str,
    typed: &'a str,
    attached: &'a str,
    after: &'a str,
}

fn split_asked<'a>(rest: &'a str, after: &str) -> Option<Asked<'a>> {
    let label = format!("\n\n{QUESTION_LABEL}\n");
    let at = rest.find(&label)? + label.len();
    let (rules, question) = rest.split_at(at);
    let cut = if !after.is_empty() && question.ends_with(after) { question.len() - after.len() } else { question.len() };
    let (question, after) = question.split_at(cut);
    let att = ["\n\n---\nAttached file: ", "\n\n---\nTranscript of attached audio file: ", "\n\n[Attached audio file: "].iter().filter_map(|m| question.find(m)).min().unwrap_or(question.len());
    let (typed, attached) = question.split_at(att);
    Some(Asked { rules, typed, attached, after })
}

/// The first and last `n` characters of a text and what is between them; None when it is not much longer than the two ends
fn ends_and_middle(text: &str, n: usize) -> Option<(&str, &str, &str)> {
    if text.chars().count() < n * 3 {
        return None;
    }
    let head = text.char_indices().nth(n)?.0;
    let tail = text.char_indices().rev().nth(n - 1)?.0;
    Some((&text[..head], &text[head..tail], &text[tail..]))
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    System,
    Sources,
    Typed,
    Attached,
    /// a whole message that is not laid out as a turn's
    Whole(usize),
}

pub async fn prepare(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, notify: &(dyn Fn(String) + Sync)) -> (String, Vec<Value>, bool) {
    prepare_within(known_window(), b, model, system, messages, think, extra, notify).await
}

#[allow(clippy::too_many_arguments)]
async fn prepare_within(window: i64, b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, notify: &(dyn Fn(String) + Sync)) -> (String, Vec<Value>, bool) {
    if window <= 0 || !chunking_on(extra) { return (system.to_string(), messages.to_vec(), false); }
    let num_predict = b.options_for(model).get("num_predict").and_then(Value::as_i64).filter(|n| *n > 0).or_else(|| extra.get("num_predict").and_then(Value::as_i64));
    let budget = input_budget(window, num_predict, think);
    if budget < 2000 { return (system.to_string(), messages.to_vec(), false); }
    let total = |sys: &str, msgs: &[Value]| est(sys) + msgs.iter().map(|m| text_of(m).map(|t| est(&t)).unwrap_or(0) + 8).sum::<i64>();
    if total(system, messages) <= budget { return (system.to_string(), messages.to_vec(), false); }

    let mut system = system.to_string();
    let mut msgs: Vec<Value> = messages.to_vec();
    // 1. older turns -> a digest, oldest first, until it fits. The newest message always stays, and so does a turn's composed message (its sources, rules and
    //    question) with everything after it: the later requests of a turn end with notes or a follow-up, not with it
    let mut anchor = msgs.iter().rposition(|m| text_of(m).is_some_and(|t| t.starts_with(SOURCE_START)));
    let mut dropped: Vec<String> = vec![];
    let allowance = (budget / 8).max(300); // room kept for the digest itself
    while msgs.len() > 1 && anchor != Some(0) && (total(&system, &msgs) > budget - allowance || (!dropped.is_empty() && msgs[0]["role"] == "assistant")) {
        let m = msgs.remove(0);
        anchor = anchor.map(|a| a - 1);
        if let Some(t) = text_of(&m) { dropped.push(format!("{}: {}", if m["role"] == "user" { "Q" } else { "A" }, clip(&t, if m["role"] == "user" { 240 } else { 320 }))); }
    }
    if !dropped.is_empty() {
        let mut digest = dropped.join("\n");
        while est(&digest) > allowance && digest.contains('\n') { digest = digest[digest.find('\n').unwrap() + 1..].to_string(); }
        system.push_str(&format!("\n\nEARLIER IN THIS CONVERSATION (condensed; the newest turns follow in full):\n{digest}"));
        notify(format!("The conversation was longer than the window: {} older messages condensed.", dropped.len()));
    }
    // 2. still too big: the biggest text that may be condensed is read in parts, then the next, until the prompt fits
    let after = extra.get("_after").and_then(Value::as_str).unwrap_or("");
    // (SM-23) the rules at the head of a system prompt are never condensed, only the material after them
    let keep = extra.get("_rules_len").and_then(Value::as_u64).map(|n| n as usize).filter(|n| system.is_char_boundary(*n)).unwrap_or(0);
    let mut done: Vec<Part> = vec![];
    for _ in 0..4 {
        let over = total(&system, &msgs) - budget;
        if over <= 0 || msgs.is_empty() { break; }
        let turn = anchor.unwrap_or(msgs.len() - 1);
        let text = text_of(&msgs[turn]).map(Cow::into_owned).unwrap_or_default();
        let material = split_material(&text);
        let asked = material.and_then(|(_, _, rest)| split_asked(rest, after));
        let question = match &asked {
            Some(a) => a.typed.trim().to_string(),
            None => msgs.iter().rev().find(|m| m["role"] == "user").and_then(text_of).map(Cow::into_owned).unwrap_or_default(),
        };
        let mut parts: Vec<(Part, i64)> = vec![];
        parts.push((Part::System, match est(&system[keep..]) { n if keep > 0 && n < MIN_CONDENSED => 0, n => n }));
        match (&material, &asked) {
            (Some((_, m, _)), asked) => {
                parts.push((Part::Sources, est(m)));
                if let Some(a) = asked {
                    parts.push((Part::Typed, ends_and_middle(a.typed, QUESTION_ENDS).map_or(0, |(_, m, _)| est(m))));
                    parts.push((Part::Attached, est(a.attached)));
                }
            }
            (None, _) => parts.push((Part::Whole(turn), est(&text))),
        }
        // what follows the turn's message (a script's output)
        if turn + 1 < msgs.len() {
            let last = msgs.len() - 1;
            parts.push((Part::Whole(last), text_of(&msgs[last]).map(|t| est(&t)).filter(|n| *n >= MIN_CONDENSED).unwrap_or(0)));
        }
        let Some((part, size)) = parts.into_iter().filter(|(p, n)| *n > 0 && !done.contains(p)).max_by_key(|(_, n)| *n) else { break };
        done.push(part);
        let task = format!("The user asks: {}", clip(&question, 800));
        let target = |floor: i64| (size - over - 200).max(floor).max(600);
        match part {
            Part::System => {
                let condensed = condense_long(b, model, &system[keep..], &task, window, target(budget / 4), notify).await;
                system.truncate(keep);
                system.push_str(&condensed);
            }
            Part::Sources => {
                let Some((before, sources, rest)) = material else { break };
                let condensed = condense_long(b, model, sources, &task, window, target(budget / 8), notify).await;
                set_text(&mut msgs[turn], format!("{before}\n{condensed}\n{rest}"));
            }
            Part::Typed | Part::Attached => {
                let (Some((before, sources, _)), Some(a)) = (material, asked) else { break };
                let (mut typed, mut attached) = (a.typed.to_string(), a.attached.to_string());
                if part == Part::Typed {
                    let Some((head, middle, tail)) = ends_and_middle(a.typed, QUESTION_ENDS) else { continue };
                    let condensed = condense_long(b, model, middle, &format!("The message begins: {}\n…and ends: {}", clip(head, 500), clip(tail, 500)), window, target(budget / 8), notify).await;
                    typed = format!("{head}\n\n[The middle of this message was too long to send whole. Condensed:]\n{condensed}\n[End of the condensed part]\n\n{tail}");
                } else {
                    let condensed = condense_long(b, model, a.attached, &task, window, target(budget / 8), notify).await;
                    attached = format!("\n\n---\nAttached files (too long to send whole, condensed):\n\n{condensed}\n---");
                }
                set_text(&mut msgs[turn], format!("{before}\n{sources}\n{}{typed}{attached}{}", a.rules, a.after));
            }
            Part::Whole(i) => {
                let Some(text) = text_of(&msgs[i]).map(Cow::into_owned) else { break };
                // the newest message (a pasted document, a transcript): its start and end say what is wanted of it
                let start: String = text.chars().take(600).collect();
                let end: String = text.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
                let condensed = condense_long(b, model, &text, &format!("The message begins: {}\n…and ends: {}", clip(&start, 500), clip(&end, 500)), window, target(budget / 4), notify).await;
                let ending: String = text.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
                set_text(&mut msgs[i], format!("{}\n\n[The instruction is at the start and end of the original message, which was too long to send whole.]\n\n{}", clip(&ending, 400), condensed));
            }
        }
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

    /// A model server that answers every condensing request with "CONDENSED."
    async fn condenser() -> Backend {
        let router = axum::Router::new().fallback(axum::routing::any(|| async { axum::Json(json!({"choices": [{"message": {"content": "CONDENSED."}, "finish_reason": "stop"}]})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Backend { scheme: "http", host: format!("127.0.0.1:{port}"), base_path: String::new(), key: "k".into(), model: "m".into(), options: Map::new(), per_model: Map::new(), thinking_effort: String::new(), context_tokens: 8192 }
    }

    const RULES: &str = "\n\nRULES: never say the password aloud.";
    const AFTER: &str = "\n\nNow reply, after the closing line.";

    fn composed(sources: &str, question: &str) -> String {
        format!("{SOURCE_START}\nEVIDENCE:\n{sources}\n{SOURCE_END}{RULES}\n\n{QUESTION_LABEL}\n{question}{AFTER}")
    }

    async fn fit(messages: &[Value]) -> Vec<Value> {
        let b = condenser().await;
        let extra = json!({"_after": AFTER, "_chunk": true}).as_object().unwrap().clone();
        prepare_within(8_192, &b, "m", "You are the GM's helper.", messages, false, &extra, &|_| {}).await.1
    }

    fn words(n: usize, what: &str) -> String {
        format!("{what} ").repeat(n)
    }

    #[tokio::test]
    async fn the_later_requests_of_a_turn_keep_its_composed_message() {
        let turn = composed(&words(6_000, "harbour"), "Who rules the gate?");
        let sent = fit(&[json!({"role": "user", "content": words(3_000, "earlier")}), json!({"role": "assistant", "content": words(3_000, "reply")}), json!({"role": "user", "content": turn}),
            json!({"role": "assistant", "content": "my notes"}), json!({"role": "user", "content": "Review the notes."})]).await;
        assert_eq!(sent.len(), 3, "the older turns went, the turn's message did not: {sent:?}");
        let text = sent[0]["content"].as_str().unwrap();
        assert!(text.contains("CONDENSED.") && text.len() < 8_000, "{}", text.len());
        assert!(text.contains(RULES) && text.ends_with(&format!("Who rules the gate?{AFTER}")), "{text}");
        assert_eq!(sent[2]["content"], "Review the notes.");
    }

    #[tokio::test]
    async fn a_long_paste_or_attachment_is_condensed_and_the_rules_are_not() {
        // typed (pasted) into the question
        let question = format!("START OF THE QUESTION {}END OF THE QUESTION?", words(8_000, "paste"));
        let sent = fit(&[json!({"role": "user", "content": composed("[S1] a short fact", &question)})]).await;
        let text = sent[0]["content"].as_str().unwrap();
        assert!(text.len() < 8_000 && text.contains("[S1] a short fact") && text.contains(RULES), "{}", text.len());
        assert!(text.contains("START OF THE QUESTION") && text.ends_with(&format!("END OF THE QUESTION?{AFTER}")) && text.contains("CONDENSED."), "{text}");
        // attached to it
        let question = format!("What does the file say?\n\n---\nAttached file: log.txt\n\n{}\n---", words(8_000, "line"));
        let sent = fit(&[json!({"role": "user", "content": composed("[S1] a short fact", &question)})]).await;
        let text = sent[0]["content"].as_str().unwrap();
        assert!(text.len() < 4_000 && text.contains("What does the file say?") && text.contains("CONDENSED.") && text.ends_with(AFTER) && text.contains(RULES), "{text}");
    }

    #[tokio::test]
    async fn a_message_with_a_picture_is_measured_and_keeps_the_picture() {
        let picture = json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,AA=="}});
        let turn = composed(&words(6_000, "harbour"), "What is on the map?");
        let sent = fit(&[json!({"role": "user", "content": [{"type": "text", "text": turn}, picture.clone()]})]).await;
        let parts = sent[0]["content"].as_array().unwrap();
        assert_eq!((parts.len(), &parts[1]), (2, &picture));
        let text = parts[0]["text"].as_str().unwrap();
        assert!(text.contains("CONDENSED.") && text.contains(RULES) && text.len() < 8_000, "{}", text.len());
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
