//! The Workbench's Think levels, done in our own pipeline so they change the result whatever the model: a model that cannot think natively (or whose
//! reply is forced into JSON, where it cannot) still gets the deeper work.
//!
//! * `off`    one pass, as asked.
//! * `low`    one pass, told to work through the task in the open first (`<think>` block / the `reasoning` field).
//! * `medium` a thinking pass first (working notes from the evidence: facts, gaps, risks, a plan), then the answer with those notes in front of it.
//! * `high`   the thinking pass, a review of those notes against the evidence, then the answer.
//!
//! Every pass also asks the model for its native reasoning effort (models without it ignore that).

use serde_json::{json, Map, Value};

use super::Think;
use crate::ai::{generate_chat_format, Backend};

const THINKING_PHASE: &str = "\n\nYou are in the THINKING phase: do not answer yet. Write your working notes for yourself, in short numbered points: (1) what exactly the request needs; (2) the relevant facts the evidence gives, with their [labels]; (3) what the evidence does NOT cover (unknowns, gaps); (4) contradictions, traps or things that must stay GM-only; (5) a plan for the answer (its parts, in order). Be specific. Do not write the answer itself.";
const REVIEW_PHASE: &str = "Review the working notes above against the evidence once more: correct anything the evidence does not support, add facts or risks you missed, and tighten the plan. Reply with the corrected working notes only.";

fn failed(t: &str) -> bool {
    t.starts_with("[AI ") || t.starts_with("[empty response")
}

/// The working notes for a request (medium: one pass; high: and a review of them). Empty when the level has none or the model failed to give any.
pub(crate) async fn working_notes(b: &Backend, model: &str, system: &str, messages: &[Value], think: &Think) -> String {
    if !matches!(think.name(), "medium" | "high") {
        return String::new();
    }
    let extra = think.extra(b);
    let sys = format!("{system}{THINKING_PHASE}");
    let notes = generate_chat_format(b, model, &sys, messages, think.on, &extra, None).await;
    if failed(&notes) || notes.trim().is_empty() {
        return String::new();
    }
    if think.name() != "high" {
        return notes.trim().to_string();
    }
    let mut again: Vec<Value> = messages.to_vec();
    again.push(json!({"role": "assistant", "content": notes.trim()}));
    again.push(json!({"role": "user", "content": REVIEW_PHASE}));
    let reviewed = generate_chat_format(b, model, &sys, &again, think.on, &extra, None).await;
    if failed(&reviewed) || reviewed.trim().is_empty() { notes.trim().to_string() } else { reviewed.trim().to_string() }
}

/// The system prompt with the working notes put in front of the answer.
pub(crate) fn with_notes(system: &str, notes: &str) -> String {
    if notes.is_empty() {
        return system.to_string();
    }
    format!("{system}\n\nYOUR WORKING NOTES (your own analysis of this request; use what is sound and drop anything the evidence does not support):\n{notes}")
}

/// One model call at a Think level: the thinking passes (if the level has them), then the answer, in `format` when one is given.
pub(crate) async fn deliberate(b: &Backend, model: &str, system: &str, messages: &[Value], think: &Think, format: Option<&Value>) -> String {
    let notes = working_notes(b, model, system, messages, think).await;
    let sys = format!("{}{}", with_notes(system, &notes), think.method());
    let extra: Map<String, Value> = think.extra(b);
    generate_chat_format(b, model, &sys, messages, think.on, &extra, format).await
}

/// `deliberate` for an extract / scan pass: a low temperature unless the user set one in the Workbench's Sampling
pub(crate) async fn deliberate_low(b: &Backend, model: &str, system: &str, messages: &[Value], think: &Think, format: Option<&Value>) -> String {
    let notes = working_notes(b, model, system, messages, think).await;
    let sys = format!("{}{}", with_notes(system, &notes), think.method());
    generate_chat_format(b, model, &sys, messages, think.on, &think.extra_low(b), format).await
}
