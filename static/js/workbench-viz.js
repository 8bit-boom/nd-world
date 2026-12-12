"use strict";
// The buttons on the Workbench's tables and charts (one delegated listener): copy, CSV, "Chart this", download SVG / PNG, copy image, save to the project's
// files, expand. The pure parts (rendering, CSV) are in workbench-markdown.js and workbench-chart.js.
(function (root) {
  if (typeof document === "undefined") return;
  const MD = () => root.wbMarkdown, CH = () => root.wbChart;
  const jparse = (s) => { try { return JSON.parse(s); } catch (e) { return null; } };

  function tableData(box) {
    const d = jparse(box.getAttribute("data-table") || "");
    if (d && d.rows) return d;
    const rows = Array.from(box.querySelectorAll("tr")).map((tr) => Array.from(tr.children).map((c) => c.textContent.trim()));
    return { rows, align: [] };
  }
  function flash(box, text) {
    const cap = box.querySelector(".wb-viz-cap");
    if (!cap) return;
    if (!cap.dataset.keep) cap.dataset.keep = cap.textContent;
    cap.textContent = text;
    clearTimeout(cap._t); cap._t = setTimeout(() => { cap.textContent = cap.dataset.keep; }, 1800);
  }
  function download(name, blob) {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob); a.download = name; document.body.appendChild(a); a.click();
    setTimeout(() => { URL.revokeObjectURL(a.href); a.remove(); }, 500);
  }
  async function copyText(text, box) {
    try { await navigator.clipboard.writeText(text); flash(box, "Copied"); }
    catch (e) {
      const ta = document.createElement("textarea"); ta.value = text; ta.style.position = "fixed"; ta.style.opacity = "0"; document.body.appendChild(ta); ta.select();
      try { document.execCommand("copy"); flash(box, "Copied"); } catch (x) { flash(box, "Copy not possible"); }
      ta.remove();
    }
  }
  const fname = (s, ext) => (String(s || "chart").replace(/[^\w\- ]+/g, "").trim().slice(0, 50) || "chart") + "." + ext;

  function expand(box) {
    const src = box.matches(".wb-tbl") ? box.querySelector(".wb-tbl-scroll") : box.querySelector(".wb-chart-body");
    if (!src) return;
    const prev = document.activeElement;
    const m = document.createElement("div");
    m.className = "wb-viz-modal"; m.setAttribute("role", "dialog"); m.setAttribute("aria-modal", "true"); m.setAttribute("aria-label", "Expanded view");
    const card = document.createElement("div"); card.className = "wb-viz-card";
    const close = document.createElement("button"); close.type = "button"; close.className = "wb-viz-close"; close.textContent = "Close"; close.setAttribute("aria-label", "Close expanded view");
    const body = src.cloneNode(true); body.classList.add("wb-viz-full");
    const shell = document.createElement("div"); shell.className = box.className + " wb-viz-shell"; shell.appendChild(body);
    card.append(close, shell); m.appendChild(card);
    const done = () => { m.remove(); document.removeEventListener("keydown", key, true); if (prev && prev.focus) prev.focus(); };
    const key = (e) => { if (e.key === "Escape") { e.stopPropagation(); done(); } else if (e.key === "Tab") { e.preventDefault(); close.focus(); } };
    close.onclick = done; m.addEventListener("click", (e) => { if (e.target === m) done(); });
    document.addEventListener("keydown", key, true);
    document.body.appendChild(m); close.focus();
  }

  function standaloneSvg(fig) {
    const spec = jparse(fig.getAttribute("data-spec") || "");
    if (!spec) return null;
    const r = CH().render(spec, { standalone: true });
    return r.ok ? r.svg : null;
  }
  function svgToPng(svg, scale) {
    return new Promise((resolve, reject) => {
      const w = Number((/viewBox="0 0 (\d+) (\d+)"/.exec(svg) || [])[1]) || 640, h = Number((/viewBox="0 0 (\d+) (\d+)"/.exec(svg) || [])[2]) || 360;
      const img = new Image();
      const url = URL.createObjectURL(new Blob([svg], { type: "image/svg+xml;charset=utf-8" }));
      img.onload = () => {
        const cv = document.createElement("canvas"); cv.width = w * scale; cv.height = h * scale;
        const cx = cv.getContext("2d"); cx.fillStyle = "#ffffff"; cx.fillRect(0, 0, cv.width, cv.height); cx.drawImage(img, 0, 0, cv.width, cv.height);
        URL.revokeObjectURL(url);
        cv.toBlob((b) => b ? resolve(b) : reject(new Error("no image")), "image/png");
      };
      img.onerror = () => { URL.revokeObjectURL(url); reject(new Error("could not draw the image")); };
      img.src = url;
    });
  }
  async function save(fig, pid) {
    const svg = standaloneSvg(fig);
    if (!svg) return "Chart too large to save";
    const spec = jparse(fig.getAttribute("data-spec") || "") || {};
    const title = spec.title || "Chart";
    const r = await fetch("/api/ai/projects/" + Number(pid) + "/files", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ name: fname(title, "svg"), format: "svg", title, content: svg }) });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) return "Not saved: " + String(j.detail || r.status).slice(0, 60);
    if (typeof root.loadProjectReports === "function") { try { root.loadProjectReports(Number(pid)); } catch (e) { /* the Reports tab refreshes on its own */ } }
    return "Saved to project files";
  }

  function chartThis(box) {
    const next = box.nextElementSibling;
    if (next && next.classList.contains("wb-chart-gen")) { next.remove(); return; }
    const d = tableData(box), M = MD();
    const rows = d.rows.map((r) => r.map((c) => M.plain(c)));
    const spec = CH().fromRows(rows, "bar");
    if (!spec) { flash(box, "No numeric column to chart"); return; }
    const wrap = document.createElement("div"); wrap.className = "wb-chart-gen";
    const draw = (type) => {
      spec.type = type;
      wrap.innerHTML = M.render("```chart\n" + JSON.stringify(spec) + "\n```", [], { pid: Number(box.getAttribute("data-pid")) || 0 });
      const bar = wrap.querySelector(".wb-viz-bar");
      if (bar) {
        const sel = document.createElement("select"); sel.className = "wb-viz-type"; sel.setAttribute("aria-label", "Chart type");
        ["bar", "line", "area", "pie", "donut", "scatter"].forEach((t) => { const o = document.createElement("option"); o.value = t; o.textContent = t; if (t === type) o.selected = true; sel.appendChild(o); });
        sel.onchange = () => draw(sel.value);
        bar.insertBefore(sel, bar.children[1] || null);
      }
    };
    draw("bar");
    box.after(wrap);
  }

  document.addEventListener("click", async (e) => {
    const t = e.target;
    if (!t || !t.closest) return;
    const open = document.querySelectorAll(".wb-viz-menu[open]");
    const b = t.closest("[data-wb-act]");
    open.forEach((d) => { if (!d.contains(t) || (b && d.contains(b))) d.removeAttribute("open"); });
    if (!b) return;
    const box = b.closest(".wb-tbl, .wb-chart");
    if (!box || !MD()) return;
    const act = b.getAttribute("data-wb-act");
    try {
      if (box.matches(".wb-tbl")) {
        const d = tableData(box);
        if (act === "copy-md") await copyText(MD().tableMd(d.rows, d.align), box);
        else if (act === "copy-tsv") await copyText(MD().tableTsv(d.rows), box);
        else if (act === "csv") download("table.csv", new Blob(["﻿" + MD().tableCsv(d.rows)], { type: "text/csv;charset=utf-8" }));
        else if (act === "chart") chartThis(box);
        else if (act === "expand") expand(box);
      } else {
        const spec = jparse(box.getAttribute("data-spec") || "");
        if (act === "expand") return expand(box);
        const svg = standaloneSvg(box);
        if (!svg) { flash(box, "Not available for this chart"); return; }
        const title = (spec && spec.title) || "chart";
        if (act === "svg") download(fname(title, "svg"), new Blob([svg], { type: "image/svg+xml" }));
        else if (act === "png") download(fname(title, "png"), await svgToPng(svg, 2));
        else if (act === "copy-img") {
          if (!(navigator.clipboard && root.ClipboardItem)) { flash(box, "Copying images is not supported here"); return; }
          const blob = await svgToPng(svg, 2);
          await navigator.clipboard.write([new root.ClipboardItem({ "image/png": blob })]);
          flash(box, "Image copied");
        } else if (act === "save") { b.disabled = true; flash(box, await save(box, box.getAttribute("data-pid")).catch(() => "Could not reach the server")); b.disabled = false; }
      }
    } catch (err) { flash(box, "Failed: " + String((err && err.message) || err).slice(0, 40)); }
  });
})(typeof window !== "undefined" ? window : globalThis);
