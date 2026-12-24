//! (LM-09, SM-14, SM-15) The order and size of a chat prompt: source material with entity ids and the rules in the last message, and a cap on the evidence of
//! small and compact models. Every rig here reports the same window (it is one value for the whole process).
mod common;
mod prompt_rig;
use prompt_rig::*;
use serde_json::json;

#[tokio::test]
async fn passages_carry_ids_and_the_rules_come_after_them() {
    let r = rig("prompt_order", 131_072, None).await;
    let (sent, turn) = r.turn(json!({"light": "on", "create": true})).await;
    let system = sent[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains(HIDDEN) && !system.contains("[S1]") && !system.contains("EVIDENCE for"), "{system}");
    let last = last_message(&sent[0]);
    assert!(last.contains("[S1] Harbour Company ") && last.contains(" (organization, id 9"), "{last}");
    let at = |s: &str| last.find(s).unwrap_or_else(|| panic!("no {s:?} in {last}"));
    assert!(at(SOURCE_END) < at("MAKING ENTITIES") && at("MAKING ENTITIES") < at("THE GM'S MESSAGE:") && at("THE GM'S MESSAGE:") < at("Now write the entry as plain Markdown"), "{last}");
    assert!(last.ends_with("(else the language of that message)."), "one closing line ends the prompt: {last}");
    // the brief of a small model: the chosen kind, few names (SM-15)
    let brief = &last[at("CREATION BRIEF")..at("THE GM'S MESSAGE:")];
    assert!(brief.matches("Harbour Company").count() <= 16, "{brief}");
    // nothing new is sent to the model server
    assert!(sent[0]["messages"].as_array().unwrap().iter().all(|m| m.as_object().unwrap().keys().all(|k| k == "role" || k == "content")), "{:?}", sent[0]["messages"]);
    assert!(turn["message"]["citations"].as_array().unwrap().len() > 1);
}

#[tokio::test]
async fn an_attached_text_stays_before_the_closing_line() {
    let r = rig("prompt_attach", 131_072, None).await;
    let att = json!([{"kind": "document", "url": "/uploads/note.txt", "name": "note.txt", "text": "The toll is two coins."}]);
    let (sent, _) = r.turn(json!({"attachments": att})).await;
    let last = last_message(&sent[0]);
    let at = |s: &str| last.find(s).unwrap_or_else(|| panic!("no {s:?} in {last}"));
    assert!(at("THE GM'S MESSAGE:") < at("The toll is two coins.") && at("The toll is two coins.") < at("Now reply to the GM's message"), "{last}");
}

#[tokio::test]
async fn small_and_compact_models_read_a_capped_amount_and_say_how_much_was_left() {
    let r = rig("prompt_caps", 131_072, None).await;
    for (light, tier, cap) in [("on", "off", 4_000), ("on", "high", 6_000), ("compact", "low", 12_000), ("compact", "medium", 20_000)] {
        let (sent, turn) = r.turn(json!({"light": light, "tier": tier, "window": 131_072, "native": true, "think": tier})).await;
        let tokens = material(&sent[0]).len() / 4;
        assert!(tokens <= cap + 200 && tokens > cap / 2, "{light} {tier}: {tokens} tokens, cap {cap}");
        // and the answer's details say how many matching passages were left out
        let details = turn["message"]["model_tier"].as_str().unwrap_or("");
        assert!(details.contains(&format!("read {} of 80 passages", passages(&sent[0]))), "{light} {tier}: {details}");
    }
    let (large, _) = r.turn(json!({"light": "off", "tier": "high", "window": 131_072, "native": true, "think": "high"})).await;
    assert!(material(&large[0]).len() / 4 > 20_000, "a large model reads its share: {}", material(&large[0]).len() / 4);
}
