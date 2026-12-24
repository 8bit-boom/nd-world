//! (LM-09) A prompt too long for Studio's window loses source material, not rules. Alone in its file: the window is one value for the whole process.
mod common;
mod prompt_rig;
use prompt_rig::*;
use serde_json::json;

#[tokio::test]
async fn a_prompt_too_long_for_the_window_condenses_the_sources_and_keeps_the_rules() {
    // the page believes in a big window, Studio runs a small one: the server has to make the prompt fit
    let r = rig("prompt_fit", 8_192, None).await;
    let (sent, _) = r.turn(json!({"light": "off", "tier": "high", "window": 65_536, "think": "high", "native": true, "paste_ready": true})).await;
    assert!(sent.iter().any(|b| b["messages"][0]["content"].as_str().unwrap_or("").contains("You condense ONE PART")), "nothing was condensed");
    let answer = sent.last().unwrap();
    let last = last_message(answer);
    assert!(last.contains("PASTE-READY ENTITY TEXT") && last.contains("THE GM'S MESSAGE:\nWho rules the north gate?") && last.contains("Now write the ```nd-text blocks"), "{last}");
    assert!(answer["messages"][0]["content"].as_str().unwrap().contains(HIDDEN));
    assert!(material(answer).contains("The Iron Guild holds the gate.") && last.len() < 20_000, "{}", last.len());
}
