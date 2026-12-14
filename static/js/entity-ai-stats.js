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
    if (d.state === "error") return '<p class="nd-stats-err">⚠ ' + esc(d.error || "That build failed.") + "</p>";
    var core = root.ndAiStatsCore;
    var rows = core.draftRows(d, state.view.target).map(function (r) {
      var cite = core.citeFor(r.cite, state.view.evidence);
      return "<tr><td>" + esc(r.label) + "</td><td>" + esc(r.value) +
        (r.invented ? ' <span class="nd-stats-inv" title="' + esc(r.why || "invented") + '">invented</span>' : "") +
        "</td><td>" + (cite ? '<a class="nd-stats-cite" href="' + esc(cite.url || "#") + '" title="' + esc(cite.excerpt || "") + '">' + esc(r.cite) + " " + esc(cite.title) + "</a>" : (r.cite ? esc(r.cite) : "—")) + "</td></tr>";
    }).join("");
    var flags = (d.flags || []).map(function (f) { return "<li>" + esc(core.flagText(f)) + "</li>"; }).join("");
    var diff = d.diff && d.diff.body && d.diff.body.filter ? d.diff.body.filter(function (l) { return l && (l[0] === "+" || l[0] === "-"); }) : [];
    var diffHtml = diff.length ? '<details class="nd-stats-diff" open><summary>Text it would write (' + diff.length + " line" + (diff.length === 1 ? "" : "s") + ')</summary><pre>' + d.diff.body.map(function (l) { return esc(Array.isArray(l) ? l.join("") : l); }).join("\n") + "</pre></details>" : "";
    var sections = (d.built && d.built.section_md || "").match(/^### (.+)$/gm) || [];
    return '<table class="nd-stats-table"><thead><tr><th>Field</th><th>Value</th><th>From</th></tr></thead><tbody>' + rows + "</tbody></table>" +
      (sections.length ? '<p class="nd-stats-sub">Also writes: ' + sections.map(function (s) { return esc(s.replace(/^### /, "")); }).join(", ") + "</p>" : "") +
      (flags ? '<ul class="nd-stats-flags">' + flags + "</ul>" : "") +
      ((d.assumptions || []).length ? '<p class="nd-stats-sub">Assumptions: ' + d.assumptions.map(esc).join("; ") + "</p>" : "") +
      diffHtml +
      '<div class="nd-stats-actions">' +
      (d.staged_change_id || state.view.staged_change_id
        ? "<span class=\"nd-stats-note\">Staged as change #" + esc(String(d.staged_change_id || state.view.staged_change_id)) + ' <button type="button" class="btn-save" id="nd-stats-open">Open in Workbench</button></span>'
        : '<button type="button" class="btn-save" id="nd-stats-stage">Stage this draft</button>') +
      '<button type="button" id="nd-stats-regen">Regenerate this build</button>' +
      "</div>";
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
      (v.error && v.status === "error" ? '<p class="nd-stats-err">⚠ ' + esc(v.error) + "</p>" : "") +
      head + draftTabs() + draftPanel() + askCard() +
      (v.media_note ? '<p class="nd-stats-sub">' + esc(v.media_note) + "</p>" : "");
    wire();
  }

  function wire() {
    var b;
    if ((b = $("nd-stats-run"))) b.onclick = startRun;
    if ((b = $("nd-stats-stop"))) b.onclick = async function () { await json("POST", "/api/ai-stats/runs/" + state.run + "/cancel", {}); follow(); };
    if ((b = $("nd-stats-stage"))) b.onclick = async function () {
      b.disabled = true;
      var r = await json("POST", "/api/ai-stats/runs/" + state.run + "/stage", { n: (state.view.drafts[state.tab] || {}).n });
      if (!r.ok) { note((r.data && r.data.detail) || "The server refused the draft."); b.disabled = false; return; }
      state.view.staged_change_id = r.data.change_id;
      state.view.project_id = r.data.project_id;
      state.view.diff = r.data.diff;
      note("Staged — nothing is written until you apply it.");
      render();
    };
    if ((b = $("nd-stats-open"))) b.onclick = function () { location.href = "/workbench?project=" + (state.view.project_id || "") + "#changes"; };
    if ((b = $("nd-stats-regen"))) b.onclick = async function () { await startRun(); };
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
