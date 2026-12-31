"use strict";
// Primary entities of a chat (docs/WORKBENCH_PRIMARY.md): tag them by typing @ in the message or with the @ button, see them as chips by the box, and read
// under an answer what was made of them. The first functions are pure (shared with the node tests); the rest runs on the page.
(function (root) {
  const MAX = 8;
  // the "@name" being typed at the caret: { start, query }, or null ("a@b.c" is no mention; a name may have a few words)
  function mentionAt(text, caret) {
    const before = String(text || "").slice(0, caret);
    const at = before.lastIndexOf("@");
    if (at < 0 || (at > 0 && !/[\s([{«"'“—-]/.test(before[at - 1]))) return null;
    const query = before.slice(at + 1);
    if (query.length > 40 || /[\n@.,;:!?]/.test(query) || /^\s/.test(query) || query.split(/\s+/).length > 4) return null;
    return { start: at, query };
  }
  // the message without the "@que" that became a chip
  const without = (text, m, caret) => { const head = text.slice(0, m.start), tail = text.slice(caret); return { text: head + (/(^|\s)$/.test(head) ? tail.replace(/^ /, "") : tail), caret: head.length }; };
  const add = (tags, e) => (tags.some((t) => t.id === e.id) || tags.length >= MAX ? tags : tags.concat([{ id: e.id, name: e.name, kind: e.kind }]));

  const api = { MAX, mentionAt, without, add };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbTags = api;

  const $ = (id) => document.getElementById(id);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const own = (e) => { e.setAttribute("data-i18n-skip", ""); return e; };
  let pid = 0, chat = 0, tags = [], known = false;
  // the open list: what it offers, which row is marked, and the mention it came from (null: the @ button)
  let items = [], marked = 0, mention = null, timer = null, asked = 0;

  async function call(method, url, body) {
    const r = await fetch("/api/ai/projects/" + pid + url, { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : undefined, body: body ? JSON.stringify(body) : undefined });
    return { ok: r.ok, data: await r.json().catch(() => ({})) };
  }
  const say = (t) => { const n = $("wb-chat-note"); if (n) n.textContent = t; };

  function paint() {
    const box = $("wb-tags");
    if (!box) return;
    box.hidden = !tags.length;
    box.replaceChildren();
    if (!tags.length) return;
    box.appendChild(el("span", "wb-tags-label", "Primary sources"));
    tags.forEach((t) => {
      const chip = el("span", "wb-tag");
      const name = own(el("a", "", t.name)); name.href = "/entity/" + t.id; name.target = "_blank"; name.rel = "noopener"; name.title = t.kind;
      const x = el("button", "wb-tag-x", "✕"); x.type = "button"; x.setAttribute("aria-label", "Remove"); x.title = "Remove"; x.dataset.id = String(t.id);
      chip.append(name, x); box.appendChild(chip);
    });
  }
  async function keep() {
    paint();
    if (!chat) return;   // a new chat: they go with its first message
    const r = await call("POST", "/chats/" + chat + "/primary", { ids: tags.map((t) => t.id) }).catch(() => null);
    if (!r || !r.ok) say("Could not save the tags.");
  }

  // ── what chat.js asks ──
  // a chat was opened (0: a new one), with the tags the server has for it
  api.open = function (projectId, chatId, list) { pid = projectId; chat = chatId || 0; tags = (list || []).slice(); known = true; close(); paint(); };
  // the first message made the chat: the tags stay
  api.chat = function (chatId) { chat = chatId || 0; };
  api.forget = function () { known = false; tags = []; close(); paint(); };
  // what a send carries; nothing when the chat's tags were never read (they must not be wiped)
  api.ids = () => (known ? tags.map((t) => t.id) : undefined);
  // "Read: Mara Voss (tagged), Iron Guild (mentioned, first 40%). Did not fit: Karlund." for the entries a request read. `asking`: on a question card.
  // `onNot(id, button)`: offered after each entry that was read because the message names it.
  api.readLine = function (entries, opts) {
    const o = opts || {};
    if (!entries || !entries.length) return null;
    const out = el("p", "wb-msg-primary");
    const read = entries.filter((e) => e.pct > 0), left = entries.filter((e) => !(e.pct > 0));
    const name = (e) => own(el("b", "", e.name));
    if (read.length) {
      out.append(el("span", "", o.asking ? "Read before asking" : "Read"), el("span", "", ": "));
      read.forEach((e, i) => {
        if (i) out.append(el("span", "", ", "));
        out.append(name(e), el("span", "", " ("), el("span", "", e.how === "tagged" ? "tagged" : "mentioned"));
        if (e.pct < 100) out.append(el("span", "", ", "), el("span", "", "first"), el("span", "", " " + e.pct + "%"));
        out.append(el("span", "", ")"));
        if (e.how !== "tagged" && o.onNot) {
          const b = el("button", "wb-not-this", "Not this one"); b.type = "button"; b.onclick = () => o.onNot(e.id, b);
          out.append(el("span", "", " "), b);
        }
      });
    }
    if (left.length) {
      if (read.length) out.append(el("span", "", " · "));
      out.append(el("span", "", "Did not fit"), el("span", "", ": "), own(el("b", "", left.map((e) => e.name).join(", "))));
    }
    return out;
  };
  async function notThis(id, button) {
    if (!chat) return;
    button.disabled = true;
    const r = await call("POST", "/chats/" + chat + "/primary", { not: id }).catch(() => null);
    if (r && r.ok) button.textContent = "Will not be read here";
    else { button.disabled = false; say("Could not save the tags."); }
  }
  // the line under an answer
  api.note = function (p, asking) {
    if (!p) return null;
    if (p.entries && p.entries.length) return api.readLine(p.entries, { asking, onNot: notThis });
    const out = el("p", "wb-msg-primary");
    const part = (label, names) => {
      if (!names.length) return;
      if (out.childNodes.length) out.append(el("span", "", " · "));
      out.append(el("span", "", label), el("span", "", ": "), own(el("b", "", names.join(", "))));
    };
    part("Primary sources", p.used || []);
    part("Only the start fitted", (p.cut || []).map((c) => c[0] + " (" + c[1] + "%)"));
    part("Did not fit the model's window", p.left || []);
    return out.childNodes.length ? out : null;
  };

  // ── the list ──
  function close() {
    const pop = $("wb-tag-pop");
    if (pop) pop.hidden = true;
    items = []; mention = null; asked++;
    clearTimeout(timer);
    const b = $("wb-tag-btn"); if (b) b.setAttribute("aria-expanded", "false");
  }
  const openNow = () => { const p = $("wb-tag-pop"); return !!p && !p.hidden; };
  function rows() {
    const list = $("wb-tag-list");
    list.replaceChildren(...items.map((e, i) => {
      const li = el("li", "wb-tag-row"); li.setAttribute("role", "option"); li.setAttribute("aria-selected", i === marked ? "true" : "false"); li.dataset.i = String(i);
      li.append(own(el("b", "", e.name)), own(el("span", "wb-tag-kind", e.kind + (e.aliases ? " · " + e.aliases : ""))));
      return li;
    }));
    if (!items.length) list.appendChild(el("li", "wb-tag-none", "No entry found"));
  }
  function search(q) {
    const mine = ++asked;
    clearTimeout(timer);
    timer = setTimeout(async () => {
      const r = await call("GET", "/tag-entities?q=" + encodeURIComponent(q)).catch(() => null);
      if (mine !== asked) return;
      if (!r || !r.ok) { close(); return; }
      items = (r.data.entities || []).filter((e) => !tags.some((t) => t.id === e.id));
      marked = 0;
      // while typing, a mention nothing matches is just text
      if (mention && !items.length) { $("wb-tag-pop").hidden = true; return; }
      $("wb-tag-pop").hidden = false;
      rows();
    }, 120);
  }
  function pick(i) {
    const e = items[i];
    if (!e) return;
    const full = tags.length >= MAX;
    tags = add(tags, e);
    const input = $("wb-chat-input");
    if (mention && input) {
      const next = without(input.value, mention, input.selectionStart);
      input.value = next.text; input.setSelectionRange(next.caret, next.caret);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    }
    close();
    if (full) say("No more entries can be tagged: remove one first.");
    keep();
    if (input) input.focus();
  }
  function typed() {
    const input = $("wb-chat-input");
    const m = pid && known ? mentionAt(input.value, input.selectionStart) : null;
    if (!m) { if (mention) close(); return; }
    mention = m;
    $("wb-tag-search").hidden = true;
    search(m.query);
  }
  function keys(e) {
    if (!openNow() || (e.target.id !== "wb-chat-input" && e.target.id !== "wb-tag-search") || e.isComposing) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") { marked = (marked + (e.key === "ArrowDown" ? 1 : items.length - 1)) % Math.max(1, items.length); rows(); }
    else if ((e.key === "Enter" || e.key === "Tab") && items.length && !e.shiftKey) pick(marked);
    else if (e.key === "Escape") close();
    else return;
    e.preventDefault(); e.stopPropagation();
  }

  function wire() {
    const input = $("wb-chat-input");
    if (!input || !$("wb-tag-pop")) return;
    input.addEventListener("input", typed);
    document.addEventListener("keydown", keys, true);
    $("wb-tag-btn").onclick = () => {
      if (openNow() && !mention) { close(); return; }
      if (!pid || !known) return;
      mention = null;
      const s = $("wb-tag-search"); s.hidden = false; s.value = ""; items = []; $("wb-tag-list").replaceChildren();
      $("wb-tag-pop").hidden = false; $("wb-tag-btn").setAttribute("aria-expanded", "true");
      s.focus(); search("");
    };
    $("wb-tag-search").addEventListener("input", (e) => search(e.target.value.trim()));
    // (mousedown: a click must not take the focus from the message box first)
    $("wb-tag-list").addEventListener("mousedown", (e) => e.preventDefault());
    $("wb-tag-list").addEventListener("click", (e) => { const li = e.target.closest("[data-i]"); if (li) pick(Number(li.dataset.i)); });
    $("wb-tags").addEventListener("click", (e) => { const x = e.target.closest(".wb-tag-x"); if (!x) return; tags = tags.filter((t) => String(t.id) !== x.dataset.id); keep(); input.focus(); });
    document.addEventListener("click", (e) => { if (openNow() && !e.target.closest("#wb-tag-pop,#wb-tag-btn,#wb-chat-input")) close(); });
  }
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", wire); else wire();
})(typeof window !== "undefined" ? window : globalThis);
