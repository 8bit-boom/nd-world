# Using a 60–70k context window on a 16 GB GPU

What nd-world does, and what to set in Studio.

## In nd-world
- **One window.** The context window Studio reports for the loaded chat model (`context_length`, else `max_context_length`) is read every minute and used for prompt
  ceilings: the recap/condense limits (formerly a fixed 32768, `MAX_AUTO_NUM_CTX` still wins when set), the chunk sizes, and the chat's context meter
  (`GET /api/ai/context-info` → `studio_window`). It also replaces the 16384 default of "Unsloth context window" when you set none.
- **Workbench evidence by token budget.** With a known window, the Workbench fills a share of it with evidence (Off 15 %, Low 25 %, Medium 35 %, High 45 %, at most
  60k tokens), up to 3 passages per source, duplicates dropped (`POST …/evidence` with `max_tokens`, `per_source`). Unknown window = the old fixed counts.
  Small models are capped at 4,000 tokens (Off, Low) or 6,000 (Medium, High) with 2 passages per source, compact ones at 12,000 or 20,000. A large model reads at
  most what its measured prompt speed reads in 20 seconds, and at least 8,000 tokens; **Deep read** ignores that limit. When sources are left out, the answer's
  details say "read N of M passages".
- **History is condensed, not dropped.** The newest turns that fit a quarter of the window go in full; older ones become a short "earlier in this conversation" digest.
  The note under the composer shows `≈N of W tokens in use`.
- **No wasted passes.** A model that has its own Effort (Studio reports its levels) answers in one request; "Extra thinking passes" brings back the written-notes passes.
- **Settings → Studio → Chat model memory & context** loads the model with the levers below and shows what Studio really runs with.

## Levers (Studio chat load)
| Setting | Use |
|---|---|
| Context | the number of tokens; 0 = Studio sizes it to the VRAM |
| KV cache | `q8_0` roughly halves the cache with little quality loss; `q4_0` quarters it but can hurt long-range recall and speed; Studio only picks `q8_0` by itself |
| Experts on CPU (MoE, e.g. Inkling) | frees VRAM for context, costs speed; Studio drops its drafter when too many experts spill |
| Parallel slots | keep 1: the cache is multiplied per slot |
| Text only | frees the vision projector's VRAM |
| Thinking cap | stops a model from spending the window on reasoning |

Context cache, computed from each model's `config.json` (only the full-attention layers keep one; not measured):

| Model | per token at f16 | 64k at f16 / q8_0 | 128k at f16 / q8_0 |
|---|---|---|---|
| Qwen 27B (3.5, 3.6, 3.8) | 64 KiB | 4.3 / 2.3 GB | 8.6 / 4.6 GB |
| Qwen 35B-A3B (3.5, 3.6, 4) | 20 KiB (Qwen4 adds a small index) | 1.3 / 0.7 GB | 2.7 / 1.4 GB |

So a long context is nearly free on the 35B and moderately priced on the 27B. A dense 27B at Q4 (~17 GB) does not fit a 16 GB card whole; a Q3-class file (~13 GB)
does, with 32k of context. Other models' cache is not known to nd-world. "Show what Studio runs" reports the context and KV type Studio settled on and warns about
a q4_0 cache, a context under 16k (or lower than asked), more than one slot, hand placement of a mixture-of-experts model and an out-of-date llama.cpp.

**Advice** (not measured; [Which model for what](MODEL_PROFILES.md#which-model-for-what)): keep the cache at `q8_0`, not `q4_0`, and update Studio before loading with a preset.
Replace the estimates above with your own numbers: the model profile panel shows the measured speeds, and `nd-gateway --benchmark` the tokens read, reused and written.

**Load presets** let Studio place the model (`gpu_memory_mode: auto`), which is what allows its expert cache on the GPU; see
[MODEL_PROFILES.md](MODEL_PROFILES.md#load-presets).

## Workbench turns, background jobs and time limits
- A turn that will not fit the window Studio runs drops its weakest passages before anything is sent. Its rules are never condensed; sources, chat summaries, attached texts and the middle of a very long pasted question may be.
- While a chat turn runs, Workbench jobs and document imports wait between their steps ("waiting for the chat"). Stopping the job ends the wait.
- A model call that is not streamed to the page is given up after `max(5 minutes, 3 × the estimate)`. `AI_CALL_LIMIT_SECONDS` sets a fixed limit instead.
- An answer that starts repeating itself, also one that only counts upwards, is cut; working passes, batch items, suggestions and long-text sections are asked for once more.

## Going beyond the window: Deep read
Tick **Deep read** in the Workbench (next to Effort) and a question is answered from more of the sources than fit in one prompt. The ranked sources are read in further
pages (`POST …/evidence` with `offset`, `label_base`; the answer says `more`/`next_offset`): each page fills the evidence share of the window, the model writes short cited
bullet extracts of it (a quick request without thinking), and only the extracts go into the final answer, under "further findings" with their `[S#]` labels so the citations
still open the right pages. Rounds: Low 3, Medium 5, High 8 beyond the first. It costs one extra request per round, so it is off by default.
The same shape (split, extract, combine) is what recap, facts and sheet condensing already do for long transcripts, now sized to the real window.

## Automatic parts for long output and long input (`long_io.rs`)
Both are on by default for `POST /api/ai/stream` and can be turned off per request (`continue_rounds: 0`, `auto_chunk: false`) or for the whole server
(`AI_CONTINUE_ROUNDS=0`, `AI_AUTO_CHUNK=0`). Settings → System → Studio ("Long answers and long prompts") sets both for every request without a restart; the order is
request, then Settings, then the environment, then the built-in default (3 rounds, chunking on).

- **Long output.** If an answer stops because it hit the length limit (`finish_reason: length`), the model is asked to carry on from its last words, up to 3 times
  (`AI_CONTINUE_ROUNDS`, at most 8). Thinking is off for the continuation rounds so the budget goes to the answer. The start of each continuation is compared with the end
  of what was written, so a re-typed sentence is not printed twice. It stops on an error, or when the continuation would not fit the window. The page shows a note
  ("continuing automatically (part 2 of up to 4)…"). Only finish reason `length` triggers it; an answer that ended normally is never extended.
- **Long input.** Before a request is sent, the prompt is measured against the window Studio reports (or an explicit `LLM_CONTEXT_TOKENS`; unknown window = nothing is
  changed), minus room for the answer (`num_predict`, else 2048) and thinking. If it does not fit:
  1. older turns are condensed into a short "earlier in this conversation" digest, oldest first, the newest message always kept;
  2. of a Workbench chat turn only the source material is condensed; its rules and the question stay. Then a single text still too big (the system prompt/lore, or a pasted document or transcript in the newest message) is read in parts: each part is condensed for the task
     at hand (taken from the start and end of the message, or from what the user asks), the condensed parts are joined and condensed again if still too long, and that
     replaces the text. Progress notes: "reading part 3 of 7…".
- **Limits.** Condensing loses detail that spans several parts, the task hint is a guess from the message's start and end, and each part is another request (slower).
  The Workbench and the recap/facts/sheet jobs have their own sizing (above); this layer protects every other chat from an over-long prompt.
