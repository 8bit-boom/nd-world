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

    /// `_thinking_num_predict_override(think)`
    fn thinking_predict_if(&self, think: bool) -> Map<String, Value> {
        if think { self.thinking_predict() } else { Map::new() }
    }

    /// `_thinking_num_predict_override(True)`: the configured output cap plus the thinking headroom (nothing when unset or unbounded)
    pub(crate) fn thinking_predict(&self) -> Map<String, Value> {
        let mut out = Map::new();
        if let Some(n) = self.options.get("num_predict").and_then(|v| v.as_i64()).filter(|n| *n > 0) {
            let headroom = std::env::var("THINKING_HEADROOM_TOKENS").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(4096).max(0);
            out.insert("num_predict".into(), json!(n + headroom));
        }
        out
    }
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

/// What a request sends to switch thinking on or off and set its level: the chat template's kwargs, and the OpenAI-style `reasoning_effort`.
/// An effort of `off` is thinking off; no effort leaves the level to the model. Models whose template has no such setting ignore the extra field.
pub(crate) fn thinking_params(b: &Backend, model: &str, think: bool, extra: &Map<String, Value>) -> (Value, Option<String>) {
    let effort = effort_for(b, model, extra);
    let on = think && effort != "off";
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
    (Value::Object(kwargs), None)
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

/// `_translate_options`: ollama option names to the OpenAI body's (num_ctx dropped: fixed at model load; others unknown there dropped)
fn translate_options(o: &Map<String, Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in o {
        let name = match k.as_str() {
            "num_predict" => "max_tokens",
            "repeat_penalty" => "repetition_penalty",
            "temperature" | "top_p" | "top_k" | "seed" | "min_p" => k.as_str(),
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
    Cached(String),
    Fresh(Job),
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
            return Some(Plan::Cached(answer.clone()));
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
    let mut st = db.prepare_cached(&format!("SELECT content FROM facts WHERE world_id = ?1{} ORDER BY created_at DESC LIMIT 60",
        if p.is_gm { "" } else { " AND visible_to_players IS NOT 0" })).ok()?;
    let facts: Vec<Option<String>> = st.query_map([wid], |r| r.get(0)).ok()?.collect::<Result<_, _>>().ok()?;
    let entities = crate::retrieval::find_relevant_entities(&db, wid, &question, 15, viewer)?;
    let mut system = CHRONICLER_SYSTEM.to_string();
    let extra = crate::retrieval::instructions_text(&db, wid, !p.is_gm)?;
    if !extra.is_empty() {
        system = format!("{system}\n\n{extra}");
    }
    let mut lines = vec![system, String::new(), "## Known facts".to_string()];
    if facts.is_empty() {
        lines.push("(none recorded yet)".into());
    } else {
        lines.extend(facts.into_iter().map(|f| format!("- {}", f.unwrap_or_else(|| "None".into()))));
    }
    if !entities.is_empty() {
        lines.push(String::new());
        lines.push("## Relevant entities".into());
        lines.push(crate::retrieval::format_context(&db, &entities, !p.is_gm, &question)?);
    }
    let extra = if think { backend.thinking_predict() } else { Map::new() };
    Some(Plan::Fresh(Job { backend, requested: model, system: lines.join("\n"), messages: vec![json!({"role": "user", "content": question})], think, extra, cache: Some(key), on_done: None, detached: false }))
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

async fn legacy_http_json(method: &str, url: &str, body: Option<&Value>, timeout: Duration) -> Option<(u16, Value)> {
    let data = body.map(|v| serde_json::to_vec(v).unwrap_or_default()).unwrap_or_default();
    let mut b = hyper::Request::builder().method(method).uri(url);
    if body.is_some() { b = b.header(header::CONTENT_TYPE, "application/json"); }
    let req = b.body(http_body_util::Full::new(bytes::Bytes::from(data))).ok()?;
    let work = async {
        let resp = client().request(req).await.ok()?;
        let status = resp.status();
        let bytes = resp.into_body().collect().await.ok()?.to_bytes();
        let value = serde_json::from_slice::<Value>(&bytes).unwrap_or(json!({}));
        Some((status.as_u16(), value))
    };
    tokio::time::timeout(timeout, work).await.ok().flatten()
}

async fn swarm_session(url: &str) -> String {
    match legacy_http_json("POST", &format!("{url}/API/GetNewSession"), Some(&json!({})), Duration::from_secs(8)).await {
        Some((_, v)) => v.get("session_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).unwrap_or("ndworld").to_string(),
        None => "ndworld".to_string(),
    }
}

fn object_list(v: &Value, node: &str, field: &str) -> Vec<String> {
    v.pointer(&format!("/{node}/input/required/{field}/0")).and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn legacy_sampler_fallback() -> Vec<String> {
    ["euler", "euler_ancestral", "euler_cfg_pp", "euler_ancestral_cfg_pp", "heun", "heunpp2",
     "dpm_2", "dpm_2_ancestral", "lms", "dpm_fast", "dpm_adaptive", "dpmpp_2s_ancestral",
     "dpmpp_sde", "dpmpp_sde_gpu", "dpmpp_2m", "dpmpp_2m_sde", "dpmpp_2m_sde_gpu",
     "dpmpp_3m_sde", "dpmpp_3m_sde_gpu", "ddpm", "ddim", "lcm", "uni_pc", "uni_pc_bh2",
     "ipndm", "ipndm_v", "deis", "res_multistep", "res_multistep_cfg_pp", "sa_solver",
     "er_sde", "gradient_estimation", "restart"].iter().map(|s| s.to_string()).collect()
}

fn legacy_scheduler_fallback() -> Vec<String> {
    ["normal", "karras", "exponential", "sgm_uniform", "simple", "ddim_uniform", "beta",
     "linear_quadratic", "kl_optimal", "ays", "gits"].iter().map(|s| s.to_string()).collect()
}

pub async fn legacy_imagegen_read(cfg: Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let (kind, url) = tokio::task::spawn_blocking({
        let cfg = cfg.clone();
        move || legacy_imagegen_type(&cfg)
    }).await.ok()??;
    let path = uri.path();
    let gm = tokio::task::spawn_blocking({
        let cfg = cfg.clone();
        let uri = uri.clone();
        let headers = headers.clone();
        move || {
            let db = crate::writes::open(&cfg)?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
            crate::layout::build(&db, &cfg, "GET", &uri, &headers, now).filter(|p| p.is_gm)
        }
    }).await.ok().flatten();
    gm?;

    match path {
        "/api/ai/imagegen/status" => {
            let answer = if kind == "swarmui" {
                match legacy_http_json("POST", &format!("{url}/API/GetNewSession"), Some(&json!({})), Duration::from_secs(5)).await {
                    Some((status, _)) => json!({"ok": status < 400, "type": kind, "url": url}),
                    None => json!({"ok": false, "reason": "Could not reach image backend"}),
                }
            } else {
                match legacy_http_json("GET", &format!("{url}/system_stats"), None, Duration::from_secs(5)).await {
                    Some((status, _)) => json!({"ok": status < 400, "type": kind, "url": url}),
                    None => json!({"ok": false, "reason": "Could not reach image backend"}),
                }
            };
            crate::edits::json_response(&answer)
        }
        "/api/ai/imagegen/models" | "/api/ai/imagegen/loras" | "/api/ai/imagegen/upscalers" | "/api/ai/imagegen/refiners" | "/api/ai/imagegen/ipadapter-models" | "/api/ai/imagegen/samplers-schedulers" => {
            if kind == "swarmui" {
                let sid = swarm_session(&url).await;
                let (body_path, field) = match path {
                    "/api/ai/imagegen/loras" => ("LoRA", "loras"),
                    "/api/ai/imagegen/upscalers" => ("Upscale", "upscalers"),
                    "/api/ai/imagegen/refiners" => ("Refiner", "refiners"),
                    "/api/ai/imagegen/ipadapter-models" => ("IPAdapter", "models"),
                    _ => ("", "models"),
                };
                if path == "/api/ai/imagegen/samplers-schedulers" {
                    let endpoint = format!("{url}/comfyui/object_info/KSampler");
                    let v = match legacy_http_json("GET", &endpoint, None, Duration::from_secs(8)).await {
                        Some((_, v)) => v,
                        None => json!({}),
                    };
                    let samplers = object_list(&v, "KSampler", "sampler_name");
                    let schedulers = object_list(&v, "KSampler", "scheduler");
                    crate::edits::json_response(&json!({
                        "samplers": if samplers.is_empty() { legacy_sampler_fallback() } else { samplers },
                        "schedulers": if schedulers.is_empty() { legacy_scheduler_fallback() } else { schedulers },
                    }))
                } else {
                    let body = json!({"session_id": sid, "path": body_path, "depth": 10});
                    let names = match legacy_http_json("POST", &format!("{url}/API/ListModels"), Some(&body), Duration::from_secs(8)).await {
                        Some((status, v)) if status < 400 => v.get("files").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|m| m.get("name").and_then(|v| v.as_str()).map(str::to_string)).collect()).unwrap_or_default(),
                        _ => vec![],
                    };
                    crate::edits::json_response(&json!({field: names}))
                }
            } else {
                let (node, field, key) = match path {
                    "/api/ai/imagegen/models" => ("CheckpointLoaderSimple", "ckpt_name", "models"),
                    "/api/ai/imagegen/loras" => ("LoraLoader", "lora_name", "loras"),
                    "/api/ai/imagegen/upscalers" => ("UpscaleModelLoader", "model_name", "upscalers"),
                    "/api/ai/imagegen/samplers-schedulers" => ("KSampler", "", "samplers"),
                    _ => ("", "", ""),
                };
                if path == "/api/ai/imagegen/samplers-schedulers" {
                    let v = match legacy_http_json("GET", &format!("{url}/object_info/KSampler"), None, Duration::from_secs(8)).await {
                        Some((_, v)) => v,
                        None => json!({}),
                    };
                    let samplers = object_list(&v, "KSampler", "sampler_name");
                    let schedulers = object_list(&v, "KSampler", "scheduler");
                    crate::edits::json_response(&json!({
                        "samplers": if samplers.is_empty() { legacy_sampler_fallback() } else { samplers },
                        "schedulers": if schedulers.is_empty() { legacy_scheduler_fallback() } else { schedulers },
                    }))
                } else if node.is_empty() {
                    crate::edits::json_response(&json!({key: []}))
                } else {
                    let v = match legacy_http_json("GET", &format!("{url}/object_info/{node}"), None, Duration::from_secs(8)).await {
                        Some((_, v)) => v,
                        None => json!({}),
                    };
                    crate::edits::json_response(&json!({key: object_list(&v, node, field)}))
                }
            }
        }
        "/api/ai/imagegen/updates" | "/api/ai/imagegen/backends" | "/api/ai/imagegen/progress" => {
            if kind == "swarmui" {
                let sid = swarm_session(&url).await;
                if path.ends_with("/updates") {
                    let body = json!({"session_id": sid});
                    let v = match legacy_http_json("POST", &format!("{url}/API/CheckForUpdates"), Some(&body), Duration::from_secs(15)).await {
                        Some((status, v)) if status < 400 && v.get("server").is_some() => v,
                        _ => json!({}),
                    };
                    crate::edits::json_response(&json!({"updates": v}))
                } else if path.ends_with("/backends") {
                    let backends = match legacy_http_json("POST", &format!("{url}/API/ListBackends"), Some(&json!({"session_id": sid, "full_data": true})), Duration::from_secs(10)).await {
                        Some((status, v)) if status < 400 => if let Some(a) = v.as_array() { a.clone() } else if let Some(o) = v.as_object() { o.values().cloned().collect() } else { vec![] },
                        _ => vec![],
                    };
                    let resources = match legacy_http_json("POST", &format!("{url}/API/GetServerResourceInfo"), Some(&json!({"session_id": sid})), Duration::from_secs(10)).await {
                        Some((status, v)) if status < 400 => v,
                        _ => json!({}),
                    };
                    crate::edits::json_response(&json!({"backends": backends, "resources": resources}))
                } else {
                    crate::edits::json_response(&json!({"active": false, "percent": 0.0, "current_percent": 0.0, "preview": ""}))
                }
            } else {
                let body = if path.ends_with("/backends") { json!({"backends": [], "resources": {}}) } else if path.ends_with("/progress") { json!({"active": false, "percent": 0.0, "current_percent": 0.0, "preview": ""}) } else { json!({"updates": {}}) };
                crate::edits::json_response(&body)
            }
        }
        _ => None,
    }
}

pub(crate) fn backend_request(b: &Backend, method: &str, path: &str, body: Option<&Value>) -> Option<hyper::Request<http_body_util::Full<bytes::Bytes>>> {
    let uri = format!("{}{}", b.base_url(), path);
    let data = body.map(|v| serde_json::to_vec(v).unwrap_or_default()).unwrap_or_default();
    let mut req = hyper::Request::builder().method(method).uri(uri).header(header::AUTHORIZATION, format!("Bearer {}", b.key));
    if body.is_some() {
        req = req.header(header::CONTENT_TYPE, "application/json");
    }
    req.body(http_body_util::Full::new(bytes::Bytes::from(data))).ok()
}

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
}

/// How long Studio may stay silent (before the first byte, or between two frames of the stream) before the answer is given up:
/// AI_STREAM_IDLE_SECONDS, 30 to 3600, default 900 (a thinking model on a huge prompt can take minutes to start)
fn stream_idle() -> std::time::Duration {
    let secs = std::env::var("AI_STREAM_IDLE_SECONDS").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(900).clamp(30, 3600);
    std::time::Duration::from_secs(secs)
}

/// `stream_chat(...)` with emit_thinking on the Unsloth backend: pieces in order, ending with an error piece on a failure or an empty answer
/// true (nothing sent) when the backend refused a Thinking request before any answer: the caller retries as Python does
async fn stream_chat(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>, tx: &tokio::sync::mpsc::Sender<Piece>) -> bool {
    let mut full: Vec<Value> = if system.is_empty() { vec![] } else { vec![json!({"role": "system", "content": system})] };
    full.extend(messages.iter().cloned());
    let mut opts = b.options_for(model);
    for (k, v) in extra {
        opts.insert(k.clone(), v.clone());
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(full));
    body.insert("stream".into(), json!(true));
    body.extend(translate_options(&opts));
    let (kwargs, effort) = thinking_params(b, model, think, extra);
    body.insert("chat_template_kwargs".into(), kwargs);
    if let Some(e) = effort { body.insert("reasoning_effort".into(), json!(e)); }
    let Some(req) = backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body))) else { return false };
    let idle = stream_idle();
    let resp = match tokio::time::timeout(idle, client().request(req)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            let _ = tx.send(Piece::Error(format!("[AI unavailable: ConnectionError: ConnectError: {e}]"))).await;
            return false;
        }
        Err(_) => {
            let _ = tx.send(Piece::Error(format!("[AI unavailable: Unsloth Studio did not start answering within {} s]", idle.as_secs()))).await;
            return false;
        }
    };
    let status = resp.status().as_u16();
    let mut incoming = resp.into_body();
    if status >= 400 {
        let bytes = incoming.collect().await.map(|c| c.to_bytes()).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes).to_string();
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
            return true;
        }
        let _ = tx.send(Piece::Error(format!("[AI error: Unsloth {status}: {message}]"))).await;
        return false;
    }
    let mut splitter = Splitter { buf: String::new(), in_think: false };
    record_thinking(model, think, false, false);
    let (mut yielded, mut thinking_chars, mut done_reason): (bool, usize, Option<String>) = (false, 0, None);
    let mut pending = Vec::<u8>::new();
    loop {
        // the reader is gone (Esc, the page closed): stop reading, so dropping `incoming` closes the connection and Studio stops generating
        if tx.is_closed() { return false; }
        let next = tokio::select! {
            r = tokio::time::timeout(idle, incoming.frame()) => r,
            _ = tx.closed() => return false,
        };
        let frame = match next {
            Err(_) => {
                let _ = tx.send(Piece::Error(format!("[AI unavailable: Unsloth Studio sent nothing for {} s]", idle.as_secs()))).await;
                return false;
            }
            Ok(None) => break,
            Ok(Some(Ok(f))) => f,
            Ok(Some(Err(e))) => {
                let _ = tx.send(Piece::Error(format!("[AI unavailable: ConnectionError: ReadError: {e}]"))).await;
                return false;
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
            let Ok(Value::Object(ev)) = serde_json::from_str::<Value>(payload) else { continue };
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
                    return true;
                }
                let _ = tx.send(Piece::Error(format!("[AI error: Unsloth {status}: {message}]"))).await;
                return false;
            }
            for choice in ev.get("choices").and_then(|c| c.as_array()).cloned().unwrap_or_default() {
                let delta = choice.get("delta").cloned().unwrap_or(json!({}));
                if let Some(t) = delta.get("reasoning_content").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                    if tx.send(Piece::Thinking(t.to_string())).await.is_err() { return false; }
                    thinking_chars += t.chars().count();
                }
                if let Some(t) = delta.get("content").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                    for (think, text) in splitter.feed(t) {
                        if think {
                            thinking_chars += text.chars().count();
                            if tx.send(Piece::Thinking(text)).await.is_err() { return false; }
                        } else {
                            yielded = true;
                            if tx.send(Piece::Content(text)).await.is_err() { return false; }
                        }
                    }
                }
                if let Some(r) = choice.get("finish_reason").and_then(|r| r.as_str()).filter(|r| !r.is_empty()) {
                    done_reason = Some(r.to_string());
                }
            }
        }
    }
    for (think, text) in splitter.flush() {
        if think {
            thinking_chars += text.chars().count();
            if tx.send(Piece::Thinking(text)).await.is_err() { return false; }
        } else {
            yielded = true;
            if tx.send(Piece::Content(text)).await.is_err() { return false; }
        }
    }
    if let (Some(r), true) = (&done_reason, yielded) {
        let _ = tx.send(Piece::Finish(r.clone())).await;
    }
    if !yielded {
        let msg = if thinking_chars > 0 {
            format!("[empty response from {model} — it produced {thinking_chars} character(s) of hidden \"thinking\" output but no final answer (usually means it ran out of output budget mid-reasoning). Try a shorter prompt, a higher response-length limit, or a non-reasoning model.]")
        } else {
            let detail = done_reason.map_or("no done_reason reported".to_string(), |d| format!("done_reason={d}"));
            format!("[empty response from {model} ({detail}) — try a different model, or check the Unsloth server logs]")
        };
        let _ = tx.send(Piece::Error(msg)).await;
    }
    false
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
        if failed || !cut || round == rounds || answer.trim().is_empty() { return; }
        if window > 0 && crate::long_io::est(system) + msgs.iter().filter_map(|m| m.get("content").and_then(Value::as_str)).map(crate::long_io::est).sum::<i64>() + crate::long_io::est(&answer) > window - 1024 {
            let _ = tx.send(Piece::Note("The answer was cut by the length limit and would not fit the window if continued.".into())).await;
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
                        Piece::Finish(_) => continue,
                        Piece::Note(t) => sse(&json!({"note": t})),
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
    stream_response(rx)
}

/// `POST /api/chronicler/ask`: the answer, or None (the request goes to Python unchanged)
pub async fn chronicler_ask(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let plan = tokio::task::spawn_blocking(move || plan(&cfg, &uri, &headers, &body)).await.ok()??;
    Some(match plan {
        Plan::Refuse(r) => r,
        Plan::Cached(answer) => {
            let (tx, rx) = tokio::sync::mpsc::channel(4);
            tokio::spawn(async move {
                let _ = tx.send(sse(&json!({"token": answer}))).await;
                let _ = tx.send("data: [DONE]\n\n".to_string()).await;
            });
            stream_response(rx)
        }
        Plan::Fresh(job) => run(job),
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
    if !["chat", "ask_ai", "image", "recap", "assist"].contains(&surface) {
        return Some(String::new());
    }
    match defaults.get(surface) {
        None => Some(String::new()),
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => None,
    }
}

fn stream_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Job> {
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
    let surface = if p.is_gm || surface == "chat" || surface == "ask_ai" { surface } else { "chat".into() };
    let requested = if p.is_gm && !model.is_empty() { model } else { surface_default(cfg, &surface)? };
    if !p.is_gm && system.chars().count() > PLAYER_SYSTEM_MAX_CHARS {
        system = system.chars().take(PLAYER_SYSTEM_MAX_CHARS).collect();
    }
    let backend = backend(&db)?;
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
    if think && !extra.contains_key("num_predict") {
        extra.extend(backend.thinking_predict());
    }
    Some(Job { backend, requested, system, messages, think, extra, cache: None, on_done: None, detached: false })
}

/// `POST /api/ai/stream`: the answer, or None (the request goes to Python unchanged)
pub async fn ai_stream(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let job = tokio::task::spawn_blocking(move || stream_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    Some(run(job))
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
    Some(AssistPlan::Run(Assist { backend, op: b.op.clone(), model, system, user, think: b.think, extra }))
}

/// `generate_chat` on the Unsloth backend (one non-streamed answer, Python's sentinel texts on a failure), with the retry of a refused
/// Thinking request
pub(crate) async fn generate_chat(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>) -> String {
    generate_chat_format(b, model, system, messages, think, extra, None).await
}

/// `generate_chat(..., format=schema)`: structured output as `response_format`, retried in plain mode when the backend has no grammar
/// engine for it
pub(crate) async fn generate_chat_format(b: &Backend, model: &str, system: &str, messages: &[Value], think: bool, extra: &Map<String, Value>,
                                         format: Option<&Value>) -> String {
    let mut full: Vec<Value> = if system.is_empty() { vec![] } else { vec![json!({"role": "system", "content": system})] };
    full.extend(messages.iter().cloned());
    let mut opts = b.options_for(model);
    for (k, v) in extra {
        opts.insert(k.clone(), v.clone());
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(full.clone()));
    body.insert("stream".into(), json!(false));
    body.extend(translate_options(&opts));
    let (kwargs, effort) = thinking_params(b, model, think, extra);
    body.insert("chat_template_kwargs".into(), kwargs);
    if let Some(e) = effort { body.insert("reasoning_effort".into(), json!(e)); }
    if let Some(f) = format {
        body.insert("response_format".into(), json!({"type": "json_schema", "json_schema": {"name": "response", "schema": f}}));
    }
    let Some(req) = backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body))) else { return "[AI unavailable: request]".into() };
    let resp = match client().request(req).await {
        Ok(r) => r,
        Err(e) => return format!("[AI unavailable: ConnectError: {e}]"),
    };
    let status = resp.status().as_u16();
    let bytes = match resp.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(e) => return format!("[AI unavailable: ReadError: {e}]"),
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
            return Box::pin(generate_chat_format(b, model, system, messages, think, extra, None)).await;
        }
        if think && thinking_rejection(status as i64, &message) {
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
            return Box::pin(generate_chat(b, model, "", &retry, false, extra)).await;
        }
        return format!("[AI error: Unsloth {status}: {message}]");
    }
    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else { return "[AI unavailable: JSONDecodeError: the backend's answer is not JSON]".into() };
    record_thinking(model, think, false, false);
    let choice = data.get("choices").and_then(|c| c.as_array()).and_then(|c| c.first()).cloned().unwrap_or(json!({}));
    let msg = choice.get("message").cloned().unwrap_or(json!({}));
    let content = msg.get("content").and_then(|c| c.as_str()).unwrap_or("").to_string();
    let mut inline = 0;
    if !content.is_empty() {
        static THINK: OnceLock<regex::Regex> = OnceLock::new();
        let stripped = crate::edits::py_strip_pub(&THINK.get_or_init(|| regex::Regex::new(r"(?s)<think>.*?</think>").unwrap()).replace_all(&content, ""));
        inline = content.chars().count() - stripped.chars().count();
        if !stripped.is_empty() {
            return stripped;
        }
    }
    let thinking = msg.get("reasoning_content").and_then(|t| t.as_str()).unwrap_or("").chars().count() + inline;
    if thinking > 0 {
        return format!("[empty response from {model} — it produced {thinking} character(s) of hidden \"thinking\" output but no final answer (usually means it ran out of output budget mid-reasoning). Try a shorter prompt, a higher response-length limit, or a non-reasoning model.]");
    }
    let detail = match choice.get("finish_reason").and_then(|r| r.as_str()).filter(|r| !r.is_empty()) {
        Some(d) => format!("done_reason={d}"),
        None => "no done_reason reported".into(),
    };
    format!("[empty response from {model} ({detail}) — try a different model, or check the Unsloth server logs]")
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
        let mut images: Vec<String> = vec![];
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
                    if let Some(path) = disk(url) {
                        images.push(base64::engine::general_purpose::STANDARD.encode(std::fs::read(path).ok()?));
                    }
                }
                _ => {}
            }
        }
        if images.is_empty() {
            messages.push(json!({"role": role, "content": content}));
        } else {
            // `_translate_messages`: text, then each picture as an image_url part (JPEG sniffed by its base64 prefix, else PNG)
            let mut parts = vec![];
            if !content.is_empty() {
                parts.push(json!({"type": "text", "text": content}));
            }
            for b in images {
                let media = if b.starts_with("/9j/") { "image/jpeg" } else { "image/png" };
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
                .map(|mut t| { t.preserve = options.get("_preserve").and_then(Value::as_bool).unwrap_or(false); t });
            let text = match level {
                Some(t) if t.on => crate::world_workbench::think::deliberate(&backend, &model, &system, &messages, &t, None).await,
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

// ── the Session Log recap (POST /api/session-log/<id>/recap, app/routers/sessions.py; the job: audio_jobs purpose="session_log_recap") ──

const RECAP_ERROR_BACKOFF_SECS: i64 = 60;
const DEFAULT_RAG_ENTITY_LIMIT: i64 = 15;
const DEFAULT_RAG_NOTES_LIMIT: i64 = 5;

pub(crate) fn recap_text(k: &str) -> String {
    nd_render::app::data()["recap_texts"][k].as_str().unwrap_or("").to_string()
}

/// `int(raw)` for a body field the way the route's parsers take it: None for absent / null / "", the number, or Err (Python's 400 or
/// a conversion it alone knows)
fn body_int(v: Option<&Value>) -> Result<Option<i64>, ()> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.is_empty() => Ok(None),
        Some(Value::String(s)) => {
            let t = s.trim();
            if !t.is_empty() && t.trim_start_matches(['+', '-']).bytes().all(|b| b.is_ascii_digit()) && t.matches(['+', '-']).count() <= 1 {
                t.parse::<i64>().map(Some).map_err(|_| ())
            } else {
                Err(())
            }
        }
        Some(Value::Bool(b)) => Ok(Some(*b as i64)),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => Ok(Some(i)),
            None => n.as_f64().filter(|f| f.is_finite() && f.abs() < 9.0e15).map(|f| Some(f.trunc() as i64)).ok_or(()),
        },
        _ => Err(()),
    }
}

/// A DateTime column's text as SQLAlchemy binds it ("YYYY-MM-DD HH:MM:SS.ffffff")
fn sql_stamp(t: &str) -> String {
    if t.len() == 19 { format!("{t}.000000") } else { t.to_string() }
}

enum LogRecap {
    Answer(Value),
    TooSoon,
    Create(i64),
}

fn session_log_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<LogRecap> {
    let sid: i64 = uri.path().strip_prefix("/api/session-log/")?.strip_suffix("/recap")?.parse().ok()?;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let wid: i64 = db.query_row("SELECT world_id FROM game_sessions WHERE id = ?1", [sid], |r| r.get(0)).ok()?;
    let recap_touch: Option<String> = db.query_row("SELECT recap_content_touch FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok()?;
    if !p.is_gm && db.query_row("SELECT 1 FROM world_memberships WHERE world_id = ?1 AND user_id = ?2", [wid, p.user_id], |_| Ok(())).is_err() {
        return None; // the 404 is Python's
    }
    let gm = p.is_gm;
    let audience = if gm { "gm" } else { "players" };
    let b = if body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None }
    };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let model = if gm { text("model")? } else { String::new() };
    let think = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    let mut use_rag = crate::edits::py_truthy_pub(b.get("use_rag"));
    let (mut rag_e, mut rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let (min_t, max_t) = (body_int(b.get("min_tokens")).ok()?, body_int(b.get("max_tokens")).ok()?);
    if min_t.is_some_and(|v| v < 1) || max_t.is_some_and(|v| v < 1) || matches!((min_t, max_t), (Some(a), Some(z)) if a > z) {
        return None;
    }
    let strictness = match b.get("strictness") {
        None | Some(Value::Null) => "guideline".to_string(),
        Some(Value::String(s)) if s.is_empty() => "guideline".to_string(),
        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
        Some(_) => return None,
    };
    if !["guideline", "firm", "strict"].contains(&strictness.as_str()) {
        return None;
    }
    let extra = text("extra_instructions")?;
    if !gm && use_rag {
        (use_rag, rag_e, rag_n) = (false, None, None);
    }
    let requested = if model.is_empty() { surface_default(cfg, "recap")? } else { model.clone() };
    let force = crate::edits::py_truthy_pub(b.get("force")) && gm;
    let newest: Option<String> = db.query_row("SELECT max(coalesce(updated_at, created_at)) FROM facts WHERE game_session_id = ?1", [sid], |r| r.get(0)).ok().flatten();
    let min_stamp = "0001-01-01 00:00:00.000000".to_string();
    let cutoff = [newest.map(|t| sql_stamp(&t)), recap_touch.map(|t| sql_stamp(&t))].into_iter().flatten().fold(min_stamp, |a, t| if t > a { t } else { a });
    let filter = "purpose = 'session_log_recap' AND game_session_id = ?1 AND audience = ?2 AND created_at >= ?3 AND coalesce(model, '') = ?4 \
        AND coalesce(think, 1) = ?5 AND coalesce(use_rag, 0) = ?12 AND coalesce(rag_entity_limit, 15) = ?6 AND coalesce(rag_notes_limit, 5) = ?7 \
        AND coalesce(extra_instructions, '') = ?8 AND coalesce(min_tokens, 0) = ?9 AND coalesce(max_tokens, 0) = ?10 AND coalesce(condense_strictness, 'guideline') = ?11";
    let params = rusqlite::params![sid, audience, cutoff, requested, think as i64, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT),
        extra, min_t.unwrap_or(0), max_t.unwrap_or(0), strictness, use_rag as i64];
    let one = |status_sql: &str| -> Option<(i64, Option<String>, Option<String>)> {
        db.query_row(&format!("SELECT id, result_json, error FROM audio_jobs WHERE {status_sql} AND {filter} ORDER BY created_at DESC, id DESC LIMIT 1"), params,
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok()
    };
    if !force {
        if let Some((_, result, _)) = one("status = 'done'") {
            if let Ok(v) = serde_json::from_str::<Value>(result.as_deref().unwrap_or("")) {
                return Some(LogRecap::Answer(v));
            }
        }
    }
    if let Some((id, _, _)) = one("status IN ('pending', 'transcribing', 'summarizing')") {
        return Some(LogRecap::Answer(json!({"pending": true, "job_id": id})));
    }
    backend(&db)?;
    if !force {
        let since = crate::orm::stamp_after(-RECAP_ERROR_BACKOFF_SECS);
        let recent = db.query_row(&format!("SELECT error FROM audio_jobs WHERE status = 'error' AND {filter} AND created_at >= ?13 ORDER BY created_at DESC, id DESC LIMIT 1"),
            rusqlite::params![sid, audience, cutoff, requested, think as i64, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT),
                extra, min_t.unwrap_or(0), max_t.unwrap_or(0), strictness, use_rag as i64, since], |r| r.get::<_, Option<String>>(0)).ok();
        if let Some(error) = recent {
            let error = error.filter(|e| !e.is_empty()).unwrap_or_else(|| "Recap generation failed.".into());
            return Some(LogRecap::Answer(json!({"failed": true, "error": error})));
        }
    }
    if !gm {
        let mut cd = cooldowns().lock().ok()?;
        if cd.get(&p.user_id).is_some_and(|t| t.elapsed() < COOLDOWN) {
            return Some(LogRecap::TooSoon);
        }
        cd.insert(p.user_id, Instant::now());
    }
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    let id = crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_log_recap".into())),
        ("filename", Sql::Text("Session Log recap".into())), ("status", Sql::Text("pending".into())), ("game_session_id", Sql::Integer(sid)),
        ("created_by_user_id", Sql::Integer(p.user_id)), ("audience", Sql::Text(audience.into())), ("model", Sql::Text(requested)),
        ("think", Sql::Integer(think as i64)), ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("min_tokens", opt_int(min_t)), ("max_tokens", opt_int(max_t)),
        ("condense_strictness", Sql::Text(strictness)), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])?;
    Some(LogRecap::Create(id))
}

/// `POST /api/session-log/<id>/recap`: a fresh recap, the running job, a recent failure, or a new job run here
pub async fn session_log_recap(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let plan = tokio::task::spawn_blocking(move || session_log_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    match plan {
        LogRecap::Answer(v) => crate::edits::json_response(&v),
        LogRecap::TooSoon => Response::builder().status(StatusCode::TOO_MANY_REQUESTS).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
            .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": "Please wait a few seconds before asking again."})))).ok(),
        LogRecap::Create(id) => {
            start_log_recap_job(id);
            crate::edits::json_response(&json!({"pending": true, "job_id": id}))
        }
    }
}

fn start_log_recap_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_log_recap_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_recap_degeneration_ratio`: the share of repeated lines (whitespace-normalised, lowercased) once there are 4 or more
fn degeneration_ratio(recap: &str) -> f64 {
    let lines: Vec<String> = recap.split('\n').map(crate::edits::py_strip_pub).filter(|l| !l.is_empty()).collect();
    if lines.len() < 4 {
        return 0.0;
    }
    let mut seen = std::collections::HashSet::new();
    let mut dupes = 0;
    for l in &lines {
        let key = l.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
        if !seen.insert(key) {
            dupes += 1;
        }
    }
    dupes as f64 / lines.len() as f64
}

pub(crate) fn chars_per_token(text: &str) -> i64 {
    let sample: Vec<char> = text.chars().take(4000).collect();
    if sample.is_empty() { return 4 }
    if (sample.iter().filter(|c| (**c as u32) > 127).count() as f64) / (sample.len() as f64) > 0.3 { 2 } else { 4 }
}

/// `_length_target_addendum`
fn length_addendum(min_t: Option<i64>, max_t: Option<i64>, strictness: &str, cpt: i64, noun: &str, source: &str) -> String {
    let mut notes = vec![];
    if let Some(m) = min_t.filter(|v| *v != 0) {
        notes.push(if strictness == "guideline" {
            format!("at least ~{m} tokens (~{} characters) — don't cut it any shorter than that even if you could say it in fewer words", m * cpt)
        } else {
            format!("REQUIRED: the {noun} MUST be at least ~{m} tokens (~{} characters) — a shorter output is a failed request; expand with specific detail (scene beats, names, consequences) from the {source} to reach it", m * cpt)
        });
    }
    if let Some(m) = max_t.filter(|v| *v != 0) {
        notes.push(if strictness == "guideline" {
            format!("no more than ~{m} tokens (~{} characters)", m * cpt)
        } else {
            format!("REQUIRED: stay at or below ~{m} tokens (~{} characters); trim detail rather than exceeding it", m * cpt)
        });
    }
    if notes.is_empty() {
        return String::new();
    }
    format!("\n\n{} for the {noun}: {}.", if strictness == "guideline" { "Length target" } else { "Length requirements" }, notes.join(" and "))
}

/// `summarize_session_from_facts`
async fn summarize_facts(b: &Backend, facts: &[String], model: &str, extra: &str, think: bool, min_t: Option<i64>, max_t: Option<i64>, strictness: &str, lore: &str) -> String {
    if facts.is_empty() {
        return String::new();
    }
    let bullets = facts.iter().map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n");
    let mut system = recap_text("_SUMMARIZE_FACTS_SYSTEM");
    if (strictness == "firm" || strictness == "strict") && !crate::edits::py_strip_pub(extra).is_empty() {
        system.push_str(&recap_text("_STRICT_COMPLIANCE_NOTE"));
    }
    if !extra.is_empty() {
        system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {extra}");
    }
    system = with_world_context(&system, lore);
    system.push_str(&length_addendum(min_t, max_t, strictness, chars_per_token(&bullets), "session recap", "facts"));
    let mut opts = Map::new();
    if let Some(m) = max_t.filter(|m| *m != 0 && !think) {
        opts.insert("num_predict".into(), json!(m));
    }
    opts.extend(b.thinking_predict_if(think));
    if !opts.contains_key("num_predict") {
        let configured = b.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            opts.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    let msgs = [json!({"role": "user", "content": bullets})];
    let (mut recap, mut truncated) = clean_degenerate_t(&generate_chat(b, model, &system, &msgs, think, &opts).await);
    if (truncated || degeneration_ratio(&recap) > 0.4) && !opts.contains_key("repeat_penalty") {
        let mut retry_opts = opts.clone();
        retry_opts.insert("repeat_penalty".into(), json!(1.2));
        let (retry, retry_trunc) = clean_degenerate_t(&generate_chat(b, model, &system, &msgs, think, &retry_opts).await);
        let (rr, or) = (degeneration_ratio(&retry), degeneration_ratio(&recap));
        if rr < or || (rr == or && !retry_trunc && truncated) {
            (recap, truncated) = (retry, retry_trunc);
        }
    }
    let _ = truncated;
    recap
}

/// `_format_session_rewards`: the deterministic Rewards footer
fn session_rewards(xp: i64, loot: &[Value]) -> String {
    let show = |v: Option<&Value>, d: &str| match v {
        None => d.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(t)) => if *t { "True".into() } else { "False".into() },
        Some(Value::Null) => "None".into(),
        Some(other) => other.to_string(),
    };
    let mut lines = vec![];
    if xp != 0 {
        lines.push(format!("- **XP awarded:** {xp}"));
    }
    if !loot.is_empty() {
        let items: Vec<String> = loot.iter().map(|it| format!("{} ×{}", show(it.get("name"), "?"), show(it.get("qty"), "1"))).collect();
        lines.push(format!("- **Loot given:** {}", items.join(", ")));
    }
    if lines.is_empty() { String::new() } else { format!("## Rewards\n{}", lines.join("\n")) }
}

/// `_run_job` for purpose="session_log_recap"
async fn run_log_recap_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    type Prep = (Backend, String, bool, Vec<String>, String, Option<i64>, Option<i64>, String, i64, Vec<Value>, String);
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<Prep, String>> {
        let db = crate::writes::open(&c)?;
        let (model, think, gsid, audience, extra, min_t, max_t, strictness): (Option<String>, Option<i64>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>) =
            db.query_row("SELECT model, think, game_session_id, audience, extra_instructions, min_tokens, max_tokens, condense_strictness FROM audio_jobs WHERE id = ?1", [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))).ok()?;
        let (use_rag, rag_e, rag_n, job_world): (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = db.query_row("SELECT use_rag, rag_entity_limit, rag_notes_limit, world_id FROM audio_jobs WHERE id = ?1", [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let gs: Option<(i64, Option<i64>, Option<String>)> = gsid.and_then(|g| db.query_row("SELECT world_id, xp_awarded, loot_json FROM game_sessions WHERE id = ?1", [g],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).ok());
        let Some((wid, xp, loot)) = gs else { return Some(Err("This session no longer exists.".into())) };
        let audience = audience.unwrap_or_else(|| "players".into());
        let mut st = db.prepare_cached(&format!("SELECT content FROM facts WHERE game_session_id = ?1{} ORDER BY created_at",
            if audience == "gm" { "" } else { " AND visible_to_players IS NOT 0" })).ok()?;
        let facts: Vec<String> = st.query_map([gsid], |r| r.get::<_, Option<String>>(0)).ok()?.filter_map(Result::ok).map(|f| f.unwrap_or_default()).collect();
        let world_instr: Option<String> = db.query_row("SELECT recap_instructions FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok().flatten();
        let instructions = [crate::edits::py_strip_pub(&world_instr.unwrap_or_default()), crate::edits::py_strip_pub(&extra.unwrap_or_default())]
            .into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        let loot: Vec<Value> = serde_json::from_str::<Value>(loot.as_deref().filter(|l| !l.is_empty()).unwrap_or("[]")).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default();
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let Some(backend) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = if model.is_empty() { backend.model.clone() } else { model };
        let lore = match (use_rag.unwrap_or(0) != 0, job_world.filter(|w| *w != 0), facts.is_empty()) {
            (true, Some(w), false) => {
                let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
                crate::retrieval::build_rag_context_pcs(&db, w, &facts.join("\n"), rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
            }
            _ => String::new(),
        };
        Some(Ok((backend, model, think.map_or(true, |t| t != 0), facts, instructions, min_t, max_t, strictness.unwrap_or_else(|| "guideline".into()), xp.unwrap_or(0), loot, lore)))
    }).await.ok().flatten();
    let finish = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(db) = crate::writes::open(&c) {
                let mut f = fields;
                f.push(("finished_at", Sql::Text(crate::orm::now_stamp())));
                f.push(("checkpoint_json", Sql::Text(String::new())));
                crate::orm::update(&db, "audio_jobs", id, &f);
            }
        })
    };
    let (backend, model, think, facts, instructions, min_t, max_t, strictness, xp, loot, lore) = match prep {
        None => return,
        Some(Err(e)) => {
            let _ = finish(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e))]).await;
            return;
        }
        Some(Ok(p)) => p,
    };
    if facts.is_empty() {
        let _ = finish(vec![("status", Sql::Text("done".into())), ("result_json", Sql::Text(nd_render::py_dumps(&json!({"recap": "", "empty": true}))))]).await;
        return;
    }
    let failed = |t: &str| t.starts_with("[AI ") || t.starts_with("[empty response");
    let starved = |t: &str| t.starts_with("[empty response") && t.contains("hidden \"thinking\"");
    let mut recap = summarize_facts(&backend, &facts, &model, &instructions, think, min_t, max_t, &strictness, &lore).await;
    if failed(&recap) || starved(&recap) {
        let _ = finish(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(recap))]).await;
        return;
    }
    if strictness == "strict" && (min_t.is_some_and(|v| v != 0) || max_t.is_some_and(|v| v != 0)) {
        let cpt = chars_per_token(&recap);
        let est = (recap.chars().count() as i64 + cpt - 1) / cpt;
        let below = min_t.is_some_and(|m| m != 0 && (est as f64) < m as f64 * 0.85);
        let above = max_t.is_some_and(|m| m != 0 && (est as f64) > m as f64 * 1.15);
        if below || above {
            let note = if below {
                format!("Your previous draft was ~{est} tokens; the requirement is at least ~{} tokens. Expand it with more specific detail from the facts.", min_t.unwrap_or(0))
            } else {
                format!("Your previous draft was ~{est} tokens; the requirement is at most ~{} tokens. Trim it to fit.", max_t.unwrap_or(0))
            };
            let combined = [crate::edits::py_strip_pub(&instructions), crate::edits::py_strip_pub(&note)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
            let retry = summarize_facts(&backend, &facts, &model, &combined, think, min_t, max_t, &strictness, &lore).await;
            if !failed(&retry) && !starved(&retry) {
                recap = retry;
            }
        }
    }
    let rewards = session_rewards(xp, &loot);
    if !rewards.is_empty() {
        recap = format!("{recap}\n\n{rewards}");
    }
    let _ = finish(vec![("status", Sql::Text("done".into())), ("result_json", Sql::Text(nd_render::py_dumps(&json!({"recap": recap}))))]).await;
}


/// `_with_world_context(system, lore)`: retrieved lore ahead of the system prompt, for accuracy only
fn with_world_context(system: &str, lore: &str) -> String {
    if lore.is_empty() {
        return system.to_string();
    }
    format!("Relevant world lore and notes (for accuracy only — don't invent beyond what's here). If the input text refers to a character or place differently than this list — a different spelling, transliteration, or translation, e.g. because the input is in another language — use the exact name from this list instead; don't invent your own translation or transliteration of it:\n{lore}\n\n{system}")
}

// ── the dashboard's world summary (POST /api/ai/world-summary; the job: audio_jobs purpose="world_summary") ──

fn world_summary_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let (p, wid) = assist_caller(&db, cfg, uri, headers)?;
    let b = if body.is_empty() { Map::new() } else {
        match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None }
    };
    let model = match b.get("model") { None => String::new(), Some(Value::String(m)) => m.clone(), _ => return None };
    let flag = |k: &str, d: bool| match b.get(k) { None => Some(d), Some(Value::Bool(t)) => Some(*t), _ => None };
    let (think, use_rag) = (flag("think", true)?, flag("use_rag", false)?);
    let mut rag = [None, None];
    for (i, k) in ["rag_entity_limit", "rag_notes_limit"].iter().enumerate() {
        match b.get(*k) {
            None | Some(Value::Null) => {}
            Some(Value::Number(n)) if n.is_i64() => rag[i] = n.as_i64(),
            Some(_) => return None,
        }
    }
    backend(&db)?;
    let model = if model.is_empty() { surface_default(cfg, "assist")? } else { model };
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("world_summary".into())),
        ("filename", Sql::Text("World summary".into())), ("status", Sql::Text("pending".into())), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(think as i64)),
        ("use_rag", Sql::Integer((use_rag && p.is_gm) as i64)), ("rag_entity_limit", opt_int(rag[0])), ("rag_notes_limit", opt_int(rag[1])),
        ("audience", Sql::Text(if p.is_gm { "gm" } else { "players" }.into())), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/ai/world-summary`: {job_id, pending}, the job run here
pub async fn world_summary_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || world_summary_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_world_summary_job(id);
    crate::edits::json_response(&json!({"job_id": id, "pending": true}))
}

fn start_world_summary_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_world_summary_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_world_summary_state_text(world, audience)`: the campaign digest the summary is written from ("" when there is nothing)
fn world_state_text(db: &rusqlite::Connection, wid: i64, audience: &str) -> Option<String> {
    let (name, description): (Option<String>, Option<String>) = match db.query_row("SELECT name, description FROM worlds WHERE id = ?1", [wid], |r| Ok((r.get(0)?, r.get(1)?))) {
        Ok(v) => v,
        Err(_) => return Some(String::new()),
    };
    let vis = if audience == "gm" { "" } else { " AND visible_to_players IS NOT 0" };
    let rows = |sql: String| -> Option<Vec<Map<String, Value>>> {
        let mut st = db.prepare_cached(&sql).ok()?;
        let r = st.query_map([wid], |r| crate::layout::row_map(r)).ok()?.collect::<Result<Vec<_>, _>>().ok();
        r
    };
    let entities = rows(format!("SELECT kind, name, subtype, summary FROM entities WHERE world_id = ?1{vis} ORDER BY updated_at DESC LIMIT 120"))?;
    let quests = rows(format!("SELECT status, title, summary FROM quests WHERE world_id = ?1{vis} ORDER BY updated_at DESC LIMIT 30"))?;
    let facts = rows(format!("SELECT content FROM facts WHERE world_id = ?1{vis} ORDER BY created_at DESC LIMIT 40"))?;
    let sessions = rows("SELECT session_num, title, session_date, summary FROM game_sessions WHERE world_id = ?1 ORDER BY session_num DESC LIMIT 10".into())?;
    if entities.is_empty() && quests.is_empty() && facts.is_empty() && sessions.is_empty() {
        return Some(String::new());
    }
    let t = |m: &Map<String, Value>, k: &str| -> String {
        match m.get(k) { Some(Value::String(s)) => s.clone(), Some(Value::Null) | None => String::new(), Some(v) => v.to_string() }
    };
    let some = |m: &Map<String, Value>, k: &str| crate::edits::py_truthy_pub(m.get(k));
    let mut lines = vec![format!("# {}", name.unwrap_or_else(|| "None".into())), description.unwrap_or_default(), String::new()];
    if !entities.is_empty() {
        lines.push(format!("## Recent entities ({})", entities.len()));
        for e in &entities {
            let mut line = format!("- [{}] {}", t(e, "kind"), t(e, "name"));
            if some(e, "subtype") { line.push_str(&format!(" ({})", t(e, "subtype"))); }
            if some(e, "summary") { line.push_str(&format!(": {}", t(e, "summary"))); }
            lines.push(line);
        }
        lines.push(String::new());
    }
    if !quests.is_empty() {
        lines.push(format!("## Quests ({})", quests.len()));
        for q in &quests {
            let status = if some(q, "status") { t(q, "status") } else { "active".into() };
            let mut line = format!("- [{status}] {}", t(q, "title"));
            if some(q, "summary") { line.push_str(&format!(": {}", t(q, "summary"))); }
            lines.push(line);
        }
        lines.push(String::new());
    }
    if !facts.is_empty() {
        lines.push(format!("## Recent facts ({}, newest first)", facts.len()));
        for f in &facts {
            lines.push(format!("- {}", match f.get("content") { Some(Value::String(s)) => s.clone(), _ => "None".into() }));
        }
        lines.push(String::new());
    }
    if !sessions.is_empty() {
        lines.push(format!("## Recent sessions ({})", sessions.len()));
        for s in &sessions {
            let num = if some(s, "session_num") { t(s, "session_num") } else { "?".into() };
            let mut line = format!("- #{num} {}", t(s, "title"));
            if some(s, "session_date") { line.push_str(&format!(" ({})", t(s, "session_date"))); }
            if some(s, "summary") { line.push_str(&format!(": {}", t(s, "summary").chars().take(300).collect::<String>())); }
            lines.push(line);
        }
        lines.push(String::new());
    }
    Some(lines.join("\n"))
}

/// `_run_job` for purpose="world_summary": the digest built now, one world_summary run_assist call, the text to `recap`
async fn run_world_summary_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<(Backend, String, bool, (String, String), Map<String, Value>), String>> {
        let db = crate::writes::open(&c)?;
        let (wid, model, think, use_rag, rag_e, rag_n, audience): (i64, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<String>) =
            db.query_row("SELECT world_id, model, think, use_rag, rag_entity_limit, rag_notes_limit, audience FROM audio_jobs WHERE id = ?1", [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))).ok()?;
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let audience = audience.filter(|a| !a.is_empty()).unwrap_or_else(|| "players".into());
        let state = world_state_text(&db, wid, &audience)?;
        if crate::edits::py_strip_pub(&state).is_empty() {
            return Some(Err("This world has no content to summarize yet.".into()));
        }
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            crate::retrieval::build_rag_context(&db, wid, &state, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[]).unwrap_or_default()
        } else { String::new() };
        let Some(backend) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { backend.model.clone() } else { model };
        let think = think.map_or(true, |t| t != 0);
        let (system, user) = assist_prompt("world_summary", &state, "", "", "").ok()?;
        let extra = assist_options(&backend, think);
        Some(Ok((backend, model, think, (with_world_context(&system, &lore), user), extra)))
    }).await.ok().flatten();
    let fields = match prep {
        None => return,
        Some(Err(e)) => vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e))],
        Some(Ok((backend, model, think, (system, user), extra))) => {
            let text = clean_degenerate(&generate_chat(&backend, &model, &system, &[json!({"role": "user", "content": user})], think, &extra).await);
            if text.starts_with("[AI ") || text.starts_with("[empty response") {
                vec![("status", Sql::Text("error".into())), ("error", Sql::Text(text))]
            } else {
                vec![("status", Sql::Text("done".into())), ("recap", Sql::Text(text))]
            }
        }
    };
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(db) = crate::writes::open(&cfg) {
            let mut f = fields;
            f.push(("finished_at", Sql::Text(crate::orm::now_stamp())));
            f.push(("checkpoint_json", Sql::Text(String::new())));
            crate::orm::update(&db, "audio_jobs", id, &f);
        }
    }).await;
}


// ── Condense (POST /api/sessions/ai/condense-job; the job: audio_jobs purpose="condense") ──

fn condense_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if crate::pages::edit_level(&p, w, "sessions") != Some(true) {
        return None;
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let recap = text("recap")?;
    if recap.is_empty() {
        return None;
    }
    let (min_t, max_t) = (body_int(b.get("min_tokens")).ok()?, body_int(b.get("max_tokens")).ok()?);
    if min_t.is_some_and(|v| v < 1) || max_t.is_some_and(|v| v < 1) || matches!((min_t, max_t), (Some(a), Some(z)) if a > z) {
        return None;
    }
    let strictness = match b.get("strictness") {
        None | Some(Value::Null) => "guideline".to_string(),
        Some(Value::String(s)) if s.is_empty() => "guideline".to_string(),
        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
        Some(_) => return None,
    };
    if !["guideline", "firm", "strict"].contains(&strictness.as_str()) {
        return None;
    }
    let extra = text("extra_instructions")?;
    // _reject_if_too_long_to_condense: Python's 400
    let all = format!("{recap}{extra}");
    let cpt = chars_per_token(&all);
    let max_auto = max_auto_ctx();
    if (all.chars().count() as i64 + cpt - 1) / cpt > max_auto - 512 {
        return None;
    }
    let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
    let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let gs_id = match b.get("game_session_id") {
        v if !crate::edits::py_truthy_pub(v) => None,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::String(s)) if !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) => s.parse().ok(),
        _ => return None,
    };
    let model = text("model")?;
    let think = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    backend(&db)?;
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("condense".into())), ("filename", Sql::Text("Condense".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", opt_int(gs_id)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(think as i64)),
        ("fit_context", Sql::Integer(crate::edits::py_truthy_pub(b.get("fit_context")) as i64)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("min_tokens", opt_int(min_t)), ("max_tokens", opt_int(max_t)),
        ("condense_strictness", Sql::Text(strictness)), ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)),
        ("rag_notes_limit", opt_int(rag_n)), ("transcript", Sql::Text(recap)), ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/sessions/ai/condense-job`: {job_id}, the job run here
pub async fn condense_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || condense_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_condense_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

fn start_condense_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_condense_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `condense_recap` (with `condense_call_options`' num_ctx left out: Unsloth fixes the context at load)
async fn condense(b: &Backend, recap: &str, model: &str, think: bool, extra: &str, min_t: Option<i64>, max_t: Option<i64>, lore: &str, expanded: bool, strictness: &str) -> String {
    let mut system = recap_text("_CONDENSE_RECAP_SYSTEM");
    if (strictness == "firm" || strictness == "strict") && !crate::edits::py_strip_pub(extra).is_empty() {
        system.push_str(&recap_text("_STRICT_COMPLIANCE_NOTE"));
    }
    if !extra.is_empty() {
        system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {extra}");
    }
    system = with_world_context(&system, lore);
    system.push_str(&length_addendum(min_t, max_t, strictness, chars_per_token(recap), "condensed recap", "recap"));
    let mut opts = Map::new();
    if let Some(m) = max_t.filter(|m| *m != 0 && !think) {
        opts.insert("num_predict".into(), json!(m));
    }
    if expanded {
        let configured = b.options.get("num_predict").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
        let headroom = std::env::var("THINKING_HEADROOM_TOKENS").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(4096).max(0);
        let expanded_headroom = std::env::var("THINKING_EXPANDED_HEADROOM_TOKENS").ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(12288).max(headroom);
        opts.insert("num_predict".into(), json!(configured + expanded_headroom));
    } else {
        opts.extend(b.thinking_predict_if(think));
    }
    if !opts.contains_key("num_predict") {
        let configured = b.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            opts.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    generate_chat(b, model, &system, &[json!({"role": "user", "content": recap})], think, &opts).await
}

/// `_run_job` for purpose="condense": lore, the Thinking ladder for a starved answer, the strict-length retry, the done / error row
async fn run_condense_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    struct Job { b: Backend, model: String, think: bool, text: String, instructions: String, min_t: Option<i64>, max_t: Option<i64>, strictness: String, lore: String }
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<Job, String>> {
        let db = crate::writes::open(&c)?;
        let row: (i64, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>) =
            db.query_row("SELECT world_id, model, think, transcript, extra_instructions, min_tokens, max_tokens, condense_strictness, use_rag, rag_entity_limit, rag_notes_limit, game_session_id FROM audio_jobs WHERE id = ?1",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?))).ok()?;
        let (wid, model, think, text, extra, min_t, max_t, strictness, use_rag, rag_e, rag_n, gsid) = row;
        let text = text.unwrap_or_default();
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
            crate::retrieval::build_rag_context_pcs(&db, wid, &text, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
        } else { String::new() };
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let world_instr: Option<String> = db.query_row("SELECT recap_instructions FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok().flatten();
        let instructions = [crate::edits::py_strip_pub(&world_instr.unwrap_or_default()), crate::edits::py_strip_pub(&extra.unwrap_or_default())]
            .into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        let Some(b) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { b.model.clone() } else { model };
        Some(Ok(Job { b, model, think: think.map_or(true, |t| t != 0), text, instructions, min_t, max_t, strictness: strictness.unwrap_or_else(|| "guideline".into()), lore }))
    }).await.ok().flatten();
    let set = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        tokio::task::spawn_blocking(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } })
    };
    let j = match prep {
        None => return,
        Some(Err(e)) => {
            let _ = set(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e)), ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))]).await;
            return;
        }
        Some(Ok(j)) => j,
    };
    let failed = |t: &str| t.starts_with("[AI ") || t.starts_with("[empty response");
    let starved = |t: &str| t.starts_with("[empty response") && t.contains("hidden \"thinking\"");
    let plans: Vec<(bool, bool)> = if j.think { vec![(true, false), (true, true), (false, true)] } else { vec![(false, false), (false, true)] };
    let (mut recap, mut last) = (String::new(), (j.think, false));
    for (i, (t, x)) in plans.iter().enumerate() {
        last = (*t, *x);
        recap = condense(&j.b, &j.text, &j.model, *t, &j.instructions, j.min_t, j.max_t, &j.lore, *x, &j.strictness).await;
        if !starved(&recap) || i == plans.len() - 1 {
            break;
        }
        let (nt, nx) = plans[i + 1];
        let _ = if nt != *t {
            set(vec![("think", Sql::Integer(0)), ("think_fallback", Sql::Integer(1)), ("expanded_thinking", Sql::Integer(nx as i64))]).await
        } else {
            set(vec![("expanded_thinking", Sql::Integer(nx as i64))]).await
        };
    }
    if j.strictness == "strict" && (j.min_t.is_some_and(|v| v != 0) || j.max_t.is_some_and(|v| v != 0)) && !failed(&recap) && !starved(&recap) {
        let cpt = chars_per_token(&recap);
        let est = (recap.chars().count() as i64 + cpt - 1) / cpt;
        let below = j.min_t.is_some_and(|m| m != 0 && (est as f64) < m as f64 * 0.85);
        let above = j.max_t.is_some_and(|m| m != 0 && (est as f64) > m as f64 * 1.15);
        if below || above {
            let note = if below {
                format!("Your previous draft was ~{est} tokens; the requirement is at least ~{} tokens. Expand it with more specific detail from the recap.", j.min_t.unwrap_or(0))
            } else {
                format!("Your previous draft was ~{est} tokens; the requirement is at most ~{} tokens. Trim it to fit.", j.max_t.unwrap_or(0))
            };
            let combined = [crate::edits::py_strip_pub(&j.instructions), crate::edits::py_strip_pub(&note)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
            let retry = condense(&j.b, &j.text, &j.model, last.0, &combined, j.min_t, j.max_t, &j.lore, last.1, &j.strictness).await;
            if !failed(&retry) && !starved(&retry) {
                recap = retry;
            }
        }
    }
    let now = Sql::Text(crate::orm::now_stamp());
    let fields = if failed(&recap) {
        vec![("status", Sql::Text("error".into())), ("error", Sql::Text(recap)), ("finished_at", now)]
    } else {
        let (rejected, via_token) = thinking_rejected(&j.model);
        let mut f = vec![("status", Sql::Text("done".into())), ("recap", Sql::Text(recap)), ("finished_at", now)];
        if j.think && rejected {
            f.push(("think_rejected", Sql::Integer(1)));
            if via_token { f.push(("think_token_fallback", Sql::Integer(1))) } else { f.push(("think", Sql::Integer(0))) }
        }
        f
    };
    let _ = set(fields).await;
}

// ── parsing facts out of a recap (POST /api/facts/parse-job; the job: audio_jobs purpose="facts_parse") ──

pub(crate) fn env_i64(k: &str, d: i64) -> i64 {
    std::env::var(k).ok().and_then(|v| v.parse::<i64>().ok()).unwrap_or(d)
}

/// the context window Unsloth Studio says the loaded chat model runs with (0 = not known); kept fresh by `world_workbench::refresh_levels`
static STUDIO_WINDOW: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

pub(crate) fn set_studio_window(n: i64) {
    STUDIO_WINDOW.store(n.max(0), std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn studio_window() -> i64 {
    STUDIO_WINDOW.load(std::sync::atomic::Ordering::Relaxed)
}

/// The ceiling for sizing prompts and chunks: MAX_AUTO_NUM_CTX when the environment sets it, else the window Studio reports for the loaded model, else 32768.
/// (A fixed 32768 wasted half of a 64k window: long recaps were refused or cut into too many parts.)
pub(crate) fn max_auto_ctx() -> i64 {
    match std::env::var("MAX_AUTO_NUM_CTX").ok().and_then(|v| v.trim().parse::<i64>().ok()) {
        Some(n) => n.max(8192),
        None => match studio_window() { w if w > 0 => w.max(8192), _ => 32768 },
    }
}

/// `_facts_parse_chunk_plan`: (chunk characters, reserved tokens)
fn facts_chunk_plan(raw: &str, think: bool, lore_tokens: i64, system: &str) -> (usize, i64) {
    let headroom = env_i64("THINKING_HEADROOM_TOKENS", 4096).max(0);
    let reserve_for = |extra: i64| 1200 + (system.chars().count() as i64) / chars_per_token(system) + if think { headroom } else { 0 } + extra.max(0);
    let mut reserve = reserve_for(lore_tokens + 512);
    if reserve >= max_auto_ctx() {
        reserve = reserve_for(512);
    }
    let target = env_i64("FACTS_PARSE_TARGET_INPUT_TOKENS", if think { 3072 } else { 4096 }).max(1024);
    let input = target.min(max_auto_ctx() - reserve).max(1024);
    ((input * chars_per_token(raw)) as usize, reserve)
}

/// `_split_transcript_into_chunks`: pieces of at most `size` characters, broken at a paragraph, a line or a sentence end past halfway
pub(crate) fn split_chunks(text: &str, size: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= size {
        return vec![text.to_string()];
    }
    let rfind = |w: &[char], pat: &str| -> Option<usize> {
        let p: Vec<char> = pat.chars().collect();
        (0..=w.len().saturating_sub(p.len())).rev().find(|i| w.len() >= p.len() && w[*i..*i + p.len()] == p[..])
    };
    let (mut out, mut pos, n, min_break) = (vec![], 0usize, chars.len(), (size / 2) as i64);
    while pos < n {
        let mut end = (pos + size).min(n);
        if end < n {
            let w = &chars[pos..end];
            let mut brk: i64 = rfind(w, "\n\n").map_or(-1, |i| i as i64);
            if brk < min_break {
                if let Some(i) = rfind(w, "\n").map(|i| i as i64) {
                    if i > brk { brk = i; }
                }
            }
            if brk < min_break {
                for sep in [". ", "! ", "? "] {
                    if let Some(i) = rfind(w, sep).map(|i| i as i64) {
                        if i > brk { brk = i + sep.chars().count() as i64 - 1; }
                    }
                }
            }
            if brk >= min_break {
                end = pos + brk as usize + 1;
            }
        }
        let chunk = crate::edits::py_strip_pub(&chars[pos..end].iter().collect::<String>());
        if !chunk.is_empty() {
            out.push(chunk);
        }
        pos = end;
    }
    out
}

/// One `client.chat(..., format=schema)` call (not streamed): the reply's content, or `_parse_facts_chat_call`'s ValueError text
pub(crate) async fn chat_with_schema(b: &Backend, model: &str, messages: &[Value], think: bool, schema: &Value) -> Result<String, String> {
    let send = |messages: Vec<Value>, think: bool| {
        let mut opts = b.options_for(model);
        let mut body = Map::new();
        body.insert("model".into(), json!(model));
        body.insert("messages".into(), Value::Array(messages));
        body.insert("stream".into(), json!(false));
        opts.remove("num_ctx");
        body.extend(translate_options(&opts));
        let (kwargs, effort) = thinking_params(b, model, think, &Map::new());
        body.insert("chat_template_kwargs".into(), kwargs);
        if let Some(e) = effort { body.insert("reasoning_effort".into(), json!(e)); }
        body.insert("response_format".into(), json!({"type": "json_schema", "json_schema": {"name": "response", "schema": schema}}));
        backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body)))
    };
    async fn call(req: Option<hyper::Request<http_body_util::Full<bytes::Bytes>>>) -> Result<(u16, bytes::Bytes), String> {
        let req = req.ok_or_else(|| "AI unavailable: request".to_string())?;
        let resp = client().request(req).await.map_err(|e| format!("AI unavailable: ConnectError: {e}"))?;
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.map_err(|e| format!("AI unavailable: ReadError: {e}"))?.to_bytes();
        Ok((status, bytes))
    }
    let error_text = |bytes: &[u8], status: u16| -> String {
        let m = match serde_json::from_slice::<Value>(bytes) {
            Ok(Value::Object(o)) => match o.get("error") {
                Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => String::new(),
            },
            _ => String::from_utf8_lossy(bytes).chars().take(500).collect(),
        };
        if m.is_empty() { format!("HTTP {status}") } else { m }
    };
    let content = |bytes: &[u8]| -> Result<String, String> {
        let v: Value = serde_json::from_slice(bytes).map_err(|_| "AI unavailable: JSONDecodeError: the backend's answer is not JSON".to_string())?;
        Ok(v.pointer("/choices/0/message/content").and_then(|c| c.as_str()).unwrap_or("").to_string())
    };
    let (status, bytes) = call(send(messages.to_vec(), think)).await?;
    if status < 400 {
        record_thinking(model, think, false, false);
        return content(&bytes);
    }
    let message = error_text(&bytes, status);
    if !(think && thinking_rejection(status as i64, &message)) {
        return Err(format!("Ollama error {status}: {message}"));
    }
    let thinks = model == "unsloth/gemma-4-26B-A4B-it-GGUF" || crate::edits::py_truthy_pub(b.per_model.get(model).and_then(|m| m.get("thinking")));
    record_thinking(model, true, true, thinks);
    let mut retry = messages.to_vec();
    if thinks {
        match retry.first_mut() {
            Some(Value::Object(first)) if first.get("role") == Some(&json!("system")) => {
                let c = match first.get("content") { Some(Value::String(c)) => c.clone(), _ => String::new() };
                first.insert("content".into(), json!(format!("<|think|>{c}")));
            }
            _ => retry.insert(0, json!({"role": "system", "content": "<|think|>"})),
        }
    }
    let (status, bytes) = call(send(retry, false)).await?;
    if status >= 400 {
        return Err(format!("Ollama error {status}: {}", error_text(&bytes, status)));
    }
    content(&bytes)
}


/// `benchmark_model`'s one call: (completion tokens, prompt tokens, wall-clock nanoseconds) of a non-streamed chat, or the ValueError text Python raises
pub(crate) async fn chat_timed(b: &Backend, model: &str, messages: &[Value], extra: &Map<String, Value>) -> Result<(i64, i64, i64), String> {
    let mut opts = b.options_for(model);
    for (k, v) in extra {
        opts.insert(k.clone(), v.clone());
    }
    opts.remove("num_ctx");
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("messages".into(), Value::Array(messages.to_vec()));
    body.insert("stream".into(), json!(false));
    body.extend(translate_options(&opts));
    body.insert("chat_template_kwargs".into(), json!({"enable_thinking": false}));
    let req = backend_request(b, "POST", "/v1/chat/completions", Some(&Value::Object(body))).ok_or_else(|| "AI unavailable: request".to_string())?;
    let started = std::time::Instant::now();
    let resp = client().request(req).await.map_err(|e| format!("AI unavailable: ConnectError: {e}"))?;
    let status = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.map_err(|e| format!("AI unavailable: ReadError: {e}"))?.to_bytes();
    if status >= 400 {
        let m = match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(o)) => match o.get("error") {
                Some(Value::Object(e)) => e.get("message").map(|m| match m { Value::String(s) => s.clone(), other => other.to_string() }).unwrap_or_default(),
                Some(Value::String(s)) if !s.is_empty() => s.clone(),
                _ => String::new(),
            },
            _ => String::from_utf8_lossy(&bytes).chars().take(500).collect(),
        };
        return Err(format!("Ollama error {status}: {}", if m.is_empty() { format!("HTTP {status}") } else { m }));
    }
    let elapsed = started.elapsed().as_nanos() as i64;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| "AI unavailable: JSONDecodeError: the backend's answer is not JSON".to_string())?;
    let n = |k: &str| v.pointer(&format!("/usage/{k}")).and_then(|x| x.as_i64()).unwrap_or(0);
    Ok((n("completion_tokens"), n("prompt_tokens"), elapsed))
}

/// `_normalized_fact_key`
fn fact_key(content: &str) -> String {
    crate::edits::py_strip_pub(content).to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
        .trim_end_matches(['.', '!', '?', '…']).to_string()
}

/// `parse_facts_from_recap`: the facts of each chunk merged (a repeat dropped); Err when every chunk failed (the first failure)
async fn parse_facts(b: &Backend, raw: &str, model: &str, think: bool, lore: &str, extra: &str, progress: impl Fn(usize, usize)) -> Result<Vec<Value>, String> {
    let mut system = recap_text("_RECAP_SYSTEM");
    if !extra.is_empty() {
        system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {extra}");
    }
    let lore_tokens = if lore.is_empty() { 0 } else { lore.chars().count() as i64 / chars_per_token(lore) };
    let (size, _) = facts_chunk_plan(raw, think, lore_tokens, &system);
    let chunks = split_chunks(raw, size);
    let schema = nd_render::app::data()["recap_texts"]["_RECAP_FACTS_SCHEMA"].clone();
    let (mut merged, mut seen, mut errors) = (vec![], std::collections::HashSet::new(), vec![]);
    for (i, chunk) in chunks.iter().enumerate() {
        progress(i + 1, chunks.len());
        let messages = [json!({"role": "system", "content": system}), json!({"role": "user", "content": with_world_context(chunk, lore)})];
        let reply = match chat_with_schema(b, model, &messages, think, &schema).await {
            Ok(r) => r,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let parsed = (|| -> Option<Vec<Value>> {
            let v: Value = serde_json::from_str(&reply).ok()?;
            let facts = v.get("facts")?.as_array()?.clone();
            let mut items = vec![];
            for f in facts {
                let tags = match f.get("tags") {
                    Some(Value::Array(t)) => t.iter().filter_map(|x| x.as_str()).map(crate::edits::py_strip_pub).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", "),
                    _ => String::new(),
                };
                let content = match f.get("content")? { Value::String(s) => s.clone(), Value::Number(n) => n.to_string(), Value::Bool(t) => if *t { "True".into() } else { "False".into() }, _ => return None };
                let visible = crate::edits::py_truthy_pub(Some(f.get("visible_to_players")?));
                items.push(json!({"content": content, "visible_to_players": visible, "tags": tags}));
            }
            Some(items)
        })();
        let Some(items) = parsed else {
            errors.push("Could not parse facts from that recap — try rephrasing it.".into());
            continue;
        };
        for item in items {
            if seen.insert(fact_key(item["content"].as_str().unwrap_or(""))) {
                merged.push(item);
            }
        }
    }
    if !errors.is_empty() && errors.len() == chunks.len() {
        return Err(errors.swap_remove(0));
    }
    Ok(merged)
}

fn facts_parse_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if p.user_id <= 0 || crate::pages::edit_level(&p, w, "facts") != Some(true) {
        return None;
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let raw = text("text")?;
    if raw.is_empty() {
        return None;
    }
    let gs_id = match b.get("game_session_id") {
        v if !crate::edits::py_truthy_pub(v) => None,
        Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
        Some(Value::String(s)) if s.bytes().all(|c| c.is_ascii_digit()) => s.parse().ok(),
        _ => return None,
    };
    let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
    let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let (model, extra) = (text("model")?, text("extra_instructions")?);
    backend(&db)?;
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("facts_parse".into())), ("filename", Sql::Text("Facts".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", opt_int(gs_id)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(crate::edits::py_truthy_pub(b.get("think")) as i64)),
        ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("transcript", Sql::Text(raw)),
        ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/facts/parse-job`: {job_id}, the job run here
pub async fn facts_parse_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || facts_parse_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_facts_parse_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

fn start_facts_parse_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_facts_parse_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_run_job` for purpose="facts_parse"
async fn run_facts_parse_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<(Backend, String, bool, String, String, String), String>> {
        let db = crate::writes::open(&c)?;
        let row: (i64, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>) =
            db.query_row("SELECT world_id, model, think, transcript, extra_instructions, use_rag, rag_entity_limit, rag_notes_limit, game_session_id FROM audio_jobs WHERE id = ?1",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?))).ok()?;
        let (wid, model, think, text, extra, use_rag, rag_e, rag_n, gsid) = row;
        let text = text.unwrap_or_default();
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
            crate::retrieval::build_rag_context_pcs(&db, wid, &text, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
        } else { String::new() };
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let Some(b) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { b.model.clone() } else { model };
        Some(Ok((b, model, think.map_or(true, |t| t != 0), text, extra.unwrap_or_default(), lore)))
    }).await.ok().flatten();
    let write = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } }).join().ok()
    };
    let end = |status: &str, field: (&'static str, String)| vec![("status", Sql::Text(status.into())), (field.0, Sql::Text(field.1)), ("chunk_current", Sql::Null),
        ("chunk_total", Sql::Null), ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))];
    let (b, model, think, text, extra, lore) = match prep {
        None => return,
        Some(Err(e)) => { write(end("error", ("error", e))); return; }
        Some(Ok(p)) => p,
    };
    let progress = |cur: usize, total: usize| { write(vec![("chunk_current", Sql::Integer(cur as i64)), ("chunk_total", Sql::Integer(total as i64))]); };
    match parse_facts(&b, &text, &model, think, &lore, &extra, progress).await {
        Ok(facts) => { write(end("done", ("result_json", nd_render::py_dumps(&Value::Array(facts))))); }
        Err(e) => { write(end("error", ("error", e))); }
    }
}


// ── a transcript's recap (summarize_transcript), and the live-transcript recap job (audio_jobs purpose="session_recap") ──

/// The generation options summarize_transcript sends with every part (`expanded_thinking_options()` or the Thinking widening, capped)
fn transcript_options(b: &Backend, think: bool, expanded: bool) -> Map<String, Value> {
    let mut opts = Map::new();
    if expanded {
        let configured = b.options.get("num_predict").and_then(|v| v.as_i64()).unwrap_or(0).max(0);
        let headroom = env_i64("THINKING_HEADROOM_TOKENS", 4096).max(0);
        opts.insert("num_predict".into(), json!(configured + env_i64("THINKING_EXPANDED_HEADROOM_TOKENS", 12288).max(headroom)));
        return opts;
    }
    opts.extend(b.thinking_predict_if(think));
    if !opts.contains_key("num_predict") {
        let configured = b.options.get("num_predict").and_then(|v| v.as_f64());
        if !configured.is_some_and(|c| c != 0.0 && c >= 0.0) {
            opts.insert("num_predict".into(), json!(RECAP_NUM_PREDICT_DEFAULT));
        }
    }
    opts
}

/// The length settings of a session recap (AudioJob.min_tokens / max_tokens / condense_strictness): none set = the prompt exactly as it always was
#[derive(Clone, Default)]
struct RecapLength {
    min: Option<i64>,
    max: Option<i64>,
    strictness: String,
}

impl RecapLength {
    fn none() -> Self {
        RecapLength { min: None, max: None, strictness: "guideline".into() }
    }
    /// `strictness if strictness in (...) else "guideline"` (a NULL column reads as guideline)
    fn from_row(min: Option<i64>, max: Option<i64>, strictness: Option<String>) -> Self {
        let st = strictness.filter(|t| matches!(t.as_str(), "guideline" | "firm" | "strict")).unwrap_or_else(|| "guideline".into());
        RecapLength { min, max, strictness: st }
    }
}

/// `summarize_transcript`: one call for a transcript that fits, else a summary per part (checkpointed after each), joined in order
async fn summarize_transcript(b: &Backend, transcript: &str, model: &str, extra: &str, think: bool, lore: &str, expanded: bool, len: &RecapLength,
                              resume: Option<&Value>, progress: &(dyn Fn(usize, usize) + Sync), checkpoint: &(dyn Fn(Value) + Sync)) -> String {
    let transcript = crate::edits::py_strip_pub(transcript);
    if transcript.is_empty() {
        return String::new();
    }
    let with_instr = |base: String| if extra.is_empty() { base } else { format!("{base}\n\nAdditional instructions from the GM (follow these too): {extra}") };
    // _strictness_base_system: a firm / strict run tells the model the extra instructions are binding
    let binding = |mut base: String| {
        if (len.strictness == "firm" || len.strictness == "strict") && !crate::edits::py_strip_pub(extra).is_empty() {
            base.push_str(&recap_text("_STRICT_COMPLIANCE_NOTE"));
        }
        base
    };
    // the min / max tokens aimed at the whole recap: each part gets its share (total / parts)
    let share = |n: Option<i64>, parts: usize| n.filter(|n| *n != 0).map(|n| ((n + parts as i64 - 1) / parts as i64).max(1));
    let length_note = |parts: usize| length_addendum(share(len.min, parts), share(len.max, parts), &len.strictness, chars_per_token(&transcript), if parts == 1 { "session recap" } else { "part of a session recap" }, "transcript");
    let part_system = with_world_context(&with_instr(binding(recap_text("_SUMMARIZE_TRANSCRIPT_PART_SYSTEM"))), lore);
    // _transcript_chunk_char_budget
    let ctx = max_auto_ctx().min(b.context_tokens);
    let reserved = 1200 + (part_system.chars().count() as i64) / chars_per_token(&part_system) + if think { env_i64("THINKING_HEADROOM_TOKENS", 4096).max(0) } else { 0 };
    let chunk_chars = ((ctx - reserved).max(500) * chars_per_token(&transcript)) as usize;
    let opts = transcript_options(b, think, expanded);
    // with Thinking off, max_tokens is also the model's hard output cap (with it on, the thinking widening stays in charge of the budget)
    let capped = |parts: usize| {
        let mut o = opts.clone();
        if let Some(m) = share(len.max, parts).filter(|_| !think && !expanded) {
            o.insert("num_predict".into(), json!(m));
        }
        o
    };
    let chunks = split_chunks(&transcript, chunk_chars);
    if chunks.len() <= 1 {
        let system = format!("{}{}", with_world_context(&with_instr(binding(recap_text("_SUMMARIZE_TRANSCRIPT_SYSTEM"))), lore), length_note(1));
        return generate_chat(b, model, &system, &[json!({"role": "user", "content": transcript})], think, &capped(1)).await;
    }
    let part_system = format!("{part_system}{}", length_note(chunks.len()));
    let opts = capped(chunks.len());
    let (mut start, mut parts) = (0usize, vec![]);
    if let Some(r) = resume {
        if r.get("phase").and_then(|v| v.as_str()) == Some("summarize") && r.get("chunk_total").and_then(|v| v.as_u64()) == Some(chunks.len() as u64)
            && r.get("chunk_chars").and_then(|v| v.as_u64()) == Some(chunk_chars as u64) {
            start = r.get("parts_done").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            parts.push(r.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string());
        }
    }
    for i in start..chunks.len() {
        progress(i + 1, chunks.len());
        let part = generate_chat(b, model, &part_system, &[json!({"role": "user", "content": chunks[i]})], think, &opts).await;
        if part.starts_with("[AI ") || part.starts_with("[empty response") {
            return part;
        }
        let part = crate::edits::py_strip_pub(&part);
        if part.is_empty() {
            return format!("[empty response from part {} of {} — the model returned no usable text for this part]", i + 1, chunks.len());
        }
        parts.push(part);
        checkpoint(json!({"phase": "summarize", "parts_done": i + 1, "chunk_total": chunks.len(), "chunk_chars": chunk_chars, "text": parts.join("\n\n")}));
    }
    parts.join("\n\n")
}

fn text_recap_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let sid: i64 = uri.path().strip_prefix("/api/sessions/")?.strip_suffix("/ai/summarize-live-transcript-job")?.parse().ok()?;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let (wid, transcript): (i64, Option<String>) = db.query_row("SELECT world_id, live_transcript FROM game_sessions WHERE id = ?1", [sid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    // the section check reads the session's own world: answered here only when that is the active one
    if p.user_id <= 0 || w.get("id")?.as_i64()? != wid || crate::pages::edit_level(&p, w, "sessions") != Some(true) {
        return None;
    }
    let transcript = transcript.unwrap_or_default();
    if crate::edits::py_strip_pub(&transcript).is_empty() {
        return None;
    }
    let b = if body.is_empty() { Map::new() } else { match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None } };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
    let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
    if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) {
        return None;
    }
    let (model, extra) = (text("model")?, text("extra_instructions")?);
    let think = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    backend(&db)?;
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_recap".into())), ("filename", Sql::Text("Live Transcript".into())),
        ("status", Sql::Text("pending".into())), ("game_session_id", Sql::Integer(sid)), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }), ("think", Sql::Integer(think as i64)),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("use_rag", Sql::Integer(use_rag as i64)),
        ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)), ("transcript", Sql::Text(transcript)),
        ("audio_path", Sql::Text(String::new())), ("delete_after", Sql::Integer(0))])
}

/// `POST /api/sessions/<id>/ai/summarize-live-transcript-job`: {job_id}, the job run here
pub async fn text_recap_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || text_recap_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_text_recap_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

fn start_text_recap_job(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_text_recap_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_run_job` for purpose="session_recap" with the transcript already on the row: lore, summarize_transcript under the Thinking ladder
/// (resuming from the row's checkpoint), the pending facts drafted from the transcript, the done / error row
async fn run_text_recap_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    text_recap_body(id).await;
}

/// The recap half of a session_recap job (the transcript already on the row), run inside the AI slot
pub(crate) async fn text_recap_body(id: i64) {
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    struct Job { b: Backend, model: String, think: bool, text: String, instructions: String, lore: String, resume: Option<Value>, len: RecapLength }
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<Result<Job, String>> {
        let db = crate::writes::open(&c)?;
        let row: (i64, Option<String>, Option<i64>, Option<String>, Option<String>, Option<i64>, Option<i64>, Option<i64>, Option<i64>, Option<String>, RecapLength) =
            db.query_row("SELECT world_id, model, think, transcript, extra_instructions, use_rag, rag_entity_limit, rag_notes_limit, game_session_id, checkpoint_json, min_tokens, max_tokens, condense_strictness FROM audio_jobs WHERE id = ?1",
                [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?,
                    RecapLength::from_row(r.get(10)?, r.get(11)?, r.get(12)?)))).ok()?;
        let (wid, model, think, text, extra, use_rag, rag_e, rag_n, gsid, checkpoint, len) = row;
        let text = text.unwrap_or_default();
        let resume = checkpoint.filter(|c| !c.is_empty()).and_then(|c| serde_json::from_str::<Value>(&c).ok()).filter(|c| c.get("phase").and_then(|p| p.as_str()) == Some("summarize"));
        let lore = if use_rag.unwrap_or(0) != 0 && wid != 0 {
            let (pins, pc_pins) = gsid.map(|g| crate::retrieval::session_picks(&db, g)).unwrap_or_default();
            crate::retrieval::build_rag_context_pcs(&db, wid, &text, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &pins, &pc_pins).unwrap_or_default()
        } else { String::new() };
        crate::orm::update(&db, "audio_jobs", id, &[("status", Sql::Text("summarizing".into()))]);
        let world_instr: Option<String> = db.query_row("SELECT recap_instructions FROM worlds WHERE id = ?1", [wid], |r| r.get(0)).ok().flatten();
        let instructions = [crate::edits::py_strip_pub(&world_instr.unwrap_or_default()), crate::edits::py_strip_pub(&extra.unwrap_or_default())]
            .into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n");
        let Some(b) = backend(&db) else { return Some(Err("AI unavailable: no Unsloth Studio backend is configured".into())) };
        let model = model.filter(|m| !m.is_empty()).or_else(|| surface_default(&c, "recap")).unwrap_or_default();
        let model = if model.is_empty() { b.model.clone() } else { model };
        Some(Ok(Job { b, model, think: think.map_or(true, |t| t != 0), text, instructions, lore, resume, len }))
    }).await.ok().flatten();
    let write = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } }).join().ok();
    };
    let j = match prep {
        None => return,
        Some(Err(e)) => {
            write(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
                ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))]);
            return;
        }
        Some(Ok(j)) => j,
    };
    let starved = |t: &str| t.starts_with("[empty response") && t.contains("hidden \"thinking\"");
    let plans: Vec<(bool, bool)> = if j.think { vec![(true, false), (true, true), (false, true)] } else { vec![(false, false), (false, true)] };
    let latest: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(j.resume.clone());
    let progress = |cur: usize, total: usize| write(vec![("chunk_current", Sql::Integer(cur as i64)), ("chunk_total", Sql::Integer(total as i64))]);
    let checkpoint = |state: Value| {
        if let Ok(mut l) = latest.lock() { *l = Some(state.clone()); }
        write(vec![("checkpoint_json", Sql::Text(nd_render::py_dumps(&state)))]);
    };
    let mut recap = String::new();
    for (i, (t, x)) in plans.iter().enumerate() {
        let resume = if *t == j.think { latest.lock().ok().and_then(|l| l.clone()) } else { None };
        recap = summarize_transcript(&j.b, &j.text, &j.model, &j.instructions, *t, &j.lore, *x, &j.len, resume.as_ref(), &progress, &checkpoint).await;
        if !starved(&recap) || i == plans.len() - 1 {
            break;
        }
        let (nt, nx) = plans[i + 1];
        if nt != *t {
            write(vec![("think", Sql::Integer(0)), ("think_fallback", Sql::Integer(1)), ("expanded_thinking", Sql::Integer(nx as i64))]);
        } else {
            write(vec![("expanded_thinking", Sql::Integer(nx as i64))]);
        }
    }
    let now = Sql::Text(crate::orm::now_stamp());
    if recap.starts_with("[AI ") || recap.starts_with("[empty response") {
        write(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(recap)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
            ("finished_at", now), ("checkpoint_json", Sql::Text(String::new()))]);
        return;
    }
    // _auto_extract_pending_facts: "[]" on any failure
    let pending = match parse_facts(&j.b, &j.text, &j.model, false, "", "", |_, _| {}).await {
        Ok(f) => nd_render::py_dumps(&Value::Array(f)),
        Err(_) => "[]".into(),
    };
    let (rejected, via_token) = thinking_rejected(&j.model);
    let mut f = vec![("status", Sql::Text("done".into())), ("recap", Sql::Text(recap)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null),
        ("finished_at", now), ("checkpoint_json", Sql::Text(String::new())), ("pending_facts_json", Sql::Text(pending))];
    if j.think && rejected {
        f.push(("think_rejected", Sql::Integer(1)));
        if via_token { f.push(("think_token_fallback", Sql::Integer(1))) } else { f.push(("think", Sql::Integer(0))) }
    }
    write(f);
}

// ── session recordings: the audio recap job (POST /api/sessions/ai/audio-jobs/from-clip and /complete; audio_jobs purpose="session_recap") ──

/// `request.form()` for a form without files (urlencoded or multipart)
pub(crate) fn small_form(headers: &HeaderMap, body: &[u8]) -> Option<crate::form::Form> {
    match crate::form::content_type(headers).as_str() {
        "multipart/form-data" => {
            let (f, files) = crate::form::parse_multipart(headers, body)?;
            files.is_empty().then_some(f)
        }
        "application/x-www-form-urlencoded" => crate::form::Form::parse(body),
        "" if body.is_empty() => Some(crate::form::Form(vec![])),
        _ => None,
    }
}

/// A `bool = Form(default)` field as Pydantic reads it (None: a 422, Python's)
pub(crate) fn form_bool(f: &crate::form::Form, k: &str, default: bool) -> Option<bool> {
    match f.get(k) {
        None => Some(default),
        Some(v) => match v.trim().to_lowercase().as_str() {
            "1" | "true" | "t" | "on" | "yes" | "y" => Some(true),
            "0" | "false" | "f" | "off" | "no" | "n" => Some(false),
            _ => None,
        },
    }
}

/// The recap options every audio-job form carries: (session id, model, instructions, think, use_rag, entity limit, notes limit)
fn audio_job_fields(f: &crate::form::Form, gm: bool) -> Option<(Option<i64>, String, String, bool, bool, Option<i64>, Option<i64>)> {
    let digits = |k: &str| { let t = f.get(k).unwrap_or("").trim(); (!t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse::<i64>().ok()).flatten() };
    Some((digits("game_session_id"), f.get("model").unwrap_or("").trim().to_string(), crate::edits::py_strip_pub(f.get("extra_instructions").unwrap_or("")),
        form_bool(f, "think", true)?, form_bool(f, "use_rag", false)? && gm, digits("rag_entity_limit"), digits("rag_notes_limit")))
}

const SESSION_AUDIO_EXTS: &[&str] = &[".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];

fn audio_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let w = p.world.as_ref()?;
    let wid = w.get("id")?.as_i64()?;
    if p.user_id <= 0 || crate::pages::edit_level(&p, w, "sessions") != Some(true) {
        return None;
    }
    let f = small_form(headers, body)?;
    let (gs_id, model, extra, think, use_rag, rag_e, rag_n) = audio_job_fields(&f, p.is_gm)?;
    let review = form_bool(&f, "review_before_summary", false)?;
    backend(&db)?;
    let uploads = cfg.db_path.parent()?.join("uploads");
    let (filename, path, delete_after) = if uri.path().ends_with("/from-clip") {
        let clip_id = crate::form::py_int(f.get("clip_id")?)?;
        let (name, url): (Option<String>, Option<String>) = db.query_row("SELECT name, file_url FROM audio_clips WHERE id = ?1 AND world_id = ?2", [clip_id, wid],
            |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
        // _audio_clip_disk_path: a file under uploads/ (else Python's 404)
        let rel = url.as_deref()?.strip_prefix("/uploads/")?;
        let root = uploads.canonicalize().ok()?;
        let path = root.join(rel).canonicalize().ok().filter(|p| p.starts_with(&root) && p.is_file())?;
        let fname = path.file_name()?.to_string_lossy().to_string();
        (name.filter(|n| !n.is_empty()).unwrap_or(fname), path, false)
    } else {
        // /complete: the parts /chunk saved, reassembled into the jobs folder
        let (upload_id, filename, total) = (f.get("upload_id")?, f.get("filename")?.to_string(), crate::form::py_int(f.get("total_chunks")?)?);
        let ext = std::path::Path::new(&filename).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
        if !SESSION_AUDIO_EXTS.contains(&ext.as_str()) || upload_id.is_empty() || !upload_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            || upload_id.len() > 64 || !(1..=2001).contains(&total) {
            return None;
        }
        let dir = uploads.join("session_audio").join("_chunks").join(upload_id);
        let parts: Vec<std::path::PathBuf> = (0..total).map(|i| dir.join(format!("{i:06}.part"))).collect();
        let mut size = 0u64;
        for part in &parts {
            size += std::fs::metadata(part).ok().filter(|m| m.is_file())?.len();
        }
        let cap = std::env::var("MAX_SESSION_AUDIO_BYTES").ok().or_else(|| std::env::var("MAX_AUDIO_UPLOAD_BYTES").ok()).and_then(|v| v.parse::<u64>().ok()).unwrap_or(3 * 1024 * 1024 * 1024);
        if size > cap {
            return None;
        }
        let jobs = uploads.join("session_audio").join("_jobs");
        std::fs::create_dir_all(&jobs).ok()?;
        let dest = jobs.join(format!("{:032x}{ext}", rand::random::<u128>()));
        let mut out = std::fs::File::create(&dest).ok()?;
        for part in &parts {
            if std::io::copy(&mut std::fs::File::open(part).ok()?, &mut out).is_err() {
                let _ = std::fs::remove_file(&dest);
                return None;
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        (filename, dest, true)
    };
    use rusqlite::types::Value as Sql;
    let opt_int = |v: Option<i64>| v.map_or(Sql::Null, Sql::Integer);
    crate::orm::insert(&db, "audio_jobs", &[("world_id", Sql::Integer(wid)), ("purpose", Sql::Text("session_recap".into())), ("filename", Sql::Text(filename)),
        ("game_session_id", opt_int(gs_id)), ("created_by_user_id", Sql::Integer(p.user_id)), ("attachment_url", Sql::Text(String::new())),
        ("status", Sql::Text("pending".into())), ("model", if model.is_empty() { Sql::Null } else { Sql::Text(model) }),
        ("extra_instructions", if extra.is_empty() { Sql::Null } else { Sql::Text(extra) }), ("think", Sql::Integer(think as i64)),
        ("use_rag", Sql::Integer(use_rag as i64)), ("rag_entity_limit", opt_int(rag_e)), ("rag_notes_limit", opt_int(rag_n)),
        ("review_before_summary", Sql::Integer(review as i64)),
        ("audio_path", Sql::Text(path.to_string_lossy().to_string())), ("delete_after", Sql::Integer(delete_after as i64))])
}

/// `POST /api/sessions/ai/audio-jobs/from-clip` and `/complete`: {job_id}, the recording transcribed and recapped here
pub async fn audio_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || audio_job_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_audio_job_pub(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

pub(crate) fn start_audio_job_pub(id: i64) {
    crate::jobs::spawn("audio_jobs", id, async move {
        run_audio_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// `_run_job` for a session_recap with a recording: the transcribe phase (checkpointed, resumed), then the recap; the recording deleted
/// afterwards when the row says so
async fn run_audio_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("audio job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let row = tokio::task::spawn_blocking(move || -> Option<_> {
        let db = crate::writes::open(&c)?;
        db.query_row("SELECT audio_path, delete_after, transcript, checkpoint_json, purpose, review_before_summary FROM audio_jobs WHERE id = ?1", [id],
            |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?))).ok()
    }).await.ok().flatten();
    let Some((audio, delete_after, transcript, checkpoint, purpose, review)) = row else { return };
    // "choose the model and summary settings after transcribing": stop at "transcribed" once the speech-to-text is done
    let review_first = review.unwrap_or(0) != 0 && purpose.as_deref() == Some("session_recap");
    let audio = audio.filter(|a| !a.is_empty()).map(std::path::PathBuf::from);
    let checkpoint = checkpoint.filter(|c| !c.is_empty()).and_then(|c| serde_json::from_str::<Value>(&c).ok());
    let in_transcribe = checkpoint.as_ref().and_then(|c| c.get("phase")).and_then(|p| p.as_str()) == Some("transcribe");
    let write = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "audio_jobs", id, &fields); } }).join().ok();
    };
    let remove_audio = || if delete_after.unwrap_or(0) != 0 { if let Some(a) = &audio { let _ = std::fs::remove_file(a); } };
    if transcript.as_deref().unwrap_or("").is_empty() || in_transcribe {
        write(vec![("status", Sql::Text("transcribing".into())), ("run_started_at", Sql::Text(crate::orm::now_stamp())), ("finished_at", Sql::Null)]);
        let c = cfg.clone();
        let b = tokio::task::spawn_blocking(move || crate::writes::open(&c).and_then(|db| backend(&db))).await.ok().flatten();
        let Some(b) = b else {
            write(vec![("status", Sql::Text("error".into())), ("error", Sql::Text("STT backend is set to Unsloth but no UNSLOTH_API_KEY is configured (Settings → System).".into())),
                ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new()))]);
            remove_audio();
            return;
        };
        let model = crate::stt::stt_model(&cfg);
        let path = audio.clone().unwrap_or_default();
        let progress = |cur: usize, total: usize| write(vec![("chunk_current", Sql::Integer(cur as i64)), ("chunk_total", Sql::Integer(total as i64))]);
        let save = |state: Value| {
            let text = state.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
            write(vec![("checkpoint_json", Sql::Text(nd_render::py_dumps(&state))), ("transcript", Sql::Text(text))]);
        };
        let resume = checkpoint.as_ref().filter(|_| in_transcribe);
        match crate::stt::transcribe(&b, &path, &model, resume, &progress, &save).await {
            Err(e) => {
                let mut f = vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e.message)), ("finished_at", Sql::Text(crate::orm::now_stamp())),
                    ("checkpoint_json", Sql::Text(String::new()))];
                if !e.partial.is_empty() {
                    f.push(("transcript", Sql::Text(e.partial)));
                }
                write(f);
                remove_audio();
                return;
            }
            Ok(t) if t.is_empty() => {
                write(vec![("status", Sql::Text("error".into())), ("finished_at", Sql::Text(crate::orm::now_stamp())), ("checkpoint_json", Sql::Text(String::new())),
                    ("error", Sql::Text("Speech-to-text finished this clip but found no speech in it — check the recording actually captured audio.".into()))]);
                remove_audio();
                return;
            }
            Ok(t) => write(vec![("transcript", Sql::Text(t)), ("chunk_current", Sql::Null), ("chunk_total", Sql::Null), ("checkpoint_json", Sql::Text(String::new()))]),
        }
        if review_first {
            write(vec![("status", Sql::Text("transcribed".into())), ("finished_at", Sql::Text(crate::orm::now_stamp()))]);
            remove_audio();
            return;
        }
    }
    if purpose.as_deref() == Some("attachment") {
        // purpose="attachment" only transcribes: done now, no summarization afterwards
        write(vec![("status", Sql::Text("done".into())), ("finished_at", Sql::Text(crate::orm::now_stamp()))]);
        remove_audio();
        return;
    }
    text_recap_body(id).await;
    remove_audio();
}

// ── image generation jobs on Unsloth Studio (POST /api/ai/imagegen/jobs, app/image_jobs.py; SwarmUI / ComfyUI stay Python's) ──

/// ImagegenBody's fields in `_imagegen_params`' order: (name, kind, default) - kind s(tring) i(nt) f(loat) b(ool)
const IMAGEGEN_FIELDS: &[(&str, char, &str)] = &[
    ("prompt", 's', ""), ("negative", 's', ""), ("model", 's', ""), ("width", 'i', "512"), ("height", 'i', "512"), ("steps", 'i', "20"), ("cfg", 'f', "7.0"),
    ("seed", 'i', "-1"), ("uploads_dir", 'u', ""), ("sampler", 's', "euler"), ("scheduler", 's', "normal"), ("batch_size", 'i', "1"), ("loras", 's', ""),
    ("lora_weights", 's', ""), ("vae", 's', ""), ("clip_skip", 'i', "-1"), ("init_image", 's', ""), ("init_strength", 'f', "0.6"), ("upscale_model", 's', ""),
    ("upscale_factor", 'f', "1.0"), ("controlnet_image", 's', ""), ("controlnet_strength", 'f', "0.8"), ("controlnet_preprocessor", 's', ""),
    ("controlnet_model", 's', ""), ("hiresfix", 'b', "false"), ("hireswidth", 'i', "0"), ("hiresheight", 'i', "0"), ("hiresdenoisestrength", 'f', "0.5"),
    ("hiressteps", 'i', "0"), ("refiner_model", 's', ""), ("refiner_control", 'f', "0.8"), ("seamless_x", 'b', "false"), ("seamless_y", 'b', "false"),
    ("variation_seed", 'i', "-1"), ("variation_strength", 'f', "0.0"), ("freeu_enabled", 'b', "false"), ("freeu_b1", 'f', "1.3"), ("freeu_b2", 'f', "1.4"),
    ("freeu_s1", 'f', "0.9"), ("freeu_s2", 'f', "0.2"), ("dynthresh_enabled", 'b', "false"), ("dynthresh_mimic_scale", 'f', "7.0"),
    ("dynthresh_percentile", 'f', "0.999"), ("cfg_rescale", 'f', "0.0"), ("ipadapter_image", 's', ""), ("ipadapter_strength", 'f', "0.6"), ("ipadapter_model", 's', ""),
    // the Images workflows of Unsloth Studio (mode: create / edit / transform / inpaint / extend / upscale / reference; "" = by what is given)
    ("mode", 's', ""), ("mask_image", 's', ""), ("reference_images", 's', ""), ("mask_blur", 'i', "0"), ("inpaint_only_masked", 'b', "false"),
    ("inpaint_padding", 'i', "32"), ("detailer_targets", 's', ""), ("detailer_denoise", 'f', "0.5"), ("enhance_prompt", 's', ""), ("extend_top", 'i', "0"), ("extend_right", 'i', "0"), ("extend_bottom", 'i', "0"), ("extend_left", 'i', "0"),
];

/// `UNSLOTH_IMAGE_MODEL`: set (with a Studio key) = image generation runs on Studio (`_get_type() == "unsloth"`)
fn unsloth_image_model() -> String {
    env("UNSLOTH_IMAGE_MODEL")
}

/// `_imagegen_params(body, uploads)`: every imagegen_generate argument in order (None: a body Pydantic would reject or coerce)
fn imagegen_params(cfg: &Config, body: &[u8]) -> Option<Map<String, Value>> {
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let mut out = Map::new();
    for (k, kind, d) in IMAGEGEN_FIELDS {
        let v = b.get(*k);
        let val = match (kind, v) {
            ('u', _) => json!(cfg.db_path.parent()?.join("uploads").to_string_lossy()),
            ('s', None) => json!(d),
            ('s', Some(Value::String(s))) => json!(s),
            ('i', None) => json!(d.parse::<i64>().ok()?),
            ('i', Some(Value::Number(n))) if n.is_i64() => json!(n.as_i64()?),
            ('f', None) => json!(d.parse::<f64>().ok()?),
            ('f', Some(Value::Number(n))) => json!(n.as_f64()?),
            ('b', None) => json!(*d == "true"),
            ('b', Some(Value::Bool(t))) => json!(t),
            _ => return None,
        };
        out.insert(k.to_string(), val);
    }
    if out["model"].as_str() == Some("") {
        out.insert("model".into(), json!(surface_default(cfg, "image")?));
    }
    Some(out)
}

fn imagegen_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if !p.is_gm || unsloth_image_model().is_empty() {
        return None;
    }
    let wid = p.world.as_ref()?.get("id")?.as_i64()?;
    backend(&db)?;
    let params = imagegen_params(cfg, body)?;
    use rusqlite::types::Value as Sql;
    crate::orm::insert(&db, "image_jobs", &[("world_id", Sql::Integer(wid)), ("prompt", Sql::Text(params["prompt"].as_str()?.to_string())),
        ("params_json", Sql::Text(nd_render::py_dumps(&Value::Object(params)))), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("status", Sql::Text("pending".into()))])
}

/// app/imagegen_templates.py `suggest_template` over the exported TEMPLATES table: the first entry
/// whose `match` keyword is in the (lowercased) model name and none of whose `exclude` keywords is.
pub(crate) fn suggest_template(model: &str) -> Option<Value> {
    let name = model.to_lowercase();
    let templates = nd_render::app::data()["imagegen_templates"].as_array()?;
    templates.iter().find(|t| {
        let hit = |k: &str| name.contains(&k.to_lowercase());
        !(t.get("exclude").and_then(|v| v.as_array()).map_or(false, |a| a.iter().any(|x| x.as_str().is_some_and(hit))))
            && t.get("match").and_then(|v| v.as_array()).map_or(false, |a| a.iter().any(|x| x.as_str().is_some_and(hit)))
    }).cloned()
}

/// `POST /api/ai/imagegen/player/generate` (app/routers/ai.py `api_imagegen_player_generate`): the
/// player-facing image job — the world's opt-in flag, the 20 s LLM cooldown (per-process state, so a
/// 429 keeps Python's until the switch), the prompt / negative caps, the per-player and per-world job
/// caps, the fixed portrait params and the template suggestion, then the same image_jobs row.
pub async fn imagegen_player_generate(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let plan = tokio::task::spawn_blocking(move || imagegen_player_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    match plan {
        Ok(id) => {
            start_image_job(id);
            crate::edits::json_response(&json!({"job_id": id}))
        }
        Err(resp) => Some(resp),
    }
}

fn imagegen_player_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Result<i64, Response<Body>>> {
    use crate::ai_more::detail;
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    let world = p.world.clone()?;
    let wid = world.get("id")?.as_i64()?;
    if !p.is_gm && !crate::edits::py_truthy_pub(world.get("players_can_use_image_gen")) {
        return Some(Err(detail(axum::http::StatusCode::FORBIDDEN, "Forbidden")));
    }
    let Some(Value::Object(b)) = serde_json::from_slice::<Value>(body).ok() else {
        return Some(Err(detail(axum::http::StatusCode::UNPROCESSABLE_ENTITY, "body must be JSON")));
    };
    // PlayerImagegenBody: prompt: str (required), negative: str = ""
    let prompt = match b.get("prompt") {
        Some(Value::String(t)) => t.clone(),
        _ => return Some(Err(detail(axum::http::StatusCode::UNPROCESSABLE_ENTITY, "body must be JSON"))),
    };
    let negative = match b.get("negative") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(t)) => t.clone(),
        _ => return Some(Err(detail(axum::http::StatusCode::UNPROCESSABLE_ENTITY, "body must be JSON"))),
    };
    // deps.check_llm_cooldown: per-process monotonic state. This route answers here now, so the
    // gateway's own map IS the state (Python's map never sees these calls)
    if !p.is_gm {
        static COOLDOWNS: std::sync::Mutex<Option<std::collections::HashMap<i64, std::time::Instant>>> = std::sync::Mutex::new(None);
        let mut map = COOLDOWNS.lock().ok()?;
        let map = map.get_or_insert_with(std::collections::HashMap::new);
        let now = std::time::Instant::now();
        let blocked = map.get(&p.user_id).is_some_and(|t| now.duration_since(*t).as_secs_f64() < 20.0);
        map.insert(p.user_id, now);
        if blocked {
            return Some(Err(detail(axum::http::StatusCode::TOO_MANY_REQUESTS, "Please wait a few seconds before asking again.")));
        }
    }
    let prompt: String = crate::edits::py_strip_pub(&prompt).chars().take(800).collect();
    if prompt.is_empty() {
        return Some(Err(detail(axum::http::StatusCode::BAD_REQUEST, "Prompt is required")));
    }
    let negative: String = crate::edits::py_strip_pub(&negative).chars().take(400).collect();
    let owner = p.user_id;
    let player_jobs: i64 = db.query_row("SELECT count(*) FROM image_jobs WHERE world_id = ?1 AND created_by_user_id IS ?2", rusqlite::params![wid, i64::try_from(owner).ok()], |r| r.get(0)).ok()?;
    if player_jobs >= 30 {
        return Some(Err(detail(axum::http::StatusCode::BAD_REQUEST, "You already have the maximum of 30 generated images — delete an old one first.")));
    }
    let world_jobs: i64 = db.query_row("SELECT count(*) FROM image_jobs WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if world_jobs >= 300 {
        return Some(Err(detail(axum::http::StatusCode::BAD_REQUEST, "This world already has the maximum of 300 generated images.")));
    }
    // the fixed portrait params, then _imagegen_params' own field walk (its model default resolved to
    // the surface default), then the suggested template's settings
    let mut body_fixed = serde_json::Map::new();
    body_fixed.insert("prompt".into(), json!(prompt));
    body_fixed.insert("negative".into(), json!(negative));
    for (k, v) in [("width", json!(512)), ("height", json!(768)), ("steps", json!(30)), ("cfg", json!(7.0)), ("seed", json!(-1)),
                   ("sampler", json!("euler")), ("scheduler", json!("normal")), ("batch_size", json!(1))] {
        body_fixed.insert(k.into(), v);
    }
    let mut params = imagegen_params(cfg, &nd_render::py_dumps(&Value::Object(body_fixed)).as_bytes())?;
    if params["model"].as_str().is_none() {
        return None;
    }
    if let Some(t) = suggest_template(params["model"].as_str()?) {
        for k in ["steps", "cfg", "sampler", "scheduler"] {
            if let Some(v) = t.get(k) {
                params.insert(k.into(), v.clone());
            }
        }
    }
    use rusqlite::types::Value as Sql;
    let id = crate::orm::insert(&db, "image_jobs", &[("world_id", Sql::Integer(wid)), ("prompt", Sql::Text(prompt)),
        ("params_json", Sql::Text(nd_render::py_dumps(&Value::Object(params)))), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("status", Sql::Text("pending".into()))])?;
    Some(Ok(id))
}

/// `POST /api/ai/imagegen/jobs` on Studio: {job_id}, the job run here
pub async fn imagegen_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let id = tokio::task::spawn_blocking(move || imagegen_job_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_image_job(id);
    crate::edits::json_response(&json!({"job_id": id}))
}

pub(crate) fn start_image_job(id: i64) {
    crate::jobs::spawn("image_jobs", id, async move {
        run_image_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// A Studio API call (`unsloth_extras._request`): Ok(json), Err(Some((status, message))) for an error, Err(None) for a missing route
/// How long one Studio call may take before the job gives up on it. A picture is the long one (UNSLOTH_IMAGE_TIMEOUT_SECONDS, 20 minutes); the rest are quick
/// reads and loads that are polled. Without a limit a stalled Studio holds the AI slot for ever and every later job waits behind it as "Queued".
fn studio_timeout(path: &str) -> Duration {
    let secs = if path.ends_with("/images/generate") {
        env("UNSLOTH_IMAGE_TIMEOUT_SECONDS").parse::<f64>().ok().filter(|s| *s > 0.0).unwrap_or(1200.0)
    } else {
        300.0
    };
    Duration::from_secs_f64(secs)
}

/// GET on Studio with its usual error handling, for callers outside this file
pub(crate) async fn studio_get(b: &Backend, path: &str) -> Result<Value, ()> {
    studio(b, "GET", path, None).await.map_err(|_| ())
}

async fn studio(b: &Backend, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Option<(u16, String)>> {
    let req = backend_request(b, method, path, body).ok_or(Some((503, "Unsloth Studio unreachable: request".into())))?;
    let limit = studio_timeout(path);
    let call = async {
        let resp = client().request(req).await.map_err(|e| Some((503, format!("Unsloth Studio unreachable: ConnectError: {e}"))))?;
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.map_err(|e| Some((503, format!("Unsloth Studio unreachable: ReadError: {e}"))))?.to_bytes();
        Ok::<_, Option<(u16, String)>>((status, bytes))
    };
    let (status, bytes) = match tokio::time::timeout(limit, call).await {
        Ok(r) => r?,
        Err(_) => return Err(Some((504, format!("Unsloth Studio did not answer {path} within {} s — it may be busy (is another picture or model load running in Studio?) or stuck; try again, or restart Studio", limit.as_secs())))),
    };
    if status == 404 {
        let missing = match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(o)) if !o.is_empty() => {
                let m = crate::stt::studio_message_pub(&bytes, status).trim().to_lowercase();
                let m = m.trim_end_matches('.');
                m == "not found" || m.contains("endpoint not found")
            }
            _ => true,
        };
        if missing {
            return Err(None);
        }
    }
    if status >= 400 {
        return Err(Some((status, crate::stt::studio_message_pub(&bytes, status))));
    }
    Ok(serde_json::from_slice::<Value>(&bytes).unwrap_or(json!({})))
}

/// `resolve_gguf_filename(repo)` from Studio's own variant list (the Hugging Face listing fallback is left out: "" then)
async fn gguf_filename(b: &Backend, repo: &str) -> String {
    // the query as httpx writes it: unreserved characters kept, a space as "+"
    const QUERY: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    let q = repo.split(' ').map(|p| percent_encoding::utf8_percent_encode(p, QUERY).to_string()).collect::<Vec<_>>().join("+");
    let info = studio(b, "GET", &format!("/api/hub/gguf-variants?repo_id={q}"), None).await.unwrap_or(json!({}));
    let file = |e: &Value| -> String {
        match e {
            Value::String(s) if s.to_lowercase().ends_with(".gguf") => s.clone(),
            Value::Object(o) => ["filename", "file", "gguf_filename", "path", "name"].iter().find_map(|k| o.get(*k).and_then(|v| v.as_str()).filter(|v| v.to_lowercase().ends_with(".gguf")).map(str::to_string)).unwrap_or_default(),
            _ => String::new(),
        }
    };
    let quant = |e: &Value| -> String {
        match e {
            Value::String(s) if !s.to_lowercase().ends_with(".gguf") => s.clone(),
            Value::Object(o) => ["quant", "variant", "label", "id", "name"].iter().find_map(|k| o.get(*k).and_then(|v| v.as_str()).filter(|v| !v.is_empty() && !v.to_lowercase().ends_with(".gguf")).map(str::to_string)).unwrap_or_default(),
            _ => String::new(),
        }
    };
    let default = info.get("default_variant").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let entries = info.get("variants").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let cands: Vec<(String, String, bool)> = entries.iter().map(|e| (file(e), quant(e), e.get("downloaded").is_some_and(|d| crate::edits::py_truthy_pub(Some(d))))).collect();
    let on_disk: Vec<String> = cands.iter().filter(|c| c.2).map(|c| if c.1.is_empty() { c.0.clone() } else { c.1.clone() }).collect();
    let mut prefer = vec![];
    if !default.is_empty() && on_disk.contains(&default) { prefer.push(default.clone()); }
    prefer.extend(on_disk);
    if !default.is_empty() { prefer.push(default); }
    let named: Vec<&(String, String, bool)> = cands.iter().filter(|c| !c.0.is_empty()).collect();
    if named.is_empty() {
        return String::new();
    }
    for label in &prefer {
        for c in &named {
            if label.to_lowercase() == c.1.to_lowercase() || label.to_lowercase() == c.0.to_lowercase() {
                return c.0.clone();
            }
        }
    }
    const PREF: &[&str] = &["Q4_K_M", "Q4_K_S", "Q4_0", "Q5_K_M", "Q5_K_S", "Q6_K", "Q8_0", "BF16", "F16"];
    let rank = |t: &str| { let up = t.to_uppercase(); PREF.iter().position(|q| up.contains(q)).unwrap_or(PREF.len()) };
    named.iter().min_by_key(|c| rank(if c.1.is_empty() { &c.0 } else { &c.1 })).map(|c| c.0.clone()).unwrap_or_default()
}

/// The load-time settings of Studio's DiffusionLoadRequest that nd-world passes on, each checked here (a typo'd value would otherwise reach Studio as a 422
/// with no hint). Absent/empty = left to Studio's own default. Not every model/engine accepts every one: Studio refuses what the loaded engine cannot serve.
pub(crate) fn image_load_opts(src: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let pick = |k: &str, allowed: &[&str], out: &mut Map<String, Value>| -> Result<(), String> {
        match src.get(k) {
            None | Some(Value::Null) => Ok(()),
            Some(Value::String(v)) if v.trim().is_empty() => Ok(()),
            Some(Value::String(v)) if allowed.contains(&v.trim()) => { out.insert(k.into(), json!(v.trim())); Ok(()) }
            Some(_) => Err(format!("{k} must be one of: {}", allowed.join(", "))),
        }
    };
    pick("model_kind", &["gguf", "single_file", "pipeline"], &mut out)?;
    pick("engine", &["auto", "diffusers", "sd_cpp"], &mut out)?;
    pick("memory_mode", &["auto", "fast", "balanced", "low_vram"], &mut out)?;
    pick("speed_mode", &["off", "eager", "default", "max"], &mut out)?;
    pick("transformer_quant", &["auto", "none", "off", "int8", "fp8", "nvfp4", "mxfp8"], &mut out)?;
    pick("attention_backend", &["auto", "native", "sdpa", "cudnn", "flash", "flash2", "flash3", "flash4", "sage", "xformers", "aiter"], &mut out)?;
    let text = |v: &Value| -> Option<String> { v.as_str().map(str::trim).filter(|t| !t.is_empty() && t.len() <= 512 && !t.chars().any(|c| c.is_control())).map(str::to_string) };
    for k in ["base_repo", "vae_file", "family_override"] {
        match src.get(k) {
            None | Some(Value::Null) => {}
            Some(Value::String(v)) if v.trim().is_empty() => {}
            Some(v) => { out.insert(k.into(), json!(text(v).ok_or(format!("{k} must be a short text"))?)); }
        }
    }
    match src.get("text_encoder_file") {
        None | Some(Value::Null) => {}
        Some(Value::String(v)) if v.trim().is_empty() => {}
        Some(Value::Array(a)) if a.is_empty() => {}
        Some(Value::Array(a)) => {
            let files: Option<Vec<String>> = a.iter().map(text).collect();
            out.insert("text_encoder_file".into(), json!(files.filter(|f| f.len() <= 4).ok_or("text_encoder_file must be up to 4 short file names")?));
        }
        Some(v) => { out.insert("text_encoder_file".into(), json!(text(v).ok_or("text_encoder_file must be a short text")?)); }
    }
    match src.get("cpu_offload") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(v)) => { if *v { out.insert("cpu_offload".into(), json!(true)); } }
        Some(_) => return Err("cpu_offload must be true or false".into()),
    }
    if let Some(l) = src.get("loras").filter(|l| !l.is_null()) {
        let list = l.as_array().ok_or("loras must be a list of {id, weight}")?;
        if list.len() > 8 { return Err("Studio bakes at most 8 LoRAs into a load".into()); }
        let mut specs = vec![];
        for e in list {
            let id = e.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|t| !t.is_empty() && t.len() <= 512).ok_or("each LoRA needs an id")?;
            let w = e.get("weight").and_then(|v| v.as_f64()).unwrap_or(1.0).clamp(0.0, 2.0);
            specs.push(json!({"id": id, "weight": w}));
        }
        if !specs.is_empty() { out.insert("loras".into(), json!(specs)); }
    }
    Ok(out)
}

/// `ensure_image_model(repo)`: load it and wait until Studio says it is loaded; Ok(false) when this Studio has no load endpoint
async fn ensure_image_model(b: &Backend, repo: &str) -> Result<bool, String> {
    ensure_image_model_with(b, repo, &Map::new()).await
}

/// the request body for Studio's image load: the GGUF kind is only assumed when none was chosen, the file is looked up unless it is a whole pipeline
pub(crate) async fn image_load_body(b: &Backend, repo: &str, opts: &Map<String, Value>) -> (Value, String) {
    let file = if opts.get("model_kind").and_then(|k| k.as_str()) == Some("pipeline") { String::new() } else { gguf_filename(b, repo).await };
    let mut body = json!({"model_path": repo});
    if !opts.contains_key("model_kind") { body["model_kind"] = json!("gguf"); }
    for (k, v) in opts { body[k] = v.clone(); }
    if !file.is_empty() {
        body["gguf_filename"] = json!(file);
    }
    (body, file)
}

/// the same with load-time settings (see `image_load_opts`)
pub(crate) async fn ensure_image_model_with(b: &Backend, repo: &str, opts: &Map<String, Value>) -> Result<bool, String> {
    let (body, file) = image_load_body(b, repo, opts).await;
    match studio(b, "POST", "/api/inference/images/load", Some(&body)).await {
        Err(None) => return Ok(false),
        Err(Some((_, m))) => {
            let hint = if file.is_empty() && m.to_lowercase().contains("gguf") { " — nd-world could not work out which .gguf file of this repo to load (Studio named none and the repo's file list was unavailable); load it once from the Models tab, which asks for the file" } else { "" };
            return Err(format!("Could not load {repo}: {m}{hint}"));
        }
        Ok(_) => {}
    }
    let limit = env("UNSLOTH_IMAGE_LOAD_TIMEOUT_SECONDS").parse::<f64>().unwrap_or(900.0);
    let deadline = Instant::now() + Duration::from_secs_f64(limit);
    loop {
        match studio(b, "GET", "/api/inference/images/status", None).await {
            Err(e) => return Err(format!("Could not check whether {repo} finished loading: {}", e.map(|e| e.1).unwrap_or_else(|| "/api/inference/images/status".into()))),
            Ok(s) => {
                if crate::edits::py_truthy_pub(s.get("loaded")) {
                    return Ok(true);
                }
                if let Some(e) = s.get("error").filter(|e| crate::edits::py_truthy_pub(Some(e))) {
                    return Err(format!("Could not load {repo}: {}", e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string())));
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("{repo} is still loading after {} s — Studio may still be downloading it; try again in a few minutes", limit as i64));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

/// Save a generated picture under uploads/ai-images with its thumbnail; its url
fn save_ai_image(cfg: &Config, bytes: &[u8]) -> Option<String> {
    let dir = cfg.db_path.parent()?.join("uploads").join("ai-images");
    std::fs::create_dir_all(&dir).ok()?;
    let name = format!("{}.png", uuid_v4());
    let path = dir.join(&name);
    std::fs::write(&path, bytes).ok()?;
    if let Some(db) = crate::writes::open(cfg) {
        let preview: Option<String> = db.query_row("SELECT preview_format FROM app_settings LIMIT 1", [], |r| r.get(0)).ok().flatten();
        let preview = preview.filter(|p| matches!(p.as_str(), "avif" | "webp" | "original")).unwrap_or_else(|| "avif".into());
        let _ = crate::imaging::finish_upload(&path, "none", &preview); // best effort, like make_thumbnail
    }
    Some(format!("/uploads/ai-images/{name}"))
}

fn uuid_v4() -> String {
    let b: [u8; 16] = rand::random();
    let h = |r: std::ops::Range<usize>| b[r].iter().map(|x| format!("{x:02x}")).collect::<String>();
    let (v, var) = (format!("4{}", &h(6..8)[1..]), format!("{:x}{}", 8 | (b[8] >> 6), &h(8..10)[1..]));
    format!("{}-{}-{}-{}-{}", h(0..4), h(4..6), v, var, h(10..16))
}

/// The bytes of a picture the page hands over: a data URL (what the page sends) or one of ours under /uploads.
fn image_input(cfg: &Config, s: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix("data:") {
        return base64::engine::general_purpose::STANDARD.decode(rest.split_once(',')?.1.trim()).ok();
    }
    let rel = s.split_once("/uploads/").map(|x| x.1).unwrap_or(s);
    if rel.contains("..") {
        return None;
    }
    let uploads = cfg.db_path.parent()?.join("uploads");
    let cand = uploads.join(rel).canonicalize().ok()?;
    (cand.starts_with(uploads.canonicalize().ok()?) && cand.is_file()).then(|| std::fs::read(&cand).ok()).flatten()
}

fn png_of(img: &image::DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| format!("could not encode the picture: {e}"))?;
    Ok(out)
}

fn data_url_of(png: &[u8]) -> String {
    use base64::Engine;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}

/// Studio wants sizes in multiples of 16 (and at least 256).
fn round16(n: u32) -> u32 {
    (n.div_ceil(16) * 16).clamp(256, 4096)
}

/// The Extend workflow's input: the picture on a bigger canvas (the new margins filled with a blurred stretch of the picture itself, so the model has colours to
/// continue from) and the mask over the new area (white = paint; the picture's own edge is repainted a little too, so the join blends). The canvas is
/// rounded up to multiples of 16 on the right and bottom. (init PNG, mask PNG, width, height)
fn extended_canvas(src: &image::DynamicImage, top: u32, right: u32, bottom: u32, left: u32) -> Result<(Vec<u8>, Vec<u8>, u32, u32), String> {
    use image::{imageops, GenericImageView};
    let (ow, oh) = src.dimensions();
    let (w0, h0) = (ow + left + right, oh + top + bottom);
    let (w, h) = (round16(w0), round16(h0));
    if w > 4096 || h > 4096 {
        return Err("The extended picture would be more than 4096 px on a side".into());
    }
    let mut canvas = imageops::blur(&src.resize_exact(w, h, imageops::FilterType::Triangle).to_rgba8(), 24.0);
    imageops::overlay(&mut canvas, &src.to_rgba8(), left as i64, top as i64);
    let inset = 12u32.min(ow / 4).min(oh / 4);
    let mut mask = image::GrayImage::from_pixel(w, h, image::Luma([255]));
    for y in (top + inset)..(top + oh).saturating_sub(inset) {
        for x in (left + inset)..(left + ow).saturating_sub(inset) {
            mask.put_pixel(x, y, image::Luma([0]));
        }
    }
    Ok((png_of(&image::DynamicImage::ImageRgba8(canvas))?, png_of(&image::DynamicImage::ImageLuma8(mask))?, w, h))
}

/// The generated picture at a bigger size: the base picture is scaled up to `w` x `h` and sent back through Studio as the init image at `strength` (the
/// Highres fix pass: more detail at the larger size), or only scaled up (`strength` None). PNG bytes.
fn scaled_up(base: &[u8], w: u32, h: u32, sharpen: bool) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(base).map_err(|e| format!("could not read the generated picture: {e}"))?;
    let mut big = img.resize_exact(w, h, image::imageops::FilterType::Lanczos3);
    if sharpen {
        // a plain enlargement is soft: a light unsharp mask gives the edges back
        big = image::DynamicImage::ImageRgba8(image::imageops::unsharpen(&big.to_rgba8(), 1.0, 2));
    }
    let mut out = Vec::new();
    big.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| format!("could not scale the picture: {e}"))?;
    Ok(out)
}

/// One Highres-fix pass on Studio: the upscaled base picture as the init image, generated again at the target size with the Highres denoise strength and steps.
async fn studio_hires_pass(b: &Backend, model: &str, p: &Map<String, Value>, base: &[u8], hw: u32, hh: u32) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let i = |k: &str| p.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let f = |k: &str| p.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let big = scaled_up(base, hw, hh, false)?;
    let steps = if i("hiressteps") > 0 { i("hiressteps") } else if i("steps") > 0 { i("steps") } else { 9 };
    let strength = { let d = f("hiresdenoisestrength"); if d > 0.0 { d.min(1.0) } else { 0.5 } };
    let mut body = json!({"model": model, "prompt": s("prompt"), "width": hw, "height": hh, "steps": steps, "batch_size": 1,
        "init_image": format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(&big)), "strength": strength});
    if !s("negative").is_empty() { body["negative_prompt"] = json!(s("negative")); }
    if f("cfg") > 0.0 { body["guidance"] = json!(f("cfg")); }
    if i("seed") >= 0 { body["seed"] = json!(i("seed")); }
    let v = studio(b, "POST", "/api/inference/images/generate", Some(&body)).await
        .map_err(|e| match e { None => "Unsloth Studio unreachable".to_string(), Some((_, m)) => format!("Unsloth Studio: {m}") })?;
    let rec = v.get("images").and_then(|x| x.as_array()).and_then(|a| a.first()).cloned().ok_or("Studio returned no picture for the Highres pass")?;
    let url = match &rec { Value::String(s) => s.clone(), Value::Object(o) => o.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string(), _ => String::new() };
    if url.is_empty() {
        return Err("Gallery record has no file url".into());
    }
    let path = if url.starts_with("http") { url.splitn(4, '/').nth(3).map(|p| format!("/{p}")).unwrap_or_default() } else { url };
    let req = backend_request(b, "GET", &path, None).ok_or("request")?;
    let resp = client().request(req).await.map_err(|e| format!("Unsloth Studio unreachable: ConnectError: {e}"))?;
    if resp.status().as_u16() >= 400 {
        return Err(format!("Fetching the Highres picture failed: HTTP {}", resp.status().as_u16()));
    }
    Ok(resp.into_body().collect().await.map_err(|e| format!("Unsloth Studio unreachable: ReadError: {e}"))?.to_bytes().to_vec())
}

/// `imagegen_generate` on Studio: the native endpoint (the /v1 one on an older Studio), the chosen model loaded once when none is
async fn imagegen_studio(cfg: &Config, b: &Backend, p: &Map<String, Value>) -> Result<(Vec<String>, Vec<Value>), String> {
    let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let i = |k: &str| p.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let f = |k: &str| p.get(k).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let native_model = { let m = s("model"); if m.is_empty() { unsloth_image_model() } else { m } };
    let mut body = json!({"model": native_model, "prompt": s("prompt"), "width": i("width"), "height": i("height"),
        "steps": if i("steps") > 0 { i("steps") } else { 9 }, "batch_size": i("batch_size").clamp(1, 8)});
    if !s("negative").is_empty() { body["negative_prompt"] = json!(s("negative")); }
    if f("cfg") > 0.0 { body["guidance"] = json!(f("cfg")); }
    if i("seed") >= 0 { body["seed"] = json!(i("seed")); }
    // What the loaded model can take (Studio's status): the page's sampler, noise schedule, CLIP skip, CFG rescale and variation seed are sent only where the model has the
    // control (Studio refuses them otherwise), so the choices on the page are not silently dropped any more
    let status = studio(b, "GET", "/api/inference/images/status", None).await.ok();
    if let Some(stv) = &status {
        let want = s("sampler");
        if !want.is_empty() && want != "default" {
            let found = stv.get("samplers").and_then(|v| v.as_array()).and_then(|a| a.iter().find(|x| x.get("id").and_then(|i| i.as_str()) == Some(want.as_str())));
            if let Some(smp) = found {
                body["sampler"] = json!(want);
                let sch = s("scheduler");
                if sch != "automatic" && smp.get("schedule_types").and_then(|v| v.as_array()).is_some_and(|a| a.iter().any(|t| t.as_str() == Some(sch.as_str()))) {
                    body["schedule_type"] = json!(sch);
                }
            }
        }
        if let Some(sd) = stv.get("sd_controls").filter(|v| v.is_object()) {
            if i("clip_skip") > 1 {
                if let Some(cs) = sd.get("clip_skip").filter(|v| v.is_object()) {
                    let max = cs.get("max").and_then(|v| v.as_i64()).unwrap_or(12);
                    body["clip_skip"] = json!(i("clip_skip").clamp(1, max));
                }
            }
            if f("cfg_rescale") > 0.0 && sd.get("cfg_rescale").map(|v| !v.is_null()).unwrap_or(false) {
                body["cfg_rescale"] = json!(f("cfg_rescale").min(1.0));
            }
            if i("variation_seed") >= 0 && f("variation_strength") > 0.0 && sd.get("variation_seed").map(|v| !v.is_null()).unwrap_or(false) && matches!(s("mode").to_lowercase().as_str(), "" | "create") && s("init_image").is_empty() {
                body["variation_seed"] = json!(i("variation_seed"));
                body["variation_strength"] = json!(f("variation_strength").min(1.0));
            }
        }
    }
    // LoRAs: the page's lists (ids and weights, comma separated) become Studio's `loras: [{id, weight}]`; a model that takes no adapters says so instead of ignoring them
    let lora_ids: Vec<String> = s("loras").split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    if !lora_ids.is_empty() {
        let weights: Vec<f64> = s("lora_weights").split(',').map(|w| w.trim().parse::<f64>().unwrap_or(1.0)).collect();
        if let Some(stv) = &status {
            if stv.get("supports_lora").and_then(|v| v.as_bool()) == Some(false) {
                let why = stv.get("lora_unavailable_reason").and_then(|v| v.as_str()).unwrap_or("the loaded model does not take LoRA adapters");
                return Err(format!("LoRAs were chosen but {why}. Take them out or load a model that supports them."));
            }
        }
        let list: Vec<Value> = lora_ids.iter().enumerate().take(8).map(|(n, id)| json!({"id": id, "weight": weights.get(n).copied().unwrap_or(1.0).clamp(0.0, 2.0)})).collect();
        body["loras"] = json!(list);
    }
    // Studio's detailer (SAM 3 finds the faces / hands, each is inpainted and pasted back) and its prompt upsampler (FLUX.3)
    if !s("detailer_targets").trim().is_empty() {
        let targets: String = s("detailer_targets").trim().chars().take(500).collect();
        let denoise = { let d = f("detailer_denoise"); if d >= 0.01 { d.min(1.0) } else { 0.5 } };
        body["detailer"] = json!({"targets": targets, "denoise": denoise});
    }
    match s("enhance_prompt").as_str() { "on" => { body["enhance_prompt"] = json!(true); } "off" => { body["enhance_prompt"] = json!(false); } _ => {} }
    // What the page asked for: Studio's own Images workflows. `mode` "" means by what is given (a source picture = Transform, else Create).
    let mode = { let m = s("mode").to_lowercase(); if !m.is_empty() { m } else if !s("init_image").is_empty() { "transform".into() } else { "create".into() } };
    let init = if mode == "create" { None } else { image_input(cfg, &s("init_image")) };
    let source = match (&init, mode.as_str()) {
        (None, "create") => None,
        (None, _) if s("init_image").is_empty() => None,
        (None, _) => return Err("Could not read the source picture".into()),
        (Some(bytes), _) => Some(image::load_from_memory(bytes).map_err(|e| format!("Could not read the source picture: {e}"))?),
    };
    if source.is_none() && !matches!(mode.as_str(), "create" | "transform") {
        return Err(format!("{} needs a source picture: choose or drop one first", match mode.as_str() { "edit" => "Edit", "inpaint" => "Inpaint", "extend" => "Extend", "upscale" => "Upscale", "reference" => "Reference", m => m }));
    }
    if let Some(src) = &source {
        use image::GenericImageView;
        let (sw, sh) = src.dimensions();
        let strength = { let v = f("init_strength"); if v > 0.0 { v.min(1.0) } else { 0.6 } };
        body["init_image"] = json!(data_url_of(&png_of(src)?));
        match mode.as_str() {
            "transform" => { body["strength"] = json!(strength); }
            "edit" => {
                body["workflow"] = json!("edit");
                // an edit that names no size keeps Image 1's
                body.as_object_mut().map(|o| { o.remove("width"); o.remove("height"); });
            }
            "reference" => { body["workflow"] = json!("reference"); }
            "inpaint" => {
                let mask_bytes = image_input(cfg, &s("mask_image")).ok_or("Inpaint needs a mask: paint the part to repaint")?;
                let mask = image::load_from_memory(&mask_bytes).map_err(|e| format!("Could not read the mask: {e}"))?;
                // the mask is the source's size (white = repaint, black = keep)
                let mask = image::DynamicImage::ImageLuma8(mask.resize_exact(sw, sh, image::imageops::FilterType::Triangle).to_luma8());
                body["mask_image"] = json!(data_url_of(&png_of(&mask)?));
                body["strength"] = json!(strength);
                body["width"] = json!(round16(sw)); body["height"] = json!(round16(sh));
                if i("mask_blur") > 0 { body["mask_blur"] = json!(i("mask_blur").min(64)); }
                if p.get("inpaint_only_masked").and_then(|v| v.as_bool()).unwrap_or(false) {
                    body["inpaint_only_masked"] = json!(true);
                    body["inpaint_padding"] = json!(i("inpaint_padding").clamp(0, 256));
                }
            }
            "extend" => {
                let (t, r, bt, l) = (i("extend_top").clamp(0, 2048) as u32, i("extend_right").clamp(0, 2048) as u32, i("extend_bottom").clamp(0, 2048) as u32, i("extend_left").clamp(0, 2048) as u32);
                if t + r + bt + l == 0 {
                    return Err("Extend needs at least one side to grow: set how many pixels to add".into());
                }
                let (init_png, mask_png, w, h) = extended_canvas(src, t, r, bt, l)?;
                body["init_image"] = json!(data_url_of(&init_png));
                body["mask_image"] = json!(data_url_of(&mask_png));
                body["workflow"] = json!("outpaint");
                body["strength"] = json!(strength);
                body["width"] = json!(w); body["height"] = json!(h);
                body["mask_blur"] = json!(if i("mask_blur") > 0 { i("mask_blur").min(64) } else { 8 });
            }
            "upscale" => {
                let k = f("upscale_factor");
                if k <= 1.0 {
                    return Err("Upscale needs a factor above 1 (up to 4)".into());
                }
                body["upscale"] = json!(k.min(4.0));
                if !s("upscale_model").is_empty() { body["upscale_model"] = json!(s("upscale_model")); }
                body["width"] = json!(round16(sw)); body["height"] = json!(round16(sh));
                if f("init_strength") > 0.0 { body["strength"] = json!(strength); }
            }
            _ => {}
        }
        // reference pictures (Edit and Reference): after the source, in this order
        if matches!(mode.as_str(), "edit" | "reference") {
            let mut refs = Vec::new();
            for line in s("reference_images").lines().map(str::trim).filter(|l| !l.is_empty()).take(9) {
                let bytes = image_input(cfg, line).ok_or("Could not read a reference picture")?;
                let img = image::load_from_memory(&bytes).map_err(|e| format!("Could not read a reference picture: {e}"))?;
                refs.push(json!(data_url_of(&png_of(&img)?)));
            }
            if mode == "reference" && refs.is_empty() {
                return Err("Reference needs at least one reference picture besides the source".into());
            }
            if !refs.is_empty() { body["reference_images"] = json!(refs); }
        }
    }
    // Create with the Highres fix: Studio does it natively (render, enlarge, refine) when the loaded model has the control
    let (hw0, hh0) = (i("hireswidth").max(0) as u32, i("hiresheight").max(0) as u32);
    let (bw0, bh0) = (i("width").max(1) as u32, i("height").max(1) as u32);
    let want_hires = mode == "create" && p.get("hiresfix").map(|v| v.as_bool().unwrap_or_else(|| crate::edits::py_truthy_pub(Some(v)))).unwrap_or(false) && hw0 >= 64 && hh0 >= 64 && (hw0 > bw0 || hh0 > bh0);
    let mut native_hires = false;
    if want_hires {
        if let Some(st) = &status {
            if st.get("hires").map(Value::is_object).unwrap_or(false) {
                let scale = ((hw0 as f64 / bw0 as f64).max(hh0 as f64 / bh0 as f64) * 100.0).round() / 100.0;
                let denoise = { let d = f("hiresdenoisestrength"); if d > 0.0 { d.min(1.0) } else { 0.5 } };
                let mut h = json!({"scale": scale.clamp(1.0, 4.0), "denoise": denoise});
                if i("hiressteps") > 0 { h["steps"] = json!(i("hiressteps").min(100)); }
                body["hires"] = h;
                native_hires = true;
            }
        }
    }
    let mut autoloaded = false;
    let records = loop {
        match studio(b, "POST", "/api/inference/images/generate", Some(&body)).await {
            Ok(v) => break Some(v.get("images").and_then(|i| i.as_array()).cloned().unwrap_or_default()),
            Err(None) => break None,
            Err(Some((status, m))) => {
                let refused = m.contains("No diffusion model is loaded") || status == 409;
                if refused && !native_model.is_empty() && !autoloaded {
                    autoloaded = true;
                    if ensure_image_model(b, &native_model).await.map_err(|e| format!("Unsloth Studio: {e}"))? {
                        continue;
                    }
                    autoloaded = false;
                }
                let lora_reload = body.get("loras").is_some() && { let l = m.to_lowercase(); l.contains("reload") || l.contains("baked") };
                let hint = if lora_reload { " — this model build bakes its adapters in when it loads: set the LoRAs in Studio's Images tab (or load the model with them) and generate again".to_string() }
                    else if refused && autoloaded { format!(" — Studio still has no image model after loading {native_model}; check the Models tab") }
                    else if refused { " — enable Studio's media auto-switch (Settings → API, or Settings → System → Studio server here) or load the image model once from the Models tab".into() }
                    else { String::new() };
                return Err(format!("Unsloth Studio: {m}{hint}"));
            }
        }
    };
    let mut urls = vec![];
    let mut meta: Vec<Value> = vec![];
    match records {
        Some(records) => {
            for rec in records {
                // what Studio says about THIS picture: the seed it really used (the page's -1 means random), the render time and the size
                meta.push(json!({"seed": rec.get("seed"), "seconds": rec.get("generation_seconds"), "width": rec.get("width"), "height": rec.get("height"), "enhanced_prompt": rec.get("enhanced_prompt")}));
                let url = match &rec { Value::String(s) => s.clone(), Value::Object(o) => o.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string(), _ => String::new() };
                if url.is_empty() {
                    return Err("Gallery record has no file url".into());
                }
                let path = if url.starts_with("http") { url.splitn(4, '/').nth(3).map(|p| format!("/{p}")).unwrap_or_default() } else { url };
                let req = backend_request(b, "GET", &path, None).ok_or("request")?;
                let resp = client().request(req).await.map_err(|e| format!("Unsloth Studio unreachable: ConnectError: {e}"))?;
                let status = resp.status().as_u16();
                if status >= 400 {
                    return Err(format!("Fetching generated image failed: HTTP {status}"));
                }
                let bytes = resp.into_body().collect().await.map_err(|e| format!("Unsloth Studio unreachable: ReadError: {e}"))?.to_bytes();
                // Studio generates at the asked size only: the Highres fix (a second pass at the target size) and the upscale factor are done here
                let (bw, bh) = (i("width").max(1) as u32, i("height").max(1) as u32);
                let (hw, hh) = (i("hireswidth").max(0) as u32, i("hiresheight").max(0) as u32);
                let mut out = bytes.to_vec();
                // what really ran for the enlargement: "model" (Studio's own hires/upscaler), "img2img" (a second Studio pass) or "local-resize" (plain enlarge + sharpen, no new detail)
                let mut executed = if native_hires { "model" } else { "" };
                let mut fallback_reason = String::new();
                let bool_of = |k: &str| p.get(k).map(|v| v.as_bool().unwrap_or_else(|| crate::edits::py_truthy_pub(Some(v)))).unwrap_or(false);
                if !native_hires && mode == "create" && bool_of("hiresfix") && hw >= 64 && hh >= 64 && (hw > bw || hh > bh) && hw <= 8192 && hh <= 8192 {
                    out = match studio_hires_pass(b, &native_model, p, &out, hw, hh).await {
                        Ok(v) => { executed = "img2img"; v }
                        // a model family without img2img (Studio says "img2img is not supported for the '...' model family"): the picture is enlarged and sharpened
                        // here instead, so the result is still the bigger version of the same picture
                        Err(e) if e.to_lowercase().contains("not supported") || e.to_lowercase().contains("img2img") => {
                            eprintln!("nd-gateway: Highres fix on Studio without img2img ({e}); enlarging the picture here instead");
                            executed = "local-resize";
                            fallback_reason = e.chars().take(200).collect();
                            scaled_up(&out, hw, hh, true).map_err(|e| format!("Highres fix failed: {e}"))?
                        }
                        Err(e) => return Err(format!("Highres fix failed: {e}")),
                    };
                } else if mode == "create" && !native_hires && f("upscale_factor") > 1.0 {
                    let k = f("upscale_factor").min(4.0);
                    let (w2, h2) = (((bw as f64) * k).round() as u32, ((bh as f64) * k).round() as u32);
                    if w2 <= 8192 && h2 <= 8192 {
                        out = scaled_up(&out, w2, h2, true).map_err(|e| format!("Upscale failed: {e}"))?;
                        executed = "local-resize";
                        fallback_reason = "no Studio upscaler was used for this factor".into();
                    }
                }
                if let Some(m) = meta.last_mut() {
                    if !executed.is_empty() { m["executed"] = json!(executed); }
                    if !fallback_reason.is_empty() { m["fallback_reason"] = json!(fallback_reason); }
                    if executed == "local-resize" { m["width"] = json!(null); m["height"] = json!(null); }
                }
                urls.push(save_ai_image(cfg, &out).ok_or("could not save the picture")?);
            }
        }
        None => {
            // an older Studio: /v1/images/generations (fewer settings; no negative prompt)
            let model = { let m = s("model"); if m.is_empty() { unsloth_image_model() } else { m } };
            let mut v1 = json!({"model": model, "prompt": s("prompt"), "size": format!("{}x{}", i("width"), i("height")), "n": i("batch_size").clamp(1, 8), "response_format": "b64_json"});
            if i("seed") >= 0 { v1["seed"] = json!(i("seed")); }
            let mut loaded = false;
            let data = loop {
                let req = backend_request(b, "POST", "/v1/images/generations", Some(&v1)).ok_or("request")?;
                let resp = client().request(req).await.map_err(|e| format!("ConnectError: {e}"))?;
                let status = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.map_err(|e| format!("ReadError: {e}"))?.to_bytes();
                if status >= 400 {
                    let detail = crate::stt::studio_message_pub(&bytes, status);
                    let refused = status == 503 && detail.contains("No image model loaded");
                    if refused && !model.is_empty() && !loaded {
                        loaded = true;
                        if ensure_image_model(b, &model).await.map_err(|e| format!("Unsloth Studio: {e}"))? {
                            continue;
                        }
                        loaded = false;
                    }
                    let hint = if refused && loaded { format!(" — Studio still has no image model after loading {model}; check the Models tab") }
                        else if refused { " — enable Studio's media auto-switch (Settings → API) or load the image model once".into() } else { String::new() };
                    return Err(format!("Unsloth returned HTTP {status}: {detail}{hint}"));
                }
                break serde_json::from_slice::<Value>(&bytes).map_err(|_| format!("Unsloth returned an unreadable response: {}", String::from_utf8_lossy(&bytes).chars().take(300).collect::<String>()))?;
            };
            let images = data.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
            if images.is_empty() {
                return Err(format!("Unsloth returned no image: {}", data.to_string().chars().take(300).collect::<String>()));
            }
            use base64::Engine;
            for e in images {
                let b64 = e.get("b64_json").and_then(|v| v.as_str()).filter(|v| !v.is_empty()).ok_or("Unsloth returned an image entry without b64_json data")?;
                let raw = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| format!("Error: {e}"))?;
                urls.push(save_ai_image(cfg, &raw).ok_or("could not save the picture")?);
            }
        }
    }
    Ok((urls, meta))
}

/// image_jobs' `_run_job`: the AI slot, `generating`, the pictures; `done` with result_urls_json, or `error`
async fn run_image_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("image job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<(Option<Backend>, Map<String, Value>)> {
        let db = crate::writes::open(&c)?;
        let params: Option<String> = db.query_row("SELECT params_json FROM image_jobs WHERE id = ?1", [id], |r| r.get(0)).ok()?;
        crate::orm::update(&db, "image_jobs", id, &[("status", Sql::Text("generating".into()))]);
        Some((backend(&db), serde_json::from_str::<Value>(params.as_deref().unwrap_or("{}")).ok()?.as_object()?.clone()))
    }).await.ok().flatten();
    let Some((b, params)) = prep else { return };
    let result = match b {
        Some(b) if !unsloth_image_model().is_empty() => imagegen_studio(&cfg, &b, &params).await,
        _ => Err("Image generation is not configured — set IMAGEGEN_TYPE/IMAGEGEN_URL (see docker-compose.yml).".into()),
    };
    let fields = match result {
        Ok((urls, meta)) => {
            let mut merged = params.clone();
            merged.insert("result_meta".into(), json!(meta));
            vec![("status", Sql::Text("done".into())), ("result_urls_json", Sql::Text(nd_render::py_dumps(&json!(urls)))), ("params_json", Sql::Text(nd_render::py_dumps(&Value::Object(merged))))]
        }
        Err(e) => vec![("status", Sql::Text("error".into())), ("error", Sql::Text(e))],
    };
    let _ = tokio::task::spawn_blocking(move || { if let Some(db) = crate::writes::open(&cfg) { crate::orm::update(&db, "image_jobs", id, &fields); } }).await;
}

/// image_jobs' `resume_interrupted_jobs` for one row: restarted from its stored parameters (corrupt JSON: an error row instead)
pub fn restart_image_job(db: &rusqlite::Connection, id: i64) -> Option<()> {
    use rusqlite::types::Value as Sql;
    let (params, resumed): (Option<String>, i64) = db.query_row("SELECT params_json, COALESCE(resumed_count, 0) FROM image_jobs WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
    if serde_json::from_str::<Value>(params.as_deref().filter(|p| !p.is_empty()).unwrap_or("{}")).is_err() {
        crate::orm::update(db, "image_jobs", id, &[("status", Sql::Text("error".into())),
            ("error", Sql::Text("Stored job data was corrupt (unreadable JSON) and could not be resumed.".into()))]);
        return None;
    }
    crate::orm::update(db, "image_jobs", id, &[("status", Sql::Text("pending".into())), ("error", Sql::Text(String::new())), ("resumed_count", Sql::Integer(resumed + 1))])?;
    start_image_job(id);
    Some(())
}

/// `POST /api/ai/imagegen/jobs/<id>/cancel` for an image job running here
pub async fn image_job_cancel(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/ai/imagegen/jobs/")?.strip_suffix("/cancel")?.parse().ok()?;
    if !crate::jobs::is_running("image_jobs", id) {
        return None;
    }
    let resp = tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, "POST", &uri, &headers, now)?;
        if !p.is_gm {
            return None;
        }
        let wid = p.world.as_ref()?.get("id")?.as_i64()?;
        let status: String = db.query_row("SELECT status FROM image_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
            |r| Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())).ok()?;
        if !matches!(status.as_str(), "pending" | "generating") || !crate::jobs::abort("image_jobs", id) {
            return None;
        }
        use rusqlite::types::Value as Sql;
        crate::orm::update(&db, "image_jobs", id, &[("status", Sql::Text("cancelled".into())), ("error", Sql::Text("Cancelled by GM.".into()))])?;
        crate::edits::json_response(&json!({"ok": true}))
    }).await.ok()?;
    if resp.is_some() {
        stop_studio_render();
    }
    resp
}

/// A cancelled job stops its render on Studio too (the task here is dropped, but Studio keeps denoising and holds the GPU until it is told to stop).
fn stop_studio_render() {
    tokio::spawn(async {
        let Some(cfg) = crate::jobs::cfg() else { return };
        let b = tokio::task::spawn_blocking(move || crate::writes::open(&cfg).and_then(|db| backend(&db))).await.ok().flatten();
        if let Some(b) = b {
            let _ = studio(&b, "POST", "/api/inference/images/generate/cancel", Some(&json!({}))).await;
        }
    });
}

// ── AI video generation on Unsloth Studio (POST /api/video-jobs/start; app/video_jobs.py) ──

/// `str(x or "").strip()` for a body field: None when Python's str() of it is not something this port writes the same way
fn py_str_or_blank(v: Option<&Value>) -> Option<String> {
    match v {
        v if !crate::edits::py_truthy_pub(v) => Some(String::new()),
        Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)),
        Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
        _ => None,
    }
}

/// `_video_job_to_dict`
fn video_job_dict(db: &rusqlite::Connection, id: i64) -> Option<Value> {
    let (prompt, status, error, vid, clip, created): (Option<String>, Option<String>, Option<String>, Option<String>, Option<i64>, Option<String>) =
        db.query_row("SELECT prompt, status, error, studio_video_id, clip_id, created_at FROM video_jobs WHERE id = ?1", [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?))).ok()?;
    let iso = |t: String| { let t = t.replacen(' ', "T", 1); t.strip_suffix(".000000").map(str::to_string).unwrap_or(t) };
    let mut out = json!({"id": id, "prompt": prompt.unwrap_or_default(), "status": status.filter(|s| !s.is_empty()).unwrap_or_else(|| "pending".into()),
        "error": error.unwrap_or_default(), "studio_video_id": vid.unwrap_or_default(), "clip_id": clip, "created_at": created.map(iso)});
    if let Some(c) = clip {
        if let Ok((url, name)) = db.query_row("SELECT file_url, name FROM video_clips WHERE id = ?1", [c], |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))) {
            out["clip_url"] = json!(url);
            out["clip_name"] = json!(name);
        }
    }
    Some(out)
}

fn video_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<(i64, Value)> {
    let db = crate::writes::open(cfg)?;
    let (p, wid) = assist_caller(&db, cfg, uri, headers)?;
    if crate::pages::edit_level(&p, p.world.as_ref()?, "video") != Some(true) {
        return None;
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let prompt = py_str_or_blank(b.get("prompt"))?;
    if prompt.is_empty() || prompt.chars().count() > 4000 {
        return None; // Python's 400s
    }
    backend(&db)?;
    let seconds = b.get("seconds").cloned().unwrap_or(Value::Null);
    if matches!(seconds, Value::Number(ref n) if !n.is_i64()) {
        return None; // a decimal: json.dumps' spelling of it is Python's
    }
    let mut params = Map::new();
    params.insert("prompt".into(), json!(prompt));
    params.insert("model".into(), json!(py_str_or_blank(b.get("model"))?));
    params.insert("seconds".into(), seconds);
    params.insert("size".into(), json!(py_str_or_blank(b.get("size"))?));
    params.insert("name".into(), json!(py_str_or_blank(b.get("name"))?));
    use rusqlite::types::Value as Sql;
    let id = crate::orm::insert(&db, "video_jobs", &[("world_id", Sql::Integer(wid)), ("prompt", Sql::Text(prompt)),
        ("params_json", Sql::Text(nd_render::py_dumps(&Value::Object(params)))), ("created_by_user_id", Sql::Integer(p.user_id)),
        ("status", Sql::Text("pending".into()))])?;
    Some((id, video_job_dict(&db, id)?))
}

/// `POST /api/video-jobs/start`: {id, job}, the generation run here
pub async fn video_job_create(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let (id, job) = tokio::task::spawn_blocking(move || video_job_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    start_video_job(id);
    crate::edits::json_response(&json!({"id": id, "job": job}))
}

pub(crate) fn start_video_job(id: i64) {
    crate::jobs::spawn("video_jobs", id, async move {
        run_video_job(id).await;
        crate::jobs::Ended::Final
    });
}

/// video_jobs' resume for one row: back to pending, the poll re-attached to the Studio generation
pub fn restart_video_job(db: &rusqlite::Connection, id: i64) -> Option<()> {
    use rusqlite::types::Value as Sql;
    let resumed: i64 = db.query_row("SELECT COALESCE(resumed_count, 0) FROM video_jobs WHERE id = ?1", [id], |r| r.get(0)).ok()?;
    crate::orm::update(db, "video_jobs", id, &[("resumed_count", Sql::Integer(resumed + 1)), ("status", Sql::Text("pending".into()))])?;
    start_video_job(id);
    Some(())
}

/// `_extract_video_id`
fn video_id_of(v: &Value) -> String {
    let id = |x: Option<&Value>| match x { Some(Value::String(s)) => Some(s.clone()), Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()), _ => None };
    let Value::Object(o) = v else { return String::new() };
    for k in ["id", "video_id", "job_id"] {
        if let Some(s) = id(o.get(k)) { return s; }
    }
    for w in ["data", "video", "job"] {
        match o.get(w) {
            Some(Value::Object(inner)) => {
                let v = inner.get("id").filter(|v| crate::edits::py_truthy_pub(Some(v))).or_else(|| inner.get("video_id"));
                if let Some(s) = id(v) { return s; }
            }
            Some(Value::Array(a)) => {
                if let Some(s) = a.first().and_then(|f| f.as_object()).and_then(|f| id(f.get("id"))) { return s; }
            }
            _ => {}
        }
    }
    String::new()
}

/// `_entry_state`: failed / done / running from an entry's status words or its content url
fn video_state(e: &Map<String, Value>) -> &'static str {
    let tokens_match = |v: &str, marks: &[&str]| v.split(|c: char| c.is_whitespace() || c == '_' || c == '-').filter(|t| !t.is_empty()).any(|t| marks.iter().any(|m| t.starts_with(m)));
    for k in ["status", "state", "phase"] {
        let v = match e.get(k) { Some(Value::String(s)) => s.to_lowercase(), Some(v) if crate::edits::py_truthy_pub(Some(v)) => v.to_string().to_lowercase(), _ => String::new() };
        if v.is_empty() { continue; }
        if tokens_match(&v, &["fail", "error", "cancel"]) { return "failed"; }
        if tokens_match(&v, &["succeed", "done", "complete", "ready"]) { return "done"; }
        return "running";
    }
    if ["content_url", "video_url", "output_url"].iter().any(|k| crate::edits::py_truthy_pub(e.get(*k))) { "done" } else { "running" }
}

/// video_jobs' `_run_job`: the generation (started, or the one the row remembers), polled until done, the file kept as a clip
async fn run_video_job(id: i64) {
    let Some(_slot) = crate::jobs::slot("video job").await else { return };
    let Some(cfg) = crate::jobs::cfg() else { return };
    use rusqlite::types::Value as Sql;
    let set = |fields: Vec<(&'static str, Sql)>| {
        let c = cfg.clone();
        std::thread::spawn(move || { if let Some(db) = crate::writes::open(&c) { crate::orm::update(&db, "video_jobs", id, &fields); } }).join().ok();
    };
    let c = cfg.clone();
    let prep = tokio::task::spawn_blocking(move || -> Option<(Option<Backend>, String, Map<String, Value>, Option<String>, i64)> {
        let db = crate::writes::open(&c)?;
        let (vid, params, prompt, wid): (Option<String>, Option<String>, Option<String>, i64) = db.query_row(
            "SELECT studio_video_id, params_json, prompt, world_id FROM video_jobs WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).ok()?;
        let params = serde_json::from_str::<Value>(params.as_deref().unwrap_or("{}")).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default();
        Some((backend(&db), vid.unwrap_or_default(), params, prompt, wid))
    }).await.ok().flatten();
    let Some((b, mut vid, params, prompt, wid)) = prep else { return };
    let fail = |m: String| set(vec![("status", Sql::Text("error".into())), ("error", Sql::Text(m))]);
    let Some(b) = b else { return fail("No Unsloth backend configured — set UNSLOTH_API_KEY (Settings → System)".into()) };
    set(vec![("status", Sql::Text("generating".into()))]);
    if vid.is_empty() {
        let mut body = json!({"prompt": params.get("prompt").and_then(|v| v.as_str()).unwrap_or("")});
        for k in ["model", "seconds", "size"] {
            if let Some(v) = params.get(k).filter(|v| crate::edits::py_truthy_pub(Some(v))) { body[k] = v.clone(); }
        }
        match studio(&b, "POST", "/v1/videos", Some(&body)).await {
            Ok(r) => vid = video_id_of(&r),
            Err(e) => return fail(e.map(|e| e.1).unwrap_or_else(|| "/v1/videos".into())),
        }
        if vid.is_empty() {
            return fail("Studio accepted the video request but returned no generation id — its /v1/videos response shape isn't one nd-world recognizes (see docs/UNSLOTH_PHASE0_FINDINGS.md); update nd-world once verified.".into());
        }
        set(vec![("studio_video_id", Sql::Text(vid.clone()))]);
    }
    // _poll_until_done
    let max_wait = env("ND_VIDEO_JOB_MAX_SECONDS").parse::<f64>().unwrap_or(4.0 * 3600.0);
    let deadline = Instant::now() + Duration::from_secs_f64(max_wait);
    let mut errors = 0;
    loop {
        let listing = match studio(&b, "GET", "/v1/videos", None).await {
            Ok(l) => { errors = 0; Some(l) }
            Err(e) => {
                errors += 1;
                if errors >= 30 { return fail(e.map(|e| e.1).unwrap_or_else(|| "/v1/videos".into())); }
                None
            }
        };
        let entries = listing.as_ref().map(|l| if l.is_object() { l.get("data").cloned().unwrap_or(Value::Null) } else { l.clone() });
        let entry = entries.as_ref().and_then(|e| e.as_array()).and_then(|a| a.iter().filter_map(|e| e.as_object())
            .find(|e| match e.get("id") { Some(Value::String(s)) => *s == vid, Some(Value::Number(n)) => n.to_string() == vid, _ => false }).cloned());
        if let Some(e) = entry {
            match video_state(&e) {
                "failed" => {
                    let m = e.get("error").filter(|v| crate::edits::py_truthy_pub(Some(v))).or_else(|| e.get("status").filter(|v| crate::edits::py_truthy_pub(Some(v))))
                        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).unwrap_or_else(|| "generation failed".into());
                    return fail(format!("Studio video generation failed: {m}"));
                }
                "done" => break,
                _ => {}
            }
        }
        if Instant::now() >= deadline {
            return fail(format!("Video generation did not finish within {:.1} h (ND_VIDEO_JOB_MAX_SECONDS) — it may still complete on the Studio side; try again with a shorter clip or raise the limit.", max_wait / 3600.0));
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    set(vec![("status", Sql::Text("fetching".into()))]);
    let Some(req) = backend_request(&b, "GET", &format!("/v1/videos/{vid}/content"), None) else { return };
    let resp = match client().request(req).await {
        Ok(r) => r,
        Err(e) => return fail(format!("Unsloth Studio unreachable: ConnectError: {e}")),
    };
    let status = resp.status().as_u16();
    let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("video/mp4").to_lowercase();
    let bytes = match resp.into_body().collect().await { Ok(c) => c.to_bytes(), Err(e) => return fail(format!("Unsloth Studio unreachable: ReadError: {e}")) };
    if status >= 400 {
        return fail(crate::stt::studio_message_pub(&bytes, status));
    }
    if bytes.is_empty() {
        return fail("Studio returned an empty video file".into());
    }
    let ext = if ctype.contains("webm") { ".webm" } else if ctype.contains("quicktime") { ".mov" } else { ".mp4" };
    let c = cfg.clone();
    let done = tokio::task::spawn_blocking(move || -> Option<()> {
        let dir = c.db_path.parent()?.join("uploads").join("video");
        std::fs::create_dir_all(&dir).ok()?;
        let fname = format!("ai-video-{:08x}{ext}", rand::random::<u32>());
        std::fs::write(dir.join(&fname), &bytes).ok()?;
        let db = crate::writes::open(&c)?;
        let given: String = params.get("name").and_then(|v| v.as_str()).map(|n| crate::edits::py_strip_pub(n).chars().take(250).collect()).unwrap_or_default();
        let prompt = prompt.unwrap_or_default();
        let name = if given.is_empty() { (if prompt.is_empty() { "AI video".to_string() } else { prompt.clone() }).chars().take(60).collect() } else { given };
        let clip = crate::orm::insert(&db, "video_clips", &[("world_id", Sql::Integer(wid)), ("name", Sql::Text(name)),
            ("description", Sql::Text(format!("Generated by Unsloth Studio — {prompt}").chars().take(500).collect())),
            ("file_url", Sql::Text(format!("/uploads/video/{fname}"))), ("visible_to_players", Sql::Integer(0))])?;
        crate::orm::update(&db, "video_jobs", id, &[("status", Sql::Text("done".into())), ("clip_id", Sql::Integer(clip))])?;
        Some(())
    }).await.ok().flatten();
    if done.is_none() {
        fail("could not keep the generated video".into());
    }
}

/// `POST /api/video-jobs/<id>/cancel` for a video job running here
pub async fn video_job_cancel(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/video-jobs/")?.strip_suffix("/cancel")?.parse().ok()?;
    if !crate::jobs::is_running("video_jobs", id) {
        return None;
    }
    tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        let (_, wid) = assist_caller(&db, &cfg, &uri, &headers)?;
        let status: String = db.query_row("SELECT status FROM video_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid],
            |r| Ok(r.get::<_, Option<String>>(0)?.unwrap_or_default())).ok()?;
        if !matches!(status.as_str(), "pending" | "generating" | "fetching") || !crate::jobs::abort("video_jobs", id) {
            return None;
        }
        use rusqlite::types::Value as Sql;
        crate::orm::update(&db, "video_jobs", id, &[("status", Sql::Text("cancelled".into())), ("error", Sql::Text("Cancelled by GM.".into()))])?;
        crate::edits::json_response(&json!({"ok": true}))
    }).await.ok()?
}

/// `DELETE /api/audio-jobs/<id>` (app/routers/audio_jobs.py `api_audio_job_delete`, audio_jobs.delete_job): a finished job's row - done, failed, cancelled, interrupted or
/// "transcribed" (waiting for its summary settings) - is removed; the world's other jobs are a 404, one still running Python's 400. A GM, or an assistant the Background Jobs
/// section lets edit. (It was never ported: with no Python the Delete button on the Background Jobs page answered "this request could not be completed".)
pub async fn audio_job_delete(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let d = uri.path().strip_prefix("/api/audio-jobs/")?;
    if d.is_empty() || d.len() > 15 || !d.bytes().all(|b| b.is_ascii_digit()) || (d.len() > 1 && d.starts_with('0')) {
        return None;
    }
    let id: i64 = d.parse().ok()?;
    tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        let (p, wid) = assist_caller(&db, &cfg, &uri, &headers)?;
        if !p.is_gm && crate::pages::edit_level(&p, p.world.as_ref()?, "background_jobs") != Some(true) {
            return Some(crate::idpages::refusal(403));
        }
        let status: Option<Option<String>> = db.query_row("SELECT status FROM audio_jobs WHERE id = ?1 AND world_id = ?2", rusqlite::params![id, wid], |r| r.get::<_, Option<String>>(0)).ok();
        let Some(status) = status else { return Some(crate::idpages::refusal(404)) };
        if matches!(status.as_deref(), Some("pending" | "transcribing" | "summarizing")) {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Job is still in progress \u{2014} cancel it first"));
        }
        db.execute("DELETE FROM audio_jobs WHERE id = ?1", [id]).ok()?;
        let _ = db.execute("DELETE FROM shared_state WHERE key = ?1", [format!("jobowner:audio_jobs:{id}")]);
        crate::edits::json_response(&json!({"ok": true}))
    }).await.ok()?
}

/// `DELETE /api/video-jobs/<id>`: a finished job's row (its clip stays); a missing or still-running job is Python's 400
pub async fn video_job_delete(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let d = uri.path().strip_prefix("/api/video-jobs/")?;
    if d.is_empty() || d.len() > 15 || !d.bytes().all(|b| b.is_ascii_digit()) || (d.len() > 1 && d.starts_with('0')) {
        return None;
    }
    let id: i64 = d.parse().ok()?;
    tokio::task::spawn_blocking(move || -> Option<Response<Body>> {
        let db = crate::writes::open(&cfg)?;
        assist_caller(&db, &cfg, &uri, &headers)?;
        let status: Option<Option<String>> = db.query_row("SELECT status FROM video_jobs WHERE id = ?1", [id], |r| r.get::<_, Option<String>>(0)).ok();
        let busy = match &status {
            None => true,
            Some(s) => matches!(s.as_deref(), Some("pending" | "generating" | "fetching")),
        };
        if busy {
            return Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, "Job is in progress \u{2014} cancel it first"));
        }
        db.execute("DELETE FROM video_jobs WHERE id = ?1", [id]).ok()?;
        crate::edits::json_response(&json!({"ok": true}))
    }).await.ok()?
}

// ── the blocking recap / facts routes (app/routers/sessions.py, app/routers/facts.py): answered here, inline or as a background task ──

/// What one of these routes will do once planned (permissions and body read): its answer comes from `answer_sync`
enum SyncAi {
    Expand { b: Backend, model: String, notes: String, think: bool, instr: String },
    Condense { b: Backend, model: String, recap: String, think: bool, extra: String, min_t: Option<i64>, max_t: Option<i64>, strictness: String },
    /// `echo`: with recap_failed (summarize-transcript), else the live route's {transcript, recap}
    Transcript { b: Backend, model: String, transcript: String, think: bool, instr: String, echo: bool },
    FromFacts { b: Backend, model: String, facts: Vec<String>, think: bool, instr: String },
    Facts { b: Backend, model: String, text: String, think: bool, lore: String, extra: String },
    FolkTale(Assist),
    /// `POST /api/ai/rewrite`: a short passage rewritten as a preview
    Rewrite { b: Backend, how: String, text: String },
    Compact { b: Backend, model: String, history: String, think: bool },
    /// `generate(prompt)`: the default system prompt, one user message
    Generate { b: Backend, prompt: String },
    /// `parse_entity_from_text` (one draft) or `parse_entities_batch_from_text` (many)
    EntityText { b: Backend, text: String, hint: String, batch: bool },
    /// `parse_character_from_images` (character) / `parse_entity_from_images`
    Images { b: Backend, images: Vec<Vec<u8>>, hint: String, character: bool },
    /// `/api/npc-talk/<id>/speak`: one of the caller's NPC replies spoken (the voice hint derived first when there is none)
    NpcSpeak(Box<NpcSpeak>),
    /// `/api/sessions/<id>/recap-song`: the lyrics performed, saved as a clip and attached to the recap
    RecapSong { cfg: std::sync::Arc<Config>, b: Backend, wid: i64, gs_id: i64, title: String, lyrics: String, spoken: String, model: String, voice: String,
        instructions: String, language: String, name: String, visible: bool },
    /// `/audio/<id>/transcribe`, `/video/<id>/transcribe`: the clip's transcript replaced
    ClipTranscript { cfg: std::sync::Arc<Config>, b: Backend, table: &'static str, id: i64, path: std::path::PathBuf, model: String },
    /// `/api/bulk-edit/parse`: an instruction turned into a find/replace pair
    BulkParse { b: Backend, instruction: String },
    /// `/api/ai/tts`: speech saved as a GM-only clip of the world
    Tts { cfg: std::sync::Arc<Config>, b: Backend, wid: i64, text: String, model: String, voice: String, instructions: String, language: String, name: String, description: String, body_model: String },
    Chat { b: Backend, model: String, system: String, messages: Vec<Value>, options: Map<String, Value> },
    Refuse(StatusCode, String),
    /// a route of crate::ai_more: its answer, ready to run
    Fut(std::pin::Pin<Box<dyn std::future::Future<Output = Response<Body>> + Send>>),
}

fn sync_ai_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<(SyncAi, i64)> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    if p.user_id <= 0 {
        return None;
    }
    let path = uri.path();
    if let Some(plan) = crate::ai_more::plan(cfg, &db, &p, path, headers, body) {
        return plan.map(|f| (SyncAi::Fut(f), p.user_id));
    }
    if matches!(path, "/api/ai/character-from-images" | "/api/ai/entity-from-images") {
        return images_plan(&db, &p, headers, body, path.ends_with("/character-from-images")).map(|plan| (plan, p.user_id));
    }
    let b = if body.is_empty() { Map::new() } else { match serde_json::from_slice::<Value>(body).ok()? { Value::Object(m) => m, _ => return None } };
    let text = |k: &str| -> Option<String> {
        match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(crate::edits::py_strip_pub(s)), Some(_) => None }
    };
    let think_default_true = match b.get("think") { None => true, v => crate::edits::py_truthy_pub(v) };
    let world_instr = |w: &Map<String, Value>| crate::edits::py_strip_pub(w.get("recap_instructions").and_then(|v| v.as_str()).unwrap_or(""));
    let combine = |a: &str, z: &str| [crate::edits::py_strip_pub(a), crate::edits::py_strip_pub(z)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join("\n\n");
    let section_ok = |w: &Map<String, Value>, s: &str| crate::pages::edit_level(&p, w, s) == Some(true);
    let recap_model = || surface_default(cfg, "recap");
    let refuse = |code: StatusCode, m: &str| Some((SyncAi::Refuse(code, m.to_string()), p.user_id));
    let plan = match path {
        "/api/sessions/ai/expand-notes" | "/api/sessions/ai/condense-recap" | "/api/sessions/ai/summarize-transcript" => {
            let w = p.world.as_ref()?;
            if !section_ok(w, "sessions") {
                return None;
            }
            let bk = backend(&db)?;
            match path {
                "/api/sessions/ai/expand-notes" => {
                    let notes = text("notes")?;
                    if notes.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No notes provided"); }
                    SyncAi::Expand { b: bk, model: recap_model()?, notes, think: think_default_true, instr: world_instr(w) }
                }
                "/api/sessions/ai/condense-recap" => {
                    let recap = text("recap")?;
                    if recap.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No recap provided"); }
                    let (min_t, max_t) = (body_int(b.get("min_tokens")).ok()?, body_int(b.get("max_tokens")).ok()?);
                    if min_t.is_some_and(|v| v < 1) || max_t.is_some_and(|v| v < 1) || matches!((min_t, max_t), (Some(a), Some(z)) if a > z) {
                        return None;
                    }
                    let strictness = match b.get("strictness") {
                        None | Some(Value::Null) => "guideline".to_string(),
                        Some(Value::String(s)) if s.is_empty() => "guideline".to_string(),
                        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
                        Some(_) => return None,
                    };
                    if !["guideline", "firm", "strict"].contains(&strictness.as_str()) { return None; }
                    let extra = text("extra_instructions")?;
                    let all = format!("{recap}{extra}");
                    let cpt = chars_per_token(&all);
                    if (all.chars().count() as i64 + cpt - 1) / cpt > max_auto_ctx() - 512 { return None; }
                    let model = { let m = text("model")?; if m.is_empty() { recap_model()? } else { m } };
                    SyncAi::Condense { b: bk, model, recap, think: think_default_true, extra, min_t, max_t, strictness }
                }
                _ => {
                    let transcript = text("transcript")?;
                    if transcript.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No transcript provided"); }
                    let instr = combine(&world_instr(w), &text("extra_instructions")?);
                    SyncAi::Transcript { b: bk, model: recap_model()?, transcript, think: think_default_true, instr, echo: true }
                }
            }
        }
        _ if path.starts_with("/api/sessions/") && !path.ends_with("/recap-song") => {
            let sid: i64 = path.strip_prefix("/api/sessions/")?.split('/').next()?.parse().ok()?;
            let (wid, live): (i64, Option<String>) = db.query_row("SELECT world_id, live_transcript FROM game_sessions WHERE id = ?1", [sid], |r| Ok((r.get(0)?, r.get(1)?))).ok()?;
            let w = p.world.as_ref()?;
            if w.get("id")?.as_i64()? != wid {
                return None; // the section check reads the session's own world: Python's
            }
            if path.ends_with("/ai/summarize-live-transcript") {
                let live = live.unwrap_or_default();
                if crate::edits::py_strip_pub(&live).is_empty() { return None; }
                if !section_ok(w, "sessions") { return None; }
                let bk = backend(&db)?;
                SyncAi::Transcript { b: bk, model: recap_model()?, transcript: live, think: think_default_true, instr: world_instr(w), echo: false }
            } else {
                let mut st = db.prepare_cached("SELECT content FROM facts WHERE game_session_id = ?1 ORDER BY created_at").ok()?;
                let facts: Vec<String> = st.query_map([sid], |r| r.get::<_, Option<String>>(0)).ok()?.filter_map(Result::ok).map(|f| f.unwrap_or_default()).collect();
                if facts.is_empty() || !section_ok(w, "sessions") { return None; }
                let bk = backend(&db)?;
                SyncAi::FromFacts { b: bk, model: recap_model()?, facts, think: think_default_true, instr: world_instr(w) }
            }
        }
        "/api/ai/generate/entity" | "/api/ai/generate/npc" | "/api/ai/generate/location" | "/api/ai/generate/quest" => {
            if !p.is_gm {
                return None; // the routes check nothing themselves: a GM's here, the rest Python's
            }
            let req = |k: &str| match b.get(k) { Some(Value::String(s)) => Some(s.clone()), _ => None };
            let opt = |k: &str| text_raw(&b, k);
            let prompt = match path.rsplit('/').next()? {
                "entity" => format!("Write an expanded description for this {} named '{}'. Existing notes: {}", req("type")?, req("name")?, opt("description")?),
                "npc" => format!("Create a backstory and personality for an NPC named '{}' who is a {}. Notes: {}", req("name")?, req("role")?, opt("notes")?),
                "location" => format!("Describe the location '{}' in the region '{}'. Notes: {}", req("name")?, req("region")?, opt("notes")?),
                _ => format!("Create a quest hook for '{}'. World context: {}", req("title")?, opt("context")?),
            };
            SyncAi::Generate { b: backend(&db)?, prompt }
        }
        "/api/ai/rewrite" => {
            if !p.is_gm {
                return None;
            }
            let Some(Value::String(t)) = b.get("text") else { return None };
            let text = crate::edits::py_strip_pub(t);
            if text.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No text provided");
            }
            if text.chars().count() > 4000 {
                return refuse(StatusCode::BAD_REQUEST, "Select a smaller part (4000 characters at most).");
            }
            let style = text_raw(&b, "style")?;
            let instruction = text_raw(&b, "instruction")?;
            let how = match style.as_str() {
                "shorter" => "Make it shorter and tighter. Keep every fact.".to_string(),
                "longer" => "Expand it with a little more vivid detail. Do not contradict or add major new facts.".to_string(),
                "creepier" => "Make the tone eerie and unsettling. Keep every fact.".to_string(),
                "simpler" => "Say it in simpler, plainer words. Keep every fact.".to_string(),
                "grammar" => "Fix spelling, grammar and punctuation only. Change nothing else.".to_string(),
                _ => crate::edits::py_strip_pub(&instruction).chars().take(300).collect(),
            };
            if how.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "Say how to rewrite it.");
            }
            SyncAi::Rewrite { b: backend(&db)?, how, text }
        }
        "/api/ai/entity-from-text" | "/api/ai/entities-from-text-batch" => {
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) || p.world.is_none() {
                return None;
            }
            let Some(Value::String(t)) = b.get("text") else { return None };
            let text = crate::edits::py_strip_pub(t);
            if text.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No text provided");
            }
            let batch = path.ends_with("-batch");
            let hint = if batch { String::new() } else {
                let k = crate::edits::py_strip_pub(&text_raw(&b, "kind")?);
                if entity_kinds().contains(&k) { k } else { String::new() }
            };
            SyncAi::EntityText { b: backend(&db)?, text, hint, batch }
        }
        _ if path.starts_with("/api/sessions/") && path.ends_with("/recap-song") => {
            let gs_id: i64 = path.strip_prefix("/api/sessions/")?.strip_suffix("/recap-song")?.parse().ok()?;
            if !p.is_gm {
                return None;
            }
            let wid = p.world.as_ref()?.get("id")?.as_i64()?;
            let gs = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [gs_id], |r| crate::layout::row_map(r)).ok()?;
            if gs.get("world_id").and_then(|v| v.as_i64()) != Some(wid) {
                return None;
            }
            let title = gs.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let lyrics = reply_str(b.get("lyrics"));
            if lyrics.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No lyrics to perform");
            }
            if lyrics.chars().count() > 20000 {
                return refuse(StatusCode::BAD_REQUEST, "Lyrics are too long (over 20000 characters)");
            }
            if (crate::edits::sm_clip_ids(&gs)?.len() + crate::edits::sm_items(&gs)?.len()) as i64 >= crate::edits::sm_limit_db(&db)? {
                return None; // require_room's 400: Python's
            }
            let spoken = lyrics_for_speech(&lyrics);
            if spoken.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No lyrics to perform");
            }
            let (model, d_voice, d_instr, language) = crate::tts::prefs(cfg);
            let voice = { let v = reply_str(b.get("voice")); if v.is_empty() { d_voice } else { v } };
            let style = match b.get("style") { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(Value::String(t)) => t.clone(), Some(other) => py_repr(other), None => String::new() };
            let feel = SONG_STYLES.iter().find(|(k, _)| *k == crate::edits::py_strip_pub(&style).to_lowercase()).map_or(SONG_STYLES[0].1, |s| s.1);
            let instructions = crate::edits::py_strip_pub(&format!("Sing these lyrics as {feel}: melodic, rhythmic and expressive, as a bard would perform it, not read flatly. {}", crate::edits::py_strip_pub(&d_instr)));
            let visible = matches!(b.get("visible_to_players"), Some(Value::Bool(true)));
            SyncAi::RecapSong { cfg: std::sync::Arc::new(cfg.clone()), b: backend(&db)?, wid, gs_id, title, lyrics, spoken, model, voice, instructions, language,
                name: reply_str(b.get("name")), visible }
        }
        _ if (path.starts_with("/audio/") || path.starts_with("/video/")) && path.ends_with("/transcribe") => {
            let video = path.starts_with("/video/");
            let id: i64 = path.strip_prefix(if video { "/video/" } else { "/audio/" })?.strip_suffix("/transcribe")?.parse().ok()?;
            let w = p.world.as_ref()?;
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) || !section_ok(w, if video { "video" } else { "audio" }) {
                return None;
            }
            let table = if video { "video_clips" } else { "audio_clips" };
            let clip = db.query_row(&format!("SELECT world_id, file_url FROM {table} WHERE id = ?1"), [id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))).ok()?;
            if clip.0 != w.get("id")?.as_i64()? {
                return None;
            }
            let uploads = cfg.db_path.parent()?.join("uploads");
            let found = clip.1.as_deref().and_then(|u| u.strip_prefix("/uploads/")).and_then(|rel| {
                let (root, path) = (uploads.canonicalize().ok()?, uploads.join(rel).canonicalize().ok()?);
                (path.starts_with(&root) && path.is_file()).then_some(path)
            });
            let Some(file) = found else { return refuse(StatusCode::NOT_FOUND, "Clip file not found") };
            SyncAi::ClipTranscript { cfg: std::sync::Arc::new(cfg.clone()), b: backend(&db)?, table, id, path: file, model: crate::stt::stt_model(cfg) }
        }
        _ if path.starts_with("/api/npc-talk/") && path.ends_with("/speak") => {
            let eid: i64 = path.strip_prefix("/api/npc-talk/")?.strip_suffix("/speak")?.parse().ok()?;
            return npc_speak_plan(cfg, &db, &p, eid, &b).map(|plan| (plan, p.user_id));
        }
        "/api/bulk-edit/parse" => {
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
                return None;
            }
            let Some(w) = p.world.as_ref() else { return refuse(StatusCode::BAD_REQUEST, "No active world") };
            if !section_ok(w, "bulk_edit") {
                return None;
            }
            let Some(Value::String(i)) = b.get("instruction") else { return None };
            let instruction = crate::edits::py_strip_pub(i);
            if instruction.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No instruction provided");
            }
            SyncAi::BulkParse { b: backend(&db)?, instruction }
        }
        "/api/ai/tts" => {
            if !p.is_gm {
                return None;
            }
            let Some(Value::String(text)) = b.get("text") else { return None };
            let f = |k: &str| text_raw(&b, k);
            let (name, description, voice, model, instructions, language) = (f("name")?, f("description")?, f("voice")?, f("model")?, f("instructions")?, f("language")?);
            let text = crate::edits::py_strip_pub(text);
            if text.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, "No text to speak");
            }
            if text.chars().count() > 20000 {
                return refuse(StatusCode::BAD_REQUEST, "Text too long for one TTS call (over 20k chars) — split it up");
            }
            let Some(wid) = p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()) else {
                return refuse(StatusCode::BAD_REQUEST, "No active world");
            };
            let (d_model, d_voice, d_instr, d_lang) = crate::tts::prefs(cfg);
            let or = |v: &str, d: String| { let v = crate::edits::py_strip_pub(v); if v.is_empty() { d } else { v } };
            SyncAi::Tts { cfg: std::sync::Arc::new(cfg.clone()), b: backend(&db)?, wid, text, model: or(&model, d_model.clone()), voice: or(&voice, d_voice),
                instructions: or(&instructions, d_instr), language: or(&language, d_lang), name, description,
                body_model: if model.is_empty() { d_model } else { model } }
        }
        "/api/ai/generate/entity-smart" => {
            if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
                return None;
            }
            let req = |k: &str| match b.get(k) { Some(Value::String(s)) => Some(s.clone()), _ => None };
            let (name, kind, subtype, summary) = (req("name")?, req("kind")?, text_raw(&b, "subtype")?, text_raw(&b, "summary")?);
            let related = match p.world.as_ref().and_then(|w| w.get("id")).and_then(|v| v.as_i64()) {
                Some(wid) => {
                    let found = crate::retrieval::find_relevant_entities(&db, wid, &format!("{name} {summary}"), 12, (p.user_id, p.is_gm))?;
                    crate::retrieval::format_context(&db, &found, !p.is_gm, "")?
                }
                None => String::new(),
            };
            let mut prompt = format!("Write an expanded lore entry for this {kind}");
            if !subtype.is_empty() { prompt.push_str(&format!(" ({subtype})")); }
            prompt.push_str(&format!(" named '{name}'."));
            if !summary.is_empty() { prompt.push_str(&format!(" Summary: {summary}.")); }
            if !related.is_empty() { prompt.push_str(&format!("\n\nRelated world lore for context:\n{related}")); }
            SyncAi::Generate { b: backend(&db)?, prompt }
        }
        "/api/ai/chat" | "/api/ai/chat/compact" => {
            let compact = path.ends_with("/compact");
            if !p.is_gm {
                // /chat: a GM's (the route itself checks nothing); /compact: the AI-chat access rule
                let w = p.world.as_ref()?;
                let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
                if !compact || !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
                    return None;
                }
            }
            let model = text_raw(&b, "model")?;
            let system = text_raw(&b, "system")?;
            text_raw(&b, "surface")?;
            let think = match b.get("think") { None => false, Some(Value::Bool(t)) => *t, Some(_) => return None };
            let options = match b.get("options") { None => Map::new(), Some(o @ Value::Object(_)) => clamp_options(o)?, Some(_) => return None };
            let messages = build_messages(b.get("messages")?, cfg.db_path.parent().map(|d| d.join("uploads")).as_deref())?;
            let bk = backend(&db)?;
            let model = if model.is_empty() { bk.model.clone() } else { model };
            if !compact {
                SyncAi::Chat { b: bk, model, system, messages, options }
            } else {
                if messages.is_empty() { return refuse(StatusCode::BAD_REQUEST, "No messages to compact"); }
                let text_of = |m: &Value| -> String { match &m["content"] { Value::String(t) => t.clone(), Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(), _ => String::new() } };
                let all: String = messages.iter().map(|m| text_of(m)).collect();
                let cpt = chars_per_token(&all);
                let tokens = (all.chars().count() as i64 + cpt - 1) / cpt;
                let ceiling = max_auto_ctx() - 512;
                if tokens > ceiling {
                    return refuse(StatusCode::BAD_REQUEST, &format!("Too much conversation to compact in one call (≈{tokens} tokens > the {ceiling}-token ceiling) — try compacting more often, or clear the chat instead"));
                }
                // _chat_history_to_text
                let history = messages.iter().filter_map(|m| {
                    let c = crate::edits::py_strip_pub(&text_of(m));
                    (!c.is_empty()).then(|| format!("{}: {c}", if m["role"] == "user" { "GM" } else { "Assistant" }))
                }).collect::<Vec<_>>().join("\n\n");
                SyncAi::Compact { b: bk, model, history, think }
            }
        }
        "/api/facts/parse" => {
            let raw = text("text")?;
            if raw.is_empty() || raw.chars().count() > 200_000 { return None; }
            if let Some(w) = p.world.as_ref() {
                if !section_ok(w, "facts") { return None; }
            }
            let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
            let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
            if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) { return None; }
            let lore = if use_rag {
                let wid = p.world.as_ref()?.get("id")?.as_i64()?;
                crate::retrieval::build_rag_context(&db, wid, &raw, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[])?
            } else { String::new() };
            let model = { let m = text("model")?; if m.is_empty() { recap_model()? } else { m } };
            let bk = backend(&db)?;
            SyncAi::Facts { b: bk, model, text: raw, think: crate::edits::py_truthy_pub(b.get("think")), lore, extra: text("extra_instructions")? }
        }
        "/api/facts/folk-tale" => {
            let w = p.world.as_ref()?;
            if !section_ok(w, "facts") { return None; }
            let wid = w.get("id")?.as_i64()?;
            let gs = match b.get("game_session_id") {
                v if !crate::edits::py_truthy_pub(v) => None,
                Some(Value::Number(n)) if n.is_i64() => n.as_i64(),
                Some(Value::String(s)) if s.bytes().all(|c| c.is_ascii_digit()) => s.parse().ok(),
                _ => return None,
            };
            let sql = format!("SELECT content FROM facts WHERE world_id = ?1{} ORDER BY created_at", if gs.is_some() { " AND game_session_id = ?2" } else { "" });
            let mut st = db.prepare_cached(&sql).ok()?;
            let rows: Vec<Option<String>> = match gs {
                Some(g) => st.query_map(rusqlite::params![wid, g], |r| r.get(0)).ok()?.filter_map(Result::ok).collect(),
                None => st.query_map([wid], |r| r.get(0)).ok()?.filter_map(Result::ok).collect(),
            };
            if rows.is_empty() {
                return refuse(StatusCode::BAD_REQUEST, &format!("No facts logged yet{}.", if gs.is_some() { " for that session" } else { "" }));
            }
            let content = rows.into_iter().map(|f| format!("- {}", f.unwrap_or_else(|| "None".into()))).collect::<Vec<_>>().join("\n");
            let instruction = text("instruction")?;
            let model = { let m = text("model")?; if m.is_empty() { surface_default(cfg, "assist")? } else { m } };
            let think = crate::edits::py_truthy_pub(b.get("think"));
            let use_rag = crate::edits::py_truthy_pub(b.get("use_rag")) && p.is_gm;
            let (rag_e, rag_n) = (body_int(b.get("rag_entity_limit")).ok()?, body_int(b.get("rag_notes_limit")).ok()?);
            if rag_e.is_some_and(|v| v < 0) || rag_n.is_some_and(|v| v < 0) { return None; }
            let lore = if use_rag {
                crate::retrieval::build_rag_context(&db, wid, &content, rag_e.unwrap_or(DEFAULT_RAG_ENTITY_LIMIT), rag_n.unwrap_or(DEFAULT_RAG_NOTES_LIMIT), &[])?
            } else { String::new() };
            let bk = backend(&db)?;
            let model = if model.is_empty() { bk.model.clone() } else { model };
            match assist_prompt("folk_tale", &content, "", &instruction, "") {
                Ok((system, user)) => {
                    let extra = assist_options(&bk, think);
                    SyncAi::FolkTale(Assist { backend: bk, op: "folk_tale".into(), model, system: with_world_context(&system, &lore), user, think, extra })
                }
                Err(Some(m)) => SyncAi::Refuse(StatusCode::BAD_REQUEST, m),
                Err(None) => return None,
            }
        }
        _ => return None,
    };
    Some((plan, p.user_id))
}

async fn answer_sync(plan: SyncAi) -> Response<Body> {
    let failed = |t: &str| t.starts_with("[AI ") || t.starts_with("[empty response");
    let ok = |v: Value| crate::edits::json_response(&v).unwrap_or_else(|| Response::new(Body::empty()));
    let err = |code: StatusCode, m: String| Response::builder().status(code).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": m})))).unwrap();
    let model_or = |b: &Backend, m: &str| if m.is_empty() { b.model.clone() } else { m.to_string() };
    match plan {
        SyncAi::Refuse(code, m) => err(code, m),
        SyncAi::Expand { b, model, notes, think, instr } => {
            let mut system = recap_text("_EXPAND_NOTES_SYSTEM");
            if !instr.is_empty() { system = format!("{system}\n\nAdditional instructions from the GM (follow these too): {instr}"); }
            let opts = assist_options(&b, think);
            let recap = generate_chat(&b, &model_or(&b, &model), &system, &[json!({"role": "user", "content": notes})], think, &opts).await;
            ok(json!({"recap": recap}))
        }
        SyncAi::Condense { b, model, recap, think, extra, min_t, max_t, strictness } => {
            let out = condense(&b, &recap, &model_or(&b, &model), think, &extra, min_t, max_t, "", false, &strictness).await;
            ok(json!({"recap": out}))
        }
        SyncAi::Transcript { b, model, transcript, think, instr, echo } => {
            let recap = summarize_transcript(&b, &transcript, &model_or(&b, &model), &instr, think, "", false, &RecapLength::none(), None, &|_, _| {}, &|_| {}).await;
            let f = failed(&recap);
            // summarize-transcript adds recap_failed; the live-transcript route answers the two fields alone
            if echo { ok(json!({"transcript": transcript, "recap": recap, "recap_failed": f})) } else { ok(json!({"transcript": transcript, "recap": recap})) }
        }
        SyncAi::FromFacts { b, model, facts, think, instr } => {
            let recap = summarize_facts(&b, &facts, &model_or(&b, &model), &instr, think, None, None, "guideline", "").await;
            let f = failed(&recap);
            ok(json!({"recap": recap, "recap_failed": f}))
        }
        SyncAi::Facts { b, model, text, think, lore, extra } => match parse_facts(&b, &text, &model_or(&b, &model), think, &lore, &extra, |_, _| {}).await {
            Ok(facts) => ok(json!({"facts": facts})),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        },
        SyncAi::Compact { b, model, history, think } => {
            let summary = if history.is_empty() { String::new() } else {
                generate_chat(&b, &model, &recap_text("_COMPACT_CHAT_SYSTEM"), &[json!({"role": "user", "content": history})], think, &assist_options(&b, think)).await
            };
            if failed(&summary) { err(StatusCode::BAD_GATEWAY, format!("Compaction failed: {summary}")) } else { ok(json!({"summary": summary})) }
        }
        SyncAi::EntityText { b, text, hint, batch } => match entity_from_text(&b, &text, &hint, batch).await {
            Ok(v) => ok(v),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        },
        SyncAi::NpcSpeak(n) => npc_speak(*n).await,
        SyncAi::Fut(f) => f.await,
        SyncAi::BulkParse { b, instruction } => {
            let schema = json!({"type": "object", "properties": {"understood": {"type": "boolean"}, "find": {"type": "string"}, "replace": {"type": "string"},
                "note": {"type": "string"}}, "required": ["understood"]});
            let model = b.model.clone();
            let msgs = [json!({"role": "system", "content": recap_text("_FIND_REPLACE_SYSTEM")}), json!({"role": "user", "content": instruction})];
            match chat_with_schema(&b, &model, &msgs, false, &schema).await {
                Err(e) => err(StatusCode::BAD_GATEWAY, e),
                Ok(reply) => match serde_json::from_str::<Value>(&reply) {
                    Ok(Value::Object(o)) => {
                        let find = reply_str(o.get("find"));
                        let understood = crate::edits::py_truthy_pub(o.get("understood")) && !find.is_empty();
                        ok(json!({"understood": understood, "find": find, "replace": reply_str(o.get("replace")), "note": reply_str(o.get("note"))}))
                    }
                    _ => err(StatusCode::BAD_GATEWAY, "The model returned malformed JSON — try again or switch models.".into()),
                },
            }
        }
        SyncAi::ClipTranscript { cfg, b, table, id, path, model } => {
            let text = match crate::stt::one_file(&b, &path, &model).await {
                Ok(t) => crate::stt::collapse_repeats(&t),
                Err(e) => return err(StatusCode::BAD_REQUEST, e.message),
            };
            if text.is_empty() {
                return err(StatusCode::BAD_REQUEST, "Speech-to-text finished this clip but found no speech in it.".into());
            }
            let saved = tokio::task::spawn_blocking(move || {
                let db = crate::writes::open(&cfg)?;
                crate::orm::update(&db, table, id, &[("transcript", rusqlite::types::Value::Text(text))])
            }).await.ok().flatten();
            match saved {
                Some(_) => ok(json!({"ok": true})),
                None => Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                    .header("x-nd-served-by", "gateway").body(Body::from("Internal Server Error")).unwrap(),
            }
        }
        SyncAi::RecapSong { cfg, b, wid, gs_id, title, lyrics, spoken, model, voice, instructions, language, name, visible } => {
            let (audio, ctype) = match crate::tts::speech(&b, &spoken, &model, &voice, &instructions, &language).await {
                Ok(a) => a,
                Err((code, m)) => return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), format!("Unsloth Studio TTS: {m}")),
            };
            let crash = || Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .header("x-nd-served-by", "gateway").body(Body::from("Internal Server Error")).unwrap();
            let Some(url) = crate::tts::save(&cfg, &audio, "song", crate::tts::audio_extension(&ctype)) else { return crash() };
            let cut = |s: &str, n: usize| s.chars().take(n).collect::<String>();
            let name = { let n = cut(&name, 256); if n.is_empty() { cut(&format!("Song: {title}"), 256) } else { n } };
            let (y, mo, d, ..) = nd_render::pyvalue::local_civil(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64);
            let description = cut(&format!("Performed lyrics for {title} ({}, {y:04}-{mo:02}-{d:02})", if model.is_empty() { "TTS" } else { &model }), 512);
            let answer = tokio::task::spawn_blocking(move || -> Option<Value> {
                use rusqlite::types::Value as Sql;
                let db = crate::writes::open(&cfg)?;
                let cid = crate::orm::insert(&db, "audio_clips", &[("world_id", Sql::Integer(wid)), ("name", Sql::Text(name)), ("description", Sql::Text(description)),
                    ("file_url", Sql::Text(url)), ("visible_to_players", Sql::Integer(visible as i64)), ("transcript", Sql::Text(lyrics))])?;
                // _attach (room was checked before the speech)
                let gs = db.query_row("SELECT * FROM game_sessions WHERE id = ?1", [gs_id], |r| crate::layout::row_map(r)).ok()?;
                let mut ids = crate::edits::sm_clip_ids(&gs)?;
                if !ids.contains(&cid) {
                    ids.push(cid);
                    let ids: Vec<Value> = ids.iter().take(50).map(|i| json!(i)).collect();
                    crate::orm::update(&db, "game_sessions", gs_id, &[("recap_audio_json", Sql::Text(nd_render::py_dumps(&Value::Array(ids))))])?;
                }
                let clip = db.query_row("SELECT * FROM audio_clips WHERE id = ?1", [cid], |r| crate::layout::row_map(r)).ok()?;
                let Value::Object(mut out) = crate::edits::sm_panel_db(&db, gs_id)? else { return None };
                out.insert("clip".into(), crate::edits::sm_audio_dict(&clip));
                Some(Value::Object(out))
            }).await.ok().flatten();
            match answer { Some(v) => ok(v), None => crash() }
        }
        SyncAi::Tts { cfg, b, wid, text, model, voice, instructions, language, name, description, body_model } => {
            let (audio, ctype) = match crate::tts::speech(&b, &text, &model, &voice, &instructions, &language).await {
                Ok(a) => a,
                Err((code, m)) => return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), format!("Unsloth Studio TTS: {m}")),
            };
            let Some(url) = crate::tts::save(&cfg, &audio, "tts", crate::tts::audio_extension(&ctype)) else {
                return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error".into());
            };
            let cut = |s: &str, n: usize| crate::edits::py_strip_pub(s).chars().take(n).collect::<String>();
            let name = { let n = cut(&name, 80); if n.is_empty() { format!("TTS {}", crate::tts::hh_mm()) } else { n } };
            let description = { let d = cut(&description, 200); if d.is_empty() { format!("Generated speech ({body_model})") } else { d } };
            let (n2, u2) = (name.clone(), url.clone());
            let id = tokio::task::spawn_blocking(move || {
                let db = crate::writes::open(&cfg)?;
                crate::orm::insert(&db, "audio_clips", &[("world_id", rusqlite::types::Value::Integer(wid)), ("name", rusqlite::types::Value::Text(n2)),
                    ("description", rusqlite::types::Value::Text(description)), ("file_url", rusqlite::types::Value::Text(u2)), ("visible_to_players", rusqlite::types::Value::Integer(0))])
            }).await.ok().flatten();
            match id {
                Some(id) => ok(json!({"id": id, "name": name, "file_url": url, "bytes": audio.len()})),
                None => err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error".into()),
            }
        }
        SyncAi::Images { b, images, hint, character } => match draft_from_images(&b, &images, &hint, character).await {
            Ok(v) => ok(v),
            Err(e) => err(StatusCode::BAD_GATEWAY, e),
        },
        SyncAi::Generate { b, prompt } => {
            let result = generate_chat(&b, &b.model, &recap_text("_SYSTEM"), &[json!({"role": "user", "content": prompt})], false, &Map::new()).await;
            ok(json!({"result": result}))
        }
        SyncAi::Rewrite { b, how, text } => {
            let system = "You rewrite short passages of tabletop role-playing game notes. Follow the instruction exactly. Keep the same language, the same point of view and any markdown. Never add [gmonly], [spoiler] or other bracket tags. Reply with ONLY the rewritten passage - no preface, no quotes, no explanation.";
            let mut opts = Map::new();
            opts.insert("temperature".into(), json!(0.7));
            let out = generate_chat(&b, &b.model, system, &[json!({"role": "user", "content": format!("Instruction: {how}\n\nPassage:\n{text}")})], false, &opts).await;
            let out = crate::edits::py_strip_pub(&out);
            if out.is_empty() || out.starts_with("[AI ") || out.starts_with("[empty response") || out.chars().count() > 8000 {
                return err(StatusCode::BAD_GATEWAY, "The AI gave no usable answer.".into());
            }
            ok(json!({"text": out}))
        }
        SyncAi::Chat { b, model, system, messages, options } => {
            let result = generate_chat(&b, &model, &system, &messages, false, &options).await;
            ok(json!({"result": result}))
        }
        SyncAi::FolkTale(a) => {
            let text = clean_degenerate(&generate_chat(&a.backend, &a.model, &a.system, &[json!({"role": "user", "content": a.user})], a.think, &a.extra).await);
            if failed(&text) { err(StatusCode::BAD_GATEWAY, text) } else { ok(json!({"op": a.op, "mode": "text", "text": text, "model": a.model})) }
        }
    }
}

/// The blocking recap / facts routes: the answer (or a background task's 202), None for what stays Python's
pub async fn sync_ai(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let background = crate::tasks::wants_background(&headers);
    let (path, h) = (uri.path().to_string(), headers.clone());
    let (plan, uid) = tokio::task::spawn_blocking(move || sync_ai_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    if background {
        return Some(crate::tasks::start(uid, &path, &h, answer_sync(plan)));
    }
    Some(answer_sync(plan).await)
}

/// `_read_import_images` and the two image-to-draft routes: a GM or assistant, the `files` parts checked as Python does
fn images_plan(db: &rusqlite::Connection, p: &crate::layout::PageCtx, headers: &HeaderMap, body: &[u8], character: bool) -> Option<SyncAi> {
    if !(p.is_gm || p.role.as_deref() == Some("assistant")) {
        return None;
    }
    let (form, files) = crate::form::parse_multipart(headers, body)?;
    let hint = form.get("hint").unwrap_or("").to_string();
    let files: Vec<_> = files.into_iter().filter(|f| f.name == "files").collect();
    if files.is_empty() {
        return None; // File(...) missing: Python's 422
    }
    let refuse = |m: String| Some(SyncAi::Refuse(StatusCode::BAD_REQUEST, m));
    if files.len() > MAX_VISION_IMPORT_IMAGES {
        return refuse(format!("Too many images — limit is {MAX_VISION_IMPORT_IMAGES} per request."));
    }
    let max: usize = match std::env::var("MAX_AI_ATTACHMENT_BYTES") { Ok(v) => v.trim().parse().ok()?, Err(_) => 25 * 1024 * 1024 };
    let mut images = vec![];
    for f in files {
        let base = f.filename.rsplit('/').next().unwrap_or("");
        let ext = base.rfind('.').filter(|&i| i > 0 && i < base.len() - 1).map(|i| base[i..].to_lowercase()).unwrap_or_default();
        if ![".png", ".jpg", ".jpeg", ".gif", ".webp"].contains(&ext.as_str()) {
            return refuse(format!("\"{}\" is not a supported image type.", f.filename));
        }
        if f.data.len() > max {
            return refuse(format!("\"{}\" is too large (limit {} MB).", f.filename, max / (1024 * 1024)));
        }
        images.push(f.data);
    }
    Some(SyncAi::Images { b: backend(db)?, images, hint, character })
}

pub(crate) struct NpcSpeak {
    cfg: std::sync::Arc<Config>,
    b: Backend,
    wid: i64,
    uid: i64,
    is_gm: bool,
    eid: i64,
    index: usize,
    text: String,
    /// the message's audio already (no synthesis unless `regenerate`)
    audio_url: String,
    regenerate: bool,
    /// the cached hint (None: derive it from `card`)
    cached_hint: Option<String>,
    card: String,
}

const VOICE_HINT_SYSTEM: &str = "You write text-to-speech voice directions. Given a character sheet, output ONE concise instruction sentence (at most ~30 words) describing how this character should sound when speaking: apparent age, pitch, pace, texture/roughness, accent only if the sheet clearly implies one, and overall attitude. Base it strictly on the sheet; where the sheet is silent, choose something plain and neutral. Output ONLY the instruction itself — no quotes, no preamble, no explanation.";
const MAX_SPEAK_CHARS: usize = 4000;

/// `npc_talk_speak`'s first phase: the checks, the stored text and the voice card
fn npc_speak_plan(cfg: &Config, db: &rusqlite::Connection, p: &crate::layout::PageCtx, eid: i64, b: &Map<String, Value>) -> Option<SyncAi> {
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
    let Some(Value::Number(n)) = b.get("index") else { return None };
    let index = n.as_i64()?;
    let regenerate = match b.get("regenerate") { None => false, Some(Value::Bool(t)) => *t, _ => return None };
    let visible = if p.is_gm { "" } else { " AND (e.visible_to_players IS NOT 0 OR e.id IN (SELECT entity_id FROM entity_player_access WHERE user_id = ?3))" };
    let mut st = db.prepare_cached(&format!("SELECT e.* FROM entities e WHERE e.id = ?1 AND e.world_id = ?2{visible}")).ok()?;
    let npc = if p.is_gm { st.query_row(rusqlite::params![eid, wid], |r| crate::layout::row_map(r)) } else { st.query_row(rusqlite::params![eid, wid, p.user_id], |r| crate::layout::row_map(r)) }.ok()?;
    if !matches!(npc.get("kind").and_then(|k| k.as_str()), Some("character" | "creature" | "organization")) {
        return None;
    }
    let refuse = |code: StatusCode, m: String| Some(SyncAi::Refuse(code, m));
    let raw: Option<Option<String>> = db.query_row("SELECT messages_json FROM chat_sessions WHERE world_id = ?1 AND user_id = ?2 AND surface = 'npc' AND entity_id = ?3 ORDER BY id LIMIT 1",
        rusqlite::params![wid, p.user_id, eid], |r| r.get(0)).ok();
    let Some(raw) = raw else { return refuse(StatusCode::NOT_FOUND, "No conversation with this character yet — talk to them first".into()) };
    let raw = raw.filter(|r| !r.is_empty()).unwrap_or_else(|| "[]".into());
    let Ok(Value::Array(messages)) = serde_json::from_str::<Value>(&raw) else { return None };
    if index < 0 || index as usize >= messages.len() {
        return refuse(StatusCode::BAD_REQUEST, "No such message in your conversation".into());
    }
    let Value::Object(m) = &messages[index as usize] else { return None };
    if m.get("role").and_then(|r| r.as_str()) != Some("assistant") {
        return refuse(StatusCode::BAD_REQUEST, "Only the character's replies can be spoken".into());
    }
    let text = match m.get("content") { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(Value::String(c)) => crate::edits::py_strip_pub(c), _ => return None };
    if text.is_empty() {
        return refuse(StatusCode::BAD_REQUEST, "That reply has no text to speak".into());
    }
    let n = text.chars().count();
    if n > MAX_SPEAK_CHARS {
        return refuse(StatusCode::BAD_REQUEST, format!("That reply is too long to speak in one go ({n} chars — the cap is {MAX_SPEAK_CHARS})"));
    }
    let audio_url = match m.get("audio") { v if !crate::edits::py_truthy_pub(v) => String::new(), Some(Value::String(a)) => a.clone(), _ => return None };
    let cached_hint = if regenerate { None } else {
        db.query_row("SELECT instructions FROM entity_voice_hints WHERE entity_id = ?1", [eid], |r| r.get::<_, Option<String>>(0)).ok().flatten()
            .map(|h| crate::edits::py_strip_pub(&h)).filter(|h| !h.is_empty())
    };
    // _voice_card: the public card ([gmonly] stripped for everyone)
    let f = |k: &str| npc.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let clean = |t: &str| nd_perm::gmonly::strip_gm_only(t, None, nd_render::now_minute()).map(|t| crate::edits::py_strip_pub(&t));
    let kind = { let k = f("kind"); let k = if k.is_empty() { "character".to_string() } else { k };
        let mut c = k.chars(); c.next().map(|h| h.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default() };
    let mut lines = vec![format!("{kind}: {}", f("name"))];
    if !f("subtype").is_empty() { lines.push(format!("Subtype: {}", f("subtype"))); }
    if !f("tags").is_empty() { lines.push(format!("Tags: {}", f("tags"))); }
    let summary = clean(&f("summary"))?;
    if !summary.is_empty() { lines.push(format!("Summary: {summary}")); }
    let personality = clean(&f("roleplay_personality"))?;
    if !personality.is_empty() { lines.push(format!("How they speak (GM direction):\n{}", personality.chars().take(4000).collect::<String>())); }
    let body = clean(&f("body"))?;
    if !body.is_empty() { lines.push(format!("Sheet excerpt:\n{}", body.chars().take(1200).collect::<String>())); }
    Some(SyncAi::NpcSpeak(Box::new(NpcSpeak { cfg: std::sync::Arc::new(cfg.clone()), b: backend(db)?, wid, uid: p.user_id, is_gm: p.is_gm, eid, index: index as usize,
        text, audio_url, regenerate, cached_hint, card: lines.join("\n") })))
}

/// `npc_talk_speak`'s network phases: the hint (cached or derived and stored), the speech, the link patched into the message
async fn npc_speak(n: NpcSpeak) -> Response<Body> {
    let err = |code: StatusCode, m: &str| Response::builder().status(code).header(header::CONTENT_TYPE, "application/json").header("x-nd-served-by", "gateway")
        .body(Body::from(nd_render::py_dumps_compact(&json!({"detail": m})))).unwrap();
    let crash = || Response::builder().status(StatusCode::INTERNAL_SERVER_ERROR).header(header::CONTENT_TYPE, "text/plain; charset=utf-8").header("x-nd-served-by", "gateway")
        .body(Body::from("Internal Server Error")).unwrap();
    let mut audio_url = n.audio_url.clone();
    let mut hint = String::new();
    if n.regenerate || audio_url.is_empty() {
        hint = match n.cached_hint.clone() {
            Some(h) => h,
            None => {
                let model = surface_default(&n.cfg, "ask_ai").unwrap_or_default();
                let m = if model.is_empty() { n.b.model.clone() } else { model.clone() };
                let mut opts = Map::new();
                opts.insert("num_predict".into(), json!(120));
                let raw = generate_chat(&n.b, &m, VOICE_HINT_SYSTEM, &[json!({"role": "user", "content": n.card})], false, &opts).await;
                let first = crate::edits::py_strip_pub(crate::edits::py_strip_pub(&raw).split('\n').next().unwrap_or(""));
                let mut h = crate::edits::py_strip_pub(first.trim_matches(|c| matches!(c, '"' | '“' | '”' | '\'')));
                if h.to_lowercase().starts_with("voice:") {
                    h = crate::edits::py_strip_pub(&h.chars().skip(6).collect::<String>());
                }
                if h.chars().count() > 400 {
                    let cut: String = h.chars().take(400).collect();
                    h = cut.rsplit_once(' ').map(|(a, _)| a.to_string()).unwrap_or(cut);
                }
                let (cfg, eid, wid, h2) = (n.cfg.clone(), n.eid, n.wid, h.clone());
                let saved = tokio::task::spawn_blocking(move || {
                    let db = crate::writes::open(&cfg)?;
                    use rusqlite::types::Value as Sql;
                    let exists = db.query_row("SELECT 1 FROM entity_voice_hints WHERE entity_id = ?1", [eid], |_| Ok(())).is_ok();
                    if exists {
                        db.execute("UPDATE entity_voice_hints SET instructions = ?1, model = ?2 WHERE entity_id = ?3", rusqlite::params![h2, model, eid]).ok()?;
                    } else {
                        crate::orm::insert(&db, "entity_voice_hints", &[("entity_id", Sql::Integer(eid)), ("world_id", Sql::Integer(wid)), ("instructions", Sql::Text(h2)), ("model", Sql::Text(model))])?;
                    }
                    Some(())
                }).await.ok().flatten();
                if saved.is_none() {
                    return crash();
                }
                h
            }
        };
        let (t_model, t_voice, _, t_lang) = crate::tts::prefs(&n.cfg);
        let (audio, ctype) = match crate::tts::speech(&n.b, &n.text, &t_model, &t_voice, &hint, &t_lang).await {
            Ok(x) => x,
            // Python's tts() raises Studio's own status and message; say why instead of a bare 500
            Err((code, m)) => return err(StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY), &m),
        };
        let ext = crate::tts::audio_extension(&ctype);
        let Some(dir) = n.cfg.db_path.parent().map(|d| d.join("uploads").join("npc-talk")) else { return crash() };
        let name = format!("npc{}-u{}-m{}{ext}", n.eid, n.uid, n.index);
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(&name), &audio)).is_err() {
            return crash();
        }
        audio_url = format!("/uploads/npc-talk/{name}");
    }
    let (cfg, wid, uid, eid, index, url) = (n.cfg.clone(), n.wid, n.uid, n.eid, n.index, audio_url.clone());
    let patched = tokio::task::spawn_blocking(move || -> Result<(), (StatusCode, &'static str)> {
        let db = crate::writes::open(&cfg).ok_or((StatusCode::INTERNAL_SERVER_ERROR, ""))?;
        let row: Option<(i64, Option<String>)> = db.query_row("SELECT id, messages_json FROM chat_sessions WHERE world_id = ?1 AND user_id = ?2 AND surface = 'npc' AND entity_id = ?3 ORDER BY id LIMIT 1",
            rusqlite::params![wid, uid, eid], |r| Ok((r.get(0)?, r.get(1)?))).ok();
        let (id, raw) = row.ok_or((StatusCode::NOT_FOUND, "Conversation disappeared while speaking"))?;
        let raw = raw.filter(|r| !r.is_empty()).unwrap_or_else(|| "[]".into());
        let Ok(Value::Array(mut current)) = serde_json::from_str::<Value>(&raw) else { return Err((StatusCode::INTERNAL_SERVER_ERROR, "")) };
        let ok = current.get(index).and_then(|m| m.get("role")).and_then(|r| r.as_str()) == Some("assistant");
        if !ok {
            return Err((StatusCode::CONFLICT, "Conversation changed while speaking — try again"));
        }
        current[index]["audio"] = json!(url);
        use rusqlite::types::Value as Sql;
        crate::orm::update(&db, "chat_sessions", id, &[("messages_json", Sql::Text(nd_render::py_dumps(&Value::Array(current))))]).ok_or((StatusCode::INTERNAL_SERVER_ERROR, ""))?;
        Ok(())
    }).await.unwrap_or(Err((StatusCode::INTERNAL_SERVER_ERROR, "")));
    match patched {
        Err((StatusCode::INTERNAL_SERVER_ERROR, _)) => crash(),
        Err((code, m)) => err(code, m),
        Ok(()) => {
            let mut out = json!({"audio_url": audio_url});
            if n.is_gm {
                out["voice_hint"] = json!(if hint.is_empty() { "(cached earlier)".to_string() } else { hint });
            }
            crate::edits::json_response(&out).unwrap_or_else(crash)
        }
    }
}

/// session_audio.SONG_STYLES (the first is the default)
const SONG_STYLES: [(&str, &str); 7] = [
    ("folk song", "a warm, unhurried folk ballad"),
    ("sea shanty", "a rousing sea shanty with a strong, steady beat, as if sung by a crew hauling rope"),
    ("ballad", "a slow, sorrowful ballad"),
    ("lament", "a quiet, mournful lament"),
    ("drinking song", "a rowdy, cheerful tavern drinking song"),
    ("lullaby", "a soft, gentle lullaby"),
    ("hymn", "a solemn, resonant hymn"),
];

/// `lyrics_for_speech`: no markdown marks or [chorus]-style directions, verses apart by single blank lines
fn lyrics_for_speech(text: &str) -> String {
    use std::sync::OnceLock;
    static RE: OnceLock<[regex::Regex; 5]> = OnceLock::new();
    let re = RE.get_or_init(|| [
        regex::Regex::new(r"(?m)^\s{0,3}#{1,6}\s*").unwrap(),
        regex::Regex::new(r"(?i)\[[^\]\n]{0,40}\]|\([^)\n]{0,40}(?:chorus|repeat|x\d)[^)\n]{0,20}\)").unwrap(),
        regex::Regex::new(r"(\*\*|__|\*|_|`)").unwrap(),
        regex::Regex::new(r"[ \t]+\n").unwrap(),
        regex::Regex::new(r"\n{3,}").unwrap(),
    ]);
    let t = re[0].replace_all(text, "");
    let t = re[1].replace_all(&t, "");
    let t = re[2].replace_all(&t, "");
    let t = re[3].replace_all(&t, "\n");
    let t = re[4].replace_all(&t, "\n\n");
    crate::edits::py_strip_pub(&t)
}

/// `GET /api/live-jobs`: Python's answer with the gateway's tasks ("t:") and in-memory jobs ("m:") added, running first, then newest
pub async fn live_jobs_list(cfg: std::sync::Arc<Config>, python: Response<Body>, uri: Uri, headers: HeaderMap) -> Response<Body> {
    let (parts, body) = python.into_parts();
    let bytes = body.collect().await.map(|c| c.to_bytes()).unwrap_or_default();
    let merged = match (parts.status.is_success(), serde_json::from_slice::<Value>(&bytes)) {
        (true, Ok(Value::Object(mut o))) => {
            let extra = tokio::task::spawn_blocking(move || {
                let mut rows = crate::runners::rows();
                if let Some(db) = crate::writes::open(&cfg) {
                    rows.extend(crate::tasks::page_rows(&db));
                    // Studio exports, audio runs and chat-model loads (the last 24 hours): GM only
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    if crate::layout::build(&db, &cfg, "GET", &uri, &headers, now).is_some_and(|p| p.is_gm) {
                        rows.extend(crate::studio_export::job_rows(&cfg));
                    }
                }
                rows
            }).await.unwrap_or_default();
            let mut all: Vec<Value> = o.get("jobs").and_then(|j| j.as_array()).cloned().unwrap_or_default();
            all.extend(extra);
            let rank = |r: &Value| match r["status"].as_str() { Some("running") => 0, Some("queued") => 1, _ => 2 };
            all.sort_by(|a, b| rank(a).cmp(&rank(b)).then(b["started"].as_f64().unwrap_or(0.0).total_cmp(&a["started"].as_f64().unwrap_or(0.0))));
            o.insert("jobs".into(), Value::Array(all));
            Some(nd_render::py_dumps_compact(&Value::Object(o)))
        }
        _ => None,
    };
    match merged {
        Some(b) => {
            let mut r = Response::from_parts(parts, Body::from(b));
            r.headers_mut().remove("content-length");
            r
        }
        None => Response::from_parts(parts, Body::from(bytes)),
    }
}

/// `POST /api/live-jobs/<key>/cancel|restart`, `DELETE /api/live-jobs/<key>` for what the gateway runs (None: Python's)
pub async fn live_job_action(cfg: std::sync::Arc<Config>, method: axum::http::Method, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let rest = uri.path().strip_prefix("/api/live-jobs/")?.to_string();
    let (key, action) = match (&method, rest.rsplit_once('/')) {
        (&axum::http::Method::POST, Some((k, a @ ("cancel" | "restart")))) => (k.to_string(), a.to_string()),
        (&axum::http::Method::DELETE, None) => (rest.clone(), "remove".to_string()),
        _ => return None,
    };
    let key = percent_encoding::percent_decode_str(&key).decode_utf8().ok()?.into_owned();
    let python_free = crate::config::python_free();
    let (kind, ident) = match key.split_once(':') {
        Some((k, i)) if matches!(k, "t" | "m" | "r") && !i.is_empty() => (k.to_string(), i.to_string()),
        _ if python_free => return Some(crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Unknown job")), // `_split`
        _ => return None,
    };
    if !(ident.starts_with("gw") || kind == "r") {
        // no Python app behind this gateway: nothing else can be running, and Python's answers for "not there" are these
        if python_free && kind != "r" {
            let msg = match action.as_str() {
                "cancel" => "That job is not running any more.",
                "restart" => "That job cannot be restarted (it is still running, or the server no longer has it).",
                _ => "Cancel it first, or it is already gone.",
            };
            let ok = tokio::task::spawn_blocking({
                let (cfg, method, uri, headers) = (cfg.clone(), method.clone(), uri.clone(), headers.clone());
                move || {
                    let db = crate::writes::open(&cfg)?;
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
                    let p = crate::layout::build(&db, &cfg, method.as_str(), &uri, &headers, now)?;
                    let w = p.world.as_ref()?;
                    (crate::pages::edit_level(&p, w, "background_jobs") == Some(true)).then_some(())
                }
            }).await.ok().flatten().is_some();
            return ok.then(|| crate::ai_more::detail(axum::http::StatusCode::BAD_REQUEST, msg));
        }
        return None;
    }
    tokio::task::spawn_blocking(move || {
        let db = crate::writes::open(&cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, method.as_str(), &uri, &headers, now)?;
        let w = p.world.as_ref()?;
        if crate::pages::edit_level(&p, w, "background_jobs") != Some(true) {
            return None;
        }
        match kind.as_str() {
            "m" => crate::runners::action(&ident, &action),
            "t" => crate::tasks::page_action(&ident, &action),
            // a bulk rename this process works on: its cancel (restart and remove are Python's: it reads the row)
            "r" => {
                let Ok(id) = ident.parse::<i64>() else { return Some(crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Unknown job")) };
                match action.as_str() {
                    "cancel" => crate::media_rename::cancel(&cfg, &p, id).or_else(|| {
                        // nothing of this process runs it: with no Python behind the gateway it is not running at all
                        if !crate::config::python_free() { return None; }
                        Some(match crate::media_rename::exists(&cfg, &p, id) {
                            true => crate::ai_more::detail(axum::http::StatusCode::BAD_REQUEST, "That job is not running any more."),
                            false => crate::ai_more::detail(axum::http::StatusCode::NOT_FOUND, "Unknown job"),
                        })
                    }),
                    "restart" if crate::config::python_free() => crate::media_rename::restart(cfg.clone(), &p, id),
                    "remove" if crate::config::python_free() => crate::media_rename::remove(&cfg, &p, id),
                    _ => None, // with Python behind: the row is read there
                }
            }
            _ => None,
        }
    }).await.ok().flatten()
}

/// `POST /api/media-rename/runs/<id>/cancel` for a run the gateway works on
pub async fn media_run_cancel(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap) -> Option<Response<Body>> {
    let id: i64 = uri.path().strip_prefix("/api/media-rename/runs/")?.strip_suffix("/cancel")?.parse().ok()?;
    tokio::task::spawn_blocking(move || {
        let db = crate::writes::open(&cfg)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &cfg, "POST", &uri, &headers, now)?;
        let w = p.world.as_ref()?;
        if !["audio", "video", "images"].iter().any(|s| crate::pages::edit_level(&p, w, s) == Some(true)) {
            return None;
        }
        crate::media_rename::cancel(&cfg, &p, id)
    }).await.ok().flatten()
}

/// The paths `sync_ai` serves
pub fn is_sync_ai(path: &str) -> bool {
    matches!(path, "/api/sessions/ai/expand-notes" | "/api/sessions/ai/condense-recap" | "/api/sessions/ai/summarize-transcript" | "/api/facts/parse" | "/api/facts/folk-tale"
        | "/api/ai/chat" | "/api/ai/chat/compact" | "/api/ai/generate/entity" | "/api/ai/generate/npc" | "/api/ai/generate/location" | "/api/ai/generate/quest"
        | "/api/ai/generate/entity-smart" | "/api/ai/entity-from-text" | "/api/ai/entities-from-text-batch" | "/api/ai/rewrite" | "/api/ai/character-from-images" | "/api/ai/entity-from-images" | "/api/ai/tts")
        || path == "/api/bulk-edit/parse"
        || crate::ai_more::serves(path)
        || (path.starts_with("/api/npc-talk/") && path.ends_with("/speak"))
        || ((path.starts_with("/audio/") || path.starts_with("/video/")) && path.ends_with("/transcribe"))
        || (path.starts_with("/api/sessions/") && path.ends_with("/recap-song"))
        || (path.starts_with("/api/sessions/") && (path.ends_with("/ai/summarize-live-transcript") || path.ends_with("/ai/summarize-from-facts"))
            && path.split('/').nth(3).is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())))
}

/// A `str` field of a Pydantic body read as given ("" when absent; None when not a string)
pub(crate) fn text_raw(b: &Map<String, Value>, k: &str) -> Option<String> {
    match b.get(k) { None => Some(String::new()), Some(Value::String(s)) => Some(s.clone()), Some(_) => None }
}


/// app/constants.py KINDS
fn entity_kinds() -> Vec<String> {
    nd_render::app::data()["entity_kinds"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

/// `str(x or "").strip()` for a field of a model's JSON reply
pub(crate) fn reply_str(v: Option<&Value>) -> String {
    match v {
        v if !crate::edits::py_truthy_pub(v) => String::new(),
        Some(Value::String(s)) => crate::edits::py_strip_pub(s),
        Some(Value::Bool(t)) => if *t { "True".into() } else { "False".into() },
        Some(other) => py_repr(other),
        None => String::new(),
    }
}

/// `str(x)` of a parsed JSON value as Python prints it (lists and dicts as their repr)
pub(crate) fn py_repr(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(t) => if *t { "True".into() } else { "False".into() },
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
            let mut out = String::from(q);
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == q => { out.push('\\'); out.push(c); }
                    c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push(q);
            out
        }
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!("{{{}}}", o.iter().map(|(k, v)| format!("{}: {}", py_repr(&Value::String(k.clone())), py_repr(v))).collect::<Vec<_>>().join(", ")),
    }
}

/// `int(x)` for a field of a model's JSON reply (Err: Python's ValueError)
pub(crate) fn reply_int(v: &Value) -> Result<i64, ()> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)).ok_or(()),
        Value::Bool(t) => Ok(*t as i64),
        Value::String(s) => s.trim().parse::<i64>().map_err(|_| ()),
        _ => Err(()),
    }
}

/// One entity draft from a model's JSON (None: not a usable one)
fn entity_draft(item: &Value, kinds: &[String]) -> Option<Value> {
    let o = item.as_object()?;
    let kind = o.get("kind").and_then(|k| k.as_str()).filter(|k| kinds.iter().any(|x| x == k))?;
    let name = reply_str(o.get("name"));
    if name.is_empty() {
        return None;
    }
    Some(json!({"kind": kind, "subtype": reply_str(o.get("subtype")), "name": name, "summary": reply_str(o.get("summary")),
        "body": reply_str(o.get("body")), "tags": reply_str(o.get("tags")), "folder": reply_str(o.get("folder")),
        "visible_to_players": o.get("visible_to_players").map_or(true, |v| crate::edits::py_truthy_pub(Some(v)))}))
}

/// `parse_entity_from_text` / `parse_entities_batch_from_text`
async fn entity_from_text(b: &Backend, text: &str, hint: &str, batch: bool) -> Result<Value, String> {
    let kinds = entity_kinds();
    let entity_props = json!({"kind": {"type": "string", "enum": kinds}, "subtype": {"type": "string"}, "name": {"type": "string"},
        "summary": {"type": "string"}, "body": {"type": "string"}, "tags": {"type": "string"}, "folder": {"type": "string"},
        "visible_to_players": {"type": "boolean"}});
    let entity = json!({"type": "object", "properties": entity_props, "required": ["kind", "name"]});
    let model = b.model.clone();
    if !batch {
        let mut system = recap_text("_ENTITY_FROM_TEXT_SYSTEM");
        if !hint.is_empty() {
            system.push_str(&format!("\n\nThe GM has selected the kind \"{hint}\" — frame the entity as a {hint} (the kind field MUST be \"{hint}\"). The text is a short creative BRIEF, not source material: invent coherent, evocative, setting-neutral details consistent with it (names, history, hooks) instead of only extracting what is stated."));
        }
        let reply = chat_with_schema(b, &model, &[json!({"role": "system", "content": system}), json!({"role": "user", "content": text})], false, &entity).await?;
        let parsed: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
        return entity_draft(&parsed, &kinds).ok_or_else(|| "Could not turn that reply into an entity — try rephrasing or picking a shorter passage.".to_string());
    }
    let pc = json!({"type": "object", "properties": {"name": {"type": "string"}, "player_name": {"type": "string"}, "race": {"type": "string"},
        "char_class": {"type": "string"}, "level": {"type": "integer"}, "xp": {"type": "integer"}, "backstory": {"type": "string"}, "notes": {"type": "string"}},
        "required": ["name"]});
    let schema = json!({"type": "object", "properties": {"entities": {"type": "array", "items": entity}, "player_characters": {"type": "array", "items": pc}},
        "required": ["entities", "player_characters"]});
    // A long document is read in pieces: one reply cannot hold a hundred entities, and a small model loses the thread of a long input.
    // Each piece is a separate call; a piece the model cannot answer is skipped, and only when every piece fails is that an error.
    let chunks = split_doc_chunks(&text, BATCH_CHUNK_CHARS, BATCH_MAX_CHUNKS);
    let unusable = || "Could not extract anything usable from that text — try a shorter passage, or a different model.".to_string();
    let mut entities: Vec<Value> = Vec::new();
    let mut pcs: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let (mut answered, mut failed_chunks) = (0usize, 0usize);
    let mut last_err = unusable();
    for chunk in &chunks {
        let reply = match chat_with_schema(b, &model, &[json!({"role": "system", "content": recap_text("_ENTITIES_BATCH_SYSTEM")}), json!({"role": "user", "content": chunk})], false, &schema).await {
            Ok(r) => r,
            Err(e) => { failed_chunks += 1; last_err = e; continue; }
        };
        match batch_reply(&reply, &kinds) {
            Ok((es, ps)) => {
                answered += 1;
                for e in es {
                    let key = format!("{}|{}", e["kind"].as_str().unwrap_or(""), e["name"].as_str().unwrap_or("").to_lowercase());
                    if entities.len() < BATCH_MAX_ENTITIES && seen.insert(key) { entities.push(e); }
                }
                for p in ps {
                    let key = format!("pc|{}", p["name"].as_str().unwrap_or("").to_lowercase());
                    if pcs.len() < BATCH_MAX_ENTITIES && seen.insert(key) { pcs.push(p); }
                }
            }
            Err(e) => { failed_chunks += 1; last_err = e; }
        }
    }
    if answered == 0 {
        return Err(if chunks.len() > 1 { format!("{} (all {} pieces failed; last: {last_err})", unusable(), chunks.len()) } else { last_err });
    }
    let mut out = json!({"entities": entities, "player_characters": pcs, "chunks": chunks.len()});
    if failed_chunks > 0 {
        out["skipped_chunks"] = json!(failed_chunks);
    }
    Ok(out)
}

const BATCH_CHUNK_CHARS: usize = 6000;
const BATCH_MAX_CHUNKS: usize = 80;
const BATCH_MAX_ENTITIES: usize = 600;

/// One piece's reply: its entity and character drafts (Err: not a usable reply)
fn batch_reply(reply: &str, kinds: &[String]) -> Result<(Vec<Value>, Vec<Value>), String> {
    let unusable = || "Could not extract anything usable from that text — try a shorter passage, or a different model.".to_string();
    let parsed: Value = serde_json::from_str(reply).map_err(|_| unusable())?;
    let o = parsed.as_object().ok_or_else(unusable)?;
    let list = |k: &str| -> Result<Vec<Value>, String> {
        match o.get(k) {
            v if !crate::edits::py_truthy_pub(v) => Ok(vec![]),
            Some(Value::Array(a)) => Ok(a.iter().take(25).cloned().collect()),
            _ => Err(unusable()),
        }
    };
    let entities: Vec<Value> = list("entities")?.iter().filter_map(|i| entity_draft(i, kinds)).collect();
    let mut pcs = vec![];
    for item in list("player_characters")? {
        if let Some(d) = pc_draft(&item).map_err(|_| unusable())? {
            pcs.push(d);
        }
    }
    Ok((entities, pcs))
}

/// Cut a long text into pieces of at most `max` characters at the nicest boundary there is: before a heading, else at a blank line,
/// else at a line break (a single over-long line is cut hard). At most `limit` pieces; the rest of the text is dropped.
pub(crate) fn split_doc_chunks(text: &str, max: usize, limit: usize) -> Vec<String> {
    let text = text.trim();
    if text.chars().count() <= max {
        return if text.is_empty() { vec![] } else { vec![text.to_string()] };
    }
    // atoms: a heading starts a new atom; a blank line ends one
    let mut atoms: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        let heading = line.starts_with('#');
        if (heading || (line.trim().is_empty() && !cur.trim().is_empty())) && !cur.trim().is_empty() && (heading || cur.chars().count() > max / 8) {
            atoms.push(std::mem::take(&mut cur));
        }
        cur.push_str(line);
        cur.push('\n');
    }
    if !cur.trim().is_empty() {
        atoms.push(cur);
    }
    let mut chunks: Vec<String> = Vec::new();
    let mut piece = String::new();
    let mut push = |piece: &mut String, chunks: &mut Vec<String>| {
        let t = piece.trim();
        if !t.is_empty() { chunks.push(t.to_string()); }
        piece.clear();
    };
    for atom in atoms {
        let n = atom.chars().count();
        if n > max {
            push(&mut piece, &mut chunks);
            let chars: Vec<char> = atom.chars().collect();
            for part in chars.chunks(max) {
                let mut p: String = part.iter().collect();
                push(&mut p, &mut chunks);
            }
            continue;
        }
        if piece.chars().count() + n > max {
            push(&mut piece, &mut chunks);
        }
        piece.push_str(&atom);
    }
    push(&mut piece, &mut chunks);
    chunks.truncate(limit);
    chunks
}

#[cfg(test)]
mod chunk_tests {
    use super::split_doc_chunks;

    #[test]
    fn short_text_is_one_piece() {
        assert_eq!(split_doc_chunks("  hello  ", 100, 10), ["hello"]);
        assert!(split_doc_chunks("   ", 100, 10).is_empty());
    }

    #[test]
    fn pieces_stay_within_the_size_and_cut_at_headings() {
        let entry = |n: usize| format!("### Item {n}\n\n{}\n\n", "word ".repeat(30));
        let text: String = (0..40).map(entry).collect();
        let chunks = split_doc_chunks(&text, 1000, 100);
        assert!(chunks.len() > 5);
        for c in &chunks {
            assert!(c.chars().count() <= 1000, "{}", c.chars().count());
            assert!(c.starts_with("### Item"), "a piece starts at a heading: {}", &c[..20]);
        }
        let joined = chunks.join("\n");
        for n in 0..40 {
            assert!(joined.contains(&format!("### Item {n}\n")), "nothing is lost: {n}");
        }
    }

    #[test]
    fn a_single_huge_line_is_cut_and_the_limit_applies() {
        let chunks = split_doc_chunks(&"x".repeat(2500), 1000, 100);
        assert_eq!(chunks.iter().map(|c| c.len()).collect::<Vec<_>>(), [1000, 1000, 500]);
        assert_eq!(split_doc_chunks(&"x".repeat(2500), 1000, 2).len(), 2);
    }
}

/// One player-character draft from a model's JSON (Ok(None): skipped; Err: a number Python's int() refuses)
fn pc_draft(item: &Value) -> Result<Option<Value>, ()> {
    let Some(i) = item.as_object() else { return Ok(None) };
    let name = reply_str(i.get("name"));
    if name.is_empty() {
        return Ok(None);
    }
    let num = |k: &str, d: i64| -> Result<i64, ()> {
        let v = i.get(k).filter(|v| crate::edits::py_truthy_pub(Some(v)));
        if reply_str(v).is_empty() { return Ok(d); }
        reply_int(v.unwrap_or(&Value::Null))
    };
    Ok(Some(json!({"name": name, "player_name": reply_str(i.get("player_name")), "race": reply_str(i.get("race")), "char_class": reply_str(i.get("char_class")),
        "level": num("level", 1)?.clamp(1, 20), "xp": num("xp", 0)?.max(0), "backstory": reply_str(i.get("backstory")), "notes": reply_str(i.get("notes"))})))
}

/// `_b64_to_data_url`: the JPEG magic sniffed off the base64, png otherwise
fn image_data_url(data: &[u8]) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    let media = if b64.starts_with("/9j/") { "image/jpeg" } else { "image/png" };
    format!("data:{media};base64,{b64}")
}

/// `parse_character_from_images` / `parse_entity_from_images`: the photos on the user message as image_url parts
async fn draft_from_images(b: &Backend, images: &[Vec<u8>], hint: &str, character: bool) -> Result<Value, String> {
    let kinds = entity_kinds();
    let hint = crate::edits::py_strip_pub(hint);
    let (system, default_text) = if character {
        (recap_text("_CHARACTER_FROM_IMAGES_SYSTEM"), "Transcribe this character sheet.")
    } else {
        (recap_text("_ENTITY_FROM_IMAGES_SYSTEM"), "Read this document and draft a world entity from it.")
    };
    let mut parts = vec![json!({"type": "text", "text": if hint.is_empty() { default_text.to_string() } else { hint }})];
    parts.extend(images.iter().take(MAX_VISION_IMPORT_IMAGES).map(|d| json!({"type": "image_url", "image_url": {"url": image_data_url(d)}})));
    let schema = if character {
        json!({"type": "object", "properties": {"name": {"type": "string"}, "player_name": {"type": "string"}, "race": {"type": "string"},
            "char_class": {"type": "string"}, "level": {"type": "integer"}, "xp": {"type": "integer"}, "backstory": {"type": "string"}, "notes": {"type": "string"}},
            "required": ["name"]})
    } else {
        entity_schema(&kinds)
    };
    let model = b.model.clone();
    let reply = chat_with_schema(b, &model, &[json!({"role": "system", "content": system}), json!({"role": "user", "content": parts})], false, &schema).await?;
    let parsed: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
    if character {
        return pc_draft(&parsed).ok().flatten()
            .ok_or_else(|| "Could not read a character off that photo — try a clearer/closer picture, or a different model.".to_string());
    }
    entity_draft(&parsed, &kinds).ok_or_else(|| "Could not turn that photo into an entity — try a clearer/closer picture, or a different model.".to_string())
}

/// `parse_character_from_images`: a photo of a character sheet drafted into a character (the photos read by the model)
pub(crate) async fn draft_character_from_images(b: &Backend, images: &[Vec<u8>], hint: &str) -> Result<Value, String> {
    draft_from_images(b, images, hint, true).await
}

/// `ai.MAX_VISION_IMPORT_IMAGES`
const MAX_VISION_IMPORT_IMAGES: usize = 6;

/// `_entity_from_text_schema(kinds)`
fn entity_schema(kinds: &[String]) -> Value {
    json!({"type": "object", "properties": {"kind": {"type": "string", "enum": kinds}, "subtype": {"type": "string"}, "name": {"type": "string"},
        "summary": {"type": "string"}, "body": {"type": "string"}, "tags": {"type": "string"}, "folder": {"type": "string"},
        "visible_to_players": {"type": "boolean"}}, "required": ["kind", "name"]})
}

/// `POST /api/ai/entity-context` (app/routers/ai.py `ai_entity_context`): the per-question relevant
/// excerpt of ONE entity's own body, for the detail page's Ask AI panel. The ask-ai gate, then the
/// same entity view gate the page itself has (a player gets 404 for anything invisible), the body
/// [gmonly]-stripped for a non-GM, and `best_matching_excerpt` over it (4000 chars).
pub async fn entity_context(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let out = tokio::task::spawn_blocking(move || entity_context_plan(&cfg, &uri, &headers, &body)).await.ok()??;
    match out {
        Ok(v) => crate::edits::json_response(&v),
        Err(r) => Some(r),
    }
}

fn entity_context_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Result<Value, Response<Body>>> {
    let db = crate::writes::open(cfg)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let p = crate::layout::build(&db, cfg, "POST", uri, headers, now)?;
    eprintln!("EC: layout is_gm={} world={:?}", p.is_gm, p.world.as_ref().map(|w| w.get("slug").cloned()));
    if !p.is_gm {
        let w = p.world.as_ref()?;
        let on = |k: &str| crate::edits::py_truthy_pub(w.get(k));
        if !(on("players_can_ask_ai") || on("players_can_use_ai_chat")) {
            return None; // the 403 is Python's
        }
    }
    let Value::Object(b) = serde_json::from_slice::<Value>(body).ok()? else { return None };
    let id = b.get("entity_id").and_then(|v| v.as_i64())?;
    let (gate, _w) = match crate::apis::entity_gate(&db, &p, id)? {
        Ok(x) => x,
        Err(r) => return Some(Err(r)),
    };
    let query = match b.get("query") {
        Some(Value::String(t)) => crate::edits::py_strip_pub(t),
        _ => String::new(),
    };
    if query.is_empty() {
        return Some(Ok(json!({"context": ""})));
    }
    let raw = if p.is_gm {
        gate.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string()
    } else {
        let text = gate.get("body").and_then(|v| v.as_str()).unwrap_or("").to_string();
        nd_perm::gmonly::strip_gm_only(&text, Some(p.user_id), nd_render::now_minute())?
    };
    if raw.is_empty() {
        return Some(Ok(json!({"context": ""})));
    }
    let excerpt = crate::retrieval::best_matching_excerpt(&raw, &query, 4000)?;
    Some(Ok(json!({"context": excerpt})))
}

const KIY_SYSTEM_HEAD: &str = "You are the anonymous author of THE KING IN YELLOW \u{2014} a forbidden two-act play set in the mythical city of CARCOSA on the shores of the Lake of Hali beneath twin suns. Write the complete play now in proper theatrical script format. Every performance must be genuinely unique: different character names, different opening scene, different central mystery. The King in Yellow wears many masks.\n\nCanonical elements (use freely): Cassilda, Camilla, The Stranger (who may be Hastur), The Pallid Mask, Uoht, Thale, Aldones, the Yellow Sign, Carcosa, Lake of Hali, the Hyades, twin suns, black stars, the Phantom of Truth.\n\nThemes: identity erosion, forbidden knowledge, the horror of beauty, madness as revelation, the thin line between art and destruction.\n\nSTRUCTURE:\nACT I \u{2014} Appears to be a melancholy aristocratic drama. Foreshadows what is to come. Ends with a character beginning to read Act II aloud.\nACT II \u{2014} Reality unravels. Cosmic horror is revealed. Characters lose identity. The Yellow Sign manifests. There is no happy ending.\n\nSTRICT FORMAT \u{2014} each element on its own line:\n  ACT I\n  Scene 1\n  [Stage direction describing the setting]\n  CHARACTER NAME. Dialogue here.\n\nInspirations gathered from across the veil (weave these themes in subtly, do not quote):\n";

/// `POST /api/kiy/generate` (app/routers/lore_extras.py `kiy_generate`): the King in Yellow play, written live as a server-sent stream - web inspirations and two
/// style excerpts from the saved library in the prompt, the model's tokens as `{"token": ...}` frames (thinking dropped), then `[DONE]`. Random and
/// live, so it is answered here only without Python (ND_PYTHON_FREE), on a Studio back end. GM only.
pub async fn kiy_generate(cfg: std::sync::Arc<Config>, uri: Uri, headers: HeaderMap, body: bytes::Bytes) -> Option<Response<Body>> {
    let c = cfg.clone();
    let (backend_, requested, library) = tokio::task::spawn_blocking(move || -> Option<(Backend, String, Vec<(String, String)>)> {
        let db = crate::writes::open(&c)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        let p = crate::layout::build(&db, &c, "POST", &uri, &headers, now)?;
        if !p.is_gm {
            return None;
        }
        let requested = if body.iter().all(|b| b.is_ascii_whitespace()) {
            String::new()
        } else {
            match serde_json::from_slice::<Value>(&body).ok()? {
                Value::Object(o) => match o.get("model") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(m)) => m.clone(),
                    Some(_) => return None,
                },
                _ => return None,
            }
        };
        let path = c.db_path.parent()?.join("kiy_plays.json");
        let mut library = vec![];
        if let Some(t) = std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) {
            if t.contains("NaN") || t.contains("Infinity") || !crate::edits::plain_numbers(t.as_bytes()) {
                return None;
            }
            match serde_json::from_str::<Value>(&t) {
                Ok(Value::Array(a)) => {
                    for p in a {
                        library.push((p.get("title")?.as_str()?.to_string(), p.get("text")?.as_str()?.to_string()));
                    }
                }
                Ok(Value::Object(o)) if o.is_empty() => {}
                Ok(_) => return None,
                Err(_) => {}
            }
        }
        Some((backend(&db)?, requested, library))
    })
    .await
    .ok()??;
    let inspirations = crate::kiy::inspirations().await;
    let lines: Vec<String> = inspirations["inspirations"].as_array().map(|a| a.iter().map(|i| {
        format!("[{} \u{2014} {}]: {}", i["source"].as_str().unwrap_or(""), i["title"].as_str().unwrap_or(""), i["extract"].as_str().unwrap_or(""))
    }).collect()).unwrap_or_default();
    let block = if lines.is_empty() { "(no external inspirations retrieved \u{2014} draw from imagination alone)".to_string() } else { lines.join("\n") };
    let mut system = format!("{KIY_SYSTEM_HEAD}{block}");
    if !library.is_empty() {
        use rand::seq::SliceRandom;
        let picks: Vec<&(String, String)> = library.choose_multiple(&mut rand::thread_rng(), library.len().min(2)).collect();
        let parts: Vec<String> = picks.iter().map(|(t, x)| format!("--- excerpt from \"{t}\" ---\n{}\n---", crate::edits::py_strip_pub(&chead(x, 2500)))).collect();
        system.push_str(&format!("\n\nRetrieved style references from the play library (study the voice, rhythm, and structure \u{2014} do NOT copy plot or characters):\n{}", parts.join("\n\n")));
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
    tokio::spawn(async move {
        let model = match tokio::time::timeout(Duration::from_secs(10), resolve_model(&backend_, &requested)).await {
            Ok((m, _note)) => m,
            Err(_) => {
                let _ = tx.send(sse(&json!({"error": "AI backend did not answer the model check in time \u{2014} try again."}))).await;
                let _ = tx.send("data: [DONE]\n\n".into()).await;
                return;
            }
        };
        let (ptx, mut prx) = tokio::sync::mpsc::channel::<Piece>(64);
        let messages = vec![json!({"role": "user", "content": "Write the play. Begin with ACT I."})];
        tokio::spawn(async move { stream_chat_retrying(&backend_, &model, &system, &messages, false, &Map::new(), &ptx).await });
        loop {
            match tokio::time::timeout(HEARTBEAT, prx.recv()).await {
                Err(_) => {
                    if tx.send(": keep-alive\n\n".into()).await.is_err() {
                        return;
                    }
                }
                Ok(None) => break,
                Ok(Some(Piece::Thinking(_))) => {}
                Ok(Some(piece)) => {
                    let line = match piece {
                        Piece::Error(t) => sse(&json!({"error": t})),
                        Piece::Content(t) => sse(&json!({"token": t})),
                        Piece::Thinking(_) | Piece::Finish(_) | Piece::Note(_) => continue,
                    };
                    if tx.send(line).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = tx.send("data: [DONE]\n\n".into()).await;
    });
    Some(stream_response(rx))
}


// ── the live recording: POST /api/sessions/<id>/live-transcript/append (app/routers/sessions.py api_live_transcript_append) ──
// One recorded chunk: its raw audio is kept first (when "Save raw audio" is ticked), then it is transcribed and the text appended to the session's live
// transcript, once per (recording id, segment) - a retry of a chunk the server already committed adds nothing. Python-free image only.

const LIVE_AUDIO_EXTS: &[&str] = &[".mp3", ".ogg", ".oga", ".wav", ".m4a", ".flac", ".opus", ".webm", ".aac"];

fn live_inflight() -> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static M: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

fn live_stt_lock() -> &'static tokio::sync::Mutex<()> {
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
}
