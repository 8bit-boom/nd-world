# AI statistics for entities

Two related things live here: **questions and variants in the Workbench** (the model stops and asks the GM
before committing, and can offer several takes of an answer) and **"AI: create stats"** on an entity (the
model reads the entity and the world's own rules and writes a stat block). The questions are the Workbench
chat's behaviour — see `docs/WORKBENCH_BACKGROUND.md` and the `nd-ask` block in `docs/WORKBENCH_TOOLS.md`.
This file is about statistics: where they live, what the AI is shown, and what it may write.

The plan behind all of it is `docs/AI_STATS_AND_QUESTIONS_PLAN.md` (items AQ-01…AQ-26). **What exists today
is below; the run, the dialog, the checks and the bulk mode are not built yet** — nothing generates stats on
its own, and no AI has written a stat block into an entity from this code.

## Where an entity's statistics live

Four places, in this order of preference (`ai_stats::format::target_for`):

| Target | What it is | Why it is chosen |
|---|---|---|
| **Field template** (`entities.template_id` + `custom_fields_json`) | The built-in **Stat Block** template (`attackPool`, `defensePool`, `health`, `armor`, `speed`, and a repeatable `abilities` list of `{name, effect}`), or any template the GM picked. Values are stored as strings, as the entity editor stores them. | The combat tracker reads them (`edits/combat.rs` takes health, armor and the initiative bonus from these fields), so structured fields are mechanically live, and a Markdown section is not. Chosen when the entity already has a template with fields, or when the caller passes `use_template`. A template is **never attached** unless it is asked for. |
| **`## Attributes` block** in the body | `* **Key**: value` lines. | What `nd_render::text::parse_stats` reads, what the item card and the entity table columns show, and the format the bundled N&D equipment data uses. Chosen for kinds `item` and `feat`, or for any entity whose body already has one. |
| **`## Stats` section** in the body | The same bullet form, plus optional `### Attacks`, `### Abilities`, `### Tactics`, `### Loot` subsections. | The default for everything else. It ends at the next `#` or `##` heading, so `###` subsections stay inside it. |

Player characters are a different system (`player_characters`, sheet templates, derived maxima) and are out of
scope: players own their sheets.

`replace_section` writes the block **in place** and never touches text around it; a re-run replaces only its
own section (`Stats`, `Stat block`, `Statistics` are found as synonyms, `## Stats` is written). A heading
inside a fenced code block is not a section, and a fence that opens inside one ends it. HTML-comment markers
are not used for provenance because raw HTML in a body is rendered, not hidden — so an invented-value note is
a `[gmonly]` line, invisible to players.

## What the AI is shown about an entity's stats

`rust/nd-gateway/src/entity_fields.rs` renders a field template's values as `Label: value` lines (lists as
`- name — effect`, empty values left out, capped at 4,000 characters). Two places use it:

* the `get_entity` read tool answers with `template` (the template's name) and `fields_text` — the raw
  `custom_fields_json` blob is not handed out;
* the ranked entity corpus (`world_corpus`) appends `Stat block (<template>): …` to each entity, so "existing
  stat blocks of the same kind in this world" can be retrieved as an example to copy the scale from.

The player evidence preview does not read custom fields at all, and does not start to.

## The entity editor's Attributes rows

`static/js/entity-attrs.js` (`ndAttrs.parse` / `ndAttrs.write`, Node test
`rust/nd-gateway/tests/entity_attrs.js`) is the single rule for the editor: only a real `## Attributes` block
belongs to the Attributes rows. It used to scan the whole body for `* **Key**: value` bullets and prepend a
new block on every submit, which duplicated mid-body blocks and deleted the text that stood above them. The
rows are only written back for kinds that show the Attributes editor (`item`, `feat`).

## The run, and what it writes

`ai_stats::run` starts a detached run per entity (`POST /api/entities/{id}/ai-stats`, GM only): it gathers the
context, asks the model once per build with a JSON schema (`prompt::schema`, the system text is `D8`'s verbatim),
repairs a non-JSON answer once, then runs `format::build` and `check::check` on what came back and stores the
result in `ai_stat_runs.drafts_json`. Closing the page loses nothing; a restart marks the run `interrupted` so
the GM can start it again.

A build carries `built` (the exact body text and field values), `flags` (what looks off, never blocking) and a
`diff` against the entity as it is now. `POST /api/ai-stats/runs/{id}/stage {n}` puts that build in the world's
**AI stats (drafts)** project as an `entity_stats` change — nothing else in the app can stage custom fields, so
this is a new change kind, with its own apply (drift-checked: `409` and the current values if the entity moved)
and undo (an entity revision labelled **AI stats**). The agent never auto-applies an `entity_stats` change, even
in an auto-apply project: the GM reads the diff and clicks Apply once (plan OD-2).

If the model decides a choice belongs to the GM, the run goes `waiting` with its questions in `ai_asks`
(`origin: "stats"`) and continues when they are answered — the same table and the same card the chat uses.

## Not built yet

The entity page's "🎲 AI stats" dialog (AQ-19), the bulk job and its review list (AQ-20, AQ-21), the Campaign
Room and Workbench hooks (AQ-22, AQ-23), the browser coverage (AQ-10, AQ-24) and the accessibility and
translation pass (AQ-25). Today a draft can be produced and applied through the API and seen in the Workbench's
Drafts & Changes tab, but there is no button on the entity page yet.

Nothing here has been tried against a real model: how well Inkling 2 Mini and Qwen3.8 27B follow the `nd-ask`
format, and whether Unsloth Studio honours `response_format: json_schema` for them, are both unverified.
