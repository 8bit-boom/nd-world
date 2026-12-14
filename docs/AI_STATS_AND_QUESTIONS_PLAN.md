# AI questions, answer variants and AI-made stat blocks: plan

Written 2026-12-13 by the planner (Opus). Sonnet carries it out item by item, without asking questions. The owner asked for two features:

1. **Questions and variants in the Workbench.** The Workbench model can stop and ask the GM structured clarifying questions (a short question, 2 to 4 labelled options
   with a one-line description each, optional multi-select, and always an "Other" free-text answer). It can also offer several **variants** of an answer
   (for example 3 takes shown as tabs, with "Use this", "Combine", "Regenerate this one" and "Make more like this") before committing to one.
2. **"AI: create stats"** on every entity (characters, creatures, items, locations, organizations ...). The AI reads the entity (text, notes, relations, custom fields,
   pictures and audio through the cached media descriptions) **and the world's own rules and stat conventions** (rules, stat blocks of the same kind in this world,
   templates, bundled rules data). It proposes a stat block in the world's own format as a **draft** with a before/after diff. Nothing is written without the GM's
   confirmation, and everything can be undone. There is also a bulk mode (a detached server job) and hooks in the Campaign Room and the Workbench.

Read with: `CLAUDE.md` (server logic in Rust only; no Python and no hybrid fallback; a Rust test for every route and behaviour; a Node test for every pure JS
helper; never touch live data), `docs/WORKBENCH_BACKGROUND.md`, `docs/WORKBENCH_TOOLS.md`, `docs/WORKBENCH_MEDIA.md`, `docs/ENTITY_HISTORY.md`,
`docs/CAMPAIGN_ROOM.md`, `docs/MODEL_PROFILES.md`, `docs/CONTEXT_BUDGET.md` and `docs/AI_ENTITY_GUIDE.md` (§1 and §2: entity templates and the built-in "Stat Block").

Line numbers are from commit `56c57d7d` on branch `claude/github-repos-review-nett3f`. If lines have moved, find the code by the function name.

Another agent works on the microphone plan on the same branch (files `mic*`, `live_segments*`, `nd-mic-*`, `session-detail.js`, `stt.rs`, `docs/MICROPHONE*`).
Nothing in this plan depends on those files, and no item edits them. `lib.rs` and `startup.rs` are shared: keep edits there small (one `handles`/`serve` block,
one `ensure_*` call, one sweep call) so merges stay trivial.

---

## 1. Findings (with evidence)

### 1.1 What exists and is reused

* **Server-side chat turns** (`rust/nd-gateway/src/world_workbench/turn.rs`). The page posts the question (`start`, `:614`). The server runs the turn detached
  (`run_turn` `:392`, `turn_body` `:442`). It writes the text into `ai_chat_turns` and the saved chat as it goes (`Progress::flush`, `finish` `:306`). The page polls
  `GET …/turns/{id}?from=N` (`get` `:804`, `view` `:775`). Cancel is `cancel` `:819`, and the restart sweep is `sweep` `:856`, which touches only `status='running'`.
  One running turn per chat (409), a `client_key` makes retries idempotent, and follow-up requests already exist (the `nd-script` output round, `:563-608`).
  **A question can reuse exactly this shape:** "waiting" is a status that is not `running`, so the sweep and the 409 check leave it alone.
* **No native tool calling.** The agent sends one JSON action per step, and the reply is forced with `response_format: json_schema`
  (`agent.rs` `agent_schema` `:91`, `think::deliberate` `:178`). `ai::generate_chat_format` (`ai.rs:1408-1491`) retries in plain mode when Studio refuses
  `response_format` (`:1445`). The chat uses fenced blocks that the server runs when the answer is finished (`tools.rs` `CHAT_TEXT` `:27`, `apply_directives` `:108`).
  An `nd-ask` fence and `::: variant` sections fit this pattern.
* **Sampling layers and Effort.** Request > project (`wb-settings`) > model profile > model override > global (`world_workbench/settings.rs`, `ai.rs` `call_options`
  `:110`). Structured or short calls on a profile model run as "not thinking" unless a level is chosen (`task_think` `:171`). The leak guard is
  `strip_leaked_reasoning` (`ai.rs:1493`), and long input/output handling is in `long_io.rs` (`condense_long`, `known_window`).
* **Staged changes.** `stage_change` (`world_workbench.rs:294-401`; kinds entity, quest, fact, rule, session and random_table at `:300`) and
  `apply_change_response` (`:597-1062`) give operation-id replay, a field-drift 409 and `before_json` for undo (`UndoChange` `:2748-2795`).
  The entity history records Workbench changes (`entity_history::record_change`, source "Workbench change").
* **Entity history** (`entity_history.rs`). `TRACKED` (`:23-26`) already includes `custom_fields_json`. It has a line diff (`diff_lines` `:276`, `compact_diff` `:324`),
  revisions and restore.
* **Media reader** (`world_workbench/media.rs`). It keeps a per-file cache `ai_media_reads` that is world-scoped, not project-scoped. It checks `is_vision`
  (`vision_capable`) and transcribes audio through `stt.rs`. The per-item logic sits inside the job loop `run` (`:418-512`) and is not callable for one entity on demand.
* **Job patterns.** `campaign_summary.rs`: detached, chunked, resumable partials, cancel, a registry of abort handles, sweep and GM-only access. `startup.rs:1834-1840`
  marks running Workbench jobs as errors only for `playbook IN ('agent','deep_audit','media_read')`, so **a new playbook name must be added there**.
* **Rules text.** `retrieval::world_rules_markdown` (`retrieval.rs:524`) returns the world's `rules_md`, or the bundled core rules when it is empty. `rules_sections`
  (`:157`) splits the text by headings.

### 1.2 How stats are stored today (four places, no single convention)

| Where | What | Evidence |
|---|---|---|
| **Entity custom fields** (`entities.template_id` + `entities.custom_fields_json`) through an **entity template** (`entity_templates.fields_json`: text, number, textarea, select and list fields with `item_fields`) | A built-in **"Stat Block"** template (slug `stat-block`, no kind restriction) is seeded at start-up with `attackPool` (text, default `1d10`), `defensePool`, `health` (number, 5), `armor` (number, 0), `speed` and `abilities` (a list of `{name, effect}`). Also "NPC Details" (title, age, gender, status). Values are stored as **strings** (`"18"`). | `startup.rs:1206-1225`; seed in `rust/nd-render/data/app_data.json` key `seed_stat_block_fields`; `docs/AI_ENTITY_GUIDE.md:276-360` |
| **The combat tracker reads custom fields.** `entity_combatant` takes health from `health`/`hp`/`flesh`/`max_hp`/`max_health`/`hit_points`, armor from `armor` and the initiative bonus from `speed`/`initiative`/`init`. | So structured fields are **mechanically useful** (they become combatants) and a Markdown section is not. | `edits/combat.rs:575-596` |
| **Body Markdown `## Attributes` section** with `* **Key**: value` lines | `parse_stats` reads `## Attributes`, `## Entry` and `## Profile` sections. The entity page shows them as a "⚙ Attributes" or "✦ Details" card, **only for kinds item and feat**. The editor shows an "Attributes" row editor for item and feat ("key-value stats that appear in table columns"). The bundled N&D equipment data uses the same format (`"Attributes": "* **Rarity**: …\n* **Damage**: 1d6+3\n* **Cost**: 4000 …"`). | `rust/nd-render/src/text.rs:186-245`; `assets/templates/entities/detail.html:95-110`; `assets/templates/entities/form.html:123-127, 478-530`; `assets/game_data/weapons.json` |
| **Player characters** (`player_characters`: `stats_json`, `custom_fields_json`, sheet templates in `sheet_templates`, three built-in systems: N&D default, Asterion, Hunt in the Moonlight) | A separate system with derived maxima (HP, Shock, PP, MP). It is not the entity kind "character". | `docs/AI_ENTITY_GUIDE.md:17-31`; `startup.rs:1172-1205`; `edits/combat.rs` `pc_combatant_db` |
| **Free text** | Many bodies hold stats as prose or bullets in any section. | sample bodies; not counted |

Other facts that matter for the design:
* **Raw HTML in a body is escaped and shown, not hidden** (`nd-render/src/md.rs:4`). So **HTML-comment markers (`<!-- … -->`) cannot be used** as invisible section
  markers: they would appear on the page. The stable marker has to be a visible heading (`## Stats` / `## Attributes`).
* `[gmonly]…[/gmonly]` hides text from players on the page (`md.rs:201`, `nd_perm::gmonly`).
* **Custom fields are shown to every viewer of a visible entity.** `detail.html:121-150` does not gate them. Verified by reading only; `idpages.rs` builds `custom_sections`.
* **The Workbench cannot see stat blocks held in custom fields.** The `get_entity` read tool (`world_workbench.rs:251-256`) and the ranked entity corpus
  (`world_corpus`, `:1388-1440`) read only name, summary and body. Few-shot retrieval of "existing stat blocks of the same kind" needs this fixed (AQ-13).
* **Bundled rules data in the image.** `assets/game_data/*.json`, which has damage and cost, is **not copied into the Docker image** (`Dockerfile:53-55` copies only
  `assets/templates` and `assets/maps`). The compiled-in `app_data.json` has `catalog_equipment` (227 items: name, category, cost, rarity; **no damage**),
  `core_rules_md`, `system_digests` (Asterion, Hunt in the Moonlight) and `combat_rulesets` (with `hp_label`). Stats can only cite those.
* **The staged-change flow has no custom fields.** The entity `before`/apply/undo covers only name, summary, body, subtype, tags, folder and visibility
  (`world_workbench.rs:346-356, 880-945, 2772-2795`). A stats draft needs its own change kind (AQ-18).
* **Workbench routes all live under a project** (`/api/ai/projects/{pid}/…`, `parse_route` `:95-158`), and so do `ai_project_changes` rows. An entity-page feature
  therefore needs a project to stage into (decision D7).

### 1.3 Real bugs met while planning

| # | Bug | Evidence | Fixed by |
|---|---|---|---|
| B1 | **The entity editor duplicates stat bullets and can delete text.** `parseBodyIntoEditor` collects every `* **Key**: value` line of the body when there is no `## Attributes` block, and the submit handler prepends them as a new `## Attributes` block. Both run for **every kind** (only the visibility of the section depends on item/feat). The strip regex has no `m` flag, so it only removes a block at the very start of the body. I reproduced the logic in Node: a creature body `A wolf.\n\n## Stats\n* **Health**: 18 …` becomes `## Attributes\n* **Health**: 18 …\n\nA wolf.\n\n## Stats …` on the first save, and on the second save **"A wolf." is deleted**. A mid-body `## Attributes` block gains a duplicate copy on every save. AI-written stat sections would trigger this immediately. | `assets/templates/entities/form.html:478-530`, `:548` (always called) | AQ-12 |
| B2 | **Renaming a Workbench chat rewrites its messages from the page's copy.** The page whitelists message fields when it loads a chat (`workbench-chat.js:137`, `:220`) and posts the whole list on rename (`:374-380`). `SaveChat` rebuilds the messages from a field whitelist (`world_workbench.rs:3062-3120`). Every field added later (questions, answers, variants, a `waiting` state) would be **silently dropped by a rename**. | as cited | AQ-01 |
| B3 | Existing stat blocks in custom fields are invisible to Workbench retrieval and to `get_entity` (above). | `world_workbench.rs:251-256, 1388-1440` | AQ-13 |

### 1.4 What was verified in this planning session, and what was not

* Verified by reading code: everything cited above. B1 was verified by running a faithful copy of the two functions in Node, not in a browser.
* **Not verified:** how Inkling 2 Mini and Qwen3.8 27B actually follow the `nd-ask` / `::: variant` formats or the stats JSON schema; whether Unsloth Studio
  honours `response_format: json_schema` for these models (the code already falls back to plain mode); vision on a real model; the Android app's sheets (they are in the
  sibling repository, not here); whether custom fields should be hidden from players (a product decision, OD-6); performance on a 16 GB GPU (designed for
  sequential calls only).

---

## 2. Design decisions (with reasons)

### D1. The ask block: a JSON fence in the answer

The model writes an optional short preface, then **one** fenced block, and nothing after it:

````
I need two choices before I build this.
```nd-ask
{"questions": [
  {"id": "tier", "header": "Tier", "question": "Which tier should this enemy be built for?", "multi": false,
   "options": [{"label": "Tier 1", "description": "Street level: a fair fight for a new party"},
               {"label": "Tier 2", "description": "Veterans: needs teamwork"}]},
  {"id": "role", "header": "Role", "question": "What is its job in the fight?", "multi": true,
   "options": [{"label": "Bruiser", "description": "Soaks hits up front"},
               {"label": "Sniper", "description": "Hurts from range, flees in melee"},
               {"label": "Controller", "description": "Conditions and terrain"}]}
 ],
 "reason": "The rules define four tiers and the entity does not say which."}
```
````

Normative spec (Rust `world_workbench/ask.rs` and JS `workbench-ask.js` agree):
* `questions`: 1 to 4 (more: the first 4 are kept). Each one has:
  * `id`: `[a-z0-9_-]{1,32}`. When it is missing or repeated, the server sets `q1`…`q4`.
  * `header`: at most 16 characters. When it is missing, the server uses the first words of the question.
  * `question`: 3 to 300 characters (required).
  * `multi`: boolean, default false.
  * `options`: 2 to 4 options, each with a `label` (1-60 characters, unique per question, case-insensitive) and a `description` (0-200 characters).
* An option the model calls "Other", "Something else" or "Other (specify)" is removed: **the page always adds an Other text box**. A question left with fewer than
  2 valid options keeps **no** options and is answered in free text.
* Lenient input: a top-level array of questions; `choices` as an alias of `options`; plain strings as options; trailing commas; a `json` fence inside the
  block. Only a **closed** fence at top level counts (not one inside another fence; an unclosed one is ignored while streaming and treated as text at the end).
* `reason`: optional, at most 300 characters, shown in small text on the card.

**Answers** (`POST …/answer`):

```json
{"answers": [{"id": "tier", "choices": ["Tier 2"], "other": ""},
             {"id": "role", "choices": ["Sniper"], "other": "and it poisons"}],
 "note": "optional words for the whole set", "client_key": "a1b2"}
```

Rules: every question needs at least one choice or a non-empty `other`. Choices must be labels of that question. A single-choice question takes at most one choice.
`other` can be up to 1,000 characters and `note` up to 2,000. **Skip** (`POST …/skip`) answers nothing.

**What the model sees next** is one user message, saved in the chat with a structured `answers` field:

```
My answers to your questions:
1. Which tier should this enemy be built for? → Tier 2
2. What is its job in the fight? → Sniper; Other: "and it poisons"
Note: …
Continue the task now with these answers. Do not ask these questions again.
```

Skip sends: `I'd rather not answer these questions. Decide yourself, say in one line each what you assumed, and continue.`

In the history sent with later requests, the asking assistant message's content is its preface **plus** a plain list of the questions and options
(`ask::history_text`), so the model knows what it asked.

**Why a JSON fence:** it streams like the existing `nd-file`/`chart` blocks, needs no tool calling, is short (so small models rarely break its JSON),
and the server can fix it leniently. The alternative, a separate structured request after every answer, costs one more GPU call per turn.

### D2. A pending question is persisted state

* Table **`ai_asks`** (one table for chat turns, agent jobs, stats runs and bulk items):

```sql
CREATE TABLE IF NOT EXISTS ai_asks (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  world_id INTEGER NOT NULL,
  origin TEXT NOT NULL,                 -- turn | job | stats | stats_bulk
  project_id INTEGER NOT NULL DEFAULT 0, chat_id INTEGER NOT NULL DEFAULT 0, turn_id INTEGER NOT NULL DEFAULT 0,
  job_id INTEGER NOT NULL DEFAULT 0, run_id INTEGER NOT NULL DEFAULT 0, entity_id INTEGER NOT NULL DEFAULT 0,
  round INTEGER NOT NULL DEFAULT 1,     -- 1st, 2nd … ask in the same task
  status TEXT NOT NULL DEFAULT 'waiting',  -- waiting | answered | skipped | superseded | cancelled
  preface TEXT NOT NULL DEFAULT '', questions_json TEXT NOT NULL DEFAULT '{}', answers_json TEXT NOT NULL DEFAULT '',
  answered_by INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL DEFAULT 0, answered_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_ai_asks_world ON ai_asks(world_id, status);
```

* A chat turn that ends with an ask is finished with **status `waiting`**. Its saved assistant message carries `state: "waiting"`, `ask: {id, questions, reason, status}`,
  and its preface as `content`. It is **not running**, so closing the page, the restart sweep (which only touches `running`) and the 409 rule have nothing to do with it.
  Reopening the chat shows the card.
* Answering is atomic: `UPDATE ai_asks SET status='answered' … WHERE id=? AND status='waiting'`. Zero rows changed means **409 "already answered"**.
* Answering **continues the same chat**: the answer message is appended and a **continuation turn** starts. It is a new `ai_chat_turns` row with `parent_id` set
  to the waiting turn, and it uses the waiting turn's saved request options (`req_json`: Effort, tier, deep read, window, template, sampling, add-files and follow-up switches).
  For the GM it reads as one conversation that paused and went on.
* A new message typed while a question waits **supersedes** it: the ask becomes `superseded`, the card is greyed out, and the new message runs as a normal turn
  (the model sees the questions and the free text in the history). Stop on a waiting turn sets `cancelled`.
* Agent jobs: the agent's in-memory state (messages, step, labels, staged ids) is saved in the job's `result_json.state`. Job status `waiting`; answering resumes the
  loop at the next step (AQ-09). Stats runs: run status `waiting`, `messages_json` on the run (AQ-17).

### D3. When the model may ask, and the limits

* Per-project setting `ask_mode` in `wb-settings`: `never`, `when_needed` (implemented default, see OD-1) or `creation` (also "ask first for creation tasks").
  `max_asks` 0-3 (default 2): the number of ask rounds per task. A "task" is the chain of turns since the last user message that is not an answer.
* A per-message **"Ask me first"** toggle in the composer (`ask_first: true`) adds `The GM wants you to ask your clarifying questions first, before answering.`
  The model also handles a typed "ask me first" itself, because the prompt text mentions it.
* The server enforces the limits instead of trusting the model:
  * mode `never`, or no rounds left: the ask block is stripped and **one** automatic follow-up request runs in the same turn ("Questions are switched off" /
    "You have asked enough … decide yourself, state your assumptions, answer now"). This uses the existing follow-up mechanism. A model that asks again gets its
    questions rendered as a plain quoted list and the turn ends `done`;
  * **no asking twice:** each question is compared with the earlier asks of the same chat (normalised text equal, or the same id with the same option labels, or
    word-set Jaccard ≥ 0.8). Duplicates are dropped. If nothing is left, a follow-up says "You already asked that; the GM answered: … Continue." with the earlier answer.
* No asks while generating sequential variants (D4): the ask text is left out of variant requests.

### D4. Variants: sequential server-side requests, plus inline variants written by the model

* **Requested variants** (the composer's "Variants: 1/2/3/4" select, the project default `variants`, or the agent/stats code): one turn finds the evidence and
  runs the thinking passes **once**, then writes `n` answers **one after another** (a 16 GB GPU has no room for parallel slots: `docs/CONTEXT_BUDGET.md`). Each request adds:
  `VARIANT k of n. Write a complete answer that takes a clearly different approach from the earlier variants: <their labels and first lines>. <hint, if any>. Start with one line "Label: <2-5 words naming the approach>".`
* **Sampling per variant** goes in the request layer (the strongest one), so it beats the profile and settings. Base temperature is the effective temperature from
  `settings::effective` (project/profile/settings), or 0.7 when none is set. Variant k uses `base + 0.15·(k-1)`, capped at 1.3. If a seed is set, variant k uses `seed + k - 1`.
  Each variant keeps its own sampling line.
* **Inline variants**: when the GM asks for options in words, the model may write `::: variant <Label>` … `:::` sections (2-4) in a normal answer. When the turn
  finishes, the server parses them into the same `variants` structure (`source: "inline"`). This costs one request.
* Persisted on the message: `variants: [{n, label, content, sampling, ms, state, source}]` and `chosen: n | null`, plus `variants_json` on the turn row.
  **History:** the chosen variant's content; with none chosen, each variant's label and first 600 characters.
* Actions: **Use this** (`POST …/turns/{tid}/choose {n}`: the variant becomes the message content and its `nd-script` blocks run; file blocks are not written in variant
  mode). **Regenerate this one** (`POST …/turns/{tid}/variants/{n}/regenerate`: a new turn row of kind `regen` that reuses the parent's evidence and request options and
  replaces only slot n). **Combine** and **Make more like this** are ordinary new turns whose text the page composes (`wbVariants.combineText` / `moreLikeText`).
* Citations per variant: the evidence is shared. Each variant shows the citations its own text uses, as the existing evidence row does.

### D5. Where AI stats are written (the target format)

`ai_stats::format::target_for` picks one target per entity, in this order:
1. **Custom fields** when the GM picked a template in the dialog ("Use the Stat Block template"), or when the entity already has a template with fields. The draft fills
   only that template's field ids, with the template's types (values stored as strings like the editor stores them; lists as `[{name, effect}]`). This is the target the
   combat tracker reads (`edits/combat.rs:575`).
2. **The `## Attributes` section** for kinds `item` and `feat`, or for any entity whose body already has `## Attributes`. These are `* **Key**: value` lines, the format
   `parse_stats`, the item card, the table columns and the bundled N&D data all use.
3. **A `## Stats` section** otherwise. It has `* **Key**: value` lines plus optional `### Attacks`, `### Abilities`, `### Tactics` and `### Loot` subsections. It ends at the next
   `#`/`##` heading, so `###` inside it stays inside it.

* **Re-runs replace only that section** (`replace_section`; synonyms `Stats`, `Stat block` and `Statistics` are found, `## Stats` is written; fenced code is ignored).
  Text outside the section is never changed. The Rust code builds the Markdown from structured lines, so the format stays stable whatever the model writes.
* Values only on the page. Provenance stays in the draft and the staged change. The applied text gets **one `[gmonly]` "AI notes" line** when values were invented
  (`AI notes (2026-12-13): Speed 30 ft is invented: no movement rule matched; Armor 2 follows Cistern Widow.`). Players never see it (OD-7).
* With a template, things the template cannot hold (tactics, loot) go into a `## Stats` section only when the model provides them.

### D6. The stats draft (model output) and what the server makes of it

The stats call is **non-streamed and structured** (`generate_chat_format` with `response_format`, plain-mode fallback, one repair retry). Per variant:

```json
{"label": "Tank",
 "fields": {"health": "24", "armor": "3", "attackPool": "2d10", "defensePool": "3d10", "speed": "6 m",
            "abilities": [{"name": "Shell up", "effect": "+2 armor until its next turn"}]},
 "lines": [{"key": "Health", "value": "24", "cite": "R2", "invented": false, "why": "Tier 2 creatures have 20-30 Health [R2]"}],
 "sections": [{"title": "Tactics", "markdown": "Holds the door…"}],
 "provenance": [{"field": "speed", "cite": "", "invented": true, "why": "No movement rule matched; 6 m is a typical human pace."}],
 "assumptions": ["Built for 4 players at tier 2"],
 "ask": null}
```

`fields` is used in custom-field mode; `lines` and `sections` in section mode. `cite` is a label from the evidence: `R#` rules, `X#` an example stat block of this world,
`G#` bundled data, `E` the entity itself, `M#` a media description. `ask` follows D1 and is honoured only in the first request of a run.

### D7. Drafts are staged changes; nothing is applied without the GM

* A per-world Workbench project **"AI stats (drafts)"** is created on first use (`instructions_json.system = "ai_stats"`, write policy forced to `propose_only`).
  Entity-page and bulk drafts are staged there, so the existing **Drafts & Changes** tab (`/workbench?project=ID#changes`) also reviews them (OD-11).
* New change kind **`entity_stats`** (action `update`): the payload holds the entity id, run id, variant, label, mode, `template_id`, the full merged `custom_fields`,
  the full new `body`, `section_md`, checks and provenance. `before` holds the body, `custom_fields_json`, `template_id` and `updated_at`. Apply re-checks drift (409 with the
  current values) and writes body, custom fields and template in one statement. It records an **entity revision** with the new source **"AI stats"**. Undo restores
  `before` (revision source "Workbench undo"). The entity's 🕘 History can restore any earlier state too.
* Diff: `GET /api/ai/projects/{pid}/changes/{cid}/diff` returns `compact_diff(diff_lines(before.body, payload.body))` plus a field table for custom fields. The
  entity dialog shows the same diff for every draft before staging (computed when the run is read).
* Players: every stats and ask route is GM-only (401 signed out, 403 player or GM assistant, 404 another world). Drafts, prompts and evidence are never in a player route
  or an export.

### D8. Context for a stats run, and the prompt design for Inkling/Qwen

* **Budget:** the window is `long_io::known_window()`, else the request's `window`, else 16,384. It is capped at 65,536 (the owner's 60-70k setup). The output reserve is 2,000
  tokens per request, plus the system text. Shares: entity 30 %, rules 30 %, examples 20 %, media 10 %, data 5 % (estimates by `long_io::est`). An entity text over its
  share is condensed by `long_io::condense_long` with the task "keep every number, ability, weapon, equipment, size, speed, weakness and physical detail; drop story prose".
* **Order in the prompt** (small models attend most to the end): instructions → TARGET (the exact keys or template fields with types and options) → RULES `[R#]` →
  EXAMPLES `[X#]` → DATA `[G#]` → MEDIA `[M#]` → ENTITY (including CURRENT STATS, which are to be replaced) → the GM's options (tier, role, party size, instruction).
* **Effort:** the dialog's Effort uses the Workbench `Think` levels. Off/Low means one structured call (a profile model runs it as "not thinking", `task_think`).
  Medium and High run `think::working_notes` passes first, then the structured call. Temperature: 0.3 for a single build unless the project sets one;
  builds k = 0.3 + 0.25·(k-1), capped at 1.0. `num_predict` is 1,500 per build.
* **Leak guard:** `generate_chat_format` already strips leaked reasoning. The JSON is parsed leniently (`agent::json_in` style). On failure, one repair request is
  sent (`Reply with only the JSON object for the schema.`), then the build is marked as an error with a readable message, and the other builds go on.
* **Language:** the AI language from `crate::i18n::chosen_language(headers)` is stored on the run when it starts, because a detached job has no headers. Ability names
  are written in that language; field ids stay as they are.
* System prompt (`ai_stats/prompt.rs`, `STATS_SYSTEM`), to be used as written:

```
You write game statistics for a tabletop role-playing game master, in THIS WORLD'S OWN FORMAT AND NUMBERS.
Use the RULES and the EXAMPLES below as the source of every number. Copy their scale, names and style: if the examples give Health 10-30, stay in that range for a similar
creature; if the rules give a formula, apply it and show it. For every value say where it came from: "cite" is the label of the passage ([R2], [X1], [G3], [M1], [E]).
If no passage supports a value, you may still give one, but set "invented": true and say in "why", in one sentence, what you based it on. Never leave a required field
empty: estimate and label it. Write numbers as plain numbers and dice as 2d6+1. Use exactly the keys listed in TARGET. Keep GM secrets from the entity out of
values a player could read; put them in "assumptions" if they matter. If a choice only the GM can make is missing (the tier, the role, the party size) and the
OPTIONS do not give it, return "ask" with at most 4 questions (2-4 options each) instead of guessing, unless ASKING is off. Reply with the JSON object only.
```

### D9. Consistency checks in Rust (flagged, never blocking)

`ai_stats/check.rs` returns `[{field, level: warn|info, code, message}]`. The checks are:
* a template number field that is not a number; a select value that is not one of the options; an unknown field id; an empty required value;
* bad dice (`script::parse_dice`);
* a `cite` label that is not in the evidence; a value with no cite that is not marked invented; an invented value with no `why`;
* **outside this world's range**: per key, the numeric values of up to 50 same-kind entities in the world (custom fields or parsed `## Stats`/`## Attributes`;
  dice by their mean through `script::distribution`). A value outside [min·0.5, max·1.5] is flagged when there are at least 3 examples;
* **rule caps** read from the rules text by two patterns (`<Name> Cap: N`, `maximum <name> is N`). Example: N&D's `**Stat Cap:** 10` applies to the eight N&D stat ids.
  Mechanical formulas beyond caps are not parsed; the model is asked to show them instead.

### D10. Bulk

A detached job per world (`ai_stat_bulk` and `ai_stat_bulk_items`). It processes items one after another, one build each, and auto-stages every draft (never applies).
A question does not block the bulk: that item becomes `needs_answer` with its ask saved, and the others go on. Resumable (*Continue* skips staged items), cancellable
between items and mid-call (abort handle), swept on restart (`running` → `interrupted`, running items → `queued`), and GM-only. Sources: explicit ids, the pins of a
Campaign Room campaign, or kinds; "only entities without stats" is on by default. The limit is 50 items per bulk (OD-5).

---

## 3. The phased plan

Common names used below: `WB` = `rust/nd-gateway/src/world_workbench.rs`; `TURN` = `…/world_workbench/turn.rs`; `ASK` = `…/world_workbench/ask.rs` (new);
`STATS` = `rust/nd-gateway/src/ai_stats/` (new module: `mod.rs` routes, `format.rs`, `context.rs`, `check.rs`, `prompt.rs`, `run.rs`, `bulk.rs`);
`T` = `rust/nd-gateway/tests/`. "GM-only" means: signed out 401, player 403, GM assistant 403, another world's object 404, and each new route's test includes these refusals.

### Phase 1: questions and variants in the Workbench

### AQ-01 Chat save keeps every message field; rename changes only the title (S)
**Problem/evidence:** B2. `SaveChat` whitelists fields (`WB:3062-3120`). The page whitelists on load (`workbench-chat.js:137`, `:220`) and posts every message on rename (`:374-380`).
**Change:**
* `WB` `Route::SaveChat`: when the input has `id` and `title` and **no** `messages`, run `UPDATE ai_project_chats SET title=?1, updated_at=?2 WHERE id=?3 AND project_id=?4 AND world_id=?5` and return the
  chat. When `messages` is given, also keep `ask` (object, serialised ≤ 20,000 characters), `answers` (object ≤ 5,000), `ask_id` (int), `variants` (array ≤ 4, each `content` ≤ 60,000 characters,
  `label` ≤ 60), `chosen` (int 1-4), `parent` (int). Extend the allowed `state` list with `waiting`, `answered`, `superseded`, and keep an assistant message with empty content when its
  state is `waiting`.
* `static/js/workbench-chat.js`: rename posts `{id, title}` only. `open()` and `finished()` keep the whole message object (`Object.assign({citations: []}, m)`) instead of a field list.
**Tests:** `T/world_workbench.rs` add `renaming_a_chat_changes_only_its_title` (seed a chat whose messages carry `ask`, `variants`, `answers`; POST `{id, title}`; `messages_json` is byte-identical and the title changed)
and `a_saved_chat_keeps_ask_variants_and_answers` (POST with messages that carry them; GET returns them). Player 403 on SaveChat.
**Verify:** `cd rust && cargo test -p nd-gateway --test world_workbench -- renaming_a_chat a_saved_chat` ; `node --test rust/nd-gateway/tests/*.js`
**Risks/Rollback:** an old page open in another tab still posts messages on rename; that path keeps working. Revert the two files.
**Depends on:** none. `Status: DONE 717793e2`

### AQ-02 The ask block: Rust parser, validator and answer formatter (M)
**Problem/evidence:** nothing parses a question today. D1 is the spec.
**Change:** new `ASK` (`pub(crate) mod ask;` in `WB`), with serde structs `Ask {questions, reason}`, `Question {id, header, question, multi, options}`, `Opt {label, description}`,
`Answers {items: Vec<AnswerItem{id, choices, other}>, note}`, and these functions:
* `pub(crate) const ASK_SCHEMA: &str` (JSON schema of D1, for `response_format` in agent and stats calls);
* `pub(crate) fn parse_lenient(body: &str) -> Option<Value>`: strict parse, then trailing commas removed (`,\s*([}\]])`), then the first `{`/`[` to the last `}`/`]`;
* `pub(crate) fn normalize(v: &Value) -> Result<Ask, String>`: all D1 cleaning rules; Err only when no valid question is left;
* `pub(crate) fn find_block(text: &str) -> Option<(usize, usize, String)>`: the last **closed** top-level ```` ```nd-ask ```` fence (not inside another fence) with its byte range and body;
* `pub(crate) fn split_answer(text: &str) -> Option<(String, Ask)>`: the preface (text before the block, plus any text after it, trimmed) and the ask;
* `pub(crate) fn dedupe(new: Ask, earlier: &[Ask]) -> (Ask, usize)` (D3 rules; `fn key(q)` = lower-case alphanumerics with single spaces);
* `pub(crate) fn validate_answers(ask: &Ask, input: &Value) -> Result<Answers, String>`;
* `pub(crate) fn answer_text(ask, answers) -> String`, `pub(crate) fn skip_text() -> &'static str`, `pub(crate) fn history_text(preface, ask) -> String` (D1 texts, exactly).
**Tests (unit, in `ASK`):** `a_clean_block_parses`; `lenient_forms_are_accepted` (top-level array, `choices`, string options, trailing comma); `other_options_are_dropped_and_limits_apply` (5 questions → 4; 6 options → 4;
a 30-character header → 16; duplicate ids → q2); `a_question_with_one_option_becomes_free_text`; `a_fence_inside_another_fence_or_unclosed_is_ignored`; `answers_are_checked` (unknown label → Err; two choices on
single → Err; nothing and no other → Err; other alone → Ok); `answer_text_reads_as_specified`; `the_same_question_twice_is_found` (reworded with the same words in another order → dropped).
**Verify:** `cd rust && cargo test -p nd-gateway --lib world_workbench::ask`
**Risks/Rollback:** pure code; delete the module.
**Depends on:** none. `Status: DONE c113704c`

### AQ-03 Per-project ask/variant settings and the server-side prompt text (M)
**Problem/evidence:** `wb-settings` holds only sampling and `script_followup` (`world_workbench/settings.rs:141-200`). The chat's system template comes from the page, plus `CHAT_TEXT` added by the server (`TURN:480`).
**Change:**
* `settings.rs`: keys `ask_mode` (`never|when_needed|creation`, default `when_needed`), `max_asks` (0-3, default 2), `variants` (1-4, default 1), `inline_variants` (bool, default true).
  Validate them (422 with a plain message), save, return them in `settings`. Add `pub(crate) fn project_ask(db, wid, pid) -> AskCfg {mode, max_asks, variants, inline}`.
* `ASK`: consts `ASK_TEXT` (when needed), `ASK_CREATION_TEXT` (addendum), `NO_ASK_TEXT` ("Do not ask the GM questions; when something is unclear, decide and state your assumption in one line."),
  `ASK_FIRST_TEXT`, `VARIANTS_TEXT` (the `::: variant <Label>` … `:::` format, 2-4 variants, only when the GM asks for options or alternatives).
  `ASK_TEXT` must say: one `nd-ask` block, nothing after it, at most 4 questions with 2-4 options each, no "Other" option (the page adds it), never ask what the evidence or the
  conversation already answers, never ask for permission, never ask twice, decide small things yourself, and "if the GM says ask me first, ask".
  `pub(crate) fn prompt_text(mode, asks_left, ask_first, inline) -> String`.
* `TURN`: `Req` gains `ask_mode`, `asks_left`, `ask_first`, `inline_variants`. `start` reads `project_ask` and the input flag `ask_first`, and computes `asks_left` from the chat (D3: the ask rounds since the last
  user message without `answers`). `turn_body` appends `prompt_text(…)` right after `CHAT_TEXT`.
**Tests:** new `T/workbench_ask.rs` (copy the mock Studio of `T/workbench_turns.rs:11-80`: `seen`, `pieces`, `queue`): `the_ask_text_follows_the_project_setting` (when_needed → the system message contains "```nd-ask";
never → contains "Do not ask the GM questions"; creation → contains the creation sentence); `ask_me_first_adds_its_line`; `wb_settings_keeps_and_checks_the_ask_settings` (bogus mode → 422; max_asks 9 → 422; valid values saved and returned).
**Verify:** `cd rust && cargo test -p nd-gateway --test workbench_ask && cargo test -p nd-gateway --lib world_workbench::settings`
**Risks/Rollback:** longer system prompts (about 250 tokens). Revert.
**Depends on:** AQ-02. `Status: DONE 6eded982`

### AQ-04 A question is persisted state: `ai_asks`, turn status `waiting`, answer/skip continue the chat (L)
**Problem/evidence:** D2 and D3. Turns know only running/done/error/cancelled/interrupted (`TURN:306-330`, `:775-800`).
**Change:**
* `ASK::ensure_table(db)` creates `ai_asks` (D2 SQL). Call it from `TURN::ensure_table` and from start-up next to `ensure_turn_table` (`startup.rs:596`).
* `TURN::ensure_table`: add columns `req_json TEXT NOT NULL DEFAULT ''`, `parent_id INTEGER NOT NULL DEFAULT 0`, `ask_id INTEGER NOT NULL DEFAULT 0`, `kind TEXT NOT NULL DEFAULT 'answer'`
  (one `pragma_table_info` check per column, like `sampling_json`). `Req`: derive `Serialize, Deserialize` (skip `messages` and `question`). `start` stores `req_json`.
* Refactor `start` into `fn begin(cfg, db, wid, pid, args: Begin) -> Response` (Begin: text, attachments, extra user-message fields, `req` override, `parent_id`, `kind`, `client_key`, `regenerate`),
  used by `start`, `answer` and later AQ-07.
* `turn_body`: after the first `stream_answer` succeeds, and **before** the directives loop, call `ask::split_answer(&p.text[seg..])`. If there is an ask:
  (a) mode never, or `asks_left == 0` → follow-up request with the matching text (one round; a second ask is rendered as a quoted list and the turn goes on);
  (b) `dedupe` against the chat's earlier asks (`SELECT questions_json FROM ai_asks WHERE chat_id=? AND status IN ('answered','skipped')`). All duplicates → follow-up with the earlier answer text;
  (c) otherwise insert an `ai_asks` row (origin `turn`, `round` = rounds so far + 1), set `p.text = preface`, `p.ask = Some(ask json with id)`, and return `Ok`.
* `Progress`: field `ask: Option<Value>`. `message()` adds `ask` and `state: "waiting"`. `finish` accepts status `waiting` and writes `ask_id`. `run_turn` finishes with `waiting` when `p.ask` is set.
* `view`: when the status is `waiting`, add `ask` (from `ai_asks`) to the response and to `message`.
* History: in `turn_body`'s history mapping, a message with `ask` sends `ask::history_text(content, ask)` as its content.
* Routes in `WB::parse_route`: `POST [pid,"turns",tid,"answer"]` → `TurnAnswer`, `POST [pid,"turns",tid,"skip"]` → `TurnSkip`. `TURN::answer(cfg, db, wid, pid, tid, user_id, input, skip)`:
  check that the turn is `waiting` (else 409, or 404 when unknown); validate the answers (422); atomic ask update (409 when not waiting); turn status `answered`; set the waiting message's `ask.status` and
  state `answered` and store the answers on it; then `begin` a continuation (text = `answer_text`/`skip_text`, user-message fields `answers`, `ask_id`; req from the parent's `req_json`;
  `parent_id = tid`; the same `client_key` gives the same continuation). Answer `{ok, turn_id, chat_id}`.
* `start` with a waiting last assistant message: that ask and turn become `superseded` and the message state `superseded`. `cancel` on a waiting turn: ask `cancelled`, state `cancelled`.
* The sweep is unchanged (it only reads `running`). Add a comment saying `waiting` is deliberately left alone.
**Tests** (`T/workbench_ask.rs`): `an_answer_that_asks_ends_waiting_and_the_chat_keeps_the_questions` (the status is `waiting`, `message.state` is `waiting`, `ask.questions` has 2 entries, the content is the preface, an `ai_asks` row is `waiting`);
`a_waiting_question_survives_the_restart_sweep` (`nd_gateway::world_workbench::sweep_turns` → still `waiting`; GET still returns the ask); `answering_continues_the_chat_and_the_model_sees_the_answers` (the last Studio request has a user
message with "My answers to your questions" and "Tier 2", and an earlier assistant message with the question text; the chat ends with an answered card, an answers message and a `done` answer);
`answering_twice_is_refused` (409); `a_bad_answer_is_refused` (422, nothing changes); `skip_lets_the_model_decide` ("Decide yourself" is in the request); `a_new_message_supersedes_the_waiting_question`;
`asking_past_the_limit_becomes_assumptions` (max_asks 1: the second ask triggers a follow-up containing "decide yourself"; the end status is `done`); `the_same_question_is_not_asked_twice`;
`questions_off_means_no_waiting`; `the_same_client_key_answers_once`; `a_player_or_a_stranger_cannot_answer` (403/401).
**Verify:** `cd rust && cargo test -p nd-gateway --test workbench_ask && cargo test -p nd-gateway --test workbench_turns`
**Risks/Rollback:** `begin` is a refactor of the busiest route. Keep the `workbench_turns` suite green; if it fails twice, revert the whole item.
**Depends on:** AQ-01, AQ-02, AQ-03. `Status: DONE a145db7c`

### AQ-05 Pure front-end helpers: `workbench-ask.js` and `workbench-variants.js` with Node tests (M)
**Problem/evidence:** the page needs to hide partial JSON while streaming, draw the card, collect answers and split inline variants. This must stay testable without a browser (house rule).
**Change:** two UMD files like `static/js/workbench-turn.js`:
* `workbench-ask.js` (`root.wbAsk`):
  * `streamState(text)` → `{before, open, closed}` (an open `nd-ask` fence shows "The AI is preparing questions…");
  * `cardHtml(ask, {disabled, answers})`: `<form class="wb-ask" data-ask-id>`, one `<fieldset>`/`<legend>` per question, radio or checkbox inputs named `q-<id>`, each label with
    `<span class="wb-ask-desc">`, an "Other" text input with a visible label, the `reason` in small text, and buttons **Send answers** and **Just answer (skip)**. Everything is escaped.
  * `collect(values)` → payload; `validate(ask, payload)` → `{ok, missing}`; `summary(ask, answers)` → `Tier: Tier 2 · Role: Sniper, Other — "and it poisons"`;
  * `keyAction(key, ctx)` → `select n` for digits 1-4 on a focused question, `submit` for Ctrl/Cmd+Enter.
* `workbench-variants.js` (`root.wbVariants`): `splitInline(text)` → `{intro, variants: [{label, body, closed}], outro}` (outside code fences only; the last one may be open); `keyNav(key, i, n)`
  (ArrowLeft/ArrowRight/Home/End wrap); `combineText(variants, picks)`; `moreLikeText(variant)`; `historyText(message)`.
* `workbench-markdown.js` `fenceHtml`: kind `nd-ask` → `<div class="wb-ask-pending" role="status">The AI is preparing questions…</div>` while unclosed, and `""` when closed (the card comes from `m.ask`).
**Tests:** `T/workbench_ask.js` (at least 8: stream states, escaping a `<script>` label, radio vs checkbox, Other always present, validate missing, summary text, keys); `T/workbench_variants.js` (at least 6: two variants, an
open last variant, `:::` inside a code fence ignored, keyNav wraps, combine/more texts); `T/workbench_markdown.js` add `an nd-ask fence never shows its JSON`.
**Verify:** `node --test rust/nd-gateway/tests/workbench_ask.js rust/nd-gateway/tests/workbench_variants.js rust/nd-gateway/tests/workbench_markdown.js && node --test rust/nd-gateway/tests/*.js`
**Risks/Rollback:** none (new files plus one branch in `fenceHtml`).
**Depends on:** none. `Status: DONE c3cc47a5`

### AQ-06 The question card in the Workbench chat (UI, keyboard, phone, reopen) (M)
**Problem/evidence:** the chat bubble knows nothing about questions (`workbench-chat.js:33-96`).
**Change:**
* `workbench-chat.js` `bubble()`: when `m.ask` is set, append `wbAsk.cardHtml`. A waiting card posts to `/turns/{m.turn}/answer` (or `/skip`) with a `client_key`. On success the page adds the answers message and a
  live assistant message and calls `followTurn(new id)`. Answered, superseded and cancelled cards are disabled and show `wbAsk.summary`. `paint()` uses `wbAsk.streamState` so raw JSON never flashes.
  After `finished()` with status `waiting`: an `aria-live="polite"` line says "The AI has N questions for you". Focus moves to the first option only when focus is on `body` or on an empty composer.
  `wbNotify("The AI has a question for you.")` is called.
* `workbench.html`: include the two new scripts; add an **"Ask me first"** toggle button (`aria-pressed`) next to Deep read. It sends `ask_first: true` for the next message only.
* Project tab (`assets/templates/workbench/_panels.html`, the `project` section; script `workbench-sampling.js`, which already posts `wb-settings`): "Questions: Never / When needed / Also before creating
  new things", "Question rounds per task (0-3)", "Variants per answer (1-4)", "Let the AI offer options as variants" → `wb-settings`.
* CSS (in the Workbench stylesheet): options are full-width 44 px rows on narrow screens; the card is at most 100 % wide; the buttons stay visible (sticky in the card on phones).
**Tests:** the pure parts are covered by AQ-05. `T/workbench_ask.rs` add `the_settings_page_controls_exist` (GET `/workbench` as GM contains `id="wb-ask-first"` and the settings control ids).
**Verify:** `node --test rust/nd-gateway/tests/*.js && cd rust && cargo test -p nd-gateway --test workbench_ask the_settings_page`
**Risks/Rollback:** UI only. Revert the files.
**Depends on:** AQ-04, AQ-05. `Status: DONE 77cdcff3`

### AQ-07 Sequential variants in a turn: generate, choose, regenerate one (L)
**Problem/evidence:** D4. A turn makes exactly one answer today (`TURN:560-610`).
**Change:**
* Input `variants` (1-4, default the project's `variants`) and `variant_hints` (≤ 4 strings, ≤ 60 characters each). They are stored in `req_json`.
* `turn_body`: when `variants > 1`, leave out the ask text, add "In a variant, do not write nd-file blocks", and after the thinking passes loop k = 1..n. Each request uses `body_for` with system + the
  `VARIANT k of n` text (D4) and `variant_sampling(&req.sampling, base_temperature, k)`, where `base_temperature` comes from `settings::effective(...)["temperature"]` else 0.7.
  Stream into `p.text`, apply the leak guard, take the label from a first line `Label: …` (and remove that line; fallback `Variant k`), push `{n, label, content, sampling, ms, state: "done", source: "sequential"}` to
  `p.variants`, then clear `p.text`, set `p.variant_at = k+1` and flush. A failed variant is stored with `state: "error"` and the loop goes on. Directives are not run.
* Inline: when a single answer finishes and `inline_variants` is on, `wbVariants`-equivalent Rust `ASK::split_variants(text)` (≥ 2 closed sections) sets `p.variants` with `source: "inline"` and the content
  becomes intro + outro.
* Turn row: column `variants_json` (written in `flush` when it changed). `view` adds `variant_at`, and `variants` when the query's `variants=K` differs or the turn has ended. The message carries `variants` and `chosen: null`.
* Routes: `POST [pid,"turns",tid,"choose"]` `{n}`: the turn must be ended. The message gets `chosen=n` and `content` = that variant with `apply_directives` run (scripts only). Answer: the message.
  `POST [pid,"turns",tid,"variants",n,"regenerate"]`: `begin` a turn of kind `regen` (`parent_id=tid`) that reuses the parent's `req_json` and `citations_json` (no new evidence search) and writes one variant
  ("Rewrite only variant n (label) with a different take", sampling of slot n plus 0.1). When it finishes it replaces `variants[n-1]` in the parent's message and `variants_json`. The regen turn is never a chat message
  of its own. One running turn per chat still applies.
* History: a message with `variants` sends the chosen content, else each label plus its first 600 characters.
**Tests** (`T/workbench_variants.rs`, new; the mock from `workbench_turns.rs`): `three_variants_are_written_one_after_another_with_rising_temperature` (3 final requests whose temperature rises; each system has "VARIANT 2 of 3" etc.; the thinking pass is sent once at Effort
medium); `the_poll_shows_finished_variants_and_resets_the_text_between_them`; `choosing_a_variant_makes_it_what_the_model_sees_next`; `regenerating_one_variant_replaces_only_that_one`; `a_seed_moves_per_variant`;
`inline_variant_sections_become_variants`; `variants_write_no_files_until_chosen`; `a_player_cannot_choose_or_regenerate` (403).
**Verify:** `cd rust && cargo test -p nd-gateway --test workbench_variants && cargo test -p nd-gateway --test workbench_turns && cargo test -p nd-gateway --test workbench_ask`
**Risks/Rollback:** GPU time grows n times; the default stays 1. Revert the item's commits.
**Depends on:** AQ-04 (`begin`, `req_json`), AQ-05. `Status: DONE 23575356`

### AQ-08 The variants UI: tabs, Use this, Combine, Regenerate this one, More like this; inline answers (M)
**Problem/evidence:** D4 actions need a UI. `bubble()` draws one body.
**Change:** `workbench-chat.js`: for `m.variants`, draw a `role="tablist"` (tabs "A · Glass cannon" …, `aria-selected`, roving tabindex, `wbVariants.keyNav`) with one `role="tabpanel"` (`md(content, citations)` and that variant's evidence row).
Under the panel: **Use this** (POST choose; the chosen tab gets ✓), **Regenerate this one** (POST regenerate, follow the regen turn; the panel shows dots), **Combine…** (tick ≥ 2 tabs, then send `wbVariants.combineText` as a new message),
**Make more like this** (a new message with `variants: 3` and `wbVariants.moreLikeText`). While the turn runs: the finished tabs plus a "Writing variant k of n…" tab. Composer: a "Variants" select (1-4) next to Effort,
sent as `variants`. Phone: the tab strip scrolls inside the bubble (no page-wide horizontal scroll) and every control is ≥ 44 px.
**Tests:** `T/workbench_variants.js` add tests for any new pure helper (`tabLabel(v, i)`). Browser coverage in AQ-10.
**Verify:** `node --test rust/nd-gateway/tests/*.js`
**Risks/Rollback:** UI only.
**Depends on:** AQ-07. `Status: DONE c64f02cc`

### AQ-09 The agent can ask: job status `waiting`, saved agent state, answer resumes the job (L)
**Problem/evidence:** `run_agent` keeps its state in local variables (`agent.rs:140-170`), so a pause would lose it. The enum of actions is fixed (`:91-96`).
**Change:**
* `agent.rs`: `struct AgentState {messages, log, staged, applied, made, cites, seen, source_labels, step, asks}` (serde). `run_agent` becomes `run_agent_from(cfg, wid, pid, jid, goal, max_steps, lang, think, state)`.
  The state is written into `result_json.state` with every `job_progress` (each message capped at 4,000 characters; the oldest dropped beyond 200,000 characters in total).
* Action `ask` (added to the enum and the system text only when the project's `ask_mode` is not `never` and `state.asks < max_asks`): `ask::normalize` + `dedupe`, then an `ai_asks` row (origin `job`, `job_id`).
  `UPDATE ai_project_jobs SET status='waiting', result_json=… WHERE id=? AND status='running'`, and the task returns. An invalid ask becomes an observation "That ask was not valid: …".
* Routes `POST [pid,"jobs",jid,"answer"]` and `…/skip`: the job must be `waiting` and the ask atomically answered (else 409). Push the user observation `The GM answered your questions:\n<answer_text>`, set the status to `running`,
  spawn `run_agent_from` at `step+1` (the step still counts toward `max_steps`).
* `CancelJob` on a waiting job sets `cancelled` and cancels the ask. The start-up sweep (`startup.rs:1834-1840`) is unchanged: it only touches `running`. Add a test that proves it.
* `workbench-panels.js` (Agent / Plan & Jobs lists): a `waiting` job shows `wbAsk.cardHtml` and posts to the job routes, then refreshes.
**Tests** (`T/workbench_agent_ask.rs`, new; the mock pattern of `T/world_workbench_agent.rs`): `the_agent_can_ask_and_the_job_waits`; `answering_resumes_the_agent_with_the_answers_in_its_next_request`; `a_waiting_agent_survives_the_restart_sweep`;
`cancel_ends_a_waiting_agent`; `asks_off_removes_the_action_from_the_schema` (the sent `response_format` enum lacks "ask"); `a_player_cannot_answer_a_job` (403).
**Verify:** `cd rust && cargo test -p nd-gateway --test workbench_agent_ask && cargo test -p nd-gateway --test world_workbench_agent && cargo test -p nd-gateway --test workbench_job_sweep`
**Risks/Rollback:** the refactor of `run_agent`. Keep `world_workbench_agent` green or revert.
**Depends on:** AQ-02, AQ-03, AQ-04 (table). `Status: DONE 5a7baa28`

### AQ-10 Browser harness for the Workbench (fake LLM) and screenshots of questions and variants (M)
**Problem/evidence:** `T/browser/harness.js` (mic plan) exports `startGateway({studioUrl})`, `login`, `findPlaywright` and `findGateway` (`:197`). Its mock Studio only speaks speech-to-text.
**Change:** `T/browser/wb_harness.js` (new; does **not** edit `harness.js`). It reuses those exports and adds `startChatStudio(script)`: `/v1/models`; `/api/inference/status` (`{is_vision: false}`); `/v1/chat/completions`, which
answers SSE when `stream` is true and JSON otherwise, from a queue of `{match: substring, reply: string|object}`, and records every request. Helpers: `makeProject(page|api)`, `screenshot(page, name)` into
`os.tmpdir()/nd-wb-shots` (never committed). Tests: `T/browser/wb_questions.test.js`: ask → card visible (desktop 1280×800 and phone 390×844 screenshots) → reload → card still there → pick options + Other → Send → the continuation answer appears
and the card shows the summary. `T/browser/wb_variants.test.js`: variants 3 → three tabs, arrow-key navigation, Use this marks ✓. Both skip when Playwright, Chromium or the binary are missing. The gateway always runs on the
harness's temp DB (`DB_PATH` in a fresh temp dir).
**Tests:** as listed.
**Verify:** `cd rust && cargo build -p nd-gateway --bin nd-gateway && cd .. && NODE_PATH=/opt/node-tools/node_modules PLAYWRIGHT_BROWSERS_PATH=/opt/pw-browsers node --test rust/nd-gateway/tests/browser/wb_*.test.js`
**Risks/Rollback:** test-only files.
**Depends on:** AQ-06, AQ-08. `Status: DONE ef5f41cb` (tests; the product fixes they found are in eb81bb70). Playwright is found through NODE_PATH, `npm root -g` and the usual global folders (`harness.js` `findPlaywright`); `wb_harness.js` adds the fake model, the four looks and the screenshots; also `T/workbench_layout.js` (CSS rules, runs in CI). 17 browser tests in `wb_questions` and `wb_variants`; they skip when Playwright, Chromium or the binary are missing.

### AQ-11 "Waiting for your answer" everywhere: pending-asks route, badge, notification (S)
**Problem/evidence:** a question asked while the GM is on another page (or in a background job) is easy to miss.
**Change:** `WB`: `handles` also matches `GET /api/ai/asks` (GM-only, world-scoped). It answers
`{asks: [{id, origin, project_id, chat_id, turn_id, job_id, run_id, entity_id, first_question, count, created_at, url}]}` for `status='waiting'`, where `url` is `/workbench?project=P&chat=C#chat`, `…#agent`, or for stats `/entity/E#ai-stats=R`.
Workbench sidebar: a ⏳ badge per project with waiting asks, and a "Waiting for your answer" strip at the top that opens the chat or job. `workbench.js` opens `?chat=` (add it if missing).
**Tests:** `T/workbench_ask.rs` add `the_waiting_list_is_gm_only_and_world_scoped` (another world's ask is not listed; 401/403).
**Verify:** `cd rust && cargo test -p nd-gateway --test workbench_ask the_waiting_list ; node --test rust/nd-gateway/tests/*.js`
**Depends on:** AQ-04. `Status: DONE 5aa585d6`

### Phase 2: single-entity AI stats

### AQ-12 Fix the entity editor's Attributes round trip (data loss) (S)
**Problem/evidence:** B1 (`form.html:478-530`, `:548`).
**Change:** new `static/js/entity-attrs.js` (UMD, `root.ndAttrs`):
* `parse(body)` → `{rows, range}`, only from an H2 `## Attributes` block (case-insensitive), anywhere in the body, skipping fenced code;
* `write(body, rows)` replaces that block **in place**. With no block and rows given, it prepends one (today's behaviour for new items). With empty rows it removes the block. It never collects bullets outside the block.
`form.html` loads the script. `parseBodyIntoEditor` uses `ndAttrs.parse`. The submit handler returns early unless the Attributes section is shown (kind item or feat), then uses `ndAttrs.write`.
**Tests:** `T/entity_attrs.js`: `a Stats section is never copied into Attributes`; `text before an Attributes block survives two saves` (the exact B1 repro: "A wolf." stays); `a mid-body Attributes block is replaced in place, not duplicated`;
`empty rows remove the block`; `a ## Attributes inside a code fence is ignored`; `round trip without edits is byte-identical`.
**Verify:** `node --test rust/nd-gateway/tests/entity_attrs.js && cd rust && cargo test -p nd-gateway --test page_crawl`
**Risks/Rollback:** bodies already damaged by B1 stay as they are (their history holds the earlier text). Revert the two files.
**Depends on:** none. `Status: DONE b05d8020`

### AQ-13 Existing stat blocks become visible to the AI: custom fields in `get_entity` and the entity corpus (S)
**Problem/evidence:** B3.
**Change:** new `rust/nd-gateway/src/entity_fields.rs` (`pub mod` in `lib.rs`): `pub fn template_fields(db, template_id) -> Vec<Field>` (parse `entity_templates.fields_json`), `pub fn fields_text(fields, values: &Map) -> String`
(`Label: value` lines; lists as `- name — effect`; empty values left out; at most 4,000 characters), `pub fn entity_fields_text(db, entity_row) -> String`. `WB` `get_entity` adds `template` (name) and `fields_text`. `world_corpus("entities")`
appends `\n\nStat block (<template name>):\n<fields_text>` when it is not empty. The player evidence preview is **not** changed.
**Tests:** `T/world_workbench.rs` add `get_entity_and_the_corpus_carry_the_stat_block_fields` (an entity with the Stat Block template and health 18: `/evidence` for "health 18" finds it; `tools/get_entity/run` returns fields_text containing "Health / HP: 18")
and `the_player_preview_never_carries_custom_fields`. Unit tests in `entity_fields.rs` for `fields_text`.
**Verify:** `cd rust && cargo test -p nd-gateway --test world_workbench -- get_entity_and_the_corpus the_player_preview && cargo test -p nd-gateway --lib entity_fields`
**Depends on:** none. `Status: DONE b252e04e`

### AQ-14 Stat targets and formatting, pure Rust (`STATS/format.rs`) (M)
**Problem/evidence:** D5. No code finds or replaces a stats section today, and HTML-comment markers would be visible (`md.rs:4`).
**Change:** `rust/nd-gateway/src/ai_stats/mod.rs` (`pub mod ai_stats;` in `lib.rs`; routes come in AQ-17) and `format.rs`:
* `pub enum Mode { Fields { template_id, fields }, Attributes, Section }`, `pub struct Target { mode, heading }`, `pub fn target_for(db, wid, entity: &Map, use_template: Option<i64>) -> Target` (D5 order; never attaches a template unless `use_template`);
* `pub fn find_section(body, names: &[&str]) -> Option<Range<usize>>` and `pub fn replace_section(body, names, heading, inner) -> String` (D5 rules, `\r\n` kept outside the section);
* `pub fn has_stats(db, entity) -> bool` (template fields not all empty, or a section present);
* `pub fn section_md(lines, sections, ai_notes: Option<String>) -> String` (`* **Key**: value`, `*` in keys escaped, values joined to one line; `### Title` subsections; `[gmonly]AI notes …[/gmonly]` last);
* `pub fn merge_fields(fields, current: &Map, proposed: &Map) -> (Map, Vec<String>)` (template ids only; number → numeric string; select must match an option, else keep the current value and warn; lists: item_fields keys only, ≤ 30 items; strings ≤ 4,000);
* `pub fn build(target, entity, draft) -> Built { body, custom_fields, template_id, section_md, warnings }`.
**Tests (unit):** `a_stats_section_is_replaced_in_place_and_the_rest_is_untouched`; `a_missing_section_is_appended`; `headings_in_code_fences_are_ignored`; `h3_inside_the_section_stays_inside`; `items_target_attributes_and_creatures_with_a_template_target_fields`;
`merge_keeps_only_template_fields_and_checks_selects`; `an_attributes_block_we_write_is_read_back_by_parse_stats` (`nd_render::text::parse_stats` returns the keys); `ai_notes_are_gm_only`.
**Verify:** `cd rust && cargo test -p nd-gateway --lib ai_stats::format`
**Depends on:** AQ-13 (`entity_fields`). `Status: DONE 6b544c1e`

### AQ-15 Context assembly: entity, media on demand, rules, examples, game data, budget (`STATS/context.rs`) (L)
**Problem/evidence:** D8. The media reader can only run as a project job (`media.rs:418-512`).
**Change:**
* `media.rs`: extract the per-item body of `run` into `pub(crate) async fn read_one(cfg, b: &Backend, model: &str, uploads: &Path, m: &Medium, vision: &mut Option<Option<bool>>) -> Result<Option<String>, String>` (stores in the cache,
  returns the text, `Ok(None)` for skipped with the reason in the Err/notes). `run` calls it (behaviour unchanged). Expose `pub(crate) fn entity_media(db, wid, id) -> Vec<(Medium, State)>`.
* `context.rs` (`pub` items, documented "pub for the integration tests"): `pub struct Ctx { entity, current, media, media_note, rules: Vec<Passage>, examples, data, target_text, window }`, `Passage {id, kind, title, text, url}`.
  * `pub fn gather(db, wid, entity_id, opts) -> Result<Ctx, String>` (no model calls). Entity: name, kind, subtype, aliases, tags, summary, body **without** the target section, all `entity_notes` (GM view), relations
    (`entity_links` both ways, names + labels, ≤ 30), `entity_fields_text`; CURRENT = the target section or fields text. Media: the cached texts (`M1…`) plus the list of pending items.
  * Rules: `retrieval::world_rules_markdown(world)` sections ranked (`world_workbench::rank` BM25) by a query of kind + subtype + tags + template labels + the words `stats health hit points defence defense armour armor attack damage speed ability tier level rank power loot cost rarity` → `R1…` within budget.
    When most of the world's player characters use a sheet template with a `system_digests` entry (Asterion, Hunt), add it as `R0`.
  * Examples: same world, same kind, `has_stats`, not this entity; score = BM25(name+summary+tags+subtype) + 2 per shared tag + 3 for the same template; top 3 as `X1…X3`, ≤ 1,200 characters each.
  * Data (kind item, and the world has no `rules_md` of its own): `app_data.catalog_equipment` rows matching the subtype, tags or name words, top 5 as `G1…` ("Flamethrower: weapons, standard, cost 4000").
  * Budget (D8 shares) with `long_io::est`; `window` = `known_window()`/opts/16,384, capped at 65,536.
  * `pub async fn complete(cfg, b, model, ctx: &mut Ctx, opts)`: reads pending media when `opts.read_media` (≤ 6 items through `read_one`; a non-vision model → `media_note` "pictures skipped: the loaded model cannot read pictures"), and
    condenses an oversize entity block (`long_io::condense_long`).
**Tests:** unit tests for ranking and trimming; `T/ai_stats.rs` (new): `gather_reads_notes_relations_fields_and_the_media_cache`; `rules_sections_about_stats_are_chosen` (rules with `## Monsters\nHealth = 5 per tier` beat `## Weather`); `empty_world_rules_fall_back_to_the_core_rules`
(contains "Health (HP)"); `examples_are_same_kind_with_stats_only`; `the_budget_respects_a_small_window` (window 8192 → total estimate under 6,000); `a_pending_picture_with_a_non_vision_model_gives_a_note` (mock `/api/inference/status` → `is_vision: false`;
`complete` sends no chat call); `world_workbench_media` still passes.
**Verify:** `cd rust && cargo test -p nd-gateway --test ai_stats -- gather rules_ empty_world examples_ the_budget a_pending && cargo test -p nd-gateway --test world_workbench_media`
**Depends on:** AQ-13, AQ-14. `Status: DONE 5c2df04b`

### AQ-16 Consistency checks in Rust, flag not block (`STATS/check.rs`) (M)
**Problem/evidence:** D9.
**Change:** `check.rs`: `pub struct Flag {field, level, code, message}`; `pub fn check(built: &Built, draft: &Value, target: &Target, ctx: &Ctx, world: &WorldStats, caps: &[Cap]) -> Vec<Flag>`; `pub fn world_stats(db, wid, kind) -> WorldStats` (≤ 50 entities;
custom fields and parsed sections; dice by their mean through `script::distribution`); `pub fn caps_from_rules(md) -> Vec<Cap>`. Codes: `not_a_number`, `not_an_option`, `unknown_field`, `empty_value`, `bad_dice`, `unknown_cite`, `missing_cite`,
`invented_without_reason`, `outside_world_range`, `over_rule_cap`.
**Tests (unit):** one per code; `core_rules_stat_cap_is_found` (`nd_render::app::data()["core_rules_md"]` gives a cap of 10 for "stat"); `range_needs_three_examples`; `dice_use_their_mean`.
**Verify:** `cd rust && cargo test -p nd-gateway --lib ai_stats::check`
**Depends on:** AQ-14, AQ-15 (`Ctx`). `Status: DONE 51ee3385`

### AQ-17 The stats run: detached job, prompts, variants, questions, routes (L)
**Problem/evidence:** D6, D8 and D2 for stats.
**Change:**
* Table `ai_stat_runs` (`STATS::ensure_tables`, called at start-up and at the top of the routes):
  `id, world_id, entity_id, project_id, bulk_id, client_key, status (running|waiting|done|error|cancelled|interrupted), phase, note, options_json, target_json, evidence_json, messages_json, drafts_json, ask_id, asks, media_note, staged_change_id, error, created_by, lang, created_at, updated_at`;
  unique `(entity_id, client_key)` where the key is not empty. Keep the newest 20 runs per entity.
* `prompt.rs`: `STATS_SYSTEM` (D8, as written), `fn schema(target) -> Value` (D6; `fields` gets the template ids as properties; `ask` = `ASK_SCHEMA` or null), `fn user_message(ctx, opts, k, n, earlier: &[Draft]) -> String`
  (blocks in D8 order; for build k > 1: "Earlier builds: …; make this one clearly different: <hint>"), `REPAIR`.
* `run.rs`: `pub fn start(cfg, db, wid, user, entity_id, opts) -> Result<i64, (StatusCode, String)>` (one running run per entity, else 409; no model → 400 "The AI is not set up: choose a model in Settings first"). A registry of abort handles keyed by
  (db path, run id), like `TURN::registry`. Task phases: `media` → `context` → `thinking` (Effort medium/high) → `writing` (build k of n) → `checking`. Each build is one structured call (`think::deliberate` with the schema; add
  `think::deliberate_with(…, extra: &Map)` so the build's temperature goes in the request layer unless the stats project sets one). JSON is parsed leniently, with one repair request, else the draft gets `state: "error"`.
  An `ask` in build 1, when the stats project allows asks and `asks < max_asks`: an `ai_asks` row (origin `stats`, run, entity), `messages_json` saved, status `waiting`. `build` + `check` per draft; the result goes into `drafts_json`.
  Sweep: `STATS::sweep(db)` from `startup::sweep_interrupted`; a GET of a `running` run without a live task marks it `interrupted`.
* Routes (`STATS/mod.rs`, `handles`/`serve` registered in `lib.rs` before the Workbench block; actor and GM check as in `WB::blocking`):
  * `GET /api/entities/{id}/ai-stats` → `{entity, target, stat_template: {id, name}|null, current: {fields_text, section_md}, media: {read, pending, unreadable}, latest_run, project_id, think_levels, defaults}`
  * `POST /api/entities/{id}/ai-stats` `{tier, power, role, party_size (1-12), instruction (≤ 1,500), variants (1-3), hints (≤ 3 × 40), read_media, use_template, think, window, client_key}` → `{run_id}`
  * `GET /api/ai-stats/runs/{rid}` → `{status, phase, note, drafts, ask, evidence: [{id, kind, title, excerpt ≤ 400, url}], media_note, error, staged_change_id}`
  * `POST /api/ai-stats/runs/{rid}/cancel`, `/answer` `{answers}`, `/skip`, `/variants/{n}/regenerate`
**Tests** (`T/ai_stats.rs`; mock Studio with non-stream JSON answers, recording bodies): `a_run_sends_the_entity_media_rules_and_examples_to_the_model` (the request has the entity name, the GM note text, the cached media text, "Health = 5 per tier", the example's name and a
`response_format`); `the_draft_is_not_applied` (body and custom fields unchanged; `drafts[0].custom_fields.health == "18"`); `three_builds_are_three_requests_with_rising_temperature`; `a_model_question_makes_the_run_wait_and_the_answer_continues_it`
(the second request contains "My answers"); `invalid_json_gets_one_repair_then_an_error_draft`; `cancel_stops_the_run`; `a_restart_marks_it_interrupted`; `media_is_read_on_demand_when_asked`; `a_number_outside_the_world_range_is_flagged`;
`one_running_run_per_entity`; `gm_only` (401, 403 player, 404 entity of another world).
**Verify:** `cd rust && cargo test -p nd-gateway --test ai_stats && cargo test -p nd-gateway --lib ai_stats`
**Risks/Rollback:** the new module is isolated. Remove the `lib.rs` block to switch it off.
**Depends on:** AQ-02, AQ-04 (`ai_asks`), AQ-14, AQ-15, AQ-16. `Status: DONE 411f811b`

### AQ-18 Staging and applying: `entity_stats` changes, diff, revision, undo (L)
**Problem/evidence:** D7. Entity changes cannot carry custom fields today (`WB:346-356, 880-945, 2772-2795`).
**Change:**
* `STATS::stats_project(db, wid) -> i64` (find by `instructions_json` `system = "ai_stats"`, else create "AI stats (drafts)" with `write_policy: propose_only`).
* `WB::stage_change`: kind `entity_stats` (action `update` only). It validates that the entity is in this world, the body is a string ≤ 400,000 characters, `custom_fields` is an object and `template_id` is an int or null. `before` = `{name, body, custom_fields_json, template_id, updated_at}`.
* `apply_change_response` `("entity_stats","update")`: a drift check on body, `custom_fields_json` and `template_id` (409 `{detail, current, draft}`); `entity_history::record_change(db, id, [("body",…),("custom_fields_json",…)], Some(SRC_AI_STATS))`
  with a new `pub const SRC_AI_STATS: &str = "AI stats"` (also `source_for_route` untouched, plus a label in the history UI if it maps sources); `UPDATE entities SET body, custom_fields_json, template_id, updated_at`. The agent's auto-apply never applies `entity_stats`.
* `UndoChange` `("entity_stats","update")`: restore `before` (record_change "Workbench undo").
* `POST /api/ai-stats/runs/{rid}/stage` `{n, edits?: {fields?, section_md?}}`: build from draft n (edits re-merged and re-checked), `operation_id = "stats-{rid}-{n}"` (replays), title `Stats: <entity> (<label>)`, `run.staged_change_id`. Answer `{change, project_id, diff}`.
* `GET /api/ai/projects/{pid}/changes/{cid}/diff` (entity and entity_stats updates): `{changes: [{field: "body", lines: compact_diff(diff_lines(before, after), 2)}, {field: "custom_fields", rows: [{id, label, before, after}]}]}`.
  The run view (AQ-17's GET) adds the same `diff` per draft against the current entity.
* `workbench-panels.js` `_changeDetails`: for `entity_stats` and entity updates, fetch the diff and draw added/removed lines (reuse `static/js/entity-history.js`'s pure renderer when it exports one, else a small helper with a Node test).
**Tests** (`T/ai_stats_apply.rs`): `staging_makes_a_draft_change_and_does_not_touch_the_entity`; `apply_writes_body_and_fields_and_records_an_ai_stats_revision` (`GET /api/entity/{id}/revisions` → source "AI stats"); `undo_puts_the_old_stats_back`;
`apply_refuses_when_the_entity_changed_since` (409); `re_running_replaces_only_the_stats_section` (the intro and `## Lore` are intact after two applies); `the_diff_route_shows_added_and_removed_lines`; `staging_the_same_build_twice_replays`;
`auto_apply_projects_never_apply_stats`; `a_player_cannot_stage_apply_or_read_the_diff` (403).
**Verify:** `cd rust && cargo test -p nd-gateway --test ai_stats_apply && cargo test -p nd-gateway --test world_workbench_apply && cargo test -p nd-gateway --test entity_history`
**Depends on:** AQ-17. `Status: DONE 411f811b`

### AQ-19 The entity page: the "🎲 AI stats" dialog (L)
**Problem/evidence:** no entry point. Pattern to follow: `🌐 Translate with AI` (`detail.html:63`, `static/js/entity-translate.js`).
**Change:**
* `detail.html`: a GM-only button (not in view-as-player) `🎲 AI stats` with `data-ai-stats="{{ entity.id }}"`, next to History; include `workbench-ask.js`, `ai-stats-core.js` and `entity-ai-stats.js`.
* `static/js/ai-stats-core.js` (pure, `root.ndAiStatsCore`): `optionsPayload(form)`, `draftRows(draft, target)` (field, value, cite, invented, why), `citeFor(label, evidence)`, `flagText(flag)`, `pollDelay(failures)`.
* `static/js/entity-ai-stats.js`: a `<dialog>`. **Options:** tier/power (text), role (select: Minion, Standard, Elite, Boss, Support, Other…; items: Common, Uncommon, Rare, Legendary, Other…), party size (1-8), builds (1 or 3), instruction,
  "Read pictures and audio first (N waiting)", "Use the Stat Block template" (shown when the target would be a section and the kind is creature or character), Effort. **Run:** progress (phase, note), Stop; closing the dialog
  does not stop the run, and reopening shows it (`#ai-stats=RID` opens a given run). **Question:** `wbAsk.cardHtml` → `/answer` | `/skip`. **Drafts:** tabs when there are several builds; a value table with cite chips (the excerpt
  in a tooltip and a link), an "invented" badge with its reason, ⚠ flags, assumptions, and the before/after diff. **Actions:** "Stage draft" → "Staged as change #N" with **Apply** (a confirm step showing the diff) and "Open in Workbench".
  After apply: **Undo** and "🕘 History". "Regenerate this build".
* Phone: full-screen dialog, controls ≥ 44 px, Esc closes (the run goes on), focus trapped (the existing modal focus helper, see `T/modal_focus.js`).
**Tests:** `T/ai_stats_core.js` (≥ 6); `T/ai_stats.rs` add `the_entity_page_shows_the_button_to_the_gm_only` (GET `/entity/{id}` as GM contains `data-ai-stats`; as a player it does not).
**Verify:** `node --test rust/nd-gateway/tests/*.js && cd rust && cargo test -p nd-gateway --test ai_stats the_entity_page && cargo test -p nd-gateway --test page_crawl`
**Depends on:** AQ-05, AQ-17, AQ-18. `Status: DONE 411f811b`

### Phase 3: bulk and integrations

### AQ-20 Bulk stats as a detached server job (L)
**Problem/evidence:** D10. The pattern is `campaign_summary.rs` (registry, sweep, continue).
**Change:** `STATS/bulk.rs`. Tables `ai_stat_bulk (id, world_id, project_id, status, phase, note, options_json, source_json, total, done, staged, needs_answer, errors, created_by, lang, created_at, updated_at)` and
`ai_stat_bulk_items (id, bulk_id, entity_id, status queued|running|staged|needs_answer|skipped|error, run_id, change_id, note, sort)`. Refactor AQ-17's task so one entity can run in-process (`run_one(cfg, wid, entity_id, opts, bulk: Option<i64>) -> Outcome`).
Bulk items use 1 build, no on-demand media unless `read_media`, auto-stage (never apply), and an ask → `needs_answer` (origin `stats_bulk`). Routes (GM-only): `POST /api/ai-stats/bulk` `{entity_ids? | campaign_id? | kinds?, only_missing (default true), limit (1-50, default 25),
options, read_media (default false), client_key}`; `GET /api/ai-stats/bulk/{bid}` (with items, entity names, change ids, asks); `GET /api/ai-stats/bulk?latest=1`; `POST …/{bid}/cancel`; `POST …/{bid}/continue`. One running bulk per world (409).
Campaign source: the entity pins of `session_room::items_of(db, cid)`. Sweep: running → `interrupted`, running items → `queued`. Answering a `needs_answer` item (`POST /api/ai-stats/runs/{rid}/answer`) re-runs that item and stages it.
**Tests** (`T/ai_stats_bulk.rs`): `a_bulk_run_stages_one_draft_per_entity_without_stats_and_applies_none`; `entities_with_stats_are_skipped`; `cancel_stops_between_entities_and_continue_does_not_redo_staged_ones`; `a_restart_marks_it_interrupted_and_continue_resumes`;
`a_question_marks_the_item_and_the_rest_go_on`; `one_bulk_per_world`; `campaign_pins_as_the_source`; `the_limit_is_enforced`; `gm_only`.
**Verify:** `cd rust && cargo test -p nd-gateway --test ai_stats_bulk && cargo test -p nd-gateway --test ai_stats`
**Depends on:** AQ-17, AQ-18. `Status: DONE f73f2647`

### AQ-21 The review list for bulk drafts (M)
**Change:** `entity-ai-stats.js` exports `ndAiStatsReview.open(bulkId)`, a dialog listing the items (entity link, status, label, flag count, an expandable diff, a question card for `needs_answer`), with select all, **Apply selected** (sequential apply
calls; per-row 409 shown with "Reload"), **Discard selected**, and progress while the bulk runs. Pure helpers in `ai-stats-core.js` (`groupItems`, `counts`).
**Tests:** `T/ai_stats_core.js` add the helpers' tests.
**Verify:** `node --test rust/nd-gateway/tests/*.js`
**Depends on:** AQ-19, AQ-20. `Status: DONE 42d39387`

### AQ-22 Campaign Room hook (M)
**Change:** `static/js/session-room.js`: ⋯ More → **🎲 AI stats for pinned…** dialog (kinds with counts from the room, "only those without stats" on, limit, tier, role, party size, instruction, read media off) → `POST /api/ai-stats/bulk {campaign_id}`, a progress box
under the header (like the summary box), and **Review drafts** → `ndAiStatsReview.open`. The card ⋯ menu of an entity pin gets **🎲 AI stats…** (opens the entity dialog). `campaign_room.html` includes the scripts. The Cockpit is unchanged.
**Tests:** `T/ai_stats_core.js` add `pinnedKinds(room)`; `T/session_room.js` keeps passing.
**Verify:** `node --test rust/nd-gateway/tests/*.js && cd rust && cargo test -p nd-gateway --test session_room`
**Depends on:** AQ-21. `Status: DONE 42d39387`

### AQ-23 Workbench hooks: agent action, tool registry, chat directive (M)
**Change:**
* Agent action `make_stats {entity_id, tier?, role?, party_size?, instruction?}`: runs `run_one` (1 build; an ask becomes the observation "The GM must choose: …") and stages `entity_stats` **in the agent's own project**. The observation is "Staged stats draft #N for <entity>".
  `AGENT_TEXT` and the enum get it; `tools::definitions` lists it (`writes_world: false`, "stages a draft").
* Chat directive ```` ```nd-stats ```` with a JSON body `{"entity_id": 12, "tier": "2", "instruction": "…"}`: `apply_directives` starts a stats run (`run.rs::start`, origin chat) and replaces the block with `[[stats:RID|Entity name]]`. `workbench-markdown.js`/`workbench-files.js` render
  a chip "🎲 Stats draft for X — open" → `/entity/ID#ai-stats=RID`. `CHAT_TEXT` gets one sentence about it.
**Tests:** `T/workbench_agent_ask.rs` or `T/ai_stats.rs` add `the_agent_can_stage_stats` (an entity_stats change exists; the entity is unchanged) and `a_chat_stats_block_starts_a_run_and_leaves_a_chip`. `T/workbench_markdown.js` adds the chip test.
**Verify:** `cd rust && cargo test -p nd-gateway --test ai_stats -- the_agent a_chat_stats && cargo test -p nd-gateway --test world_workbench_tools ; node --test rust/nd-gateway/tests/*.js`
**Depends on:** AQ-17, AQ-18. `Status: DONE d93ad90e`

### Phase 4: polish and docs

### AQ-24 Browser screenshots and checks for stats (M)
**Change:** `T/browser/wb_stats.test.js` on `wb_harness.js`. Seed an entity with a GM note, a relation and world rules through the app's own routes. The fake model returns a stats JSON with one invented value. Open the entity, then AI stats → run →
the draft with cite chips and a flag → Stage → Apply → History lists "AI stats". Screenshots at desktop and phone sizes. A bulk test from the Campaign Room → the review dialog screenshot.
**Verify:** as in AQ-10, with `wb_stats.test.js`.
**Depends on:** AQ-10, AQ-19, AQ-22. `Status: DONE ab1d7ac3` (`wb_stats.test.js`, 8 browser tests; the product fixes they found are in fdad1de1: unstyled dialog, missing diff, applied rows, console 404). Not covered: the Workbench strip/badge for a waiting stats question (AQ-11) and the "Regenerate this build" button.

### AQ-25 Accessibility, phone layout and translations pass (S-M)
**Change:** check the question card, the variant tabs, the stats dialog and the review list. Every control gets a name, focus order and focus return on close, `aria-live` for progress, visible focus, ≥ 44 px on coarse pointers, no horizontal page scroll at 360 px,
and Esc behaviour as specified. New UI strings follow `docs/I18N.md`. Fix what is found. Add Node tests for any helper touched.
**Verify:** `node --test rust/nd-gateway/tests/*.js` (plus the browser tests when the harness exists).
**Depends on:** AQ-06, AQ-08, AQ-19, AQ-21. `Status: DONE fee3d4c2`

### AQ-26 Docs and status (S), at the end of every pass
**Change:** new `docs/AI_STATS.md` (targets, prompts, checks, staging, bulk, limits, "not tried with a real model"); `docs/WORKBENCH_BACKGROUND.md` (waiting, answer, continuation, variants) and `docs/WORKBENCH_TOOLS.md` (`nd-ask`, `::: variant`, `nd-stats`, `make_stats`);
`docs/ENTITY_HISTORY.md` (source "AI stats" in the write-path table); `docs/CAMPAIGN_ROOM.md` (the hook); `docs/API_REFERENCE.md` (every new route); a short `docs/FORK_STATUS.md` paragraph per pass with commits. Only document what is DONE.
**Verify:** `git diff --stat` shows docs only.
**Depends on:** the pass's items. `Status: DONE 1ea40f84 (pass 1), 7a0f9833 (pass 2)`

---

## 4. Execution rules for Sonnet

1. **Branch:** only `claude/github-repos-review-nett3f`. Start each pass with `git fetch origin claude/github-repos-review-nett3f && git merge --no-edit FETCH_HEAD`. Never commit to `main`, never force-push, never rewrite history.
2. **Order:** the items of your pass, in the order in section 6. Respect `Depends on`: when a dependency is not DONE, mark the item `SKIPPED (dependency AQ-xx not done)`. If only the browser part of an item depends on a SKIPPED AQ-10, skip just that part and say so.
3. **One item = one or more small code commits**, then **one separate "Plan status" commit** that edits only this file: `Status: TODO` → `Status: DONE <short hash of the last code commit>` or `Status: SKIPPED <one-line reason>`. Message: `Plan status: AQ-xx DONE` (or SKIPPED).
4. **Commit by explicit paths** (`git add <file> …`), never `git add -A` or `.`. Never stage files of the microphone work (`mic*`, `live_segments*`, `nd-mic-*`, `session-detail.js`, `stt.rs`, `docs/MICROPHONE*`). Every commit message ends with:
   ```
   Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
   Claude-Session: https://claude.ai/code/session_01XGhTZnvWS9xughLAj7qqUW
   ```
   If your own session's system message gives different trailers, use those.
5. **Disk and tests:** run `df -h /` before the first cargo command of a pass and before any build. If less than **5 GB** is free, delete stale test executables first: `find rust/target/debug/deps -maxdepth 1 -type f -perm -u+x -mtime +1 -delete`. If it is still under 5 GB, run
   `cd rust && cargo clean -p nd-gateway`. Run **only** the targeted commands named in the item, plus `node --test rust/nd-gateway/tests/*.js` after any JS change. Never run the whole `cargo test`. Integration tests run in process and do not need a binary. The browser tests need
   `cargo build -p nd-gateway --bin nd-gateway` (debug).
6. **Browser tests and any manual gateway start always use a temporary database:** `DB_PATH=$(mktemp -d)/world.db` (the harness does this). Never point anything at the owner's data.
7. **Two attempts, then skip:** if a test cannot be made to pass after two honest attempts, revert that item's changes (`git checkout -- <files>` before committing, or `git revert <hash>` after), mark it `SKIPPED <failing test name>`, and move on.
8. **CLAUDE.md rules:** server behaviour in Rust only; no Python and no hybrid fallback (never `return None` for a case you can handle); a Rust test for every new route and behaviour; a Node test for every new pure JS helper; templates in `assets/templates`, scripts in `static/js`.
9. **Access:** every new route is GM-only (`di::actor_is_gm`), world-scoped, and its test includes a player refusal and a signed-out refusal. Never put drafts, prompts, evidence or asks into a player page, a player route or an export.
10. **Schema:** only additive, idempotent changes (`CREATE TABLE IF NOT EXISTS`; a `pragma_table_info` check before `ALTER TABLE … ADD COLUMN`), applied at start-up **and** at the top of the module's routes. New job playbooks go into the start-up sweep list (`startup.rs:1834-1840`).
11. **Never decide an OWNER DECISION** (section 5). Implement the safe default the item names, or skip.
12. **Privacy:** never log entity text, prompts or answers (log ids and sizes only).
13. **Honesty:** in commit messages and docs, say what was not verified (real Inkling/Qwen behaviour with `nd-ask`, `::: variant` and the stats schema; Studio's `response_format`; vision).
14. Push after each status commit (run fetch + merge first): `git push origin claude/github-repos-review-nett3f`.

---

## 5. OWNER DECISIONS (do not implement; the executor skips these)

| Id | Question | Planner's recommendation |
|---|---|---|
| OD-1 | **Default ask mode** for new and existing projects, and the round limit. | `when_needed` with `max_asks` 2 (what AQ-03 implements). Turn on `creation` per project for world-building projects. |
| OD-2 | **Apply stats without confirmation** (an "auto-apply" switch for stats, or the agent's auto-apply policy covering `entity_stats`). | No. Keep one explicit Apply click after the diff; never auto-apply in bulk. AQ-18 forces `propose_only`. |
| OD-3 | **Which target per kind.** | Creature and character: the built-in **Stat Block** template (the combat tracker reads it). Item and feat: `## Attributes` (the existing card, columns and N&D data format). Location, organization and event: a `## Stats` section only when the GM asks (hazards, DCs, resources, assets). Note and others: off. |
| OD-4 | **Custom fields or body when no template is set** (should the dialog tick "Use the Stat Block template" by default for creatures and characters?). | Tick it by default for creature and character when the entity has no template and no stats section; otherwise use the body. The GM can untick it. |
| OD-5 | **Bulk limits and defaults.** | At most 50 entities per bulk, default 25, 1 build, cached media only (no vision calls) unless ticked, one bulk per world. |
| OD-6 | **Do players ever see AI stats** that the GM applies to a player-visible entity? Custom fields are shown to every viewer today. | Body sections: wrap the AI `## Stats` section in `[gmonly]` when the entity is visible to players, with a "Show stats to players" tick in the dialog. Custom fields: leave as today and add a dialog warning; consider a per-template "GM only" flag later. |
| OD-7 | **Keep provenance in the entity?** | Only a `[gmonly]` "AI notes" line for invented values (D5). The full citations stay in the change and the run. |
| OD-8 | **Player characters** (`player_characters`, sheets) in scope? | No. Players own them; the existing AI character draft covers new PCs. |
| OD-9 | **Variant defaults and build hints.** | Chat: 1 by default. Stats: 1 build; "3 builds" uses the hints glass cannon / tank / controller for creatures and characters, and budget / standard / exceptional for items. |
| OD-10 | **AI Chat page** (`ai_chat.html`, `ai-chat-core.js`) questions and variants. | Later; the Workbench first. Its renderer has no tables yet. |
| OD-11 | **The "AI stats (drafts)" project** shown in the Workbench sidebar. | Show it (its Drafts tab is the review screen), pinned at the bottom with its name. |
| OD-12 | **Model-offered inline variants** on by default. | On; projects can switch it off. |
| OD-13 | **Retention** of stats runs and asks. | Keep the newest 20 runs per entity, asks for 90 days after they are answered, bulk runs for 30 days. |

---

## 6. The Sonnet passes (do them in this order)

**Pass 1 (10 items):** AQ-01, AQ-02, AQ-03, AQ-04, AQ-05, AQ-06, AQ-12, AQ-13, AQ-14, AQ-26.
(Questions end to end in the Workbench chat; the editor data-loss fix; the stats groundwork that has no model calls.)

**Pass 2 (8 items):** AQ-07, AQ-08, AQ-10, AQ-11, AQ-15, AQ-16, AQ-17, AQ-26.
(Variants with their UI and browser tests; the pending-asks list; the stats context, checks and run.)

**Pass 3 (10 items):** AQ-09, AQ-18, AQ-19, AQ-20, AQ-21, AQ-22, AQ-23, AQ-24, AQ-25, AQ-26.
(Agent asks; staging, applying and the entity dialog; bulk, Campaign Room and Workbench hooks; polish.)

Each pass ends with AQ-26 (docs for what was DONE in that pass) and a push.
