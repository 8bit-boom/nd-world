"use strict";
// The words and numbers of an AI stats draft, apart from the DOM that shows them (docs/AI_STATS.md).
// Pure: the node tests in rust/nd-gateway/tests/ai_stats_core.js run the same functions the page calls.
(function (root) {
  // What POST /api/entities/{id}/ai-stats gets from the dialog's form fields.
  function optionsPayload(f) {
    var out = { client_key: "r" + Date.now().toString(36) + Math.random().toString(36).slice(2, 10) };
    var s = function (k, max) { var v = String(f[k] == null ? "" : f[k]).trim(); if (v) { out[k] = v.slice(0, max); } };
    s("tier", 60); s("power", 60); s("role", 60); s("instruction", 1500); s("think", 24);
    var party = Number(f.party_size); if (party >= 1 && party <= 12) { out.party_size = party; }
    var builds = Number(f.builds) || 1; out.variants = Math.min(3, Math.max(1, builds));
    if (f.read_media) { out.read_media = true; }
    if (f.use_template) { out.use_template = Number(f.use_template) || undefined; }
    if (Array.isArray(f.hints) && f.hints.length) { out.hints = f.hints.slice(0, 3).map(function (h) { return String(h).slice(0, 40); }); }
    return out;
  }

  // The rows of a draft's table: what the field is called, its value, where it came from and what is doubtful.
  function draftRows(draft, target) {
    var fields = draft && draft.built && draft.built.custom_fields || {};
    var rows = [];
    if (target && target.mode && target.mode.fields_for) {
      Object.keys(fields).forEach(function (id) {
        rows.push({ id: id, label: id, value: String(fields[id] == null ? "" : fields[id]), cite: "", invented: false, why: "" });
      });
    }
    ((draft && draft.lines) || []).forEach(function (l) {
      if (!l || !l.key) { return; }
      rows.push({ id: String(l.key).toLowerCase(), label: l.key, value: l.value, cite: l.cite || "", invented: !!l.invented, why: l.why || "" });
    });
    if (!rows.length && draft && draft.built && draft.built.section_md) {
      draft.built.section_md.split("\n").forEach(function (line) {
        var m = /^\*\s+\*\*(.+?)\*\*:\s*(.+)$/.exec(line.trim());
        if (m) { rows.push({ id: m[1].toLowerCase(), label: m[1], value: m[2], cite: "", invented: false, why: "" }); }
      });
    }
    return rows;
  }

  function citeFor(label, evidence) {
    if (!label) { return null; }
    var hits = (evidence || []).filter(function (e) { return e && e.id === label; });
    return hits.length ? hits[0] : null;
  }

  // One line about a check: "Armor 6 is above the rules' cap of 4" already says it; the code decides the mark.
  function flagText(flag) {
    if (!flag) { return ""; }
    var mark = flag.level === "warn" ? "⚠ " : "ℹ ";
    return mark + (flag.field ? flag.field + ": " : "") + (flag.message || flag.code || "");
  }

  // Polling a running run: a little slower when the server keeps refusing, never faster than a second.
  var POLLS = [1000, 1500, 2500, 4000, 6000, 9000];
  function pollDelay(failures) { return POLLS[Math.min(POLLS.length - 1, Math.max(0, failures || 0))]; }

  // A bulk run's items, grouped for the review list.
  function groupItems(items) {
    var out = {};
    (items || []).forEach(function (it) {
      var k = (it && it.status) || "queued";
      (out[k] = out[k] || []).push(it);
    });
    return out;
  }

  function counts(items) {
    var g = groupItems(items), out = {};
    Object.keys(g).forEach(function (k) { out[k] = g[k].length; });
    out.total = (items || []).length;
    return out;
  }

  // The dialog's "nothing was chosen" hint, and the Apply confirmation line.
  function summaryText(draft) {
    if (!draft || draft.state !== "ready") { return (draft && draft.error) || "No draft."; }
    var flags = (draft.flags || []).filter(function (f) { return f.level === "warn"; }).length;
    var bits = [draft.label || "Draft"];
    if (flags) { bits.push(flags + (flags === 1 ? " thing to look at" : " things to look at")); }
    if (draft.staged) { bits.push("staged"); }
    return bits.join(" · ");
  }

  // Everything the dialogs write into the DOM goes through these: entity names, notes and model text are
  // never trusted.
  function esc(s) { return String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"); }
  function escAttr(s) { return esc(s).replace(/'/g, "&#39;"); }

  // The bulk dialog's request: the campaign (or the entity ids), what to skip, and the same options as one.
  function bulkPayload(f) {
    var out = { client_key: "b" + Date.now().toString(36) + Math.random().toString(36).slice(2, 10) };
    if (f.campaign_id) out.campaign_id = Number(f.campaign_id);
    if (Array.isArray(f.entity_ids) && f.entity_ids.length) out.entity_ids = f.entity_ids.map(Number);
    if (Array.isArray(f.kinds) && f.kinds.length) out.kinds = f.kinds;
    out.only_missing = f.only_missing !== false;
    var limit = Number(f.limit) || 25;
    out.limit = Math.max(1, Math.min(50, limit));
    ["tier", "power", "role", "instruction"].forEach(function (k) {
      var v = String(f[k] == null ? "" : f[k]).trim();
      if (v) out[k] = v.slice(0, k === "instruction" ? 1500 : 60);
    });
    if (Number(f.party_size) >= 1) out.party_size = Number(f.party_size);
    if (f.read_media) out.read_media = true;
    return out;
  }

  // The body diff of a draft (server: {body: [{t: add|del|eq|gap, x, a, b, n}], added, removed, cut}) as plain text for a <pre>:
  // "+ new line", "− old line", two spaces for context, "… N unchanged lines …" for a gap. changed = how many lines it adds or removes.
  function diffText(diff) {
    var lines = diff && Array.isArray(diff.body) ? diff.body : [];
    var changed = 0;
    var text = lines.map(function (l) {
      if (!l) return "";
      if (l.t === "gap") return "… " + (l.n | 0) + " unchanged line" + (l.n === 1 ? "" : "s") + " …";
      if (l.t === "add") { changed += 1; return "+ " + (l.x == null ? "" : l.x); }
      if (l.t === "del") { changed += 1; return "− " + (l.x == null ? "" : l.x); }
      return "  " + (l.x == null ? "" : l.x);
    }).join("\n");
    if (diff && diff.cut) text += "\n… the rest is cut (very long) …";
    return { changed: changed, text: text };
  }

  // "What the model said": one line per try of a build, in plain words (also the text the Copy button puts on the clipboard).
  var OUTCOME = { ok: "gave a usable answer", cut: "gave an answer that was cut off", ran_out: "ran out of room", empty: "sent an empty answer", not_json: "answered in text that was not usable", server: "was refused by the server", unreachable: "could not be reached" };
  var MODE = { schema: "structured JSON", plain: "plain JSON", lines: "plain list" };
  function attemptLine(a) {
    if (!a) { return ""; }
    var bits = [];
    if (a.status) { bits.push("HTTP " + a.status); }
    if (a.finish) { bits.push("finish: " + a.finish); }
    if (a.max_tokens) { bits.push("limit " + a.max_tokens + " tokens"); }
    bits.push((a.thinking === true ? "thinking on" : a.thinking === false ? "thinking off" : "thinking default") + (a.effort ? " (" + a.effort + ")" : ""));
    bits.push((a.reasoning_chars | 0) + " characters of thinking, " + (a.content_chars | 0) + " of answer");
    if (a.error) { bits.push("error: " + a.error); }
    return "Try " + a.try + " (" + (MODE[a.mode] || a.mode) + ") " + (OUTCOME[a.outcome] || a.outcome || "") + " — " + bits.join("; ");
  }
  function attemptsText(attempts, draft) {
    var out = [];
    if (draft && draft.error) { out.push("Problem: " + draft.error); }
    if (draft && draft.hint) { out.push("Hint: " + draft.hint); }
    (attempts || []).forEach(function (a) {
      out.push("", attemptLine(a));
      if (a.raw) { out.push("What the model wrote:", a.raw); }
      else if (a.reasoning_head) { out.push("Nothing was written; its thinking began:", a.reasoning_head); }
      else { out.push("(nothing came back)"); }
    });
    return out.join("\n").trim();
  }

  var api = { attemptLine, attemptsText, diffText, optionsPayload, draftRows, citeFor, flagText, pollDelay, groupItems, counts, summaryText, esc, escAttr, bulkPayload };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndAiStatsCore = api;
})(typeof window !== "undefined" ? window : globalThis);
