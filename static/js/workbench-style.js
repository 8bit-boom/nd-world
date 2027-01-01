"use strict";
// The world style guide on the Workbench page (docs/WORKBENCH_STYLE.md): scan the world, read what it says, edit it, switch it on for writing and for
// pictures, and take or throw away a new version. The first functions are pure (shared with the node tests); the rest runs on the page.
(function (root) {
  const PHASE = { reading: "Reading the world", merging: "Putting the notes together", writing: "Writing the guide" };
  // what the job says, for the progress line: [words, "done of total"]
  const progress = (job) => (!job || job.status !== "running" ? null : [PHASE[job.phase] || PHASE.reading, job.total ? job.done + "/" + job.total : ""]);
  // which buttons the state of the job allows
  const actions = (job) => ({ scan: !job || job.status !== "running", stop: !!job && job.status === "running", resume: !!job && ["cancelled", "interrupted", "error"].includes(job.status) });
  const JOB_END = { cancelled: "The scan was stopped.", interrupted: "A restart interrupted the scan.", error: "The scan could not finish.", done: "The scan finished." };
  // what was read: [words, number] pairs, the zero ones left out (the first two always)
  const report = (r) => (!r ? [] : [["Entries read", r.read], ["of", r.entries], ["Hidden entries left out", r.hidden], ["Names only", r.bare], ["Cut to their beginning", r.shortened],
    ["Not read because the model failed", r.failed], ["Pieces", r.pieces]].filter((p, i) => i < 2 || p[1] > 0));
  const changes = (c) => (!c ? [] : [["Added", c.added], ["Changed", c.changed], ["Removed", c.removed]].filter((p) => p[1] > 0));
  // which halves an answer was written with
  const applied = (v) => String(v || "").split(",").map((p) => ({ writing: "writing", image: "pictures" })[p]).filter(Boolean);
  // a hand-edited guide is only replaced after the GM says so
  const needsAsking = (guide, dirty, part) => !!dirty || !!(guide && guide.edited_at && part);

  const api = { progress, actions, report, changes, applied, needsAsking };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbStyle = api;

  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const tr = (s) => (root.ndI18n && root.ndI18n.t ? root.ndI18n.t(s) : s);
  const keep = (tag, text) => { const e = el(tag, "", text); e.setAttribute("data-i18n-skip", ""); return e; };
  let pid = 0, data = null, timer = 0, dirty = false, asked = 0;

  // the line under an answer
  api.note = function (value) {
    const parts = applied(value);
    if (!parts.length) return null;
    const p = el("p", "wb-msg-guide wb-msg-style");
    p.append(el("span", "", "🎨 "), el("span", "", "World style guide applied"), el("span", "", ": "));
    parts.forEach((x, i) => { if (i) p.append(el("span", "", ", ")); p.append(el("span", "", x)); });
    return p;
  };

  const url = (act) => "/api/ai/projects/" + pid + "/style-guide" + (act ? "/" + act : "");
  async function call(act, body) {
    const r = await fetch(url(act), { method: act ? "POST" : "GET", credentials: "same-origin", headers: act ? { "Content-Type": "application/json" } : undefined, body: act ? JSON.stringify(body || {}) : undefined });
    return { ok: r.ok, data: await r.json().catch(() => ({})) };
  }
  const say = (t) => { $("wb-sg-msg").textContent = t || ""; };

  // "Words 3 · Words 4"
  function pairs(box, lead, list) {
    box.replaceChildren();
    if (lead) box.append(el("span", "", lead), el("span", "", ": "));
    list.forEach((p, i) => { if (i) box.append(el("span", "", p[0] === "of" ? " " : " · ")); box.append(el("span", "", p[0]), el("span", "", " "), keep("b", String(p[1]))); });
    box.hidden = !list.length;
  }

  function paint() {
    const d = data || {}, g = d.guide, n = d.pending, job = d.job, act = actions(job);
    $("wb-sg-scan").hidden = !act.scan;
    $("wb-sg-scan").textContent = g || n ? "Scan the world again" : "Scan the world";
    $("wb-sg-stop").hidden = !act.stop;
    $("wb-sg-resume").hidden = !act.resume;
    $("wb-sg-gm").disabled = !act.scan;

    const line = $("wb-sg-progress"), running = progress(job);
    line.replaceChildren();
    if (running) line.append(el("span", "", running[0]), el("span", "", " "), keep("b", running[1]));
    else if (job && job.status !== "done") {
      line.append(el("span", "", JOB_END[job.status] || ""));
      if (job.error) line.append(el("span", "", " "), keep("span", job.error));
    } else if (job) line.append(el("span", "", n ? "The scan finished. Read the new version below, then use it or throw it away." : ""));

    $("wb-sg-state").textContent = !g ? "" : d.writing_on || d.image_on ? "on" : "off";
    $("wb-sg-current").hidden = !g && !n;
    const made = $("wb-sg-made");
    made.replaceChildren();
    if (g) {
      made.append(el("span", "", g.made_at ? "Made" : "Written by hand"));
      if (g.made_at) made.append(el("span", "", " "), keep("span", new Date(g.made_at * 1000).toLocaleString()));
      if (g.edited_at) made.append(el("span", "", " · "), el("span", "", "edited by hand"));
      if (g.include_gm) made.append(el("span", "", " · "), el("span", "", "includes GM-only material"));
    }
    pairs($("wb-sg-changes"), "Since the scan, entries", changes(g && g.changes));
    pairs($("wb-sg-report"), "", report(g && g.made_at ? g.report : null));
    pairs($("wb-sg-new-report"), "", report(n && n.report));
    $("wb-sg-new-gm").hidden = !(n && n.include_gm);

    ["writing", "image"].forEach((k) => {
      const box = $("wb-sg-" + k);
      if (!dirty) box.value = g ? g[k] : "";
      $("wb-sg-" + k + "-new-wrap").hidden = !n;
      $("wb-sg-" + k + "-new").value = n ? n[k] : "";
      $("wb-sg-" + k + "-short").textContent = g ? g[k + "_short"] : "";
      $("wb-sg-" + k + "-short-wrap").hidden = !(g && g[k + "_short"] && g[k + "_short"] !== g[k]);
      $("wb-sg-" + k + "-on").checked = !!d[k + "_on"];
      $("wb-sg-" + k + "-on").disabled = !g;
    });
    $("wb-sg-new-actions").hidden = !n;
    $("wb-sg-delete").hidden = !g && !n;
  }

  function take(d) {
    data = d;
    clearTimeout(timer);
    paint();
    if (d.job && d.job.status === "running") timer = setTimeout(() => refresh(), 1500);
  }
  async function refresh() {
    const mine = ++asked, p = pid;
    const r = await call("").catch(() => null);
    // an answer for another project, or an older one, is dropped
    if (mine !== asked || p !== pid) return false;
    if (r && r.ok) { take(r.data); return true; }
    else if (data && data.job && data.job.status === "running") timer = setTimeout(() => refresh(), 4000);
    return false;
  }
  async function post(act, body, done) {
    const p = pid;
    const r = await call(act, body).catch(() => null);
    if (p !== pid) return false;
    if (!r || !r.ok) { say((r && r.data && r.data.detail) || "That did not work."); return false; }
    say(done || "");
    if (r.data.job !== undefined) { asked++; take(r.data); } else await refresh();
    return true;
  }

  api.load = function (projectId) {
    if (!$("wb-sg")) return false;
    pid = projectId; data = null; dirty = false; clearTimeout(timer); say("");
    return pid ? refresh() : false;
  };
  api.cancel = function () {
    asked++;
    pid = 0;
    data = null;
    dirty = false;
    clearTimeout(timer);
  };

  function wire() {
    if (!$("wb-sg")) return;
    ["writing", "image"].forEach((k) => {
      $("wb-sg-" + k).addEventListener("input", () => { dirty = true; });
      $("wb-sg-" + k + "-on").addEventListener("change", (e) => post("save", { [k + "_on"]: e.target.checked }));
    });
    $("wb-sg-gm").addEventListener("change", (e) => { $("wb-sg-gm-warn").hidden = !e.target.checked; });
    $("wb-sg-scan").onclick = () => post("scan", { include_gm: $("wb-sg-gm").checked });
    $("wb-sg-stop").onclick = () => post("stop");
    $("wb-sg-resume").onclick = () => post("resume");
    $("wb-sg-save").onclick = async () => {
      const was = dirty;
      dirty = false;
      if (!(await post("save", { writing: $("wb-sg-writing").value, image: $("wb-sg-image").value }, "Guide saved."))) dirty = was;
    };
    const accept = (part) => async () => {
      if (needsAsking(data && data.guide, dirty, part) && !root.confirm(tr("Your own edits to the current guide will be replaced. Go on?"))) return;
      const was = dirty;
      dirty = false;
      if (!(await post("accept", { part }, "The new version is in use."))) dirty = was;
    };
    $("wb-sg-accept").onclick = accept("both");
    $("wb-sg-accept-writing").onclick = accept("writing");
    $("wb-sg-accept-image").onclick = accept("image");
    $("wb-sg-discard").onclick = () => post("discard", {}, "The new version was thrown away.");
    $("wb-sg-delete").onclick = async () => {
      if (!root.confirm(tr("Delete the world style guide?"))) return;
      dirty = false;
      await post("delete", {}, "Guide deleted.");
    };
    // opened: what another tab or device did since
    $("wb-sg").addEventListener("toggle", () => { if ($("wb-sg").open && pid) refresh(); });
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", wire); else wire();
})(typeof window !== "undefined" ? window : globalThis);
