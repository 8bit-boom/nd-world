//! (LM-13) Evidence by time for large models. Alone in its file: the speed meter is one for the whole process.
mod common;
mod prompt_rig;
use prompt_rig::*;
use serde_json::json;

#[tokio::test]
async fn a_slow_model_reads_less_and_the_deep_read_does_not() {
    // 2000 tokens in 20 s: 100 a second, so 20 seconds read less than the floor of 8,000
    let slow = json!({"cache_n": 0, "prompt_n": 2000, "prompt_ms": 20000.0, "predicted_n": 100, "predicted_ms": 10000.0});
    let r = rig("prompt_time", 131_072, Some(slow)).await;
    let ask = || json!({"light": "off", "tier": "high", "think": "high", "window": 131_072, "native": true});
    let mut first = 0;
    for i in 0..3 {
        let (sent, _) = r.turn(ask()).await;
        if i == 0 {
            first = material(&sent[0]).len() / 4;
        }
    }
    assert!(first > 20_000, "nothing measured yet: {first}");
    let (sent, _) = r.turn(ask()).await;
    let timed = material(&sent[0]).len() / 4;
    assert!(timed <= 8_200 && timed > 4_000, "{timed}");
    let mut deep = ask();
    deep["deep"] = json!(true);
    let (sent, _) = r.turn(deep).await;
    let answer = sent.last().unwrap();
    assert!(material(answer).len() / 4 > 20_000, "{}", material(answer).len() / 4);
}
