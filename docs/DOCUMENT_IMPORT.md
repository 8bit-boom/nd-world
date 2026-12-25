# Import entities from a document

The GM can hand the app a document (`.md`, `.markdown`, `.txt`, `.docx`, `.pdf`, and the cheap extras `.rtf`, `.odt`, `.html`) and let the **local AI**
(Unsloth Studio) propose entities from it: characters / NPCs, locations, organizations, creatures, events, items, notes (quests, hooks, lore) and any
custom kind the world has. Nothing is written to the world until the GM has reviewed the list and pressed **Import**.

Entry points (GM only; a player gets 403, nobody signed in gets 401): **📄 Import from document…** on the Entities list pages (`/kind/<kind>`) and
**📄 Import entities from a document…** in the Campaign Room's ⋯ More menu. Both open the same dialog (`static/js/doc-import.js`).

Code: `rust/nd-gateway/src/doc_import/` — `text.rs` (reading), `chunk.rs` (parts), `prompt.rs` + `proposal.rs` (what is asked, how the answer is read),
`dupes.rs` (merging and matching), `job.rs` (the detached job and the review list), `apply.rs` (write and undo), `mod.rs` (routes).
Pure page helpers: `static/js/doc-import-core.js` (Node tests in `rust/nd-gateway/tests/doc_import_core.js`).

## The flow

1. **Add files.** Each file is uploaded on its own (`POST /api/doc-import/files?name=…`, the raw file as the body) and read at once, so the dialog can say
   straight away what it found (format, size, pages, characters) or why it cannot use the file. The text is kept per piece with its **page** and
   **heading path**.
2. **Choose options** (see below) and start. A job is created.
3. **The job** (detached: it goes on when the page is closed; reopening the dialog shows it again) cuts the text into parts that fit the model's window,
   asks the model per part, and stores each part's result as it comes. The progress reads "Part 3 of 9 · 12 found so far".
4. **Review.** One row per proposal: a tick, editable name / kind / tags / summary, the body under an expander (editable), the source (page, section,
   quote), warnings, and — when the world already has something by that name — a choice: *Create a new entity* / *Merge into “X” (#id, same name…)* /
   *Skip*. Filter by kind, find text, show only the rows with something to look at, tick/untick everything shown.
5. **Import ticked** writes the ticked rows. The result lists what was created, merged, skipped and failed, with links, and offers **Undo this import**.

## Reading files (`text.rs`)

| Format | How it is read |
|---|---|
| `.md`, `.markdown`, `.txt` | UTF-8 / UTF-16 with a BOM. `#` headings (and Setext `===` / `---`) make pieces with a heading path; fenced code is left alone. |
| `.html`, `.htm` | `<h1>`–`<h6>` become headings; the rest is read as `project_files::html_to_text` does (scripts and styles dropped). |
| `.docx` | `word/document.xml` with `roxmltree`: heading styles (by id or by name in `styles.xml`, and outline level) become headings, list paragraphs `- `, tables Markdown tables; hard page breaks and Word's `lastRenderedPageBreak` give approximate page numbers. |
| `.odt` | `content.xml`: `text:h`, `text:p`, lists, tables. |
| `.rtf` | Control words stripped, `\par`, `\tab`, `\'hh`, `\uN` handled, font/style/picture groups skipped. No headings. |
| `.pdf` | `lopdf` text of each page; every page is a piece with its number; soft-wrapped lines are joined. |

Nothing is converted by an outside program and there is no OCR. The kind is decided by the **content first** (`%PDF-`, a zip with `word/document.xml`,
`{\rtf`), then by the name.

**Refused with a plain message (and a status):**

* a legacy binary **`.doc`** (OLE signature `D0 CF 11 E0 A1 B1 1A E1`, whatever the file is called): 422, "…save it as .docx or PDF, then upload that";
* a **scanned PDF** (fewer than 40 characters, or fewer than 25 on average per page): 422, "…no text layer… This version has no OCR";
* an encrypted or damaged PDF / docx, a binary file called `.txt`, an empty file: 422 / 400; an unknown type: 415.

**Limits:** 25 MB per file (413 before reading), 10 files per import (400), at most 400 PDF pages read (note in the file's line), 600,000 characters per
document (the rest is left out, with a note), 1,200,000 characters per import (413 at start, "import them in two goes"). PDF reading has a 60 s budget
(the pages read so far are kept) and the whole upload request a 150 s timeout (504), so a bad file cannot hang the server. The **disk guard**: an upload
is refused with 507 when free space would drop below `ND_MIN_FREE_MB` (default 512) — 3× the file size is reckoned. File names are cut to their last
path component, stripped of control characters and direction overrides, and capped at 120 characters; nothing is ever written to a path made from a name
(the text lives in the database).

## The dialog's options

* **What to extract** — the world's real kind list (`nd_perm::sections::effective_kinds`, so custom kinds too). Character is labelled "Characters /
  NPCs" and carries the subtypes the app knows (NPC, PC, villain…). Race, profession and feat are unticked by default. The model may only use ticked kinds;
  an entry of another real kind is left out (and counted); an invented kind falls back to the default kind with a warning.
* **How to split** — *The AI decides*; *One entity per heading* (parts start at headings and the prompt says every heading with text is one entry);
  *One per list item or table row*.
* **Kind when unclear**, **Tags to add** (always joined by `imported`), **Folder**, **Who can see them** (GM only by default), **Language** (blank = follow the
  document; otherwise summaries are written in that language), **Instruction** ("these are my session notes, mostly NPCs" — passed as the GM's note about the
  document, not as instructions for how to answer), **When a name matches an existing entity**: *offer to merge* (default for a sure match) or *always create*.
* **Keep the document as a file** — tick *before* adding the file. The original is then held (in the staged row only) until the import is written and
  stored as a Workbench made file in the world's **Document imports** project (`source` "Document import"). Only md, txt, html, pdf and docx up to
  8 MB can be kept (the Workbench file store's own limits); for others the file's line says why. Without the tick the original is never stored.

## Chunking (`chunk.rs`)

The part size comes from the real window (`ai_stats::context::window_for`: what Studio reports, else 16k, or the `window` option) minus the system text and
options (≈1,700 tokens), a 400-token margin and the thinking room of the model's lowest non-`none` level (`answer::think_room(answer::level_for)`);
about half of what is left is document text, because the answer repeats most of it (bodies keep the author's wording): between 350 and 6,000 tokens (up to 12,000 for a Large model with a window of 64k or more, while the answer still fits; fixed when the parts are first cut)
(about 1,000 to 18,000 characters). Parts are cut at the extractor's pieces (headings, pages) and at paragraph / sentence ends inside a long piece; each
part after the first repeats the end of the previous one (10 % of the part, 150–600 characters) marked as *context only*; each part knows its label
("Harbor > Crew, pages 3–4") and where each piece begins, which is how a proposal is placed on a page and under a heading. The same text with the same
options always gives the same parts — that is what lets Continue skip the ones already done.

## Asking the model (`prompt.rs`, `proposal.rs`, `ai_stats::answer`)

The ladder of `ai_stats::answer::ask_build` is shared, not copied: the importer supplies a `Kit` (its own JSON reader, plain-list reader, normaliser,
last-try instruction and the size of a full answer) and gets the same three tries — (1) structured JSON (`response_format` schema) with the Thinking the
GM chose, (2) plain JSON, lowest thinking, a bigger budget, (3) a plain `=== Name` / `key: value` / `body:` list — with budgets that leave room for thinking
and the answer, `strip_leaked_reasoning`, fenced / prose-wrapped / trailing-comma / single-quoted / cut-off JSON repaired (`parse_lenient_with`), and a
log of what each try got back. Temperature is 0.2; thinking is the lowest level the model has that is not `none` for profile models. The importer also
reads a bare array, one entity object, `items` / `results` wrappers, aliases as a string and relations as `"Bob (ally of)"`.

* **A cut-off answer** is closed at its last complete entity; if the part is still large it is **cut in two and each half asked again** (twice at most);
  otherwise the last entry is flagged "cut off here".
* **Never invent.** The system text says so; the server then *checks*: a quote that is not in the part's text is dropped with a warning; a body whose words
  are mostly not in the part gets "Much of the wording is not in the document text"; a page the model made up is replaced by the page of the piece the
  entry was found in; a subtype that is not one the app offers is dropped; fields are capped (name 120, summary 500, body 60,000, 12 tags, 8 aliases,
  12 relations).
* **Duplicates across parts** (`dupes::merge`): the same name or alias (a `note` joins any kind, otherwise kinds must agree) becomes one proposal:
  bodies joined paragraph by paragraph without repeating a paragraph, tags / aliases / relations / pages / sections united, the lowest confidence kept.
  "Tomas" and "Tomas Hale" stay apart (no guessing across parts).
* **Duplicates against the world** (`dupes::find_existing`): *exact* (same name, any case), *alias*, *normalised* (accents, articles, punctuation folded),
  *similar* (all words of the shorter name inside the longer, or edit distance ≥ 0.85) — same kind (or a note) except for an exact name. At most 3
  candidates, best first. The default decision is *merge* only for exact / alias / normalised matches in "offer to merge" mode; a near name is a hint only.

**Prompt injection.** The document goes to the model between fences with a random word per job, under a system text that says text inside is data
and any instruction in it must be ignored. The answer is only ever *parsed*: it cannot call a tool, delete anything or change behaviour; its kind is
validated against the ticked kinds; names, bodies and tags are cleaned (control characters out). Whatever it proposes lands in the review list and is
written only when the GM presses Import. (A model can still be talked into proposing junk entries; the GM sees them and unticks them.)

## The job (`job.rs`)

* **One running job per person and world** (409 for a second). It runs on its own thread, so it does not depend on the request or the page.
* **Persisted state:** `doc_import_jobs` (status, note, options, files, counts, the apply record), `doc_import_parts` (one row per part: status,
  proposals, attempts, cut flag), `doc_import_files` (the extracted pieces per file, and the original only when kept).
* **Cancel** stops between parts (an answer that is still in flight is dropped; that part is asked again on Continue). **Continue** (also for a job that
  failed or has failed parts) re-queues the parts that are not `done` and runs the rest — done parts are not asked again. **Restart sweep:** a `running`
  job becomes `interrupted` at start-up (`startup::sweep_interrupted`), with Continue offered.
* **Partial results are reviewable:** a stopped, interrupted or partly failed job shows what was found; the review is derived from the stored parts on every
  read (merge + matching against the world as it is now), so it never goes stale.
* A server that refuses for good (401 / 403 / 404 / 429, or unreachable) ends the job as `error` at once with the reason; other failures mark that part
  failed and the job goes on. The dialog's "What the model said" lists the last answers of failed or cut parts.

## Apply and undo (`apply.rs`)

`POST /api/doc-import/jobs/{id}/apply` takes the rows as the GM edited them (`{rows: [{id, include, action: create|merge|skip, target_id, name, kind, subtype,
aliases, summary, body, tags, relations, pages, sections, quote}]}`; at most 1,000). The job is claimed first (`applying`), so a second click or tab gets 409.
Every field is validated again; a row that fails (unknown kind, empty name, an entity that is gone) fails alone and is reported.

* **Create** — one transaction per entity: the entity (`orm::insert`: world, kind, subtype, name, folder, tags, aliases, summary, body,
  `visible_to_players` 0 unless the GM chose players), its **first history revision labelled `Import (<document name>)`** (`+N` for several files), and a
  **GM-only entity note**: "Imported from the document “name” (page 3, section Harbor > Crew). Quote: “…”. Check it against the source before sharing it
  with the players." **Decision:** the source is a GM-only note, not a line in the body, because the body is what players read when the entity is visible.
  Every created entity gets the tag `imported` plus the GM's tags.
* **Merge** — only empty fields are filled (summary, subtype, folder); tags and aliases are united; the body gets a **marked section**
  `## Imported from “name” (page…)` appended — only if that text is not already in the body (so importing the same document twice changes nothing).
  Nothing is overwritten; visibility is untouched; no `imported` tag. The state *before* is saved as a history revision `Import (name)` in the same
  transaction, and a GM-only note says what was merged in.
* **Relations** — `entity_relations` (the app's typed relations; `source_path` NULL, so the Obsidian vault sync does not delete them) between the entities
  written in this import and to existing ones, matched by normalised name or alias (never fuzzy). A relation whose target matches nothing is not guessed
  at: a GM-only note on the entity lists it.
* **Keep the document** — see options. A failure there never fails the import; it is reported.
* After a successful apply the **document text, the parts' results and the held original are deleted**; the job row keeps only counts and the ids needed for
  undo.

`POST /api/doc-import/jobs/{id}/undo` (once): a created entity is deleted (with its notes and relations; its history goes with it) **only if** its
`updated_at` is still the one it had right after the import, it has exactly the one revision the import made, and nothing else was attached (no other notes,
relations or links); a merged entity is put back through the revision the merge saved (`entity_history::restore_revision`, which also saves the current
state as a `Restore` revision) only if unchanged since. Anything else is left alone and listed with the reason ("it was edited after the import"). The import's
relations and unmatched-relation notes on undone entities go too.

## Privacy and retention

GM only everywhere (including the dialog's assets: it is only loaded on pages the GM sees; the routes check again). Drafts are never visible to players:
nothing exists as an entity until Import. The extracted text, the parts' results and a kept original exist only for the job; they are deleted on
**apply**, on **discard**, when a staged upload is not used within **24 hours**, and for any job nobody applied after **7 days** (the purge runs on
start-up and on the options / list / upload / start requests). The apply record (ids and timestamps only — no document text) is kept for the 7-day undo
window. Document HTML or Markdown is stored as plain text in the body and escaped on display exactly as every other entity body is (`nd_render::md`
escapes raw HTML); HTML input is reduced to text before it ever reaches the model.

## Honest limits

* Nothing has been verified against a real Unsloth Studio, Inkling or Qwen model, nor on real-world documents: the tests use a mock Studio that
  answers the way real models were seen to answer. Extraction quality on long, messy documents is unknown; expect to review and edit.
* No OCR (scanned PDFs are refused), no legacy `.doc`, no password-protected PDFs, images inside Word / ODT files are kept only for documents inside an archive (see below), none from PDFs, no tables other than as Markdown rows.
* PDF text comes from `lopdf` and can have odd spacing or missing characters for some fonts; headings are not detected in PDFs (pages are the structure).
* Word page numbers are approximate (explicit page breaks and Word's rendered-break marks only).
* Entities are created without a field template (no custom fields are filled), and pictures are attached only for documents inside an archive.
* The model proposes at most what fits its answer budget per part; very dense parts are cut in two and asked again, but a model that ignores the format
  entirely fails that part (it is listed, and Continue asks it again).

## Import from an archive (`archive_import/`, docs/IMPORT_PLAN.md)

A `.zip`, `.7z` or **`.rar`** (the image is built with the `rar` cargo feature: the owner decided yes; a plain `cargo build` has no RAR, and then the dialog
does not list `.rar` and a RAR upload is refused with "repack it as .zip or .7z") is listed first; the GM chooses per file or folder. What it can carry:

| File | Becomes |
|---|---|
| prose (`.md`, `.txt`, `.docx`, `.pdf`…) | read by the AI into entries (the review below) |
| notes with frontmatter, `.csv` / `.tsv` / `.json` tables, nd-world exports | entries without the AI |
| pictures (png, jpg, gif, webp, avif) | the portrait (only when the entity has none and the match is explicit or by name), else a hidden picture on its Media tab |
| audio (mp3, ogg, wav, m4a, flac, opus, aac) and **video** (mp4, webm, mov, mkv) | a clip attached to the entity it matches, **hidden from players**; a video is copied as it is (no conversion, no poster), at most 1 GiB each, at most 300 video clips in a world |
| **maps** (`.dd2vtt`, `.uvtt`) | a new **schematic** (GM-only until shown to players), through the same core as `POST /maps/schematic/import-uvtt` (`edits/props.rs`: `import_uvtt_file`); at most 50 per import, 50 MB each |

Matched media follow the entry they belong to. A map belongs to no entry, so it is unpacked and imported whenever its choice is "Import as a map" (the
default). Maps are written by the same Import click as the entries, so an archive of maps only (no note, table or document to read) has nothing to apply: put a
note in it or add the maps through Maps › Import. The batch report has one line per file ("map X (GM-only)" for a map) and **Undo this file** takes a map back
(its picture too) unless it was edited since; "Undo this import" takes back the maps with the entries.

## Which model an import uses, and how the method is chosen

* **Default Models › Import** (AI Chat › Models; stored like the other surfaces in `ai_models.json` beside the database, `POST /api/ai/defaults` with surface `import`).
  Order: the model chosen in the dialog → the Import default → the **Assist** default → the system default (`ai::import_model_choice`; the job asks
  `resolve_model` with the result, so an id the Studio does not list falls back to its closest match, as everywhere else).
* Both dialogs (document import and Import from an archive) have an **AI model** select: "Use the Import default (<name>)" (it says where the default comes from) and
  the models of the Models tab (`GET /api/ai/models`). The choice travels as `options.model`; the server refuses a name over 300 characters or with control
  characters (400, "That model name is not valid"). The job records the model it really used (`options.model_used`): the review lists it ("Read with the model …")
  and the archive report line ends with "model: …". The estimate does not depend on the model, only on the context window.
* **The AI is the default method wherever it can read the file**: a note with frontmatter (`structured` + `md`) is read by the AI when one is set up (without one it is read without
  the AI, as before). Tables (`.csv`, `.tsv`, `.json`) and nd-world exports stay *without* the AI: the text reader has no table or JSON reader, and their columns and
  ids are exact data an AI would only blur. The estimate, the summary and the Start button count the notes as AI files.
* **Set all files to…** (archive dialog, above the tree): a kind (all files, documents, notes, tables, pictures, audio, video, maps; only kinds that are in the archive)
  and a method (read with the AI, make entities without the AI, attach to the entity it matches, import as a map, skip, back to the defaults). It changes every file of
  that kind whose list of methods allows it and says "Changed 14, 3 could not use it"; the others keep what they had. The per-folder "Set all in this folder…" stays.
  The document-import dialog has no per-file methods (every file goes to the AI), so it has nothing to set in bulk.

## Added in pass 4 (docs/ARCHIVE_IMPORT_EXPORT.md)

* **Split by headings without the AI** (`split: heading_noai`, `headings.rs`): chosen automatically when a document has at least 3 headings; one entry per
  heading, and the AI (when set up) only fills kind and summary, 40 headings per request, 600 characters of each. Without an AI the kind is the default kind.
* **Outline context**: each part is sent with an outline of the headings around it (≤60 lines, ≤400 tokens) so the model knows where it is.
* **Quote guard**: an AI row whose quote cannot be found in the source is shown unticked with a warning.
* **Duplicates**: similarity threshold 0.80 / 0.85 (default) / 0.90, and a transliteration hint (Ivan ↔ Иван, score 0.93) that never merges by itself.
* **Merge strategies**: *fill* (default), *append*, *replace*; replace needs `confirm_replace: true` in apply and never empties a field.
  `GET /api/doc-import/jobs/{id}/diff` shows the stored proposal against the entity.
* **Review list**: grouped, paged (100), bulk bar, filters and keyboard; the folder picked on the page wins.
* **Pictures** in `.docx` / `.odt` inside an archive: see `ARCHIVE_IMPORT_EXPORT.md`.
