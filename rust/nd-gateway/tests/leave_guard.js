const test = require("node:test");
const assert = require("node:assert");

function load() {
  const listeners = {};
  const docListeners = {};
  global.window = global;
  global.addEventListener = (n, f) => { (listeners[n] = listeners[n] || []).push(f); };
  global.document = {
    visibilityState: "visible",
    addEventListener: (n, f) => { (docListeners[n] = docListeners[n] || []).push(f); },
  };
  delete require.cache[require.resolve("../../../static/js/nd-leave-guard.js")];
  const mod = require("../../../static/js/nd-leave-guard.js");
  return { mod, listeners, docListeners };
}

test("shouldWarn truth table", () => {
  const { mod } = load();
  assert.strictEqual(mod.shouldWarn(true, true), true);
  assert.strictEqual(mod.shouldWarn(true, false), false);
  assert.strictEqual(mod.shouldWarn(false, true), false);
  assert.strictEqual(mod.shouldWarn(false, false), false);
});

test("pagehide calls onHide once when dirty", () => {
  const { mod, listeners } = load();
  let n = 0;
  mod.ndLeaveGuard(() => true, () => { n++; });
  listeners.pagehide.forEach((f) => f());
  assert.strictEqual(n, 1);
});

test("pagehide does nothing when clean", () => {
  const { mod, listeners } = load();
  let n = 0;
  mod.ndLeaveGuard(() => false, () => { n++; });
  listeners.pagehide.forEach((f) => f());
  assert.strictEqual(n, 0);
});

test("visibilitychange to hidden saves, to visible does not", () => {
  const { mod, docListeners } = load();
  let n = 0;
  mod.ndLeaveGuard(() => true, () => { n++; });
  docListeners.visibilitychange.forEach((f) => f());
  assert.strictEqual(n, 0);
  global.document.visibilityState = "hidden";
  docListeners.visibilitychange.forEach((f) => f());
  assert.strictEqual(n, 1);
});

test("beforeunload prevents unload only when dirty; null onHide registers no hide handlers", () => {
  const { mod, listeners } = load();
  let dirty = true;
  mod.ndLeaveGuard(() => dirty, null);
  assert.strictEqual(listeners.pagehide, undefined);
  let prevented = 0;
  listeners.beforeunload[0]({ preventDefault() { prevented++; } });
  assert.strictEqual(prevented, 1);
  dirty = false;
  listeners.beforeunload[0]({ preventDefault() { prevented++; } });
  assert.strictEqual(prevented, 1);
});
