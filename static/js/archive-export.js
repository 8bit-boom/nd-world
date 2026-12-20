"use strict";
// The "Export entities as an archive" card on /export (docs/IMPORT_PLAN.md EX-06). The words and payloads are in archive-export-core.js.
(function () {
  var core = window.ndArchiveExportCore;
  var card = document.getElementById("archive-export-card");
  if (!card || !core) { return; }
  var $ = function (name) { return card.querySelector("[name='" + name + "']"); };
  var state = $("what");
  var warn = document.getElementById("ax-warning");
  var est = document.getElementById("ax-estimate");
  var btn = document.getElementById("ax-download");
  var timer = null;

  function checked(name) { var el = card.querySelector("[name='" + name + "']:checked"); return el ? el.value : ""; }
  function form() {
    return {
      what: state.value, kind: $("kind").value, folder: $("folder").value, tag: $("tag").value, campaign_id: $("campaign_id").value, ids: $("ids").value,
      layout: checked("layout"), audience: checked("audience"),
      include: { pictures: $("inc_pictures").checked, notes: $("inc_notes").checked, clips: $("inc_clips").checked, summary: $("inc_summary").checked, transcripts: $("inc_transcripts").checked },
    };
  }
  function showFields() {
    card.querySelectorAll("[data-for]").forEach(function (el) { el.style.display = el.getAttribute("data-for").split(" ").indexOf(state.value) >= 0 ? "" : "none"; });
  }
  function showWarning() {
    var text = core.warningFor(checked("audience"));
    warn.textContent = text;
    warn.style.display = text ? "" : "none";
  }
  async function post(url, body) {
    var r = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
    var j = {};
    try { j = await r.json(); } catch (e) { /* not JSON */ }
    if (!r.ok) { throw new Error(j.detail || j.error || ("Error " + r.status)); }
    return j;
  }
  async function refresh() {
    showFields(); showWarning();
    est.textContent = "Counting…";
    btn.disabled = true;
    try {
      var j = await post("/api/archive-export/estimate", core.selectionPayload(form()));
      est.textContent = core.estimateText(j.estimate);
      btn.disabled = !(j.estimate && j.estimate.counts && j.estimate.counts.entities > 0);
      if (btn.disabled) { est.textContent = "Nothing matches this choice."; }
    } catch (e) { est.textContent = e.message; }
  }
  function later() { showFields(); showWarning(); clearTimeout(timer); timer = setTimeout(refresh, 250); }

  btn.addEventListener("click", async function () {
    btn.disabled = true;
    try {
      var j = await post("/api/archive-export", core.selectionPayload(form()));
      window.location.href = j.download_url;
      est.textContent = "Download started: " + j.file_name;
    } catch (e) { est.textContent = e.message; }
    setTimeout(function () { btn.disabled = false; }, 1500);
  });
  card.addEventListener("input", later);
  card.addEventListener("change", later);

  fetch("/api/archive-export/options").then(function (r) { return r.json(); }).then(function (o) {
    if (!o || !o.ok) { return; }
    (o.kinds || []).forEach(function (k) { var op = document.createElement("option"); op.value = k.id; op.textContent = k.label; $("kind").appendChild(op); });
    (o.campaigns || []).forEach(function (c) { var op = document.createElement("option"); op.value = String(c.id); op.textContent = c.name; $("campaign_id").appendChild(op); });
    var d = o.include_defaults || {};
    ["pictures", "notes", "clips", "summary", "transcripts"].forEach(function (k) { $("inc_" + k).checked = !!d[k]; });
    var pre = new URLSearchParams(window.location.search).get("ids");
    if (pre) { state.value = "ids"; $("ids").value = pre; }
    refresh();
  }).catch(function () { est.textContent = "The export options could not be loaded."; });
})();
