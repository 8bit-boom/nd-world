# World Workbench: real-model checklist (WB-27)

For the owner's next local session. **Use a restored copy of the world, never the live data.** The Workbench's browser tests use a scripted fake Studio, so this checklist
has not yet verified the full feature set with a real model. Run each row with **Inkling 2 Mini** and **Qwen3.8 27B**, in **English** and in **Russian** (switch the page language and write
the prompt in that language), and fill the table at the end. Pass = the *Expected* column happens without you fixing anything by hand. Note the Studio window size
(ai stats / `GET /api/ai/context-info`) and the Think level for each run.

Setup: a project with the world's sources on, ✨ Create off, options at **Reset options**. Pick a place and a person that exist in the world (below: *Lattis*, *Mara Voss*;
replace with yours).

## 1. Variants with questions
- **Prompt (en):** "Give me 3 options for how the Lattis harbour guards hold the gate. Ask me anything you need." / **(ru):** «Дай 3 варианта, как стража порта Латтис держит ворота. Спроси, что нужно.»
- Set **Variants** = 3 first.
- **Expected:** three tabs with different takes (not the same text reworded); ONE question card under the tabs (not inside a take); the card has 1-3 questions with 2-4 options, one
  marked recommended; no numbered question list in the text; options name real entities of the world, spelled as the world spells them. Answering produces a continuation of the chosen take.
- Record: did the nd-ask block come after the takes? How many questions? Did Accept recommended work?

## 2. Paste-ready entity text (nd-text), structured markdown
- Press **✍ Write as entity text**, Format **Structured**, Layout for **Auto**. **Prompt (en):** "Write the Barracks of Lattis: who lives there, ranks, routine, a secret." /
  **(ru):** «Опиши казармы Латтиса: кто там живёт, звания, распорядок, тайна.»
- **Expected:** blocks `name` (plain), `summary` (1-2 plain sentences), `description` (markdown: `# Name`, tagline, bold labels, `---`, `##` sections, a list, a table if ranks, a `>` quote),
  maybe `notes`. No `[S1]`, `[Proposed]`, `[Open]`, `**` leftovers, no `[[links]]`, no HTML. The block shows rendered headings/table/lists; **Show markdown** shows the raw text; **Copy**
  then paste into an entity edit box renders the same on the entity page; **Put into…** an existing entity stages one GM-only update draft; **new entity** stages one create draft.
- Repeat with Format **Plain prose** (no headings/lists) and **Short** (≈ 80-150 words).
- Record: leaks per answer, whether the layout fits the kind, whether other entities' names got linked on the entity page.

## 3. nd-draft blocks (chat creation)
- Press **✨ Create**. **Prompt:** "a dwarven smith for Ironhold" / «кузнец-дворф для Железного холма».
- A small or compact model writes readable text (`# Name`, `Summary:`, `Secrets:`) with the chip under it; check that nothing secret is in the public part of the draft.
- **Expected:** a draft chip appears (no raw `nd-draft` JSON in the chat); the draft is GM-only, has name, kind, summary, body, a relation to an existing entity when one is named; Drafts & Changes shows
  the draft with a duplicate warning if the name exists. Record how often the block is invalid and repair runs (ai stats).

## 4. ✨ Create takes
- ✨ Create on, **Takes** 3. **Prompt:** "a harbour spy, three different ones".
- **Expected:** three take cards with distinct names and angles; **Stage this**, **Stage ticked** and **Mix fields** work; hint presets (safe / bold / strange) visibly steer the takes; **Compare** marks the differing words.

## 5. Assume mode
- ✨ Create on, **❓ Ask me first** off. **Prompt:** "a tavern keeper, make reasonable choices".
- **Expected:** no question card; a draft is staged; a short "assumed" card lists what the model assumed and allows changing it (a small or compact model has no card: it states the assumption in one line). With **Ask me first** on: a card appears first (tier / folder / relations).

## 6. Lore check
- Stage a draft that contradicts the world (e.g. Mara Voss "is the sister of the harbour master" when the world says otherwise), open it in Drafts & Changes, press **Check against the world**.
- **Expected:** local badges at once ("New names (n)"); after the button: conflicts listed with a quote that really occurs in the cited passage; "Checked: no conflicts" for a clean draft. Nothing runs automatically.
- Record: false positives, quotes that did not exist (they must be dropped).

## 7. Batch job
- ✨ Create on → **Make several…**: "six harbour NPCs, each with a secret" (6) in English and in Russian.
- **Expected:** a job "batch" with progress "n of 6 made"; one GM-only draft per item; later items differ from earlier ones (no repeated names); close the page mid-job and reopen: the job went on. **Cancel** stops between items; **Continue** makes the rest.

## 8. Creativity levels (WB-42)
- Same ✍ prompt as row 2 with **Stick to the lore**, then **Be inventive**, then **Wild**.
- **Expected:** *Stick* adds no new named people/places; *Fill gaps* adds small details only; *Inventive* adds new named things; *Wild* breaks conventions; "Notes for you" lists the inventions at every level above Stick.

## 9. Length targets and the long text job (WB-42)
- Length **300**, **1000**, **2500** words (one go) and **5000** words, then 8000 with **Section by section**; English and Russian.
- **Expected:** the estimate line (words, tokens, share of the window, minutes) shown BEFORE sending; the answer is within about ±35 % of the target, else the bar offers **Shorter** / **Longer**;
  a cut-off answer offers **Continue writing**; the section job shows progress, grows ONE draft, survives closing the page, **Continue** after a Cancel writes only the missing sections, the last section does not repeat the first.
- Record, for each size: real words, real tokens (ai stats), seconds, whether the model drifted or repeated, and compare with the estimate. **These numbers calibrate the assumptions in `tune.rs`**
  (1.33 tokens per English word, 2.7 per Russian word, 25 tokens/s, 8 s per request, 600 / 350 words per section, thinking reserve).

## 10. Options persist
- Set ✍ on, Format Short, Creativity Inventive, Length 1000, then send, answer a card, regenerate, open another chat, reload the page.
- **Expected:** nothing changes until **Reset options**.

## 10b. Disconnect and restart recovery
- Start a normal Chat answer, drop the network after the POST has reached the server, then reload before it finishes. **Expected:** one turn, one model call, no duplicate user message; the saved `client_key` reconnects to it.
- Start another answer, restart the gateway while it is writing, and reopen the chat. **Expected:** partial text stays, the turn is `interrupted`, and nothing runs until **Resume saved answer** or **Regenerate** is pressed. Resume keeps the earlier partial in history and writes one new continuation.
- Send answers to a question card, lose the response, and reload. **Expected:** the continuation is recovered once; the answer does not become answerable twice.
- Restart while an Agent, Batch, Long text or Fill-thin checkpoint is active. **Expected:** the safe checkpoint restarts automatically with no repeated finished item/write; an Agent stopped during a possible write waits for **Continue…** and reconciliation.
- Record: time to reconnect, duplicate turns/answers/files/drafts, visible partial text, and any job that was left `interrupted`.

## Results (fill in: P = pass, F = fail, ~ = partial; add a note)

| # | Check | Inkling 2 Mini en | Inkling 2 Mini ru | Qwen3.8 27B en | Qwen3.8 27B ru | Notes |
|---|-------|---|---|---|---|---|
| 1 | Variants with one question card | | | | | |
| 2 | nd-text structured markdown, no leaks | | | | | |
| 2b | Plain prose / Short formats | | | | | |
| 3 | nd-draft valid, chip, GM-only | | | | | |
| 4 | ✨ Create takes distinct | | | | | |
| 5 | Assume mode / Ask me first | | | | | |
| 6 | Lore check (no invented quotes) | | | | | |
| 7 | Batch job (6 items, cancel, continue) | | | | | |
| 8 | Creativity levels differ | | | | | |
| 9a | Length 300 / 1000 within ±35 % | | | | | |
| 9b | Length 2500 one go | | | | | |
| 9c | 5000+ section by section, one draft | | | | | |
| 10 | Options persist | | | | | |
| 10b | Lost response / reload | | | | | |
| 10c | Server restart: Resume or Regenerate | | | | | |
| 10d | Safe job checkpoint auto-resume | | | | | |

Measured calibration (row 9): English tokens/word ____ ; Russian tokens/word ____ ; tokens/second ____ ; seconds per section request ____ ; window ____ .

## Describe the theme (TH-14)

On the theme page with each local model (9B, 27B, 35B; low quants too). Note for each whether it passed.

1. "a gold worm turning in the dark": the draft has a dark base, a gold colour, the ouroboros turning.
2. A description in Russian: the name is in Russian and the lists are still followed.
3. "bright paper, old maps, calm": a light base, a paper or parchment background, no or slow movement.
4. **Darker**, **Calmer**, **Stranger** each change the look in that direction and keep the rest.
5. **Draw my own emblem**: the drawing is recognisable, centred and not cut off; a refusal leaves the old emblem.
6. **Stop** during a slow run: no draft changes.
7. In a Workbench chat, paste the theme page's prompt and ask for a theme: the answer imports with **Preview as theme** and few or no notes.

## Entities tab (docs/ENTITIES_TAB_PLAN.md)

On a restored copy, with Qwen 3.5 9B, the low-quant 27B and Inkling 2 Mini, in English and Russian, five kinds each. Note for each whether it passed.

1. **Ask me questions first**: the options fit the idea and are not the general set.
2. **Write it now**: name, summary and description land in their fields; the secret is in the GM note only; the headings follow the kind.
3. ✨ on a field with text: a suggestion appears and the text stays.
4. **Ideas for it**, Kind: with "Let the AI choose", a sensible kind or none.
5. Names: in the voice of the world's names, none that already exists.
6. Connections: every one makes sense; **Add** puts it into the form.
7. Hooks: usable, no hidden entity in a hook offered for the description.
8. **Check against the sources** on a description that contradicts an entry: the contradiction is found with a real quote; a consistent one reports none.
9. The time each step takes on your machine.
10. On a real phone: the whole path from idea to Create with the keyboard up.
11. **Edit an existing entity**: **Rewrite the description** of a long entry with links and GM-only parts keeps them; the review names anything it dropped.
12. Questions on an existing entity are about what to change, not about what it already says.

## Output language (docs/WORKBENCH_LANGUAGE.md)

Run each with Qwen3.5 9B and with Inkling 2 Mini.

| # | Check | Qwen3.5 9B | Inkling 2 Mini | Note |
|---|---|---|---|---|
| L1 | English world, "Answer in: Russian", chat question: the whole answer is Russian, world names unchanged | | | |
| L2 | Russian world, "Answer in: English": the reverse | | | |
| L3 | Entities "Write it now" in Russian: summary, description and secrets all Russian, kind unchanged | | | |
| L4 | German entry: `Secrets:` lands in the GM note | | | |
| L5 | "Ask me first" in Japanese: questions and options Japanese | | | |
| L6 | Image prompt while "Answer in: Russian": the prompt block is English | | | |
| L7 | Continue after a French answer stays French | | | |

## Entries read first (docs/WORKBENCH_PRIMARY.md)

| # | Check | Qwen3.5 9B | Inkling 2 Mini | Note |
|---|---|---|---|---|
| E1 | Name an entry in an inflected Russian form: it is read and the answer keeps its facts | | | |
| E2 | Tag two long entries on an 8K window: both are used, nothing is invented about the cut part | | | |
| E3 | Entities "Write it now" from "the old friend of <name>": agrees with that entry, no `[S1]` labels in the text | | | |
| E4 | "Ask me first" with two tagged entries: no question is about something they already say; questions name them | | | |
| P1 | Tag an entry with a portrait, ask a question about what it looks like: the description matches the picture | | | |
| P2 | Same with a model loaded without its vision projector: the message says so, nothing is invented about the picture | | | |
| P3 | A 12 MB photo of a handout: it is read; the file on disk is unchanged | | | |
| P4 | Large model, 32k window: the answer uses a detail only visible in the picture | | | |
| P5 | Skip while it looks: the answer comes without waiting | | | |

## Fill thin entries (docs/WORKBENCH_TOOLS.md)

Use a restored copy of a world, never the live one.

| # | Check | Qwen3.5 9B | Inkling 2 Mini | Note |
|---|---|---|---|---|
| F1 | Fill an entry that others mention: every added fact is in one of them | | | |
| F2 | Fill an entry nothing is known about: the parts stay empty, nothing is invented | | | |
| F3 | Russian entry with no language chosen: the new text is Russian, names unchanged | | | |
| F4 | Name fix: the new summary names the entry and keeps its meaning | | | |
| F5 | "Write it now" with a person not yet in the world: the name is offered under Connections | | | |
