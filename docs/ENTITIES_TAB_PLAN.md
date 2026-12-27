# Plan: the "Entities" tab of the World Workbench

Status: **passes 1 to 4 done (2026-12-27); tested against a scripted Studio only.** Written against `166b9d4f`. Items are `ET-nn`; tick them here and in `docs/FORK_STATUS.md` as they land.

The owner asked for an "Entities" tab in the Workbench where new entities are created, specialised in this, with the help of AI (questions, recommendations, other).

**In one paragraph.** One tab makes **one entity at a time**. A rough idea goes in; the AI asks up to three clickable questions; it recommends a kind, names, connections,
hooks and gaps; it writes a draft into a form with every field of an entity; each field has its own AI help; a preview shows the entity page; **Create** writes exactly one
entity, hidden from players. Every AI step can be skipped, stopped or retried, and with no AI the same form still works. The work in progress lives on the server, so a reload,
a locked phone or a restart loses nothing.

## 0. Rules for the executor

1. Read `CLAUDE.md`. Rust only, templates in `assets/`, a Rust test for every route and behaviour, never the owner's live data.
2. Do the passes in order. Each ends with its tests green, one commit, and a `docs/FORK_STATUS.md` line. A pass is usable on its own.
3. Reuse what section 1 lists. Do not write a second question card, answer ladder, duplicate check, lore check, Markdown renderer or create path.
4. Nothing blocks on the owner: section 8 has a default for every open question. Use it.
5. Line numbers are from `166b9d4f` and will drift; search for the names.
6. Section 7 (optional extras) is **not** part of the job unless the owner says so.

## 1. What exists today

### 1.1 The page

| What | Where | Use in the tab |
|---|---|---|
| Tab strip and sections | `assets/templates/workbench/_panels.html` (`data-wb-panel`, `data-wb-section`); `static/js/workbench-panels.js:831` `showProjectWorkbenchPanel` | add `entities`, second after Chat |
| Project load, tab from `#hash` | `static/js/workbench.js` `wbSelect` | call `wbEntities.load(pid)` |
| Question card | `static/js/workbench-ask.js` `window.wbAsk`: `cardHtml`, `enhance`, `validate`, `collect`, `summary`; already used outside chat by `entity-ai-stats.js:177,241` | as it is |
| Reading the answers out of a card | private `askValues` in `workbench-chat.js:389`; a similar reader in `entity-ai-stats.js` | move to `wbAsk.values(form, ask)`, three callers |
| Per-field suggestions | `static/js/workbench-suggest.js` (name, title, summary, hook, motto) | pattern only; the tab's results are kept on the server |
| Put into an existing entity | `static/js/workbench-put.js`, `workbench-put-ui.js` | the "use the existing one instead" way out |
| Review and Undo | `static/js/workbench-review.js` | Undo after Create goes through the same route |
| Options that persist | `static/js/workbench-options.js`, `settings.rs:147` `read_composer`, `:178` `project_composer` | same idea, separate key (3.5) |
| Dictation | `static/js/nd-dictation.js` | `attach` on the idea box |
| Markdown toolbar | `static/js/text-format-toolbar.js` (`textarea[data-fmt]`) | on Description |

Limits of today's create flows: the Create select and `workbench-put-ui.js:11` offer six fixed kinds, not the world's; creation is spread over chat, chips, batch and Put; no place shows
all fields of a new entity.

### 1.2 The server (`rust/nd-gateway/src/world_workbench/` unless said otherwise)

| What | Where |
|---|---|
| Routes, body limits, dispatch | `../world_workbench.rs` `parse_route` :146, `serve` :2393 (limit about :2400, 64 KB by default), `blocking` :2442 |
| Stage and apply a change | `stage_change` :444, `apply_change_by` :889 (entity create :912), `created_visible` :878 |
| Kinds of the world | `normalize_entity_kind` :1389, `gen.rs` `world_kinds` :172, `nd-render/src/app.rs:272` `effective_kind_tables` (kinds, icons, subtypes) |
| One transaction that creates an entity: row, first revision, relations | `drafts.rs` `apply_create` :249; limits and known keys :25; `normalize_entity` :95 |
| Duplicates; undo guard; undo | `drafts.rs` `dupes` :345, `sure_duplicate` :371, `undo_blockers` :426, `delete_created` :455 |
| Create through Put | `put.rs` `create_fields` :284 (**drops** relations, template fields, folder and template; a GM note becomes a `[gmonly]` block in the body) |
| Hidden note on an entity | `doc_import/apply.rs` `add_note` (`entity_notes`, `visible_to_players=0`) |
| Template of a kind, matching fields | `doc_import/apply.rs` `template_for` :111, `match_fields` :130; `entity_fields.rs` `template_fields` :111 |
| Question format, checks, grounding in real entities | `ask.rs` `ASK_SCHEMA` :144, `normalize` :671, `dedupe` :930, `validate_answers` :972, `answer_text` :1076, `answered_by_world` :1734, `ground_options` :1806 |
| Three-try ladder: schema JSON, plain JSON, `key: value` lines | `../ai_stats/answer.rs` `ask_build` :782 with a `Kit` :639 |
| Plain Markdown to entity fields, for small models | `prose.rs` `parse` :274, `extract` :391, `draft` :332 |
| Short world brief, kind guess, what to ask per kind | `create_ctx.rs` `brief_short` :119, `brief_sized` :113, `kind_hint_of` :23, `question_hints` :231 |
| Names and other suggestions | `gen.rs` `suggest` :287 |
| Checks without a model; contradictions with verified quotes | `lore.rs` `local_checks` :185, `model_check` :321 (a stored draft only) |
| Creativity, length, layouts, cleaner | `tune.rs`; `paste.rs` `skeleton_for`, `clean_paste_text` |
| Model tiers Small / Compact / Large | `light.rs` `caps_for`, `setting_of`, `window_now` |
| Jobs: insert, Stop, progress, give way to chat | `agent.rs` `insert_job`, `still_running`, `job_finish`, `after_chat`; sweep after a restart `../startup.rs:1956` |
| Markdown as the entity page renders it | `POST render-md` (`../world_workbench.rs:3191`), page itself `../pages.rs:692`, `entities/detail.html` |

### 1.3 A bug to fix first

`static/js/workbench.js`, about lines 206-241: inside `deleteWorkbenchProject` a stray `await` stands before a comment, and `wbAddSourceFromUrl`, `wbAskFromUrl` and the `.then` chain that calls them
sit **inside** the delete function. The file still parses. So `/workbench?source=…` (the "World Workbench" buttons on entity, quest, session, party, fact, map and rules pages) and `/workbench?ask=…`
do nothing on load. Found by reading, not by running. The tab's own links need the same mechanism, so ET-01 fixes it.
After the fix `source=party:…`, `map:suggest` and `fact:suggest` still pin nothing: `wbAddSourceFromUrl` knows only entity, quest, fact, session and rule with a number. ET-01 only makes those links open the Sources tab.

### 1.4 Complaints this design must not repeat

| The owner's complaint | The answer here |
|---|---|
| Three entities with one name | One draft row = one entity. Create reads the row on the server and uses a fixed operation id; a second click returns the first result |
| Name, summary, description in the wrong field | Each is a separate form field and column. The model never writes "the entity" as one blob into the body |
| "Made in the Workbench" note | No note, except the GM note the GM typed or accepted |
| Cannot find every entity | Connections use the server search over all entities (`put.rs` `entities` :497) |
| Questions missing or stuck | Questions are saved in the row; built-in ones step in when the model fails; Skip works in every state |
| Settings reset after each input | Saved per project when changed; nothing in the flow writes them |
| Poor Markdown | Same skeletons, cleaner and renderer as the entity page |

## 2. The flow, screen by screen

One column at every width up to 900 px. Above that, form left and preview right. Buttons at least 44 px high, inputs 16 px on phones (no zoom), no horizontal scroll of the page. The steps are sections of one page
that open and close, not a wizard with locked pages: a step bar (**Idea · Questions · Ideas for it · Form · Preview**) jumps to any of them at any time.

### 2.0 Start of the tab

- **New entity** button and the list **In progress** (name or first words of the idea, kind, step, time). Tapping one continues it. Made entities leave this list and show under **Made here** (last 10, with Open).
- Each row in progress has **Delete**. Beside it, always visible: "⚠ Deleting a draft cannot be undone. Entities already made are not touched." Then a confirm that names the draft.
- With no project, the page's existing "Create your first project" shows; nothing new.

### 2.1 Idea

- A large box: "What do you want to make? A few words are enough." Dictation button. **Kind** select: "Let the AI choose" plus all kinds of this world with their icons.
- **Settings** (closed by default, summary line shown): Creativity, Description length (short 120 / normal 300 / long 700 / very long 1,500 words), Language (as the page / English / Russian), Ask me questions (on/off).
- Buttons: **Ask me questions first** (main), **Write it now**, **Fill in by hand**.
- No AI configured or reachable: the first two are disabled with the reason and a link to the AI settings; **Fill in by hand** becomes the main button.

### 2.2 Questions

- The ordinary card (`wbAsk`): up to 3 questions, 2-4 options each, ★ recommended preselected, own text, "You decide", several answers where allowed.
- **Send answers** goes on to 2.3. **Skip questions** is always there, also while the model is still thinking. **Ask others** replaces unanswered questions, at most twice per draft.
- Answers given stay visible as a one-line summary with **Change**.

### 2.3 Ideas for it (recommendations)

Cards, each usable on its own; nothing is applied by itself:

| Card | Content | Buttons |
|---|---|---|
| Kind | the suggested kind and subtype and why, if it differs from the choice | Use |
| Names | 6 names not in the world | tap to use; **More names** |
| Already in the world? | duplicates by name, alias or the other script | **Open it**, **Put this into it instead**, **It is a different one** |
| Connections | up to 6 existing entities with a relation and a one-line reason | Add |
| Hooks | up to 3 one-line story hooks | Add to description / Add to GM note |
| Gaps | empty or thin fields; facts the world would want | **Fill with AI** (opens that field's help) |
| Contradictions | only with a quote found word for word in a source, with a link | Open source, Dismiss |

**Write the draft** goes to 2.4. Kind, duplicates and gaps are computed without a model, so this screen is never empty.

### 2.4 Form

In this order: Name\*, Kind\*, Subtype, Other names, Summary, Description (Markdown toolbar), Tags, **Fields of the template** (when the kind has one), Connections (entity picker, relation text, remove), GM note
("Only you see this. Saved as a hidden note on the entity."), Folder, **Visible to players** (off).

- Every text field has a **✨** button that opens a small sheet: **Suggest**, **Improve**, **Shorter**, **Longer**, **Fix language**, and a line for the GM's own wish. Name and Summary give 3-6 options; Description gives one text.
- **The AI never overwrites text.** It fills a field only when it is empty. Otherwise the result appears under the field as "Suggestion" with **Use instead**, **Add below** (Description and GM note), **Dismiss**.
  After Use, **Undo** brings back the previous text of that field (one step).
- A field filled by the AI carries a small "AI" mark until the GM edits it.
- Saved as you type (800 ms after the last key and on leaving a field): "Saved" / "Not saved, trying again". Unsaved text is also kept in the browser.
- List fields of a template are shown by name with "Edit this on the entity page after creating" (extra E6).

### 2.5 Preview

- The entity page's parts in its order: name, kind and subtype, tags, other names, summary, description with headings and linked names, template fields, connections, and the GM note in a box marked "Only you".
- A switch **As a player** hides the GM note and `[gmonly]` text using the server's own filter.
- Desktop: beside the form, refreshed 600 ms after a save. Phone: its own section.

### 2.6 Create

- A bar fixed to the bottom of the tab: **Create** and a line saying what will happen: "One new Character, hidden from players, with 2 connections and a GM note."
- Name or kind missing: the button says what is missing and jumps there. Sure duplicate: it asks once, "There is already a Mara Voss", with **Open it**, **Put this into it instead**, **Create anyway**.
- After: "Created **Mara Voss**. Hidden from players." with **Open**, **Make another**, **Undo**. Beside Undo: "Undo deletes the new entity. It works until something is changed or linked to it." After an Undo the draft is in progress again
  with all its text.

### 2.7 When things go wrong

| Case | What the GM sees |
|---|---|
| Reload, closed tab, other device | The draft opens at the same step with the same text, questions and suggestions; a running AI step is still running and picked up again |
| Text typed but not sent when the tab closed | Offered on return: "Text from this device was not saved: **Restore** / Discard" |
| AI slow | Step name, seconds, **Stop**; the form stays usable. Chat has priority; then it says "Waiting for the chat" |
| AI step fails, times out, is empty or unreadable after three tries | One plain sentence why, **Try again**, **Continue without AI**. The built-in result is shown where one exists. Nothing already on the page changes |
| Answer cut off by the length limit | The complete part is kept, marked "The text stops early", with **Continue writing** |
| Server restarted during a step | "Stopped by a server restart", **Try again** |
| No AI | 2.1; ✨ buttons hidden behind one line of explanation; duplicates, gaps, name-based connections, preview and Create all work |
| Same draft changed on two devices | Per field: "Changed on another device": **Keep mine** / **Take theirs** |

## 3. Server

New module `world_workbench/entity_draft.rs` (state, routes) and `world_workbench/entity_steps.rs` (prompts, readers, built-in fallbacks). Split further if either passes about 700 lines.

### 3.1 Table `ai_entity_drafts`

Created in `startup.rs` beside the other Workbench tables (`ensure_world_workbench` :556), and added to the delete list in `edits/chat_projects.rs:84`.

```
id, world_id, project_id, created_by,
status        open | created
step          idea | questions | ideas | form | preview     (where to reopen)
idea          text, up to 4,000 characters
fields_json   {name: {v, rev, by}, …}      by = "gm" | "ai"
ask_json      {ask, answers, rounds}       one question set, the format of ask.rs
ideas_json    {kind, names, connections, hooks, conflicts, dismissed}
offers_json   {field: {options: [..], cut, note}}           suggestions not yet used
undo_json     {field: previous value}
run_json      {job_id, step, field, state, error, hint}     state = running | done | failed | stopped
change_id, entity_id, creates             how often it was created (for the operation id)
created_at, updated_at
INDEX (project_id, status, updated_at)
```

`fields` keys: `name, kind, subtype, aliases, summary, body, tags, template_id, fields, relations, gm_note, folder, visible`. `relations` = `[{to_id, to, type}]`. Limits are those of `drafts.rs`. At most 50 open
drafts per project; the 51st is refused with a message, nothing is deleted automatically.

The state is not kept in `ai_project_changes`: that table holds finished drafts for review, and half-typed rows there would appear in Drafts & Changes and in the counts of the agent.

### 3.2 Routes

All GM-only and per project like every Workbench route, under `/api/ai/projects/{pid}/`:

| Route | Body → answer |
|---|---|
| `GET entity-drafts` | list, plus `{ai: {ready, reason, tier}, kinds: [{id, label, icon, subtypes}], settings}` |
| `POST entity-drafts` | `{idea?, kind?, from?}` → the draft |
| `GET entity-drafts/{did}` | the whole draft, with `checks` (missing, gaps, duplicates) computed at read time; also what the page polls |
| `POST entity-drafts/{did}` | `{step?, idea?, set: {field: {v, rev}}}` → saved fields with new `rev`; a stale `rev` leaves that field alone and returns it in `conflicts` with its current value; the others are saved |
| `POST entity-drafts/{did}/run` | `{step: questions\|ideas\|write\|field\|check, field?, how?, wish?}` → 202 and the draft; 409 when a step is already running; 503 with a reason when there is no AI |
| `POST entity-drafts/{did}/stop` | stops the running step |
| `POST entity-drafts/{did}/answers` | the payload of `wbAsk` or `{skip: true}`; checked with `ask::validate_answers` |
| `POST entity-drafts/{did}/offer` | `{field, action: use\|add\|dismiss\|undo, index?, rev}` |
| `POST entity-drafts/{did}/preview` | `{as_player}` → `{html}`; no model |
| `POST entity-drafts/{did}/create` | `{revs, allow_duplicate?}` → `{entity_id, url, change_id}` |
| `POST entity-drafts/{did}/delete` | removes the row; stops a running step |

- `serve`: raise the body limit to 512 KB for the save route (60,000 Cyrillic characters are about 120 KB, more when escaped). Others stay at 64 KB.
- Pictures of the kind and template lists come with the list route, so the page needs no fixed kinds.

### 3.3 AI steps are jobs

- `run` inserts an `ai_project_jobs` row (playbook `entity_step`) and works on its own thread, as `batch.rs` does. That gives Stop, "waiting for the chat" and the restart sweep; add `entity_step` to the `error` list
  in `startup.rs:1957`. When a draft is read and its job is no longer running, `run_json` is corrected from the job row, so a step can never show "running" for ever.
- One step at a time per draft. No open HTTP request waits for the model, which matters on a phone.
- The finish is one transaction: read the row again; empty field → write it with `by:"ai"`; field with text → `offers_json`. A result for a draft that was deleted, created or stopped meanwhile is dropped.
- Leave these jobs out of the Reports/jobs list unless they failed.

### 3.4 Create

1. Check `revs` against the row; a mismatch is 409 with the current fields (the page saves first, so this means another device).
2. Name and kind required. `sure_duplicate` without `allow_duplicate` is 409 with the matches.
3. Stage and apply through `stage_change` and `apply_change_by`, with `operation_id = entities-tab-{did}-{creates}`. The payload is built from the row, never from the request. A repeat finds the operation and returns the same
   `entity_id`; two requests at the same moment are serialised as in `put.rs` (`WRITING`).
4. If applying fails, the staged change is discarded, the draft stays open, and the reason is shown.
5. Independent of the project's `auto_apply`. Visible only when `visible` is really `true`.

Changes in `drafts.rs`, usable by every other create path:

- New known key `gm_note`: `apply_create` adds it with `add_note` **in the same transaction**. `applied.note_id` takes one id only, so record `applied.note_ids` and teach `undo_blockers` to read both; a note whose text was changed blocks
  the undo like any other edit. `secrets` keeps its meaning (a `[gmonly]` block), so chat drafts do not change.
- Relations with `to_id` resolve by id first; one whose entity was deleted meanwhile is reported before Create, not turned into a silent note.
- Template fields keep going through `match_fields`; with `template_id` set, use exactly that template.

Undo is the existing `POST changes/{cid}/undo`. A read of a `created` draft whose change is `undone` sets it back to `open` and raises `creates`.

### 3.5 Settings

`wb_settings_json.entity_tab = {creativity, words, language, questions}`, checked by its own reader in `settings.rs` and saved through the existing settings route (`save_ask_keys` pattern: partial merge, unknown keys refused).
Separate from `composer`, so the Chat's options and the tab's never change each other.

## 4. Prompts and output formats

Principles for weak models: one small job per request; short instructions with one short example; no thinking for structured steps; the long text is never inside JSON; everything is checked against the world on the server; every step has a result without a
model. The user's idea, answers and world excerpts are marked as data, not instructions. The reply language is one line at the **end** of the request.

| Step | Small / Compact (Qwen 3.5 9B, low-quant 27B) | Large |
|---|---|---|
| Brief | `brief_short`, about 250 tokens | `brief_sized` by window |
| Questions | 1 request, at most 2 questions, 3 options | 1 request, 3 questions, 4 options |
| Ideas | 3 requests: names, connections, hooks | 2 requests: names; connections and hooks |
| Write | Markdown, then extraction | the same |
| Check | only when asked | only when asked |

### 4.1 Questions

`ask_build` with a `Kit` around `ASK_SCHEMA`; readers `parse_lenient`, then a lines reader; then `normalize`, `dedupe`, `answered_by_world`, `ground_options`. Order to the model: the idea, the brief, `question_hints(kind)`, then

```
Ask at most 2 short questions whose answers change what this character is.
Do not ask for the name, and do not ask what the idea already says.
Give 3 different options for each. Put the one you recommend first.
```

Lines form for the third try:

```
Q: Who does she work for?
* The harbour guild
- The city watch
- Nobody, she is on the run
```

**Without a model, or with fewer than one usable question:** a built-in set per kind group (`paste.rs` `kind_group`) of 3 questions with 3-4 options in English and Russian, marked "General questions". So the card always appears.

### 4.2 Ideas

- **Kind**: `kind_hint_of` first. If it finds none, one enum answer from the world's kinds; anything else is ignored.
- **Names**: `gen.rs` `suggest` (it already drops names in the world). Without a model: no names, just the field.
- **Connections**: the server picks up to 20 candidates (names in the idea and answers, then the source search) and numbers them. The model answers `{"links":[{"n":4,"type":"works for","why":"…"}]}` or lines `4 | works for | why`.
  A number not in the list is dropped, so it **cannot invent an entity**. Without a model: the entities named in the idea, relation "related to".
- **Hooks**: up to 3 plain lines. Lines that start with a list mark or number are cleaned; more than 200 characters are cut at a sentence.
- **Gaps**: no model. Empty summary, description under 40 words, no tags, no connection, empty template fields.
- **Contradictions**: `model_check` split into a core that takes the fields and a wrapper for a stored change. Only quotes found in a source are shown. Never blocks Create.

### 4.3 Write

1. **Text.** Plain Markdown, about the chosen length, with `skeleton_for(kind)`, creativity text, and the GM's fields as fixed facts ("Keep these exactly"):

   ```
   # Name
   Summary: one or two plain sentences
   (the description, with ## headings)
   Secrets:
   (what only the GM may know; leave out if none)
   ```

   Read by `prose::parse`. Name, summary and secrets are taken **out** of the description; secrets go to `gm_note`. Cleaned with `clean_paste_text`; repeats cut with `light::repeating_tail`. No name line: the whole text is still
   the description, and the name stays as it was.
2. **Facts.** `prose::extract`, one schema request for subtype, tags, relations and template fields. Values for a select are matched to its options, numbers are parsed, unknown labels are dropped with a note.
   If this fails, step 1 is kept and the page says "Tags and fields were not filled".

Each part is saved as soon as it is there: the description shows while the facts are still being read. **Continue writing** sends the last 600 characters and appends.

### 4.4 One field

Request: field name, how (`suggest`, `improve`, `shorter`, `longer`, `fix`), the GM's wish, the current value, the other filled fields clipped to 1,200 characters, the brief. Answers: Name and Summary as `{"options":[…]}` or one per line; tags and other names as
one comma-separated line; Description and GM note as plain Markdown; a select as one of its options.

For `improve`, `shorter` and `fix`: an answer that is empty, the same as before, or shorter than 20 % of the original is refused with a reason rather than offered. A `[gmonly]` part of the description is not sent: it is replaced by a marker line and put back; if the marker is missing in
the answer, the hidden part is added at the end and the offer says so.

## 5. Files

| File | Change |
|---|---|
| `rust/nd-gateway/src/world_workbench/entity_draft.rs`, `entity_steps.rs` | new |
| `rust/nd-gateway/src/world_workbench.rs` | routes, body limit, dispatch |
| `…/drafts.rs` | `gm_note`, `note_ids`, relation by id |
| `…/lore.rs` | core of `model_check` split out |
| `…/settings.rs` | `entity_tab` |
| `…/ask.rs`, `prose.rs`, `gen.rs`, `create_ctx.rs`, `doc_import/apply.rs` | only wider visibility or a parameter; no new behaviour |
| `rust/nd-gateway/src/startup.rs`, `edits/chat_projects.rs` | table, sweep, delete list |
| `assets/templates/workbench/_panels.html`, `workbench.html` | tab, section, script tags with `asset_v` |
| `static/js/workbench-entities.js` | new: pure logic (state from a draft, save queue, conflicts, what is missing, unsaved copy), exported for Node like `workbench-batch.js` |
| `static/js/workbench-entities-ui.js` | new: drawing and events |
| `static/js/workbench-ask.js`, `workbench-chat.js`, `entity-ai-stats.js` | shared `wbAsk.values` |
| `static/js/workbench.js` | ET-01, load the tab, `?idea=` |
| `static/css/workbench.css` | `.wb-ent-*`, theme variables only |
| `static/i18n/*.json` | every new text; ru by hand, zh ja es de fr too |
| `static/hints/ai.json` | the tab in the `/workbench` entry; delete and undo items with `warn: true` |
| `assets/templates/entities/list.html` (the entity list page) | "New with AI" → `/workbench?new=1#entities`, GM only |
| `docs/WORKBENCH_TOOLS.md`, `FORK_STATUS.md`, `WORKBENCH_REAL_MODEL_CHECKLIST.md` | a section, the status, rows for the tab |

## 6. Passes

Commands: `cd rust && cargo test -p nd-gateway --test <name>`; `node --test rust/nd-gateway/tests/*.js`; browser tests need `cargo build -p nd-gateway --bin nd-gateway` and run as the other `tests/browser/wb_*.test.js`. Those skip silently when the binary or Playwright is missing: **check that they
ran**. Run the existing `workbench_*` tests, `hints` and `i18n` at the end of every pass.

### Pass 1: a form that makes one entity, no AI

- [x] **ET-01** Fix `workbench.js` (1.3): close `deleteWorkbenchProject` with `await wbLoadProjects()`, move the two functions and the chain to the top level.
- [x] **ET-02** Table, list, create, read, save, delete routes.
- [x] **ET-03** `drafts.rs`: `gm_note`, `note_ids`, relation by id.
- [x] **ET-04** Create, Undo back to `open`, duplicates.
- [x] **ET-05** Preview route: the entity page's own functions (`md::render_md`, autolink, the player filter), not a copy.
- [x] **ET-06** Tab, form, connections picker, save queue, preview, create bar, list, delete with its warning.
- [x] **ET-07** Hint, translations, entry button, docs.

Accept when: with no AI configured an entity with **every** field is made and each value is in its own column, template field, relation or note; it is hidden; two simultaneous Create requests make one entity; Undo removes it and the draft is open again; a reload keeps everything.

Tests:
- Rust `tests/workbench_entity_drafts.rs`: every route refuses players, assistants and other worlds; save with a stale `rev` keeps the other device's text and saves the other fields; 60,000 Cyrillic characters pass; create puts name, summary and body into their columns and nothing else into the body; exactly one
  `entity_notes` row with a GM note and none without; double and parallel create; `auto_apply` on still gives a hidden entity; duplicate 409 and `allow_duplicate`; undo allowed, and refused after an edit of the entity or note; create, undo, create again gives a new entity; deleting a project removes its drafts; the preview as a player holds no GM text.
- Node `tests/workbench_entities.js`: save queue (one request at a time, a failed save is retried, typing during a save is not lost), conflicts, missing fields, unsaved copy. `tests/workbench_page.js` (new): `wbAddSourceFromUrl` and `wbAskFromUrl` are top-level and called on load.
- Browser `wb_entities.test.js` (1280 and 390 px, light and dark): fill in, preview, create, open; `?source=entity:…` pins a source; no page overflow; targets at least 44 px; the create bar does not cover a focused field at 390 × 420 (keyboard open).

**Done 2026-12-27.** Tests: `rust/nd-gateway/tests/workbench_entity_drafts.rs`, `tests/workbench_entities.js`, `tests/workbench_page.js`, `tests/browser/wb_entities.test.js`. Where the build differs from this plan:

- No `entity_steps.rs` yet (no AI step exists); the list route has no `ai` / `settings` (pass 2).
- `apply_change_by` gained a sibling `apply_change_as(…, auto)`: the tab passes `false`, so the GM's "Visible to players" box wins over the project's auto-apply.
- `drafts::match_fields_in` takes the chosen template id.
- The preview leaves the other names out for players, as the entity page never prints them.
- The entity list button says "New in Workbench" ("New with AI" would be wrong until the AI passes).
- "Put this into it instead" on a duplicate is pass 4 (ET-31).

### Pass 2: AI steps, writing, field help

- [x] **ET-10** Job runner: run, stop, one at a time, restart sweep, stale state corrected, chat first.
- [x] **ET-11** Settings that persist.
- [x] **ET-12** Write (4.3) with partial saving and Continue writing.
- [x] **ET-13** Field help (4.4), offers, Use / Add / Dismiss / Undo.
- [x] **ET-14** The states of 2.7 on the page.

Accept when: "Write it now" fills an empty form in the right fields; text typed by the GM is unchanged afterwards, also when typed while the step ran; every failure leaves the page usable; settings are the same after ten steps, a reload and another tab.

Tests:
- Rust `tests/workbench_entity_steps.rs` with the scripted Studio of `workbench_gen.rs`: good Markdown; Markdown without a name; everything in one paragraph; a cut answer; a repeating answer; only thinking; empty; HTTP 500; schema refused; broken JSON in the extraction; Russian labels («Секреты:»). Each asserts all fields, and that a secret is in the GM note and
  not in the public text. Also: stop; second run 409; result after delete or create is dropped; sweep; a filled field gets an offer; `[gmonly]` survives Improve; no AI 503.
- `tests/prompt_sizes.rs`: add the tab's prompts with ceilings for Small and Compact.
- Browser: reload during a slow step (`delayMs`) and see its result; Stop; failure and Try again; type while the AI writes.

**Done 2026-12-27.** Tests: `tests/workbench_entity_steps.rs` (with its own scripted Studio), the tab's prompts in `tests/prompt_sizes.rs`, `tests/workbench_entities.js`, `tests/browser/wb_entities.test.js`. Tested against a scripted Studio only; no real model has written with these prompts. Where the build differs from this plan:

- The job runner is its own file, `entity_run.rs`; `entity_steps.rs` holds the prompts and readers. The page's AI part is `static/js/workbench-entities-ai.js`.
- `run` accepts `write` and `field` only; `questions`, `ideas` and `check` answer 400 until their passes. There is no "Ask me questions first" button; `settings.questions` is stored but has no control.
- An empty Name or Summary takes the first of the model's options; the others are offered.
- A save from a device that had not yet seen what the AI wrote into an empty field wins, and the AI's text becomes a suggestion (no "Changed on another device" for this).
- Connections from "Write" are filled only when there are none, and only to entities of this world.
- Folder has no ✨.
- "Ready" means a model is configured and its address accepts a connection (1.5 s).
- Server notes made of several sentences are not always translated.

### Pass 3: questions

- [x] **ET-20** Questions step, lines reader, built-in sets in English and Russian.
- [x] **ET-21** `wbAsk.values` shared; card in the tab; skip, ask others, change.
- [x] **ET-22** Answers go into Write and Ideas as `answer_text`, as facts to keep.

Accept when: a card with clickable options appears for every kind in both languages, whatever the model answers, and no path ends without a way on.

Tests: Rust: schema, plain and lines answers; prose instead of questions; duplicate options; an option naming a real entity gets its id; unusable answer gives the built-in set; invalid answers refused; skip while running stops the step. Node: `values` for radio, several, own text, "You decide". Browser at both widths: answer, skip, reload with a half-answered card.

**Done 2026-12-27.** Tests: `tests/workbench_entity_steps.rs`, `entity_ask.rs` unit tests, `tests/prompt_sizes.rs`, `tests/workbench_entities.js`, `tests/browser/wb_entities.test.js`. Tested against a scripted Studio only; no real model has asked with these prompts. Where the build differs from this plan:

- The server side is `world_workbench/entity_ask.rs`, the page side `static/js/workbench-entities-ask.js`.
- The Ideas screen is pass 4, so after **Send answers** the step shows the answers and **Write the draft**; answers reach Write only.
- "Ask others" after answering is "Ask more questions": answered questions stay, new ones are added. Both count toward the two extra rounds. There is no automatic second round.
- Built-in questions exist in English and Russian only, with one extra general set for "Ask others" without a usable model.
- The card's "Remember" box is hidden here. Half-picked answers are kept in the browser's storage until sent.
- With no AI configured the button is off, as in 2.7; the built-in set is used when a configured model fails.
- The entity "AI stats" dialog now reads the card with the same `wbAsk.values`, so it honours "You decide".

### Pass 4: recommendations

- [x] **ET-30** Kind, names, connections, hooks, gaps.
- [x] **ET-31** Duplicates card with **Put this into it instead**: opens the existing Put sheet for that entity with the draft's fields; the draft stays until deleted.
- [x] **ET-32** Contradictions.
- [x] **ET-33** Phone polish, `WORKBENCH_REAL_MODEL_CHECKLIST.md` rows, final docs.

Accept when: every card works alone; no connection to an entity that does not exist; no contradiction without a real quote; the screen is useful without AI.

Tests: Rust: invented and repeated numbers dropped; lines form; a name already in the world or in the other script; hidden or deleted candidates; quote not in the source dropped; one failed request does not lose the others. Browser: the whole path from idea to created entity at both widths in English and Russian, counting **one** new entity at the end.

**Done 2026-12-27.** Tests: `tests/workbench_entity_steps.rs`, `entity_ideas.rs` unit tests, the idea prompts in `tests/prompt_sizes.rs`, `tests/browser/wb_entities.test.js`. Tested against a scripted Studio only; no real model has given ideas with these prompts, and no real phone has been used. Where the build differs from this plan:

- The server side is `world_workbench/entity_ideas.rs`, the page side `static/js/workbench-entities-ideas.js`; the cards' buttons post to `POST …/entity-drafts/{did}/idea`.
- The model is asked for the kind only when none is chosen and the idea's words point to none. Names of entities the idea mentions are left out of that word guess ("pays the Iron Guild" is not a guild), for Questions and Write too.
- Connections are asked for as plain `number | relation | why` lines (JSON is also read), with no schema.
- A hook that names an entity hidden from players can only go to the GM note.
- Write or ✨ on a field stops a running ideas or check step instead of waiting for it.
- After **Skip questions** on a draft with no idea and no text, the ideas are not asked for by themselves.
- In **Put this into it instead** one part of the draft is put at a time (description, summary, tags, other names, the name as another name, GM note, one template field), with the Put sheet's own preview and Undo. The GM note can only go to a GM note. The Put sheet's own words are English only.

### After pass 4

A check with real models on a restored copy: Qwen 3.5 9B and the low-quant 27B, English and Russian, five kinds each. Nothing in the Workbench has been confirmed with a real model yet (`FORK_STATUS.md`), so until the owner has done this, the docs must say "tested against a scripted Studio only".

### Pass 5: editing an entity that exists (ET-40)

The start of the tab offers **New entity** or **Edit an existing entity** (a search over every entity). Code: `world_workbench/entity_edit.rs`, `static/js/workbench-entities-edit.js`; tests `tests/workbench_entity_edit.rs`, `tests/browser/wb_entity_edit.test.js`.

- **The draft.** A row of `ai_entity_drafts` with `target_id` and `edit_json` (the text it started from, and its saves). Its fields are the entity's own text, so questions, ✨ help and ideas work unchanged. One open draft per entity and project; at most 100 per project, apart from the 50 new ones.
- **Editable:** name, other names, summary, description, tags, subtype, folder, template fields (not list fields), the newest GM note, and new connections. Existing connections are shown, never removed. Kind, template and visibility are changed on the entity page only. An emptied field is never saved.
- **AI.** The idea box asks what to change. **Rewrite the description** runs the description's field help (a suggestion); `write` is refused. Hidden blocks (`[gmonly]`, `[for=]`, `[reveal=]`) and the GM note are not sent, except the note to its own field help.
- **Review** (`POST …/review`): per changed field the current and the resulting text (Replace, Add after, Add before, Add as a section), with warnings for dropped hidden blocks, links, headings, mentions, list items or much of the text, a rename, and GM-only text or hidden names becoming readable. A field with a warning starts unticked; GM-only text needs a second tick.
- **Save** (`POST …/apply`): composed again from the entity as it is now; refused when it differs from what was reviewed, when the field was changed elsewhere (Keep my text / Take theirs), or when it would be cut to fit. One transaction through the usual change rows, so Drafts & Changes lists it. It never creates an entity.
- **Undo** (`POST …/unsave`): the last save, only while the entity still reads what it wrote.

## 7. Optional extras (not in the core)

| | Extra | Note |
|---|---|---|
| E1 | **Two or three takes** to choose from or mix | reuses variants; costs that many times the time on a local model |
| E2 | **Make a connected one next**: unknown names in the text become new drafts | `lore::local_checks` already finds them; the most useful extra |
| E3 | Start from an existing entity, pasted text or a document | `from` in the create route is reserved for it |
| E4 | Portrait from the description | existing image generation |
| E5 | AI stats right after Create for characters and creatures | existing stats dialog |
| E6 | List fields of templates in the form | |
| E7 | Descriptions over 1,500 words | existing long-text job, writing into the draft |
| E8 | Several at once from this tab | "Make several" exists in the Chat |
| E9 | Restore deleted drafts for 30 days | would make Delete undoable |

Recommended order after the core: E2, E3, E1.

## 8. Open questions for the owner

Work goes on with the default.

| | Question | Default |
|---|---|---|
| Q1 | Where does the tab stand? | Second, after Chat. The Workbench still opens on Chat |
| Q2 | Should secrets the AI writes go to a hidden GM note or a `[gmonly]` block in the description? | Hidden GM note. Chat drafts keep the block |
| Q3 | May the AI fill empty fields directly, or always wait for "Use"? | Fills empty ones; never touches text that is there |
| Q4 | Ask questions first, or write at once? | Questions first; **Write it now** beside it, and a setting to turn them off |
| Q5 | Usual description length? | About 300 words |
| Q6 | How long do unfinished drafts stay? | Until deleted by hand, at most 50 per project |
| Q7 | May the assistant role use the tab? | No, GM only like the rest of the Workbench |
| Q8 | Check for contradictions by itself before Create? | No, by button: it is slow on a local model |
| Q9 | Keep ✨ Create in the Chat? | Yes, unchanged |
| Q10 | Which extras next? | E2, then E3 |

## 9. Risks

| Risk | Answer |
|---|---|
| One more path that creates entities | The tab uses `apply_create` like the rest; the `gm_note` change is additive and the `workbench_put`, `_gen` and chat draft tests must stay green |
| A slow local model makes four steps feel long | Every step can be skipped; the form is usable while a step runs; description shown before the facts |
| A weak model mixes fields | Fields come from labelled Markdown and checked extraction; tests use bad answers, not only good ones |
| Browser tests skip and look green | They print a skip; the executor reports the number that ran |
| The page grows | Two files, loaded only by `workbench.html`; nothing on other pages except the button |
