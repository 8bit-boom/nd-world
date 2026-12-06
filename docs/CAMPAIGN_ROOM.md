# Campaign Room

`/campaign` (also `/room`; the old `/sessions/<id>/room` redirects here): one place for the whole campaign where the GM pins everything it
needs and opens any of it in a click. GM only. It replaced the per-session Session Room; what sessions had pinned was merged in once.

**What can be pinned:** entities (NPCs, characters, locations, organizations, creatures, items, events), maps, battle maps (schematics), Map Maker
projects, quests, parties, fights, pages, audio and video clips, loose **notes**, and **links** to any page of this site (e.g. `/tables/12`).
A pin sorts itself into a section by type (NPCs, Locations, Organizations, Creatures, Items, Events, Maps, Quests, Music & sound, Notes, Links)
unless you name a section; sections can be renamed and cards dragged between them.

**Quick access:** `/` or `Ctrl+K` focuses the add box (the kind filter can narrow to NPCs, Locations, Organizations, Creatures, Items ...);
click a card to open it in the viewer beside the board (up to 16 tabs); `Alt+1` ... `Alt+9` open the first nine; `Esc` hides the viewer;
**Prepare / Run** switches layouts; sections collapse (browser-only state). The header links to the latest session.

**Several campaigns:** a world can keep up to 30 campaigns, each with its own pins and its own **layout**, saved with the campaign. The switcher and the ⋯ menu
create, rename, duplicate (notes are copied as new notes) and delete them (a world keeps at least one; deleting removes the pins, not the things).
Layouts: **Board** (cards + viewer), **Compact links** (a name per pin; a click opens a draggable, resizable, foldable window; up to 8 at once;
`Esc` closes the top one) and **Compact list + viewer**.

**In the GM Cockpit:** *Add panel → Campaign Room* shows the room as a compact window; clicking a name opens an entity or page as a Cockpit
window of its own (an existing one is brought forward). `/campaign?c=<id>` opens a given campaign; the last one is remembered in the browser.

**Quality of life**
* **Pin from anywhere (GM):** press `Alt+P` on an entity, quest, map, battle map, party, fight, page or Map Maker project; or right-click a link to one (or the title of an entity page) → *Add to Campaign Room*. It goes to the campaign you used last in the room.
* **⋯ More:** *Add many…* (every entity of a type, or what a session features), *Select pins…* (move several to a section or remove them together), *Export as Markdown*, *Print the run-sheet*, collapse / expand all sections.
* **Sections:** drag the ⠿ grip to reorder them, **A–Z** sorts one, ✏ renames.
* **Compact windows** reopen where you left them (open set, position, size, folded), per campaign, in this browser.

**Limits:** 1,000 pins per campaign, 30 campaigns, 16 viewer tabs, 120 search results.

**API** (all GM): `GET /api/campaign-room[/<cid>]` (no id = the world's first campaign), `POST …/<cid>/items` `{kind, ref?, section?, label?, note?}`,
`POST …/<cid>/items/<iid>`, `POST …/<cid>/items/<iid>/delete`, `POST …/<cid>/order` `{order:[{id, section}]}`, `POST …/<cid>/bulk` `{from: kind|session, kind|id, section?}`, `POST …/<cid>/bulk-delete` `{ids}`, `GET …/<cid>/export.md`, `GET /api/campaign-room/search?q=&kind=`
(`kind=entity:npc` narrows entities to a type), `GET|POST /api/campaign-room/campaigns` `{name, layout?}`, `POST …/campaigns/<cid>` `{name?, layout?}`,
`POST …/campaigns/<cid>/delete`, `POST …/campaigns/<cid>/duplicate`. Data: tables `campaigns` and `session_room_items` (`game_session_id` is the campaign id).

# Media tab: folders, tags and filtering

On an entity's Media tab every picture, audio and video can be filed:
* a **folder** (a name; `/` nests, e.g. `Maps/Handouts`; choosing a folder also shows what is nested in it) and **tags** (short words), kept in
  `entity_media_meta` by (entity, kind, ref) so the picture list and the clip libraries are unchanged;
* a **filter bar** (for everyone who can see the tab): text (name, folder, tags), type, folder, tag chips with counts, and for the GM who can see it
  (everyone / players can see / GM only);
* the GM can tick several items for **bulk** actions: move to a folder, add or remove a tag, show to / hide from players; 🏷 on an item sets its folder and tags.

`POST /api/entity/<id>/media/organize` `{items:[{kind, ref}], folder?, set_tags?, add_tags?, remove_tags?}` (kind `image` with the picture's uid, or `audio` / `video`
with the clip id; only items on this entity are touched; `folder: ""` takes them out of a folder).
