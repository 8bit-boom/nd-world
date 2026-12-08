//! Loading the CHAT model in Unsloth Studio with its memory settings, from nd-world: context length, KV-cache type, MoE experts on the CPU, drafter, slots.
//! These are what decide how much context fits on a 16 GB card. Each value is checked here (a typo'd value would otherwise reach Studio as a bare 422), a load
//! runs as a background operation (`studio_ops`, followed with `chat/op?id=`) because loading a large model takes minutes, and `chat/facts` reports what
//! Studio says it is really running with (effective KV type, the context it settled on, the expert-offload ceiling, why a drafter was dropped).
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

/// GET chat/facts: what Studio reports about the loaded chat model, only the fields about memory and context
pub async fn facts(b: &Backend) -> Option<Response<Body>> {
    match send_for(b, "GET", "/api/inference/status", None, 20).await {
        Err(f) => Some(crate::ai_more::detail(StatusCode::from_u16(if f.status == 0 { 502 } else { f.status }).unwrap_or(StatusCode::BAD_GATEWAY), &f.msg)),
        Ok(s) => {
            let keep = ["active_model", "context_length", "max_context_length", "native_context_length", "context_length_enforced", "cache_type_kv", "effective_cache_type_kv", "cache_type_kv_auto_stepped",
                "gpu_layers", "n_layers", "n_cpu_moe", "n_moe_layers", "speculative_type", "spec_draft_n_max", "spec_drafter_kind", "spec_fallback_reason", "parallel_slots",
                "requested_parallel_slots", "effective_n_ubatch", "requested_cache_ram", "requested_ctx_checkpoints", "requested_reasoning_budget", "supports_reasoning", "reasoning_effort_levels", "is_vision", "resident_mib"];
            let mut o = Map::new();
            for k in keep { if let Some(v) = s.get(k).filter(|v| !v.is_null()) { o.insert(k.into(), v.clone()); } }
            crate::edits::json_response(&Value::Object(o))
        }
    }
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
        match send_for(&b2, "POST", "/api/inference/load", Some(&body), 1800).await {
            Ok(v) => set(&c2, &id2, json!({"state": "done", "message": "Loaded.", "studio": v})),
            Err(f) => set(&c2, &id2, json!({"state": "failed", "message": format!("Studio could not load it: {}", f.msg)})),
        }
        mark(&id2, false);
    });
    crate::edits::json_response(&state)
}
