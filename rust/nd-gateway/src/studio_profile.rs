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

/// The profile view for `model` given what the settings hold (`b`)
pub fn view(b: &Backend, model: &str, vram_gb: f64, n_moe_layers: Option<i64>, n_cpu_moe: Option<i64>) -> Value {
    let Some(p) = mp::for_model(model) else { return json!({"ok": true, "model": model, "profile": null}) };
    let off = mp::is_off(&b.per_model, model);
    let eff: Map<String, Value> = mp::resolve(&b.options, &b.per_model, model, false, &Map::new()).into_iter().map(|(k, v, l)| (k.to_string(), json!({"value": v, "source": l.name()}))).collect();
    // an explicit setting of the user's that differs from the recommendation: the profile does not override it, so say so
    let rec = p.sampling(false).to_options();
    let conflicts: Vec<Value> = eff.iter().filter(|(k, e)| e["source"] != "profile" && rec.get(*k).is_some_and(|r| r != &e["value"]))
        .map(|(k, e)| json!({"key": k, "value": e["value"], "source": e["source"], "recommended": rec.get(k)})).collect();
    let mut o = json!({"ok": true, "model": model, "profile": mp::describe(p), "off": off, "effective": eff, "conflicts": conflicts});
    if !off {
        if let Some(pre) = mp::preset(p, vram_gb, n_moe_layers) { o["preset"] = pre; }
        if let (Some(l), Some(n)) = (p.load.as_ref(), n_cpu_moe) { o["estimate"] = mp::estimate(l, vram_gb, n_moe_layers, n.max(0)); }
    }
    o
}

pub fn get(b: &Backend, uri: &Uri) -> Option<Response<Body>> {
    let model = crate::pages::query_param(uri, "model").map(|m| m.trim().chars().take(300).collect::<String>()).filter(|m| !m.is_empty()).unwrap_or_else(|| b.model.clone());
    let vram = num(uri, "vram_gb").unwrap_or(16.0).clamp(2.0, 512.0);
    let layers = num(uri, "n_moe_layers").map(|n| n as i64).filter(|n| *n > 0 && *n < 1000);
    let cpu = num(uri, "n_cpu_moe").map(|n| n as i64).filter(|n| (0..1000).contains(n));
    crate::edits::json_response(&view(b, &model, vram, layers, cpu))
}

/// POST {model, action: recommended | reset | off | on}: the model's override entry gets the profile's sampling as its own options, loses them, or the profile is switched off / on
pub fn post(cfg: &crate::Config, b: &Backend, obj: &Map<String, Value>) -> Option<Response<Body>> {
    let model = obj.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty() && m.len() <= 300).map(String::from).unwrap_or_else(|| b.model.clone());
    let action = obj.get("action").and_then(Value::as_str).unwrap_or("");
    let Some(p) = mp::for_model(&model) else { return bad(&format!("There is no profile for {model}")) };
    if !matches!(action, "recommended" | "reset" | "off" | "on") { return bad("action must be recommended, reset, off or on"); }
    let db = crate::writes::open(cfg)?;
    let mut all = b.per_model.clone();
    let mut entry = all.get(&model).and_then(Value::as_object).cloned().unwrap_or_default();
    let mut opts = entry.get("options").and_then(Value::as_object).cloned().unwrap_or_default();
    match action {
        "recommended" => {
            let think = obj.get("think").and_then(Value::as_bool).unwrap_or(false);
            for (k, v) in p.sampling(think).to_options() { opts.insert(k, v); }
            entry.remove("profile");
        }
        "reset" => { for k in mp::SAMPLING_KEYS { opts.remove(k); } entry.remove("profile"); }
        "off" => { entry.insert("profile".into(), json!(false)); }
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
    crate::edits::json_response(&view(&b2, &model, 16.0, None, None))
}
