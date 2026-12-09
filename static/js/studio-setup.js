"use strict";
// "Connect Studio" checklist for Settings → System: which of the first-connection steps are done. Pure; takes what the page already fetches
// (auth-status, the AI status, the Studio prefs) and never throws on missing pieces.
(function (root) {
  function steps(auth, status, prefs) {
    const a = auth || {}, s = status || {};
    void prefs;
    const key = !!a.configured;
    const accepted = key && !a.key_failed;
    const answering = s.status === "ok";
    const chat = answering && Array.isArray(s.loaded_models) && s.loaded_models.length > 0;
    return [
      { id: "key", ok: key, text: "API key saved", href: "#llm-api-key" },
      { id: "accepted", ok: accepted, text: "Studio accepts the key", href: "#llm-api-key" },
      { id: "answering", ok: answering, text: "Studio answers", href: "#studio-server" },
      { id: "chat_model", ok: chat, text: "A chat model is loaded", href: "#cl-card" }
    ];
  }
  function allDone(list) {
    return Array.isArray(list) && list.length > 0 && list.every((x) => x && x.ok);
  }
  const api = { steps, allDone };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndStudioSetup = api;
})(typeof window !== "undefined" ? window : globalThis);
