"use strict";
// The Web feature's part of the page (docs/WORKBENCH_WEB.md): the settings panel under Answer settings (on/off, search engines, the list of allowed sites),
// the 🌐 Web switch by the message box, and what was searched and read under an answer. Words other people wrote (titles, addresses) are never translated.
(function (root) {
  const GROUPS = [["info", "Information sites"], ["ai", "AI and programming sites"], ["own", "Your own sites"]];
  const byGroup = (sites) => GROUPS.map(([key, title]) => ({ key, title, sites: (sites || []).filter((s) => s.group === key) })).filter((g) => g.sites.length);
  // the host a link points at, for "Allow this site"
  const hostOf = (url) => { try { return new URL(url).hostname.replace(/^www\./, ""); } catch (e) { return ""; } };
  const safe = (url) => /^https?:\/\//i.test(String(url || ""));

  const api = { GROUPS, byGroup, hostOf };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbWeb = api;

  const $ = (id) => document.getElementById(id);
  const t = (s, values) => (root.ndI18n ? root.ndI18n.t(s) : s).replace(/\{(\w+)\}/g, (m, k) => (values && values[k] != null ? values[k] : m));
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const own = (e) => { e.setAttribute("data-i18n-skip", ""); return e; };
  const link = (url, text) => { const a = own(el("a", "", text || url)); if (safe(url)) { a.href = url; a.target = "_blank"; a.rel = "noopener noreferrer"; } return a; };
  const button = (label, fn) => { const b = el("button", "wb-ask-first", label); b.type = "button"; b.onclick = fn; return b; };
  const check = (label, on, fn) => { const l = el("label", "wb-think-keep"); const c = el("input"); c.type = "checkbox"; c.checked = !!on; c.onchange = () => fn(c.checked); l.append(c, " ", label); return l; };

  let data = null;
  let enabled = false;
  const listeners = [];

  async function call(method, url, body) {
    try {
      const r = await fetch("/api/ai/web" + url, { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : undefined, body: body ? JSON.stringify(body) : undefined });
      return { ok: r.ok, data: await r.json().catch(() => ({})) };
    } catch (e) { return { ok: false, data: {} }; }
  }
  const say = (text) => { const n = $("wb-web-msg"); if (n) n.textContent = text; };

  function show(next) {
    data = next;
    enabled = !!data.enabled;
    paint();
    listeners.forEach((f) => f(enabled));
  }
  async function change(url, body, said) {
    const r = await call("POST", url, body);
    if (r.ok && r.data.sites) { show(r.data); say(said || t("Saved.")); return true; }
    say(t((r.data && r.data.detail) || "Could not save."));
    if (data) paint();
    return false;
  }

  function engineRow(e) {
    const box = el("div", "wb-web-row");
    const notes = {
      searxng: "Your own SearXNG. It can search with Bing, Google and others for you. Turn on its JSON format.",
      marginalia: "A small independent search engine. Works without a key, but often says it is busy.",
      brave: "Needs an API key from Brave. Paid, with some free credit.",
      mojeek: "Needs an API key from Mojeek.",
      tavily: "Needs an API key from Tavily.",
      serper: "Google results. Needs an API key from serper.dev; the first searches are free.",
      exa: "Needs an API key from Exa. Paid, with some free credit.",
      yandex: "Good for Russian. Needs an API key and a folder id from Yandex Cloud. Paid.",
    };
    box.appendChild(check(own(el("strong", "", e.name)), e.on, (on) => change("", { engines: { [e.key]: { on } } })));
    box.appendChild(el("p", "wb-web-note", notes[e.key] || ""));
    if (e.needs === "url") {
      const l = el("label", "wb-ig-field", "SearXNG address"); const i = el("input"); i.type = "url"; i.id = "wb-web-searxng"; i.value = data.searxng_url || ""; i.placeholder = "http://192.168.1.10:8080"; i.autocomplete = "off";
      l.appendChild(i);
      box.append(l, button("Save address", () => change("", { searxng_url: i.value })));
    } else {
      const l = el("label", "wb-ig-field", "API key"); const i = el("input"); i.type = "password"; i.autocomplete = "off"; i.dataset.engine = e.key;
      i.placeholder = e.has_key ? t("A key is saved. Type a new one to replace it.") : e.needs === "optional" ? t("Optional") : "";
      l.appendChild(i);
      const row = el("div", "wb-opts-actions");
      row.appendChild(button("Save key", () => { if (i.value.trim()) change("", { engines: { [e.key]: { key: i.value.trim(), on: true } } }); }));
      if (e.has_key) row.appendChild(button("Remove key", () => change("", { engines: { [e.key]: { key: "" } } })));
      box.append(l, row);
      if (e.needs === "key+folder") {
        const f = el("label", "wb-ig-field", "Folder id"); const fi = el("input"); fi.type = "text"; fi.autocomplete = "off"; fi.id = "wb-web-folder"; fi.value = e.folder || "";
        f.appendChild(fi);
        box.append(f, button("Save folder id", () => change("", { engines: { [e.key]: { folder: fi.value.trim() } } })));
      }
    }
    if (e.on && !e.ready) box.appendChild(el("p", "wb-web-note wb-web-warn", e.needs === "url" ? "Not used yet: write its address." : e.needs === "key+folder" ? "Not used yet: it needs a key and a folder id." : "Not used yet: it needs a key."));
    return box;
  }

  function siteRow(s) {
    const box = el("div", "wb-web-site");
    box.dataset.domain = s.domain;
    const head = el("div", "wb-web-head");
    const name = own(el("span", "", s.name === s.domain ? s.domain : s.name + " · " + s.domain));
    head.appendChild(check(name, s.enabled, (on) => change("/sites/" + s.id, { enabled: on })));
    const remove = button("Remove", () => change("/sites/" + s.id + "/delete", {}));
    remove.setAttribute("aria-label", t("Remove") + " " + s.domain);
    remove.setAttribute("data-i18n-skip", "");
    remove.textContent = t("Remove");
    head.appendChild(remove);
    box.appendChild(head);
    box.appendChild(check("Include subdomains", s.subdomains, (on) => change("/sites/" + s.id, { subdomains: on })));
    if (s.group === "own") box.appendChild(check("Search it as a wiki (MediaWiki)", s.own === "MediaWiki API", (on) => change("/sites/" + s.id, { search: on ? "mediawiki" : "none" })));
    if (s.hosts && s.hosts.length) box.appendChild(own(el("p", "wb-web-note", t("Also opens: {hosts}", { hosts: s.hosts.join(", ") }))));
    box.appendChild(own(el("p", "wb-web-note", s.searched_by.length ? t("Searched with: {by}", { by: s.searched_by.join(", ") }) : t("Cannot be searched: only direct links are read."))));
    return box;
  }

  function paint() {
    const body = $("wb-web-body");
    if (!body || !data) return;
    const state = $("wb-web-state");
    if (state) state.textContent = enabled ? " · " + t("On") : " · " + t("Off");
    $("wb-web-enabled").checked = enabled;
    $("wb-web-other").checked = !!data.show_other;
    $("wb-web-engines").replaceChildren(...data.engines.map(engineRow));
    const sites = $("wb-web-sites");
    sites.replaceChildren();
    byGroup(data.sites).forEach((g) => {
      const d = el("details", "wb-web-group");
      d.dataset.group = g.key;
      d.open = g.key === "own" || openGroups.has(g.key);
      d.ontoggle = () => { if (d.open) openGroups.add(g.key); else openGroups.delete(g.key); };
      const sum = el("summary");
      sum.append(el("span", "", g.title), own(el("span", "wb-opts-state", " · " + g.sites.filter((s) => s.enabled).length + "/" + g.sites.length)));
      d.appendChild(sum);
      g.sites.forEach((s) => d.appendChild(siteRow(s)));
      sites.appendChild(d);
    });
    $("wb-web-restore").hidden = !data.missing_defaults;
  }
  const openGroups = new Set();

  async function addSite() {
    const i = $("wb-web-add-domain");
    if (!i.value.trim()) return;
    if (await change("/sites", { domain: i.value, subdomains: $("wb-web-add-sub").checked }, t("Site added."))) i.value = "";
  }
  async function tryIt() {
    const value = $("wb-web-try").value.trim();
    const out = $("wb-web-try-out");
    if (!value) return;
    out.textContent = t("Searching…");
    const r = await call("POST", "/try", /^https?:\/\//i.test(value) ? { url: value } : { query: value });
    out.replaceChildren();
    const d = r.data || {};
    if (!r.ok || !d.ok) { out.textContent = t(d.detail || "Could not do that."); return; }
    if (d.url) { out.append(link(d.url, d.title), own(el("p", "wb-web-note", d.text))); return; }
    if (!d.results.length) out.appendChild(el("p", "wb-web-note", "No result on an allowed site."));
    const ul = el("ul");
    d.results.forEach((h) => { const li = el("li"); li.append(link(h.url, h.title), own(el("span", "wb-opts-state", " · " + h.by))); ul.appendChild(li); });
    out.appendChild(ul);
    (d.problems || []).forEach((p) => out.appendChild(own(el("p", "wb-web-note wb-web-warn", p))));
  }

  // under an answer: what was searched, what was read, what was found elsewhere
  api.note = function (web) {
    if (!web) return null;
    const queries = web.queries || [], pages = web.pages || [], other = web.other || [], problems = web.problems || [];
    const d = el("details", "wb-web-used");
    d.appendChild(el("summary", "", t("From the web. Pages read: {n}", { n: pages.length })));
    d.appendChild(el("p", "wb-web-note", "Web pages are not part of your world."));
    queries.forEach((q) => d.appendChild(own(el("p", "wb-web-query", t("Searched: {q} ({to})", { q: q.q, to: (q.to || []).join(", ") })))));
    const ul = el("ul");
    pages.forEach((p) => {
      const li = el("li");
      li.append(own(el("span", "", "[" + p.id + "] ")), link(p.url, p.title));
      if (p.snippet) li.appendChild(el("em", "wb-web-note", "only the search result's short text"));
      else if (p.cut) li.appendChild(el("em", "wb-web-note", "page cut to fit"));
      ul.appendChild(li);
    });
    d.appendChild(ul);
    if (other.length) {
      d.appendChild(el("p", "wb-web-note", "Found on sites that are not allowed (not read):"));
      const list = el("ul");
      other.forEach((h) => {
        const li = el("li"); const host = hostOf(h.url);
        li.append(link(h.url, h.title), own(el("span", "wb-opts-state", " · " + host + " ")));
        const b = button("Allow this site", async () => { if (await change("/sites", { domain: host })) { b.disabled = true; b.textContent = t("Allowed"); } else b.textContent = t("Could not save."); });
        li.appendChild(b); list.appendChild(li);
      });
      d.appendChild(list);
    }
    problems.forEach((p) => d.appendChild(own(el("p", "wb-web-note wb-web-warn", p))));
    if (!pages.length) d.open = true;
    return d;
  };

  api.enabled = () => enabled;
  api.onChange = (f) => { listeners.push(f); };
  api.refresh = async function () { const r = await call("GET", ""); if (r.ok && r.data.sites) show(r.data); };

  function wire() {
    if (!$("wb-web")) return;
    $("wb-web-enabled").onchange = (e) => change("", { enabled: e.target.checked });
    $("wb-web-other").onchange = (e) => change("", { show_other: e.target.checked });
    $("wb-web-add").onclick = addSite;
    $("wb-web-add-domain").onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); addSite(); } };
    $("wb-web-restore").onclick = () => change("/sites/restore", {}, t("Default sites restored."));
    $("wb-web-try-run").onclick = tryIt;
    $("wb-web-try").onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); tryIt(); } };
    api.refresh();
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", wire); else wire();
})(typeof window !== "undefined" ? window : globalThis);
