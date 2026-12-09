# Quality-of-life plan (December 2026)

## Context

The owner, a game master, runs nd-world (Rust only: `rust/nd-gateway`, `nd-render`, `nd-perm`) against Unsloth Studio. The models are Qwen3.8 27B and Inkling 2 Mini, on a 16 GB GPU.
These Studio features landed recently: image workflows and LoRAs (`docs/IMAGE_WORKFLOWS.md`), GGUF export, the capability report, Workbench Effort / Deep read / token budgets
(`docs/CONTEXT_BUDGET.md`), audio and video made from the world, the chat-model memory panel, and automatic continuation and condensing (`rust/nd-gateway/src/long_io.rs`).
These features work, but they are hard to use day to day. The problems below were found in the code:

* Links into Settings do not land where they say. `assets/templates/ai_chat.html` line 20 links to `/settings#system`, but `settings.html` never reads `location.hash`, so the page opens on Options.
* The Settings search box (`#settings-q`, `static/js/settings-onepage.js`) only works in the "One page" view. CSS hides it in the default tabbed view (`static/style.css` line 2864: `.settings-q … { display: none; }`).
* Settings → System has ten `<h2>` sections in one very long pane (`#pane-system`, `settings.html` lines 171–830). There is no way to jump between them.
* Studio failures show raw text: `'⚠ ' + e.message` in the Studio card, the audio card and the image jobs. The AI Chat network error still says "is Ollama running? Pull a model in the 🤖 Models tab"
  (`static/js/ai-chat-core.js`, `sendMessage` catch block), although the owner runs Studio.
* Continuation and condensing can only be turned off with the environment variables `AI_CONTINUE_ROUNDS` / `AI_AUTO_CHUNK` or per request (`long_io::continue_rounds`, `long_io::chunking_on`).
* Nothing guides a first Studio connection.
* Studio background operations (GGUF export, audio, chat-model load) are kept in the `studio_ops` table, but the Background Jobs page (`/api/live-jobs`) does not list them.
  Their pages also forget an operation that is still running when the page is reloaded.
* AI Chat and the Workbench lack basic composer keys: Esc does not stop a reply, ↑ does not recall the last prompt, and an unsent draft is lost on reload.
  The Workbench forgets Deep read and Extra thinking passes, although it remembers Preserve thinking.

## Rules for the executor

1. Work on the git branch `claude/github-repos-review-nett3f` only. Check with `git branch --show-current` first. Never push to `main`.
2. Do the items in order. Each item is independent of later items. Item 2 uses the ids added in item 1.
   Finish one item, run its tests, then commit and push before starting the next.
3. Commit message: a one-line summary in the repository's style (plain sentence, what changed), then a blank line, then exactly these two lines:
   ```
   Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>
   Claude-Session: https://claude.ai/code/session_01XGhTZnvWS9xughLAj7qqUW
   ```
   Push with `git push -u origin claude/github-repos-review-nett3f`. On a network failure, retry up to 4 times with 2 s, 4 s, 8 s and 16 s waits.
4. Follow `CLAUDE.md`. Behaviour goes in Rust or in static JS. Never add a Python process or a hybrid fallback. Every new route or behaviour gets a Rust test, or a Node test for pure JS.
   Never touch the owner's live data: tests use `tempfile` databases only.
5. Testing:
   * Node tests: `node --test rust/nd-gateway/tests/*.js` takes seconds, so always run all of them.
     New Node test files go in `rust/nd-gateway/tests/` as `snake_case.js`. They `require("../../../static/js/<file>.js")`, so every new pure helper must export itself through
     `module.exports` when `module` exists (copy the pattern from `static/js/workbench-input-memory.js`).
   * Template-only checks go in `rust/nd-render/tests/` (copy `quick_access_templates.rs`: compile the template with `nd_render::environment`, then assert on the source text).
     Run them with `cargo test --release -p nd-render --test <name>`.
   * Gateway tests: `cargo test --release -p nd-gateway --test <name>`, run only for the test files the item names. The first build takes 3–10 minutes.
     If it may take over 10 minutes, run it in the background and wait for it. **Do not run the full suite** (`cargo test` without `--test`).
     Building the binary (`cd rust && cargo build --release -p nd-gateway --bins`) is only needed at the very end, once, to check it still links.
   * Disk: if the disk fills, `cd rust && cargo clean -p nd-gateway` frees space.
6. Templates are rendered by `nd-render` (minijinja). Keep Jinja syntax the template already uses.
   Static files are referenced as `/static/js/<name>.js?v={{ asset_v('js/<name>.js') }}`.
7. Do not reformat code you do not change. Keep inline styles in the style the file already uses.
8. After the last item, add one short paragraph to `docs/FORK_STATUS.md` (end of the "The players' start page" section, before "### Player groups") that lists what was added and names the tests.
   Then commit that too.

---

## Work items

### 1. Settings deep links open the right tab and section

**Problem.** `assets/templates/ai_chat.html` line 20 (`<a href="/settings#system">Fix it in Settings → System</a>`) lands on the Options tab.
`switchSettingsTab` (`settings.html` line 944) is only called by the tab buttons; nothing reads `location.hash`. The server picks the tab only from `?tab=` (`rust/nd-gateway/src/settings.rs`, `active`).
Switching a tab does not update the address, so a reload jumps back to Options. The tab bar has no ARIA roles.

**Change.**
* `static/js/settings-onepage.js`: add a pure function `hashTarget(hash, tabs)` to `core` (exported with `matches`).
  * Input: `location.hash` (with or without a leading `#`, possibly percent-encoded) and the tab names `["options","visibility","system","navigation","diagnostics"]`.
  * Output: `{ tab: "<name>" }` when the decoded hash is a tab name, `{ id: "<element id>" }` for any other non-empty value, and `null` for an empty hash.
    Use `decodeURIComponent` inside a `try` and return `null` on failure.
* Same file, browser part. Add a function `go()` that runs once at load and on `hashchange`.
  * It reads `hashTarget(location.hash, …)`.
  * For `{tab}`, it calls `window.switchSettingsTab(tab)` (defined in `settings.html`).
  * For `{id}`, it finds `document.getElementById(id)`. If the element is missing, do nothing. Otherwise:
    * find `el.closest("[id^='pane-']")` and switch to that pane's tab (`pane.id.slice(5)`);
    * open every enclosing `<details>` (`for (let d = el.closest('details'); d; d = d.parentElement.closest('details')) d.open = true;`);
    * call `el.scrollIntoView({ block: "center" })`;
    * add the class `sp-flash` for 2 s.
  * In one-page view, `switchSettingsTab` is harmless; only scroll.
* `settings.html`, `switchSettingsTab(t)`:
  * after switching, call `history.replaceState(null, '', '/settings?tab=' + t)` inside a `try`;
  * set `aria-selected` to `"true"` on the active tab and `"false"` on the others.
  * Add `role="tablist"` to `.settings-tab-bar`, `role="tab"` to the five tab buttons, and `role="tabpanel"` to the five `pane-*` divs.
* `settings.html`: add these anchor ids, changing nothing else on the lines:
  * `id="sys-legacy-ollama"` on the `<h2>` "Legacy Ollama backend" (line 280);
  * `id="studio-server"` on the `<h2>` "Unsloth Studio server" (line 312);
  * `id="studio-export-card"` on the `<details>` "Export a trained model to GGUF (Studio)" (line 432);
  * `id="sys-generation-tuning"` on the `<h2>` "Generation tuning" (line 483);
  * `id="sys-model-overrides"` on the `<h2>` "Per-model overrides" (line 718).
  * `cl-card`, `llm-api-key` and `studio-caps-btn` already exist.
* CSS: add `.sp-flash { outline: 2px solid var(--neon); outline-offset: 4px; transition: outline-color 1s; }` next to the other Settings rules in `static/style.css` (around line 2873).
* Fix the links:
  * `ai_chat.html` line 20 becomes `/settings?tab=system#llm-api-key`;
  * `assets/templates/media_rename/index.html` line 13: wrap "Settings → System" in `<a href="/settings?tab=system#llm-api-key">`;
  * `audio_library.html` lines 62 and 87: link "Settings → System" to `/settings?tab=system#studio-server` and `/settings?tab=system#studio-caps-btn`.

**Tests.**
* New `rust/nd-gateway/tests/settings_nav.js`:
  * `hashTarget("#system", tabs)` gives `{tab:"system"}`;
  * `"#cl-card"` gives `{id:"cl-card"}`;
  * `""` and `"#"` give `null`;
  * `"#%E0%A4"` (bad encoding) gives `null`;
  * `"system"` without `#` gives `{tab:"system"}`.
* New `rust/nd-render/tests/settings_anchors.rs`:
  * `settings.html`, `ai_chat.html`, `audio_library.html` and `media_rename/index.html` compile;
  * `settings.html` contains each of the ids above, `role="tablist"` and `history.replaceState`;
  * `ai_chat.html` no longer contains `href="/settings#system"`.

**Done when.** Both tests pass and `node --test rust/nd-gateway/tests/*.js` is green.
Opening `/settings#cl-card` shows the System tab with the chat-memory panel open and highlighted. Clicking a tab changes the address to `?tab=<name>`.

### 2. Studio shortcuts in the Ctrl/Cmd-K palette

**Problem.** The palette (`static/js/command-palette.js` `buildActions`) gets its extra actions from `ndQuickAccess.actions(canEdit, isGm)` (`static/js/quick-access.js` line 56).
Those actions are only "New …", Import and Session Room. Reaching a Studio panel takes four clicks and a long scroll.

**Change.** In `quick-access.js` `actions()`, inside the existing `if (isGm)` branch, append these entries after `session-room`, in this order:
| id | label | sub | href | kw |
|---|---|---|---|---|
| `studio-settings` | Studio settings | settings | `/settings?tab=system#studio-server` | `unsloth ai key tts stt` |
| `studio-memory` | Chat model memory & context | Studio | `/settings?tab=system#cl-card` | `kv cache context vram load` |
| `studio-caps` | What can Studio do? | Studio | `/settings?tab=system#studio-caps-btn` | `capabilities diagnose` |
| `studio-export` | Export a model to GGUF | Studio | `/settings?tab=system#studio-export-card` | `gguf fine-tune checkpoint` |
| `background-jobs` | Background jobs | status | `/background-jobs` | `tasks progress queue` |
| `workbench` | World Workbench | AI | `/workbench` | `project agent sources` |

To keep `if (isGm)` as one block, rewrite it as `if (isGm) out.push(…six objects…)`.

**Tests.** Update `rust/nd-gateway/tests/quick_access.js`, first test:
* the expected GM id list becomes the old list plus the six new ids in order;
* the non-GM list is unchanged;
* add an assertion that every new action's `href` starts with `/`.

**Done when.** `node --test rust/nd-gateway/tests/*.js` passes. Typing "kv" in the palette as GM offers "Chat model memory & context" and opens it, using the anchors from item 1.

### 3. Workbench remembers Deep read and Extra thinking passes per project

**Problem.** `wbThinkInit` (`static/js/workbench-panels.js` ~line 380) restores Effort (`wb_think:<project>`) and Preserve thinking (`wb_preserve:<project>`).
It does not restore `#wb-deep` (Deep read, `assets/templates/workbench.html` line 28) or `#wb-extra-passes` (line 27). Both reset to unticked on every visit or project switch.

**Change.**
* `static/js/workbench-input-memory.js`: add `readFlag(storage, name, projectId)` and `saveFlag(storage, name, projectId, on)`.
  * Key: `"wb_flag:" + name + ":" + projectId`. `name` must match `/^[a-z_]{1,24}$/` and `projectId` must be non-empty, else they do nothing (read gives `false`).
  * Stored value: `"1"`; `removeItem` when off. Wrap storage access in `try`.
  * Export both on `api`.
* `workbench-panels.js`, `wbThinkInit(project)`: next to the `wb-preserve` restore line, set
  `document.getElementById('wb-deep').checked = wbInputMemory.readFlag(localStorage, 'deep', project.id)`, and do the same for `'extra_passes'` → `#wb-extra-passes`.
  Guard each element with `if (el)`, and guard `window.wbInputMemory`.
* Same file: extend the existing `document.addEventListener('change', …)` handler (the `wb-preserve` one, ~line 395).
  When `e.target.id` is `wb-deep` or `wb-extra-passes` and `_wbProject` is set, call `saveFlag(localStorage, id === 'wb-deep' ? 'deep' : 'extra_passes', _wbProject.id, e.target.checked)`.

**Tests.** Extend `rust/nd-gateway/tests/workbench_input_memory.js` with one test, using the existing `storage()` fake:
* flags are per project and per name;
* off removes the key;
* a bad name or an empty project does nothing;
* a throwing storage returns `false`.

**Done when.** Node tests pass. Ticking Deep read in project A, switching to B (unticked) and back to A shows it ticked again after a reload.

### 4. "Find a setting" works in the normal tabbed Settings view

**Problem.** `#settings-q` (`settings.html` line 8) is hidden unless the page layout is "One page" (`static/style.css` lines 2864–2873).
`settings-onepage.js` `filter()` also ignores the query outside one-page view (`const needle = one() && q ? q.value : ""`). Most visits use the tabbed view, so the search box is unreachable.

**Change.**
* `static/style.css`:
  * line 2864: show `.settings-q` always. Change the rule to `.settings-q-none, .sp-head { display: none; }`.
  * Move the `.form-page[data-view="onepage"] .settings-q { … }` declarations to a plain `.settings-q { … }` rule.
  * Add `.form-page.sp-searching [id^="pane-"] { display: block !important; }`, `.form-page.sp-searching .sp-head { display: block; … same as the onepage .sp-head … }`,
    `.form-page.sp-searching .sp-miss { display: none !important; }` and `.form-page.sp-searching .settings-q-none:not([hidden]) { display: block; color: var(--text-dim); }`.
* `static/js/settings-onepage.js`:
  * add a pure `searchMode(onePage, query)` to `core`. It returns `"onepage"` when `onePage`, `"all"` when the trimmed query is non-empty, else `"tab"`.
  * In `filter()`, compute `mode = searchMode(one(), q ? q.value : "")`; set `needle = mode === "tab" ? "" : q.value`; and `page.classList.toggle("sp-searching", mode === "all")`.
  * When a matching `.form-group` sits inside a closed `<details>`, set `open = true` on it.
  * Clearing the box (mode back to `"tab"`) removes `sp-searching`, and the pane chosen by the tab bar shows again, because the panes' own `style.display` was never touched.
  * Keyboard:
    * `/` pressed while focus is not in an `input`, `textarea`, `select` or `[contenteditable]` focuses `#settings-q` (`preventDefault`);
    * Escape inside `#settings-q` clears it and calls `filter()`.
  * Update the file's header comment: the search works in both views.
* `settings.html` line 8: placeholder becomes `Find a setting… (press /)`.

**Tests.** In `rust/nd-gateway/tests/settings_nav.js` (from item 1), add tests for `searchMode`:
* `(true, "")` → `"onepage"`;
* `(false, "  ")` → `"tab"`;
* `(false, "kv")` → `"all"`;
* `matches("Chat model memory & context", "memory kv")` is `false` and `matches(…, "memory context")` is `true`.

**Done when.** Node tests pass. In the tabbed view, typing "gguf" shows only matching settings from every tab. Esc restores the tab the user was on.

### 5. A "jump to" row on the long System tab

**Problem.** `#pane-system` holds ten `<h2>` sections with no navigation. Items 1 and 4 make them findable but not browsable.

**Change.**
* `static/js/settings-onepage.js`:
  * add a pure `slug(text)` to `core`: lowercase, every run of characters outside `[a-z0-9]` becomes `-`, leading and trailing `-` trimmed, at most 40 characters, `"section"` when empty.
  * Browser part, after the `sp-head` loop: for `#pane-system`, collect `pane.querySelectorAll("h2:not(.sp-head)")`. Give each one without an id the id `"sys-" + slug(h.textContent)`; keep existing ids from item 1.
    Build `<nav class="sys-jump" aria-label="Sections of System">` with one `<a href="#<id>">` per heading (text = the heading's text, emoji included), and insert it as the pane's first child after the `sp-head`.
    The links reuse item 1's `hashchange` handling. Do not add a separate click handler.
* `static/style.css`, next to the Settings rules: `.sys-jump { display:flex; flex-wrap:nowrap; gap:.35rem; overflow-x:auto; position:sticky; top:0; z-index:4; background:var(--bg); padding:.4rem 0; margin:0 0 .6rem; border-bottom:1px solid var(--border); }`
  and `.sys-jump a { white-space:nowrap; font-size:.75rem; padding:.2rem .55rem; border:1px solid var(--border); border-radius:999px; color:var(--text-dim); text-decoration:none; }`.
  At phone width it scrolls sideways, so the page does not scroll horizontally.

**Tests.** In `settings_nav.js`, add tests for `slug`:
* `slug("💾 Detected hardware")` → `"detected-hardware"`;
* `slug("System & integrations")` → `"system-integrations"`;
* `slug("")` → `"section"`;
* a 100-character title gives at most 40 characters.

**Done when.** Node tests pass. The System tab shows a chip row whose links scroll to each section, and the row stays visible while scrolling.

### 6. Studio errors say what to do next

**Problem.** Studio failures are shown as raw text:
* the Studio card's `status('⚠ ' + err.message, false)` (`settings.html` ~line 1607), `cl-status` (`clLoad`, `clFacts`) and `studio-ex-status` (`exportStart`, `exportPoll`);
* the audio card's `$('sa-status').textContent = '⚠ ' + …` (`audio_library.html` lines 162–165);
* image jobs' `err.textContent = job.error` (`static/js/ai-chat-image.js` ~line 562);
* the chat stream error `'⚠ ' + escHtml(streamError)` (`ai-chat-core.js` ~line 1843) and the Workbench's `"⚠ " + streamError` (`static/js/workbench-chat.js` ~line 380).

AI Chat's network failure branch (the `isNet` case in `sendMessage`'s catch) tells a Studio user to check Ollama.
The messages these paths really carry come from `rust/nd-gateway/src/studio.rs` (`Failure`: "Unsloth Studio unreachable: …", "This Studio build doesn't provide … — update Studio to use it"),
the Settings save ("Studio rejected the saved API key …"), `studio_key::error_message` (Studio's own `detail`, e.g. "Invalid or expired API key") and "no chat model is loaded in Studio right now".

**Change.**
* New `static/js/studio-hints.js`, a pure UMD helper exported as `module.exports` and `window.ndStudioHint`, with `hint(message)` and `html(message)`.
* `hint(message)` returns `{ text, href, label }` for the first rule that matches (case-insensitive), else `null`:
  1. `/rejected the (saved )?api key|invalid or expired api key|\b401\b|unauthori[sz]ed/` → text "Studio does not accept the saved API key.", href `/settings?tab=system#llm-api-key`, label "Paste a new key".
  2. `/studio unreachable|failed to fetch|networkerror|connecterror|timed? ?out|econnrefused/` → "Studio did not answer. Check that it is running and that the Studio URL is right.", href `/settings?tab=system#studio-server`, label "Studio settings".
  3. `/no (chat )?model is loaded|not loaded|load a model/` → "No model is loaded in Studio.", href `/settings?tab=system#cl-card`, label "Load a chat model".
  4. `/doesn't provide|does not provide|update studio/` → "This Studio build lacks that feature.", href `/settings?tab=system#studio-caps-btn`, label "What can Studio do?".
  5. `/out of memory|\boom\b|cuda error|not enough (v)?ram/` → "The GPU ran out of memory. A smaller context or a q8_0 KV cache frees room.", href `/settings?tab=system#cl-card`, label "Chat model memory".
* `html(message)` returns the HTML-escaped message. When `hint` matches, it adds ` — <a href="HREF">LABEL</a>` (`HREF` and `LABEL` escaped too).
* Load the file from `base.html`, next to `nd-base-fetch-guard.js` (line ~240), so every page has it.
* Use it:
  * `settings.html` Studio card: give `status(msg, ok)` an HTML path. When `!ok && window.ndStudioHint`, set `s.innerHTML = '⚠ ' + ndStudioHint.html(msg.replace(/^⚠\s*/, ''))`.
    Do the same in the catch blocks of `clLoad`, `clFacts`, `exportStart`, and in `exportPoll` when the state is `failed`.
  * `audio_library.html`: both `'⚠ '` assignments use `innerHTML = '⚠ ' + ndStudioHint.html(…)`.
  * `ai-chat-image.js` ~line 565: when `window.ndStudioHint && ndStudioHint.hint(job.error)`, set `err.innerHTML = ndStudioHint.html(job.error)`; otherwise keep `textContent`.
  * `ai-chat-core.js`:
    * in the `streamError` branch, replace `escHtml(streamError)` with `(window.ndStudioHint ? ndStudioHint.html(streamError) : escHtml(streamError))`;
    * in the catch's `isNet` branch, replace the Ollama sentence with `ndStudioHint.html('Unsloth Studio unreachable')`, falling back to the old text when the helper is missing.
  * `workbench-chat.js`: when appending `"⚠ " + streamError`, also append the hint as markdown, `" — [" + h.label + "](" + h.href + ")"`, when `ndStudioHint.hint(streamError)` matches.

**Tests.**
* New `rust/nd-gateway/tests/studio_hints.js`:
  * one case per rule, using the literal strings above (e.g. `"Unsloth Studio unreachable: ConnectError: tcp connect error"`, `"Invalid or expired API key"`);
  * `hint("a normal sentence")` is `null`;
  * `html('<b>x</b> 401')` contains `&lt;b&gt;` and the key link, and no raw `<b>`.
* `rust/nd-render/tests/settings_anchors.rs`: assert `base.html` contains `/static/js/studio-hints.js`.

**Done when.** The tests pass. With the Studio container stopped, an AI Chat message ends with "Studio did not answer … — Studio settings", and the link opens the Studio section.

### 7. Settings switches for "continue cut-off answers" and "read long prompts in parts"

**Problem.** `long_io::continue_rounds` and `long_io::chunking_on` (`rust/nd-gateway/src/long_io.rs` lines 26–35) read only the request (`_continue`, `_chunk`, set in `ai.rs` ~line 1087 from `continue_rounds` / `auto_chunk`) and the environment.
`docs/CONTEXT_BUDGET.md` documents only those two ways.

**Change (Rust).**
* Stored like the other Studio preferences in `ai_models.json` beside the database, under the keys `long_continue_rounds` and `long_auto_chunk`.
  * `long_continue_rounds`: `""` = server default, or `"0"`–`"8"`.
  * `long_auto_chunk`: `""` = server default, `"on"` or `"off"`.
* `rust/nd-gateway/src/apis.rs` `unsloth_prefs` (POST): after the existing key loop, handle the two keys when present.
  * Read them with the existing `text()` closure, then validate. Anything else answers `crate::ai_more::detail(StatusCode::BAD_REQUEST, "long_continue_rounds must be blank or 0-8")`, or `"long_auto_chunk must be blank, on or off"`.
  * Save fields that are already valid before refusing, as the `studio_console_url` branch does.
* `rust/nd-gateway/src/misc_apis.rs` (GET `/api/ai/unsloth/prefs`, ~line 181): add `"long_continue_rounds": get("long_continue_rounds", "")` and `"long_auto_chunk": get("long_auto_chunk", "")`.
* `long_io.rs`:
  * add `pub fn saved(cfg: &crate::config::Config) -> (Option<u32>, Option<bool>)`. It reads `cfg.db_path.parent()/ai_models.json` (copy the read in `stt.rs` ~line 285) and parses the two keys. Anything blank or invalid gives `None`.
  * Change `chunking_on` so precedence is request, then environment: `match extra.get("_chunk").and_then(Value::as_bool) { Some(b) => b, None => !matches!(env AI_AUTO_CHUNK, "0"|"off"|"false") }`.
  * Update the doc comments on both functions and the module comment, line 8.
* `ai.rs` (the stream-request builder, ~line 1087): after the two existing `if let` blocks, call `crate::long_io::saved(cfg)`.
  When `extra` has no `_continue` and the saved rounds are `Some(n)`, insert `_continue = n`. Do the same for `_chunk`. The precedence becomes request, then Settings, then environment, then built-in default.
* `settings.html`, Studio card: add one `.form-group` after the idle-unload group, labelled "Long answers and long prompts", with two controls:
  * `<select id="studio-long-continue">`: options `""` = "Server default (3 rounds unless AI_CONTINUE_ROUNDS)", `0` = "Never continue", and `1`, `2`, `3`, `5`, `8`;
  * `<select id="studio-long-chunk">`: `""` = "Server default (on unless AI_AUTO_CHUNK=0)", `on`, `off`.
  * Add a `<small>` line: "A reply cut off by the length limit is continued automatically; a prompt bigger than the model's window is condensed part by part. See docs/CONTEXT_BUDGET.md."
  * In `loadPrefs()`, set both selects from the GET (`d.long_continue_rounds || ''`, `d.long_auto_chunk || ''`).
  * In the Save handler's `r2` body, add `long_continue_rounds: el('studio-long-continue').value` and `long_auto_chunk: el('studio-long-chunk').value`. A 400 from `r2` shows its `detail`; read the JSON before throwing.
* `docs/CONTEXT_BUDGET.md`, section "Automatic parts …": add one sentence on the Settings switches and the precedence.

**Tests.**
* `long_io.rs` unit test `rounds_come_from_the_request_then_the_environment`: add `chunking_on` with `_chunk: true` → `true` regardless of the environment. Do not set environment variables in unit tests.
* New `rust/nd-gateway/tests/long_io_settings.rs`. Copy the setup from `tests/long_io.rs`: mock Studio, temp database, GM login. Its own file, so its process environment is separate.
  * POST `/api/ai/unsloth/prefs` `{"long_continue_rounds":"0"}` → 200; GET returns `"0"`.
  * POST `{"long_continue_rounds":"9"}` → 400, and `{"long_auto_chunk":"maybe"}` → 400.
  * With the mock always answering `finish_reason: "length"`, a POST `/api/ai/stream` without `continue_rounds` reaches the mock exactly once.
  * After POSTing `{"long_continue_rounds":""}`, the same stream reaches it more than once (the default of 3 rounds).
* Run: `cargo test --release -p nd-gateway --test long_io_settings --test long_io` and `cargo test --release -p nd-gateway --lib long_io`.

**Done when.** The tests pass. Setting "Never continue" in Settings → System → Studio stops automatic continuation for AI Chat and the Workbench, and needs no restart.

### 8. A first-run "Connect Studio" checklist in Settings

**Problem.** Nothing in the Studio card says what is still missing. The key box is at line 214, the "Unsloth Studio server" heading at 312, and the model load lives in a closed `<details>` (`cl-card`).
The data needed already exists:
* `GET /api/ai/unsloth/auth-status` → `{configured, url, key_failed}` (`studio.rs` `auth_status`);
* `POST /api/ai/status` → `{status, model, loaded_models}` (`studio.rs` `ai_status_route`);
* `GET /api/ai/unsloth/prefs` → `tts_model`.

**Change.**
* New `static/js/studio-setup.js`, a pure UMD helper exported as `module.exports` and `window.ndStudioSetup`, with `steps(auth, status, prefs)`. It returns four `{id, ok, text, href}` entries in this order:
  1. `key`: `ok = !!(auth && auth.configured)`, "API key saved", href `#llm-api-key`;
  2. `accepted`: `ok = key ok && !auth.key_failed`, "Studio accepts the key", href `#llm-api-key`;
  3. `answering`: `ok = !!(status && status.status === 'ok')`, "Studio answers", href `#studio-server`;
  4. `chat_model`: `ok = answering && Array.isArray(status.loaded_models) && status.loaded_models.length > 0`, "A chat model is loaded", href `#cl-card`.
  * Also export `allDone(list)`.
  * A missing `auth`, `status` or `prefs` counts as not ok and never throws.
* `settings.html`: directly under the `<h2 id="studio-server">`, add `<div id="studio-setup" class="studio-setup" role="status" hidden></div>`, and load `/static/js/studio-setup.js` before the Studio card script.
  * In `loadPrefs()`, fetch auth-status and `POST /api/ai/status` in parallel, and the prefs already fetched there. Render the steps as a short list: "✓" or "○", the text, and for a step not done, a link (`href` from the step).
  * When `allDone`, render one line instead: "✓ Studio connected — chat model loaded." followed by a "What can Studio do?" link to `#studio-caps-btn`.
  * Un-hide the div; leave it hidden only when both fetches failed.
  * After a successful "Save & verify key" and after `clLoad` finishes, call the same render function again.
* CSS in `settings.html`'s `<style>` block (line ~921): `.studio-setup { border:1px solid var(--border); border-radius:6px; padding:.6rem .8rem; margin:0 0 1rem; font-size:.82rem; }`.

**Tests.**
* New `rust/nd-gateway/tests/studio_setup.js`:
  * nothing configured → only `key` is missing first, and `allDone` is `false`;
  * key failed → `accepted` is not ok;
  * status ok with `loaded_models: []` → `chat_model` is not ok;
  * all present → `allDone` is `true`;
  * `steps(null, null, null)` does not throw.
* `rust/nd-render/tests/settings_anchors.rs`: assert `settings.html` contains `id="studio-setup"` and `/static/js/studio-setup.js`.

**Done when.** The tests pass. A fresh install shows the checklist with "API key saved" open and linked. With the key saved and a model loaded, it collapses to one line.

### 9. Studio operations appear on the Background Jobs page

**Problem.**
* `GET /api/live-jobs` (`rust/nd-gateway/src/lib.rs` ~line 986, then `ai::live_jobs_list` in `ai.rs` ~line 5663) merges Python's part, `runners::rows()` and `tasks::page_rows()`.
  It never reads the `studio_ops` table (`studio_export.rs` `db`, `persist`), where GGUF exports (`studio_export.rs` line 131), audio runs (`studio_audio.rs` line 176) and chat-model loads (`studio_chat.rs` line 82) keep their state.
* `studio_export::seen()` marks any interrupted operation with an export-specific message, even for audio or a chat load.

**Change (Rust).**
* `studio_export.rs`:
  * make `seen()` choose its message by `v["kind"]`:
    * missing or `"export"` keeps the current text;
    * `"audio"` → "nd-world restarted while Studio was making this audio. Start it again from the Audio page.";
    * `"chat_load"` → "nd-world restarted while Studio was loading the model. \"Show what Studio runs\" in Settings tells whether it finished.".
  * Add `pub(crate) fn job_rows(cfg: &Config) -> Vec<Value>`:
    * `SELECT json, updated_at FROM studio_ops WHERE updated_at > ?1 OR state IN ('running','loading_checkpoint','exporting') ORDER BY updated_at DESC LIMIT 20`, with `?1 = now() - 86400`;
    * pass each row through `seen(cfg, v)`, then map it to the `/api/live-jobs` row shape used by `runners::rows()`:
      * `key`: `"s:<id>"`; `source`: `"studio"`;
      * `label`: `"Studio: export to GGUF"`, `"Studio: audio (<workflow>)"` or `"Studio: load chat model"`;
      * `detail`: `model` for chat_load, the last path segment of `checkpoint_path` for export, `""` for audio;
      * `status`: `running`/`loading_checkpoint`/`exporting` → `"running"`, `done` → `"done"`, `failed` → `"error"`, `cancelled` → `"cancelled"`, `interrupted` → `"interrupted"`, anything else → `"error"`;
      * `error`: the `message` when status is `error` or `interrupted`, else `""`;
      * `started`: `started_at` as f64;
      * `elapsed`: `(if running { now } else { updated_at }) - started_at`, at least 0;
      * `position`: 0; `progress`: the `message` while running, else `""`;
      * `can_cancel`, `can_restart`, `can_remove`: all `false`.
* `ai.rs` `live_jobs_list`: add the parameters `uri: Uri, headers: HeaderMap`.
  Inside the existing `spawn_blocking`, when the caller is GM, extend `rows` with `crate::studio_export::job_rows(&cfg)`.
  Check GM exactly as `studio.rs` `poll_check` does (line ~1368): `crate::layout::build(&db, &cfg, "GET", &uri, &headers, now)?.is_gm`.
* `lib.rs` line ~1000: pass `req`'s uri and headers. Clone them before `req` is moved into `forward`.
* `assets/templates/background_jobs.html` line 848: `const ICON = { task: '✨', memory: '🧩', rename: '🏷', studio: '🧠' };`.
  * Line 13: the heading becomes `⚙ Tasks, drafts, bulk renames &amp; Studio`.
  * Add "Studio exports, audio and model loads (last 24 hours)" to the paragraph under it.

**Tests.** New `rust/nd-gateway/tests/studio_ops_jobs.rs`. Copy the gateway setup and GM login from `tests/studio_capabilities.rs`, with `ND_PYTHON_FREE=1`; no Studio mock is needed.
* Before building the router, create `studio_ops` (the `CREATE TABLE` from `studio_export::db`) and insert three rows:
  * an export `done`, `updated_at` = now;
  * an audio op `running` (not in process, so it must come back `interrupted` with the audio message);
  * a chat_load `failed` from 3 days ago (must not be listed).
* As GM, `GET /api/live-jobs` → 200. Exactly two `s:` rows, with the labels, statuses (`done`, `interrupted`) and the audio-specific message as `error`.
* Without a cookie, the response is not 200 or has no `s:` rows.
* Run: `cargo test --release -p nd-gateway --test studio_ops_jobs --test studio_export --test studio_audio`.

**Done when.** The tests pass. After starting a GGUF export or a Studio audio run, the Background Jobs page lists it under the tasks section with its state, and keeps listing it for 24 hours.

### 10. Pages pick up a Studio operation that is still running after a reload

**Problem.** Some pages stop following a Studio operation when they are reloaded:
* The audio card keeps `opId` only in a closure (`audio_library.html` ~line 156).
* Settings keeps `exportId` (`let exportId = ''`, ~line 1313).
* `clLoad` polls inside a loop (~line 1305).

Reloading or leaving the page loses the progress line, and the Stop button for an export disappears. Yet `GET /api/ai/unsloth/{audio,export,chat}/op` without `id` already returns the newest ten operations of every kind (`studio_export::op_state(cfg, None)` → `{"ops": [...]}`).

**Change.**
* New `static/js/studio-ops.js`, a pure UMD helper exported as `module.exports` and `window.ndStudioOps`.
  It has `running(ops, kind)`: from `ops` (an array, or `{ops:[...]}`), the newest entry whose state is `running`, `loading_checkpoint` or `exporting` and whose kind matches, else `null`.
  Kind matching: `"export"` also matches entries without `kind`. "Newest" means the highest `started_at`.
* `audio_library.html`:
  * move the inner `poll` into a named `follow(id)` (same body, `opId = id`; disable `#sa-go` while running);
  * the click handler calls `follow(d.id)`;
  * at the end of the IIFE, `fetch('/api/ai/unsloth/audio/op')`, then `ndStudioOps.running(d, 'audio')`, then `follow(op.id)` when found, ignoring errors.
  * Load `/static/js/studio-ops.js` before that script.
* `settings.html`:
  * in `loadPrefs()`, fetch `/api/ai/unsloth/export/op` once. Pass a running `export` op to `exportId = op.id; el('studio-ex-stop').style.display = ''; exportPoll();`.
  * Split `clLoad`'s polling loop into `async function clFollow(id)` (same loop, then `clFacts()` on done). `clLoad` calls `clFollow(d.id)`.
    A running `chat_load` op found at load calls `clFollow(op.id)` and opens `#cl-card`.
  * Load `/static/js/studio-ops.js` once, before the Studio card script.

**Tests.**
* New `rust/nd-gateway/tests/studio_ops.js`:
  * picks the newest running audio op among mixed kinds;
  * an export row without `kind` matches `"export"`;
  * `done` and `failed` ops are ignored;
  * it accepts `{ops: [...]}` and a bare array;
  * `null` and garbage give `null`.
* `rust/nd-render/tests/settings_anchors.rs`: assert `settings.html` and `audio_library.html` reference `/static/js/studio-ops.js` and compile.

**Done when.** The tests pass. Start a music run on the Audio page, reload, and the "⏳ Studio is making the audio…" line comes back and finishes with the reload link.

### 11. Chat composers: Esc stops, ↑ recalls, drafts survive a reload

**Problem.**
* AI Chat's `handleKey` (`static/js/ai-chat-core.js` line 2150) only knows Enter. The global Escape handler (~line 582) only closes the sidebar drawer, and stopping needs the mouse (`stopStream`).
* `sendMessage` clears `#ai-input` at once, and a typed-but-unsent message is lost on reload.
* The Workbench composer (`#wb-chat-input`, `workbench-chat.js` `init`, line ~404) has the same gaps, plus `send()` stops only by clicking "Stop ■".

**Change.**
* New `static/js/composer-memory.js`, a pure UMD helper exported as `module.exports` and `window.ndComposer`, modelled on `workbench-input-memory.js`:
  * `key(scope, userId, extra)` → `"nd_draft:" + scope + ":" + user + (extra ? ":" + extra : "")`, or `""` without a user;
  * `read(storage, key)`, `save(storage, key, text)`: trims, caps at 8000 characters, removes the key when empty;
  * `clear(storage, key)`;
  * `lastUser(messages)`: the content of the last `{role:"user"}` entry with a string `content`, else `""`.
  * All storage access is wrapped in `try`.
* AI Chat (`ai-chat-core.js`):
  * `handleKey(e)`:
    * Escape while `_sendController` is set calls `stopStream()` and `preventDefault`;
    * ArrowUp when `#ai-input` is empty fills it with `ndComposer.lastUser(history)`, puts the caret at the end and `preventDefault`s;
    * Enter stays as it is.
  * On `input` of `#ai-input`, save the draft debounced by 400 ms with key `ndComposer.key('ai', document.body.dataset.userId)`. Clear it in `sendMessage` right after `input.value = ''`.
  * On page load (next to the auto-compact restore, ~line 2184), restore the draft when the box is empty and call `autoResize`.
  * `#ai-input` placeholder (`ai_chat/_tab_chat.html` line 183): "Ask anything… (Enter to send, Shift+Enter new line, ↑ last message, Esc stops)".
* Workbench (`workbench-chat.js` `init`):
  * in the existing keydown listener: Escape while `busy` aborts `controller`; ArrowUp on an empty box fills it with `ndComposer.lastUser(messages)`.
  * Draft key: `ndComposer.key('wb', userId, pid)`. Save on input (400 ms debounce), clear in `send()` after `input.value = ""`, and restore in `wbChatLoad` after `pid` is set, when the box is empty.
  * Placeholder (`workbench/_panels.html` line 27): add "↑ last message, Esc stops".
* Load `composer-memory.js` from `ai_chat.html` (next to `ai-attachments.js`, line ~33) and `workbench.html` (next to `workbench-input-memory.js`, line 36).

**Tests.**
* New `rust/nd-gateway/tests/composer_memory.js`:
  * keys are separate per scope, user and project; no user → `""`, and save/read with `""` do nothing;
  * save trims, caps at 8000 and removes when empty;
  * `lastUser` skips assistant entries and attachment-only entries without a string;
  * a throwing storage is safe.
* `rust/nd-render/tests/quick_access_templates.rs` already compiles `ai_chat/_tab_chat.html` and `workbench/_panels.html`.
  Add an assertion there, or in `settings_anchors.rs`, that `ai_chat.html` and `workbench.html` reference `/static/js/composer-memory.js`.

**Done when.** The tests pass. In AI Chat, Esc during a reply stops it, ↑ in an empty box brings back the last question, and a half-typed question survives a reload. The Workbench does the same.

---

## Out of scope / needs owner decision

* **Moving the Studio panels into their own Settings tab** ("Studio" next to System), or onto the Studio Console page.
  It is the bigger fix for "Studio is spread over several places", but it moves form fields between `<form>`s (`/settings/system` posts the key and the legacy fields together) and changes `?tab=` values other code redirects to (`/settings?tab=system` in `edits.rs`, `settings_overrides.rs`, `settings_system.rs`).
  Items 1, 2, 4 and 5 make the current layout navigable without that risk.
* **Collapsing the legacy Ollama sections** ("Legacy Ollama backend", "Ollama server tuning", the Ollama-only "Generation tuning" fields) when `unsloth_configured` is true.
  Hiding saved settings is a product call: someone may still run Ollama for embeddings.
* **Server-side next-step hints** in `studio.rs` `Failure` messages, instead of item 6's client-side mapping. It would change refusal texts that other tests and `docs/UNSLOTH_API_CONTRACT.md` describe.
* **Cancel or remove buttons for `s:` rows** on the Background Jobs page (item 9 is read-only).
  Only exports have a cancel route (`export/cancel`). Audio and chat-load cancel would need new Studio calls that are not verified against a real Studio (`docs/UNSLOTH_DESKTOP.md`, "Not verified").
* **Server-side storage of chat drafts and per-project Workbench flags** (account preferences, synced between devices) instead of `localStorage`. This needs a schema decision, and prompts would then be stored on the server before the user sends them.
* **A global "busy" indicator in the top bar** for running Studio operations, polling `/api/live-jobs` on every page. It costs a request per page per few seconds for every user. The Background Jobs page (item 9) covers it for now.
* **Uploading a new reference voice and audio edit/convert/separate** (listed as "Not built" in `docs/IMAGE_WORKFLOWS.md`). These are features, not QoL.
* **Mobile layout review of the Studio card's wide controls** (`cl-card` grid, context overrides table) at phone width. It needs a real device pass; `docs/MOBILE_UI_UX_AUDIT.md` is the place to record it first.
