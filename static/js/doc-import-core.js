"use strict";
// The words and numbers of the "Import from a document" dialog, apart from the DOM that shows them (docs/DOCUMENT_IMPORT.md).
// Pure: the node tests in rust/nd-gateway/tests/doc_import_core.js run the same functions the page calls.
(function (root) {
  function esc(s) { return String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"); }
  function escAttr(s) { return esc(s).replace(/'/g, "&#39;"); }

  // "" / "auto" / 0 = the level the document uses most; 1..6 = that heading level
  function headingLevel(v) { var n = parseInt(v, 10); return n >= 1 && n <= 6 ? n : 0; }

  // The two extra controls of "One entity per heading, no AI": the heading level, and the optional AI step (prefix: "nd-di" or "nd-ai").
  function headingOptionsHtml(prefix) {
    return '<div class="nd-di-heading" id="' + prefix + '-hbox" hidden>' +
      '<label>Heading level <select id="' + prefix + '-hlevel"><option value="">The level the document uses most</option><option value="1">1 (#)</option><option value="2">2 (##)</option><option value="3">3 (###)</option><option value="4">4 (####)</option></select></label>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="' + prefix + '-aifill"> Let the AI write summaries and pick kinds (it never changes the text)</label></div>';
  }
  // How alike a near name must be to be offered as "similar" (the default is the middle one).
  var SIMILAR = [0.8, 0.85, 0.9];
  function similarValue(v) { var n = parseFloat(v); return SIMILAR.indexOf(n) >= 0 ? n : 0.85; }
  function similarOptionsHtml(prefix) {
    return '<label>Near names are offered as similar from <select id="' + prefix + '-similar">' + SIMILAR.map(function (n) { return '<option value="' + n + '"' + (n === 0.85 ? " selected" : "") + ">" + n.toFixed(2) + (n === 0.85 ? " (default)" : n < 0.85 ? " (more hints)" : " (fewer hints)") + "</option>"; }).join("") + "</select></label>";
  }
  function toggleHeadingOptions(prefix) {
    var sel = typeof document !== "undefined" && document.getElementById(prefix + "-split"), box = typeof document !== "undefined" && document.getElementById(prefix + "-hbox");
    if (sel && box) { box.hidden = sel.value !== "heading_noai"; }
  }

  // What POST /api/doc-import/jobs gets from the setup form.
  function startPayload(fileIds, f) {
    var s = function (k, n) { return String(f[k] == null ? "" : f[k]).trim().slice(0, n); };
    var o = {
      kinds: Array.isArray(f.kinds) ? f.kinds.slice(0, 40) : [],
      split: ["ai", "heading", "list", "heading_noai"].indexOf(f.split) >= 0 ? f.split : "ai",
      ai_fill: f.split === "heading_noai" && f.ai_fill === true,
      heading_level: f.split === "heading_noai" ? headingLevel(f.heading_level) : 0,
      similar_min: similarValue(f.similar_min),
      default_kind: s("default_kind", 40),
      tags: String(f.tags == null ? "" : f.tags).split(",").map(function (t) { return t.trim().toLowerCase(); }).filter(Boolean).slice(0, 12),
      folder: s("folder", 200),
      visibility: f.visibility === "players" ? "players" : "gm",
      language: s("language", 40),
      instruction: s("instruction", 1500),
      mode: f.mode === "create" ? "create" : "update",
      keep_file: !!f.keep_file,
      model: s("model", 300),
    };
    return { file_ids: fileIds.slice(0, 10), options: o };
  }

  // The model picker both import dialogs share. `def` is the server's `model_default` ({model, source}); `models` is what /api/ai/models lists.
  function modelDefaultLabel(def) {
    var src = def && def.source === "import" ? "Import default" : def && def.source === "assist" ? "Assist default" : "system default";
    return "Use the " + src + (def && def.model ? " (" + def.model + ")" : "");
  }
  function modelOptionsHtml(models, def, selected) {
    var list = (Array.isArray(models) ? models : []).filter(function (m) { return m && m.id; });
    var out = '<option value="">' + esc(modelDefaultLabel(def)) + "</option>";
    list.forEach(function (m) { out += '<option value="' + escAttr(m.id) + '"' + (m.id === selected ? " selected" : "") + ">" + esc(m.label || m.id) + "</option>"; });
    return out;
  }
  function modelLine(options) { return options && options.model_used ? "Read with the model " + options.model_used : ""; }

  function mb(n) { return n >= 1048576 ? (n / 1048576).toFixed(1) + " MB" : Math.max(1, Math.round(n / 1024)) + " KB"; }

  // One line about an uploaded file: what was read, and what to know about it.
  function fileLine(file) {
    if (!file) { return ""; }
    var bits = [String(file.format || "").toUpperCase(), mb(file.size | 0)];
    if (file.pages) { bits.push(file.pages + (file.pages === 1 ? " page" : " pages")); }
    bits.push((file.chars | 0).toLocaleString("en-US") + " characters");
    return bits.join(" · ");
  }

  // "Reading part 3 of 9 · 12 entries so far"
  function progressText(job) {
    if (!job) { return ""; }
    var done = job.done | 0, total = job.total | 0;
    var bits = [];
    if (job.status === "running") {
      bits.push(total ? "Part " + Math.min(total, done + 1) + " of " + total : (job.note || "Reading the documents…"));
      if (job.found_so_far) { bits.push(job.found_so_far + " found so far"); }
    } else {
      bits.push(done + " of " + total + " parts read");
      if (job.failed) { bits.push(job.failed + " failed"); }
    }
    return bits.join(" · ");
  }

  // ── the review list ──────────────────────────────────────────────────────────────────────────────────────────────

  // The file a row came from ("" when the server does not say).
  function fileOf(r) { return (r.source && r.source.path) || ""; }

  // The server's rows as the page edits them.
  function reviewState(rows) {
    return (rows || []).map(function (r) {
      return {
        id: r.id, tick: !!r.tick, name: r.name || "", kind: r.kind || "note", subtype: r.subtype || "", tags: (r.tags || []).join(", "), aliases: (r.aliases || []).join(", "),
        summary: r.summary || "", body: r.body || "", relations: r.relations || [], pages: r.pages || [], sections: r.sections || [], quote: r.quote || "",
        confidence: r.confidence || "medium", warnings: r.warnings || [], cut: !!r.cut, bodyChars: r.body_chars | 0,
        structured: !!r.structured, sourcePath: (r.source && r.source.path) || "", folder: r.folder || "", mediaCount: (r.media || []).length, media: r.media || [],
        candidates: r.candidates || [], action: (r.decision && r.decision.action) || "create", target: (r.decision && r.decision.target_id) | 0, strategy: "fill",
        reimport: (r.reimport && r.reimport.state) || "", file: fileOf(r),
      };
    });
  }

  function setAll(state, on, visible) {
    state.forEach(function (r) { if (!visible || visible.indexOf(r.id) >= 0) { r.tick = !!on; } });
    return state;
  }

  // Which rows a filter shows: a kind ("" = all), words in the name / summary / tags / body / file, and the flags "only the rows with something to look at"
  // (onlyWarn), "only those that match something you already have" (onlyDupes) and "only what changed since the last import" (onlyChanged).
  // Also callable as filterRows(rows, text, flags). Case-insensitive in every alphabet the browser knows (Cyrillic included).
  function filterRows(state, f, flags) {
    if (typeof f === "string") { f = Object.assign({ text: f }, flags || {}); }
    f = f || {};
    var q = String(f.text || "").trim().toLowerCase();
    return state.filter(function (r) {
      if (f.kind && r.kind !== f.kind) { return false; }
      if (f.onlyWarn && !r.warnings.length && r.confidence !== "low" && r.action !== "merge" && !r.candidates.length) { return false; }
      if (f.onlyDupes && !r.candidates.length && r.action !== "merge") { return false; }
      if (f.onlyChanged && r.reimport !== "changed" && r.reimport !== "new") { return false; }
      if (q && (r.name + " " + r.summary + " " + r.body + " " + r.tags + " " + (r.file || r.sourcePath || "")).toLowerCase().indexOf(q) < 0) { return false; }
      return true;
    });
  }

  // Rows in groups for a long list: by "file" (the document or archive file each came from), by "kind", or "none" (one group). Groups keep the order in which
  // their first row appears; each is { key, label, rows }.
  function groupRows(state, by) {
    var order = [], map = {};
    state.forEach(function (r) {
      var key = by === "file" ? (r.file || r.sourcePath || "") : by === "kind" ? r.kind : "";
      if (!map[key]) { map[key] = { key: key, label: by === "file" ? (key || "(no file)") : by === "kind" ? key : "All entries", rows: [] }; order.push(key); }
      map[key].rows.push(r);
    });
    return order.map(function (k) { return map[k]; });
  }

  // How a long list is grouped before the GM chooses: by file when a few files are in it (a group per file of a hundred notes would be a hundred groups of one),
  // by kind when it is long, else not at all.
  var LONG_LIST = 150;
  var MAX_FILE_GROUPS = 30;
  function defaultGroup(state) {
    var files = {};
    state.forEach(function (r) { files[r.file || r.sourcePath || ""] = 1; });
    var n = Object.keys(files).length;
    if (n > 1 && n <= MAX_FILE_GROUPS) { return "file"; }
    return state.length > LONG_LIST ? "kind" : "none";
  }

  // One bulk change on the ticked rows among `ids`: { kind }, { folder }, { addTag }, { action: "create" | "merge" | "skip" }. Rows that are not ticked are never
  // touched. "merge" needs an entity the entry could be merged into (its best match); a row without one keeps what it had. Returns { changed, untouched }.
  function applyBulk(state, ids, change) {
    var res = { changed: 0, untouched: 0 };
    var want = {};
    (ids || []).forEach(function (id) { want[id] = true; });
    state.forEach(function (r) {
      if (!want[r.id] || !r.tick) { return; }
      var did = false;
      if (change.kind) { r.kind = change.kind; did = true; }
      if (typeof change.folder === "string") { r.folder = change.folder.trim().replace(/\\/g, "/").replace(/^\/+|\/+$/g, ""); did = true; }
      if (change.addTag) {
        var tag = String(change.addTag).trim().toLowerCase();
        if (tag && list(r.tags).map(function (t) { return t.toLowerCase(); }).indexOf(tag) < 0) { r.tags = list(r.tags).concat(tag).join(", "); }
        did = !!tag;
      }
      if (change.action === "skip") { r.action = "skip"; r.target = 0; r.tick = false; did = true; }
      else if (change.action === "create") { r.action = "create"; r.target = 0; r.strategy = "fill"; did = true; }
      else if (change.action === "merge") {
        var c = (r.candidates || [])[0];
        if (c) { r.action = "merge"; r.target = c.id; did = true; } else { did = false; }
      }
      if (did) { res.changed += 1; } else { res.untouched += 1; }
    });
    return res;
  }

  // The keys of the list: j / k move, space ticks, e expands, / searches. None of them act while the GM types in a field.
  function isTyping(tag, editable) {
    var t = String(tag || "").toUpperCase();
    return t === "INPUT" || t === "TEXTAREA" || t === "SELECT" || !!editable;
  }
  function keyCommand(key, tag, editable, modified) {
    if (modified || isTyping(tag, editable)) { return ""; }
    return { j: "next", k: "prev", " ": "tick", e: "expand", "/": "search" }[key] || "";
  }
  // The row after / before `cur` among the shown ids (the first one when nothing is current).
  function moveCursor(ids, cur, dir) {
    if (!ids.length) { return ""; }
    var i = ids.indexOf(cur);
    if (i < 0) { return ids[dir < 0 ? ids.length - 1 : 0]; }
    return ids[Math.max(0, Math.min(ids.length - 1, i + dir))];
  }

  function counts(state) {
    var out = { total: state.length, ticked: 0, create: 0, merge: 0, skip: 0, warn: 0, kinds: {} };
    state.forEach(function (r) {
      out.kinds[r.kind] = (out.kinds[r.kind] || 0) + 1;
      if (r.warnings.length) { out.warn += 1; }
      if (!r.tick || r.action === "skip") { out.skip += 1; return; }
      out.ticked += 1;
      if (r.action === "merge" && r.target > 0) { out.merge += 1; } else { out.create += 1; }
    });
    return out;
  }

  // What the choice box of one row offers: new, merge into each candidate, skip.
  function choices(row) {
    var out = [{ value: "create", label: "Create a new entity" }];
    (row.candidates || []).forEach(function (c) {
      var how = { exact: "same name", alias: "same alias", normalised: "same name, other spelling", translit: "same name, other transliteration", similar: "similar name" + (typeof c.score === "number" ? " (" + c.score.toFixed(2) + ")" : ""), tracked: "imported from this file before" }[c.how] || c.how;
      out.push({ value: "merge:" + c.id, label: "Merge into “" + c.name + "” (#" + c.id + ", " + how + ")" });
    });
    out.push({ value: "skip", label: "Skip this one" });
    return out;
  }
  function choiceValue(row) { return row.action === "merge" && row.target > 0 ? "merge:" + row.target : row.action === "skip" ? "skip" : "create"; }
  function setChoice(row, value) {
    if (value === "skip") { row.action = "skip"; row.target = 0; row.tick = false; return row; }
    var m = /^merge:(\d+)$/.exec(String(value));
    if (m) { row.action = "merge"; row.target = Number(m[1]); row.tick = true; return row; }
    row.action = "create"; row.target = 0; return row;
  }

  function list(s) { return String(s || "").split(",").map(function (t) { return t.trim(); }).filter(Boolean); }

  // How a row that merges into an entity you already have is written (docs/IMPORT_PLAN.md IM-20).
  var STRATEGIES = [
    { value: "fill", label: "Fill empty fields and add the text as a section (default)" },
    { value: "append", label: "Only add the text as a section" },
    { value: "replace", label: "Replace summary, text and fields…" },
  ];
  function strategyValue(v) { return v === "append" || v === "replace" ? v : "fill"; }
  // How many ticked rows would overwrite an existing entity (they need a second, explicit confirmation).
  function replaceCount(state) {
    return state.filter(function (r) { return r.tick && r.action === "merge" && r.target > 0 && r.strategy === "replace"; }).length;
  }

  // One field of the server's diff as text lines: "+ added", "- removed", "  kept" and "…" for what is left out.
  function diffLines(field) {
    return (field.lines || []).map(function (l) {
      return l.t === "gap" ? { cls: "gap", text: "… " + l.n + " unchanged line" + (l.n === 1 ? "" : "s") } : { cls: l.t, text: (l.t === "add" ? "+ " : l.t === "del" ? "- " : "  ") + l.x };
    });
  }
  function diffHtml(d, strategy) {
    var st = d && d.strategies && d.strategies[strategyValue(strategy)];
    if (!st) { return ""; }
    if (!st.fields.length) { return '<p class="nd-stats-sub">Nothing would change in “' + esc(d.target.name) + '” with this choice.</p>'; }
    return '<p class="nd-stats-sub">What this does to “' + esc(d.target.name) + '” (#' + (d.target.id | 0) + "):</p>" + st.fields.map(function (f) {
      var small = f.before != null && f.after != null && f.before.indexOf("\n") < 0 && f.after.indexOf("\n") < 0;
      var body = small
        ? '<div class="nd-di-df-line del">- ' + esc(f.before || "(empty)") + '</div><div class="nd-di-df-line add">+ ' + esc(f.after) + "</div>"
        : diffLines(f).map(function (l) { return '<div class="nd-di-df-line ' + l.cls + '">' + esc(l.text) + "</div>"; }).join("");
      return '<div class="nd-di-df"><strong>' + esc(f.field) + "</strong> <span class=\"nd-stats-sub\">+" + (f.added | 0) + " / −" + (f.removed | 0) + " characters</span>" + body + "</div>";
    }).join("");
  }

  // The body of POST .../apply: the ticked rows with the GM's edits. `confirmReplace` is the second click of a Replace.
  function applyPayload(state, confirmReplace) {
    return {
      confirm_replace: confirmReplace === true,
      rows: state.map(function (r) {
        var merge = r.action === "merge" && r.target > 0;
        return {
          id: r.id, include: !!r.tick && r.action !== "skip", action: merge ? "merge" : r.action === "skip" ? "skip" : "create", target_id: r.target | 0, strategy: merge ? strategyValue(r.strategy) : "fill",
          name: r.name, kind: r.kind, subtype: r.subtype, folder: r.folder || "", aliases: list(r.aliases), summary: r.summary, body: r.body, tags: list(r.tags),
          relations: r.relations, pages: r.pages, sections: r.sections, quote: r.quote, confidence: r.confidence,
        };
      }).filter(function (r) { return r.include; }),
    };
  }

  // The line after an import.
  function resultText(a) {
    if (!a) { return ""; }
    var n = function (x) { return Array.isArray(x) ? x.length : (x | 0); };
    var bits = [n(a.created) + " created", n(a.merged) + " merged", n(a.skipped) + " skipped"];
    if (n(a.failed)) { bits.push(n(a.failed) + " failed"); }
    var rel = a.relations | 0;
    if (rel) { bits.push(rel + (rel === 1 ? " relation" : " relations")); }
    return bits.join(" · ");
  }

  function undoText(u) {
    if (!u) { return ""; }
    var n = function (x) { return Array.isArray(x) ? x.length : 0; };
    var s = n(u.removed) + " removed, " + n(u.restored) + " put back";
    if (n(u.kept)) { s += ", " + n(u.kept) + " left as they are (" + u.kept.map(function (k) { return k.name + ": " + k.why; }).join("; ") + ")"; }
    return s;
  }

  var POLLS = [1000, 1500, 2500, 4000, 6000];
  function pollDelay(failures) { return POLLS[Math.min(POLLS.length - 1, Math.max(0, failures || 0))]; }

  var api = { groupRows: groupRows, defaultGroup: defaultGroup, applyBulk: applyBulk, keyCommand: keyCommand, isTyping: isTyping, moveCursor: moveCursor, fileOf: fileOf, LONG_LIST: LONG_LIST, STRATEGIES: STRATEGIES, strategyValue: strategyValue, replaceCount: replaceCount, diffLines: diffLines, diffHtml: diffHtml, similarValue: similarValue, similarOptionsHtml: similarOptionsHtml, headingLevel: headingLevel, headingOptionsHtml: headingOptionsHtml, toggleHeadingOptions: toggleHeadingOptions, esc: esc, escAttr: escAttr, startPayload: startPayload, fileLine: fileLine, progressText: progressText, reviewState: reviewState, setAll: setAll, filterRows: filterRows, counts: counts, choices: choices, choiceValue: choiceValue, setChoice: setChoice, applyPayload: applyPayload, modelDefaultLabel: modelDefaultLabel, modelOptionsHtml: modelOptionsHtml, modelLine: modelLine, resultText: resultText, undoText: undoText, pollDelay: pollDelay, mb: mb };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; }
  root.ndDocImportCore = api;
})(typeof window !== "undefined" ? window : globalThis);
