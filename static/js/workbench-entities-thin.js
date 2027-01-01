"use strict";
// "Fill thin entries" in the Entities tab (docs/WORKBENCH_TOOLS.md): the list of entries that say little, what to fill, and the job that makes update drafts.
(function (root) {
  const t = (s, vars) => String(root.ndI18n ? root.ndI18n.t(s) : s).replace(/\{(\w+)\}/g, (m, k) => (vars && vars[k] != null ? vars[k] : m));
  const REASONS = { summary: "no summary", body: "very short description", tags: "no tags", links: "no connections", unnamed: "summary does not name it" };
  const STATES = { running: "working…", completed: "finished", cancelled: "cancelled", interrupted: "stopped by a restart", error: "stopped", failed: "failed" };
  const items = (job) => (job && job.result && Array.isArray(job.result.items)) ? job.result.items : [];
  const running = (job) => !!job && job.status === "running";
  const canContinue = (job) => !!job && !running(job) && items(job).some((i) => i.state === "pending" || i.state === "error");

  // "2 of 3 filled · finished"
  function progressLine(job) {
    if (!job) return "";
    const all = items(job), filled = all.filter((i) => i.state === "done").length;
    const bits = [t("{done} of {total} filled", { done: filled, total: all.length })];
    bits.push(job.waiting_for_chat ? t("waiting for the chat") : t(STATES[job.status] || job.status));
    return bits.join(" · ");
  }
  // one line per entry of the job
  function itemLines(job) {
    return items(job).map((i) => {
      if (i.state === "done") return i.name + " — " + t("draft made");
      if (i.state === "skipped") return i.name + " — " + t(i.why || "skipped");
      if (i.state === "error") return i.name + " — " + String(i.error || t("failed"));
      return i.name + " — " + t("waiting");
    });
  }
  const api = { progressLine, itemLines, canContinue, running, REASONS };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbThin = api;
  if (typeof document === "undefined") return;

  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const SHOWN = 20;
  let pid = 0, data = null, job = null, shown = SHOWN, timer = null, seq = 0;
  const picked = new Set();

  const path = (p) => "/api/ai/projects/" + pid + p;
  async function call(method, p, body) {
    try {
      const r = await fetch(path(p), { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
      return { ok: r.ok, data: await r.json().catch(() => ({})) };
    } catch (e) { return { ok: false, data: {} }; }
  }
  const say = (text) => { $("wb-thin-msg").textContent = text ? t(text) : ""; };
  const fields = () => Array.from(document.querySelectorAll("#wb-thin [data-thin-field]")).filter((c) => c.checked).map((c) => c.dataset.thinField);

  function drawList() {
    const list = $("wb-thin-list");
    list.replaceChildren();
    const entries = (data && data.entries) || [];
    entries.slice(0, shown).forEach((e) => {
      const li = el("li", "wb-ent-row wb-thin-row");
      const label = el("label", "wb-ent-check");
      const box = el("input");
      box.type = "checkbox"; box.value = String(e.id); box.checked = picked.has(e.id);
      box.onchange = () => {
        if (box.checked && picked.size >= data.max) { box.checked = false; say(t("Tick at most {n} entries at a time.", { n: data.max })); return; }
        if (box.checked) picked.add(e.id); else picked.delete(e.id);
        say(""); drawButtons();
      };
      const name = el("strong", "", e.name); name.setAttribute("data-i18n-skip", "");
      label.append(box, name);
      const why = e.reasons.map((r) => t(REASONS[r] || r)).concat(e.hidden ? [t("GM only")] : [], e.waiting ? [t("a draft is waiting")] : []);
      const open = el("a", "wb-thin-open", t("Open")); open.href = "/entity/" + e.id; open.target = "_blank"; open.rel = "noopener";
      li.append(label, el("span", "wb-sub", why.join(" · ")), open);
      list.appendChild(li);
    });
    $("wb-thin-more").hidden = entries.length <= shown;
    $("wb-thin-count").textContent = data ? String(data.total) : "";
    if (data && !entries.length) say("No thin entries found.");
  }
  function drawButtons() {
    $("wb-thin-start").disabled = !picked.size || !fields().length || running(job);
    $("wb-thin-start").textContent = picked.size ? t("Fill ticked entries ({n})", { n: picked.size }) : t("Fill ticked entries");
    $("wb-thin-stop").hidden = !running(job);
    $("wb-thin-resume").hidden = !canContinue(job);
  }
  function drawJob() {
    $("wb-thin-progress").textContent = job ? progressLine(job) + (running(job) ? "" : " · " + t("Check the drafts in Drafts & Changes.")) : "";
    const out = $("wb-thin-items");
    out.replaceChildren(...(job ? itemLines(job).map((l) => { const li = el("li", "wb-sub", l); li.setAttribute("data-i18n-skip", ""); return li; }) : []));
    if (job && job.error) say(job.error);
    drawButtons();
  }

  async function loadJob() {
    const mine = ++seq, project = pid;
    clearTimeout(timer);
    const r = await call("GET", "/jobs");
    if (mine !== seq || project !== pid || !r.ok) return;
    const was = running(job);
    job = (r.data.jobs || []).find((j) => j.playbook === "fill_thin") || null;
    drawJob();
    if (running(job)) timer = setTimeout(loadJob, 2000);
    else if (was) {
      picked.clear();
      await loadList();
      if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(pid);
      if (typeof root.loadProjectJobs === "function") root.loadProjectJobs(pid);
    }
  }
  async function loadList() {
    const project = pid;
    const r = await call("GET", "/thin");
    if (project !== pid) return;
    if (!r.ok) { say(r.data.detail || "Could not load the entries"); return; }
    data = r.data;
    const here = new Set(data.entries.map((e) => e.id));
    Array.from(picked).forEach((id) => { if (!here.has(id)) picked.delete(id); });
    if (root.wbBatch) root.wbBatch.drawWriter($("wb-thin-writer"), data.writer);
    say("");
    drawList(); drawButtons();
  }
  function refresh() { if (pid && $("wb-thin").open) { loadList(); loadJob(); } }

  let wired = false;
  function load(id) {
    if (!wired) {
      wired = true;
      $("wb-thin").addEventListener("toggle", refresh);
      document.querySelectorAll("#wb-thin [data-thin-field]").forEach((c) => { c.onchange = drawButtons; });
      $("wb-thin-more").onclick = () => { shown += SHOWN; drawList(); };
      $("wb-thin-start").onclick = async () => {
        $("wb-thin-start").disabled = true;
        const r = await call("POST", "/thin", { entries: Array.from(picked), fields: fields() });
        if (!r.ok) { say(r.data.detail || "Could not start"); drawButtons(); return; }
        say("");
        job = { id: r.data.job_id, status: "running", result: {} };
        loadJob();
        if (typeof root.loadProjectJobs === "function") root.loadProjectJobs(pid);
      };
      $("wb-thin-stop").onclick = async () => { if (job) { await call("POST", "/jobs/" + job.id + "/cancel", {}); loadJob(); } };
      $("wb-thin-resume").onclick = async () => {
        if (!job) return;
        const r = await call("POST", "/jobs/" + job.id + "/restart", {});
        if (!r.ok) say(r.data.detail || "Could not continue");
        else { say(""); job = Object.assign({}, job, { status: "running" }); }
        loadJob();
      };
    }
    if (id === pid) { refresh(); return; }
    pid = id; data = null; job = null; shown = SHOWN; picked.clear(); clearTimeout(timer);
    $("wb-thin-list").replaceChildren(); $("wb-thin-count").textContent = ""; say("");
    drawJob();
    refresh();
  }
  api.load = load;
})(typeof window !== "undefined" ? window : globalThis);
