# World themes

A world's theme is **one JSON file**. You can write it by hand, ask a chat AI to write it, export it from one world and import it into another. A theme file is
**data only**: it cannot run code, call another site, hide the app's controls, or override a person's own accessibility choices (High contrast, reduced motion).

- Import / export / revert: the theme page (world settings → **Open the theme page**; site GM or the world's owner).
- Worked example: [`docs/world-theme-worm.json`](world-theme-worm.json) — *Chronicles of the Worm*, a glowing ouroboros that turns slowly with the title inside it.
  The theme page offers it and a flat one for download (`/static/theme/samples/worm.json`, `gothic-moonlight.json`).
- Plan and what is still to come: [`docs/WORLD_THEMES_PLAN.md`](WORLD_THEMES_PLAN.md).

Status: the nine passes of the plan are built.

## Every top-level key

<!-- keys:start -->
| Key | What it is | Where below |
|---|---|---|
| `v` | `2` unlocks `hero` and `assets` | The two shapes |
| `name` | the theme's name | Flat keys |
| `accent` | the world's accent | Flat keys |
| `bg` | page background | Flat keys |
| `bg2` | surfaces | Flat keys |
| `bg3` | fields and raised parts | Flat keys |
| `border` | lines | Flat keys |
| `neon2` | second accent | Flat keys |
| `neon3` | third accent | Flat keys |
| `yellow` | gold accent | Flat keys |
| `text` | letters | Flat keys |
| `text_dim` | quiet letters | Flat keys |
| `hero_glow_color` | the hero title's glow | Flat keys |
| `font` | body font | Flat keys, Fonts |
| `font_heading` | headings | Flat keys, Fonts |
| `font_display` | the hero title | Flat keys, Fonts |
| `google_fonts_url` | old files only | Flat keys |
| `hero_letter_spacing` | custom title spacing | Flat keys |
| `hero_graphic` | the old ball above the title | Flat keys |
| `hero` | emblem, title, divider | hero, the title |
| `assets` | drawings, pictures, fonts | assets |
| `backgrounds` | behind the hero and the page | backgrounds |
| `ambience` | embers, snow and the like | ambience |
| `shape` | corners, lines and depth | shape, areas, kinds |
| `areas` | one part of the app at a time | shape, areas, kinds |
| `kinds` | colours of entry kinds | shape, areas, kinds |
| `ornaments` | frames, dividers, marks | ornaments and brand |
| `brand` | logo, name, tab icon | ornaments and brand |
| `surfaces` | a look per kind of page | surfaces |
| `modes` | a light and a dark side | modes |
| `moods` | switched on during play | moods |
<!-- keys:end -->

`palette` (below) is read on import and becomes plain colour keys; `extends` starts from a shipped preset.

## The two shapes

A file is a JSON object. It may also be **pasted** (the box "Paste the AI's answer here"), with a ``` fence or a sentence before and after it, `//` or `/* */` comments
and trailing commas (each said in a note). A text that is cut off, or that holds two objects, is refused.

A colour may be `#rgb`, `#rrggbb`, `rgb()`, `hsl()`, `#rrggbbaa` or a CSS colour name; it is stored as `#rrggbb` and transparency is dropped with a note.
`"extends": "gothic"` (the key of a shipped preset) starts from that theme and changes it; the stored theme is complete and keeps no link. Common other names are
read and said: `background` → `bg`, `textColor` → `text`, `colors.*` / `palette.*` → the top level, `fonts.heading` → `font_heading`, camelCase spellings,
`hero.emblem.svg` → an asset used by a layer. An unknown key close to a real one gets "Did you mean `text_dim`?".

The old flat shape (v1) works unchanged. Adding `"v": 2` unlocks `hero` and `assets`. An old server reads a v2 file as a plain palette.

### Flat keys (v1)

| Key | Value | Effect |
|---|---|---|
| `name` | text, up to 120 characters (control characters and `< > { } \` are removed) | shown on the theme page |
| `accent` | `#rgb` or `#rrggbb` | the world's accent (stored in the world, not in the theme) |
| `bg` `bg2` `bg3` `border` `neon2` `neon3` `yellow` `text` `text_dim` | `#rgb` / `#rrggbb` | the matching colour variable. If a theme sets **any** of `bg bg2 bg3 border text text_dim`, the missing ones are worked out, see *Readable in every theme*. |
| `font` `font_heading` `font_display` | up to 120 of letters, digits, space, `,` `'` `-` | body font, all headings, the hero title only |
| `google_fonts_url` | (old files) | not used and not kept: it is read for the family names, which the import note lists as on this server or not |
| `hero_glow_color` | colour | the hero title's glow |
| `hero_letter_spacing` | a number with `em`, `rem` or `px`, or `normal` | custom hero title only; limited to -0.2 .. 1 em (-3.2 .. 16 px) |
| `hero_graphic` | `moon`, `circle`, `none` | the old 92 px ball above the title; replaced by `hero.emblem` when there is one |

### `palette`: a whole palette from one colour

`"palette": "#c43a2e"` or `"palette": {"seed": "#c43a2e", "base": "dark", "feel": "warm"}`. `base` is `dark` (default) or `light`; `feel` is `muted`, `vivid`,
`warm`, `cold` or `mono` (one hue), and without it the seed's own character is kept. It makes `accent`, `bg`, `bg2`, `bg3`, `border`, `neon2`, `neon3`, `yellow`,
`text`, `text_dim` and `hero_glow_color`, all readable as text on the three backgrounds, the same every time. A key the file also sets keeps its own value. The stored
theme has the plain colours (an export does not carry `palette`). Without a `seed`, `palette: {…}` is read as another name for the colour keys themselves.

A theme manager can also ask `GET /worlds/{id}/theme/palette.json?seed=%23c43a2e&base=dark&feel=warm`, or `?picture=/uploads/…` (a picture this world uses) for up
to three seed colours from it, or `?sample=rrggbbrrggbb…` (at most 64 by 64 pixels) for a picture only the browser can read. In the editor this is
**Start**.

### Readable in every theme

The file's colours are not changed; the **page** shows corrected *text* colours wherever one would be under 4.5:1 on `bg`, `bg2` or `bg3`, separately for a
person's Dark, Dim and Light looks: links, headings and chips drawn in `accent` / `neon2` / `neon3` / `yellow`, body and dim text, black or white writing on accent
buttons, and the app's own fixed colours (errors, the eight entity-kind colours; on a light theme also its greys and dark panels). The theme page lists what was
corrected ("Links (the accent) on the background: 2.1:1, needs 4.5:1. The page shows them in `#8e6cac`."). It warns and corrects, it never blocks. A world without a
theme keeps the app's colours (only a weak accent gets a readable link colour in Dark and Dim). High contrast is never touched.

A theme may give only some of `bg bg2 bg3 border text text_dim`. A `bg` lighter than 0.4 luminance makes it a light theme: missing `text` / `text_dim` come from the
app's Light palette, otherwise from Dark; missing `bg2`, `bg3` and `border` are mixed from the theme's own `bg` and `text`.

### Fonts

Every page takes its fonts from this server; none asks another site (the pages carry `Content-Security-Policy: font-src 'self' data:; style-src 'self' 'unsafe-inline'`).
These families are shipped (WOFF2, Latin and, where the family has it, Cyrillic; licences in `static/theme/fonts/licenses/`, list in
`static/theme/fonts/manifest.json`):

- With Cyrillic: Alegreya, Cormorant, Cormorant Garamond, EB Garamond, Exo 2, Oswald, Philosopher, Playfair Display, Roboto Condensed.
- Latin only: Almendra, Almendra SC, Audiowide, Bebas Neue, Black Ops One, Chakra Petch, Cinzel, Cinzel Decorative, Crimson Text, IM Fell English, Metamorphous,
  Michroma, Nosifer, Orbitron, Pirata One, Quantico, Rajdhani, Special Elite, Titillium Web, UnifrakturCook, UnifrakturMaguntia, Zen Dots.

For a family without Cyrillic, the page puts a shipped one with it right behind (EB Garamond, or Exo 2 for sans letters), so Russian text is drawn the same way
everywhere; the import says so. A family that is neither shipped nor a common computer font is noted: only a computer that has it shows it.

A theme may carry its own font file: an asset of type `font`, named in a font list like any family.

```json
"font_display": "hand, cursive",
"assets": {"hand": {"type": "font", "data": "<base64 of a TTF, OTF or WOFF2 file>"}}
```

It is taken only with the box **I may use the fonts in this file** ticked (form field `font_rights=1`): you answer for its licence. At most 4 fonts, 1 MiB each
(a WOFF2 may unpack to 8 MiB). The header and tables are checked and nothing is converted. A font asset can only be used by `font`, `font_heading` and
`font_display`.

### `hero` (v2)

| Key | Value |
|---|---|
| `hero.min_height` | 0 .. 720 px; on a phone at most 60 % of the screen height. With `around_title` / `behind` it is raised (with a note) to what the emblem shows: `size` × the larger of the largest layer `scale` and 0.96 × glow `size` |
| `hero.emblem.place` | `above` (default), `around_title`, `behind`, `left`, `right`; on a phone `left` / `right` become `above` |
| `hero.emblem.size` | 48 .. 640 px (default 240); also at most 82 % of the hero's width |
| `hero.emblem.size_phone` | 48 .. 360 px (default 170 or `size` if smaller) |
| `hero.emblem.glow` | `color` (colour; default the hero glow or accent), `size` 1 .. 2 times the emblem (1.3), `strength` 0 .. 1 (0.5), `animate` |
| `hero.emblem.layers` | 1 to 4 objects, drawn bottom to top (more are cut with a note) |
| layer `asset` **or** `builtin` | an asset name from `assets`, **or** one of `ouroboros`, `moon`, `circle`, `sigil`, `eye`, `star`, `gear`, `dragon`, `crown`, `skull`, `tree`, `sun`, `eclipse`, `compass`, `rune_ring`, `chain_ring`, `thorn_ring`, `orbit_ring` |
| layer `frames`, `seconds` | instead of `asset`: 2 to 24 names from `assets`, shown one after another with a crossfade; `seconds` 4 .. 3600 is one whole round (6 per picture, never under half a second each). The first picture stays when motion is reduced |
| layer `x` `y` | -50 .. 50, offset from the middle in percent of the emblem (0) |
| layer `turn` | 0 .. 360 degrees, the start angle (0) |
| layer `delay` | 0 .. 600 seconds before its animations start (0); until then it shows their first frame |
| layer `opacity` | 0 .. 1 (1) |
| layer `scale` | 0.1 .. 1.5 (1) |
| layer `blend` | `normal`, `screen`, `multiply`, `overlay`, `soft-light`. It mixes a layer with what is under it **inside the emblem** (lower layers and the glow). With `around_title` and `behind` the emblem is a layer of its own, so `blend` does nothing against the hero's background there |
| layer `tint` | a colour: the drawing is used as a stencil and filled with it |
| `animate` | `{"name": ..., "seconds": ..., "direction": "normal" or "reverse"}`; a **layer** also takes a list of two |

### The title, its lines and the width of the hero (v2)

| Key | Value |
|---|---|
| `hero.title` | a style word, or an object with the keys below. Styles: `plain`, `glow` (the look without a theme), `gradient`, `outline`, `engraved`, `embossed`, `neon` |
| `hero.title.style` | one of the styles (`glow`) |
| `hero.title.colors` | 1 to 3 colours, top to bottom for `gradient`; the second colours the "DATABASE" of the default title. Without them the accent |
| `hero.title.glow` | 0 .. 1 (1 for `glow`, else 0) |
| `hero.title.case` | `none`, `upper`, `small-caps` |
| `hero.title.weight` | 300 .. 900 |
| `hero.title.size` | 0.6 .. 1.6 times the usual size (at most 1.25 inside a ring) |
| `hero.title.align` | `left`, `center`, `right` (not inside a ring) |
| `hero.title.place` | `top`, `middle`, `bottom` of the hero (needs a `min_height` to be seen; not inside a ring) |
| `hero.subtitle` | `color`; `style` `plain`, `italic`, `spaced` |
| `hero.divider` | a line between title and subtitle: `line`, `diamond`, `swords`, `vine`, `circuit` (in the first title colour), or `{"asset": "name"}` |
| `hero.wide` | `true`: the home page's hero is a banner as wide as the page, above the column (it is then not moved by the home layout editor) |

Under High contrast, forced colours and printing the title is plain text. It always stays real text. A title colour that is under 3:1 on the hero gets a thin dark or
light edge.

Nothing of an emblem leaves the hero: the 82 % limit is divided by a layer `scale` above 1 (and by what an `x` / `y` offset adds), what still reaches past the edge is cut off, and on a phone the emblem
is shrunk so that it and its glow stay within 60 % of the screen height. A title of 15-28 or 29-60 characters is drawn smaller inside a ring; over 60 characters the
emblem is drawn `behind` the title instead of around it.

Animation names and seconds (default; allowed range): `rotate` 60 (8 .. 600), `pulse` 6 (2 .. 60), `flicker` 7 (4 .. 60), `float` 8 (3 .. 600), `drift` 40 (3 .. 600),
`sway` 10 (4 .. 600; `degrees` 1 .. 15, default 8), `breathe` 6 (3 .. 60), `tick` 60 (8 .. 600, one turn; `steps` 12 .. 60, default 12), `orbit` 40 (8 .. 600; a layer with
`x` / `y` circles the middle), `fade` 8 (4 .. 600; `from` and `to` are factors of the layer's opacity, 0.2 and 1). Two animations of one layer must move different
things (`rotate`, `sway`, `tick` turn it; `float`, `drift`, `orbit` move it; `breathe` scales it; `pulse` scales and fades it; `flicker`, `fade` fade it); the second is
dropped with a note otherwise. With `delay` two layers can take turns, a moon fading into an eclipse.
Only transform, translate, rotate, scale and opacity move. `flicker` dips to 75 % at most twice a second, so it never flashes. Under a person's reduced-motion setting (the system's, or the
account's "reduced") the emblem is **still**; High contrast hides the glow; the emblem is skipped when printing; the "hero on every page" banner shows it still outside
the home pages, and not at all inside `?embed=1` windows. The emblem never takes clicks and is hidden from screen readers.

### `backgrounds` (v2)

`backgrounds.hero` is behind the home title; `backgrounds.page` is behind the whole page, only on the home, search, list and entity pages (never on maps, cockpit,
combat, boards, dice, the editors, in `?embed=1` windows or in print). Short form: a pattern name, `"backgrounds": {"page": "parchment"}`.

| Key | Value |
|---|---|
| `backgrounds.hero.layers`, `backgrounds.page.layers` | 1 to 4 layers, drawn bottom to top; each is a pattern name, or an object with exactly one of `asset`, `gradient`, `pattern` |
| layer `asset` | a name in `assets` (a drawing or picture) |
| layer `gradient` | `type` `linear` (default), `radial`, `conic`; `angle` 0 .. 360 (180); `stops` 2 to 6, each a colour or `{"color", "alpha" 0 .. 1, "at" 0 .. 100}` |
| layer `pattern` | `parchment`, `stone`, `leather`, `linen`, `stars`, `nebula`, `hex`, `grid`, `circuit`, `scanlines`, `runes`, `waves`, `damask`, `rust`; with `color` (default the text colour) and `scale` 0.5 .. 3 |
| layer `fit` | `cover` (default), `contain`, `tile`, `size` (with `size` 16 .. 2560 px wide) |
| layer `x` `y` | 0 .. 100, the position in percent (50) |
| layer `opacity`, `blend`, `fade` | 0 .. 1; `normal`, `screen`, `multiply`, `overlay`, `soft-light`; `none`, `edges`, `bottom` |
| `overlay` | `color` (default the page background), `strength` 0 .. 1 |

**Text stays readable without your help.** The server measures each picture's light and dark ends (a drawing: its colours), works out the lowest dimming at
which the text reads at 4.5:1 and uses it; a weaker `overlay.strength` is raised and said, a stronger one is kept. Blended layers count as pure black and white. Over a
page background the dim text is shown a little brighter.

A hero background covers the picture uploaded on the home editor; that stays and comes back when the theme is cleared. A `backgrounds.hero` with **only** an `overlay`
sets how dark the uploaded picture is, down to what still reads over any picture.

```json
{"v": 2, "bg": "#f4e6c8", "text": "#2a1c0c", "accent": "#7a2a12",
 "backgrounds": {"page": "parchment", "hero": {"layers": [{"gradient": {"stops": ["#e9cf98", "#f6ead0"]}}, {"pattern": "waves", "fade": "bottom"}]}}}
```

### `ambience` (v2)

Embers, snow, fog and the like, drifting behind the content. Short form: `"ambience": "embers"`.

| Key | Value |
|---|---|
| `kind` | `embers`, `snow`, `rain`, `ash`, `fog`, `stars`, `fireflies`, `spores`, `petals`, `dust`, `data` (falling glyph dashes), `scanlines` |
| `color` | a colour; each kind has its own |
| `amount` | 0 .. 1 (0.4); never more than 70 % opacity in the hero or 35 % on a page, half on a phone |
| `speed` | 0.5 .. 2 (1) |
| `where` | `hero` (default) or `page` |

It shows only on the home, search, list and entity pages, behind the content, and pauses when out of sight. A person whose device asks for reduced motion sees a still
picture of `stars`, `scanlines` and `dust` and nothing of the others; High contrast and print show none. Everyone can also turn it off for themselves:
**Settings of the layout, World effects: On / Off**.

```json
{"ambience": {"kind": "snow", "amount": 0.6, "where": "page"}}
```

### `shape`, `areas`, `kinds` (v2): the app's own look

The short form is enough for most themes:

```json
"shape": "parchment"            or  "shape": "cut thick glow"
```

- Matched sets (one word): `parchment`, `terminal`, `steel`, `velvet`, `paper`, `glass`.
- Or up to three words, one of each: corners `sharp` `soft` `round` `cut`; lines `none` `thin` `thick` `double` `dashed`; depth `flat` `soft` `hard` `glow`.
  The object form is `{"set": …, "corners": …, "lines": …, "depth": …}`.

`areas` names one part of the app and sets any of its values:

```json
"areas": {"card": {"bg": "#1c1408", "text": "#f1e6c8", "border": "#8a6a34", "radius": 10}, "heading": {"text": "#ffd070", "case": "small-caps"}}
```

| Area | What it is |
|------|------------|
| `nav` | the top bar |
| `card` | entry, dashboard, search-result and link cards |
| `panel` | text panels (entry body, welcome, notes) |
| `button`, `button_primary` | the plain buttons; the filled ones (Save, New) |
| `input` | text fields and pick lists |
| `tab`, `chip` | settings and page tabs; tags |
| `heading` | `h1`–`h3` outside the hero |
| `table`, `quote`, `link` | in pages and entry text |
| `dialog` | pop-up boxes |
| `scrollbar`, `selection` | the scrollbar; marked text |

| Value | Range |
|-------|-------|
| `bg`, `text`, `border` | `#rgb` / `#rrggbb` |
| `radius` | 0 .. 24 px |
| `border_width` | 0 .. 4 px |
| `border_style` | `solid`, `double`, `dashed`, `dotted`, `none` |
| `shadow` | `flat`, `soft`, `hard`, `glow` |
| `alpha` | 0.7 .. 1 (see-through surface) |
| `case`, `weight`, `spacing` (heading only) | `none` `upper` `small-caps`; 300 .. 900; -0.05 .. 0.3 em |

`kinds` sets the colours of the eight entry kinds: `{"character": "#…", "location": …, "organization": …, "creature": …, "event": …, "item": …, "feat": …, "note": …}`.

A surface of your own gets readable letters for everything in it (text, links, headings, chips), and a see-through surface is made thicker until it reads; what was
changed is said after the import and on the theme page. Never changed: focus rings, disabled looks, danger colours, touch targets, layout sizes. Shapes and areas
do nothing in High contrast or forced colours. A few buttons have their border written into the page itself; they follow the colours, not the line style. `cut`
corners drop the shadow.

### `ornaments` and `brand` (v2)

```json
"ornaments": {"frame": "gilded", "divider": "vine", "heading": "star", "bullet": "moon"},
"brand": {"logo": "ouroboros", "text": "world", "tab_icon": true}
```

Every drawing is a built-in name, or `{"builtin": "…"}`, or `{"asset": "name"}` from `assets`.

| Key | What it does | Built-ins and values |
|-----|--------------|----------------------|
| `ornaments.frame` | a drawing cut in nine parts around boxes | `gilded` `iron` `thorn` `deco` `runic` `circuit` `tape` `scroll`; `slice` 10 .. 45 (% of the drawing, default 30), `width` 6 .. 32 px (default 16, at most 14 on a phone), `on`: any of `card` `panel` `dialog` `hero` (default all) |
| `ornaments.divider` | `<hr>` and under `h2` | a divider name (as `hero.divider`) |
| `ornaments.heading` | a small mark beside `h1` / `h2` | an emblem name; `place`: `before` (default), `after` (with a divider: `h1` only) |
| `ornaments.bullet` | list marks in entry text | an emblem name |
| `brand.logo` | 28 px drawing in the bar | an emblem name |
| `brand.text` | in place of "N&D WORLD" | 1 .. 24 characters, or `world` for the world's name |
| `brand.tab_icon` | the browser tab's icon | `true` (the logo), or a drawing |

Cards get a frame only where they are at least 220 px wide (grid and compact lists, not on a phone). A framed box has square corners and no `cut`. On a phone a logo
stands without its name (the link is still called "<world> home"). Ornaments do nothing in High contrast; the brand stays.

### `surfaces` (v2): a look per kind of page

`"surfaces": { "<name>": {...} }`. The name comes from the page's address, never from the file: `home` (the GM's and assistants' start page), `player_home` (the
players' start page, also when a GM looks at it), `entity` (an entry), `room` (the campaign room), `gm` (the other list and tool pages, as the GM or an assistant
sees them), `player` (the same pages for everyone else), `display` (the second screen and handouts, below). Maps, the cockpit, combat, boards, dice and the editors
are no surface and stay as the theme's colours leave them. A player's sheet and pages do **not** contain the `gm` surface, so a spoiler is not named there (a
picture whose address is known can still be opened by any signed-in person).

| Key | Value | What it does |
|---|---|---|
| `backgrounds` | as the theme's `backgrounds` | replaces the `hero` and/or `page` stack on these pages, also on pages that otherwise have no decoration |
| `ambience` | as the theme's `ambience`, or `false` | the pages' own ambience, or none |
| `areas` | as the theme's `areas` | laid over the theme's areas, value by value (not `scrollbar`) |
| `emblem` | `false` | no emblem on these pages |
| `motion` | `false` | the emblem and the ambience stand still (a moving kind of ambience is left out) |
| `kinds` | `entity` only | `{"creature": {"background": ..., "frame": ..., "emblem": ...}}`: by the entry's kind (1-32 of `a-z 0-9 _ -`, at most 16): a page background, a frame as `ornaments.frame`, a small drawing at the top (`{"builtin": "eye"}` or `{"asset": "name"}`) |

### `modes` (v2): a light and a dark side

`"modes": {"light": {...}, "dark": {...}}`. Each takes the colour keys of the flat part (`accent`, `bg`, `bg2`, `bg3`, `border`, `neon2`, `neon3`, `yellow`, `text`,
`text_dim`, `hero_glow_color`) and `backgrounds`. `light` is used by people who chose Light, `dark` by Dark and Dim. A side that is not given keeps the theme's own
colours and backgrounds, as does everything without `modes`. A side with its own `bg` does not inherit the other side's surfaces and letters. `"modes": "auto"`
derives the other side (light for a dark theme, dark for a light one) from the theme's colours and accent. High contrast wins over both. A surface's own
background wins over a side's.

### `surfaces.display`: the second screen and handouts

Only a theme with `surfaces.display` (which may be `{}`) touches them; without it those pages are what they were. The screen (`/display`, the turn order) takes the
theme's colours and fonts, with words corrected to **7:1**; on the idle screen, under the world's name, the emblem, a background and the ambience. Maps and pictures
are never covered. Handouts take the fonts, the title colour and `ornaments.frame`.

| Key | Value | What it does |
|---|---|---|
| `backgrounds` | as above | behind the idle screen (`page` or `hero`; else the theme's) |
| `ambience`, `emblem`, `motion` | as above | the idle screen's ambience, no emblem, nothing moving |
| `paper` | one background (a pattern name or `{"layers": [...]}`) | a texture behind a handout on screen, dimmed so that black letters read |
| `print_texture` | `true` | print the texture too; otherwise paper stays white |

**Paper:** a themed world prints black on white, without backgrounds, frames, drawings or ambience.

A theme whose style sheet would be larger than 128 KiB is refused at import with the size.

### `assets` (v2)

```json
"assets": {
  "worm": {"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 400 400'> ... </svg>"},
  "photo": {"type": "image", "data": "<base64 of a PNG, JPEG, WebP or GIF>"}
}
```

- Names: `a-z`, `0-9`, `_`, `-`, 1 .. 40 characters. At most 24 per theme; assets no layer uses are not kept.
- **SVG** drawings are rebuilt from an allow-list: no scripts, `<image>`, `<foreignObject>`, event attributes, links, DOCTYPE, `var()` or outside addresses; the
  only `url()` allowed is `url(#id)` inside the drawing. Up to 256 KiB and 2,000 elements (counted after `<use>` is expanded). What models usually draw is rewritten:
  - `<style>` with simple rules (`.a`, `#a`, `tag`, lists of those; no at-rules, combinators, pseudo-classes or escapes) becomes attributes;
  - `<use href="#id">` and `<symbol>` are expanded in place (at most 4 deep, no loops);
  - SVG animation elements and CSS `animation` / `@keyframes` are **removed with a note**: move a whole layer with the layer's `animate`;
  - `<filter>` with `feGaussianBlur`, `feOffset`, `feFlood`, `feMerge`, `feComposite`, `feBlend`, `feColorMatrix`, `feDropShadow`, `feTurbulence`,
    `feDisplacementMap`: at most 4 filters of 8 steps, blur at most 40, turbulence detail at most 4 (larger values are lowered with a note); `filter` may only
    name a filter of the drawing. A blur is cut at the filter's own region (`x`, `y`, `width`, `height`), so give a large blur a large region.
  Map props keep the stricter list. A drawing is only ever shown as a picture (`<img>` or a mask), never inline in the page.
- **Pictures** are read by content (not by file name), shrunk to 2560 px on a side and stored as WebP (a GIF keeps its first frame). Up to 8 MiB each.
- Files live in `uploads/themes/<world id>/<hash>.<ext>`; the theme row keeps only references (at most 32 KiB). A world may hold 64 MiB of theme files.
  Anyone signed in can load a theme file (it is the home page's picture): **do not put secrets in a theme**.
- **Fonts**: see *Fonts* above.

### `moods` (v2): the same world, another night

Up to 6 named looks that the person running the session switches on and off. A mood holds only what differs from the theme:

```json
"moods": {"blood_moon": {"label": "Blood Moon", "accent": "#c43a2e", "bg": "#0d0505", "ambience": "embers"}}
```

| Key | What it takes |
|---|---|
| the name (`blood_moon`) | lower-case letters, digits, `_` and `-`, at most 32; `normal` is taken |
| `label` | what the picker shows, at most 40 characters |
| the flat colour keys and `accent` | as at the top of the theme |
| `hero.emblem`, `hero.title` | as under `hero`; they replace the theme's |
| `backgrounds` | as `backgrounds`; a slot the mood names replaces that slot |
| `ambience` | as `ambience`; `false` for a calm mood |

A mood has no fonts, areas, `palette`, surfaces or light/dark pair of its own. While it is on, its colours, backgrounds and ambience win over the light and dark
sides and over a surface's own; a surface with `ambience: false` stays calm. High contrast and printing are never touched.

**Switching:** the site GM picks a mood in the campaign room or the cockpit; the GM, the world's owner and its assistants also have "Mood: …" in the command palette
(Ctrl+K). "Normal" is the theme as it is. Every open page of the world changes within a couple of seconds, without reloading, so typed text and scrolling stay; a
second screen follows when the theme has `surfaces.display`. A page changes at most once in 5 seconds, with a fade of at most 1.5 s (none under reduced motion).

**Spoilers:** a player's page, style sheet and files name only the mood that is on. The list is sent only to those who may switch. A mood that a new import no longer
has is turned off. Every mood is checked for contrast on import, and the notes say which mood does not read.

## The theme page, drafts and the preview

World settings → **Open the theme page** (`GET /worlds/{id}/theme`, for the site GM or the world's owner). A preset, a file or a pasted answer chosen there becomes a
**draft**: one per world and person, which players and other managers do not see. The page shows its notes and readability report, and a preview of the real pages
(Home, Player home, one entry, Session room), at desktop or phone width, in Dark, Light or Contrast. Inside the preview links stay on the preview and forms are
switched off; a page with `?theme_preview=1` shows a draft only to the manager who made it, is not cached and is not kept by the offline worker. **Apply** makes the
draft live for everyone ("Applies to N people"); if the live theme changed after the draft was made, you are asked first. **Discard** forgets the draft.

### The editor

Beside the preview, for those who do not want to write JSON: **Start** (a preset, one seed colour, a picture of the world, the name), **Hero** (emblem layers in
order with place, size, colour and motion; title style; subtitle; divider), **Background**, **Atmosphere**, **Shape and frames** (matched sets, frames, ornaments,
logo, one part of the app at a time, the colours of entry kinds), **Fonts** (with a Latin and Cyrillic sample; your own font file needs the rights box), **Moods**
and **JSON**, which is the same theme as text. Settings without a control (`surfaces`, `modes`, anything newer) stay as written. A change is saved to your draft
600 ms after the last one; Undo and Redo (also Ctrl+Z / Ctrl+Y) work within the open page. Nothing reaches players before Apply. A picture is uploaded or taken
from the world, and copied into the theme. On a phone the preview stays above the controls ("Keep the preview in view" switches that off).

## Import, export, revert

- **Import** (`POST /worlds/{id}/theme/import`): the file or pasted text replaces the whole theme and applies at once (this route is for scripts; the theme page uses `/theme/draft/import`). Anything dropped or changed is listed ("`hero.emblem.size` was 5000,
  used 640"). A file that is not JSON, not an object, over 4 MiB, or with nothing usable (also after its drawings and pictures were checked; a `name` alone is nothing) is refused with the reason and changes nothing. A phone photo is turned the way its EXIF says.
- **Export** (`GET /worlds/{id}/theme/export.json`): the file again, pictures inline. Exporting a world and importing it into another gives the same look and the same picture bytes. Over 4 MiB, use the bundle.
- **Bundle** (`GET /worlds/{id}/theme/export.ndtheme`): the same look as a zip, up to 24 MiB, with its files as files. Both import routes and the theme page's
  file field take `.json`, `.ndtheme` and `.zip`; which it is, is read from the content. Fonts in a bundle need the same "I may use the fonts" yes.
- **Copy the look from another world** (theme page, `POST /worlds/{id}/theme/draft/copy`, `from=<world id>`): lists the other worlds you manage that have a theme;
  theme, accent and files are copied as your draft here. The files are not converted again.
- **Revert**: every import, preset, clear and revert first saves the old look; the newest 10 are kept ("Revert to an earlier look"), and besides them the first look the
  world had without a theme. Clear puts back the accent the world had before its first theme when the history knows it. Preset, clear and revert also remove the
  "Last import" report.

### Theme bundles (`.ndtheme`)

```
theme.json          the theme, each asset as {"type": "svg"|"image"|"font", "file": "assets/<name>.<ext>"}
assets/<name>.<ext>
LICENSES.txt        the fonts in the bundle, and the server's fonts the theme names
```

A bundle is untrusted input. It is refused whole when it holds more than 40 files, more than 48 MiB unpacked, a path that leaves it or starts with `/`, a link, a
password, a name twice, a zip bomb, or no `theme.json` (at most 4 MiB). Nothing inside is opened as another archive. A file that `theme.json` does not name is
skipped with a note; an asset that is too large or is not what it says it is, is left out with a note. You can zip such a folder by hand.

A world's archive export can carry `theme.ndtheme` (the Export card's box "The world's look", GM copy only). The archive import dialog then offers it as your
theme draft in the world you import into.

## Ready-made looks

The theme page shows nine finished themes with our own drawings: **Chronicles of the Worm** (an eyeless worm, with the mood "The Worm wakes"), **Neon & Dragons**, **Game of Gods** (a mood per realm), **Hunt in the Moonlight** (a moon that changes phase and colour, with moods that hold one moon), **Illuminated Parchment**,
**Neon Rain**, **Gaslight**, **The Quiet Deep** and **Clear Table** (high contrast, nothing moves). **Preview** puts one into your draft, **Download** gives the file
(`GET /worlds/{id}/theme/gallery/<look>.json`), and the editor's **Start** has the same list. The files are `assets/themes/<look>.json`.

## Describe the theme

On the theme page, say what you want in a few words and press **Describe the theme**. The model set in **Settings** (the same one the document import uses) only
*chooses from lists*: name, light or dark, one colour, its feel, the shape, a font mood, a title style, an emblem and how it moves, a background, an ambience and a
frame. The server builds the theme, so a small local model can do it, and the result goes through the same checks as a file. It becomes **your draft**; nothing
reaches players before Apply. Afterwards: **Another one**, **Darker**, **Calmer**, **Stranger**, and **Draw my own emblem** (the model draws an SVG; a drawing that
is refused is asked for once more, then the emblem stays). **Stop** ends a running request and keeps nothing. Without a model set up the page says so.

## Ask a chat AI for a theme

For a chat AI outside this app, press **Copy the prompt for a chat AI** on the theme page (or copy the text below), paste it into the chat, and paste the answer
into the box on the theme page. In the World Workbench an answer in a block marked `nd-theme` has a **Preview as theme** button. Whatever the AI invented that
this server does not know is listed after the import, and a refused file leaves the old theme.

<!-- chat-prompt:start -->
````text
You write a theme file for a tabletop world in nd-world. Answer with ONE JSON object in a code block marked nd-theme, and nothing else.
Rules: use only the keys and words below; colours are #rrggbb; numbers inside the ranges; no CSS, no code, no web addresses. Leave out anything you do not need.

KEYS
v: 2. name: up to 120 characters.
palette: {"seed": colour, "base": dark, light, "feel": muted, vivid, warm, cold, mono} makes every colour. Or give colours yourself: accent, bg, bg2, bg3, border, neon2, neon3, yellow, text, text_dim, hero_glow_color.
font, font_heading, font_display: a CSS font list naming one of: Cormorant Garamond, Cinzel, Cinzel Decorative, EB Garamond, Special Elite, Bebas Neue, Crimson Text, Nosifer, Pirata One, IM Fell English, Exo 2, Orbitron, Philosopher, Quantico, Michroma, Roboto Condensed, Oswald, Black Ops One, Playfair Display, UnifrakturCook, UnifrakturMaguntia, Metamorphous, Alegreya, Almendra, Almendra SC, Cormorant, Rajdhani, Chakra Petch, Zen Dots, Audiowide, Titillium Web.
shape: one set (parchment, terminal, steel, velvet, paper, glass), or up to three words, one of each: corners sharp, soft, round, cut; lines none, thin, thick, double, dashed; depth flat, soft, hard, glow.
hero.title: plain, glow, gradient, outline, engraved, embossed, neon. hero.divider: line, diamond, swords, vine, circuit.
hero.emblem: place (above, around_title, behind, left, right), size 48-640, size_phone 48-360, glow {color, size 1-2, strength 0-1}, layers (1-4). A layer: builtin, tint (colour), opacity 0-1, scale 0.1-1.5, animate {name, seconds} (name: rotate, pulse, float, flicker, drift, sway, breathe, tick, orbit, fade).
builtin emblems: ouroboros, moon, circle, sigil, eye, star, gear, dragon, crown, skull, tree, sun, eclipse, compass, rune_ring, chain_ring, thorn_ring, orbit_ring.
backgrounds: {"hero": pattern, "page": pattern} with a pattern from: parchment, stone, leather, linen, stars, nebula, hex, grid, circuit, scanlines, runes, waves, damask, rust.
ambience: embers, snow, rain, ash, fog, stars, fireflies, spores, petals, dust, data, scanlines.
ornaments: frame (gilded, iron, thorn, deco, runic, circuit, tape, scroll), divider (a divider name), heading and bullet (emblem names).
brand: {"logo": emblem name, "text": "world" or up to 24 characters}.
moods: up to 6 looks switched on during play, each only what differs: {"name_of_mood": {"label": "...", "accent": colour, "bg": colour, "ambience": word}}.
modes: "auto" gives people who chose the other of Light and Dark a matching side.

EXAMPLE
```nd-theme
{
  "v": 2,
  "name": "Ash and Gold",
  "palette": {"seed": "#d9a441", "base": "dark", "feel": "warm"},
  "font_heading": "'Cormorant Garamond', Georgia, serif",
  "shape": "soft double soft",
  "hero": {
    "title": "engraved",
    "divider": "vine",
    "emblem": {
      "place": "around_title",
      "size": 380,
      "size_phone": 270,
      "layers": [{"builtin": "thorn_ring", "tint": "#d9a441", "animate": {"name": "rotate", "seconds": 120}}]
    }
  },
  "backgrounds": {"page": "stone"},
  "ambience": "embers",
  "ornaments": {"frame": "gilded", "divider": "diamond"},
  "moods": {"last_stand": {"label": "Last Stand", "accent": "#ff5a3c", "bg": "#170806", "ambience": "ash"}}
}
```

Now ask me about my world if you need to, then write the theme.
````
<!-- chat-prompt:end -->

## What is refused, always

JavaScript or any code; raw CSS and selectors; outside addresses in drawings or backgrounds; fonts or pictures that are not what they say they are; anything that hides or
moves the app's own controls; a theme that overrides High contrast, reduced motion, or the person's text size.
