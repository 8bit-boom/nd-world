# Notes on entries from the Workbench

Both the chat and the Entities tab can put a note on an entry (table `entity_notes`, the same notes the entry page shows).
Code: `rust/nd-gateway/src/world_workbench/notes.rs`.

## In chat

"Add a note to Mara Voss about the debt", also with @-tagged entries and for several entries at once. The words are recognised in English, Russian,
German, French, Spanish, Japanese and Chinese. The model answers with an `nd-note` block; each note becomes a draft change (kind `entity_note`) with a
chip (Review, Add note, Discard) and a card in Review drafts, where its text and visibility can be edited.

- The entry is found by id, name or other name, styled letters compared by their plain form. Of two entries with one name, the tagged or named one is
  taken; otherwise the note is not made and the answer says so.
- A note the entry already has, or a waiting draft already holds, is listed and not added again. At most 12 notes per answer.
- GM only. A note is visible to players only when the message asks for that ("visible to players", "for the players") and the GM then applies it.
  For such a note the model reads only what players may read.
- A project set to auto-apply adds GM-only notes at once. A note players would see, and notes from a turn that used the web, wait for the GM.
- An `nd-note` block the message did not ask for is shown as text and nothing is staged. The Agent is not offered this kind.
- A message that asks for a new entry ("create a new smith and add a note") stays a creation.

## On the Entities tab

**Add a note**: pick any entry, write the note, or say what it should be about and press **Write it for me** (nothing is written to the entry until
**Add note**). **Players can see it** is off. **Undo** takes the note away again.

## Rules

- Notes are only ever added; nothing edits or replaces an existing note.
- Undo deletes the added note. If it was edited or its visibility changed since, Undo asks first.
- A player-visible note that holds `[gmonly]`, `[for=…]` or `[reveal=…]` marks, or four words in a row from the entry's hidden blocks or GM notes, is
  flagged: a warning on the draft, and a second confirmation on the Entities tab.

## Routes (GM only)

| Route | Body |
|---|---|
| `POST /api/ai/projects/{pid}/notes/add` | `{entity_id, text, visible_to_players?, confirm_hidden?, op_id?}` |
| `POST /api/ai/projects/{pid}/notes/write` | `{entity_id, instruction, visible_to_players?, output_language?}` |

Apply, edit, discard and undo of a note draft use the ordinary `/changes/{cid}/…` routes.
