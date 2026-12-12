# Model profiles

A **profile** is what is known about how one particular model wants to be run: sampling, how its reasoning is switched and returned, a Studio load that
fits a 16 GB card, quirks. It lives in `rust/nd-gateway/src/model_profile.rs`. Profiles are advice with a source: they fill in only what nobody has set,
and a model that matches no profile is sent exactly what it was before.

Profiles today: **Inkling 2 Mini** (full) and **Qwen3.8** (sampling only).

## How a profile is used

* **Matching.** The model name is lower-cased, its folder (`unsloth/`, `C:\models\`) removed, and tested: `Inkling-2-Mini-GGUF:UD-Q4_K_XL`, `Inkling_2_Mini`,
  `inkling2mini` match Inkling 2 Mini; `Inkling-2-Small`, `Inkling-2`, `mini-inkling` do not. Qwen3.8 needs the literal `qwen3.8` (so `Qwen3-8B` does not match).
* **Sampling layers**, strongest first: this request's own options > the project's Workbench Sampling (`wb-settings`) > this model's override in Settings >
  the instance-wide Settings value > the profile's recommendation > nothing (the model's default). A global setting that differs from the recommendation is
  *kept* (it is explicit) and shown as a conflict in Settings > "Model profile"; "Use recommended" stores the recommendation as the model's own override, which then beats the global one. "Switch profile off" (`"profile": false` in the model's override) removes the profile layer.
* **Reasoning.** For Inkling the template has no thinking on/off switch; the level alone decides. So "not thinking" is sent as `reasoning_effort: "none"` (and
  `enable_thinking: false`), and short or structured steps (a call with a JSON schema, `_task: short|structured`, Deep-read extracts) run with effort none unless the
  request chose a level itself. Chat keeps the level from Studio's Effort list. The reasoning comes back as `reasoning_content`; it is shown as thinking, never
  put in a saved answer or in the history sent back, and a reply that has only reasoning is reported as an empty response.
  The Workbench treats such a model as having native effort (no extra written-notes passes) even before Studio has reported its levels.
* **Load preset** (Settings > Studio > chat model memory): "Preset: Inkling 2 Mini - 16 GB" fills in 65,536 context, KV `q8_0`, 1 slot, text only, drafter off, and
  `n_cpu_moe` (manual placement, 99 GPU layers). It is suggested when the typed or loaded model matches; nothing loads until you press Load and confirm.
  The `n_cpu_moe` and fit check use a **rough estimate**: weights from the published file size (17.6 GB), the share that is experts (assumed 90%) and the
  number of expert layers (Studio's `n_moe_layers` when known, else assumed 24), against a 16 GB card with 3 GB kept for cache and buffers. The context cache
  is not estimated (its size depends on the model layout, which only Studio knows after loading).
* **Capability report** ("What can Studio do?") adds the profile line and warnings from Studio's status: drafter dropped (with Studio's reason), effective KV
  type differs from the requested one, granted context below the profile's target, experts on the CPU (with the llama.cpp caveat), vision loaded.

## Sources and what is verified

Nothing below was checked against a real Inkling or Studio. The session that wrote this could not open huggingface.co, unsloth.ai, dev.to or crewmark.ai
(blocked network); facts come from **web search result summaries** of those pages and of the model card, not from the pages themselves.

| Fact | Source | Status |
|---|---|---|
| Sampling temperature 1.0, top_p 1.0, top_k 0, min_p 0.0; run with `--jinja` | Unsloth Inkling 2 Mini guide (unsloth.ai/docs/models/inkling-2-mini), its llama.cpp / Studio commands | stated by the guide per search summary; page not read |
| Effort levels none / low / medium / high / xhigh / max (numbers 0, 0.2, 0.7, 0.9, 0.99); template default 0.9; `enable_thinking` not used by this template | Unsloth Inkling guide and fine-tuning page, Hugging Face blog; a third-party docs issue agrees; one package card disagrees on `enable_thinking` | mostly agreed; `enable_thinking` conflict unresolved (nd-world sends both) |
| Recommended quant UD-Q4_K_XL about 17.6 GB | Unsloth guide (another page says 16.61 GB for the same file) | sizes disagree; 17.6 used as the task stated |
| 26.4B total parameters, MoE, 24 layers, layers 6-17 looped (run 3 times), text and image input, no audio, Apache 2.0, ~1M context | Thinking Machines model card, aggregator pages | search summary; active-parameter figure differs between sources (3.4B vs 5.4B effective) |
| Looped layers with experts on the CPU (`--n-cpu-moe`) gave garbage on long prompts (about 4-6K tokens); fix in llama.cpp PR 32809 / 32807, not in a numbered release at the time | llama.cpp issue 32755 | reported; fix state uncertain. The preset warns about it |
| `n_cpu_moe` about 8 for a 16 GB card | one community guide | unverified; used only as a starting point |
| Studio drops the DSpark drafter when experts spill | the task brief from the owner | not independently confirmed; the status report's `spec_fallback_reason` is shown when Studio says so |
| `reasoning_effort: none` broke Studio's reasoning parser (thinking leaked into the answer) | one third-party Studio benchmark | **unverified and worrying**: if you see thinking in answers, switch the profile off for the model |
| Qwen3.8-27B: thinking 1.0 / 0.95 / top_k 20 / min_p 0; non-thinking 0.7 / 0.8 / 20 / 0 (presence penalty 0 / 1.5 not sent by nd-world) | Unsloth Qwen3.8 guide and HF page; the official Qwen page labels the sets differently | labels conflict; Unsloth's used |

Not found: Inkling's stop tokens and end-of-turn markers (nothing is set; Studio's template handles them), a native context limit Studio will actually grant on a
16 GB card, and whether Studio's reasoning field name is always `reasoning_content` (nd-world also splits inline `<think>` blocks).

## Adding a profile

1. Add a `Profile` to `PROFILES` in `model_profile.rs`: a `matches` function over the base name (see `is_inkling_mini`; test non-matches too), `sampling_think` /
   `sampling_plain` (only values you have a source for), `effort_only` / `none_supported` / `effort_levels` if the template is effort-only, optional `load: LoadAdvice`,
   `quirks` and `sources`.
2. Add the facts to the table above with their status. Mark anything you did not read yourself as unverified.
3. Tests: name matching (odd spellings and near misses) in `model_profile.rs`, request bodies in `tests/workbench_sampling.rs` / `tests/model_profile.rs`.

Workbench sampling and the script follow-up setting are in `docs/WORKBENCH_BACKGROUND.md`.
