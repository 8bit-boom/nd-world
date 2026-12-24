"use strict";
// "Read entity media" in the World Workbench: the wording of the coverage count and the progress line. Pure functions: the page and the node tests share them.
(function (root) {
  function plural(n, one, many) { return n + " " + (n === 1 ? one : many); }

  // c: what GET .../media/coverage answers
  function coverageLine(c) {
    c = c || {};
    const total = Number(c.total) || 0;
    if (!total) return "No pictures or recordings on entities yet.";
    const read = Number(c.read) || 0, pending = Number(c.pending) || 0, bad = Number(c.unreadable) || 0, nameOnly = Number(c.name_only) || 0;
    const bits = [read + " read"];
    if (pending) bits.push(pending + " waiting");
    if (bad) {
      const why = (c.reasons || []).slice(0, 2).map((r) => r.reason).join("; ");
      bits.push(bad + " can't be read" + (why ? " (" + why + ")" : ""));
    }
    if (nameOnly) bits.push(nameOnly + " video" + (nameOnly === 1 ? "" : "s") + " with only a name");
    return plural(total, "picture or recording", "pictures and recordings") + ": " + bits.join(", ") + ".";
  }

  // a media_read job row (status, result)
  function progressLine(job) {
    if (!job) return "";
    const r = job.result || {};
    if (job.status === "running") return (job.waiting_for_chat ? "Waiting for the chat… " : "Reading media… ") + (r.done || 0) + "/" + (r.total || "?");
    if (job.status === "cancelled") return "Media read cancelled (" + (r.read || 0) + " kept).";
    if (job.status === "error" || job.status === "failed") return "Media read stopped: " + (job.error || "unknown error");
    const skipped = Array.isArray(r.skipped) ? r.skipped.length : 0;
    let line = "Read " + (r.read || 0) + " of " + (r.total || 0) + (skipped ? " (" + skipped + " skipped)" : "") + ".";
    if (r.remaining) line += " " + r.remaining + " still unread: run it again.";
    if (Array.isArray(r.notes) && r.notes.length) line += " " + r.notes.join(" ");
    return line;
  }

  // the run size from a text box: a whole number from 1 to max, else the default
  function perRun(value, def, max) {
    const n = parseInt(value, 10);
    if (!(n >= 1)) return def;
    return Math.min(n, max);
  }

  const api = { coverageLine, progressLine, perRun };
  if (typeof module === "object" && module.exports) module.exports = api;
  else root.wbMedia = api;
})(typeof window !== "undefined" ? window : globalThis);
