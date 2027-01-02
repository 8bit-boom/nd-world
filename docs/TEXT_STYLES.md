# Unusual text and text styles

GMs write names and prose with "Zalgo" (letters buried under combining marks), Unicode letter styles (𝔣𝔯𝔞𝔨𝔱𝔲𝔯, ｆｕｌｌｗｉｄｔｈ, sᴍᴀʟʟ ᴄᴀᴘs), runes and sigils.
nd-world keeps that text exactly as typed and makes the rest of the app cope with it.

## Rules

1. **Stored text is never changed.** No normalising, no stripping, no cutting through a letter and its marks.
2. Where the app needs a *plain* reading (searching, sorting, linking, titles, file names, AI prompts) it derives one on the fly.

Two derived forms (`rust/nd-render/src/plain.rs`, mirrored for the page in `static/js/nd-text.js`):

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

**The Text styles tool** (`static/js/nd-text-styles.js`): the `𝔄 Text styles` button under names, summaries and Markdown fields of the editors, and on its own
page `/text-styles` (menu entry, any signed-in person). It works on the selection (or the whole field), shows a live preview, applies (an Undo button then sits by the field until it is typed in again), and copies.

* **Presets**, each with a strength slider and re-roll:

| preset | what it does to the letters (travels with copy and paste) | effect added (only inside nd-world) | readable from the result alone |
|---|---|---|---|
| Lovecraftian / eldritch | creeping marks below, odd fraktur letters, sigils | `[eldritch]` | yes |
| Cyberpunk system glitch | swapped letters, block characters, error fragments, strike-through | `[glitch]` | **no** |
| Signal interference / static | lost letters, noise, marks through the middle | `[static]` | **no** |
| Ancient runic | Elder Futhark | - | **no** (English spelling is not recoverable; search still finds it) |
| Gothic / fraktur | black-letter alphabet | - | yes |
| Ghostly whisper | small capitals, faint marks above | `[whisper]` | **no** (case is lost) |
| Blood and horror | dripping marks | `[bleed]` | yes |
| Fae / enchanted | script alphabet and sparks | `[fae]` | yes (sparks stay) |
| Redacted military dossier | typewriter capitals, words blacked out | - | **no** |
| Holographic | sans or double-struck, brackets | `[holo]` | yes |

* **Zalgo:** strength 0 to 50 (default 15: the most marks above and below each letter, random per letter, plus one through the middle), named levels, separate
  above / middle / below switches, re-roll, copy. Pasting marked text into the result box reads it back.
* **Letters** (fraktur, script, double-struck, bold, italic, sans, monospace, small caps, fullwidth, circled, squared, upside down, mirrored, struck through,
  underlined), **Alphabets** (runes, Ogham), a searchable **symbol and sigil picker**, and **Effects** (Markdown fields).
* **Clean up.** What the tool wrote is remembered in this browser (the last 60 pieces), so *Clean up* on the same text gives the original back exactly. Without that
  (another device, edited text) it removes marks, styled letters, runes and effect tags; substituted letters and symbols cannot be undone, and the tool says so.

**Effect tags** in Markdown fields (names stay pure text):

`[glitch]` `[whisper]` `[flicker]` `[bleed]` `[runic]` `[static]` `[holo]` `[fae]` `[eldritch]` `[redacted]` `[spill]` `[color=red]` `[font=Name]…[/font]`

* They are drawn by CSS; the text underneath stays ordinary, searchable and read by screen readers.
* `[redacted]` is removed **on the server** for players (`nd-perm`, the same place that removes `[gmonly]`): they get a black bar and no text. A GM clicks the bar to
  read it; removing the tag in the editor reveals it to players.
* A reader can turn effects off (the ✦ control at the foot of a page that has them); `prefers-reduced-motion` stops the animations.
* Names are strict: a font name is letters, digits, spaces, `_` and `-` (40 at most); colours are the existing safe list; nothing in a tag becomes raw CSS or HTML.

**World fonts.** The GM uploads `.woff2`, `.woff`, `.ttf` or `.otf` (2 MB at most) on the world edit page. The file is checked to be a real font, stored under
`uploads/themes/<world id>/textfonts/` and served only to members of that world. `[font=Name]` uses it. Removing a font renames the file aside; nothing is deleted.

**The Workbench** is told about the effect tags only when the request asks for such an effect, so its other prompts are unchanged.

## Limits

* `[runic]` is a carved look (spacing and capitals); to write in runes use the Ancient runic preset or the Alphabets tab.
* The MCP server returns text exactly as stored.
* Native menus and dialogs (drop-down options, browser tooltips, `confirm()`) are drawn by the system; the page gives them plain text where it can.
* World fonts sit under the world's `uploads/themes/` folder, so they are in backups and travel wherever that folder does.
* Bundled fonts add about 0.72 MB to the image.
