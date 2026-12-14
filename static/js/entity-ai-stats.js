"use strict";
// The entity page's "🎲 AI stats" dialog (docs/AI_STATS.md). It reads the entity, asks for one or three
// builds, shows what each would write and only ever stages a draft: applying and undoing go through the same
// staged-change routes the Workbench uses, so the GM always sees a diff before anything is written.
(function (root) {
  var $ = function (id) { return document.getElementById(id); };
  var esc = function (s) { return String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;"); };

  var state = { entity: 0, run: 0, poll: null, failures: 0, view: null, tab: 0 };

  async function json(method, url, body) {
    var r = await fetch(url, { method: method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    var d = await r.json().catch(function () { return {}; });
    return { ok: r.ok, status: r.status, data: d };
  }

  function build() {
    if ($("nd-stats-dialog")) return;
    var d = document.createElement("dialog");
    d.id = "nd-stats-dialog";
    d.className = "nd-stats";
    d.setAttribute("aria-label", "AI statistics");
    d.innerHTML =
      '<form method="dialog" class="nd-stats-head"><h3>🎲 AI statistics</h3><button type="button" id="nd-stats-close" aria-label="Close">✕</button></form>' +
      '<div id="nd-stats-body"></div>';
    document.body.appendChild(d);
    $("nd-stats-close").onclick = close;
    d.addEventListener("cancel", function () { /* closing does not stop the run: it goes on server-side */ });
  }

  function close() {
    var d = $("nd-stats-dialog");
    if (d && d.open) d.close();
    stop();
  }

  function stop() {
    if (state.poll) { clearTimeout(state.poll); state.poll = null; }
  }

  function optionsForm(p) {
    var isFighter = ["creature", "character"].indexOf(p.entity.kind) >= 0;
    var roles = isFighter ? ["Minion", "Standard", "Elite", "Boss", "Support"] : ["Landmark", "Holdout", "Base", "Stronghold"];
    var kinds = p.entity.kind === "item" ? ["Common", "Uncommon", "Rare", "Legendary"] : roles;
    var useTemplate = p.target && p.target.mode && p.target.mode.fields_for
      ? ""
      : (isFighter ? '<label class="nd-stats-opt"><input type="checkbox" id="nd-stats-template"> Use the Stat Block template <small>(the combat tracker reads those fields)</small></label>' : "");
    return '' +
      '<div class="nd-stats-grid">' +
      '<label>Tier <input id="nd-stats-tier" maxlength="60" placeholder="e.g. 2"></label>' +
      '<label>Power <input id="nd-stats-power" maxlength="60" placeholder="e.g. boss of the arc"></label>' +
      '<label>Role <select id="nd-stats-role"><option value="">— as written —</option>' + kinds.map(function (k) { return '<option>' + esc(k) + '</option>'; }).join("") + '</select></label>' +
      '<label>Party size <input id="nd-stats-party" type="number" min="1" max="12" step="1"></label>' +
      '<label>Builds <select id="nd-stats-builds"><option value="1">1</option><option value="3">3 different takes</option></select></label>' +
      '<label>Thinking <select id="nd-stats-think"><option value="off">Off</option><option value="medium">Medium</option><option value="high">High</option></select></label>' +
      '</div>' +
      '<label class="nd-stats-wide">Instruction <textarea id="nd-stats-instruction" rows="2" maxlength="1500" placeholder="anything only you know about what this should be"></textarea></label>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="nd-stats-media"' + (p.media && p.media.pending ? "" : " disabled") + '> Read its ' + (p.media ? p.media.pending : 0) + ' unread picture(s) and clip(s) first <small>(a picture call per item)</small></label>' +
      useTemplate +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-stats-run">Write the stats</button><span id="nd-stats-note" class="nd-stats-note" role="status" aria-live="polite"></span></div>';
  }

  function value(id, fallback) {
    var el = $(id);
    return el ? (el.type === "checkbox" ? el.checked : el.value) : (fallback === undefined ? "" : fallback);
  }

  async function startRun() {
    var p = state.view;
    if (!p) return;
    var opts = root.ndAiStatsCore.optionsPayload({
      tier: value("nd-stats-tier"), power: value("nd-stats-power"), role: value("nd-stats-role"),
      party_size: value("nd-stats-party", 0), builds: Number(value("nd-stats-builds", 1)), think: value("nd-stats-think"),
      instruction: value("nd-stats-instruction"), read_media: value("nd-stats-media"),
      use_template: value("nd-stats-template") ? (p.stat_template && p.stat_template.id) || undefined : undefined,
    });
    var r = await json("POST", "/api/entities/" + state.entity + "/ai-stats", opts);
    if (!r.ok) { note((r.data && r.data.detail) || "The server refused the run."); return; }
    state.run = r.data.run_id;
    location.hash = "ai-stats=" + state.run;
    render();
    follow();
  }

  function note(t) { var n = $("nd-stats-note"); if (n) n.textContent = t || ""; }

  function follow() {
    stop();
    var tick = async function () {
      var r = await json("GET", "/api/ai-stats/runs/" + state.run);
      if (!r.ok) {
        state.failures += 1;
        if (r.status === 404) { note("That draft is gone."); state.run = 0; render(); return; }
        state.poll = setTimeout(tick, root.ndAiStatsCore.pollDelay(state.failures));
        return;
      }
      state.failures = 0;
      state.view = Object.assign({}, state.view || {}, r.data);
      render();
      if (r.data.status === "running") { state.poll = setTimeout(tick, 1000); }
    };
    tick();
  }

  function draftTabs() {
    var drafts = (state.view.drafts || []).filter(function (d) { return d && d.n; });
    if (!drafts.length) return "";
    if (state.tab >= drafts.length) state.tab = 0;
    return '<div class="nd-stats-tabs" role="tablist" aria-label="Builds">' + drafts.map(function (d, i) {
      return '<button type="button" role="tab" id="nd-stats-tab-' + d.n + '" aria-selected="' + (i === state.tab) + '" class="nd-stats-tab' + (i === state.tab ? " on" : "") + (d.state === "error" ? " err" : "") + '" data-n="' + d.n + '">' + esc(d.label || ("Build " + d.n)) + (d.state === "error" ? " ⚠" : "") + "</button>";
    }).join("") + "</div>";
  }

  function draftPanel() {
    var drafts = (state.view.drafts || []).filter(function (d) { return d && d.n; });
    var d = drafts[state.tab];
    if (!d) return "";
    var core = root.ndAiStatsCore;
    var tries = (state.view.attempts || {})[String(d.n)] || [];
    if (d.state === "error") {
      return '<p class="nd-stats-err" role="alert">⚠ ' + esc(d.error || "That build failed.") + "</p>" +
        (d.hint ? '<p class="nd-stats-hint">' + esc(d.hint) + "</p>" : "") + saidBlock(d, tries) +
        '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-stats-retry" data-n="' + d.n + '">Try again</button>' +
        '<span class="nd-stats-sub">asks again in plain mode, with a bigger answer budget</span></div>';
    }
    var rows = core.draftRows(d, state.view.target).map(function (r) {
      var cite = core.citeFor(r.cite, state.view.evidence);
      return "<tr><td>" + esc(r.label) + "</td><td>" + esc(r.value) +
        (r.invented ? ' <span class="nd-stats-inv" title="' + esc(r.why || "invented") + '">invented</span>' : "") +
        "</td><td>" + (cite ? '<a class="nd-stats-cite" href="' + esc(cite.url || "#") + '" title="' + esc(cite.excerpt || "") + '">' + esc(r.cite) + " " + esc(cite.title) + "</a>" : (r.cite ? esc(r.cite) : "—")) + "</td></tr>";
    }).join("");
    var flags = (d.flags || []).map(function (f) { return "<li>" + esc(core.flagText(f)) + "</li>"; }).join("");
    var dt = core.diffText(d.diff);
    var diffHtml = dt.changed ? '<details class="nd-stats-diff" open><summary>Text it would write (' + dt.changed + " line" + (dt.changed === 1 ? "" : "s") + ')</summary><pre>' + esc(dt.text) + "</pre></details>" : "";
    var sections = (d.built && d.built.section_md || "").match(/^### (.+)$/gm) || [];
    return '<table class="nd-stats-table"><thead><tr><th>Field</th><th>Value</th><th>From</th></tr></thead><tbody>' + rows + "</tbody></table>" +
      (sections.length ? '<p class="nd-stats-sub">Also writes: ' + sections.map(function (s) { return esc(s.replace(/^### /, "")); }).join(", ") + "</p>" : "") +
      (flags ? '<ul class="nd-stats-flags">' + flags + "</ul>" : "") +
      ((d.assumptions || []).length ? '<p class="nd-stats-sub">Assumptions: ' + d.assumptions.map(esc).join("; ") + "</p>" : "") +
      diffHtml + ((d.cut || (d.via && d.via.try > 1)) ? saidBlock(d, tries) : "") +
      '<div class="nd-stats-actions">' +
      (d.staged_change_id || state.view.staged_change_id
        ? "<span class=\"nd-stats-note\" role=\"status\">Staged as change #" + esc(String(d.staged_change_id || state.view.staged_change_id)) + " — nothing is written until you apply it in Drafts &amp; Changes. " + '<button type="button" class="btn-save" id="nd-stats-open">Open in Workbench</button></span>'
        : '<button type="button" class="btn-save" id="nd-stats-stage">Stage this draft</button>') +
      '<button type="button" id="nd-stats-regen">Regenerate this build</button>' +
      "</div>";
  }

  // "What the model said": the tries of one build, GM-only like the whole run. Collapsed; Copy puts the plain text on the clipboard.
  function saidBlock(d, tries) {
    if (!tries.length) return "";
    var core = root.ndAiStatsCore;
    var items = tries.map(function (a) {
      return "<li><b>" + esc(core.attemptLine(a)) + "</b>" +
        (a.raw ? '<pre class="nd-stats-raw">' + esc(a.raw) + "</pre>" : a.reasoning_head ? '<p class="nd-stats-sub">Nothing was written. Its thinking began:</p><pre class="nd-stats-raw">' + esc(a.reasoning_head) + "</pre>" : '<p class="nd-stats-sub">Nothing came back.</p>') + "</li>";
    }).join("");
    return '<details class="nd-stats-said" id="nd-stats-said"><summary>What the model said</summary><ol>' + items + '</ol>' +
      '<button type="button" id="nd-stats-copy" data-n="' + d.n + '">Copy</button> <span id="nd-stats-copied" class="nd-stats-sub" role="status" aria-live="polite"></span></details>';
  }

  async function copyText(text) {
    try {
      if (navigator.clipboard && navigator.clipboard.writeText) { await navigator.clipboard.writeText(text); return true; }
    } catch (e) { /* fall through to the old way */ }
    var ta = document.createElement("textarea");
    ta.value = text; ta.setAttribute("readonly", ""); ta.style.position = "fixed"; ta.style.opacity = "0";
    document.body.appendChild(ta); ta.select();
    var ok = false;
    try { ok = document.execCommand("copy"); } catch (e) { ok = false; }
    ta.remove();
    return ok;
  }

  function askCard() {
    var a = state.view && state.view.ask;
    if (!a || (a.status || "waiting") !== "waiting" || !root.wbAsk) return "";
    return '<div class="nd-stats-ask">' + root.wbAsk.cardHtml(a, {}) + "</div>";
  }

  function render() {
    var body = $("nd-stats-body");
    if (!body || !state.view) return;
    var v = state.view;
    var head = "";
    if (v.current) {
      head = '<p class="nd-stats-sub">Its statistics live in <b>' + esc((v.target && v.target.describe) || "a ## Stats section") + "</b>." +
        (v.current.fields_text ? " Now: " + esc(v.current.fields_text.replace(/\n/g, " · ")) : "") +
        (v.current.section_md ? " Now: " + esc(v.current.section_md.replace(/\n/g, " · ").slice(0, 200)) : "") + "</p>";
    }
    var statusLine = v.status === "running" ? '<p class="nd-stats-note" role="status">⏳ ' + esc(v.note || "Working…") + " " + esc(v.phase || "") + ' <button type="button" id="nd-stats-stop">Stop</button></p>'
      : v.status === "waiting" ? "" : "";
    body.innerHTML = (v.status && v.status !== "running" && v.status !== "waiting" ? "" : optionsForm(v)) + statusLine +
      (v.error && v.status === "error" && !(v.drafts || []).some(function (d) { return d && d.n; }) ? '<p class="nd-stats-err">⚠ ' + esc(v.error) + "</p>" : "") +
      head + draftTabs() + draftPanel() + askCard() +
      (v.media_note ? '<p class="nd-stats-sub">' + esc(v.media_note) + "</p>" : "");
    wire();
  }

  function wire() {
    var b;
    if ((b = $("nd-stats-run"))) b.onclick = startRun;
    if ((b = $("nd-stats-stop"))) b.onclick = async function () { await json("POST", "/api/ai-stats/runs/" + state.run + "/cancel", {}); follow(); };
    // each handler uses its own button (`this`): `b` is reused for the next lookup, so a closure over it would see a later (maybe missing) button
    if ((b = $("nd-stats-stage"))) b.onclick = async function () {
      var btn = this;
      btn.disabled = true;
      var r = await json("POST", "/api/ai-stats/runs/" + state.run + "/stage", { n: (state.view.drafts[state.tab] || {}).n });
      if (!r.ok) { note((r.data && r.data.detail) || "The server refused the draft."); btn.disabled = false; return; }
      state.view.staged_change_id = r.data.change_id;
      state.view.project_id = r.data.project_id;
      state.view.diff = r.data.diff;
      note("Staged — nothing is written until you apply it.");
      render();
    };
    if ((b = $("nd-stats-open"))) b.onclick = function () { location.href = "/workbench?project=" + (state.view.project_id || "") + "#changes"; };
    if ((b = $("nd-stats-regen"))) b.onclick = async function () { await startRun(); };
    if ((b = $("nd-stats-retry"))) b.onclick = async function () {
      var btn = this;
      btn.disabled = true;
      var r = await json("POST", "/api/ai-stats/runs/" + state.run + "/retry", { n: Number(btn.dataset.n) || 1 });
      if (!r.ok) { btn.disabled = false; var e = document.createElement("p"); e.className = "nd-stats-err"; e.setAttribute("role", "alert"); e.textContent = (r.data && r.data.detail) || "The server refused to try again."; btn.parentNode.appendChild(e); return; }
      follow();
    };
    if ((b = $("nd-stats-copy"))) b.onclick = async function () {
      var n = Number(this.dataset.n) || 1;
      var d = (state.view.drafts || []).filter(function (x) { return x && x.n === n; })[0];
      var ok = await copyText(root.ndAiStatsCore.attemptsText((state.view.attempts || {})[String(n)] || [], d));
      var c = $("nd-stats-copied"); if (c) c.textContent = ok ? "Copied." : "Could not copy — select the text and copy it by hand.";
    };
    document.querySelectorAll(".nd-stats-tab").forEach(function (t) {
      t.onclick = function () { state.tab = Number(t.dataset.n) - 1; render(); };
    });
    var form = document.querySelector("#nd-stats-body .wb-ask");
    if (form) {
      form.addEventListener("submit", async function (e) {
        e.preventDefault();
        var a = state.view.ask;
        var values = (a.questions || []).map(function (q) {
          return { id: q.id, choices: Array.prototype.slice.call(form.querySelectorAll('fieldset[data-q="' + q.id + '"] input:checked')).map(function (i) { return i.value; }), other: (form.querySelector('input[name="o-' + q.id + '"]') || {}).value || "" };
        });
        var payload = root.wbAsk.collect(values, (form.querySelector('input[name="note"]') || {}).value);
        if (!root.wbAsk.validate(a, payload).ok) { note("Answer every question, or skip them."); return; }
        var r = await json("POST", "/api/ai-stats/runs/" + state.run + "/answer", payload);
        if (!r.ok) { note((r.data && r.data.detail) || "The server refused the answers."); return; }
        follow();
      });
      var sk = form.querySelector(".wb-ask-skip");
      if (sk) sk.onclick = async function () { var r = await json("POST", "/api/ai-stats/runs/" + state.run + "/skip", {}); if (r.ok) follow(); };
    }
  }

  async function open(entityId, runId) {
    build();
    state.entity = entityId;
    state.tab = 0;
    state.failures = 0;
    var r = await json("GET", "/api/entities/" + entityId + "/ai-stats");
    if (!r.ok) { return; }
    state.view = r.data;
    $("nd-stats-dialog").showModal();
    render();
    if (runId || r.data.latest_run) {
      state.run = Number(runId) || r.data.latest_run;
      follow();
    }
  }

  root.ndAiStats = { open: open, close: close };

  function init() {
    document.querySelectorAll("[data-ai-stats]").forEach(function (b) {
      b.onclick = function () { open(b.getAttribute("data-ai-stats")); };
    });
    var m = /[#&]ai-stats=(\d+)/.exec(location.hash || "");
    if (m) {
      var e = document.querySelector("[data-ai-stats]");
      if (e) open(e.getAttribute("data-ai-stats"), m[1]);
    }
  }
  if (typeof document !== "undefined") {
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", init); else init();
  }
})(typeof window !== "undefined" ? window : globalThis);


// ── the bulk review list ─────────────────────────────────────────────────────────
// One dialog for a bulk run: what was drafted for each entity, a tick box per row, and Apply / Discard for
// the ticked ones. Applying is sequential, so a conflict on one row is reported on that row only.
(function (root) {
  var $ = function (id) { return document.getElementById(id); };
  var state = { bulk: 0, project: 0, view: null, poll: null, msgs: {} };
  var esc = function (s) { return root.ndAiStatsCore.esc(s); };
  var attr = function (s) { return root.ndAiStatsCore.escAttr(s); };

  async function json(method, url, body) {
    var r = await fetch(url, { method: method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    var d = await r.json().catch(function () { return {}; });
    return { ok: r.ok, status: r.status, data: d };
  }

  function build() {
    if ($("nd-bulk-dialog")) return;
    var d = document.createElement("dialog");
    d.id = "nd-bulk-dialog";
    d.className = "nd-stats";
    d.setAttribute("aria-label", "Statistics drafts");
    d.innerHTML = '<form method="dialog" class="nd-stats-head"><h3>🎲 Statistics drafts</h3><button type="button" id="nd-bulk-close" aria-label="Close">✕</button></form><div id="nd-bulk-body"></div>';
    document.body.appendChild(d);
    $("nd-bulk-close").onclick = close;
  }

  function close() {
    if (state.poll) { clearTimeout(state.poll); state.poll = null; }
    var d = $("nd-bulk-dialog");
    if (d && d.open) d.close();
  }

  function rows(v) {
    var items = v.items || [];
    if (!items.length) return '<p class="nd-stats-sub">Nothing has been drafted yet.</p>';
    var counts = root.ndAiStatsCore.counts(items);
    var head = '<p class="nd-stats-sub">' + items.length + " entit" + (items.length === 1 ? "y" : "ies") + ": " +
      ["staged", "applied", "discarded", "needs_answer", "queued", "running", "error", "skipped"].filter(function (k) { return counts[k]; })
        .map(function (k) { return counts[k] + " " + k.replace("_", " "); }).join(" · ") + "</p>";
    var body = items.map(function (it, i) {
      var tick = it.status === "staged" && it.change_id
        ? '<input type="checkbox" class="nd-bulk-pick" data-cid="' + attr(it.change_id) + '" data-i="' + i + '" checked aria-label="Apply the draft for this entity">'
        : '<span class="nd-bulk-none" aria-hidden="true"></span>';
      var open = it.run_id ? '<button type="button" class="nd-bulk-open" data-eid="' + attr(it.entity_id) + '" data-rid="' + attr(it.run_id) + '">Read the draft</button>' : "";
      return '<li class="nd-bulk-row" data-i="' + i + '">' + tick +
        '<a class="nd-bulk-name" href="/entity/' + attr(it.entity_id) + '">' + esc(it.name) + "</a>" +
        '<span class="nd-bulk-status ' + attr(it.status) + '">' + esc(String(it.status).replace("_", " ")) + "</span>" +
        '<span class="nd-bulk-note">' + esc(it.note || "") + "</span>" + open +
        '<span class="nd-bulk-rowmsg" role="status"></span></li>';
    }).join("");
    return head + '<ul class="nd-bulk-list">' + body + "</ul>" +
      '<div class="nd-stats-actions">' +
      '<button type="button" class="nd-bulk-all">Tick all drafts</button>' +
      '<button type="button" class="btn-save nd-bulk-apply">Apply ticked</button>' +
      '<button type="button" class="nd-bulk-discard">Discard ticked</button>' +
      '<span class="nd-stats-note" id="nd-bulk-note" role="status" aria-live="polite"></span>' +
      "</div>";
  }

  function render() {
    var body = $("nd-bulk-body");
    if (!body || !state.view) return;
    var v = state.view;
    var head = v.status === "running"
      ? '<p class="nd-stats-note" role="status">⏳ ' + esc(v.note || "Drafting…") + " " + (v.done || 0) + " of " + (v.total || 0) + ' <button type="button" id="nd-bulk-stop">Stop</button></p>'
      : '<p class="nd-stats-sub">' + esc(v.note || v.status) + " — " + (v.done || 0) + " of " + (v.total || 0) + " done, " + (v.staged || 0) + " staged, " + (v.errors || 0) + " failed.</p>";
    var tail = v.status === "interrupted" || v.status === "cancelled"
      ? '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-bulk-continue">Continue</button></div>' : "";
    body.innerHTML = head + rows(v) + tail;
    // what was said about a row (applied, conflict, ...) is put back: the list is drawn again after every apply
    Object.keys(state.msgs).forEach(function (i) {
      var row = body.querySelector('.nd-bulk-row[data-i="' + i + '"]');
      if (row) { say(row, state.msgs[i].text, state.msgs[i].bad); if (state.msgs[i].done) row.classList.add("done"); }
    });
    wire();
  }

  function remember(row, text, bad, done) {
    if (row && row.dataset) state.msgs[row.dataset.i] = { text: text, bad: !!bad, done: !!done };
    say(row, text, bad);
  }

  function picked() {
    return Array.prototype.slice.call(document.querySelectorAll(".nd-bulk-pick:checked")).map(function (c) {
      return { cid: Number(c.dataset.cid), row: c.closest(".nd-bulk-row") };
    });
  }

  function say(row, text, bad) {
    if (!row) return;
    var m = row.querySelector(".nd-bulk-rowmsg");
    if (m) { m.textContent = text; m.classList.toggle("bad", !!bad); }
  }

  function note(t) { var n = $("nd-bulk-note"); if (n) n.textContent = t || ""; }

  async function applyPicked() {
    var list = picked();
    if (!list.length) { note("Tick the drafts to apply."); return; }
    for (var i = 0; i < list.length; i++) {
      say(list[i].row, "Applying…");
      var r = await json("POST", "/api/ai/projects/" + state.project + "/changes/" + list[i].cid + "/apply", {});
      if (r.ok) { list[i].row.classList.add("done"); remember(list[i].row, "Applied — undo it in Drafts & Changes or in the entry's history.", false, true); }
      else if (r.status === 409) { remember(list[i].row, "That entry changed since: read it again.", true); }
      else { remember(list[i].row, (r.data && r.data.detail) || "Could not apply.", true); }
    }
    refresh();
  }

  async function discardPicked() {
    var list = picked();
    if (!list.length) { note("Tick the drafts to discard."); return; }
    for (var i = 0; i < list.length; i++) {
      var r = await json("POST", "/api/ai/projects/" + state.project + "/changes/" + list[i].cid + "/discard", {});
      remember(list[i].row, r.ok ? "Discarded." : ((r.data && r.data.detail) || "Could not discard."), !r.ok, r.ok);
    }
    refresh();
  }

  function wire() {
    var b;
    if ((b = $("nd-bulk-stop"))) b.onclick = async function () { await json("POST", "/api/ai-stats/bulk/" + state.bulk + "/cancel", {}); refresh(); };
    if ((b = $("nd-bulk-continue"))) b.onclick = async function () { await json("POST", "/api/ai-stats/bulk/" + state.bulk + "/continue", {}); refresh(); follow(); };
    document.querySelectorAll(".nd-bulk-all").forEach(function (btn) {
      btn.onclick = function () {
        var boxes = Array.prototype.slice.call(document.querySelectorAll(".nd-bulk-pick"));
        var all = boxes.every(function (c) { return c.checked; });
        boxes.forEach(function (c) { c.checked = !all; });
      };
    });
    var ap = document.querySelector(".nd-bulk-apply"); if (ap) ap.onclick = applyPicked;
    var di = document.querySelector(".nd-bulk-discard"); if (di) di.onclick = discardPicked;
    document.querySelectorAll(".nd-bulk-open").forEach(function (btn) {
      btn.onclick = function () { if (root.ndAiStats) root.ndAiStats.open(btn.dataset.eid, btn.dataset.rid); };
    });
  }

  function follow() {
    if (state.poll) clearTimeout(state.poll);
    var tick = async function () {
      var r = await json("GET", "/api/ai-stats/bulk/" + state.bulk);
      if (r.ok) {
        state.view = r.data;
        state.project = r.data.project_id || state.project;
        render();
        if (r.data.status === "running") state.poll = setTimeout(tick, 1500);
      }
    };
    tick();
  }

  async function refresh() {
    var r = await json("GET", "/api/ai-stats/bulk/" + (state.bulk || ""));
    if (!r.ok) return;
    state.view = r.data;
    state.project = r.data.project_id || state.project;
    render();
  }

  /// Open the review list for one bulk run (or the world's newest when no id is given).
  async function open(bulkId) {
    build();
    state.bulk = bulkId || 0;
    state.msgs = {};
    var r = await json("GET", "/api/ai-stats/bulk/" + (bulkId || ""));
    if (!r.ok) return;
    state.view = r.data;
    state.project = r.data.project_id || 0;
    $("nd-bulk-dialog").showModal();
    render();
    if (r.data.status === "running") follow();
  }

  root.ndAiStatsReview = { open: open, close: close };
})(typeof window !== "undefined" ? window : globalThis);


// ── the bulk run dialog (AQ-22) ──────────────────────────────────────────────────
// Started from the Campaign Room's ⋯ More menu (or anywhere with a list of entity ids): drafts statistics
// for many entities at once, one after another, and stages every draft. Nothing here applies a draft.
(function (root) {
  var $ = function (id) { return document.getElementById(id); };
  var core = root.ndAiStatsCore;
  var state = { poll: null, bulk: 0 };

  async function json(method, url, body) {
    var r = await fetch(url, { method: method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    var d = await r.json().catch(function () { return {}; });
    return { ok: r.ok, status: r.status, data: d };
  }

  function build() {
    if ($("nd-bulkstart-dialog")) return;
    var d = document.createElement("dialog");
    d.id = "nd-bulkstart-dialog";
    d.className = "nd-stats";
    d.setAttribute("aria-label", "Statistics for many entries");
    d.innerHTML = '<form method="dialog" class="nd-stats-head"><h3>🎲 Statistics for many entries</h3><button type="button" id="nd-bulkstart-close" aria-label="Close">✕</button></form>' +
      '<div id="nd-bulkstart-body">' +
      '<p class="nd-stats-sub">One draft per entry, written one after another and staged for review. Nothing is applied here.</p>' +
      '<div class="nd-stats-grid">' +
      '<label>How many <input id="nd-bulk-limit" type="number" min="1" max="50" step="1" value="25"></label>' +
      '<label>Tier <input id="nd-bulk-tier" maxlength="60"></label>' +
      '<label>Role <input id="nd-bulk-role" maxlength="60"></label>' +
      '<label>Party size <input id="nd-bulk-party" type="number" min="1" max="12" step="1"></label>' +
      '</div>' +
      '<label class="nd-stats-wide">Instruction <textarea id="nd-bulk-instruction" rows="2" maxlength="1500"></textarea></label>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="nd-bulk-only" checked> Skip entries that already have statistics</label>' +
      '<label class="nd-stats-opt"><input type="checkbox" id="nd-bulk-media"> Read unread pictures and clips first <small>(one picture call per item — slow)</small></label>' +
      '<div class="nd-stats-actions"><button type="button" class="btn-save" id="nd-bulk-go">Start</button><span class="nd-stats-note" id="nd-bulk-msg" role="status" aria-live="polite"></span></div>' +
      "</div>";
    document.body.appendChild(d);
    $("nd-bulkstart-close").onclick = close;
  }

  function close() {
    var d = $("nd-bulkstart-dialog");
    if (d && d.open) d.close();
  }

  function say(t) { var m = $("nd-bulk-msg"); if (m) m.textContent = t || ""; }

  function val(id) { var e = $(id); return e ? (e.type === "checkbox" ? e.checked : e.value) : ""; }

  function watch(bulk) {
    state.bulk = bulk;
    if (state.poll) clearTimeout(state.poll);
    say("Drafting…");
    var tick = async function () {
      var r = await json("GET", "/api/ai-stats/bulk/" + bulk);
      if (!r.ok) { say("The run is gone."); return; }
      var v = r.data;
      say((v.note || "") + " — " + (v.done || 0) + " of " + (v.total || 0) + " done, " + (v.staged || 0) + " staged" + (v.errors ? ", " + v.errors + " failed" : "") + (v.needs_answer ? ", " + v.needs_answer + " waiting for you" : ""));
      if (v.status === "running") { state.poll = setTimeout(tick, 1500); return; }
      var b = $("nd-bulk-go");
      if (b) { b.textContent = "Review the drafts"; b.onclick = function () { close(); if (root.ndAiStatsReview) root.ndAiStatsReview.open(bulk); }; }
    };
    tick();
  }

  /// `campaignId` drafts the room's pinned entries; `entityIds` drafts an explicit list instead.
  async function open(campaignId, entityIds) {
    build();
    $("nd-bulkstart-dialog").showModal();
    var go = $("nd-bulk-go");
    go.textContent = "Start";
    go.disabled = false;
    go.onclick = async function () {
      go.disabled = true;
      var payload = core.bulkPayload({
        campaign_id: campaignId, entity_ids: entityIds, limit: val("nd-bulk-limit"),
        tier: val("nd-bulk-tier"), role: val("nd-bulk-role"), party_size: val("nd-bulk-party"),
        instruction: val("nd-bulk-instruction"), only_missing: val("nd-bulk-only"), read_media: val("nd-bulk-media"),
      });
      var r = await json("POST", "/api/ai-stats/bulk", payload);
      go.disabled = false;
      if (!r.ok) { say((r.data && r.data.detail) || "The server refused the run."); return; }
      watch(r.data.bulk_id);
    };
    // whatever the last run did is one click away
    var last = await json("GET", "/api/ai-stats/bulk/");
    if (last.ok && last.data && last.data.id) {
      var b = $("nd-bulk-go");
      if (b) b.title = "The last run drafted " + (last.data.staged || 0) + " of " + (last.data.total || 0) + " entries";
    }
  }

  root.ndAiStatsBulk = { open: open };
})(typeof window !== "undefined" ? window : globalThis);
