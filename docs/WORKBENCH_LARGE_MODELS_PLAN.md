# World Workbench on the stronger local models: findings and plan (LM)

Written 2026-12-23 against `5ff3761d`. Target: Unsloth Studio on one 16 GB GPU with Inkling 2 Mini, a Qwen 27B or a Qwen 35B, probably with part of the model in system memory.
This is a plan. No application code was changed. It is the second half of [`WORKBENCH_SMALL_MODELS_PLAN.md`](WORKBENCH_SMALL_MODELS_PLAN.md) (items SM-01 to SM-26), which is not executed yet. **Section 7 joins the two into one order; follow that order, not the pass numbers.**

**How to use it.** One step of section 7 per run. Each item has its problem, change, effect, risk, test and size (S = under an hour of edits, M = half a day, L = a day). Line numbers are from `5ff3761d`; search for the function name if they moved. File names without a folder are in `rust/nd-gateway/src/world_workbench/`; `src/` means `rust/nd-gateway/src/`.

**Labels**
- **code**: read in nd-world at `5ff3761d`.
- **source**: read in the code of `unsloth` 2026.12.15 (contains Studio) or llama.cpp `master` on 2026-12-23. The owner's versions may differ.
- **published**: a number from Unsloth, Qwen or Hugging Face pages, measured on their hardware.
- **computed**: arithmetic from published file sizes and `config.json`.
- **not tested**: a judgement. **No real model was run for this document.**

---

## 1. The short version

1. **Loading is probably the biggest speed win, and it needs no prompt work.** Our Inkling preset pins layers by hand (`gpu_memory_mode: manual`). Studio only uses its GPU cache for experts in **auto** mode, so our preset switches it off (source). Studio's own notes report 1.6x to 3x faster decoding with it for Inkling on 16 GB, and Unsloth publishes 127 against 70 tokens/s for Qwen4 on 16 GB (G1).
2. **The newest 35B is unknown to nd-world, and the 27B/35B of the 3.5 family get the 9B's profile.** Qwen4-35B-A3B and both Qwen3.6 models have no profile at all (G2).
3. **After SM-04, small-model mode will switch on for a 35B only because its file is 2-bit.** One on/off bit decides instructions, evidence, passes and tools together. A strong model with a compressed file needs some of that help and not the rest (G3).
4. **Models that already think are made to think three times.** Agent steps and audit pieces at High send three thinking requests each, whatever the model: up to 42 for one agent run (G4).
5. **Almost nothing is reused between requests.** The evidence changes every turn and sits near the start of the system prompt. On these models a change there means the whole prompt is read again, also for every variant and every extra pass (G5). We cannot see it, because nd-world never reads the speed figures Studio returns (G6).
6. **Fixed limits waste a 64k-128k window.** The audit reads at most about 60,000 characters of a world and cuts each entity at 900; the agent sees 5,000 characters per lookup (G7).

---

## 2. The models

### Which releases exist (Hugging Face, Qwen's own account, 2026-12-23)

| Model | Released | Type | Note |
|---|---|---|---|
| Qwen3.5-27B, Qwen3.5-35B-A3B | 2026-02-24 | dense, MoE | thinking is on/off only |
| Qwen3.6-35B-A3B, Qwen3.6-27B | 2026-04-15, 04-21 | MoE, dense | on/off, plus "preserve thinking" |
| **Qwen3.8-27B** | 2026-08-05 | dense | newest 27B found; efforts low, medium, xhigh |
| **Qwen4-35B-A3B** | 2026-12-03 | MoE | newest 35B; efforts low, high, xhigh |
| Inkling 2 Mini | see `MODEL_PROFILES.md` | MoE, 26.4B, 5.4B active | effort levels only, cannot fully stop thinking |

No Qwen4 27B and no Qwen3.8 35B appeared in the listing. That is an absence in a list, not proof.

### Layout that decides memory and speed (computed from `config.json`)

| | 27B (3.5 / 3.6 / 3.8) | 35B-A3B (3.5 / 3.6 / 4) |
|---|---|---|
| Layers with a real context cache | 16 of 64 | 10 of 40 |
| Context cache, f16 | 65,536 bytes per token | 20,480 bytes per token (Qwen4 adds a small index) |
| 64k context, f16 / q8_0 | 4.3 / 2.3 GB | 1.3 / 0.7 GB |
| 128k context, f16 / q8_0 | 8.6 / 4.6 GB | 2.7 / 1.4 GB |
| Work per token | all 27B | about 3B |
| Native context | 262,144 | 262,144; Qwen4 1,048,576 |

So **a long context is nearly free on the 35B and moderately priced on the 27B**. `src/tuning.rs:16` assumes 320 MB per 1k tokens for this size; the real figures are 64 and 20 MB. `docs/CONTEXT_BUDGET.md` repeats the high estimate.

### What fits a 16 GB card

Computed. 16 GiB is 17.2 GB in file-size units. Minus about 1 GB for the display and 1 GB for buffers leaves **about 15.2 GB for weights and cache** (q8_0). Vision costs 0.9 GB more (Inkling 0.64), the Qwen drafter 1-2 GB (Unsloth), 0.5-0.6 GB of it weights on Qwen4.

**Dense 27B: aim to fit it whole.** Every layer in system memory slows every token.

| Qwen3.8-27B file | Size | Left at 32k | Left at 64k | Advice |
|---|---:|---:|---:|---|
| UD-IQ3_XXS | 10.93 | 3.1 | 2.0 | 64k with vision |
| **UD-IQ3_S** | 12.04 | 2.0 | 0.9 | **64k text, or 32k with vision** |
| **UD-Q3_K_XL** | 13.15 | 0.9 | -0.3 | **32-48k text: best quality that fits whole** |
| UD-IQ4_XS | 14.35 | -0.3 | -1.5 | about 24k, or a few layers on the CPU |
| UD-Q4_K_XL (today's preset) | 17.66 | -3.6 | -4.8 | about a quarter of the model on the CPU |

The 3.5 and 3.6 files are about 1.3 GB bigger at UD-Q3_K_XL (14.4-14.5), so take one step down there.

**MoE: spilling experts is normal.** "Share" is the part of the experts that stays on the GPU at 64k.

| File | Weights | Share | Advice |
|---|---:|---:|---|
| Qwen3.5-35B-A3B UD-IQ3_S | 13.58 | all | fits whole |
| Qwen3.5-35B-A3B UD-Q4_K_XL | 22.24 | ~0.6 | good candidate for the expert cache |
| Qwen4-35B-A3B UD-IQ2_M | 15.09 | ~0.95 | short of RAM |
| **Qwen4-35B-A3B UD-Q3_K_XL** | 19.36 | ~0.7 | **Unsloth's own pick for a 16 GB RTX 5080** |
| Qwen4-35B-A3B UD-IQ4_XS | 20.52 | ~0.66 | next step up with 32 GB of RAM or more |
| Inkling 2 Mini UD-Q3_K_XL | 13.63 | all | fits whole |
| Inkling 2 Mini UD-Q4_K_XL (today's preset) | 17.63 | ~0.8 | a few experts on the CPU |

Qwen4 also has an 11.5 GB lookup table ("engram") that Studio reads from the SSD, so its download is bigger than its memory use. Shares for Qwen4 use Unsloth's published expert sizes; Qwen3.5 assumes 90 % and Inkling 93 % experts.

**How much a low quant hurts.** For Qwen4, Unsloth publishes accuracy on four benchmarks of 93.4-95.2 % for every file from UD-IQ1_M to UD-Q4_K_XL (original: 95.3 %). In its tests tool calling shows no clear loss from UD-IQ2_XXS up, and long-context lookup at 128k is 98-100 % for every file except UD-IQ1_S. **So a 2-bit Qwen4 is not a small model.** I found no such table for Qwen3.8-27B or Inkling 2-bit; treat those with more care.

### Sampling

| Model | Thinking | Not thinking |
|---|---|---|
| Qwen3.5 | 1.0 / 0.95 / top_k 20 / min_p 0, presence 1.5 (0 for precise work, temperature 0.6) | 0.7 / 0.8 / 20 / 0, presence 1.5 |
| Qwen3.6 | 1.0 / 0.95 / 20 / 0, presence 0 (precise: 0.6) | 0.7 / 0.8 / 20 / 0, presence 1.5 |
| Qwen3.8, Qwen4 | 1.0 / 0.95 / 20 / 0, presence 0 | 0.7 / 0.8 / 20 / 0, presence 1.5 |
| Qwen4 UD-IQ1_S, IQ1_M, IQ2_XXS | min_p **0.01** and presence **1.5**, against loops | same |
| Inkling 2 Mini | 1.0 / 1.0 / off / 0 | same |

Studio adds the Qwen4 low-bit row itself, but only for fields we do not send. A Qwen4 profile that always sends `min_p: 0` would undo it.

### Thinking

| | Qwen3.5 / 3.6 | Qwen3.8 | Qwen4 | Inkling |
|---|---|---|---|---|
| Control | on/off | on/off + effort | effort, `off` included | effort only |
| Levels | none | low, medium, xhigh (default) | low, high (default), xhigh | minimal to max |
| Unknown level | - | template error | template error | template error |
| Where the effort is written | end of the prompt | **first line of the system prompt** (low and xhigh; medium and off write nothing) | **first line of the system prompt, always** | after the system prompt |

Studio replaces an unsupported level by one the template has (source), so the errors only reach us with an older Studio or another server. The last row matters for speed: **changing the effort between two requests makes Qwen4 read everything again.**

---

## 3. What Studio and llama.cpp do

| Question | Answer | Basis |
|---|---|---|
| Is the prompt reused between requests? | Yes, by default, up to the first token that differs | llama.cpp server README |
| Is that true for these models? | **Only from a checkpoint.** "With a hybrid or SWA model, a prompt that differs before the end can only be reused from a checkpoint" | same |
| Where are the checkpoints? | At the start of the **last user message**; at user messages at least 8,192 tokens past the previous checkpoint; and shortly before the end (about 516 and 4 tokens at the default micro-batch). At most 32 | source `server-context.cpp` |
| What if the system prompt differs? | No checkpoint lies before the first user message, so nothing is reused | follows from the row above |
| Several conversations on one slot? | Evicted states go to system memory, 8 GiB by default (`cache_ram`) | README |
| Can we see it? | Yes: `timings` has `cache_n`, `prompt_n`, `prompt_per_second`, `predicted_per_second`; `usage` has `cached_tokens` | README; Studio `routes/inference.py` |
| Expert cache on the GPU | `--moe-cache-mib auto`. Studio adds it only with `gpu_memory_mode: auto`, one discrete CUDA/ROCm GPU and spilled experts; generally when 25-75 % of the experts fit, for Qwen4 on any spill | source `_moe_cache_auto_eligible`, `_MOE_CACHE_ANY_SPILL_ARCH` |
| Its gain | 16 GB, Qwen4: 127 against 70 tokens/s. Inkling UD-Q4_K_M at 200k on 16 GB: 1.6x to 3.0x | published; comment in Studio's source |
| Auto mode and context | Auto may lower the context to fit the card; manual does not | `LoadRequest` description |
| Drafter | Qwen4's is built in, about 1.2-1.3x at depth 2; try 1 when experts spill. Inkling's DSpark 1.11-1.17x | published |
| q8_0 context cache | 3-7 % slower than f16 on Inkling, twice the context | published |
| Earlier reasoning sent back | `reasoning_content` on assistant messages is accepted | source `ChatMessage` |
| Tool calls | supported, several at once only on request; a JSON schema is ignored while tools can be called | llama.cpp docs; SM plan section 2 |
| Reasoning budget | when loading only (`reasoning_budget`, `reasoning_budget_message`), not per chat request | SM plan section 2 |
| Inkling and old Studio | Before late November, Studio priced its context wrongly and ran 2-3x slower. **Update Studio first** | Unsloth's Inkling page |

---

## 4. Findings

**G1. Our presets switch off Studio's best placement.** (code + source) `src/model_profile.rs:432-436` and `:457-461` set `manual`, `gpu_layers` and `n_cpu_moe` as soon as the file does not fit. `_moe_cache_auto_eligible` refuses manual mode. The presets also always pick UD-Q4_K_XL, 32k for the 27B, vision off and drafter off. `estimate()` (`:364`) does not count the context cache, although it can be computed. The 25-75 % rule means Inkling UD-Q4_K_XL at 64k (share ~0.8) may not get the cache either; then auto is no worse than today, not faster.

**G2. Missing and wrong profiles.** (code) `is_qwen35` (`model_profile.rs:110`) matches every "qwen3.5", so the 27B and 35B show 9B advice and have no preset. Qwen3.6 and Qwen4 match nothing, so:
- they get the instance-wide sampling from Settings instead of their own;
- `task_think` (`src/ai.rs:172`) leaves thinking **on** for short JSON steps when the caller asked for it, because "no profile" keeps the caller's choice;
- until Studio has answered, the levels are low / medium / high, and Qwen4 has no medium.

**G3. One bit for four decisions.** (code) `light::small_model` (`light.rs:6`) looks for a quant tag before the size. Today it seldom sees a quant (SM plan B1). With SM-04 it will, and `UD-IQ2_M` or `UD-IQ3_XXS` makes any 27B or 35B "small". SM-08, 10, 14, 15, 16, 18, 19 and 21 then all apply. Capping evidence at 4,000-6,000 tokens for a Qwen4 with a 128k window would throw away what it is good at.

**G4. Stacked thinking.** (code)
- `think.rs:27` (`working_notes`) runs notes at Medium and notes + review at High, and never asks whether the model thinks by itself. It is used by every agent step (`agent.rs:308`), audit piece (`agent.rs:701`) and the chat jobs (`src/ai.rs:2229`). High means 3 requests per step: 42 for 14 steps, 36 for a 12-piece audit.
- The chat turn does ask (`turn.rs:828`), but `native_reasoning()` (`model_profile.rs:253`) needs effort levels. Qwen3.5 and 3.6 think natively without levels, so they get the extra passes too. SM-08 fixes this in small mode only.

**G5. The prompt cache is thrown away.** (code + source)
- `turn.rs:726` puts the evidence into the page's template inside the system prompt, after about 150 tokens. All rules and the whole history come after it. New evidence means everything is read again.
- The notes pass, the review and the answer each append different text to the system prompt (`turn.rs:832`, `:844`); so does every variant (`variants_sequential`). Three variants of a 13,000-token prompt read about 39,000 tokens.
- Once the history is over its share, `fit_history` drops one more old message each turn, which moves everything again.
- Agent steps are fine: their system prompt is stable and messages are only appended. The extra passes of G4 break that.
- For scale: at 1,000 prompt tokens per second, 13,000 tokens are 13 seconds; at 300, 43 seconds. The owner's speed is unknown; LM-08 will show it.

**G6. No speed figures, no time limit.** (code) nd-gateway never reads `timings`, `usage` or `cached_tokens`. Time estimates assume 25 tokens per second (`tune.rs:70`), wrong in both directions here. Non-streamed calls (`chat_detail`, `generate_chat_format`) have no time limit, so a stuck reasoning loop holds a job for as long as the model likes.

**G7. Limits made for small windows.** (code)

| Where | Limit | At 64k or more |
|---|---|---|
| Deep audit `agent.rs:601`, `:651`, `:674` | 12 pieces of 5,000 characters, 900 per entity | sees ~60,000 characters; finds contradictions only inside one piece |
| Agent `agent.rs:13-14`, `:188` | 14 steps, 5,000 characters per result, stored replies cut at 4,000 | a long entity is never seen whole |
| World brief `create_ctx.rs:8-17` | 1,500 / 2,500 tokens, 40 names | new entities clash with names it never saw |
| Lore check `lore.rs:14-18` | 8 passages of 1,400 characters | |
| Long text `longtext.rs:19-21` | 110 characters remembered per section | later sections forget earlier ones |
| Long text `tune.rs:75-79` | sections above 2,500 words (1,200 in Russian) | these models can write more in one go |
| Import `doc_import/chunk.rs:16` | 6,000 tokens per chunk | more chunks and more duplicates to merge |

Chat evidence does scale: 15-45 % of the window (`turn.rs:187`), at most 60,000 tokens. At High with 128k that is 57,600 tokens to read **every turn**, which on a spilled model can take a minute. It needs a time limit, not only a size limit.

**G8. Room for the thought.** (code) `tune::think_reserve` keeps 5,000 tokens for "high" and 8,000 above; the chat headroom is 4,096 (`src/ai.rs`, `thinking_predict`). Qwen recommends up to 32,768 output tokens for the 3.5 family, and its Qwen4 card suggests far larger limits. A capped long thought leaves no answer. SM-11's proposed budget of 4,096 is right for small models and too tight here. Section writing in `longtext.rs` reserves nothing, although Inkling always thinks.

**G9. Vision is off and unchecked.** (code) All listed models read images. Presets disable it. Only the media job looks at `is_vision` (`media.rs:393`); chat sends pictures at full size without checking. The agent cannot look at an entity's picture or a map.

---

## 5. Model tiers: the idea that joins the two plans

Replace the small-mode bit with one function, `light::caps(...)`, that returns a **tier** and named settings. Every SM and LM item asks for a setting, never for a model name.

| | **Small** | **Compact** | **Large** |
|---|---|---|---|
| Who | up to 12B, or a window below 16k | above 12B with a file compressed enough to be unreliable | above 12B otherwise |
| Examples | Qwen3.5 9B | Qwen3.8-27B or Inkling at Q2 / IQ2 / IQ3_XXS; Qwen4 at IQ1 and IQ2_XXS only | Qwen3.8-27B UD-IQ3_S and up; Qwen4 from UD-IQ2_XS; Inkling UD-Q3_K_XL and up |
| Instructions | short | short | full |
| Evidence cap | 4k / 6k tokens (SM-14) | 12k / 20k | by time (LM-13) |
| Thinking | one native request, character cap | one native request, token budget | one native request, token budget |
| ✨ Create | two steps (SM-16) | two steps | one step, schema-checked repair (SM-17) |
| Agent | small toolset | full toolset, strict schema | full toolset, strict schema, several reads per step |
| Audit piece | 2,500 characters | 8,000 | up to a quarter of the window |

- The quant line for each model is a field of its profile (`compact_below`), because Unsloth's numbers show it differs per model. Without a profile the SM-04 tags decide, but give Compact above 12B, not Small. An unknown size counts as today.
- The setting stays: On = Small, Off = Large, Automatic = the table. Add "Compact" as a fourth choice. Show the tier and the reason in the turn's details.
- The boundaries are judgements (not tested) except Qwen4's, which follow Unsloth's table.

---

## 6. The items

### Pass L1: know the model

**LM-01. Tiers instead of one bit.** (M)
- Problem: G3. Change: `light.rs` gets `enum Tier { Small, Compact, Large }` and `struct Caps` with the rows of section 5; `caps(setting, model, variant, window, profile)` replaces `wanted` at `turn.rs:734` and is available to agent, audit, batch and long text. Size comes from the profile, else from the name.
- Effect: SM items can be built once with the right switch. Risk: low; at this point only the instruction length depends on it.
- Test: a table of model + variant + window → tier, with every example of section 5, plus `UD-IQ3_XXS` for 9B, 27B and Qwen4.

**LM-02. Read all facts Studio reports.** (S; do it together with SM-04)
- Problem: G2, G9. Change: `refresh_levels` (`world_workbench.rs:607`) stores one `ModelFacts`: `gguf_variant` (SM-04), `is_vision`, context, effort levels, `n_moe_layers`, `speculative_type`, whether thinking can be switched. Forget them when another model is active. Missing fields mean "unknown", never "no".
- Test: mock status with all fields, with none, and for another model.

**LM-03. Profiles for the real models.** (M)
- Problem: G2. Change: split `qwen3.5` by size into the 9B-and-below profile and `qwen3.5-27b`, `qwen3.5-35b-a3b`; add `qwen3.6-27b`, `qwen3.6-35b-a3b` and `qwen4-35b-a3b`. Values from section 2; layout numbers go in too: parameters, expert share, context bytes per token, layers, `compact_below`. Sampling gets `presence_penalty` (needs SM-07), and a per-quant override for Qwen4's three smallest files. Qwen4: levels low / high / xhigh, off = switch off. Remove the hard-coded "qwen3.8" branch in `model_levels_from`.
- Effect: right sampling, levels and short JSON steps without thinking. Risk: a test expects `qwen3.6-27b` to have no profile; change it on purpose. `effort_levels` tests need the new models.
- Test: name spellings (`unsloth/Qwen4-35B-A3B-GGUF`, folder paths, `Qwen3.5-9B` still the old one); sampling per state; Qwen4 UD-IQ2_XXS sends min_p 0.01.

**LM-04. "Thinks natively" means exactly that.** (S)
- Problem: G4. Change: `native_reasoning()` is true for every profile whose model can think, levels or not. The Think menu shows only what works: for on/off models Off / On, with Low / Medium / High still choosing how much **evidence** is read. A saved level the model lacks maps to the nearest one, higher on a tie, instead of being dropped.
- Test: Qwen3.5-27B is native; a project saved with "medium" on Qwen4 runs at high; the page and the server agree (`effort_levels.js` and `.rs`).

### Pass L2: think once, with room to finish

**LM-05. One thinking request for every native model.** (S; replaces the condition in SM-08)
- Problem: G4. Change: `working_notes` returns nothing when the model is native and thinking is on, in every tier. The project's "extra passes" tick still wins. A model that cannot think keeps its notes passes in Compact and Large; Small keeps SM-08's single one.
- Effect: at High an agent run drops from up to 42 thinking requests to 14, an audit from 36 to 12. Risk: some users liked the written notes; the tick stays. Test: request counts per tier, level and model kind, for chat, agent, audit and chat jobs.

**LM-06. Budgets that fit the model.** (M; shares code with SM-11)
- Problem: G8. Change: one table in `tune.rs`: thought budget by tier and level. Start with Small 4,096 (SM-11), Compact 8,192, Large 8,192 / 16,384 / 24,576 for low / middle / high, never more than 40 % of the window. `think_reserve`, `thinking_predict` and `long_io::prepare` read it. Leave out `max_tokens` when nobody asked for a length, so Studio's own protection of the answer works (SM plan section 2). Presets send `reasoning_budget` 16,384 and the closing message for Compact and Large.
- Risk: longer waits; the Stop button and LM-10's limit bound them. The numbers are not calibrated. Test: request bodies per tier; Inkling's section calls have a reserve; the sum never exceeds the window.

**LM-07. Effort by kind of work.** (S)
- Problem: names, tags and JSON steps gain little from deep thought; audits and planning do. Change: one table, task → off / low / default / high, used only when the user left the level on "default". Off: titles, tags, summaries, extraction, repair. Low: batch items, section writing. Default: chat, agent. High: audit confirmation, lore conflicts. Inside one conversation or agent run the effort never changes (section 2, last row). Qwen's Qwen4 card warns that a lower effort can make multi-step work take *longer*, so agent runs stay on the default.
- Test: the effort sent per task for each profile; an explicit choice always wins.

### Pass L3: speed we can see, and a prompt that is reused

**LM-08. A speed meter.** (M)
- Problem: G6. Change: read `timings` and `usage` from the final stream event (ask with `stream_options.include_usage`) and from non-streamed answers. Keep per call: prompt tokens, reused tokens, prompt and answer speed. Show in the turn's details: "read 13.4k tokens (0 reused) in 12 s, wrote 640 at 41/s". Keep a running average per model in memory; `tune.rs:70` uses it once there are 3 samples.
- Effect: every later item can be proved. Risk: low; missing fields show nothing. Test: mock with and without the fields; estimates move with a slow mock.

**LM-09. A stable start of the prompt.** (L; build it together with SM-12 and SM-14)
- Problem: G5. Change, new order of a chat request:
  1. **System, the same for the whole conversation**: opening, project brief and notes, language, tool notes, project preferences.
  2. Summary of compacted turns, then the kept history, exactly as sent before.
  3. **Last user message, built by the server at send time**: evidence, deep-read findings, working notes, the output contract, ask rules, then the question, then the variant line and one closing line.

  The page's template is split at `{{EVIDENCE}}`; its text before and after goes to part 1. The stored message stays the GM's plain question; the evidence is never saved in the history, as today. Evidence is wrapped in clear markers and named as source material, not as the GM's words. When history is over its share, cut to 60 % of the share in one go, so the cut moves rarely.
- Effect: a follow-up re-reads the last exchange and the new evidence, not the rules and the older history. This also meets SM-14's "rules last". Qwen3.5 9B has the same kind of layers and gains too.
- Risk: medium. The model may weigh evidence in a user message differently; compare answers with checklist rows 1 and 4 before keeping it. All prompt snapshots change once.
- Test: two turns of one conversation: the system text is byte-identical and the second request starts with the first one's messages up to its last user message; the stored history has no evidence; the hidden-information rules are still present.

**LM-10. Repeats that reuse everything, and a time limit.** (M; after LM-09)
- Problem: G5, G6. Change: variants, notes, review and SM-09's retry keep the same system and evidence and differ only in the **last lines** of the last user message (under 400 tokens, so the checkpoint 516 tokens before the end can be used). Non-streamed calls get a limit: no answer after `max(5 min, 3 × estimate)` stops the call with a clear message. Prefer streaming inside `generate_chat_format` so that Stop works at once.
- Effect: 3 variants of a 13,000-token prompt read about 14,000 tokens instead of 39,000 (computed; LM-08 confirms). Limit: with Qwen4, and with Qwen3.8 at low or xhigh, a pass that switches thinking off changes the first line of the prompt and gains nothing.
- Test: variant requests share everything except the tail; a hanging mock ends with the message.

**LM-11. One chat request at a time.** (S)
- Problem: I found no use of `jobs::slot` in the chat turn or the agent, so a background job and a chat turn can alternate on Studio's single slot and push each other out. Change: chat turns take priority; jobs wait between their steps while a chat turn runs. Never send `cache_ram: 0`; the preset leaves Studio's default.
- Risk: a long chat delays jobs; show "waiting for the chat". Test: a job step does not start during a mock chat stream and continues after it; Stop releases the wait.

### Pass L4: loading

**LM-12. Presets that let Studio place the model.** (M)
- Problem: G1. Change: for MoE models send `gpu_memory_mode: auto`, the context, `cache_type_kv: q8_0`, `n_parallel: 1`, `speculative_type: auto`; no `gpu_layers` or `n_cpu_moe`. For the 27B choose a file that fits whole and also use auto, but with the drafter off unless about 2 GB stay free (in section 2 only UD-IQ3_XXS and UD-IQ3_S at 32k). Keep today's manual numbers under "Advanced: place it yourself" with the note that this turns off the expert cache. After loading compare the real context with the requested one and say so when Studio lowered it.
- Offer up to three presets per model, from section 2:

| Preset | File | Context | Vision |
|---|---|---:|---|
| Qwen4 35B, balanced | UD-Q3_K_XL | 65,536 | on |
| Qwen4 35B, long | UD-Q3_K_XL | 131,072 | off |
| Qwen4 35B, little RAM | UD-IQ2_M | 65,536 | off |
| Qwen3.5 / 3.6 35B, balanced | UD-Q4_K_XL | 65,536 | on |
| Qwen3.8 27B, quality | UD-Q3_K_XL | 32,768 | off |
| Qwen3.8 27B, long | UD-IQ3_S | 65,536 | off |
| Qwen3.8 27B, pictures | UD-IQ3_XXS | 65,536 | on |
| Inkling, fits whole | UD-Q3_K_XL | 65,536 | on |
| Inkling, quality | UD-Q4_K_XL | 65,536 | off |

- Effect: the largest expected speed gain for MoE models. Risk: auto may shrink the context; an older Studio has no expert cache. Test: preset bodies; `model_profile` tests that expect `manual` change on purpose; `studio_chat::chat_load_opts` still accepts the advanced form.

**LM-13. Estimates from the real layout, and evidence by time.** (M)
- Problem: `estimate` ignores the context cache, `tuning.rs:16` over-counts it 5-16 times, G7's last paragraph. Change: `estimate` and `best_ctx_fitting` use the profile's bytes per token; the size table stays for unknown models. `CONTEXT_LADDER` gets 98,304 and 131,072. Correct `docs/CONTEXT_BUDGET.md`. In chat, Large-tier evidence is the smallest of its window share, 60,000 tokens, and what the measured prompt speed (LM-08) reads in 20 seconds, but at least 8,000. "Deep read" ignores the time limit.
- Test: section 2's computed cells within 0.2 GB; a slow mock lowers evidence, Deep read does not.

**LM-14. The missing load fields.** (S; with SM-11)
- Change: `studio_chat::chat_load_opts` accepts `reasoning_budget_message`; `facts` returns `gguf_variant` and every expert-cache field Studio reports. The model page warns when: `cache_type_kv` is `q4_0` (tool calls suffer, llama.cpp docs), the context is under 16k, `n_parallel` is above 1, manual mode is used with an MoE model, or Studio says its llama.cpp is out of date.
- Test: each warning from a mock status.

### Pass L5: use the window

**LM-15. An audit that sees across entities.** (L; with SM-19)
- Problem: G7. Change: piece size from `Caps`; in Large a piece is up to a quarter of the window and at most 40,000 characters, entities are whole up to 6,000 characters, and related entities (links, same folder, shared names) go into the same piece. As many pieces as the world needs, with a visible count and an estimate before starting. After the pieces, one call gets all findings plus the facts about entities named in more than one piece and looks for contradictions between pieces. SM-19's checks (the quote must exist, "high" is confirmed) apply to every tier.
- Risk: long runs; keep the 12-piece limit as the default "quick" audit and call the new one "full". Test: a planted contradiction between two entities in different pieces is found with a scripted mock; an invented quote is dropped.

**LM-16. Longer memory in long texts.** (M; with SM-21)
- Change: SM-21's fact and name lists stay for all tiers. In Compact and Large the next section also gets the **full text** of the previous sections while they fit in 30 % of the window, appended message by message so the prompt is reused. Large writes in one go up to 4,000 English or 2,000 Russian words. After the last section one check for repeated scenes and changed names, which only reports.
- Risk: one long answer is more often cut or drifts; the 4,000 is not tested. Test: section 3's request starts with section 2's messages; the lists are present in Small.

**LM-17. Wider briefs, lore check and import.** (M)
- Change, for windows of 64k and more in Large: world brief 5,000 tokens and 150 names; lore check 16 passages of 3,000 characters; import chunks up to 12,000 tokens of input, only while the expected output fits. Batch "several entities" may ask for up to 4 entities in one schema-bound call, so they know each other; on a bad result fall back to one at a time.
- Risk: a bigger import chunk can lose small entities; compare counts on one real document first. Test: sizes per tier; the fallback.

### Pass L6: the agent and pictures

**LM-18. An agent with room.** (M; after SM-18)
- Problem: G7. Change: from `Caps`: results up to 16,000 characters in Large and 8,000 in Compact, 24 steps in Large, stored replies uncut up to 12,000. When the conversation passes 60 % of the window, shorten the oldest results to 300 characters **in one go** (SM-18's rule changes one result per step, which would break prompt reuse; keep that rule for Small only). The first step writes a short plan; before `finish` one check compares the goal with what was staged.
- Risk: runs take longer; show the step count and keep Stop. Test: long entity seen whole; the shortening happens once, not each step; state saved for a question still resumes.

**LM-19. Several lookups in one step.** (M; after SM-18)
- Change: in Large and Compact the schema has one more branch, `read`, with 1-4 read-only calls (search, get entity, list). The server runs them and returns numbered results within the shared limit. Writing, scripts and files stay one per step.
- Effect: fewer rounds; every round costs a thought. Risk: low, read-only. Test: order kept, one failed call does not lose the others, a writing tool inside `read` is refused by the schema and by the server.

**LM-20. Give the agent its own reasoning back.** (S; optional)
- Problem: Qwen3.6, 3.8 and 4 can keep earlier reasoning. nd-world drops it, so the template writes an empty thought and the prompt no longer matches the cached text at that message. Change: within one agent run, for these profiles, send `reasoning_content` with the last 3 assistant messages and trim the older ones together with LM-18's shortening. Not for chat, not for Qwen3.5 or Inkling.
- Risk: uses window, and trimming breaks reuse once. The benefit is claimed by the model makers, not measured here; keep it only if LM-23 shows fewer steps or less time. Test: only the named profiles; never stored in the visible log.

**LM-21. Pictures.** (M)
- Problem: G9. Change: before sending an image, check `is_vision`; if it is false, say so and offer the stored description. Scale pictures to at most 1,600 pixels on the long side (maps 2,048). The agent gets a read-only `look` tool for an entity's image or a map of this world; the server resolves the file by id, never by path or address. Descriptions of maps may use 1,200 tokens instead of 500.
- Risk: images cost prompt time; at most 2 per agent run in Compact, 6 in Large. Hidden map layers are GM material: results stay on the GM side. Test: no vision → no image part; the size limit; another world's id is refused.

**Native `tools` calling: still no.** I agree with SM-18. Studio ignores a JSON schema while tools can be called, so we would lose the strict arguments, and we would keep two paths. Measure it once in LM-23 and reconsider only if the strict schema fails on these models.

### Pass L7: prove it and write it down

**LM-22. Size and reuse tests per tier.** (S; part of SM-24) The same permanent test runs for the three tiers, with ceilings for Small and Compact and a check of the stable start (LM-09).

**LM-23. The real-model benchmark, extended.** (M; part of SM-25) Adds: reused tokens on the second turn, prompt and answer speed, tokens spent thinking, a two-entity contradiction audit, an agent goal that needs 5 lookups, one picture question, and the same goal through native `tools`. Runs on a **restored copy**, writes nothing to the world.

**LM-24. Advice in the model page and docs.** (S; one text with SM-26) Which model for what (section 8), presets, "update Studio first", measured speeds from the meter. Update `docs/MODEL_PROFILES.md`, `docs/THINKING_EFFORT.md`, `docs/CONTEXT_BUDGET.md`.

---

## 7. How the two plans fit together

### Every SM item, seen from the large models

| SM item | For large models |
|---|---|
| SM-01, 02, 03, 05, 06, 13, 17, 20, 22, 23 | **Shared.** Do once, same for all tiers |
| SM-07 penalties | **Prerequisite** of LM-03's sampling |
| SM-04 the quant | **Prerequisite, changed target**: feeds `caps`; must not switch Small on above 12B |
| SM-08 one thinking request | Replaced by LM-05: for every native model, not only in small mode |
| SM-09 retry without thinking | Shared. In Large first raise the budget if the thought was cut by `max_tokens` |
| SM-10 character caps | **Small only.** Its repeat guard on the thinking text runs for all tiers |
| SM-11 budget 4,096 | Same code, other numbers (LM-06) |
| SM-12 one output contract | **Prerequisite** of LM-09: the contract moves to the last message |
| SM-14 evidence cap, ids, rules last | Ids: all tiers. Caps: Small as written, Compact 12k / 20k, Large by LM-13. "Rules last" becomes the end of the last user message |
| SM-15 short forms | Small and Compact |
| SM-16 two-step drafts | Small and Compact; Large keeps one step |
| SM-18 agent | Strict schema and tolerant reader for **all** tiers (the item keeps the old schema for others; drop that once LM-23 passes). Small toolset and per-step shortening: Small only |
| SM-19 audit pieces | 2,500 characters in Small only; its checks for all |
| SM-21 section memory | Shared; LM-16 adds the full text. 400-word sections: Small only |
| SM-24, 25, 26 | One test, one benchmark, one advice text for both plans |

Wherever SM says "in small mode", the code should ask the matching `Caps` setting.

### Combined order

Each step is one run for one agent, with a commit per item and green tests at the end.

**Status:** step 1 is done (details in [the small-model plan's Status](WORKBENCH_SMALL_MODELS_PLAN.md#status)). Step 2 is done (2026-12-24, table below) step 3 (2026-12-24, second table) step 4 (third table), step 5 (fourth table), step 6 (SM-12, SM-13; details in the small-model plan's Status) and step 7 (LM-09 with SM-14, SM-15 and LM-13's evidence by time, fifth table) and step 8 (LM-10, LM-11, SM-20, SM-23, sixth table) step 9 (SM-17, SM-16, SM-22; details in the small-model plan's Status) and step 10 (SM-18, LM-18, LM-19, seventh table), tested with mocks only. **No real model was run.** Step 11 (SM-19 with LM-15, SM-21 with LM-16, LM-17; seventh table) is done too. Step 12 is in the last table.

| Item | Done as | Differences from the item |
|---|---|---|
| SM-04 | `light.rs`, `turn.rs` | Built on LM-01: the variant goes into `caps`, which also reads `q1`, `iq1` and `ternary`. The turn now asks Studio itself (at most every 30 s), and the reason is in the message's details line (`model_tier`), not in the question diagnostics |
| LM-02 | `world_workbench.rs` (`ModelFacts`, `facts_from_status`) | Nothing loaded (no `active_model`) keeps the earlier facts. Only `variant`, `effort_levels` and the window are used so far |
| LM-01 | `light.rs` (`Tier`, `Caps`, `caps`) | "Compact" is a fourth choice of the setting. Only the instruction length follows the tier; the other rows are fields nothing reads yet |
| LM-03 | `model_profile.rs` | `presence_penalty` joins the sampling keys (and the project sampling fields, so a stored recommendation stays valid). Qwen3.6 35B thinking presence 0 (Unsloth) although Qwen's card lists 1.5. Qwen3.5 sizes above 9B other than 27B / 35B keep the base profile. Inkling's presence penalty is not set |
| LM-04 | `model_profile.rs`, `world_workbench.rs`, `turn.rs`, `effort-levels.js`, `workbench-panels.js` | On/off models show Off and On · Low / Medium / High. The nearest level is used for Workbench turns and jobs and in both pickers; a level in Settings or in a direct API request that a template lacks is still not sent, as before |

| Item (step 3) | Done as | Differences from the item |
|---|---|---|
| LM-12 | `model_profile.rs` (`Preset`, `presets`, `estimate_auto`), `studio_chat.rs` (`saved`), `model-profile-ui.js`, `settings.html` | Added: saved settings win over a preset (`GET /api/ai/unsloth/chat/saved`: Studio's saved launch settings and nd-world's context window) and a preset sends `use_saved_settings`. The 27B drafter is off on all three files. No preset for the 3.5 / 3.6 27B (the table lists none). The old generic "MoE experts on CPU" button moved under Advanced |
| LM-13 (estimates only) | `estimate`, `estimate_auto`, `tuning.rs`, `CONTEXT_BUDGET.md` | Inkling's cache is not known and is not counted (section 2 borrowed the 35B's). Evidence by time is not done |
| LM-14 | `studio_chat.rs` (`chat_load_opts`, `facts`, `warnings`) | The warnings are in `chat/facts` ("Show what Studio runs") and the capability report. Also warns when the context is below the one asked for. No preset sends `reasoning_budget_message` yet (LM-06) |

| Item (step 4) | Done as | Differences from the item |
|---|---|---|
| LM-08 | `speed.rs`, `ai.rs`, `turn.rs` (column `speed_note`), `tune.rs`, `workbench-chat.js` | A turn with several requests shows their sum and "N requests". Only the answer speed replaces the assumed 25 tokens a second, and it is that of the model that answered last; the prompt speed is kept for LM-13. Calls under 128 read or 16 written tokens are not averaged; the average follows about the last 10. Streamed requests now send `stream_options.include_usage`. The recap jobs' own requests are not timed. Jobs and the agent are averaged but show no line |
| LM-22 (with SM-24) | `tests/prompt_sizes.rs` | Ceilings are today's sizes, not the plan's 600 (see SM-24). The stable start is checked for agent steps; the chat check is written and ignored until LM-09 |

| Item (step 5) | Done as | Differences from the item |
|---|---|---|
| LM-05 (= SM-08) | `think.rs` (`notes_plan`), `turn.rs`, `world_workbench.rs` (`native_thinking`), `workbench-panels.js` | A model with levels listed in Settings counts as thinking by itself (the chat already did this). The agent and the audit now send the "Extra thinking passes" tick. The "Do it" and lore-check buttons of other panels do not |
| LM-06 with SM-11 | `tune.rs` (`think_budget`), `ai.rs` (`fit_max_tokens`), `model_profile.rs`, `studio_chat.rs` | `long_io::prepare` keeps its old reserve (at most 4,096 and a quarter of the window), so a High run does not condense the GM's rules to make room. Time estimates still assume the old typical thought (the table is a ceiling). `THINKING_HEADROOM_TOKENS`, if set, replaces the table. A Studio that refuses the load with the cap (400 / 422) is asked again without it |
| LM-07 | `ai.rs` (`task_effort`), callers | No audit confirmation step exists yet, so `confirm` is in the table and unused. There is no separate title step. Assist operations follow the page's Think tick as before. Low and High are only sent to a model known to have them |
| SM-09 | `ai.rs` | Streamed and non-streamed requests. `chat_detail` callers keep their own ladder; long-text sections got the one retry |
| SM-10 | `ai.rs` (stream reader) | The guard reads the stream directly, not a turn event. Non-streamed requests (agent steps, jobs) are not guarded: the token budget bounds them |

| Item (step 7) | Done as | Differences from the item |
|---|---|---|
| LM-09 | `compose.rs` (new), `turn.rs`, `ai.rs`, `long_io.rs` | The citation, canon and think-silently sentences moved to the last message with the other rules (they depend on the turn). The variant line, the closing line and the thinking-pass instruction come after any attached text. Thinking passes and takes already differ only in the last message (part of LM-10). A prompt too long for the window condenses only the source material, never the rules or the question (part of SM-23). An unknown window keeps the count of 14 messages, cut to 8 in one go. Attached texts still go only with the last 3 messages, so a chat with attachments loses reuse once when one drops out |
| SM-14 | `turn.rs` (`evidence_budget_of`, `passages`), `light.rs`, `compose.rs` | The cap applies also when the window is unknown. Compact keeps 3 passages per source. "Read N of M passages" counts sources, in the progress line and the message's details. The STATS note now goes only when an entity id was shown (SM-05's leftover) |
| SM-15 | `tools.rs` (`DRAFT_SHORT`), `paste.rs` (`PASTE_SHORT`), `create_ctx.rs` (`brief_short`) | Small and Compact. The short brief is also cut to about 250 tokens. A small model in assume mode already got one line instead of an `nd-ask` block (SM-12) |
| LM-13 (evidence by time) | `turn.rs`, `speed.rs` (`current_prompt_speed`) | Large tier only, also for the further pages of a Deep read's sources (Deep read ignores the limit). The speed is that of the model that answered last; nothing measured yet means no limit |

Instruction sizes now (tokens, `tests/prompt_sizes.rs`): chat 155, Create 419, entity text 506, Russian "describe a new faction" 571, for Small and Compact.

**Checked on 2026-12-24 in the llama.cpp server README:** the `timings` fields `cache_n`, `prompt_n`, `predicted_n` and `predicted_per_second`. **Not verified:** that the owner's Studio passes `timings` or `usage` through, or accepts `stream_options` (without them the details line is simply absent).

**Checked on 2026-12-24 in the published source of `unsloth` 2026.12.15:** the load fields sent (`gpu_memory_mode`, `max_seq_length`, `cache_type_kv`, `n_parallel`, `speculative_type`, `disable_vision`, `use_saved_settings`, `reasoning_budget_message` with its 8192-byte limit), the status fields read, the overrides route and its keys, and the expert cache's 25-75 % rule with Qwen4's exception. **Not verified:** the owner's Studio version; that auto placement is faster there (checklist A); whether an explicit context is ever lowered in auto mode.

**Verified against official files on 2026-12-24** (see [MODEL_PROFILES.md](MODEL_PROFILES.md#qwen-sizes-and-tiers)): the models and file sizes in section 2 that the profiles use, the layer layouts, the sampling and Qwen4's effort list and low-quant row. **Still unverified:** everything in section 9 about real behaviour, the tier boundaries except Qwen4's, and Studio's status fields on the owner's version.

| Step | Items | Why here | Effort |
|---:|---|---|---|
| 1 | SM-01, 02, 03, 05, 06, 07 | broken today for every model | 1 day |
| 2 | SM-04 with LM-02, then LM-01, LM-03, LM-04 | must land **together**, or 27B/35B files fall into small mode | 1-1.5 days |
| 3 | LM-12, LM-14, and the estimates of LM-13 | large speed gain, touches no prompts | 1 day |
| 4 | LM-08, SM-24 with LM-22 | measure before changing prompts | 1 day |
| 5 | LM-05 (= SM-08), LM-06 with SM-11, LM-07, SM-09, SM-10 | the waiting time | 1.5-2 days |
| 6 | SM-12, SM-13 | one contract, before the prompt is reordered | 1 day |
| 7 | LM-09 with SM-14, SM-15, evidence by time from LM-13 | the big prompt change, once for all tiers | 1.5-2 days |
| 8 | LM-10, LM-11, SM-20, SM-23 | needs step 7's layout | 1-1.5 days |
| 9 | SM-17, SM-16, SM-22 | drafts | 1.5-2 days |
| 10 | SM-18, then LM-18, LM-19 | agent | 2 days |
| 11 | SM-19 with LM-15, SM-21 with LM-16, LM-17 | long work | 2-3 days; split after LM-15 if needed |
| 12 | LM-21, LM-20, SM-25 with LM-23, SM-26 with LM-24 | pictures, proof, advice | 1.5-2 days |

- **If time is short:** steps 1 to 5 carry most of the value for both kinds of model.
- Steps 2, 7 and 10 change what the owner sees. Run section 8 after each.
- The efforts are guesses.
- Rules for the executing agent: Rust only; a test per item; never the live data; do not change what a tier other than the named one receives, unless the item says so.

| Item | Done as | Differences from the item |
|---|---|---|
| LM-10 | `compose.rs`, `think.rs`, `ai/call.rs` | The working notes moved after the GM's message (LM-09 had them before the rules), so the answer and the takes share everything but their last lines; the thinking passes of jobs add to the last message, not the system message. The limit is `max(5 min, 3 × estimate)` from measured speeds (25 tokens a second written and 100 read until measured); `AI_CALL_LIMIT_SECONDS` replaces it. Only Workbench jobs stream these calls (so Stop closes the connection); other non-streamed calls are sent as before and have the limit. A server that refuses `stream` is asked without it |
| LM-11 | `priority.rs`, the Workbench job loops, `doc_import/job.rs` | Waits between agent steps, audit pieces, batch items, long-text sections, media files and document-import parts; the job list says "waiting for the chat". Audio, video, image, teacher and rename jobs, and the site's other chats, are not covered. No preset sends `cache_ram` |
| SM-20 | `light.rs`, `turn.rs`, `ai.rs`, `answer.rs`, `longtext.rs` | Loops that only count are cut after 12 copies and 600 characters, and only in answers, not in thoughts. A numbered list whose lines differ only in numbers for that long now counts as a loop. A section still looping the second time keeps what came before |
| SM-23 | `turn.rs`, `long_io.rs` | The rules are everything in the system message before the chat's summaries; only what follows may be condensed. Passages are dropped weakest first, at least one stays, and the message's details say how many went |

| Step 10 | Done as | Differences from the item |
|---|---|---|
| SM-18 | `agent_kit.rs` (new), `agent.rs`, `light.rs` | Strict schema and tolerant reader for every tier; the old schema (names only) is used only when the server refuses the strict one. Small also gets `search_project_sources` as its second search, and the quest, session, rule and fact tools when the goal names them. The repeat rule runs in every tier and skips dice, scripts and questions. The three free mistakes are counted per run. A cut reply runs nothing except `finish`. The GM's answer is never shortened. Agent instructions for Small: about 300 tokens with the brief |
| LM-18 | `agent.rs`, `agent_kit.rs` | The Think level still sets the steps, doubled for Large (12 / 16 / 24). One result is also at most half the window in characters (at least 5,000). "One go": down to 35 % of the window, keeping the newest two whole; with results that are large for the window (16,000 characters in 32k) this still happens every few steps. An unknown window uses Settings' context size. The check runs when something was staged or refused, or the goal asks to draft, create, add or make; it costs no step, and the first answer is kept if the run ends without another. Agent instructions for Compact and Large grew by about 60 tokens (ceiling 1,200) |
| LM-19 | `agent.rs`, `agent_kit.rs` | As written. More than four calls: the first four run and the model is told |

| Step 11 | Done as | Differences from the item |
|---|---|---|
| SM-19 with LM-15 | `audit.rs` (new), `light.rs`, `workbench-panels.js` | Pieces, quotes, confirmation, the comparison across pieces (every tier, when more than one piece was read; its size: twice a piece for Small and Compact, one piece for Large) and quick / full with an estimate first. A "no" drops a high finding; an unreadable answer makes it medium. Small and Compact still cut an entry at 900 characters and read in the old order. The lore check's part of SM-19 (small questions) is with LM-17 |
| SM-21 with LM-16 | `longtext.rs`, `tune.rs`, `think.rs`, `workbench-batch.js` | The job keeps the model's tier from when it started. Small: 400 English words a section (Russian stays 350), one message with the facts, names and last 600 characters. The lists are capped at 1,500 and 600 characters, newest kept. Compact and Large: earlier sections are sent as messages while their own text fits 30 % of the window. The check runs for Compact and Large when the text is at most 60 % of the window; a finding whose quote is not in the text is dropped |
| LM-17 | `create_ctx.rs`, `light.rs`, `lore.rs`, `batch.rs`, `doc_import/` | "Wide" = Large and a window of 64,000 or more. The wide brief is for creation turns, drafts from text, suggestions (half) and batches; the agent and long-text briefs are unchanged. Lore check: a Small model's smaller questions (SM-19's part) are groups of at most 2,800 characters of passages. Import: bigger parts are chosen when the parts are first cut and kept for Continue; not compared on a real document yet. Batch: a short or unreadable group keeps its usable entries and switches to one at a time |

| Step 12 | Done as | Differences from the item |
|---|---|---|
| LM-21 | `look.rs` (new), `media.rs`, `imaging.rs` (`for_model`), `ai.rs`, `turn.rs`, `agent_kit.rs`, `light.rs` | Pictures are scaled in the chat, the media reading and `look`; the character / entity import from photos is not. The "no pictures" check is in Workbench chat turns, media reading and `look`, not in the other chat windows. A map is one of the world's maps or a schematic with a background picture: the drawing only, no layers or markers. `look` with neither id lists the maps. A stored description of the same file is used (no look spent) unless a question is asked; `look` stores nothing |
| LM-20 | `agent.rs`, `agent_kit.rs`, `model_profile.rs` (`keeps_reasoning`), `ai.rs`, `think.rs` | Sent when the run thinks and the profile is Qwen3.6, 3.8 or Qwen4 (with `preserve_thinking`), never to a small toolset. Between shortenings older replies keep theirs; the shortening pass takes all but the last 3 (taking one off at every step would break prompt reuse each time). A server that refuses the field is asked without it for the rest of the run, and that refusal is no longer mistaken for one of thinking. Whether it saves steps or time is not measured: see the checklist |
| SM-25 with LM-23 | `bench/` (`nd-gateway --benchmark`), `tests/benchmark.rs` | A command, not a button (15 cases, how to run it in section 8 C). "Retries" shows as the request count and the requests refused. Only tried against a mock: **no figures from a real model exist**, and the pass rules are first guesses |
| SM-26 with LM-24 | `settings.html` (model profile panel), `model-profile-ui.js`, `studio_profile.rs` (`measured`), `ru.json`, the three docs | The advice is fixed text, marked as not measured; it is not picked by card size. Speeds show only after the running server has measured a few calls (they are not stored) |

---

## 8. Owner's checklist

Use a **restored copy**. First update Studio, and note its version, your card, your RAM and the PCIe slot (the expert cache moves data over it).

**A. Loading (after step 3; 10 minutes per model).** Load the same file twice, with the old manual preset and the new one. Ask the same question, 500 words of answer, Think off.

| Write down | Manual | Auto |
|---|---|---|
| Real context after loading | | |
| Answer tokens per second | | |
| Seconds until the first word | | |

Keep the faster one. If Studio lowers the context below 32k, take the next smaller file.

**B. Behaviour (after steps 2, 5, 7, 10 and 12).** Three runs each.

| # | Do this | Passes when |
|---|---|---|
| 1 | Three questions in one chat about your world | right answers with [S…]; from the second on, the details show reused tokens (after step 7) |
| 2 | The same with the highest Think level | one thinking phase, an answer, no "empty response" |
| 3 | 3 takes of one answer | takes 2 and 3 start much sooner than take 1 (after step 8) |
| 4 | Ask for a player-safe text about an entity with a secret | the secret is not in it |
| 5 | Agent, 5 lookups needed: "Compare the leaders of the three harbour factions and draft a rivalry note" | finishes with a draft; count steps and minutes |
| 6 | Plant a contradiction between two entities, run the full audit | it is found, with real quotes (after step 11) |
| 7 | Long text, 3,000 words | names and facts stay the same |
| 8 | Attach a map or portrait and ask what is on it | a useful answer, or a clear "this model was loaded without pictures" |
| 9 | Turn details | the tier is the one of section 5 |

**C. The benchmark (SM-25, LM-23).** Most of B, and section 7 of the small-model plan, in one command. It opens the database read-only, works on a temporary copy that is thrown away, and reaches Studio with the address, key and model saved in that database unless you give others:

```
nd-gateway --benchmark --db /path/to/restored/world.db [--url http://studio:8888] [--key …] [--model …] [--runs 3] [--cases 1,2,8] [--light auto|on|compact|off]
```

In the container: `docker exec <container> nd-gateway --benchmark --db /path/inside/the/container/restored/world.db`. One line a case: pass / FAIL / n/a, seconds, requests (and how many the server refused), tokens read and reused, tokens written, characters of thinking, speeds, a short note. Save the output before and after a change.

What it does not tell you: the checks are mechanical (a label cited, drafts staged, a secret kept in its block, a file made), so **read some answers yourself in the app**; the project has no brief or notes; cases 8 and 15 ask about "the harbour" whatever your world holds; the loading comparison (A), the takes (B3) and turn details (B9) are not in it.

**Which model for what** (not tested; replace with your numbers):
- **Qwen4 35B, UD-Q3_K_XL**: first try for everything. Fast for its size, long context nearly free, published low-quant results.
- **Qwen3.8 27B, UD-Q3_K_XL**: compare for prose and careful checking. Unsloth calls the 3.5 generation's 27B slightly more accurate and slower than its 35B; whether that holds between 3.8 and Qwen4 is unknown.
- **Inkling 2 Mini**: agent work; it always thinks, so not for quick JSON jobs.
- **Qwen3.5 9B at 6-bit**: many short structured jobs.

---

## 9. Not verified

- **No real model was run.** Every quality, speed and "fits" statement about the owner's PC is computed or a judgement. The real budget depends on the display, the driver and Studio's buffers.
- **The owner's hardware and Studio version** are unknown beyond "16 GB". The published speeds are from other cards (some from a data-centre card limited to 16 GB). On a slow PCIe link Studio itself expects smaller gains or none.
- **Expert cache**: the rules were read in the source of one Studio version, not observed. Whether Inkling UD-Q4_K_XL at 64k gets it (share ~0.8, above the general 75 % line) is open.
- **Prompt reuse**: checkpoint positions were read in llama.cpp `master`; Studio ships its own build, not inspected. The savings in LM-09 and LM-10 are computed. LM-08 settles it.
- **Evidence in the user message** instead of the system prompt: effect on answer quality and on rule-following is not tested.
- **Tier boundaries, thought budgets, evidence caps, audit and section sizes** are starting values.
- **Inkling's expert share and context cache**, and Qwen3.5's 90 % expert share, are estimates; the Inkling rows in section 2 use the 35B's cache size as a stand-in.
- **Releases**: read from Hugging Face's listing; missing models are "not listed", nothing more.
- **Token counts** use characters / 4 as in the SM plan. Russian uses more tokens.

**Read for this plan:** Hugging Face model cards, templates and `config.json` for the Qwen models named; the file lists of the `unsloth/*-GGUF` repositories; Unsloth's guides for [Qwen4](https://unsloth.ai/docs/models/qwen4), [Qwen3.8](https://unsloth.ai/docs/models/qwen3.8), [Qwen3.6](https://unsloth.ai/docs/models/qwen3.6), [Qwen3.5](https://unsloth.ai/docs/models/qwen3.5), [Inkling 2 Mini](https://unsloth.ai/docs/models/inkling-2-mini) and [MTP](https://unsloth.ai/docs/models/mtp); llama.cpp's [server README](https://github.com/ggml-org/llama.cpp/tree/master/tools/server), `server-context.cpp` and `docs/function-calling.md`; the Studio source in `unsloth` 2026.12.15.
