# Import and export of archives — executable plan

Owner requests:

* "Add ability to import zip/7z/rar files so nd-world unzips them and looks at what files it can import, also take into account how you can make import better."
* Follow-up: "Add export to this plan" — import and export must match, so whatever nd-world exports can come back in through the same inventory and the formats
  stay round-trippable.
* Decision already made by the owner: **the default export audience is "GM copy"** (see D-01 in section 5).

This file is the plan only. It was written by a planner session that changed no code. Each item below is meant to be carried out by an executor
(Sonnet) without asking questions; anything that needs the owner is in section 5 and is **not** to be implemented by the executor.

Planner's environment: fresh container, `rust/target` empty, Rust 1.97.0, network to crates.io reachable (crate metadata and sources below were fetched
on 2026-12-20). No gateway build was done in this session; a small scratch crate was built to measure the archive crates (section 1.4).

---

## 1. Findings (with evidence)

### 1.1 The document importer this plan builds on

* `rust/nd-gateway/src/doc_import/` (routes in `mod.rs:11-12`): `POST /api/doc-import/files?name=` takes ONE raw file body, at most
  `text::MAX_FILE_BYTES` = 25 MB (`text.rs:17`), the body is read fully into memory (`mod.rs:140`, `axum::body::to_bytes`), 10 files per import
  (`text.rs:19`), 1,200,000 characters per job (`text.rs:25`). Reading is by content first (`text.rs:98-108`: `%PDF-`, zip with `word/document.xml` or
  `content.xml`).
* The disk guard: `mod.rs:221-226` refuses with 507 when free space < 3 × file + `disk::reserve_bytes()` (`disk.rs:15-21`, `ND_MIN_FREE_MB`, default 512).
* Tables (`job.rs:29-102`): `doc_import_files` (segments_json, optional original BLOB), `doc_import_jobs` (status, options_json, files_json, counts,
  applied_json), `doc_import_parts` (one row per part, proposals_json). Start-up sweep: `startup.rs:1848-1849` (`ensure_tables` + `sweep`).
* `job::start` (`job.rs:204-252`) **requires an AI backend** (`job.rs:212`) and caps the job at 10 files / 1.2 M characters (`job.rs:218-235`).
* The proposal model `proposal.rs:29-46` (name, kind, subtype, aliases, summary, body, tags, relations, pages, sections, quote, confidence, warnings, cut)
  has **no source path, folder, custom fields, media or external id**.
* Review is derived from stored parts on every read (`job.rs:514` `review`), dupes in `dupes.rs` (`norm_name` folds via `textfold::ascii_fold`, so
  Cyrillic "Мира" and Latin "Mira" already normalise to the same key — `dupes.rs:11-19`, `textfold.rs:8-23`).
* Apply/undo `apply.rs:283` / `apply.rs:410`: one transaction per entity, first history revision, GM-only source note, relations with `source_path` NULL
  (`docs/DOCUMENT_IMPORT.md` "Relations"), undo only when unchanged.
* Honest limits listed in `docs/DOCUMENT_IMPORT.md` "Honest limits": no pictures attached, no custom fields filled, no OCR, no legacy `.doc`.

### 1.2 What the app can import today

| Source | Route / code | What it does | Notes for the archive inventory |
|---|---|---|---|
| Prose documents md/txt/html/docx/odt/rtf/pdf | `/api/doc-import/*`, `doc_import/` | AI proposals → review → apply with history, undo | class **prose**; reuse `text::extract` as is |
| World JSON export | `POST /worlds/{id}/import` → `edits/ai_attach.rs:407` `world_import` | upserts by (name, kind), every field set outright, embedded `image_data` data URIs written to uploads | the format written by `GET /worlds/{id}/export` (`export.rs:78`) |
| Typed JSON (entity_single / entity_bulk / player_character / world_rules / map_overlay / schematic_elements / random_table / field_template / batch) | `POST /api/import/detect`, `/api/import/execute` (`importer.rs:265`, `:299`; routed `lib.rs:658-689`) | detect the JSON kind, then create | `importer::detect_kind` (`importer.rs:99`) is reusable to classify a `.json` member |
| Markdown catalogue (`### ID. Name`) | `POST /api/import/md-catalogue` (`md_catalogue.rs:4`) | drafts without AI, page sends them to `/api/import/execute` | `md_catalogue::parse` (`md_catalogue.rs:73`) is a no-model heading splitter |
| Photos of sheets (AI) / pasted text (AI) | `/import` page sections (`assets/templates/import.html:41`, `:101`) | AI drafts | not an archive target |
| Bulk image import | `/import` page (`import.html:142-157`), matching done in the page by file name | "Gandalf.png" → entity "Gandalf", sets the picture | matching logic lives in the template's script; the server side is `POST /api/entity/{id}/image` (`edits/entity_admin.rs:228`, sets `image_url` only) |
| Entity media (pictures, audio, video on an entity) | `/api/entity/{id}/media/upload[/chunk|/complete]` (`edits.rs:422-443`), ingest `edits/entity_media.rs:347` `em_ingest` | pictures into `entities.media_images_json` (max 100, `entity_media.rs:7`), each with a `visible` flag (`entity_media.rs:68`); clips into `audio_clips` / `video_clips` with `entity_id` and `visible_to_players` | `em_ingest` is tied to the edits `Ctx` (multipart form); needs a Ctx-free core to be called from a job |
| Audio / video library | `/audio/upload[/chunk|/complete]`, `/video/...` (`edits.rs:320-436`) | library clips, albums | tables `audio_clips`, `video_clips` (schema in `nd-render/data/app_data.json`) |
| Battle maps (Universal VTT `.dd2vtt` / `.uvtt`) | `POST /maps/schematic/import-uvtt` (`edits/props.rs:56`) | a schematic from a UVTT file | class **map**: offer "import as schematic" only for `.dd2vtt`/`.uvtt`; plain map pictures → pictures |
| Random tables JSON | `POST /tables/import` (`edits/calendar_settings.rs:546`) | multipart JSON array | `random_table` is also a detect kind |
| Rules / theme / AI instructions | `/worlds/{id}/rules/import`, `/theme/import`, `/ai-instructions/import` (`edits.rs:386-396`) | single-file imports | out of scope for archives v1 (listed as "use the World page") |
| Obsidian vault "sync" | `POST /api/knowledge/sync` (`knowledge.rs:1-3`, `:261-382`) | reads a **server-side folder path** (`worlds.obsidian_vault_path`), embeds chunks into `vault_chunks`, and writes `entity_relations` with `source_path` = note path between **existing** entities matched by name; it **deletes every relation with `source_path IS NOT NULL` on each sync** (`knowledge.rs:361`). It never creates entities. | its `parse_frontmatter` (`knowledge.rs:57`) and `extract_wikilinks` (`knowledge.rs:29`) are reusable (make them `pub(crate)`). Import-made relations must keep `source_path` NULL or the next sync deletes them. |
| CSV | nowhere as an import. CSV is only **written** (`world_workbench/docs.rs:393` `to_csv`, `:413` `parse_csv` used for Workbench made files) | — | `docs::parse_csv` is a reusable CSV reader |
| YAML | no YAML crate in `rust/nd-gateway/Cargo.toml`; only the frontmatter subset parser in `knowledge.rs` | — | standalone `.yaml` tables are "unsupported in v1" |
| Character sheets for AI drafts | `sheet_import.rs` (text/markdown/JSON/PDF/HTML/photo → AI character draft) | — | not an archive target in v1 |
| MCP tools | `mcp.rs` (grep shows no import tool) | — | none |

### 1.3 What the app can export today (for the round trip)

| Export | Route / code | Content | Audience |
|---|---|---|---|
| Full Backup | `GET /admin/backup.zip` (`export.rs:274`, streamed through `ChanWriter` `export.rs:357-377` with `zip9::ZipWriter::new_stream` `export.rs:391`) | the database snapshot, uploads, maps, made files | GM; disaster recovery, not an import source for entities (restore is `restore.rs`) |
| World JSON | `GET /worlds/{id}/export` and `/worlds/{id}/export/entities/{kind}.json` (`export.rs:17-117`) | entities with every column, image embedded as data URI (`export.rs:32-62`) | GM only (`export.rs:83`) — includes GM text |
| Split JSON | `GET /worlds/{id}/export/split` (`idpages.rs:73`) | rules, PCs, templates, content by kind | GM |
| World Book | `GET /export/book.zip` (`export.rs:123`) | HTML book + images | GM only — **includes GM-only text** although the Export page says "good for sharing with players offline" (`export_hub.html:93-99`) |
| Rules and Notes | `GET /export/rules-and-notes.md` (`export.rs:515`) | rules + all notes incl. hidden | GM |
| Foundry VTT | `GET /export/foundry.json` (`export.rs:599`) | journal entries | GM |
| Training bundle / Unsloth Studio data / Lore Forge | `/export/training.ndtrain` (`export.rs:875`), `studio_export.rs` | GM text included by design | GM (only noted; out of scope) |
| One entity as Markdown | `GET /entity/{id}/download.md` (`apis.rs:775`, text from `entity_markdown` `apis.rs:2625`) | strips `[gmonly]` for a player (`apis.rs:2630`), notes filtered by `visible_to_players` (`apis.rs:2658`) | GM, or a player when `players_can_download_entities` |
| A kind (or picked ids) as zipped Markdown | `GET /kind/{kind}/download[-selected].zip` (`apis.rs:2671-2760`) | one `.md` per entity, same text as above, in memory (`Cursor<Vec<u8>>`) | same rule |
| PC exports | `/characters/{id}/export.(json|md|pdf|foundry.json|ndc)`, `/parties/{id}/export.ndc` (`apis.rs:95-97`) | character sheets | out of scope |
| Session summary / transcript / Campaign Room Markdown | `/sessions/{id}/summary.md`, `/transcript.md` (`apis.rs:112-113`), Campaign Room `export.md` (`session_room.rs:110`) | | out of scope (only "Campaign Room selection" is in scope as a selector) |
| Workbench made files (pdf/docx/xlsx/csv/zip) | `world_workbench/files.rs:16`, writers `pdfdoc.rs:253` `render`, `docs.rs:272` `to_docx`, `docs.rs:393` `to_csv`, `docs.rs:435` `make_zip` | reusable builders; PDF uses embedded DejaVu (Latin, Cyrillic, Greek) and has **no images** (`pdfdoc.rs:1-5`) | |

**Player-view code paths that an export must reuse (never re-implement):**
* `nd_perm::gmonly::strip_gm_only(text, viewer, now)` (`nd-perm/src/gmonly.rs:64`): removes `[gmonly]`, keeps `[for=IDs]` only for that viewer (viewer
  `None` removes every `[for=]` block, `gmonly.rs:76`), `[reveal=DATE]` by time. Returns `None` for text with non-ASCII digits — the caller must then
  leave the text out, never pass it through.
* `apis.rs:720-730` / `apis.rs:748` `entity_gate`: a non-GM sees an entity only when a member, the kind's section is not `none`
  (`nd_perm::sections::section_level`), and `visible_to_players` or an `entity_player_access` grant.
* `entity_media::page_pictures(..., gm)` / `entity_media::state(db, entity, gm, ..)` (`entity_media.rs:112`, `:168`): filters pictures by their
  `visible` flag; `entity_media::attached(.., gm)` (`entity_media.rs:95`) for clips.
* Entity notes: `visible_to_players IS 1` (`apis.rs:2658`, `pages.rs:771`).
* The entity page has a GM "view as player" preview (`pages.rs:737-738`, `?as=player`).
* **Possible existing leak to check (EX-01):** the entity page copies `custom_fields_json` values into the template without a visible strip
  (`pages.rs:794-797`); not verified whether the template or a later step strips `[gmonly]` in custom-field values.

### 1.4 Crate evaluation (archives and name decoding)

Measurements: scratch crate built in this session (`cargo build --release`, x86_64 glibc, Rust 1.97.0, **no LTO, not stripped**; the gateway's release
profile is `lto = "thin"`, `strip = true` (`rust/Cargo.toml`), so real growth will be smaller). Baseline (zip 2 deflate + encoding_rs + oem_cp):
628 KB binary.

| Need | Crate (version checked) | Pure Rust? | Licence | Evidence / capabilities | Cost measured |
|---|---|---|---|---|---|
| zip read | `zip` 2.6.1 (already `zip = "2"`, `deflate` only, `Cargo.toml`; `zip9` = 9.5.0 for streamed writing) | yes | MIT | zip64 read built in; `ZipFile::name_raw()` (`zip-2.6.1/src/read.rs:1530`), UTF-8 flag bit 11 and Info-ZIP Unicode Path extra field 0x7075 honoured (`read.rs:1291`, `:1474-1481`), otherwise **decoded as CP437** (`read.rs:1299`); `encrypted()`, `is_symlink()`, `unix_mode()`, `size()`, `compressed_size()` (`read.rs:1703-1738`); `enclosed_name()` (`read.rs:1571`) | 0 (already linked) |
| CP866 / CP1251 names | `encoding_rs` 0.8.44 | yes | (Apache-2.0 OR MIT) AND BSD-3-Clause | has `IBM866` and `WINDOWS_1251`; **already in Cargo.lock as a dependency of lopdf** (`Cargo.lock:648`), so adding it to `nd-gateway` costs nothing new. Verified in the scratch crate: CP866 `8F E0 A8 A2 A5 E2` → "Привет", CP1251 `CF F0 E8 E2 E5 F2` → "Привет". (`oem_cp` 2.1.2, MIT, also works but is not needed.) | ~0 |
| 7z read | `sevenz-rust2` 0.28.0 (2026-12-11; the older `sevenz-rust` 0.6.1 is unmaintained since 2024-07) | yes | Apache-2.0 | LZMA/LZMA2 via `lzma-rust2`, BCJ x86/ARM/ARM64/PPC/IA64/SPARC and BCJ2, Delta (`decoder.rs:9`, `:342-350`, `archive.rs:373-380`) without any feature; bzip2/deflate/ppmd/zstd/brotli/lz4/AES are **optional features** (`decoder.rs:3-23`); solid archives (`archive.rs:59`); **memory limit** `ArchiveReader::new_with_memory_limit(reader, password, kb)` (`reader.rs:1940`) — the default is unlimited (`reader.rs:23`), so the limit must always be passed; streaming `for_each_entries` (`reader.rs:2335`). MSRV 1.93 (Docker uses `rust:1-slim`, CI uses the runner's stable; both newer). Writer with feature `compress` (verified: wrote and read back a Cyrillic-named entry in memory). | read-only (`default-features = false`): **+509 KB**; clean build of the read-only set 17.5 s wall / 56 s CPU on 4 cores |
| RAR read, pure Rust | `rars` 0.13.5 (first release 2026-05-13, 41 releases, last 2026-12-20, 168k recent downloads; repo github.com/bitplane/rars) | yes (deps libc, rustix, memmap2, chrono, crc32fast, blake2s_simd, aho-corasick, memchr; no `cc`) | Apache-2.0 | README: "supports all the archive types I could find … through to RAR 7", started "as an agentic development experiment … could use more testing at volume". Read API `ArchiveReader::read(&[u8])` / `read_reader` / `read_path` (`lib.rs:2076-2198`), `ArchiveReadOptions { password, cancellation, max_header_count, max_header_bytes, … }` (`lib.rs:222-260`), member meta `unpacked_size`, `is_directory`, `is_redirection`, `is_encrypted` (`lib.rs:798-815`), `name_is_unicode()`. Has a **writer** (`builder.rs:283`, `Builder::new(ArchiveVersion::Rar29 | Rar50)`), so tests can build RAR4/RAR5 fixtures in memory. Verified in the scratch crate: wrote RAR 2.9 (RAR4 format) and RAR 5.0 archives with a Cyrillic name and read them back. 96 `unsafe` occurrences in the crate. Crate download 5.4 MB. | read-only (`default-features = false`): **+2.38 MB**; with `write` (dev only) +4.3 MB |
| RAR read via C++ | `unrar` 0.5.8 → `unrar_sys` 0.5.8 | **no**: `build.rs` compiles the vendored UnRAR C++ source with `cc::Build::new().cpp(true).std("c++14")` | crate MIT/Apache, but the vendored code is under the **UnRAR licence** (freeware; "cannot be used to … re-create RAR compression algorithm"), not OSI | the image build stage has only `gcc musl-tools` and builds a **static musl** binary (`Dockerfile:22-26`, `CC_*_musl=musl-gcc`): there is no C++ compiler and no musl libstdc++, so `unrar` would need a new toolchain in the Dockerfile (not tried here) | not measured |
| other | `unarc-rs` 0.8.1 (wraps rars + sevenz-rust2 + zip + delharc…) | yes | MIT/Apache | pulls `zip ^9`, `rars ^0.12`, `sevenz-rust2 ^0.24` — duplicates; not recommended | — |
| tar / tar.gz | `tar` 0.4 and `flate2` already dependencies (`Cargo.toml`) | yes | MIT/Apache | cheap to add later (IM-05 refuses them in v1 with a message) | 0 |

**Recommendation:** zip (existing crate) + `sevenz-rust2` read-only with a memory limit, names decoded with `encoding_rs`. For RAR: **OWNER
DECISION OD-01** — recommended: `rars` read-only (pure Rust, Apache-2.0, no toolchain change, tests can make fixtures), gated behind strict limits and a
cargo feature so it can be dropped in one line; fallback if the owner declines: detect RAR and refuse with "This is a RAR archive. Repack it as .zip or
.7z and upload that." `unrar` is **not recommended** (C++ toolchain on musl, non-OSI licence, conflicts with "Rust only" in spirit because it compiles
foreign source into the binary). The plan works either way: IM-05 (detect and refuse) is always done; IM-06 (extract RAR) only after the owner decides.

### 1.5 Other facts that shape the design

* Chunked upload helper exists: `static/js/chunked-upload.js` (`ndChunkedUpload`, threshold 100 MB, parts of 80 MB; multipart fields `upload_id`,
  `chunk_index`, `file`; complete with `upload_id`, `filename`, `total_chunks`) — because reverse proxies (Cloudflare free: 100 MB) cap request bodies.
* The edits chunk store (`edits/upload_parts.rs:99-150`, `save_chunk_in`, `chunk_parts`) is tied to the Python-parity `Ctx`; the new module should
  speak the same protocol with its own small handler instead of going through `edits`.
* `textfold::ascii_fold` (`textfold.rs:8`) transliterates Cyrillic/Greek/accented Latin; already used by `dupes::norm_name`.
* No audit-log table exists (grep for `audit_log`/`activity_log` finds nothing); exports log through their own job table plus an `eprintln!` line.
* CI (`.github/workflows/tests.yml`): `cargo test --locked` and `node --test rust/nd-gateway/tests/*.js` only (the `tests/browser/*.test.js` are not in that
  glob). No ffmpeg, Playwright, 7z or unrar on the runner.
* Campaign Room campaign = `game_sessions` row; its pins are `session_room_items (world_id, game_session_id, kind, ref, …)` (`session_room.rs:988`);
  the Campaign Summary entity is recognised by `campaign_summary::is_summary_tag` (`campaign_summary.rs:463`).
* The Campaign Summary estimate pattern (`campaign_summary.rs:1452-1476`): seconds per part from the last finished run, else 120 s; `est_is_rough: true`.

### 1.6 Could not verify

* Nothing was run against a real Unsloth Studio, real Obsidian vaults, real Russian Windows-made zips, or real RAR files from WinRAR; the CP866/CP1251
  heuristic is designed from the formats, not tested on the owner's files.
* `rars` correctness on real-world RAR4/RAR5 archives, its behaviour on hostile input, and its memory use on large solid archives were not tested (only
  the tiny round trip above). Its maturity (7 months old) is a real risk.
* Size/compile numbers are from a glibc scratch build without LTO; the musl image build was not run.
* Whether `unrar` can be built in the Docker musl stage with an added C++ toolchain was not tried.
* Whether custom-field values with `[gmonly]` reach players on the entity page (1.3, last bullet) was not verified.
* Whether `sevenz-rust2` handles every 7-Zip method the owner's archives use (e.g. PPMd, which is an optional feature here) — archives using a disabled
  method are refused with a message naming the method.

---

## 2. Design decisions (with reasons)

### 2.1 One batch, one review, one apply

An **archive batch** (new module `rust/nd-gateway/src/archive_import/`) owns the upload, the inventory, the choices and the extraction. Everything that
becomes an entity goes through the **existing doc-import job** (one `doc_import_jobs` row linked to the batch): AI parts for prose files, and new
**structured parts** (no model) for frontmatter notes, tables and nd-world exports. So there is one review list, one Apply, one Undo, one history label.
Reason: `doc_import` already has the review, dupes, apply-with-history and undo; duplicating them would double the bugs.

After apply, batch hooks run in order: (1) attach pictures and clips, (2) resolve links into relations (two-phase), (3) write re-import tracking rows.
Each hook records what it wrote in `doc_import_jobs.applied_json` so Undo can take it back.

### 2.2 Archive safety limits (concrete numbers; constants in `archive_import/safety.rs`, env overrides where named; changing the defaults is OD-03)

| Limit | Value | Reason |
|---|---|---|
| Archive upload size | 512 MiB (`ND_ARCHIVE_MAX_MB`) | a vault with pictures fits; audio-heavy archives may need more (OD-03) |
| Entries (headers incl. folders) | 20,000 | listing cost |
| Files kept in the inventory | 5,000 | UI and DB size |
| Declared unpacked total | 2 GiB | disk |
| Actual bytes written per batch | 2 GiB (enforced while copying; a member that yields more than its declared size is cut and refused) | lying headers |
| Per-file unpacked | prose / structured / json 25 MiB (= doc importer limit); image 50 MiB; audio/video 1 GiB; map 50 MiB; nested archive 512 MiB; other classes are never extracted | |
| Compression ratio | a member with unpacked > 1 MiB and unpacked / packed > 200 is refused as "looks like a zip bomb"; for 7z solid blocks the ratio is checked per block | bombs |
| Nested archives | depth 1 (an archive inside the upload may be opened; an archive inside that is listed as unsupported), at most 20 nested archives, all counted against the same totals | 42.zip-style recursion |
| Path | after decoding: ≤ 1,024 bytes, ≤ 255 bytes per component, ≤ 32 components; `\` is a separator; leading `/`, `\`, `C:` are stripped (note on the row); a `..` component anywhere, NUL or control characters → the entry is refused (not "repaired") | zip-slip |
| Special entries | symlinks, hard links, devices, FIFOs, RAR redirections, 7z anti-items → listed as "special file, not extracted" | never follow links |
| Encrypted | zip: the entry is unsupported ("password-protected"); 7z with encrypted headers or RAR with encrypted headers: the whole archive is refused with 422 "This archive is password-protected. This version cannot open those: extract it on your computer and upload a normal archive." | no password prompt in v1 (OD-02) |
| Duplicate paths | first kept, later ones listed as "same name twice in the archive, skipped"; case-insensitive collisions are kept (files are never written by name) but flagged so link matching knows | |
| Time | listing 60 s; extraction 600 s per batch; checked between reads (a cancellation flag the copy loop polls every 1 MiB) | hangs |
| Memory | 7z: `new_with_memory_limit(.., 262_144 KiB)`; RAR (`rars`): `max_header_count = 20_000`, `max_header_bytes = 16 MiB`, default 16 MiB buffered limit; zip: streamed `by_index` + `take`; a member is held in memory only if ≤ 25 MiB and it is text to extract | OOM |
| Disk | upload: refuse 507 if free < upload size + reserve; extraction: refuse if free < sum of chosen declared sizes × 1.1 + reserve; re-check every 64 MiB written | `ND_MIN_FREE_MB` |
| Concurrency | one active batch per GM per world (409); at most 2 batches extracting at the same time server-wide (a static semaphore) | responsiveness |
| Never executing | members are written as `m<idx>.bin` with mode 0600, never with their own names or modes; nothing is opened by an outside program | |

**Private temp area:** `<data dir>/import_tmp/<batch_id>/` (data dir = `cfg.db_path.parent()`), created 0700; holds `archive.bin` and `m<idx>.bin`.
It is deleted on apply, discard, cancel-and-discard, 24 h after the batch's `updated_at`, and at start-up for every folder whose batch is not
`ready`/`running`/`review` or is older than 24 h (crash sweep). Exports built as jobs live in `<data dir>/export_tmp/<export_id>.zip` with the same sweep.

### 2.3 Name decoding (zip, and RAR4 non-Unicode names)

Per archive, not per file: if every raw name is valid UTF-8 (or the zip flag / 0x7075 field is set — `name()` equals the UTF-8 reading of
`name_raw()`), use UTF-8. Otherwise decode every non-UTF-8 name with CP866, CP1251 and CP437 and score each candidate encoding over the whole archive:
+2 per character in `а-яёА-ЯЁ`, +1 per ASCII letter/digit/space/`._-()`, −3 per box-drawing or control character (U+2500–U+257F, U+0080–U+009F), −2 per
character in `ÀÁ…ÿ` mixed inside a Cyrillic word. Highest total wins; ties → CP866 (what Windows "Send to → Compressed folder" writes on a Russian
system). The batch stores `name_encoding` (`auto:cp866` etc.) and the GM can override it in the dialog (UTF-8 / CP866 / CP1251 / CP437), which re-reads
the names (raw bytes are kept as `raw_name_b64` per item). 7z names are UTF-16 by format; RAR5 names are UTF-8.

### 2.4 Data model (all tables additive, created in `archive_import::ensure_tables` from both start-up and every request)

```sql
CREATE TABLE IF NOT EXISTS archive_imports (
  id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, created_by INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'uploading',   -- uploading|listed|refused|extracting|review|applied|undone|cancelled|interrupted|error|discarded
  phase TEXT NOT NULL DEFAULT '', note TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
  name TEXT NOT NULL DEFAULT '', format TEXT NOT NULL DEFAULT '', size INTEGER NOT NULL DEFAULT 0, sha256 TEXT NOT NULL DEFAULT '',
  name_encoding TEXT NOT NULL DEFAULT '', manifest_json TEXT NOT NULL DEFAULT '{}', counts_json TEXT NOT NULL DEFAULT '{}',
  options_json TEXT NOT NULL DEFAULT '{}', doc_job_id INTEGER NOT NULL DEFAULT 0, report_json TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS ix_archive_imports_world ON archive_imports(world_id, created_by, status);
CREATE TABLE IF NOT EXISTS archive_import_items (
  id INTEGER PRIMARY KEY AUTOINCREMENT, batch_id INTEGER NOT NULL, idx INTEGER NOT NULL, parent_idx INTEGER NOT NULL DEFAULT -1,
  path TEXT NOT NULL DEFAULT '', raw_name_b64 TEXT NOT NULL DEFAULT '', folder TEXT NOT NULL DEFAULT '',
  size INTEGER NOT NULL DEFAULT 0, packed INTEGER NOT NULL DEFAULT 0,
  class TEXT NOT NULL DEFAULT '',  -- prose|structured|ndexport|image|audio|video|map|archive|ignored|unsupported
  format TEXT NOT NULL DEFAULT '', reason TEXT NOT NULL DEFAULT '', warnings_json TEXT NOT NULL DEFAULT '[]',
  choice TEXT NOT NULL DEFAULT '', -- ai|structured|picture|clip|map|open|skip
  status TEXT NOT NULL DEFAULT 'listed', note TEXT NOT NULL DEFAULT '', sha256 TEXT NOT NULL DEFAULT '', tmp_name TEXT NOT NULL DEFAULT '',
  doc_file_id INTEGER NOT NULL DEFAULT 0, result_json TEXT NOT NULL DEFAULT '{}',
  UNIQUE(batch_id, idx));
CREATE TABLE IF NOT EXISTS import_sources (
  id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, entity_id INTEGER NOT NULL,
  source_key TEXT NOT NULL DEFAULT '',  -- 'nd:<export_id>' for nd-world exports, else 'name:<lower archive name without extension>'
  path TEXT NOT NULL DEFAULT '', external_id TEXT NOT NULL DEFAULT '', content_sha256 TEXT NOT NULL DEFAULT '',
  archive_sha256 TEXT NOT NULL DEFAULT '', batch_id INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS ix_import_sources_path ON import_sources(world_id, source_key, path);
CREATE INDEX IF NOT EXISTS ix_import_sources_ext ON import_sources(world_id, external_id);
CREATE TABLE IF NOT EXISTS archive_exports (
  id INTEGER PRIMARY KEY AUTOINCREMENT, world_id INTEGER NOT NULL, created_by INTEGER NOT NULL DEFAULT 0,
  status TEXT NOT NULL DEFAULT 'prepared', -- prepared|streamed|running|ready|error|cancelled|expired
  audience TEXT NOT NULL DEFAULT 'gm', layout TEXT NOT NULL DEFAULT 'vault', selection_json TEXT NOT NULL DEFAULT '{}',
  include_json TEXT NOT NULL DEFAULT '{}', counts_json TEXT NOT NULL DEFAULT '{}', file_name TEXT NOT NULL DEFAULT '',
  tmp_path TEXT NOT NULL DEFAULT '', size INTEGER NOT NULL DEFAULT 0, sha256 TEXT NOT NULL DEFAULT '', error TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL DEFAULT 0, finished_at INTEGER NOT NULL DEFAULT 0, expires_at INTEGER NOT NULL DEFAULT 0);
```
`doc_import_jobs` gains `batch_id INTEGER NOT NULL DEFAULT 0` (added with `PRAGMA table_info` + `ALTER TABLE … ADD COLUMN`), `doc_import_parts` gains
`kind TEXT NOT NULL DEFAULT 'ai'` (`ai` | `structured`), `started_at`, `finished_at INTEGER NOT NULL DEFAULT 0`.

`archive_exports` doubles as the export log (who, when, audience, layout, selection, counts); every export also prints
`nd-gateway: export <id> by user <uid> world <wid> audience=<gm|players> layout=<..> entities=<n>` to stderr.

### 2.5 Routes

Archive import (GM only, world-scoped, 401/403 like `doc_import::who`, `mod.rs:84-93`):

| Route | Purpose |
|---|---|
| `GET /api/archive-import/options` | limits, formats (incl. whether RAR is enabled), the GM's unfinished batch |
| `POST /api/archive-import/uploads?name=` | the raw archive as the body, **streamed to `archive.bin`** (not buffered), up to the limit; then listed |
| `POST /api/archive-import/uploads/chunk` / `…/uploads/complete` | the `ndChunkedUpload` protocol (multipart) for archives over 100 MB |
| `GET /api/archive-import/batches` / `GET …/batches/{id}` | list / one batch with its inventory tree, counts, estimate, status, per-file progress |
| `POST …/batches/{id}/encoding` `{encoding}` | re-decode names |
| `POST …/batches/{id}/choices` `{items:[{idx,choice}], folders:[{path,choice}]}` | the GM's choices |
| `POST …/batches/{id}/start` `{options}` | extract chosen files, create the linked doc-import job |
| `POST …/batches/{id}/(cancel|continue|discard)` | as doc-import |

Apply and Undo stay `POST /api/doc-import/jobs/{jid}/apply|undo`; the batch hooks run inside them when the job has `batch_id`.

Archive export (GM only): `GET /api/archive-export/options`, `POST /api/archive-export/estimate`, `POST /api/archive-export` (creates the
`archive_exports` row; small → `{id, stream: true}`, large → starts a job), `GET /api/archive-export/{id}/download` (streams a prepared small export once,
or serves a finished job file), `GET /api/archive-export/{id}` (job progress), `POST /api/archive-export/{id}/cancel`.

### 2.6 Classification rules (`archive_import/classify.rs`)

By content first (the same sniff as `text.rs:98-108` plus image magic bytes via the `image` crate's `guess_format`), then by extension:
1. **ignored:** `__MACOSX/`, `.DS_Store`, `Thumbs.db`, `desktop.ini`, `.obsidian/`, `.trash/`, `.git/`, `node_modules/`, `~$*` (Office temp), `*.tmp`,
   `.~lock.*#`, `._*` (AppleDouble). Default choice `skip`, collapsed in the tree.
2. **ndexport:** a top-level `manifest.json` with `"app": "nd-world"` and `"format": "nd-export"` (written by EX-02), or a `.json` that `importer::detect_kind`
   reads as `entity_bulk`/`entity_single` or the world-export shape `{"world":…, "entities":[…]}`. Default `structured`.
3. **structured:** `.md`/`.markdown` with YAML frontmatter (`---` first line) or inside a folder tree that has ≥ 3 `.md` files containing `[[`;
   `.csv`/`.tsv` with a header row that has a `name` (or `название`, `имя`, `title`) column; `.json` arrays of objects with `name`. Default `structured`.
4. **prose:** md/markdown/txt/html/htm/docx/odt/rtf/pdf not caught above. Default `ai` when the AI is set up, else `skip` with a note.
5. **image:** png/jpg/jpeg/gif/webp/avif/bmp/tiff (magic bytes). Default `picture` when a match exists (IM-14), else `skip`.
6. **audio/video:** mp3/ogg/opus/wav/flac/m4a/aac; mp4/webm/mov/mkv. Default `clip` when a match exists, else `skip`.
7. **map:** `.dd2vtt`, `.uvtt`. Default `map` (import as schematic).
8. **archive:** zip/7z (and rar when enabled) inside the upload. Default `skip`; choice `open` lists it as a subtree (depth 1).
9. **unsupported** with a plain reason: `.doc`/`.xls`/`.ppt` (OLE signature, "save as .docx/.xlsx/PDF"), `.xlsx`/`.ods` ("save as CSV"), `.yaml`/`.yml`
   ("no YAML reader in this version"), scanned PDFs (found at extraction: the doc reader's own 422), encrypted entries, special files, unknown types
   ("nd-world cannot read .xyz files").

---

## 3. The phased plan

Common test commands (run from `/home/user/nd-world/rust`):
* Unit tests of a module: `cargo test -p nd-gateway --lib archive_import::` (or the module named in the item).
* Integration tests: `cargo test -p nd-gateway --test archive_import <name filter>`; `--test archive_export`; `--test doc_import`.
* Node: `node --test rust/nd-gateway/tests/*.js` (from the repo root).
* Browser (local only, self-skipping in CI): build first `cargo build --release -p nd-gateway --bins`, then
  `DB_PATH=$(mktemp -d)/nd.db node --test rust/nd-gateway/tests/browser/archive_import.test.js`.

Test helpers to write once (IM-01) in `rust/nd-gateway/tests/archive_import.rs`: `fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8>` (zip 2
`ZipWriter` over `Cursor`), `fn zip_raw_names(entries: &[(&[u8], &[u8])]) -> Vec<u8>` (writes names without the UTF-8 flag: zip 2's
`start_file` always marks non-ASCII names UTF-8, so write the local/central headers by hand like `tests/browser/doc_import.test.js:zipStore` does),
`fn seven_of(entries) -> Vec<u8>` (sevenz-rust2 writer, dev-dependency with feature `compress`), `async fn upload_archive(t, name, bytes) -> (u16, Value)`,
`async fn batch(t, id) -> Value`. Reuse the mock Studio from `tests/doc_import.rs:13-61` (copy the small `router`/`Reply` block).

### Phase 1 — safe archive intake, inventory, classification, UI

### IM-01 Archive batch module, tables, private temp area, sweep, streamed upload (M)
Status: DONE ef20970

**Problem/evidence:** there is no archive intake; the doc importer buffers the whole body in memory and stops at 25 MB (`doc_import/mod.rs:132-140`).

**Change:**
* New `rust/nd-gateway/src/archive_import/mod.rs` (routes, `handles`, `serve`, GM check copied from `doc_import::who`), `store.rs` (tables of 2.4,
  `ensure_tables`, `tmp_dir(cfg, batch_id)`, `sweep(cfg, db)`, `purge`), register `pub mod archive_import;` in `lib.rs` next to `doc_import` (`lib.rs:22`)
  and dispatch next to `lib.rs:378`.
* `POST /api/archive-import/uploads?name=`: before reading, check GM, one active batch (409), `content-length` ≤ limit (413), disk guard (507). Stream
  the body (`http_body_util::BodyExt::frame` loop) into `import_tmp/<id>/archive.bin`, counting bytes; abort with 413 past the limit and delete the folder.
  Compute sha256 while streaming (`sha2` is a dependency). Insert the batch row first (`status='uploading'`) so the folder name is the batch id.
* Chunked: `POST …/uploads/chunk` (multipart `upload_id` 32 hex, `chunk_index` 0..2000, `file`) writes `import_tmp/_chunks/<upload_id>/<index:06>.part`;
  `POST …/uploads/complete` (multipart `upload_id`, `filename`, `total_chunks`) concatenates into a new batch's `archive.bin`. Use the existing
  multipart parser `crate::form::parse_multipart` (`form.rs:65`, it takes the whole body, so cap the chunk request at 81 MiB); if it does not fit, accept the parts as raw
  bodies with `?upload_id=&index=` and change `chunked-upload.js` usage in IM-08 accordingly (write which in the commit message).
* `sweep` at start-up (call from `startup.rs` next to `:1848`): delete `import_tmp/*` folders without a live batch or older than 24 h; mark `extracting`
  batches `interrupted`.
* For now the upload ends with `status='listed'` and an empty inventory (IM-03 fills it).

**Tests (`tests/archive_import.rs`):** `players_get_403_and_nobody_signed_in_gets_401` (every route); `an_upload_is_streamed_to_the_private_area_and_hashed`
(sha256 of the body equals `sha256` in the batch; file exists under `import_tmp/<id>/`); `an_upload_over_the_limit_is_413_and_leaves_nothing`
(set `ND_ARCHIVE_MAX_MB=1`, 2 MB body → 413, no folder, no `uploading` row left); `a_second_batch_while_one_is_open_is_409`;
`the_disk_guard_refuses_with_507` (`ND_MIN_FREE_MB` = a huge number); `chunks_are_joined_in_order`; `the_sweep_removes_orphans_and_old_batches`
(unit test on `store::sweep` with a temp dir).

**Verify:** `cargo test -p nd-gateway --test archive_import`.

**Risks/Rollback:** env vars in tests are process-global — set them inside one test and use `serial`-style separate DB names; or pass limits through a
`Limits` struct read once per request so tests can override via a header only in `cfg(test)`. Revert the commit to roll back; the tables are additive.

**Depends on:** none.

### IM-02 Safe extraction core: entries, path rules, limits, generated names (M)
Status: DONE a8e86d7

**Problem/evidence:** archives are untrusted (zip-slip, bombs, links); nothing in the code base guards this (`text.rs:400-402` only caps one XML member at 40 MB).

**Change:** `archive_import/safety.rs`:
* `pub struct Limits` with the numbers of 2.2 (constructor `Limits::from_env()`).
* `pub struct Entry { idx, raw_name: Vec<u8>, path: String, size: u64, packed: u64, is_dir, special: Option<&'static str>, encrypted: bool, method: String }`.
* `pub fn clean_path(decoded: &str) -> Result<(String, Vec<String>), &'static str>`: separators `\`→`/`, strip leading `/` and `X:` (note), drop `.`,
  refuse `..`, NUL/control chars, over-long; returns the clean path and notes.
* `pub fn check_entry(&Entry, &Limits, class) -> Result<(), String>` (per-file size by class, ratio rule), `pub struct Budget` (entries, files,
  declared total, written total, deadline, cancel flag) with `charge_*` methods returning a plain refusal message.
* `pub fn copy_limited(r: &mut dyn Read, w: &mut File, declared: u64, budget: &mut Budget) -> Result<u64, String>`: copies in 1 MiB steps, stops
  past `declared` or any budget, checks free disk every 64 MiB, honours the cancel flag and the deadline.
* `pub fn member_path(tmp: &Path, idx) -> PathBuf` → `m<idx>.bin`, created with `OpenOptions::create_new(true)` and mode 0600 (`std::os::unix::fs::OpenOptionsExt`).
* A trait `pub trait ArchiveReader { fn list(&mut self, budget) -> Result<Vec<Entry>, Refusal>; fn extract(&mut self, wanted: &[usize], tmp: &Path, budget) -> Result<Vec<(usize, Result<u64, String>)>, Refusal>; }`
  (`extract` must handle solid formats in one pass).

**Tests (unit, `safety.rs`):** `clean_path_refuses_dot_dot_and_control_chars` (`a/../b`, `..`, `a\..\b`, `a\0b` → Err); `clean_path_strips_absolute_and_drive`
(`/etc/x` → `etc/x` with a note, `C:\x\y` → `x/y`); `overlong_paths_are_refused` (1,025 bytes, 256-byte component, 33 components);
`ratio_rule_flags_a_bomb_but_not_text` (1 GiB/1 MiB refused, 20 MiB/2 MiB accepted, 900 KiB/1 KiB accepted because < 1 MiB);
`copy_limited_stops_at_the_declared_size` (a reader yielding more than declared → Err "more data than the archive says"); `budget_refuses_past_totals`;
`member_files_are_0600_and_never_overwritten`.

**Verify:** `cargo test -p nd-gateway --lib archive_import::safety`.

**Risks/Rollback:** none beyond the module. **Depends on:** IM-01.

### IM-03 Zip reader with name decoding (M)
Status: DONE 9116235

**Problem/evidence:** zip 2.6.1 decodes non-flagged names as CP437 (`zip-2.6.1/src/read.rs:1299`), which turns Russian Windows zips (CP866) into
`ÅÑ…` noise; 1.4/2.3.

**Change:**
* `rust/nd-gateway/Cargo.toml`: add `encoding_rs = "0.8"` (already in the lockfile through lopdf; run `cargo build` and commit `Cargo.lock` only if it changes).
* `archive_import/names.rs`: `pub fn choose_encoding(raw_names: &[&[u8]]) -> &'static str` (the scoring of 2.3), `pub fn decode(raw: &[u8], enc: &str) -> String`
  (`utf8` lossless else lossy, `cp866` = `encoding_rs::IBM866`, `cp1251` = `WINDOWS_1251`, `cp437` = zip's table: implement a 128-entry table or use
  `zip::read` name for that case).
* `archive_import/zip_read.rs`: implements `ArchiveReader` over `zip::ZipArchive<File>`: `list` uses `by_index_raw` (no decompression) to read
  `name_raw()`, sizes, `encrypted()`, `is_symlink()`/`unix_mode()` (S_IFLNK, S_IFCHR, S_IFBLK, S_IFIFO → special), method; `extract` streams `by_index`
  into `copy_limited`. Names: if `name()` equals `String::from_utf8(name_raw)` → UTF-8 is trusted; otherwise the archive-wide choice.
* After upload (IM-01) call the reader for zip files (magic `PK\x03\x04`, `PK\x05\x06`), fill `archive_import_items` (`path`, `raw_name_b64`, `folder`,
  `size`, `packed`, `class` = '' for now), set `name_encoding`, `status='listed'`; a corrupt zip → `status='refused'` with "This file is not a zip
  archive the app can read (it may be damaged)".
* `POST …/batches/{id}/encoding` re-decodes from `raw_name_b64`.

**Tests:** unit `names.rs`: `cp866_names_win` (raw `8F E0 A8 A2 A5 E2 2E 6D 64` with two more CP866 names → `cp866`, "Привет.md"); `cp1251_names_win`;
`utf8_without_flag_is_utf8`; `ascii_only_stays_ascii`. Integration: `a_zip_is_listed_with_sizes_and_folders`; `a_cp866_zip_shows_russian_names_and_can_be_switched_to_cp1251`;
`zip_slip_entries_are_refused_and_listed` (`../evil.md`, `/abs.md`: first refused with a reason, second stripped); `a_symlink_entry_is_special_and_not_extracted`
(unix mode 0o120777 via `SimpleFileOptions::unix_permissions`); `an_encrypted_entry_is_unsupported` (write the general-purpose flag bit 0 in a hand-made
header, or use zip 2 `with_deprecated_encryption` if available in 2.6.1 — check `zip::write::FileOptions`); `a_zip64_archive_is_read` (zip 2 writer with
`large_file(true)` on a small entry); `a_damaged_zip_is_refused_plainly`.

**Verify:** `cargo test -p nd-gateway --lib archive_import::names` and `cargo test -p nd-gateway --test archive_import zip`.

**Risks/Rollback:** the heuristic may pick the wrong code page for mixed archives → the GM switch. **Depends on:** IM-02.

### IM-04 7z reader (sevenz-rust2, read-only, memory limit) (M)
Status: DONE 9f7759d

**Problem/evidence:** 1.4 (7z row).

**Change:**
* `Cargo.toml`: `sevenz-rust2 = { version = "0.28", default-features = false }`; `[dev-dependencies] sevenz-rust2 = { version = "0.28", default-features = false, features = ["compress"] }`
  (resolver 2 keeps the encoder out of the release binary).
* `archive_import/sevenz_read.rs`: `ArchiveReader` via `ArchiveReader::new_with_memory_limit(File, Password::empty(), 262_144)`; list from
  `archive().files` (`name()`, `size()`, `is_directory()`, `has_stream()`, `is_anti_item()`); a header that needs a password → the whole archive refused
  (2.2 message); an unsupported method error → refused "uses a compression method this version cannot read (…)" naming it; `extract` uses
  `for_each_entries` once over the archive, copying wanted entries through `copy_limited` and draining unwanted ones (solid blocks must be read in order);
  check the per-block ratio (sum of a folder's unpacked sizes vs its packed size, from `archive().folders`/`pack_sizes` — read the crate's `Archive` struct
  to find the field names; if not exposed, apply the archive-wide ratio).
* Dispatch on magic `37 7A BC AF 27 1C`.

**Tests:** `a_7z_is_listed_and_extracted` (built with the writer, Cyrillic names); `a_solid_7z_extracts_only_the_chosen_files_in_one_pass`
(writer in solid mode if the crate supports it — `ArchiveWriter::push_archive_entries` with a solid option; otherwise assert on a normal archive and note it);
`a_password_protected_7z_is_refused_plainly` (only if the dev writer can encrypt with the `aes256` feature — add `aes256` to the dev features for this test;
if it cannot, write the test against a tiny committed fixture made with 7-Zip, see 3.6 note, or skip with a comment);
`a_7z_bomb_is_refused` (1 entry of 300 MB of zeros compresses to a few KB: assert refusal before extraction; build it in the test with the writer — takes
a few seconds; if too slow, 60 MB with the per-file limit lowered through `Limits`).

**Verify:** `cargo test -p nd-gateway --test archive_import sevenz`.

**Risks/Rollback:** compile time +~20 s; binary +~0.5 MB. Remove the dependency and the module to roll back. **Depends on:** IM-02.

### IM-05 RAR and other formats: detect and refuse with a plain message (S)
Status: DONE 451bb6e

**Problem/evidence:** 1.4; OD-01 is open. A RAR upload must never be misread or crash the listing.

**Change:** `archive_import/detect.rs`: `pub fn sniff(head: &[u8], name: &str) -> Format` — zip, 7z, rar (`52 61 72 21 1A 07 00` RAR4, `52 61 72 21 1A 07 01 00`
RAR5), tar (`ustar` at 257), gzip (`1F 8B`), bzip2 (`BZh`), xz (`FD 37 7A 58 5A 00`), other. Anything but zip/7z (and rar when IM-06 is DONE and enabled):
`status='refused'`, 415 with: RAR → "This is a RAR archive. This version cannot open RAR files: repack it as .zip or .7z and upload that."; tar/gz/bz2/xz →
"…tar/gzip archives are not supported yet: repack as .zip or .7z."; other → "This file is not an archive nd-world can open (.zip or .7z)." The archive
file is deleted at once. `GET /options` returns `formats: [".zip", ".7z"]` (+ `".rar"` when enabled).

**Tests:** `a_rar4_and_a_rar5_are_refused_with_the_repack_message` (the 8-byte signatures + junk); `a_tar_gz_is_refused`; `a_renamed_txt_called_zip_is_refused`.

**Verify:** `cargo test -p nd-gateway --test archive_import refused`.

**Risks/Rollback:** none. **Depends on:** IM-01.

### IM-06 RAR extraction with the pure-Rust `rars` crate (M)
Status: DONE aaa00f0 (rars =0.13.5, feature `rar`); the image is built with `--features rar` (owner: yes), see the Dockerfile and docs/FORK_STATUS.md

**Problem/evidence:** 1.4 (RAR rows).

**Change (only after the decision):** `Cargo.toml`: `rars = { version = "=0.13.5", default-features = false, optional = true }` and a feature
`rar = ["dep:rars"]` that is in `default` (so the owner can build without it); dev-dependency `rars` with `features = ["write"]`.
`archive_import/rar_read.rs`: `ArchiveReader::read_path_with_options(path, ArchiveReadOptions { max_header_count: Some(20_000), max_header_bytes: Some(16 << 20), cancellation: Some(&token), .. })`;
list from `members()` (`meta.name`, `name_is_unicode()`, `unpacked_size`, `packed_size`, `is_directory`, `is_redirection` → special, `is_encrypted` → unsupported;
header-encrypted archive → refused); non-Unicode names through `names::choose_encoding`; extract with `open_member`/`read_member_at` streaming into
`copy_limited` (members > 25 MiB must use the streaming API, not `read_member_at`, which returns a `Vec`); multi-volume (`is_split_before/after`) →
refused "multi-part RAR archives are not supported: join or repack them". `detect.rs` accepts RAR when `cfg!(feature = "rar")`.

**Tests:** `rar4_and_rar5_made_in_the_test_are_listed_and_extracted` (`Builder::new(ArchiveVersion::Rar29 | Rar50)`, Cyrillic names);
`a_rar_with_a_dot_dot_member_is_refused` (Builder may refuse to write `..`: then build the name `a/../b` with raw bytes if the API allows, else skip with a comment);
`an_encrypted_rar_is_refused` (Builder `.password(Some(..))` needs `encryption` in dev features); `a_rar_bomb_is_refused`.

**Verify:** `cargo test -p nd-gateway --test archive_import rar`; `cargo build --release -p nd-gateway --bins` and report the binary size change.

**Risks/Rollback:** young crate (1.4); hostile input. Rollback: `default-features` without `rar`, or revert. **Depends on:** IM-02, IM-05.

### IM-07 Classification, inventory tree and the AI estimate (M)
Status: DONE 8c3239e

**Problem/evidence:** Part B; classes in 2.6; the Campaign Summary estimate pattern `campaign_summary.rs:1452-1476`.

**Change:**
* `archive_import/classify.rs`: `pub fn classify(path: &str, head: &[u8], size: u64) -> (class, format, reason, default_choice)` with the rules of 2.6.
  Reading `head` needs the first 4 KiB of a member: for zip use `by_index` + `take(4096)` during listing (cheap); for 7z solid archives read heads only
  for entries ≤ 4 MiB while draining (or classify by extension and refine at extraction — write which). Frontmatter / wiki-link / CSV-header rules
  need those 4 KiB.
* A nested archive (`class='archive'`) has choice `skip` by default.
* `archive_import/inventory.rs`: `pub fn tree(items) -> Value` — folders with counts per class and total size; files with `idx, name, size, class,
  format, reason, choice, warnings`; `counts` by class; case-collision warnings; `pub fn estimate(db, items, opts) -> Value`: characters of AI-chosen prose
  files are unknown before extraction, so estimate tokens from file size by format (txt/md: bytes/1.0; html: bytes/3; docx/odt: packed bytes × 3; pdf:
  1,800 characters per 100 KB; rtf: bytes/2) → `long_io::est`-like tokens (chars/3.5) → parts with `doc_import::chunk::part_tokens(window, think_room)`
  → seconds per part from the last finished doc-import parts (`finished_at - started_at` average, IM-23) else 120 s; answer `{parts, tokens_in,
  est_seconds, est_is_rough: true}`. Note the 1,200,000-character job cap: if the estimate exceeds it, say "the AI part is too large for one import; choose
  fewer files" (OD-07).
* `GET …/batches/{id}` returns `{batch, tree, counts, estimate, items_total}`; `POST …/choices` validates choices against the class (e.g. `picture` only for
  images) and stores them; folder choices apply to every descendant of a compatible class.

**Tests (unit):** `junk_is_ignored` (`__MACOSX/x`, `.obsidian/app.json`, `~$Doc.docx`, `.DS_Store`); `frontmatter_notes_are_structured`;
`csv_with_a_name_column_is_structured_and_without_is_unsupported`; `legacy_doc_by_signature_is_unsupported_with_the_save_as_reason`; `images_by_magic_not_by_name`
(a PNG called `x.txt` → image); `an_nd_export_manifest_marks_ndexport`. Integration: `the_inventory_counts_every_class_and_folders_aggregate`;
`folder_choice_applies_to_compatible_children_only`; `the_estimate_is_rough_and_uses_the_default_when_no_history`.

**Verify:** `cargo test -p nd-gateway --lib archive_import::classify` and `cargo test -p nd-gateway --test archive_import inventory`.

**Risks/Rollback:** misclassification → the GM can change the choice per file. **Depends on:** IM-03 (IM-04 for 7z heads).

### IM-08 The "Import from archive" dialog: tree, choices, counts, estimate (L)
Status: DONE a68248b

**Problem/evidence:** Part B UI; the doc-import dialog pattern `static/js/doc-import.js` (339 lines) and `doc-import-core.js`.

**Change:**
* `static/js/archive-import-core.js` (pure, Node-testable, exported via `module.exports` when present like `doc-import-core.js`): `buildTree(items)`,
  `applyFolderChoice(tree, path, choice)`, `countsOf(tree)`, `formatSize(bytes)`, `formatEta(seconds)`, `choicesPayload(tree)`, `allowedChoices(cls)`.
* `static/js/archive-import.js`: a `<dialog id="nd-ai-dialog">` with: a drop zone (accept `.zip,.7z` + `.rar` when `options.formats` has it), upload with
  progress through `ndChunkedUpload` (directUrl `/api/archive-import/uploads?name=…` — if IM-01 chose raw bodies for the direct path, call `fetch` for ≤ 100 MB
  and `ndChunkedUpload` only above); the refusal message as is; the **inventory tree** (folders collapsible, ignored folders collapsed, each row: icon by
  class, name, size, a `<select>` with the allowed choices, the reason in grey for unsupported/ignored); a name-encoding select when the batch is not UTF-8
  ("Names look wrong? Try: CP866 / CP1251 / CP437 / UTF-8"); counts ("312 files: 40 notes as entities (no AI), 12 documents for the AI (~25 min of
  GPU time, rough), 85 pictures, 3 clips, 170 skipped"); options reused from the doc-import dialog (kinds, default kind, tags, folder, visibility GM only
  by default, language, instruction, thinking); one **Start import** button.
* Entry points (GM only): a "📦 Import from an archive…" section at the top of `assets/templates/import.html` and a button next to "📄 Import from document…"
  on the Entities list pages (grep that button's template and copy how its script is included). Use existing CSS classes of the doc-import dialog; no new
  colours.
* After Start, the dialog shows per-file progress (IM-09) and then opens the existing doc-import review for `doc_job_id` (call the doc-import dialog's open
  function with that job id if it exposes one; otherwise link "Review the proposals" to the Entities page with `?doc_import_job=<id>` and make
  `doc-import.js` open that job on load — write which).

**Tests:** `rust/nd-gateway/tests/archive_import_core.js` (`node:test`): `buildTree nests folders and sums sizes`, `applyFolderChoice skips incompatible classes`,
`countsOf counts by choice`, `choicesPayload lists only changed rows`, `formatEta says about N min`. Browser test in IM-26.

**Verify:** `node --test rust/nd-gateway/tests/*.js`; `cargo test -p nd-gateway --test archive_import` still passes.

**Risks/Rollback:** large trees (5,000 rows): render folders collapsed and only expand on click; revert the JS/template commits. **Depends on:** IM-07.

### IM-09 Batch start: extract the chosen files, feed prose to a linked doc-import job, per-file progress (M)
Status: DONE ceac193

**Problem/evidence:** `job::start` needs uploaded `doc_import_files` rows, requires the AI (`job.rs:212`) and caps 10 files (`job.rs:218`).

**Change:**
* `archive_import/run.rs`: `start(cfg, db, wid, uid, bid, input)`: validates choices, disk guard for the chosen declared sizes, sets `status='extracting'`,
  spawns a thread (same pattern as `job::spawn`, `job.rs:254-260`) that: extracts the chosen members (`ArchiveReader::extract`, one pass), updates each
  item's `status` (`extracted` / `failed` + note) and `sha256`; for `ai` items calls `doc_import::text::extract(name, bytes)` and inserts a
  `doc_import_files` row (`job_id=0`, `user_id`) storing `doc_file_id` — a refusal (scanned PDF, `.doc`) marks the item `failed` with that message
  (failure isolation: the batch goes on); a nested archive with choice `open` is listed into child items (`parent_idx`) at start time instead (see IM-07)
  — v1: `open` re-runs listing for that member into new items and returns to `listed` so the GM can choose (write this in the commit).
* `doc_import::job`: add `pub fn start_for_batch(cfg, db, wid, uid, bid, file_ids, structured: Vec<StructuredPart>, opts)`: like `start` but no 10-file cap
  (keep `MAX_JOB_CHARS`), AI required only if there are AI files, sets `batch_id`. `StructuredPart` comes in IM-10; until then pass an empty vector.
  Keep `start` unchanged for the dialog.
* Batch `status`: `extracting` → `review` (job created, `doc_job_id` set) or `error`. `cancel` sets a flag the copy loop polls; `continue` re-extracts failed
  items; `discard` deletes the folder, the staged `doc_import_files` rows and the batch rows (keeps nothing).
* `startup.rs`: `archive_import::store::sweep` marks `extracting` → `interrupted` (Continue offered).

**Tests:** `prose_files_become_a_doc_import_job_linked_to_the_batch` (mock Studio, zip with 2 md + 1 pdf; job has `batch_id`, 3 files, proposals appear);
`a_scanned_pdf_fails_alone_and_the_rest_goes_on`; `cancel_stops_extraction_and_continue_finishes`; `a_restart_marks_the_batch_interrupted`;
`discard_deletes_the_private_folder_and_staged_text`; `nothing_is_written_to_entities_before_apply`; `extraction_refuses_when_the_disk_guard_trips`.

**Verify:** `cargo test -p nd-gateway --test archive_import start` and `cargo test -p nd-gateway --test doc_import` (unchanged behaviour).

**Risks/Rollback:** touching `job.rs` — keep `start` intact and add a new function. **Depends on:** IM-07.

### Phase 2 — structured importers, pictures and clips, links, re-import tracking, export basics

### IM-10 Proposals carry their source; structured (no-model) parts in the review list (M)
Status: DONE 1a19436

**Problem/evidence:** `Proposal` has no source/folder/fields/media (`proposal.rs:29-46`); review derives from parts (`job.rs:514`).

**Change:**
* `proposal.rs`: add `#[serde(default)]` fields: `folder: String`, `source: Option<Source { item_idx: i64, path: String, line: u32 }>`, `external_id: String`,
  `fields: serde_json::Map` (custom fields by template field id), `media: Vec<i64>` (archive item idxs), `visibility: String` ("" = job default),
  `links: Vec<String>` (raw `[[targets]]` and relative md links, resolved in IM-15), `content_sha256: String`. Old stored JSON still deserialises.
* `doc_import::job`: `pub struct StructuredPart { label, file_idx, proposals: Vec<Proposal> }` inserted as `doc_import_parts` rows with `kind='structured'`,
  `status='done'` at job start; the worker skips them. Review rows show "No AI: read from <path>" instead of a page.
* `apply.rs`: when creating/merging, use `folder` (if not empty) over the job folder, write `fields` into `custom_fields_json` only for keys that exist in the
  entity's template (look up the world's template for the kind via `entity_templates`, match by field id or label case-insensitively; others are appended to
  the body as a Markdown table "Imported fields"), and the source note says "Imported from <archive name> › <path>". `visibility` "players" only if the job
  default allows (OD-13 default: ignore and keep GM-only).
* `static/js/doc-import.js`: show `source.path` and "No AI" badge; no other UI change.

**Tests:** unit `old_proposal_json_still_reads`; integration (`tests/archive_import.rs`): `structured_parts_appear_in_the_review_without_any_model_call`
(the mock Studio's `seen` stays empty when only structured files are chosen and the AI is not configured); `apply_writes_folder_fields_and_the_source_note`.

**Verify:** `cargo test -p nd-gateway --lib doc_import::proposal`; `cargo test -p nd-gateway --test doc_import`; `cargo test -p nd-gateway --test archive_import structured`.

**Risks/Rollback:** schema of proposals_json grows — serde defaults keep compatibility. **Depends on:** IM-09.

### IM-11 Markdown / Obsidian notes importer (M)
Status: DONE c245041

**Problem/evidence:** vaults are folders of `.md` with frontmatter, tags, aliases, `[[links]]`; `knowledge.rs:29` / `:57` parse these but are private and
never create entities.

**Change:**
* `knowledge.rs`: make `parse_frontmatter`, `Fm`, `extract_wikilinks` `pub(crate)` (no behaviour change).
* `archive_import/structured_md.rs`: `pub fn note_to_proposal(path, text, kinds, mapping) -> Proposal`: name = frontmatter `title`/`name` else the file stem;
  kind = frontmatter `kind`/`type`/`category` mapped to a world kind (case-insensitive, also the kind label and Russian labels from the world's kind list),
  else by folder (`mapping` from IM-24; default heuristics: folder names containing npc/characters/персонажи → character, locations/места → location,
  factions/organizations/фракции → organization, bestiary/monsters/creatures/бестиарий → creature, items/предметы → item, sessions/сессии → note with tag
  `session`), else the default kind; aliases = frontmatter `aliases`/`alias`; tags = frontmatter `tags` + inline `#tags` (not inside code or headings);
  summary = frontmatter `summary`/`description` else the first paragraph (≤ 300 chars); body = the Markdown without frontmatter, Obsidian `%%comments%%`
  removed, `==highlight==` → `**`; `links` = wiki links + relative `.md` links; `media` = `![[img.png]]` and `![](rel/path.png)` resolved to archive items
  by path relative to the note, then by unique file name in the archive; folder = the note's folder path (unless the mapping says otherwise);
  `external_id` = frontmatter `nd_id` when present; `content_sha256` of the raw file.
* Frontmatter keys not used above become `fields` (string values) for IM-10 matching.
* `run.rs`: structured `.md` items → `StructuredPart`s (one per file).

**Tests (unit):** `frontmatter_title_kind_aliases_tags`; `kind_from_folder_when_frontmatter_is_silent` (`Персонажи/Мира.md` → character);
`obsidian_embeds_become_media_refs`; `wiki_links_are_collected_not_resolved`; `comments_and_highlights_are_cleaned`. Integration:
`an_obsidian_vault_zip_becomes_reviewable_entities_without_ai` (5 notes in folders, `.obsidian/` ignored).

**Verify:** `cargo test -p nd-gateway --lib archive_import::structured_md`; `cargo test -p nd-gateway --test archive_import vault`; `cargo test -p nd-gateway --test knowledge` if such a test exists (grep `tests/` for knowledge).

**Risks/Rollback:** mapping guesses — the review list lets the GM change kind; revert. **Depends on:** IM-10.

### IM-12 CSV / TSV / JSON tables importer (M)
Status: DONE 6779d36

**Problem/evidence:** no CSV import exists (1.2); `world_workbench/docs.rs:413` `parse_csv` is a reusable reader.

**Change:** `archive_import/structured_table.rs`: decode bytes (UTF-8 with/without BOM, else CP1251 via `encoding_rs` when invalid UTF-8 — Excel on a Russian
system); TSV when the header line has more tabs than commas or `;` (Excel RU uses `;`: detect delimiter among `,`, `;`, `\t` by the header); header mapping
(case-insensitive, Russian synonyms): name/название/имя/title → name; kind/type/тип → kind; subtype; summary/description/описание → summary;
body/text/notes/текст → body; tags/теги; folder/папка; aliases/псевдонимы; image/picture/портрет → a media ref by file name. Other columns → `fields`;
rows without a name are skipped and counted. JSON array of objects: same keys. One proposal per row; `external_id` = an `id` column when present;
`content_sha256` per row (hash of the row's normalised values) so re-import can tell changed rows; source `path` + `line`. Cap 5,000 rows per file.

**Tests (unit):** `semicolon_csv_in_cp1251_with_russian_headers`; `tsv_bestiary_extra_columns_become_fields`; `rows_without_names_are_counted_not_imported`;
`json_array_of_objects`. Integration: `a_bestiary_csv_becomes_creatures_with_fields` (with a world template for creature having `hp` → `custom_fields_json.hp`).

**Verify:** `cargo test -p nd-gateway --lib archive_import::structured_table`; `cargo test -p nd-gateway --test archive_import table`.

**Risks/Rollback:** odd CSVs — failures isolated per file. **Depends on:** IM-10.

### IM-13 nd-world exports importer (world JSON, entity arrays, the export bundle) (M)
Status: DONE f3e2edc

**Problem/evidence:** `world_import` (`edits/ai_attach.rs:407`) overwrites every field by (name, kind) with no review; `importer::detect_kind`
(`importer.rs:99`) recognises entity JSON.

**Change:** `archive_import/structured_nd.rs`: read (a) the world export `{world, entities:[…]}` and per-kind arrays (`export.rs` format: every column,
`image_data` data URI), (b) `entity_single`/`entity_bulk` JSON, (c) the bundle written by EX-04 (`manifest.json` + `entities/*.json` + `attachments/`).
Map each entity to a `Proposal` keeping `subtype, aliases, tags, folder, summary, body, custom_fields_json → fields, template slug`, `external_id =
"nd:<export_id>:<entity id>"` (bundle) or `"nd-json:<sha of name+kind>"` (old JSON); `image_data` → a picture written to the batch folder as an extra item
so IM-14 attaches it; relations from the bundle → `links`. The batch `manifest_json` stores the manifest; `GET batch` shows "nd-world export from
<world> on <date> (<audience>)" and, when the manifest says `audience: players`, a note "this is a player copy: GM-only text is not in it".

**Tests:** `a_world_json_export_becomes_proposals_with_fields_and_pictures` (build with `GET /worlds/{id}/export` in a first world, import into a second);
`an_entity_bulk_json_is_read`; `the_bundle_manifest_is_recognised` (after EX-04; until then use a hand-made manifest in the test).

**Verify:** `cargo test -p nd-gateway --test archive_import ndexport`.

**Risks/Rollback:** large data URIs — the 25 MiB per-JSON limit applies. **Depends on:** IM-10.

### IM-14 Pictures and clips: match and attach (M)
Status: DONE 92cc2dc (pictures, audio). FOLLOW-UP DONE (owner: yes to maps and video): `import_uvtt` is split into `uvtt_prepare` / `uvtt_insert_schematic` / `import_uvtt_file` (`edits/props.rs`, shared by the route and the archive importer); maps are attached as GM-only schematics (`media::attach_maps`, undo per file with `media::undo_maps`); video clips (`entity_media::attach_video`, 1 GiB, 300 per world) are attached hidden like audio.

**Problem/evidence:** the bulk image import matches by file name in the page only (`import.html:142-147`); `em_ingest` (`edits/entity_media.rs:347`)
is tied to `Ctx`; pictures are capped at 100 per entity (`entity_media.rs:7`).

**Change:**
* `edits/entity_media.rs`: factor the file-handling core of `em_ingest` into `pub(crate) fn ingest_file(db, cfg, wid, entity_id, src: &Path, filename, visible: bool) -> Result<Value, String>`
  (image → the same conversion/thumbnail path `em_ingest` uses; audio/video → `audio_clips`/`video_clips` with `entity_id`, `visible_to_players`);
  `em_ingest` calls it (existing entity-media tests must still pass — run them).
* `archive_import/media.rs`: `pub fn match_media(items, proposals) -> Vec<(item_idx, proposal_ref, how)>`: (1) explicit refs from notes/tables/bundles
  (`media`), (2) file stem == name or alias by `dupes::norm_name`, (3) the image is the only picture in a folder named like the entity, (4) a folder
  `<entity>/` containing the note `<entity>.md`. Unmatched images/clips stay `skip` (or the GM picks "attach to…" an entity in the inventory: a search box,
  IM-08 follow-up, optional).
* Review list: each row lists its matched media (thumbnail via a GM-only `GET /api/archive-import/batches/{id}/items/{idx}/thumb` that serves the
  extracted file only for image items ≤ 50 MiB with `content-type` from the magic, `cache-control: private, no-store`).
* Apply hook (after entities exist): for each matched media: portrait (`image_url`) **only if the entity has none and the match is (1) or (2)** (OD-04
  default), otherwise added to Media pictures with `visible = false`; clips attached with `visible_to_players = 0`. Record created picture uids / clip ids
  in `applied_json` for undo. Over 100 pictures → the rest skipped and reported.
* Maps: `.dd2vtt`/`.uvtt` with choice `map` → call the UVTT import core (factor `import_uvtt` in `edits/props.rs:56` the same way, or skip with a note if
  it cannot be separated in two attempts — then mark the map part SKIPPED inside the commit message and leave maps `unsupported`).

**Tests:** `a_portrait_named_like_the_entity_becomes_its_picture`; `an_entity_with_a_picture_keeps_it_and_gets_a_hidden_media_picture`;
`a_clip_is_attached_hidden`; `undo_removes_attached_media`; existing entity-media tests (`grep -l em_ingest rust/nd-gateway/tests`; run those test files).

**Verify:** `cargo test -p nd-gateway --test archive_import media` + the entity media test file(s).

**Risks/Rollback:** the refactor of `em_ingest` — keep it mechanical; revert. **Depends on:** IM-10, IM-11.

### IM-15 Two-phase link resolution into relations (M)
Status: DONE ff410dd

**Problem/evidence:** doc-import resolves relations only by name/alias among written entities (`DOCUMENT_IMPORT.md` "Relations"); vault links need
path-aware resolution after everything exists; vault sync deletes relations with `source_path` set (`knowledge.rs:361`).

**Change:** `archive_import/links.rs`, run as an apply hook after all entities of the batch are written: for each created/merged entity with `links`:
resolve `[[Target|alias#heading]]` → target by (a) an entity created in this batch whose source path stem == Target (case-insensitive, Obsidian semantics:
shortest unique path), (b) name/alias exact or `norm_name` among batch entities, (c) the world's entities by exact name or alias (never fuzzy). Relative
`[x](../npc/Mira.md)` → by resolved path. Relation label: a frontmatter key that held the link (`location: [[X]]` → `location`), else `mentions`.
Insert into `entity_relations` with `source_path` NULL (so `knowledge` sync never deletes them), skip duplicates (same source, target, relation), record
ids in `applied_json`. Unresolved links: one GM-only entity note per entity listing them. Report counts.

**Tests (unit):** `wiki_link_resolves_by_path_stem_then_name`; `alias_and_heading_parts_are_ignored_for_matching`; `ambiguous_stems_prefer_the_shortest_path`.
Integration: `links_become_relations_after_all_files_are_created` (A links B, B links A, both new); `unresolved_links_are_listed_in_a_gm_note`;
`undo_removes_the_relations`.

**Verify:** `cargo test -p nd-gateway --lib archive_import::links`; `cargo test -p nd-gateway --test archive_import links`.

**Risks/Rollback:** many `mentions` relations clutter the graph — label from frontmatter only, else `mentions`; the GM can delete. **Depends on:** IM-11.

### IM-16 Re-import tracking: new / changed / unchanged, update instead of duplicate (M)
Status: DONE 78a67d5

**Problem/evidence:** importing the same archive twice today would create duplicates or, with doc-import merge, append sections (`apply.rs` merge only
avoids repeating identical text).

**Change:** `archive_import/sources.rs`: on apply, upsert `import_sources` rows per created/merged entity (`source_key`, `path`, `external_id`,
`content_sha256`, `archive_sha256`, `batch_id`). At inventory time and when building structured proposals, look up by `external_id` first, then
`(source_key, path)`: same hash → the proposal's default action `skip` with "unchanged since <date>"; different → `merge` into that entity with
"changed since the last import"; missing entity (deleted since) → `create` with a note. Same `archive_sha256` as a finished batch → a banner "this exact
archive was imported on <date>". The GM can always change the action. Counts `new/changed/unchanged` in the inventory and the review header.

**Tests:** `importing_the_same_vault_twice_changes_nothing`; `an_edited_note_is_offered_as_an_update_to_the_same_entity`; `a_deleted_entity_is_offered_as_new`;
`the_same_archive_hash_shows_the_banner`.

**Verify:** `cargo test -p nd-gateway --test archive_import reimport`.

**Risks/Rollback:** `source_key` by archive name is weak for renamed archives — nd-world exports use the manifest's export id; others fall back to path
matching across any `source_key` when exactly one match exists. **Depends on:** IM-11, IM-12, IM-13.

### IM-17 Batch report and undo per batch and per file (S-M)
Status: DONE a836f4d

**Problem/evidence:** undo exists per doc-import job (`apply.rs:410`); a batch also attaches media and relations; the owner wants per-file failure isolation.

**Change:** `GET …/batches/{id}` returns `report`: per item `status` (imported / skipped (why) / failed (message)), created/merged entity links, media and
relation counts. `apply::undo` also removes media and relations recorded by the hooks and the `import_sources` rows of undone entities. New
`POST /api/doc-import/jobs/{id}/undo` body option `{"file": <item idx>}` undoes only entities whose source is that item (same safety rules). The dialog shows
the report with "Undo this import" and per-file "Undo".

**Tests:** `the_report_lists_skipped_and_failed_files_with_reasons`; `undo_per_file_leaves_the_other_files`; `undo_takes_back_media_links_and_sources`.

**Verify:** `cargo test -p nd-gateway --test archive_import undo` and `cargo test -p nd-gateway --test doc_import undo`.

**Risks/Rollback:** keep the old undo path when the job has no `batch_id`. **Depends on:** IM-14, IM-15, IM-16.

### EX-01 One audience filter for players, shared with the existing player views (M)
Status: DONE a70ccff7

**Problem/evidence:** 1.3 "Player-view code paths". A player export must not be a second hand-written filter; today the rules are inline in
`apis.rs:720-748`, `apis.rs:2625-2668`, `pages.rs:720-780`, `entity_media.rs:112-171`.

**Change:**
* New `rust/nd-gateway/src/audience.rs`: `pub enum Viewer { Gm, Table, Player(i64) }` (`Table` = any player without personal grants: `[for=]` blocks
  removed, `entity_player_access` ignored). Functions moved (not copied) from the places above:
  `can_see_entity(db, w, e, viewer) -> bool` (membership is checked only for `Player`; section level via `nd_perm::sections::section_level(false, Some("player"), …)`),
  `text_for(text, viewer) -> Option<String>` (wraps `strip_gm_only` with `None` for `Table`; `None` result = leave out), `notes_for(db, eid, viewer)`,
  `pictures_for(entity, body, notes, viewer)` (calls `entity_media::page_pictures` with `gm = viewer == Gm`), `clips_for(db, eid, wid, viewer)`
  (`entity_media::attached`), `fields_for(custom_fields, viewer)` (string values through `text_for`).
* Rewire `apis.rs` `entity_gate`/preview/`entity_markdown` and `kind_download_zip` to call `audience` (behaviour identical: existing tests must pass).
* Check the custom-field question of 1.3: write a test `a_player_never_sees_gmonly_text_in_a_custom_field_on_the_entity_page`; if it fails, fix the page by
  using `audience::fields_for` and say so in the commit message; if it passes, keep the test.

**Tests:** `rust/nd-gateway/tests/archive_export.rs` (new): `audience_hides_hidden_entities_hidden_pictures_and_gmonly_blocks` (unit-level through a world with
one visible entity containing `[gmonly]secret[/gmonly]` and `[for=999]x[/for]`, one hidden entity, one hidden picture, one hidden note, one hidden clip);
plus the existing test files that cover entity download and preview (grep `download.md` and `/preview` in `rust/nd-gateway/tests/*.rs`; run those).

**Verify:** `cargo test -p nd-gateway --test archive_export audience` and the grepped existing test files.

**Risks/Rollback:** refactor of security-relevant code — move code verbatim, run every grepped test; revert on any difference. **Depends on:** none.

### EX-02 Export engine: selection, streamed zip, manifest, deterministic order, log (M)
Status: DONE 6ba7ee88

**Problem/evidence:** exports exist per format but none is selection-based, audience-aware and re-importable (1.3); `admin_backup` already streams with
`ChanWriter` + `zip9::ZipWriter::new_stream` (`export.rs:357-391`).

**Change:**
* `rust/nd-gateway/src/archive_export/mod.rs` (routes of 2.5, GM only), `select.rs`: `Selection { ids, kind, folder (prefix match), tag, campaign_id, world }`
  → entity ids ordered by `(kind, folder, name, id)` (deterministic); campaign = `session_room_items` with `kind='entity'` of that `game_session_id` in the
  world (excluding the Campaign Summary entity unless `include.summary`); audience filter `audience::can_see_entity`.
* `zipout.rs`: move `ChanWriter` from `export.rs` to a shared `pub(crate)` place (no behaviour change for the backup) and build the export zip with
  `zip9` streamed, fixed timestamps = the export's start time (so two exports of unchanged data differ only in `manifest.json` `created_at`), stored for
  already-compressed media (reuse `stored_kind`, `export.rs:381`).
* `manifest.json`: `{"app":"nd-world","format":"nd-export","format_version":1,"export_id":"<uuid-like 32 hex>","world":{"name","slug"},"created_at",
  "audience":"gm"|"players","layout":…,"selection":…,"counts":{entities, pictures, clips, relations, left_out},"left_out":[{"id","reason"}]}`.
* Filenames: `<world slug>-<layout>-<YYYYMMDD-HHMM>.zip`; entries `kind/folder/Name (id).md` with `/ \ : * ? " < > |` and control chars replaced by `_`,
  Cyrillic kept as UTF-8 (zip9 sets the UTF-8 flag), components ≤ 120 chars, collisions get ` (2)`.
* `POST /api/archive-export` → `archive_exports` row (`prepared`), `eprintln!` log line (2.4); `GET …/{id}/download` streams once (row → `streamed`; a second
  GET → 410). Estimate: counts + a size estimate (sum of text lengths + media file sizes).
* The GM-copy warning is returned in the estimate (`warning: "This copy contains GM-only text…"`) for the UI (D-01).

**Tests (`tests/archive_export.rs`):** `players_get_403`; `the_selection_by_kind_folder_tag_campaign_is_exact`; `the_zip_has_a_manifest_and_a_stable_order`
(two exports → same entry list and same bytes for every entry except `manifest.json`); `a_download_link_works_once`; `the_export_is_logged_in_archive_exports`.

**Verify:** `cargo test -p nd-gateway --test archive_export engine`; `cargo test -p nd-gateway --test` <the backup test file — grep `backup.zip` in tests>.

**Risks/Rollback:** moving `ChanWriter` — keep a re-export; revert. **Depends on:** EX-01.

### EX-03 Vault layout (Obsidian-style) (M)
Status: DONE 197f4520

**Change:** `archive_export/vault.rs`: one `.md` per entity at `<Kind label>/<folder>/<Name>.md` (names unique per vault: on collision `<Name> (<kind>)`,
then `(id)`); YAML frontmatter written by hand with proper quoting (`nd_id: <export_id>:<id>`, `nd_world`, `kind`, `subtype`, `aliases: [...]`, `tags: [...]`,
`visible_to_players` (GM copy only), `created`, `updated`, `folder`, custom fields under `fields:` as `key: "value"` strings); body = `audience::text_for`
body; summary as the first paragraph `> summary`; notes under `## Notes` (filtered); relations as `## Relations` list `- relation: [[Target]]` (only targets in
the export); pictures and clips in `attachments/<id>-<n>.<ext>` with `![[attachments/…]]` embeds (only `audience::pictures_for`/`clips_for`);
`README.md` (what this is, audience, how to re-import: "Import from an archive" in nd-world). Frontmatter keys are exactly those IM-11 reads (round trip).

**Tests:** `the_vault_has_frontmatter_links_and_attachments` (open with `zip::ZipArchive`, parse with `knowledge::parse_frontmatter`);
`the_vault_round_trips_through_the_archive_importer` (export world A as vault → import into an empty world B via IM-11 → same names, kinds, tags, aliases,
bodies (normalised whitespace), relations, picture count).

**Verify:** `cargo test -p nd-gateway --test archive_export vault`.

**Risks/Rollback:** YAML quoting bugs → the round-trip test catches them. **Depends on:** EX-02, IM-11, IM-15.

### EX-04 JSON bundle layout (lossless) and the round-trip test (M)
Status: DONE 6a68a643

**Change:** `archive_export/bundle.rs`: `manifest.json`, `entities/<id>.json` (every column of `export_dict` (`export.rs:32`) without the data URI, plus
`template_slug`, `notes` (filtered), `pictures` (uid, caption, visible, `file`), `clips` (name, description, visible, `file`, transcript only in the GM copy
when `include.transcripts`), `relations` (to ids inside the export)), `templates/<slug>.json` for templates used, `attachments/…`. Revisions are not included
(OD-10). IM-13 reads it.

**Tests:** `the_bundle_round_trips_into_an_empty_world` (export world A (GM copy) → import into empty world B → for every entity: name, kind, subtype, folder,
tags, aliases, summary, body, custom fields, visibility (when OD-13 allows; else GM-only and assert that), notes, picture count, clip count, relations equal);
`a_second_import_of_the_same_bundle_changes_nothing` (IM-16).

**Verify:** `cargo test -p nd-gateway --test archive_export bundle`.

**Risks/Rollback:** none beyond the module. **Depends on:** EX-02, IM-13, IM-16.

### EX-05 CSV / TSV per kind (S)
Status: DONE 9d5aacf2

**Change:** `archive_export/tables.rs`: `<kind>.csv` (UTF-8 with BOM so Excel opens Cyrillic) per kind in the selection: columns `id, name, kind, subtype,
folder, tags, aliases, summary, body, visible_to_players (GM copy only)` then one column per template field of that kind (`entity_templates.fields_json`
labels, in template order), values through `audience::fields_for`; written with `world_workbench::docs::to_csv`. Optional TSV via `include.tsv`. The
header names are exactly those IM-12 reads (round trip). Document the column set in the README of the zip.

**Tests:** `a_bestiary_exports_with_stat_columns_and_reimports` (EX-05 → IM-12 round trip for one kind with a template).

**Verify:** `cargo test -p nd-gateway --test archive_export tables`.

**Depends on:** EX-02, IM-12.

### EX-06 Export card on the Export page and "Export selected" (M)
Status: DONE 02cb9ec8

**Change:** `assets/templates/export_hub.html`: a new first card "🗃 Export entities as an archive" (style of `.export-option`, `export_hub.html:281`)
with: what (whole world / kind / folder / tag / Campaign Room campaign / picked ids from the URL `?ids=`), layout (Vault / nd-world bundle / Tables), audience
radio **GM copy (default, D-01)** / Player copy, includes (pictures, clips, notes, Campaign Summary, transcripts — unticked by default except pictures and
notes), an estimate line, and a red-bordered warning shown whenever GM copy is selected ("This copy contains GM-only text and hidden entities. Do not share it
with players — choose Player copy for that."), and a "Download" button. `static/js/archive-export.js` + `archive-export-core.js` (pure:
`selectionPayload(form)`, `warningFor(audience)`). Entities list pages: an "Export selected…" action next to the existing download-selected link that opens
`/export?ids=…`. Also fix the World Book text (`export_hub.html:93-99`) to say it contains GM-only text (it does — 1.3).

**Tests:** `rust/nd-gateway/tests/archive_export_core.js`: `selectionPayload maps the form`, `GM copy always carries the warning`; Rust: `the_export_page_renders_the_card_for_the_gm`.

**Verify:** `node --test rust/nd-gateway/tests/*.js`; `cargo test -p nd-gateway --test archive_export page`.

**Depends on:** EX-02 (EX-03..05 for the layouts to be selectable; hide unfinished ones).

### EX-09 Round trip in the inventory: restore or merge from an nd-world export (S)
Status: DONE 12338a11

**Change:** when the batch manifest says `nd-export`, the dialog shows a banner "nd-world export from <world> (<date>, <audience>)" and preselects every
entity file as `structured`, attachments as `picture`/`clip`, and the re-import defaults of IM-16 (new / changed / unchanged counts). A "Merge mode" select:
*update changed, add new* (default) / *add new only*. No silent overwrite: changed rows still go through the review (OD-05).

**Tests:** `an_nd_export_is_recognised_and_preselected`; `re_importing_an_unchanged_export_shows_all_unchanged`.

**Verify:** `cargo test -p nd-gateway --test archive_import roundtrip`; Node tests if `archive-import-core.js` changed.

**Depends on:** IM-16, EX-04.

### Phase 3 — AI importer improvements, the campaign book, export jobs

### IM-18 Split by headings without the model; AI only fills gaps (M)
Status: DONE 5fb61068

**Problem/evidence:** split "One entity per heading" still asks the model (`DOCUMENT_IMPORT.md` "How to split"); `md_catalogue::parse` (`md_catalogue.rs:73`)
already splits catalogues without AI.

**Change:** a new split option `heading_noai` ("One entity per heading, no AI") in `job::Opts.split` / the dialog: each heading at the chosen level (auto = the
most frequent level with ≥ 3 headings that each have text) becomes a structured proposal (name = heading text without an `ID.` prefix, body = its text,
kind = the default kind, source = page/section, quote = the first sentence). Optional tick "Let the AI write summaries and pick kinds": then only the
names + first 600 characters of each entry go to the model in one compact request per ~40 entries (a new prompt in `prompt.rs`, answer `{name, kind,
summary}` per entry; anything else ignored). Falls back to plain structured proposals if the model fails.

**Tests:** `heading_split_without_ai_makes_one_entry_per_heading` (no Studio calls); `ai_fill_only_sets_kind_and_summary` (mock answers a kind and summary;
bodies unchanged).

**Verify:** `cargo test -p nd-gateway --test doc_import heading`.

**Depends on:** IM-10.

### IM-19 Better duplicate detection across files and against the world (M)
Status: DONE 7c987a40

**Problem/evidence:** `dupes::find_existing` (`dupes.rs:207`) compares name/alias/normalised/similar per proposal; across files only by name/alias
(`dupes.rs:104`); transliteration variants (й → y/i/j, х → kh/h/x, ё → e/yo, ц → ts/c/tz) are not equalised; the similarity threshold is fixed (0.85).

**Change:** `dupes.rs`: `pub fn variant_keys(norm: &str) -> Vec<String>` (collapse kh→h, ts→c, yo→e, iy/yi/y→i, double letters → one, w→v) used as an extra
`translit` match level between `normalised` and `similar`; an alias index built once per review (`HashMap<key, Vec<entity id>>`) instead of a scan
(5,000-entity worlds); merging across files of a batch uses the same levels (only exact/alias/normalised/translit merge automatically, `similar` is a hint);
`Hit` gets `score: f64`; the review shows "similar (0.87)". Threshold for hints configurable in the dialog: 0.80 / 0.85 (default) / 0.90.

**Tests (unit):** `khalid_and_halid_match_as_translit`; `tsar_and_czar_match`; `alias_index_finds_aliases_fast` (5,000 existing names, < 50 ms in release — only
assert correctness in debug); `similar_is_never_merged_automatically`.

**Verify:** `cargo test -p nd-gateway --lib doc_import::dupes`; `cargo test -p nd-gateway --test doc_import dupes`.

**Depends on:** none.

### IM-20 Merge strategies with a field-level diff (M)
Status: DONE ec1a484e

**Problem/evidence:** merge only fills empty fields and appends a section (`DOCUMENT_IMPORT.md` "Apply and undo").

**Change:** per review row with `action=merge`, a `strategy`: `fill` (default, today's behaviour), `append` (today's section append, explicit), `replace`
(replace summary/body/subtype/folder/fields with the proposal's; tags/aliases united) — `replace` requires `confirm_replace: true` in the apply body and a
second click in the UI. `GET /api/doc-import/jobs/{id}/diff?row=<id>` returns a field-level diff of the target entity vs what each strategy would produce
(reuse `entity_history::diff_lines` / `compact_diff`, `entity_history.rs:278`, `:326`). History revision as today, so undo works.

**Tests:** `replace_needs_confirmation`; `replace_overwrites_and_undo_restores`; `the_diff_shows_changed_fields_only`.

**Verify:** `cargo test -p nd-gateway --test doc_import merge`.

**Depends on:** none.

### IM-21 Outline context per part and the quote guard (S-M)
Status: DONE 0ddf1425

**Problem/evidence:** each part knows its label and the end of the previous part (`DOCUMENT_IMPORT.md` "Chunking"), but not the document's outline;
quotes not found are dropped with a warning (`DOCUMENT_IMPORT.md` "Never invent"), yet a proposal without any quote stays ticked.

**Change:** `chunk.rs`/`prompt.rs`: add the document outline (heading paths, ≤ 60 lines, ≤ 400 tokens; subtract from the part budget in `part_tokens`) as
*context only* before the part text. Proposals with no verified quote get the warning "No quote from the document: check it" and are **unticked by default**
in the review; a body whose words are mostly not in the part (existing check) is also unticked by default.

**Tests:** `the_outline_is_sent_once_per_part_and_marked_context`; `an_entry_without_a_quote_is_unticked`.

**Verify:** `cargo test -p nd-gateway --test doc_import quote`; `cargo test -p nd-gateway --lib doc_import::chunk`.

**Risks:** the mock-recognition text in `tests/doc_import.rs` keys on prompt phrases — update the mock in the same commit. **Depends on:** none.

### IM-22 Review list at 200+ rows (M)
Status: DONE 3b29c97c

**Problem/evidence:** archives produce hundreds of proposals; `doc-import.js` renders every row.

**Change:** `doc-import.js` / `doc-import-core.js`: group by file (default for batches) or by kind, collapsible groups with counts; render rows in pages of
100 per group ("Show 100 more"); bulk actions on ticked rows: set kind, set folder, add tag, set action (create/merge/skip); search across name/summary/path;
keyboard: `j`/`k` move, `space` tick, `e` expand, `/` focus search (only when focus is not in an input); "show only rows with warnings / duplicates /
changed". Pure helpers: `groupRows(rows, by)`, `applyBulk(rows, ids, change)`, `filterRows(rows, q, flags)`.

**Tests:** `rust/nd-gateway/tests/doc_import_core.js`: `groupRows by file and kind`, `applyBulk changes only ticked rows`, `filterRows matches Cyrillic case-insensitively`.

**Verify:** `node --test rust/nd-gateway/tests/*.js`.

**Depends on:** IM-10.

### IM-23 Per-part timing for honest GPU-time estimates (S)
Status: DONE

**Change:** `doc_import_parts.started_at/finished_at` (2.4) set by the worker; `doc_import::job::seconds_per_part(db, model)` = median of the last 50 done
AI parts of the same model (from `options_json.think` + backend model name if stored; else all), clamped 5..1800, else 120. Used by IM-07's estimate and
shown in the doc-import dialog before Start ("about 12 parts, ~25 min, rough").

**Tests:** `timing_is_recorded_and_the_median_is_used`; `no_history_falls_back_to_120_seconds`.

**Verify:** `cargo test -p nd-gateway --test doc_import timing`.

**Depends on:** none (IM-07 uses it when present).

### EX-07 Campaign book: one PDF or DOCX of a selection (L)
Status: DONE 08bc7923

**Problem/evidence:** `pdfdoc::render(title, &docs::parse(md))` (`pdfdoc.rs:253`, DejaVu: Latin/Cyrillic/Greek, no images) and `docs::to_docx(title, md)`
(`docs.rs:272`) already turn Markdown into PDF/DOCX for the Workbench.

**Change:** `archive_export/book.rs`: build one Markdown document from the selection with the audience filter: title page (world name, audience, date),
a table of contents (a list of `kind → entity names`; PDF page numbers are not available — say "contents" without numbers unless `pdfdoc` can report the
page of a heading; check `render` and add a two-pass page map only if it is a small change), then per kind a `#` heading and per entity `##` name, summary
in italics, body, notes (filtered), relations as text. Layout option `book_pdf` / `book_docx` in EX-02 (a single file download, not a zip, or inside the zip
when other layouts are chosen too). Large books (> 2,000 entities or > 20 MB text) → refuse with "choose fewer entities" until EX-08 is DONE, then run as a
job.

**Tests:** `a_cyrillic_book_pdf_opens_and_contains_the_names` (read back with `lopdf` text extraction as `doc_import::text` does); `a_player_book_has_no_gm_text`
(search the extracted text for the secret); `a_docx_book_has_headings` (unzip `word/document.xml`, find `Heading1`).

**Verify:** `cargo test -p nd-gateway --test archive_export book`.

**Risks:** PDF memory for big books (the writer builds in memory) — the limits above. **Depends on:** EX-02.

### EX-08 Large exports as a detached job, retention and download link (M)
Status: DONE 752c0932

**Change:** exports over 200 MB estimated or over 2,000 entities run as a job (thread like `job::spawn`) writing `export_tmp/<id>.zip` (disk guard: refuse
if free < estimate × 1.2 + reserve; re-check every 64 MiB); progress in `archive_exports` (`counts_json.done/total`), cancel flag, start-up sweep marks
`running` → `error` "interrupted by a restart" and deletes the partial file; finished files kept **24 h** (`expires_at`, OD-06) then deleted by the purge
(on start-up and on every export request); `GET …/{id}/download` serves the file with `content-disposition` while not expired (410 after). The Export card
lists the GM's recent exports with status and download links.

**Tests:** `a_big_export_runs_as_a_job_and_is_downloadable` (threshold lowered via `Limits` in the test); `cancel_deletes_the_partial_file`;
`an_expired_export_is_gone_and_410`; `the_restart_sweep_cleans_up`.

**Verify:** `cargo test -p nd-gateway --test archive_export job`.

**Depends on:** EX-02.

### Phase 4 — presets, embedded pictures, browser tests, docs

### IM-24 Folder mapping profile per world and import presets (S-M)
Status: DONE 1b71e5be

**Change:** `archive_import_profiles (world_id, name, mapping_json, updated_at)`: the folder → kind/folder/tags mapping the GM confirmed in the last batch
is saved as the world's profile and pre-applied next time (shown and editable in the dialog: "Folder `Персонажи` → Characters, tag `npc`"). Presets in the
dialog (they set choices and options only): **Obsidian vault** (structured md, pictures attach, links on, `.obsidian` ignored), **Session notes** (prose → AI,
split by headings, default kind note, tag `session`), **Bestiary table** (CSV/TSV → creature, fields), **nd-world export** (EX-09 defaults).

**Tests:** `the_mapping_is_remembered_per_world`; `presets_set_the_expected_choices` (Node test on a pure `presetChoices(preset, tree)`).

**Verify:** `cargo test -p nd-gateway --test archive_import profile`; Node tests.

**Depends on:** IM-11, IM-12, IM-08.

### IM-25 Pictures embedded in .docx / .odt attached near their heading (S-M)
Status: DONE d850b031

**Problem/evidence:** "no images inside documents" (`DOCUMENT_IMPORT.md` "Honest limits"); docx keeps pictures in `word/media/*` referenced by `r:embed`
in `word/document.xml` (relationship ids in `word/_rels/document.xml.rels`); odt in `Pictures/` referenced by `draw:image xlink:href`.

**Change:** `doc_import/text.rs`: while reading docx/odt, record for each embedded picture the heading path it sits under and its member name
(cap 50 pictures, 20 MiB each, image magic required); store them as extra archive items (batch) or in a new `doc_import_files.pictures_json` with the
bytes kept only until apply (single-document imports). A proposal whose source section equals a picture's heading path gets it in `media` → IM-14 attach
rules (Media pictures, hidden; never the portrait automatically unless OD-04 says so). PDF images: not attempted (honest: lopdf image extraction would
need decoding many filters).

**Tests:** `a_docx_picture_under_a_heading_attaches_to_that_entity` (docx built in the test with `word/media/image1.png` + rels); `pictures_beyond_the_cap_are_counted_not_kept`.

**Verify:** `cargo test -p nd-gateway --test doc_import picture`.

**Depends on:** IM-14.

### IM-26 Browser tests: archive import and export (M)
Status: DONE 111dedc5

**Change:** `rust/nd-gateway/tests/browser/archive_import.test.js` (harness `wb_harness.js`, fake chat model `startChatStudio`, self-skipping like
`doc_import.test.js`): build a zip in Node (reuse `zipStore` from `doc_import.test.js`, move it to a shared `tests/browser/zip.js`) with a vault (3 notes in
folders, a portrait, `.obsidian/`), a CSV and a `.md` for the AI; upload; check the tree, counts, a folder choice; start; review (no-AI rows badged, one AI
row); import; see the portrait on the entity page; undo. `archive_export.test.js`: open `/export`, choose Vault + Player copy, download (Playwright download
event), unzip in Node, assert no `secret` string and a manifest. Phone (390 px) and desktop (1280 px), dark and light, no console errors, no sideways scroll.

**Verify (local only, never in CI):** `cd rust && cargo build --release -p nd-gateway --bins && cd .. && DB_PATH=$(mktemp -d)/nd.db node --test rust/nd-gateway/tests/browser/archive_import.test.js rust/nd-gateway/tests/browser/archive_export.test.js`.
If Playwright/Chromium is missing locally the tests skip; mark the item DONE only if they ran, else SKIPPED "no browser available".

**Depends on:** IM-08, IM-17, EX-06.

### IM-27 Documentation (S)
Status: DONE 26167cb6

**Change:** new `docs/ARCHIVE_IMPORT_EXPORT.md` (formats, limits table of 2.2, classes, choices, structured readers and their column/frontmatter sets,
pictures and links rules, re-import tracking, export layouts, audience rules with D-01, round trip, privacy/retention, API routes, honest limits incl. RAR
status and what CI cannot test); update `docs/DOCUMENT_IMPORT.md` (structured parts, heading split without AI, merge strategies, quote guard, timing),
`docs/API_REFERENCE.md` (routes), `docs/FORK_STATUS.md` (a section "Import and export of archives"), and `docs/IMPORT_JSON_GUIDE.md` (a pointer to the archive
import for vaults and bundles).

**Verify:** none (docs only); check links by `grep -n "ARCHIVE_IMPORT_EXPORT" docs/*.md`.

**Depends on:** all items that are DONE (document what is DONE; list SKIPPED ones as not available).

### 3.6 Test notes that apply to several items

* **Archives in tests are built inside the tests:** zip with the `zip` crate (and hand-written headers for raw non-UTF-8 names), 7z with the
  `sevenz-rust2` writer (dev-dependency), RAR with the `rars` writer (dev-dependency, IM-06 only). No binary fixtures are needed for zip/7z.
* **If a committed fixture is unavoidable** (e.g. a 7z made by 7-Zip with AES headers, or a WinRAR-made RAR): keep it under 4 KB in
  `rust/nd-gateway/tests/fixtures/archives/`, name it after its maker and options (`7zip-23-aes-headers.7z`), add a line to
  `tests/fixtures/archives/README.md` with the exact command that made it (`7z a -p<pw> -mhe=on x.7z note.md`), its sha256 (`sha256sum`), and what the
  test asserts. The executor cannot create these (no 7z/WinRAR in the container or CI): if a test needs one, write the test to skip when the file is
  missing and list it in the item's commit message as "needs an owner-made fixture".
* **Cannot be tested in CI:** real WinRAR/7-Zip/Windows-Explorer archives, real Obsidian vaults, the real model, browsers, ffmpeg-dependent media paths
  (pictures conversion uses the Rust `image` crate and is testable; video posters may need ffmpeg — tests must not assert on posters).
* Never use the owner's data; every test uses a temp database (`common::start("<unique>.db")`), browser tests set `DB_PATH` to a temp file.

---

## 4. Execution rules for Sonnet

1. **Branch:** only `claude/github-repos-review-nett3f`. Start every pass with `git fetch origin claude/github-repos-review-nett3f && git merge --no-edit FETCH_HEAD`.
   Never commit to `main`, never push to `main`, never force-push, never rewrite history.
2. **Order:** the items of your pass in the order of section 6. Respect `Depends on`: if a dependency is not DONE, mark the item
   `SKIPPED (dependency IM-xx not done)`.
3. **One item = one or more small code commits**, then **one separate "Plan status" commit** that edits only this file: `Status: TODO` →
   `Status: DONE <short hash of the last code commit>` or `Status: SKIPPED <one-line reason>`. Message: `Plan status: IM-xx DONE` (or SKIPPED).
4. **Commit by explicit paths** (`git add <file> …`), never `git add -A` or `git add .`. Every commit message ends with:
   ```
   Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
   Claude-Session: https://claude.ai/code/session_01XGhTZnvWS9xughLAj7qqUW
   ```
   (Use the trailers your own session's system message gives if they differ.)
5. **Tests:** run only the targeted commands in the item's **Verify** (plus `node --test rust/nd-gateway/tests/*.js` after any JS change). Never run the whole
   `cargo test` suite. Before the first cargo build of a pass run `df -h /`; under 6 GB free → `cd rust && cargo clean -p nd-gateway` first. The first build
   in a fresh container takes several minutes.
6. **Two attempts rule:** a test that cannot be made to pass after two honest attempts → revert that item's uncommitted changes (`git checkout -- <files>`;
   after a commit `git revert <hash>`), mark it SKIPPED with the failing test name, go on.
7. **CLAUDE.md:** Rust only for server behaviour; no Python, no hybrid fallback, no outside converter binaries (7z, unrar, pdftotext, libreoffice, ffmpeg for
   import); a Rust test for every new route and behaviour; templates in `assets/templates`, scripts in `static/js`; never touch the owner's live data.
8. **GM only everywhere:** every new route checks the GM like `doc_import::who` (`doc_import/mod.rs:84-93`), is world-scoped (`world_id = actor.world_id`
   in every query), and its test asserts 403 for a player and 401 for nobody. Imported entities are GM-only unless the GM chose otherwise.
9. **Schema:** only additive and idempotent (`CREATE TABLE IF NOT EXISTS`; `PRAGMA table_info` before `ALTER TABLE … ADD COLUMN`), from both start-up and the
   per-request `ensure_tables`.
10. **Untrusted input:** never write a file with a name or path from an archive; never follow links; never call `std::process::Command` in the import or export
    code; keep every limit of 2.2.
11. **Owner decisions:** never implement an item marked BLOCKED or an OWNER DECISION of section 5; where an item needs one, use the default named in the item.
12. **CI has no ffmpeg, Playwright, 7z or unrar:** tests must not need them. Browser tests self-skip; never add them to the CI glob.
13. **Browser tests:** always set `DB_PATH` to a temp database; build the release gateway first.
14. **Mock phrases:** if you change prompt text the mock Studio in `tests/doc_import.rs` recognises, update the mock in the same commit.
15. **Honesty:** commit messages and docs say what was not verified (real model, real archives from Windows/WinRAR, phone, browser if skipped).
16. **Push** after each status commit: `git fetch origin claude/github-repos-review-nett3f && git merge --no-edit FETCH_HEAD && git push origin claude/github-repos-review-nett3f`.
17. **End of each pass:** add 3-6 lines to `docs/FORK_STATUS.md` under "Import and export of archives" (create the section in pass 1) listing the items DONE
    and SKIPPED, in its own commit, then a final push.

---

## 5. OWNER DECISIONS (the executor skips these)

### Decided

(OD-01 below is also DECIDED: (a) `rars`.)

| Id | Decision | Safeguards that go with it (implemented in EX-02 / EX-06) |
|---|---|---|
| **D-01** | **The default export audience is "GM copy" (everything the GM can see).** DECIDED by the owner. | a visible warning on every GM-copy download that it contains GM-only text and hidden entities; the Player copy one click away (a radio on the same card); every export logged in `archive_exports` plus a server log line (who, when, audience, layout, counts). |

### Open (planner's recommendation in bold)

| Id | Question | Options | Recommendation |
|---|---|---|---|
| OD-01 | **DECIDED (a) `rars`, enabled in the Docker image** — RAR support | (a) `rars` pure-Rust read-only behind a cargo feature; (b) detect and refuse "repack as zip/7z"; (c) `unrar` (C++ UnRAR via `cc`) | **(a) `rars`**: pure Rust, Apache-2.0, no Dockerfile change, +~2.4 MB unoptimised, tests can build RAR4/RAR5 fixtures. Risk: a 7-month-old crate ("could use more testing at volume"), so keep it behind strict limits and the `rar` feature. If unsure: **(b)** (IM-05 already does it). Not (c): needs a C++ toolchain in the static musl build stage and carries the non-OSI UnRAR licence. IM-06 waits for this. |
| OD-02 | Password-protected archives | refuse / password field | **Refuse in v1.** A later password field is cheap for 7z AES (`aes256` feature) and zip AES (`aes-crypto`), but passwords must never be stored; decide later. |
| OD-03 | Size limits | 2.2 defaults | **512 MiB upload, 2 GiB unpacked, 5,000 files, per-class per-file caps**; raise via `ND_ARCHIVE_MAX_MB` if audio-heavy archives are common. |
| OD-04 | Pictures become portraits automatically? | always / only when empty and exact / never | **Only when the entity has no picture and the match is explicit or by exact name/alias; otherwise a hidden Media picture.** |
| OD-05 | Apply structured imports without review? | auto-apply / review | **Always review** (rows pre-ticked; one click). |
| OD-06 | Retention | | **Upload and extracted files: until apply/discard or 24 h; extracted text as doc-import today (7 days unapplied); finished export files 24 h.** |
| OD-07 | AI character cap per import (1,200,000) for batches | keep / raise | **Keep**; the dialog suggests running the AI part in several batches. Raising it means longer jobs on the 16 GB GPU. |
| OD-08 | Transcribe imported audio/video automatically? | yes / no | **No** (attach hidden; the GM starts transcription from the clip as today). |
| OD-09 | May player copies include pictures and clips? | yes (visible only) / no | **Yes, only pictures/clips marked visible to players and portraits of visible entities.** |
| OD-10 | Revisions / entity history in exports | exclude / GM copy opt-in | **Exclude in v1** (bundle stays lossless for current state; history is in the Full Backup). |
| OD-11 | Writing 7z/RAR exports | | **Zip only.** 7z writing needs a seekable output (not streamable) and RAR writing is out of scope. |
| OD-12 | "Player copy as player X" (their `[for=]` blocks and personal grants) | | **Later**; v1 player copy = what every player may see (`Viewer::Table`). |
| OD-13 | Visibility from imported files (`visible_to_players` in a GM-copy bundle, `visibility: players` in frontmatter) | honour / ignore | **Ignore by default: everything imported is GM-only**; offer a tick "keep the visibility saved in an nd-world export" for bundles only. |

---

## 6. Sequential Sonnet passes

Each pass starts with the fetch/merge of rule 1 and ends with rule 17.

* **Pass 1 — safe intake and inventory (8 items):** IM-01, IM-02, IM-03, IM-05, IM-04, IM-07, IM-09, IM-08.
* **Pass 2 — structured importers, media, links, re-import (8 items, + IM-06 only if OD-01 is DECIDED "rars"):** IM-10, IM-11, IM-12, IM-13, IM-14, IM-15,
  IM-16, IM-17, (IM-06).
* **Pass 3 — export basics and the round trip (8 items):** EX-01, EX-02, EX-03, EX-04, EX-05, EX-06, EX-09, IM-23.
* **Pass 4 — AI importer quality, book, export jobs, polish, docs (11 items):** IM-18, IM-19, IM-20, IM-21, IM-22, EX-07, EX-08, IM-24, IM-25, IM-26, IM-27.

Item count: 36 (27 IM, 9 EX), of which IM-06 is blocked on OD-01.

## Owner request E (model choice, AI as default, bulk method) - DONE

E1 Default Models has an **Import** row (order: dialog choice → Import → Assist → system). E2 both import dialogs have an AI model select, validated on the server, the
used model shown in the review and the batch report. E3 notes with frontmatter default to the AI when it is set up (tables and nd-world exports stay exact, see
docs/DOCUMENT_IMPORT.md). E4 "Set all files to…" with a count of what changed and what could not use the method. Tests: `tests/import_model.rs`, node tests in
`archive_import_core.js` / `doc_import_core.js`, the browser tests (archive, pass 2, document import).
