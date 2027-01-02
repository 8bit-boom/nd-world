"use strict";
// A small per-project loader for panels that are not on screen yet.
(function (root) {
  function create(loaders, projectId) {
    const loaded = new Set();
    const pending = new Map();
    // the newest load of each panel: what it drew stays current after it has finished, so its buttons can redraw it
    const latest = new Map();
    let generation = 0;

    function reset() {
      generation++;
      loaded.clear();
      pending.clear();
      latest.clear();
    }

    function invalidate(panel) {
      const pid = projectId();
      loaded.delete(pid + ":" + panel);
      pending.delete(pid + ":" + panel);
    }

    async function load(panel, force) {
      const loader = loaders[panel];
      const pid = projectId();
      if (!pid || !loader) return true;
      const key = pid + ":" + panel;
      if (pending.has(key)) return pending.get(key);
      if (force) invalidate(panel);
      if (loaded.has(key)) return true;
      const runAt = generation;
      const task = Promise.resolve().then(() => loader(pid, () => generation === runAt && projectId() === pid && latest.get(key) === task)).then((ok) => {
        if (generation === runAt && projectId() === pid && pending.get(key) === task && ok !== false) loaded.add(key);
        return ok !== false;
      }).finally(() => {
        if (pending.get(key) === task) pending.delete(key);
      });
      pending.set(key, task);
      latest.set(key, task);
      return task;
    }

    return { load, invalidate, reset };
  }

  const api = { create };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbData = api;
})(typeof window !== "undefined" ? window : globalThis);
