"use strict";
// The GM's "Table settings" dialog of a kind's page (docs/TABLE_VIEWS.md). The server owns what the settings mean: this file only edits
// the object, shows a preview drawn by the page itself (?tvpreview=...) and posts it to /api/table-settings/<kind>/save.
(function () {
  const dialog = document.getElementById("tv-dialog");
  const open = document.getElementById("tv-open");
  if (!dialog || !open) return;
  const data = JSON.parse(document.getElementById("tv-data").textContent);
  const $ = (id) => document.getElementById(id);
  const form = $("tv-form");
  const list = $("tv-columns");
  const LOOK = ["spacing", "thumb_size", "thumb_shape", "wrap", "borders"];
  const byKey = new Map(data.available.map((a) => [a.key, a]));
  let rows = [];        // every offered column: {key, on, label, width, players}
  let auto = true;

  const el = (tag, attrs, ...kids) => {
    const n = document.createElement(tag);
    Object.entries(attrs || {}).forEach(([k, v]) => { if (k === "text") n.textContent = v; else n.setAttribute(k, v); });
    n.append(...kids);
    return n;
  };
  const defaultPlayers = (key) => key !== "visibility" && key !== "updated";
  const title = (key) => {
    const a = byKey.get(key);
    const text = a ? a.label : key;
    // a name from the world's own data is not the app's to translate
    return el("span", a && (a.stat || a.field) ? { class: "tv-col-title", "data-i18n-skip": "", text } : { class: "tv-col-title", text });
  };

  function load(settings) {
    auto = !settings.columns;
    const chosen = settings.columns || data.auto.map((key) => ({ key, label: "", width: 0, players: defaultPlayers(key) }));
    rows = chosen.map((c) => ({ key: c.key, on: true, label: c.label, width: c.width, players: c.players }));
    data.available.forEach((a) => {
      if (!rows.some((r) => r.key === a.key)) rows.push({ key: a.key, on: false, label: "", width: 0, players: defaultPlayers(a.key) });
    });
    LOOK.forEach((k) => { form.elements[k].value = settings[k]; });
    form.elements.stripes.checked = settings.stripes;
    const per = form.elements.per_page;
    if (![...per.options].some((o) => o.value === String(settings.per_page))) per.add(new Option(String(settings.per_page), String(settings.per_page)));
    per.value = String(settings.per_page);
    fillChoices(form.elements.sort_key, "Folder, then name", data.available.filter((a) => a.key !== "stats"), settings.sort.key);
    const groups = [{ key: "folder", label: "Folder" }, { key: "subtype", label: "Subtype" }, { key: "tag", label: "First tag" }, { key: "visibility", label: "Visibility" }]
      .concat(data.available.filter((a) => a.stat || a.field));
    fillChoices(form.elements.group, "No grouping", groups, settings.group);
    form.elements.sort_dir.value = settings.sort.dir;
    $("tv-auto").checked = auto;
    draw();
  }

  function fillChoices(select, none, items, value) {
    select.replaceChildren(new Option(none, ""));
    items.forEach((a) => {
      const o = new Option(a.label, a.key);
      if (a.stat || a.field) o.setAttribute("data-i18n-skip", "");
      select.add(o);
    });
    select.value = value;
    if (select.value !== value) select.value = "";
  }

  function draw() {
    list.replaceChildren(...rows.map((r, i) => {
      const name = r.key === "name";
      const on = el("input", { type: "checkbox", "data-f": "on", "aria-label": "Show this column" });
      on.checked = r.on; on.disabled = name;
      const label = el("input", { type: "text", "data-f": "label", maxlength: "60", placeholder: "Own heading", "aria-label": "Column heading" });
      label.value = r.label; label.disabled = r.key === "stats";
      const width = el("input", { type: "number", "data-f": "width", min: "40", max: "800", step: "10", placeholder: "auto", "aria-label": "Column width in pixels" });
      width.value = r.width || "";
      const players = el("input", { type: "checkbox", "data-f": "players" });
      players.checked = r.players && r.key !== "visibility"; players.disabled = name || r.key === "visibility";
      const up = el("button", { type: "button", "data-move": "-1", title: "Move up", "aria-label": "Move up", text: "↑" });
      const down = el("button", { type: "button", "data-move": "1", title: "Move down", "aria-label": "Move down", text: "↓" });
      up.disabled = i === 0; down.disabled = i === rows.length - 1;
      return el("li", { "data-i": String(i), "data-key": r.key, class: r.on ? "" : "tv-off" },
        el("label", { class: "tv-check tv-col-on" }, on, title(r.key)),
        el("span", { class: "tv-col-move" }, up, down),
        label, width,
        el("label", { class: "tv-check tv-col-players" }, players, el("span", { text: "Players see it" })));
    }));
  }

  function current() {
    const columns = auto ? null : rows.filter((r) => r.on).map((r) => ({ key: r.key, label: r.label, width: r.width, players: r.players }));
    const s = { columns, stripes: form.elements.stripes.checked, per_page: Number(form.elements.per_page.value), group: form.elements.group.value,
      sort: { key: form.elements.sort_key.value, dir: form.elements.sort_dir.value } };
    LOOK.forEach((k) => { s[k] = form.elements[k].value; });
    return s;
  }

  // ── live preview: the page itself, asked to draw with these settings ──
  let timer = null, asked = 0;
  function preview() {
    clearTimeout(timer);
    timer = setTimeout(async () => {
      const mine = ++asked;
      const url = new URL(location.href);
      url.searchParams.set("view", "table");
      url.searchParams.delete("sort");
      url.searchParams.delete("dir");
      url.searchParams.set("tvpreview", JSON.stringify(current()));
      if ($("tv-as-players").checked) url.searchParams.set("tvas", "players"); else url.searchParams.delete("tvas");
      try {
        const r = await fetch(url, { credentials: "same-origin" });
        if (!r.ok) throw new Error("HTTP " + r.status);
        const doc = new DOMParser().parseFromString(await r.text(), "text/html");
        if (mine !== asked) return;
        const area = doc.getElementById("tv-area");
        const box = $("tv-preview");
        if (!area) { box.replaceChildren(el("p", { class: "tv-empty", text: "Nothing to show." })); return; }
        // the copy takes no part in the page's selection or actions
        area.removeAttribute("id");
        area.querySelectorAll(".row-cb, .table-select-all-cb").forEach((cb) => { cb.className = ""; cb.disabled = true; });
        box.replaceChildren(document.importNode(area, true));
        $("tv-status").textContent = "";
      } catch (e) {
        if (mine === asked) $("tv-status").textContent = "Preview failed: " + e.message;
      }
    }, 250);
  }

  async function save(settings) {
    const buttons = [$("tv-save"), $("tv-reset")];
    buttons.forEach((b) => { b.disabled = true; });
    try {
      const url = "/api/table-settings/" + encodeURIComponent(data.kind) + "/save";
      const r = await fetch(url, { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ settings }) });
      const answer = await r.json().catch(() => ({}));
      if (!r.ok) throw new Error(answer.detail || "HTTP " + r.status);
      // a clicked header's order would hide the saved one
      const next = new URL(location.href);
      ["sort", "dir", "page"].forEach((k) => next.searchParams.delete(k));
      next.searchParams.set("view", "table");
      location.assign(next);
    } catch (e) {
      $("tv-status").textContent = "Not saved: " + e.message;
      buttons.forEach((b) => { b.disabled = false; });
    }
  }

  // choosing anything about the columns is choosing your own
  function ownColumns() { auto = false; $("tv-auto").checked = false; }

  list.addEventListener("input", (ev) => {
    const f = ev.target.dataset.f;
    if (!f) return;
    const li = ev.target.closest("li");
    const r = rows[Number(li.dataset.i)];
    if (f === "on" || f === "players") r[f] = ev.target.checked;
    else if (f === "width") r.width = Number(ev.target.value) || 0;
    else r.label = ev.target.value;
    li.classList.toggle("tv-off", !r.on);
    ownColumns();
    preview();
  });
  list.addEventListener("click", (ev) => {
    const b = ev.target.closest("button[data-move]");
    if (!b) return;
    const i = Number(b.closest("li").dataset.i), j = i + Number(b.dataset.move);
    if (j < 0 || j >= rows.length) return;
    [rows[i], rows[j]] = [rows[j], rows[i]];
    ownColumns();
    draw();
    const again = list.children[j].querySelector('button[data-move="' + b.dataset.move + '"]');
    (again.disabled ? list.children[j].querySelector("button:not([disabled])") : again).focus();
    preview();
  });
  $("tv-auto").addEventListener("change", (ev) => {
    auto = ev.target.checked;
    if (auto) load(Object.assign(current(), { columns: null }));
    preview();
  });
  form.addEventListener("change", (ev) => { if (!ev.target.closest("#tv-columns") && ev.target.id !== "tv-auto") preview(); });
  $("tv-as-players").addEventListener("change", preview);

  const close = () => dialog.close();
  open.addEventListener("click", () => {
    load(data.settings);
    $("tv-status").textContent = "";
    dialog.showModal();
    preview();
  });
  $("tv-close").addEventListener("click", close);
  $("tv-cancel").addEventListener("click", close);
  $("tv-save").addEventListener("click", () => save(current()));
  $("tv-reset").addEventListener("click", () => {
    const ask = "Reset this table to the default for everyone?";
    if (confirm(window.ndI18n ? window.ndI18n.t(ask) : ask)) save(null);
  });
})();
