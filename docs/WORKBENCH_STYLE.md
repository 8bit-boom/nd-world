# The world style guide

The Workbench can read the whole world and write two short sets of guidelines from it, so that answers, entry text and image prompts sound and look like
this world. They are style guidance, never facts: the model is told not to cite them, and the world's own sources and your message come first.

## Using it
Open **World style guide** on the Workbench page (GM only). It is one per world.

1. **Scan the world.** The local model reads every entry in pieces and writes:
   - *writing*: tone, voice, language, naming patterns, themes, what to avoid;
   - *pictures*: palette, light, architecture, materials, costume, technology and era, mood, what never shows.
2. The result is a **new version** shown beside the current one. Nothing changes until you press **Use the new version** (or only its writing or picture
   part), or **Throw the new version away**. Replacing a guide you edited by hand asks first.
3. **Edit** either text and press **Save edits**. **Use for writing** and **Use for pictures** switch each half on and off. **Delete guide** removes
   everything. A new scan can be run at any time, and **Stop** and **Continue** work on a running or broken one.

The panel says when the guide was made, how many entries were read and what was not, and how many entries were added, changed or removed since.

## What is read
The world's description and home page texts, and every entry's name, kind, other names, tags, summary and description. Custom fields, stat numbers, notes,
quests, maps, rules and media are not read. The Campaign Summary (AI output) is not read.

By default only what a player at the table can see is read: hidden entries, sections players cannot open, and every `[gmonly]`, `[for=]` and `[reveal=]`
block (revealed ones too) are left out. **Include GM-only material** reads everything. Image guidelines end up in prompts, and so in pictures players may
see; accepting a picture part made with GM-only material therefore leaves *Use for pictures* off. Read it before you switch it on.

## Where it is used
| Guide | Used in |
|---|---|
| writing | chat answers (including *Write as entity text*, ✨ Create and variants), the Entities tab, *Make several*, long texts, the agent, field suggestions |
| pictures | answers that hold an image prompt. The image model guide's format and length win (docs/WORKBENCH_IMAGE_PROMPTS.md) |

The writing guide sits in the system message, which stays the same from turn to turn, so the model server's prompt cache still works (it is re-read once when
you change the guide). The picture guide is in the last message of an image turn only. A line under the answer says which parts were applied.

Not used in: the AI Chat page, AI assist on entry pages, translation, *Make drafts from this text* (it keeps the text's own style).

## Limits
- Each guide is at most 1,800 characters (about 450 tokens). Small and compact models get a short form of at most 600 characters (about 150 tokens) that
  keeps the start of every line; you can read it under *What small AI models get*.
- Pieces are sized for the model: at most 2,000 tokens for a small one, 3,500 compact, 8,000 large, and less for a small window. An entry longer than
  2,500 characters (or the piece) is read from its beginning; the panel counts these.
- A piece the model fails on is left out and counted; three failures in a row stop the scan, and **Continue** reads only what is missing. A restart marks a
  running scan interrupted; **Continue** resumes it.
- Model calls of a scan stand aside while a chat answer is being written. One scan per world at a time.
- The quality of the guide depends on the model. Read it before relying on it, especially with a very small or heavily quantised one.

## Code
`rust/nd-gateway/src/world_workbench/style_guide.rs` (scan job, store, prompt blocks, routes `/api/ai/projects/{pid}/style-guide[/…]`), table
`ai_style_guides`, `static/js/workbench-style.js`. Tests: `rust/nd-gateway/tests/style_guide.rs`, `workbench_style_guide.test.js`,
`browser/wb_style_guide.test.js`.
