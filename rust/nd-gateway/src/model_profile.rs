//! Per-model PROFILES: what is known about how a particular model wants to be run (sampling, how its reasoning works, a sensible Studio load for a 16 GB card,
//! quirks). A profile is advice with a source: it fills in only what the user has not set, it never overrides an explicit setting, and a model that matches
//! no profile behaves exactly as before. Add a profile by adding a `Profile` to `PROFILES` (see docs/MODEL_PROFILES.md: sources, verified vs assumed).
use serde_json::{json, Map, Value};

/// The sampling a profile recommends; `None` = the profile has no opinion (the model/Studio default stays)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sampling {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<i64>,
    pub min_p: Option<f64>,
}

impl Sampling {
    pub fn to_options(&self) -> Map<String, Value> {
        let mut o = Map::new();
        if let Some(v) = self.temperature { o.insert("temperature".into(), json!(v)); }
        if let Some(v) = self.top_p { o.insert("top_p".into(), json!(v)); }
        if let Some(v) = self.top_k { o.insert("top_k".into(), json!(v)); }
        if let Some(v) = self.min_p { o.insert("min_p".into(), json!(v)); }
        o
    }
}

/// A recommended Studio load for a 16 GB card (what the "Inkling 2 Mini - 16 GB" preset fills in)
#[derive(Clone, Copy, Debug)]
pub struct LoadAdvice {
    pub preset_label: &'static str,
    pub context: i64,
    pub cache_type_kv: &'static str,
    pub n_parallel: i64,
    pub disable_vision: bool,
    /// "off" = no drafter (Studio drops it when experts spill to the CPU anyway)
    pub speculative_type: &'static str,
    /// The weight file the sizes below refer to (GB, as the publisher states it) and its quant name
    pub file_gb: f64,
    pub file_quant: &'static str,
    /// How many of the layers are mixture-of-experts layers when Studio has not said (an assumption until Studio reports `n_moe_layers`)
    pub assumed_moe_layers: i64,
    /// Share of the weight file that is expert weights (an assumption: experts are most of a MoE's size)
    pub expert_share: f64,
    /// A starting `n_cpu_moe` for a 16 GB card when the numbers above cannot be used (one community guide's figure, unverified)
    pub starter_n_cpu_moe: i64,
}

#[derive(Clone, Copy, Debug)]
pub struct Profile {
    pub id: &'static str,
    pub name: &'static str,
    /// the model name, lower-cased with its folder removed (`unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_XL` -> `inkling-2-mini-gguf:ud-q4_k_xl`), is passed in
    pub matches: fn(&str) -> bool,
    /// sampling while the model thinks, and while it does not (the same for models with one recommendation)
    pub sampling_think: Sampling,
    pub sampling_plain: Sampling,
    /// the model's reasoning is set by its effort level alone (its template has no on/off switch), so "not thinking" must be sent as effort `none`
    pub effort_only: bool,
    /// the template accepts the effort `none` (a short answer without a reasoning phase)
    pub none_supported: bool,
    /// the levels to offer when Studio has not reported them
    pub effort_levels: &'static [&'static str],
    /// where the reasoning comes back (`reasoning_content` on the message / delta)
    pub reasoning_field: &'static str,
    pub load: Option<LoadAdvice>,
    pub quirks: &'static [&'static str],
    /// what the profile rests on, for the Settings page
    pub sources: &'static [&'static str],
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// The model's own name without folder, quant tag or `.gguf`, lower case
pub fn base_name(model: &str) -> String {
    let t = model.trim().to_lowercase();
    let t = t.rsplit('/').next().unwrap_or(&t).to_string();
    t.replace('\\', "/").rsplit('/').next().unwrap_or("").to_string()
}

fn is_inkling_mini(n: &str) -> bool {
    // inkling-2-mini, Inkling_2_Mini, inkling2mini ... but not inkling-2-small, inkling-2, mini-inkling
    squash(n).contains("inkling2mini")
}

fn is_qwen38(n: &str) -> bool {
    // "qwen3.8" with the dot: Qwen3-8B is another (small) model
    n.contains("qwen3.8")
}

const INKLING_SAMPLING: Sampling = Sampling { temperature: Some(1.0), top_p: Some(1.0), top_k: Some(0), min_p: Some(0.0) };

pub const PROFILES: &[Profile] = &[
    Profile {
        id: "inkling-2-mini",
        name: "Inkling 2 Mini",
        matches: is_inkling_mini,
        sampling_think: INKLING_SAMPLING,
        sampling_plain: INKLING_SAMPLING,
        effort_only: true,
        none_supported: true,
        effort_levels: &["low", "medium", "high", "xhigh", "max"],
        reasoning_field: "reasoning_content",
        load: Some(LoadAdvice {
            preset_label: "Inkling 2 Mini \u{2014} 16 GB",
            context: 65536,
            cache_type_kv: "q8_0",
            n_parallel: 1,
            disable_vision: true,
            speculative_type: "off",
            file_gb: 17.6,
            file_quant: "UD-Q4_K_XL",
            assumed_moe_layers: 24,
            expert_share: 0.9,
            starter_n_cpu_moe: 8,
        }),
        quirks: &[
            "A mixture-of-experts thinking model: its reasoning comes back separately (reasoning_content), the answer in content.",
            "Reasoning is controlled by the effort level alone (none, low, medium, high, xhigh, max); the template has no separate thinking on/off switch. Effort none gives short answers.",
            "Unsloth recommends temperature 1.0, top_p 1.0, top_k 0 (off), min_p 0.0 and running with --jinja.",
            "Layers 6-17 of its 24 are looped (run three times per token). With some llama.cpp builds, keeping looped layers' experts on the CPU (n_cpu_moe) gave garbage output on long prompts (llama.cpp issue 32755, reported fixed in a later build). If long prompts turn to repeated characters, update Studio's llama.cpp or lower n_cpu_moe.",
            "Studio drops the DSpark drafter when experts spill to the CPU, so no speed-up from it on a 16 GB card.",
            "It accepts images (vision) but not audio; turning vision off frees the memory its image part uses.",
            "A third-party Studio benchmark reported effort none broke Studio's reasoning parser (thinking leaked into the answer). Unverified here: if you see it, set the model's profile to Off in Settings.",
        ],
        sources: &[
            "Unsloth Inkling 2 Mini guide (unsloth.ai/docs/models/inkling-2-mini): sampling, quant, effort levels (via web search summary, page not fetched)",
            "Thinking Machines model card (thinkingmachines.ai/model-card/inkling-2-mini): architecture, text+image input (via web search summary)",
            "llama.cpp issue 32755 / PR 32809: looped layers with CPU experts (via web search summary)",
        ],
    },
    Profile {
        id: "qwen3.8",
        name: "Qwen3.8",
        matches: is_qwen38,
        sampling_think: Sampling { temperature: Some(1.0), top_p: Some(0.95), top_k: Some(20), min_p: Some(0.0) },
        sampling_plain: Sampling { temperature: Some(0.7), top_p: Some(0.8), top_k: Some(20), min_p: Some(0.0) },
        effort_only: false,
        none_supported: false,
        effort_levels: &["low", "medium", "high", "xhigh"],
        reasoning_field: "reasoning_content",
        load: None,
        quirks: &[
            "Unsloth lists presence penalty 0 for thinking and 1.5 for non-thinking; nd-world does not send a presence penalty, so only temperature, top_p, top_k and min_p are applied.",
            "The official Qwen page labels the non-thinking set as the thinking one (probably a typo); the Unsloth labels are used here.",
        ],
        sources: &["Unsloth Qwen3.8 27B guide and Hugging Face model page (via web search summary, pages not fetched)"],
    },
];

/// The profile for a model name as Studio / the settings spell it, if any
pub fn for_model(model: &str) -> Option<&'static Profile> {
    let n = base_name(model);
    if n.is_empty() { return None; }
    PROFILES.iter().find(|p| (p.matches)(&n))
}

impl Profile {
    pub fn sampling(&self, think: bool) -> Sampling {
        if think { self.sampling_think } else { self.sampling_plain }
    }
}

/// A profile is in force unless the model's override entry says `"profile": false` (or "off")
pub fn is_off(per_model: &Map<String, Value>, model: &str) -> bool {
    match per_model.get(model).and_then(|m| m.get("profile")) {
        Some(Value::Bool(b)) => !b,
        Some(Value::String(s)) => matches!(s.trim().to_lowercase().as_str(), "off" | "false" | "0" | "no"),
        _ => false,
    }
}

/// The profile in force for a model (None when none matches or the user switched it off)
pub fn active(per_model: &Map<String, Value>, model: &str) -> Option<&'static Profile> {
    if is_off(per_model, model) { return None; }
    for_model(model)
}

/// Where each sampling value comes from
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layer { Request, Project, Model, Global, Profile }

impl Layer {
    pub fn name(&self) -> &'static str {
        match self { Layer::Request => "request", Layer::Project => "project", Layer::Model => "model", Layer::Global => "global", Layer::Profile => "profile" }
    }
}

pub const SAMPLING_KEYS: [&str; 4] = ["temperature", "top_p", "top_k", "min_p"];

/// Each sampling key's value and the layer it came from: the request's own (`explicit`) > this model's override > the instance-wide setting > the profile
pub fn resolve(global: &Map<String, Value>, per_model: &Map<String, Value>, model: &str, think: bool, explicit: &Map<String, Value>) -> Vec<(&'static str, Value, Layer)> {
    let model_opts = per_model.get(model).and_then(|m| m.get("options")).and_then(Value::as_object);
    let prof = active(per_model, model).map(|p| p.sampling(think).to_options()).unwrap_or_default();
    let mut out = vec![];
    for k in SAMPLING_KEYS {
        let hit = explicit.get(k).filter(|v| !v.is_null()).map(|v| (v.clone(), Layer::Request))
            .or_else(|| model_opts.and_then(|m| m.get(k)).filter(|v| !v.is_null()).map(|v| (v.clone(), Layer::Model)))
            .or_else(|| global.get(k).filter(|v| !v.is_null()).map(|v| (v.clone(), Layer::Global)))
            .or_else(|| prof.get(k).map(|v| (v.clone(), Layer::Profile)));
        if let Some((v, l)) = hit { out.push((k, v, l)); }
    }
    out
}

/// The Settings page's view of a profile
pub fn describe(p: &Profile) -> Value {
    json!({
        "id": p.id, "name": p.name,
        "sampling_think": p.sampling_think.to_options(), "sampling_plain": p.sampling_plain.to_options(),
        "effort_only": p.effort_only, "none_supported": p.none_supported, "effort_levels": p.effort_levels,
        "reasoning_field": p.reasoning_field, "quirks": p.quirks, "sources": p.sources,
        "has_preset": p.load.is_some(),
    })
}

/// A rough, labelled estimate of how a load would sit on a card. Weights are known from the file size; the cache and compute buffers are NOT estimated (they depend on
/// the model's layout, which only Studio knows after loading), so the answer is how much room is left for them.
pub fn estimate(l: &LoadAdvice, vram_gb: f64, n_moe_layers: Option<i64>, n_cpu_moe: i64) -> Value {
    let layers = n_moe_layers.filter(|n| *n > 0).unwrap_or(l.assumed_moe_layers).max(1);
    let per_layer = l.file_gb * l.expert_share / layers as f64;
    let on_cpu = (n_cpu_moe.clamp(0, layers) as f64) * per_layer;
    let gpu_weights = (l.file_gb - on_cpu).max(0.0);
    let headroom = vram_gb - gpu_weights;
    // the room a 64k-class context, compute buffers and the display need: a guess, stated as such
    let reserve = 3.0;
    let suggested = ((l.file_gb - (vram_gb - reserve)) / per_layer).ceil().clamp(0.0, layers as f64) as i64;
    let mut warnings: Vec<String> = vec![];
    if headroom < 1.0 { warnings.push(format!("The weights alone (about {gpu_weights:.1} GB on the GPU) leave only {headroom:.1} GB of a {vram_gb:.0} GB card: it will not fit. Raise experts-on-CPU.")); }
    else if headroom < reserve { warnings.push(format!("About {headroom:.1} GB would be left for the context cache and compute buffers; a long context usually needs more than {reserve:.0} GB, so this may not fit. Raise experts-on-CPU or lower the context.")); }
    if n_cpu_moe > layers { warnings.push(format!("Experts on CPU ({n_cpu_moe}) is more than the model's {layers} expert layers; that is all of them.")); }
    json!({
        "label": "rough estimate, not a measurement",
        "file_gb": l.file_gb, "quant": l.file_quant,
        "moe_layers": layers, "moe_layers_from": if n_moe_layers.filter(|n| *n > 0).is_some() { "studio" } else { "assumed" },
        "n_cpu_moe": n_cpu_moe, "gpu_weights_gb": (gpu_weights * 10.0).round() / 10.0, "cpu_weights_gb": (on_cpu * 10.0).round() / 10.0,
        "headroom_gb": (headroom * 10.0).round() / 10.0, "reserve_gb": reserve,
        "suggested_n_cpu_moe": suggested, "fits": headroom >= reserve, "warnings": warnings,
        "note": "Weights are from the published file size (about the quant named); the share that is experts and the layer count are assumptions until Studio reports n_moe_layers. The cache for the context is not estimated: after loading, \"Show what Studio runs\" gives the real figures.",
    })
}

/// The preset the Settings button fills in, with the plain-words notes, for a card of `vram_gb`
pub fn preset(p: &Profile, vram_gb: f64, n_moe_layers: Option<i64>) -> Option<Value> {
    let l = p.load.as_ref()?;
    let est0 = estimate(l, vram_gb, n_moe_layers, 0);
    let by_numbers = est0["suggested_n_cpu_moe"].as_i64().unwrap_or(l.starter_n_cpu_moe);
    let n_cpu_moe = if by_numbers > 0 { by_numbers } else { 0 };
    let est = estimate(l, vram_gb, n_moe_layers, n_cpu_moe);
    let mut settings = json!({
        "max_seq_length": l.context, "cache_type_kv": l.cache_type_kv, "n_parallel": l.n_parallel, "disable_vision": l.disable_vision, "speculative_type": l.speculative_type,
    });
    if n_cpu_moe > 0 {
        settings["gpu_memory_mode"] = json!("manual");
        settings["gpu_layers"] = json!(99);
        settings["n_cpu_moe"] = json!(n_cpu_moe);
    }
    Some(json!({
        "label": l.preset_label, "settings": settings, "gguf_variant": l.file_quant, "estimate": est,
        "explain": [
            format!("Experts on CPU (n_cpu_moe): the quant ({} at about {} GB) is bigger than a 16 GB card. A mixture-of-experts model keeps most of its size in expert layers that only a few of which run per token, so moving some layers' experts to the CPU frees GPU memory for the context. Each layer moved frees room but slows generation a little; use the smallest number that fits.", l.file_quant, l.file_gb),
            format!("KV cache {}: halves the context's memory against f16 with little quality cost; q4_0 saves more but can hurt long-range recall.", l.cache_type_kv),
            "Drafter (DSpark): Studio drops it when experts spill to the CPU, so it is set to off here; it only helps when the whole model sits on the GPU.".to_string(),
            "Text only: vision is off to free its memory; turn it back on if you send pictures to this model.".to_string(),
            "Studio runs the model with its chat template (--jinja); nd-world cannot change that.".to_string(),
        ],
    }))
}

/// The capability report's lines about the loaded model: the profile in force and what Studio's own status says that matters for it
pub fn runtime_notes(p: &Profile, status: &Value) -> Vec<String> {
    let s = p.sampling_plain;
    let f = |v: Option<f64>| v.map(|x| format!("{x}")).unwrap_or_else(|| "-".into());
    let mut out = vec![format!("profile {}: sampling {}/{}/{}/{} (temperature/top_p/top_k/min_p); reasoning in {}{}", p.name, f(s.temperature), f(s.top_p), s.top_k.map(|k| k.to_string()).unwrap_or("-".into()), f(s.min_p), p.reasoning_field,
        if p.none_supported { "; effort none supported" } else { "" })];
    let text = |k: &str| status.get(k).and_then(Value::as_str).filter(|t| !t.is_empty());
    let int = |k: &str| status.get(k).and_then(Value::as_i64).filter(|n| *n > 0);
    if let Some(why) = text("spec_fallback_reason") { out.push(format!("warning: the drafter was dropped ({why})")); }
    if let (Some(want), Some(got)) = (text("cache_type_kv"), text("effective_cache_type_kv")) {
        if want != got { out.push(format!("warning: the KV cache is {got}, not the {want} that was asked for")); }
    }
    if let (Some(l), Some(got)) = (p.load.as_ref(), int("context_length")) {
        if got < l.context { out.push(format!("warning: the context granted is {got} tokens, below this profile's {} target", l.context)); }
    }
    if let (Some(_), Some(n)) = (p.load.as_ref(), int("n_cpu_moe")) {
        out.push(format!("note: {n} expert layer(s) on the CPU; {}", p.quirks.iter().find(|q| q.contains("issue 32755")).copied().unwrap_or("")));
    }
    if p.load.as_ref().is_some_and(|l| l.disable_vision) && status.get("is_vision").and_then(Value::as_bool) == Some(true) {
        out.push("note: the vision part is loaded and uses GPU memory; load text-only if you do not send pictures".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_through_folders_quants_and_spellings() {
        for m in ["unsloth/Inkling-2-Mini-GGUF", "unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_XL", "Inkling_2_Mini", "inkling2mini", "C:\\models\\Inkling-2-Mini-UD-Q3_K_XL.gguf", "thinkingmachines/Inkling-2-Mini"] {
            assert_eq!(for_model(m).map(|p| p.id), Some("inkling-2-mini"), "{m}");
        }
        for m in ["unsloth/Inkling-2-Small-GGUF", "thinkingmachines/Inkling-2", "mini-inkling", "gemma-4-26b", "", "unsloth/Qwen3-8B-GGUF"] {
            assert!(for_model(m).is_none(), "{m}");
        }
        assert_eq!(for_model("unsloth/Qwen3.8-27B-GGUF:UD-Q4_K_XL").map(|p| p.id), Some("qwen3.8"));
        assert!(for_model("Qwen3-8B").is_none() && for_model("qwen3.6-27b").is_none());
    }

    #[test]
    fn precedence_runs_request_model_global_profile() {
        let m = |v: Value| v.as_object().unwrap().clone();
        let per = m(json!({"unsloth/Inkling-2-Mini-GGUF": {"options": {"top_p": 0.9}}}));
        let global = m(json!({"temperature": 0.5, "top_k": 40}));
        let r = resolve(&global, &per, "unsloth/Inkling-2-Mini-GGUF", true, &m(json!({"temperature": 0.2})));
        let get = |k: &str| r.iter().find(|x| x.0 == k).map(|x| (x.1.clone(), x.2.clone()));
        assert_eq!(get("temperature"), Some((json!(0.2), Layer::Request)));
        assert_eq!(get("top_p"), Some((json!(0.9), Layer::Model)));
        assert_eq!(get("top_k"), Some((json!(40), Layer::Global)));
        assert_eq!(get("min_p"), Some((json!(0.0), Layer::Profile)));
        // switched off: no profile layer
        let off = m(json!({"unsloth/Inkling-2-Mini-GGUF": {"profile": false}}));
        assert!(resolve(&Map::new(), &off, "unsloth/Inkling-2-Mini-GGUF", true, &Map::new()).is_empty());
        // another model: nothing
        assert!(resolve(&Map::new(), &Map::new(), "gemma", true, &Map::new()).is_empty());
    }

    #[test]
    fn qwen_sampling_follows_thinking() {
        let p = for_model("Qwen3.8-27B").unwrap();
        assert_eq!(p.sampling(true).temperature, Some(1.0));
        assert_eq!(p.sampling(false).top_p, Some(0.8));
    }

    #[test]
    fn the_estimate_picks_and_checks_experts_on_cpu() {
        let p = for_model("Inkling-2-Mini").unwrap();
        let l = p.load.as_ref().unwrap();
        let none = estimate(l, 16.0, Some(24), 0);
        assert_eq!(none["fits"], false, "{none}");
        assert!(!none["warnings"].as_array().unwrap().is_empty());
        let pre = preset(p, 16.0, Some(24)).unwrap();
        let n = pre["settings"]["n_cpu_moe"].as_i64().unwrap();
        assert!((1..=24).contains(&n), "{pre}");
        assert_eq!(pre["estimate"]["fits"], true, "{pre}");
        assert_eq!(pre["settings"]["gpu_memory_mode"], "manual");
        // a 24 GB card needs none
        let big = preset(p, 24.0, Some(24)).unwrap();
        assert!(big["settings"].get("n_cpu_moe").is_none(), "{big}");
        // more than the model has is called out
        assert!(!estimate(l, 16.0, Some(24), 30)["warnings"].as_array().unwrap().is_empty());
    }
}
