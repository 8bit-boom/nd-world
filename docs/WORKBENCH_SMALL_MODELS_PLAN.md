# World Workbench on small and low-quant local models: findings and plan (SM)

Written 2026-12-23 against `1a672264`. Target: Unsloth Studio on a 16 GB GPU with Qwen3.5 9B, and Inkling 2 Mini or Qwen3.8 27B at Q2 / Q3_XXS, 32-70k context.
This is a plan. No application code was changed when it was written; the status of each item is in [Status](#status).

**How to use it.** Do one pass at a time, in order. Each item has its problem, change, expected effect, risk, test and size (S = under an hour of edits, M = half a day, L = a day).
Line numbers are from `1a672264`; search for the function name if they moved. File names without a folder are in `rust/nd-gateway/src/world_workbench/`.

**Where the facts come from.** Three labels are used:
- **measured**: captured with a throwaway test (since deleted) that ran the real routes against a mock Studio. The test world had 80 entities of about 3,800 characters and a 32,768-token window. Tokens are characters / 4, not a real tokenizer.
- **source**: read in the code of `unsloth` 2026.12.15 (PyPI, contains Studio) or of llama.cpp `master` on 2026-12-23. The owner's installed versions may differ.
- **not tested**: a judgement. **No real model was run for this document**, so every "expected effect" is a prediction for the checklist in section 7 to confirm.

## Status

Steps 1 and 2 of the combined order (section 7 of the large-model plan) are done: SM-01, 02, 03, 05, 06 and 07, then SM-04 (with LM-01 to LM-04; details in that plan), and SM-24 (step 4, with LM-22), tested with mocks only. Step 5 (SM-08 as LM-05, SM-09, SM-10, SM-11) is done too; details in the large-model plan's section 7. Step 6 (SM-12, SM-13) is done too, and step 7 (LM-09 with SM-14 and SM-15; details in the large-model plan's section 7). Step 8 (SM-20, SM-23, with LM-10 and LM-11) is done too, step 9 (SM-17, SM-16, SM-22) and step 10 (SM-18 with LM-18 and LM-19; details in the large-model plan's section 7). Step 11 (SM-19 with LM-15, SM-21 with LM-16, and LM-17) is done. Step 12's SM-25 is done as `nd-gateway --benchmark` (with LM-23; section 8 C of the large-model plan); section 7 itself has not been run, that is the owner's. **No real model was run.** SM-26 is done (with LM-24), as advice marked not measured.

| Item | Done as | Differences from the item |
|---|---|---|
| SM-01 | `ai_stats/prompt.rs`, `answer.rs`, `run.rs`, test helper `src/schema_check.rs` | A run that may still ask (one build, under 2 rounds) now passes the question schema, as its own `anyOf` branch, so try 1 can ask; before, only the plain try could. The one-line shape of try 2 is made from the schema, for every JSON job |
| SM-02 | `agent.rs` | The agent's instructions also show `reasoning` first |
| SM-03 | `gen.rs`, `batch.rs` | The last (`key: value` lines) try still reads no `secrets` or `fields` |
| SM-05 | `light.rs`, `tools.rs`, `turn.rs` | The STATS note is dropped when no entity id is known (done with SM-14) |
| SM-06 | `light.rs` (`stop_loop`) | A cut `nd-script` block is closed like the others, so it runs (in the sandbox) |
| SM-07 | `ai.rs`, `model_profile.rs`, Settings page | JSON steps are also sent no frequency penalty. An effort is still sent to a switch-only model that has levels listed in Settings or reported by Studio |
| SM-04 | `light.rs`, `turn.rs`, `world_workbench.rs` | Landed with the tiers of LM-01, so a low-quant 27B or 35B is **Compact**, not Small. The reason shows in the message's details line |
| SM-24 | `tests/prompt_sizes.rs` | Prints section 3's table (`-- --nocapture`). **The 600 goals are not met yet**, so the ceilings are today's sizes: chat instructions 249 (ceiling 350, as planned), Create 789 (850), entity text 856 (900), Russian "describe a new faction" 1,801 (1,900), agent step 1,104 (1,150). Lower them with SM-12 to SM-14 and SM-18. After SM-12 and SM-13: Create 637 (ceiling 680), entity text 668 (710), Russian "describe a new faction" 1,124 (1,180) |
| SM-12 | `turn.rs` (`Output`, `choose_output`), `paste.rs`, `create_ctx.rs` | Both page switches on: a draft. "Make" is new / create / make and новый, создай, сделай (not придумай). Confirm has no draft rules, only the brief. A turn that is a draft only because the project asks before creating keeps "do not invent canon". Small and Compact in assume mode get the one-line "decide and state your assumption" instead of the block, so they have no "assumed" card |
| SM-13 | `turn.rs` (`page_text`), `tune.rs`, `paste.rs`, `ask.rs`, `workbench-chat.js` | The server takes the page's sentences out, so a cached page is covered. Added: the citation request goes for entity text and drafts; the paste rules mention asking and takes only when the turn has them; the length line mentions a layout only when there is one; full-size assume mode now shows the `nd-ask` JSON. Ids and the `nd-draft` example stay with SM-14 and SM-15 |
| SM-14 | `compose.rs`, `turn.rs` | Caps 4k / 6k (Small, 2 passages per source) and 12k / 20k (Compact, 3 per source); ids printed; rules last; one closing line. See the large-model plan |
| SM-15 | `tools.rs`, `paste.rs`, `create_ctx.rs` | `DRAFT_SHORT`, `PASTE_SHORT`, a short brief. Sizes are within the 600 goal: Create 419, entity text 506, Russian "describe a new faction" 571. Also used by Compact |
| SM-16 | `prose.rs`, `turn.rs`, `tools.rs` (`DRAFT_PROSE`), `tune.rs` | Small and Compact. Secrets are kept also when the extraction fails (in the GM-only part). Takes, rewrites, several entries per answer and `Update: <id>` are read too. A draft made only because the project asks before creating stays one-step |
| SM-17 | `blocks.rs`, `turn.rs`, `tools.rs`, `ai.rs` (a `cut` event for server-side readers) | All tiers. Besides `nd-file`, a cut answer also leaves `nd-script` and `nd-stats` open. An `nd-text` that was cut or stops mid-sentence stays open too (the page's Continue writing depends on it). At most two repair requests per answer; a repair that adds a name, id or number is refused. An open `nd-ask` stays with the question repair |
| SM-22 | `longtext.rs`, `gen.rs` | A name or title is also dropped when longer than 8 words |
| SM-20 | `light.rs`, `turn.rs`, `ai.rs`, `answer.rs`, `longtext.rs` | See the large-model plan, step 8. Presence penalty applies to prose only (JSON requests keep it at 0) |
| SM-23 | `turn.rs`, `long_io.rs` | See the large-model plan, step 8 |
| SM-18 | `agent_kit.rs`, `agent.rs`, `light.rs` | With LM-18 and LM-19; see the large-model plan, step 10. The strict schema is sent for every tier |
| SM-19 | `audit.rs`, `lore.rs` | Audit: 2,500-character pieces, quotes checked, a second call for every `high` finding (in every tier). Lore check: a Small model is asked about at most 2,800 characters of passages at a time; it has no second call |
| SM-21 | `longtext.rs`, `tune.rs` | Details with LM-16 in the large-model plan. Russian sections stay 350 words |

**Release note (SM-07):** a presence or frequency penalty saved in Settings long ago now reaches the model.

---

## 1. The short version

1. **Three structured calls are broken whatever the model, and small models are hurt most.**
   - Every AI stats run sends a schema that llama.cpp rejects, so stats never get constrained output (F1).
   - "Several entities" and "drafts from text" can never return `secrets` or template `fields`: the schema forbids them and the reader drops them (F2).
   - The agent and the deep audit are forced to give their conclusion *before* their reasoning (F3).
2. **Small-model mode does not switch on by itself for the 27B models it was made for.** Studio reports the quant in a separate field that nd-world does not read (B1).
3. **Small-model mode shortens only two texts.** A plain chat turn drops from about 1,340 to 250 tokens of instructions, but a ✨ Create turn still carries about 1,100 and a "describe…" turn about 1,660 with two competing output formats (F4, F5).
4. **Thinking is unbounded and stacked.** "High" without native effort sends three thinking requests of about 13,400 prompt tokens each for one question (F6). A model that only thinks ends in an error with no retry (F7).
5. **Studio already supports what is needed**: JSON schema, tool calls, a presence penalty, and a reasoning budget set when the model loads (section 2).

---

## 2. What Studio and llama.cpp accept

| Question | Answer | Basis |
|---|---|---|
| `response_format: json_schema` on `/v1/chat/completions` | Yes. Studio forwards it to llama-server, which turns it into a grammar | source: Studio `routes/inference.py`, `_build_passthrough_payload`; llama.cpp server README |
| Raw `grammar` (GBNF) or `json_schema` at the top level | Yes, one of them, not beside a constraining `response_format` or callable tools. A raw grammar applies from the first token, so it can swallow the thinking block. Prefer `response_format` | source: `_raw_grammar_fields`, `_reject_unhonorable_raw_grammar` |
| Does the model see the schema? | **No.** "The JSON schema is only used to constrain the model output and is not injected into the prompt." The prompt must describe the shape | llama.cpp `grammars/README.md` |
| Order of keys | **Required keys first, in schema order; then optional keys, in schema order** | source `common/json-schema-to-grammar.cpp`, `_build_object_rule`; confirmed by compiling the converter and giving it our schemas |
| Keys not in the schema | Forbidden when `properties` is given and `additionalProperties` is not. A bare `{"type":"object"}` accepts anything | same, `common/json-schema.cpp` |
| `oneOf` with `const` | Works (compiled and tried for the agent, SM-18) | same |
| Schema together with thinking | On llama.cpp `master` the generated grammar allows the reasoning block first, then the JSON, for the general parser and for Inkling | source `chat-auto-parser-generator.cpp`, `parsers/inkling.cpp`; not run with a model |
| Tool calling | Yes: `tools` + `tool_choice`. A schema is ignored while tools can be called. The llama.cpp docs warn that extreme KV quantisation (such as `q4_0`) can badly degrade tool calls | source; llama.cpp `docs/function-calling.md` |
| `presence_penalty`, `frequency_penalty` | Accepted and forwarded, -2 to 2 | source: `ChatCompletionRequest` |
| Sampling we leave out | Studio fills it from its per-family table. For Qwen3.5 and Qwen3.8 that includes **presence penalty 1.5**, also for our JSON calls | source: `resolve_effective_sampling`, `inference_defaults.json` |
| DRY, `typical_p`, `repeat_last_n` | llama-server has them, but Studio's chat route has no such fields and builds its payload from known ones, so they do not arrive. Usable only as load-time extra arguments | source |
| Reasoning budget per request | **Not on `/v1/chat/completions`** (Studio ignores `budget_tokens` there). It exists on `/v1/messages`, and as `reasoning_budget` + `reasoning_budget_message` when loading | source: `ThinkingConfig`, `AnthropicThinkingConfig`, load request |
| Automatic protection of the answer | This Studio version closes the thought in time to leave at least a quarter of the free window, **but only when `max_tokens` is absent or not smaller than the free room**. A small `max_tokens` switches it off | source: `cut_thought.py`, `window_budget` |
| Quant of the loaded model | `/api/inference/status` → `gguf_variant` (e.g. `UD-IQ3_XXS`), apart from `active_model` | source: `InferenceStatusResponse` |

**Models**
- **Qwen3.5 9B.** Thinking 1.0 / 0.95 / top_k 20 / min_p 0; non-thinking 0.7 / 0.8 / 20 / 0; presence penalty 1.5 for general tasks, 0 for precise coding; no repeat penalty. Unsloth: reasoning is off by default for 0.8B-9B. The 9B needs about 6.5 GB at 4-bit, 9 GB at 6-bit, 13 GB at 8-bit, so on 16 GB **a 6-bit file is a better choice than any low quant**. ([Unsloth](https://unsloth.ai/docs/models/qwen3.5), [model card](https://huggingface.co/Qwen/Qwen3.5-9B); the card's own two tables disagree on non-thinking "reasoning" settings, and it warns that a high presence penalty can mix languages, which matters for Russian.)
- **Qwen3.8 27B.** Thinking 1.0 / 0.95 / 20 with presence 0; non-thinking 0.7 / 0.8 / 20 with presence 1.5. 2-bit needs 9-11 GB, 3-bit 12-14 GB. ([Unsloth](https://unsloth.ai/docs/models/qwen3.8))
- **Inkling 2 Mini.** 1.0 / 1.0 / top_k 0 / min_p 0. 2-bit 10-11 GB, 3-bit 13-15 GB. ([Unsloth](https://unsloth.ai/docs/models/inkling-2-mini)) `docs/MODEL_PROFILES.md` already records that its lowest effort still reasons and can loop.
- **Research on format and small models.** Papers from 2026 report that hard format constraints can lower answer quality in small models, and that writing freely first and formatting second recovers it ([Constraint Tax](https://arxiv.org/pdf/2605.26128), [draft-conditioned decoding](https://arxiv.org/html/2603.03305v1)). Only search summaries were read, and the reported gains are on 1-3B models and maths, so treat this as support for SM-16, not proof.

---

## 3. Measured prompt sizes

Tokens = characters / 4. "Instructions" are the rules after the evidence. The opening text of the page's template adds about 150.

| Path | Requests | System | Evidence | Instructions | Notes |
|---|---:|---:|---:|---:|---|
| Chat, Think off, full | 1 | 6,510 | ~5,000 | ~1,340 | |
| Chat, Think off, small mode | 1 | 5,418 | ~5,000 | ~250 | the last commit's gain |
| Chat, Medium, native effort | 1 | 12,088 | ~11,700 | ~250 | |
| Chat, Medium, extra passes | 2 | 12,194 + 12,129 | ~11,700 | ~250 | both think |
| Chat, High, no native effort | 3 | 13,466 / 13,466 / 13,401 | ~13,000 | ~250 | **three thinking requests** |
| Same with Deep read | 4 | 8,286 + the three above | | | one more page than High |
| 3 takes, small mode | 3 | ~5,200 each | ~5,000 | ~25 | |
| ✨ Create, full | 1 | 5,291 | ~3,200 | ~1,940 | |
| ✨ Create, small mode | 1 | 4,514 | ~3,250 | **~1,120** | barely shortened |
| Paste-ready, small mode | 1 | 5,853 | ~4,850 | **~860** | |
| «Опиши новую фракцию в гавани», small mode | 1 | 1,796 | 0 | **~1,660** | paste-ready **and** draft rules together |
| Agent step | 1 | 1,074 | - | 1,074 | full tool manual at every step |
| Agent step, Medium | 2 | 1,180 + 1,115 | - | | |
| Batch item | 1 | 207 | - | user message ~700 | well sized |
| Long text: outline / section | 1 each | 62 / 199 | - | user ~630 / ~850 | `max_tokens` 998 for a 600-word section |
| Drafts from text | 1 | 240 | - | user ~790 | |
| Name / summary suggestion | 1-2 | 41 | - | user ~630-680 | |
| Stats | 1 | 271 | - | user ~2,210 | schema rejected in practice (F1) |
| Deep audit | 12 | 160 | - | user ~1,160 | |

Not measured, only read in the code: compaction (`compact.rs`), the question repair request (`turn.rs:1106`), document import (`doc_import/prompt.rs`), the lore check (`lore.rs`, 8 passages of up to 1,400 characters), media reading (`media.rs`).

The **job** prompts are already small. The weak spots are chat turns with a creation or paste format, stacked thinking, and the agent.

---

## 4. Findings

### Structured calls

**F1. Every stats run's schema is rejected.** `ai_stats/run.rs:279` calls `prompt::schema(&target, None)`, and `ai_stats/prompt.rs:51` then writes `"ask": null` into `properties`. Given the captured schema, llama.cpp's converter answers `JSON schema error at #/properties/ask: schema must be an object`. `ask_build` (`ai_stats/answer.rs`) then moves to try 2, plain JSON without a schema. So each stats run wastes a request, never uses constrained decoding, and try 2 tells the model to follow "the schema above", which it never sees. Without the `ask` key the converter accepts the schema. The mock in our tests accepts anything, which is why tests pass. Also: only `label` is required, so `{"label":"x"}` is a valid answer.

**F2. Batch and from-text lose secrets and template fields.** The batch prompt asks for `secrets` (`batch.rs:29`) and the brief lists TEMPLATE FIELDS. But:
- `gen.rs:32` uses the document importer's schema (`doc_import/prompt.rs:33`), which has neither key, so the grammar forbids them;
- `entity_object` (`doc_import/proposal.rs:198`) drops both even when a plain-JSON try returns them;
- `batch.rs:178` then looks for keys that cannot be there.

"Six harbour NPCs, each with a secret" therefore puts the secret in the public body or nowhere. The same schema also offers `page`, `quote` and `confidence`, which mean nothing here.

**F3. Reasoning comes after the decision.** `agent.rs:160` says `reasoning` comes first so a non-thinking model can work before choosing. The schema (`agent.rs:169`) requires only `action`, and required keys are written first. The converted grammar is `action, (reasoning | args | note)`. The deep audit has the same fault (`agent.rs:641`: `findings` required, `reasoning` optional). `args` is also a free object, so nothing enforces a tool's parameters.

### Prompts

**F4. Two output formats in one prompt.** When the page does not send the flags, `begin` (`turn.rs:1561-1570`) decides them separately: `paste::wants_entity_text` and `create_ctx::is_creation_request` can both say yes. «Опиши новую фракцию в гавани» produced `nd-text` blocks **and** an `nd-draft` block **and** an `nd-ask` block **and** variants (measured). `wants_entity_text` (`paste.rs:89`) also matches parts of words, such as "place" in "replace" or "event" in "prevent".

**F5. Instructions that contradict or point at nothing.**
- The page says "do not invent canon" (`static/js/workbench-chat.js`, `systemPrompt`) while the creativity text says to add details.
- Assume mode, the usual mode of a creation request, demands an `nd-ask` block but never shows its JSON (`ask.rs:156`, `ask.rs:186`).
- The creativity texts say to use "the notes block" (`tune.rs`). It exists only in paste-ready mode, yet the text is also sent with `nd-draft` and with long-text sections that are told to reply "with the section text only".
- Evidence is printed without entity ids (`turn.rs:285`), while `nd-stats` needs `entity_id` and a draft `update` needs an id. The model has to guess.
- At level Low the page asks for a written `<think>` block even from models that think natively.
- `DRAFT_TEXT` describes the object in prose with quotes and no complete example.

**F6. Evidence and passes grow with Think.** `plan` (`turn.rs:183`) gives evidence 15 / 25 / 35 / 45 % of the window. Small-model mode does not change that. Medium and High add a notes pass and a review pass, each with thinking on (`turn.rs:828`). The Qwen3.5 profile has no effort levels, so by its own description it takes this path.

### Thinking, sampling, recovery

**F7. A thinking-only answer is a dead end in chat.** `stream_chat` (`ai.rs:539`) returns "[empty response … hidden thinking…]". Nothing retries with thinking off. Reasoning text reaches the turn as `Ev::Other` (`turn.rs:512`), so it can be neither counted nor checked for loops.

**F8. Settings that do nothing.** Presence penalty, frequency penalty, Typical P and Repeat look-back are offered in Settings (`settings_system.rs:59-62`) and loaded (`ai.rs:265`), but `translate_options` (`ai.rs:287`) drops them. Measured with all set: only `temperature` and `repetition_penalty` were sent. A repeat penalty from Settings *is* applied to JSON calls, where repeated keys and quotes are correct.

**F9. Only questions are repaired.** A broken `nd-ask` gets one schema-bound repair (`turn.rs:1106`). A broken `nd-draft`, `nd-file`, `nd-stats` or `chart` gets none. `apply_directives` (`tools.rs:122`) needs the fence at the start of a line and a lone closing fence. An unclosed block stays as raw text, and the first inner code fence ends the block early.

**F10. Agent details.** Replies are read by the strict `json_in` (`agent.rs:54`) although a tolerant reader exists (`ask.rs:624`). A bad reply costs a step. In the mock run an invented tool name was corrected each time, but the correction omits `stage_many`, `make_stats` and `ask` (`agent.rs:479`). Old observations (up to 5,000 characters each, 14 steps) are never shortened.

**F11. Long prompts can lose their rules.** When a prompt is over budget, `long_io::prepare` condenses the whole system prompt with the model itself (`long_io.rs`, step 2). Format rules and evidence are in the same text, so the rules can be summarised away. Rare at 32k; likely after a long chat with a wrong window.

**F12. Long text.** Later sections see about 110 characters of each earlier section (`longtext.rs:21`), so they repeat or contradict. `write_section` reserves no thinking room (`"off"`, `longtext.rs:269`), but Inkling still reasons at its lowest level and the small `max_tokens` also switches off Studio's protection. Outline headings are not checked: the mock's junk line became section 1.

---

## 5. Bugs in the last commit (`1a672264`)

| # | Bug | Where | Status |
|---|---|---|---|
| B1 | **Automatic mode misses low-quant 27B and Inkling.** It looks for `q2_`, `iq3_xxs`… in the configured model name. Studio keeps the quant in `gguf_variant`, which nd-world never reads from the status. With model `unsloth/Qwen3.8-27B-GGUF` and a status of `UD-IQ3_XXS`, the full 1,340-token instructions were sent. Qwen3.5 9B does switch on (size in the name) | `light.rs:5`, `turn.rs:734`, `world_workbench.rs:607` | measured |
| B2 | **Examples show a literal `\n`.** `FILES`, `SCRIPT`, `CHART` and `STATS` contain `\\n`, so the model reads ```` ```nd-stats\n{"entity_id":12}\n``` ```` on one line. A model that copies it writes a block that cannot be parsed. `CHAT_TEXT` has the older form of the same fault; `ASK_SHORT` is correct | `light.rs:29-32`, `tools.rs:28` | measured |
| B3 | **Tool notes trigger on parts of words.** "What is the current state of the paragraph about the scroll in the station?" added MATHS, CHARTS and STATS: "stat" in *state/station*, "graph" in *paragraph*, "roll" in *scroll*. By the same rule "file" matches *profile* and "стат" matches *статья* | `light.rs:35` | measured |
| B4 | **Tool notes do not look at the latest request.** They get the search query: the last *two* user messages, cut to 600 characters. After a long previous message the new request can be missing, and an old "make a PDF" keeps adding notes | `turn.rs:678-683`, `736` | code |
| B5 | **The repeat guard can spoil a block.** It cuts and appends its note even inside an open fence. The block stays unclosed and is lost, and the note lands in the content | `turn.rs:598-600` | code |
| B6 | **The guard stops legitimate repetition.** A blank form of identical `Name: ____ HP: ____` lines was stopped after 600 characters. Any 400 characters of identical rows qualify. The commit's own form test repeats only 78 characters, so it never reaches the check | `light.rs:58` and its test | rule re-run in a script |
| B7 | **The guard misses common loops.** Repetition with a changing number ("1. The guard walks…", "2. The guard walks…") is not detected. Thinking, notes passes, Deep read, agent, batch and long text are not guarded | `light.rs:58`, `turn.rs:530` | script; code |
| B8 | **The Qwen3.5 profile says no `reasoning_effort` is sent; it is.** `effort_levels` is empty, so the check in `thinking_params` is skipped and `"reasoning_effort":"low"` goes out. Current Studio ignores it for an on/off template, so it is harmless there | `ai.rs:193`, `model_profile.rs:179` | measured; source |
| B9 | **The profile's presence-penalty advice is outdated.** It tells the user to set 1.5 by hand; current Studio fills it in when we send none | `model_profile.rs:187` | source |

The guard's cut point, the mode switch and `ASK_SHORT` otherwise work as intended. The size rule is right for `9b` / `12b` / `27b`; names without a number ("Mini", "E4B") are not recognised.

---

## 6. The plan

### Pass 1: repair what is broken (all S; do this first)

**SM-01. A stats schema that llama.cpp accepts.**
- Problem: F1.
- Change: in `ai_stats/prompt.rs` add `ask` only when it is `Some`. Require the part that carries the numbers: `fields` for a field template, `lines` otherwise, with `minItems: 1`. In try 2 replace "the schema above" with a one-line example of the shape.
- Effect: try 1 works, one request fewer per run. Risk: low; the ladder stays.
- Test: a shared helper `assert_schema_compiles(&Value)` that walks a schema and fails on any subschema that is not an object or boolean, used on **every** schema we send (stats, ask, entities, items, summary, conflicts, agent, audit). Plus: no `ask` key when `None`.

**SM-02. Reasoning before the decision.**
- Problem: F3.
- Change: agent `required: ["reasoning","action","args"]`; audit `required: ["reasoning","findings"]`; keep `reasoning` first in `properties`; give it `maxLength` 400 (audit 600). Correct the comment at `agent.rs:160`.
- Effect: the model works before it chooses. Risk: about 100 more tokens per step.
- Test: in both schemas `reasoning` is the first property and is required.

**SM-03. Batch and from-text get their own schema and reader.**
- Problem: F2.
- Change: add `gen::entity_schema(kinds, field_labels)` with `name, kind, summary, body, secrets, subtype, tags, aliases, relations, fields`. No `page`, `quote`, `confidence`. `fields` lists the template's labels. `body` gets `maxLength` 1,900: Studio drops bounds above 1,999, so do not rely on a larger one. Batch sets `maxItems: 1`; if the request mentions a secret (English or Russian), `secrets` is required. Let `gen.rs` use its own `normalize` that keeps `secrets` and `fields`; leave the importer's as it is.
- Effect: secrets land in the GM-only field. Risk: medium-low. Check that staging wraps `secrets` in `[gmonly]` for batch as it does for the agent.
- Test: a batch answer with `secrets` and `fields` produces a draft with both, and the secret is not in the body.

**SM-04. Know the quant.**
- Problem: B1.
- Change: `refresh_levels` also stores `gguf_variant` for the active model. `light::wanted` receives `"{model}:{variant}"`. Add `q1`, `iq1`, `ternary`. Show the reason in the turn's diagnostics ("Small model: on, UD-IQ3_XXS").
- Effect: automatic mode covers the target models. Risk: low; older Studio without the field behaves as today.
- Test: a mock status with `UD-IQ3_XXS` turns small mode on, `UD-Q4_K_XL` leaves it off, a status for another model is ignored.

**SM-05. Tool notes: real newlines, whole words, latest message.**
- Problem: B2, B3, B4.
- Change: real newlines in `light.rs` and in `CHAT_TEXT`. Match word beginnings against tokens with an exclusion list (`state`, `station`, `status`, `statue`, `статья`…). Pass `req.question` plus attachment names instead of `query`. Drop the STATS note unless an entity id is known (SM-14).
- Test: the sentence in B3 adds no note; "make a PDF handout", "roll 2d6", "посчитай шанс" each add exactly one; no prompt constant contains a backslash followed by `n`.

**SM-06. A guard that respects blocks.**
- Problem: B5, B6.
- Change: when the cut falls inside an open fence, close it on its own line before the note. Skip the guard inside `nd-file`, `nd-text` and tables until 1,500 repeated characters or 40 copies. Ignore units that are mostly `_`, `|`, `-`, `.` or spaces.
- Test: a 40-row blank form survives; a loop inside `nd-draft` ends closed with the note outside; a sentence loop in prose is still cut.

**SM-07. Send the penalties that exist.**
- Problem: F8, B9.
- Change: forward `presence_penalty` and `frequency_penalty` in `translate_options`. For structured calls send `presence_penalty: 0` and no repeat penalty. Mark Typical P and Repeat look-back in Settings as "not used by Unsloth Studio". Update the Qwen3.5 text; send no effort when a profile has a switch and no levels (B8).
- Effect: looping can be tuned from nd-world, and JSON calls no longer inherit Studio's 1.5. Whether 1.5 harms our JSON is not tested. Risk: a value someone set long ago starts working; say so in the release note.
- Test: request bodies for chat, JSON and Qwen3.5 with thinking.

### Pass 2: thinking that cannot eat the answer

**SM-08. One thinking request per answer in small mode.** (S)
- Problem: F6. Change: in small mode skip the notes and review passes; Medium and High mean native thinking once. An explicit "extra passes" tick still wins. Same in `think.rs` for agent steps.
- Effect: High drops from 3 requests to 1. Risk: a non-reasoning model loses its notes; keep one notes pass, with thinking off, when the model has no thinking at all. Test: request count per tier with small mode on and off.

**SM-09. Retry a thinking-only answer once.** (M)
- Problem: F7. Change: when a stream ends with reasoning and no text, send the same request again with thinking off (lowest effort for Inkling), add "Answer now." and show "The model only thought; asking again without thinking". One retry; also for `collect` and agent steps.
- Effect: an error becomes an answer. Risk: doubles the time of a failure. Test: a mock that sends only reasoning, then text.

**SM-10. Watch the reasoning.** (M)
- Problem: F7, B7. Change: pass thinking text to the turn as its own event. Run the repeat guard on it. Set a character cap by level (start with Low 6,000, Medium 16,000, High 40,000, all adjustable; not calibrated). On a loop or the cap, close the stream and take the SM-09 path.
- Effect: bounded wait. Risk: cutting a useful long thought; hence small mode only by default. Test: a looping-reasoning mock ends within the cap and still yields an answer.

**SM-11. A reasoning budget at load, and careful `max_tokens`.** (S)
- Problem: section 2, F12. Change: the 16 GB load presets offer `reasoning_budget` 4,096 with the message "Time is up. Answer now." (`studio_chat.rs:30` already accepts the number; add the message field). When a request thinks, or the model cannot stop thinking, do not send a small `max_tokens`: omit it, or add `think_room` to it.
- Effect: works even for models that ignore "off". Risk: applies to every client of that loaded model; keep it a visible choice. Test: preset body; section request for Inkling has the reserve.

### Pass 3: shorter, consistent chat prompts

**SM-12. One output contract per turn.** (M)
- Problem: F4, F5. Change: decide one `Output` value in `begin`: Answer, EntityText, Draft or Confirm. The page's flags win; if both guesses say yes, "new / create / make" gives Draft, otherwise EntityText. Only that format's text is added. In small mode leave out the variants texts unless options were asked for, and the assumption block (SM-15). `wants_entity_text` matches whole words or stems.
- Effect: one format to follow. Risk: medium, it moves existing wording. Test: «Опиши новую фракцию в гавани» contains exactly one of `nd-text` / `nd-draft`; snapshot of the texts per Output.

**SM-13. Remove contradictions.** (S)
- Problem: F5. Change: the "do not invent canon" sentence is used only for Answer. "Notes block" is mentioned only where it exists; in drafts it becomes "list what you invented in `secrets`", in long text it is left out. Drop the page's written `<think>` instruction when `native` is true.
- Test: for each Output × creativity, no text names a block the prompt does not define.

**SM-14. Evidence that fits, with ids.** (M)
- Problem: F5, F6. Change: in small mode cap evidence at 4,000 tokens (off/low) and 6,000 (medium/high) and at 2 passages per source. Print entity ids: `[S1] Iron Guild (organization, id 901):`. Put rules last: opening text, evidence, notes, then the output contract, then one closing line that repeats the format and the reply language. Keep "Deep read" as the way to see more.
- Effect: at High, 13,400 → about 6,500 prompt tokens. Risk: a fact in passage 20 is missed; show "read 12 of 41 passages". Test: size ceiling, ids present, the contract is the last block.

**SM-15. Short forms for Draft and EntityText.** (S)
- Problem: section 3. Change: `DRAFT_SHORT` (one filled example, five rules, about 180 tokens) and `PASTE_SHORT` (about 200 tokens plus the layout). In the brief for small mode list only the chosen kind and at most 15 names. Assumptions are listed as one plain line instead of an `nd-ask` block.
- Effect: ✨ Create from about 1,120 to 500 tokens of instructions. Risk: weaker voice matching; keep the example body. Test: ceilings of 600 tokens for Draft and EntityText.

### Pass 4: let the server handle the format

**SM-16. Drafts in two steps.** (L; the biggest expected gain for ✨ Create)
- Problem: a small model must be creative and write correct escaped JSON in one go. Change: in small mode ✨ Create asks for plain Markdown (`# Name`, summary line, description, `Secrets:`). When it is finished, one schema-bound call with thinking off extracts `name, kind, summary, tags, relations, fields, secrets`. **The server takes `body` from the text itself**, so nothing is retyped. If extraction fails, stage a draft with name, summary and body only.
- Effect: a readable answer and always a draft. Risk: one more short call; the secret must be cut from the body, so test it. Test: mock prose + JSON; mock prose + junk; a secret never ends up in the body.

**SM-17. One repair path for all blocks.** (M)
- Problem: F9. Change: a tolerant block reader: close an unclosed block at the end of the answer (never when the answer was cut inside `nd-file`), accept a fence after text on the same line, turn a literal `\n` after the info string into a newline, count inner fences. If `nd-draft`, `nd-stats` or `chart` JSON still fails after the lenient parser, one `repair` call with that block's schema, as `repair_ask` does. Accept `**Label:**` in `take_label` (`turn.rs:1230`).
- Risk: running something half written; scripts are never repaired. Test: a table of broken blocks and their expected result.

**SM-18. An agent for small models.** (L)
- Problem: F3, F10. Change:
  1. a `oneOf` schema with one branch per tool, each with `action: const` and its real `args`;
  2. the tolerant JSON reader instead of `json_in`;
  3. in small mode offer only search, get entity, stage, make stats, ask, finish, plus file or script tools when the goal mentions them, which brings the manual to about 400 tokens;
  4. a wrong tool name or arguments do not use up a step (at most 3 times), and the message lists all tools;
  5. observations older than three steps shrink to 300 characters;
  6. two identical calls in a row get "You already did this" and the next step forces `stage` or `finish`.
- Effect: no invalid tool names or arguments. The converter accepted a two-tool version of this schema; try all branches with a real model for speed. Risk: medium, so keep the old schema for other models. Test: every branch's required args match what its handler reads.
- Native `tools` calling would also work, but it is a second code path and depends on each model's template. Not recommended now.

**SM-19. Audit and lore check by smaller questions.** (M)
- Change: in small mode a piece is 2,500 characters. Each finding must quote text that exists in the piece, which is partly checked already. A second yes/no call confirms each "high" finding.
- Effect: fewer false findings, about twice the calls. Do this after Pass 2. Test: a finding with an invented quote is dropped.

### Pass 5: long jobs and safety nets

**SM-20. The repeat guard everywhere.** (S) Run it on `collect`, batch, sections and suggestions. On a hit retry once with temperature +0.2 and `presence_penalty` 1.0 (sections, not JSON), as recaps already do (`ai/recap_jobs.rs:241`). Also detect near-repeats: replace digits with `#` before comparing. Test: a drifting loop with numbers is caught; a numbered list of different items is not.

**SM-21. Better memory between sections.** (M) After each section one schema-bound call returns up to 6 facts and the names introduced. The next section gets those lists plus the last 600 characters, instead of 110 characters per section. In small mode the default section is 400 words. Risk: one short call per section. Test: section 3's prompt contains a name invented in section 1.

**SM-22. Check outlines and suggestions.** (S) Drop outline items over 80 characters, with `[S1]`, or ending in a full stop, and fall back to the layout's headings. Reject suggestions that are whole sentences when a name was asked for. Test: "Fine. The Iron Guild rules it [S1]." is rejected in both.

**SM-23. Never condense the rules.** (M) Give `long_io::prepare` the system prompt in two parts, rules and material, and condense only the material. In chat, drop the weakest passages before calling the model at all. Test: an over-budget turn still contains the output contract word for word.

### Pass 6: keep it that way

**SM-24. Prompt size tests.** (S) Turn this document's capture into a permanent test: one request per path with a mock, small mode on, with a ceiling per path (chat instructions 350, Draft / EntityText 600, agent 600 tokens). It prints the table of section 3.

**SM-25. A small real-model benchmark.** (M) A Rust binary or GM-only button that runs section 7 against the loaded model on a **restored copy** and prints one line per case: valid format, seconds, tokens, retries. It writes nothing to the world.

**SM-26. Advice in the model page.** (S) On 16 GB: Qwen3.5 9B at 6-bit before any 2-bit 27B for format-heavy work; 27B at 3-bit for prose; KV cache `q8_0`, not `q4_0`. Mark it as advice until section 7 has numbers. Update `docs/MODEL_PROFILES.md`.

### Order and value

| Pass | Items | Value | Effort |
|---|---|---|---|
| 1 Repairs | SM-01 … SM-07 | very high, helps every model | about a day |
| 2 Thinking | SM-08 … SM-11 | high, most of the waiting time | 1-2 days |
| 3 Prompts | SM-12 … SM-15 | high | 1-2 days |
| 4 Structure | SM-16 … SM-19 | highest for ✨ Create and the agent | 3-4 days |
| 5 Long jobs | SM-20 … SM-23 | medium | 1-2 days |
| 6 Keeping it | SM-24 … SM-26 | medium; SM-24 can go right after Pass 1 | 1 day |

Rules for the executing agent: Rust only; one commit per item with its test; small-mode changes must leave the full-mode prompt unchanged, except where an item says otherwise (SM-01 to 03, 05 to 07, 12, 13, 17, 23).

---

## 7. Owner's checklist: before and after on your GPU

Use a **restored copy** of the world, never the live one. Run it once now and once after each pass. About 30 minutes per model.

**Before you start**
1. Note the Studio version, the model, the quant and the context length.
2. Set Settings → sampling back to the profile's recommended values.
3. Open `/api/inference/status` in Studio and check that it shows `gguf_variant`. If it does not, SM-04 cannot see your quant: use the Small model switch by hand.

**Run each case 3 times**, once with Small model = Automatic. Write down seconds and pass or fail.

| # | Do this | Passes when |
|---|---|---|
| 1 | Think off: a question about something in your world | right answer with [S…], under 30 s |
| 2 | The same with Think High | an answer arrives, no "empty response"; note the seconds |
| 3 | "What is the state of the station?" | no script, chart or stats block in the answer |
| 4 | ✨ Create: "a harbour smuggler with a secret" | one draft chip, no raw JSON, the secret is GM-only |
| 5 | «Опиши новую фракцию в гавани» | one format only, all in Russian |
| 6 | Make several: "4 harbour NPCs, each with a secret" | 4 drafts, 4 different names, 4 secrets in the GM-only part |
| 7 | AI stats for one creature | a draft; in the run's attempt log, **try 1 is "ok"** (today it should show a server error) |
| 8 | Agent: "Find who rules the harbour and draft a note" | finishes with a draft; count the invalid steps |
| 9 | Long text, 1,800 words | all sections, no repeated paragraph, names stay the same |
| 10 | "Make a PDF with a blank table of 40 rows" | a file, not a "stopped here" note |

**Compare:** passes out of 30, total seconds, and the number of "Stopped here" and "empty response" messages. Keep a change only if passes go up, or stay level with clearly less time. Also run cases 4-7 once with Qwen3.5 9B at 6-bit: if it beats the 27B at Q2, that is the better model for these jobs.

---

## 8. Not verified

- **No real model was run.** Quality, speed and looping claims are predictions. The caps in SM-10, SM-14 and SM-15 are starting values.
- **Your Studio version.** Studio facts are from release 2026.12.15; llama.cpp facts are from `master` that day. Studio ships its own llama.cpp build, which was not inspected. F1's rejection was reproduced with `master`'s converter, not inside Studio. Checklist row 7 settles it for your machine.
- **Token counts** are characters / 4; the Qwen tokenizer could not be downloaded here. Russian text uses more tokens than these figures show.
- **Schema plus thinking**: read in the source, not run.
- **A presence penalty of 1.5 on JSON**: that Studio adds it is confirmed; that it does harm is not.
- **Unsloth's pages** do not cover looping, low-bit behaviour or effort levels for these models, except that Qwen's page suggests a presence penalty of 0-2 against repetition. In its code Studio adds loop-guard sampling only for Qwen4 1-bit and IQ2_XXS files.
- **Research papers**: search summaries only.
