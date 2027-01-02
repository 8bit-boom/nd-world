# Table views and table settings

Every kind's page (`/kind/{kind}`) has a card view and a table view (≡). With nothing configured the table shows the stat columns found in the
entries (items, feats, creatures, characters), or else the description.

## Table settings (GM)

In the table view, **⚙ Table settings** opens a dialog with a live preview. Settings belong to **one world and one entry kind**.

| Setting | Choices |
|---|---|
| Columns | name, subtype, description, tags, stats (automatic), single stats, template fields, connections, visibility, updated: show, order, own heading, width (40–800 px), whether players see it |
| Row spacing | compact, normal, roomy |
| Pictures | none, small, medium, large; rounded, square, circle |
| Long text | wrap, one / two / three lines, never wrap |
| Borders, stripes | default, full grid, rows only, none; striped rows |
| Sort | folder then name (default) or any column, ascending or descending |
| Group by | nothing, folder, subtype, first tag, visibility, a stat or a field |
| Rows per page | 10, 25, 50 (default), 100, 200, all |

**Automatic columns** keeps the default columns while the rest of the settings apply. **Reset to default** removes the kind's settings.
Anyone can click a column heading to sort by it; empty cells go last, numbers sort by value, styled and flooded ("Zalgo") names sort by their plain
form. A folder that has sub-folders shows one table per sub-folder, not paged; choosing *Group by* replaces those sections.

## What players get

All of it is worked out on the server (`rust/nd-gateway/src/table_view.rs`):

- A column with **Players see it** off is not in a player's page, and they cannot sort or group by it.
- **Visibility** is never shown to players. **Updated** is shown only if the GM ticks it.
- Descriptions, stats, fields, tags and subtypes are read from texts with `[gmonly]`, `[for=]`, `[reveal=]` and `[redacted]` already applied, in the
  card view too. Connections list only entries the viewer may open. A stat that none of a player's rows has is not shown at all.
- A player's filter box searches only the text they may read.
- The preview (`?tvpreview=` on the page, used by the dialog) works for the GM only. *As players see it* shows a player without personal grants.

## Storage and backups

`worlds.table_views_json` holds `{"<kind>": settings}`; `POST /api/table-settings/{kind}/save` with `{"settings": {...}}` (or `null` to reset) writes it,
GM only. It is a column of the world's row, so whole-server and per-world backups and restores carry it. The world JSON export carries it as
`world.table_views`, and importing that file replaces the settings of the kinds it names. Archive bundles (.zip) do not carry it.

## Random tables a player made

A player edits and deletes their own random table. Once it holds text they may not see (a `[gmonly]` or `[for=]` part the GM added), only the GM
and assistants can: the player's edit form would show the whole table and save it back.
