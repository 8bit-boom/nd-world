# Primary sources: entries tagged in a Workbench chat

The GM can tag up to eight entries that an answer should be built on.

- Type `@` and a name (or another name, Latin or Cyrillic) in the message box, or press **@** and search. Every entry of the world can be found.
- Tags show as chips above the box, stay with the chat (`ai_project_chats.primary_json`) until removed, and are sent with each message of it.
- Each tagged entry is put first in the source material: names, summary, description, the text read from its pictures and clips, its stat block and its
  direct connections. It is cited like any passage (`[S1]`…), the model is told to base the answer on these and use other passages only for gaps, and it is not
  retrieved a second time. This holds in normal chat, Deep read, Ask me first, entity text, Create, image prompts and every step of the Entities tab.
- GM notes on an entry (`entity_notes`) are not read, as the chat does not read them otherwise. Hidden blocks follow the chat's rules: read for the GM, left out
  for an image prompt unless asked for. An image prompt also leaves out what was read from pictures players cannot see.

## Entries named in the message

Up to four entries the message names are read too (`world_workbench/focus.rs`), after the tagged ones, marked "MENTIONED".

- Names and other names are matched with Russian endings allowed. The longest name wins; two entries of one name are both read; a one-word name counts only when
  written with a capital. The Campaign Summary page is never taken.
- **Not this one** under an answer stops a named entry being read in that chat (`ai_project_chats.not_json`); on the Entities tab it is kept with the draft.

## When they do not all fit

The tagged entries may take the whole share of the window that passages get (on Small and Compact models, the tier's passage cap); named entries get what is
left, and other passages what is left after that. Within a group each entry gets a fair share; one that needs less leaves the rest to the others. A cut entry
keeps its names, summary, stat block, connections and picture descriptions: the description is what is cut, and the headings of the missing part are listed. An
entry is left out only when its share would be under 200 tokens. The line under the answer ("Read: … Did not fit: …") is computed from what was really sent.

## The Entities tab

**@ Tag entries** under the idea (or `@` in the idea) tags entries for a draft (`ai_entity_drafts.primary_json`). Entries the idea, wish or answers name are
read as well, never the entry being made or edited. Questions and writing get the full text; a step that writes a public field, ideas and the lore check get
the open text only, and no entry players cannot see unless it was tagged. The line above the steps says what the last step read. "Make several" and "Make
drafts from this" read the tagged and named entries too (docs/WORKBENCH_TOOLS.md, "Entries that fit the world").

## Asking after reading

With **Ask me first** on, the order is: find the entries, read them, ask, then write.

- The questions request gets the tagged and named entries within the model's window less room for its reply (not a fixed 6,000 characters), labelled, with a
  note of what did not fit. It is told to ask only what they leave open and to name the entry a question is about. Other passages follow while there is room.
- On the Entities tab an edit sends the whole public text of the entry, with its stats, tags and connections, as far as the window allows.
- A question whose recommended option the entry it names already states is left out.
- When the model's questions are unusable the server writes some about the entries read ("How is it connected to …?", "Which should it follow most?"), filled up
  with the general ones; no connection question for what is connected already, no question about secrets the entry has. The card says which and why.
- The card carries a "Read before asking" line. Answering it reads the same entries again.

## Looking at pictures

The pictures of tagged and named entries are looked at before anything is asked or written (`world_workbench/entity_pictures.rs`).

- Order: the portrait, then pictures in the text, then kept ones, then those in notes. Tagged entries first, and every entry gets one before any gets a second.
- New looks per message: a Large model with a window of 32k or more 4 (and the pictures also go with the request that writes), Large with less 3, Compact 2,
  Small 1. A picture is described once and kept (`ai_media_reads`, by address, size and time): later messages, questions and the answer use the same text.
- The model gets a smaller copy made in memory (1600 px, maps 2048 px); files up to 40 MiB. Stored pictures are never changed or recompressed, and the line
  says when a smaller copy was used. Copies go to the model server: if it is not on this computer, they leave it.
- A model loaded without its vision part is sent no picture and the line says so; stored descriptions, else captions, are used, and the model is told not to guess.
- A picture players cannot see (hidden kept picture, hidden block, GM-only note, hidden entry) is marked GM-only, and never reaches an image prompt unless the
  GM asks for secrets in that message.
- **Look at pictures: Automatic / Tagged only / Off** is saved per project (`look_pictures`), with a choice for one message and one for a draft. While it
  looks, **Skip** goes on without the rest. Under the answer each picture says what became of it, with **Look at this too** and **Look again** (which replaces
  only the description).

Routes: `POST …/turns/{tid}/skip-look`, `POST …/entity-drafts/{did}/skip-look`, `POST …/pictures/look {entity_id, url, again}` (GM only).
Not tried with a real vision model yet: see `docs/WORKBENCH_REAL_MODEL_CHECKLIST.md`.
