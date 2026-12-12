"use strict";
// Files and script runs the Workbench model makes: the chip with download / preview buttons in a chat answer, the collapsed script block, the Reports row and
// the agent log line. Pure string functions (everything escaped): the page and the node tests share them.
(function (root) {
  const esc = (s) => String(s == null ? "" : s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

  function sizeLabel(n) {
    n = Number(n) || 0;
    if (n < 1024) return n + " B";
    if (n < 1024 * 1024) return Math.round(n / 1024) + " KB";
    return (n / 1048576).toFixed(1) + " MB";
  }

  const PREVIEW = { pdf: 1, html: 1, txt: 1, md: 1, csv: 1, json: 1, svg: 1 };

  function urls(pid, id) {
    const base = "/api/ai/projects/" + Number(pid) + "/files/" + Number(id);
    return { download: base + "/download", view: base + "/view" };
  }

  // one file: a name, "PDF · 12 KB", Download and (when a browser can show it) Preview
  function chip(pid, f) {
    const u = urls(pid, f.id);
    const fmt = String(f.format || "").toLowerCase();
    const can = fmt !== "zip";
    return '<span class="wb-file"><span class="wb-file-name">' + esc(f.name) + '</span><span class="wb-file-meta">' + esc(fmt.toUpperCase()) + " · " + sizeLabel(f.size) + "</span>" +
      '<a class="wb-file-btn" href="' + u.download + '" download>Download</a>' +
      (PREVIEW[fmt] ? '<a class="wb-file-btn" href="' + u.view + '" target="_blank" rel="noopener">Preview</a>' : "") +
      (can ? sourceButton(pid, f) : "") + (f.source_error ? '<span class="wb-file-meta wb-file-warn">Not added to the project: ' + esc(f.source_error) + "</span>" : "") + "</span>";
  }

  // "Add to project" / "In project ✓": one click puts the file's text into (or takes it out of) the project's sources
  function sourceButton(pid, f) {
    const on = !!(f.in_project || f.inProject);
    return '<button type="button" class="wb-file-btn wb-file-src" data-wb-src="' + (on ? "1" : "0") + '" data-pid="' + Number(pid) + '" data-fid="' + Number(f.id) + '" aria-pressed="' + (on ? "true" : "false") + '">' +
      (on ? "In project ✓" : "Add to project") + "</button>";
  }

  function toggleSource(pid, fid, on, fetchFn) {
    return fetchFn("/api/ai/projects/" + Number(pid) + "/files/" + Number(fid) + (on ? "/unsource" : "/source"), { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: "{}" })
      .then((r) => r.json().catch(() => ({})).then((j) => ({ ok: r.ok, detail: j && j.detail ? String(j.detail) : "" })));
  }

  if (typeof document !== "undefined") {
    document.addEventListener("click", (e) => {
      const b = e.target && e.target.closest && e.target.closest(".wb-file-src");
      if (!b || b.disabled) return;
      const on = b.getAttribute("data-wb-src") === "1";
      b.disabled = true;
      toggleSource(b.dataset.pid, b.dataset.fid, on, window.fetch.bind(window)).then((res) => {
        b.disabled = false;
        if (!res.ok) { b.title = res.detail || "Could not change this"; b.textContent = "Not possible: " + (res.detail || "failed").slice(0, 60); return; }
        const now = !on;
        b.setAttribute("data-wb-src", now ? "1" : "0"); b.setAttribute("aria-pressed", now ? "true" : "false");
        b.textContent = now ? "In project ✓" : "Add to project"; b.title = "";
        if (typeof window.loadProjectSources === "function") { try { window.loadProjectSources(Number(b.dataset.pid)); } catch (x) { /* the sources list refreshes on its own */ } }
      }).catch(() => { b.disabled = false; b.title = "Could not reach the server"; });
    });
  }

  // a line the server wrote for a made file: [[file:12|Gate tax.pdf|pdf|3456]]
  const LINE = /^\s*\[\[file:(\d+)\|([^|\]\n]*)\|([a-z0-9]+)\|(\d+)(?:\|([01]))?\]\]\s*$/;
  function fileLine(pid, line) {
    const m = LINE.exec(line);
    return m ? chip(pid, { id: Number(m[1]), name: m[2], format: m[3], size: Number(m[4]), in_project: m[5] === "1" }) : null;
  }

  // a fenced block: nd-script is shown collapsed ("Script"), nd-output as the run's output; any other fence is left to the caller (null)
  function fence(info, text) {
    const kind = String(info || "").trim().split(/\s+/)[0];
    if (kind === "nd-script") return '<details class="wb-script"><summary>Script</summary><pre><code>' + esc(text) + "</code></pre></details>";
    if (kind === "nd-output") return '<details class="wb-script" open><summary>Script output</summary><pre><code>' + esc(text) + "</code></pre></details>";
    return null;
  }

  // the Reports row of a `file` report (a.file is what GET .../artifacts gives)
  function reportButtons(pid, a) {
    return a && a.file ? chip(pid, a.file) : "";
  }

  // an agent log entry: its summary, a file chip, and the script with what it printed (collapsed)
  function logHtml(pid, l) {
    let h = esc(l.step + ". " + l.action + (l.summary ? " — " + l.summary : ""));
    if (l.file && l.file.id) h += " " + chip(pid, l.file);
    if (l.script) {
      h += '<details class="wb-script"><summary>Script' + (l.script.ok === false ? " (failed)" : "") + "</summary><pre><code>" + esc(l.script.code) + "</code></pre>" +
        (l.script.output || l.script.error ? '<pre><code>' + esc((l.script.output || "") + (l.script.error ? "Error: " + l.script.error : "")) + "</code></pre>" : "") + "</details>";
    }
    return h;
  }

  const api = { sizeLabel, urls, chip, sourceButton, toggleSource, fileLine, fence, reportButtons, logHtml };
  root.wbFiles = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis);
