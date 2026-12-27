//! `GET/POST /api/ai/unsloth/profile`: the model profile (`model_profile`) for a model: its recommended sampling and what is in force now, the Studio load preset for a
//! 16 GB card with a rough fit estimate, and the "use recommended / reset / switch the profile off" controls (stored in the model's override entry).
use crate::ai::Backend;
use crate::model_profile as mp;
use axum::body::Body;
use axum::http::{StatusCode, Uri};
use axum::response::Response;
use serde_json::{json, Map, Value};

fn bad(msg: &str) -> Option<Response<Body>> {
    Some(crate::ai_more::detail(StatusCode::UNPROCESSABLE_ENTITY, msg))
}

fn num(uri: &Uri, k: &str) -> Option<f64> {
    crate::pages::query_param(uri, k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|n| n.is_finite())
}

/// The profile view for `model` given what the settings hold (`b`). `fit` is what the chat memory panel has typed in for the estimate: (n_cpu_moe, gpu_layers, context, KV type, vision on)
pub fn view(b: &Backend, model: &str, vram_gb: f64, n_moe_layers: Option<i64>, fit: &Fit, think: bool) -> Value {
    let Some(p) = mp::for_model(&mp::detected(model)) else { return json!({"ok": true, "model": model, "profile": null, "measured": measured(model)}) };
    let off = mp::is_off(&b.per_model, model);
    let eff: Map<String, Value> = mp::resolve(&b.options, &b.per_model, model, think, &Map::new()).into_iter().map(|(k, v, l)| (k.to_string(), json!({"value": v, "source": l.name()}))).collect();
    // a Settings value (the model's own override or the global one) that the profile now replaces: say so plainly
    let conflicts: Vec<Value> = mp::overridden(&b.options, &b.per_model, model, think, &Map::new()).iter().filter(|o| o.winner == mp::Layer::Profile)
        .map(|o| json!({"key": o.key, "value": o.value, "source": o.layer.name(), "recommended": o.winner_value, "overridden_by": "profile", "message": mp::overridden_text(o)})).collect();
    let mut o = json!({"ok": true, "model": model, "profile": mp::describe(p), "off": off, "effective": eff, "conflicts": conflicts, "think": think,
        "short_none": mp::short_none(&b.per_model, model), "short_none_available": p.none_supported, "measured": measured(model)});
    if !off {
        let auto = mp::presets(p, vram_gb);
        if let Some(first) = auto.first() {
            o["preset"] = first.clone();
            o["presets"] = json!(auto);
        }
        if let Some(manual) = mp::manual_preset(p, vram_gb, n_moe_layers) { o["advanced"] = manual; }
        // the typed fields of an automatic load, re-estimated against the file named
        if let Some(x) = fit.auto_variant.as_deref().and_then(|v| p.presets.iter().find(|x| x.file_quant.eq_ignore_ascii_case(v))) {
            o["estimate"] = mp::estimate_auto(p, x.file_gb, x.file_quant, vram_gb, fit.ctx.filter(|c| *c > 0).unwrap_or(x.context), fit.kv.as_deref().unwrap_or("q8_0"), fit.vision).unwrap_or(Value::Null);
        } else if let Some(l) = p.load.as_ref() {
            if l.dense.is_some() {
                if let Some(g) = fit.gpu_layers { o["estimate"] = mp::estimate_dense(l, vram_gb, fit.ctx.unwrap_or(l.context), fit.kv.as_deref().unwrap_or(l.cache_type_kv), g, fit.vision).unwrap_or(Value::Null); }
            } else if let Some(n) = fit.n_cpu_moe {
                o["estimate"] = mp::estimate(l, vram_gb, n_moe_layers, n.max(0), mp::kv_gb(p.layout, fit.ctx.filter(|c| *c > 0).unwrap_or(l.context), fit.kv.as_deref().unwrap_or(l.cache_type_kv)));
            }
        }
    }
    o
}

/// (LM-24) The speeds the meter has measured for this model since the server started, in tokens a second; null until there are enough calls
fn measured(model: &str) -> Value {
    let (prompt, answer) = crate::speed::speeds(model);
    json!({"prompt": prompt.map(f64::round), "answer": answer.map(f64::round)})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_speeds_appear_once_there_are_enough_calls() {
        let model = "advice-test-model";
        assert_eq!(measured(model), json!({"prompt": null, "answer": null}));
        let call = crate::speed::CallSpeed { calls: 1, read_tokens: Some(1000), prompt_ms: Some(2000.0), answer_tokens: Some(100), answer_ms: Some(5000.0), ..Default::default() };
        for _ in 0..crate::speed::MIN_SAMPLES {
            crate::speed::record(model, &call);
        }
        assert_eq!(measured(model), json!({"prompt": 500.0, "answer": 20.0}));
    }
}

/// The load settings typed into the panel that the estimate is asked for
#[derive(Default)]
pub struct Fit { pub n_cpu_moe: Option<i64>, pub gpu_layers: Option<i64>, pub ctx: Option<i64>, pub kv: Option<String>, pub vision: bool, pub auto_variant: Option<String> }

pub fn get(b: &Backend, uri: &Uri) -> Option<Response<Body>> {
    let model = crate::pages::query_param(uri, "model").map(|m| m.trim().chars().take(300).collect::<String>()).filter(|m| !m.is_empty()).unwrap_or_else(|| b.model.clone());
    let vram = num(uri, "vram_gb").unwrap_or(16.0).clamp(2.0, 512.0);
    let layers = num(uri, "n_moe_layers").map(|n| n as i64).filter(|n| *n > 0 && *n < 1000);
    let fit = Fit {
        n_cpu_moe: num(uri, "n_cpu_moe").map(|n| n as i64).filter(|n| (0..1000).contains(n)),
        gpu_layers: num(uri, "gpu_layers").map(|n| n as i64).filter(|n| (0..1000).contains(n)),
        ctx: num(uri, "ctx").map(|n| n as i64).filter(|n| (0..=4_194_304).contains(n)),
        kv: crate::pages::query_param(uri, "kv").map(|k| k.trim().to_string()).filter(|k| k.len() <= 8 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')),
        vision: crate::pages::query_param(uri, "vision").is_some_and(|v| v == "1" || v == "true"),
        auto_variant: crate::pages::query_param(uri, "auto_variant").map(|k| k.trim().to_string()).filter(|k| !k.is_empty() && k.len() <= 32),
    };
    let think = crate::pages::query_param(uri, "think").is_some_and(|v| v == "1" || v == "true");
    crate::edits::json_response(&view(b, &model, vram, layers, &fit, think))
}

/// POST {model, action: recommended | reset | off | on | short_none_on | short_none_off}: "recommended" and "on" make sure the profile is in force (it already beats the
/// Settings values, which are left as they are: switching the profile off restores them); "reset" clears this model's own sampling values; "off" switches the profile
/// off for the model; the short_none actions set the model's experimental "no-thinking (effort none) for short steps" switch
pub fn post(cfg: &crate::Config, b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let model = obj.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty() && m.len() <= 300).map(String::from).unwrap_or_else(|| b.model.clone());
    let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
    let Some(p) = mp::for_model(&mp::detected(&model)) else { return bad(&format!("There is no profile for {model}")) };
    if !matches!(action, "recommended" | "reset" | "off" | "on" | "short_none_on" | "short_none_off") { return bad("action must be recommended, reset, off, on, short_none_on or short_none_off"); }
    if action == "short_none_on" && !p.none_supported { return bad(&format!("{} has no effort none to switch on", p.name)); }
    let db = crate::writes::open(cfg)?;
    let mut all = b.per_model.clone();
    let mut entry = all.get(&model).and_then(Value::as_object).cloned().unwrap_or_default();
    let mut opts = entry.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
    match action {
        "recommended" => { entry.remove("profile"); }
        "reset" => { for k in mp::SAMPLING_KEYS { opts.remove(k); } entry.remove("profile"); }
        "off" => { entry.insert("profile".into(), json!(false)); }
        "short_none_on" => { entry.insert("short_none".into(), json!(true)); }
        "short_none_off" => { entry.remove("short_none"); }
        _ => { entry.remove("profile"); }
    }
    entry.insert("options".into(), Value::Object(opts));
    // an entry with nothing left in it is dropped, as the override form does
    let empty = entry.get("options").and_then(Value::as_object).is_none_or(|o| o.is_empty()) && entry.keys().all(|k| k == "options" || k == "keep_alive") && entry.get("keep_alive").and_then(Value::as_str).unwrap_or("").is_empty();
    if empty { all.remove(&model); } else { all.insert(model.clone(), Value::Object(entry)); }
    let id: i64 = db.query_row("SELECT id FROM app_settings ORDER BY id LIMIT 1", [], |r| r.get(0)).ok()?;
    crate::orm::update(&db, "app_settings", id, &[("ollama_model_overrides_json", rusqlite::types::Value::Text(nd_render::py_dumps(&Value::Object(all.clone()))))])?;
    let mut b2 = b.clone();
    b2.per_model = all;
    crate::edits::json_response(&view(&b2, &model, 16.0, None, &Fit::default(), obj.get("think").and_then(Value::as_bool).unwrap_or(false)))
}
