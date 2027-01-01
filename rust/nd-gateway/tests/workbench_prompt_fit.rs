//! (LM-09, SM-23) A prompt too long for Studio's window loses source material, not rules. Alone in its file: the window is one value for the whole process.
mod common;
mod prompt_rig;
use prompt_rig::*;
use serde_json::json;

const CONTRACT_END: &str = "Now write the ```nd-text blocks";

#[tokio::test]
async fn a_prompt_too_long_for_the_window_loses_passages_and_keeps_the_rules() {
    // the page believes in a big window, Studio runs a small one: the server has to make the prompt fit
    let r = rig("prompt_fit", 8_192, None).await;
    let ask = json!({"light": "off", "tier": "high", "window": 65_536, "think": "high", "native": true, "paste_ready": true});
    // what the turn sends when everything fits, to compare the rules word for word
    let condensing = |b: &serde_json::Value| b["messages"][0]["content"].as_str().unwrap_or("").contains("You condense ONE PART");
    let (sent, turn) = r.turn(ask.clone()).await;
    assert!(!sent.iter().any(condensing), "the weakest passages are dropped before the model is asked anything: {sent:?}");
    assert_eq!(sent.len(), 1);
    let answer = &sent[0];
    let last = last_message(answer);
    let kept = passages(answer);
    assert!(kept >= 1 && kept < 8 && last.len() < 30_000, "{kept} passages, {} characters", last.len());
    assert!(turn["message"]["model_tier"].as_str().unwrap_or("").contains("left out to fit the model's window"), "{}", turn["message"]);
    assert!(answer["messages"][0]["content"].as_str().unwrap().contains(HIDDEN));
    assert!(last.contains("PASTE-READY ENTITY TEXT") && last.contains("THE GM'S MESSAGE:\nWho rules the north gate?") && last.contains(CONTRACT_END), "{last}");
    // the same contract as in a turn that has all the room in the world
    let contract = |b: &serde_json::Value| { let c = last_message(b); c[c.find(SOURCE_END).unwrap()..].to_string() };
    let short = contract(answer);

    // rules that alone are over the budget: they still go whole, and only sources are condensed
    let rules: String = (0..600).map(|i| format!("Rule {} of the house: {} is never said aloud. ", ["one", "two", "three"][i % 3], ["the name", "the gate", "the price", "the debt", "the oath", "the key", "the map"][i % 7])).collect();
    let mut long = ask.clone();
    long["system_template"] = json!(format!("{rules}\n\nEVIDENCE for the latest question:\n{{{{EVIDENCE}}}}"));
    let (sent, _) = r.turn(long).await;
    let answer = sent.iter().rev().find(|b| !condensing(b)).unwrap();
    assert!(answer["messages"][0]["content"].as_str().unwrap().starts_with(rules.trim_end()), "the rules were cut or condensed");
    assert!(!sent.iter().filter(|b| condensing(b)).any(|b| b.to_string().contains("is never said aloud")), "the rules were given away to be condensed");
    assert!(material(answer).contains("The Iron Guild holds the gate."), "{}", material(answer));
    assert_eq!(contract(answer), short);

    // a pasted text far over the window is condensed in its middle; its two ends, the rules and the closing line go as written
    let paste = format!("PLEASE LOOK AT THIS {} AND SAY WHO RULES THE GATE", "the caravan paid again and left. ".repeat(1_500));
    let mut pasted = ask.clone();
    pasted["text"] = json!(paste);
    let (sent, _) = r.turn(pasted).await;
    let answer = sent.iter().rev().find(|b| !condensing(b)).unwrap();
    let last = last_message(answer);
    assert!(sent.iter().any(condensing) && last.len() < 20_000, "{}", last.len());
    assert!(last.contains("PLEASE LOOK AT THIS") && last.contains("AND SAY WHO RULES THE GATE") && last.contains("PASTE-READY ENTITY TEXT"), "{last}");
    assert!(last.ends_with("Write in English.") && last.contains(CONTRACT_END), "{last}");

    // (Pass 4) making an entry with a small model: the list of entries to connect to stays short and everything still fits
    let mut making = ask.clone();
    making["light"] = json!("on");
    making["create"] = json!(true);
    making["text"] = json!("Make a guard of the Iron Guild");
    let (sent, _) = r.turn(making).await;
    let last = last_message(sent.iter().rev().find(|b| !condensing(b)).unwrap());
    let at = last.find("ENTRIES OF THE WORLD").expect("the list of entries");
    let listed = last[at..].lines().skip(1).take_while(|l| l.starts_with("- ")).count();
    assert!((1..=8).contains(&listed) && last.len() < 30_000, "{listed} listed, {} characters", last.len());
}
