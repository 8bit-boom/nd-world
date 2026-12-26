//! image generation jobs on Unsloth Studio (POST /api/ai/imagegen/jobs, app/image_jobs.py; SwarmUI / ComfyUI stay Python's)
use super::*;

// ── image generation jobs on Unsloth Studio (POST /api/ai/imagegen/jobs, app/image_jobs.py; SwarmUI / ComfyUI stay Python's) ──

/// ImagegenBody's fields in `_imagegen_params`' order: (name, kind, default) - kind s(tring) i(nt) f(loat) b(ool)
pub(super) const IMAGEGEN_FIELDS: &[(&str, char, &str)] = &[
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
pub(super) fn unsloth_image_model() -> String {
    env("UNSLOTH_IMAGE_MODEL")
}

/// `_imagegen_params(body, uploads)`: every imagegen_generate argument in order (None: a body Pydantic would reject or coerce)
pub(super) fn imagegen_params(cfg: &Config, body: &[u8]) -> Option<Map<String, Value>> {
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

pub(super) fn imagegen_job_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<i64> {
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

pub(super) fn imagegen_player_plan(cfg: &Config, uri: &Uri, headers: &HeaderMap, body: &[u8]) -> Option<Result<i64, Response<Body>>> {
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
pub(super) fn studio_timeout(path: &str) -> Duration {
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

pub(super) async fn studio(b: &Backend, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Option<(u16, String)>> {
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
pub(super) async fn gguf_filename(b: &Backend, repo: &str) -> String {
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
pub(super) async fn ensure_image_model(b: &Backend, repo: &str) -> Result<bool, String> {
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

/// Save a generated picture under uploads/ai-images with its thumbnail; its url. It stays a PNG unless new pictures are stored losslessly (then a lossless
/// WebP, where the PNG carries nothing but pixels); the lossy formats are never applied to it.
pub(super) fn save_ai_image(cfg: &Config, bytes: &[u8]) -> Option<String> {
    let dir = cfg.db_path.parent()?.join("uploads").join("ai-images");
    std::fs::create_dir_all(&dir).ok()?;
    let mut name = format!("{}.png", uuid_v4());
    let path = dir.join(&name);
    std::fs::write(&path, bytes).ok()?;
    if let Some(db) = crate::writes::open(cfg) {
        let preview: Option<String> = db.query_row("SELECT preview_format FROM app_settings LIMIT 1", [], |r| r.get(0)).ok().flatten();
        let preview = preview.filter(|p| matches!(p.as_str(), "avif" | "webp" | "original")).unwrap_or_else(|| "avif".into());
        let chosen: Option<String> = db.query_row("SELECT static_format FROM app_settings LIMIT 1", [], |r| r.get(0)).ok().flatten();
        let format = if chosen.as_deref() == Some("lossless") { "lossless" } else { "none" };
        // best effort, like make_thumbnail
        if let Some(done) = crate::imaging::finish_upload(&path, format, &preview) {
            if let Some(original) = done.remove {
                let _ = std::fs::remove_file(original);
            }
            if let Some(n) = done.path.file_name() {
                name = n.to_string_lossy().to_string();
            }
        }
    }
    Some(format!("/uploads/ai-images/{name}"))
}

pub(super) fn uuid_v4() -> String {
    let b: [u8; 16] = rand::random();
    let h = |r: std::ops::Range<usize>| b[r].iter().map(|x| format!("{x:02x}")).collect::<String>();
    let (v, var) = (format!("4{}", &h(6..8)[1..]), format!("{:x}{}", 8 | (b[8] >> 6), &h(8..10)[1..]));
    format!("{}-{}-{}-{}-{}", h(0..4), h(4..6), v, var, h(10..16))
}

/// The bytes of a picture the page hands over: a data URL (what the page sends) or one of ours under /uploads.
pub(super) fn image_input(cfg: &Config, s: &str) -> Option<Vec<u8>> {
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

pub(super) fn png_of(img: &image::DynamicImage) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| format!("could not encode the picture: {e}"))?;
    Ok(out)
}

pub(super) fn data_url_of(png: &[u8]) -> String {
    use base64::Engine;
    format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png))
}

/// Studio wants sizes in multiples of 16 (and at least 256).
pub(super) fn round16(n: u32) -> u32 {
    (n.div_ceil(16) * 16).clamp(256, 4096)
}

/// The Extend workflow's input: the picture on a bigger canvas (the new margins filled with a blurred stretch of the picture itself, so the model has colours to
/// continue from) and the mask over the new area (white = paint; the picture's own edge is repainted a little too, so the join blends). The canvas is
/// rounded up to multiples of 16 on the right and bottom. (init PNG, mask PNG, width, height)
pub(super) fn extended_canvas(src: &image::DynamicImage, top: u32, right: u32, bottom: u32, left: u32) -> Result<(Vec<u8>, Vec<u8>, u32, u32), String> {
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
pub(super) fn scaled_up(base: &[u8], w: u32, h: u32, sharpen: bool) -> Result<Vec<u8>, String> {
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
pub(super) async fn studio_hires_pass(b: &Backend, model: &str, p: &Map<String, Value>, base: &[u8], hw: u32, hh: u32) -> Result<Vec<u8>, String> {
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
pub(super) async fn imagegen_studio(cfg: &Config, b: &Backend, p: &Map<String, Value>) -> Result<(Vec<String>, Vec<Value>), String> {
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
pub(super) async fn run_image_job(id: i64) {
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
pub(super) fn stop_studio_render() {
    tokio::spawn(async {
        let Some(cfg) = crate::jobs::cfg() else { return };
        let b = tokio::task::spawn_blocking(move || crate::writes::open(&cfg).and_then(|db| backend(&db))).await.ok().flatten();
        if let Some(b) = b {
            let _ = studio(&b, "POST", "/api/inference/images/generate/cancel", Some(&json!({}))).await;
        }
    });
}
