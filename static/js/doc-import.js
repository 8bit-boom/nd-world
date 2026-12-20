"use strict";
// "Import from a document" (docs/DOCUMENT_IMPORT.md): the GM adds .md / .txt / .docx / .pdf files, chooses what to extract, the server reads them with the
// local AI in a job that survives closing the page, and the GM reviews the proposals before anything is written. GM only (the routes are too).
(function (root) {
  var core = root.ndDocImportCore;
  var $ = function (id) { return document.getElementById(id); };
  var esc = core.esc, attr = core.escAttr;
  var S = { opts: null, files: [], job: 0, state: [], view: null, poll: null, failures: 0, filter: { kind: "", text: "", onlyWarn: false, onlyDupes: false, onlyChanged: false }, busy: false, group: "none", shown: {}, open: {}, cursor: "" };

  async function api(method, url, body, raw) {
    var init = { method: method, credentials: "same-origin" };
    if (raw !== undefined) { init.body = raw; } else if (body !== undefined) { init.headers = { "Content-Type": "application/json" }; init.body = JSON.stringify(body); }
    var r;
    try { r = await fetch(url, init); } catch (e) { return { ok: false, status: 0, data: { detail: "The server could not be reached." } }; }
    var d = await r.json().catch(function () { return {}; });
    return { ok: r.ok, status: r.status, data: d };
  }

  function say(t, bad) { var n = $("nd-di-msg"); if (n) { n.textContent = t || ""; n.className = "nd-stats-note" + (bad ? " nd-stats-err" : ""); } }
  function body() { return $("nd-di-body"); }

  function build() {
    if ($("nd-di-dialog")) { return; }
    var d = document.createElement("dialog");
    d.id = "nd-di-dialog"; d.className = "nd-stats nd-di";
    d.setAttribute("aria-label", "Import entities from a document");
    d.innerHTML = '<form method="dialog" class="nd-stats-head"><h3>📄 Import from a document</h3><button type="button" id="nd-di-close" aria-label="Close">✕</button></form>' +
      '<div id="nd-di-body"></div><p class="nd-stats-note" id="nd-di-msg" role="status" aria-live="polite"></p>';
    document.body.appendChild(d);
    $("nd-di-close").onclick = close;
  }

  function close() {
    if (S.poll) { clearTimeout(S.poll); S.poll = null; }
    var d = $("nd-di-dialog");
    if (d && d.open) { d.close(); }
  }

  // ── step 1: the documents and the options ──────────────────────────────────────────────────────────────────────

  function setup(banner) {
    var o = S.opts;
    var kinds = o.kinds.map(function (k) {
      var on = ["race", "profession", "feat"].indexOf(k.id) < 0;
      return '<label class="nd-stats-opt"><input type="checkbox" class="nd-di-kindbox" value="' + attr(k.id) + '"' + (on ? " checked" : "") + "> " + esc((k.icon || "") + " " + k.label) + "</label>";
    }).join("");
    var kindOpts = o.kinds.map(function (k) { return '<option value="' + attr(k.id) + '"' + (k.id === "note" ? " selected" : "") + ">" + esc(k.label) + "</option>"; }).join("");
    var folders = (o.folders || []).map(function (f) { return '<option value="' + attr(f) + '">'; }).join("");
    var lim = o.limits;
    body().innerHTML = (banner || "") +
      '<p class="nd-stats-sub">The AI reads your documents (' + esc(o.formats.join(" ")) + ') part by part and proposes entities. Nothing is added to your world until you review the list and press Import. Up to ' + lim.max_files + " files of " + lim.max_file_mb + " MB. Scanned PDFs (no text) and old .doc files cannot be read: save them as .docx or PDF with text.</p>" +
      (o.ai_ready ? "" : '<p class="nd-stats-err">The AI is not set up yet: choose a model in Settings first.</p>') +
      '<label class="nd-stats-wide">Documents <input id="nd-di-file" type="file" multiple accept=".md,.markdown,.txt,.docx,.pdf,.rtf,.odt,.html,.htm,.doc"></label>' +
      '<ul class="nd-di-files" id="nd-di-files" aria-live="polite"></ul>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="nd-di-keep"> Keep the document as a file (Workbench › Document imports). Tick this before adding the files.</label>' +
      '<fieldset class="nd-di-kinds"><legend>What to extract</legend><div class="nd-di-kindgrid">' + kinds + "</div></fieldset>" +
      '<div class="nd-stats-grid">' +
      '<label>How to split <select id="nd-di-split"><option value="ai">The AI decides</option><option value="heading">One entity per heading</option><option value="heading_noai">One entity per heading, no AI</option><option value="list">One per list item or table row</option></select></label>' +
      core.headingOptionsHtml("nd-di") +
      core.similarOptionsHtml("nd-di") +
      '<label>Kind when unclear <select id="nd-di-default">' + kindOpts + "</select></label>" +
      '<label>Tags to add <input id="nd-di-tags" placeholder="harbor, session 4" maxlength="200"></label>' +
      '<label>Folder <input id="nd-di-folder" list="nd-di-folders" placeholder="Imports/Harbor" maxlength="200"><datalist id="nd-di-folders">' + folders + "</datalist></label>" +
      '<label>Who can see them <select id="nd-di-vis"><option value="gm">GM only (default)</option><option value="players">Visible to players</option></select></label>' +
      '<label>Language <input id="nd-di-lang" placeholder="follow the document" maxlength="40"></label>' +
      '<label>AI model <select id="nd-di-model">' + core.modelOptionsHtml([], o.model_default, "") + "</select></label>" +
      "</div>" +
      '<label class="nd-stats-wide">Instruction <textarea id="nd-di-instr" rows="2" maxlength="1500" placeholder="These are my session notes, mostly NPCs."></textarea></label>' +
      '<label class="nd-stats-wide">When a name matches an entity you already have <select id="nd-di-mode"><option value="update">Offer to update it (merge)</option><option value="create">Always create a new entity</option></select></label>' +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-di-go"' + (o.ai_ready ? "" : " disabled") + '>Read the documents</button></div>';
    loadModels();
    $("nd-di-file").onchange = function (e) { addFiles(Array.prototype.slice.call(e.target.files)); e.target.value = ""; };
    $("nd-di-go").onclick = startJob;
    $("nd-di-split").onchange = function () { core.toggleHeadingOptions("nd-di"); };
    core.toggleHeadingOptions("nd-di");
    renderFiles();
    var open = $("nd-di-open-last");
    if (open) { open.onclick = function () { follow(Number(open.dataset.id)); }; }
  }

  // The models the AI Chat tab lists (GM only), so the GM may use another one for this import.
  async function loadModels() {
    var r = await api("GET", "/api/ai/models");
    var sel = $("nd-di-model");
    if (r.ok && r.data && sel) { var cur = sel.value; sel.innerHTML = core.modelOptionsHtml(r.data.models, S.opts && S.opts.model_default, cur); }
  }

  function renderFiles() {
    var ul = $("nd-di-files");
    if (!ul) { return; }
    ul.innerHTML = S.files.map(function (f, i) {
      var st = f.error ? '<span class="nd-stats-err">' + esc(f.error) + "</span>" : f.pending ? "Reading…" : esc(core.fileLine(f));
      var notes = (f.notes || []).map(function (n) { return '<div class="nd-stats-sub">⚠ ' + esc(n) + "</div>"; }).join("");
      return '<li class="nd-di-file"><strong>' + esc(f.name) + "</strong> <span>" + st + '</span> <button type="button" class="nd-di-rm" data-i="' + i + '" aria-label="Remove ' + attr(f.name) + '">✕</button>' + notes + "</li>";
    }).join("");
    Array.prototype.forEach.call(ul.querySelectorAll(".nd-di-rm"), function (b) {
      b.onclick = async function () {
        var f = S.files[Number(b.dataset.i)];
        if (f && f.id) { await api("POST", "/api/doc-import/files/" + f.id + "/remove", {}); }
        S.files.splice(Number(b.dataset.i), 1);
        renderFiles();
      };
    });
  }

  async function addFiles(list) {
    var keep = $("nd-di-keep") && $("nd-di-keep").checked;
    for (var i = 0; i < list.length; i++) {
      var file = list[i];
      if (S.files.filter(function (f) { return f.id; }).length >= S.opts.limits.max_files) { S.files.push({ name: file.name, error: "At most " + S.opts.limits.max_files + " files at a time." }); renderFiles(); continue; }
      if (file.size > S.opts.limits.max_file_mb * 1048576) { S.files.push({ name: file.name, error: file.name + " is " + core.mb(file.size) + "; the limit is " + S.opts.limits.max_file_mb + " MB per file." }); renderFiles(); continue; }
      var entry = { name: file.name, pending: true };
      S.files.push(entry);
      renderFiles();
      var r = await api("POST", "/api/doc-import/files?name=" + encodeURIComponent(file.name) + (keep ? "&keep=1" : ""), undefined, file);
      entry.pending = false;
      if (r.ok && r.data.file) { Object.assign(entry, r.data.file); } else { entry.error = (r.data && r.data.detail) || "The file could not be read."; }
      renderFiles();
    }
  }

  function formValues() {
    var v = function (id) { var e = $(id); return e ? e.value : ""; };
    return {
      kinds: Array.prototype.map.call(document.querySelectorAll(".nd-di-kindbox:checked"), function (c) { return c.value; }),
      split: v("nd-di-split"), default_kind: v("nd-di-default"), tags: v("nd-di-tags"), folder: v("nd-di-folder"), visibility: v("nd-di-vis"), language: v("nd-di-lang"),
      instruction: v("nd-di-instr"), mode: v("nd-di-mode"), model: v("nd-di-model"), ai_fill: !!($("nd-di-aifill") && $("nd-di-aifill").checked), heading_level: v("nd-di-hlevel"), similar_min: v("nd-di-similar"), keep_file: $("nd-di-keep") && $("nd-di-keep").checked,
    };
  }

  async function startJob() {
    var ids = S.files.filter(function (f) { return f.id && !f.error; }).map(function (f) { return f.id; });
    if (!ids.length) { say("Add at least one document first.", true); return; }
    var f = formValues();
    if (!f.kinds.length) { say("Tick at least one kind to extract.", true); return; }
    $("nd-di-go").disabled = true;
    var r = await api("POST", "/api/doc-import/jobs", core.startPayload(ids, f));
    $("nd-di-go").disabled = false;
    if (!r.ok) { say((r.data && r.data.detail) || "The server refused the import.", true); return; }
    say("");
    S.files = [];
    follow(r.data.job_id);
  }

  // ── step 2: progress ────────────────────────────────────────────────────────────────────────────────────────────

  function follow(jobId) {
    S.job = jobId; S.failures = 0;
    if (S.poll) { clearTimeout(S.poll); }
    tick();
  }

  async function tick() {
    var r = await api("GET", "/api/doc-import/jobs/" + S.job);
    if (!r.ok) {
      S.failures += 1;
      say(r.status === 404 ? "This import is gone." : "The server did not answer; trying again…", r.status === 404);
      if (r.status !== 404 && $("nd-di-dialog") && $("nd-di-dialog").open) { S.poll = setTimeout(tick, core.pollDelay(S.failures)); }
      return;
    }
    S.failures = 0;
    S.view = r.data;
    var v = r.data;
    if (v.status === "running") {
      progress(v);
      if ($("nd-di-dialog") && $("nd-di-dialog").open) { S.poll = setTimeout(tick, core.pollDelay(0)); }
      return;
    }
    if (v.status === "applied" || v.status === "undone") { return result(v); }
    if (v.review) { S.state = core.reviewState(v.review); S.filter = { kind: "", text: "", onlyWarn: false, onlyDupes: false, onlyChanged: false }; S.group = core.defaultGroup(S.state); S.shown = {}; S.open = {}; S.cursor = ""; return review(v); }
    body().innerHTML = '<p class="nd-stats-err">' + esc(v.error || v.note || "The import did not finish.") + "</p>" + problems(v) +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-di-cont">Continue</button><button type="button" id="nd-di-disc">Discard</button><button type="button" id="nd-di-again">Start over</button></div>';
    wireJobButtons();
  }

  function progress(v) {
    var pct = v.total ? Math.round(100 * (v.done | 0) / v.total) : 0;
    body().innerHTML = '<p class="nd-stats-sub">You can close this window: the import goes on, and Import from a document shows it again.</p>' +
      '<div class="nd-di-bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow="' + pct + '"><span style="width:' + pct + '%"></span></div>' +
      '<p class="nd-stats-note" role="status">⏳ ' + esc(core.progressText(v)) + "</p><p class=\"nd-stats-sub\">" + esc(v.note || "") + "</p>" +
      '<div class="nd-stats-actions"><button type="button" id="nd-di-stop">Stop</button></div>';
    $("nd-di-stop").onclick = async function () { await api("POST", "/api/doc-import/jobs/" + S.job + "/cancel", {}); tick(); };
  }

  function problems(v) {
    var ps = v.problems || [];
    if (!ps.length) { return ""; }
    return '<details class="nd-stats-said"><summary>What the model said (' + ps.length + ")</summary><ol>" + ps.map(function (p) {
      var last = (p.attempts || []).slice(-1)[0] || {};
      return "<li><strong>Part " + p.part + "</strong> " + esc(p.label || "") + " — " + esc(p.note || p.status) + (last.raw ? '<pre class="nd-stats-raw">' + esc(last.raw) + "</pre>" : "") + "</li>";
    }).join("") + "</ol></details>";
  }

  function wireJobButtons() {
    var b;
    if ((b = $("nd-di-cont"))) { b.onclick = async function () { var r = await api("POST", "/api/doc-import/jobs/" + S.job + "/continue", {}); if (!r.ok) { say(r.data.detail, true); return; } say(""); follow(S.job); }; }
    if ((b = $("nd-di-disc"))) { b.onclick = async function () { await api("POST", "/api/doc-import/jobs/" + S.job + "/discard", {}); say("Discarded. The document text was deleted."); S.job = 0; start(); }; }
    if ((b = $("nd-di-again"))) { b.onclick = async function () { if (S.job) { await api("POST", "/api/doc-import/jobs/" + S.job + "/discard", {}); } S.job = 0; start(); }; }
  }

  // ── step 3: the review list ─────────────────────────────────────────────────────────────────────────────────────

  function kindSelect(cur) {
    return S.opts.kinds.map(function (k) { return '<option value="' + attr(k.id) + '"' + (k.id === cur ? " selected" : "") + ">" + esc(k.label) + "</option>"; }).join("");
  }

  function source(r) {
    var bits = [];
    if (r.pages && r.pages.length) { bits.push("page" + (r.pages.length > 1 ? "s " : " ") + r.pages.join(", ")); }
    if (r.sections && r.sections.length) { bits.push("section " + r.sections.join("; ")); }
    var s = bits.join(" · ");
    if (r.structured) { s = (r.sourcePath || "archive file") + (r.folder ? " · folder " + r.folder : ""); }
    if (r.quote) { s += (s ? " · " : "") + "“" + r.quote + "”"; }
    return s;
  }

  var HOW = { explicit: "named in the file", name: "same name", folder: "same folder" };

  // The pictures and clips an archive import matched to this entry (GM only; the thumbnails come from the batch's private folder).
  function mediaHtml(r) {
    if (!r.media || !r.media.length || !S.batchId) { return ""; }
    return '<ul class="nd-di-media">' + r.media.slice(0, 6).map(function (m) {
      var how = HOW[m.how] || m.how;
      var label = esc(m.path) + " · " + esc(how) + (m.ready ? "" : " · not unpacked");
      if (m.class === "image" && m.ready) {
        return '<li title="' + attr(m.path + " · " + how) + '"><img loading="lazy" alt="' + attr(m.path) + '" width="48" height="48" src="/api/archive-import/batches/' + S.batchId + "/items/" + m.item_idx + '/thumb"><span>' + label + "</span></li>";
      }
      return "<li>" + (m.class === "audio" ? "🎵 " : "🖼 ") + "<span>" + label + "</span></li>";
    }).join("") + "</ul>";
  }

  function rowHtml(r) {
    var flags = r.warnings.map(function (w) { return '<li>⚠ ' + esc(w) + "</li>"; }).join("");
    if (r.confidence === "low" && !r.warnings.length) { flags += "<li>⚠ The model is not sure about this one.</li>"; }
    var ch = core.choices(r), cur = core.choiceValue(r);
    var dup = r.candidates.length || r.action !== "create"
      ? '<label class="nd-di-dup">Already in your world? <select class="nd-di-choice" aria-label="What to do with ' + attr(r.name) + '">' + ch.map(function (c) { return '<option value="' + attr(c.value) + '"' + (c.value === cur ? " selected" : "") + ">" + esc(c.label) + "</option>"; }).join("") + "</select></label>"
      : "";
    var strat = r.action === "merge" && r.target > 0
      ? '<div class="nd-di-strat"><label>How to merge <select class="nd-di-strategy" aria-label="How to merge ' + attr(r.name) + '">' + core.STRATEGIES.map(function (o) { return '<option value="' + o.value + '"' + (o.value === r.strategy ? " selected" : "") + ">" + esc(o.label) + "</option>"; }).join("") + '</select></label> <button type="button" class="nd-di-showdiff">Show the changes</button><div class="nd-di-diff" aria-live="polite"></div></div>'
      : "";
    return '<li class="nd-di-row' + (r.tick ? "" : " off") + '" data-id="' + attr(r.id) + '">' +
      '<div class="nd-di-top"><input type="checkbox" class="nd-di-pick" ' + (r.tick ? "checked" : "") + ' aria-label="Import ' + attr(r.name) + '">' +
      '<input class="nd-di-name" value="' + attr(r.name) + '" maxlength="256" aria-label="Name"><select class="nd-di-kind" aria-label="Kind">' + kindSelect(r.kind) + "</select></div>" +
      (r.structured ? '<p class="nd-stats-sub"><span class="nd-di-badge">No AI</span> Read from ' + esc(r.sourcePath || "the archive") + (r.mediaCount ? " · " + r.mediaCount + " picture(s)/clip(s)" : "") + "</p>" : "") +
      '<input class="nd-di-tags" value="' + attr(r.tags) + '" placeholder="tags, comma separated" aria-label="Tags">' +
      '<textarea class="nd-di-summary" rows="2" placeholder="Summary" aria-label="Summary">' + esc(r.summary) + "</textarea>" +
      (flags ? '<ul class="nd-stats-flags">' + flags + "</ul>" : "") + mediaHtml(r) + dup + strat +
      '<details class="nd-di-more"><summary>Text (' + r.bodyChars.toLocaleString("en-US") + " characters)" + (source(r) ? " · " + esc(source(r)) : "") + '</summary><textarea class="nd-di-body" rows="8" aria-label="Body">' + esc(r.body) + "</textarea></details></li>";
  }

  // The list, in groups of at most PAGE rows shown at a time (a long import has hundreds of rows).
  var PAGE = 100;
  function groupHtml(g, i, total) {
    var key = g.key, shown = S.shown[key] || PAGE, rows = g.rows.slice(0, shown);
    var ticked = g.rows.filter(function (r) { return r.tick && r.action !== "skip"; }).length;
    var more = g.rows.length > shown ? '<li class="nd-di-more-row"><button type="button" class="nd-di-showmore" data-g="' + attr(key) + '">Show ' + Math.min(PAGE, g.rows.length - shown) + " more (" + (g.rows.length - shown) + " not shown)</button></li>" : "";
    if (S.group === "none") { return rows.map(rowHtml).join("") + more; }
    var open = S.open[key] === undefined ? i < 3 || total <= 3 : S.open[key];
    return '<li class="nd-di-group"><details class="nd-di-grp" data-g="' + attr(key) + '"' + (open ? " open" : "") + "><summary>" + esc(g.label) + ' <span class="nd-di-badge">' + g.rows.length + " entries · " + ticked + ' ticked</span></summary><ul class="nd-di-list nd-di-sub">' + rows.map(rowHtml).join("") + more + "</ul></details></li>";
  }

  function listHtml() {
    var rows = core.filterRows(S.state, S.filter);
    if (!rows.length) { return '<li class="nd-stats-sub">Nothing matches this filter.</li>'; }
    var groups = core.groupRows(rows, S.group);
    return groups.map(function (g, i) { return groupHtml(g, i, groups.length); }).join("");
  }

  function shownIds() { return core.filterRows(S.state, S.filter).map(function (r) { return r.id; }); }

  function redraw() {
    var ul = $("nd-di-list");
    if (!ul) { return; }
    ul.innerHTML = listHtml();
    markCursor(false);
    summaryBar();
  }

  // ── the keys: j / k move, space ticks, e opens the text, / searches ────────────────────────────────────────────

  function markCursor(scroll) {
    var cur = document.querySelector(".nd-di-row.nd-di-cur");
    if (cur) { cur.classList.remove("nd-di-cur"); }
    if (!S.cursor) { return; }
    var rows = document.querySelectorAll(".nd-di-row");
    for (var i = 0; i < rows.length; i++) {
      if (rows[i].dataset.id === S.cursor) { rows[i].classList.add("nd-di-cur"); if (scroll && rows[i].scrollIntoView) { rows[i].scrollIntoView({ block: "nearest" }); } return; }
    }
  }

  function onKey(e) {
    var d = $("nd-di-dialog");
    if (!d || !d.open || !$("nd-di-list")) { return; }
    var t = e.target || {};
    var cmd = core.keyCommand(e.key, t.tagName, t.isContentEditable, e.ctrlKey || e.metaKey || e.altKey);
    if (!cmd) { return; }
    // a button or link has its own use of the space bar
    if (cmd === "tick" && (t.tagName === "BUTTON" || t.tagName === "A" || t.tagName === "SUMMARY")) { return; }
    var rendered = Array.prototype.map.call(document.querySelectorAll("#nd-di-list .nd-di-row"), function (li) { return li.dataset.id; });
    if (cmd === "search") { e.preventDefault(); $("nd-di-ftext").focus(); return; }
    if (cmd === "next" || cmd === "prev") { e.preventDefault(); S.cursor = core.moveCursor(rendered, S.cursor, cmd === "next" ? 1 : -1); markCursor(true); return; }
    var row = S.cursor && S.state.filter(function (r) { return r.id === S.cursor; })[0];
    if (!row) { return; }
    e.preventDefault();
    var li = document.querySelector('.nd-di-row[data-id="' + S.cursor.replace(/"/g, "") + '"]');
    if (cmd === "tick" && li) { row.tick = !row.tick; li.querySelector(".nd-di-pick").checked = row.tick; li.classList.toggle("off", !row.tick); summaryBar(); }
    if (cmd === "expand" && li) { var det = li.querySelector(".nd-di-more"); if (det) { det.open = !det.open; } }
  }

  // ── bulk changes on the ticked rows ──────────────────────────────────────────────────────────────────────────────

  function bulkBarHtml() {
    return '<div class="nd-di-bulk"><span>For the ticked ones:</span><select id="nd-di-bwhat" aria-label="What to change"><option value="kind">Set the kind</option><option value="folder">Set the folder</option><option value="tag">Add a tag</option><option value="action">Set what happens</option></select>' +
      '<select id="nd-di-bkind" aria-label="Kind">' + S.opts.kinds.map(function (k) { return '<option value="' + attr(k.id) + '">' + esc(k.label) + "</option>"; }).join("") + "</select>" +
      '<input id="nd-di-bfolder" placeholder="Imports/Harbor" maxlength="200" aria-label="Folder" hidden><input id="nd-di-btag" placeholder="tag" maxlength="40" aria-label="Tag" hidden>' +
      '<select id="nd-di-baction" aria-label="What happens" hidden><option value="create">Create new entities</option><option value="merge">Merge into the best match</option><option value="skip">Skip them</option></select>' +
      '<button type="button" id="nd-di-bapply">Apply</button><span class="nd-di-bmsg" id="nd-di-bmsg" role="status"></span></div>';
  }

  function bulkShow() {
    var w = $("nd-di-bwhat").value;
    $("nd-di-bkind").hidden = w !== "kind"; $("nd-di-bfolder").hidden = w !== "folder"; $("nd-di-btag").hidden = w !== "tag"; $("nd-di-baction").hidden = w !== "action";
  }

  function bulkApply() {
    var w = $("nd-di-bwhat").value, change = {};
    if (w === "kind") { change.kind = $("nd-di-bkind").value; }
    else if (w === "folder") { change.folder = $("nd-di-bfolder").value; }
    else if (w === "tag") { change.addTag = $("nd-di-btag").value; if (!change.addTag.trim()) { $("nd-di-bmsg").textContent = "Type a tag first."; return; } }
    else { change.action = $("nd-di-baction").value; }
    var res = core.applyBulk(S.state, shownIds(), change);
    $("nd-di-bmsg").textContent = "Changed " + res.changed + (res.untouched ? "; " + res.untouched + (w === "action" ? " had nothing to merge into" : " could not take it") : "") + ". Only ticked entries are changed.";
    redraw();
  }

  function summaryBar() {
    var c = core.counts(S.state);
    var n = $("nd-di-count");
    if (n) { n.textContent = c.ticked + " ticked of " + c.total + " · " + c.create + " new · " + c.merge + " merge into existing"; }
    var go = $("nd-di-apply");
    if (go) { go.disabled = c.ticked === 0 || S.busy; go.textContent = "Import " + c.ticked + " ticked"; }
  }

  function review(v) {
    var c = core.counts(S.state);
    var kindFilter = '<option value="">All kinds (' + c.total + ")</option>" + Object.keys(c.kinds).map(function (k) { return '<option value="' + attr(k) + '">' + esc(k) + " (" + c.kinds[k] + ")</option>"; }).join("");
    var meta = v.meta || {};
    S.batchId = meta.batch_id || 0;
    var notes = [];
    if (v.failed) { notes.push(v.failed + " of " + v.total + " parts failed — Continue asks them again."); }
    if (meta.reimport && (meta.reimport.new || meta.reimport.changed || meta.reimport.unchanged)) {
      notes.push("Compared with earlier imports of this source: " + (meta.reimport.new | 0) + " new, " + (meta.reimport.changed | 0) + " changed (offered as updates), " + (meta.reimport.unchanged | 0) + " unchanged (skipped by default).");
    }
    if (core.modelLine(v.options)) { notes.push(core.modelLine(v.options)); }
    if (meta.cut_parts) { notes.push(meta.cut_parts + " answers were cut off: the last entry of each is flagged."); }
    if (v.status === "cancelled" || v.status === "interrupted") { notes.push("The import stopped early. What it read is listed; Continue reads the rest."); }
    body().innerHTML = '<p class="nd-stats-sub">Nothing has been added yet. Untick what you do not want, fix names, kinds, tags and text, then press Import.' + " Kept for " + (S.opts.limits.keep_days) + " days.</p>" +
      (notes.length ? '<ul class="nd-stats-flags">' + notes.map(function (n) { return "<li>" + esc(n) + "</li>"; }).join("") + "</ul>" : "") +
      '<div class="nd-di-tools"><select id="nd-di-fkind" aria-label="Show only one kind">' + kindFilter + '</select><input id="nd-di-ftext" type="search" placeholder="Find in names, text and files…" aria-label="Find in the list (press / to jump here)">' +
      '<select id="nd-di-group" aria-label="Group the list"><option value="none">No groups</option><option value="file">Group by file</option><option value="kind">Group by kind</option></select>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="nd-di-fwarn"> With warnings</label>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="nd-di-fdupe"> Already in the world</label>' +
      (meta.reimport && (meta.reimport.new || meta.reimport.changed) ? '<label class="nd-stats-opt"><input type="checkbox" id="nd-di-fchg"> New or changed</label>' : "") +
      '<button type="button" id="nd-di-all">Tick all shown</button><button type="button" id="nd-di-none">Untick all shown</button></div>' + bulkBarHtml() +
      '<p class="nd-stats-sub nd-di-keys">Keys: <kbd>j</kbd>/<kbd>k</kbd> next and previous entry, <kbd>space</kbd> tick, <kbd>e</kbd> show the text, <kbd>/</kbd> search.</p>' +
      '<ul class="nd-di-list" id="nd-di-list">' + listHtml() + "</ul>" +
      '<p class="nd-stats-note" id="nd-di-count" role="status"></p>' +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-di-apply">Import</button>' +
      (v.failed || v.status !== "done" ? '<button type="button" id="nd-di-cont">Continue</button>' : "") + '<button type="button" id="nd-di-disc">Discard</button></div>';
    $("nd-di-group").value = S.group;
    summaryBar();
    wireReview();
    wireJobButtons();
  }

  function rowOf(el) { var li = el.closest(".nd-di-row"); return li ? S.state.filter(function (r) { return r.id === li.dataset.id; })[0] : null; }

  function wireReview() {
    var ul = $("nd-di-list");
    ul.addEventListener("input", function (e) {
      var r = rowOf(e.target); if (!r) { return; }
      var t = e.target;
      if (t.classList.contains("nd-di-name")) { r.name = t.value; } else if (t.classList.contains("nd-di-tags")) { r.tags = t.value; } else if (t.classList.contains("nd-di-summary")) { r.summary = t.value; } else if (t.classList.contains("nd-di-body")) { r.body = t.value; r.bodyChars = t.value.length; }
    });
    ul.addEventListener("change", function (e) {
      var r = rowOf(e.target); if (!r) { return; }
      var t = e.target, li = t.closest(".nd-di-row");
      if (t.classList.contains("nd-di-pick")) { r.tick = t.checked; li.classList.toggle("off", !r.tick); }
      else if (t.classList.contains("nd-di-kind")) { r.kind = t.value; }
      else if (t.classList.contains("nd-di-choice")) { core.setChoice(r, t.value); r.strategy = "fill"; r.diff = null; redraw(); }
      else if (t.classList.contains("nd-di-strategy")) { r.strategy = core.strategyValue(t.value); var box = li.querySelector(".nd-di-diff"); if (box && r.diff) { box.innerHTML = core.diffHtml(r.diff, r.strategy); } }
      summaryBar();
    });
    ul.addEventListener("click", async function (e) {
      if (!e.target.classList || !e.target.classList.contains("nd-di-showdiff")) { return; }
      var r = rowOf(e.target); if (!r) { return; }
      var box = e.target.closest(".nd-di-row").querySelector(".nd-di-diff");
      box.textContent = "Looking…";
      var d = await api("GET", "/api/doc-import/jobs/" + S.job + "/diff?row=" + encodeURIComponent(r.id) + "&target=" + (r.target | 0));
      if (!d.ok) { box.innerHTML = '<span class="nd-stats-err">' + esc((d.data && d.data.detail) || "The changes could not be worked out.") + "</span>"; return; }
      r.diff = d.data;
      box.innerHTML = core.diffHtml(r.diff, r.strategy) + '<p class="nd-stats-sub">Shown for the entry as the reader found it; edits you made in this list are applied when you press Import.</p>';
    });
    var refilter = function () { S.filter = { kind: $("nd-di-fkind").value, text: $("nd-di-ftext").value, onlyWarn: $("nd-di-fwarn").checked, onlyDupes: $("nd-di-fdupe").checked, onlyChanged: !!($("nd-di-fchg") && $("nd-di-fchg").checked) }; S.shown = {}; redraw(); };
    $("nd-di-fkind").onchange = refilter; $("nd-di-ftext").oninput = refilter; $("nd-di-fwarn").onchange = refilter; $("nd-di-fdupe").onchange = refilter;
    if ($("nd-di-fchg")) { $("nd-di-fchg").onchange = refilter; }
    $("nd-di-group").onchange = function () { S.group = $("nd-di-group").value; S.shown = {}; S.open = {}; redraw(); };
    $("nd-di-bwhat").onchange = bulkShow; $("nd-di-bapply").onclick = bulkApply; bulkShow();
    $("nd-di-all").onclick = function () { core.setAll(S.state, true, shownIds()); redraw(); };
    $("nd-di-none").onclick = function () { core.setAll(S.state, false, shownIds()); redraw(); };
    ul.addEventListener("toggle", function (e) { var d = e.target; if (d.classList && d.classList.contains("nd-di-grp")) { S.open[d.dataset.g] = d.open; } }, true);
    ul.addEventListener("click", function (e) { var b = e.target.closest && e.target.closest(".nd-di-showmore"); if (b) { S.shown[b.dataset.g] = (S.shown[b.dataset.g] || PAGE) + PAGE; redraw(); } });
    $("nd-di-apply").onclick = applyNow;
  }

  async function applyNow() {
    var replacing = core.replaceCount(S.state);
    if (replacing && !confirm(replacing + (replacing === 1 ? " entry will REPLACE" : " entries will REPLACE") + " the summary, text and fields of an entity you already have. Its history keeps the old version and Undo puts it back. Replace?")) { return; }
    var payload = core.applyPayload(S.state, replacing > 0);
    if (!payload.rows.length) { say("Tick at least one entry.", true); return; }
    S.busy = true; summaryBar(); say("Writing " + payload.rows.length + " entries…");
    var r = await api("POST", "/api/doc-import/jobs/" + S.job + "/apply", payload);
    S.busy = false;
    if (!r.ok) { say((r.data && r.data.detail) || "The import failed.", true); summaryBar(); return; }
    say("");
    tick();
  }

  // ── step 4: what was done ───────────────────────────────────────────────────────────────────────────────────────

  function result(v) {
    var a = v.applied || {};
    var link = function (e) { return '<li><a href="/entity/' + attr(e.id) + '">' + esc(e.name) + "</a>" + (e.changes && e.changes.length ? " <span class=\"nd-stats-sub\">(" + esc(e.changes.join(", ")) + ")</span>" : e.changed === false ? ' <span class="nd-stats-sub">(nothing new to add)</span>' : "") + "</li>"; };
    var failed = (a.failed || []).map(function (f) { return "<li>" + esc(f.name) + ": " + esc(f.error) + "</li>"; }).join("");
    var kept = a.kept || {};
    var keptLines = (kept.kept || []).map(function (k) { return "<li>Kept “" + esc(k.name) + "” in Workbench › Document imports.</li>"; }).concat((kept.not_kept || []).map(function (k) { return '<li>“' + esc(k.name) + "” was not kept: " + esc(k.why) + "</li>"; })).join("");
    var undone = v.status === "undone";
    body().innerHTML = '<p class="nd-stats-note" role="status"><strong>' + (undone ? "Undone. " : "") + esc(core.resultText(a)) + "</strong></p>" +
      ((a.created || []).length ? "<h4>Created</h4><ul class=\"nd-di-res\">" + a.created.map(link).join("") + "</ul>" : "") +
      ((a.merged || []).length ? "<h4>Merged into existing</h4><ul class=\"nd-di-res\">" + a.merged.map(link).join("") + "</ul>" : "") +
      (failed ? '<h4>Failed</h4><ul class="nd-di-res nd-stats-err">' + failed + "</ul>" : "") +
      ((a.unresolved || []).length ? '<p class="nd-stats-sub">' + a.unresolved.length + " connections named in the document matched no entry; they are noted on the entity (GM-only).</p>" : "") +
      (keptLines ? "<ul class=\"nd-di-res\">" + keptLines + "</ul>" : "") +
      (undone ? '<p class="nd-stats-sub">' + esc(core.undoText(a.undo)) + "</p>" : '<p class="nd-stats-sub">Every new entity says where it came from in its History and in a GM-only note.</p>') +
      '<div class="nd-stats-actions">' + (undone ? "" : '<button type="button" id="nd-di-undo">Undo this import</button>') + '<button type="button" id="nd-di-new">Import another document</button></div>';
    var u = $("nd-di-undo");
    if (u) { u.onclick = async function () { if (!confirm("Delete the entities this import created, and put back the ones it merged into? Anything you changed since is left alone.")) { return; } var r = await api("POST", "/api/doc-import/jobs/" + S.job + "/undo", {}); if (!r.ok) { say(r.data.detail, true); return; } tick(); }; }
    $("nd-di-new").onclick = function () { S.job = 0; start(); };
    if (v.batch_id) { loadReport(v.batch_id); }
  }

  // What became of each file of an archive (GM only): imported (with a link to each entity), skipped and why, failed and why, with an Undo for one file.
  var ICON = { imported: "✅", attached: "🖼", skipped: "⏭", failed: "⚠", undone: "↩", waiting: "⏳" };
  async function loadReport(bid) {
    var box = document.createElement("div");
    box.id = "nd-di-report";
    body().appendChild(box);
    var r = await api("GET", "/api/archive-import/batches/" + bid);
    if (!r.ok || !r.data.report || !r.data.report.files) { box.remove(); return; }
    var rep = r.data.report, t = rep.totals || {};
    var m = t.media || {};
    var files = rep.files.filter(function (f) { return f.class !== "ignored"; });
    var line = (t.files | 0) + " files: " + (t.imported | 0) + " imported, " + (t.skipped | 0) + " skipped, " + (t.failed | 0) + " failed · " + (t.created | 0) + " created, " + (t.merged | 0) + " merged · " + (t.relations | 0) + " relations" + (rep.model ? " · model: " + rep.model : "") +
      ((m.portraits | 0) + (m.pictures | 0) + (m.clips | 0) + (m.videos | 0) ? " · " + (m.portraits | 0) + " portraits, " + (m.pictures | 0) + " pictures, " + (m.clips | 0) + " audio clips, " + (m.videos | 0) + " video clips attached" : "") +
      ((m.maps | 0) ? " · " + (m.maps | 0) + (m.maps === 1 ? " map" : " maps") + " imported (GM-only)" : "");
    box.innerHTML = '<h4>What happened to each file</h4><p class="nd-stats-sub" role="status">' + esc(line) + "</p><ul class=\"nd-di-rep\">" + files.map(function (f) {
      var ents = (f.entities || []).map(function (e) { return e.undone ? esc(e.name) + " (taken back)" : '<a href="/entity/' + attr(e.id) + '">' + esc(e.name) + "</a>"; }).join(", ");
      var maps = (f.maps || []).map(function (e) { return e.undone ? esc(e.name) + " (taken back)" : 'map <a href="/maps/schematic/' + attr(e.slug) + '">' + esc(e.name) + "</a> (GM-only)"; }).join(", ");
      ents = ents ? ents + (maps ? ", " + maps : "") : maps;
      var undo = f.status === "imported" ? ' <button type="button" class="nd-di-fundo" data-idx="' + attr(f.idx) + '" aria-label="Undo ' + attr(f.path) + '">Undo this file</button>' : "";
      return '<li class="nd-di-rep-' + attr(f.status) + '"><span aria-hidden="true">' + (ICON[f.status] || "•") + "</span> <strong>" + esc(f.path) + "</strong> — " + esc(f.status) + (f.why ? ": " + esc(f.why) : "") + (ents ? " · " + ents : "") + undo + "</li>";
    }).join("") + "</ul>";
    Array.prototype.forEach.call(box.querySelectorAll(".nd-di-fundo"), function (b) {
      b.onclick = async function () {
        if (!confirm("Take back what this file made? Anything you changed since is left alone.")) { return; }
        var u = await api("POST", "/api/doc-import/jobs/" + S.job + "/undo", { file: Number(b.dataset.idx) });
        if (!u.ok) { say((u.data && u.data.detail) || "Undo failed.", true); return; }
        tick();
      };
    });
  }

  // ── opening ─────────────────────────────────────────────────────────────────────────────────────────────────────

  async function start() {
    var r = await api("GET", "/api/doc-import/options");
    if (!r.ok) { body().innerHTML = '<p class="nd-stats-err">' + esc((r.data && r.data.detail) || "The import is not available.") + "</p>"; return; }
    S.opts = r.data;
    var a = r.data.active_job, banner = "";
    if (a) {
      banner = '<p class="nd-di-banner">' + (a.status === "applied" ? "Your last import is written; you can still undo it. " : "You have an import in progress or waiting for review. ") + '<button type="button" id="nd-di-open-last" data-id="' + attr(a.id) + '">Open it</button></p>';
    }
    setup(banner);
    if (a && a.status === "running") { follow(a.id); }
  }

  async function open() {
    build();
    $("nd-di-dialog").showModal();
    say("");
    S.files = [];
    await start();
  }

  // Open the dialog straight on a job that already exists (the archive import hands its job over here).
  async function openJob(id) {
    build();
    $("nd-di-dialog").showModal();
    say("");
    S.files = [];
    var r = await api("GET", "/api/doc-import/options");
    if (r.ok) { S.opts = r.data; }
    follow(Number(id));
  }

  document.addEventListener("keydown", onKey);
  root.ndDocImport = { open: open, openJob: openJob };
  document.addEventListener("click", function (e) {
    var b = e.target.closest && e.target.closest("[data-doc-import]");
    if (b) { e.preventDefault(); open(); }
  });
})(typeof window !== "undefined" ? window : globalThis);
