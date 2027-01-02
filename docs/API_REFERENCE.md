# API Reference

The HTTP routes of nd-world, grouped by feature area, plus the MCP server's tools. All of them are served by the Rust
gateway (`rust/nd-gateway`). The route list below is historical: it was written from the retired Python app's route
table (`app/main.py`, `app/routers/*.py`, `app/mcp_server.py`; 456 HTTP routes and 8 MCP tools at the time) and is no
longer checked by a test, so the Rust sources are the authority.

This is a reference for developers and AI agents working on the codebase, not
end-user documentation — see the [README](../README.md) for how to use the app
itself, and [AGENTS.md](../AGENTS.md) / [AI_ENTITY_GUIDE.md](AI_ENTITY_GUIDE.md) /
[AI_SCHEMATIC_GUIDE.md](AI_SCHEMATIC_GUIDE.md) for content-authoring conventions.

## Background AI tasks (`X-ND-Background: 1`)

Every AI task route (the allowlist is `TASK_PATH_PATTERNS` in `app/ai_background.py`: chat, generate, assist, TTS, the
session summaries / prep / recap song, NPC voice, transcribe, tactics, insights, tables, mystery boards, …) can be run
**in the background** by sending the header `X-ND-Background: 1`. The server answers `202 {"task_id", "status":
"running", "label"}` (also `X-ND-Task: <id>`) immediately, then runs the *same route* to completion on its own — through
the full app, as the same user and world — whether or not the client stays connected. The result is polled from
`GET /api/ai/tasks/{id}` and is exactly what the route would have returned inline (status code, content type, body;
errors are the route's own errors). Finished results are kept for an hour; tasks live in memory, so a server restart
drops them. **AI tasks run one at a time**, first come first served (`app/ai_queue.py`) — the 202+poll tasks, the durable job engines (audio/recap, chat, image, video) and the in-memory job runners all share one line, because two model jobs at once fight over the GPU. A task waiting its turn polls as `queued` with its `position` (1 = next); live streams (AI Chat, Ask AI, the NPC conversation) are not queued. A task holding the slot longer than `AI_QUEUE_MAX_HOLD_SECONDS` (default 7200) is cancelled so one hung call cannot freeze the line. Limits: 8 queued-or-running per user, 48 overall. Without the header nothing changes — API users, MCP and tests keep
the plain request/response contract. Browsers use `ndAiFetch` (`static/js/nd-ai-task.js`), a drop-in `fetch` that polls
and returns a real `Response`; an HTML form that starts a task carries `data-nd-ai-form`.

In the Rust gateway only `/api/ai/assist` (text operations) and the recap/facts routes of `ai::sync_ai` answer 202; other AI routes ignore the header and answer inline.

`POST /api/npc-talk/{id}/stream` is *detached*: the server finishes (and saves) the reply even if the reader leaves.

## Auth model

There is no per-route auth code sprinkled through the routers — a single
`@app.middleware("http")` function, `auth_gate` (`app/main.py`), is the entire
authorization boundary:

| Access level | Meaning |
|---|---|
| **Public** | No login required — reachable before authentication (`/login`, `/join/{code}`, `/health`, static/upload assets). |
| **Player** | Any logged-in account (GM or player) may call it. Reachable only because the route is explicitly listed in `_is_player_safe()` (`app/main.py`) — a table-driven allowlist, regression-tested by `tests/test_player_safe.py`. |
| **GM** | Requires `User.is_gm == True`. This is the **default** — any route not explicitly allowlisted in `_is_player_safe()` is GM-only automatically, including every brand-new route added without touching that function. Non-GM requests get a 403 (JSON for `/api/*`, an HTML page otherwise). |
| **GM / Assistant** | GMs always; plus a **GM-Assistant** — a non-GM whose `WorldMembership.role` in the active world is `"assistant"` (set by the GM from the world's Members table) — may call it. Governed by a second allowlist, `_is_assistant_safe()` (`app/main.py`), covering world **content** (entities/notes, sessions, calendar, tables, boards, maps/schematics, pages, gallery, audio/video, imports, and the AI content-drafters) while administration (Settings, `/worlds/*`, invites/members, backups, export, AI model/system management) stays GM-only. Assistants see exactly what players see — every visibility filter stays keyed on `is_gm`. That includes text: pages, lists, searches, previews, downloads, table rolls, the AI's context and the MCP read tools give everyone but the GM the words without `[gmonly]`, `[for=]`, unrevealed `[reveal=]` and `[redacted]` parts, and a search that only matches hidden words finds nothing. The exceptions are forms and round-trip files that save back what they show, for someone allowed to edit: an assistant's edit forms, and a character owner's own sheet form, sync and JSON / `.ndc` export. New routes are GM-only for assistants too unless deliberately added to `_is_assistant_safe()`; regression-tested by `tests/test_gm_assistant.py`. |
| **GM / Owner (own world)** | GMs always; plus a **World Owner** — a non-GM whose `WorldMembership.role` in the active world is `"owner"` — may call it, but *only* while that world is active. An Owner gets everything a GM-Assistant gets (folded into `_is_assistant_safe`'s content tier) **plus** the world administration a plain assistant is denied — settings/theme, invites, member management, private GM↔player notes, backup export/import, and deleting the world itself — via a third allowlist, `_is_owner_safe()` (`app/main.py`), matched against the caller's own owned `world_id` so it can never reach a *different* world. Instance-wide Settings (the shared AI backend/system config), every other world, and granting the `"owner"` role itself all stay GM-only regardless — `member_set_role` 403s an Owner who tries to mint a co-owner. Only a real GM can create an Owner (`/worlds/{world_id}/members/{user_id}/role`); an Owner can't self-promote or promote anyone else to it. |

A handful of routes carry their own extra checks inside the handler on top of this
(e.g. a player can only move *their own* schematic token, or edit *their own*
character) — those are called out inline below where relevant.

Most pages are also **world-scoped**: the active `World` is resolved from the
`active_world` cookie or a `?w=<slug>` query parameter (`app/deps.py`'s
`get_world_ctx`), and a GM only ever sees their own worlds while a player only sees
worlds they've been invited into (`WorldMembership`).

## Table of contents

- [Health & Static](#health--static)
- [Auth](#auth)
- [Account](#account)
- [Worlds](#worlds)
- [Home Page](#home-page)
- [Custom Kinds (Categories)](#custom-kinds-categories)
- [Entities](#entities)
- [Entity Field Templates](#entity-field-templates)
- [Characters](#characters)
- [Character Sheet Templates](#character-sheet-templates)
- [Races & Professions](#races--professions)
- [Quests](#quests)
- [Sessions & Session Log](#sessions--session-log)
- [Facts & Chronicler](#facts--chronicler)
- [Combat](#combat)
- [Dice](#dice)
- [Private Direct Interactions](#private-direct-interactions)
- [Parties](#parties)
- [Calendar](#calendar)
- [Session schedule](#session-schedule)
- [AI media rename](#ai-media-rename)
- [Maps](#maps)
- [Schematics](#schematics)
- [Investigation Boards](#investigation-boards)
- [King in Yellow & Dreamlands](#king-in-yellow--dreamlands)
- [Handouts](#handouts)
- [Audio Library](#audio-library)
- [Video Library](#video-library)
- [Gallery (Images)](#gallery-images)
- [Pages](#pages)
- [Random Tables](#random-tables)
- [Rules](#rules)
- [Search](#search)
- [Import / Export](#import--export)
- [AI — Chat & World-Building](#ai--chat--world-building)
- [AI — Image Generation](#ai--image-generation)
- [Background Jobs](#background-jobs)
- [Settings](#settings)
- [Admin & Uploads](#admin--uploads)
- [MCP Server](#mcp-server)

---

## Health & Static

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/health` | Public | Liveness probe — used by Docker/Compose healthchecks. Also reports `build`: the commit id the image was built from (`dev` outside a published image). |
| GET | `/uploads/{filepath}` | Member of the file's world, or GM | Serves an uploaded file (portraits, note/entity images, map images) from the `/data/uploads` volume. `?display=1` on a large picture returns its 1,600 px WebP display copy (made on first request) instead of the original. A file that belongs to a world is a 404 (`no-store`) for anyone without access to it; a file no world can be named for stays open to any signed-in person (README, "Who can see uploaded files"; `upload_access.rs`). Maps and chat uploads are `private, no-cache`, other files `private, max-age=31536000, immutable`. |
| GET | `/map-tiles/{key}/{z}/{tile}` | any signed-in user | `{tile}` is `{x}_{y}.webp`: one 256 px tile of a map picture's tile pyramid (`app/map_tiles.py`); the key carries the picture's fingerprint, so a tile never changes at its URL (`private, immutable`). 404 for a pyramid that is not finished. Only for those who may have the map's picture: the members of the map's world and the GM (the rule of `/uploads/`); anyone else gets 404. |

## Auth

`app/routers/auth.py`

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/login` | Public | Login form. |
| POST | `/login` | Public | Authenticates by email/password. If the account has two-step auth enabled (`User.totp_enabled`), stashes a pending marker in the session and redirects to `/login/2fa` instead of finishing login; otherwise sets the session cookie and redirects to `?next=`. |
| GET | `/login/2fa` | Public | Second-step form (code from an authenticator app or a backup code) — only reachable with a pending login from `/login`, `/api/login`, or `/join/{code}`; redirects to `/login` if nothing is pending. |
| POST | `/login/2fa` | Public | Verifies the TOTP/backup code for the pending login; on success sets the session cookie and redirects to the original `?next=` (or completes a pending invite redemption). Rate-limited per account (8 attempts / 5 min) via a process-local dict, same pattern as the password login lockout below. |
| POST | `/api/login` | Public | JSON login for non-browser clients (the NeonDragonsApp Android app) — same credential check, returns a JSON body instead of a redirect. Body may include `totp_code` (string). If the account has two-step auth enabled and `totp_code` is missing/incorrect, responds `401` with `{"ok": false, "requires_2fa": true, "detail": "..."}` instead of logging in — the client re-sends the same request with `totp_code` filled in (a TOTP code or a backup code). Same per-account rate limit as `/login/2fa`. |
| GET | `/logout` | Player | Clears the session and redirects to `/login`. |
| GET | `/join/{code}` | Public | Invite-redemption form for a `InviteCode` — lets a new player create an account (or log an existing one in) and joins them to the issuing world. |
| POST | `/join/{code}` | Public | Submits the join form: creates the account, redeems the invite, creates the `WorldMembership`. In "log an existing account in" mode, same two-step gate as `/login` — redirects to `/login/2fa` first if the account has it enabled, and the invite is redeemed only after the code is verified. |

## Account

`app/routers/account.py` — any logged-in user's own profile settings.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/account` | Player | Profile page: display name, password change, two-step auth, MCP access tokens. |
| POST | `/account/name` | Player | Updates the caller's own display name. |
| POST | `/account/password` | Player | Changes the caller's own password; bumps `User.session_version`, invalidating every other logged-in session for that account. |
| GET | `/account/2fa/setup` | Player | Starts two-step auth setup: generates a TOTP secret (stashed in the session, not saved yet) and renders a QR code (`app/totp.py`, rendered server-side as an inline data URI — no third-party call) plus the manual entry key. No-ops (redirects to `/account`) if already enabled. |
| POST | `/account/2fa/setup` | Player | Confirms setup with a code from the authenticator app; on success saves `User.totp_secret`/`totp_enabled=True` and 8 single-use backup codes (shown once, stored as sha256 hashes). |
| POST | `/account/2fa/disable` | Player | Turns off two-step auth for the caller's own account (requires re-entering the current password; rate-limited like `/account/password`). Clears the secret and backup codes. |
| POST | `/account/2fa/backup-codes/regenerate` | Player | Replaces the caller's backup codes with a fresh set of 8 (requires the current password); the old codes stop working immediately. |
| POST | `/account/tokens/new` | Player | Issues a new MCP bearer token (`ApiToken`) for the caller — the raw token is shown once at creation and only its sha256 hash is stored. |
| POST | `/account/tokens/{token_id}/revoke` | Player | Revokes (deletes) one of the caller's own MCP tokens. |
| POST | `/account/trusted-devices/{device_id}/revoke` | Player | Revokes one of the caller's own trusted devices, so two-step auth is re-required there on the next login. |

## Worlds

`app/main.py` — world creation/management, invites, membership, per-world private notes.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/worlds` | GM | List/manage all of the GM's worlds. |
| POST | `/worlds/new` | GM | Creates a new `World`. Optional `calendar_preset` (a key of `calendar_config.CALENDAR_PRESETS`: `earth_like`, `fantasy_classic`, `lunar_13x28`, `hunt_in_the_moonlight`) gives it that calendar from day one; unknown / blank keeps the generic one. |
| POST | `/worlds/{world_id}/delete` | GM / Owner (own world) | Deletes a world and every row/file it owns (entities, characters, maps, schematics, uploads, etc.) — irreversible. |
| GET | `/worlds/switch/{slug}` | Player | Sets the `active_world` cookie to this world and redirects to `?next=` (or `/`) — the world-switcher dropdown's target. |
| GET | `/worlds/{world_id}/edit` | GM / Owner (own world) | World settings form: name, accent color, font/font size (`World.font`/`World.font_size` — simple direct fields, no JSON needed), a link to the theme page, hero banner placement (off/home page/every page), party-visibility toggle, invites, members list, and the "Player World Access" checkboxes (`World.player_section_access_json` — which of Maps/Calendar/Quests/Parties/Random Tables players may read-only browse; see `deps.PLAYER_TOGGLEABLE_SECTIONS`). |
| POST | `/worlds/{world_id}/edit` | GM / Owner (own world) | Saves world settings. |
| POST | `/worlds/{world_id}/theme/import` | GM / Owner (own world) | Imports a visual theme from a JSON file or a `.ndtheme` / `.zip` bundle (multipart field `file`, told apart by content; a bundle up to 24 MiB) or pasted text (field `text`, used when no file is chosen); JSON up to 4 MiB, a UTF-8 BOM is fine; a fence, prose around one object, comments and trailing commas are accepted, a cut-off object or two objects are refused: the flat palette/font keys and, with `"v": 2`, a `hero` (emblem, title, subtitle, divider, wide), `backgrounds`, `ambience`, `shape`, `areas`, `kinds`, `ornaments`, `brand`, `surfaces`, `modes` and its `assets` (drawings, pictures and, with the form field `font_rights=1`, font files; stored as files under `uploads/themes/<world>/`). Everything is rebuilt from typed values; what cannot be used is dropped **and named**: a browser is sent back to the theme page, which lists the notes, a client that sends `Accept: application/json` gets `{ok, detail, notes:[{path, level, text}]}`. Broken JSON is a 400 with the line and column. A `"accent"` key is applied to `World.accent`. Every apply first saves the old look (see revert). See `docs/WORLD_THEMES.md` and `docs/world-theme-worm.json`. |
| GET | `/worlds/{world_id}/theme` | GM / Owner (own world) | The theme page: presets, import and paste (they make a draft), this person's draft with its notes and readability, a preview of the real pages (Home, Player home, an entry, Session room; desktop or phone width; Dark, Light or Contrast), Apply and Discard with "Applies to N people", export, clear and revert. |
| POST | `/worlds/{world_id}/theme/draft/import` | GM / Owner (own world) | As `/theme/import` (same checks, notes and limits), but the result is this person's **draft** for this world; the live theme is untouched. One draft per world and person. |
| POST | `/worlds/{world_id}/theme/draft/preset` | GM / Owner (own world) | A shipped preset (`preset`) as this person's draft. |
| POST | `/worlds/{world_id}/theme/draft/gallery` | GM / Owner (own world) | Form `look` (a ready-made look, see `GET …/theme/gallery/{look}.json`): it becomes this person's draft. 404 for an unknown look. |
| POST | `/worlds/{world_id}/theme/draft/describe` | GM / Owner (own world) | JSON `{description (1..2000), change?: another\|darker\|calmer\|stranger, fields?: the last answer's `fields`, draw?: true}`: the model set in Settings chooses from lists and the server builds the theme, which becomes this person's draft. `{ok, detail, notes, version, fields, cut}`; with `draw` it draws an SVG emblem instead: `{ok, drawn, detail}`. With `X-ND-Background: 1` it answers 202 with a task (stop: `DELETE /api/ai/tasks/{id}`, nothing is kept). 400 bad input, 403, 404, 502 when the model's answer names nothing usable, 503 with no model set up. |
| GET | `/worlds/{world_id}/theme/gallery/{look}.json` | GM / Owner (own world) | A ready-made look as a file to download (`chronicles-of-the-worm`, `illuminated-parchment`, `neon-rain`, `gaslight`, `the-quiet-deep`, `clear-table`). The files are `assets/themes/` (folder: `ND_THEMES_DIR`, else beside the templates). |
| POST | `/worlds/{world_id}/theme/draft/apply` | GM / Owner (own world) | The draft becomes the live theme (the old look is saved for revert). 409 when the live theme changed since the draft was made, unless `force=1`; 404 without a draft. |
| POST | `/worlds/{world_id}/theme/draft/discard` | GM / Owner (own world) | Forgets the draft and the pictures only it used. |
| GET | `/worlds/{world_id}/theme/editor.json` | GM / Owner (own world) | For the theme editor: this person's draft (or the live theme) as a theme document, stored files marked `{"type","stored":true}`, their addresses, and the lists of choices (drawings, frames, patterns, fonts, presets, the world's pictures, limits). 403/404 for others. |
| POST | `/worlds/{world_id}/theme/draft/save` | GM / Owner (own world) | JSON `{theme, font_rights}`: the editor's document becomes this person's draft, with the checks of `/theme/import`; an asset `{"stored": true}` keeps the file already held. `{ok, version, name, stale, contrast, assets, detail, notes}`; 400 `{ok:false, detail, notes}` when nothing can be used. Body up to 25 MiB. |
| POST | `/worlds/{world_id}/theme/clear` | GM / Owner (own world) | Removes the theme, reverting to the app's default look. The old look is saved first, and the accent the world had before its first theme is put back when the history knows it. |
| GET | `/worlds/{world_id}/theme/palette.json` | GM / Owner (own world) | With `seed` (a hex colour), `base` (`dark`/`light`) and `feel` (`muted`, `vivid`, `warm`, `cold`, `mono`): `{ok, palette}`, a readable palette made without AI. With `picture` (an `/uploads/…` address this world uses): `{ok, seeds}`, up to three colours of it; with `sample` (`rrggbb` per pixel, at most 64×64), the same from pixels the browser read. 400 for a bad value, 404 for a picture that is not this world's, 422 for one that cannot be read, 403/404 for others. |
| GET | `/worlds/{world_id}/theme/export.json` | GM / Owner (own world) | The theme as a file an import reads (accent included, pictures and drawings inline). 404 when the world has no theme; 413 over 4 MiB. |
| GET | `/worlds/{world_id}/theme/export.ndtheme` | GM / Owner (own world) | The live theme as a bundle: `theme.json`, `assets/…`, `LICENSES.txt`. 404 when the world has no theme; 413 when its files pass 24 MiB. |
| POST | `/worlds/{world_id}/theme/draft/copy` | GM / Owner (own world) | Form `from` (a world id): that world's theme, accent and files become this person's draft here. 403 for a world the person does not manage (or this world itself); 400 when it has no theme. |
| POST | `/worlds/{world_id}/theme/revert/{history_id}` | GM / Owner (own world) | Puts a saved look back (theme, accent and its pictures); the current look is saved first. The newest 10 are kept. A look of another world is a 404. |
| POST | `/worlds/{world_id}/mood` | GM / Owner / Assistant (own world) | Form `mood=<name>` (empty or `normal` for Normal) turns one of the theme's moods on and tells open pages. JSON `{ok, mood}` with `Accept: application/json`, else a redirect. 403 for a player, 404 for a mood the theme does not have. While a mood is on, `theme.css` also carries its colours. |
| GET | `/worlds/{world_id}/theme.css?v=<hash>` | any signed-in member of that world | The compiled style sheet of the world's v2 theme (emblem, hero height, title, subtitle, divider, backgrounds, ambience, shapes, areas and ornaments). a player's sheet leaves out the theme's `gm` surface, and the hash differs by role; `private, immutable` when `v` matches the current hash, `no-cache` otherwise; with `surface=display` or `surface=handout` the GM or an assistant gets the second screen's or the handouts' sheet (404 for a theme without `surfaces.display`, and for players); with `draft=1` a theme manager gets the sheet of their own draft (`no-store`), anyone else the live one; 404 for a world the person may not use or one without a theme. |
| POST | `/worlds/{world_id}/theme/preset` | GM / Owner (own world) | Applies one of the built-in theme presets (`preset` form field — a key from the bundled preset list (`nd-render` `app_data.json`)). Twelve generic genre presets: `dark_fantasy`, `high_fantasy`, `post_apocalypse`, `horror`, `pirate`, `sci_fi`, `fantasy_sci_fi`, `numenera`, `stalker`, `victorian`, `gothic`, `lovecraftian`. Four presets tied to this app's own bundled/companion rule systems: `asterion` (Game of Gods), `chronicles_of_the_worm`, `neon_dragons`, `hunt-in-the-moonlight` — `asterion` and `hunt-in-the-moonlight` match the built-in `SheetTemplate.slug` for the same game (`app/database.py`) so the theme and character-sheet system pair up (`chronicles_of_the_worm` and `neon_dragons` have no dedicated sheet template — both play on the same stats as the default N&D sheet). Same storage shape and effect as `/theme/import` with that preset's JSON, one click from the gallery on the theme page. Unknown key 404s. |
| POST | `/worlds/{world_id}/invites/new` | GM / Owner (own world) | Creates a new `InviteCode` (optionally time- or use-limited). |
| POST | `/worlds/{world_id}/invites/{invite_id}/revoke` | GM / Owner (own world) | Revokes an unused invite link. |
| POST | `/worlds/{world_id}/members/{user_id}/remove` | GM / Owner (own world) | Removes a player's `WorldMembership` from this world. |
| POST | `/worlds/{world_id}/members/{user_id}/role` | GM / Owner (own world)* | Sets a member's `WorldMembership.role` — `player` (default), `assistant` (GM-Assistant: player visibility, may create/edit world content via `_is_assistant_safe`), or `owner` (full GM-equivalent power scoped to this one world — content and administration — via `_is_owner_safe`; see the Auth model above). Unknown roles get a 400. *Granting `owner` itself is GM-only regardless of caller — an Owner may promote/demote `player`/`assistant` in their own world but can't mint a co-owner; the route 403s that specific attempt. |
| POST | `/worlds/{world_id}/members/{user_id}/reset-password` | GM / Owner (own world) | Generates a one-time temporary password for a locked-out player/assistant and re-renders the edit page with it shown exactly once (never emailed — this app has no outbound mail; the GM relays it out-of-band). Also bumps `User.session_version` and clears `TrustedDevice` rows for that account, same invalidation as the self-service `/account/password` change. See also the `GM_PASSWORD_RESET` env var (README.md → Environment Variables) for the GM's own account recovery. |
| POST | `/worlds/{world_id}/members/{user_id}/clear-2fa` | GM / Owner (own world) | Clears a member's TOTP enrollment, backup-code hashes, and trusted devices (and bumps `session_version`) — the recovery path for a player who lost their authenticator AND backup codes, where a password reset alone can't help since login still stalls at `/login/2fa`. The member then logs in with just their password and re-enrolls two-step from their account page. |
| GET | `/worlds/{world_id}/notes/{user_id}` | Player | A private GM↔player note thread — visible to the GM and that one player only. Entity names mentioned in a note are automatically wikilinked, same as entity bodies/notes (`rendering.autolink_entities`). |
| POST | `/worlds/{world_id}/notes/{user_id}/new` | GM / Owner (own world) | Posts a new private note to a player. |
| POST | `/worlds/{world_id}/notes/{user_id}/{note_id}/delete` | GM / Owner (own world) | Deletes a private note. |
| POST | `/folders/rename` | GM / Assistant | Renames (or clears, moving entities to Unfiled) a folder across all entities of a kind. |
| GET | `/worlds/{world_id}/export` | GM / Owner (own world) | Downloads a single-world JSON export (entities + embedded images). |
| POST | `/worlds/{world_id}/import` | GM / Owner (own world) | Imports a previously-exported world JSON, merging into this world. |
| POST | `/api/worlds` | GM | JSON API: creates a world (used by the NeonDragonsApp companion flow). |

## Home Page

`app/main.py` + `app/routers/home_content.py` — the customizable per-world landing page (stat tiles + GM-editable Quick Link sections).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/` | Player | World home page: entity-kind stat tiles with live counts, plus the GM's custom Quick Link sections. |
| GET | `/worlds/{world_id}/home/edit` | GM | Edit form for the home page's Quick Link sections. |
| POST | `/worlds/{world_id}/home/edit` | GM | Saves the full edited/reordered section list. |
| POST | `/api/worlds/{world_id}/home/quick-link` | GM | Appends one link to a section without going through the full edit form (used by "drag a nav tab onto the home page"). |
| POST | `/api/worlds/{world_id}/home/pinned-tile` | GM | Pins an entity/character as a highlighted tile on this world's home page. |
| POST | `/api/worlds/{world_id}/home/pinned-tile/remove` | GM | Removes a pinned home-page tile. |
| POST | `/api/worlds/{world_id}/home/hide-kind` | GM | Hides (or re-shows) one entity-kind stat tile on this world's home page. |

## Custom Kinds (Categories)

`app/routers/kinds_admin.py` — lets a GM define brand-new entity categories per world (e.g. "Vehicles") that behave like the 8 built-in kinds (nav tab, home stat tile, entity form option).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/worlds/{world_id}/kinds/edit` | GM | Management page: add/rename/reorder/delete custom kinds. |
| POST | `/worlds/{world_id}/kinds/edit` | GM | Saves the full edited/reordered custom-kind list (labels, icons, subtype suggestions). |
| POST | `/worlds/{world_id}/kinds/new` | GM | Adds one new custom kind (slugifies the label into a permanent `custom_*` id). |
| POST | `/worlds/{world_id}/kinds/{kind_id}/delete` | GM | Deletes a custom kind — blocked (400) while any entity still uses it. |

## Entities

`app/main.py` — the core lore content model: Characters, Locations, Organizations, Creatures, Events, Items, Feats, Notes, plus any GM-defined custom kind.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/kind/{kind}` | Player | Paginated/searchable list of entities of one kind, filtered to what the caller may see. |
| POST | `/api/table-settings/{kind}/save` | GM | Saves the table settings of one entry kind in the open world, `{"settings": {…}}`; `null` resets them. See docs/TABLE_VIEWS.md. |
| GET | `/kind/{kind}/download.zip` | Player* | Downloads every visible entity of a kind as one `.md` file per entity, zipped. GM always; a player only once the world's `players_can_download_entities` toggle is on. |
| GET | `/kind/{kind}/download-selected.zip` | Player* | Same, but only the checkbox-selected entities (bulk-action bar), via `?id=` query params. |
| GET | `/entity/{entity_id}` | Player | Entity detail page: body, notes, links to other entities, image gallery. Any other entity's name OR `Entity.aliases` (comma-separated alternate/short names, e.g. "Vosk, Edmund Vosk" for a full name of "Hunter Edmund Vosk, the Greyfather") mentioned in the body or a note is automatically wikilinked (`rendering.autolink_entities`) — no manual `[Name](url)` needed; only entities the current viewer can already see are eligible, and an entity never links to itself. `?as=player` (GM only; add `&player=ID` to see one player's `[for]` secrets) previews the content as a player gets it, GM-only text stripped. |
| GET | `/entity/{entity_id}/download.md` | Player* | Downloads the entity (body + visible notes) as a `.md` file. GM always; a player only once `players_can_download_entities` is on — independent of whether the entity itself is visible to them (`_entity_view_gate` still 404s a hidden/inaccessible entity first). |
| GET | `/api/entity/{entity_id}/preview` | Player | Hover-preview popup content (name/summary/image) for the base-template's link-hover feature. |
| GET | `/api/hover-preview/config` | Player | Instance-wide hover-preview timing/size settings (Settings > Options). |
| GET | `/new` | GM / Assistant | New-entity form (kind chosen via query param). |
| POST | `/new` | GM / Assistant | Creates an entity. |
| GET | `/entity/{entity_id}/edit` | GM / Assistant | Edit form. |
| POST | `/entity/{entity_id}/edit` | GM / Assistant | Saves entity edits (including per-player visibility overrides). |
| POST | `/entity/{entity_id}/delete` | GM / Assistant | Deletes an entity. |
| POST | `/entity/{entity_id}/duplicate` | GM / Assistant | Clones an entity (with a "copy" suffix on the name) as a starting point for variants. |
| POST | `/kind/{kind}/bulk-delete` | GM / Assistant | Deletes many entities of one kind at once (checkbox multi-select UI). |
| POST | `/api/entities/bulk-visibility` | GM | Sets `visible_to_players` (and, for "specific players" mode, the per-player access list) across a selected batch of entities in one call — Settings > Visibility tab. |
| POST | `/api/entities/bulk-folder` | GM / Assistant | Moves a selected batch of entities into a folder in one call (the list pages' bulk-action bar). |
| POST | `/api/entities/bulk-tags` | GM / Assistant | Adds or removes comma-separated tags on selected entities in the active world; `{entity_ids, tags, mode:"add"|"remove"}`. Tags are trimmed and case-insensitively deduplicated. |
| GET | `/api/entities/picker` | Player | Lightweight `{id, name, kind, folder}` listing for entity-picker UIs, filtered to what the caller may see. |
| POST | `/entity/{entity_id}/link/{target_id}` | GM / Assistant | Creates a bidirectional relationship link between two entities. |
| POST | `/entity/{entity_id}/unlink/{target_id}` | GM / Assistant | Removes a link. |
| POST | `/entity/{entity_id}/notes/new` | GM / Assistant | Adds a note to an entity — independently hideable from the entity's own visibility. |
| POST | `/entity/{entity_id}/notes/import` | GM / Assistant | Imports a note from an uploaded file — `.md`/`.txt`/`.pdf` become plain text, `.html`/`.htm` convert to markdown (or stay sanitized HTML with "preserve original formatting"), images become an embedded note. |
| POST | `/entity/{entity_id}/notes/{note_id}/toggle` | GM / Assistant | Toggles a note's `visible_to_players` flag. |
| POST | `/entity/{entity_id}/notes/{note_id}/delete` | GM / Assistant | Deletes a note. |
| POST | `/entity/{entity_id}/notes/{note_id}/edit` | GM / Assistant | Edits a note's content/visibility — reopens it in the same data-fmt textarea used to create it, so an embedded image can be resized after the fact via the toolbar's Resize control. |
| POST | `/api/upload-image` | GM / Assistant | Uploads an image and returns its URL — backs the rich-text formatting toolbar's image button on GM-only fields (entity body/notes). |
| POST | `/api/upload-media` | GM / Assistant | Superset of `/api/upload-image` — also accepts audio/video (browser-native containers only). Backs the same toolbar's media button/drag-drop/clipboard-paste; response is `{url, kind}` where `kind` is `image`/`audio`/`video`. |
| POST | `/api/entity/{entity_id}/markup` | GM | Marks up text selected on the read view (`field` body/summary/note, `action` gmonly/spoiler/mark/underline/bold/italic/strike/`color:#rrggbb`/`for:ID[,ID]`/`reveal:YYYY-MM-DD[THH:MM]` (UTC)/`unwrap:<tag>`/`imgsize:PCT` (resize the `index`-th picture whose address is `snippet`; 10-300, 100 clears the size)/`replace` (+`replacement`)/`restore` (+`previous`,`expected`), `text`+`before`+`after`; unwrap: `index`+`snippet`). The selection is located in the markdown; 422 `{error}` when it is ambiguous or cannot be placed (nothing is saved). The 200 reply carries `undo:{previous,expected}`. |
| GET | `/api/entity/{entity_id}/revisions` | GM | The entity's history, newest first: `{entity:{id,name,updated_at}, count, max, revisions:[{rev, source, created_at, name, body_chars, truncated, change}]}`. See `docs/ENTITY_HISTORY.md`. |
| GET | `/api/entity/{entity_id}/revisions/{rev}` | GM | One revision's full content (`fields`), `source`, `created_at`, `truncated`. |
| GET | `/api/entity/{entity_id}/revisions/{rev}/diff` | GM | Compact line diff of the revision against the page (`?to=current`, default) or another revision (`?to=<rev>`): `{from, to, same, summary, changes:[{field,label,added,removed,lines:[{t,x,a,b|n}]}]}`. |
| POST | `/api/entity/{entity_id}/revisions/{rev}/restore` | GM | `{expected, force?}`: restores that revision as a NEW revision (the current state is saved first). 409 `{conflict:true}` when `updated_at` is not `expected`, unless `force`; 409 for a cut-short revision; 400 without `expected`. |
| POST | `/api/entity/{entity_id}/revisions/{rev}/delete` | GM | Removes one revision (the page is untouched). |
| POST | `/api/entity/{entity_id}/rename` | GM / Assistant | Renames an entity (`name`; whitespace collapsed, max 256). 422 when empty or unchanged; 404 outside the active world. Returns `{ok, id, name, old}` - Undo is another rename back to `old`. |
| POST | `/api/entity/{entity_id}/field` | GM / Assistant | `{field: "subtype", value}` - changes ONE simple field without the form (today only `subtype`; blank clears it). Reply `{ok, id, field, value, old}` so the caller can Undo with another call; 422 for any other field. Used by the entity list's board view (drag a card to another column). |
| POST | `/api/entity/{entity_id}/alias` | GM | Adds one alternate name (`alias`) to the entity (422 when it is the name or already there). |
| POST | `/api/entity/{entity_id}/send-to-player` | GM | Sends a read-view selection (`field`, `note_id`, `text`, `before`, `after`) to one player (`user_id`) as a private note. Text comes from the source with GM-only parts removed; 422 when nothing is left. |
| GET | `/api/world-players` | GM | The active world's players (`id`, `name`). |
| POST | `/api/ai/rewrite` | GM | Rewrites a selection (`text`, `style` shorter/longer/creepier/simpler/grammar or `instruction`) and returns `{text}` as a preview; writes nothing. |
| POST | `/api/entity/{entity_id}/image` | GM / Assistant | Sets an entity's portrait directly from a URL (Image Studio's "Set as portrait"/"Attach" flow) without the full edit form. |
| GET | `/api/entity/{entity_id}/media` | GM / Assistant | The entity page's Media tab: `pictures` (`uid`, `url`, `caption`, `visible_to_players` - the pictures kept on the entity), `audio` and `video` (the library clips that belong to it), `max_pictures` (100), and `library` - what the picker may add from this world (pictures, audio, video; an assistant is offered only what players may see). The entity must be in the active world (404). |
| POST | `/api/entity/{entity_id}/media/upload` | GM / Assistant | Multipart `file` (a picture, audio or video file - the extension decides; `kind` settles .webm), `name?`, `visible_to_players?`. A picture is kept on the entity (in the gallery's uploads, so it shows there as used by the entity), audio and video become library clips that belong to the entity. 400 at 100 pictures or the library's own maximum - checked before the file is written. Returns the state plus `kind` and `item`. |
| POST | `/api/entity/{entity_id}/media/upload/chunk` | GM / Assistant | One part (`upload_id`, `chunk_index`, `file`) of a big file for the upload above - sent in parts because a reverse proxy may cap one request. |
| POST | `/api/entity/{entity_id}/media/upload/complete` | GM / Assistant | Puts the parts together and adds the file exactly like `/media/upload`: `upload_id`, `filename`, `total_chunks` + the optional `name`, `kind`, `visible_to_players`. |
| POST | `/api/entity/{entity_id}/media/attach` | GM / Assistant | JSON `{kind: "image", url}` (one of this world's images - kept on the entity, hidden from players unless `visible_to_players` is true) or `{kind: "audio"\|"video", id}` (or `url`: the clip's file address), `visible_to_players?` - the clip belongs to this entity from now on (a clip is on one entity at a time). 404 for another world's picture or clip. Touching a clip also needs the Audio / Video section's edit level. |
| POST | `/api/entity/{entity_id}/media/{kind}/{ref}/visibility` | GM / Assistant | JSON `{visible_to_players: bool}` for `image` (`ref` = the picture's `uid`; its own switch) or `audio`/`video` (`ref` = clip id; the library's switch). 404 for an item that is not on this entity. |
| POST | `/api/entity/{entity_id}/media/{kind}/{ref}/rename` | GM / Assistant | `{name}` - a picture's caption (may be emptied) or a clip's own name (never empty; 400). Returns the state. |
| POST | `/api/entity/{entity_id}/media/{kind}/{ref}/remove` | GM / Assistant | Takes the item off the entity: a picture is only unlinked (its file stays in the gallery), audio and video stay in their libraries, no longer belonging to it. |

## Entity Field Templates

`app/main.py` — structured custom fields/stat blocks layered on top of an entity's free-text body.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/entity-templates` | GM | List of Field Templates. |
| GET | `/entity-templates/new` | GM | New-template form. |
| POST | `/entity-templates/new` | GM | Creates a Field Template (fields: text/number/textarea/dropdown/repeatable list). |
| GET | `/entity-templates/{tpl_id}/edit` | GM | Edit form. |
| POST | `/entity-templates/{tpl_id}/edit` | GM | Saves template edits. |
| POST | `/entity-templates/{tpl_id}/delete` | GM | Deletes a template. |

## Characters

`app/routers/characters.py` — Player Character sheets, the N&D creation wizard, and the sync API used by the NeonDragonsApp Android app.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/characters/ai-new` | GM / Player | The player's AI character creator: how-to guide, prompt + sheet-import form (thinking + world-RAG on by default), draft review whose Apply posts to the existing create route. Optional `?template_id=` preselects a game system; a **Game system** picker (Neon & Dragons or any custom system visible to the world) decides what the AI fills. |
| POST | `/api/characters/ai/start` | GM / Player | Starts an AI character draft — from a prompt (create mode) and/or an uploaded sheet (PDF/HTML/HTM/MD/TXT/JSON/image import; images via the vision transcriber; an HTML sheet is read as text with its form-field values — see `html_to_sheet_text`). Grounded in the world's rules; draft-then-apply, nothing is written. Returns `{job_id, status, source_chars, source_limit, source_parts, source_truncated, source_unread_chars}` — a sheet that fits the model's context window (sized automatically: bigger window = more at once; `source_limit` is the characters read in one go, overridable in Settings → System as `character_import_max_chars`, 2,000–60,000) goes to the draft prompt as it is (`source_parts` 0); a longer one is **read in parts** — each part condensed into notes by the model, then the character is built from the notes — and only a sheet beyond 8 parts is cut (`source_truncated`, `source_unread_chars`; the model is told too). `GET /api/characters/ai/{job_id}` while running adds `stage` (`reading`|`building`), `part`, `parts`. Optional form field `template_id` = a custom-mode sheet template visible to the world (else 400 "Pick one of the listed systems"): the model then gets that system's rules digest and field catalogue and returns values by field id, which are sanitised (known ids only, select values must be real options, numbers clamped, resources stored as `{id}_current/_max`); the draft carries `sheet_template_id`, `custom_fields`, `preview` instead of N&D stats. |
| GET | `/api/characters/ai/{job_id}` | GM / Player | Polls the draft job (starter or GM only): running (elapsed), done (`draft`), or error. |
| POST | `/api/characters/{pc_id}/analyze` | Owner / GM | Starts a local-AI review of this character's sheet (form: `focus` = `overview` \| `rules` \| `next_steps`, `think`, `use_rag`). Grounded in the world's rules; for a non-GM caller the `:::gm` rule blocks are stripped from the prompt and world-lore RAG is forced off. Read-only — advice only, nothing on the sheet changes. Only the character's owner or a GM may call it (anyone else gets 404); players are rate-limited (3 s cooldown); a repeat click joins the running job. Returns `{job_id}`. |
| GET | `/api/characters/{pc_id}/analyze/{job_id}` | Owner / GM | Polls an analysis job (the caller who started it, or a GM): `{status: running, elapsed}` \| `{status: error, error}` \| `{status: done, focus, result: {verdict, strengths[], issues[{severity: error\|warn\|note, text}], suggestions[]}}`. |
| GET | `/characters` | Player | List of characters in the active world (a player sees the roster read-only if the GM enabled party visibility; always sees their own). |
| GET | `/characters/new` | Player | The guided Race → Profession → Stats → Feats → Equipment creation wizard. |
| GET | `/api/characters/catalog` | Player | Race/profession/feat/equipment catalog JSON that powers the wizard frontend. |
| POST | `/api/characters/upload-image` | Player | Image upload for the shared rich-text toolbar on player-writable character fields (reuses the portrait-upload pipeline). |
| POST | `/api/characters/upload-media` | Player | Player-reachable equivalent of `/api/upload-media` — also accepts audio/video for the backstory/notes fields' toolbar. |
| POST | `/characters/new` | Player | Submits the finished wizard, creating a `PlayerCharacter`. A player is limited to the world's `max_characters_per_player` (default 1; GM-set on the world's Edit page) — 400 past it. |
| GET | `/characters/{pc_id}` | Player | Character sheet — stats, HP/Shock/PP/MP tracking, equipment, feats. For the character's **owner** it is also the player's hub: a tab bar (Sheet / Journey / Quests & goals / Notes & journal / Known world / Schedule, deep-linkable as `#hub-<tab>`) over the sheet, on both the native and custom sheet layouts. Anyone else viewing the sheet (GM, party-mates) gets the plain sheet. A global GM looking at someone else's character gets the same tab bar read-only (no Notes & journal tab, no claiming, banner naming the owning player). The Sheet tab itself is split into pages by a strip under the header (native sheet: Overview / Feats & gear / Story / Dice; custom sheets: `sheet_systems.sheet_pages` — per-system groups for Hunt in the Moonlight and Asterion, one page per section for any other template with 4+ sections, sections nobody placed on a "More" page) plus an **All** view; the last page is remembered per character, and printing/PDF shows everything. |
| POST | `/characters/{pc_id}/owner` | GM | Links (or unlinks) a `PlayerCharacter` to a connected player's account. |
| GET | `/characters/{pc_id}/edit` | Player | Edit form (own character, or any if GM). |
| POST | `/characters/{pc_id}/edit` | Player | Saves character edits. |
| POST | `/characters/{pc_id}/delete` | Player | Deletes a character. |
| GET | `/characters/{pc_id}/export.ndc` | Player | Downloads a `.ndc` file — the interchange format also used by NeonDragonsApp and NeonDragonsEditor. 400 for a character on a custom sheet — `.ndc` is the N&D app's format (use JSON / Markdown / PDF / Foundry). |
| GET | `/characters/{pc_id}/export.foundry.json` | Player | Downloads a Foundry VTT–compatible actor JSON. |
| GET | `/characters/{pc_id}/export.json` | Player | Downloads a plain JSON dump in the canonical import shape — re-importable via `POST /api/import/execute`, `kind=player_character` (see `docs/IMPORT_JSON_GUIDE.md`). |
| GET | `/characters/{pc_id}/export.md` | Player | Downloads a human-readable Markdown character sheet. |
| GET | `/characters/{pc_id}/export.pdf` | Player | Downloads a printable PDF character sheet. |
| POST | `/api/characters/{pc_id}/hp-async` | Player | Live HP update (character sheet's +/- controls, no page reload). The quick-edit routes (hp-async, shock, pp, mp, xp, conditions) answer 400 — never 500 — to a malformed body or non-numeric value. |
| POST | `/api/characters/{pc_id}/shock` | Player | Live Shock update. |
| POST | `/api/characters/{pc_id}/roll` | Player (own character) / GM | Tap-to-roll, rolled by the server. `{kind: "stat", stat, boost: 0-2, mode: "normal"\|"adv"\|"dis"}` = Stat + d10 + points spent from the matching pool (PP for STR/DEX/BOD/PER, MP for the mental stats), advantage/disadvantage = 2d10 keep higher/lower, natural 10 critical, natural 1 automatic failure (N&D, Chronicles of the Worm). `{kind: "pool", pool, spend, mod, need}` = a d10 success pool by the system's `dice` rules (6+ succeeds, a 10 explodes; `spend` pays Stamina / Ichor for +1d10 each and tallies Strain; `mod` situational dice, never below 1d10) for Hunt in the Moonlight, Asterion or a GM template that declares `dice` in its `system_json`. Writes the shared dice log (when the dice section is open to the player) and the character's change log. |
| POST | `/api/characters/{pc_id}/currency` | Player (own character) / GM | Coin purse: `{abbr, action: "delta"\|"set", value}` on one currency (matched by abbreviation or label), never below 0; logged in the character's change log. |
| POST | `/api/characters/{pc_id}/carry-limit` | Player (own character) / GM | Set how much the character can carry (`{value}`; 0 = the default 5 x (STR + BOD), a table default - the core rules have no limit). Returns `{carry: {used, limit, default, over}}`. |
| POST | `/api/characters/{pc_id}/resource` | Player (own character) / GM | Quick-adjust one resource track of a character on a custom sheet system: body `{field_id, action: "delta"\|"set", value}`, clamped to 0..max; the custom-system twin of the HP / Shock steppers. 400 for a character without a custom template, 404 for an unknown track. |
| POST | `/api/characters/{pc_id}/pp` | Player | Live Power Points update. |
| POST | `/api/characters/{pc_id}/mp` | Player | Live Mana Points update. |
| POST | `/api/characters/{pc_id}/xp` | Player | Adjusts XP (and any level-derived stats). |
| POST | `/api/characters/{pc_id}/conditions` | Player | Persists conditions: body `{action: "add"\|"remove"\|"toggle", name}` or `{action: "set", conditions: [...]}`. Labels are cleaned (printable, ≤40 chars), de-duplicated case-insensitively, max 12; 400 on bad input. Owner or GM only. |
| GET | `/api/characters/{pc_id}/vitals` | Player | Live HP / Shock / PP / MP / XP / conditions JSON with the sheet's effective maxima (a stored max of 0 = stat-derived) — what an open sheet re-fetches on a live-sync event. Same view access as the sheet itself. |
| GET | `/api/characters/{pc_id}/advance` | Player (own character) / GM | What an N&D character could buy with its unspent XP (earned - spent): stats at new rank x 2, Race / Profession feats at rank x 4, Common at rank x 3, only Ranks unlocked by owning two feats of the one below and only its own race / profession; each with cost and why not. |
| POST | `/api/characters/{pc_id}/advance` | Player (own character) / GM | Spend XP: `{kind: "stat", stat}` or `{kind: "feat", id}` (validated server-side: cost, Rank, race/profession, not owned), or `{kind: "spent", value}` to declare XP already spent before this existed. Logged and undoable from the change log. |
| GET | `/api/characters/{pc_id}/ability-cards` | Player (own character) / GM | The character's feats as cards: rules text from the catalog, the suggested cost read from its "Cost:" line (`pp` / `mp` / `shock` / `hp`, a bare resource = 1), how often it can be used (`once per Rest` / `session`) and whether it is used up. |
| POST | `/api/characters/{pc_id}/ability-use` | Player (own character) / GM | Use a feat: `{index, pp, mp, shock, hp}` = what to spend (400 if not enough). A once-per-Rest / session feat is marked used (409 if used already); the change log can undo it. |
| POST | `/api/characters/{pc_id}/ability-ready` | Player (own character) / GM | Mark a used feat ready again (`{index}`). A Rest does this for once-per-Rest feats on its own. |
| POST | `/api/characters/{pc_id}/level-up` | GM / Owner | One-click level application when the PC's XP has crossed the next-level threshold (the "⬆ Level-up" prompt on the sheet, list, and party vitals). Refuses with 400 when the XP doesn't justify a level yet, so a stale banner can't double-level a character. |
| POST | `/api/characters/{pc_id}/equipment` | Player | Updates the equipment list: `action` add \| remove \| `qty` (`{index, delta}`: use one / pick one up, never below 0) \| `weight` (`{index, value}`). Returns the list, `total_weight` and the `carry` summary. |
| POST | `/api/characters/{pc_id}/feats` | Player | Updates the selected feats list. |
| GET | `/api/characters/{pc_id}/sync` | Player | Full character JSON for the NeonDragonsApp sync flow (pull). |
| PUT | `/api/characters/{pc_id}/sync` | Player | Overwrites the character from a NeonDragonsApp sync payload (push). |
| GET | `/api/characters/{pc_id}/hub/quests` | Owner / GM (read-only) | Character hub → Quests tab: the quests the world shows players (`visible_to_players`, and the world's Quests section must be open to the player role), with the character's own party's quests flagged, plus this character's personal goals. Owner-only: anyone else — including a GM who doesn't own the character — gets 404 (`app/routers/character_hub.py`; the blanket `/api/characters/` player-safe prefix means these handlers are the only enforcement). A global GM may read this tab (and Known world / Schedule) for any character, seen from the owning player's point of view (their reveals, the player section levels), plus the character's goals read-only; GM-Assistants and other players get 404. |
| GET | `/api/characters/{pc_id}/hub/notes` | Owner | Hub → Notes tab: the GM's private notes to this player (tag-free excerpts + a link to the full `/worlds/{id}/notes/{user_id}` thread) and this character's private journal, plus the party's sessions for linking entries. |
| GET | `/api/characters/{pc_id}/hub/world` | Owner / GM (read-only) | Hub → Known-world tab: entities the GM revealed to this player specifically (`entity_player_access`), recently updated player-visible ones, and a `?q=` search (name/aliases/tags/summary) — all through `deps.filter_visible_entities`, scoped to the character's world, `[gmonly]` text stripped. |
| GET | `/api/characters/{pc_id}/hub/schedule` | Owner / GM (read-only) | Hub → Schedule tab: upcoming calendar events pinned to this character or one of its parties (honors the Calendar section level; none if closed) and the party's next dated sessions. |
| GET | `/api/characters/{pc_id}/hub/now` | Owner / GM (read-only) | The strip that stays over every hub tab: the character's live vitals (N&D HP / Shock, or a custom system's vital + other tracks as `hp_id` / `resources`), conditions, `can_edit`, where the character stands in a live encounter (`combat`: round, `turn` = `me` / `pc` (named) / `enemy` (never named), `next_is_me`) and the next confirmed game night. |
| GET | `/api/characters/{pc_id}/hub/places` | Owner / GM (read-only) | Every page the PLAYER role may open in this world (same section levels as the navigation bar, evaluated for the player), grouped; the hub's "Pages" tab opens each one in the in-page viewer (`static/js/pc-viewer.js`, an `?embed=1` iframe) so players never leave their character page. |
| POST | `/api/characters/{pc_id}/hub/pins` | Owner | Pin / unpin one page (`{id}` from `hub/places`); at most 8, only pages open to players. Pinned pages come back as `pins` in `hub/now` and show under the strip. |
| GET | `/api/characters/{pc_id}/hub/companions` | Owner / GM (read-only) | The character's allies (familiar, hireling, mount, vehicle, other): name, kind, HP / max, notes. Also in `hub/now` as `companions`. |
| POST | `/api/characters/{pc_id}/hub/companions` | Owner | Add one (`name`, `kind`, `hp`, `hp_max`, `notes`); at most 12 per character. |
| PATCH | `/api/characters/{pc_id}/hub/companions/{id}` | Owner | Change any of those, or `hp_delta` (+/-) - HP stays within 0 and the max. |
| DELETE | `/api/characters/{pc_id}/hub/companions/{id}` | Owner | Remove one. |
| POST | `/api/characters/{pc_id}/hub/initiative` | Owner | Roll the character's initiative (Speed = Dex + Itu, plus a d10; logged to the dice log as "Initiative — name") into the live encounter that includes it. Once only (409 afterwards); the active combatant keeps the turn after the re-sort. N&D characters only. |
| POST | `/api/characters/{pc_id}/hub/end-turn` | Owner | Pass the turn on - 409 unless it is this character's turn; wraps to the next round after the last combatant. In a fluid-initiative fight (Hunt, Asterion) the character becomes the one who CHOOSES who acts next. |
| POST | `/api/characters/{pc_id}/hub/pass-turn` | Owner | Fluid initiative: the character who just acted chooses the next actor - `{"next": <ally combatant id>}` (one who has not acted this round) or `{"next": "gm"}` (the GM names which enemy). 409 when it is not their choice. |
| POST | `/api/characters/{pc_id}/hub/rest` | Owner | Take a Rest by the character's own system's rules (what the party Rest does, for one character): `{kind: "short"\|"long"}`; `hub/now` lists the `rest_kinds` the system has. Returns `{kind, result, snapshot}`. |
| POST | `/api/characters/{pc_id}/hub/rest/undo` | Owner | Undo that Rest: body `{snapshot}` exactly as `hub/rest` returned it (must be this character's). |
| GET | `/api/characters/{pc_id}/hub/log` | Owner / GM (read-only) | The character's change log, newest first (HP / Shock / PP / MP / XP / level / conditions / coins / equipment / custom tracks / rests): `{actor, kind, text, at, undone, can_undo}`. Kept: the newest 200. |
| GET | `/api/characters/{pc_id}/hub/sessions` | Owner / GM | The Session Log as players get it (newest 40): title, number, date, recap marker, `href`, and the NAMES of the audio / videos / pictures players may see. `enabled:false` when the Session Log is not shared with players. |
| GET | `/api/view-prefs` | any signed-in user | The caller's saved layouts `{section: {mode, size, sort, group, filters}}` (cleaned by `app/view_prefs.py`; the `site` section also carries `options` (among them `motion` and `fx`, the person's World effects `on`/`off`) and `pins`). |
| POST | `/api/view-prefs/{section}` | any signed-in user | Save the caller's layout for a section (`images`, `album`, ...); the body is cleaned before it is stored; unknown section 404. |
| DELETE | `/api/view-prefs/{section}` | any signed-in user | Forget the caller's saved layout for one section (the page returns to its default); unknown section 404. |
| DELETE | `/api/view-prefs` | any signed-in user | Forget every saved layout of the caller (`{reset: n}`) - the Account page's "Reset every layout". |
| POST | `/api/view-prefs/preset/{preset_id}` | any signed-in user | Apply a layout preset (`app.view_prefs.PRESETS`: table_night, prep, player_phone, reading) to the caller: saves each section it sets, merged onto what they had (theme, scale, pins kept); returns `{section: cleaned}`; unknown preset 404. A world's `layout_preset` is applied the same way, once, to a player who joins it with no saved layouts. |
| GET | `/api/saved-views/{section}` | any signed-in user | The caller's named views for a page `{views: [{id, name, state}]}` (the layout bar's Views menu); unknown section 404. |
| POST | `/api/saved-views/{section}` | any signed-in user | Save `{name, state}` as a named view (the same name replaces it; the state is cleaned; at most 20 per page); returns the list. |
| DELETE | `/api/saved-views/{section}/{view_id}` | any signed-in user | Delete one of the caller's named views (someone else's or unknown: 404); returns the list. |
| GET | `/api/characters/{pc_id}/hub/keepsakes` | Owner / GM | What the character has kept (`keepsakes`: kind image/video/audio/text, url or text, name, description, `by`, `own`; `own_limits` = used/max per kind) and what could still be kept (`saveable`: handouts, notes the GM sent this player, Session Log media - exactly the player view). |
| POST | `/api/characters/{pc_id}/hub/keepsakes` | Owner / GM | Keep something under a name + short description. `{name?, description?, source}`; `source` = `{type:"handout",id}` / `{type:"note",id}` / `{type:"session",session_id,kind,ref}` (the server resolves the content, so a player keeps only what they could see) / GM only `{type:"raw",kind,url\|text}` (`/uploads/` address or up to 4000 characters). 100 per character. |
| POST | `/api/characters/{pc_id}/hub/keepsakes/upload` | Owner only | Multipart `file` (picture / audio / video) + `name?` + `description?`: a player's OWN file kept on their character, separate from what the table was shown (`own:true`). Limited per character and kind by the world (default 30 pictures / 10 audio / 5 video; Edit World sets them, 0 = off); 400 before anything is written when full. Deleting it deletes the file. |
| POST | `/api/characters/{pc_id}/hub/keepsakes/{id}` | Owner / GM | `{name?, description?}` - rename / re-describe. |
| POST | `/api/characters/{pc_id}/hub/keepsakes/{id}/delete` | Owner / GM | Delete a kept thing. |
| GET | `/api/characters/{pc_id}/hub/handouts` | Owner / GM (read-only) | Pictures the GM showed the table with "Send to players" (kept in `world_handouts` when `/images/spotlight` runs), newest first, with which are new to this character. |
| POST | `/api/characters/{pc_id}/hub/handouts/seen` | Owner | Mark every handout so far as seen (the strip's "new handouts" chip clears). |
| GET | `/api/characters/{pc_id}/share` | Owner / GM | Whether the character has an active read-only share link, and its URL. |
| POST | `/api/characters/{pc_id}/share` | Owner / GM | Make a new read-only share link; any earlier one stops working. |
| DELETE | `/api/characters/{pc_id}/share` | Owner / GM | Stop sharing (revoke every link). |
| GET | `/share/{token}` | **Public** (the token is the secret) | Read-only character page: name, race/profession, level, stats, vitals, conditions, feats, gear. No notes, journal, quests or portrait; `no-store`, `noindex`; revoked/unknown token = 404. |
| GET | `/sw.js` | Public | The site-wide service worker (served from the root so its scope covers the app): keeps the last character sheet readable offline and shows alerts; logout clears its copies. |
| POST | `/api/characters/{pc_id}/hub/log/{entry_id}/undo` | Owner | Take one logged change back. 409 unless it is the newest change to that number (undoing an older one would wipe a later change). |
| POST | `/api/characters/{pc_id}/hub/entries` | Owner | Creates a private journal entry or goal for this character. JSON `{kind: "journal"\|"goal", title, body, status?(goal: active/achieved/failed/dropped), session_id?(journal; must be one of the character's party's sessions)}`. 400 on an empty entry, oversize text (title 200 / body 20000), or bad kind/status/session. Journal and goals are visible to the owner only — no GM-facing read path. |
| POST | `/api/characters/{pc_id}/hub/entries/{entry_id}` | Owner | Edits an entry (only the fields present change; `kind` can't change; `status` is goals-only, `session_id` journal-only). |
| POST | `/api/characters/{pc_id}/hub/entries/{entry_id}/delete` | Owner | Deletes an entry. Entries are also deleted with the character (delete / retire-to-NPC) and with the world. |
| POST | `/api/characters/{pc_id}/hub/loot` | Owner | Journey tab: `{action: "claim"\|"unclaim", lid}` marks a party-stash item for the owner's own character only (a body `pc_id` is ignored). Not tied to the Parties section level — the Journey tab already shows a player their own party's stash; handing items over (`give`) stays on the party page. 409 if the item is gone. |
| POST | `/api/worlds/{world_id}/characters/sync` | Player | Creates a new character from a NeonDragonsApp sync payload (upsert-by-name). |
| GET | `/api/me` | Player | The caller's own user info (id, display name, is_gm, active world) — used by the Android app and frontend JS. Each world lists `character_id` (the first character), `character_ids` (all of them) and `max_characters` (the world's per-player limit). |
| POST | `/api/characters/roll` | Player | Server-side dice roller (stat/skill checks) used by the character sheet. |
| POST | `/characters/{pc_id}/retire-to-npc` | GM | Converts a retired player character into a `character`-kind Entity, preserving its lore. |

## Character Sheet Templates

`app/routers/characters.py` — GM-authored alternate/extended character systems ("Custom Character Systems" in the README), e.g. the built-in Asterion system.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/characters/templates` | GM | List of Sheet Templates. |
| GET | `/characters/templates/new` | GM | New-template form. |
| POST | `/characters/templates/new` | GM | Creates a template — either extends the N&D sheet with extra sections, or fully replaces it with a custom field set. Besides `name`/`description`/`sheet_mode`/`fields_json` it takes `system_json` (the system hooks: `conditions`, `rest` {short,long}, `pages`, `roster`, plus `hp`/`xp`/`binds` as an alternative to the per-field `vital`/`xp`/`binds` flags) and `rules_md` (a rules digest the AI follows). Both are cleaned against the submitted fields before they are stored (unknown references dropped), so a GM-made system gets the same integration as a built-in one. |
| GET | `/characters/templates/{tpl_id}/edit` | GM | Edit form. |
| POST | `/characters/templates/{tpl_id}/edit` | GM | Saves template edits (same `system_json` / `rules_md` handling as create). |
| GET | `/characters/templates/{tpl_id}/export.json` | GM | The template as one importable document `{name, description, sheet_mode, fields, system, rules_md}`; `/api/import/execute` (kind `field_template`, `template_kind` sheet) recreates it identically in any world. |
| GET | `/characters/templates/ai-new` | GM | "Draft a character sheet from a rulebook": system name, pasted rules and/or an uploaded rulebook (PDF/MD/TXT/JSON) and/or the world's own rules, optional wishes; the review shows the fields, the integration (HP track, XP, name/player binds, conditions, Rest, pages, roster) and the rules digest, and Create posts to `/characters/templates/new`. |
| POST | `/api/sheet-templates/ai/start` | GM | Starts a template draft. Form: `rules_text`, `file`, `use_world_rules`, `system_name`, `wishes`, `think`. A long book is read in pieces (≤ 6000 chars each, the ≤ 14 most sheet-relevant parts) into short notes, then ONE drafting call produces `{name, description, fields, system, rules_md}`; the model's JSON goes through `app/template_draft.clean_template_draft` (safe unique ids, known types, selects with options, one HP track, system references remapped/dropped) and every change comes back as a warning. Nothing is saved. Returns `{job_id}`; 400 for no input / no AI backend / unreadable file. |
| GET | `/api/sheet-templates/ai/{job_id}` | GM | Polls the draft job: `running` (`elapsed`, `progress`), `done` (`draft`, `warnings`, `parts_read`, `parts_total`) or `error`. |
| POST | `/characters/templates/{tpl_id}/delete` | GM | Deletes a template. |
| GET | `/api/characters/templates` | Player | JSON list of templates, for the creation wizard's "create with this template" flow (each with `sheet_mode`, its own `system` hooks and `has_rules`). |

## Races & Professions

`app/routers/races.py`, `app/routers/professions.py` — per-world homebrew race/profession catalog management, layered on the bundled N&D catalog.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/races` | Player | List of races available in the active world (built-in + homebrew). |
| GET | `/races/new` | GM | New homebrew race form. |
| POST | `/races/new` | GM | Creates a homebrew race. |
| POST | `/races/add-builtin` | GM | Adds one built-in race into this world's catalog. |
| POST | `/races/add-all-builtin` | GM | Adds every built-in race at once. |
| POST | `/races/{race_id}/delete` | GM | Removes a homebrew race. |
| GET | `/professions` | Player | List of professions available in the active world. |
| GET | `/professions/new` | GM | New homebrew profession form. |
| POST | `/professions/new` | GM | Creates a homebrew profession. |
| POST | `/professions/add-builtin` | GM | Adds one built-in profession. |
| POST | `/professions/add-all-builtin` | GM | Adds every built-in profession at once. |
| POST | `/professions/{profession_id}/delete` | GM | Removes a homebrew profession. |

## Quests

`app/routers/quests.py`

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/quests` | GM / Player* | Quest list for the active world. *Read-only for a player once the GM opts them into "Quests" (`World.player_section_access_json` — see `deps.world_can_view_section`); off by default. |
| GET | `/quests/new` | GM | New quest form. |
| POST | `/quests/new` | GM | Creates a quest. |
| GET | `/quests/{quest_id}` | GM / Player* | Quest detail. *Same opt-in as the list above; 404s (not 403) for an id belonging to a world the viewer can't access, same hidden-content convention as `pages_viewer`. |
| POST | `/quests/{quest_id}/edit` | GM | Saves quest edits. |
| GET | `/api/quests/board` | GM | Active top-level quests as JSON (party names attached) for the GM Cockpit's quests panel. |
| POST | `/api/quests/{quest_id}/status` | GM | Updates quest status (active/completed/failed). |
| POST | `/api/quests/suggest/start` | GM | Starts an AI session-sync background job: reads the session's summary/transcript/facts, diffs them against the current quest board (RAG-grounded in world lore, thinking on), and drafts suggestions — new quests to add and status changes/notes for existing ones. Returns `{"job_id"}` immediately (poll the GET route; reasoning + RAG + generation exceeds Cloudflare's ~100 s no-byte timeout). Hallucinated quest ids are filtered; nothing is written until `/api/quests/apply`. Body `{session_id}` or `{text}`, optional `{model, use_rag}`. |
| GET | `/api/quests/suggest/{job_id}` | GM | Polls a quest-sync job: `running` (with elapsed seconds), `done` (with the draft suggestions), or `error` (with the reason). Runs in-process — reasoning + RAG + generation exceeds Cloudflare's ~100 s no-byte timeout, so the AI sync is a background job like AI Build. | AI session-sync: reads a session's summary/transcript/facts, diffs them against the current quest board (RAG-grounded in world lore, thinking on), and returns draft suggestions — new quests to add and status changes/notes for existing ones. Hallucinated quest ids are filtered; nothing is written until `/api/quests/apply`. Body `{session_id}` or `{text}`, optional `{model, use_rag}`. |
| POST | `/api/quests/apply` | GM | Applies reviewed AI suggestions: creates the checked new quests and applies the status/note updates to existing quests (world-scoped; foreign quest ids ignored). A new quest may carry `assigned_party_id`, honoured only for a party in the same world (anything else is ignored) — the party page's AI-hook "+ Quest" button uses it with `category: "personal"`, `visible_to_players: false`. |
| POST | `/quests/{quest_id}/delete` | GM | Deletes a quest. |

## Sessions & Session Log

`app/routers/sessions.py` — GM session prep/recap tracking, its AI-assist toolbar, and the player-facing filtered session log.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/sessions` | GM / Assistant | Session list for the active world. |
| GET | `/sessions/new` | GM / Assistant | New session form. |
| POST | `/sessions/new` | GM / Assistant | Creates a `GameSession`. |
| GET | `/sessions/{session_id}` | GM / Assistant | Session detail: prep checklist, XP/loot log, recap (with the AI toolbar). |
| POST | `/sessions/{session_id}/edit` | GM / Assistant | Saves session edits, including the raw `summary` recap text. |
| POST | `/sessions/{session_id}/recap-publish` | GM / Assistant | Saves the session's PLAYER-facing recap (`player_summary`) and sets its published flag — the Session Log serves a published recap verbatim to players; unpublished/empty falls back to the facts-recap pipeline. |
| POST | `/sessions/{session_id}/delete` | GM / Assistant | Deletes a session. |
| GET | `/api/sessions/{session_id}/recap-audio` | GM / Assistant | The audio attached to this session's recap (`clips`: id, name, file_url, `visible_to_players`, `transcript` = lyrics) plus the world's other library clips (`library`) for the picker. Needs the Sessions edit level; 404 for a session of another world. |
| POST | `/api/sessions/{session_id}/recap-audio` | GM / Assistant | Attaches an existing library clip: JSON `{clip_id, visible_to_players?}`. The clip must belong to this world (404); the session's media limit (all kinds together, Settings > System, 10 by default) applies (400). Returns the same panel data as the GET. |
| POST | `/api/sessions/{session_id}/recap-audio/upload` | GM / Assistant | Multipart `file` (mp3/ogg/wav/m4a/flac/opus/webm/aac), `name?`, `lyrics?` (kept as the clip's transcript), `visible_to_players?`: adds the file to the /audio library and attaches it. |
| POST | `/api/sessions/{session_id}/recap-audio/{clip_id}/visibility` | GM / Assistant | JSON `{visible_to_players: bool}` — the same switch as in the audio library: players hear the clip on the Session Log only when true. |
| POST | `/api/sessions/{session_id}/recap-audio/{clip_id}/remove` | GM / Assistant | Detaches the clip from the recap; it stays in the audio library. |
| GET | `/api/sessions/{session_id}/media` | GM / Assistant | The session media panel: audio (`clips`, with `library`: what could still be attached, each with `file_url` for a preview), videos (`videos`, with `video_library`: same, plus `poster_url`), pictures (`images`: `uid`, `url`, `caption`, `visible_to_players`, `own`), `max` (the limit) and `used`. The recap-audio routes above answer with the same shape. |
| POST | `/api/sessions/{session_id}/media/upload` | GM / Assistant | Multipart `file` (a picture, video or audio file - the extension decides; `kind` settles .webm), `name?`, `visible_to_players?`. Audio goes to the /audio library and the session, video to the /video library (converted and given a poster like any video upload), a picture is kept on the session (and shown in the gallery as used by it). 400 once the session holds as many items as the limit allows - checked before the file is written. |
| POST | `/api/sessions/{session_id}/media/upload/chunk` | GM / Assistant | One part (`upload_id`, `chunk_index`, `file`) of a big file for the upload above - sent in parts because a reverse proxy may cap one request. |
| POST | `/api/sessions/{session_id}/media/upload/complete` | GM / Assistant | Puts the parts together and adds the file exactly like `/media/upload`: `upload_id`, `filename`, `total_chunks` + the optional `name`, `kind`, `visible_to_players`. Over the limit: 400 and nothing is left behind. |
| POST | `/api/sessions/{session_id}/media/attach` | GM / Assistant | JSON `{kind: "audio"\|"video", id}` (or `url`: the clip's `/uploads/...` file address, as copied from the library) or `{kind: "image", url}` (the url must be one of this world's images), `visible_to_players?`. 404 for another world's clip/image; 400 over the limit. |
| POST | `/api/sessions/{session_id}/media/{kind}/{ref}/visibility` | GM / Assistant | JSON `{visible_to_players: bool}` for `audio`/`video` (`ref` = clip id; the clip's own switch) or `image` (`ref` = the item's `uid`). |
| POST | `/api/sessions/{session_id}/media/{kind}/{ref}/remove` | GM / Assistant | Takes the item off the session. Audio and video stay in their libraries, and so does a picture picked from the gallery; a picture uploaded for the session is deleted with it. |
| POST | `/api/sessions/{session_id}/media/{kind}/{ref}/rename` | GM / Assistant | `{name}` — names an attached item: a picture's caption (`kind` image, `ref` = uid, may be emptied) or an audio / video clip's own name (`ref` = clip id, never empty). The Session Log shows that name to players. Returns the panel. |
| POST | `/api/sessions/{session_id}/recap-song` | GM | Has Unsloth Studio's TTS perform lyrics as a song: JSON `{lyrics, name?, style?, voice?, visible_to_players?}`. `style` is one of folk song / sea shanty / ballad / lament / drinking song / lullaby / hymn (sent as a delivery instruction; how melodic it gets depends on the loaded voice model). Markdown marks and `[chorus]`-style directions are stripped before speaking; the lyrics stay as the clip's transcript. The clip is saved GM-only (unless `visible_to_players` is true) and attached. 400 for no/too-long lyrics (> 20k) or no TTS backend; the page's "🎤 Perform it" button on the folk-tale result calls it. |
| POST | `/api/sessions/{session_id}/prep/toggle` | GM / Assistant | Toggles a prep checklist item. |
| POST | `/api/sessions/{session_id}/prep/add` | GM / Assistant | Adds a prep checklist item. |
| POST | `/api/sessions/{session_id}/prep/{idx}/delete` | GM / Assistant | Removes a prep checklist item. |
| POST | `/api/sessions/{session_id}/prep/generate` | GM / Assistant | AI: drafts a prep checklist from the prior session's recap/facts, the world's open quests, and the assigned party — returned for review, not written until confirmed items are POSTed to `prep/add`. |
| POST | `/api/sessions/{session_id}/xp` | GM / Assistant | Records XP awarded this session. |
| POST | `/api/sessions/{session_id}/loot/transfer` | GM / Assistant | Transfers loot from the session log to a party/character. |
| POST | `/api/sessions/ai/expand-notes` | GM / Assistant | AI: expands terse GM notes (from the Summary textarea) into a written narrative recap via the local Ollama model. |
| POST | `/api/sessions/ai/condense-recap` | GM / Assistant | AI: condenses/tightens an existing recap. |
| POST | `/api/sessions/ai/condense-job` | GM / Assistant | Durable background-job variant of the condense pass above. |
| POST | `/api/sessions/ai/summarize-transcript` | GM / Assistant | AI: summarizes an already-transcribed transcript text into a recap. |
| POST | `/api/sessions/ai/summarize-from-audio` | GM / Assistant | AI: transcribes an uploaded/mic-recorded session audio clip through Unsloth Studio's speech-to-text and summarizes it into a recap — session-independent, usable on the New Session form. |
| POST | `/api/sessions/ai/summarize-from-audio/chunk`, `/api/sessions/ai/summarize-from-audio/complete` | GM / Assistant | Chunked variant of the above for a recording over the direct-upload size threshold. |
| POST | `/api/sessions/ai/audio-jobs`, `/api/sessions/ai/audio-jobs/chunk`, `/api/sessions/ai/audio-jobs/complete` | GM / Assistant | Transcribe (and, for `session_recap`, summarize) a session recording as a durable background job instead of blocking the upload request. |
| GET | `/api/sessions/ai/audio-jobs/{job_id}`, `/api/sessions/ai/audio-jobs` | GM / Assistant | Poll one session audio job, or list them. |
| POST | `/api/sessions/ai/audio-jobs/from-clip` | GM / Assistant | Starts a session audio job from an existing Audio Library clip (no re-upload). |
| GET | `/sessions/{session_id}/summary.md` | GM / Assistant | Downloads the session's summary/recap as a Markdown file. |
| GET | `/sessions/{session_id}/transcript.md` | GM, or `sessions` edit level | Downloads the session's transcript as a Markdown file (404 for anyone who cannot edit sessions). |
| GET | `/sessions/{session_id}/npc-candidates` | GM / Assistant | The "Entities Featured" picker's candidates `{candidates:[{id,name,kind,folder}]}` - fetched when the picker is first used instead of being embedded in the session page. |
| POST | `/api/sessions/{session_id}/live-transcript/append` | GM / Assistant (edit level on the session's own world) | Transcribes one chunk of a live session recording through Unsloth Studio's speech-to-text and appends it to the session's running live transcript. When the client sends `save_audio`/`recording_id`/`segment_index` ("Save raw audio" checkbox), the raw segment is written to disk **before** transcription, so a failing STT backend never costs the audio. Errors: 404 for someone outside the session's world, 403 when their `sessions` level there is below edit, 409 while the same segment is still transcribing, **503** when the backend is unreachable/overloaded (retry later — the browser waits and retries), **400** for a setup problem with the reason in `detail` (no key, STT model not downloaded, bad audio), 507 when the archive can't be written (disk full — nothing was transcribed). |
| GET | `/api/sessions/{session_id}/live-transcript/check` | GM / Assistant (edit level on the session's world; anyone else 404) | Pre-flight for the live panel: sends one second of tone through the configured STT backend (25 s limit). `{ok, backend, model, message}`; never errors (a model that is not downloaded gives `ok: false` with Studio's message). |
| POST | `/api/sessions/{session_id}/live-transcript/clear` | GM / Assistant (edit level on the session's world) | Clears the accumulated live transcript. |
| GET | `/api/sessions/{session_id}/live-audio` | GM / Assistant with edit level on the sessions section (everyone else gets the same 404 as a missing session) | Lists the raw audio segments saved by a live recording (paths, count, total bytes). Raw table audio is never shown to players or view-only assistants. |
| GET | `/api/sessions/{session_id}/live-audio/download` | GM / Assistant with edit level on the sessions section (everyone else 404) | Downloads the whole saved raw recording as one file (ffmpeg concat of the segments in order). Answers `Range` and conditional requests (206 / 304) so an `<audio>` element can play and seek it. 400 if nothing was saved or ffmpeg fails. |
| POST | `/api/sessions/{session_id}/live/segments` | Session editor (GM / assistant with edit level on sessions; signed out 401, a player of the same world 403, otherwise 404) | Store one live-recording segment and answer at once (MIC-12): multipart `file` + `recording_id` (32 hex), `segment_index`, `started_at_ms`, `duration_ms`, `keep_audio`, `stats` (JSON, at most 4 KB, unknown keys dropped). `{stored, status, waiting}`; a segment that is already done / silent / transcribing answers `duplicate: true` without writing. 507 when the free disk space would drop below `ND_MIN_FREE_MB`. A background worker transcribes the stored segments in order. |
| GET | `/api/sessions/{session_id}/live/status?since=<ms>` | Session editor | The segments changed since `since` (`recording_id, index, status, text, error, duration_ms, started_at_ms, updated_at, stats, flags`), the plain `transcript` (null when nothing changed), the `legacy` text, `waiting`, `failed` counts. |
| POST | `/api/sessions/{session_id}/live/segments/retry` | Session editor | `{recording_id?, index?}`: failed segments go back to stored. `{requeued, waiting}`. |
| POST | `/api/sessions/{session_id}/live-audio/delete` | Session editor | Deletes the raw audio files of the session and keeps every text (MIC-19). 409 "Still transcribing" while a segment waits. `{deleted_bytes}`. |
| POST | `/api/sessions/{session_id}/live/retranscribe` | Session editor | `{model?, recording_id?}`: every finished segment that still has audio is transcribed again (its old text kept in the segment's `prev_text`). `{queued, audio_seconds}`; 409 while segments wait; 400 for a bad model name. |
| POST | `/api/sessions/{session_id}/live/marks` | Session editor | `{recording_id?, at_ms, kind: "bookmark"\|"note", text (at most 500; a note needs text)}` -> `{id}`. Shown in the transcript as `[★ h:mm:ss] text` (MIC-20). `/live/status` also returns `marks`. |
| POST | `/api/sessions/{session_id}/live/marks/{id}/delete` | Session editor | Removes one mark; 404 when it is not this session's. |
| GET | `/api/sessions/{session_id}/live/segments/{recording_id}/{index}/audio` | Session editor | One stored segment's audio, Range supported (MIC-22). 404 when no audio is kept for it. |
| POST | `/api/sessions/{session_id}/live/segments/{recording_id}/{index}/meta` | Session editor | `{speaker? (60), kind? "ic"\|"table"\|"rules"\|"", text? (20000)}`: only the keys sent change; a kind set here is the GM's (`kind_source` "gm") and beats an AI label; a text fix is kept apart from the original. `{tags, transcript}`. `/live/status?detail=1` adds the timed phrases (`tags.words`). |
| GET, POST | `/api/sessions/{session_id}/live/pipeline` | GM (session of the active world) | The post-session pipeline (MIC-23/24). GET: `{run, waiting, segments}` (never the transcript text). POST: `{clean, classify, recap, room_note, recap_skip_table_talk, model}` starts a run, `{continue: true}` resumes a stopped one; 409 while one is running, 400 for nothing recorded or no AI model. |
| POST | `/api/sessions/{session_id}/live/pipeline/cancel` | GM | Stops the run and the recap job it started. |
| GET | `/api/sessions/{session_id}/live/pipeline/cleaned.md` | GM | The cleaned transcript as a download (404 before the first run). |
| POST | `/api/sessions/{session_id}/ai/summarize-live-transcript` | GM / Assistant | AI: summarizes the accumulated live transcript into a recap. |
| POST | `/api/sessions/{session_id}/ai/summarize-live-transcript-job` | GM / Assistant | Durable background-job variant of the live-transcript summary above. |
| POST | `/api/sessions/{session_id}/ai/summarize-from-facts` | GM / Assistant | AI: weaves this session's logged `Fact` rows (all of them, secret or not) into a narrative recap. |
| GET | `/session-log` | Player | Player-facing list of sessions (title/date/number only — never the GM's raw summary). |
| GET | `/session-log/{session_id}` | Player | Player-facing session page. Serves the session's published player recap verbatim when one is published; otherwise fetches the AI facts-recap client-side (create-or-poll). 404s if the session's world isn't one the caller belongs to. Shows a **🎵 Recap audio** section (player + lyrics) and a **🖼 Pictures and video** section for the media attached to the session that are marked visible to players; a GM also sees the hidden ones, flagged. The `/session-log` list marks sessions that have audio (🎵) or pictures / video (🖼) to look at. |
| POST | `/api/session-log/{session_id}/recap` | Player | AI: returns this session's cached recap, or starts a background generation job for it (poll — re-POST — until the response stops saying `{"pending": true}`). Synthesized from only the `Fact` rows marked `visible_to_players` for this session — the GM's raw `summary` is never sent to this endpoint's caller or to the model on their behalf. GMs calling it get every fact, secret or not. Accepts optional JSON options (`model`, `think`, `use_rag`, `rag_entity_limit`, `rag_notes_limit`) — a different configuration is a different artifact and regenerates. RAG is GM-only on this surface (forced off for players; the retrieval isn't visibility-filtered), and so is `model` (ignored for players — under Unsloth Studio a named model is loaded on demand, so only the GM picks it). |

## Facts & Chronicler

`app/routers/facts.py`, `app/routers/chronicler.py` — a discrete, visibility-flagged log of "what happened" (as opposed to the free-text session recap), and an AI chat assistant that answers questions from it.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/facts` | GM | Facts list + quick-add form + the recap→facts AI parser panel. |
| GET | `/facts/fragment` | GM / Assistant / players with Facts access | `?keys=<session ids and/or none, comma-separated>`: the fact cards of those groups of `/facts` (the groups the page leaves unloaded), each as `<div data-frag="key">`; GM-only facts are left out for everyone else. |
| POST | `/facts/new` | GM | Creates a `Fact` (content + `visible_to_players` flag + optional linked session + optional comma-separated `tags`). |
| POST | `/facts/{fact_id}/edit` | GM | Saves fact edits (including `tags`). |
| POST | `/facts/{fact_id}/delete` | GM | Deletes a fact. |
| POST | `/api/facts/parse` | GM | AI: turns a rough recap paste into draft facts (content + suggested visibility + suggested tags) via the local model — returned for review, **not written to the DB**. Blocking; prefer `parse-job` for long input. |
| POST | `/api/facts/parse-job` | GM | AI: the same parse as `/api/facts/parse` but as a durable background job — body `{text, game_session_id?, model?}`, returns `{job_id}` immediately; poll `/api/audio-jobs/{id}` (`result_json` holds the finished draft array). |
| POST | `/api/facts/folk-tale` | GM | AI: weaves this world's logged Facts (optionally scoped to one `game_session_id`) into an in-world folk tale/legend/song via `app.ai_assist`'s `folk_tale` op — same response shape as `/api/ai/assist`. Blocking (a joined Facts list is short editorial content). |
| GET | `/api/facts/last-parse` | GM | The latest finished facts-parse job's draft for the active world — `{job_id, created_at, facts}`; 404 when there's none yet. Powers the Facts page's "Restore last parse". |
| POST | `/api/facts/bulk` | GM | Bulk-inserts facts — the recap-review UI's "Confirm & Save" action. Duplicate content (world-scoped, case/punctuation-blind) is skipped, not re-inserted — response is `{created, skipped_duplicates}`. |
| POST | `/api/facts/from-job/{job_id}` | GM | Confirms (or dismisses) the Facts a finished `session_recap` job auto-drafted from its transcript (`AudioJob.pending_facts_json`) — body `{facts}` may be an edited/trimmed subset (or `[]` to dismiss without saving); uses the job's own session automatically. Same dedup rule as `/api/facts/bulk`; response is `{created, skipped_duplicates}`. |
| GET | `/chronicler` | Player | Chat page for the Chronicler assistant. |
| POST | `/api/chronicler/ask` | Player | Answers a question using only facts/entities visible to the caller's role — the filtering happens server-side before anything reaches the model, not as a prompt instruction. The stream's first frame is `{"sources": [{id, source, kind, title, url, excerpt}]}` (the GM also gets `visibility`). |

## Combat

`app/routers/combat.py`

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/combat` | GM | Combat encounter list. |
| POST | `/combat/new` | GM | Creates a `CombatSession` (`name`, optional `ruleset`: nd / worm / hunt / asterion / nd_asterion / worm_asterion / generic; default the party's system). |
| POST | `/api/combat/templates` | GM | Tier-1 route for the nd-cartographer studio: create a reusable encounter **template** from creature lines (`"goblin x2"` → two manual combatants). Body `{name, creatures, ruleset?}`. Returns `{id, name, combatants}`. |
| GET | `/combat/{combat_id}` | GM / Player (when Combat is open to players) | The GM gets the tracker (rules-aware, with undo, a save indicator and live merging); a player gets a READ-ONLY page built from the sanitized state: enemies as "Enemy A" (the real name only when the GM marked it known) with a word for their health (Unhurt / Hurt / Bloodied / Down), no HP numbers, armor, conditions or notes, and GM-hidden combatants not mentioned at all. |
| GET | `/api/combat/recent` | GM | Recent combat sessions as JSON for the GM Cockpit's combat panel picker (`running` is false once the encounter was ended; the cockpit offers the Combat scene on a new running one). |
| GET | `/api/combat/{combat_id}/state` | GM / Player | GM: the full state `{combatants, round_num, active_idx, active_id, rev, name, ruleset, turn, log}`. Player: the sanitized view `{rows, active_id, picker, round_num, rev, fluid, combatants:[{id, initiative}]}` - never names, numbers or notes of enemies. |
| POST | `/combat/{combat_id}/ai-tactics` | GM | Suggests NPC tactics (2-4 concrete moves) and one dramatic beat from the live roster/round — a suggestion panel; writes nothing, deterministic combat mechanics untouched. |
| POST | `/combat/{combat_id}/state` | GM | Saves the tracker. The body is cleaned and bounded (`combat_state.normalize_state`; 422 when unusable, at most 60 combatants). Send the `rev` you last saw: if the encounter moved on (a player's initiative roll, the map's HP push, another tab) nothing is written and the answer is **409** with the current `state`; the page merges its edits onto it. Returns `{ok, rev}`. Only for an encounter of the active world (404 otherwise). |
| POST | `/combat/{combat_id}/delete` | GM | Deletes a combat session. |
| POST | `/combat/{combat_id}/duplicate` | GM | "Run again": a copy of the encounter at the start of a fight (NPCs at full HP, no conditions / initiative, PCs keep their HP, round 1). Redirects to it. |
| POST | `/combat/{combat_id}/save-template` | GM | Keeps the encounter's NPCs as a template (`name`); templates are hidden from the fight list, the cockpit picker, the maps and players. |
| POST | `/combat/templates/{template_id}/run` | GM | Starts a fight from a template with the whole party added. |
| POST | `/api/combat/{combat_id}/finish` | GM | Ends the encounter (`finished_at`) and writes a GM-only fact tagged `combat` on the linked session - composed server-side from the stored state and log. Idempotent. |
| POST | `/api/combat/{combat_id}/reopen` | GM | Clears `finished_at`. |
| GET | `/api/combat/{combat_id}/pc-state` | GM | What the encounter's player characters look like on their sheets now (`hp`, `max_hp`, `shock`, `max_shock`, `conditions`, `res`) - the page's "Pull from sheets". |
| GET | `/display/combat/{combat_id}` | GM | The turn order for the second screen (a bare page; shown by `POST /api/display/show {"kind": "combat", "combat_id"}`). |
| GET | `/api/display/combat/{combat_id}/state` | GM | The PLAYER view of the encounter for that page - enemies as "Enemy A", health as a word - however the window is signed in. |
| POST | `/combat/{combat_id}/link-session` | GM | Associates this combat with a `GameSession`. |
| POST | `/combat/{combat_id}/unlink-session` | GM | Removes that association. |
| POST | `/api/combat/{combat_id}/sync-characters` | GM | Pushes the encounter's HP, Shock, conditions (each once) and - for a custom system - every other resource track (Spark Shield, Ichor, Stamina ...), or PP / MP on a native sheet, onto the player characters' sheets. |

## Live Sync

`app/live.py` — the Phase-1 cross-window live-sync bus: mutating vitals/party/quest/session routes bump a per-world counter, and every open nd-world window re-fetches its server-rendered panels when it changes.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/api/live` | GM / Player | SSE stream of the active world's change counter (`event: version`, bare integer — no content; membership enforced via the active world). Player pages use it to keep vitals/quests/loot panels current without reloading. |

## GM Cockpit

`app/routers/cockpit.py` + `static/js/cockpit.js` — a modular window workspace: the GM pins any number of draggable/resizable panels (battle map, dice tray, party vitals, active quests, full entity pages, compact entity cards, scratch notes, AI Chat, combat tracker, random-table quick-rolls, calendar), adds/removes them from an Add-panel modal, embeds media panels (gallery, audio, video, Image Studio), colour-codes and renames windows, snaps them to a grid or docks them to screen edges, and saves named layouts ("Combat", "Exploration", …). The arrangement autosaves per world and follows the GM across devices. Live panels (vitals/quests) re-fetch over the live-sync bus; the ✨ AI Chat panel streams the same SSE endpoint the /ai page uses (`/api/ai/stream`, with per-question `/api/ai/entity-context` excerpts when seeded from an entity card, plus notes ✨ Improve/Expand via `/api/ai/assist`); other panels are embedded live pages in `?embed=1` chrome-less mode. Pairs with the ⇱ Float / 📌 Always-on-top panel buttons (static/js/nd-float.js) on the map viewer, dice, party, and NPC-talk pages.

**On a laptop** (window narrower than ~1700 CSS px — an ASUS Vivobook 14/15 is 1280–1536) the cockpit switches to a *laptop layout* instead of scaling the big screen's windows down to slivers: 1–3 windows show at once, tiled big (the map / combat window, else the one nearest the top-left, is the main one; the others sit beside it), and every other window waits in a **dock** of chips in the header (click a chip to bring that window in — it takes the place of the window last brought in, so one slot of the screen rotates while the rest stay; right-click a chip or use a window's ⊟ button to park it, *Make main window* swaps the main one). A *Show 1 · 2 · 3 · All* control sets how many show at once (default: what the screen's size allows), the site's top bar is hidden (☰ brings it back) and the toolbar keeps icons only, so a 650 px-tall screen gives its height to the windows; 💻 / 🖥 switches layout by hand (Shift+click: automatic by window width). The class follows the window *width* only (F11 never flips it), the choice, the slot count and the site bar are per-browser (`localStorage`: `nd_cockpit_mode`, `nd_cockpit_slots`, `nd_cockpit_site`), and the windows themselves are shared — a window added on the big screen waits in the laptop's dock. The laptop's arrangement is stored *beside* the big screen's, never over it (see `lap` / `lvp` below).

**Keyboard and quick switcher** (`static/js/cockpit-keys.js` — one table drives the handler and the F1 help): **Ctrl+K** opens the site's quick switcher with the cockpit's commands (add a panel, list of windows, reopen the closed window, auto-arrange, saved layouts, fullscreen, laptop/desktop layout) and a *Show:* entry per window; an entity opens as an *entity window* and any page of the site's menu opens as a **page window** (Shift+Enter navigates to the page itself instead). **Alt+N** add a panel · **Alt+W** window list · **Alt+1…9** bring window n forward (the order of the Windows list; on a laptop it swaps in from the dock) · **Alt+M** fill the cockpit with the active window · **Alt+U** reopen the last closed window · **F1** or **?** the help. They work while the focus is *inside* a window's page (the cockpit listens in on each same-origin page), are matched by physical key (so any keyboard layout works), never use Ctrl+Alt (AltGr) or the browser's own keys, and wait while typing on a Mac (Option+letter types). Windows resize from all eight edges/corners and snap to the workspace and to each other (hold **Ctrl** for free placement).

**GM tools in the windows**: the *party window* has quick controls under each member's HP — **−5 −1 +1 +5** and, on an N&D character with a Shock track, **⚡ −/+** — through the same routes the sheet's own steppers use (`POST /api/characters/{id}/hp-async` / `shock`, or `/resource` with the template's vital track for a custom system); the number moves at once, clicks are queued per character (five fast −1s are five changes), the server clamps, and the window then shows the server's truth. A GM-only feature (a player's party window has none). **Zoom**: every window can show its page at 50–200 % (right-click title → Zoom in / out, **Alt +** / **Alt −** / **Alt 0** on the active window, the badge in the title bar resets it); stored per window as `data.zoom` (only when not 100). **⇱ Pop out** (window menu) opens the window's page — where it is now — in a browser window of its own (a second monitor); the window stays in the cockpit. **🔒 Lock the windows** (Layouts menu, **Alt+K**, the 🔒 in the status bar; per browser) stops moving, resizing, edge-docking and closing by accident; everything else still works. The status bar shows the combat's **round and whose turn it is** (⚔ Round 3 · ▶ name) for the combat window that has a combat picked — live, even when that window waits in the dock; a click brings the window forward.
**Layout style** (the four buttons ◫ ▥ 🗂 ▦ in the header, Ctrl+K *Layout style: …*; each person's own choice, saved to their account as `cockpit` through `/api/view-prefs/cockpit`, this browser as the fallback, `?layout=free|rail|tabs|grid` for a visit): **Free windows** is the cockpit as described above. The other three are arrangements the cockpit keeps for you, laid out again after every change (a window added, closed, brought in from the dock, the screen resized) by the pure `arrangeStyle` in `static/js/cockpit-layout.js`: **Stage + rail** (one big stage - the window made the stage with *Make the stage* in its menu, else the last used map / combat window, else the last used one - with the others stacked in a column beside it; on a narrow screen the rail goes below), **Tabs** (one window fills the workspace, the others wait in the dock, whose chips are the tabs) and **Tiled grid** (every window the same size, in the order added, nothing overlapping). Windows cannot be dragged or resized in these (a toast says so once; ◫ gives the hand back); on a laptop the *Show 1·2·3·All* slots still cap how many show in Stage + rail and the grid. Leaving Tabs re-tiles the windows so the free layout is usable. The style is not part of a saved layout or a scene (a scene tiles its windows by the current style).

**Dock, scenes and layouts** (both layouts): every window has a chip in the header's dock — the cockpit's taskbar: lit while it shows, a click brings it to the front (a laptop swaps it in for the one brought in last), **⊟** on a window (or its menu) sends it to the dock, where it keeps its page and state ("Keep loaded", on by default, keeps even the pages of docked windows running). The **scene bar** in the GM header (⚔ 🧭 🎭 📖 - icons only on a laptop under ~1500 px, the lit one is the scene applied last and the status bar names it; **Alt+Shift+1…4**) and the tiles on the empty cockpit apply a scene in one click. **A scene remembers your arrangement**: while a scene shows (Free windows style), the windows' places are kept in this browser per world, scene and screen class (by what each window shows, since ids change on every load); applying the scene again brings them back - when the memory covers every window that is showing, else it tiles afresh and says so - and **clicking the lit scene chip** forgets it and tiles afresh. **🧩 Layouts → ⚔ Offer Combat when a fight starts** (per browser, off by default) offers the Combat scene, as a message with a button, when a combat that was not running when the cockpit opened starts running (checked after live-sync pulses and once a minute; nothing moves by itself). The **🧩 Layouts** menu (Alt+L) holds the *scenes* — **⚔ Combat** (map · combat tracker · party · dice), **🧭 Exploration** (world map · party · quests · notes), **🎭 Roleplay** (the open NPC · party · notes · AI chat), **📖 Prep** (AI chat · find · notes · tables · calendar) — and the saved layouts (apply / delete / save the current windows under a name, replace asks first, at most 12), plus auto-arrange (windows that show only) and reset. A scene is a *view*: it shows exactly its windows (reusing the one of each kind you already have, adding a missing one — the first map / party, the most recent combat — and never inventing an NPC), tiles them with the first as the stage, and parks every other window in the dock — nothing is closed, so switching scenes never reloads a page. On a laptop only as many as the screen's slots show, the rest of the scene waits in the dock too. Which windows wait in the big screen's dock is saved as `parked: true` on the panel (the laptop's is `lap.parked`), per layout and per preset.
**Scrolling the workspace**: a window can be made taller than the screen and more windows kept open than fit - the workspace is as tall as its lowest window and scrolls. Besides its scrollbar (and the wheel over a title bar or a gap), **Alt + mouse wheel** scrolls it even over a window (the wheel alone scrolls the page in the window under it - or tick 🧩 Layouts → *Wheel scrolls the workspace* in this browser to turn that round: the plain wheel scrolls the workspace and Alt + wheel the page), **Alt + ↑ / ↓** scroll a screen (with Shift: to the top / bottom), and the status bar shows **▲ 1/2 ▼** while there is more to scroll to. Carrying or stretching a window to the top or bottom edge of the workspace scrolls it by itself, so a window is made taller than the screen with one drag; a window shown from the dock, the Windows list or Alt+1…9 (or just added or reopened) is scrolled into sight, and a maximised window is always in sight. How tall a window may be is the server's limit (8000 px, as for its position).
**Timer window**: presets (1 / 5 / 10 / 15 / 30 min start at once), a stopwatch, ±1 min, the time scales with the window (readable across the table) and is itself a button that starts and pauses it, a short window keeps the time and drops the presets first, then the controls; it keeps true time through a background tab, a sleeping laptop, a reload or an Undo-close, and when it goes off the time flashes, the window and its dock chip pulse, the tab title gets ⏰ and a toast stays until dismissed (a touch on the window dismisses it). **Pages inside windows** (`?embed=1`) use compact headings and padding (`body.nd-embed` rules in `static/style.css`), and the dice window drops its own title and sizes the tray so the buttons under it stay in view.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/cockpit` | GM | The cockpit workspace (window shell + per-world map/party pickers). GM-only. |
| GET | `/api/cockpit/workspace` | GM | The active world's saved workspace (`{"workspace": null}` if never arranged). |
| POST | `/api/cockpit/workspace` | GM | Save current panels + named presets. Sanitized (panel allowlist, geometry clamps, 24 panels/12 presets, 128 KB cap). A `page` panel (any page of the app as a window) keeps only a `ref` that is a path on this site — one leading `/`, never `//host`, a scheme, whitespace or a backslash, at most 120 characters — and is dropped otherwise. Any panel may keep `data.zoom` (an integer 50–200, stored only when not 100). A `timer` panel keeps its state in `data.timer` — `{mode: "down"|"up", minutes 1–600, running, done, endAt, startAt, remainMs, elapsedMs}`, the times in epoch milliseconds (wall-clock: a countdown is an end time, so a reload or another browser shows the true time left); every field is clamped, and no other panel type keeps a `timer`. Saved layouts (presets) never carry a running timer. `current` and each preset may carry `vp` (`{w, h}`, the workspace size in CSS px the layout was arranged for, 200–20000); another screen scales the layout from that size instead of using the pixels as they are (`static/js/cockpit-layout.js`). A missing or implausible `vp` is dropped. Each panel may also carry `parked` (`true` only) — the window waits in the **big screen's dock** — and `lap` — `{x, y, w, h, z, collapsed, parked}`, the same window's place in the **laptop layout** (clamped like the rest; `parked` = waiting in the dock) — and `current` / each preset `lvp`, the screen that laptop geometry was arranged for; the panel's own x/y/w/h/z/collapsed stay the big screen's. A panel without `lap` has not been arranged on a laptop yet (it waits in the dock there); malformed `lap` / `lvp` are dropped. |
| GET | `/player-cockpit` | GM / Player | The Player Cockpit — separate from the GM cockpit at /cockpit; the same window workspace rendered in player mode (own parties' vitals, visible quests, entity pages, dice, media). GMs can open it to see what the table sees. Optional `?pc=<character id>` opens it on that character: its My Character panel leads. A player's `?pc=` is honoured only for one of their OWN characters in this world. A **GM** may pass any character of the world and gets the cockpit as that character's player sees it — the owner's characters and the parties those belong to (just the one character if it has no owner); a character of another world is ignored. That view keeps its own saved layout, apart from the GM Cockpit's. Closing it (✕, desktop and phone layouts) returns to that character's sheet — or to the Player Characters list when opened without one. It has no nav entry of its own — it is reached from Player Characters: embedded as the **🎛 Cockpit** tab of the character hub (owner and GM view alike; `?pc=ID&embed=1` in an iframe, loaded when the tab is first opened) and linked from the Player Characters list. |
| GET | `/api/cockpit/player-board` | GM / Player | Player cockpit's live data: the caller's own parties (member vitals), own characters and the world's player-visible active quests. Hidden quests never leave the server. Optional `?pc=<character id>` is **GM-only** (ignored for players and for characters of another world): the same board for that character's owner. |
| POST | `/api/cockpit/ai/find/start` | GM | Starts an AI "find connected entities & notes" job — thinking + RAG always on; free-text query or a focused entity (the cockpit's 🔗 Find-connections button). Returns `{job_id}`. |
| GET | `/api/cockpit/ai/find/{job_id}` | GM | Polls the find job: running (elapsed), done (`{results: [{id, name, kind, reason}]}` — hallucinated ids filtered), or error. |

## Dice

`app/routers/dice.py` — the shared table dice roller: system-agnostic dice notation (`2d6+3`, `d20`, `4d8+2d6+1`) with a world-scoped roll log every member (players included) can read and write.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/dice` | Player | Dice roller page: notation form, quick-pick buttons, and the world's latest 50 rolls. |
| POST | `/dice` | Player | Rolls from the page form and redirects back (POST-redirect-GET; invalid notation round-trips as `?error=`). |
| POST | `/api/dice/roll` | Player | Rolls a notation string and appends the result to the world's roll log; returns the stored roll (per-die breakdown included). Optional `label` (<= 80 printable chars) says what the roll was for - set by tap-to-roll on a character sheet ("Intellect check — Mirabel") and shown in the log. |
| POST | `/api/dice/record` | Player | Logs a roll thrown on the 3D physics tray: `{notation, values}` where `values` are the faces the dice showed, in notation order (a d100 is one value, 1-100). Checked against the notation (right number of dice, each within its range) and stored exactly like a server roll; 400 otherwise. |
| GET | `/api/dice/history` | Player | The world's latest 50 rolls as JSON (newest first). |

## Private Direct Interactions

`rust/nd-gateway/src/direct_interactions.rs` — fixed `whisper`, `trade`, and `secret_roll`
kinds only.  World, group, membership and character ownership are checked server-side;
operation IDs are replay keys and mutations require the interaction's current revision.
Every direct-interaction response carries `Cache-Control: private, no-store`,
`Pragma: no-cache`, and `Vary: Cookie`.  GM audit exposes metadata only and never P2P
text, trade details or secret-dice answers.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/direct-interactions` | Player | Direct-interactions UI: whispers, trade proposals, secret rolls, presence and (for a GM) the queue. |
| POST | `/api/direct-interactions` | Player | Generic fixed-kind creator: body requires `kind`, `operation_id`, and the kind-specific strict payload. |
| POST | `/api/direct-interactions/whisper` | Player | Creates a private whisper (or a GM-queue whisper with `to_gm=true`). |
| POST | `/api/direct-interactions/trade` | Player | Creates a player/party equipment trade proposal; acceptance swaps the two characters' equipment atomically (the party stash is never touched). |
| POST | `/api/direct-interactions/secret-roll` | Player | Creates a private secret dice roll using the existing dice grammar; never adds to `/api/dice/history`. |
| GET | `/api/direct-interactions` | Player | Lists only interactions visible to the caller. |
| GET | `/api/direct-interactions/{id}` | Participant | Reads one private interaction if the caller is sender, recipient or queued GM. |
| POST | `/api/direct-interactions/{id}/read` | Audience | Marks an interaction read and advances its fixed state machine. |
| POST | `/api/direct-interactions/{id}/ack` | Audience | Alias action for read/ack. |
| POST | `/api/direct-interactions/{id}/respond` | Sender / Recipient | Adds private response text; requires `operation_id` and `revision`. |
| POST | `/api/direct-interactions/{id}/cancel` | Sender / GM Queue | Cancels a pending or queued interaction; requires `operation_id` and `revision`. |
| POST | `/api/direct-interactions/{id}/accept` | Recipient / GM | Atomically accepts a trade; stale revision or changed equipment returns `409`. |
| POST | `/api/direct-interactions/{id}/decline` | Recipient / GM | Declines a trade. |
| GET | `/api/direct-interactions/presence` | Player | Presence rows for the caller's active world/group. |
| POST | `/api/direct-interactions/presence` | Player | Updates presence status (`online` / `away` / `offline`) with an operation ID and optional revision. |
| GET | `/api/direct-interactions/gm/queue` | GM / Assistant / Owner | Lists GM-queue items for the active world/group. |
| POST | `/api/direct-interactions/gm/queue/{id}/claim` | GM / Assistant / Owner | Claims a queue item; requires `operation_id` and `revision`. |
| POST | `/api/direct-interactions/gm/queue/{id}/release` | GM / Assistant / Owner | Releases a claimed queue item. |
| POST | `/api/direct-interactions/gm/queue/{id}/resolve` | GM / Assistant / Owner | Resolves, declines or cancels a queue item. |
| GET | `/api/direct-interactions/audit` | GM / Assistant / Owner | Metadata-only audit: interaction ID, actor, kind/action, status and timestamps — no P2P body or trade/dice details. |

The `/api/interactions` and `/api/interactions/direct` forms are compatibility aliases
for the exact direct-interaction routes above; unknown kinds and catch-all plugin/action
paths are rejected.

## Parties

`app/routers/parties.py`

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/parties` | GM / Player* | Party list. *Read-only for a player once the GM opts them into "Parties" (`World.player_section_access_json`); off by default. |
| POST | `/parties/new` | GM | Creates a party (a named group of characters). |
| GET | `/parties/{party_id}` | GM / Player* | Party detail: members, shared loot, location. *Same opt-in as the list above; 404s for an id belonging to a world the viewer can't access. |
| POST | `/parties/{party_id}/edit` | GM / Assistant* | Saves the party: name + membership (full tier), notes and party goals (member tier may save those too). |
| POST | `/parties/{party_id}/ai-insights` | GM | Suggests inter-party bonds, tensions and a personal hook per member from the roster (races/classes/levels only, no secrets) — draft only, writes nothing. |
| POST | `/api/parties/{party_id}/members/toggle` | GM / Assistant | Toggles one membership (body `{kind: "pc"\|"entity", id?\|name?}` — the vitals strip's quick-add resolves names world-scoped). Structural change, full-edit tier. |
| POST | `/api/parties/{party_id}/rest` | GM / Assistant | Applies a rules Rest to every member PC, each by *its own system*. N&D sheets (core_rules.md §10): +½ max PP and MP (rounded down), ALL Shock; HP untouched (stims/medical). Built-in systems (`app/sheet_systems.py` `BUILTIN_SYSTEMS`): Asterion Short/Long Rest, Hunt in the Moonlight Stamina/Strain reset, the N&D stim counter. A custom system with no Rest rules is skipped. Optional JSON body `{"kind": "short"\|"long"}` (default `long`; 400 otherwise; systems with a single Rest apply it for either). Returns `{applied, snapshot, kind}`; the snapshot feeds `/rest/undo`. |
| POST | `/api/parties/{party_id}/rest/undo` | GM / Assistant | Restores the pre-Rest values from the client-held snapshot; only member PCs of this party are touched, and on a custom sheet only the fields a Rest of that system can change (`rest_touched_keys`) — a crafted snapshot can't rewrite anything else. |
| GET | `/parties/{party_id}/roster` | GM / Assistant* / Player* | Built from each member's own system (`parties._roster_table`): the vital (HP / Health / Flesh), conditions and — only when some member is a native N&D sheet — Shock, PP/MP, attributes, CA/Speed, edges, cyberware; custom-sheet members add their resource tracks and the system's comparison fields (`BUILTIN_SYSTEMS[slug]["roster"]`, else the first number/select fields). A system lacking a row shows a dash. *Full tier (Parties:edit assistant in their own world) always; a player only when the world's `players_see_party` is on AND Parties is readable. GM companions are shown to the GM only. |
| GET | `/parties/{party_id}/export.ndc` | GM | Every member character as one `.ndc` JSON array (same schema as the single-character export; imports into the Android app / desktop editor). Members on a custom sheet are skipped (listed in the `X-Skipped-Custom-Sheets` header). |
| GET | `/parties/{party_id}/summary` | Player* | One-page printable party card (vitals, conditions, goals, loot with holders, quests, notes) with print CSS — same visibility as the party detail page.
| POST | `/parties/{party_id}/delete` | GM / Assistant* | Deletes a party. *Assistants only with Parties:edit, and only for a party in the world they are currently active in. |
| POST | `/api/parties/{party_id}/loot` | GM / Assistant / Member | Edits the shared stash: `add {name, qty?, notes?}`, `remove`, `claim`/`unclaim {pc_id}`, `give {pc_id, qty?}` (moves the item — or `qty` of it — into that member's equipment; custom-sheet characters are refused). Items are addressed by stable `lid` (a vanished one is a 409); list `index` still works for old clients. A member-level player may claim/give only for their own character; bad input is a 400. World-scoped like the other party writes. |
| POST | `/api/parties/{party_id}/location` | GM / Assistant* | Sets the party's current in-world location. *Parties:edit, own active world only. |
| POST | `/api/parties/{party_id}/launch-combat` | GM / Assistant* | Creates a `CombatSession` pre-populated with this party's characters. *Parties:edit, own active world only. |
| GET | `/api/parties/{party_id}/vitals` | GM / Player* | Member-vitals as JSON (HP/temp/AC/level/resources per member; an N&D member also `shock` / `shock_max`, `null` on a custom sheet, whose `hp_id` names the template's vital track) — what live-sync refetches consume. *Same section-access rule as the party detail page. |

## Calendar

`app/routers/calendar.py` — an in-world calendar (custom epoch/months) for tracking campaign time.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/calendar` | GM / Assistant / Player* | Calendar view with logged events. *Read-only for a player once the GM opts them into "Calendar" (`World.player_section_access_json`); off by default. |
| POST | `/calendar/ai-day` | GM | Generates a day's atmospheric texture (weather, an omen, three sensory sights) for a date label — flavor text to read aloud or copy into an event; the calendar itself stays deterministic. |
| GET | `/calendar/agenda` | GM / Assistant / Player* | Every day with an event or icon pinned to it, across the whole calendar, sorted chronologically — the "days with content" table, since a many-year calendar can't be browsed month by month to find what's on it. *Same opt-in as the calendar view above. |
| GET | `/calendar/year` | GM / Assistant / Player* | Year overview (`?year=`, default the current year): every month as a small grid, days with events lit, an event count per month, links into the month view. *Same opt-in as the calendar view. |
| GET | `/calendar/event-jump` | GM / Assistant / Player* | Previous / next event (`?dir=prev\|next&from=<absolute day>`, default the current day): 303 to the month view with that day opened, or back to the starting month with `none=prev\|next` when nothing is left that way. Never changes the current day. *Same opt-in. |
| GET | `/api/calendar/search` | GM / Assistant / Player* | Search events by title, notes or linked entity / character / party / session name (`?q=`, `?near=<day>` ordering anchor, `?limit=` ≤ 50): JSON `{results: [{id, day, title, label, when, delta_days, href, …}], truncated}`, nearest first; `when` is measured from the current day. A player only matches entity names of entities visible to players. *Same opt-in. |
| GET | `/calendar/config` | GM / Assistant | Calendar configuration form (month names/lengths, starting date). |
| POST | `/calendar/config` | GM / Assistant | Saves calendar configuration: era name, `year_format` (`Year {year}` / `{year} {era}`), days per week and `weekday_names`, `months_json` (name, days, optional season + colour), `moons_json`, `holidays_json` (yearly holidays: name, month, day). Every part is cleaned by `app/calendar_config.py`; a part whose value is unusable is skipped, and weekday names / holidays / year format that are not sent are left as stored. |
| POST | `/calendar/ai-design` | GM | Drafts a whole calendar for the world (months, seasons, weekday names, holidays, moons, year format) from a short `brief` and the world's description; returns `{config}` cleaned for the settings form to fill in for review - saves nothing. A background AI task. |
| POST | `/api/calendar/events` | GM / Assistant | Adds an event on a given in-world date. |
| POST | `/api/calendar/events/{event_id}/delete` | GM / Assistant | Deletes an event. |
| POST | `/api/calendar/days/{day}/icons` | GM / Assistant | Attaches weather/condition icons to a calendar day. |
| POST | `/api/calendar/icons/{icon_id}/delete` | GM / Assistant | Removes a day icon. |
| POST | `/api/calendar/advance` | GM / Assistant | Advances the in-world "current date" by N days. |
| POST | `/api/calendar/set-date` | GM / Assistant | Sets the in-world "current date" directly from a (year, month, day-of-month) triple instead of an absolute day count. |

## Session schedule

`app/routers/schedule.py` — plan the real-world game night: anyone proposes time slots, everybody marks each one Yes / Maybe / No, a GM confirms one. Open to every member of the world (it is a table function, not content, so the per-section access matrix does not apply); everyone only ever votes as themselves. **Manager** below = GM, or an assistant / owner of the world. Times are UTC ISO-8601 (`…Z`); the page shows them in the viewer's own time zone.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/schedule` | Member | The planner page (poll cards with a participant × time matrix, a month overview, "Plan a session"). The page embeds the same state as `/api/schedule/state` and refreshes itself on every live-sync ping. |
| GET | `/api/schedule/state` | Member | `{me, participants, plans[{id, title, notes, location, duration_min, status open\|confirmed\|cancelled, created_by, can_edit, confirmed_slot_id, session_id, session_href, past, my_answered, slots[{id, starts_at, ends_at, proposed_by, can_delete, counts, votes{user_id: choice}, mine}]}], now}`. Votes of people who left the world do not count. |
| POST | `/api/schedule/plans` | Member | Starts a plan: `{title, notes?, location?, duration_min? (15-1440, default 180), slots?: [ISO times, max 20]}`. |
| POST | `/api/schedule/plans/{plan_id}/edit` | Creator / manager | Edits `title`, `notes`, `location`, `duration_min` (only the keys sent). |
| POST | `/api/schedule/plans/{plan_id}/slots` | Member | Proposes another time `{starts_at}` while the plan is open (a repeated time is not a second slot). |
| POST | `/api/schedule/slots/{slot_id}/delete` | Proposer / manager | Removes a time and the answers on it (the chosen time of a confirmed plan needs a reopen first). |
| POST | `/api/schedule/slots/{slot_id}/vote` | Member | `{choice: yes\|maybe\|no\|clear}` - always the caller's own vote. Once a plan is confirmed only the chosen slot takes answers (the RSVP); a cancelled plan takes none. |
| POST | `/api/schedule/plans/{plan_id}/confirm` | Manager | `{slot_id, create_session?, session_date?}` - picks the time; `create_session` also creates the session log once (`session_date` = the viewer's local date, else the slot's UTC date). |
| POST | `/api/schedule/plans/{plan_id}/reopen` | Manager | Back to an open poll (confirmed or cancelled), keeping all answers. |
| POST | `/api/schedule/plans/{plan_id}/cancel` | Creator / manager | Marks the plan cancelled. |
| POST | `/api/schedule/plans/{plan_id}/delete` | Creator / manager | Deletes the plan with its times and answers (a session log made from it stays). |
| GET | `/schedule/plans/{plan_id}.ics` | Member | One confirmed session as an iCalendar file (404 until a time is chosen). |
| GET | `/schedule/confirmed.ics` | Member | Every confirmed session from yesterday on as one iCalendar file. |

The next confirmed session also shows on the in-world calendar page and in each player's hub Schedule tab (`/api/characters/{id}/hub/schedule` gained `next_session`, `polls_waiting`, `schedule_href`).

## AI media rename

`app/routers/media_rename.py` (logic in `app/media_rename.py`, file tags in `app/media_meta.py`) — the AI scans audio clips, video clips and images and proposes better names; the GM reviews, applies in one batch, and can undo the batch. Clips are renamed through their `name`; an image gets a label (`MediaTitle`) that wins over the name the gallery would derive — files are never renamed on disk, so portraits and markdown embeds keep working. GM and assistants (content tier): every call needs the `audio` / `video` / `images` **edit** level for the kinds it touches. Clues read per item: current name, file name, album, attached entity / where an image is used, tags inside the file (ID3, MP4, FLAC, Ogg, WAV, PNG text / EXIF incl. the generation prompt of AI images, ffprobe as a fallback), lyrics, the stored transcript, optionally a short listen to an untranscribed clip and the picture / video poster for a vision model. Scanning writes nothing.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/media-rename` | GM / Assistant | The page: choose items (per kind, album filter, "needs work" hint), pick a style, review the proposals, apply, undo. `?kind=audio\|video\|image&album=<id>` preselects (linked from the Audio / Video / Images pages). |
| GET | `/api/media-rename/items` | GM / Assistant | `?kind=audio\|video\|image`, `?album=`, `?q=` → `{items[{kind, id\|url, name, filename, album, generic, …}], albums, truncated, generic_count}`; `generic` = the name says nothing searchable ("IMG_2041", "Recording 12", a file name). |
| POST | `/api/media-rename/suggest` | GM / Assistant | `{items:[{kind,id\|url}] (≤ 12), preset?, style?, pictures?, listen?}` → `{results[{kind, id\|url, old, new, changed, basis[], generic, note}], errors[]}`. Text items go to the model eight at a time, pictures one per call; nothing is changed. A background AI task ("Media names"). |
| GET | `/api/media-rename/summary` | GM / Assistant | `{audio\|video\|image: {total, needs_work}}` for the kinds the viewer may edit - the counts behind the Bulk panel. |
| POST | `/api/media-rename/select` | GM / Assistant | `{kinds:[…], scope: "needs_work"\|"all", album?}` → `{items:[{kind, id\|url}], count, capped}`: every matching item of the whole library (not one page), cut at 2000 (`capped`; `count` is the real total). `album` applies only when exactly one kind is asked for. |
| POST | `/api/media-rename/runs` | GM / Assistant | Start a **bulk run** in the background: `{items:[{kind,id\|url}] (≤ 2000), preset?, style?, pictures?, listen?}` → `{id}`. A durable job (`MediaRenameRun`, `app/media_rename_jobs.py`): it asks the model six items at a time (three with pictures), saves the proposals after every chunk, takes its AI-queue turn per chunk, survives closing the page and a server restart (resumes from the last saved chunk). Nothing is renamed by a run. |
| GET | `/api/media-rename/runs` | GM / Assistant | The world's latest runs: status (`pending\|running\|done\|cancelled\|error\|interrupted`), `done` / `total`, proposal and problem counts, who, when. |
| GET | `/api/media-rename/runs/{id}` | GM / Assistant | One run with its `results[]` (the proposals, same shape as `/suggest`) and `errors[]`. |
| POST | `/api/media-rename/runs/{id}/cancel` | GM / Assistant | Stops a running run, keeping the proposals gathered so far (400 if it is not running). |
| POST | `/api/media-rename/runs/{id}/delete` | GM / Assistant | Discards a finished run and its unreviewed proposals (400 while it is running). |
| POST | `/api/media-rename/apply` | GM / Assistant | `{renames:[{kind, id\|url, name}], run_id?}` (≤ 500) → `{batch_id, applied, skipped[{ref, reason}]}`. An empty name for an image clears its label. With `run_id`, the submitted proposals are removed from that run afterwards (a finished run with nothing left is deleted). |
| POST | `/api/media-rename/undo` | GM / Assistant | `{batch_id}` → `{restored, skipped[]}`; anything renamed again since is left alone; a batch is undone once. |
| GET | `/api/media-rename/history` | GM / Assistant | The latest applied batches (who, when, how many, examples, undone). |

## Maps

`app/main.py` — image-based maps with markers and region overlays.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/maps` | Player* | Map list for the active world. *On by default (`World.player_section_access_json` includes `"maps"` for every world unless the GM explicitly removes it) — the only one of the "Player World Access" toggles that starts opted-in, preserving Maps' original always-open behavior from before this toggle existed. |
| GET | `/maps/new` | GM / Assistant | New map form. |
| POST | `/maps/new` | GM / Assistant | Creates a map (optional `folder` form field files it in a folder; `match_size=1` sets the map to the uploaded picture's size). |
| POST | `/maps/{slug}/rename` | GM / Assistant | Renames a map. |
| POST | `/maps/{slug}/folder` | GM / Assistant | Files a map in a folder (`folder`, blank = top level; `back` = folder to return to). |
| POST | `/maps/schematic/{slug}/folder` | GM / Assistant | Files a schematic in a folder (`folder`, `back`). |
| POST | `/map-folders/rename` | GM / Assistant | Renames/moves a folder of the Maps page (`old`, `new`); everything under it follows. |
| POST | `/maps/{slug}/delete` | GM / Assistant | Deletes a map. |
| POST | `/maps/{slug}/upload` | GM / Assistant | Uploads/replaces the map's background image (`match_size=1` also sets the map to the picture's size, longest side up to 8000). |
| GET | `/maps/{slug}` | Player* | Map viewer with markers/regions. *Same "maps" opt-in as the list above (on by default). |
| POST | `/api/maps/{slug}/ai-markers/start` | GM | Starts AI marker generation for a Leaflet map — thinking + world-RAG on by default; the local model proposes `{label, note, lat, lng, color}` within the map bounds, deduplicated against existing markers. Returns `{job_id}`. |
| GET | `/api/maps/{slug}/ai-markers/{job_id}` | GM | Polls the job: running (elapsed), done (review-ready markers), or error. The viewer merges selected markers into the overlay via the existing `/overlay` route. |
| POST | `/api/maps/{slug}/overlay` | GM / Assistant | Saves marker/region overlay data. |
| GET | `/api/cartographer/map-overlays/{slug}` | GM | Reads an active-world image map's pins and regions for copying into a Map Maker project. |
| GET | `/api/cartographer/schematic-floors/{slug}` | GM | Reads active-world schematic floors, visible pins, floor links and solid lines and paths for copying into Map Maker. |
| POST | `/api/cartographer/playable-floors` | GM | Atomically groups prepared Map Maker floor copies in the active world and adds validated character-travel pins without replacing existing elements. |
| POST | `/api/cartographer/playable-preview` | GM | Inspects a Map Maker project and every linked playable floor, reporting project revision, missing copies, playable-side conflicts, and which artwork or geometry updates are available. |
| POST | `/api/cartographer/update-run` | GM | Starts, marks, reads or cancels a recoverable per-floor playable-scene update run; marks accept revision, patch hash and operation ID for stale/changed approval rejection. |
| GET, POST | `/api/cartographer/links` | GM | Lists active-world project links or links a newly copied project to an existing map (`project`, `kind`, `slug`). |
| GET, POST, DELETE | `/api/cartographer/bindings` | GM | Lists, creates/updates or deletes typed world-scoped entity bindings for Map Maker objects. |
| GET, POST | `/api/cartographer/publications` | GM | Lists or records revision-bound native Map Maker publication manifests; rejects cross-world entity bindings and unsupported runtime objects. |
| GET, POST | `/api/cartographer/scene-instances` | GM | Lists or creates campaign-specific live Map Maker scene instances. |
| GET, POST | `/api/cartographer/discoveries` | GM | Lists or records audience-specific Map Maker discoveries. |
| GET, POST | `/api/cartographer/runtime-objects` | GM | Lists or saves typed region behaviors, interactable props and encounter instances. |
| GET | `/api/cartographer/interop-status` | GM | Reports supported export targets, target-version verification status and known semantic losses. |

## Schematics

`app/main.py` — an SVG-based canvas editor for battle-map/dungeon layouts, with a live token-based player view.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/maps/schematic/new` | GM / Assistant | New schematic form. |
| POST | `/maps/schematic/new` | GM / Assistant | Creates a schematic (optional `folder`). |
| GET | `/maps/schematic/{slug}` | GM / Assistant | GM editor canvas. |
| POST | `/maps/schematic/{slug}/add-floor` | GM / Assistant | Adds an empty floor to the schematic's floor group, inheriting its canvas and grid settings; JSON body `{"label":"Upper Floor"}` (1–80 ASCII characters), returns the new `slug` and `url`. |
| POST | `/maps/schematic/{slug}/portal` | GM / Assistant | Creates reciprocal visible exit pins between two floors in the same group. JSON body: `destination_slug`, source `x`/`y`, destination arrival `destination_x`/`destination_y`, and optional `label`. |
| GET | `/maps/schematic/{}/preview.svg` | GM / Player* | Server-side SVG rendering of the schematic's elements (rooms, walls, tokens) for list-card previews; an uploaded background image is inlined as a data URI. Gated like the schematics list (maps section view). |
| POST | `/maps/schematic/{slug}/link-combat` | GM / Assistant | Links the schematic to a `CombatSession` for token sync. |
| POST | `/maps/schematic/{slug}/unlink-combat` | GM / Assistant | Removes the combat link. |
| POST | `/maps/schematic/{slug}/pull-combat` | GM / Assistant | One-way sync Combat → Map: creates/refreshes a token for every combatant in the linked combat. |
| POST | `/maps/schematic/{slug}/push-combat` | GM / Assistant | One-way sync Map → Combat: writes token HP/max HP/conditions back onto the linked combat's combatants. |
| GET | `/maps/schematic/{slug}/view` | Player | Read/interact-only player view (hides GM-only elements). |
| GET | `/maps/schematic/{slug}/view.json` | Player | Player-view state as JSON (refetched when the world's live counter moves; a 20 s poll is the safety net). Includes `fog` settings and, only while fog or darkness is on, the `walls` (a secret door arrives as a plain wall) and, only while darkness is above zero, the lights that are on (id, x, y, range, color, intensity - no labels). |
| GET | `/maps/schematic/{slug}/bg.webp` | Player (Maps view) | A STRICT map's picture with everything the party has not seen painted over (only for maps with fog + strict secrecy; 404 otherwise). Players are refused the original picture of such a map under `/uploads/` in every copy (other formats, `_thumb`, `_display`), wherever it is kept; only the GM and those who may edit Maps get it. Served with `Cache-Control: private, no-cache`, as is everything under `/uploads/schematics/`. |
| POST | `/api/maps/schematic/{slug}/move-token` | Player | Moves a token — a non-GM player may only move the one token linked to their own `PlayerCharacter`. Reaching a visible floor-exit pin transfers that character token to the paired floor and returns a `transition.url` for the player view. |
| PATCH | `/api/maps/schematic/{slug}/tokens/{token_id}` | GM / Player (owned token) | Linked scene runtime MVP: patches an existing token's position and optional combat-linked HP/max HP/conditions. Accepts `scene_rev` and `combat_rev`; stale values return 409 with current scene/combat state. |
| POST | `/api/maps/schematic/{slug}/pickup-item` | Player | A player picks up an entire item-token stack into their own character's inventory. |
| POST | `/api/maps/schematic/{slug}/buy-item` | Player | A player buys one stock row from a merchant token, deducting currency and reducing stock (row-level locked against concurrent buys). |
| POST | `/api/maps/schematic/{slug}/move-element` | GM / Player (owned or marked-movable) | Moves one fixed player-interaction target. Players may move only their own character token or an element marked `movable_by_players`/`player_movable`; text, booleans and non-finite coordinates are refused. Accepts `scene_rev`/`combat_rev` and `operation_id`. |
| POST | `/api/maps/schematic/{slug}/body-visibility` | GM / Player (owned or body element) | Sets `visible_to_players` on one element. Players may toggle their own token or a body/corpse element that is visible under strict secrecy. Accepts stale revisions and replays an exact `operation_id` without applying it twice. |
| POST | `/api/maps/schematic/{slug}/self-visibility` | Player | Toggles the player's own token visibility for the table and linked combat. The target must belong to the player's own character. |
| POST | `/api/maps/schematic/{slug}/drop-item` | Player | Drops an item from the player's own equipment or the world's party loot onto a visible map position, creating a visible item token. Quantities and coordinates are bounded and stale/operation-replay rules apply. |
| GET | `/api/maps/schematic/{slug}/interactions` | GM / Assistant (Maps edit) | Audits the last 200 fixed schematic player interactions for the active map: actor, action, target, revisions, status and replay/result JSON. `/maps/schematic/{slug}/interactions` is an alias. |
| POST | `/maps/schematic/{slug}/grid` | GM / Assistant | Saves the grid overlay type/config (none/square/hex). |
| POST | `/maps/schematic/{slug}/elements` | GM / Assistant | Saves the full canvas element list (shapes, tokens, labels). |
| POST | `/maps/schematic/{slug}/ai-build/start` | GM* | Starts an AI layout build as a background job (returns `{"job_id"}` immediately — reasoning + RAG + generation exceeds Cloudflare's ~100 s no-byte timeout, so the synchronous route 524'd). Description + optional sketch/floorplan images become validated, canvas-clamped canvas elements appended to (or replacing) the schematic. Form field `mode`: `plan` (the AI returns rooms, kinds, sizes and links; `app/map_layout.py` lays them out as floors, walls with door gaps, doors - locked red, secret hidden from players - and furniture, using the world's prop library where a name matches, on the map's own grid) or `draw` (default, the AI places raw shapes). |
| GET | `/maps/schematic/{slug}/ai-build/{job_id}` | GM* | Polls an AI build job: `running`, `done` (with the AUTHORITATIVE merged element list, totals, and in plan mode `title` and `warnings`), or `error` (with Studio's message). |
| POST | `/maps/schematic/{slug}/upload` | GM / Assistant | Uploads a background image. |
| POST | `/maps/schematic/{slug}/embed-image` | GM / Assistant | Embeds a picked image file directly into an element (data-URI, no separate upload round trip) — backs the editor's 🖼 Embed Image tool. |
| GET | `/maps/schematic/{slug}/rooms.json` | GM / Assistant (Maps edit) | The room-drawing tool's state (`{cell, ox, oy, cols, rows, cells:[id,run,...], spaces:[{id,name,kind}], marks:[[x,y,"h"\|"v",kind]]}`, `{}` when nothing is drawn). The floors and walls on the map are generated from it by the browser (`static/js/map-rooms.js`); this is what makes the drawing editable again. |
| POST | `/maps/schematic/{slug}/rooms` | GM / Assistant (Maps edit) | Stores that state, validated by `app/map_rooms.py` (at most 400 squares a side and 40,000 in all, runs that add up to the grid, known room kinds and mark kinds, marks only on real edges, unknown rooms and empty rooms dropped); `{}` clears it. 400 on anything that does not add up. |
| POST | `/maps/schematic/{slug}/rooms/detect` | GM / Assistant (Maps edit) | Finds the rooms enclosed by the map's stored walls (`app/rooms_from_walls.py`; needs a square grid; 400 otherwise, 422 when no walls close an area) and returns `{state, info}` in the room tool's form with `clear: true` (faint floors only: the picture already draws walls and doors, and the map's own walls are left alone). Nothing is stored until the editor saves it through `POST .../rooms`. |
| POST | `/maps/schematic/{slug}/break` | GM / Map member / exact player route | Idempotently breaks a breakable wall-mounted door/window or a breakable container element. Body `{kind:"wall",wall_id}` or `{kind:"element",element_id}` plus optional `scene_rev`/`combat_rev`/`operation_id`; live map state is updated with `broken`/`state:"broken"` and blocked movement/sight is released. Players are rejected for hidden/locked targets in strict secrecy. A real topology change runs one enabled physics tick in the same live scene update and bumps the scene once. |
| GET | `/maps/schematic/{slug}/physics.json` | GM / Assistant (Maps edit) | Reads normalized schematic physics v1: `{version:1,enabled,revision,tick,rooms:{room_id:{water,fire,gas,heat,pressure}},graph:{nodes,edges}}`. Room values are bounded integers 0–100; the graph is derived from room/wall state. `/physics` is also accepted as a GET alias. |
| POST | `/maps/schematic/{slug}/physics` | GM / Assistant (Maps edit) | Sets, ticks or resets simplified room physics. Body `{action:"set",revision?,enabled?,rooms?,room_id?,water?,fire?,gas?,heat?,pressure?}`; `{action:"tick",revision?,steps:1..16}`; or `{action:"reset",revision?,enabled?}`. Successful writes bump the live scene revision; stale `revision`/`rev`/`base_revision` values return 409. Invalid actions or step values return 400. |
| POST | `/maps/schematic/import-uvtt` | GM / Assistant (Maps edit) | Creates a schematic from a Universal VTT file (multipart `file`, optional `name`) with a re-encoded background, grid, walls and lights. For GM-only Map Maker copies, `project`, `floor` and `mode=create` link or reopen a copy; `mode=refresh` replaces only its artwork; `mode=geometry` replaces walls and lights only while their imported baseline is unchanged; `mode=ensure` prepares a matching copy for floor linking. Optional `elements` JSON imports approved rich PC/entity/item/merchant tokens. Changed dimensions, grid or background are refused. |
| GET | `/maps/schematic/{slug}/walls.json` | GM / Assistant (Maps edit) | The editor's wall data: `{walls:[{id,pts,kind,state?}], fog:{enabled,range,epoch,darkness,personal}, lights:[...]}` - ALL walls, secret doors included, and ALL lights, switched-off ones too (the GM knows). Another world's map is 404. |
| POST | `/maps/schematic/{slug}/walls` | GM / Assistant (Maps edit) | Replaces the map's walls (`{"walls":[{id?,pts:[[x,y],..],kind?:wall\|door\|window\|secret,state?:open\|closed}]}`). Validated by `app/map_walls.py`: finite numbers only, kept on the canvas, at most 5,000 walls / 200 points each. Bumps the live counter. |
| POST | `/maps/schematic/{slug}/fog` | GM / Assistant (Maps edit) | Fog and lighting settings: `{"enabled"?:bool,"range"?:squares (0 = to the nearest wall),"darkness"?:0..0.95 (how dark it is where no light reaches; 0 = daylight, lights do nothing),"personal"?:squares (the lantern every character carries),"strict"?:bool,"reset"?:true}`; `reset` raises the epoch so every browser forgets what it explored. Fog is table-trust: players' browsers are sent the walls (a secret door as a plain wall, see `schematic_payload.fog_payload`) only while fog or darkness is on, unless `strict` is set (with fog on): then the server sends players only what the party has seen (`app/map_strict.py`). |
| POST | `/maps/schematic/{slug}/door` | GM / Assistant (Maps edit) / exact player route | Opens or closes a door (`{"wall_id","state"?}`), a secret door included; live for players and the table screen. Players need an unlocked, visible door and cannot unlock it or set `broken` directly. An exact `operation_id` is replayed; stale `scene_rev`/`combat_rev` values return 409. A plain wall is 404. A state change that opens, closes or breaks the topology runs one enabled physics tick and bumps the live scene once. |
| POST | `/maps/schematic/{slug}/lights` | GM / Assistant (Maps edit) | Replaces the map's lights (`{"lights":[{id?,x,y,range (squares),color?:"#rrggbb",intensity?:0.1..1,on?:bool,label?}]}`): finite numbers only, kept on the canvas, at most 60 (`app/map_walls.py` `clean_lights`). Bumps the live counter. |
| POST | `/maps/schematic/{slug}/light` | GM / Assistant (Maps edit) | Switches one light on or off, live for players and the table screen (`{"id","on"?}`; flips it when `on` is left out). An unknown id is 404. |
| GET | `/api/maps/props` | GM / Assistant (Maps edit) | The world's map-object library for the editor's Props palette: `{props:[{id,name,tags,url,kind,px_w,px_h,cells_w,cells_h}], limit}`. |
| POST | `/api/maps/props/upload` | GM / Assistant (Maps edit) | Several pictures of map objects at once (multipart `files`, optional `cells_w` = width in squares for the batch). PNG, JPG, WebP, GIF (first frame), AVIF, BMP, TIFF are decoded, trimmed of transparent margins, shrunk to 1024 px and stored as WebP; SVG is rebuilt from an allow-list (no script, no external references, no entities) and refused whole if anything is off. Up to 25 files and 12 MB each, 500 objects per world. Returns `{added[], refused[{file,reason}]}` - one bad file never loses the others. |
| POST | `/api/maps/props/{id}/update` | GM / Assistant (Maps edit) | Rename an object, set its tags or its footprint in squares (`name`, `tags`, `cells_w`, `cells_h`; quarter-square steps, 0.25-40). Another world's object is 404. |
| POST | `/api/maps/props/{id}/delete` | GM / Assistant (Maps edit) | Removes the library entry; the file is kept while any map of the world still uses it (`file_kept`). |
| POST | `/maps/schematic/{slug}/rename` | GM / Assistant | Renames a schematic. |
| POST | `/maps/schematic/{slug}/delete` | GM / Assistant | Deletes a schematic. |

## Investigation Boards

`app/main.py` + `app/routers/boards_generate.py` — node-and-edge relationship graphs for factions, story threads, or reference maps.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/boards` | GM / Assistant | Board list. |
| GET | `/boards/new` | GM / Assistant | New board form. |
| POST | `/boards/new` | GM / Assistant | Creates a blank board. |
| GET | `/boards/{slug}` | GM / Assistant | Board canvas (nodes/edges editor). |
| GET | `/boards/{slug}/notes` | Anyone who may see the board | The board's nodes as notes to read (list / cards / outline / reader); plain escaped text. |
| POST | `/boards/{slug}/save` | GM / Assistant | Saves the node/edge layout. |
| POST | `/boards/{slug}/delete` | GM / Assistant | Deletes a board. |
| GET | `/boards/{slug}/export` | GM / Assistant | Exports the board as JSON. |
| POST | `/boards/generate-orgs` | GM / Assistant | Auto-generates a faction/organization relationship board from `organization`-kind entities and their links (radial cluster layout, plus keyword-classified allies/enemies/controls/rivals edges inferred from entity text). |
| POST | `/boards/generate-mystery` | GM / Assistant | AI investigation board: describe a mystery (form `premise`, optional `title`/`replace`) and the chat model proposes victim/suspects/witnesses/locations/clues/motives and their connections as a normal editable board. Defensive JSON parse (fences, trailing prose, truncated replies); nothing auto-commits to lore Entities — the board itself is the review surface. |
| GET | `/api/orgs/graph` | GM / Assistant | The same faction-graph data as JSON without saving a board — for external use. |
| POST | `/boards/generate-dreamlands` | GM / Assistant | Generates a fixed, bundled 50-location geographic atlas of the Dreamlands (reference content, not derived from world data). |

## King in Yellow & Dreamlands

`app/routers/lore_extras.py` — two bundled GM-facing lore extras: a static Dreamlands write-up, and an AI-assisted King in Yellow play generator with a saved-play library used as style RAG. Both are **off by default** (`AppSettings.dreamlands_enabled` / `.king_in_yellow_enabled`) — a GM turns them on from Settings > System > Optional extras, which also un-hides their nav links under 🎯 Tools. Hitting either page URL directly while disabled renders a small "enable this in Settings" page instead of a 404, so an old bookmark/link doesn't just break.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/dreamlands` | GM | Dreamlands atlas write-up (links to the generated board above). Shows a disabled-state page unless `dreamlands_enabled`. |
| GET | `/king-in-yellow` | GM | King in Yellow page: generator + saved-play library. Shows a disabled-state page unless `king_in_yellow_enabled`. |
| GET | `/api/kiy/inspirations` | GM | Fetches public-domain King in Yellow research/reference material from several sources in parallel (each independently fault-tolerant) to seed generation. |
| GET | `/api/kiy/plays` | GM | Lists saved generated plays. |
| POST | `/api/kiy/plays` | GM | Saves a generated (or edited) play to the library. |
| DELETE | `/api/kiy/plays/{play_id}` | GM | Deletes a saved play. |
| POST | `/api/kiy/generate` | GM | Streams a newly generated two-act King in Yellow play (SSE), using fetched inspirations plus 1-2 random saved plays as style reference. |
| POST | `/api/kiy/build-model` | GM | Fine-tunes a local Ollama model from the entire saved-play library (requires a real local Ollama daemon — unavailable, e.g., on Android). |

## Handouts

`app/routers/handouts.py` — printable/shareable single-entity handout pages.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/handout/{entity_id}` | GM | Single printable handout for one entity. |
| GET | `/handouts` | GM | Gallery of handout-eligible entities. |
| GET | `/display` | GM | **Second screen** — the bare, black window to put on a second monitor (`app/routers/display.py`, `templates/display.html`). Shows whatever the GM last sent: an image (contained, with title/caption, scroll-zoom + drag-pan) or a text card; follows the stage live over SSE with a `BroadcastChannel` nudge and a slow poll fallback; click / `F` = fullscreen; keeps the monitor awake. Pinned to a world with `?w=`. |
| GET | `/api/display/state` | GM | The world's stage: `{seq, current, recent[]}` (history newest-first, 12 max, no duplicates). |
| GET | `/api/display/stream` | GM | SSE of that state (`event: state`, a full snapshot on connect and on every change, keep-alive comments; `event: mood`, without a name, when the world's mood changes). |
| POST | `/api/display/show` | GM | Puts something on the screen. JSON `{"kind":"image","url","title"?,"caption"?}` (url: a site-local `/path` or `http(s)://`, never `javascript:`/`data:`/`//host`), `{"kind":"text","text","title"?}` (rendered with the safe markdown pipeline), or `{"kind":"entity","entity_id","mode"?:"image"\|"text"}`, or `{"kind":"map","slug"}` (a live map of this world, shown at `/display/map/{slug}`) — an entity shows its image (else its text), and its text is stripped of `[gmonly]` / `:::gm` parts because the screen is what the table sees. Another world's entity is 404. Bumps the live counter. |
| POST | `/api/display/clear` | GM | Blanks the screen (history is kept). |
| GET | `/display/map/{slug}` | GM | **A live map for the table's TV**, shown inside the second screen when the GM sends a map (`templates/schematic_tv.html`). A bare page: whole-map view with wheel/pinch zoom and drag pan, or **true scale** (`S`: one grid square = one inch; `D` asks the screen's diagonal in inches, kept in that browser; a hex is one inch flat to flat). Follows the world's change counter (`/api/live`) with a 20 s poll as the safety net. Another world's map is 404. |
| GET | `/display/map/{slug}/data.json` | GM | What that page draws: `{elements, image_url, canvas:{w,h,bg}, grid_type, grid_config, fog, walls}`. Elements go through `schematic_payload.player_visible`, so hidden elements and tokens not visible to players never leave the server. |
| POST | `/handouts/print` | GM | Generates a combined multi-entity printable page. |

## Audio Library

`app/routers/audio.py` — a per-world tree of GM-uploaded audio clips (ambiance, sound effects, NPC voice lines, recorded handouts), organized into nested albums (`AudioAlbum`/`AudioClip` in `app/models.py`). Unlike Images (GM-only end to end), the library itself is player-safe: a player sees a read-only view filtered to `visible_to_players=True`, same default-visible convention as an `Entity`. Upload/edit/delete/album management are GM-or-Assistant (enforced in each handler; a GM-Assistant — see the Auth model — may manage clips like a GM, but always sees only what a player sees).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/audio` | Player | Top-level clip/album list for the active world. |
| GET | `/audio/albums/{album_id}` | Player | One album's clips and sub-albums, with a breadcrumb. |
| POST | `/audio/albums/new` | GM / Assistant | Creates an album (optionally as a child, via `parent_id`). |
| POST | `/audio/albums/{album_id}/rename` | GM / Assistant | Renames an album. |
| POST | `/audio/albums/{album_id}/delete` | GM / Assistant | Deletes an album, cascading to its sub-albums and their clips (and files). |
| POST | `/audio/upload` | GM / Assistant | Uploads one audio clip (single request, up to `MAX_AUDIO_UPLOAD_BYTES`). |
| POST | `/audio/upload/chunk`, `/audio/upload/complete` | GM / Assistant | Client-split large-upload pair (see `app/uploads.py`) for a clip too big for a single request behind a reverse proxy's body-size cap. |
| POST | `/audio/{clip_id}/edit` | GM / Assistant | Updates a clip's name/description/visibility/album. |
| POST | `/api/audio/bulk-organize` | GM / Assistant | Moves up to 500 selected world clips to an album and/or changes player visibility. |
| POST | `/audio/{clip_id}/attach` | GM / Assistant | Attaches the clip to a lore entity (form `entity_id`; empty detaches) — the clip then renders in that entity page's 🎧 Media section. Clip and entity must share a world. |
| POST | `/audio/{clip_id}/transcribe` | GM / Assistant | Generates an AI transcript through Unsloth Studio's speech-to-text (`app.ai.transcribe_audio_with_subtitles`). Studio returns text without timestamps, so no subtitle track is produced and an existing one is kept. Synchronous; overwrites the existing transcript. |
| POST | `/audio/{clip_id}/delete` | GM / Assistant | Deletes a clip and its file. If it's the clip currently playing for players (below), clears that broadcast too. |
| POST | `/audio/{clip_id}/play-for-players` | GM / Assistant | Pushes a clip (must already be `visible_to_players`) to every player's screen to auto-play in a persistent floating widget that survives page navigation — same broadcast mechanism as the image Spotlight (`/images/spotlight`), reported via `GET /api/spotlight`'s `audio_*` fields. Optional `loop` form field. |
| POST | `/audio/now-playing/stop` | GM / Assistant | Stops the current "play for players" broadcast for everyone. |
| GET | `/api/audio/clips` | Player | JSON clip listing for the soundboard/picker UIs, visibility-filtered. |

## Video Library

`app/routers/video.py` — the video counterpart to the Audio Library above (a recorded cutscene, a handout clip, an NPC video message), same album-tree/visibility/chunked-upload shape (`VideoAlbum`/`VideoClip` in `app/models.py`). Two real differences from Audio: `VideoClip.poster_url` is a best-effort ffmpeg-generated thumbnail frame (nullable — a missing poster just means the `<video>` element falls back to its own native preview frame, never a failed upload), and an opt-in per-world AV1 conversion pass on upload for space savings (`World.video_convert_enabled`/`video_convert_max_height`/`video_convert_bitrate_kbps`) — same graceful-degradation contract as the poster: an unavailable AV1 encoder just keeps the original file, never a failed upload. Upload size defaults to 2 GB (`MAX_VIDEO_UPLOAD_BYTES`, separate from audio's own limit). Unlike Audio, there is no "broadcast to players" analogue to `/audio/{clip_id}/play-for-players` — deliberately out of scope, not an oversight; see `video.py`'s own module docstring.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/video` | Player | Top-level clip/album list for the active world; the space-saving conversion settings panel appears here (GM only) but not inside an album. |
| GET | `/video/albums/{album_id}` | Player | One album's clips and sub-albums, with a breadcrumb. |
| POST | `/video/settings` | GM | Saves the world's AV1 conversion preferences (on/off, max height, target bitrate) — applies to future uploads only. |
| POST | `/video/albums/new` | GM / Assistant | Creates an album (optionally as a child, via `parent_id`). |
| POST | `/video/albums/{album_id}/rename` | GM / Assistant | Renames an album. |
| POST | `/video/albums/{album_id}/delete` | GM / Assistant | Deletes an album, cascading to its sub-albums and their clips (and files). |
| POST | `/video/upload` | GM / Assistant | Uploads one video clip (single request, up to `MAX_VIDEO_UPLOAD_BYTES`); converts to AV1 if the world has opted in, then generates a poster frame best-effort. |
| POST | `/video/upload/chunk`, `/video/upload/complete` | GM / Assistant | Client-split large-upload pair, same as the Audio Library's. |
| POST | `/video/{clip_id}/edit` | GM / Assistant | Updates a clip's name/description/visibility/album. |
| POST | `/api/video/bulk-organize` | GM / Assistant | Moves up to 500 selected world clips to an album and/or changes player visibility. |
| POST | `/video/{clip_id}/attach` | GM / Assistant | Attaches the video to a lore entity (form `entity_id`; empty detaches) — renders in that entity page's 🎧 Media section. Clip and entity must share a world. |
| POST | `/video/{clip_id}/transcribe` | GM / Assistant | Generates an AI transcript through Unsloth Studio — same as the Audio Library's, and works directly on the video file (Studio decodes its audio track). |
| POST | `/video/{clip_id}/delete` | GM / Assistant | Deletes a clip and its file (and poster, if one was generated). |
| POST | `/api/video-jobs/start` | GM | Starts an AI video generation via Studio's `/v1/videos` as a durable background job (`{prompt, model?, seconds?, size?, name?}`); returns the job id immediately. |
| GET | `/api/video-jobs` | GM | This world's video generation jobs (latest 20), with the finished clip's URL once done. |
| POST | `/api/video-jobs/{job_id}/cancel` | GM | Cancels an in-flight video job (the Studio-side generation itself keeps running; nd-world just stops polling). |
| DELETE | `/api/video-jobs/{job_id}` | GM | Removes a finished/cancelled job row — the VideoClip it produced stays in the library. |

## Gallery (Images)

`app/routers/gallery.py` — a per-world image library organized into albums (`ImageAlbum`/`Image` in `app/models.py`), GM end to end and now open to a GM-Assistant as well (unlike the Audio/Video libraries it has no player-facing read tier): the gallery is the asset workspace feeding portraits, maps, handouts, and the Spotlight broadcast.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/images` | GM / Assistant | Image gallery for the active world (album grid + loose images). |
| GET | `/images/albums/{album_id}` | GM / Assistant | One album's images. |
| POST | `/images/albums/new` | GM / Assistant | Creates an album. |
| POST | `/images/albums/{album_id}/rename` | GM / Assistant | Renames an album. |
| POST | `/images/albums/{album_id}/delete` | GM / Assistant | Deletes an album. |
| POST | `/images/albums/{album_id}/upload` | GM / Assistant | Uploads images directly into an album. |
| POST | `/images/albums/upload/chunk` | GM / Assistant | Receives one part of a large (>100 MB) album image split client-side; reassembled by `/images/albums/upload/complete`. |
| POST | `/images/albums/upload/complete` | GM / Assistant | Reassembles a chunked album image upload (converted + thumbnailed) and attaches it to the album; returns `{"url": ...}`. |
| POST | `/images/albums/{album_id}/add` | GM / Assistant | Adds existing uploaded images to an album. |
| POST | `/images/albums/{album_id}/remove` | GM / Assistant | Removes an image (`{url}`) or several (`{urls:[…]}`) from an album; the files are kept. |
| POST | `/images/albums/{album_id}/move` | GM / Assistant | Moves an image to a different album. |
| POST | `/images/delete` | GM / Assistant | Deletes an uploaded image. |
| POST | `/images/delete-many` | GM / Assistant | `{urls:[…≤500]}` — deletes every selected image that is unused; the rest are skipped and listed. Reply `{deleted, skipped:[{url,reason}]}`. |
| POST | `/images/spotlight` | GM / Assistant | Broadcasts an image to every open tab in the world (lightbox popup — players included). Body `{url}` — only an image that belongs to the world (album, portrait, page…) is accepted, else 404. Returns `{ok, version}`; the GM's lightbox **👥 Send to players** button uses it without reloading and tells its own poller the version (`ndSpotlightSeen`). |
| POST | `/images/spotlight/clear` | GM / Assistant | Stops the current spotlight broadcast. Returns `{ok, version}` (the lightbox button turns into **⏹ Stop showing to players** while the image on screen is the one being broadcast). |
| GET | `/api/gallery/browse` | GM / Assistant | JSON album/image listing for picker UIs. |

## Player groups

Several tables in one world (see docs/FORK_STATUS.md). GM only; plain form POSTs that redirect back to `/groups`.

| Method | Path | Auth | Description |
|---|---|---|---|
| GET | `/groups` | GM | The groups of the active world and which group each member plays in. |
| POST | `/groups/new` | GM | Adds a group (`name`). |
| POST | `/groups/{id}/rename` | GM | Renames a group (`name`). |
| POST | `/groups/{id}/delete` | GM | Deletes a group (`move_to` = hidden (default) / shared / another group id: where its table content goes): its players become unassigned, entities limited only to it become GM-only. |
| POST | `/groups/switch` | GM / Assistant | The top bar's "Playing: <group>" chooser (`group_id`, blank = every group, `next` = where to go back to): sets/clears the `active_group` cookie. |
| POST | `/groups/move-content` | GM | Re-files table content in bulk (`source`, `target` = shared / hidden / group id; `table` = one kind or `all`). |
| POST | `/groups/members/{id}` | GM | Puts a member (user id) in a group (`group_id`, blank = no group); group-limited entities follow. |

## Pages

`app/routers/pages.py` — GM-authored static document pages (house rules summaries, player guides, custom handouts) organized into albums, rendered from their source file. Player-readable once published.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/pages` | Player | Pages list for the active world. |
| GET | `/pages/{doc_id}` | Player | Renders one page. |
| GET | `/pages/{doc_id}/download` | Player | Downloads a page's raw .html file (`Content-Disposition: attachment`) — same visibility gate as viewing it; a player sees this only for a page already `visible_to_players`. |
| POST | `/pages/{doc_id}/edit` | GM / Assistant | Saves page edits (name/description/visibility/album). |
| POST | `/pages/{doc_id}/delete` | GM / Assistant | Deletes a page and its file. |
| POST | `/pages/upload` | GM / Assistant | Uploads a page source file (single request). |
| POST | `/pages/upload/chunk`, `/pages/upload/complete` | GM / Assistant | Client-split large-upload pair for a page file over the direct threshold. |
| POST | `/pages/albums/new` | GM / Assistant | Creates a pages album. |
| POST | `/pages/albums/{album_id}/rename` | GM / Assistant | Renames a pages album. |
| POST | `/pages/albums/{album_id}/delete` | GM / Assistant | Deletes a pages album. |
| GET | `/pages/albums/{album_id}` | Player | One pages album's contents, with a breadcrumb. |

`app/routers/character_sheets.py` — a player's personal, fillable copy of a page the GM has marked as a character sheet template (a checkbox on the Pages upload/edit form). Access is GM + the owning player only everywhere below — not GM-Assistant, not another player.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/pages/sheets` | Player | "My Character Sheets" — the caller's own sheets; GM sees every sheet in the world, grouped by owner. |
| POST | `/pages/sheets/new` | Player | Creates a fillable sheet from a template (`template_id`, optional `player_character_id`/`name`); redirects to its editor. |
| GET | `/pages/sheets/{sheet_id}` | Owner / GM | The fill-in editor page (sandboxed iframe + Saving indicator + rename/PC-link/download/delete controls). |
| GET | `/pages/sheets/{sheet_id}/render` | Owner / GM | The template's HTML with the auto-save bridge script + this sheet's saved data injected, served with the same sandboxed CSP/X-Frame-Options headers as an uploaded page. |
| POST | `/pages/sheets/{sheet_id}/save` | Owner / GM | Saves the sheet's field data (JSON body `{"data": {...}}`) — called by the auto-save bridge on every debounced change. |
| POST | `/pages/sheets/{sheet_id}/edit` | Owner / GM | Renames the sheet and/or changes its linked `PlayerCharacter`. |
| POST | `/pages/sheets/{sheet_id}/delete` | Owner / GM | Deletes the sheet (the template file itself is untouched). |
| GET | `/pages/sheets/{sheet_id}/download` | Owner / GM | Downloads the filled sheet as a standalone `.html` file (`Content-Disposition: attachment`). |

| GET | `/api/tables.json` | Member of the world (session) | Tier-1 read route for the nd-cartographer studio: every table visible in this world with its entries `{id, name, slug, category, entries:[{label, weight}]}`. Read-only. |
## Random Tables

`app/routers/tables.py` — GM-authored roll tables (loot, encounters, NPC names, etc.).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/tables` | GM / Assistant / Player* | Table list. *Read-only for a player once the GM opts them into "Random Tables" (`World.player_section_access_json`); off by default. |
| GET | `/tables/new` | GM / Assistant | New table form. |
| POST | `/tables/new` | GM / Assistant | Creates a table. |
| POST | `/tables/generate-ai` | GM / Assistant | AI random-table generator: describe the table (form `description`, `count` 4-30, `category`) and the chat model writes the entries; creates the RandomTable and redirects to its edit page for review. |
| GET | `/tables/{table_id}/edit` | GM / Assistant | Edit form. |
| POST | `/tables/{table_id}/edit` | GM / Assistant | Saves table edits. |
| POST | `/tables/{table_id}/delete` | GM / Assistant | Deletes a table. |
| GET | `/api/tables/options` | GM | The world's roll tables (name + entry count) as JSON for the GM Cockpit's quick-roll panel. |
| POST | `/api/tables/{table_id}/roll` | GM / Assistant / Player* | Rolls on a table and returns the result. *Once "Random Tables" is opted in, this is the one action a player gets — creating/editing/deleting tables stays GM/Assistant-only. A built-in table (`world_id=NULL`) is rollable by anyone regardless of which world's toggle is checked. |
| GET | `/tables/export` | GM / Assistant | Exports all tables as JSON. |
| POST | `/tables/import` | GM / Assistant | Imports tables from JSON. |

## Rules

`app/main.py` — the per-world core-rules document (falls back to bundled N&D rules). Rendered by `app/rules_render.py`: `:::` directive blocks (`tip`/`note`/`warning`/`danger`/`lore`/`collapse`/`gm` — themed callouts, a click-to-open section, and a GM-only block that is removed server-side for players), `statblock` fenced blocks (name + label/value rows + copy button), and an optional per-world `rules_json` overlay (section icons/titles/visibility + tabs; never included in downloads).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/rules` | Player | Rendered rules page with an auto-generated table of contents, section filtering via the search box, and optional tabs from the world's `rules_json` overlay. |
| GET | `/rules/download.md` | Player* | Downloads the rules as a `.md` file (pure Markdown source — no overlay, directives left as written). GM always; a player only once the world's `players_can_download_rules` toggle is on (`world_edit.html`) — 403 otherwise. |
| GET | `/worlds/{world_id}/rules/edit` | GM | Rules edit form (raw Markdown + `rules_json` overlay textarea, with a directives/overlay cheatsheet; shows why a stored overlay is being ignored, if it is). |
| POST | `/worlds/{world_id}/rules/edit` | GM | Saves rules Markdown plus the optional `rules_json` overlay (blank clears it; invalid JSON or wrong shape → 400 with the parse error). |
| POST | `/worlds/{world_id}/rules/import` | GM | Imports rules from a JSON file shaped `{"rules_md": "...markdown..."}`. |
| POST | `/worlds/{world_id}/rules/overlay/suggest` | GM | Builds a starting `rules.json` `tabs` overlay from the POSTed (not yet saved) `rules_md`: one tab per top-level heading, with every nested chapter's slug included automatically — the "🪄 Auto-build tabs from headings" button on the edit page. |

## Search

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/search` | Player | Full-text search across entity names, tags, summaries, and body text, filtered to what the caller may see. |
| GET | `/api/spotlight` | Player | Current spotlight image + version counter, plus the `audio_*` "Now Playing" broadcast fields (`/audio/{id}/play-for-players`) — polled by every open tab so a GM's broadcast pops up for players too. |

## Import / Export

`app/main.py`, `app/routers/importer.py`, `app/routers/export.py` — bulk content import, and split/structured export for external tooling.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/import` | GM / Assistant | Import page: JSON bulk import, bulk image matching, bulk AVIF/WebP re-encode. |
| POST | `/api/import` | GM / Assistant | Legacy single-shot bulk JSON import endpoint. |
| POST | `/api/import/images` | GM / Assistant | Bulk portrait/art import — files matched by filename to existing entities. |
| POST | `/api/import/detect` | GM / Assistant | Inspects an uploaded JSON payload and classifies each item's likely kind/shape before import. |
| POST | `/api/import/execute` | GM / Assistant | Executes a reviewed/confirmed bulk import. |
| POST | `/api/import/convert-images` | GM / Assistant | Retroactively re-encodes every image already in the active world (entity/character art, schematic/board images, gallery albums, maps) to a target format (AVIF/WebP/PNG/JPG). Preserves each image's readable filename (see `app/uploads.py`'s `unique_upload_filename`) — only the extension changes — and rewrites every reference to that image consistently, even one shared across an entity and a gallery album. |
| GET | `/api/worlds/{world_id}/content-pack` | Player | A world's homebrew races/professions/feats/items as JSON, for the NeonDragonsApp Android app's content sync. |
| GET | `/export` | GM | **Export & Backup hub page** — one place linking Full Backup, World Book, World JSON (single/split), and Import, each with a one-line explanation of when to use it. Replaces the old scattered nav/world-card export buttons. |
| GET | `/export/book.zip` | GM | Downloads a zip containing a readable HTML "book" export of the active world's lore (entities, boards, maps, rules) — linked from the hub above. |
| GET | `/worlds/{world_id}/export/split` | GM | Split-export landing page — links to per-kind/per-resource JSON files below. |
| GET | `/worlds/{world_id}/export/rules.json` | GM | This world's rules as JSON. |
| GET | `/worlds/{world_id}/export/player-characters.json` | GM | All player characters in this world as JSON. |
| GET | `/worlds/{world_id}/export/entities/{kind}.json` | GM | All entities of one kind as JSON. |
| GET | `/worlds/{world_id}/export/templates/{template_id}.json` | GM | One Sheet Template as JSON. |
| GET | `/export/foundry.json` | GM | Foundry VTT import pack for the whole active world. |
| GET | `/export/rules-and-notes.md` | GM | Downloads the world's rules plus all its notes as one Markdown file: the world's Notes (entities of kind `note` — lore, session notes, rumors…) in full under `## Notes`, then every note pinned to an entity under `## Entity notes`. Everything is included unfiltered, hidden-from-players notes too. |
| GET | `/export/training.ndtrain` | GM | Downloads the active world's **Training Bundle**: a zip of JSON/JSONL/Markdown members holding all of its text (entities with raw `[gmonly]` tags, notes, relations, rules, sessions, facts, quests, tables, enabled AI instructions, characters) for ND Lore Forge, the program that fine-tunes a small model on the world. Includes GM secrets; no accounts, images or private notes. Format: [TRAINING_BUNDLE_FORMAT.md](TRAINING_BUNDLE_FORMAT.md). |
| GET | `/lore-forge` | GM (Python-free image only) | **Lore Forge**, embedded: the management page for the in-app ND Lore Forge trainer (install / training environment / fine-tune runs / GGUF export / install-model / use-model / uninstall). No Python counterpart — the hybrid image forwards (404). |
| GET | `/lore-forge/status` | GM (Python-free image only) | Lore Forge's state as JSON: installed, training environment, model catalog, presets, methods (incl. DoRA / RS-LoRA / LoftQ), runs with live progress, job statuses. |
| POST | `/lore-forge/install` | GM (Python-free image only) | One-click install: downloads the Llm-training worker code from GitHub into the database folder (or copies `ND_LORE_FORGE_REPO_DIR`). 202 + background job. |
| POST | `/lore-forge/setup-env` | GM (Python-free image only) | The separate, explicit step: pinned `uv`, a managed Python venv, PyTorch (CUDA when a GPU answers, CPU otherwise) and Unsloth/transformers/peft/trl. 202 + cancellable background job. |
| POST | `/lore-forge/uninstall` | GM (Python-free image only) | Deletes the whole `lore-forge/` folder (worker code, venv, runs). Refused while a job runs. Models already installed into Ollama/Studio stay. |
| POST | `/lore-forge/train` | GM (Python-free image only) | Starts a fine-tune of the active world: `{model, method, preset, epochs?, hyper?, include_teacher?}` — the world's text (GM secrets included) plus the teacher examples become the worker's source rows; writes `train.jsonl` + `job.json` and runs `python -m ndforge_worker` under the shared AI slot. 202 + run id. |
| POST | `/lore-forge/runs/{id}/stop` | GM (Python-free image only) | Writes the worker's STOP file: the run saves a checkpoint and exits. |
| POST | `/lore-forge/runs/{id}/export` | GM (Python-free image only) | Merges the adapter and writes the GGUF: `{quant}` (q4_k_m … f16). 202 + background job; `export.json` maps quant → file. |
| POST | `/lore-forge/runs/{id}/install-model` | GM (Python-free image only) | Installs the exported GGUF: `{name?, target: ollama\|studio\|both}` — into Ollama via `/api/blobs` + `/api/create`, into the Studio hub via `ND_STUDIO_HUB_DIR`. 202 + background job. |
| POST | `/lore-forge/runs/{id}/use-model` | GM (Python-free image only) | Points nd-world's chat at the trained model (writes `app_settings.llm_model`). |


## AI — Chat & World-Building

`app/main.py` + `app/routers/ai.py` (prefix `/api/ai`) — the GM-only general chat/world-building assistant, model management, and generation helpers. Not to be confused with the player-facing [Chronicler](#facts--chronicler), which is a separate, visibility-filtered endpoint.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/ai` | GM | AI chat page (Chat / Image Gen / Models / Speech / Starred tabs). |
| GET | `/ai-chat` | GM* | Standalone, non-entity-scoped chat page for players — GM always; a player may if the active world's `players_can_use_ai_chat` is on. A deliberately lean sibling of `/ai`: no model/preset/session-history/imagegen management, just a chat box against the shared `/api/ai/stream`. |
| GET | `/api/ai/world-context` | GM / Assistant | Keyword-search RAG context (relevant entities) for the current chat, unfiltered by player visibility. |
| POST | `/api/ai/world-context-smart` | GM / Assistant | Same, backed by an FTS5 full-text index over entity name/summary/body/tags (falls back to plain `LIKE` if FTS5 is unavailable) — also returns `entities` (what was actually retrieved, for the RAG transparency panel/pinning). |
| POST | `/api/ai/world-context-player` | GM* | Player-safe counterpart used by `/ai-chat` — same retrieval as `/api/ai/world-context-smart`, but filtered to entities/notes `visible_to_players` (or specifically shared with the caller), same rule `/kind/{kind}`/`/entity/{id}` enforce. Body `{query, limit?, notes_limit?}`; `limit`/`notes_limit` default to the active world's `ai_chat_rag_entity_limit`/`ai_chat_rag_notes_limit` (set on `/worlds/{id}/edit`, NULL by default) or a built-in 15/3, and are clamped to `[0, 25]`/`[0, 10]` regardless of source. Same `players_can_ask_ai`/`players_can_use_ai_chat` gate as `/api/ai/stream`. |
| POST | `/api/ai/entity-context` | GM* | Per-question relevant excerpt of ONE entity's own body, for the entity detail page's "Ask AI about {entity}" panel — body `{entity_id, query}`. Uses keyword-relevance section search (same as `rules_context`/`priority_entities_context`) instead of a blind prefix slice, so a large heading-structured entity's actually-relevant section reaches the model regardless of where in the document it sits. Same entity-visibility check as the detail page itself (404 if this viewer couldn't see the entity), `[gmonly]` stripped for a non-GM viewer, same `players_can_ask_ai`/`players_can_use_ai_chat` gate as `/api/ai/stream`. |
| GET | `/npc-talk` | GM* | The "Talk to NPCs" page — persistent, per-entity in-character conversations (`ChatSession` rows with `surface="npc"`, one per user × entity × world, so every participant has their own private thread with each NPC). Picker lists only characters/creatures/organizations the caller can already see (items and locations have no voice — the API routes refuse other kinds with a 400); same `players_can_ask_ai`/`players_can_use_ai_chat` gate as the AI surfaces. `?entity={id}` opens a specific NPC. Each NPC's voice is shaped by its `roleplay_personality` (entity form field): GM-authored standing direction — voice, mannerisms, things to deflect — with `[gmonly]` blocks kept GM-side. |
| GET | `/api/npc-talk/{entity_id}/history` | GM* | This caller's saved conversation with that entity (404 if the entity isn't visible to them). |
| DELETE | `/api/npc-talk/{entity_id}/history` | GM* | Forgets this caller's conversation with that entity (restart). |
| GET | `/api/npc-talk/{entity_id}/export.md` | GM* | Downloads this caller's conversation as a markdown transcript. |
| POST | `/api/npc-talk/{entity_id}/stream` | GM* | Sends one message and streams the NPC's in-character reply as SSE (same wire format as `/api/ai/stream`). The model prompt — roleplay directive + the NPC's identity (summary, body prefix, custom fields, visible notes/relations) + standing AI instructions — is composed server-side under the caller's own visibility rules with `[gmonly]` stripped for non-GMs; history comes from the DB, not the request. Body `{message, think?, model?, use_rag?}` — `model`/`use_rag` are GM-only (ignored for non-GMs); both turns persist on a clean finish only, so a failure sentinel never becomes a saved reply. |
| POST | `/api/npc-talk/{entity_id}/speak` | GM* | Speaks one saved reply of THIS caller's own conversation as audio via Studio TTS: body `{index, regenerate?}`. The text comes from the stored message (only assistant messages; never the request), the delivery-style `instructions` come from an `EntityVoiceHint` — derived ONCE by the chat model from the character's sheet (public parts only — `[gmonly]` stripped even for the GM, since the hint is shared across callers) and cached per entity. Already-spoken messages return the existing audio without re-synthesizing; `regenerate` re-derives the hint and re-synthesizes over the same deterministic file. GM responses include the `voice_hint`; players get `audio_url` only. |
| POST | `/api/ai/save-note` | GM / Assistant | Saves AI-generated text as a new `note` Entity — body `{title, content, subtype?}` (`subtype` is optional, e.g. `"tale"` for a saved folk-tale/song). |
| POST | `/api/ai/generate/entity-smart` | GM / Assistant | Generates a full draft entity (name/summary/body) from a prompt, with world context. |
| POST | `/api/ai/entity-from-text` | GM / Assistant | Drafts ONE world entity from a passage of text (an AI Chat reply) or — with `kind` set — from a short creative brief on the new-entity form (the ✨ Draft button; `kind` flips the model from extraction to generation and pins the kind). Returns the draft without writing; the client reviews/edits, then POSTs the confirmed shape to `/api/import/execute` (kind=entity_single). |
| POST | `/api/ai/projects/{pid}/notes/add` | GM | World Workbench, Entities tab: adds `text` as a note on `entity_id` (GM only unless `visible_to_players`), kept as a change that can be undone. A note the entry already has answers `skipped`; a player-visible note that seems to tell hidden material answers 409 `needs_confirm` until `confirm_hidden` is sent (docs/WORKBENCH_NOTES.md). |
| POST | `/api/ai/projects/{pid}/notes/write` | GM | World Workbench: the model's text for a note on `entity_id` from a short `instruction`; writes nothing. For a player-visible note the model reads only what players may read. |
| POST | `/api/ai/entities-from-text-batch` | GM / Assistant | Turns one passage of text (session notes, a homebrew doc) into MULTIPLE classified drafts in one call — `{"entities": [...], "player_characters": [...]}`, both possibly empty. Draft only; POST the reviewed subset as an `{"imports": [...]}` batch to `/api/import/execute` (`kind=batch`). |
| POST | `/api/ai/character-from-images` | GM / Assistant | Turns photo(s) of a physical/scanned character sheet into a draft `player_character` (via a vision-capable Ollama model) — multipart `files[]` (up to `MAX_VISION_IMPORT_IMAGES`) + optional `hint`. Draft only; POST the reviewed result to `/api/import/execute`. |
| POST | `/api/ai/entity-from-images` | GM / Assistant | Turns photo(s) of a document/handout into a draft entity — same shape/contract as `/api/ai/entity-from-text`, vision-based. |
| POST | `/api/ai/assist` | GM / Assistant | One shared AI-assist operation (improve/deslop/expand/summarize/analyze/suggest/translate/custom/table_entries/...) on editor content — the ✨ panel every edit form embeds (app/ai_assist.py). `deslop` strips AI-writing tics (banned filler words, "not X, it's Y" contrasts, fake-profound kickers, etc. — ported from github.com/petergyang/no-ai-slop) while preserving voice and facts. Input-capped at 60k chars. |
| POST | `/api/ai/auto-tag/start` | GM / Assistant | Starts bulk AI tagging for a selection of entities (notes included) — batches them through the local model with optional thinking; `overwrite:false` (default) only fills empty tags. Returns `{job_id, total}`. |
| GET | `/api/ai/auto-tag/{job_id}` | GM / Assistant | Polls the job: running (`processed/total/tagged`), done, or error. |
| POST | `/api/ai/assist-job` | GM / Assistant | The durable-job variant for big content (rules documents) — returns `{job_id}`. |
| GET | `/api/ai/assist-job/{job_id}` | GM / Assistant | Poll an assist job; done rows return the run_assist result shape under `result`. |
| POST | `/api/ai/world-summary` | GM / Assistant | Start (or regenerate) the dashboard's AI world-summary job. Optional body: `model`, `think` (default true), `use_rag`, `rag_entity_limit`, `rag_notes_limit`. |
| GET | `/api/ai/world-summary` | GM / Assistant† | Latest world summary: `{recap, generated_at}`, `{pending: true}`, or empty. |
| DELETE | `/api/ai/world-summary` | GM / Assistant | Deletes every saved world-summary job for the active world — a real reset, not just clearing the card's display. |
| POST | `/api/ai/chat` | GM | Non-streaming chat completion. |
| POST | `/api/ai/stream` | GM* | Streaming chat completion (SSE) — GM always; a player may if the active world's `players_can_ask_ai` is on. Accepts a per-request `options` (temperature/top_p/etc, clamped) and a `surface` for per-surface default-model fallback; the SSE stream leads with a `note` event if the requested model had to be fuzzy-matched to an available one. A generation failure (empty model response, an Ollama error, an unexpected exception) arrives as its own `error` event, distinct from `token`/`thinking` — clients must never treat it as real reply text to display or save. |
| GET | `/api/ai/models` | GM | Lists available/known Ollama models with loaded/builtin flags. |
| GET | `/api/ai/resident` | GM | Models actually resident in memory (VRAM/RAM), for the Models tab's residency cockpit. |
| GET | `/api/ai/hardware` | GM | Best-effort CPU/RAM/GPU detection plus a coarse per-model settings recommendation (per-request options and server env vars) for each installed Ollama model, for the Settings → System "Detected hardware" panel. |
| GET | `/api/ai/unsloth/audio-models` | GM | Cached Studio hub models classified as TTS / STT (tolerant task matching — unknown tasks surface in `tasks_seen`), with the persisted defaults. Backs the Settings pickers and the audio library's per-generation model chooser. |
| GET | `/api/ai/unsloth/probe` | GM | One-click Studio diagnostic: concurrent read-only GETs over candidate paths (version/health/status/about + known-good hub/models) — 404s reported as data, version extracted best-effort. Never touches mutating paths. |
| GET | `/api/ai/unsloth/version` | GM | Studio's version via feature-detected `/api/version`; builds without it return `available:false` with the manual path. |
| POST | `/api/ai/unsloth/update` | GM | Asks Studio to update itself (feature-detected `/api/update` then `/update` — POST only, or PUT when a 405's `Allow` header names it; never GET, and the answer must be a JSON object, so a 200 HTML page isn't taken for "update started"); builds without the endpoint get a clean 400 pointing at the Docker/Desktop path. |
| GET | `/api/ai/unsloth/models` | GM | Every model cached in the Unsloth Studio hub (chat, image, audio — with `task` per row), joined with the `loaded` flag. Backs the Models tab's Studio hub section under the Unsloth backend. |
| POST | `/api/ai/unsloth/hub/download` | GM | Starts downloading a hub model by repo id (returns immediately; poll the progress route). Optional `gguf_variant` (the quant) for repos requiring one — forwarded to Studio as `gguf_variant`. |
| GET | `/api/ai/unsloth/hub/download-progress` | GM | Real per-repo download progress (bytes + fraction) from Studio. |
| GET | `/api/ai/unsloth/gguf-variants` | GM | Quant variant filenames for a hub GGUF — the choices the image-load flow needs. |
| POST | `/api/ai/unsloth/image/load` | GM | Loads an image-diffusion model in Studio (`repo_id` + optional `gguf_filename` — blank = the repo's default `.gguf` file, worked out from Studio's variants list, else the repo's file list on Hugging Face; a quant label such as `Q4_K_M` is never sent as a file name); loading continues server-side — poll `/api/ai/unsloth/image/load-progress`. |
| GET | `/api/ai/unsloth/image/load-progress` | GM | Loading progress for the in-flight diffusion model load. |
| POST | `/api/ai/unsloth/image/unload` | GM | Unloads the diffusion model, freeing VRAM. |
| GET | `/api/ai/unsloth/image/status` | GM | The loaded diffusion model's full status (repo, device, dtype, engine). |
| GET | `/api/ai/unsloth/auto-switch` | GM | Studio's model auto-switch settings (chat + media + idle unload), read live from the Studio server. |
| POST | `/api/ai/unsloth/auto-switch` | GM | Writes auto-switch settings through to Studio (applied immediately, no Studio restart). |
| GET | `/api/ai/unsloth/prefs` | GM | nd-world-side Studio preferences: TTS model/voice/instructions/language, STT backend/model, Studio Console URL. |
| POST | `/api/ai/unsloth/prefs` | GM | Saves those preferences. `studio_console_url` must be empty or `http(s)://…` (400 otherwise — it is rendered into a link). |
| GET | `/api/ai/unsloth/auth-status` | GM | Whether Studio has 401-rejected the API key with no successful call since (keys don't survive Studio container recreations) — feeds the "key died" banner on the AI and Settings pages. |
| GET | `/api/ai/unsloth/key-check` | GM | Which Studio API key is in effect (`in_use`: `settings` — saved in Settings, which wins — / `env` — `UNSLOTH_API_KEY` — / `none`), its last-4 hint(s), the Studio URL it is sent to, and what Studio answers to it right now (`ok`, `status`, `message`); `explain` is a one-line summary. |
| GET | `/api/ai/unsloth/status` | GM | Consolidated Studio snapshot for the Models tab status strip: loaded models, auto-switch/idle-unload settings, auth health. `reachable` is `false` when Studio answered neither probe (the card then reads "unreachable"); `context_mismatch` `{studio, nd_world, model}` appears when Studio's configured context length for the active model differs from `LLM_CONTEXT_TOKENS` (best effort — absent when it can't be read). Degrades to error fields instead of 5xx. |
| POST | `/api/ai/unsloth/stt-check` | GM | Health-checks the STT model: the exact transcription call over a synthesized tone, so an undownloaded/broken model surfaces at setup time. Returns `{ok, message}` (or `{pending, token}` while a cold Studio is still loading the model - poll `check/{token}`). |
| POST | `/api/ai/unsloth/tts-check` | GM | Health-checks the TTS model/voice/style by synthesizing a two-word clip (audio discarded). Returns `{ok, message}` (or `{pending, token}` while a cold Studio is still loading the model - poll `check/{token}`); on success also `audio` (what Studio sent: `format`, `channels`, `channel_label`, `sample_rate`, `bits`, `seconds`, `bytes`, read from the WAV header) and `saved_as` (`opus` or `wav`, `bytes`). |
| GET | `/api/ai/unsloth/check/{token}` | GM | Poll a `stt-check` / `tts-check` that answered `{pending: true, token, elapsed}`: waits up to ~25 s, then returns the finished result (same shape as the check) or pending again. 404 once the check is gone (unknown, finished >10 minutes ago, or nd-world restarted). |
| GET | `/api/ai/unsloth/context-overrides` | GM | Studio's per-model load overrides (`max_seq_length`, …), passthrough; `available:false` on builds without the endpoint. |
| POST | `/api/ai/unsloth/context-overrides` | GM | Writes one per-model override entry through to Studio (body is Studio's own shape, passed verbatim). |
| POST | `/api/ai/tts` | GM | Generates speech from `text` via Studio's /v1/audio/speech and saves it as an AudioClip in the active world (GM-only visible until shared) — NPC voice lines and read-aloud passages. Uses the Settings → System TTS defaults (model, voice, delivery-style `instructions`, language) unless overridden per call. Studio only produces WAV; nd-world converts it to Ogg Opus (`.opus`, via ffmpeg - `TTS_OUTPUT_FORMAT=wav` keeps the WAV). |
| GET | `/studio` | GM | The full Unsloth Studio web UI embedded (projects, fine-tuning/recipe workflows, agent skills, voice settings, model hub, video generation). Embeds the address a *browser* can open: an explicit Studio Console URL, else UNSLOTH_URL with a Docker-internal host (the Compose service name, e.g. `unsloth`) swapped for the host the page was reached on, keeping Studio's port. |
| POST | `/api/ai/unload` | GM | Unloads a model from memory. |
| GET | `/api/ai/defaults` | GM | Per-surface (`chat`/`ask_ai`/`image`) default model ids. |
| POST | `/api/ai/defaults` | GM | Sets a surface's default model. |
| GET | `/api/ai/presets` | GM | Lists chat presets (saved `{label, model, system_extra, options}` bundles). |
| POST | `/api/ai/presets` | GM | Saves/updates a chat preset (upsert by label). |
| DELETE | `/api/ai/presets/{label}` | GM | Deletes a chat preset. |
| GET | `/api/ai/prompt-presets` | GM | Lists the prompt library for a scope (`chat` Quick Prompts or `image` Image Studio presets) — lazy-seeds the 8 default Quick Prompts on a world's first fetch. |
| POST | `/api/ai/prompt-presets` | GM | Adds a prompt library entry. |
| DELETE | `/api/ai/prompt-presets/{preset_id}` | GM | Deletes a prompt library entry. |
| POST | `/api/ai/benchmark` | GM | Runs a short fixed prompt against a model and reports Ollama's own tok/s throughput (generation + prompt-eval) and load time. |
| GET | `/api/ai/debug` | GM | Raw Ollama connection debug info. |
| POST | `/api/ai/models/add` | GM | Adds a model to the picker (built-in unhide, or a custom model id). |
| POST | `/api/ai/models/remove` | GM | Hides a built-in model or removes a custom one; can also delete it from Ollama. |
| POST | `/api/ai/models/reset` | GM | Restores all built-in models (clears the hidden list). |
| POST | `/api/ai/pull` | GM | Streams progress while pulling a model into Ollama (SSE). |
| GET/POST/DELETE | `/api/ai/sessions`, `/api/ai/sessions/{id}` | GM | AI Chat History — list, save, load, and delete a persisted chat conversation (`ChatSession`). The save body's `project_id` is honored only when the save creates the chat. |
| POST | `/api/ai/sessions/{id}/project` | GM | Moves a chat into a project (or out, `project_id: null`) — the only way an existing chat changes project. |
| GET/POST | `/api/ai/projects` | GM | AI Chat Projects (the /ai sidebar's Projects section) — list the world's `AiProject`s each with its chats and `attention: {drafts,jobs,asks}` counts, or create one (blank name → "New project"; name capped 128, notes 16000 chars). Job counts use a linked chat job's live status when one exists. |
| POST/DELETE | `/api/ai/projects/{id}` | GM | Rename a project / edit its notes (blank name keeps the old one), or delete it — deleting ungroups its chats and never deletes them. |
| GET/POST | `/api/ai/projects/{id}/sources` | GM | List evidence sources or add a live-world/project-file/web source to a World Workbench project. Every project also carries six built-in `world` sources (rules, entities, quests, facts, sessions, project files) created on first use: they are searched live passage by passage, can be switched off with `{"included":false}` but not deleted, and respect the project's `source_policy` (explicit sources only = none). A `web` source's page text is fetched when it is added or refreshed by hand (public http/https pages only: private/loopback/link-local addresses, redirects, non-text types and pages over 1 MB are refused, and the card says why; scheduled refreshes skip web sources). Sources carry normalized text, content hash and retrieval time. |
| POST | `/api/ai/projects/{id}/sources/{source_id}` | GM | Pin, unpin, include or exclude a project evidence source, relabel it, or refresh it with `{"refresh":true}`. |
| POST | `/api/ai/projects/{id}/sources/{source_id}/delete` | GM | Remove a project evidence source. |
| POST | `/api/ai/projects/{id}/evidence` | GM | Ranked retrieval: every included source is cut into ~1,200-character passages, each scored by the question's words (stop-words ignored; a title match and a pin add weight), and each source's best two passages come back as `[S1]`-style citations (`{"query","limit"}`). The AI chat calls this per message with the user's question, so only the relevant passages are injected (20,000-character budget). |
| POST | `/api/ai/projects/{id}/artifacts/{artifact_id}/delete` | GM | Delete one saved report (staged drafts it mentions are separate rows and stay). |
| POST | `/api/ai/projects/{id}/player-evidence-preview` | GM | What one player's own view would show for a query (`{"player_id","query","limit"}`): entities visible to players or shared with that player, plus visible quests and facts, hiding blocks stripped for that viewer, ranked by passage, labelled `[P1]`... in the order returned. |
| POST | `/api/ai/projects/{id}/changes/{change_id}/discard` | GM | Discard a staged draft (status `discarded`; nothing in the world changes). An applied change answers 409 - undo it instead. |
| POST | `/api/ai/projects/{id}/changes/{change_id}/edit` | GM | Replace a draft's `payload` (draft only; others answer 409). An entity payload is cleaned again like a staged one, `checks.edited` becomes true and `checks.dupes` is recomputed. |
| POST | `/api/ai/projects/{id}/changes/{change_id}/retarget` | GM | `{target_id, strategy: fill\|append\|replace, confirm_replace?}`: turn a draft of a new entity into an update of entity `target_id` (`fill` fills empty fields only, `append` adds the new text after the old, `replace` overwrites and needs `confirm_replace: true`, else 409). Nothing is ever blanked; tags and aliases are united. Connections, template fields, the GM note, the new name (as another name) and hidden blocks come along; text not used is listed in `checks.not_applied`. `{add_below: true}` on such a draft puts an unused description after the entity's own (409 when there is none). |
| POST | `/api/ai/projects/{id}/changes/apply-many` | GM | `{ids: [...], allow_duplicate?: [ids]}` (1 to 100): applies each in order and answers the change list plus `results: [{id, ok, status, detail, ref}]`; one failure does not stop the rest. A new entity whose name the world already has is not applied (`held: true`, `duplicates`) unless its id is in `allow_duplicate`. Changes applied together (two or more) share `checks.set`. |
| POST | `/api/ai/projects/{id}/changes/undo-set` | GM | `{set}`: take back the changes one `apply-many` made, last first; answers `undone: [ids]`, `kept: [{id, name, reasons}]` (entries changed since) and the change list. 404 when nothing of the set is left. |
| POST | `/api/entities/{id}/map-spec` | GM | The AI's first draft of a MAP for a Location: `{"instructions","floors" 1-6,"use_images","previous_spec","complaint"}` -> `{"spec"}`, a room-graph in the Map Maker studio's format built from the location's name, summary, text and (optionally) pictures. Saves nothing; the Location page's Maps tab sends the spec to `/cartographer/studio/api/docs/{id}/propose`, previews it and accepts it (linking the project to the Location). A studio refusal goes back as `previous_spec` + `complaint` for a corrected spec. |
| GET/POST | `/api/ai/projects/{id}/chats`, GET `/chats/{chat_id}`, POST `/chats/{chat_id}/delete` | GM | The Workbench Chat tab's saved conversations: list (`{id,title,updated_at}`), read (`messages` with `citations`), create or update (`{id?, title?, messages:[{role: user\|assistant, content, citations?}]}`, at most the last 200 turns, 600 KB) and delete. The page answers questions by calling `/evidence` for the best passages, then `/api/ai/stream` with them as numbered evidence. |
| POST | `/api/ai/projects/{id}/audit/deep` | GM | Start the deep continuity audit as a background job (`ai_project_jobs`, playbook `deep_audit`; cancel with the jobs cancel route). Body: `mode` `"quick"` (default: the first 12 pieces) or `"full"` (every piece), plus the Think and `light` options. Rule checks: entity links, session NPC lists and quest links pointing at missing entities, plus the quick audit's checks. Model scan: the world's text is read in pieces sized for the model (2,500 characters for a Small one, 8,000 Compact, a quarter of the window and at most 40,000 Large; Large reads an entry whole up to 6,000 characters and keeps linked, mentioned and same-folder entries together, else an entry is cut at 900), then one comparison of what different pieces say about the same entities, then every `high` finding is asked about once more (a no drops it, no readable answer lowers it to `medium`). A finding is kept only if its quotes appear verbatim in the text shown (`source: model`, `verified: false`). The ranked findings are stored as an `audit` artifact; nothing is repaired. |
| POST | `/api/ai/projects/{id}/audit/deep/estimate` | GM | How many pieces the world is for the loaded model and about how many requests and minutes a quick and a full audit take. No model call. |
| POST | `/api/ai/projects/{id}/agent` | GM | Start the tool-loop agent as a background job (`{"goal", "max_steps"?, "intent"? (`facts` or `create`), "creativity"?}`; see "What an agent run may claim and invent" in `docs/WORKBENCH_TOOLS.md`). Without `max_steps` the Think level decides: 6 / 8 / 12 steps (off and low / medium / high), at most 14; a Large model gets 12 / 16 / 24, at most 24 (the tier follows the small-model setting). Each step the model picks one tool: a read tool (`search_entities`, `get_entity`, `search_facts`, `list_quests`, `get_rules`, `list_sessions`, `search_project_sources`), `read` (Compact and Large: 1-4 read calls in one step), a work tool (`docs/WORKBENCH_TOOLS.md`), `stage` / `stage_many` (drafts in `ai_project_changes`, status `draft`, validated like `POST /changes`), `make_stats`, `ask` or `finish`. It stages drafts and, with the project's `write_policy` left at `propose_only` (default), never applies one; with `write_policy: "auto_apply"` each valid draft is applied at once (the job result lists `applied`; every change keeps its undo). Unknown tools, missing arguments and malformed replies are sent back to the model; three per run use no step. Progress (`done`/`total`, `tier`, step log, staged ids) is in the job's `result`; the final answer is saved as an `agent_report` artifact with `[S#]`/`[E#]` citations. |
| GET/POST | `/api/ai/projects/{id}/artifacts` | GM | List or create saved reports, drafts and cited research artifacts. |
| POST | `/api/ai/projects/{id}/audit` | GM | Run a read-only continuity audit and store the ranked findings as a review artifact. |
| GET | `/api/ai/projects/{id}/tools` | GM | List the bounded read/write-preview Workbench tool registry shared with MCP-compatible operation semantics. |
| POST | `/api/ai/projects/{id}/refresh` | GM | Opt-in refresh of all included live-world/project sources, marking missing or changed sources. |
| POST | `/api/ai/projects/{id}/tools/{tool}/run` | GM | Execute a bounded, world-scoped read tool (`search_entities`, `get_entity`, `search_facts`, `list_quests`, `get_rules`, `list_sessions`, `search_project_sources`) with an optional operation id. `get_entity` also returns `template` and `fields_text`: the entity's field-template values as labelled lines, so a stat block kept in custom fields is readable and quotable. |
| POST | `/api/ai/projects/{id}/turns` | GM | Start a chat turn on the server (`text` or `regenerate`, `chat_id?`, `attachments?`, `client_key` for an idempotent retry, plus the Effort / window / template options, `ask_first` and `paste_ready` — `true`/`false` forces the paste-ready entity text mode, absent means it is switched on when the text asks to write or describe an entity). A turn has one output format: an answer, paste-ready entity text, or an entity draft. `create` / `paste_ready` set to `true` win (both: the draft); when the message reads both ways, "new / create / make" gives a draft and anything else entity text. Runs detached: the answer is written to `ai_chat_turns` and the saved chat whether or not the page stays open. One running turn per chat (409). The turn may end `waiting` — see `/answer`. |
| GET | `/api/ai/projects/{id}/turns/{turn_id}` | GM | Follow a turn: `{status, phase, note, message}` with the text so far (`?from=N` for the next slice). While `status` is `waiting` the response carries `ask` (the questions) and the message carries `state: "waiting"`, `ask`, `ask_id`. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/cancel` | GM | Stop a running turn (what was written stays). On a waiting turn it also cancels the pending questions. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/resume` | GM | After a server restart, explicitly continue an `interrupted` Chat turn from its saved partial text and request. This creates one linked continuation turn, never runs automatically, and is idempotent by `client_key` (default `resume-{turn_id}`). |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/answer` | GM | Answer the questions a `waiting` turn stopped on: `{answers: [{id, choices, other}], note?, client_key}`. Every question needs a choice or an `other` text (422 otherwise); the ask row is claimed atomically, so a second answer gets 409. The answer is appended to the chat and a continuation turn starts with the waiting turn's own request options — returns `{ok, turn_id, chat_id}`. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/skip` | GM | Decline to answer: the ask is `skipped`, and the model is told to decide itself and state each assumption in one line. Same continuation as `/answer`. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/answer/change` | GM | Change the answers of an answered card: `{answers}`; starts a "Revise your last answer" continuation. `200 {unchanged:true}` if nothing differs, `409` if the ask is not answered. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/variants/stage` | GM | Stage the drafts of chosen creation takes: `{picks:[n], edits?}`. GM-only, never applied. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/variants/mix` | GM | Stage one draft mixed from several takes: `{fields:{field:n}, edits?}`. |
| POST | `/api/ai/projects/{id}/suggest` | GM | Name-like suggestions: `{field: name\|title\|summary\|hook\|motto, kind, draft?, n?, style?}` → `{items}`; existing names/aliases removed. |
| POST | `/api/ai/projects/{id}/drafts/from-text` | GM | Make drafts from pasted or chat text through the import ladder (no agent); stages GM-only drafts. Also takes `primary` (entry ids; 404 for another world's), `creativity`, `length_words`, `look` (`auto`/`tagged`/`off`, 422 otherwise) and `light`; answers with `model`, `read` and `pictures`. `POST …/batch` takes the same five. `GET …/wb-settings` adds `writers: {chat, make, differ}` and `kinds`; `GET …/entity-drafts` adds `writers`. |
| GET | `/api/ai/projects/{id}/thin` | GM | Entries that say little, counted without a model: `{entries:[{id,name,kind,reasons,hidden,waiting}], total, counts, max}`. |
| POST | `/api/ai/projects/{id}/thin` | GM | Start a `fill_thin` job: `{entries:[≤10 ids], fields:[summary\|body\|tags\|links\|unnamed], output_language?}`. Makes update drafts only; stop and continue with `…/jobs/{jid}/cancel` and `…/restart`. |
| GET | `/api/ai/projects/{id}/ask-stats` | GM | Per-header counts `{shown, answered, decided, left_empty, skipped}`; no question text. |
| (fields) | `wb-settings`, turns | GM | `wb-settings` takes and returns `run: {think, preserve, deep, extra_passes}` (partial update, null clears). A turn that leaves an option out takes the saved one. A finished turn's `message` carries `ledger` and `evidence_check`; each citation `source`, `world`, `visibility`; the question `used`. |
| (fields) | `…/turns/{turn_id}/answer` | GM | Also accepts `remember: [question ids]` and `accept_recommended`. `…/turns` accepts `create`, `create_kind`. `wb-settings` carries `prefs` and `ask_mode: "assume"`. |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/choose` | GM | Pick one of the turn's variants (`{n}`): that take becomes the answer's text and its `nd-script` blocks run (nothing of a variant is written while the GM is still reading them). The turn must have finished (409 while it runs); a failed take cannot be chosen (400). |
| POST | `/api/ai/projects/{id}/turns/{turn_id}/variants/{n}/regenerate` | GM | Rewrite one take: a hidden turn of kind `regen` (`{turn_id}`) reuses the parent turn's evidence and request options and replaces only that tab when it finishes — it never becomes a message of its own. |
| GET | `/api/ai/asks` | GM | The world's newest 60 questions still waiting for an answer (`{asks: [...], attention: {project_id: {asks, url}}}`), from a chat turn, an agent job or a stats run. `attention` is exact even when the displayed list is capped, and `url` opens wherever the answer is given. Players 403, signed out 401, and another world's questions are never listed. |
| GET/POST | `/api/entities/{entity_id}/ai-stats` | GM | The AI stats dialog: GET answers `{entity, target, current, media: {read, pending}, latest_run}` (where its statistics live, what they say now, what has been read from its pictures); POST starts a run (`{tier, power, role, party_size, instruction, variants 1-3, hints, read_media, use_template, think, window, client_key}`) and answers `{run_id}`. A `client_key` returns the run it already started; 409 while one is running for that entity, 400 with no model set up, 404 for another world's entity. |
| GET | `/api/ai-stats/runs/{run_id}` | GM | The run: `{status (running|waiting|done|error|cancelled|interrupted), phase, note, drafts, ask, evidence, media_note, target, options, attempts}`. A failed build has `error`, `error_code` (ran_out|empty|not_json|server|unreachable) and `hint`; `attempts` maps a build number to what each try got back (GM only). Each ready draft carries `built` (the body and field values staging would write), `flags` (what looks off, never blocking) and a `diff` against the entity as it is now. |
| POST | `/api/ai-stats/runs/{run_id}/stage` | GM | Stage one build (`{n, edits?}`) as an `entity_stats` change in the world's **AI stats (drafts)** project (created on first use, write policy `propose_only`). Idempotent per `stats-{run}-{n}` operation id. Answers `{change_id, project_id, diff}`. Nothing is written to the world: apply it through the normal change route, undo restores the previous body, fields and template and the entity history records the source **AI stats**. |
| POST | `/api/ai-stats/runs/{run_id}/retry` | GM | `{n}`: ask for build `n` again, starting in plain mode (no `response_format`) with a bigger budget; the other builds stay. `409` while the run is going, `400` for a build the run does not have. |
| POST | `/api/ai-stats/runs/{run_id}/answer`, `/skip`, `/cancel` | GM | The questions a waiting run asked, answered or skipped (the run carries on with what the GM chose, `409` once claimed, `422` on a bad answer), or the run stopped. |
| GET | `/api/ai/projects/{id}/changes/{change_id}/diff` | GM | For an `entity` or `entity_stats` update: `{changes: [{field: "body", lines: <compact diff>}, {field: "custom_fields", rows: [{id, label, before, after}]}]}` — the lines and fields a draft would change, from the row's `before_json`. |
| POST | `/api/ai-stats/bulk` | GM | Draft statistics for many entities in one detached job: `{entity_ids? \| campaign_id? \| kinds?, only_missing (default true), limit 1-50 (default 25), tier, power, role, party_size, instruction, read_media (default false), client_key}`. One bulk per world (409 while one runs), 400 when nothing is left to draft. Every draft is auto-staged as an `entity_stats` change and **never applied**; an entity whose draft asked a question is marked `needs_answer` and the rest carry on. |
| GET | `/api/ai-stats/bulk/{bulk_id}` (or `/api/ai-stats/bulk` for the newest) | GM | The run and its items: `{status, note, total, done, staged, needs_answer, errors, items: [{entity_id, name, status, change_id, run_id, note, url}]}`. |
| POST | `/api/ai-stats/bulk/{bulk_id}/cancel`, `/continue` | GM | Stop between items, or pick an interrupted / stopped run back up — staged items are skipped and failed ones re-queued. |
| GET | `/api/doc-import/options` | GM | What the import dialog needs: `{kinds: [{id, label, icon, subtypes}], folders, ai_ready, limits: {max_file_mb 25, max_files 10, max_pages, max_chars, max_job_chars, keep_days 7}, formats, active_job}` (`active_job` is this person's newest unfinished / unapplied / applied import). See `docs/DOCUMENT_IMPORT.md`. |
| POST | `/api/doc-import/files?name=<file name>[&keep=1]` | GM | Add one document: the raw file is the body. It is read at once; answers `{file: {id, name, format, size, pages, chars, truncated, notes, keep}}`. Plain refusals: `413` over 25 MB, `415` unknown type, `422` (`code` legacy_doc / scanned / encrypted / unreadable / binary / empty) with a message, `400` for an empty body or more than 10 staged files, `507` when the disk would drop below `ND_MIN_FREE_MB`, `504` when reading took over 150 s. Only the extracted text is stored (the original only with `keep=1` for md, txt, html, pdf, docx up to 8 MB). |
| POST | `/api/doc-import/files/{file_id}/remove` | GM | Drop a staged file that no job uses. |
| GET/POST | `/api/doc-import/jobs` | GM | GET lists this person's recent imports. POST starts one: `{file_ids, options: {kinds, split ai\|heading\|list, default_kind, tags, folder, visibility gm\|players, language, instruction, mode update\|create, keep_file, think, window}}` → `{job_id}`. `409` while one of theirs is running in this world, `400` with no files / no model set up, `404` for a file that is gone, `413` over 1,200,000 characters together. |
| GET | `/api/doc-import/jobs/{id}` | GM | `{status (running\|done\|cancelled\|interrupted\|error\|applying\|applied\|undone\|discarded), phase, note, error, total, done, failed, found_so_far, files, options, expires_at}`; once it is not running, also `review` (one row per merged proposal: `{id, name, kind, subtype, aliases, summary, body, tags, relations, pages, sections, quote, confidence, warnings, cut, tick, decision: {action, target_id}, candidates: [{id, name, kind, how, score}]}`), `meta` (`cut_parts`, `failed_parts`) and `problems` (what the model said for failed or cut parts); after an apply, `applied` (created / merged / skipped / failed / unresolved / kept / undo). |
| POST | `/api/doc-import/jobs/{id}/cancel`, `/continue`, `/discard` | GM | Stop between parts; pick a stopped / interrupted / failed job back up (parts already done are kept; `409` if another is running); throw it away (the text and results are deleted). |
| POST | `/api/doc-import/jobs/{id}/apply` | GM | Write the reviewed rows (`{rows: [{id, include, action create\|merge\|skip, target_id, name, kind, subtype, aliases, summary, body, tags, relations, pages, sections, quote}]}`, 1-1000). One transaction per entity, entity-history source `Import (<document>)`, a GM-only source note, typed `entity_relations`; merge fills only empty fields and appends a marked body section. Answers `{created, merged, skipped, failed, relations, unresolved, kept, can_undo}`. `409` when the job is running, already applied or discarded, `400` for no rows. The document text is deleted afterwards. |
| POST | `/api/doc-import/jobs/{id}/undo` | GM | Once: delete what the import created and put merged entities back through their history revision, each only if unchanged since; answers `{removed, restored, kept: [{id, name, why}]}`. |
| GET | `/api/doc-import/jobs/{id}/diff` | GM | `?row=<row id>[&target=<entity id>]`: what each merge strategy (fill / append / replace) would change in the entity the row would merge into, only the changed fields, each as a compact line diff. Uses the stored proposal, not edits made in the page. `400` with no entity chosen, `404` for an unknown job / row / entity. Apply takes `strategy` per merge row and `confirm_replace: true` for *replace*. |
| GET/POST | `/api/archive-import/…` | GM | `options` (includes `profile`, the remembered folder mapping), `uploads?name=` / `uploads/chunk` / `uploads/complete`, `batches`, `batches/{id}`, `/encoding`, `/choices`, `/start` (options may carry `folder_map: [{folder, kind, tags, to_folder}]`), `/cancel`, `/continue`, `/discard`. See `ARCHIVE_IMPORT_EXPORT.md`. |
| GET/POST | `/api/archive-export/…` | GM | `options`, `estimate`, `POST` prepare (`layout` vault \| bundle \| tables \| book_pdf \| book_docx, `audience` gm (default) \| players, `background: true` forces a job), `{id}`, `{id}/download` (a stream is once; a finished job is repeatable for 24 h, then `410`), `recent` (this person's exports with progress), `POST {id}/cancel` (deletes the partial file). |
| POST | `/api/ai/projects/{id}/plan` | GM | Create an approval-gated bounded agent plan for lore, rules, continuity, session or deep-research work. |
| POST | `/api/ai/projects/{id}/plan/execute` | GM | Execute an approved plan; evidence is collected and findings are staged as artifacts, never silently written. |
| POST | `/api/ai/projects/{id}/player-evidence-preview` | GM | Preview how evidence is filtered for a world player (`player_id`) using player visibility plus `[gmonly]`, `[for]`, and reveal rules. |
| GET/POST | `/api/ai/projects/{id}/schedule` | GM | Read or opt into bounded 1–168 hour source-refresh/audit schedules. |
| GET/POST | `/api/ai/projects/{id}/changes` | GM | List or create a staged World Workbench entity/quest/fact change. |
| POST | `/api/ai/projects/{id}/changes/{change_id}/apply` | GM | Apply an approved staged change once; replay is operation-id safe. |
| POST | `/api/ai/projects/{id}/changes/{change_id}/undo` | GM | Undo an applied staged change with a compensating update/delete. |
| GET/POST | `/api/ai/projects/{id}/playbooks` | GM | List available World Workbench playbooks or registry metadata. |
| POST | `/api/ai/projects/{id}/playbooks/{name}/run` | GM | Create and start a real background Unsloth chat job for a named playbook; poll `/jobs` for result text. |
| GET | `/api/ai/projects/{id}/jobs` | GM | List project playbook jobs and their plans/results, with exact `active_jobs` across hidden style/entity jobs and linked chat-job status. |
| POST | `/api/ai/projects/{id}/jobs/{job_id}/cancel` | GM | Cancel a project playbook job and its underlying chat job. |
| POST | `/api/ai/projects/{id}/jobs/{job_id}/restart` | GM | Restart a saved project playbook chat job where the stored request remains valid. |
| GET/POST | `/api/ai/projects/{id}/media` | GM | List or create image/audio/video/storyboard media artifacts; image/video entries start the existing Unsloth image/video job engines. |
| POST | `/api/ai/projects/{id}/media/{media_id}/delete` | GM | Delete a project media artifact. |
| POST | `/api/ai/projects/{id}/media/{media_id}/regenerate` | GM | Queue a verified image regeneration or retain the media artifact for a separately verified video backend. |
| POST | `/api/ai/projects/{id}/media/{media_id}/attach` | GM | Attach a media artifact to an entity, quest, session, fact, gallery or handout reference. |
| POST | `/api/ai/attachments/upload` | GM* | Attaches an image/audio/document to a chat message — audio is transcribed through Unsloth Studio and documents text-extracted inline. The uploader is recorded: only they or the GM may attach the file to a chat request or have it transcribed (403 otherwise). |
| POST | `/api/ai/attachments/upload/chunk`, `/api/ai/attachments/upload/complete` | GM* | Chunked variant of the above for an attachment over the direct-upload size threshold. |
| POST | `/api/stt/transcribe` | GM, or a member whose world allows ask-AI | Transcribe one clip and store nothing: multipart `file` (an audio extension, at most 25 MiB; the world's language, and the campaign-names hint, are sent to Studio only when set in Settings and the Studio probe showed Studio accepts them: MIC-16/17). `{text, model, seconds}`. 400 with Studio's message or "no Studio API key"; 503 when Studio is unreachable. |
| POST | `/api/stt/transcribe-upload` | GM, or a member whose world allows ask-AI | Transcribe a file the attachment upload stored: JSON `{"url": "/uploads/ai_attachments/<name>"}` (any other path is a 400, a missing file 404, another person's upload 403 unless the GM asks). Same answer as above. In the Rust-only image an audio attachment upload answers `needs_transcript: true` and the page calls this next. |
| POST | `/api/stt/capabilities/probe` | GM | Five short test calls to Studio (a second of tone): which of `language`, `prompt`, `temperature` Studio accepts (a 2xx answer; whether it uses them is not verified) and whether `response_format=verbose_json` returns `segments`. Stored per model. `{ok, caps}` or `{ok: false, message}`. (MIC-16) |
| GET | `/api/stt/capabilities` | GM | What the last probe found for the current model, or `{probed: false}`. |
| GET, POST | `/api/stt/settings` | GM (active world) | `{language, vocabulary, extra_terms}`: language "" (auto) or a code of the language picker, the vocabulary-hint switch, extra terms (at most 2000 characters). POST takes any subset. |
| GET | `/api/stt/vocabulary?session_id=` | GM | `{names, prompt, will_send_prompt}`: up to 120 names from the campaign's pins, the parties, the session's NPC picks and the extra terms. (MIC-17) |
| GET | `/api/stt/storage` | GM (active world) | `{sessions: [{id, title, session_num, bytes, segments, oldest, newest}], total_bytes, free_bytes, reserve_bytes}`: raw live-recording audio per session. (MIC-19) |
| GET, POST | `/api/mic/prefs` | Any signed-in user | The person's own microphone defaults `{prefs: {preset, overrides: {ec, ns, agc, bitrate}, dictation: {holdMs, silenceStopSec}}}`; unknown keys and any device id are dropped, numbers clamped (MIC-25). |
| POST | `/api/ai/attachments/audio-jobs`, `/api/ai/attachments/audio-jobs/chunk`, `/api/ai/attachments/audio-jobs/complete` | GM* | Transcribe a chat voice attachment as a durable background job instead of blocking the upload request. |
| GET | `/api/ai/attachments/audio-jobs/{job_id}`, `/api/ai/attachments/audio-jobs` | GM* | Poll one attachment transcription job, or list them. |
| GET | `/api/ai/recap-instructions` | GM | The active world's extra steering for the recap-writing step (e.g. "write in Spanish") — applied to every session-recording recap, not transcription itself. |
| POST | `/api/ai/recap-instructions` | GM | Saves the world's recap instructions. |
| POST/GET | `/api/ai/chat/jobs` | GM | Runs a chat completion as a durable background job instead of live-streaming — same request shape as `/api/ai/stream` minus streaming; POST creates, GET lists recent jobs for the active world. |
| GET | `/api/ai/tasks` | Player | The caller's own recent background AI tasks (see "Background AI tasks" below) — newest first. |
| GET | `/api/ai/tasks/{task_id}` | Player | Poll one background AI task: `queued` (with `position`), `running`, or `done` with the route's own `http_status`, `content_type`, `body` (and `location` for a redirect). 404 for an unknown task or one that is not the caller's. |
| DELETE | `/api/ai/tasks/{task_id}` | Player | Cancel a running task, or forget a finished one. |
| GET | `/api/ai/chat/jobs/{job_id}` | GM | Poll one chat job. |
| POST | `/api/ai/chat/jobs/{job_id}/cancel` | GM | Cancels an in-progress chat job. |
| DELETE | `/api/ai/chat/jobs/{job_id}` | GM | Deletes a finished chat job (400 if still in progress — cancel first). |
| POST | `/api/ai/generate/entity` | GM / Assistant | Generates an expanded description for a named entity. |
| POST | `/api/ai/generate/npc` | GM / Assistant | Generates an NPC backstory/personality. |
| POST | `/api/ai/generate/location` | GM / Assistant | Generates a location description. |
| POST | `/api/ai/generate/quest` | GM / Assistant | Generates a quest hook. |
| POST | `/api/ai/status` | GM | Ollama connectivity/model status. |
| GET | `/api/ai/test-chat` | GM | Single-turn non-streaming smoke test — surfaces the exact Ollama error for a given model id, plus a `note` if it had to be fuzzy-matched. |
| GET | `/api/ai/ping` | GM | SSE smoke test that streams 5 dummy tokens without touching Ollama, to isolate transport issues from model issues. |
| GET | `/api/ai/context-info` | GM | Token/context-window usage estimate for the current chat session (the context-usage indicator). |
| POST | `/api/ai/chat/compact` | GM* | Compacts a chat session's history into a shorter summary — player-reachable sibling of `/api/ai/stream` (same `players_can_ask_ai` gate). |
| GET | `/api/ai/ollama/hf-search` | GM | Searches Hugging Face for GGUF-tagged model repos (Models tab's HF search). |
| GET | `/api/ai/ollama/hf-files` | GM | Lists a Hugging Face repo's GGUF files for direct import. |
| POST | `/api/ai/ollama/upload/direct` | GM | Points Ollama at a remote GGUF URL to pull itself (no nd-world relay). |
| POST | `/api/ai/ollama/upload/chunk`, `/api/ai/ollama/upload/complete` | GM | Client-split upload pair for pushing a local `.gguf` into Ollama (up to `MAX_MODEL_UPLOAD_BYTES`). |
| GET | `/api/ai/ollama/upload/status/{import_id}` | GM | Progress of an in-flight .gguf upload/pull. |

\* GM always; a player may if the active world's `players_can_ask_ai` is on (same axis `/api/ai/stream` uses) — these routes back the per-entity "Ask AI" / "Talk as this NPC" panel, not the GM-only `/ai` World Chat page. `/api/ai/stream` and `/api/ai/chat/compact` also open up when `players_can_use_ai_chat` is on instead (either toggle is enough — see `_require_ask_ai_access` in `app/routers/ai.py`), since `/ai-chat` shares the same endpoint.

† GM/Assistant always; a player may READ (GET only) if the active world's `players_can_view_world_summary` is on — generating (POST) and clearing (DELETE) stay GM/Assistant-only regardless.

## Code Assist

`app/routers/code_assist.py` — GM-only (deliberately not GM-Assistant, unlike the content-editing AI-assist ops above: this touches application source, not campaign content), **preview-only**: drafts a change to one of nd-world's own source files with a coding-capable Ollama model and shows a diff, but never writes to disk or restarts anything. Reading is sandboxed to the `app/` and `static/` directories the Dockerfile actually ships (extension-allowlisted, path-traversal- and symlink-escape-hardened).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/tools/code-assist` | GM | The panel: file picker, change instruction, model/thinking, diff preview. |
| POST | `/tools/code-assist/generate` | GM | Starts a background job (`op=code_edit` via `app/ai_assist.py`) — body `file`, `instruction`, `model`, `think`; returns `{job_id}`. |
| GET | `/tools/code-assist/generate/{job_id}` | GM | Poll one job: `{status: "pending"}`, `{status: "error", error}`, or `{status: "done", file, original, revised, diff, model}` (diff computed server-side with `difflib` against the file content actually sent to the model). |
| GET | `/tools/bulk-edit` | GM / Assistant | AI-assisted find & replace panel — see `app/routers/bulk_edit.py`. |
| POST | `/api/bulk-edit/parse` | GM / Assistant | Turns a plain-language instruction into a literal `{understood, find, replace, note}` pair (`app.ai.parse_find_replace_instruction`) — the model never sees or rewrites actual content, only extracts the two literal strings. |
| POST | `/api/bulk-edit/preview` | GM / Assistant | Body `{find, replace, case_insensitive}` — deterministic (non-AI) search across the active world's entity name/summary/body, entity note content, and character race/class/backstory/notes; returns candidate `{target_type, target_id, target_name, field, occurrences, before_excerpt, after_excerpt}` rows. Writes nothing. |
| POST | `/api/bulk-edit/apply` | GM / Assistant | Body `{find, replace, case_insensitive, targets: [{target_type, target_id, field}, ...]}` — re-derives the substitution from each target's current value (never trusts a client-supplied "after" string) and commits only the selected targets; returns `{updated: N}`. |

## AI — Image Generation

`app/routers/ai.py` (prefix `/api/ai/imagegen`) — SwarmUI/ComfyUI-backed image generation, tag autocomplete, and a starred-image gallery.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/api/ai/imagegen/status` | GM | Backend (SwarmUI/ComfyUI) connectivity status. |
| GET | `/api/ai/imagegen/model-templates` | GM | Built-in per-model prompt/generation templates (app/imagegen_templates.py): prompt scaffolding, negative, and recommended steps/CFG/sampler for each model family (Anima, Krea 2, SDXL, Pony, Z-Image, Flux, ...), with settings following SwarmUI's Model Support doc. |
| POST | `/api/ai/imagegen/model-templates/custom` | GM | Save (upsert by label) one of this world's OWN model templates — current prompt as example, negative, steps/CFG/sampler/scheduler, optional match keywords for the suggested-marker. |
| DELETE | `/api/ai/imagegen/model-templates/custom/{template_id}` | GM | Delete one of this world's custom model templates. |
| POST | `/api/ai/imagegen/models/download` | GM | Streams a checkpoint/VAE/text-encoder/etc. from a direct URL into SwarmUI's own Models folder (SSE progress) — only works when nd-world and SwarmUI share the model volume (the bundled "swarmui" Compose service does by default). The final `"status": "done"` event includes `model_list_refreshed` (bool) — whether nd-world was able to make SwarmUI rescan its Models folder so the file shows up in `/api/ai/imagegen/models` etc. immediately; if `false`, SwarmUI needs a restart to notice it. |
| GET | `/api/ai/imagegen/models/downloaded` | GM | Lists files nd-world can see under the shared SwarmUI models directory, plus suggested subfolder names. |
| DELETE | `/api/ai/imagegen/models/downloaded` | GM | Deletes a previously-downloaded file (`?subfolder=&filename=`). Response includes `model_list_refreshed` (bool), same meaning as the download route. |
| GET | `/api/ai/imagegen/models` | GM | Available checkpoint models. |
| GET | `/api/ai/imagegen/models/hf-files` | GM | Every file in a Hugging Face repo matching `?suffix=` (default `.gguf`), recursing into subfolders — unlike `/api/ai/ollama/hf-files`, which only sees the repo root. Backs the Image Gen tab's "Krea 2 GGUF Quick Setup" panel. |
| GET | `/api/ai/imagegen/loras` | GM | Available LoRAs. |
| GET | `/api/ai/imagegen/samplers-schedulers` | GM | Available samplers/schedulers. |
| GET | `/api/ai/imagegen/upscalers` | GM | Available upscale models. |
| GET | `/api/ai/imagegen/refiners` | GM | Available refiner models. |
| GET | `/api/ai/imagegen/ipadapter-models` | GM | Available IP-Adapter models. |
| GET | `/api/ai/imagegen/progress` | GM | Current generation job progress. |
| GET | `/api/ai/imagegen/tags/sources` | GM | Lists built-in + custom tag-autocomplete sources (Danbooru, e621, etc.) and which is downloaded/active. |
| GET | `/api/ai/imagegen/tags/status` | GM | Whether a tag source is currently loaded, and its tag count. |
| POST | `/api/ai/imagegen/tags/fetch` | GM | Downloads a tag source's CSV (built-in or a custom URL), optionally mirroring it into SwarmUI's autocomplete directory. |
| POST | `/api/ai/imagegen/tags/activate` | GM | Switches the active tag source. |
| POST | `/api/ai/imagegen/tags/delete` | GM | Deletes a downloaded tag source. |
| GET | `/api/ai/imagegen/tags` | GM | Prefix/exact tag search against the active source, for the prompt box's autocomplete. |
| POST | `/api/ai/imagegen/star` | GM | Saves a generated image (URL + full generation params) to the starred gallery. |
| POST | `/api/ai/imagegen/unstar` | GM | Removes an image from the starred gallery. |
| GET | `/api/ai/imagegen/starred` | GM | Lists starred images. |
| POST | `/api/ai/imagegen/generate` | GM | Generates image(s) — the full parameter surface (sampler/scheduler/CFG/seed/LoRA/VAE/CLIP-skip/upscale/img2img/ControlNet/hires-fix/refiner/FreeU/DynThresh/IP-Adapter/batch). |
| POST/GET | `/api/ai/imagegen/jobs` | GM | Runs an image generation as a durable background job instead of blocking the request — same parameter surface as `/generate`; POST creates, GET lists recent jobs for the active world. |
| GET | `/api/ai/imagegen/jobs/{job_id}` | GM | Poll one image generation job. |
| POST | `/api/ai/imagegen/jobs/{job_id}/cancel` | GM | Cancels an in-progress image generation job. |
| DELETE | `/api/ai/imagegen/jobs/{job_id}` | GM | Deletes a finished image generation job (400 if still in progress — cancel first). |
| GET | `/api/ai/imagegen/backends` | GM | Which image-generation backends (SwarmUI/ComfyUI) are configured and reachable. |
| GET | `/api/ai/imagegen/updates` | GM | Backend version/update availability (the VRAM/status card's update strip). |
| POST | `/api/ai/imagegen/restart` | GM | Restarts the SwarmUI backend service. |
| POST | `/api/ai/imagegen/update` | GM | Updates the SwarmUI backend in place. |
| POST | `/api/ai/imagegen/free-memory` | GM | Asks the backend to unload models and free VRAM. |

### Player image generation (`/image-gen`)

A deliberately narrow slice of the above, opened up per-world via `World.players_can_use_image_gen` (off by default): fixed portrait-friendly generation settings (no LoRA/ControlNet/hires-fix/upscaling/batch/model-picker), and every route below scopes by `ImageJob.created_by_user_id` — a player only ever sees/manages jobs THEY started (not another player's, not even a GM-Assistant's); the GM sees everyone's for oversight. Private by construction, not just off by default.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/image-gen` | GM* | The player-facing image generation page — prompt box, job history, "Set as portrait" per result. |
| POST | `/api/ai/imagegen/player/generate` | GM* | Starts a generation job from `{prompt, negative}` only — everything else (size/steps/CFG/sampler/model) is fixed server-side. Rate-limited (20s cooldown) and capped per-player/per-world for non-GM callers. |
| GET | `/api/ai/imagegen/player/jobs` | GM* | Lists the caller's own jobs (GM sees every job in the world, with an `owner` field). |
| GET | `/api/ai/imagegen/player/jobs/{job_id}` | GM* | Poll one job — 404 (not 403) for anyone but its owner or the GM. |
| POST | `/api/ai/imagegen/player/jobs/{job_id}/cancel` | GM* | Cancels an in-progress job (owner or GM). |
| DELETE | `/api/ai/imagegen/player/jobs/{job_id}` | GM* | Deletes a finished job (owner or GM). |
| POST | `/api/characters/{pc_id}/portrait-from-url` | Player | Sets a `PlayerCharacter`'s portrait from one of the caller's own image-gen job results (validated against that job's `result_urls`, not an arbitrary URL) — owner or GM. |

\* GM always; a player may if the active world's `players_can_use_image_gen` is on.

## Background Jobs

`app/routers/audio_jobs.py` — a unified view over every durable `AudioJob`
regardless of which surface started it (Session Recap, an AI Chat/Ask AI
voice-memo attachment, or the AI page's Speech tab), backing the standalone
**Background Jobs** page where a GM (or a GM-Assistant) can see everything
in flight across the whole world in one place, separate from the smaller inline panels embedded
on each originating page. See [Updating without losing in-flight
jobs](DEPLOYMENT.md#updating-without-losing-in-flight-jobs) for what
`status: "interrupted"` and the resume flow below mean.

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/api/live-jobs` | GM / Assistant | The rest of the Background Jobs page's list in one place: the AI-button tasks (`t:<id>`, app/ai_background.py), the in-memory AI jobs - map build, character draft, auto-tag, ... (`m:<id>`, app/live_jobs.py) and the world's bulk media-rename runs (`r:<id>`). Each row has `status`, `elapsed`, `error` and `can_cancel` / `can_restart` / `can_remove`. |
| POST | `/api/live-jobs/{key}/cancel` | GM / Assistant | Stop a queued or running job (a bulk rename keeps what it already did). |
| POST | `/api/live-jobs/{key}/restart` | GM / Assistant | Run a finished / cancelled / failed job again - a task from its saved request, an in-memory job from the arguments it started with (same job id, so a page still watching it follows the new run), a bulk rename from its last saved chunk. |
| DELETE | `/api/live-jobs/{key}` | GM / Assistant | Drop a finished job from the list. |
| GET | `/system` | GM | System Monitor page: live GPU (VRAM, temperature, power, load, programs using VRAM), CPU (load, per-core, temperature, load average) and RAM (used, ZFS cache, swap) graphs; refreshes while the tab is visible. |
| POST | `/api/system/gpu-power` | GM | Set a GPU's power limit: `{"index": 0, "watts": 100}`. Whole watts inside the card's own min..max (checked against nvidia-smi first; 400 with the reason otherwise). Runs `nvidia-smi -i N -pl W`; the container needs permission, and a refusal says to run the command on the host instead. Lasts until the driver reloads / the machine restarts. |
| GET | `/api/system/fans` | GM only | Motherboard fan outputs hwmon exposes (`id` = chip@device/pwmN, stable across reboots; chip, label, rpm, percent, `held` by this app, writable), the saved follow-the-GPU settings, the last follow tick (`state`), saved fans not found now (`missing`), check results this run (`checked`) and the limits (`min_percent`, `top_percent`, `panic_temp`). `fans` is empty when no fan-chip driver is loaded. |
| POST | `/api/system/fans` | GM only | `{fan, percent}` holds a fan (20-100 %) and takes it out of following; `{fan, auto:true}` puts back the mode and duty the BIOS had set (remembered per boot); `{follow_gpu, fans, curve}` saves and starts / stops the follow-the-GPU loop - the curve must reach 80 % by 75 C, an output the check found inverted or `not_held` is refused, and stopping puts every followed fan back as the BIOS had it. |
| POST | `/api/system/fans/check` | GM only | `{fan}`: runs one fan at 100 % for about 6 s, compares rpm and puts it back exactly as it was; `verdict` = `speeds_up` / `inverted` / `not_held` (the board's firmware changed the value back) / `no_change` / `no_signal`. Never slows a fan. |
| GET | `/api/system/stats` | GM | One reading of the host: `{time, cpu:{percent,cores,per_core,load,temp_c,model}, memory:{total,used,available,percent,swap_*,zfs_arc,percent_without_arc}, gpu:{available, reason?, devices:[{index,name,util_percent,mem_used_mib,mem_total_mib,temp_c,power_w,power_limit_w,fan_percent,clock_mhz,pstate,processes}]}}`. GPU numbers need `nvidia-smi` inside the nd-world container (give it the GPU in compose); otherwise `gpu.available` is false with the reason. Cached for 1 s. |
| GET | `/api/perf/summary` | GM | How the app answers: `{slow_ms, routes:[{method,route,calls,p50_ms,p95_ms,max_ms,max_queries,avg_db_ms,errors}]}` over the last 1,000 timed requests (route templates only - no URLs, query strings, bodies or names). Shown on the System Monitor page. |
| GET | `/api/perf/recent` | GM | `?limit=`: the newest timed requests `{t, method, route, status, ms, queries, db_ms}`, oldest first. |
| GET | `/background-jobs` | GM / Assistant | The standalone Background Jobs page. |
| GET | `/api/audio-jobs` | GM / Assistant | Every job for the active world, any purpose, most recent first. Optional filters: `purpose`, `status` (an exact status, or `running` = any in-progress phase), `game_session_id`. Tier-scoped: a GM-Assistant never sees a GM-tier World Summary digest (`purpose=world_summary`) or a Code Assist job's source/diff (`purpose=ai_assist`, `op=code_edit`), both of which are GM-only content that happens to be stored as `AudioJob` rows. |
| GET | `/api/audio-jobs/{job_id}` | GM / Assistant | Poll one job. 404s for a GM-Assistant on a GM-tier World Summary or Code Assist job (see above). |
| POST | `/api/audio-jobs/{job_id}/cancel` | GM / Assistant | Cancels an in-progress job. |
| GET | `/api/audio-jobs/{job_id}/transcript.md` | GM / Assistant | Downloads a finished job's transcript as a Markdown file. Same tier scoping as the detail route. |
| GET | `/api/audio-jobs/{job_id}/recap.md` | GM / Assistant | Downloads a finished job's AI recap as a Markdown file. Same tier scoping as the detail route. |
| DELETE | `/api/audio-jobs/{job_id}` | GM / Assistant | Deletes a finished job (400 if still in progress — cancel first). |
| POST | `/api/audio-jobs/{job_id}/resummarize` | GM / Assistant | Re-runs just the summarization step against the job's already-saved transcript, optionally with a different model/instructions — no re-upload or re-transcription needed. Always a fresh pass, not a continuation of an interrupted attempt (see the next row for that). |
| POST | `/api/audio-jobs/{job_id}/resume` | GM / Assistant | Continue a job interrupted by a server restart (`status: "interrupted"`) from its saved checkpoint — a true resume, picking up from the exact chunk it left off on. Always resets the auto-resume attempt counter, since a manual click is a deliberate decision, not another automatic retry. 400 if the job isn't in the `"interrupted"` state, or if there's nothing left to resume from (audio gone, no transcript). |

## Settings

`app/main.py` — instance-wide configuration (single `AppSettings` row, not per-world).

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/settings` | GM | Settings page (Options / System / Visibility tabs). |
| GET | `/settings/visibility-rows` | GM | The `<tr>` rows of Settings > Visibility (one per entity of the active world), fetched when that tab opens. |
| POST | `/settings` | GM | Saves per-GM display preferences. |
| POST | `/settings/resources` | GM | Server resources (`app/workers.py`): background picture jobs, pages built at once, memory budget in GB; blank = automatic, applies at once; a value in `.env` (`ND_IMAGE_WORKERS`, `ND_RENDERS`, `ND_TILE_WORKERS`) wins. |
| POST | `/settings/system` | GM | Saves instance-wide settings: image format/quality, Ollama URL/model override, per-request Ollama generation tuning (temperature/top_p/.../use_mmap, a VRAM override for hardware detection), Ollama server-level tuning (flash attention, KV cache type, and the rest — written to a shared-volume env file for the "ollama" service to pick up on its next restart; see docs/DEPLOYMENT.md), SwarmUI/Android-emulator/Editor external URLs, hover-preview timing, and the Dreamlands/King in Yellow enable toggles. The Unsloth Studio API key is write-only (the page never prints it back, only its last 4 characters) and is saved by its own `POST /settings/system/studio-key` below, not by this form; a posted `llm_api_key` is still accepted for scripts (blank keeps the saved key, `llm_api_key_clear=1` removes it). `character_import_max_chars` (blank = automatic from the model's context window; else 2,000–60,000, otherwise 400): how many characters of an imported sheet the AI character creator reads in one go — a longer sheet is read in parts. `session_media_max` (blank = 10; else 1–50, otherwise 400): how many pictures + videos + audio clips one session may carry in all. |
| POST | `/settings/system/studio-key` | GM | Saves (JSON `{api_key}`) or removes (`{clear: true}`) the Unsloth Studio API key and says at once whether Studio accepts it. What is pasted is cleaned (whitespace, a copied `Bearer ` prefix, quotes; a key with inner spaces is 400). Studio is asked **before** the key replaces the saved one: a 401 means it is not saved ("saved key unchanged"); if Studio can't be reached the key is saved and flagged unconfirmed. Returns `{ok, saved, status, message, url, unreachable?, in_use, saved_hint, env_hint, explain}` — hints are the last 4 characters only. |
| POST | `/settings/system/model-override` | GM | Saves a per-model Ollama override (default options + "supports thinking" flag) for one installed model. |
| POST | `/settings/system/model-override/delete` | GM | Deletes a per-model override. |

## Admin & Uploads

| Method | Path | Access | Description |
|---|---|---|---|
| GET | `/admin/backup.zip` | GM | Streams a full-fidelity backup zip: a consistent `VACUUM INTO` snapshot of `world.db`, all uploads, all map JSON, and a row-count manifest. Safe to run against a live database. |
| POST | `/admin/backup/restore` | GM | Uploads a Full Backup zip and stages it for restore (`confirm_name` form field must match the active world's name, or "RESTORE" with none active). Validates the zip and the embedded `world.db` but doesn't touch the live database — applied automatically on the next process restart, before its first DB connection (`app.database._apply_staged_restore`). |
| POST | `/admin/backup/restore/preview` | GM | Uploads a Full Backup zip for read-only validation. Returns archive/schema checks plus entry, uncompressed, world, and estimated additional disk-use counts without staging or changing live data. |
| POST | `/admin/backup/restore/cancel` | GM | Clears a staged restore without applying it. |
| GET | `/api/backups` | GM | Lists scheduled DB snapshots (`ND_BACKUP_DIR`) — 400 if scheduled backups aren't configured. |
| GET | `/api/backups/auto` | GM | Automatic backups (docs/AUTO_BACKUP.md): settings without secrets, latest runs, the running job. |
| POST | `/api/backups/auto/settings`, `/passphrase`, `/passphrase/confirm`, `/destinations`, `/destinations/{id}/delete`, `/destinations/{id}/test`, `/identity`, `/run`, `/destinations/{id}/restore` | GM | JSON bodies. Schedule and retention, passphrase, destinations, a new server name after cloning, back up now, restore (`{snapshot, action: full\|world_download\|world_import, confirm}`). Jobs answer 202 and are followed on the GET. |
| GET | `/api/backups/auto/destinations/{id}/snapshots`, `/api/backups/auto/download/{name}` | GM | Snapshots at a destination; a prepared world import file. |
| GET | `/api/backups/auto/estimate` | GM | Bytes each destination content choice holds now (`all`, `no_av`, `data`). A destination's `content` is one of those. |
| GET, POST | `/api/backups/auto/discover` | GM | Networks worth searching; `{kind: smb\|sftp\|webdav, subnet}` (private IPv4, at most a /24) finds PCs and NASes. One search at a time, no credentials sent. |
| POST | `/api/backups/auto/shares` | GM | `{host, user, pass, domain, port}`: the SMB shares of a PC or NAS on a private address. |
| POST | `/api/backups/run` | GM | Takes a `VACUUM INTO` snapshot right now and prunes to `ND_BACKUP_KEEP` — same primitive the optional scheduler thread runs on `ND_BACKUP_INTERVAL_SECONDS`. |
| GET | `/admin/diagnostics/events` | GM | The diagnostics watchdog's full journal (`events.log`) as plain text — one line per startup/shutdown/loop-stall/dump/pool event, the incident-reconstruction file for "the site stopped responding" reports. Also rendered as a tail in Settings → Diagnostics. |
| GET | `/admin/diagnostics/dump/{name}` | GM | One watchdog wedge-dump (all thread stacks, the asyncio task snapshot, DB pool status) as plain text. `name` is pattern-validated against the dump filename format and containment-checked inside the diagnostics dir; anything else 404s. |
| POST | `/api/knowledge/sync` | GM | Rebuilds the active world's hybrid RAG + knowledge-graph indexes (`VaultChunk`/`EntityRelation`) from its configured Obsidian vault path (`World.obsidian_vault_path`, set via Settings). 400 if no vault path is configured or it doesn't exist. |
| POST | `/api/knowledge/suggest-relations` | GM | AI: scans the active world's matched vault notes for entity relationships their prose states but `/api/knowledge/sync`'s `[[wikilink]]`/frontmatter pass didn't capture — returned for review as `{suggestions: [...]}`, **not written to the DB**. Optional body `{model?}`. |
| POST | `/api/knowledge/relations/bulk` | GM | The relation-suggestion review UI's Confirm & Save action — body `{relations: [{source_id, target_id, relation}, ...]}`. Both ids are verified to belong to the active world; duplicates (already-confirmed or repeated in the payload) are skipped. Response is `{created, skipped_duplicates}`. |
| POST | `/worlds/{world_id}/ai-instructions/import` | GM | Uploads a `.md`/`.markdown`/`.txt` file as a new `AiInstruction` — standing behavior instructions appended to every AI Chat/Ask AI/Chronicler system prompt for this world (set via Settings). GM-only (`applies_to_players=false`) unless the optional `applies_to_players` checkbox is set. |
| POST | `/worlds/{world_id}/ai-instructions/{id}/toggle` | GM | Enables/disables one `AiInstruction` without deleting it. |
| POST | `/worlds/{world_id}/ai-instructions/{id}/toggle-players` | GM | Flips whether this instruction's text is ever composed into a player-reachable prompt — opt-in, since an instruction's own text is often the spoiler it exists to guard. |
| POST | `/worlds/{world_id}/ai-instructions/{id}/delete` | GM | Deletes one `AiInstruction`. |
| POST | `/worlds/{world_id}/nav-menus/edit` | GM | Saves this world's customized top-nav menu grouping (Settings > Navigation). |
| GET | `/imagestudio` | GM | Embedded SwarmUI iframe (`SWARMUI_EXTERNAL_URL`). |
| GET | `/androidapp` | Player | Embedded noVNC viewer for the optional Android-emulator Compose profile. |
| GET | `/editor` | GM | Embedded noVNC viewer for the optional NeonDragonsEditor Compose profile. |

---

## MCP Server

`app/mcp_server.py` — a [Model Context Protocol](https://modelcontextprotocol.io) server mounted at `POST /mcp`, so a phone or desktop Claude conversation (or any MCP client) can read/write world data directly. Authenticated by an `ApiToken` bearer token (issued from [`/account`](#account)) instead of the session cookie — `/mcp` is deliberately routed around the whole `auth_gate` middleware stack at the ASGI level (see the comment above `auth_gate` in `app/main.py`) because `BaseHTTPMiddleware` is fundamentally incompatible with the transport's own task-group-based streaming.

Every tool resolves the calling user from the bearer token and applies the exact same GM/player rules as the equivalent HTTP endpoint — a player's token can read but never write GM-only data, and `create_fact`/`update_fact`/`delete_fact` reject a non-GM token outright.

| Tool | Access | Description |
|---|---|---|
| `list_worlds()` | Player | Worlds the token's user can access. |
| `send_direct_whisper(world_id, text, operation_id, target_user_id?, to_gm?, party_id?, character_id?)` | Player | Sends a fixed-kind private whisper to one player or the GM queue. |
| `send_direct_trade(world_id, target_user_id, party_id, from_character_id, to_character_id, offered_items, requested_items, operation_id, revision?)` | Player | Proposes an atomic party-equipment trade. |
| `send_secret_roll(world_id, notation, operation_id, target_user_id?, to_gm?, label?, character_id?, party_id?, revision?)` | Player | Makes an existing-dice-grammar roll that stays private and never enters the public dice log. |
| `list_direct_interactions(world_id)` | Player | Lists only private interactions visible to the MCP token's user. |
| `respond_direct_interaction(interaction_id, text, operation_id, revision)` | Participant | Adds private response text with strict replay/revision checks. |
| `accept_direct_trade(interaction_id, operation_id, revision)` | Recipient / GM | Atomically accepts a character-to-character equipment swap and returns replay metadata. |
| `list_gm_direct_queue(world_id)` | GM / Owner / Assistant | Lists fixed-kind GM-queue items. |
| `claim_gm_direct_interaction(world_id, interaction_id, operation_id, revision)` | GM / Owner / Assistant | Claims a queue item. |
| `resolve_gm_direct_interaction(world_id, interaction_id, operation_id, revision, status?)` | GM / Owner / Assistant | Resolves, declines or cancels a queue item. |
| `get_direct_audit(world_id)` | GM / Owner / Assistant | Metadata-only audit list; P2P bodies, trade details and secret-dice results are never returned. |
| `create_fact(world_id, content, visible_to_players, game_session_id?)` | GM | Creates a `Fact`. |
| `list_facts(world_id, game_session_id?)` | Player | Lists facts, filtered to `visible_to_players` for a non-GM token. |
| `update_fact(fact_id, content?, visible_to_players?)` | GM | Edits a fact. |
| `delete_fact(fact_id)` | GM | Deletes a fact. |
| `search_entities(world_id, query, kind?)` | Player | Keyword search over entities, filtered by visibility. |
| `list_quests(world_id, status?)` | Player | Lists quests, filtered by `Quest.visible_to_players`. |
| `ask_chronicler(world_id, question)` | Player | Same filtered RAG chat as `POST /api/chronicler/ask`, callable from a phone conversation. |
| `get_entity(entity_id)` | Player | Reads one entity in full (body included), visibility-checked like the web UI. |
| `create_entity(world_id, kind, name, summary?, body?, subtype?, tags?, folder?, visible_to_players?)` | GM | Creates any kind of entity (incl. the world's custom kinds). |
| `create_note(world_id, name, body, summary?, visible_to_players?)` | GM | Creates a lore note (kind `note`). |
| `update_entity(entity_id, ...)` | GM | Partially edits an entity — only passed fields change. |
| `delete_entity(entity_id)` | GM | Deletes an entity. |
| `get_rules(world_id)` | Player | The world's rules markdown — GM token gets full source, player token gets `:::gm` blocks removed. |
| `list_sessions(world_id)` | Player | Sessions newest-first; GM rows also flag whether a player recap is published. |
| `get_session(session_id)` | Player | GM gets the GM summary; a player token gets only the PUBLISHED player summary. Both get `recap_audio` — the clips attached to the recap (name, file_url, lyrics in `transcript`): all of them for a GM token, only the ones marked visible to players for a player token. |
| `list_characters(world_id)` | Player | The world's player characters, each with its **system** (Neon & Dragons / Hunt in the Moonlight / Asterion / a GM's template) and live state: vital (HP / Health / Flesh…), other resources, conditions. GM: all; player token: its own (plus other owned ones when `players_see_party`). Needs the Characters section. |
| `get_character(character_id)` | Player | One character in full — system, live state and the whole sheet as markdown (resources as saved, conditions, abilities…); `[gmonly]` stripped for a player token. Same visibility as the sheet page. |
| `adjust_character_resource(character_id, resource, delta? \| value?)` | GM / owner | Changes one resource, clamped to 0..max. `resource`: `hp`/`shock`/`pp`/`mp` on a native sheet, a track's name or id on a custom system (Health, Stamina, Flesh, Ichor…); unknown names list the valid ones. |
| `set_character_conditions(character_id, conditions[])` | GM / owner | Replaces the active conditions (cleaned, de-duplicated). |
| `award_character_xp(character_id, amount)` | GM | XP to a native sheet, or to a custom system's own XP / Glory fields (Hunt in the Moonlight: Current + Lifetime XP; Asterion: Glory). |
| `list_parties(world_id)` | Player | Parties with member names; a player token sees parties it is in (all when `players_see_party`). Needs the Parties section. |
| `get_party(party_id)` | Player | A party's members (system + live state each), goals and shared loot. |
| `list_sheet_templates(world_id)` | GM | The character-sheet templates usable in a world (built-in systems, then the GM's own): `sheet_mode`, field count and which integrations each has (HP track, XP, name/player binds, conditions, Rest, pages, roster). |
| `get_sheet_template(template_id)` | GM | One template in full: `field_list`, its own `system` hooks, the `effective_system` (a built-in's table overlaid with its own) and its rules text. |
| `create_sheet_template(world_id, name, fields, description?, system?, rules_md?)` | GM | Creates a whole custom game system. The proposal is run through the same validator as the in-app "Draft with AI" (`app/template_draft.py`): ids made safe and unique, impossible flags/references dropped, every change returned as `warnings`. Always `sheet_mode` custom. |
| `update_sheet_template(template_id, name?, description?, fields?, system?, rules_md?)` | GM | Changes one of the GM's own templates (built-ins are read-only here). `fields`/`system`/`rules_md` replace the stored value; a `system`-only change is checked against the existing fields, whose ids are never renamed. |
| `rest_party(party_id, kind?)` | GM | Rest for every member by their own system's rules (`short`/`long`): N&D half PP/MP + all Shock; Hunt in the Moonlight Stamina/Strain; Asterion Spark Shield/Ichor/Flesh. |
| `list_tables(world_id)` | GM | Random tables available to the world (own + built-ins) with entry counts. |
| `roll_table(table_id, times?)` | GM | Weighted roll, same mechanics as the UI's Roll button. |
| `create_quest(world_id, title, ...)` | GM | Creates a quest. |
| `update_quest(quest_id, ...)` | GM | Partially edits a quest. |
