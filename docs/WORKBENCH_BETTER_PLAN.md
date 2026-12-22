# World Workbench: better entity creation, better questions and variants (plan)

Written 2026-12-21 by the planner. Sonnet executors carry it out item by item, without asking questions. The owner asked:
"make World Workbench better in creating entities and asking questions (giving me variants)", then reported **"stuck"** with a screenshot (see §1.0).

Owner's setup that shapes every choice: local models through **Unsloth Studio** (Qwen3.8 27B, Inkling 2 Mini) with about **60-70k context on a
16 GB GPU** (one request at a time, no parallel slots); the GM writes **Russian and English**; **phone use matters**.

Read with: `CLAUDE.md` (Rust only, no Python, a Rust test for every route and behaviour, a Node test for every pure JS helper, never touch live data),
`docs/AI_STATS_AND_QUESTIONS_PLAN.md` (what was built for `nd-ask`, `::: variant`, sequential variants; its §4 execution rules apply here too),
`docs/WORKBENCH_BACKGROUND.md`, `docs/WORKBENCH_TOOLS.md`, `docs/DOCUMENT_IMPORT.md`, `docs/ARCHIVE_IMPORT_EXPORT.md`, `docs/ENTITY_HISTORY.md`,
`docs/CONTEXT_BUDGET.md`, `docs/MODEL_PROFILES.md`.

Line numbers are from commit `02ed590c` on `claude/github-repos-review-nett3f`. If lines moved, find the code by the function name.

Short names: `WB` = `rust/nd-gateway/src/world_workbench.rs`; `TURN` = `…/world_workbench/turn.rs`; `ASK` = `…/world_workbench/ask.rs`;
`AGENT` = `…/world_workbench/agent.rs`; `TOOLS` = `…/world_workbench/tools.rs`; `DI` = `rust/nd-gateway/src/doc_import/`; `T` = `rust/nd-gateway/tests/`;
`B` = `rust/nd-gateway/tests/browser/`. "GM-only" means: signed out 401, player 403, GM assistant 403, another world's object 404.

---

## 1. Audit: what the Workbench does today

### 1.0 The owner's "stuck" report: variants and questions asked together

**Evidence.** The owner asked "give me variants with questions". The answer showed variant tabs labelled `A · A`, `B · B ✓`, `C · C`; variant B's text
contained the questions as prose ("Questions: 1. … 2. …") with no way to answer them; under the tabs "offered by the AI", checkboxes A/B/C and the buttons
"✓ Used", "Regenerate this one", "More like this". There was no answer box and no "continue with B and my answers". The owner wrote only "stuck".

**Root causes (read in the code, the label one reproduced in Node):**

1. **Questions and variants are mutually exclusive by design; nothing handles "both".**
   * *Inline variants* (`::: variant`, "offered by the AI"): `ASK` `prompt_text` (`:124-141`) sends `ASK_TEXT` ("ONE fenced block, **and nothing after it**")
     and `VARIANTS_TEXT` side by side with no rule for combining them. A small model resolves the conflict by writing the questions as **prose inside a
     variant**. Prose questions are never detected (`split_answer` only reads a closed `nd-ask` fence), so no card appears.
   * *Requested variants* (the composer's Variants 2-4): `TURN:584` forces `ask_mode = "never"` and `asks_left = 0`, so the system text says
     **"Do not ask the GM questions"** while the GM's own message asks for questions; again the model writes prose questions inside each take.
   * *If the model does write an `nd-ask` block together with `::: variant` sections*: `TURN:671-687` parks the turn as `waiting` with `p.text = preface`
     and **returns before the inline-variant split** (`TURN:722-731`). The preface still holds the raw `::: variant A … :::` lines and the page never splits
     them (`wbVariants.splitInline` exists but **no page code calls it**), so the GM sees raw `:::` markup above the card. The same raw markup shows while any
     inline-variant answer is streaming.
2. **Duplicated tab labels.** The model wrote `::: variant A`; `wbVariants.tabLabel` always prefixes the letter: `tabLabel({n:1,label:"A"},0)` →
   `"A · A"`, `tabLabel({n:2,label:"B"},1,2)` → `"B · B ✓"`, `tabLabel({label:"Вариант 1"},0)` → `"A · Вариант 1"` (run with `node -e` on `02ed590c`).
   The server (`ask::split_variants`, `TURN::take_label`) also accepts a label that is only a letter, a number or "Variant N".
3. **"Stuck": there is no path from "variant + questions" to "continue".** After "Use this" the chosen take becomes the answer (`TURN::choose` `:1390`), but the
   questions inside it are plain text: no card, no answer form, no "continue from B with these answers" action, and the Combine/More buttons start new
   questions rather than answering. The only way on is to type answers into the composer, which the page does not suggest. Worse, if the GM types answers
   **without** pressing "Use this", the history sends each take as `label: first 600 characters` (`TURN` `variants_note` `:801-803`; JS `historyText`), so
   questions that sit after the first 600 characters of a take are **cut off** and the model does not know what the GM is answering. (No server-side hang
   was found: an inline-variant turn ends `done`; a waiting ask ends `waiting` and is not swept. A never-ending state could not be shown from the code; the
   browser harness in WB-01 checks for one.)
4. **Low-quality text** follows from the same conflict (contradictory instructions, ≈1k tokens of tool text, and a small model asked to do three takes plus
   questions in one streamed answer). WB-01 gives the model one clear format for "variants with questions".

The fix is **WB-01**, the first item of pass 1.

### 1.1 Creating entities

| Area | Today | Evidence |
|---|---|---|
| **Ways to create** | (1) the **agent** (`stage` action, one draft per step, at most 14 steps); (2) `POST /api/ai/projects/{pid}/changes` by hand (no UI form); (3) the chat answer's **"Draft from this"** button, which only copies 1,500 characters of the answer into the Agent goal box and switches tab, so the GM must run the agent, which researches everything again. The chat itself cannot stage anything (it has `nd-file`, `nd-script`, `chart`, `nd-stats`, `nd-ask`, `::: variant`, but no entity block). | `AGENT` `:104-114`, `:275-309`; `static/js/workbench-chat.js:95-99`; `TOOLS` `CHAT_TEXT` `:28` |
| **Draft shape** | The agent is told `payload: {...the new row's fields...}` with **no per-kind field list**. `stage_change` checks only kind/action and maps the entity kind. Apply reads `name, kind, summary, body, subtype, tags, folder, visible_to_players` as **strings/bools only**: tags given as an array are silently dropped (`as_str` → ""), `"visible_to_players": "false"` (a string) becomes **true**, a missing kind becomes **location**, aliases / relations / template / custom fields / personality are ignored. | `WB` `stage_change` `:374-492`, `apply_change_response` `:727-757` |
| **Visibility** | A created entity, quest or fact is **player-visible by default** (`unwrap_or(true)`). With the project's `auto_apply` write policy the agent's invented entity (and any secrets in its body) is on the players' pages at once. Document import, by contrast, creates GM-only by default. | `WB:750-753`, `:779`, `:798`; `AGENT:233-238`, `:293-296` |
| **Duplicates** | None at stage or apply time. The agent prompt says "check the world first", nothing enforces it. Document import has a hardened matcher (`DI/dupes.rs`: exact, alias, normalised, similar ≥0.85, transliteration Ivan ↔ Иван as a hint). | `AGENT:104-114`; `DI/dupes.rs` `Index::find` `:297` |
| **World context for creation** | The chat gets ranked passages for the question and nothing else: not the world's kinds and subtypes, templates and their fields, folders and tags in use, names of same-kind entities, nor an example body of that kind. | `TURN` `turn_body` `:527-600` |
| **Review** | Drafts & Changes is one line per change that expands to raw `key: value` text; the list is `max-height:150px`; a draft **cannot be edited**; the diff route (`GET …/changes/{cid}/diff`) is **not used** by this tab; Apply/Undo **ignore the response**, so a 409 drift or a 400 is invisible; "Apply all" is a client loop with no report. | `static/js/workbench-panels.js:689-785`; `assets/templates/workbench/_panels.html:80-83` |
| **Revision history** | Apply of an entity **create** records **no first revision**; document import writes `Import (<doc>)` and a GM-only provenance note. | `WB:754-757` vs `:1039-1042`; `DI/apply.rs` `create_one` `:189` |
| **Undo** | Undo of a created entity renames it `[Deleted draft]` (a tombstone stays). Undo of an entity **update** has **no drift check**: later GM edits are overwritten silently. | `WB` `UndoChange` `:2922-2960`; compare `DI/apply.rs` `undo` `:705` |
| **Rule drafts (bug)** | A `rule` **create** replaces the whole `worlds.rules_md` and saves no `before`; its undo sets `rules_md=''`. Applying then undoing an agent's rule draft **deletes the world's rules**. | `WB:807-826`, `:2944` |
| **Batch** | Only the agent, ≤14 steps, one `stage` per step (~10 entities at most). | `AGENT` `MAX_STEPS` `:13` |
| **Templates / fields** | The read side sees custom fields; the write side never fills them for a new entity. | `WB:266-275` |
| **Consistency with lore** | Nothing checks a draft: no unknown-name check, no unclosed `[gmonly]` check at stage (the audit has `unclosed_directive` `WB:2142`), no relation resolution. | — |

### 1.2 Asking questions and giving variants

| Area | Today | Evidence |
|---|---|---|
| **When the model asks** | `ask_mode` per project: `never`, `when_needed` (default), `creation`; `max_asks` 0-3 (default 2); one-message "❓ Ask me first". Server enforces rounds, drops repeats (Unicode-safe). | `ASK` `prompt_text` `:124`, `dedupe` `:395`; `settings.rs:77-118` |
| **The card** | 1-4 questions, 2-4 options with descriptions, multi-select, "Other" box, note, keys, Skip. | `static/js/workbench-ask.js` |
| **Answer rules** | **Every** question must be answered; no "you decide", no recommended option, no "accept the defaults" tap. | `ASK` `validate_answers` `:405-458` |
| **Broken blocks** | A closed `nd-ask` fence that does not parse, or one cut off at the end, stays as **raw JSON**. Prose questions get no card. | `ASK` `split_answer` `:327`; `TURN:671`, `:707` |
| **Variants + questions** | Not supported together (§1.0). | `TURN:584`, `:671-731` |
| **Default-assume mode** | None. | `ASK` `NO_ASK_TEXT` `:113` |
| **Remembering choices** | None across chats. | `TURN` `earlier_asks` `:251` |
| **Variant gaps** | Prose only; labels duplicated; no entity/name/summary variants; no compare or edit; no "keep A and C as two drafts"; `variant_hints` exist on the server but not on the page; inline variants stream as raw `:::` text. | `TURN:1017-1020`; `workbench-chat.js:178-280`, `:399` |
| **Verification** | Nothing has been run against a real Inkling 2 Mini or Qwen3.8 27B. | `docs/FORK_STATUS.md` |

### 1.3 What document and archive import already do well (reuse, do not copy)

* **Hardened answer ladder** `ai_stats::answer::ask_build` with a `Kit`: structured JSON → plain JSON → `=== Name` / `key: value` lines; budgets with
  thinking room; `strip_leaked_reasoning`; lenient JSON repair; cut-off answers closed at the last complete entry. (`ai_stats/answer.rs:628-863`)
* **Entity proposal reader** `DI/proposal.rs` (`read_json`, `read_lines`, `normalize`, `map_kind`, aliases, relations, caps).
* **Duplicate matcher** `DI/dupes.rs` (`norm_name`, `variant_keys`, `similarity`, `Index::find`, thresholds, transliteration hint).
* **Merge strategies and diff** `DI/apply.rs` `merge_plan` (fill / append / replace with `confirm_replace`), `diff`.
* **Safe create and undo** `DI/apply.rs` `create_one` (first revision, GM-only note, GM-only default) and `undo` (delete only if unchanged).
* **Grouped, paged review list with a bulk bar** `static/js/doc-import.js` + `doc-import-core.js`.
* **Outline context** (`DI/headings.rs`, ≤400 tokens) — the model for the compact creation brief.

### 1.4 Headline weaknesses (priority order)

1. **"Variants with questions" gets the GM stuck** (§1.0): conflicting instructions, prose questions with no card, raw `:::` markup, duplicated labels, no
   "continue from this take with my answers", and history that cuts the questions off.
2. **The chat cannot create anything**; turning an answer into an entity means re-running the agent.
3. **Privacy default is wrong**: AI-created entities, quests and facts are player-visible unless the model says otherwise; auto-apply publishes them.
4. **Data-loss bugs**: rule create/undo wipes the rules; update undo overwrites later edits; create undo leaves tombstones.
5. **Drafts are unschematised and silently lossy**, with **no duplicate check**.
6. **Review is unusable on a phone and hides errors**; drafts cannot be edited.
7. **No world context for creation.**
8. **Variants stop at prose**; **questions are rigid and fragile** (all-must-answer, no recommended, no assume mode, no memory, raw JSON on a broken block).

---

## 2. Design decisions

### D0. Variants with questions: one set, one card, one "continue"
* **Prompt.** When inline variants are allowed and asking is allowed, `prompt_text` adds `VARIANTS_WITH_QUESTIONS_TEXT`: "If the GM wants options **and**
  questions, write the 2-4 `::: variant` sections first, then **one** `nd-ask` block **after the last section, outside every section**, then nothing. Never
  put questions inside a variant." `ASK_TEXT`'s "nothing after it" stays true. For **requested** variants (Variants 2-4) asking is no longer forced off when
  the GM's message asks for questions (pure `wants_questions(text)`, en/ru: "question(s)", "ask me", "вопрос", "спроси", "уточни"), or "Ask me first" is
  on: each take may end with one `nd-ask` block of at most 2 questions.
* **Server.** In `turn_body` the inline-variant split runs **before** the ask is parked, on the whole text; then the `nd-ask` block is taken from the text
  outside the sections, **or from inside the takes** (each take's last closed block; `split_answer` per take), **or** as a last resort from prose questions
  (`ask::scan_prose_questions`, D6 Repair). Questions from several takes are merged with `dedupe` and capped at 4. The ask gets a **first question
  generated by the server**: `{"id": "take", "header": "Take", "question": "Which take should I continue from?", "multi": true, "options": [one per take
  label]}` (multi = combine). The questions are removed from the takes' text, the set is saved as variants, the turn ends `waiting`. The message carries both
  `variants` and `ask`.
* **Answer.** `answer_text` with a `take` answer starts "Continue from take B (“Harbor feud”)" or "Combine takes A and C", and the continuation's history
  carries the **full** chosen takes (not 600-character openings). Choosing a take on the card also sets `chosen` (as "Use this" does), so the tabs show ✓.
  Skip = "continue from the take you think best". Typing a new message supersedes the card as today.
* **Labels.** A label that is only a letter, a digit, "Variant/Option/Вариант N" (any case, any script) is replaced on the server by the take's first heading
  or first line (≤40 characters), else empty; the page shows the letter alone when the label is empty or equals the letter.
* **Page.** Inline variants are split on the page while streaming (`wbVariants.splitInline` finally used): tabs fill in as sections close, no raw `:::`.
  A set with a waiting card shows the card **under** the tabs, the "Take" question first, with the currently open tab preselected. A chosen take whose text
  still contains prose questions shows **"Answer these"** (WB-19's `fromProse` card) and **"Continue from this take…"** (a composer prefill).

### D1. One entity-draft shape everywhere
A single normaliser `world_workbench/drafts.rs` (`normalize_entity(db, wid, pid, raw) -> (Map, Vec<Warn>)`) is used by `stage_change` (HTTP, agent), the chat
block, structured generation and the draft editor. Shape (all optional except `name`):
`{kind, name, subtype, summary, body, tags[], aliases[], folder, visible_to_players, relations[{to, type}], template_id|template, fields{}, secrets}`.
Lenient: tags/aliases as array or comma string; booleans as bool or `"true"/"false"/"yes"/"no"/"да"/"нет"`; kind through `normalize_entity_kind`, a missing
kind is a **warning** and uses the project's default kind (`character` when unset), never silently `location`; subtype kept only when the app offers it;
`fields` only for ids of the chosen template, stored as the editor stores them (strings); `secrets` appended as a closed `[gmonly]…[/gmonly]` block; caps as
document import (name 120, summary 500, body 60,000, 12 tags, 8 aliases, 12 relations). Warnings are stored with the draft (`checks`) and shown.

### D2. GM-only by default
A Workbench-created entity, quest or fact is **hidden from players** unless the GM turns it on in review (OD-1). The model's `visible_to_players: true` is a
**suggestion** shown in review; under `auto_apply` a new row is always written hidden. Stage time warns on an unclosed `[gmonly]`/`[for=]`/`[reveal=]`.
Drafts, briefs, preferences and asks never reach a player route, the player evidence preview or an export.

### D3. The chat stages drafts with an `nd-draft` block
Like `nd-stats`: ```` ```nd-draft ```` holding one object or an array (≤8) in the D1 shape, or `{"update": 12, …}` for an existing entity. When the answer is
finished the server normalises, checks duplicates, stages each as an `entity` draft in **this** project (operation id `chat-{turn}-{k}`) and replaces the
block with `[[draft:CID|Name|kind|flag]]`. In variant mode nothing is staged until a take is chosen (`choose` already runs `apply_directives`). Chat drafts are
**never applied** by the chat (OD-2). `DRAFT_TEXT` (≈250 tokens) and the creation brief (D4) are added **only** on creation turns: the composer's ✨ Create
toggle, project `ask_mode=creation`, or a creation verb (en: create, make, draft, design, invent, new …; ru: создай, сделай, придумай, нужен/нужна …).

### D4. The creation brief
`world_workbench/create_ctx.rs::brief(db, wid, pid, kind_hint, query, budget_tokens)`: kinds with subtypes; the hinted kind's template fields; top 20 folders
and top 30 tags; up to 40 same-kind names (most relevant first); one example body of that kind (≤1,200 characters); rules headings. Budget 1,500 tokens,
2,500 when `long_io::known_window() ≥ 32k`, never above 5 % of the window.

### D5. Structured generation reuses the import ladder
Entity takes, batches, "make drafts from this text" and field suggestions call `ai_stats::answer::ask_build` with a `Kit` from the `DI/proposal.rs` readers
(or a `{"items": [string]}` reader). One request per take/entity, sequential, temperature `base + 0.15·(k-1)`, later requests told earlier names and labels.
Language follows `i18n::chosen_language(headers)` captured at start unless the brief is written in another language.

### D6. Questions: recommended, "you decide", assume mode, memory, repair
* `"recommended": true` on an option (≤1 per single-choice question); the card preselects it; **Accept recommended** answers everything in one tap.
* Answer item `{"id": …, "decide": true}` → `→ (you decide; say what you chose)`.
* `ask_mode = "assume"`: answer at once, end with an `nd-ask` block of the assumed choices (assumed option recommended); the turn ends `done`; the card
  "Assumed — change any of these" starts a **Revise** continuation only when something changed.
* **Remember** per question → project `prefs` (≤30 lines) → `GM PREFERENCES (decided; do not ask about these)` in prompts; `dedupe` drops matching questions.
* **Repair**: a closed but unparsable or cut-off `nd-ask` block → one non-streamed repair request with `ASK_SCHEMA`; failing that, a quoted list (never raw
  JSON). Prose questions → `ask::scan_prose_questions` (server, used by D0) and `wbAsk.fromProse` (page) → a card.

### D7. Variants of things, not only of text
A variant may carry `draft` (a D1 entity). Tabs then draw an entity card: **Stage this**, **Stage ticked as separate drafts**, **Mix…** (per-field picks, no
model call), **Edit then stage**, **Regenerate this one**, **More like this**. Field variants ("Names ×5", "Summary ×3", "Hook ×3") fill a field.

---

## 3. Items

Each item: **Problem**, **Change**, **Files**, **Tests**, **Acceptance**, **Size** (S ≤ ½ day, M ≤ 1 day, L ≤ 2 days), **Depends on**, `Status: TODO`.

### Pass 1 — unstick "variants with questions", safety, the draft foundation

### WB-01 Variants with questions: one set, one card, "continue from take X" (TOP PRIORITY) (L)
**Problem:** §1.0 (the owner's "stuck" screenshot).
**Change (D0):**
* `ASK`: `VARIANTS_WITH_QUESTIONS_TEXT`; `prompt_text(mode, asks_left, ask_first, inline, requested_variants, wants_questions)` adds it when both are allowed;
  `pub(crate) fn wants_questions(text) -> bool` (en/ru); `pub(crate) fn scan_prose_questions(text) -> Option<(String, Ask)>` (a trailing run of ≥1 lines
  ending in `?`, optionally numbered, with `a)`/`а)`/`-` option lines under them → questions without or with options; the lines are removed from the text);
  `pub(crate) fn clean_label(label, body) -> String` (letter/digit/"Variant|Option|Вариант|Вариант N" → first heading or first line ≤40, else "");
  `take_question(labels) -> Question` (id `take`, multi); `answer_text` handles the `take` answer ("Continue from take B (“…”)" / "Combine takes A and C").
* `TURN`: in `turn_body` move the inline-variant split **before** the ask handling; take the ask from the text outside sections, else from inside each take,
  else from prose (in this order), strip it from where it was, merge with `dedupe`, cap at 4, prepend the `take` question when there are variants, park as
  today (`waiting`, `ai_asks`), saving both `variants` and `ask` on the message and `variants_json` on the turn. `TURN:584`: requested variants keep asking
  when `wants_questions(question) || ask_first` (each take: at most 2 questions, extracted per take as above, merged into one card after the last take).
  `take_label` uses `clean_label`. On answer: when the `take` answer names one take, set `chosen` (as `choose` does, running its directives); the
  continuation history sends the **full** chosen take(s), not `variants_note`.
* Page: `workbench-chat.js` uses `wbVariants.splitInline` while painting a streaming message (no raw `:::`), draws the waiting card **under** the tabs with
  the open tab preselected in the Take question; `wbVariants.tabLabel` shows only the letter when the label is empty or equals the letter
  (`"A"`, `"a"`, `"Variant A"`, `"Вариант 1"` → `"A"`); a chosen take whose content still has prose questions shows **Answer these** (a local card built
  by `wbAsk.fromProse`, its answers sent as a normal message that starts "Continuing from take B: …") and **Continue from this take…** (composer prefill).
**Files:** `ASK`, `TURN`, `static/js/workbench-variants.js`, `static/js/workbench-ask.js`, `static/js/workbench-chat.js`, `static/css/workbench.css`,
`docs/WORKBENCH_BACKGROUND.md`, `docs/WORKBENCH_TOOLS.md`.
**Tests (repro first, then fix):**
* Rust `T/workbench_variants.rs`, mock Studio answers exactly the screenshot's shape:
  `repro_inline_variants_with_prose_questions_end_with_a_card` — answer `"Here are three:\n\n::: variant A\n…\n:::\n\n::: variant B\nText\n\nQuestions:\n1. Who leads the guild?\n2. How dark should it be?\n:::\n\n::: variant C\n…\n:::"`
  → turn `waiting`; message has 3 variants, B's content has no "Questions:"; ask has `take` + 2 questions. (Fails on `02ed590c`: status `done`, no ask.)
  `repro_variants_and_an_ask_block_after_them_are_both_kept` — sections then a valid `nd-ask` → variants split (no `::: variant` in `content`) and the
  card waits. (Fails on `02ed590c`: `content` holds raw `::: variant` lines, no variants.)
  `an_ask_block_inside_a_take_is_lifted_out`; `requested_variants_may_ask_when_the_gm_wants_questions` (Variants 3 + "задай мне вопросы" → the system message
  does not contain "Do not ask the GM questions"; takes with blocks → one merged card); `answering_take_b_continues_from_the_whole_of_b` (the continuation
  request holds B's full text beyond 600 characters and "Continue from take B"; the message's `chosen` is 2); `letter_labels_are_replaced`;
  GM-only refusals unchanged.
* `ASK` unit: `scan_prose_questions` en/ru (numbered with a)/б) options; no false positive on a bullet list without "?"), `clean_label`, `wants_questions`.
* Node `T/workbench_variants.js`: `tabLabel({n:1,label:"A"},0)` → `"A"`, `tabLabel({n:2,label:"B"},1,2)` → `"B ✓"`, `"Вариант 1"` → `"A"`, a real label kept
  (`"A · Harbor feud"`); `splitInline` streaming cases. `T/workbench_ask.js`: `fromProse`.
* Browser `B/wb_variants.test.js`: fake LLM returns the screenshot's answer → tabs `A`/`B`/`C` (or real labels), a card with "Which take…", pick B + answer
  → a continuation starts and finishes; no raw `:::` visible during streaming; **no state stays busy for more than the fake model's time** (the "stuck"
  check: the composer is enabled again and Send works); screenshots at 390 and 1280 px.
**Acceptance:** "give me variants with questions" ends with tabs and one answerable card; one tap picks the take, the answers continue from it; labels never
read `A · A`; nothing shows raw markup.
**Depends on:** none. `Status: DONE` (pass 1; see FORK_STATUS)

### WB-02 GM-only by default for Workbench-created rows (S)
**Problem:** §1.1 Visibility; D2.
**Change:** `apply_change_response` (`WB:727-806`): entity/quest/fact **create** are visible only when `visible_to_players` is a real `true` **and** the project
is not `auto_apply`; otherwise hidden. A string is a suggestion kept in the payload. `stage_change` records `checks.visibility_suggested`. The agent's
observation under `auto_apply` says "applied hidden from players".
**Files:** `WB`, `AGENT`, `docs/WORKBENCH_TOOLS.md`.
**Tests:** `T/world_workbench_apply.rs` `created_rows_are_hidden_unless_the_gm_shows_them` (missing → hidden; `"true"` → hidden; `true` propose-only → visible;
`true` via the auto-apply agent → hidden); adjust `applied_changes_make_normal_rows` if it relied on the old default.
**Acceptance:** no Workbench path creates a player-visible row without an explicit GM action or an explicit bool in a draft the GM applied.
**Depends on:** none. `Status: DONE`

### WB-03 Rule drafts never wipe the world's rules (S)
**Problem:** §1.1 Rule drafts.
**Change:** `("rule","create")` **appends** a section (`## <change title>` when the draft has no heading), saves `before = {"rules_md": old}`; undo restores
it only if the rules still equal what Apply wrote (else 409). `rule` update keeps replace semantics and its drift check.
**Files:** `WB` (`:807-826`, undo `:2944`).
**Tests:** `T/world_workbench_apply.rs` `a_rule_draft_appends_and_undo_restores` (byte-identical), `rule_undo_after_an_edit_is_refused`.
**Acceptance:** apply + undo of any rule draft leaves the rules byte-identical.
**Depends on:** none. `Status: DONE`

### WB-04 One entity-draft normaliser; apply writes aliases, relations, template fields, first revision, provenance note (L)
**Problem:** §1.1 Draft shape, Revision history, Templates; D1.
**Change:**
* New `world_workbench/drafts.rs`: `normalize_entity` per D1 (make `DI/proposal.rs` `one_line`, `clean_body`, the subtype check and `DI/apply.rs` `strings`
  `pub(crate)` instead of copying), `default_kind(db, wid, pid)`.
* `stage_change` for entity create/update stores the cleaned payload and `checks` (new column `checks_json TEXT NOT NULL DEFAULT ''` on `ai_project_changes`,
  `pragma_table_info` check at start-up and at the top of the Workbench routes); `list_changes` returns `checks`.
* Entity create apply, in **one transaction**: the row (with `aliases`, `template_id`, `custom_fields_json`), the **first revision** (source
  `Workbench (<project>)`), a **GM-only entity note** ("Made in the World Workbench, project “P”, chat “C”, change #N. Check it before showing it to players."),
  relations by id / exact name / alias / `norm_name` equality only (never fuzzy; shared writer extracted from `DI/apply.rs` `relate` `:655`), unmatched targets
  listed in the note. Updates accept the same fields; lists are united unless `replace_lists: true`.
**Files:** `world_workbench/drafts.rs` (new), `WB`, `DI/apply.rs`, `DI/proposal.rs`, `entity_history.rs`, `startup.rs` (one `ensure_*` call).
**Tests:** unit in `drafts.rs` (`tags_as_array_or_text`, `string_booleans`, `missing_kind_uses_the_default_and_warns`, `unknown_subtype_dropped_with_warning`,
`fields_only_for_the_template`, `secrets_become_a_closed_gmonly_block`, `russian_text_kept`); `T/world_workbench_apply.rs`
`a_created_entity_has_aliases_relations_fields_a_revision_and_a_gm_note` (player view shows neither the note nor a hidden entity).
**Acceptance:** nothing sent in D1 shape is dropped without a visible warning.
**Depends on:** none. `Status: DONE`

### WB-05 Safe undo: delete an unchanged created entity, refuse after edits (M)
**Problem:** §1.1 Undo.
**Change:** create undo deletes the entity (with its Workbench note and relations) only if `updated_at` is the applied stamp, it has exactly the one revision
Apply made and nothing else is attached; else 409 with reasons. Update undo: 409 with `current` on drift unless `{"force": true}`. Quest/fact create get the
same "unchanged since apply" check. Apply stores what it wrote (in `checks_json.applied`).
**Files:** `WB` (`UndoChange` `:2922-3000`, apply branches).
**Tests:** `T/world_workbench_apply.rs` `undo_deletes_an_untouched_created_entity`, `undo_refuses_after_an_edit_and_says_why`,
`undo_of_an_update_detects_drift_and_force_overrides`.
**Acceptance:** no tombstones; no silent overwrite of GM edits.
**Depends on:** WB-04. `Status: DONE`

### WB-06 Duplicate check at stage time (world and pending drafts) (M)
**Problem:** §1.1 Duplicates.
**Change:** `drafts::dupes` with `DI/dupes.rs` `Index` over the world **plus** this project's pending drafts; stored as `checks.dupes: [{id|change_id, name,
kind, how: exact|alias|normalized|similar|translit, score}]`. The agent's `stage` refuses exact/alias/normalised creates with an observation naming the id and
suggesting an update or `allow_duplicate: true`; HTTP staging only flags.
**Files:** `world_workbench/drafts.rs`, `AGENT` (`:275-309`), `DI/dupes.rs` (visibility).
**Tests:** unit `dupes_find_exact_alias_translit` (Иван Петров vs Ivan Petrov → hint); `T/world_workbench_agent.rs` `the_agent_is_told_about_an_existing_entity`;
`T/world_workbench_apply.rs` `a_staged_draft_carries_its_duplicates`.
**Acceptance:** every entity draft shows likely duplicates before Apply.
**Depends on:** WB-04. `Status: DONE`

### WB-07 Draft editing, retarget-as-merge, apply-many with a report (M)
**Problem:** §1.1 Review.
**Change:** GM-only routes: `POST …/changes/{cid}/edit {payload}` (draft only; revalidates; `edited: true`; re-runs dupes); `POST …/changes/{cid}/retarget
{target_id, strategy: fill|append|replace, confirm_replace?}` (create → update with `DI/apply.rs` `merge_plan` semantics, never blanking a field);
`POST …/changes/apply-many {ids}` (≤100, per-id `{id, ok, status, detail, ref}`).
**Files:** `WB`, `world_workbench/drafts.rs`, `DI/apply.rs`, `docs/API_REFERENCE.md`.
**Tests:** `T/world_workbench_apply.rs` `editing_a_draft_revalidates_it` (player 403, signed out 401, applied → 409), `retarget_turns_a_create_into_a_merge`,
`apply_many_reports_each_result`.
**Acceptance:** the GM can fix or merge a draft in the Workbench; every failure is reported.
**Depends on:** WB-04, WB-06. `Status: DONE`

### WB-08 Pure JS draft helpers `static/js/workbench-drafts.js` (M)
**Change:** `wbDrafts` (UMD): `fieldsFor(kind, template)`, `cardModel(change)` (badges for visibility, dupes `how` in words, warnings, edited),
`groupChanges(list)` (Waiting by kind / batch; Applied; Errors), `diffLines`, `mix(variants, picks)`, `payloadFromForm`; one `esc`.
**Files:** `static/js/workbench-drafts.js` (new), `T/workbench_drafts.js`.
**Tests:** Node: grouping, badges, `mix`, Cyrillic, escaping.
**Acceptance:** helpers covered, no DOM access.
**Depends on:** none. `Status: DONE`

### WB-09 Drafts & Changes review that works on a phone (M)
**Problem:** §1.1 Review.
**Change:** rebuild `loadProjectChanges` (`workbench-panels.js:706-785`) on `wbDrafts`: grouped cards; editable form (name, kind, subtype, summary, body, tags,
aliases, folder, visibility switch default off, relations) with Save / Apply / Discard; dupes badges with **Merge into #id instead** and **Keep as new**; diff
for updates; sticky bar "Apply ticked / Discard ticked" via `apply-many` with per-row results; Undo asks before `force`. No `max-height:150px`; ≤600 px full
height, ≥44 px targets. Keep `#project-change-list`.
**Files:** `static/js/workbench-panels.js`, `assets/templates/workbench/_panels.html`, `assets/templates/workbench.html`, `static/css/workbench.css`,
`T/workbench_layout.js`.
**Tests:** `B/wb_drafts.test.js` (edit, dupes badge, merge with diff, a drift error row, screenshots 390×844 and 1280×800); layout rules in Node.
**Acceptance:** at phone width the GM can read, edit, merge and apply ten drafts and sees every error.
**Depends on:** WB-07, WB-08. `Status: DONE`

### WB-10 Docs and status for pass 1 (S)
`docs/WORKBENCH_BACKGROUND.md` (variants with questions), `docs/WORKBENCH_TOOLS.md`, `docs/API_REFERENCE.md`, `docs/FORK_STATUS.md` (done, deviations, not
verified). **Depends on:** the pass's items. `Status: DONE`

### Pass 1 additions (owner feedback after the "stuck" report)

The owner said: the questions were really good, but (a) after the question card they could not answer and the chat stopped working, and (b) the entity text
the AI wrote was not usable (raw `**` artifacts, `[Proposed]`, `[S1]` chips, "What it is / Where it sits / Core function", quoted evidence).

### WB-28 Paste-ready entity text (L)
**Problem:** the AI writes analysis, not text the GM can paste into an entity. Example that failed: "How it is **[Proposed]** to operate:**", "The evidence [S1] states ...".
**Change:** (1) **Paste-ready mode**: composer button/toggle "Write as entity text" plus auto-detect when the GM asks to write/describe/draft an entity (en/ru,
pure `wants_entity_text(text)`); a prompt block `PASTE_READY_TEXT` that demands clean prose in the world's voice and in the language of the GM's request, no
citation chips, no bracket labels, no meta commentary, no headings unless the template uses them, and output per field (name, summary, description, other template
fields if asked) in `nd-text` fenced blocks `field: <name>`; open questions and uncertain parts go to a final "Notes for you (not part of the text)" block.
The page renders each block with **Copy** and **Put into…** (existing entity, or "New entity" -> a staged GM-only draft). (2) **Server-side cleanup**
`world_workbench/paste.rs::clean_paste_text` strips leaked markers (stray `**`, `[Proposed]`/`[Open]`/`[S1]`-style tags, evidence chip syntax `[[...]]`) from
paste-ready blocks; the same helper exists in JS (`wbPaste.clean`). (3) Works with variants/questions: each variant is paste-ready; questions first when answers are needed.
**Files:** `world_workbench/paste.rs` (new), `TURN`, `ASK`, `static/js/workbench-paste.js` (new), `static/js/workbench-chat.js`, `static/css/workbench.css`, docs.
**Tests:** Rust unit built from the exact failing Arena/Lattis text, Rust turn test, Node `T/workbench_paste.js`, browser at 390 px and desktop.
**Acceptance:** an entity request yields blocks that paste cleanly; no marker leaks.
**Depends on:** WB-01, WB-04. `Status: DONE`

### WB-29 The chat never wedges after a question card (M)
**Problem:** after the question card the owner could not answer and the chat stopped working.
**Change:** investigate turn parking (`waiting`), reload, a new message while a card is open, the answer route, Stop, the restart sweep. Guarantee: a pending question
can always be answered, skipped or dismissed ("Skip these, just continue"); a new message supersedes an open card cleanly; the composer is never disabled forever.
**Files:** `TURN`, `ASK`, `WB`, `static/js/workbench-chat.js`, `static/js/workbench-ask.js`.
**Tests:** Rust repro tests for each path; browser at 390 px (card open, new message sent, composer enabled; reload with a card; Stop).
**Acceptance:** no path leaves the chat unusable.
**Depends on:** WB-01. `Status: DONE`

### Pass 2 — creating from the chat

### WB-11 The creation brief (`create_ctx.rs`) (M)
**Change:** `brief(...)` and `kind_hint_of(text)` (en/ru: npc/нпс/персонаж → character, город/таверна → location, монстр → creature …; custom kinds by name);
sections KINDS, FIELDS, FOLDERS, TAGS, NAMES OF THIS KIND, EXAMPLE, RULES HEADINGS, trimmed to budget (`long_io::est`); Campaign Summary excluded.
**Files:** `world_workbench/create_ctx.rs` (new), `WB` (`mod`).
**Tests:** unit `the_brief_fits_its_budget` (200 entities), `kind_hint_reads_russian`, `campaign_summary_is_not_an_example`, `a_custom_kind_is_listed`.
**Acceptance:** deterministic brief ≤ budget for any world size.
**Depends on:** none. `Status: DONE`

### WB-12 The `nd-draft` chat block and the ✨ Create toggle (L)
**Change:** `TOOLS` `DRAFT_TEXT`; `apply_directives` handles closed ```` ```nd-draft ```` fences (lenient via `ai_stats::answer::parse_lenient_with`; object,
array, `items`, `entities`), stages through `stage_change` (op id `chat-{tid}-{k}`), replaces with `[[draft:CID|Name|kind|dup]]` or `[draft not staged:
reason]` (≤8 entities, ≤3 blocks). `TURN`: `Req.create`; set from the `create` flag, `ask_mode == "creation"` or `is_creation_request(text)` (en/ru); adds
`DRAFT_TEXT` + `brief` only then. Variant mode: staged on choose. A regenerated answer discards its predecessor's still-draft changes. Page: **✨ Create**
toggle (one message, `aria-pressed`, optional kind select).
**Files:** `TOOLS`, `TURN`, `create_ctx.rs`, `assets/templates/workbench.html`, `static/js/workbench-chat.js`, `static/js/workbench-turn.js`.
**Tests:** `T/workbench_turns.rs` `a_draft_block_stages_entities_and_becomes_chips`, `draft_text_is_only_sent_for_creation_turns` ("создай нового торговца" →
sent), `variant_mode_stages_only_the_chosen_variant`, `a_regenerated_answer_discards_its_old_drafts`, `a_broken_draft_block_says_why`,
`auto_apply_does_not_apply_chat_drafts`; unit `is_creation_request` en/ru.
**Acceptance:** "Create a dwarven smith for Ironhold" ends with a staged, GM-only, dupe-checked draft one tap from Apply.
**Depends on:** WB-04, WB-06, WB-11. `Status: DONE`

### WB-13 Draft chips, and "Make drafts from this" without the agent (M)
**Change:** `workbench-markdown.js` renders `[[draft:…]]` chips (Review / Apply / Discard, dupe badge, result on the chip). Route
`POST /api/ai/projects/{pid}/drafts/from-text {text ≤20,000, kinds?, default_kind?}`: one ladder extraction with the brief → staged drafts with dupes →
`{ok, staged, skipped}`. "Draft from this" becomes **Make drafts from this**; the agent path stays as **Give to the agent…**.
**Files:** `static/js/workbench-markdown.js`, `static/js/workbench-chat.js`, `WB`, `world_workbench/drafts.rs`.
**Tests:** `T/world_workbench.rs` `drafts_from_text_stages_what_the_model_found` (player 403, signed out 401), `drafts_from_text_survives_plain_mode`; Node chip
rendering and escaping.
**Acceptance:** a prose answer becomes drafts in one request.
**Depends on:** WB-04, WB-06, WB-11. `Status: DONE`

### WB-14 The agent learns the draft shape; `stage_many` (M)
**Change:** `agent_system` gets the D1 fields and a ≤800-token brief; action `stage_many {drafts: [≤10]}` with one observation line each; warnings in
observations.
**Files:** `AGENT`, `TOOLS`.
**Tests:** `T/world_workbench_agent.rs` `stage_many_stages_a_batch_in_one_step` (one exact duplicate refused), `the_agent_sees_the_draft_shape`.
**Acceptance:** "Missing pages" stages 10+ drafts within the step budget.
**Depends on:** WB-04, WB-06, WB-11. `Status: DONE`

### WB-15 Docs, status, browser check for pass 2 (S)
Docs for `nd-draft`, ✨ Create, chips, from-text; `B/wb_drafts.test.js` adds "chat makes a draft chip, Apply from the chip". **Depends on:** the pass's items.
`Status: DONE`

### Pass 3 — better questions, variants of entities and fields

### WB-16 Questions: recommended option, "you decide", Accept recommended (M)
**Change:** `Opt.recommended` (≤1 per single question), in `ASK_SCHEMA` and `ASK_TEXT` ("mark the option you would pick; ask only questions whose answer
changes the result"); `AnswerItem.decide`; `{"accept_recommended": true}` on the answer route and `AnswerJob`. Card: "★" preselected, **You decide** chip,
**Accept recommended** first on a phone. The WB-01 `take` question's recommended option is the open tab.
**Files:** `ASK`, `TURN`, `WB`, `static/js/workbench-ask.js`, `static/js/workbench-chat.js`, `static/css/workbench.css`.
**Tests:** `ASK` unit `recommended_is_kept_once_per_single_question`, `decide_is_a_valid_answer`; `T/workbench_ask.rs`
`accept_recommended_answers_everything`; `T/workbench_agent_ask.rs` same for a job; Node card tests.
**Acceptance:** a 3-question card is answered with one tap.
**Depends on:** WB-01. `Status: DONE`

### WB-17 Questions survive small models: repair and cut-off blocks (M)
**Change:** after the answer (`TURN:671`, `:707`): a closed but unparsable block, or a block left open at the end, → one repair request
(`generate_chat_format` + `ASK_SCHEMA`, ≤600 tokens, lowest thinking); failure → `quoted_list` of lines found by `scan_prose_questions` (never raw JSON).
**Files:** `TURN`, `ASK`.
**Tests:** `T/workbench_ask.rs` `a_broken_ask_block_is_repaired`, `an_unrepairable_block_becomes_a_quoted_list` (no `{` in the saved content),
`a_cut_off_ask_is_repaired`.
**Acceptance:** the GM never sees raw `nd-ask` JSON.
**Depends on:** WB-01 (`scan_prose_questions`). `Status: DONE`

### WB-18 Remembered choices per project (M)
**Change:** `prefs` in `wb-settings` (≤30 × ≤200, 422 otherwise); `remember: [ids]` on the answer route; `GM PREFERENCES …` in chat, agent and stats prompts;
`dedupe` drops matching questions; a "Remembered choices" textarea; a "Remember" tick per question.
**Files:** `settings.rs`, `ASK`, `TURN`, `AGENT`, `ai_stats/prompt.rs`, `assets/templates/workbench.html`, `static/js/workbench-sampling.js`,
`static/js/workbench-ask.js`.
**Tests:** `T/workbench_ask.rs` `a_remembered_answer_reaches_the_next_chat`, `a_remembered_question_is_not_asked_again`, `prefs_are_validated`; player 403.
**Acceptance:** "Tone: grim" remembered once is never asked again in that project.
**Depends on:** none. `Status: DONE`

### WB-19 Prose questions on the page: `wbAsk.fromProse` everywhere (S)
**Change:** the WB-01 "Answer these" card for chosen takes, generalised: any finished assistant message (not only variants) whose last paragraph holds
questions gets **Answer as a card**; answers are sent as a normal message (`wbAsk.proseAnswerText`).
**Files:** `static/js/workbench-ask.js`, `static/js/workbench-chat.js`.
**Tests:** Node `fromProse`/`proseAnswerText` (en/ru, no false positives); browser: a prose-question answer shows the button and sends.
**Acceptance:** prose questions can always be answered with taps.
**Depends on:** WB-01. `Status: DONE`

### WB-20 Entity variants: takes of one entity as cards (L)
**Change:** a creation turn with `variants > 1` (✨ Create "Takes: 1-4", default 3, OD-7) runs `variants_sequential` with a **structured** request per take
(ladder + brief + "clearly different from: <earlier names>; do not reuse these names"); each variant `{n, label, draft, content, state, ms, sampling, source:
"create"}`. Routes `POST …/turns/{tid}/variants/stage {picks, edits?}` and `…/variants/mix {fields: {field: n}}`. Page: entity cards in tabs with Stage this,
Stage ticked as separate drafts, Mix… (per-field A/B/C grid), Edit then stage. WB-01's take-question works here too (questions about the entity after the
takes).
**Files:** `TURN`, `WB`, `world_workbench/drafts.rs`, `static/js/workbench-chat.js`, `static/js/workbench-drafts.js`, `static/css/workbench.css`.
**Tests:** `T/workbench_variants.rs` `three_entity_takes_are_cards_with_different_names`, `staging_two_takes_makes_two_drafts`,
`mix_builds_one_draft_from_three_takes`, `a_failed_take_does_not_stop_the_others`; GM-only refusals; Node; browser screenshot at 390 px.
**Acceptance:** "3 versions of the harbour master" → three cards; stage one, two, or a mix, with dupes shown.
**Depends on:** WB-01, WB-08, WB-12. `Status: DONE`

### WB-21 Field variants: names ×5, summary ×3, hook ×3 (M)
**Change:** `POST /api/ai/projects/{pid}/suggest {field: name|summary|hook|title|motto, kind, draft, n, style?: ""|latin|cyrillic|both}` → one structured call;
names checked against the world (exact/alias removed, translit marked). "✨" chips on draft and take cards fill the field.
**Files:** `WB`, `world_workbench/drafts.rs`, `static/js/workbench-drafts.js`, `static/js/workbench-panels.js`.
**Tests:** `T/world_workbench.rs` `name_suggestions_skip_existing_names`, `suggest_refuses_bad_fields`, player 403; Node chips.
**Acceptance:** five fresh names in one tap.
**Depends on:** WB-04, WB-06, WB-11. `Status: DONE`

### WB-22 Assume mode (M)
**Change:** `ask_mode = "assume"` (`ASSUME_TEXT`); the ask is stored `status='assumed'`, attached as `assumed`, the turn ends `done`, rounds not consumed;
answering with changes → continuation "Revise your last answer with these changes: …"; unchanged → 200, no turn; a new message leaves it as it is. Page:
collapsed "Assumed: … — change".
**Files:** `settings.rs`, `ASK`, `TURN`, `static/js/workbench-ask.js`, `static/js/workbench-chat.js`, `assets/templates/workbench.html`.
**Tests:** `T/workbench_ask.rs` `assume_mode_answers_and_attaches_assumptions`, `revising_an_assumption_continues`, `unchanged_assumptions_start_nothing`,
`assume_mode_never_waits_after_a_restart_sweep`; Node.
**Acceptance:** an immediate answer whose 2-3 key choices are one tap to change.
**Depends on:** WB-16. `Status: DONE`

### WB-23 Docs and status for pass 3 (S)
**Depends on:** the pass's items. `Status: DONE`

### Pass 3 additions: better questions

The owner said the questions are already really good and asked to make them even better. These items extend WB-16..WB-19 and WB-22; each is one Sonnet executor
item. Not implemented in pass 1. Nothing here has been tried against a real model.

### WB-30 Do not ask what the world already answers (M)
**Problem:** the model sometimes asks things the lore states (the faction's leader, the town's tone).
**Change:** before parking a card, a cheap non-model check (`ask::answered_by_world(db, wid, pid, &Question)`): option labels and key words of the question are matched against the
project's evidence passages and entity names/aliases (`DI/dupes.rs` normalisation); a question whose single option label or free-text key is stated in the evidence is removed
and listed in `ask.assumed_from_lore: [{question, answer, source}]`. The card shows a collapsed "Taken from your world: ..." line. If every question is removed the turn continues
without a card (one follow-up request with the assumptions).
**Files:** `ASK`, `TURN`, `static/js/workbench-ask.js`, `static/css/workbench.css`.
**Tests:** Rust unit (a question whose answer is in the evidence is dropped; one that is not is kept; Russian); `T/workbench_ask.rs` `a_question_the_lore_answers_is_not_asked`; Node card line.
**Acceptance:** no question is asked whose answer is a plain fact in the sources; the GM sees what was assumed.
**Depends on:** WB-01. `Status: DONE`

### WB-31 Fewer, sharper, ordered questions with "why I ask" (M)
**Change:** `MAX_QUESTIONS` stays 4 on the wire for old data but new prompts ask for at most 5 ordered by importance (OD-15 decides 4 or 5); `Question.why` (one line, ≤120) and
`Question.optional` (bool); the card shows main questions first and the rest under "Optional" (collapsed on a phone); `ASK_TEXT` says "the biggest design fork first; mark minor
ones optional; give a one-line why". Optional questions need no answer (validate accepts them empty -> "(your choice)").
**Files:** `ASK`, `static/js/workbench-ask.js`, `static/css/workbench.css`.
**Tests:** unit `why_and_optional_are_kept`, `optional_questions_may_stay_empty`; Node card order; browser 390 px.
**Acceptance:** a card shows the 1-2 important questions open and the rest folded.
**Depends on:** WB-16. `Status: DONE`

### WB-32 Options from the world itself (M)
**Change:** `ASK_TEXT` + the creation brief (WB-11) tell the model to offer existing NPCs/locations/factions/races as options plus "a new one"; server `ask::ground_options(db, wid, &mut Ask)` marks an option `entity_id` when its label equals an entity name/alias (exact or normalised), so the card shows a small kind badge and a link. Free text stays; the recommended option stays (WB-16).
**Files:** `ASK`, `TURN`, `static/js/workbench-ask.js`.
**Tests:** unit `options_matching_entities_get_an_id`; GM-only: a GM-only entity badge never reaches a player route (cards are GM-only; explicit refusal test).
**Acceptance:** "Which faction is behind it?" lists the world's factions, each tappable.
**Depends on:** WB-11, WB-16. `Status: DONE`

### WB-33 Round 2 of 2: dependent follow-ups with a hard stop (M)
**Change:** the card shows "Round 1 of N" from `round` and `max_asks`; the continuation prompt gets "Ask a second round only about what these answers opened up; at most 2 questions"; after the last round the server uses `FOLLOWUP_ENOUGH_ASKS` as today (already a hard stop).
**Files:** `ASK`, `TURN`, `static/js/workbench-ask.js`.
**Tests:** `T/workbench_ask.rs` `the_second_round_is_marked_and_the_third_is_refused`; Node label.
**Acceptance:** the GM always sees which round it is and never gets a third.
**Depends on:** WB-01. `Status: DONE`

### WB-34 Change my answer (M)
**Change:** an answered card gets "Change answers": `POST …/turns/{tid}/answer/change {answers}` starts a continuation "Revise your last answer: these answers changed: ... keep everything else" (like WB-22 Revise), superseding the earlier continuation message; only when something really changed (else 200, no turn).
**Files:** `TURN`, `WB` (route line), `static/js/workbench-chat.js`, `static/js/workbench-ask.js`.
**Tests:** `T/workbench_ask.rs` `changing_an_answer_revises_the_last_answer`, `an_unchanged_answer_starts_nothing`; player 403, signed out 401.
**Acceptance:** one changed choice regenerates the answer without re-asking.
**Depends on:** WB-22. `Status: DONE`

### WB-35 "Here is what I understood" confirmation (M)
**Change:** on creation turns (OD-16, default on for ✨ Create) after answers the model first writes a 3-5 line summary of what it understood and stops with a one-option card "Looks right / Change something"; "Looks right" continues to the entity text. Server: `kind: "confirm"` ask (not counted in rounds).
**Files:** `ASK`, `TURN`, `static/js/workbench-ask.js`.
**Tests:** `T/workbench_ask.rs` `a_confirm_card_does_not_use_a_round`; Node.
**Acceptance:** the GM confirms the understanding before the entity text is written.
**Depends on:** WB-12, WB-16. `Status: DONE`

### WB-36 Question quality self-check for small models (S)
**Change:** pure `ask::quality(&mut Ask, lang)`: drop duplicates (existing `dedupe`), turn yes/no questions into two options "Yes"/"No" with recommended, trim options to 60 characters, drop questions whose script (Latin/Cyrillic) differs from the GM's request language, cap options at 4. Report counts in the logs only (no text).
**Files:** `ASK`, `TURN`.
**Tests:** unit for each rule (ru/en).
**Acceptance:** a card never shows an English question to a Russian request or a bare yes/no without buttons.
**Depends on:** WB-01. `Status: DONE`

### WB-37 Question templates per kind (S)
**Change:** `create_ctx::question_hints(kind)` (character, location, faction, item, quest; en/ru) appended to `ASK_CREATION_TEXT` ("for a character: role, allegiance, secret; for a location: ..."); ≤120 tokens.
**Files:** `world_workbench/create_ctx.rs` (or `ASK` until WB-11 exists), `ASK`.
**Tests:** unit `each_kind_has_hints`, `an_unknown_kind_has_none`.
**Acceptance:** questions fit the kind being made.
**Depends on:** WB-11. `Status: DONE`

### WB-38 Phone and voice friendly cards (S)
**Change:** option targets ≥48 px, one question per screen on ≤480 px with Back/Next and a progress dot row, sticky "Send answers" bar; a microphone button in each free-text field using the existing dictation stack (`ndDictation.attach`).
**Files:** `static/js/workbench-ask.js`, `static/js/workbench-chat.js`, `static/css/workbench.css`.
**Tests:** Node (step model: next/back/validate per step); browser 390 px screenshot and a dictation-button presence check.
**Acceptance:** a 4-question card is answerable one-handed.
**Depends on:** WB-29. `Status: DONE`

### WB-39 Remember "always" answers (S)
**Change:** extends WB-18: a "Always" tick per question stores the preference (tone, language of names, ...) and the prompt says "decided; do not ask"; a small list of remembered choices in the project settings with delete.
**Files:** as WB-18.
**Tests:** as WB-18 plus `a_remembered_choice_can_be_deleted`.
**Acceptance:** "grim tone" is asked once.
**Depends on:** WB-18. `Status: DONE`

### WB-40 Which questions get skipped (S)
**Change:** counters (local, in `ai_asks.answers_json`: skipped / "you decide" / answered per question header) and a read-only GM-only route `GET /api/ai/projects/{pid}/ask-stats` returning counts per header; no question text beyond the header, no logging of prompts. Used only to tune the prompts by hand.
**Files:** `ASK`, `WB` (route line), docs.
**Tests:** `T/workbench_ask.rs` `ask_stats_count_skips`; player 403, signed out 401, other world 404.
**Acceptance:** the owner can see which question types are always skipped.
**Depends on:** WB-16. `Status: DONE`

**Owner decisions for these items (recommended default is implemented):**

| Id | Question | Recommended default |
|---|---|---|
| OD-15 | Maximum questions per card. | 5 with the last ones optional; 4 required at most. |
| OD-16 | "Here is what I understood" confirmation. | On for ✨ Create turns, off in plain chat. |
| OD-17 | Questions taken from the lore: hide or show? | Hidden from the card, listed in a collapsed "Taken from your world" line. |
| OD-18 | Collected skip statistics. | Counts per question header only, per project, GM-only. |

### Pass 4 — batch, compare, consistency, phone

### WB-24 Batch creation as a detached job (L)
**Change:** playbook `create_batch {brief, kind, count 1-12, folder?, tags?}`: one structured request per entity with earlier names; each staged at once
(`checks.batch = jid`); progress, cancel between items, Continue skips done; `'create_batch'` added to the sweep list `startup.rs:1835`; Drafts tab groups by
batch; "Make several…" in the ✨ Create menu.
**Files:** `world_workbench/batch.rs` (new), `WB`, `startup.rs`, `static/js/workbench-panels.js`, `static/js/workbench-drafts.js`.
**Tests:** `T/workbench_batch.rs` `a_batch_stages_one_draft_per_item_with_distinct_names`, `cancel_stops_between_items`,
`a_restart_marks_a_running_batch_interrupted`, `continue_skips_done_items`, GM-only refusals.
**Acceptance:** six drafts from one request, cancellable, surviving page close.
**Depends on:** WB-04, WB-06, WB-09, WB-11. `Status: DONE`

### WB-25 Compare, diff and edit variants; hint presets (M)
**Change:** `wbVariants.diffWords` (Cyrillic-safe); **Compare** (two columns ≥900 px; scroll-snap panels on a phone); `choose` accepts edited `content`
(≤60,000, `edited: true`; its directives run); hint presets in the Variants select sent as `variant_hints` (OD-9).
**Files:** `static/js/workbench-variants.js`, `static/js/workbench-chat.js`, `TURN`, `static/css/workbench.css`, `assets/templates/workbench.html`.
**Tests:** Node `diffWords`; `T/workbench_variants.rs` `choosing_with_an_edit_keeps_the_edit`, `an_edit_that_is_too_long_is_refused`; browser compare
screenshots.
**Acceptance:** the GM sees what differs and polishes a take before using it.
**Depends on:** WB-01. `Status: DONE`

### WB-26 Lore consistency check for drafts (M)
**Change:** stage-time `checks.lore` without a model (unknown capitalised names, unresolved relations, unclosed hiding blocks); a **Check against the world**
button (one ladder call over 8 evidence passages, contradictions `[{claim, passage_label, quote}]`, quotes not in the passage dropped).
**Files:** `world_workbench/drafts.rs`, `WB` (`POST …/changes/{cid}/check`), `static/js/workbench-panels.js`.
**Tests:** unit `unknown_names_are_listed` (en/ru); `T/world_workbench.rs` `checking_a_draft_quotes_real_passages`; GM-only refusals.
**Acceptance:** before Apply the GM sees new names and conflicts.
**Depends on:** WB-04, WB-09. `Status: DONE`

### WB-27 Phone pass, screenshots, real-model checklist, docs (S-M)
**Change:** 390×844 and 360×740 checks of every new view (cards, bulk bar, chips, ✨ Create, take cards and Mix grid, take-question card, Accept recommended,
assumed card, suggestion chips, compare); ≥44 px targets, no horizontal scroll, `aria-live` on apply results, ru rows in the i18n table. A **real-model
checklist** in `docs/WORKBENCH_BACKGROUND.md` for the owner's next local session (restored copy of the world only): does Inkling 2 Mini / Qwen3.8 27B put
the `nd-ask` block after the takes, write valid `nd-draft`, honour `recommended`, give three distinct takes; how often repair runs. FORK_STATUS.
**Files:** `static/css/workbench.css`, `T/workbench_layout.js`, `B/wb_*.test.js`, the i18n table, docs.
**Depends on:** WB-01, WB-09, WB-16, WB-20, WB-22, WB-25. `Status: DONE`

### WB-41 Arena-style structured entity text (M)
**Change:** paste-ready text (`nd-text`, WB-28) is written as structured markdown made for the entity page renderer: per-kind skeletons (character, location, faction,
item, creature, quest, event, rule/lore) as named constants in `paste.rs`, injected only on paste-ready turns; name plain, summary 1-2 plain sentences, description
markdown. A Format choice (Structured / Plain prose / Short). The cleaner keeps headings, lists, tables, links and strips `[Proposed]`, `[S1]`, `[Open]` and unpaired `**`.
The block shows the text rendered by `POST …/render-md` (the same `render_md` + name auto-linking as the entity page); "Show markdown" shows the raw text; Copy copies
the raw markdown; "Put into…" stages it unchanged.
**Files:** `world_workbench/paste.rs`, `world_workbench.rs` (`render-md`), `static/js/workbench-{paste,markdown,chat}.js`, `workbench.css`, tests `workbench_variants.rs`,
`workbench_entity_text.rs`, `workbench_paste.js`, `B/wb_entity_text.test.js`. `Status: DONE`

### WB-42 Creativity, length (to 10,000 words), persistent composer options, long text job (L)
**Change:** (1) creativity levels (Stick to the lore / Fill small gaps (default) / Be inventive / Wild) as prompt blocks plus a temperature nudge that never overrides explicit
sampling; (2) length target 10..10,000 words, estimate in words, tokens and share of the window (tokens-per-word are named ASSUMPTIONS in `tune.rs`), `max_tokens`
from the estimate, Shorter / Longer / Continue writing on the answer, and for long targets a choice of *in one go* or *section by section* (`longtext.rs`: outline,
then one request per section told the outline and a running summary, one growing GM-only draft, cancel, continue after a restart); (3) all controls next to
✍ / ❓; (4) BUG: the toolbar options no longer reset after each message: they are state per project (`wb_settings_json.composer`) with a browser copy, and "Reset options".
**Files:** `world_workbench/{tune,longtext,settings,turn}.rs`, `static/js/workbench-{options,long,chat,batch,panels}.js`, template, tests `workbench_longtext.rs`,
`workbench_entity_text.rs`, `workbench_options.js`, `B/wb_options.test.js`. `Status: DONE`

---

## 4. Passes for Sonnet executors (in this order)

| Pass | Items | Theme |
|---|---|---|
| **1** | WB-01 .. WB-10, then WB-28, WB-29 | Unstick "variants with questions" (owner report), privacy default, rules data loss, safe undo, one draft shape, dupes, editable phone review. |
| **2** | WB-11, WB-12, WB-13, WB-14, WB-15 | Creating from the chat: brief, `nd-draft` + ✨ Create, chips, "Make drafts from this", agent `stage_many`. |
| **3** | WB-16, WB-17, WB-18, WB-19, WB-20, WB-21, WB-22, WB-23 | Questions (recommended, decide, repair, memory, prose cards, assume) and variants of entities and fields. |
| **4** | WB-24, WB-25, WB-26, WB-27 | Batch job, compare/edit variants, lore checks, phone pass, real-model checklist. |

If pass 1 is too large for one executor, WB-01 alone goes first and is pushed before the rest.

Execution rules: those of `docs/AI_STATS_AND_QUESTIONS_PLAN.md` §4 (branch `claude/github-repos-review-nett3f` only, fetch + merge first, never `main`,
explicit-path commits, one "Plan status: WB-xx DONE/SKIPPED" commit per item editing only this file, targeted tests only, `df -h /` before cargo, temporary
databases for browser tests, two attempts then SKIPPED, additive schema with `pragma_table_info`, GM-only routes with player/signed-out tests, no logging of
entity text or prompts, honest "not verified" notes, never decide an owner decision). Commit trailers as the executor's own session gives them. Shared files
(`lib.rs`, `startup.rs`, `world_workbench.rs`): small, local edits; new logic in new modules (`drafts.rs`, `create_ctx.rs`, `batch.rs`).

---

## 5. OWNER DECISIONS (the executor implements the recommended default or skips)

| Id | Question | Recommended default |
|---|---|---|
| OD-1 | Visibility of AI-created entities, quests and facts. | **GM-only always**; the GM switches each on in review, also under auto-apply. (WB-02) |
| OD-2 | Should `nd-draft` blocks stage drafts automatically? Should auto-apply apply them? | Stage automatically; **never** auto-apply chat drafts. |
| OD-3 | Default ask mode for new projects and ✨ Create turns. | New projects `when_needed`, `max_asks` 2. ✨ Create uses **assume** unless "Ask me first" is on. |
| OD-4 | Undo of a created entity edited after Apply. | Refuse with the reason; no tombstones. |
| OD-5 | Scope of remembered choices. | Per project. |
| OD-6 | Batch limits. | 12 per batch job, one batch per project at a time; `stage_many` ≤10. |
| OD-7 | Takes by default in ✨ Create. | 3 (≈3× the time on a 16 GB GPU, said before starting). Plain chat stays 1. |
| OD-8 | Rule drafts. | Append as a section; replacing the rules only as an `update` draft with its drift check. |
| OD-9 | Variant hint presets. | "Different approaches" (default), "Safe / bold / strange", "Short / medium / detailed", "Serious / funny". |
| OD-10 | Model lore check: automatic or a button? | Button; the no-model checks run on every draft. |
| OD-11 | Provenance on created entities. | One GM-only entity note; nothing in the body. |
| OD-12 | Language of generated names. | The brief's language, else the UI language; chips can offer Latin / Cyrillic / both. Translit duplicates are hints. |
| OD-13 | Default kind when the model gives none. | The project's default kind, else `character`, with a warning. |
| OD-14 | "Variants with questions": should picking a take on the card be multi (combine) by default? | Yes, multi; one tick = continue from that take, two or more = combine. |

---

## 6. Risks

* **Small-model reliability.** Inkling 2 Mini may still put questions inside a take, break the `nd-ask` JSON, or ignore `recommended`. Mitigations: WB-01
  lifts questions from anywhere (outside, inside a take, or prose), WB-17 repairs blocks, structured generation uses the three-try import ladder, and
  everything lands as a reviewable draft. None of this is verified against a real model; WB-27 gives the owner a checklist.
* **Context budget (60-70k, 16 GB).** Tool text is already ≈1k tokens; creation text and the brief are added only on creation turns and capped; takes,
  batches and suggestions are sequential single requests; preferences ≤30 short lines; the continuation after a take sends the full chosen take(s) only.
* **Privacy (GM-only never to player output).** New rows default hidden; secrets in closed `[gmonly]`; provenance is a GM-only note; drafts, briefs, asks,
  takes and preferences live only in GM-only tables and routes, never in player pages, the player evidence preview or player exports. Every new route has
  refusal tests.
* **Data safety.** WB-03 and WB-05 remove silent-loss paths, proven by byte-identical tests; real-data checks only on restored copies.
* **Merge pressure** on the 3,800-line `world_workbench.rs`: new modules, only route lines and calls in the big file.
* **Phone.** Every new view has a 390 px screenshot test; the review list and the variants-with-questions card are rebuilt in pass 1.
