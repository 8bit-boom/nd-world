"use strict";
// The Stats tab of a character or creature page (templates/entities/_stats.html): save the boxes, and let the AI fill them from the page's text.
// The AI part is the ordinary "AI stats" run (static/js/entity-ai-stats.js) with the Stat Block template: here its first build only fills the boxes.
(function (root) {
  var NUMBERS = ["health", "armor"], TEXTS = ["speed", "attackPool", "defensePool"];
  var SECOND = { abilities: "effect", extra_stats: "value" };

  // what a run's build would put in the boxes: only values it actually has, so an empty answer never clears what is typed
  function fillFrom(fields) {
    var out = {};
    NUMBERS.concat(TEXTS).forEach(function (k) {
      var v = fields && fields[k];
      if (v === undefined || v === null || String(v).trim() === "") return;
      if (NUMBERS.indexOf(k) >= 0) { var m = /\d+/.exec(String(v)); if (m) out[k] = m[0]; return; }
      out[k] = String(v).trim();
    });
    var rows = fields && fields.abilities;
    if (Array.isArray(rows)) {
      rows = rows.filter(function (r) { return r && (r.name || r.effect); });
      if (rows.length) out.abilities = rows.map(function (r) { return { name: String(r.name || ""), effect: String(r.effect || "") }; });
    }
    return out;
  }

  if (typeof module !== "undefined" && module.exports) module.exports = { fillFrom: fillFrom };
  if (typeof document === "undefined") return;
  var box = document.querySelector("[data-stats-entity]");
  if (!box) return;
  var form = box.querySelector("form"), note = box.querySelector(".nd-st-note");
  var id = box.dataset.statsEntity, template = Number(box.dataset.statsTemplate);
  var say = function (t) { note.textContent = t; };

  function addRow(key, a, b) {
    var row = document.createElement("div");
    row.className = "nd-st-row";
    var name = document.createElement("input");
    name.className = "nd-st-a"; name.maxLength = key === "abilities" ? 120 : 60; name.value = a || ""; name.setAttribute("aria-label", "Name");
    var value = document.createElement(key === "abilities" ? "textarea" : "input");
    value.className = "nd-st-b"; value.maxLength = key === "abilities" ? 2000 : 400; value.value = b || ""; value.setAttribute("aria-label", "Value");
    if (key === "abilities") value.rows = 2;
    var rm = document.createElement("button");
    rm.type = "button"; rm.className = "nd-st-rm"; rm.textContent = "✕"; rm.setAttribute("aria-label", "Remove");
    row.append(name, value, rm);
    box.querySelector('[data-rows="' + key + '"]').append(row);
    return name;
  }
  function collect() {
    var out = {};
    NUMBERS.concat(TEXTS).forEach(function (k) { out[k] = form.elements[k].value.trim(); });
    Object.keys(SECOND).forEach(function (key) {
      out[key] = Array.from(box.querySelectorAll('[data-rows="' + key + '"] .nd-st-row')).map(function (row) {
        var r = { name: row.querySelector(".nd-st-a").value };
        r[SECOND[key]] = row.querySelector(".nd-st-b").value;
        return r;
      });
    });
    return out;
  }
  async function call(method, url, body) {
    var r = await fetch(url, { method: method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    var d = await r.json().catch(function () { return {}; });
    return { ok: r.ok, data: d };
  }

  box.addEventListener("click", function (e) {
    var add = e.target.closest("[data-add]");
    if (add) addRow(add.dataset.add).focus();
    if (e.target.closest(".nd-st-rm")) e.target.closest(".nd-st-row").remove();
  });
  form.addEventListener("submit", async function (e) {
    e.preventDefault();
    say("Saving…");
    try {
      var r = await call("POST", "/api/entity/" + id + "/stats", collect());
      say(r.ok ? "Saved." : (r.data.detail || "Could not save."));
    } catch (err) { say("Could not reach the server."); }
  });

  var ai = box.querySelector("[data-st-ai]");
  if (ai) ai.addEventListener("click", async function () {
    ai.disabled = true;
    say("Reading the page…");
    try {
      var started = await call("POST", "/api/entities/" + id + "/ai-stats", { use_template: template, variants: 1 });
      if (!started.ok) { say(started.data.detail || "Could not start."); return; }
      var run = started.data.run_id, misses = 0;
      for (;;) {
        await new Promise(function (ok) { setTimeout(ok, 1500); });
        var v = await call("GET", "/api/ai-stats/runs/" + run);
        if (!v.ok) { if (++misses > 5) { say("Lost contact with the run."); return; } continue; }
        misses = 0;
        var d = v.data;
        if (d.status === "running") { say(d.note || "Writing…"); continue; }
        if (d.status === "waiting") { say("The AI has a question."); if (root.ndAiStats) root.ndAiStats.open(id, run); return; }
        var draft = (d.drafts || [])[0];
        var filled = fillFrom(draft && draft.built && draft.built.custom_fields);
        if (!Object.keys(filled).length) { say(d.error || (draft && draft.error) || "The AI found no stats to fill in."); return; }
        NUMBERS.concat(TEXTS).forEach(function (k) { if (filled[k] !== undefined) form.elements[k].value = filled[k]; });
        if (filled.abilities) {
          box.querySelector('[data-rows="abilities"]').textContent = "";
          filled.abilities.forEach(function (a) { addRow("abilities", a.name, a.effect); });
        }
        var warnings = (draft.flags || []).filter(function (f) { return f.level !== "info"; }).length;
        say("Filled — check the numbers, then press Save." + (warnings ? " (" + warnings + " to check)" : ""));
        return;
      }
    } catch (err) { say("Could not reach the server."); } finally { ai.disabled = false; }
  });
})(typeof window !== "undefined" ? window : globalThis);
