"use strict";
// Browser-local recall for Workbench project inputs. Project prompts stay out
// of the server until the user explicitly runs a job.
(function (root) {
  const PREFIX = "wb_agent_goal:";
  function key(userId, projectId) {
    const user = String(userId || "").trim();
    const project = String(projectId || "").trim();
    return user && project ? PREFIX + user + ":" + project : "";
  }
  function read(storage, userId, projectId) {
    if (!storage) return "";
    try { return (storage.getItem(key(userId, projectId)) || "").slice(0, 4000); }
    catch (e) { return ""; }
  }
  function save(storage, userId, projectId, goal) {
    const k = key(userId, projectId);
    if (!storage || !k) return "";
    const text = String(goal || "").trim().slice(0, 4000);
    try {
      if (text) storage.setItem(k, text);
      else storage.removeItem(k);
    } catch (e) { return ""; }
    return text;
  }
  function clear(storage, userId, projectId) {
    try {
      if (storage && key(userId, projectId)) storage.removeItem(key(userId, projectId));
    } catch (e) { /* browser storage is optional */ }
  }
  const api = { key, read, save, clear };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbInputMemory = api;
})(typeof window !== "undefined" ? window : globalThis);
