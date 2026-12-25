//! The Workbench's Think levels, done in our own pipeline so they change the result whatever the model: a model that cannot think natively (or whose
//! reply is forced into JSON, where it cannot) still gets the deeper work.
//!
//! * `off`    one pass, as asked.
//! * `low`    one pass, told to work through the task in the open first (`<think>` block / the `reasoning` field).
//! * `medium` a thinking pass first (working notes from the evidence: facts, gaps, risks, a plan), then the answer with those notes in front of it.
//! * `high`   the thinking pass, a review of those notes against the evidence, then the answer.
//!
//! (LM-05) A model that thinks by itself does all of that inside ONE request, so it gets no written passes unless "Extra thinking passes" is ticked.
//! A model that cannot keeps them; a Small one (SM-08) gets a single notes pass, with the thinking switch off.
//!
//! Every pass also asks the model for its native reasoning effort (models without it ignore that).

use serde_json::{json, Map, Value};

use super::light::Tier;
use super::Think;
use crate::ai::{generate_chat_format, with_tail, Backend};

const THINKING_PHASE: &str = "You are in the THINKING phase: do not answer yet. Write your working notes for yourself, in short numbered points: (1) what exactly the request needs; (2) the relevant facts the evidence gives, with their [labels]; (3) what the evidence does NOT cover (unknowns, gaps); (4) contradictions, traps or things that must stay GM-only; (5) a plan for the answer (its parts, in order). Be specific. Do not write the answer itself.";
const REVIEW_PHASE: &str = "Review the working notes above against the evidence once more: correct anything the evidence does not support, add facts or risks you missed, and tighten the plan. Reply with the corrected working notes only.";

fn failed(t: &str) -> bool {
    t.starts_with("[AI ") || t.starts_with("[empty response")
}

/// (LM-05, SM-08) The written passes before an answer: how many (0, 1 notes, 2 notes and their review) and whether they think.
/// `level` is the tier of extra work (off / low / medium / high), `native`: the model thinks by itself, `on`: thinking is asked for.
pub(crate) fn notes_plan(level: &str, native: bool, on: bool, extra_passes: bool, tier: Tier) -> (u8, bool) {
    let full = match level { "medium" => 1, "high" => 2, _ => return (0, on) };
    if extra_passes { (full, on) }
    else if native && on { (0, on) }
    else if !native && tier == Tier::Small { (1, false) }
    else { (full, on) }
}

/// The request options of a job's model call, with the model's tier, so the room for the thought is the tier's
fn options(b: &Backend, model: &str, think: &Think) -> (Map<String, Value>, Tier) {
    let tier = super::light::caps_for(b, model, Some(&think.light), crate::long_io::known_window()).tier;
    let mut extra = think.extra(b);
    extra.insert("_tier".into(), json!(tier.name()));
    (extra, tier)
}

/// The working notes for a request (`notes_plan`). Empty when there are none to write or the model failed to give any.
pub(crate) async fn working_notes(b: &Backend, model: &str, system: &str, messages: &[Value], think: &Think) -> String {
    let (extra, tier) = options(b, model, think);
    let (passes, on) = notes_plan(think.name(), super::native_thinking(b, model), think.on, think.extra_passes, tier);
    if passes == 0 {
        return String::new();
    }
    // (LM-10) the passes keep the system message and the history, so the model server reads only what is new: what a pass asks goes on the last message
    let asked = with_tail(messages, THINKING_PHASE);
    let notes = generate_chat_format(b, model, system, &asked, on, &extra, None).await;
    if failed(&notes) || notes.trim().is_empty() {
        return String::new();
    }
    if passes < 2 {
        return notes.trim().to_string();
    }
    let mut again: Vec<Value> = asked;
    again.push(json!({"role": "assistant", "content": notes.trim()}));
    again.push(json!({"role": "user", "content": REVIEW_PHASE}));
    let reviewed = generate_chat_format(b, model, system, &again, on, &extra, None).await;
    if failed(&reviewed) || reviewed.trim().is_empty() { notes.trim().to_string() } else { reviewed.trim().to_string() }
}

/// One short schema-bound step with no thinking (a list to remember, a check); a server that refuses the schema is asked without it
pub(crate) async fn structured(b: &Backend, model: &str, system: &str, user: &str, schema: &Value, room: i64) -> String {
    let mut extra = Map::new();
    extra.insert("temperature".into(), json!(0.1));
    extra.insert("num_predict".into(), json!(room));
    extra.insert("_task".into(), json!("structured"));
    let messages = [json!({"role": "user", "content": user})];
    let reply = generate_chat_format(b, model, system, &messages, false, &extra, Some(schema)).await;
    if super::agent_kit::refused(&reply) {
        return generate_chat_format(b, model, system, &messages, false, &extra, None).await;
    }
    reply
}

/// The messages with the working notes on the last one, in front of the answer.
pub(crate) fn with_notes(messages: &[Value], notes: &str) -> Vec<Value> {
    if notes.is_empty() {
        return messages.to_vec();
    }
    with_tail(messages, &format!("YOUR WORKING NOTES (your own analysis of this request; use what is sound and drop anything the evidence does not support):\n{notes}"))
}

/// One model call at a Think level: the thinking passes (if the level has them), then the answer, in `format` when one is given. Returns (answer, reasoning).
pub(crate) async fn deliberate(b: &Backend, model: &str, system: &str, messages: &[Value], think: &Think, format: Option<&Value>) -> (String, String) {
    let notes = working_notes(b, model, system, messages, think).await;
    let sys = format!("{system}{}", think.method());
    let (extra, _) = options(b, model, think);
    // the answer, and the reasoning the server sent apart from it
    crate::ai::generate_chat_reasoned(b, model, &sys, &with_notes(messages, &notes), think.on, &extra, format).await
}

/// `deliberate` for an extract / scan pass: a low temperature unless the user set one in the Workbench's Sampling
pub(crate) async fn deliberate_low(b: &Backend, model: &str, system: &str, messages: &[Value], think: &Think, format: Option<&Value>) -> String {
    let notes = working_notes(b, model, system, messages, think).await;
    let sys = format!("{system}{}", think.method());
    let (mut extra, _) = options(b, model, think);
    extra.entry("temperature").or_insert(json!(0.2));
    generate_chat_format(b, model, &sys, &with_notes(messages, &notes), think.on, &extra, format).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_per_level_tier_and_kind_of_model() {
        use Tier::{Compact, Large, Small};
        for tier in [Small, Compact, Large] {
            for level in ["off", "low"] {
                assert_eq!(notes_plan(level, false, true, true, tier).0, 0, "{level}");
            }
            for level in ["medium", "high"] {
                // a model that thinks by itself: one request, in every tier; the tick wins
                assert_eq!(notes_plan(level, true, true, false, tier).0, 0, "{level} {tier:?}");
                assert_eq!(notes_plan(level, true, true, true, tier), (if level == "high" { 2 } else { 1 }, true), "{level} {tier:?}");
            }
        }
        assert_eq!((notes_plan("medium", false, true, false, Compact), notes_plan("high", false, true, false, Large)), ((1, true), (2, true)));
        assert_eq!((notes_plan("medium", false, true, false, Small), notes_plan("high", false, true, false, Small)), ((1, false), (1, false)));
        assert_eq!(notes_plan("high", false, true, true, Small), (2, true));
    }
}
