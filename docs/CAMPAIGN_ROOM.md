# Campaign Room

`/campaign` (also `/room`; the old `/sessions/<id>/room` redirects here): one place for the whole campaign where the GM pins everything it
needs and opens any of it in a click. GM only. It replaced the per-session Session Room; what sessions had pinned was merged in once.

**What can be pinned:** entities (NPCs, characters, locations, organizations, creatures, items, events), maps, battle maps (schematics), Map Maker
projects, quests, parties, fights, pages, audio and video clips, loose **notes**, and **links** to any page of this site (e.g. `/tables/12`).
A pin sorts itself into a section by type (NPCs, Locations, Organizations, Creatures, Items, Events, Maps, Quests, Music & sound, Notes, Links)
unless you name a section; sections can be renamed and cards dragged between them.

**Cards on a phone, a touch screen or a narrow window (up to 720 px wide, or no hover, or a coarse pointer):** the whole card is one large tap target that opens it. Its secondary actions are not drawn
on the card; one **⋯** button in its top-right corner (44 px, the card's text keeps clear of it) opens a small menu: *Open in a new window* (only for a pin with a page of its own), *Edit label, section, note…* and
*Remove from the room*, each item at least 44 px tall. The menu works from the keyboard (Enter / Space / ArrowDown on ⋯ opens it, arrows / Home / End move, Esc closes and returns to ⋯, Tab leaves it). Cards are not
draggable there, so a tap can never start a drag (Edit has the section field); in *Select pins…* mode a tap selects and ⋯ is hidden. On a mouse the hover buttons ↗ ✏ ✕ and drag-and-drop work as before. On a stacked
(narrow) page, opening a card scrolls the viewer into view. Code: `session-room.js` (`cardMenuItems`, `menuKey`, `menuPlace`, tested by `tests/session_room.js`), CSS in `campaign_room.html`.

**Quick access:** `/` or `Ctrl+K` focuses the add box (the kind filter can narrow to NPCs, Locations, Organizations, Creatures, Items ...);
click a card to open it in the viewer beside the board (up to 16 tabs); `Alt+1` ... `Alt+9` open the first nine; `Esc` hides the viewer;
**Prepare / Run** switches layouts; sections collapse (browser-only state). The header links to the latest session. **On a focused card:** `Alt+↑` / `Alt+↓` move it one place inside its section, `Alt+Shift+↑` / `Alt+Shift+↓` to the end of the previous / next section (focus stays on the card; off while the room is filtered; the browser's Alt+Arrow history keys are only used when no card has focus). The section buttons announce folded/unfolded (`aria-expanded`) and ✏ / A–Z have names for screen readers.

**Several campaigns:** a world can keep up to 30 campaigns, each with its own pins and its own **layout**, saved with the campaign. The switcher and the ⋯ menu
create, rename, duplicate (notes are copied as new notes) and delete them (a world keeps at least one; deleting removes the pins, not the things).
Layouts: **Board** (cards + viewer), **Compact links** (a name per pin; a click opens a draggable, resizable, foldable window; up to 8 at once;
`Esc` closes the top one) and **Compact list + viewer**.

**In the GM Cockpit:** *Add panel → Campaign Room* shows the room as a compact window; clicking a name opens an entity or page as a Cockpit
window of its own (an existing one is brought forward). `/campaign?c=<id>` opens a given campaign; the last one is remembered in the browser **per world** (`nd_campaign_id:<world slug>`). A campaign that is gone (deleted on another device, or of another world) is not an error page any more: the room says so and shows the world's first campaign; `Alt+P` pins there too.

**Quality of life**
* **Pin from anywhere (GM):** press `Alt+P` on an entity, quest, map, battle map, party, fight, page or Map Maker project; or right-click a link to one (or the title of an entity page) → *Add to Campaign Room*. It goes to the campaign you used last in the room.
* **⋯ More:** *Add many…* (every entity of a type, or what a session features), *Select pins…* (move several to a section or remove them together), *Export as Markdown*, *Print the run-sheet*, collapse / expand all sections.
* **Sections:** drag the ⠿ grip to reorder them, **A–Z** sorts one, ✏ renames. Folded sections are remembered per campaign. Editing a pin's label or note keeps its place; only changing its section moves it (to the end of that section).
* **Arranging is all or nothing:** reorder, *Add many*, bulk remove and duplicate each run as one database transaction. If the room changed while you were dragging (another tab, or the summary pinned its note) the server answers 409 with the current room; the page shows it and asks you to try again.
* **Export as Markdown** escapes `\ [ ] * _` backtick and `<` in titles, writes a pin whose thing is gone as `~~title~~ (gone)`, and downloads as `campaign-room-<campaign>.md`.
* **Compact windows** reopen where you left them (open set, position, size, folded), per campaign, in this browser.

**Bigger windows.** Every entity or page window of the room has two buttons in its header (also in the viewer's bar beside the board):
* **↗ Open in a new browser window** opens the thing's own page (`/entity/12`, `/quests/3`, a clip's file; a note has none) with `window.open` as a separate, sized browser
  window, `noopener noreferrer`; the viewer and the windows here stay open. Allow pop-ups for the site if nothing appears.
* **⤢ Full screen on this page** makes the window fill the whole viewport on the same page (a fixed overlay above the board; it works on a phone and needs no browser
  Fullscreen API). Its header shows the title and a **⤡ Restore** button; `Esc` (or a double click on the header) restores it. The place the window had is kept and put back
  (kept inside the screen if the browser was resized); the full-screen place is never saved as the window's normal position and size. The viewer can do the same
  (the page in it stays loaded); `Esc` restores the full-screen viewer first, then a full-screen window, and only then closes the top window (compact layout) or hides the viewer.
  The Cockpit's Campaign Room panel opens things as Cockpit windows, which already have their own maximise.
  Code: `static/js/room-window.js` (pure, `tests/room_window.js`), `session-room.js`.

# Campaign summary (✨, AI)

**⋯ More → ✨ Campaign summary…** asks the AI to read everything pinned in the current campaign and write one note you can open like any other. Options: **detail level** (short,
standard, detailed), an optional **focus or instructions** text, **include cached media text** (picture descriptions read by the Workbench, clip transcripts) yes/no, and the language
(the app's usual AI language: the interface language chosen in the top bar; English when none). It runs **on the server**: close the page, lock the phone or restart the browser and
it keeps going. The box under the header shows *X of N chunks*, the current step (reading part, merging round, writing, saving), the elapsed time, **Cancel**, and when it is done
**Open the summary**. Reload or come back later: the box returns for a running job and for a finished or stopped one for a day (✕ hides it).

**What is read:** the campaign's pins, by the room's sections: entities (summary, body, notes, tags, personality, relations, and with the media option the cached media text), quests,
parties (members, goals, notes), fights (combatants, round, last log lines), maps, battle maps and Map Maker projects (name, description), pages (description), notes, audio and video clips (name,
description and with the media option the transcript), links (label only). A pin that is gone or cannot be read is skipped and listed under "not read". Nothing outside the campaign's pins
is sent to the model (no other campaign, no unpinned entity). The campaign's own summary is never read back into itself.

**How:** a map-reduce. The text is cut into chunks sized to the window (`long_io::known_window`, else the page's `window`, else 16,384 tokens; 12 % kept free; the prompt and the answer are
counted; a document bigger than a chunk is split into labelled parts; at most 150 chunks; **a chunk never holds more than 16,384 tokens** (`MAX_CHUNK_IN`), because small models lose names in very long prompts; a chunk's note may be 1/12 (short), 1/8 (standard) or 1/5 (detailed) of the chunk, never below the old fixed length and never above a sixth of the window, and a small chunk is asked for a proportionally shorter note. Both numbers are estimates, **not tried with a real model**). Pins are read section by section in the order the room shows them, and a new section starts a new chunk once the current one is more than half full, so a change in one section leaves the chunks of the sections before it unchanged. Every chunk is summarised alone (low temperature 0.2, no thinking = the lowest effort the model offers,
like the Deep read's extracts; the same backend, sampling/profile handling, leak guard and stream idle timeout as every Workbench call) and **each partial is saved in the database the moment it is
done** (`campaign_summary_partials`, keyed by a hash of the chunk's text, the model, the detail level, the focus, the language and a prompt version, so changing any of those re-reads everything). The partials are then merged in rounds (groups that fit the window, up to six rounds) until they fit one
final prompt, and the final Markdown is written: Overview, Setting and tone, Key NPCs, Factions and organisations, Locations, Quests and open threads, Recent events, Secrets and GM-only notes,
Open questions and gaps; lists and tables; the pinned things cited by name; "unknown" instead of inventing. Small models drop names when they compress, so every chunk prompt lists the names it must keep (`NAMES IN THIS PART`, from the documents of that chunk, at most 80), every merge prompt lists the names of the notes it merges plus the bold names in them and says "shorten descriptions, never drop a name", and the final prompt's index of pinned things adds each entity's aliases ("also called"). Not tried with a real model.

**The result** is an entity of kind `note` (subtype `lore`) named "Campaign Summary — <campaign name>", **GM only** (`visible_to_players` 0, never shown to a player), tagged `campaign-summary`, pinned
once in a **Summaries** section at the top of the room (a repeat run finds the pin and leaves it where you put it). **Running it again refreshes the same entity**; the previous text is saved as a **revision** of the entity
(source "Campaign Summary", see `docs/ENTITY_HISTORY.md`: the 🕘 History button on the note lists them, shows a diff and restores one) and nothing is appended to the body any more. A summary written
by the older version that already carries a "## Previous summary (date)" section is left untouched until a re-run replaces it (its whole old body, section included, is then the revision). The pin
stays where it was made, in the **Summaries** section at the top of the room (a re-run never moves, re-pins or duplicates it). The summary is not a Workbench source (the Workbench's entity corpus skips the tag) and
not part of the player evidence preview; the Workbench's `search_entities` tool and the deep-audit/agent world corpus skip it too (`get_entity` by id still returns it, marked `ai_summary: true`). **Links:** a bold name in the final text that is the title (or an alias) of a pinned thing with a page becomes a link to it (the first three times per thing; never in a heading, a code span or an existing link; the addresses come from the room, never from the model's text). **Names to check:** every bold name and first table cell of the final text whose whole name does not occur in the pinned text (titles, texts, aliases, relations, sections) is listed in a last line of the note, "Check these names: …" (at most 30; nothing is removed), counted on the run (`unsupported`, `unsupported_names`) and shown in the box as a warning; a name the model legitimately translated is flagged too. A re-run keeps the tags you added to the note (`campaign-summary` is there once). Partials are never returned by any route. They are **kept for the next run**: a finished run deletes only the ones it did not use (an older text, another model or other choices). Deleting a campaign stops its running summary and removes its runs, partials and link (the note itself stays). A player cannot reach the note, the room, its export or the revisions (regression test `a_player_never_sees_the_summary_or_the_room`).

**Four kinds of note from the same reading:** the dialog's *What to write* offers **Overview** (as above), **Open threads** (active quests as a table, open threads and hooks, unresolved questions), **NPC cheat sheet** (one table row per named person: role or faction, where found, attitude, what they want, GM-only secret) and **Secrets** (by subject, what the players do not know yet, risks of revealing). The chunk notes and merges do not depend on the kind (their keys ignore it), so after one kind has been written a second one costs a single final call. Each kind is its own GM-only note named `<kind> — <campaign>` (Campaign Summary, Open Threads, NPC Cheat Sheet, Secrets), tagged `campaign-summary` (so every guard above applies: not a Workbench source, never shown to a player, the names check, the links) and, for the three new kinds, `campaign-summary-<kind>`; each is pinned once in *Summaries* and a re-run of a kind refreshes that kind's note. One job runs per campaign whatever its kind. `POST …/summary` takes `kind` (400 for an unknown one; a Continue keeps it) and the run reports `kind` and `kind_title`. The links of the notes are in `campaign_summary_links2 (campaign_id, kind, …)`; the old `campaign_summary_links` rows are copied into it as *overview* the first time and the overview link is still written to both tables, so an older binary keeps working. Prompts are not tried with a real model.

**Stops and restarts:** one running job per campaign, guaranteed even for two starts at the same moment (the check, the insert and the job's registration are one transaction; a second start is refused with 409); a cancel that arrives while the summary is being saved saves nothing; **Cancel** drops the model call (the Studio connection closes); a server restart marks the job *interrupted*
(`startup::sweep_interrupted`, or when the page reads it). After a cancel, an error or a restart, **Continue** starts a new run with the same choices that reuses every saved partial (only the missing chunks and
merges are asked of the model); a new summary also reuses every saved note whose text and choices are unchanged, so after one pin changed only the chunk that holds it (and the merges above it) is asked of the model; the run reports `reused_chunks` and `reused_merges`. Runs are kept per campaign (the newest ten). Limits: 1,000 pins (the room's limit), 150 chunks, 1,500 characters of focus. **Leaving pins out:** `POST …/summary` takes `exclude: [pin ids]` (at most 1,000; a Continue keeps them): those pins are not read and the note lists them as "left out by you"; the dialog's list of the biggest pins has a checkbox for each. **A room that needs more than 150 parts is never cut at its tail:** long texts are shortened step by step (12,000, 6,000, then 3,000 characters each) until it fits, and the note says "Long texts were shortened to N characters each"; if even that does not fit, the start is refused with a plain message (400) asking you to leave out pins.
Nothing here was run against a real model: the tests use a mock Studio.
Code: `rust/nd-gateway/src/campaign_summary.rs`, `static/js/campaign-summary.js` (pure, `tests/campaign_summary.js`), `session-room.js`; Rust tests `tests/campaign_summary.rs`.

**Limits:** 1,000 pins per campaign, 30 campaigns, 16 viewer tabs, 120 search results.

**API** (all GM): `GET /api/campaign-room[/<cid>]` (no id = the world's first campaign), `POST …/<cid>/items` `{kind, ref?, section?, label?, note?}`,
`POST …/<cid>/items/<iid>`, `POST …/<cid>/items/<iid>/delete`, `POST …/<cid>/order` `{order:[{id, section}]}` (409 `{conflict, detail, room}` when the ids are not exactly the room's current pins), `POST …/<cid>/bulk` `{from: kind|session, kind|id, section?}`, `POST …/<cid>/bulk-delete` `{ids}`, `GET …/<cid>/export.md` (`campaign-room-<campaign>.md`), `GET /api/campaign-room/search?q=&kind=`
(`kind=entity:npc` narrows entities to a type), `GET|POST /api/campaign-room/campaigns` `{name, layout?}`, `POST …/campaigns/<cid>` `{name?, layout?}`,
`POST …/campaigns/<cid>/delete`, `POST …/campaigns/<cid>/duplicate`. Data: tables `campaigns` and `session_room_items` (`game_session_id` is the campaign id).

**Summary API** (all GM; `<cid>` 0 = the world's first campaign): `GET /api/campaign-room/<cid>/summary` → `{campaign, run, language, details}` (`run` is the latest run or null: `status` running / done / error / cancelled / interrupted, `phase`, `note`, `total_chunks`, `done_chunks`, `reused_chunks`, `merge_round`, `merge_done`, `merge_total`, `pins`, `skipped`, `error`, `entity_id`, `entity_url`, `elapsed`, `resumable`, `saved_chunks`, `reused_merges`, `unsupported`, `unsupported_names`, `eta`: a rough number of seconds left, null until the first step has finished or when not running); `POST …/summary` `{detail?: short|standard|detailed, focus?, media?: bool, window?, exclude?: [pin ids], continue?: bool}` starts it (400 with a plain message for an empty campaign or an unset model, 409 when one is running); `POST …/summary/cancel`; `GET …/summary/estimate?detail=&focus=&media=0|1&window=&exclude=1,2` (no model call, nothing written) → `{chunks, reusable_chunks, tokens_in, est_seconds (rough), biggest: [{item_id, title, kind, tokens}] (top 10), changed_since_last: {since, pins_added, pins_removed, entities_changed} | null, too_many_chunks}`: the dialog shows it (parts, how many the saved notes already cover, a rough time from the last finished run or 2 minutes a part, what changed since the last summary). Tables `campaign_summary_runs`, `campaign_summary_partials`, `campaign_summary_links`.

# Media tab: folders, tags and filtering

On an entity's Media tab every picture, audio and video can be filed:
* a **folder** (a name; `/` nests, e.g. `Maps/Handouts`; choosing a folder also shows what is nested in it) and **tags** (short words), kept in
  `entity_media_meta` by (entity, kind, ref) so the picture list and the clip libraries are unchanged;
* a **filter bar** (for everyone who can see the tab): text (name, folder, tags), type, folder, tag chips with counts, and for the GM who can see it
  (everyone / players can see / GM only);
* the GM can tick several items for **bulk** actions: move to a folder, add or remove a tag, show to / hide from players; 🏷 on an item sets its folder and tags.

`POST /api/entity/<id>/media/organize` `{items:[{kind, ref}], folder?, set_tags?, add_tags?, remove_tags?}` (kind `image` with the picture's uid, or `audio` / `video`
with the clip id; only items on this entity are touched; `folder: ""` takes them out of a folder).
