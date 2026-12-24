//! Loading the CHAT model in Unsloth Studio with its memory settings, from nd-world: context length, KV-cache type, MoE experts on the CPU, drafter, slots.
//! These are what decide how much context fits on a 16 GB card. Each value is checked here (a typo'd value would otherwise reach Studio as a bare 422), a load
//! runs as a background operation (`studio_ops`, followed with `chat/op?id=`) because loading a large model takes minutes, and `chat/facts` reports what
//! Studio says it is really running with (effective KV type, the context it settled on, the expert-offload ceiling, why a drafter was dropped),
//! and `chat/saved` reads the launch settings the user saved for a model, which a load preset must not replace.
use crate::ai::Backend;
use crate::studio::send_for;
use crate::studio_export::{mark, now, persist, set};
use crate::Config;
use axum::body::Body;
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{json, Map, Value};
use std::sync::Arc;

fn bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::BAD_REQUEST, msg))
}

/// The load settings nd-world passes on (Studio's `LoadRequest`), checked. Absent = Studio's own choice.
pub fn chat_load_opts(src: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    let int = |k: &str, lo: i64, hi: i64| -> Result<Option<i64>, String> {
        match src.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
            Some(v) => v.as_i64().filter(|n| (lo..=hi).contains(n)).map(Some).ok_or(format!("{k} must be a whole number {lo}..{hi}")),
        }
    };
    for (k, lo, hi) in [("max_seq_length", 0i64, 4_194_304i64), ("gpu_layers", -1, 1024), ("n_cpu_moe", 0, 1024), ("spec_draft_n_max", 1, 16), ("n_parallel", 1, 8),
        ("n_ubatch", 32, 8192), ("ctx_checkpoints", 0, 256), ("cache_ram", -1, 1_048_576), ("reasoning_budget", -1, 2_147_483_647)] {
        if let Some(n) = int(k, lo, hi)? { out.insert(k.into(), json!(n)); }
    }
    let pick = |k: &str, allowed: &[&str], out: &mut Map<String, Value>| -> Result<(), String> {
        match src.get(k) {
            None | Some(Value::Null) => Ok(()),
            Some(Value::String(v)) if v.trim().is_empty() => Ok(()),
            Some(Value::String(v)) if allowed.contains(&v.trim()) => { out.insert(k.into(), json!(v.trim())); Ok(()) }
            Some(_) => Err(format!("{k} must be one of: {}", allowed.join(", "))),
        }
    };
    match src.get("reasoning_budget_message") {
        None | Some(Value::Null) => {}
        Some(Value::String(v)) if v.trim().is_empty() => {}
        // Studio's own limit (utils/reasoning_budget.py): one argv token, 8192 bytes, no NUL
        Some(Value::String(v)) if v.len() <= 8192 && !v.contains('\0') => { out.insert("reasoning_budget_message".into(), json!(v)); }
        Some(_) => return Err("reasoning_budget_message must be text of at most 8192 bytes".into()),
    }
    pick("cache_type_kv", &["f16", "bf16", "q8_0", "q4_0", "q4_1", "q5_0", "q5_1", "iq4_nl", "f32"], &mut out)?;
    pick("gpu_memory_mode", &["auto", "manual"], &mut out)?;
    pick("speculative_type", &["auto", "mtp", "dspark", "dflash", "ngram", "mtp+ngram", "off"], &mut out)?;
    for k in ["disable_vision", "use_saved_settings", "force_reload"] {
        match src.get(k) { None | Some(Value::Null) => {} Some(Value::Bool(b)) => { out.insert(k.into(), json!(b)); } Some(_) => return Err(format!("{k} must be true or false")) }
    }
    // the manual placement settings only mean something in manual mode, and the MoE offload needs a layer count
    let manual = out.get("gpu_memory_mode").and_then(Value::as_str) == Some("manual");
    if !manual && (out.contains_key("gpu_layers") || out.contains_key("n_cpu_moe")) {
        return Err("gpu_layers and n_cpu_moe need gpu_memory_mode = manual".into());
    }
    if out.contains_key("n_cpu_moe") && out.get("gpu_layers").and_then(Value::as_i64).unwrap_or(-1) < 0 {
        return Err("n_cpu_moe needs gpu_layers set to a number (0 or more)".into());
    }
    Ok(out)
}

/// What `chat/facts` passes on: the fields about memory, context and placement (Studio's `InferenceStatusResponse`, unsloth 2026.12.15)
const FACTS: [&str; 45] = ["active_model", "gguf_variant", "context_length", "requested_context_length", "max_context_length", "native_context_length", "context_length_enforced", "vram_fit_context_length", "context_sizing_reason",
    "cache_type_kv", "effective_cache_type_kv", "cache_type_kv_auto_stepped", "gpu_memory_mode", "gpu_layers", "n_layers", "n_cpu_moe", "n_moe_layers", "offloaded_layers", "offload_total_layers", "overflow_layers", "offload_overridden",
    "expert_cache_mib", "gpu_weights_mib", "host_weights_mib", "disk_table_mib", "cpu_fallback_reason", "mmproj_fallback_reason", "memory_warning", "speculative_type", "spec_draft_n_max", "spec_drafter_kind", "spec_fallback_reason",
    "parallel_slots", "requested_parallel_slots", "effective_n_ubatch", "requested_cache_ram", "requested_ctx_checkpoints", "requested_reasoning_budget", "reasoning_budget", "supports_reasoning", "reasoning_effort_levels", "is_vision", "resident_mib",
    "llama_cpp_prebuilt_stale", "llama_cpp_installed_tag"];

/// The sentence for a context Studio granted below the one asked for
fn lowered(want: i64, got: i64) -> Option<String> {
    (want > 0 && got > 0 && got < want).then(|| format!("Studio lowered the context to {got} tokens (you asked for {want}): take a smaller file or ask for less."))
}

/// What is worth a warning in the loaded model's status, in plain words
pub fn warnings(s: &Value) -> Vec<String> {
    let int = |k: &str| s.get(k).and_then(Value::as_i64).unwrap_or(0);
    let text = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("");
    let mut out = vec![];
    if text("active_model").is_empty() { return out; }
    let kv = if text("effective_cache_type_kv").is_empty() { text("cache_type_kv") } else { text("effective_cache_type_kv") };
    if kv == "q4_0" { out.push("The KV cache is q4_0: tool calls and long-range recall suffer. Load with q8_0.".to_string()); }
    let ctx = int("context_length");
    if let Some(l) = lowered(int("requested_context_length"), ctx) { out.push(l); }
    if ctx > 0 && ctx < 16_384 { out.push(format!("The context is only {ctx} tokens: the Workbench has little room for your world. Aim for 16k or more.")); }
    let slots = int("parallel_slots").max(int("requested_parallel_slots"));
    if slots > 1 { out.push(format!("{slots} parallel slots: the context cache is shared or multiplied between them. Use 1 unless you need replies at the same time.")); }
    if text("gpu_memory_mode") == "manual" && int("n_moe_layers") > 0 { out.push("Manual placement with a mixture-of-experts model switches off Studio's expert cache: the automatic load is usually faster.".to_string()); }
    if s.get("llama_cpp_prebuilt_stale").and_then(Value::as_bool) == Some(true) { out.push("Studio says its llama.cpp is out of date: update Studio (`unsloth studio update`).".to_string()); }
    out
}

/// GET chat/facts: what Studio reports about the loaded chat model, only the fields about memory and context, and the warnings they give
pub async fn facts(b: &Backend) -> Option<Response<Body>> {
    match send_for(b, "GET", "/api/inference/status", None, 20).await {
        Err(f) => Some(crate::ai_more::detail(StatusCode::from_u16(if f.status == 0 { 502 } else { f.status }).unwrap_or(StatusCode::BAD_GATEWAY), &f.msg)),
        Ok(s) => {
            let mut o = Map::new();
            for k in FACTS { if let Some(v) = s.get(k).filter(|v| !v.is_null()) { o.insert(k.into(), v.clone()); } }
            o.insert("warnings".into(), json!(warnings(&s)));
            crate::edits::json_response(&Value::Object(o))
        }
    }
}

/// Studio's saved launch settings of a model (`ModelOverride` keys) as load fields, with the checks of `chat_load_opts`, and whether it saved any placement
/// (placement is one choice: Studio drops all saved placement when a request names any of it)
pub fn saved_load_fields(row: &Map<String, Value>) -> (Map<String, Value>, bool) {
    let present = |k: &str| row.get(k).filter(|v| !v.is_null());
    let manual = row.get("gpu_memory_mode").and_then(Value::as_str) == Some("manual");
    // as Studio's resolve_fit_max_seq_length: under manual placement with automatic layers only an explicit context pin counts
    let context = if manual && present("gpu_layers").is_none() { present("custom_context_length").or_else(|| present("max_seq_length").map(|_| &Value::Null)) }
        else { present("max_seq_length").or_else(|| present("custom_context_length")) };
    let context = context.map(|v| if v.is_null() { json!(0) } else { v.clone() });
    let mut picked: Vec<(&str, Value)> = context.into_iter().map(|v| ("max_seq_length", v)).collect();
    for (from, to) in [("kv_cache_dtype", "cache_type_kv"), ("n_parallel", "n_parallel"), ("speculative_type", "speculative_type"), ("disable_vision", "disable_vision"),
        ("reasoning_budget", "reasoning_budget"), ("reasoning_budget_message", "reasoning_budget_message"), ("gpu_memory_mode", "gpu_memory_mode")] {
        if let Some(v) = present(from) { picked.push((to, v.clone())); }
    }
    if manual {
        for k in ["gpu_layers", "n_cpu_moe"] { if let Some(v) = present(k) { picked.push((k, v.clone())); } }
    }
    let mut out = Map::new();
    for (k, v) in picked {
        let mut probe = Map::new();
        probe.insert("gpu_memory_mode".into(), json!("manual"));
        probe.insert("gpu_layers".into(), json!(0));
        probe.insert(k.into(), v);
        // a value this panel cannot carry is left to Studio (`use_saved_settings` applies it)
        if let Some(v) = chat_load_opts(&probe).ok().and_then(|o| o.get(k).cloned()) { out.insert(k.into(), v); }
    }
    // the MoE offload needs a layer count: saved without a usable one it would make Load fail, so it is left to Studio
    if out.get("gpu_layers").and_then(Value::as_i64).unwrap_or(-1) < 0 { out.remove("n_cpu_moe"); }
    let placement = ["gpu_memory_mode", "gpu_layers", "n_cpu_moe", "gpu_ids", "tensor_split", "tensor_parallel"].iter().any(|k| present(k).is_some());
    (out, placement)
}

/// The saved row for a model in Studio's overrides answer: what Studio itself resolved, else (an older Studio) the entry keyed by the name
fn saved_row(data: &Value, model: &str, variant: &str) -> Map<String, Value> {
    if let Some(r) = data.get("resolved").and_then(Value::as_object) { return r.clone(); }
    let all = data.get("overrides").and_then(Value::as_object);
    let keys = [format!("{model}:{variant}"), model.to_string()];
    keys.iter().filter(|k| !k.ends_with(':')).find_map(|k| all?.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)).and_then(|(_, v)| v.as_object().cloned())).unwrap_or_default()
}

/// GET chat/saved?model=&variant=: the load settings the user saved for this model, which a preset must not replace: Studio's saved launch settings, and nd-world's
/// "Unsloth context window" for the context. `checked` is false when Studio's could not be read. Reads only.
pub async fn saved(cfg: &Arc<Config>, b: &Backend, uri: &axum::http::Uri) -> Option<Response<Body>> {
    let clean = |k: &str| crate::pages::query_param(uri, k).map(|v| v.trim().chars().take(300).collect::<String>()).unwrap_or_default();
    let (model, variant) = (clean("model"), clean("variant"));
    let enc = |v: &str| percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC).to_string();
    let (mut settings, mut sources, mut placement, mut checked) = (Map::new(), Map::new(), false, true);
    if !model.is_empty() {
        let variant_q = if variant.is_empty() { String::new() } else { format!("&gguf_variant={}", enc(&variant)) };
        match send_for(b, "GET", &format!("/api/settings/openai-auto-switch/overrides?model_id={}{variant_q}", enc(&model)), None, 10).await {
            Ok(data) if data.is_object() => {
                let (fields, p) = saved_load_fields(&saved_row(&data, &model, &variant));
                placement = p;
                for (k, v) in fields { sources.insert(k.clone(), json!("studio")); settings.insert(k, v); }
            }
            _ => checked = false,
        }
    }
    if !settings.contains_key("max_seq_length") {
        let c = cfg.clone();
        let own = tokio::task::spawn_blocking(move || crate::writes::open(&c)?.query_row("SELECT llm_context_tokens FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get::<_, Option<i64>>(0)).ok().flatten())
            .await.ok().flatten().filter(|n| *n > 0);
        if let Some(n) = own {
            settings.insert("max_seq_length".into(), json!(n));
            sources.insert("max_seq_length".into(), json!("nd-world"));
        }
    }
    crate::edits::json_response(&json!({"checked": checked, "settings": settings, "sources": sources, "placement": placement}))
}

/// What a refused load says about the thinking cap
#[derive(Debug, PartialEq)]
enum CapBlame {
    /// the error names it
    Named,
    /// the error names nothing (Studio's 422 text often leaves the field out): the cap may be it
    Unclear,
    /// the error is about something else
    NotTheCap,
}

fn cap_blame(message: &str) -> CapBlame {
    let m = message.to_lowercase();
    if ["reasoning_budget", "reasoning budget", "reasoning-budget", "thinking cap", "thinking budget"].iter().any(|k| m.contains(k)) { return CapBlame::Named; }
    let other = ["memory", "vram", "cuda", "variant", "quant", "not found", "no such", "does not exist", "gguf", "download", "context", "max_seq_length", "n_ctx",
        "gpu_layers", "n_cpu_moe", "cache_type", "speculative", "drafter", "n_parallel", "disk", "already", "busy", "in progress", "token", "gated", "permission"];
    if other.iter().any(|k| m.contains(k)) { CapBlame::NotTheCap } else { CapBlame::Unclear }
}

/// POST chat/load: {repo_id, gguf_variant?, ...settings}: starts the load and returns the operation at once
pub fn start(cfg: &Arc<Config>, b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let repo = obj.get("repo_id").and_then(Value::as_str).map(str::trim).unwrap_or("");
    if repo.is_empty() || repo.len() > 512 || repo.chars().any(|c| c.is_control()) { return bad("repo_id is required (the model as Studio names it)"); }
    let opts = match chat_load_opts(obj) { Ok(o) => o, Err(e) => return bad(&e) };
    let mut body = json!({"model_path": repo});
    if let Some(v) = obj.get("gguf_variant").and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty() && v.len() <= 128 && !v.chars().any(|c| c.is_control())) { body["gguf_variant"] = json!(v); }
    for (k, v) in &opts { body[k] = v.clone(); }
    let id = { let r: [u8; 6] = rand::random(); format!("ndc-{}", r.iter().map(|x| format!("{x:02x}")).collect::<String>()) };
    let state = json!({"id": id, "kind": "chat_load", "state": "running", "model": repo, "settings": Value::Object(opts), "message": "Studio is loading the model (a large model can take several minutes)…", "started_at": now()});
    persist(cfg, &state);
    mark(&id, true);
    let (b2, c2, id2) = (b.clone(), cfg.clone(), id.clone());
    tokio::spawn(async move {
        let mut dropped = String::new();
        let mut answer = send_for(&b2, "POST", "/api/inference/load", Some(&body), 1800).await;
        // a Studio that does not know the thinking cap still loads the model, without it
        let refused = answer.as_ref().err().filter(|f| matches!(f.status, 400 | 422)).map(|f| (cap_blame(&f.msg), f.msg.clone()));
        if let Some((blame, why)) = refused.filter(|(blame, _)| *blame != CapBlame::NotTheCap && body.get("reasoning_budget").or(body.get("reasoning_budget_message")).is_some()) {
            if let Some(m) = body.as_object_mut() {
                m.remove("reasoning_budget");
                m.remove("reasoning_budget_message");
            }
            dropped = match blame {
                CapBlame::Named => " Studio refused the thinking cap, so the model was loaded without it.".into(),
                _ => format!(" The load with the thinking cap failed (Studio said: {why}), so it was loaded without it."),
            };
            answer = send_for(&b2, "POST", "/api/inference/load", Some(&body), 1800).await;
        }
        match answer {
            Ok(v) => {
                let want = body.get("max_seq_length").and_then(Value::as_i64).unwrap_or(0);
                let message = match lowered(want, v.get("context_length").and_then(Value::as_i64).unwrap_or(0)) { Some(l) => format!("Loaded. {l}"), None => "Loaded.".into() };
                let message = format!("{message}{dropped}");
                set(&c2, &id2, json!({"state": "done", "message": message, "studio": v}))
            }
            Err(f) => set(&c2, &id2, json!({"state": "failed", "message": format!("Studio could not load it: {}", f.msg)})),
        }
        mark(&id2, false);
    });
    crate::edits::json_response(&state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_load_warning_comes_from_its_own_status_field() {
        let w = |v: Value| { let mut s = json!({"active_model": "m", "context_length": 65536}); for (k, x) in v.as_object().unwrap() { s[k] = x.clone(); } warnings(&s) };
        assert!(w(json!({})).is_empty());
        for (status, part) in [(json!({"cache_type_kv": "q4_0"}), "q4_0"), (json!({"cache_type_kv": "q8_0", "effective_cache_type_kv": "q4_0"}), "q4_0"), (json!({"context_length": 8192}), "only 8192 tokens"),
            (json!({"parallel_slots": 4}), "4 parallel slots"), (json!({"gpu_memory_mode": "manual", "n_moe_layers": 24}), "expert cache"), (json!({"llama_cpp_prebuilt_stale": true}), "out of date"),
            (json!({"requested_context_length": 131072}), "lowered the context")] {
            let got = w(status.clone());
            assert!(got.len() == 1 && got[0].contains(part), "{status}: {got:?}");
        }
        assert!(w(json!({"gpu_memory_mode": "manual", "n_moe_layers": 0, "llama_cpp_prebuilt_stale": false, "cache_type_kv": "q4_0", "effective_cache_type_kv": "q8_0"})).is_empty(), "a dense model by hand is fine");
        assert!(warnings(&json!({"context_length": 8})).is_empty(), "nothing loaded, nothing to say");
    }

    #[test]
    fn the_thinking_cap_is_blamed_only_when_the_error_could_be_about_it() {
        for named in ["reasoning_budget: Extra inputs are not permitted", "unknown argument --reasoning-budget"] { assert_eq!(cap_blame(named), CapBlame::Named, "{named}"); }
        assert_eq!(cap_blame("Extra inputs are not permitted"), CapBlame::Unclear);
        for other in ["CUDA out of memory", "Variant UD-Q9 was not found", "gpu_layers: Input should be less than 1024", "A model load is already in progress"] {
            assert_eq!(cap_blame(other), CapBlame::NotTheCap, "{other}");
        }
    }

    #[test]
    fn saved_moe_offload_without_a_layer_count_is_not_sent() {
        for row in [json!({"gpu_memory_mode": "manual", "n_cpu_moe": 8}), json!({"gpu_memory_mode": "manual", "n_cpu_moe": 8, "gpu_layers": -1}), json!({"gpu_memory_mode": "manual", "n_cpu_moe": 8, "gpu_layers": "all"})] {
            let (fields, placement) = saved_load_fields(row.as_object().unwrap());
            assert!(!fields.contains_key("n_cpu_moe") && placement, "{row}: {fields:?}");
            assert!(chat_load_opts(&fields).is_ok(), "{row}: {fields:?}");
        }
        let (fields, _) = saved_load_fields(json!({"gpu_memory_mode": "manual", "n_cpu_moe": 8, "gpu_layers": 30}).as_object().unwrap());
        assert_eq!(fields.get("n_cpu_moe"), Some(&json!(8)));
    }

    #[test]
    fn saved_automatic_layers_keep_only_an_explicit_context_pin() {
        let f = |v: Value| saved_load_fields(v.as_object().unwrap());
        assert_eq!(f(json!({"gpu_memory_mode": "manual", "max_seq_length": 70000})).0.get("max_seq_length"), Some(&json!(0)));
        assert_eq!(f(json!({"gpu_memory_mode": "manual", "custom_context_length": 70000, "max_seq_length": 1})).0.get("max_seq_length"), Some(&json!(70000)));
        let (fields, placement) = f(json!({"gpu_ids": [1]}));
        assert!(fields.is_empty() && placement, "placement the form cannot carry is still placement");
        assert!(!f(json!({"gpu_layers": null, "max_seq_length": 4096})).1);
        assert!(!f(json!({"gpu_layers": 5})).0.contains_key("gpu_layers"), "layers without manual mode are not sent");
    }
}
