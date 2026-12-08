"use strict";
// The Workbench's prompt budget: how many tokens of the model's window go to evidence, to the conversation so far and to the answer, and what happens to
// older turns that no longer fit (they are condensed into a few lines, not silently dropped). Pure functions: the page and the node tests share them.
(function (root) {
  // share of the window given to evidence by effort tier; the rest is the conversation, the thinking and the answer
  const SHARE = { off: 0.15, low: 0.25, medium: 0.35, high: 0.45 };
  const MIN_WINDOW = 8192;

  // ~4 characters per token (about 2 for text that is mostly not Latin letters): the same rule the server uses
  function estimate(text) {
    const t = String(text || "");
    if (!t) return 0;
    const head = t.slice(0, 4000);
    const odd = (head.match(/[^\x00-\x7F]/g) || []).length;
    return Math.ceil(t.length / (odd / head.length > 0.3 ? 2 : 4));
  }

  // window: tokens the model really runs with (0/unknown = keep the old fixed behaviour)
  function plan(windowTokens, tier) {
    const w = Number(windowTokens) || 0;
    if (w < MIN_WINDOW) return { dynamic: false };
    const share = SHARE[tier] != null ? SHARE[tier] : SHARE.low;
    return {
      dynamic: true,
      window: w,
      evidenceTokens: Math.min(Math.round(w * share), 60000),
      historyTokens: Math.round(w * 0.25),
      perSource: w >= 32768 ? 3 : 2,
    };
  }

  const clip = (s, n) => { s = String(s || "").replace(/\s+/g, " ").trim(); return s.length > n ? s.slice(0, n - 1) + "…" : s; };

  // The newest messages that fit `budgetTokens`, at least the last two, and a short digest of what was left out (questions asked and the first lines of the answers)
  function fitHistory(msgs, budgetTokens, maxMessages) {
    const list = msgs.slice();
    const kept = [];
    let used = 0;
    for (let i = list.length - 1; i >= 0; i--) {
      const cost = estimate(list[i].content) + 8;
      if (kept.length >= 2 && (used + cost > budgetTokens || kept.length >= (maxMessages || 60))) break;
      kept.unshift(list[i]);
      used += cost;
    }
    const dropped = list.slice(0, list.length - kept.length);
    let digest = "";
    if (dropped.length) {
      digest = dropped.map((m) => (m.role === "user" ? "Q: " : "A: ") + clip(m.content, m.role === "user" ? 240 : 320)).join("\n");
      // the digest itself stays small: the newest lines of it win
      while (estimate(digest) > Math.max(300, Math.round(budgetTokens * 0.2)) && digest.includes("\n")) digest = digest.slice(digest.indexOf("\n") + 1);
    }
    return { kept, digest, used, dropped: dropped.length };
  }

  const api = { plan, fitHistory, estimate, SHARE };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbBudget = api;
})(typeof window !== "undefined" ? window : globalThis);
