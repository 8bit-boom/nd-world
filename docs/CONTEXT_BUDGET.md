# Using a 60–70k context window on a 16 GB GPU

What nd-world does, and what to set in Studio.

## In nd-world
- **One window.** The context window Studio reports for the loaded chat model (`context_length`, else `max_context_length`) is read every minute and used for prompt
  ceilings: the recap/condense limits (formerly a fixed 32768, `MAX_AUTO_NUM_CTX` still wins when set), the chunk sizes, and the chat's context meter
  (`GET /api/ai/context-info` → `studio_window`). It also replaces the 16384 default of "Unsloth context window" when you set none.
- **Workbench evidence by token budget.** With a known window, the Workbench fills a share of it with evidence (Off 15 %, Low 25 %, Medium 35 %, High 45 %, at most
  60k tokens), up to 3 passages per source, duplicates dropped (`POST …/evidence` with `max_tokens`, `per_source`). Unknown window = the old fixed counts.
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

KV cache estimate (assumed shapes, not measured): at 64k tokens a ~27B GQA model needs roughly 6–16 GiB at f16, 3–8.5 GiB at q8_0, 1.7–4.5 GiB at q4_0. A 27B at Q4
(~16 GB) does not fit a 16 GB card whole; Q3-class weights leave a few GB for the cache. Use "Show what Studio runs" to see the context and KV type it settled on.

## Going beyond the window: Deep read
Tick **Deep read** in the Workbench (next to Effort) and a question is answered from more of the sources than fit in one prompt. The ranked sources are read in further
pages (`POST …/evidence` with `offset`, `label_base`; the answer says `more`/`next_offset`): each page fills the evidence share of the window, the model writes short cited
bullet extracts of it (a quick request without thinking), and only the extracts go into the final answer, under "further findings" with their `[S#]` labels so the citations
still open the right pages. Rounds: Low 3, Medium 5, High 8 beyond the first. It costs one extra request per round, so it is off by default.
The same shape (split, extract, combine) is what recap, facts and sheet condensing already do for long transcripts, now sized to the real window.
