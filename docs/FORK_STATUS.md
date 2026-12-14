# Rust port: status and backlog

Python test files named below (`tests/test_*.py`) were deleted in `8821548a`; the Rust tests are in `rust/nd-gateway/tests/`.

**2026-11-02: `rust-fork` was promoted to `main`** (the old hybrid-only `main` is kept as the branch `hybrid-python-main`). This file keeps the checklist. Rules: `CLAUDE.md`. Update this file with every batch (move items between sections, add the commit).

**Rust-only production port: complete for the supported application surface.** There is no remaining general route-port batch.
The remaining Python-only edges are explicit exceptions, not blockers to running the Rust-only image: FastAPI's unused
`/docs`, `/redoc` and `/openapi.json`; rare-input refusal wording that is only ported when real-use decline traces justify it;
and direct legacy SwarmUI / ComfyUI generation and image-job execution, which still depend on Python's complete backend-to-file
pipeline. Python also remains temporarily as the parity-test oracle until the separate trim plan's freeze-and-remove stages land.
The latest full gateway census recorded 781 gateway-only routes, 414 mixed routes and 145 Python-only routes; the Python-only
list is dominated by invalid/test-only probes and the explicit exceptions above, rather than a remaining general port backlog.

## Everyday QoL (2026-12-08)
- [x] Browser-local entity draft recovery with a leave-page warning; passwords and one-time codes are never stored, and drafts are never published automatically.
- [x] Search pagination covers entities plus characters, quests, sessions and notes, with player-hidden matches filtered before paging/counting.
- [x] Audio and video libraries have world-scoped bulk album/visibility controls with player permissions enforced in Rust.
- [x] Schedule polls can generate editable weekly or fortnightly candidates while preserving the browser's local wall-clock time through daylight-saving changes.
- [x] Entity bulk deletion names every selected item and offers a selected-item backup download before permanent confirmation.

## World Workbench (Rust-only MVP)
- [x] GM project evidence sources, source pin/include controls and live/project-file/web source resolution.
- [x] Source snapshots with normalized text, content hash and retrieval time; live-source refresh and missing-state detection.
- [x] Structured project instructions (role, goal, scope and write policy) in the AI Chat project editor.
- [x] Staged entity/quest/fact creates and updates, operation-id replay, apply/undo and field-drift conflict checks.
- [x] Playbook jobs, cancellation/restart, image and media artifacts, and verified video-job status polling.
- [ ] Player-facing evidence/rAG integration, full source-ledger citations, scheduled audits and a separate browser-deep Workbench shell remain for later phases.
- [x] Bounded Workbench tool registry metadata, opt-in all-source refresh and player-visible visibility-directive audit findings.
- [x] Approval-gated agent plans, bounded plan execution with no silent writes, and purpose-specific playbook artifacts.
- [x] MCP stage-world-change/stage-media-artifact tools reuse the same project tables and operation-id replay rules.
- [x] Persisted opt-in source-refresh/audit schedules and mobile Workbench schedule controls.
- [x] Plan audit: project evidence, staged writes, playbooks, MCP staging, media artifacts, cross-page entry points and mobile controls implemented.
- [ ] Live schedule startup activation remains permission-gated.
- [x] GM player-evidence preview strips player-hidden lore and directives before citation.
- [x] Approved plan execution gathers evidence and audits in parallel in the browser and saves a cited artifact.
- [x] Video generation remains gated until `UNSLOTH_VIDEO_CONTRACT=verified`; existing Studio image/video job execution is covered separately.
- [x] Dedicated Workbench panel tabs (Sources, Plan & Jobs, Drafts & Changes, Media, Audit) and entry points from party, facts and maps pages.
- [x] Ranked passage retrieval for chat (`/evidence`), the bounded tool-loop agent (`/agent`, stages only), the deep continuity audit job (`/audit/deep`: dangling references + quoted model contradictions) and the schedule loop started at boot (`ND_WORKBENCH_SCHEDULES=0` turns it off). Tests: `tests/world_workbench_agent.rs`.
- [x] The Workbench is its own GM-only page, `/workbench` (projects sidebar; tabs Sources, Agent, Plan & Jobs, Drafts & Changes, Media, Audit, Reports, Project). Markup `assets/templates/workbench/_panels.html`, scripts `static/js/workbench.js` + `workbench-panels.js`; the AI chat's project dialog now only holds notes/instructions and links to it.
- [x] The Workbench reads entity media (`docs/WORKBENCH_MEDIA.md`, `world_workbench/media.rs`): portraits, kept pictures, pictures in the text and notes get a vision description, audio is transcribed, a video uses its transcript or its poster; the text is cached per file in `ai_media_reads` (size + mtime), added to the ranked entity corpus under a Media heading and to `get_entity`, never to the player preview. `POST /api/ai/projects/{id}/media/read` (background job `media_read`), `GET .../media/coverage`, a "Read entity media" control on the Sources tab. Tests: `world_workbench_media`, `workbench_media.js`. Not verified against a real vision model.

- [x] Workbench answers render Markdown tables (scrollable, with copy as Markdown/TSV, CSV, "Chart this" and expand), nested/task lists, rules and links through the pure `static/js/workbench-markdown.js`; ```chart blocks and table charts draw dependency-free SVG (`workbench-chart.js`, bar/line/area/pie/donut/scatter) with SVG/PNG/copy/expand/"Save to files"; `create_file` format `svg` draws the same spec in Rust (`world_workbench/chart.rs`) or keeps a sanitised SVG. See `docs/WORKBENCH_TOOLS.md`. Not verified with a real model; the AI Chat page (`ai-chat-core.js mdToHtml`) still has no tables.

## nd-cartographer integration (map maker + one-click play)
- [x] Map Maker semantic/workflow continuation (November 2026): Build → Prepare → Run stage transitions keep the studio mounted and remain usable;
      single/multi-floor rich markers use one decoder; GM binding inspector lists/saves/deletes entity placements; typed world-scoped bindings,
      publication manifests, scene instances, discoveries, regions, interactables and encounter instances have migrations and Rust routes.
      Publication manifests reject cross-world entities and unsupported runtime-object kinds. Update-run marks carry revision, patch hash and
      operation ID; stale/changed approvals are rejected. Nested scene instances carry parent project/floor and anchor object identity.
      Verified: full `nd-gateway` Rust suite (80 unit tests pass, 1 ignored), `cartographer_playable.rs`, 20 Node workspace tests, the Rust-only
      Docker image, a live login/health Map Maker browser smoke and Build → Prepare → Run → Build transition.
- [x] Embedded map maker (`crate::cartographer` + the compiled-in `ndcart-server` crate, tag `v0.4.0`): the studio is built into the
      gateway and mounted under `/cartographer/studio/*` on its own origin, gated by the GM session (`tower::oneshot` into the studio router).
      `/cartographer` is the embed page; always on for the GM — no separate binary, download, child process, proxy, install or uninstall
      (this replaced the managed-child design, which 404'd in Docker because the child's loopback port was unreachable from the browser).
      The AI helpers reuse the caller's GM session (no password stored). Maps live in `{accel_root}/cartographer/data`.
      Nav entry always on for the GM; `cartographer` perm section. Rust-only (no Python counterpart).
- [x] Ported `POST /api/combat/templates` (app/routers/combat.py::api_combat_template_create) — creature lines → a reusable encounter template.
- [x] One-click play: `POST /api/maps/schematic/{slug}/play-manifest` (per-room NPCs + loot from the studio) and
      `POST /api/maps/schematic/{slug}/play` (build a combat from the party + the rooms' NPCs, link it to the schematic, place PC/NPC/item tokens).
      "▶ Play" button on the schematic editor. Tests: `tests/test_gateway_cartographer.py` (Rust-only).
- [x] Bidirectional map/AI context: Cartographer Ask can retrieve nd-world lore through `/api/ai/world-context-smart`, and GM AI Chat
      now adds persisted Cartographer project/floor/label/marker text to the same RAG context. The read is read-only, bounded, GM-only,
      and works in both Python and the Rust-only gateway; `tests/test_gateway_cartographer.py` covers the gateway surface.
- [x] Schematic live Play/Edit switch: the GM map editor has an in-place `Play` overlay that saves first and embeds the existing
      player live view, with a one-click `Edit map` return to the editor. It reuses token movement, combat state, fog, SSE/live polling,
      and the second-screen/table view instead of maintaining a second virtual-table engine.
- [x] Rust-only linked scene runtime MVP: `PATCH /api/maps/schematic/{slug}/tokens/{token_id}` supports scene/combat revisions,
      existing-token combatant matching, bidirectional HP/conditions sync, duplicate-link guards, and live `scene`/`combat` signals.
      Existing `/move-token` compatibility, `/elements`, combat tracker saves and pull/push routes feed the same Rust implementation.
      Stale combat tracker saves now return Python's 409 shape with the current full combat state in Rust-only mode.
      Rust-only coverage: `tests/test_gateway_cartographer.py::test_linked_scene_runtime_saves_and_switches_without_python`.
- [x] Simplified schematic-map physics (Rust-only): `map_physics.rs` normalizes a v1 integer room state
      (`water/fire/gas/heat/pressure`), derives passable room graph edges from room and wall state, and bounds manual
      ticks to 1–16 simultaneous steps.  GM/Assistant set/tick/reset routes and stale-revision 409 responses live under
      `/maps/schematic/{slug}/physics`; door and break actions tick enabled maps and bump the scene.  Player/TV view
      payloads carry strictly filtered overlays and the GM/player/TV SVGs share `schematic-physics.js`.
- [ ] Fixed schematic player interactions (Rust-only vertical slice in progress): `interactions.rs` defines the closed
      action/target protocol, replay keys and revision checks; `schematic_interactions` stores an audit trail and
      `/api/maps/schematic/{slug}/interactions` exposes it to GM/Assistant readers. Fixed door, break, element,
      body/self visibility and drop routes reuse `walls_json`/`elements_json`, own PCs and party loot, while strict
      secrecy and stale scene/combat revisions remain server-enforced. Existing move/pick-up/buy and linked token
      patches will keep one scene bump/live signal for one state change and replay exact operation IDs.
- [x] Locations <-> maps: a Location links to drawn maps, battle maps and Map Maker projects/floors (GM, hidden from players until switched on);
      every map page names its Locations. See `docs/LOCATION_MAPS.md`.
- [x] Map events (RPGMaker-style, no scripting): a GM writes a short script on any map element (say / choice / check / set / give / take, pages with
      conditions); players click the gold ! on the live map and a server-run text box plays it. See `docs/MAP_EVENTS.md`.
- [x] Private player/player and player/GM direct interactions (Rust-only implementation complete):
      `direct_interactions.rs` has fixed `whisper`, `trade`, and `secret_roll` kinds, strict payload/revision/operation
      validation, private audience/audit/presence/GM-queue tables, replay-safe HTTP routes and an in-app UI.
      Secret rolls reuse the existing dice grammar without public dice history; trade acceptance transfers party
      equipment/loot in one SQLite transaction. MCP tools and API documentation are being added from the same rules.

## Measured starting point (main at 3f217ee)
- 90% of the app's parameterless GET routes work with no Python (crawl); about 54% of routes are answered only by the gateway, 37% mixed, 9% Python only
  (docs/RUST_PORT_AUDIT.md).
- Found in real use of the Python-free image, all fixed on main: AI Chat history, the AI status dot, the sheet roller, starring a picture, the model list,
  AI rewrite, entity pages with rich-text notes or accented names.
- The entity-page "Not available here" on the owner's real data was a regex backtrack limit on long non-ASCII text in a big world (fixed `62b7dfa`). Found by the local session's crawl of a restored copy; the owner's `world-pf` copy has logged 0 `DECLINE` lines since.

## Batch 0: find what real data breaks (do this first)
- [x] Restore a real backup into a copy; run the entity crawl; fix every DECLINE line (done by the local session: 330 pages compared with Python, seven gaps fixed, `62b7dfa` `b8ead48` `17f03a3`).
- [x] Extend the crawl to every detail page of every list: `scripts/python_free_crawl_all.py` (entities, characters, sessions, combat, quests, parties, maps,
      boards, albums, tables, templates, world pages, kinds). Still to add: calendar, audio / video library pages, search, rules.
- [x] Log every request the Python-free image cannot answer: `DECLINE <method> <path>` (proxy.rs). Per-step reasons exist for the entity page only
      (`dtrace`, pages.rs); add them to the other page builders when a path shows up in the log.
- [x] Missing row: 404 `{"detail": "Not Found"}` (not 501) without Python for entity, handout, character, session, session-log, combat, quest, party,
      map and board pages (proxy.rs `missing_row_404`).

## Entity page Media tab (2026-11-23)
- [x] Pictures, audio and video on an entity page, in the gateway too: the page (pages.rs), the gallery (gallery.rs), `GET /api/entity/<id>/media` and its write routes
      (edits.rs, nd-perm allowlist) work with no Python; a dropped video is Python's (ffmpeg), as for session media. tests/test_gateway_entity_media.py.

## Batch 1: still Python-only calls the pages make
- [x] legacy SwarmUI / ComfyUI image-generation status and discovery reads (`rust/nd-gateway/src/ai.rs::legacy_imagegen_read`):
      reachability, model / LoRA / upscale / refiner / IPAdapter lists, samplers / schedulers, progress, updates and backend resources.
      Stand-in HTTP shapes use the same empty / inactive fallback contracts as Python. Direct generation and image-job execution remain
      Python's until a real generation stand-in covers the complete backend / save / thumbnail chain.
- [x] imagegen tag lists: GET sources/status/search and POST `fetch`, `/activate`, `/delete` (`tags.rs`, Python-free only: Python keeps a parsed-list cache)
- [x] `POST /api/ai/unsloth/update`
- [x] King in Yellow `POST /api/kiy/plays`, `DELETE /api/kiy/plays/{id}`
- [x] King in Yellow `POST /api/kiy/generate` (`ai.rs::kiy_generate`, Python-free only: random and web-fed; tested against the Studio stand-in)
- [x] `POST /api/worlds`
- [x] legacy Ollama: `POST /api/ai/pull` is implemented in Rust-only mode (`knowledge.rs`); `GET /api/ai/test-chat` remains unported because the owner runs Unsloth, not Ollama, and answers the "Not available here" refusal
- [x] `GET /characters/templates/{id}/export.json` (the other exports were already ported; the all-pages crawl found no further gaps)

## Batch 2: exports and documents
- [x] Character `.pdf` export: `minipdf.rs` (Helvetica, US Letter, wrapped, multi-page); same content and order as reportlab's, bytes differ. Text outside Latin-1/WinAnsi prints as `?`.
- [x] World Foundry export `GET /export/foundry.json` (`export.rs::foundry_world`): accepted pulldown-cmark's HTML (blank lines between blocks differ from markdown2; the test compares with that whitespace collapsed). Every character uses the N&D layout, as Python's call with no session does.
- [x] Training Bundle `GET /export/training.ndtrain` (`export.rs::training_bundle`, Python `app/training_bundle.py`): one world's text for ND Lore Forge (the LLM-training repository), GM only, Python-free too; parity and Python-free tests in `tests/test_gateway_golden.py`, format in `docs/TRAINING_BUNDLE_FORMAT.md`.
- [x] Teacher examples (Python-free only, no Python counterpart): Export & Backup card + `GET /export/teacher/status`, `POST /export/teacher/{start,stop,clear}` (`rust/nd-gateway/src/teacher/`): the world's own AI model writes training examples for ND Lore Forge, a second pass checks them, and the next Training Bundle carries them as `teacher_examples.jsonl`; Python-free tests with a stand-in model in `tests/test_gateway_ai.py`; `docs/TEACHER_EXAMPLES.md`.
- [x] Export for Unsloth Studio (Python-free only, no Python counterpart): Export & Backup card + `GET /export/unsloth-studio.zip` (`rust/nd-gateway/src/teacher/{builders,split,studio}.rs`, ports of ND Lore Forge's dataset builders): chatml `train.jsonl` / `eval.jsonl` + README for the Train page of Unsloth Studio; Python-free test in `tests/test_gateway_ai.py`; `docs/UNSLOTH_STUDIO_EXPORT.md`.
- [x] Unsloth Desktop batch (Python-free only, `docs/UNSLOTH_DESKTOP.md`): Pause/Resume removed from the Studio card (bug: Studio always refuses them; routes answer 400 locally); API contract doc + fixtures; stand-in rejects unknown job keys; capabilities probe (key / API / version) before a job, version on the card; Settings probe adds `unsloth` (desktop, version, hint) only without Python; job history `GET /export/unsloth-studio/jobs` (suffix `<slug>-<date>`). Tests in `tests/test_gateway_ai.py`: the training-job test, `test_python_free_unsloth_probe_names_desktop_version_and_what_to_do`, `test_python_free_unsloth_studio_job_history_is_labelled_by_world`; parity: the existing probe comparison in `tests/test_gateway_golden.py`. Not built (owner): GGUF export through Unsloth + load for chat. Not verified: needs a real Desktop and a GPU (list in the doc).
- [x] Export for Unsloth Studio, batch 2 (Python-free only): defaults follow Studio's own per-model ones (rank/alpha, packing, vision layers off, early stopping), duplicate and empty rows dropped; **Train in Unsloth Studio now** (`teacher/train.rs`, `POST /export/unsloth-studio/train`, `GET .../job`, `POST .../job/cancel`; pause / resume answer 400 locally, see the Unsloth Desktop batch: Studio's `/v1/files` + `/v1/fine_tuning/jobs`), one job per world (`per_world=1`), the card Studio reports (`vram=studio`). Test: `test_python_free_unsloth_studio_training_job_is_started_followed_and_stopped`. Not done: GGUF export through Studio (needs host paths the API key probably cannot see), Studio token counts.
- [x] Export for Unsloth Studio, batch 3: Qwen3.8 27B in the model table (`teacher/hw.rs`; repos checked on Hugging Face), README: QLoRA is fine for the dense Qwen sizes, **Reasoning share** (`reasoning=<percent>`: a short grounded `<think>` block on that share of the rows; test `test_python_free_unsloth_studio_export_can_add_a_thinking_block_to_a_share_of_the_rows`).
- [ ] FastAPI `/docs`, `/redoc`, `/openapi.json`: leave (not used in production).

## Batch 3: refusals of rare input (about 445 mixed routes)
- [ ] Port a refusal's wording only when `ND_DECLINE_TRACE=1` shows it is hit in real use.

## Batch 4: shrink the hybrid image
- [x] The build-time Python stage of `Dockerfile.gateway` is gone: `nd-assets` (`rust/nd-gateway/src/assets.rs`, a second binary) makes the AVIF maps (4 at a time), thumbnails, tile pyramids, minified CSS and `.gz`/`.br` twins. Differences from the Python stage: JavaScript is compressed but not minified; Rust encoders (equivalent pictures, not identical bytes). Run on a copy of `static/`: 14 maps 40.0 MB to 13.6 MB, CSS 220 KB to 172 KB, 94 files compressed, brace counts equal; 9m41 single-threaded before the 4-way change. **The Docker image itself was not built here (no Docker daemon in this sandbox): the first real check is the `docker-publish` run.**
- [x] Then, only with a month of clean real use: make the Python-free image the default (the owner runs it as `world-pf` on a data copy since 2026-11-02). (done: `8821548a`)

## Found by the all-pages crawl on synthetic data, fixed
- [x] `GET /entity/<id>/download.md` was refused for any entity whose name has an accented letter (Python-free only): now served, with an RFC 5987
      `filename*` (Python writes the name as latin-1 and fails on anything wider).
- [x] `GET /worlds/<id>/home/edit` (the home page editor) was not ported at all: now a page of the gateway, byte-identical to Python.

## Speed plan (2026-11-03; the plan was written from the audit in this chat)
Measured with `scripts/bench_bigworld.py` (700 entities, one request at a time, median ms) and a concurrent load of 8 clients on the static (musl) build, the one the image ships.
| | before | after |
|---|---|---|
| Entity page, 700 entities | 235-252 ms (Python 18) | **6.4 ms** |
| Home / rules / search | 8.3 / 8.3 / 10 ms | 6.3 / 5.7 / 5.5 ms |
| Entity list (445 KB), one at a time | 35 ms | 29 ms |
| 8 concurrent clients, musl, entity page | 118 req/s | **350 req/s** (glibc 398) |
| 8 concurrent clients, musl, entity list | 8 req/s (!) | **95 req/s** (glibc 99) |
| 8 concurrent clients, musl, home | 97 req/s | **377 req/s** (glibc 450) |
- [x] 0 `perf.rs`: request timings (route templates only) for `/api/perf/*` and the `ND_SLOW_MS` log without Python; `scripts/bench_bigworld.py`.
- [x] 1 Entity auto-linker: one Aho-Corasick automaton per distinct list of names (cached), same answer as Python's alternation regex (random-text test against the regex;
      the 700-entity pages are byte-identical to Python's). Names and text with accents or other scripts use the same automaton on a case-folded copy (offset map; tests against the regex, incl. random Unicode). Behind Python (hybrid) a non-ASCII name still declines to Python.
- [x] 2 `writes::open` lends pooled connections (identity-checked against a replaced file, rolled back on return, 16 idle at most) with cached statements. Not done on purpose:
      the live counters stay in SQLite - a poll with a reused connection costs ~0.1 ms, and an in-memory copy would need a commit hook for no visible gain.
- [x] 3 `row_map` reads the column list once per row (was once per column).
- [x] 4 mimalloc as the global allocator. The static musl build used musl's malloc, which serialises on one lock: under load it was 3-12x slower than the same code on glibc.
      Fat LTO + one codegen unit measured only +5% for 2.7x the build time: not adopted.
- [x] 5 Big entity card lists: the first 120 cards, then a "Load more" link (`?limit=N`, `?limit=all`) that nd-load-more.js turns into an in-place append (bulk select and layouts refreshed);
      works without JavaScript as a normal link. Tables keep their own paging. Python and the gateway render it identically (`tests/test_entity_load_more.py`).
- [x] 6 Indexes `entity_links(target_id)` (backlinks) and `entity_player_access(user_id)`; `tests/test_query_plans.py` fails on a full scan of the hot queries.
- [x] 7 AVIF encoder speed 10 on the running server (6 MP photo: 3.9 s against ~12 s at speeds 4-8, 5% bigger); the image build keeps speed 6.
- [x] 8 JavaScript minified in the Rust-only image by esbuild (white space and comments only, in its own build stage): 1.26 MB -> 0.78 MB, `node --check` on every file, the Node-run tests pass
      on the minified copies (two tests that look for source text need the unminified files).
- [ ] 9 Whole-page cache - not needed: pages now take ~6 ms.

## Log
- 2026-11-01  batch 0 part 1: DECLINE log for every refusal, missing rows 404, all-pages crawl script, download.md for accented names, home page
  editor page. Tests: `test_python_free_missing_rows_are_404_and_accented_downloads_work`, `test_home_page_editor_is_pythons`.
- 2026-11-02  batches 1, 2 and 4 done and pushed (`4402925` `44f40f2` `89a55e9` `5256b68`); local session fixed the real-data gaps; `rust-fork` promoted to `main`; the footer, Settings
  and `/health` now show the build and the run mode (hybrid / Rust / Python). Open: batch 3 only as the `DECLINE` log asks; JavaScript is not minified in the Rust-only image.

### Memory under parallel load (measured with `scripts/bench_bigworld.py` data, 16 clients x 40 entity pages, 4 cores)
Heap profile (dhat, `--features dhat-heap`, `ND_DHAT_SECS`): the live heap never passed 26 MB for 320 requests, so the 700 MB seen was memory the allocator kept, not data.
Each blocking thread has its own mimalloc heap that holds the pages it freed, so the memory grew with the number of threads tokio started (up to 512), not with the work.
| change | peak RSS | after 15 s idle |
|---|---|---|
| before | 459 MB (user's run: 774) | 417 MB (631) |
| `MIMALLOC_PURGE_DELAY=0` (now set in both Dockerfiles) | 307 | 115 |
| + page builds and the session check on their own pool (`ND_PAGE_THREADS`, default one per core, at least 4) | 97 | 79 |
| + one auto-link automaton per world (the viewed entity's own names are skipped when linking), not one per entity | 87 | 77 |
The same 640 entity pages also take 2.7 s instead of 3.0-3.5 s. The AI / job / upload threads stay on tokio's own pool, so a long generation cannot hold up a page.

### Session recordings: choose the summary model and settings after transcribing
The Sessions page's recording box (drop / browse / record / from Audio Library) has a checkbox, on by default: the job transcribes right away and stops at status `transcribed`
(`AudioJob.review_before_summary`); the jobs panel then shows a form - model, min / max tokens, strictness (guideline / firm), Thinking, world lore (RAG) and its limits, extra
instructions - and Summarize runs `POST /api/audio-jobs/<id>/resummarize` over the saved transcript. The length settings reach the summary prompt as in Condense and the Session Log recap
(`_length_target_addendum`, `_strictness_base_system`); a transcript split in parts gives each part its share (total / parts); with Thinking off, max tokens is also the hard output cap.
Unticked = the old one-go run. The Background Jobs page lists `transcribed` jobs and its Retry summary row works on them. The gateway had no `/resummarize` route (Python-free: Retry summary
answered 501) - it is served now, with Python's 400s. Python and the gateway are compared in `tests/test_gateway_ai.py::test_summary_settings_after_transcribing_are_pythons`.
Still Python's only: `POST /api/audio-jobs/<id>/resume` (the manual Resume of an interrupted job).

### The players' start page
A plain player's home page (`/`) is `index_player.html`; a GM and a GM-Assistant keep the dashboard (and can look at the player's with `/?as=player`). Numbered steps, each shown only when the
player may open it (the PLAYER column of Settings -> Navigation, `app/player_start.py` / `home.rs`): 1 read the setting introduction (Pages marked "📖 Setting introduction" - new
`PageDoc.is_setting_intro`, set on the Pages upload / edit forms), 2 learn the rules, 3 create your character (Create a character while under the world's limit, Races, Professions, Player
characters; "done" once they own one), 4 fill in your character sheet (new sheet from each sheet template, their own sheets). Then their characters, "At the table" tiles (dice, quests,
session recaps / log, party, combat, maps, calendar, schedule, boards, pages, audio, video, Chronicler, the AI tools the GM switched on, search), the latest sessions and quests, the GM's own
Quick Links ("From your GM"), and the lore kinds with entries. Python and the gateway are compared page by page in `tests/test_player_start.py`.

Both home pages now have a bounded "Continue" block for this browser's most recently visited pages. It is isolated by user and world, and the same
destinations appear at the top of Ctrl/Cmd-K; every destination still goes through its normal Rust route permission check. The shared shell also has a touch
launcher for that palette; creation actions are supplied only to viewers who can edit, while GM-only tools such as the Campaign Room and cockpit remain GM-only.
Entity creation and editing now share a **Save & Return** action that returns to the saved kind's list in the same folder, so a GM can move quickly through a
single collection without a detour through each detail page.
The Campaign Room now resolves its session action explicitly: **Continue** opens the world's current session, while an empty world offers **Start first
session** instead of sending the GM to a list with no next step.
Player Home now asks **What do I do now?** using the character hub's existing live `now` data: active combat turn, new handouts, the next confirmed game,
and unanswered schedule polls are visible before opening a character.
The World Workbench remembers each user's last agent goal per project in this browser, restores it on project switch, and offers an explicit clear action; the
prompt is still sent only when the user runs the agent.
The command palette now uses a shared modal-focus helper: Tab/Shift+Tab stay inside the dialog, Escape dismisses it, and focus returns to the launcher.
Full Backup restore now has a read-only preflight on the Export page: it validates the zip and embedded database and reports entry count, uncompressed size,
world count, and estimated additional disk use before the operator stages anything.
The shared shell now promotes existing tooltip text on icon-only controls into `aria-label`, including controls added later by dynamic pages, without
inventing labels or replacing visible/explicit names.
Streaming AI Chat announces only milestones through a dedicated polite live region (lore lookup, model connection, reply start, completion or failure), not every
token. A source-level sweep now requires static/generated icon buttons and links to carry an accessible label or useful visible text.
Session Log cards include a bounded player-safe published-recap excerpt and paginate at 50 rows. Entity editors can duplicate directly into another folder and
bulk-add/remove tags on selected entries. Entity details also show review-only suggestions for exact visible mentions; each directed connection is created only
when its button is chosen.

Quality-of-life pass (December 2026, `docs/QOL_PLAN.md`): Settings deep links and `?tab=` kept on tab switch, "Find a setting" in the tabbed view (press `/`), a jump-to chip row on System, Studio shortcuts in the Ctrl/Cmd-K palette, next-step hints on Studio errors (`studio-hints.js`), Settings switches for continuing cut-off answers and condensing long prompts (`long_io::saved`), a Connect Studio checklist (`studio-setup.js`), Studio operations on Background Jobs (`studio_export::job_rows`) and followed again after a reload (`studio-ops.js`), Workbench Deep read / Extra passes remembered per project, and Esc / up-arrow / draft memory in both chat composers (`composer-memory.js`). Tests: `rust/nd-gateway/tests/{settings_nav,quick_access,studio_hints,studio_setup,studio_ops,composer_memory,workbench_input_memory}.js`, `rust/nd-render/tests/settings_anchors.rs`, `rust/nd-gateway/tests/{long_io_settings,studio_ops_jobs}.rs`.

### Player groups (several tables in one world) - phase 1: entities
`/groups` (GM only; linked from the world's edit page and the entity form): make groups ("Tuesday table", "The new party") and put each player in one (`WorldMembership.group_id`, new
`player_groups` table). An entity's Visibility has a fourth choice, "Only for these player groups": `Entity.group_ids_json` holds the groups, `visible_to_players` is False and
`entity_player_access` holds the groups' players - so every place that already honours "specific players only" (lists, search, the entity page, links, the AI's lookups, MCP, export)
applies the limit with no change of its own. Moving a player to another group, or deleting a group, re-syncs every group-limited entity (a group's last entity access never falls back to
"everyone": it becomes GM-only). A player with no group sees only what is open to everyone. The bulk-visibility API takes `visibility_mode: "groups"` + `group_ids`.
### Player groups - the table layer (one shared setting, one table per group)
A world is one **shared setting** (lore, rules, races, professions, pages, shared maps ...) plus a **table** per player group: sessions, quests, facts, parties, characters, calendar events,
combats, boards, handouts, schematics, dice rolls (the tables of `app/scope.py::SCOPED`) and map files. Each such row has `group_id`: NULL = shared with every group (everything that existed before
groups), a group id = that group's, 0 = kept hidden from every group. A player sees the shared rows and their own group's (no group: shared only). A GM / GM-Assistant sees everything, or - after
choosing "Playing: <group>" in the top bar (`POST /groups/switch`, the `active_group` cookie) - the shared rows and that group's; new content then joins that group. A player's new content, and
their characters, join their group (a character follows its owner when the GM moves them).
**One place enforces it** - nothing is filtered page by page. Python: `app/scope.py` sets a request-scoped limit in the auth middleware and one `do_orm_execute` hook adds `with_loader_criteria`
for every scoped model, so a feature written next year is separated without knowing about groups. Gateway: `rust/nd-gateway/src/grp.rs::install` (called by `layout::build`) shadows each scoped
table with a per-request TEMP VIEW of the same name, so every unqualified `FROM quests` reads the limited view; writes are written `main.<table>` (a view is not writable - the row was read through
the view first), a new row takes the group from the temp `nd_scope` table, and `Pooled`'s drop clears the views. Map files carry an optional `group_id` key (`scope.map_visible`,
`grp::map_visible`); another group's map is as good as missing. Neither the GM's export/backups/groups/settings pages (`GM_UNSCOPED_PREFIXES`) nor an unscoped (GM, no group chosen) request is limited.
Deleting a group never publishes its table: it goes to hidden (default), shared or another group (`move_to`); `/groups` shows who has what and re-files content in bulk (`/groups/move-content`).
Tests: `tests/test_group_tables.py` crawls the site as each player and the GM looking for the secret rows of another table; `tests/test_player_groups.py`.
**Not separated yet**: session plans, random tables, pages and media files (still shared, as is the Obsidian/wiki content), and map tile images fetched by URL. Per-map group assignment has no screen yet
(a map takes the group of whoever made it; older maps are shared).



### What the Python-free image still cannot do (found by probing every Python route, 2026-11)
`ND_PYTHON_FREE=1` answers a route only Python serves with 501 (a GET) or a generic 400 "could not be completed" (a write). Found by listing every route of the Python app
(`app.main._fastapi_app.routes`), calling each on a Python-free gateway, and asking the gateway's own write dispatcher (`edits::handles`, the probe test was not kept) which write routes it takes. Still missing here:
* **Reads**: `/docs` `/redoc` `/openapi.json`. (`/api/tables.json`, the masked `bg.webp` of a strict-fog map - a 404 on any other map, like Python - and the prop library's upload are served by the gateway now;)
* **AI jobs started from a button**: the character, sheet-template, quest, cockpit-find, auto-tag and map (markers / build) starters are served by `ai_runners.rs`
  (the old "not re-verified" note was stale).
* **Real Ollama / SwarmUI / ComfyUI back ends** (this image ships none of them; with Unsloth as the back end the routes below answer as Python does): pulling, benchmarking and
  unloading on a real Ollama, uploading a GGUF into Ollama, SwarmUI's restart / update / free-memory / generation with a SwarmUI configured, ComfyUI generation,
  and `GET /api/ai/debug`. With one of those configured they are Python's (a generic refusal here).
Ported after this probe: `/docs`, `/redoc`, `/openapi.json` (FastAPI's own output, kept in `rust/nd-render/data/openapi/` by `scripts/gen_rust_data.py` and checked by `tests/test_rust_data.py`); AVIF prop pictures (decoded by ffmpeg, without Python only); on the Unsloth back end `/api/ai/{unload,pull,benchmark}`, the Ollama GGUF upload trio and its status poll; with no SwarmUI configured `/api/ai/imagegen/{restart,update,free-memory}`, the model download / list / delete on the shared models folder; the vault's `/api/knowledge/sync` (chunks embedded through the backend's /v1/embeddings) and `/suggest-relations`, and `/api/ai/test-chat` (Unsloth backend only); the Hugging Face discovery reads (`/api/ai/ollama/hf-{search,files}`, `/api/ai/imagegen/models/hf-files`; an unreachable Hub is an empty list, as in Python); the rules editor's overlay suggestion (`/worlds/<id>/rules/overlay/suggest`); the find-and-replace tool's `/api/bulk-edit/{preview,apply}` (only `/parse`, the AI call, was before); the UVTT import (`/maps/schematic/import-uvtt`); `/api/import/convert-images` (an animated, GIF or AVIF picture is left as it is without Python - next to Python it makes the request Python's); `GET /api/combat/<id>/pc-state`, `/parties/<id>/export.ndc`, `/boards/<slug>/export` (the template's node lookup is built by the handler now), `/pages/sheets/new` (it already was: the probe listed it by mistake); a member's password reset, the 3D dice tray's `/api/dice/record`, `/api/media-rename/select`, restart / remove of a bulk-rename run on the Background Jobs page (and Python's answers for a task the server no longer has), deleting a prompt preset; the schematic editor's `walls.json` / `rooms.json` and the list card's `preview.svg`; gallery delete (single and many), "Back up now", "Play for players" and stop (and hiding / deleting the clip being played now stops it), video conversion settings.

## Map folders

The Maps page browses one folder at a time (`/maps?folder=A/B`): maps keep it in their JSON (`folder`), schematics in `schematics.folder`. `app/map_folders.py` and `rust/nd-gateway/src/map_folders.rs` are the same logic; routes `/maps/{slug}/folder`, `/maps/schematic/{slug}/folder`, `/map-folders/rename` are ported.

## Improvement plan, phase 1

Phase 1 of `docs/IMPROVEMENT_PLAN.md` (P1-01 to P1-13) is done. `rust/nd-gateway/tests/common/mod.rs` is a shared test harness (`start`, `add_user`, `login`, `send`, `mock_studio`, `point_ai_at`); new tests use it, old ones are not migrated. Fixed: the "Hero banner on every page" setting no longer makes every page answer "Not available here" (`hero_everywhere`); the sign-in gate refuses an undecodable path, an unavailable database and a panicked gate instead of letting the request through, and the `X-ND-Background` header no longer skips the gate (`auth_gate`); a stopped chat closes the connection to Studio and a silent Studio times out after `AI_STREAM_IDLE_SECONDS` (`stream_cancel`, `stream_idle`); Workbench agent and deep-audit jobs left `running` by a restart are marked `error` (`workbench_job_sweep`); every response carries nosniff, `same-origin` referrer and `SAMEORIGIN` frame headers (`security_headers`); login lockouts use the last `X-Forwarded-For` entry behind a trusted proxy and the failure table is capped (`auth::lockout_tests`); the Workbench web fetch connects only to the addresses it checked, and NAT64 / 6to4 addresses follow their embedded IPv4 (`world_workbench::web::rebinding_tests`); a startup report of risky settings is logged (`config::startup_warning_tests`); the cross-site `Origin` check logs by default and refuses with `ND_CSRF_ORIGIN_CHECK=enforce` (`origin_tests`, `csrf_enforce`); handouts print opens its window inside the tap (`nd-render` `handouts_print`); five unreferenced functions are gone.

## Improvement plan, phases 2-3

Phases 2 and 3 of `docs/IMPROVEMENT_PLAN.md` (P2-01 to P3-04) are done. Reliability: uploads, snapshots and the Full Backup are refused when free space would drop below `ND_MIN_FREE_MB` (default 512; `disk.rs`, test `disk_guard`); scheduled snapshots wait up to 30 s for the database, are checked with `PRAGMA quick_check`, are logged, and `GET /api/backups` shows `last_run` (also kept in `<ND_BACKUP_DIR>/last-run.json`; test `backups`); a new `ND_BUILD` takes a verified snapshot in `<db dir>/pre-upgrade/` before the schema heal (newest 3 kept) and old `pre-restore-*` copies are pruned to 3 (`upgrade_snapshot`); `/health` checks the database and reports `disk_free_mb`, answering 503 when the database cannot be read, and `nd-gateway --healthcheck` exits 0 on a 200 (`health`; the Dockerfile `HEALTHCHECK` is the owner's call); `schematics.image_url` has an index and `query_plans` guards six hot queries against full scans. AI quality: `retrieval_quality` scores chat lore (15/15 at top 5) and Workbench evidence on 15 questions over 30 invented entities (12/15 before, 15/15 after); Workbench passages are ranked by whole-word tokens with BM25 and the shared stopword list (`world_workbench/rank.rs`), the search reads up to 400,000 characters of each source (sources added by hand are still stored at 12,000), and one `store_source_text` helper refreshes a source and drops chunk rows made from changed text (`world_workbench`).

## Improvement plan, phases 4-5

Phases 4 and 5 of `docs/IMPROVEMENT_PLAN.md` are done except where each item's `Status:` says otherwise. GM features: the Export page has a database snapshots card (`static/js/export-snapshots.js`, Node test `export_snapshots`, `nd-render` test `export_snapshots_template`); GM search also finds facts, maps and random tables (`search_gm_sections`); the session date is a date picker unless the saved date is free text (`session_date_input`); unsaved-work guards in the board, schematic, combat and session pages also save on `pagehide` / `visibilitychange` for phones (`static/js/nd-leave-guard.js`, Node test `leave_guard`); the AI chat composer follows the phone keyboard (`static/js/keyboard-inset.js`, `keyboard_inset`). Safety nets and code health: `page_crawl` fetches every link of the GM's and a player's home page, settings and entity list and fails on a 5xx or a "Not available here" page; `auth_flow` covers lockout, session expiry, logout and safe redirects; 12 older test files use the shared harness; `util.rs` holds one `truthy` and `now_secs`; the library builds with no warnings; `base.html` keeps only its templated inline scripts (`base_inline_scripts`); the docs no longer describe the Python app as current. `edits.rs` is split into 39 files under `src/edits/` (1,014 lines left) and `ai.rs` into five under `src/ai/` (2,277 lines left), moves only; each step ran `page_crawl` plus the tests named in the plan.

## Workbench chat turns run on the server

A Workbench chat turn no longer depends on the open tab (`docs/WORKBENCH_BACKGROUND.md`). `POST /api/ai/projects/{pid}/turns` saves the question into the chat and runs the whole turn on the server (passages, Deep read, thinking passes, the answer through `ai::turn_stream`), writing progress into `ai_chat_turns` and the saved chat; the page follows it with offset-based polling (`GET .../turns/{id}?from=N`, `static/js/workbench-turn.js`), reconnects after a dropped connection or a locked phone, and shows the saved answer when reopened. `POST .../turns/{id}/cancel` stops it (and the call to Studio); one running turn per chat; a restart marks running turns interrupted in the table and in the chat. Tests: `tests/workbench_turns.rs`, `tests/workbench_turn.js`. Not verified against a real Studio or a phone.

## Workbench tools: files, scripts, dice

The Workbench chat and agent can make files and compute (`docs/WORKBENCH_TOOLS.md`): `create_file` (md, txt, csv, json, html, pdf with Cyrillic via an embedded DejaVu subset, docx, xlsx, zip), `run_script` (a sandboxed Rhai engine with operation, depth, size, output and 4 s limits), `roll_dice` (exact odds, seeds), `read_file` and `list_artifacts`. Files are rows in `ai_made_files`, appear in Reports as `file` reports with Download / Preview chips, and are served only to the GM. The agent calls the tools as JSON actions; the chat writes `nd-file` / `nd-script` fenced blocks that the server runs when the answer finishes (no native tool-calling is needed, so Qwen / Inkling through Studio work the same). New crate: `rhai` (the other two used, `pulldown-cmark` and `ttf-parser`, were already in the build). Not done / next: nothing verified against a real model; PDFs have no CJK / RTL / emoji / images; docx and xlsx were opened in LibreOffice, not in Microsoft Office.

### Workbench follow-up: made files as sources, script feedback, backup

Made files can be project sources (`add_to_project` at creation on every path, `+source` in a chat block, the per-project "Add new files to the project's sources" box, the chip toggle and `POST .../files/{id}/source|unsource`; revisions refresh the source, deleting the file removes it, the `world_only` policy refuses it, GM only). A chat answer with `nd-script` blocks gets up to 2 follow-up model requests with the script output (`script_followup`, default on). The Full Backup zip also has `made-files/<project>/<file>` and a manifest (restore ignores it; `world.db` carries the same rows). Docs: `WORKBENCH_TOOLS.md`, `WORKBENCH_BACKGROUND.md`. Not verified against a real Studio, model or phone.

## Model profiles and Workbench sampling

A per-model **profile** registry (`model_profile.rs`, `docs/MODEL_PROFILES.md`, facts re-read from the primary Hugging Face / Unsloth pages on 2026-12-12): Inkling 2 Mini and Qwen3.8 27B. **Sampling order** (strongest first): request / one-off > Workbench project > active profile > the model's own Settings override > global Settings > nothing; a model without a profile, or with its profile switched off, is unchanged. **Reasoning**: effort `none` is never sent by default (an unverified report says Studio then leaks thinking into answers); short and structured steps, JSON-schema calls, recap schema calls and Deep-read extracts use the lowest non-none level the model offers (Inkling: `minimal`), or the template's thinking switch off (Qwen3.8, which raises on `none`/`minimal`/`max`); a per-model "no-thinking for short steps (experimental)" switch, off by default, restores `none`. A reasoning block the server failed to split (`<think>` span, only a closing `</think>`, Inkling's thinking-token span) is stripped from saved answers and logged. Load presets in the chat memory panel: "Inkling 2 Mini - 16 GB" (experts on CPU) and "Qwen3.8 27B - 16 GB" (dense: manual GPU layers, 32k, q8_0 KV, text only), each with a labelled rough estimate. Settings > Studio > "Model profile" shows what is in force, the Settings values the profile overrides, Switch off / Clear this model's own values and the experimental switch. The Workbench has a per-project **Sampling** control and the "Run scripts, then let the model see the output" box (`wb-settings`, `docs/WORKBENCH_BACKGROUND.md`). Tests: lib `model_profile` / `effort_tests`, `tests/model_profile.rs`, `tests/workbench_sampling.rs`, node `workbench_sampling.js` / `model_profile_ui.js`. **Nothing verified against a real Studio or model**; the profile data now rests on primary pages (table in MODEL_PROFILES.md).

## Entity history, Campaign Summary revisions, Campaign Room phone cards

**Entity revision history** (`entity_history.rs`, `docs/ENTITY_HISTORY.md`): new table `entity_revisions` (made at start-up and on first use; a trigger deletes an entity's revisions with it; it travels inside `world.db`, so every backup carries it). The previous state of an entity (name, kind, subtype, folder, tags, aliases, personality, picture, summary, body, visibility, group access, AI priority, custom fields) is saved by one helper, `record_change`, hooked into `orm::update` for table `entities` and called directly by the raw-SQL paths (Workbench apply / undo, bulk find-and-replace, Campaign Summary, image conversion). No-op saves record nothing; manual saves coalesce within 60 s per source; 100 revisions per entity; per-revision text caps (a cut revision cannot be restored). GM-only routes: list, read, diff (server line diff), restore (as a NEW revision, 409 when the page changed under it unless forced) and delete one revision; a 🕘 History button with a count badge on the entity page and the edit form opens a dialog with the list, a coloured diff that works on a phone, and Restore / Delete with a confirmation step. Every write path and whether it records is listed in the doc. **Campaign Summary** now records its old text as a revision (source "Campaign Summary") instead of appending "## Previous summary"; its pin stays at the top of the room (tested). **Campaign Room cards on a phone / touch / narrow window**: the card is one large tap target; ↗ ✏ ✕ moved into a per-card ⋯ menu (44 px items, keyboard reachable); cards are not draggable there; desktop keeps hover buttons and drag-and-drop. Tests: `tests/entity_history.rs`, `tests/campaign_summary.rs`, `tests/entity_history.js`, `tests/session_room.js`. Not verified on a real phone or with a real model; Chromium (touch emulation) screenshots only.

## Campaign Room: bigger windows and the AI Campaign summary

Every entity / page window of the Campaign Room (the draggable compact windows and the viewer beside the board) has two header buttons: **↗ Open in a new browser window** (the thing's own page, `window.open` with `noopener`) and **⤢ Full screen on this page** (a fixed overlay with the title and a Restore button; `Esc` restores; the previous place is put back and the full-screen geometry is never saved as the window's normal one; works on a phone). Pure logic in `static/js/room-window.js` (Node test `tests/room_window.js`).
**✨ Campaign summary** (⋯ More): a server-side job (`campaign_summary.rs`, detached like a Workbench turn) reads everything pinned in the campaign in window-sized chunks, saves each partial in the database, merges in rounds and writes one GM-only `note` entity "Campaign Summary — <campaign>" (tag `campaign-summary`), pinned once in a "Summaries" section and updated on re-run (old text kept under "Previous summary"). Progress, Cancel, Continue (reuses the saved partials after a cancel, error or restart), one job per campaign, restart sweep, GM only; not a Workbench source and not in the player evidence preview. Details and API: `docs/CAMPAIGN_ROOM.md`. Tests: `tests/campaign_summary.rs` (mock Studio), `tests/campaign_summary.js`. Not verified against a real model.

## Campaign Room plan, pass 1 (bugs and guards)

Pass 1 of `docs/CAMPAIGN_ROOM_PLAN.md` (CR-01 to CR-11, docs in CR-30) is done: the room survives a deleted or foreign campaign id (campaign remembered per world, fallback to the first campaign, Alt+P retry);
editing a pin keeps its place; reorder, bulk add/remove and duplicate are one transaction and a stale arrangement answers 409 with the current room; one summary job per campaign is guaranteed and a cancel during
saving saves nothing; deleting a campaign stops its summary and removes its rows; a re-run keeps the GM's tags; the Campaign Summary is hidden from Workbench search and the agent corpus; a regression test shows a player
reaches none of the summary/room surfaces; map and Map Maker lookups are read once per request; the room script uses its storage wrapper and remembers folded sections per campaign; the Markdown export escapes titles.
Tests: targeted Rust (`--test session_room`, `--test campaign_summary`, `--lib session_room::` / `campaign_summary::` / `world_workbench::agent::`, the four `world_workbench*` / `workbench_job_sweep` tests) and `node --test rust/nd-gateway/tests/*.js`, all passing.
Not verified: nothing was run against a real Unsloth Studio, a real model, a browser or a phone; the mock Studio stands in for the model and the JS changes are covered only by Node tests of their pure parts.

## Campaign Room plan, pass 2 (Campaign Summary)

Pass 2 of `docs/CAMPAIGN_ROOM_PLAN.md` (CR-12 to CR-20, docs in CR-30) is done: the summary reads pins in the page's order and packs them per section so a change in one section leaves earlier chunks unchanged (CR-12);
chunks are capped at 16,384 tokens and notes are sized to their chunk (CR-14); saved notes are kept after a run and keyed by text, model, prompt version and choices, so a re-run asks the model only for what changed, and
the notes a run did not use are deleted (CR-13); prompts list the names to keep and merges may not drop one (CR-15); names in the final text that the pinned text never mentions are flagged in a "Check these names" line,
on the run and in the box (CR-16); bold names of pinned things become links to their pages (CR-17); `GET /api/campaign-room/<cid>/summary/estimate` shows parts, reuse, a rough time, the biggest pins and what changed since
the last summary, and the dialog shows it (CR-18); a running job reports `eta` (CR-19); `exclude` leaves chosen pins out and a room that needs more than 150 parts is shortened (12,000 / 6,000 / 3,000 characters per
document) instead of losing its tail, refused with a plain 400 only if even that does not fit (CR-20). New run columns (`model`, `reused_merges`, `unsupported`, `unsupported_json`, `pin_ids_json`, `computed_secs`,
`computed_steps`, `exclude_json`) are added idempotently. Two older assertions changed on purpose (a new run reuses saved notes; a finished run keeps its notes). Details and API: `docs/CAMPAIGN_ROOM.md`.
Tests: targeted Rust (`--lib campaign_summary::`, `--test campaign_summary`, 29 integration tests) and `node --test rust/nd-gateway/tests/*.js` (225), all passing.
Not verified: nothing was run against a real Unsloth Studio, a real model (the 16,384-token cap, the note sizes, the prompts and the time estimates are untested guesses), a browser or a phone; the mock Studio stands in for the model and the JS changes are covered only by Node tests of their pure parts.

## Campaign Room plan, pass 3 (Campaign Room and the rest)

Pass 3 of `docs/CAMPAIGN_ROOM_PLAN.md` (CR-23 to CR-29, docs in CR-30) is done: the room has a filter (text, kind chips, a Gone chip with *Remove all gone pins*, `f` / `Esc`; CR-23); a 🔗 *Connected…* panel with relations, parties and quests, one tap to pin
(`GET …/items/<iid>/related`; CR-24); *tonight's session* per campaign (`campaigns.session_id`, `GET …/tonight`, `POST …/log`, one play-log note per session in the section *Tonight*, `session_room_items.log_session_id`; CR-25) and the collapsible 🎲 Tonight strip
(session select, prep checklist through the session page's routes, featured entities, open quests, a one-line play log that keeps unsent text; CR-26); Undo for removals and for every rearrangement, with positions kept
(`POST …/items/restore`; CR-27); Alt+arrows move a focused card, `aria-expanded` / labels on the section buttons (CR-28); the summary can write four kinds of note from the same saved notes (overview, open threads, NPC cheat sheet, secrets; `kind`,
`campaign_summary_links2`; CR-21); a summary that finishes in a background tab is announced in the tab title and, if switched on, by a notification (CR-22); the printed run-sheet has options and can include tonight's session and entity summaries (`?full=1`; CR-29).
Deviations: play-log lines carry the browser's clock (`at`), else the server's UTC; the overview note keeps its single tag while the new kinds also carry `campaign-summary-<kind>`; the summary dialog got an alerts button because `ndNotify` could only be switched on from the player page.
Tests: targeted Rust (`--test session_room`, `--test campaign_summary`, `--lib campaign_summary::`, `--lib session_room::`) and `node --test rust/nd-gateway/tests/*.js`, all passing. The UI items were also looked at with Chromium (390 px and 1280 px, dark and light theme) against the real gateway binary, a temporary database and seeded data: they draw and work, no page errors.
Not verified: nothing was run against a real Unsloth Studio, a real model (the new prompts are untested), a real phone, a real printer or a hidden browser tab with notifications; no screen reader was used; the Tonight strip and the filter were not tried with a big real campaign.

## Microphone plan, pass 1

Pass 1 of `docs/MICROPHONE_PLAN.md` (MIC-01 to MIC-10, docs in MIC-27) is done. Tests for the live recorder that existed before (`live_recording.rs`, `live_health.js`, `live_store.js`; MIC-01). A new `mic.rs`: `POST /api/stt/transcribe` and `/api/stt/transcribe-upload`, and audio attachments now transcribe in the Rust-only image (the upload answers `needs_transcript`, the page follows up; before, a Studio key made it a generic 400; MIC-02). `static/js/nd-mic-core.js`, the pure microphone logic: presets, constraints, device matching by label, level tracker, bandwidth measured from the spectrum, per-platform error advice (MIC-03). Every recorder opens the chosen device with the preset's processing, mono, 32 kbps by default, and Safari recordings are named `.m4a` (MIC-04). A Microphone panel in Settings and behind a gear next to every mic button (MIC-05). A browser test harness under `rust/nd-gateway/tests/browser/` (Chromium with fake microphones, a mock Studio, the real gateway binary on a temp database; not run by CI; MIC-06). Meter v2 with dB, peak hold, clipping, too quiet and a measured quality readout (MIC-07). Reconnect to the same device, a loud fallback and a way back, mutes and digital silence counted as lost time (MIC-08). Pause detection by the audio clock and an honest wake-lock / background-tab status (MIC-09). Raw recordings only for session editors (privacy fix: a view-only assistant used to be able to download them), Range on the download, and a pre-flight check that works (MIC-10). Routes are in `docs/API_REFERENCE.md`; the user guide is `docs/MICROPHONE.md`.
Deviations: the player gate (`nd-perm`) already stopped players at 403, so the real leak was view-only assistants; the two new `/api/stt/*` routes were added to the player allow-list (the handler still checks the world's ask-AI switch); the Node tests for the MIC-04 and MIC-08 pure helpers live in `mic_core.js` from MIC-03; clipping/too-quiet use a new `#live-meter-warning` instead of sharing `#live-mic-warning`; the test audio's clipped part is 3x full scale (1.4x clipped almost nothing).
Tests: targeted Rust (`--test live_recording`, `--test mic_stt`, `--test mic_pages`, `--test page_crawl`, `-p nd-perm`), `node --test rust/nd-gateway/tests/*.js` (260) and the Playwright tests under `tests/browser/` (Chromium with fake microphones: device choice, quality readout, clipping, reconnect, fallback and switch back, digital silence), all passing.
Not verified: nothing was run on a real Bluetooth device, the EMEET M0 Plus, a phone (iOS Safari, Android Chrome) or a real Unsloth Studio; the quality thresholds, the claim that a Bluetooth speakerphone drops to call quality, the iOS and background-tab behaviour and whether Chrome throttles a tab that captures audio are assumptions; the mute-button gap and the 25 s probe timeout have no test. Next: pass 2 (MIC-11 to MIC-19).

## Microphone plan, pass 2

Pass 2 of `docs/MICROPHONE_PLAN.md` (MIC-11 to MIC-19, docs in MIC-27) is done. A pre-session mic test: a 10-second checklist (device, noise floor, clipping, level, quality) and a 5-second A/B of the three presets through speech-to-text, in Settings and behind **🧪 Test mic** on the session page (MIC-11). **Store first, transcribe later**: a new `live_segments.rs` (table `live_segments`, `POST /api/sessions/{id}/live/segments`, `GET …/live/status`, `POST …/live/segments/retry`) stores each segment at once and a single background worker transcribes in order, retries while Studio is down, survives a restart and honours `ND_MIN_FREE_MB` (MIC-12); the live recorder uses it and says "safe on the server, you can close this tab", with a fallback to the old append route for an older server (MIC-13). Cuts wait for a pause (cheap browser voice detector, per-segment speech stats; MIC-14). Silent segments skip the GPU after an ffmpeg check and known silence phrases are removed (MIC-15). `stt.rs` can send `language`, `prompt`, timed segments and `temperature`; a Studio probe (`/api/stt/capabilities/probe`) gates every one of them, and a per-world language / vocabulary settings block (MIC-16, `stt_world_settings`). Campaign vocabulary: a name hint when Studio accepts a prompt, name suggestions stored per segment when it does not (MIC-17). A structured transcript with `[h:mm:ss]` timestamps, "not recorded" lines, quality flags and the older text kept in front (MIC-18, `live_transcript_legacy`). Storage: sizes and free space, delete the raw audio but keep the transcript, re-transcribe with another model (MIC-19). New routes are in `docs/API_REFERENCE.md`; the guide is `docs/MICROPHONE.md`; superseded findings are noted in `docs/LIVE_RECORDING_AUDIT.md`.
Deviations: access answers 401 signed out, 403 for a player of the same world, 404 otherwise (the plan named only 404); the settings/probe/vocabulary/storage routes are GM-only; the GM is the one global role, so a GM can use a session of any world as everywhere else; `stt::transcribe` got a `transcribe_with` sibling for the audio-job path and the old names stay as wrappers; the silence-phrase list needed the credit words "корректор / семкин / егорова" for the plan's own example to count as a hallucination; "w" counts as "v" (and a few other look-alike consonants) for the first-letter rule of name suggestions, because the plan's own example "warga orlof" would not match otherwise; the existing `live_segments` assertions on the transcript text were updated for the new `[h:mm:ss]` format; recaps now read those markers (not stripped).
Tests: targeted Rust (`--test live_segments` 22, `--test live_segments_disk`, `--test live_recording` 10, `--test mic_stt` 11, `--test mic_pages`, `--lib stt::`, `--lib live_segments::`, `--lib mic::`), `node --test rust/nd-gateway/tests/*.js` (268) and the Playwright tests under `tests/browser/` (Chromium, fake microphones, a mock Studio, the real gateway binary on a temporary database: the 11 of pass 1 plus 8 new), all passing.
Not verified: nothing was run on a real Bluetooth device, the EMEET M0 Plus, a phone or a real Unsloth Studio. The probe only shows what Studio **accepts**; whether it **uses** `language` or `prompt` is unknown until real recordings are compared. The Whisper prompt length limit is assumed. The ffmpeg silence check and the voice-detector thresholds were tested with generated audio only. Next: pass 3 (MIC-20 to MIC-26).

## Microphone plan, pass 3

Pass 3 of `docs/MICROPHONE_PLAN.md` (MIC-20 to MIC-26, docs in MIC-27) is done. **Bookmarks and notes while recording** (`live_marks`, `POST …/live/marks`, keys M / N / Alt+M, interleaved into the transcript; MIC-20). **Dictation** into the AI Chat, entity Ask-AI and Workbench composers: hands-free, push-to-talk, Esc and cancel words, never auto-sends (`static/js/nd-dictation.js`; MIC-21). **Segment review**: per-segment audio with Range, speaker / kind tags, text fixes and name-suggestion chips (`GET …/live/segments/{rid}/{idx}/audio`, `POST …/meta`; MIC-22). **The post-session pipeline** (`live_pipeline.rs`, tables `live_pipeline_runs` / `live_pipeline_partials`): wait for transcription, a cleaned copy, the existing durable recap job, an optional Campaign Room note; detached, resumable, cancellable, one run per session, GM only (MIC-23). **AI labels** (in character / table talk / rules) as a guess that the GM's tags always beat, and an off-by-default option to leave table talk out of the recap (MIC-24). **Account defaults** `GET|POST /api/mic/prefs` (MIC-25). **Accessibility, phone layout, translations** (MIC-26). Routes are in `docs/API_REFERENCE.md`; the guide is `docs/MICROPHONE.md`.
Also in this pass: CI has no ffmpeg, which failed `a_silent_segment_is_not_sent_to_studio` in two earlier runs; `stt::max_volume_db` now measures a 16-bit PCM WAV itself when ffmpeg is missing (`wav_max_db`, unit-tested), and the live-recording test binaries pass with ffmpeg hidden from PATH.
Deviations: players get 403 (same active world) rather than the plan's 404 on the new routes, as on every other route of this feature; the Workbench mic button is in `templates/workbench/_panels.html`; the status route now counts waiting segments before reading rows (it removed a flaky "transcribing but nothing waiting" answer); `/api/view-prefs` skips a non-layout section (the new `mic` row) instead of failing; a mic row in `user_view_prefs` counts as "has saved layouts" for the join-time layout preset (only matters for someone who saved mic prefs before joining a world); the gateway's job runner keeps one configuration per process, so only `tests/live_pipeline_recap.rs` (one test) runs a real recap job and the other pipeline tests let a helper finish the job row; the pipeline's recap job uses default AI options (no RAG).
Tests: targeted Rust (`--test live_segments` 27, `--test live_pipeline` 12, `--test live_pipeline_recap`, `--test mic_stt` 12, `--test mic_pages` 3, `--test i18n`, `--test page_crawl`, `-p nd-perm`, `--lib stt`, `--lib live_pipeline`), `node --test rust/nd-gateway/tests/*.js` (280) and the Playwright tests under `tests/browser/` (fake microphones, mock Studio, real gateway binary on a temp database), all passing.
Not verified: nothing was run on a real Bluetooth device, the EMEET M0 Plus, a phone, a screen reader or a real Unsloth Studio; the quality of real AI labels and recaps is unknown; the translations are unreviewed. Open owner decisions are untouched (OD-1 to OD-11: retention, backups, player visibility of transcripts, auto-send, Web Push, default chunk length and preset, the speaker guess, name rewriting).

## AI questions, answer variants and AI-made stats, pass 1

Pass 1 of `docs/AI_STATS_AND_QUESTIONS_PLAN.md` (AQ-01 to AQ-06, AQ-12 to AQ-14, docs in AQ-26) is done. AQ-01 to AQ-05 were already in: `ai_asks` as saved state, the `nd-ask` parser and the turn that ends `waiting` with a continuation on answer. **The question card is now on screen** (77cdcff3, AQ-06): a waiting turn draws its options in the chat, an Other box is always offered, 1-4 pick an option and Ctrl/Cmd+Enter sends, answering reloads the chat from the server and follows the continuation turn, a half-written block shows "The AI is preparing questions…" instead of JSON, and answered / superseded / cancelled cards grey out with a one-line summary. The Effort bar gained **Ask me first** (one message) and the Sampling panel gained **Questions** (never / when needed / also before creating), **Question rounds per task**, **Variants per answer** and **Let the AI offer options as variants**, all saved through `wb-settings`. **The entity editor no longer eats the body** (b05d8020, AQ-12, plan bug B1): `static/js/entity-attrs.js` reads and rewrites only a real `## Attributes` block, so stray bullets are not collected and text above the block survives a second save. **A stat block is visible to the AI** (b252e04e, AQ-13, bug B3): new `entity_fields.rs` renders a field template's values as `Label: value` lines; `get_entity` answers with `template` and `fields_text` (not the raw blob) and the entity corpus appends `Stat block (<name>):`, so the model can copy this world's own scale; the player preview still never reads custom fields. **`ai_stats::format`** (6b544c1e, AQ-14): the target per entity (template → `## Attributes` → `## Stats`), in-place `replace_section` that ignores fenced headings and keeps `###` inside, `section_md` with a `[gmonly]` AI-notes line for invented values, and `merge_fields` that accepts only the template's ids and keeps an old value with a warning when a number or a select does not fit.

Deviations: the questions/variants settings went into the existing Sampling `<details>` in `templates/workbench.html` rather than a new panel in `_panels.html` (one settings store, one Save path, and the sampling script already posts `wb-settings`); the card's option rows reuse `wb-ask-*` classes in `static/css/workbench.css`; `entity_fields::Cache` was added because the corpus walk would otherwise do two queries per entity.
Docs: new `docs/AI_STATS.md` (targets, what the AI is shown, the editor rule, what is not built), `docs/WORKBENCH_BACKGROUND.md` (the waiting turn, answer, skip, continuation, limits), `docs/WORKBENCH_TOOLS.md` (the `nd-ask` block and its cleaning), `docs/API_REFERENCE.md` (`POST /turns`, `GET /turns/{id}`, `/cancel`, `/answer`, `/skip`, and `get_entity`'s new fields).
Tests: targeted Rust (`--lib entity_fields` 6, `--lib ai_stats` 10, `--test world_workbench` 4, `--test workbench_ask` 20, `--test page_crawl`), `node --test rust/nd-gateway/tests/*.js` (303, of which 8 new in `entity_attrs.js`), all passing.
Not verified: nothing here has been tried with a real model — how well Inkling 2 Mini and Qwen3.8 27B follow the `nd-ask` format is unknown (the tests script Studio), and the question card has not been looked at in a browser (the Workbench has no browser harness until AQ-10). Owner decisions OD-1 to OD-13 stay as the planner recommended them; variants generation (AQ-07/AQ-08), the agent asking (AQ-09) and the whole stats run (AQ-15 onward) are not built. Next: pass 2 (AQ-07, AQ-08, AQ-10, AQ-11, AQ-15, AQ-16, AQ-17, AQ-26).

## AI questions, answer variants and AI-made stats, pass 2

Pass 2 of `docs/AI_STATS_AND_QUESTIONS_PLAN.md` (AQ-07, AQ-08, AQ-11, AQ-15, AQ-16, AQ-17, AQ-18, AQ-19, docs in AQ-26) is done; AQ-10 (the Workbench browser harness) is not. **Variants** (23575356, c64f02cc): a turn can write 1-4 complete takes of one question, one request after another — the passages and the thinking passes happen once, each later take is told what the earlier ones were and is sampled looser (+0.15 per slot to 1.3, a seed that walks forward) — and the model can also offer takes inside one answer with `::: variant` sections, which cost no extra request. The page draws them as real tabs with **Use this** (only then its scripts run), **Regenerate this one** (a hidden `regen` turn that replaces one tab and never becomes a message), **Combine** and **More like this**; the composer and the Sampling panel both choose the default. **Waiting questions** (5aa585d6): `GET /api/ai/asks` lists what the world still owes an answer to, shown as a strip and a ⏳ badge per project. **The stats half** (5c2df04b, 51ee3385, 411f811b): `ai_stats::context` gathers one entity (body without its own stats section, GM notes, connections, current numbers, rules sections ranked by BM25, up to three same-kind stat blocks, bundled equipment data, whatever its pictures were said to show) inside a budget of 30/30/20/10/5 % of the window capped at 65,536 tokens; `ai_stats::check` flags an unknown cite, an invented value without a reason, dice the app cannot roll, a number outside what this world uses from three examples up, and a value over a cap read out of the rules text ("Stat Cap: 10", "the armor cap is 4", "maximum health is 30"); `ai_stats::run` asks the model with a JSON schema (D6/D8), repairs a non-JSON answer once, and can stop and ask the GM through the same `ai_asks` table the chat uses. A build is **staged** as a new `entity_stats` change kind in the per-world "AI stats (drafts)" project — applying it writes body + custom fields + template in one statement after a drift check (409 with the current values), records an entity revision labelled **AI stats**, and undoes exactly; the agent's auto-apply never touches one. The entity page gained the GM-only **🎲 AI stats** button and dialog (`static/js/entity-ai-stats.js`, pure helpers in `ai-stats-core.js` with Node tests): options, progress, build tabs, the value table with citation chips and invented badges, the flags, the before/after diff, and Stage → open in Workbench to apply.
Deviations: `ai_stats` routes live in `ai_stats/mod.rs` with the run logic in `run.rs` rather than split as the plan named; no separate thinking pass before a structured call; a run is cancelled between builds rather than mid-model-call (no per-run abort registry); `has_open_block` and `ASK_SCHEMA` are still unused (they arrive with the Workbench agent hooks); the stats dialog's "Regenerate this build" starts a fresh run rather than rewriting one draft row; AQ-10 was skipped because this machine has Chromium cached but no Playwright package.
Docs: `docs/AI_STATS.md` (the run, what it writes, what is still missing), `docs/WORKBENCH_BACKGROUND.md` (the variant flow and its sampling), `docs/WORKBENCH_TOOLS.md` (`::: variant`), `docs/API_REFERENCE.md` (`/turns/{id}/choose`, `/variants/{n}/regenerate`, `/api/ai/asks`, the `ai-stats` routes and the change diff route).
Tests: targeted Rust (`--lib ai_stats` 22, `--test ai_stats` 10, `--test ai_stats_apply` 5, `--test workbench_variants` 8, `--test workbench_ask` 21, `--test world_workbench_media` 8, `--test world_workbench` 4, `--test entity_history` 16, `--test entity_save_flow`, `--test world_workbench_apply` 3, `--test page_crawl`), `node --test rust/nd-gateway/tests/*.js` (313, of which 8 new `ai_stats_core.js` and 2 variant helpers), all passing. One CI mistake worth remembering: the pass-2 push went red because `world_workbench/rank.rs` (its `pub(crate)` widening) was left out of the commit — locally it compiled from the working copy. Fixed in b1bf0094; since then `git status` is checked before every push.
Not verified: nothing has been run against a real model. Whether Inkling 2 Mini and Qwen3.8 27B write the `Label:` line, honour `::: variant`, follow the `nd-ask` block and the stats JSON schema, and whether Unsloth Studio accepts `response_format: json_schema` for these calls, is all unknown until a real session tries it. The dialog has not been looked at in a browser (AQ-10 would cover that). Next: pass 3 (AQ-09, AQ-20 to AQ-26).

