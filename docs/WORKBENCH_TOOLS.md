# Workbench tools: files, scripts and dice

The Workbench model (the chat and the agent) can make real files and compute, with Rust only (no Python, no external process). Five tools:

| Tool | What it does |
|---|---|
| `create_file` | makes a downloadable file: `md`, `txt`, `csv`, `json`, `html`, `pdf`, `docx`, `xlsx`, `zip` |
| `run_script` | runs a sandboxed [Rhai](https://rhai.rs) script: maths, dice and probability, generated tables, text and JSON transforms |
| `roll_dice` | rolls `2d6+3`, `4d6kh3`, `d%` ...; exact odds; optional `seed` and `target` |
| `read_file` | reads a file made earlier, a file attached to the project, or a report, so the model can revise it |
| `list_artifacts` | lists made files, attached files and reports |

None of them changes world data. World changes stay the staged-changes flow (drafts the GM reviews). The tools write only the project's own made files and a `file` report.

## How the model reaches them

* **Agent** (`agent.rs`, `agent_kit.rs`): one JSON action per step. The step is asked for with a strict JSON schema, one branch per tool with that tool's arguments; a model server that refuses it (400, 422 or 500) is asked with the list of tool names only, then with no schema, and the reply is read leniently either way. Every `create_file` and `run_script` is a step in the job's log (the file and the script with its output are kept there, shown collapsed in the Jobs panel). How much the agent gets follows the model's tier (the small-model setting):

  | | Small | Compact | Large |
  |---|---|---|---|
  | Tools | search, get entity, `stage`, `make_stats`, `ask`, `finish`; others only when the goal names them (files, dice, scripts, quests, sessions, rules, facts) | all, plus `read` (1-4 lookups) | all, plus `read` |
  | One result shown | 5,000 characters | 8,000 | 16,000 (less in a small window) |
  | Steps at most | 14 | 14 | 24 |
  | Old results | shortened to 300 characters after three steps | shortened in one go when the run passes 60 % of the window | same |
  | Plan and check | no | a plan at the first step; drafts compared with the goal once before finishing | same |
  | `look` (pictures and maps) | not offered | 2 pictures a run | 6 pictures a run |

  `look {entity_id}` or `look {map}`, with an optional `question` (`look.rs`): the vision model describes an entity's picture or a map of this world. The file is found from the id only, never from a path; a map is its drawing without layers or markers; a call with neither id lists the maps. Nothing is stored or changed. A model loaded without pictures is sent none and is told so, with the stored description if there is one. Pictures sent by the chat, the media reading and `look` are scaled to at most 1,600 pixels on the long side (maps 2,048).

  A Qwen3.6, 3.8 or Qwen4 model that thinks is also given its own reasoning of earlier steps back (`reasoning_content`, with `preserve_thinking`) within the one run; the shortening pass keeps the last three. No other model, never the chat, never the job's visible log; a server that refuses the field is asked without it.

  In every tier: an unknown tool, missing arguments or a reply that is no JSON use no step (three times a run), and the same call twice in a row is not run again (the next step may only stage or finish; dice and scripts are exempt).
  A side-effecting action is checkpointed before it runs. Safe checkpoints auto-resume at startup; a restart during a possible write leaves the Agent `interrupted` until the GM presses **Continue…** and the model reconciles the action.
* **Chat** (`turn.rs`, the server-side turn): there is no native tool-calling in this code base (the agent never used it either), so the chat uses fenced blocks that any model Studio loads can write. The system prompt (`tools::CHAT_TEXT`) explains them; when the answer is finished the server runs them (`tools::apply_directives`) and saves the result in the answer:
  * ```` ```nd-file pdf Goblin camp ```` + content + ```` ``` ```` becomes a file; the block is replaced by `[[file:ID|name|format|size]]`, which the page shows as a chip with Download and Preview.
  * ```` ```nd-script ```` + code + ```` ``` ```` is run; the block stays and an ```` ```nd-output ```` block with what it printed follows (the page folds both).
  * a block that was never closed (the answer was cut off) is left as written; at most 6 files and 6 scripts per answer; a bad block becomes `[file not made: reason]` and the rest of the answer is kept.
* **HTTP** (GM only): `POST /api/ai/projects/{id}/tools/{name}/run` runs any of the five (`GET .../tools` lists them), `POST .../files` creates a file, `GET .../files` lists, `GET .../files/{fid}/download` and `.../view` (inline, pdf/html/text only), `POST .../files/{fid}/delete`.

## `create_file`

`{name, format, title?, content?, rows?, sheets?, data?, include?, entries?, replaces?, add_to_project?}`

| Format | Input | Notes |
|---|---|---|
| `md`, `txt` | `content` | as written |
| `html` | `content` = Markdown | a standalone page. Raw HTML in the content is shown as text (escaped), images are dropped to their alt text, only http(s), mailto and `#` links keep their target |
| `pdf` | `content` = Markdown | A4; headings, paragraphs, bullet and numbered lists, tables, quotes, code, bold and slanted text |
| `docx` | `content` = Markdown | headings (real Word heading styles), paragraphs, lists, tables, code |
| `csv` | `rows` (array of arrays) or `content` (CSV text) | a text cell starting with `=`, `+`, `-`, `@` gets a leading `'` so a spreadsheet does not run it |
| `xlsx` | `sheets: [{name, rows, header?}]`, or `rows` / CSV `content` | header row bold and frozen, column widths from the content, numbers and booleans typed, text always literal. A formula is the object `{"f": "B2*2"}` and only when it passes a safe list (no `HYPERLINK`, `WEBSERVICE`, `INDIRECT`, other-sheet references ...); others become the text "(formula not allowed)" |
| `json` | `data` or `content` (must parse) | pretty-printed |
| `svg` | `chart` / `spec` / `data` (object) or `content` = chart spec JSON; or `content` = SVG markup | a spec is drawn by `chart.rs` (light theme, white background, 640 wide). SVG markup goes through the prop library's allow-list (no script, event handler, external reference or embedded HTML; refused with the reason, not rewritten). Served as `image/svg+xml` with `nosniff` and the sandbox CSP; GM only |
| `zip` | `include: [ids or names of earlier files]`, `entries: [{name, content}]` | names are flattened (no folders), duplicates get `-2` |

`replaces: <file id>` marks a revision: the new file is added (the old one stays, nothing is overwritten) and records which it replaces. `read_file {name}` finds the newest file of that name.

Markdown means CommonMark with tables and strikethrough.

### Limits and guards

* 8 MB per file, 1.5 million characters of content, 200 MB and 400 files per project, 60 entries in a zip; the free-disk guard (`ND_MIN_FREE_MB`, default 512) applies, a file needs twice its size plus the reserve free.
* File names are reduced to one safe name (no folders, no `..`, no control or bidi characters, 80 characters) with the extension of the format. There is no file path anywhere: a file is a row (`ai_made_files`, a blob), so nothing can be traversed, a backup carries it, and deleting the project deletes it.
* Every file also has a report of kind `file` (title = the name) so it appears in Reports with its chip; deleting either removes both.

### Honest limits

* **PDF fonts**: text is set in DejaVu Sans (regular and bold, embedded in the program, licence in `src/world_workbench/fonts/LICENSE-DejaVu.txt`; about 1.4 MB of the binary), subset to the glyphs used (a page is a few tens of KB). Latin, Cyrillic, Greek and many symbols work and the text is selectable and copyable. Not supported: CJK, Arabic, Hebrew and other right-to-left or shaped scripts, emoji (printed as `?`), images, hyphenation. Italic is a slant of the regular face. Layout is simple (no page numbers, widows not controlled).
* **docx and xlsx** are written by hand (XML in a zip), minimal but valid (checked by re-parsing and opening in LibreOffice); no images, no themes, no number formats beyond General, no charts, no cell styles beyond the bold header.
* Verified with LibreOffice and `pdftotext` here. Not opened in Microsoft Word or Excel.

## Made files as project sources ("Add to project")

A made file can become one of the project's sources (kind `made_file`, ref = the file's id), so it is chunked, ranked and cited like any other source.

* **When:** at creation, with `add_to_project: true` (the `create_file` tool, `POST .../files`, the agent's `create_file` action), or in a chat block `` ```nd-file md +source Name `` (the word `+source` after the format; a model that leaves it out loses nothing), or the Workbench box **Add new files to the project's sources** (remembered per project in the browser; sent as `add_files_to_sources`, it adds every file made in that turn). Afterwards: the chip's **Add to project / In project ✓** button, `POST .../files/{fid}/source` and `.../unsource` (the file stays).
* **Text:** the same extraction `read_file` uses (md, txt, csv, json as text; html to text; docx, pdf, xlsx read back). A zip has no text and is refused. Up to 400 000 characters are kept.
* **Revisions:** a file made with `replaces` of a file that is a source moves the source to the new file and refreshes its text (`store_source_text`, the old chunks are dropped); with the flag on a revision of a file that is not a source, the new file is added.
* **Delete:** deleting the file (or its Reports row) removes its source and chunks.
* **Policy:** the `world_only` source policy leaves project files out, so adding is refused (409) and an existing made-file source is not searched under it. `explicit_sources` and `project_files_only` keep it (an added file is an explicit choice).
* **A refusal never loses the file:** the file is stored first; if the source cannot be added the result carries `source_error` (shown on the chip, and as a line in the chat answer) and `in_project: false`.
* GM only, like the files; a copied project does not copy made-file sources (the files stay with the original).

## Tables and charts in answers

The Chat renders with `static/js/workbench-markdown.js` (pure; saved chats, the turn-polling view and streaming all go through it, so a half-written table or chart block is drawn as far as it goes, and a half-written chart shows "Drawing the chart…" instead of an error). Everything is escaped (no raw HTML, no images); links are http(s), mailto or on this site.

* **Tables** (GFM): delimiter row with `:---:`/`---:`, escaped `\|`, no leading/trailing pipes, no blank line before the table, a table right after a paragraph line, tables inside lists and quotes; bold, italic, code, strikethrough, citations (`[S5]`) and `<br>` in cells. A row without a pipe ends the table. Toolbar: Copy (Markdown or TSV), Download CSV (formula-looking cells get a leading `'`), **Chart this** (first column = labels, every mostly-numeric column = a series; a type menu), Expand. Up to 1000 rows and 40 columns are drawn.
* **Charts**: a ```` ```chart ```` block with one JSON object:
  `{"type":"bar|line|area|pie|donut|scatter", "title":"", "x":{"label":"","values":[...]} | "labels":[...], "y":{"label":""}, "series":[{"name":"","values":[...]}], "stacked":false, "horizontal":false, "unit":""}`.
  Scatter: `x.values` numeric and each series' `values` the y numbers, or `series[].points: [[x,y],...]`. Pie/donut: `labels` + the first series. Numbers may be strings (`"1,200"`, `"45%"`); anything else is a gap. Limits: 200 labels, 12 series, 1000 marks, 1500 scatter points, 12 pie slices (the rest become "Other"). A bad spec shows a readable box with the reason, never an exception. SVG only (viewBox, so it scales; `<title>` tooltips; role/title/desc for screen readers; theme from CSS variables). Toolbar: Download SVG, PNG (canvas, 2x, white background), Copy image (where `ClipboardItem` exists), Expand, **Save to files** (POSTs the spec to `.../files` as `svg`, so the Rust renderer draws the file and it appears in Reports).
* **From a script**: a `run_script` can compute and print the spec: `print(to_json(#{"type": "bar", labels: ["a","b"], series: [#{name: "n", values: [1, 2 * 3]}]}))` (quote `"type"`, a Rhai keyword). When an `nd-output` block is exactly such a spec, the page folds the output as before and draws the chart under it.
* **Teaching the model**: `tools::CHAT_TEXT` explains tables, the chart spec, "chart only numbers from the evidence, the GM or script output" and `nd-file svg`; `AGENT_TEXT` lists `svg` / `chart`.
* Code: `workbench-chart.js` (spec check + SVG), `workbench-markdown.js`, `workbench-viz.js` (the buttons), styles in `md-viz.css` (shared with the AI Chat page); Rust `world_workbench/chart.rs`. Tests: `tests/workbench_markdown.js`, `workbench_chart.js`, `world_workbench_tools.rs` (svg cases). 
* **"Chart this" type**: `wbChart.autoType` picks it from the table (pure, Node-tested): labels that run in order (years, dates, months, quarters, weekdays, "Turn 3", or plain numbers that only rise, three or more) give a line; one numeric column of 2 to 8 non-negative values gives a pie; everything else (several columns, 9+ rows, negatives, gaps) a grouped bar. The type select stays. A unit (`%`, `$`) is guessed only when every numeric column has it.
* **The AI Chat page** (`ai-chat.html`) uses the same renderer through `static/js/ai-chat-md.js` (no citations, no project: no file chips and no "Save to files"; a single line break stays a line break and `#` stays an h1, as before). While a reply streams, the page paints at most once per animation frame and only the blocks whose HTML changed (finished blocks keep their DOM node, so an open table menu, a "Chart this" chart and a text selection survive; a block under a selection is left until the reply ends); it follows the text only while the reader is at the bottom. The old minimal converter (`legacyMdToHtml` in `ai-chat-core.js`) stays as the fallback when the scripts do not load. Tests: `tests/chat_markdown.js`, `tests/chat_markdown.rs`.
* **Preview of made files**: pdf, html, txt, md, csv, json and svg have a Preview button (the server shows an svg inline under `sandbox` and a CSP with no script).

## Questions in answers: the `nd-ask` block

Like the `nd-file` and `chart` blocks, a question set is a fenced block in the answer text — no tool call, so it streams and small models can write it:

````
I need two choices before I build this.
```nd-ask
{"questions": [
  {"id": "tier", "header": "Tier", "question": "Which tier should this enemy be built for?", "multi": false,
   "options": [{"label": "Tier 1", "description": "Street level: a fair fight for a new party"},
               {"label": "Tier 2", "description": "Veterans: needs teamwork"}]}
 ],
 "reason": "The rules define four tiers and the entity does not say which."}
```
````

The server cleans it (`world_workbench/ask.rs`): 1 to 4 questions (more are cut), `id` `[a-z0-9_-]{1,32}` (a missing or repeated one becomes `q1`…`q4`), `header` at most 16 characters, `question` 3-300 characters, 2-4 options with a unique `label` (1-60) and a `description` (0-200), `multi` for checkboxes, `reason` optional and at most 300 characters. An option named "Other" / "Something else" / "Other (specify)" is removed — the page always adds its own free-text box. Parsing is lenient (a top-level array, `choices` as an alias of `options`, plain strings as options, trailing commas, a `json` fence inside), and only a **closed** `nd-ask` fence at top level counts: one inside another fence is an example, an unclosed one is still being written and the page shows "The AI is preparing questions…" instead of raw JSON.

What happens to a finished block is the chat's business, not a tool's: see *Questions: a turn may stop and ask* in `docs/WORKBENCH_BACKGROUND.md`. The page never rewrites the block into the answer; the model gets the GM's choices back as one user message.

## One output format per turn

A chat turn writes one of: an answer, entity text (`nd-text`), a draft (`nd-draft`), or the "here is what I understood" confirmation. Only that format's rules are
added to the prompt (`choose_output` in `turn.rs`):

- The page's switches win. With **✨ Create** and **Write as entity text** both on, the turn makes a draft.
- Otherwise the message is read. When it reads as both ("Опиши новую фракцию"), "new / create / make" (новый, создай, сделай) gives a draft and anything else entity text.
- The page's opening text loses the sentences that contradict the format: "do not invent canon" for everything but a plain answer, the citation request for entity
  text and drafts, and the written `<think>` block for a model that thinks by itself.
- What the model invented goes into the notes block (entity text), into `secrets` (drafts), and is not asked for in long-text sections.
- **Small and Compact models** get the inline-variant rules only when the message asks for options, and in assume mode no block of assumptions (so no "assumed"
  card): one line tells them to decide and state the assumption.

## Questions: the newer fields (pass 3)

Beyond `id`, `header`, `question`, `multi` and `options`, the cleaner (`ask.rs`) keeps:

- `recommended` (option label) and `why` (one line, shown under the question). `optional: true` folds a question into "Optional (N)"; up to 5 questions, the 5th only if optional. An unanswered optional question reads "(your choice)".
- Option `entity_id` / `kind`: an option naming an existing entity is grounded (`ground_options`) and shows a kind badge and an Open link.
- `quality`: yes/no questions become Yes/No buttons (Да/Нет in Russian), wrong-script questions are dropped, options are trimmed.
- `answered_by_world`: a question whose entity text already states exactly one option is not asked; it shows in a collapsed "Taken from your world" line (`assumed_from_lore`).
- Rounds: `round` / `rounds`; later rounds hold at most 2 questions.
- Assume mode (`ask_mode: assume`, also used by ✨ Create unless "Ask me first"): the model's recommended answers are applied, the card is `assumed` and collapsed, and **Revise the answer** continues the chat. Large models only: small and compact ones state their assumptions in the text.
- Confirm card (`kind: "confirm"`): after answered questions on ✨ Create the server adds a summary with "What should change?"; it is not a round.
- Change answers: `POST …/answer/change` starts a "Revise your last answer" continuation.
- Remember: ticking "Always" sends `remember: [ids]`; the choice is stored as a project pref (≤ 30, ≤ 200 chars each, GM-only) and added to later chat and agent prompts; Settings lists them with Delete.
- Stats: `GET …/ask-stats` counts shown/answered/decided/left_empty/skipped per header, with no question text.
- Phones (≤ 480 px): one question per screen with Back/Next, dictation buttons and a sticky action bar.

## Creation takes and name suggestions

When ✨ Create makes several takes, each take carries a `draft`. Buttons: **Stage this**, **Stage N ticked** (`POST …/turns/{tid}/variants/stage {picks, edits?}`) and **Mix…** (`POST …/variants/mix {fields, edits?}`). Staged ops use the `take-{tid}` prefix so a regenerate does not drop them. Choosing a take also stages its draft. The ✨ chips beside name/title/summary/hook/motto call `POST /api/ai/projects/{pid}/suggest {field, kind, draft, n, style}`; existing names and aliases are removed from the list, and for a name or title so is anything that reads as a sentence (a source mark, a full stop, more than 8 words). A long text's outline likewise drops headings that are sentences and uses the layout's. Everything is GM-only and never auto-applied.

## Several takes of one answer: `::: variant` sections

When the GM asks for options, the model may write the takes inside one answer:

```
Three ways to hold the gate:

::: variant Wall
Shields locked, nobody gets past.
:::

::: variant Gate
Let them come in and count the ones that do not leave.
:::

Pick one, or mix them.
```

`ask::split_variants` splits them when the answer is finished: only a **closed** section outside a code fence
counts, at least two of them make a set (one is only text), and the surrounding sentences stay as the answer's
content. The page draws them as tabs. This is the cheap path — the same request, no extra GPU time; the
requested kind (several full answers, one request each) is in `docs/WORKBENCH_BACKGROUND.md`.

The model is told about both forms by `VARIANTS_TEXT`, which `ask::prompt_text` appends only while
`inline_variants` is on for the project and the turn is not already writing variants.

## Statistics: `make_stats` and the `nd-stats` block

Neither writes to the world — both end in a staged `entity_stats` draft the GM reviews (see `docs/AI_STATS.md`).

* **Agent action** `make_stats {entity_id, tier?, power?, role?, party_size?, instruction?, read_media?}`: one
  build is run and waited for inside the loop, then staged in the **agent's own project**. The observation says
  a draft was staged and tells the model not to write numbers itself; a bad entity id comes back as a readable
  refusal rather than a failed job.
* **Chat block** ```` ```nd-stats ```` holding one JSON object (`{"entity_id": 12, "tier": "2", …}`): the run is
  started detached — the answer does not wait on the GPU — and the block is replaced by
  `[[stats:RUN|Name|ENTITY]]`, which `workbench-markdown.js` draws as a chip linking to
  `/entity/ENTITY#ai-stats=RUN`. An entity that is not in this world leaves `[stats not started: …]` in the text
  instead of silently dropping the request.

`AGENT_TEXT` and `CHAT_TEXT` both carry the instruction to use these rather than invent numbers, and the tool
registry lists `make_stats` as `write_preview` / `writes_world: false`.

## Chat: the script feedback loop

When a finished chat answer contained `nd-script` blocks, the server runs them as before, then (setting `script_followup`, default on; the project's checkbox "Run scripts, then let the model see the output" stores it per project, `wb-settings`; a request's own `script_followup` wins over it) asks the model again in the same turn: its own answer plus a user message with every script's code and output. The continued answer is appended to the saved message below the first one (the first part keeps its folded `nd-output` blocks). Bounds: at most 2 follow-up rounds (a script in the first follow-up gets one more); a follow-up that would take the conversation past 85% of the model window is not sent (a line says so); the same streaming, idle timeout and long-answer rules as the first request; stopping the turn closes Studio and keeps everything written; a failing follow-up keeps the finished answer and adds a line. No script, no extra request. Code: `turn.rs` (`stream_answer`, `FOLLOWUPS`).

## Full Backup

`/admin/backup.zip` also carries the made files in a form that can be opened without restoring: `made-files/<project id>-<project name>/<file name>` plus `made-files/manifest.json` (id, world, project, name, format, size, path in the zip, `replaces`, source, job, created). Files that share a name (revisions) get `(id N)` in the later ones. They are read from the VACUUM snapshot one at a time. The same bytes are in `world.db` (`ai_made_files`), which is what a restore uses: the staging step skips `made-files/`, so a restore is unchanged. The zip is larger by the made files' size (up to 200 MB a project); the existing free-disk guard (`snapshot_fits`) is unchanged because the zip is streamed, not written to disk.

## `run_script`

`{code, data?, evidence_query?, seed?}` returns `{ok, output, value, ms, truncated}` or `{ok: false, error}`.

The engine is Rhai with no module loading (`import` is gone), no clock or `sleep`, no `eval`, and no file, network or process functions (the engine simply has none). Limits per run: 3 million operations, call depth 24, expression depth 48, strings 200 000 characters, arrays 20 000 items, maps 4 000, output 24 000 characters, script 40 000 characters, 4 seconds of wall time; it runs on its own thread so a panic or a runaway only loses that run. The script reads only `DATA` (the JSON in `data`) and `EVIDENCE` (an array of passage texts for `evidence_query`, from the project's sources).

Added functions: `d(sides)`, `roll("4d6kh3")` (a map with `total` and `detail`), `rand_int(a, b)`, `rand_float()`, `chance(p)`, `choose(array)`, `shuffle(array)`, `weighted_choice(items, weights)`, `to_json(v)`, `parse_json(text)`, `md_table(rows)`, `csv_text(rows)`, `csv_rows(text)`, `round_to(x, places)`, `binomial(n, k)`. `seed` makes `d`, `roll` ... repeat.

## `roll_dice`

`{notation, times?: 1-100, seed?, target?}`. Notation: terms joined by `+`/`-`: `NdM`, `dM`, `d%`, `NdMkhK` / `klK` (keep highest / lowest), `dhK` / `dlK` (drop), plain numbers; at most 500 dice. Answers every roll with its dice, the minimum, maximum and mean, and with `target` the chance of the total being at least it. The odds are exact (convolution) except with keep/drop, where they are a 40 000-roll simulation (`odds_are_simulated: true`).

## Safety

* All routes are GM-only (the same gate as the rest of the Workbench; a player gets 403, tested). Files are served only by those routes, never from `/uploads` or any static folder, so GM-only text in a file cannot be reached from a player page.
* Downloads carry `X-Content-Type-Options: nosniff`, `Cache-Control: private, no-store`, a CSP with `default-src 'none'; sandbox`, and html/markdown/csv/json preview is served as text or sandboxed.
* Made files are not read back into player-visible evidence; they are not a source unless the GM adds them (see below). The player evidence preview never reads project sources at all.
* The model is told that files are GM-only, but it can still put secrets in one, as it can in any answer: that stays the GM's call.

## Files

`world_workbench/script.rs` (Rhai, dice), `docs.rs` (Markdown model, html, docx, xlsx, csv, zip), `pdfdoc.rs` (PDF writer and font subset), `files.rs` (storage, serving, reading), `tools.rs` (dispatch, chat blocks); UI in `static/js/workbench-files.js` (Node test `rust/nd-gateway/tests/workbench_files.js`); Rust tests in each module and `rust/nd-gateway/tests/world_workbench_tools.rs`, plus a chat case in `workbench_turns.rs`.

## Drafts: how a staged world change is made, checked, reviewed and undone (WB-02 .. WB-09)

- **Hidden by default (WB-02).** Anything the Workbench creates is GM-only. Only a payload with a real boolean `visible_to_players: true` on a project that does
  not auto-apply is shown to players (`"true"` as text is not enough).
- **One shape for an entity draft (WB-04).** `drafts::normalize_entity` cleans every entity draft when it is staged: kind (the project default, else
  `character` with a warning), subtype, summary, tags and aliases as lists, folder, relations (`{to, type}`, resolved by id / exact name / alias only), template
  fields and a GM-only provenance note. What was cut or left out is listed in `checks.warnings`. Apply writes the entity, its aliases, template fields, first revision
  (source "Workbench (project)"), the note and the relations in one transaction. A rules draft appends a section to the rules (WB-03).
- **Duplicates (WB-06).** A staged create carries `checks.dupes` (`[{id|change_id, name, kind, how, score}]`; `how`: exact, alias, normalised, translit, similar)
  from the world and from the project's other pending drafts. The agent's `stage` action refuses a *sure* duplicate (exact / alias / normalised) and tells the
  model which entity exists, unless the payload says `allow_duplicate: true`.
- **Undo (WB-05).** Undoing a created entity deletes it (no tombstone) only while nothing happened to it since; otherwise 409 with `reasons`. Undoing an entity update
  that drifted answers 409 with `current` and `fields`; `{"force": true}` puts the old text back anyway. The page asks before forcing.
- **Updates (`world_workbench/update.rs`).** Applying an update to an entity writes its columns, fills template fields (matched against the entity's own
  template), adds connections and a GM note. The kind and an existing template are never changed. Everything not taken is listed on the card as `checks.not_applied`
  (`{code, name?, value?}`, worded by the page), before and after Apply. A draft is refused (409, `fields`) only when a field it writes was changed since it was
  staged; added tags and other names never conflict. Undo takes back only what that change wrote; a note edited since stays. Under auto-apply a draft never
  changes who sees the entity. A merge (`…/retarget`) brings connections, fields, the GM note and the new name (as another name), keeps hidden blocks, and lists
  what it did not use; `{"add_below": true}` puts an unused description after the entity's own. Changes applied before this still undo as they did.
- **Review (WB-07 .. WB-09).** `…/edit`, `…/retarget` (merge a new-entity draft into an existing entity: fill, append or replace; replace needs `confirm_replace`)
  and `…/apply-many` (a report per id). The page (`workbench-review.js` on `workbench-drafts.js`) groups drafts by kind, shows duplicate badges with
  "Merge into #id instead" / "Keep as new", a diff for updates, an edit form, and a bar that applies or discards the ticked ones and says which failed and why.
- **Sets (`world_workbench/sets.rs`).** A connection may name another draft that is still waiting (by name, other name, or `to_change`: its change id). It is
  kept on the applied change as `checks.waiting_links` and made when that draft is applied (or merged into an entry), in either order. A name that two such drafts
  share is not guessed: the card lists it as not connected. An entry that existed before the drafts wins over a draft of the same name. A connection between two
  drafts counts as written by both, so undoing either removes it.
- **Apply all stops duplicates.** `…/apply-many` holds back a new entity whose name the world already has (exact, alias or normalised; the Entities tab's
  rule), including one made earlier in the same run. The result says `held: true` with `duplicates`; `allow_duplicate: [ids]` creates it anyway. The card offers
  Merge, Create anyway and Skip (it stays a draft). The single `…/apply` route does not stop.
- **Undo this set.** Two or more changes applied by one `apply-many` share `checks.set`. `…/changes/undo-set {set}` takes them back, last first, with the
  set's own connections; an entry edited, noted or connected by someone else since stays and is named (`kept: [{id, name, reasons}]`).
- **The card.** An open draft of an entry shows the description as the page would, secrets, the GM note and template fields; the form has a list of the
  world's kinds. Each connection is marked `exists`, `set`, `ambiguous` or `missing` (`links` in the change list), with "Choose entry" and "Make a draft".
  On a phone the open card's Save and apply / Discard bar stays on screen. The Put picker also finds entries by their other names.

## Entries that fit the world (pass 4, `world_workbench/world_fit.rs`)

- **Entries to connect to.** A request that makes entries (✨ Create, the Entities tab's writing step, Make several, Make drafts from this) is given
  a list of existing entries, those its words name first, then those the source search finds: at most 8 for a Small model, 10 for Compact (names and kinds
  only for both), 20 for Large (with a short summary), with a token cap each. The agent is not given the list: it searches the world itself. An entry players cannot see is never in the list (a GM who tags or names one has it read as an entry, with the `[gmonly]` rule).
- **Entity text** is told the names of the kind's template fields and the tags in use.
- **Make several and Make drafts from this** take the composer's tagged entries, creativity, length (while ✨ Create or entity text is on), "Look at pictures"
  and model size. Once per run, not per item, they read the tagged and named entries, have their pictures described, and add a few search passages and the list
  above, all capped by the model's size; the style guide and the project's writing preferences go along. A batch keeps these in its job, so Continue uses them
  again; the form shows what was read. The description of a picture is used, the picture itself is not attached to the writing requests. Length over 1,500 words
  is cut to 1,500, and over 250 the grammar's length bound on the description is dropped. Without a chosen creativity above "Stick to the lore", Make drafts
  from this still invents nothing.
- **Which model writes.** The batch form, the Entities tab and the drafts under an answer name it. When the chat's model differs, the form and the tab say that
  switching means a reload, and Make drafts from this asks first.
- **Check against the world** stays a button on each draft. It also runs by itself after a batch, Make drafts from this and a chat's new drafts, but only for a
  model known to be large (its name or profile says more than 12B, or "small model" is switched off); a model of unknown size is not sent requests nobody asked
  for. It waits for the chat, blocks nothing and only adds its result to the draft's card.

## Fill thin entries (pass 5, `world_workbench/thin.rs`)

Entities tab → **Fill thin entries** lists entries that say too little, counted without a model: no summary, a description under 40 words, no tags, no
connection or link, or a summary that never uses the entry's name or other names (`GET /api/ai/projects/{pid}/thin`, GM only; the Campaign Summary is left out).

Tick up to 10 entries and what to fill. The job (`POST …/thin {entries, fields, output_language?}`, playbook `fill_thin`, fields `summary`, `body`, `tags`,
`links`, `unnamed`) asks the import model once per entry, waits for the chat, and can be stopped and continued; one runs per project, and a server restart marks
it interrupted. It only makes **update drafts** for Drafts & Changes, whatever auto-apply says:

- Only what is ticked and still missing is filled. A description is added after the one there is, tags and connections are added, visibility and names never change.
  Only the ticked name fix replaces a summary, and only with one that does name the entry.
- The model reads the entry, the entries it names or is connected to, up to 4 that mention it, and their pictures (as "Look at pictures" says). Hidden blocks,
  hidden entries and hidden pictures are left out, because players may see the result. It is told to use only these and leave a part empty when they do not say.
- The draft's card is marked **Filled by AI**, names the filled parts, the names it could not connect, and a language that differs from the entry's own. The
  entry's own language is used when none is chosen.

**Also make a draft.** When the Entities tab's writing connects an entry to a name the world does not have, the name is offered under Connections. The button makes
a draft with that name only; the connection is made when both entries exist, in either order (for an entry being edited, a second draft adds the connection).

## The Entities tab (docs/ENTITIES_TAB_PLAN.md, passes 1 to 4)

Workbench → **Entities** makes one entity at a time, filled in by hand or with the AI's help. A draft is kept on the server
(table `ai_entity_drafts`, routes `/api/ai/projects/{pid}/entity-drafts…`) and saved while typing, each field with its own revision, so two devices cannot silently overwrite
each other. **Create** goes through the same staged change as other drafts (`world_workbench/drafts.rs`): the entity is hidden from players unless the box is ticked, the GM
note becomes a hidden note on it, and **Undo** removes it and opens the draft again. Links: `/workbench?new=1#entities` and `?idea=…` start a draft. Deleting a draft cannot be undone.

**AI steps** (`world_workbench/entity_run.rs`, prompts and readers in `entity_steps.rs`). **Write it now** asks for the whole entry as plain Markdown, puts the text into name, summary, description and GM note, then reads kind, tags, relations and template fields with one schema-bound request (as `prose.rs` does).
**✨** beside a field offers Suggest, Improve, Shorter, Longer, Fix language and a wish of your own. The AI fills only empty fields; for a field with text it leaves a suggestion (Use instead / Add below / Dismiss, then one Undo). A `[gmonly]` part is never sent and comes back where it was.
A step is an `ai_project_jobs` row (playbook `entity_step`): one per draft, `POST …/run`, `…/stop`, `…/offer`; the page asks for the draft every second while it runs, so a reload picks it up again. Failed steps are listed with the jobs, finished ones are not. An answer cut at the length limit keeps its complete part and offers **Continue writing**.
**Questions** (`world_workbench/entity_ask.rs`, page `static/js/workbench-entities-ask.js`). **Ask me questions first** shows up to three questions (two on small models) with clickable options, the Chat's card. Several answers, own text, "You decide" and **Skip questions** are there on every card; **Ask others** / **Ask more questions** works twice per draft. When the model gives prose, too few options or fails, a built-in set for the kind (English or Russian) takes its place and says so. Answers go to **Write it now** as facts to keep; the field ✨ helpers do not get them. Half-picked answers that were not sent are kept in this browser only. `POST …/entity-drafts/{did}/answers`.
**Ideas for it** (`world_workbench/entity_ideas.rs`, page `static/js/workbench-entities-ideas.js`). Cards for the kind, names, what is already in the world, connections, hooks, gaps and contradictions; after **Send answers** or **Skip questions** they are asked for once. The kind the words suggest, duplicates, gaps and the entities the idea names need no model. Small and Compact models get one request each for names, connections and hooks; a Large one gets two. Only existing entities can be connected, a contradiction needs a quote found in its source (**Check against the sources**, never blocks Create), and a hook naming a hidden entity can only go to the GM note. The GM note and `[gmonly]` parts are not sent. **Put this into it instead** puts one part of the draft into the existing entity with the Put sheet. `POST …/entity-drafts/{did}/idea`.
Creativity, description length and language are kept per project (`wb_settings_json.entity_tab`), apart from the Chat's options. Without a model server the form works as before. Tested against a scripted Studio only, not a real model.

## A theme in an answer: the `nd-theme` block (TH-14)

An answer with a closed block fenced ```` ```nd-theme ```` (the format the theme page's chat prompt asks for, `docs/WORLD_THEMES.md`) gets **Preview as theme**
under it. It posts the block as pasted text to `POST /worlds/{id}/theme/draft/import`, with the checks of any import, so it becomes the person's draft and nothing
is live before Apply; a refusal (not the GM or owner, cut off, not JSON) is shown beside the button.

## Paste-ready entity text: the `nd-text` block (WB-28)

When the GM asks the chat to write or describe an entity ("Write the description of the Arena", "Опиши гильдию воров") the answer is the text itself, not an analysis.
The mode is on when the composer's **✍ Write as entity text** is pressed (one message), when the request says `paste_ready: true`, or by itself when the text
matches `paste::wants_entity_text` (a writing verb and an entity word, English or Russian); `paste_ready: false` turns it off. The last message of the prompt then carries
`paste::PASTE_READY_TEXT` (`PASTE_SHORT` for small and compact models): one fenced block per field,

````
```nd-text field: summary
The Arena under Lattis hosts duels at dusk.
```
````

(`name`, `summary`, `description`, any other template field the GM asked for), clean prose in the world's voice and in the language of the request, no citation
marks, bracket labels, bold labels, headings or evidence quotes, and a last `field: notes` block ("Notes for you (not part of the text)") for what is unsure.
Questions come first when answers are needed; with variants every variant holds its own blocks.

`paste::clean_paste_text` runs over every `nd-text` block when the model's answer is finished (`stream_answer`, so also for each variant): it removes `[[…]]` chips,
`[S1]` / `[S1, S2]` marks, one- or two-word `[Label]`s that are not links, bold marks around such labels, and every `**` on a line whose marks do not pair up
(`How it is **[Proposed]** to operate:**` becomes `How it is to operate:`). The page has the same cleaner (`wbPaste.clean`) for what streams in before then.
Each closed block is drawn with **Copy** and **Put into…**: an existing entity (a staged GM-only *update* draft of that one field, reviewed in Drafts & Changes) or a
**new entity** from all the fields of that answer or variant (a staged create draft; it asks for a name when there is no `name` block). Name, other names, tags,
folder, subtype and template fields go to their own places, the notes block becomes a GM note on the new entity (never part of its text), and a block no template
field takes stays in the description under its own name. The kind the text is about is preselected (`create_ctx::kind_hint_of`: whole words; of words side by side
the last is the head in English, the first in Russian). **Replace** keeps the old text's hidden blocks unless the GM ticks to remove them (`drop_hidden`).


## Making entities from the chat: ✨ Create, the `nd-draft` block, draft chips, "Make drafts from this" (WB-11 .. WB-15)

- **The creation brief (`world_workbench/create_ctx.rs`).** On a *creation turn* the last message of the prompt gets `tools::DRAFT_TEXT` (`DRAFT_SHORT` for small and compact models; how to write an `nd-draft` block)
  and a deterministic brief about this world: the kinds with their subtypes, the template fields of the kind being made, the names that kind already uses
  (those that share words with the request first), folders and tags in use (most used first), one example body of that kind (never a `[gmonly]` part, never the
  Campaign Summary) and the headings of the rules. It is cut to 1,500 tokens (2,500 when the model window is at least 32k), never above 5 % of the window
  (`create_ctx::budget_for`), and is the same for a world of 10 or 10,000 entities. A Large model with a window of 64k or more gets 5,000 tokens and 150 names. Small and compact models get a shorter one (`brief_short`: the chosen kind, at most 15 names, about 250 tokens). A creation turn is: the composer's **✨ Create** (one message, optional kind),
  a project whose question mode is `creation`, or a request with a creation verb and a thing (`create_ctx::is_creation_request`, English and Russian).
- **Two steps for Small and Compact models (SM-16, `prose.rs`).** On a ✨ Create turn such a model is not asked for JSON: it writes plain Markdown (`# Name`,
  `Summary:`, the description, `Secrets:`, and `Update: <id>` for a change). The server then makes one schema-bound request (thinking off) for kind, tags,
  relations, template fields and secrets, and stages the drafts with chips under the text. The body is always taken from the written text; what is marked as a
  secret (also `[gmonly]`, "GM only:", «Секреты:») goes to the GM-only part, and a sentence the extraction calls secret is moved there. When the extraction fails,
  or the server refuses the schema, the draft still holds name, summary, body and secrets (a refused schema is asked again without it). An answer with no name
  line (a question, a plain reply) makes no draft. Takes and rewritten takes are read the same way. A turn that is a draft only because the project asks before
  creating keeps the one-step block.
- **Broken blocks (SM-17, `blocks.rs`).** Before anything reads an answer, a fence after text on the same line, a literal `\n` after the info string, a closing
  fence glued to the JSON and a block left open at the end are put right; code fences inside a block are counted. An answer cut by the length limit or an error
  leaves an open `nd-file`, `nd-script` or `nd-stats` as written, so nothing half made runs. An entity text (`nd-text`) that was cut or stops mid-sentence also stays open, so the page still offers **Continue writing**. JSON of an `nd-draft`, `nd-stats` or `chart` block that cannot be
  read gets one repair request (at most two per answer), accepted only if it adds no name, id or number that the block did not have. Scripts are never repaired.
- **The `nd-draft` block.** The model writes one JSON object, or a list of at most 8, inside a fenced ```` ```nd-draft ```` block (lenient JSON: trailing commas, a
  cut-off tail, an `items` / `entities` / `drafts` wrapper). When the answer is finished the server stages every entity as a **draft** of this project through the
  same normaliser as every other draft (`drafts::stage_block` → `stage_change`; operation id `chat-{turn}-{block}-{k}-{tag}`) and replaces the block with
  `[[draft:CID|Name|kind|flag]]` (`dup` = the world or another draft already has this name, `upd` = it changes an existing entity) or
  `[draft not staged: why]`. `{"update": 12, …}` stages an update of entity 12. At most 8 entities and 3 blocks per answer. **The chat never applies a draft,
  also under `auto_apply`**; new rows are GM-only (WB-02). With variants nothing is staged until a take is chosen. Asking the same question again discards the
  still-untouched drafts the old answer staged.
- **Chips.** `[[draft:…]]` is drawn as a chip with **Review** (opens Drafts & Changes), **Create** / **Apply change** (writes it, hidden from players) and **Discard**;
  the result stays on the chip.
- **Make drafts from this** (`POST /api/ai/projects/{pid}/drafts/from-text` `{text ≤ 20,000, kinds?, default_kind?}`; GM-only). One request through the document
  importer's three-try ladder (schema JSON → plain JSON → `=== Name` lines) with the brief and the text as data; at most 12 entities, each staged like a chat draft
  (`operation id text-{hash}-{k}`, so a repeated click does not duplicate). Answers `{ok, staged: [{id, name, kind, flag}], skipped, cut}`. The agent path stays as
  **Give to the agent…**.
- **The agent.** Its system text carries the draft shape and a brief of 800 tokens, and the action `stage_many {drafts: [≤ 10]}` stages a batch in one step with
  one observation line each (warnings included; a sure duplicate is refused with the id of what exists).
- Not verified against a real model: whether Inkling 2 Mini / Qwen3.8 27B keep to the `nd-draft` JSON; the ladder and the lenient reader are the fallback.


## Structured entity text, creativity and length (WB-41, WB-42)

**Structured entity text (WB-41).** On a paste-ready turn the prompt carries `paste::PASTE_READY_TEXT` plus the layout of the entity's kind (`paste::skeleton_for`:
character, location, faction, item, creature, quest, event, rule/lore; each a named constant under 520 characters) and the format. **Format** (next to
✍ Write as entity text): *Structured* (default; `# Name`, tagline, bold labels, `---`, `##` sections, lists, tables, `>` quotes), *Plain prose*, *Short*. The name is plain text,
the summary is 1-2 plain sentences, the description is markdown. `clean_paste_text` keeps headings, lists, tables, links and quotes and removes `[Proposed]`,
`[S1]`, `[Open]` and unpaired `**`. The nd-text block shows the description rendered by `POST /api/ai/projects/{pid}/render-md` (the entity page's `render_md` plus
its name auto-linking; ≤400,000 characters); **Show markdown** shows the raw text, **Copy** copies the raw markdown and **Put into…** stages it unchanged.

**Creativity (WB-42).** *Stick to the lore* / *Fill small gaps* (default) / *Be inventive* / *Wild* (`tune::creativity_text`) as a prompt block, and a temperature nudge
(×0.6 / 1 / 1.15 / 1.3, 0.2..1.5) used only when no explicit temperature was set (request > project > profile > settings; an explicit value always wins). Inventions are
listed in "Notes for you".

**Length (WB-42).** Presets or a number of words, **10 to 10,000**. The target goes into the prompt (with a per-section hint) and into `max_tokens`. After the answer
a bar offers **Shorter** / **Longer** (regenerate at 60 % / 160 % of the target) when the text is more than 35 % off, and **Continue writing** when the nd-text block was
cut off (unclosed fence). For long targets there are two modes: **In one go** (while prompt + target + thinking reserve fit 85 % of the window) and **Section by
section**: a background job (`world_workbench/longtext.rs`, playbook `long_text`, `POST …/long-text`) that makes an outline (the kind's headings, or the model's), then writes
each section in its own request told the world brief, the outline and what the earlier sections established (after each one, a short call lists up to 6 facts and the names it used; the next request gets those lists and the last 600 characters written). A Compact or Large model also gets the earlier sections themselves while they fit in 30 % of the window, as the same messages as before, so the model server reads only what is new; after the last section one check lists repeated scenes and changed names in the job's details (it changes nothing). A Small model's sections are about 400 words. The text goes into ONE GM-only draft that grows
section by section. Progress, **Cancel**, and **Continue** (after a cancel, an error or a server restart; only missing sections are written) are in the jobs list. One long text
runs per project at a time. The estimate (words, tokens, share of the window, sections, minutes) is shown before starting: `POST …/length-estimate`.

*Assumptions, not measurements* (named constants in `tune.rs`): 1.33 tokens per English word (worst case), 2.7 per Russian word, 25 tokens/second, 8 s per request,
thinking reserve per level. Sections are recommended above 2,500 English / 1,200 Russian words (4,000 / 2,000 for a Large model). Measure them with the real models and adjust the constants.

**Options persist (WB-42, owner-decision change).** ✍, ❓, ✨, format, kind, creativity, length, mode, takes and hints used to reset after every message. They are state now:
saved in the browser at once and in the project (`GET|POST …/wb-settings`, key `composer`), restored after sending, answering a card, regenerate, another chat and a reload.
A button the GM turned on stays on until turned off; the automatic detection of "write the description of…" is still one message only. **Reset options** puts everything back.

## Small and heavily quantised models

* **Small model** (toolbar: Automatic / On / Off). Automatic turns it on for a model of 12B or less by its name, a 2-bit or XXS/XS 3-bit quant, or a context window under 16k (`world_workbench/light.rs`). The chat then gets only the tool notes the request mentions (files, dice, charts, stats) and a much shorter way of asking questions.
* **Repeat guard** (every model): an answer that ends in the same stretch five or more times over (400+ characters) is stopped, the stream closed and the copies cut.
* **Qwen3.5** has a model profile: Unsloth's sampling sets and the thinking on/off switch, no effort levels.

## What a large or a small model is given (LM-17, SM-19)

* **Lore check** (*Check against the world* on a draft): 8 passages of up to 1,400 characters; 16 of up to 3,000 for a Large model with a window of 64k or more. A Small model is asked about at most 2,800 characters of passages at a time, so it answers several short questions.
* **Batch**: a Large model with a window of 64k or more makes up to 4 entries in one call, so they can know each other. If a call comes back with fewer usable entries than asked, those are kept and the rest of the batch is made one at a time.


## Sources and citations

- Every citation of an answer has `source` (the same id for the same thing in every answer: `entity:12`, `fact:3`, `file:source-7`), `world` and `visibility`
  (`players`, `some`, `gm`, `mixed` = players but with hidden parts, `web`, `project`). The labels (`[S1]`, `[E1]`, `[W1]`) are kept with the saved turn.
- A finished answer carries `ledger` (every source it was given, once each, in the order first read, with all its labels) and `evidence_check`:
  `unknown` (labels that match no source), `uncited_count`/`uncited` (statements that name a read source's title and cite nothing), `cites_none`
  (a long answer citing nothing it read), `no_sources` (nothing was read). The check is a fixed rule, not a model: it cannot tell whether a cited passage
  really says what the sentence says, and it does not see a claim that names no source. Drafts and other code blocks are not checked.
- The players' Chronicler numbers what it gives the model (`[F1]` facts, `[S1]` entries), sends them as a `{"sources": [...]}` stream frame before the
  answer, and the page lists the cited ones. Entries follow the entry page's own rule (section level, visibility, grants) and excerpts are the asker's
  text. A fact links to `/facts` only for someone who may open it. Only the GM is told a source's visibility. Code: `sources.rs`, `ai.rs`.

## Remembered choices

A new answer takes what its request leaves out from the project's saved choices: the Think level and `preserve`, `deep`, `extra_passes`
(`wb-settings` key `run`), `creativity`, layout, length, `light`, `ask_first` (key `composer`), then the project's default Think level. What a
request says is never replaced. The Web switch is not filled in: the internet is used only when the request itself asks. A "continue" keeps the continued answer's options; answering questions and resuming keep the stored request. Agent
runs and audits read `run` too; the Entities tab's prompts now carry the remembered preference lines. The effective options are stored in the turn's
request and shown under the question ("Used: …"), including the ask mode the server chose (`assume` when ✨ Create answers at once).

## What an agent run may claim and invent (`policy.rs`)

* **Source classes**, by the source's kind: `world` (entries, notes, quests, facts, sessions, rules), `reference` (project documents and anything unknown),
  `generated` (files and reports the AI wrote) and `web`. Every citation carries it as `origin`, and an answer or report that cites `generated` text says so.
* **Intent** of an agent run: `facts` or `create`. The request's `intent` decides (the **Goal is about** list); without it, a goal that asks for something
  to be made is `create`, any other `facts`.
* `facts`: state only what a source says, whatever Creativity is set to; the finished report is checked for unsupported claims like a chat answer
  (`evidence_check` on the job). `create`: the Creativity setting (the request's, else the project's saved one) says how far to invent and nudges the
  temperature (never over one you set); invented material is not cited.
* The Think level, the intent and the creativity are kept in the job (`result.options`) and shown in **Plan & Jobs**; a run that is answered, resumed
  after a restart or continued keeps them. Chat turns already keep their own request, which the script follow-up pass uses.

## Long chats (`compact.rs`)

* Auto-compaction starts when the history passes the set share of its room (a quarter of the context window). The window is the request's, else the one the
  AI server reports, else an assumed default, so an unknown model summarises old messages instead of silently leaving them out.
* Never summarised: the newest messages, the latest request, starred ones, waiting question cards, answers with drafts to review, and a cut-off answer (with
  its question) that no finished answer has followed. A turn stopped while the summary is being written leaves the chat unchanged, as does a message starred
  meanwhile.
* The summary records why it was made (`why`: trigger, sizes, window and its source, what was kept) and the titles of the sources read (`sources`); the model
  is given those titles, and labels like `[S1]` are left out of the transcript. **Undo** puts every message back in its old place.
* Drafts and background jobs are stored outside the chat, so compaction does not touch them.
* The star route takes the message's `role` and `content` besides `index`: after a compaction a stale page gets the right message or a 409, never another one.

## Audit findings and scheduled audits (`world_workbench/findings.rs`)

An audit only reports. Nothing it does changes an entry, quest, fact, session, link or source.

**What is checked without a model** (five steps, in this order): entries (duplicate names, empty summaries, unfinished quests, hidden blocks left open, `[[wiki links]]`
that name no entry or quest); connections (links, session NPC lists and quest links that point at nothing, an entry connected to itself or to another world, a pair
stored in both directions); sources (project sources that are gone or whose copy is out of date, saved answers that cite a deleted record); facts (a fact that names
an entry changed more than a day after the fact was written); claims (saved chat answers that name what they read without citing it, or cite a label that names
nothing; answers made with ✨ Create are skipped).

**Findings** are rows (`ai_audit_findings`), one per thing found, per project. The same thing is not listed twice. *Dismiss* keeps it away for good (a stale fact comes
back if the entry changes again); *Resolved* brings it back if it is found again; a rule finding that is no longer found is closed by itself. Each lists the pages it
is about, with their stable source ids. Open findings are counted on the project, in **Continue work** and on the Audit tab.

**When an audit runs** only when asked: **Check for problems now** (or `POST …/audit/run {"model": false}`), a saved schedule of mode *Run audit* (1-168 h; off until
turned on), the quick and deep audit buttons (their findings are listed too), or session start (below). The model reads only when **Also let the model read** is ticked,
on the button or on the schedule: the first 12 pieces of the world, as the deep audit does. The choice is off by default and a saved schedule that leaves it out is off.

**Job.** Each run is a `scheduled_audit` job in *Plan & Jobs*: **Pause**, **Continue** and **Cancel**. Progress is kept after every step and every piece read, so a
paused or restart-stopped run goes on where it was (after a restart it waits for **Continue**). One runs or waits paused per project; a schedule that comes due
meanwhile does nothing. A report is written only when a run found something new. The schedule keeps who turned it on: if that account is no longer GM, or the
project is gone, the schedule turns itself off.

Routes (GM only): `POST …/audit/run`, `GET …/findings?status=open|dismissed|resolved|gone`, `POST …/findings/{id} {"status": "open|dismissed|resolved"}`,
`POST …/jobs/{id}/pause`, and the job routes that already exist (`cancel`, `restart`). Tests: `tests/workbench_findings.rs`.


## Starting at session time (`world_workbench/live.rs`)

Off unless **Also start when a game session is on** is saved with the project's schedule (the interval schedule itself may stay off). A saved schedule that leaves it
out turns it off. A session is *on* when a plan of this world is confirmed and it is between 30 minutes before its confirmed time and its end (start plus its
length). Then opening the project in the Workbench starts the schedule's action once: **Refresh sources**, or **Run audit** (the model reads only if that is ticked).
The GM may also pick a confirmed session (on now, coming up, or ended less than a day ago) and press **Start now for this session**.

Refused: anyone but a signed-in GM (ended sign-ins and former GMs included), a project or session of another world, a session that is not confirmed, and a second
start for the same session (two tabs or devices start it once). The background scheduler never starts it, and no player page or request does.
Routes: `GET …/live-start` (reads only), `POST …/live-start {"plan_id"?: n}`. Tests: `tests/workbench_live_start.rs`.

## Deep investigation (`/workbench/investigate`)

A separate GM-only page for research that takes several steps, so that a long run does not crowd the chat. Open it from the **Agent** tab (the goal typed there goes
along), from a job in *Plan & Jobs* (**Open investigation**), or from the badge of a question an agent job asked. Opening it starts nothing; **Start
investigation** does.

It is the agent run of the Agent tab, shown in full: same routes, same permission (GM, and the AI section), same source ledger, same recovery after a reload or a
server restart (**Continue**), same **Cancel**. It shows the steps as they happen, the card of a question the run stopped on, the report with the evidence
warnings, the drafts waiting for review, and every source read with its stable id, a link and who may see it. Read route:
`GET /api/ai/projects/{id}/jobs/{job}` (agent jobs only). The address keeps project and job, so a reload or another device finds the run.
Tests: `tests/workbench_investigate.rs`, `tests/browser/wb_investigate.test.js`.
