# Locations and maps

A Location (an entity of kind *location*) can be linked to the maps that show it, and every map page names its Locations.

| Link to | Where it comes from | Who can open it |
| --- | --- | --- |
| **Map** | a drawn/imported map under **Maps** | everyone who can see the map |
| **Battle map** | a schematic | the GM opens the editor, players the live view |
| **Map Maker project** (optionally one **floor**) | a project in the studio | the GM only (the studio is GM-only) |

## Using it

- **On a Location page** there is a **// MAPS** section. The GM picks *Map / Battle map / Map Maker project*, a target (and a floor for a
  project), ticks **players can see** if players should get the link, and presses **Link**. Each link has a checkbox to show or hide it
  and ✕ to remove it. Players see the section only when at least one link is switched on for them.
- **On a map page** (the drawn map's toolbar, the battle map editor and live view, the Map Maker page) the Locations linked to that map
  appear as chips (📍 Tavern) that open the Location. In the GM's views a **Link a Location…** picker adds one and ✕ unlinks; a chip
  marked *(hidden from players)* is not shown to players. The live player view shows the chips only. The Map Maker page follows the studio itself: it reads the project from the studio's picker
  (or `?project=doc_...`) and the active floor from its floor tabs, and changes when you switch either. Its picker has a **this floor only**
  tick (on by default) for new links.
- A link to a whole project counts for every floor of it; a link to one floor appears only for that floor.

## Markers that open a Location

On a drawn map, the GM's marker dialog has **Opens a Location (optional)**. Clicking that pin then shows **📍 Tavern →** and the
Location's summary in its popup, for anyone who may open that Location (nobody else sees anything: a Location hidden from players
leaves the popup as it was). This is independent of the **players can see** switch above, which controls the Location page's own maps list.
The Location's own page lists these pins too (**📍 Old Tavern on The City**, marked *pin*): the link lands on the map with that pin's popup open
(`/maps/{slug}?marker=N`). `GET /api/entities/{id}/maps` returns them as `pins`. `GET /api/entities/{id}/brief` returns the name, kind, a 200-character summary and the page URL of a Location this person may open.

## Rules the server keeps

- Only the GM links, unlinks or lists what can be linked; only **Locations** take map links, and only maps that exist in the world.
- A link is **hidden from players until the GM switches it on**. Even then a player sees it only if they may open the Location itself
  (a Location hidden from players says nothing, not even that it has maps) and only for maps whose link kind they can open.
- Deleting a map or a battle map removes the links to it; deleting the Location removes its links; links to a map that has vanished
  are skipped.

## Routes

`GET /api/entities/{id}/maps`, `POST /api/entities/{id}/maps` (`{kind: map|schematic|project, ref, floor?, label?, visible?}`),
`POST /api/entities/{id}/maps/delete`, `GET /api/map-links/choices` (GM), `GET /api/map-links/for?kind=&ref=&floor=`.
Code: `rust/nd-gateway/src/entity_maps.rs`, table `entity_map_links` (`startup.rs`), UI `static/js/location-links.js`.
Test: `rust/nd-gateway/tests/entity_maps.rs`.

This is separate from the Map Maker *entity placement bindings* (an entity placed on a studio object, shown as MAP PLACEMENTS on the
entity page); those say *where on a map* something is, this says *which map shows a Location*.
