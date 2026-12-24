# Advanced world themes (plan, revision 2)

Written 2026-12-22; revised 2026-12-23 against `5ff3761d`. **Pass 1 (TH-01 to TH-05) is built. Passes 2 to 9 below are what is left.** A Sonnet agent carries out
one pass per run, in order, without asking questions. The owner asked: "make more advanced world themes be possible", then "make world themes more advanced".

**Goal:** one theme file, importable and shareable with no server access, gives a world its own look: hero, page background, frames, buttons, letters,
atmosphere, and scenes that the GM can switch during play. No theme file can run code, call another site, hide the app's controls, make text unreadable or
override a person's accessibility choices.

Read with: `CLAUDE.md`, `docs/WORLD_THEMES.md` (the file format as shipped), `docs/ARCHIVE_IMPORT_EXPORT.md`, `docs/I18N.md`.

Short names: `WA` = `rust/nd-gateway/src/edits/world_admin.rs`; `EDITS` = `rust/nd-gateway/src/edits.rs`; `LAYOUT` = `rust/nd-gateway/src/layout.rs`;
`PROPS` = `rust/nd-gateway/src/props.rs`; `ALLOW` = `rust/nd-perm/src/allow.rs`; `TH/` = `rust/nd-gateway/src/theme/`; `TPL/` = `assets/templates/`;
`CSS` = `static/style.css`; `T/` = `rust/nd-gateway/tests/`; `B/` = `T/browser/`. A **theme manager** is the site GM or that world's owner (`ALLOW:406-411`).
Line numbers are from `5ff3761d`; search for the name if they moved.

**Words for evidence:** *seen* = run in Chromium against the real gateway on a temporary database, 2026-12-23 (the release binary of 08:30 that day, which has all of pass 1);
*read* = read in the code; *computed* = WCAG formula. The 16 existing browser tests of pass 1 (`B/theme_*.test.js`) pass on that binary. The Rust tests were not re-run.

---

## 1. What pass 1 really shipped

| Item | State | Where |
|---|---|---|
| TH-01 High contrast wins over a theme | works, seen | `TPL/base.html:48` |
| TH-01 partial palette completed | **works for dark themes only** (B4) | `TH/mod.rs:18`, `:36-43` |
| TH-01 SVG `url()` hole, background break-out, kind CSS, embed hero | works | `PROPS:161-191`, `TH/mod.rs:93`, `TPL/base.html:94` |
| TH-01 / W6 readable links for a weak accent | **computed but links do not use it** (B3) | `TH/mod.rs:48-53`, `CSS:156` |
| TH-02 typed schema, notes for every dropped key | works | `TH/schema.rs:480-593` |
| TH-02 / TH-03 "a refused file changes nothing" | **not true when only the drawing is refused** (B1) | `WA:530-560` |
| TH-03 assets as files, quota, dedupe, sweep, CSP, backup, world delete | works, read | `TH/assets.rs`, `upload_files.rs:85`, `WA:656-660` |
| TH-04 emblem `above`, `around_title`, `behind` | works; **the glow is off centre** (B2) | `CSS:358-372` |
| TH-04 emblem `left`, `right` | **invisible above 640 px** (B2) | `CSS:373-377` |
| TH-04 animations, reduced motion, pause, print, `theme.css` route and cache | works, seen | `CSS:385-398`, `static/js/nd-theme-motion.js`, `TH/routes.rs` |
| TH-05 export, history of 10, revert | works, seen | `TH/history.rs`, `TH/routes.rs:65` |
| TH-05 Clear puts the old accent back | **only within the last 10 changes** (B7) | `TH/history.rs:53` |

### 1.1 Bugs in pass 1

| # | Bug | Evidence |
|---|---|---|
| B1 | **A file whose only drawing is refused erases the world's theme.** The "nothing usable" check runs before the assets are cleaned; afterwards the emblem is pruned and `{}` is stored with the answer "Applied; 3 thing(s)…". | seen: 815-byte theme became `{}`, status 200. `WA:530` checks `is_empty`, `WA:537` cleans, nothing checks again |
| B2 | **Emblem layout.** (a) `left` and `right` are 0 × 0 px at every width above 640 px: the grid column is `auto` and the emblem width is a percentage of it. (b) The glow, and any layer with `scale` above 1, is pushed right, because `inset:0; margin:auto` cannot centre a box wider than its parent. The owner's own Worm is affected. | seen at 660, 768, 900, 1280 px; Worm on 1280 px: ring centre x = 640, glow centre x = 703. `CSS:360`, `:373` |
| B3 | **Weak accents are still unreadable as links.** `a { color: var(--neon) }` never reads `--neon-text`; only two rules in `CSS` do. The guide and `FORK_STATUS` say links are fixed. | seen, link on page: gothic 2.05, victorian 1.95, dark_fantasy 2.66, horror 2.90, post_apocalypse 4.15 (need 4.5) |
| B4 | **A light theme that leaves out keys is unreadable.** `{"bg":"#f4e9d0"}` gets the Dark `text`, `bg2`, `bg3`. | seen: body text 1.28:1, for everyone |
| B5 | **An emblem can cover the page and cause sideways scroll.** Nothing contains it: `min_height` may be smaller than the emblem, `scale` 1.5 and glow 2 are not in the 82 % limit. It is drawn over controls (it takes no clicks). With "hero on every page" it covers the search box. | seen: `size` 640, `min_height` 120, `scale` 1.5, glow 2: scroll width 1,410 in a 900 px window, 1,600 in 1,280. Breaks rule "never hide the app's controls" |
| B6 | **A long world title runs over the ring.** The font size follows the emblem, not the text. | seen: 92 characters at 360 px: title 225 px high in a 276 px ring |
| B7 | After more than 10 theme changes, Clear leaves the theme's accent. | seen: 12 imports, then Clear: accent `#aa0021`, not `#00f0ff` |
| B8 | "Last import: …" stays on the settings page after Clear, preset or revert. | seen |
| B9 | On **Dim**, a world with only an accent gets a link colour computed for the Dark backgrounds. | computed: 3.48:1 on Dim `--bg3` |
| B10 | Photos keep no orientation: a sideways phone JPEG stays sideways. A large animated GIF loses the "first frame" note, because the second note replaces the first. | read: `TH/assets.rs:46-77` |
| B11 | Pictures are decoded and converted inside `BEGIN IMMEDIATE`, so other people's saves wait. `EDITS:498-502` records the same problem for uploads (a Save took 14.9 s). | read: `EDITS:801`, `WA:537`; not measured |
| B12 | The settings page points a GM to `docs/…` and `rust/nd-gateway/tests/fixtures/…`, which are not in the image. | read: `TPL/world_edit.html:182-183` |

### 1.2 Why themes still look like recoloured nd-world

| # | Limit | Evidence |
|---|---|---|
| G1 | **Drawings from a chat AI are mostly refused.** The allow-list is the one for map props, which are drawn inline. `<style>`, `filter` and `<use>` are refused, and AI-made SVG often uses them (glows are filters). | seen: refused with "element that is not allowed (style)" and "(filter)"; "often" is a judgement |
| G2 | **An AI's answer must be a perfect file.** A JSON fence or one sentence around it, `rgb(…)`, `gold`, or `"colors": {…}` is refused. | seen: 400 "line 1, column 1"; 400 "Nothing in that file…" |
| G3 | The title is always accent-coloured text with a glow. No gradient, outline, size, place or divider. | `CSS:296-321` |
| G4 | Outside the hero only colours and fonts change. No frames, corners, textures, page background, own logo or tab icon. The bar says "N&D WORLD" in every world (`TPL/base.html:100`). | read |
| G5 | **Light themes break on fixed colours**: a parchment theme shows the near-black "Get started" panel, a teal "Classic" chip, black on dark red "+ New" (2.4:1), `h2` 2.4:1. About 120 hex colours in `CSS` and 650 in templates; most used: `#c44`, `#000`, `#fff`, `#00f0ff`, `#4f4`, `#a33`, `#1a1a1a`. | seen, counted |
| G6 | All 16 presets still call Google: 1 style sheet and up to 6 font files on every page. | seen (gothic) |
| G7 | A theme never changes with the story. | – |
| G8 | Everything applies at once to every player; there is no preview. | read |
| G9 | `blend` does nothing against the background for `around_title` and `behind`: `.hero-emblem` is its own stacking context there. | read: `CSS:367-368` |
| G10 | Not themed: `display`, `display_combat`, `schematic_tv`, `handout`, `board_export`, `characters/share`, sign-in. The world export carries only the accent (`export.rs:98`). | read |

---

## 2. Rules

### 2.1 Decisions that stay

1. A v2 file is a superset of the flat v1 file; new things live in new keys. An old server reads it as a palette.
2. **Data, never code.** The file holds named choices, numbers in ranges, colours and asset names. Rust writes all CSS from typed values.
3. Drawings are shown only as pictures (`<img>`, `background-image`, `mask-image`, `border-image`), never inline in the page.
4. Asset bytes never sit in `theme_json` (`LAYOUT` reads that column on every page).
5. Only `transform` (with `translate`, `rotate`, `scale`) and `opacity` move. No filter, size or position animation.
6. The person beats the theme: High contrast, reduced motion, density and scale always win.
7. No raw CSS, no selectors, no JavaScript, no video, no scroll effects.

### 2.2 New rules in this revision

8. **Contain everything.** Every theme element has a box it cannot leave (`overflow: clip` on the hero, `pointer-events: none`, `aria-hidden`, below the app's
   layers, never above `.topbar`, dialogs or menus). Every pass runs the *container test* (2.3).
9. **Contrast is measured, then corrected.** The theme's own colours are not silently changed in the file; the page uses corrected *text* colours and stronger overlays, and says so in a note.
10. **A whole look in few words.** Each new area has a short form of one to three words (`"shape": "sharp"`, `"ambience": "embers"`) beside its detailed form. A person can
    remember it and a small local model can fill it.
11. **Shared pages stay calm.** Moving or decorated backgrounds never show on maps, cockpit, combat, boards, dice, the editors, print or `embed=1`.
12. The same file must give a good phone page with no phone keys. A phone key only refines it.

### 2.3 For executors

1. One item = one commit with its tests. Update section 6 here, `docs/WORLD_THEMES.md` (keys and ranges), `docs/API_REFERENCE.md` and `docs/FORK_STATUS.md` in the same pass.
2. A new route gets a Rust test with GM, world owner, assistant, player, signed out (401 or sign-in redirect), another world (404 or 403).
3. A new key gets: schema entry, note texts, `to_stored` / `to_file` round trip, an odd-value test (`</style>`, `}`, `\`, `javascript:`, NUL, 1 MB), a line in the guide's table, and removal from `LATER_KEYS` (`TH/schema.rs:468`).
4. Any change of compiled output bumps `THEME_COMPILER_VERSION`. Every number goes in `TH/limits.rs`.
5. **Container test**, `B/theme_contain.test.js`, made in TH-17 and extended by every pass: the *extreme theme* (every size at its maximum, every effect on) at 360, 768, 900 and 1280 px, in Dark, Light and
   Contrast, home page and `/search` with the hero on every page. Checks: no sideways scroll; the search box, the first nav link, the menu button and the Settings link are what `elementFromPoint` finds, **and no theme box overlaps them**; no request leaves the server; no console error; nothing moves under reduced motion.
6. Existing v1 themes and the owner's Worm look the same after each pass, except for what the item says it repairs.
7. Browser tests: see the header of `B/harness.js`. Look at the screenshots yourself (`ND_SHOTS_DIR`); a test that passes on an ugly page is not done.
8. No Python, no new network access at run time, no push to `main`. A new crate must be pure Rust and is named in the commit.

---

## 3. Passes

| Pass | Items | What the GM gets | Size |
|---|---|---|---|
| **2 Repair** | TH-17, TH-11, TH-18 | What exists works; text is readable in every theme; an AI's answer imports | M |
| **3 Hero and atmosphere** | TH-19, TH-06, TH-20 | A real title design, layered backgrounds with textures, embers / snow / fog | L |
| **4 The app's skin** | TH-07, TH-21 | Cards, buttons and dialogs in the world's style; frames, dividers, own logo and tab icon | L |
| **5 Safe to try** | TH-12, TH-10, TH-23 | Preview before players see it; per-page looks; a light pair; second screen and handouts | L |
| **6 Offline and shared** | TH-08, TH-09 | Own fonts, no Google; one-file bundles, copy between worlds | M |
| **7 A living world** | TH-22, TH-24 | Moods switched during play; a palette from one colour or picture | M |
| **8 Editor** | TH-25 | Build a theme by clicking, no JSON | L |
| **9 Helpers** | TH-13, TH-14, TH-16 | Gallery, "Describe the theme" for small local models, full guide | M |

Each pass is useful alone. Passes 2 and 3 are the ones the owner will notice most. Pass 6 needs only pass 2, so it can move earlier if Google calls matter more.

---

### Pass 2: repair

**TH-17 Fix what pass 1 left broken** · M · needs nothing
- *Problem:* B1, B2, B5, B6, B7, B8, B9, B10, B11, B12, G9.
- *Change:*
  - (a) **B1**: after `assets::store` and `prune`, check for an empty theme again (a `name` alone counts as empty). If it is: `assets::undo`, 400, live theme untouched, reasons listed. A file that still has a palette is applied with notes, as now.
  - (b) **B2**: centre by arithmetic, not by a transform, so `translate` stays free: `.hero-emblem-layer { inset:auto; margin:0; left:calc((1 - var(--s))*50%); top:… }`, the same with `--glow-size`. Tried: ring, glow and a 1.4-scale layer all centre on 640.0. `left`/`right`:
    `grid-template-columns: min(var(--emblem-size), 40%) 1fr` (mirrored for `right`), emblem `width:100%`. Tried at 660, 900 and 1280 px: 242, 334 and 420 px wide, title beside it.
  - (c) **B5**: `.hero--emblem { overflow: clip }`. The compiler computes the extent: the width limit of 82 % is divided by the largest layer scale (when above 1), and for `around_title` / `behind` the hero is never lower than the emblem's visible extent (`size × max(1, largest scale, glow size × 0.96)`); a smaller `min_height` is raised with a note. On a phone
    an emblem taller than 60 % of the screen height is shrunk to it, so hero and emblem stay together. For `above`, the emblem box reserves the extent.
  - (d) **B6**: `_hero.html` sets `hero--len-s|m|l|xl` from the title's length (up to 14, 28, 60, more characters; in Rust, tested). In a ring each class has its font size and hides the subtitle in `xl`; when the title still cannot fit (over 60 characters) the page uses `behind` in place of `around_title`.
  - (e) **B7**: `sweep`-safe column `world_theme_history.pinned`; the first look without a theme is pinned and not counted in the ten. **B8**: clear, preset and revert delete the report. **B9**: use the lightest background of Dark *and* Dim when the theme sets no palette.
  - (f) **B10**: read EXIF orientation (`image::ImageDecoder::orientation`, `apply_orientation`) before the resize; keep both notes.
  - (g) **B11**: prepare outside the write lock: parse, clean and convert first, then open the transaction to write rows and files. If `EDITS` makes this hard, use the `files_only` way of `EDITS:498` and re-check the quota inside a short transaction. Report the time the lock is held before and after with an 8 MP picture.
  - (h) **B12**: routes stay as they are; the settings page links to `/static/theme/samples/worm.json` and `gothic-moonlight.json` ("Download a sample") and drops the paths. The Rust test that compares the sample with the guide covers the copies.
  - (i) **G9**: say in the guide where `blend` works; TH-06 gives real blending in backgrounds.
- *Files:* `WA`, `TH/{compile,assets,history,limits,mod}.rs`, `startup.rs`, `EDITS`, `CSS`, `TPL/_hero.html`, `TPL/world_edit.html`, `static/theme/samples/`.
- *Tests:* Rust: one for each letter; for (a) assert `theme_json` is byte-identical after the refusal; for (e) 12 imports then clear. Browser: `B/theme_contain.test.js`; centre of ring = centre of glow within 1 px; `left` and `right` at least 200 px wide at 900 px; titles of 5, 22, 60 and 92 characters stay inside the ring or beside it.
- *Risk:* the Worm's page height changes by some px. (g) touches a shared path: keep it to the theme routes.
- *Accept:* every row of 1.1 except B3 and B4 has a test that fails on `5ff3761d` and passes now.

**TH-11 Readable in every theme** · M · needs TH-17
- *Problem:* B3, B4, G5.
- *Change:*
  - (a) `TH/contrast.rs` computes a full set for each mode: `--neon-text` (links on `bg`, `bg2`, `bg3`), `--neon2-text`, `--on-neon` and `--on-neon2` (black or white text on accent buttons, whichever is better), `--text`/`--text-dim` corrected only when below 4.5.
    `CSS`: `a`, `.logo`, `h2` accents, chips, tabs and every rule that uses `--neon`/`--neon2` **as text** use the `-text` variable; every `color:#000` on an accent background uses `--on-…`. Defaults keep today's look, so an unthemed world does not change.
  - (b) **B4**: a missing key is derived, not copied. If the theme's `bg` is lighter than luminance 0.4 the base is the app's Light palette; `bg2`, `bg3`, `border` are mixed from the theme's own `bg` and `text`.
  - (c) **Fixed colours**: map the common ones to variables, `CSS` first, then the templates people see most (home, list, entity page, settings, search, player home). New variables `--danger`, `--ok`, `--warn`, `--info`, `--panel` with today's values as defaults, and light values. Colours that mean something on their own (dice, map tools, charts, tags) stay. **Target: no text below 4.5:1 on those six
    pages in the parchment test theme**; do not try to convert all 770.
  - (d) A checker report: notes such as "Links on the background: 2.1:1, needs 4.5:1. The page shows them in `#8e6cac`." Shown on the settings page for the live theme, also after a preset. It warns and corrects, never blocks.
- *Files:* `TH/{contrast,mod}.rs`, `TPL/base.html`, `CSS`, `static/css/{workbench,md-viz,ai-chat}.css`, the six templates.
- *Tests:* unit: known pairs, the five presets, suggestion passes. Rust: for all 16 presets every computed pair passes. Browser `B/theme_contrast.test.js`: walk all visible text on the six pages with a dark, a light and a one-key light theme, in Dark, Light and Dim; list and fail on anything below 4.5 (3.0 for text of 24 px and more). Today the parchment theme fails on 15 of 102 texts on the home page.
- *Risk:* a wide change in `CSS`. An unthemed page must keep its computed colours: compare computed styles before and after on the six pages in all four personal themes.
- *Accept:* B3 and B4 closed; the parchment theme is fully readable.

**TH-18 Take what a chat AI really writes** · M · needs TH-17
- *Problem:* G1, G2. This is what stopped the owner's chat.
- *Change:*
  - (a) **A second SVG profile, for themes only.** Map props are drawn inline in the page and keep their strict list; add a `Profile` argument in `PROPS`, default strict. The theme profile, allowed because a theme drawing is only ever a picture:
    `<style>` with simple rules (`.a`, `#a`, `tag`, lists of them; no at-rule, no combinator) whose declarations are copied onto the elements and the `<style>` removed; `<use href="#id">` expanded in place (depth 4, still at most 2,000 elements); `<symbol>`; `<filter>` with `feGaussianBlur`, `feOffset`, `feFlood`, `feMerge`, `feMergeNode`, `feComposite`, `feBlend`,
    `feColorMatrix`, `feDropShadow`, `feTurbulence`, `feDisplacementMap`. Limits: 4 filters, 8 primitives each, blur 40, octaves 4. CSS and SMIL animation in a drawing is removed with the note "use `animate` on the layer". Not allowed as before: `script`, `foreignObject`, `image`, `feImage`, event attributes, outside references, DOCTYPE. Check that every `url(` still points inside the drawing **after** these steps.
  - (b) **Reading the file:** accept a JSON fence and text around one JSON object (reuse the reading in `ai_stats/answer.rs`, `parse_object`), trailing commas and `//` comments, each with a note. A file with two objects is refused.
  - (c) **Colours:** also `rgb()`, `rgba()` / `#rrggbbaa` (alpha dropped with a note where not allowed), `hsl()`, the CSS colour names; stored as `#rrggbb`.
  - (d) **Names:** a small table of aliases (`background`→`bg`, `textColor`→`text`, `colors.*`, `palette.*`, `fonts.heading`, `hero.emblem.svg`→ an asset plus a layer …) and, for the rest, "did you mean `text_dim`?" by edit distance.
  - (e) `"extends": "<preset>"`: starts from a shipped preset (later also a gallery theme); the stored theme is complete and holds no link.
  - (f) A paste box "Paste the AI's answer here" beside the file field. Same route, field `text`.
- *Files:* `PROPS`, `TH/{assets,schema,colors,aliases}.rs`, `WA`, `TPL/world_edit.html`, `docs/WORLD_THEMES.md`.
- *Tests:* unit: ten complete AI-style answers in `T/fixtures/theme_ai/` (fence, prose, class styles, filter glow, `use`, `rgb()`, nested colours, camelCase, animation inside, cut off) with the expected stored theme and notes. Hostile set: `<style>` with `@import`, `url(`, escapes (`\75rl`), `*{}`; `use` loops and a 2^20 expansion; `feImage`; filter with outside `href`; every vector of `PROPS` `th01_tests` in the theme profile. A test that the prop profile still refuses `style`, `use` and `filter`. Browser: hostile drawings cause no request.
- *Risk:* the widest opening in the plan. The picture-only rule and the file's CSP (`upload_files.rs:15`) remain behind the allow-list. Heavy filters cost paint time: the limits above are guesses, so look at a turning ring with the largest allowed blur and lower them if it stutters.
- *Accept:* nine of the ten fixtures import and look right; the cut-off one is refused with a clear reason.

---

### Pass 3: hero and atmosphere

**TH-19 The hero title and richer emblems** · M · needs TH-17, TH-11
- *Problem:* G3; an emblem layer has one animation and always sits in the middle.
- *Change:*
  - `hero.title`: `style` `plain`, `glow` (today's), `gradient`, `outline`, `engraved`, `embossed`, `neon`; `colors` 1-3; `glow` 0-1; `case` `none`/`upper`/`small-caps`; `weight` 300-900; `size` 0.6-1.6 (a factor); `align` `left`/`center`/`right`; `place` `top`/`middle`/`bottom`. `hero.subtitle`: `color`, `style` `plain`/`italic`/`spaced`.
    `hero.divider`: `builtin` or `asset`, drawn between title and subtitle. Short form: `"title": "engraved"`.
  - Gradient text uses `background-clip: text` inside `@supports`, else its first colour. Every stop passes 3:1 against the hero background's darkest and lightest part (TH-06), else the title gets a dark or light edge. High contrast, forced colours and print show plain text. The title stays real text.
  - Layers: `x`, `y` -50..50 (% of the emblem), `turn` 0-360 (start angle), `animate` one or **two** entries, `delay` 0-600 s. Each keyframe uses its own property (`rotate`, `scale`, `translate`, `opacity`), so two can run together; two that use the same property: the second is dropped with a note.
  - New animations: `sway` (± up to 15°), `breathe` (scale only), `tick` (clockwork steps, 12-60 a turn), `orbit` (a layer with `x`/`y` circles the middle), `fade` (opacity between two values, at least 4 s). With `delay`, two layers can take turns: moon to eclipse.
  - `hero.wide: true`: the home hero uses the full width of the window. If it cannot be done without sideways scroll with the side rail on, leave it out and say so in the report.
  - New built-in drawings, each our own, at most 4 KB, on the 400 × 400 canvas: `crown`, `skull`, `tree`, `sun`, `eclipse`, `compass`, `rune_ring`, `chain_ring`, `thorn_ring`, `orbit_ring`; dividers `line`, `diamond`, `swords`, `vine`, `circuit`.
- *Files:* `TH/{schema,compile,limits}.rs`, `TPL/_hero.html`, `CSS`, `static/theme/emblems/`, `static/theme/dividers/`.
- *Tests:* unit: table of every key; the compiled sheet of a two-animation Worm (snapshot). Browser: each title style at 360 and 1280 px in Dark, Light and Contrast; two animations both change; `orbit` stays inside the hero; reduced motion shows the start position; container test.
- *Risk:* the look of the new drawings; view each at 48 and 420 px. Changing the keyframes must not change the Worm's speed.
- *Accept:* a hero with a thorn ring turning one way, a rune ring turning the other way, an engraved gold title and a vine under it, from one file with no uploaded drawing.

**TH-06 Layered backgrounds** · M · needs TH-19
- *Problem:* one picture, fixed 55 % dimming (`TPL/_hero.html:1`), always centred and cropped; no page background.
- *Change:*
  - `backgrounds.hero` and `backgrounds.page`: `layers` 1-4 of `asset`, `gradient` (`linear`/`radial`/`conic`, `angle`, 2-6 `stops` of colour, `alpha`, `at`) or `pattern`; `fit` `cover`/`contain`/`tile`/`size`, `x`, `y`, `opacity`, `blend`, `fade` `none`/`edges`/`bottom` (a mask); `overlay` {`color`, `strength`}. Short form: `"backgrounds": {"page": "parchment"}`.
  - `pattern`: our own tileable SVG files, `static/theme/patterns/`: `parchment`, `stone`, `leather`, `linen`, `stars`, `nebula`, `hex`, `grid`, `circuit`, `scanlines`, `runes`, `waves`, `damask`, `rust`; with `color`, `scale` 0.5-3. Noise by `feTurbulence` in a picture works (tried); check its paint time, and ship a small WebP tile for the noisy ones if a phone-sized page takes longer than 16 ms.
  - Page background: one `body::before`, `position: fixed`, `z-index: -1`, no pointer events (not `background-attachment: fixed`). Only on the calm pages of rule 11.
  - **Text stays readable without the GM's help.** At import the server stores each asset's light and dark ends (5th and 95th percentile of luminance; for a drawing, its fill and stop colours). `contrast.rs` computes the lowest overlay that gives 4.5:1 for `text`, `text_dim` and links on the page and the title on the hero; a weaker `overlay.strength` is raised with a note. Blended layers count as pure black and white.
  - A theme background covers `home_background_url`; the upload stays and returns when the theme is cleared. The home editor says which one shows. `backgrounds.hero.overlay` alone changes the dimming of an uploaded picture, down to what contrast allows.
- *Files:* `TH/{schema,compile,contrast,assets}.rs`, `startup.rs` (two luminance columns), `TPL/_hero.html`, `TPL/home_edit.html`, `CSS`, `static/theme/patterns/`.
- *Tests:* unit: compile table, overlay arithmetic with white, black and mixed pictures. Rust: an existing asset row without luminance is measured on first use. Browser: order of layers; measured contrast on a white photo with a white theme text colour; nothing requested on `/maps`, `/cockpit`, `/combat`; phone.
- *Risk:* a strong forced overlay makes a bright picture dull. Say why in the note and suggest a darker picture or a light theme.
- *Accept:* parchment page, gradient and a corner drawing in the hero together, readable on desktop and phone with no overlay key in the file.

**TH-20 Ambience** · M · needs TH-06
- *Problem:* no theme can snow, smoulder or glow with fireflies.
- *Change:* `ambience`: `kind` `embers`, `snow`, `rain`, `ash`, `fog`, `stars`, `fireflies`, `spores`, `petals`, `dust`, `data` (falling glyph dashes), `scanlines`; `color`; `amount` 0-1 (0.4); `speed` 0.5-2; `where` `hero` (default) or `page`. Short form: `"ambience": "embers"`.
  - Two elements at most, each a tile from `static/theme/ambience/` used as a mask with the colour behind it, moved by exactly one tile so the loop has no jump. Tiles are at least 480 px with uneven dots; a first try with a small CSS dot grid looked like wallpaper. `fog` and `stars` change opacity and drift. No canvas, no JavaScript apart from the pause helper.
  - Limits: opacity at most 0.35 on a page and 0.7 in a hero; nothing blinks more than twice a second; half the amount on a phone; only on the calm pages; behind the content, never over text.
  - Reduced motion: a still picture for `stars`, `scanlines`, `dust`; nothing for the others. Not in High contrast or print. Paused by `nd-theme-motion.js`, which must now also watch `.nd-ambience`.
  - A switch for each person beside the Motion setting: "World effects: on / off" (site layout option `fx`, saved like the others).
- *Files:* `TH/{schema,compile}.rs`, `TPL/base.html`, `CSS`, `static/theme/ambience/`, `static/js/nd-theme-motion.js`, `static/js/nd-site.js`, `TPL/_site_layout_panel.html`, `rust/nd-render/src/app.rs` (layout option).
- *Tests:* unit and Node as usual. Browser: moves; still under reduced motion; off with `fx`; not present on `/maps`, `/cockpit`, `/new`, `embed=1`; element count at most 2; at the loop point the first and last frame are equal.
- *Risk:* battery and weak phones. Record a 5 s Chromium trace of the home page with and without it and put the numbers in the commit; it cannot show a real phone, so leave a line in "not verified" for the owner.
- *Accept:* embers rise behind the Worm; scrolling stays smooth in the trace.

---

### Pass 4: the app's skin

**TH-07 Area tokens and shapes** · L · needs TH-11
- *Problem:* G4, G5.
- *Change:*
  - **Short form first:** `shape`: `corners` `sharp`/`soft`/`round`/`cut`, `lines` `none`/`thin`/`thick`/`double`/`dashed`, `depth` `flat`/`soft`/`hard`/`glow`, or one word for a matched set: `parchment`, `terminal`, `steel`, `velvet`, `paper`, `glass`.
  - **Details:** `areas.<area>` for `nav`, `card`, `panel`, `button`, `button_primary`, `input`, `tab`, `chip`, `heading`, `table`, `dialog`, `quote`, `link`, `scrollbar`, `selection`. Values: `bg`, `text`, `border` (hex), `radius` 0-24, `border_width` 0-4, `border_style`, `shadow`, `alpha` 0.7-1 (over a page background; contrast is computed for the mix); headings also `case`, `weight`, `spacing`. `kinds`: the eight entity-kind colours.
  - One table `AREA_SELECTORS` maps an area to real selectors: `.topbar` (`CSS:167`), `.entity-card` (`:464`), `.dash-card` (`:413`), `.btn-new`, `.btn-primary`, `.btn-secondary`, `.btn-save`, `.btn-cancel`, `.btn-edit`, `.btn-delete` … First turn the fixed values in those rules into variables with today's values, for example the hovers `#ff5590` (`:235`) and `#33f5ff` (`:1034`).
  - Never touched: focus outlines, disabled looks, danger colours, 44 px touch targets, layout sizes. `cut` corners use a border image, not `clip-path`, which would cut the focus ring.
  - The theme sheet comes after the page's own style sheets.
- *Files:* `TH/{areas,schema,compile}.rs`, `CSS`, `static/css/*.css`, `TPL/base.html`.
- *Tests:* unit: every selector in `AREA_SELECTORS` exists in `CSS`. Browser: computed style per area on home, list, entity page, settings, player home; focus ring visible on each; no box changes size by more than the border and radius need; contrast mode unchanged; TH-11's text walk with all six shape words.
- *Risk:* the largest CSS change. Commit in two steps: variables only (no visual change, proven by computed styles), then the areas.
- *Accept:* `"shape": "parchment"` with a palette makes list, entity page and dialogs look like one book; `"terminal"` like another app.

**TH-21 Ornaments and brand** · M · needs TH-07
- *Problem:* G4: the details that make a world recognisable cannot be set.
- *Change:*
  - `ornaments.frame`: a drawing or picture cut in nine parts (`border-image`; tried with an SVG, works): `asset` or `builtin`, `slice` 10-45 %, `width` 6-32 px (at most 14 px on a phone), `on` any of `card`, `panel`, `dialog`, `hero`. `ornaments.divider` for `<hr>` and section headings. `ornaments.heading`: a small mark before or after `h1`/`h2` (`::before` with empty content). `ornaments.bullet` for lists in entity text.
  - Built-in frames, ours: `gilded`, `iron`, `thorn`, `deco`, `runic`, `circuit`, `tape`, `scroll`.
  - `brand`: `logo` (asset or built-in, 28 px high in the bar), `text` (1-24 characters, or `world` for the world's name) in place of "N&D WORLD"; `tab_icon` (the same drawing as the browser tab icon; there is none today). The link target and its place do not change; the accessible name is the world's name plus "home".
- *Files:* `TH/{schema,compile}.rs`, `TPL/base.html`, `CSS`, `static/theme/frames/`.
- *Tests:* unit: schema. Browser: frame on a card with 1 line and 40 lines; no text under the frame; a phone; `brand.text` with markup is shown as text; long text does not push the menu button away at 360 px; the tab icon link is same-site.
- *Risk:* a frame takes space: list views with many small cards get it only from 220 px card width up.
- *Accept:* gilded frames, vine dividers and the Worm as logo and tab icon, from built-ins only.

---

### Pass 5: safe to try

**TH-12 Preview before applying** · M · needs TH-11
- *Problem:* G8.
- *Change:* page `GET /worlds/{id}/theme`, linked from world settings; the theme buttons move there. Import, paste and preset write a **draft** (table `world_theme_drafts`: `world_id, user_id, theme_json, accent, base_hash, updated_at`, one per world and person; `sweep` already looks at it, `TH/assets.rs:207`). An iframe shows the real page with `?theme_preview=1`: tabs Home, Player home, Entity, Session room; Desktop or Phone width; Dark, Light, Contrast. Notes and
  contrast results beside it. Buttons Apply, Discard, Revert. "Applies to N people".
  - `LAYOUT` uses the draft only when the parameter is there **and** the viewer is a theme manager of the active world **and** the draft is theirs; for anyone else it does nothing. Preview answers are `no-store` and are not kept by `static/sw.js`. Links inside the preview keep the parameter; forms in it are switched off with a line saying so.
  - Apply checks `base_hash`; if the live theme changed since, 409 and "Apply anyway / Look at the new one". The old routes that apply at once stay for API clients.
- *Files:* `TH/{draft,routes}.rs`, `LAYOUT`, `ALLOW`, `startup.rs`, `WA`, `TPL/theme_edit.html`, `static/js/theme-preview.js`, `static/sw.js`.
- *Tests:* Rust: a draft is invisible to a player, an assistant, another manager and in the parameterless page; apply, discard, 409, another world; draft assets survive a sweep, and are swept after discard; world delete removes drafts. Browser: import, preview, apply at 360 and 1280 px.
- *Risk:* `LAYOUT` runs on every page: no extra query without the parameter.
- *Accept:* the GM sees the phone view and the player's home before any player does.

**TH-10 Surfaces and the light pair** · M · needs TH-06, TH-07, TH-12
- *Problem:* one look for all pages; people on Light always get the dark palette of a dark theme.
- *Change:* `surfaces.<name>` for `home`, `player_home`, `entity`, `room`, `gm`, `player`, each with `backgrounds`, `ambience`, `areas`, `emblem: false`, `motion: false`; and for `entity`, `kinds.<kind>` with a background, frame or small emblem (a creature page can look different from a city). `data-surface` on `<body>` comes from the route, in one Rust table.
  - **A player's sheet leaves out `gm` surfaces and their asset addresses**, so a spoiler is not named there; the hash covers the role.
  - `modes.light` and `modes.dark`: palette keys and optional replacements for `backgrounds`. Used under the person's Light or Dark/Dim choice. Without a pair the theme keeps its own palette for everyone, as today. `"modes": "auto"` lets `TH/palette.rs` (or, before TH-24, the mixing of TH-11) derive the other side.
  - Print: black on white, no background, frame, emblem or ambience.
- *Files:* `TH/{schema,compile,surfaces}.rs`, `LAYOUT`, `TPL/base.html`, `CSS`.
- *Tests:* Rust: a player's CSS holds no GM asset hash or name; each route maps to its surface; an unknown route gets none. Browser: the pair in four personal themes; print emulation (today the page prints with the dark background colours set); room without motion.
- *Risk:* the sheet grows: `THEME_CSS_MAX_BYTES` 64 KiB. Today a sheet over the limit is silently emptied (`TH/compile.rs`, end of `compile`): refuse at import with a reason in place of that.
- *Accept:* a lively home, a calm session room and a parchment entity page in one theme.

**TH-23 Second screen and handouts** · S · needs TH-10
- *Problem:* the table's TV and printed handouts look the same for every world (`TPL/display.html`, `display_combat.html`, `handout.html`: fixed black and gold).
- *Change:* only when the theme has `surfaces.display`: palette and fonts for cards, captions and the turn order; background, emblem and ambience on the idle screen, where the world's name shows. Maps and pictures on the screen are never covered. Handouts: fonts, frame, title colour and an optional paper texture on screen; print keeps white paper unless `print_texture: true`.
- *Files:* the three templates, `TH/compile.rs`, the display handler.
- *Tests:* Rust: without the key the three pages are byte-identical to before. Browser: idle, card, combat at 1920 × 1080; no control or name is cut off.
- *Risk:* readability from three metres: contrast minimum 7:1 here.
- *Accept:* the Worm turns on the TV while the table waits.

---

### Pass 6: offline and shared

**TH-08 Fonts from this server** · M · needs TH-18
- *Problem:* G6. The style sheet link and font files go to Google for every visitor, and offline tables get fallbacks. Many display fonts have no Cyrillic, and the owner writes Russian and English.
- *Change:* `static/theme/fonts/`: WOFF2 of the families the presets name (list them from `theme_presets_clean`), Latin and Cyrillic where the family has it, licence texts, `manifest.json` (family, weights, scripts, licence, size). Ship only families whose licence allows it; give the others a named substitute. `TH/fonts.rs` writes `@font-face` with `font-display: swap` and `unicode-range` for the families in use. For text in Cyrillic with a font that has none, the
  stack gets a matching second family (Cinzel → a Cyrillic serif) before the generic one, and a note says so.
  - The Google `<link>` is no longer written. A `google_fonts_url` in a file is read for its family names, then ignored with a note.
  - Theme font assets: WOFF2, TTF, OTF by signature, header checked, WOFF2 unpacked with `brotli` under the caps of `limits.rs`, `cmap` read with `ttf-parser` (both crates are already used). Our own family name `nd-theme-<id>`. The GM confirms they may use the font.
  - With no outside fonts left, send `Content-Security-Policy: font-src 'self' data:; style-src 'self' 'unsafe-inline'` on pages rendered from `base.html`, if a check of all templates finds nothing that needs more. If something does, leave the header out and report it.
- *Files:* `TH/{fonts,assets,schema}.rs`, `static/theme/fonts/`, `TPL/base.html`, `LICENSE-CONTENT.md` or a licence file beside the fonts.
- *Tests:* unit: bad signatures, wrong lengths, a brotli bomb, Cyrillic check. Rust: no page contains `googleapis`; every preset family is in the manifest or the substitute list. Browser: each preset, no outside request; Russian and English title.
- *Risk:* the font files must be fetched once at development time; when the sandbox blocks it, build everything else, keep the Google link **off** with fallbacks, and list the missing files. Image size: report the total; stop at 8 MB and drop weights first.
- *Accept:* all 16 presets show their fonts with the network off.

**TH-09 Bundles and copying** · M · needs TH-08
- *Problem:* pictures and fonts as base64 make awkward files (export stops at 4 MiB with a 413); a theme cannot move with its world.
- *Change:* `.ndtheme` = a zip with `theme.json`, `assets/<name>.<ext>`, `LICENSES.txt` and `preview.webp` when there is one. Import takes `.json`, `.ndtheme` and `.zip`, decided by content. Read with `archive_import::zip_read` and `safety` (`clean_path`, `check_entry`, `Budget`, `copy_limited`) under the theme constants; no nested archives; unlisted files skipped with a note. Export with `archive_export::zipout`. The upload path takes `THEME_BUNDLE_MAX_BYTES`, and conversion runs outside the
  write lock (TH-17 g).
  - "Copy the look from another world": lists worlds the person manages, copies theme and assets.
  - The world archive export gets an optional `theme.ndtheme`, and the archive import offers it (`docs/ARCHIVE_IMPORT_EXPORT.md`).
- *Files:* `TH/bundle.rs`, `EDITS` (`UPLOAD_ROUTES`), `ALLOW`, `archive_export/`, `archive_import/`, `TPL/theme_edit.html`.
- *Tests:* Rust: round trip with hashes; `../`, absolute paths, bomb ratio, password, 41 files, two `theme.json`, a script named `.png`; no temporary files left; copying from a world the person does not manage is refused.
- *Risk:* small; the archive code already has these guards.
- *Accept:* export on one server, import on another, same look and same fonts.

---

### Pass 7: a living world

**TH-22 Moods** · M · needs TH-10, TH-12
- *Problem:* G7. A world looks the same in a tavern and in the last fight.
- *Change:* `moods`: up to 6 named looks, each only the *differences* from the theme: palette keys, `accent`, `hero.emblem`, `backgrounds`, `ambience`, `hero.title`. Example: `"moods": {"blood_moon": {"label": "Blood Moon", "accent": "#c43a2e", "bg": "#0d0505", "ambience": "embers"}}`.
  - The GM picks a mood in the session room, the cockpit and the command palette, or "Normal". Column `worlds.theme_mood`; `POST /worlds/{id}/mood`; then `orm::signal(world, "mood")`, and open pages of that world swap the style sheet without a reload. No forms or scroll positions are lost. The second screen follows when it has a `display` surface.
  - All moods are parsed and checked for contrast at import. **A player's page and sheet name only the mood that is on**; the list and its assets are for those who run the session (site GM, owner, assistant), so a later mood is not a spoiler.
  - The page's colours ride in the same sheet while a mood is on, under a selector stronger than the inline block, and never in High contrast.
  - The change is one fade of the hero and background, at most 1.5 s, at most once in 5 s; none under reduced motion. A mood never flashes.
  - Not now: moods by in-world date or by map. Leave the column ready: `theme_mood` is a name, whoever sets it.
- *Files:* `TH/{moods,schema,compile,routes}.rs`, `startup.rs`, `LAYOUT`, `ALLOW` (`is_assistant_safe`), `static/js/nd-theme-mood.js`, session room, cockpit, `static/js/command-palette.js`, `TPL/display.html`.
- *Tests:* Rust: permissions (a player 403); a player's HTML and CSS never contain another mood's name or hash; a mood that is gone after a new import falls back to Normal; clear resets it. Browser: two open pages change within 2 s; a half-typed form keeps its text; contrast in every mood.
- *Risk:* the live channel must carry only "changed", never the name.
- *Accept:* one tap and every open page at the table turns blood red.

**TH-24 Palette maker** · S · needs TH-11
- *Problem:* nine matching, readable colours are hard for people and for small models.
- *Change:* `TH/palette.rs`, no AI: from one seed colour, `base` `dark`/`light` and `feel` `muted`/`vivid`/`warm`/`cold`/`mono`, build the whole palette in OKLCH; every text pair passes by construction; same input, same output. In a file: `"palette": {"seed": "#c43a2e", "base": "dark", "feel": "warm"}`; explicit keys win; the stored theme has plain colours. "Colours from a picture": three seeds from a world image by k-means on a 64 px copy.
- *Files:* `TH/palette.rs`, `TH/schema.rs`, a route in `TH/routes.rs` (JSON; manager only).
- *Tests:* unit: 500 seeds × all bases and feels: every pair passes TH-11's minimums, no two of `bg`, `bg2`, `bg3` are equal, output is stable. Rust: a picture of another world is refused.
- *Risk:* correct but dull colours; look at a sheet of 24 results.
- *Accept:* one colour gives a usable world.

---

### Pass 8: editor

**TH-25 Theme editor** · L · needs TH-12, TH-24, TH-19 to TH-21
- *Problem:* a GM without JSON can only pick presets.
- *Change:* on the theme page, beside the preview: **Start** (preset, gallery, seed colour, picture), **Hero** (emblem layers in order with place, size, colour, animation; title style; divider), **Background**, **Atmosphere**, **Shape and frames**, **Fonts** (with a Cyrillic sample), **Moods**, **JSON** (the text, always in step). Pictures come from an upload or the world's gallery (copied into the theme). Changes go to the draft 600 ms after the last one; undo and redo in the page.
  Choices are shown as small pictures, not words. Works at 360 px: the preview sits above, the controls below in one column. All text in English and Russian.
- *Files:* `TPL/theme_edit.html`, `static/js/theme-editor-core.js`, `static/js/theme-editor.js`, `static/i18n/`, `TH/routes.rs` (save draft as JSON).
- *Tests:* Node: core (JSON to controls and back loses no key it does not know). Browser: build the Worm by clicks only, compare the stored theme with the fixture; keyboard only; 360 px.
- *Risk:* the largest page of the plan. If the run is short, ship Start, Hero, Background, Shape and JSON first.
- *Accept:* a GM makes a Worm-like theme in the page without seeing JSON.

---

### Pass 9: helpers

**TH-13 Gallery** · M · needs pass 4, TH-08 and TH-22
- *Problem:* the 16 presets are palettes with a ball; people and AIs learn from examples.
- *Change:* `assets/themes/*.json` (add a `COPY` line to the `Dockerfile`, which copies only `assets/templates` and `assets/maps` today): **Chronicles of the Worm** (ring, embers, mood "The Worm wakes"), **Illuminated Parchment** (light with a dark pair, scroll frames), **Neon Rain** (rain, terminal shape, circuit frames), **Gaslight** (brass, tick, deco frames), **The Quiet Deep** (fog, waves, slow breathing), **Clear Table** (high contrast, no motion, large headings). Cards with a real small preview, "Preview", "Download". Our own drawings
  only (`LICENSE-CONTENT.md`). The old 16 stay with their look and their stored form.
- *Files:* `assets/themes/`, `Dockerfile`, `TH/gallery.rs`, `TPL/theme_edit.html`, `config.rs` (folder).
- *Tests:* Rust: each parses with **no notes** and passes contrast in every mode and mood. Browser: a screenshot of each at both sizes, looked at.
- *Risk:* taste. Show the owner the twelve screenshots.
- *Accept:* six looks nobody would take for the same app.

**TH-14 "Describe the theme"** · M · needs TH-24, TH-12, TH-20, TH-21
- *Problem:* the owner already asked a chat to do it, and uses local models from 9B up at low quants (`docs/WORKBENCH_SMALL_MODELS_PLAN.md`).
- *Change:* a box on the theme page; the task runs in the background (`ndAiFetch`) on `ai_stats::answer::ask_build` with its own `Kit` (`answer.rs:628`).
  - **The model makes choices; Rust makes the theme.** Step 1 asks for about ten fields, nearly all from lists: `name`, `seed` colour, `base`, `feel`, `shape`, `emblem`, `emblem_motion`, `title_style`, `background`, `ambience`, `frame`, `font_mood`. Rust expands them with TH-24 and the short forms, so any valid answer is readable. An unknown word is replaced by the nearest one, or left out.
  - Schema rules learned in the small-models plan: no `null` in `properties`, all fields required and in the order the model should think, the word lists also in the prompt (Studio does not show the schema to the model), plain JSON and `key: value` lines as the next tries.
  - Step 2, optional button "Draw my own emblem": one SVG, through the theme profile of TH-18, one more try that quotes the refusal, else the chosen built-in stays. "Another one" and "darker", "calmer", "stranger" change the ten fields, not the JSON.
  - The result is always a **draft with preview**. The prompt holds the description, the world's name and its language; no GM-only text.
  - Workbench: a fenced `nd-theme` block gets "Preview as theme". The block is checked on the server like any import.
- *Files:* `TH/ai.rs`, AI routes, `TPL/theme_edit.html`, `static/js/workbench-chat.js`, `docs/WORKBENCH_TOOLS.md`, `docs/WORKBENCH_REAL_MODEL_CHECKLIST.md`.
- *Tests:* Rust with the mock Studio: good, fenced, `key: value`, cut off, nonsense words, `</style>` in the name, SVG with a script, no AI set up, stopped; the live theme is unchanged each time. The mock checks the schema has no `null` property. Browser: describe, preview, discard.
- *Risk:* no real model is run here; quality is for the owner's checklist.
- *Accept:* "a gold worm turning in the dark" gives a valid, readable draft on the mock with every kind of answer except nonsense.

**TH-16 Guide and close** · S · partly with each pass, finished last
- *Change:* `docs/WORLD_THEMES.md`: every key, range and short form; one page "for a chat AI" with a prompt under 6,000 characters that includes the word lists and one full example; how moods, surfaces and pairs work; what is refused. `docs/API_REFERENCE.md`, `docs/wiki/Settings-Account-and-Sharing.md`, `docs/FORK_STATUS.md`. A "Copy the prompt for a chat AI" button on the theme page gives the same text.
- *Files:* the documents above, `TPL/theme_edit.html`.
- *Tests:* Rust: every JSON example parses with no notes; the key table equals the schema's list; the prompt's word lists equal the constants.
- *Risk:* none.
- *Accept:* a chat AI with only the prompt writes a file that imports.

**TH-15 Free declarations per area** · **parked**, needs the owner's yes (OD-1)
- The first plan had an `extra` key: a filtered list of CSS declarations per named area. After passes 3 and 4 most wishes have a named key, and this is the one part where a mistake in the filter could let a shared theme hide controls. The key stays in `LATER_KEYS`. If the owner wants it: keys are area names with optional `:hover`, the server writes the selector, values are parsed with `cssparser` and written back, an allow-list
  of properties (text, border, shadow, background colour, padding), no `position`, `display`, `opacity`, `transform`, `z-index`, size, margin, `content`, `url()`, `var()` or `!important`; off until the site GM turns it on; an import never turns it on.

---

## 4. Owner decisions

Executors use the default unless the owner says otherwise. OD-1 to OD-10 keep their old numbers; **changed** marks a new default.

| # | Question | Default |
|---|---|---|
| OD-1 | Free CSS declarations (TH-15)? | **Changed: not built** unless you ask. Before: built last, off. |
| OD-2 | Ship fonts and stop calling Google? | Yes, at most 8 MB. A family that may not be shipped gets a substitute. |
| OD-3 | Background pictures on other sites? | Saved ones stay; new ones need an upload. Themes: never. |
| OD-4 | People on Light in a dark theme without a light pair | They see the theme's own palette. |
| OD-5 | High contrast beats every theme | Yes, always. |
| OD-6 | Weak contrast | **Changed: correct text colours, button text and background dimming**, tell the GM, never block. Before: link colour only. |
| OD-7 | May a world owner who is not the site GM use pictures, fonts and moods? | Yes, within the 64 MiB per world. |
| OD-8 | Emblem on every page with "hero everywhere"? | Yes, still. Ambience only on home, list and entity pages. |
| OD-9 | Second screen and handouts follow the theme? | Only with a `display` surface. |
| OD-10 | Does a theme background replace the uploaded one? | It covers it; the upload returns when the theme is cleared. |
| OD-11 | Who switches moods? | Site GM, world owner and GM assistant. |
| OD-12 | May a theme replace "N&D WORLD" in the bar? | Yes, logo and up to 24 characters; the link stays. |
| OD-13 | Effects switch for each person | Yes, "World effects", on by default. Reduced motion always wins. |
| OD-14 | Do the 16 old presets get the new features? | No, they keep their look apart from readable text. New looks go in the gallery. |

## 5. Risks

| Risk | Answer |
|---|---|
| Script or outside calls through a drawing | Picture-only rule, allow-list, CSP on the file, a browser test that fails on any outside request. The wider list (TH-18) is for themes only, never for map props. |
| CSS injection through a value | Everything is rebuilt from typed values; odd-value tests on every key. |
| A theme covers or imitates controls | Rule 8 and the container test in every pass. |
| Unreadable pages | TH-11 walks the visible text of six pages; TH-06 computes the dimming; TH-24 builds readable palettes. |
| Slow pages, weak phones | Row at most 32 KiB; sheet cached; `transform` and `opacity` only; calm pages have no effects; pause; personal switch. **No real phone is measured here.** |
| Spoilers | A player's sheet has no GM surfaces and no mood that is off; file names are hashes. An address that leaks can still be opened by a signed-in person. |
| A big CSS change breaks the unthemed app | Variables first with today's values, proven by computed styles, then the features. |
| Font licences | Checked per family. |
| Old themes break | v1 path, 16-preset golden test, the Worm fixture, history. |
| A small model writes poor themes | It only chooses from lists; preview; never applied by itself. |

## 6. Status

- Pass 1: TH-01 to TH-05 done (`583dee70`, `d5a123f4`, `feb2a946`, `6dcece69`, `e2425da2`), with the bugs of 1.1. TH-16 started (`e537a7c6`).
- Pass 2 ("Repair"): done. TH-17 `29cee7c1`, TH-11 `6dcf2ec0`, TH-18 `58b6d71c`. Where it differs from the text above:
  - TH-11: the text variables are `--neon-ink`, `--neon2-ink`, `--neon3-ink`, `--yellow-ink` (used as `var(--neon-ink, var(--neon))`), so a world without a theme
    keeps its computed colours; in the Light look of such a world a weak accent is therefore still the raw accent. Fixed colours follow as `--danger --ok --warn
    --info --panel --panel-line --ink-text --ink-soft --ink-faint`; only the six checked pages were made to pass, other pages were not walked.
  - TH-17: an `xl` title is drawn behind the emblem, so the subtitle is not hidden for it; left/right emblems got phone margins.
  - TH-18: the file reader is its own strict one (the AI-stats reader closes cut-off objects, which a theme must not). A `filter` region is not limited.
  - B11, 8 megapixel picture, release builds: write lock held 0.74 to 0.95 s before, 7 to 9 ms after (import 0.8 to 1.2 s both).
- Pass 3 ("Hero and atmosphere"): done. TH-19 `ca06ca5b`, TH-06 `be981ac6`, TH-20 `e9532b10`. Where it differs from the text above:
  - TH-19: `hero.wide` shipped (a banner above `<main>`, side rail included). The title is checked at 3:1 and gets its edge from `drop-shadow`; engraved and embossed
    shadows are stronger than first drawn (they looked plain). `align` and `place` do nothing with an emblem around the title (said in a note), and `size` is capped there.
  - TH-06: the page background is a fixed element, not `body::before` (per-layer opacity, blend and masks need elements). The five noisy patterns are WebP tiles
    (live `feTurbulence` took up to about 110 ms longer to first paint of a phone-sized layer). An uploaded picture is not measured: an overlay alone is checked against
    black to white. On a page with a theme background the dim text is lifted halfway to the body text, and the hero subtitle uses the body text colour. Only
    assets a background shows are measured.
  - TH-20: a theme has one ambience. Its tiles are 480 px files, drawn at 600 px (near) and 480 px (far). Traced in headless software rendering only: 60 frames a second
    while scrolling with and without, main thread unchanged, GPU-thread time 3 to 5 times higher with embers (numbers in the commit).
- Pass 4 ("App skin"): done. TH-07 (variables step `4d5ecad1`, then the areas) and TH-21. Where it differs from the text above:
  - The theme sheet is not moved after the page's own `<style>` blocks; its rules win by specificity (`:root:not([data-theme="contrast"])`).
  - `kinds` is a top-level key, written with the corrected text colours rather than in the sheet.
  - `cut` corners (a border image) drop the box shadow. Buttons whose border is written inline follow the colours, not `lines` or `radius`.
  - `THEME_CSS_MAX_BYTES` raised to 128 KiB (every area in three looks).
  - The "Generate with AI" button of the entry form used a fixed dark background that did not read on a light theme; it now uses the page's third background.
  - TH-21: `brand.text` and `tab_icon` work without a logo where they can. Card frames only in the normal grid and compact views from 769 px (where a column is at
    least 220 px). On a phone a logo stands without its name (the bar has no room: the search field is already about 20 px at 360 px). `ornaments.divider` goes
    under every `h2`; a heading mark placed `after` then marks `h1` only.
- Pass 5 ("Safe to try"): done. TH-12 (`f2d5ba33`), TH-10 (`b5a7a1c7`) and TH-23. Where it differs from the text above:
  - TH-12: the drafts table also keeps `summary` and `notes_json`. The old apply-at-once routes stay and now send a browser to the theme page. The preview's forms
    are switched off; a page script that writes with `fetch`, or sets `location` itself, is not stopped, and the page's own API calls follow the active-world cookie.
  - TH-10: `gm` and `player` are the other list and tool pages, by the viewer's role (the route table is `theme/surfaces.rs`). Only the `gm` surface is left out of a
    player's sheet. Surfaces cannot set the scrollbar. A surface's background shows even on a page that otherwise has none (the campaign room). `auto` is mixed in
    `theme/surfaces.rs` (TH-24 is not built). The readability report on the theme page measures the theme's own side, not the pair's. Where Dark and Dim show the
    same colours they share one set of rules. An import whose sheet would pass 128 KiB is refused with its size. A themed world prints black on white.
  - TH-23: `paper` is the handout's texture key. Acted rows of the turn order are drawn at 75 % opacity, so their contrast is below 7:1 there. The screen and
    handout sheets are served to the GM's side only.
- Pass 6 ("Offline and shared"): done. TH-08 (`192bf565`) and TH-09. Where it differs from the text above:
  - TH-08: the Content-Security-Policy is a `<meta>` tag in `base.html`, not a header. The fonts come from the `@fontsource` npm packages; every preset family could
    be shipped, so the substitute list is empty. `@font-face` is written into the page, not the theme sheet. Russian text in a font without Cyrillic falls back to
    EB Garamond or Exo 2. A theme font is named by its asset name in the three font keys and needs the box "I may use the fonts in this file".
  - TH-09: the theme import routes did not move to `UPLOAD_ROUTES`; they keep their buffered handler with a 25 MiB body limit, and convert outside the write lock
    as before. No `preview.webp` is written (nothing makes one yet); one in a bundle is ignored. A bundle may unpack to at most 48 MiB and is refused whole for a
    bad entry. "Copy the look" makes a draft, not a live theme. The look is exported with a GM copy only.
- Pass 7 ("Living world"): done. TH-24 (`28294cb5`) and TH-22 (`562e572d`). Where it differs from the text above:
  - TH-24: the palette also reaches `glow` of the hero (`hero_glow_color`); `mono` uses one hue, `warm` and `cold` pull the hues. Buttons of a light palette keep white text.
    No button on the theme page yet: that is the editor's **Start** (TH-25).
  - TH-22: besides the style sheet, a page fetches itself again and swaps the theme's own elements (emblem, title, backgrounds, ambience), so those change too.
    A mood's colours, backgrounds and ambience win over the light/dark pair and over a surface's own (a surface with `ambience: false` stays calm). A mood has no
    `palette`, fonts or areas. The draft preview shows Normal. The picker is in the campaign room and the cockpit; the owner and assistants use the command palette.
  - Found, not changed: the "Get started" card of an empty world paints a fixed `#161616`, so a red accent reads 4.39:1 there, with or without a mood.
- Pass 8 ("Editor"): done. TH-25 `73b78dbf`. Where it differs from the text above:
  - **Start** has no gallery of saved themes (that is TH-13, pass 9); "gallery" there means the world's pictures, offered wherever a picture is chosen.
  - No controls for `surfaces` or `modes`; they are set in the **JSON** tab, and the editor keeps them (as it keeps any key it does not know). A mood's own emblem is
    edited there too. The preview shows Normal, not a mood.
  - Two server routes, not one: `GET /worlds/{id}/theme/editor.json` (what the page needs) and `POST /worlds/{id}/theme/draft/save`. The draft table got
    `shelf_json`, which keeps the files of the last saves so that undo can bring a removed file back.
  - The app's own uploads are AVIF, which a theme cannot hold and the server cannot decode: the browser turns such a picture into WebP when it is chosen, and
    samples its pixels for the palette (`palette.json?sample=`).
  - All the page's text is in Russian; the server's notes and readability lines are still English. On a narrow screen the preview is capped at 38 % of the
    window height and can be unpinned.
- Pass 9 ("Helpers"): done. TH-13, TH-14, TH-16. Where it differs from the text above:
  - TH-13: the small preview on a card is a picture taken of each look (`static/theme/gallery/<id>.webp`, written by `theme_gallery.test.js` with
    `ND_GALLERY_THUMBS=1`), not a live frame; a changed look needs its picture taken again. The folder is `Config::themes_dir()` (`ND_THEMES_DIR`, else beside the
    templates), not a new setting.
  - TH-14: an answer that names nothing from the lists is refused (502) rather than turned into a plain theme. "Draw my own emblem" is its own request; when
    both tries fail the current emblem stays. "darker" and "calmer" are also enforced by the server (dark base; muted, still, no ambience).
  - TH-16: the examples in the document that show a fragment are read with braces put around them; the two with placeholders (a font's bytes, a drawing's body)
    are not imported.
  - The fix for the "Get started" card: the computed ink for the accent also has to read on `#1a1a1a`, the fixed grey of those cards.
- Parked: TH-15.

**Not verified for this plan:** speed and battery on a real phone (ambience and large backgrounds in particular), any real AI model, font licences and sizes, the cost of the TH-18 filter limits on real hardware (software rendering held 60 frames a second with one 40 px blur turning), and browsers other than Chromium.
