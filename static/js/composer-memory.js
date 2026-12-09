"use strict";
// Browser-local memory for the chat composers (AI Chat, Workbench): an unsent draft survives a reload, and the last question can be recalled.
// Drafts stay in this browser; nothing is sent to the server before the user sends it.
(function (root) {
  const MAX = 8000;
  function key(scope, userId, extra) {
    const user = String(userId || "").trim();
    if (!user) return "";
    return "nd_draft:" + String(scope || "") + ":" + user + (extra ? ":" + String(extra) : "");
  }
  function read(storage, k) {
    if (!storage || !k) return "";
    try { return (storage.getItem(k) || "").slice(0, MAX); } catch (e) { return ""; }
  }
  function save(storage, k, text) {
    if (!storage || !k) return "";
    const t = String(text || "").trim().slice(0, MAX);
    try {
      if (t) storage.setItem(k, t);
      else storage.removeItem(k);
    } catch (e) { return ""; }
    return t;
  }
  function clear(storage, k) {
    try { if (storage && k) storage.removeItem(k); } catch (e) { /* browser storage is optional */ }
  }
  // the text of the last user message that has a string content (attachment-only turns are skipped)
  function lastUser(messages) {
    if (!Array.isArray(messages)) return "";
    for (let i = messages.length - 1; i >= 0; i--) {
      const m = messages[i];
      if (m && m.role === "user" && typeof m.content === "string" && m.content) return m.content;
    }
    return "";
  }
  const api = { key, read, save, clear, lastUser };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndComposer = api;
})(typeof window !== "undefined" ? window : globalThis);
