"use strict";
// WB-42: "Write it as a job…" for a long entity text (200 to 10,000 words): the form inside the composer's text options, the estimate that was shown, and the
// background job (POST /api/ai/projects/{pid}/long-text) that outlines the text and writes it section by section into one GM-only draft. The jobs list shows
// progress, Cancel and Continue; this form follows the job for a line of progress. Pure helpers are tested in Node.
(function (root) {
  const MIN = 200, MAX = 10000, POLL_MS = 2500;

  function check(v) {
    if (!String((v && v.request) || "").trim()) return { ok: false, error: "Say what to write: for example “the Barracks of Lattis: its garrison, its routines and its secrets”." };
    const n = Number(v && v.words);
    if (!Number.isInteger(n) || n < MIN || n > MAX) return { ok: false, error: "Words: a whole number from " + MIN + " to " + MAX + " (shorter texts are one request in the chat)." };
    return { ok: true };
  }
  function body(v) {
    const out = { request: String(v.request || "").trim().slice(0, 2000), words: Number(v.words) };
    if (v.kind) out.kind = String(v.kind);
    if (v.creativity) out.creativity = String(v.creativity);
    if (v.name && String(v.name).trim()) out.name = String(v.name).trim().slice(0, 120);
    out.language = v.russian ? "ru" : "en";
    return out;
  }

  let poll = null;
  // prefill: {words, text, kind, creativity, russian, estimate}
  function mount(host, pid, prefill) {
    if (!host) return;
    host.replaceChildren();
    clearTimeout(poll);
    const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
    const wrap = el("div", "wb-batch wb-long");
    wrap.setAttribute("role", "group");
    wrap.setAttribute("aria-label", "Write a long text section by section");
    wrap.appendChild(el("div", "wb-batch-title", "Write it section by section"));
    const e = prefill && prefill.estimate;
    const t = (s) => (window.ndI18n ? window.ndI18n.t(s) : s);
    wrap.appendChild(el("div", "wb-batch-help", t("A background job: an outline first, then one request per section, each told the outline and what came before (the facts and names, and with a larger model the earlier text itself). You can close this page. The result is one GM-only draft in Drafts & Changes that grows section by section; nothing is applied.")
      + (e ? " " + t("This text: about {sections} sections of about {words} words.").replace("{sections}", e.sections).replace("{words}", e.section_words) : "")));
    const req = el("textarea", "wb-input wb-batch-brief");
    req.rows = 3; req.maxLength = 2000; req.placeholder = "What to write, e.g. “the Barracks of Lattis: its garrison, its routines and its secrets”";
    req.value = (prefill && prefill.text) || "";
    req.setAttribute("aria-label", "What to write");
    wrap.appendChild(req);
    const row = el("div", "wb-batch-row");
    const label = el("label", "wb-batch-field"); label.appendChild(el("span", "", "Words (" + MIN + "–" + MAX + ")"));
    const words = el("input", "wb-input"); words.type = "number"; words.min = String(MIN); words.max = String(MAX); words.step = "50"; words.inputMode = "numeric"; words.value = String((prefill && prefill.words) || 1500);
    label.appendChild(words); row.appendChild(label);
    const nl = el("label", "wb-batch-field"); nl.appendChild(el("span", "", "Name (optional)"));
    const name = el("input", "wb-input"); name.type = "text"; name.maxLength = 120; name.placeholder = "the model chooses";
    nl.appendChild(name); row.appendChild(nl);
    wrap.appendChild(row);
    const bar = el("div", "wb-batch-actions");
    const go = el("button", "new-chat-btn wb-batch-go", "Start writing"); go.type = "button";
    const close = el("button", "new-chat-btn", "Close"); close.type = "button";
    bar.append(go, close); wrap.appendChild(bar);
    const status = el("div", "wb-batch-status"); status.setAttribute("role", "status"); status.setAttribute("aria-live", "polite");
    wrap.appendChild(status);
    host.appendChild(wrap);
    close.onclick = () => { clearTimeout(poll); host.replaceChildren(); host.hidden = true; };
    const B = root.wbBatch;
    const follow = (jid) => {
      const tick = async () => {
        if (!document.body.contains(status)) return;
        let job = null;
        try { job = ((await (await fetch("/api/ai/projects/" + pid + "/jobs", { credentials: "same-origin" })).json()).jobs || []).find((j) => j.id === jid); } catch (_) { /* next tick */ }
        if (job && B) {
          const r = job.result || {};
          status.textContent = B.progressLine(job) + (r.words_done ? " · " + r.words_done + " words so far" : "") + (B.running(job) ? "" : " — open Drafts & Changes to review.");
          if (typeof root.loadProjectChanges === "function") root.loadProjectChanges(pid);
          if (typeof root.loadProjectJobs === "function") root.loadProjectJobs(pid);
        }
        if (!job || (B && B.running(job))) poll = setTimeout(tick, POLL_MS);
      };
      tick();
    };
    go.onclick = async () => {
      const values = { request: req.value, words: words.value, name: name.value, kind: prefill && prefill.kind, creativity: prefill && prefill.creativity, russian: prefill && prefill.russian };
      const c = check(values);
      if (!c.ok) { status.textContent = "⚠ " + c.error; return; }
      go.disabled = true; status.textContent = "Starting…";
      let r = null;
      try { const res = await fetch("/api/ai/projects/" + pid + "/long-text", { method: "POST", headers: { "Content-Type": "application/json" }, credentials: "same-origin", body: JSON.stringify(body(values)) }); r = { ok: res.ok, data: await res.json().catch(() => ({})) }; } catch (_) { r = null; }
      go.disabled = false;
      if (!r || !r.ok) { status.textContent = "⚠ " + ((r && r.data && r.data.detail) || "Could not reach the server"); return; }
      status.textContent = "Started job #" + r.data.job_id + "…";
      follow(r.data.job_id);
    };
    host.hidden = false;
    req.focus();
  }

  const api = { check, body, mount, MIN, MAX };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbLong = api;
})(typeof window !== "undefined" ? window : globalThis);
