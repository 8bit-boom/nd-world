"use strict";
// Image-prompt guides on the Workbench page (docs/WORKBENCH_IMAGE_PROMPTS.md): the "Image model" list, the guides a GM can read, change and add, and the line
// under an answer that says which guide wrote it. The first functions are pure (shared with the node tests); the rest runs on the page.
(function (root) {
  const HOW = { named: "named in your message", picker: "picked in the list", last: "the model you picked last", default: "no model named" };
  const howLabel = (how) => HOW[how] || "";
  // "a, b,  c" as a list of other names
  const names = (text) => String(text || "").split(/[,\n]/).map((s) => s.trim()).filter(Boolean);
  // the options of the list: Automatic first, then every guide (added ones are marked)
  const options = (guides) => [{ value: "auto", label: "Automatic" }].concat((guides || []).map((g) => ({ value: g.id, label: g.name + (g.custom ? " *" : "") })));
  // what the editor sends; `id` empty = a new guide
  const payload = (form, id) => ({ id: id || "", name: String(form.name || "").trim(), aliases: names(form.aliases), negative: !!form.negative,
    negative_default: String(form.negative_default || ""), short: String(form.short || ""), full: String(form.full || ""), template: String(form.template || "") });
  const state = (g) => (!g ? "" : g.custom ? "Added by you." : !g.edited ? "Built in." : g.updated ? "Changed by you. The built-in guide has been updated since: reset to see it." : "Changed by you.");

  const api = { howLabel, names, options, payload, state };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbImage = api;

  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const tr = (s) => (root.ndI18n && root.ndI18n.t ? root.ndI18n.t(s) : s);
  let guides = [], pid = 0, wanted = "auto", adding = false, requestSeq = 0;

  // the line under an answer
  api.note = function (pick) {
    if (!pick || !pick.name) return null;
    const p = el("p", "wb-msg-guide");
    p.append(el("span", "", "🖼 "), el("span", "", "Image guide"), el("span", "", ": "));
    const n = el("b", "", pick.name); n.setAttribute("data-i18n-skip", ""); p.appendChild(n);
    p.append(el("span", "", " · "), el("span", "", howLabel(pick.how)));
    if (pick.also) {
      p.append(el("span", "", " · "), el("span", "", "your message names"), el("span", "", " "));
      const a = el("b", "", pick.also); a.setAttribute("data-i18n-skip", ""); p.appendChild(a);
    }
    return p;
  };

  function fillList(select, list, value) {
    select.replaceChildren(...list.map((o) => { const e = el("option", "", o.label); e.value = o.value; if (o.value !== "auto") e.setAttribute("data-i18n-skip", ""); return e; }));
    select.value = list.some((o) => o.value === value) ? value : list.length ? list[0].value : "";
  }
  // the saved choice, which may arrive before the list does
  api.setChoice = function (id) {
    wanted = id || "auto";
    const s = $("wb-image-model");
    if (s && [...s.options].some((o) => o.value === wanted)) s.value = wanted;
    else if (s) s.value = "auto";
  };
  api.choice = function () {
    const s = $("wb-image-model");
    // until the list is there, the saved choice stands
    return s && guides.length ? s.value : wanted;
  };

  const url = (tail) => "/api/ai/projects/" + pid + "/image-guides" + (tail || "");
  async function call(method, tail, body) {
    const r = await fetch(url(tail), { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : undefined, body: body ? JSON.stringify(body) : undefined });
    return { ok: r.ok, data: await r.json().catch(() => ({})) };
  }
  const FIELDS = ["name", "aliases", "short", "full", "template", "negative_default"];
  const current = () => guides.find((g) => g.id === ($("wb-ig-pick") || {}).value);
  function show() {
    const g = adding ? null : current();
    const val = (k) => (!g ? "" : k === "aliases" ? (g.own_aliases || []).join(", ") : g[k] || "");
    FIELDS.forEach((k) => { $("wb-ig-" + k).value = val(k); });
    $("wb-ig-negative").checked = !!(g && g.negative);
    $("wb-ig-state").textContent = adding ? "A new guide. Give it the name people will write in a message." : state(g);
    const src = $("wb-ig-sources"); src.replaceChildren();
    if (g) {
      if (g.verified) src.appendChild(el("p", "", "Checked: " + g.verified));
      if (g.unverified) src.appendChild(el("p", "", "Not checked: " + g.unverified));
      (g.sources || []).forEach((s) => { const p = el("p", ""); const a = el("a", "", s.url); a.href = s.url; a.target = "_blank"; a.rel = "noopener noreferrer"; p.append(a, el("span", "", " — " + s.note)); src.appendChild(p); });
    }
    src.setAttribute("data-i18n-skip", "");
    const reset = $("wb-ig-reset");
    reset.hidden = !g || !(g.custom || g.edited);
    reset.textContent = g && g.custom ? "Delete guide" : "Reset to built-in";
  }
  function paint(keep) {
    fillList($("wb-image-model"), options(guides), wanted);
    fillList($("wb-ig-pick"), guides.map((g) => ({ value: g.id, label: g.name + (g.custom || g.edited ? " *" : "") })), keep || (current() || {}).id);
    show();
  }
  async function refresh(keep) {
    const mine = ++requestSeq, p = pid;
    const r = await call("GET").catch(() => null);
    if (mine !== requestSeq || p !== pid || !r || !r.ok) return false;
    guides = r.data.guides || [];
    paint(keep);
    return true;
  }
  const say = (t) => { $("wb-ig-msg").textContent = t; };
  api.load = function (projectId) { pid = projectId; adding = false; return pid && $("wb-image-model") ? refresh() : false; };
  api.cancel = function () { pid = 0; requestSeq++; adding = false; guides = []; };

  function wire() {
    if (!$("wb-ig-pick")) return;
    $("wb-image-model").addEventListener("change", (e) => { wanted = e.target.value; });
    $("wb-ig-pick").addEventListener("change", () => { adding = false; say(""); show(); });
    $("wb-ig-new").onclick = () => { adding = true; say(""); show(); $("wb-ig-name").focus(); };
    $("wb-ig-save").onclick = async () => {
      const g = adding ? null : current();
      const form = { negative: $("wb-ig-negative").checked };
      FIELDS.forEach((k) => { form[k] = $("wb-ig-" + k).value; });
      const p = pid;
      const r = await call("POST", "", payload(form, g && g.id)).catch(() => null);
      if (p !== pid) return;
      if (!r || !r.ok) { say((r && r.data && r.data.detail) || "Could not save the guide."); return; }
      adding = false;
      await refresh(r.data.guide && r.data.guide.id);
      say("Guide saved.");
    };
    $("wb-ig-reset").onclick = async () => {
      const g = current();
      if (!g || !root.confirm(tr(g.custom ? "Delete this guide?" : "Put this guide back to the built-in text? Your changes to it are lost."))) return;
      const p = pid;
      const r = await call("POST", "/" + encodeURIComponent(g.id) + "/reset", {}).catch(() => null);
      if (p !== pid) return;
      if (!r || !r.ok) { say((r && r.data && r.data.detail) || "Could not reset the guide."); return; }
      if (g.custom && wanted === g.id) { wanted = "auto"; $("wb-image-model").value = "auto"; $("wb-image-model").dispatchEvent(new Event("change")); }
      await refresh(g.custom ? undefined : g.id);
      say(g.custom ? "Guide deleted." : "Guide reset.");
    };
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", wire); else wire();
})(typeof window !== "undefined" ? window : globalThis);
