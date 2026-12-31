"use strict";
// The Entities tab's tagged entries (docs/WORKBENCH_PRIMARY.md): the @ picker under the idea, the chips, and the line saying which entries the last step
// read. The server keeps the tags on the draft and finds the entries the idea names by itself.
(function (root) {
  if (typeof document === "undefined") return;

  root.wbEntFocus = function (ui) {
    const { $, t, el, own, call } = ui;
    let items = [], marked = 0, mention = null, timer = null, asked = 0, drawn = "";
    const tags = () => (ui.draft() && ui.draft().primary) || [];

    function close() {
      $("wb-ent-tag-pop").hidden = true;
      $("wb-ent-tag-btn").setAttribute("aria-expanded", "false");
      items = []; mention = null; asked++;
      clearTimeout(timer);
    }
    const openNow = () => !$("wb-ent-tag-pop").hidden;

    async function save(body) {
      const d = ui.draft();
      if (!d) return false;
      const r = await call("POST", "/entity-drafts/" + d.id, body);
      if (!r.ok || ui.draft() !== d) return false;
      d.primary = r.data.primary || [];
      if (body.look != null) d.look = body.look;
      drawn = "";
      draw();
      return true;
    }

    function chips() {
      const box = $("wb-ent-tagged");
      box.hidden = !tags().length;
      box.replaceChildren(...tags().map((e) => {
        const chip = el("span", "wb-tag");
        const name = own(el("a", "", e.name)); name.href = "/entity/" + e.id; name.target = "_blank"; name.rel = "noopener"; name.title = e.kind;
        const x = el("button", "wb-tag-x", "✕"); x.type = "button"; x.title = t("Remove"); x.setAttribute("aria-label", t("Remove"));
        x.onclick = () => save({ primary: tags().filter((y) => y.id !== e.id).map((y) => y.id) });
        chip.append(name, x);
        return chip;
      }));
    }
    function readLine() {
      const box = $("wb-ent-read"), d = ui.draft(), run = (d && d.run) || {};
      const line = d && root.wbTags ? root.wbTags.readLine(run.read, {
        asking: run.step === "questions",
        onNot: async (id, b) => { b.disabled = true; if (await save({ not: id })) { b.textContent = t("Will not be read here"); } else { b.disabled = false; } },
      }) : null;
      const pictures = d && root.wbPictures ? root.wbPictures.line(run.pictures, ui.pid(), (text) => { b0.textContent = t(text); }) : null;
      const b0 = el("p", "wb-msg-primary");
      const all = [line, pictures, b0].filter(Boolean);
      box.hidden = !line && !pictures;
      box.replaceChildren(...all);
    }
    function draw() {
      const d = ui.draft();
      // drawn again only when something changed: a button being pressed must not be swapped under the finger
      const sig = d ? JSON.stringify([d.id, d.primary, d.look, (d.run || {}).read, (d.run || {}).step, (d.run || {}).pictures]) : "";
      if (sig === drawn) return;
      drawn = sig;
      $("wb-ent-look").value = (d && d.look) || "";
      chips();
      readLine();
    }

    function rows() {
      const list = $("wb-ent-tag-list");
      list.replaceChildren(...items.map((e, i) => {
        const li = el("li", "wb-tag-row"); li.setAttribute("role", "option"); li.setAttribute("aria-selected", i === marked ? "true" : "false"); li.dataset.i = String(i);
        li.append(own(el("b", "", e.name)), own(el("span", "wb-tag-kind", e.kind + (e.aliases ? " · " + e.aliases : ""))));
        return li;
      }));
      if (!items.length) list.appendChild(el("li", "wb-tag-none", t("No entry found")));
    }
    function search(q) {
      const mine = ++asked;
      clearTimeout(timer);
      timer = setTimeout(async () => {
        const r = await call("GET", "/tag-entities?q=" + encodeURIComponent(q));
        if (mine !== asked) return;
        if (!r.ok) { close(); return; }
        items = (r.data.entities || []).filter((e) => !tags().some((x) => x.id === e.id));
        marked = 0;
        if (mention && !items.length) { $("wb-ent-tag-pop").hidden = true; return; }
        $("wb-ent-tag-pop").hidden = false;
        rows();
      }, 120);
    }
    function pick(i) {
      const e = items[i], box = $("wb-ent-idea-box");
      if (!e) return;
      if (mention) {
        const next = root.wbTags.without(box.value, mention, box.selectionStart);
        box.value = next.text; box.setSelectionRange(next.caret, next.caret);
        box.dispatchEvent(new Event("input", { bubbles: true }));
      }
      close();
      if (tags().length < root.wbTags.MAX) save({ primary: tags().map((x) => x.id).concat(e.id) });
      box.focus();
    }
    function typed() {
      const box = $("wb-ent-idea-box");
      const m = root.wbTags && ui.draft() ? root.wbTags.mentionAt(box.value, box.selectionStart) : null;
      if (!m) { if (mention) close(); return; }
      mention = m;
      $("wb-ent-tag-search").hidden = true;
      search(m.query);
    }
    function keys(e) {
      if (!openNow() || (e.target.id !== "wb-ent-idea-box" && e.target.id !== "wb-ent-tag-search") || e.isComposing) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp") { marked = (marked + (e.key === "ArrowDown" ? 1 : items.length - 1)) % Math.max(1, items.length); rows(); }
      else if ((e.key === "Enter" || e.key === "Tab") && items.length && !e.shiftKey) pick(marked);
      else if (e.key === "Escape") close();
      else return;
      e.preventDefault(); e.stopPropagation();
    }

    $("wb-ent-look").addEventListener("change", () => save({ look: $("wb-ent-look").value }));
    $("wb-ent-idea-box").addEventListener("input", typed);
    document.addEventListener("keydown", keys, true);
    $("wb-ent-tag-btn").onclick = () => {
      if (openNow() && !mention) { close(); return; }
      mention = null;
      const s = $("wb-ent-tag-search"); s.hidden = false; s.value = ""; items = []; $("wb-ent-tag-list").replaceChildren();
      $("wb-ent-tag-pop").hidden = false; $("wb-ent-tag-btn").setAttribute("aria-expanded", "true");
      s.focus(); search("");
    };
    $("wb-ent-tag-search").addEventListener("input", (e) => search(e.target.value.trim()));
    $("wb-ent-tag-list").addEventListener("mousedown", (e) => e.preventDefault());
    $("wb-ent-tag-list").addEventListener("click", (e) => { const li = e.target.closest("[data-i]"); if (li) pick(Number(li.dataset.i)); });
    document.addEventListener("click", (e) => { if (openNow() && !e.target.closest("#wb-ent-tag-pop,#wb-ent-tag-btn,#wb-ent-idea-box")) close(); });

    return { draw, open() { close(); drawn = ""; draw(); } };
  };
})(typeof window !== "undefined" ? window : globalThis);
