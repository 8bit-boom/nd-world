"use strict";
// WB-21: "✨" next to a field: several alternatives from the model (POST /api/ai/projects/{pid}/suggest) as chips; a tap fills the field.
// body(field, draft, kind) is the request, chips(list) the text of each chip (pure, tested in Node); attach() is the DOM.
(function (root) {
  const FIELDS = ["name", "title", "summary", "hook", "motto"];
  function body(field, draft, kind, style) {
    if (FIELDS.indexOf(field) < 0) return null;
    const d = {};
    ["name", "kind", "summary", "body"].forEach((k) => { if (draft && typeof draft[k] === "string" && draft[k].trim()) d[k] = draft[k].slice(0, 1500); });
    const out = { field, draft: d };
    if (kind) out.kind = kind;
    if (style && field === "name") out.style = style;
    return out;
  }
  function chips(list) {
    return (Array.isArray(list) ? list : []).filter((s) => s && typeof s.text === "string" && s.text.trim()).map((s) => ({ text: s.text.trim(), note: String(s.note || "") }));
  }
  // button: the ✨ button to put next to the field; target: where the chips appear; input: the field to fill; read(): the draft as it is now
  function attach(pid, field, input, read, kind) {
    const wrap = document.createElement("span");
    wrap.className = "wb-sg";
    const b = document.createElement("button");
    b.type = "button"; b.className = "wb-sg-btn"; b.textContent = "✨"; b.title = "Suggest alternatives for this field";
    b.setAttribute("aria-label", "Suggest alternatives");
    const row = document.createElement("div");
    row.className = "wb-sg-row"; row.setAttribute("role", "status");
    b.onclick = async () => {
      if (b.disabled) return;
      b.disabled = true; row.textContent = "Thinking…";
      let r = null;
      try {
        const res = await fetch("/api/ai/projects/" + pid + "/suggest", { method: "POST", headers: { "Content-Type": "application/json" }, credentials: "same-origin", body: JSON.stringify(body(field, read(), kind(), "")) });
        r = { ok: res.ok, data: await res.json().catch(() => ({})) };
      } catch (_) { r = null; }
      b.disabled = false;
      if (!r || !r.ok) { row.textContent = "⚠ " + ((r && r.data && r.data.detail) || "Could not reach the server"); return; }
      row.textContent = "";
      chips(r.data.suggestions).forEach((c) => {
        const x = document.createElement("button");
        x.type = "button"; x.className = "wb-sg-chip"; x.textContent = c.text; if (c.note) x.title = c.note;
        x.onclick = () => { input.value = c.text; input.dispatchEvent(new Event("input", { bubbles: true })); row.textContent = ""; };
        row.appendChild(x);
      });
      const more = document.createElement("button");
      more.type = "button"; more.className = "wb-sg-more"; more.textContent = "More"; more.onclick = () => b.click();
      row.appendChild(more);
    };
    wrap.append(b);
    return { button: wrap, row };
  }
  const api = { body, chips, attach, FIELDS };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.wbSuggest = api;
})(typeof window !== "undefined" ? window : globalThis);
