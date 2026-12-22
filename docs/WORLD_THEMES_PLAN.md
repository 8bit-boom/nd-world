# Advanced world themes (plan)

Written 2026-12-22 by the planner. Sonnet executors carry it out pass by pass, in order, without asking questions. The owner asked:
**"make more advanced world themes be possible"**. The case behind it: a theme JSON "Chronicles of the Worm" that replaces the hero sun with a
glowing, slowly turning Worm (an ouroboros ring). Today that cannot be written as a theme.

**Goal:** a theme file alone (importable, shareable, no server access) can do this kind of thing, and no theme file can run code, call another site,
hide the app's controls or override a person's accessibility choices.

Read with: `CLAUDE.md` (Rust only, a Rust test for every route and behaviour, never touch live data), `docs/IMAGE_WORKFLOWS.md`,
`docs/ARCHIVE_IMPORT_EXPORT.md`, `docs/SITE_LAYOUTS_PLAN.md`, `docs/MODEL_PROFILES.md`.

Line numbers are from commit `0c804ced` on `claude/github-repos-review-nett3f`. If lines moved, find the code by the function name.

Short names: `WA` = `rust/nd-gateway/src/edits/world_admin.rs`; `EDITS` = `rust/nd-gateway/src/edits.rs`; `LAYOUT` = `rust/nd-gateway/src/layout.rs`;
`PROPS` = `rust/nd-gateway/src/props.rs`; `ALLOW` = `rust/nd-perm/src/allow.rs`; `CSS` = `static/style.css`; `T` = `rust/nd-gateway/tests/`;
`B` = `rust/nd-gateway/tests/browser/`; `TH/` = the new module `rust/nd-gateway/src/theme/`. A "theme manager" is whoever may post the theme routes
today: the site GM, or that world's owner (`ALLOW:402`). "Manager only" means: signed out 401 or the sign-in redirect, player 403, GM assistant 403, another world's
object 404.

---

## 1. Audit

"Seen" = run against the built gateway with Chromium. "Read" = read in the code.

### 1.1 What a theme controls today

A theme is one flat JSON object, cleaned by `sanitize_theme` (`WA:434`) and stored in `worlds.theme_json`. `accent` goes to the column `worlds.accent`.

| Key | Rule | Where it is applied |
|---|---|---|
| `accent` | `#rgb` / `#rrggbb` | `--neon`, always `!important`, with or without a theme (`base.html:47`) |
| `bg` `bg2` `bg3` `border` `neon2` `neon3` `yellow` `text` `text_dim` | hex, as above | the CSS variable of that name, `!important` (`base.html:48-56`) |
| `font` `font_heading` `font_display` | 1-120 of `[A-Za-z0-9 ,'-]` | `--font`, `--font-heading` (h1-h6), `--font-display` (hero title only) |
| `google_fonts_url` | a `https://fonts.googleapis.com/css2?` address | a `<link>` on **every page** (`base.html:44`): an outside network call |
| `hero_glow_color` | hex | the title's glow and the hero graphic |
| `hero_letter_spacing` | a number with em/rem/px, or `normal`, **no limits** | custom hero title only |
| `hero_graphic` | `moon`, `circle`, `none` | a 92 px CSS gradient ball above the title (`_hero.html:3`, `CSS:329-353`) |
| `name` | 120 characters | shown on the settings page |

**Not in the theme file**, although they are part of the look: `home_background_url` (upload or pasted address, `WA:100-136`), `home_title`, `home_subtitle`,
`hero_style` (home / everywhere / off), `font`, `font_size`.

| Area | Today |
|---|---|
| Import | `POST /worlds/{id}/theme/import`: replaces the whole theme and applies at once. |
| Export | **None.** No route or button. The world export writes only name, slug, description and accent (`export.rs:98`). |
| Presets | 16 (12 genre, 4 game) in `rust/nd-render/data/app_data.json`. `chronicles_of_the_worm` is one of them, with `hero_graphic: circle`. |
| Editor, preview, undo | None. Buttons that apply at once, a file field, "Clear theme". |
| Surfaces | One look for every page extending `base.html`: GM and player home, session room, cockpit, sheets. **Not themed:** `display`, `display_combat`, `schematic_tv`, `handout`, `board_export`, `characters/share`, sign-in pages. The HTML book gets the accent only. |
| Phone | Title scales by `clamp()`; the graphic is a fixed 92 px. No theme option differs on a phone. |
| Reduced motion | A global rule stops animation for `data-motion="reduced"` and the system setting, unless the person chose "full" (`CSS:2594-2597`). A new animation is covered by it (seen). |
| Performance | An inline block of about 1 KB. But `LAYOUT` runs `SELECT * FROM worlds` for **every world the person may use on every page and every `/uploads` request**: whatever is put in `theme_json` is read each time. |
| Tests | No Rust test for the three theme routes or `sanitize_theme` (only `T/hero_everywhere.rs`). |

### 1.2 Why the Worm could not be made

`hero_graphic` takes three words; the shape, its 92 px and the lack of motion are fixed in CSS; no key takes a picture or a drawing; `home_background_url` is not
a theme key, sits under a fixed 55 % dark layer (`_hero.html:1`), is always centred and cover-cropped, and cannot move independently of the title.

### 1.3 Weaknesses to fix on the way

| # | Problem | Evidence |
|---|---|---|
| W1 | **A theme defeats the personal High contrast setting.** `contrast` sets `--bg:#000` without `!important`; the theme's `!important` wins. | seen: theme `bg:#102030`, person on contrast: the page stays `rgb(16,32,48)` |
| W2 | **A partly filled theme can be unreadable for one person only.** Theme with only `bg:#102030`, person on Light: text `rgb(28,30,41)` on `rgb(16,32,48)`. | seen |
| W3 | Import errors say nothing: broken JSON, all keys refused, or `"name": 5` give the generic 400 page. A partly refused theme applies and **does not say what was dropped**. | seen; `WA:481-503` |
| W4 | A pasted background address can break out of `url('…')` and add CSS values: `/a.png'), url('/injected.png` loads two pictures. Outside addresses are also accepted, so another site sees every visitor. | seen; `_hero.html:1`, `WA:130` |
| W5 | **The SVG allow-list has a hole.** `check_value` (`PROPS`) only sees a *closed* `url(…)`. `fill="url(http://x/y"` and `mask="image-set('http://x' 1x)"` pass. Browsers accept both. | regex checked; in Chromium the same drawing calls out when inline in the page, and **does not when shown through `<img>`** (seen) |
| W6 | Five presets have an accent (used for links) under the 4.5:1 needed for text on their background: victorian 1.9, gothic 2.1, dark_fantasy 2.7, horror 2.9, post_apocalypse 4.1. | computed (WCAG formula) |
| W7 | `CSS` holds four unrendered Jinja loops (`CSS:394, 437, 716, 1227`) and is served as is, so the entity-kind colours do not apply: a location's count has the plain text colour. | seen |
| W8 | "Hero on every page" also shows inside every `?embed=1` window (384 px high on the search page): every cockpit panel gets a banner. | seen |
| W9 | Every theme with fonts needs Google. Offline tables fall back, and Google sees each visitor. Many display fonts (Cinzel among them) have **no Cyrillic**, while the owner writes Russian and English. | read |
| W10 | About 120 fixed hex colours in `CSS` and 650 in templates do not follow a theme. Not fixed here except where an area token needs it. | counted |

---

## 2. Design

### 2.1 Decisions

1. **Theme v2 is a superset of the flat file.** All v1 keys stay at the top level with the same meaning; new things live in new keys (`"v": 2`, `hero`, `backgrounds`,
   `areas`, `modes`, `surfaces`, `assets`). So an old file works unchanged on the new server, and a v2 file imports on an old server as a plain palette. That is why
   `hero_graphic` **stays a string**: an old server refuses the whole file when a v1 key holds an object (`theme_text`).
2. **Data, never code.** The file holds named choices, numbers in ranges, colours and asset names. Rust writes all the CSS. Nothing from the file is copied into CSS or
   HTML except a value rebuilt from its parsed form.
3. **Drawings are shown only as pictures** (`<img>`, CSS `background-image` or `mask-image`), **never inline in the page**. In a picture, script does not run and
   outside addresses are not fetched even if the sanitiser misses something (W5). Cost: the drawing cannot read page colours, so tinting is done with a mask.
4. **Asset bytes never sit in `theme_json`.** Import moves them to files; the row keeps references and stays small (see Performance above).
5. **Glow is its own layer.** Only `transform` and `opacity` are animated. No `filter: drop-shadow` on a turning picture: it would be repainted every frame.
6. **The person beats the theme:** High contrast, reduced motion, density and scale always win. Density is a personal setting and is **not** a theme key.
7. **No raw CSS and no custom selectors.** Instead of a style sheet to sanitise, an optional list of *declarations per named area* (TH-15). Rejected: a scoped CSS
   sanitiser, because selectors and stacking let a shared theme hide or imitate app controls, and there is no page CSP behind it.
8. **No scroll parallax, no video backgrounds, no JavaScript hooks, no Lottie.**

### 2.2 The file

This is the shape of the owner's theme. It is the main fixture, `T/fixtures/theme_worm.json`.

```json
{
  "v": 2,
  "name": "Chronicles of the Worm",
  "accent": "#e8b84a", "bg": "#0b0906", "bg2": "#14100a", "bg3": "#1d1710", "border": "#3a2c18",
  "neon2": "#ff7a4d", "neon3": "#b98cff", "yellow": "#f0d060", "text": "#efe6d2", "text_dim": "#b5a88c",
  "font_heading": "'Philosopher', Georgia, serif", "hero_glow_color": "#e8b84a", "hero_graphic": "circle",
  "hero": {
    "min_height": 460,
    "emblem": {
      "place": "around_title", "size": 420, "size_phone": 300,
      "glow": {"color": "#e8b84a", "size": 1.3, "strength": 0.5, "animate": {"name": "pulse", "seconds": 9}},
      "layers": [
        {"asset": "worm", "animate": {"name": "rotate", "seconds": 120, "direction": "reverse"}, "opacity": 1}
      ]
    }
  },
  "assets": {
    "worm": {"type": "svg", "svg": "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 400 400'> … </svg>"}
  }
}
```

The planner rendered this arrangement in Chromium (ring turning in an `<img>`, glow layer behind, title inside) and it gives the wanted picture. The drawing
is this one; it uses only elements the allow-list already has. TH-04 ships it as `static/theme/emblems/ouroboros.svg`:

```svg
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 400"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#f6e27a"/><stop offset="0.5" stop-color="#c98a1e"/><stop offset="1" stop-color="#5a3208"/></linearGradient></defs><g fill="none"><path d="M225 42A160 160 0 1 1 172 43" stroke="url(#g)" stroke-width="40" stroke-linecap="round"/><path d="M225 42A160 160 0 1 1 172 43" stroke="#2a1604" stroke-width="30" stroke-dasharray="3 11" stroke-opacity="0.55"/><path d="M225 34A168 168 0 1 1 172 35" stroke="#fff3b0" stroke-width="3" stroke-opacity="0.5"/></g><path d="M160 20L222 4L262 34L226 72L164 66L196 44Z" fill="url(#g)" stroke="#2a1604" stroke-width="3"/><circle cx="226" cy="27" r="6" fill="#ff3b1f"/></svg>
```

**Keys** (numbers outside a range are clamped with a warning; unknown words are dropped with a warning):

| Key | Values |
|---|---|
| `hero.min_height` | 0-720 px; on a phone at most 60 % of the screen height |
| `hero.emblem.place` | `above` (default), `around_title`, `behind`, `left`, `right`; on a phone `left`/`right` become `above` |
| `hero.emblem.size`, `size_phone` | 48-640 px, 48-360 px; always also at most 82 % of the hero's width |
| `hero.emblem.layers[]` | 1-4: `asset` (a name in `assets`) or `builtin` (`ouroboros`, `moon`, `circle`, …), `opacity` 0-1, `scale` 0.1-1.5, `blend` (`normal`, `screen`, `multiply`, `overlay`, `soft-light`), `tint` (hex: the shape is used as a mask), `animate` |
| `hero.emblem.glow` | `color`, `size` 1-2 (times the emblem), `strength` 0-1, `animate` |
| `animate` | `name` `rotate`, `pulse`, `float`, `flicker`, `drift`; `seconds`; `direction` `normal`/`reverse` |
| `backgrounds.hero`, `backgrounds.page` | `layers[]` 1-4, `overlay` {`color`, `strength` 0-0.95} |
| background layer | `asset`, or `gradient` {`kind` `linear`/`radial`, `angle` 0-360, `stops` 2-6 of {`color`, `alpha`, `at` 0-100}}; `fit` `cover`/`contain`/`tile`/`size` with `size` 16-2000 px; `x`, `y` 0-100 %; `opacity`; `blend`; `fixed` true/false |
| `areas.<area>` | see TH-07 |
| `modes.light` | the palette keys again, used when the person chose Light |
| `surfaces.<surface>` | see TH-10 |
| `assets.<name>` | name `[a-z0-9_-]{1,40}`; `type` `svg` with `svg` text, or `image`/`font` with `data` (base64) or, in a bundle, `file` |

### 2.3 Storage and serving

- `worlds.theme_json`: the cleaned v1 + v2 object with `assets` as `{name: {id, type, url}}`, at most `THEME_ROW_MAX_BYTES`.
- Table `world_theme_assets`: `id, world_id, sha256, name, kind, ext, bytes, width, height, font_family, has_cyrillic, created_at`, unique `(world_id, sha256)`.
- Files: `uploads/themes/<world_id>/<first 32 hex of sha256>.<ext>`, served by the existing `/uploads` route. The file name never contains the original name.
- Table `world_theme_history`: `id, world_id, created_at, user_id, label, theme_json, accent`, newest `THEME_HISTORY_KEEP`.
- Table `world_theme_drafts`: one per (world, user): `theme_json, accent, updated_at`.
- **Tokens stay in the inline block** of `base.html` (no flash, works for v1 and offline). Everything else is compiled by Rust into one style sheet,
  `GET /worlds/{id}/theme.css?v=<hash>`, linked only when the theme has v2 content. The hash covers the theme, the surface role and `THEME_COMPILER_VERSION`.

### 2.4 Named defaults (`TH/limits.rs`; the only place these numbers are written)

| Constant | Value | Constant | Value |
|---|---|---|---|
| `THEME_JSON_MAX_BYTES` (upload) | 4 MiB | `THEME_ROW_MAX_BYTES` | 32 KiB |
| `THEME_BUNDLE_MAX_BYTES` | 24 MiB | `THEME_BUNDLE_MAX_FILES` | 40 |
| `THEME_SVG_MAX_BYTES` / `_MAX_NODES` | 256 KiB / 2,000 | `THEME_IMAGE_MAX_BYTES` / `_MAX_SIDE` | 8 MiB / 2560 px |
| `THEME_FONT_MAX_BYTES` / unpacked | 1 MiB / 8 MiB | `THEME_FONTS_MAX` | 4 |
| `THEME_ASSETS_MAX` | 24 per theme | `THEME_WORLD_ASSETS_MAX_BYTES` | 64 MiB per world |
| `THEME_EMBLEM_LAYERS_MAX` | 4 | `THEME_BG_LAYERS_MAX` | 4 |
| `ANIM_ROTATE_SECONDS` | 60 (8-600) | `ANIM_PULSE_SECONDS` | 6 (2-60) |
| `ANIM_FLICKER_SECONDS` | 7 (4-60) | `ANIM_FLOAT_SECONDS`, `ANIM_DRIFT_SECONDS` | 8, 40 (3-600) |
| `THEME_HISTORY_KEEP` | 10 | `THEME_CSS_MAX_BYTES` | 64 KiB |
| `CONTRAST_TEXT_MIN` / `CONTRAST_LARGE_MIN` | 4.5 / 3.0 | `THEME_CACHE_ENTRIES` | 32 |

### 2.5 Rules for executors

1. One item = one commit with its tests. Update this file's status line and `docs/FORK_STATUS.md` with each pass.
2. Every new route gets a Rust test with GM, world owner, assistant, player, signed out and another world.
3. Pure page helpers go in a `static/js/*.js` file with a Node test. New page text goes through the existing i18n files (`docs/I18N.md`).
4. Browser tests use `B/harness.js`. Check 360×740 and 1280×800 in dark, light and contrast.
5. No new network access at run time, no Python, no external program. Any new crate is pure Rust and named in the commit.
6. Work on a branch; never push to `main`.

---

## 3. Items

### Pass 1: a safe base, and the Worm works

**TH-01 Close the holes first** · S · needs nothing
- *Problem:* W1, W2, W4, W5, W7, W8.
- *Change:* (a) In `PROPS` `check_value`: refuse any `url(` that is not exactly `url(#id)` with id `[A-Za-z0-9_.-]+`, and refuse `image-set(`, `image(`, `src(`,
  `cross-fade(`, `element(`, `var(`, `env(` and `/*` in every attribute and style value. (b) Write the inline theme variables under `:root:not([data-theme="contrast"])`, the
  accent included. (c) When a theme sets any of `bg`, `bg2`, `bg3`, `text`, `text_dim`, `border`, the missing ones are filled from the Dark defaults at render. (d) Build
  the background with a Rust helper `css_url` that accepts only same-site paths of `[A-Za-z0-9/._~%-]` without `..` (and `http(s)` addresses, encoded, if OD-3 keeps them)
  and percent-encodes the rest. (e) Replace the four Jinja loops in `CSS` with plain rules. (f) Skip the "everywhere" hero when `embed=1`.
- *Files:* `PROPS`, `assets/templates/base.html`, `_hero.html`, `LAYOUT`, `WA`, `CSS`.
- *Tests:* unit: each vector of W5 refused, `url(#g)` accepted, existing prop tests pass. Rust: `T/theme.rs` (new) for clear / preset / import of v1 files (all 16 presets give
  the stored JSON they give today). Browser: contrast gives `rgb(0,0,0)`; Light with a one-key theme has readable text; the injected address loads nothing; embed has no hero.
- *Accept:* a world with a complete v1 theme looks the same as before in Dark, Dim and Light, except for the kind colours that (e) restores.

**TH-02 Theme module, v2 schema and a report** · M · needs TH-01
- *Problem:* W3; there is no place for structured keys.
- *Change:* new `TH/mod.rs`, `limits.rs`, `schema.rs`. `parse(&Value) -> (Theme, Vec<Note>)`; `Note {path, level, text}` with texts such as
  "`hero.emblem.size` was 5000, used 640". Typed structs; the output is rebuilt from them. `sanitize_theme` becomes the v1 part. `hero_letter_spacing` is limited to
  -0.2..1 em (or the same in rem/px). No migration of stored rows: a row without `v` is v1 and is read as such; a `v` above 2 is read as far as known, with a note.
  Import answers a page message: applied / not applied, and the notes. JSON clients get `{ok, notes}`. A UTF-8 BOM is accepted.
- *Files:* `TH/*`, `WA`, `lib.rs`, `assets/templates/world_edit.html`.
- *Tests:* unit tables for every key: valid, at the limits, outside, wrong type. A loop over odd values (`</style>`, `*/`, `}`, `\`, `javascript:`, NUL, 1 MB strings) checks that
  no output contains them. Rust: broken JSON gives 400 with the line; a wrong `name` type no longer refuses the whole file.
- *Accept:* every dropped or changed key is named to the GM.

**TH-03 Theme assets** · M · needs TH-02
- *Problem:* a theme cannot carry a picture or a drawing.
- *Change:* tables `world_theme_assets` and `world_theme_history` in `startup.rs`; `TH/assets.rs`. SVG: `sanitize_svg_text` plus the theme caps. Raster: PNG, JPEG, WebP, GIF, AVIF by content, not
  by name, re-encoded through `imaging`, side at most `THEME_IMAGE_MAX_SIDE` (animated GIF: first frame, with a note). Import reads `assets`, writes the files, then the row, all or nothing (`Ctx::created` removes the
  files when it fails). `/uploads/themes/….svg` also gets `Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox`. Unused assets are deleted when neither the theme, its
  history nor a draft names them (run after apply; never at start-up). World delete removes the folder.
- *Files:* `TH/assets.rs`, `startup.rs`, `upload_files.rs`, `WA` (`world_delete`), `EDITS` (the import route takes bodies up to `THEME_JSON_MAX_BYTES`).
- *Tests:* unit: refused SVGs (`script`, `foreignObject`, `use`, `image`, `animate`, `style` element, `onload`, `href`, `<!DOCTYPE`, W5 vectors, too many nodes). Rust: caps, quota, dedupe by hash, failed import leaves no file and no row, sweep keeps
  history assets, player can load the asset but not list assets. Check that the Full Backup holds `uploads/themes` and a restore brings it back.
- *Accept:* no asset bytes in `theme_json`; the row is at most 32 KiB.

**TH-04 Hero emblem, animations, theme.css** · L · needs TH-03
- *Problem:* 1.2, the owner's request.
- *Change:* `TH/compile.rs` writes the style sheet; route `GET /worlds/{id}/theme.css` (added to the player and assistant lists in `ALLOW`; the handler answers 404 unless the viewer may use that world); `private, immutable` when `v` matches, else
  `no-cache`. An in-memory cache of `THEME_CACHE_ENTRIES`. `_hero.html` renders `.hero-emblem` with a glow element and up to four layer elements, `aria-hidden="true"`, empty `alt`. `tint` = a coloured box with `mask-image`. The keyframes `nd-th-rotate|pulse|float|flicker|drift` live in `CSS`;
  the theme sets name, seconds and direction. `flicker` changes opacity between 0.75 and 1 with at most two dips a second, so it never flashes. Reduced motion sets `animation: none` for emblem elements (a still emblem, not one stopped at the end of a cycle);
  a small script pauses them while the tab is hidden or the hero is off screen. Built-in emblems: `static/theme/emblems/` with `ouroboros` (above), `moon`, `circle`, `sigil`, `eye`, `star`, `gear`, `dragon`. `hero.emblem` replaces `hero_graphic`; without it, the
  old `moon`/`circle` divs stay as they are.
- *Files:* `TH/compile.rs`, `ALLOW`, `lib.rs`, `_hero.html`, `base.html`, `CSS`, `static/theme/emblems/*`, `static/js/nd-theme-motion.js`.
- *Tests:* Rust: compiled CSS for the Worm fixture (snapshot), route permissions, cache headers, new hash after a change. Node: the pause helper. Browser `B/theme_hero.test.js`: import the fixture; the ring's transform changes over time; still under reduced
  motion; title readable and inside the ring; no sideways scroll at 360 px; **no request leaves the test server**; no console error.
- *Accept:* **the owner's Worm is made by importing one JSON file.** Players see it on their home page.

**TH-05 Export, history, revert** · S · needs TH-03
- *Problem:* a theme cannot be shared or undone; "Clear theme" leaves the theme's accent.
- *Change:* `GET /worlds/{id}/theme/export.json` (manager only): the theme, the accent, assets inline. Over 4 MiB it points to the bundle (TH-09). Each apply, preset and clear first stores the old state;
  "Revert to …" list (`POST /worlds/{id}/theme/revert/{hid}`). Clear also puts back the accent from before the first theme when history knows it.
- *Files:* `TH/export.rs`, `TH/history.rs`, `EDITS`, `ALLOW` (`is_owner_safe`), `world_edit.html`.
- *Tests:* Rust: export then import gives the same theme and asset hashes; revert restores accent and assets; only 10 kept; permissions; a history id of another world 404.
- *Accept:* one wrong import is undone with one tap.

### Pass 2: richer looks

**TH-06 Layered backgrounds** · M · needs TH-04
- *Problem:* one picture, fixed 55 % dimming, always centred and cropped.
- *Change:* compile `backgrounds.hero` and `backgrounds.page`. Page backgrounds go in one `body::before` with `position: fixed` (not `background-attachment: fixed`, which stutters on phones), `z-index: -1`, no pointer events; `fixed: false` puts it at the page top and
  scrolls. Blended layers get their own element in the hero and are limited there. A theme background replaces `home_background_url`; without one, the uploaded picture works as today and its dimming can be set by `backgrounds.hero.overlay`. The home editor says which one is showing. Page backgrounds
  are left out on the cockpit, map and board pages and in `embed=1`.
- *Files:* `TH/compile.rs`, `_hero.html`, `home_edit.html`, `CSS`.
- *Tests:* Rust: compile table, clamps, gradient text. Browser: order of layers, tile and fixed on a phone, cards remain readable, no picture requested on map pages.
- *Accept:* a gradient, a tiled texture and a corner picture together, on desktop and phone.

**TH-07 Area tokens** · M · needs TH-04
- *Problem:* nav, cards and buttons can only change colour, all together.
- *Change:* `areas` for `nav`, `card`, `button`, `button_primary`, `input`, `heading`, `table`, `dialog`, `link`, `kinds`. Values: `bg`, `text`, `border` (hex); `radius` 0-24 px; `border_width` 0-4 px; `border_style` `solid`/`dashed`/`double`/`none`; `shadow` `none`/`soft`/`hard`/`glow`;
  `alpha` 0.5-1 for `bg` over a page background; for headings `transform`, `weight`, `spacing`. `kinds` sets the eight entity-kind colours. One constant list `AREA_SELECTORS` maps area to the app's selectors. Focus outlines, disabled looks, 44 px touch targets and `:focus-visible` are never touched.
  Where a listed selector has a fixed colour (for example `.btn-new:hover`, W10), change it to a variable.
- *Files:* `TH/areas.rs`, `CSS`.
- *Tests:* unit: a test reads `CSS` and fails when a selector in `AREA_SELECTORS` no longer exists there. Browser: computed style per area, focus ring visible, nothing changes in contrast mode.
- *Accept:* a parchment theme with double borders and square corners needs no custom CSS.

**TH-08 Local fonts** · M · needs TH-03, OD-2
- *Problem:* W9.
- *Change:* `static/theme/fonts/` with WOFF2 files and licences for the families used by the presets (31, all to be checked for an open licence that allows shipping), Latin plus Cyrillic where the family has it, and a `manifest.json` (family, weights, scripts, licence). `TH/fonts.rs` writes `@font-face` only for the
  families in use, `font-display: swap`. The Google `<link>` is no longer written: known families map to local files, others use the fallback with a note. Uploaded fonts: WOFF2, TTF, OTF by signature; the WOFF2 header is checked, unpacked with the `brotli` crate under a cap, and its `cmap` read; TTF/OTF parsed with `ttf-parser`. The CSS
  family name is ours (`nd-theme-<id>`), never the file's. A note says "This font has no Cyrillic letters". The GM confirms they may use an uploaded font.
- *Files:* `TH/fonts.rs`, `static/theme/fonts/*`, `base.html`, `world_edit.html`.
- *Tests:* unit: bad signatures, wrong lengths, a brotli bomb, Cyrillic check. Rust: no page contains `googleapis.com`; every preset family is in the manifest. Browser: the font loads from this server.
- *Accept:* all 16 presets keep their fonts with the network off.

**TH-09 Theme bundle** · M · needs TH-05
- *Problem:* pictures and fonts as base64 make large, awkward JSON files.
- *Change:* `.ndtheme` = a zip with `theme.json`, `assets/<name>.<ext>` and `LICENSES.txt`. The import field takes `.json`, `.ndtheme` and `.zip`, decided by content. Reading uses `archive_import::zip_read` and `safety` (`Limits` built from the theme constants, `clean_path`, `check_entry`, `Budget`, `copy_limited`):
  no nested archives, no unlisted files (noted and skipped). Export button through `archive_export::zipout`.
- *Files:* `TH/bundle.rs`, `EDITS` (`UPLOAD_ROUTES`), `ALLOW`, `world_edit.html`.
- *Tests:* Rust: round trip; `../`, absolute paths, bomb ratio, password, 41 files, two `theme.json`, a script renamed `.png`; no temporary files left.
- *Accept:* export on one server, import on another, same look.

### Pass 3: comfortable and safe to use

**TH-10 Surfaces and the light pair** · M · needs TH-06, TH-07
- *Problem:* one look for all pages; a dark theme stays dark for people on Light.
- *Change:* `surfaces` for `home`, `player_home`, `room` (session room), `gm` (other GM pages), `player` (other player pages), `display` (second screen, handouts), each with `backgrounds`, `areas`, `emblem: false` and `motion: false`. Rust sets `data-surface` on `<body>` from the route. **The style sheet a player gets
  leaves out `gm` surfaces and their asset addresses**, so a spoiler picture is not named there. `modes.light` applies under `:root[data-theme="light"]`; without it a theme keeps its dark palette as today. Dim uses the main palette. Opt-in links for `display.html`, `display_combat.html`, `handout.html`.
  Print: black on white, no backgrounds, emblem or animation (`@media print`). The HTML book keeps the accent only.
- *Files:* `TH/compile.rs`, `LAYOUT`, `base.html`, the three display templates, `CSS`.
- *Tests:* Rust: the player's CSS holds no GM-surface hash; each route maps to its surface. Browser: light pair, print emulation, room without motion.
- *Accept:* a lively home page and a calm session room in one theme.

**TH-11 Contrast checker** · S · needs TH-02
- *Problem:* W6.
- *Change:* `TH/contrast.rs`, WCAG 2 ratio, for text and dim text on `bg`/`bg2`/`bg3`, link accent on the same, black on accent and on `neon2` (primary and New buttons), area pairs, both modes, and text over the hero background using the overlay colour as worst case. Results are notes: "Links on the background: 1.9:1, needs 4.5:1. Try `#c98f8f`"
  (the nearest lighter or darker shade that passes). It **warns, never blocks**. `--neon-text` is set to such a shade when the accent fails, so links are readable while the accent stays; text links use `--neon-text`.
- *Files:* `TH/contrast.rs`, `base.html`, `CSS`, `world_edit.html`.
- *Tests:* unit: known pairs (black/white 21.0; the W6 values), the suggestion passes. A test runs all shipped themes: no failure for text, links or buttons after correction.
- *Accept:* the five weak presets have readable links without a new accent.

**TH-12 Preview before applying, and a small editor** · L · needs TH-05, TH-10, TH-11
- *Problem:* everything applies at once to everyone.
- *Change:* page `GET /worlds/{id}/theme` (linked from world settings; the old buttons go there). Import, preset and edit write a **draft**; an iframe shows the real page with `?theme_preview=1`. `LAYOUT` uses the draft only when the viewer is a manager of that world and the draft is theirs; for anyone else the parameter does nothing.
  Preview answers are `no-store`. Tabs Home, Player home, Room, Entity; Desktop/Phone width; Dark/Light/Contrast; notes and contrast beside it. Buttons Apply, Discard, Revert. Editor fields: palette, fonts, emblem (built-in or upload, size, place, glow, animation), background, areas, and the JSON as text. Changes are sent
  after a short pause. A theme does not change for others until Apply. The "applies to N players" text is shown. Apply checks that the live theme is the one the draft started from; if not, it asks.
- *Files:* `TH/routes.rs`, `TH/draft.rs`, `LAYOUT`, `ALLOW`, `assets/templates/theme_edit.html`, `static/js/theme-editor.js`, `static/js/theme-editor-core.js`.
- *Tests:* Rust: the draft is invisible to players, assistants and other managers; apply, discard, conflict 409; another world 404. Node: the core. Browser: import, preview, apply, revert; the page at 360 px.
- *Accept:* the GM sees the phone and player look before any player does.

**TH-13 Example gallery** · M · needs TH-07, TH-08, TH-12
- *Problem:* the 16 presets are palettes only; people learn from examples.
- *Change:* `assets/themes/*.json`: **Chronicles of the Worm** (turning ring, title inside, warm glow), **Illuminated Parchment** (light paper with a dark pair, double borders, Cyrillic-ready serif), **Neon Rain** (gradients, slow flicker, sharp cards), **Clear Table** (high contrast, no motion, large headings). Shown as cards with
  "Preview" and "Download JSON". The old presets stay, one new key only when needed. The palette-only `chronicles_of_the_worm` preset is kept under "By game" for worlds that use it. All drawings are made for the project (`LICENSE-CONTENT.md`).
- *Files:* `assets/themes/`, `TH/gallery.rs`, `theme_edit.html`, `Dockerfile` only if `assets/themes` is not copied already.
- *Tests:* Rust: every gallery file parses with **no notes** and passes contrast. Browser: a screenshot check of the Worm on desktop and phone (element positions, not pixels).
- *Accept:* four clearly different looks, usable as starting points.

### Pass 4: helpers

**TH-14 "Describe the theme"** · M · needs TH-12
- *Problem:* writing JSON by hand is hard; the owner already asked a chat to do it.
- *Change:* a box in the theme page: describe the look, optionally "Keep my colours". `POST /worlds/{id}/theme/ai` runs in the background (`ndAiFetch`) on `ai_stats::answer::ask_build` with its own `Kit` (schema, plain JSON, `key: value` lines), a schema with only names, colours, numbers and **built-in** emblems, so a small local model can fill it. The answer goes through
  `schema::parse` and the contrast checker, failing colours are corrected, and the result becomes a **draft with preview; it is never applied by the AI**. Second button "Draw an emblem": the model writes one SVG, which goes through the sanitiser, with one more try that quotes the refusal. The prompt holds the description, world name and language, and **no GM-only text**. In the Workbench, a
  fenced `nd-theme` block gets a "Preview as theme" button that opens the draft; the block is plain data and is validated on the server.
- *Files:* `TH/ai.rs`, `ai.rs` routes, `theme_edit.html`, `static/js/workbench-chat.js`, `docs/WORKBENCH_TOOLS.md`.
- *Tests:* Rust with the mock Studio: good answer, fenced, cut off, `</style>` in a name, an SVG with a script, no AI set up, cancel; the live theme is unchanged in each case. Browser: describe, preview, discard.
- *Accept:* "a gold worm turning in the dark" gives a valid draft on the fake Studio; the real-model check is added to `docs/WORKBENCH_REAL_MODEL_CHECKLIST.md`.

**TH-15 Extra declarations per area (the escape hatch)** · M · needs TH-07, TH-12, OD-1
- *Problem:* some looks will always miss a token.
- *Change:* `extra: {"card": "border-image: …; letter-spacing: .02em", "card:hover": "…"}`. The key is an area name with an optional `:hover`; **the server writes the selector**. Values are read with the `cssparser` crate (pure Rust, new) and written back from tokens. Allowed properties: text (`font-style`, `font-variant`, `letter-spacing`, `text-transform`, `text-shadow`, `text-decoration`), borders, `border-radius`,
  `box-shadow`, `outline-offset`, `background-color`, `background-image` (gradients or `asset(name)`), `padding` 0-2 rem, `backdrop-filter: blur(0-12px)`. Refused: position, display, visibility, opacity, transform, z-index, size, margin, content, pointer-events, cursor, animation, `!important`, `var()`, `url()`, custom properties, at-rules, escapes, comments. 4 KiB in total. Nothing
  applies in contrast mode or print. Off by default (site setting, GM only); a file with `extra` on a site where it is off imports without it, with a note. An imported file never turns it on.
- *Files:* `TH/extra.rs`, `Cargo.toml`, `settings.rs`, `theme_edit.html`.
- *Tests:* unit: a table of refused inputs (escapes `\75rl(`, comments inside names, unclosed strings and brackets, `}` to leave the block, nested rules, `image-set`, huge numbers); parse-write-parse gives the same result. Browser: a refused file changes no computed style of the nav or the Settings button; no outside request.
- *Accept:* no accepted input can move, hide or cover an app control.

**TH-16 Docs and close** · S · with each pass, finished last
- *Change:* `docs/WORLD_THEMES.md`: every key with its range, the Worm as a worked example, "ask an AI chat for a theme" (a prompt that gives valid files), limits and what is refused. Update `docs/API_REFERENCE.md`, `docs/wiki/Settings-Account-and-Sharing.md`, `docs/FORK_STATUS.md`; correct the help text that points to the deleted `app/theme_presets.py`
  (`world_edit.html:181`, `API_REFERENCE.md:152`). Add `docs/world-theme-worm.json`.
- *Tests:* Rust: each JSON example in the document parses without notes; the key table lists every key in the schema.
- *Accept:* the document alone is enough for a person, or a chat AI without the code, to write a valid theme.

**Order**

| Pass | Items | Result for the owner |
|---|---|---|
| 1 | TH-01 → 02 → 03 → 04 → 05 | The Worm from one JSON file; share and undo |
| 2 | TH-06, 07, 08, 09 | Backgrounds, cards and buttons, offline fonts, bundles |
| 3 | TH-10 → 11 → 12 → 13 | Per-page looks, readable colours, preview and editor, four examples |
| 4 | TH-14, 15, 16 | AI helper, optional extra CSS, full guide |

Each pass is useful alone. If work stops after pass 1, do TH-16 for what exists.

---

## 4. Owner decisions

Executors use the recommended default unless the owner says otherwise.

| # | Question | Default |
|---|---|---|
| OD-1 | Extra CSS declarations (TH-15): ship? | Yes, last, **off** until the site GM turns it on. Raw style sheets: no. |
| OD-2 | Fonts: ship the preset families with the app (adds a few MB; measure and report) and stop calling Google? | Yes. A Google address in an old file is accepted and ignored, with a note. |
| OD-3 | Background pictures on other sites (`home_background_url` with `http…`)? | Keep the ones already saved; for new ones ask for an upload. Themes: never. |
| OD-4 | People on Light in a world with a dark theme and no light pair | They see the theme's dark palette, as today. |
| OD-5 | Personal High contrast beats every theme | Yes, always. |
| OD-6 | Bad contrast: warn or block? | Warn, and correct link colour only. |
| OD-7 | May a world owner who is not the site GM use pictures and fonts in a theme? | Yes, within the quota. Extra CSS: site GM only. |
| OD-8 | Emblem on every page when the hero is "everywhere"? | Yes, but still (no motion) outside the home pages. |
| OD-9 | Second screen and handouts follow the theme? | Only when the theme has a `display` surface. |
| OD-10 | Should a new theme replace the uploaded home background? | It covers it; the upload stays and returns when the theme is cleared. |

## 5. Risks

| Risk | Answer |
|---|---|
| Script or outside calls through an SVG | Allow-list, and shown only as a picture (2.1.3); CSP on the file; browser test that fails on any outside request. |
| CSS injection through a value | Output is rebuilt from typed values (2.1.2); odd-value tests on every key. |
| A shared theme hides or imitates controls | No free selectors, no positioning; the emblem and backgrounds take no pointer events. |
| Slow pages | Row cap 32 KiB; assets are files; style sheet cached; only transform and opacity move; paused off screen. Measure the home page before and after pass 1. |
| Spoilers in a theme | The player's style sheet has no GM surfaces; file names are hashes. An asset address that leaks can still be opened by any signed-in person, like every upload: do not put secrets in a theme. |
| `CSS` selectors change later and areas silently stop working | The `AREA_SELECTORS` test. |
| Font licences | Checked per family in TH-08; a family that may not be shipped gets a listed substitute. |
| Old theme breaks | v1 path kept, 16-preset tests, history with revert. |
| A small local model writes poor themes | Small schema with built-in choices, validator, preview, never applied by itself. Not verified on a real model until the owner tries it. |

## 6. Status

TH-01 DONE (583dee70). TH-02 DONE. TH-03 DONE. TH-04 DONE. TH-05 DONE. TH-16 started for pass 1 (docs/WORLD_THEMES.md, docs/world-theme-worm.json). TH-06..TH-16: not started.
