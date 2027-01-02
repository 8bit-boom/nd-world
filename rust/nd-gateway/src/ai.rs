//! The Chronicler (`POST /api/chronicler/ask`), `POST /api/ai/stream` and NPC talk answered by the gateway: the same system prompt (facts, the
//! entities the question finds with their excerpts and notes, the GM's AI instructions), the same request to an Unsloth Studio
//! backend (OpenAI dialect, app/llm_client.py) and the same SSE stream back, with Python's error texts, keep-alives and `<think>` split.
//! Answered only on the Unsloth backend over plain http (the legacy Ollama backend stays Python's). The Chronicler's 30 s answer cache
//! and a player's 3 s cooldown are kept here, as Python keeps them in its process. docs/RUST_AI.md lists what each route leaves to Python.

use axum::body::Body;
use axum::http::{header, HeaderMap, Response, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::config::Config;

pub(crate) const CHRONICLER_SYSTEM: &str = "You are the Chronicler, keeper of this campaign's history. Answer the question using ONLY the facts and entities listed below — never invent events, names, or details that aren't given to you. If the answer isn't in the provided context, say you don't know rather than guessing or making something up. Speak in a warm, slightly formal narrator's voice. Keep answers concise.";
const CACHE_TTL: Duration = Duration::from_secs(30);
const COOLDOWN: Duration = Duration::from_secs(3);
const HEARTBEAT: Duration = Duration::from_secs(12);

/// (world, user, question lowered, model, think) - the Chronicler's answer cache key
type CacheKey = (i64, i64, String, String, bool);

fn cache() -> &'static Mutex<HashMap<CacheKey, (Instant, String)>> {
    static C: OnceLock<Mutex<HashMap<CacheKey, (Instant, String)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// `_model_thinking_failures` / `_prompt_token_thinking_models`: models that refused a Thinking request in this process (and of those, the
/// ones retried with the `<|think|>` token), cleared by their next accepted Thinking request
fn thinking_state() -> &'static Mutex<(std::collections::HashSet<String>, std::collections::HashSet<String>)> {
    static S: OnceLock<Mutex<(std::collections::HashSet<String>, std::collections::HashSet<String>)>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Default::default()))
}

/// the models in `_model_thinking_failures`, sorted (the Settings page only asks whether one is in it)
pub fn thinking_failures() -> Vec<String> {
    let mut v: Vec<String> = thinking_state().lock().map(|s| s.0.iter().cloned().collect()).unwrap_or_default();
    v.sort();
    v
}

fn record_thinking(model: &str, think: bool, failed: bool, via_token: bool) {
    if !think {
        return;
    }
    if let Ok(mut s) = thinking_state().lock() {
        if failed {
            s.0.insert(model.to_string());
            if via_token {
                s.1.insert(model.to_string());
            }
        } else {
            s.0.remove(model);
            s.1.remove(model);
        }
    }
}

/// (`model_rejected_thinking`, `model_thinks_via_prompt_token`)
fn thinking_rejected(model: &str) -> (bool, bool) {
    thinking_state().lock().map(|s| (s.0.contains(model), s.1.contains(model))).unwrap_or((false, false))
}

fn cooldowns() -> &'static Mutex<HashMap<i64, Instant>> {
    static C: OnceLock<Mutex<HashMap<i64, Instant>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The LLM backend as app.ai resolves it (Settings row first, then the environment); None when it is not Unsloth over plain http
#[derive(Clone)]
pub struct Backend {
    /// "http" or "https"
    pub scheme: &'static str,
    pub host: String,
    pub base_path: String,
    pub key: String,
    pub model: String,
    /// Settings > System's generation options (instance-wide)
    pub options: Map<String, Value>,
    /// Settings' per-model overrides ({model: {"options": {...}}})
    pub per_model: Map<String, Value>,
    /// Settings' default thinking effort ("" = the model's own, else low / medium / high / off / any level the model's template knows)
    pub thinking_effort: String,
    /// `llm_context_tokens()`: Settings' context window, else LLM_CONTEXT_TOKENS (16,384)
    pub context_tokens: i64,
}

impl Backend {
    /// `scheme://host/base_path`, no trailing slash
    pub fn base_url(&self) -> String {
        format!("{}://{}{}", self.scheme, self.host, self.base_path)
    }

    /// `effective_ollama_options(model)`: the instance-wide options with the model's own layered on top
    pub(crate) fn options_for(&self, model: &str) -> Map<String, Value> {
        let mut o = self.options.clone();
        if let Some(Value::Object(m)) = self.per_model.get(model).and_then(|m| m.get("options")) {
            for (k, v) in m {
                o.insert(k.clone(), v.clone());
            }
        }
        o
    }

    /// The options a call sends, strongest first: the request's own (`extra`, which carries the Workbench project's sampling too) > the model's PROFILE
    /// (`model_profile`, unless switched off for the model) > this model's own override in Settings > the instance-wide Settings value. With no profile for the
    /// model this is the same as it always was.
    pub(crate) fn call_options(&self, model: &str, think: bool, extra: &Map<String, Value>) -> Map<String, Value> {
        let mut o = self.options_for(model);
        let on = think && effort_for(self, model, extra) != "off";
        if let Some(p) = crate::model_profile::active(&self.per_model, model) {
            for (k, v) in p.sampling_for(crate::model_profile::loaded_quant(model).as_deref(), on).to_options() {
                o.insert(k, v);
            }
        }
        for (k, v) in extra {
            o.insert(k.clone(), v.clone());
        }
        o
    }

    /// `_thinking_num_predict_override(think)`
    fn thinking_predict_if(&self, think: bool) -> Map<String, Value> {
        if think { self.thinking_predict() } else { Map::new() }
    }

    /// `_thinking_num_predict_override(True)`: the configured output cap (nothing when unset or unbounded). The room for the thought is added where the
    /// request is built (`fit_max_tokens`), so it is added once and fitted to the model, its tier and the window.
    pub(crate) fn thinking_predict(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(n) = self.options.get("num_predict").and_then(|v| v.as_i64()).filter(|n| *n > 0) {
            out.insert("num_predict".into(), json!(n));
        }
        out
    }
}

/// (LM-07) Effort by kind of work (`_task`): names, tags, summaries and JSON steps gain little from deep thought, audits and lore checks do. Chat and agent
/// runs keep the model's own default, and one conversation or run never changes its level.
pub(crate) fn task_effort(task: &str) -> Option<&'static str> {
    match task {
        "title" | "tags" | "summary" | "extract" | "repair" => Some("off"),
        "batch" | "section" => Some("low"),
        "confirm" | "conflicts" => Some("high"),
        _ => None,
    }
}

/// The level `task` runs at for `model` when the user left the level on "default" (no level of their own in Settings); None: the table does not apply.
/// "low" only for a model that has that level, "high" only for a model known to think, so no model is sent a setting it was never offered.
pub(crate) fn level_for_task(b: &Backend, model: &str, task: &str) -> Option<&'static str> {
    if !effort_for(b, model, &Map::new()).is_empty() {
        return None;
    }
    let level = task_effort(task)?;
    let has = |l: &str| {
        let (levels, from) = crate::world_workbench::model_levels_from(b, model);
        from != "default" && levels.iter().any(|x| x == l) || crate::model_profile::active(&b.per_model, model).is_some_and(|p| p.accepts_effort(l))
    };
    match level {
        "low" => has("low").then_some("low"),
        "high" => (has("high") || crate::model_profile::active(&b.per_model, model).is_some_and(|p| p.native_reasoning())).then_some("high"),
        _ => Some(level),
    }
}

/// The tier of this request: the one the caller named (`_tier`), else the automatic one for the model and the window
fn tier_of_request(b: &Backend, model: &str, extra: &Map<String, Value>) -> crate::world_workbench::light::Tier {
    let named = extra.get("_tier").and_then(Value::as_str).map(|t| match t { "small" => "on", "compact" => "compact", _ => "off" });
    crate::world_workbench::light::caps_for(b, model, named, crate::long_io::known_window()).tier
}

/// How hard this request thinks, as a budget's level word ("none": it does not think at all)
fn budget_level(b: &Backend, model: &str, think: bool, extra: &Map<String, Value>) -> &'static str {
    let level = reasoning_level(b, model, think, extra, false);
    // a template that cannot be switched off thinks however it is asked
    if level == "none" && crate::world_workbench::model_facts(model).is_some_and(|f| f.thinking_switchable == Some(false)) { "low" } else { level }
}

/// (LM-06, SM-11) `max_tokens` covers the thought AND the answer, so a request that thinks (or whose model cannot stop) gets the room for the thought on top
/// of the answer's length, never past what the window has left after the prompt. Nothing is added when nobody set a length (`max_tokens` is left out, so
/// Studio protects the answer itself), when the number is the user's own (`_user_cap`) or when the caller already counted the thought (`_roomed`).
fn fit_max_tokens(b: &Backend, model: &str, think: bool, extra: &Map<String, Value>, messages: &[Value], body: &mut Map<String, Value>) {
    if extra.contains_key("_user_cap") || extra.contains_key("_roomed") {
        return;
    }
    let Some(n) = body.get("max_tokens").and_then(Value::as_i64).filter(|n| *n > 0) else { return };
    let level = budget_level(b, model, think, extra);
    if level == "none" {
        return;
    }
    let window = match crate::long_io::known_window() { w if w > 0 => w, _ => b.context_tokens };
    let room = match std::env::var("THINKING_HEADROOM_TOKENS").ok().and_then(|v| v.trim().parse::<i64>().ok()) {
        Some(set) => set.max(0),
        None => crate::world_workbench::tune::think_budget(tier_of_request(b, model, extra), level, window),
    };
    body.insert("max_tokens".into(), json!(n.saturating_add(room).min((window - prompt_estimate(messages)).max(n))));
}

/// The estimated tokens of a message list
fn prompt_estimate(messages: &[Value]) -> i64 {
    messages.iter().map(|m| match m.get("content") {
        Some(Value::String(s)) => crate::long_io::est(s),
        Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).map(crate::long_io::est).sum(),
        _ => 0,
    } + 8).sum()
}

/// (SM-09) The budget for asking a cut thought again: twice what was sent, within what the window has left after the prompt. None when there is no more room.
/// The user's own output cap (`_user_cap`) is never raised: callers check that first.
fn raised_budget(b: &Backend, messages: &[Value], sent: i64) -> Option<i64> {
    let window = match crate::long_io::known_window() { w if w > 0 => w, _ => b.context_tokens };
    Some(sent.saturating_mul(2).min(window - prompt_estimate(messages))).filter(|n| *n > sent)
}

// ── (SM-09, SM-10) a thought with no answer ──────────────────────────────────

/// The note the page shows when a request is made again because of its thinking
pub(crate) const ONLY_THOUGHT: &str = "The model only thought; asking again without thinking";
const CUT_THOUGHT: &str = "The thought was cut by the length limit; asking again with more room";
const ANSWER_NOW: &str = "Answer now.";

/// The same messages with `text` added to the last one from the user (a second user message in a row would break some templates). (LM-10) Everything before
/// stays as it was, so the model server reuses it.
pub(crate) fn with_tail(messages: &[Value], text: &str) -> Vec<Value> {
    let mut out = messages.to_vec();
    if let Some(last) = out.iter_mut().rev().find(|m| m.get("role").and_then(Value::as_str) == Some("user")) {
        match last.get_mut("content") {
            Some(Value::String(s)) => s.push_str(&format!("\n\n{text}")),
            Some(Value::Array(parts)) => parts.push(json!({"type": "text", "text": text})),
            _ => {}
        }
    } else {
        out.push(json!({"role": "user", "content": text}));
    }
    out
}

/// "Answer now." added to the last message from the user (SM-09)
fn answer_now(messages: &[Value]) -> Vec<Value> {
    with_tail(messages, ANSWER_NOW)
}

/// (SM-10) How many characters of reasoning a Small model may write before it is stopped, by how hard it was asked to think (not calibrated;
/// AI_THINK_CAP_LOW / _MEDIUM / _HIGH change them)
fn thought_cap(level: &str) -> usize {
    let (var, default) = match level { "medium" => ("AI_THINK_CAP_MEDIUM", 16_000), "high" => ("AI_THINK_CAP_HIGH", 40_000), _ => ("AI_THINK_CAP_LOW", 6_000) };
    std::env::var(var).ok().and_then(|v| v.trim().parse::<usize>().ok()).filter(|n| *n >= 500).unwrap_or(default)
}

/// What one streamed attempt ended as
enum Attempt {
    /// done, with an answer or an error already sent
    Sent,
    /// the server refused the Thinking switch: the caller retries its own way
    Refused,
    /// only reasoning came: `why` it stopped (None: the stream just ended), the characters thought, `finish_reason`, and the `max_tokens` sent (if any)
    Thought { why: Option<&'static str>, chars: usize, finish: Option<String>, sent: Option<i64> },
}

/// A thinking-effort level as the settings and requests may spell it: lower case letters, digits, `-` and `_`, at most 24 characters ("" = none).
pub(crate) fn clean_effort(s: &str) -> String {
    let t = s.trim().to_lowercase();
    if t.is_empty() || t.chars().count() > 24 || !t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        return String::new();
    }
    if t == "default" || t == "auto" { String::new() } else { t }
}

/// How hard the model thinks for this request: the request's own choice (`_effort` in `extra`), else the model's override, else Settings' default.
pub(crate) fn effort_for(b: &Backend, model: &str, extra: &Map<String, Value>) -> String {
    // a request's own level; "default" (or junk) leaves it to the model's override and Settings
    if let Some(Value::String(e)) = extra.get("_effort") {
        let e = clean_effort(e);
        if !e.is_empty() {
            return e;
        }
    }
    if let Some(Value::String(e)) = b.per_model.get(model).and_then(|m| m.get("thinking_effort")) {
        let e = clean_effort(e);
        if !e.is_empty() {
            return e;
        }
    }
    b.thinking_effort.clone()
}

/// Short and structured steps (a JSON answer, a title, a tag list) gain nothing from a long reasoning phase: for a model with a profile they run as "not
/// thinking", unless the request chose a level itself (`_effort`). What "not thinking" sends is `thinking_params`' business: a template with an on/off switch
/// (Qwen3.x) gets the switch off; an effort-only template (Inkling) gets the lowest level it offers, and effort `none` only when that model's experimental
/// "no-thinking for short steps" switch is on. Models without a profile keep what the caller asked.
pub(crate) fn task_think(b: &Backend, model: &str, think: bool, extra: &Map<String, Value>, structured: bool) -> bool {
    let task = extra.get("_task").and_then(Value::as_str).unwrap_or("");
    // (LM-07) a title, a tag list, a summary, an extraction or a repair does not think unless the user chose a level
    if extra.get("_effort").and_then(Value::as_str).is_none_or(|e| clean_effort(e).is_empty()) && level_for_task(b, model, task) == Some("off") {
        return false;
    }
    if !think || !(structured || matches!(task, "structured" | "short")) || extra.get("_effort").is_some_and(|e| !clean_effort(e.as_str().unwrap_or("")).is_empty()) {
        return think;
    }
    !crate::model_profile::active(&b.per_model, model).is_some_and(|p| p.none_supported || p.thinking_switch)
}

/// The lowest effort level that is not `none` the model offers: its own list (Settings), what Studio reported, else the profile's levels. None when it has no levels.
fn lowest_effort(b: &Backend, model: &str) -> Option<String> {
    let from_levels = crate::world_workbench::model_levels(b, model).into_iter().find(|l| !matches!(l.as_str(), "off" | "none"));
    from_levels.or_else(|| crate::model_profile::active(&b.per_model, model).and_then(|p| p.lowest_effort()).map(str::to_string))
}

/// What a request sends to switch thinking on or off and set its level: the chat template's kwargs, and the OpenAI-style `reasoning_effort`.
/// An effort of `off` is thinking off; no effort leaves the level to the model. Models whose template has no such setting ignore the extra field.
/// Effort `none` is never sent on the model's behalf: not-thinking on an effort-only template is the lowest level (or nothing when it has none); the model's opt-in
/// "no-thinking for short steps" switch brings `none` back. A level a profile's template would reject is not sent.
pub(crate) fn thinking_params(b: &Backend, model: &str, think: bool, extra: &Map<String, Value>) -> (Value, Option<String>) {
    let mut effort = effort_for(b, model, extra);
    let on = think && effort != "off";
    let prof = crate::model_profile::active(&b.per_model, model);
    if let Some(p) = prof.filter(|p| !p.effort_levels.is_empty()) {
        if effort != "off" && !p.accepts_effort(&effort) { effort.clear(); }
    }
    // (SM-07) an on/off template with no levels (and none listed for this model or reported by Studio) gets no effort at all
    if effort != "off" && prof.is_some_and(|p| p.thinking_switch && p.effort_levels.is_empty()) && crate::world_workbench::model_levels_from(b, model).1 == "default" {
        effort.clear();
    }
    let mut kwargs = Map::new();
    kwargs.insert("enable_thinking".into(), json!(on));
    // Qwen3.x templates: keep the earlier turns' reasoning in the history (Unsloth Studio's "Preserve thinking")
    if on && extra.get("_preserve").and_then(Value::as_bool).unwrap_or(false) {
        kwargs.insert("preserve_thinking".into(), json!(true));
    }
    if on && !effort.is_empty() {
        kwargs.insert("reasoning_effort".into(), json!(effort));
        return (Value::Object(kwargs), Some(effort));
    }
    // a model whose reasoning is set by its effort alone (no on/off switch in its template): "not thinking" is its lowest level, or `none` only when switched on
    if !on && prof.is_some_and(|p| p.effort_only) {
        let level = if crate::model_profile::short_none(&b.per_model, model) { Some("none".to_string()) } else { lowest_effort(b, model) };
        if let Some(e) = level {
            kwargs.insert("reasoning_effort".into(), json!(e));
            return (Value::Object(kwargs), Some(e));
        }
    }
    (Value::Object(kwargs), None)
}

/// How much a call will reason, as a word for sizing its output budget: `none` (a template switch is off and no level is sent), `low` (minimal / low),
/// `medium`, or `high` (anything above, or the template's own default when thinking is simply on).
pub(crate) fn reasoning_level(b: &Backend, model: &str, think: bool, extra: &Map<String, Value>, structured: bool) -> &'static str {
    let think = task_think(b, model, think, extra, structured);
    let (kwargs, effort) = thinking_params(b, model, think, extra);
    let on = kwargs.get("enable_thinking").and_then(Value::as_bool).unwrap_or(false);
    match effort.as_deref() {
        Some("none") => "none",
        Some("minimal") | Some("low") => "low",
        Some("medium") => "medium",
        Some(_) => "high",
        None if on => "high",
        None => "none",
    }
}

fn env(k: &str) -> String {
    std::env::var(k).unwrap_or_default()
}

pub fn backend(db: &rusqlite::Connection) -> Option<Backend> {
    let st = db.query_row("SELECT * FROM app_settings ORDER BY id LIMIT 1", [], |r| crate::layout::row_map(r)).ok().unwrap_or_default();
    let s = |k: &str| st.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let key = Some(s("llm_api_key")).filter(|k| !k.is_empty()).unwrap_or_else(|| env("UNSLOTH_API_KEY"));
    if key.is_empty() {
        return None; // the legacy Ollama backend: Python's
    }
    let url_override = Some(s("llm_url")).filter(|u| !u.is_empty()).or_else(|| Some(s("ollama_url")).filter(|u| !u.is_empty()));
    let url = url_override.map(|u| u.trim_end_matches('/').to_string()).unwrap_or_else(|| {
        let e = env("UNSLOTH_URL");
        if e.is_empty() { "http://unsloth:8000".into() } else { e.trim_end_matches('/').to_string() }
    });
    let (scheme, rest) = match (url.strip_prefix("http://"), url.strip_prefix("https://")) {
        (Some(r), _) => ("http", r),
        (None, Some(r)) => ("https", r),
        _ => return None,
    };
    let (host, base_path) = match rest.split_once('/') {
        Some((h, p)) => (h.to_string(), format!("/{p}")),
        None => (rest.to_string(), String::new()),
    };
    let model = Some(s("llm_model")).filter(|m| !m.is_empty()).or_else(|| Some(s("ollama_model")).filter(|m| !m.is_empty()))
        .or_else(|| Some(env("UNSLOTH_MODEL")).filter(|m| !m.is_empty()))
        .unwrap_or_else(|| { let m = env("OLLAMA_MODEL"); if m.is_empty() { "gemma4:26b".into() } else { m } });
    // the instance-wide generation options (_refresh_settings_overrides), then the model's own override
    let mut options = Map::new();
    for (col, key) in [("ollama_temperature", "temperature"), ("ollama_top_p", "top_p"), ("ollama_top_k", "top_k"), ("ollama_repeat_penalty", "repeat_penalty"),
        ("ollama_num_predict", "num_predict"), ("ollama_num_ctx", "num_ctx"), ("ollama_seed", "seed"), ("ollama_num_gpu", "num_gpu"), ("ollama_min_p", "min_p"),
        ("ollama_typical_p", "typical_p"), ("ollama_repeat_last_n", "repeat_last_n"), ("ollama_presence_penalty", "presence_penalty"),
        ("ollama_frequency_penalty", "frequency_penalty"), ("ollama_num_keep", "num_keep"), ("ollama_num_batch", "num_batch"), ("ollama_num_thread", "num_thread"),
        ("ollama_main_gpu", "main_gpu")] {
        if let Some(v) = st.get(col).filter(|v| !v.is_null()) {
            options.insert(key.into(), v.clone());
        }
    }
    let raw = s("ollama_model_overrides_json");
    let per_model = match serde_json::from_str::<Value>(if raw.is_empty() { "{}" } else { &raw }) {
        Ok(Value::Object(per)) => per,
        _ => Map::new(),
    };
    if st.get("ollama_use_mmap").and_then(|v| v.as_str()).is_some_and(|m| m == "0" || m == "1") {
        options.insert("use_mmap".into(), json!(s("ollama_use_mmap") == "1"));
    }
    let context_tokens = st.get("llm_context_tokens").and_then(|v| v.as_i64()).filter(|n| *n > 0)
        .unwrap_or_else(|| env("LLM_CONTEXT_TOKENS").parse::<i64>().ok().map(|n| n.max(1024)).unwrap_or_else(|| match studio_window() { w if w > 0 => w, _ => 16384 }));
    let thinking_effort = db.query_row("SELECT value FROM nd_prefs WHERE key = 'thinking_effort'", [], |r| r.get::<_, String>(0)).ok().map(|v| clean_effort(&v)).unwrap_or_default();
    Some(Backend { scheme, host, base_path, key, model, options, per_model, thinking_effort, context_tokens })
}

/// `_translate_options`: ollama option names to the OpenAI body's (num_ctx dropped: fixed at model load; typical_p and repeat_last_n have no field in Studio's
/// chat route; others unknown there dropped)
fn translate_options(o: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in o {
        let name = match k.as_str() {
            "num_predict" => "max_tokens",
            "repeat_penalty" => "repetition_penalty",
            "temperature" | "top_p" | "top_k" | "seed" | "min_p" | "presence_penalty" | "frequency_penalty" => k.as_str(),
            _ => continue,
        };
        out.insert(name.into(), v.clone());
    }
    out
}

pub(crate) fn sse(v: &Value) -> String {
    format!("data: {}\n\n", nd_render::py_dumps(v))
}

pub(crate) fn stream_response(rx: tokio::sync::mpsc::Receiver<String>) -> Response<Body> {
    let stream = tokio_stream_from(rx);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header("x-accel-buffering", "no")
        .header(header::CACHE_CONTROL, "no-cache")
        .header("x-nd-served-by", "gateway")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn tokio_stream_from(mut rx: tokio::sync::mpsc::Receiver<String>) -> impl futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>> {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx).map(|o| o.map(|s| Ok(bytes::Bytes::from(s)))))
}

/// What the blocking part decides: answer from the cache, stream a fresh answer, refuse (a player's cooldown), or leave it to Python
enum Plan {
    Cached(String, Value),
    Fresh(Job, Value),
    Refuse(Response<Body>),
}

/// One streamed answer to produce
struct Job {
    backend: Backend,
    requested: String,
    system: String,
    messages: Vec<Value>,
    think: bool,
    extra: Map<String, Value>,
    cache: Option<CacheKey>,
    /// run (blocking) with the answer when it finished cleanly with something in it, before [DONE]
    on_done: Option<Box<dyn FnOnce(String) + Send>>,
    /// read to the end even when the reader goes away (the NPC stream); other streams stop with their reader, as Python's do
    detached: bool,
}

fn plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Plan> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if !p.is_gm {
        let level = nd_perm::sections::section_level(false, p.role.as_deref(), w.get("section_access_json").and_then(|v| v.as_str()), w.get("custom_kinds_json").and_then(|v| v.as_str()), "chronicler")?;
        if level == "none" {
            return None;
        }
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let question = match b.get("question") {
        None => String::new(),
        Some(Value::String(q)) => q.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)).to_string(),
        Some(_) => return None, // str() of another value: Python's
    };
    if question.is_empty() || question.contains('\u{130}') {
        return None;
    }
    // a GM's own model and Thinking choice (a player's are ignored server-side)
    let (model, think) = if p.is_gm {
        let model = match b.get("model") {
            v if !crate::edits::py_truthy_pub(v) => String::new(),
            Some(Value::String(m)) => m.trim_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)).to_string(),
            Some(_) => return None,
            None => String::new(),
        };
        (model, crate::edits::py_truthy_pub(b.get("think")))
    } else {
        (String::new(), false)
    };
    let backend = backend(&db)?;
    let key: CacheKey = (wid, p.user_id, question.to_lowercase(), model.clone(), think);
    if let Some((at, answer)) = cache().lock().ok()?.get(&key) {
        if at.elapsed() < CACHE_TTL {
            return Some(Plan::Cached(answer.clone(), SOURCES.lock().ok()?.get(&key).map_or_else(|| json!([]), |(_, s)| s.clone())));
        }
    }
    if !p.is_gm {
        let mut cd = cooldowns().lock().ok()?;
        if cd.get(&p.user_id).is_some_and(|t| t.elapsed() < COOLDOWN) {
            let body = nd_render::py_dumps_compact(&json!({"detail": "Please wait a few seconds before asking again."}));
            return Some(Plan::Refuse(Response::builder().status(StatusCode::TOO_MANY_REQUESTS).header(header::CONTENT_TYPE, "application/json")
                .header("x-nd-served-by", "gateway").body(Body::from(body)).ok()?));
        }
        cd.insert(p.user_id, Instant::now());
    }
    // build_chronicler_system_prompt
    let viewer = (p.user_id, p.is_gm);
    let mut st = db.prepare_cached(&format!("SELECT content, id FROM facts WHERE world_id = ?1{} ORDER BY created_at DESC LIMIT 60",
        if p.is_gm { "" } else { " AND visible_to_players IS NOT 0" })).ok()?;
    let rows: Vec<(Option<String>, i64)> = st.query_map([wid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let fact_ids: Vec<i64> = rows.iter().map(|r| r.1).collect();
    let facts: Vec<Option<String>> = rows.into_iter().map(|r| r.0).collect();
    let entities = crate::retrieval::find_relevant_entities(&db, wid, &question, 15, viewer)?;
    let mut system = CHRONICLER_SYSTEM.to_string();
    let extra = crate::retrieval::instructions_text(&db, wid, !p.is_gm)?;
    if !extra.is_empty() {
        system = format!("{system}\n\n{extra}");
    }
    // a player's visible facts may still carry [gmonly] / [for=] / [reveal=] / [redacted] parts
    let facts = if p.is_gm { facts } else {
        facts.into_iter().map(|f| f.map(|t| crate::retrieval::strip(&t, Some(p.user_id))).map_or(Some(None), |s| s.map(Some))).collect::<Option<Vec<_>>>()?
    };
    let mut lines = vec![system, String::new(), "## Known facts".to_string()];
    if facts.is_empty() {
        lines.push("(none recorded yet)".into());
    } else {
        lines.extend(facts.iter().enumerate().map(|(n, f)| format!("- [F{}] {}", n + 1, f.clone().unwrap_or_else(|| "None".into()))));
    }
    if !entities.is_empty() {
        lines.push(String::new());
        lines.push("## Relevant entities".into());
        lines.push(crate::retrieval::format_context(&db, &entities, !p.is_gm, &question)?);
    }
    let sources = chronicler_sources(&db, w, p.is_gm, p.user_id, wid, fact_ids.into_iter().zip(facts).collect(), &entities)?;
    if !sources.is_empty() {
        lines.push(String::new());
        lines.push("## Sources".into());
        lines.push("When you state something from an entry or a fact, put its label after it.".into());
        lines.extend(sources.iter().filter(|s| s["kind"] == "entity").map(|s| format!("[{}] {}", s["id"].as_str().unwrap_or(""), s["title"].as_str().unwrap_or(""))));
    }
    let extra = if think { backend.thinking_predict() } else { Map::new() };
    let sources = Value::Array(sources);
    {
        // kept as long as the answer could be: the model's own time, then the cache's
        let mut kept = SOURCES.lock().ok()?;
        kept.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(1800));
        kept.insert(key.clone(), (Instant::now(), sources.clone()));
    }
    Some(Plan::Fresh(Job { backend, requested: model, system: lines.join("\n"), messages: vec![json!({"role": "user", "content": question})], think, extra, cache: Some(key), on_done: None, detached: false }, sources))
}

/// The sources of the cached answers, by the answer's own key
static SOURCES: std::sync::LazyLock<Mutex<HashMap<CacheKey, (Instant, Value)>>> = std::sync::LazyLock::new(Default::default);

/// What a question was answered from, for the asker: facts `F1..` and entries `S1..`, each with a stable id, a link they may follow and
/// an excerpt of the text as they may read it. Only the GM is told who else may read a source.
#[allow(clippy::too_many_arguments)]
fn chronicler_sources(db: &rusqlite::Connection, world: &Map<String, Value>, is_gm: bool, uid: i64, wid: i64, facts: Vec<(i64, Option<String>)>,
    entities: &[Map<String, Value>]) -> Option<Vec<Value>> {
    let viewer = crate::audience::of(is_gm, uid);
    let facts_page = is_gm || crate::retrieval::member_reads(db, world, uid, "facts");
    let head = |t: &str, n: usize| t.chars().take(n).collect::<String>();
    let mut out = vec![];
    let row = |id: String, kind: &str, reference: i64, title: String, url: String, excerpt: String| {
        let mut s = json!({"id": id, "source": crate::sources::source_key(kind, &reference.to_string(), None), "kind": kind, "title": title, "url": url, "excerpt": excerpt});
        if is_gm {
            s["visibility"] = json!(crate::sources::visibility(db, wid, kind, &reference.to_string()));
        }
        s
    };
    for (n, (id, text)) in facts.into_iter().enumerate() {
        let text = crate::audience::text_for(&text.unwrap_or_default(), viewer)?;
        out.push(row(format!("F{}", n + 1), "fact", id, head(&text, 60), if facts_page { "/facts".into() } else { String::new() }, head(&text, 300)));
    }
    for (n, e) in entities.iter().enumerate() {
        let id = e.get("id").and_then(Value::as_i64)?;
        let field = |k: &str| crate::audience::text_for(e.get(k).and_then(Value::as_str).unwrap_or(""), viewer);
        out.push(row(format!("S{}", n + 1), "entity", id, field("name")?, format!("/entity/{id}"), head(&field("summary")?, 300)));
    }
    Some(out)
}

pub(crate) fn client() -> &'static crate::net::HttpsClient {
    crate::net::client()
}

fn legacy_imagegen_type(cfg: &Config) -> Option<(String, String)> {
    let db = crate::writes::open(cfg)?;
    let key = db.query_row("SELECT llm_api_key FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<String>>(0)).ok().flatten().filter(|k| !k.is_empty())
        .or_else(|| std::env::var("UNSLOTH_API_KEY").ok().filter(|k| !k.is_empty()));
    if key.is_some() && !std::env::var("UNSLOTH_IMAGE_MODEL").unwrap_or_default().is_empty() {
        return None;
    }
    let kind = std::env::var("IMAGEGEN_TYPE").unwrap_or_default().to_ascii_lowercase();
    let url = std::env::var("IMAGEGEN_URL").unwrap_or_default().trim_end_matches('/').to_string();
    if matches!(kind.as_str(), "swarmui" | "comfyui") && !url.is_empty() { Some((kind, url)) } else { None }
}

mod legacy;
pub use legacy::*;

pub(crate) mod call;

/// `resolve_model`: the configured model, or the closest available one with a note (`/v1/models`, 10 s)
pub(crate) async fn resolve_model(b: &Backend, requested: &str) -> (String, Option<String>) {
    let target = if requested.is_empty() { b.model.clone() } else { requested.to_string() };
    let Some(req) = backend_request(b, "GET", "/v1/models", None) else { return (target, None) };
    let fetch = async {
        let resp = client().request(req).await.ok()?;
        if resp.status().as_u16() >= 400 {
            return Some(vec![]);
        }
        let bytes = resp.into_body().collect().await.ok()?.to_bytes();
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        Some(v.get("data").and_then(|d| d.as_array()).map(|a| a.iter().filter_map(|m| m.get("id").and_then(|i| i.as_str()).filter(|s| !s.is_empty()).map(str::to_string)).collect()).unwrap_or_default())
    };
    let available: Vec<String> = match tokio::time::timeout(Duration::from_secs(10), fetch).await {
        Err(_) => return (target, None),
        Ok(v) => v.unwrap_or_default(),
    };
    if available.is_empty() || available.contains(&target) {
        return (target, None);
    }
    let tl = target.to_lowercase();
    for a in &available {
        let al = a.to_lowercase();
        if tl == al || al.contains(&tl) || tl.contains(&al) {
            return (a.clone(), Some(format!("Using {a} (closest match to requested “{target}”)")));
        }
    }
    (target, None)
}

/// `_InlineThinkSplitter`: content / thinking around a literal <think>...</think>, a tag split across chunks held back
struct Splitter {
    buf: String,
    in_think: bool,
}

impl Splitter {
    fn feed(&mut self, token: &str) -> Vec<(bool, String)> {
        self.buf.push_str(token);
        let mut out = vec![];
        while !self.buf.is_empty() {
            let tag = if self.in_think { "</think>" } else { "<think>" };
            match self.buf.find(tag) {
                None => {
                    let mut keep = 0;
                    let blen = self.buf.chars().count();
                    for k in (1..=(tag.len() - 1).min(blen)).rev() {
                        let tail: String = self.buf.chars().skip(blen - k).collect();
                        if tag.starts_with(&tail) {
                            keep = k;
                            break;
                        }
                    }
                    let emit: String = self.buf.chars().take(blen - keep).collect();
                    self.buf = self.buf.chars().skip(blen - keep).collect();
                    if !emit.is_empty() {
                        out.push((self.in_think, emit));
                    }
                    break;
                }
                Some(i) => {
                    let before = self.buf[..i].to_string();
                    let after = self.buf[i + tag.len()..].to_string();
                    if !before.is_empty() {
                        out.push((self.in_think, before));
                    }
                    self.in_think = !self.in_think;
                    self.buf = after;
                }
            }
        }
        out
    }

    fn flush(&mut self) -> Vec<(bool, String)> {
        if self.buf.is_empty() {
            return vec![];
        }
        vec![(self.in_think, std::mem::take(&mut self.buf))]
    }
}

/// One stream event from the backend
enum Piece {
    Thinking(String),
    Content(String),
    Error(String),
    /// why the model stopped (`stop`, `length`, ...), sent last when it said
    Finish(String),
    /// a progress line for the page (continuing, condensing)
    Note(String),
    /// (LM-08) what this request cost, when the server said
    Speed(crate::speed::CallSpeed),
}

/// How long Studio may stay silent (before the first byte, or between two frames of the stream) before the answer is given up:
/// AI_STREAM_IDLE_SECONDS, 30 to 3600, default 900 (a thinking model on a huge prompt can take minutes to start)
fn stream_idle() -> std::time::Duration {
    let secs = std::env::var("AI_STREAM_IDLE_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(900).clamp(30, 3600);
    std::time::Duration::from_secs(secs)
}

/// `stream_chat(...)` with emit_thinking on the Unsloth backend: pieces in order, ending with an error piece on a failure or an empty answer
/// true (nothing sent) when the backend refused a Thinking request before any answer: the caller retries as Python does.
/// (SM-09) Reasoning with no answer is asked again once without thinking (a Large model whose thought was cut by the length limit first gets the same
/// request with twice the limit); (SM-10) so is a thought that goes round in circles, or passes a Small model's character cap.
async fn stream_chat(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, tx: &tokio::sync::mpsc::Sender<Piece>) -> bool {
    let (mut think_now, mut msgs, mut raised, mut retried) = (think, messages.to_vec(), false, false);
    let mut extra = extra.clone();
    loop {
        let (chars, finish) = match stream_once(b, model, system, &msgs, think_now, &extra, tx).await {
            Attempt::Sent => return false,
            Attempt::Refused => return true,
            Attempt::Thought { why, chars, finish, sent } => {
                let cut = why.is_none() && finish.as_deref() == Some("length");
                if !retried && !raised && cut && !extra.contains_key("_user_cap") && tier_of_request(b, model, &extra) == crate::world_workbench::light::Tier::Large {
                    let mut full: Vec<Value> = vec![json!({"role": "system", "content": system})];
                    full.extend(msgs.iter().cloned());
                    if let Some(more) = sent.and_then(|s| raised_budget(b, &full, s)) {
                        raised = true;
                        extra.insert("_budget".into(), json!(more));
                        let _ = tx.send(Piece::Note(CUT_THOUGHT.into())).await;
                        continue;
                    }
                }
                if !retried {
                    retried = true;
                    think_now = false;
                    msgs = answer_now(messages);
                    let note = match why { Some(w) => format!("{ONLY_THOUGHT} ({w})"), None => ONLY_THOUGHT.to_string() };
                    let _ = tx.send(Piece::Note(note)).await;
                    continue;
                }
                (chars, finish)
            }
        };
        let msg = if chars > 0 {
            format!("[empty response from {model} — it produced {chars} character(s) of hidden \"thinking\" output but no final answer (usually means it ran out of output budget mid-reasoning). Try a shorter prompt, a higher response-length limit, or a non-reasoning model.]")
        } else {
            let detail = finish.map_or("no done_reason reported".to_string(), |d| format!("done_reason={d}"));
            format!("[empty response from {model} ({detail}) — try a different model, or check the Unsloth server logs]")
        };
        let _ = tx.send(Piece::Error(msg)).await;
        return false;
    }
}

/// One request and its stream
async fn stream_once(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, tx: &tokio::sync::mpsc::Sender<Piece>) -> Attempt {
    let mut full: Vec<Value> = if system.is_empty() { vec![] } else { vec![json!({"role": "system", "content": system})] };
    full.extend(messages.iter().cloned());
    let think = task_think(b, model, think, extra, false);
    let mut opts = b.call_options(model, think, extra);
    nudge_after_loop(extra, &mut opts);
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(full));
    body.insert("stream".into(), json!(true));
    // (LM-08) the token counts of the answer come with its last event
    body.insert("stream_options".into(), json!({"include_usage": true}));
    body.extend(translate_options(&opts));
    if let Some(n) = extra.get("_budget").and_then(Value::as_i64) {
        body.insert("max_tokens".into(), json!(n));
    } else if let Some(sent) = body.get("messages").and_then(Value::as_array).cloned() {
        fit_max_tokens(b, model, think, extra, &sent, &mut body);
    }
    let (kwargs, effort) = thinking_params(b, model, think, extra);
    body.insert("chat_template_kwargs".into(), kwargs);
    if let Some(e) = effort { body.insert("reasoning_effort".into(), json!(e)); }
    let idle = stream_idle();
    let mut incoming = loop {
        let Some(req) = backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body.clone()))) else { return Attempt::Sent };
        let resp = match tokio::time::timeout(idle, client().request(req)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let _ = tx.send(Piece::Error(format!("[AI unavailable: ConnectionError: ConnectError: {e}]"))).await;
                return Attempt::Sent;
            }
            Err(_) => {
                let _ = tx.send(Piece::Error(format!("[AI unavailable: Unsloth Studio did not start answering within {} s]", idle.as_secs()))).await;
                return Attempt::Sent;
            }
        };
        let status = resp.status().as_u16();
        let incoming = resp.into_body();
        if status < 400 {
            break incoming;
        }
        let bytes = incoming.collect().await.map(|c| c.to_bytes()).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).to_string();
        // (LM-08) a server that does not know `stream_options` still answers: ask again without it, and go unmeasured
        if matches!(status, 400 | 422) && (text.contains("stream_options") || text.contains("include_usage")) && body.remove("stream_options").is_some() {
            continue;
        }
        let message = match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(o)) => match o.get("error") {
                Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => String::new(),
            },
            _ => text.chars().take(500).collect(),
        };
        let message = if message.is_empty() { format!("HTTP {status}") } else { message };
        if think && thinking_rejection(status as i64, &message) {
            return Attempt::Refused;
        }
        let _ = tx.send(Piece::Error(format!("[AI error: Unsloth {status}: {message}]"))).await;
        return Attempt::Sent;
    };
    let mut splitter = Splitter { buf: String::new(), in_think: false };
    record_thinking(model, think, false, false);
    let (mut yielded, mut thinking_chars, mut done_reason): (bool, usize, Option<String>) = (false, 0, None);
    let mut pending = Vec::<u8>::new();
    let mut speed: Option<crate::speed::CallSpeed> = None;
    // (SM-10) the reasoning is watched while no answer has started
    let level = budget_level(b, model, think, extra);
    let cap = crate::world_workbench::light::caps_for(b, model, extra.get("_tier").and_then(Value::as_str).map(|t| match t { "small" => "on", "compact" => "compact", _ => "off" }), crate::long_io::known_window()).thinking_char_cap.then(|| thought_cap(level));
    let (mut thought, mut checked, mut stopped): (String, usize, Option<&'static str>) = (String::new(), 0, None);
    'read: loop {
        // the reader is gone (Esc, the page closed): stop reading, so dropping `incoming` closes the connection and Studio stops generating
        if tx.is_closed() { return Attempt::Sent; }
        let next = tokio::select! {
            r = tokio::time::timeout(idle, incoming.frame()) => r,
            _ = tx.closed() => return Attempt::Sent,
        };
        let frame = match next {
            Err(_) => {
                let _ = tx.send(Piece::Error(format!("[AI unavailable: Unsloth Studio sent nothing for {} s]", idle.as_secs()))).await;
                return Attempt::Sent;
            }
            Ok(None) => break,
            Ok(Some(Ok(f))) => f,
            Ok(Some(Err(e))) => {
                let _ = tx.send(Piece::Error(format!("[AI unavailable: ConnectionError: ReadError: {e}]"))).await;
                return Attempt::Sent;
            }
        };
        let Ok(data) = frame.into_data() else { continue };
        pending.extend_from_slice(&data);
        while let Some(nl) = pending.iter().position(|c| *c == b'\n') {
            let line: Vec<u8> = pending.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string();
            let Some(payload) = line.strip_prefix("data:").map(|p| p.trim()) else { continue };
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            let Ok(ev) = serde_json::from_str::<Value>(payload) else { continue };
            if let Some(s) = crate::speed::CallSpeed::from_response(&ev) {
                match &mut speed {
                    Some(t) => t.merge(s),
                    None => speed = Some(s),
                }
            }
            let Value::Object(ev) = ev else { continue };
            if let Some(err) = ev.get("error").filter(|e| crate::edits::py_truthy_pub(Some(e))) {
                let (status, message) = match err {
                    Value::Object(o) => {
                        let m = o.get("message").filter(|m| crate::edits::py_truthy_pub(Some(m))).or_else(|| o.get("detail").filter(|m| crate::edits::py_truthy_pub(Some(m))));
                        let code = o.get("code").and_then(|c| c.as_i64()).filter(|c| (400..=599).contains(c)).unwrap_or(500);
                        (code, m.map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_else(|| err.to_string()))
                    }
                    Value::String(s) => (500, s.clone()),
                    other => (500, other.to_string()),
                };
                let message: String = message.chars().take(500).collect();
                let message = if message.is_empty() { "stream error".to_string() } else { message };
                if think && !yielded && thinking_rejection(status, &message) {
                    return Attempt::Refused;
                }
                let _ = tx.send(Piece::Error(format!("[AI error: Unsloth {status}: {message}]"))).await;
                return Attempt::Sent;
            }
            for choice in ev.get("choices").and_then(|c| c.as_array()).cloned().unwrap_or_default() {
                let delta = choice.get("delta").cloned().unwrap_or(json!({}));
                if let Some(t) = delta.get("reasoning_content").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                    if tx.send(Piece::Thinking(t.to_string())).await.is_err() { return Attempt::Sent; }
                    thinking_chars += t.chars().count();
                    thought.push_str(t);
                }
                if let Some(t) = delta.get("content").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                    for (think, text) in splitter.feed(t) {
                        if think {
                            thinking_chars += text.chars().count();
                            thought.push_str(&text);
                            if tx.send(Piece::Thinking(text)).await.is_err() { return Attempt::Sent; }
                        } else {
                            yielded = true;
                            if tx.send(Piece::Content(text)).await.is_err() { return Attempt::Sent; }
                        }
                    }
                }
                if let Some(r) = choice.get("finish_reason").and_then(|r| r.as_str()).filter(|r| !r.is_empty()) {
                    done_reason = Some(r.to_string());
                }
            }
            // (SM-10) a loop, or (Small) a thought past its cap: stop reading, which closes the stream
            if !yielded && thinking_chars > checked + 200 {
                checked = thinking_chars;
                if crate::world_workbench::light::repeating_exactly(&thought).is_some() {
                    stopped = Some("its thinking was going round in circles");
                } else if cap.is_some_and(|c| thinking_chars > c) {
                    stopped = Some("it thought past the limit for a small model");
                }
                if stopped.is_some() {
                    break 'read;
                }
            }
        }
    }
    for (think, text) in splitter.flush() {
        if think {
            thinking_chars += text.chars().count();
            if tx.send(Piece::Thinking(text)).await.is_err() { return Attempt::Sent; }
        } else {
            yielded = true;
            if tx.send(Piece::Content(text)).await.is_err() { return Attempt::Sent; }
        }
    }
    if let Some(s) = speed {
        crate::speed::record(model, &s);
        let _ = tx.send(Piece::Speed(s)).await;
    }
    if let (Some(r), true) = (&done_reason, yielded) {
        let _ = tx.send(Piece::Finish(r.clone())).await;
    }
    if !yielded && (thinking_chars > 0 || stopped.is_some()) {
        return Attempt::Thought { why: stopped, chars: thinking_chars, finish: done_reason, sent: body.get("max_tokens").and_then(Value::as_i64) };
    }
    if !yielded {
        let detail = done_reason.map_or("no done_reason reported".to_string(), |d| format!("done_reason={d}"));
        let _ = tx.send(Piece::Error(format!("[empty response from {model} ({detail}) — try a different model, or check the Unsloth server logs]"))).await;
    }
    Attempt::Sent
}

/// `_is_thinking_rejection` under the Unsloth backend: Ollama's wording, or any 400 not about something else
fn thinking_rejection(status: i64, message: &str) -> bool {
    if message.contains("does not support thinking") {
        return true;
    }
    if status != 400 {
        return false;
    }
    let m = message.to_lowercase();
    !["not found", "not loaded", "no model", "context", "num_ctx", "too large", "too many", "exceed", "grammar", "response_format", "invalid request"]
        .iter().any(|k| m.contains(k))
}

/// `stream_chat_retrying` that carries on when the answer was cut by the length limit: the model is asked to continue from where it stopped (a few rounds; thinking
/// off for them, so the budget goes to the answer), the seam trimmed of a repeated start. Stops on an error, when the continuation would not fit the window, or after
/// `long_io::continue_rounds`. The first round is streamed exactly as before.
async fn stream_chat_continuing(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, tx: &tokio::sync::mpsc::Sender<Piece>) {
    let rounds = crate::long_io::continue_rounds(extra);
    let mut msgs: Vec<Value> = messages.to_vec();
    let mut answer = String::new();
    let window = crate::long_io::known_window();
    for round in 0..=rounds {
        if tx.is_closed() { return; }
        let (itx, mut irx) = tokio::sync::mpsc::channel::<Piece>(64);
        let (b2, m2, s2, msgs2, e2) = (b.clone(), model.to_string(), system.to_string(), msgs.clone(), extra.clone());
        let think_now = think && round == 0;
        tokio::spawn(async move { stream_chat_retrying(&b2, &m2, &s2, &msgs2, think_now, &e2, &itx).await });
        let (mut finish, mut failed, mut held) = (None::<String>, false, String::new());
        let mut flushed = round == 0; // a continuation's first words are held back until the repeat of the old tail (if any) can be cut
        while let Some(p) = irx.recv().await {
            match p {
                Piece::Finish(r) => finish = Some(r),
                Piece::Error(e) => { failed = true; if tx.send(Piece::Error(e)).await.is_err() { return; } }
                Piece::Content(t) if !flushed => {
                    held.push_str(&t);
                    if held.chars().count() >= 320 {
                        let out = crate::long_io::trim_overlap(&answer, &held).to_string();
                        answer.push_str(&out);
                        if tx.send(Piece::Content(out)).await.is_err() { return; }
                        held.clear();
                        flushed = true;
                    }
                }
                Piece::Content(t) => { answer.push_str(&t); if tx.send(Piece::Content(t)).await.is_err() { return; } }
                other => { if tx.send(other).await.is_err() { return; } }
            }
        }
        if !flushed && !held.is_empty() {
            let out = crate::long_io::trim_overlap(&answer, &held).to_string();
            answer.push_str(&out);
            if tx.send(Piece::Content(out)).await.is_err() { return; }
        }
        let cut = finish.as_deref() == Some("length");
        if failed || !cut || answer.trim().is_empty() { return; }
        if round == rounds {
            let _ = tx.send(Piece::Finish("length".into())).await; // (SM-17) a server-side reader is told the answer is not whole
            return;
        }
        if window > 0 && crate::long_io::est(system) + msgs.iter().filter_map(|m| m.get("content").and_then(Value::as_str)).map(crate::long_io::est).sum::<i64>() + crate::long_io::est(&answer) > window - 1024 {
            let _ = tx.send(Piece::Note("The answer was cut by the length limit and would not fit the window if continued.".into())).await;
            let _ = tx.send(Piece::Finish("length".into())).await;
            return;
        }
        let _ = tx.send(Piece::Note(format!("The answer reached the length limit: continuing automatically (part {} of up to {})…", round + 2, rounds + 1))).await;
        msgs = messages.to_vec();
        msgs.push(json!({"role": "assistant", "content": answer.clone()}));
        msgs.push(json!({"role": "user", "content": "Continue exactly where you stopped. Do not repeat anything already written, and add no introduction or summary of what came before: carry on from your last words."}));
    }
}

/// stream_chat with Python's retry of a refused Thinking request: think off, the `<|think|>` token in the system prompt for a model known
/// (UNSLOTH_KNOWN_MODELS) or set (Settings' per-model override) to think
async fn stream_chat_retrying(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, tx: &tokio::sync::mpsc::Sender<Piece>) {
    if !stream_chat(b, model, system, messages, think, extra, tx).await {
        return;
    }
    let mut full: Vec<Value> = if system.is_empty() { vec![] } else { vec![json!({"role": "system", "content": system})] };
    full.extend(messages.iter().cloned());
    let thinks = model == "unsloth/gemma-4-26B-A4B-it-GGUF"
        || crate::edits::py_truthy_pub(b.per_model.get(model).and_then(|m| m.get("thinking")));
    record_thinking(model, true, true, thinks);
    if thinks {
        match full.first_mut() {
            Some(Value::Object(first)) if first.get("role") == Some(&json!("system")) => {
                let c = match first.get("content") { Some(Value::String(c)) => c.clone(), _ => String::new() };
                first.insert("content".into(), json!(format!("<|think|>{c}")));
            }
            _ => full.insert(0, json!({"role": "system", "content": "<|think|>"})),
        }
    }
    stream_chat(b, model, "", &full, false, extra, tx).await;
}

/// The SSE answer of a job: the model note, the pieces with keep-alives, [DONE]; a successful answer cached when the job says so
fn run(job: Job) -> Response<Body> {
    stream_response(run_channel(job, false))
}

/// `run`'s SSE lines as a channel: dropping the receiver stops the answer and closes the connection to Studio (a detached job reads to the end instead)
fn run_channel(job: Job, speeds: bool) -> tokio::sync::mpsc::Receiver<String> {
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
    tokio::spawn(async move {
        let Job { backend, requested, system, messages, think, extra, cache: key, on_done, detached } = job;
        // a model fine-tuned in Studio is loaded first (that can take minutes: keep-alives go out meanwhile)
        let fine = async {
            let load = crate::studio::load_fine_tune(&backend, &requested);
            tokio::pin!(load);
            loop {
                tokio::select! {
                    r = &mut load => break r,
                    _ = tokio::time::sleep(HEARTBEAT) => { if tx.send(": keep-alive\n\n".into()).await.is_err() { break None; } }
                }
            }
        }.await;
        let (model, note) = match fine {
            Some((served, window)) => {
                // what Studio gave the model it just loaded: a window too small for the lore a chat carries is what makes a fine-tune look as if it has no RAG
                let note = window.map(|w| {
                    let small = if w < 8192 { " That is small: the world lore in a chat may not fit. Raise it with STUDIO_LOAD_CONTEXT, or load the model in Studio with a larger context." } else { "" };
                    format!("Loaded {served} in Unsloth Studio with a {w}-token context window.{small}")
                });
                (served, note)
            }
            None => resolve_model(&backend, &requested).await,
        };
        // the profile is that of the model Studio holds (asked at most every 30 s; no answer keeps what was known)
        crate::world_workbench::refresh_levels(&backend, &model).await;
        if let Some(n) = note {
            let _ = tx.send(sse(&json!({"note": n}))).await;
        }
        // a prompt bigger than the model's window is made to fit first (older turns condensed, a huge text read in parts), with progress notes to the page
        let (system, messages) = {
            let t2 = tx.clone();
            let notify = move |m: String| { let _ = t2.try_send(sse(&json!({"note": m}))); };
            let (s2, m2, _) = crate::long_io::prepare(&backend, &model, &system, &messages, think, &extra, &notify).await;
            (s2, m2)
        };
        let (ptx, mut prx) = tokio::sync::mpsc::channel::<Piece>(64);
        tokio::spawn(async move { stream_chat_continuing(&backend, &model, &system, &messages, think, &extra, &ptx).await });
        // a reader that goes away does not stop the answer: it is read to the end (and an NPC turn saved), as Python's detached
        // streams are (app/ai_background.py DETACH_PATHS)
        let (mut answer, mut had_error, mut gone) = (String::new(), false, false);
        loop {
            match tokio::time::timeout(HEARTBEAT, prx.recv()).await {
                Err(_) => {
                    if !gone && tx.send(": keep-alive\n\n".into()).await.is_err() {
                        if !detached {
                            return;
                        }
                        gone = true;
                    }
                }
                Ok(None) => break,
                Ok(Some(piece)) => {
                    let line = match piece {
                        Piece::Thinking(t) => sse(&json!({"thinking": t})),
                        Piece::Finish(r) if speeds && r == "length" => sse(&json!({"cut": true})),
                        Piece::Finish(_) => continue,
                        Piece::Note(t) => sse(&json!({"note": t})),
                        // the pages do not know this event: only a server-side reader (a Workbench turn) is told
                        Piece::Speed(s) if speeds => sse(&json!({"speed": s})),
                        Piece::Speed(_) => continue,
                        Piece::Error(t) => {
                            had_error = true;
                            sse(&json!({"error": t}))
                        }
                        Piece::Content(t) => {
                            answer.push_str(&t);
                            sse(&json!({"token": t}))
                        }
                    };
                    if !gone && tx.send(line).await.is_err() {
                        if !detached {
                            return;
                        }
                        gone = true;
                    }
                }
            }
        }
        // what is saved or cached is the answer without any reasoning block the server failed to split (the live stream already went out)
        let answer = if strip_leaked_reasoning(&answer).1 { strip_leaked_reasoning_logged(&answer, &requested, "a streamed answer") } else { answer };
        if let (Some(key), false) = (key, had_error) {
            if let Ok(mut c) = cache().lock() {
                c.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
                c.insert(key, (Instant::now(), answer.clone()));
            }
        }
        if let (Some(done), false) = (on_done, had_error) {
            if !crate::edits::py_strip_pub(&answer).is_empty() {
                let _ = tokio::task::spawn_blocking(move || done(answer)).await;
            }
        }
        let _ = tx.send("data: [DONE]\n\n".into()).await;
    });
    rx
}

/// A Workbench chat turn's model call, with no HTTP request behind it: the same body `POST /api/ai/stream` takes (GM only), answered as the SSE lines of `run`.
/// The caller reads them (`data: {"token"|"note"|"error"|"thinking": ...}`, then `data: [DONE]`); dropping the receiver cancels the call at Studio.
pub(crate) fn turn_stream(cfg: &Config, db: &rusqlite::Connection, body: &Map<String, Value>) -> Option<tokio::sync::mpsc::Receiver<String>> {
    Some(run_channel(job_from(cfg, db, true, body)?, true))
}

/// `POST /api/chronicler/ask`: the answer, or None (the request goes to Python unchanged)
pub async fn chronicler_ask(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let plan = tokio::task::spawn_blocking(move || plan(&cfg, &uri, &headers, &body)).await.ok()??;
    Some(match plan {
        Plan::Refuse(r) => r,
        Plan::Cached(answer, sources) => {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            tokio::spawn(async move {
                let _ = tx.send(sse(&json!({"sources": sources}))).await;
                let _ = tx.send(sse(&json!({"token": answer}))).await;
                let _ = tx.send("data: [DONE]\n\n".to_string()).await;
            });
            stream_response(rx)
        }
        Plan::Fresh(job, sources) => {
            // the sources go out first, then the answer; a reader who leaves closes both
            let mut inner = run_channel(job, false);
            let (tx, rx) = tokio::sync::mpsc::channel(64);
            tokio::spawn(async move {
                if tx.send(sse(&json!({"sources": sources}))).await.is_err() {
                    return;
                }
                loop {
                    tokio::select! {
                        line = inner.recv() => match line {
                            Some(line) => if tx.send(line).await.is_err() { break },
                            None => break,
                        },
                        _ = tx.closed() => break,
                    }
                }
            });
            stream_response(rx)
        }
    })
}

/// `_OPTION_ALLOWLIST`: (kind, lowest, highest) of a chat preset's generation options
const OPTION_ALLOWLIST: &[(&str, char, Option<f64>, Option<f64>)] = &[
    ("temperature", 'f', Some(0.0), Some(2.0)), ("top_p", 'f', Some(0.0), Some(1.0)), ("top_k", 'i', Some(0.0), None),
    ("repeat_penalty", 'f', Some(0.0), Some(5.0)), ("num_predict", 'i', Some(-2.0), None), ("num_ctx", 'i', Some(1.0), None),
    ("seed", 'i', None, None), ("mirostat", 'i', Some(0.0), Some(2.0)), ("mirostat_tau", 'f', Some(0.0), Some(100.0)),
    ("mirostat_eta", 'f', Some(0.0), Some(10.0)), ("num_gpu", 'i', Some(0.0), Some(1000.0)), ("min_p", 'f', Some(0.0), Some(1.0)),
    ("typical_p", 'f', Some(0.0), Some(1.0)), ("repeat_last_n", 'i', Some(-1.0), Some(131072.0)), ("presence_penalty", 'f', Some(-2.0), Some(2.0)),
    ("frequency_penalty", 'f', Some(-2.0), Some(2.0)), ("num_keep", 'i', Some(0.0), Some(131072.0)), ("num_batch", 'i', Some(1.0), Some(4096.0)),
    ("num_thread", 'i', Some(0.0), Some(256.0)), ("main_gpu", 'i', Some(0.0), Some(15.0)), ("use_mmap", 'b', None, None),
];

/// `_clamp_options`; None for a value whose conversion is Python's to decide (a string, a number past i64)
fn clamp_options(raw: &Value) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    let Value::Object(raw) = raw else { return Some(out) };
    for (k, v) in raw {
        let Some(&(_, kind, lo, hi)) = OPTION_ALLOWLIST.iter().find(|o| o.0 == k) else { continue };
        if v.is_null() {
            continue;
        }
        let (val, num) = match (kind, v) {
            ('b', _) => (json!(crate::edits::py_truthy_pub(Some(v))), None),
            (_, Value::String(_)) => return None,
            ('f', Value::Bool(b)) => (json!(if *b { 1.0 } else { 0.0 }), Some(if *b { 1.0 } else { 0.0 })),
            ('f', Value::Number(n)) => {
                let f = n.as_f64()?;
                (json!(f), Some(f))
            }
            ('i', Value::Bool(b)) => (json!(*b as i64), Some(*b as i64 as f64)),
            ('i', Value::Number(n)) => {
                let i = match n.as_i64() {
                    Some(i) => i,
                    None if n.is_f64() => {
                        let f = n.as_f64()?.trunc();
                        if f.abs() > 9.0e15 { return None; }
                        f as i64
                    }
                    None => return None,
                };
                (json!(i), Some(i as f64))
            }
            _ => continue, // a list or object: TypeError, skipped
        };
        if let Some(x) = num {
            if lo.is_some_and(|lo| x < lo) || hi.is_some_and(|hi| x > hi) {
                continue;
            }
        }
        out.insert(k.clone(), val);
    }
    Some(out)
}

const PLAYER_SYSTEM_MAX_CHARS: usize = 50_000;
const MAX_ATTACHMENT_TEXT_CHARS: usize = 12_000;

/// `get_defaults()[surface]` from ai_models.json beside the database
pub(crate) fn surface_default(cfg: &Config, surface: &str) -> Option<String> {
    let path = cfg.db_path.parent().map(|p| p.join("ai_models.json"))?;
    let data = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let defaults = match data.as_ref().and_then(|d| d.get("defaults")) {
        None => return Some(String::new()),
        Some(Value::Object(d)) => d,
        Some(_) => return None, // Python's AttributeError
    };
    if !["chat", "ask_ai", "image", "recap", "assist", "import"].contains(&surface) {
        return Some(String::new());
    }
    match defaults.get(surface) {
        None => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

/// The first of these that is not empty ("" when all are): the order of fallbacks for a model choice.
pub(crate) fn first_set(order: &[&str]) -> String {
    order.iter().find(|m| !m.trim().is_empty()).map(|m| m.trim().to_string()).unwrap_or_default()
}

/// The model an import asks for: the one chosen in the dialog, else the Import default (AI Chat > Models > Default Models), else the Assist default;
/// "" = the system default (`Backend::model`).
pub(crate) fn import_model_choice(cfg: &Config, requested: &str) -> String {
    let imp = surface_default(cfg, "import").unwrap_or_default();
    let assist = surface_default(cfg, "assist").unwrap_or_default();
    first_set(&[requested, &imp, &assist])
}

/// The only folder a player's chat attachment may name: what the chat's own upload routes (and their audio jobs) write.
const PLAYER_ATTACHMENT_PREFIX: &str = "/uploads/ai_attachments/";

/// The server reads an attachment's file for the model, so for anyone but the GM its URL is not taken on trust: every attachment must name a file
/// directly in the chat's uploads folder (no subfolder, no `..`, no link that leads out of it). Other shapes of body are left to `build_messages`.
pub(crate) fn player_may_attach(db: &rusqlite::Connection, messages: Option<&Value>, data_dir: Option<&std::path::Path>, user: i64) -> bool {
    let inside = |url: &str| -> bool {
        let Some(name) = url.strip_prefix(PLAYER_ATTACHMENT_PREFIX) else { return false };
        if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
            return false;
        }
        data_dir.is_some_and(|d| player_may_read_upload(db, d, user, name))
    };
    messages.and_then(Value::as_array).into_iter().flatten()
        .flat_map(|m| m.get("attachments").and_then(Value::as_array).into_iter().flatten())
        .all(|a| a.get("url").and_then(Value::as_str).is_some_and(inside))
}

/// Whether the server may read `uploads/ai_attachments/<name>` for this member: it stays in that folder, and it is their own upload.
pub(crate) fn player_may_read_upload(db: &rusqlite::Connection, data_dir: &std::path::Path, user: i64, name: &str) -> bool {
    let folder = data_dir.join("uploads").join("ai_attachments");
    match folder.join(name).canonicalize() {
        Ok(file) => folder.canonicalize().is_ok_and(|f| file.parent() == Some(f.as_path()))
            && file.file_name().and_then(|n| n.to_str()).is_some_and(|n| crate::upload_access::may_use_attachment(db, data_dir, user, n)),
        Err(_) => true, // no such file: nothing is read
    }
}

/// The refusal of an attachment `player_may_attach` turns down
pub(crate) const PLAYER_ATTACHMENT_REFUSAL: &str = "You can only attach files you uploaded in the chat";

fn stream_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Result<Job, Response<Body>>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if !p.is_gm {
        let w = p.world.as_ref()?;
        let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
        if !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
            return None; // the 403 is Python's
        }
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    if !p.is_gm && !player_may_attach(&db, b.get("messages"), cfg.db_path.parent(), p.user_id) {
        return Some(Err(crate::ai_more::detail(StatusCode::FORBIDDEN, PLAYER_ATTACHMENT_REFUSAL)));
    }
    job_from(cfg, &db, p.is_gm, &b).map(Ok)
}

/// The model call a `POST /api/ai/stream` body asks for (also what a Workbench chat turn makes without a request: `turn_stream`)
fn job_from(cfg: &Config, db: &rusqlite::Connection, is_gm: bool, b: &Map<String, Value>) -> Option<Job> {
    let text = |k: &str| -> Option<String> {
        match b.get(k) {
            None => Some(String::new()),
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => None,
        }
    };
    let (mut system, model, surface) = (text("system")?, text("model")?, match b.get("surface") { None => "chat".to_string(), Some(Value::String(s)) => s.clone(), _ => return None });
    let think = match b.get("think") {
        None => false,
        Some(Value::Bool(t)) => *t,
        Some(_) => return None,
    };
    let options = match b.get("options") {
        None => Map::new(),
        Some(o @ Value::Object(_)) => clamp_options(o)?,
        Some(_) => return None,
    };
    let messages = build_messages(b.get("messages")?, cfg.db_path.parent().map(|d| d.join("uploads")).as_deref())?;
    let surface = if is_gm || surface == "chat" || surface == "ask_ai" { surface } else { "chat".into() };
    let requested = if is_gm && !model.is_empty() { model } else { surface_default(cfg, &surface)? };
    if !is_gm && system.chars().count() > PLAYER_SYSTEM_MAX_CHARS {
        system = system.chars().take(PLAYER_SYSTEM_MAX_CHARS).collect();
    }
    let mut backend = backend(db)?;
    // the Workbench project's own choice of model profile (turn.rs puts it on the body)
    if let Some(id) = b.get("profile").and_then(Value::as_str).filter(|id| is_gm && crate::model_profile::by_id(id).is_some()) {
        backend.per_model.insert(crate::model_profile::FORCED_KEY.into(), json!({"profile": id}));
    }
    let mut extra = options;
    // `effort`: this request's thinking level (low / medium / high / off / "default" for the Settings one)
    if let Some(Value::String(e)) = b.get("effort") {
        extra.insert("_effort".into(), json!(e.trim().chars().take(24).collect::<String>()));
    }
    if crate::edits::py_truthy_pub(b.get("preserve_thinking")) {
        extra.insert("_preserve".into(), json!(true));
    }
    // long answers / long prompts are handled in parts by default (long_io.rs); a request can turn either off
    if let Some(n) = b.get("continue_rounds").and_then(|v| v.as_i64()) {
        extra.insert("_continue".into(), json!(n.clamp(0, 8)));
    }
    if let Some(Value::Bool(c)) = b.get("auto_chunk") {
        extra.insert("_chunk".into(), json!(c));
    }
    // then the Settings switches (Settings → System → Studio), then the environment, then the built-in defaults
    let (saved_rounds, saved_chunk) = crate::long_io::saved(cfg);
    if let (false, Some(n)) = (extra.contains_key("_continue"), saved_rounds) {
        extra.insert("_continue".into(), json!(n));
    }
    if let (false, Some(c)) = (extra.contains_key("_chunk"), saved_chunk) {
        extra.insert("_chunk".into(), json!(c));
    }
    // a length the caller asked for is the user's own output cap (no room is added for the thought); a Workbench length target counts the answer alone
    if extra.contains_key("num_predict") && !crate::edits::py_truthy_pub(b.get("answer_only")) {
        extra.insert("_user_cap".into(), json!(true));
    }
    // (LM-09) the lines a Workbench turn puts after its message: long_io keeps them as written
    if let Some(after) = b.get("messages").and_then(Value::as_array).and_then(|m| m.iter().rev().find_map(|m| m.get("after").and_then(Value::as_str))) {
        extra.insert("_after".into(), json!(after));
    }
    if let Some(n) = b.get("rules_len").and_then(Value::as_u64) {
        extra.insert("_rules_len".into(), json!(n));
    }
    if crate::edits::py_truthy_pub(b.get("loop_retry")) {
        extra.insert("_loop_retry".into(), json!(true));
    }
    if let (true, Some(t @ ("small" | "compact" | "large"))) = (is_gm, b.get("tier").and_then(Value::as_str)) {
        extra.insert("_tier".into(), json!(t));
    }
    if think && !extra.contains_key("num_predict") {
        extra.extend(backend.thinking_predict());
    }
    Some(Job { backend, requested, system, messages, think, extra, cache: None, on_done: None, detached: false })
}

/// `POST /api/ai/stream`: the answer, or None (the request goes to Python unchanged)
pub async fn ai_stream(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let job = tokio::task::spawn_blocking(move || stream_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    Some(job.map_or_else(|refusal| refusal, run))
}


const ROLEPLAY_SYSTEM: &str = "You are roleplaying AS the character described below, speaking entirely in first person and in character — never as a narrator or assistant, never breaking character to explain yourself. Infer this character's voice, personality, and manner of speech from the context given. If asked about something the character wouldn't plausibly know, respond the way the character actually would (deflect, guess, get confused, or admit ignorance in-character) rather than stepping outside the role to say you don't have this information. Keep replies conversational — a spoken answer, not a document.";
const NPC_BODY_PREFIX_CHARS: usize = 2500;
const NPC_MAX_MODEL_TURNS: usize = 40;
const NPC_MAX_PERSONALITY_CHARS: usize = 4000;

fn chead(t: &str, n: usize) -> String {
    t.chars().take(n).collect()
}

/// str.capitalize() for ASCII text (None otherwise: Python's)
fn capitalize(t: &str) -> Option<String> {
    if !t.is_ascii() {
        return None;
    }
    let l = t.to_ascii_lowercase();
    let mut c = l.chars();
    Some(c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default())
}

/// str(v) of a custom field value Python would print the same (None for a float or nested value: Python's)
fn py_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(if *b { "True" } else { "False" }.into()),
        Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
        Value::Null => Some("None".into()),
        _ => None,
    }
}

/// `_identity_context`: what the model learns about the NPC, under the caller's visibility
fn identity_context(db: &rusqlite::Connection, e: &Map<String, Value>, viewer: (i64, bool)) -> Option<String> {
    let gm = viewer.1;
    let s = |k: &str| -> Option<String> {
        match e.get(k) {
            None | Some(Value::Null) => Some(String::new()),
            Some(Value::String(t)) => Some(t.clone()),
            Some(_) => None,
        }
    };
    let clean = |t: String| -> Option<String> { if gm { Some(t) } else { crate::retrieval::strip(&t, None) } };
    let kind = s("kind")?;
    let mut header = format!("{}: {}", capitalize(if kind.is_empty() { "entity" } else { &kind })?, s("name")?);
    let subtype = s("subtype")?;
    if !subtype.is_empty() {
        header.push_str(&format!("\nSubtype: {subtype}"));
    }
    let summary = crate::edits::py_strip_pub(&clean(s("summary")?)?);
    if !summary.is_empty() {
        header.push_str(&format!("\nSummary: {summary}"));
    }
    let mut parts = vec![header];
    let body = crate::edits::py_strip_pub(&clean(s("body")?)?);
    if !body.is_empty() {
        parts.push(chead(&body, NPC_BODY_PREFIX_CHARS));
    }
    let raw = s("custom_fields_json")?;
    let fields = match serde_json::from_str::<Value>(if raw.is_empty() { "{}" } else { &raw }) {
        Ok(Value::Object(f)) => f,
        Ok(_) => return None,
        Err(_) => Map::new(),
    };
    let mut field_lines = vec![];
    for (k, v) in &fields {
        if matches!(v, Value::Null) || v == &json!("") || v == &json!([]) {
            continue;
        }
        let value = match v {
            Value::Array(a) => a.iter().map(py_str).collect::<Option<Vec<_>>>()?.join(", "),
            Value::Object(o) => o.iter().map(|(k, v)| py_str(v).map(|v| format!("{k}: {v}"))).collect::<Option<Vec<_>>>()?.join("; "),
            other => py_str(other)?,
        };
        let shown = if gm { value } else { crate::edits::py_strip_pub(&crate::retrieval::strip(&value, None)?) };
        if !shown.is_empty() {
            field_lines.push(format!("- {k}: {shown}"));
        }
    }
    if !field_lines.is_empty() {
        parts.push(format!("Custom fields:\n{}", field_lines.join("\n")));
    }
    let personality = crate::edits::py_strip_pub(&clean(s("roleplay_personality")?)?);
    if !personality.is_empty() {
        parts.push(format!("How you speak and behave (standing direction from the GM — follow it over any general instinct):\n{}", chead(&personality, NPC_MAX_PERSONALITY_CHARS)));
    }
    // entity_extra_context(notes, related, strip_gm_only=not gm)
    let eid = e.get("id")?.as_i64()?;
    let mut extra = vec![];
    let mut st = db.prepare_cached(&format!("SELECT content, content_is_html, visible_to_players FROM entity_notes WHERE entity_id = ?1{} ORDER BY created_at DESC LIMIT 10",
        if gm { "" } else { " AND visible_to_players = 1" })).ok()?;
    let notes: Vec<(Option<String>, Option<i64>)> = st.query_map([eid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<_, _>>().ok()?;
    let mut note_lines = vec![];
    for (content, html) in notes {
        let is_html = html.unwrap_or(0) != 0;
        if is_html && !crate::config::python_free() {
            return None; // a note stored as HTML: Python's markdown conversion
        }
        let content = content.unwrap_or_default();
        let content = if is_html { crate::sheet_import::html_to_sheet_text(&content) } else { content }; // no Python: its plain text
        let content = crate::edits::py_strip_pub(&if gm { content } else { crate::retrieval::strip(&content, None)? });
        if !content.is_empty() {
            note_lines.push(format!("- {content}"));
        }
    }
    if !note_lines.is_empty() {
        extra.push(format!("Notes:\n{}", note_lines.join("\n")));
    }
    let visible = if gm { "" } else { " AND (e.visible_to_players IS NOT 0 OR e.id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?2))" };
    let mut st = db.prepare_cached(&format!("SELECT DISTINCT e.name FROM entities e JOIN entity_links l ON l.target_id = e.id WHERE l.source_id = ?1{visible}")).ok()?;
    let mut names: Vec<String> = if gm {
        st.query_map([eid], |r| r.get::<_, Option<String>>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    } else {
        st.query_map([eid, viewer.0], |r| r.get::<_, Option<String>>(0)).ok()?.collect::<Result<Vec<_>, _>>().ok()?
    }.into_iter().map(|n| n.unwrap_or_default()).collect();
    names.sort();
    names.dedup();
    if !names.is_empty() {
        extra.push(format!("Related entities: {}", names.join(", ")));
    }
    let extra = extra.join("\n\n");
    if !extra.is_empty() {
        parts.push(extra);
    }
    Some(parts.into_iter().filter(|p| !crate::edits::py_strip_pub(p).is_empty()).collect::<Vec<_>>().join("\n\n"))
}

fn npc_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Job> {
    let eid: i64 = uri.path().strip_prefix("/api/npc-talk/")?.strip_suffix("/stream")?.parse().ok()?;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if !p.is_gm {
        let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
        if !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
            return None;
        }
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let Some(Value::String(message)) = b.get("message") else { return None };
    let flag = |k: &str| match b.get(k) { None => Some(false), Some(Value::Bool(t)) => Some(*t), _ => None };
    let (think, use_rag) = (flag("think")?, flag("use_rag")?);
    let model = match b.get("model") { None => String::new(), Some(Value::String(m)) => m.clone(), _ => return None };
    if use_rag && p.is_gm {
        return None; // the GM's lore retrieval (smart_world_context): Python's
    }
    let visible = if p.is_gm { "" } else { " AND (e.visible_to_players IS NOT 0 OR e.id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?3))" };
    let mut st = db.prepare_cached(&format!("SELECT e.* FROM entities e WHERE e.id = ?1 AND e.world_id = ?2{visible}")).ok()?;
    let npc = if p.is_gm { st.query_row(rusqlite::params![eid, wid], |r| crate::layout::row_map(r)) } else { st.query_row(rusqlite::params![eid, wid, p.user_id], |r| crate::layout::row_map(r)) }.ok()?;
    if !matches!(npc.get("kind").and_then(|k| k.as_str()), Some("character" | "creature" | "organization")) {
        return None;
    }
    let text = crate::edits::py_strip_pub(message);
    if text.is_empty() {
        return None;
    }
    let conv: Option<(i64, Option<String>)> = db.query_row("SELECT id, messages_json FROM chat_sessions WHERE world_id = ?1 AND user_id = ?2 AND surface = 'npc' AND entity_id = ?3 ORDER BY id LIMIT 1",
        rusqlite::params![wid, p.user_id, eid], |r| Ok((r.get(0)?, r.get(1)?))).ok();
    let mut history = match conv.as_ref().map(|c| c.1.clone().unwrap_or_default()) {
        None => vec![],
        Some(raw) => match serde_json::from_str::<Value>(if raw.is_empty() { "[]" } else { &raw }) {
            Ok(Value::Array(h)) => h,
            _ => return None,
        },
    };
    history.push(json!({"role": "user", "content": text}));
    let mut system = format!("{ROLEPLAY_SYSTEM}\n\n=== The character ===\n\n{}", identity_context(&db, &npc, (p.user_id, p.is_gm))?);
    let instructions = crate::retrieval::instructions_text(&db, wid, !p.is_gm)?;
    if !instructions.is_empty() {
        system.push_str(&format!("\n\n=== Standing setting notes from the GM — inform how you portray the character, never break character to mention them ===\n\n{instructions}"));
    }
    let mut messages = vec![];
    for m in &history[history.len().saturating_sub(NPC_MAX_MODEL_TURNS)..] {
        let Value::Object(m) = m else { return None };
        let Some(Value::String(role)) = m.get("role") else { return None };
        let content = match m.get("content") { None => String::new(), Some(Value::String(c)) => c.clone(), _ => return None };
        messages.push(json!({"role": role, "content": content}));
    }
    let requested = if p.is_gm && !model.is_empty() { model } else { surface_default(cfg, "ask_ai")? };
    let backend = backend(&db)?;
    let extra = if think { backend.thinking_predict() } else { Map::new() };
    let (cfg2, uid, title) = (cfg.clone(), p.user_id, npc.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
    let on_done = Box::new(move |answer: String| {
        let Some(db) = crate::writes::open(&cfg2) else { return };
        let mut all = history;
        all.push(json!({"role": "assistant", "content": answer}));
        let stored = nd_render::py_dumps(&Value::Array(all));
        use rusqlite::types::Value as Sql;
        let row: Option<i64> = db.query_row("SELECT id FROM chat_sessions WHERE world_id = ?1 AND user_id = ?2 AND surface = 'npc' AND entity_id = ?3 ORDER BY id LIMIT 1",
            rusqlite::params![wid, uid, eid], |r| r.get(0)).ok();
        match row {
            Some(id) => { crate::orm::update(&db, "chat_sessions", id, &[("messages_json", Sql::Text(stored))]); }
            None => {
                crate::orm::insert(&db, "chat_sessions", &[("world_id", Sql::Integer(wid)), ("user_id", Sql::Integer(uid)), ("surface", Sql::Text("npc".into())),
                    ("entity_id", Sql::Integer(eid)), ("title", Sql::Text(title)), ("messages_json", Sql::Text(stored))]);
            }
        }
    });
    Some(Job { backend, requested, system, messages, think, extra, cache: None, on_done: Some(on_done), detached: true })
}

/// `POST /api/npc-talk/<id>/stream`: the NPC's answer (the conversation saved on a clean finish), or None (Python's)
pub async fn npc_talk_stream(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let job = tokio::task::spawn_blocking(move || npc_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    Some(run(job))
}

const ASSIST_MAX_INTERACTIVE_CHARS: usize = 60_000;
const RECAP_NUM_PREDICT_DEFAULT: i64 = 1024;

/// One AI Assist call to make (`run_assist` for a free-text operation)
struct Assist {
    backend: Backend,
    op: String,
    model: String,
    system: String,
    user: String,
    think: bool,
    extra: Map<String, Value>,
}

/// `run_assist`'s prompt for a free-text operation: (system, user), Err(Some(message)) for its ValueError, Err(None) for an operation
/// that is not a free-text one (Python's)
fn assist_prompt(op: &str, content: &str, meta: &str, instruction: &str, lang: &str) -> Result<(String, String), Option<String>> {
    let systems = nd_render::app::data()["assist_systems"].as_object().ok_or(None)?;
    let base = systems.get(op).and_then(|v| v.as_str()).ok_or(None)?;
    let strip = crate::edits::py_strip_pub;
    if op == "custom" && strip(instruction).is_empty() {
        return Err(Some("The custom operation needs an instruction — say what the AI should do.".into()));
    }
    let compose = |instruction: &str| -> String {
        let mut parts = vec![];
        if !strip(instruction).is_empty() {
            parts.push(format!("GM instruction: {}", strip(instruction)));
        }
        if !strip(meta).is_empty() {
            parts.push(strip(meta));
        }
        if !strip(content).is_empty() {
            parts.push(format!("Content:\n{}", strip(content)));
        }
        parts.join("\n\n")
    };
    let mut user = compose(instruction);
    let mut system = base.to_string();
    if op == "translate" {
        let target = if !lang.is_empty() { lang } else if !instruction.is_empty() { instruction } else { "English" };
        system = format!("{system}\nTarget language: {}.", strip(target));
        user = compose("");
    }
    if op == "code_edit" && strip(instruction).is_empty() {
        return Err(Some("The code_edit operation needs an instruction — describe the change to make.".into()));
    }
    let needs_content = ["expand", "improve", "deslop", "summarize", "translate", "rules_rewrite", "world_summary", "folk_tale", "code_edit"].contains(&op);
    if needs_content && strip(content).is_empty() {
        return Err(Some(format!("Nothing to work on — the '{op}' operation needs some content first.")));
    }
    if op == "analyze" && strip(&user).is_empty() {
        return Err(Some("Nothing to analyze — add a name or some content first.".into()));
    }
    Ok((system, if user.is_empty() { "(empty draft)".into() } else { user }))
}

/// `_free_text_call`'s options: Thinking's widening, else the recap family's cap when nothing bounds the answer
fn assist_options(backend: &Backend, think: bool) -> Map<String, Value> {
    let mut extra = backend.thinking_predict_if(think);
    if !extra.contains_key("num_predict") {
        let configured = backend.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            extra.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    extra
}

/// An AssistBody as Pydantic reads it: the text fields, think, use_rag (None when Pydantic would reject or coerce something)
struct AssistBody {
    effort: String,
    op: String,
    fields: HashMap<&'static str, String>,
    think: bool,
    use_rag: bool,
    rag: (Option<i64>, Option<i64>),
}

fn assist_body(body: &[u8]) -> Option<AssistBody> {
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let Some(Value::String(op)) = b.get("op") else { return None };
    let mut fields = HashMap::new();
    for k in ["surface", "kind", "name", "summary", "body", "tags", "instruction", "lang", "model"] {
        let v = match b.get(k) {
            None => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(_) => return None,
        };
        fields.insert(k, v);
    }
    let mut rag = [None, None];
    for (i, k) in ["rag_entity_limit", "rag_notes_limit"].iter().enumerate() {
        match b.get(*k) {
            None | Some(Value::Null) => {}
            Some(Value::Number(n)) if n.is_i64() => rag[i] = n.as_i64(),
            Some(_) => return None,
        }
    }
    let flag = |k: &str| match b.get(k) { None => Some(false), Some(Value::Bool(t)) => Some(*t), _ => None };
    let effort = match b.get("effort") { Some(Value::String(e)) => e.trim().chars().take(24).collect(), _ => String::new() };
    Some(AssistBody { effort, op: op.clone(), fields, think: flag("think")?, use_rag: flag("use_rag")?, rag: (rag[0], rag[1]) })
}

impl AssistBody {
    fn f(&self, k: &str) -> &str {
        self.fields.get(k).map(String::as_str).unwrap_or("")
    }

    /// `_assist_meta`: compose_meta({Kind, Name, Current summary, Tags})
    fn meta(&self) -> String {
        [("Kind", "kind"), ("Name", "name"), ("Current summary", "summary"), ("Tags", "tags")].into_iter()
            .filter_map(|(label, k)| { let t = crate::edits::py_strip_pub(self.f(k)); (!t.is_empty()).then(|| format!("{label}: {t}")) })
            .collect::<Vec<_>>().join("\n")
    }
}

/// The caller as the assist routes check it: (page context, world id) for a GM or a GM-assistant in a world
fn assist_caller(db: &rusqlite::Connection, cfg: &Config, uri: &Uri, headers: &HeaderMap) -> Option<(crate::layout::PageCtx, i64)> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 || !(p.is_gm || p.role.as_deref() == Some("assistant")) {
        return None; // the 403 is Python's
    }
    let wid = p.world.as_ref()?.get("id")?.as_i64()?;
    Some((p, wid))
}

enum AssistPlan {
    Run(Assist),
    Refuse(String),
}

fn assist_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<(AssistPlan, i64)> {
    let db = crate::writes::open(cfg)?;
    let uid = assist_caller(&db, cfg, uri, headers)?.0.user_id;
    assist_plan_for(cfg, &db, body).map(|p| (p, uid))
}

fn assist_plan_for(cfg: &Config, db: &rusqlite::Connection, body: &[u8]) -> Option<AssistPlan> {
    let b = assist_body(body)?;
    if b.use_rag {
        return None; // the lore retrieval (smart_world_context): Python's
    }
    let content = if !b.f("body").is_empty() { b.f("body") } else { b.f("summary") };
    if content.chars().count() > ASSIST_MAX_INTERACTIVE_CHARS {
        return None;
    }
    let (system, user) = match assist_prompt(&b.op, content, &b.meta(), b.f("instruction"), b.f("lang")) {
        Ok(p) => p,
        Err(Some(message)) => return Some(AssistPlan::Refuse(message)),
        Err(None) => return None,
    };
    let backend = backend(db)?;
    let model = if !b.f("model").is_empty() { b.f("model").to_string() } else { surface_default(cfg, "assist")? };
    let model = if model.is_empty() { backend.model.clone() } else { model };
    let mut extra = assist_options(&backend, b.think);
    if !b.effort.is_empty() { extra.insert("_effort".into(), json!(b.effort)); }
    // "Expand" on an entity's page writes its description: the house layout
    let system = if b.op == "expand" && b.f("surface") == "entity-form" {
        let russian = crate::world_workbench::is_russian(content);
        format!("{system}{}", crate::world_workbench::paste::layout_line(b.f("kind"), russian, 0))
    } else { system };
    Some(AssistPlan::Run(Assist { backend, op: b.op.clone(), model, system, user, think: b.think, extra }))
}

/// `generate_chat` on the Unsloth backend (one non-streamed answer, Python's sentinel texts on a failure), with the retry of a refused
/// Thinking request
pub(crate) async fn generate_chat(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>) -> String {
    generate_chat_format(b, model, system, messages, think, extra, None).await
}

/// (SM-20) A request made again because its answer repeated itself: warmer, and (prose only: `chat_request` takes it back from JSON) with a presence penalty
fn nudge_after_loop(extra: &Map<String, Value>, opts: &mut Map<String, Value>) {
    if extra.contains_key("_loop_retry") {
        let t = opts.get("temperature").and_then(Value::as_f64).unwrap_or(0.7);
        opts.insert("temperature".into(), json!(((t + 0.2) * 100.0).round() / 100.0));
        opts.insert("presence_penalty".into(), json!(1.0));
    }
}

/// `chat_detail` for an answer that must not go round in circles (SM-20): one that does is asked for once more, warmer
pub(crate) async fn chat_detail_unlooped(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, format: Option<&Value>) -> ChatOut {
    let mut extra = extra.clone();
    extra.insert("_guard".into(), json!(true));
    let out = chat_detail(b, model, system, messages, think, &extra, format).await;
    if crate::world_workbench::light::repeating_tail(&out.text).is_none() {
        return out;
    }
    eprintln!("[ai] {model}: the answer repeated itself; asking once more");
    extra.insert("_loop_retry".into(), json!(true));
    let again = chat_detail(b, model, system, messages, think, &extra, format).await;
    if again.text.trim().is_empty() { out } else { again }
}

/// The body of one non-streamed chat call, and what it settled on: whether the model thinks (a structured call is "not thinking" for a profile model unless
/// the request chose a level) and the full message list (system first). Shared by `generate_chat_format` and `chat_detail`.
fn chat_request(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, format: Option<&Value>) -> (Map<String, Value>, bool, Vec<Value>) {
    let mut full: Vec<Value> = if system.is_empty() { vec![] } else { vec![json!({"role": "system", "content": system})] };
    full.extend(messages.iter().cloned());
    let think = task_think(b, model, think, extra, format.is_some());
    let mut opts = b.call_options(model, think, extra);
    nudge_after_loop(extra, &mut opts);
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(full.clone()));
    body.insert("stream".into(), json!(false));
    body.extend(translate_options(&opts));
    match extra.get("_budget").and_then(Value::as_i64) {
        Some(n) => { body.insert("max_tokens".into(), json!(n)); }
        None => fit_max_tokens(b, model, think, extra, &full, &mut body),
    }
    // (SM-07) a JSON answer repeats keys and quotes by design: no penalty, not the user's and not Studio's per-family default (1.5 for Qwen)
    if format.is_some() || extra.get("_task").and_then(Value::as_str) == Some("structured") {
        body.insert("presence_penalty".into(), json!(0));
        body.remove("frequency_penalty");
        body.remove("repetition_penalty");
    }
    let (kwargs, effort) = thinking_params(b, model, think, extra);
    body.insert("chat_template_kwargs".into(), kwargs);
    if let Some(e) = effort { body.insert("reasoning_effort".into(), json!(e)); }
    if let Some(f) = format {
        body.insert("response_format".into(), json!({"type": "json_schema", "json_schema": {"name": "response", "schema": f}}));
    }
    (body, think, full)
}

/// What one chat call came back with, in pieces (the stats run keeps them to tell the GM what the model did).
#[derive(Debug, Clone, Default)]
pub(crate) struct ChatOut {
    /// the answer text with any leaked reasoning removed ("" when there is none)
    pub text: String,
    /// the answer text as the server sent it
    pub content: String,
    /// `reasoning_content` (or `reasoning`) as the server sent it
    pub reasoning: String,
    /// `finish_reason`, "" when not reported
    pub finish: String,
    /// HTTP status; 0 = the server was not reached or its answer could not be read
    pub status: u16,
    /// the transport / HTTP error text ("" when the call succeeded)
    pub error: String,
    /// characters of reasoning that were inside the answer text and were removed
    pub leaked: usize,
    /// what the request asked for: max_tokens, thinking switch, effort, schema
    pub sent: Value,
}

/// One non-streamed chat call that reports everything instead of a sentinel text: no automatic retries (the caller owns the ladder), only the
/// retry of a refused Thinking request. `format` is sent as `response_format`; an HTTP error is returned, never hidden.
pub(crate) async fn chat_detail(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, format: Option<&Value>) -> ChatOut {
    let (mut body, think, _full) = chat_request(b, model, system, messages, think, extra, format);
    let mut out = ChatOut::default();
    let mut retried = false;
    loop {
        out.sent = json!({
            "max_tokens": body.get("max_tokens").cloned().unwrap_or(Value::Null),
            "enable_thinking": body.get("chat_template_kwargs").and_then(|k| k.get("enable_thinking")).cloned().unwrap_or(Value::Null),
            "reasoning_effort": body.get("reasoning_effort").cloned().unwrap_or(Value::Null),
            "response_format": body.contains_key("response_format"),
        });
        let guard = extra.contains_key("_guard");
        let (status, bytes) = match call::exchange(b, model, &body, guard).await {
            Ok(r) => r,
            Err(e) => { out.status = 0; out.error = e.text(); return out; }
        };
        out.status = status;
        if out.status >= 400 {
            let message = match serde_json::from_slice::<Value>(&bytes) {
                Ok(Value::Object(o)) => match o.get("error") {
                    Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                    Some(Value::String(s)) if !s.is_empty() => s.clone(),
                    _ => o.get("detail").map(|d| d.to_string()).unwrap_or_default(),
                },
                _ => String::from_utf8_lossy(&bytes).chars().take(500).collect(),
            };
            let message = if message.is_empty() { format!("HTTP {}", out.status) } else { message };
            if think && !retried && thinking_rejection(out.status as i64, &message) {
                // a model that refuses the thinking switch: the same call once without it
                retried = true;
                body.insert("chat_template_kwargs".into(), json!({"enable_thinking": false}));
                body.remove("reasoning_effort");
                continue;
            }
            out.error = message.chars().take(500).collect();
            return out;
        }
        let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
            out.error = "the model server's answer is not JSON".into();
            return out;
        };
        if let Some(s) = crate::speed::CallSpeed::from_response(&data) {
            crate::speed::record(model, &s);
        }
        let choice = data.get("choices").and_then(|c| c.as_array()).and_then(|c| c.first()).cloned().unwrap_or(json!({}));
        let msg = choice.get("message").cloned().unwrap_or(json!({}));
        out.content = match msg.get("content") {
            Some(Value::String(s)) => s.clone(),
            // a list of parts ([{type: text, text}]) as some servers send
            Some(Value::Array(parts)) => parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join(""),
            _ => String::new(),
        };
        out.reasoning = ["reasoning_content", "reasoning"].iter().find_map(|k| msg.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty())).unwrap_or("").to_string();
        out.finish = choice.get("finish_reason").and_then(Value::as_str).unwrap_or("").to_string();
        if !out.content.is_empty() {
            out.text = strip_leaked_reasoning_logged(&out.content, model, "a stats draft");
            out.leaked = out.content.chars().count().saturating_sub(out.text.chars().count());
        }
        return out;
    }
}

/// `generate_chat(..., format=schema)`: structured output as `response_format`, retried in plain mode when the backend has no grammar
/// engine for it.
/// (SM-09) Reasoning with no answer is asked again once without thinking ("Answer now."); a Large model whose thought was cut by the length limit first gets
/// the same request with twice the limit, unless the thought was going round in circles.
pub(crate) async fn generate_chat_format(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>,
                                         format: Option<&Value>) -> String {
    generate_chat_reasoned(b, model, system, messages, think, extra, format).await.0
}

/// `generate_chat_format` with the answer's reasoning as the server sent it apart from the text ("" when it sent none) (LM-20)
pub(crate) async fn generate_chat_reasoned(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>,
                                           format: Option<&Value>) -> (String, String) {
    let (mut text, mut thought, mut reasoning) = generate_once(b, model, system, messages, think, extra, format).await;
    let cut = thought.as_ref().filter(|t| t.cut && !t.looped).map(|t| t.sent);
    if let Some(sent) = cut.filter(|_| !extra.contains_key("_user_cap") && tier_of_request(b, model, extra) == crate::world_workbench::light::Tier::Large) {
        let mut full: Vec<Value> = vec![json!({"role": "system", "content": system})];
        full.extend(messages.iter().cloned());
        if let Some(more) = raised_budget(b, &full, sent) {
            let mut raised = extra.clone();
            raised.insert("_budget".into(), json!(more));
            (text, thought, reasoning) = generate_once(b, model, system, messages, think, &raised, format).await;
        }
    }
    if thought.is_some() {
        eprintln!("[ai] {model}: {ONLY_THOUGHT}");
        (text, _, reasoning) = generate_once(b, model, system, &answer_now(messages), false, extra, format).await;
    }
    (text, reasoning)
}

/// An answer that was reasoning only; `cut`: stopped by a length limit that was sent (`sent` tokens); `looped`: it was going round in circles
struct Thought {
    cut: bool,
    sent: i64,
    looped: bool,
}

/// One non-streamed request: its text (or the sentence saying what went wrong), and whether it was a thought with no answer
async fn generate_once(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>,
                       format: Option<&Value>) -> (String, Option<Thought>, String) {
    let (body, think, full) = chat_request(b, model, system, messages, think, extra, format);
    let sent = body.get("max_tokens").and_then(Value::as_i64);
    let (status, bytes) = match call::exchange(b, model, &body, false).await {
        Ok(r) => r,
        Err(call::Failure::Connect(e)) => return (format!("[AI unavailable: ConnectError: {e}]"), None, String::new()),
        Err(call::Failure::Read(e)) => return (format!("[AI unavailable: ReadError: {e}]"), None, String::new()),
        Err(e) => return (format!("[AI unavailable: {}]", e.text()), None, String::new()),
    };
    if status >= 400 {
        let message = match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(o)) => match o.get("error") {
                Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => String::new(),
            },
            _ => String::from_utf8_lossy(&bytes).chars().take(500).collect(),
        };
        let message = if message.is_empty() { format!("HTTP {status}") } else { message };
        if format.is_some() && message.contains("response_format") {
            return Box::pin(generate_once(b, model, system, messages, think, extra, None)).await;
        }
        // (LM-20) a request that carries earlier reasoning is refused for that first: the caller takes it off and asks again, and thinking stays on
        if think && thinking_rejection(status as i64, &message) && !messages.iter().any(|m| m.get("reasoning_content").is_some()) {
            let thinks = model == "unsloth/gemma-4-26B-A4B-it-GGUF" || crate::edits::py_truthy_pub(b.per_model.get(model).and_then(|m| m.get("thinking")));
            record_thinking(model, true, true, thinks);
            let mut retry = full;
            if thinks {
                match retry.first_mut() {
                    Some(Value::Object(first)) if first.get("role") == Some(&json!("system")) => {
                        let c = match first.get("content") { Some(Value::String(c)) => c.clone(), _ => String::new() };
                        first.insert("content".into(), json!(format!("<|think|>{c}")));
                    }
                    _ => retry.insert(0, json!({"role": "system", "content": "<|think|>"})),
                }
            }
            return Box::pin(generate_once(b, model, "", &retry, false, extra, None)).await;
        }
        return (format!("[AI error: Unsloth {status}: {message}]"), None, String::new());
    }
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else { return ("[AI unavailable: JSONDecodeError: the backend's answer is not JSON]".into(), None, String::new()) };
    record_thinking(model, think, false, false);
    if let Some(s) = crate::speed::CallSpeed::from_response(&data) {
        crate::speed::record(model, &s);
    }
    let choice = data.get("choices").and_then(|c| c.as_array()).and_then(|c| c.first()).cloned().unwrap_or(json!({}));
    let msg = choice.get("message").cloned().unwrap_or(json!({}));
    let content = msg.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
    let reasoning = msg.get("reasoning_content").and_then(|t| t.as_str()).unwrap_or("");
    let mut inline = 0;
    if !content.is_empty() {
        let stripped = strip_leaked_reasoning_logged(&content, model, "a saved answer");
        inline = content.chars().count().saturating_sub(stripped.chars().count());
        if !stripped.is_empty() {
            return (stripped, None, reasoning.to_string());
        }
    }
    let thinking = reasoning.chars().count() + inline;
    if thinking > 0 {
        let cut = sent.is_some() && choice.get("finish_reason").and_then(Value::as_str) == Some("length");
        // a thought the server left inside the answer text is looked at too
        let looped = if reasoning.is_empty() { crate::world_workbench::light::repeating_tail(&content) } else { crate::world_workbench::light::repeating_exactly(reasoning) }.is_some();
        return (format!("[empty response from {model} — it produced {thinking} character(s) of hidden \"thinking\" output but no final answer (usually means it ran out of output budget mid-reasoning). Try a shorter prompt, a higher response-length limit, or a non-reasoning model.]"), Some(Thought { cut, sent: sent.unwrap_or(0), looped }), String::new());
    }
    let detail = match choice.get("finish_reason").and_then(|r| r.as_str()).filter(|r| !r.is_empty()) {
        Some(d) => format!("done_reason={d}"),
        None => "no done_reason reported".into(),
    };
    (format!("[empty response from {model} ({detail}) — try a different model, or check the Unsloth server logs]"), None, String::new())
}

/// Reasoning that reached the text an answer is made of (a server that did not split it into `reasoning_content`): a closed `<think>` / `<thinking>` /
/// `<reasoning>` / `<thought>` span, a span that never closed (cut from its opening to the end), a lone closing tag (Qwen3.x's template opens the block in the
/// prompt, so only `</think>` comes back: everything before the last one is reasoning), and Inkling's `<|content_thinking|>`..`<|end_message|>` span. Returns the
/// trimmed text and whether anything was removed.
pub(crate) fn strip_leaked_reasoning(text: &str) -> (String, bool) {
    const SPANS: [(&str, &str); 5] = [("<think>", "</think>"), ("<thinking>", "</thinking>"), ("<reasoning>", "</reasoning>"), ("<thought>", "</thought>"), ("<|content_thinking|>", "<|end_message|>")];
    let mut t = text.to_string();
    let mut hit = false;
    for (open, close) in SPANS {
        // built into a new string: removing in place would move the rest of the text once per span
        if t.contains(open) {
            hit = true;
            let (mut kept, mut rest) = (String::with_capacity(t.len()), t.as_str());
            while let Some(i) = rest.find(open) {
                kept.push_str(&rest[..i]);
                match rest[i + open.len()..].find(close) {
                    Some(j) => rest = &rest[i + open.len() + j + close.len()..],
                    None => { rest = ""; break; }
                }
            }
            kept.push_str(rest);
            t = kept;
        }
        if close.starts_with("</") {
            if let Some(i) = t.rfind(close) {
                hit = true;
                t.replace_range(..i + close.len(), "");
            }
        }
    }
    (crate::edits::py_strip_pub(&t), hit)
}

/// `strip_leaked_reasoning` with the warning in the log when something was removed (`what` names the call)
pub(crate) fn strip_leaked_reasoning_logged(text: &str, model: &str, what: &str) -> String {
    let (clean, hit) = strip_leaked_reasoning(text);
    if hit {
        eprintln!("nd-gateway: warning: reasoning leaked into {what} from {model} ({} characters); it was removed from the answer", text.chars().count().saturating_sub(clean.chars().count()));
    }
    clean
}

/// `_clean_degenerate_recap`: leaked chat-template tokens removed, a hallucinated new turn cut off, repeated lines collapsed
fn clean_degenerate(text: &str) -> String {
    clean_degenerate_t(text).0
}

/// `_clean_degenerate_recap` with its `truncated` flag
fn clean_degenerate_t(text: &str) -> (String, bool) {
    if text.is_empty() {
        return (String::new(), false);
    }
    static TOKEN: OnceLock<regex::Regex> = OnceLock::new();
    static ROLE: OnceLock<regex::Regex> = OnceLock::new();
    let t = TOKEN.get_or_init(|| regex::Regex::new(r"<\|[^<>|]{0,40}\|>").unwrap()).replace_all(text, "").replace("<start_of_turn>", "").replace("<end_of_turn>", "");
    let role = ROLE.get_or_init(|| regex::Regex::new(r"(?i)^(system|user|assistant|model)$").unwrap());
    let mut cleaned: Vec<&str> = vec![];
    let mut truncated = false;
    for line in t.split('\n') {
        let stripped = crate::edits::py_strip_pub(line);
        if role.is_match(&stripped) && cleaned.iter().any(|l| !crate::edits::py_strip_pub(l).is_empty()) {
            truncated = true;
            break;
        }
        if !stripped.is_empty() && cleaned.last().is_some_and(|l| crate::edits::py_strip_pub(l) == stripped) {
            continue;
        }
        cleaned.push(line);
    }
    (cleaned.join("\n").trim_end_matches(|c: char| c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)).to_string(), truncated)
}

/// `POST /api/ai/assist` for a free-text operation: {op, mode: "text", text, model}, or a 502 with the failure text; None (Python's) otherwise
pub async fn ai_assist(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let background = crate::tasks::wants_background(&headers);
    let path = uri.path().to_string();
    let h = headers.clone();
    let (plan, uid) = tokio::task::spawn_blocking(move || assist_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    if background {
        // X-ND-Background: 202 now, the answer kept for GET /api/ai/tasks/<id> (app/ai_background.py)
        return Some(crate::tasks::start(uid, &path, &h, async move { assist_answer(plan).await.unwrap_or_else(|| Response::new(Body::empty())) }));
    }
    assist_answer(plan).await
}

async fn assist_answer(plan: AssistPlan) -> Option<Response<Body>> {
    let a = match plan {
        AssistPlan::Run(a) => a,
        AssistPlan::Refuse(message) => {
            return Response::builder().status(StatusCode::BAD_REQUEST).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
                .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": message})))).ok();
        }
    };
    let system = a.system.clone();
    let text = clean_degenerate(&generate_chat(&a.backend, &a.model, &system, &[json!({"role": "user", "content": a.user})], a.think, &a.extra).await);
    if text.starts_with("[AI ") || text.starts_with("[empty response") {
        return Response::builder().status(StatusCode::BAD_GATEWAY).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
            .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": text})))).ok();
    }
    crate::edits::json_response(&json!({"op": a.op, "mode": "text", "text": text, "model": a.model}))
}

// ── the AI Assist job (POST /api/ai/assist-job, app/audio_jobs.py's purpose="ai_assist") ──

fn assist_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let (p, wid) = assist_caller(&db, cfg, uri, headers)?;
    let b = assist_body(body)?;
    // run_assist's ValueErrors surface on the job row at run time; an operation that is not a free-text one is Python's
    if matches!(assist_prompt(&b.op, "", "", "", ""), Err(None)) {
        return None;
    }
    backend(&db)?;
    let model = if !b.f("model").is_empty() { b.f("model").to_string() } else { surface_default(cfg, "assist")? };
    let surface = if b.f("surface").is_empty() { "assist" } else { b.f("surface") };
    let strip = crate::edits::py_strip_pub;
    let (instruction, lang) = (strip(b.f("instruction")), strip(b.f("lang")));
    let mut params = Map::new();
    for (k, v) in [("op", b.op.clone()), ("surface", surface.to_string()), ("meta", b.meta()), ("instruction", instruction.clone()), ("lang", lang)] {
        params.insert(k.into(), json!(v));
    }
    use rusqlite::types::Value as Sql;
    let opt_text = |t: String| if t.is_empty() { Sql::Null } else { Sql::Text(t) };
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    let id = crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("ai_assist".into())),
        ("filename", Sql::Text(format!("AI assist · {surface}"))), ("status", Sql::Text("pending".into())),
        ("created_by_user_id", Sql::Integer(p.user_id)), ("model", opt_text(model)), ("think", Sql::Integer(b.think as i64)),
        ("extra_instructions", opt_text(instruction)), ("use_rag", Sql::Integer((b.use_rag && p.is_gm) as i64)), ("rag_entity_limit", opt_int(b.rag.0)),
        ("rag_notes_limit", opt_int(b.rag.1)), ("assist_params_json", Sql::Text(nd_render::py_dumps(&Value::Object(params)))),
        ("transcript", Sql::Text(b.f("body").to_string())), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])?;
    Some(id)
}

/// `POST /api/ai/assist-job`: {job_id}, the job run here; None (Python's) for what the gateway does not run
pub async fn ai_assist_job(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || assist_job_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_assist_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

/// `create_assist_job(world_id, op=..., surface=..., content=..., meta=..., instruction=..., model=..., think=...)` for a caller that is not
/// the interactive assist route (Code Assist): the row, no RAG; the caller starts it with `start_assist_job_pub`
pub(crate) fn insert_assist_job(db: &rusqlite::Connection, world_id: i64, user_id: i64, op: &str, surface: &str, content: &str, meta: &str, instruction: &str, model: &str, think: bool) -> Option<i64> {
    use rusqlite::types::Value as Sql;
    let instruction = crate::edits::py_strip_pub(instruction);
    let params = json!({"op": op, "surface": surface, "meta": meta, "instruction": instruction, "lang": ""});
    let opt = |t: &str| if t.is_empty() { Sql::Null } else { Sql::Text(t.to_string()) };
    crate::orm::insert(db, "audio_jobs", &[("world_id", Sql::Integer(world_id)), ("purpose", Sql::Text("ai_assist".into())),
        ("filename", Sql::Text(format!("AI assist · {surface}"))), ("status", Sql::Text("pending".into())), ("created_by_user_id", Sql::Integer(user_id)),
        ("model", opt(model)), ("think", Sql::Integer(think as i64)), ("extra_instructions", opt(&instruction)), ("use_rag", Sql::Integer(0)),
        ("assist_params_json", Sql::Text(nd_render::py_dumps(&params))), ("transcript", Sql::Text(content.to_string())), ("audio_path", Sql::Text(String::new())),
        ("delete_after", Sql::Integer(0))])
}

pub(crate) fn start_assist_job_pub(id: i64) {
    start_assist_job(id)
}

fn start_assist_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_assist_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `start_resume_job` for a single-phase row the gateway runs (ai_assist, session_log_recap: straight back to "summarizing") and
/// its run started
pub fn resume_assist_job(db: &rusqlite::Connection, id: i64, reset_attempts: bool) -> Option<()> {
    use rusqlite::types::Value as Sql;
    let (resumed, checkpoint): (i64, Option<String>) = db.query_row("SELECT COALESCE(resumed_count, 0), checkpoint_json FROM audio_jobs WHERE id = ?1", [id],
        |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    let cp = checkpoint.filter(|c| !c.is_empty()).and_then(|c| serde_json::from_str::<Value>(&c).ok());
    let num = |k: &[&str]| cp.as_ref().and_then(|c| k.iter().find_map(|k| c.get(*k).and_then(|v| v.as_i64()).filter(|n| *n != 0))).map_or(Sql::Null, Sql::Integer);
    crate::orm::update(db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into())), ("error", Sql::Text(String::new())),
        ("chunk_current", num(&["chunks_done", "parts_done"])), ("chunk_total", num(&["chunk_total"])), ("resumed_count", Sql::Integer(if reset_attempts { 0 } else { resumed + 1 })),
        ("run_started_at", Sql::Text(crate::orm::now_stamp())), ("finished_at", Sql::Null)])?;
    let purpose: Option<String> = db.query_row("SELECT purpose FROM audio_jobs WHERE id = ?1", [id], |r| r.get(0)).ok()?;
    match purpose.as_deref() {
        Some("session_log_recap") => start_log_recap_job(id),
        Some("world_summary") => start_world_summary_job(id),
        Some("condense") => start_condense_job(id),
        Some("facts_parse") => start_facts_parse_job(id),
        Some("session_recap") => {
            let (audio, transcript, cp): (Option<String>, Option<String>, Option<String>) = db.query_row("SELECT audio_path, transcript, checkpoint_json FROM audio_jobs WHERE id = ?1", [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
            let transcribing = cp.as_deref().is_some_and(|c| c.contains("\"phase\": \"transcribe\""));
            if audio.as_deref().is_some_and(|a| !a.is_empty()) && (transcript.as_deref().unwrap_or("").is_empty() || transcribing) {
                crate::orm::update(db, "audio_jobs", id, &[("status", Sql::Text("transcribing".into()))])?;
                start_audio_job_pub(id)
            } else {
                start_text_recap_job(id)
            }
        }
        _ => start_assist_job(id),
    }
    Some(())
}

/// `_run_job` for purpose="ai_assist": the AI slot, then one run_assist call; the row ends done (result_json), or error
async fn run_assist_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<(Assist, String), String>> {
        let db = crate::writes::open(&c)?;
        let row = db.query_row("SELECT model, think, transcript, assist_params_json, use_rag, rag_entity_limit, rag_notes_limit, world_id FROM audio_jobs WHERE id = ?1", [id],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?,
                (r.get::<_, Option<i64>>(4)?, r.get::<_, Option<i64>>(5)?, r.get::<_, Option<i64>>(6)?, r.get::<_, Option<i64>>(7)?)))).ok()?;
        let (model, think, transcript, params, (use_rag, rag_e, rag_n, job_world)) = row;
        let model = match model.filter(|m| !m.is_empty()) { Some(m) => m, None => surface_default(&c, "recap").unwrap_or_default() };
        let think = think.map_or(true, |t| t != 0);
        let params = params.as_deref().filter(|p| !p.is_empty()).and_then(|p| serde_json::from_str::<Value>(p).ok()).unwrap_or(json!({}));
        let pg = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        let op = pg("op");
        let set = |fields: &[(&str, rusqlite::types::Value)]| crate::orm::update(&db, "audio_jobs", id, fields);
        set(&[("status", rusqlite::types::Value::Text("summarizing".into()))]);
        let transcript = transcript.unwrap_or_default();
        let (system, user) = match assist_prompt(&op, &transcript, &pg("meta"), &pg("instruction"), &pg("lang")) {
            Ok((system, user)) => {
                // the job's lore (_build_rag_context on the input itself), never for code_edit
                let query = [transcript.clone(), pg("meta"), pg("instruction")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n");
                let lore = match (use_rag.unwrap_or(0) != 0, job_world.filter(|w| *w != 0)) {
                    (true, Some(w)) if !crate::edits::py_strip_pub(&query).is_empty() =>
                        crate::retrieval::build_rag_context(&db, w, &query, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[]).unwrap_or_default(),
                    _ => String::new(),
                };
                (if op == "code_edit" { system } else { with_world_context(&system, &lore) }, user)
            }
            Err(m) => return Some(Err(format!("ValueError: {}", m.unwrap_or_else(|| format!("Unknown AI assist operation: '{op}'"))))),
        };
        // run_assist checks its input before it ever asks a backend
        let Some(backend) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = if model.is_empty() { backend.model.clone() } else { model };
        let extra = assist_options(&backend, think);
        Some(Ok((Assist { backend, op, model, system, user, think, extra }, String::new())))
    }).await.ok().flatten();
    use rusqlite::types::Value as Sql;
    let finish = move |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(db) = crate::writes::open(&c) {
                let mut f = fields;
                f.push(("finished_at", Sql::Text(crate::orm::now_stamp())));
                crate::orm::update(&db, "audio_jobs", id, &f);
            }
        })
    };
    let a = match prep {
        None => return,
        Some(Err(e)) => {
            let _ = finish(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e)), ("checkpoint_json", Sql::Text(String::new()))]).await;
            return;
        }
        Some(Ok((a, _))) => a,
    };
    let text = clean_degenerate(&generate_chat(&a.backend, &a.model, &a.system, &[json!({"role": "user", "content": a.user})], a.think, &a.extra).await);
    let failed = text.starts_with("[AI ") || text.starts_with("[empty response");
    let fields = if failed {
        vec![("status", Sql::Text("error".into())), ("error", Sql::Text(text)), ("checkpoint_json", Sql::Text(String::new()))]
    } else {
        let result = json!({"op": a.op, "mode": "text", "text": text, "model": a.model});
        vec![("status", Sql::Text("done".into())), ("result_json", Sql::Text(nd_render::py_dumps(&result))), ("checkpoint_json", Sql::Text(String::new()))]
    };
    let _ = finish(fields).await;
}

/// `POST /api/audio-jobs/<id>/cancel` for a job running here (the rest - Python's own jobs, its 400s, resume - is Python's: a job this
/// process held that Python resumes runs there, app/job_owner.py's `release` taking it over)
pub async fn audio_job_cancel(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/audio-jobs/")?.strip_suffix("/cancel")?.parse().ok()?;
    if !crate::jobs::is_running("audio_jobs", id) {
        return None;
    }
    tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        let (p, wid) = assist_caller(&db, &cfg, &uri, &headers)?;
        if !p.is_gm && crate::pages::edit_level(&p, p.world.as_ref()?, "background_jobs") != Some(true) {
            return None;
        }
        let status: String = db.query_row("SELECT status FROM audio_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
            |r| Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())).ok()?;
        if !matches!(status.as_str(), "pending" | "transcribing" | "summarizing") || !crate::jobs::abort("audio_jobs", id) {
            return None;
        }
        use rusqlite::types::Value as Sql;
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("cancelled".into())), ("error", Sql::Text("Cancelled by GM.".into())),
            ("finished_at", Sql::Text(crate::orm::now_stamp()))])?;
        // a cancelled recording's file goes, as _run_job's `finally` removes it (an interrupted one is kept to resume)
        let (audio, delete_after): (Option<String>, Option<i64>) = db.query_row("SELECT audio_path, delete_after FROM audio_jobs WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        if delete_after.unwrap_or(0) != 0 {
            if let Some(a) = audio.filter(|a| !a.is_empty()) { let _ = std::fs::remove_file(a); }
        }
        crate::edits::json_response(&json!({"ok": true}))
    }).await.ok()?
}


/// `POST /api/audio-jobs/<id>/resume` (app/routers/audio_jobs.py `api_audio_job_resume` + `start_resume_job`): a job a restart left "interrupted" continues from its checkpoint
pub async fn audio_job_resume(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/audio-jobs/")?.strip_suffix("/resume")?.parse().ok()?;
    let c2 = cfg.clone();
    let (u2, h2) = (uri.clone(), headers.clone());
    let started = tokio::task::spawn_blocking(move || -> Option<Result<(), Response<Body>>> {
        let db = crate::writes::open(&c2)?;
        let (p, wid) = assist_caller(&db, &c2, &u2, &h2)?;
        if !p.is_gm && crate::pages::edit_level(&p, p.world.as_ref()?, "background_jobs") != Some(true) {
            return None;
        }
        let job = db.query_row("SELECT status, purpose, audio_path, transcript, checkpoint_json FROM audio_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
            |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(), r.get::<_, Option<String>>(4)?.unwrap_or_default()))).ok();
        let Some((status, purpose, audio, transcript, checkpoint)) = job else { return Some(Err(crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Not Found"))) };
        let bad = |m: &str| Some(Err(crate::ai_more::detail(axum::http::StatusCode::BAD_REQUEST, m)));
        if status != "interrupted" {
            return bad("Only a job paused by a server restart can be resumed this way.");
        }
        let single = matches!(purpose.as_str(), "session_log_recap" | "ai_assist" | "world_summary");
        if !single && audio.is_empty() && transcript.is_empty() {
            return bad("This job's audio is gone and it has no transcript to resume from \u{2014} please re-upload.");
        }
        let phase = serde_json::from_str::<Value>(&checkpoint).ok().and_then(|c| c.get("phase").and_then(|p| p.as_str()).map(str::to_string));
        let summarizing = phase.as_deref() == Some("summarize") || (phase.is_none() && !transcript.is_empty()) || single;
        if !summarizing && (audio.is_empty() || !std::path::Path::new(&audio).is_file()) {
            return bad("This job's audio file is gone \u{2014} please re-upload to redo the recording.");
        }
        resume_assist_job(&db, id, true)?;
        Some(Ok(()))
    }).await.ok()??;
    match started {
        Err(r) => Some(r),
        Ok(()) => crate::apis::audio_job_status_pub(&cfg, &uri, &headers, id),
    }
}

/// `POST /api/audio-jobs/<id>/resummarize` (app/routers/audio_jobs.py `api_audio_job_resummarize` + `start_resummarize_job`): the summary run again over
/// the job's saved transcript with the model and settings the form carries - the step after "choose the model and summary settings after transcribing"
/// (status "transcribed"), and the Retry summary of a failed one. Python's 400s are answered here too; a value this parser cannot read exactly declines.
pub async fn audio_job_resummarize(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    use crate::ai_more::detail;
    use axum::http::StatusCode;
    let id: i64 = uri.path().strip_prefix("/api/audio-jobs/")?.strip_suffix("/resummarize")?.parse().ok()?;
    let started = tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        let (p, wid) = assist_caller(&db, &cfg, &uri, &headers)?;
        if !p.is_gm && crate::pages::edit_level(&p, p.world.as_ref()?, "background_jobs") != Some(true) {
            return None; // the 403 is Python's
        }
        let job: Map<String, Value> = match db.query_row("SELECT * FROM audio_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid], |r| crate::layout::row_map(r)) {
            Ok(j) => j,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Some(crate::idpages::refusal(404)),
            Err(_) => return None,
        };
        let f = small_form(&headers, &body)?;
        let think = form_bool(&f, "think", true)?;
        let use_rag = match f.get("use_rag") { None => None, Some(_) => Some(form_bool(&f, "use_rag", false)?) };
        // the route's `_int`: blank / absent = no value; digits = the number; anything else is its own 400 (non-ASCII digits are str.isdigit's: decline)
        let int = |label: &str, k: &str| -> Result<Option<i64>, Option<Response<Body>>> {
            let Some(raw) = f.get(k) else { return Ok(None) };
            let t = raw.trim();
            if t.is_empty() {
                return Ok(None);
            }
            if !t.is_ascii() {
                return Err(None);
            }
            if !t.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Some(detail(StatusCode::BAD_REQUEST, format!("{label} must be a whole number."))));
            }
            t.parse::<i64>().map(Some).map_err(|_| None)
        };
        let (min_t, max_t, rag_e, rag_n) = match (int("Min tokens", "min_tokens"), int("Max tokens", "max_tokens"), int("Entity limit", "rag_entity_limit"), int("Notes limit", "rag_notes_limit")) {
            (Ok(a), Ok(b), Ok(c), Ok(d)) => (a, b, c, d),
            (Err(r), ..) | (_, Err(r), ..) | (_, _, Err(r), _) | (.., Err(r)) => return r,
        };
        let sets_length = f.get("min_tokens").is_some() || f.get("max_tokens").is_some();
        let strictness = f.get("strictness").map(str::to_string).filter(|t| !t.is_empty());
        let model = f.get("model").unwrap_or("").trim().to_string();
        let extra = f.get("extra_instructions").unwrap_or("").to_string();
        let bad = |m: &str| Some(detail(StatusCode::BAD_REQUEST, m));
        // start_resummarize_job's checks, in its order
        let text = |k: &str| job.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
        if text("purpose") != "session_recap" {
            return bad("Only session-recap jobs can be re-summarized.");
        }
        if text("transcript").is_empty() {
            return bad("This job has no transcript yet to summarize.");
        }
        if matches!(text("status").as_str(), "pending" | "transcribing" | "summarizing") {
            return bad("This job is already in progress.");
        }
        if strictness.as_deref().is_some_and(|t| t != "guideline" && t != "firm") {
            return bad("strictness must be guideline or firm for a session summary.");
        }
        for (label, v) in [("Min tokens", min_t), ("Max tokens", max_t)] {
            if v.is_some_and(|v| !(1..=200000).contains(&v)) {
                return bad(&format!("{label} must be between 1 and 200000."));
            }
        }
        if min_t.zip(max_t).is_some_and(|(a, b)| a != 0 && b != 0 && a > b) {
            return bad("Min tokens can't be greater than max tokens.");
        }
        use rusqlite::types::Value as Sql;
        let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
        let chosen_model = if model.is_empty() { text("model") } else { model };
        let chosen_extra = { let t = crate::edits::py_strip_pub(&extra); if t.is_empty() { text("extra_instructions") } else { t } };
        let mut fields: Vec<(&str, Sql)> = vec![("status", Sql::Text("summarizing".into())), ("error", Sql::Text(String::new())), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
            ("model", if chosen_model.is_empty() { Sql::Null } else { Sql::Text(chosen_model) }),
            ("extra_instructions", if chosen_extra.is_empty() { Sql::Null } else { Sql::Text(chosen_extra) }), ("think", Sql::Integer(think as i64)),
            ("checkpoint_json", Sql::Text(String::new())), ("resumed_count", Sql::Integer(0)), ("run_started_at", Sql::Text(crate::orm::now_stamp())), ("finished_at", Sql::Null)];
        if sets_length {
            fields.push(("min_tokens", opt_int(min_t)));
            fields.push(("max_tokens", opt_int(max_t)));
        }
        if let Some(st) = strictness {
            fields.push(("condense_strictness", Sql::Text(st)));
        }
        if let Some(r) = use_rag {
            // RAG reads the whole world, secrets included: only a GM may switch it on
            fields.push(("use_rag", Sql::Integer((r && p.is_gm) as i64)));
            fields.push(("rag_entity_limit", opt_int(rag_e)));
            fields.push(("rag_notes_limit", opt_int(rag_n)));
        }
        crate::orm::update(&db, "audio_jobs", id, &fields)?;
        let row: Map<String, Value> = db.query_row("SELECT * FROM audio_jobs WHERE id = ?1", [id], |r| crate::layout::row_map(r)).ok()?;
        start_text_recap_job(id);
        crate::edits::json_response(&crate::apis::job_dict_pub(&row)?)
    }).await.ok()??;
    Some(started)
}

/// `_build_ollama_messages`: only messages without attachments or with document ones (pictures and audio are Python's)
fn build_messages(v: &Value, uploads: Option<&std::path::Path>) -> Option<Vec<Value>> {
    use base64::Engine;
    // `_attachment_disk_path`: an /uploads/ URL's file, only when it stays under the uploads folder
    let disk = |url: &str| -> Option<std::path::PathBuf> {
        let rest = url.strip_prefix("/uploads/")?;
        let root = uploads?.canonicalize().ok()?;
        let path = uploads?.join(rest).canonicalize().ok()?;
        (path.starts_with(&root) && path.is_file()).then_some(path)
    };
    let mut messages = vec![];
    for m in v.as_array()? {
        let Value::Object(m) = m else { return None };
        let (Some(Value::String(role)), Some(Value::String(content))) = (m.get("role"), m.get("content")) else { return None };
        let mut content = content.clone();
        let mut images: Vec<(&str, String)> = vec![];
        for a in m.get("attachments").map(|a| a.as_array()).unwrap_or(Some(&vec![]))? {
            let Value::Object(a) = a else { return None };
            let s = |k: &str| match a.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(s.clone()), _ => None };
            let (Some(Value::String(kind)), Some(Value::String(url))) = (a.get("kind"), a.get("url")) else { return None };
            let (name, t) = (s("name")?, s("text")?);
            let snippet = || -> String { t.chars().take(MAX_ATTACHMENT_TEXT_CHARS).collect() };
            match kind.as_str() {
                "document" if !t.is_empty() => {
                    content.push_str(&format!("\n\n---\nAttached file: {}\n\n{}\n---", if name.is_empty() { "document" } else { &name }, snippet()));
                }
                "audio" => {
                    let label = if name.is_empty() { "audio clip" } else { &name };
                    let is_wav = url.rsplit('/').next().is_some_and(|f| f.to_lowercase().ends_with(".wav") && f.len() > 4);
                    let mut sent = false;
                    if !t.is_empty() {
                        content.push_str(&format!("\n\n---\nTranscript of attached audio file: {label}\n\n{}\n---", snippet()));
                        sent = true;
                    }
                    // the wav's bytes go in an `audios` field that the Studio dialect drops: only the note is left of it
                    if is_wav && disk(url).is_some() {
                        if t.is_empty() {
                            content.push_str(&format!("\n\n[Attached audio file: {label} — sent to the model directly for models with audio input support]"));
                        }
                        sent = true;
                    }
                    if !sent {
                        content.push_str(&format!("\n\n[Attached audio file: {label} — not sent to the model: no transcription available and it isn't a .wav file for direct audio input; mentioned here for context only]"));
                    }
                }
                "image" => {
                    // (LM-21) a picture is sent no larger than the model can use
                    if let Some(path) = disk(url) {
                        if crate::imaging::too_large_for_model(&path) {
                            content.push_str(&format!("\n\n[Attached picture: {} — too large to send to the model]", if name.is_empty() { "picture" } else { &name }));
                            continue;
                        }
                        let (mime, bytes) = crate::imaging::for_model(&path, crate::imaging::model_side(url))?;
                        images.push((mime, base64::engine::general_purpose::STANDARD.encode(bytes)));
                    }
                }
                _ => {}
            }
        }
        // (LM-09) what a Workbench turn puts after the message and whatever is attached to it
        if let Some(Value::String(after)) = m.get("after") {
            content.push_str(after);
        }
        if images.is_empty() {
            messages.push(json!({"role": role, "content": content}));
        } else {
            // `_translate_messages`: text, then each picture as an image_url part
            let mut parts = vec![];
            if !content.is_empty() {
                parts.push(json!({"type": "text", "text": content}));
            }
            for (media, b) in images {
                parts.push(json!({"type": "image_url", "image_url": {"url": format!("data:{media};base64,{b}")}}));
            }
            messages.push(json!({"role": role, "content": parts}));
        }
    }
    Some(messages)
}

/// `_ctx_override_if_needed(text, reserve)`: a num_ctx when the text needs more than the configured (or assumed 4,096) window
fn ctx_override(b: &Backend, text: &str, reserve: i64) -> Option<i64> {
    let sample: Vec<char> = text.chars().take(4000).collect();
    let per_token: i64 = if sample.is_empty() || (sample.iter().filter(|c| (**c as u32) > 127).count() as f64) / (sample.len() as f64) <= 0.3 { 4 } else { 2 };
    let len = text.chars().count() as i64;
    let input = (len + per_token - 1) / per_token;
    let needed = (input + reserve).max(1024);
    let mut bucket = 1024;
    while bucket < needed {
        bucket *= 2;
    }
    let max_auto = max_auto_ctx();
    let needed = bucket.min(max_auto);
    let baseline = b.options.get("num_ctx").and_then(|v| v.as_i64()).filter(|n| *n != 0).unwrap_or(4096);
    (needed > baseline).then_some(needed)
}

// ── background chat jobs (POST /api/ai/chat/jobs, app/chat_jobs.py) ──

fn chat_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if !p.is_gm {
        return None;
    }
    let wid = p.world.as_ref()?.get("id")?.as_i64()?;
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(s.clone()), Some(_) => None }
    };
    let (system, model) = (text("system")?, text("model")?);
    text("surface")?;
    if !matches!(b.get("think"), None | Some(Value::Bool(_))) {
        return None;
    }
    let mut options = match b.get("options") {
        None => Map::new(),
        Some(o @ Value::Object(_)) => clamp_options(o)?,
        Some(_) => return None,
    };
    let messages = build_messages(b.get("messages")?, cfg.db_path.parent().map(|d| d.join("uploads")).as_deref())?;
    let backend = backend(&db)?;
    if !options.contains_key("num_ctx") {
        let total = format!("{system}{}", messages.iter().map(|m| m["content"].as_str().unwrap_or("")).collect::<String>());
        if let Some(n) = ctx_override(&backend, &total, 512) {
            options.insert("num_ctx".into(), json!(n));
        }
    }
    let prompt = messages.iter().rev().find(|m| m["role"] == "user" && !m["content"].as_str().unwrap_or("").is_empty())
        .and_then(|m| m["content"].as_str()).unwrap_or("").chars().take(500).collect::<String>();
    use rusqlite::types::Value as Sql;
    let id = crate::orm::insert(&db, "chat_jobs", &[("world_id", Sql::Integer(wid)), ("prompt", Sql::Text(prompt)),
        ("messages_json", Sql::Text(nd_render::py_dumps(&Value::Array(messages)))), ("system", Sql::Text(system)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("options_json", Sql::Text(nd_render::py_dumps(&Value::Object(options)))),
        ("created_by_user_id", Sql::Integer(p.user_id)), ("status", Sql::Text("pending".into()))])?;
    Some(id)
}

/// `POST /api/ai/chat/jobs`: {job_id}, the job run here
pub async fn chat_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || chat_job_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_chat_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

pub(crate) fn start_chat_job(id: i64) {
    crate::jobs::spawn("chat_jobs", id, async move {
        run_chat_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// chat_jobs' `resume_interrupted_jobs` for one row: restarted from its stored request (corrupt JSON: an error row instead)
pub fn restart_chat_job(db: &rusqlite::Connection, id: i64) -> Option<()> {
    use rusqlite::types::Value as Sql;
    let (messages, options, resumed): (Option<String>, Option<String>, i64) = db.query_row("SELECT messages_json, options_json, COALESCE(resumed_count, 0) FROM chat_jobs WHERE id = ?1", [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()?;
    let ok = |t: Option<String>, d: &str| serde_json::from_str::<Value>(t.as_deref().filter(|t| !t.is_empty()).unwrap_or(d)).is_ok();
    if !ok(messages, "[]") || !ok(options, "{}") {
        crate::orm::update(db, "chat_jobs", id, &[("status", Sql::Text("error".into())),
            ("error", Sql::Text("Stored job data was corrupt (unreadable JSON) and could not be resumed.".into()))]);
        return None;
    }
    crate::orm::update(db, "chat_jobs", id, &[("status", Sql::Text("pending".into())), ("error", Sql::Text(String::new())), ("resumed_count", Sql::Integer(resumed + 1))])?;
    start_chat_job(id);
    Some(())
}

/// chat_jobs' `_run_job`: the AI slot, then one generate_chat call (Thinking only when the job's options ask for it); the row ends done (result) or error
async fn run_chat_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("chat job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<(Backend, String, String, Vec<Value>, Map<String, Value>), String>> {
        let db = crate::writes::open(&c)?;
        let (messages, system, model, options): (Option<String>, Option<String>, Option<String>, Option<String>) = db.query_row(
            "SELECT messages_json, system, model, options_json FROM chat_jobs WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
        crate::orm::update(&db, "chat_jobs", id, &[("status", rusqlite::types::Value::Text("generating".into()))]);
        let Some(backend) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let messages = serde_json::from_str::<Value>(messages.as_deref().unwrap_or("[]")).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
        let options = serde_json::from_str::<Value>(options.as_deref().unwrap_or("{}")).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        let model = model.filter(|m| !m.is_empty()).unwrap_or_else(|| backend.model.clone());
        Some(Ok((backend, model, system.unwrap_or_default(), messages, options)))
    }).await.ok().flatten();
    use rusqlite::types::Value as Sql;
    let fields = match prep {
        None => return,
        Some(Err(e)) => vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e))],
        Some(Ok((backend, model, system, messages, options))) => {
            // a Workbench playbook asks for thinking with `_think` (its level is `_effort`)
            let think = options.get("_think").and_then(Value::as_bool).unwrap_or(false);
            let mut options = options;
            if think && !options.contains_key("num_predict") {
                options.extend(backend.thinking_predict());
            }
            // the level's own passes (working notes, review) for a Workbench playbook; the answer is then one call, as before
            crate::world_workbench::refresh_levels(&backend, &model).await;
            let level = options.get("_level").and_then(Value::as_str).and_then(|l| crate::world_workbench::Think::level(l, &crate::world_workbench::model_levels(&backend, &model)))
                .map(|mut t| {
                    let flag = |k: &str| options.get(k).and_then(Value::as_bool).unwrap_or(false);
                    (t.preserve, t.extra_passes) = (flag("_preserve"), flag("_extra_passes"));
                    t.light = options.get("_light").and_then(Value::as_str).unwrap_or("").to_string();
                    t
                });
            let text = match level {
                Some(t) if t.on => crate::world_workbench::think::deliberate(&backend, &model, &system, &messages, &t, None).await.0,
                _ => generate_chat(&backend, &model, &system, &messages, think, &options).await,
            };
            if text.starts_with("[AI ") || text.starts_with("[empty response") {
                vec![("status", Sql::Text("error".into())), ("error", Sql::Text(text))]
            } else {
                vec![("status", Sql::Text("done".into())), ("result", Sql::Text(text))]
            }
        }
    };
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(db) = crate::writes::open(&cfg) {
            crate::orm::update(&db, "chat_jobs", id, &fields);
        }
    }).await;
}

/// `POST /api/ai/chat/jobs/<id>/cancel` for a chat job running here
pub async fn chat_job_cancel(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/ai/chat/jobs/")?.strip_suffix("/cancel")?.parse().ok()?;
    if !crate::jobs::is_running("chat_jobs", id) {
        return None;
    }
    tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, "POST", &uri, &headers, now)?;
        if !p.is_gm {
            return None;
        }
        let wid = p.world.as_ref()?.get("id")?.as_i64()?;
        let status: String = db.query_row("SELECT status FROM chat_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
            |r| Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())).ok()?;
        if !matches!(status.as_str(), "pending" | "generating") || !crate::jobs::abort("chat_jobs", id) {
            return None;
        }
        use rusqlite::types::Value as Sql;
        crate::orm::update(&db, "chat_jobs", id, &[("status", Sql::Text("cancelled".into())), ("error", Sql::Text("Cancelled by GM.".into()))])?;
        crate::edits::json_response(&json!({"ok": true}))
    }).await.ok()?
}

mod recap_jobs;
pub use recap_jobs::*;

mod imagegen;
pub use imagegen::*;

mod video;
pub use video::*;

mod recap_routes;
pub use recap_routes::*;

// ── the live recording: POST /api/sessions/<id>/live-transcript/append (app/routers/sessions.py api_live_transcript_append) ──
// One recorded chunk: its raw audio is kept first (when "Save raw audio" is ticked), then it is transcribed and the text appended to the session's live
// transcript, once per (recording id, segment) - a retry of a chunk the server already committed adds nothing. Python-free image only.

pub(crate) const LIVE_AUDIO_EXTS: &[&str] = &[".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];

fn live_inflight() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

pub(crate) fn live_stt_lock() -> &'static tokio::sync::Mutex<()> {
    static L: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

struct LiveChunk {
    sid: i64,
    seg_key: String,
    already: bool,
    tmp: std::path::PathBuf,
    b: Backend,
    model: String,
    inflight_key: String,
}

enum LivePlan {
    Answer(Response<Body>),
    Go(Box<LiveChunk>),
}

fn live_keys(gs: &Map<String, Value>) -> Vec<String> {
    match gs.get("live_transcript_segments_json").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(serde_json::from_str::<Value>) {
        Some(Ok(Value::Array(a))) => a.iter().map(|k| match k { Value::String(s) => s.clone(), other => other.to_string() }).collect(),
        _ => vec![],
    }
}

fn live_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<LivePlan> {
    use axum::http::StatusCode as S;
    let max_chunk: usize = std::env::var("MAX_LIVE_CHUNK_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(25 * 1024 * 1024);
    let max_saved: usize = std::env::var("MAX_LIVE_SAVED_SEGMENT_BYTES").ok().and_then(|v| v.parse().ok()).unwrap_or(200 * 1024 * 1024);
    let sid: i64 = uri.path().strip_prefix("/api/sessions/")?.strip_suffix("/live-transcript/append")?.parse().ok()?;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let gs = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [sid], |r| crate::layout::row_map(r)).ok();
    let Some(gs) = gs else { return Some(LivePlan::Answer(crate::ai_more::detail(S::NOT_FOUND, "Not Found"))) };
    let wid = gs.get("world_id").and_then(|v| v.as_i64())?;
    let world = db.query_row("SELECT * FROM worlds WHERE id = ?1", [wid], |r| crate::layout::row_map(r)).ok()?;
    if p.user_id <= 0 || crate::pages::edit_level(&p, &world, "sessions") != Some(true) {
        return None; // the 403 / 404 wording is Python's
    }
    let (f, files) = crate::form::parse_multipart(headers, body)?;
    let file = files.iter().find(|x| x.name == "file")?;
    let save_audio = f.get("save_audio").unwrap_or("").to_string();
    let recording_id = f.get("recording_id").unwrap_or("").to_string();
    let segment_index: i64 = match f.get("segment_index") { None => -1, Some(v) if v.trim().is_empty() => return None, Some(v) => crate::form::py_int(v)? };
    let is_id = recording_id.len() == 32 && recording_id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    let (mut seg_key, mut already) = (String::new(), false);
    if is_id && segment_index >= 0 {
        seg_key = format!("{recording_id}:{segment_index}");
        already = live_keys(&gs).contains(&seg_key);
    }
    let bad = |m: &str| Some(LivePlan::Answer(crate::ai_more::detail(S::BAD_REQUEST, m)));
    if !save_audio.is_empty() {
        if !is_id {
            return bad("Invalid recording id");
        }
        if segment_index < 0 {
            return bad("Invalid segment index");
        }
    }
    let ext = std::path::Path::new(&file.filename).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_else(|| ".webm".into());
    if !LIVE_AUDIO_EXTS.contains(&ext.as_str()) {
        let mut allowed: Vec<&str> = LIVE_AUDIO_EXTS.to_vec();
        allowed.sort();
        return bad(&format!("Unsupported audio type '{ext}' \u{2014} allowed: {}", allowed.join(", ")));
    }
    let mut inflight_key = String::new();
    if !already {
        inflight_key = if seg_key.is_empty() { String::new() } else { format!("{sid}:{seg_key}") };
        let ttl = std::env::var("LIVE_STT_INFLIGHT_TTL_SECONDS").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(45.0 * 60.0);
        if !inflight_key.is_empty() {
            if let Some(t) = live_inflight().lock().ok()?.get(&inflight_key) {
                if t.elapsed().as_secs_f64() < ttl {
                    return Some(LivePlan::Answer(crate::ai_more::detail(S::CONFLICT,
                        "Still transcribing this segment \u{2014} the server is working on the first upload; retry this request in a few seconds.")));
                }
            }
        }
    }
    if !save_audio.is_empty() {
        if file.data.len() > max_saved {
            return Some(LivePlan::Answer(crate::ai_more::detail(S::PAYLOAD_TOO_LARGE, "File too large")));
        }
        let uploads = cfg.db_path.parent()?.join("uploads");
        // the free-space guard (ND_MIN_FREE_MB) every write of audio honours
        if let Some(free) = crate::disk::free_bytes(crate::disk::existing_dir(&uploads)) {
            let reserve = crate::disk::reserve_bytes();
            if free < (file.data.len() as u64).saturating_add(reserve) {
                return Some(LivePlan::Answer(crate::ai_more::detail(S::from_u16(507).ok()?, format!(
                    "Not enough free disk space to save this segment's raw audio (ND_MIN_FREE_MB={}). Nothing was transcribed; free some space and the chunk will be sent again.", reserve / (1024 * 1024)))));
            }
        }
        let dir = uploads.join("live").join(sid.to_string()).join(&recording_id);
        let dest = dir.join(format!("{segment_index:06}{ext}"));
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&dest, &file.data)) {
            return Some(LivePlan::Answer(crate::ai_more::detail(S::from_u16(507).ok()?, format!(
                "Couldn't save this segment's raw audio ({e}) \u{2014} the server's disk may be full. Nothing was transcribed, so retrying costs nothing once there is room."))));
        }
        let rel = format!("live/{sid}/{recording_id}/{segment_index:06}{ext}");
        let mut list = crate::edits::live_audio_files(&gs)?;
        if !list.contains(&rel) {
            list.push(rel);
            crate::orm::update(&db, "game_sessions", sid, &[("live_audio_files_json", rusqlite::types::Value::Text(nd_render::py_dumps(&json!(list))))])?;
        }
    }
    let tmp = std::env::temp_dir().join(format!("nd-live-{:032x}{ext}", rand::random::<u128>()));
    let b = backend(&db);
    if !already {
        if file.data.len() > max_chunk {
            return Some(LivePlan::Answer(crate::ai_more::detail(S::PAYLOAD_TOO_LARGE, "File too large")));
        }
        if b.is_none() {
            return Some(LivePlan::Answer(crate::ai_more::detail(S::BAD_REQUEST, "Unsloth Studio STT: no Studio API key is set (Settings \u{2192} System).")));
        }
        std::fs::write(&tmp, &file.data).ok()?;
        if !inflight_key.is_empty() {
            live_inflight().lock().ok()?.insert(inflight_key.clone(), std::time::Instant::now());
        }
    }
    let model = crate::stt::stt_model(cfg);
    Some(LivePlan::Go(Box::new(LiveChunk { sid, seg_key, already, tmp, b: b?, model, inflight_key })))
}

fn live_commit(cfg: &Config, c: &LiveChunk, chunk_text: &str) -> Option<Value> {
    let db = crate::writes::open(cfg)?;
    let gs = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [c.sid], |r| crate::layout::row_map(r)).ok()?;
    let mut transcript = gs.get("live_transcript").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut keys = live_keys(&gs);
    let duplicate_now = !c.seg_key.is_empty() && keys.contains(&c.seg_key);
    let mut sets: Vec<(&str, rusqlite::types::Value)> = vec![];
    if !chunk_text.is_empty() || (!c.seg_key.is_empty() && !c.already) {
        if !chunk_text.is_empty() && !duplicate_now {
            if !transcript.is_empty() {
                transcript.push(' ');
            }
            transcript.push_str(chunk_text);
            sets.push(("live_transcript", rusqlite::types::Value::Text(transcript.clone())));
        }
        if !c.seg_key.is_empty() && !c.already && !duplicate_now && !keys.contains(&c.seg_key) {
            keys.push(c.seg_key.clone());
            sets.push(("live_transcript_segments_json", rusqlite::types::Value::Text(nd_render::py_dumps(&json!(keys)))));
        }
    }
    if !sets.is_empty() {
        let refs: Vec<(&str, rusqlite::types::Value)> = sets;
        crate::orm::update(&db, "game_sessions", c.sid, &refs)?;
    }
    Some(json!({"chunk_text": chunk_text, "transcript": transcript}))
}

/// `POST /api/sessions/<id>/live-transcript/append`
pub async fn live_transcript_append(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    use axum::http::StatusCode as S;
    let c2 = cfg.clone();
    let plan = tokio::task::spawn_blocking(move || live_plan(&c2, &uri, &headers, &body)).await.ok()??;
    let chunk = match plan {
        LivePlan::Answer(r) => return Some(r),
        LivePlan::Go(c) => c,
    };
    let mut chunk_text = String::new();
    if !chunk.already {
        let _one_at_a_time = live_stt_lock().lock().await;
        let result = crate::stt::one_file(&chunk.b, &chunk.tmp, &chunk.model).await;
        let _ = std::fs::remove_file(&chunk.tmp);
        if !chunk.inflight_key.is_empty() {
            if let Ok(mut m) = live_inflight().lock() {
                m.remove(&chunk.inflight_key);
            }
        }
        match result {
            Ok(t) => chunk_text = crate::edits::py_strip_pub(&crate::stt::collapse_repeats(&t)),
            Err(e) => return Some(crate::ai_more::detail(if e.retryable { S::SERVICE_UNAVAILABLE } else { S::BAD_REQUEST }, e.message)),
        }
    }
    let c3 = cfg.clone();
    let answer = tokio::task::spawn_blocking(move || live_commit(&c3, &chunk, &chunk_text)).await.ok()??;
    crate::edits::json_response(&answer)
}

#[cfg(test)]
mod effort_tests {
    use super::*;

    fn backend_with(global: &str, per: Value) -> Backend {
        Backend { scheme: "http", host: "h".into(), base_path: String::new(), key: "k".into(), model: "m".into(), options: Map::new(),
                  per_model: per.as_object().cloned().unwrap_or_default(), thinking_effort: global.into(), context_tokens: 16384 }
    }
    fn ask(extra: Value) -> Map<String, Value> { extra.as_object().cloned().unwrap_or_default() }

    #[test]
    fn effort_comes_from_the_request_then_the_model_then_settings() {
        let b = backend_with("medium", json!({"qwen": {"thinking_effort": "high"}}));
        assert_eq!(effort_for(&b, "other", &ask(json!({}))), "medium");
        assert_eq!(effort_for(&b, "qwen", &ask(json!({}))), "high");
        assert_eq!(effort_for(&b, "qwen", &ask(json!({"_effort": "low"}))), "low");
        assert_eq!(effort_for(&b, "qwen", &ask(json!({"_effort": "Default"}))), "high", "default = what Settings says for the model");
        assert_eq!(effort_for(&b, "qwen", &ask(json!({"_effort": "bad value!"}))), "high", "junk is ignored");
    }

    #[test]
    fn the_request_carries_the_level_only_while_thinking() {
        let b = backend_with("high", json!({}));
        let (k, e) = thinking_params(&b, "m", true, &ask(json!({})));
        assert_eq!((k, e), (json!({"enable_thinking": true, "reasoning_effort": "high"}), Some("high".to_string())));
        let (k, e) = thinking_params(&b, "m", false, &ask(json!({})));
        assert_eq!((k, e), (json!({"enable_thinking": false}), None), "thinking off sends no level");
        let (k, e) = thinking_params(&b, "m", true, &ask(json!({"_effort": "off"})));
        assert_eq!((k, e), (json!({"enable_thinking": false}), None), "an effort of off is thinking off");
        let plain = backend_with("", json!({}));
        assert_eq!(thinking_params(&plain, "m", true, &ask(json!({}))), (json!({"enable_thinking": true}), None), "no level: the model's own");
    }

    const INK: &str = "unsloth/Inkling-2-Mini-GGUF";
    const QWEN: &str = "unsloth/Qwen3.8-27B-GGUF";

    #[test]
    fn effort_none_is_never_sent_by_default_not_thinking_is_the_lowest_level() {
        let b = backend_with("", json!({}));
        let (k, e) = thinking_params(&b, INK, false, &ask(json!({})));
        assert_eq!((k, e), (json!({"enable_thinking": false, "reasoning_effort": "minimal"}), Some("minimal".to_string())), "the lowest level the template has, not none");
        // the model's own list of levels decides what the lowest is
        let own = backend_with("", json!({INK: {"thinking_levels": ["low", "medium", "high"]}}));
        assert_eq!(thinking_params(&own, INK, false, &ask(json!({}))).1, Some("low".to_string()));
        // the experimental per-model switch brings the old effort none back
        let opt = backend_with("", json!({INK: {"short_none": true}}));
        assert_eq!(thinking_params(&opt, INK, false, &ask(json!({}))), (json!({"enable_thinking": false, "reasoning_effort": "none"}), Some("none".to_string())));
        // thinking on keeps the user's level; an ordinary model is unchanged
        let b2 = backend_with("high", json!({}));
        assert_eq!(thinking_params(&b2, INK, true, &ask(json!({}))).1, Some("high".to_string()));
        assert_eq!(thinking_params(&b, "gemma", false, &ask(json!({}))), (json!({"enable_thinking": false}), None));
        // the profile switched off in Settings: as for any model (nothing sent), even with the switch left on
        let off = backend_with("", json!({INK: {"profile": false, "short_none": true}}));
        assert_eq!(thinking_params(&off, INK, false, &ask(json!({}))).1, None);
        // the switch means nothing on a model whose template has no effort none
        let q = backend_with("", json!({QWEN: {"short_none": true}}));
        assert_eq!(thinking_params(&q, QWEN, false, &ask(json!({}))), (json!({"enable_thinking": false}), None));
    }

    #[test]
    fn qwen_thinks_by_its_switch_and_only_gets_levels_its_template_accepts() {
        let b = backend_with("", json!({}));
        assert_eq!(thinking_params(&b, QWEN, false, &ask(json!({}))), (json!({"enable_thinking": false}), None), "off is the switch, no effort");
        assert_eq!(thinking_params(&b, QWEN, true, &ask(json!({"_effort": "medium"}))), (json!({"enable_thinking": true, "reasoning_effort": "medium"}), Some("medium".to_string())));
        assert_eq!(thinking_params(&b, QWEN, true, &ask(json!({"_effort": "xhigh"}))).1, Some("xhigh".to_string()));
        assert_eq!(thinking_params(&b, QWEN, true, &ask(json!({"_effort": "high"}))).1, Some("high".to_string()), "Unsloth's template reads high as xhigh");
        for bad in ["none", "minimal", "max"] {
            assert_eq!(thinking_params(&b, QWEN, true, &ask(json!({"_effort": bad}))), (json!({"enable_thinking": true}), None), "{bad} would be a template error for Qwen3.8");
        }
        // a Settings default the template would reject is dropped too
        let g = backend_with("max", json!({}));
        assert_eq!(thinking_params(&g, QWEN, true, &ask(json!({}))).1, None);
        assert_eq!(thinking_params(&g, "gemma", true, &ask(json!({}))).1, Some("max".to_string()), "another model keeps it as it was");
    }

    #[test]
    fn short_steps_run_as_not_thinking_on_profile_models_only() {
        let b = backend_with("high", json!({}));
        assert!(!task_think(&b, INK, true, &ask(json!({})), true), "a JSON step on Inkling: the lowest level, not the user's");
        assert!(!task_think(&b, INK, true, &ask(json!({"_task": "short"})), false));
        assert!(!task_think(&b, QWEN, true, &ask(json!({})), true), "Qwen: the thinking switch goes off");
        assert!(task_think(&b, INK, true, &ask(json!({})), false), "chat keeps its level");
        assert!(task_think(&b, INK, true, &ask(json!({"_effort": "high"})), true), "a level chosen for the request stays");
        assert!(task_think(&b, "gemma", true, &ask(json!({})), true), "no profile: unchanged");
        let off = backend_with("high", json!({INK: {"profile": false}}));
        assert!(task_think(&off, INK, true, &ask(json!({})), true), "profile off: unchanged");
    }

    #[test]
    fn precedence_request_then_profile_then_the_models_override_then_global() {
        let mut b = backend_with("", json!({INK: {"options": {"top_p": 0.8, "temperature": 0.4}}}));
        b.options.insert("top_k".into(), json!(40));
        b.options.insert("repeat_penalty".into(), json!(1.1));
        let o = b.call_options(INK, false, &ask(json!({"temperature": 0.2})));
        assert_eq!((o["temperature"].clone(), o["top_p"].clone(), o["top_k"].clone(), o["min_p"].clone()), (json!(0.2), json!(1.0), json!(0), json!(0.0)), "the request wins; the profile beats the model's override and the global value");
        assert_eq!(o["repeat_penalty"], json!(1.1), "what the profile has no opinion on is left to Settings");
        // switched off: the Settings values come back
        b.per_model.insert(INK.into(), json!({"profile": false, "options": {"top_p": 0.8, "temperature": 0.4}}));
        let o = b.call_options(INK, false, &ask(json!({})));
        assert_eq!((o["temperature"].clone(), o["top_p"].clone(), o["top_k"].clone()), (json!(0.4), json!(0.8), json!(40)));
        assert!(!o.contains_key("min_p"));
        // a model without a profile is exactly what it was
        assert!(backend_with("", json!({})).call_options("gemma", false, &ask(json!({}))).is_empty());
        let mut g = backend_with("", json!({"gemma": {"options": {"top_k": 7}}}));
        g.options.insert("top_k".into(), json!(40));
        g.options.insert("temperature".into(), json!(0.5));
        let o = g.call_options("gemma", true, &ask(json!({"temperature": 0.9})));
        assert_eq!((o["top_k"].clone(), o["temperature"].clone()), (json!(7), json!(0.9)));
    }

    #[test]
    fn penalties_reach_prose_and_never_json() {
        let mut b = backend_with("low", json!({}));
        for (k, v) in [("presence_penalty", 1.2), ("frequency_penalty", 0.4), ("repeat_penalty", 1.1), ("typical_p", 0.9), ("repeat_last_n", 64.0)] {
            b.options.insert(k.into(), json!(v));
        }
        let ask_it = |b: &Backend, extra: Value, format: Option<&Value>| chat_request(b, "gemma", "s", &[], false, &ask(extra), format).0;
        let prose = ask_it(&b, json!({}), None);
        assert_eq!((prose["presence_penalty"].clone(), prose["frequency_penalty"].clone(), prose["repetition_penalty"].clone()), (json!(1.2), json!(0.4), json!(1.1)));
        assert!(!prose.contains_key("typical_p") && !prose.contains_key("repeat_last_n"));
        let schema = json!({"type": "object"});
        for body in [ask_it(&b, json!({}), Some(&schema)), ask_it(&b, json!({"_task": "structured"}), None)] {
            assert_eq!(body["presence_penalty"], json!(0), "{body:?}");
            assert!(!body.contains_key("frequency_penalty") && !body.contains_key("repetition_penalty"), "{body:?}");
        }
    }

    #[test]
    fn a_switch_only_model_is_sent_no_effort() {
        let b = backend_with("low", json!({}));
        const Q35: &str = "unsloth/Qwen3.5-9B-GGUF";
        assert_eq!(thinking_params(&b, Q35, true, &ask(json!({}))), (json!({"enable_thinking": true}), None));
        assert_eq!(thinking_params(&b, Q35, true, &ask(json!({"_effort": "high"}))).1, None);
        assert_eq!(thinking_params(&b, Q35, true, &ask(json!({"_effort": "off"}))), (json!({"enable_thinking": false}), None));
        // levels listed for the model in Settings are sent
        let own = backend_with("low", json!({Q35: {"thinking_levels": ["low", "high"]}}));
        assert_eq!(thinking_params(&own, Q35, true, &ask(json!({}))).1, Some("low".to_string()));
    }

    #[test]
    fn a_leaked_reasoning_block_is_taken_out_of_the_answer() {
        let t = |s: &str| strip_leaked_reasoning(s);
        assert_eq!(t("<think>plan it</think>The answer."), ("The answer.".to_string(), true));
        assert_eq!(t("reasoning without an opening tag\n</think>\n\nThe answer."), ("The answer.".to_string(), true), "Qwen3.x: the template opened the block");
        assert_eq!(t("Before <think>never closed"), ("Before".to_string(), true));
        assert_eq!(t("<think>one</think>A <think>two</think>B"), ("A B".to_string(), true));
        assert_eq!(t("<|content_thinking|>hmm<|end_message|>Hello"), ("Hello".to_string(), true));
        assert_eq!(t("<thinking>x</thinking>Y"), ("Y".to_string(), true));
        assert_eq!(t("  A plain answer.  "), ("A plain answer.".to_string(), false));
        assert_eq!(t("<think>all thoughts</think>"), (String::new(), true));
    }

    /// (LM-08) both non-streamed calls put what `timings` says into the running average
    #[tokio::test]
    async fn non_streamed_answers_are_timed() {
        let mock = axum::Router::new().fallback(axum::routing::any(|| async {
            // a short answer, so only the prompt speed is averaged (other tests use the answer speed)
            json!({"choices": [{"message": {"content": "ok"}}], "timings": {"prompt_n": 1000, "prompt_ms": 2000.0, "predicted_n": 2, "predicted_ms": 100.0}}).to_string()
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let mut b = backend_with("low", json!({}));
        (b.scheme, b.host, b.base_path) = ("http", addr.to_string(), String::new());
        let msgs = [json!({"role": "user", "content": "x"})];
        generate_chat_format(&b, "speed-test/model", "s", &msgs, false, &Map::new(), None).await;
        chat_detail(&b, "speed-test/model", "s", &msgs, false, &Map::new(), None).await;
        generate_chat_format(&b, "speed-test/model", "s", &msgs, false, &Map::new(), None).await;
        assert_eq!(crate::speed::speeds("speed-test/model"), (Some(500.0), None));
    }

    /// what Studio sees for a structured step on Inkling: the lowest effort (never none), the profile's sampling, and the schema; the reasoning comes back separately and is dropped
    #[tokio::test]
    async fn a_structured_request_on_inkling_reaches_studio_without_reasoning() {
        let seen: std::sync::Arc<std::sync::Mutex<Vec<Value>>> = Default::default();
        let s2 = seen.clone();
        let mock = axum::Router::new().fallback(axum::routing::any(move |body: axum::body::Bytes| {
            let s = s2.clone();
            async move {
                s.lock().unwrap().push(serde_json::from_slice(&body).unwrap_or(Value::Null));
                axum::response::Response::builder().header("content-type", "application/json")
                    .body(axum::body::Body::from(json!({"choices": [{"message": {"content": "{\"ok\":true}", "reasoning_content": "thinking out loud"}}]}).to_string())).unwrap()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let mut b = backend_with("high", json!({}));
        b.host = format!("127.0.0.1:{port}");
        let schema = json!({"type": "object"});
        let out = generate_chat_format(&b, INK, "sys", &[json!({"role": "user", "content": "x"})], true, &Map::new(), Some(&schema)).await;
        assert_eq!(out, "{\"ok\":true}", "the reasoning_content is not part of the answer");
        let sent = seen.lock().unwrap()[0].clone();
        assert_eq!((sent["reasoning_effort"].as_str(), sent["temperature"].as_f64(), sent["top_p"].as_f64(), sent["top_k"].as_i64(), sent["min_p"].as_f64()), (Some("minimal"), Some(1.0), Some(1.0), Some(0), Some(0.0)), "{sent}");
        assert!(sent["response_format"].is_object());
        // the experimental per-model switch sends none again
        b.per_model.insert(INK.into(), json!({"short_none": true}));
        let _ = generate_chat_format(&b, INK, "sys", &[json!({"role": "user", "content": "x"})], true, &Map::new(), Some(&schema)).await;
        assert_eq!(seen.lock().unwrap()[1]["reasoning_effort"], "none");
        b.per_model.clear();
        // a reply with only reasoning is reported as empty, never returned as the answer
        let only = axum::Router::new().fallback(axum::routing::any(|| async { axum::response::Response::builder().header("content-type", "application/json")
            .body(axum::body::Body::from(json!({"choices": [{"message": {"content": "", "reasoning_content": "only thoughts"}}]}).to_string())).unwrap() }));
        let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        b.host = format!("127.0.0.1:{}", l2.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(l2, only).await.unwrap() });
        let out = generate_chat(&b, INK, "", &[json!({"role": "user", "content": "x"})], false, &Map::new()).await;
        assert!(out.starts_with("[empty response") && !out.contains("only thoughts"), "{out}");
    }
}

#[cfg(test)]
mod thought_tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const INK: &str = "unsloth/Inkling-2-Mini-GGUF";

    fn backend(model: &str, per: Value) -> Backend {
        Backend { scheme: "http", host: "127.0.0.1:1".into(), base_path: String::new(), key: "k".into(), model: model.into(), options: Map::new(),
                  per_model: per.as_object().cloned().unwrap_or_default(), thinking_effort: String::new(), context_tokens: 131_072 }
    }
    fn map(v: Value) -> Map<String, Value> { v.as_object().cloned().unwrap_or_default() }
    fn user() -> Vec<Value> { vec![json!({"role": "user", "content": "Who holds the gate?"})] }
    fn max_tokens(b: &Backend, think: bool, extra: Value) -> Option<i64> {
        chat_request(b, &b.model, "sys", &user(), think, &map(extra), None).0.get("max_tokens").and_then(Value::as_i64)
    }

    /// What the mock model sends: the reasoning, then the answer, then the finish reason; one entry per request, the last one repeated
    type Script = Vec<(&'static str, &'static str, &'static str)>;

    async fn mock(script: Script) -> (Backend, Arc<Mutex<Vec<Value>>>) {
        let seen: Arc<Mutex<Vec<Value>>> = Arc::default();
        let s2 = seen.clone();
        let app = axum::Router::new().fallback(move |body: axum::body::Bytes| {
            let (seen, script) = (s2.clone(), script.clone());
            async move {
                let req: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let mut seen = seen.lock().unwrap();
                seen.push(req.clone());
                let (think, text, finish) = script[(seen.len() - 1).min(script.len() - 1)];
                let out = if req["stream"] == json!(true) {
                    // reasoning in pieces, so a watcher can stop in the middle of it
                    let chars: Vec<char> = think.chars().collect();
                    let mut sse: String = chars.chunks(100).map(|c| format!("data: {}\n\n", json!({"choices": [{"delta": {"reasoning_content": c.iter().collect::<String>()}}]}))).collect();
                    sse.push_str(&format!("data: {}\n\ndata: [DONE]\n\n", json!({"choices": [{"delta": {"content": text}, "finish_reason": finish}]})));
                    sse
                } else {
                    json!({"choices": [{"message": {"content": text, "reasoning_content": think}, "finish_reason": finish}]}).to_string()
                };
                out
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut b = backend("qwen-test", json!({}));
        b.host = format!("127.0.0.1:{port}");
        (b, seen)
    }

    async fn streamed(b: &Backend, extra: Value) -> (String, Vec<String>, String) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let (b, extra) = (b.clone(), map(extra));
        tokio::spawn(async move { stream_chat(&b, &b.model, "sys", &user(), true, &extra, &tx).await });
        let (mut text, mut notes, mut error) = (String::new(), vec![], String::new());
        while let Some(p) = rx.recv().await {
            match p {
                Piece::Content(t) => text.push_str(&t),
                Piece::Note(n) => notes.push(n),
                Piece::Error(e) => error = e,
                _ => {}
            }
        }
        (text, notes, error)
    }

    #[test]
    fn a_thought_gets_room_on_top_of_the_answer_by_tier_and_no_length_means_no_max_tokens() {
        let b = backend("qwen-test", json!({}));
        for (tier, effort, room) in [("small", "high", 4_096), ("compact", "high", 8_192), ("large", "low", 8_192), ("large", "medium", 16_384), ("large", "high", 24_576)] {
            assert_eq!(max_tokens(&b, true, json!({"num_predict": 1000, "_tier": tier, "_effort": effort})), Some(1000 + room), "{tier} {effort}");
            assert_eq!(max_tokens(&b, true, json!({"_tier": tier, "_effort": effort})), None, "nobody asked for a length: Studio keeps room for the answer itself");
        }
        assert_eq!(max_tokens(&b, false, json!({"num_predict": 1000, "_tier": "large"})), Some(1000), "no thought, no room");
        assert_eq!(max_tokens(&b, true, json!({"num_predict": 1000, "_tier": "large", "_user_cap": true})), Some(1000), "the user's own number");
        assert_eq!(max_tokens(&b, true, json!({"num_predict": 1000, "_tier": "large", "_roomed": true})), Some(1000), "already counted");
        // Inkling cannot stop thinking: a section written with thinking off still has the reserve
        let ink = backend(INK, json!({}));
        assert_eq!(max_tokens(&ink, false, json!({"num_predict": 900, "_tier": "large"})), Some(900 + 8_192));
        // never past the window: the sum is what the window has left after the prompt
        let mut small = backend("qwen-test", json!({}));
        small.context_tokens = 8_000;
        let long = vec![json!({"role": "user", "content": "word ".repeat(3000)})];
        let sent = chat_request(&small, "qwen-test", "sys", &long, true, &map(json!({"num_predict": 3500, "_tier": "large", "_effort": "high"})), None).0["max_tokens"].as_i64().unwrap();
        assert!((3500..3500 + 3200).contains(&sent) && sent + crate::long_io::est(&"word ".repeat(3000)) <= 8_000, "{sent}");
    }

    #[test]
    fn the_effort_follows_the_task_until_the_user_chooses_one() {
        let ink = backend(INK, json!({}));
        for (task, want) in [("title", Some("off")), ("tags", Some("off")), ("summary", Some("off")), ("extract", Some("off")), ("repair", Some("off")),
                             ("batch", Some("low")), ("section", Some("low")), ("confirm", Some("high")), ("conflicts", Some("high")), ("chat", None), ("agent", None)] {
            assert_eq!(level_for_task(&ink, INK, task), want, "{task}");
        }
        // an unknown model is sent no level it never offered
        let plain = backend("qwen-test", json!({}));
        assert_eq!((level_for_task(&plain, "qwen-test", "batch"), level_for_task(&plain, "qwen-test", "conflicts"), level_for_task(&plain, "qwen-test", "tags")), (None, None, Some("off")));
        // off for a short task, unless the request or Settings named a level
        assert!(!task_think(&plain, "qwen-test", true, &map(json!({"_task": "tags"})), false));
        assert!(task_think(&plain, "qwen-test", true, &map(json!({"_task": "tags", "_effort": "high"})), false));
        let set = backend("qwen-test", json!({"qwen-test": {"thinking_effort": "high"}}));
        assert!(task_think(&set, "qwen-test", true, &map(json!({"_task": "tags"})), false));
        assert_eq!(level_for_task(&backend(INK, json!({INK: {"thinking_effort": "medium"}})), INK, "batch"), None);
    }

    #[tokio::test]
    async fn only_a_thought_is_asked_again_without_thinking_once() {
        let (b, seen) = mock(vec![("Let me see.", "", "stop"), ("", "The Iron Guild.", "stop")]).await;
        let (text, notes, error) = streamed(&b, json!({})).await;
        assert_eq!((text.as_str(), error.as_str()), ("The Iron Guild.", ""));
        assert_eq!(notes, vec![ONLY_THOUGHT.to_string()]);
        let s = seen.lock().unwrap().clone();
        assert_eq!((s.len(), s[1]["chat_template_kwargs"]["enable_thinking"].as_bool()), (2, Some(false)), "{s:?}");
        let msgs = s[1]["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 2, "no second user message: {msgs:?}");
        assert!(msgs[1]["content"].as_str().unwrap().ends_with("Answer now."));

        // the same without a stream (agent steps, jobs), and only one retry
        let (b, seen) = mock(vec![("Let me see.", "", "stop")]).await;
        let out = generate_chat_format(&b, "qwen-test", "sys", &user(), true, &Map::new(), None).await;
        assert!(out.contains("hidden \"thinking\""), "{out}");
        assert_eq!(seen.lock().unwrap().len(), 2);
        let (b, _) = mock(vec![("Let me see.", "", "stop"), ("", "Guild.", "stop")]).await;
        assert_eq!(generate_chat_format(&b, "qwen-test", "sys", &user(), true, &Map::new(), None).await, "Guild.");
    }

    #[tokio::test]
    async fn a_large_models_cut_thought_gets_more_room_before_thinking_is_given_up() {
        for streaming in [true, false] {
            let (b, seen) = mock(vec![("Let me see.", "", "length"), ("", "Guild.", "stop")]).await;
            let extra = json!({"num_predict": 500, "_tier": "large"});
            let got = if streaming { streamed(&b, extra).await.0 } else { generate_chat_format(&b, "qwen-test", "sys", &user(), true, &map(extra), None).await };
            assert_eq!(got, "Guild.");
            let s = seen.lock().unwrap().clone();
            let (first, second) = (s[0]["max_tokens"].as_i64().unwrap(), s[1]["max_tokens"].as_i64().expect("the retry keeps a limit"));
            assert_eq!(second, first * 2, "{s:?}");
            assert_eq!(s[1]["chat_template_kwargs"]["enable_thinking"], true);
        }
        // never past the window, and with no more room the next request is the one without thinking
        for (window, extra) in [(20_000, json!({"num_predict": 500, "_tier": "large"})), (600, json!({"num_predict": 590, "_tier": "large"}))] {
            for streaming in [true, false] {
                let (mut b, seen) = mock(vec![("Let me see.", "", "length"), ("", "Guild.", "stop")]).await;
                b.context_tokens = window;
                if streaming { streamed(&b, extra.clone()).await; } else { generate_chat_format(&b, "qwen-test", "sys", &user(), true, &map(extra.clone()), None).await; }
                let s = seen.lock().unwrap().clone();
                if window == 600 {
                    assert_eq!((s.len(), s[1]["chat_template_kwargs"]["enable_thinking"].as_bool()), (2, Some(false)), "{s:?}");
                } else {
                    assert!(s[1]["max_tokens"].as_i64().unwrap() < window && s[1]["chat_template_kwargs"]["enable_thinking"] == true, "{s:?}");
                }
            }
        }
        // the user's own cap is never raised, and a loop is not given more room
        let looped: &'static str = Box::leak("I should check the gate and then the guild again. ".repeat(200).into_boxed_str());
        for (think, extra) in [("Let me see.", json!({"num_predict": 500, "_tier": "large", "_user_cap": true})), (looped, json!({"num_predict": 500, "_tier": "large"}))] {
            let (b, seen) = mock(vec![(think, "", "length"), ("", "Guild.", "stop")]).await;
            assert_eq!(generate_chat_format(&b, "qwen-test", "sys", &user(), true, &map(extra), None).await, "Guild.");
            let s = seen.lock().unwrap().clone();
            assert_eq!((s.len(), s[1]["chat_template_kwargs"]["enable_thinking"].as_bool()), (2, Some(false)), "{s:?}");
            assert!(s[1]["max_tokens"].as_i64().unwrap() <= s[0]["max_tokens"].as_i64().unwrap(), "{s:?}");
        }
        // a small model goes straight to the answer
        let (b, seen) = mock(vec![("Let me see.", "", "length"), ("", "Guild.", "stop")]).await;
        streamed(&b, json!({"num_predict": 500, "_tier": "small"})).await;
        assert_eq!(seen.lock().unwrap()[1]["chat_template_kwargs"]["enable_thinking"], false);
    }

    #[tokio::test]
    async fn a_looping_or_endless_thought_is_stopped_and_still_answered() {
        let looped: &'static str = Box::leak("I should check the gate and then the guild again. ".repeat(2000).into_boxed_str());
        // a thought that never repeats, past a small model's cap
        let endless: &'static str = Box::leak((0..3000).map(|i| format!("step {i} weighs {} against {}; ", i * 7, i * 13)).collect::<String>().into_boxed_str());
        for (think, tier, why) in [(looped, "large", "round in circles"), (looped, "small", "round in circles"), (endless, "small", "past the limit")] {
            let (b, seen) = mock(vec![(think, "never read", "stop"), ("", "Guild.", "stop")]).await;
            let (text, notes, error) = streamed(&b, json!({"_tier": tier})).await;
            assert_eq!((text.as_str(), error.as_str()), ("Guild.", ""), "{tier} {why}");
            assert!(notes.len() == 1 && notes[0].contains(why), "{notes:?}");
            assert_eq!(seen.lock().unwrap().len(), 2);
        }
        // a large model's long, varied thought is left alone
        let (b, seen) = mock(vec![(endless, "Read to the end.", "stop")]).await;
        assert_eq!(streamed(&b, json!({"_tier": "large"})).await.0, "Read to the end.");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    /// (SM-20) a section (prose) that goes round is asked for once more with a presence penalty
    #[tokio::test]
    async fn a_looping_answer_is_asked_for_again_warmer() {
        let looped: &'static str = Box::leak((0..100).map(|i| format!("Room {i} holds {} crates. ", i * 7)).collect::<String>().into_boxed_str());
        let (b, seen) = mock(vec![("", looped, "stop"), ("", "A quiet hall.", "stop")]).await;
        let out = chat_detail_unlooped(&b, "qwen-test", "sys", &user(), false, &map(json!({"temperature": 0.6})), None).await;
        assert_eq!(out.text, "A quiet hall.");
        let s = seen.lock().unwrap().clone();
        assert_eq!((s.len(), s[1]["temperature"].as_f64(), s[1]["presence_penalty"].as_f64()), (2, Some(0.8), Some(1.0)), "{s:?}");
    }

    #[tokio::test]
    async fn written_passes_are_counted_per_model_kind_tier_and_level() {
        use crate::world_workbench::Think;
        let (mut b, seen) = mock(vec![("", "notes", "stop")]).await;
        // a model with levels of its own thinks by itself; the plain one does not
        b.per_model = map(json!({"own-levels": {"thinking_levels": ["low", "medium", "high"]}}));
        for (model, light, level, extra_passes, want) in [
            ("plain", "off", "off", false, 1), ("plain", "off", "low", false, 1), ("plain", "off", "medium", false, 2), ("plain", "off", "high", false, 3),
            ("plain", "compact", "high", false, 3), ("plain", "on", "medium", false, 2), ("plain", "on", "high", false, 2), ("plain", "on", "high", true, 3),
            ("own-levels", "off", "medium", false, 1), ("own-levels", "compact", "high", false, 1), ("own-levels", "on", "high", false, 1), ("own-levels", "off", "high", true, 3),
        ] {
            let mut t = Think::level(level, &["low", "medium", "high"].map(String::from)).unwrap_or_default();
            (t.light, t.extra_passes) = (light.to_string(), extra_passes);
            let before = seen.lock().unwrap().len();
            crate::world_workbench::think::deliberate(&b, model, "sys", &user(), &t, None).await;
            assert_eq!(seen.lock().unwrap().len() - before, want, "{model} {light} {level} {extra_passes}");
        }
    }
}
