"use strict";
// The words and numbers of the "Import from an archive" dialog, apart from the DOM that shows them (docs/IMPORT_PLAN.md IM-08).
// Pure: the node tests in rust/nd-gateway/tests/archive_import_core.js run the same functions the page calls.
(function (root) {
  function esc(s) { return String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"); }
  function escAttr(s) { return esc(s).replace(/'/g, "&#39;"); }

  // What each class of file may be told to do in this version (the server decides too; this is the dialog's fallback when a row has no `allowed`).
  function allowedChoices(cls, format) {
    if (cls === "prose") { return ["skip", "ai"]; }
    if (cls === "structured" && format === "md") { return ["skip", "structured", "ai"]; }
    if ((cls === "structured" || cls === "ndexport") && STRUCTURED_FORMATS.indexOf(format) >= 0) { return ["skip", "structured"]; }
    if (cls === "image" && PICTURE_FORMATS.indexOf(format) >= 0) { return ["skip", "picture"]; }
    if (cls === "audio" && CLIP_FORMATS.indexOf(format) >= 0) { return ["skip", "clip"]; }
    if (cls === "video" && VIDEO_FORMATS.indexOf(format) >= 0) { return ["skip", "clip"]; }
    if (cls === "map" && MAP_FORMATS.indexOf(format) >= 0) { return ["skip", "map"]; }
    if (cls === "archive") { return ["skip", "open"]; }
    return ["skip"];
  }

  // The formats of notes and tables this version reads without the AI.
  var STRUCTURED_FORMATS = ["md", "csv", "tsv", "json"];
  // The pictures a Media tab keeps and the clips it plays.
  var PICTURE_FORMATS = ["png", "jpg", "jpeg", "gif", "webp", "avif"];
  var CLIP_FORMATS = ["mp3", "ogg", "oga", "wav", "m4a", "flac", "opus", "aac"];
  var VIDEO_FORMATS = ["mp4", "webm", "mov", "mkv"];
  // Battle maps (Universal VTT) become schematics of their own.
  var MAP_FORMATS = ["dd2vtt", "uvtt"];

  function allowedOf(item) { return Array.isArray(item.allowed) ? item.allowed : allowedChoices(item.class, item.format); }

  // The choice that applies to a file: what was chosen, else the default of its class (documents go to the AI when it is set up).
  function effectiveOf(item, aiReady) {
    if (item.choice && allowedOf(item).indexOf(item.choice) >= 0) { return item.choice; }
    // a note the AI can read is read by the AI when it is set up (tables and nd-world exports have exact fields, so they stay without it)
    if (item.class === "structured" && item.format === "md" && aiReady && allowedOf(item).indexOf("ai") >= 0) { return "ai"; }
    if ((item.class === "structured" || item.class === "ndexport") && STRUCTURED_FORMATS.indexOf(item.format) >= 0) { return "structured"; }
    var allowed = allowedOf(item);
    if (item.class === "image" && allowed.indexOf("picture") >= 0) { return "picture"; }
    if ((item.class === "audio" || item.class === "video") && allowed.indexOf("clip") >= 0) { return "clip"; }
    if (item.class === "map" && allowed.indexOf("map") >= 0) { return "map"; }
    return item.class === "prose" && aiReady ? "ai" : "skip";
  }

  var CHOICE_LABEL = { skip: "Skip", structured: "Make entities (no AI)", picture: "Attach to the entity it matches", clip: "Attach to the entity it matches", map: "Import as a map (GM-only)", ai: "Read with the AI", open: "Open it and list what is inside" };
  function choiceLabel(c) { return CHOICE_LABEL[c] || c; }

  var ICON = { prose: "📄", structured: "🗒", ndexport: "📦", image: "🖼", audio: "🎵", video: "🎬", map: "🗺", archive: "🗜", ignored: "🧹", unsupported: "🚫" };
  function classIcon(cls) { return ICON[cls] || "📎"; }

  function formatSize(n) {
    n = Number(n) || 0;
    if (n >= 1073741824) { return (n / 1073741824).toFixed(1) + " GB"; }
    if (n >= 1048576) { return (n / 1048576).toFixed(1) + " MB"; }
    if (n >= 1024) { return Math.round(n / 1024) + " KB"; }
    return n + " B";
  }

  // "about 25 min", "about 2 h 10 min", "less than a minute"
  function formatEta(sec) {
    sec = Number(sec) || 0;
    if (sec < 60) { return "less than a minute"; }
    var min = Math.round(sec / 60);
    if (min < 60) { return "about " + min + " min"; }
    var h = Math.floor(min / 60), m = min % 60;
    return "about " + h + " h" + (m ? " " + m + " min" : "");
  }

  // The folders of a flat file list as a tree: { name, path, folders: [...], files: [...], size, count, byClass }. A folder's size and count include everything below it.
  function buildTree(items) {
    var root = { name: "", path: "", folders: [], files: [], size: 0, count: 0, byClass: {} };
    var index = { "": root };
    function folder(path) {
      if (index[path]) { return index[path]; }
      var cut = path.lastIndexOf("/");
      var parent = folder(cut < 0 ? "" : path.slice(0, cut));
      var node = { name: cut < 0 ? path : path.slice(cut + 1), path: path, folders: [], files: [], size: 0, count: 0, byClass: {} };
      parent.folders.push(node);
      index[path] = node;
      return node;
    }
    (items || []).forEach(function (it) {
      var node = folder(it.folder || "");
      node.files.push(it);
      for (var p = it.folder || ""; ; p = p.lastIndexOf("/") < 0 ? "" : p.slice(0, p.lastIndexOf("/"))) {
        var n = index[p];
        n.size += it.size | 0; n.count += 1; n.byClass[it.class] = (n.byClass[it.class] || 0) + 1;
        if (p === "") { break; }
      }
    });
    // folders that hold only junk go last
    var junk = function (n) { return Object.keys(n.byClass).length === 1 && !!n.byClass.ignored; };
    var byName = function (a, b) { return (junk(a) - junk(b)) || a.name.localeCompare(b.name); };
    (function sort(n) { n.folders.sort(byName); n.files.sort(function (a, b) { return String(a.path).localeCompare(String(b.path)); }); n.folders.forEach(sort); })(root);
    return root;
  }

  // Every file below a folder node.
  function filesOf(node) {
    var out = node.files.slice();
    node.folders.forEach(function (f) { out = out.concat(filesOf(f)); });
    return out;
  }

  // Give every file below a folder a choice, where its class allows it. Returns { changed: [items], skipped: n }.
  function applyFolderChoice(node, choice) {
    var changed = [], skipped = 0;
    filesOf(node).forEach(function (it) {
      if (!choice || allowedOf(it).indexOf(choice) >= 0) { it.choice = choice || ""; changed.push(it); } else { skipped += 1; }
    });
    return { changed: changed, skipped: skipped };
  }

  // The groups the top-level "Set all files to…" can aim at, and what each holds.
  var BULK_GROUPS = [["all", "All files"], ["documents", "Documents"], ["notes", "Notes"], ["tables", "Tables"], ["pictures", "Pictures"], ["audio", "Audio"], ["video", "Video"], ["maps", "Maps"]];
  function inGroup(it, group) {
    switch (group) {
      case "all": return true;
      case "documents": return it.class === "prose";
      case "notes": return it.class === "structured" && it.format === "md";
      case "tables": return it.class === "structured" && it.format !== "md";
      case "pictures": return it.class === "image";
      case "audio": return it.class === "audio";
      case "video": return it.class === "video";
      case "maps": return it.class === "map";
      default: return false;
    }
  }
  // Give every file of a group a method where its list allows it ("attach" means the picture / clip method of the file; "default" clears the choice).
  // Returns { changed: n, couldNot: n, items: [changed files] }; files that cannot use the method are left as they are.
  function applyBulkChoice(items, group, method) {
    var out = { changed: 0, couldNot: 0, items: [] };
    (items || []).forEach(function (it) {
      if (!inGroup(it, group)) { return; }
      var allowed = allowedOf(it);
      var choice = method === "default" ? "" : method === "attach" ? (allowed.indexOf("picture") >= 0 ? "picture" : allowed.indexOf("clip") >= 0 ? "clip" : "") : method;
      if (method === "default" || (choice && allowed.indexOf(choice) >= 0)) { it.choice = choice; out.changed += 1; out.items.push(it); } else { out.couldNot += 1; }
    });
    return out;
  }
  function bulkText(r) { return "Changed " + r.changed + (r.couldNot ? ", " + r.couldNot + " could not use it" : ""); }

  // What the choices add up to: files by effective choice and by class, and the bytes of what is chosen.
  function countsOf(items, aiReady) {
    var out = { files: 0, byChoice: { skip: 0, ai: 0, open: 0 }, byClass: {}, bytesChosen: 0 };
    (items || []).forEach(function (it) {
      var e = effectiveOf(it, aiReady);
      out.files += 1;
      out.byChoice[e] = (out.byChoice[e] || 0) + 1;
      out.byClass[it.class] = (out.byClass[it.class] || 0) + 1;
      if (e !== "skip") { out.bytesChosen += it.size | 0; }
    });
    return out;
  }

  // The body of POST .../choices: only the files whose choice differs from what the server has.
  function choicesPayload(items, original) {
    original = original || {};
    var rows = [];
    (items || []).forEach(function (it) {
      var was = original[it.idx] == null ? "" : original[it.idx];
      if ((it.choice || "") !== was) { rows.push({ idx: it.idx, choice: it.choice || "" }); }
    });
    return { items: rows };
  }

  function plural(n, one, many) { return n + " " + (n === 1 ? one : many); }

  // "312 files: 12 documents for the AI (about 25 min of AI time, rough) · 85 pictures, 3 clips not read in this version · 170 skipped"
  function summaryText(counts, estimate) {
    var c = counts, parts = [];
    if (c.byChoice.ai) {
      var t = plural(c.byChoice.ai, "file", "files") + " for the AI";
      if (estimate && estimate.parts) { t += " (" + plural(estimate.parts, "part", "parts") + ", " + formatEta(estimate.est_seconds) + " of AI time, rough)"; }
      parts.push(t);
    }
    if (c.byChoice.structured) { parts.push(plural(c.byChoice.structured, "note or table", "notes and tables") + " as entities (no AI)"); }
    var media = (c.byChoice.picture || 0) + (c.byChoice.clip || 0);
    if (media) { parts.push(plural(media, "picture or clip", "pictures and clips") + " to attach where they match (the rest stay in the archive)"); }
    if (c.byChoice.map) { parts.push(plural(c.byChoice.map, "map", "maps") + " to import (GM-only)"); }
    if (c.byChoice.open) { parts.push(plural(c.byChoice.open, "inner archive", "inner archives") + " to open"); }
    var later = [];
    var skipped = c.byChoice.skip || 0;
    var s = plural(c.files, "file", "files") + (parts.length || later.length || skipped ? ": " : "") + parts.join(" · ");
    if (later.length) { s += (parts.length ? " · " : "") + later.join(", ") + " are not read in this version"; }
    if (skipped) { s += (parts.length || later.length ? " · " : "") + skipped + " skipped"; }
    return s;
  }

  // The heading of the options box: "for the AI" only while some file is going to the AI.
  function optionsLabel(counts) { return counts && counts.byChoice && counts.byChoice.ai > 0 ? "Options for the AI" : "Import options"; }

  // The status line of a batch.
  function statusText(b) {
    if (!b) { return ""; }
    var s = { uploading: "Receiving the archive…", listed: "Choose what to import", extracting: "Unpacking…", review: "Ready to review", interrupted: "Stopped", error: "Did not finish", applied: "Imported", undone: "Undone", discarded: "Discarded", refused: "Refused" }[b.status] || b.status;
    return b.note && b.status !== "listed" ? s + " — " + b.note : s;
  }

  // ── presets and the folder mapping (IM-24) ──────────────────────────────────────────────────────────────────────

  var PRESETS = [
    ["obsidian", "Obsidian vault", "Notes and tables become entities without the AI, pictures and clips attach to the entity they match."],
    ["session", "Session notes", "Documents and notes go to the AI, split by headings, kind Note, tag session."],
    ["bestiary", "Bestiary table", "CSV, TSV and JSON tables become entities of kind Creature, columns become fields."],
    ["ndexport", "nd-world export", "An export of this app: exact fields, pictures attached, nothing read by the AI."]
  ];

  // What a preset sets, for these files: { label, choices: { idx: choice }, options: {...}, changed: n }. It only sets choices and options (the
  // dialog applies them); every file the preset does not name goes back to its default, so choosing a preset twice gives the same result.
  function presetChoices(preset, items) {
    var def = null;
    PRESETS.forEach(function (p) { if (p[0] === preset) { def = p; } });
    if (!def) { return null; }
    var choices = {}, changed = 0;
    (items || []).forEach(function (it) {
      var allowed = allowedOf(it), want = "";
      var table = (it.class === "structured" || it.class === "ndexport") && it.format !== "md";
      var note = it.class === "structured" && it.format === "md";
      var media = it.class === "image" ? "picture" : (it.class === "audio" || it.class === "video") ? "clip" : "";
      if (preset === "obsidian") { want = note || table ? "structured" : media; }
      else if (preset === "session") { want = (it.class === "prose" || note) ? "ai" : ""; }
      else if (preset === "bestiary") { want = table ? "structured" : ""; }
      else if (preset === "ndexport") { want = it.class === "ndexport" ? "structured" : media; }
      if (want && allowed.indexOf(want) < 0) { want = ""; }
      choices[it.idx] = want;
      if ((it.choice || "") !== want) { changed += 1; }
    });
    var options = {};
    if (preset === "session") { options = { split: "heading", default_kind: "note", tags: "session" }; }
    if (preset === "bestiary") { options = { default_kind: "creature" }; }
    return { label: def[1], hint: def[2], choices: choices, options: options, changed: changed };
  }

  // The folders of an archive that hold notes made without the AI, with what the world's profile remembers for each (exact path first, else the same
  // folder name when it is the only one of that name): [{ folder, count, kind, tags, to_folder, remembered }].
  function mappingRows(items, profile, kindIds) {
    var count = {};
    (items || []).forEach(function (it) { if (it.class === "structured" && it.format === "md" && it.folder) { count[it.folder] = (count[it.folder] || 0) + 1; } });
    var folders = Object.keys(count).sort(function (a, b) { return a.localeCompare(b); }).slice(0, 60);
    var last = function (p) { return String(p).split("/").pop().toLowerCase(); };
    var known = function (k) { return !k || !Array.isArray(kindIds) || kindIds.indexOf(k) >= 0; };
    return folders.map(function (f) {
      var hit = (profile || []).filter(function (r) { return String(r.folder).toLowerCase() === f.toLowerCase(); })[0];
      if (!hit) {
        var same = (profile || []).filter(function (r) { return last(r.folder) === last(f); });
        var here = folders.filter(function (g) { return last(g) === last(f); });
        if (same.length === 1 && here.length === 1) { hit = same[0]; }
      }
      hit = hit || {};
      return { folder: f, count: count[f], kind: known(hit.kind) ? (hit.kind || "") : "", tags: (hit.tags || []).join(", "), to_folder: hit.to_folder || "", remembered: !!hit.folder };
    });
  }

  // The `folder_map` sent with Start: the rows that set something, plus what the profile remembers for folders this archive does not have.
  function folderMapPayload(rows, profile) {
    var out = [], here = {};
    (rows || []).forEach(function (r) {
      here[String(r.folder).toLowerCase()] = true;
      var tags = String(r.tags || "").split(",").map(function (t) { return t.trim().replace(/^#/, "").toLowerCase(); }).filter(Boolean);
      var to = String(r.to_folder || "").trim();
      if (r.kind || tags.length || to) { out.push({ folder: r.folder, kind: r.kind || "", tags: tags, to_folder: to }); }
    });
    (profile || []).forEach(function (p) { if (!here[String(p.folder).toLowerCase()]) { out.push({ folder: p.folder, kind: p.kind || "", tags: p.tags || [], to_folder: p.to_folder || "" }); } });
    return out.slice(0, 100);
  }

  var POLLS = [1000, 1500, 2500, 4000, 6000];
  function pollDelay(failures) { return POLLS[Math.min(POLLS.length - 1, Math.max(0, failures || 0))]; }

  // The options the dialog sends with Start (the same ones the document import takes).
  function startOptions(f) {
    var s = function (k, n) { return String(f[k] == null ? "" : f[k]).trim().slice(0, n); };
    return {
      kinds: Array.isArray(f.kinds) ? f.kinds.slice(0, 40) : [],
      split: ["ai", "heading", "list", "heading_noai"].indexOf(f.split) >= 0 ? f.split : "ai",
      ai_fill: f.split === "heading_noai" && f.ai_fill === true,
      heading_level: f.split === "heading_noai" && parseInt(f.heading_level, 10) >= 1 && parseInt(f.heading_level, 10) <= 6 ? parseInt(f.heading_level, 10) : 0,
      similar_min: [0.8, 0.85, 0.9].indexOf(parseFloat(f.similar_min)) >= 0 ? parseFloat(f.similar_min) : 0.85,
      default_kind: s("default_kind", 40),
      tags: String(f.tags == null ? "" : f.tags).split(",").map(function (t) { return t.trim().toLowerCase(); }).filter(Boolean).slice(0, 12),
      folder: s("folder", 200),
      visibility: f.visibility === "players" ? "players" : "gm",
      language: s("language", 40),
      instruction: s("instruction", 1500),
      mode: f.mode === "create" ? "create" : "update",
      merge: f.merge === "new_only" ? "new_only" : "update",
      think: ["low", "medium", "high"].indexOf(f.think) >= 0 ? f.think : "",
      keep_visibility: f.keep_visibility === true,
      model: s("model", 300),
      folder_map: Array.isArray(f.folder_map) ? f.folder_map.slice(0, 100) : undefined,
    };
  }

  var api = { esc: esc, escAttr: escAttr, allowedChoices: allowedChoices, allowedOf: allowedOf, effectiveOf: effectiveOf, choiceLabel: choiceLabel, classIcon: classIcon, formatSize: formatSize, formatEta: formatEta, buildTree: buildTree, filesOf: filesOf, applyFolderChoice: applyFolderChoice, BULK_GROUPS: BULK_GROUPS, inGroup: inGroup, applyBulkChoice: applyBulkChoice, bulkText: bulkText, countsOf: countsOf, choicesPayload: choicesPayload, summaryText: summaryText, optionsLabel: optionsLabel, statusText: statusText, pollDelay: pollDelay, startOptions: startOptions, PRESETS: PRESETS, presetChoices: presetChoices, mappingRows: mappingRows, folderMapPayload: folderMapPayload };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; }
  root.ndArchiveImportCore = api;
})(typeof window !== "undefined" ? window : globalThis);
