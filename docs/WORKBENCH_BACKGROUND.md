# Workbench: a chat turn keeps running when you close it

A Workbench chat answer can take minutes (the passages, a Deep read, thinking passes, then the answer). It used to be run by the page, which saved the chat only at the end, so closing the tab, locking the phone, a dropped connection or a reload lost the turn ("Error in input stream"). Now the **server runs the turn**; the page only submits the question and follows it.

## What happens

1. The composer sends `POST /api/ai/projects/{pid}/turns` with the question, its attachments, the Think level, the Deep read / extra-passes / preserve choices, the model window the page knows, and the system prompt as a template (`{{EVIDENCE}}` marks where the passages go). A random `client_key` makes a repeated submit (a retry after a dropped connection) start one turn only; the browser keeps that pending submission in local storage until the server accepts it.
2. The server saves the question into the chat at once (creating the chat if needed) with an empty answer marked `state: "running"`, then runs the whole turn in a task that does not depend on the connection: it looks up the passages (`evidence_page`, token budget as before), fits the history, does the Deep read, the Medium/High thinking passes (skipped for a model with its own Effort unless "extra passes" is on), and streams the answer through the same model call `POST /api/ai/stream` uses (`ai::turn_stream`: continuation, chunking, idle timeout, effort).
3. Progress goes into the table `ai_chat_turns` about every 0.4 s (text, working notes, the progress line, citations) and into the saved chat about every 3 s. The finished answer, with its meta (seconds, think level, citations, notes), or the error is saved into the chat as the answer.
4. The page polls `GET .../turns/{id}?from=N&cites=K&notes=L` about once a second and gets only the text after offset `N` (and citations or notes only when they changed). On `visibilitychange`, `online`, `pageshow` and `focus` it polls at once. A failed poll shows "Reconnecting…" and retries with a back-off (1, 2, 4 ... 15 s); it resumes from the last offset and never reports an error for a dropped connection.
5. Opening a chat whose last answer is `running` shows the saved part and follows the turn; one that finished while the page was closed just shows the saved answer.

## Stop, errors, restarts

- Stop / Esc: `POST .../turns/{id}/cancel`. The task is dropped, which closes the connection to Studio; the text written so far stays (state `cancelled`; nothing written means no answer is kept).
- A model error is saved as the answer (`⚠ ...`, state `error`), with the usual Studio hint link on the page.
- One running turn per chat: a second `POST` for the same chat is refused with 409. The GM only (as every Workbench route); a turn belongs to its project.
- A restart: `sweep_interrupted` marks running turns `interrupted`, in the table and in the saved chat. It keeps the partial text and saved request; nothing resumes without a GM action.
- **Resume saved answer** calls `POST .../turns/{id}/resume`. It creates one linked continuation from the partial text and the original request; the idempotent `client_key` makes retries return that same continuation.
- Regenerate sends `regenerate: true`: the last answer is replaced and the question (with its attachments) kept.

## Where the code is

- `rust/nd-gateway/src/world_workbench/turn.rs`: the table, the start/read/resume/cancel routes, the task and interruption recovery. `ai.rs`: `turn_stream` (the model call without an HTTP request) and `job_from` (shared with `/api/ai/stream`).
- `static/js/workbench-turn.js`: the offset / retry / follower logic (Node test `tests/workbench_turn.js`); `workbench-chat.js` draws it.
- Tests: `tests/workbench_turns.rs` (finishes with no page, offset resume, explicit restart continuation, cancel closes Studio, sweep, one turn per chat, GM only, thinking passes, Deep read, error saved, idempotent submit); `tests/workbench_turn.js` covers pending browser submissions.

## Script follow-up inside a turn

When the answer holds `nd-script` blocks (see `WORKBENCH_TOOLS.md`) the same turn asks the model once more with their output (`script_followup`, default on, at most 2 rounds, skipped when it would not fit the window), and the continued answer is appended to the saved message. Cancelling during it works like any cancel; an error in it keeps the finished first answer. `add_files_to_sources` in the request adds the files made in the turn to the project's sources.

## Moved from the page to the server

The page's evidence lookup, history fitting (`wbBudget.plan` / `fitHistory`, ported with the same numbers), Deep read and thinking passes were moved, because a turn must not need the tab after submit. The prompt text stays in `workbench-chat.js` (it knows the project brief, language and level) and is sent as a template. The page's `wbBudget` stays for its own tests and other uses.

## The order of a chat prompt

So that the model server can reuse what it has already read, the start of the prompt stays the same through a conversation (`world_workbench/compose.rs`):

1. The system message: the page's text (opening, project brief), the large-model tool notes, project preferences, the summary of compacted turns and the digest.
2. The earlier messages, as sent before. When they no longer fit their share they are cut to 60 % of it in one go.
3. The last message, built by the server when it sends: the source material between `=== SOURCE MATERIAL` and `=== END OF SOURCE MATERIAL` marks (with `[S1] Name (kind, id N):` lines), the rules of this answer, then "THE GM'S MESSAGE:" and the question, attached texts, and one closing line.

The chat keeps only what the GM wrote; the source material is never saved. A prompt too long for Studio's window loses source material, not rules.

## Limits

- The poll is ~1 s, not a push stream. An interrupted turn is resumed only after the GM chooses Resume; Regenerate still starts a fresh answer.
- The "AI task running" pill of `nd-ai-task.js` is not used for these turns; the chat shows its own progress line.
- Not verified against a real Studio or a phone: the tests use a mock Studio.

## Sampling and the script follow-up setting (per project)

The Workbench has a collapsed "Sampling & scripts" control next to Effort. Its values are stored **per project on the server** (`ai_projects.wb_settings_json`,
`GET/POST /api/ai/projects/{pid}/wb-settings`, GM only), so they apply on every device and to turns written in the background. Fields: temperature (0-2), top_p
(0-1), top_k (>= 0), min_p (0-1), repetition penalty (0-5), max output tokens, seed; empty = the next layer. A value out of range is a 422 with the field named.
`action: "recommended"`: while the model's profile is on it clears the project's own values for the four profile keys (the profile's then apply live and follow
the thinking state); with the profile switched off it stores the recommendation as the project's values. `action: "reset"` clears all the project's values.

Layers, strongest first: this request's one-off `sampling` > the project's setting > the active model profile's recommendation (`docs/MODEL_PROFILES.md`, unless
switched off for the model) > the model's own override in Settings > the instance-wide Settings value > nothing. A model without a profile skips the profile
layer, so for it Settings apply as they always did. The page shows the value in force, the layer it came from, and plain notices ("top_k 40 (your global Settings
value) is overridden by the model profile (0) - switch the profile off to use this"; "the profile recommends temperature 1.0, but this project sets 0.8").

Where it applies: the answer, the thinking and review passes, script follow-up rounds, the agent loop and audits (`Think::extra`), and the Deep read's extract
passes (which use temperature 0.2 unless the user set a temperature). It does not apply to: the vision description of an image (`media.rs`, deterministic), and
calls outside the Workbench (recaps, translation, tag suggestions keep their own values). A structured (JSON schema) or short step on a profile model runs as "not thinking": the lowest effort level the model offers (never effort none unless that model's experimental switch is on), or the template's thinking switch off for Qwen3.x.

The answer's meta line shows what it was sampled with ("t1.0 p1.0 k0 m0.0"); the explicit options are kept on the message (`sampling_opts`) so "ask again" reuses
them unless the request brings its own.

The same store holds `script_followup` ("Run scripts, then let the model see the output", default on): the turn uses the request's explicit `script_followup`
when it has one, else the project's value.

## Questions: a turn may stop and ask instead of answering

The model can end its answer with one fenced `nd-ask` block (the format and the cleaning rules are in `docs/WORKBENCH_TOOLS.md`). The server then does not finish the turn normally:

1. `world_workbench/ask.rs` takes the block out of the text, cleans it (`normalize`: 1-4 questions (a 5th only if optional), 2-4 options each, an "Other" option removed because the page always offers one, ids and headers repaired) and drops questions this chat already asked (`dedupe`).
2. The questions are saved in `ai_asks` (`origin: "turn"`, the round number, the preface, `questions_json`), the turn row gets status **`waiting`**, and the saved chat keeps the assistant message as the preface with `state: "waiting"`, `ask` and `ask_id`. The task ends — nothing waits on a connection.
3. `GET .../turns/{id}` on a waiting turn answers with `ask`, so the card is there when the page is reopened, on another device, or after a restart: the start-up sweep only touches `running` rows, and `waiting` is deliberately left alone.
4. `POST .../turns/{id}/answer` (or `/skip`) claims the ask row atomically (`409` when it is no longer `waiting`), marks the old turn `answered`, writes the answers onto the saved message, and starts a **continuation turn** with `begin`: the answer text becomes a user message and the parent's stored `req_json` (Effort, tier, Deep read, window, template, sampling) is reused, so it reads as one conversation that paused. The same `client_key` yields the same continuation.
5. The model sees its own questions as a plain list (`ask::history_text`) and the answers as one message, with "Do not ask these questions again".

Limits are the server's, not the model's: `ask_mode` (`never` / `when_needed` / `creation`), `max_asks` rounds per task and `ask_first` from the composer are resolved in `settings::project_ask` and put into the prompt; a block that arrives when asking is off or out of rounds is stripped and one automatic follow-up request tells the model to decide and state its assumptions. A new message typed while a question waits marks it `superseded` (the card is greyed out and the model still sees what it asked).

Files: `rust/nd-gateway/src/world_workbench/ask.rs` (parser, validator, prompt texts), `world_workbench/turn.rs` (waiting, answer, continuation), `static/js/workbench-ask.js` (card, collected answers, summary — Node test `rust/nd-gateway/tests/workbench_ask.js`), wiring in `static/js/workbench-chat.js`. Tests: `rust/nd-gateway/tests/workbench_ask.rs`.

Pass 3 adds, in this order inside `turn_body`: `split_answer` → `dedupe` → `drop_decided` (remembered prefs) → `quality` → `answered_by_world` → park (`ground_options`). Rounds, assume mode, confirm cards and Change answers are described in `docs/WORKBENCH_TOOLS.md` ("Questions: the newer fields"). `round` is 0 for assumed and confirm cards, so they do not use up `max_asks`.

**Not verified with a real model:** how well Inkling 2 Mini and Qwen3.8 27B follow the `nd-ask` format (the tests use a scripted Studio).

## Variants: several takes of one answer

The GM can ask for options instead of one answer, and the model can offer them itself. Both end in the same
structure: the saved chat message carries `variants: [{n, label, content, sampling, ms, state, source}]` and
`chosen: n | null`, and the turn row keeps the same in `variants_json`, so the tabs survive a reload, a device
change and a restart.

**Requested** (`variants: 1-4` in `POST …/turns`, the project's default in `wb-settings`, or the composer's
"Variants" pick): the passages and the thinking passes happen once, then the model writes the takes **one
after another** — never in parallel, because there is one GPU and parallel slots would each need the whole
context (`docs/CONTEXT_BUDGET.md`). Take 1 is an ordinary answer. Each later request is told what the earlier
ones were ("VARIANT 2 of 3 … a clearly different approach from: "Steady": …") and is sampled looser:
`base + 0.15·(k-1)` capped at 1.3, with a set seed walking forward (`seed + k - 1`). The request layer wins, so
this beats the project and the model profile — that is what makes the takes differ. Each one opens with a line
`Label: <2-5 words>`, which becomes its tab name and is taken out of the text. A take that failed is kept as an
error tab and the loop goes on.

**Offered by the model** (`inline_variants`, on by default): when the GM asks for options in words, the answer
may contain `::: variant <label>` … `:::` sections. The server splits them out when the answer finishes
(`ask::split_variants` — closed sections outside code fences only, at least two of them) and the remaining text
stays the answer. This costs no extra request.

Asking is switched off for a variant turn: a turn that will write four answers does not also stop to ask.

What the GM can do (workbench-chat.js): **Use this** (`POST …/turns/{id}/choose {n}`) makes that take the
message's content and runs its script blocks — nothing of a variant is written while the GM is choosing;
**Regenerate this one** (`POST …/turns/{id}/variants/{n}/regenerate`) starts a hidden turn of kind `regen`
that reuses the parent's evidence and request options and replaces only that tab (it never becomes a chat
message); **Combine…** sends the ticked takes back as one new question (`wbVariants.combineText`); **More like
this** sends `wbVariants.moreLikeText` asking for three in that spirit.

History: a message with `variants` is sent to the model as the chosen text, or — while nothing is chosen — as
each label with the first 600 characters of its take, so the model knows what it already offered.

Files: `world_workbench/ask.rs` (`split_variants`), `world_workbench/turn.rs` (`variant_sampling`,
`variants_sequential`, `apply_regen`, `choose`, `regenerate`), `static/js/workbench-variants.js` (pure:
`splitInline`, `keyNav`, `tabLabel`, `metaText`, `combineText`, `moreLikeText`, `historyText` — Node test
`rust/nd-gateway/tests/workbench_variants.js`), wiring in `static/js/workbench-chat.js`. Rust tests:
`rust/nd-gateway/tests/workbench_variants.rs`.

**Not verified with a real model:** that Inkling 2 Mini and Qwen3.8 27B write the `Label:` line and honour the
`::: variant` sections, and how different the takes really are at +0.15 temperature per slot.

### Variants and questions in one answer (WB-01)

The two used to exclude each other: an answer with `::: variant` takes never reached the question check, so questions the model wrote inside a take
(or as prose after the takes) were lost and the turn ended `done`. Now the inline split runs **first**, then the asks are looked for in three places: after
the takes (a closed `nd-ask` fence), inside a take (lifted out of it, so the take stays clean text), and as a numbered prose list under "Questions:". All
of them are merged into ONE card (`ask::merge`, at most 4 questions in all) and the turn parks as `waiting` with the takes already saved on the message.

The card starts with a **Take** question (`id: take`, multi, options "B — label") unless the model asked it itself. The page preselects the tab that is
open and follows the GM to another tab until the GM touches the question. Answering continues from the take: one tick = "Continue from take B", two or
more = "Combine takes A and C", and the model sees the **whole** of the chosen takes (`HISTORY_TAKE_CHARS` for earlier messages, `FULL_TAKE_CHARS` for the
one being continued), not just the labels. "Skip these, just continue" works as before. Requested variants (the composer's 2-4) may also ask when the
GM asked for questions (`wants_questions`); otherwise they never stop to ask.

Tab names: a generic label ("A", "Variant 2", "Option B") is replaced by the first line of the take (`clean_label` / `wbVariants.tabLabel`).


### A question card never traps the chat (WB-29)

The owner could not answer a card and the chat then seemed dead. Causes found and fixed: (1) every question was mandatory on both sides, and the refusal was one
line under the composer, off screen on a phone: now **one answer, or a note, is enough** (a question left open is sent as "(no answer: decide yourself)"), and every
problem is said **inside the card** (`.wb-ask-error`, scrolled into view); (2) a card whose turn the server no longer waits for (restart, another tab, an older
build) stayed "waiting" in the saved chat for ever: `turn::reconcile_waiting` makes the chat say what the turn row says whenever it is loaded, and a 409/404 on
Answer or Skip makes the page reload the chat instead of leaving the dead card; (3) a new message left the old card looking answerable until a reload: the page
greys it out at once, as the server already did (`superseded`); (4) a network failure left the buttons disabled: they come back with the message. The card has
**Send answers**, **Skip these, just continue** and **Dismiss** (stops the turn; the chat goes on with a normal message). A `waiting` turn survives a restart
(only `running` ones are swept). Tests: `workbench_variants.rs` (WB-29 block), `workbench_ask.rs`, browser `wb_chat_unstuck.test.js` at 390 and 1280 px.

## Long entity text as a detached job (WB-42)

`POST /api/ai/projects/{pid}/long-text {request, words 200..10000, kind?, creativity?, name?, language?}` starts playbook `long_text` (same machinery as the batch job, WB-24):
a thread with its own runtime, state in `ai_project_jobs.result_json` (outline, each section's text and state, the draft's change id), cancel by status, a server restart
marks it `interrupted` (`startup::sweep_interrupted`), and **Continue** (`POST …/jobs/{jid}/restart`) writes only the sections that are missing. After each section its facts and names are listed for the next ones, and the one
GM-only draft is updated (`checks.long = job id`); the last section records a length check (`checks.length`). Three failed sections in a row stop the job. Nothing is applied.
