# Media tab: AI rename and "move media from the text"

Both live on an entity page's **Media** tab (GM and assistants).

## ✨ AI rename

Names the tab's kept pictures (their caption), audio and video (their name).

* **The page comes first.** `POST /api/media-rename/suggest` takes an optional `entity_id`. The prompt then opens with who the page is
  about (kind, name, type, tags) and what it says (summary, overview, up to six notes), and each file carries `on the page (most important
  clue)`: the caption it is kept under and the words around where it is embedded in the text. The system prompt ranks the file's own details
  (file name, tags in the file, lyrics, transcript, an attached picture) below the page: they add detail, and decide the name when the page
  says nothing about the file.
* **Only what players may read.** Page text is cut through `strip_gm_only` and hidden notes are left out, so GM-only text cannot end up in a name
  a player sees.
* The dialog asks the model in chunks (5 items, 3 with pictures), shows every changed name in an editable list (untick what you don't want) and
  applies the ticked ones through the existing rename routes (`/api/entity/{id}/media/{image|audio|video}/{ref}/rename`).
* Options: look at the pictures (vision model), listen to audio that has no transcript, and a naming style.
* A picture only written in the text has no caption to change: move it onto the tab first.

## 📥 Move media from the text here

`POST /api/entity/{id}/media/collect` with `{"dry_run"?: bool}`. Every picture, audio and video written into the **overview**, the **summary**
and the **notes** (markdown `![alt](url)`, `![alt](url "audio")`, `![alt](url "video")`, raw `<img>`, `<audio>`, `<video>`; code blocks are left
alone) moves onto the tab and out of the text:

* A picture becomes a kept picture; its alt text is the caption (else the gallery name). It is visible to players only if players could see it where it
  was (not in a `[gmonly]` block, not in a hidden note).
* An audio or video file that is a clip of this world's library is attached to the entity (the clip's own visibility is unchanged).
* A picture that is already kept on the tab only loses its copy in the text.
* What cannot move stays where it is and is listed in `skipped` with a reason: not a file of this app (a pasted `data:` address), not a clip of the
  library, a clip that belongs to another page, the tab is full (100 pictures), or you cannot edit that library.
* `dry_run` writes nothing; the page uses it to ask for confirmation first ("Move 3 pictures, 1 audio … onto this tab?").

## Long pages are read in pieces

A page longer than 2,500 characters (a whole region write-up, say) is not squeezed into the prompt. Before any picture is named the model reads it
**piece by piece** (about 5,000 characters each, cut at headings and blank lines, at most 14 pieces): for every piece it lists the named people, places,
creatures, plants, objects and scenes with a short description of what each looks like. The lists are merged (a thing named in two pieces appears once)
into a glossary that goes into every rename prompt, with the page's headings and bold names, so a picture of a stag can be named for the page's
"Charcoal-Stag". The glossary is kept in memory per page text and model, so naming many pictures in batches reads the page once; a piece the model
cannot answer is skipped. A placeholder name ("Pasted picture", a date, a camera name) is always replaced; when the model returns no usable name the dialog
says so and suggests a vision model.

## Describe first, then name; no name twice

On an entity page each picture is handled in two steps: the model first **only looks** at it and describes what it shows in one sentence (shown in the dialog
as "Looks like: …"), then a text-only call names it from that description, the page's glossary and the page text. The pictures are named one at a time, in order,
and the prompt lists every name already given (earlier pictures of this run, earlier batches, and the names of items that are not being renamed): the model is
told not to reuse them, and if it does it is asked again once. A name that still repeats is flagged in the dialog and left unticked. `POST /api/media-rename/suggest`
takes `taken: [names]` for this and answers each result with `seen` and `duplicate`.
