# Archive import and export

Plan and decisions: `docs/IMPORT_PLAN.md`. The document importer this builds on: `docs/DOCUMENT_IMPORT.md`. GM only everywhere (a player gets 403, nobody
signed in 401); everything is scoped to the active world. Code: `rust/nd-gateway/src/archive_import/`, `archive_export/`, `audience.rs`.

## Import from an archive

**Formats.** `.zip`, `.7z` and `.rar` (RAR only in the image, built with the `rar` cargo feature — owner decision; a plain `cargo build` refuses a RAR with
"repack it as .zip or .7z"). Password-protected archives are refused. All reading is in Rust (no external converter, no Python).

**Flow.** Upload (streamed to `import_tmp/<batch>/`, chunked above 100 MB) → the archive is listed and every file classified → the GM chooses per file or
folder ("Set all files to…", folder mapping, preset) → **Start** unpacks only what was chosen → prose goes to the AI (the linked document-import job),
notes / tables / nd-world exports make entries without it → one review list → **Import** → report with **Undo this file / this import**.

### Safety limits (constants in `archive_import/safety.rs`; the owner decided to ship these defaults)

| Limit | Default |
|---|---|
| Upload | 512 MiB (`ND_ARCHIVE_MAX_MB`) |
| Files / entries in the archive | 5,000 / 20,000 |
| Declared and written size | 2 GiB each |
| Per document / image / media | 25 MiB / 50 MiB / 1 GiB |
| Map (`.dd2vtt`, `.uvtt`) | 50 MB, at most 50 per import |
| Compression ratio | 200:1 above 1 MiB |
| Nested archives | depth 1, at most 20 inner archives |
| Extraction time | 600 s |
| 7z memory | 256 MiB |
| Keep an unused batch | 24 h |

Path rules: no absolute paths, no `..`, no drive letters, no links; files are written under generated names, never under the archive's names.

### Classes and what they become

Prose (`.md` without frontmatter, `.txt`, `.docx`, `.odt`, `.rtf`, `.html`, `.pdf`) → AI; notes with frontmatter, `.csv` / `.tsv` / `.json` tables and nd-world
exports → entries without the AI (frontmatter beats a folder rule); pictures → portrait (only when the entity has none and the match is explicit or exact) or a
hidden picture on the Media tab; audio and video → a hidden clip on the matched entity; maps → a GM-only schematic. Details in `DOCUMENT_IMPORT.md`
("Import from an archive") and the plan (§2.6).

### Choices added in pass 4

* **Folder mapping** (`archive_import/profile.rs`): per folder of the archive a kind, tags and a target folder; presets (Obsidian vault, Campaign folders…);
  remembered per world in `archive_import_profiles` (≤100 rows) and offered again next time (`profile` in `GET /api/archive-import/options`, `folder_map` in
  the start options). Applies to notes read without the AI (not to tables).
* **Pictures inside Word / ODT files** (IM-25): a picture under a heading is attached, hidden, to the entity from that section (≤50 per document,
  ≤20 MiB each, png/jpg/gif/webp), never as the portrait. Only for documents inside an archive, not single-document imports. Undone with the entity.
* **Review list** (IM-22): grouped by file (≤30 files) or by kind (>150 rows), pages of 100, a bar for bulk actions, filters, keyboard. The folder chosen on
  the page wins at apply.
* **Duplicates and merge** (IM-19, IM-20): similarity 0.80 / 0.85 (default) / 0.90, transliteration hint (Cyrillic ↔ Latin), merge strategy *fill / append /
  replace* (replace asks for `confirm_replace` and never blanks a field), a diff of what a merge would change.

### Re-import

An nd-world export is recognised when listed (banner, exact, never the AI). A second import of the same archive shows new / changed / unchanged per file and
updates instead of duplicating; "add new only" is a merge mode.

## Export as an archive

Export page card and "Export selected": choose what (world, kind, folder, tag, campaign, picked ids), the layout and the audience.

| Layout | Result |
|---|---|
| Vault | zip of Markdown notes (Obsidian-style) with links, pictures and a README |
| nd-world bundle | zip of JSON, lossless, read back exactly by the importer |
| Tables | zip of CSV / TSV per kind |
| **Book PDF / Book DOCX** (EX-07) | one bare `.pdf` / `.docx` file: a heading per entity, text only (no pictures); Cyrillic works; ≤2,000 entities and ≤20 MB of text |

**Audience.** The default is the **GM copy** (owner decision D-01): every answer carries a warning and every export is logged (`archive_exports`, stderr).
The **player copy** is made only through `audience.rs`, the one filter the entity pages use too: hidden entities, GM-only notes, `[gmonly]` / `[for]` text,
unrevealed custom fields and GM-only media never reach it. This is tested explicitly for the vault, the bundle, the tables and the books.

**Big exports as jobs** (EX-08, `archive_export/job.rs`): above 2,000 entities or 200 MiB, or when "Run in the background" is ticked (`background: true`), the
export is a detached job writing `export_tmp/<id>.<ext>` with progress (done/total). The page lists **Recent exports**; cancel deletes the partial file; a done
file can be downloaded repeatedly for 24 h, then it is gone (410). Before and during writing the free disk is checked (estimate × 1.2 plus the reserve
`ND_MIN_FREE_MB`). A restart sweeps leftovers. A book above its limits runs as a job too (text ceiling 100 MB).

**The world's look** (TH-09): the box "The world's look" (`include.theme`, off by default) adds `theme.ndtheme` (see `WORLD_THEMES.md`) to a vault, bundle or
tables GM copy; a player copy and the books never have it. On import, an archive with `theme.ndtheme` at its top gets its own button in the dialog: it becomes the
GM's theme draft in the current world (`POST batches/{id}/theme {font_rights}`, before the import is started), read with the same checks as a bundle chosen on the
theme page. The file is not read into entries.

### Round trip

Export a bundle or vault, import it into another world: the entries come back exactly and a second import is "unchanged" (tested in `archive_export` /
`archive_import_reimport`).

## Privacy and retention

Uploads, extracted files and a batch's temp area exist only for the batch: removed on apply, discard, or after 24 h (sweep at start-up and on requests).
Export files in `export_tmp` live 24 h. Nothing here touches other worlds.

## Routes

Import (`/api/archive-import/…`): `GET options`, `POST uploads?name=`, `POST uploads/chunk`, `POST uploads/complete`, `GET batches`, `GET batches/{id}`,
`POST batches/{id}/encoding`, `/choices`, `/start`, `/cancel`, `/continue`, `/discard`, `/theme`. Review and apply use the document-import routes
(`/api/doc-import/jobs/{id}`, `/diff`, `/apply`, `/undo`). Export (`/api/archive-export/…`): `GET options`, `POST estimate`, `POST` (prepare),
`GET {id}`, `GET {id}/download`, `GET recent`, `POST {id}/cancel`. See `API_REFERENCE.md`.

## Honest limits

* Not verified against archives from real Windows Explorer, WinRAR or 7-Zip, real code pages, a real Studio or model, real Obsidian / Excel / Word / PDF
  viewers, or exports over 200 MB with the real disk guard. Tests build their archives themselves.
* RAR support rests on a young pure-Rust crate and is read-only.
* The AI estimate in the archive dialog does not know that a heading split can run without the AI.
* The book is text only; folder mapping does not apply to tables; embedded pictures are only kept for archive batches.
