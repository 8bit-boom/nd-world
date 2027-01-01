"use strict";
// scripts/ci-scope.sh (which jobs a branch needs) and scripts/cloud-test.ps1 (the PC's launcher, against a stand-in gh and git).
const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { spawnSync } = require("node:child_process");

const root = path.join(__dirname, "../../..");
const posix = process.platform !== "win32";
const pwsh = posix && spawnSync("pwsh", ["-v"]).status === 0;

const scope = (files, event = "push", ref = "refs/heads/topic") =>
  spawnSync("sh", [path.join(root, "scripts/ci-scope.sh"), event, ref, "--files"], { input: files.join("\n"), encoding: "utf8" }).stdout.trim();

test("only Node tests and documents skip the Rust jobs", { skip: !posix }, () => {
  assert.strictEqual(scope(["rust/nd-gateway/tests/wb_x.test.js", "rust/nd-gateway/tests/browser/a.test.js", "docs/A.md", "README.md"]), "rust=false");
  for (const f of ["rust/nd-gateway/src/ai.rs", "rust/nd-gateway/tests/ai.rs", "rust/Cargo.lock", "static/js/a.js", "assets/templates/a.html", "docs/WORLD_THEMES.md",
    "docs/world-theme-worm.json", ".github/workflows/tests.yml", "scripts/ci-scope.sh", "Dockerfile", "something-new"]) {
    assert.strictEqual(scope(["docs/A.md", f]), "rust=true", f);
  }
});

test("main, pull requests, manual runs and an empty list get everything", { skip: !posix }, () => {
  assert.strictEqual(scope(["docs/A.md"], "push", "refs/heads/main"), "rust=true");
  assert.strictEqual(scope(["docs/A.md"], "pull_request", "refs/pull/1/merge"), "rust=true");
  assert.strictEqual(scope(["docs/A.md"], "workflow_dispatch"), "rust=true");
  assert.strictEqual(scope([]), "rust=true");
});

/** Run the launcher with a `gh` that records what it is asked and reports one new run after the dispatch */
function launch(args, { watch = 0, auth = 0 } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "nd-cloud-"));
  const log = path.join(dir, "calls");
  const put = (name, body) => fs.writeFileSync(path.join(dir, name), "#!/bin/sh\n" + body, { mode: 0o755 });
  put("git", `case "$*" in "branch --show-current") echo topic ;; "rev-parse HEAD") echo 1111111111aaaaaaaaaa ;; esac\n`);
  put("gh", `echo "$*" >> "${log}"
case "$1 $2" in
  "auth status") exit ${auth} ;;
  "api "*) echo 1111111111aaaaaaaaaa ;;
  "run list") if grep -q "^workflow run" "${log}"; then echo '[{"databaseId":7,"url":"https://x/runs/7"},{"databaseId":3,"url":"https://x/runs/3"}]'; else echo '[{"databaseId":3,"url":"https://x/runs/3"}]'; fi ;;
  "run watch") exit ${watch} ;;
esac\n`);
  const out = spawnSync("pwsh", ["-NoProfile", "-File", path.join(root, "scripts/cloud-test.ps1"), ...args], { cwd: dir, encoding: "utf8", env: { ...process.env, PATH: `${dir}:${process.env.PATH}` } });
  const calls = fs.existsSync(log) ? fs.readFileSync(log, "utf8") : "";
  const left = fs.readdirSync(dir).filter((f) => !["git", "gh", "calls"].includes(f));
  fs.rmSync(dir, { recursive: true, force: true });
  return { status: out.status, text: out.stdout + out.stderr, calls, left };
}

test("cloud-test.ps1 starts the run for the branch, watches the new one and reports it", { skip: !pwsh }, () => {
  const r = launch([]);
  assert.strictEqual(r.status, 0, r.text);
  assert.match(r.calls, /workflow run tests\.yml --ref topic/);
  assert.match(r.calls, /run watch 7 --exit-status/);
  assert.match(r.text, /PASSED: https:\/\/x\/runs\/7/);
  assert.deepStrictEqual(r.left, [], "nothing is built or left behind");
});

test("cloud-test.ps1 passes a failure on and stops when gh is not signed in", { skip: !pwsh }, () => {
  const failed = launch(["-Ref", "other"], { watch: 1 });
  assert.strictEqual(failed.status, 1, failed.text);
  assert.match(failed.calls, /--ref other/);
  const signedOut = launch([], { auth: 1 });
  assert.strictEqual(signedOut.status, 1);
  assert.match(signedOut.text, /gh auth login/);
  assert.doesNotMatch(signedOut.calls, /workflow run/);
});
