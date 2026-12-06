"use strict";
// The Map Maker page's project browser: every project of the studio with search, sort, rename, delete, the pages each is linked to, and "continue where you left
// off". The studio itself is in the frame below; opening a project here picks it in the studio's own project list.
(function () {
  const root = document.getElementById("carto-projects");
  if (!root) return;
  const STUDIO = "/cartographer/studio";
  const LAST = "nd_carto_last";
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const store = { get(k) { try { return localStorage.getItem(k); } catch (e) { return null; } }, set(k, v) { try { localStorage.setItem(k, v); } catch (e) { /* ok */ } } };
  const q = document.getElementById("carto-proj-q"), sort = document.getElementById("carto-proj-sort"), list = document.getElementById("carto-proj-list"), cont = document.getElementById("carto-proj-continue");
  const frame = document.getElementById("carto-studio-frame");
  let docs = [];

  async function api(method, url, body) {
    const r = await fetch(url, { method, credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: body === undefined ? undefined : JSON.stringify(body) });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(d.detail || d.error || ("HTTP " + r.status));
    return d;
  }
  // pick the project in the studio's own selector (the one the studio draws in its page)
  function openInStudio(id) {
    store.set(LAST, id);
    const picker = frame && frame.contentDocument && frame.contentDocument.getElementById("doc-select");
    if (picker) { picker.value = id; picker.dispatchEvent(new Event("change", { bubbles: true })); window.scrollTo({ top: frame.getBoundingClientRect().top + scrollY - 70, behavior: "smooth" }); }
    else window.location.href = "/cartographer?project=" + encodeURIComponent(id);
    drawContinue();
  }
  function drawContinue() {
    const last = store.get(LAST), d = docs.find((x) => x.id === last);
    cont.hidden = !d;
    if (d) { cont.textContent = "▶ Continue: " + d.name; cont.onclick = () => openInStudio(d.id); }
  }
  async function load() {
    try { docs = (await api("GET", STUDIO + "/api/docs")).docs || []; } catch (e) { list.textContent = "Could not load the projects: " + e.message; return; }
    draw(); drawContinue();
    const sum = document.getElementById("carto-proj-count"); if (sum) sum.textContent = docs.length ? "(" + docs.length + ")" : "";
  }
  function draw() {
    const term = (q.value || "").trim().toLowerCase();
    const rows = docs.filter((d) => !term || String(d.name).toLowerCase().includes(term));
    rows.sort(sort.value === "floors" ? (a, b) => (b.floors || []).length - (a.floors || []).length || String(a.name).localeCompare(String(b.name)) : sort.value === "recent" ? (a, b) => (b.rev || 0) - (a.rev || 0) : (a, b) => String(a.name).localeCompare(String(b.name), undefined, { sensitivity: "base" }));
    list.replaceChildren();
    if (!rows.length) { list.appendChild(el("p", "carto-note", docs.length ? "No project matches." : "No projects yet. Make one in the studio, or with “Make a map with AI” below.")); return; }
    rows.forEach((d) => {
      const row = el("div", "carto-proj-row");
      const name = el("button", "carto-proj-name", d.name || "(unnamed)"); name.type = "button"; name.title = "Open in the studio"; name.onclick = () => openInStudio(d.id);
      const meta = el("span", "carto-note", (d.floors || []).length + " floor" + ((d.floors || []).length === 1 ? "" : "s"));
      const links = el("span", "carto-proj-links");
      const mk = (label, title, fn) => { const b = el("button", "carto-btn", label); b.type = "button"; b.title = title; b.onclick = fn; return b; };
      const ren = mk("✏", "Rename", async () => {
        const n = (prompt("Name for this project?", d.name) || "").trim();
        if (!n || n === d.name) return;
        try { await api("PATCH", STUDIO + "/api/docs/" + encodeURIComponent(d.id), { name: n }); await load(); } catch (e) { alert(e.message); }
      });
      const del = mk("🗑", "Delete this project", async () => {
        if (!confirm("Delete the project “" + d.name + "”? Pages linked to it will no longer show a map.")) return;
        try { await api("DELETE", STUDIO + "/api/docs/" + encodeURIComponent(d.id)); if (store.get(LAST) === d.id) store.set(LAST, ""); await load(); } catch (e) { alert(e.message); }
      });
      row.append(name, meta, links, ren, del);
      list.appendChild(row);
      // the pages linked to it (one small request each, only for what is on screen)
      if (rows.length <= 60) {
        fetch("/api/map-links/for?kind=project&ref=" + encodeURIComponent(d.id), { credentials: "same-origin" }).then((r) => r.json()).then((x) => {
          (x.locations || x.links || []).slice(0, 4).forEach((l) => { const a = el("a", "carto-proj-link", "🔗 " + (l.name || "page")); a.href = l.url || ("/entity/" + l.entity_id); links.appendChild(a); });
        }).catch(() => {});
      }
    });
  }
  q.addEventListener("input", draw); sort.addEventListener("change", draw);
  document.addEventListener("carto-projects-refresh", load);
  // the studio's own picker is the other way to switch project: remember that one too
  if (frame) {
    let watched = null;
    const watch = () => { const p = frame.contentDocument && frame.contentDocument.getElementById("doc-select"); if (p && p !== watched) { watched = p; p.addEventListener("change", () => { if (p.value) { store.set(LAST, p.value); drawContinue(); } }); } };
    frame.addEventListener("load", watch); watch();
  }
  load();
})();
