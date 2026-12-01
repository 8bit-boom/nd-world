# Session Room

`/sessions/<id>/room` (and `/room` for the newest session): one place per game session where the GM pins everything the session needs and
opens any of it in a click. GM only.

**What can be pinned:** entities, maps, battle maps (schematics), Map Maker projects, quests, parties, fights, pages, audio and video clips,
loose **notes** (a card with text), and **links** to any page of this site (e.g. `/tables/12`). Each pin has an optional label, a section and a note.

**Quick access**
* `/` or `Ctrl+K` focuses the add box; type part of a name, `↑ ↓` and `Enter` pin it (a thing already pinned just opens). Results are grouped by kind.
* Click a card to open it in the **viewer** beside the board: pages open chrome-less (`?embed=1`, as in the cockpit) and keep their place while you
  switch tabs (up to 16); audio and video play in the viewer; notes show their text. `↗` on a card opens it in a new tab.
* `Alt+1` … `Alt+9` open the first nine cards. `Esc` hides the viewer.
* Drag cards to rearrange or move them between sections; ✏ on a card edits label, section and note; ✕ removes it (with Undo).
* **⧉ Copy from…** pins what an earlier session had pinned (what is already here is skipped; notes are copied as new notes).
* The session switcher at the top moves between sessions' rooms.

**Prepared for a run**
* **Prepare / Run** switches the page between editing and table-running layouts. Run mode emphasizes open targets and hides less-used preparation chrome.
* Search has kind filters, loading/no-results feedback, and a section chooser; a duplicate result opens the existing pin instead of adding another.
* The viewer has previous/next controls, keeps its open tabs, and uses touch-sized card actions on phones.
* Sections can collapse and stay collapsed in this browser; collapsing is UI state, not session data.
* Copy from another session shows a preview count of pins and duplicates before copying.

**Limits:** 1,000 pins per room, 16 open viewer tabs, 200 sessions in the switcher, and 120 search results.

**API** (all GM): `GET /api/session-room/<sid>`, `POST …/items` `{kind, ref?, section?, label?, note?}`, `POST …/items/<iid>`, `POST …/items/<iid>/delete`,
`POST …/order` `{order:[{id, section}]}`, `POST …/copy-from` `{from}`, `GET /api/session-room/search?q=&kind=`. A link's address must be a path of
this site (not `//…`, not `/api/…`). A pin whose thing was deleted stays, marked as gone. Data: table `session_room_items`.

# Media tab: folders, tags and filtering

On an entity's Media tab every picture, audio and video can be filed:
* a **folder** (a name; `/` nests, e.g. `Maps/Handouts`; choosing a folder also shows what is nested in it) and **tags** (short words), kept in
  `entity_media_meta` by (entity, kind, ref) so the picture list and the clip libraries are unchanged;
* a **filter bar** (for everyone who can see the tab): text (name, folder, tags), type, folder, tag chips with counts, and for the GM who can see it
  (everyone / players can see / GM only);
* the GM can tick several items for **bulk** actions: move to a folder, add or remove a tag, show to / hide from players; 🏷 on an item sets its folder and tags.

`POST /api/entity/<id>/media/organize` `{items:[{kind, ref}], folder?, set_tags?, add_tags?, remove_tags?}` (kind `image` with the picture's uid, or `audio` / `video`
with the clip id; only items on this entity are touched; `folder: ""` takes them out of a folder).
