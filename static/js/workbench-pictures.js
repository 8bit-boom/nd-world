"use strict";
// Pictures of tagged and named entries (docs/WORKBENCH_PRIMARY.md): the composer's "Look at pictures", and the line under an answer that says which pictures
// were looked at, which were not and why, with "Look at this too" and "Look again". The server does the looking; nothing about a stored file changes.
(function (root) {
  const STATE = { looked: "looked at", known: "looked at", limit: "limit", blind: "the model cannot see", skipped: "skipped", failed: "could not be read", off: "Tagged only" };
  const PLACE = { portrait: "portrait", text: "picture in the text", kept: "kept picture", note: "picture in a note" };
  const seen = (p) => p.state === "looked" || p.state === "known";
  // what was looked at first, then what was not
  const sorted = (list) => (list || []).filter(seen).concat((list || []).filter((p) => !seen(p)));
  // why a picture was not read, as the server said it ("" for every other state)
  const reason = (p) => (p.state === "failed" ? p.why || "" : "");
  const api = { STATE, PLACE, seen, sorted, reason };
  if (typeof module !== "undefined" && module.exports) { module.exports = api; return; }
  root.wbPictures = api;

  const $ = (id) => document.getElementById(id);
  const t = (s) => (root.ndI18n ? root.ndI18n.t(s) : s);
  const el = (tag, cls, text) => { const e = document.createElement(tag); if (cls) e.className = cls; if (text != null) e.textContent = text; return e; };
  const own = (e) => { e.setAttribute("data-i18n-skip", ""); return e; };

  api.load = function (value) { const s = $("wb-pics-look"); if (s) s.value = value || "auto"; };
  api.once = () => { const s = $("wb-pics-once"); return (s && s.value) || ""; };
  api.spent = () => { const s = $("wb-pics-once"); if (s) s.value = ""; };
  api.init = function (save) { const s = $("wb-pics-look"); if (s) s.addEventListener("change", () => save(s.value)); };

  async function look(pid, p, button, say) {
    button.disabled = true;
    let ok = false, data = {};
    try {
      const r = await fetch("/api/ai/projects/" + pid + "/pictures/look", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ entity_id: p.entity_id, url: p.url, again: seen(p) }) });
      ok = r.ok; data = await r.json().catch(() => ({}));
    } catch (e) { /* said below */ }
    if (ok) { button.textContent = t("Looked at. Ask again to use it."); return; }
    button.disabled = false;
    say(data.detail || "Could not reach the server.");
  }

  api.line = function (list, pid, say) {
    if (!list || !list.length) return null;
    const out = el("div", "wb-pics");
    const head = el("span");
    head.append(el("span", "", "Pictures"), ":");
    out.append(head);
    sorted(list).forEach((p) => {
      const item = el("span", "wb-pic");
      const img = own(el("img")); img.src = p.url; img.alt = p.label; img.loading = "lazy"; img.title = p.caption || p.label;
      const what = el("span");
      what.append(el("span", "", PLACE[p.place] || "kept picture"), " ", own(el("b", "", p.entity)), " (", el("span", "", p.how === "tagged" ? "tagged" : "mentioned"), ", ", el("span", "", STATE[p.state] || p.state), ")");
      if (reason(p)) what.append(": ", el("span", "", reason(p)));
      item.append(img, what);
      if (p.state !== "blind") {
        const b = el("button", "wb-not-this", p.state === "failed" ? "Try again" : seen(p) ? "Look again" : "Look at this too"); b.type = "button"; b.onclick = () => look(pid, p, b, say);
        item.append(b);
      }
      out.append(item);
    });
    if (list.some((p) => p.scaled)) out.append(el("span", "", "A smaller copy was made for the model. Your originals are unchanged."));
    if (list.some((p) => p.state === "blind")) out.append(el("span", "", "This model was loaded without its vision part, so pictures were not looked at. Load it with the vision projector in Unsloth Studio."));
    return out;
  };
})(typeof window !== "undefined" ? window : globalThis);
