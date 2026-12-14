# nd-world improvement plan (December 2026)

Written after the quality-of-life pass (`docs/QOL_PLAN.md`, finished). Do not repeat that pass. Every item below was found in the code on branch
`claude/github-repos-review-nett3f` at `6fb1b556`. Line numbers are approximate and can drift. Find code by the function name or the quoted text,
not by the line number.

## 1. Context and summary

nd-world is one Rust program (`rust/nd-gateway`, with `rust/nd-render` and `rust/nd-perm`) that runs in Docker on the owner's TrueNAS. Its AI backend
is Unsloth Studio (Qwen3.8 27B and Inkling 2 Mini on a 16 GB GPU). Copilot also commits to `main`. The Rust-only cutover (`8821548a`) deleted
414 Python test files. There are now 35 integration test files in `rust/nd-gateway/tests/`, and no tests for sign-in, permissions, uploads,
backups or page-wide crawls.

What was found, top risks first:

1. **A world setting can break every page.** If World edit → Hero banner is set to "Every page", `layout::build` returns `None` (`layout.rs` ~138, comment "_hero.html is not ported yet").
   Every page, upload and write in that world then answers "Not available here". `_hero.html` exists and already renders on the home page.
2. **The auth gate fails open.** `auth::gate` (`auth.rs` ~798) lets a request through in four cases:
   * the path does not percent-decode (`.decode_utf8().ok()?`);
   * the database cannot be opened (`writes::open(cfg)?`);
   * the membership query fails;
   * the gate thread panics (`lib.rs::handle`, `.ok().flatten()`).

   It also skips every check for any POST that carries `X-ND-Background: 1` (~805). Only two handlers (`ai::ai_assist`, `ai::sync_ai`) implement background mode.
3. **A stopped AI reply keeps the GPU busy.** When the browser leaves or presses Esc, `ai::run` stops forwarding. But `stream_chat_continuing` and `stream_chat` ignore failed sends
   (`let _ = tx.send(...)`) and read Studio's stream to the end, continuation rounds included. There is also no idle timeout on the stream.
4. **Workbench agent and deep-audit jobs stay "running" forever after a restart.** `startup::sweep_interrupted` only sweeps audio, image, chat and video jobs.
   The page then polls forever (`workbench-panels.js` ~601).
5. **Scheduled backups are weak.** They are off unless `ND_BACKUP_DIR` is set. Failures are silent (`let _ = run_backup_once`), snapshots are never verified, and they run with no busy timeout.
   `GET /api/backups` and `POST /api/backups/run` exist but no page calls them. Upgrades heal the schema with no snapshot taken first.
6. **Test coverage is thin** where mistakes matter most: sign-in and lockout, the role gate, players versus GM-only pages, query plans (the old `tests/test_query_plans.py` is gone),
   and a whole-site crawl. 33 test files copy the same 20-line setup.
7. **Workbench retrieval is crude.** It ranks by raw substring counts, so "rat" matches "pirate", and it has its own 34-word stopword list.
   Only the first 12,000 characters of each source are searchable (`clean(&text, 12000)` in `evidence_page`). Chunk rows are written during reads and never refreshed.
8. **Missing web hardening:**
   * no baseline security headers (nosniff, referrer, frame) on pages;
   * no CSRF origin check beyond `SameSite=lax`;
   * the Workbench web fetch checks the address once and then resolves the host again (a DNS-rebinding gap; NAT64 and 6to4 addresses are not blocked).
9. **A slow query on map pictures.** Every `/uploads/schematics/...` request runs `SELECT * FROM schematics WHERE image_url = ?` (`upload_files.rs` ~58), and `image_url` has no index.
10. **Code health:**
    * `edits.rs` is 20,825 lines, `ai.rs` 6,481;
    * there are 14 private copies of `truthy`;
    * dead functions remain (`loot_int`, `sc_for_edit`, `sc_linked`, `proxy::scrub_request`, `proxy::starting_page`);
    * the docs describe deleted Python tests, FastAPI (`AGENTS.md`) and a Python-era root `IMPROVEMENT_PLAN.md`.

## 2. Rules for the executor (read before anything else)

1. Work on branch `claude/github-repos-review-nett3f` only. Run `git branch --show-current` first.
   Run once at the very start: `git fetch origin main && git merge --no-edit origin/main`. This picks up Copilot's commits. If the merge conflicts, stop and report; do not resolve by deleting either side.
2. Never push to `main`. After each item, commit and then push: `git push -u origin claude/github-repos-review-nett3f`.
   On a network failure, retry up to 4 times, waiting 2 s, 4 s, 8 s and 16 s.
3. Commit message format:
   * a one-line summary in the repository's style: a plain sentence saying what changed, e.g. "Workbench agent jobs are marked as interrupted by a restart";
   * a blank line;
   * exactly these two lines:
   ```
   Co-Authored-By: Claude Sonnet 5.5 <noreply@anthropic.com>
   Claude-Session: https://claude.ai/code/session_01XGhTZnvWS9xughLAj7qqUW
   ```
4. Follow `CLAUDE.md`:
   * behaviour goes in Rust (or in static JS for browser logic);
   * never add a Python process or a hybrid fallback;
   * every new route or behaviour gets a Rust test, or a Node test for pure JS;
   * never touch the owner's live data: tests use `tempfile` databases only.
5. Do not touch these: `docker-compose*.yml`, `truenas-compose.yml`, `Dockerfile`, `.github/workflows/*`, `CLAUDE.md`, secrets or `.env` files. Items that need them are under "Owner decisions".
6. Build and test:
   * Build: `cd rust && cargo build --release -p nd-gateway --bins`. It takes 3–10 minutes and about 3 GB.
   * Gateway tests: run only the named file, `cargo test --release -p nd-gateway --test <name>`.
   * Template tests: `cargo test --release -p nd-render --test <name>`.
   * Library unit tests: `cargo test --release -p nd-gateway --lib <filter>`, only when the item says so.
   * Node tests: `node --test rust/nd-gateway/tests/*.js`. They take seconds, so always run all of them.
   * **Never run the full suite.** Run anything that may take over 10 minutes in the background and wait for it.
7. Disk space:
   * Check with `df -h /home/user`.
   * Below about 5 GB free, run `cd rust && cargo clean -p nd-gateway --release && rm -rf target/debug`.
8. Every test that sets an environment variable goes in its **own test file**. Each file is its own process; tests inside one file run in parallel threads and share the environment.
9. When to skip an item:
   * if its premise turns out to be wrong (the code already does it), or its test cannot be made to pass;
   * write the reason on the item's `Status:` line, commit only the plan file, and move on.
   * Never weaken an existing test to make an item pass.
10. Security items must not change sign-in, sessions or permissions in a way a player could notice. Such changes are listed under "Owner decisions" only.
11. Keep the existing code style:
    * do not reformat code you do not change;
    * no new dependencies unless the item names one;
    * new Node test files are `rust/nd-gateway/tests/<snake_case>.js` and `require("../../../static/js/<file>.js")`;
    * every new pure JS helper exports itself through `module.exports` when `module` exists (copy `static/js/workbench-input-memory.js`).
12. Update this file as you go:
    * set each item's `Status:` to `done <short sha>` or `skipped: <reason>`;
    * after the last item of a phase, add one paragraph to `docs/FORK_STATUS.md` (a new section "Improvement plan, phase N") naming what changed and the tests.

---

## Phase 1: safe quick wins, bug and security fixes

Order: P1-01 first, because every later Rust test uses its harness. The rest in numeric order.

### P1-01 Shared test harness for gateway integration tests (S)
**Problem.** Each of 33 test files repeats the same `nd_gateway::Config { … }` literal, the `init_db`, the GM login and a `send` helper. Examples: `tests/long_io.rs` lines 41–62, `tests/calendar_moons.rs` lines 17–40, `tests/direct_interactions.rs` lines 7–50.
Players are faked with a signed cookie that has no `site_layout` (`calendar_moons.rs` line 44). `layout::build` refuses that cookie (`layout.rs` ~76), so page tests cannot act as a real player.

**Change.** Create `rust/nd-gateway/tests/common/mod.rs`. Start it with `#![allow(dead_code)]`. Add:
* `pub struct TestApp { pub app: axum::Router, pub cfg: nd_gateway::Config, pub dir: tempfile::TempDir, pub gm: String }`.
* `pub async fn start(db_name: &str) -> TestApp`. It:
  1. sets `ND_PYTHON_FREE=1`, `GM_EMAIL=gm@example.test`, `GM_PASSWORD=isolated-test-password` and `ND_PBKDF2_ITERATIONS=1000`;
  2. builds the same `Config` as `tests/direct_interactions.rs` (all nine `rust_routes`, `secret_key: Some("isolated-test-key")`);
  3. calls `nd_render::set_paths(repo/static, dir/uploads)` and `nd_gateway::startup::init_db`;
  4. logs in through `POST /api/login` and stores the `session=…` cookie in `gm`.
* `pub fn add_user(t: &TestApp, id: i64, email: &str, role: &str)`.
  * It inserts a user with password `"pw-" + email` and adds membership `(world_id 1, role)`.
  * Hash the password as `format!("{}${}", nd_gateway::auth::hex_pub(&salt), nd_gateway::auth::hex_pub(&nd_gateway::auth::pbkdf2_sha256_pub(pw.as_bytes(), &salt, nd_gateway::auth::iterations_pub())))` with `salt = [7u8; 16]`.
  * Use the columns from `tests/calendar_moons.rs` line 31.
* `pub async fn login(t: &TestApp, email: &str, password: &str) -> String`: the `session=` cookie, or `""` if there is no Set-Cookie.
* `pub async fn send(app: &axum::Router, method: &str, path: &str, cookie: &str, body: Option<serde_json::Value>, headers: &[(&str, &str)]) -> (StatusCode, HeaderMap, String)`. Copy the request building from `tests/direct_interactions.rs::request`.
* `pub async fn mock_studio(router: axum::Router) -> String`. It binds `127.0.0.1:0`, spawns `axum::serve` and returns the URL. Copy `tests/long_io.rs` lines 36–39.
* `pub fn point_ai_at(t: &TestApp, url: &str)`: the `UPDATE app_settings SET llm_url…` / `INSERT` pair from `tests/long_io.rs` lines 55–58.

Do **not** migrate existing tests in this item.

**Test.** New `rust/nd-gateway/tests/harness_smoke.rs` with `mod common;`:
* `start("h.db")`;
* `add_user(&t, 50, "p@example.test", "player")`;
* `login` gives a non-empty cookie;
* `GET /` as the player gives 200, and the body contains `index_player` content (assert `status == 200` and the body is non-empty).

**Done when.** `cargo test --release -p nd-gateway --test harness_smoke` passes.
Status: done 8195dd33

### P1-02 "Hero banner on every page" no longer breaks the world (S)
**Problem.** `layout.rs` ~138:
```rust
if world.as_ref().map_or(false, |w| w.get("hero_style").and_then(|v| v.as_str()) == Some("everywhere")) {
    return None; // _hero.html is not ported yet
}
```
The World edit form offers this value (`assets/templates/world_edit.html` line 157, "Every page"). `base.html` line 127 already includes `_hero.html` for it.
`layout::build` returning `None` makes every page builder, `upload_files::decide` and `edits::run` decline. In the Rust-only image that is a 501 "Not available here".

**Change.** Delete those three lines. Change nothing else.

**Test.** New `rust/nd-gateway/tests/hero_everywhere.rs` (uses `common`):
1. Run `UPDATE worlds SET hero_style='everywhere' WHERE id=1`.
2. As GM, `GET /` gives 200 and the body contains `class="hero"`.
3. As GM, `GET /search?q=x` gives 200 and the body contains `class="hero"`.
4. Add a player with `add_user`. As the player, `GET /` gives 200.

**Done when.** The test passes. Before the change, step 3 would have failed, so the test proves the fix.
Status: done 89fee665

### P1-03 The auth gate fails closed (S)
**Problem.** In `auth::gate` (`auth.rs` ~798–849), each `?` returns `None`, and `None` means "let the request through":
* line ~800: `percent_decode_str(raw).decode_utf8().ok()?`;
* line ~814: `crate::writes::open(cfg)?`;
* lines ~835–836: `prepare_cached(...).ok()?` and the `collect`.

In `lib.rs::handle` (~199), `page_blocking(move || auth::gate(...)).await.ok().flatten()` also treats a panicked gate as "allowed".

**Change.**
* `auth.rs::gate`:
  * replace the decode with `let Ok(path) = percent_encoding::percent_decode_str(raw).decode_utf8().map(|p| p.to_string()) else { return Some(gate_json(StatusCode::BAD_REQUEST, "Bad request path")) };`;
  * replace the `writes::open` with `let Some(db) = crate::writes::open(cfg) else { return Some(gate_json(StatusCode::SERVICE_UNAVAILABLE, "The database is not available")) };`;
  * replace the two `.ok()?` on the membership query with `let Ok(mut st) = … else { return Some(gate_json(StatusCode::SERVICE_UNAVAILABLE, "The database is not available")) };`, and the same for the collected rows.
* `lib.rs::handle`: change the `refused` computation to
  `match page_blocking(...).await { Ok(r) => r, Err(_) => Some(error_500()) }`.
  * `error_500` is a small local fn returning a 500 JSON response `{"detail":"Internal error"}`.
  * The `if gated { … } else { None }` shape stays.

**Test.** New `rust/nd-gateway/tests/auth_gate.rs` (uses `common`):
* `GET /api/entities%FF` with no cookie gives 400;
* `GET /api/entities%FF` with the GM cookie also gives 400 (the gate runs before the GM shortcut).

The P1-04 assertions are added to this file later.

**Done when.** The test passes. `cargo test --release -p nd-gateway --test hero_everywhere` still passes.
Status: done e085b2cb

### P1-04 Remove the X-ND-Background gate bypass (S)
**Problem.** `auth.rs` ~805:
```rust
if method == "POST" && headers.get("x-nd-background")... == "1" { return None; }
```
This skips the sign-in check and the role check for every POST with that header. The comment is copied from Python's `ai_background.py`. In Rust only `ai::ai_assist` (~1608) and `ai::sync_ai` (~5425) honour the header, and both authenticate inside their `*_plan` functions.
For every other path the header only removes the gate. Handlers that check roles with `layout::build(…, "GET", …)` rely on the gate for the method-specific allowlist.

**Change.** Delete the `if` block at ~805 and its comment. Background requests are then gated like any POST. A legitimate player's background request passes the gate exactly as the same request without the header would.

**Test.** Add to `tests/auth_gate.rs`:
1. `POST /api/ai/assist` with `X-ND-Background: 1`, JSON body `{}` and **no cookie** gives 401.
2. Add a player (`add_user`).
   * First assert `!nd_perm::allow::gate_allows(&nd_perm::allow::Viewer { is_gm: false, active_role: Some("player".into()), active_world_id: Some(1) }, "POST", "/api/backups/run")`. This proves the path is GM-only.
   * Then `POST /api/backups/run` with `X-ND-Background: 1` as the player gives 403.
3. As the GM, `POST /api/ai/assist` with `X-ND-Background: 1` and body `{"op":"rewrite","mode":"text","text":"hi"}` does not give 401 or 403. Any other status is fine: there is no AI backend.

**Done when.** `tests/auth_gate.rs` passes.
Status: done 91abbd9f

### P1-05 A stopped or abandoned chat stops Studio, and a silent Studio times out (M)
**Problem.** `ai::run` (~859) returns when the browser is gone, unless the job is `detached`. That drops `prx`. But the generator keeps going:
* `stream_chat_continuing` (~787) forwards with `let _ = tx.send(...)` and never stops, so its inner channel `irx` stays alive;
* `stream_chat` (~640) ignores send errors too and reads `incoming.frame()` until Studio finishes.

The GPU stays busy for the whole answer (and up to 3 continuation rounds) after the user pressed Esc. There is also no timeout:
* `client().request(req).await` has none (`net::client` has no connect timeout, "callers wrap their requests in one");
* a stalled stream blocks `incoming.frame()` forever.

**Change.** In `rust/nd-gateway/src/ai.rs`:
1. Add `fn stream_idle() -> Duration`: `AI_STREAM_IDLE_SECONDS` parsed as `u64` and clamped to 30..=3600, default 900. Thinking models over a 60k prompt can take minutes before the first byte.
2. In `stream_chat`:
   * wrap `client().request(req)` in `tokio::time::timeout(stream_idle(), …)`. On elapse, send `Piece::Error(format!("[AI unavailable: Unsloth Studio did not start answering within {} s]", secs))` and return `false`;
   * in the frame loop, wrap `incoming.frame()` in `tokio::time::timeout(stream_idle(), …)`. On elapse, send `Piece::Error("[AI unavailable: Unsloth Studio sent nothing for N s]")` and return `false`;
   * at the top of each loop iteration add `if tx.is_closed() { return false; }`;
   * change every `let _ = tx.send(Piece::Content|Thinking(...)).await;` inside the loop to `if tx.send(...).await.is_err() { return false; }`.
   * Returning drops `incoming`, which closes the HTTP connection to Studio. Studio's llama.cpp server stops generating on a closed connection.
3. In `stream_chat_continuing`:
   * every `let _ = tx.send(...).await` becomes `if tx.send(...).await.is_err() { return; }`;
   * before starting each round add `if tx.is_closed() { return; }`. Returning drops `irx`, so the inner `stream_chat` sees `tx.is_closed()`.
4. Do **not** change the detached path in `run`. Detached NPC streams keep `prx` alive on purpose (comment at ~897).

**Test.** New `rust/nd-gateway/tests/stream_cancel.rs` (uses `common`):
1. Build a mock Studio with `axum::Router::new().fallback(...)`. It answers `text/event-stream` with a body from an `mpsc` channel stream (`axum::body::Body::from_stream`). A spawned task sends one SSE content chunk (`{"choices":[{"delta":{"content":"x"}}]}`) every 200 ms for 60 s.
   It sets a shared `Arc<AtomicBool>` `closed = true` when a send fails, i.e. when the receiver is dropped because the client went away.
2. `point_ai_at` the mock. As GM, `POST /api/ai/stream` with `{"messages":[{"role":"user","content":"hi"}],"model":"qwen-test","think":false,"system":""}`.
3. Read one frame of the response body with `http_body_util::BodyExt::frame`, then drop the response.
4. Poll `closed` for up to 10 s and assert it becomes `true`.
5. The idle-timeout case goes in its own file, `tests/stream_idle.rs`, because it sets an environment variable:
   * set `AI_STREAM_IDLE_SECONDS=30`;
   * use a mock that answers `text/event-stream` headers and then never sends a frame;
   * read the whole body with a 60 s ceiling (`tokio::time::timeout`);
   * assert the body contains `sent nothing for 30 s`.

**Done when.** Both files pass. `cargo test --release -p nd-gateway --test long_io` still passes.
Status: done bff93650

### P1-06 Workbench agent and deep-audit jobs are closed by a restart (S)
**Problem.**
* `world_workbench/agent.rs::insert_job` (~38) creates `ai_project_jobs` rows with `status='running'` and runs them in an in-process tokio task.
* `startup::sweep_interrupted` (~1634) handles only `audio_jobs`, `image_jobs`, `chat_jobs` and `video_jobs`.
* After a restart these rows stay `running` for ever. The page keeps polling them (`static/js/workbench-panels.js` ~601) and offers only Cancel (~583).
* A "Run again" for `agent` and `deep_audit` already exists for `error` jobs (`static/js/workbench-extras.js` ~151).

**Change.** At the end of `startup::sweep_interrupted`, run:
```rust
// the Workbench's agent / deep-audit loops run in this process only; the table may not exist yet on an old database (then nothing to do)
if let Ok(n) = db.execute("UPDATE ai_project_jobs SET status='error', error='Stopped by a server restart. Run it again.', updated_at=strftime('%s','now') WHERE status='running' AND playbook IN ('agent','deep_audit')", []) {
    if n > 0 { eprintln!("nd-gateway: marked {n} interrupted Workbench job(s)"); }
}
```

**Test.** New `rust/nd-gateway/tests/workbench_job_sweep.rs` (uses `common`):
1. Insert three `ai_project_jobs` rows (world 1, project 1):
   * `agent`/`running`;
   * `deep_audit`/`running`;
   * `summary`/`pending`.
2. Call `nd_gateway::startup::sweep_interrupted(&t.cfg)`.
3. Assert:
   * the first two are `error` with an error containing "server restart";
   * the third is still `pending`.

**Done when.** The test passes.
Status: done 96297a37

### P1-07 Baseline security headers on every response (S)
**Problem.** Only a few responses set protective headers:
* `upload_files.rs` sets nosniff and a sandbox CSP for uploaded HTML;
* `charsheets.rs` sets frame options;
* `share.rs` sets a no-referrer policy;
* pages and APIs send none.

There is no protection against clickjacking. Every frame use in the app is same-origin:
* the map studio is mounted on the gateway's own origin (`cartographer.rs` line 17);
* floated panels use `?embed=1`.

**Change.** In `lib.rs::handle`, just before `resp` is returned, add a function `fn baseline_headers(h: &mut HeaderMap)`. It inserts each header **only when absent**:
* `x-content-type-options: nosniff`;
* `referrer-policy: same-origin`;
* `x-frame-options: SAMEORIGIN`.

Apply it to every response.

**Test.** New `rust/nd-gateway/tests/security_headers.rs` (uses `common`). Check:
* `GET /login` (public), `GET /` (GM) and `GET /api/ai/tasks` (GM, JSON) each carry all three headers;
* a share page keeps `no-referrer`: insert a share via the same SQL `tests/pc_exports.rs` uses, or skip this sub-assertion if creating a share needs more than one SQL insert.

**Done when.** The test passes.
Status: done 01575037

### P1-08 Login lockout behind a reverse proxy, and a bounded lockout table (S)
**Problem.**
* `auth::login` keys the lockout on `ip(peer)` (`auth.rs` ~278, ~460). Behind the owner's reverse proxy every peer is the proxy, so anyone can lock out the GM's email from anywhere for 5 minutes.
  `Config.trust_proxy` (`ND_GATEWAY_TRUST_PROXY`) exists and is already used for the scheme (`auth.rs` ~372), but not for the address.
* The `counts` maps (`auth.rs` ~151) only drop a key when that same key is checked again, so a flood of distinct emails grows memory without bound.

**Change.**
* In `auth.rs`, add `fn client_ip(cfg: &Config, headers: &HeaderMap, peer: Option<SocketAddr>) -> String`.
  * When `cfg.trust_proxy` is true and `x-forwarded-for` is present, return the **last** non-empty comma-separated entry, trimmed. That is the one the trusted proxy appended.
  * Otherwise return `ip(peer)`.
  * Pass `cfg` from `route` into `login` and `join_submit` (both use `ip(peer)`), and use `client_ip`.
* In `record_failure`: when the map has more than 5000 keys, first `retain` only the entries that are locked (`count >= MAX_ATTEMPTS`) and still within `LOCKOUT_SECONDS`.

**Test.** Unit tests in a `#[cfg(test)] mod lockout_tests` at the end of `auth.rs`:
* `client_ip` without trust gives the peer;
* with trust and `"1.1.1.1, 2.2.2.2"` it gives `"2.2.2.2"`;
* with trust and no header it gives the peer;
* after 5001 single failures on distinct keys plus one key with 8 failures, the next `record_failure` leaves at most 2 keys, and the locked key is still there.

Run with `cargo test --release -p nd-gateway --lib lockout_tests`.

**Done when.** The unit tests pass.
Status: done 0226373c

### P1-09 Workbench web fetch: connect only to the address that was checked (M)
**Problem.** `world_workbench/web.rs::fetch_page`:
* resolves the host with `tokio::net::lookup_host` and checks every address with `public_ip`;
* then sends the request through `crate::net::client()`, which resolves the host **again**, so a DNS-rebinding host can answer a private address the second time;
* `public_ip` also lets through NAT64 `64:ff9b::/96`, whose embedded IPv4 can be private, and 6to4 `2002::/16`.

**Change.**
1. In `rust/nd-gateway/src/net.rs`, add a resolver that always returns a fixed list:
   ```rust
   #[derive(Clone)]
   pub struct Pinned(pub std::sync::Arc<Vec<std::net::SocketAddr>>);
   impl tower::Service<hyper_util::client::legacy::connect::dns::Name> for Pinned {
       type Response = std::vec::IntoIter<std::net::SocketAddr>;
       type Error = std::io::Error;
       type Future = std::future::Ready<Result<Self::Response, Self::Error>>;
       fn poll_ready(&mut self, _: &mut std::task::Context<'_>) -> std::task::Poll<Result<(), Self::Error>> { std::task::Poll::Ready(Ok(())) }
       fn call(&mut self, _: hyper_util::client::legacy::connect::dns::Name) -> Self::Future { std::future::ready(Ok((*self.0).clone().into_iter())) }
   }
   ```
2. Add `pub fn pinned_client(addrs: Vec<SocketAddr>, connect_timeout: Duration) -> Client<HttpsConnector<HttpConnector<Pinned>>, Full<Bytes>>`.
   * Copy `connector()`, but build the inner connector with `HttpConnector::new_with_resolver(Pinned(Arc::new(addrs)))`.
   * Use the same `enforce_http(false)`, `set_nodelay`, `set_connect_timeout` and the same rustls builder.
3. In `fetch_page`, when `!allow_private`, build `pinned_client(addrs.iter().map(|ip| SocketAddr::new(*ip, port)).collect(), Duration::from_secs(10))` and send the request with it.
   * The URI keeps the host name, so TLS SNI and certificate checks still use the name.
   * The test path (`allow_private == true`) keeps `crate::net::client()`.
4. In `public_ip` (IPv6 branch):
   * if `s[0] == 0x0064 && s[1] == 0xff9b`, return `public_ip(&IpAddr::V4(Ipv4Addr::new(...last 32 bits...)))`;
   * if `s[0] == 0x2002`, return `public_ip(&IpAddr::V4(Ipv4Addr::new((s[1] >> 8) as u8, s[1] as u8, (s[2] >> 8) as u8, s[2] as u8)))`.
   * If `tower::Service` is not importable as written, `tower` is already a dependency (`util` feature). If the compiler still rejects the impl, record the error in Status and do only step 4.

**Test.**
* Unit tests at the end of `web.rs` (`#[cfg(test)] mod rebinding_tests`): `public_ip` is false for `64:ff9b::7f00:1`, `64:ff9b::a00:1` and `2002:c0a8:0101::1`, and true for `64:ff9b::808:808` and `2606:4700::1111`.
* Run `cargo test --release -p nd-gateway --lib rebinding_tests` and the existing `cargo test --release -p nd-gateway --test world_workbench`.

**Done when.** Both pass.
Status: done 6a2daa3d

### P1-10 Startup configuration report (log only) (S)
**Problem.** Mistakes in the setup are silent:
* `Config::from_env` (`config.rs` ~27) defaults `ND_RUST_ROUTES` to `"login"`. Without the image's env, every page is "Not available here".
* `SECRET_KEY` can be missing or short.
* Scheduled backups are off unless `ND_BACKUP_DIR` is set (`startup::backups`).
* `COOKIE_SECURE` defaults to false.

**Change.**
* In `config.rs`, add `pub fn startup_warnings(get: &dyn Fn(&str) -> Option<String>) -> Vec<String>`. It returns one plain sentence each for:
  * `SECRET_KEY` unset or shorter than 32 characters;
  * `ND_PYTHON_FREE` not one of 1/true/yes/on;
  * `ND_RUST_ROUTES` missing any of `login,dice_roll,live,pages,writes,ai,mcp,fans,auth` (name the missing ones);
  * `ND_BACKUP_DIR` unset ("scheduled database snapshots are off");
  * `COOKIE_SECURE` not `true` ("fine on plain http; set it to true when the site is served over https").
* In `main.rs`, right after `Config::from_env()`, print each warning as `eprintln!("nd-gateway: config: {w}")`, with `get = |k| std::env::var(k).ok().filter(|v| !v.is_empty())`.

**Test.** `#[cfg(test)] mod startup_warning_tests` in `config.rs`:
* a closure over a `HashMap` with all good values gives an empty list;
* an empty map gives 5 warnings;
* `ND_RUST_ROUTES="login,pages"` names `ai` among the missing ones.

**Done when.** `cargo test --release -p nd-gateway --lib startup_warning_tests` passes.
Status: done aa16b93d

### P1-11 CSRF origin check, logging only by default (M)
**Problem.**
* State-changing requests rely on `SameSite=lax` cookies alone (`auth.rs::flags`).
* Nothing compares `Origin` with the host.
* A sibling app on the same site (other TrueNAS apps on the same domain count as same-site) could post with the GM's cookie.

**Change.**
* In `lib.rs`, add `fn origin_mismatch(headers: &HeaderMap, trust_proxy: bool) -> Option<String>`. It returns `Some(origin)` only when all of these hold:
  * an `Origin` header is present and is not `null`;
  * a `Cookie` header contains `session=`;
  * the host[:port] part of `Origin` differs from the `Host` header (or from `x-forwarded-host`, when `trust_proxy`).
* In `handle`, for POST, PUT, PATCH and DELETE, except `/mcp*` and `/__*`, read `ND_CSRF_ORIGIN_CHECK` on every request (`off`/`log`/`enforce`, default `log`):
  * `log`: `eprintln!("nd-gateway: CSRF-ORIGIN would refuse {method} {path} from {origin}")` and continue;
  * `enforce`: answer 403 JSON `{"detail":"Cross-site request refused"}`;
  * `off`: nothing.
* Requests with a Bearer token have no session cookie, so they are never affected.

**Test.**
* Unit test `origin_mismatch` in `lib.rs` (`#[cfg(test)] mod origin_tests`): same host gives None; other host gives Some; no cookie gives None; `Origin: null` gives None.
* New `rust/nd-gateway/tests/csrf_enforce.rs` (uses `common`):
  * set `ND_CSRF_ORIGIN_CHECK=enforce`;
  * as GM, `POST /api/backups/run` with `Origin: http://evil.example` and `Host: localhost` gives 403;
  * the same request with `Origin: http://localhost` does not give 403.

**Done when.** Both pass.
Status: done e44a4f05

### P1-12 Handouts print works on phones (S)
**Problem.**
* `assets/templates/handouts_gallery.html` `printSelected()` (~line 56) awaits `fetch('/handouts/print')` and only then calls `window.open('', '_blank')`.
* iOS Safari blocks a pop-up that is not opened directly in the click, so `w` is `null` and `w.document` throws.
* `docs/MOBILE_UI_UX_AUDIT.md` 4.11 lists this; it is still open.

**Change.** Rewrite `printSelected` so that:
1. it opens the window first: `var w = window.open('', '_blank'); if (!w) { alert('Allow pop-ups for this site to print handouts.'); return; }`;
2. it writes `<p style="font-family:sans-serif">Preparing handouts…</p>` into `w`;
3. it then `await`s the same fetch;
4. if `!r.ok`, it calls `w.close()`, alerts and returns;
5. otherwise `w.document.open(); w.document.write(html); w.document.close();`.

**Test.** New `rust/nd-render/tests/handouts_print.rs` (copy `quick_access_templates.rs`):
* the template compiles;
* in the source text, the index of `window.open(` inside `printSelected` is smaller than the index of `await fetch('/handouts/print'`;
* the source contains `if (!w)`.

**Done when.** `cargo test --release -p nd-render --test handouts_print` passes.
Status: done c61c5c02

### P1-13 Remove unreferenced functions (S)
**Problem.** These private functions have no callers anywhere in `rust/` (checked with `grep -rnw`):
* `edits.rs`: `loot_int` (~2870), `sc_for_edit` (~13625), `sc_linked` (~14370);
* `proxy.rs`: `starting_page` (~17), `scrub_request` (~127).

**Change.**
1. Confirm again with `grep -rnw <name> rust/` that each name appears only once (its definition).
2. Delete each function and its doc comment.
3. If deleting one leaves an import unused, remove that import too.

**Test.** `cargo build --release -p nd-gateway --bins` succeeds. Then run `cargo test --release -p nd-gateway --test schematic_interactions`, which covers the schematic code around `sc_*`.

**Done when.** Both are green.
Status: done 3ae17400

---

## Phase 2: reliability and performance

Order: P2-03 first, because it adds `disk.rs`, which P2-01, P2-02 and P2-04 use. Then P2-01, P2-02, P2-04, P2-05.
P2-03's backup assertion depends on P2-01, so add that one assertion when you do P2-01.

### P2-01 Scheduled snapshots are checked, logged and visible (M)
**Problem.** In `startup.rs`:
* `backups()` (~1779) calls `let _ = run_backup_once(...)`, so a failure leaves no trace;
* `run_backup_once` (~1810) opens the database with `rusqlite::Connection::open` (no busy timeout), runs `VACUUM INTO` and then prunes, but never verifies the snapshot;
* nothing records when the last snapshot ran or whether it worked.

`GET /api/backups` (`apis.rs::backups_list` ~3186) lists only the files.

**Change.**
1. In `run_backup_once`:
   * set `raw.busy_timeout(Duration::from_secs(30))` after opening;
   * after `VACUUM INTO`, open the snapshot read-only and run `PRAGMA quick_check`. If the first row is not `"ok"`, delete the snapshot, `eprintln!` the result, record the failure (below) and return `None` **without pruning**;
   * on success, `eprintln!("nd-gateway: database snapshot {name} ({size} bytes)")`.
2. Record the last result in a process-global `static LAST: Mutex<Option<serde_json::Value>>`: `{"at": <unix secs>, "ok": bool, "name": .., "error": ..}`. Add `pub fn last_backup() -> Option<Value>`.
   * Also write it to `{ND_BACKUP_DIR}/last-run.json` so it survives a restart. `last_backup()` falls back to reading that file.
3. In `backups()`, replace `let _ = run_backup_once(...)` with a `match` that `eprintln!`s a failure.
4. `apis.rs::backups_list`: add `"last_run": crate::startup::last_backup()` (or `null`) to the response object.

**Test.** New `rust/nd-gateway/tests/backups.rs` (uses `common`):
1. Set `ND_BACKUP_DIR` to `t.dir/backups` and `ND_BACKUP_KEEP=2`.
2. As GM, `POST /api/backups/run` three times. Each gives 200.
3. `GET /api/backups` shows exactly 2 backups and `last_run.ok == true`.
4. Each listed file opens with `rusqlite` and `PRAGMA quick_check` gives `ok`.
5. A player gets 403 on both routes (use `add_user` + `login`).

**Done when.** The test passes.
Status: done 56f38f29 (tests: backups; the P2-03 backup assertion is in disk_guard). prune_snapshots now sorts a same-second '-1' copy after the plain one, so the newest are kept.

### P2-02 A snapshot before every upgrade's schema heal; old safety copies pruned (M)
**Problem.**
* `startup::init_db` (~1546) runs `heal_schema` (DDL on the live file) on every boot of an existing database, with no copy taken first. An upgrade that adds tables or columns has no undo.
* `restore::apply_staged` (~261) writes a `world.db.pre-restore-<stamp>` copy on every restore and never removes old ones.

**Change.**
1. In `init_db`, in the existing-database branch, just before the `BEGIN` and `heal_schema` call, take a pre-upgrade snapshot when all of these hold:
   * `ND_BUILD` is non-empty;
   * it differs from the trimmed contents of `<db dir>/.nd-last-build` (a missing file counts as different).

   How:
   * `VACUUM INTO "<db dir>/pre-upgrade/world-<stamp>-<old build or 'unknown'>.db"`, with a 30 s busy timeout and a `quick_check` as in P2-01;
   * after a successful heal (`Ok(done)`), write `ND_BUILD` to `.nd-last-build`;
   * keep the newest 3 files in `pre-upgrade/` (reuse `prune_snapshots`, generalised to take a name prefix; keep its current behaviour for `world-`);
   * skip the snapshot, with a `eprintln!`, when P2-03's `disk::free_bytes` reports less than twice the database file size.
2. In `restore::apply_staged`, after a successful `rename`, keep only the newest 3 `<db name>.pre-restore-*` files in the database directory (sort by name, delete the rest).

**Test.** New `rust/nd-gateway/tests/upgrade_snapshot.rs` (does **not** use `common::start`, because it needs two boots):
1. Fresh dir, set `ND_PYTHON_FREE=1` and `ND_BUILD=aaaaaaa`, `init_db` (fresh boot: no snapshot).
2. Set `ND_BUILD=bbbbbbb`, `init_db` again: `pre-upgrade/` has 1 file and `.nd-last-build` is `bbbbbbb`.
3. `init_db` again with the same build: still 1 file.
4. Set `ND_BUILD=ccc…` and repeat with 4 different builds: 3 files remain.

**Done when.** The test passes.
Status: done 59fed47c (test: upgrade_snapshot). Same-second pre-upgrade copies are named world-<stamp>-<nn>-<old build>.db so names sort oldest to newest. The restore pruning has no separate test.

### P2-03 Refuse uploads and snapshots that would fill the disk (M)
**Problem.**
* `uploads::serve` (~200) streams up to 4 GiB (`MAX_STREAMED`) into the data folder without looking at free space.
* The Full Backup (`export.rs` ~311) and scheduled snapshots write a full copy of the database next to it.
* On a full TrueNAS dataset SQLite then fails every write.

**Change.**
1. New `rust/nd-gateway/src/disk.rs` (add `pub mod disk;` in `lib.rs`):
   * `pub fn free_bytes(path: &Path) -> Option<u64>`, using `libc::statvfs` (`f_bavail * f_frsize`; `libc` is already a dependency, see `fans.rs` ~87 for an `unsafe` CString pattern);
   * `pub fn reserve_bytes() -> u64`: `ND_MIN_FREE_MB` as a number, default 512, times 1 MiB.
2. `uploads::serve`: after `scratch_dir`, if `free_bytes(&dir)` is `Some(f)` and `f < len + reserve_bytes()`, answer 507 with JSON `{"detail": "Not enough free disk space for this upload (it needs N MB; M MB are free)."}`.
3. `startup::run_backup_once`, P2-02's pre-upgrade snapshot and `export.rs`'s Full Backup snapshot: skip or refuse when free space is below twice the database size plus `reserve_bytes()`.
   * Scheduled: log and return `None`.
   * Full Backup: answer 507 with the same wording style.

**Test.** New `rust/nd-gateway/tests/disk_guard.rs` (uses `common`):
* set `ND_MIN_FREE_MB=999999999`;
* send the upload request that `tests/lora_upload.rs` sends for a small direct upload (copy its request builder and its `UNSLOTH_LORA_DIR` setup) and assert 507 with "free disk space" in the body;
* `POST /api/backups/run` with `ND_BACKUP_DIR` set gives 500 ("Snapshot failed"), and the dir has no `world-*.db`.

**Done when.** The test passes.
Status: done d094b0b5 (tests: disk_guard, lora_upload, disk lib unit test; the Full Backup 507 is asserted too)

### P2-04 A real health check and a `--healthcheck` command (S)
**Problem.**
* `GET /health` (`misc_apis.rs::handle` ~142) always answers `{"status":"ok"}` without touching the database.
* The image has no curl or wget, so Docker or TrueNAS cannot probe it.

**Change.**
1. `/health`:
   * open `crate::writes::open(cfg)` and run `SELECT 1`;
   * add `"db": "ok"` or `"db": "error"`, and `"disk_free_mb"` (from `disk::free_bytes` on the database directory, or `null`);
   * when the database fails, answer HTTP 503 with `"status": "degraded"`;
   * keep the existing keys and order (`status`, `build`, `mode`) and append the new ones.
2. `main.rs`: before the runtime work, handle `--healthcheck`:
   * connect with `std::net::TcpStream` to `127.0.0.1:<port of ND_GATEWAY_LISTEN, default 8000>` with a 3 s timeout;
   * write `GET /health HTTP/1.0\r\nHost: localhost\r\n\r\n`;
   * read the response;
   * `std::process::exit(0)` if the status line contains ` 200 `, else `exit(1)`.

   The Dockerfile `HEALTHCHECK` line that uses it is an owner decision.

**Test.** New `rust/nd-gateway/tests/health.rs` (uses `common`):
* `GET /health` gives 200 with `db == "ok"`;
* then `std::fs::remove_file(&t.cfg.db_path)` and `GET /health` again gives 503 with `db == "error"`.
* If the connection pool keeps serving the deleted file so the second assertion cannot pass, keep only the first assertion and note it in Status.

**Done when.** The test passes.
Status: done 344d1132 (test: health; the deleted-database 503 assertion passes). --healthcheck is not covered by a test.

### P2-05 Index `schematics.image_url` and guard hot queries against full scans (S)
**Problem.**
* `upload_files::decide` (~58) runs `SELECT * FROM schematics WHERE image_url = ?1` for every `/uploads/schematics/...` picture or tile request. That is a full scan reading every map's big `elements_json`, `walls_json` and `fog_json`.
* The schema (`rust/nd-render/data/app_data.json` `schema_sql`) has no index on `image_url`.
* The old guard `tests/test_query_plans.py` was deleted at the cutover.

**Change.**
1. In `startup.rs`, add `pub(crate) fn ensure_hot_indexes(db) -> Result<(), String>` running `CREATE INDEX IF NOT EXISTS ix_schematics_image_url ON schematics (image_url);`.
2. Call it at the end of `run_schema` (fresh boot) and right after a successful `heal_schema` in `init_db` (existing databases), inside the same transaction, before `COMMIT`.

**Test.** New `rust/nd-gateway/tests/query_plans.rs` (uses `common`). For each query, run `EXPLAIN QUERY PLAN` and collect the `detail` column. Assert no detail starts with `SCAN <table>` for the queried table:
* `SELECT * FROM main.schematics WHERE image_url = '/uploads/schematics/x.webp'`;
* `SELECT source_id FROM main.entity_links WHERE target_id = 1`;
* `SELECT entity_id FROM main.entity_player_access WHERE user_id = 1`;
* `SELECT u.id FROM main.api_tokens t JOIN main.users u ON u.id = t.user_id WHERE t.token_hash = 'x'`;
* `SELECT m.role FROM main.world_memberships m JOIN main.worlds w ON w.id = m.world_id WHERE m.user_id = 1`;
* `SELECT COUNT(*) FROM main.ai_project_source_chunks WHERE source_id = 1 AND world_id = 1 AND project_id = 1`.

`ai_project_source_chunks` exists after a fresh `init_db`, because `run_schema` calls `ensure_world_workbench`. If any column name above differs from the schema, read the schema and correct the query; do not drop the check.

**Done when.** The test passes.
Status: done e4fe1278 (test: query_plans)

---

## Phase 3: AI quality

Order: P3-01 (it measures), then P3-02, P3-03, P3-04. Record the P3-01 numbers in each later item's Status line.

### P3-01 A golden-set retrieval test for chat and Workbench (M)
**Problem.** Nothing measures retrieval quality.
* Chat lore uses FTS5 in `retrieval::find_relevant_entities` (`retrieval.rs` ~276).
* The Workbench uses `world_workbench.rs::evidence_page` (~1773).
* A ranking change can silently make answers worse.

**Change.** Add the fixture `rust/nd-gateway/tests/fixtures/retrieval_world.json`. It holds 30 entities (`name`, `kind`, `summary`, `body`) of a small invented setting.
* At least 6 entities share common words ("city", "guard", "old"). Some bodies are longer than 15,000 characters, made by repeating filler paragraphs, with a unique fact placed after character 13,000.
* Add 15 questions, each with `expect`: the names that must appear. Include:
  * 3 questions whose answer is only in the tail past 13,000 characters;
  * 3 questions whose key word is a substring of an unrelated word (e.g. "rat" versus "pirate");
  * 2 questions with a plural or singular mismatch.

**Test.** New `rust/nd-gateway/tests/retrieval_quality.rs` (uses `common`):
1. Load the fixture into world 1 with plain SQL inserts into `entities`. The `entity_fts_ai` trigger in the schema fills the FTS index.
2. **Chat**: for each question, call `nd_gateway::retrieval::find_relevant_entities(&db, 1, q, 5, (1, true))` (GM view). Count the questions where every `expect` name is in the top 5. Print `chat recall@5 = k/15`.
3. **Workbench**:
   * as GM, create a project and switch on the world `entities` group through the same HTTP routes `tests/world_workbench.rs` uses;
   * `POST …/evidence` with each question and `max_tokens` 6000;
   * count the questions where every expected title appears in `matches`, and print `workbench recall = k/15`.
4. Assert the **current** numbers as floors (e.g. `assert!(chat >= <today's value>)`), so the test passes today and catches regressions.

**Done when.** The test passes and both numbers are written in this item's Status line.
Status: done d0edbbef (test: retrieval_quality). Numbers: chat recall@5 = 15/15, Workbench recall (top 3 sources) = 12/15; the 3 misses are the tail questions. The Workbench uses limit 3 so ranking matters; floors 15 and 12.

### P3-02 Workbench passage ranking: whole words, shared stopwords, BM25 (M)
**Problem.** `evidence_page` scores pieces with `lower.matches(t.as_str()).count().min(3) * 10`, twice: for explicit sources (~1828) and for the world corpus (~1870).
* That is a substring match: "rat" matches "pirate", "art" matches "party".
* Rare terms get no extra weight.
* `query_terms` (~1686) keeps its own 34-word `STOP` list, while chat uses `retrieval::query_words` with the shared `retrieval_stopwords` data list.

**Change.**
1. New pure module `rust/nd-gateway/src/world_workbench/rank.rs` (add `mod rank;` in `world_workbench.rs`), with no database access:
   * `pub(super) fn tokens(text: &str) -> Vec<String>`: lowercase, split on `!c.is_alphanumeric() && c != '\'' && c != '-'`, trim `'`/`-`, then apply `crate::retrieval::stem` to each word. Keep CJK handling by reusing the run-splitting from `query_terms`: move that loop into a helper used by both.
   * `pub(super) struct Bm25 { k1: f64, b: f64, df: HashMap<String, usize>, n: usize, avg_len: f64 }`.
   * `Bm25::new(pieces: &[Vec<String>])` computes document frequencies over **all candidate pieces of this query**.
   * `fn score(&self, piece: &[String], terms: &[String]) -> f64`: standard BM25 with k1 1.2, b 0.75 and idf `ln(1 + (n - df + 0.5)/(df + 0.5))`.
2. `query_terms`:
   * drop the local `STOP` array;
   * filter with the stopword list behind `retrieval::query_words` (make `retrieval::stopwords` `pub(crate)`);
   * stem each term with `retrieval::stem`;
   * keep the 2-character minimum and the CJK bigrams.
3. In `evidence_page`:
   * first collect every candidate's pieces (explicit sources and world groups) as `(start, piece, tokens)`;
   * build one `Bm25` over all pieces;
   * score each piece as `(bm25 * 100.0).round() as i64` and keep everything else as it is: `per_source`, the pinned `*15` and `title_hits * 15` boosts, the `score <= 0` skip, the ordering and the budget loop;
   * a title hit is now a whole-token match against `tokens(&title)`.
4. Keep the world-group pre-filter (`terms.iter().any(|t| lower.contains(t))`) as a cheap pre-check, but run it on the token set.

**Test.**
* Unit tests in `rank.rs` (`#[cfg(test)]`):
  * "rat" does not match the tokens of "pirate";
  * "guards" matches "guard";
  * a term found in 1 of 10 pieces scores higher than one found in 9 of 10.
* `cargo test --release -p nd-gateway --lib rank`.
* Then `tests/retrieval_quality.rs` (P3-01): raise its Workbench floor to the new value. It must not be lower than before; if it is, stop and record the numbers in Status.
* Also run `tests/world_workbench.rs` and `tests/world_workbench_agent.rs`.

**Done when.** All pass and the recall did not drop.
Status: done e60a1108 (tests: rank unit tests, term_tests, retrieval_quality, world_workbench, world_workbench_agent). Workbench recall 12/15 before and 12/15 after (no drop). Deviations: the world-group pre-check stays a cheap lowercase-substring test (a superset of the token match) instead of running on tokens; retrieval::is_stopword wraps the private list instead of making stopwords() pub(crate). BM25 scores x100 are used with the plan's unchanged 15-point title and pin boosts.

### P3-03 Search the whole source, not only its first 12,000 characters (S)
**Problem.** `evidence_page` calls `clean(&text, 12000)` (`world_workbench.rs` ~1812, and ~1868 for the world corpus). `clean` (~1080) keeps only the first 12,000 characters.
* A long rules document, transcript or project file is searchable only in its opening pages.
* Deep Read pages through *sources*, never past that cut.

**Change.**
* Add `const SEARCH_CHARS: usize = 400_000;` next to `clean`.
* Use `clean(&text, SEARCH_CHARS)` in both places.
* `split_pieces(…, 1200)` already bounds piece size, and P3-02 keeps at most `per_source` pieces per source, so the prompt size is unchanged. Only the search space grows.

**Test.**
* `tests/retrieval_quality.rs`: the 3 tail questions must now pass for the Workbench. Raise the floor.
* Run `tests/world_workbench.rs`.

**Done when.** Green, with recall up by at least 3.
Status: done 3cd07ac3 (tests: retrieval_quality, world_workbench). Workbench recall 12/15 -> 15/15 (+3, the tail questions). Limit: sources added by hand still keep full_text capped at 12,000 characters when they are stored (full_text_for), so only the world groups gain the deeper search; raising that cap is a separate decision.

### P3-04 One source-text refresh helper, and chunk rows that follow it (S)
**Problem.**
* The "refresh a live source" UPDATE is copied three times in `world_workbench.rs`: the schedule loop (~182), the all-source refresh (~2210) and the single refresh (~2548).
* `evidence_page` writes `ai_project_source_chunks` rows only when none exist (~1816, `if have == 0`). After a refresh changes the text, the chunk rows keep the old text.
* The rows are only read back when a project is duplicated (~2355). The duplicate then gets stale chunks.

**Change.**
1. Add `fn store_source_text(db: &Connection, wid: i64, pid: i64, sid: i64, title: &str, excerpt: &str, snapshot: &Value, full: &str, now: i64)`.
   * It runs the existing UPDATE (same columns: title, excerpt, snapshot_json, status='live', full_text, hash, retrieved_at, updated_at).
   * It then runs `DELETE FROM ai_project_source_chunks WHERE source_id=?1 AND project_id=?2 AND world_id=?3` when the new hash differs from the stored `hash`. Read the stored hash before the UPDATE.
2. Replace the three UPDATE copies with calls to it. Keep each caller's own `missing` branch unchanged.

**Test.** Add one test fn to `tests/world_workbench.rs`, following its existing setup:
1. Add an entity as a source and call `/evidence` once (chunks are written).
2. Change the entity's summary with SQL, then call the single-source refresh route the test file already uses.
3. Assert `ai_project_source_chunks` has no row for that source until the next `/evidence`, and that after the next `/evidence` its rows contain the new text.

**Done when.** The test passes.
Status: done e370d577 (test: world_workbench::a_refresh_that_changes_the_text_drops_the_old_chunk_rows)

---

## Phase 4: features for the GM (and the phone at the table)

Order: P4-01 (it depends on P2-01), then P4-02 to P4-05 in any order.

### P4-01 Scheduled snapshots card on the Export page (S)
**Problem.** `GET /api/backups` and `POST /api/backups/run` exist (`apis.rs::backups_list`, `edits.rs::backups_run` ~6398), but no template or script calls them (`grep -rn "api/backups" assets static` is empty). The GM cannot see or trigger snapshots.

**Change.**
* In `assets/templates/export_hub.html`, after the "Download Full Backup" block (~line 34), add a GM card `<section id="snapshots-card">` with:
  * a short paragraph: "Database snapshots in ND_BACKUP_DIR (pictures and uploads are not included; use the Full Backup for those)";
  * a list `<ul id="snapshots-list">`;
  * a line `<p id="snapshots-last">`;
  * a button `<button type="button" id="snapshots-run" class="btn-export">Snapshot now</button>`.
* New `static/js/export-snapshots.js`:
  * a pure `formatSnapshots(json)` (exported for Node) returns `{items: [{name, sizeText}], last: "<text>"}`, or `{error: detail}`;
  * the browser part fetches `GET /api/backups` on load, renders the list and the last result (or the `detail` text when not configured), and on click POSTs `/api/backups/run` and reloads the list.
* Load the script with `?v={{ asset_v('js/export-snapshots.js') }}`.

**Test.**
* Node `rust/nd-gateway/tests/export_snapshots.js`: `formatSnapshots` handles a list, an empty list, `last_run.ok=false` (the text contains "failed") and a `{detail}` error.
* `rust/nd-render/tests/export_snapshots_template.rs`: `export_hub.html` compiles and contains `id="snapshots-run"` and `export-snapshots.js`.

**Done when.** Both pass.
Status: done d492448d

### P4-02 GM search also finds facts, maps and random tables (M)
**Problem.**
* `search.rs` (~219, `if is_gm { … }`) adds Quests and Sessions after Characters.
* Facts (`facts.content`, `facts.tags`), schematic maps (`schematics.name`, `description`) and random tables (`random_tables.name`, `description`) are not searchable, although they are often what a GM looks up mid-session.

**Change.** Inside the same `if is_gm` block, after Sessions, add three sections. Copy the Quests code shape exactly: `*_base` SQL, COUNT query, `LIMIT ?3 OFFSET ?4`, `other_total` and `other_has_next`, and `snippet(...)`.
* **Facts**:
  * `SELECT * FROM facts WHERE facts.world_id = ?1 AND (lower(content) LIKE lower(?2) OR lower(tags) LIKE lower(?2)) ORDER BY id DESC`;
  * title = first 80 characters of `content`, url `/facts#fact-view-{id}`, icon `📌`.
* **Maps**:
  * `SELECT * FROM schematics WHERE schematics.world_id = ?1 AND (lower(name) LIKE lower(?2) OR lower(description) LIKE lower(?2)) ORDER BY name`;
  * url `/maps/schematic/{slug}`, icon `🗺`.
* **Random tables**:
  * `SELECT * FROM random_tables WHERE (random_tables.world_id = ?1 OR random_tables.world_id IS NULL) AND (lower(name) LIKE lower(?2) OR lower(description) LIKE lower(?2)) ORDER BY name`;
  * url `/tables/{id}/edit`, icon `🎲`.

Section labels are "Facts", "Maps" and "Random tables". Players get none of these sections; that is unchanged, because the block is GM-only.

**Test.** New `rust/nd-gateway/tests/search_gm_sections.rs` (uses `common`):
1. Insert one fact, one schematic (`name` "Sunken Vault", a unique `slug`, `world_id` 1) and one random table, each containing the word "zorbleflax".
2. As GM, `GET /search?q=zorbleflax` contains `/facts#fact-view-`, `/maps/schematic/` and `/tables/`.
3. As a player (`add_user` + `login`), the same search contains none of them.

**Done when.** The test passes.
Status: done 760377ee

### P4-03 Session date picker that never loses an old free-text date (S)
**Problem.**
* `assets/templates/sessions/detail.html` line 39 is a free-text `<input name="session_date" … placeholder="YYYY-MM-DD"/>`. There is no date picker on phones (mobile audit 4.3).
* Old values may not be ISO dates. A plain `type="date"` would show them as empty and then save them as empty.

**Change.**
* On that input, add `{% if not (gsession and gsession.session_date) or (gsession.session_date|string|length == 10 and (gsession.session_date|string)[4] == '-' and (gsession.session_date|string)[7] == '-') %}type="date"{% else %}type="text"{% endif %}`.
* Keep the `name`, `value` and `placeholder`.

**Test.** New `rust/nd-render/tests/session_date_input.rs`. Render `sessions/detail.html` with a minimal context; reuse the context approach of an existing nd-render test, or if rendering needs too much context, assert on source text instead. Check:
* the template compiles;
* its source contains `type="date"` and `type="text"` inside the `session_date` input's conditional.

**Done when.** The test passes.
Status: done 4cd1c4d8 (source-text test plus template compile; no render, the page needs too much context)

### P4-04 Unsaved-work guards that also fire on phones (M)
**Problem.** These pages guard unsaved work with `beforeunload` only, which iOS Safari often skips (mobile audit 4.9):
* `assets/templates/board.html` ~1420;
* `assets/templates/schematic.html` ~2947;
* `assets/templates/combat/detail.html` ~1082;
* `static/js/session-detail.js` ~1487.

`static/js/entity-draft.js` ~126 already keeps drafts locally.

**Change.**
* New `static/js/nd-leave-guard.js`:
  * `window.ndLeaveGuard(isDirty, onHide)` registers `beforeunload`, exactly as today. It also registers `pagehide`, and `visibilitychange` when `document.visibilityState === 'hidden'`; when `isDirty()` is true, those call `onHide()`.
  * `onHide()` is the page's existing save function where one exists (combat: the function the autosave timer calls; board: the existing save function; schematic: its save; session detail: the function its autosave calls). Find each by reading the code next to the current `beforeunload` line.
  * If a page has no save function, pass `null`: only the `beforeunload` behaviour remains.
  * Export a pure `shouldWarn(dirty, hidden)` for Node.
* Replace the four `beforeunload` registrations with `ndLeaveGuard(...)`, and load the script on those pages.

**Test.**
* Node `rust/nd-gateway/tests/leave_guard.js`: `shouldWarn` truth table, and `ndLeaveGuard` with a fake `window`/`document` calls `onHide` once on a `pagehide` when dirty and not at all when clean.
* Run `rust/nd-render/tests/quick_access_templates.rs`, which compiles `board.html` and `schematic.html`, to confirm both still compile.

**Done when.** Both pass.
Status: done 35ebe16f (combat and board/schematic save on hide; session detail passes null: its guard is about a live recording, which has no save function)

### P4-05 AI chat composer stays above the phone keyboard (S)
**Problem.**
* `static/css/ai-chat.css` ~388 makes `.ai-input-bar` `position: sticky; bottom: 0` at ≤768px.
* Nothing reads `window.visualViewport`; `grep -rln visualViewport static` finds only `text-format-toolbar.js`. The iOS keyboard covers the composer (mobile audit 4.8).

**Change.**
* New `static/js/keyboard-inset.js`:
  * a pure `keyboardInset(layoutHeight, vvHeight, vvOffsetTop)` returns `Math.max(0, Math.round(layoutHeight - vvHeight - vvOffsetTop))`;
  * the browser part listens to `visualViewport` `resize` and `scroll` and sets `document.documentElement.style.setProperty('--kb-inset', inset + 'px')`.
* In `ai-chat.css`, in the ≤768px block, change `bottom: 0;` of `.ai-input-bar` to `bottom: var(--kb-inset, 0px);`.
* Load the script in `assets/templates/ai_chat.html` with `asset_v`.

**Test.**
* Node `rust/nd-gateway/tests/keyboard_inset.js`: (800, 800, 0) gives 0; (800, 500, 0) gives 300; (800, 500, 50) gives 250; negative results clamp to 0.
* `rust/nd-render/tests/settings_anchors.rs` (it compiles `ai_chat.html`) still passes.

**Done when.** Both pass.
Status: done 3f95ac9b

---

## Phase 5: code health and refactors

Order: P5-01, P5-02 (safety nets) **before** P5-05 and P5-06 (moves). Then P5-03, P5-04, P5-07, P5-08 and P5-09 in any order.
Never rewrite logic during a move.

### P5-01 Whole-site crawl as GM and as player (M)
**Problem.** The deleted `scripts/python_free_crawl_all.py` and `tests/test_group_tables.py` caught pages that answer 500/501 or leak GM pages. Nothing replaces them.

**Change and test.** New `rust/nd-gateway/tests/page_crawl.rs` (uses `common`):
1. Seed world 1 with one entity, quest, session, fact, schematic and random table, using SQL inserts copied from other tests.
2. As GM:
   * `GET /` and collect every `href="(/[^"#?]*)` with `regex` (already a dependency) into a set;
   * also add the hrefs found on `/entities` (or the entity list page the nav links to) and on `/settings`;
   * skip `/logout`, `/static/`, `/uploads/`, `/admin/backup.zip`, `/export/` downloads, `/cartographer/studio` and any path containing `{`.
3. GET each path as GM. Collect failures where status ≥ 500 or the body contains `Not available here`.
4. Add a player. As the player, GET each path from the player's own `/` hrefs and collect the same failures.
   Also, for `["/settings", "/background-jobs", "/workbench", "/export"]`:
   * first assert `!nd_perm::allow::gate_allows(<player viewer>, "GET", path)`;
   * then assert the status is 403 or a redirect to `/login`.
5. Assert the failure list is empty and print it in the message.
   * If real pre-existing failures show up, fix trivial ones (a missing context key).
   * Otherwise add them to a `const KNOWN: &[&str]` in the test with a comment, and list them in this item's Status line.

**Done when.** The test passes and Status names any `KNOWN` entries.
Status: done 20d28028. KNOWN is empty. Deviations: the failure marker is `<h1>Not available here</h1>` (the export page prints the plain words in a template branch); /background-jobs, /workbench and /export pass the gate for a player (they are in the player-safe list), so the test asserts the page handler does not answer 200 (403, or 501 for /background-jobs and /export) instead of asserting the gate denies

### P5-02 Sign-in and session tests (S)
**Problem.** `auth.rs` (lockout, session version, logout, safe redirects) has only `rfc_vectors` unit tests. The Python tests that covered it were deleted.

**Test** (the item is the test). New `rust/nd-gateway/tests/auth_flow.rs` (uses `common`). Check:
* 8 wrong `POST /login` form posts (`email=gm@example.test&password=wrong`, `application/x-www-form-urlencoded`) give 400 each; the 9th, even with the right password, gives 429 with "Too many failed attempts";
* a different email is not locked;
* after `UPDATE users SET session_version = COALESCE(session_version,0) + 1 WHERE email='gm@example.test'`, `GET /api/ai/tasks` with the old cookie gives 401 "Session expired";
* `GET /logout` answers 303 to `/login` with a `session=null` Set-Cookie and `clear-site-data`;
* `nd_gateway::pages::safe_next_url` (already `pub`) maps `Some("//evil.example")`, `Some("/\\evil")` and `Some("https://evil")` to `"/"`, and keeps `Some("/quests/3")`.

**Done when.** The test passes.
Status: done d986bd89 (the lockout test uses its own user: every `common::start` signs the GM in, which clears the GM's lockout counter and races a parallel test); added `common::send_form`

### P5-03 Migrate existing tests to the harness, in batches (M)
**Problem.** The 33 copies of the setup described in P1-01.

**Change.**
* In batches of 5–6 files, replace the copied `Config`, `init_db`, login and request-helper code with `mod common;` and `common::start` / `common::send`.
* Keep every assertion unchanged.
* Files that need a different `rust_routes` or secret stay as they are; list them in Status.
* Batch order is alphabetical by file name. After each batch, run exactly those test files, then commit.

**Done when.** Every migrated file passes, and Status lists any not migrated.
Status: partly done. The first pass migrated 12 files (commits 8dd1c3b2, 655f4dfe, 64095152; calendar_moons, cartographer_playable, direct_interactions, entity_maps, entity_media_collect, entity_media_organize, long_io, long_io_settings, map_events, md_catalogue, pc_exports, schematic_interactions; deviation: cartographer_playable and direct_interactions no longer assert the status of their own `/api/login` call, the harness logs in). The second pass (e5f47f1d, 9f16241b, f33590d0, eab5be80, 6dbd7170; each batch's files ran green, no assertion touched) added `common::start_with(db_name, routes, secret_key)` (`start` is `start_with` with every route and the shared key) and migrated 23 more: chat_load, entity_map_ai, entity_save_flow, i18n, image_load_reapply, imagegen_hires, imagegen_modes, lora_upload, multilingual, qol_workflows, studio_audio, studio_capabilities, studio_export, studio_ops_jobs, translate_entity, workbench_agent_ask, world_workbench_agent, world_workbench, world_workbench_apply, world_workbench_media, media_rename_entity, thinking_effort, session_room. The reduced route sets and the key `k` are kept per file; a mock server built before the config was never a blocker (the test points the model at it after `start_with`); world_workbench's second, identical Config is the harness's `cfg`. Not migrated, because no gateway app is built there: map_private_panel (reads templates and scripts), qr (a pure matrix check), upgrade_snapshot (calls `init_db` repeatedly on one directory with a changing `ND_BUILD`, so it needs its own Config). A test that would assert the absence of a route group would need to keep `start_with` and its own list; none does. DONE for every file that builds an app.

### P5-04 One `truthy` and one `now_secs` (S)
**Problem.**
* `fn truthy(v: Option<&Value>) -> bool` is copied with an **identical body** in `ai_runners.rs`, `template_draft.rs`, `sheets.rs`, `map_layout.rs`, `devtools.rs` and `entity_media_text.rs`. The md5 of the body is `36de58c5…`, the same as `layout.rs`.
* Other copies differ: `edits.rs::py_truthy` treats an empty array as false, `boards.rs::truthy` returns `Option`, and `schedule.rs` has its own variant. Those are **not** the same function.
* 16 modules have their own `now()` or `now_secs()`.

**Change.**
1. New `rust/nd-gateway/src/util.rs` (`pub(crate) mod util;` in `lib.rs`) with `pub(crate) fn truthy` (body copied from `layout.rs` ~42) and `pub(crate) fn now_secs() -> u64` (`SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)`).
2. Find copies to replace with:
   `awk '/^fn truthy\(v: Option<&Value>\) -> bool/{p=1} p{print} p&&/^}/{exit}' <file> | md5sum`.
   Replace a local copy with `use crate::util::truthy;` **only** when its md5 equals that of `layout.rs`'s.
3. Do the same for `now`/`now_secs` copies whose body is byte-identical to the util one. Keep the local name with `use crate::util::now_secs as now;` where the file calls it `now`.

**Test.** `cargo build --release -p nd-gateway --bins`, then `tests/page_crawl.rs` (P5-01) and `tests/qol_workflows.rs`.

**Done when.** Green.
Status: done de04b935. Premise differed: the six "identical" copies delegate to `edits::py_truthy_pub` and are NOT the same as `layout.rs`'s body (md5 be89c97b, empty arrays differ), so `util::truthy` is that delegation (no behaviour change) and `layout.rs` keeps its own. `now_secs`: replaced the byte-identical u64 copies in auth.rs, startup.rs (`unix_now`) and lore_forge/routes.rs; the others differ in type or are public

### P5-05 Split `edits.rs` into submodules, mechanically (L, 8 commits)
**Problem.** `rust/nd-gateway/src/edits.rs` has 20,825 lines in 57 sections marked `// ── <name> ──`. Its route tables (`ROUTES`, `PUT_ROUTES`, `view_route`, `slug_route`) and `fn run` are at the top.

**Method (the same for every step).** Rust 2018 lets `src/edits.rs` declare `mod quests;` with the file at `src/edits/quests.rs`. For each section moved:
1. Cut from its `// ── <name>` marker line up to, but not including, the next `// ── ` marker.
   Find markers with `grep -n "^// ── " rust/nd-gateway/src/edits.rs`; line numbers change after every move, so always search again.
2. Paste into `src/edits/<file>.rs`. The file starts with `//! <the marker's text>` and `use super::*;`.
3. In the new file, every top-level `fn`, `struct`, `enum`, `const`, `static` or `type` that was private becomes `pub(super)`. Items already `pub`/`pub(crate)` stay as they are.
   Any `#[cfg(test)] mod …` inside the moved range moves with it, unchanged.
4. In `edits.rs`, where the section was, write `mod <file>;` and `pub use <file>::*;`.
   If the compiler refuses the glob re-export, use `use <file>::*;` plus an explicit `pub use <file>::{…};` for the items that were `pub` or `pub(crate)`.
5. Build: `cargo build --release -p nd-gateway --bins`. Fix only visibility or import errors. Never change a function body.

**Steps (one commit each). Build, then run `tests/page_crawl.rs` plus the named test file:**
* **A.** `quests.rs`, `facts.rs`, `tables.rs` ("random tables"), `calendar.rs` ("calendar (app/routers/calendar.py)"), `boards.rs` ("investigation boards"). Test: `calendar_moons`.
* **B.** `sessions.rs` (both "sessions" sections, in that order), `entity_links.rs`, `groups.rs` ("player groups"), `board_gen.rs` ("the two deterministic board generators"). Test: `session_room`.
* **C.** `parties.rs`, `characters.rs` (the "characters (app/routers/characters.py…" section). Test: `pc_exports`.
* **D.** `calendar_settings.rs`, `media_libraries.rs`, `albums.rs`, `session_media.rs`, `upload_parts.rs` (the "uploads: chunked parts", "video uploads", "gallery uploads" and "picture inputs of ordinary forms" sections, in order). Test: `entity_media_collect`.
* **E.** `entity_admin.rs` ("entity folders, templates and image", "races and professions"), `saved_layouts.rs`, `chat_projects.rs`, `world_admin.rs` (sections from "the home page's content" through "AI instructions" and "the bundled race / profession catalogs", in order). Test: `qol_workflows`.
* **F.** `markup.rs` ("marking up the read view"), `image_maps.rs`, `media_rename.rs` ("the AI renamer's apply / undo"), `toolbar_uploads.rs`, `char_share.rs`, `abilities.rs` ("ability cards", "spending XP", "custom-sheet resource tracks"), `spotlight.rs`. Test: `media_rename_entity`.
* **G.** `combat.rs`, `cartographer_play.rs`, `display.rs` ("the second screen"), `schematic_player.rs` ("schematic maps, the players' moves"). Test: `schematic_interactions`.
* **H.** `hub.rs` (the three "character hub" sections and "the GM cockpit's saved workspace", in order), `player_cockpit.rs`, `player_scene.rs`, `sheet_page.rs`, `ai_attach.rs`, `settings_saves.rs`, `props.rs`, `entity_media.rs`. Test: `entity_maps`.

The final `#[cfg(test)]` module at the end of `edits.rs` (~20753) stays in `edits.rs`. If it fails to find a moved name, add a `use super::<file>::*;` inside it.

**Done when.** Every step built and passed its tests. `edits.rs` is under 1,500 lines.
Status: done: A a5e46703, B cc4fe7a9, C affcef3c, D 2016336b, E 2e1f3756, F e89f5605, G a8f550fe, H db0556e6. edits.rs is 1,014 lines (39 files in edits/). Each step built with 0 warnings and ran page_crawl plus the named test (A calendar_moons, B session_room, C pc_exports, D entity_media_collect and lora_upload, E qol_workflows and entity_save_flow, F media_rename_entity, G schematic_interactions, H entity_maps); the unit tests of the moved sections ran with `--lib edits`. Mechanical additions beyond the plan, all visibility or path only: struct fields and non-trait `impl` methods became `pub(super)`; `#[macro_use]` on `mod characters` (it defines `body_int!`); one `include_str!` path got a leading `../`; the parent uses a private `use x::*;` where a module has no `pub` item (a `pub use` glob would warn), `pub(crate) use` or `pub use` otherwise

### P5-06 Split `ai.rs` the same way (L, 4 commits)
**Problem.** `rust/nd-gateway/src/ai.rs` has 6,481 lines.

**Method.** The same as P5-05, with files under `src/ai/`.

**Steps (one commit each):**
* **A.** `ai/legacy.rs`: from `async fn legacy_http_json` (~369) through the end of `legacy_imagegen_read` (just before `pub(crate) async fn resolve_model`). Test: `chat_load`.
* **B.** `ai/imagegen.rs`: from the marker `// ── image generation jobs on Unsloth Studio` to just before `// ── AI video generation`. Test: `imagegen_modes`, `imagegen_hires`, `image_load_reapply`.
* **C.** `ai/video.rs`: from `// ── AI video generation` to just before `// ── the blocking recap / facts routes`. Test: `studio_audio`.
* **D.** `ai/recap_jobs.rs`: from `// ── the Session Log recap` to just before `// ── image generation jobs`. Test: `long_io`, `thinking_effort`.

**Done when.** All steps pass. `ai.rs` is under 3,000 lines.
Status: done: A 7c449e51, B b9ecade5, C 53662308, D c6abdc3e, plus an extra step E 10b2e731 (the blocking recap / facts routes to ai/recap_routes.rs) because the four planned steps left ai.rs at 3,677 lines; now 2,277. Tests per step: A chat_load, B imagegen_modes + imagegen_hires + image_load_reapply, C studio_audio, D long_io + thinking_effort, E long_io + studio_audio + thinking_effort; page_crawl each time; `--lib ai` (23 unit tests) passes. Step D's last section is cut at `mod imagegen;` by an explicit line range: a section runs to the next marker, and after steps B and C the next marker would have swallowed the module declarations

### P5-07 Warning sweep (M)
**Problem.** `cargo build` reports about 70 warnings in the `nd-gateway` library. Warnings hide new mistakes.

**Change.**
1. Run `cd rust && cargo build --release -p nd-gateway --lib 2>&1 | grep -E '^warning' | sort | uniq -c | sort -rn` and write the counts in Status.
2. Fix one category per commit:
   * unused imports: remove;
   * unused variables: remove the binding, or prefix it with `_` when it is a destructured part needed for the shape;
   * `dead_code`: delete the item only if `grep -rnw` finds no other use in `rust/` (including tests); if it is used only by tests, move it into the `#[cfg(test)]` module;
   * `unused_mut`: remove `mut`;
   * unused `Result`: `let _ =`, no behaviour change.
3. Never change a public item's signature. Never add `#[allow(...)]` to silence a warning.

**Test.** Build plus `tests/page_crawl.rs` after each commit.

**Done when.** The library builds with 0 warnings, or Status lists the ones left with a reason.
Status: done 3e779372. Baseline 63 warnings (12 unused mut, 6+1 value never read, ~35 unused variables, 4 unreachable patterns, 6 unused imports, 3 dead items, 1 noop clone); now 0 in the library. One commit instead of one per category (the edits touch the same files); no `allow`; the dead `exact_rev` copy in edits.rs, `Proxy::send_file`, `Gate.url` and `StoredEvent.script` are removed. Tests: page_crawl, qol_workflows, search_gm_sections, map_events, auth_flow

### P5-08 Fix docs that contradict the code (S)
**Problem.**
* `AGENTS.md` opens with "nd-world is a self-hosted FastAPI + SQLAlchemy (SQLite) + Jinja2 GM toolkit".
* The root `IMPROVEMENT_PLAN.md` is a Python-era Docker/pytest plan.
* `docs/API_REFERENCE.md`:
  * its intro cites `app/main.py` and `tests/test_api_reference_docs.py`;
  * it says *every* AI route can run in the background with `X-ND-Background`, while only `ai::ai_assist` and `ai::sync_ai` do.
* `docs/FORK_STATUS.md`:
  * line ~139 still lists "make the Python-free image the default" as open (done in `8821548a`);
  * it names many `tests/test_*.py` files that were deleted;
  * it names `rust/nd-gateway/tests/route_probe.rs`, which does not exist.
* `rust/nd-gateway/Cargo.toml` `description` says it "passes everything else to the Python app".

**Change.**
* `AGENTS.md`: replace the first paragraph with two sentences saying nd-world is a Rust application (`rust/nd-gateway`, `nd-render`, `nd-perm`) and that `CLAUDE.md` holds the rules. Keep the rest.
* `git mv IMPROVEMENT_PLAN.md docs/archive/IMPROVEMENT_PLAN_PYTHON_ERA.md` and add a first line: "Archived: written for the retired Python app; see docs/IMPROVEMENT_PLAN.md."
* `docs/API_REFERENCE.md`:
  * change the intro sentences to say the routes are served by the Rust gateway, and that the route list is historical;
  * in the background section, add: "In the Rust gateway only `/api/ai/assist` (text operations) and the recap/facts routes of `ai::sync_ai` answer 202; other AI routes ignore the header and answer inline."
* `docs/FORK_STATUS.md`:
  * tick line ~139 with "(done: `8821548a`)";
  * under the title, add one line: "Python test files named below (`tests/test_*.py`) were deleted in `8821548a`; the Rust tests are in `rust/nd-gateway/tests/`.";
  * replace the `route_probe.rs` command with "(the probe test was not kept)".
* `Cargo.toml`: description "nd-world gateway: the whole Rust application (pages, APIs, AI jobs, uploads)".

**Test.** None needed (docs only). `cargo build` still succeeds after the `Cargo.toml` edit.

**Done when.** Committed.
Status: done ef8415d3

### P5-09 Move `base.html`'s static inline scripts into files (M)
**Problem.**
* `assets/templates/base.html` has about 12 KB of inline JavaScript that is sent with every page: blocks starting at ~96 (embed links), ~274 and ~309–548.
* Inline scripts make a future Content-Security-Policy impossible (owner decision) and cannot be cached.

**Change.**
* For each inline `<script>` block in `base.html` that contains no `{{` and no `{%`, move its body unchanged into `static/js/nd-base-<purpose>.js` and replace it with `<script src="/static/js/nd-base-<purpose>.js?v={{ asset_v('js/nd-base-<purpose>.js') }}"></script>` at the same position.
  * Use the same `defer` (none) and the same order.
  * Name `<purpose>` from the block's first comment, e.g. `embed-links`.
* Blocks with Jinja stay inline.

**Test.**
* New `rust/nd-render/tests/base_inline_scripts.rs`: `base.html` compiles, and every `<script>` without `src=` in its source contains `{{` or `{%`, or is shorter than 300 characters.
* Run `tests/page_crawl.rs` and `tests/harness_smoke.rs`.

**Done when.** Both pass.
Status: done 8ce5889c (moved 3 blocks: theme, embed-links, lightbox-open; the 12 KB block at ~309 contains Jinja and stays inline; `nd-base-lightbox.js` already existed, so the inline opener is `nd-base-lightbox-open.js`)

---

## 3. Checkpoints for the owner

* After **P1-02**: set Hero banner → "Every page" on a test world and click through a few pages.
* After **P1-05**: in AI Chat, ask for a long answer and press Esc. Studio's log or GPU load should stop within a few seconds. Leave a chat open with Studio stopped and check that an error appears after 15 minutes (or set `AI_STREAM_IDLE_SECONDS=60` to test faster).
* After **P1-07**: open the Map Maker (`/cartographer`), a floated panel (⇱), the TV/second-screen view and a character share link, and confirm all still display.
* After **P1-08**: if a reverse proxy is in front, set `ND_GATEWAY_TRUST_PROXY=1` and try 8 wrong passwords from a phone; the desktop must still sign in.
* After **P1-10** and **P1-11**: read `docker logs` for `nd-gateway: config:` lines and, over about a week of normal play, for `CSRF-ORIGIN would refuse` lines.
  None from your own browser means `ND_CSRF_ORIGIN_CHECK=enforce` is safe (owner decision below).
* After **P2-01** and **P4-01**: on the Export page, press "Snapshot now", then look at the snapshot folder on TrueNAS.
* After **P2-02**: after the next image update, check `/data/pre-upgrade/` holds one snapshot.
* After **P3-02** and **P3-03**: ask the Workbench something only found deep in a long rules document. The answer should now cite it.
* After **P4-03**: open an old session whose date is not `YYYY-MM-DD` and check it still shows and saves.
* After **P4-04** and **P4-05**: on an iPhone, start editing a combat, lock the phone, unlock it; then type in AI Chat with the keyboard open.
* After each **P5-05** and **P5-06** step: a quick click-through of the pages that step names. The moves change no behaviour; this is only a smoke check.

## 4. Owner decisions and out of scope (do not execute without the owner)

1. **Turn on scheduled snapshots by default.** Set `ND_BACKUP_DIR=/data/backups` (and `ND_BACKUP_KEEP`) in `truenas-compose.yml` and `docker-compose.yml`. Today a default install keeps none.
   This is the single most valuable setting change. Snapshots contain password hashes, TOTP secrets and the Studio key, so the folder must be as private as `/data`.
2. **Enforce the CSRF origin check** (`ND_CSRF_ORIGIN_CHECK=enforce`) after a clean log period (P1-11).
   It breaks POSTs if a reverse proxy rewrites `Host` without setting `X-Forwarded-Host` and `ND_GATEWAY_TRUST_PROXY=1`.
3. **Dockerfile changes**:
   * `HEALTHCHECK CMD ["/usr/local/bin/nd-gateway","--healthcheck"]` (after P2-04);
   * run as a non-root `USER` (needs ownership of the `/data` volume on TrueNAS);
   * pin `rust:1-slim`, `node:22-slim` and `debian:stable-slim` by digest, as `mwader/static-ffmpeg` already is.
4. **CI (`.github/workflows/tests.yml`)**:
   * it runs the full debug `cargo test --locked` on every push to every branch;
   * options: `--release` with a shared cache, `cargo clippy -- -D warnings` after P5-07, path filters that skip the Rust job for template-only changes.
5. **`COOKIE_SECURE=true`** when the site is reached over https. The compose default is `false`.
6. **A Content-Security-Policy header**: only after P5-09, and with a report-only period. Many templates still use inline `on*=` handlers.
7. **Uploads are readable by any signed-in user who knows the URL** (`upload_files::decide`), including pictures of GM-only entities. File names are random (128-bit), which limits the risk.
   Per-file permissions are a product change with a performance cost on every picture.
8. **Group scoping** for session plans, random tables, pages and media (listed as "Not separated yet" in `docs/FORK_STATUS.md`). Players would see different content.
9. **Player-facing Workbench evidence / RAG** (open item in `docs/FORK_STATUS.md`).
10. **Semantic retrieval**: rank chat and Workbench passages with Studio's `/v1/embeddings` (already used by `knowledge.rs`). It needs an embedding model loaded beside the chat model on a 16 GB GPU.
11. **Remove legacy back ends**: SwarmUI/ComfyUI/Ollama code paths such as `ai::legacy_imagegen_read`, `ai::legacy_http_json` and `knowledge.rs`'s pull. `CLAUDE.md` says the image ships none of them.
    Also retire the hybrid-proxy remnants: `proxy.rs`'s forwarding, `ND_RUST_ROUTES` with its `"login"` default, and `ND_PYTHON_FREE`. Each "None = Python's" decline in the code becomes a plain error.
12. **TOTP replay protection**: remember the last accepted time step per user. A code then cannot be reused within 30 s; users would notice if they retype one.
    Lockout counters that survive a restart are a related, smaller change.
13. **`X-Frame-Options` exceptions**: if any page is meant to be embedded by another site (e.g. a stream overlay), it needs an exception after P1-07.
14. **A PWA manifest and icon**: a product/visual decision; there is no app icon in `static/` today.
15. **`CLAUDE.md`** still says "Python 3.13 matches the CI", but CI has no Python. Only the owner edits `CLAUDE.md`.
16. **Dependencies**: `zip` is pulled in twice (v2 and v9, `Cargo.toml`). Merging them touches the backup and restore code paths and needs the owner's real backup to verify.
17. **Python helper scripts** in `scripts/` (`bench_*.py`, `phone_audit.py`, `perf_smoke.py`, `smoke_unsloth_live.py`): keep them as external tools, port them, or delete them.
