"use strict";
// The Export card's words and payloads, apart from the DOM (docs/IMPORT_PLAN.md EX-06).
// Pure: the node tests in rust/nd-gateway/tests/archive_export_core.js run the same functions the page calls.
(function (root) {
  // The warning every GM copy carries (the server sends the same text; this is the page's fallback).
  var GM_COPY_WARNING = "This copy contains GM-only text and hidden entities. Do not share it with players \u2014 choose Player copy for that.";
  var INCLUDE_KEYS = ["pictures", "notes", "clips", "summary", "transcripts", "theme"];

  function ids(text) {
    return String(text == null ? "" : text).split(/[,\s]+/).map(function (x) { return parseInt(x, 10); }).filter(function (n) { return n > 0; });
  }

  // `form` = {what, kind, folder, tag, campaign_id, ids, layout, audience, include:{...}} -> the body of /api/archive-export[/estimate]
  function selectionPayload(form) {
    var f = form || {};
    var sel = {};
    var what = f.what || "all";
    if (what === "kind" && f.kind) { sel.kind = String(f.kind); }
    if (what === "folder" && String(f.folder || "").trim()) { sel.folder = String(f.folder).trim(); if (f.kind) { sel.kind = String(f.kind); } }
    if (what === "tag" && String(f.tag || "").trim()) { sel.tag = String(f.tag).trim(); }
    if (what === "campaign" && parseInt(f.campaign_id, 10) > 0) { sel.campaign_id = parseInt(f.campaign_id, 10); }
    if (what === "ids") { sel.ids = Array.isArray(f.ids) ? f.ids.slice() : ids(f.ids); }
    var include = {};
    INCLUDE_KEYS.forEach(function (k) { include[k] = !!(f.include && f.include[k]); });
    var out = { audience: f.audience === "players" ? "players" : "gm", layout: f.layout || "vault", selection: sel, include: include };
    if (f.background) { out.background = true; }
    return out;
  }

  function warningFor(audience) { return audience === "players" ? "" : GM_COPY_WARNING; }

  function sizeText(n) {
    n = Number(n) || 0;
    if (n < 1024) { return n + " B"; }
    if (n < 1048576) { return Math.round(n / 1024) + " KB"; }
    return (n / 1048576).toFixed(1) + " MB";
  }

  // "12 entities, 3 pictures, about 1.2 MB"
  function estimateText(est) {
    if (!est || !est.counts) { return ""; }
    var c = est.counts;
    var parts = [(c.entities || 0) + (c.entities === 1 ? " entity" : " entities")];
    if (c.pictures) { parts.push(c.pictures + (c.pictures === 1 ? " picture" : " pictures")); }
    if (c.clips) { parts.push(c.clips + (c.clips === 1 ? " clip" : " clips")); }
    if (c.notes) { parts.push(c.notes + (c.notes === 1 ? " note" : " notes")); }
    var s = parts.join(", ") + ", about " + sizeText(est.estimate_bytes);
    if (c.left_out) { s += " (" + c.left_out + " left out of this copy)"; }
    return s;
  }

  // progress of a running job, 0-99 (100 only when it is done)
  function percent(row) {
    var total = Number(row && row.total) || 0, done = Number(row && row.done) || 0;
    if (!total) { return 0; }
    return Math.max(0, Math.min(99, Math.floor(done * 100 / total)));
  }

  // One line for the "Recent exports" list.
  function jobText(row) {
    var r = row || {};
    var layout = { vault: "Vault", bundle: "Bundle", tables: "Tables", book_pdf: "Book (PDF)", book_docx: "Book (Word)" }[r.layout] || r.layout || "";
    var who = r.audience === "players" ? "Player copy" : "GM copy";
    var head = (r.file_name || "export") + " \u2014 " + layout + ", " + who;
    if (r.status === "running") { return head + " \u2014 being made, " + percent(r) + "%"; }
    if (r.status === "done") { return head + " \u2014 ready (" + sizeText(r.size) + "), kept for 24 hours"; }
    if (r.status === "cancelled") { return head + " \u2014 cancelled"; }
    if (r.status === "expired") { return head + " \u2014 expired, the file was deleted"; }
    if (r.status === "error") { return head + " \u2014 failed: " + (r.error || "unknown error"); }
    return head;
  }

  var api = { percent: percent, jobText: jobText, GM_COPY_WARNING: GM_COPY_WARNING, selectionPayload: selectionPayload, warningFor: warningFor, estimateText: estimateText, sizeText: sizeText, idsOf: ids };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; }
  root.ndArchiveExportCore = api;
})(typeof window !== "undefined" ? window : globalThis);
