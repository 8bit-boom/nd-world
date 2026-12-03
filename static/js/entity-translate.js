"use strict";
// "Translate with AI" on an entity's page: the name, summary, tags and body in another language, for review - and, if wanted, saved as a NEW entity next
// to the original (the original is never changed). Markdown, [[links]] and the hiding blocks are kept by the server's prompt.
(function (root) {
  function el(tag, props, kids) {
    const e = document.createElement(tag);
    Object.assign(e, props || {});
    (kids || []).forEach((k) => e.appendChild(typeof k === "string" ? document.createTextNode(k) : k));
    return e;
  }
  const box = "width:100%;box-sizing:border-box;background:var(--bg);border:1px solid var(--border);color:var(--text);border-radius:4px;padding:.4rem;font:inherit;font-size:.85rem;margin-bottom:.4rem";

  root.ndTranslateEntity = function (id) {
    const old = document.getElementById("nd-translate-overlay");
    if (old) old.remove();
    const overlay = el("div", { id: "nd-translate-overlay" });
    overlay.style.cssText = "position:fixed;inset:0;background:rgba(0,0,0,.65);z-index:9999;display:flex;align-items:center;justify-content:center";
    const card = el("div");
    card.style.cssText = "background:var(--bg2);border:1px solid var(--border);border-radius:8px;padding:1rem 1.2rem;width:min(720px,94vw);max-height:90vh;overflow:auto";
    const t = (s) => (root.ndI18n ? root.ndI18n.t(s) : s);
    const select = el("select");
    select.style.cssText = box;
    (root.ndI18n ? root.ndI18n.languageList() : [["en", "English"]]).forEach(([code, label]) => select.appendChild(el("option", { value: code, textContent: label })));
    if (root.ndI18n && root.ndI18n.lang !== "en") select.value = root.ndI18n.lang;
    const status = el("div"); status.style.cssText = "font-size:.8rem;color:var(--text-dim);margin:.3rem 0";
    const out = el("div");
    const go = el("button", { type: "button", className: "save-chat-btn", textContent: "Translate" });
    const close = el("button", { type: "button", className: "new-chat-btn", textContent: "Close" });
    go.style.cssText = close.style.cssText = "margin:0;width:auto;display:inline-block;padding:.4rem .9rem";
    close.onclick = () => overlay.remove();
    overlay.onclick = (e) => { if (e.target === overlay) overlay.remove(); };
    const row = el("div", {}, [go, el("span", { textContent: " " }), close]);

    async function run(save) {
      status.textContent = save ? "Saving the translated copy…" : "Translating… (long pages take a minute)";
      go.disabled = true;
      try {
        const r = await fetch("/api/entities/" + id + "/translate", { method: "POST", headers: { "Content-Type": "application/json" }, credentials: "same-origin",
          body: JSON.stringify({ language: select.value, save: !!save }) });
        const d = await r.json().catch(() => ({}));
        if (!r.ok) { status.textContent = d.detail || ("Could not translate (HTTP " + r.status + ")"); go.disabled = false; return; }
        out.replaceChildren();
        [["name", "Name", 1], ["summary", "Summary", 3], ["tags", "Tags", 1], ["body", "Body", 12]].forEach(([k, label, rows]) => {
          if (!d[k]) return;
          out.appendChild(el("div", { textContent: label })).style.cssText = "font-size:.72rem;text-transform:uppercase;color:var(--text-dim)";
          const ta = el("textarea", { value: d[k], rows, readOnly: true });
          ta.style.cssText = box;
          out.appendChild(ta);
        });
        status.textContent = d.truncated ? "Translated (the page is very long: only its first part was translated)." : "Translated. Review it, then save it as a new page if you like.";
        if (d.saved_id) {
          status.replaceChildren(document.createTextNode("Saved as a new page: "), el("a", { href: "/entity/" + d.saved_id, textContent: d.name }));
        } else if (!row.querySelector("[data-save]")) {
          const saveBtn = el("button", { type: "button", className: "new-chat-btn", textContent: "Save as new page" });
          saveBtn.dataset.save = "1";
          saveBtn.style.cssText = "margin:0 .4rem 0 0;width:auto;display:inline-block;padding:.4rem .9rem";
          saveBtn.onclick = async () => { saveBtn.disabled = true; await run(true); };
          row.insertBefore(saveBtn, close);
        }
      } catch (e) {
        status.textContent = "Could not translate: " + e.message;
      }
      go.disabled = false;
    }
    go.onclick = () => run(false);
    card.append(el("div", { textContent: "Translate with AI" }), el("div", { textContent: "Into which language?" }), select, row, status, out);
    card.firstChild.style.cssText = "font-size:1rem;margin-bottom:.5rem";
    overlay.appendChild(card);
    document.body.appendChild(overlay);
    if (root.ndI18n) root.ndI18n.pass(overlay);
    void t;
  };
})(window);
