"use strict";
// Finds a Studio operation that is still running (GGUF export, audio run, chat-model load) among the ones
// GET /api/ai/unsloth/{export,audio,chat}/op lists, so a reloaded page can follow it again. Pure.
(function (root) {
  const RUNNING = ["running", "loading_checkpoint", "exporting"];
  function running(ops, kind) {
    const list = Array.isArray(ops) ? ops : (ops && Array.isArray(ops.ops) ? ops.ops : []);
    let best = null;
    for (const o of list) {
      if (!o || typeof o !== "object" || !RUNNING.includes(o.state)) continue;
      const k = o.kind || "export";
      if (k !== kind) continue;
      if (!best || (Number(o.started_at) || 0) > (Number(best.started_at) || 0)) best = o;
    }
    return best;
  }
  const api = { running };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndStudioOps = api;
})(typeof window !== "undefined" ? window : globalThis);
