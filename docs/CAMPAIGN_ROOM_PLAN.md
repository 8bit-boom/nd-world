# Campaign Room and Campaign Summary: improvement plan

Written 2026-12-12 by the planner (Opus) for execution by Sonnet, item by item, without questions. Owner goal: "make the Campaign Room and the
Campaign Summary better" for a GM running a tabletop campaign, often from a phone, with Unsloth Studio models (Inkling 2 Mini / Qwen3.8 27B) on a 16 GB GPU and a
60-70k context window.

Read with: `CLAUDE.md` (Rust only, Rust tests for every route and behaviour, never live data), `docs/CAMPAIGN_ROOM.md`, `docs/ENTITY_HISTORY.md`,
`docs/CONTEXT_BUDGET.md`, `docs/MODEL_PROFILES.md`.

Line numbers below are from commit `c552213b` (branch `claude/github-repos-review-nett3f`). Find the code by the function name if lines have moved.

---

## 1. Findings (with evidence)

### 1.1 Real bugs

| # | Bug | Evidence | Fixed by |
|---|---|---|---|
| B1 | **The room breaks after a campaign is deleted elsewhere or the GM switches world.** The page loads `?c=` or the browser's `nd_campaign_id` (one key for every world). A campaign of another world, or one deleted on another device, answers 404 and the page shows only "⚠ No such campaign in this world": no board, an empty campaign switcher, no way out but editing the URL or clearing storage. Alt+P / right-click pinning (`campaign-pin.js`) posts to the same stale id and fails with "Could not pin it". | `static/js/session-room.js:126` (`CID = qs.get('c') \|\| store.get('nd_campaign_id')`), `:870` (one GET, error only says), `static/js/campaign-pin.js:35-37`; `rust/nd-gateway/src/session_room.rs:356-357` (`room_json` → `None` → 404 at `:598`) | CR-01 |
| B2 | **Editing a pin's label or note moves it to the end of its section.** The edit dialog always sends `section` (unchanged); the server gives the pin a new `sort` whenever `section` is present. | `session-room.js:696-700` (`modal(... fields incl. section ...)` → `api('POST', .../items/<id>, v)`); `session_room.rs:796-803` (`if let Some(s) = text("section") { let sort = next_sort(...) ... }`) | CR-02 |
| B3 | **Reorder, bulk add, bulk remove and duplicate run up to 1,000 autocommit statements each** (one fsync per row, not atomic: a crash half-way leaves half an arrangement). Reorder also does one membership query per id. | `session_room.rs:953-970` (Order: a `SELECT` per id, then an `UPDATE` per id, no transaction), `:863-876` (Bulk), `:883-885` (BulkDelete), `:675-680` (CampaignDup) | CR-03 |
| B4 | **A drag fails with a plain 400 whenever the room changed under the page** (another tab or device added a pin, or the Campaign Summary just pinned its note): "The arrangement must contain every item in this room". The page keeps its stale state; the GM has to reload. Section rename, A–Z and "Move" go through the same route. | `session_room.rs:946-951`; `campaign_summary.rs:933-938` (the job inserts a pin while the page may be dragging); `session-room.js:163-166` (`change` only says the error) | CR-03 |
| B5 | **Two summary starts at the same moment make two jobs for one campaign.** The "already running" check and the insert are separate statements with the slow `gather` between them; both requests run in `spawn_blocking` in parallel. Two jobs then share the partials table, and the first to finish deletes the partials of the other. | `campaign_summary.rs:958-965` (check), `:1001` (gather), `:1012-1013` (insert), `:768` (delete partials on success) | CR-04 |
| B6 | **Cancel during the save step leaves a saved summary marked "cancelled"** and its partials deleted (`save_result` commits before `run_job` writes `done … WHERE status='running'`, and the partials are deleted regardless). | `campaign_summary.rs:887-890`, `:764-769` | CR-04 |
| B7 | **Deleting a campaign while its summary runs leaves an orphan pin row** (the job's `save_result` inserts into `session_room_items` for a campaign id that no longer exists), plus orphan runs and a `campaign_summary_links` row. The campaign delete touches neither the job nor the summary tables. | `session_room.rs:653-664`; `campaign_summary.rs:931-938` | CR-05 |
| B8 | **A re-run overwrites the summary note's tags** with `campaign-summary` alone, dropping tags the GM added (they survive only in the revision). | `campaign_summary.rs:921-923` (`tags=?4` with `TAG`) | CR-06 |
| B9 | **The summary is still read by Workbench tools** although the docs say it is not a Workbench source: `search_entities` / `get_entity` (`run_read_tool`) and the agent's `world_pieces` read every entity without the tag filter the evidence corpus uses. AI output feeding AI input is the circularity the docs promise to avoid. | `world_workbench.rs:243`, `:250`, `world_workbench/agent.rs:388`; the filter exists only at `world_workbench.rs:1399`; `docs/CAMPAIGN_ROOM.md` §"The result" | CR-07 |
| B10 | **Every room request reads and parses every map JSON file once per map pin** (`maps::world_maps` scans the maps folder and parses all files; `resolve` calls it for each `map` pin, `exists` on add, and the summary's `read_pin` calls it again for the same pin). Every change answers with the whole room, so a room with 40 map pins and 60 map files parses 2,400 files per click. | `session_room.rs:246-253`, `:392-393`; `maps.rs:22-47`; `campaign_summary.rs:453-455` and `:492` | CR-09 |
| B11 | `localStorage` is used directly (not through the page's own `store` wrapper) at top level and in section collapse: a browser with blocked site storage throws at load and the page never starts. Collapse state is keyed by section name only, so "NPCs" folded in one campaign is folded in all. | `session-room.js:128`, `:141`, `:199`, `:210` (the wrapper is at `:124`) | CR-10 |
| B12 | The Markdown export does not escape titles: a title with `]`, `[` or `*` breaks the link syntax. | `session_room.rs:906` | CR-11 |
| B13 | The summary reads pins in raw `sort` order, not in the order the page shows them (by section). After edits (B2) or adds, sections interleave in the chunks, so a chunk mixes NPCs and Locations and one changed pin shifts every later chunk boundary. | `session_room.rs:181` (`ORDER BY sort, id`) vs `session-room.js:10-18` (`groupBySection`); `campaign_summary.rs:550-586` (`pack` greedy over the whole list) | CR-12 |
| B14 | When a campaign needs more than 150 chunks the **tail of the room is silently dropped** (only one line in "Not read"). At a 16,384-token window that is about 2M tokens (about 1,000 pins with long bodies); rare, but what is dropped is whatever happens to be last. | `campaign_summary.rs:793-797` | CR-20 |

### 1.2 Weaknesses that matter to a GM (not bugs)

* **Every re-run starts from nothing.** Partials are deleted on success (`campaign_summary.rs:768`) and at every new start (`:1006-1009`). With Inkling on a 16 GB card (experts on the CPU, about 20 tokens/s generation per Unsloth's T4 figure; prompt processing is the larger cost) a 55k-token chunk costs minutes; a campaign of a few hundred thousand tokens costs tens of minutes per run, even when one NPC changed. Keys also ignore the model and the prompt wording (`:807`), so after switching model a Continue would reuse another model's notes. → CR-13.
* **Notes are very short for very long chunks.** At a 64k window a chunk holds about 55k tokens (`budgets`, `:527-542`) but its notes get 700 tokens (standard): about 80:1. Small models drop names at that ratio, and long prompts hurt recall ("lost in the middle"). → CR-14, CR-15.
* **No trust aids.** The final text is asked to name sources in bold, but nothing checks that the named things exist, and nothing links them to the pins. → CR-16, CR-17.
* **No idea of cost before starting**: no estimate of chunks, reuse, time; no way to leave out a huge low-value pin; no ETA during the run (only elapsed, `campaign-summary.js:59-62`). → CR-18, CR-19, CR-20.
* **One output only** (overview). An NPC cheat sheet, an open-threads list or a secrets list would come from the same partials for the price of one final call once partials are kept. → CR-21.
* **The room has no search or filter of its own** (the search box only finds things to add, `session-room.js:833-844`), no "connected to this pin" view, no keyboard way to move a pin, undo only for one single delete and it loses the position (`:661-667`), no bulk-delete undo, no undo for a reorder.
* **No session-night flow in the room.** The header links to the newest session (`session_room.rs:370`); the session's prep checklist (`/api/sessions/{id}/prep/toggle|add`, `edits.rs:231-232`) and its featured entities (`game_sessions.npcs_json`) are one page away; there is no quick "what just happened" capture while playing. → CR-25, CR-26.
* **Only a page that stays open notices a finished summary** (`session-room.js:811-813`); there is no push server in the app (`static/js/nd-notify.js:1-4`). → CR-22 (background tab); a real push is an owner decision.

### 1.3 Checked and dropped (no evidence of a problem)

* **N+1 entity lookups in `resolve`**: one indexed `query_row` per pin is about 10-20 ms for 1,000 pins in SQLite; not worth batching. Only the map/project file reads (B10) matter.
* **The 1,000-pin and 30-campaign limits**: no sign they are reached; keep them.
* **Cockpit consistency**: the Cockpit's Campaign Room panel is the same page in an iframe (`cockpit.js:591`, `?cockpit=1`), so every room fix reaches it. Only the summary box is hidden there (`session-room.js:160`), by design.
* **Migration order**: the summary tables are made at start-up (`startup.rs:65`) before the sweep (`startup.rs:1830`) and again on every request (`campaign_summary.rs:116`); idempotent. Keep that pattern for every new table/column.
* **Leak guard / reasoning**: `ask` already strips leaked reasoning (`campaign_summary.rs:715`) and runs as "not thinking" through the profile layer; nothing to change.
* **Entity-relation-aware grouping inside sections** (putting an NPC next to its faction): sections already group by type, merges join cross-references, and the gain is unproven for the complexity. Dropped in favour of section-stable packing (CR-12).

### 1.4 What could not be verified in this planning session

* Nothing was run against a real Studio, Inkling or Qwen; all speed numbers are estimates from `docs/MODEL_PROFILES.md` sources.
* No cargo build or cargo test was run: the disk had **3.7 GB free** (`df -h`, with `rust/target` at 18 GB) and a test build could fill it. `docs/FORK_RUST_PORT_GUIDE.md:38` says a full gateway build is 3-4 minutes and the suites 15-20 minutes. Expect the first `cargo test -p nd-gateway --test <file>` to spend several minutes compiling and later ones 1-3 minutes. Integration tests run in process (`tests/common/mod.rs`), so they do **not** need `rust/target/release/nd-gateway`.
* The Node tests were run: `node --test rust/nd-gateway/tests/session_room.js rust/nd-gateway/tests/campaign_summary.js rust/nd-gateway/tests/campaign_pin.js rust/nd-gateway/tests/room_window.js`: 26 pass, under 1 s.
* No phone or screenshot check; the phone layout claims come from the code and `docs/CAMPAIGN_ROOM.md`.
* Whether every player surface hides the summary was checked only for the Workbench evidence preview (existing test). CR-08 adds the missing checks.

---

## 2. The phased plan

Each item: **Problem/evidence**, **Change**, **Tests**, **Verify**, **Risks/Rollback**, **Depends on**, and a `Status:` line the executor fills in.
Sizes: S = under an hour, M = a few hours, L = most of a session.

Common commands (run from `/home/user/nd-world` unless `cd rust` is shown):

```
# Node (fast)
node --test rust/nd-gateway/tests/session_room.js rust/nd-gateway/tests/campaign_summary.js rust/nd-gateway/tests/campaign_pin.js rust/nd-gateway/tests/room_window.js
# Rust, targeted (never the whole suite)
cd rust && cargo test -p nd-gateway --test session_room
cd rust && cargo test -p nd-gateway --test campaign_summary
cd rust && cargo test -p nd-gateway --lib campaign_summary::
cd rust && cargo test -p nd-gateway --lib session_room::
```

The mock Studio in `tests/campaign_summary.rs` (`studio_router`, lines 26-84) recognises steps by these exact phrases: chunk prompts contain `Below is PART `, the final prompt contains
`You are writing the CAMPAIGN SUMMARY`, and merges are everything else. **Keep those phrases in the prompts**, or update the mock in the same commit.

---

### Phase 1: bug fixes and safety/quality guards

### CR-01 The room and Alt+P survive a deleted or foreign campaign id (S)
Status: DONE 6155a5bb

**Problem/evidence:** B1.

**Change:**
* `static/js/session-room.js`:
  * Add a pure function to the `core` object: `campaignKey(world)` → `'nd_campaign_id:' + (world || '')` and `pickCampaign(qsValue, stored)` → the first positive integer of the two, else 0. Export both in `core` (line 111).
  * The world slug: read it from `document.documentElement.dataset.world` if base.html sets one (grep `data-world` / `data-gm` in `assets/templates/base.html`); if base.html has no world attribute, add `data-world="{{ world_slug }}"` only if the template context already has the slug (grep how `data-gm` is filled in `nd-render`/`pages.rs`); otherwise keep the old global key and rely on the 404 fallback below. Write which one you used in the commit message.
  * Initial load (line 870) and `loadCampaign`: on an error whose message is the 404 detail (make `api` attach `status` to the thrown Error: `const e = new Error(...); e.status = res.status; throw e;`), set `CID = 0`, remove the stored key, and GET `/api/campaign-room` again (the world's first campaign). Say "That campaign is gone; showing <name>." Only one retry.
  * Store the campaign under `campaignKey(room.world)` in `take()` (room JSON already carries `world`, `session_room.rs:369`); read the old global `nd_campaign_id` once as a fallback and then stop writing it.
* `static/js/campaign-pin.js`: read the same per-world key (same world source) with the global key as fallback; on a 404 from `/api/campaign-room/<cid>/items`, retry once with no cid (`/api/campaign-room/items`) and clear the stale key.

**Tests:**
* `rust/nd-gateway/tests/session_room.js`: `test('a stale or foreign campaign id falls back to the first campaign', ...)` asserting `pickCampaign('', '7') === 7`, `pickCampaign('x', '') === 0`, `pickCampaign('3', '7') === 3`, `campaignKey('yorm') === 'nd_campaign_id:yorm'`.
* `rust/nd-gateway/tests/campaign_pin.js`: if you add a pure helper for the retry URL (`itemsUrl(cid)` → `/api/campaign-room/<cid>/items` or `/api/campaign-room/items`), test it.
* `rust/nd-gateway/tests/session_room.rs`: new `#[tokio::test] async fn another_worlds_campaign_is_not_found_and_no_id_means_the_first_campaign()` (GET `/api/campaign-room/999999` → 404; GET `/api/campaign-room` → 200 with `campaign.id` equal to the first campaign). Reuse the setup of `the_gm_prepares_the_campaign_room` (copy its first ~40 lines into a small `async fn rig()` helper in the same file if you need it twice).

**Verify:** Node command above; `cd rust && cargo test -p nd-gateway --test session_room`.

**Risks/Rollback:** losing the remembered campaign once after upgrade (acceptable; the fallback reads the old key). Revert the commit to roll back.

**Depends on:** none.

### CR-02 Editing a pin keeps its place (S)
Status: DONE f024d8df

**Problem/evidence:** B2.

**Change:** `rust/nd-gateway/src/session_room.rs`, `Route::Update` (lines 796-803): read the pin's current section first (extend the `SELECT kind` at line 782 to `SELECT kind, section`); only when `clean_section(s)` differs from it, set `section` and `sort = next_sort`. When it is the same, change nothing. No JS change needed.

**Tests:** `tests/session_room.rs`: `async fn editing_a_pins_note_or_label_keeps_its_place()`: pin three entities into one section (A, B, C), POST `/api/campaign-room/<cid>/items/<A>` with `{label:"x", section:"<same>", note:"n"}`, assert the drawn order of titles is still A, B, C and that the label/note changed; then POST with a different section and assert A moved to that section.

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`.

**Risks/Rollback:** none known; revert.

**Depends on:** none.

### CR-03 Reorder and bulk changes are one transaction; a stale arrangement answers 409 with the current room (S-M)
Status: DONE 55d55971

**Problem/evidence:** B3, B4.

**Change:**
* `session_room.rs`:
  * `Route::Order` (924-972): load the room's ids once (`SELECT id FROM session_room_items WHERE game_session_id=?1 AND world_id=?2`) into a `HashSet`; if the sent ids are not exactly that set, answer **409** `{"ok": false, "conflict": true, "detail": "The room changed while you were arranging it. It has been reloaded: try again.", "room": <room_json>}` instead of the two 400s (keep the 400 for a malformed or repeated id). Then `BEGIN IMMEDIATE`, run the updates with one `prepare_cached` statement, `COMMIT` (rollback on error and answer 500 "Could not save").
  * `Route::Bulk` (863-876), `Route::BulkDelete` (883-885), `Route::CampaignDup` (675-680): wrap the loops in `BEGIN IMMEDIATE … COMMIT` (rollback on error). In Bulk compute `next_sort` once before the loop and increment locally.
  * Put the transaction pattern in one small helper `fn in_tx<T>(db: &Connection, f: impl FnOnce() -> Result<T, String>) -> Result<T, String>` (same shape as `campaign_summary.rs:915-950`).
* `static/js/session-room.js`, `change()` (163-166): when the thrown error has `status === 409` and the body has `room`, call `take(body.room)` and say the detail. To get the body, make `api` attach `data` to the Error (`e.data = data`).

**Tests:** `tests/session_room.rs`:
* `async fn a_stale_arrangement_is_refused_with_409_and_the_current_room()`: pin A, B; send an order with only A → status 409, `conflict == true`, `room.items` has 2 entries.
* `async fn reordering_and_bulk_removing_a_large_room_works_in_one_go()`: bulk-add 300 entities (create them with direct SQL inserts as the existing test does), reverse the order through `/order`, assert the first title is the old last; bulk-delete all ids → 0 items.

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`; Node command.

**Risks/Rollback:** a long `BEGIN IMMEDIATE` blocks other writers for its duration (milliseconds for 1,000 rows). Revert to roll back.

**Depends on:** none.

### CR-04 One summary job per campaign, guaranteed; a cancel during saving saves nothing (S)
Status: DONE 8d89b088

**Problem/evidence:** B5, B6.

**Change:** `rust/nd-gateway/src/campaign_summary.rs`:
* In `start` (955-1030): keep the early check (fast 409), then after `gather` do the second check and the insert inside `BEGIN IMMEDIATE … COMMIT`: inside the transaction re-read `latest(db, wid, cid)`; if it is `running` and `alive`, roll back and answer 409 (same text). Delete the partials (new-run case) inside the same transaction.
* In `save_result` (900-951): as the first statement inside the transaction, `SELECT status FROM campaign_summary_runs WHERE id=?` (pass the run id in as a new parameter); if it is not `running`, roll back and return `Err("gone")`. `run_job` already ignores `"gone"` (line 770). Pass `run` from `job_body` (line 890).
* In `run_job` (764-769): delete the partials only if the `UPDATE … status='done'` changed one row.

**Tests:** `tests/campaign_summary.rs`:
* `async fn two_starts_at_the_same_moment_make_one_job()`: set the mock's `hang` flag, fire two `POST …/summary` with `tokio::join!`, assert exactly one 200 and one 409, and `SELECT COUNT(*) FROM campaign_summary_runs WHERE status='running'` is 1. Cancel at the end.
* `async fn a_cancel_while_the_final_text_is_written_saves_nothing()`: add a `hang_final: Arc<AtomicBool>` to the mock `Studio` (final requests stream nothing until the reader leaves, like `hang`), start, wait until `phase == "writing"`, cancel, assert no entity tagged `campaign-summary` exists and the run is `cancelled` with `saved_chunks > 0`.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** gather stays outside the transaction (it is slow); only the check and insert are inside. Revert to roll back.

**Depends on:** none.

### CR-05 Deleting a campaign stops its summary and leaves nothing behind (S)
Status: DONE 20503b6d

**Problem/evidence:** B7.

**Change:**
* `campaign_summary.rs`: add `pub(crate) fn forget_campaign(db: &Connection, wid: i64, cid: i64)`: abort the running job of that campaign through the registry (`latest` + `key_of`, as `Route::Cancel` does at 138-146), mark the run `cancelled`, then `DELETE FROM campaign_summary_partials WHERE campaign_id=?`, `DELETE FROM campaign_summary_runs WHERE campaign_id=?`, `DELETE FROM campaign_summary_links WHERE campaign_id=?`. The summary **entity stays** (it is a note the GM may want; deleting a campaign "removes the pins, not the things").
* `session_room.rs`, `Route::CampaignDelete` (653-664): call `crate::campaign_summary::ensure_tables(&db)` and `forget_campaign` before deleting the items.
* `save_result`: inside the transaction, `SELECT 1 FROM campaigns WHERE id=?1 AND world_id=?2`; if missing, roll back and `Err("gone")`.

**Tests:** `tests/campaign_summary.rs`: `async fn deleting_a_campaign_stops_its_summary_and_leaves_no_orphan_rows()`: two campaigns, start a hanging summary in the second, delete it, assert `campaign_summary_runs`, `_partials`, `_links` have no row for it and `SELECT COUNT(*) FROM session_room_items WHERE game_session_id=<deleted>` is 0, and the mock's `closed` flag became true.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; `cd rust && cargo test -p nd-gateway --test session_room`.

**Risks/Rollback:** none known; revert.

**Depends on:** CR-04 (the `save_result` run check; do CR-04 first).

### CR-06 A re-run keeps the GM's own tags on the summary note (S)
Status: DONE 372053ca

**Problem/evidence:** B8.

**Change:** `campaign_summary.rs`, `save_result` (913-924): read the existing `tags` with the existing row; compute `merged = existing tags (comma list, trimmed, de-duplicated case-insensitively) + campaign-summary if missing`; use `merged` in both `record_change` and the `UPDATE`. Keep forcing `visible_to_players = 0` and the name.

**Tests:** `tests/campaign_summary.rs`: `async fn a_rerun_keeps_the_gms_own_tags()`: run once, set the entity's tags to `campaign-summary, prep, act 2` by SQL, run again, assert tags contain `prep`, `act 2` and `campaign-summary` once.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** none; revert.

**Depends on:** none.

### CR-07 The summary is not read by any Workbench tool (S)
Status: DONE 31836e77

**Problem/evidence:** B9.

**Change:**
* Add `pub(crate) const NOT_SUMMARY_SQL: &str = "(',' || replace(lower(COALESCE(tags,'')), ', ', ',') || ',') NOT LIKE '%,campaign-summary,%'";` in `campaign_summary.rs` and use it in `world_workbench.rs:1399` (replace the inline copy), `world_workbench.rs:243` (`search_entities`) and `world_workbench/agent.rs:388` (`world_pieces`). The expression matches both `lore, campaign-summary` and `lore,campaign-summary`; add both spellings to the test.
* `get_entity` by explicit id (`world_workbench.rs:250`) stays allowed (the GM may point at it on purpose); add a field `"ai_summary": true` to the result when the tag is present so the model is told it is AI-written.

**Tests:** `tests/campaign_summary.rs`: `async fn the_workbench_tools_and_agent_corpus_do_not_read_the_summary()`: after a done run, call the tool route the Workbench uses for read tools (find it: `grep -n "run_read_tool(&db" rust/nd-gateway/src/world_workbench.rs`, the HTTP handler around line 2300; build the request like `the_summary_is_not_a_workbench_source_and_not_in_a_players_evidence` does) with `search_entities` and query `Campaign Summary`: no result named "Campaign Summary"; and assert `world_pieces` (make it `pub(crate)` if needed and test it in a `#[cfg(test)]` unit test in `agent.rs` named `world_pieces_skip_the_campaign_summary`) has no line with the summary's id.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; `cd rust && cargo test -p nd-gateway --lib world_workbench::agent::`.

**Risks/Rollback:** a GM who wanted the agent to read the summary loses that; `get_entity` by id still works. Revert.

**Depends on:** none.

### CR-08 Secret-safety regression test: the summary and room never reach a player (S, tests first)
Status: DONE f0f6bf1d

**Problem/evidence:** the summary concentrates every GM-only secret of the campaign in one note. Only the Workbench evidence preview is tested today (`tests/campaign_summary.rs:534-554`).

**Change:** tests only; fix whatever fails (each fix must filter on `visible_to_players` / the existing permission helper of that route, never a special case for the tag unless the route has no visibility concept).

**Tests:** `tests/campaign_summary.rs`: `async fn a_player_never_sees_the_summary_or_the_room()`. Make a summary whose mock final text contains the marker `SECRET-MARKER-7`. With a player cookie (`common::add_user(&r.t, 7, "player@example.test", "player")`, then log in as in other tests: grep `common::login` usage) assert:
1. `GET /entity/<summary id>` is not 200 with the marker (403/404/redirect are all fine; assert the body does not contain the marker);
2. `GET /search?q=SECRET-MARKER-7` (find the real player search route: `grep -n "fn " rust/nd-gateway/src/search.rs | head`) does not contain the marker;
3. `GET /api/campaign-room`, `GET /api/campaign-room/<cid>/summary`, `GET /api/campaign-room/<cid>/export.md`, `GET /api/entity/<id>/revisions` are 401/403;
4. the player AI lore context (find the player retrieval entry point in `retrieval.rs`; if it has an HTTP route reachable by a player, call it with the marker as the query) does not contain the marker.
Write in the test's doc comment which surfaces were checked and which could not be reached from a test.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** none (tests). If a real leak is found, fix it in its own commit named `fix: <surface> showed GM-only entities to players`.

**Depends on:** none.

### CR-09 Map and Map Maker lookups are read once per request (S-M)
Status: DONE 87e15f52

**Problem/evidence:** B10.

**Change:**
* `session_room.rs`: add `pub(crate) struct Lookups<'a> { cfg: &'a Config, maps: std::cell::OnceCell<HashMap<String, Map<String, Value>>>, projects: std::cell::RefCell<HashMap<String, Option<Value>>> }` with `fn map(&self, db, wid, slug) -> Option<&Map<..>>` (fills `maps` once from `crate::maps::world_maps`) and `fn project(&self, id) -> Option<Value>` (memoises `entity_maps::project_manifest`).
* Change `resolve(db, cfg, wid, slug, it)` to `resolve(db, lk: &Lookups, wid, slug, it)`; `room_json` builds one `Lookups` and passes it to every `resolve`. Keep a thin `resolve_one(db, cfg, …)` wrapper if other modules call `resolve` (grep `room::resolve` / `session_room::resolve`).
* `campaign_summary.rs`: `gather` builds one `Lookups` and `read_pin` takes it for the `map` and `project` arms (453-470).

**Tests:**
* Unit test in `session_room.rs` `#[cfg(test)] mod tests`: `lookups_read_the_maps_folder_once` — create a temp `Config`-free test of `Lookups` by giving it a closure loader (make the loader injectable: `Lookups::with_loader(Box<dyn Fn() -> HashMap<..>>)`), call `map()` three times, assert the loader ran once.
* `tests/session_room.rs`: `async fn map_pins_still_resolve_to_their_names()`: write two map JSON files into the test maps folder (see how `maps_dir(cfg)` is chosen in `maps.rs`), pin both, assert titles and `/maps/<slug>` urls.

**Verify:** `cd rust && cargo test -p nd-gateway --lib session_room::`; `cd rust && cargo test -p nd-gateway --test session_room`; `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** signature change ripples to callers; the compiler lists them. Revert.

**Depends on:** none.

### CR-10 Browser state: no bare localStorage, collapse state per campaign (S)
Status: DONE c90b7467

**Problem/evidence:** B11.

**Change:** `static/js/session-room.js`: replace every `localStorage.getItem/setItem` outside the `store` object with `store.get/set` (lines 128, 141, 199, 210); make the collapse key `'nd_sr_collapsed:' + CID + ':' + name` (read the old `nd_sr_collapsed:campaign:<name>` as fallback once); `setAllCollapsed` (444) uses the same key function. Add a pure `collapseKey(cid, name)` to `core`.

**Tests:** `rust/nd-gateway/tests/session_room.js`:
* `test('collapse state is kept per campaign', ...)`: `collapseKey(3,'NPCs') !== collapseKey(4,'NPCs')`.
* `test('the script touches localStorage only through its wrapper', ...)`: read `static/js/session-room.js` as text (as the existing touch-query test does), strip the `store = { … }` line, assert no remaining `localStorage.`.

**Verify:** Node command.

**Risks/Rollback:** folded sections unfold once after the upgrade (fallback read prevents most). Revert.

**Depends on:** none.

### CR-11 Markdown export: escaped titles, gone pins marked (S)
Status: DONE 221fae8a

**Problem/evidence:** B12.

**Change:** `session_room.rs`, `Route::Export` (888-923): add `fn md_escape(s: &str) -> String` escaping `\ [ ] * _ ` and backtick and `<`; use it for titles and subtitles; for a pin with `missing == true` write `- ~~<title>~~ (gone)`. Filename: `campaign-room-<slugified campaign name>.md` (ASCII letters, digits, `-`; fallback `campaign-room.md`).

**Tests:** `tests/session_room.rs`: `async fn the_markdown_export_escapes_titles_and_marks_gone_pins()`: an entity named `Mara [the *gate*]`, a link pin with label `a]b`, an entity pinned then deleted by SQL; assert the export contains `Mara \[the \*gate\*\]`, `a\]b`, and `(gone)`; header `content-disposition` contains `campaign-room-`.

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`.

**Risks/Rollback:** none; revert.

**Depends on:** none.

---

### Phase 2: Campaign Summary

### CR-12 The summary reads pins in the page's order, packed per section with stable boundaries (S-M)
Status: DONE 261b50a0

**Problem/evidence:** B13.

**Change:** `campaign_summary.rs`:
* `gather` (486-512): after `room::items_of`, reorder the items like `groupBySection` in the page: sections in the order they first appear, items in sort order inside each section (stable). Put this in `fn drawn_order(items: Vec<room::Item>) -> Vec<room::Item>` and unit-test it.
* `pack` (550-586): a new section starts a new chunk when the current chunk is already more than half full (`used > budget / 2`); a section larger than one chunk is packed on its own. This keeps a change in one section from shifting the chunk boundaries of the sections before it, and keeps a chunk about one kind of thing. Keep the existing part-splitting for one oversized document.

**Tests:** unit tests in `campaign_summary.rs`:
* `pins_are_read_section_by_section_in_the_order_the_page_shows`: items with sections [NPCs(sort1), Locations(sort2), NPCs(sort3)] → order NPCs, NPCs, Locations.
* `a_change_in_a_later_section_leaves_the_earlier_chunks_unchanged`: pack docs of three sections, change the text of one doc in the third section, assert the chunks covering sections one and two are byte-identical.
* Keep `documents_are_packed_in_order_and_a_big_one_is_split` passing (adjust its expectation only if the new section rule legitimately changes it; say so in the commit).

**Verify:** `cd rust && cargo test -p nd-gateway --lib campaign_summary::`; `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** slightly more chunks (less packed). Revert.

**Depends on:** none (but CR-13 builds on it).

### CR-13 Incremental re-runs: unchanged parts reuse their saved notes (M)
Status: DONE e22994e1

**Problem/evidence:** §1.2 first bullet. The biggest speed win on a 16 GB GPU.

**Change:** `campaign_summary.rs`:
* Add `const PROMPT_VERSION: &str = "cs2";` and include it and the model name in every partial key: chunk key `sha(&["chunk", PROMPT_VERSION, &model, &p.detail, &p.focus, &p.lang_line, text])`, merge key likewise (line 807, 855). Get the model from `crate::ai::backend(&db.c()).map(|b| b.model).unwrap_or_default()` once in `job_body`; store it on the run (new column `model TEXT NOT NULL DEFAULT ''` on `campaign_summary_runs`, added in `ensure_tables` with a `PRAGMA table_info(campaign_summary_runs)` check then `ALTER TABLE … ADD COLUMN`, idempotent). A Continue reuses the stopped run's model value for the key.
* Stop deleting partials on success (line 768) and at a new start (1006-1009). Instead, after a successful run, delete the partials of this campaign whose key was **not used** by this run: collect every key looked up or saved in `job_body` into a `HashSet<String>` and run `DELETE FROM campaign_summary_partials WHERE campaign_id=?1 AND key NOT IN (…)` (use a temp table or chunks of 500 ids to stay within SQLite's parameter limit).
* A new start (not Continue) now also reuses matching partials. Keep `reused_chunks` counting; add `reused_merges` (new column, same ALTER pattern) and show it in `view`.
* Update the docs: `docs/CAMPAIGN_ROOM.md` §"How", §"The result" ("Partials … are deleted when the summary is saved" becomes "kept for the next run; the ones a run did not use are deleted"), and say that changing the model, detail level, focus or language re-reads everything.

**Tests:** `tests/campaign_summary.rs`:
* `async fn a_rerun_after_one_pin_changed_asks_the_model_only_for_that_part()`: pin entities in three sections sized so that there are at least three chunks (use `long_body` and a small `window` as `a_big_campaign_is_read_in_chunks_sized_to_the_window_and_merged_in_rounds` does), run to done, clear `seen`, change one entity body in the last section by SQL, run again: the number of chunk requests (`system.contains("Below is PART ")`) is 1, and `run.reused_chunks == total_chunks - 1`.
* `async fn changing_the_detail_level_reuses_nothing()`: second run with `detail: "short"` → `reused_chunks == 0`.
* `async fn unused_partials_are_pruned_after_a_run()`: after the second run, `SELECT COUNT(*) FROM campaign_summary_partials WHERE campaign_id=?` equals the number of chunks + merges of that run.
* Update `saved_partials_are_reused_after_an_interrupted_run` only if its counts change; it must still pass.
* Unit: `partial_keys_depend_on_the_text_and_the_choices` extended with the model and the version.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; `cd rust && cargo test -p nd-gateway --lib campaign_summary::`.

**Risks/Rollback:** partials now persist: storage is bounded by one run's chunks per campaign (each note is at most a few KB). Rolling back to the old binary is safe: the old code deletes partials itself and ignores the new columns.

**Depends on:** CR-12, CR-04.

### CR-14 Chunk size capped for small models; notes sized to their chunk (S)
Status: DONE 19b348b8

**Problem/evidence:** §1.2 second bullet.

**Change:** `campaign_summary.rs`, `budgets` (527-542): add `const MAX_CHUNK_IN: i64 = 16_384;` and cap `chunk_in` and `merge_in` at it. Make `chunk_out` proportional: `clamp(chunk_in * ratio, base_chunk, w / 6)` with ratio 1/12 (short), 1/8 (standard), 1/5 (detailed). Use the actual chunk's size when calling `ask` (line 816): `out = clamp(est(text) * ratio, 250, b.chunk_out)` so a small chunk is not asked for a long note. Document both numbers in `docs/CAMPAIGN_ROOM.md` §"How" and mark them as untested with a real model.

**Tests:** unit tests: `chunks_are_capped_for_a_big_window` (`budgets(65536, "standard", …).chunk_in <= 16384`), `notes_grow_with_the_detail_level_and_stay_within_a_sixth_of_the_window`. Integration: `a_big_campaign_is_read_in_chunks_sized_to_the_window_and_merged_in_rounds` must still pass.

**Verify:** `cd rust && cargo test -p nd-gateway --lib campaign_summary::`; `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** more chunks at big windows (more requests, but each prompt is shorter, so prompt processing time is about the same in total). Changing `MAX_CHUNK_IN` is a one-line rollback.

**Depends on:** none. Do it before CR-13's tests are finalised, or re-run CR-13's tests after it.

### CR-15 Prompt hardening for small models: names to keep, no dropped names in merges (S)
Status: DONE 2016ac12

**Problem/evidence:** small models drop names when compressing; the final index lists only titles (`campaign_summary.rs:826-835`); merges say "keep every name" but give no list.

**Change:** `campaign_summary.rs`:
* Chunk prompt (`chunk_system`, 629-631): append `NAMES IN THIS PART (keep each one exactly, with its [kind]): a, b, c` built from the `### <title> [<kind>]` headers in the chunk text (parse the rendered text; at most 80 names, then "and N more").
* Merge prompt (`merge_system`): append the union of the names found in the merged notes' bold text plus the titles of the chunks behind them (track which doc titles went into which chunk: keep a `Vec<Vec<String>>` parallel to `chunks`), and the rule "If you must shorten, shorten descriptions, never drop a name."
* Final index (826-835): include `Also called: <aliases>` when an entity has aliases (carry `aliases` on `Doc` from `read_pin`).
* Bump `PROMPT_VERSION` (CR-13) to `cs3`.
* Keep the phrases `Below is PART ` and `You are writing the CAMPAIGN SUMMARY` (the mock depends on them).

**Tests:** `tests/campaign_summary.rs`: `async fn each_chunk_and_merge_prompt_lists_the_names_it_must_keep()`: inspect `studio.seen`: every chunk system prompt contains `NAMES IN THIS PART` and the titles of its documents; a merge prompt contains `never drop a name`. Unit: `names_are_read_from_the_chunk_headers`.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; `cd rust && cargo test -p nd-gateway --lib campaign_summary::`.

**Risks/Rollback:** longer prompts (bounded to 80 names). Revert.

**Depends on:** CR-13 (for `PROMPT_VERSION`); if CR-13 is not done, add the constant here.

### CR-16 Quality guard: names in the summary that are not in the pinned text are flagged (M)
Status: DONE ad940fd2

**Problem/evidence:** §1.2 third bullet; RULES ask for no invention (`campaign_summary.rs:623`) but nothing checks.

**Change:** `campaign_summary.rs`:
* `fn named_things(markdown: &str) -> Vec<String>`: every `**bold**` span (2-80 chars, not a heading word list such as "Overview"), and the first cell of every table row except the header and separator rows.
* `fn unsupported(names: &[String], corpus_lower: &str) -> Vec<String>`: names whose whole lower-cased text (not single words of it) does not occur in the lower-cased concatenation of every `Doc.title`, `Doc.text`, aliases and relation names gathered. De-duplicate; at most 30.
* In `save_result`, when the list is not empty, append to the body after the AI footer: `\n\n_Check these names: they are not found in the pinned text (the AI may have invented or misspelt them): A, B._` and store the count on the run (new column `unsupported INTEGER NOT NULL DEFAULT 0`, same ALTER pattern) and return it in `view` as `unsupported` plus `unsupported_names` (JSON list, new column `unsupported_json`).
* `static/js/campaign-summary.js` `describe`: when `unsupported > 0` add `d.warning = n + ' name(s) to check'`; `session-room.js` `drawSummary` shows it as a line under the meta (class `sr-sum-warn`).

**Tests:**
* Unit: `bold_names_and_table_first_cells_are_found`, `names_found_in_the_pinned_text_are_not_flagged` (case-insensitive; "Iron Guild" present → not flagged; "Zorblax" → flagged).
* `tests/campaign_summary.rs`: `async fn a_name_the_pins_never_mention_is_flagged_in_the_note()`: add a `final_text: Arc<Mutex<Option<String>>>` override to the mock; final text mentions `**Zorblax**` and `**Iron Guild**` with "Iron Guild" pinned; assert the body contains `Check these names` and `Zorblax` but the check line does not contain `Iron Guild`; `run.unsupported == 1`.
* `rust/nd-gateway/tests/campaign_summary.js`: `test('a run with names to check says so', ...)`.

**Verify:** `cd rust && cargo test -p nd-gateway --lib campaign_summary::`; `cd rust && cargo test -p nd-gateway --test campaign_summary`; Node command.

**Risks/Rollback:** false positives for names the model legitimately translated (another language). The footer says "check", it never removes text. Revert.

**Depends on:** CR-15 (aliases on `Doc`).

### CR-17 The summary links what it names to the pinned pages (S)
Status: DONE 5f043aa3

**Problem/evidence:** "Cite the pinned things by name" (`final_system`, 643) gives bold text only; the GM cannot click through.

**Change:** `campaign_summary.rs`: `fn link_citations(markdown: &str, targets: &[(String, String)]) -> String` where targets are (title or alias, url) of every gathered doc with a page (`resolved["url"]`, carry `url` on `Doc`). Replace `**Title**` with `[**Title**](/entity/12)` when the bold text equals a target case-insensitively; at most the first 3 occurrences per target; never inside a code span, an existing link or a heading line. Run it on the final text before `save_result`. Links are site-relative paths only (they come from `resolve`, which builds them; never from model text).

**Tests:**
* Unit: `a_bold_name_of_a_pin_becomes_a_link` (`**Iron Guild**` → `[**Iron Guild**](/entity/7)`), `a_name_in_a_heading_or_link_is_left_alone`, `only_known_paths_are_linked` (a bold name with no target stays bold).
* `tests/campaign_summary.rs`: `async fn the_saved_summary_links_the_pins_it_names()`: the default mock final names **Iron Guild**; pin an entity "Iron Guild"; body contains `](/entity/<id>)`.
* Rendering: in the same test, `GET /entity/<summary id>` as the GM contains `href="/entity/<id>"`.

**Verify:** `cd rust && cargo test -p nd-gateway --lib campaign_summary::`; `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** revisions now hold linked text (harmless). Revert.

**Depends on:** CR-16 (shares the `Doc` fields); can be done alone if `url` is added here.

### CR-18 Estimate before starting: chunks, reuse, time, biggest pins, what changed since the last summary (M)
Status: DONE 7a6f23da

**Problem/evidence:** §1.2 fourth bullet.

**Change:**
* `campaign_summary.rs`: new route `GET /api/campaign-room/<cid>/summary/estimate?detail=&focus=&media=0|1&window=` (GM only, add to `Route` and `parse`). It runs `gather` + `pack` with the same `Params` derivation as `start` (factor the params code of `start`, lines 972-997, into `fn params_from(input, headers) -> Result<Params, Response>`), looks up which chunk keys already have a partial, and answers `{chunks, reusable_chunks, tokens_in, est_seconds, biggest: [{item_id, title, kind, tokens}] (top 10), changed_since_last: {since, pins_added, pins_removed, entities_changed: [{id, title, updated_at}] (max 20)}, too_many_chunks: bool}`. No model call, no writes.
  * `est_seconds`: from the last done run of this campaign, seconds per computed chunk = `(finished_at - created_at) / max(1, total_chunks - reused_chunks)` (needs nothing new); default 120 s per chunk when there is no history. Label it "rough".
  * `changed_since_last`: compare with the last `done` run: pins added = items with `created_at > run.created_at`; entities changed = pinned entities with `updated_at > run.finished_at` (entities store `updated_at` as a text stamp: compare with `strftime('%s', updated_at)`); pins removed = not computable without a snapshot: store the pin ids of a run (new column `pin_ids_json` on runs, same ALTER pattern, written at start) and diff.
* `session-room.js` `summaryDialog`: fetch the estimate when the dialog opens and when detail/media change (debounced 300 ms); show "N parts, M already done from the last run, about T" + "Changed since the last summary on <date>: …" + the biggest pins list. A pure `estimateText(est)` in `campaign-summary.js`.

**Tests:**
* `tests/campaign_summary.rs`: `async fn the_estimate_counts_parts_reuse_and_changes_without_calling_the_model()`: before any run: `reusable_chunks == 0`, no request in `seen`; after a done run and one entity changed: `reusable_chunks == chunks - 1`, `entities_changed` names it; a player gets 403.
* `rust/nd-gateway/tests/campaign_summary.js`: `test('the estimate reads as parts, reuse and a rough time', ...)`.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; Node command.

**Risks/Rollback:** `gather` on a big campaign takes a moment; the dialog shows "estimating…". Revert.

**Depends on:** CR-13 (reuse is only meaningful with kept partials).

### CR-19 ETA during the run (S)
Status: DONE ab8cde83

**Problem/evidence:** only elapsed time is shown (`campaign-summary.js:59-62`).

**Change:**
* `campaign_summary.rs`: record `computed_secs` (new column, sum of seconds spent in `ask` for chunks and merges this run) and `computed_steps`; `view` returns `eta` = remaining steps × (computed_secs / computed_steps) when `computed_steps >= 1`, plus a final-step allowance of 2× the average; `null` before the first step finishes. Remaining steps = `(total_chunks - done_chunks) + estimated merges (merge_total - merge_done, or ceil(partials / 4) before merging)`.
* `campaign-summary.js` `describe`: when running and `eta` is a number, add `' · about ' + elapsedText(eta) + ' left'` to `d.line`.

**Tests:** `rust/nd-gateway/tests/campaign_summary.js`: `test('a running job shows the time left when the server knows it', ...)` (with and without `eta`). `tests/campaign_summary.rs`: in `a_big_campaign_is_read_in_chunks_sized_to_the_window_and_merged_in_rounds` (or a new `async fn a_running_job_reports_an_eta_after_the_first_part()` with the hang flag after the first chunk), assert `eta` is a number once `done_chunks >= 1`.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; Node command.

**Risks/Rollback:** an inaccurate ETA when chunk sizes vary; it says "about". Revert.

**Depends on:** none.

### CR-20 Leave out chosen pins; never drop the room's tail silently (M)
Status: DONE 5294c742

**Problem/evidence:** B14, and no cost control.

**Change:** `campaign_summary.rs`:
* `start` accepts `exclude: [item ids]` (max 1,000 ints; stored on the run as `exclude_json`, new column; a Continue keeps it). `gather` skips those items and lists them as "left out by you" in `skipped`.
* Replace the tail truncation (793-797): when `pack` gives more than `MAX_CHUNKS`, lower the per-document cap (`MAX_DOC_CHARS`, now a parameter of `gather`/`read_pin`) step by step (24,000 → 12,000 → 6,000 → 3,000) and re-pack until it fits; record "Long texts were shortened to N characters each so that the whole room fits one run" in `skipped`. Only if it still does not fit at 3,000, refuse to start with 400 "This campaign is too big for one summary: leave out some pins (the estimate lists the biggest)". Never drop pins by position.
* `summaryDialog` (with CR-18): checkboxes on the "biggest pins" list fill `exclude`.

**Tests:** unit `documents_are_shortened_before_anything_is_dropped` (pure function `fit_to_chunks(docs, budget, max_chunks) -> (chunks, cap_used)`); `tests/campaign_summary.rs`: `async fn excluded_pins_are_not_sent_to_the_model()` (the excluded entity's unique word never appears in `seen`; skipped mentions it).

**Verify:** `cd rust && cargo test -p nd-gateway --lib campaign_summary::`; `cd rust && cargo test -p nd-gateway --test campaign_summary`.

**Risks/Rollback:** shortened bodies lose detail; the note says so. Revert.

**Depends on:** CR-18 for the UI part (the API part stands alone).

### CR-22 A finished summary is announced in a background tab (S)
Status: DONE c9da6ee3

**Problem/evidence:** §1.2 last bullet. A real push with the browser closed needs a push server (OWNER DECISION OD-5); this item only covers the open-but-hidden page.

**Change:** `session-room.js` `refreshSummary` (726-735): when the run goes from `running` to `done` or `error` and `document.hidden`, and `window.ndNotify && ndNotify.enabled()` (load `nd-notify-core.js` + `nd-notify.js` in `campaign_room.html` if not loaded; check first), show a notification "Campaign summary ready" / "Campaign summary failed" through the same `show` path (expose a `notify(title, body, tag)` in `nd-notify.js` if it has none). Also set `document.title` to `✓ Summary ready — Campaign Room` until the tab is visible again. Keep polling while hidden (it already does, at the browser's pace). Add a pure `CS.announce(prevStatus, run)` → `{title, body}` or null.

**Tests:** `rust/nd-gateway/tests/campaign_summary.js`: `test('only the change from running to done or error is announced', ...)`.

**Verify:** Node command.

**Risks/Rollback:** browsers throttle hidden-tab timers; the announcement can be late. Revert.

**Depends on:** none.

---

### Phase 3: Campaign Room

### CR-23 Find and filter inside the room; tidy gone pins (M)
Status: DONE 36a90966

**Problem/evidence:** with hundreds of pins the only navigation is scrolling and folding; there is no filter of what is pinned (`session-room.js:170-194`). Gone pins (`missing`) stay until removed one by one.

**Change:** `assets/templates/campaign_room.html` + `static/js/session-room.js`:
* A filter row above the board: a search input `#sr-filter` (placeholder "Filter the room…", `aria-label`), kind chips built from the kinds present (Entities, Maps, Quests, Notes …, plus "Gone (N)" when any pin is missing). Filter matches title, subtitle, note, section and label, case- and accent-insensitive (`normalize('NFD').replace(/\p{Diacritic}/gu,'')`).
* Pure functions in `core`: `filterItems(items, {q, kinds, gone})` and `normalizeText(s)`. `draw()` groups the filtered list; a section with no match is hidden; the count shows "3 of 12". Alt+1..9 numbers follow the filtered order. Drag is disabled while a filter is active (the arrangement must contain every item); say so in the card title.
* Keyboard: `f` (not while typing) focuses the filter; `Esc` in it clears it.
* Collapsed sections do not build their cards (render on expand) — a cheap speed-up for big rooms.
* "Gone (N)" chip, when active, shows a "Remove all gone pins" button using `/bulk-delete` with those ids (confirm first; undo from CR-27 if done).
* Filter text kept per campaign in `sessionStorage` through a try/catch wrapper (per-viewer convenience only).

**Tests:** `rust/nd-gateway/tests/session_room.js`: `test('the room filter matches title, note and section, ignores accents and case', ...)`, `test('kind chips and the gone filter narrow the list', ...)`, `test('numbers follow the filtered order', ...)` (uses `drawnOrder(filterItems(...))`).

**Verify:** Node command. Manual (if a browser is available): open `/campaign`, type in the filter.

**Risks/Rollback:** none server-side; revert.

**Depends on:** CR-10 (storage wrapper).

### CR-24 "Connected to this pin": relations, party members and links, one tap to pin (M)
Status: DONE 419fd29a

**Problem/evidence:** the GM cannot see from the room what an NPC is connected to; relations are only read by the summary (`campaign_summary.rs:383-389`).

**Change:**
* `session_room.rs`: route `GET /api/campaign-room/<cid>/items/<iid>/related` (GM only, add to `Route`/`parse_route`). For an `entity` pin: relations both ways from `entity_relations` (`relation`, other entity id/name/kind, direction), the parties that contain it (`parties.member_entity_ids_json` contains the id: filter in Rust after selecting the world's parties), quests whose `body` or `summary` mention the entity's name (case-insensitive `LIKE`, max 10). For a `party`: its members. For a `quest`: entities whose names appear in it (max 20, longest names first, only names of 3+ characters). Each result carries `{kind, ref, title, subtitle, url, pinned_item_id|null}`. At most 60 results. Other kinds answer an empty list.
* `session-room.js`: card ⋯ menu and the viewer bar get "🔗 Connected…" which opens a small panel (reuse the `.sr-modal` form style) listing the results with "Open" and "＋ Pin" (POST items with the room's default section) / "Pinned" state. Add `{ key: 'related', label: 'Connected…' }` to `cardMenuItems` for kinds entity, party and quest.

**Tests:** `tests/session_room.rs`: `async fn a_pin_shows_what_is_connected_to_it()`: entities Mara (npc) and Iron Guild (organization) with a relation `member of`, a quest mentioning "Mara", a party with Mara; pin Mara and Iron Guild; GET related for Mara's pin → contains Iron Guild with `pinned_item_id` set, the quest and the party with `pinned_item_id` null; another world's entity never appears (insert one in world 2 with a relation by SQL); a player gets 403. `rust/nd-gateway/tests/session_room.js`: extend the card-menu test: `related` is offered for an entity pin and not for a note.

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`; Node command.

**Risks/Rollback:** `LIKE` over quest bodies is a scan of the world's quests (small). Revert.

**Depends on:** none.

### CR-25 Tonight's session in the room: data and quick play log (M)
Status: DONE 48c8804b

**Problem/evidence:** §1.2 sixth bullet. The session data exists (`game_sessions.prep_json`, `npcs_json`, `summary`, `session_date`; prep routes `/api/sessions/{id}/prep/toggle|add` in `edits.rs:231-232`), but the room only links to the newest session.

**Change:**
* Data: `campaigns.session_id INTEGER` (nullable; added in `startup::ensure_session_room` with a `PRAGMA table_info(campaigns)` check and `ALTER TABLE campaigns ADD COLUMN session_id INTEGER`; idempotent; old binaries ignore it). Meaning: "the session this campaign is running tonight"; null = the world's newest session (today's behaviour, `current_session`). Sessions stay world-level (see OD-11).
* `session_room.rs`:
  * `POST /api/campaign-room/campaigns/<cid>` accepts `session_id` (an id of this world's `game_sessions`, or 0/null to clear); 400 for another world's session.
  * `GET /api/campaign-room/<cid>/tonight` → `{session: {id, num, title, date} | null, prep: [{task, done}], featured: [{entity_id, title, kind, pinned_item_id|null}] (from npcs_json, entity entries only, max 40), open_quests: [{id, title, status, pinned_item_id}] (pinned quests of this campaign whose status is not done/completed/failed, case-insensitive), log: {item_id|null, lines: [..last 20]}}`.
  * `POST /api/campaign-room/<cid>/log` `{text}` (1-500 chars after trim): appends `HH:MM text` (server local time from `orm::now_stamp`) as a new line to the campaign's play-log note pin for that session, creating it on first use: a `note` pin labelled `Play log — Session #<num>` (or `— <date>` with no number) in section `Tonight`. The note content limit is 4,000 characters (`session_room.rs:737`): raise it **for play-log notes only** to 20,000, or start `Play log — Session #N (2)` when full. Identify the log note by a new nullable column `session_room_items.log_session_id` (same ALTER pattern), not by its label.
  * GM only, world-checked; transactions for the append (read-modify-write in `BEGIN IMMEDIATE`).

**Tests:** `tests/session_room.rs`:
* `async fn tonight_shows_the_chosen_session_its_prep_and_featured_entities()`: two sessions; default = the newest; set `session_id` to the older; prep and featured come from it; `pinned_item_id` is set for a featured entity that is pinned; a session of another world is refused with 400.
* `async fn the_play_log_appends_timestamped_lines_to_one_note_per_session()`: two POSTs → one note pin with two lines; switching session → a second note; empty text → 400; a player → 403.
* `async fn the_campaigns_table_gets_its_session_column_once()`: call `startup::ensure_session_room` twice on the same database; no error; `PRAGMA table_info(campaigns)` lists `session_id` once.

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`.

**Risks/Rollback:** schema additions are additive and nullable; an older binary ignores them. The play log is a room note, not a session fact (OD-6). Revert the code; the columns can stay.

**Depends on:** CR-03 (transaction helper).

### CR-26 Tonight's session in the room: the strip (M)
Status: DONE eb3cf8ed

**Problem/evidence:** as CR-25; this is the page part.

**Change:** `campaign_room.html` + `session-room.js` (not shown in the Cockpit iframe, like the summary box):
* A collapsible "🎲 Tonight" strip under the header (`<section id="sr-tonight" aria-label="Tonight's session">`), open by default in **Run** mode, folded in Prepare mode (remember per campaign through `store`).
* Contents from `GET …/tonight`: the session (title, number, date) with a small "change…" select of the world's sessions (`room.sessions`, already sent) that POSTs `session_id`; the prep checklist with checkboxes calling the existing `POST /api/sessions/<id>/prep/toggle` `{index}` and an add box calling `/prep/add` `{task}` (check how those routes expect CSRF/headers: they are JSON routes in `edits.rs`; copy what the session page's script sends, `grep -n "prep/toggle" static/js/*.js`); featured entities as chips (tap = open in the viewer if pinned, else pin then open); open pinned quests as chips; the play log: a one-line input "What just happened?" (Enter sends to `…/log`), the last 5 lines under it, a link "open the log" (opens the note pin).
* Offline-ish: an unsent play-log line stays in the input and in `store` (`nd_sr_logdraft:<cid>`) until the POST succeeds; a failed send says "Not sent — kept here, press Enter to retry".
* Phone: 44 px targets, the strip scrolls horizontally for chips, no hover-only controls.
* Pure helpers in `core`: `tonightSummary(t)` (the one-line folded label, e.g. "Session #12 · 3 of 7 prep done · 5 log lines") and `prepProgress(prep)`.

**Tests:** `rust/nd-gateway/tests/session_room.js`: `test('the folded Tonight strip says the session, prep progress and log size', ...)`, `test('prep progress counts done items', ...)`.

**Verify:** Node command; `cd rust && cargo test -p nd-gateway --test session_room` (CR-25's routes).

**Risks/Rollback:** header space on a phone: the strip is folded by default in Prepare mode. Revert.

**Depends on:** CR-25.

### CR-27 Undo for removing several pins and for a reorder, with positions kept (M)
Status: DONE 233aba75

**Problem/evidence:** undo exists only for one removed pin and puts it back at the end (`session-room.js:661-667`); bulk remove (`:408`) and reorders have no undo.

**Change:**
* `session_room.rs`: route `POST /api/campaign-room/<cid>/items/restore` `{items: [{kind, ref, section, label, note, sort}]}` (max 1,000; the same validation as Add per item: kind known, `exists` for things, `link_ok` for links; notes get a fresh ref; things already pinned are skipped), inserted with their old `sort` values in one transaction (CR-03 helper); answers the room plus `restored: n`.
* `session-room.js`: `remove()` and the bulk Remove keep the full removed records (`kind, ref, section, label, note, sort` from `room.items`, which already carry `sort`, `session_room.rs:227`) and offer "Undo" in the status line for 30 s, calling `/items/restore`. Every `/order` change (drag, A–Z, section drag, rename, Move) remembers the previous `[{id, section}]` and offers "Undo" which posts it back (filtered to ids still present; if the server answers 409, say "The room changed; cannot undo").
* Pure helpers: `undoRecords(items, ids)` and `previousOrder(items)`.

**Tests:** `tests/session_room.rs`: `async fn removed_pins_come_back_in_their_places()`: pins A, B, C in one section; bulk-delete A and C; restore them with their records; drawn order is A, B, C; a note comes back with its text; restoring something of another world is skipped. `session_room.js`: `test('undo records keep what is needed to put pins back in place', ...)`.

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`; Node command.

**Risks/Rollback:** undo is per page (lost on reload), which is what the status line says. Revert.

**Depends on:** CR-03.

### CR-28 Keyboard reorder and accessibility fixes (S)
Status: DONE c873a666

**Problem/evidence:** pins can only be moved by mouse drag or by changing the section (which puts them at the end); the collapse buttons have no `aria-expanded`; ✏ and A–Z have only `title` (`session-room.js:205-221`).

**Change:** `session-room.js`:
* On a focused card: `Alt+ArrowUp` / `Alt+ArrowDown` moves it one place within its section (`Alt+Shift+Arrow` to the previous/next section's end), through `/order`; focus stays on the moved card after the redraw (re-focus by `data-id`). Pure `moveByStep(items, id, dir, acrossSections)` in `core`. Disabled while a filter is active (CR-23).
* Collapse buttons: `aria-expanded`, `aria-controls` (give the cards container an id). ✏ and A–Z: `aria-label` ("Rename section NPCs", "Sort section NPCs by name"). The status line already is `aria-live`.
* Document the keys in `docs/CAMPAIGN_ROOM.md` §Quick access and in the empty viewer hint in `campaign_room.html`.

**Tests:** `session_room.js`: `test('Alt+arrows move a card one place, and across sections with Shift', ...)` (first card up = no change; last card down with Shift moves to the next section's end).

**Verify:** Node command.

**Risks/Rollback:** `Alt+Arrow` is the browser's back/forward on some systems when focus is not in the page: only handle it when a card has focus and call `preventDefault`. Revert.

**Depends on:** CR-03 (409 handling).

### CR-21 Several summary kinds from the same notes: overview, open threads, NPC cheat sheet, secrets (M-L)
Status: DONE def97e7c

**Problem/evidence:** §1.2 fifth bullet. With CR-13 the chunk and merge notes are kept, so another kind costs one final call.

**Change:**
* `campaign_summary.rs`:
  * `const KINDS: [(&str, &str); 4] = [("overview", "Campaign Summary"), ("threads", "Open Threads"), ("npcs", "NPC Cheat Sheet"), ("secrets", "Secrets")]`. `start` accepts `kind` (default `overview`, 400 for an unknown one); stored on the run (new column `kind TEXT NOT NULL DEFAULT 'overview'`, ALTER pattern); a Continue keeps it.
  * The chunk and merge prompts and keys stay **kind-independent** (the notes already keep NPCs, quests, secrets and open questions), so all kinds share partials. Only `final_system` differs: one instruction block per kind with its own headings:
    * overview: as today;
    * threads: `## Active quests` (table: quest, status, next step, who is involved), `## Open threads and hooks`, `## Unresolved questions`;
    * npcs: one table row per named person: name, role/faction, where found, attitude, what they want, secret (GM-only), plus `## Others mentioned`;
    * secrets: `## Secrets by subject` (each with who knows it, if stated), `## What the players do not know yet`, `## Risks of revealing`.
    Every final prompt must still contain `You are writing the CAMPAIGN SUMMARY` for the mock (e.g. "You are writing the CAMPAIGN SUMMARY (open threads) …"), or update the mock in the same commit.
  * Save: a separate note per kind, named `<kind title> — <campaign>`, tag `campaign-summary` plus `campaign-summary-<kind>`; `campaign_summary_links` gets a `kind` column; the primary key stays `campaign_id` for `overview` rows: create a new table `campaign_summary_links2 (campaign_id, kind, world_id, entity_id, PRIMARY KEY (campaign_id, kind))`, copy the old rows as `overview` once (`INSERT OR IGNORE … SELECT`), and read/write only the new table. All kinds pin into the `Summaries` section.
  * One running job per campaign still (any kind).
  * All the other guards apply (CR-06, CR-16, CR-17). The secrets note is GM only like the others (it always was GM-only content).
* `session-room.js` `summaryDialog`: a "What to write" select with the four kinds; the box title uses the kind's name.
* Docs: `docs/CAMPAIGN_ROOM.md` §Campaign summary.

**Tests:** `tests/campaign_summary.rs`:
* `async fn an_npc_cheat_sheet_reuses_the_overviews_notes_and_makes_its_own_note()`: overview run to done; clear `seen`; run `kind: "npcs"` → no chunk request in `seen` (all reused), exactly one final request whose system prompt contains `NPC`; a second entity tagged `campaign-summary-npcs` exists, pinned once in Summaries; the overview note is unchanged.
* `async fn an_unknown_kind_is_refused()` → 400.
* `async fn the_old_link_table_is_carried_over()`: insert a row into the old `campaign_summary_links`, call `ensure_tables`, a re-run of overview updates that entity.

**Verify:** `cd rust && cargo test -p nd-gateway --test campaign_summary`; Node command.

**Risks/Rollback:** more notes in the Summaries section (one per kind the GM chooses to run). Rolling back to the old binary: it reads the old links table, which still holds the overview rows (the copy does not delete them; keep writing the overview link into both tables until a later cleanup).

**Depends on:** CR-13, CR-16, CR-17 (do them first; this item touches the same functions).

---

### Phase 4: polish

### CR-29 A printable run-sheet that is worth printing (S-M)
Status: DONE da4d6894

**Problem/evidence:** "Print the run-sheet" prints titles, subtitles and pin notes in two columns (`session-room.js:436-443`); nothing of tonight's session and no entity summaries beyond 90 characters.

**Change:** `session-room.js` `printRoom`: a print dialog with checkboxes: "Tonight's session (prep, featured, open quests, log)" (from CR-25's route), "Only the filtered pins" (CR-23), "Include each entity's summary" (fetch the full summaries through a new optional `?full=1` on `GET /api/campaign-room/<cid>` that adds `summary` (first 600 chars) to entity items; Rust change in `resolve`, only when asked). Print CSS: one column on narrow paper, section headings kept with their first item (`break-after: avoid`).

**Tests:** `tests/session_room.rs`: `async fn the_room_can_include_full_entity_summaries_when_asked()` (without `full` the item has no `summary`, with `full=1` it has it, capped at 600 chars). `session_room.js`: test the pure `printSections(room, opts)` builder (escapes HTML, honours the options).

**Verify:** `cd rust && cargo test -p nd-gateway --test session_room`; Node command.

**Risks/Rollback:** none; revert.

**Depends on:** CR-23, CR-25 (skip the corresponding checkbox if either is not done).

### CR-30 Docs and status (S)
Status: DONE cf44a833 (pass 1), c0331b12 (pass 2); run again at the end of pass 3

**Change:** update `docs/CAMPAIGN_ROOM.md` (every route, limit and behaviour changed above; the Summary API section with `estimate`, `kind`, `exclude`, `eta`, `unsupported`), `docs/FORK_STATUS.md` (one new paragraph at the end: what was done, the tests, "not verified against a real model / phone"), and `docs/API_REFERENCE.md` if it lists the campaign-room routes (grep). Mark this plan's items DONE/SKIPPED (the executor does this per item anyway; here check that nothing is left TODO without a reason).

**Tests:** none (docs).

**Verify:** `grep -n "campaign-room" docs/CAMPAIGN_ROOM.md docs/API_REFERENCE.md` lists every new route.

**Depends on:** run it at the end of each pass for that pass's items.

---

## 3. Execution rules for Sonnet

1. **Branch:** work only on `claude/github-repos-review-nett3f`. Start each pass with `git fetch origin claude/github-repos-review-nett3f && git merge --no-edit FETCH_HEAD`. Never commit to `main`, never force-push, never rewrite history.
2. **Order:** the items of your pass, in the order listed for the pass (section 5). Respect `Depends on`; if a dependency is not DONE, skip the item as `SKIPPED (dependency CR-xx not done)`.
3. **One item = one or more small code commits**, then **one separate "Plan status" commit** that edits only this file: change the item's `Status: TODO` to `Status: DONE <short hash of the last code commit>` or `Status: SKIPPED <one-line reason>`. Commit message of the status commit: `Plan status: CR-xx DONE` (or SKIPPED).
4. **Commit by explicit paths** (`git add <file> <file>`), never `git add -A` / `.`. Every commit message ends with the two trailer lines:
   ```
   Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>
   Claude-Session: https://claude.ai/code/session_01XGhTZnvWS9xughLAj7qqUW
   ```
   (Use the trailers your own session's system message gives if they differ.)
5. **Tests:** run only the targeted commands named in the item (plus the Node command after any JS change). Never run the whole `cargo test` suite (it exceeds the time limit). Before the first cargo build of a pass, run `df -h /` — if under 6 GB is free, run `cd rust && cargo clean -p nd-gateway` first and expect a longer first build. A test that cannot be made to pass after two honest attempts: revert that item's changes (`git checkout -- <files>` before committing, or `git revert <hash>` after), mark it SKIPPED with the failing test name, and move on.
6. **Rules from CLAUDE.md:** Rust only for server behaviour, no Python, no hybrid fallback; a Rust test for every new route and behaviour; templates under `assets/templates`, scripts under `static/js`; never touch the owner's live data (tests use temp databases only).
7. **GM-only everywhere:** every new route checks `di::actor_is_gm` like its neighbours and is world-scoped (`world_id = actor.world_id` in every query). Add a player-403 assertion to each new route's test.
8. **Schema changes:** only additive (new nullable or defaulted columns, new tables), idempotent (`CREATE TABLE IF NOT EXISTS`, `PRAGMA table_info` before `ALTER TABLE … ADD COLUMN`), in both the start-up path and the per-request `ensure_*` path.
9. **Never decide an OWNER DECISION** (section 4). If an item seems to need one, implement the safe default the item names, or SKIP it.
10. **Do not change** the mock-recognition phrases (`Below is PART `, `You are writing the CAMPAIGN SUMMARY`) without updating the mock in the same commit.
11. **Honesty:** in commit messages and docs, say what was not verified (real model, phone, real Studio).
12. Push after each status commit: `git push origin claude/github-repos-review-nett3f`.

---

## 4. OWNER DECISIONS (do not implement; the executor skips these)

| Id | Question | Planner's recommendation |
|---|---|---|
| OD-1 | Offer session summaries, session facts or unpinned open quests as **opt-in** summary sources? (Owner said earlier: not by default. The default stays off either way.) | Offer one checkbox "Also read the last N session summaries (GM only)", off by default; facts stay out. Needed for OD-2. |
| OD-2 | Add a **"Previously on…" recap** kind and **per-faction / per-location** summaries? The recap is weak without session summaries (OD-1); per-faction needs a picker and a filtered gather. | Recap only if OD-1 is yes; per-faction later, as a `focus_entity` parameter that limits the gather to that entity and its related pins (CR-24's route). |
| OD-3 | A **read-only player view** of selected pins (a "Handouts" campaign shown on the player side)? Risk: GM notes on pins, GM-only entities, GM-only notes and relations to secret entities. | If wanted: a separate per-pin `share` flag; the player view shows only the thing's player page (existing permission checks), never pin notes or labels, never notes pins; a test that a GM-only entity flagged by mistake is still hidden. |
| OD-4 | **Automatic re-summary** after a session ends, or on a schedule? There is no "session ended" event today. | Not now: CR-18 shows what changed and CR-13 makes a manual re-run cheap. |
| OD-5 | **Push notification with the browser closed** (Web Push: a VAPID key, a service-worker push handler, subscription storage)? | Only if the owner wants push for the whole app (turn alerts too); not for this feature alone. CR-22 covers an open tab. |
| OD-6 | Should the play log (CR-25) **also write GM-only session facts**, so recaps see them? | Keep it a room note (default in CR-25); add "Copy the log into this session's facts (GM only)" as a manual button later if wanted. |
| OD-7 | **Tags on pins** or a per-pin "tonight" flag, beyond sections? | Not needed: sections + the filter (CR-23) + the Tonight strip (CR-26) cover it. |
| OD-8 | Let the **final summary step think** (low effort) on Inkling/Qwen for quality, at the cost of time? | Offer an "Think while writing the final text" option, off by default, after a real-model comparison. |
| OD-9 | Should a re-run **remove per-player access grants** (`entity_access`) someone gave the summary note? Today only `visible_to_players` is forced to 0. | Yes, remove them on every save (the note is meant to be GM-only); needs the owner's yes because it deletes something a GM did on purpose. |
| OD-10 | Raise the 1,000-pin / 30-campaign limits? | No evidence of need; keep. |
| OD-11 | Should **sessions belong to a campaign** (data model), instead of the world? CR-25 only adds a "tonight's session" pointer per campaign. | Keep the pointer until the owner wants campaign-scoped session lists. |

---

## 5. The three Sonnet passes

Each pass is sized for one session (about 8-12 items; Phase 1 items are small). Run them in order; a pass starts by merging the branch (rule 1) and ends with CR-30 for its items.

**Pass 1 — bugs and guards (11 items + docs):** CR-01, CR-02, CR-03, CR-04, CR-05, CR-06, CR-07, CR-08, CR-09, CR-10, CR-11, then CR-30 (for these items).

**Pass 2 — Campaign Summary (9 items + docs):** CR-12, CR-14, CR-13, CR-15, CR-16, CR-17, CR-18, CR-19, CR-20, then CR-30 (for these items). (CR-14 comes before CR-13 so that CR-13's reuse tests are written against the final budgets.)

**Pass 3 — Campaign Room and the rest (9 items + docs):** CR-23, CR-24, CR-25, CR-26, CR-27, CR-28, CR-21, CR-22, CR-29, then CR-30 (final docs and FORK_STATUS paragraph).

If a pass runs out of time, stop after a status commit; the next pass starts with the first item still `TODO` in its own list and then the leftovers of the previous pass.
