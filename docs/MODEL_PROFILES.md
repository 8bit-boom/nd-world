# Model profiles

A **profile** is what is known about how one particular model wants to be run: sampling, how its reasoning is switched and returned, a Studio load that
fits a 16 GB card, quirks. It lives in `rust/nd-gateway/src/model_profile.rs`. A model that matches no profile is sent exactly what it was before.

Profiles today: **Inkling 2 Mini** (full: sampling, effort-only reasoning, MoE load preset), **Qwen3.8 27B** (sampling, thinking switch + effort levels, dense load preset),
**Qwen3.5** (9B and the sizes without their own profile), **Qwen3.5 27B and 35B-A3B**, **Qwen3.6 27B and 35B-A3B** (sampling, thinking switch, no levels, no preset) and
**Qwen4 35B-A3B** (sampling, thinking switch + low / high / xhigh, no preset) and **Ternary Bonsai 2.5 27B** (sampling, thinking switch + medium / xhigh, two load presets). See "Qwen sizes and tiers" below.
The facts were re-read from the primary Hugging Face and Unsloth pages on 2026-12-12 (see "Sources and what is verified").

## How a profile is used

* **Which model counts.** The one Studio has loaded (`/api/inference/status`, asked at most every 30 s), not the name in Settings. The Workbench's
  "Sampling & scripts" panel names it, names its profile or says there is none, and lets the GM pick a profile by hand for the project
  ("Automatic" is the default); that choice is saved with the project and sent with its requests.
* **Matching.** The model name is lower-cased and tested, first without its folder (`unsloth/`, `C:\models\`), then with it (a download folder may be the
  only part that names the model); `Qwen3_8` reads as `Qwen3.8`: `Inkling-2-Mini-GGUF:UD-Q4_K_XL`, `Inkling_2_Mini`,
  `inkling2mini` match Inkling 2 Mini; `Inkling-2-Small`, `Inkling-2`, `mini-inkling` do not. Qwen3.8 needs the literal `qwen3.8` (so `Qwen3-8B` does not match).
* **Sampling order, strongest first:**
  1. this request's own options / a one-off override;
  2. the Workbench project's Sampling (`wb-settings`);
  3. the active model **profile** (unless switched off for that model);
  4. this model's own override in Settings;
  5. the global Settings values;
  6. nothing (the model's own default).

  So while a profile is on, its recommended values **replace** the Settings values (both the global ones and the model's own override), and a Workbench project's
  own values replace the profile. Values the profile has no opinion on (repetition penalty, max output tokens, seed) still come from Settings. "Switch profile
  off" (`"profile": false` in the model's override entry) removes the profile layer and the Settings values apply again; nothing in Settings is ever deleted by a
  profile. A model with no profile has no profile layer: Settings apply exactly as they always did.
* **What the pages say.** Settings > Studio > "Model profile" lists the value in force with its layer and, for each Settings value the profile replaces, a plain
  sentence ("top_k 40 (your global setting) is overridden by the model profile (0) - switch the profile off to use this"). The Workbench Sampling control shows the
  same notices, plus "the profile recommends temperature 1.0, but this project sets 0.8". **Use recommended**: in Settings it only makes sure the profile is on (the
  values in Settings stay as they are); in the Workbench it clears the project's own values for the profile's keys when the profile is on (the profile's apply live
  and follow the thinking state), and stores the recommendation as the project's values when the profile is off. "Clear this model's own sampling values" removes
  the model's override sampling in Settings and switches the profile on.
* **Reasoning and effort `none`.** nd-world **never sends effort `none` by default.** (The model card says the lowest effort does not fully disable reasoning, and an unverified third-party
  report says Studio leaks thinking into answers with `none`.)
  * *Chat* keeps the Effort you chose. A Workbench Effort of Off on Inkling means "the lowest level" (`minimal`), because the template has no on/off switch; on Qwen3.8 it
    means the template's `enable_thinking` switch off.
  * *Short and structured steps* (a call with a JSON schema, `_task: short|structured`, recap schema calls, Deep-read extracts) run as "not thinking" **unless the request chose
    a level itself**: Inkling gets the lowest non-none level the model offers (the model's own `thinking_levels`, else what Studio reported, else the profile's list: `minimal`),
    Qwen3.8 gets `enable_thinking: false` and no level. A model that offers no levels gets nothing sent. A model without a profile keeps what the caller asked.
  * *Opt-in:* in the profile panel, "Use no-thinking for short steps (experimental)" (per model, default OFF, only shown where the template has `none`) restores the old behaviour:
    `reasoning_effort: none` for short steps and for Off. The panel carries a one-line warning about the reported leak.
  * *A level the template would reject is not sent*: Qwen3.8 raises an error for `none`, `minimal` or `max`, so a Settings default of `max` is dropped for it.
  * *Leaked reasoning guard.* Reasoning comes back as `reasoning_content` and is shown as thinking, never saved. If a reasoning block still ends up in the answer text (a server that did not
    split it) nd-world removes it from the saved answer and logs `nd-gateway: warning: reasoning leaked into ...`: a closed `<think>`/`<thinking>`/`<reasoning>`/`<thought>`
    span, a span that never closed, a lone `</think>` (Qwen3.x's template opens the block in the prompt, so only the closing tag comes back: everything before it is dropped), and
    Inkling's `<|content_thinking|>...<|end_message|>` span. Applies to non-streamed answers, structured/recap answers, Workbench passes and turns, and the saved/cached copy of a streamed
    answer; the live stream of a streamed answer is not retroactively changed (the page shows the saved text when it finishes). A reply that has only reasoning is reported as an empty response.
  * The Workbench treats a profile model as having native reasoning (no extra written-notes passes) even before Studio has reported its levels.
  * The load presets carry a thinking cap (`reasoning_budget` with "Time is up. Answer now."); see `docs/THINKING_EFFORT.md`.
* **Effort list and tiers.** The list every picker offers (Workbench Effort, AI Chat Effort, Settings hints, capability report) is, in order of preference: the model's own `thinking_levels` in Settings,
  Where Off is not a real off (`off_sends` is a level, e.g. Inkling: `minimal`), the Off button / option itself reads **Off (minimal)** (Workbench Effort, AI Chat Effort select), not only its tooltip; with a real off (or `none` through the experimental switch) it stays plain **Off**. The AI Chat Effort select keeps showing Off. (`NdEffort.levelLabel`.)
  else what Studio reports in `reasoning_effort_levels` for the loaded model, else the profile's list, else low / medium / high. `Off` is always first and once: a `none` (or `off`) anywhere in a source
  list is that Off entry, never an on-level, so Studio's [none, minimal, low, medium, high, xhigh, max] shows as Off, Minimal, Low, Medium, High, XHigh, Max (Studio's names and order, at most 7 on-levels).
  The Workbench's extra work follows the level's place among the on-levels, cut into thirds (`tier_of`): six levels give minimal / low = low, medium / high = medium, xhigh / max = high; one level = medium,
  two = low / high, three = low / medium / high. **Off on Inkling is its lowest level (`minimal`)**, so it still thinks a little (tooltips say so); `none` is sent only with the per-model experimental switch.
  `xhigh` and `max` are both 0.99 in the template (verified above), and the pages say so. `GET /api/ai/unsloth/effort-levels` and `.../think-levels` report `levels`, `source`, `off_sends`, `same_strength`.
* **Load presets**: see [Load presets](#load-presets) below. Nothing loads until you press Load and confirm.
* **Capability report** ("What can Studio do?") adds the profile line and notes from Studio's status: drafter dropped (with Studio's reason), effective KV type differs from the requested one,
  granted context below the profile's target, experts on the CPU (Inkling) or layers on the CPU (Qwen), vision loaded, and for Qwen the reminder that thinking is a switch plus low / medium / xhigh.

## Which model for what

**Advice, not measurement.** No real model has been run against these lines; replace them with your own numbers (`nd-gateway --benchmark`, see
[the large-model plan](WORKBENCH_LARGE_MODELS_PLAN.md#8-owners-checklist)). For a 16 GB card. The model profile panel in Settings shows the same lines, and the speeds the meter has
measured for the named model since the server started (none until it has answered a few times).

* **Update Studio first**: the automatic presets rely on things (its expert cache on the GPU) that older builds do not have.
* **Qwen4 35B, UD-Q3_K_XL**: the first to try, for everything.
* **Qwen3.8 27B, UD-Q3_K_XL**: compare it for prose and careful checking.
* **Inkling 2 Mini**: agent work. It always thinks, so not for quick structured jobs.
* **Qwen3.5 9B at 6-bit**: many short structured jobs, and before any 2-bit 27B when the format matters.
* **KV cache `q8_0`, not `q4_0`.**

## Load presets

Settings > Studio > chat model memory, for the typed or loaded model. A preset only fills the fields; **nothing loads until you press Load and confirm**, and
nd-world never reloads a model by itself. All fit figures are **rough estimates, computed and not measured**; "Show what Studio runs" gives the real numbers.

**Automatic presets** send `gpu_memory_mode: auto`, the context, `cache_type_kv: q8_0`, `n_parallel: 1`, `speculative_type: auto` (`off` on the dense 27B, whose
files leave no 2 GB free for the drafter), vision on or off, and no layer counts. Studio then places the model, and only then can it keep its cache of the busiest
experts on the GPU. Read in the source of unsloth 2026.12.15: the cache needs one CUDA / ROCm GPU and spilled experts, generally 25-75 % of them resident (Qwen4:
any spill). An older Studio has no such cache. Auto placement may give less context than asked: the panel says so after loading.

| Preset | File | Context | Vision |
|---|---|---:|---|
| Inkling 2 Mini, fits whole | UD-Q3_K_XL | 65,536 | on |
| Inkling 2 Mini, quality | UD-Q4_K_XL | 65,536 | off |
| Qwen3.5 / 3.6 35B, balanced | UD-Q4_K_XL | 65,536 | on |
| Qwen4 35B, balanced | UD-Q3_K_XL | 65,536 | on |
| Qwen4 35B, long | UD-Q3_K_XL | 131,072 | off |
| Qwen4 35B, little RAM | UD-IQ2_M | 65,536 | off |
| Qwen3.8 27B, quality | UD-Q3_K_XL | 32,768 | off |
| Qwen3.8 27B, long | UD-IQ3_S | 65,536 | off |
| Qwen3.8 27B, pictures | UD-IQ3_XXS | 65,536 | on |
| Ternary Bonsai 2.5 27B, balanced | Q2_0 | 65,536 | on |
| Ternary Bonsai 2.5 27B, long | Q2_0 | 131,072 | on |

The estimate is file size + context cache (from the layout; unknown for Inkling and then not counted) + vision part against the card less 2 GB for buffers and the
display. The 9B and the 3.5 / 3.6 27B have no preset.

**Your saved settings win.** When a preset (any of the preset buttons) fills the fields, nd-world reads the launch settings you saved for that model in Studio
(`GET /api/ai/unsloth/chat/saved`) and your "Unsloth context window" setting, and puts them over the preset's values; a saved placement replaces the preset's as a
whole. It also ticks "use my Studio settings for the rest" (`use_saved_settings`), so settings the form has no field for apply too. If Studio's saved settings
cannot be read, the panel says so.

**Advanced: place it yourself** (Inkling 2 Mini and Qwen3.8 27B) keeps the earlier hand numbers. Manual placement turns off the expert cache.

* *Inkling 2 Mini - 16 GB*: 65,536 context, KV `q8_0`, 1 slot, text only, drafter off, 99 GPU layers and `n_cpu_moe` from the estimate (UD-Q4_K_XL 17.63 GB, experts
  about 93 % of the weights, 24 expert layers or Studio's `n_moe_layers`, 3 GB reserved because the cache is not known). Unsloth's T4 (16 GB) benchmark of this quant
  ran 5 MoE layers on the CPU at a short context.
* *Qwen3.8 27B - 16 GB*: UD-Q4_K_XL (17.66 GB), 32,768 context, KV `q8_0`, 1 slot, text only, drafter off, and `gpu_layers` = the most layers that leave room for the
  cache and 1.5 GB of buffers. About a quarter of the layers stay on the CPU, which is slow; the estimate says so.

## Qwen sizes and tiers

Sampling is temperature / top_p / top_k / min_p, thinking then not thinking. Presence penalty is sent from the profile (so it beats a Settings value); JSON steps are always sent 0.

| Profile | Thinking | Not thinking | Presence (thinking / not) | Effort levels | Compact below |
|---|---|---|---|---|---|
| Qwen3.5 (all sizes) | 1.0 / 0.95 / 20 / 0 | 0.7 / 0.8 / 20 / 0 | 1.5 / 1.5 | none (switch) | UD-IQ3_S |
| Qwen3.6 27B, 35B | same | same | 0 / 1.5 | none (switch) | UD-IQ3_S |
| Qwen3.8 27B | same | same | 0 / 1.5 | low, medium, high, xhigh | UD-IQ3_S |
| Qwen4 35B | same | same | 0 / 1.5 | low, high, xhigh | UD-IQ2_XS |
| Qwen4 35B at UD-IQ1_S, IQ1_M, IQ2_XXS | min_p 0.01 | min_p 0.01 | 1.5 / 1.5 | as above | |
| Inkling 2 Mini | 1.0 / 1.0 / 0 / 0 | same | not sent | minimal to max | UD-IQ3_S |

**Tiers** (`world_workbench/light.rs`, Workbench "Small model" setting): **Small** = 12B or less, or a window below 16k; **Compact** = above 12B with a file below the
profile's "compact below" quant; **Large** = the rest. Small and Compact get the short instructions, and ✨ Create in two steps (prose, then one extraction request). Studio's `gguf_variant` (from `/api/inference/status`) is read for the
quant and beats what the model name says; without a profile the quant tags below UD-IQ3_S count, and an unknown size with such a tag is Small. The answer's details say the tier and why.

**Read on 2026-12-24** (Hugging Face API and raw files, Unsloth's `.md` pages): Qwen's READMEs, `config.json` and chat templates for Qwen3.5 27B / 35B-A3B, Qwen3.6 27B / 35B-A3B
and Qwen3.8 27B; Qwen4 35B-A3B's README, `config.json` and `encoding_qwen4.py` (it has no Jinja template); the Unsloth GGUF file lists; Unsloth's Qwen3.5, 3.6, 3.8 and 4 guides.
Verified: the sampling above, the Qwen4 efforts (off, low, high, xhigh; anything else, or a level together with the switch off, raises), the low-quant row, the layer
counts (16 of 64 full-attention layers on a 27B, 10 of 40 on a 35B-A3B, so 64 and 20 KiB of context cache per token at f16).

* **Disagreement:** for Qwen3.6 35B-A3B while thinking, Qwen's card lists presence 1.5 and Unsloth's page 0; the profile uses 0.
* **Computed, not stated:** the 35B's expert share (0.92 = 256 experts x 3 x 2048 x 512 x 40 over 35 B), used only for later estimates.
* **Not verified:** that Studio reports these levels and `gguf_variant` as its source says; that Qwen4's template leaves `<think>` open (treated like the other Qwens);
  Inkling's context cache size; the compact-below boundaries except Qwen4's (from Unsloth's accuracy table). No model was run.

## Ternary Bonsai 2.5 27B

Read on 2027-01-02: the model card and file list of https://huggingface.co/prism-ml/Ternary-Bonsai-2.5-27B-GGUF, and `config.json` and `chat_template.jinja` of the base
model https://huggingface.co/Qwen/Qwen3.8-27B. In Studio, download that repository's **Q2_0** file (7.67 GB).

* **Verified from those pages:** file sizes, the sampling sets, effort `xhigh` / `medium` (`low` unsupported), 262,144 context, Apache 2.0, that `Q2_0` needs llama.cpp
  **b11556 or newer** (older builds give garbage without an error) and that `PTQ1_0` / `PQ2_0` need PrismML's fork.
* **Not verified:** that Studio's llama.cpp is new enough or lists this file; that the GGUF's embedded template equals the base model's; how much it uses on a card (the
  preset figures are computed); its quality. No model was run. PrismML's documentation site could not be read.

## Sources and what is verified

Read on 2026-12-12 (raw files, API and rendered pages; "read" means the text itself, not a summary):

| Fact | Source (read) | Status |
|---|---|---|
| Inkling sampling temperature 1.0, top_p 1.0, top_k 0, min_p 0.0; run with `--jinja` | https://unsloth.ai/docs/models/inkling-2-mini ("Recommended Settings", llama.cpp and `unsloth run` commands); https://huggingface.co/unsloth/Inkling-2-Mini-GGUF/raw/main/Mainline_Support/README.md; https://huggingface.co/thinkingmachines/Inkling-2-Mini/raw/main/generation_config.json (temperature 1.0) | **verified** |
| Inkling effort levels none 0.0, minimal 0.1, low 0.2, medium 0.7, high 0.9, xhigh 0.99, **max 0.99**; unset = 0.9; unknown name or number outside 0..0.99 raises; no `enable_thinking` in the template | https://huggingface.co/thinkingmachines/Inkling-2-Mini/raw/main/chat_template.jinja; the GGUF's embedded template (`gguf.chat_template` in https://huggingface.co/api/models/unsloth/Inkling-2-Mini-GGUF) is identical | **verified** (corrects the earlier list: `minimal` exists, `max` equals `xhigh`) |
| Reasoning comes back as `reasoning_content` in the history format (`<\|content_thinking\|>...<\|end_message\|>`); stop/EOS is `<\|content_model_end_sampling\|>` (id 200006), set by the template/GGUF, nothing for nd-world to send | chat_template.jinja, special_tokens_map.json, config.json, GGUF `eos_token` | **verified** for the template; the field name Studio uses on the wire (`reasoning_content`) is not on these pages: **unverified** (nd-world also splits inline spans) |
| "Setting reasoning effort to its minimum does not fully disable reasoning" | https://huggingface.co/thinkingmachines/Inkling-2-Mini (model card, section 7, limitations) | **verified** (basis of decision: never send `none` by default) |
| Inkling can get stuck in long reasoning loops: set output limits | same model card | **verified** |
| Recommended quant UD-Q4_K_XL **17.63 GB** (the guide also says "17.6"); Q4_K_M 16.61, IQ4_XS 15.73, Q3_K_XL 13.63, Q8_K_XL 22.87; mmproj-F16 0.64 GB; drafter Q8_0 0.5 GB (0.4 old format) | Unsloth guide table; HF file tree https://huggingface.co/api/models/unsloth/Inkling-2-Mini-GGUF/tree/main | **verified** (the earlier "17.6 vs 16.61 disagree" was two different quants) |
| 24 layers, middle 12 (layers 6-17) run 3 times, 128 experts / 8 routed per token, hybrid local/global attention, 1,048,576 context, text + image in, text out, **no audio** (template refuses audio parts), Apache 2.0 | model card; config.json (`core_start 6`, `core_end 18`, `num_passes 3`, `n_routed_experts 128`, `model_max_length 1048576`); template | **verified**. Total parameters: card says 26.2B (3.4B active per pass, 5.4B effective), Unsloth page and a dev.to summary say 26.4B: the sources differ, not used by nd-world |
| Hardware: the official card says 32 GB class (DGX Spark, 32 GB+ Apple silicon, 32 GB+ VRAM recommended); Unsloth: 4-bit needs 17-18 GB of RAM + VRAM total | model card; Unsloth guide table | **verified** (so 16 GB means experts on the CPU) |
| Q8_0 KV cache works (an earlier extra-memory bug is fixed) and costs 3-7 % decode speed for 2x context | Unsloth guide ("Inference optimizations") | **verified** (basis for KV `q8_0`) |
| Unsloth's T4 16 GB run of UD-Q4_K_XL used "5 MoE layers on CPU" (about 19.7-23.9 tokens/s) | Unsloth guide table | **verified** as a benchmark; the context used is not stated. It is the only primary `n_cpu_moe` figure; the "about 8" of one community guide is dropped |
| Root GGUFs need Unsloth Studio / Desktop or Unsloth's llama.cpp prebuilts (looped layout); mainline llama.cpp reads the files in `Mainline_Support/` from **build b12611**; older builds give wrong output (perplexity about 130 instead of 7.65) | https://huggingface.co/unsloth/Inkling-2-Mini-GGUF/raw/main/Mainline_Support/README.md; Unsloth guide ("all quants are updated so mainline llama.cpp can load them") | **verified**. Replaces the earlier "PR 32809 / 32807" note |
| Experts kept on the CPU gave garbage on long prompts (about 4-6K tokens) | llama.cpp issue 32755 | **unverified**: github.com is not reachable from the session; not on any page read. Kept as a warning in the profile |
| DSpark drafter: Unsloth's builds/Studio use the old drafter format, mainline needs its own files; best depth 2 (Unsloth) / 3-5 (mainline) | Unsloth guide; Mainline_Support README | **verified**. "Studio drops the drafter when experts spill to the CPU" is **not on these pages** (it came from the task brief); Studio's `spec_fallback_reason` is shown when it says so |
| Effort `none` leaks thinking into answers in Studio | one third-party Studio benchmark (reported to the owner) | **unverified**; no primary page mentions it. Hence the opt-in switch and the leak guard |
| Qwen3.8-27B sampling: thinking 1.0 / 0.95 / top_k 20 / min_p 0 (presence penalty 0), non-thinking 0.7 / 0.8 / 20 / 0 (presence penalty 1.5), repetition penalty 1.0 | https://huggingface.co/Qwen/Qwen3.8-27B (README "Best Practices"); https://unsloth.ai/docs/models/qwen3.8 ("Recommended Settings") | **verified**: the two pages agree (the earlier note that Qwen's page mislabels the sets was wrong). nd-world does not send presence penalty |
| Qwen3.8 thinking is **on by default**, switched per request with `enable_thinking`; with it off the template inserts an empty `<think></think>`; with it on the prompt ends in `<think>` | chat template (https://huggingface.co/api/models/unsloth/Qwen3.8-27B-GGUF `gguf.chat_template`; Qwen's own https://huggingface.co/Qwen/Qwen3.8-27B/raw/main/chat_template.jinja differs only in system-message merging and the `high` alias) | **verified** |
| Qwen3.8 `reasoning_effort`: **xhigh (default), medium, low**; applies only while thinking is on; any other value (none, minimal, max) raises a template error; Unsloth's GGUF template additionally reads `high` as `xhigh` (Qwen's own does not); `preserve_thinking` is on unless set false | Qwen README ("supported levels are xhigh, medium, and low"); both templates; Unsloth guide ("xhigh (default), medium, low, none" is the guide's list; the template does not accept `none`) | **verified** (contradiction: the Unsloth guide's list names `none`, the template it ships raises on it; the template wins, nd-world never sends it). The earlier profile's `high` / "low, medium, high, xhigh" list is corrected to low / medium / xhigh |
| Qwen3.8-27B: dense, 64 layers (every 4th full attention: 16), 4 KV heads, head_dim 256, native context 262,144 (YaRN to 1M), vision-language, MTP trained, Apache 2.0 | Qwen README; config.json of both repos | **verified** |
| Qwen3.8-27B GGUF sizes: UD-Q4_K_XL 17.66, Q4_K_M 16.56, Q4_K_S 15.36, IQ4_XS 14.35, Q3_K_XL 13.15, IQ3_S 12.04, IQ3_XXS 10.93, Q2_K_XL 9.95 GB; mmproj 0.93 GB | HF file tree https://huggingface.co/api/models/unsloth/Qwen3.8-27B-GGUF/tree/main | **verified** |
| Qwen3.8 memory: 4-bit quants "work on 16-19 GB" of total memory (RAM + VRAM); MTP needs 1-2 GB extra | https://unsloth.ai/docs/models/qwen3.8 | **verified**. Unsloth gives no 16 GB-VRAM load recipe for the 27B: the context target, KV type and GPU-layer count in the preset are **nd-world's estimate**, not a published setting |
| Qwen3.8 stop token | GGUF `eos_token` `<\|im_end\|>` | **verified**, handled by the template |
| https://crewmark.ai | the page answers "Crewmark is offline - the service has been shut down" | **not available**; nothing taken from it |
| dev.to guide | https://dev.to/aistudio_video/check-hardware-and-context-caps-before-you-run-inkling-2-mini-locally-2j9j (the most relevant of the articles found by search; it restates the model card: 32 GB class, 1M local vs 256K hosted cap, effort minimum does not fully disable reasoning, 26.4B vs 3.4B / 5.4B) | **read**, secondary source; adds nothing the model card does not say |
| llama.cpp issue 32755 | https://github.com/ggml-org/llama.cpp/issues/32755 | **not read** (blocked) |

Not found on any page: how Studio names the reasoning field on the wire, whether Studio's own Effort list for Inkling includes `minimal`, and a context Studio will actually grant on a 16 GB card.
Studio's own status report (`reasoning_effort_levels`, `context_length`) is used when it is available, and the Settings page shows what Studio really runs.

## Adding a profile

1. Add a `Profile` to `PROFILES` in `model_profile.rs`: a `matches` function over the base name (see `is_inkling_mini`; test non-matches too), `sampling_think` /
   `sampling_plain` (only values you have a source for), `effort_only` / `none_supported` / `thinking_switch` / `effort_levels` (lowest first, without `none`) / `effort_aliases`
   to match the template, optional `load: LoadAdvice` (`dense: Some(..)` for a non-MoE model), `quirks` and `sources`.
2. Add the facts to the table above with their status and the URL you read. Mark anything you did not read yourself as unverified.
3. Tests: name matching (odd spellings and near misses) in `model_profile.rs`, request bodies in `tests/workbench_sampling.rs` / `tests/model_profile.rs` / the `effort_tests` in `ai.rs`.

Workbench sampling and the script follow-up setting are in `docs/WORKBENCH_BACKGROUND.md`.
