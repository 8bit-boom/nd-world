"use strict";
// Next-step hints for Unsloth Studio failures. The messages come from nd-world's studio.rs (Failure), the Settings save and Studio's own
// `detail`; this turns the known ones into "what to do" plus a link to the Settings spot that fixes it. Pure; unknown messages give null.
(function (root) {
  const RULES = [
    { re: /rejected the (saved )?api key|invalid or expired api key|\b401\b|unauthori[sz]ed/i, text: "Studio does not accept the saved API key.", href: "/settings?tab=system#llm-api-key", label: "Paste a new key" },
    { re: /studio unreachable|failed to fetch|networkerror|connecterror|timed? ?out|econnrefused/i, text: "Studio did not answer. Check that it is running and that the Studio URL is right.", href: "/settings?tab=system#studio-server", label: "Studio settings" },
    { re: /no (chat )?model is loaded|not loaded|load a model/i, text: "No model is loaded in Studio.", href: "/settings?tab=system#cl-card", label: "Load a chat model" },
    { re: /doesn't provide|does not provide|update studio/i, text: "This Studio build lacks that feature.", href: "/settings?tab=system#studio-caps-btn", label: "What can Studio do?" },
    { re: /out of memory|\boom\b|cuda error|not enough (v)?ram/i, text: "The GPU ran out of memory. A smaller context or a q8_0 KV cache frees room.", href: "/settings?tab=system#cl-card", label: "Chat model memory" }
  ];
  function hint(message) {
    const m = String(message == null ? "" : message);
    for (const r of RULES) if (r.re.test(m)) return { text: r.text, href: r.href, label: r.label };
    return null;
  }
  function esc(s) {
    return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;").replace(/'/g, "&#39;");
  }
  // the message, escaped, and when a hint matches " — <a href>label</a>"
  function html(message) {
    const h = hint(message);
    const base = esc(message == null ? "" : message);
    return h ? base + " — " + esc(h.text) + ' <a href="' + esc(h.href) + '">' + esc(h.label) + "</a>" : base;
  }
  const api = { hint, html };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndStudioHint = api;
})(typeof window !== "undefined" ? window : globalThis);
