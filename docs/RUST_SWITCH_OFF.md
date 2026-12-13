# Phase 6: switching Python off - the work list

(Handoff summary with what is left: `docs/RUST_PORT_HANDOFF.md`.)

Python can leave the image only when the gateway answers every request itself. To know how far that is, the gateway can log who
answers each request (`ND_FORWARD_LOG=<file>`: one `GW|PY METHOD path` line per request; `scripts/gateway_suite.sh` turns it on per
shard as `tests/_data/shard<N>/forwarded.log`). The whole suite run through the gateway (Python 3.13, every route switch on) gives the
census below. Ids are folded to `{}`.

| Route patterns seen in the suite | Count | Requests still answered by Python |
|---|---|---|
| Answered by the gateway every time | 375 | 0 |
| Gateway for some cases, Python for the rest (edge cases, refusals, coercions) | 435 | 2,695 |
| Python every time | 258 | 561 |

(The logs are one full run of the suite, split into groups on one machine each with its own shard folder - `scripts/run_group.sh`.)

The lists, busiest first, are in `docs/census/python_only.txt` and `docs/census/mixed.txt` (`forwarded / gateway` counts). Regenerate
them after each batch; the phase is done when both are empty and the steps below are done.

## Order of work

1. **Authentication**: `POST /login`, `GET /logout`, two-factor (`/login/2fa`, `/account/2fa/*`), `POST /api/login`, password reset.
   Every other route depends on a session the gateway can issue itself.
2. **The busiest Python-only pages and APIs** from `python_only.txt` (session pages, parties, settings, the schedule, the cockpit
   workspace, import), in batches with parity tests as before.
3. **The mixed routes**: close each route's remaining Python cases (refusals with Python's messages, pydantic's coercions), busiest first.
4. **Startup work Python does**: migrations and the database healing in `app/database.py` (`_migrate`, `_heal_table`, seeding), the
   background loops (the jobs' sweeps, the watchdog, backups), and the 2FA / session secrets.
5. **The image**: Python removed from the Dockerfile; image size and memory measured against today's.

### Done so far

- **Real-Ollama GGUF uploads** (`edits.rs`, `knowledge.rs`, Lore Forge `jobs.rs`): direct and chunked
  `/api/ai/ollama/upload/*` routes validate `.gguf` files, background reassemble/push into Ollama's blob/create API,
  and consume terminal status once. Studio keeps its existing advice/queued import behavior.
- **Audio-job resume** (`ai.rs::audio_job_resume`): Rust owns interrupted audio-job resume, including
  GM/background-job permission, cross-world isolation, status/phase/file checks, and reset of resumed_count.
- **Legacy Ollama benchmark** (`knowledge.rs`): Rust-only `POST /api/ai/benchmark` uses the
  configured legacy Ollama chat endpoint and reports timing/token fields; Studio keeps its existing branch.
- **World deletion** (`edits.rs`): Rust now owns `POST /worlds/{id}/delete` with GM-only authorization, a
  world-scoped table cascade, live-recording/audio cleanup, map/schematic/media cleanup, and an active-world cookie clear.
- **Legacy Ollama model pull/unload** (`knowledge.rs`): Rust-only `POST /api/ai/pull` proxies NDJSON progress from
  the configured legacy Ollama `/api/pull` endpoint, and `POST /api/ai/unload` sends Ollama's `keep_alive: 0` unload
  request. Unsloth keeps its existing guidance/502 branches and all SSE/DONE shapes.
- **Rust-only startup thumbnail warmup** (`imaging.rs`, `startup.rs`): on Rust-only boot, stale or missing thumbnails
  under uploads and bundled static map/race folders are remade in the configured preview format by a daemon thread.
- **Prompt-preset creation** (`apis.rs`, `lib.rs`): Rust now owns `POST /api/ai/prompt-presets` with GM/world/scope
  checks and `chat`/`image` validation. Create/delete/list behavior stays per-world and is covered by Rust-only tests.
- **Signed-in invite redemption** (`share.rs`, `auth.rs`): `GET /join/<code>` now completes a valid invite for an
  already-authenticated browser in Rust, including membership, invite-use count, active-world cookie, and the starting
  layout preset. Rust-only coverage is in `tests/test_gateway_scene_runtime.py`.
- **Linked map/combat scene runtime MVP** (`edits.rs`, `orm.rs`, `pages.rs`, `startup.rs`): Rust-only automatic sync for existing
  schematic combat tokens. Matching is by unique `combatant_id`; combat writes refresh linked token HP/max HP/conditions and
  token patches push those fields back into the linked fight. Scene and combat revisions catch stale writes, duplicate ids/tokens
  are guarded, and committed changes publish live `scene` and `combat` signals. Stale tracker saves return a 409 with the current
  full combat state for Rust-only retry/merge behavior. `/api/maps/schematic/{slug}/move-token` remains
  compatible; the MVP does not add fog-per-PC, walls movement, or later scene phases.
- **Cartographer world context**: persisted nd-cartographer project names, floors, room/label/marker text are read-only GM RAG context in
  `/api/ai/world-context-smart`; Cartographer already retrieves the reverse nd-world lore block with its GM session. Implemented in both
  Python and the Rust gateway; malformed or missing project data is ignored.
- **An entity page's Media tab** (entity_media.rs, pages.rs `entity_detail`, gallery.rs `discover`, edits.rs `em_*`, apis.rs `entity_media`, nd-perm
  `is_assistant_safe`): the pictures an entity keeps (entities.media_images_json), its portrait and the ones written in its body and notes, and the audio / video clips
  that belong to it, as Python's `app/entity_media.py` lists them; the gallery counts kept pictures as used; `GET /api/entity/<id>/media`, attach, visibility,
  rename, remove, a dropped picture or audio file (direct and in parts) and the picker's lists. A dropped video (ffmpeg) is Python's. Deleting entities sets
  their clips loose there too. The route is in the Rust assistant allowlist. tests/test_gateway_entity_media.py: the page for a GM and a player, every route
  answered by the gateway with Python's answer, the assistant tier, and the whole flow with no Python behind it.
- **Map editor refusals** (edits.rs `sc_gate`, `sc_body`, `sc_missing_404`, `sc_for_manager`): the walls / fog / door / light /
  lights / rooms / rooms-detect family stays strictly active-world scoped for everyone, while the slug-only schematic routes
  (elements, grid, rename, delete, link / unlink combat) let a GM reach any world. The 400 / 404 bodies are Python's, including
  `int()`'s spelling of the combat session id (sign, single underscores); NaN / odd-encoding bodies still decline.
- **Unsloth prefs** (`GET /api/ai/unsloth/prefs`, misc_apis.rs): the TTS / STT values from `ai_models.json` with Python's `value or default`
  rule, GM only. `GET /api/ai/context-info` stays Python's: it reads Python's in-memory Ollama options, which the gateway cannot see
  until the settings-overrides sync is owned by the gateway.
- **Dice page form** (`POST /dice`, writes.rs `dice_form_blocking`): shares `store_roll` with `POST /api/dice/roll`; a stored roll answers with
  the 303 back to `/dice`, a notation Python rejects (its `?error=` redirect) or a non-form body is Python's.
- **Service worker** (`GET /sw.js`, static_files.rs `serve_sw`): static/sw.js with Python's headers (`Service-Worker-Allowed`, `no-cache`,
  `text/javascript; charset=utf-8`, Starlette's ETag, gzip as the middleware does it). Conditional and Range requests are Python's
  (its FileResponse ignores `If-None-Match`). `/world.db` was a probe of a route that does not exist (Python's 404).
- **Character share page** (`GET /share/<token>`, share.rs): the token lookup (`revoked IS NOT 1`, first 64 characters), `public_view` for a
  native sheet (stats, HP / Shock) and a custom template (resource vitals, roster groups, via the roster helpers), conditions / feats /
  gear with Python's caps, and the three privacy headers. The 404 is Python's. Stored values Python would print in its own form (a
  float or non-string `qty`, a non-string name or rank, NaN JSON) are Python's.
- **Character exports** (`.foundry.json`, `.ndc`; apis.rs `pc_export_foundry`, `pc_export_ndc`): the Foundry journal for a native sheet (stats table,
  currency, equipment, feats) and a custom template (the shared export sections); the app/editor `.ndc` with the catalog ids sorted into their
  buckets (`catalog_equipment` from app_data.json), custom feats / items, credits, the banshee's ectoplasm and the portrait read from uploads.
  The custom-sheet 400 is Python's. Values Python would print in its own form (None, bools, exponent floats, non-string names) are Python's.
  `.pdf` stays Python's (reportlab).
- **Saved views list, video job delete** (`GET /api/saved-views/<section>` in apis.rs; `DELETE /api/video-jobs/<id>` in ai.rs): the named views by
  name with Python's `clean`; the finished job's row removed (an unknown or running job is Python's 400 word for word).
- **Board save / delete refusals** (edits.rs `editable_board`): Python looks the board up by slug alone and checks edit rights in the board's own
  world, so a GM reaches any world's board; a missing board is its 404, a player without the edit tier its 403. A player outside the board's
  world is still Python's (a Python-free install with a key needs the Studio client ported - the main item left in the AI group).
- **AI sheet-template page** (pages.rs): `GET /characters/templates/ai-new` (GM; `has_world_rules` from the world's rules text).
- **Studio console page, unconfigured** (pages.rs): `GET /studio` renders with an empty address when there is no Console URL in ai_models.json and no key;
  anything configured needs `studio_browser_url`'s host rewriting and stays Python's.
- **Prompt tag completion, nothing downloaded** (apis.rs): `GET /api/ai/imagegen/tags/sources|status` and `/tags?q=` on an install with no tag list (no `tags/*_tags.csv`, no active
  source, no custom sources) answer the two built-in sources as not downloaded and no tags; a downloaded list (cached in Python's memory) is Python's.
- **Layout presets** (edits.rs): `POST /api/view-prefs/preset/<id>` (table_night, prep, player_phone, reading) merges the preset onto the person's saved layouts, writes the
  rows as Python's json.dumps does and re-signs the site layout into the session; the same `apply_preset` serves the join flow.
- **Handout printing** (pages.rs): `POST /handouts/print` - the chosen entities of the active world as printable pages, in the order asked.
- **Map overlay save** (edits.rs): `POST /api/maps/<slug>/overlay` - the GM's markers and regions (each list at most 500), the stored JSON text byte for byte, the
  list / size 400s; a body Python cannot read (its 500), another world's map and who may edit maps stay Python's.
- **Joining with an invite** (auth.rs): `POST /join/<code>` - sign-up (display name, the short-password / existing-account / empty-field pages), log-in mode (shared lockout
  counter), the dead-link pages (used up, revoked, expired, unknown), the player membership + use count, the `active_world` cookie, and a two-step account
  redeeming on the way in (`/login/2fa` now finishes a pending invite). A world's starting layout preset is applied to a new member with no saved layouts (`_start_with_world_layout`).
- **System monitor reading** (sysstats.rs): `GET /api/system/stats` - CPU (two /proc/stat samples, per core, load, hwmon temperature, model), memory (+ ZFS ARC) and
  `nvidia-smi` GPUs, cached for a second like Python's. A live reading, so its test compares the shape and what does not move. `POST /api/system/gpu-power` validates exactly as Python does (type, whole watts, the card's own min..max) and runs `nvidia-smi -pl`; only the paths before the command are compared in tests (no GPU here).
- **Faction graph** (apis.rs): `GET /api/orgs/graph` for the GM - clusters by subtype laid out with the same trigonometry (`round` half to even), stored links, and
  mentions typed by the words around them. A name or text with an upper-case non-ASCII letter (where `str.lower` could differ) and what a player may see are Python's.
  `GET /api/ai/imagegen/models` answers `[]` when no image back end is configured.
- **Downloaded image models** (apis.rs): `GET /api/ai/imagegen/models/downloaded` with no (or an empty) SwarmUI model folder; a folder with files is Python's (its walk order).
- **Chat helpers** (apis.rs): `GET /api/ai/context-info` (the configured `num_ctx` or 4,096, and the auto-sizing ceiling) and `GET /api/ai/ping` (the SSE smoke test;
  the five tokens go out in one write instead of 50 ms apart, same bytes).
- **Image generation reads without a back end** (apis.rs): `GET /api/ai/imagegen/status|loras|upscalers|refiners|ipadapter-models|progress|updates|backends|samplers-schedulers`
  answer from the configuration alone (`IMAGEGEN_TYPE` / `IMAGEGEN_URL` / Studio as the image back end) - nothing configured, Studio, or not SwarmUI; a SwarmUI /
  ComfyUI to ask is Python's. `GET /api/ai/imagegen/starred` reads the starred pictures.
- **Configured legacy image-generation reads** (`ai.rs::legacy_imagegen_read`): the gateway now asks configured SwarmUI / ComfyUI back ends for
  reachability, model / LoRA / upscale / refiner / IPAdapter discovery, progress, update checks and backend/resource status. SwarmUI uses
  `GetNewSession`, `ListModels`, `ListBackends`, `GetServerResourceInfo`, `CheckForUpdates` and its ComfyUI sampler proxy; ComfyUI uses
  `/system_stats`, `/object_info/*` and `/comfyui/object_info/KSampler` only where the proxy shape requires it. Network failures return the
  same empty / inactive contracts as Python (`[]`, `{}`, inactive progress), and GM-only/session-gated reads stay Python-compatible. Direct
  `/imagegen/generate` and legacy SwarmUI/ComfyUI image jobs remain Python's because the Rust port has no stand-in parity fixture for the
  full generation / image-save call chain.
- **Media rename page** (pages.rs, lib.rs): `GET /media-rename[?kind=&album=]` with the start kind, style presets, `ai_ready` and the last 10 batches..
- **Join page** (`GET /join/<code>`, share.rs `join_form`): the sign-up form for a good invite and the reason for a bad one (invalid, revoked,
  expired, used up). A signed-in browser with a good link is redeemed by Python; the POST (accounts, passwords, 2FA) stays Python's.
- **Schema heal on boot** (startup.rs `heal_schema`, only with `ND_PYTHON_FREE=1` - next to a Python app both would run DDL against the file at boot and race; found when an aborted test run left a table-less shard database): for a database that already exists, the gateway now does the additive part of Python's
  `create_all` / `_heal_table_from_model` from the dumped schema: missing tables, missing columns (nullable, with the model's plain default as
  `_columns_from_model` renders it), missing indexes and triggers; one transaction, logged, rolled back whole on any error. Not repeated: the
  NOT NULL rebuilds and `_migrate`'s one-time data fixes - run the last Python release once before the switch so those are done. A unit test
  covers an old `app_settings` and a missing table, and a second pass changes nothing.
- **The Python-free image** (`Dockerfile.gateway`, startup.rs `seed_bundled_maps`, config.rs): a multi-stage build - ffmpeg, the musl gateway, and a
  throw-away Python stage that makes the static files' thumbnails / AVIF maps / tile pyramids / minified + compressed copies as the normal image
  does - into a `debian:stable-slim` image with ca-certificates, `ND_PYTHON_FREE=1` and every Rust route on. The gateway copies the bundled maps
  (`ND_BUNDLED_MAPS_DIR`) into the data folder on every start (never overwriting), boots / heals the database, and without a `SECRET_KEY`
  makes a random per-process one with Python's warning. Smoke-tested without Docker (no daemon here): `ND_PYTHON_FREE=1 ND_UPSTREAM=127.0.0.1:1`
  boots a fresh database, signs the seeded GM in and serves `/`, `/maps`, `/characters`, `/calendar`, `/sessions`, `/settings`. A crawl of the
  app's 179 parameterless GET routes against it lists the routes that still answer 502 (no Python): the AI back-end status routes, and
  a set of small reads (`/api/tables/options`, `/api/quests/board`, ...) that the next batches port.
- **Small JSON reads** (apis.rs): `/api/quests/board`, `/api/combat/recent`, `/api/audio/clips`, `/api/world-players`, `/api/tables/options`,
  `/api/video-jobs`, `/api/maps/props`, `/api/facts/last-parse` and `/tables/export` (same SQL as Python, so row order matches; a table whose
  entries do not parse is declined, Python answers 500). The creation catalog and sheet template list are served too.
- **Backups list, diagnostics events, gallery picker** (apis.rs): `GET /api/backups` (the `world-*.db` snapshots; a non-UTC `TZ` is Python's,
  since `created_at` is local time), `GET /admin/diagnostics/events` (events.log as text; a file with `\r` or another line break only
  `str.splitlines` splits on is Python's) and `GET /api/gallery/browse[?album_id=N]` (the picker tree, GM only). Still Python's from the crawl:
  `/export/foundry.json` (markdown rendering per entity), `/api/perf/*` (Python's own process state).
- **Media rename reads** (apis.rs): `GET /api/media-rename/runs` (20 newest), `/summary` and `/items?kind=&album=&q=` (the `_run_view` builder is
  shared with the single-run route; a search with anything past ASCII on either side is Python's, since `str.lower` differs).
- **Disabled lore extras** (pages.rs): `/dreamlands` and `/king-in-yellow` with their Settings switch off render `feature_disabled.html` (a `Simple`
  row's `extra` can now swap the template), so a fresh Python-free install answers both.
- **King in Yellow play list** (apis.rs): `GET /api/kiy/plays` (kiy_plays.json beside the database; a shape Python raises on is declined).
- **Task and job lists without Python** (lib.rs, apis.rs): with `ND_PYTHON_FREE=1`, `GET /api/ai/tasks` joins the gateway's tasks to an empty list and
  `GET /api/live-jobs` reads Python's part itself (the world's 20 newest bulk rename runs, `r:` rows, same gate), so the Background Jobs tray works with
  nothing behind the gateway. Tested by starting a second, Python-free gateway on the test database and comparing the rows with Python's.
- **Session job list, rename history** (apis.rs): `GET /api/sessions/ai/audio-jobs[?game_session_id=]` (20 newest recap / condense jobs; the dict builder is
  shared with the single-job route) and `GET /api/media-rename/history` (the latest 10 applied batches). Crawl: 57 of 179 parameterless GET routes
  still need Python (AI back-end status routes, `/media-rename` page, `/studio`, `/export/foundry.json`, orgs graph, perf/stats, docs).
- **AI page reads** (apis.rs): `GET /api/ai/sessions`, `/recap-instructions`, `/defaults` (ai_models.json; an unreadable file is the empty library, a wrong
  shape is Python's 500) and `/prompt-presets?scope=` (a chat world with no prompts yet is Python's: it seeds the defaults). All GM only.
- **Studio status routes with a key** (studio.rs): `GET /api/ai/unsloth/models|image/status|image/load-progress|auto-switch|status|context-overrides|audio-models|version|probe|
  hub/download-progress|gguf-variants|key-check|auth-status` ask Studio what Python asks (hyper client, redirects followed, 30 s) and answer with Studio's own JSON or
  Python's wording for its errors (`_error_message`, "This Studio build doesn't provide ..."). The key-death banner's two timestamps are kept in memory
  here as Python keeps them. Studio over https, a body past 64-bit numbers, or a failure Python lets escape as a 500 (the version probe's) stay Python's.
  Tested against a stand-in Studio for a healthy, an erroring, an empty and a key-rejecting Studio. The actions are served too: `POST /api/ai/unsloth/hub/download|image/load (with a file name)|image/unload|auto-switch|context-overrides` send Studio what Python sends
  (compared through the stand-in's request log). `GET /api/ai/models`, `/api/ai/resident` and `/api/ai/debug` (when Studio answers both probes) are served on a Studio back end too (built-in + saved models, `loaded` marks from `/v1/models`; the legacy Ollama back end is
  Python's). Left to Python: `image/load` without a file name (the variants / Hugging Face lookup), the stt/tts checks, `update`.
- **Unsloth routes with no key** (apis.rs): the 11 Studio status routes that open with `_unsloth_or_400()` (models, image/status, auto-switch, status, ...)
  answer Python's 400 "No Unsloth backend configured" when no Studio key is saved or in the environment. With a key they talk to Studio: still Python's
- **Timings without Python** (apis.rs): with `ND_PYTHON_FREE=1`, `GET /api/perf/summary|recent` answer the empty shape (the request ring was Python's own memory).
- **Declined writes without Python** (proxy.rs): a POST / PUT / PATCH / DELETE the gateway declined is almost always input it could not accept, so `ND_PYTHON_FREE=1` answers 400 with a
  generic message (JSON or a page) instead of 501; Python's exact wording needs the route's refusal ported.
- **A clear answer for what is not here** (proxy.rs): with `ND_PYTHON_FREE=1` a request only Python could serve is a 501 with the reason - JSON for `/api/*` and `/mcp`, a short page
  otherwise - instead of the "starting" page that retries forever. `scripts/python_free_crawl.sh` counts 501s.
- **Chat job reads and small AI deletes** (apis.rs): `GET /api/ai/chat/jobs` and `/<id>` (GM, active world), `GET /api/ai/imagegen/player/jobs`
  (a player's own, the GM's view of all with the owner's name), `DELETE /api/ai/chat/jobs/<id>` (finished only) and `DELETE
  /api/ai/imagegen/model-templates/custom/<id>`. Deleting an image job (it removes the job's picture files unless starred) and anything
  still running stay Python's.
- **Live recording reads** (apis.rs `live_audio_download`, `live_transcript_check`): the raw recording as a download when 0 (Python's 400) or 1
  segment is saved (sent with the file helper: type, ETag, `Content-Disposition`), the access gate shared with the segment list
  (`session_view_gate`); several segments are stitched by the gateway's own ffmpeg (concat demuxer, `-c copy`, a `.part` file renamed on success, the cached `recording.<ext>` reused while newer than every segment, Python's 400 text on failure); Range / conditional requests and any Studio probe stay Python's. The
  transcript check answers the "no Studio key" case only.
- **Session media chunked upload** (edits.rs `sm_chunk`, `sm_complete`): the parts stashed under `<uploads>/session_media/_chunks` and put together
  into a picture or an audio clip through the same code as the one-request upload (`sm_ingest`); the chunk folder removed after. Videos
  (ffmpeg), a missing part and anything over a cap stay Python's.
- **AI attachment uploads** (`POST /api/ai/attachments/upload`, `/chunk`, `/complete`; edits.rs `attach_*`): a picture, a text / markdown document
  (read as `read_text(errors="replace")` does, newlines translated) and audio when no Studio key is set (text ""), through the Ask-AI gate;
  the chunk store is `<uploads>/ai_attachments/_chunks`. A PDF (pypdf) stays Python's. Audio with a Studio key: in the Rust-only image the upload answers `needs_transcript` and the page then calls `POST /api/stt/transcribe-upload` (mic.rs; MIC-02); the inline transcription is Python's only when Python runs.
- **Map tiles** (tiles.rs): `GET /map-tiles/<key>/<z>/<x>_<y>.webp` (signed-in viewers; static/map_tiles first, then the data dir's; Python's
  immutable cache header, 404 for anything else) and the pyramid cut itself. The first view of a map whose picture is a PNG / JPEG / WebP and
  fits the memory budget (`workers.tiling_fits`, from the saved res_* settings and the machine) queues a background cut (Lanczos3 levels, lossy
  WebP quality 82, `meta.json` last, older pyramids of the slug removed) and shows the single picture until it is done; a map that is AVIF /
  GIF / animated is still cut by Python. The map viewer page creates the map's overlay row itself on first sight. Tiles are not byte-identical
  to Pillow's (another resampler / encoder) but sit on the same grid.
- **Character owner refusals** (`POST /characters/<id>/owner`, edits.rs `pc_owner`): Python judges the character's own world (not the active one) and
  its refusals are answered word for word - 404 missing character, 403 for a non-GM, 400 "Invalid player", 404 "Player not found", 400 not invited,
  and the two "already owns" texts (limit of one with the character's name, a higher limit with the count).
- **Table edit / delete refusals** (edits.rs `editable_table`): a missing table is 404, a built-in one's delete the 403 "Cannot delete built-in
  tables", a table the viewer may not edit 403; a GM reaches any world's table (Python judges the table's own world).
- **Entity note toggle / edit / delete** (edits.rs `entity_note`): Python looks at the note and its entity id only (no world), so the gateway does too:
  a note of another entity or a missing one is the 404; delete always redirects.
- **Quest edit / delete / status refusals** (edits.rs `editable_quest`): 404 for a missing quest, 403 when the viewer may not edit it; a GM reaches any
  world's quest (Python judges the quest's own world).
- **Sheet template forms** (`POST /characters/templates/new | <id>/edit | <id>/delete`, `GET <id>/edit`; edits.rs `sheet_template_*`, idpages.rs):
  the stored row as Python writes it (slug from the lower-cased name, bad `fields_json` kept as `[]`, `system_json` through
  `clean_system_spec`, rules capped at 20000). Non-ASCII names, odd JSON and built-ins (403) are Python's.
- **The System-tab save** (`POST /settings/system`, settings_system.rs `settings_system_save`): the Ollama / Unsloth
  URLs and models, the per-request generation tuning (every field's parse failure and bounds are Python's messages),
  the upload limits, the two world-feature toggles, the API-key leave / clear / replace rules, and the server-level
  Ollama env (tuning.rs's SERVER_ENV_SPEC sanitizer, verbatim, plus the deterministic env-file writer — written after
  the DB save, an unwritable dir surfacing as a 200 page warning as Python's does). Errors re-render settings.html at
  400 through the shared page_context. The model-override save / delete (`settings_overrides.rs`) are ported too —
  the options from the filled fields only (int-kind fields stored as Python ints), the entry kept only when something
  is actually set, the delete dropping the model's entry. The Studio-key save (`studio_key.rs`) is ported too — the
  paste cleaner (Bearer prefix / quotes / the two 400s), the live verify against `{llm_url}/api/hub/cached-gguf`
  (a 401 is not saved and says the saved key is unchanged; an unreachable Studio saves anyway with "couldn't
  confirm"), the clear, and `_key_explanation`.
- **The character roll route** (`POST /api/characters/{}/roll`, edits.rs `pc_roll`): both dice engines — the N&D
  Stat + d10 check with the PP / MP boost spent and logged, and the template system's success pool with the
  `override`, the Stamina spend and its tally / into-every side effects. The dice are random; the answers are
  compared by their own arithmetic in the parity test.
- **The quick-edit number parsing** (`body_int_py`, edits.rs): `int_field`'s coercion exactly - int-strings
  (underscores, whitespace, sign), float truncation, the bool / junk 400s with Python's messages; Unicode-digit
  strings and values beyond i64 still forward. Covers hp-async, shock/pp/mp, carry-limit, currency, xp, equipment
  deltas, ability-use, advance, resource.
- **The list-route coercions** (edits.rs): `_num` = float() exactly (bools are 1.0/0.0, numeric text, containers
  the default), the list index check isinstance-int (a bool counts; every failure the same "Invalid index" 400),
  `str()` of item fields ("None" for null, numbers' spelling, containers their repr), xp's delta through int_field,
  level-up's not-ready 400 (a custom system, level 20+, xp short), "Unknown action" 400s, and the currency purse's
  str()-keyed coin match with `int(_num(value))`. Declines trace their route and body under `ND_DECLINE_TRACE=1`.
- **The party stash** (`POST /api/parties/{}/loot`, edits.rs): `load_loot` is Python's lenient normaliser
  (bad JSON an empty stash, non-dicts dropped, a legacy item's `lid` derived as sha1 of "pos|name", qty
  `int(x or 1)` with the fallback, ints-only `claimed_by`), `_loot_int`'s strings through int() and its
  "must be a whole number" / "out of range" 400s, the 409 for a gone `lid`, "Invalid loot item", "Item name
  is required", "notes must be text", the member / own-character refusals and the action list 400.
- **Condition labels** (`clean_condition`, edits.rs): Python's isprintable() as a table of the
  separator / format blocks, whitespace-collapsed, cut at 40 then stripped; the case-insensitive
  de-dup lowercases the Unicode way. Only a name of unassigned codepoints (undetectable without
  Unicode tables) would diverge.
- **Calendar events** (`POST /api/calendar/events`, edits.rs): `_safe_int` (int() with the fallback),
  the linked ids through int() (a bool 1/0, int()-readable text; junk is Python's uncaught 500 —
  declined), and str() titles / notes / colors (numbers their spelling, containers their repr).
- **The second-screen stage** (`POST /api/display/show`, edits.rs `stage_item`): every refusal is
  Python's answer verbatim (the 404 messages, "That image address is not allowed", "Nothing to
  show", the kind list); a bool combat_id / entity_id is isinstance-int; the text card is rendered
  here (`render_md`, the 20,000 cap). The entity text card still forwards (its gmonly strip is
  Python's). Each side's stage is per-process, so the parity test compares item content.
- **Quest suggestions applied** (`POST /api/quests/apply`, edits.rs): `(x or [])[:12]` over a string
  iterates characters (nothing is a dict), a number / bool is Python's 500 (declined); `str(v or "")`
  fields (containers their repr); `quest_id` by isinstance-int (a bool is quest 1/0);
  `assigned_party_id` refuses bools FIRST (None) and must be a party of the world.
- **Quest forms and the tables edit** (`edits.rs`): `parent_id` / `assigned_party_id` /
  `game_session_id` / `party_id` through int()'s whitespace and sign (junk is Python's 500 — decline;
  Unicode digits decline too), and `linked_entities_json` / `entries_json` decided by json.loads:
  what it reads (bare NaN / Infinity, re-parsed with the tokens nulled) is stored verbatim, what it
  raises on becomes `[]` — Python's own fallback, never a decline.
- **The party roster** (`POST /parties/{}/edit`, edits.rs): `member_pc_ids` / `member_entity_ids`
  through int()'s whitespace and sign (junk the "Member ids must be numbers" 400), and the companions
  filtered through `_visible_entity_ids` — a GM every existing one in the world, anyone else only
  `visible_to_players` / shared-with-them, with the GM's hidden companions carried over untouched for
  a non-GM save. A forged hidden id from another world drops out instead of forwarding.
- **The file downloads** (`GET /rules/download.md`, `GET /pages/<id>/download`, apis.rs): the rules as a
  .md attachment (a non-GM needs the section readable AND the world's download flag, and gets the text
  without the :::gm blocks; the filename from the world's slug), and a page's file with the same
  visibility gate, the traversal-checked /uploads/ path, Starlette's Content-Disposition spelling
  (RFC 5987 when quote() would change the name) and its text/html charset.
- **The calendar row exists before Python does** (`calendar.rs` `get_or_create`): the month page, the
  agenda, event-jump/search and every write route create the world's calendar on first use with
  Python's `_default_config()` bytes, so a fresh world no longer forwards its first /calendar visit.
- **The dice roll's label** accepts any printable-Unicode text (`_clean_label`'s isprintable); only a
  control / separator character is still Python's. The notation keeps its ASCII gate (junk parses fail
  with Python's own 400 either way).
- **The character form's JSON fields** (`apply_pc_form`): json.loads decides — what it reads (bare
  NaN / Infinity included, detected by re-parsing with the tokens nulled) is stored verbatim, what it
  raises on becomes `[]` / `{}` — never a decline (`level=x` is Python's own 500 and stays one).
- **The read-view markup route** (`POST /api/entity/{}/markup`, edits.rs + markup.rs): the locators are a full
  port and Python's `MarkupError` texts are answered verbatim as 422s (`MkErr::Refuse`); only the internals the
  gateway keeps declining on (a regex backtracking differently) still forward (`MkErr::Forward`).
- **The quick-edit number parsing** (`body_int_py`, edits.rs): `int_field`'s coercion exactly - int-strings
  (underscores, whitespace, sign), float truncation, the bool / junk 400s with Python's messages; Unicode-digit
  strings and values beyond i64 still forward. Covers hp-async, shock/pp/mp, carry-limit, currency, xp, equipment
  deltas, ability-use, advance, resource.
- **The list-route coercions** (edits.rs): `_num` = float() exactly (bools are 1.0/0.0, numeric text, containers
  the default), the list index check isinstance-int (a bool counts; every failure the same "Invalid index" 400),
  `str()` of item fields ("None" for null, numbers' spelling, containers their repr), xp's delta through int_field,
  level-up's not-ready 400 (a custom system, level 20+, xp short), "Unknown action" 400s, and the currency purse's
  str()-keyed coin match with `int(_num(value))`. Declines trace their route and body under `ND_DECLINE_TRACE=1`.
- **The party stash** (`POST /api/parties/{}/loot`, edits.rs): `load_loot` is Python's lenient normaliser
  (bad JSON an empty stash, non-dicts dropped, a legacy item's `lid` derived as sha1 of "pos|name", qty
  `int(x or 1)` with the fallback, ints-only `claimed_by`), `_loot_int`'s strings through int() and its
  "must be a whole number" / "out of range" 400s, the 409 for a gone `lid`, "Invalid loot item", "Item name
  is required", "notes must be text", the member / own-character refusals and the action list 400.
- **Condition labels** (`clean_condition`, edits.rs): Python's isprintable() as a table of the
  separator / format blocks, whitespace-collapsed, cut at 40 then stripped; the case-insensitive
  de-dup lowercases the Unicode way. Only a name of unassigned codepoints (undetectable without
  Unicode tables) would diverge.
- **Calendar events** (`POST /api/calendar/events`, edits.rs): `_safe_int` (int() with the fallback),
  the linked ids through int() (a bool 1/0, int()-readable text; junk is Python's uncaught 500 —
  declined), and str() titles / notes / colors (numbers their spelling, containers their repr).
- **The second-screen stage** (`POST /api/display/show`, edits.rs `stage_item`): every refusal is
  Python's answer verbatim (the 404 messages, "That image address is not allowed", "Nothing to
  show", the kind list); a bool combat_id / entity_id is isinstance-int; the text card is rendered
  here (`render_md`, the 20,000 cap). The entity text card still forwards (its gmonly strip is
  Python's). Each side's stage is per-process, so the parity test compares item content.
- **Quest suggestions applied** (`POST /api/quests/apply`, edits.rs): `(x or [])[:12]` over a string
  iterates characters (nothing is a dict), a number / bool is Python's 500 (declined); `str(v or "")`
  fields (containers their repr); `quest_id` by isinstance-int (a bool is quest 1/0);
  `assigned_party_id` refuses bools FIRST (None) and must be a party of the world.
- **Quest forms and the tables edit** (`edits.rs`): `parent_id` / `assigned_party_id` /
  `game_session_id` / `party_id` through int()'s whitespace and sign (junk is Python's 500 — decline;
  Unicode digits decline too), and `linked_entities_json` / `entries_json` decided by json.loads:
  what it reads (bare NaN / Infinity, re-parsed with the tokens nulled) is stored verbatim, what it
  raises on becomes `[]` — Python's own fallback, never a decline.
- **The party roster** (`POST /parties/{}/edit`, edits.rs): `member_pc_ids` / `member_entity_ids`
  through int()'s whitespace and sign (junk the "Member ids must be numbers" 400), and the companions
  filtered through `_visible_entity_ids` — a GM every existing one in the world, anyone else only
  `visible_to_players` / shared-with-them, with the GM's hidden companions carried over untouched for
  a non-GM save. A forged hidden id from another world drops out instead of forwarding.
- **The file downloads** (`GET /rules/download.md`, `GET /pages/<id>/download`, apis.rs): the rules as a
  .md attachment (a non-GM needs the section readable AND the world's download flag, and gets the text
  without the :::gm blocks; the filename from the world's slug), and a page's file with the same
  visibility gate, the traversal-checked /uploads/ path, Starlette's Content-Disposition spelling
  (RFC 5987 when quote() would change the name) and its text/html charset.
- **The calendar row exists before Python does** (`calendar.rs` `get_or_create`): the month page, the
  agenda, event-jump/search and every write route create the world's calendar on first use with
  Python's `_default_config()` bytes, so a fresh world no longer forwards its first /calendar visit.
- **The dice roll's label** accepts any printable-Unicode text (`_clean_label`'s isprintable); only a
  control / separator character is still Python's. The notation keeps its ASCII gate (junk parses fail
  with Python's own 400 either way).
- **The character form's JSON fields** (`apply_pc_form`): json.loads decides — what it reads (bare
  NaN / Infinity included, detected by re-parsing with the tokens nulled) is stored verbatim, what it
  raises on becomes `[]` / `{}` — never a decline (`level=x` is Python's own 500 and stays one).
- **The settings saves** (`POST /settings`, `/settings/resources`, edits.rs): the display / hover form (format
  validation falls back to avif, the hover numerics clamped rather than rejected, the checkbox presence-keyed) and the
  resource sizing (blank / "auto" / a failed parse = automatic per field, the values clamped to their bounds). The
  routes' database writes are byte for byte Python's; Python's in-memory side effects (its worker pools, its
  preview-format cache, the queued thumbnail remake) are process-internal and move at the switch.
- **The database boot** (startup.rs, batch H step 4): a gateway-only container's first boot creates the database —
  the post-migration schema (dumped from a fresh Python boot into app_data.json's "schema_sql" by
  scripts/gen_rust_data.py: create_all + _migrate against a temp database, 245 CREATE statements, FTS5 shadows
  skipped) plus database.py's _seed rows (world 1, the bundled HTML schematics, the built-in sheet / entity templates
  with their field blobs from the dumped seed data, the starter tables, the GM account from GM_EMAIL / GM_PASSWORD —
  an existing non-GM row with that email left alone, as Python's seeder logs). Idempotent: a database anyone already
  made is left untouched. The Rust binary carries the dumped schema (include_str), so no Python is needed at boot.
  After the boot, the sweep marks every job still mid-flight interrupted across the five engines — each engine's own
  fields (audio_jobs carries chunk progress and a finished_at stamp; the others their own note, no finished_at
  column). Python's resume_interrupted_jobs re-runs them through its engines; the gateway's own audio runner resumes
  its audio jobs the same way. The gateway also owns two of the boot loops: `db_upkeep.start` (startup.rs `db_upkeep`:
  PRAGMA optimize an hour after boot and daily, the incremental-auto-vacuum switch at a quarter free pages, up to
  25 000 pages released daily) and `_backups.start` (startup.rs `backups`: when ND_BACKUP_DIR is configured,
  a world-<stamp>.db VACUUM INTO snapshot per ND_BACKUP_INTERVAL_SECONDS — at least 60s, wait-first — keeping
  ND_BACKUP_KEEP, pruned by name newest-first). `_diagnostics.start` stays with Python (its watchdog watches
  Python's own event loop); `_fan_control.start` is already the gateway's (fans.rs).
- **The password change** (`POST /account/password`, account.rs `password_change`): the failed-attempt lockout with the
  GATEWAY'S OWN counter (the in-memory Python counter it replaces at the switch - 8 wrong current passwords in 5 minutes
  lock the change for 5), the current-password check, the length and confirm errors rendering the account page at 400
  byte for byte, and on success the hash swap (the same PBKDF2 format), the session_version bump, every trusted device
  revoked and THIS session re-stamped (auth.rs resign) so the change doesn't log itself out. The 2FA-disable and
  backup-code routes (which share the counter) stay Python's until their TOTP paths move.
- **2FA disable and backup-code regenerate** (`POST /account/2fa/disable`, `/account/2fa/backup-codes/regenerate`,
  account.rs): the same gateway-owned lockout counter, the password verified, disable wiping the secret / codes /
  trusted devices (re-enabling later starts clean), regen replacing the hashed codes (8 fresh ones, only their sha256
  stored) and showing the plaintext once on the re-rendered page - every error page byte for byte, the row compared
  after each step. A login with 2FA on still goes through Python's half-authenticated TOTP flow.
- **Two systematic mixed-route declines closed**: a tables edit whose entries JSON fails to parse now resets the
  entries to "[]" and answers 303 as Python does (Python's json.loads ACCEPTS NaN / Infinity where serde fails - that
  payload still reaches Python so the stored text cannot diverge); and a party edit by a viewer with no edit rights at
  all ("none") answers Python's plain 403 instead of forwarding.
- **Hub companions and live-audio reads** (`GET /api/characters/<id>/hub/companions`, `GET /api/sessions/<id>/live-audio`):
  the companions bare with the kind list (the _hub_pc gate's 404s answered), the raw recording's segments with their
  total disk size (a corrupt list degrades to nothing, a mixed-type list str()'d, the record's own world's sessions
  level judged - players never reach the route: the auth gate 403s it on both sides). A GET slug route no longer lets
  a POST-only ROUTES pattern on the same path shadow it (edits.rs run()).
- **The world JSON restore** (`POST /worlds/<id>/import`, edits.rs `world_import`): a world export's entities restored -
  the embedded data-URI image written back under a fresh uploads name (the allowed-extension floor), each entity
  upserted by (name, kind) with every field set outright (absent key NULL, explicit "" empty), the template resolved
  id > slug > name, the redirect counting created and updated.
- **The importer** (`POST /api/import/detect`, `POST /api/import/execute`, importer.rs): every detection branch byte for
  byte, and the execution's world_rules / random_table / entity_single / entity_bulk / map_overlay /
  schematic_elements / field_template / player_character branches (Python's messages word for word, one transaction per
  request); the batch envelope stays Python's.
- **Authentication** (`auth` route switch): sign-in, two-step codes, trusted devices, the lockout, sign-out, the stale-session refresh
  and `auth_gate`'s refusals.
- **Settings page** (`pages` switch): `GET /settings` (every tab) and `GET /settings/visibility-rows`. The cells that describe the
  serving process are the gateway's own: resource sizing is read from the same machine, environment and saved `res_*` row; the live
  page-build limit is Python's render gate, which the gateway does not have (the page shows the starting value); the Diagnostics
  tab's watchdog thread, event-loop heartbeat and database pool are Python's and read "not started" / "inactive" / "unavailable".

- **Session planner** (`pages` switch, rust/nd-gateway/src/schedule.rs): `GET /schedule`, `GET /api/schedule/state`, every plan /
  slot / vote write, confirm (optionally creating the session log), reopen, cancel, delete and both `.ics` downloads, refusals
  included. A time `datetime.fromisoformat` reads in one of its rarer forms (week dates, compact `20310504T1830`, an hour alone) and
  a path id FastAPI would coerce (`007`) still go to Python.

- **Party page** (`pages` switch, rust/nd-gateway/src/idpages.rs `party_detail`, apis.rs `party_vitals`): `GET /parties/<id>` and
  `GET /api/parties/<id>/vitals`, refusals included. A party of a world other than the player's active one, and member lists that are
  not plain id lists, still go to Python.

- **Character list** (`GET /characters`), **the GM's AI chat page** (`GET /ai`) and **calendar search** (`GET /api/calendar/search`),
  refusals included. A calendar not created yet (Python makes the row on the first visit) still goes to Python.

- **Import page** (`GET /import`), **Session Log page** (`GET /session-log/<id>`), **a job's status** (`GET /api/audio-jobs/<id>`) and
  the **character hub's quests and known-world tabs** (`GET /api/characters/<id>/hub/quests`, `/hub/world`), refusals included.
- **Refusals on the mixed routes** (step 3): the character quick-edits (`hp-async`, `shock`, `pp`, `mp`, `xp`, `conditions`,
  `currency`, `carry-limit`, `feats`, `equipment`) and the party stash (`POST /api/parties/<id>/loot`) now answer Python's 400 / 403 /
  404 / 409 themselves, with Python's messages (edits.rs `pc_gate`, `json_body_refusal`, `list_refusal`, `loot_refusal`). Bodies
  serde reads differently from `json.loads` (NaN, lone surrogates, a BOM, out-of-range numbers, deep nesting), a GM's stash edit in
  another world still go to Python. The stash's `give` (into a member's equipment, merging a matching item) is the
  gateway's too.
- **The settings row**: Python's `get_app_settings` creates the one `app_settings` row on first use; the gateway's page context
  declined while it was missing, so the first pages of a fresh instance (and of nearly every test) went to Python. It now creates
  the row the same way (layout.rs `app_settings_row`).
- **Race and profession catalogs** (`GET /races`, `GET /professions`, catalog.rs): the world's entries by tier and the bundled
  catalog under assets/races/ and assets/professions/ (read once, as Python's lru_cache does).
- **Player-safe Smart Context** (`POST /api/ai/world-context-player`, retrieval.rs `smart_world_context_as`): the same retrieval as
  the GM's, through the player's own visibility at every step (search, top-up, latest notes, priority entities), [gmonly] text and
  :::gm rules blocks stripped, only the characters the player may see; no vault layer for a player (as in Python).
- **The player cockpit's live board** (`GET /api/cockpit/player-board`, apis.rs `cockpit_player_board`): the viewer's own parties with
  member vitals (a GM's `?pc=` reads the board through that character's owner), the world's player-visible active top-level quests with
  party names, the viewer's characters with vitals and XP; an unknown `?w=` falls back to the viewer's world, as Python's does.
- **A party Rest undone** (`POST /api/parties/<id>/rest/undo`, edits.rs `party_rest_undo`): the snapshot `/rest` returned put back on
  every member - PP / MP / Shock clamped as Python's `int()` reads them and, on a custom system, the custom fields its Rest touches;
  malformed entries skipped, Python's bad-body 400s answered, a bool id or a float in the stored member list left to Python.
- **The importer's execution, first branches** (`POST /api/import/execute`, importer.rs `execute_import`): `world_rules`,
  `random_table` (one or several, the "Imported Table" default, category / description as Python's `str()` spells them),
  and `entity_single` / `entity_bulk` (`_create_entity` with the template resolved id > slug > name, the custom fields
  JSON-ified, Python's ValueError messages word for word, "Entity #N:" for a bulk failure) - one transaction per request,
  Python's messages or the redirect; the remaining branches (map overlays, schematics, field templates, player
  characters, the batch envelope) still Python's.
- **The importer's detection** (`POST /api/import/detect`, importer.rs `detect_kind`): every sniff branch byte for byte -
  the batch envelope and its Counter-ordered breakdown, world rules, map overlays, schematic elements (both shapes),
  random tables (list and single), field templates (both shapes), entities and player characters (bulk and single, the
  world's custom kinds recognized, the fuzzy PC key markers), the unknown fallback. An inner text json.loads refuses (or
  reads differently) stays Python's own "invalid" answer, message included.
- **The per-kind entity zips** (`GET /kind/<kind>/download.zip`, `/download-selected.zip`, apis.rs `kind_download_zip`):
  one .md per entity - the same text the single-entity download writes (`entity_markdown`, now shared by both) - the
  name sanitized with the id appended, visibility and the download toggle enforced, the picked ids honored (a hidden id
  never smuggled in), a query id FastAPI would 422 on left to Python.
- **The rules-and-notes export** (`GET /export/rules-and-notes.md`, export.rs `rules_and_notes`): the world's rules (legacy
  anchors stripped), its note entities (full text, hidden included, subtype tags) and every entity note grouped under its
  entity - the same markdown Python writes, byte for byte, the final rstrip included; a kind or name beyond the ASCII this
  plain-text writer promises stays Python's.
- **The Training Bundle** (`GET /export/training.ndtrain`, export.rs `training_bundle`, oracle `app/training_bundle.py`, format
  `docs/TRAINING_BUNDLE_FORMAT.md`): the active world's text as a zip for ND Lore Forge (entities with aliases, tags, custom fields and raw
  access tags, entity notes, relations, rules, sheet rules, sessions, facts, quests, tables, enabled AI instructions, characters
  without accounts), GM only. Members are the same bytes as Python's (plain SQL on both sides, no ORM, compact JSON), stored in the
  same order with fixed timestamps; the zips' own bytes can differ (deflate implementations), so the parity rule compares member by
  member with the manifest's `created` moment left out. Nothing in it makes the gateway decline: unreadable JSON columns are the
  empty list / object on both sides, accented and rich text is plain UTF-8.
- **Teacher examples** (`GET /export/teacher/status`, `POST /export/teacher/start|stop|clear`, `teacher/` module): a Python-free-only feature with no Python counterpart (like the King in Yellow generator): the hybrid image answers "Not available here". The AI calls use the Settings backend through `generate_chat`; results are files next to the database. See `docs/TEACHER_EXAMPLES.md`.
- **Export for Unsloth Studio** (`GET /export/unsloth-studio.zip`, `teacher/studio.rs`): a Python-free-only feature with no Python counterpart (like the teacher examples): the hybrid image answers "Not available here". Built from `training_members` (the same data as the Training Bundle) with the deterministic builders; reads the teacher examples when there are any. See `docs/UNSLOTH_STUDIO_EXPORT.md`.
- **Train in Unsloth Studio** (`POST /export/unsloth-studio/train`, `GET /export/unsloth-studio/job`, `POST /export/unsloth-studio/job/cancel`; `job/{pause,resume}` answer 400 locally because Studio always refuses them; `teacher/train.rs`): Python-free only, no Python counterpart (the hybrid image answers "Not available here"); talks to the Unsloth Studio of Settings with its API key. See `docs/UNSLOTH_STUDIO_EXPORT.md`.
- **Unsloth Desktop additions** (`GET /export/unsloth-studio/jobs` job history, `teacher/train.rs`; `unsloth` block in `GET /api/ai/unsloth/probe`, `studio.rs`): Python-free only. The jobs route has no Python counterpart (hybrid: "Not available here"); Python's probe is unchanged and the golden test compares the hybrid probe byte for byte. `docs/UNSLOTH_DESKTOP.md`.
- **Lore Forge, embedded** (`GET /lore-forge`, `/lore-forge/status`, `POST /lore-forge/{install,setup-env,uninstall,train}`, `POST /lore-forge/runs/{id}/{stop,export,install-model,use-model}`, `lore_forge/` module): the ND Lore Forge trainer installed in the image, one click in and out — downloads the Llm-training worker, builds a uv venv (PyTorch + Unsloth), fine-tunes on the world's text + teacher examples as a job under the AI slot, exports GGUF and pushes it into Ollama/the Studio hub. Python-free only, no Python counterpart; its Export & Backup card probes `/lore-forge/status` and hides itself in the hybrid image. Tests: `tests/test_gateway_lore_forge.py` (stub worker + prepared repo via `ND_LORE_FORGE_*` env).
- **The instance backup zip** (`GET /admin/backup.zip`, export.rs `admin_backup`): a VACUUM INTO snapshot of the database
  (taken next to the database, never inside the walked uploads tree), the manifest with the table counts, every uploaded
  file and map json under its prefix. The filename and the manifest's created_at are the build moment; the parity rule
  compares the entries (the database by its logical dump - the two VACUUM INTO snapshots can differ physically), the
  manifest with created_at normalized.
- **The world book zip** (`GET /export/book.zip`, export.rs `book_zip`): the standalone HTML book (the entities by kind
  with their bodies rendered and the leading h1 dropped, their images bundled by basename, the boards, the maps with their
  marker counts, the rules with the legacy anchors stripped), zipped with the stylesheet. The zips' own bytes differ from
  Python's (its timestamps are its build moment) - the parity rule compares the entries, name for name and byte for byte,
  with the owner-chosen markdown whitespace difference collapsed for index.html (docs/RUST_PAGES.md).
- **The hover-preview settings read** (`GET /api/hover-preview/config`, apis.rs): the instance-wide flags and delays
  exactly as Python answers them, including the null-vs-zero distinction on the hide delay.
- **The AI character creator page and a new schematic** (`GET /characters/ai-new`, pages.rs `characters_ai_new`: the world's
  custom systems, the selected template id, the player's display name, the limit redirect; `GET /maps/schematic/new`, the
  empty canvas form; `POST /maps/schematic/new`, edits.rs `schematic_new`: the name's slug uniquified, the canvas bounds
  checked, the row written, the redirect - player-safe as Python's allowlist has both).
- **Unknown map / board slugs answered** (`GET /maps/<slug>`, `/boards/<slug>`, `/boards/<slug>/notes`): a map with no
  json file (or one that does not parse) and a board with no row are the 404 Python raises, answered by the gateway itself
  instead of forwarded.
- **Session summary / transcript downloads** (`GET /sessions/<id>/summary.md`, `/transcript.md`, apis.rs): the text with
  [gmonly] stripped for a player, the sanitized file name, read-gated by the row's own world's sessions section; the
  no-content 404s in Python's words; a title beyond Python's ASCII file names stays Python's.
- **AI attachment background jobs** (edits.rs, ai.rs): `POST /api/ai/attachments/audio-jobs` (a recording stored under
  uploads/ai_attachments and a pending row, the job started right away), the chunk pair (32-hex upload ids, parts reassembled
  by .../complete), `GET .../audio-jobs/<id>` and the recent list - a GM always, a player only in a world that opened an AI
  surface, and a player never seeing anyone else's jobs; `purpose="attachment"` transcribes and is done (the runner's
  attachment branch, no summarization). A 403 in a world without either surface stays Python's (forwarded).
- **The character creation and edit forms** (pages.rs `characters_new`, idpages.rs `character_edit`): the wizard with the
  N&D default template (or the ?template_id= one - a custom mode template gets its own form page through the ported
  `tpl_fields_json` filter, now on the gateway's environment), a player at their character limit redirected as Python
  redirects; the edit form with the row's live JSON columns and the world's templates, a custom-mode character's edit a
  redirect to its page, a stranger 403.
- **The session page's featured-entity picker** (`GET /sessions/<id>/npc-candidates`, apis.rs): the world's entities by the
  picker's groups (NPCs split from subtype-PC write-ups), the real characters as "pc:<id>"; GM-only as Python's allowlist has it.
- **Hub keepsakes, places and handouts tabs** (hub.rs `keepsakes_tab` / `places_tab` / `handouts_tab`): what the character
  kept (newest first, the world's per-kind personal-file limits) with everything the viewer could still keep - shown handouts,
  the owner's private notes with [gmonly] stripped, the session log's player-visible media (`viewer_media` extracted into
  edits.rs); every page the world opens to a player with the character's pins; the shown pictures with their new flags.
- **Character reads and exports** (apis.rs): `GET /api/characters/<id>/vitals` (the live numbers with the sheet's effective
  maxima and the cleaned conditions, viewable by exactly who may view the sheet), `/sync` (the live-sync dict of a character
  the caller manages, of any world - Python checks no world here), `/advance` (the XP shop; a custom system's 400 keeps
  Python's wording) and `/ability-cards` (the feat cards with their pools); `GET /characters/<id>/export.json` (the import
  shape as `json.dumps(indent=2, ensure_ascii=False)` writes it, zero / empty fields omitted, the name defaulted) and
  `/export.md` (the sections file - a template's list fields expanded per item and resources reading their
  `{id}_current / {id}_max`, which `field_value_text` now speaks too); a name with a character beyond Python's ASCII file
  names stays Python's.
- **The site layout saved and reset** (`POST` / `DELETE /api/view-prefs/site`, edits.rs `view_pref_save` / `view_pref_reset`): the row
  written as Python's `json.dumps` writes it and the session re-signed with `{options, pins, at, uid}` in it (auth.rs `resign`), so the
  pages after it are gateway-served from the fresh layout; an unknown section is Python's 404 "Unknown section" on both verbs.
- **Studio TTS / STT preferences** (`POST /api/ai/unsloth/prefs`): ai_models.json written byte for byte as Python's
  `json.dumps(indent=2)` writes it (nd-render `py_dumps_indent`); Python reads that file afresh on every call, so the two never disagree.
- **An entity as markdown** (`GET /entity/<id>/download.md`, apis.rs `entity_download`): the same file and headers; a name beyond
  ASCII (Python's `isalnum` / `capitalize`) stays Python's.
- **Session Log list** (`GET /session-log`, pages.rs `session_log_list`): recap markers and the audio / picture / video marks by
  what the viewer may hear and see.
- **NPC talk page** (`GET /npc-talk`): the talkable entities the viewer may see, `?entity=` picking one; the 403 for a world closed
  to players' AI.
- **World JSON exports** (`GET /worlds/<id>/export`, `/export/entities/<kind>.json`, export.rs): the same bytes as
  `stream_json_array_download` writes (nd-render `py_dumps_indent_as`, `ensure_ascii=False`), images embedded; built whole rather
  than streamed.
- **Character sheets** (`/pages/sheets*`, charsheets.rs): list, page, sandboxed render and download, new / save / edit / delete,
  refusals included.
- **Tool pages and Code Assist** (`GET /image-gen`, `/imagestudio`, `/tools/code-assist`, devtools.rs; `POST /tools/code-assist/generate`
  and `GET /tools/code-assist/generate/<id>`): the source file picker (app/ and static/, pruned and capped as Python's walk), the path
  sandbox with its 400 / 404 messages, the job created on the AI assist engine, and the status route's unified diff - nd-render's
  `difflib` is CPython's SequenceMatcher (autojunk included), checked against 48 Python-made diffs. The assist job run now rejects
  empty input before asking for a backend, as `run_assist` does. Image Studio with the Studio key set and no SwarmUI address stays
  Python's (its redirect raises there).
- **Small JSON routes** (misc_apis.rs): `GET /health` (ND_BUILD), the Ollama presets (`GET/POST /api/ai/presets`, `DELETE
  /api/ai/presets/<label>`; ai_models.json byte for byte, options clamped as `_clamp_options` does, `num_ctx` capped by
  MAX_AUTO_NUM_CTX) and `GET /api/ai/world-summary` (the viewer's own audience tier).
- **Hub Sessions tab and share state** (`GET /api/characters/<id>/hub/sessions`, `GET /api/characters/<id>/share`): the share
  link now builds `request.base_url` the way uvicorn reads it (the Host as sent; the scheme from X-Forwarded-Proto when the gateway
  trusts its proxy), so the make-link route no longer declines behind TLS. Media items stored without a `uid` still decline (Python
  invents random ones).
- **NPC conversation history** (`GET` / `DELETE /api/npc-talk/<id>/history`).
- **Character hub log and notes tabs** (`GET /api/characters/<id>/hub/log`, `/hub/notes`, hub.rs): the change log with what can still
  be undone, the GM's private notes as excerpts with the thread link, the journal with its session labels.
- **Account page** (`GET /account`, account.rs) with its layout panel (the presets in Python's key order, from
  scripts/gen_rust_data.py), and the **two-step confirm** (`POST /account/2fa/setup`): a wrong code (the setup page again, 400), the
  right one (8 backup codes stored as sha256, shown once on the account page), the redirects.
  Also `POST /account/name` (its 400 page too) and `POST /account/tokens/new` (shown once; only the sha256 kept).
- **Two-step setup** (`GET /account/2fa/setup`, auth.rs `twofa_setup`, qr.rs): the pending secret kept in the session across
  reloads, and a QR code drawn module for module as Python's qrcode package draws it - its segments (`optimal_data_chunks`, minimum
  20), the smallest version at level M, and its own mask scoring (`lost_point`, format/version areas light while scoring). The PNG
  bytes differ; the parity rule compares decoded pixels (tests/test_gateway_golden.py) and module matrices for 40 URIs, versions
  6-14 (rust/nd-gateway/tests/qr.rs).
- **Job status polls** (apis.rs): `GET /api/media-rename/runs/<id>` (the results included, the "stored results were unreadable"
  fallback either column tripping, the audio / video / images edit-level 403, the author's display name or email prefix),
  `GET /api/sessions/ai/audio-jobs/<id>` (sessions.py's own smaller `_job_to_dict`; a job of any other purpose is the same 404 a
  missing one is), and `GET /api/ai/imagegen/player/jobs/<id>` (the gate first - a GM always may, anyone else needs the world's
  image-gen toggle, a missing world 403 there - then "wrong world" and "not mine" collapsing into one 404 for a player). Also
  `POST /logout` (Python has no such route: Starlette's method-not-allowed, answered without reading the body, lib.rs).

### What has to wait for the switch itself

Python keeps some saved settings in memory and reloads them only when its own handler saves them: the resource sizing
(`workers.apply`), the LLM URL / model / key / context overrides (`ai.set_llm_override`) and the Ollama tuning. A save written
by the gateway would leave Python running on the old values, so `POST /settings`, `/settings/system*` and `/settings/resources` stay
Python's until Python is switched off, and then move in one step.

The account routes that check the current password - `POST /account/password`, `/account/2fa/disable` and
`/account/2fa/backup-codes/regenerate` - count failed attempts in Python's memory (`_failed_password_changes`, a lockout after 5). A
gateway answer would not count toward Python's lockout, so they move at the switch, with the gateway's own counter.

Python-only libraries with no exact Rust twin (reportlab for PDF export, the PDF / HTML sheet readers behind the AI drafters) may stay
in a small sidecar, as the plan allows, if a port is not good enough.

- **Media rename apply / undo** (edits.rs): `POST /api/media-rename/apply` and `/undo` — clips and images renamed or cleared with every skip reason, the
  400 / 403 refusals, `MediaRenameLog` rows, a reviewed run's proposals forgotten, undo (once, and "renamed again since"). Python's session has
  `autoflush=False`, so a batch that clears the same image twice (two pending `MediaTitle` adds) crashes Python with a unique-constraint 500; the
  gateway's `TitleBook` emulates the deferred writes and declines that case rather than answering differently.

- **Full Backup restore** (restore.rs): `POST /admin/backup/restore` (GM only; the active world's name typed to confirm, 400s for a bad / empty zip, no
  world.db or manifest, a world.db that is not a database or has no `entities.aliases`; media staged first, world.db last, entries that would escape the
  staging folder skipped) and `POST /admin/backup/restore/cancel`. Duplicate zip entries and any unreadable entry go to Python. With `ND_PYTHON_FREE=1`
  the gateway also does `_apply_staged_restore` at boot (WAL folded in, the old database kept as `world.db.pre-restore-<stamp>`, uploads/ and maps/
  merged, an incomplete stage discarded); next to Python, Python still applies it at its own start.

- **Reset all layouts / delete an image job** (edits.rs): `DELETE /api/view-prefs` (every saved layout of the person gone, `{reset: n}`, site layout
  dropped from the session) and `DELETE /api/ai/imagegen/jobs/<id>` (a finished job's row, its pictures and previews - `_thumb`/`_display`, AVIF or
  WebP - removed after the commit unless a starred image keeps one; in progress = Python's 400; another world's or an unknown id the 404).
- **Player image-job delete** (edits.rs): `DELETE /api/ai/imagegen/player/jobs/<id>` shares the GM route's cleanup; the world's opt-in flag (403), someone else's or an ownerless job (404).
- **Home dashboard refusals** (edits.rs): quick-link / pinned-tile / hide-kind answer Python's 400s themselves: "Invalid link", "Invalid tile", "Section is full" (50 links), "Dashboard is full" (24 tiles), "No such tile", "Not a valid kind for this world".
- **World settings page and the sign-in redirect for /uploads** (idpages.rs, lib.rs): `GET /worlds/<id>/edit` (invites with their status / expiry, members with role and joined date, AI instruction files, the theme picker; app_data.json now carries `theme_presets_full` and the two preset groups) and `/uploads/...` without a session redirecting to `/login?next=` as Python's gate does (the gate now covers /uploads too). A fresh database is booted by the gateway only when it runs Python-free: next to Python only Python creates the schema (two processes creating it at once ended in "database is locked").
- **Local time** (nd-render pyvalue.rs `local_epoch` / `local_civil`, via the C library's mktime / localtime_r, which read TZ): where Python reads a naive datetime or the clock in the server's local time - `data-date` stamps (`datetime.timestamp()`), the backups list's `created_at`, the TTS clip name and recap-song description - the gateway now does too, instead of assuming UTC. `/api/backups` and `/api/live-jobs` no longer hand over to Python on a non-UTC TZ. Checked by running the shards with `TZ=Europe/Budapest` (all of shard 2's failures on a non-UTC host are gone).
- **TLS client** (net.rs, Cargo: hyper-rustls + rustls with ring): the gateway's outbound client speaks `https://` as well as `http://` - an Unsloth Studio (or any back end `ai::backend` reads) at an https address is now served by the gateway: its status routes, model lists, actions, chat / TTS / STT calls. Trust: the system CA store (the image's ca-certificates; `SSL_CERT_FILE` / `SSL_CERT_DIR` honoured, so a private CA or a self-signed Studio certificate works the same as for Python's httpx with `SSL_CERT_FILE`), the bundled web roots as a fallback when the store cannot be read. Tested against a stand-in Studio over TLS with a self-signed leaf certificate. Not ported: direct web fetches that are Python's own (King in Yellow inspirations, the legacy Ollama Hugging Face search) - those stay 501 without Python.
- **Video uploads, attach, and (without Python) GIF / AVIF pictures and PDF text** (edits.rs video block, imaging.rs, pdftext.rs):
  - `POST /video/upload`, `/video/upload/complete` (chunked), `/video/<id>/attach` and `/audio/<id>/attach`: the stored file goes through the same ladder as Python's `_finish_stored_file` with the same ffmpeg argument lists (the opt-in AV1 / Opus copy, MKV / AVI / TS ... remuxed - HEVC tagged `hvc1` - or transcoded to MP4, a poster frame at ~1 s, 480 px wide), so the rows and files match Python's; any failure stores the file as it was. Checked against Python on both servers (MP4, MKV, a file ffmpeg cannot read, chunked, a refused extension).
  - **Only with `ND_PYTHON_FREE`** (next to Python these stay Python's, which keeps byte-for-byte parity): a GIF / AVIF / animated picture is read through ffmpeg's first frame (`imaging::first_frame`; sizes by ffprobe) - uploaded pictures are kept as uploaded with a thumbnail from that frame (an animation is not flattened), a map picture's tile pyramid is cut from it, and a map page asking for a missing thumbnail has one made in the background (`nd_render::THUMB_QUEUE`) while the original shows once, as Python's `static_thumbs.request` does. PDF text (AI attachments, the rulebook a system draft starts from, notes imported from a PDF) is read with lopdf (`pdftext.rs`); its spacing can differ from pypdf's on some documents.
- **King in Yellow inspirations without Python** (kiy.rs): `GET /api/kiy/inspirations` fetches Wikipedia, DuckDuckGo, Open Library, Archive.org and the Project Gutenberg text over TLS in parallel, each source dropping out on its own, as `_fetch_kiy_inspirations` does (random passages, so not compared byte for byte; answered only with `ND_PYTHON_FREE`). Tested against a TLS stand-in through the `ND_TEST_HOOKS` + `ND_WEB_FETCH_BASE` hook.
- **AI character draft from an uploaded sheet** (ai_runners.rs `character_draft_start` / `character_draft_task` / `condense_sheet`, sheet_import.rs): `POST /api/characters/ai/start` with a `file` - a markdown / text file as it is, JSON pretty-printed (indent 1, `ensure_ascii=False`), a photo read by the model (the existing `parse_character_from_images` path), a PDF (lopdf) and an HTML page (a port of `html_to_sheet_text`: headings, lists, table rows, the VALUES of inputs / selects / textareas / checkboxes, scripts and styles dropped) - the sheet sized against the model's window (`sheet_budgets`, the Settings override `character_import_max_chars`, 3,000-60,000 characters), read in up to 8 parts condensed to notes (`_NOTES_SYSTEM`, the poll's `stage` / `part` / `parts`) when it does not fit, the truncation note, and every refusal Python makes (12 MB, a Word file, an unknown type, nothing to read). Python and the gateway are compared on the start's answer, every request sent to the model and the finished draft for text, JSON, a photo, a multi-part sheet and a failing part. The PDF and HTML readers answer only with `ND_PYTHON_FREE` (lopdf's spacing can differ from pypdf's); the HTML reader is checked against Python's own output on 21 recorded pages (`scripts/gen_sheet_html_cases.py` -> `sheet_import_cases.json`). Charsets other than UTF-8 / Latin-1 / Windows-1252 in an HTML page are Python's.
- **Paste (Ctrl+V) into picture drop zones** (static/js/file-dropzone.js; the gateway only serves the file, with its `?v=` hash as before): a picture on the clipboard - a screenshot, "Copy image" in a browser - pasted anywhere on a page goes to the drop zone it belongs to (the one holding the focus or under the cursor, else the page's only one), exactly as a drop would: the `data-dropzone` zones on 17 pages (entity / character / race / profession / home / world forms, the libraries, import, AI chat ...) and the hand-rolled ones (gallery album, map upload, map form, schematic background and props) through `ndRegisterPasteZone(zone, handler)`. Text pastes are never touched, JSON-only zones get no paste, a pasted screenshot is named `pasted-<date>-<time>.png`. This is browser code - no Rust involved. Tested in Chromium (tests/js/paste_zone.mjs, run by tests/test_paste_zone_js.py where node + playwright exist).

## Fix: character pages answered 501 Python-free when `stats_json` was posted compactly

`canonical_json` (edits.rs) accepted a stored JSON column only if re-dumping it with Python's `json.dumps` gave the identical text. A browser posts
`stats_json` without spaces (and raw non-ASCII), so `/characters` and `/characters/{id}` declined as soon as a character had stats; with Python behind
the gateway this was invisible (proxied), Python-free it was a 501. The guard now compares after dropping whitespace outside strings and writing
non-ASCII as `\uXXXX`; number spellings serde would change (1.0, 1E5, huge ints) still decline. Test:
`test_character_pages_with_compact_json_columns_are_pythons` (parity with Python, plus a Python-free gateway answering 200).

Follow-up: a hand-made character column (`stats_json` as a dict, `null` or plain text) no longer fails the page Python-free. The list columns read as
no entries (`list_col`, `stat_values`, the carry limit), and `/characters` leaves out a character it still cannot build instead of declining the
whole roster. With Python behind the gateway nothing changes: those requests still go to Python.

## Final state of the port (31 Oct 2026)

- Everything is on `main` (last code change `8594534`; suites and CI green, Python-free image published and checked on a fresh volume under `TZ=Europe/Budapest`).
- Odd stored data sweep: every JSON column that had rows in the test database (34 columns, nine odd values each: `null`, `{}`, `[]`, text, a number,
  a dict, a list of non-objects, `[null]`) was crawled against 148 pages Python-free; none turned a 200 into 501. The test database has no rows for
  entities, maps, sessions, combat, quests, parties, boards, albums or audio, so those tables were NOT exercised.
- Known and accepted: a GET for a row that does not exist answers 501 Python-free (Python: 404); the items under "Deliberately left" above.
- Remaining work is on the operator side: the copy-of-real-data upgrade test and a week of `ND_DECLINE_TRACE=1`. Fix what the trace shows, nothing else.

## Fix: AI Chat history (save / open / delete) was missing from the gateway

Only `GET /api/ai/sessions` (the list) was ported. Open (`GET /api/ai/sessions/<id>`), the save-on-every-turn `POST /api/ai/sessions` and `DELETE` went to
Python, so a Python-free image showed the history list but "Failed to load session ... d.messages is undefined" on a click, and silently saved nothing
(the page ignores a failed save). Now ported (apis.rs `ai_chat_session_get`, edits.rs `ai_chat_session_save` / `ai_chat_session_delete`): GM only,
messages written as pydantic's dump (role, content, attachments of kind / url / name / text, extras dropped), the title from the first user line (80
characters), an unknown or other-world id saved as a new row, a missing row 404. Test: `test_ai_chat_sessions_save_open_delete_are_pythons` (parity,
403s, 404s, and the same flow on a Python-free gateway). The crawl missed it because only parameterless GETs and the data fuzz without chat rows were run:
the next sweep should drive the pages' own fetch calls (`static/js` and templates) rather than the route list.

## Gap batch: routes the pages call that the gateway did not have (found by comparing every Python route with what the suite got the gateway to answer)

The route list was the wrong yardstick (it said "ported" for a prefix, and the list GET of chat history hid that open / save / delete were missing). The
better check is: every route the page JS or a template calls, against a Python-free gateway. Found and ported so far (all Rust, each with a parity test):
`POST /api/ai/status` (the AI dot every page polls; Studio back end), `POST /api/characters/roll` (the sheet's quick roller), `POST /api/ai/imagegen/star`
and `/unstar`, `POST /api/ai/models/add|remove|reset` (ai_models.json byte for byte), `POST /api/ai/rewrite` (the editor toolbar's AI rewrite),
`GET /api/npc-talk/<id>/export.md`. Tests: `test_ai_status_dot_on_studio_is_pythons`, `test_characters_roll_star_and_model_list_edits_are_pythons`,
the rewrite cases in `test_blocking_recap_and_facts_routes_are_pythons`, the export in `test_npc_history_is_pythons`.

Still Python-only (answer a generic 400 / 501 without it): imagegen tag-list download / activate / delete (`/api/ai/imagegen/tags/*`), `POST /api/ai/unsloth/update`,
King in Yellow `generate` and `plays`, `POST /api/ai/pull` and `GET /api/ai/test-chat` (legacy Ollama), `POST /api/worlds` (no page calls it).

## Sending pictures, sounds and video to the table (second screen and players' popup)

- **Players' popup (spotlight)**: "Send…" (the hover button on any picture, and the lightbox) opens a dialog for a title and a description; the players
  read them under the picture (`#lightbox-caption`, base.html). `POST /images/spotlight` takes an optional `label` (trimmed, 600 characters; none =
  the gallery's name). The server also accepts the copies a page shows (`x_thumb.webp`, `x_display.webp`, `?display=1`) as the original, and a picture
  the GM wrote into this world's own text (an HTML `<img>`, a sized markdown embed) - before, only gallery pictures, which is why a picture in an entity
  answered "not in this world's gallery". Python `gallery.resolve_sendable_image`, Rust `gallery::resolve_sendable_image`; tests in tests/test_gallery.py.
- **Second screen**: `POST /api/display/show` takes `kind: "audio"` and `"video"` (an address as safe as a picture's, a title, a description); the display
  window plays them (`#av-layer`, a click starts it when the browser refuses autoplay) and stops them when something else is shown. Hovering a `<video>` /
  `<audio>` on any page offers "Send…". tests/test_second_screen.py.
- **Video for the players**: the same popup takes a film (`POST /images/spotlight` with an `mp4` / `webm` / `m4v` / `mov` / `ogv` / `mkv` address: one of this world's video-library clips, or one written into its text). Players get a full-screen player (autoplay, controls, ✕) with the title and description under it, and it closes when the GM stops the spotlight; a film is not kept as a handout. Audio keeps "Now Playing".

## Fix: an entity with a rich-text (HTML) note answered 501 without Python

The entity page builds the AI panel's context from the entity's notes; a note stored as HTML went through Python's html2text, so the gateway declined the
whole page. Python-free it now uses its own plain-text reader (also in the AI chat's entity context and retrieval); next to Python nothing changes.


## rust-fork batch 0 (part 1)
- Every request the Python-free image cannot answer is logged as `DECLINE <method> <path>` (method and path only), so a real refusal can be found in `docker logs`.
- A detail page of a row that does not exist answers Python's 404 (`{"detail": "Not Found"}`) without Python (entity, handout, character, session, session-log,
  combat, quest, party, map, board) instead of "Not available here".
- `scripts/python_free_crawl_all.py`: opens every detail page of every list in a copy of your data and lists what answers 501, with the DECLINE lines.
- Fixed from its first run: `/entity/<id>/download.md` with an accented name, `/worlds/<id>/home/edit` (new page, parity-tested).

## Fork batches 0-4 and the move to `main` (Nov 2026)
`docs/FORK_STATUS.md` has the checklist. Ported since: King in Yellow plays (save, delete) and the generate stream, `POST /api/worlds`, `POST /api/ai/unsloth/update`, the image tag lists
(`tags.rs`, Rust-only image), the character `.pdf` export (`minipdf.rs`), the world Foundry export, the sheet template export, the home page editor; the image build's Python stage is replaced by
`nd-assets` (`assets.rs`). The Rust-only image now logs every refusal (`DECLINE`) and answers a missing row with Python's 404. `rust-fork` became `main` on 2026-11-02.
Every page footer, Settings and `/health` report the build and the mode (`nd_render::build_info` / `app/templating.py`).
