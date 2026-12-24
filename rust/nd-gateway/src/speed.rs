//! (LM-08) What each model call cost: the prompt tokens read and reused, the answer tokens and both speeds, from llama.cpp's `timings` and the OpenAI
//! `usage` object. A running average per model is kept in memory for the time estimates (world_workbench/tune.rs). A server that sends neither shows
//! nothing and changes nothing.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// A speed is used by the estimates only after this many measured calls
pub(crate) const MIN_SAMPLES: u32 = 3;
/// The average follows the newest calls: after this many, each one weighs 1 / this
const WINDOW: u32 = 10;
/// Calls smaller than this say little about the speed (the first tokens dominate the time)
const MIN_PROMPT_SAMPLE: i64 = 128;
const MIN_ANSWER_SAMPLE: i64 = 16;

/// One call, or several added together. Every field is absent when the server did not say.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct CallSpeed {
    /// the whole prompt, the reused part included
    pub prompt_tokens: Option<i64>,
    /// prompt tokens taken from the server's cache instead of read again
    pub reused_tokens: Option<i64>,
    pub prompt_ms: Option<f64>,
    /// the tokens that `prompt_ms` was spent on (llama.cpp's `prompt_n`)
    pub read_tokens: Option<i64>,
    pub answer_tokens: Option<i64>,
    pub answer_ms: Option<f64>,
    pub calls: u32,
}

impl CallSpeed {
    /// `timings` and `usage` of one answer, or of one stream event; None when there is neither
    pub(crate) fn from_response(v: &Value) -> Option<CallSpeed> {
        let int = |o: &Value, k: &str| o.get(k).and_then(Value::as_i64).filter(|n| *n >= 0);
        let num = |o: &Value, k: &str| o.get(k).and_then(Value::as_f64).filter(|n| n.is_finite() && *n > 0.0);
        let mut s = CallSpeed { calls: 1, ..Default::default() };
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            s.prompt_tokens = int(u, "prompt_tokens");
            s.answer_tokens = int(u, "completion_tokens");
            s.reused_tokens = u.get("prompt_tokens_details").and_then(|d| int(d, "cached_tokens"));
        }
        if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
            s.read_tokens = int(t, "prompt_n");
            if let Some(c) = int(t, "cache_n") {
                s.reused_tokens = Some(c);
                s.prompt_tokens = s.prompt_tokens.or_else(|| s.read_tokens.map(|n| n + c));
            }
            s.answer_tokens = s.answer_tokens.or_else(|| int(t, "predicted_n"));
            s.prompt_ms = num(t, "prompt_ms").or_else(|| Some(s.read_tokens? as f64 * 1000.0 / num(t, "prompt_per_second")?));
            s.answer_ms = num(t, "predicted_ms").or_else(|| Some(s.answer_tokens? as f64 * 1000.0 / num(t, "predicted_per_second")?));
        }
        let empty = CallSpeed { calls: 1, ..Default::default() };
        (s != empty).then_some(s)
    }

    /// The same call seen in two stream events (`timings` on the last choice, `usage` on its own): what either one said
    pub(crate) fn merge(&mut self, other: CallSpeed) {
        self.prompt_tokens = other.prompt_tokens.or(self.prompt_tokens);
        self.reused_tokens = other.reused_tokens.or(self.reused_tokens);
        self.prompt_ms = other.prompt_ms.or(self.prompt_ms);
        self.read_tokens = other.read_tokens.or(self.read_tokens);
        self.answer_tokens = other.answer_tokens.or(self.answer_tokens);
        self.answer_ms = other.answer_ms.or(self.answer_ms);
    }

    /// Another call of the same turn added to this total
    pub(crate) fn add(&mut self, other: &CallSpeed) {
        fn sum<T: std::ops::Add<Output = T> + Copy>(a: Option<T>, b: Option<T>) -> Option<T> {
            match (a, b) { (Some(a), Some(b)) => Some(a + b), (a, b) => a.or(b) }
        }
        self.prompt_tokens = sum(self.prompt_tokens, other.prompt_tokens);
        self.reused_tokens = sum(self.reused_tokens, other.reused_tokens);
        self.prompt_ms = sum(self.prompt_ms, other.prompt_ms);
        self.read_tokens = sum(self.read_tokens, other.read_tokens);
        self.answer_tokens = sum(self.answer_tokens, other.answer_tokens);
        self.answer_ms = sum(self.answer_ms, other.answer_ms);
        self.calls += other.calls;
    }

    /// Tokens read per second (the reused ones are not counted: they took no time)
    fn prompt_speed(&self) -> Option<f64> {
        let read = self.read_tokens.filter(|n| *n >= MIN_PROMPT_SAMPLE)?;
        Some(read as f64 * 1000.0 / self.prompt_ms?)
    }

    fn answer_speed(&self) -> Option<f64> {
        let n = self.answer_tokens.filter(|n| *n >= MIN_ANSWER_SAMPLE)?;
        Some(n as f64 * 1000.0 / self.answer_ms?)
    }

    /// "read 13.4k tokens (0 reused) in 12 s, wrote 640 at 41/s"; only the parts the server told, "" for none
    pub(crate) fn line(&self) -> String {
        let count = |n: i64| if n >= 1000 { format!("{}k", (n as f64 / 100.0).round() / 10.0) } else { n.to_string() };
        let mut parts: Vec<String> = Vec::new();
        if let Some(n) = self.prompt_tokens {
            let mut s = format!("read {} tokens", count(n));
            if let Some(r) = self.reused_tokens {
                s.push_str(&format!(" ({} reused)", count(r)));
            }
            if let Some(ms) = self.prompt_ms {
                let secs = ms / 1000.0;
                s.push_str(&if secs < 10.0 { format!(" in {secs:.1} s") } else { format!(" in {secs:.0} s") });
            }
            parts.push(s);
        }
        if let Some(n) = self.answer_tokens {
            let mut s = format!("wrote {}", count(n));
            if let Some(ms) = self.answer_ms.filter(|_| n > 0) {
                let rate = n as f64 * 1000.0 / ms;
                s.push_str(&if rate < 10.0 { format!(" at {rate:.1}/s") } else { format!(" at {rate:.0}/s") });
            }
            parts.push(s);
        }
        if !parts.is_empty() && self.calls > 1 {
            parts.push(format!("{} requests", self.calls));
        }
        parts.join(", ")
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Mean {
    value: f64,
    samples: u32,
}

impl Mean {
    fn push(&mut self, v: f64) {
        self.samples = self.samples.saturating_add(1);
        self.value += (v - self.value) / self.samples.min(WINDOW) as f64;
    }
    fn get(&self) -> Option<f64> {
        (self.samples >= MIN_SAMPLES).then_some(self.value)
    }
}

/// The averages per model, and which model answered last (Studio has one slot: that is the loaded one)
#[derive(Debug, Default)]
pub(crate) struct Meter {
    models: HashMap<String, (Mean, Mean)>,
    last: String,
}

impl Meter {
    pub(crate) fn record(&mut self, model: &str, s: &CallSpeed) {
        let (p, a) = (s.prompt_speed(), s.answer_speed());
        if p.is_none() && a.is_none() {
            return;
        }
        let e = self.models.entry(model.to_string()).or_default();
        if let Some(v) = p {
            e.0.push(v);
        }
        if let Some(v) = a {
            e.1.push(v);
        }
        self.last = model.to_string();
    }
    /// (prompt, answer) tokens per second of a model; each None until MIN_SAMPLES calls were measured
    pub(crate) fn speeds(&self, model: &str) -> (Option<f64>, Option<f64>) {
        self.models.get(model).map_or((None, None), |e| (e.0.get(), e.1.get()))
    }
    pub(crate) fn current_answer_speed(&self) -> Option<f64> {
        self.speeds(&self.last).1
    }
}

fn meter() -> &'static Mutex<Meter> {
    static M: OnceLock<Mutex<Meter>> = OnceLock::new();
    M.get_or_init(Default::default)
}

pub(crate) fn record(model: &str, s: &CallSpeed) {
    if let Ok(mut m) = meter().lock() {
        m.record(model, s);
    }
}

/// (LM-13) The measured prompt speed of the model that answered last, once there are enough samples
pub(crate) fn current_prompt_speed() -> Option<f64> {
    meter().lock().ok().and_then(|m| m.speeds(&m.last).0)
}

/// (prompt, answer) tokens per second of a model, once measured
pub(crate) fn speeds(model: &str) -> (Option<f64>, Option<f64>) {
    meter().lock().map(|m| m.speeds(model)).unwrap_or((None, None))
}

/// The measured answer speed of the model that answered last, once there are enough samples
pub(crate) fn current_answer_speed() -> Option<f64> {
    meter().lock().ok().and_then(|m| m.current_answer_speed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn llama(read: i64, cached: i64, wrote: i64, tps: f64) -> Value {
        json!({"timings": {"cache_n": cached, "prompt_n": read, "prompt_ms": 12000.0, "predicted_n": wrote, "predicted_per_second": tps}})
    }

    #[test]
    fn the_line_says_what_the_server_told_and_nothing_else() {
        let s = CallSpeed::from_response(&llama(13400, 0, 640, 41.0)).unwrap();
        assert_eq!(s.line(), "read 13.4k tokens (0 reused) in 12 s, wrote 640 at 41/s");
        let usage = CallSpeed::from_response(&json!({"usage": {"prompt_tokens": 500, "completion_tokens": 7, "prompt_tokens_details": {"cached_tokens": 100}}})).unwrap();
        assert_eq!(usage.line(), "read 500 tokens (100 reused), wrote 7");
        assert_eq!(CallSpeed::from_response(&json!({"usage": {"prompt_tokens": 500}})).unwrap().line(), "read 500 tokens");
        for none in [json!({}), json!({"usage": null}), json!({"timings": {}}), json!({"usage": {}})] {
            assert_eq!(CallSpeed::from_response(&none), None, "{none}");
        }
    }

    #[test]
    fn two_events_are_one_call_and_calls_add_up() {
        let mut s = CallSpeed::from_response(&llama(1000, 3000, 100, 10.0)).unwrap();
        s.merge(CallSpeed::from_response(&json!({"usage": {"prompt_tokens": 4000, "completion_tokens": 100}})).unwrap());
        assert_eq!(s.line(), "read 4k tokens (3k reused) in 12 s, wrote 100 at 10/s");
        let again = s.clone();
        s.add(&again);
        assert_eq!(s.line(), "read 8k tokens (6k reused) in 24 s, wrote 200 at 10/s, 2 requests");
    }

    #[test]
    fn an_average_counts_after_three_calls_and_ignores_tiny_ones() {
        let mut m = Meter::default();
        for tps in [20.0, 30.0] {
            m.record("a", &CallSpeed::from_response(&llama(1200, 0, 100, tps)).unwrap());
        }
        m.record("a", &CallSpeed::from_response(&llama(5, 0, 2, 999.0)).unwrap());
        assert_eq!(m.speeds("a"), (None, None));
        m.record("a", &CallSpeed::from_response(&llama(1200, 0, 100, 40.0)).unwrap());
        assert_eq!(m.speeds("a"), (Some(100.0), Some(30.0)));
        assert_eq!(m.current_answer_speed(), Some(30.0));
        assert_eq!(m.speeds("b"), (None, None));
    }
}
