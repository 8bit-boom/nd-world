# Entity history (revisions)

Every entity (NPC, location, organization, creature, item, event, note ...) keeps a **history of its older states**. GM only: no player route, page or
export reaches it. Code: `rust/nd-gateway/src/entity_history.rs`, `static/js/entity-history.js` (pure part tested by `tests/entity_history.js`); Rust tests
`tests/entity_history.rs` and `tests/campaign_summary.rs`.

## What is kept

When an entity's content actually changes, the **previous** state of the row is saved first, in the same database transaction as the write, in the table
`entity_revisions`: name, kind, subtype, folder, tags, aliases, roleplay personality, picture URL, summary, body, "visible to players", group access,
AI priority and custom fields (`TRACKED` in the code), plus `rev` (1, 2, 3 ... per entity, never reused), `source` (what made the change), `created_at`.
Not tracked, on purpose: `template_id` (bookkeeping), `media_images_json` (the Media tab's picture list; its files are not copied), the per-player access grants
(`entity_access`), notes, relations and map links. A restore therefore brings back what the page *says*, not who may see it person by person.

Rules, all in one place (`record_change` / `snapshot`):
* **No-op saves are skipped.** Saving the editor with identical content records nothing. An empty value, a missing value, `0` for a flag and `{}` for custom fields
  count as the same ("nothing"), so a form filling in a column's default is not a change.
* **Rapid saves coalesce.** Saves made by hand (the editor, inline edits, the text tools) share one revision while the newest revision has the same source and is
  under **60 seconds** old: the revision holds the state before the first of them. A Workbench change, a Campaign Summary run, an import, a bulk edit, an MCP call and a
  restore are single deliberate acts and always get their own revision.
* **Cap: 100 per entity.** The oldest are pruned; the newest is never pruned. Revision numbers keep counting up.
* **Size cap per revision:** a body is kept up to 400,000 characters, every other field up to 100,000. A longer text is cut and the revision is flagged
  `truncated`: it can be read but not restored (the restore answers 409).
* **Deleting an entity deletes its revisions** (a trigger on `entities`, so every delete path, a bulk delete, a world delete and plain SQL included). Decision: the
  history is part of the page, a deleted page keeps nothing GM-only behind.
* **Backups:** the table is inside `world.db`, which every backup copies wholesale (`VACUUM INTO`: the scheduled and manual snapshots, the pre-upgrade copy and the Full
  Backup zip), and a restore swaps in the whole file. A backup from before this feature has no table; it is made again at start-up and on first use.
* **Creating** an entity is not a revision (there is no previous state); the first change records what it was.

## Write paths

Every path that changes an entities row goes through the central helper. `orm::update` (the only way the gateway updates an entity in the app's own routes)
calls it for table `entities`; the places that write SQL by hand call it directly before their `UPDATE`.

| Write path | Source label | Recorded | Test |
|---|---|---|---|
| Entity editor form `POST /entity/<id>/edit` | Manual edit | yes | `the_table_is_made_at_start...`, `rapid_saves...`, `restore...` |
| Inline rename, subtype (card menu), alias, picture URL (`/api/entity/<id>/rename|field|alias|image`) | Manual edit | yes | `the_inline_edits_the_text_tools_and_the_bulk_tools...` |
| Text-format toolbar (`/api/entity/<id>/markup`) | Text formatting | yes (coalesces like a manual edit) | same |
| Media tab "collect" moving text into the tab (`/api/entity/<id>/media/collect`, writes body/summary) | Media collect | yes (same hook; not separately tested) | covered by the shared `orm::update` hook |
| Bulk tags / folder / visibility, folder rename (`/api/entities/bulk-*`, `/folders/rename`) | Bulk edit | yes | `the_inline_edits...` |
| Find and replace (`/api/bulk-edit/apply`) | Bulk edit | yes (direct call) | `rapid_saves...` |
| Group / player access applied by the editor (`apply_group_access`) | Manual edit (Bulk edit from the bulk route) | yes | covered by the editor and bulk tests |
| World JSON import over an existing entity (`/worlds/<id>/import`) | Import | yes | `importing_a_world_file...` |
| Image conversion rewriting an entity's picture URL (`importer.rs`) | Image conversion | yes (direct call) | not tested: needs a real image-conversion run |
| World Workbench change applied / undone (`world_workbench.rs`, raw SQL) | Workbench change / Workbench undo | yes (direct call) | `a_workbench_change_and_its_undo_record...` |
| Campaign Summary re-run | Campaign Summary | yes (direct call, never coalesced) | `tests/campaign_summary.rs` |
| MCP `update_entity` tool | MCP tool | yes | `the_mcp_update_tool_records...` |
| AI auto-tagging (`ai_runners.rs`) | AI assist | yes (same hook; needs a mock model run) | not tested separately |
| Restore from the history | Restore | yes, as a new revision | `restore_makes_a_new_revision...` |
| Creating (new, duplicate, translate-as-new, board / Workbench create, import of a new name) | none | no: nothing existed before | `deleting_an_entity_deletes_its_revisions` and every test start from a fresh entity with 0 revisions |
| `entity_media.rs` picture list, `template_id` clears (`entity_admin.rs` template delete) | none | no: not tracked columns | n/a |

The source label of a request is chosen from its route (`entity_history::source_for_route`, applied around the handler in `edits.rs`); code outside a request passes
its own.

## Routes (GM only: signed out 401, a player or GM-Assistant 403, another world's entity 404)

* `GET /api/entity/<id>/revisions`: `{entity: {id, name, updated_at}, count, max, revisions: [{rev, source, created_at, name, body_chars, truncated, change}]}`,
  newest first. `change` says how the state that *replaced* the revision differs from it, e.g. `body +120/-30 chars, tags changed`.
* `GET /api/entity/<id>/revisions/<rev>`: the full content (`fields`), `source`, `created_at`, `truncated`.
* `GET /api/entity/<id>/revisions/<rev>/diff?to=current|<rev2>`: a compact line diff per changed field: `{from, to, same, summary, changes: [{field, label,
  added, removed, lines: [{t: eq|add|del|gap, x, a, b | n}]}]}`. Changed lines with two lines of context, the rest folded into `gap`; at most 1,500 lines per field.
* `POST /api/entity/<id>/revisions/<rev>/restore` `{expected, force?}`: puts the revision's content back. The page as it is now is first saved as a **new revision**
  (source Restore), so nothing is lost and a restore can be undone with another restore. `expected` is the `updated_at` the client saw in the list; if the page changed
  since, the answer is **409** `{conflict: true, detail, current_updated_at}` and nothing is written, unless `force: true`. Missing `expected` without `force` is a 400.
  Restoring what the page already says answers `{changed: false}` and adds nothing. A truncated revision answers 409 (no `conflict` flag).
* `POST /api/entity/<id>/revisions/<rev>/delete`: removes that one revision (the page is untouched).

## The page

GMs see a **🕘 History** button with a count badge beside the editor on the entity page (and on the edit form). It opens a dialog: the list of older versions (time, source,
what changed), the diff of the picked one against the page as it is now (added lines green, removed red, unchanged far-away lines folded; each line also says
"added" / "removed" for screen readers), **Restore this version** and **Delete this version**, both with a confirmation step. A 409 offers *Restore anyway* or
*Reload the history*. On a phone the dialog is full screen and the list and the diff take turns ("← All versions"); every control is at least 44 px; `Esc` closes.
Unsaved edits typed into the open edit form are not part of the history.

## Campaign Summary

A re-run of ✨ Campaign summary updates the same entity and records the previous text as a revision with source **Campaign Summary**. The body no longer gets a
"## Previous summary (date)" section appended. A summary written by the older version, which already carries that section, is left exactly as it is until a re-run replaces
it; its whole old body (section included) is then the revision. The pin stays where it was made, in the **Summaries** section at the top of the room (`tests/campaign_summary.rs`:
`the_summary_pin_stays_at_the_top...`).

## Limits

* Edits made outside the gateway (a hand-run SQL `UPDATE`, a restored older database) are not recorded; deletes are (trigger).
* Two different sources never coalesce, so a manual save right after a Workbench change makes two revisions.
* The diff is line based: a one-word change in a long paragraph shows the whole paragraph as removed and added; the `change` summary counts only the characters between the common
  start and end of the two texts.
* Each revision stores full text (no delta), at most 100 per entity: a 400,000-character body with 100 revisions is about 40 MB.
