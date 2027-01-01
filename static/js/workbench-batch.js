"use strict";
// WB-24: "Make several…" in the ✨ Create row. One brief, how many (1-12), an optional kind, folder and tags; the server makes one draft per item as a background
// job (POST /api/ai/projects/{pid}/batch) that goes on when this page is closed. The pure helpers (request body, progress line, item lines, whether Continue
// applies) are tested in Node; mount() is the DOM.
(function (root) {
  const MAX = 12, DEFAULT = 6, POLL_MS = 2500;
  const KINDS = [["", "Any kind"], ["character", "Character"], ["location", "Location"], ["organization", "Faction"], ["creature", "Creature"], ["item", "Item"], ["event", "Event"]];

  // The request for the form's values, or null with why not
  function check(v) {
    const brief = String((v && v.brief) || "").trim();
    if (!brief) return { ok: false, error: "Say what to make: for example “six harbour NPCs, each with a secret”." };
    const n = Number(v && v.count);
    if (!Number.isInteger(n) || n < 1 || n > MAX) return { ok: false, error: "How many: a whole number from 1 to " + MAX + "." };
    return { ok: true };
  }
  function body(v) {
    const out = { brief: String(v.brief || "").trim().slice(0, 2000), count: Number(v.count) };
    if (v.kind) out.kind = String(v.kind);
    const folder = String(v.folder || "").trim();
    if (folder) out.folder = folder.slice(0, 256);
    const tags = String(v.tags || "").split(/[,;\n]/).map((t) => t.trim()).filter(Boolean).slice(0, 12);
    if (tags.length) out.tags = tags;
    // what the composer holds: the tagged entries, how much to add, how long, "Look at pictures" and the model size
    if (v.primary && v.primary.length) out.primary = v.primary;
    ["creativity", "length_words", "look", "light"].forEach((k) => { if (v[k]) out[k] = v[k]; });
    return out;
  }
  // Which model writes, and a warning when the chat uses another one (switching means a reload). writers: {chat, make, differ}
  function writerLines(writers, say) {
    const t = say || ((s) => (root.ndI18n ? root.ndI18n.t(s) : s));
    if (!writers || !writers.make) return [];
    const out = [t("Written by {model}.").split("{model}").join(writers.make)];
    if (writers.differ) out.push(t("The chat uses {model}. Switching models means a reload, which takes a while.").split("{model}").join(writers.chat));
    return out;
  }
  function drawWriter(node, writers) {
    if (!node) return;
    const lines = writerLines(writers);
    node.hidden = !lines.length;
    node.textContent = lines.join(" ");
    node.classList.toggle("wb-writer-warn", !!(writers && writers.differ));
    node.setAttribute("data-i18n-skip", "");
  }
  const items = (job) => (job && job.result && Array.isArray(job.result.items)) ? job.result.items : [];
  const total = (job) => Number(job && job.result && job.result.total) || items(job).length || 0;
  const made = (job) => items(job).filter((i) => i.state === "done").length;
  const running = (job) => !!job && ["running", "pending", "generating"].indexOf(job.status) >= 0;

  // "3 of 6 made", with the state in words
  function progressLine(job) {
    if (!job) return "";
    const t = total(job), m = made(job), failed = items(job).filter((i) => i.state === "error").length;
    const bits = [m + " of " + t + (job.playbook === "long_text" ? " sections written" : " made")];
    if (failed && !running(job)) bits.push(failed + " failed");
    const words = { running: "working…", completed: "finished", cancelled: "cancelled", interrupted: "stopped by a restart", error: "stopped", failed: "failed" };
    if (job.result && job.result.looking && running(job) && !made(job)) bits.push(job.result.looking);
    bits.push(job.waiting_for_chat ? "waiting for the chat" : words[job.status] || job.status);
    return bits.join(" · ");
  }
  // One line per item for the job's details
  function itemLines(job) {
    return items(job).map(itemLine(job)).concat(checkLines(job));
  }
  // (LM-16) the last check of a long text: repeated scenes and changed names, reported only
  function checkLines(job) {
    const check = job && job.result && job.result.check;
    if (!check) return [];
    const issues = check.issues || [];
    const t = (s) => (root.ndI18n ? root.ndI18n.t(s) : s);
    if (!issues.length) return [t(check.note || "Checked for repeated scenes and changed names: none found.")];
    return issues.map((i) => "⚠ " + t(i.kind === "name" ? "A name changes:" : "Repeated:") + " " + (i.detail || "") + " “" + (i.quote || "") + "”");
  }
  function itemLine(job) {
    return ((i) => {
      const n = i.k + ". ";
      if (i.state === "done" && job.playbook === "long_text") return n + (i.name || "?") + " — " + (i.words || 0) + " words";
      if (i.state === "done") return n + (i.name || "?") + (i.kind ? " (" + i.kind + ")" : "") + " — draft #" + i.change_id + (i.flag === "dup" ? " · probably already exists" : "");
      if (i.state === "error") return n + "⚠ " + (i.error || "failed");
      return n + "waiting";
    });
  }
  // Continue makes the items that are not done; offered whenever the job is not running and something is missing
  function canContinue(job) {
    return !!job && (job.playbook === "create_batch" || job.playbook === "long_text") && !running(job) && made(job) < total(job);
  }

  async function postJson(url, data) {
    const res = await fetch(url, { method: "POST", headers: { "Content-Type": "application/json" }, credentials: "same-origin", body: JSON.stringify(data || {}) });
    return { ok: res.ok, status: res.status, data: await res.json().catch(() => ({})) };
  }

  let poll = null;
  // The form, inside `host`. prefill: {brief, kind, primary, creativity, length_words, look, light}
  function mount(host, pid, prefill) {
    if (!host) return;
    host.replaceChildren();
    clearTimeout(poll);
    const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
    const wrap = el("div", "wb-batch");
    wrap.setAttribute("role", "group");
    wrap.setAttribute("aria-label", "Make several entities");
    wrap.appendChild(el("div", "wb-batch-title", "Make several"));
    wrap.appendChild(el("div", "wb-batch-help", "One request per entity, one after another, as a background job: you can close this page. Each result is a GM-only draft you review in Drafts & Changes; nothing is applied."));
    const brief = el("textarea", "wb-input wb-batch-brief");
    brief.rows = 3; brief.maxLength = 2000; brief.placeholder = "What to make, e.g. “six harbour NPCs, each with a secret and a reason to meet the party”";
    brief.value = (prefill && prefill.brief) || "";
    brief.setAttribute("aria-label", "What to make");
    wrap.appendChild(brief);
    const row = el("div", "wb-batch-row");
    const field = (label, input) => { const l = el("label", "wb-batch-field"); l.appendChild(el("span", "", label)); l.appendChild(input); row.appendChild(l); return input; };
    const count = el("input", "wb-input"); count.type = "number"; count.min = "1"; count.max = String(MAX); count.value = String(DEFAULT); count.inputMode = "numeric";
    field("How many (1–" + MAX + ")", count);
    const kind = el("select", "wb-input");
    KINDS.forEach(([v, t]) => { const o = el("option", "", t); o.value = v; kind.appendChild(o); });
    kind.value = (prefill && prefill.kind) || "";
    field("Kind", kind);
    const folder = el("input", "wb-input"); folder.type = "text"; folder.maxLength = 256; folder.placeholder = "optional";
    field("Folder", folder);
    const tags = el("input", "wb-input"); tags.type = "text"; tags.placeholder = "optional, comma separated";
    field("Tags", tags);
    wrap.appendChild(row);
    const writer = el("p", "wb-writer"); writer.hidden = true;
    wrap.appendChild(writer);
    const bar = el("div", "wb-batch-actions");
    const go = el("button", "new-chat-btn wb-batch-go", "Start the batch"); go.type = "button";
    const close = el("button", "new-chat-btn", "Close"); close.type = "button";
    bar.append(go, close);
    wrap.appendChild(bar);
    const status = el("div", "wb-batch-status"); status.setAttribute("role", "status"); status.setAttribute("aria-live", "polite");
    wrap.appendChild(status);
    const readBox = el("div", "wb-batch-read");
    wrap.appendChild(readBox);
    host.appendChild(wrap);
    // the world's own kinds, and which model writes
    fetch("/api/ai/projects/" + pid + "/wb-settings", { credentials: "same-origin" }).then((r) => (r.ok ? r.json() : null)).then((d) => {
      if (!d) return;
      if (d.kinds && d.kinds.length) {
        const keep = kind.value;
        kind.replaceChildren();
        [["", "Any kind"]].concat(d.kinds.map((k) => [k.id, k.id === "organization" ? "Faction" : k.label])).forEach(([v, t]) => { const o = el("option", "", t); o.value = v; kind.appendChild(o); });
        kind.value = [...kind.options].some((o) => o.value === keep) ? keep : "";
      }
      drawWriter(writer, d.writers);
    }).catch(() => {});
    close.onclick = () => { clearTimeout(poll); host.replaceChildren(); host.hidden = true; };

    const follow = (jid) => {
      const tick = async () => {
        if (!document.body.contains(status)) return;
        let job = null;
        try {
          const r = await fetch("/api/ai/projects/" + pid + "/jobs", { credentials: "same-origin" });
          job = ((await r.json()).jobs || []).find((j) => j.id === jid);
        } catch (_) { /* the next tick tries again */ }
        if (job) {
          status.textContent = progressLine(job) + (running(job) ? "" : " — open Drafts & Changes to review.");
          // what the batch read and looked at
          const read = (job.result && job.result.context) || {};
          readBox.replaceChildren();
          const line = root.wbTags && root.wbTags.readLine(read.read);
          if (line) readBox.appendChild(line);
          const pics = root.wbPictures && root.wbPictures.line && root.wbPictures.line(read.pictures, pid, (s) => { status.textContent = s; });
          if (pics) readBox.appendChild(pics);
          if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(pid);
          if (typeof root.loadProjectJobs === "function") root.loadProjectJobs(pid);
        }
        if (!job || running(job)) poll = setTimeout(tick, POLL_MS);
      };
      tick();
    };
    go.onclick = async () => {
      const values = Object.assign({}, prefill && prefill.composer ? prefill.composer() : {}, { brief: brief.value, count: count.value, kind: kind.value, folder: folder.value, tags: tags.value });
      const c = check(values);
      if (!c.ok) { status.textContent = "⚠ " + c.error; return; }
      go.disabled = true; status.textContent = "Starting…";
      let r = null;
      try { r = await postJson("/api/ai/projects/" + pid + "/batch", body(values)); } catch (_) { r = null; }
      go.disabled = false;
      if (!r || !r.ok) { status.textContent = "⚠ " + ((r && r.data && r.data.detail) || "Could not reach the server"); return; }
      status.textContent = "Started batch #" + r.data.job_id + "…";
      follow(r.data.job_id);
    };
    host.hidden = false;
    brief.focus();
  }

  const api = { check, body, progressLine, itemLines, canContinue, mount, writerLines, drawWriter, MAX, DEFAULT, running };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbBatch = api;
})(typeof window !== "undefined" ? window : globalThis);
