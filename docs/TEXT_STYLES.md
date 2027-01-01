# Unusual text and text styles

GMs write names and prose with "Zalgo" (letters buried under combining marks), Unicode letter styles (𝔣𝔯𝔞𝔨𝔱𝔲𝔯, ｆｕｌｌｗｉｄｔｈ, sᴍᴀʟʟ ᴄᴀᴘs), runes and sigils.
nd-world keeps that text exactly as typed and makes the rest of the app cope with it.

## Rules

1. **Stored text is never changed.** No normalising, no stripping, no cutting through a letter and its marks.
2. Where the app needs a *plain* reading (searching, sorting, linking, titles, file names, AI prompts) it derives one on the fly.

Two derived forms (`rust/nd-render/src/plain.rs`, mirrored for the page in `static/js/nd-text-core.js`):

| form | what it does | used for |
|---|---|---|
| `plain` | removes a *flood* of combining marks (a word with a letter under 3 or more diacritics, or 5 or more marks of any kind) and turns styled letters into ordinary ones. Ordinary accents (é, й, Việt) and other scripts are left alone. | tab titles, file names and slugs, AI prompts, autolinks, sorting |
| `skeleton` | `plain`, effect tags removed, lower case, Latin accents off, runes read as letters, invisible characters off | search, `@` suggestions, duplicate detection, list filters |

## Handling (everywhere)

* **Containment.** `static/js/nd-text.js` wraps each flooded word in `span.nd-zalgo` (a clipped inline block with a little head and foot room), so the marks cannot cover
  the rest of the page; a screen reader is given the plain word. The world setting **Let stacked marks spill** (world edit page) lets them run free; so does the
  `[spill]…[/spill]` tag on one passage. A reader who turns text effects off always gets them contained.
* **Glyph fallback.** Runes, Ogham, alchemical, astrological and other symbols and mathematical letters are wrapped in `span.nd-glyph`, whose font list ends in bundled
  Noto fonts (`static/fonts/`, SIL Open Font Licence, licence included). A browser downloads them only when such a character is on the page.
* **Search** (`LIKE`, and an extra pass beside the full-text index for styled entries), **sorting** (`nd_sort`), **autolinks**, **duplicate detection**, **`@` suggestions**
  and list filters use the plain forms.
* **AI.** Every request to the model has its messages turned to `plain`. Where a model's draft or edit comes back, `restyle` puts the GM's styled names and words back, so a
  draft cannot quietly replace them.
* **Truncation** counts grapheme clusters, never splitting one.
* **Exports, imports, backups, print** carry the text unchanged.

## Feature: text styles and effects

**The Text styles tool** (the `𝔄` button next to names, summaries and Markdown fields; usable on a phone): corruption with an intensity slider, letter styles, runes and
Ogham, a searchable symbol and sigil picker, effects (Markdown fields only) and *clean up* back to plain text. It works on the selection (or the whole field), shows a
preview, and has undo.

**Effect tags** in Markdown fields (names stay pure text):

`[glitch]` `[whisper]` `[flicker]` `[bleed]` `[runic]` `[redacted]` `[spill]` `[color=red]` `[font=Name]…[/font]`

* They are drawn by CSS; the text underneath stays ordinary, searchable and read by screen readers.
* `[redacted]` is removed **on the server** for players (`nd-perm`, the same place that removes `[gmonly]`): they get a black bar and no text. A GM clicks the bar to
  read it; removing the tag (the right-click menu in the read view) reveals it to players.
* A reader can turn effects off (the ✦ control with the reading controls); `prefers-reduced-motion` stops the animations.
* Names are strict: a font name is letters, digits, spaces, `_` and `-` (40 at most); colours are the existing safe list; nothing in a tag becomes raw CSS or HTML.

**World fonts.** The GM uploads `.woff2`, `.woff`, `.ttf` or `.otf` (2 MB at most) on the world edit page. The file is checked to be a real font, stored under
`uploads/fonts/<world id>/` and served only to members of that world. `[font=Name]` uses it. Removing a font renames the file aside; nothing is deleted.

## Limits

* The MCP server returns text exactly as stored.
* Native menus and dialogs (drop-down options, browser tooltips, `confirm()`) are drawn by the system; the page gives them plain text where it can.
* World fonts travel with a full backup of `uploads/`, not inside a single-world export.
