# Map events: RPGMaker-style interactions

A GM attaches an **event** to any element of a schematic map (an NPC token, a prop, a pin). Players see a gold **!**
over it on the live map; clicking it opens a text box that runs the event: dialogue, choices, skill checks, items.
There is no scripting: a script is a short text in a closed set of steps, parsed and bounded by `map_events.rs`.

## Writing an event (GM, map editor, **Events** panel)

Select one element, write the script, **Save event**. The element must already be saved on the map.

The panel has a **Text** and a **Form** view of the same script. The form shows pages, steps, choices and checks as
fields you fill in (with ↑ ↓ ✕ buttons and an *add a step* menu for every kind of step); it writes the script text back
after each change, so the live check, test run and save work the same in either view. The form opens only for a script that
checks out (the text view tells you what to fix); `POST .../events/tree` turns a script into the steps it shows.

Every element with an event wears a small mark in the editor: a gold **!** (a player clicks it) or a dark **▶** (a secret
walk-up trigger; players never see these). The panel's **Events on this map** list shows them all; click a row to select that
element.

While you type, the panel checks the script and shows `Script OK: 2 pages` or the first mistake with its line (click
the message to select that line). The **+ say / choice / check / give / flag / page** buttons add a ready-made step.
**Test run** plays the script right there, without saving anything or touching a character: pick the options,
see the rolls (the dice repeat for one run; **Run again** rolls anew), and read what it *would also* do (show a
chest, tell the GM, change a quest). *Test with items* and *coins* pretend what the player carries, so `has:` and
`money:` options can be tried. Flags are the map's real ones; changes to them stay in the test.

```text
page
say Guard: Halt! Who goes there?
choice What do you do?
  option Offer a bribe if has:Gold coin
    take Gold coin x1
    set met_guard
    say Guard: Hm. I never saw you.
  option Sneak past
    check d20+2 vs 12 Stealth
      success
        say You slip by.
      failure
        say Guard: Hey! Stop!

page if flag:met_guard
say Guard: Back again? Make it quick.
```

| Step | Meaning |
| --- | --- |
| `say Name: text` | A line of dialogue. The name is one to three capitalised words; without one it is narration. |
| `choice prompt` | Then indented `option label [if conditions]` lines (up to 8), each with its own steps. Options whose condition fails are not shown. |
| `check d20+2 vs 12 Label` | Rolls the dice notation (the normal dice grammar) against the difficulty, shows the roll, then runs the indented `success` or `failure` block. |
| `set flag` / `set flag=3` | A flag on this map (`a-z 0-9 _`). |
| `add counter` / `add counter=-2` | A counter: adds to a flag (default 1). Test it with `flag:counter>=3` (also `<=`, `>`, `<`). |
| `show id` / `hide id` | Reveals or hides another element of this map by its id (shown under the Events panel): a stash, a door, a monster. Players see it appear on their next refresh. |
| `door wall-id open\|close\|lock\|unlock` | Works a door or window of this map (the Events panel lists the ids, with an **insert** button). `open` on a locked door says it is locked, so unlock it first; `lock` closes and locks; a broken door stays broken. The map's physics ticks as for any door change. |
| `teleport map-slug x y` | Moves the acting character's token to another floor of this map group (the floors of **Add floor**). Refused, with a reason shown, while either map is in a fight. The player's view follows. |
| `log text` | A line in the GM's event log (Events panel), with who did it. The last 200 per map are kept. |
| `pay 5 gp` / `gain 10 gp` | Coins on the acting character (the coin's abbreviation, as on the sheet; amounts up to two decimals). `pay` without enough just says so and charges nothing, so guard it with `money:`. `gain` adds a coin the character lacks. |
| `quest active\|complete\|failed\|secret Quest title` | Changes a quest of this world (found by title, any capitalisation). `active`, `complete` and `failed` also put it in the players' quest log and tell the player ("New quest: ..."); `secret` hides it again. A title that does not match says so and changes nothing. |
| `tell_gm text` | A private line in the GM's queue (the Direct Interactions page and the map's 💬 Private drawer), headed with the character and the map. The player is told "The GM has been told." It is a queued whisper from the player: they can read it, the GMs can read and resolve it, nobody else sees it. Use `log` for a quiet note that needs no action. |
| `spawn Name [xN]` | Creature tokens appear in a ring around the element (up to 20 a step, 40 a run), visible to the players, red. A creature that exists in the world's entities brings its sheet's hit points; any other name is a plain 10-hp token. This puts the monsters on the map; it does **not** start a combat, so you roll initiative with the usual combat tools (or **Play**) when you are ready. Pair it with a hidden element and a walk-up trigger for an ambush. |
| `fight Name [xN]` | Like `spawn`, and a **combat starts**: every character with a token on the map plus the creatures become a combat session linked to the map, and every token is linked to its combatant (the same shape the one-click Play builds). Several `fight` lines in one run make one fight. Initiative is not rolled: you run the rounds from the combat tracker. Refused with a note when the map already has a fight. |
| `give Item [xN]` / `take Item [xN]` | Moves items on the player's own character. `take` of something they do not have just says so. |
| `end` | Stops. |

Conditions (`page if ...`, `option ... if ...`, joined with `and`): `flag:name`, `!flag:name`, `flag:name=3`,
`flag:name>=3` (also `<=`, `>`, `<`), `has:Item name`, `money:5 gp` (carries at least that much). Pages are tried **last to first** and the last whose conditions hold runs, so put the default page
first. Indent with two spaces; `#` starts a comment line. Limits: 400 steps, 12 pages, 600 characters a line,
nesting 6 deep, 16 KB.

Flags belong to the map and are listed (with a **clear** button) under the Events panel.

## A shop in six lines

```text
choice A healing potion, 5 gp.
  option Buy it if money:5 gp
    pay 5 gp
    give Potion
    say Vendor: Pleasure doing business.
  option Walk away
```

## Writing events in Map Maker

On a battle map, the studio's **❗ Event** tool (key **J**) puts an event on the map without leaving it: click a spot, give
it a name, pick *a player clicks the !* or *walks up to it (secret trigger)*, tick *Players do not see the marker* if you
want a hidden trigger, and write the script in the same format as above. Click the event again to edit or delete it. The
studio only stores the script (in the marker's note, as `NDWORLD-EVENT:` and a small JSON); it does not check it.

nd-world reads those markers in the **Prepare** step. **Create playable copy** sends the floor's events along; for a copy that
already exists, **Sync events to playable copy** sends them on demand (artwork and wall refreshes leave events alone).
Each event becomes a pin on the copy (gold ! unless hidden or secret) with the event attached, in the copy's own pixels. The
script is checked then: a mistake is reported by marker id with its line and that event is skipped, the others go through.

The sync only ever manages the pins it made itself (they carry `studio_event`): it never touches your own elements, refuses
an id that clashes with one, and removes a pin and its event when you delete the marker in the studio. Edit a studio event
in the studio and sync again; an event you edit in the nd-world editor is replaced by the studio's version on the next sync.
`POST /api/cartographer/events-sync` (GM) is the route behind both buttons.

## Hidden parts of the words

Everything a run sends to anyone but the GM follows the entry rules: `[gmonly]`, `[for=ID]`, `[reveal=DATE]` and `[redacted]` parts are
removed from speakers, lines, choice prompts, option labels, notes and element labels (also on the players' map and the TV). An option whose
whole label is hidden from a player is not offered to them; a line with nothing left reads "…". The text of `tell_gm` reaches the GM only: the
player's own list of private messages shows that one was sent, not its words.

## Triggers

Each event starts **when a player clicks the gold !** (the default) or **when a player walks up** (a secret trigger,
for traps, tripwires and "you enter the throne room" moments). Pick it under **Starts when** in the Events panel.

A walk-up trigger on a **drawn rectangle, circle or polygon** is a *region*: it fires when the token's centre steps inside
(a room, a doorway, a tripwire strip). On a pin, token or prop it fires when their edges meet. Either way it is judged by the server, never the browser: players are not told where the triggers are, and a
hidden element can carry one. After the player's own token moves, the page asks the server "did that trip anything?";
the answer is only the event itself. It springs once per entry (walk out of its reach and back in to spring it again) and
only when one of its pages applies, so a one-time trap is a page with a `flag:` condition that follows the first.

## What the server enforces

- Only the GM writes, lists scripts or clears flags. Players get `event-targets` (which elements have a usable event;
  hidden elements are left out) and can start and answer.
- A player acts through a character they own and must have a token on the map within reach of the element
  (at least 120 px, or four token radii); a GM may act for any character from anywhere.
- The server keeps the place in the conversation. Each answer carries a sequence number: an out-of-step answer is a 409,
  the same answer sent twice returns the first result (a roll is never repeated), and a choice that was not offered is refused.
  A conversation belongs to the user who started it and expires after an hour; editing the event ends open ones politely.
- A run can only: talk, ask, roll, set this map's flags, give or take items on the acting character. It cannot name a
  route, table or other character.

## Routes

`GET /api/maps/schematic/{slug}/events` (GM; scripts, flags, log, doors), `GET .../event-targets`, `POST .../events/{element}` (GM, `{script}`),
`POST .../events/{element}/delete` (GM), `POST .../events/{element}/start` (`{character_id}`),
`POST .../events/session/{id}/advance` (`{seq, choice?}`), `POST .../events/touch` (`{character_id}`, after a move), `POST .../events/preview` (GM, the test run: `{script, answers, seed, has, coins}`), `POST .../events/tree` (GM, `{script}` -> the steps for the form),
`POST .../events/flags/reset` (GM, `{flag?}`).

Code: `rust/nd-gateway/src/map_events.rs` (parser, compiler, interpreter), `map_events_api.rs` (routes), tables in
`startup.rs` (`map_events`, `map_event_flags`, `map_event_sessions`, `map_event_touch`, `map_event_log`); UI in `static/js/map-events.js` (players) and
`static/js/map-events-editor.js` and `map-events-form.js` (GM). Tests: unit tests in `map_events.rs`, `rust/nd-gateway/tests/map_events.rs`.

## Next

Walk-up triggers on the studio's own drawn regions, and checking the script inside the studio.
