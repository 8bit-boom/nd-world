"use strict";
// "Import from an archive" (docs/IMPORT_PLAN.md IM-08): the GM drops a .zip or .7z, the server lists what is in it and sorts the files into classes, the GM
// chooses what to do with each file or folder, and Start unpacks the chosen ones into a document-import job that is reviewed in the usual dialog.
// GM only (the routes are too). The words and numbers are in archive-import-core.js.
(function (root) {
  var core = root.ndArchiveImportCore;
  var $ = function (id) { return document.getElementById(id); };
  var esc = core.esc, attr = core.escAttr;
  var S = { opts: null, docOpts: null, batch: null, items: [], original: {}, view: null, poll: null, failures: 0, expanded: {}, aiReady: false, save: null, saving: Promise.resolve(), tree: null };

  async function api(method, url, body) {
    var init = { method: method, credentials: "same-origin" };
    if (body !== undefined) { init.headers = { "Content-Type": "application/json" }; init.body = JSON.stringify(body); }
    var r;
    try { r = await fetch(url, init); } catch (e) { return { ok: false, status: 0, data: { detail: "The server could not be reached." } }; }
    var d = await r.json().catch(function () { return {}; });
    return { ok: r.ok, status: r.status, data: d };
  }

  function say(t, bad) { var n = $("nd-ai-msg"); if (n) { n.textContent = t || ""; n.className = "nd-stats-note" + (bad ? " nd-stats-err" : ""); } }
  function body() { return $("nd-ai-body"); }
  function dlg() { return $("nd-ai-dialog"); }

  function build() {
    if (dlg()) { return; }
    var d = document.createElement("dialog");
    d.id = "nd-ai-dialog"; d.className = "nd-stats nd-di nd-ai";
    d.setAttribute("aria-label", "Import entities from an archive");
    d.innerHTML = '<form method="dialog" class="nd-stats-head"><h3>📦 Import from an archive</h3><button type="button" id="nd-ai-close" aria-label="Close">✕</button></form>' +
      '<div id="nd-ai-body"></div><p class="nd-stats-note" id="nd-ai-msg" role="status" aria-live="polite"></p>';
    document.body.appendChild(d);
    $("nd-ai-close").onclick = close;
  }

  function close() {
    if (S.poll) { clearTimeout(S.poll); S.poll = null; }
    if (dlg() && dlg().open) { dlg().close(); }
  }

  // ── step 1: choose an archive ──────────────────────────────────────────────────────────────────────────────────

  function setup(banner) {
    var o = S.opts, lim = o.limits;
    body().innerHTML = (banner || "") +
      '<p class="nd-stats-sub">Drop a ' + esc(o.formats.join(" or ")) + ' file. nd-world lists what is inside, you choose what to import, and the AI reads the documents you choose. Nothing is added to your world until you review the proposals and press Import. Up to ' + lim.max_upload_mb + " MB, " + lim.max_files.toLocaleString("en-US") + " files, " + (lim.max_unpacked_mb / 1024) + " GB unpacked. " + (o.formats.indexOf(".rar") >= 0 ? "Password-protected archives cannot be opened: unpack them first." : "Password-protected archives and RAR files cannot be opened: unpack or repack them as .zip or .7z first.") + "</p>" +
      (S.aiReady ? "" : '<p class="nd-stats-sub">The AI is not set up yet (Settings): you can still list an archive and see what is in it.</p>') +
      '<label class="nd-ai-drop" id="nd-ai-drop"><span>Choose an archive, or drag it here</span><input id="nd-ai-file" type="file" accept="' + attr(o.formats.join(",")) + '"></label>' +
      '<div id="nd-ai-up"></div>';
    var input = $("nd-ai-file");
    input.onchange = function (e) { var f = e.target.files[0]; e.target.value = ""; if (f) { upload(f); } };
    var drop = $("nd-ai-drop");
    ["dragenter", "dragover"].forEach(function (n) { drop.addEventListener(n, function (e) { e.preventDefault(); drop.classList.add("over"); }); });
    ["dragleave", "drop"].forEach(function (n) { drop.addEventListener(n, function (e) { e.preventDefault(); drop.classList.remove("over"); }); });
    drop.addEventListener("drop", function (e) { var f = e.dataTransfer && e.dataTransfer.files[0]; if (f) { upload(f); } });
    var last = $("nd-ai-open-last");
    if (last) { last.onclick = function () { follow(Number(last.dataset.id)); }; }
  }

  function upProgress(text, pct) {
    var n = $("nd-ai-up");
    if (!n) { return; }
    n.innerHTML = '<div class="nd-di-bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="' + (pct | 0) + '"><span style="width:' + (pct | 0) + '%"></span></div><p class="nd-stats-note">' + esc(text) + "</p>";
  }

  function xhrUpload(file) {
    return new Promise(function (resolve) {
      var x = new XMLHttpRequest();
      x.open("POST", "/api/archive-import/uploads?name=" + encodeURIComponent(file.name));
      x.upload.onprogress = function (e) { if (e.lengthComputable) { var p = Math.round(100 * e.loaded / e.total); upProgress(p >= 100 ? "Listing the archive…" : "Uploading " + file.name + " · " + p + "%", p); } };
      x.onload = function () { var d = {}; try { d = JSON.parse(x.responseText || "{}"); } catch (e) { /* not JSON */ } resolve({ ok: x.status >= 200 && x.status < 300, status: x.status, data: d }); };
      x.onerror = function () { resolve({ ok: false, status: 0, data: { detail: "The upload was interrupted." } }); };
      x.send(file);
    });
  }

  async function upload(file) {
    var lim = S.opts.limits;
    if (file.size > lim.max_upload_mb * 1048576) { say(file.name + " is " + core.formatSize(file.size) + "; the limit is " + lim.max_upload_mb + " MB.", true); return; }
    say("");
    upProgress("Uploading " + file.name + "…", 0);
    var r;
    if (file.size > lim.chunk_over_mb * 1048576 && typeof root.ndChunkedUpload === "function") {
      // a proxy may cap one request: the file goes in parts and the server joins them
      try {
        var data = await root.ndChunkedUpload(file, { directUrl: "/api/archive-import/uploads", chunkUrl: "/api/archive-import/uploads/chunk", completeUrl: "/api/archive-import/uploads/complete", onProgress: function (p) { upProgress(p.phase === "upload" ? "Uploading " + file.name + " · " + p.percent + "%" : "Putting the parts together and listing the archive…", p.percent || 100); } });
        r = { ok: true, status: 200, data: data };
      } catch (e) { r = { ok: false, status: 0, data: { detail: String(e && e.message || e) } }; }
    } else {
      r = await xhrUpload(file);
    }
    if (!r.ok) { var n = $("nd-ai-up"); if (n) { n.innerHTML = ""; } say((r.data && r.data.detail) || "The archive could not be uploaded.", true); return; }
    say("");
    show(r.data);
  }

  // ── step 2: the inventory ──────────────────────────────────────────────────────────────────────────────────────

  function show(v) {
    S.view = v; S.batch = v.batch;
    var b = v.batch;
    if (b.status === "listed") { S.items = v.items || []; S.original = {}; S.items.forEach(function (i) { S.original[i.idx] = i.choice || ""; }); S.aiReady = !!v.ai_ready; S.expanded = S.expanded || {}; return inventory(); }
    if (b.status === "extracting") { return progress(v); }
    if (b.status === "review") { return toReview(v); }
    return ended(v);
  }

  function selectHtml(it) {
    var allowed = core.allowedOf(it), eff = core.effectiveOf(it, S.aiReady);
    if (allowed.length < 2) { return '<span class="nd-ai-fixed">Skipped</span>'; }
    return '<select class="nd-ai-sel" aria-label="What to do with ' + attr(it.path) + '">' + allowed.map(function (c) { return '<option value="' + attr(c) + '"' + (c === eff ? " selected" : "") + ">" + esc(core.choiceLabel(c)) + (!it.choice && c === eff ? " (default)" : "") + "</option>"; }).join("") + "</select>";
  }

  function fileRow(it) {
    var name = String(it.path).split("/").pop();
    var grey = it.reason || it.default_note || "";
    var warn = (it.warnings || []).map(function (w) { return " ⚠ " + esc(w); }).join("");
    return '<li class="nd-ai-file cls-' + attr(it.class) + '" data-idx="' + attr(it.idx) + '"><span class="nd-ai-ico" aria-hidden="true">' + core.classIcon(it.class) + '</span><span class="nd-ai-name" title="' + attr(it.path) + '">' + esc(name) + '</span><span class="nd-ai-size">' + esc(core.formatSize(it.size)) + "</span>" + selectHtml(it) +
      (grey || warn ? '<span class="nd-ai-why">' + esc(grey) + warn + "</span>" : "") + "</li>";
  }

  function folderHtml(node) {
    var open = !!S.expanded[node.path];
    var classes = Object.keys(node.byClass).map(function (c) { return node.byClass[c] + " " + (c === "ndexport" ? "from an nd-world export" : c); }).join(", ");
    return '<li class="nd-ai-folder"><div class="nd-ai-frow"><button type="button" class="nd-ai-tog" data-path="' + attr(node.path) + '" aria-expanded="' + open + '" aria-label="' + attr((open ? "Collapse " : "Expand ") + node.name) + '">' + (open ? "▾" : "▸") + "</button>" +
      '<span class="nd-ai-name">📁 ' + esc(node.name) + '</span><span class="nd-ai-size">' + node.count + (node.count === 1 ? " file · " : " files · ") + esc(core.formatSize(node.size)) + "</span>" +
      '<select class="nd-ai-fsel" data-path="' + attr(node.path) + '" aria-label="Set a choice for everything in ' + attr(node.name) + '"><option value="">Set all in this folder…</option><option value="skip">Skip all</option><option value="structured">Make entities from all notes (no AI)</option><option value="ai">Read all documents with the AI</option><option value="default">Back to the defaults</option></select>' +
      '<span class="nd-ai-why">' + esc(classes) + "</span></div>" + (open ? listHtml(node) : "") + "</li>";
  }

  function listHtml(node) {
    return '<ul class="nd-ai-list">' + node.folders.map(folderHtml).join("") + node.files.map(fileRow).join("") + "</ul>";
  }

  function treeHtml() {
    S.tree = core.buildTree(S.items);
    return listHtml(S.tree);
  }

  function summary() {
    var n = $("nd-ai-summary");
    if (!n) { return; }
    var c = core.countsOf(S.items, S.aiReady);
    n.textContent = core.summaryText(c, S.view && S.view.estimate);
    var go = $("nd-ai-go");
    if (go) { go.disabled = ((c.byChoice.ai || 0) + (c.byChoice.open || 0) + (c.byChoice.structured || 0) + (c.byChoice.picture || 0) + (c.byChoice.clip || 0) === 0) || (c.byChoice.ai > 0 && !S.aiReady); }
    var ol = $("nd-ai-opts-label");
    if (ol) { ol.textContent = core.optionsLabel(c); }
    var warn = $("nd-ai-warn");
    if (warn) { var e = S.view && S.view.estimate; warn.textContent = e && e.warning ? e.warning : ""; }
  }

  function encodingHtml(b) {
    if (b.format !== "zip") { return ""; }
    var encs = [["utf8", "UTF-8"], ["cp866", "CP866 (Russian DOS / Windows Explorer)"], ["cp1251", "CP1251 (Russian Windows)"], ["cp437", "CP437 (old DOS)"]];
    return '<label class="nd-ai-enc">Names look wrong? Try: <select id="nd-ai-enc" aria-label="Character set of the file names">' + encs.map(function (e) { return '<option value="' + e[0] + '"' + (e[0] === b.name_encoding ? " selected" : "") + ">" + esc(e[1]) + (e[0] === b.name_encoding ? " (in use)" : "") + "</option>"; }).join("") + "</select></label>";
  }

  // "Set all files to…": one method for every file of a kind (or all), where its list allows it.
  function bulkHtml() {
    var groups = core.BULK_GROUPS.filter(function (g) { return g[0] === "all" || S.items.some(function (i) { return core.inGroup(i, g[0]); }); }).map(function (g) { return '<option value="' + attr(g[0]) + '">' + esc(g[1]) + "</option>"; }).join("");
    return '<div class="nd-ai-bulk"><label>Set <select id="nd-ai-bgroup" aria-label="Which files">' + groups + '</select></label><label>to <select id="nd-ai-bmethod" aria-label="Which method">' +
      '<option value="ai">Read with the AI</option><option value="structured">Make entities (no AI)</option><option value="attach">Attach to the entity it matches</option><option value="map">Import as a map</option><option value="skip">Skip</option><option value="default">Back to the defaults</option></select></label>' +
      '<button type="button" id="nd-ai-bapply">Set</button><span class="nd-ai-bmsg" id="nd-ai-bmsg" role="status"></span></div>';
  }

  // Presets (IM-24): they set the choices of the files and a few options, nothing else.
  function presetHtml() {
    return '<div class="nd-ai-presets"><label>Preset <select id="nd-ai-preset" aria-label="Preset"><option value="">— choose a preset —</option>' + core.PRESETS.map(function (p) { return '<option value="' + attr(p[0]) + '" title="' + attr(p[2]) + '">' + esc(p[1]) + "</option>"; }).join("") + '</select></label><span class="nd-ai-bmsg" id="nd-ai-pmsg" role="status"></span></div>';
  }

  // The folder mapping box (IM-24): a kind, tags and a target folder per folder of notes, filled in from what the world remembers.
  function mappingHtml(o) {
    if (!S.mapRows || !S.mapRows.length) { return ""; }
    var remembered = S.mapRows.some(function (r) { return r.remembered; });
    var kindOpts = function (cur) { return '<option value="">— by the note or its folder —</option>' + o.kinds.map(function (k) { return '<option value="' + attr(k.id) + '"' + (k.id === cur ? " selected" : "") + ">" + esc(k.label) + "</option>"; }).join(""); };
    return '<fieldset class="nd-ai-map"><legend>Folder mapping</legend><p class="nd-stats-sub">' + (remembered ? "Filled in from your earlier imports into this world. " : "") + "A note's own kind always wins. What you set here is remembered for the next archive.</p>" +
      S.mapRows.map(function (r, i) {
        return '<div class="nd-ai-maprow" data-i="' + i + '"><span class="nd-ai-name" title="' + attr(r.folder) + '">📁 ' + esc(r.folder) + ' <small>(' + r.count + ')</small></span>' +
          '<select class="nd-ai-mkind" aria-label="Kind for ' + attr(r.folder) + '">' + kindOpts(r.kind) + "</select>" +
          '<input class="nd-ai-mtags" placeholder="tags" aria-label="Tags for ' + attr(r.folder) + '" maxlength="200" value="' + attr(r.tags) + '">' +
          '<input class="nd-ai-mto" placeholder="put in folder" aria-label="Folder in the world for ' + attr(r.folder) + '" maxlength="200" value="' + attr(r.to_folder) + '"></div>';
      }).join("") + "</fieldset>";
  }

  function optionsHtml() {
    var o = S.docOpts;
    if (!o) { return ""; }
    var kinds = o.kinds.map(function (k) { var on = ["race", "profession", "feat"].indexOf(k.id) < 0; return '<label class="nd-stats-opt"><input type="checkbox" class="nd-ai-kindbox" value="' + attr(k.id) + '"' + (on ? " checked" : "") + "> " + esc((k.icon || "") + " " + k.label) + "</label>"; }).join("");
    var kindOpts = o.kinds.map(function (k) { return '<option value="' + attr(k.id) + '"' + (k.id === "note" ? " selected" : "") + ">" + esc(k.label) + "</option>"; }).join("");
    var folders = (o.folders || []).map(function (f) { return '<option value="' + attr(f) + '">'; }).join("");
    return '<details class="nd-ai-opts"><summary id="nd-ai-opts-label">' + esc(core.optionsLabel(core.countsOf(S.items, S.aiReady))) + '</summary><fieldset class="nd-di-kinds"><legend>What to extract</legend><div class="nd-di-kindgrid">' + kinds + "</div></fieldset>" +
      '<div class="nd-stats-grid">' +
      '<label>How to split <select id="nd-ai-split"><option value="ai">The AI decides</option><option value="heading">One entity per heading</option><option value="heading_noai">One entity per heading, no AI</option><option value="list">One per list item or table row</option></select></label>' +
      root.ndDocImportCore.headingOptionsHtml("nd-ai") +
      root.ndDocImportCore.similarOptionsHtml("nd-ai") +
      '<label>Kind when unclear <select id="nd-ai-default">' + kindOpts + "</select></label>" +
      '<label>Tags to add <input id="nd-ai-tags" placeholder="harbor, session 4" maxlength="200"></label>' +
      '<label>Folder <input id="nd-ai-folder" list="nd-ai-folders" placeholder="Imports/Harbor" maxlength="200"><datalist id="nd-ai-folders">' + folders + "</datalist></label>" +
      '<label>Who can see them <select id="nd-ai-vis"><option value="gm">GM only (default)</option><option value="players">Visible to players</option></select></label>' +
      '<label>Language <input id="nd-ai-lang" placeholder="follow the document" maxlength="40"></label>' +
      '<label>AI model <select id="nd-ai-model">' + root.ndDocImportCore.modelOptionsHtml(S.model ? [{ id: S.model }] : [], o.model_default, S.model || "") + "</select></label>" +
      '<label>Thinking <select id="nd-ai-think"><option value="">The model\'s default</option><option value="low">Little</option><option value="medium">Some</option><option value="high">A lot (slower)</option></select></label></div>' +
      mappingHtml(o) +
      '<label class="nd-stats-wide">Instruction <textarea id="nd-ai-instr" rows="2" maxlength="1500" placeholder="These are my session notes, mostly NPCs."></textarea></label>' +
      '<label class="nd-stats-wide">When a name matches an entity you already have <select id="nd-ai-mode"><option value="update">Offer to update it (merge)</option><option value="create">Always create a new entity</option></select></label>' +
      ((S.view && S.view.batch && S.view.batch.nd_export) ? '<label class="nd-stats-wide">Merge mode (nd-world export) <select id="nd-ai-merge"><option value="update">Update what changed, add what is new</option><option value="new_only">Add new only (leave changed entries alone)</option></select></label>' : "") + ((S.view && S.view.counts && S.view.counts.by_class && S.view.counts.by_class.ndexport) ? '<label class="nd-stats-wide"><input type="checkbox" id="nd-ai-keepvis"> Keep the “visible to players” saved in the nd-world export (off: everything imported is GM-only)</label>' : "") + "</details>";
  }

  function formValues() {
    var v = function (id) { var e = $(id); return e ? e.value : ""; };
    return { kinds: Array.prototype.map.call(document.querySelectorAll(".nd-ai-kindbox:checked"), function (c) { return c.value; }), split: v("nd-ai-split"), default_kind: v("nd-ai-default"), tags: v("nd-ai-tags"), folder: v("nd-ai-folder"), visibility: v("nd-ai-vis"), language: v("nd-ai-lang"), model: v("nd-ai-model"), instruction: v("nd-ai-instr"), mode: v("nd-ai-mode"), merge: $("nd-ai-merge") ? v("nd-ai-merge") : "", think: v("nd-ai-think"), ai_fill: !!($("nd-ai-aifill") && $("nd-ai-aifill").checked), heading_level: v("nd-ai-hlevel"), similar_min: v("nd-ai-similar"), keep_visibility: !!($("nd-ai-keepvis") && $("nd-ai-keepvis").checked), folder_map: S.mapRows ? core.folderMapPayload(S.mapRows, S.opts && S.opts.profile) : undefined };
  }

  function inventory() {
    var b = S.batch, v = S.view;
    var ignored = S.items.filter(function (i) { return i.class === "ignored"; }).length;
    if (S.items.length <= 60) { var t = core.buildTree(S.items); (function open(n) { var onlyJunk = Object.keys(n.byClass).length === 1 && n.byClass.ignored; if (!onlyJunk) { S.expanded[n.path] = true; } n.folders.forEach(open); })(t); }
    S.mapRows = core.mappingRows(S.items, S.opts && S.opts.profile, S.docOpts ? S.docOpts.kinds.map(function (k) { return k.id; }) : null);
    body().innerHTML = '<p class="nd-stats-sub"><strong>' + esc(b.name) + "</strong> · " + esc(b.format.toUpperCase()) + " · " + esc(core.formatSize(b.size)) + " · " + S.items.length.toLocaleString("en-US") + " files" + (ignored ? " (" + ignored + " of them junk, skipped)" : "") + "." + (b.note ? " " + esc(b.note) : "") + "</p>" +
      (b.same_archive ? '<p class="nd-stats-sub" id="nd-ai-same" role="status">♻ ' + esc(b.same_archive.text) + "</p>" : "") +
      (b.nd_export ? '<p class="nd-stats-sub" id="nd-ai-ndbanner">📦 ' + esc(b.nd_export.text) + "</p>" : "") +
      (b.theme_bundle ? '<div class="nd-stats-sub nd-ai-theme" id="nd-ai-theme"><p>🎨 This archive carries the world’s look (theme.ndtheme).</p><label><input type="checkbox" id="nd-ai-fonts"> I may use the fonts in this file</label> <button type="button" id="nd-ai-themego">Make it my theme draft</button><p id="nd-ai-themesaid" role="status"></p></div>' : "") +
      encodingHtml(b) +
      '<p class="nd-stats-note nd-ai-summary" id="nd-ai-summary" role="status"></p><p class="nd-stats-err" id="nd-ai-warn" role="alert"></p>' +
      presetHtml() + bulkHtml() + '<div id="nd-ai-tree" class="nd-ai-tree">' + treeHtml() + "</div>" + optionsHtml() +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-ai-go">Start import</button><button type="button" id="nd-ai-discard">Discard this archive</button></div>';
    summary();
    wireInventory();
    loadModels();
    if ($("nd-ai-split")) { $("nd-ai-split").onchange = function () { root.ndDocImportCore.toggleHeadingOptions("nd-ai"); }; root.ndDocImportCore.toggleHeadingOptions("nd-ai"); }
    if (v && v.view_note) { say(v.view_note); }
  }

  // The models the AI Chat tab lists, for the "AI model" select (the choice is kept while the dialog redraws).
  async function loadModels() {
    var sel = $("nd-ai-model");
    if (!sel) { return; }
    sel.onchange = function () { S.model = sel.value; };
    var r = await api("GET", "/api/ai/models");
    if (r.ok && r.data && $("nd-ai-model") === sel) { sel.innerHTML = root.ndDocImportCore.modelOptionsHtml(r.data.models, S.docOpts && S.docOpts.model_default, S.model || ""); }
  }

  function saveChoices() {
    // the difference is worked out when the earlier save has finished, so a quick skip-then-default is not lost
    S.saving = S.saving.then(async function () {
      var sent = core.choicesPayload(S.items, S.original).items.slice();
      if (!sent.length) { return; }
      var r = await api("POST", "/api/archive-import/batches/" + S.batch.id + "/choices", { items: sent });
      if (!r.ok) { say((r.data && r.data.detail) || "The choice could not be saved.", true); return; }
      sent.forEach(function (c) { S.original[c.idx] = c.choice; });
      S.view = Object.assign({}, S.view, { estimate: r.data.estimate });
      summary();
    });
    return S.saving;
  }

  function nodeAt(path) {
    var n = S.tree;
    if (!path) { return n; }
    path.split("/").forEach(function (part, i, all) { var p = all.slice(0, i + 1).join("/"); n = n && n.folders.filter(function (f) { return f.path === p; })[0]; });
    return n;
  }

  // TH-09: the archive's look becomes a theme draft; it is applied (or not) on the world's theme page
  function wireTheme() {
    var go = $("nd-ai-themego");
    if (!go) { return; }
    go.onclick = async function () {
      var said = $("nd-ai-themesaid");
      go.disabled = true;
      said.textContent = "Reading the look…";
      var r = await api("POST", "/api/archive-import/batches/" + S.batch.id + "/theme", { font_rights: $("nd-ai-fonts").checked });
      go.disabled = false;
      var notes = (r.data.notes || []).map(function (n) { return "<li>" + esc(n.text) + "</li>"; }).join("");
      said.innerHTML = esc(r.data.detail || "The look could not be read.") + (r.ok && r.data.url ? ' <a href="' + attr(r.data.url) + '" target="_blank" rel="noopener">Open the theme page to preview and apply it</a>' : "") + (notes ? "<ul>" + notes + "</ul>" : "");
    };
  }

  function wireInventory() {
    wireTheme();
    var tree = $("nd-ai-tree");
    tree.addEventListener("click", function (e) {
      var t = e.target.closest(".nd-ai-tog");
      if (!t) { return; }
      S.expanded[t.dataset.path] = !S.expanded[t.dataset.path];
      tree.innerHTML = treeHtml();
    });
    tree.addEventListener("change", function (e) {
      var t = e.target;
      if (t.classList.contains("nd-ai-sel")) {
        var idx = Number(t.closest(".nd-ai-file").dataset.idx), it = S.items.filter(function (i) { return i.idx === idx; })[0];
        if (it) { it.choice = t.value; saveChoices(); summary(); }
      } else if (t.classList.contains("nd-ai-fsel")) {
        var node = nodeAt(t.dataset.path), val = t.value === "default" ? "" : t.value;
        if (!node || (!t.value)) { return; }
        var r = core.applyFolderChoice(node, val);
        if (r.skipped) { say(r.changed.length + " files changed; " + r.skipped + " cannot be given that choice (for example pictures cannot be read by the AI).", false); } else { say(""); }
        tree.innerHTML = treeHtml(); saveChoices(); summary();
      }
    });
    $("nd-ai-preset").onchange = function () {
      var val = $("nd-ai-preset").value, r = val ? core.presetChoices(val, S.items) : null;
      if (!r) { return; }
      S.items.forEach(function (it) { if (Object.prototype.hasOwnProperty.call(r.choices, it.idx)) { it.choice = r.choices[it.idx]; } });
      var set = function (id, v) { var e = $(id); if (e && v != null) { e.value = v; } };
      set("nd-ai-split", r.options.split); set("nd-ai-default", r.options.default_kind); set("nd-ai-tags", r.options.tags);
      if (r.options.split && root.ndDocImportCore) { root.ndDocImportCore.toggleHeadingOptions("nd-ai"); }
      $("nd-ai-pmsg").textContent = r.label + ": " + r.changed + (r.changed === 1 ? " file" : " files") + " set. " + r.hint + (/AI/.test(r.hint) && !S.aiReady ? " (The AI is not set up, so documents stay skipped.)" : "");
      tree.innerHTML = treeHtml(); saveChoices(); summary();
    };
    var map = document.querySelector(".nd-ai-map");
    if (map) {
      var upd = function (e) {
        var row = e.target.closest(".nd-ai-maprow"); if (!row) { return; }
        var r = S.mapRows[Number(row.dataset.i)]; if (!r) { return; }
        r.kind = row.querySelector(".nd-ai-mkind").value; r.tags = row.querySelector(".nd-ai-mtags").value; r.to_folder = row.querySelector(".nd-ai-mto").value;
      };
      map.addEventListener("input", upd); map.addEventListener("change", upd);
    }
    $("nd-ai-bapply").onclick = function () {
      var r = core.applyBulkChoice(S.items, $("nd-ai-bgroup").value, $("nd-ai-bmethod").value);
      $("nd-ai-bmsg").textContent = core.bulkText(r);
      tree.innerHTML = treeHtml(); saveChoices(); summary();
    };
    var enc = $("nd-ai-enc");
    if (enc) { enc.onchange = async function () { var r = await api("POST", "/api/archive-import/batches/" + S.batch.id + "/encoding", { encoding: enc.value }); if (!r.ok) { say(r.data.detail, true); return; } say(""); S.expanded = {}; show(r.data); }; }
    $("nd-ai-go").onclick = startNow;
    $("nd-ai-discard").onclick = async function () { if (!confirm("Delete this uploaded archive from the server? Nothing was added to your world.")) { return; } await api("POST", "/api/archive-import/batches/" + S.batch.id + "/discard", {}); S.batch = null; say("Discarded. The archive was deleted."); start(); };
  }

  async function startNow() {
    $("nd-ai-go").disabled = true;
    await saveChoices();
    var r = await api("POST", "/api/archive-import/batches/" + S.batch.id + "/start", { options: core.startOptions(formValues()) });
    if (!r.ok) { say((r.data && r.data.detail) || "The server refused to start.", true); summary(); return; }
    say("");
    follow(S.batch.id);
  }

  // ── step 3: unpacking ──────────────────────────────────────────────────────────────────────────────────────────

  function follow(id) {
    S.failures = 0;
    if (S.poll) { clearTimeout(S.poll); }
    tick(id);
  }

  async function tick(id) {
    var r = await api("GET", "/api/archive-import/batches/" + id);
    if (!r.ok) {
      S.failures += 1;
      say(r.status === 404 ? "This import is gone." : "The server did not answer; trying again…", r.status === 404);
      if (r.status !== 404 && dlg() && dlg().open) { S.poll = setTimeout(function () { tick(id); }, core.pollDelay(S.failures)); }
      return;
    }
    S.failures = 0;
    show(r.data);
    if (r.data.batch.status === "extracting" && dlg() && dlg().open) { S.poll = setTimeout(function () { tick(id); }, core.pollDelay(0)); }
  }

  function progress(v) {
    var b = v.batch, items = v.items || [];
    var chosen = items.filter(function (i) { return ["queued", "extracting", "extracted", "failed"].indexOf(i.status) >= 0; });
    var done = chosen.filter(function (i) { return i.status === "extracted" || i.status === "failed"; }).length;
    var pct = chosen.length ? Math.round(100 * done / chosen.length) : 0;
    body().innerHTML = '<p class="nd-stats-sub">You can close this window: the unpacking goes on, and Import from an archive shows it again.</p>' +
      '<div class="nd-di-bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="' + pct + '"><span style="width:' + pct + '%"></span></div>' +
      '<p class="nd-stats-note" role="status">⏳ ' + esc(done + " of " + chosen.length + " files") + " · " + esc(b.note || "Unpacking…") + "</p>" +
      '<ul class="nd-ai-list">' + chosen.filter(function (i) { return i.status === "failed"; }).map(function (i) { return '<li class="nd-ai-file"><span class="nd-ai-name">' + esc(i.path) + '</span><span class="nd-ai-why nd-stats-err">' + esc(i.note) + "</span></li>"; }).join("") + "</ul>" +
      '<div class="nd-stats-actions"><button type="button" id="nd-ai-stop">Stop</button></div>';
    $("nd-ai-stop").onclick = async function () { await api("POST", "/api/archive-import/batches/" + b.id + "/cancel", {}); tick(b.id); };
  }

  function failedList(v) {
    var f = (v.items || []).filter(function (i) { return i.status === "failed"; });
    return f.length ? '<h4>These files could not be read</h4><ul class="nd-ai-list">' + f.map(function (i) { return '<li class="nd-ai-file"><span class="nd-ai-name" title="' + attr(i.path) + '">' + esc(i.path) + '</span><span class="nd-ai-why nd-stats-err">' + esc(i.note) + "</span></li>"; }).join("") + "</ul>" : "";
  }

  function toReview(v) {
    var jid = v.batch.doc_job_id;
    var failed = failedList(v);
    if (!failed && root.ndDocImport && root.ndDocImport.openJob) { close(); root.ndDocImport.openJob(jid); return; }
    body().innerHTML = '<p class="nd-stats-note" role="status"><strong>The documents are being read.</strong></p>' + failed +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-ai-review">Review the proposals</button><button type="button" id="nd-ai-discard">Discard this archive</button></div>';
    $("nd-ai-review").onclick = function () { if (root.ndDocImport && root.ndDocImport.openJob) { close(); root.ndDocImport.openJob(jid); } else { location.href = "/kind/character"; } };
    $("nd-ai-discard").onclick = async function () { await api("POST", "/api/doc-import/jobs/" + jid + "/discard", {}); S.batch = null; start(); };
  }

  function ended(v) {
    var b = v.batch;
    var again = b.status === "interrupted" || b.status === "error";
    body().innerHTML = '<p class="' + (b.status === "error" || b.status === "refused" ? "nd-stats-err" : "nd-stats-note") + '" role="status">' + esc(b.error || core.statusText(b)) + "</p>" + failedList(v) +
      '<div class="nd-stats-actions">' + (again ? '<button type="button" class="btn-save" id="nd-ai-cont">Continue</button>' : "") +
      (again ? '<button type="button" id="nd-ai-discard">Discard this archive</button>' : "") + '<button type="button" id="nd-ai-new">Import another archive</button></div>';
    var c = $("nd-ai-cont");
    if (c) { c.onclick = async function () { var r = await api("POST", "/api/archive-import/batches/" + b.id + "/continue", {}); if (!r.ok) { say(r.data.detail, true); return; } say(""); follow(b.id); }; }
    var d = $("nd-ai-discard");
    if (d) { d.onclick = async function () { await api("POST", "/api/archive-import/batches/" + b.id + "/discard", {}); say("Discarded. The archive was deleted."); S.batch = null; start(); }; }
    $("nd-ai-new").onclick = function () { S.batch = null; start(); };
  }

  // ── opening ─────────────────────────────────────────────────────────────────────────────────────────────────────

  async function start() {
    var r = await api("GET", "/api/archive-import/options");
    if (!r.ok) { body().innerHTML = '<p class="nd-stats-err">' + esc((r.data && r.data.detail) || "The archive import is not available.") + "</p>"; return; }
    S.opts = r.data;
    var d = await api("GET", "/api/doc-import/options");
    S.docOpts = d.ok ? d.data : null;
    S.aiReady = !!(d.ok && d.data.ai_ready);
    var a = r.data.active_batch, banner = "";
    if (a) { banner = '<p class="nd-di-banner">You have an archive import in progress. <button type="button" id="nd-ai-open-last" data-id="' + attr(a.id) + '">Open it</button></p>'; }
    setup(banner);
  }

  async function open() {
    build();
    dlg().showModal();
    say("");
    await start();
  }

  root.ndArchiveImport = { open: open };
  document.addEventListener("click", function (e) {
    var b = e.target.closest && e.target.closest("[data-archive-import]");
    if (b) { e.preventDefault(); open(); }
  });
})(typeof window !== "undefined" ? window : globalThis);
