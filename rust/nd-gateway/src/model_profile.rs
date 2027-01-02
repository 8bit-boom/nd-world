//! Per-model PROFILES: what is known about how a particular model wants to be run (sampling, how its reasoning works, a sensible Studio load for a 16 GB card,
//! quirks). A profile is advice with a source. Sampling order, strongest first: a request's own options > the Workbench project's > the profile's recommendation
//! (unless the user switched the profile off for that model) > the model's own override in Settings > the global Settings values > nothing. A model that matches
//! no profile behaves exactly as before. Add a profile by adding a `Profile` to `PROFILES` (see docs/MODEL_PROFILES.md: sources, verified vs assumed).
use serde_json::{json, Map, Value};

/// The sampling a profile recommends; `None` = the profile has no opinion (the model/Studio default stays)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sampling {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<i64>,
    pub min_p: Option<f64>,
    pub presence_penalty: Option<f64>,
}

impl Sampling {
    pub fn to_options(&self) -> Map<String, Value> {
        let mut o = Map::new();
        if let Some(v) = self.temperature { o.insert("temperature".into(), json!(v)); }
        if let Some(v) = self.top_p { o.insert("top_p".into(), json!(v)); }
        if let Some(v) = self.top_k { o.insert("top_k".into(), json!(v)); }
        if let Some(v) = self.min_p { o.insert("min_p".into(), json!(v)); }
        if let Some(v) = self.presence_penalty { o.insert("presence_penalty".into(), json!(v)); }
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
    /// A starting `n_cpu_moe` for a 16 GB card when the numbers above cannot be used (Unsloth's T4 benchmark ran this many expert layers on the CPU)
    pub starter_n_cpu_moe: i64,
    /// A dense (not mixture-of-experts) model: its layers are placed on the GPU or the CPU whole (`gpu_layers`), and the context cache is sized from its attention layout
    pub dense: Option<DenseAdvice>,
}

/// One load where Studio places the model itself (`gpu_memory_mode: auto`): the file and what to ask for. The numbers are section 2 of
/// docs/WORKBENCH_LARGE_MODELS_PLAN.md: computed from file sizes and the layout, never measured.
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    pub label: &'static str,
    pub file_quant: &'static str,
    pub file_gb: f64,
    pub context: i64,
    pub vision: bool,
}

const fn pre(label: &'static str, file_quant: &'static str, file_gb: f64, context: i64, vision: bool) -> Preset {
    Preset { label, file_quant, file_gb, context, vision }
}

const INKLING_PRESETS: &[Preset] = &[pre("Inkling 2 Mini \u{2014} fits whole", "UD-Q3_K_XL", 13.63, 65_536, true), pre("Inkling 2 Mini \u{2014} quality", "UD-Q4_K_XL", 17.63, 65_536, false)];
const QWEN35_35B_PRESETS: &[Preset] = &[pre("Qwen3.5 35B \u{2014} balanced", "UD-Q4_K_XL", 22.24, 65_536, true)];
const QWEN36_35B_PRESETS: &[Preset] = &[pre("Qwen3.6 35B \u{2014} balanced", "UD-Q4_K_XL", 22.36, 65_536, true)];
const QWEN4_35B_PRESETS: &[Preset] = &[pre("Qwen4 35B \u{2014} balanced", "UD-Q3_K_XL", 19.36, 65_536, true), pre("Qwen4 35B \u{2014} long", "UD-Q3_K_XL", 19.36, 131_072, false),
    pre("Qwen4 35B \u{2014} little RAM", "UD-IQ2_M", 15.09, 65_536, false)];
const QWEN38_27B_PRESETS: &[Preset] = &[pre("Qwen3.8 27B \u{2014} quality", "UD-Q3_K_XL", 13.15, 32_768, false), pre("Qwen3.8 27B \u{2014} long", "UD-IQ3_S", 12.04, 65_536, false),
    pre("Qwen3.8 27B \u{2014} pictures", "UD-IQ3_XXS", 10.93, 65_536, true)];

/// Only the `Q2_0` file: the publisher's `PTQ1_0` and `PQ2_0` files need their own llama.cpp fork
const BONSAI27_PRESETS: &[Preset] = &[pre("Ternary Bonsai 2.5 27B \u{2014} balanced", "Q2_0", 7.67, 65_536, true), pre("Ternary Bonsai 2.5 27B \u{2014} long", "Q2_0", 7.67, 131_072, true)];

/// What a fit estimate for a dense model needs, from the model's own config
#[derive(Clone, Copy, Debug)]
pub struct DenseAdvice {
    /// transformer layers (the weight file is spread over them evenly in the estimate)
    pub layers: i64,
    /// the K+V cache bytes one token costs at f16 (only the full-attention layers have one)
    pub kv_bytes_per_token_f16: i64,
    /// GB kept for compute buffers, the CUDA context and the display: an assumption
    pub other_gb: f64,
    /// the mmproj (vision) file, GB, freed when vision is off
    pub mmproj_gb: f64,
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
    /// the template accepts the effort `none` (a short answer without a reasoning phase). nd-world sends it only when the model's "no-thinking for short steps" switch is on
    pub none_supported: bool,
    /// the template has an on/off switch (`enable_thinking`), as Qwen3.x's does: "not thinking" is that switch, never an effort level
    pub thinking_switch: bool,
    /// the template opens the reasoning block itself (the prompt ends in `<think>`), so a server that does not split it returns the reasoning with only a closing tag
    pub think_open_in_prompt: bool,
    /// the levels to offer when Studio has not reported them, lowest first (without `none`)
    pub effort_levels: &'static [&'static str],
    /// other spellings the template accepts (Qwen3.8 reads `high` as `xhigh`)
    pub effort_aliases: &'static [&'static str],
    /// the context the model supports natively (tokens)
    pub native_context: i64,
    /// where the reasoning comes back (`reasoning_content` on the message / delta)
    pub reasoning_field: &'static str,
    /// the numbers for placing the model by hand ("Advanced" in the panel), which also sizes the older estimate
    pub load: Option<LoadAdvice>,
    /// loads where Studio places the model itself, the recommended way (the first one is the default); empty = none known
    pub presets: &'static [Preset],
    pub quirks: &'static [&'static str],
    /// what the profile rests on, for the Settings page
    pub sources: &'static [&'static str],
    /// the model's size and attention layout; `None` when the profile covers several sizes (the name then says the size)
    pub layout: Option<Layout>,
    /// a file below this quant is too compressed to be trusted with long instructions (the Compact tier, `world_workbench::light`); only meaningful above 12B
    pub compact_below: &'static str,
    /// other sampling for the model's smallest quants: (quant, thinking, not thinking)
    pub low_quant: Option<LowQuant>,
}

/// What a model weighs and what its context costs (from its own `config.json`, unless a comment says otherwise)
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// parameters, in billions
    pub billions: f64,
    pub layers: i64,
    /// share of the weights that are routed experts (0 = a dense model)
    pub expert_share: f64,
    /// context cache bytes per token at f16 (only the full-attention layers keep one); `None` = not known
    pub kv_bytes_per_token_f16: Option<i64>,
    /// the mmproj (vision) part, GB
    pub mmproj_gb: f64,
}

/// Sampling that replaces the profile's for particular quant files
#[derive(Clone, Copy, Debug)]
pub struct LowQuant {
    pub quants: &'static [&'static str],
    pub sampling_think: Sampling,
    pub sampling_plain: Sampling,
}

/// The quant named in a model name or file variant (`…:UD-IQ3_XXS` -> `iq3_xxs`, `Q4_K_M` -> `q4_k_m`, `ternary`); the last one named wins, so a variant
/// appended to a name (`model:variant`) beats what the name itself says
pub fn quant_tag(text: &str) -> Option<String> {
    let low = text.to_lowercase();
    let tokens: Vec<&str> = low.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let head = |t: &str| {
        let b = t.strip_prefix('i').unwrap_or(t);
        matches!(t, "ternary" | "tq1" | "tq2" | "bf16" | "f16" | "f32") || (b.len() == 2 && b.starts_with('q') && matches!(b.as_bytes()[1], b'1'..=b'8'))
    };
    let at = tokens.iter().rposition(|t| head(t))?;
    let mut out = tokens[at].to_string();
    for t in &tokens[at + 1..] {
        if !matches!(*t, "xxs" | "xs" | "xss" | "xxxs" | "s" | "m" | "l" | "xl" | "k" | "nl" | "0" | "1") {
            break;
        }
        out.push('_');
        out.push_str(t);
    }
    Some(out)
}

/// How much is left of a model in a quant file: a higher number is less compression. Only the order matters.
pub fn quant_rank(quant: &str) -> u32 {
    let q = quant.to_lowercase();
    let (head, rest) = q.split_once('_').unwrap_or((q.as_str(), ""));
    match head {
        "ternary" | "tq1" | "tq2" | "q1" | "iq1" => 10,
        "q2" | "iq2" => match rest { "xxs" => 20, "xs" => 21, "s" => 22, "m" => 23, _ => 24 },
        "q3" | "iq3" => match rest { "xxs" => 30, "xs" | "xss" => 31, "s" => 32, _ => 33 },
        "f16" | "bf16" | "f32" => 160,
        h => h.trim_start_matches('i').trim_start_matches('q').parse::<u32>().map_or(160, |n| n * 10),
    }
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

fn is_ternary_bonsai_27b(n: &str) -> bool {
    // "2.5" only: Ternary-Bonsai-2-27B and the 1-bit Bonsai-27B are other models
    squash(n).contains("ternarybonsai2527b")
}

fn is_qwen35(n: &str) -> bool {
    n.contains("qwen3.5")
}

fn is_qwen38(n: &str) -> bool {
    // "qwen3.8" with the dot: Qwen3-8B is another (small) model
    n.contains("qwen3.8")
}

fn has_size(n: &str, size: &str) -> bool {
    n.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.')).any(|t| t == size)
}

fn is_qwen35_27b(n: &str) -> bool {
    is_qwen35(n) && has_size(n, "27b")
}

fn is_qwen35_35b(n: &str) -> bool {
    is_qwen35(n) && has_size(n, "35b")
}

fn is_qwen36_27b(n: &str) -> bool {
    n.contains("qwen3.6") && has_size(n, "27b")
}

fn is_qwen36_35b(n: &str) -> bool {
    n.contains("qwen3.6") && has_size(n, "35b")
}

fn is_qwen4_35b(n: &str) -> bool {
    n.contains("qwen4") && has_size(n, "35b")
}

const INKLING_SAMPLING: Sampling = Sampling { temperature: Some(1.0), top_p: Some(1.0), top_k: Some(0), min_p: Some(0.0), presence_penalty: None };

/// The Qwen3.x / Qwen4 pair: 1.0 / 0.95 / 20 / 0 while thinking, 0.7 / 0.8 / 20 / 0 while not, with the presence penalty each model lists for the two
const fn qwen(temperature: f64, top_p: f64, presence: f64) -> Sampling {
    Sampling { temperature: Some(temperature), top_p: Some(top_p), top_k: Some(20), min_p: Some(0.0), presence_penalty: Some(presence) }
}

/// The 27B layout (3.5, 3.6 and 3.8 have the same `config.json` numbers): 64 layers, 16 with full attention, 4 KV heads, head_dim 256
const LAYOUT_27B: Layout = Layout { billions: 27.0, layers: 64, expert_share: 0.0, kv_bytes_per_token_f16: Some(65_536), mmproj_gb: 0.93 };
/// The 35B-A3B layout (3.5, 3.6, 4): 40 layers, 10 with full attention, 2 KV heads, head_dim 256; 256 experts x 3 matrices x 2048 x 512 x 40 layers = 32 B of 35 B
const LAYOUT_35B: Layout = Layout { billions: 35.0, layers: 40, expert_share: 0.92, kv_bytes_per_token_f16: Some(20_480), mmproj_gb: 0.9 };

/// What a 27B or 35B of the Qwen3.5 / 3.6 family shares: a thinking switch and no effort levels, `<think>` opened by the template
const fn qwen_switch(id: &'static str, name: &'static str, matches: fn(&str) -> bool, think: Sampling, plain: Sampling, layout: Layout, presets: &'static [Preset], quirks: &'static [&'static str], sources: &'static [&'static str]) -> Profile {
    Profile {
        id, name, matches, sampling_think: think, sampling_plain: plain,
        effort_only: false, none_supported: false, thinking_switch: true, think_open_in_prompt: true,
        effort_levels: &[], effort_aliases: &[], native_context: 262_144, reasoning_field: "reasoning_content", load: None, presets,
        quirks, sources, layout: Some(layout), compact_below: "iq3_s", low_quant: None,
    }
}

const SWITCH_ONLY: &str = "Thinking is switched per request with the template's enable_thinking. It has no effort levels, so the Workbench's Low, Medium and High choose how much of your world is read, not how hard it thinks.";

pub const PROFILES: &[Profile] = &[
    Profile {
        id: "inkling-2-mini",
        name: "Inkling 2 Mini",
        matches: is_inkling_mini,
        sampling_think: INKLING_SAMPLING,
        sampling_plain: INKLING_SAMPLING,
        effort_only: true,
        none_supported: true,
        thinking_switch: false,
        think_open_in_prompt: false,
        // the chat template's own map (the GGUF carries the identical template): none 0, minimal 0.1, low 0.2, medium 0.7, high 0.9, xhigh 0.99, max 0.99; unset = 0.9
        effort_levels: &["minimal", "low", "medium", "high", "xhigh", "max"],
        effort_aliases: &[],
        native_context: 1_048_576,
        reasoning_field: "reasoning_content",
        load: Some(LoadAdvice {
            preset_label: "Inkling 2 Mini \u{2014} 16 GB",
            context: 65536,
            cache_type_kv: "q8_0",
            n_parallel: 1,
            disable_vision: true,
            speculative_type: "off",
            file_gb: 17.63,
            file_quant: "UD-Q4_K_XL",
            assumed_moe_layers: 24,
            // 128 experts x 3 matrices x 2304 x 1152 x 24 layers = 24.5 B of the 26.2 B parameters (config.json): about 93 %
            expert_share: 0.93,
            starter_n_cpu_moe: 5,
            dense: None,
        }),
        presets: INKLING_PRESETS,
        quirks: &[
            "A mixture-of-experts thinking model: its reasoning comes back separately (reasoning_content), the answer in content.",
            "Reasoning is set by the effort level alone: the template maps none, minimal, low, medium, high, xhigh and max to numbers (xhigh and max are both 0.99; with no level it uses 0.9, which is high) and has no thinking on/off switch. An unknown level is a template error.",
            "The model card says setting the effort to its minimum does not fully disable reasoning. nd-world therefore never sends effort none by itself: short and structured steps use the lowest level the model offers (minimal), and chat keeps the Effort you chose. A per-model switch (\"no-thinking for short steps\", off by default) brings the old effort none back; it is experimental because one unverified report says Studio then leaks thinking into the answer. If a leaked reasoning block does reach an answer, nd-world strips it and logs a warning.",
            "Unsloth recommends temperature 1.0, top_p 1.0, top_k 0 (off), min_p 0.0 and running with --jinja; the model's own generation_config says temperature 1.0. These values beat the Settings tab while the profile is on.",
            "Layers 6-17 of its 24 (the middle twelve) run three times per token (5.4 B effective active parameters, 3.4 B per pass). The model card warns it can get stuck in long reasoning loops: keep an output limit.",
            "Looped-layer support is new in runtimes. Unsloth's page says its prebuilt llama.cpp and Studio load the root GGUFs; mainline llama.cpp reads the Mainline_Support files from build b12611 on (older builds give wrong output). A report (llama.cpp issue 32755, not re-read: github.com was not reachable) says experts kept on the CPU gave garbage on long prompts; if long prompts turn to repeated characters, update Studio's llama.cpp or lower n_cpu_moe.",
            "Studio drops the DSpark drafter when experts spill to the CPU (not stated on the Unsloth pages; Studio's status report says so when it does), so the hand-placed preset turns it off; the automatic presets leave it to Studio.",
            "It accepts images (vision, text out) but not audio (the template refuses audio parts); turning vision off frees the memory the mmproj (0.64 GB) and image part use.",
        ],
        sources: &[
            "Unsloth Inkling 2 Mini guide (unsloth.ai/docs/models/inkling-2-mini): recommended sampling, UD-Q4_K_XL 17.63 GB, Q8_0 KV costs 3-7 % speed, T4 16 GB benchmark with 5 MoE layers on the CPU (read)",
            "Hugging Face unsloth/Inkling-2-Mini-GGUF README and chat template, Mainline_Support/README.md (read)",
            "Hugging Face thinkingmachines/Inkling-2-Mini README, chat_template.jinja, config.json, generation_config.json (read)",
            "llama.cpp issue 32755 (not read: github.com not reachable from the session)",
        ],
        // the context cache size was not read from its layout
        layout: Some(Layout { billions: 26.4, layers: 24, expert_share: 0.93, kv_bytes_per_token_f16: None, mmproj_gb: 0.64 }),
        compact_below: "iq3_s",
        low_quant: None,
    },
    qwen_switch("qwen3.5-27b", "Qwen3.5 27B", is_qwen35_27b, qwen(1.0, 0.95, 1.5), qwen(0.7, 0.8, 1.5), LAYOUT_27B, &[],
        &[SWITCH_ONLY,
          "Sampling (Unsloth and Qwen's card agree): thinking 1.0 / 0.95 / top_k 20 / min_p 0, presence 1.5; non-thinking 0.7 / 0.8 / 20 / 0, presence 1.5. For precise work Qwen lists temperature 0.6 and presence 0.",
          "A dense 27B: all of it is read for every token. UD-Q3_K_XL is 14.44 GB, UD-Q4_K_XL 17.62 GB (Unsloth repository)."],
        &["Unsloth Qwen3.5 guide (unsloth.ai/docs/models/qwen3.5) (read)", "Hugging Face Qwen/Qwen3.5-27B README, config.json, chat template; unsloth/Qwen3.5-27B-GGUF file list (read)"]),
    qwen_switch("qwen3.5-35b-a3b", "Qwen3.5 35B-A3B", is_qwen35_35b, qwen(1.0, 0.95, 1.5), qwen(0.7, 0.8, 1.5), LAYOUT_35B, QWEN35_35B_PRESETS,
        &[SWITCH_ONLY,
          "Sampling (Unsloth and Qwen's card agree): thinking 1.0 / 0.95 / top_k 20 / min_p 0, presence 1.5; non-thinking 0.7 / 0.8 / 20 / 0, presence 1.5. For precise work Qwen lists temperature 0.6 and presence 0.",
          "A mixture-of-experts model (3 B of 35 B active per token), so some experts may stay in system memory. UD-IQ3_S is 13.58 GB, UD-Q4_K_XL 22.24 GB (Unsloth repository)."],
        &["Unsloth Qwen3.5 guide (unsloth.ai/docs/models/qwen3.5) (read)", "Hugging Face Qwen/Qwen3.5-35B-A3B README, config.json, chat template; unsloth/Qwen3.5-35B-A3B-GGUF file list (read)"]),
    qwen_switch("qwen3.6-27b", "Qwen3.6 27B", is_qwen36_27b, qwen(1.0, 0.95, 0.0), qwen(0.7, 0.8, 1.5), LAYOUT_27B, &[],
        &[SWITCH_ONLY,
          "Sampling (Unsloth and Qwen's card agree): thinking 1.0 / 0.95 / top_k 20 / min_p 0, presence 0; non-thinking 0.7 / 0.8 / 20 / 0, presence 1.5.",
          "The template can keep earlier turns' reasoning (preserve_thinking). A dense 27B: UD-Q3_K_XL is 14.47 GB, UD-Q4_K_XL 17.61 GB (Unsloth repository)."],
        &["Unsloth Qwen3.6 guide (unsloth.ai/docs/models/qwen3.6) (read)", "Hugging Face Qwen/Qwen3.6-27B README, config.json, chat template; unsloth/Qwen3.6-27B-GGUF file list (read)"]),
    qwen_switch("qwen3.6-35b-a3b", "Qwen3.6 35B-A3B", is_qwen36_35b, qwen(1.0, 0.95, 0.0), qwen(0.7, 0.8, 1.5), LAYOUT_35B, QWEN36_35B_PRESETS,
        &[SWITCH_ONLY,
          "Sampling: thinking 1.0 / 0.95 / top_k 20 / min_p 0, non-thinking 0.7 / 0.8 / 20 / 0 with presence 1.5. While thinking, Unsloth lists presence 0 (used here); Qwen's own 35B card lists 1.5. If answers loop, set 1.5.",
          "The template can keep earlier turns' reasoning (preserve_thinking). A mixture-of-experts model: UD-IQ3_S is 13.68 GB, UD-Q4_K_XL 22.36 GB (Unsloth repository)."],
        &["Unsloth Qwen3.6 guide (unsloth.ai/docs/models/qwen3.6) (read)", "Hugging Face Qwen/Qwen3.6-35B-A3B README, config.json, chat template; unsloth/Qwen3.6-35B-A3B-GGUF file list (read)"]),
    Profile {
        id: "qwen4-35b-a3b",
        name: "Qwen4 35B-A3B",
        matches: is_qwen4_35b,
        sampling_think: qwen(1.0, 0.95, 0.0),
        sampling_plain: qwen(0.7, 0.8, 1.5),
        effort_only: false,
        none_supported: false,
        thinking_switch: true,
        // its template is a Python encoder that was not run: the closing-tag-only case is handled for it as for the other Qwens
        think_open_in_prompt: true,
        // Qwen's encoder accepts off, low, high (default) and xhigh and raises on anything else; "off" is the thinking switch here
        effort_levels: &["low", "high", "xhigh"],
        effort_aliases: &[],
        native_context: 1_048_576,
        reasoning_field: "reasoning_content",
        load: None,
        presets: QWEN4_35B_PRESETS,
        quirks: &[
            "Thinking is a switch (enable_thinking) plus reasoning_effort low, high (default) and xhigh; there is no medium. Off means the switch off; an effort level together with the switch off is an error, so nd-world never sends both.",
            "Sampling (Unsloth and Qwen's card agree): thinking 1.0 / 0.95 / top_k 20 / min_p 0, presence 0; non-thinking 0.7 / 0.8 / 20 / 0, presence 1.5. For UD-IQ1_S, UD-IQ1_M and UD-IQ2_XXS Unsloth sets min_p 0.01 and presence 1.5 against loops.",
            "Qwen writes the effort as the first line of the system prompt, so changing it between requests makes the server read the whole prompt again.",
            "A mixture-of-experts model with an 11.5 GB lookup table (engram) that Studio reads from the SSD. UD-Q3_K_XL is Unsloth's pick for a 16 GB card.",
        ],
        sources: &[
            "Unsloth Qwen4 guide (unsloth.ai/docs/models/qwen4): sampling, efforts, low-quant settings, quant table (read)",
            "Hugging Face Qwen/Qwen4-35B-A3B README, config.json, encoding_qwen4.py; unsloth/Qwen4-35B-A3B-GGUF file list (read)",
        ],
        layout: Some(LAYOUT_35B),
        compact_below: "iq2_xs",
        low_quant: Some(LowQuant {
            quants: &["iq1_s", "iq1_m", "iq2_xxs"],
            sampling_think: Sampling { temperature: Some(1.0), top_p: Some(0.95), top_k: Some(20), min_p: Some(0.01), presence_penalty: Some(1.5) },
            sampling_plain: Sampling { temperature: Some(0.7), top_p: Some(0.8), top_k: Some(20), min_p: Some(0.01), presence_penalty: Some(1.5) },
        }),
    },
    Profile {
        id: "qwen3.5",
        name: "Qwen3.5",
        matches: is_qwen35,
        sampling_think: qwen(1.0, 0.95, 1.5),
        sampling_plain: qwen(0.7, 0.8, 1.5),
        effort_only: false,
        none_supported: false,
        thinking_switch: true,
        think_open_in_prompt: true,
        // the template has the on/off switch only: no reasoning_effort is ever sent
        effort_levels: &[],
        effort_aliases: &[],
        native_context: 262_144,
        reasoning_field: "reasoning_content",
        load: None,
        presets: &[],
        quirks: &[
            SWITCH_ONLY,
            "Sampling (Unsloth's table): thinking 1.0 / 0.95 / top_k 20 / min_p 0; non-thinking 0.7 / 0.8 / 20 / 0; presence penalty 1.5 for both, which is sent (it beats the Settings value; a project or request value beats it). JSON steps are always sent 0.",
            "9B sizes: Q4_K_M 5.7 GB, Q6_K 7.5 GB, Q8_0 9.5 GB. On a 16 GB card Q6 or Q8 fits whole, so a 2-bit quant only costs quality.",
            "Unsloth: if the output is gibberish, check the context length is not set too low, or load with the KV cache in bf16.",
        ],
        sources: &[
            "Unsloth Qwen3.5 guide (unsloth.ai/docs/models/qwen3.5): sampling table, thinking switch (read)",
            "Hugging Face unsloth/Qwen3.5-9B-GGUF README and file sizes (read)",
        ],
        layout: None,
        compact_below: "iq3_s",
        low_quant: None,
    },
    Profile {
        id: "qwen3.8",
        name: "Qwen3.8",
        matches: is_qwen38,
        sampling_think: qwen(1.0, 0.95, 0.0),
        sampling_plain: qwen(0.7, 0.8, 1.5),
        effort_only: false,
        none_supported: false,
        thinking_switch: true,
        think_open_in_prompt: true,
        // the template accepts xhigh (default), medium and low, and reads `high` as xhigh; anything else (none, minimal, max) raises an error
        effort_levels: &["low", "medium", "high", "xhigh"],
        effort_aliases: &["high"],
        native_context: 262_144,
        reasoning_field: "reasoning_content",
        load: Some(LoadAdvice {
            preset_label: "Qwen3.8 27B \u{2014} 16 GB",
            context: 32768,
            cache_type_kv: "q8_0",
            n_parallel: 1,
            disable_vision: true,
            speculative_type: "off",
            file_gb: 17.66,
            file_quant: "UD-Q4_K_XL",
            assumed_moe_layers: 0,
            expert_share: 0.0,
            starter_n_cpu_moe: 0,
            // config.json: 64 layers, every 4th is full attention (16), 4 KV heads, head_dim 256: 16 x 2 x 4 x 256 x 2 bytes = 65,536 bytes per token at f16
            dense: Some(DenseAdvice { layers: 64, kv_bytes_per_token_f16: 65_536, other_gb: 1.5, mmproj_gb: 0.93 }),
        }),
        presets: QWEN38_27B_PRESETS,
        quirks: &[
            "A dense 27B vision-language model (64 layers, 262,144 tokens native context, extendable to 1M with YaRN). Thinking is ON by default and is switched per request with the template's enable_thinking; when it is off the template adds an empty think block and the model answers directly.",
            "Reasoning depth is reasoning_effort, only while thinking is on: xhigh (default), high, medium, low (high is read as xhigh by Unsloth's GGUF template only; Qwen's own template rejects it, so if a request fails with a template error, avoid high). Effort none, minimal or max is a template error, so nd-world never sends them to this model and \"off\" means thinking switched off, not an effort level.",
            "With thinking on the template ends the prompt with an opening <think>, so the reasoning arrives with only a closing </think> unless the server splits it into reasoning_content. nd-world strips either form from saved answers.",
            "The template keeps earlier turns' reasoning unless preserve_thinking is false; nd-world sends it back only inside one agent run, not in the chat.",
            "Sampling (Unsloth and the official page agree): thinking 1.0 / 0.95 / top_k 20 / min_p 0; non-thinking 0.7 / 0.8 / 20 / 0. Presence penalty 0 (thinking) and 1.5 (non-thinking), both sent; JSON steps are always sent 0.",
            "Unsloth: 4-bit quants need 16-19 GB of memory in total (RAM + VRAM); MTP (the drafter) needs 1-2 GB more. UD-Q4_K_XL is 17.66 GB, so on a 16 GB card some layers stay on the CPU; UD-IQ4_XS (14.35 GB) or UD-Q3_K_XL (13.15 GB) fit much more of the model on the GPU.",
        ],
        sources: &[
            "Unsloth Qwen3.8 guide (unsloth.ai/docs/models/qwen3.8): sampling sets, reasoning_effort levels, memory table, MTP headroom (read)",
            "Hugging Face unsloth/Qwen3.8-27B-GGUF and Qwen/Qwen3.8-27B README, chat template (the GGUF carries Qwen's own), config.json, file sizes (read)",
        ],
        layout: Some(LAYOUT_27B),
        compact_below: "iq3_s",
        low_quant: None,
    },
    Profile {
        id: "ternary-bonsai-2.5-27b",
        name: "Ternary Bonsai 2.5 27B",
        matches: is_ternary_bonsai_27b,
        sampling_think: qwen(1.0, 0.95, 0.0),
        sampling_plain: qwen(0.7, 0.8, 1.5),
        effort_only: false,
        none_supported: false,
        thinking_switch: true,
        think_open_in_prompt: true,
        // the card lists xhigh (default) and medium; low is accepted by the base template but behaves like xhigh, so it is not offered
        effort_levels: &["medium", "xhigh"],
        effort_aliases: &[],
        native_context: 262_144,
        reasoning_field: "reasoning_content",
        load: None,
        presets: BONSAI27_PRESETS,
        quirks: &[
            "PrismML's ternary (very low bit) version of Qwen3.8 27B: dense, 64 layers, 262,144 tokens native context. Apache 2.0.",
            "Files: Q2_0 (7.67 GB) runs on stock llama.cpp from build b11556; the publisher warns that older builds load it without any warning and produce garbage. PTQ1_0 (5.99 GB) and PQ2_0 (7.25 GB) need PrismML's llama.cpp fork, so the presets use Q2_0. If answers are nonsense, update Studio's llama.cpp first.",
            "Thinking is ON by default and is switched with enable_thinking. Effort is xhigh (default) or medium; the publisher says low is not supported.",
            "Sampling (model card): thinking 1.0 / 0.95 / top_k 20 / min_p 0, presence 0; non-thinking 0.7 / 0.8 / 20 / 0, presence 1.5. llama.cpp's own min_p is 0.05, which is why 0 is sent.",
            "Because the file is so compressed, nd-world treats it as Compact (shorter instructions, less of your world read at once). Set Small model to Off in the Workbench to give it the full instructions.",
            "Pictures need the vision file (mmproj, 0.63 or 0.93 GB) beside the model. The drafter comes as a separate -mtp file and is left off.",
        ],
        sources: &[
            "Hugging Face prism-ml/Ternary-Bonsai-2.5-27B-GGUF model card and file list (read)",
            "Hugging Face Qwen/Qwen3.8-27B config.json and chat_template.jinja, the base model (read; the GGUF's own embedded template was not read)",
        ],
        layout: Some(LAYOUT_27B),
        compact_below: "iq3_s",
        low_quant: None,
    },
];

/// The profile for a model name as Studio / the settings spell it, if any. The file's own name is read first, then the whole id (a download folder such as
/// `models--unsloth--Qwen3.8-27B-GGUF/snapshots/1a2b/model.gguf` names the model only there). `_` for the dot of a version (`Qwen3_8-27B`) reads the same.
pub fn for_model(model: &str) -> Option<&'static Profile> {
    let n = base_name(model);
    if n.is_empty() { return None; }
    let whole = model.trim().to_lowercase().replace('\\', "/");
    [n, whole].iter().map(|s| dotted(s)).find_map(|s| PROFILES.iter().find(|p| (p.matches)(&s)))
}

/// `qwen3_8` / `qwen-3.8` / `qwen 3.8` as `qwen3.8`, for the Qwen versions that have profiles; `Qwen3-8B` (another, small model) stays as it is
fn dotted(name: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"qwen[-_ .]?3[_.]([5-8])([^0-9a-z]|_|$)").expect("a fixed pattern"));
    re.replace_all(name, "qwen3.$1$2").replace("qwen-4", "qwen4").replace("qwen_4", "qwen4")
}

/// The profile with this id (the ones the Workbench selector offers)
pub fn by_id(id: &str) -> Option<&'static Profile> {
    PROFILES.iter().find(|p| p.id == id)
}

/// Every profile, for the selector: (id, name)
pub fn all() -> Vec<(&'static str, &'static str)> {
    PROFILES.iter().map(|p| (p.id, p.name)).collect()
}

// ── what Studio really has loaded ────────────────────────────────────────────

/// (asked name, the model Studio said was loaded when it was last asked about that name): requests name the model set in Settings, Studio answers with the
/// one it holds, and the profile must be that one's
static LOADED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Remember what `/api/inference/status` answered when asked about `asked` (world_workbench::refresh_levels)
pub(crate) fn note_loaded(asked: &str, loaded: &str) {
    if asked.is_empty() || loaded.is_empty() { return; }
    if let Ok(mut l) = LOADED.lock() {
        l.retain(|e| e.0 != asked);
        l.push((asked.to_string(), loaded.to_string()));
    }
}

/// The model that answers a request naming `model`: what Studio last said was loaded, else the name itself
pub fn detected(model: &str) -> String {
    LOADED.lock().ok().and_then(|l| l.iter().find(|e| e.0 == model).map(|e| e.1.clone())).unwrap_or_else(|| model.to_string())
}

/// The reserved entry of a project's own choice of profile in `per_model` (the Workbench selector; `settings::backend_for`)
pub const FORCED_KEY: &str = "__project_profile__";

/// The profile the project chose by hand, if it chose one
pub fn forced(per_model: &Map<String, Value>) -> Option<&'static Profile> {
    per_model.get(FORCED_KEY).and_then(|m| m.get("profile")).and_then(Value::as_str).and_then(by_id)
}

impl Profile {
    pub fn sampling(&self, think: bool) -> Sampling {
        if think { self.sampling_think } else { self.sampling_plain }
    }
    /// `sampling`, with the low-quant values when `quant` (from the name or from Studio's `gguf_variant`) is one the profile names
    pub fn sampling_for(&self, quant: Option<&str>, think: bool) -> Sampling {
        match (self.low_quant, quant) {
            (Some(l), Some(q)) if l.quants.iter().any(|x| q.eq_ignore_ascii_case(x)) => if think { l.sampling_think } else { l.sampling_plain },
            _ => self.sampling(think),
        }
    }
    /// The model thinks by itself (an effort-only template, or an on/off switch, with levels or without): the Workbench needs no extra written-notes passes
    pub fn native_reasoning(&self) -> bool {
        self.effort_only || self.thinking_switch
    }
    /// The level the template accepts (its own levels, an alias, and `none` where it exists)
    pub fn accepts_effort(&self, e: &str) -> bool {
        self.effort_levels.contains(&e) || self.effort_aliases.contains(&e) || (self.none_supported && e == "none")
    }
    /// The lowest level that is not `none`: what short steps use on an effort-only model
    pub fn lowest_effort(&self) -> Option<&'static str> {
        self.effort_levels.first().copied()
    }
}

/// Where a standard level name sits on the scale; other names have no place
fn level_place(l: &str) -> Option<i32> {
    ["minimal", "low", "medium", "high", "xhigh", "max"].iter().position(|x| *x == l).map(|p| p as i32)
}

/// The level of `levels` nearest to `want` on the scale minimal, low, medium, high, xhigh, max; the higher one on a tie. `None` for names off the scale.
pub fn nearest_level<'a>(want: &str, levels: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let w = level_place(want)?;
    levels.into_iter().filter_map(|l| level_place(l).map(|p| ((p - w).abs(), -p, l))).min_by_key(|x| (x.0, x.1)).map(|x| x.2)
}

/// A profile is in force unless the model's override entry says `"profile": false` (or "off")
pub fn is_off(per_model: &Map<String, Value>, model: &str) -> bool {
    match per_model.get(model).and_then(|m| m.get("profile")) {
        Some(Value::Bool(b)) => !b,
        Some(Value::String(s)) => matches!(s.trim().to_lowercase().as_str(), "off" | "false" | "0" | "no"),
        _ => false,
    }
}

/// (LM-20) Does the model's template keep the reasoning of earlier messages? Qwen3.6, 3.8 and 4 do (their guides); the 3.5 family and Inkling are sent none.
pub(crate) fn keeps_reasoning(per_model: &Map<String, Value>, model: &str) -> bool {
    active(per_model, model).is_some_and(|p| ["qwen3.6", "qwen3.8", "qwen4", "ternary-bonsai"].iter().any(|f| p.id.starts_with(f)))
}

/// The profile in force for a model (None when none matches or the user switched it off)
pub fn active(per_model: &Map<String, Value>, model: &str) -> Option<&'static Profile> {
    if let Some(p) = forced(per_model) { return Some(p); }
    if is_off(per_model, model) { return None; }
    for_model(&detected(model))
}

/// The model's opt-in "use no-thinking (effort none) for short steps" switch (off unless the override entry says `"short_none": true`); only meaningful for a profile whose template has `none`
pub fn short_none(per_model: &Map<String, Value>, model: &str) -> bool {
    per_model.get(model).and_then(|m| m.get("short_none")).and_then(Value::as_bool).unwrap_or(false)
        && forced(per_model).or_else(|| for_model(&detected(model))).is_some_and(|p| p.none_supported)
}

/// Where each sampling value comes from
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layer { Request, Project, Model, Global, Profile }

impl Layer {
    pub fn name(&self) -> &'static str {
        match self { Layer::Request => "request", Layer::Project => "project", Layer::Model => "model", Layer::Global => "global", Layer::Profile => "profile" }
    }
}

pub const SAMPLING_KEYS: [&str; 5] = ["temperature", "top_p", "top_k", "min_p", "presence_penalty"];

/// The quant of `model` as it runs: Studio's `gguf_variant` when it has reported one (`world_workbench::refresh_levels`), else what the name says
pub fn loaded_quant(model: &str) -> Option<String> {
    let variant = crate::world_workbench::model_facts(model).and_then(|f| f.variant).unwrap_or_default();
    quant_tag(&format!("{}:{variant}", detected(model)))
}

/// Each sampling key's value and the layer it came from. Strongest first: the request's own and the Workbench project's (`explicit`) > the active profile >
/// this model's override in Settings > the instance-wide Settings value. With no profile (none matches, or it is switched off) the profile layer is simply absent.
pub fn resolve(global: &Map<String, Value>, per_model: &Map<String, Value>, model: &str, think: bool, explicit: &Map<String, Value>) -> Vec<(&'static str, Value, Layer)> {
    let mut out = vec![];
    for k in SAMPLING_KEYS {
        if let Some((v, l)) = candidates(global, per_model, model, think, explicit, k).into_iter().next() { out.push((k, v, l)); }
    }
    out
}

fn candidates(global: &Map<String, Value>, per_model: &Map<String, Value>, model: &str, think: bool, explicit: &Map<String, Value>, k: &str) -> Vec<(Value, Layer)> {
    let model_opts = per_model.get(model).and_then(|m| m.get("options")).and_then(Value::as_object);
    let quant = loaded_quant(model);
    let prof = active(per_model, model).map(|p| p.sampling_for(quant.as_deref(), think).to_options()).unwrap_or_default();
    let mut v = vec![];
    if let Some(x) = explicit.get(k).filter(|x| !x.is_null()) { v.push((x.clone(), Layer::Request)); }
    if let Some(x) = prof.get(k) { v.push((x.clone(), Layer::Profile)); }
    if let Some(x) = model_opts.and_then(|m| m.get(k)).filter(|x| !x.is_null()) { v.push((x.clone(), Layer::Model)); }
    if let Some(x) = global.get(k).filter(|x| !x.is_null()) { v.push((x.clone(), Layer::Global)); }
    v
}

/// A value that lost to a stronger layer
#[derive(Clone, Debug, PartialEq)]
pub struct Overridden { pub key: &'static str, pub value: Value, pub layer: Layer, pub winner: Layer, pub winner_value: Value }

fn same(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) { (Some(x), Some(y)) => (x - y).abs() < 1e-9, _ => a == b }
}

/// Every value some layer holds that a stronger layer replaces with a different one (equal values are not a conflict)
pub fn overridden(global: &Map<String, Value>, per_model: &Map<String, Value>, model: &str, think: bool, explicit: &Map<String, Value>) -> Vec<Overridden> {
    let mut out = vec![];
    for k in SAMPLING_KEYS {
        let c = candidates(global, per_model, model, think, explicit, k);
        let Some((wv, wl)) = c.first().cloned() else { continue };
        for (v, l) in c.into_iter().skip(1) {
            if !same(&v, &wv) { out.push(Overridden { key: k, value: v, layer: l, winner: wl.clone(), winner_value: wv.clone() }); }
        }
    }
    out
}

/// The plain sentence for a Settings value the profile replaces
pub fn overridden_text(o: &Overridden) -> String {
    let who = match o.layer { Layer::Model => "this model's override in Settings", Layer::Global => "your global Settings value", Layer::Profile => "the profile's recommendation", Layer::Project => "this project", Layer::Request => "this request" };
    match o.winner {
        Layer::Profile => format!("{} {} ({}) is overridden by the model profile ({}) \u{2014} switch the profile off to use this", o.key, o.value, who, o.winner_value),
        Layer::Request | Layer::Project => format!("the profile recommends {} {}, but {} sets {}", o.key, o.value, if o.winner == Layer::Project { "this project" } else { "this request" }, o.winner_value),
        _ => format!("{} {} ({}) is not used; {} wins", o.key, o.value, who, o.winner_value),
    }
}

/// The Settings page's view of a profile
pub fn describe(p: &Profile) -> Value {
    json!({
        "id": p.id, "name": p.name,
        "sampling_think": p.sampling_think.to_options(), "sampling_plain": p.sampling_plain.to_options(),
        "effort_only": p.effort_only, "none_supported": p.none_supported, "thinking_switch": p.thinking_switch, "effort_levels": p.effort_levels, "effort_aliases": p.effort_aliases,
        "native_context": p.native_context, "compact_below": p.compact_below, "reasoning_field": p.reasoning_field, "quirks": p.quirks, "sources": p.sources,
        "has_preset": !p.presets.is_empty(),
    })
}

/// The context cache of `ctx` tokens in GB, when the profile knows the model's layout
pub fn kv_gb(layout: Option<Layout>, ctx: i64, kv: &str) -> Option<f64> {
    layout.and_then(|l| l.kv_bytes_per_token_f16).map(|b| ctx.max(0) as f64 * b as f64 * kv_factor(kv) / 1e9)
}

/// A rough, labelled estimate of how a hand-placed load would sit on a card. Weights are known from the file size. With `kv` (the context cache, from the profile's
/// layout) the cache is counted and 2 GB are kept for buffers and the display; without it the answer is how much room is left for all of those (3 GB assumed).
pub fn estimate(l: &LoadAdvice, vram_gb: f64, n_moe_layers: Option<i64>, n_cpu_moe: i64, kv: Option<f64>) -> Value {
    let layers = n_moe_layers.filter(|n| *n > 0).unwrap_or(l.assumed_moe_layers).max(1);
    let per_layer = l.file_gb * l.expert_share / layers as f64;
    let on_cpu = (n_cpu_moe.clamp(0, layers) as f64) * per_layer;
    let gpu_weights = (l.file_gb - on_cpu).max(0.0);
    let headroom = vram_gb - gpu_weights - kv.unwrap_or(0.0);
    // the room compute buffers and the display need (and, when the cache could not be counted, a 64k-class context): a guess, stated as such
    let reserve = if kv.is_some() { 2.0 } else { 3.0 };
    let suggested = ((l.file_gb - (vram_gb - reserve)) / per_layer).ceil().clamp(0.0, layers as f64) as i64;
    let mut warnings: Vec<String> = vec![];
    if headroom < 1.0 { warnings.push(format!("The weights alone (about {gpu_weights:.1} GB on the GPU) leave only {headroom:.1} GB of a {vram_gb:.0} GB card: it will not fit. Raise experts-on-CPU.")); }
    else if headroom < reserve { warnings.push(format!("About {headroom:.1} GB would be left for the context cache and compute buffers; a long context usually needs more than {reserve:.0} GB, so this may not fit. Raise experts-on-CPU or lower the context.")); }
    if n_cpu_moe > layers { warnings.push(format!("Experts on CPU ({n_cpu_moe}) is more than the model's {layers} expert layers; that is all of them.")); }
    let note = if kv.is_some() {
        "Weights are from the published file size; the share that is experts and the layer count are assumptions until Studio reports n_moe_layers. The context cache is computed from the model's layout. After loading, \"Show what Studio runs\" gives the real figures."
    } else {
        "Weights are from the published file size (about the quant named); the share that is experts and the layer count are assumptions until Studio reports n_moe_layers. The cache for the context is not estimated: after loading, \"Show what Studio runs\" gives the real figures."
    };
    json!({
        "label": "rough estimate, not a measurement", "kind": "moe", "kv_gb": kv.map(|k| (k * 10.0).round() / 10.0),
        "file_gb": l.file_gb, "quant": l.file_quant,
        "moe_layers": layers, "moe_layers_from": if n_moe_layers.filter(|n| *n > 0).is_some() { "studio" } else { "assumed" },
        "n_cpu_moe": n_cpu_moe, "gpu_weights_gb": (gpu_weights * 10.0).round() / 10.0, "cpu_weights_gb": (on_cpu * 10.0).round() / 10.0,
        "headroom_gb": (headroom * 10.0).round() / 10.0, "reserve_gb": reserve,
        "suggested_n_cpu_moe": suggested, "fits": headroom >= reserve, "warnings": warnings,
        "note": note,
    })
}

/// How much of f16's size a KV cache of this type takes (bytes per value over 2): ggml's block sizes
pub fn kv_factor(kind: &str) -> f64 {
    match kind { "f32" => 2.0, "f16" | "bf16" => 1.0, "q8_0" => 0.531, "q5_1" => 0.375, "q5_0" => 0.344, "q4_1" | "iq4_nl" => 0.3125, "q4_0" => 0.281, _ => 1.0 }
}

/// A rough, labelled estimate for a dense model: the weights are spread evenly over the layers, `gpu_layers` of them sit on the GPU, the context cache is sized from
/// the attention layout, and a fixed share is kept for compute buffers. `vision` adds the mmproj file.
pub fn estimate_dense(l: &LoadAdvice, vram_gb: f64, ctx: i64, kv: &str, gpu_layers: i64, vision: bool) -> Option<Value> {
    let d = l.dense.as_ref()?;
    let layers = d.layers.max(1);
    let per_layer = l.file_gb / layers as f64;
    let on_gpu = gpu_layers.clamp(0, layers);
    let gpu_weights = on_gpu as f64 * per_layer;
    let kv_gb = ctx.max(0) as f64 * d.kv_bytes_per_token_f16 as f64 * kv_factor(kv) / 1e9;
    let mmproj = if vision { d.mmproj_gb } else { 0.0 };
    let used = gpu_weights + kv_gb + d.other_gb + mmproj;
    let headroom = vram_gb - used;
    let whole = l.file_gb + kv_gb + d.other_gb + mmproj <= vram_gb;
    // the most layers that leave room for the cache and buffers
    let suggested = (((vram_gb - d.other_gb - kv_gb - mmproj) / per_layer).floor() as i64).clamp(0, layers);
    let mut warnings: Vec<String> = vec![];
    if headroom < 0.0 { warnings.push(format!("About {used:.1} GB would be needed on the GPU ({gpu_weights:.1} weights + {kv_gb:.1} context cache + {:.1} buffers), more than the {vram_gb:.0} GB card. Lower the GPU layers (to about {suggested}) or the context.", d.other_gb)); }
    if !whole { warnings.push(format!("The whole {} file ({:.1} GB) does not fit with this context on a {vram_gb:.0} GB card, so {} of {layers} layers stay on the CPU, which slows generation a lot (dense layers are read from system memory for every token). A smaller quant keeps more on the GPU.", l.file_quant, l.file_gb, layers - on_gpu)); }
    Some(json!({
        "label": "rough estimate, not a measurement", "kind": "dense",
        "file_gb": l.file_gb, "quant": l.file_quant, "layers": layers, "gpu_layers": on_gpu,
        "gpu_weights_gb": (gpu_weights * 10.0).round() / 10.0, "cpu_weights_gb": ((l.file_gb - gpu_weights).max(0.0) * 10.0).round() / 10.0,
        "kv_gb": (kv_gb * 10.0).round() / 10.0, "other_gb": d.other_gb, "mmproj_gb": mmproj,
        "headroom_gb": (headroom * 10.0).round() / 10.0, "suggested_gpu_layers": suggested, "fits": headroom >= 0.0, "fits_whole": whole, "warnings": warnings,
        "note": "Weights are the published file size spread evenly over the layers; the context cache is computed from the model's attention layout (only its full-attention layers keep one) and its recurrent state is ignored; buffers and the display are a fixed guess. After loading, \"Show what Studio runs\" gives the real figures.",
    }))
}

/// The display and compute buffers a card gives up before weights and cache (section 2 of the large-model plan: about 1 GB each)
const AUTO_RESERVE_GB: f64 = 2.0;

/// (SM-11) The thinking cap a preset offers, with the sentence that makes the model answer when it is reached: Studio's own `reasoning_budget`, so it holds
/// for every program that uses the loaded model, not only nd-world. Starting values, not calibrated: 4096 for a small model, 16384 otherwise.
pub const BUDGET_MESSAGE: &str = "Time is up. Answer now.";

fn budget_fields(settings: &mut Value, p: &Profile, quant: &str, context: i64) -> String {
    use crate::world_workbench::light::{caps, Tier};
    let budget = if caps(None, "", Some(quant), context, Some(p)).tier == Tier::Small { 4096 } else { 16384 };
    settings["reasoning_budget"] = json!(budget);
    settings["reasoning_budget_message"] = json!(BUDGET_MESSAGE);
    format!("Thinking cap {budget} tokens: then the model is told \"{BUDGET_MESSAGE}\" It applies to every program that uses the loaded model; clear it (-1) to let it think without limit.")
}

/// The load request of an auto preset: Studio places the model (which is what lets it keep its cache of the busiest experts on the GPU), no layer counts
pub fn auto_settings(layout: &Layout, p: &Preset) -> Value {
    json!({
        "gpu_memory_mode": "auto", "max_seq_length": p.context, "cache_type_kv": "q8_0", "n_parallel": 1,
        "speculative_type": if layout.expert_share > 0.0 { "auto" } else { "off" }, "disable_vision": !p.vision,
    })
}

/// How a file, its context cache and the vision part sit on a card when Studio places the model. `vram_gb` is the card's size in GiB (16 = 16 GiB = 17.2 GB).
pub fn estimate_auto(prof: &Profile, file_gb: f64, quant: &str, vram_gb: f64, ctx: i64, kv: &str, vision: bool) -> Option<Value> {
    let l = prof.layout?;
    let room = vram_gb * 1.073_741_824 - AUTO_RESERVE_GB;
    let cache = kv_gb(prof.layout, ctx, kv);
    let mmproj = if vision { l.mmproj_gb } else { 0.0 };
    let headroom = room - file_gb - cache.unwrap_or(0.0) - mmproj;
    let experts = file_gb * l.expert_share;
    let share = (experts > 0.0).then(|| (1.0 - (-headroom).max(0.0) / experts).clamp(0.0, 1.0));
    let mut warnings: Vec<String> = vec![];
    if cache.is_none() { warnings.push("The context cache of this model is not known and is not counted.".into()); }
    match share {
        Some(x) if x <= 0.0 => warnings.push("Even with every expert in system memory this does not fit the card. Take a smaller file or a shorter context.".into()),
        // Studio's own rule (read in unsloth 2026.12.15): the cache for a share of 25-75 % of the experts, Qwen4 on any spill
        Some(x) if x < 1.0 && prof.id != "qwen4-35b-a3b" && !(0.25..=0.75).contains(&x) => warnings.push(format!("About {:.0} % of the experts would stay on the GPU; Studio's expert cache is generally used between 25 and 75 %, so this load may run without it.", x * 100.0)),
        None if headroom < 0.0 => warnings.push("This dense model does not fit whole: some layers would run from system memory, which slows every token. Take a smaller file or a shorter context.".into()),
        _ => {}
    }
    let r = |x: f64| (x * 10.0).round() / 10.0;
    Some(json!({
        "label": "rough estimate, not a measurement", "kind": "auto", "file_gb": file_gb, "quant": quant, "context": ctx,
        "kv_gb": cache.map(r), "mmproj_gb": mmproj, "room_gb": r(room), "headroom_gb": r(headroom),
        "expert_share_on_gpu": share.map(|x| (x * 100.0).round() / 100.0), "fits_whole": headroom >= 0.0, "warnings": warnings,
        "note": "Computed from the published file size and the model's layout; nobody measured it. Studio decides the placement itself and may lower the context; \"Show what Studio runs\" gives the real figures.",
    }))
}

/// The auto presets of a profile, as the Settings buttons fill them in; the first is the default
pub fn presets(p: &Profile, vram_gb: f64) -> Vec<Value> {
    let Some(l) = p.layout else { return vec![] };
    p.presets.iter().map(|x| {
        let dense = l.expert_share <= 0.0;
        let mut explain = vec![
            if dense {
                format!("Studio places the model (auto). This dense model should fit whole with {} ({} GB); no layer counts are sent.", x.file_quant, x.file_gb)
            } else {
                format!("Studio places the model (auto). With {} ({} GB) some experts may stay in system memory; a recent Studio then keeps a cache of the busiest ones on the GPU, which manual placement would switch off.", x.file_quant, x.file_gb)
            },
            format!("Context {}, KV cache q8_0, one slot. Auto placement may lower the context to fit the card; the panel says so after loading.", x.context),
            if p.id.starts_with("ternary-bonsai") { "Drafter off: this model's drafter comes as a separate -mtp file.".to_string() } else if dense { "Drafter off: it needs 1-2 GB that this file does not leave free.".to_string() } else { "Drafter: Studio's choice (auto).".to_string() },
            if x.vision { "Vision on: you can send pictures.".to_string() } else { "Text only: vision is off to free its memory.".to_string() },
            "Settings you saved for this model (in Studio, or the context window in nd-world's settings) replace the preset's. Nothing loads until you press Load.".to_string(),
        ];
        let mut settings = auto_settings(&l, x);
        explain.push(budget_fields(&mut settings, p, x.file_quant, x.context));
        explain.push("The sizes are computed for a 16 GB card and were not measured on yours.".to_string());
        json!({
            "label": x.label, "settings": settings, "gguf_variant": x.file_quant,
            "estimate": estimate_auto(p, x.file_gb, x.file_quant, vram_gb, x.context, "q8_0", x.vision), "explain": explain,
        })
    }).collect()
}

/// Placing the model by hand ("Advanced" in the panel), with the plain-words notes, for a card of `vram_gb`
pub fn manual_preset(p: &Profile, vram_gb: f64, n_moe_layers: Option<i64>) -> Option<Value> {
    let l = p.load.as_ref()?;
    if l.dense.is_some() { return dense_preset(p, l, vram_gb); }
    let kv = kv_gb(p.layout, l.context, l.cache_type_kv);
    let est0 = estimate(l, vram_gb, n_moe_layers, 0, kv);
    let by_numbers = est0["suggested_n_cpu_moe"].as_i64().unwrap_or(l.starter_n_cpu_moe);
    let n_cpu_moe = if by_numbers > 0 { by_numbers } else { 0 };
    let est = estimate(l, vram_gb, n_moe_layers, n_cpu_moe, kv);
    let mut settings = json!({
        "max_seq_length": l.context, "cache_type_kv": l.cache_type_kv, "n_parallel": l.n_parallel, "disable_vision": l.disable_vision, "speculative_type": l.speculative_type,
    });
    if n_cpu_moe > 0 {
        settings["gpu_memory_mode"] = json!("manual");
        settings["gpu_layers"] = json!(99);
        settings["n_cpu_moe"] = json!(n_cpu_moe);
    }
    let cap_line = budget_fields(&mut settings, p, l.file_quant, l.context);
    Some(json!({
        "label": l.preset_label, "settings": settings, "gguf_variant": l.file_quant, "estimate": est,
        "explain": [
            "Placing the experts yourself (manual mode) switches off Studio's expert cache on the GPU. Use it only if the automatic load is slower or does not fit.".to_string(),
            format!("Experts on CPU (n_cpu_moe): the quant ({} at about {} GB) is bigger than a 16 GB card. A mixture-of-experts model keeps most of its size in expert layers of which only a few run per token, so moving some layers' experts to the CPU frees GPU memory for the context. Each layer moved frees room but slows generation a little; use the smallest number that fits.", l.file_quant, l.file_gb),
            format!("KV cache {}: halves the context's memory against f16 with little quality cost; q4_0 saves more but can hurt long-range recall.", l.cache_type_kv),
            "Drafter (DSpark): Studio drops it when experts spill to the CPU, so it is set to off here; it only helps when the whole model sits on the GPU.".to_string(),
            "Text only: vision is off to free its memory; turn it back on if you send pictures to this model.".to_string(),
            "Studio runs the model with its chat template (--jinja); nd-world cannot change that.".to_string(),
            cap_line,
        ],
    }))
}

fn dense_preset(p: &Profile, l: &LoadAdvice, vram_gb: f64) -> Option<Value> {
    let d = l.dense.as_ref()?;
    let est0 = estimate_dense(l, vram_gb, l.context, l.cache_type_kv, d.layers, !l.disable_vision)?;
    let gpu_layers = est0["suggested_gpu_layers"].as_i64().unwrap_or(d.layers);
    let est = estimate_dense(l, vram_gb, l.context, l.cache_type_kv, gpu_layers, !l.disable_vision)?;
    let mut settings = json!({
        "max_seq_length": l.context, "cache_type_kv": l.cache_type_kv, "n_parallel": l.n_parallel, "disable_vision": l.disable_vision, "speculative_type": l.speculative_type,
    });
    // only a model that does not fit whole needs manual placement; otherwise Studio's own choice is best
    if gpu_layers < d.layers {
        settings["gpu_memory_mode"] = json!("manual");
        settings["gpu_layers"] = json!(gpu_layers);
    }
    let cap_line = budget_fields(&mut settings, p, l.file_quant, l.context);
    Some(json!({
        "label": l.preset_label, "settings": settings, "gguf_variant": l.file_quant, "estimate": est,
        "explain": [
            "Placing the layers yourself (manual mode): you own the count. The automatic presets above are the recommended way.".to_string(),
            format!("A dense model keeps all of its {} GB ({}) in use for every token, so unlike a mixture-of-experts model it cannot spill cheaply: the whole file does not fit a {:.0} GB card, and {} of {} layers stay on the CPU in this preset. That works but is slow. A smaller quant keeps more on the GPU: UD-IQ4_XS is 14.35 GB, UD-Q3_K_XL 13.15 GB, UD-IQ3_XXS 10.93 GB (sizes from the Unsloth GGUF repository; lower quality for each step down).", l.file_gb, l.file_quant, vram_gb, d.layers - gpu_layers.min(d.layers), d.layers),
            format!("GPU layers {gpu_layers}: the most layers that leave room for the {} context cache and about {} GB of buffers (an estimate: the cache is computed from the model's layout, the buffers are a guess).", l.cache_type_kv, d.other_gb),
            format!("Context {}: the model supports 262,144 tokens natively, but the cache grows with it (about {:.1} GB per 32k tokens at f16, half that at q8_0); on a 16 GB card a long context is paid for with layers moved to the CPU.", l.context, 32768.0 * d.kv_bytes_per_token_f16 as f64 / 1e9),
            format!("KV cache {}: about half of f16 with little quality cost.", l.cache_type_kv),
            "One slot, text only: vision is off (its projector file is about 0.9 GB); turn it back on if you send pictures to this model. The drafter (MTP) is off because it needs 1-2 GB more (Unsloth).".to_string(),
            "Thinking is a switch in this model's template (the Workbench Effort control sets it); short steps run with thinking off.".to_string(),
            cap_line,
        ],
    }))
}

/// The capability report's lines about the loaded model: the profile in force and what Studio's own status says that matters for it
pub fn runtime_notes(p: &Profile, status: &Value) -> Vec<String> {
    let s = p.sampling_plain;
    let f = |v: Option<f64>| v.map(|x| format!("{x}")).unwrap_or_else(|| "-".into());
    let mut out = vec![format!("profile {}: sampling {}/{}/{}/{} (temperature/top_p/top_k/min_p); reasoning in {}{}", p.name, f(s.temperature), f(s.top_p), s.top_k.map(|k| k.to_string()).unwrap_or("-".into()), f(s.min_p), p.reasoning_field,
        if p.none_supported { "; effort none exists (not used unless switched on for short steps)" } else if p.thinking_switch && p.effort_levels.is_empty() { "; thinking is an on/off switch" } else if p.thinking_switch { "; thinking is an on/off switch plus effort levels (never effort none)" } else { "" })];
    let text = |k: &str| status.get(k).and_then(Value::as_str).filter(|t| !t.is_empty());
    let int = |k: &str| status.get(k).and_then(Value::as_i64).filter(|n| *n > 0);
    if let Some(why) = text("spec_fallback_reason") { out.push(format!("warning: the drafter was dropped ({why})")); }
    if let (Some(want), Some(got)) = (text("cache_type_kv"), text("effective_cache_type_kv")) {
        if want != got { out.push(format!("warning: the KV cache is {got}, not the {want} that was asked for")); }
    }
    if let (Some(l), Some(got)) = (p.load.as_ref(), int("context_length")) {
        if got < l.context { out.push(format!("warning: the context granted is {got} tokens, below this profile's {} target", l.context)); }
    }
    if let (Some(d), Some(g), Some(n)) = (p.load.as_ref().and_then(|l| l.dense.as_ref()), status.get("gpu_layers").and_then(Value::as_i64).filter(|g| *g >= 0), int("n_layers").or_else(|| int("n_moe_layers"))) {
        if g < n.min(d.layers + 1) { out.push(format!("note: {g} of {n} layers are on the GPU, the rest on the CPU (a dense model reads those from system memory for every token, so generation is slower)")); }
    }
    if p.thinking_switch {
        if let Some(true) = status.get("supports_reasoning").and_then(Value::as_bool) {
            out.push(match p.id {
                "qwen3.8" => "note: thinking is switched per request (enable_thinking); the Effort levels are low, medium, high (Unsloth GGUF template only) and xhigh, and none or max would be a template error".into(),
                _ if p.effort_levels.is_empty() => "note: thinking is switched per request (enable_thinking); it is on or off, there are no Effort levels".into(),
                _ => format!("note: thinking is switched per request (enable_thinking); the Effort levels are {}", p.effort_levels.join(", ")),
            });
        }
    }
    if let (Some(_), Some(n)) = (p.load.as_ref().filter(|l| l.dense.is_none()), int("n_cpu_moe")) {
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
    fn ternary_bonsai_2_5_27b_has_its_own_profile_and_q2_presets() {
        for name in ["prism-ml/Ternary-Bonsai-2.5-27B-GGUF", "prism-ml/Ternary-Bonsai-2.5-27B-GGUF:Q2_0", "C:\\models\\Ternary-Bonsai-2.5-27B-PTQ1_0.gguf", "ternary_bonsai_2.5_27b"] {
            assert_eq!(for_model(name).map(|p| p.id), Some("ternary-bonsai-2.5-27b"), "{name}");
        }
        for other in ["prism-ml/Ternary-Bonsai-2-27B-gguf", "prism-ml/Bonsai-27B-gguf", "Ternary-Bonsai-2.5-8B", "unsloth/Qwen3.8-27B-GGUF"] {
            assert_ne!(for_model(other).map(|p| p.id), Some("ternary-bonsai-2.5-27b"), "{other}");
        }
        let p = by_id("ternary-bonsai-2.5-27b").unwrap();
        assert_eq!((p.sampling(true).temperature, p.sampling(false).presence_penalty), (Some(1.0), Some(1.5)));
        assert!(p.accepts_effort("medium") && p.accepts_effort("xhigh") && !p.accepts_effort("low") && !p.accepts_effort("none"));
        for preset in presets(p, 16.0) {
            assert_eq!(preset["gguf_variant"], "Q2_0", "{preset}");
            assert_eq!(preset["estimate"]["fits_whole"], true, "{preset}");
        }
    }

    #[test]
    fn names_match_through_folders_quants_and_spellings() {
        for m in ["unsloth/Inkling-2-Mini-GGUF", "unsloth/Inkling-2-Mini-GGUF:UD-Q4_K_XL", "Inkling_2_Mini", "inkling2mini", "C:\\models\\Inkling-2-Mini-UD-Q3_K_XL.gguf", "thinkingmachines/Inkling-2-Mini"] {
            assert_eq!(for_model(m).map(|p| p.id), Some("inkling-2-mini"), "{m}");
        }
        for m in ["unsloth/Inkling-2-Small-GGUF", "thinkingmachines/Inkling-2", "mini-inkling", "gemma-4-26b", "", "unsloth/Qwen3-8B-GGUF"] {
            assert!(for_model(m).is_none(), "{m}");
        }
        assert_eq!(for_model("unsloth/Qwen3.8-27B-GGUF:UD-Q4_K_XL").map(|p| p.id), Some("qwen3.8"));
        assert_eq!(for_model("Qwen3.8-27B-UD-Q4_K_XL.gguf").map(|p| p.id), Some("qwen3.8"));
        assert!(for_model("Qwen3-8B").is_none() && for_model("qwen3.6-9b").is_none() && for_model("qwen4-9b").is_none());
        for (m, id) in [("unsloth/Qwen3.5-9B-GGUF", "qwen3.5"), ("qwen3.5-0.8b", "qwen3.5"), ("Qwen3.5-122B-A10B", "qwen3.5"), ("unsloth/Qwen3.5-27B-GGUF", "qwen3.5-27b"), ("Qwen3.5-35B-A3B:UD-Q4_K_XL", "qwen3.5-35b-a3b"),
            ("qwen3.6-27b", "qwen3.6-27b"), ("C:\\m\\Qwen3.6-35B-A3B-UD-IQ3_S.gguf", "qwen3.6-35b-a3b"), ("unsloth/Qwen4-35B-A3B-GGUF", "qwen4-35b-a3b"), ("Qwen4_35B_A3B", "qwen4-35b-a3b")] {
            assert_eq!(for_model(m).map(|p| p.id), Some(id), "{m}");
        }
    }

    #[test]
    fn precedence_runs_request_profile_model_global() {
        let m = |v: Value| v.as_object().unwrap().clone();
        let per = m(json!({"unsloth/Inkling-2-Mini-GGUF": {"options": {"top_p": 0.9, "top_k": 7}}}));
        let global = m(json!({"temperature": 0.5, "top_k": 40, "repeat_penalty": 1.1}));
        let r = resolve(&global, &per, "unsloth/Inkling-2-Mini-GGUF", true, &m(json!({"temperature": 0.2})));
        let get = |k: &str| r.iter().find(|x| x.0 == k).map(|x| (x.1.clone(), x.2.clone()));
        assert_eq!(get("temperature"), Some((json!(0.2), Layer::Request)));
        assert_eq!(get("top_p"), Some((json!(1.0), Layer::Profile)), "the profile beats the model's own override");
        assert_eq!(get("top_k"), Some((json!(0), Layer::Profile)), "and the global value");
        assert_eq!(get("min_p"), Some((json!(0.0), Layer::Profile)));
        // switched off: the Settings values return, the model's own over the global
        let off = m(json!({"unsloth/Inkling-2-Mini-GGUF": {"profile": false, "options": {"top_p": 0.9, "top_k": 7}}}));
        let r = resolve(&global, &off, "unsloth/Inkling-2-Mini-GGUF", true, &Map::new());
        let get = |k: &str| r.iter().find(|x| x.0 == k).map(|x| (x.1.clone(), x.2.clone()));
        assert_eq!((get("temperature"), get("top_p"), get("top_k"), get("min_p")), (Some((json!(0.5), Layer::Global)), Some((json!(0.9), Layer::Model)), Some((json!(7), Layer::Model)), None));
        // a model with no profile: Settings only, the model's own over the global one
        let r = resolve(&global, &m(json!({"gemma": {"options": {"top_k": 9}}})), "gemma", true, &Map::new());
        assert_eq!(r.iter().map(|x| (x.0, x.2.clone())).collect::<Vec<_>>(), vec![("temperature", Layer::Global), ("top_k", Layer::Model)]);
        assert!(resolve(&Map::new(), &Map::new(), "gemma", true, &Map::new()).is_empty());
    }

    #[test]
    fn a_settings_value_the_profile_replaces_is_named_and_equal_values_are_not_conflicts() {
        let m = |v: Value| v.as_object().unwrap().clone();
        let per = m(json!({"inkling-2-mini": {"options": {"temperature": 1}}}));
        let global = m(json!({"top_k": 40, "top_p": 1.0}));
        let o = overridden(&global, &per, "inkling-2-mini", false, &Map::new());
        assert_eq!(o.len(), 1, "{o:?}");
        assert_eq!((o[0].key, o[0].layer.clone(), o[0].winner.clone()), ("top_k", Layer::Global, Layer::Profile));
        let t = overridden_text(&o[0]);
        assert!(t.contains("top_k 40") && t.contains("your global Settings value") && t.contains("overridden by the model profile (0)") && t.contains("switch the profile off to use this"), "{t}");
        // an explicit project value over the profile is named the other way round
        let o = overridden(&Map::new(), &Map::new(), "inkling-2-mini", false, &m(json!({"temperature": 0.3})));
        assert_eq!((o[0].layer.clone(), o[0].winner.clone()), (Layer::Profile, Layer::Request));
        assert!(overridden(&global, &per, "gemma", false, &Map::new()).is_empty());
        assert!(overridden(&global, &m(json!({"inkling-2-mini": {"profile": false}})), "inkling-2-mini", false, &Map::new()).is_empty(), "profile off: nothing overrides");
    }

    #[test]
    fn qwen_sampling_follows_thinking() {
        let p = for_model("Qwen3.8-27B").unwrap();
        assert_eq!(p.sampling(true).temperature, Some(1.0));
        assert_eq!(p.sampling(false).top_p, Some(0.8));
    }

    #[test]
    fn sampling_per_model_state_and_quant() {
        let row = |m: &str, q: Option<&str>, think: bool| { let s = for_model(m).unwrap().sampling_for(q, think); (s.temperature, s.top_p, s.top_k, s.min_p, s.presence_penalty) };
        let q = |t, p, pp| (Some(t), Some(p), Some(20), Some(0.0), Some(pp));
        for (m, think_pp) in [("qwen3.5-27b", 1.5), ("qwen3.5-35b-a3b", 1.5), ("qwen3.5-9b", 1.5), ("qwen3.6-27b", 0.0), ("qwen3.6-35b-a3b", 0.0), ("qwen3.8-27b", 0.0), ("qwen4-35b-a3b", 0.0)] {
            assert_eq!((row(m, None, true), row(m, None, false)), (q(1.0, 0.95, think_pp), q(0.7, 0.8, 1.5)), "{m}");
        }
        for quant in ["iq1_s", "iq1_m", "IQ2_XXS"] {
            assert_eq!((row("qwen4-35b-a3b", Some(quant), true).3, row("qwen4-35b-a3b", Some(quant), true).4), (Some(0.01), Some(1.5)), "{quant}");
            assert_eq!(row("qwen4-35b-a3b", Some(quant), false).3, Some(0.01), "{quant}");
        }
        for quant in ["iq2_xs", "q3_k_xl"] {
            assert_eq!(row("qwen4-35b-a3b", Some(quant), true), q(1.0, 0.95, 0.0), "{quant}");
        }
        assert_eq!(for_model("Inkling-2-Mini").unwrap().sampling(true).presence_penalty, None);
    }

    #[test]
    fn quant_names_are_read_and_ordered() {
        for (text, tag) in [("unsloth/Qwen3.8-27B-GGUF:UD-IQ3_XXS", "iq3_xxs"), ("x:q3_xss", "q3_xss"), ("model-Q2_K_XL.gguf", "q2_k_xl"), ("Qwen4:UD-IQ1_S", "iq1_s"), ("a-Q4_K_M:UD-IQ2_M", "iq2_m"), ("m-ternary", "ternary"), ("g:Q8_0", "q8_0")] {
            assert_eq!(quant_tag(text).as_deref(), Some(tag), "{text}");
        }
        assert_eq!(quant_tag("unsloth/Qwen3.8-27B-GGUF"), None);
        let order = ["q1", "iq2_xxs", "iq2_xs", "iq2_m", "q2_k_xl", "iq3_xxs", "iq3_xs", "iq3_s", "q3_k_xl", "iq4_xs", "q5_k_m", "q8_0", "bf16"];
        for w in order.windows(2) {
            assert!(quant_rank(w[0]) < quant_rank(w[1]), "{w:?}");
        }
    }

    #[test]
    fn a_missing_level_maps_to_the_nearest_higher_on_a_tie() {
        let q4 = for_model("qwen4-35b-a3b").unwrap();
        for (want, got) in [("minimal", "low"), ("medium", "high"), ("max", "xhigh"), ("low", "low")] {
            assert_eq!(nearest_level(want, q4.effort_levels.iter().copied()), Some(got), "{want}");
        }
        assert_eq!(nearest_level("extreme", q4.effort_levels.iter().copied()), None);
    }

    #[test]
    fn layouts_match_the_computed_context_cache() {
        // section 2 of docs/WORKBENCH_LARGE_MODELS_PLAN.md: 64k at f16 is 4.3 GB on a 27B and 1.3 GB on a 35B
        for (m, gb) in [("qwen3.8-27b", 4.3), ("qwen3.5-27b", 4.3), ("qwen4-35b-a3b", 1.34), ("qwen3.6-35b-a3b", 1.34)] {
            let l = for_model(m).unwrap().layout.unwrap();
            assert!((l.kv_bytes_per_token_f16.unwrap() as f64 * 65_536.0 / 1e9 - gb).abs() < 0.05, "{m}");
        }
    }

    #[test]
    fn the_estimate_picks_and_checks_experts_on_cpu() {
        let p = for_model("Inkling-2-Mini").unwrap();
        let l = p.load.as_ref().unwrap();
        let none = estimate(l, 16.0, Some(24), 0, None);
        assert_eq!(none["fits"], false, "{none}");
        assert!(!none["warnings"].as_array().unwrap().is_empty());
        let pre = manual_preset(p, 16.0, Some(24)).unwrap();
        let n = pre["settings"]["n_cpu_moe"].as_i64().unwrap();
        assert!((1..=24).contains(&n), "{pre}");
        assert_eq!(pre["estimate"]["fits"], true, "{pre}");
        assert_eq!(pre["settings"]["gpu_memory_mode"], "manual");
        // a 24 GB card needs none
        let big = manual_preset(p, 24.0, Some(24)).unwrap();
        assert!(big["settings"].get("n_cpu_moe").is_none(), "{big}");
        // more than the model has is called out
        assert!(!estimate(l, 16.0, Some(24), 30, None)["warnings"].as_array().unwrap().is_empty());
    }

    #[test]
    fn the_qwen_preset_is_honest_about_a_dense_27b_on_16_gb() {
        let p = for_model("unsloth/Qwen3.8-27B-GGUF").unwrap();
        let pre = manual_preset(p, 16.0, None).unwrap();
        assert_eq!(pre["label"], "Qwen3.8 27B \u{2014} 16 GB");
        let s = &pre["settings"];
        assert_eq!((s["max_seq_length"].as_i64(), s["cache_type_kv"].as_str(), s["n_parallel"].as_i64(), s["disable_vision"].as_bool(), s["speculative_type"].as_str(), s["gpu_memory_mode"].as_str()),
            (Some(32768), Some("q8_0"), Some(1), Some(true), Some("off"), Some("manual")), "{pre}");
        let g = s["gpu_layers"].as_i64().unwrap();
        assert!((20..64).contains(&g), "a Q4 dense 27B does not fit whole, so some layers stay on the CPU: {pre}");
        assert!(s.get("n_cpu_moe").is_none(), "no experts in a dense model");
        let e = &pre["estimate"];
        assert_eq!((e["kind"].as_str(), e["fits"].as_bool(), e["fits_whole"].as_bool()), (Some("dense"), Some(true), Some(false)), "{e}");
        assert_eq!(e["label"], "rough estimate, not a measurement");
        assert!(e["warnings"][0].as_str().unwrap().contains("does not fit"), "{e}");
        // the cache is computed from the layout: 32k tokens at q8_0 is about 1.1 GB, at f16 about 2.1 GB
        let l = p.load.as_ref().unwrap();
        let f16 = estimate_dense(l, 16.0, 32768, "f16", 64, false).unwrap();
        let q8 = estimate_dense(l, 16.0, 32768, "q8_0", 64, false).unwrap();
        assert!((f16["kv_gb"].as_f64().unwrap() - 2.1).abs() < 0.11 && (q8["kv_gb"].as_f64().unwrap() - 1.1).abs() < 0.11, "{f16} {q8}");
        // all layers on a 16 GB card with this quant is called out; a 24 GB card needs no manual placement
        assert_eq!(f16["fits"], false);
        let big = manual_preset(p, 24.0, None).unwrap();
        assert!(big["settings"].get("gpu_layers").is_none() && big["estimate"]["fits_whole"] == true, "{big}");
        assert!(pre["explain"].as_array().unwrap().iter().any(|x| x.as_str().unwrap().contains("UD-IQ4_XS is 14.35 GB")), "{pre}");
    }

    #[test]
    fn presets_offer_a_thinking_cap_with_its_closing_sentence() {
        for (m, want) in [("Inkling-2-Mini", 16384), ("qwen3.8-27b", 16384), ("qwen3.5-35b-a3b", 16384), ("qwen3.5-9b", 4096)] {
            let p = for_model(m).unwrap();
            let mut all = presets(p, 16.0);
            all.extend(manual_preset(p, 16.0, None));
            for x in &all {
                let s = &x["settings"];
                assert_eq!((s["reasoning_budget"].as_i64(), s["reasoning_budget_message"].as_str()), (Some(want), Some("Time is up. Answer now.")), "{m}: {x}");
                assert!(x["explain"].to_string().contains("Thinking cap"), "{m}: {x}");
                // what the preset offers is what the load route accepts
                assert!(crate::studio_chat::chat_load_opts(s.as_object().unwrap()).is_ok(), "{m}: {s}");
            }
        }
    }

    #[test]
    fn effort_levels_are_what_each_template_accepts() {
        let ink = for_model("Inkling-2-Mini").unwrap();
        assert_eq!(ink.lowest_effort(), Some("minimal"));
        for e in ["none", "minimal", "low", "medium", "high", "xhigh", "max"] { assert!(ink.accepts_effort(e), "{e}"); }
        assert!(!ink.accepts_effort("extreme"));
        let q = for_model("Qwen3.8-27B").unwrap();
        for e in ["low", "medium", "xhigh", "high"] { assert!(q.accepts_effort(e), "{e}"); }
        for e in ["none", "minimal", "max"] { assert!(!q.accepts_effort(e), "{e}"); }
        assert!(q.native_reasoning() && ink.native_reasoning());
        assert!(q.thinking_switch && !q.none_supported && !q.effort_only);
        // a switch without levels thinks natively too
        for m in ["Qwen3.5-27B", "qwen3.5-9b", "qwen3.6-35b-a3b", "qwen4-35b-a3b"] {
            assert!(for_model(m).unwrap().native_reasoning(), "{m}");
        }
    }

    #[test]
    fn auto_presets_send_no_layer_counts_and_keep_the_drafter_off_a_full_dense_card() {
        for (m, n) in [("Inkling-2-Mini", 2), ("qwen3.5-35b-a3b", 1), ("qwen3.6-35b-a3b", 1), ("qwen4-35b-a3b", 3), ("qwen3.8-27b", 3), ("qwen3.5-27b", 0), ("qwen3.5-9b", 0)] {
            let p = for_model(m).unwrap();
            let all = presets(p, 16.0);
            assert_eq!((all.len(), describe(p)["has_preset"].as_bool()), (n, Some(n > 0)), "{m}");
            let moe = p.layout.is_some_and(|l| l.expert_share > 0.0);
            for x in &all {
                let s = &x["settings"];
                assert_eq!((s["gpu_memory_mode"].as_str(), s["cache_type_kv"].as_str(), s["n_parallel"].as_i64(), s["speculative_type"].as_str()),
                    (Some("auto"), Some("q8_0"), Some(1), Some(if moe { "auto" } else { "off" })), "{x}");
                assert!(s.get("gpu_layers").is_none() && s.get("n_cpu_moe").is_none(), "{x}");
                crate::studio_chat::chat_load_opts(s.as_object().unwrap()).unwrap_or_else(|e| panic!("{e}: {x}"));
            }
        }
        let q4 = presets(for_model("qwen4-35b-a3b").unwrap(), 16.0);
        let rows: Vec<_> = q4.iter().map(|x| (x["gguf_variant"].as_str().unwrap(), x["settings"]["max_seq_length"].as_i64().unwrap(), x["settings"]["disable_vision"].as_bool().unwrap())).collect();
        assert_eq!(rows, vec![("UD-Q3_K_XL", 65_536, false), ("UD-Q3_K_XL", 131_072, true), ("UD-IQ2_M", 65_536, true)]);
    }

    #[test]
    fn auto_estimates_match_the_plans_computed_cells_within_0_2_gb() {
        let p = for_model("qwen3.8-27b").unwrap();
        // section 2, "left at 32k / 64k" for the dense 27B files
        for (gb, left32, left64) in [(10.93, 3.1, 2.0), (12.04, 2.0, 0.9), (13.15, 0.9, -0.3), (14.35, -0.3, -1.5), (17.66, -3.6, -4.8)] {
            for (ctx, want) in [(32_768, left32), (65_536, left64)] {
                let got = estimate_auto(p, gb, "q", 16.0, ctx, "q8_0", false).unwrap()["headroom_gb"].as_f64().unwrap();
                assert!((got - want as f64).abs() <= 0.2, "{gb} at {ctx}: {got} not {want}");
            }
        }
        // and the cache table: 64k / 128k at f16 / q8_0
        for (m, ctx, kv, gb) in [("qwen3.8-27b", 65_536, "f16", 4.3), ("qwen3.8-27b", 65_536, "q8_0", 2.3), ("qwen3.8-27b", 131_072, "f16", 8.6), ("qwen3.8-27b", 131_072, "q8_0", 4.6),
            ("qwen4-35b-a3b", 65_536, "f16", 1.3), ("qwen4-35b-a3b", 65_536, "q8_0", 0.7), ("qwen4-35b-a3b", 131_072, "f16", 2.7), ("qwen4-35b-a3b", 131_072, "q8_0", 1.4)] {
            let got = kv_gb(for_model(m).unwrap().layout, ctx, kv).unwrap();
            assert!((got - gb as f64).abs() <= 0.2, "{m} {ctx} {kv}: {got}");
        }
        // section 2's expert shares are approximate ("~")
        for (m, gb, want) in [("qwen3.5-35b-a3b", 22.24, 0.6), ("qwen4-35b-a3b", 19.36, 0.7), ("qwen4-35b-a3b", 15.09, 0.95), ("qwen4-35b-a3b", 20.52, 0.66)] {
            let e = estimate_auto(for_model(m).unwrap(), gb, "q", 16.0, 65_536, "q8_0", false).unwrap();
            assert!((e["expert_share_on_gpu"].as_f64().unwrap() - want).abs() <= 0.05, "{m} {gb}: {e}");
        }
        // Inkling's cache is not known: said, not guessed; a share above Studio's usual band is said too, but not for Qwen4
        let ink = estimate_auto(for_model("Inkling-2-Mini").unwrap(), 17.63, "UD-Q4_K_XL", 16.0, 65_536, "q8_0", false).unwrap();
        let w = ink["warnings"].to_string();
        assert!(ink["kv_gb"].is_null() && w.contains("not known") && w.contains("without it"), "{ink}");
        assert!(estimate_auto(for_model("qwen4-35b-a3b").unwrap(), 15.09, "q", 16.0, 65_536, "q8_0", false).unwrap()["warnings"].as_array().unwrap().is_empty());
    }

    #[test]
    fn the_manual_moe_estimate_counts_the_cache_when_it_is_known() {
        let l = for_model("Inkling-2-Mini").unwrap().load.unwrap();
        let (without, with) = (estimate(&l, 16.0, Some(24), 8, None), estimate(&l, 16.0, Some(24), 8, Some(1.0)));
        assert!((without["headroom_gb"].as_f64().unwrap() - with["headroom_gb"].as_f64().unwrap() - 1.0).abs() < 0.05, "{without} {with}");
        assert_eq!((with["kv_gb"].as_f64(), with["reserve_gb"].as_f64(), without["reserve_gb"].as_f64()), (Some(1.0), Some(2.0), Some(3.0)));
    }
}

#[cfg(test)]
mod detection_tests {
    use super::*;

    #[test]
    fn real_studio_ids_and_file_names_are_recognised() {
        for name in [
            "unsloth/Qwen3.8-27B-GGUF", "Qwen/Qwen3.8-27B", "Qwen3.8-27B-UD-Q4_K_XL.gguf", "qwen3.8-27b", "Qwen3_8-27B-Q4_K_M.gguf", "Qwen-3.8-27B-Instruct-GGUF",
            "models--unsloth--Qwen3.8-27B-GGUF/snapshots/1a2b3c/model.gguf", "C:\\models\\Qwen3.8-27B-GGUF\\model-00001-of-00002.gguf",
        ] {
            assert_eq!(for_model(name).map(|p| p.id), Some("qwen3.8"), "{name}");
        }
        assert_eq!(for_model("unsloth/Inkling-2-Mini-GGUF").map(|p| p.name), for_model("Inkling_2_Mini-UD-IQ3_XXS.gguf").map(|p| p.name));
        assert!(for_model("unsloth/Inkling-2-Mini-GGUF").is_some());
        assert_eq!(for_model("Qwen3_6-35B-A3B-UD-Q4_K_XL.gguf").map(|p| p.id), for_model("unsloth/Qwen3.6-35B-A3B-GGUF").map(|p| p.id));
        for name in ["unsloth/Qwen3-8B-GGUF", "Qwen3-32B-Q4_K_M.gguf", "Qwen3_8B", "gemma-3-27b-it", ""] {
            assert!(for_model(name).is_none(), "{name}");
        }
    }

    #[test]
    fn the_loaded_model_and_a_hand_picked_profile_win_over_the_configured_name() {
        let none = Map::new();
        note_loaded("detect-test-configured", "unsloth/Qwen3.8-27B-GGUF");
        assert_eq!(detected("detect-test-configured"), "unsloth/Qwen3.8-27B-GGUF");
        assert_eq!(detected("detect-test-unasked"), "detect-test-unasked");
        assert_eq!(active(&none, "detect-test-configured").map(|p| p.id), Some("qwen3.8"));
        let mut per = Map::new();
        per.insert(FORCED_KEY.into(), json!({"profile": all()[0].0}));
        assert_eq!(active(&per, "detect-test-configured").map(|p| p.id), Some(all()[0].0));
        // a hand-picked profile also applies to a model that has none, and an unknown id is ignored
        assert!(active(&per, "gemma-3-4b").is_some());
        per.insert(FORCED_KEY.into(), json!({"profile": "nope"}));
        assert!(active(&per, "gemma-3-4b").is_none());
        assert!(all().iter().all(|(id, name)| by_id(id).is_some_and(|p| p.name == *name)));
    }
}
